//! cuFFT on the AGX backend (ZLUDA_METAL_BACKEND=agx): the cufft* entry points of libcufft, exported from this
//! library (a `libcufft.so.11` link to libzluda_metal.so serves applications linked with cuFFT).
//!
//! The device code is MLIR (fft/gen_kernels.py, the GPU dialect) compiled by the LLVM fork's MLIR like cuBLAS's
//! (src/blas.rs): GPU -> AIR -> an AGX object. A transform is a chain of mixed-radix Stockham passes
//! (`{s,d}fft_bfly{2,3,4,5,7,8,16}`, one thread per butterfly, or `{s,d}fft_stage` for other radices; one launch
//! per radix of each axis, axes last to first) over contiguous complex buffers, any length (radices 2, 3, 4, 5, 7,
//! ... and any larger prime as one pass). A contiguous power-of-two axis of up to 4096 (f32) / 2048 (f64) points is
//! one launch instead (`{s,d}fft_small*`: tiles of transforms in threadgroup memory, every pass between
//! barriers); a longer one up to that squared, n = n1 n2, is two (n1 strided n2-point transforms, then the
//! twiddles and n2 n1-point transforms stored transposed; tiles of adjacent columns keep the accesses contiguous).
//! Other contiguous lengths of radices 2, 3, 4, 5, 7 and 8 up to 2048 (f32) / 1024 (f64) are one launch of
//! `{s,d}fft_smix` (two threadgroup buffers, one pass each way between barriers). 1D R2C / C2R of a power-of-two
//! length read and write the user's layouts directly (`{s,d}fft_small_{r,i}*`). A contiguous axis with a prime
//! factor of at least 200 uses Bluestein's algorithm: the chirp, a power-of-two convolution through the kernels
//! above and the chirp again (`{s,d}fft_bs_{pre,mul,post}`). The user's layout (cufftPlanMany's embed,
//! stride and distance; real input or output; the half spectrum of R2C / C2R) is moved to and from that by
//! `{s,d}fft_gather` / `{s,d}fft_scatter`, skipped when the data is already contiguous complex. Twiddle tables
//! (exp(-2 pi i k / n), computed in f64 on the host) are made once per plan. Results are unnormalized, as
//! cuFFT's. Launches are synchronous, after the work queued on the context's streams (`cuda::library_sync`).
//!
//! Implemented (README, cuFFT): cufftCreate / Destroy, Plan1d / 2d / 3d / Many, MakePlan1d / 2d / 3d / Many /
//! Many64, Estimate*, GetSize*, SetWorkArea, SetAutoAllocation, SetStream, GetVersion, GetProperty; ExecC2C, R2C,
//! C2R, Z2Z, D2Z, Z2D (in place and out of place; in-place real transforms use cuFFT's padded layout); the
//! single-GPU Xt API's XtMakePlanMany, XtGetSizeMany and XtExec (f32 / f64, and f16 / bf16 data transformed in f32);
//! the rest of the Xt API on one device (descriptors, XtSetGPUs, plan properties, work area policy) is in fft/xt.rs.
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::agx::{self, Arg};
use std::collections::HashMap;
use std::os::raw::{c_int, c_longlong, c_void};
use std::sync::{Mutex, OnceLock};

pub type cufftResult = c_int;
pub const CUFFT_SUCCESS: cufftResult = 0;
pub const CUFFT_INVALID_PLAN: cufftResult = 1;
pub const CUFFT_ALLOC_FAILED: cufftResult = 2;
pub const CUFFT_INVALID_TYPE: cufftResult = 3;
pub const CUFFT_INVALID_VALUE: cufftResult = 4;
pub const CUFFT_INTERNAL_ERROR: cufftResult = 5;
pub const CUFFT_EXEC_FAILED: cufftResult = 6;
pub const CUFFT_SETUP_FAILED: cufftResult = 7;
pub const CUFFT_INVALID_SIZE: cufftResult = 8;
pub const CUFFT_NOT_SUPPORTED: cufftResult = 16;

// cufftType
pub const CUFFT_R2C: c_int = 0x2a;
pub const CUFFT_C2R: c_int = 0x2c;
pub const CUFFT_C2C: c_int = 0x29;
pub const CUFFT_D2Z: c_int = 0x6a;
pub const CUFFT_Z2D: c_int = 0x6c;
pub const CUFFT_Z2Z: c_int = 0x69;

pub const CUFFT_FORWARD: c_int = -1;
pub const CUFFT_INVERSE: c_int = 1;

pub type cufftHandle = c_int;

type R = Result<(), cufftResult>;

fn status(r: R) -> cufftResult {
    match r {
        Ok(()) => CUFFT_SUCCESS,
        Err(e) => e,
    }
}

fn fail(msg: impl std::fmt::Display, st: cufftResult) -> cufftResult {
    if std::env::var_os("ZLUDA_FFT_TRACE").is_some() || st == CUFFT_EXEC_FAILED {
        eprintln!("[zluda fft] {msg}");
    }
    st
}

/// The kernels (fft/zluda_fft.agx.o), loaded once
fn library() -> Result<&'static agx::Library, cufftResult> {
    static LIB: OnceLock<Result<agx::Library, String>> = OnceLock::new();
    LIB.get_or_init(|| agx::Library::from_object(include_bytes!(concat!(env!("OUT_DIR"), "/zluda_fft.agx.o"))))
        .as_ref()
        .map_err(|e| fail(format!("cannot load the FFT kernels: {e}"), CUFFT_SETUP_FAILED))
}

fn kernel(name: &str) -> Result<agx::Kernel, cufftResult> {
    static CACHE: OnceLock<Mutex<HashMap<String, agx::Kernel>>> = OnceLock::new();
    let c = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(k) = c.lock().unwrap().get(name) {
        return Ok(k.clone());
    }
    let k = library()?.kernel(name).map_err(|e| fail(e, CUFFT_INTERNAL_ERROR))?;
    c.lock().unwrap().insert(name.to_string(), k.clone());
    Ok(k)
}

const BLOCK: u32 = 256;

/// One thread per element (the kernels loop over the rest)
fn launch(name: &str, total: u64, args: &[Arg]) -> R {
    if !crate::backend::use_agx() {
        return Err(fail("cuFFT needs ZLUDA_METAL_BACKEND=agx", CUFFT_NOT_SUPPORTED));
    }
    if crate::cuda::current_sticky() != 0 {
        return Err(CUFFT_EXEC_FAILED);
    }
    let grid = total.div_ceil(BLOCK as u64).clamp(1, 1 << 16) as u32;
    match crate::cuda::launch_result(kernel(name)?.launch_args([grid, 1, 1], [BLOCK, 1, 1], args, 0)) {
        0 => Ok(()),
        e => Err(fail(format!("{name}: launch failed ({e})"), CUFFT_EXEC_FAILED)),
    }
}

fn env_i64(name: &str, d: i64) -> i64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

/// points per workgroup {s,d}fft_small aims for on short contiguous transforms (512 since the "_m" kernels: 256 x 1024
/// 28.3 -> 22.8 us, 65536 x 4 52.9 -> 42.0, 64 x 64 x 64 84.6 -> 67.6; 256 slower)
fn tile_points() -> i64 {
    env_i64("ZLUDA_FFT_TILE_POINTS", 512)
}

/// transforms per workgroup (adjacent columns) on the halves of a split axis of n-point transforms: about
/// tile_points() points, at least 4 columns from n = 1024 (simulated: 65536 = 256 x 256 best at 4, 262144 at 2,
/// 2^20 at 4)
fn tile_cols(n: i64) -> i64 {
    env_i64("ZLUDA_FFT_TILE_COLS", (tile_points() / n).max(if n >= 1024 { 4 } else { 1 }))
}

/// threads per workgroup of {s,d}fft_smix at most
fn mix_block() -> i64 {
    env_i64("ZLUDA_FFT_MIX_BLOCK", 256)
}

/// A launch of `grid` workgroups of `block` threads
fn launch_block(name: &str, grid: u32, block: u32, args: &[Arg]) -> R {
    if !crate::backend::use_agx() {
        return Err(fail("cuFFT needs ZLUDA_METAL_BACKEND=agx", CUFFT_NOT_SUPPORTED));
    }
    if crate::cuda::current_sticky() != 0 {
        return Err(CUFFT_EXEC_FAILED);
    }
    match crate::cuda::launch_result(kernel(name)?.launch_args([grid, 1, 1], [block, 1, 1], args, 0)) {
        0 => Ok(()),
        e => Err(fail(format!("{name}: launch failed ({e})"), CUFFT_EXEC_FAILED)),
    }
}

fn i32v(v: i64) -> Arg<'static> {
    Arg::Value((v as i32).to_le_bytes().to_vec())
}

/// A device buffer, freed on drop
struct Tmp(u64);
impl Tmp {
    fn new(bytes: u64) -> Result<Tmp, cufftResult> {
        agx::alloc(bytes.max(16)).map(Tmp).map_err(|_| CUFFT_ALLOC_FAILED)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        agx::free(self.0);
    }
}

unsafe fn upload(bytes: &[u8]) -> Result<Tmp, cufftResult> {
    let t = Tmp::new(bytes.len() as u64)?;
    let (p, n) = agx::host_pointer(t.0).ok_or(CUFFT_INTERNAL_ERROR)?;
    if (n as usize) < bytes.len() {
        return Err(CUFFT_INTERNAL_ERROR);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    Ok(t)
}

/// The radices of one axis: prime factors, twos paired into fours (one pass instead of two, the same work)
fn radices(mut n: i64) -> Vec<i64> {
    let mut f = Vec::new();
    while n % 16 == 0 {
        f.push(16);
        n /= 16;
    }
    if n % 8 == 0 {
        f.push(8);
        n /= 8;
    }
    if n % 4 == 0 {
        f.push(4);
        n /= 4;
    }
    if n % 2 == 0 {
        f.push(2);
        n /= 2;
    }
    let mut p = 3;
    while p * p <= n {
        while n % p == 0 {
            f.push(p);
            n /= p;
        }
        p += 2;
    }
    if n > 1 {
        f.push(n);
    }
    f
}

/// radices() at most 8 (those of {s,d}fft_smix): 8s first, then 4, 2 and the odd primes
fn radices_mix(mut n: i64) -> Vec<i64> {
    let mut f = Vec::new();
    while n % 8 == 0 {
        f.push(8);
        n /= 8;
    }
    if n % 4 == 0 {
        f.push(4);
        n /= 4;
    }
    if n % 2 == 0 {
        f.push(2);
        n /= 2;
    }
    let mut odd = radices(n);
    f.append(&mut odd);
    f
}

/// A user layout (cufftPlanMany): element (i0, i1, i2) of transform b at b * dist + ((i0 * e1 + i1) * e2 + i2) * stride
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    stride: i64,
    dist: i64,
    e1: i64,
    e2: i64,
}

struct Axis {
    n: i64,
    s: i64,
    tw: Tmp,
    /// a long power-of-two axis split n = n1 n2 ({pre}fft_small twice): n2 and the n1- and n2-point tables
    split: Option<(i64, Tmp, Tmp)>,
    /// a contiguous axis with a large prime factor: Bluestein's algorithm
    blue: Option<Box<Blue>>,
}

/// Bluestein's algorithm for an axis of length n: the chirp c[j] = exp(-i pi j^2 / n), M >= 2 n - 1 (a power of
/// two), the spectra (divided by M) of the convolution kernel b (conj(c) forward, c inverse) wrapped to M, and the
/// M-point axis whose passes run the convolution
struct Blue {
    m: i64,
    chirp: Tmp,
    bf: Tmp,
    bi: Tmp,
    ax: Axis,
}

/// The largest prime factor of n
fn largest_prime(mut n: i64) -> i64 {
    let mut best = 1;
    let mut p = 2;
    while p * p <= n {
        while n % p == 0 {
            best = p;
            n /= p;
        }
        p += 1;
    }
    if n > 1 { n } else { best }
}

/// Contiguous axes whose largest prime factor is at least this use Bluestein's algorithm (simulated crossover
/// against {pre}fft_dftp: 293 x 32 40.5 us Bluestein vs 39.8; 271 x 32 40.3 vs 37.4; 211 x 32 37.5 vs 29.1;
/// 1031 x 8 52.6 vs 207.7 for the per-output stage)
/// The same for a composite length (its large prime's pass reads at a stride: 514 x 16 44.7 us Bluestein vs 48.7)
fn blue_min_p_composite() -> i64 {
    env_i64("ZLUDA_FFT_BLUE_MIN_PC", 200)
}

fn blue_min_p() -> i64 {
    env_i64("ZLUDA_FFT_BLUE_MIN_P", 300)
}

/// An in-place radix-2 FFT (exp(-2 pi i j k / n)) of a power-of-two length, in f64 on the host
fn host_fft(a: &mut [(f64, f64)]) {
    let n = a.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            a.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let ang = -2.0 * std::f64::consts::PI * (k as f64) / (len as f64);
                let (sn, cs) = ang.sin_cos();
                let (ur, ui) = a[start + k];
                let (vr, vi) = a[start + k + len / 2];
                let (tr, ti) = (vr * cs - vi * sn, vr * sn + vi * cs);
                a[start + k] = (ur + tr, ui + ti);
                a[start + k + len / 2] = (ur - tr, ui - ti);
            }
        }
        len <<= 1;
    }
}

unsafe fn upload_c(v: &[(f64, f64)], double: bool) -> Result<Tmp, cufftResult> {
    let mut b = Vec::with_capacity(v.len() * if double { 16 } else { 8 });
    for &(r, i) in v {
        if double {
            b.extend_from_slice(&r.to_le_bytes());
            b.extend_from_slice(&i.to_le_bytes());
        } else {
            b.extend_from_slice(&(r as f32).to_le_bytes());
            b.extend_from_slice(&(i as f32).to_le_bytes());
        }
    }
    upload(&b)
}

/// An axis of length len and stride s: its twiddles, a split of a long power of two, Bluestein for a contiguous
/// one with a large prime factor
unsafe fn make_axis(len: i64, s: i64, double: bool) -> Result<Axis, cufftResult> {
    let m = small_max(double);
    let split = if s == 1 && len > contig_max(double) && len >= 256 && len <= m * m && len & (len - 1) == 0 {
        let n2 = split_n2(len);
        Some((n2, twiddles(len / n2, double)?, twiddles(n2, double)?))
    } else if let (true, Some(n2)) = (!double && s == 1 && len > small_max(double) / 2 && len & (len - 1) != 0
        && len % 16 != 0 && std::env::var_os("ZLUDA_FFT_NO_MIX_SPLIT").is_none(), mix_split_n2(len, double))
    {
        // single precision, radices 2..8, too long for one sfft_smix: sfft_smix_c over the n1-point columns, then
        // sfft_smix_t over the n2-point rows, two launches instead of one per radix (c2c 3000 x 16 33.4 -> 28.3 us;
        // c2c 6561 x 16 64.9 -> 54.1 us; double slower, z2z 6561 x 8 274.5 -> 377.6: the software arithmetic of
        // smix's index work). Not when 16 divides len: the radix-16 passes win there (c2c 6000 x 16 43.0 us, split
        // 46.7 with 1024-point tiles, 50.6 with 2048, 60.3 with 512)
        Some((n2, twiddles(len / n2, double)?, twiddles(n2, double)?))
    } else {
        None
    };
    let blue = if s == 1 && len >= 8 && largest_prime(len) >= if largest_prime(len) == len { blue_min_p() } else { blue_min_p_composite() } && 2 * len - 1 <= m * m {
        let n = len;
        let bm = ((2 * n - 1) as u64).next_power_of_two() as i64;
        let chirp: Vec<(f64, f64)> = (0..n)
            .map(|j| {
                let k = ((j as i128 * j as i128) % (2 * n as i128)) as f64;
                let (sn, cs) = (std::f64::consts::PI * k / n as f64).sin_cos();
                (cs, -sn)
            })
            .collect();
        let spectrum = |conj: bool| -> Vec<(f64, f64)> {
            let mut b = vec![(0.0, 0.0); bm as usize];
            for j in 0..n as usize {
                let (r, i) = chirp[j];
                let v = if conj { (r, -i) } else { (r, i) };
                b[j] = v;
                if j > 0 {
                    b[bm as usize - j] = v;
                }
            }
            host_fft(&mut b);
            b.iter().map(|&(r, i)| (r / bm as f64, i / bm as f64)).collect()
        };
        Some(Box::new(Blue {
            m: bm,
            chirp: upload_c(&chirp, double)?,
            bf: upload_c(&spectrum(true), double)?,
            bi: upload_c(&spectrum(false), double)?,
            ax: make_axis(bm, 1, double)?,
        }))
    } else {
        None
    };
    Ok(Axis { n: len, s, tw: twiddles(len, double)?, split, blue })
}

/// Points of {s,d}fft_small's threadgroup memory (a workgroup's transforms together)
fn small_max(double: bool) -> i64 {
    if double { 2048 } else { 4096 }
}

/// Points of the "_m" copies of {s,d}fft_small (fft/gen_kernels.py MED): a tile of at most this many points runs
/// in them, more workgroups a core (threadgroup memory: 64 KB a core)
fn small_med() -> i64 {
    env_i64("ZLUDA_FFT_MED", 1024)
}

/// "_m" where a tile of `points` fits {s,d}fft_small's smaller threadgroup buffers
fn med_suffix(points: i64) -> &'static str {
    if points <= small_med() { "_m" } else { "" }
}

/// The longest contiguous power-of-two axis transformed whole by {s,d}fft_small (longer ones split)
fn contig_max(double: bool) -> i64 {
    env_i64("ZLUDA_FFT_CONTIG_MAX", small_max(double)).min(small_max(double))
}

/// The packed radices of an n-point {pre}fft_smix pass (radices_mix, for double each 8 as 4 x 2 where that keeps six
/// passes and no 7: see axis_passes), or None where n has another radix or more than six passes
fn mix_rad(n: i64, double: bool) -> Option<i64> {
    let mut rs = radices_mix(n);
    if double && !rs.contains(&7) && std::env::var_os("ZLUDA_FFT_SMIX_D8").is_none() {
        let n8 = rs.iter().filter(|&&r| r == 8).count();
        if rs.len() + n8 <= 6 {
            let mut t: Vec<i64> = Vec::new();
            for &r in &rs {
                if r == 8 { t.push(4); t.push(2); } else { t.push(r); }
            }
            rs = t;
        }
    }
    if n < 2 || rs.len() > 6 || !rs.iter().all(|r| [2, 3, 4, 5, 7, 8].contains(r)) {
        return None;
    }
    Some(rs.iter().rev().fold(0i64, |acc, &r| (acc << 5) | r) | ((rs.len() as i64) << 32))
}

/// n2 of a long axis of radices 2..8 (not a power of two) split n = n1 n2 over {pre}fft_smix_c / _t: both halves
/// within {pre}fft_smix (half the threadgroup memory, six passes at most), the most even such split
fn mix_split_n2(n: i64, double: bool) -> Option<i64> {
    let h = small_max(double) / 2;
    (2..=h).filter(|&d| n % d == 0 && n / d <= h && mix_rad(d, double).is_some() && mix_rad(n / d, double).is_some())
        .min_by_key(|&d| (d.max(n / d), d))
}


/// A power-of-two axis of half the threadgroup memory (f32: 2048 points) through {pre}fft_smix (radix-8 passes)
/// instead of {pre}fft_small, which holds the whole buffer a workgroup (simulated: c2c 2048 x 512 162.5 -> 123.9 us,
/// 2048 x 2048 1226.9 -> 966.1, 64 x 2048 x 8 235.8 -> 195.9, 2048 x 64 x 8 223.7 -> 195.5; 1024 points slower,
/// 1024 x 1024 94.6 -> 125.5). A real transform of that length takes the packed path (n / 2 = 1024 points): r2c
/// 2048 x 512 147.0 -> 75.6 us, c2r 149.1 -> 75.2, r2c 64 x 2048 x 8 184.6 -> 114.7; 4096 points as well (r2c 4096
/// x 64 35.6 -> 33.2, c2r 36.1 -> 32.8), not 1024 (r2c 1024 x 256 27.8 -> 28.9, 256 x 1024 19.5 -> 26.7).
/// Double too at 2048 points (d2z 2048 x 64 217.8 -> 123.0 us, z2d 218.2 -> 121.6: dfft_small_m on 1024), its complex axis staying in
/// dfft_small (z2z 2048 x 64 221.6 us; split 291.5).
/// ZLUDA_FFT_SMIX_2048=0 disables
fn smix_pow2(n: i64, double: bool) -> bool {
    !double && n == small_max(double) / 2 && std::env::var("ZLUDA_FFT_SMIX_2048").as_deref() != Ok("0")
}

/// n2 of a long axis n = n1 n2 split over {s,d}fft_small
fn split_n2(n: i64) -> i64 {
    1i64 << n.trailing_zeros().div_ceil(2)
}

/// The largest power of two <= v
fn pow2_floor(v: i64) -> i64 {
    1i64 << (63 - v.max(1).leading_zeros())
}

pub struct Plan {
    kind: c_int,
    /// the logical dimensions, three of them (leading 1s for lower ranks)
    dims: [i64; 3],
    batch: i64,
    /// the layouts given (None: cuFFT's default, chosen at execution for in-place real transforms)
    inl: Option<Layout>,
    outl: Option<Layout>,
    axes: Vec<Axis>,
    /// a real transform of even length n = 2 m on its last axis: the m-point complex axis its pairs are transformed
    /// over ({pre}fft_rpost / _rpre)
    rhalf: Option<Axis>,
    stream: *mut c_void,
    work: u64,
    auto_alloc: bool,
    /// the Xt API's half-precision data (HALF_F16 / HALF_BF16), transformed in f32 (0: none)
    half: u8,
}

unsafe impl Send for Plan {}

fn plans() -> &'static Mutex<HashMap<cufftHandle, Box<Plan>>> {
    static P: OnceLock<Mutex<HashMap<cufftHandle, Box<Plan>>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_handle() -> cufftHandle {
    static N: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn is_double(kind: c_int) -> bool {
    matches!(kind, CUFFT_D2Z | CUFFT_Z2D | CUFFT_Z2Z)
}

/// The argument errors of the estimate / size queries: a size or batch below 1, an unknown transform type
/// A status as a result
fn ok(r: cufftResult) -> R {
    if r == CUFFT_SUCCESS { Ok(()) } else { Err(r) }
}

fn estimate_args(dims: &[i64], kind: c_int, batch: i64) -> Result<(), cufftResult> {
    if dims.iter().any(|&d| d < 1) || batch < 1 {
        return Err(CUFFT_INVALID_SIZE);
    }
    if !kind_ok(kind) {
        return Err(CUFFT_INVALID_TYPE);
    }
    Ok(())
}

fn kind_ok(kind: c_int) -> bool {
    matches!(kind, CUFFT_R2C | CUFFT_C2R | CUFFT_C2C | CUFFT_D2Z | CUFFT_Z2D | CUFFT_Z2Z)
}

impl Plan {
    fn elem(&self) -> u64 {
        if is_double(self.kind) {
            8
        } else {
            4
        }
    }
    fn vol(&self) -> i64 {
        self.dims.iter().product()
    }
    fn total(&self) -> i64 {
        self.vol() * self.batch
    }
    /// The bytes of the contiguous complex work buffers execution allocates
    fn work_size(&self) -> u64 {
        2 * self.total() as u64 * 2 * self.elem()
    }
    fn prefix(&self) -> &'static str {
        if is_double(self.kind) {
            "d"
        } else {
            "s"
        }
    }
}

/// cuFFT's default layouts: the real side's last axis is padded to 2 (n / 2 + 1) reals for in-place transforms
fn default_layout(dims: [i64; 3], half: bool, padded_real: bool) -> Layout {
    let mut last = dims[2];
    if half {
        last = dims[2] / 2 + 1;
    } else if padded_real {
        last = 2 * (dims[2] / 2 + 1);
    }
    Layout { stride: 1, dist: dims[0] * dims[1] * last, e1: dims[1], e2: last }
}

unsafe fn make_plan(
    kind: c_int,
    rank: c_int,
    n: *const c_int,
    inembed: *const c_longlong,
    istride: i64,
    idist: i64,
    onembed: *const c_longlong,
    ostride: i64,
    odist: i64,
    batch: i64,
    nembed_i32: (*const c_int, *const c_int),
) -> Result<Plan, cufftResult> {
    if !kind_ok(kind) {
        return Err(CUFFT_INVALID_TYPE);
    }
    if !(1..=3).contains(&rank) || n.is_null() || batch < 1 {
        return Err(CUFFT_INVALID_VALUE);
    }
    let r = rank as usize;
    let mut dims = [1i64; 3];
    for k in 0..r {
        let v = *n.add(k) as i64;
        if v < 1 {
            return Err(CUFFT_INVALID_SIZE);
        }
        dims[3 - r + k] = v;
    }
    if dims.iter().product::<i64>() * batch > i32::MAX as i64 / 4 {
        return Err(CUFFT_INVALID_SIZE);
    }
    let embed = |p64: *const c_longlong, p32: *const c_int, k: usize| -> i64 {
        if !p64.is_null() {
            *p64.add(k)
        } else {
            *p32.add(k) as i64
        }
    };
    let layout = |p64: *const c_longlong, p32: *const c_int, stride: i64, dist: i64| -> Option<Layout> {
        if p64.is_null() && p32.is_null() {
            return None;
        }
        // the embed of each axis but the first; lower ranks are the last axes
        let mut e = [1i64; 3];
        for k in 1..r {
            e[3 - r + k] = embed(p64, p32, k);
        }
        Some(Layout { stride, dist, e1: e[1], e2: e[2] })
    };
    let inl = layout(inembed, nembed_i32.0, istride, idist);
    let outl = layout(onembed, nembed_i32.1, ostride, odist);
    let double = is_double(kind);
    let mut axes = Vec::new();
    let mut s = 1;
    for k in (0..3).rev() {
        let len = dims[k];
        if len > 1 {
            axes.push(make_axis(len, s, double)?);
        }
        s *= len;
    }
    let rhalf = if kind != CUFFT_C2C && kind != CUFFT_Z2Z && dims[2] % 2 == 0 && dims[2] >= 4 {
        Some(make_axis(dims[2] / 2, 1, double)?)
    } else {
        None
    };
    Ok(Plan {
        kind,
        dims,
        batch,
        inl,
        outl,
        axes,
        rhalf,
        stream: std::ptr::null_mut(),
        work: 0,
        auto_alloc: true,
        half: 0,
    })
}

/// exp(-2 pi i k / n), k < n, interleaved
unsafe fn twiddles(n: i64, double: bool) -> Result<Tmp, cufftResult> {
    let mut b = Vec::with_capacity(n as usize * if double { 16 } else { 8 });
    for k in 0..n {
        // the angle reduced to the first octant's accuracy: k / n in [0, 1) exactly as a fraction
        let a = -2.0 * std::f64::consts::PI * (k as f64) / (n as f64);
        let (s, c) = a.sin_cos();
        if double {
            b.extend_from_slice(&c.to_le_bytes());
            b.extend_from_slice(&s.to_le_bytes());
        } else {
            b.extend_from_slice(&(c as f32).to_le_bytes());
            b.extend_from_slice(&(s as f32).to_le_bytes());
        }
    }
    upload(&b)
}

fn contiguous_complex(l: &Layout, dims: [i64; 3]) -> bool {
    l.stride == 1 && l.e1 == dims[1] && l.e2 == dims[2] && l.dist == dims.iter().product::<i64>()
}

/// The transform of a plan of f32 / f64 data (a half-precision plan's data only through cufftXtExec)
unsafe fn exec(plan: cufftHandle, idata: u64, odata: u64, dir: c_int, want: &[c_int]) -> R {
    if with_plan(plan, |p| p.half)? != 0 {
        return Err(CUFFT_INVALID_TYPE);
    }
    exec_f(plan, idata, odata, dir, want)
}

unsafe fn exec_f(plan: cufftHandle, idata: u64, odata: u64, dir: c_int, want: &[c_int]) -> R {
    let g = plans().lock().unwrap();
    let p = g.get(&plan).ok_or(CUFFT_INVALID_PLAN)?;
    if !want.contains(&p.kind) {
        return Err(CUFFT_INVALID_TYPE);
    }
    if dir != CUFFT_FORWARD && dir != CUFFT_INVERSE {
        return Err(CUFFT_INVALID_VALUE);
    }
    if idata == 0 || odata == 0 {
        return Err(CUFFT_INVALID_VALUE);
    }
    let pre = p.prefix();
    let e = p.elem();
    let dims = p.dims;
    let total = p.total();
    let in_place = idata == odata;
    let (in_mode, out_mode, dir) = match p.kind {
        CUFFT_R2C | CUFFT_D2Z => (1, 2, CUFFT_FORWARD),
        CUFFT_C2R | CUFFT_Z2D => (2, 1, CUFFT_INVERSE),
        _ => (0, 0, dir),
    };
    let inl = p.inl.unwrap_or_else(|| default_layout(dims, in_mode == 2, in_mode == 1 && in_place));
    let outl = p.outl.unwrap_or_else(|| default_layout(dims, out_mode == 2, out_mode == 1 && in_place));
    // R2C / D2Z whose last axis is a power of two that fits threadgroup memory: that axis in one launch reading the
    // real input and storing the half spectrum ({pre}fft_small_r*), the other axes as complex passes over the
    // n / 2 + 1 columns only, in the default half layout (no gather / scatter). C2R / Z2D the other way round: the
    // other axes over the half spectrum, then the last one with the conjugates mirrored and the real parts out
    // ({pre}fft_small_i*). With one axis the user's strides and distances are used directly; with more, rows at a
    // fixed pitch (the default and padded layouts).
    if in_mode != 0 && !p.axes.is_empty() && std::env::var_os("ZLUDA_FFT_NO_SMALL").is_none() {
        let a = &p.axes[0];
        let n = a.n;
        let h = n / 2 + 1;
        // (real side, half side): (row pitch, element stride)
        let (rl, hl) = if in_mode == 1 { (&inl, &outl) } else { (&outl, &inl) };
        let rows_ok = |l: &Layout| l.stride == 1 && l.e1 == dims[1] && l.dist == dims[0] * dims[1] * l.e2;
        let lay = if p.axes.len() == 1 {
            Some(((rl.dist, rl.stride), (hl.dist, hl.stride)))
        } else if rows_ok(rl) && rows_ok(hl) && hl.e2 == h && a.n == dims[2] {
            Some(((rl.e2, 1), (h, 1)))
        } else {
            None
        };
        if let (true, Some(((rd, rs), (hd, hs)))) = (a.s == 1 && n >= 16 && n & (n - 1) == 0 && n <= contig_max(e == 8)
            && !(n >= 2048 && std::env::var("ZLUDA_FFT_SMIX_2048").as_deref() != Ok("0")), lay) {
            let sg: f64 = if in_mode == 2 { -1.0 } else { 1.0 };
            let sgn: Vec<u8> = if e == 8 { sg.to_le_bytes().to_vec() } else { (sg as f32).to_le_bytes().to_vec() };
            let rows = total / n;
            let htotal = rows * h;
            // the other axes over the half spectrum, planned as complex axes at their half-spectrum stride (a
            // power-of-two length: one {pre}fft_small_c(g) launch, 256 x 256: 31.0 -> 22.7 us, 1024 x 64 35.7 -> 24.3)
            let small_ok = std::env::var_os("ZLUDA_FFT_NO_SMALL").is_none() && std::env::var_os("ZLUDA_FFT_NO_CG").is_none();
            let mut hp: Vec<Pass> = Vec::new();
            for (i, b) in p.axes.iter().enumerate().skip(1) {
                let hs = b.s / n * h;
                hp.extend(axis_passes(b, i, e == 8, small_ok && b.blue.is_none() && b.split.is_none()).into_iter().map(
                    |(len, r, ns, _, tw, t2)| if r == -5 { (len, r, hs, hs, tw, t2) } else { (len, r, ns, hs, tw, t2) }));
            }
            let last_axis = |x: u64, y: u64| -> R {
                let v = if in_mode == 2 { "i" } else { "r" };
                let c = pow2_floor((small_max(e == 8) / n).min(rows & -rows).min((tile_points() / n).max(1)));
                let bfl = c * n / 4;
                let (block, kk) = if c == 1 && bfl > 512 {
                    (bfl as u32, "_1")
                } else if bfl > 512 {
                    ((bfl / 2) as u32, "_k2")
                } else {
                    (bfl as u32, "")
                };
                let lg = n.trailing_zeros() as i64;
                let grid = ((rows / c) as u64).clamp(1, 1 << 16) as u32;
                let ((d, e1), (t2, e2)) = if in_mode == 1 { ((rd, rs), (hd, hs)) } else { ((hd, hs), (rd, rs)) };
                launch_block(&format!("{pre}fft_small_{v}{kk}{}", med_suffix(c * n)), grid, block, &[
                    i32v(total), i32v(n), i32v(lg / 2), i32v(lg % 2), Arg::Addr(x), Arg::Addr(y), Arg::Addr(a.tw.0),
                    Arg::Value(sgn.clone()), i32v(1), i32v(d), i32v(0), i32v(e1), i32v(t2), i32v(e2), Arg::Addr(a.tw.0),
                    i32v(c), i32v(lg), i32v(c.trailing_zeros() as i64), i32v(0),
                ])
            };
            let half_pass = |q: &Pass, x: u64, y: u64| -> R { run_pass(pre, e == 8, q, htotal, x, y, &sgn) };
            let hbytes = (htotal * 2 * e as i64) as u64;
            if in_mode == 1 {
                // passes alternate the output and one work buffer, ending in the output
                let t0 = Tmp::new(if hp.is_empty() { 16 } else { hbytes })?;
                let mut cur = if hp.len() % 2 == 0 { odata } else { t0.0 };
                last_axis(idata, cur)?;
                for q in &hp {
                    let dst = if cur == odata { t0.0 } else { odata };
                    half_pass(q, cur, dst)?;
                    cur = dst;
                }
                return Ok(());
            }
            // C2R: the half spectrum's passes into work buffers (the input is left as it is), then the last axis
            if hp.is_empty() {
                return last_axis(idata, odata);
            }
            let ts = [Tmp::new(hbytes)?, Tmp::new(hbytes)?];
            let mut cur = idata;
            for q in &hp {
                let dst = if cur == ts[0].0 { ts[1].0 } else { ts[0].0 };
                half_pass(q, cur, dst)?;
                cur = dst;
            }
            return last_axis(cur, odata);
        }
    }
    // R2C / D2Z (C2R / Z2D) of an even last axis n = 2 m otherwise: the real pairs as m complex points, the m-point
    // transform, then {pre}fft_rpost to the half spectrum (before it, {pre}fft_rpre from the half spectrum) and the
    // other axes over the n / 2 + 1 columns only, instead of the n-point complex transform of the gathered reals
    // and every axis over all n columns
    if let (true, Some(rh)) = (in_mode != 0 && std::env::var_os("ZLUDA_FFT_NO_RPACK").is_none(), &p.rhalf) {
        let n = dims[2];
        let (m, h) = (n / 2, n / 2 + 1);
        let (rl, hl) = if in_mode == 1 { (&inl, &outl) } else { (&outl, &inl) };
        let flat = dims[0] * dims[1] == 1;
        if rl.stride == 1 && (p.batch == 1 || rl.dist % 2 == 0) && (flat || rl.e2 % 2 == 0) {
            let zl = Layout { stride: 1, dist: rl.dist / 2, e1: rl.e1, e2: if flat { m } else { rl.e2 / 2 } };
            let zdims = [dims[0], dims[1], m];
            let hdims = [dims[0], dims[1], h];
            // contiguous rows of `d` points (the embeds of a single transform's absent axes ignored)
            let dense = |l: &Layout, d: [i64; 3]| {
                let v = d.iter().product::<i64>();
                l.stride == 1 && (flat || l.e2 == d[2] && (dims[0] == 1 || l.e1 == d[1])) && (p.batch == 1 || l.dist == v)
            };
            let rows = total / n;
            let (zt, ht) = (rows * m, rows * h);
            let bytes = (zt.max(ht) * 2 * e as i64) as u64;
            let ts = [Tmp::new(bytes)?, Tmp::new(bytes)?];
            let free = |c: u64| if c == ts[0].0 { ts[1].0 } else { ts[0].0 };
            let sgn: Vec<u8> = if e == 8 {
                (if in_mode == 2 { -1.0f64 } else { 1.0 }).to_le_bytes().to_vec()
            } else {
                (if in_mode == 2 { -1.0f32 } else { 1.0 }).to_le_bytes().to_vec()
            };
            let small_ok = std::env::var_os("ZLUDA_FFT_NO_SMALL").is_none();
            let zp = axis_passes(rh, 0, e == 8, small_ok);
            let mut hp: Vec<Pass> = Vec::new();
            for (i, b) in p.axes.iter().enumerate().skip(1) {
                let hs = b.s / n * h;
                hp.extend(axis_passes(b, i, e == 8, small_ok && b.blue.is_none() && b.split.is_none()).into_iter().map(
                    |(len, r, ns, _, tw, t2)| if r == -5 { (len, r, hs, hs, tw, t2) } else { (len, r, ns, hs, tw, t2) }));
            }
            let zpass = |q: &Pass, x: u64, y: u64| -> R {
                if q.1 == -4 {
                    run_blue(pre, e == 8, rh.blue.as_ref().ok_or(CUFFT_INTERNAL_ERROR)?, m, zt, x, y, &sgn, in_mode == 2)
                } else {
                    run_pass(pre, e == 8, q, zt, x, y, &sgn)
                }
            };
            let tw = p.axes[0].tw.0;
            // the m points in one {pre}fft_smix pass: rpost / rpre fused into its store / load
            // ({pre}fft_smix_rp / _rq), one launch fewer
            let fuse = match &zp[..] {
                [q @ (_, -3, ..)] if std::env::var_os("ZLUDA_FFT_NO_RPACK_FUSE").is_none() => Some(*q),
                _ => None,
            };
            if in_mode == 1 {
                let mut cur = if dense(&zl, zdims) {
                    idata
                } else {
                    launch(&format!("{pre}fft_gather"), zt as u64, &[
                        i32v(zt), i32v(zdims[0]), i32v(zdims[1]), i32v(zdims[2]), Arg::Addr(idata), i32v(1),
                        i32v(zl.dist), i32v(zl.e1), i32v(zl.e2), i32v(0), Arg::Addr(ts[0].0),
                    ])?;
                    ts[0].0
                };
                let hout = dense(hl, hdims);
                if let Some(q) = fuse {
                    let dst = if hp.is_empty() && hout { odata } else { free(cur) };
                    run_pass_v(pre, e == 8, &q, zt, cur, dst, &sgn, Some("_rp"), &[Arg::Addr(tw)])?;
                    cur = dst;
                } else {
                    for q in &zp {
                        let dst = free(cur);
                        zpass(q, cur, dst)?;
                        cur = dst;
                    }
                    let dst = if hp.is_empty() && hout { odata } else { free(cur) };
                    launch(&format!("{pre}fft_rpost"), ht as u64, &[i32v(ht), i32v(m), Arg::Addr(cur), Arg::Addr(dst), Arg::Addr(tw)])?;
                    cur = dst;
                }
                for (k, q) in hp.iter().enumerate() {
                    let dst = if k + 1 == hp.len() && hout { odata } else { free(cur) };
                    run_pass(pre, e == 8, q, ht, cur, dst, &sgn)?;
                    cur = dst;
                }
                if cur != odata {
                    launch(&format!("{pre}fft_scatter"), ht as u64, &[
                        i32v(ht), i32v(hdims[0]), i32v(hdims[1]), i32v(hdims[2]), Arg::Addr(cur), Arg::Addr(odata),
                        i32v(hl.stride), i32v(hl.dist), i32v(hl.e1), i32v(if flat { h } else { hl.e2 }), i32v(0),
                    ])?;
                }
                return Ok(());
            }
            let mut cur = if dense(hl, hdims) {
                idata
            } else {
                launch(&format!("{pre}fft_gather"), ht as u64, &[
                    i32v(ht), i32v(hdims[0]), i32v(hdims[1]), i32v(hdims[2]), Arg::Addr(idata), i32v(hl.stride),
                    i32v(hl.dist), i32v(hl.e1), i32v(if flat { h } else { hl.e2 }), i32v(0), Arg::Addr(ts[0].0),
                ])?;
                ts[0].0
            };
            for q in &hp {
                let dst = free(cur);
                run_pass(pre, e == 8, q, ht, cur, dst, &sgn)?;
                cur = dst;
            }
            let zout = dense(&zl, zdims);
            if let Some(q) = fuse {
                let dst = if zout { odata } else { free(cur) };
                run_pass_v(pre, e == 8, &q, zt, cur, dst, &sgn, Some("_rq"), &[Arg::Addr(tw)])?;
                cur = dst;
            } else {
                let dst = free(cur);
                launch(&format!("{pre}fft_rpre"), zt as u64, &[i32v(zt), i32v(m), Arg::Addr(cur), Arg::Addr(dst), Arg::Addr(tw)])?;
                cur = dst;
            }
            for (k, q) in zp.iter().enumerate().filter(|_| fuse.is_none()) {
                let dst = if k + 1 == zp.len() && zout { odata } else { free(cur) };
                zpass(q, cur, dst)?;
                cur = dst;
            }
            if cur != odata {
                launch(&format!("{pre}fft_scatter"), zt as u64, &[
                    i32v(zt), i32v(zdims[0]), i32v(zdims[1]), i32v(zdims[2]), Arg::Addr(cur), Arg::Addr(odata),
                    i32v(1), i32v(zl.dist), i32v(zl.e1), i32v(zl.e2), i32v(0),
                ])?;
            }
            return Ok(());
        }
    }
    // R2C / D2Z (C2R / Z2D) of more than one axis otherwise (an odd last axis, or a layout the packed path does not
    // take): the last axis over all n columns, its half spectrum kept (rows of n / 2 + 1), then the other axes over
    // those columns only, instead of every axis over all n (C2R: the other axes first, then each row's mirrored half,
    // conjugated along the last axis only, and the last axis)
    if in_mode != 0 && p.axes.len() > 1 && dims[2] > 1 && p.axes[0].s == 1 && p.axes[0].n == dims[2]
        && std::env::var_os("ZLUDA_FFT_NO_HALFAX").is_none()
    {
        let n = dims[2];
        let h = n / 2 + 1;
        let rows = total / n;
        let ht = rows * h;
        let hdims = [dims[0], dims[1], h];
        let hl = if in_mode == 1 { &outl } else { &inl };
        let dense = |l: &Layout| {
            l.stride == 1 && l.e2 == h && (dims[0] == 1 || l.e1 == dims[1]) && (p.batch == 1 || l.dist == dims[0] * dims[1] * h)
        };
        let cbytes = total as u64 * 2 * e;
        let ts = [Tmp::new(cbytes)?, Tmp::new(cbytes)?];
        let free = |c: u64| if c == ts[0].0 { ts[1].0 } else { ts[0].0 };
        let sgn: Vec<u8> = if e == 8 {
            (if in_mode == 2 { -1.0f64 } else { 1.0 }).to_le_bytes().to_vec()
        } else {
            (if in_mode == 2 { -1.0f32 } else { 1.0 }).to_le_bytes().to_vec()
        };
        let small_ok = std::env::var_os("ZLUDA_FFT_NO_SMALL").is_none();
        let a0 = axis_passes(&p.axes[0], 0, e == 8, small_ok);
        let mut hp: Vec<Pass> = Vec::new();
        for (i, b) in p.axes.iter().enumerate().skip(1) {
            let hs = b.s / n * h;
            hp.extend(axis_passes(b, i, e == 8, small_ok && b.blue.is_none() && b.split.is_none()).into_iter().map(
                |(len, r, ns, _, tw, t2)| if r == -5 { (len, r, hs, hs, tw, t2) } else { (len, r, ns, hs, tw, t2) }));
        }
        let pass0 = |q: &Pass, x: u64, y: u64| -> R {
            if q.1 == -4 {
                let b = p.axes[0].blue.as_ref().ok_or(CUFFT_INTERNAL_ERROR)?;
                run_blue(pre, e == 8, b, n, total, x, y, &sgn, in_mode == 2)
            } else {
                run_pass(pre, e == 8, q, total, x, y, &sgn)
            }
        };
        // rows of n points <-> rows of h: mode 2 (the half: indices up to n / 2; gather: the rest the conjugates of
        // their mirrors in the row)
        let rows_args = |x: u64, y: u64, gather: bool| -> Vec<Arg<'static>> {
            let mut v = vec![i32v(total), i32v(1), i32v(1), i32v(n), Arg::Addr(x)];
            if gather {
                v.extend([i32v(1), i32v(h), i32v(1), i32v(1), i32v(2), Arg::Addr(y)]);
            } else {
                v.extend([Arg::Addr(y), i32v(1), i32v(h), i32v(1), i32v(1), i32v(2)]);
            }
            v
        };
        if in_mode == 1 {
            launch(&format!("{pre}fft_gather"), total as u64, &[
                i32v(total), i32v(dims[0]), i32v(dims[1]), i32v(dims[2]), Arg::Addr(idata), i32v(inl.stride),
                i32v(inl.dist), i32v(inl.e1), i32v(inl.e2), i32v(1), Arg::Addr(ts[0].0),
            ])?;
            let mut cur = ts[0].0;
            for q in &a0 {
                let dst = free(cur);
                pass0(q, cur, dst)?;
                cur = dst;
            }
            let dst = free(cur);
            launch(&format!("{pre}fft_scatter"), total as u64, &rows_args(cur, dst, false))?;
            cur = dst;
            let hout = dense(hl);
            for (k, q) in hp.iter().enumerate() {
                let dst = if k + 1 == hp.len() && hout { odata } else { free(cur) };
                run_pass(pre, e == 8, q, ht, cur, dst, &sgn)?;
                cur = dst;
            }
            if cur != odata {
                launch(&format!("{pre}fft_scatter"), ht as u64, &[
                    i32v(ht), i32v(hdims[0]), i32v(hdims[1]), i32v(hdims[2]), Arg::Addr(cur), Arg::Addr(odata),
                    i32v(hl.stride), i32v(hl.dist), i32v(hl.e1), i32v(hl.e2), i32v(0),
                ])?;
            }
            return Ok(());
        }
        let mut cur = if dense(hl) {
            idata
        } else {
            launch(&format!("{pre}fft_gather"), ht as u64, &[
                i32v(ht), i32v(hdims[0]), i32v(hdims[1]), i32v(hdims[2]), Arg::Addr(idata), i32v(hl.stride),
                i32v(hl.dist), i32v(hl.e1), i32v(hl.e2), i32v(0), Arg::Addr(ts[0].0),
            ])?;
            ts[0].0
        };
        for q in &hp {
            let dst = free(cur);
            run_pass(pre, e == 8, q, ht, cur, dst, &sgn)?;
            cur = dst;
        }
        let dst = free(cur);
        launch(&format!("{pre}fft_gather"), total as u64, &rows_args(cur, dst, true))?;
        cur = dst;
        for q in &a0 {
            let dst = free(cur);
            pass0(q, cur, dst)?;
            cur = dst;
        }
        return launch(&format!("{pre}fft_scatter"), total as u64, &[
            i32v(total), i32v(dims[0]), i32v(dims[1]), i32v(dims[2]), Arg::Addr(cur), Arg::Addr(odata),
            i32v(outl.stride), i32v(outl.dist), i32v(outl.e1), i32v(outl.e2), i32v(1),
        ]);
    }
    let cbytes = total as u64 * 2 * e;
    let tmps = [Tmp::new(cbytes)?, Tmp::new(cbytes)?];
    let sgn: Vec<u8> = if e == 8 {
        (if dir == CUFFT_INVERSE { -1.0f64 } else { 1.0 }).to_le_bytes().to_vec()
    } else {
        (if dir == CUFFT_INVERSE { -1.0f32 } else { 1.0 }).to_le_bytes().to_vec()
    };

    // the source of the first pass: the user's data when it is contiguous complex, else a gathered copy
    let mut cur = if in_mode == 0 && contiguous_complex(&inl, dims) {
        idata
    } else {
        launch(&format!("{pre}fft_gather"), total as u64, &[
            i32v(total), i32v(dims[0]), i32v(dims[1]), i32v(dims[2]), Arg::Addr(idata), i32v(inl.stride),
            i32v(inl.dist), i32v(inl.e1), i32v(inl.e2), i32v(in_mode), Arg::Addr(tmps[0].0),
        ])?;
        tmps[0].0
    };
    let direct_out = out_mode == 0 && contiguous_complex(&outl, dims);
    let small_ok = std::env::var_os("ZLUDA_FFT_NO_SMALL").is_none();
    // (length, radix, Ns, stride, twiddles, second table): radix 0 = {pre}fft_small on a whole contiguous axis;
    // -1 / -2 = the two halves of a split long axis (Ns = n2)
    let mut passes: Vec<Pass> = Vec::new();
    let mut i = 0;
    while i < p.axes.len() {
        let a = &p.axes[i];
        // the contiguous axis and the next one, both powers of two whose planes fit threadgroup memory: one
        // {pre}fft_small2 launch (radix -8; Ns = the second axis's length, the second table its twiddles)
        if let Some(b) = p.axes.get(i + 1).filter(|b| small_ok && small2_ok(a, b, e == 8)) {
            passes.push((a.n * b.n, -8, b.n, 1, a.tw.0, b.tw.0));
            i += 2;
            continue;
        }
        passes.extend(axis_passes(a, i, e == 8, small_ok));
        i += 1;
    }
    // all axes of length 1: a copy (radix 1). A pass in place goes to a work buffer, scattered back below.
    let one = if passes.is_empty() { Some(twiddles(1, e == 8)?) } else { None };
    if passes.is_empty() {
        passes.push((1, 1, 1, 1, 0, 0));
    }
    let n_passes = passes.len();
    for (k, &(n, r, ns, s, tw, tw2)) in passes.iter().enumerate() {
        let last = k + 1 == n_passes;
        let free = if cur == tmps[0].0 { tmps[1].0 } else { tmps[0].0 };
        let dst = if last && direct_out && odata != cur { odata } else { free };
        let tw = if tw == 0 { one.as_ref().map(|t| t.0).ok_or(CUFFT_INTERNAL_ERROR)? } else { tw };
        if r == -4 {
            let b = p.axes[ns as usize].blue.as_ref().ok_or(CUFFT_INTERNAL_ERROR)?;
            run_blue(&pre, e == 8, b, n, total, cur, dst, &sgn, dir == CUFFT_INVERSE)?;
        } else {
            run_pass(&pre, e == 8, &(n, r, ns, s, tw, tw2), total, cur, dst, &sgn)?;
        }
        cur = dst;
    }
    if cur != odata {
        let mode = out_mode;
        launch(&format!("{pre}fft_scatter"), total as u64, &[
            i32v(total), i32v(dims[0]), i32v(dims[1]), i32v(dims[2]), Arg::Addr(cur), Arg::Addr(odata),
            i32v(outl.stride), i32v(outl.dist), i32v(outl.e1), i32v(outl.e2), i32v(mode),
        ])?;
    }
    Ok(())
}

/// Axes a (contiguous) and b (the next, at stride a.n) transformed as planes in one {pre}fft_small2 launch
fn small2_ok(a: &Axis, b: &Axis, double: bool) -> bool {
    let p2 = |x: &Axis| x.n >= 4 && x.n & (x.n - 1) == 0 && x.blue.is_none() && x.split.is_none();
    // one butterfly a thread: at most 2048 points (512 threads); two a thread (spills) measured slower than two
    // launches (64 x 64: 35.5 us against 22.2)
    a.s == 1 && b.s == a.n && p2(a) && p2(b) && a.n * b.n <= small_max(double).min(2048)
        && std::env::var_os("ZLUDA_FFT_NO_2D").is_none()
}

/// A pass of an axis: (length, radix, Ns, stride, twiddles, second table). Radix 0 = {pre}fft_small on a whole
/// contiguous axis; -1 / -2 = the two halves of a split long axis (Ns = n2); -3 = {pre}fft_smix (Ns: the packed
/// radices); -4 = Bluestein's algorithm (Ns: the axis's index in the plan); others a Stockham pass of that radix.
type Pass = (i64, i64, i64, i64, u64, u64);

/// The passes of one axis
fn axis_passes(a: &Axis, idx: usize, double: bool, small_ok: bool) -> Vec<Pass> {
    let mut passes = Vec::new();
    if a.blue.is_some() && small_ok {
        passes.push((a.n, -4, idx as i64, 1, a.tw.0, 0));
        return passes;
    }
    if small_ok && a.s == 1 && a.n >= 16 && a.n & (a.n - 1) == 0 && a.n <= contig_max(double) && !smix_pow2(a.n, double) {
        passes.push((a.n, 0, 1, 1, a.tw.0, 0));
        return passes;
    }
    // a strided power-of-two axis in one launch: tiles of adjacent columns in threadgroup memory
    // ({pre}fft_small_c; {pre}fft_small_cg for a stride not a power of two, e.g. the n / 2 + 1 columns of a
    // multi-dimensional R2C: 256 x 256 31.0 -> 22.7 us; radix -5 here, Ns = the stride)
    if small_ok && a.s > 1 && (a.s & (a.s - 1) == 0 || std::env::var_os("ZLUDA_FFT_NO_CG").is_none()) && a.n >= 16 && a.n & (a.n - 1) == 0 && a.n <= contig_max(double)
        && !smix_pow2(a.n, double)
        && std::env::var_os("ZLUDA_FFT_NO_COLS").is_none()
    {
        passes.push((a.n, -5, a.s, a.s, a.tw.0, 0));
        return passes;
    }
    // any other length of radices 2, 3, 4, 5, 7, 8 (at most 6) within half the threadgroup memory: one launch of
    // {pre}fft_smix
    let mut rs = radices_mix(a.n);
    // double with no radix-7 factor: each 8 as 4 x 2 when that keeps six passes at most, so {pre}fft_smix5 (radices
    // up to 5) runs instead of the full kernel (104 vs 128 GPRs, 0.33 vs 0.80 MB): z2z 1000 x 64 724.7 -> 202.6 us, 360 x 64
    // 335.8 -> 154.3, 200 x 64 321.0 -> 144.8, 40 x 256 269.2 -> 114.8 (ZLUDA_FFT_SMIX_D8 keeps the 8s)
    if double && !rs.contains(&7) && std::env::var_os("ZLUDA_FFT_SMIX_D8").is_none() {
        let n8 = rs.iter().filter(|&&r| r == 8).count();
        if rs.len() + n8 <= 6 {
            let mut t: Vec<i64> = Vec::new();
            for &r in &rs {
                if r == 8 { t.push(4); t.push(2); } else { t.push(r); }
            }
            rs = t;
        }
    }
    // (a strided axis too: element l of transform b at (b / s) n s + b % s + l s; 100 x 128 R2C 26.0 -> 21.8 us, C2C 360 x 64 32.1 -> 23.7)
    // (also a contiguous axis under 8 points of two radices, one launch instead of one a radix: 6 x 8192 12.0 -> 10.3
    // us; not one radix, 4 x 16384 6.8 -> 11.4, 5 x 5 x 5 x 64 16.1 -> 32.8, nor strided, 3 x 256 x 64 17.4 -> 20.4)
    if small_ok && (a.s == 1 || std::env::var_os("ZLUDA_FFT_NO_SMIX_S").is_none()) && (a.n >= 8 || a.s == 1 && rs.len() > 1)
        && a.n <= small_max(double) / 2 && rs.len() <= 6
        && rs.iter().all(|r| [2, 3, 4, 5, 7, 8].contains(r))
    {
        let packed = rs.iter().rev().fold(0i64, |acc, &r| (acc << 5) | r);
        passes.push((a.n, -3, packed | ((rs.len() as i64) << 32), a.s, a.tw.0, 0));
        return passes;
    }
    if let (true, Some((n2, t1, t2))) = (small_ok && a.n & (a.n - 1) != 0, &a.split) {
        passes.push((a.n, -6, *n2, 1, t1.0, a.tw.0));
        passes.push((a.n, -7, *n2, 1, t2.0, 0));
        return passes;
    }
    if let (true, Some((n2, t1, t2))) = (small_ok && std::env::var_os("ZLUDA_FFT_NO_SPLIT").is_none(), &a.split) {
        passes.push((a.n, -1, *n2, 1, t2.0, 0));
        passes.push((a.n, -2, *n2, 1, t1.0, a.tw.0));
        return passes;
    }
    let mut ns = 1;
    // a large prime factor (no butterfly kernel) first: Ns = 1 there, so {pre}fft_dftp's conjugate pairs apply
    let mut rs = radices(a.n);
    if rs.len() > 1 && *rs.last().unwrap() > 16 && std::env::var_os("ZLUDA_FFT_NO_PRIME_FIRST").is_none() {
        rs.rotate_right(1);
    }
    for r in rs {
        passes.push((a.n, r, ns, a.s, a.tw.0, 0));
        ns *= r;
    }
    passes
}

/// Bluestein's algorithm on rows of n contiguous points (total / n rows) from `cur` to `dst`: the chirp and zero
/// padding to M, the M-point transform, the kernel's spectrum, the inverse M-point transform, the chirp
unsafe fn run_blue(pre: &str, double: bool, b: &Blue, n: i64, total: i64, cur: u64, dst: u64, sgn: &[u8], inv: bool) -> R {
    let e = if double { 8 } else { 4 };
    let m = b.m;
    let mt = total / n * m;
    let passes = axis_passes(&b.ax, 0, double, true);
    // M in one {pre}fft_small pass or a split one: the chirp products and the kernel's spectrum fused into the
    // loads and stores of the first and last passes ({pre}fft_small_bf / _bi; _cbf, _tbm and _tbi): 1009 x 64
    // 73.6 -> 50.8 us, two launches instead of five
    // M in one {pre}fft_smix: the whole convolution in one launch ({pre}fft_smix_bs: the chirp products, both
    // transforms and the kernel's spectrum in threadgroup memory)
    let forced = match (m <= small_max(double) / 2, env_i64("ZLUDA_FFT_BLUE_SMIX_MIN", i64::MAX), mix_rad(m, double)) {
        (true, lo, Some(rad)) if m >= lo => Some((m, -3, rad, 1, b.ax.tw.0, 0)),
        _ => None,
    };
    // (not double by default: one software-f64 workgroup a row, z2z 509 x1 598.6 us against 190.7 for the fused
    // dfft_small launches; dfft_smix itself is slower than dfft_small, 1024 x1 284.1 against 86.8)
    let one = match &passes[..] {
        [q @ (_, -3, ..)] if !double => Some(*q),
        _ => forced,
    };
    if let (Some(q), None) = (one, std::env::var_os("ZLUDA_FFT_NO_BLUE_SMIX")) {
        let spec = if inv { b.bi.0 } else { b.bf.0 };
        let extra = [i32v(n), Arg::Addr(b.chirp.0), Arg::Value(sgn.to_vec()), Arg::Addr(spec)];
        return run_pass_v(pre, double, &q, mt, cur, dst, &fwd_sgn(double), Some("_bs"), &extra);
    }
    let fused: Option<[&[Option<&str>]; 2]> = match passes[..] {
        [(_, 0, ..)] => Some([&[Some("_bf")], &[Some("_bi")]]),
        [(_, -1, ..), (_, -2, ..)] => Some([&[Some("_cbf"), Some("_tbm")], &[None, Some("_tbi")]]),
        _ => None,
    };
    if let (Some(fv), None) = (fused, std::env::var_os("ZLUDA_FFT_NO_BLUE_FUSE")) {
        let w = [Tmp::new((mt * 2 * e) as u64)?, Tmp::new((mt * 2 * e) as u64)?];
        let spec = if inv { b.bi.0 } else { b.bf.0 };
        let extra = [i32v(n), Arg::Addr(b.chirp.0), Arg::Value(sgn.to_vec()), Arg::Addr(spec)];
        let mut at = cur;
        let last = 2 * passes.len() - 1;
        let mut k = 0;
        for (vs, s2) in [(fv[0], fwd_sgn(double)), (fv[1], inv_sgn(double))] {
            for (q, v) in passes.iter().zip(vs) {
                let to = if k == last { dst } else if at == w[0].0 { w[1].0 } else { w[0].0 };
                run_pass_v(pre, double, q, mt, at, to, &s2, *v, if v.is_some() { &extra } else { &[] })?;
                at = to;
                k += 1;
            }
        }
        return Ok(());
    }
    let w = [Tmp::new((mt * 2 * e) as u64)?, Tmp::new((mt * 2 * e) as u64)?];
    launch(&format!("{pre}fft_bs_pre"), mt as u64, &[
        i32v(mt), i32v(n), i32v(m), Arg::Addr(cur), Arg::Addr(w[0].0), Arg::Addr(b.chirp.0), Arg::Value(sgn.to_vec()),
    ])?;
    let mut at = w[0].0;
    for q in &passes {
        let to = if at == w[0].0 { w[1].0 } else { w[0].0 };
        run_pass(pre, double, q, mt, at, to, &fwd_sgn(double))?;
        at = to;
    }
    launch(&format!("{pre}fft_bs_mul"), mt as u64, &[
        i32v(mt), i32v(m), Arg::Addr(at), Arg::Addr(if inv { b.bi.0 } else { b.bf.0 }),
    ])?;
    for q in &passes {
        let to = if at == w[0].0 { w[1].0 } else { w[0].0 };
        run_pass(pre, double, q, mt, at, to, &inv_sgn(double))?;
        at = to;
    }
    launch(&format!("{pre}fft_bs_post"), total as u64, &[
        i32v(total), i32v(n), i32v(m), Arg::Addr(at), Arg::Addr(dst), Arg::Addr(b.chirp.0), Arg::Value(sgn.to_vec()),
    ])
}

fn fwd_sgn(double: bool) -> Vec<u8> {
    if double { 1.0f64.to_le_bytes().to_vec() } else { 1.0f32.to_le_bytes().to_vec() }
}

fn inv_sgn(double: bool) -> Vec<u8> {
    if double { (-1.0f64).to_le_bytes().to_vec() } else { (-1.0f32).to_le_bytes().to_vec() }
}

/// Runs one pass over `total` complex elements from `cur` to `dst`
unsafe fn run_pass(pre: &str, double: bool, q: &Pass, total: i64, cur: u64, dst: u64, sgn: &[u8]) -> R {
    run_pass_v(pre, double, q, total, cur, dst, sgn, None, &[])
}

/// run_pass with {pre}fft_small's variant replaced (`fv`, a Bluestein one taking the `extra` arguments)
unsafe fn run_pass_v(pre: &str, double: bool, q: &Pass, total: i64, cur: u64, dst: u64, sgn: &[u8], fv: Option<&str>, extra: &[Arg]) -> R {
    let &(n, r, ns, s, tw, tw2) = q;
    let sgn = sgn.to_vec();
    if r == -3 {
        let nt = total / n;
        // contiguous short transforms: C per workgroup (a power of two dividing the count; C n within the buffer
        // about ZLUDA_FFT_MIX_CT (512) threads): 75 x 256 22.3 -> 11.0 us, 12 x 1024 37.5 -> 8.4)
        let rmin0 = (0..(ns >> 32)).map(|i| (ns >> (5 * i)) & 31).min().unwrap_or(2);
        // (512, one transform above 512 points: 360 x 256 31.8 -> 20.3 us, 120 x 512 27.3 -> 14.9, 100 x 1024
        // 28.7 -> 19.6; 1000 and 768 points slower at two per workgroup, 16.4 -> 19.4 and 16.0 -> 18.7)
        let ct = env_i64("ZLUDA_FFT_MIX_CT", if n > 512 { 1 } else { 512 });
        // strided: C adjacent columns ({pre}fft_smix_s; ZLUDA_FFT_MIX_S_CT points, default as contiguous)
        let cap = if s == 1 { ((small_max(double) / 2) / n).min(ct * rmin0 / n).max(1) }
            else { ((small_max(double) / 2) / n).min(env_i64("ZLUDA_FFT_MIX_S_CT", ct) * rmin0 / n).min(pow2_floor(s)).max(1) };
        // above 512 points, two per workgroup once there are at least ZLUDA_FFT_MIX_PAIR (128) transforms: 1000 x 128
        // 26.5 -> 23.6 us, 1000 x 256 45.0 -> 40.7, 768 x 256 42.0 -> 34.8, 600 x 256 36.4 -> 30.5 (64 or fewer slower,
        // 1000 x 64 16.5 -> 19.3)
        let cap = if s == 1 && n > 512 && nt >= env_i64("ZLUDA_FFT_MIX_PAIR", 128) { cap.max(((small_max(double) / 2) / n).min(2)) } else { cap };
        // double: at most ZLUDA_FFT_MIX_DPTS (256) points a workgroup, more workgroups for its long software arithmetic:
        // z2z 40 x 256 114.8 -> 109.3 us, 200 x 64 144.8 -> 139.4, 360 x 64 154.3 -> 150.7
        let cap = if double { cap.min((env_i64("ZLUDA_FFT_MIX_DPTS", 256) / n).max(1)) } else { cap };
        let cap = env_i64("ZLUDA_FFT_MIX_C", cap).max(1);
        let c = pow2_floor(cap.min(nt & -nt));
        // threads: about the largest pass's butterflies (n / smallest radix), at most mix_block()
        let rmin = (0..(ns >> 32)).map(|i| (ns >> (5 * i)) & 31).min().unwrap_or(2);
        let block = ((c * n / rmin + 31) / 32 * 32).clamp(32, mix_block()) as u32;
        let grid = ((nt / c) as u64).clamp(1, 1 << 16) as u32;
        // radices all <= 5: {pre}fft_smix5 (fewer registers)
        let v5 = (0..(ns >> 32)).all(|i| (ns >> (5 * i)) & 31 <= 5) && std::env::var_os("ZLUDA_FFT_NO_SMIX5").is_none();
        let mode = match fv { Some(v) => v, None if s > 1 && c > 1 => "_s", None => "" };
        let mut args = vec![
            i32v(total), i32v(n), i32v(ns >> 32), i32v(ns & 0xffff_ffff), Arg::Addr(cur), Arg::Addr(dst),
            Arg::Addr(tw), Arg::Value(sgn.clone()), i32v(c), i32v(s), i32v(if s == 1 { n } else { n * s }),
        ];
        args.extend(extra.iter().map(|a| match a {
            Arg::Bytes(b) => Arg::Bytes(b),
            Arg::Addr(x) => Arg::Addr(*x),
            Arg::Value(v) => Arg::Value(v.clone()),
        }));
        launch_block(&format!("{pre}fft_smix{}{}", if v5 { "5" } else { "" }, mode), grid, block, &args)?;
        return Ok(());
    }
    // the halves of a mixed-radix split (n = n1 n2, ns = n2): -6 the n1-point columns (stride n2, times the n-point
    // twiddles on the store), -7 the n2-point rows (stored transposed)
    if r == -6 || r == -7 {
        let n2 = ns;
        let n1 = n / n2;
        let (len, sv) = if r == -6 { (n1, n2) } else { (n2, n1) };
        let rad = mix_rad(len, double).ok_or(CUFFT_EXEC_FAILED)?;
        let ntr = total / len;
        // about ZLUDA_FFT_MIX_SPLIT_PTS (1024) points a workgroup (3000 x 16: 256 44.6 us, 512 33.1, 1024 28.3, 2048 36.1)
        let c = pow2_floor((small_max(double) / 2 / len).min((env_i64("ZLUDA_FFT_MIX_SPLIT_PTS", 1024) / len).max(1)).min(ntr & -ntr).max(1));
        let rmin = (0..(rad >> 32)).map(|i| (rad >> (5 * i)) & 31).min().unwrap_or(2);
        let block = ((c * len / rmin + 31) / 32 * 32).clamp(32, mix_block()) as u32;
        let grid = ((ntr / c) as u64).clamp(1, 1 << 16) as u32;
        let v5 = (0..(rad >> 32)).all(|i| (rad >> (5 * i)) & 31 <= 5) && std::env::var_os("ZLUDA_FFT_NO_SMIX5").is_none();
        let mut args = vec![
            i32v(total), i32v(len), i32v(rad >> 32), i32v(rad & 0xffff_ffff), Arg::Addr(cur), Arg::Addr(dst),
            Arg::Addr(tw), Arg::Value(sgn.clone()), i32v(c), i32v(sv), i32v(n),
        ];
        if r == -6 {
            args.push(Arg::Addr(tw2));
        }
        launch_block(&format!("{pre}fft_smix{}{}", if v5 { "5" } else { "" }, if r == -6 { "_c" } else { "_t" }), grid, block, &args)?;
        return Ok(());
    }
    // two axes as planes of n = nA nB points (Ns = nB; tables tw, tw2): C planes a workgroup, C n / 4 threads
    if r == -8 {
        let (nb, na) = (ns, n / ns);
        let c = pow2_floor((small_max(double) / n).min((total / n) & -(total / n)).min((tile_points() / n).max(1)));
        let block = (c * n / 4) as u32;
        let grid = ((total / n / c) as u64).clamp(1, 1 << 16) as u32;
        launch_block(&format!("{pre}fft_small2{}", med_suffix(c * n)), grid, block, &[
            i32v(total), i32v(na.trailing_zeros() as i64), i32v(nb.trailing_zeros() as i64), Arg::Addr(cur),
            Arg::Addr(dst), Arg::Addr(tw), Arg::Addr(tw2), Arg::Value(sgn.to_vec()), i32v(c),
            i32v(c.trailing_zeros() as i64),
        ])?;
        return Ok(());
    }
    if r <= 0 {
        let sm = small_max(double);
        let (n2, n1) = (ns, n / ns);
        // (variant, transform length, S, D, T1, E1, T2, E2, transforms per workgroup)
        let (var, len, sv, d, t1, e1, t2, e2, c) = match r {
            0 => {
                let nt = total / n;
                let c = pow2_floor((sm / n).min(nt & -nt).min((tile_points() / n).max(1)));
                ("", n, 1, n, 0, 1, 0, 1, c)
            }
            -1 => ("_c", n2, n1, n, 1, n1, 1, n1, pow2_floor((sm / n2).min(n1).min(tile_cols(n2)))),
            // (at least ZLUDA_FFT_COL_WG (32) workgroups, 1 = off: the 33 columns of a 1024 x 64 R2C 29.9 -> 24.3 us at one per tile, C2C 2048 x 16 30.8 -> 25.2)
            -5 => ("_c", n, ns, n * ns, 1, ns, 1, ns,
                   pow2_floor((sm / n).min(ns).min(tile_cols(n)).min((total / n / env_i64("ZLUDA_FFT_COL_WG", 32).max(1)).max(1)))),
            _ => ("_t", n1, n2, n, n1, 1, 1, n2, pow2_floor((sm / n1).min(n2).min(tile_cols(n1)))),
        };
        let tw2 = if tw2 == 0 { tw } else { tw2 };
        let lg = len.trailing_zeros() as i64;
        // c len / 4 radix-4 butterflies: two per thread above 512 (occupancy at the kernel's registers)
        let bfl = c * len / 4;
        // (a single transform with fewer registers: up to 1024 threads)
        let (block, kk) = if c == 1 && var.is_empty() && bfl > 512 {
            (bfl as u32, "_1")
        } else if bfl > 512 {
            ((bfl / 2) as u32, "_k2")
        } else {
            (bfl as u32, "")
        };
        // a stride not a power of two: general (b / S, b % S) and a partial last tile
        let g = if r == -5 && ns & (ns - 1) != 0 { "g" } else { "" };
        let grid = ((total / len + c - 1) / c).clamp(1, 1 << 16) as u32;
        let mut args = vec![
            i32v(total), i32v(len), i32v(lg / 2), i32v(lg % 2), Arg::Addr(cur), Arg::Addr(dst), Arg::Addr(tw),
            Arg::Value(sgn.clone()), i32v(sv), i32v(d), i32v(t1), i32v(e1), i32v(t2), i32v(e2), Arg::Addr(tw2),
            i32v(c), i32v(lg), i32v(c.trailing_zeros() as i64), i32v(sv.trailing_zeros() as i64),
        ];
        args.extend(extra.iter().map(|a| match a {
            Arg::Bytes(b) => Arg::Bytes(b),
            Arg::Addr(x) => Arg::Addr(*x),
            Arg::Value(v) => Arg::Value(v.clone()),
        }));
        launch_block(&format!("{pre}fft_small{}{g}{kk}{}", fv.unwrap_or(var), med_suffix(c * len)), grid, block, &args)?;
        return Ok(());
    }
    // radix 2, 3, 4, 5, 7, 8 or 16: one thread per butterfly ({pre}fft_bfly{r}); others one thread per output
    let (name, threads) = match r {
        2 | 3 | 4 | 5 | 7 | 8 | 16 => (format!("{pre}fft_bfly{r}"), total / r),
        // a first pass of odd radix (a prime length's DFT): outputs t and r - t from one thread ({pre}fft_dftp)
        _ if ns == 1 && r % 2 == 1 && std::env::var_os("ZLUDA_FFT_NO_DFTP").is_none() => {
            (format!("{pre}fft_dftp"), total / r * ((r + 1) / 2))
        }
        _ => (format!("{pre}fft_stage"), total),
    };
    launch(&name, threads as u64, &[
        i32v(total), i32v(n), i32v(r), i32v(ns), i32v(s), Arg::Addr(cur), Arg::Addr(dst), Arg::Addr(tw),
        Arg::Value(sgn.clone()),
    ])?;
    Ok(())
}

fn with_plan<T>(plan: cufftHandle, f: impl FnOnce(&mut Plan) -> T) -> Result<T, cufftResult> {
    let mut g = plans().lock().unwrap();
    let p = g.get_mut(&plan).ok_or(CUFFT_INVALID_PLAN)?;
    Ok(f(p))
}

/// Makes cufftCreate's empty plan of a handle: a handle is made once (cuFFT answers CUFFT_INVALID_PLAN to a second
/// make). The stream and the auto-allocation choice set before the make are kept.
unsafe fn install(handle: cufftHandle, p: Plan, work: *mut usize) -> R {
    if !crate::backend::use_agx() {
        return Err(fail("cuFFT needs ZLUDA_METAL_BACKEND=agx", CUFFT_NOT_SUPPORTED));
    }
    library()?;
    let mut g = plans().lock().unwrap();
    let slot = g.get_mut(&handle).ok_or(CUFFT_INVALID_PLAN)?;
    if slot.kind != 0 {
        return Err(fail("cufftMakePlan*: the handle already has a plan", CUFFT_INVALID_PLAN));
    }
    if !work.is_null() {
        *work = p.work_size() as usize;
    }
    let (stream, auto_alloc) = (slot.stream, slot.auto_alloc);
    **slot = p;
    slot.stream = stream;
    slot.auto_alloc = auto_alloc;
    Ok(())
}

fn empty_plan() -> Plan {
    Plan {
        kind: 0,
        dims: [1; 3],
        batch: 0,
        inl: None,
        outl: None,
        axes: Vec::new(),
        rhalf: None,
        stream: std::ptr::null_mut(),
        work: 0,
        auto_alloc: true,
        half: 0,
    }
}

unsafe fn create() -> Result<cufftHandle, cufftResult> {
    let h = next_handle();
    plans().lock().unwrap().insert(h, Box::new(empty_plan()));
    Ok(h)
}

unsafe fn plan_nd(handle: cufftHandle, dims: &[c_int], kind: c_int, batch: c_int, work: *mut usize) -> R {
    let p = make_plan(kind, dims.len() as c_int, dims.as_ptr(), std::ptr::null(), 1, 0, std::ptr::null(), 1, 0,
                      batch as i64, (std::ptr::null(), std::ptr::null()))?;
    install(handle, p, work)
}

unsafe fn plan_many(handle: cufftHandle, rank: c_int, n: *const c_int, inembed: (*const c_longlong, *const c_int),
                    istride: i64, idist: i64, onembed: (*const c_longlong, *const c_int), ostride: i64, odist: i64,
                    kind: c_int, batch: i64, work: *mut usize) -> R {
    let p = make_plan(kind, rank, n, inembed.0, istride, idist, onembed.0, ostride, odist, batch,
                      (inembed.1, onembed.1))?;
    install(handle, p, work)
}

/// The work size of a plan without making it (the buffers execution allocates)
fn estimate(dims: &[i64], kind: c_int, batch: i64) -> usize {
    let e = if is_double(kind) { 8 } else { 4 };
    (2 * dims.iter().product::<i64>() * batch.max(1) * 2 * e) as usize
}

// ================================================================================================= entry points

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> cufftResult {
            // the work already queued on the context's streams comes first (stream order); refused during a capture
            if !crate::cuda::library_sync(stringify!($name)) {
                return CUFFT_NOT_SUPPORTED;
            }
            status((|| -> R { $body })())
        }
    )*};
}

entry! {
    fn cufftCreate(plan: *mut cufftHandle) {
        if plan.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        *plan = create()?;
        Ok(())
    }
    fn cufftDestroy(plan: cufftHandle) {
        plans().lock().unwrap().remove(&plan).map(|_| ()).ok_or(CUFFT_INVALID_PLAN)
    }
    fn cufftPlan1d(plan: *mut cufftHandle, nx: c_int, kind: c_int, batch: c_int) {
        if plan.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        let h = create()?;
        match plan_nd(h, &[nx], kind, batch, std::ptr::null_mut()) {
            Ok(()) => {
                *plan = h;
                Ok(())
            }
            Err(e) => {
                plans().lock().unwrap().remove(&h);
                Err(e)
            }
        }
    }
    fn cufftPlan2d(plan: *mut cufftHandle, nx: c_int, ny: c_int, kind: c_int) {
        if plan.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        let h = create()?;
        match plan_nd(h, &[nx, ny], kind, 1, std::ptr::null_mut()) {
            Ok(()) => {
                *plan = h;
                Ok(())
            }
            Err(e) => {
                plans().lock().unwrap().remove(&h);
                Err(e)
            }
        }
    }
    fn cufftPlan3d(plan: *mut cufftHandle, nx: c_int, ny: c_int, nz: c_int, kind: c_int) {
        if plan.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        let h = create()?;
        match plan_nd(h, &[nx, ny, nz], kind, 1, std::ptr::null_mut()) {
            Ok(()) => {
                *plan = h;
                Ok(())
            }
            Err(e) => {
                plans().lock().unwrap().remove(&h);
                Err(e)
            }
        }
    }
    fn cufftPlanMany(plan: *mut cufftHandle, rank: c_int, n: *mut c_int, inembed: *mut c_int, istride: c_int,
                     idist: c_int, onembed: *mut c_int, ostride: c_int, odist: c_int, kind: c_int, batch: c_int) {
        if plan.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        let h = create()?;
        match plan_many(h, rank, n, (std::ptr::null(), inembed), istride as i64, idist as i64,
                        (std::ptr::null(), onembed), ostride as i64, odist as i64, kind, batch as i64,
                        std::ptr::null_mut()) {
            Ok(()) => {
                *plan = h;
                Ok(())
            }
            Err(e) => {
                plans().lock().unwrap().remove(&h);
                Err(e)
            }
        }
    }
    fn cufftMakePlan1d(plan: cufftHandle, nx: c_int, kind: c_int, batch: c_int, work: *mut usize) {
        plan_nd(plan, &[nx], kind, batch, work)
    }
    fn cufftMakePlan2d(plan: cufftHandle, nx: c_int, ny: c_int, kind: c_int, work: *mut usize) {
        plan_nd(plan, &[nx, ny], kind, 1, work)
    }
    fn cufftMakePlan3d(plan: cufftHandle, nx: c_int, ny: c_int, nz: c_int, kind: c_int, work: *mut usize) {
        plan_nd(plan, &[nx, ny, nz], kind, 1, work)
    }
    fn cufftMakePlanMany(plan: cufftHandle, rank: c_int, n: *mut c_int, inembed: *mut c_int, istride: c_int,
                         idist: c_int, onembed: *mut c_int, ostride: c_int, odist: c_int, kind: c_int, batch: c_int,
                         work: *mut usize) {
        plan_many(plan, rank, n, (std::ptr::null(), inembed), istride as i64, idist as i64,
                  (std::ptr::null(), onembed), ostride as i64, odist as i64, kind, batch as i64, work)
    }
    fn cufftMakePlanMany64(plan: cufftHandle, rank: c_int, n: *mut c_longlong, inembed: *mut c_longlong,
                           istride: c_longlong, idist: c_longlong, onembed: *mut c_longlong, ostride: c_longlong,
                           odist: c_longlong, kind: c_int, batch: c_longlong, work: *mut usize) {
        if n.is_null() || !(1..=3).contains(&rank) {
            return Err(CUFFT_INVALID_VALUE);
        }
        let mut n32 = [0 as c_int; 3];
        for k in 0..rank as usize {
            let v = *n.add(k);
            if v < 1 || v > i32::MAX as i64 {
                return Err(CUFFT_INVALID_SIZE);
            }
            n32[k] = v as c_int;
        }
        plan_many(plan, rank, n32.as_ptr(), (inembed, std::ptr::null()), istride, idist, (onembed, std::ptr::null()),
                  ostride, odist, kind, batch, work)
    }
    fn cufftEstimate1d(nx: c_int, kind: c_int, batch: c_int, work: *mut usize) {
        if work.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        estimate_args(&[nx as i64], kind, batch as i64)?;
        *work = estimate(&[nx as i64], kind, batch as i64);
        Ok(())
    }
    fn cufftEstimate2d(nx: c_int, ny: c_int, kind: c_int, work: *mut usize) {
        if work.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        estimate_args(&[nx as i64, ny as i64], kind, 1)?;
        *work = estimate(&[nx as i64, ny as i64], kind, 1);
        Ok(())
    }
    fn cufftEstimate3d(nx: c_int, ny: c_int, nz: c_int, kind: c_int, work: *mut usize) {
        if work.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        estimate_args(&[nx as i64, ny as i64, nz as i64], kind, 1)?;
        *work = estimate(&[nx as i64, ny as i64, nz as i64], kind, 1);
        Ok(())
    }
    fn cufftEstimateMany(rank: c_int, n: *mut c_int, _inembed: *mut c_int, _istride: c_int, _idist: c_int,
                         _onembed: *mut c_int, _ostride: c_int, _odist: c_int, kind: c_int, batch: c_int,
                         work: *mut usize) {
        if work.is_null() || n.is_null() || !(1..=3).contains(&rank) {
            return Err(CUFFT_INVALID_VALUE);
        }
        let dims: Vec<i64> = (0..rank as usize).map(|k| *n.add(k) as i64).collect();
        estimate_args(&dims, kind, batch as i64)?;
        *work = estimate(&dims, kind, batch as i64);
        Ok(())
    }
    fn cufftGetSize1d(plan: cufftHandle, nx: c_int, kind: c_int, batch: c_int, work: *mut usize) {
        with_plan(plan, |_| ())?;
        ok(cufftEstimate1d(nx, kind, batch, work))
    }
    fn cufftGetSize2d(plan: cufftHandle, nx: c_int, ny: c_int, kind: c_int, work: *mut usize) {
        with_plan(plan, |_| ())?;
        ok(cufftEstimate2d(nx, ny, kind, work))
    }
    fn cufftGetSize3d(plan: cufftHandle, nx: c_int, ny: c_int, nz: c_int, kind: c_int, work: *mut usize) {
        with_plan(plan, |_| ())?;
        ok(cufftEstimate3d(nx, ny, nz, kind, work))
    }
    fn cufftGetSizeMany(plan: cufftHandle, rank: c_int, n: *mut c_int, inembed: *mut c_int, istride: c_int,
                        idist: c_int, onembed: *mut c_int, ostride: c_int, odist: c_int, kind: c_int, batch: c_int,
                        work: *mut usize) {
        with_plan(plan, |_| ())?;
        match cufftEstimateMany(rank, n, inembed, istride, idist, onembed, ostride, odist, kind, batch, work) {
            0 => Ok(()),
            e => Err(e),
        }
    }
    fn cufftGetSizeMany64(plan: cufftHandle, rank: c_int, n: *mut c_longlong, inembed: *mut c_longlong,
                          istride: c_longlong, idist: c_longlong, onembed: *mut c_longlong, ostride: c_longlong,
                          odist: c_longlong, kind: c_int, batch: c_longlong, work: *mut usize) {
        // the 32-bit form's estimate (sizes, strides and distances beyond 2^31 are not supported)
        with_plan(plan, |_| ())?;
        if n.is_null() || !(1..=3).contains(&rank) {
            return Err(CUFFT_INVALID_VALUE);
        }
        let i32of = |v: i64| if (0..=i32::MAX as i64).contains(&v) { Ok(v as c_int) } else { Err(CUFFT_INVALID_SIZE) };
        let mut dims = [[0 as c_int; 3]; 3];
        for k in 0..rank as usize {
            dims[0][k] = i32of(*n.add(k))?;
            if !inembed.is_null() {
                dims[1][k] = i32of(*inembed.add(k))?;
            }
            if !onembed.is_null() {
                dims[2][k] = i32of(*onembed.add(k))?;
            }
        }
        let emb = |p: *mut c_longlong, i: usize, d: &mut [[c_int; 3]; 3]| if p.is_null() { std::ptr::null_mut() } else { d[i].as_mut_ptr() };
        let (ie, oe) = (emb(inembed, 1, &mut dims), emb(onembed, 2, &mut dims));
        match cufftEstimateMany(rank, dims[0].as_mut_ptr(), ie, i32of(istride)?, i32of(idist)?, oe, i32of(ostride)?,
                                i32of(odist)?, kind, i32of(batch)?, work) {
            0 => Ok(()),
            e => Err(e),
        }
    }
    fn cufftGetSize(plan: cufftHandle, work: *mut usize) {
        if work.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        *work = with_plan(plan, |p| p.work_size())? as usize;
        Ok(())
    }
    fn cufftSetWorkArea(plan: cufftHandle, area: *mut c_void) {
        // execution allocates its own buffers: the area is recorded only
        with_plan(plan, |p| p.work = area as u64)
    }
    fn cufftSetAutoAllocation(plan: cufftHandle, auto: c_int) {
        with_plan(plan, |p| p.auto_alloc = auto != 0)
    }
    fn cufftSetStream(plan: cufftHandle, stream: *mut c_void) {
        with_plan(plan, |p| p.stream = stream)
    }
    fn cufftGetVersion(version: *mut c_int) {
        if version.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        *version = 11200;
        Ok(())
    }
    fn cufftGetProperty(kind: c_int, value: *mut c_int) {
        if value.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        // MAJOR_VERSION, MINOR_VERSION, PATCH_LEVEL
        *value = match kind {
            0 => 11,
            1 => 2,
            2 => 0,
            _ => return Err(CUFFT_INVALID_VALUE),
        };
        Ok(())
    }
    fn cufftExecC2C(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void, direction: c_int) {
        exec(plan, idata as u64, odata as u64, direction, &[CUFFT_C2C])
    }
    fn cufftExecZ2Z(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void, direction: c_int) {
        exec(plan, idata as u64, odata as u64, direction, &[CUFFT_Z2Z])
    }
    fn cufftExecR2C(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void) {
        exec(plan, idata as u64, odata as u64, CUFFT_FORWARD, &[CUFFT_R2C])
    }
    fn cufftExecD2Z(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void) {
        exec(plan, idata as u64, odata as u64, CUFFT_FORWARD, &[CUFFT_D2Z])
    }
    fn cufftExecC2R(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void) {
        exec(plan, idata as u64, odata as u64, CUFFT_INVERSE, &[CUFFT_C2R])
    }
    fn cufftExecZ2D(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void) {
        exec(plan, idata as u64, odata as u64, CUFFT_INVERSE, &[CUFFT_Z2D])
    }
}

// ================================================================================================= the Xt API (one GPU)

const HALF_F16: u8 = 1;
const HALF_BF16: u8 = 2;

/// The transform of cufftXt's (input, output, execution) cudaDataType_t and its half-precision kind: f32 / f64 real
/// and complex, and f16 / bf16 data (transformed in f32, converted on the way in and out)
fn xt_kind(it: c_int, ot: c_int, et: c_int) -> Result<(c_int, u8), cufftResult> {
    const R32: c_int = 0;
    const R64: c_int = 1;
    const R16: c_int = 2;
    const C32: c_int = 4;
    const C64: c_int = 5;
    const C16: c_int = 6;
    const BF16: c_int = 14;
    const CBF16: c_int = 15;
    Ok(match (it, ot, et) {
        (R32, C32, C32) => (CUFFT_R2C, 0),
        (C32, C32, C32) => (CUFFT_C2C, 0),
        (C32, R32, C32) => (CUFFT_C2R, 0),
        (R64, C64, C64) => (CUFFT_D2Z, 0),
        (C64, C64, C64) => (CUFFT_Z2Z, 0),
        (C64, R64, C64) => (CUFFT_Z2D, 0),
        (R16, C16, C16) => (CUFFT_R2C, HALF_F16),
        (C16, C16, C16) => (CUFFT_C2C, HALF_F16),
        (C16, R16, C16) => (CUFFT_C2R, HALF_F16),
        (BF16, CBF16, CBF16) => (CUFFT_R2C, HALF_BF16),
        (CBF16, CBF16, CBF16) => (CUFFT_C2C, HALF_BF16),
        (CBF16, BF16, CBF16) => (CUFFT_C2R, HALF_BF16),
        _ => return Err(CUFFT_INVALID_TYPE),
    })
}

/// The scalars (2 per complex element) from a layout's first element to its last: `last` elements on the innermost
/// axis
fn span(l: &Layout, dims: [i64; 3], last: i64, batch: i64, complex: bool) -> i64 {
    let top = (batch - 1) * l.dist + (((dims[0] - 1) * l.e1 + (dims[1] - 1)) * l.e2 + (last - 1)) * l.stride + 1;
    top * if complex { 2 } else { 1 }
}

/// f16 / bf16 <-> f32 of `count` scalars
unsafe fn convert(half: u8, to_f32: bool, count: i64, src: u64, dst: u64) -> R {
    let h = if half == HALF_F16 { "f16" } else { "bf16" };
    let name = if to_f32 { format!("cvt_{h}_f32") } else { format!("cvt_f32_{h}") };
    let c = i32::try_from(count).map_err(|_| CUFFT_INVALID_SIZE)?;
    crate::blas::cvt_launch(&name, c, 1, src, c, 0, dst, c, 0, 1).map_err(|_| CUFFT_EXEC_FAILED)
}

/// A half-precision plan's execution: the input's span converted to f32, the f32 transform (in place if the data
/// is), the output's span converted back. The output span is first filled from the output (exact), so elements
/// between the transform's are kept.
unsafe fn exec_half(plan: cufftHandle, idata: u64, odata: u64, dir: c_int) -> R {
    let (kind, half, dims, batch, inl, outl) = with_plan(plan, |p| {
        (p.kind, p.half, p.dims, p.batch, p.inl.map(|l| (l.stride, l.dist, l.e1, l.e2)),
         p.outl.map(|l| (l.stride, l.dist, l.e1, l.e2)))
    })?;
    let lay = |l: (i64, i64, i64, i64)| Layout { stride: l.0, dist: l.1, e1: l.2, e2: l.3 };
    let in_place = idata == odata;
    let (in_mode, out_mode) = match kind {
        CUFFT_R2C => (1, 2),
        CUFFT_C2R => (2, 1),
        _ => (0, 0),
    };
    let il = inl.map(lay).unwrap_or_else(|| default_layout(dims, in_mode == 2, in_mode == 1 && in_place));
    let ol = outl.map(lay).unwrap_or_else(|| default_layout(dims, out_mode == 2, out_mode == 1 && in_place));
    let last = |mode: i32| if mode == 2 { dims[2] / 2 + 1 } else { dims[2] };
    let ispan = span(&il, dims, last(in_mode), batch, in_mode != 1);
    let ospan = span(&ol, dims, last(out_mode), batch, out_mode != 1);
    let ti = Tmp::new(ispan.max(ospan) as u64 * 4)?;
    let to = if in_place { None } else { Some(Tmp::new(ospan as u64 * 4)?) };
    let tout = to.as_ref().map_or(ti.0, |t| t.0);
    if !in_place {
        convert(half, true, ospan, odata, tout)?;
    }
    convert(half, true, ispan, idata, ti.0)?;
    exec_f(plan, ti.0, tout, dir, &[kind])?;
    convert(half, false, ospan, tout, odata)
}

entry! {
    fn cufftXtMakePlanMany(plan: cufftHandle, rank: c_int, n: *mut c_longlong, inembed: *mut c_longlong,
                           istride: c_longlong, idist: c_longlong, itype: c_int, onembed: *mut c_longlong,
                           ostride: c_longlong, odist: c_longlong, otype: c_int, batch: c_longlong, work: *mut usize,
                           etype: c_int) {
        let (kind, half) = xt_kind(itype, otype, etype)?;
        match cufftMakePlanMany64(plan, rank, n, inembed, istride, idist, onembed, ostride, odist, kind, batch, work) {
            CUFFT_SUCCESS => with_plan(plan, |p| p.half = half),
            e => Err(e),
        }
    }
    fn cufftXtGetSizeMany(plan: cufftHandle, rank: c_int, n: *mut c_longlong, inembed: *mut c_longlong,
                          istride: c_longlong, idist: c_longlong, itype: c_int, onembed: *mut c_longlong,
                          ostride: c_longlong, odist: c_longlong, otype: c_int, batch: c_longlong, work: *mut usize,
                          etype: c_int) {
        let (kind, _) = xt_kind(itype, otype, etype)?;
        match cufftGetSizeMany64(plan, rank, n, inembed, istride, idist, onembed, ostride, odist, kind, batch, work) {
            CUFFT_SUCCESS => Ok(()),
            e => Err(e),
        }
    }
    fn cufftXtExec(plan: cufftHandle, input: *mut c_void, output: *mut c_void, direction: c_int) {
        // the plan's own transform; a real-to-complex one's direction is implied
        let (kind, half) = with_plan(plan, |p| (p.kind, p.half))?;
        let dir = match kind {
            CUFFT_R2C | CUFFT_D2Z => CUFFT_FORWARD,
            CUFFT_C2R | CUFFT_Z2D => CUFFT_INVERSE,
            _ => direction,
        };
        if input.is_null() || output.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        if half != 0 {
            return exec_half(plan, input as u64, output as u64, dir);
        }
        exec_f(plan, input as u64, output as u64, dir, &[kind])
    }
}

mod xt;

#[cfg(test)]
mod tests {
    use super::radices;

    #[test]
    fn factors() {
        assert_eq!(radices(1024), vec![16, 16, 4]);
        assert_eq!(radices(2048), vec![16, 16, 8]);
        assert_eq!(radices(360), vec![8, 3, 3, 5]);
        assert_eq!(radices(1009), vec![1009]);
        assert_eq!(radices(1), Vec::<i64>::new());
    }
}
