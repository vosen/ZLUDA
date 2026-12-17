//! cuSOLVER and cuBLAS routines built from the factorizations, for real and complex matrices alike:
//!
//! * the generalized symmetric-definite (Hermitian-definite) eigenproblem: sygvd / hegvd and the Jacobi sygvj / hegvj
//!   (types 1: A x = l B x, 2: A B x = l x, 3: B A x = l x), by B's Cholesky factor, the standard problem of
//!   L^-1 A L^-H (types 1) or L^H A L (2, 3), and the eigenvectors transformed back, as LAPACK's sygv;
//! * potri, the inverse from a Cholesky factor;
//! * the iterative-refinement solvers' API (cusolverDn<t1><t2>gesv / gels: LU and least squares), solved directly
//!   in the precision of the data (t1): the result is what refinement converges to, with 0 iterations reported;
//! * cuBLAS's gelsBatched (least squares by QR) and the complex geqrfBatched.

use super::*;
use crate::blas::Cx;
use std::marker::PhantomData;

/// The operations the routines need, for real (Re) and complex (Co) elements. Pointers are device addresses,
/// matrices column-major; `H` is the conjugate transpose's op.
pub(super) trait Field {
    type E: Elem;
    /// reals per element
    const K: usize;
    const H: c_int;
    unsafe fn gemm(bh: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, b: u64,
                   ldb: c_int, c: u64, ldc: c_int) -> R;
    /// B := op(A)^-1 B (left) or B op(A)^-1 (right), non-unit
    unsafe fn trsm(bh: cublasHandle_t, side: c_int, uplo: c_int, trans: c_int, m: c_int, n: c_int, a: u64, lda: c_int,
                   b: u64, ldb: c_int) -> R;
    unsafe fn potrf(h: &mut Handle, uplo: c_int, n: c_int, a: u64, lda: c_int) -> R<c_int>;
    unsafe fn eig(bh: cublasHandle_t, jobz: c_int, n: c_int, a: u64, lda: c_int, w: u64, o: &mut JOpts) -> R;
    unsafe fn getrf(bh: cublasHandle_t, n: c_int, a: u64, lda: c_int) -> R<(Vec<i32>, c_int)>;
    unsafe fn getrs(bh: cublasHandle_t, n: c_int, nrhs: c_int, a: u64, lda: c_int, piv: &[i32], b: u64, ldb: c_int) -> R;
    unsafe fn geqrf(bh: cublasHandle_t, m: c_int, n: c_int, a: u64, lda: c_int, tau: u64) -> R;
    /// C (m x n) := Q^H C, Q from geqrf's k reflectors in A
    unsafe fn qh(h: &mut Handle, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, tau: u64, c: u64, ldc: c_int) -> R;
}

pub(super) struct Re<T>(PhantomData<T>);
pub(super) struct Co<T>(PhantomData<T>);

impl<T: Elem> Field for Re<T> {
    type E = T;
    const K: usize = 1;
    const H: c_int = OP_T;
    unsafe fn gemm(bh: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, b: u64,
                   ldb: c_int, c: u64, ldc: c_int) -> R {
        let (one, zero) = (T::from_f64(1.0), T::from_f64(0.0));
        bl(blas::gemm::<T>(bh, ta, tb, m, n, k, &one, a as *const T, lda, 0, b as *const T, ldb, 0, &zero, c as *mut T,
                           ldc, 0, 1))
    }
    unsafe fn trsm(bh: cublasHandle_t, side: c_int, uplo: c_int, trans: c_int, m: c_int, n: c_int, a: u64, lda: c_int,
                   b: u64, ldb: c_int) -> R {
        let one = T::from_f64(1.0);
        bl(blas::trsm::<T>(bh, side, uplo, trans, NON_UNIT, m, n, &one, a as *const T, lda, b as *mut T, ldb))
    }
    unsafe fn potrf(h: &mut Handle, uplo: c_int, n: c_int, a: u64, lda: c_int) -> R<c_int> {
        super::potrf::<T>(h, uplo, n, a as *mut T, lda)
    }
    unsafe fn eig(bh: cublasHandle_t, jobz: c_int, n: c_int, a: u64, lda: c_int, w: u64, o: &mut JOpts) -> R {
        syevd_opts::<T>(bh, jobz, LOWER, n, a as *mut T, lda, w as *mut T, o)
    }
    unsafe fn getrf(bh: cublasHandle_t, n: c_int, a: u64, lda: c_int) -> R<(Vec<i32>, c_int)> {
        super::getrf::<T>(bh, n, n, a as *mut T, lda, true)
    }
    unsafe fn getrs(bh: cublasHandle_t, n: c_int, nrhs: c_int, a: u64, lda: c_int, piv: &[i32], b: u64, ldb: c_int) -> R {
        super::getrs::<T>(bh, OP_N, n, nrhs, a as *const T, lda, Some(piv), b as *mut T, ldb)
    }
    unsafe fn geqrf(bh: cublasHandle_t, m: c_int, n: c_int, a: u64, lda: c_int, tau: u64) -> R {
        super::geqrf::<T>(bh, m, n, a as *mut T, lda, tau as *mut T)
    }
    unsafe fn qh(h: &mut Handle, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, tau: u64, c: u64, ldc: c_int) -> R {
        ormqr::<T>(h, LEFT, OP_T, m, n, k, a as *const T, lda, tau as *const T, c as *mut T, ldc, false)
    }
}

impl<T: complex::CElem> Field for Co<T> {
    type E = T;
    const K: usize = 2;
    const H: c_int = OP_C;
    unsafe fn gemm(bh: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, b: u64,
                   ldb: c_int, c: u64, ldc: c_int) -> R {
        let (one, zero): (Cx<T>, Cx<T>) = ([T::from_f64(1.0), T::from_f64(0.0)], [T::from_f64(0.0), T::from_f64(0.0)]);
        bl(blas::cgemm::<T>(bh, ta, tb, m, n, k, &one, a, lda, 0, b, ldb, 0, &zero, c, ldc, 0, 1))
    }
    unsafe fn trsm(bh: cublasHandle_t, side: c_int, uplo: c_int, trans: c_int, m: c_int, n: c_int, a: u64, lda: c_int,
                   b: u64, ldb: c_int) -> R {
        let one: Cx<T> = [T::from_f64(1.0), T::from_f64(0.0)];
        bl(blas::ctrsm::<T>(bh, side, uplo, trans, NON_UNIT, m, n, &one, a, lda, b, ldb))
    }
    unsafe fn potrf(h: &mut Handle, uplo: c_int, n: c_int, a: u64, lda: c_int) -> R<c_int> {
        complex::potrf::<T>(h, uplo, n, a, lda)
    }
    unsafe fn eig(bh: cublasHandle_t, jobz: c_int, n: c_int, a: u64, lda: c_int, w: u64, o: &mut JOpts) -> R {
        complex::heev::<T>(bh, jobz, LOWER, n, a, lda, w, o)
    }
    unsafe fn getrf(bh: cublasHandle_t, n: c_int, a: u64, lda: c_int) -> R<(Vec<i32>, c_int)> {
        complex::getrf::<T>(bh, n, n, a, lda, true)
    }
    unsafe fn getrs(bh: cublasHandle_t, n: c_int, nrhs: c_int, a: u64, lda: c_int, piv: &[i32], b: u64, ldb: c_int) -> R {
        complex::getrs::<T>(bh, OP_N, n, nrhs, a, lda, Some(piv), b, ldb)
    }
    unsafe fn geqrf(bh: cublasHandle_t, m: c_int, n: c_int, a: u64, lda: c_int, tau: u64) -> R {
        complex::geqrf::<T>(bh, m, n, a, lda, tau)
    }
    unsafe fn qh(h: &mut Handle, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, tau: u64, c: u64, ldc: c_int) -> R {
        complex::unmqr::<T>(h, LEFT, OP_C, m, n, k, a, lda, tau, c, ldc)
    }
}

fn esz<F: Field>() -> u64 {
    (F::K * std::mem::size_of::<F::E>()) as u64
}

/// A(i, j)'s address
fn addr<F: Field>(a: u64, lda: c_int, i: c_int, j: c_int) -> u64 {
    a + (i as u64 + j as u64 * lda as u64) * esz::<F>()
}

/// the m x n matrix at a (lda) as f64s, K per element, column-major with leading dimension m
unsafe fn load<F: Field>(a: u64, lda: c_int, m: c_int, n: c_int) -> R<Vec<f64>> {
    let mut v = Vec::with_capacity(F::K * (m * n) as usize);
    for j in 0..n {
        let col: Vec<F::E> = read_slice(addr::<F>(a, lda, 0, j), F::K * m as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        v.extend(col.iter().map(|x| x.to_f64()));
    }
    Ok(v)
}

unsafe fn store<F: Field>(v: &[f64], a: u64, lda: c_int, m: c_int, n: c_int) -> R {
    let k = F::K * m as usize;
    for j in 0..n as usize {
        let col: Vec<F::E> = v[j * k..(j + 1) * k].iter().map(|&x| F::E::from_f64(x)).collect();
        write_slice(addr::<F>(a, lda, 0, j as c_int), &col).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    }
    Ok(())
}

/// an m x n copy of the matrix at a (lda) in new device memory (leading dimension m)
unsafe fn copy<F: Field>(a: u64, lda: c_int, m: c_int, n: c_int) -> R<Tmp> {
    let t = tmp(((m * n).max(1) as u64) * esz::<F>())?;
    copy_to::<F>(a, lda, t.0, m, m, n)?;
    Ok(t)
}

unsafe fn copy_to<F: Field>(a: u64, lda: c_int, dst: u64, ldd: c_int, m: c_int, n: c_int) -> R {
    let bytes = m as usize * esz::<F>() as usize;
    for j in 0..n {
        let col: Vec<u8> = read_slice(addr::<F>(a, lda, 0, j), bytes).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        write_slice(addr::<F>(dst, ldd, 0, j), &col).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    }
    Ok(())
}

/// The n x n matrix of `uplo`'s triangle of A completed (Hermitian; tri: the other triangle zero instead), as a
/// new device matrix of leading dimension n. The diagonal's imaginary parts are dropped when Hermitian.
unsafe fn full<F: Field>(a: u64, lda: c_int, n: c_int, uplo: c_int, tri: bool) -> R<Tmp> {
    let v = load::<F>(a, lda, n, n)?;
    let (k, nu) = (F::K, n as usize);
    let mut f = vec![0.0; k * nu * nu];
    for j in 0..nu {
        for i in 0..nu {
            let mine = if uplo == LOWER { i >= j } else { i <= j };
            let at = k * (i + j * nu);
            if mine {
                f[at..at + k].copy_from_slice(&v[at..at + k]);
                if i == j && k == 2 && !tri {
                    f[at + 1] = 0.0;
                }
            } else if !tri {
                let src = k * (j + i * nu);
                f[at] = v[src];
                if k == 2 {
                    f[at + 1] = -v[src + 1];
                }
            }
        }
    }
    let t = tmp((k * nu * nu) as u64 * std::mem::size_of::<F::E>() as u64)?;
    store::<F>(&f, t.0, n, n, n)?;
    Ok(t)
}

// ---------------------------------------------------------------------- generalized eigenproblem

/// sygvd / hegvd (sygvj / hegvj with Jacobi options): W ascending; with jobz the eigenvectors in A (B-orthonormal:
/// X^H B X = I for types 1 and 2, X^H B^-1 X = I for 3); B's Cholesky factor in B. Returns the info: n + i if B's
/// leading minor of order i is not positive definite.
unsafe fn sygv<F: Field>(h: &mut Handle, itype: c_int, jobz: c_int, uplo: c_int, n: c_int, a: u64, lda: c_int, b: u64,
                         ldb: c_int, w: u64, o: &mut JOpts) -> R<c_int> {
    if !(1..=3).contains(&itype) || !matches!(jobz, 0 | 1) || !matches!(uplo, LOWER | UPPER) || n < 0
        || lda < n.max(1) || ldb < n.max(1)
    {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    o.sweeps = 0;
    o.residual = 0.0;
    if n == 0 {
        return Ok(0);
    }
    let r = F::potrf(h, uplo, n, b, ldb)?;
    if r != 0 {
        return Ok(n + r);
    }
    let bh = h.bh();
    let lo = uplo == LOWER;
    // the factor (L, or U with B = U^H U) with zeros in the other triangle, and the full A
    let f = full::<F>(b, ldb, n, uplo, true)?;
    let c = full::<F>(a, lda, n, uplo, false)?;
    let (fp, cp) = (f.0, c.0);
    if itype == 1 {
        // L^-1 A L^-H, or U^-H A U^-1
        if lo {
            F::trsm(bh, LEFT, LOWER, OP_N, n, n, fp, n, cp, n)?;
            F::trsm(bh, RIGHT, LOWER, F::H, n, n, fp, n, cp, n)?;
        } else {
            F::trsm(bh, LEFT, UPPER, F::H, n, n, fp, n, cp, n)?;
            F::trsm(bh, RIGHT, UPPER, OP_N, n, n, fp, n, cp, n)?;
        }
    } else {
        // L^H A L, or U A U^H
        let t = tmp((n * n) as u64 * esz::<F>())?;
        if lo {
            F::gemm(bh, OP_N, OP_N, n, n, n, cp, n, fp, n, t.0, n)?;
            F::gemm(bh, F::H, OP_N, n, n, n, fp, n, t.0, n, cp, n)?;
        } else {
            F::gemm(bh, OP_N, F::H, n, n, n, cp, n, fp, n, t.0, n)?;
            F::gemm(bh, OP_N, OP_N, n, n, n, fp, n, t.0, n, cp, n)?;
        }
    }
    F::eig(bh, jobz, n, cp, n, w, o)?;
    if jobz == 1 {
        if itype < 3 {
            // L^-H V, or U^-1 V
            if lo {
                F::trsm(bh, LEFT, LOWER, F::H, n, n, fp, n, cp, n)?;
            } else {
                F::trsm(bh, LEFT, UPPER, OP_N, n, n, fp, n, cp, n)?;
            }
            copy_to::<F>(cp, n, a, lda, n, n)?;
        } else {
            // L V, or U^H V
            F::gemm(bh, if lo { OP_N } else { F::H }, OP_N, n, n, n, fp, n, cp, n, a, lda)?;
        }
    }
    Ok(0)
}

unsafe fn sygvd_entry<F: Field>(h: cusolverDnHandle_t, itype: c_int, jobz: c_int, uplo: c_int, n: c_int,
                                a: *mut c_void, lda: c_int, b: *mut c_void, ldb: c_int, w: *mut c_void,
                                inf: *mut c_int, p: jacobiInfo_t) -> R {
    let mut o = jo(p);
    let r = sygv::<F>(hd(h)?, itype, jobz, uplo, n, a as u64, lda, b as u64, ldb, w as u64, &mut o)?;
    jo_store(p, o);
    info(inf, r)
}

// ---------------------------------------------------------------------------------------------- potri

/// potri: A^-1 from its Cholesky factor in `uplo`'s triangle, into the same triangle (the other is left alone).
/// Returns i if the factor's diagonal element i is zero (no inverse).
unsafe fn potri<F: Field>(h: &mut Handle, uplo: c_int, n: c_int, a: u64, lda: c_int) -> R<c_int> {
    if !matches!(uplo, LOWER | UPPER) || n < 0 || lda < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(0);
    }
    let v = load::<F>(a, lda, n, n)?;
    let (k, nu) = (F::K, n as usize);
    for i in 0..nu {
        let d = &v[k * (i + i * nu)..k * (i + i * nu) + k];
        if d.iter().all(|&x| x == 0.0) {
            return Ok(i as c_int + 1);
        }
    }
    let f = full::<F>(a, lda, n, uplo, true)?;
    let mut id = vec![0.0; k * nu * nu];
    for i in 0..nu {
        id[k * (i + i * nu)] = 1.0;
    }
    let x = tmp((k * nu * nu) as u64 * std::mem::size_of::<F::E>() as u64)?;
    store::<F>(&id, x.0, n, n, n)?;
    let bh = h.bh();
    // (L L^H)^-1 = L^-H L^-1, (U^H U)^-1 = U^-1 U^-H
    if uplo == LOWER {
        F::trsm(bh, LEFT, LOWER, OP_N, n, n, f.0, n, x.0, n)?;
        F::trsm(bh, LEFT, LOWER, F::H, n, n, f.0, n, x.0, n)?;
    } else {
        F::trsm(bh, LEFT, UPPER, F::H, n, n, f.0, n, x.0, n)?;
        F::trsm(bh, LEFT, UPPER, OP_N, n, n, f.0, n, x.0, n)?;
    }
    let inv = load::<F>(x.0, n, n, n)?;
    let mut out = v;
    for j in 0..nu {
        for i in 0..nu {
            if (uplo == LOWER && i >= j) || (uplo == UPPER && i <= j) {
                let at = k * (i + j * nu);
                out[at..at + k].copy_from_slice(&inv[at..at + k]);
            }
        }
    }
    store::<F>(&out, a, lda, n, n)?;
    Ok(0)
}

unsafe fn potri_entry<F: Field>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
                                inf: *mut c_int) -> R {
    let r = potri::<F>(hd(h)?, uplo, n, a as u64, lda)?;
    info(inf, r)
}

// ------------------------------------------------------------------ iterative-refinement API (direct)

unsafe fn niter(p: *mut c_int) {
    // niters is host memory
    if !p.is_null() {
        *p = 0;
    }
}

/// <t1><t2>gesv: X = A^-1 B by LU with partial pivoting on a copy of A (A and B are kept); the pivots in ipiv if
/// given; info i if U(i, i) is zero
unsafe fn gesv<F: Field>(h: cusolverDnHandle_t, n: c_int, nrhs: c_int, a: *mut c_void, lda: c_int, ipiv: *mut c_int,
                         b: *mut c_void, ldb: c_int, x: *mut c_void, ldx: c_int, it: *mut c_int, inf: *mut c_int) -> R {
    let h = hd(h)?;
    if n < 0 || nrhs < 0 || lda < n.max(1) || ldb < n.max(1) || ldx < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    niter(it);
    if n == 0 || nrhs == 0 {
        return info(inf, 0);
    }
    let lu = copy::<F>(a as u64, lda, n, n)?;
    let (piv, r) = F::getrf(h.bh(), n, lu.0, n)?;
    if !ipiv.is_null() {
        write_slice(ipiv as u64, &piv).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    }
    if r != 0 {
        return info(inf, r);
    }
    copy_to::<F>(b as u64, ldb, x as u64, ldx, n, nrhs)?;
    F::getrs(h.bh(), n, nrhs, lu.0, n, &piv, x as u64, ldx)?;
    info(inf, 0)
}

/// <t1><t2>gels: X (n x nrhs) minimizing |A X - B| for m >= n by QR on a copy of A; info i if R(i, i) is zero
unsafe fn gels<F: Field>(h: cusolverDnHandle_t, m: c_int, n: c_int, nrhs: c_int, a: *mut c_void, lda: c_int,
                         b: *mut c_void, ldb: c_int, x: *mut c_void, ldx: c_int, it: *mut c_int, inf: *mut c_int) -> R {
    let h = hd(h)?;
    if n < 0 || m < n || nrhs < 0 || lda < m.max(1) || ldb < m.max(1) || ldx < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    niter(it);
    if n == 0 || nrhs == 0 {
        return info(inf, 0);
    }
    let qr = copy::<F>(a as u64, lda, m, n)?;
    let c = copy::<F>(b as u64, ldb, m, nrhs)?;
    let r = ls::<F>(h, m, n, nrhs, qr.0, m, c.0, m)?;
    if r != 0 {
        return info(inf, r);
    }
    copy_to::<F>(c.0, m, x as u64, ldx, n, nrhs)?;
    info(inf, 0)
}

/// least squares in place: A (m x n) := its QR, C (m x nrhs) := Q^H C with R^-1 applied to its first n rows.
/// Returns i if R(i, i) is zero (C then holds Q^H C only).
unsafe fn ls<F: Field>(h: &mut Handle, m: c_int, n: c_int, nrhs: c_int, a: u64, lda: c_int, c: u64, ldc: c_int) -> R<c_int> {
    let tau = tmp(n.max(1) as u64 * esz::<F>())?;
    F::geqrf(h.bh(), m, n, a, lda, tau.0)?;
    F::qh(h, m, nrhs, n, a, lda, tau.0, c, ldc)?;
    for i in 0..n {
        let d: Vec<F::E> = read_slice(addr::<F>(a, lda, i, i), F::K).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
        if d.iter().all(|x| x.to_f64() == 0.0) {
            return Ok(i + 1);
        }
    }
    F::trsm(h.bh(), LEFT, UPPER, OP_N, n, nrhs, a, lda, c, ldc)?;
    Ok(0)
}

unsafe fn irs_bytes<F: Field>(h: cusolverDnHandle_t, m: c_int, n: c_int, nrhs: c_int, lw: *mut usize) -> R {
    hd(h)?;
    if lw.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    *lw = ((m.max(1) * (n.max(1) + nrhs.max(1))) as u64 * esz::<F>()) as usize;
    Ok(())
}

/// the <t1><t2>gesv / gels entries and their buffer sizes for one data type (all lower precisions alike)
macro_rules! irs {
    ($f:ty => $($gesv:ident $gesv_bs:ident $gels:ident $gels_bs:ident;)*) => {
        entry! {$(
            fn $gesv(h: cusolverDnHandle_t, n: c_int, nrhs: c_int, a: *mut c_void, lda: c_int, ipiv: *mut c_int,
                     b: *mut c_void, ldb: c_int, x: *mut c_void, ldx: c_int, _work: *mut c_void, _lw: usize,
                     it: *mut c_int, inf: *mut c_int) {
                gesv::<$f>(h, n, nrhs, a, lda, ipiv, b, ldb, x, ldx, it, inf)
            }
            fn $gesv_bs(h: cusolverDnHandle_t, n: c_int, nrhs: c_int, _a: *mut c_void, _lda: c_int,
                        _ipiv: *mut c_int, _b: *mut c_void, _ldb: c_int, _x: *mut c_void, _ldx: c_int,
                        _work: *mut c_void, lw: *mut usize) {
                irs_bytes::<$f>(h, n, n, nrhs, lw)
            }
            fn $gels(h: cusolverDnHandle_t, m: c_int, n: c_int, nrhs: c_int, a: *mut c_void, lda: c_int,
                     b: *mut c_void, ldb: c_int, x: *mut c_void, ldx: c_int, _work: *mut c_void, _lw: usize,
                     it: *mut c_int, inf: *mut c_int) {
                gels::<$f>(h, m, n, nrhs, a, lda, b, ldb, x, ldx, it, inf)
            }
            fn $gels_bs(h: cusolverDnHandle_t, m: c_int, n: c_int, nrhs: c_int, _a: *mut c_void, _lda: c_int,
                        _b: *mut c_void, _ldb: c_int, _x: *mut c_void, _ldx: c_int, _work: *mut c_void,
                        lw: *mut usize) {
                irs_bytes::<$f>(h, m, n, nrhs, lw)
            }
        )*}
    };
}

irs! { Re<f32> =>
    cusolverDnSSgesv cusolverDnSSgesv_bufferSize cusolverDnSSgels cusolverDnSSgels_bufferSize;
    cusolverDnSHgesv cusolverDnSHgesv_bufferSize cusolverDnSHgels cusolverDnSHgels_bufferSize;
    cusolverDnSBgesv cusolverDnSBgesv_bufferSize cusolverDnSBgels cusolverDnSBgels_bufferSize;
    cusolverDnSXgesv cusolverDnSXgesv_bufferSize cusolverDnSXgels cusolverDnSXgels_bufferSize;
}
irs! { Re<f64> =>
    cusolverDnDDgesv cusolverDnDDgesv_bufferSize cusolverDnDDgels cusolverDnDDgels_bufferSize;
    cusolverDnDSgesv cusolverDnDSgesv_bufferSize cusolverDnDSgels cusolverDnDSgels_bufferSize;
    cusolverDnDHgesv cusolverDnDHgesv_bufferSize cusolverDnDHgels cusolverDnDHgels_bufferSize;
    cusolverDnDBgesv cusolverDnDBgesv_bufferSize cusolverDnDBgels cusolverDnDBgels_bufferSize;
    cusolverDnDXgesv cusolverDnDXgesv_bufferSize cusolverDnDXgels cusolverDnDXgels_bufferSize;
}
irs! { Co<f32> =>
    cusolverDnCCgesv cusolverDnCCgesv_bufferSize cusolverDnCCgels cusolverDnCCgels_bufferSize;
    cusolverDnCKgesv cusolverDnCKgesv_bufferSize cusolverDnCKgels cusolverDnCKgels_bufferSize;
    cusolverDnCEgesv cusolverDnCEgesv_bufferSize cusolverDnCEgels cusolverDnCEgels_bufferSize;
    cusolverDnCYgesv cusolverDnCYgesv_bufferSize cusolverDnCYgels cusolverDnCYgels_bufferSize;
}
irs! { Co<f64> =>
    cusolverDnZZgesv cusolverDnZZgesv_bufferSize cusolverDnZZgels cusolverDnZZgels_bufferSize;
    cusolverDnZCgesv cusolverDnZCgesv_bufferSize cusolverDnZCgels cusolverDnZCgels_bufferSize;
    cusolverDnZKgesv cusolverDnZKgesv_bufferSize cusolverDnZKgels cusolverDnZKgels_bufferSize;
    cusolverDnZEgesv cusolverDnZEgesv_bufferSize cusolverDnZEgels cusolverDnZEgels_bufferSize;
    cusolverDnZYgesv cusolverDnZYgesv_bufferSize cusolverDnZYgels cusolverDnZYgels_bufferSize;
}

// ------------------------------------------------------------------- sygvd / hegvd / potri entries

unsafe fn lw_n(h: cusolverDnHandle_t, n: c_int, lw: *mut c_int) -> R {
    hd(h)?;
    lwork(lw, n.max(1))
}

/// the four types' entries of one routine
macro_rules! sdcz {
    ($($s:ident $d:ident $c:ident $z:ident ($($a:ident: $t:ty),*) => $f:ident($($call:expr),*);)*) => {
        entry! {$(
            fn $s($($a: $t),*) { $f::<Re<f32>>($($call),*) }
            fn $d($($a: $t),*) { $f::<Re<f64>>($($call),*) }
            fn $c($($a: $t),*) { $f::<Co<f32>>($($call),*) }
            fn $z($($a: $t),*) { $f::<Co<f64>>($($call),*) }
        )*}
    };
}

unsafe fn lw_f<F: Field>(h: cusolverDnHandle_t, n: c_int, lw: *mut c_int) -> R {
    lw_n(h, n, lw)
}

sdcz! {
    cusolverDnSsygvd_bufferSize cusolverDnDsygvd_bufferSize cusolverDnChegvd_bufferSize cusolverDnZhegvd_bufferSize
        (h: cusolverDnHandle_t, _itype: c_int, _jobz: c_int, _uplo: c_int, n: c_int, _a: *const c_void, _lda: c_int,
         _b: *const c_void, _ldb: c_int, _w: *const c_void, lw: *mut c_int) => lw_f(h, n, lw);
    cusolverDnSsygvd cusolverDnDsygvd cusolverDnChegvd cusolverDnZhegvd
        (h: cusolverDnHandle_t, itype: c_int, jobz: c_int, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
         b: *mut c_void, ldb: c_int, w: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int)
        => sygvd_entry(h, itype, jobz, uplo, n, a, lda, b, ldb, w, inf, std::ptr::null_mut());
    cusolverDnSsygvj_bufferSize cusolverDnDsygvj_bufferSize cusolverDnChegvj_bufferSize cusolverDnZhegvj_bufferSize
        (h: cusolverDnHandle_t, _itype: c_int, _jobz: c_int, _uplo: c_int, n: c_int, _a: *const c_void, _lda: c_int,
         _b: *const c_void, _ldb: c_int, _w: *const c_void, lw: *mut c_int, _p: jacobiInfo_t) => lw_f(h, n, lw);
    cusolverDnSsygvj cusolverDnDsygvj cusolverDnChegvj cusolverDnZhegvj
        (h: cusolverDnHandle_t, itype: c_int, jobz: c_int, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
         b: *mut c_void, ldb: c_int, w: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int,
         p: jacobiInfo_t) => sygvd_entry(h, itype, jobz, uplo, n, a, lda, b, ldb, w, inf, p);
    cusolverDnSpotri_bufferSize cusolverDnDpotri_bufferSize cusolverDnCpotri_bufferSize cusolverDnZpotri_bufferSize
        (h: cusolverDnHandle_t, _uplo: c_int, n: c_int, _a: *mut c_void, _lda: c_int, lw: *mut c_int) => lw_f(h, n, lw);
    cusolverDnSpotri cusolverDnDpotri cusolverDnCpotri cusolverDnZpotri
        (h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, _work: *mut c_void, _lwork: c_int,
         inf: *mut c_int) => potri_entry(h, uplo, n, a, lda, inf);
}

// ---------------------------------------------------------------------------- cuBLAS's batched forms

/// cuBLAS's gelsBatched: for each A (m x n, m >= n, overwritten by its QR) the least-squares solution of A X = C
/// in C's first n rows; trans must be N. info (host): -i for a bad i-th parameter; devInfoArray: i if R(i, i) = 0.
unsafe fn gels_batched<F: Field>(h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, nrhs: c_int,
                                 a: *const *mut c_void, lda: c_int, c: *const *mut c_void, ldc: c_int,
                                 inf: *mut c_int, dinf: *mut c_int, batch: c_int) -> R {
    let ih = internal(h)?;
    let bad = if trans != OP_N {
        2
    } else if m < 0 {
        3
    } else if n < 0 || n > m {
        4
    } else if nrhs < 0 {
        5
    } else if lda < m.max(1) {
        7
    } else if ldc < m.max(1) {
        9
    } else if batch < 0 {
        12
    } else {
        0
    };
    if !inf.is_null() {
        *inf = -bad;
    }
    if bad != 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mut sh = Handle { blas: ih, stream: std::ptr::null_mut() };
    let (am, cm) = (ptrs(a, batch)?, ptrs(c, batch)?);
    for i in 0..batch as usize {
        let r = if n == 0 { 0 } else { ls::<F>(&mut sh, m, n, nrhs, am[i] as u64, lda, cm[i] as u64, ldc)? };
        if !dinf.is_null() {
            wr(dinf.add(i), r)?;
        }
    }
    Ok(())
}

unsafe fn cgeqrf_batched<F: Field>(h: cublasHandle_t, m: c_int, n: c_int, a: *const *mut c_void, lda: c_int,
                                   tau: *const *mut c_void, inf: *mut c_int, batch: c_int) -> R {
    let mut ih = internal(h)?;
    let bad = if m < 0 { 2 } else if n < 0 { 3 } else if lda < m.max(1) { 5 } else if batch < 0 { 8 } else { 0 };
    if !inf.is_null() {
        *inf = -bad;
    }
    if bad != 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (am, tm) = (ptrs(a, batch)?, ptrs(tau, batch)?);
    for i in 0..batch as usize {
        F::geqrf(&mut *ih, m, n, am[i] as u64, lda, tm[i] as u64)?;
    }
    Ok(())
}

macro_rules! cublas_typed {
    ($($name:ident: [$f:ty] ($($a:ident: $t:ty),*) => $g:ident($($call:expr),*);)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> c_int {
            if !crate::cuda::library_sync(stringify!($name)) {
                return 15; // CUBLAS_STATUS_NOT_SUPPORTED
            }
            cublas_status($g::<$f>($($call),*))
        }
    )*};
}

cublas_typed! {
    cublasSgelsBatched: [Re<f32>] (h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, nrhs: c_int,
        a: *const *mut c_void, lda: c_int, c: *const *mut c_void, ldc: c_int, inf: *mut c_int, dinf: *mut c_int,
        batch: c_int) => gels_batched(h, trans, m, n, nrhs, a, lda, c, ldc, inf, dinf, batch);
    cublasDgelsBatched: [Re<f64>] (h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, nrhs: c_int,
        a: *const *mut c_void, lda: c_int, c: *const *mut c_void, ldc: c_int, inf: *mut c_int, dinf: *mut c_int,
        batch: c_int) => gels_batched(h, trans, m, n, nrhs, a, lda, c, ldc, inf, dinf, batch);
    cublasCgelsBatched: [Co<f32>] (h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, nrhs: c_int,
        a: *const *mut c_void, lda: c_int, c: *const *mut c_void, ldc: c_int, inf: *mut c_int, dinf: *mut c_int,
        batch: c_int) => gels_batched(h, trans, m, n, nrhs, a, lda, c, ldc, inf, dinf, batch);
    cublasZgelsBatched: [Co<f64>] (h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, nrhs: c_int,
        a: *const *mut c_void, lda: c_int, c: *const *mut c_void, ldc: c_int, inf: *mut c_int, dinf: *mut c_int,
        batch: c_int) => gels_batched(h, trans, m, n, nrhs, a, lda, c, ldc, inf, dinf, batch);
    cublasCgeqrfBatched: [Co<f32>] (h: cublasHandle_t, m: c_int, n: c_int, a: *const *mut c_void, lda: c_int,
        tau: *const *mut c_void, inf: *mut c_int, batch: c_int) => cgeqrf_batched(h, m, n, a, lda, tau, inf, batch);
    cublasZgeqrfBatched: [Co<f64>] (h: cublasHandle_t, m: c_int, n: c_int, a: *const *mut c_void, lda: c_int,
        tau: *const *mut c_void, inf: *mut c_int, batch: c_int) => cgeqrf_batched(h, m, n, a, lda, tau, inf, batch);
}
