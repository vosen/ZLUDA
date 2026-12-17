//! cuRAND's host API on the AGX backend (ZLUDA_METAL_BACKEND=agx): the curand* entry points, exported from this
//! library (a `libcurand.so.10` link to libzluda_metal.so serves applications linked with cuRAND).
//!
//! The device code is MLIR (rand/gen_kernels.py, the GPU dialect) compiled by the LLVM fork's MLIR like cuBLAS's
//! (src/blas.rs): GPU -> AIR -> an AGX object. Every pseudo-random generator type is Philox4x32-10 (the published
//! counter-based generator of Salmon et al., SC 2011) keyed by the seed (with a constant of the type mixed in,
//! except for PHILOX4_32_10, so the types give different streams): the sequences are this library's own, with
//! cuRAND's distributions and API semantics (an offset advanced by each call, uniform values in (0, 1], normal
//! values in pairs), not NVIDIA's bit patterns. Host generators (curandCreateGeneratorHost) run the same algorithm
//! here, with the same results. Poisson and binomial values draw from substreams of the same Philox key (rand/gen_extra.py).
//! Quasi-random generators are Sobol sequences (32 and 64 bit, scrambled or not, up to 20000 dimensions) with
//! direction numbers from our own table: primitive polynomials in increasing order (found by search) and odd initial
//! values from a fixed generator. Host generators of Poisson and Sobol values run the device kernels into a
//! temporary buffer and copy it to the host.
//!
//! Implemented (README, cuRAND): curandCreateGenerator / CreateGeneratorHost / DestroyGenerator,
//! SetPseudoRandomGeneratorSeed, SetGeneratorOffset, SetGeneratorOrdering, SetStream, GetVersion, GetProperty;
//! Generate (u32), GenerateUniform, GenerateUniformDouble, GenerateNormal, GenerateNormalDouble,
//! GenerateLogNormal, GenerateLogNormalDouble, GeneratePoisson / PoissonMethod, GenerateBinomial / BinomialMethod,
//! GenerateLongLong (Sobol 64), GenerateSeeds,
//! SetQuasiRandomGeneratorDimensions; GetDirectionVectors32 / 64 and GetScrambleConstants32 / 64 (this library's
//! own tables, see `tables`).
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::agx::{self, Arg};
use crate::mlirlib::{f32a, f64a, i32a, i64a, ptr, Tmp};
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

// curandRngType_t: the pseudo-random types (all Philox here) and the quasi-random ones (Sobol)
const PSEUDO_TYPES: [c_int; 6] = [100, 101, 121, 141, 142, 161];
const QUASI_DEFAULT: c_int = 200;
const SOBOL32: c_int = 201;
const SCRAMBLED_SOBOL32: c_int = 202;
const SOBOL64: c_int = 203;
const SCRAMBLED_SOBOL64: c_int = 204;
/// Sobol dimensions supported (as cuRAND)
const MAX_DIMS: u32 = 20000;

fn quasi(ty: c_int) -> bool {
    matches!(ty, QUASI_DEFAULT | SOBOL32 | SCRAMBLED_SOBOL32 | SOBOL64 | SCRAMBLED_SOBOL64)
}
fn wide(ty: c_int) -> bool {
    matches!(ty, SOBOL64 | SCRAMBLED_SOBOL64)
}
fn scrambled(ty: c_int) -> bool {
    matches!(ty, SCRAMBLED_SOBOL32 | SCRAMBLED_SOBOL64)
}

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
    ty: c_int,
    seed: u64,
    /// 32-bit words consumed (pseudo), points consumed per dimension (quasi)
    offset: u64,
    host: bool,
    stream: *mut c_void,
    dims: u32,
    /// the Sobol direction numbers and scramble constants for `dims` (32- or 64-bit words)
    sobol: Option<(u32, Tmp, Tmp)>,
}
pub type curandGenerator_t = *mut Generator;

unsafe fn gen<'a>(g: curandGenerator_t) -> Result<&'a mut Generator, curandStatus_t> {
    g.as_mut().ok_or(CURAND_STATUS_NOT_INITIALIZED)
}

/// Values [offset, offset + n) of the generator's stream to out; mode 0 uniform, 1 normal, 2 log-normal
unsafe fn generate(g: curandGenerator_t, out: *mut c_void, n: usize, kind: Out, mode: u32, mean: f64, sd: f64) -> R {
    let g = gen(g)?;
    if quasi(g.ty) {
        let (name, size, extra) = match kind {
            Out::U32 if wide(g.ty) => return Err(CURAND_STATUS_TYPE_ERROR),
            Out::U32 => ("u", 4, vec![]),
            Out::F32 => ("f32", 4, vec![i32a(mode as i32), f32a(mean as f32), f32a(sd as f32)]),
            Out::F64 => ("f64", 8, vec![i32a(mode as i32), f64a(mean), f64a(sd)]),
        };
        return g.quasi_gen(out, n, size, name, extra);
    }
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
        host_generate(g.key(), start, out, n, kind, mode, mean, sd);
    } else {
        if !crate::backend::use_agx() {
            return Err(fail("cuRAND needs ZLUDA_METAL_BACKEND=agx", CURAND_STATUS_INITIALIZATION_FAILED));
        }
        let blocks = (start + n as u64).div_ceil(per) - start / per;
        let mut args = vec![u32v(n as u32), u32v(start as u32), u32v((start >> 32) as u32), u32v(g.key() as u32),
                            u32v((g.key() >> 32) as u32)];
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

impl Generator {
    /// The Philox key: the seed for PHILOX4_32_10, the seed with a constant of the type mixed in for the other
    /// pseudo-random types (so the types give different streams; DEFAULT is XORWOW, as in cuRAND)
    fn key(&self) -> u64 {
        match self.ty {
            161 => self.seed,
            t => {
                let t = if t == 100 { 101 } else { t };
                let mut x = t as u64;
                self.seed ^ splitmix(&mut x)
            }
        }
    }

    /// Runs `f` with a device output of `bytes`: the user's buffer, or for a host generator a temporary one copied
    /// to the host afterwards
    unsafe fn device_out(&self, out: *mut c_void, bytes: u64, f: impl FnOnce(u64) -> R) -> R {
        if out.is_null() {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        if !self.host {
            return f(out as u64);
        }
        let t = Tmp::new(bytes).map_err(|e| fail(e, CURAND_STATUS_ALLOCATION_FAILED))?;
        f(t.0)?;
        let v = crate::mlirlib::read_slice::<u8>(t.0, bytes as usize).ok_or(CURAND_STATUS_INTERNAL_ERROR)?;
        std::ptr::copy_nonoverlapping(v.as_ptr(), out as *mut u8, bytes as usize);
        Ok(())
    }

    fn sobol(&mut self) -> Result<(u64, u64), curandStatus_t> {
        if self.sobol.as_ref().map(|s| s.0) != Some(self.dims) {
            let w = wide(self.ty);
            let d = directions(self.dims, w);
            let mut s = 0x5C0B_0123u64;
            let scr: Vec<u64> = (0..self.dims).map(|_| if scrambled(self.ty) { splitmix(&mut s) } else { 0 }).collect();
            let alloc = |e: String| fail(e, CURAND_STATUS_ALLOCATION_FAILED);
            let (dt, st) = if w {
                (Tmp::with(&d).map_err(alloc)?, Tmp::with(&scr).map_err(alloc)?)
            } else {
                let d32: Vec<u32> = d.iter().map(|&v| (v >> 32) as u32).collect();
                let s32: Vec<u32> = scr.iter().map(|&v| v as u32).collect();
                (Tmp::with(&d32).map_err(alloc)?, Tmp::with(&s32).map_err(alloc)?)
            };
            self.sobol = Some((self.dims, dt, st));
        }
        let s = self.sobol.as_ref().unwrap();
        Ok((s.1 .0, s.2 .0))
    }

    /// `n` quasi-random results of `size` bytes, ordered by dimension: kernel `sobol{32,64}_{kind}`
    unsafe fn quasi_gen(&mut self, out: *mut c_void, n: usize, size: u64, kind: &str, extra: Vec<Arg<'static>>) -> R {
        if n % self.dims as usize != 0 {
            return Err(CURAND_STATUS_LENGTH_NOT_MULTIPLE);
        }
        if n == 0 {
            return Ok(());
        }
        let nn = i32::try_from(n).map_err(|_| CURAND_STATUS_OUT_OF_RANGE)?;
        let name = format!("sobol{}_{kind}", if wide(self.ty) { 64 } else { 32 });
        let (dirs, scr) = self.sobol()?;
        let mut args = vec![i32a(nn), i32a(self.dims as i32), i64a(self.offset as i64), ptr(dirs), ptr(scr)];
        args.extend(extra);
        self.device_out(out, n as u64 * size, |o| {
            args.push(ptr(o));
            launch(&name, n as u64, &args)
        })?;
        self.offset += (n / self.dims as usize) as u64;
        Ok(())
    }
}

/// Poisson(lambda) values from the generator's key: lambda < 12 by inversion of the CDF tabulated here, otherwise
/// PTRS (rand/gen_extra.py); each value advances the stream offset by one word
unsafe fn poisson(g: &mut Generator, out: *mut c_void, n: usize, lambda: f64) -> R {
    if !(lambda > 0.0) || lambda > 1e7 {
        return Err(CURAND_STATUS_OUT_OF_RANGE);
    }
    if quasi(g.ty) {
        return Err(CURAND_STATUS_TYPE_ERROR);
    }
    if n == 0 {
        return Ok(());
    }
    let nn = i32::try_from(n).map_err(|_| CURAND_STATUS_OUT_OF_RANGE)?;
    if g.host && !crate::backend::use_agx() {
        return Err(fail("cuRAND's Poisson values need ZLUDA_METAL_BACKEND=agx", CURAND_STATUS_INITIALIZATION_FAILED));
    }
    // lambda < 12 draws by inversion of this CDF (f64 sums, rounded), F(63) above any uniform
    let mut cdf = [0f32; 64];
    if lambda < 12.0 {
        let (mut p, mut f) = ((-lambda).exp(), 0.0);
        for (k, c) in cdf.iter_mut().enumerate() {
            f += p;
            *c = f as f32;
            p *= lambda / (k + 1) as f64;
        }
        cdf[63] = 2.0;
    }
    let t = Tmp::with(&cdf).map_err(|e| fail(e, CURAND_STATUS_ALLOCATION_FAILED))?;
    let mut args = vec![i32a(nn), i32a(g.key() as u32 as i32), i32a((g.key() >> 32) as u32 as i32), i64a(g.offset as i64),
                        f64a(lambda), ptr(t.0)];
    g.device_out(out, n as u64 * 4, |o| {
        args.push(ptr(o));
        launch("prng_poisson", n as u64, &args)
    })?;
    g.offset = g.offset.wrapping_add(n as u64);
    Ok(())
}

/// log x! - ((x + 1/2) log(x + 1) - (x + 1) + log(2 pi) / 2) (as rand/gen_extra.py's stirling_fc, in f64)
fn stirling_fc(x: f64) -> f64 {
    const FC: [f64; 10] = [
        0.08106146679532726, 0.04134069595540929, 0.02767792568499834, 0.02079067210376509, 0.01664469118982119,
        0.01387612882307075, 0.01189670994589177, 0.01041126526197209, 0.009255462182712733, 0.008330563433362871,
    ];
    if x < 9.5 {
        return FC[x as usize];
    }
    let iy = 1.0 / (x + 1.0);
    let iy2 = iy * iy;
    iy * (1.0 / 12.0 + iy2 * (-1.0 / 360.0 + iy2 / 1260.0))
}

/// Binomial(nb, p) values from the generator's key (rand/gen_extra.py's prng_binomial): for p' = min(p, 1 - p),
/// inversion of the CDF tabulated here when nb p' < 10, otherwise BTRS; each value advances the stream offset by
/// one word
unsafe fn binomial(g: &mut Generator, out: *mut c_void, n: usize, nb: u32, p: f64) -> R {
    if !(0.0..=1.0).contains(&p) {
        return Err(CURAND_STATUS_OUT_OF_RANGE);
    }
    if quasi(g.ty) {
        return Err(CURAND_STATUS_TYPE_ERROR);
    }
    if n == 0 {
        return Ok(());
    }
    let nn = i32::try_from(n).map_err(|_| CURAND_STATUS_OUT_OF_RANGE)?;
    if g.host && !crate::backend::use_agx() {
        return Err(fail("cuRAND's binomial values need ZLUDA_METAL_BACKEND=agx", CURAND_STATUS_INITIALIZATION_FAILED));
    }
    let flip = p > 0.5;
    let p = if flip { 1.0 - p } else { p };
    let q = 1.0 - p;
    let nf = nb as f64;
    let big = nf * p >= 10.0;
    let mut cdf = [2f32; 64];
    let mut prm = [0f32; 9];
    let mut m = 0i64;
    if big {
        let spq = (nf * p * q).sqrt();
        let b = 1.15 + 2.53 * spq;
        let a = -0.0873 + 0.0248 * b + 0.01 * p;
        let c = nf * p + 0.5;
        let vr = 0.92 - 4.2 / b;
        let alpha = (2.83 + 5.1 / b) * spq;
        let mf = ((nf + 1.0) * p).floor();
        m = mf as i64;
        let (ca, cb) = (mf + 1.0, nf - mf + 1.0);
        let l = (cb * p / (ca * q)).ln();
        let fcm = stirling_fc(mf) + stirling_fc(nf - mf);
        prm = [a, b, c - mf, vr, alpha.ln(), l, fcm, ca, cb].map(|x| x as f32);
    } else {
        // F(0) .. F(min(nb, 62)) in f64 (the pmf by its recurrence), 2 from nb on and at 63: above any uniform
        let (mut pk, mut f) = ((nf * (-p).ln_1p()).exp(), 0.0);
        for k in 0..63usize.min(nb as usize) {
            f += pk;
            cdf[k] = f as f32;
            pk *= (nf - k as f64) / (k + 1) as f64 * (p / q);
        }
    }
    let t = Tmp::with(&cdf).map_err(|e| fail(e, CURAND_STATUS_ALLOCATION_FAILED))?;
    let tp = Tmp::with(&prm).map_err(|e| fail(e, CURAND_STATUS_ALLOCATION_FAILED))?;
    let mut args = vec![i32a(nn), i32a(g.key() as u32 as i32), i32a((g.key() >> 32) as u32 as i32), i64a(g.offset as i64),
                        i64a(nb as i64), i64a(m), i32a(big as i32), i32a(flip as i32), ptr(tp.0), ptr(t.0)];
    g.device_out(out, n as u64 * 4, |o| {
        args.push(ptr(o));
        launch("prng_binomial", n as u64, &args)
    })?;
    g.offset = g.offset.wrapping_add(n as u64);
    Ok(())
}

/// curandMethod_t: CHOOSE_BEST (0) .. POISSON (13); every method gives this library's values (a hint only)
fn method(m: c_int) -> R {
    if (0..=13).contains(&m) {
        Ok(())
    } else {
        Err(CURAND_STATUS_OUT_OF_RANGE)
    }
}

// ================================================================================================= Sobol directions

fn splitmix(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// x^e mod p over GF(2) (p of degree s)
fn powmod(mut e: u64, p: u64, s: u32) -> u64 {
    let mulmod = |a: u64, b: u64| {
        let mut r = 0u64;
        let (mut a, mut b) = (a, b);
        while b != 0 {
            if b & 1 != 0 {
                r ^= a;
            }
            b >>= 1;
            a <<= 1;
            if a >> s & 1 != 0 {
                a ^= p;
            }
        }
        r
    };
    let mut r = 1u64;
    // x reduced modulo p (x itself for s > 1, x + 1 = 1 for x + 1)
    let mut x = if s == 1 { 2 ^ p } else { 2 };
    while e != 0 {
        if e & 1 != 0 {
            r = mulmod(r, x);
        }
        x = mulmod(x, x);
        e >>= 1;
    }
    r
}

fn prime_factors(mut n: u64) -> Vec<u64> {
    let mut f = vec![];
    let mut d = 2;
    while d * d <= n {
        if n % d == 0 {
            f.push(d);
            while n % d == 0 {
                n /= d;
            }
        }
        d += 1;
    }
    if n > 1 {
        f.push(n);
    }
    f
}

/// Whether p (degree s, bits s and 0 set) is primitive: x has order 2^s - 1 modulo p
fn primitive(p: u64, s: u32) -> bool {
    let ord = (1u64 << s) - 1;
    if powmod(ord, p, s) != 1 {
        return false;
    }
    prime_factors(ord).iter().all(|&q| powmod(ord / q, p, s) != 1)
}

/// The first `count` primitive polynomials over GF(2), by degree then value: (polynomial, degree)
fn polynomials(count: usize) -> Vec<(u64, u32)> {
    static CACHE: OnceLock<Mutex<Vec<(u64, u32)>>> = OnceLock::new();
    let c = CACHE.get_or_init(|| Mutex::new(vec![]));
    let mut v = c.lock().unwrap();
    let mut s = v.last().map_or(1, |l| l.1);
    let mut next = v.last().map_or(3, |l| l.0 + 2);
    while v.len() < count {
        if next >= 1 << (s + 1) {
            s += 1;
            next = (1 << s) | 1;
        }
        if primitive(next, s) {
            v.push((next, s));
        }
        next += 2;
    }
    v[..count].to_vec()
}

/// The host tables of curandGetDirectionVectors32 / 64 and curandGetScrambleConstants32 / 64 (for the device API's
/// Sobol states): this library's own direction numbers and scramble constants for all 20000 dimensions, the ones
/// its host generators use (the scrambled sets have the same directions). 32-bit: the top halves of the 64-bit
/// directions, the low halves of the scramble constants.
#[allow(clippy::type_complexity)]
fn tables() -> &'static (Vec<u32>, Vec<u64>, Vec<u32>, Vec<u64>) {
    static T: std::sync::OnceLock<(Vec<u32>, Vec<u64>, Vec<u32>, Vec<u64>)> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let d32 = directions(MAX_DIMS, false).iter().map(|&v| (v >> 32) as u32).collect();
        let d64 = directions(MAX_DIMS, true);
        let mut s = 0x5C0B_0123u64;
        let s64: Vec<u64> = (0..MAX_DIMS).map(|_| splitmix(&mut s)).collect();
        let s32 = s64.iter().map(|&v| v as u32).collect();
        (d32, d64, s32, s64)
    })
}

/// Direction numbers of `dims` dimensions, 64 bits each (the 32-bit sequences use the top halves): v[d * W + k]
/// for W = 32 / 64 bits
fn directions(dims: u32, wide: bool) -> Vec<u64> {
    let w = if wide { 64 } else { 32 };
    let polys = polynomials(dims.saturating_sub(1) as usize);
    let mut out = Vec::with_capacity(dims as usize * w);
    let mut rng = 0x50B0_1D1Eu64;
    for d in 0..dims as usize {
        let mut v = vec![0u64; w];
        if d == 0 {
            for (k, x) in v.iter_mut().enumerate() {
                *x = 1u64 << (63 - k);
            }
        } else {
            let (p, s) = polys[d - 1];
            let s = s as usize;
            for k in 0..s.min(w) {
                // m_{k+1}: odd and below 2^(k+1)
                let m = ((splitmix(&mut rng) % (1 << k)) << 1) | 1;
                v[k] = m << (63 - k);
            }
            for k in s..w {
                let mut x = v[k - s] ^ (v[k - s] >> s);
                for j in 1..s {
                    if p >> (s - j) & 1 != 0 {
                        x ^= v[k - j];
                    }
                }
                v[k] = x;
            }
        }
        out.extend(v);
    }
    out
}

unsafe fn create(g: *mut curandGenerator_t, kind: c_int, host: bool) -> R {
    if g.is_null() {
        return Err(CURAND_STATUS_OUT_OF_RANGE);
    }
    if !PSEUDO_TYPES.contains(&kind) && !quasi(kind) {
        return Err(fail(format!("cuRAND: generator type {kind} is not supported"), CURAND_STATUS_TYPE_ERROR));
    }
    // (quasi-random host generators run the device kernels)
    if !host || quasi(kind) {
        if !crate::backend::use_agx() {
            return Err(fail("cuRAND needs ZLUDA_METAL_BACKEND=agx", CURAND_STATUS_INITIALIZATION_FAILED));
        }
        library()?;
    }
    // cuRAND's default seed
    *g = Box::into_raw(Box::new(Generator { ty: kind, seed: 0, offset: 0, host, stream: std::ptr::null_mut(), dims: 1,
                                            sobol: None }));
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
        if quasi(g.ty) {
            return Err(CURAND_STATUS_TYPE_ERROR);
        }
        g.seed = seed;
        g.offset = 0;
        Ok(())
    }
    fn curandSetGeneratorOffset(g: curandGenerator_t, offset: u64) {
        gen(g)?.offset = offset;
        Ok(())
    }
    fn curandSetGeneratorOrdering(g: curandGenerator_t, order: c_int) {
        // one ordering each: every valid ordering gives this stream (pseudo 100..=104; quasi 201)
        let g = gen(g)?;
        let ok = if quasi(g.ty) { order == 201 } else { (100..=104).contains(&order) };
        if !ok {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        Ok(())
    }
    fn curandSetQuasiRandomGeneratorDimensions(g: curandGenerator_t, dims: u32) {
        let g = gen(g)?;
        if !quasi(g.ty) {
            return Err(CURAND_STATUS_TYPE_ERROR);
        }
        if dims == 0 || dims > MAX_DIMS {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        g.dims = dims;
        g.offset = 0;
        Ok(())
    }
    fn curandGenerateLongLong(g: curandGenerator_t, out: *mut u64, n: usize) {
        let g = gen(g)?;
        if !wide(g.ty) {
            return Err(CURAND_STATUS_TYPE_ERROR);
        }
        g.quasi_gen(out as *mut c_void, n, 8, "u", vec![])
    }
    fn curandGeneratePoisson(g: curandGenerator_t, out: *mut u32, n: usize, lambda: f64) {
        poisson(gen(g)?, out as *mut c_void, n, lambda)
    }
    fn curandGeneratePoissonMethod(g: curandGenerator_t, out: *mut u32, n: usize, lambda: f64, m: c_int) {
        method(m)?;
        poisson(gen(g)?, out as *mut c_void, n, lambda)
    }
    fn curandGenerateBinomial(g: curandGenerator_t, out: *mut u32, num: usize, nb: u32, p: f64) {
        binomial(gen(g)?, out as *mut c_void, num, nb, p)
    }
    fn curandGenerateBinomialMethod(g: curandGenerator_t, out: *mut u32, num: usize, nb: u32, p: f64, m: c_int) {
        method(m)?;
        binomial(gen(g)?, out as *mut c_void, num, nb, p)
    }
    fn curandSetStream(g: curandGenerator_t, s: *mut c_void) {
        gen(g)?.stream = s;
        Ok(())
    }
    fn curandGenerateSeeds(g: curandGenerator_t) {
        gen(g)?;
        Ok(())
    }
    fn curandGetDirectionVectors32(v: *mut *const [u32; 32], set: c_int) {
        if v.is_null() || !matches!(set, 101 | 102) {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        *v = tables().0.as_ptr() as *const [u32; 32];
        Ok(())
    }
    fn curandGetDirectionVectors64(v: *mut *const [u64; 64], set: c_int) {
        if v.is_null() || !matches!(set, 103 | 104) {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        *v = tables().1.as_ptr() as *const [u64; 64];
        Ok(())
    }
    fn curandGetScrambleConstants32(c: *mut *const u32) {
        if c.is_null() {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        *c = tables().2.as_ptr();
        Ok(())
    }
    fn curandGetScrambleConstants64(c: *mut *const u64) {
        if c.is_null() {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        *c = tables().3.as_ptr();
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
    use super::{directions, philox, polynomials};

    #[test]
    fn primitive_polynomials() {
        // the primitive polynomials of degree <= 4: x + 1, x^2 + x + 1, x^3 + x + 1, x^3 + x^2 + 1, x^4 + x + 1,
        // x^4 + x^3 + 1
        let p: Vec<u64> = polynomials(6).iter().map(|p| p.0).collect();
        assert_eq!(p, vec![0b11, 0b111, 0b1011, 0b1101, 0b10011, 0b11001]);
        // the count of degree 10: phi(1023) / 10 = 60
        let all = polynomials(400);
        assert_eq!(all.iter().filter(|p| p.1 == 10).count(), 60);
    }

    #[test]
    fn sobol_is_a_net() {
        // every dimension's first 2^m points fall one in each interval of width 2^-m
        let d = directions(8, false);
        for dim in 0..8 {
            let m = 6;
            let mut seen = vec![false; 1 << m];
            for i in 0u64..1 << m {
                let g = i ^ (i >> 1);
                let mut x = 0u64;
                for k in 0..32 {
                    if g >> k & 1 != 0 {
                        x ^= d[dim * 32 + k];
                    }
                }
                let cell = (x >> (64 - m)) as usize;
                assert!(!seen[cell], "dimension {dim}: point {i} repeats a cell");
                seen[cell] = true;
            }
        }
    }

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
