//! The rest of cuBLAS's API: the _64 forms of the Ex routines and of the grouped-batched gemms, the mixed-precision
//! batched gemvs (HSH, HSS, TST, TSS: half or bf16 A and x, f32 scalars and arithmetic, y in the data type or f32),
//! RotgEx / RotmEx / RotmgEx, the emulation settings (recorded, without effect: the arithmetic is never emulated),
//! the logger callback (recorded, never called: nothing is logged) and cublasXerbla.
//!
//! A mixed gemv is a GemmEx: y^T (1 x rows) = x^T (1 x inner, leading dimension incx) times op(A)^T, so it runs on
//! the f16 / bf16 gemm kernels with f32 accumulation; increments must be positive there.

use super::*;

// ------------------------------------------------------------------------------------------------ _64 forms

/// the 32-bit forms of a 64-bit grouped batch's per-group arrays (host memory)
unsafe fn groups32(count: i64, sizes: *const i64, arrays: &[*const i64]) -> Result<Vec<Vec<c_int>>, cublasStatus_t> {
    let g = n32(count)?;
    if g < 0 || (g > 0 && sizes.is_null()) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let mut out = Vec::with_capacity(arrays.len() + 1);
    for &a in arrays.iter().chain(std::iter::once(&sizes)) {
        if g > 0 && a.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        out.push((0..g as usize).map(|i| n32(*a.add(i))).collect::<Result<Vec<_>, _>>()?);
    }
    Ok(out)
}

entry! {
    fn cublasAsumEx_64(h: cublasHandle_t, n: i64, x: *const c_void, xt: c_int, incx: i64, r: *mut c_void, rt: c_int, et: c_int) {
        ok(cublasAsumEx(h, n32(n)?, x, xt, n32(incx)?, r, rt, et))
    }
    fn cublasAxpyEx_64(h: cublasHandle_t, n: i64, alpha: *const c_void, at: c_int, x: *const c_void, xt: c_int, incx: i64, y: *mut c_void, yt: c_int, incy: i64, et: c_int) {
        ok(cublasAxpyEx(h, n32(n)?, alpha, at, x, xt, n32(incx)?, y, yt, n32(incy)?, et))
    }
    fn cublasCopyEx_64(h: cublasHandle_t, n: i64, x: *const c_void, xt: c_int, incx: i64, y: *mut c_void, yt: c_int, incy: i64) {
        ok(cublasCopyEx(h, n32(n)?, x, xt, n32(incx)?, y, yt, n32(incy)?))
    }
    fn cublasSwapEx_64(h: cublasHandle_t, n: i64, x: *mut c_void, xt: c_int, incx: i64, y: *mut c_void, yt: c_int, incy: i64) {
        ok(cublasSwapEx(h, n32(n)?, x, xt, n32(incx)?, y, yt, n32(incy)?))
    }
    fn cublasDotEx_64(h: cublasHandle_t, n: i64, x: *const c_void, xt: c_int, incx: i64, y: *const c_void, yt: c_int, incy: i64, r: *mut c_void, rt: c_int, et: c_int) {
        ok(cublasDotEx(h, n32(n)?, x, xt, n32(incx)?, y, yt, n32(incy)?, r, rt, et))
    }
    fn cublasDotcEx_64(h: cublasHandle_t, n: i64, x: *const c_void, xt: c_int, incx: i64, y: *const c_void, yt: c_int, incy: i64, r: *mut c_void, rt: c_int, et: c_int) {
        ok(cublasDotcEx(h, n32(n)?, x, xt, n32(incx)?, y, yt, n32(incy)?, r, rt, et))
    }
    fn cublasNrm2Ex_64(h: cublasHandle_t, n: i64, x: *const c_void, xt: c_int, incx: i64, r: *mut c_void, rt: c_int, et: c_int) {
        ok(cublasNrm2Ex(h, n32(n)?, x, xt, n32(incx)?, r, rt, et))
    }
    fn cublasScalEx_64(h: cublasHandle_t, n: i64, alpha: *const c_void, at: c_int, x: *mut c_void, xt: c_int, incx: i64, et: c_int) {
        ok(cublasScalEx(h, n32(n)?, alpha, at, x, xt, n32(incx)?, et))
    }
    fn cublasRotEx_64(h: cublasHandle_t, n: i64, x: *mut c_void, xt: c_int, incx: i64, y: *mut c_void, yt: c_int, incy: i64, c: *const c_void, s: *const c_void, cst: c_int, et: c_int) {
        ok(cublasRotEx(h, n32(n)?, x, xt, n32(incx)?, y, yt, n32(incy)?, c, s, cst, et))
    }
    fn cublasIamaxEx_64(h: cublasHandle_t, n: i64, x: *const c_void, xt: c_int, incx: i64, r: *mut i64) {
        let (n, incx) = (n32(n)?, n32(incx)?);
        check(h)?;
        let mode = (*h).pointer_mode;
        let mut r32: c_int = 0;
        (*h).pointer_mode = 0;
        let st = cublasIamaxEx(h, n, x, xt, incx, &mut r32);
        (*h).pointer_mode = mode;
        ok(st)?;
        result(h, r, r32 as i64)
    }
    fn cublasIaminEx_64(h: cublasHandle_t, n: i64, x: *const c_void, xt: c_int, incx: i64, r: *mut i64) {
        let (n, incx) = (n32(n)?, n32(incx)?);
        check(h)?;
        let mode = (*h).pointer_mode;
        let mut r32: c_int = 0;
        (*h).pointer_mode = 0;
        let st = cublasIaminEx(h, n, x, xt, incx, &mut r32);
        (*h).pointer_mode = mode;
        ok(st)?;
        result(h, r, r32 as i64)
    }
    fn cublasSgemmEx_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const f32, a: *const c_void, at: c_int, lda: i64, b: *const c_void, bt: c_int, ldb: i64, beta: *const f32, c: *mut c_void, ct: c_int, ldc: i64) {
        ok(cublasSgemmEx(h, ta, tb, n32(m)?, n32(n)?, n32(k)?, alpha, a, at, n32(lda)?, b, bt, n32(ldb)?, beta, c, ct, n32(ldc)?))
    }
    fn cublasCgemmEx_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f32>, a: *const c_void, at: c_int, lda: i64, b: *const c_void, bt: c_int, ldb: i64, beta: *const Cx<f32>, c: *mut c_void, ct: c_int, ldc: i64) {
        ok(cublasCgemmEx(h, ta, tb, n32(m)?, n32(n)?, n32(k)?, alpha, a, at, n32(lda)?, b, bt, n32(ldb)?, beta, c, ct, n32(ldc)?))
    }
    fn cublasCgemm3mEx_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f32>, a: *const c_void, at: c_int, lda: i64, b: *const c_void, bt: c_int, ldb: i64, beta: *const Cx<f32>, c: *mut c_void, ct: c_int, ldc: i64) {
        ok(cublasCgemmEx(h, ta, tb, n32(m)?, n32(n)?, n32(k)?, alpha, a, at, n32(lda)?, b, bt, n32(ldb)?, beta, c, ct, n32(ldc)?))
    }
    fn cublasCgemm3mBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f32>, a: *const *const Cx<f32>, lda: i64, b: *const *const Cx<f32>, ldb: i64, beta: *const Cx<f32>, c: *const *mut Cx<f32>, ldc: i64, batch: i64) {
        ok(cublasCgemmBatched(h, ta, tb, n32(m)?, n32(n)?, n32(k)?, alpha, a, n32(lda)?, b, n32(ldb)?, beta, c, n32(ldc)?, n32(batch)?))
    }
    fn cublasCgemm3mStridedBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, sa: i64, b: *const Cx<f32>, ldb: i64, sb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: i64, sc: i64, batch: i64) {
        ok(cublasCgemmStridedBatched(h, ta, tb, n32(m)?, n32(n)?, n32(k)?, alpha, a, n32(lda)?, sa, b, n32(ldb)?, sb, beta, c, n32(ldc)?, sc, n32(batch)?))
    }
    fn cublasCherkEx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f32, a: *const c_void, at: c_int, lda: i64, beta: *const f32, c: *mut c_void, ct: c_int, ldc: i64) {
        ok(cublasCherkEx(h, uplo, t, n32(n)?, n32(k)?, alpha, a, at, n32(lda)?, beta, c, ct, n32(ldc)?))
    }
    fn cublasCherk3mEx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f32, a: *const c_void, at: c_int, lda: i64, beta: *const f32, c: *mut c_void, ct: c_int, ldc: i64) {
        ok(cublasCherkEx(h, uplo, t, n32(n)?, n32(k)?, alpha, a, at, n32(lda)?, beta, c, ct, n32(ldc)?))
    }
    fn cublasCsyrkEx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f32>, a: *const c_void, at: c_int, lda: i64, beta: *const Cx<f32>, c: *mut c_void, ct: c_int, ldc: i64) {
        ok(cublasCsyrkEx(h, uplo, t, n32(n)?, n32(k)?, alpha, a, at, n32(lda)?, beta, c, ct, n32(ldc)?))
    }
    fn cublasCsyrk3mEx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f32>, a: *const c_void, at: c_int, lda: i64, beta: *const Cx<f32>, c: *mut c_void, ct: c_int, ldc: i64) {
        ok(cublasCsyrkEx(h, uplo, t, n32(n)?, n32(k)?, alpha, a, at, n32(lda)?, beta, c, ct, n32(ldc)?))
    }
    fn cublasHgemmBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const u16, a: *const *const u16, lda: i64, b: *const *const u16, ldb: i64, beta: *const u16, c: *const *mut u16, ldc: i64, batch: i64) {
        ok(cublasHgemmBatched(h, ta, tb, n32(m)?, n32(n)?, n32(k)?, alpha, a, n32(lda)?, b, n32(ldb)?, beta, c, n32(ldc)?, n32(batch)?))
    }
    fn cublasSgemmGroupedBatched_64(h: cublasHandle_t, ta: *const c_int, tb: *const c_int, m: *const i64, n: *const i64, k: *const i64, alpha: *const f32, a: *const *const f32, lda: *const i64, b: *const *const f32, ldb: *const i64, beta: *const f32, c: *const *mut f32, ldc: *const i64, groups: i64, sizes: *const i64) {
        let v = groups32(groups, sizes, &[m, n, k, lda, ldb, ldc])?;
        ok(cublasSgemmGroupedBatched(h, ta, tb, v[0].as_ptr(), v[1].as_ptr(), v[2].as_ptr(), alpha, a, v[3].as_ptr(), b, v[4].as_ptr(), beta, c, v[5].as_ptr(), groups as c_int, v[6].as_ptr()))
    }
    fn cublasDgemmGroupedBatched_64(h: cublasHandle_t, ta: *const c_int, tb: *const c_int, m: *const i64, n: *const i64, k: *const i64, alpha: *const f64, a: *const *const f64, lda: *const i64, b: *const *const f64, ldb: *const i64, beta: *const f64, c: *const *mut f64, ldc: *const i64, groups: i64, sizes: *const i64) {
        let v = groups32(groups, sizes, &[m, n, k, lda, ldb, ldc])?;
        ok(cublasDgemmGroupedBatched(h, ta, tb, v[0].as_ptr(), v[1].as_ptr(), v[2].as_ptr(), alpha, a, v[3].as_ptr(), b, v[4].as_ptr(), beta, c, v[5].as_ptr(), groups as c_int, v[6].as_ptr()))
    }
    fn cublasGemmGroupedBatchedEx_64(h: cublasHandle_t, ta: *const c_int, tb: *const c_int, m: *const i64, n: *const i64, k: *const i64, alpha: *const c_void, a: *const *const c_void, at: c_int, lda: *const i64, b: *const *const c_void, bt: c_int, ldb: *const i64, beta: *const c_void, c: *const *mut c_void, ct: c_int, ldc: *const i64, groups: i64, sizes: *const i64, compute: c_int) {
        let v = groups32(groups, sizes, &[m, n, k, lda, ldb, ldc])?;
        ok(cublasGemmGroupedBatchedEx(h, ta, tb, v[0].as_ptr(), v[1].as_ptr(), v[2].as_ptr(), alpha, a, at, v[3].as_ptr(), b, bt, v[4].as_ptr(), beta, c, ct, v[5].as_ptr(), groups as c_int, v[6].as_ptr(), compute))
    }
}

// ------------------------------------------------------------------------------------------------ mixed gemv

/// y := alpha op(A) x + beta y as the GemmEx y^T = x^T op(A)^T, strided (`ptrs` None) or over pointer arrays
#[allow(clippy::too_many_arguments)]
unsafe fn gemv_mixed(h: cublasHandle_t, dt: c_int, yt: c_int, t: c_int, m: c_int, n: c_int, alpha: *const f32,
                     a: u64, lda: c_int, sa: i64, x: u64, incx: c_int, sx: i64, beta: *const f32, y: u64, incy: c_int,
                     sy: i64, batch: c_int, arrays: bool) -> R {
    check(h)?;
    if !matches!(t, OP_N | OP_T | OP_C) || m < 0 || n < 0 || batch < 0 || lda < m.max(1) || incx == 0 || incy == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if incx < 0 || incy < 0 {
        return Err(fail("mixed-precision gemvBatched with a negative increment", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    let (rows, inner) = if t == OP_N { (m, n) } else { (n, m) };
    if rows == 0 || batch == 0 {
        return Ok(());
    }
    let tb = if t == OP_N { OP_T } else { OP_N };
    // CUBLAS_COMPUTE_32F: f32 scalars and accumulation
    let (al, be) = (alpha as *const c_void, beta as *const c_void);
    if arrays {
        ok(cublasGemmBatchedEx(h, OP_N, tb, 1, rows, inner, al, x as _, dt, incx, a as _, dt, lda, be, y as _, yt, incy,
                               batch, 68, -1))
    } else {
        ok(cublasGemmStridedBatchedEx(h, OP_N, tb, 1, rows, inner, al, x as _, dt, incx, sx, a as _, dt, lda, sa, be,
                                      y as _, yt, incy, sy, batch, 68, -1))
    }
}

macro_rules! gemv_mixed_entries {
    ($($b:ident $b64:ident $sb:ident $sb64:ident: $dt:expr, $yt:expr, $y:ty;)*) => {$(
        entry! {
            fn $b(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const *const u16, lda: c_int, x: *const *const u16, incx: c_int, beta: *const f32, y: *const *mut $y, incy: c_int, batch: c_int) {
                gemv_mixed(h, $dt, $yt, t, m, n, alpha, a as u64, lda, 0, x as u64, incx, 0, beta, y as u64, incy, 0, batch, true)
            }
            fn $b64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const f32, a: *const *const u16, lda: i64, x: *const *const u16, incx: i64, beta: *const f32, y: *const *mut $y, incy: i64, batch: i64) {
                gemv_mixed(h, $dt, $yt, t, n32(m)?, n32(n)?, alpha, a as u64, n32(lda)?, 0, x as u64, n32(incx)?, 0, beta, y as u64, n32(incy)?, 0, n32(batch)?, true)
            }
            fn $sb(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const u16, lda: c_int, sa: i64, x: *const u16, incx: c_int, sx: i64, beta: *const f32, y: *mut $y, incy: c_int, sy: i64, batch: c_int) {
                gemv_mixed(h, $dt, $yt, t, m, n, alpha, a as u64, lda, sa, x as u64, incx, sx, beta, y as u64, incy, sy, batch, false)
            }
            fn $sb64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const f32, a: *const u16, lda: i64, sa: i64, x: *const u16, incx: i64, sx: i64, beta: *const f32, y: *mut $y, incy: i64, sy: i64, batch: i64) {
                gemv_mixed(h, $dt, $yt, t, n32(m)?, n32(n)?, alpha, a as u64, n32(lda)?, sa, x as u64, n32(incx)?, sx, beta, y as u64, n32(incy)?, sy, n32(batch)?, false)
            }
        }
    )*};
}

gemv_mixed_entries! {
    cublasHSHgemvBatched cublasHSHgemvBatched_64 cublasHSHgemvStridedBatched cublasHSHgemvStridedBatched_64: CUDA_R_16F, CUDA_R_16F, u16;
    cublasHSSgemvBatched cublasHSSgemvBatched_64 cublasHSSgemvStridedBatched cublasHSSgemvStridedBatched_64: CUDA_R_16F, CUDA_R_32F, f32;
    cublasTSTgemvBatched cublasTSTgemvBatched_64 cublasTSTgemvStridedBatched cublasTSTgemvStridedBatched_64: CUDA_R_16BF, CUDA_R_16BF, u16;
    cublasTSSgemvBatched cublasTSSgemvBatched_64 cublasTSSgemvStridedBatched cublasTSSgemvStridedBatched_64: CUDA_R_16BF, CUDA_R_32F, f32;
}

// ------------------------------------------------------------------------------------------------ rotations

/// a real type throughout (rotm, rotmg take no complex data)
fn real_type(name: &str, types: &[c_int]) -> Result<c_int, cublasStatus_t> {
    let t = types[0];
    if types.iter().all(|&x| x == t) && matches!(t, CUDA_R_32F | CUDA_R_64F) {
        Ok(t)
    } else {
        Err(fail(format!("{name}: types {types:?} (only f32 or f64 throughout)"), CUBLAS_STATUS_NOT_SUPPORTED))
    }
}

entry! {
    fn cublasRotgEx(h: cublasHandle_t, a: *mut c_void, b: *mut c_void, abt: c_int, c: *mut c_void, s: *mut c_void, cst: c_int, et: c_int) {
        // c is real; s has a and b's type
        let t = ex_type("cublasRotgEx", &[abt, et])?;
        if cst != t && cst != real_of(t) {
            return Err(fail(format!("cublasRotgEx: c / s type {cst} for data {t}"), CUBLAS_STATUS_NOT_SUPPORTED));
        }
        ok(match t {
            CUDA_R_32F => cublasSrotg_v2(h, a as _, b as _, c as _, s as _),
            CUDA_R_64F => cublasDrotg_v2(h, a as _, b as _, c as _, s as _),
            CUDA_C_32F => cublasCrotg_v2(h, a as _, b as _, c as _, s as _),
            _ => cublasZrotg_v2(h, a as _, b as _, c as _, s as _),
        })
    }
    fn cublasRotmEx(h: cublasHandle_t, n: c_int, x: *mut c_void, xt: c_int, incx: c_int, y: *mut c_void, yt: c_int, incy: c_int, param: *const c_void, pt: c_int, et: c_int) {
        ok(match real_type("cublasRotmEx", &[xt, yt, pt, et])? {
            CUDA_R_32F => cublasSrotm_v2(h, n, x as _, incx, y as _, incy, param as _),
            _ => cublasDrotm_v2(h, n, x as _, incx, y as _, incy, param as _),
        })
    }
    fn cublasRotmEx_64(h: cublasHandle_t, n: i64, x: *mut c_void, xt: c_int, incx: i64, y: *mut c_void, yt: c_int, incy: i64, param: *const c_void, pt: c_int, et: c_int) {
        ok(cublasRotmEx(h, n32(n)?, x, xt, n32(incx)?, y, yt, n32(incy)?, param, pt, et))
    }
    fn cublasRotmgEx(h: cublasHandle_t, d1: *mut c_void, d1t: c_int, d2: *mut c_void, d2t: c_int, x1: *mut c_void, x1t: c_int, y1: *const c_void, y1t: c_int, param: *mut c_void, pt: c_int, et: c_int) {
        ok(match real_type("cublasRotmgEx", &[d1t, d2t, x1t, y1t, pt, et])? {
            CUDA_R_32F => cublasSrotmg_v2(h, d1 as _, d2 as _, x1 as _, y1 as _, param as _),
            _ => cublasDrotmg_v2(h, d1 as _, d2 as _, x1 as _, y1 as _, param as _),
        })
    }
}

// ------------------------------------------------------------------------------------------------ settings

unsafe fn emu_set(h: cublasHandle_t, i: usize, v: i64) -> R {
    check(h)?;
    (*h).emu[i] = v;
    Ok(())
}

unsafe fn emu_get<T: TryFrom<i64>>(h: cublasHandle_t, i: usize, out: *mut T) -> R {
    check(h)?;
    if out.is_null() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    *out = T::try_from((*h).emu[i]).map_err(|_| CUBLAS_STATUS_INTERNAL_ERROR)?;
    Ok(())
}

/// cublasLogCallback: void (*)(const char *)
type LogCallback = Option<unsafe extern "C" fn(*const c_char)>;
static LOG_CALLBACK: Mutex<usize> = Mutex::new(0);

entry! {
    fn cublasSetEmulationStrategy(h: cublasHandle_t, v: c_int) {
        // CUBLAS_EMULATION_STRATEGY_DEFAULT 0, PERFORMANT 1, EAGER 2
        if !(0..=2).contains(&v) {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        emu_set(h, 0, v as i64)
    }
    fn cublasGetEmulationStrategy(h: cublasHandle_t, v: *mut c_int) {
        emu_get(h, 0, v)
    }
    fn cublasSetEmulationSpecialValuesSupport(h: cublasHandle_t, v: c_int) {
        emu_set(h, 1, v as i64)
    }
    fn cublasGetEmulationSpecialValuesSupport(h: cublasHandle_t, v: *mut c_int) {
        emu_get(h, 1, v)
    }
    fn cublasSetFixedPointEmulationMantissaControl(h: cublasHandle_t, v: c_int) {
        emu_set(h, 2, v as i64)
    }
    fn cublasGetFixedPointEmulationMantissaControl(h: cublasHandle_t, v: *mut c_int) {
        emu_get(h, 2, v)
    }
    fn cublasSetFixedPointEmulationMaxMantissaBitCount(h: cublasHandle_t, v: c_int) {
        if v < 0 {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        emu_set(h, 3, v as i64)
    }
    fn cublasGetFixedPointEmulationMaxMantissaBitCount(h: cublasHandle_t, v: *mut c_int) {
        emu_get(h, 3, v)
    }
    fn cublasSetFixedPointEmulationMantissaBitOffset(h: cublasHandle_t, v: c_int) {
        emu_set(h, 4, v as i64)
    }
    fn cublasGetFixedPointEmulationMantissaBitOffset(h: cublasHandle_t, v: *mut c_int) {
        emu_get(h, 4, v)
    }
    fn cublasSetFixedPointEmulationMantissaBitCountPointer(h: cublasHandle_t, p: *mut c_int) {
        emu_set(h, 5, p as usize as i64)
    }
    fn cublasGetFixedPointEmulationMantissaBitCountPointer(h: cublasHandle_t, p: *mut *mut c_int) {
        check(h)?;
        if p.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *p = (*h).emu[5] as usize as *mut c_int;
        Ok(())
    }
    fn cublasSetLoggerCallback(cb: LogCallback) {
        *LOG_CALLBACK.lock().unwrap() = cb.map_or(0, |f| f as usize);
        Ok(())
    }
    fn cublasGetLoggerCallback(cb: *mut LogCallback) {
        if cb.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        let v = *LOG_CALLBACK.lock().unwrap();
        *cb = if v == 0 { None } else { Some(std::mem::transmute::<usize, unsafe extern "C" fn(*const c_char)>(v)) };
        Ok(())
    }
}

/// The reference BLAS error handler's message for parameter `info` of routine `name`
#[no_mangle]
pub unsafe extern "system" fn cublasXerbla(name: *const c_char, info: c_int) {
    let n = if name.is_null() { "?".into() } else { std::ffi::CStr::from_ptr(name).to_string_lossy() };
    eprintln!(" ** On entry to {n} parameter number {info} had an illegal value");
}
