//! cuSPARSE's tridiagonal and pentadiagonal solvers for s / d / c / z: gtsv2 (partial pivoting; n right-hand sides
//! sharing one matrix), gtsv2_nopivot, gtsv2StridedBatch (no pivoting), gtsvInterleavedBatch (algorithm 0 without
//! pivoting; 1 and 2, LU and QR in cuSPARSE, by LU with partial pivoting here: the same solution) and
//! gpsvInterleavedBatch, with their buffer-size queries. One kernel per bandwidth ({v}band1, {v}band2:
//! sparse/gen_extra.py) takes a thread per system (unpivoted tridiagonal batches small enough take {v}pcr1, parallel
//! cyclic reduction with a workgroup per system: PCR_WORK below); the workspace is the caller's buffer (2 kl + 2 values per row
//! and system). The band arrays are read only; the right-hand sides are overwritten by the solutions.
//!
//! gtsv2 with one large system (m >= 512, at most 8 right-hand sides) is partitioned: P ~ sqrt(m / 2) partitions
//! solve, in parallel, their diagonal block for each right-hand side and for the two spikes that couple them to
//! their neighbours ({v}spike1); the partitions' first and last unknowns form a pentadiagonal system of 2 P rows
//! ({v}spkred, then {v}band2 with pivoting); {v}spkfix combines. Before going on the host checks the partitions'
//! pivots: a (nearly) singular diagonal block (|pivot| <= sqrt(eps) of the largest entry) sends the system to the
//! sequential kernel, the right-hand sides untouched until then. ZLUDA_GTSV_P sets P (0: never partition).
//! Conventions as cuSPARSE's: dl[0], du[m - 1] (and ds[0..2], dw[m - 2..m]) are not referenced.

use super::*;

const WARP: u32 = 32;
/// unpivoted tridiagonal systems of PCR_MIN .. Band::PCR_MAX rows take {v}pcr1 (a workgroup per system, log2 m
/// steps) instead of {v}band1 (a thread per system, m steps) when systems x ceil(log2 m) <= PCR_WORK: then the
/// threads of band1 cannot fill the GPU while pcr1's extra work (m log2 m a system) still fits. Simulated, f32:
/// m 256 x 256 strided 105.3 -> 23.3 us, interleaved 143.1 -> 24.2, m 1024 x 16 375.3 -> 17.4; past the bound
/// band1 is faster (m 32 x 8192: 52.5 against 270.9, m 64 x 4096 interleaved: 53.9 against 164.4).
/// ZLUDA_GTSV_PCR=0 never takes pcr1, =1 always (within its sizes)
const PCR_MIN: i64 = 32;
const PCR_WORK: i64 = 3072;

/// value prefix and real scalars per value
fn vt<T: Band>() -> (&'static str, u64) {
    (T::P, T::K)
}

pub(super) trait Band {
    const P: &'static str;
    /// bytes per value
    const K: u64;
    /// the real type's epsilon
    const EPS: f64;
    /// |re| + |im| of the value at p (host memory is device memory)
    unsafe fn abs1(p: *const u8) -> f64;
    /// the most rows of {v}pcr1's systems (sparse/gen_extra.py's PCR_MAX)
    const PCR_MAX: i64 = 1024;
}
pub(super) struct S;
pub(super) struct D;
pub(super) struct C;
pub(super) struct Z;
impl Band for S {
    const P: &'static str = "s";
    const K: u64 = 4;
    const EPS: f64 = f32::EPSILON as f64;
    unsafe fn abs1(p: *const u8) -> f64 {
        (*(p as *const f32)).abs() as f64
    }
}
impl Band for D {
    const P: &'static str = "d";
    const K: u64 = 8;
    const EPS: f64 = f64::EPSILON;
    unsafe fn abs1(p: *const u8) -> f64 {
        (*(p as *const f64)).abs()
    }
}
impl Band for C {
    const P: &'static str = "c";
    const K: u64 = 8;
    const EPS: f64 = f32::EPSILON as f64;
    unsafe fn abs1(p: *const u8) -> f64 {
        let q = p as *const f32;
        ((*q).abs() + (*q.add(1)).abs()) as f64
    }
}
impl Band for Z {
    const PCR_MAX: i64 = 512;
    const P: &'static str = "z";
    const K: u64 = 16;
    const EPS: f64 = f64::EPSILON;
    unsafe fn abs1(p: *const u8) -> f64 {
        let q = p as *const f64;
        (*q).abs() + (*q.add(1)).abs()
    }
}

/// the workspace bytes of `cnt` systems of m rows and bandwidth kl
fn work_bytes<T: Band>(kl: i64, m: i64, cnt: i64) -> usize {
    ((2 * kl + 2) * m.max(1) * cnt.max(1)) as usize * T::K as usize + 256
}

unsafe fn size_out(p: *mut usize, v: usize) -> R {
    if p.is_null() {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    *p = v;
    Ok(())
}

/// Solves `cnt` systems: thread g's band entries of row r at g cs + r ce, its right-hand side / solution entry r at
/// x[g xs + r xe]
unsafe fn solve<T: Band>(kl: i64, m: i64, cnt: i64, cs: i64, ce: i64, xs: i64, xe: i64, pivot: bool, bands: &[u64],
                         x: u64, work: u64) -> R {
    if m == 0 || cnt == 0 {
        return Ok(());
    }
    if bands.iter().any(|&b| b == 0) || x == 0 || work == 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let top = (cnt - 1) * cs.max(xs) + (m - 1) * ce.max(xe);
    if top > i32::MAX as i64 || (2 * kl + 2) * m * cnt > i32::MAX as i64 / 2 {
        return Err(fail("cuSPARSE gtsv / gpsv: systems beyond 2^31 elements", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    if !crate::backend::use_agx() {
        return Err(fail("cuSPARSE needs ZLUDA_METAL_BACKEND=agx", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    if crate::cuda::current_sticky() != 0 {
        return Err(CUSPARSE_STATUS_EXECUTION_FAILED);
    }
    let (p, _) = vt::<T>();
    let steps = 64 - (m.max(1) as u64 - 1).leading_zeros() as i64;
    let pcr = match std::env::var("ZLUDA_GTSV_PCR").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => cnt * steps <= PCR_WORK,
    };
    if kl == 1 && !pivot && (PCR_MIN..=T::PCR_MAX).contains(&m) && pcr {
        // parallel cyclic reduction, a workgroup per system
        let mut args = vec![i32v(m), i32v(cnt), i32v(cs), i32v(ce), i32v(xs), i32v(xe), i32v(steps)];
        args.extend(bands.iter().map(|&b| Arg::Addr(b)));
        args.push(Arg::Addr(x));
        let block = (m as u32).div_ceil(WARP) * WARP;
        let grid = cnt.clamp(1, 1 << 16) as u32;
        let name = format!("{p}pcr1");
        return match crate::cuda::launch_result(kernel(&name)?.launch_args([grid, 1, 1], [block, 1, 1], &args, 0)) {
            0 => Ok(()),
            e => Err(fail(format!("{name}: launch failed ({e})"), CUSPARSE_STATUS_EXECUTION_FAILED)),
        };
    }
    let mut args = vec![i32v(m), i32v(cnt), i32v(cs), i32v(ce), i32v(xs), i32v(xe), i32v(pivot as i64)];
    args.extend(bands.iter().map(|&b| Arg::Addr(b)));
    args.push(Arg::Addr(x));
    args.push(Arg::Addr(work));
    run(&format!("{p}band{kl}"), &args, cnt)
}

/// launches `name` with a thread per item (small workgroups: many systems spread over the cores)
fn run(name: &str, args: &[Arg], threads: i64) -> R {
    let grid = (threads as u64).div_ceil(WARP as u64).clamp(1, 1 << 20) as u32;
    match crate::cuda::launch_result(kernel(name)?.launch_args([grid, 1, 1], [WARP, 1, 1], args, 0)) {
        0 => Ok(()),
        e => Err(fail(format!("{name}: launch failed ({e})"), CUSPARSE_STATUS_EXECUTION_FAILED)),
    }
}

/// gtsv2's partitioned solve of one system of m rows and n right-hand sides: (rows per partition L, partitions P),
/// None for the sequential kernel (a thread per right-hand side). ZLUDA_GTSV_P sets P (0: never partition).
fn parts(m: i64, n: i64) -> Option<(i64, i64)> {
    let want = match std::env::var("ZLUDA_GTSV_P").ok().and_then(|v| v.parse::<i64>().ok()) {
        Some(p) => p,
        None if m >= 512 && n <= 8 => ((m as f64 / 2.0).sqrt().round() as i64).max(2),
        None => 0,
    };
    if want < 2 || m < 2 * want {
        return None;
    }
    // every partition, the last one included, at least 2 rows
    let mut l = (m + want - 1) / want;
    loop {
        let p = (m + l - 1) / l;
        if m - (p - 1) * l >= 2 {
            return Some((l, p));
        }
        l += 1;
    }
}

/// byte offsets of the partitioned solve's workspace areas: the partition step's elimination, its solutions y
/// (n + 2 vectors of m), the reduced system's bands (5 x 2P), right-hand sides (n x 2P) and elimination; the end
fn spike_layout<T: Band>(m: i64, n: i64, l: i64, p: i64) -> [usize; 6] {
    let k = T::K as i64;
    let al = |b: i64| (b as usize + 255) & !255;
    let sizes = [4 * l * p * (n + 2), (n + 2) * m, 10 * p, 2 * p * n, 12 * p * n];
    let mut out = [0usize; 6];
    for i in 0..5 {
        out[i + 1] = out[i] + al(sizes[i] * k);
    }
    out
}

/// the partitioned solve (see sparse/gen_extra.py's spike / spkred / spkfix); Ok(false) when a partition's
/// diagonal block is (nearly) singular: then b is untouched and the sequential kernel solves the system
unsafe fn spike<T: Band>(m: i64, n: i64, l: i64, np: i64, pivot: bool, bands: [u64; 3], b: u64, ldb: i64,
                         work: u64) -> Result<bool, cusparseStatus_t> {
    let (pf, _) = vt::<T>();
    let off = spike_layout::<T>(m, n, l, np);
    let at = |i: usize| work + off[i] as u64;
    let cnt = np * (n + 2);
    let mut args = vec![i32v(l), i32v(cnt), i32v(l), i32v(1), i32v(ldb), i32v(1), i32v(pivot as i64)];
    args.extend(bands.iter().map(|&a| Arg::Addr(a)));
    args.extend([Arg::Addr(b), Arg::Addr(at(0)), i32v(m), i32v(n), Arg::Addr(at(1))]);
    run(&format!("{pf}spike1"), &args, cnt)?;
    // the partitions' pivots (U's diagonal, field 0 of the elimination: (0 L + r) cnt + g) against the matrix's
    // largest entry
    let k = T::K as usize;
    let host = |a: u64, bytes: usize| match agx::host_pointer(a) {
        Some((p, n)) if n >= bytes as u64 => Ok(p as *const u8),
        _ => Err(CUSPARSE_STATUS_INVALID_VALUE),
    };
    let mut big = 0f64;
    for (j, &a) in bands.iter().enumerate() {
        let hp = host(a, m as usize * k)?;
        let (lo, hi) = if j == 0 { (1, m) } else if j == 2 { (0, m - 1) } else { (0, m) };
        for r in lo..hi {
            big = big.max(T::abs1(hp.add(r as usize * k)));
        }
    }
    let tol = big * T::EPS.sqrt();
    let w1 = host(at(0), off[1] - off[0])?;
    for part in 0..np {
        let rows = l.min(m - part * l);
        for r in 0..rows {
            let u = T::abs1(w1.add(((r * cnt + part * (n + 2)) as usize) * k));
            if !(u > tol) || !u.is_finite() {
                return Ok(false);
            }
        }
    }
    run(&format!("{pf}spkred"), &[i32v(l), i32v(m), i32v(np), i32v(n), Arg::Addr(at(1)), Arg::Addr(at(2)),
                                  Arg::Addr(at(3))], np)?;
    let p2 = 2 * np;
    let r5: Vec<u64> = (0..5).map(|f| at(2) + (f * p2) as u64 * T::K).collect();
    solve::<T>(2, p2, n, 0, 1, p2, 1, true, &r5, at(3), at(4))?;
    run(&format!("{pf}spkfix"), &[i32v(l), i32v(m), i32v(np), i32v(n), i32v(ldb), Arg::Addr(at(1)),
                                  Arg::Addr(at(3)), Arg::Addr(b)], m * n)?;
    Ok(true)
}

unsafe fn gtsv2<T: Band>(h: cusparseHandle_t, m: c_int, n: c_int, dl: *const c_void, d: *const c_void,
                         du: *const c_void, b: *mut c_void, ldb: c_int, work: *mut c_void, pivot: bool) -> R {
    handle(h)?;
    if m < 0 || n < 0 || ldb < m.max(1) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (m, n, ldb) = (m as i64, n as i64, ldb as i64);
    let bands = [dl as u64, d as u64, du as u64];
    if let Some((l, np)) = parts(m, n) {
        if bands.iter().any(|&a| a == 0) || b.is_null() || work.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if (n + 2) * m * 4 > i32::MAX as i64 / 2 || n * ldb > i32::MAX as i64 {
            return Err(fail("cuSPARSE gtsv2: systems beyond 2^31 elements", CUSPARSE_STATUS_NOT_SUPPORTED));
        }
        if !crate::backend::use_agx() {
            return Err(fail("cuSPARSE needs ZLUDA_METAL_BACKEND=agx", CUSPARSE_STATUS_NOT_SUPPORTED));
        }
        if crate::cuda::current_sticky() != 0 {
            return Err(CUSPARSE_STATUS_EXECUTION_FAILED);
        }
        if spike::<T>(m, n, l, np, pivot, bands, b as u64, ldb, work as u64)? {
            return Ok(());
        }
    }
    solve::<T>(1, m, n, 0, 1, ldb, 1, pivot, &bands, b as u64, work as u64)
}

unsafe fn gtsv2_size<T: Band>(h: cusparseHandle_t, m: c_int, n: c_int, ldb: c_int, size: *mut usize) -> R {
    handle(h)?;
    if m < 0 || n < 0 || ldb < m.max(1) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (m, n) = (m as i64, n as i64);
    let part = parts(m, n).map_or(0, |(l, np)| spike_layout::<T>(m, n, l, np)[5] + 256);
    size_out(size, work_bytes::<T>(1, m, n).max(part))
}

unsafe fn strided<T: Band>(h: cusparseHandle_t, m: c_int, dl: *const c_void, d: *const c_void, du: *const c_void,
                           x: *mut c_void, batch: c_int, stride: c_int, work: *mut c_void) -> R {
    handle(h)?;
    if m < 0 || batch < 0 || stride < m {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let s = stride as i64;
    solve::<T>(1, m as i64, batch as i64, s, 1, s, 1, false, &[dl as u64, d as u64, du as u64], x as u64, work as u64)
}

unsafe fn strided_size<T: Band>(h: cusparseHandle_t, m: c_int, batch: c_int, stride: c_int, size: *mut usize) -> R {
    handle(h)?;
    if m < 0 || batch < 0 || stride < m {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    size_out(size, work_bytes::<T>(1, m as i64, batch as i64))
}

/// gtsvInterleavedBatch / gpsvInterleavedBatch: element r of system g at r batch + g
unsafe fn interleaved<T: Band>(h: cusparseHandle_t, kl: i64, algo: c_int, m: c_int, bands: &[u64], x: *mut c_void,
                               batch: c_int, work: *mut c_void) -> R {
    handle(h)?;
    let algos = if kl == 1 { 0..=2 } else { 0..=0 };
    if !algos.contains(&algo) || m < 0 || batch < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    // gpsv's algorithm 0 (QR) and gtsv's 1 and 2 pivot
    let pivot = kl == 2 || algo != 0;
    let b = batch as i64;
    solve::<T>(kl, m as i64, b, 1, b, 1, b, pivot, bands, x as u64, work as u64)
}

unsafe fn interleaved_size<T: Band>(h: cusparseHandle_t, kl: i64, algo: c_int, m: c_int, batch: c_int,
                                    size: *mut usize) -> R {
    handle(h)?;
    let algos = if kl == 1 { 0..=2 } else { 0..=0 };
    if !algos.contains(&algo) || m < 0 || batch < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    size_out(size, work_bytes::<T>(kl, m as i64, batch as i64))
}

macro_rules! sdcz {
    ($($s:ident $d:ident $c:ident $z:ident ($($a:ident: $t:ty),*) => $f:ident($($call:expr),*);)*) => {
        entry! {$(
            fn $s($($a: $t),*) { $f::<S>($($call),*) }
            fn $d($($a: $t),*) { $f::<D>($($call),*) }
            fn $c($($a: $t),*) { $f::<C>($($call),*) }
            fn $z($($a: $t),*) { $f::<Z>($($call),*) }
        )*}
    };
}

sdcz! {
    cusparseSgtsv2_bufferSizeExt cusparseDgtsv2_bufferSizeExt cusparseCgtsv2_bufferSizeExt cusparseZgtsv2_bufferSizeExt
        (h: cusparseHandle_t, m: c_int, n: c_int, _dl: *const c_void, _d: *const c_void, _du: *const c_void,
         _b: *const c_void, ldb: c_int, size: *mut usize) => gtsv2_size(h, m, n, ldb, size);
    cusparseSgtsv2 cusparseDgtsv2 cusparseCgtsv2 cusparseZgtsv2
        (h: cusparseHandle_t, m: c_int, n: c_int, dl: *const c_void, d: *const c_void, du: *const c_void,
         b: *mut c_void, ldb: c_int, work: *mut c_void) => gtsv2(h, m, n, dl, d, du, b, ldb, work, true);
    cusparseSgtsv2_nopivot_bufferSizeExt cusparseDgtsv2_nopivot_bufferSizeExt cusparseCgtsv2_nopivot_bufferSizeExt
    cusparseZgtsv2_nopivot_bufferSizeExt
        (h: cusparseHandle_t, m: c_int, n: c_int, _dl: *const c_void, _d: *const c_void, _du: *const c_void,
         _b: *const c_void, ldb: c_int, size: *mut usize) => gtsv2_size(h, m, n, ldb, size);
    cusparseSgtsv2_nopivot cusparseDgtsv2_nopivot cusparseCgtsv2_nopivot cusparseZgtsv2_nopivot
        (h: cusparseHandle_t, m: c_int, n: c_int, dl: *const c_void, d: *const c_void, du: *const c_void,
         b: *mut c_void, ldb: c_int, work: *mut c_void) => gtsv2(h, m, n, dl, d, du, b, ldb, work, false);
    cusparseSgtsv2StridedBatch_bufferSizeExt cusparseDgtsv2StridedBatch_bufferSizeExt
    cusparseCgtsv2StridedBatch_bufferSizeExt cusparseZgtsv2StridedBatch_bufferSizeExt
        (h: cusparseHandle_t, m: c_int, _dl: *const c_void, _d: *const c_void, _du: *const c_void, _x: *const c_void,
         batch: c_int, stride: c_int, size: *mut usize) => strided_size(h, m, batch, stride, size);
    cusparseSgtsv2StridedBatch cusparseDgtsv2StridedBatch cusparseCgtsv2StridedBatch cusparseZgtsv2StridedBatch
        (h: cusparseHandle_t, m: c_int, dl: *const c_void, d: *const c_void, du: *const c_void, x: *mut c_void,
         batch: c_int, stride: c_int, work: *mut c_void) => strided(h, m, dl, d, du, x, batch, stride, work);
    cusparseSgtsvInterleavedBatch_bufferSizeExt cusparseDgtsvInterleavedBatch_bufferSizeExt
    cusparseCgtsvInterleavedBatch_bufferSizeExt cusparseZgtsvInterleavedBatch_bufferSizeExt
        (h: cusparseHandle_t, algo: c_int, m: c_int, _dl: *const c_void, _d: *const c_void, _du: *const c_void,
         _x: *const c_void, batch: c_int, size: *mut usize) => interleaved_size(h, 1, algo, m, batch, size);
    cusparseSgtsvInterleavedBatch cusparseDgtsvInterleavedBatch cusparseCgtsvInterleavedBatch
    cusparseZgtsvInterleavedBatch
        (h: cusparseHandle_t, algo: c_int, m: c_int, dl: *mut c_void, d: *mut c_void, du: *mut c_void,
         x: *mut c_void, batch: c_int, work: *mut c_void)
        => interleaved(h, 1, algo, m, &[dl as u64, d as u64, du as u64], x, batch, work);
    cusparseSgpsvInterleavedBatch_bufferSizeExt cusparseDgpsvInterleavedBatch_bufferSizeExt
    cusparseCgpsvInterleavedBatch_bufferSizeExt cusparseZgpsvInterleavedBatch_bufferSizeExt
        (h: cusparseHandle_t, algo: c_int, m: c_int, _ds: *const c_void, _dl: *const c_void, _d: *const c_void,
         _du: *const c_void, _dw: *const c_void, _x: *const c_void, batch: c_int, size: *mut usize)
        => interleaved_size(h, 2, algo, m, batch, size);
    cusparseSgpsvInterleavedBatch cusparseDgpsvInterleavedBatch cusparseCgpsvInterleavedBatch
    cusparseZgpsvInterleavedBatch
        (h: cusparseHandle_t, algo: c_int, m: c_int, ds: *mut c_void, dl: *mut c_void, d: *mut c_void,
         du: *mut c_void, dw: *mut c_void, x: *mut c_void, batch: c_int, work: *mut c_void)
        => interleaved(h, 2, algo, m, &[ds as u64, dl as u64, d as u64, du as u64, dw as u64], x, batch, work);
}
