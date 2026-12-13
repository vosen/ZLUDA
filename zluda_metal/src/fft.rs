//! cuFFT on the AGX backend (ZLUDA_METAL_BACKEND=agx): the cufft* entry points of libcufft, exported from this
//! library (a `libcufft.so.11` link to libzluda_metal.so serves applications linked with cuFFT). Written from the
//! documented cuFFT API (every declaration here is our own).
//!
//! The device code is MLIR (fft/gen_kernels.py, compiled like cuBLAS's, src/mlirlib.rs). A transform runs as:
//! gather (the user's layout: strides, distances, embeddings; real, complex or Hermitian half-spectrum data) into a
//! contiguous complex work buffer, a sequence of Stockham autosort passes (radices 16, 8, 4, 2, 3, 5, 7, 11, 13;
//! the largest power of two by max_radix) along each dimension, ping-ponging between two work buffers, and scatter
//! into the user's output; lengths beyond threadgroup memory in plans of few elements run as four steps (Four: two
//! sets of shorter transforms in threadgroup memory around a twiddle and transpose). Lengths with a
//! larger prime factor use Bluestein's algorithm (a chirp convolution by power-of-two FFTs). Real transforms of an
//! even last length n are complex transforms of length n / 2 of the reals in pairs, split into the n / 2 + 1
//! outputs (C2R: merged from them) by one kernel (exec_half); odd lengths are complex transforms of the real data
//! (R2C keeps the first n/2 + 1 outputs of the last dimension; C2R rebuilds the full Hermitian spectrum first). Twiddle factors and Bluestein's tables are computed on the host in double
//! precision when the plan is made. Transforms are not normalized (as cuFFT). Execution is synchronous; the stream
//! of a plan is recorded only.
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::agx::Arg;
use crate::mlirlib::{f32a, f64a, grid1, i32a, ptr, trace, DevLib, Fault, Tmp};
use std::collections::HashMap;
use std::os::raw::{c_int, c_longlong, c_void};
use std::sync::{Arc, Mutex, OnceLock};

pub type cufftResult = c_int;
pub type cufftHandle = c_int;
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
const CUFFT_R2C: c_int = 0x2a;
const CUFFT_C2R: c_int = 0x2c;
const CUFFT_C2C: c_int = 0x29;
const CUFFT_D2Z: c_int = 0x6a;
const CUFFT_Z2D: c_int = 0x6c;
const CUFFT_Z2Z: c_int = 0x69;
const CUFFT_FORWARD: c_int = -1;
const CUFFT_INVERSE: c_int = 1;

static LIB: DevLib = DevLib::new("cuFFT", include_bytes!(concat!(env!("OUT_DIR"), "/zluda_fft.agx.o")));

type R<T = ()> = Result<T, cufftResult>;

fn fail(msg: impl std::fmt::Display, st: cufftResult) -> cufftResult {
    trace("fft", &msg);
    if st == CUFFT_EXEC_FAILED {
        eprintln!("[zluda fft] {msg}");
    }
    st
}

fn launch(name: &str, total: u64, args: &[Arg]) -> R {
    match LIB.launch(name, [grid1(total, 256), 1, 1], [256, 1, 1], args) {
        Ok(()) => Ok(()),
        Err(Fault::Sticky) => Err(CUFFT_EXEC_FAILED),
        Err(Fault::Launch(e)) => Err(fail(e, CUFFT_EXEC_FAILED)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    C2C,
    R2C,
    C2R,
}

/// One transform axis: a chain of Stockham passes, or Bluestein's algorithm over a power-of-two chain
struct Chain {
    n: u32,
    radices: Vec<u32>,
    /// w_n^m, m < n (complex, the plan's precision)
    tw: Tmp,
    /// for the in-place one-launch kernel (lengths only it takes): where its passes leave frequency k (i32)
    rev: Option<Tmp>,
}

struct Bluestein {
    n: u32,
    m: u32,
    chain: Chain,
    /// exp(-pi i k^2 / n), k < n
    chirp: Tmp,
    /// DFT_m of the conjugate chirp, wrapped
    bft: Tmp,
}

/// A four-step transform of length n = n1 n2 (lengths beyond one workgroup's threadgroup memory): the n1-point
/// transforms along j1 of element j1 n2 + j2 (inner n2, `a`), the twiddles w_n^(k1 j2) with a transpose
/// ({p}fft_twt), then the n2-point transforms along j2 (inner n1, `b`), which leave frequency k1 + n1 k2 in place:
/// three launches in threadgroup memory instead of a pass per radix over the whole GPU
struct Four {
    n1: u32,
    n2: u32,
    a: Chain,
    b: Chain,
    /// w_n^m, m < n
    tw: Tmp,
}

#[derive(Clone, Copy)]
enum Stage {
    /// a Stockham pass of radix r of axis `axis` (ns: the product of the radices before it)
    Pass { axis: usize, r: u32, ns: u32, inner: u32, ntr: u32 },
    /// Bluestein's convolution along axis `axis`
    Blu { axis: usize, inner: u32, ntr: u32 },
    /// every pass of axis `axis` in one launch, in threadgroup memory ({p}fft_smem); part: the chain (0), or a
    /// four-step axis's first (1) or second (2)
    Smem { axis: usize, part: u8, inner: u32, ntr: u32 },
    /// a four-step axis's twiddles and transpose over `total` elements
    Twt { axis: usize, inner: u32, total: u64 },
}

enum Axis {
    Chain(Chain),
    Bluestein(Bluestein),
    Four(Four),
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Layout {
    stride: i64,
    dist: i64,
    e1: i64,
    e2: i64,
}

struct Plan {
    kind: Kind,
    double: bool,
    /// logical dimensions, padded in front to three (n0, n1, n2)
    dims: [u32; 3],
    batch: u32,
    /// the advanced layout, if given (cufftPlanMany with embeddings)
    advanced: Option<(Layout, Layout)>,
    axes: Vec<(usize, Axis)>,
    work: [Tmp; 2],
    /// Bluestein's scratch, 2 x the largest transforms x m
    scratch: Option<[Tmp; 2]>,
    /// real transforms of an even last length n2: the last axis is a complex transform of length n2 / 2 of the
    /// reals taken in pairs; this is w^k = exp(-2 pi i k / n2), k <= n2 / 2, for splitting its result
    half: Option<Tmp>,
    stream: *mut c_void,
}
unsafe impl Send for Plan {}
unsafe impl Sync for Plan {}

struct Slot {
    plan: Option<Arc<Mutex<Plan>>>,
    auto_alloc: bool,
    stream: *mut c_void,
}
unsafe impl Send for Slot {}

fn plans() -> &'static Mutex<HashMap<cufftHandle, Slot>> {
    static P: OnceLock<Mutex<HashMap<cufftHandle, Slot>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_handle() -> cufftHandle {
    static N: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

// ------------------------------------------------------------------------------------------- host-side tables

/// exp(-2 pi i e / n), exact at multiples of a quarter turn
fn root(e: u64, n: u64) -> (f64, f64) {
    let e = e % n;
    if (4 * e) % n == 0 {
        return [(1.0, 0.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 1.0)][(4 * e / n) as usize];
    }
    // the angle reduced to (-pi, pi]
    let (e, sign) = if 2 * e > n { (n - e, -1.0) } else { (e, 1.0) };
    let a = -2.0 * std::f64::consts::PI * e as f64 / n as f64;
    (a.cos(), sign * a.sin())
}

fn to_device(v: &[(f64, f64)], double: bool) -> Result<Tmp, String> {
    if double {
        let f: Vec<f64> = v.iter().flat_map(|&(a, b)| [a, b]).collect();
        Tmp::with(&f)
    } else {
        let f: Vec<f32> = v.iter().flat_map(|&(a, b)| [a as f32, b as f32]).collect();
        Tmp::with(&f)
    }
}

/// The radices of n's Stockham passes, or None if n has a prime factor above 13
fn factor(n: u32) -> Option<Vec<u32>> {
    factor_max(n, 16)
}

/// factor with power-of-two radices up to `lim`
fn factor_max(mut n: u32, lim: u32) -> Option<Vec<u32>> {
    let mut r = vec![];
    for p in [16, 8, 4, 2, 3, 5, 7, 11, 13] {
        if p > lim && p.is_power_of_two() {
            continue;
        }
        while n % p == 0 {
            r.push(p);
            n /= p;
        }
    }
    (n == 1).then_some(r)
}

/// The largest power-of-two radix for a length (simulated M2 Max): f64 (emulated) butterflies beyond radix 2 cost
/// more than the passes they save (z2z 4096: 1170 us with radix 16, 190 us with 4, 134 us with 2); in threadgroup
/// memory, f32 radix 8 (more threads per transform: c2c 256 16.0 -> 11.9 us, 256 x 128 25.9 -> 19.0 us); f32 passes
/// over the whole GPU radix 16 (c2c 4096: 32.5 us, 36.3 us with radix 8). ZLUDA_FFT_MAX_RADIX overrides.
fn max_radix(n: u32, double: bool) -> u32 {
    if let Some(v) = std::env::var("ZLUDA_FFT_MAX_RADIX").ok().and_then(|v| v.parse().ok()) {
        return v;
    }
    match (double, n <= SMEM_MAX[0]) {
        (true, _) => 2,
        (false, true) => 8,
        (false, false) => 16,
    }
}

fn chain(n: u32, double: bool) -> Result<Chain, String> {
    let radices = factor_max(n, max_radix(n, double)).ok_or("length with a large prime factor")?;
    let tw: Vec<(f64, f64)> = (0..n as u64).map(|m| root(m, n as u64)).collect();
    let ip = n > SMEM_MAX[double as usize] && n <= SMEM_IP_MAX[double as usize];
    let rev = if ip { Some(Tmp::with(&digit_reversal(n, &radices))?) } else { None };
    Ok(Chain { n, radices, tw: to_device(&tw, double)?, rev })
}

/// n = n1 n2 for a four-step transform (Four), n1 <= n2 as close as they come, both within threadgroup memory: lengths
/// beyond the one-launch kernels (f32 2048, f64 2048 in place) when the plan holds at most FOUR_MAX_TOTAL elements
/// (`total`). Simulated M2 Max, four steps against the passes over the whole GPU: z2z 4096 93 / 134 us; c2c 4096
/// 25.3 / 32.5, 16384 28.1 / 42.9; but with more transforms the passes win (their threads fill the GPU): c2c 4096
/// x 16 42.6 / 31.5, x 128 210 / 90; z2z 4096 x 32 626 / 306. ZLUDA_FFT_FOUR=0 / 1 turns it off / on for every
/// length that splits.
fn four_split(n: u32, double: bool, total: u64) -> Option<(u32, u32)> {
    let max = SMEM_MAX[double as usize];
    let on = match std::env::var("ZLUDA_FFT_FOUR").ok().as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => n > [SMEM_MAX[0], SMEM_IP_MAX[1]][double as usize] && total <= FOUR_MAX_TOTAL,
    };
    if !on || n > max * max {
        return None;
    }
    let mut n1 = (n as f64).sqrt() as u32;
    while n1 >= 4 {
        let n2 = n / n1;
        // both chains in threadgroup memory (Plan::smem_ok)
        let ok = |l: u32| factor_max(l, max_radix(l, double)).is_some_and(|r| (2..=12).contains(&r.len()));
        if n % n1 == 0 && n2 <= max && ok(n1) && ok(n2) {
            return Some((n1, n2));
        }
        n1 -= 1;
    }
    None
}

/// The most elements (every transform of a plan) for which four_split chooses four steps
const FOUR_MAX_TOTAL: u64 = 16384;

/// The longest transform in threadgroup memory (32 KB): f32, f64; {p}fft_smem (two buffers)
const SMEM_MAX: [u32; 2] = [2048, 1024];
/// {p}fft_smem_ip (one buffer, in place): f64 only (for f32 the passes over the whole GPU are faster)
const SMEM_IP_MAX: [u32; 2] = [0, 2048];

/// {p}fft_smem_ip's in-place decimation in frequency leaves frequency k = o_1 + R_1 (o_2 + R_2 (...)) at
/// o_1 n / R_1 + o_2 n / (R_1 R_2) + ...
fn digit_reversal(n: u32, radices: &[u32]) -> Vec<i32> {
    (0..n)
        .map(|k| {
            let (mut pos, mut rem, mut l) = (0, k, n);
            for &r in radices {
                l /= r;
                pos += (rem % r) * l;
                rem /= r;
            }
            pos as i32
        })
        .collect()
}

/// An in-place radix-2 FFT on the host (Bluestein's kernel at plan time), forward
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
        for s in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let w = root(k as u64, len as u64);
                let (ur, ui) = a[s + k];
                let (vr0, vi0) = a[s + k + len / 2];
                let (vr, vi) = (vr0 * w.0 - vi0 * w.1, vr0 * w.1 + vi0 * w.0);
                a[s + k] = (ur + vr, ui + vi);
                a[s + k + len / 2] = (ur - vr, ui - vi);
            }
        }
        len <<= 1;
    }
}

/// The transform of length n of a plan of `total` elements
fn axis(n: u32, double: bool, total: u64) -> Result<Axis, String> {
    if factor(n).is_some() {
        if let Some((n1, n2)) = four_split(n, double, total) {
            let tw: Vec<(f64, f64)> = (0..n as u64).map(|m| root(m, n as u64)).collect();
            let (a, b) = (chain(n1, double)?, chain(n2, double)?);
            return Ok(Axis::Four(Four { n1, n2, a, b, tw: to_device(&tw, double)? }));
        }
        return chain(n, double).map(Axis::Chain);
    }
    let m = (2 * n as u64 - 1).next_power_of_two() as u32;
    // chirp c_k = exp(-pi i k^2 / n) = w_{2n}^(k^2 mod 2n)
    let c: Vec<(f64, f64)> = (0..n as u64).map(|k| root((k * k) % (2 * n as u64), 2 * n as u64)).collect();
    let mut b = vec![(0.0, 0.0); m as usize];
    for k in 0..n as usize {
        let v = (c[k].0, -c[k].1);
        b[k] = v;
        if k > 0 {
            b[m as usize - k] = v;
        }
    }
    host_fft(&mut b);
    Ok(Axis::Bluestein(Bluestein {
        n,
        m,
        chain: chain(m, double)?,
        chirp: to_device(&c, double)?,
        bft: to_device(&b, double)?,
    }))
}

// ---------------------------------------------------------------------------------------------- plan creation

fn kind_of(t: c_int) -> R<(Kind, bool)> {
    Ok(match t {
        CUFFT_C2C => (Kind::C2C, false),
        CUFFT_R2C => (Kind::R2C, false),
        CUFFT_C2R => (Kind::C2R, false),
        CUFFT_Z2Z => (Kind::C2C, true),
        CUFFT_D2Z => (Kind::R2C, true),
        CUFFT_Z2D => (Kind::C2R, true),
        _ => return Err(CUFFT_INVALID_TYPE),
    })
}

/// Work bytes of a plan: two complex work buffers of the whole batch (and Bluestein's scratch)
fn work_bytes(dims: [u32; 3], batch: u32, double: bool) -> u64 {
    let vol = dims.iter().map(|&d| d as u64).product::<u64>() * batch as u64;
    let cb = if double { 16 } else { 8 };
    let mut b = 2 * vol * cb;
    for &d in &dims {
        if d > 1 && factor(d).is_none() {
            let m = (2 * d as u64 - 1).next_power_of_two();
            b += 2 * vol / d as u64 * m * cb;
        }
    }
    b
}

unsafe fn make(
    rank: c_int,
    n: &[i64],
    inembed: Option<&[i64]>,
    istride: i64,
    idist: i64,
    onembed: Option<&[i64]>,
    ostride: i64,
    odist: i64,
    ty: c_int,
    batch: i64,
) -> R<Plan> {
    let (kind, double) = kind_of(ty)?;
    if !(1..=3).contains(&rank) || batch < 1 {
        return Err(CUFFT_INVALID_SIZE);
    }
    if n.iter().any(|&d| d < 1) {
        return Err(CUFFT_INVALID_SIZE);
    }
    let mut dims = [1u32; 3];
    for (i, &d) in n.iter().enumerate() {
        dims[3 - rank as usize + i] = u32::try_from(d).map_err(|_| CUFFT_INVALID_SIZE)?;
    }
    // indices are 32-bit in the kernels: the batch's interleaved elements below 2^31
    let vol = dims.iter().map(|&d| d as u64).product::<u64>();
    if vol * batch as u64 * 2 >= 1 << 31 {
        return Err(fail("transform too large", CUFFT_INVALID_SIZE));
    }
    let batch = batch as u32;
    let advanced = match (inembed, onembed) {
        (Some(ie), Some(oe)) => {
            let pad = |e: &[i64]| {
                let mut p = [1i64; 3];
                for (i, &v) in e.iter().enumerate() {
                    p[3 - rank as usize + i] = v;
                }
                p
            };
            let (ip, op) = (pad(ie), pad(oe));
            if istride < 1 || ostride < 1 || idist < 0 || odist < 0 {
                return Err(CUFFT_INVALID_VALUE);
            }
            Some((
                Layout { stride: istride, dist: idist, e1: ip[1], e2: ip[2] },
                Layout { stride: ostride, dist: odist, e1: op[1], e2: op[2] },
            ))
        }
        _ => None,
    };
    if !crate::backend::use_agx() {
        return Err(fail("cuFFT needs ZLUDA_METAL_BACKEND=agx", CUFFT_NOT_SUPPORTED));
    }
    LIB.load().map_err(|e| fail(e, CUFFT_SETUP_FAILED))?;
    let mut axes = vec![];
    let mut scratch_elems = 0u64;
    let halved = kind != Kind::C2C && dims[2] % 2 == 0 && std::env::var_os("ZLUDA_FFT_NO_HALF").is_none();
    let half = if halved {
        let tw: Vec<(f64, f64)> = (0..=dims[2] as u64 / 2).map(|k| root(k, dims[2] as u64)).collect();
        Some(to_device(&tw, double).map_err(|e| fail(e, CUFFT_ALLOC_FAILED))?)
    } else {
        None
    };
    for a in (0..3).rev() {
        let len = if a == 2 && halved { dims[2] / 2 } else { dims[a] };
        if len > 1 {
            let total = if halved { vol / 2 } else { vol } * batch as u64;
            let ax = axis(len, double, total).map_err(|e| fail(e, CUFFT_ALLOC_FAILED))?;
            if let Axis::Bluestein(b) = &ax {
                scratch_elems = scratch_elems.max(vol * batch as u64 / b.n as u64 * b.m as u64);
            }
            axes.push((a, ax));
        }
    }
    let cb = if double { 16 } else { 8 };
    if scratch_elems * 2 >= 1 << 31 {
        return Err(fail("Bluestein transform too large", CUFFT_INVALID_SIZE));
    }
    let alloc = |b: u64| Tmp::new(b).map_err(|e| fail(e, CUFFT_ALLOC_FAILED));
    let work = [alloc(vol * batch as u64 * cb)?, alloc(vol * batch as u64 * cb)?];
    let scratch = if scratch_elems > 0 { Some([alloc(scratch_elems * cb)?, alloc(scratch_elems * cb)?]) } else { None };
    Ok(Plan { kind, double, dims, batch, advanced, axes, work, scratch, half, stream: std::ptr::null_mut() })
}

// ---------------------------------------------------------------------------------------------------- execution

impl Plan {
    fn p(&self) -> &'static str {
        if self.double {
            "z"
        } else {
            "c"
        }
    }
    fn real(&self, v: f64) -> Arg<'static> {
        if self.double {
            f64a(v)
        } else {
            f32a(v as f32)
        }
    }

    /// The stages of a transform, in order: every Stockham pass of every axis (last axis first), and Bluestein's
    /// convolution as one stage for an axis whose length has a large prime factor
    fn stages(&self) -> Vec<Stage> {
        self.stages_in(self.dims, |_| true)
    }

    /// The stages of the axes `pick` accepts over data of dimensions `dims` (the plan's, or with the last one
    /// halved for real transforms)
    fn stages_in(&self, dims: [u32; 3], pick: impl Fn(usize) -> bool) -> Vec<Stage> {
        let total: u64 = dims.iter().map(|&d| d as u64).product::<u64>() * self.batch as u64;
        let mut out = vec![];
        for (ai, (a, ax)) in self.axes.iter().enumerate() {
            if !pick(*a) {
                continue;
            }
            let inner: u32 = dims[a + 1..].iter().product();
            let strided_smem = |c: &Chain| {
                let ntr = (total / c.n as u64) as u32;
                ntr <= 128 || self.group(c, inner, ntr) >= 4
            };
            match ax {
                // contiguous axes; strided ones of up to 128 transforms or of 4 or more neighbours per workgroup
                // (simulated 2D 128 x 128, the strided axis: about 20 us in passes, 18.6 us a transform per
                // workgroup, 12.5 us four)
                Axis::Chain(c) if (inner == 1 || strided_smem(c)) && self.smem_ok(c) => {
                    out.push(Stage::Smem { axis: ai, part: 0, inner, ntr: (total / c.n as u64) as u32 })
                }
                Axis::Four(f) => {
                    let (n1, n2) = (f.n1 as u64, f.n2 as u64);
                    out.push(Stage::Smem { axis: ai, part: 1, inner: inner * f.n2, ntr: (total / n1) as u32 });
                    out.push(Stage::Twt { axis: ai, inner, total });
                    out.push(Stage::Smem { axis: ai, part: 2, inner: inner * f.n1, ntr: (total / n2) as u32 });
                }
                Axis::Chain(c) => {
                    let ntr = (total / c.n as u64) as u32;
                    let mut ns = 1;
                    for &r in &c.radices {
                        out.push(Stage::Pass { axis: ai, r, ns, inner, ntr });
                        ns *= r;
                    }
                }
                Axis::Bluestein(b) => out.push(Stage::Blu { axis: ai, inner, ntr: (total / b.n as u64) as u32 }),
            }
        }
        out
    }

    /// whether a chain runs in one launch in threadgroup memory (32 KB): lengths up to 2048 (f32) / 1024 (f64), f64
    /// up to 2048 in place, at least two passes (one pass is as fast as a plain pass, which uses more threads)
    fn smem_ok(&self, c: &Chain) -> bool {
        (c.n <= SMEM_MAX[self.double as usize] || c.rev.is_some())
            && (2..=12).contains(&c.radices.len())
            && std::env::var_os("ZLUDA_FFT_NO_SMEM").is_none()
    }

    /// how many neighbouring transforms of a strided axis {p}fft_smemg takes per workgroup: a power of two dividing
    /// inner, within threadgroup memory, leaving at least 32 workgroups (simulated 2D 128 x 128, the strided axis:
    /// 18.6 us one transform per workgroup, 12.5 with 2 or 4, 14.9 with 8, 19.2 with 16); 1 for contiguous axes and
    /// in place. ZLUDA_FFT_SMEM_G caps it.
    fn group(&self, c: &Chain, inner: u32, ntr: u32) -> u32 {
        if inner <= 1 || c.rev.is_some() {
            return 1;
        }
        let cap = std::env::var("ZLUDA_FFT_SMEM_G").ok().and_then(|v| v.parse().ok()).unwrap_or(16u32);
        let mut g = 1;
        while 2 * g <= cap && 2 * g * c.n <= SMEM_MAX[self.double as usize] && inner % (2 * g) == 0
            && ntr / (2 * g) >= 32
        {
            g *= 2;
        }
        g
    }

    /// every pass of `c` over `ntr` transforms of x into y, `group` transforms per workgroup
    fn smem(&self, c: &Chain, inner: u32, ntr: u32, sgn: f64, x: u64, y: u64) -> R {
        let mut rad = [0i32; 2];
        for (q, &r) in c.radices.iter().enumerate() {
            rad[q / 6] |= (r as i32) << (5 * (q % 6));
        }
        // threads: the butterflies of the pass with the most (the smallest radix), in SIMD groups, at most 256
        let g = self.group(c, inner, ntr);
        let minr = *c.radices.iter().min().unwrap_or(&2);
        let threads = (g * c.n / minr).clamp(32, 256).div_ceil(32) * 32;
        let grid = (ntr / g).clamp(1, 65535);
        let mut args = vec![i32a(c.n as i32), i32a(inner as i32), i32a(ntr as i32)];
        if g > 1 {
            args.push(i32a(g.trailing_zeros() as i32));
        }
        args.extend([
            self.real(sgn), i32a(c.radices.len() as i32), i32a(rad[0]), i32a(rad[1]), ptr(x), ptr(y), ptr(c.tw.0),
        ]);
        let name = match &c.rev {
            Some(rev) => {
                args.push(ptr(rev.0));
                format!("{}fft_smem_ip", self.p())
            }
            None if g > 1 => format!("{}fft_smemg", self.p()),
            None => format!("{}fft_smem", self.p()),
        };
        match LIB.launch(&name, [grid, 1, 1], [threads, 1, 1], &args) {
            Ok(()) => Ok(()),
            Err(Fault::Sticky) => Err(CUFFT_EXEC_FAILED),
            Err(Fault::Launch(e)) => Err(fail(e, CUFFT_EXEC_FAILED)),
        }
    }

    fn pass(&self, c: &Chain, r: u32, ns: u32, inner: u32, ntr: u32, sgn: f64, x: u64, y: u64) -> R {
        launch(&format!("{}fft_r{r}", self.p()), ntr as u64 * (c.n / r) as u64, &[
            i32a(c.n as i32), i32a(inner as i32), i32a(ntr as i32), i32a(ns as i32), self.real(sgn), ptr(x), ptr(y),
            ptr(c.tw.0),
        ])
    }

    /// Runs one stage from `src` into `dst` (different buffers)
    fn run_stage(&self, st: &Stage, sgn: f64, src: u64, dst: u64) -> R {
        match *st {
            Stage::Pass { axis, r, ns, inner, ntr } => match &self.axes[axis].1 {
                Axis::Chain(c) => self.pass(c, r, ns, inner, ntr, sgn, src, dst),
                _ => Err(CUFFT_INTERNAL_ERROR),
            },
            Stage::Smem { axis, part, inner, ntr } => match (&self.axes[axis].1, part) {
                (Axis::Chain(c), 0) => self.smem(c, inner, ntr, sgn, src, dst),
                (Axis::Four(f), 1) => self.smem(&f.a, inner, ntr, sgn, src, dst),
                (Axis::Four(f), 2) => self.smem(&f.b, inner, ntr, sgn, src, dst),
                _ => Err(CUFFT_INTERNAL_ERROR),
            },
            Stage::Twt { axis, inner, total } => {
                let Axis::Four(f) = &self.axes[axis].1 else { return Err(CUFFT_INTERNAL_ERROR) };
                launch(&format!("{}fft_twt", self.p()), total, &[
                    i32a(f.n1 as i32), i32a(f.n2 as i32), i32a(inner as i32), i32a(total as i32), self.real(sgn),
                    ptr(src), ptr(dst), ptr(f.tw.0),
                ])
            }
            Stage::Blu { axis, inner, ntr } => {
                let Axis::Bluestein(b) = &self.axes[axis].1 else { return Err(CUFFT_INTERNAL_ERROR) };
                let s = self.scratch.as_ref().ok_or(CUFFT_INTERNAL_ERROR)?;
                let p = self.p();
                let (n, m) = (b.n as i32, b.m as i32);
                launch(&format!("{p}blu_pre"), ntr as u64 * b.m as u64, &[
                    i32a(n), i32a(m), i32a(inner as i32), i32a(ntr as i32), self.real(sgn), ptr(src), ptr(b.chirp.0),
                    ptr(s[0].0),
                ])?;
                // the power-of-two convolution: forward, pointwise product with B, forward of the conjugate
                let (mut x, mut y) = (s[0].0, s[1].0);
                for round in 0..2 {
                    if self.smem_ok(&b.chain) {
                        self.smem(&b.chain, 1, ntr, 1.0, x, y)?;
                        std::mem::swap(&mut x, &mut y);
                    } else {
                        let mut ns = 1;
                        for &r in &b.chain.radices {
                            self.pass(&b.chain, r, ns, 1, ntr, 1.0, x, y)?;
                            std::mem::swap(&mut x, &mut y);
                            ns *= r;
                        }
                    }
                    if round == 0 {
                        launch(&format!("{p}blu_mul"), ntr as u64 * b.m as u64, &[
                            i32a(m), i32a((ntr as u64 * b.m as u64) as i32), ptr(x), ptr(b.bft.0),
                        ])?;
                    }
                }
                launch(&format!("{p}blu_post"), ntr as u64 * b.n as u64, &[
                    i32a(n), i32a(m), i32a(inner as i32), i32a(ntr as i32), self.real(sgn), self.real(1.0 / m as f64),
                    ptr(x), ptr(b.chirp.0), ptr(dst),
                ])
            }
        }
    }

    /// Runs the stages from `src` to `dst` through the work buffers (a stage never writes `src`): `src` may be the
    /// user's input and `dst` the user's output, or both a work buffer; with no stage (every length 1) `src` is
    /// copied by the caller. Returns where the result is.
    fn run_stages(&self, stages: &[Stage], sgn: f64, src: u64, dst: Option<u64>) -> R<u64> {
        let w = [self.work[0].0, self.work[1].0];
        let mut cur = src;
        for (i, st) in stages.iter().enumerate() {
            let next = match dst {
                Some(d) if i + 1 == stages.len() => d,
                // the work buffer that is not the current one
                _ => {
                    if cur == w[0] {
                        w[1]
                    } else {
                        w[0]
                    }
                }
            };
            self.run_stage(st, sgn, cur, next)?;
            cur = next;
        }
        Ok(cur)
    }

    /// The default (basic) layouts of the input and the output, in elements of their types
    fn basic(&self, in_place: bool) -> (Layout, Layout) {
        let [n0, n1, n2] = self.dims.map(|d| d as i64);
        let half = n2 / 2 + 1;
        let full = Layout { stride: 1, dist: n0 * n1 * n2, e1: n1, e2: n2 };
        let hermitian = Layout { stride: 1, dist: n0 * n1 * half, e1: n1, e2: half };
        let real = if in_place { Layout { stride: 1, dist: n0 * n1 * 2 * half, e1: n1, e2: 2 * half } } else { full };
        match self.kind {
            Kind::C2C => (full, full),
            Kind::R2C => (real, hermitian),
            Kind::C2R => (hermitian, real),
        }
    }

    unsafe fn exec(&self, input: u64, output: u64, direction: c_int) -> R {
        if input == 0 || output == 0 {
            return Err(CUFFT_INVALID_VALUE);
        }
        let (il, ol) = self.advanced.unwrap_or_else(|| self.basic(input == output));
        let [n0, n1, n2] = self.dims.map(|d| d as i32);
        let p = self.p();
        let (gmode, smode) = match self.kind {
            Kind::C2C => (0, 0),
            Kind::R2C => (1, 1),
            Kind::C2R => (2, 2),
        };
        let total = self.dims.iter().map(|&d| d as u64).product::<u64>() * self.batch as u64;
        let sgn = if direction == CUFFT_INVERSE { -1.0 } else { 1.0 };
        let stages = self.stages();
        // contiguous complex data: the first stage reads the input and the last writes the output (no copies); an
        // in-place transform of one stage still goes through a work buffer
        let (full, _) = self.basic(false);
        let w = [self.work[0].0, self.work[1].0];
        let user = |a: u64| w.contains(&a);
        if self.kind == Kind::C2C && il == full && ol == full && !stages.is_empty() && !user(input) && !user(output)
            && (input != output || stages.len() > 1)
        {
            self.run_stages(&stages, sgn, input, Some(output))?;
            return Ok(());
        }
        let i32c = |v: i64| i32::try_from(v).map_err(|_| CUFFT_INVALID_SIZE);
        if let Some(tw) = &self.half {
            return self.exec_half(tw.0, input, output, il, ol);
        }
        launch(&format!("{p}fft_gather"), total, &[
            i32a(n0), i32a(n1), i32a(n2), i32a(self.batch as i32), i32a(gmode), ptr(input), i32a(i32c(il.stride)?),
            i32a(i32c(il.dist)?), i32a(i32c(il.e1)?), i32a(i32c(il.e2)?), ptr(self.work[0].0),
        ])?;
        let res = self.run_stages(&stages, sgn, self.work[0].0, None)?;
        launch(&format!("{p}fft_scatter"), total, &[
            i32a(n0), i32a(n1), i32a(n2), i32a(self.batch as i32), i32a(smode), ptr(res), ptr(output),
            i32a(i32c(ol.stride)?), i32a(i32c(ol.dist)?), i32a(i32c(ol.e1)?), i32a(i32c(ol.e2)?),
        ])
    }
}

impl Plan {
    /// A real transform with an even last length n2 = 2h. R2C: the reals in pairs as h complex values, the last
    /// axis's length-h transform, the split into the n2 / 2 + 1 outputs (fft_rpost), then the other axes over the
    /// half spectrum. C2R: the other axes' inverses over the half spectrum, the merge into h values (fft_rpre),
    /// the last axis's inverse, the pairs out as reals.
    unsafe fn exec_half(&self, tw: u64, input: u64, output: u64, il: Layout, ol: Layout) -> R {
        let p = self.p();
        let [n0, n1, n2] = self.dims;
        let h = n2 / 2;
        let rows = n0 as u64 * n1 as u64 * self.batch as u64;
        let w = [self.work[0].0, self.work[1].0];
        let other = |b: u64| if b == w[0] { w[1] } else { w[0] };
        let i32c = |v: i64| i32::try_from(v).map_err(|_| CUFFT_INVALID_SIZE);
        let lay = |l: Layout| -> R<[Arg<'static>; 4]> {
            Ok([i32a(i32c(l.stride)?), i32a(i32c(l.dist)?), i32a(i32c(l.e1)?), i32a(i32c(l.e2)?)])
        };
        let (last, rest) = (|a: usize| a == 2, |a: usize| a != 2);
        let (dh, dh1) = ([n0, n1, h], [n0, n1, h + 1]);
        let dims = |d: [u32; 3]| vec![i32a(d[0] as i32), i32a(d[1] as i32), i32a(d[2] as i32), i32a(self.batch as i32)];
        // contiguous user data is used in place of a work buffer (the reals in pairs are the packed complex values),
        // unless the transform is in place
        let vol = |d: [u32; 3]| d.iter().map(|&x| x as i64).product::<i64>();
        let real = Layout { stride: 1, dist: vol(self.dims), e1: n1 as i64, e2: n2 as i64 };
        let herm = Layout { stride: 1, dist: vol(dh1), e1: n1 as i64, e2: h as i64 + 1 };
        let user = |a: u64| w.contains(&a);
        let apart = input != output && !user(input) && !user(output);
        if self.kind == Kind::R2C {
            let (rest_st, last_st) = (self.stages_in(dh1, rest), self.stages_in(dh, last));
            let src = if apart && il == real {
                input
            } else {
                let [a, b, c, d] = lay(il)?;
                let mut args = dims(dh);
                args.extend([i32a(3), ptr(input), a, b, c, d, ptr(w[0])]);
                launch(&format!("{p}fft_gather"), rows * h as u64, &args)?;
                w[0]
            };
            let z = self.run_stages(&last_st, 1.0, src, None)?;
            let direct = apart && ol == herm;
            let y = if direct && rest_st.is_empty() { output } else if user(z) { other(z) } else { w[0] };
            launch(&format!("{p}fft_rpost"), rows * (h as u64 + 1), &[
                i32a(h as i32), i32a(rows as i32), ptr(z), ptr(y), ptr(tw),
            ])?;
            if y == output {
                return Ok(());
            }
            if direct {
                self.run_stages(&rest_st, 1.0, y, Some(output))?;
                return Ok(());
            }
            let res = self.run_stages(&rest_st, 1.0, y, None)?;
            let [a, b, c, d] = lay(ol)?;
            let mut args = dims(dh1);
            args.extend([i32a(0), ptr(res), ptr(output), a, b, c, d]);
            launch(&format!("{p}fft_scatter"), rows * (h as u64 + 1), &args)
        } else {
            let (rest_st, last_st) = (self.stages_in(dh1, rest), self.stages_in(dh, last));
            let src = if apart && il == herm {
                input
            } else {
                let [a, b, c, d] = lay(il)?;
                let mut args = dims(dh1);
                args.extend([i32a(0), ptr(input), a, b, c, d, ptr(w[0])]);
                launch(&format!("{p}fft_gather"), rows * (h as u64 + 1), &args)?;
                w[0]
            };
            let x = self.run_stages(&rest_st, -1.0, src, None)?;
            let direct = apart && ol == real;
            let y = if direct && last_st.is_empty() { output } else if user(x) { other(x) } else { w[0] };
            launch(&format!("{p}fft_rpre"), rows * h as u64, &[
                i32a(h as i32), i32a(rows as i32), ptr(x), ptr(y), ptr(tw),
            ])?;
            if y == output {
                return Ok(());
            }
            if direct {
                self.run_stages(&last_st, -1.0, y, Some(output))?;
                return Ok(());
            }
            let res = self.run_stages(&last_st, -1.0, y, None)?;
            let [a, b, c, d] = lay(ol)?;
            let mut args = dims(dh);
            args.extend([i32a(3), ptr(res), ptr(output), a, b, c, d]);
            launch(&format!("{p}fft_scatter"), rows * h as u64, &args)
        }
    }
}

// --------------------------------------------------------------------------------------------------- entry points

fn status(r: R) -> cufftResult {
    match r {
        Ok(()) => CUFFT_SUCCESS,
        Err(e) => e,
    }
}

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> cufftResult {
            if !crate::cuda::library_sync(stringify!($name)) {
                return CUFFT_NOT_SUPPORTED;
            }
            status((|| -> R { $body })())
        }
    )*};
}

fn get(h: cufftHandle) -> R<Arc<Mutex<Plan>>> {
    plans().lock().unwrap().get(&h).and_then(|s| s.plan.clone()).ok_or(CUFFT_INVALID_PLAN)
}

/// Makes the plan of an existing handle (cufftCreate'd), writing its work size
unsafe fn make_into(h: cufftHandle, plan: R<Plan>, work: *mut usize) -> R {
    let mut map = plans().lock().unwrap();
    let slot = map.get_mut(&h).ok_or(CUFFT_INVALID_PLAN)?;
    if slot.plan.is_some() {
        // a handle is planned once (cuFFT: CUFFT_INVALID_PLAN for a second make)
        return Err(CUFFT_INVALID_PLAN);
    }
    let mut p = plan?;
    p.stream = slot.stream;
    if !work.is_null() {
        *work = work_bytes(p.dims, p.batch, p.double) as usize;
    }
    slot.plan = Some(Arc::new(Mutex::new(p)));
    Ok(())
}

unsafe fn create(h: *mut cufftHandle) -> R {
    if h.is_null() {
        return Err(CUFFT_INVALID_VALUE);
    }
    let id = next_handle();
    plans().lock().unwrap().insert(id, Slot { plan: None, auto_alloc: true, stream: std::ptr::null_mut() });
    *h = id;
    Ok(())
}

/// cufftPlan*: create a handle and make its plan (no handle on failure)
unsafe fn plan_new(h: *mut cufftHandle, plan: R<Plan>) -> R {
    if h.is_null() {
        return Err(CUFFT_INVALID_VALUE);
    }
    let p = plan?;
    create(h)?;
    make_into(*h, Ok(p), std::ptr::null_mut())
}

unsafe fn arr(p: *const c_int, rank: c_int) -> Option<Vec<i64>> {
    if p.is_null() || !(1..=3).contains(&rank) {
        return None;
    }
    Some((0..rank as usize).map(|i| *p.add(i) as i64).collect())
}

unsafe fn arr64(p: *const c_longlong, rank: c_int) -> Option<Vec<i64>> {
    if p.is_null() || !(1..=3).contains(&rank) {
        return None;
    }
    Some((0..rank as usize).map(|i| *p.add(i)).collect())
}

unsafe fn many(
    rank: c_int,
    n: Option<Vec<i64>>,
    inembed: Option<Vec<i64>>,
    istride: i64,
    idist: i64,
    onembed: Option<Vec<i64>>,
    ostride: i64,
    odist: i64,
    ty: c_int,
    batch: i64,
) -> R<Plan> {
    let n = n.ok_or(CUFFT_INVALID_VALUE)?;
    make(rank, &n, inembed.as_deref(), istride, idist, onembed.as_deref(), ostride, odist, ty, batch)
}

fn estimate(rank: usize, n: &[i64], ty: c_int, batch: i64, size: *mut usize) -> R {
    let (_, double) = kind_of(ty)?;
    if size.is_null() {
        return Err(CUFFT_INVALID_VALUE);
    }
    if n.iter().any(|&d| d < 1 || d > u32::MAX as i64) || batch < 1 || rank == 0 {
        return Err(CUFFT_INVALID_SIZE);
    }
    let mut dims = [1u32; 3];
    for (i, &d) in n.iter().enumerate() {
        dims[3 - rank + i] = d as u32;
    }
    unsafe { *size = work_bytes(dims, batch.min(u32::MAX as i64) as u32, double) as usize };
    Ok(())
}

unsafe fn exec(h: cufftHandle, input: *mut c_void, output: *mut c_void, dir: c_int, kinds: (Kind, bool)) -> R {
    let p = get(h)?;
    let p = p.lock().unwrap();
    if (p.kind, p.double) != kinds {
        return Err(CUFFT_INVALID_TYPE);
    }
    if p.kind == Kind::C2C && dir != CUFFT_FORWARD && dir != CUFFT_INVERSE {
        return Err(CUFFT_INVALID_VALUE);
    }
    p.exec(input as u64, output as u64, dir)
}

entry! {
    fn cufftCreate(handle: *mut cufftHandle) {
        create(handle)
    }
    fn cufftDestroy(plan: cufftHandle) {
        plans().lock().unwrap().remove(&plan).map(|_| ()).ok_or(CUFFT_INVALID_PLAN)
    }
    fn cufftPlan1d(plan: *mut cufftHandle, nx: c_int, ty: c_int, batch: c_int) {
        plan_new(plan, make(1, &[nx as i64], None, 1, 0, None, 1, 0, ty, batch as i64))
    }
    fn cufftPlan2d(plan: *mut cufftHandle, nx: c_int, ny: c_int, ty: c_int) {
        plan_new(plan, make(2, &[nx as i64, ny as i64], None, 1, 0, None, 1, 0, ty, 1))
    }
    fn cufftPlan3d(plan: *mut cufftHandle, nx: c_int, ny: c_int, nz: c_int, ty: c_int) {
        plan_new(plan, make(3, &[nx as i64, ny as i64, nz as i64], None, 1, 0, None, 1, 0, ty, 1))
    }
    fn cufftPlanMany(plan: *mut cufftHandle, rank: c_int, n: *mut c_int, inembed: *mut c_int, istride: c_int,
                     idist: c_int, onembed: *mut c_int, ostride: c_int, odist: c_int, ty: c_int, batch: c_int) {
        plan_new(plan, many(rank, arr(n, rank), arr(inembed, rank), istride as i64, idist as i64, arr(onembed, rank),
                            ostride as i64, odist as i64, ty, batch as i64))
    }
    fn cufftMakePlan1d(plan: cufftHandle, nx: c_int, ty: c_int, batch: c_int, work: *mut usize) {
        make_into(plan, make(1, &[nx as i64], None, 1, 0, None, 1, 0, ty, batch as i64), work)
    }
    fn cufftMakePlan2d(plan: cufftHandle, nx: c_int, ny: c_int, ty: c_int, work: *mut usize) {
        make_into(plan, make(2, &[nx as i64, ny as i64], None, 1, 0, None, 1, 0, ty, 1), work)
    }
    fn cufftMakePlan3d(plan: cufftHandle, nx: c_int, ny: c_int, nz: c_int, ty: c_int, work: *mut usize) {
        make_into(plan, make(3, &[nx as i64, ny as i64, nz as i64], None, 1, 0, None, 1, 0, ty, 1), work)
    }
    fn cufftMakePlanMany(plan: cufftHandle, rank: c_int, n: *mut c_int, inembed: *mut c_int, istride: c_int,
                         idist: c_int, onembed: *mut c_int, ostride: c_int, odist: c_int, ty: c_int, batch: c_int,
                         work: *mut usize) {
        make_into(plan, many(rank, arr(n, rank), arr(inembed, rank), istride as i64, idist as i64,
                             arr(onembed, rank), ostride as i64, odist as i64, ty, batch as i64), work)
    }
    fn cufftMakePlanMany64(plan: cufftHandle, rank: c_int, n: *mut c_longlong, inembed: *mut c_longlong,
                           istride: c_longlong, idist: c_longlong, onembed: *mut c_longlong, ostride: c_longlong,
                           odist: c_longlong, ty: c_int, batch: c_longlong, work: *mut usize) {
        make_into(plan, many(rank, arr64(n, rank), arr64(inembed, rank), istride, idist, arr64(onembed, rank),
                             ostride, odist, ty, batch), work)
    }
    fn cufftEstimate1d(nx: c_int, ty: c_int, batch: c_int, work: *mut usize) {
        estimate(1, &[nx as i64], ty, batch as i64, work)
    }
    fn cufftEstimate2d(nx: c_int, ny: c_int, ty: c_int, work: *mut usize) {
        estimate(2, &[nx as i64, ny as i64], ty, 1, work)
    }
    fn cufftEstimate3d(nx: c_int, ny: c_int, nz: c_int, ty: c_int, work: *mut usize) {
        estimate(3, &[nx as i64, ny as i64, nz as i64], ty, 1, work)
    }
    fn cufftEstimateMany(rank: c_int, n: *mut c_int, _inembed: *mut c_int, _istride: c_int, _idist: c_int,
                         _onembed: *mut c_int, _ostride: c_int, _odist: c_int, ty: c_int, batch: c_int, work: *mut usize) {
        let n = arr(n, rank).ok_or(CUFFT_INVALID_VALUE)?;
        estimate(rank as usize, &n, ty, batch as i64, work)
    }
    fn cufftGetSize1d(plan: cufftHandle, nx: c_int, ty: c_int, batch: c_int, work: *mut usize) {
        get_slot(plan)?;
        estimate(1, &[nx as i64], ty, batch as i64, work)
    }
    fn cufftGetSize2d(plan: cufftHandle, nx: c_int, ny: c_int, ty: c_int, work: *mut usize) {
        get_slot(plan)?;
        estimate(2, &[nx as i64, ny as i64], ty, 1, work)
    }
    fn cufftGetSize3d(plan: cufftHandle, nx: c_int, ny: c_int, nz: c_int, ty: c_int, work: *mut usize) {
        get_slot(plan)?;
        estimate(3, &[nx as i64, ny as i64, nz as i64], ty, 1, work)
    }
    fn cufftGetSizeMany(plan: cufftHandle, rank: c_int, n: *mut c_int, _inembed: *mut c_int, _istride: c_int,
                        _idist: c_int, _onembed: *mut c_int, _ostride: c_int, _odist: c_int, ty: c_int, batch: c_int,
                        work: *mut usize) {
        get_slot(plan)?;
        let n = arr(n, rank).ok_or(CUFFT_INVALID_VALUE)?;
        estimate(rank as usize, &n, ty, batch as i64, work)
    }
    fn cufftGetSizeMany64(plan: cufftHandle, rank: c_int, n: *mut c_longlong, _inembed: *mut c_longlong,
                          _istride: c_longlong, _idist: c_longlong, _onembed: *mut c_longlong, _ostride: c_longlong,
                          _odist: c_longlong, ty: c_int, batch: c_longlong, work: *mut usize) {
        get_slot(plan)?;
        let n = arr64(n, rank).ok_or(CUFFT_INVALID_VALUE)?;
        estimate(rank as usize, &n, ty, batch, work)
    }
    fn cufftGetSize(plan: cufftHandle, work: *mut usize) {
        let p = get(plan)?;
        let p = p.lock().unwrap();
        if work.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        *work = work_bytes(p.dims, p.batch, p.double) as usize;
        Ok(())
    }
    fn cufftSetWorkArea(plan: cufftHandle, _area: *mut c_void) {
        // the plan keeps its own work buffers
        get_slot(plan)
    }
    fn cufftSetAutoAllocation(plan: cufftHandle, auto: c_int) {
        let mut map = plans().lock().unwrap();
        let s = map.get_mut(&plan).ok_or(CUFFT_INVALID_PLAN)?;
        s.auto_alloc = auto != 0;
        Ok(())
    }
    fn cufftSetStream(plan: cufftHandle, stream: *mut c_void) {
        let mut map = plans().lock().unwrap();
        let s = map.get_mut(&plan).ok_or(CUFFT_INVALID_PLAN)?;
        s.stream = stream;
        if let Some(p) = &s.plan {
            p.lock().unwrap().stream = stream;
        }
        Ok(())
    }
    fn cufftGetVersion(version: *mut c_int) {
        if version.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        *version = 11200;
        Ok(())
    }
    fn cufftGetProperty(ty: c_int, value: *mut c_int) {
        if value.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        *value = match ty {
            0 => 11,
            1 => 2,
            2 => 0,
            _ => return Err(CUFFT_INVALID_TYPE),
        };
        Ok(())
    }
    fn cufftExecC2C(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void, direction: c_int) {
        exec(plan, idata, odata, direction, (Kind::C2C, false))
    }
    fn cufftExecZ2Z(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void, direction: c_int) {
        exec(plan, idata, odata, direction, (Kind::C2C, true))
    }
    fn cufftExecR2C(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void) {
        exec(plan, idata, odata, CUFFT_FORWARD, (Kind::R2C, false))
    }
    fn cufftExecD2Z(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void) {
        exec(plan, idata, odata, CUFFT_FORWARD, (Kind::R2C, true))
    }
    fn cufftExecC2R(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void) {
        exec(plan, idata, odata, CUFFT_INVERSE, (Kind::C2R, false))
    }
    fn cufftExecZ2D(plan: cufftHandle, idata: *mut c_void, odata: *mut c_void) {
        exec(plan, idata, odata, CUFFT_INVERSE, (Kind::C2R, true))
    }
}

fn get_slot(h: cufftHandle) -> R {
    plans().lock().unwrap().contains_key(&h).then_some(()).ok_or(CUFFT_INVALID_PLAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digit_reversal_is_a_permutation() {
        for n in [1u32, 2, 16, 360, 4096, 2310] {
            let r = factor(n).unwrap();
            let mut p = digit_reversal(n, &r);
            assert_eq!(p[1.min(n as usize - 1)], if n > 1 { (n / r[0]) as i32 } else { 0 });
            p.sort();
            assert!(p.iter().enumerate().all(|(i, &v)| v == i as i32), "n = {n}");
        }
    }

    #[test]
    fn factors() {
        assert_eq!(factor(256), Some(vec![16, 16]));
        assert_eq!(factor(360), Some(vec![8, 3, 3, 5]));
        assert_eq!(factor(17), None);
    }

    #[test]
    fn host_fft_matches_dft() {
        let n = 16;
        let x: Vec<(f64, f64)> = (0..n).map(|i| ((i as f64).sin(), (i as f64 * 0.3).cos())).collect();
        let mut y = x.clone();
        host_fft(&mut y);
        for k in 0..n {
            let mut s = (0.0, 0.0);
            for (j, v) in x.iter().enumerate() {
                let w = root((j * k) as u64, n as u64);
                s.0 += v.0 * w.0 - v.1 * w.1;
                s.1 += v.0 * w.1 + v.1 * w.0;
            }
            assert!((s.0 - y[k].0).abs() < 1e-12 && (s.1 - y[k].1).abs() < 1e-12);
        }
    }
}
