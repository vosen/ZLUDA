//! The rest of cusolverDn's generic and helper API, on the routines of src/solver/extra.rs:
//!
//! * cusolverDnXsygvd, Xsygvdx and XsygvStridedBatched (the 64-bit generalized eigensolvers: A, B and the compute
//!   type of one data type, W its real type);
//! * the iterative-refinement API of IRSParams / IRSInfos objects and cusolverDnIRSXgesv / IRSXgels: the main
//!   precision picks the data type, solved directly as the <t1><t2>gesv / gels routines are (0 iterations; the
//!   residual history, when requested, has no entries);
//! * {S,D,C,Z}laswp, the row interchanges of LAPACK's laswp (current LAPACK's ipiv indexing for incx < 0), on the
//!   host;
//! * Set/GetDeterministicMode and Set/GetMathMode (kept on the handle: every result here is deterministic and in
//!   the data's precision), and the logger's functions (nothing is logged).

use super::*;

// ------------------------------------------------------------------------------- 64-bit generalized eigensolvers

unsafe fn xsygvd<F: Field>(h: cusolverDnHandle_t, itype: c_int, jobz: c_int, uplo: c_int, n: i64, a: *mut c_void,
                           lda: i64, b: *mut c_void, ldb: i64, w: *mut c_void, inf: *mut c_int) -> R {
    let mut o = JOpts::default();
    let r = sygv::<F>(hd(h)?, itype, jobz, uplo, i32of(n)?, a as u64, i32of(lda)?, b as u64, i32of(ldb)?, w as u64,
                      &mut o)?;
    info(inf, r)
}

/// batch problems, A, B and W `sa`, `sb`, `sw` elements apart; info has one entry per problem
unsafe fn xsygv_batched<F: Field>(h: cusolverDnHandle_t, itype: c_int, jobz: c_int, uplo: c_int, n: i64,
                                  a: *mut c_void, lda: i64, sa: i64, b: *mut c_void, ldb: i64, sb: i64,
                                  w: *mut c_void, sw: i64, inf: *mut c_int, batch: i64) -> R {
    let hh = hd(h)?;
    let (nn, la, lb) = (i32of(n)?, i32of(lda)?, i32of(ldb)?);
    if batch < 0 || sa < lda * n || sb < ldb * n || sw < n {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (e, r) = (esz::<F>(), std::mem::size_of::<F::E>() as u64);
    for i in 0..batch as u64 {
        let mut o = JOpts::default();
        let ai = a as u64 + i * sa as u64 * e;
        let bi = b as u64 + i * sb as u64 * e;
        let wi = w as u64 + i * sw as u64 * r;
        let v = sygv::<F>(hh, itype, jobz, uplo, nn, ai, la, bi, lb, wi, &mut o)?;
        if !inf.is_null() {
            info(inf.add(i as usize), v)?;
        }
    }
    Ok(())
}

unsafe fn xsygvdx<F: Field>(h: cusolverDnHandle_t, itype: c_int, jobz: c_int, range: c_int, uplo: c_int, n: i64,
                            a: *mut c_void, lda: i64, b: *mut c_void, ldb: i64, vl: *const c_void, vu: *const c_void,
                            il: i64, iu: i64, meig: *mut i64, w: *mut c_void, inf: *mut c_int) -> R {
    if !(1..=3).contains(&itype) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    // vl and vu: host values of W's (real) type
    let rd = |p: *const c_void| -> f64 {
        if std::mem::size_of::<F::E>() == 4 {
            *(p as *const f32) as f64
        } else {
            *(p as *const f64)
        }
    };
    let (vl, vu) = if range == RANGE_V {
        if vl.is_null() || vu.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        (rd(vl), rd(vu))
    } else {
        (0.0, 0.0)
    };
    let m = evx_entry::<F>(h, itype, jobz, range, uplo, i32of(n)?, a, i32of(lda)?, b, i32of(ldb)?, vl, vu, il, iu, w,
                           inf)?;
    meig_out(meig, m as i64)
}

/// A, B and the compute type alike, W of their real type
fn gv_types(ta: c_int, tb: c_int, tw: c_int, tc: c_int) -> R {
    if tb != ta || tc != ta || tw != real_of(ta) {
        return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
    }
    Ok(())
}

entry! {
    fn cusolverDnXsygvd_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _itype: c_int, _jobz: c_int,
                                   _uplo: c_int, n: i64, _ta: c_int, _a: *const c_void, _lda: i64, _tb: c_int,
                                   _b: *const c_void, _ldb: i64, _tw: c_int, _w: *const c_void, _tc: c_int,
                                   dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXsygvd(h: cusolverDnHandle_t, _p: cusolverDnParams_t, itype: c_int, jobz: c_int, uplo: c_int, n: i64,
                        ta: c_int, a: *mut c_void, lda: i64, tb: c_int, b: *mut c_void, ldb: i64, tw: c_int,
                        w: *mut c_void, tc: c_int, _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize,
                        inf: *mut c_int) {
        gv_types(ta, tb, tw, tc)?;
        by_field!(ta, xsygvd, h, itype, jobz, uplo, n, a, lda, b, ldb, w, inf)
    }
    fn cusolverDnXsygvdx_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _itype: c_int, _jobz: c_int,
                                    _uplo: c_int, n: i64, _ta: c_int, _a: *const c_void, _lda: i64, _tb: c_int,
                                    _b: *const c_void, _ldb: i64, _vl: *const c_void, _vu: *const c_void, _il: i64,
                                    _iu: i64, _meig: *mut i64, _tw: c_int, _w: *const c_void, _tc: c_int,
                                    dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXsygvdx(h: cusolverDnHandle_t, _p: cusolverDnParams_t, itype: c_int, jobz: c_int, range: c_int,
                         uplo: c_int, n: i64, ta: c_int, a: *mut c_void, lda: i64, tb: c_int, b: *mut c_void, ldb: i64,
                         vl: *const c_void, vu: *const c_void, il: i64, iu: i64, meig: *mut i64, tw: c_int,
                         w: *mut c_void, tc: c_int, _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize,
                         inf: *mut c_int) {
        gv_types(ta, tb, tw, tc)?;
        by_field!(ta, xsygvdx, h, itype, jobz, range, uplo, n, a, lda, b, ldb, vl, vu, il, iu, meig, w, inf)
    }
    fn cusolverDnXsygvStridedBatched_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _itype: c_int,
                                                _jobz: c_int, _uplo: c_int, n: i64, _ta: c_int, _a: *const c_void,
                                                _lda: i64, _sa: i64, _tb: c_int, _b: *const c_void, _ldb: i64,
                                                _sb: i64, _tw: c_int, _w: *const c_void, _sw: i64, _tc: c_int,
                                                _batch: i64, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXsygvStridedBatched(h: cusolverDnHandle_t, _p: cusolverDnParams_t, itype: c_int, jobz: c_int,
                                     uplo: c_int, n: i64, ta: c_int, a: *mut c_void, lda: i64, sa: i64, tb: c_int,
                                     b: *mut c_void, ldb: i64, sb: i64, tw: c_int, w: *mut c_void, sw: i64, tc: c_int,
                                     batch: i64, _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize,
                                     inf: *mut c_int) {
        gv_types(ta, tb, tw, tc)?;
        by_field!(ta, xsygv_batched, h, itype, jobz, uplo, n, a, lda, sa, b, ldb, sb, w, sw, inf, batch)
    }
}

// --------------------------------------------------------------------------- iterative refinement: IRS objects

// ABI values (numbers only, no declarations copied; see zluda_metal/PROVENANCE.md). The status values
// match CuPy's hand-written table (MIT, cupy_backends/cuda/libs/cusolver.pyx); every value matches
// nvmath-python's open-source bindings (Apache-2.0, nvmath/bindings/cycusolver.pxd) and CUDA.jl's (MIT,
// lib/cusolver/src/libcusolver.jl). No NVIDIA header was read.
const IRS_PARAMS_NOT_INITIALIZED: cusolverStatus_t = 12;
const IRS_PARAMS_INVALID_PREC: cusolverStatus_t = 14;
const IRS_PARAMS_INVALID_REFINE: cusolverStatus_t = 15;
const IRS_PARAMS_INVALID_MAXITER: cusolverStatus_t = 16;
const IRS_INFOS_NOT_INITIALIZED: cusolverStatus_t = 25;

// cusolverPrecType_t
const PREC_R_8I: c_int = 1201;
const PREC_R_64F: c_int = 1203;
const PREC_R_32F: c_int = 1204;
const PREC_C_64F: c_int = 1213;
const PREC_C_32F: c_int = 1214;
const PREC_C_AP: c_int = 1218;
// cusolverIRSRefinement_t: NOT_SET .. GMRES_NOPCOND
const REFINE_NOT_SET: c_int = 1100;
const REFINE_LAST: c_int = 1106;

/// cusolverDnIRSParams_t
pub struct IrsParams {
    main: c_int,
    lowest: c_int,
    refine: c_int,
    tol: f64,
    tol_inner: f64,
    maxiters: c_int,
    maxiters_inner: c_int,
    fallback: bool,
}
pub type cusolverDnIRSParams_t = *mut IrsParams;

/// cusolverDnIRSInfos_t: what the last solve did
pub struct IrsInfos {
    niters: c_int,
    outer: c_int,
    maxiters: c_int,
    residual: bool,
    /// the residual history (requested before the solve): no entries, the solve being direct
    history: Vec<f64>,
}
pub type cusolverDnIRSInfos_t = *mut IrsInfos;

unsafe fn pr<'a>(p: cusolverDnIRSParams_t) -> R<&'a mut IrsParams> {
    p.as_mut().ok_or(IRS_PARAMS_NOT_INITIALIZED)
}

unsafe fn inf_of<'a>(p: cusolverDnIRSInfos_t) -> R<&'a mut IrsInfos> {
    p.as_mut().ok_or(IRS_INFOS_NOT_INITIALIZED)
}

fn prec_ok(p: c_int) -> R {
    if (PREC_R_8I..=1208).contains(&p) || (1211..=PREC_C_AP).contains(&p) {
        Ok(())
    } else {
        Err(IRS_PARAMS_INVALID_PREC)
    }
}

unsafe fn out<T>(p: *mut T, v: T) -> R {
    if p.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    *p = v;
    Ok(())
}

/// the main precision's data type (real or complex, single or double) and that the settings are usable: the main
/// precision and the refinement solver set, the lowest precision (when set) of the same domain
fn irs_type(p: &IrsParams) -> R<c_int> {
    if p.refine == REFINE_NOT_SET {
        return Err(IRS_PARAMS_NOT_INITIALIZED);
    }
    let t = match p.main {
        PREC_R_32F => CUDA_R_32F,
        PREC_R_64F => CUDA_R_64F,
        PREC_C_32F => complex::CUDA_C_32F,
        PREC_C_64F => complex::CUDA_C_64F,
        0 => return Err(IRS_PARAMS_NOT_INITIALIZED),
        _ => return Err(IRS_PARAMS_INVALID_PREC),
    };
    let cx = |q: c_int| q >= 1211;
    if p.lowest != 0 && cx(p.lowest) != cx(p.main) {
        return Err(IRS_PARAMS_INVALID_PREC);
    }
    Ok(t)
}

unsafe fn irs_done(infos: cusolverDnIRSInfos_t, p: &IrsParams, it: *mut c_int) -> R {
    if !it.is_null() {
        *it = 0;
    }
    if let Some(i) = infos.as_mut() {
        i.niters = 0;
        i.outer = 0;
        i.maxiters = p.maxiters;
        if i.residual {
            i.history = vec![0.0; 2 * (p.maxiters.max(0) as usize + 1)];
        }
    }
    Ok(())
}

unsafe fn irs_gesv<F: Field>(h: cusolverDnHandle_t, n: c_int, nrhs: c_int, a: *mut c_void, lda: c_int,
                             b: *mut c_void, ldb: c_int, x: *mut c_void, ldx: c_int, inf: *mut c_int) -> R {
    gesv::<F>(h, n, nrhs, a, lda, std::ptr::null_mut(), b, ldb, x, ldx, std::ptr::null_mut(), inf)
}

unsafe fn irs_gels<F: Field>(h: cusolverDnHandle_t, m: c_int, n: c_int, nrhs: c_int, a: *mut c_void, lda: c_int,
                             b: *mut c_void, ldb: c_int, x: *mut c_void, ldx: c_int, inf: *mut c_int) -> R {
    gels::<F>(h, m, n, nrhs, a, lda, b, ldb, x, ldx, std::ptr::null_mut(), inf)
}

entry! {
    fn cusolverDnIRSParamsCreate(p: *mut cusolverDnIRSParams_t) {
        out(p, Box::into_raw(Box::new(IrsParams { main: 0, lowest: 0, refine: REFINE_NOT_SET, tol: 0.0,
                                                  tol_inner: 1e-4, maxiters: 50, maxiters_inner: 50,
                                                  fallback: true })))
    }
    fn cusolverDnIRSParamsDestroy(p: cusolverDnIRSParams_t) {
        pr(p)?;
        drop(Box::from_raw(p));
        Ok(())
    }
    fn cusolverDnIRSParamsSetRefinementSolver(p: cusolverDnIRSParams_t, r: c_int) {
        if !(REFINE_NOT_SET..=REFINE_LAST).contains(&r) {
            return Err(IRS_PARAMS_INVALID_REFINE);
        }
        pr(p)?.refine = r;
        Ok(())
    }
    fn cusolverDnIRSParamsSetSolverMainPrecision(p: cusolverDnIRSParams_t, v: c_int) {
        prec_ok(v)?;
        pr(p)?.main = v;
        Ok(())
    }
    fn cusolverDnIRSParamsSetSolverLowestPrecision(p: cusolverDnIRSParams_t, v: c_int) {
        prec_ok(v)?;
        pr(p)?.lowest = v;
        Ok(())
    }
    fn cusolverDnIRSParamsSetSolverPrecisions(p: cusolverDnIRSParams_t, main: c_int, lowest: c_int) {
        prec_ok(main)?;
        prec_ok(lowest)?;
        let q = pr(p)?;
        q.main = main;
        q.lowest = lowest;
        Ok(())
    }
    fn cusolverDnIRSParamsSetTol(p: cusolverDnIRSParams_t, v: f64) {
        pr(p)?.tol = v;
        Ok(())
    }
    fn cusolverDnIRSParamsSetTolInner(p: cusolverDnIRSParams_t, v: f64) {
        pr(p)?.tol_inner = v;
        Ok(())
    }
    fn cusolverDnIRSParamsSetMaxIters(p: cusolverDnIRSParams_t, v: c_int) {
        if v < 0 {
            return Err(IRS_PARAMS_INVALID_MAXITER);
        }
        pr(p)?.maxiters = v;
        Ok(())
    }
    fn cusolverDnIRSParamsSetMaxItersInner(p: cusolverDnIRSParams_t, v: c_int) {
        let q = pr(p)?;
        if v < 0 || v > q.maxiters {
            return Err(IRS_PARAMS_INVALID_MAXITER);
        }
        q.maxiters_inner = v;
        Ok(())
    }
    fn cusolverDnIRSParamsGetMaxIters(p: cusolverDnIRSParams_t, v: *mut c_int) {
        out(v, pr(p)?.maxiters)
    }
    fn cusolverDnIRSParamsEnableFallback(p: cusolverDnIRSParams_t) {
        pr(p)?.fallback = true;
        Ok(())
    }
    fn cusolverDnIRSParamsDisableFallback(p: cusolverDnIRSParams_t) {
        pr(p)?.fallback = false;
        Ok(())
    }
    fn cusolverDnIRSInfosCreate(p: *mut cusolverDnIRSInfos_t) {
        out(p, Box::into_raw(Box::new(IrsInfos { niters: 0, outer: 0, maxiters: 0, residual: false,
                                                 history: Vec::new() })))
    }
    fn cusolverDnIRSInfosDestroy(p: cusolverDnIRSInfos_t) {
        inf_of(p)?;
        drop(Box::from_raw(p));
        Ok(())
    }
    fn cusolverDnIRSInfosGetNiters(p: cusolverDnIRSInfos_t, v: *mut c_int) {
        out(v, inf_of(p)?.niters)
    }
    fn cusolverDnIRSInfosGetOuterNiters(p: cusolverDnIRSInfos_t, v: *mut c_int) {
        out(v, inf_of(p)?.outer)
    }
    fn cusolverDnIRSInfosGetMaxIters(p: cusolverDnIRSInfos_t, v: *mut c_int) {
        out(v, inf_of(p)?.maxiters)
    }
    fn cusolverDnIRSInfosRequestResidual(p: cusolverDnIRSInfos_t) {
        inf_of(p)?.residual = true;
        Ok(())
    }
    fn cusolverDnIRSInfosGetResidualHistory(p: cusolverDnIRSInfos_t, v: *mut *mut c_void) {
        let i = inf_of(p)?;
        if !i.residual {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        out(v, i.history.as_mut_ptr() as *mut c_void)
    }
    fn cusolverDnIRSXgesv_bufferSize(h: cusolverDnHandle_t, p: cusolverDnIRSParams_t, n: c_int, nrhs: c_int,
                                     lw: *mut usize) {
        by_field!(irs_type(pr(p)?)?, irs_bytes, h, n, n, nrhs, lw)
    }
    fn cusolverDnIRSXgels_bufferSize(h: cusolverDnHandle_t, p: cusolverDnIRSParams_t, m: c_int, n: c_int,
                                     nrhs: c_int, lw: *mut usize) {
        by_field!(irs_type(pr(p)?)?, irs_bytes, h, m, n, nrhs, lw)
    }
    fn cusolverDnIRSXgesv(h: cusolverDnHandle_t, p: cusolverDnIRSParams_t, infos: cusolverDnIRSInfos_t, n: c_int,
                          nrhs: c_int, a: *mut c_void, lda: c_int, b: *mut c_void, ldb: c_int, x: *mut c_void,
                          ldx: c_int, _work: *mut c_void, _lw: usize, it: *mut c_int, inf: *mut c_int) {
        let q = pr(p)?;
        let t = irs_type(q)?;
        inf_of(infos)?;
        by_field!(t, irs_gesv, h, n, nrhs, a, lda, b, ldb, x, ldx, inf)?;
        irs_done(infos, q, it)
    }
    fn cusolverDnIRSXgels(h: cusolverDnHandle_t, p: cusolverDnIRSParams_t, infos: cusolverDnIRSInfos_t, m: c_int,
                          n: c_int, nrhs: c_int, a: *mut c_void, lda: c_int, b: *mut c_void, ldb: c_int,
                          x: *mut c_void, ldx: c_int, _work: *mut c_void, _lw: usize, it: *mut c_int,
                          inf: *mut c_int) {
        let q = pr(p)?;
        let t = irs_type(q)?;
        inf_of(infos)?;
        by_field!(t, irs_gels, h, m, n, nrhs, a, lda, b, ldb, x, ldx, inf)?;
        irs_done(infos, q, it)
    }
}

// ------------------------------------------------------------------------------------------------------ laswp

/// LAPACK's laswp: for i = k1 .. k2 (1-based; from k2 down to k1 when incx < 0) swap row i of the n columns with
/// row ipiv(k1 + (i - k1) |incx|)
unsafe fn laswp<F: Field>(h: cusolverDnHandle_t, n: c_int, a: *mut c_void, lda: c_int, k1: c_int, k2: c_int,
                          ipiv: *const c_int, incx: c_int) -> R {
    hd(h)?;
    if n < 0 || lda < 1 || k1 < 1 || k2 < k1 || k2 > lda || ipiv.is_null() || a.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 || incx == 0 {
        return Ok(());
    }
    let (cnt, step) = ((k2 - k1 + 1) as usize, incx.unsigned_abs() as usize);
    let piv: Vec<c_int> = read_slice(ipiv.add((k1 - 1) as usize) as u64, 1 + (cnt - 1) * step)
        .ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    let piv: Vec<usize> = (0..cnt).map(|t| piv[t * step]).map(|p| p as usize).collect();
    if piv.iter().any(|&p| p < 1 || p > lda as usize) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    // the rows that move: up to the largest of k2 and the pivots
    let rows = piv.iter().copied().max().unwrap_or(1).max(k2 as usize);
    let mut v = load::<F>(a as u64, lda, rows as c_int, n)?;
    let k = F::K;
    let mut swap = |i: usize, p: usize| {
        if i != p {
            for j in 0..n as usize {
                for c in 0..k {
                    v.swap(k * (i + j * rows) + c, k * (p + j * rows) + c);
                }
            }
        }
    };
    let order: Box<dyn Iterator<Item = usize>> = if incx > 0 { Box::new(0..cnt) } else { Box::new((0..cnt).rev()) };
    for t in order {
        swap(k1 as usize - 1 + t, piv[t] - 1);
    }
    store::<F>(&v, a as u64, lda, rows as c_int, n)
}

sdcz! {
    cusolverDnSlaswp cusolverDnDlaswp cusolverDnClaswp cusolverDnZlaswp
        (h: cusolverDnHandle_t, n: c_int, a: *mut c_void, lda: c_int, k1: c_int, k2: c_int, ipiv: *const c_int,
         incx: c_int) => laswp(h, n, a, lda, k1, k2, ipiv, incx);
}

// ------------------------------------------------------------------------------- modes and the logger

entry! {
    fn cusolverDnSetDeterministicMode(h: cusolverDnHandle_t, mode: c_int) {
        if !matches!(mode, 1 | 2) {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        hd(h)?.det = mode;
        Ok(())
    }
    fn cusolverDnGetDeterministicMode(h: cusolverDnHandle_t, mode: *mut c_int) {
        out(mode, hd(h)?.det)
    }
    fn cusolverDnSetMathMode(h: cusolverDnHandle_t, mode: c_int) {
        if !matches!(mode, 1 | 2 | 4 | 6) {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        hd(h)?.math = mode;
        Ok(())
    }
    fn cusolverDnGetMathMode(h: cusolverDnHandle_t, mode: *mut c_int) {
        out(mode, hd(h)?.math)
    }
    // the emulation settings: recorded, without effect (nothing is emulated)
    fn cusolverDnSetEmulationStrategy(h: cusolverDnHandle_t, v: c_int) {
        hd(h)?.emu[0] = v;
        Ok(())
    }
    fn cusolverDnGetEmulationStrategy(h: cusolverDnHandle_t, v: *mut c_int) {
        out(v, hd(h)?.emu[0])
    }
    fn cusolverDnSetEmulationSpecialValuesSupport(h: cusolverDnHandle_t, v: c_int) {
        hd(h)?.emu[1] = v;
        Ok(())
    }
    fn cusolverDnGetEmulationSpecialValuesSupport(h: cusolverDnHandle_t, v: *mut c_int) {
        out(v, hd(h)?.emu[1])
    }
    fn cusolverDnSetFixedPointEmulationMantissaControl(h: cusolverDnHandle_t, v: c_int) {
        hd(h)?.emu[2] = v;
        Ok(())
    }
    fn cusolverDnGetFixedPointEmulationMantissaControl(h: cusolverDnHandle_t, v: *mut c_int) {
        out(v, hd(h)?.emu[2])
    }
    fn cusolverDnSetFixedPointEmulationMaxMantissaBitCount(h: cusolverDnHandle_t, v: c_int) {
        if v < 0 {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        hd(h)?.emu[3] = v;
        Ok(())
    }
    fn cusolverDnGetFixedPointEmulationMaxMantissaBitCount(h: cusolverDnHandle_t, v: *mut c_int) {
        out(v, hd(h)?.emu[3])
    }
    fn cusolverDnSetFixedPointEmulationMantissaBitOffset(h: cusolverDnHandle_t, v: c_int) {
        hd(h)?.emu[4] = v;
        Ok(())
    }
    fn cusolverDnGetFixedPointEmulationMantissaBitOffset(h: cusolverDnHandle_t, v: *mut c_int) {
        out(v, hd(h)?.emu[4])
    }
}

/// the logger's functions: nothing is logged (they take no handle and run nothing)
macro_rules! logger {
    ($($name:ident($($a:ident: $t:ty),*);)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($(_: $t),*) -> cusolverStatus_t {
            CUSOLVER_STATUS_SUCCESS
        }
    )*};
}

logger! {
    cusolverDnLoggerSetCallback(cb: *mut c_void);
    cusolverDnLoggerSetFile(f: *mut c_void);
    cusolverDnLoggerOpenFile(path: *const c_char);
    cusolverDnLoggerSetLevel(level: c_int);
    cusolverDnLoggerSetMask(mask: c_int);
    cusolverDnLoggerForceDisable();
}
