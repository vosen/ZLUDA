//! cuSPARSE's tridiagonal and pentadiagonal solvers for s / d / c / z: gtsv2 (partial pivoting; n right-hand sides
//! sharing one matrix), gtsv2_nopivot, gtsv2StridedBatch (no pivoting), gtsvInterleavedBatch (algorithm 0 without
//! pivoting; 1 and 2, LU and QR in cuSPARSE, by LU with partial pivoting here: the same solution) and
//! gpsvInterleavedBatch, with their buffer-size queries. One kernel per bandwidth ({v}band1, {v}band2:
//! sparse/gen_extra.py) takes a thread per system; the workspace is the caller's buffer (2 kl + 2 values per row
//! and system). The band arrays are read only; the right-hand sides are overwritten by the solutions.
//! Conventions as cuSPARSE's: dl[0], du[m - 1] (and ds[0..2], dw[m - 2..m]) are not referenced.

use super::*;

const WARP: u32 = 32;

/// value prefix and real scalars per value
fn vt<T: Band>() -> (&'static str, u64) {
    (T::P, T::K)
}

pub(super) trait Band {
    const P: &'static str;
    /// bytes per value
    const K: u64;
}
pub(super) struct S;
pub(super) struct D;
pub(super) struct C;
pub(super) struct Z;
impl Band for S {
    const P: &'static str = "s";
    const K: u64 = 4;
}
impl Band for D {
    const P: &'static str = "d";
    const K: u64 = 8;
}
impl Band for C {
    const P: &'static str = "c";
    const K: u64 = 8;
}
impl Band for Z {
    const P: &'static str = "z";
    const K: u64 = 16;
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
    let name = format!("{p}band{kl}");
    let mut args = vec![i32v(m), i32v(cnt), i32v(cs), i32v(ce), i32v(xs), i32v(xe), i32v(pivot as i64)];
    args.extend(bands.iter().map(|&b| Arg::Addr(b)));
    args.push(Arg::Addr(x));
    args.push(Arg::Addr(work));
    // small workgroups: many systems spread over the cores
    let grid = (cnt as u64).div_ceil(WARP as u64).clamp(1, 1 << 20) as u32;
    match crate::cuda::launch_result(kernel(&name)?.launch_args([grid, 1, 1], [WARP, 1, 1], &args, 0)) {
        0 => Ok(()),
        e => Err(fail(format!("{name}: launch failed ({e})"), CUSPARSE_STATUS_EXECUTION_FAILED)),
    }
}

unsafe fn gtsv2<T: Band>(h: cusparseHandle_t, m: c_int, n: c_int, dl: *const c_void, d: *const c_void,
                         du: *const c_void, b: *mut c_void, ldb: c_int, work: *mut c_void, pivot: bool) -> R {
    handle(h)?;
    if m < 0 || n < 0 || ldb < m.max(1) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    solve::<T>(1, m as i64, n as i64, 0, 1, ldb as i64, 1, pivot, &[dl as u64, d as u64, du as u64], b as u64,
               work as u64)
}

unsafe fn gtsv2_size<T: Band>(h: cusparseHandle_t, m: c_int, n: c_int, ldb: c_int, size: *mut usize) -> R {
    handle(h)?;
    if m < 0 || n < 0 || ldb < m.max(1) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    size_out(size, work_bytes::<T>(1, m as i64, n as i64))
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
