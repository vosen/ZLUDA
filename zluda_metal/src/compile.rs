//! PTX -> AIR -> metallib compilation pipeline
//!
//! 1. `ptx_parser` + `ptx::to_llvm_module` (the regular ZLUDA translator)
//! 2. `zluda_air_lower` (cpp/air_lower.cpp): link the Metal helper library,
//!    retarget to AIR, build Metal kernel entry points
//! 3. `zluda_metallib_write` (cpp/metallib.cpp): pack the per-kernel `.air`
//!    modules into a `.metallib`
use crate::ffi;
use std::ffi::{CStr, CString};
use std::ptr;

/// Metal helper library, built from ptx/lib/zluda_ptx_metal_impl.cpp by build.rs
pub static ZLUDA_PTX_METAL_IMPL: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/zluda_ptx_metal_impl.bc"));

/// The helper library to link: [`ZLUDA_PTX_METAL_IMPL`], or for development the bitcode file named by
/// `ZLUDA_METAL_IMPL_BC` (built with build.rs's clang flags), read once, so that a helper change can be measured
/// without rebuilding this crate
fn impl_library() -> &'static [u8] {
    static BC: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BC.get_or_init(|| match std::env::var_os("ZLUDA_METAL_IMPL_BC") {
        Some(p) => std::fs::read(&p).unwrap_or_else(|e| panic!("ZLUDA_METAL_IMPL_BC {}: {e}", p.to_string_lossy())),
        None => ZLUDA_PTX_METAL_IMPL.to_vec(),
    })
}

#[derive(Clone, Debug)]
pub struct KernelParam {
    pub offset: u64,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct Kernel {
    pub name: String,
    pub params: Vec<KernelParam>,
    pub params_size: u64,
    pub dynamic_shared: bool,
    pub static_shared: u64,
    /// AIR bitcode module holding just this kernel
    pub air: Vec<u8>,
    /// Where the address of the module's device-globals buffer goes in the
    /// parameter buffer (if the kernel uses device globals)
    pub globals_param_offset: Option<u64>,
    /// Where the launch's dynamic shared memory size (u32) goes in the parameter buffer (%dynamic_smem_size)
    pub dyn_smem_param_offset: Option<u64>,
    /// Where the address of the launch's per-CTA global memory goes in the parameter buffer, and its bytes per CTA
    pub percta: Option<(u64, u64)>,
    /// `.reqnctapercluster` ([1, 1, 1] without): the launch runs a cluster of CTAs as one threadgroup
    pub cluster: [u32; 3],
    /// shared memory in device memory ([`Options::spill_shared`]): its offset in each CTA's per-CTA memory and its
    /// bytes, which a launch zeroes (the helper library's state in it starts zeroed)
    pub spill: Option<(u64, u64)>,
    /// The kernel's launch directives (chapter 11), checked at launch
    pub launch: LaunchDirectives,
}

/// What a kernel's performance-tuning and cluster directives require of its launches
#[derive(Clone, Debug, Default)]
pub struct LaunchDirectives {
    /// `.reqntid` (11.5.3): the CTA must have exactly these dimensions
    pub reqntid: Option<[u32; 3]>,
    /// `.maxntid` (11.5.2): the CTA's thread count must not exceed the product
    pub maxntid: Option<u64>,
    /// `.reqnctapercluster` (11.8.1), as written
    pub reqnctapercluster: Option<[u32; 3]>,
    /// `.explicitcluster` (11.8.2): launched with cluster dimensions given at launch or by `.reqnctapercluster`
    pub explicitcluster: bool,
    /// `.blocksareclusters` (11.9.1): the launch's grid counts clusters of `.reqnctapercluster` CTAs
    pub blocksareclusters: bool,
}

fn launch_directives(ast: &ptx_parser::Module) -> std::collections::HashMap<String, LaunchDirectives> {
    use ptx_parser::{Directive, MethodName, TuningDirective as T};
    let mut out = std::collections::HashMap::new();
    for d in &ast.directives {
        let Directive::Method(_, f) = d else { continue };
        let MethodName::Kernel(name) = f.func_directive.name else { continue };
        let mut l = LaunchDirectives::default();
        for t in &f.tuning {
            match *t {
                T::ReqNtid(x, y, z) => l.reqntid = Some([x, y, z]),
                T::MaxNtid(x, y, z) => l.maxntid = Some(x as u64 * y as u64 * z as u64),
                T::ReqNCtaPerCluster(x, y, z) => l.reqnctapercluster = Some([x, y, z]),
                T::ExplicitCluster => l.explicitcluster = true,
                T::BlocksAreClusters => l.blocksareclusters = true,
                _ => {}
            }
        }
        out.insert(name.to_string(), l);
    }
    out
}

/// Writable module-scope device variable, a slice of the globals buffer
#[derive(Clone, Debug)]
pub struct DeviceGlobal {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}

/// `.address_size 32` modules (ptx's convert_32bit_to_64bit pass): every kernel takes, after
/// its own parameters, a 64-bit base and a 32-bit pseudo-pointer per module variable; 32-bit
/// addresses are offsets from the base.
#[derive(Clone, Debug, Default)]
pub struct Module32 {
    /// kernel name -> number of its source (explicit) parameters
    pub explicit_params: std::collections::HashMap<String, usize>,
    /// module variables: (name, initial bytes, alignment), in hidden-argument order
    pub globals: Vec<(String, Vec<u8>, u32)>,
}

#[derive(Clone, Debug)]
pub struct CompiledModule {
    pub module32: Option<Module32>,
    pub kernels: Vec<Kernel>,
    pub globals: Vec<DeviceGlobal>,
    /// Initial contents of the device-globals buffer
    pub globals_init: Vec<u8>,
    /// addresses in the initializers, written when the buffer is allocated
    pub globals_relocs: Vec<ffi::ZludaAirReloc>,
    pub metallib: Vec<u8>,
    /// Textual AIR of the whole module (only when requested)
    pub air_text: Option<String>,
    /// ZLUDA's LLVM IR before AIR lowering (only when requested)
    pub zluda_ir_text: Option<String>,
}

#[derive(Default, Clone, Copy)]
pub struct Options {
    pub keep_text: bool,
    /// keep doubles and directed roundings in the AIR (for llvm-air2agx, which emulates them)
    pub portable_air: bool,
    /// emulate binary64 in the lowering itself, as for Metal with `ZLUDA_METAL_AIR_WRITER=0`, even where the AIR
    /// writer or the Linux test shim would take the doubles (tests of the emulation)
    pub emulate_f64: bool,
    /// floating point mode fast or fast-ftz (see [`FpMode`]): results within a few ulp of PTX's
    pub fp_fast: bool,
    /// floating point mode fast-ftz: binary32 denormals flushed
    pub fp_ftz: bool,
    /// shared memory in per-CTA device memory (for a launch whose shared memory exceeds the threadgroup memory),
    /// with this many bytes of dynamic shared memory
    pub spill_shared: Option<u32>,
}

/// Floating point accuracy, ZLUDA_FP_MODE:
///
/// * `fast` (the default): within a few ulp of PTX's results. Division and square root are the hardware's
///   (1-2 ulp), the `.approx` transcendentals (sin, cos, ex2, lg2, tanh, rsqrt, and their half precision forms)
///   short single precision evaluations instead of the formal model's correctly rounded ones, NaN results keep
///   the hardware's bit patterns. Denormals are IEEE (as CUDA's default `-ftz=false`), operations with directed
///   rounding exact, double precision exact (software).
/// * `fast-ftz`: `fast`, and single precision denormal operands and results flushed to zero, as CUDA's
///   `-ftz=true` (`--use_fast_math`): the hardware's own arithmetic, cheapest.
/// * `strict`: bit for bit PTX as PTX-formalization's model defines it: IEEE single precision with
///   denormals, correctly rounded division and square root, the model's transcendentals, canonical NaN.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FpMode {
    Fast,
    FastFtz,
    Strict,
}

impl FpMode {
    pub fn from_env() -> FpMode {
        match std::env::var("ZLUDA_FP_MODE").as_deref() {
            Ok("strict") | Ok("exact") => FpMode::Strict,
            Ok("fast-ftz") | Ok("ftz") => FpMode::FastFtz,
            _ => FpMode::Fast,
        }
    }
    /// the compile options of the mode
    pub fn apply(self, o: Options) -> Options {
        Options { fp_fast: self != FpMode::Strict, fp_ftz: self == FpMode::FastFtz, ..o }
    }
}

pub fn compile_ptx(ptx: &str, opts: Options) -> Result<CompiledModule, String> {
    // ZLUDA_COMPILE_TIMES=1: the time of each phase on stderr (air_lower.cpp adds its own)
    let times = std::env::var_os("ZLUDA_COMPILE_TIMES").is_some();
    let t0 = std::time::Instant::now();
    let mut lap = |what: &str| {
        if times {
            eprintln!("zluda-compile-time {what} {:.2} ms", t0.elapsed().as_secs_f64() * 1e3);
        }
    };
    let ptx = ptx_parser::preprocess(ptx);
    let ast = ptx_parser::parse_module_checked(&ptx).map_err(|errs| {
        errs.iter()
            .map(|e| format!("{e:?}"))
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    lap("parse");
    let launch = launch_directives(&ast);
    let module = ptx::to_llvm_module(
        ast,
        ptx::Attributes {
            clock_rate: 1_398_000,
        },
        |_| {},
    )
    .map_err(|e| format!("PTX translation failed: {e}"))?;
    let zluda_ir_text = opts
        .keep_text
        .then(|| module.llvm_ir.print_module_to_string().to_str().to_string());
    let main_bc = module.llvm_ir.write_bitcode_to_memory();
    let attributes_bc = module.attributes_ir.write_bitcode_to_memory();
    lap("translate");
    let writer = if opts.portable_air { None } else { air_writer()? };
    let mut lowered = lower_to_air(&main_bc, &attributes_bc, opts.keep_text, opts.portable_air, opts.fp_fast, opts.fp_ftz,
                                   // the writer emulates doubles and directed roundings; the Linux test shim runs both
                                   // natively (directed roundings between switches of the host's rounding mode)
                                   if !opts.emulate_f64
                                       && (writer.is_some() || (cfg!(not(target_os = "macos")) && !crate::backend::use_remote()))
                                   {
                                       2
                                   } else {
                                       0
                                   },
                                   opts.spill_shared)?;
    for k in &mut lowered.kernels {
        if let Some(l) = launch.get(&k.name) {
            k.launch = l.clone();
        }
    }
    lap("air-lower");
    {
        if let Some(writer) = writer {
            rewrite_for_metal(&writer, &mut lowered.kernels)?;
            lap("air-write");
        }
    }
    let metallib = write_metallib(&lowered.kernels)?;
    lap("metallib");
    let module32 = module.metadata32.as_ref().map(|m| Module32 {
        explicit_params: m
            .explicit_args_size_align
            .iter()
            .map(|(k, a)| (k.clone(), a.len()))
            .collect(),
        globals: m
            .globals
            .iter()
            .map(|g| (g.name.clone(), g.initializer.clone(), g.align))
            .collect(),
    });
    Ok(CompiledModule {
        module32,
        kernels: lowered.kernels,
        globals: lowered.globals,
        globals_init: lowered.globals_init,
        globals_relocs: lowered.relocs,
        air_text: lowered.text,
        metallib,
        zluda_ir_text,
    })
}

struct Lowered {
    kernels: Vec<Kernel>,
    globals: Vec<DeviceGlobal>,
    globals_init: Vec<u8>,
    relocs: Vec<ffi::ZludaAirReloc>,
    text: Option<String>,
}

fn lower_to_air(
    main_bc: &[u8],
    attributes_bc: &[u8],
    want_text: bool,
    portable_air: bool,
    fp_fast: bool,
    fp_ftz: bool,
    keep_f64: i32,
    spill_shared: Option<u32>,
) -> Result<Lowered, String> {
    let impl_bc = impl_library();
    let input = ffi::ZludaAirInput {
        main_bc: main_bc.as_ptr(),
        main_len: main_bc.len(),
        attributes_bc: attributes_bc.as_ptr(),
        attributes_len: attributes_bc.len(),
        impl_bc: impl_bc.as_ptr(),
        impl_len: impl_bc.len(),
        want_text: want_text as i32,
        portable_air: portable_air as i32,
        fp_fast: fp_fast as i32,
        fp_ftz: fp_ftz as i32,
        keep_f64,
        spill_shared: spill_shared.map_or(u64::MAX, |n| n as u64),
    };
    let mut output = ffi::ZludaAirOutput {
        kernels: ptr::null_mut(),
        kernel_count: 0,
        globals: ptr::null_mut(),
        global_count: 0,
        globals_init: ptr::null_mut(),
        globals_size: 0,
        module_text: ptr::null_mut(),
        relocs: ptr::null_mut(),
        reloc_count: 0,
    };
    let mut error = ptr::null_mut();
    // one lowering at a time: cpp/air_lower.cpp keeps its options (keep_f64, fp modes, spilled shared memory, ...) in
    // file-level globals, which two modules compiled at once with different options would share
    static LOWER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let result = {
        let _one = LOWER.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { ffi::zluda_air_lower(&input, &mut output, &mut error) }
    };
    if result != 0 {
        let msg = unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned();
        unsafe { ffi::zluda_air_free_string(error) };
        return Err(msg);
    }
    let mut kernels = Vec::new();
    for i in 0..output.kernel_count {
        let k = unsafe { &*output.kernels.add(i) };
        let params = (0..k.param_count)
            .map(|p| unsafe {
                KernelParam {
                    offset: *k.param_offsets.add(p),
                    size: *k.param_sizes.add(p),
                }
            })
            .collect();
        kernels.push(Kernel {
            name: unsafe { CStr::from_ptr(k.name) }
                .to_string_lossy()
                .into_owned(),
            params,
            params_size: k.params_size,
            dynamic_shared: k.dynamic_shared != 0,
            static_shared: k.static_shared,
            air: unsafe { std::slice::from_raw_parts(k.air, k.air_len) }.to_vec(),
            globals_param_offset: (k.globals_param_offset != u64::MAX)
                .then_some(k.globals_param_offset),
            dyn_smem_param_offset: (k.dyn_smem_param_offset != u64::MAX).then_some(k.dyn_smem_param_offset),
            percta: (k.percta_param_offset != u64::MAX).then_some((k.percta_param_offset, k.percta_bytes)),
            cluster: k.cluster.map(|d| d.max(1)),
            spill: (k.spill_bytes != 0).then_some((k.spill_offset, k.spill_bytes)),
            launch: LaunchDirectives::default(),
        });
    }
    let globals = (0..output.global_count)
        .map(|i| unsafe {
            let g = &*output.globals.add(i);
            DeviceGlobal {
                name: CStr::from_ptr(g.name).to_string_lossy().into_owned(),
                offset: g.offset,
                size: g.size,
            }
        })
        .collect();
    let globals_init =
        unsafe { std::slice::from_raw_parts(output.globals_init, output.globals_size as usize) }
            .to_vec();
    let relocs = unsafe { std::slice::from_raw_parts(output.relocs, output.reloc_count) }.to_vec();
    let text = (!output.module_text.is_null()).then(|| {
        unsafe { CStr::from_ptr(output.module_text) }
            .to_string_lossy()
            .into_owned()
    });
    unsafe { ffi::zluda_air_free(&mut output) };
    Ok(Lowered {
        kernels,
        globals,
        globals_init,
        relocs,
        text,
    })
}

/// The tool that re-encodes our (current LLVM) AIR modules as the bitcode Metal's AIR reader accepts: the LLVM
/// fork's `llc` (its AIR target's writer, typed pointers, LLVM-5-era records). `ZLUDA_METAL_AIR_WRITER` names it
/// ("0" or "" disables the step); on macOS it is needed (Metal rejects the bitcode otherwise) and defaults to
/// `llc-air` on the PATH (as for the AIR service backend); elsewhere (the Linux shim reads our bitcode as is) it
/// runs only when set.
fn air_writer() -> Result<Option<std::path::PathBuf>, String> {
    match std::env::var_os("ZLUDA_METAL_AIR_WRITER") {
        Some(v) if v.is_empty() || v == "0" => Ok(None),
        Some(v) => Ok(Some(v.into())),
        None if cfg!(target_os = "macos") || crate::backend::use_remote() => Ok(Some("llc-air".into())),
        None => Ok(None),
    }
}

/// Each kernel's AIR through the writer (in parallel): `llc -O0 -march=air -filetype=obj -air-output=air
/// -air-prelowered`, which keeps our lowering and only legalizes what Metal cannot take (switch, fneg, bfloat
/// functions, which Metal's compiler does not finish compiling, and doubles, emulated in software) before
/// serializing
fn rewrite_for_metal(writer: &std::path::Path, kernels: &mut [Kernel]) -> Result<(), String> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let run = |air: &[u8]| -> Result<Vec<u8>, String> {
        let mut child = Command::new(writer)
            .args(["-O0", "-march=air", "-filetype=obj", "-air-output=air", "-air-prelowered", "-", "-o", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("AIR writer {}: {e} (set ZLUDA_METAL_AIR_WRITER to the LLVM fork's llc)", writer.display()))?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let (out, err) = std::thread::scope(|sc| {
            sc.spawn(move || {
                let _ = stdin.write_all(air);
            });
            let e = sc.spawn(move || {
                let mut e = String::new();
                let _ = stderr.read_to_string(&mut e);
                e
            });
            let mut o = Vec::new();
            let _ = stdout.read_to_end(&mut o);
            (o, e.join().unwrap_or_default())
        });
        let status = child.wait().map_err(|e| e.to_string())?;
        if !status.success() || out.is_empty() {
            return Err(format!("AIR writer failed: {}", err.trim()));
        }
        Ok(out)
    };
    let results: Vec<Result<Vec<u8>, String>> = std::thread::scope(|sc| {
        let hs: Vec<_> = kernels.iter().map(|k| sc.spawn(|| run(&k.air))).collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("AIR writer thread panicked".into()))).collect()
    });
    for (k, r) in kernels.iter_mut().zip(results) {
        k.air = r.map_err(|e| format!("kernel {}: {e}", k.name))?;
    }
    Ok(())
}

pub fn write_metallib(kernels: &[Kernel]) -> Result<Vec<u8>, String> {
    let names: Vec<CString> = kernels
        .iter()
        .map(|k| CString::new(k.name.clone()).unwrap())
        .collect();
    let functions: Vec<ffi::ZludaMetallibFunction> = kernels
        .iter()
        .zip(names.iter())
        .map(|(k, n)| ffi::ZludaMetallibFunction {
            name: n.as_ptr(),
            air: k.air.as_ptr(),
            air_len: k.air.len(),
        })
        .collect();
    let mut out = ptr::null_mut();
    let mut len = 0usize;
    if unsafe { ffi::zluda_metallib_write(functions.as_ptr(), functions.len(), &mut out, &mut len) }
        != 0
    {
        return Err("failed to write metallib".to_string());
    }
    let data = unsafe { std::slice::from_raw_parts(out, len) }.to_vec();
    unsafe { ffi::zluda_metallib_free(out) };
    Ok(data)
}

/// A function stored in a metallib
#[derive(Clone, Debug)]
pub struct MetallibFunction {
    pub name: String,
    /// 2 for kernels
    pub function_type: u8,
    /// AIR bitcode (without the bitcode wrapper)
    pub air: Vec<u8>,
}

/// Parses a metallib produced by [`write_metallib`] (checks the function hashes)
pub fn read_metallib(data: &[u8]) -> Result<Vec<MetallibFunction>, String> {
    let mut entries = ptr::null_mut();
    let mut count = 0usize;
    let mut error = ptr::null_mut();
    if unsafe {
        ffi::zluda_metallib_read(
            data.as_ptr(),
            data.len(),
            &mut entries,
            &mut count,
            &mut error,
        )
    } != 0
    {
        let msg = unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned();
        unsafe { ffi::zluda_air_free_string(error) };
        return Err(msg);
    }
    let result = (0..count)
        .map(|i| unsafe {
            let e = &*entries.add(i);
            MetallibFunction {
                name: CStr::from_ptr(e.name).to_string_lossy().into_owned(),
                function_type: e.type_,
                air: std::slice::from_raw_parts(e.air, e.air_len).to_vec(),
            }
        })
        .collect();
    unsafe { ffi::zluda_metallib_free_entries(entries, count) };
    Ok(result)
}
