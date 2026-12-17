//! cuSOLVER's complex (C / Z) LU and Cholesky: getrf (with partial pivoting, or none for a null ipiv), getrs, potrf,
//! potrs, potrfBatched, potrsBatched, their buffer-size queries and the generic API's (cusolverDnX*) CUDA_C_32F /
//! CUDA_C_64F forms. Blocked right-looking like the real ones (src/solver.rs): each 32-column panel by the kernels
//! {q}getf2r / {q}getf2r1 / {q}getf2 and {q}potf2 (solver/gen_extra.py), the row interchanges outside it by
//! {q}laswp, the rest by cuBLAS's complex trsm, gemm and herk (src/blas.rs).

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

unsafe fn getrf<T: CElem>(bh: cublasHandle_t, m: c_int, n: c_int, a: u64, lda: c_int, pivot: bool) -> R<(Vec<i32>, c_int)> {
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

unsafe fn getrs<T: CElem>(bh: cublasHandle_t, trans: c_int, n: c_int, nrhs: c_int, a: u64, lda: c_int, piv: Option<&[i32]>,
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
unsafe fn potrf<T: CElem>(h: &mut Handle, uplo: c_int, n: c_int, a: u64, lda: c_int) -> R<c_int> {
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
