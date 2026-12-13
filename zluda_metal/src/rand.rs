//! cuRAND's host API on the AGX backend (ZLUDA_METAL_BACKEND=agx): the curand* entry points of libcurand, exported
//! from this library (a `libcurand.so.10` link to libzluda_metal.so serves applications linked with cuRAND). Written
//! from the documented cuRAND host API (every declaration here is our own).
//!
//! The device code is MLIR (rand/gen_kernels.py). Every pseudo-random generator type is the counter-based
//! Philox4x32-10 keyed by the seed and the type (so the types give different, reproducible streams; the streams are
//! not bit-identical to NVIDIA's XORWOW, MRG32k3a or Mersenne Twister ones). The generator's offset counts 32-bit
//! words: each call continues where the last one stopped, `curandSetGeneratorOffset` jumps. Quasi-random generators
//! are Sobol sequences (32 and 64 bit, scrambled or not) with direction numbers from our own table: primitive
//! polynomials in increasing order (found by search) and odd initial values from a fixed generator. Host generators
//! (`curandCreateGeneratorHost`) run the same kernels into a temporary buffer and copy the results to the host.
//! Calls are synchronous; the stream is recorded only.
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc)]

use crate::agx::Arg;
use crate::mlirlib::{f32a, f64a, grid1, i32a, i64a, ptr, trace, valid, DevLib, Fault, Tmp};
use std::os::raw::{c_int, c_uint, c_void};
use std::sync::{Mutex, OnceLock};

pub type curandStatus_t = c_int;
pub const CURAND_STATUS_SUCCESS: curandStatus_t = 0;
pub const CURAND_STATUS_NOT_INITIALIZED: curandStatus_t = 101;
pub const CURAND_STATUS_ALLOCATION_FAILED: curandStatus_t = 102;
pub const CURAND_STATUS_TYPE_ERROR: curandStatus_t = 103;
pub const CURAND_STATUS_OUT_OF_RANGE: curandStatus_t = 104;
pub const CURAND_STATUS_LENGTH_NOT_MULTIPLE: curandStatus_t = 105;
pub const CURAND_STATUS_LAUNCH_FAILURE: curandStatus_t = 201;
pub const CURAND_STATUS_PREEXISTING_FAILURE: curandStatus_t = 202;
pub const CURAND_STATUS_INITIALIZATION_FAILED: curandStatus_t = 203;
pub const CURAND_STATUS_INTERNAL_ERROR: curandStatus_t = 999;

// curandRngType_t
const PSEUDO_DEFAULT: c_int = 100;
const XORWOW: c_int = 101;
const MRG32K3A: c_int = 121;
const MTGP32: c_int = 141;
const MT19937: c_int = 142;
const PHILOX4_32_10: c_int = 161;
const QUASI_DEFAULT: c_int = 200;
const SOBOL32: c_int = 201;
const SCRAMBLED_SOBOL32: c_int = 202;
const SOBOL64: c_int = 203;
const SCRAMBLED_SOBOL64: c_int = 204;

/// Sobol dimensions supported (as cuRAND)
const MAX_DIMS: u32 = 20000;

static LIB: DevLib = DevLib::new("cuRAND", include_bytes!(concat!(env!("OUT_DIR"), "/zluda_rand.agx.o")));

type R<T = ()> = Result<T, curandStatus_t>;

fn launch(name: &str, n: u64, args: &[Arg]) -> R {
    match LIB.launch(name, [grid1(n, 256), 1, 1], [256, 1, 1], args) {
        Ok(()) => Ok(()),
        Err(Fault::Sticky) => Err(CURAND_STATUS_PREEXISTING_FAILURE),
        Err(Fault::Launch(e)) => {
            trace("rand", &e);
            Err(CURAND_STATUS_LAUNCH_FAILURE)
        }
    }
}

pub struct Generator {
    ty: c_int,
    host: bool,
    seed: u64,
    /// 32-bit words consumed (pseudo), points consumed per dimension (quasi)
    offset: u64,
    dims: u32,
    ordering: c_int,
    stream: *mut c_void,
    /// the Sobol direction numbers and scramble constants for `dims` (32 or 64 bit words)
    sobol: Option<(u32, Tmp, Tmp)>,
}
pub type curandGenerator_t = *mut Generator;

fn quasi(ty: c_int) -> bool {
    matches!(ty, QUASI_DEFAULT | SOBOL32 | SCRAMBLED_SOBOL32 | SOBOL64 | SCRAMBLED_SOBOL64)
}
fn wide(ty: c_int) -> bool {
    matches!(ty, SOBOL64 | SCRAMBLED_SOBOL64)
}
fn scrambled(ty: c_int) -> bool {
    matches!(ty, SCRAMBLED_SOBOL32 | SCRAMBLED_SOBOL64)
}

fn splitmix(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Generator {
    /// the Philox key of the stream: the seed, distinguished by the generator type
    fn key(&self) -> (i32, i32) {
        let mut s = self.seed ^ (self.ty as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let k = splitmix(&mut s);
        (k as u32 as i32, (k >> 32) as u32 as i32)
    }

    fn prng_args(&self, n: u64) -> R<Vec<Arg<'static>>> {
        let (k0, k1) = self.key();
        Ok(vec![i32a(i32::try_from(n).map_err(|_| CURAND_STATUS_OUT_OF_RANGE)?), i32a(k0), i32a(k1), i64a(self.offset as i64)])
    }

    fn sobol(&mut self) -> R<(u64, u64)> {
        if self.sobol.as_ref().map(|s| s.0) != Some(self.dims) {
            let w = wide(self.ty);
            let d = directions(self.dims, w);
            let mut s = 0x5C0B_0123u64;
            let scr: Vec<u64> = (0..self.dims).map(|_| if scrambled(self.ty) { splitmix(&mut s) } else { 0 }).collect();
            let alloc = |e: String| {
                trace("rand", e);
                CURAND_STATUS_ALLOCATION_FAILED
            };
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

    /// Runs `f` with a device output of `bytes`: the user's buffer, or for a host generator a temporary one copied
    /// to the host afterwards
    unsafe fn output(&self, out: *mut c_void, bytes: u64, f: impl FnOnce(u64) -> R) -> R {
        if out.is_null() {
            return Err(CURAND_STATUS_LAUNCH_FAILURE);
        }
        if self.host {
            let t = Tmp::new(bytes).map_err(|_| CURAND_STATUS_ALLOCATION_FAILED)?;
            f(t.0)?;
            let v = crate::mlirlib::read_slice::<u8>(t.0, bytes as usize).ok_or(CURAND_STATUS_INTERNAL_ERROR)?;
            std::ptr::copy_nonoverlapping(v.as_ptr(), out as *mut u8, bytes as usize);
            Ok(())
        } else {
            if !valid(out as u64, bytes) {
                trace("rand", "the output is not device memory");
                return Err(CURAND_STATUS_LAUNCH_FAILURE);
            }
            f(out as u64)
        }
    }

    /// A quasi-random generation of `n` results of `size` bytes: kernel `sobol{w}_{out}`
    unsafe fn quasi_gen(&mut self, out: *mut c_void, n: usize, size: u64, kind: &str, extra: Vec<Arg<'static>>) -> R {
        if n % self.dims as usize != 0 {
            return Err(CURAND_STATUS_LENGTH_NOT_MULTIPLE);
        }
        let w = if wide(self.ty) { 64 } else { 32 };
        let (dirs, scr) = self.sobol()?;
        let nn = i32::try_from(n).map_err(|_| CURAND_STATUS_OUT_OF_RANGE)?;
        let mut args = vec![i32a(nn), i32a(self.dims as i32), i64a(self.offset as i64), ptr(dirs), ptr(scr)];
        args.extend(extra);
        let name = format!("sobol{w}_{kind}");
        self.output(out, n as u64 * size, |o| {
            args.push(ptr(o));
            launch(&name, n as u64, &args)
        })?;
        self.offset += (n / self.dims as usize) as u64;
        Ok(())
    }
}

// ------------------------------------------------------------------------------------- Sobol direction numbers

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

// ---------------------------------------------------------------------------------------------- entry points

fn status(r: R) -> curandStatus_t {
    match r {
        Ok(()) => CURAND_STATUS_SUCCESS,
        Err(e) => e,
    }
}

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> curandStatus_t {
            if !crate::cuda::library_sync(stringify!($name)) {
                return CURAND_STATUS_LAUNCH_FAILURE;
            }
            status((|| -> R { $body })())
        }
    )*};
}

unsafe fn gen<'a>(g: curandGenerator_t) -> R<&'a mut Generator> {
    if g.is_null() {
        return Err(CURAND_STATUS_NOT_INITIALIZED);
    }
    Ok(&mut *g)
}

unsafe fn create(g: *mut curandGenerator_t, ty: c_int, host: bool) -> R {
    if g.is_null() {
        return Err(CURAND_STATUS_NOT_INITIALIZED);
    }
    if !matches!(
        ty,
        PSEUDO_DEFAULT | XORWOW | MRG32K3A | MTGP32 | MT19937 | PHILOX4_32_10 | QUASI_DEFAULT | SOBOL32
            | SCRAMBLED_SOBOL32 | SOBOL64 | SCRAMBLED_SOBOL64
    ) {
        return Err(CURAND_STATUS_TYPE_ERROR);
    }
    if !crate::backend::use_agx() {
        trace("rand", "cuRAND needs ZLUDA_METAL_BACKEND=agx");
        return Err(CURAND_STATUS_INITIALIZATION_FAILED);
    }
    LIB.load().map_err(|e| {
        trace("rand", e);
        CURAND_STATUS_INITIALIZATION_FAILED
    })?;
    *g = Box::into_raw(Box::new(Generator {
        ty,
        host,
        seed: 0,
        offset: 0,
        dims: 1,
        ordering: 0,
        stream: std::ptr::null_mut(),
        sobol: None,
    }));
    Ok(())
}

/// Pseudo-random results in a kernel `name` with `words` stream words per result (rounded up to pairs for normals)
unsafe fn pseudo(g: &mut Generator, out: *mut c_void, n: usize, size: u64, name: &str, words: u64,
                 extra: Vec<Arg<'static>>) -> R {
    if n == 0 {
        return Ok(());
    }
    let mut args = g.prng_args(n as u64)?;
    args.extend(extra);
    g.output(out, n as u64 * size, |o| {
        args.push(ptr(o));
        launch(name, n as u64, &args)
    })?;
    g.offset = g.offset.wrapping_add(n as u64 * words);
    Ok(())
}

unsafe fn normal(g: curandGenerator_t, out: *mut c_void, n: usize, mean: f64, std: f64, double: bool, log: bool) -> R {
    let g = gen(g)?;
    let (t, size) = if double { ("f64", 8) } else { ("f32", 4) };
    let (m, s) = if double { (f64a(mean), f64a(std)) } else { (f32a(mean as f32), f32a(std as f32)) };
    if quasi(g.ty) {
        let mode = if log { 2 } else { 1 };
        return g.quasi_gen(out, n, size, t, vec![i32a(mode), m, s]);
    }
    if n % 2 != 0 {
        return Err(CURAND_STATUS_LENGTH_NOT_MULTIPLE);
    }
    // a Box-Muller pair of elements takes two words per f32 uniform pair, four for f64: one or two per element
    pseudo(g, out, n, size, &format!("prng_normal_{t}"), if double { 2 } else { 1 }, vec![m, s, i32a(log as i32)])
}

entry! {
    fn curandCreateGenerator(generator: *mut curandGenerator_t, rng_type: c_int) {
        create(generator, rng_type, false)
    }
    fn curandCreateGeneratorHost(generator: *mut curandGenerator_t, rng_type: c_int) {
        create(generator, rng_type, true)
    }
    fn curandDestroyGenerator(generator: curandGenerator_t) {
        gen(generator)?;
        drop(Box::from_raw(generator));
        Ok(())
    }
    fn curandGetVersion(version: *mut c_int) {
        if version.is_null() {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        *version = 10305;
        Ok(())
    }
    fn curandGetProperty(ty: c_int, value: *mut c_int) {
        if value.is_null() {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        *value = match ty {
            0 => 10,
            1 => 3,
            2 => 5,
            _ => return Err(CURAND_STATUS_OUT_OF_RANGE),
        };
        Ok(())
    }
    fn curandSetStream(generator: curandGenerator_t, stream: *mut c_void) {
        gen(generator)?.stream = stream;
        Ok(())
    }
    fn curandSetPseudoRandomGeneratorSeed(generator: curandGenerator_t, seed: u64) {
        let g = gen(generator)?;
        if quasi(g.ty) {
            return Err(CURAND_STATUS_TYPE_ERROR);
        }
        g.seed = seed;
        g.offset = 0;
        Ok(())
    }
    fn curandSetGeneratorOffset(generator: curandGenerator_t, offset: u64) {
        gen(generator)?.offset = offset;
        Ok(())
    }
    fn curandSetGeneratorOrdering(generator: curandGenerator_t, order: c_int) {
        let g = gen(generator)?;
        // pseudo: 100 BEST, 101 DEFAULT, 102 SEEDED, 103 LEGACY, 104 DYNAMIC; quasi: 201 DEFAULT
        let ok = if quasi(g.ty) { order == 201 } else { (100..=104).contains(&order) };
        if !ok {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        g.ordering = order;
        Ok(())
    }
    fn curandSetQuasiRandomGeneratorDimensions(generator: curandGenerator_t, dims: c_uint) {
        let g = gen(generator)?;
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
    fn curandGenerateSeeds(generator: curandGenerator_t) {
        gen(generator).map(|_| ())
    }
    fn curandGenerate(generator: curandGenerator_t, out: *mut c_uint, n: usize) {
        let g = gen(generator)?;
        if quasi(g.ty) {
            if wide(g.ty) {
                return Err(CURAND_STATUS_TYPE_ERROR);
            }
            return g.quasi_gen(out as *mut c_void, n, 4, "u", vec![]);
        }
        pseudo(g, out as *mut c_void, n, 4, "prng_u32", 1, vec![])
    }
    fn curandGenerateLongLong(generator: curandGenerator_t, out: *mut u64, n: usize) {
        let g = gen(generator)?;
        if !wide(g.ty) {
            return Err(CURAND_STATUS_TYPE_ERROR);
        }
        g.quasi_gen(out as *mut c_void, n, 8, "u", vec![])
    }
    fn curandGenerateUniform(generator: curandGenerator_t, out: *mut f32, n: usize) {
        let g = gen(generator)?;
        if quasi(g.ty) {
            return g.quasi_gen(out as *mut c_void, n, 4, "f32", vec![i32a(0), f32a(0.0), f32a(1.0)]);
        }
        pseudo(g, out as *mut c_void, n, 4, "prng_uniform_f32", 1, vec![])
    }
    fn curandGenerateUniformDouble(generator: curandGenerator_t, out: *mut f64, n: usize) {
        let g = gen(generator)?;
        if quasi(g.ty) {
            return g.quasi_gen(out as *mut c_void, n, 8, "f64", vec![i32a(0), f64a(0.0), f64a(1.0)]);
        }
        pseudo(g, out as *mut c_void, n, 8, "prng_uniform_f64", 2, vec![])
    }
    fn curandGenerateNormal(generator: curandGenerator_t, out: *mut f32, n: usize, mean: f32, stddev: f32) {
        normal(generator, out as *mut c_void, n, mean as f64, stddev as f64, false, false)
    }
    fn curandGenerateNormalDouble(generator: curandGenerator_t, out: *mut f64, n: usize, mean: f64, stddev: f64) {
        normal(generator, out as *mut c_void, n, mean, stddev, true, false)
    }
    fn curandGenerateLogNormal(generator: curandGenerator_t, out: *mut f32, n: usize, mean: f32, stddev: f32) {
        normal(generator, out as *mut c_void, n, mean as f64, stddev as f64, false, true)
    }
    fn curandGenerateLogNormalDouble(generator: curandGenerator_t, out: *mut f64, n: usize, mean: f64, stddev: f64) {
        normal(generator, out as *mut c_void, n, mean, stddev, true, true)
    }
    fn curandGeneratePoisson(generator: curandGenerator_t, out: *mut c_uint, n: usize, lambda: f64) {
        let g = gen(generator)?;
        if !(lambda > 0.0) || lambda > 1e7 {
            return Err(CURAND_STATUS_OUT_OF_RANGE);
        }
        if quasi(g.ty) {
            return Err(CURAND_STATUS_TYPE_ERROR);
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
        let t = Tmp::with(&cdf).map_err(|_| CURAND_STATUS_ALLOCATION_FAILED)?;
        pseudo(g, out as *mut c_void, n, 4, "prng_poisson", 1, vec![f64a(lambda), ptr(t.0)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
