//! cublasXt: the host-memory level-3 API. There is one device here, so an Xt call is the cuBLAS routine on that
//! device: operands already in memory the device can address are used in place, other (host) operands are copied
//! into scratch device buffers, which for the output are copied back afterwards. Sizes are size_t (the 64-bit
//! routines run them, up to 2^31 in each dimension). Scalars are host values. spmm unpacks its packed symmetric
//! operand into a full triangle and runs symm. Block dimension, pinning mode, CPU routines and CPU ratios are
//! recorded and have no effect (nothing runs on the CPU).

use super::*;

pub struct XtHandle {
    blas: Handle,
    block_dim: c_int,
    pinning: c_int,
    devices: Vec<c_int>,
}
pub type cublasXtHandle_t = *mut XtHandle;

unsafe fn xt(h: cublasXtHandle_t) -> Result<cublasHandle_t, cublasStatus_t> {
    let x = h.as_mut().ok_or(CUBLAS_STATUS_NOT_INITIALIZED)?;
    Ok(&mut x.blas as *mut Handle)
}

/// An operand the device can address: `dev`, a scratch copy of host memory when `tmp` is set
struct Op {
    dev: u64,
    host: *mut u8,
    bytes: usize,
    tmp: Option<Tmp>,
}

impl Op {
    /// the result back to host memory
    unsafe fn finish(&self) -> R {
        if let Some(t) = &self.tmp {
            let (p, _) = agx::host_pointer(t.0).ok_or(CUBLAS_STATUS_INTERNAL_ERROR)?;
            std::ptr::copy_nonoverlapping(p as *const u8, self.host, self.bytes);
        }
        Ok(())
    }
}

/// The rows x cols matrix (leading dimension ld, `es` bytes an element) at p, in place or copied to a scratch buffer
unsafe fn stage(p: *const c_void, rows: usize, cols: usize, ld: usize, es: usize) -> Result<Op, cublasStatus_t> {
    if rows > 0 && cols > 0 && (p.is_null() || ld < rows) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let bytes = if rows == 0 || cols == 0 { 0 } else { ((cols - 1) * ld + rows) * es };
    if bytes == 0 {
        return Ok(Op { dev: p as u64, host: p as *mut u8, bytes, tmp: None });
    }
    if let Some((_, n)) = agx::host_pointer(p as u64) {
        if n as usize >= bytes {
            return Ok(Op { dev: p as u64, host: p as *mut u8, bytes, tmp: None });
        }
    }
    let t = Tmp::new(bytes as u64)?;
    let (d, _) = agx::host_pointer(t.0).ok_or(CUBLAS_STATUS_INTERNAL_ERROR)?;
    std::ptr::copy_nonoverlapping(p as *const u8, d as *mut u8, bytes);
    Ok(Op { dev: t.0, host: p as *mut u8, bytes, tmp: Some(t) })
}

fn dim(v: usize) -> Result<i64, cublasStatus_t> {
    i64::try_from(v).map_err(|_| CUBLAS_STATUS_INVALID_VALUE)
}

/// (rows, cols) of op(X) stored for an operand that is r x c after the operation
fn shape(t: c_int, r: usize, c: usize) -> (usize, usize) {
    if t == OP_N {
        (r, c)
    } else {
        (c, r)
    }
}

/// A packed triangle (k x k, column-major packed lower or upper) unpacked into that triangle of a full k x k
/// matrix in host memory, the other triangle zero
unsafe fn unpack<T: Copy + Default>(ap: *const T, k: usize, uplo: c_int) -> Result<Vec<T>, cublasStatus_t> {
    if ap.is_null() && k > 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let src = match agx::host_pointer(ap as u64) {
        Some((p, _)) => p as *const T,
        None => ap,
    };
    let mut full = vec![T::default(); k * k];
    let mut q = 0;
    for j in 0..k {
        let (r0, r1) = if uplo == FILL_LOWER { (j, k) } else { (0, j + 1) };
        for i in r0..r1 {
            full[i + j * k] = *src.add(q);
            q += 1;
        }
    }
    Ok(full)
}

macro_rules! xt_common {
    ($($t:ty: $gemm:ident $gemm64:ident, $symm:ident $symm64:ident, $syrk:ident $syrk64:ident, $syr2k:ident $syr2k64:ident,
       $syrkx:ident $syrkx64:ident, $trsm:ident $trsm64:ident, $trmm:ident $trmm64:ident, $spmm:ident;)*) => {$(
        entry! {
            fn $gemm(h: cublasXtHandle_t, ta: c_int, tb: c_int, m: usize, n: usize, k: usize, alpha: *const $t, a: *const $t, lda: usize, b: *const $t, ldb: usize, beta: *const $t, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let (ar, ac) = shape(ta, m, k);
                let (br, bc) = shape(tb, k, n);
                let (sa, sb, sc) = (stage(a as _, ar, ac, lda, es)?, stage(b as _, br, bc, ldb, es)?, stage(c as _, m, n, ldc, es)?);
                ok($gemm64(bh, ta, tb, dim(m)?, dim(n)?, dim(k)?, alpha, sa.dev as _, dim(lda)?, sb.dev as _, dim(ldb)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
            fn $symm(h: cublasXtHandle_t, side: c_int, uplo: c_int, m: usize, n: usize, alpha: *const $t, a: *const $t, lda: usize, b: *const $t, ldb: usize, beta: *const $t, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let ka = if side == SIDE_LEFT { m } else { n };
                let (sa, sb, sc) = (stage(a as _, ka, ka, lda, es)?, stage(b as _, m, n, ldb, es)?, stage(c as _, m, n, ldc, es)?);
                ok($symm64(bh, side, uplo, dim(m)?, dim(n)?, alpha, sa.dev as _, dim(lda)?, sb.dev as _, dim(ldb)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
            fn $syrk(h: cublasXtHandle_t, uplo: c_int, t: c_int, n: usize, k: usize, alpha: *const $t, a: *const $t, lda: usize, beta: *const $t, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let (ar, ac) = shape(t, n, k);
                let (sa, sc) = (stage(a as _, ar, ac, lda, es)?, stage(c as _, n, n, ldc, es)?);
                ok($syrk64(bh, uplo, t, dim(n)?, dim(k)?, alpha, sa.dev as _, dim(lda)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
            fn $syr2k(h: cublasXtHandle_t, uplo: c_int, t: c_int, n: usize, k: usize, alpha: *const $t, a: *const $t, lda: usize, b: *const $t, ldb: usize, beta: *const $t, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let (ar, ac) = shape(t, n, k);
                let (sa, sb, sc) = (stage(a as _, ar, ac, lda, es)?, stage(b as _, ar, ac, ldb, es)?, stage(c as _, n, n, ldc, es)?);
                ok($syr2k64(bh, uplo, t, dim(n)?, dim(k)?, alpha, sa.dev as _, dim(lda)?, sb.dev as _, dim(ldb)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
            fn $syrkx(h: cublasXtHandle_t, uplo: c_int, t: c_int, n: usize, k: usize, alpha: *const $t, a: *const $t, lda: usize, b: *const $t, ldb: usize, beta: *const $t, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let (ar, ac) = shape(t, n, k);
                let (sa, sb, sc) = (stage(a as _, ar, ac, lda, es)?, stage(b as _, ar, ac, ldb, es)?, stage(c as _, n, n, ldc, es)?);
                ok($syrkx64(bh, uplo, t, dim(n)?, dim(k)?, alpha, sa.dev as _, dim(lda)?, sb.dev as _, dim(ldb)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
            fn $trsm(h: cublasXtHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: usize, n: usize, alpha: *const $t, a: *const $t, lda: usize, b: *mut $t, ldb: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let ka = if side == SIDE_LEFT { m } else { n };
                let (sa, sb) = (stage(a as _, ka, ka, lda, es)?, stage(b as _, m, n, ldb, es)?);
                ok($trsm64(bh, side, uplo, t, diag, dim(m)?, dim(n)?, alpha, sa.dev as _, dim(lda)?, sb.dev as _, dim(ldb)?))?;
                sb.finish()
            }
            fn $trmm(h: cublasXtHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: usize, n: usize, alpha: *const $t, a: *const $t, lda: usize, b: *const $t, ldb: usize, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let ka = if side == SIDE_LEFT { m } else { n };
                let (sa, sb, sc) = (stage(a as _, ka, ka, lda, es)?, stage(b as _, m, n, ldb, es)?, stage(c as _, m, n, ldc, es)?);
                ok($trmm64(bh, side, uplo, t, diag, dim(m)?, dim(n)?, alpha, sa.dev as _, dim(lda)?, sb.dev as _, dim(ldb)?, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
            fn $spmm(h: cublasXtHandle_t, side: c_int, uplo: c_int, m: usize, n: usize, alpha: *const $t, ap: *const $t, b: *const $t, ldb: usize, beta: *const $t, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                if !uplo_ok(uplo) {
                    return Err(CUBLAS_STATUS_INVALID_VALUE);
                }
                let es = std::mem::size_of::<$t>();
                let ka = if side == SIDE_LEFT { m } else { n };
                let full = unpack(ap, ka, uplo)?;
                let (sa, sb, sc) = (stage(full.as_ptr() as _, ka, ka, ka.max(1), es)?, stage(b as _, m, n, ldb, es)?, stage(c as _, m, n, ldc, es)?);
                ok($symm64(bh, side, uplo, dim(m)?, dim(n)?, alpha, sa.dev as _, dim(ka.max(1))?, sb.dev as _, dim(ldb)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
        }
    )*};
}

xt_common! {
    f32: cublasXtSgemm cublasSgemm_v2_64, cublasXtSsymm cublasSsymm_v2_64, cublasXtSsyrk cublasSsyrk_v2_64,
        cublasXtSsyr2k cublasSsyr2k_v2_64, cublasXtSsyrkx cublasSsyrkx_64, cublasXtStrsm cublasStrsm_v2_64,
        cublasXtStrmm cublasStrmm_v2_64, cublasXtSspmm;
    f64: cublasXtDgemm cublasDgemm_v2_64, cublasXtDsymm cublasDsymm_v2_64, cublasXtDsyrk cublasDsyrk_v2_64,
        cublasXtDsyr2k cublasDsyr2k_v2_64, cublasXtDsyrkx cublasDsyrkx_64, cublasXtDtrsm cublasDtrsm_v2_64,
        cublasXtDtrmm cublasDtrmm_v2_64, cublasXtDspmm;
    Cx<f32>: cublasXtCgemm cublasCgemm_v2_64, cublasXtCsymm cublasCsymm_v2_64, cublasXtCsyrk cublasCsyrk_v2_64,
        cublasXtCsyr2k cublasCsyr2k_v2_64, cublasXtCsyrkx cublasCsyrkx_64, cublasXtCtrsm cublasCtrsm_v2_64,
        cublasXtCtrmm cublasCtrmm_v2_64, cublasXtCspmm;
    Cx<f64>: cublasXtZgemm cublasZgemm_v2_64, cublasXtZsymm cublasZsymm_v2_64, cublasXtZsyrk cublasZsyrk_v2_64,
        cublasXtZsyr2k cublasZsyr2k_v2_64, cublasXtZsyrkx cublasZsyrkx_64, cublasXtZtrsm cublasZtrsm_v2_64,
        cublasXtZtrmm cublasZtrmm_v2_64, cublasXtZspmm;
}

macro_rules! xt_herm {
    ($($t:ty, $r:ty: $hemm:ident $hemm64:ident, $herk:ident $herk64:ident, $her2k:ident $her2k64:ident,
       $herkx:ident $herkx64:ident;)*) => {$(
        entry! {
            fn $hemm(h: cublasXtHandle_t, side: c_int, uplo: c_int, m: usize, n: usize, alpha: *const $t, a: *const $t, lda: usize, b: *const $t, ldb: usize, beta: *const $t, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let ka = if side == SIDE_LEFT { m } else { n };
                let (sa, sb, sc) = (stage(a as _, ka, ka, lda, es)?, stage(b as _, m, n, ldb, es)?, stage(c as _, m, n, ldc, es)?);
                ok($hemm64(bh, side, uplo, dim(m)?, dim(n)?, alpha, sa.dev as _, dim(lda)?, sb.dev as _, dim(ldb)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
            fn $herk(h: cublasXtHandle_t, uplo: c_int, t: c_int, n: usize, k: usize, alpha: *const $r, a: *const $t, lda: usize, beta: *const $r, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let (ar, ac) = shape(t, n, k);
                let (sa, sc) = (stage(a as _, ar, ac, lda, es)?, stage(c as _, n, n, ldc, es)?);
                ok($herk64(bh, uplo, t, dim(n)?, dim(k)?, alpha, sa.dev as _, dim(lda)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
            fn $her2k(h: cublasXtHandle_t, uplo: c_int, t: c_int, n: usize, k: usize, alpha: *const $t, a: *const $t, lda: usize, b: *const $t, ldb: usize, beta: *const $r, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let (ar, ac) = shape(t, n, k);
                let (sa, sb, sc) = (stage(a as _, ar, ac, lda, es)?, stage(b as _, ar, ac, ldb, es)?, stage(c as _, n, n, ldc, es)?);
                ok($her2k64(bh, uplo, t, dim(n)?, dim(k)?, alpha, sa.dev as _, dim(lda)?, sb.dev as _, dim(ldb)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
            fn $herkx(h: cublasXtHandle_t, uplo: c_int, t: c_int, n: usize, k: usize, alpha: *const $t, a: *const $t, lda: usize, b: *const $t, ldb: usize, beta: *const $r, c: *mut $t, ldc: usize) {
                let bh = xt(h)?;
                let es = std::mem::size_of::<$t>();
                let (ar, ac) = shape(t, n, k);
                let (sa, sb, sc) = (stage(a as _, ar, ac, lda, es)?, stage(b as _, ar, ac, ldb, es)?, stage(c as _, n, n, ldc, es)?);
                ok($herkx64(bh, uplo, t, dim(n)?, dim(k)?, alpha, sa.dev as _, dim(lda)?, sb.dev as _, dim(ldb)?, beta, sc.dev as _, dim(ldc)?))?;
                sc.finish()
            }
        }
    )*};
}

xt_herm! {
    Cx<f32>, f32: cublasXtChemm cublasChemm_v2_64, cublasXtCherk cublasCherk_v2_64, cublasXtCher2k cublasCher2k_v2_64,
        cublasXtCherkx cublasCherkx_64;
    Cx<f64>, f64: cublasXtZhemm cublasZhemm_v2_64, cublasXtZherk cublasZherk_v2_64, cublasXtZher2k cublasZher2k_v2_64,
        cublasXtZherkx cublasZherkx_64;
}

entry! {
    fn cublasXtCreate(h: *mut cublasXtHandle_t) {
        if h.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *h = Box::into_raw(Box::new(XtHandle { blas: internal_handle(), block_dim: 1024, pinning: 0, devices: vec![0] }));
        Ok(())
    }
    fn cublasXtDestroy(h: cublasXtHandle_t) {
        if h.is_null() {
            return Err(CUBLAS_STATUS_NOT_INITIALIZED);
        }
        drop(Box::from_raw(h));
        Ok(())
    }
    fn cublasXtGetNumBoards(nb: c_int, ids: *const c_int, boards: *mut c_int) {
        if nb < 0 || boards.is_null() || (nb > 0 && ids.is_null()) {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *boards = nb;
        Ok(())
    }
    fn cublasXtMaxBoards(boards: *mut c_int) {
        if boards.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *boards = 1;
        Ok(())
    }
    fn cublasXtDeviceSelect(h: cublasXtHandle_t, nb: c_int, ids: *const c_int) {
        let x = h.as_mut().ok_or(CUBLAS_STATUS_NOT_INITIALIZED)?;
        if nb < 1 || ids.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        let ids = std::slice::from_raw_parts(ids, nb as usize);
        // one device: ordinal 0
        if ids.iter().any(|&d| d != 0) {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        x.devices = ids.to_vec();
        Ok(())
    }
    fn cublasXtSetBlockDim(h: cublasXtHandle_t, v: c_int) {
        let x = h.as_mut().ok_or(CUBLAS_STATUS_NOT_INITIALIZED)?;
        if v <= 0 {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        x.block_dim = v;
        Ok(())
    }
    fn cublasXtGetBlockDim(h: cublasXtHandle_t, v: *mut c_int) {
        let x = h.as_ref().ok_or(CUBLAS_STATUS_NOT_INITIALIZED)?;
        if v.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *v = x.block_dim;
        Ok(())
    }
    fn cublasXtSetPinningMemMode(h: cublasXtHandle_t, v: c_int) {
        let x = h.as_mut().ok_or(CUBLAS_STATUS_NOT_INITIALIZED)?;
        // CUBLASXT_PINNING_DISABLED 0, ENABLED 1
        if !(0..=1).contains(&v) {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        x.pinning = v;
        Ok(())
    }
    fn cublasXtGetPinningMemMode(h: cublasXtHandle_t, v: *mut c_int) {
        let x = h.as_ref().ok_or(CUBLAS_STATUS_NOT_INITIALIZED)?;
        if v.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *v = x.pinning;
        Ok(())
    }
    fn cublasXtSetCpuRoutine(h: cublasXtHandle_t, op: c_int, t: c_int, f: *mut c_void) {
        let _ = (f, h.as_ref().ok_or(CUBLAS_STATUS_NOT_INITIALIZED)?);
        // cublasXtBlasOp_t GEMM 0 .. TRMM 11, cublasXtOpType_t FLOAT 0 .. DOUBLECOMPLEX 3
        if !(0..12).contains(&op) || !(0..4).contains(&t) {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        Ok(())
    }
    fn cublasXtSetCpuRatio(h: cublasXtHandle_t, op: c_int, t: c_int, ratio: f32) {
        let _ = h.as_ref().ok_or(CUBLAS_STATUS_NOT_INITIALIZED)?;
        if !(0..12).contains(&op) || !(0..4).contains(&t) || !(0.0..=1.0).contains(&ratio) {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        Ok(())
    }
}
