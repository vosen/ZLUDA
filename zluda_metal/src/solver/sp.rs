//! cuSOLVER's sparse API (cusolverSp) for its high-level routines: the linear solvers csrlsvqr / csrlsvchol (device
//! and Host forms) and csrlsvluHost, the shift-inverse eigensolver csreigvsi (device and Host), and Xcsrissym, for
//! s / d / c / z values. A is CSR (32-bit indices, the legacy descriptor's base; general matrices only), m x m.
//! The batched QR, least squares, eigenvalue count and reorderings are in sp/more.rs, the low-level API in sp/low.rs.
//!
//! These run on the host, in f64 / complex f64 arithmetic whatever the data type (single precision results are
//! rounded once): the CSR matrix is read (from device memory the CPU shares, or host memory for the Host forms)
//! and factored. Above 32 rows the linear solvers use sparse factorizations (sp/direct.rs: a nested-dissection
//! ordering, then up-looking Cholesky, left-looking LU with partial pivoting or Givens QR), so their cost follows
//! the fill; when one meets a pivot at or below tol, the dense routine below repeats the solve to report it.
//! csreigvsi above 32 rows iterates on the same sparse LU of A - mu0 I. The dense routines (smaller matrices and
//! the singular case) read the matrix into a column-major
//! workspace: Householder QR, Cholesky of the lower triangle or LU with partial pivoting, the workspace m^2 elements
//! of at most 1 GiB (above that a singular matrix's index is the sparse factorization's step, in its permuted
//! order). `reorder` is accepted and has no effect (the sparse path always orders). `singularity` is -1 when every
//! pivot (|R(j,j)|, L(j,j) or |U(j,j)|) exceeds tol, otherwise the first j where it does not, x then left as it was.

use super::*;
use crate::agx;

pub struct SpHandle {
    stream: *mut c_void,
}
pub type cusolverSpHandle_t = *mut SpHandle;
type Descr = *const c_void;

const MATRIX_TYPE_GENERAL: c_int = 0;

/// A host scalar: f64 or complex f64
trait Sc:
    Copy + Send + Sync + std::ops::Add<Output = Self> + std::ops::Sub<Output = Self> + std::ops::Mul<Output = Self>
{
    const ZERO: Self;
    const ONE: Self;
    fn re(v: f64) -> Self;
    fn conj(self) -> Self;
    /// modulus
    fn abs(self) -> f64;
    fn real(self) -> f64;
    fn scale(self, s: f64) -> Self;
    fn div(self, o: Self) -> Self;
}

impl Sc for f64 {
    const ZERO: Self = 0.0;
    const ONE: Self = 1.0;
    fn re(v: f64) -> Self {
        v
    }
    fn conj(self) -> Self {
        self
    }
    fn abs(self) -> f64 {
        f64::abs(self)
    }
    fn real(self) -> f64 {
        self
    }
    fn scale(self, s: f64) -> Self {
        self * s
    }
    fn div(self, o: Self) -> Self {
        self / o
    }
}

#[derive(Clone, Copy)]
struct Z(f64, f64);

impl std::ops::Add for Z {
    type Output = Z;
    fn add(self, o: Z) -> Z {
        Z(self.0 + o.0, self.1 + o.1)
    }
}
impl std::ops::Sub for Z {
    type Output = Z;
    fn sub(self, o: Z) -> Z {
        Z(self.0 - o.0, self.1 - o.1)
    }
}
impl std::ops::Mul for Z {
    type Output = Z;
    fn mul(self, o: Z) -> Z {
        Z(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
}

impl Sc for Z {
    const ZERO: Self = Z(0.0, 0.0);
    const ONE: Self = Z(1.0, 0.0);
    fn re(v: f64) -> Self {
        Z(v, 0.0)
    }
    fn conj(self) -> Self {
        Z(self.0, -self.1)
    }
    fn abs(self) -> f64 {
        self.0.hypot(self.1)
    }
    fn real(self) -> f64 {
        self.0
    }
    fn scale(self, s: f64) -> Self {
        Z(self.0 * s, self.1 * s)
    }
    fn div(self, o: Self) -> Self {
        // Smith's division
        if o.1.abs() <= o.0.abs() {
            let r = o.1 / o.0;
            let d = o.0 + o.1 * r;
            Z((self.0 + self.1 * r) / d, (self.1 - self.0 * r) / d)
        } else {
            let r = o.0 / o.1;
            let d = o.0 * r + o.1;
            Z((self.0 * r + self.1) / d, (self.1 * r - self.0) / d)
        }
    }
}

/// A stored element type (f32, f64, complex f32, complex f64) and its host arithmetic
trait El: Copy {
    type N: Sc;
    fn get(self) -> Self::N;
    fn make(v: Self::N) -> Self;
}

/// cuComplex / cuDoubleComplex, also passed by value (mu0)
#[repr(C)]
#[derive(Clone, Copy)]
pub struct C32 {
    re: f32,
    im: f32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct C64 {
    re: f64,
    im: f64,
}

impl El for f32 {
    type N = f64;
    fn get(self) -> f64 {
        self as f64
    }
    fn make(v: f64) -> f32 {
        v as f32
    }
}
impl El for f64 {
    type N = f64;
    fn get(self) -> f64 {
        self
    }
    fn make(v: f64) -> f64 {
        v
    }
}
impl El for C32 {
    type N = Z;
    fn get(self) -> Z {
        Z(self.re as f64, self.im as f64)
    }
    fn make(v: Z) -> C32 {
        C32 { re: v.0 as f32, im: v.1 as f32 }
    }
}
impl El for C64 {
    type N = Z;
    fn get(self) -> Z {
        Z(self.re, self.im)
    }
    fn make(v: Z) -> C64 {
        C64 { re: v.0, im: v.1 }
    }
}

/// The host address of `count` elements of T at `p`: device memory through the shared mapping, or (host) as is
unsafe fn at<T>(p: *const T, count: usize, host: bool) -> R<*mut T> {
    if count == 0 {
        return Ok(p as *mut T);
    }
    if p.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if host {
        return Ok(p as *mut T);
    }
    let (hp, n) = agx::host_pointer(p as u64).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    if (n as usize) < count * std::mem::size_of::<T>() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    Ok(hp as *mut T)
}

/// The base of a general matrix's descriptor
unsafe fn base_of(descr: Descr) -> R<i64> {
    let (ty, base) = crate::sparse::legacy_descr(descr as *const _).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    if ty != MATRIX_TYPE_GENERAL {
        return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
    }
    if base != 0 && base != 1 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    Ok(base as i64)
}

/// m x m CSR: (row offsets, column indices) from 0, validated
unsafe fn structure(m: c_int, nnz: c_int, descr: Descr, rowptr: *const c_int, colind: *const c_int, host: bool)
    -> R<(Vec<usize>, Vec<usize>)> {
    structure_mn(m, m, nnz, descr, rowptr, colind, host)
}

/// m x n CSR: (row offsets, column indices) from 0, validated
unsafe fn structure_mn(m: c_int, n: c_int, nnz: c_int, descr: Descr, rowptr: *const c_int, colind: *const c_int,
                       host: bool) -> R<(Vec<usize>, Vec<usize>)> {
    if m < 0 || n < 0 || nnz < 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let base = base_of(descr)?;
    let (m, n, nnz) = (m as usize, n as usize, nnz as usize);
    let rp = std::slice::from_raw_parts(at(rowptr, m + 1, host)?, m + 1);
    let ci = std::slice::from_raw_parts(at(colind, nnz, host)?, nnz);
    let rp: Vec<i64> = rp.iter().map(|&x| x as i64 - base).collect();
    if rp[0] != 0 || rp[m] != nnz as i64 || rp.windows(2).any(|w| w[1] < w[0]) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let ci: Vec<i64> = ci.iter().map(|&x| x as i64 - base).collect();
    if ci.iter().any(|&c| c < 0 || c >= n as i64) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    Ok((rp.into_iter().map(|x| x as usize).collect(), ci.into_iter().map(|x| x as usize).collect()))
}

/// The dense column-major m x m copy of the CSR matrix (duplicate entries summed)
unsafe fn dense<T: El>(m: c_int, nnz: c_int, descr: Descr, vals: *const T, rowptr: *const c_int, colind: *const c_int,
                       host: bool) -> R<Vec<T::N>> {
    let (rp, ci) = structure(m, nnz, descr, rowptr, colind, host)?;
    let m = m as usize;
    if (m as u64) * (m as u64) * std::mem::size_of::<T::N>() as u64 > 1 << 30 {
        return Err(CUSOLVER_STATUS_ALLOC_FAILED);
    }
    let v = std::slice::from_raw_parts(at(vals, nnz as usize, host)?, nnz as usize);
    let mut a = vec![T::N::ZERO; m * m];
    for i in 0..m {
        for k in rp[i]..rp[i + 1] {
            let p = i + ci[k] * m;
            a[p] = a[p] + v[k].get();
        }
    }
    Ok(a)
}

unsafe fn read_vec<T: El>(p: *const T, m: usize, host: bool) -> R<Vec<T::N>> {
    Ok(std::slice::from_raw_parts(at(p, m, host)?, m).iter().map(|x| x.get()).collect())
}

unsafe fn write_vec<T: El>(p: *mut T, v: &[T::N], host: bool) -> R {
    let o = std::slice::from_raw_parts_mut(at(p as *const T, v.len(), host)?, v.len());
    for (d, s) in o.iter_mut().zip(v) {
        *d = T::make(*s);
    }
    Ok(())
}

/// Householder QR of A (m x m, in place) applied to b; Err(j): |R(j, j)| <= tol first at j. Then x = R^-1 Q^H b
fn qr_solve<N: Sc>(m: usize, a: &mut [N], b: &mut [N], tol: f64) -> Result<(), usize> {
    for j in 0..m {
        // the reflector H = I - tau v v^H with v(j) = 1 taking column j below the diagonal to (beta, 0, ...)
        let col = |i: usize| i + j * m;
        let norm = (j..m).map(|i| a[col(i)].abs().powi(2)).sum::<f64>().sqrt();
        let alpha = a[col(j)];
        if norm == 0.0 {
            return Err(j);
        }
        // beta = -sign(alpha) norm (alpha's phase for complex), so no cancellation in alpha - beta
        let ph = if alpha.abs() == 0.0 { N::ONE } else { alpha.div(N::re(alpha.abs())) };
        let beta = ph.scale(-norm);
        let v0 = alpha - beta;
        for i in j + 1..m {
            a[col(i)] = a[col(i)].div(v0);
        }
        // tau = (beta - alpha) / beta (LAPACK's form, conjugated for the H^H application below)
        let tau = (beta - alpha).div(beta);
        a[col(j)] = beta;
        let v = |a: &[N], i: usize| if i == j { N::ONE } else { a[col(i)] };
        // the other columns and b: y := y - conj(tau) v (v^H y)
        for k in j + 1..m {
            let mut s = N::ZERO;
            for i in j..m {
                s = s + v(a, i).conj() * a[i + k * m];
            }
            let f = tau.conj() * s;
            for i in j..m {
                a[i + k * m] = a[i + k * m] - v(a, i) * f;
            }
        }
        let mut s = N::ZERO;
        for i in j..m {
            s = s + v(a, i).conj() * b[i];
        }
        let f = tau.conj() * s;
        for i in j..m {
            b[i] = b[i] - v(a, i) * f;
        }
    }
    if let Some(j) = (0..m).find(|&j| a[j + j * m].abs() <= tol) {
        return Err(j);
    }
    for j in (0..m).rev() {
        b[j] = b[j].div(a[j + j * m]);
        for i in 0..j {
            b[i] = b[i] - a[i + j * m] * b[j];
        }
    }
    Ok(())
}

/// Cholesky A = L L^H from A's lower triangle (in place); Err(j): L(j, j) <= tol (or A not positive definite there)
fn chol<N: Sc>(m: usize, a: &mut [N], tol: f64) -> Result<(), usize> {
    for j in 0..m {
        let mut d = a[j + j * m].real();
        for k in 0..j {
            d -= a[j + k * m].abs().powi(2);
        }
        if d.is_nan() || d <= 0.0 || d.sqrt() <= tol {
            return Err(j);
        }
        let l = d.sqrt();
        a[j + j * m] = N::re(l);
        for i in j + 1..m {
            let mut s = a[i + j * m];
            for k in 0..j {
                s = s - a[i + k * m] * a[j + k * m].conj();
            }
            a[i + j * m] = s.scale(1.0 / l);
        }
    }
    Ok(())
}

/// x = (L L^H)^-1 b from chol's factor
fn chol_solve<N: Sc>(m: usize, a: &[N], b: &mut [N]) {
    for j in 0..m {
        b[j] = b[j].div(a[j + j * m]);
        for i in j + 1..m {
            b[i] = b[i] - a[i + j * m] * b[j];
        }
    }
    for j in (0..m).rev() {
        let mut s = b[j];
        for i in j + 1..m {
            s = s - a[i + j * m].conj() * b[i];
        }
        b[j] = s.div(a[j + j * m]);
    }
}

/// LU with partial pivoting (in place, row swaps in piv); Err(j): the pivot's modulus <= tol first at j (with
/// `fix`, such a pivot is replaced by `fix` instead)
fn lu<N: Sc>(m: usize, a: &mut [N], piv: &mut [usize], tol: f64, fix: Option<f64>) -> Result<(), usize> {
    for j in 0..m {
        let p = (j..m).max_by(|&x, &y| a[x + j * m].abs().total_cmp(&a[y + j * m].abs())).unwrap();
        piv[j] = p;
        if a[p + j * m].abs() <= tol {
            match fix {
                Some(f) => a[p + j * m] = N::re(f),
                None => return Err(j),
            }
        }
        if p != j {
            for k in 0..m {
                a.swap(j + k * m, p + k * m);
            }
        }
        let d = a[j + j * m];
        for i in j + 1..m {
            a[i + j * m] = a[i + j * m].div(d);
        }
        for k in j + 1..m {
            let f = a[j + k * m];
            if f.abs() == 0.0 {
                continue;
            }
            for i in j + 1..m {
                a[i + k * m] = a[i + k * m] - a[i + j * m] * f;
            }
        }
    }
    Ok(())
}

fn lu_solve<N: Sc>(m: usize, a: &[N], piv: &[usize], b: &mut [N]) {
    for j in 0..m {
        b.swap(j, piv[j]);
    }
    for j in 0..m {
        for i in j + 1..m {
            b[i] = b[i] - a[i + j * m] * b[j];
        }
    }
    for j in (0..m).rev() {
        b[j] = b[j].div(a[j + j * m]);
        for i in 0..j {
            b[i] = b[i] - a[i + j * m] * b[j];
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Method {
    Qr,
    Chol,
    Lu,
}

/// csrlsv{qr,chol,lu}: x = A^-1 b, or the singularity's index
#[allow(clippy::too_many_arguments)]
unsafe fn lsv<T: El>(h: cusolverSpHandle_t, method: Method, m: c_int, nnz: c_int, descr: Descr, vals: *const T,
                     rowptr: *const c_int, colind: *const c_int, b: *const T, tol: f64, reorder: c_int, x: *mut T,
                     sing: *mut c_int, host: bool) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    if sing.is_null() || !(0..=3).contains(&reorder) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mu = m.max(0) as usize;
    if mu > direct::SPARSE_MIN {
        let (rp, ci) = structure(m, nnz, descr, rowptr, colind, host)?;
        let v = read_vec(vals, nnz as usize, host)?;
        let a = direct::Csr { n: mu, rp, ci, v };
        let rhs = read_vec(b, mu, host)?;
        let r = match method {
            Method::Qr => direct::qr_solve(&a, &rhs, tol),
            Method::Chol => direct::chol_solve(&a, &rhs, tol),
            Method::Lu => direct::lu_solve(&a, &rhs, tol),
        };
        match r {
            Ok(x_) => {
                write_vec(x, &x_, host)?;
                *sing = -1;
                return Ok(());
            }
            // the dense routine reports the singularity in A's own order, where its workspace fits
            Err(step) if (mu as u64).pow(2) * std::mem::size_of::<T::N>() as u64 > 1 << 30 => {
                *sing = step as c_int;
                return Ok(());
            }
            Err(_) => {}
        }
    }
    let mut a = dense::<T>(m, nnz, descr, vals, rowptr, colind, host)?;
    let mut v = read_vec(b, mu, host)?;
    let r = match method {
        Method::Qr => qr_solve(mu, &mut a, &mut v, tol),
        Method::Chol => chol(mu, &mut a, tol).map(|_| chol_solve(mu, &a, &mut v)),
        Method::Lu => {
            let mut piv = vec![0; mu];
            lu(mu, &mut a, &mut piv, tol, None).map(|_| lu_solve(mu, &a, &piv, &mut v))
        }
    };
    match r {
        Ok(()) => {
            write_vec(x, &v, host)?;
            *sing = -1;
        }
        Err(j) => *sing = j as c_int,
    }
    Ok(())
}

fn norm<N: Sc>(v: &[N]) -> f64 {
    v.iter().map(|x| x.abs().powi(2)).sum::<f64>().sqrt()
}

/// csreigvsi: the eigenpair nearest mu0 by inverse iteration with the fixed shift mu0 from x0: x := (A - mu0 I)^-1 x,
/// normalized, mu its Rayleigh quotient x^H A x, until |mu - mu_prev| <= eps |mu| or maxite steps
#[allow(clippy::too_many_arguments)]
unsafe fn eigvsi<T: El>(h: cusolverSpHandle_t, m: c_int, nnz: c_int, descr: Descr, vals: *const T, rowptr: *const c_int,
                        colind: *const c_int, mu0: T, x0: *const T, maxite: c_int, eps: f64, mu: *mut T, x: *mut T,
                        host: bool) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    if maxite < 0 || eps < 0.0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mu_ = m.max(0) as usize;
    if mu_ > direct::SPARSE_MIN {
        return eigvsi_sparse::<T>(m, nnz, descr, vals, rowptr, colind, mu0, x0, maxite, eps, mu, x, host);
    }
    let a = dense::<T>(m, nnz, descr, vals, rowptr, colind, host)?;
    let s = mu0.get();
    let mut b = a.clone();
    for j in 0..mu_ {
        b[j + j * mu_] = b[j + j * mu_] - s;
    }
    // (a pivot that is exactly 0, mu0 an eigenvalue: replaced by a tiny one, the iteration then converging at once)
    let tiny = f64::EPSILON * norm(&a).max(f64::MIN_POSITIVE);
    let mut piv = vec![0; mu_];
    let _ = lu(mu_, &mut b, &mut piv, 0.0, Some(tiny));
    let mut v = read_vec(x0, mu_, host)?;
    let n0 = norm(&v);
    if n0 == 0.0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    v.iter_mut().for_each(|e| *e = e.scale(1.0 / n0));
    let rayleigh = |v: &[T::N]| {
        let mut r = T::N::ZERO;
        for j in 0..mu_ {
            let mut av = T::N::ZERO;
            for i in 0..mu_ {
                av = av + a[j + i * mu_] * v[i];
            }
            r = r + v[j].conj() * av;
        }
        r
    };
    let mut lam = s;
    for _ in 0..maxite.max(1) {
        lu_solve(mu_, &b, &piv, &mut v);
        let nv = norm(&v);
        v.iter_mut().for_each(|e| *e = e.scale(1.0 / nv));
        let prev = lam;
        lam = rayleigh(&v);
        if (lam - prev).abs() <= eps * lam.abs() {
            break;
        }
    }
    write_vec(x, &v, host)?;
    write_vec(mu, &[lam], host)
}

/// csreigvsi above SPARSE_MIN rows: the same iteration on a sparse LU of A - mu0 I (direct.rs)
#[allow(clippy::too_many_arguments)]
unsafe fn eigvsi_sparse<T: El>(m: c_int, nnz: c_int, descr: Descr, vals: *const T, rowptr: *const c_int,
                               colind: *const c_int, mu0: T, x0: *const T, maxite: c_int, eps: f64, mu: *mut T,
                               x: *mut T, host: bool) -> R {
    let (rp, ci) = structure(m, nnz, descr, rowptr, colind, host)?;
    let v = read_vec(vals, nnz as usize, host)?;
    let n = m as usize;
    let s = mu0.get();
    // A - mu0 I: one more entry a row (duplicates are summed)
    let (mut rp2, mut ci2, mut v2) = (vec![0usize], Vec::with_capacity(ci.len() + n), Vec::with_capacity(ci.len() + n));
    for i in 0..n {
        ci2.extend_from_slice(&ci[rp[i]..rp[i + 1]]);
        v2.extend_from_slice(&v[rp[i]..rp[i + 1]]);
        ci2.push(i);
        v2.push(T::N::ZERO - s);
        rp2.push(ci2.len());
    }
    let tiny = f64::EPSILON * norm(&v).max(f64::MIN_POSITIVE);
    let shifted = direct::Csr { n, rp: rp2, ci: ci2, v: v2 };
    let f = direct::lu_factor(&shifted, 0.0, Some(tiny), true, 1.0).map_err(|_| CUSOLVER_STATUS_INTERNAL_ERROR)?;
    drop(shifted);
    let mut w = read_vec(x0, n, host)?;
    let n0 = norm(&w);
    if n0 == 0.0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    w.iter_mut().for_each(|e| *e = e.scale(1.0 / n0));
    let rayleigh = |w: &[T::N]| {
        let mut r = T::N::ZERO;
        for i in 0..n {
            let mut av = T::N::ZERO;
            for k in rp[i]..rp[i + 1] {
                av = av + v[k] * w[ci[k]];
            }
            r = r + w[i].conj() * av;
        }
        r
    };
    let mut lam = s;
    for _ in 0..maxite.max(1) {
        w = f.solve(&w);
        let nv = norm(&w);
        w.iter_mut().for_each(|e| *e = e.scale(1.0 / nv));
        let prev = lam;
        lam = rayleigh(&w);
        if (lam - prev).abs() <= eps * lam.abs() {
            break;
        }
    }
    write_vec(x, &w, host)?;
    write_vec(mu, &[lam], host)
}

/// Xcsrissym: 1 if the sparsity pattern (rows i: [rowptr[i], endptr[i])) is symmetric
unsafe fn issym(h: cusolverSpHandle_t, m: c_int, nnz: c_int, descr: Descr, rowptr: *const c_int, endptr: *const c_int,
                colind: *const c_int, out: *mut c_int) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    if m < 0 || nnz < 0 || out.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let base = base_of(descr)?;
    let mu = m as usize;
    let rp = std::slice::from_raw_parts(at(rowptr, mu, true)?, mu);
    let ep = std::slice::from_raw_parts(at(endptr, mu, true)?, mu);
    let ci = std::slice::from_raw_parts(at(colind, nnz as usize, true)?, nnz as usize);
    let mut set = std::collections::HashSet::new();
    for i in 0..mu {
        let (s, e) = (rp[i] as i64 - base, ep[i] as i64 - base);
        if s < 0 || e < s || e > nnz as i64 {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        for k in s..e {
            let j = ci[k as usize] as i64 - base;
            if j < 0 || j >= m as i64 {
                return Err(CUSOLVER_STATUS_INVALID_VALUE);
            }
            set.insert((i as i64, j));
        }
    }
    *out = set.iter().all(|&(i, j)| set.contains(&(j, i))) as c_int;
    Ok(())
}

macro_rules! lsv_entries {
    ($($t:ty, $r:ty: $qr:ident $qrh:ident $ch:ident $chh:ident $luh:ident $ev:ident $evh:ident;)*) => {$(
        entry! {
            fn $qr(h: cusolverSpHandle_t, m: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int, ci: *const c_int,
                   b: *const $t, tol: $r, reorder: c_int, x: *mut $t, sing: *mut c_int) {
                lsv(h, Method::Qr, m, nnz, d, v, rp, ci, b, tol as f64, reorder, x, sing, false)
            }
            fn $qrh(h: cusolverSpHandle_t, m: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int, ci: *const c_int,
                    b: *const $t, tol: $r, reorder: c_int, x: *mut $t, sing: *mut c_int) {
                lsv(h, Method::Qr, m, nnz, d, v, rp, ci, b, tol as f64, reorder, x, sing, true)
            }
            fn $ch(h: cusolverSpHandle_t, m: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int, ci: *const c_int,
                   b: *const $t, tol: $r, reorder: c_int, x: *mut $t, sing: *mut c_int) {
                lsv(h, Method::Chol, m, nnz, d, v, rp, ci, b, tol as f64, reorder, x, sing, false)
            }
            fn $chh(h: cusolverSpHandle_t, m: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int, ci: *const c_int,
                    b: *const $t, tol: $r, reorder: c_int, x: *mut $t, sing: *mut c_int) {
                lsv(h, Method::Chol, m, nnz, d, v, rp, ci, b, tol as f64, reorder, x, sing, true)
            }
            fn $luh(h: cusolverSpHandle_t, m: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int, ci: *const c_int,
                    b: *const $t, tol: $r, reorder: c_int, x: *mut $t, sing: *mut c_int) {
                lsv(h, Method::Lu, m, nnz, d, v, rp, ci, b, tol as f64, reorder, x, sing, true)
            }
            fn $ev(h: cusolverSpHandle_t, m: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int, ci: *const c_int,
                   mu0: $t, x0: *const $t, maxite: c_int, eps: $r, mu: *mut $t, x: *mut $t) {
                eigvsi(h, m, nnz, d, v, rp, ci, mu0, x0, maxite, eps as f64, mu, x, false)
            }
            fn $evh(h: cusolverSpHandle_t, m: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int, ci: *const c_int,
                    mu0: $t, x0: *const $t, maxite: c_int, eps: $r, mu: *mut $t, x: *mut $t) {
                eigvsi(h, m, nnz, d, v, rp, ci, mu0, x0, maxite, eps as f64, mu, x, true)
            }
        }
    )*};
}

lsv_entries! {
    f32, f32: cusolverSpScsrlsvqr cusolverSpScsrlsvqrHost cusolverSpScsrlsvchol cusolverSpScsrlsvcholHost
        cusolverSpScsrlsvluHost cusolverSpScsreigvsi cusolverSpScsreigvsiHost;
    f64, f64: cusolverSpDcsrlsvqr cusolverSpDcsrlsvqrHost cusolverSpDcsrlsvchol cusolverSpDcsrlsvcholHost
        cusolverSpDcsrlsvluHost cusolverSpDcsreigvsi cusolverSpDcsreigvsiHost;
    C32, f32: cusolverSpCcsrlsvqr cusolverSpCcsrlsvqrHost cusolverSpCcsrlsvchol cusolverSpCcsrlsvcholHost
        cusolverSpCcsrlsvluHost cusolverSpCcsreigvsi cusolverSpCcsreigvsiHost;
    C64, f64: cusolverSpZcsrlsvqr cusolverSpZcsrlsvqrHost cusolverSpZcsrlsvchol cusolverSpZcsrlsvcholHost
        cusolverSpZcsrlsvluHost cusolverSpZcsreigvsi cusolverSpZcsreigvsiHost;
}

entry! {
    fn cusolverSpCreate(h: *mut cusolverSpHandle_t) {
        if h.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        *h = Box::into_raw(Box::new(SpHandle { stream: std::ptr::null_mut() }));
        Ok(())
    }
    fn cusolverSpDestroy(h: cusolverSpHandle_t) {
        if h.is_null() {
            return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
        }
        drop(Box::from_raw(h));
        Ok(())
    }
    fn cusolverSpSetStream(h: cusolverSpHandle_t, s: *mut c_void) {
        h.as_mut().ok_or(CUSOLVER_STATUS_NOT_INITIALIZED)?.stream = s;
        Ok(())
    }
    fn cusolverSpGetStream(h: cusolverSpHandle_t, s: *mut *mut c_void) {
        let h = h.as_ref().ok_or(CUSOLVER_STATUS_NOT_INITIALIZED)?;
        if s.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        *s = h.stream;
        Ok(())
    }
    fn cusolverSpXcsrissymHost(h: cusolverSpHandle_t, m: c_int, nnz: c_int, d: Descr, rp: *const c_int, ep: *const c_int,
                               ci: *const c_int, out: *mut c_int) {
        issym(h, m, nnz, d, rp, ep, ci, out)
    }
}

mod more;
mod low;
mod direct;
