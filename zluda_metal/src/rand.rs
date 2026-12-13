//! cuRAND's host API on the AGX backend (ZLUDA_METAL_BACKEND=agx): the curand* entry points, exported from this
//! library (a `libcurand.so.10` link to libzluda_metal.so serves applications linked with cuRAND).
//!
//! The device code is MLIR (rand/gen_kernels.py, the GPU dialect) compiled by the LLVM fork's MLIR like cuBLAS's
//! (src/blas.rs): GPU -> AIR -> an AGX object. Every pseudo-random generator type is Philox4x32-10 (the published
//! counter-based generator of Salmon et al., SC 2011) keyed by the seed: the sequences are this library's own, with
//! cuRAND's distributions and API semantics (an offset advanced by each call, uniform values in (0, 1], normal
//! values in pairs), not NVIDIA's bit patterns. Host generators (curandCreateGeneratorHost) run the same algorithm
//! here, with the same results. Quasi-random generators are not implemented (CURAND_STATUS_TYPE_ERROR).
//!
//! Implemented (README, cuRAND): curandCreateGenerator / CreateGeneratorHost / DestroyGenerator,
//! SetPseudoRandomGeneratorSeed, SetGeneratorOffset, SetGeneratorOrdering, SetStream, GetVersion, GetProperty;
//! Generate (u32), GenerateUniform, GenerateUniformDouble, GenerateNormal, GenerateNormalDouble,
//! GenerateLogNormal, GenerateLogNormalDouble, GenerateSeeds.
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::agx::{self, Arg};
use std::collections::HashMap;
use std::os::raw::{c_int, c_void};
use std::sync::{Mutex, OnceLock};

pub type curandStatus_t = c_int;
pub const CURAND_STATUS_SUCCESS: curandStatus_t = 0;
pub const CURAND_STATUS_NOT_INITIALIZED: curandStatus_t = 101;
pub const CURAND_STATUS_ALLOCATION_FAILED: curandStatus_t = 102;
pub const CURAND_STATUS_TYPE_ERROR: curandStatus_t = 103;
pub const CURAND_STATUS_OUT_OF_RANGE: curandStatus_t = 104;
pub const CURAND_STATUS_LENGTH_NOT_MULTIPLE: curandStatus_t = 105;
pub const CURAND_STATUS_LAUNCH_FAILURE: curandStatus_t = 201;
pub const CURAND_STATUS_INTERNAL_ERROR: curandStatus_t = 999;

// curandRngType_t: the pseudo-random types (all Philox here)
const PSEUDO_TYPES: [c_int; 6] = [100, 101, 121, 141, 142, 161];

type R = Result<(), curandStatus_t>;

fn status(r: R) -> curandStatus_t {
    match r {
        Ok(()) => CURAND_STATUS_SUCCESS,
        Err(e) => e,
    }
}

fn fail(msg: impl std::fmt::Display, st: curandStatus_t) -> curandStatus_t {
    if std::env::var_os("ZLUDA_RAND_TRACE").is_some() || st == CURAND_STATUS_LAUNCH_FAILURE {
        eprintln!("[zluda rand] {msg}");
    }
    st
}

fn library() -> Result<&'static agx::Library, curandStatus_t> {
    static LIB: OnceLock<Result<agx::Library, String>> = OnceLock::new();
    LIB.get_or_init(|| agx::Library::from_object(include_bytes!(concat!(env!("OUT_DIR"), "/zluda_rand.agx.o"))))
        .as_ref()
        .map_err(|e| fail(format!("cannot load the cuRAND kernels: {e}"), CURAND_STATUS_INITIALIZATION_FAILED))
}
const CURAND_STATUS_INITIALIZATION_FAILED: curandStatus_t = 203;

fn kernel(name: &str) -> Result<agx::Kernel, curandStatus_t> {
    static CACHE: OnceLock<Mutex<HashMap<String, agx::Kernel>>> = OnceLock::new();
    let c = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(k) = c.lock().unwrap().get(name) {
        return Ok(k.clone());
    }
    let k = library()?.kernel(name).map_err(|e| fail(e, CURAND_STATUS_INTERNAL_ERROR))?;
    c.lock().unwrap().insert(name.to_string(), k.clone());
    Ok(k)
}

const BLOCK: u32 = 256;

fn launch(name: &str, threads: u64, args: &[Arg]) -> R {
    if crate::cuda::current_sticky() != 0 {
        return Err(CURAND_STATUS_LAUNCH_FAILURE);
    }
    let grid = threads.div_ceil(BLOCK as u64).clamp(1, 1 << 16) as u32;
    match crate::cuda::launch_result(kernel(name)?.launch_args([grid, 1, 1], [BLOCK, 1, 1], args, 0)) {
        0 => Ok(()),
        e => Err(fail(format!("{name}: launch failed ({e})"), CURAND_STATUS_LAUNCH_FAILURE)),
    }
}

fn u32v(v: u32) -> Arg<'static> {
    Arg::Value(v.to_le_bytes().to_vec())
}

// ================================================================================================= Philox4x32-10

const M0: u32 = 0xD251_1F53;
const M1: u32 = 0xCD9E_8D57;
const W0: u32 = 0x9E37_79B9;
const W1: u32 = 0xBB67_AE85;

/// The four words of block b under the key (seed lo, seed hi)
pub fn philox(b: u64, seed: u64) -> [u32; 4] {
    let mut c = [b as u32, (b >> 32) as u32, 0, 0];
    let mut k = [seed as u32, (seed >> 32) as u32];
    for _ in 0..10 {
        let p0 = (M0 as u64) * (c[0] as u64);
        let p1 = (M1 as u64) * (c[2] as u64);
        c = [
            ((p1 >> 32) as u32) ^ c[1] ^ k[0],
            p1 as u32,
            ((p0 >> 32) as u32) ^ c[3] ^ k[1],
            p0 as u32,
        ];
        k = [k[0].wrapping_add(W0), k[1].wrapping_add(W1)];
    }
    c
}

fn uniform32(x: u32) -> f32 {
    ((x >> 8) as f32) * (1.0 / 16777216.0) + 1.0 / 16777216.0
}

fn uniform64(hi: u32, lo: u32) -> f64 {
    let w = ((hi as u64) << 32) | lo as u64;
    ((w >> 11) as f64) * (1.0 / 9007199254740992.0) + 1.0 / 9007199254740992.0
}

// ================================================================================================= generators

#[derive(Clone, Copy, PartialEq)]
enum Out {
    U32,
    F32,
    F64,
}

pub struct Generator {
    seed: u64,
    offset: u64,
    host: bool,
    stream: *mut c_void,
}
pub type curandGenerator_t = *mut Generator;

unsafe fn gen<'a>(g: curandGenerator_t) -> Result<&'a mut Generator, curandStatus_t> {
    g.as_mut().ok_or(CURAND_STATUS_NOT_INITIALIZED)
}

/// Values [offset, offset + n) of the generator's stream to out; mode 0 uniform, 1 normal, 2 log-normal
unsafe fn generate(g: curandGenerator_t, out: *mut c_void, n: usize, kind: Out, mode: u32, mean: f64, sd: f64) -> R {
    let g = gen(g)?;
    if n == 0 {
        return Ok(());
    }
    if out.is_null() {
        return Err(CURAND_STATUS_OUT_OF_RANGE);
    }
    if mode != 0 && n % 2 != 0 {
        return Err(CURAND_STATUS_LENGTH_NOT_MULTIPLE);
    }
    if n > i32::MAX as usize {
        return Err(CURAND_STATUS_OUT_OF_RANGE);
    }
    let start = g.offset;
    let per = if kind == Out::F64 { 2 } else { 4 };
    if g.host {
        host_generate(g.seed, start, out, n, kind, mode, mean, sd);
    } else {
        if !crate::backend::use_agx() {
            return Err(fail("cuRAND needs ZLUDA_METAL_BACKEND=agx", CURAND_STATUS_INITIALIZATION_FAILED));
        }
        let blocks = (start + n as u64).div_ceil(per) - start / per;
        let mut args = vec![u32v(n as u32), u32v(start as u32), u32v((start >> 32) as u32), u32v(g.seed as u32),
                            u32v((g.seed >> 32) as u32)];
        let suf = ["u", "n", "ln"][(mode as usize).min(2)];
        let name = &*match kind {
            Out::U32 => "rand_u32".to_string(),
            Out::F32 => {
                args.extend([u32v(mode), Arg::Value((mean as f32).to_le_bytes().to_vec()),
                             Arg::Value((sd as f32).to_le_bytes().to_vec())]);
                format!("rand_f32_{suf}")
            }
            Out::F64 => {
                // mode 3: the standard normal (mean +0, sd 1), z itself (gen_kernels.py dist)
                let km = if mode == 1 && mean.to_bits() == 0 && sd == 1.0 { 3 } else { mode };
                args.extend([u32v(km), Arg::Value(mean.to_le_bytes().to_vec()), Arg::Value(sd.to_le_bytes().to_vec())]);
                format!("rand_f64_{suf}")
            }
        };
        args.push(Arg::Addr(out as u64));
        if kind == Out::F64 {
            args.push(Arg::Addr(log_table()?));
        }
        if std::env::var_os("ZLUDA_RAND_TRACE").is_some() {
            eprintln!("[zluda rand] {name} n {n} start {start} blocks {blocks} out {:#x} range {:?}", out as u64,
                      agx::range(out as u64));
        }
        launch(name, blocks, &args)?;
    }
    // the next call continues the stream, as cuRAND's (normal values in whole pairs)
    g.offset = start + n as u64;
    Ok(())
}

/// The f64 kernels' table, uploaded once: for log (gen_kernels.py log64t) (1 / c, -log(1 / c)) at the centre c of each
/// of the 16384 bit slices of [0.6875, 1.375); then (cos, sin) of 2 pi j / 16384 (box_muller64); then k ln 2;
/// then 2^(j / 8192) (exp64t)
fn log_table() -> Result<u64, curandStatus_t> {
    static T: OnceLock<Option<u64>> = OnceLock::new();
    T.get_or_init(|| unsafe {
        const OFF: u64 = 0x3fe6000000000000;
        let mut b = Vec::with_capacity((16384 + 16384) * 16);
        for i in 0..16384u64 {
            let c = f64::from_bits(OFF + (i << 38) + (1 << 37));
            let invc = 1.0 / c;
            b.extend_from_slice(&invc.to_le_bytes());
            b.extend_from_slice(&(-invc.ln()).to_le_bytes());
        }
        // then (cos, sin) of 2 pi j / 16384 (box_muller64's angles)
        for j in 0..16384 {
            let (sn, cs) = (std::f64::consts::TAU * j as f64 / 16384.0).sin_cos();
            b.extend_from_slice(&cs.to_le_bytes());
            b.extend_from_slice(&sn.to_le_bytes());
        }
        // then k ln 2 for k in [-64, 63] (log64t's k, its f64 product as the kernel rounded it)
        for k in -64..64i32 {
            b.extend_from_slice(&(k as f64 * std::f64::consts::LN_2).to_le_bytes());
        }
        // then 2^(j / 8192) (gen_kernels.py exp64t)
        for j in 0..8192 {
            b.extend_from_slice(&(j as f64 / 8192.0).exp2().to_le_bytes());
        }
        let p = agx::alloc(b.len() as u64).ok()?;
        let (h, n) = agx::host_pointer(p)?;
        if (n as usize) < b.len() {
            return None;
        }
        std::ptr::copy_nonoverlapping(b.as_ptr(), h, b.len());
        Some(p)
    }).ok_or(CURAND_STATUS_ALLOCATION_FAILED)
}

unsafe fn host_generate(seed: u64, start: u64, out: *mut c_void, n: usize, kind: Out, mode: u32, mean: f64, sd: f64) {
    let normal = |u: f64, v: f64| {
        let r = (-2.0 * u.ln()).sqrt();
        let t = v * std::f64::consts::TAU;
        (r * t.cos(), r * t.sin())
    };
    let pick = |u: f64, z: f64| match mode {
        0 => u,
        1 => mean + sd * z,
        _ => (mean + sd * z).exp(),
    };
    match kind {
        Out::U32 | Out::F32 => {
            for k in 0..n {
                let v = start + k as u64;
                let w = philox(v / 4, seed);
                let lane = (v % 4) as usize;
                if kind == Out::U32 {
                    *(out as *mut u32).add(k) = w[lane];
                    continue;
                }
                let u: Vec<f32> = w.iter().map(|&x| uniform32(x)).collect();
                // the device's f32 arithmetic
                let pair = lane / 2 * 2;
                let r = (-2.0f32 * u[pair].ln()).sqrt();
                let t = u[pair + 1] * std::f32::consts::TAU;
                let z = if lane % 2 == 0 { r * t.cos() } else { r * t.sin() };
                let val = match mode {
                    0 => u[lane],
                    1 => (mean as f32) + (sd as f32) * z,
                    _ => ((mean as f32) + (sd as f32) * z).exp(),
                };
                *(out as *mut f32).add(k) = val;
            }
        }
        Out::F64 => {
            for k in 0..n {
                let v = start + k as u64;
                let w = philox(v / 2, seed);
                let (u0, u1) = (uniform64(w[0], w[1]), uniform64(w[2], w[3]));
                let (z0, z1) = normal(u0, u1);
                let val = if v % 2 == 0 { pick(u0, z0) } else { pick(u1, z1) };
                *(out as *mut f64).add(k) = val;
            }
        }
    }
}

unsafe fn create(g: *mut curandGenerator_t, kind: c_int, host: bool) -> R {
    if g.is_null() {
        return Err(CURAND_STATUS_OUT_OF_RANGE);
    }
    if !PSEUDO_TYPES.contains(&kind) {
        return Err(fail(format!("cuRAND: generator type {kind} is not supported (pseudo-random only)"),
                        CURAND_STATUS_TYPE_ERROR));
    }
    if !host {
        if !crate::backend::use_agx() {
            return Err(fail("cuRAND needs ZLUDA_METAL_BACKEND=agx", CURAND_STATUS_INITIALIZATION_FAILED));
        }
        library()?;
    }
    // cuRAND's default seed
    *g = Box::into_raw(Box::new(Generator { seed: 0, offset: 0, host, stream: std::ptr::null_mut() }));
    Ok(())
}

// ================================================================================================= entry points

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> curandStatus_t {
            // the work already queued on the context's streams comes first (stream order); refused during a capture
            if !crate::cuda::library_sync(stringify!($name)) {
                return CURAND_STATUS_LAUNCH_FAILURE;
            }
            status((|| -> R { $body })())
        }
    )*};
}

entry! {
    fn curandCreateGenerator(g: *mut curandGenerator_t, kind: c_int) {
        create(g, kind, false)
    }
    fn curandCreateGeneratorHost(g: *mut curandGenerator_t, kind: c_int) {
        create(g, kind, true)
    }
    fn curandDestroyGenerator(g: curandGenerator_t) {
        gen(g)?;
        drop(Box::from_raw(g));
        Ok(())
    }
    fn curandSetPseudoRandomGeneratorSeed(g: curandGenerator_t, seed: u64) {
        let g = gen(g)?;
        g.seed = seed;
        g.offset = 0;
        Ok(())
    }
    fn curandSetGeneratorOffset(g: curandGenerator_t, offset: u64) {
        gen(g)?.offset = offset;
        Ok(())
    }
    fn curandSetGeneratorOrdering(g: curandGenerator_t, _order: c_int) {
        // one ordering: every ordering gives this stream
        gen(g)?;
        Ok(())
    }
    fn curandSetStream(g: curandGenerator_t, s: *mut c_void) {
        gen(g)?.stream = s;
        Ok(())
    }
    fn curandGenerateSeeds(g: curandGenerator_t) {
        gen(g)?;
        Ok(())
    }
    fn curandGetVersion(v: *mut c_int) {
        if v.is_null() {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        *v = 10304;
        Ok(())
    }
    fn curandGetProperty(kind: c_int, v: *mut c_int) {
        if v.is_null() {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        *v = match kind {
            0 => 10,
            1 => 3,
            2 => 4,
            _ => return Err(CURAND_STATUS_OUT_OF_RANGE),
        };
        Ok(())
    }
    fn curandGenerate(g: curandGenerator_t, out: *mut u32, n: usize) {
        generate(g, out as *mut c_void, n, Out::U32, 0, 0.0, 0.0)
    }
    fn curandGenerateUniform(g: curandGenerator_t, out: *mut f32, n: usize) {
        generate(g, out as *mut c_void, n, Out::F32, 0, 0.0, 0.0)
    }
    fn curandGenerateUniformDouble(g: curandGenerator_t, out: *mut f64, n: usize) {
        generate(g, out as *mut c_void, n, Out::F64, 0, 0.0, 0.0)
    }
    fn curandGenerateNormal(g: curandGenerator_t, out: *mut f32, n: usize, mean: f32, sd: f32) {
        generate(g, out as *mut c_void, n, Out::F32, 1, mean as f64, sd as f64)
    }
    fn curandGenerateNormalDouble(g: curandGenerator_t, out: *mut f64, n: usize, mean: f64, sd: f64) {
        generate(g, out as *mut c_void, n, Out::F64, 1, mean, sd)
    }
    fn curandGenerateLogNormal(g: curandGenerator_t, out: *mut f32, n: usize, mean: f32, sd: f32) {
        generate(g, out as *mut c_void, n, Out::F32, 2, mean as f64, sd as f64)
    }
    fn curandGenerateLogNormalDouble(g: curandGenerator_t, out: *mut f64, n: usize, mean: f64, sd: f64) {
        generate(g, out as *mut c_void, n, Out::F64, 2, mean, sd)
    }
}

#[cfg(test)]
mod tests {
    use super::philox;

    #[test]
    fn philox_known_answers() {
        // Random123's kat_vectors for philox4x32_10: counter 0, key 0 and counter / key all ones
        let zero = {
            let mut c = [0u32; 4];
            let mut k = [0u32; 2];
            for _ in 0..10 {
                let p0 = (super::M0 as u64) * (c[0] as u64);
                let p1 = (super::M1 as u64) * (c[2] as u64);
                c = [((p1 >> 32) as u32) ^ c[1] ^ k[0], p1 as u32, ((p0 >> 32) as u32) ^ c[3] ^ k[1], p0 as u32];
                k = [k[0].wrapping_add(super::W0), k[1].wrapping_add(super::W1)];
            }
            c
        };
        assert_eq!(zero, [0x6627e8d5, 0xe169c58d, 0xbc57ac4c, 0x9b00dbd8]);
        assert_eq!(philox(0, 0), zero);
    }
}
