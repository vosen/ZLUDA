//! cuSOLVER's complex (C / Z) LU and Cholesky: getrf (with partial pivoting, or none for a null ipiv), getrs, potrf,
//! potrs, potrfBatched, potrsBatched, their buffer-size queries and the generic API's (cusolverDnX*) CUDA_C_32F /
//! CUDA_C_64F forms. Blocked right-looking like the real ones (src/solver.rs): each 32-column panel by the kernels
//! {q}getf2r / {q}getf2r1 / {q}getf2 and {q}potf2 (solver/gen_extra.py), the row interchanges outside it by
//! {q}laswp, the rest by cuBLAS's complex trsm, gemm and herk (src/blas.rs). QR (geqrf, ungqr, unmqr) by
//! {q}geqr2r / {q}geqr2 panels and blocked reflectors; the eigenproblem and SVD in complex/eig.rs.

use super::*;
use crate::blas::Cx;

pub(super) const CUDA_C_32F: c_int = 4;
pub(super) const CUDA_C_64F: c_int = 5;

pub(super) trait CElem: Elem {
    const Q: &'static str;
    /// {q}getf2r's SIMD groups at most (solver/gen_extra.py's GROUPS)
    const GROUPS: u32;
}
impl CElem for f32 {
    const Q: &'static str = "c";
    const GROUPS: u32 = 32;
}
impl CElem for f64 {
    const Q: &'static str = "z";
    const GROUPS: u32 = 16;
}

fn cx<T: Elem>(re: f64) -> Cx<T> {
    [T::from_f64(re), T::from_f64(0.0)]
}

/// A(i, j)'s address
fn ca<T: Elem>(a: u64, lda: c_int, i: c_int, j: c_int) -> u64 {
    a + (i as u64 + j as u64 * lda as u64) * 2 * std::mem::size_of::<T>() as u64
}

/// the interchanges piv[0 .. k) (1-based) on the n columns of B, in order or backwards
unsafe fn laswp<T: CElem>(piv: &[i32], n: c_int, b: u64, ldb: c_int, rev: bool) -> R {
    if piv.is_empty() || n == 0 {
        return Ok(());
    }
    let pv = Tmp::with(piv).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    klaunch(&format!("{}laswp", T::Q), grid1(n as u64, 256), 256, &[
        i32a(n), i32a(ldb), i32a(0), i32a(piv.len() as c_int), ptr(b), ptr(pv.0), i32a(rev as c_int), i32a(0),
    ])
}

pub(super) unsafe fn getrf<T: CElem>(bh: cublasHandle_t, m: c_int, n: c_int, a: u64, lda: c_int, pivot: bool) -> R<(Vec<i32>, c_int)> {
    if m < 0 || n < 0 || lda < m.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let kmin = m.min(n);
    if kmin == 0 {
        return Ok((vec![], 0));
    }
    let pv = tmp(kmin as u64 * 4)?;
    let inf = Tmp::with(&[0i32]).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    let (one, mone) = (cx::<T>(1.0), cx::<T>(-1.0));
    let mut jj = 0;
    while jj < kmin {
        let jb = NB.min(kmin - jj);
        // a thread per row with the row in registers (getf2r; getf2r1 for one SIMD group) up to the rows its
        // registers and threadgroup buffers allow, taller panels in device memory (getf2)
        let rows = (m - jj) as u32;
        let reg = std::env::var("ZLUDA_SOLVER_CREG").map(|v| v != "0").unwrap_or(true)
            && rows <= LIB.max_block(&format!("{}getf2r", T::Q)).min(T::GROUPS * 32);
        let (kname, threads) = if reg && rows <= 32 {
            (format!("{}getf2r1", T::Q), 32)
        } else if reg {
            (format!("{}getf2r", T::Q), rows.div_ceil(32) * 32)
        } else {
            (format!("{}getf2", T::Q), rows.div_ceil(32).clamp(1, 8) * 32)
        };
        klaunch(&kname, 1, threads, &[
            i32a(m), i32a(jb), i32a(lda), i32a(jj), ptr(a), ptr(pv.0), ptr(inf.0), i32a(pivot as c_int),
        ])?;
        if n > jb && pivot {
            klaunch(&format!("{}laswp", T::Q), grid1(n as u64, 256), 256, &[
                i32a(n), i32a(lda), i32a(jj), i32a(jb), ptr(a), ptr(pv.0), i32a(0), i32a(1),
            ])?;
        }
        if jj + jb < n {
            bl(blas::ctrsm::<T>(bh, LEFT, LOWER, OP_N, UNIT, jb, n - jj - jb, &one, ca::<T>(a, lda, jj, jj), lda,
                                ca::<T>(a, lda, jj, jj + jb), lda))?;
            if jj + jb < m {
                bl(blas::cgemm::<T>(bh, OP_N, OP_N, m - jj - jb, n - jj - jb, jb, &mone, ca::<T>(a, lda, jj + jb, jj), lda,
                                    0, ca::<T>(a, lda, jj, jj + jb), lda, 0, &one, ca::<T>(a, lda, jj + jb, jj + jb), lda,
                                    0, 1))?;
            }
        }
        jj += jb;
    }
    let piv = read_slice::<i32>(pv.0, kmin as usize).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    let info: i32 = read(inf.0).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    Ok((piv, info))
}

pub(super) unsafe fn getrs<T: CElem>(bh: cublasHandle_t, trans: c_int, n: c_int, nrhs: c_int, a: u64, lda: c_int, piv: Option<&[i32]>,
                          b: u64, ldb: c_int) -> R {
    if !matches!(trans, OP_N | OP_T | OP_C) || n < 0 || nrhs < 0 || lda < n.max(1) || ldb < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 || nrhs == 0 {
        return Ok(());
    }
    let one = cx::<T>(1.0);
    if trans == OP_N {
        if let Some(p) = piv {
            laswp::<T>(p, nrhs, b, ldb, false)?;
        }
        bl(blas::ctrsm::<T>(bh, LEFT, LOWER, OP_N, UNIT, n, nrhs, &one, a, lda, b, ldb))?;
        bl(blas::ctrsm::<T>(bh, LEFT, UPPER, OP_N, NON_UNIT, n, nrhs, &one, a, lda, b, ldb))
    } else {
        bl(blas::ctrsm::<T>(bh, LEFT, UPPER, trans, NON_UNIT, n, nrhs, &one, a, lda, b, ldb))?;
        bl(blas::ctrsm::<T>(bh, LEFT, LOWER, trans, UNIT, n, nrhs, &one, a, lda, b, ldb))?;
        match piv {
            Some(p) => laswp::<T>(p, nrhs, b, ldb, true),
            None => Ok(()),
        }
    }
}

/// potrf: A = L L^H (lower) or U^H U (upper) in place; info = the order of the first non-positive leading minor
pub(super) unsafe fn potrf<T: CElem>(h: &mut Handle, uplo: c_int, n: c_int, a: u64, lda: c_int) -> R<c_int> {
    if !matches!(uplo, LOWER | UPPER) || n < 0 || lda < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let bh = h.bh();
    let (one, mone) = (cx::<T>(1.0), cx::<T>(-1.0));
    let inf = Tmp::with(&[0i32]).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    let mut jj = 0;
    while jj < n {
        let jb = NB.min(n - jj);
        klaunch(&format!("{}potf2", T::Q), 1, 32, &[i32a(jb), i32a(lda), i32a(uplo), i32a(jj), ptr(a), ptr(inf.0)])?;
        let i: i32 = read(inf.0).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
        if i != 0 {
            return Ok(i);
        }
        let rest = n - jj - jb;
        if rest > 0 {
            let d = ca::<T>(a, lda, jj, jj);
            if uplo == LOWER {
                let l21 = ca::<T>(a, lda, jj + jb, jj);
                bl(blas::ctrsm::<T>(bh, RIGHT, LOWER, OP_C, NON_UNIT, rest, jb, &one, d, lda, l21, lda))?;
                bl(blas::cherk::<T>(bh, true, LOWER, OP_N, rest, jb, mone, l21, lda, l21, lda, one,
                                    ca::<T>(a, lda, jj + jb, jj + jb), lda, false))?;
            } else {
                let u12 = ca::<T>(a, lda, jj, jj + jb);
                bl(blas::ctrsm::<T>(bh, LEFT, UPPER, OP_C, NON_UNIT, jb, rest, &one, d, lda, u12, lda))?;
                bl(blas::cherk::<T>(bh, true, UPPER, OP_C, rest, jb, mone, u12, lda, u12, lda, one,
                                    ca::<T>(a, lda, jj + jb, jj + jb), lda, false))?;
            }
        }
        jj += jb;
    }
    Ok(0)
}

unsafe fn potrs<T: CElem>(h: &mut Handle, uplo: c_int, n: c_int, nrhs: c_int, a: u64, lda: c_int, b: u64, ldb: c_int) -> R {
    if !matches!(uplo, LOWER | UPPER) || n < 0 || nrhs < 0 || lda < n.max(1) || ldb < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 || nrhs == 0 {
        return Ok(());
    }
    let bh = h.bh();
    let one = cx::<T>(1.0);
    let (first, second) = if uplo == LOWER { (OP_N, OP_C) } else { (OP_C, OP_N) };
    bl(blas::ctrsm::<T>(bh, LEFT, uplo, first, NON_UNIT, n, nrhs, &one, a, lda, b, ldb))?;
    bl(blas::ctrsm::<T>(bh, LEFT, uplo, second, NON_UNIT, n, nrhs, &one, a, lda, b, ldb))
}

// ------------------------------------------------------------------------------------------------- entries

pub(super) unsafe fn getrf_entry<T: CElem>(h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int,
                                           ipiv: *mut c_void, wide: bool, inf: *mut c_int) -> R {
    let h = hd(h)?;
    let (piv, i) = getrf::<T>(h.bh(), m, n, a as u64, lda, !ipiv.is_null())?;
    if !ipiv.is_null() {
        if wide {
            let p: Vec<i64> = piv.iter().map(|&x| x as i64).collect();
            write_slice(ipiv as u64, &p)
        } else {
            write_slice(ipiv as u64, &piv)
        }
        .ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    }
    info(inf, i)
}

pub(super) unsafe fn getrs_entry<T: CElem>(h: cusolverDnHandle_t, trans: c_int, n: c_int, nrhs: c_int, a: *const c_void,
                                           lda: c_int, ipiv: *const c_void, wide: bool, b: *mut c_void, ldb: c_int,
                                           inf: *mut c_int) -> R {
    let h = hd(h)?;
    let piv: Option<Vec<i32>> = if ipiv.is_null() {
        None
    } else if wide {
        let p: Vec<i64> = read_slice(ipiv as u64, n.max(0) as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        Some(p.iter().map(|&x| x as i32).collect())
    } else {
        Some(read_slice(ipiv as u64, n.max(0) as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?)
    };
    if let Some(p) = &piv {
        if p.iter().any(|&x| x < 1 || x > n) {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
    }
    getrs::<T>(h.bh(), trans, n, nrhs, a as u64, lda, piv.as_deref(), b as u64, ldb)?;
    info(inf, 0)
}

pub(super) unsafe fn potrf_entry<T: CElem>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
                                           inf: *mut c_int) -> R {
    let i = potrf::<T>(hd(h)?, uplo, n, a as u64, lda)?;
    info(inf, i)
}

pub(super) unsafe fn potrs_entry<T: CElem>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, nrhs: c_int, a: *const c_void,
                                           lda: c_int, b: *mut c_void, ldb: c_int, inf: *mut c_int) -> R {
    potrs::<T>(hd(h)?, uplo, n, nrhs, a as u64, lda, b as u64, ldb)?;
    info(inf, 0)
}

unsafe fn potrf_batched<T: CElem>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut *mut c_void, lda: c_int,
                                  inf: *mut c_int, batch: c_int) -> R {
    let h = hd(h)?;
    if batch < 0 || a.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let ptrs: Vec<u64> = read_slice(a as u64, batch as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    for (i, &p) in ptrs.iter().enumerate() {
        let r = potrf::<T>(h, uplo, n, p, lda)?;
        info(if inf.is_null() { inf } else { inf.add(i) }, r)?;
    }
    Ok(())
}

unsafe fn potrs_batched<T: CElem>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, nrhs: c_int, a: *mut *mut c_void,
                                  lda: c_int, b: *mut *mut c_void, ldb: c_int, inf: *mut c_int, batch: c_int) -> R {
    let h = hd(h)?;
    // cuSOLVER's potrsBatched supports nrhs = 1 only
    if batch < 0 || a.is_null() || b.is_null() || nrhs != 1 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let pa: Vec<u64> = read_slice(a as u64, batch as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    let pb: Vec<u64> = read_slice(b as u64, batch as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    for i in 0..batch as usize {
        potrs::<T>(h, uplo, n, nrhs, pa[i], lda, pb[i], ldb)?;
    }
    info(inf, 0)
}

macro_rules! cz {
    ($($c:ident $z:ident ($($a:ident: $t:ty),*) => $f:ident($($call:expr),*);)*) => {
        entry! {$(
            fn $c($($a: $t),*) { $f::<f32>($($call),*) }
            fn $z($($a: $t),*) { $f::<f64>($($call),*) }
        )*}
    };
}

unsafe fn lw(h: cusolverDnHandle_t, n: c_int, lwk: *mut c_int) -> R {
    hd(h)?;
    lwork(lwk, n.max(1))
}

unsafe fn lw_typed<T: CElem>(h: cusolverDnHandle_t, n: c_int, lwk: *mut c_int) -> R {
    lw(h, n, lwk)
}

cz! {
    cusolverDnCgetrf_bufferSize cusolverDnZgetrf_bufferSize (h: cusolverDnHandle_t, _m: c_int, n: c_int,
        _a: *mut c_void, _lda: c_int, lwk: *mut c_int) => lw_typed(h, n, lwk);
    cusolverDnCpotrf_bufferSize cusolverDnZpotrf_bufferSize (h: cusolverDnHandle_t, _uplo: c_int, n: c_int,
        _a: *mut c_void, _lda: c_int, lwk: *mut c_int) => lw_typed(h, n, lwk);
    cusolverDnCgetrf cusolverDnZgetrf (h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int,
        _work: *mut c_void, ipiv: *mut c_int, inf: *mut c_int) => getrf_entry(h, m, n, a, lda, ipiv as *mut c_void, false, inf);
    cusolverDnCgetrs cusolverDnZgetrs (h: cusolverDnHandle_t, trans: c_int, n: c_int, nrhs: c_int, a: *const c_void,
        lda: c_int, ipiv: *const c_int, b: *mut c_void, ldb: c_int, inf: *mut c_int)
        => getrs_entry(h, trans, n, nrhs, a, lda, ipiv as *const c_void, false, b, ldb, inf);
    cusolverDnCpotrf cusolverDnZpotrf (h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
        _work: *mut c_void, _lwork: c_int, inf: *mut c_int) => potrf_entry(h, uplo, n, a, lda, inf);
    cusolverDnCpotrs cusolverDnZpotrs (h: cusolverDnHandle_t, uplo: c_int, n: c_int, nrhs: c_int, a: *const c_void,
        lda: c_int, b: *mut c_void, ldb: c_int, inf: *mut c_int) => potrs_entry(h, uplo, n, nrhs, a, lda, b, ldb, inf);
    cusolverDnCpotrfBatched cusolverDnZpotrfBatched (h: cusolverDnHandle_t, uplo: c_int, n: c_int,
        a: *mut *mut c_void, lda: c_int, inf: *mut c_int, batch: c_int) => potrf_batched(h, uplo, n, a, lda, inf, batch);
    cusolverDnCpotrsBatched cusolverDnZpotrsBatched (h: cusolverDnHandle_t, uplo: c_int, n: c_int, nrhs: c_int,
        a: *mut *mut c_void, lda: c_int, b: *mut *mut c_void, ldb: c_int, inf: *mut c_int, batch: c_int)
        => potrs_batched(h, uplo, n, nrhs, a, lda, b, ldb, inf, batch);
}

// ------------------------------------------------------------------------- cuBLAS's batched LU (complex)

/// the identity in the n x n matrix at c (leading dimension ldc)
unsafe fn identity<T: CElem>(c: u64, ldc: c_int, n: c_int) -> R {
    let mut col = vec![T::from_f64(0.0); 2 * n as usize];
    for j in 0..n as usize {
        col[2 * j] = T::from_f64(1.0);
        write_slice(ca::<T>(c, ldc, 0, j as c_int), &col).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        col[2 * j] = T::from_f64(0.0);
    }
    Ok(())
}

unsafe fn batch_piv(piv: *const c_int, i: usize, n: c_int) -> R<Option<Vec<i32>>> {
    if piv.is_null() {
        return Ok(None);
    }
    let p: Vec<i32> = read_slice(piv.add(i * n as usize) as u64, n as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    if p.iter().any(|&x| x < 1 || x > n) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    Ok(Some(p))
}

unsafe fn cgetrf_batched<T: CElem>(h: cublasHandle_t, n: c_int, a: *const *mut c_void, lda: c_int, piv: *mut c_int,
                                   inf: *mut c_int, batch: c_int) -> R {
    let mut ih = internal(h)?;
    if n < 0 || lda < n.max(1) || inf.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    for (i, &m) in ptrs(a, batch)?.iter().enumerate() {
        let (p, r) = getrf::<T>(&mut *ih, n, n, m as u64, lda, !piv.is_null())?;
        if !piv.is_null() {
            write_slice(piv.add(i * n as usize) as u64, &p).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        }
        wr(inf.add(i), r)?;
    }
    Ok(())
}

unsafe fn cgetrs_batched<T: CElem>(h: cublasHandle_t, trans: c_int, n: c_int, nrhs: c_int, a: *const *mut c_void,
                                   lda: c_int, piv: *const c_int, b: *const *mut c_void, ldb: c_int, inf: *mut c_int,
                                   batch: c_int) -> R {
    let mut ih = internal(h)?;
    // info (host memory): 0, or -i for the i-th argument invalid
    let bad = if !matches!(trans, OP_N | OP_T | OP_C) {
        2
    } else if n < 0 {
        3
    } else if nrhs < 0 {
        4
    } else if lda < n.max(1) {
        6
    } else if ldb < n.max(1) {
        9
    } else if batch < 0 {
        11
    } else {
        0
    };
    if !inf.is_null() {
        *inf = -bad;
    }
    if bad != 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (am, bs) = (ptrs(a, batch)?, ptrs(b, batch)?);
    for i in 0..batch as usize {
        let p = batch_piv(piv, i, n)?;
        getrs::<T>(&mut *ih, trans, n, nrhs, am[i] as u64, lda, p.as_deref(), bs[i] as u64, ldb)?;
    }
    Ok(())
}

/// C = inv(A) from getrf's factors: the identity solved by getrs; info[i] = j for U(j, j) = 0
unsafe fn cgetri_batched<T: CElem>(h: cublasHandle_t, n: c_int, a: *const *mut c_void, lda: c_int, piv: *const c_int,
                                   c: *const *mut c_void, ldc: c_int, inf: *mut c_int, batch: c_int) -> R {
    let mut ih = internal(h)?;
    if n < 0 || lda < n.max(1) || ldc < n.max(1) || inf.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (am, cm) = (ptrs(a, batch)?, ptrs(c, batch)?);
    for i in 0..batch as usize {
        let mut zero = 0;
        for j in 0..n {
            let d: Cx<T> = read(ca::<T>(am[i] as u64, lda, j, j)).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
            if d[0].to_f64() == 0.0 && d[1].to_f64() == 0.0 {
                zero = j + 1;
                break;
            }
        }
        wr(inf.add(i), zero)?;
        if zero != 0 {
            continue;
        }
        identity::<T>(cm[i] as u64, ldc, n)?;
        let p = batch_piv(piv, i, n)?;
        getrs::<T>(&mut *ih, OP_N, n, n, am[i] as u64, lda, p.as_deref(), cm[i] as u64, ldc)?;
    }
    Ok(())
}

/// Ainv = inv(A) (A kept): A copied, factored with pivoting, then the identity solved in Ainv
unsafe fn cmatinv_batched<T: CElem>(h: cublasHandle_t, n: c_int, a: *const *mut c_void, lda: c_int,
                                    ainv: *const *mut c_void, ldi: c_int, inf: *mut c_int, batch: c_int) -> R {
    let mut ih = internal(h)?;
    // cuBLAS's matinvBatched is for n <= 32
    if !(0..=32).contains(&n) || lda < n.max(1) || ldi < n.max(1) || inf.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (am, im) = (ptrs(a, batch)?, ptrs(ainv, batch)?);
    let lu = tmp((n.max(1) * n.max(1)) as u64 * 2 * std::mem::size_of::<T>() as u64)?;
    for i in 0..batch as usize {
        for j in 0..n {
            let col: Vec<T> = read_slice(ca::<T>(am[i] as u64, lda, 0, j), 2 * n as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
            write_slice(ca::<T>(lu.0, n, 0, j), &col).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        }
        let (p, r) = getrf::<T>(&mut *ih, n, n, lu.0, n.max(1), true)?;
        wr(inf.add(i), r)?;
        if r != 0 {
            continue;
        }
        identity::<T>(im[i] as u64, ldi, n)?;
        getrs::<T>(&mut *ih, OP_N, n, n, lu.0, n.max(1), Some(&p), im[i] as u64, ldi)?;
    }
    Ok(())
}

cublas_sd! {
    cublasCgetrfBatched cublasZgetrfBatched (h: cublasHandle_t, n: c_int, a: *const *mut c_void, lda: c_int,
        piv: *mut c_int, inf: *mut c_int, batch: c_int) => cgetrf_batched(h, n, a, lda, piv, inf, batch);
    cublasCgetrsBatched cublasZgetrsBatched (h: cublasHandle_t, trans: c_int, n: c_int, nrhs: c_int,
        a: *const *mut c_void, lda: c_int, piv: *const c_int, b: *const *mut c_void, ldb: c_int, inf: *mut c_int,
        batch: c_int) => cgetrs_batched(h, trans, n, nrhs, a, lda, piv, b, ldb, inf, batch);
    cublasCgetriBatched cublasZgetriBatched (h: cublasHandle_t, n: c_int, a: *const *mut c_void, lda: c_int,
        piv: *const c_int, c: *const *mut c_void, ldc: c_int, inf: *mut c_int, batch: c_int)
        => cgetri_batched(h, n, a, lda, piv, c, ldc, inf, batch);
    cublasCmatinvBatched cublasZmatinvBatched (h: cublasHandle_t, n: c_int, a: *const *mut c_void, lda: c_int,
        ainv: *const *mut c_void, ldi: c_int, inf: *mut c_int, batch: c_int)
        => cmatinv_batched(h, n, a, lda, ainv, ldi, inf, batch);
}

// ------------------------------------------------------------------------------------------- QR (complex)

/// One block of reflectors H_1 ... H_k = I - V T V^H: V (rows x k, unit lower trapezoidal, explicit zeros and ones)
/// and T (k x k upper triangular, LAPACK's zlarft) in device memory
struct Block {
    v: Tmp,
    t: Tmp,
    rows: c_int,
    k: c_int,
}

/// the block of the k reflectors stored below the diagonal from A(j0, j0) (rows below j0), with their taus
unsafe fn block<T: CElem>(bh: cublasHandle_t, rows: c_int, k: c_int, a: u64, lda: c_int, j0: c_int, taus: &[Cx<T>]) -> R<Block> {
    let es = 2 * std::mem::size_of::<T>() as u64;
    let (zero, one) = (T::from_f64(0.0), T::from_f64(1.0));
    let mut vh: Vec<T> = Vec::with_capacity(2 * (rows * k) as usize);
    for j in 0..k {
        let mut col: Vec<T> = read_slice(ca::<T>(a, lda, j0, j0 + j), 2 * rows as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        for i in 0..=j as usize {
            col[2 * i] = if i == j as usize { one } else { zero };
            col[2 * i + 1] = zero;
        }
        vh.extend_from_slice(&col);
    }
    let v = tmp(vh.len() as u64 * es / 2)?;
    write_slice(v.0, &vh).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    // G = V^H V, then T (zlarft, forward, columnwise): T(i, i) = tau_i, T(0:i, i) = -tau_i T(0:i, 0:i) G(0:i, i)
    let g = tmp((k * k) as u64 * es)?;
    let (c1, c0) = (cx::<T>(1.0), cx::<T>(0.0));
    bl(blas::cgemm::<T>(bh, OP_C, OP_N, k, k, rows, &c1, v.0, rows, 0, v.0, rows, 0, &c0, g.0, k, 0, 1))?;
    let gm: Vec<T> = read_slice(g.0, 2 * (k * k) as usize).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    let ku = k as usize;
    let gv = |r: usize, c: usize| (gm[2 * (r + c * ku)].to_f64(), gm[2 * (r + c * ku) + 1].to_f64());
    let mut t = vec![(0.0f64, 0.0f64); ku * ku];
    let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
    for i in 0..ku {
        let ti = (taus[i][0].to_f64(), taus[i][1].to_f64());
        t[i + i * ku] = ti;
        for r in 0..i {
            let mut s = (0.0, 0.0);
            for l in r..i {
                let p = mul(t[r + l * ku], gv(l, i));
                s = (s.0 + p.0, s.1 + p.1);
            }
            let p = mul(ti, s);
            t[r + i * ku] = (-p.0, -p.1);
        }
    }
    let th: Vec<T> = t.iter().flat_map(|&(re, im)| [T::from_f64(re), T::from_f64(im)]).collect();
    let tt = tmp((k * k) as u64 * es)?;
    write_slice(tt.0, &th).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    Ok(Block { v, t: tt, rows, k })
}

/// C = op(B) C (left) or C op(B) (right) for B = I - V T V^H, op = ^H if herm: C has b.rows rows (left) or columns
/// (right) and `other` columns (left) or rows (right)
unsafe fn apply<T: CElem>(bh: cublasHandle_t, b: &Block, left: bool, herm: bool, c: u64, ldc: c_int, other: c_int) -> R {
    if other == 0 || b.rows == 0 || b.k == 0 {
        return Ok(());
    }
    let es = 2 * std::mem::size_of::<T>() as u64;
    let (one, zero, mone) = (cx::<T>(1.0), cx::<T>(0.0), cx::<T>(-1.0));
    let (k, rows) = (b.k, b.rows);
    let w1 = tmp((k * other) as u64 * es)?;
    let w2 = tmp((k * other) as u64 * es)?;
    let ot = if herm { OP_C } else { OP_N };
    if left {
        // C -= V (op(T) (V^H C))
        bl(blas::cgemm::<T>(bh, OP_C, OP_N, k, other, rows, &one, b.v.0, rows, 0, c, ldc, 0, &zero, w1.0, k, 0, 1))?;
        bl(blas::cgemm::<T>(bh, ot, OP_N, k, other, k, &one, b.t.0, k, 0, w1.0, k, 0, &zero, w2.0, k, 0, 1))?;
        bl(blas::cgemm::<T>(bh, OP_N, OP_N, rows, other, k, &mone, b.v.0, rows, 0, w2.0, k, 0, &one, c, ldc, 0, 1))
    } else {
        // C -= ((C V) op(T)) V^H
        bl(blas::cgemm::<T>(bh, OP_N, OP_N, other, k, rows, &one, c, ldc, 0, b.v.0, rows, 0, &zero, w1.0, other, 0, 1))?;
        bl(blas::cgemm::<T>(bh, OP_N, ot, other, k, k, &one, w1.0, other, 0, b.t.0, k, 0, &zero, w2.0, other, 0, 1))?;
        bl(blas::cgemm::<T>(bh, OP_N, OP_C, other, rows, k, &mone, w2.0, other, 0, b.v.0, rows, 0, &one, c, ldc, 0, 1))
    }
}

unsafe fn taus<T: CElem>(tau: u64, k: c_int) -> R<Vec<Cx<T>>> {
    read_slice::<Cx<T>>(tau, k.max(0) as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)
}

/// geqrf: A = Q R, the reflectors' v below the diagonal (v(j) = 1 implied), tau[j]; panels of 32 columns by
/// {q}geqr2, the trailing matrix by Q_panel^H in blocked form
pub(super) unsafe fn geqrf<T: CElem>(bh: cublasHandle_t, m: c_int, n: c_int, a: u64, lda: c_int, tau: u64) -> R {
    if m < 0 || n < 0 || lda < m.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let kmin = m.min(n);
    let mut jj = 0;
    while jj < kmin {
        let jb = NB.min(kmin - jj);
        let rows = m - jj;
        // a thread per row with the row in registers (geqr2r) up to the rows its registers and threadgroup buffers
        // allow, taller panels in device memory (geqr2)
        let reg = std::env::var("ZLUDA_SOLVER_CREG").map(|v| v != "0").unwrap_or(true)
            && (rows as u32) <= LIB.max_block(&format!("{}geqr2r", T::Q)).min(T::GROUPS * 32);
        let (kname, threads) = if reg {
            (format!("{}geqr2r", T::Q), (rows as u32).div_ceil(32) * 32)
        } else {
            (format!("{}geqr2", T::Q), (rows as u32).div_ceil(32).clamp(1, 32) * 32)
        };
        klaunch(&kname, 1, threads, &[i32a(m), i32a(jb), i32a(lda), i32a(jj), ptr(a), ptr(tau)])?;
        let nt = n - jj - jb;
        if nt > 0 {
            let tv = taus::<T>(tau + jj as u64 * 2 * std::mem::size_of::<T>() as u64, jb)?;
            let b = block::<T>(bh, rows, jb, a, lda, jj, &tv)?;
            apply::<T>(bh, &b, true, true, ca::<T>(a, lda, jj, jj + jb), lda, nt)?;
        }
        jj += jb;
    }
    Ok(())
}

/// the blocks of Q's k reflectors (stored in A of nq rows), each with its first row
unsafe fn blocks<T: CElem>(bh: cublasHandle_t, nq: c_int, k: c_int, a: u64, lda: c_int, tau: u64) -> R<Vec<(c_int, Block)>> {
    let tv = taus::<T>(tau, k)?;
    let mut out = vec![];
    let mut jj = 0;
    while jj < k {
        let jb = NB.min(k - jj);
        out.push((jj, block::<T>(bh, nq - jj, jb, a, lda, jj, &tv[jj as usize..(jj + jb) as usize])?));
        jj += jb;
    }
    Ok(out)
}

/// ungqr: the first n columns of Q = H_1 ... H_k (m x m) in A
unsafe fn ungqr<T: CElem>(h: &mut Handle, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, tau: u64) -> R {
    if m < 0 || n < 0 || n > m || k < 0 || k > n || lda < m.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let bh = h.bh();
    let bs = blocks::<T>(bh, m, k, a, lda, tau)?;
    let mut col = vec![T::from_f64(0.0); 2 * m as usize];
    for j in 0..n as usize {
        col[2 * j] = T::from_f64(1.0);
        write_slice(ca::<T>(a, lda, 0, j as c_int), &col).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        col[2 * j] = T::from_f64(0.0);
    }
    // Q I = B_1 (B_2 (... B_last I)): columns left of a block's first row are untouched by it
    for (jj, b) in bs.iter().rev() {
        apply::<T>(bh, b, true, false, ca::<T>(a, lda, *jj, *jj), lda, n - jj)?;
    }
    Ok(())
}

/// unmqr: C = op(Q) C (left) or C op(Q) (right), op N or C (conjugate transpose), Q from geqrf's k reflectors
pub(super) unsafe fn unmqr<T: CElem>(h: &mut Handle, side: c_int, trans: c_int, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int,
                          tau: u64, c: u64, ldc: c_int) -> R {
    let nq = if side == LEFT { m } else { n };
    if !matches!(side, LEFT | RIGHT) || !matches!(trans, OP_N | OP_C) || m < 0 || n < 0 || k < 0 || k > nq
        || lda < nq.max(1) || ldc < m.max(1)
    {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if m == 0 || n == 0 || k == 0 {
        return Ok(());
    }
    let bh = h.bh();
    let left = side == LEFT;
    let herm = trans == OP_C;
    let bs = blocks::<T>(bh, nq, k, a, lda, tau)?;
    // Q = B_1 B_2 ...: Q C and C Q^H take the blocks backwards, Q^H C and C Q forwards
    let backwards = left != herm;
    let order: Vec<&(c_int, Block)> = if backwards { bs.iter().rev().collect() } else { bs.iter().collect() };
    for (jj, b) in order {
        if left {
            apply::<T>(bh, b, true, herm, ca::<T>(c, ldc, *jj, 0), ldc, n)?;
        } else {
            apply::<T>(bh, b, false, herm, ca::<T>(c, ldc, 0, *jj), ldc, m)?;
        }
    }
    Ok(())
}

pub(super) unsafe fn geqrf_entry<T: CElem>(h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int,
                                           tau: *mut c_void, inf: *mut c_int) -> R {
    geqrf::<T>(hd(h)?.bh(), m, n, a as u64, lda, tau as u64)?;
    info(inf, 0)
}

unsafe fn ungqr_entry<T: CElem>(h: cusolverDnHandle_t, m: c_int, n: c_int, k: c_int, a: *mut c_void, lda: c_int,
                                tau: *const c_void, inf: *mut c_int) -> R {
    ungqr::<T>(hd(h)?, m, n, k, a as u64, lda, tau as u64)?;
    info(inf, 0)
}

unsafe fn unmqr_entry<T: CElem>(h: cusolverDnHandle_t, side: c_int, trans: c_int, m: c_int, n: c_int, k: c_int,
                                a: *const c_void, lda: c_int, tau: *const c_void, c: *mut c_void, ldc: c_int,
                                inf: *mut c_int) -> R {
    unmqr::<T>(hd(h)?, side, trans, m, n, k, a as u64, lda, tau as u64, c as u64, ldc)?;
    info(inf, 0)
}

unsafe fn lw2<T: CElem>(h: cusolverDnHandle_t, m: c_int, n: c_int, lwk: *mut c_int) -> R {
    hd(h)?;
    lwork(lwk, m.max(n).max(1))
}

cz! {
    cusolverDnCgeqrf_bufferSize cusolverDnZgeqrf_bufferSize (h: cusolverDnHandle_t, m: c_int, n: c_int,
        _a: *mut c_void, _lda: c_int, lwk: *mut c_int) => lw2(h, m, n, lwk);
    cusolverDnCungqr_bufferSize cusolverDnZungqr_bufferSize (h: cusolverDnHandle_t, m: c_int, n: c_int, _k: c_int,
        _a: *const c_void, _lda: c_int, _tau: *const c_void, lwk: *mut c_int) => lw2(h, m, n, lwk);
    cusolverDnCunmqr_bufferSize cusolverDnZunmqr_bufferSize (h: cusolverDnHandle_t, _side: c_int, _trans: c_int,
        m: c_int, n: c_int, _k: c_int, _a: *const c_void, _lda: c_int, _tau: *const c_void, _c: *const c_void,
        _ldc: c_int, lwk: *mut c_int) => lw2(h, m, n, lwk);
    cusolverDnCgeqrf cusolverDnZgeqrf (h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int,
        tau: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int) => geqrf_entry(h, m, n, a, lda, tau, inf);
    cusolverDnCungqr cusolverDnZungqr (h: cusolverDnHandle_t, m: c_int, n: c_int, k: c_int, a: *mut c_void, lda: c_int,
        tau: *const c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int) => ungqr_entry(h, m, n, k, a, lda, tau, inf);
    cusolverDnCunmqr cusolverDnZunmqr (h: cusolverDnHandle_t, side: c_int, trans: c_int, m: c_int, n: c_int, k: c_int,
        a: *const c_void, lda: c_int, tau: *const c_void, c: *mut c_void, ldc: c_int, _work: *mut c_void,
        _lwork: c_int, inf: *mut c_int) => unmqr_entry(h, side, trans, m, n, k, a, lda, tau, c, ldc, inf);
}

mod eig;
pub(super) use eig::{gesvdj as gesvdj_c, heev, heevj_entry, syevd_entry, xgesvd};
