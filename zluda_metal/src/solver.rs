//! cuSOLVER's dense API (cusolverDn) on the AGX backend (ZLUDA_METAL_BACKEND=agx): the cusolverDn* entry points of
//! libcusolver, exported from this library (a `libcusolver.so.11` link to libzluda_metal.so serves applications
//! linked with cuSOLVER). Written from the documented cuSOLVER API and LAPACK's published algorithms (every
//! declaration here is our own).
//!
//! S / D precision: LU (getrf with partial pivoting or none, getrs), Cholesky (potrf, potrs, potri-free batched
//! forms potrfBatched / potrsBatched), QR (geqrf, orgqr, ormqr), the symmetric eigenproblem (syevd) and the SVD
//! (gesvd), plus the 64-bit generic forms (cusolverDnX*) of getrf, getrs, potrf, potrs, geqrf and syevd.
//! C / Z precision (src/solver/complex.rs): getrf, getrs, potrf, potrs, geqrf, ungqr, unmqr, heevd, heevj, gesvd,
//! gesvdj and their batched and 64-bit forms. For all four (src/solver/extra.rs): sygvd / hegvd, sygvj / hegvj,
//! potri, the iterative-refinement API's <t1><t2>gesv / gels, cuBLAS's gelsBatched; src/solver/extra/more.rs:
//! Xsygvd / Xsygvdx / XsygvStridedBatched, the IRS objects with IRSXgesv / IRSXgels, laswp, the modes, the logger;
//! src/solver/extra/lapack.rs: Xhetrf / Xhetrs, Xlarft, Xstedc.
//! The Householder reductions sytrd / hetrd, orgtr / ungtr, ormtr / unmtr, gebrd, orgbr / ungbr (src/solver/hh.rs),
//! the nonsymmetric eigenproblem Xgeev (src/solver/geev.rs) and the sparse API cusolverSp's high-level solvers
//! (src/solver/sp.rs) with its batched QR, least squares, eigenvalue count and reorderings (src/solver/sp/more.rs)
//! and the low-level csrqr / csrchol / csrlu info API (src/solver/sp/low.rs), on the host.
//!
//! LU and Cholesky are blocked right-looking factorizations (panels of 32 columns) whose work runs in cuBLAS's
//! kernels (src/blas.rs): the panel by iamax / swap / scal / ger (syr), the trailing matrix by trsm and gemm (syrk).
//! QR applies Householder reflections (LAPACK's dlarfg / dlarf) by gemv and ger. The eigenvalues and singular values
//! are computed on the device by one-sided (Hestenes) Jacobi, syevd's on A + sI (positive semidefinite). Workspace
//! sizes are reported but the workspace is not used. Calls are synchronous; the stream is recorded only.
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::blas::{self, cublasHandle_t, Elem};
use crate::mlirlib::{grid1, i32a, ptr, read, read_slice, trace, write, write_slice, DevLib, Fault, Tmp};

/// The solver's own kernels (solver/gen_kernels.py): LU panels, row interchanges, Cholesky diagonal blocks
pub(crate) static LIB: DevLib = DevLib::new("cuSOLVER", include_bytes!(concat!(env!("OUT_DIR"), "/zluda_solver.agx.o")));

fn klaunch(name: &str, grid: u32, block: u32, args: &[crate::agx::Arg]) -> R {
    match LIB.launch(name, [grid, 1, 1], [block, 1, 1], args) {
        Ok(()) => Ok(()),
        Err(Fault::Sticky) => Err(CUSOLVER_STATUS_EXECUTION_FAILED),
        Err(Fault::Launch(e)) => {
            trace("solver", e);
            Err(CUSOLVER_STATUS_EXECUTION_FAILED)
        }
    }
}

fn tmp(bytes: u64) -> R<Tmp> {
    Tmp::new(bytes).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)
}
use std::os::raw::{c_char, c_int, c_void};

pub type cusolverStatus_t = c_int;
pub const CUSOLVER_STATUS_SUCCESS: cusolverStatus_t = 0;
pub const CUSOLVER_STATUS_NOT_INITIALIZED: cusolverStatus_t = 1;
pub const CUSOLVER_STATUS_ALLOC_FAILED: cusolverStatus_t = 2;
pub const CUSOLVER_STATUS_INVALID_VALUE: cusolverStatus_t = 3;
pub const CUSOLVER_STATUS_EXECUTION_FAILED: cusolverStatus_t = 6;
pub const CUSOLVER_STATUS_INTERNAL_ERROR: cusolverStatus_t = 7;
pub const CUSOLVER_STATUS_NOT_SUPPORTED: cusolverStatus_t = 9;

const OP_N: c_int = 0;
const OP_T: c_int = 1;
const OP_C: c_int = 2;
const LOWER: c_int = 0;
const UPPER: c_int = 1;
const NON_UNIT: c_int = 0;
const UNIT: c_int = 1;
const LEFT: c_int = 0;
const RIGHT: c_int = 1;
const CUDA_R_32F: c_int = 0;
const CUDA_R_64F: c_int = 1;
const NB: c_int = 32;

type R<T = ()> = Result<T, cusolverStatus_t>;

pub struct Handle {
    blas: Box<blas::Handle>,
    stream: *mut c_void,
    /// cusolverDnSetDeterministicMode / SetMathMode's values (every result here is deterministic, every mode's math
    /// the default's)
    det: c_int,
    math: c_int,
    /// the emulation settings (recorded only): strategy, special values, mantissa control, max mantissa bits,
    /// mantissa bit offset
    emu: [c_int; 5],
}
pub type cusolverDnHandle_t = *mut Handle;

/// cusolverDnParams_t (the generic API's options; none change anything here)
pub struct Params {
    _algo: c_int,
}
pub type cusolverDnParams_t = *mut Params;

fn b(st: c_int) -> cusolverStatus_t {
    match st {
        0 => CUSOLVER_STATUS_SUCCESS,
        1 => CUSOLVER_STATUS_NOT_INITIALIZED,
        3 => CUSOLVER_STATUS_ALLOC_FAILED,
        7 => CUSOLVER_STATUS_INVALID_VALUE,
        13 => CUSOLVER_STATUS_EXECUTION_FAILED,
        15 => CUSOLVER_STATUS_NOT_SUPPORTED,
        _ => CUSOLVER_STATUS_INTERNAL_ERROR,
    }
}

/// a cuBLAS call's status as cuSOLVER's
fn bl(r: Result<(), c_int>) -> R {
    r.map_err(|e| {
        trace("solver", format!("cuBLAS status {e}"));
        b(e)
    })
}

unsafe fn hd<'a>(h: cusolverDnHandle_t) -> R<&'a mut Handle> {
    if h.is_null() {
        Err(CUSOLVER_STATUS_NOT_INITIALIZED)
    } else {
        Ok(&mut *h)
    }
}

impl Handle {
    fn bh(&mut self) -> cublasHandle_t {
        &mut *self.blas as *mut blas::Handle
    }
}

/// A(i, j) of a column-major matrix
unsafe fn at<T>(a: *mut T, lda: c_int, i: c_int, j: c_int) -> *mut T {
    a.add(i as usize + j as usize * lda as usize)
}

unsafe fn rd<T: Copy>(p: *const T) -> R<T> {
    read(p as u64).ok_or(CUSOLVER_STATUS_INVALID_VALUE)
}

unsafe fn wr<T: Copy>(p: *mut T, v: T) -> R {
    write(p as u64, v).ok_or(CUSOLVER_STATUS_INVALID_VALUE)
}

/// devInfo (device memory; ignored when null)
unsafe fn info(p: *mut c_int, v: c_int) -> R {
    if p.is_null() {
        return Ok(());
    }
    wr(p, v)
}

// ------------------------------------------------------------------------------------------------------- LU

/// getrf: P A = L U in place; returns (pivots, 1-based, if pivoting; info)
unsafe fn getrf<T: Elem>(bh: cublasHandle_t, m: c_int, n: c_int, a: *mut T, lda: c_int, pivot: bool) -> R<(Vec<i32>, c_int)> {
    if m < 0 || n < 0 || lda < m.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if pivot && std::env::var_os("ZLUDA_SOLVER_HOST_PANELS").is_none() {
        return getrf_panels::<T>(bh, m, n, a, lda);
    }
    getrf_columns::<T>(bh, m, n, a, lda, pivot)
}

/// getrf by panel kernels: each 32-column panel factored by {p}getf2 (one workgroup), its interchanges applied to
/// the other columns by {p}laswp, then U12 by trsm and the trailing matrix by gemm
unsafe fn getrf_panels<T: Elem>(bh: cublasHandle_t, m: c_int, n: c_int, a: *mut T, lda: c_int) -> R<(Vec<i32>, c_int)> {
    let kmin = m.min(n);
    if kmin == 0 {
        return Ok((vec![], 0));
    }
    let p = T::P;
    let pv = tmp(kmin as u64 * 4)?;
    let inf = Tmp::with(&[0i32]).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    let (one, mone) = (T::from_f64(1.0), T::from_f64(-1.0));
    let mut jj = 0;
    while jj < kmin {
        let jb = NB.min(kmin - jj);
        let rows = (m - jj) as u32;
        // a thread per row with the row in registers (getf2r) up to the rows its registers allow; taller panels in
        // device memory (getf2)
        // (getf2r1: one SIMD group, its own kernel: no threadgroup memory, no barriers per column)
        let reg = rows <= LIB.max_block(&format!("{p}getf2r"));
        let (kname, threads) = if reg && rows <= 32 && std::env::var("ZLUDA_SOLVER_LU1").map(|v| v != "0").unwrap_or(true) {
            (format!("{p}getf2r1"), 32)
        } else if reg {
            (format!("{p}getf2r"), rows.div_ceil(32).max(1) * 32)
        } else {
            (format!("{p}getf2"), 256)
        };
        // getf2r also swaps the rows of the other columns when they are few for its threads (else laswp)
        let fused = reg && n <= 1024;
        let mut args = vec![i32a(m), i32a(jb), i32a(lda), i32a(jj), ptr(a as u64), ptr(pv.0), ptr(inf.0)];
        if reg {
            args.push(i32a(if fused { n } else { 0 }));
        }
        klaunch(&kname, 1, threads, &args)?;
        if n > jb && !fused {
            klaunch(&format!("{p}laswp"), grid1(n as u64, 256), 256, &[
                i32a(n), i32a(lda), i32a(jj), i32a(jb), ptr(a as u64), ptr(pv.0),
            ])?;
        }
        if jj + jb < n {
            bl(blas::trsm::<T>(bh, LEFT, LOWER, OP_N, UNIT, jb, n - jj - jb, &one, at(a, lda, jj, jj), lda,
                               at(a, lda, jj, jj + jb), lda))?;
            if jj + jb < m {
                bl(blas::gemm::<T>(bh, OP_N, OP_N, m - jj - jb, n - jj - jb, jb, &mone, at(a, lda, jj + jb, jj), lda,
                                   0, at(a, lda, jj, jj + jb), lda, 0, &one, at(a, lda, jj + jb, jj + jb), lda, 0, 1))?;
            }
        }
        jj += jb;
    }
    let piv = read_slice::<i32>(pv.0, kmin as usize).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    let info: i32 = read(inf.0).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    Ok((piv, info))
}

/// getrf column by column on cuBLAS's level-1/2 kernels (no pivoting, or ZLUDA_SOLVER_HOST_PANELS)
unsafe fn getrf_columns<T: Elem>(bh: cublasHandle_t, m: c_int, n: c_int, a: *mut T, lda: c_int, pivot: bool) -> R<(Vec<i32>, c_int)> {
    if m < 0 || n < 0 || lda < m.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let kmin = m.min(n);
    let mut piv = vec![0i32; kmin as usize];
    let mut inf = 0;
    let (one, mone) = (T::from_f64(1.0), T::from_f64(-1.0));
    let mut jj = 0;
    while jj < kmin {
        let jb = NB.min(kmin - jj);
        for j in jj..jj + jb {
            let mut p = j;
            if pivot {
                let mut r: c_int = 0;
                bl(blas::amax::<T>(bh, m - j, at(a, lda, j, j), 1, &mut r, false))?;
                p = j + (r - 1).max(0);
                if p != j {
                    bl(blas::copy_swap::<T>(bh, n, at(a, lda, j, 0), lda, at(a, lda, p, 0), lda, true))?;
                }
            }
            piv[j as usize] = p + 1;
            let d: T = rd(at(a, lda, j, j))?;
            if d.to_f64() != 0.0 {
                if j + 1 < m {
                    let inv = T::from_f64(1.0 / d.to_f64());
                    bl(blas::scal::<T>(bh, m - j - 1, &inv, at(a, lda, j + 1, j), 1))?;
                }
            } else if inf == 0 {
                inf = j + 1;
            }
            if j + 1 < m && j + 1 < jj + jb {
                bl(blas::ger::<T>(bh, m - j - 1, jj + jb - j - 1, &mone, at(a, lda, j + 1, j), 1, at(a, lda, j, j + 1),
                                  lda, at(a, lda, j + 1, j + 1), lda))?;
            }
        }
        if jj + jb < n {
            bl(blas::trsm::<T>(bh, LEFT, LOWER, OP_N, UNIT, jb, n - jj - jb, &one, at(a, lda, jj, jj), lda,
                               at(a, lda, jj, jj + jb), lda))?;
            if jj + jb < m {
                bl(blas::gemm::<T>(bh, OP_N, OP_N, m - jj - jb, n - jj - jb, jb, &mone, at(a, lda, jj + jb, jj), lda,
                                   0, at(a, lda, jj, jj + jb), lda, 0, &one, at(a, lda, jj + jb, jj + jb), lda, 0, 1))?;
            }
        }
        jj += jb;
    }
    Ok((piv, inf))
}

unsafe fn swap_rows<T: Elem>(bh: cublasHandle_t, piv: &[i32], nrhs: c_int, bm: *mut T, ldb: c_int, reverse: bool) -> R {
    let order: Vec<usize> = if reverse { (0..piv.len()).rev().collect() } else { (0..piv.len()).collect() };
    for i in order {
        let p = piv[i] - 1;
        if p != i as i32 {
            bl(blas::copy_swap::<T>(bh, nrhs, at(bm, ldb, i as c_int, 0), ldb, at(bm, ldb, p, 0), ldb, true))?;
        }
    }
    Ok(())
}

unsafe fn getrs<T: Elem>(bh: cublasHandle_t, trans: c_int, n: c_int, nrhs: c_int, a: *const T, lda: c_int, piv: Option<&[i32]>,
                         bm: *mut T, ldb: c_int) -> R {
    if !matches!(trans, OP_N | OP_T | OP_C) || n < 0 || nrhs < 0 || lda < n.max(1) || ldb < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 || nrhs == 0 {
        return Ok(());
    }
    let one = T::from_f64(1.0);
    if trans == OP_N {
        if let Some(p) = piv {
            swap_rows(bh, p, nrhs, bm, ldb, false)?;
        }
        bl(blas::trsm::<T>(bh, LEFT, LOWER, OP_N, UNIT, n, nrhs, &one, a, lda, bm, ldb))?;
        bl(blas::trsm::<T>(bh, LEFT, UPPER, OP_N, NON_UNIT, n, nrhs, &one, a, lda, bm, ldb))
    } else {
        bl(blas::trsm::<T>(bh, LEFT, UPPER, OP_T, NON_UNIT, n, nrhs, &one, a, lda, bm, ldb))?;
        bl(blas::trsm::<T>(bh, LEFT, LOWER, OP_T, UNIT, n, nrhs, &one, a, lda, bm, ldb))?;
        if let Some(p) = piv {
            swap_rows(bh, p, nrhs, bm, ldb, true)?;
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------------- Cholesky

/// potrf: A = L L^T (lower) or U^T U (upper) in place; info = the order of the first non-positive leading minor
unsafe fn potrf<T: Elem>(h: &mut Handle, uplo: c_int, n: c_int, a: *mut T, lda: c_int) -> R<c_int> {
    if !matches!(uplo, LOWER | UPPER) || n < 0 || lda < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let bh = h.bh();
    let (one, mone) = (T::from_f64(1.0), T::from_f64(-1.0));
    let lower = uplo == LOWER;
    // the diagonal blocks by {p}potf2 (ZLUDA_SOLVER_HOST_PANELS: column by column on cuBLAS's kernels)
    let dev_info = if std::env::var_os("ZLUDA_SOLVER_HOST_PANELS").is_none() {
        Some(Tmp::with(&[0i32]).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?)
    } else {
        None
    };
    let mut jj = 0;
    while jj < n {
        let jb = NB.min(n - jj);
        if let Some(inf) = &dev_info {
            klaunch(&format!("{}potf2", T::P), 1, 32, &[
                i32a(jb), i32a(lda), i32a(uplo), i32a(jj), ptr(a as u64), ptr(inf.0),
            ])?;
            let i: i32 = read(inf.0).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
            if i != 0 {
                return Ok(i);
            }
        }
        for j in (jj..jj + jb).filter(|_| dev_info.is_none()) {
            let d: T = rd(at(a, lda, j, j))?;
            let dv = d.to_f64();
            if !(dv > 0.0) {
                return Ok(j + 1);
            }
            let s = dv.sqrt();
            wr(at(a, lda, j, j), T::from_f64(s))?;
            let r = jj + jb - j - 1;
            if r > 0 {
                let inv = T::from_f64(1.0 / s);
                if lower {
                    bl(blas::scal::<T>(bh, r, &inv, at(a, lda, j + 1, j), 1))?;
                    bl(blas::syr::<T>(bh, LOWER, r, &mone, at(a, lda, j + 1, j), 1, at(a, lda, j + 1, j), 1,
                                      at(a, lda, j + 1, j + 1), lda, false))?;
                } else {
                    bl(blas::scal::<T>(bh, r, &inv, at(a, lda, j, j + 1), lda))?;
                    bl(blas::syr::<T>(bh, UPPER, r, &mone, at(a, lda, j, j + 1), lda, at(a, lda, j, j + 1), lda,
                                      at(a, lda, j + 1, j + 1), lda, false))?;
                }
            }
        }
        let rest = n - jj - jb;
        if rest > 0 {
            if lower {
                bl(blas::trsm::<T>(bh, RIGHT, LOWER, OP_T, NON_UNIT, rest, jb, &one, at(a, lda, jj, jj), lda,
                                   at(a, lda, jj + jb, jj), lda))?;
                bl(blas::syrk::<T>(bh, LOWER, OP_N, rest, jb, &mone, at(a, lda, jj + jb, jj), lda,
                                   at(a, lda, jj + jb, jj), lda, &one, at(a, lda, jj + jb, jj + jb), lda, false))?;
            } else {
                bl(blas::trsm::<T>(bh, LEFT, UPPER, OP_T, NON_UNIT, jb, rest, &one, at(a, lda, jj, jj), lda,
                                   at(a, lda, jj, jj + jb), lda))?;
                bl(blas::syrk::<T>(bh, UPPER, OP_T, rest, jb, &mone, at(a, lda, jj, jj + jb), lda,
                                   at(a, lda, jj, jj + jb), lda, &one, at(a, lda, jj + jb, jj + jb), lda, false))?;
            }
        }
        jj += jb;
    }
    Ok(0)
}

unsafe fn potrs<T: Elem>(h: &mut Handle, uplo: c_int, n: c_int, nrhs: c_int, a: *const T, lda: c_int, bm: *mut T,
                         ldb: c_int) -> R {
    if !matches!(uplo, LOWER | UPPER) || n < 0 || nrhs < 0 || lda < n.max(1) || ldb < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 || nrhs == 0 {
        return Ok(());
    }
    let bh = h.bh();
    let one = T::from_f64(1.0);
    let (first, second) = if uplo == LOWER { (OP_N, OP_T) } else { (OP_T, OP_N) };
    bl(blas::trsm::<T>(bh, LEFT, uplo, first, NON_UNIT, n, nrhs, &one, a, lda, bm, ldb))?;
    bl(blas::trsm::<T>(bh, LEFT, uplo, second, NON_UNIT, n, nrhs, &one, a, lda, bm, ldb))
}

// ------------------------------------------------------------------------------------------------------- QR

/// geqrf: A = Q R, Householder vectors below the diagonal (v_j(j) = 1 implied), tau[j]
unsafe fn geqrf<T: Elem>(bh: cublasHandle_t, m: c_int, n: c_int, a: *mut T, lda: c_int, tau: *mut T) -> R {
    if m < 0 || n < 0 || lda < m.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let sz = std::mem::size_of::<T>() as u64;
    let w = Tmp::new(n.max(1) as u64 * sz).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    let kmin = m.min(n);
    let p = T::P;
    // panels of up to the rows geqr2r's registers allow (a thread per row): factored by geqr2r with V and T, then
    // applied blocked; taller ones column by column (ZLUDA_SOLVER_HOST_PANELS: always)
    let rows_max = if std::env::var_os("ZLUDA_SOLVER_HOST_PANELS").is_some() {
        0
    } else {
        LIB.max_block(&format!("{p}geqr2r")) as c_int
    };
    let (v, tt) = if m.min(rows_max) > 0 {
        (Some(tmp(m.min(rows_max) as u64 * NB as u64 * sz)?), Some(tmp((NB * NB) as u64 * sz)?))
    } else {
        (None, None)
    };
    let (one, zero, mone) = (T::from_f64(1.0), T::from_f64(0.0), T::from_f64(-1.0));
    let mut jj = 0;
    while jj < kmin {
        let jb = NB.min(kmin - jj);
        let rows = m - jj;
        let blocked = match (&v, &tt) {
            (Some(v), Some(tt)) if rows <= rows_max => Some((v, tt)),
            _ => None,
        };
        let Some((v, tt)) = blocked else {
            for j in jj..jj + jb {
                geqr_column(bh, m, n, a, lda, tau, j, w.0 as *mut T)?;
            }
            jj += jb;
            continue;
        };
        // one SIMD group: geqr2r1 (no threadgroup memory, no barriers)
        let kname = if rows <= 32 && std::env::var("ZLUDA_SOLVER_QR1").map(|v| v != "0").unwrap_or(true) {
            format!("{p}geqr2r1")
        } else {
            format!("{p}geqr2r")
        };
        klaunch(&kname, 1, (rows as u32).div_ceil(32) * 32, &[
            i32a(m), i32a(jb), i32a(lda), i32a(jj), ptr(a as u64), ptr(tau as u64), ptr(v.0), ptr(tt.0),
        ])?;
        let nt = n - jj - jb;
        if nt > 0 {
            // A(jj:, jj+jb:) = (I - V T V^T)^T A(jj:, jj+jb:) = A - V (T^T (V^T A))
            let w1 = tmp(jb as u64 * nt as u64 * sz)?;
            let w2 = tmp(jb as u64 * nt as u64 * sz)?;
            let c = at(a, lda, jj, jj + jb);
            let (vp, tp) = (v.0 as *const T, tt.0 as *const T);
            bl(blas::gemm::<T>(bh, OP_T, OP_N, jb, nt, rows, &one, vp, rows, 0, c, lda, 0, &zero, w1.0 as *mut T, jb, 0,
                               1))?;
            bl(blas::gemm::<T>(bh, OP_T, OP_N, jb, nt, jb, &one, tp, jb, 0, w1.0 as *const T, jb, 0, &zero,
                               w2.0 as *mut T, jb, 0, 1))?;
            bl(blas::gemm::<T>(bh, OP_N, OP_N, rows, nt, jb, &mone, vp, rows, 0, w2.0 as *const T, jb, 0, &one, c, lda,
                               0, 1))?;
        }
        jj += jb;
    }
    Ok(())
}

/// one column of geqrf on cuBLAS's level-1/2 kernels: the reflector of A(j:m, j), applied to A(j:m, j+1:n)
unsafe fn geqr_column<T: Elem>(bh: cublasHandle_t, m: c_int, n: c_int, a: *mut T, lda: c_int, tau: *mut T, j: c_int,
                               w: *mut T) -> R {
    let one = T::from_f64(1.0);
    let zero = T::from_f64(0.0);
    let len = m - j;
    let alpha = rd(at(a, lda, j, j))?.to_f64();
    let mut xnorm = T::from_f64(0.0);
    if len > 1 {
        bl(blas::nrm2::<T>(bh, len - 1, at(a, lda, j + 1, j), 1, &mut xnorm))?;
    }
    let xn = xnorm.to_f64();
    let t = if xn == 0.0 {
        0.0
    } else {
        let beta = -alpha.signum() * alpha.hypot(xn);
        let beta = if alpha == 0.0 { -alpha.hypot(xn) } else { beta };
        let t = (beta - alpha) / beta;
        let inv = T::from_f64(1.0 / (alpha - beta));
        bl(blas::scal::<T>(bh, len - 1, &inv, at(a, lda, j + 1, j), 1))?;
        if j + 1 < n {
            // A(j:m, j+1:n) -= tau v (v^T A(j:m, j+1:n)), v = (1, A(j+1:m, j))
            wr(at(a, lda, j, j), one)?;
            bl(blas::gemv::<T>(bh, OP_T, len, n - j - 1, &one, at(a, lda, j, j + 1), lda, at(a, lda, j, j), 1, &zero,
                               w, 1))?;
            let mt = T::from_f64(-t);
            bl(blas::ger::<T>(bh, len, n - j - 1, &mt, at(a, lda, j, j), 1, w, 1, at(a, lda, j, j + 1), lda))?;
        }
        wr(at(a, lda, j, j), T::from_f64(beta))?;
        t
    };
    wr(tau.add(j as usize), T::from_f64(t))
}

/// T of LAPACK's dlarft (forward, columnwise; jb x jb upper triangular, column-major) from G = V^T V (ld 32)
fn larft<T: Elem>(gm: &[T], jb: usize, taus: &[T]) -> Vec<f64> {
    let mut t = vec![0.0f64; jb * jb];
    for i in 0..jb {
        let ti = taus[i].to_f64();
        for r in 0..i {
            let s: f64 = (r..i).map(|l| t[r + l * jb] * gm[l + i * NB as usize].to_f64()).sum();
            t[r + i * jb] = -ti * s;
        }
        t[i + i * jb] = ti;
    }
    t
}

/// Blocks of reflectors prepared together (8 x 32 columns)
const GROUP: c_int = 8;

/// ormqr: C = op(Q) C (left) or C op(Q) (right), Q = H_0 ... H_{k-1} from geqrf; 32 reflectors at a time as
/// I - V T V^T (LAPACK's dormqr / dlarfb). Up to GROUP blocks are prepared together: their V (unit lower, from
/// the group's first diagonal entry down: the rows above a block's diagonal are zero) in one launch, every block's
/// V^T V in one batched GEMM (T on the host from it, as dlarft), and Y = V op(T) (left) or V op(T)^T (right) in
/// another; then each block is two GEMMs: left C -= Y (V^T C), right C -= (C V) Y^T. `ident` (orgqr: left, N, C
/// the first columns of I): block j0 changes only C(j0:, j0:), the columns before j0 are still unit vectors above
/// row j0 (LAPACK's dorgqr)
unsafe fn ormqr<T: Elem>(h: &mut Handle, side: c_int, trans: c_int, m: c_int, n: c_int, k: c_int, a: *const T, lda: c_int,
                         tau: *const T, c: *mut T, ldc: c_int, ident: bool) -> R {
    let nq = if side == LEFT { m } else { n };
    if !matches!(side, LEFT | RIGHT) || !matches!(trans, OP_N | OP_T | OP_C) || m < 0 || n < 0 || k < 0 || k > nq
        || lda < nq.max(1) || ldc < m.max(1)
    {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if m == 0 || n == 0 || k == 0 {
        return Ok(());
    }
    let bh = h.bh();
    let taus: Vec<T> = read_slice(tau as u64, k as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    let left = side == LEFT;
    let tr = trans != OP_N;
    // left N and right T apply the last block first
    let backward = left != tr;
    // Y's factor: op(T) on the left, op(T)^T on the right
    let transpose_t = left == tr;
    let mut groups: Vec<c_int> = (0..k).step_by((NB * GROUP) as usize).collect();
    if backward {
        groups.reverse();
    }
    let sz = std::mem::size_of::<T>() as u64;
    let (one, zero, mone) = (T::from_f64(1.0), T::from_f64(0.0), T::from_f64(-1.0));
    for g0 in groups {
        let kg = (NB * GROUP).min(k - g0);
        let nblk = (kg + NB - 1) / NB;
        let wide = nblk * NB;
        let rg = nq - g0;
        // V of the group (rg x wide, ld rg); padding columns of a last partial block are zeros (they meet T's
        // zero rows in Y)
        let v = if wide > kg {
            Tmp::with(&vec![zero; (rg * wide) as usize]).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?
        } else {
            tmp((rg * wide) as u64 * sz)?
        };
        bl(blas::unit_lower::<T>(rg, kg, at(a as *mut T, lda, g0, g0) as u64, lda, v.0))?;
        let vp = v.0 as *const T;
        let bs = (rg * NB) as i64;
        let g = tmp((NB * NB * nblk) as u64 * sz)?;
        bl(blas::gemm::<T>(bh, OP_T, OP_N, NB, NB, rg, &one, vp, rg, bs, vp, rg, bs, &zero, g.0 as *mut T, NB,
                           (NB * NB) as i64, nblk))?;
        let gm: Vec<T> = read_slice(g.0, (NB * NB * nblk) as usize).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
        let mut tall = vec![zero; (NB * NB * nblk) as usize];
        for b in 0..nblk as usize {
            let j0 = g0 as usize + b * NB as usize;
            let jb = (NB as usize).min(k as usize - j0);
            let t = larft(&gm[b * (NB * NB) as usize..], jb, &taus[j0..]);
            let dst = &mut tall[b * (NB * NB) as usize..];
            for cc in 0..jb {
                for r in 0..jb {
                    let x = if transpose_t { t[cc + r * jb] } else { t[r + cc * jb] };
                    dst[r + cc * NB as usize] = T::from_f64(x);
                }
            }
        }
        let tg = Tmp::with(&tall).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
        let y = tmp((rg * wide) as u64 * sz)?;
        bl(blas::gemm::<T>(bh, OP_N, OP_N, rg, NB, NB, &one, vp, rg, bs, tg.0 as *const T, NB, (NB * NB) as i64,
                           &zero, y.0 as *mut T, rg, bs, nblk))?;
        let mut blocks: Vec<c_int> = (0..nblk).collect();
        if backward {
            blocks.reverse();
        }
        for b in blocks {
            let cb = b * NB;
            let j0 = g0 + cb;
            let jb = NB.min(k - j0);
            let rows = nq - j0;
            let (vb, yb) = (at(vp as *mut T, rg, cb, cb) as *const T, at(y.0 as *mut T, rg, cb, cb) as *const T);
            // the first column of C the block changes (left)
            let c0 = if ident { j0 } else { 0 };
            let other = if left { n - c0 } else { m };
            let w = tmp((jb * other) as u64 * sz)?;
            let wp = w.0 as *mut T;
            if left {
                // W = V^T C, C -= Y W (rows j0..)
                let cs = at(c, ldc, j0, c0);
                bl(blas::gemm::<T>(bh, OP_T, OP_N, jb, other, rows, &one, vb, rg, 0, cs, ldc, 0, &zero, wp, jb, 0, 1))?;
                bl(blas::gemm::<T>(bh, OP_N, OP_N, rows, other, jb, &mone, yb, rg, 0, wp, jb, 0, &one, cs, ldc, 0, 1))?;
            } else {
                // W = C V, C -= W Y^T (columns j0..)
                let cs = at(c, ldc, 0, j0);
                bl(blas::gemm::<T>(bh, OP_N, OP_N, m, jb, rows, &one, cs, ldc, 0, vb, rg, 0, &zero, wp, m, 0, 1))?;
                bl(blas::gemm::<T>(bh, OP_N, OP_T, m, rows, jb, &mone, wp, m, 0, yb, rg, 0, &one, cs, ldc, 0, 1))?;
            }
        }
    }
    Ok(())
}

/// orgqr: the first n columns of Q = H_0 ... H_{k-1} in place of A: Q applied to the first n columns of the
/// identity (blocked ormqr), then copied over A
unsafe fn orgqr<T: Elem>(h: &mut Handle, m: c_int, n: c_int, k: c_int, a: *mut T, lda: c_int, tau: *const T) -> R {
    if m < 0 || n < 0 || n > m || k < 0 || k > n || lda < m.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let mut id = vec![T::from_f64(0.0); (m * n) as usize];
    for j in 0..n as usize {
        id[j + j * m as usize] = T::from_f64(1.0);
    }
    let q = Tmp::with(&id).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    ormqr::<T>(h, LEFT, OP_N, m, n, k, a, lda, tau, q.0 as *mut T, m, true)?;
    let bh = h.bh();
    let (one, zero) = (T::from_f64(1.0), T::from_f64(0.0));
    let qp = q.0 as *const T;
    bl(blas::geam::<T>(bh, OP_N, OP_N, m, n, &one, qp, m, &zero, qp, m, a, lda))
}

// ------------------------------------------------------------------------------------- eigenvalues and SVD

unsafe fn load<T: Elem>(a: *const T, lda: c_int, m: c_int, n: c_int) -> R<Vec<f64>> {
    let mut v = vec![0.0; (m * n) as usize];
    for j in 0..n {
        let col: Vec<T> = read_slice(at(a as *mut T, lda, 0, j) as u64, m as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        for i in 0..m as usize {
            v[i + j as usize * m as usize] = col[i].to_f64();
        }
    }
    Ok(v)
}

unsafe fn store<T: Elem>(v: &[f64], a: *mut T, lda: c_int, m: c_int, n: c_int) -> R {
    for j in 0..n as usize {
        let col: Vec<T> = (0..m as usize).map(|i| T::from_f64(v[i + j * m as usize])).collect();
        write_slice(at(a, lda, 0, j as c_int) as u64, &col).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    }
    Ok(())
}

/// The Jacobi options of syevj / gesvdj (syevjInfo_t / gesvdjInfo_t): a tolerance (the rotations' threshold is the
/// larger of it and the rounding noise of the dot products), the most sweeps, and what the last call did
#[derive(Clone, Copy)]
pub struct JOpts {
    tol: f64,
    max_sweeps: c_int,
    sweeps: c_int,
    residual: f64,
}

impl Default for JOpts {
    fn default() -> Self {
        JOpts { tol: 0.0, max_sweeps: 60, sweeps: 0, residual: 0.0 }
    }
}

/// One-sided Jacobi on the device (solver/gen_kernels.py): B (m x n, ld m) := B V with orthogonal columns,
/// V (n x n, ld n; withv) := V J_1 J_2 ..., by sweeps of rotations on disjoint column pairs until a sweep rotates
/// nothing. B and V in threadgroup memory if they fit ({p}jsmall: every sweep in one launch); else round-robin
/// rounds of column blocks ({p}jblock: a workgroup per block pair, nb = 8 columns up to 256 columns, 16 beyond,
/// `ZLUDA_SOLVER_JB` overrides; syevd 160, a sweep: 908 us with nb = 16, 808 with 8, 593 with 8 and jblock8);
/// very tall B (m >= 4096) a workgroup per column pair ({p}jrot).
/// Returns the sweeps done (o's tolerance and most sweeps).
unsafe fn jacobi_opts<T: Elem>(m: c_int, n: c_int, b: u64, v: u64, withv: bool, o: &JOpts) -> R<c_int> {
    if n < 2 {
        return Ok(0);
    }
    let maxsw = o.max_sweeps.clamp(1, 1000);
    let nn = n + (n & 1);
    let eps = if T::P == "s" { f32::EPSILON as f64 } else { f64::EPSILON };
    // rotations stop below the rounding noise of the dot products
    let tolv = T::from_f64((2.0 * eps * (m as f64).sqrt().max(4.0)).max(o.tol));
    let tol = || crate::agx::Arg::Value(tolv.bytes());
    let flag = tmp(4)?;
    // B and V in threadgroup memory: every sweep in one launch (solver/gen_kernels.py JCAP)
    let cap = if T::P == "s" { 7936 } else { 3968 };
    let small = std::env::var("ZLUDA_SOLVER_JSMALL").map(|v| v != "0").unwrap_or(true);
    if small && m * n + if withv { n * n } else { 0 } <= cap {
        let name = variant(&format!("{}jsmall", T::P), "2", m.max(n), 64, nn / 2);
        klaunch(&name, 1, groups(&name, nn / 2), &[
            i32a(m), i32a(n), i32a(nn), ptr(b), ptr(v), i32a(withv as i32), tol(), i32a(maxsw), ptr(flag.0),
        ])?;
        return read::<i32>(flag.0).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR);
    }
    let jb: c_int = std::env::var("ZLUDA_SOLVER_JB").ok().and_then(|v| v.parse().ok())
        .unwrap_or(if n <= 256 { 8 } else { 16 });
    let tall = m >= 4096;
    let nblk = (n + jb - 1) / jb;
    let nblk = (nblk + (nblk & 1)).max(2);
    let mut done = 0;
    for _sweep in 0..maxsw {
        done += 1;
        write(flag.0, 0i32).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
        if tall {
            for rnd in 0..nn - 1 {
                klaunch(&format!("{}jrot", T::P), (nn / 2) as u32, 256, &[
                    i32a(m), i32a(n), i32a(nn), i32a(rnd), ptr(b), i32a(m), ptr(v), i32a(n), i32a(withv as i32), tol(),
                    ptr(flag.0),
                ])?;
            }
        } else {
            let name = variant(&format!("{}jblock", T::P), "8", m.max(n), 256, jb);
            for rnd in 0..nblk - 1 {
                klaunch(&name, (nblk / 2) as u32, groups(&name, jb), &[
                    i32a(m), i32a(n), i32a(jb), i32a(nblk), i32a(rnd), ptr(b), i32a(m), ptr(v), i32a(n),
                    i32a(withv as i32), tol(), ptr(flag.0),
                ])?;
            }
        }
        if read::<i32>(flag.0).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)? == 0 {
            break;
        }
    }
    Ok(done)
}

/// A Jacobi kernel's variant with more rows per lane (suffix), which keeps a rotation's columns of up to `max`
/// rows in registers (B's m and V's n: it has no path for longer columns), for columns of more rows than the base
/// kernel's register path (max / 2) and at most `max`, if its registers still allow a SIMD group for each of the
/// `pairs` pairs it rotates at a time (syevd 48: jsmall2 with a loop path too had 78 registers, 640 threads for 24
/// pairs and lost to jsmall, 775 against 698 us; without it 62 registers, 768 threads, 445 us against jsmall's 581).
/// `ZLUDA_SOLVER_JRU=0` keeps the base kernels.
fn variant(base: &str, suffix: &str, rows: c_int, max: c_int, pairs: c_int) -> String {
    let off = std::env::var("ZLUDA_SOLVER_JRU").map(|v| v == "0").unwrap_or(false);
    let name = format!("{base}{suffix}");
    if !off && rows > max / 2 && rows <= max && LIB.max_block(&name) >= pairs.clamp(1, 32) as u32 * 32 {
        name
    } else {
        base.to_string()
    }
}

/// Threads for `want` SIMD groups (1 to 32) of a kernel that loops over its groups: as many as its registers allow
fn groups(name: &str, want: c_int) -> u32 {
    (want.clamp(1, 32) as u32 * 32).min(LIB.max_block(name))
}

/// B (m x n) = A (mode 0), or the symmetric matrix of A's lower (1) or upper (2) triangle, and a copy in b2 if given;
/// V = I (n x n); the column sums of |B|
unsafe fn jinit<T: Elem>(m: c_int, n: c_int, mode: c_int, a: *const T, lda: c_int, b: u64, b2: Option<u64>, v: u64)
                         -> R<Vec<f64>> {
    let cs = tmp(n as u64 * std::mem::size_of::<T>() as u64)?;
    klaunch(&format!("{}jinit", T::P), grid1(n as u64 * 32, 256), 256, &[
        i32a(m), i32a(n), i32a(mode), ptr(a as u64), i32a(lda), ptr(b), ptr(b2.unwrap_or(b)), i32a(b2.is_some() as i32),
        ptr(v), ptr(cs.0),
    ])?;
    let sums: Vec<T> = read_slice(cs.0, n as usize).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    Ok(sums.iter().map(|x| x.to_f64()).collect())
}

/// x_j . y_j for the n columns (m rows); jinit and coldot take a SIMD group a column (syevd 40: jinit 19.7 -> 4.7 us)
unsafe fn coldot<T: Elem>(m: c_int, n: c_int, x: u64, ldx: c_int, y: u64, ldy: c_int) -> R<Vec<f64>> {
    let o = tmp(n as u64 * std::mem::size_of::<T>() as u64)?;
    klaunch(&format!("{}coldot", T::P), grid1(n as u64 * 32, 256), 256, &[
        i32a(m), i32a(n), ptr(x), i32a(ldx), ptr(y), i32a(ldy), ptr(o.0),
    ])?;
    let r: Vec<T> = read_slice(o.0, n as usize).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    Ok(r.iter().map(|x| x.to_f64()).collect())
}

/// dst(:, c) (or row c, trans) = src(:, idx[c]) (m rows) * scl[c] if given
unsafe fn permcols<T: Elem>(m: c_int, n: c_int, src: u64, lds: c_int, idx: &Tmp, scl: Option<&Tmp>, dst: u64,
                            ldd: c_int, trans: bool) -> R {
    klaunch(&format!("{}permcols", T::P), grid1((m * n) as u64, 256), 256, &[
        i32a(m), i32a(n), ptr(src), i32a(lds), ptr(idx.0), ptr(scl.unwrap_or(idx).0), i32a(scl.is_some() as i32),
        ptr(dst), i32a(ldd), i32a(trans as i32),
    ])
}

fn order(v: &[f64], descending: bool) -> Vec<i32> {
    let mut idx: Vec<i32> = (0..v.len() as i32).collect();
    idx.sort_by(|&x, &y| {
        let o = v[x as usize].partial_cmp(&v[y as usize]).unwrap_or(std::cmp::Ordering::Equal);
        if descending {
            o.reverse()
        } else {
            o
        }
    });
    idx
}

/// |B - X diag(d)|_F for m x n B and X (ld m), d of n; f (m x n) the scratch
unsafe fn resid<T: Elem>(bh: cublasHandle_t, m: c_int, n: c_int, b: *const T, x: *const T, d: *const T, f: *mut T) -> R<f64> {
    let (one, m1) = (T::from_f64(1.0), T::from_f64(-1.0));
    bl(blas::dgmm::<T>(bh, RIGHT, m, n, x, m, d, 1, f, m))?;
    bl(blas::geam::<T>(bh, OP_N, OP_N, m, n, &one, b, m, &m1, f, m, f, m))?;
    let mut r = T::from_f64(0.0);
    bl(blas::nrm2::<T>(bh, m * n, f, 1, &mut r))?;
    Ok(r.to_f64())
}

/// The symmetric eigenproblem by one-sided Jacobi on B = A + s I, s = the largest column sum of |A| >= |A|_2 (B is
/// positive semidefinite: its singular vectors are its eigenvectors, and eigenvalues of opposite signs do not mix).
/// The eigenvalues are the Rayleigh quotients v^T A v (A V by a GEMM), ascending.
unsafe fn syevd<T: Elem>(bh: cublasHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: *mut T, lda: c_int, w: *mut T) -> R {
    syevd_opts::<T>(bh, jobz, uplo, n, a, lda, w, &mut JOpts::default())
}

/// syevd with Jacobi options (syevj): the sweeps done, and with vectors the residual |A V - V diag(W)|_F
unsafe fn syevd_opts<T: Elem>(bh: cublasHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: *mut T, lda: c_int, w: *mut T,
                              o: &mut JOpts) -> R {
    o.sweeps = 0;
    o.residual = 0.0;
    if !matches!(jobz, 0 | 1) || !matches!(uplo, LOWER | UPPER) || n < 0 || lda < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let bytes = (n * n) as u64 * std::mem::size_of::<T>() as u64;
    let (f, b, v) = (tmp(bytes)?, tmp(bytes)?, tmp(bytes)?);
    let sums = jinit::<T>(n, n, if uplo == LOWER { 1 } else { 2 }, a, lda, f.0, Some(b.0), v.0)?;
    let shift = sums.iter().cloned().fold(0.0, f64::max);
    let (one, zero) = (T::from_f64(1.0), T::from_f64(0.0));
    let (fp, bp, vp) = (f.0 as *mut T, b.0 as *mut T, v.0 as *mut T);
    klaunch(&format!("{}diagadd", T::P), grid1(n as u64, 256), 256, &[
        i32a(n), ptr(b.0), i32a(n), crate::agx::Arg::Value(T::from_f64(shift).bytes()),
    ])?;
    o.sweeps = jacobi_opts::<T>(n, n, b.0, v.0, true, o)?;
    // B := A V; lambda_j = v_j . (A v_j)
    bl(blas::gemm::<T>(bh, OP_N, OP_N, n, n, n, &one, fp, n, 0, vp, n, 0, &zero, bp, n, 0, 1))?;
    let lam = coldot::<T>(n, n, v.0, n, b.0, n)?;
    if jobz == 1 {
        // |A V - V diag(lambda)|_F (B = A V): F := V diag(lambda), F := B - F
        let lv: Vec<T> = lam.iter().map(|&x| T::from_f64(x)).collect();
        let lt = Tmp::with(&lv).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
        o.residual = resid::<T>(bh, n, n, bp, vp, lt.0 as *const T, fp)?;
    }
    let idx = order(&lam, false);
    let wv: Vec<T> = idx.iter().map(|&i| T::from_f64(lam[i as usize])).collect();
    write_slice(w as u64, &wv).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    if jobz == 1 {
        let it = Tmp::with(&idx).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
        permcols::<T>(n, n, v.0, n, &it, None, a as u64, lda, false)?;
    }
    Ok(())
}

/// Columns `from..cols` of an m x cols orthonormal basis whose first `from` columns are given (zero columns among
/// those are replaced too): Gram-Schmidt against the unit vectors
fn complete_basis(u: &mut Vec<f64>, m: usize, from: usize, cols: usize, given: &[bool]) {
    u.resize(m * cols, 0.0);
    let mut have: Vec<usize> = (0..from).filter(|&j| given[j]).collect();
    let mut unit = 0;
    for j in 0..cols {
        if j < from && given[j] {
            continue;
        }
        loop {
            let mut x = vec![0.0; m];
            x[unit % m] = 1.0;
            unit += 1;
            for _ in 0..2 {
                for &h in &have {
                    let d: f64 = (0..m).map(|k| x[k] * u[k + h * m]).sum();
                    for k in 0..m {
                        x[k] -= d * u[k + h * m];
                    }
                }
            }
            let nrm = x.iter().map(|v| v * v).sum::<f64>().sqrt();
            if nrm > 1e-8 {
                for k in 0..m {
                    u[k + j * m] = x[k] / nrm;
                }
                have.push(j);
                break;
            }
            if unit > 4 * m {
                return;
            }
        }
    }
}

unsafe fn gesvd<T: Elem>(h: &mut Handle, jobu: c_char, jobvt: c_char, m: c_int, n: c_int, a: *mut T, lda: c_int,
                         s: *mut T, u: *mut T, ldu: c_int, vt: *mut T, ldvt: c_int) -> R {
    gesvd_opts::<T>(h, jobu, jobvt, m, n, a, lda, s, u, ldu, vt, ldvt, &mut JOpts::default())
}

/// gesvd with Jacobi options (gesvdj): the sweeps done
unsafe fn gesvd_opts<T: Elem>(h: &mut Handle, jobu: c_char, jobvt: c_char, m: c_int, n: c_int, a: *mut T, lda: c_int,
                              s: *mut T, u: *mut T, ldu: c_int, vt: *mut T, ldvt: c_int, o: &mut JOpts) -> R {
    o.sweeps = 0;
    let (ju, jv) = (jobu as u8, jobvt as u8);
    if !b"ASON".contains(&ju) || !b"ASON".contains(&jv) || (ju == b'O' && jv == b'O') || m < n || n < 0
        || lda < m.max(1)
    {
        // cuSOLVER's gesvd needs m >= n
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if (ju == b'A' && ldu < m.max(1)) || (ju == b'S' && ldu < m.max(1)) || (jv == b'A' || jv == b'S') && ldvt < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let sz = std::mem::size_of::<T>() as u64;
    // a tall A is factored A = QR first and R's columns rotated: rotations over n rows instead of m, and U = Q U_R
    // (A is destroyed either way; not for U in A's place, which holds Q)
    let qr = m >= 2 * n && n >= 2 && ju != b'O'
        && std::env::var("ZLUDA_SOLVER_GESVD_QR").map(|v| v != "0").unwrap_or(true);
    let tau = tmp(n as u64 * sz)?;
    let rows = if qr { n } else { m };
    if qr {
        geqrf::<T>(h.bh(), m, n, a, lda, tau.0 as *mut T)?;
    }
    let (b, v) = (tmp((rows * n) as u64 * sz)?, tmp((n * n) as u64 * sz)?);
    jinit::<T>(rows, n, if qr { 3 } else { 0 }, a, lda, b.0, None, v.0)?;
    o.sweeps = jacobi_opts::<T>(rows, n, b.0, v.0, jv != b'N', o)?;
    // the singular values are the column norms, U's columns the normalized columns
    let sv: Vec<f64> = coldot::<T>(rows, n, b.0, rows, b.0, rows)?.iter().map(|x| x.max(0.0).sqrt()).collect();
    let idx = order(&sv, true);
    let svt: Vec<T> = idx.iter().map(|&i| T::from_f64(sv[i as usize])).collect();
    write_slice(s as u64, &svt).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    let it = Tmp::with(&idx).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    if ju != b'N' {
        // columns of (numerically) zero singular values have no direction: completed to an orthonormal basis
        let eps = if T::P == "s" { f32::EPSILON as f64 } else { f64::EPSILON };
        let floor = svt[0].to_f64() * eps * m as f64;
        let given: Vec<bool> = idx.iter().map(|&i| sv[i as usize] > floor && sv[i as usize] > 0.0).collect();
        let scl: Vec<T> = idx.iter().zip(&given)
            .map(|(&i, &g)| T::from_f64(if g { 1.0 / sv[i as usize] } else { 0.0 }))
            .collect();
        let st = Tmp::with(&scl).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
        let (dst, ldd) = if ju == b'O' { (a, lda) } else { (u, ldu) };
        permcols::<T>(rows, n, b.0, rows, &it, Some(&st), dst as u64, ldd, false)?;
        if qr {
            store::<T>(&vec![0.0; ((m - n) * n) as usize], at(dst, ldd, n, 0), ldd, m - n, n)?;
            ormqr::<T>(h, LEFT, OP_N, m, n, n, a, lda, tau.0 as *const T, dst, ldd, false)?;
        }
        let cols = if ju == b'A' { m } else { n };
        if cols > n || given.iter().any(|g| !g) {
            let mut uu = load(dst, ldd, m, n)?;
            complete_basis(&mut uu, m as usize, n as usize, cols as usize, &given);
            store(&uu, dst, ldd, m, cols)?;
        }
    }
    match jv {
        b'A' | b'S' => permcols::<T>(n, n, v.0, n, &it, None, vt as u64, ldvt, true)?,
        b'O' => permcols::<T>(n, n, v.0, n, &it, None, a as u64, lda, true)?,
        _ => {}
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------- entry points

fn status(r: R) -> cusolverStatus_t {
    match r {
        Ok(()) => CUSOLVER_STATUS_SUCCESS,
        Err(e) => e,
    }
}

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> cusolverStatus_t {
            if !crate::cuda::library_sync(stringify!($name)) {
                return CUSOLVER_STATUS_NOT_SUPPORTED;
            }
            status((|| -> R { $body })())
        }
    )*};
}

unsafe fn lwork(p: *mut c_int, v: c_int) -> R {
    if p.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    *p = v.max(1);
    Ok(())
}

unsafe fn bytes(dev: *mut usize, host: *mut usize, v: usize) -> R {
    if dev.is_null() || host.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    *dev = v.max(8);
    *host = 0;
    Ok(())
}

/// The S / D routine for a cudaDataType (the generic API)
macro_rules! by_type {
    ($dt:expr, $f:ident, $($a:expr),*) => {
        match $dt {
            CUDA_R_32F => $f::<f32>($($a),*),
            CUDA_R_64F => $f::<f64>($($a),*),
            _ => Err(CUSOLVER_STATUS_NOT_SUPPORTED),
        }
    };
}

/// by_type! with the complex forms (src/solver/complex.rs) for CUDA_C_32F / CUDA_C_64F
macro_rules! by_type_c {
    ($dt:expr, $f:ident, $($a:expr),*) => {
        match $dt {
            complex::CUDA_C_32F => complex::$f::<f32>($($a),*),
            complex::CUDA_C_64F => complex::$f::<f64>($($a),*),
            _ => by_type!($dt, $f, $($a),*),
        }
    };
}

unsafe fn getrf_entry<T: Elem>(h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int, ipiv: *mut c_void,
                               wide: bool, inf: *mut c_int) -> R {
    let h = hd(h)?;
    let (piv, i) = getrf::<T>(h.bh(), m, n, a as *mut T, lda, !ipiv.is_null())?;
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

unsafe fn getrs_entry<T: Elem>(h: cusolverDnHandle_t, trans: c_int, n: c_int, nrhs: c_int, a: *const c_void, lda: c_int,
                               ipiv: *const c_void, wide: bool, bm: *mut c_void, ldb: c_int, inf: *mut c_int) -> R {
    let h = hd(h)?;
    let piv: Option<Vec<i32>> = if ipiv.is_null() {
        None
    } else if wide {
        let p: Vec<i64> = read_slice(ipiv as u64, n.max(0) as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        Some(p.iter().map(|&x| x as i32).collect())
    } else {
        Some(read_slice(ipiv as u64, n.max(0) as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?)
    };
    getrs::<T>(h.bh(), trans, n, nrhs, a as *const T, lda, piv.as_deref(), bm as *mut T, ldb)?;
    info(inf, 0)
}

unsafe fn potrf_entry<T: Elem>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, inf: *mut c_int) -> R {
    let i = potrf::<T>(hd(h)?, uplo, n, a as *mut T, lda)?;
    info(inf, i)
}

unsafe fn potrs_entry<T: Elem>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, nrhs: c_int, a: *const c_void, lda: c_int,
                               bm: *mut c_void, ldb: c_int, inf: *mut c_int) -> R {
    potrs::<T>(hd(h)?, uplo, n, nrhs, a as *const T, lda, bm as *mut T, ldb)?;
    info(inf, 0)
}

unsafe fn geqrf_entry<T: Elem>(h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int, tau: *mut c_void,
                               inf: *mut c_int) -> R {
    geqrf::<T>(hd(h)?.bh(), m, n, a as *mut T, lda, tau as *mut T)?;
    info(inf, 0)
}

unsafe fn syevd_entry<T: Elem>(h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
                               w: *mut c_void, inf: *mut c_int) -> R {
    syevd::<T>(hd(h)?.bh(), jobz, uplo, n, a as *mut T, lda, w as *mut T)?;
    info(inf, 0)
}

/// the real type of a cudaDataType's values (eigenvalues and singular values of complex matrices are real)
fn real_of(t: c_int) -> c_int {
    match t {
        complex::CUDA_C_32F => CUDA_R_32F,
        complex::CUDA_C_64F => CUDA_R_64F,
        t => t,
    }
}

fn i32of(v: i64) -> R<c_int> {
    c_int::try_from(v).map_err(|_| CUSOLVER_STATUS_NOT_SUPPORTED)
}

macro_rules! sd {
    ($($s:ident $d:ident ($($a:ident: $t:ty),*) => $f:ident($($call:expr),*);)*) => {
        entry! {$(
            fn $s($($a: $t),*) { $f::<f32>($($call),*) }
            fn $d($($a: $t),*) { $f::<f64>($($call),*) }
        )*}
    };
}

sd! {
    cusolverDnSgetrf cusolverDnDgetrf (h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int,
        _work: *mut c_void, ipiv: *mut c_int, inf: *mut c_int) => getrf_entry(h, m, n, a, lda, ipiv as *mut c_void, false, inf);
    cusolverDnSgetrs cusolverDnDgetrs (h: cusolverDnHandle_t, trans: c_int, n: c_int, nrhs: c_int, a: *const c_void,
        lda: c_int, ipiv: *const c_int, bm: *mut c_void, ldb: c_int, inf: *mut c_int)
        => getrs_entry(h, trans, n, nrhs, a, lda, ipiv as *const c_void, false, bm, ldb, inf);
    cusolverDnSpotrf cusolverDnDpotrf (h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
        _work: *mut c_void, _lwork: c_int, inf: *mut c_int) => potrf_entry(h, uplo, n, a, lda, inf);
    cusolverDnSpotrs cusolverDnDpotrs (h: cusolverDnHandle_t, uplo: c_int, n: c_int, nrhs: c_int, a: *const c_void,
        lda: c_int, bm: *mut c_void, ldb: c_int, inf: *mut c_int) => potrs_entry(h, uplo, n, nrhs, a, lda, bm, ldb, inf);
    cusolverDnSgeqrf cusolverDnDgeqrf (h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int,
        tau: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int) => geqrf_entry(h, m, n, a, lda, tau, inf);
    cusolverDnSsyevd cusolverDnDsyevd (h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: *mut c_void,
        lda: c_int, w: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int)
        => syevd_entry(h, jobz, uplo, n, a, lda, w, inf);
    cusolverDnSormqr cusolverDnDormqr (h: cusolverDnHandle_t, side: c_int, trans: c_int, m: c_int, n: c_int, k: c_int,
        a: *const c_void, lda: c_int, tau: *const c_void, c: *mut c_void, ldc: c_int, _work: *mut c_void,
        _lwork: c_int, inf: *mut c_int) => ormqr_entry(h, side, trans, m, n, k, a, lda, tau, c, ldc, inf);
    cusolverDnSorgqr cusolverDnDorgqr (h: cusolverDnHandle_t, m: c_int, n: c_int, k: c_int, a: *mut c_void, lda: c_int,
        tau: *const c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int) => orgqr_entry(h, m, n, k, a, lda, tau, inf);
    cusolverDnSgesvd cusolverDnDgesvd (h: cusolverDnHandle_t, jobu: c_char, jobvt: c_char, m: c_int, n: c_int,
        a: *mut c_void, lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, vt: *mut c_void, ldvt: c_int,
        _work: *mut c_void, _lwork: c_int, _rwork: *mut c_void, inf: *mut c_int)
        => gesvd_entry(h, jobu, jobvt, m, n, a, lda, s, u, ldu, vt, ldvt, inf);
    cusolverDnSpotrfBatched cusolverDnDpotrfBatched (h: cusolverDnHandle_t, uplo: c_int, n: c_int,
        a: *mut *mut c_void, lda: c_int, inf: *mut c_int, batch: c_int) => potrf_batched(h, uplo, n, a, lda, inf, batch);
    cusolverDnSpotrsBatched cusolverDnDpotrsBatched (h: cusolverDnHandle_t, uplo: c_int, n: c_int, nrhs: c_int,
        a: *mut *mut c_void, lda: c_int, bm: *mut *mut c_void, ldb: c_int, inf: *mut c_int, batch: c_int)
        => potrs_batched(h, uplo, n, nrhs, a, lda, bm, ldb, inf, batch);
}

unsafe fn ormqr_entry<T: Elem>(h: cusolverDnHandle_t, side: c_int, trans: c_int, m: c_int, n: c_int, k: c_int,
                               a: *const c_void, lda: c_int, tau: *const c_void, c: *mut c_void, ldc: c_int,
                               inf: *mut c_int) -> R {
    ormqr::<T>(hd(h)?, side, trans, m, n, k, a as *const T, lda, tau as *const T, c as *mut T, ldc, false)?;
    info(inf, 0)
}

unsafe fn orgqr_entry<T: Elem>(h: cusolverDnHandle_t, m: c_int, n: c_int, k: c_int, a: *mut c_void, lda: c_int,
                               tau: *const c_void, inf: *mut c_int) -> R {
    orgqr::<T>(hd(h)?, m, n, k, a as *mut T, lda, tau as *const T)?;
    info(inf, 0)
}

unsafe fn gesvd_entry<T: Elem>(h: cusolverDnHandle_t, jobu: c_char, jobvt: c_char, m: c_int, n: c_int, a: *mut c_void,
                               lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, vt: *mut c_void, ldvt: c_int,
                               inf: *mut c_int) -> R {
    gesvd::<T>(hd(h)?, jobu, jobvt, m, n, a as *mut T, lda, s as *mut T, u as *mut T, ldu, vt as *mut T, ldvt)?;
    info(inf, 0)
}

unsafe fn potrf_batched<T: Elem>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut *mut c_void, lda: c_int,
                                 inf: *mut c_int, batch: c_int) -> R {
    let h = hd(h)?;
    if batch < 0 || a.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let ptrs: Vec<u64> = read_slice(a as u64, batch as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    for (i, &p) in ptrs.iter().enumerate() {
        let r = potrf::<T>(h, uplo, n, p as *mut T, lda)?;
        info(if inf.is_null() { inf } else { inf.add(i) }, r)?;
    }
    Ok(())
}

unsafe fn potrs_batched<T: Elem>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, nrhs: c_int, a: *mut *mut c_void,
                                 lda: c_int, bm: *mut *mut c_void, ldb: c_int, inf: *mut c_int, batch: c_int) -> R {
    let h = hd(h)?;
    // cuSOLVER's potrsBatched supports nrhs = 1 only
    if batch < 0 || a.is_null() || bm.is_null() || nrhs != 1 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let pa: Vec<u64> = read_slice(a as u64, batch as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    let pb: Vec<u64> = read_slice(bm as u64, batch as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    for i in 0..batch as usize {
        potrs::<T>(h, uplo, n, nrhs, pa[i] as *const T, lda, pb[i] as *mut T, ldb)?;
    }
    info(inf, 0)
}

entry! {
    fn cusolverDnCreate(handle: *mut cusolverDnHandle_t) {
        if handle.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        if !crate::backend::use_agx() {
            trace("solver", "cuSOLVER needs ZLUDA_METAL_BACKEND=agx");
            return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
        }
        blas::library().map_err(|_| CUSOLVER_STATUS_NOT_INITIALIZED)?;
        *handle = Box::into_raw(Box::new(Handle { blas: Box::new(blas::internal_handle()), stream: std::ptr::null_mut(), det: 1, math: 1, emu: [0; 5] }));
        Ok(())
    }
    fn cusolverDnDestroy(handle: cusolverDnHandle_t) {
        hd(handle)?;
        drop(Box::from_raw(handle));
        Ok(())
    }
    fn cusolverDnSetStream(handle: cusolverDnHandle_t, stream: *mut c_void) {
        hd(handle)?.stream = stream;
        Ok(())
    }
    fn cusolverDnGetStream(handle: cusolverDnHandle_t, stream: *mut *mut c_void) {
        let h = hd(handle)?;
        if stream.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        *stream = h.stream;
        Ok(())
    }
    fn cusolverGetVersion(version: *mut c_int) {
        if version.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        *version = 11600;
        Ok(())
    }
    fn cusolverGetProperty(ty: c_int, value: *mut c_int) {
        if value.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        *value = match ty {
            0 => 11,
            1 => 6,
            2 => 0,
            _ => return Err(CUSOLVER_STATUS_INVALID_VALUE),
        };
        Ok(())
    }
    fn cusolverDnCreateParams(params: *mut cusolverDnParams_t) {
        if params.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        *params = Box::into_raw(Box::new(Params { _algo: 0 }));
        Ok(())
    }
    fn cusolverDnDestroyParams(params: cusolverDnParams_t) {
        if !params.is_null() {
            drop(Box::from_raw(params));
        }
        Ok(())
    }
    fn cusolverDnSetAdvOptions(params: cusolverDnParams_t, _function: c_int, _algo: c_int) {
        if params.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        Ok(())
    }

    // workspace sizes (in elements; the workspace is not used)
    fn cusolverDnSgetrf_bufferSize(h: cusolverDnHandle_t, _m: c_int, n: c_int, _a: *mut c_void, _lda: c_int, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnDgetrf_bufferSize(h: cusolverDnHandle_t, _m: c_int, n: c_int, _a: *mut c_void, _lda: c_int, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnSpotrf_bufferSize(h: cusolverDnHandle_t, _uplo: c_int, n: c_int, _a: *mut c_void, _lda: c_int, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnDpotrf_bufferSize(h: cusolverDnHandle_t, _uplo: c_int, n: c_int, _a: *mut c_void, _lda: c_int, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnSgeqrf_bufferSize(h: cusolverDnHandle_t, _m: c_int, n: c_int, _a: *mut c_void, _lda: c_int, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnDgeqrf_bufferSize(h: cusolverDnHandle_t, _m: c_int, n: c_int, _a: *mut c_void, _lda: c_int, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnSsyevd_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, _uplo: c_int, n: c_int, _a: *const c_void,
                                   _lda: c_int, _w: *const c_void, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnDsyevd_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, _uplo: c_int, n: c_int, _a: *const c_void,
                                   _lda: c_int, _w: *const c_void, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnSormqr_bufferSize(h: cusolverDnHandle_t, _side: c_int, _trans: c_int, m: c_int, _n: c_int, _k: c_int,
                                   _a: *const c_void, _lda: c_int, _tau: *const c_void, _c: *const c_void, _ldc: c_int,
                                   lw: *mut c_int) {
        hd(h)?;
        lwork(lw, m)
    }
    fn cusolverDnDormqr_bufferSize(h: cusolverDnHandle_t, _side: c_int, _trans: c_int, m: c_int, _n: c_int, _k: c_int,
                                   _a: *const c_void, _lda: c_int, _tau: *const c_void, _c: *const c_void, _ldc: c_int,
                                   lw: *mut c_int) {
        hd(h)?;
        lwork(lw, m)
    }
    fn cusolverDnSorgqr_bufferSize(h: cusolverDnHandle_t, m: c_int, _n: c_int, _k: c_int, _a: *const c_void, _lda: c_int,
                                   _tau: *const c_void, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, m)
    }
    fn cusolverDnDorgqr_bufferSize(h: cusolverDnHandle_t, m: c_int, _n: c_int, _k: c_int, _a: *const c_void, _lda: c_int,
                                   _tau: *const c_void, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, m)
    }
    fn cusolverDnSgesvd_bufferSize(h: cusolverDnHandle_t, m: c_int, n: c_int, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, m.max(n))
    }
    fn cusolverDnDgesvd_bufferSize(h: cusolverDnHandle_t, m: c_int, n: c_int, lw: *mut c_int) {
        hd(h)?;
        lwork(lw, m.max(n))
    }

    // the 64-bit generic API
    fn cusolverDnXgetrf_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _m: i64, n: i64, _ta: c_int,
                                   _a: *const c_void, _lda: i64, _tc: c_int, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXgetrf(h: cusolverDnHandle_t, _p: cusolverDnParams_t, m: i64, n: i64, ta: c_int, a: *mut c_void,
                        lda: i64, ipiv: *mut i64, _tc: c_int, _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize,
                        inf: *mut c_int) {
        let (m, n, lda) = (i32of(m)?, i32of(n)?, i32of(lda)?);
        by_type_c!(ta, getrf_entry, h, m, n, a, lda, ipiv as *mut c_void, true, inf)
    }
    fn cusolverDnXgetrs(h: cusolverDnHandle_t, _p: cusolverDnParams_t, trans: c_int, n: i64, nrhs: i64, ta: c_int,
                        a: *const c_void, lda: i64, ipiv: *const i64, tb: c_int, bm: *mut c_void, ldb: i64,
                        inf: *mut c_int) {
        if ta != tb {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        let (n, nrhs, lda, ldb) = (i32of(n)?, i32of(nrhs)?, i32of(lda)?, i32of(ldb)?);
        by_type_c!(ta, getrs_entry, h, trans, n, nrhs, a, lda, ipiv as *const c_void, true, bm, ldb, inf)
    }
    fn cusolverDnXpotrf_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _uplo: c_int, n: i64, _ta: c_int,
                                   _a: *const c_void, _lda: i64, _tc: c_int, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXpotrf(h: cusolverDnHandle_t, _p: cusolverDnParams_t, uplo: c_int, n: i64, ta: c_int, a: *mut c_void,
                        lda: i64, _tc: c_int, _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize,
                        inf: *mut c_int) {
        let (n, lda) = (i32of(n)?, i32of(lda)?);
        by_type_c!(ta, potrf_entry, h, uplo, n, a, lda, inf)
    }
    fn cusolverDnXpotrs(h: cusolverDnHandle_t, _p: cusolverDnParams_t, uplo: c_int, n: i64, nrhs: i64, ta: c_int,
                        a: *const c_void, lda: i64, tb: c_int, bm: *mut c_void, ldb: i64, inf: *mut c_int) {
        if ta != tb {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        let (n, nrhs, lda, ldb) = (i32of(n)?, i32of(nrhs)?, i32of(lda)?, i32of(ldb)?);
        by_type_c!(ta, potrs_entry, h, uplo, n, nrhs, a, lda, bm, ldb, inf)
    }
    fn cusolverDnXgeqrf_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _m: i64, n: i64, _ta: c_int,
                                   _a: *const c_void, _lda: i64, _tt: c_int, _tau: *const c_void, _tc: c_int,
                                   dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXgeqrf(h: cusolverDnHandle_t, _p: cusolverDnParams_t, m: i64, n: i64, ta: c_int, a: *mut c_void,
                        lda: i64, tt: c_int, tau: *mut c_void, _tc: c_int, _bd: *mut c_void, _sd: usize,
                        _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        if ta != tt {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        let (m, n, lda) = (i32of(m)?, i32of(n)?, i32of(lda)?);
        by_type_c!(ta, geqrf_entry, h, m, n, a, lda, tau, inf)
    }
    fn cusolverDnXsyevd_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _jobz: c_int, _uplo: c_int, n: i64,
                                   _ta: c_int, _a: *const c_void, _lda: i64, _tw: c_int, _w: *const c_void, _tc: c_int,
                                   dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXsyevd(h: cusolverDnHandle_t, _p: cusolverDnParams_t, jobz: c_int, uplo: c_int, n: i64, ta: c_int,
                        a: *mut c_void, lda: i64, tw: c_int, w: *mut c_void, _tc: c_int, _bd: *mut c_void, _sd: usize,
                        _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        if tw != real_of(ta) {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        let (n, lda) = (i32of(n)?, i32of(lda)?);
        by_type_c!(ta, syevd_entry, h, jobz, uplo, n, a, lda, w, inf)
    }
}

// ---------------------------------------------------- Jacobi API (syevj / gesvdj) and the 64-bit gesvd

/// syevjInfo_t and gesvdjInfo_t: the Jacobi options and what the last call did
pub type jacobiInfo_t = *mut JOpts;

unsafe fn jo(p: jacobiInfo_t) -> JOpts {
    if p.is_null() { JOpts::default() } else { *p }
}

unsafe fn jo_store(p: jacobiInfo_t, o: JOpts) {
    if !p.is_null() {
        *p = o;
    }
}

unsafe fn syevj_entry<T: Elem>(h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
                               w: *mut c_void, inf: *mut c_int, p: jacobiInfo_t, batch: c_int) -> R {
    let h = hd(h)?;
    if batch < 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mut o = jo(p);
    for i in 0..batch as usize {
        let ai = (a as *mut T).add(i * (lda.max(0) * n.max(0)) as usize);
        let wi = (w as *mut T).add(i * n.max(0) as usize);
        syevd_opts::<T>(h.bh(), jobz, uplo, n, ai, lda, wi, &mut o)?;
        info(if inf.is_null() { inf } else { inf.add(i) }, 0)?;
    }
    jo_store(p, o);
    Ok(())
}

/// gesvdj: A = U S V^T for any m x n (m < n through A^T = V S U^T), V not transposed; econ: U m x k, V n x k
/// (k = min(m, n)), else full. With vectors the residual is |A - U S V^T|_F, from a copy of A
unsafe fn gesvdj<T: Elem>(h: &mut Handle, jobz: c_int, econ: bool, m: c_int, n: c_int, a: *mut T, lda: c_int, s: *mut T,
                          u: *mut T, ldu: c_int, v: *mut T, ldv: c_int, o: &mut JOpts) -> R {
    if !matches!(jobz, 0 | 1) || m < 0 || n < 0 || lda < m.max(1) || (jobz == 1 && (ldu < m.max(1) || ldv < n.max(1))) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    o.sweeps = 0;
    o.residual = 0.0;
    let k = m.min(n);
    if k == 0 {
        return Ok(());
    }
    let bh = h.bh();
    let sz = std::mem::size_of::<T>() as u64;
    let (one, zero) = (T::from_f64(1.0), T::from_f64(0.0));
    let vec = jobz == 1;
    let a0 = if vec {
        let t = tmp((m * n) as u64 * sz)?;
        bl(blas::geam::<T>(bh, OP_N, OP_N, m, n, &one, a, lda, &zero, t.0 as *const T, m, t.0 as *mut T, m))?;
        Some(t)
    } else {
        None
    };
    let job = if econ { b'S' } else { b'A' } as c_char;
    let nul = std::ptr::null_mut::<T>();
    if m >= n {
        if !vec {
            gesvd_opts::<T>(h, b'N' as c_char, b'N' as c_char, m, n, a, lda, s, nul, 1, nul, 1, o)?;
        } else {
            let vt = tmp((n * n) as u64 * sz)?;
            gesvd_opts::<T>(h, job, b'A' as c_char, m, n, a, lda, s, u, ldu, vt.0 as *mut T, n, o)?;
            bl(blas::geam::<T>(h.bh(), OP_T, OP_N, n, n, &one, vt.0 as *const T, n, &zero, v, ldv, v, ldv))?;
        }
    } else {
        let at = tmp((m * n) as u64 * sz)?;
        let atp = at.0 as *mut T;
        bl(blas::geam::<T>(bh, OP_T, OP_N, n, m, &one, a, lda, &zero, atp, n, atp, n))?;
        if !vec {
            gesvd_opts::<T>(h, b'N' as c_char, b'N' as c_char, n, m, atp, n, s, nul, 1, nul, 1, o)?;
        } else {
            // A^T = U' S V'^T: V = U' (n x k or n x n), U = V' (m x m)
            let ut = tmp((m * m) as u64 * sz)?;
            gesvd_opts::<T>(h, job, b'A' as c_char, n, m, atp, n, s, v, ldv, ut.0 as *mut T, m, o)?;
            bl(blas::geam::<T>(h.bh(), OP_T, OP_N, m, m, &one, ut.0 as *const T, m, &zero, u, ldu, u, ldu))?;
        }
    }
    if let Some(c) = a0 {
        // A - (U diag(S)) V^T over the k singular triplets
        let us = tmp((m * k) as u64 * sz)?;
        bl(blas::dgmm::<T>(h.bh(), RIGHT, m, k, u, ldu, s, 1, us.0 as *mut T, m))?;
        let m1 = T::from_f64(-1.0);
        bl(blas::gemm::<T>(h.bh(), OP_N, OP_T, m, n, k, &m1, us.0 as *const T, m, 0, v, ldv, 0, &one, c.0 as *mut T, m, 0, 1))?;
        let mut r = zero;
        bl(blas::nrm2::<T>(h.bh(), m * n, c.0 as *const T, 1, &mut r))?;
        o.residual = r.to_f64();
    }
    Ok(())
}

unsafe fn gesvdj_entry<T: Elem>(h: cusolverDnHandle_t, jobz: c_int, econ: c_int, m: c_int, n: c_int, a: *mut c_void,
                                lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, v: *mut c_void, ldv: c_int,
                                inf: *mut c_int, p: jacobiInfo_t) -> R {
    let mut o = jo(p);
    gesvdj::<T>(hd(h)?, jobz, econ != 0, m, n, a as *mut T, lda, s as *mut T, u as *mut T, ldu, v as *mut T, ldv, &mut o)?;
    jo_store(p, o);
    info(inf, 0)
}

/// gesvdjBatched: full U (m x m) and V (n x n) of each A (lda n apart), S min(m, n) apart, U ldu m, V ldv n
unsafe fn gesvdj_batched<T: Elem>(h: cusolverDnHandle_t, jobz: c_int, m: c_int, n: c_int, a: *mut c_void, lda: c_int,
                                  s: *mut c_void, u: *mut c_void, ldu: c_int, v: *mut c_void, ldv: c_int,
                                  inf: *mut c_int, p: jacobiInfo_t, batch: c_int) -> R {
    let h = hd(h)?;
    if batch < 0 || m < 0 || n < 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mut o = jo(p);
    let (m_, n_) = (m as usize, n as usize);
    for i in 0..batch as usize {
        let ai = (a as *mut T).add(i * lda.max(0) as usize * n_);
        let si = (s as *mut T).add(i * m_.min(n_));
        let (ui, vi) = if jobz == 1 {
            ((u as *mut T).add(i * ldu.max(0) as usize * m_), (v as *mut T).add(i * ldv.max(0) as usize * n_))
        } else {
            (u as *mut T, v as *mut T)
        };
        gesvdj::<T>(h, jobz, false, m, n, ai, lda, si, ui, ldu, vi, ldv, &mut o)?;
        info(if inf.is_null() { inf } else { inf.add(i) }, 0)?;
    }
    jo_store(p, o);
    Ok(())
}

/// cusolverDnXgesvd (64-bit sizes; A, S, U, VT of one type)
unsafe fn xgesvd<T: Elem>(h: cusolverDnHandle_t, jobu: c_char, jobvt: c_char, m: i64, n: i64, a: *mut c_void, lda: i64,
                          s: *mut c_void, u: *mut c_void, ldu: i64, vt: *mut c_void, ldvt: i64, inf: *mut c_int) -> R {
    let (m, n, lda, ldu, ldvt) = (i32of(m)?, i32of(n)?, i32of(lda)?, i32of(ldu)?, i32of(ldvt)?);
    gesvd_entry::<T>(h, jobu, jobvt, m, n, a, lda, s, u, ldu, vt, ldvt, inf)
}

macro_rules! jinfo {
    ($create:ident $destroy:ident $tol:ident $sweeps:ident $sort:ident $resid:ident $got:ident) => {
        entry! {
            fn $create(p: *mut jacobiInfo_t) {
                if p.is_null() {
                    return Err(CUSOLVER_STATUS_INVALID_VALUE);
                }
                *p = Box::into_raw(Box::new(JOpts::default()));
                Ok(())
            }
            fn $destroy(p: jacobiInfo_t) {
                if !p.is_null() {
                    drop(Box::from_raw(p));
                }
                Ok(())
            }
            fn $tol(p: jacobiInfo_t, tol: f64) {
                if p.is_null() || !(tol >= 0.0) {
                    return Err(CUSOLVER_STATUS_INVALID_VALUE);
                }
                (*p).tol = tol;
                Ok(())
            }
            fn $sweeps(p: jacobiInfo_t, n: c_int) {
                if p.is_null() || n <= 0 {
                    return Err(CUSOLVER_STATUS_INVALID_VALUE);
                }
                (*p).max_sweeps = n;
                Ok(())
            }
            fn $sort(p: jacobiInfo_t, _sort: c_int) {
                // (the results are always sorted: eigenvalues ascending, singular values descending)
                if p.is_null() {
                    return Err(CUSOLVER_STATUS_INVALID_VALUE);
                }
                Ok(())
            }
            fn $resid(h: cusolverDnHandle_t, p: jacobiInfo_t, r: *mut f64) {
                hd(h)?;
                if p.is_null() || r.is_null() {
                    return Err(CUSOLVER_STATUS_INVALID_VALUE);
                }
                *r = (*p).residual;
                Ok(())
            }
            fn $got(h: cusolverDnHandle_t, p: jacobiInfo_t, n: *mut c_int) {
                hd(h)?;
                if p.is_null() || n.is_null() {
                    return Err(CUSOLVER_STATUS_INVALID_VALUE);
                }
                *n = (*p).sweeps;
                Ok(())
            }
        }
    };
}

jinfo!(cusolverDnCreateSyevjInfo cusolverDnDestroySyevjInfo cusolverDnXsyevjSetTolerance cusolverDnXsyevjSetMaxSweeps
       cusolverDnXsyevjSetSortEig cusolverDnXsyevjGetResidual cusolverDnXsyevjGetSweeps);
jinfo!(cusolverDnCreateGesvdjInfo cusolverDnDestroyGesvdjInfo cusolverDnXgesvdjSetTolerance
       cusolverDnXgesvdjSetMaxSweeps cusolverDnXgesvdjSetSortEig cusolverDnXgesvdjGetResidual cusolverDnXgesvdjGetSweeps);

sd! {
    cusolverDnSsyevj cusolverDnDsyevj (h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: *mut c_void,
        lda: c_int, w: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int, p: jacobiInfo_t)
        => syevj_entry(h, jobz, uplo, n, a, lda, w, inf, p, 1);
    cusolverDnSsyevjBatched cusolverDnDsyevjBatched (h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int,
        a: *mut c_void, lda: c_int, w: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int,
        p: jacobiInfo_t, batch: c_int) => syevj_entry(h, jobz, uplo, n, a, lda, w, inf, p, batch);
    cusolverDnSgesvdj cusolverDnDgesvdj (h: cusolverDnHandle_t, jobz: c_int, econ: c_int, m: c_int, n: c_int,
        a: *mut c_void, lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, v: *mut c_void, ldv: c_int,
        _work: *mut c_void, _lwork: c_int, inf: *mut c_int, p: jacobiInfo_t)
        => gesvdj_entry(h, jobz, econ, m, n, a, lda, s, u, ldu, v, ldv, inf, p);
    cusolverDnSgesvdjBatched cusolverDnDgesvdjBatched (h: cusolverDnHandle_t, jobz: c_int, m: c_int, n: c_int,
        a: *mut c_void, lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, v: *mut c_void, ldv: c_int,
        _work: *mut c_void, _lwork: c_int, inf: *mut c_int, p: jacobiInfo_t, batch: c_int)
        => gesvdj_batched(h, jobz, m, n, a, lda, s, u, ldu, v, ldv, inf, p, batch);
}

entry! {
    // workspace sizes (in elements; the workspace is not used)
    fn cusolverDnSsyevj_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, _uplo: c_int, n: c_int, _a: *const c_void,
                                   _lda: c_int, _w: *const c_void, lw: *mut c_int, _p: jacobiInfo_t) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnDsyevj_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, _uplo: c_int, n: c_int, _a: *const c_void,
                                   _lda: c_int, _w: *const c_void, lw: *mut c_int, _p: jacobiInfo_t) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnSsyevjBatched_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, _uplo: c_int, n: c_int,
                                          _a: *const c_void, _lda: c_int, _w: *const c_void, lw: *mut c_int,
                                          _p: jacobiInfo_t, _batch: c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnDsyevjBatched_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, _uplo: c_int, n: c_int,
                                          _a: *const c_void, _lda: c_int, _w: *const c_void, lw: *mut c_int,
                                          _p: jacobiInfo_t, _batch: c_int) {
        hd(h)?;
        lwork(lw, n)
    }
    fn cusolverDnSgesvdj_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, _econ: c_int, m: c_int, n: c_int,
                                    _a: *const c_void, _lda: c_int, _s: *const c_void, _u: *const c_void, _ldu: c_int,
                                    _v: *const c_void, _ldv: c_int, lw: *mut c_int, _p: jacobiInfo_t) {
        hd(h)?;
        lwork(lw, m.max(n))
    }
    fn cusolverDnDgesvdj_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, _econ: c_int, m: c_int, n: c_int,
                                    _a: *const c_void, _lda: c_int, _s: *const c_void, _u: *const c_void, _ldu: c_int,
                                    _v: *const c_void, _ldv: c_int, lw: *mut c_int, _p: jacobiInfo_t) {
        hd(h)?;
        lwork(lw, m.max(n))
    }
    fn cusolverDnSgesvdjBatched_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, m: c_int, n: c_int, _a: *const c_void,
                                           _lda: c_int, _s: *const c_void, _u: *const c_void, _ldu: c_int,
                                           _v: *const c_void, _ldv: c_int, lw: *mut c_int, _p: jacobiInfo_t,
                                           _batch: c_int) {
        hd(h)?;
        lwork(lw, m.max(n))
    }
    fn cusolverDnDgesvdjBatched_bufferSize(h: cusolverDnHandle_t, _jobz: c_int, m: c_int, n: c_int, _a: *const c_void,
                                           _lda: c_int, _s: *const c_void, _u: *const c_void, _ldu: c_int,
                                           _v: *const c_void, _ldv: c_int, lw: *mut c_int, _p: jacobiInfo_t,
                                           _batch: c_int) {
        hd(h)?;
        lwork(lw, m.max(n))
    }
    fn cusolverDnXgesvd_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _jobu: c_char, _jobvt: c_char,
                                   m: i64, n: i64, _ta: c_int, _a: *const c_void, _lda: i64, _ts: c_int,
                                   _s: *const c_void, _tu: c_int, _u: *const c_void, _ldu: i64, _tv: c_int,
                                   _vt: *const c_void, _ldvt: i64, _tc: c_int, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, m.max(n).max(1) as usize * 8)
    }
    fn cusolverDnXgesvd(h: cusolverDnHandle_t, _p: cusolverDnParams_t, jobu: c_char, jobvt: c_char, m: i64, n: i64,
                        ta: c_int, a: *mut c_void, lda: i64, ts: c_int, s: *mut c_void, tu: c_int, u: *mut c_void,
                        ldu: i64, tv: c_int, vt: *mut c_void, ldvt: i64, _tc: c_int, _bd: *mut c_void, _sd: usize,
                        _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        if ts != real_of(ta) || tu != ta || tv != ta {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        by_type_c!(ta, xgesvd, h, jobu, jobvt, m, n, a, lda, s, u, ldu, vt, ldvt, inf)
    }
}

// ----------------------------------------------- cuBLAS's batched LAPACK-style routines (on the same code)

/// a cuSOLVER status as cuBLAS's
fn cublas_status(r: R) -> c_int {
    match r {
        Ok(()) => 0,
        Err(CUSOLVER_STATUS_NOT_INITIALIZED) => 1,
        Err(CUSOLVER_STATUS_ALLOC_FAILED) => 3,
        Err(CUSOLVER_STATUS_INVALID_VALUE) => 7,
        Err(CUSOLVER_STATUS_NOT_SUPPORTED) => 15,
        Err(CUSOLVER_STATUS_EXECUTION_FAILED) => 13,
        Err(_) => 14, // INTERNAL_ERROR
    }
}

/// the matrices of a pointer array (device memory)
unsafe fn ptrs<T>(a: *const *mut T, batch: c_int) -> R<Vec<*mut T>> {
    if batch < 0 || (batch > 0 && a.is_null()) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let v: Vec<u64> = read_slice(a as u64, batch as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    Ok(v.into_iter().map(|p| p as *mut T).collect())
}

/// cuBLAS's handle checked; the work runs on an internal handle (host pointer mode, whatever the caller's)
unsafe fn internal(h: cublasHandle_t) -> R<Box<blas::Handle>> {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    Ok(Box::new(blas::internal_handle()))
}

unsafe fn getrf_batched<T: Elem>(h: cublasHandle_t, n: c_int, a: *const *mut T, lda: c_int, piv: *mut c_int,
                                 inf: *mut c_int, batch: c_int) -> R {
    let mut ih = internal(h)?;
    if n < 0 || lda < n.max(1) || inf.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    for (i, &m) in ptrs(a, batch)?.iter().enumerate() {
        let (p, r) = getrf::<T>(&mut *ih, n, n, m, lda, !piv.is_null())?;
        if !piv.is_null() {
            write_slice(piv.add(i * n as usize) as u64, &p).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        }
        wr(inf.add(i), r)?;
    }
    Ok(())
}

unsafe fn getrs_batched<T: Elem>(h: cublasHandle_t, trans: c_int, n: c_int, nrhs: c_int, a: *const *mut T, lda: c_int,
                                 piv: *const c_int, bm: *const *mut T, ldb: c_int, inf: *mut c_int, batch: c_int) -> R {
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
    let (am, bs) = (ptrs(a, batch)?, ptrs(bm, batch)?);
    for i in 0..batch as usize {
        let p: Option<Vec<i32>> = if piv.is_null() {
            None
        } else {
            Some(read_slice(piv.add(i * n as usize) as u64, n as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?)
        };
        getrs::<T>(&mut *ih, trans, n, nrhs, am[i], lda, p.as_deref(), bs[i], ldb)?;
    }
    Ok(())
}

/// C = inv(A) from getrf's factors: the identity solved by getrs; info[i] = j for U(j, j) = 0
unsafe fn getri_batched<T: Elem>(h: cublasHandle_t, n: c_int, a: *const *mut T, lda: c_int, piv: *const c_int,
                                 c: *const *mut T, ldc: c_int, inf: *mut c_int, batch: c_int) -> R {
    let mut ih = internal(h)?;
    if n < 0 || lda < n.max(1) || ldc < n.max(1) || inf.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (am, cm) = (ptrs(a, batch)?, ptrs(c, batch)?);
    for i in 0..batch as usize {
        let mut zero = 0;
        for j in 0..n {
            if rd(at(am[i], lda, j, j))?.to_f64() == 0.0 {
                zero = j + 1;
                break;
            }
        }
        wr(inf.add(i), zero)?;
        if zero != 0 {
            continue;
        }
        let mut id = vec![T::from_f64(0.0); n as usize];
        for j in 0..n as usize {
            id[j] = T::from_f64(1.0);
            write_slice(at(cm[i], ldc, 0, j as c_int) as u64, &id).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
            id[j] = T::from_f64(0.0);
        }
        let p: Option<Vec<i32>> = if piv.is_null() {
            None
        } else {
            Some(read_slice(piv.add(i * n as usize) as u64, n as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?)
        };
        getrs::<T>(&mut *ih, OP_N, n, n, am[i], lda, p.as_deref(), cm[i], ldc)?;
    }
    Ok(())
}

/// Ainv = inv(A) (A kept): A copied to Ainv, factored there with pivoting, then the identity solved in a copy
unsafe fn matinv_batched<T: Elem>(h: cublasHandle_t, n: c_int, a: *const *mut T, lda: c_int, ainv: *const *mut T,
                                  ldi: c_int, inf: *mut c_int, batch: c_int) -> R {
    let mut ih = internal(h)?;
    // cuBLAS's matinvBatched is for n <= 32
    if !(0..=32).contains(&n) || lda < n.max(1) || ldi < n.max(1) || inf.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (am, im) = (ptrs(a, batch)?, ptrs(ainv, batch)?);
    let sz = std::mem::size_of::<T>() as u64;
    let lu = Tmp::new((n.max(1) * n.max(1)) as u64 * sz).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    let lup = lu.0 as *mut T;
    for i in 0..batch as usize {
        for j in 0..n {
            let col: Vec<T> = read_slice(at(am[i], lda, 0, j) as u64, n as usize).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
            write_slice(at(lup, n, 0, j) as u64, &col).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        }
        let (p, r) = getrf::<T>(&mut *ih, n, n, lup, n.max(1), true)?;
        wr(inf.add(i), r)?;
        if r != 0 {
            continue;
        }
        let mut id = vec![T::from_f64(0.0); n as usize];
        for j in 0..n as usize {
            id[j] = T::from_f64(1.0);
            write_slice(at(im[i], ldi, 0, j as c_int) as u64, &id).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
            id[j] = T::from_f64(0.0);
        }
        getrs::<T>(&mut *ih, OP_N, n, n, lup, n.max(1), Some(&p), im[i], ldi)?;
    }
    Ok(())
}

unsafe fn geqrf_batched<T: Elem>(h: cublasHandle_t, m: c_int, n: c_int, a: *const *mut T, lda: c_int,
                                 tau: *const *mut T, inf: *mut c_int, batch: c_int) -> R {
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
        geqrf::<T>(&mut *ih, m, n, am[i], lda, tm[i])?;
    }
    Ok(())
}

macro_rules! cublas_sd {
    ($($s:ident $d:ident ($($a:ident: $t:ty),*) => $f:ident($($call:expr),*);)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $s($($a: $t),*) -> c_int {
            type E = f32;
            if !crate::cuda::library_sync(stringify!($s)) {
                return 15; // CUBLAS_STATUS_NOT_SUPPORTED
            }
            cublas_status($f::<E>($($call),*))
        }
        #[no_mangle]
        pub unsafe extern "system" fn $d($($a: $t),*) -> c_int {
            type E = f64;
            if !crate::cuda::library_sync(stringify!($d)) {
                return 15;
            }
            cublas_status($f::<E>($($call),*))
        }
    )*};
}

cublas_sd! {
    cublasSgetrfBatched cublasDgetrfBatched (h: cublasHandle_t, n: c_int, a: *const *mut c_void, lda: c_int,
        piv: *mut c_int, inf: *mut c_int, batch: c_int) => getrf_batched(h, n, a as *const *mut E, lda, piv, inf, batch);
    cublasSgetrsBatched cublasDgetrsBatched (h: cublasHandle_t, trans: c_int, n: c_int, nrhs: c_int,
        a: *const *mut c_void, lda: c_int, piv: *const c_int, bm: *const *mut c_void, ldb: c_int, inf: *mut c_int,
        batch: c_int) => getrs_batched(h, trans, n, nrhs, a as *const *mut E, lda, piv, bm as *const *mut E, ldb, inf, batch);
    cublasSgetriBatched cublasDgetriBatched (h: cublasHandle_t, n: c_int, a: *const *mut c_void, lda: c_int,
        piv: *const c_int, c: *const *mut c_void, ldc: c_int, inf: *mut c_int, batch: c_int)
        => getri_batched(h, n, a as *const *mut E, lda, piv, c as *const *mut E, ldc, inf, batch);
    cublasSmatinvBatched cublasDmatinvBatched (h: cublasHandle_t, n: c_int, a: *const *mut c_void, lda: c_int,
        ainv: *const *mut c_void, ldi: c_int, inf: *mut c_int, batch: c_int)
        => matinv_batched(h, n, a as *const *mut E, lda, ainv as *const *mut E, ldi, inf, batch);
    cublasSgeqrfBatched cublasDgeqrfBatched (h: cublasHandle_t, m: c_int, n: c_int, a: *const *mut c_void, lda: c_int,
        tau: *const *mut c_void, inf: *mut c_int, batch: c_int)
        => geqrf_batched(h, m, n, a as *const *mut E, lda, tau as *const *mut E, inf, batch);
}

mod complex;
mod extra;
mod geev;
mod hh;
mod sp;
