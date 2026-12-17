//! cuSOLVER and cuBLAS routines built from the factorizations, for real and complex matrices alike:
//!
//! * the generalized symmetric-definite (Hermitian-definite) eigenproblem: sygvd / hegvd and the Jacobi sygvj / hegvj
//!   (types 1: A x = l B x, 2: A B x = l x, 3: B A x = l x), by B's Cholesky factor, the standard problem of
//!   L^-1 A L^-H (types 1) or L^H A L (2, 3), and the eigenvectors transformed back, as LAPACK's sygv;
//! * potri, the inverse from a Cholesky factor;
//! * the iterative-refinement solvers' API (cusolverDn<t1><t2>gesv / gels: LU and least squares), solved directly
//!   in the precision of the data (t1): the result is what refinement converges to, with 0 iterations reported;
//! * cuBLAS's gelsBatched (least squares by QR) and the complex geqrfBatched;
//! * the eigensolvers of a range of eigenvalues (syevdx / heevdx, sygvdx / hegvdx, Xsyevdx: every eigenpair, then
//!   the ones asked for), trtri (Xtrtri) and lauum by triangular solves and products, the approximate, polar and
//!   randomized SVDs (gesvdaStridedBatched, Xgesvdp, Xgesvdr: the exact SVD by gesvdj, truncated where they
//!   truncate) and XsyevBatched (the batched Jacobi eigensolver);
//! * the symmetric indefinite factorization sytrf / Xsytrf (Bunch-Kaufman, LAPACK's pivots and factors), Xsytrs
//!   and sytri, on the host.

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
    /// gesvdj: A = U S V^H for any m x n (A destroyed), V not transposed; econ: U m x k, V n x k (k = min(m, n))
    unsafe fn svdj(h: &mut Handle, jobz: c_int, econ: bool, m: c_int, n: c_int, a: u64, lda: c_int, s: u64, u: u64,
                   ldu: c_int, v: u64, ldv: c_int) -> R;
    /// the batched Jacobi eigensolver (syevjBatched / heevjBatched) with default options
    unsafe fn eig_batched(h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: u64, lda: c_int, w: u64,
                          inf: *mut c_int, batch: c_int) -> R;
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
    unsafe fn svdj(h: &mut Handle, jobz: c_int, econ: bool, m: c_int, n: c_int, a: u64, lda: c_int, s: u64, u: u64,
                   ldu: c_int, v: u64, ldv: c_int) -> R {
        super::gesvdj::<T>(h, jobz, econ, m, n, a as *mut T, lda, s as *mut T, u as *mut T, ldu, v as *mut T, ldv,
                           &mut JOpts::default())
    }
    unsafe fn eig_batched(h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: u64, lda: c_int, w: u64,
                          inf: *mut c_int, batch: c_int) -> R {
        super::syevj_entry::<T>(h, jobz, uplo, n, a as *mut c_void, lda, w as *mut c_void, inf, std::ptr::null_mut(),
                                batch)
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
    unsafe fn svdj(h: &mut Handle, jobz: c_int, econ: bool, m: c_int, n: c_int, a: u64, lda: c_int, s: u64, u: u64,
                   ldu: c_int, v: u64, ldv: c_int) -> R {
        complex::gesvdj_c::<T>(h, jobz, econ, m, n, a, lda, s, u, ldu, v, ldv, &mut JOpts::default())
    }
    unsafe fn eig_batched(h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: u64, lda: c_int, w: u64,
                          inf: *mut c_int, batch: c_int) -> R {
        complex::heevj_entry::<T>(h, jobz, uplo, n, a as *mut c_void, lda, w as *mut c_void, inf, std::ptr::null_mut(),
                                  batch)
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
pub(super) unsafe fn load<F: Field>(a: u64, lda: c_int, m: c_int, n: c_int) -> R<Vec<f64>> {
    let mut v = Vec::with_capacity(F::K * (m * n) as usize);
    for j in 0..n {
        let col: Vec<F::E> = read_slice(addr::<F>(a, lda, 0, j), F::K * m as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        v.extend(col.iter().map(|x| x.to_f64()));
    }
    Ok(v)
}

pub(super) unsafe fn store<F: Field>(v: &[f64], a: u64, lda: c_int, m: c_int, n: c_int) -> R {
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
    let mut sh = Handle { blas: ih, stream: std::ptr::null_mut(), det: 1, math: 1, emu: [0; 5] };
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

// ------------------------------------------------------------------ eigenvalue ranges (syevdx, sygvdx)

/// cusolverEigRange_t
const RANGE_ALL: c_int = 1001;
const RANGE_I: c_int = 1002;
const RANGE_V: c_int = 1003;

/// the range's arguments, checked before any work
fn range_ok(range: c_int, n: c_int, vl: f64, vu: f64, il: i64, iu: i64) -> R {
    let ok = match range {
        RANGE_ALL => true,
        // LAPACK: 1 <= il <= iu <= n, or il = 1 and iu = 0 when n = 0
        RANGE_I => if n == 0 { il == 1 && iu == 0 } else { 1 <= il && il <= iu && iu <= n as i64 },
        RANGE_V => vl < vu,
        _ => false,
    };
    if ok { Ok(()) } else { Err(CUSOLVER_STATUS_INVALID_VALUE) }
}

/// the selected eigenvalues' indices lo..hi among the ascending w: all, il..iu (1-based), or those in (vl, vu]
fn select(range: c_int, w: &[f64], vl: f64, vu: f64, il: i64, iu: i64) -> (usize, usize) {
    let n = w.len();
    match range {
        RANGE_I if n > 0 => ((il - 1) as usize, iu as usize),
        RANGE_V => {
            let lo = w.iter().position(|&x| x > vl).unwrap_or(n);
            let hi = w.iter().rposition(|&x| x <= vu).map_or(0, |p| p + 1);
            (lo, hi.max(lo))
        }
        RANGE_I => (0, 0),
        _ => (0, n),
    }
}

/// syevdx / heevdx (itype 0) and sygvdx / hegvdx (itype 1 to 3): every eigenpair as syevd / sygvd, then the selected
/// eigenvalues in W's first entries and, with jobz, their eigenvectors in A's first columns. Returns (info, meig).
unsafe fn evx<F: Field>(h: &mut Handle, itype: c_int, jobz: c_int, range: c_int, uplo: c_int, n: c_int, a: u64,
                        lda: c_int, b: u64, ldb: c_int, vl: f64, vu: f64, il: i64, iu: i64, w: u64) -> R<(c_int, c_int)> {
    if !matches!(jobz, 0 | 1) || !matches!(uplo, LOWER | UPPER) || n < 0 || lda < n.max(1) || w == 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    range_ok(range, n, vl, vu, il, iu)?;
    if n == 0 {
        return Ok((0, 0));
    }
    let wt = tmp(n as u64 * std::mem::size_of::<F::E>() as u64)?;
    let mut o = JOpts::default();
    let mut keep = None;
    let (vecs, ldv) = if itype == 0 {
        let c = full::<F>(a, lda, n, uplo, false)?;
        F::eig(h.bh(), jobz, n, c.0, n, wt.0, &mut o)?;
        let p = c.0;
        keep = Some(c);
        (p, n)
    } else {
        let r = sygv::<F>(h, itype, jobz, uplo, n, a, lda, b, ldb, wt.0, &mut o)?;
        if r != 0 {
            return Ok((r, 0));
        }
        (a, lda)
    };
    let wv: Vec<F::E> = read_slice(wt.0, n as usize).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    let wf: Vec<f64> = wv.iter().map(|x| x.to_f64()).collect();
    let (lo, hi) = select(range, &wf, vl, vu, il, iu);
    if hi > lo {
        write_slice(w, &wv[lo..hi]).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        if jobz == 1 {
            // column lo + j to column j: left to right, so that A's own columns move safely
            for j in 0..hi - lo {
                copy_to::<F>(addr::<F>(vecs, ldv, 0, (lo + j) as c_int), ldv, addr::<F>(a, lda, 0, j as c_int), lda, n,
                             1)?;
            }
        }
    }
    drop(keep);
    Ok((0, (hi - lo) as c_int))
}

unsafe fn evx_entry<F: Field>(h: cusolverDnHandle_t, itype: c_int, jobz: c_int, range: c_int, uplo: c_int, n: c_int,
                              a: *mut c_void, lda: c_int, b: *mut c_void, ldb: c_int, vl: f64, vu: f64, il: i64, iu: i64,
                              w: *mut c_void, inf: *mut c_int) -> R<c_int> {
    let (r, m) = evx::<F>(hd(h)?, itype, jobz, range, uplo, n, a as u64, lda, b as u64, ldb, vl, vu, il, iu, w as u64)?;
    info(inf, r)?;
    Ok(m)
}

/// meig: host memory
unsafe fn meig_out<T>(p: *mut T, v: T) -> R {
    if p.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    *p = v;
    Ok(())
}

macro_rules! evx_entries {
    ($($ev:ident $evbs:ident $gv:ident $gvbs:ident: [$f:ty, $r:ty];)*) => {
        entry! {$(
            fn $evbs(h: cusolverDnHandle_t, _jobz: c_int, _range: c_int, _uplo: c_int, n: c_int, _a: *const c_void,
                     _lda: c_int, _vl: $r, _vu: $r, _il: c_int, _iu: c_int, _meig: *mut c_int, _w: *const c_void,
                     lw: *mut c_int) {
                lw_n(h, n, lw)
            }
            fn $ev(h: cusolverDnHandle_t, jobz: c_int, range: c_int, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
                   vl: $r, vu: $r, il: c_int, iu: c_int, meig: *mut c_int, w: *mut c_void, _work: *mut c_void,
                   _lwork: c_int, inf: *mut c_int) {
                let m = evx_entry::<$f>(h, 0, jobz, range, uplo, n, a, lda, std::ptr::null_mut(), 1, vl as f64,
                                        vu as f64, il as i64, iu as i64, w, inf)?;
                meig_out(meig, m)
            }
            fn $gvbs(h: cusolverDnHandle_t, _itype: c_int, _jobz: c_int, _range: c_int, _uplo: c_int, n: c_int,
                     _a: *const c_void, _lda: c_int, _b: *const c_void, _ldb: c_int, _vl: $r, _vu: $r, _il: c_int,
                     _iu: c_int, _meig: *mut c_int, _w: *const c_void, lw: *mut c_int) {
                lw_n(h, n, lw)
            }
            fn $gv(h: cusolverDnHandle_t, itype: c_int, jobz: c_int, range: c_int, uplo: c_int, n: c_int,
                   a: *mut c_void, lda: c_int, b: *mut c_void, ldb: c_int, vl: $r, vu: $r, il: c_int, iu: c_int,
                   meig: *mut c_int, w: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int) {
                if !(1..=3).contains(&itype) {
                    return Err(CUSOLVER_STATUS_INVALID_VALUE);
                }
                let m = evx_entry::<$f>(h, itype, jobz, range, uplo, n, a, lda, b, ldb, vl as f64, vu as f64,
                                        il as i64, iu as i64, w, inf)?;
                meig_out(meig, m)
            }
        )*}
    };
}

evx_entries! {
    cusolverDnSsyevdx cusolverDnSsyevdx_bufferSize cusolverDnSsygvdx cusolverDnSsygvdx_bufferSize: [Re<f32>, f32];
    cusolverDnDsyevdx cusolverDnDsyevdx_bufferSize cusolverDnDsygvdx cusolverDnDsygvdx_bufferSize: [Re<f64>, f64];
    cusolverDnCheevdx cusolverDnCheevdx_bufferSize cusolverDnChegvdx cusolverDnChegvdx_bufferSize: [Co<f32>, f32];
    cusolverDnZheevdx cusolverDnZheevdx_bufferSize cusolverDnZhegvdx cusolverDnZhegvdx_bufferSize: [Co<f64>, f64];
}

/// a 64-bit API size as the 32-bit one the code takes
fn i32of(v: i64) -> R<c_int> {
    c_int::try_from(v).map_err(|_| CUSOLVER_STATUS_NOT_SUPPORTED)
}

/// a generic API routine for the data type: f32, f64, complex f32, complex f64
macro_rules! by_field {
    ($dt:expr, $f:ident, $($a:expr),*) => {
        match $dt {
            CUDA_R_32F => $f::<Re<f32>>($($a),*),
            CUDA_R_64F => $f::<Re<f64>>($($a),*),
            complex::CUDA_C_32F => $f::<Co<f32>>($($a),*),
            complex::CUDA_C_64F => $f::<Co<f64>>($($a),*),
            _ => Err(CUSOLVER_STATUS_NOT_SUPPORTED),
        }
    };
}

unsafe fn xevx<F: Field>(h: cusolverDnHandle_t, jobz: c_int, range: c_int, uplo: c_int, n: i64, a: *mut c_void,
                         lda: i64, vl: *const c_void, vu: *const c_void, il: i64, iu: i64, meig: *mut i64,
                         w: *mut c_void, inf: *mut c_int) -> R {
    // vl and vu: host values of W's (real) type
    let rd = |p: *const c_void| -> f64 {
        if p.is_null() {
            0.0
        } else if std::mem::size_of::<F::E>() == 4 {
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
    let m = evx_entry::<F>(h, 0, jobz, range, uplo, i32of(n)?, a, i32of(lda)?, std::ptr::null_mut(), 1, vl, vu, il,
                           iu, w, inf)?;
    meig_out(meig, m as i64)
}

// ---------------------------------------------------------------------------------------- trtri, lauum

/// trtri: the inverse of the triangular A in place (`uplo`'s triangle; with a unit diagonal its strict part only).
/// Returns i if A(i, i) is zero (non-unit), A then unchanged.
unsafe fn trtri<F: Field>(h: &mut Handle, uplo: c_int, diag: c_int, n: c_int, a: u64, lda: c_int) -> R<c_int> {
    if !matches!(uplo, LOWER | UPPER) || !matches!(diag, NON_UNIT | UNIT) || n < 0 || lda < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(0);
    }
    let mut v = load::<F>(a, lda, n, n)?;
    let (k, nu) = (F::K, n as usize);
    let mine = |i: usize, j: usize| if uplo == LOWER { i >= j } else { i <= j };
    if diag == NON_UNIT {
        for i in 0..nu {
            if v[k * (i + i * nu)..k * (i + i * nu) + k].iter().all(|&x| x == 0.0) {
                return Ok(i as c_int + 1);
            }
        }
    }
    let mut t = vec![0.0; k * nu * nu];
    let mut id = vec![0.0; k * nu * nu];
    for j in 0..nu {
        for i in 0..nu {
            let at = k * (i + j * nu);
            if i == j {
                id[at] = 1.0;
            }
            if i == j && diag == UNIT {
                t[at] = 1.0;
            } else if mine(i, j) {
                t[at..at + k].copy_from_slice(&v[at..at + k]);
            }
        }
    }
    let bytes = (k * nu * nu) as u64 * std::mem::size_of::<F::E>() as u64;
    let (tt, x) = (tmp(bytes)?, tmp(bytes)?);
    store::<F>(&t, tt.0, n, n, n)?;
    store::<F>(&id, x.0, n, n, n)?;
    F::trsm(h.bh(), LEFT, uplo, OP_N, n, n, tt.0, n, x.0, n)?;
    let inv = load::<F>(x.0, n, n, n)?;
    for j in 0..nu {
        for i in 0..nu {
            if mine(i, j) && !(i == j && diag == UNIT) {
                let at = k * (i + j * nu);
                v[at..at + k].copy_from_slice(&inv[at..at + k]);
            }
        }
    }
    store::<F>(&v, a, lda, n, n)?;
    Ok(0)
}

unsafe fn xtrtri<F: Field>(h: cusolverDnHandle_t, uplo: c_int, diag: c_int, n: i64, a: *mut c_void, lda: i64,
                           inf: *mut c_int) -> R {
    let r = trtri::<F>(hd(h)?, uplo, diag, i32of(n)?, a as u64, i32of(lda)?)?;
    info(inf, r)
}

/// lauum: U U^H (upper) or L^H L (lower) into `uplo`'s triangle of A, the other triangle left alone
unsafe fn lauum<F: Field>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, inf: *mut c_int) -> R {
    let h = hd(h)?;
    if !matches!(uplo, LOWER | UPPER) || n < 0 || lda < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n > 0 {
        let a = a as u64;
        let t = full::<F>(a, lda, n, uplo, true)?;
        let r = tmp((n * n) as u64 * esz::<F>())?;
        if uplo == UPPER {
            F::gemm(h.bh(), OP_N, F::H, n, n, n, t.0, n, t.0, n, r.0, n)?;
        } else {
            F::gemm(h.bh(), F::H, OP_N, n, n, n, t.0, n, t.0, n, r.0, n)?;
        }
        let (p, mut v) = (load::<F>(r.0, n, n, n)?, load::<F>(a, lda, n, n)?);
        let (k, nu) = (F::K, n as usize);
        for j in 0..nu {
            for i in 0..nu {
                if (uplo == LOWER && i >= j) || (uplo == UPPER && i <= j) {
                    let at = k * (i + j * nu);
                    v[at..at + k].copy_from_slice(&p[at..at + k]);
                }
            }
        }
        store::<F>(&v, a, lda, n, n)?;
    }
    info(inf, 0)
}

// ---------------------------------------------------------- approximate, polar and randomized SVDs

/// the exact SVD's first `keep` singular values to s and, when asked, the first `keep` columns of U (m x keep) and
/// V (n x keep); A is not changed. Returns the singular values (all min(m, n)).
unsafe fn svd_cols<F: Field>(h: &mut Handle, m: c_int, n: c_int, a: u64, lda: c_int, keep: c_int, s: u64,
                             u: Option<(u64, c_int)>, v: Option<(u64, c_int)>) -> R<Vec<f64>> {
    let k = m.min(n);
    let rsz = std::mem::size_of::<F::E>() as u64;
    let es = esz::<F>();
    let ac = copy::<F>(a, lda, m, n)?;
    let st = tmp(k.max(1) as u64 * rsz)?;
    let ut = tmp((m * k).max(1) as u64 * es)?;
    let vt = tmp((n * k).max(1) as u64 * es)?;
    let jobz = (u.is_some() || v.is_some()) as c_int;
    F::svdj(h, jobz, true, m, n, ac.0, m, st.0, ut.0, m, vt.0, n)?;
    let sv: Vec<F::E> = read_slice(st.0, k as usize).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    if keep > 0 {
        write_slice(s, &sv[..keep as usize]).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        if let Some((up, ldu)) = u {
            copy_to::<F>(ut.0, m, up, ldu, m, keep)?;
        }
        if let Some((vp, ldv)) = v {
            copy_to::<F>(vt.0, n, vp, ldv, n, keep)?;
        }
    }
    Ok(sv.iter().map(|x| x.to_f64()).collect())
}

/// gesvdaStridedBatched: the leading `rank` singular triplets of each m x n A (m >= n): S, U (m x rank), V (n x rank),
/// and |A - U S V^H|_F (host h_R_nrmF), the norm of the singular values left out
unsafe fn gesvda<F: Field>(h: cusolverDnHandle_t, jobz: c_int, rank: c_int, m: c_int, n: c_int, a: *const c_void,
                           lda: c_int, sa: i64, s: *mut c_void, ss: i64, u: *mut c_void, ldu: c_int, su: i64,
                           v: *mut c_void, ldv: c_int, sv: i64, inf: *mut c_int, rn: *mut f64, batch: c_int) -> R {
    let h = hd(h)?;
    if !matches!(jobz, 0 | 1) || n < 1 || m < n || rank < 1 || rank > n || lda < m || batch < 0
        || (jobz == 1 && (ldu < m || ldv < n))
    {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (es, rsz) = (esz::<F>(), std::mem::size_of::<F::E>() as u64);
    for i in 0..batch as u64 {
        let vecs = |p: *mut c_void, ld: c_int, st: i64| (jobz == 1).then(|| (p as u64 + i * st as u64 * es, ld));
        let sig = svd_cols::<F>(h, m, n, a as u64 + i * sa as u64 * es, lda, rank, s as u64 + i * ss as u64 * rsz,
                                vecs(u, ldu, su), vecs(v, ldv, sv))?;
        if !rn.is_null() {
            *rn.add(i as usize) = sig[rank as usize..].iter().map(|x| x * x).sum::<f64>().sqrt();
        }
        info(if inf.is_null() { inf } else { inf.add(i as usize) }, 0)?;
    }
    Ok(())
}

/// Xgesvdp: A = U S V^H (V not transposed), econ or full, any m x n; the error estimate (host) is 0
unsafe fn xgesvdp<F: Field>(h: cusolverDnHandle_t, jobz: c_int, econ: c_int, m: i64, n: i64, a: *mut c_void, lda: i64,
                            s: *mut c_void, u: *mut c_void, ldu: i64, v: *mut c_void, ldv: i64, inf: *mut c_int,
                            err: *mut f64) -> R {
    let h = hd(h)?;
    let (m, n, lda, ldu, ldv) = (i32of(m)?, i32of(n)?, i32of(lda)?, i32of(ldu)?, i32of(ldv)?);
    if m < 0 || n < 0 || lda < m.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let ac = copy::<F>(a as u64, lda, m, n)?;
    F::svdj(h, jobz, econ != 0, m, n, ac.0, m, s as u64, u as u64, ldu, v as u64, ldv)?;
    if !err.is_null() {
        *err = 0.0;
    }
    info(inf, 0)
}

/// Xgesvdr: the leading k singular triplets (Srand, and Urand m x k, Vrand n x k for jobu / jobv 'S'), exactly
unsafe fn xgesvdr<F: Field>(h: cusolverDnHandle_t, jobu: c_char, jobv: c_char, m: i64, n: i64, k: i64, a: *mut c_void,
                            lda: i64, s: *mut c_void, u: *mut c_void, ldu: i64, v: *mut c_void, ldv: i64,
                            inf: *mut c_int) -> R {
    let h = hd(h)?;
    let (m, n, k, lda, ldu, ldv) = (i32of(m)?, i32of(n)?, i32of(k)?, i32of(lda)?, i32of(ldu)?, i32of(ldv)?);
    let (ju, jv) = (jobu as u8, jobv as u8);
    if !b"SN".contains(&ju) || !b"SN".contains(&jv) || m < 0 || n < 0 || k < 1 || k > m.min(n) || lda < m.max(1)
        || (ju == b'S' && ldu < m.max(1)) || (jv == b'S' && ldv < n.max(1))
    {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    svd_cols::<F>(h, m, n, a as u64, lda, k, s as u64, (ju == b'S').then(|| (u as u64, ldu)),
                  (jv == b'S').then(|| (v as u64, ldv)))?;
    info(inf, 0)
}

unsafe fn xsyev_batched<F: Field>(h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: i64, a: *mut c_void, lda: i64,
                                  w: *mut c_void, inf: *mut c_int, batch: i64) -> R {
    F::eig_batched(h, jobz, uplo, i32of(n)?, a as u64, i32of(lda)?, w as u64, inf, i32of(batch)?)
}

sdcz! {
    cusolverDnSlauum_bufferSize cusolverDnDlauum_bufferSize cusolverDnClauum_bufferSize cusolverDnZlauum_bufferSize
        (h: cusolverDnHandle_t, _uplo: c_int, n: c_int, _a: *mut c_void, _lda: c_int, lw: *mut c_int) => lw_f(h, n, lw);
    cusolverDnSlauum cusolverDnDlauum cusolverDnClauum cusolverDnZlauum
        (h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, _work: *mut c_void, _lwork: c_int,
         inf: *mut c_int) => lauum(h, uplo, n, a, lda, inf);
    cusolverDnSgesvdaStridedBatched_bufferSize cusolverDnDgesvdaStridedBatched_bufferSize
    cusolverDnCgesvdaStridedBatched_bufferSize cusolverDnZgesvdaStridedBatched_bufferSize
        (h: cusolverDnHandle_t, _jobz: c_int, _rank: c_int, m: c_int, _n: c_int, _a: *const c_void, _lda: c_int,
         _sa: i64, _s: *const c_void, _ss: i64, _u: *const c_void, _ldu: c_int, _su: i64, _v: *const c_void,
         _ldv: c_int, _sv: i64, lw: *mut c_int, _batch: c_int) => lw_f(h, m, lw);
    cusolverDnSgesvdaStridedBatched cusolverDnDgesvdaStridedBatched cusolverDnCgesvdaStridedBatched
    cusolverDnZgesvdaStridedBatched
        (h: cusolverDnHandle_t, jobz: c_int, rank: c_int, m: c_int, n: c_int, a: *const c_void, lda: c_int, sa: i64,
         s: *mut c_void, ss: i64, u: *mut c_void, ldu: c_int, su: i64, v: *mut c_void, ldv: c_int, sv: i64,
         _work: *mut c_void, _lwork: c_int, inf: *mut c_int, rn: *mut f64, batch: c_int)
        => gesvda(h, jobz, rank, m, n, a, lda, sa, s, ss, u, ldu, su, v, ldv, sv, inf, rn, batch);
}

entry! {
    fn cusolverDnXsyevdx_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _jobz: c_int, _range: c_int,
                                    _uplo: c_int, n: i64, _ta: c_int, _a: *const c_void, _lda: i64, _vl: *const c_void,
                                    _vu: *const c_void, _il: i64, _iu: i64, _meig: *mut i64, _tw: c_int,
                                    _w: *const c_void, _tc: c_int, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXsyevdx(h: cusolverDnHandle_t, _p: cusolverDnParams_t, jobz: c_int, range: c_int, uplo: c_int, n: i64,
                         ta: c_int, a: *mut c_void, lda: i64, vl: *const c_void, vu: *const c_void, il: i64, iu: i64,
                         meig: *mut i64, tw: c_int, w: *mut c_void, _tc: c_int, _bd: *mut c_void, _sd: usize,
                         _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        if tw != real_of(ta) {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        by_field!(ta, xevx, h, jobz, range, uplo, n, a, lda, vl, vu, il, iu, meig, w, inf)
    }
    fn cusolverDnXtrtri_bufferSize(h: cusolverDnHandle_t, _uplo: c_int, _diag: c_int, n: i64, _ta: c_int,
                                   _a: *const c_void, _lda: i64, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXtrtri(h: cusolverDnHandle_t, uplo: c_int, diag: c_int, n: i64, ta: c_int, a: *mut c_void, lda: i64,
                        _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        by_field!(ta, xtrtri, h, uplo, diag, n, a, lda, inf)
    }
    fn cusolverDnXgesvdp_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _jobz: c_int, _econ: c_int, m: i64,
                                    n: i64, _ta: c_int, _a: *const c_void, _lda: i64, _ts: c_int, _s: *const c_void,
                                    _tu: c_int, _u: *const c_void, _ldu: i64, _tv: c_int, _v: *const c_void, _ldv: i64,
                                    _tc: c_int, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, m.max(n).max(1) as usize * 8)
    }
    fn cusolverDnXgesvdp(h: cusolverDnHandle_t, _p: cusolverDnParams_t, jobz: c_int, econ: c_int, m: i64, n: i64,
                         ta: c_int, a: *mut c_void, lda: i64, ts: c_int, s: *mut c_void, tu: c_int, u: *mut c_void,
                         ldu: i64, tv: c_int, v: *mut c_void, ldv: i64, _tc: c_int, _bd: *mut c_void, _sd: usize,
                         _bh: *mut c_void, _sh: usize, inf: *mut c_int, err: *mut f64) {
        if ts != real_of(ta) || tu != ta || tv != ta {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        by_field!(ta, xgesvdp, h, jobz, econ, m, n, a, lda, s, u, ldu, v, ldv, inf, err)
    }
    fn cusolverDnXgesvdr_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _jobu: c_char, _jobv: c_char,
                                    m: i64, n: i64, _k: i64, _pp: i64, _niters: i64, _ta: c_int, _a: *const c_void,
                                    _lda: i64, _ts: c_int, _s: *const c_void, _tu: c_int, _u: *const c_void,
                                    _ldu: i64, _tv: c_int, _v: *const c_void, _ldv: i64, _tc: c_int, dev: *mut usize,
                                    host: *mut usize) {
        hd(h)?;
        bytes(dev, host, m.max(n).max(1) as usize * 8)
    }
    fn cusolverDnXgesvdr(h: cusolverDnHandle_t, _p: cusolverDnParams_t, jobu: c_char, jobv: c_char, m: i64, n: i64,
                         k: i64, _pp: i64, _niters: i64, ta: c_int, a: *mut c_void, lda: i64, ts: c_int,
                         s: *mut c_void, tu: c_int, u: *mut c_void, ldu: i64, tv: c_int, v: *mut c_void, ldv: i64,
                         _tc: c_int, _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        if ts != real_of(ta) || tu != ta || tv != ta {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        by_field!(ta, xgesvdr, h, jobu, jobv, m, n, k, a, lda, s, u, ldu, v, ldv, inf)
    }
    fn cusolverDnXsyevBatched_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _jobz: c_int, _uplo: c_int,
                                         n: i64, _ta: c_int, _a: *const c_void, _lda: i64, _tw: c_int,
                                         _w: *const c_void, _tc: c_int, dev: *mut usize, host: *mut usize,
                                         _batch: i64) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXsyevBatched(h: cusolverDnHandle_t, _p: cusolverDnParams_t, jobz: c_int, uplo: c_int, n: i64,
                              ta: c_int, a: *mut c_void, lda: i64, tw: c_int, w: *mut c_void, _tc: c_int,
                              _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize, inf: *mut c_int,
                              batch: i64) {
        if tw != real_of(ta) {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        by_field!(ta, xsyev_batched, h, jobz, uplo, n, a, lda, w, inf, batch)
    }
}

// ------------------------------------------------------------------- symmetric indefinite: sytrf, sytrs, sytri

/// A scalar of the Bunch-Kaufman routines on the host: real, or complex (symmetric, not Hermitian: no conjugates)
trait Num: Copy + std::ops::Add<Output = Self> + std::ops::Sub<Output = Self> + std::ops::Mul<Output = Self> {
    const ZERO: Self;
    const ONE: Self;
    fn div(self, o: Self) -> Self;
    /// |re| + |im| (LAPACK's cabs1: the pivot comparisons)
    fn abs1(self) -> f64;
    fn from(v: &[f64]) -> Self;
    fn put(self, v: &mut [f64]);
    fn conj(self) -> Self;
    fn real(self) -> f64;
    fn of_real(x: f64) -> Self;
}

impl Num for f64 {
    const ZERO: Self = 0.0;
    const ONE: Self = 1.0;
    fn div(self, o: Self) -> Self {
        self / o
    }
    fn abs1(self) -> f64 {
        self.abs()
    }
    fn from(v: &[f64]) -> Self {
        v[0]
    }
    fn put(self, v: &mut [f64]) {
        v[0] = self;
    }
    fn conj(self) -> Self {
        self
    }
    fn real(self) -> f64 {
        self
    }
    fn of_real(x: f64) -> Self {
        x
    }
}

#[derive(Clone, Copy)]
struct Cn(f64, f64);

impl std::ops::Add for Cn {
    type Output = Cn;
    fn add(self, o: Cn) -> Cn {
        Cn(self.0 + o.0, self.1 + o.1)
    }
}
impl std::ops::Sub for Cn {
    type Output = Cn;
    fn sub(self, o: Cn) -> Cn {
        Cn(self.0 - o.0, self.1 - o.1)
    }
}
impl std::ops::Mul for Cn {
    type Output = Cn;
    fn mul(self, o: Cn) -> Cn {
        Cn(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
}

impl Num for Cn {
    const ZERO: Self = Cn(0.0, 0.0);
    const ONE: Self = Cn(1.0, 0.0);
    fn div(self, o: Self) -> Self {
        // Smith's division
        if o.1.abs() <= o.0.abs() {
            let r = o.1 / o.0;
            let d = o.0 + o.1 * r;
            Cn((self.0 + self.1 * r) / d, (self.1 - self.0 * r) / d)
        } else {
            let r = o.0 / o.1;
            let d = o.0 * r + o.1;
            Cn((self.0 * r + self.1) / d, (self.1 * r - self.0) / d)
        }
    }
    fn abs1(self) -> f64 {
        self.0.abs() + self.1.abs()
    }
    fn from(v: &[f64]) -> Self {
        Cn(v[0], v[1])
    }
    fn put(self, v: &mut [f64]) {
        v[0] = self.0;
        v[1] = self.1;
    }
    fn conj(self) -> Self {
        Cn(self.0, -self.1)
    }
    fn real(self) -> f64 {
        self.0
    }
    fn of_real(x: f64) -> Self {
        Cn(x, 0.0)
    }
}

/// a column-major n x n matrix on the host
struct Sq<N> {
    n: usize,
    v: Vec<N>,
}

impl<N: Num> Sq<N> {
    fn at(&self, i: usize, j: usize) -> N {
        self.v[i + j * self.n]
    }
    fn set(&mut self, i: usize, j: usize, x: N) {
        self.v[i + j * self.n] = x;
    }
    fn swap(&mut self, a: (usize, usize), b: (usize, usize)) {
        self.v.swap(a.0 + a.1 * self.n, b.0 + b.1 * self.n);
    }
}

/// the first index of the largest abs1 in `it` (LAPACK's i?amax), with that value
fn amax<N: Num>(it: impl Iterator<Item = (usize, N)>) -> (usize, f64) {
    let mut best = (0, -1.0);
    for (i, x) in it {
        let v = x.abs1();
        if v > best.1 {
            best = (i, v);
        }
    }
    best
}

/// Bunch-Kaufman (diagonal pivoting) A = L D L^T or U D U^T in place, as LAPACK's ?sytf2 (the same pivots and
/// factors, ipiv in LAPACK's convention: 1-based; a 2 x 2 block's two entries both -p). Returns the info: k + 1 for
/// the first exactly zero D(k, k).
fn bk_factor<N: Num>(a: &mut Sq<N>, lower: bool, ipiv: &mut [i64]) -> c_int {
    let n = a.n;
    let alpha = (1.0 + 17f64.sqrt()) / 8.0;
    let mut info = 0;
    let mut kk_ = if lower { 0isize } else { n as isize - 1 };
    while if lower { (kk_ as usize) < n } else { kk_ >= 0 } {
        let k = kk_ as usize;
        let mut kstep = 1;
        let absakk = a.at(k, k).abs1();
        let (imax, colmax) = if lower {
            if k + 1 < n { amax((k + 1..n).map(|i| (i, a.at(i, k)))) } else { (k, 0.0) }
        } else if k > 0 {
            amax((0..k).map(|i| (i, a.at(i, k))))
        } else {
            (k, 0.0)
        };
        let kp;
        if absakk.max(colmax) == 0.0 || absakk.is_nan() {
            if info == 0 {
                info = k as c_int + 1;
            }
            kp = k;
        } else if absakk >= alpha * colmax {
            kp = k;
        } else {
            // the largest off-diagonal entry in row / column imax
            let mut rowmax = if lower {
                amax((k..imax).map(|j| (j, a.at(imax, j)))).1
            } else {
                amax((imax + 1..=k).map(|j| (j, a.at(imax, j)))).1
            };
            if lower && imax + 1 < n {
                rowmax = rowmax.max(amax((imax + 1..n).map(|i| (i, a.at(i, imax)))).1);
            } else if !lower && imax > 0 {
                rowmax = rowmax.max(amax((0..imax).map(|i| (i, a.at(i, imax)))).1);
            }
            if absakk >= alpha * colmax * (colmax / rowmax) {
                kp = k;
            } else if a.at(imax, imax).abs1() >= alpha * rowmax {
                kp = imax;
            } else {
                kp = imax;
                kstep = 2;
            }
        }
        let kk = if lower { k + kstep - 1 } else { k + 1 - kstep };
        if kp != kk {
            // rows and columns kk and kp of the trailing (leading) submatrix interchanged
            if lower {
                for i in kp + 1..n {
                    a.swap((i, kk), (i, kp));
                }
                for j in kk + 1..kp {
                    a.swap((j, kk), (kp, j));
                }
            } else {
                for i in 0..kp {
                    a.swap((i, kk), (i, kp));
                }
                for j in kp + 1..kk {
                    a.swap((j, kk), (kp, j));
                }
            }
            a.swap((kk, kk), (kp, kp));
            if kstep == 2 {
                if lower {
                    a.swap((k + 1, k), (kp, k));
                } else {
                    a.swap((k - 1, k), (kp, k));
                }
            }
        }
        if kstep == 1 {
            let rng: Vec<usize> = if lower { (k + 1..n).collect() } else { (0..k).collect() };
            if !rng.is_empty() && a.at(k, k).abs1() != 0.0 {
                let r1 = N::ONE.div(a.at(k, k));
                for &j in &rng {
                    let ajk = a.at(j, k) * r1;
                    let (i0, i1) = if lower { (j, n) } else { (0, j + 1) };
                    for i in i0..i1 {
                        let x = a.at(i, j) - a.at(i, k) * ajk;
                        a.set(i, j, x);
                    }
                }
                for &i in &rng {
                    let x = a.at(i, k) * r1;
                    a.set(i, k, x);
                }
            }
        } else if lower {
            if k + 2 < n {
                let d21 = a.at(k + 1, k);
                let d11 = a.at(k + 1, k + 1).div(d21);
                let d22 = a.at(k, k).div(d21);
                let t = N::ONE.div(d11 * d22 - N::ONE);
                let d21 = t.div(d21);
                for j in k + 2..n {
                    let wk = d21 * (d11 * a.at(j, k) - a.at(j, k + 1));
                    let wkp1 = d21 * (d22 * a.at(j, k + 1) - a.at(j, k));
                    for i in j..n {
                        let x = a.at(i, j) - (a.at(i, k) * wk + a.at(i, k + 1) * wkp1);
                        a.set(i, j, x);
                    }
                    a.set(j, k, wk);
                    a.set(j, k + 1, wkp1);
                }
            }
        } else if k > 1 {
            let d12 = a.at(k - 1, k);
            let d22 = a.at(k - 1, k - 1).div(d12);
            let d11 = a.at(k, k).div(d12);
            let t = N::ONE.div(d11 * d22 - N::ONE);
            let d12 = t.div(d12);
            for j in (0..k - 1).rev() {
                let wkm1 = d12 * (d11 * a.at(j, k - 1) - a.at(j, k));
                let wk = d12 * (d22 * a.at(j, k) - a.at(j, k - 1));
                for i in 0..=j {
                    let x = a.at(i, j) - (a.at(i, k) * wk + a.at(i, k - 1) * wkm1);
                    a.set(i, j, x);
                }
                a.set(j, k, wk);
                a.set(j, k - 1, wkm1);
            }
        }
        let p = kp as i64 + 1;
        if kstep == 1 {
            ipiv[k] = p;
        } else if lower {
            ipiv[k] = -p;
            ipiv[k + 1] = -p;
        } else {
            ipiv[k] = -p;
            ipiv[k - 1] = -p;
        }
        kk_ += if lower { kstep as isize } else { -(kstep as isize) };
    }
    info
}

/// Solve A X = B (B n x nrhs, column-major, ld n) from bk_factor's factors, as LAPACK's ?sytrs
fn bk_solve<N: Num>(a: &Sq<N>, lower: bool, ipiv: &[i64], b: &mut [N], nrhs: usize) {
    let n = a.n;
    let swap_rows = |b: &mut [N], r: usize, s: usize| {
        if r != s {
            for c in 0..nrhs {
                b.swap(r + c * n, s + c * n);
            }
        }
    };
    // the 2 x 2 block (p, q) of D (p < q) applied inverse to rows p and q
    let solve2 = |b: &mut [N], p: usize, q: usize| {
        let off = if lower { a.at(q, p) } else { a.at(p, q) };
        let dp = a.at(p, p).div(off);
        let dq = a.at(q, q).div(off);
        let denom = dp * dq - N::ONE;
        for c in 0..nrhs {
            let bp = b[p + c * n].div(off);
            let bq = b[q + c * n].div(off);
            b[p + c * n] = (dq * bp - bq).div(denom);
            b[q + c * n] = (dp * bq - bp).div(denom);
        }
    };
    if lower {
        // L D X = B
        let mut k = 0;
        while k < n {
            if ipiv[k] > 0 {
                swap_rows(b, k, ipiv[k] as usize - 1);
                for c in 0..nrhs {
                    let bk = b[k + c * n];
                    for i in k + 1..n {
                        b[i + c * n] = b[i + c * n] - a.at(i, k) * bk;
                    }
                    b[k + c * n] = bk.div(a.at(k, k));
                }
                k += 1;
            } else {
                swap_rows(b, k + 1, (-ipiv[k]) as usize - 1);
                for c in 0..nrhs {
                    let (b0, b1) = (b[k + c * n], b[k + 1 + c * n]);
                    for i in k + 2..n {
                        b[i + c * n] = b[i + c * n] - (a.at(i, k) * b0 + a.at(i, k + 1) * b1);
                    }
                }
                solve2(b, k, k + 1);
                k += 2;
            }
        }
        // L^T X = B
        let mut k = n as isize - 1;
        while k >= 0 {
            let ku = k as usize;
            let dot = |b: &[N], col: usize, c: usize| {
                let mut s = N::ZERO;
                for i in ku + 1..n {
                    s = s + a.at(i, col) * b[i + c * n];
                }
                s
            };
            if ipiv[ku] > 0 {
                for c in 0..nrhs {
                    let s = dot(b, ku, c);
                    b[ku + c * n] = b[ku + c * n] - s;
                }
                swap_rows(b, ku, ipiv[ku] as usize - 1);
                k -= 1;
            } else {
                for c in 0..nrhs {
                    let (s0, s1) = (dot(b, ku, c), dot(b, ku - 1, c));
                    b[ku + c * n] = b[ku + c * n] - s0;
                    b[ku - 1 + c * n] = b[ku - 1 + c * n] - s1;
                }
                swap_rows(b, ku, (-ipiv[ku]) as usize - 1);
                k -= 2;
            }
        }
    } else {
        // U D X = B
        let mut k = n as isize - 1;
        while k >= 0 {
            let ku = k as usize;
            if ipiv[ku] > 0 {
                swap_rows(b, ku, ipiv[ku] as usize - 1);
                for c in 0..nrhs {
                    let bk = b[ku + c * n];
                    for i in 0..ku {
                        b[i + c * n] = b[i + c * n] - a.at(i, ku) * bk;
                    }
                    b[ku + c * n] = bk.div(a.at(ku, ku));
                }
                k -= 1;
            } else {
                swap_rows(b, ku - 1, (-ipiv[ku]) as usize - 1);
                for c in 0..nrhs {
                    let (b0, b1) = (b[ku - 1 + c * n], b[ku + c * n]);
                    for i in 0..ku - 1 {
                        b[i + c * n] = b[i + c * n] - (a.at(i, ku - 1) * b0 + a.at(i, ku) * b1);
                    }
                }
                solve2(b, ku - 1, ku);
                k -= 2;
            }
        }
        // U^T X = B
        let mut k = 0;
        while k < n {
            let dot = |b: &[N], col: usize, c: usize| {
                let mut s = N::ZERO;
                for i in 0..k {
                    s = s + a.at(i, col) * b[i + c * n];
                }
                s
            };
            if ipiv[k] > 0 {
                for c in 0..nrhs {
                    let s = dot(b, k, c);
                    b[k + c * n] = b[k + c * n] - s;
                }
                swap_rows(b, k, ipiv[k] as usize - 1);
                k += 1;
            } else {
                for c in 0..nrhs {
                    let (s0, s1) = (dot(b, k, c), dot(b, k + 1, c));
                    b[k + c * n] = b[k + c * n] - s0;
                    b[k + 1 + c * n] = b[k + 1 + c * n] - s1;
                }
                swap_rows(b, k, (-ipiv[k]) as usize - 1);
                k += 2;
            }
        }
    }
}

unsafe fn load_n<F: Field, N: Num>(a: u64, lda: c_int, m: c_int, n: c_int) -> R<Vec<N>> {
    Ok(load::<F>(a, lda, m, n)?.chunks(F::K).map(N::from).collect())
}

unsafe fn store_n<F: Field, N: Num>(v: &[N], a: u64, lda: c_int, m: c_int, n: c_int) -> R {
    let mut f = vec![0.0; F::K * v.len()];
    for (x, o) in v.iter().zip(f.chunks_mut(F::K)) {
        x.put(o);
    }
    store::<F>(&f, a, lda, m, n)
}

/// the Bunch-Kaufman routines on the host for real (f64) or complex (Cn) arithmetic: A and B are read into host
/// memory once (shared with the GPU on Apple silicon) and written back. The algorithm is sequential (the pivot
/// search of each step needs the previous step's update), as LAPACK's unblocked one
trait Sym: Field {
    unsafe fn sytrf(uplo: c_int, n: c_int, a: u64, lda: c_int, ipiv: &mut [i64]) -> R<c_int>;
    unsafe fn sytrs(uplo: c_int, n: c_int, nrhs: c_int, a: u64, lda: c_int, ipiv: &[i64], b: u64, ldb: c_int) -> R;
    /// the inverse's `uplo` triangle from the factors in A; Ok(k + 1) (A unchanged) if D(k, k) = 0
    unsafe fn sytri(uplo: c_int, n: c_int, a: u64, lda: c_int, ipiv: &[i64]) -> R<c_int>;
}

unsafe fn sytrf_n<F: Field, N: Num>(uplo: c_int, n: c_int, a: u64, lda: c_int, ipiv: &mut [i64]) -> R<c_int> {
    let mut m = Sq { n: n as usize, v: load_n::<F, N>(a, lda, n, n)? };
    let info = bk_factor(&mut m, uplo == LOWER, ipiv);
    store_n::<F, N>(&m.v, a, lda, n, n)?;
    Ok(info)
}

unsafe fn sytrs_n<F: Field, N: Num>(uplo: c_int, n: c_int, nrhs: c_int, a: u64, lda: c_int, ipiv: &[i64], b: u64,
                                    ldb: c_int) -> R {
    let m = Sq { n: n as usize, v: load_n::<F, N>(a, lda, n, n)? };
    let mut x = load_n::<F, N>(b, ldb, n, nrhs)?;
    bk_solve(&m, uplo == LOWER, ipiv, &mut x, nrhs as usize);
    store_n::<F, N>(&x, b, ldb, n, nrhs)
}

unsafe fn sytri_n<F: Field, N: Num>(uplo: c_int, n: c_int, a: u64, lda: c_int, ipiv: &[i64]) -> R<c_int> {
    let nu = n as usize;
    let m = Sq { n: nu, v: load_n::<F, N>(a, lda, n, n)? };
    for k in 0..nu {
        if ipiv[k] > 0 && m.at(k, k).abs1() == 0.0 {
            return Ok(k as c_int + 1);
        }
    }
    let mut x = vec![N::ZERO; nu * nu];
    for i in 0..nu {
        x[i + i * nu] = N::ONE;
    }
    bk_solve(&m, uplo == LOWER, ipiv, &mut x, nu);
    // only `uplo`'s triangle of A is written, the other keeps what it held
    let mut out = m.v;
    for j in 0..nu {
        for i in 0..nu {
            if if uplo == LOWER { i >= j } else { i <= j } {
                out[i + j * nu] = x[i + j * nu];
            }
        }
    }
    store_n::<F, N>(&out, a, lda, n, n)?;
    Ok(0)
}

impl<T: Elem> Sym for Re<T> {
    unsafe fn sytrf(uplo: c_int, n: c_int, a: u64, lda: c_int, ipiv: &mut [i64]) -> R<c_int> {
        sytrf_n::<Self, f64>(uplo, n, a, lda, ipiv)
    }
    unsafe fn sytrs(uplo: c_int, n: c_int, nrhs: c_int, a: u64, lda: c_int, ipiv: &[i64], b: u64, ldb: c_int) -> R {
        sytrs_n::<Self, f64>(uplo, n, nrhs, a, lda, ipiv, b, ldb)
    }
    unsafe fn sytri(uplo: c_int, n: c_int, a: u64, lda: c_int, ipiv: &[i64]) -> R<c_int> {
        sytri_n::<Self, f64>(uplo, n, a, lda, ipiv)
    }
}

impl<T: complex::CElem> Sym for Co<T> {
    unsafe fn sytrf(uplo: c_int, n: c_int, a: u64, lda: c_int, ipiv: &mut [i64]) -> R<c_int> {
        sytrf_n::<Self, Cn>(uplo, n, a, lda, ipiv)
    }
    unsafe fn sytrs(uplo: c_int, n: c_int, nrhs: c_int, a: u64, lda: c_int, ipiv: &[i64], b: u64, ldb: c_int) -> R {
        sytrs_n::<Self, Cn>(uplo, n, nrhs, a, lda, ipiv, b, ldb)
    }
    unsafe fn sytri(uplo: c_int, n: c_int, a: u64, lda: c_int, ipiv: &[i64]) -> R<c_int> {
        sytri_n::<Self, Cn>(uplo, n, a, lda, ipiv)
    }
}

fn sym_ok(uplo: c_int, n: i64, lda: i64) -> R {
    if !matches!(uplo, LOWER | UPPER) || n < 0 || lda < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    Ok(())
}

/// ipiv (device memory) of n 32-bit (wide: 64-bit) entries
unsafe fn piv_read(p: u64, n: usize, wide: bool) -> R<Vec<i64>> {
    if n == 0 {
        return Ok(vec![]);
    }
    if wide {
        read_slice::<i64>(p, n).ok_or(CUSOLVER_STATUS_INVALID_VALUE)
    } else {
        Ok(read_slice::<i32>(p, n).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?.iter().map(|&x| x as i64).collect())
    }
}

unsafe fn piv_write(p: u64, v: &[i64], wide: bool) -> R {
    if v.is_empty() {
        return Ok(());
    }
    if wide {
        write_slice(p, v).ok_or(CUSOLVER_STATUS_INVALID_VALUE)
    } else {
        let w: Vec<i32> = v.iter().map(|&x| x as i32).collect();
        write_slice(p, &w).ok_or(CUSOLVER_STATUS_INVALID_VALUE)
    }
}

/// sytrf: A = L D L^T (U D U^T) with Bunch-Kaufman pivoting, as LAPACK's; info k + 1 if D(k, k) is exactly zero
unsafe fn sytrf_entry<F: Sym>(h: cusolverDnHandle_t, uplo: c_int, n: i64, a: *mut c_void, lda: i64, ipiv: u64,
                              wide: bool, inf: *mut c_int) -> R {
    hd(h)?;
    sym_ok(uplo, n, lda)?;
    let (n, lda) = (i32of(n)?, i32of(lda)?);
    if n > 0 && ipiv == 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mut piv = vec![0i64; n as usize];
    let r = if n > 0 { F::sytrf(uplo, n, a as u64, lda, &mut piv)? } else { 0 };
    piv_write(ipiv, &piv, wide)?;
    info(inf, r)
}

unsafe fn sytrs_entry<F: Sym>(h: cusolverDnHandle_t, uplo: c_int, n: i64, nrhs: i64, a: *const c_void, lda: i64,
                              ipiv: u64, wide: bool, b: *mut c_void, ldb: i64, inf: *mut c_int) -> R {
    hd(h)?;
    sym_ok(uplo, n, lda)?;
    if nrhs < 0 || ldb < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n > 0 && nrhs > 0 {
        let piv = piv_read(ipiv, n as usize, wide)?;
        if piv.iter().any(|&p| p == 0 || p.abs() > n) {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        F::sytrs(uplo, i32of(n)?, i32of(nrhs)?, a as u64, i32of(lda)?, &piv, b as u64, i32of(ldb)?)?;
    }
    info(inf, 0)
}

unsafe fn sytri_entry<F: Sym>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
                              ipiv: *const c_int, inf: *mut c_int) -> R {
    hd(h)?;
    sym_ok(uplo, n as i64, lda as i64)?;
    let mut r = 0;
    if n > 0 {
        let piv = piv_read(ipiv as u64, n as usize, false)?;
        if piv.iter().any(|&p| p == 0 || p.abs() > n as i64) {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        r = F::sytri(uplo, n, a as u64, lda, &piv)?;
    }
    info(inf, r)
}

/// a generic API routine for the data type, of the Sym routines
macro_rules! by_sym {
    ($dt:expr, $f:ident, $($a:expr),*) => {
        match $dt {
            CUDA_R_32F => $f::<Re<f32>>($($a),*),
            CUDA_R_64F => $f::<Re<f64>>($($a),*),
            complex::CUDA_C_32F => $f::<Co<f32>>($($a),*),
            complex::CUDA_C_64F => $f::<Co<f64>>($($a),*),
            _ => Err(CUSOLVER_STATUS_NOT_SUPPORTED),
        }
    };
}

sdcz! {
    cusolverDnSsytrf_bufferSize cusolverDnDsytrf_bufferSize cusolverDnCsytrf_bufferSize cusolverDnZsytrf_bufferSize
        (h: cusolverDnHandle_t, n: c_int, _a: *mut c_void, _lda: c_int, lw: *mut c_int) => lw_f(h, n, lw);
    cusolverDnSsytri_bufferSize cusolverDnDsytri_bufferSize cusolverDnCsytri_bufferSize cusolverDnZsytri_bufferSize
        (h: cusolverDnHandle_t, _uplo: c_int, n: c_int, _a: *mut c_void, _lda: c_int, _ipiv: *const c_int,
         lw: *mut c_int) => lw_f(h, n, lw);
    cusolverDnSsytri cusolverDnDsytri cusolverDnCsytri cusolverDnZsytri
        (h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, ipiv: *const c_int,
         _work: *mut c_void, _lwork: c_int, inf: *mut c_int) => sytri_entry(h, uplo, n, a, lda, ipiv, inf);
}

entry! {
    fn cusolverDnSsytrf(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, ipiv: *mut c_int,
                        _work: *mut c_void, _lwork: c_int, inf: *mut c_int) {
        sytrf_entry::<Re<f32>>(h, uplo, n as i64, a, lda as i64, ipiv as u64, false, inf)
    }
    fn cusolverDnDsytrf(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, ipiv: *mut c_int,
                        _work: *mut c_void, _lwork: c_int, inf: *mut c_int) {
        sytrf_entry::<Re<f64>>(h, uplo, n as i64, a, lda as i64, ipiv as u64, false, inf)
    }
    fn cusolverDnCsytrf(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, ipiv: *mut c_int,
                        _work: *mut c_void, _lwork: c_int, inf: *mut c_int) {
        sytrf_entry::<Co<f32>>(h, uplo, n as i64, a, lda as i64, ipiv as u64, false, inf)
    }
    fn cusolverDnZsytrf(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, ipiv: *mut c_int,
                        _work: *mut c_void, _lwork: c_int, inf: *mut c_int) {
        sytrf_entry::<Co<f64>>(h, uplo, n as i64, a, lda as i64, ipiv as u64, false, inf)
    }
    fn cusolverDnXsytrf_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _uplo: c_int, n: i64, _ta: c_int,
                                   _a: *const c_void, _lda: i64, _ipiv: *const i64, _tc: c_int, dev: *mut usize,
                                   host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXsytrf(h: cusolverDnHandle_t, _p: cusolverDnParams_t, uplo: c_int, n: i64, ta: c_int, a: *mut c_void,
                        lda: i64, ipiv: *mut i64, _tc: c_int, _bd: *mut c_void, _sd: usize, _bh: *mut c_void,
                        _sh: usize, inf: *mut c_int) {
        by_sym!(ta, sytrf_entry, h, uplo, n, a, lda, ipiv as u64, true, inf)
    }
    fn cusolverDnXsytrs_bufferSize(h: cusolverDnHandle_t, _uplo: c_int, n: i64, _nrhs: i64, _ta: c_int,
                                   _a: *const c_void, _lda: i64, _ipiv: *const i64, _tb: c_int, _b: *const c_void,
                                   _ldb: i64, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXsytrs(h: cusolverDnHandle_t, uplo: c_int, n: i64, nrhs: i64, ta: c_int, a: *const c_void, lda: i64,
                        ipiv: *const i64, tb: c_int, b: *mut c_void, ldb: i64, _bd: *mut c_void, _sd: usize,
                        _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        if tb != ta {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        by_sym!(ta, sytrs_entry, h, uplo, n, nrhs, a, lda, ipiv as u64, true, b, ldb, inf)
    }
}

mod more;
mod lapack;
