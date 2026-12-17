//! The Householder reductions of LAPACK, for real and complex matrices, on the host (in f64 / complex f64):
//!
//! * sytrd / hetrd: Q^H A Q = T, T real symmetric tridiagonal (d, e), Q = H(n-2) ... H(0) (upper) or
//!   H(0) ... H(n-2) (lower) with H(i) = I - tau(i) v v^H, the vectors where LAPACK's ?sytd2 / ?hetd2 leave them;
//! * orgtr / ungtr (Q itself in A) and ormtr / unmtr (C := op(Q) C or C op(Q));
//! * gebrd: Q^H A P = B, B real upper (m >= n) or lower (m < n) bidiagonal (d, e), Q = H(0) H(1) ... and
//!   P = G(0) G(1) ..., as LAPACK's ?gebd2 (G(i)'s vector conjugated in A's row, as LAPACK stores it);
//! * orgbr / ungbr: side LEFT: the first n columns of Q; side RIGHT: the first m rows of P^H.
//!
//! The matrix is read into host memory (shared with the GPU on Apple silicon) once and written back. The unblocked
//! algorithms are LAPACK's, with the same reflectors (ZLARFG's choice of beta's sign) and the same layout of the
//! results; `work` / `lwork` are accepted and not used.

use super::extra::{load, store, Co, Field, Re};
use super::*;
use std::ops::{Add, Mul, Neg, Sub};

/// a scalar: f64, or complex f64 (Cz)
trait Hn: Copy + Add<Output = Self> + Sub<Output = Self> + Mul<Output = Self> + Neg<Output = Self> {
    const ZERO: Self;
    const ONE: Self;
    fn conj(self) -> Self;
    fn re(self) -> f64;
    fn im(self) -> f64;
    fn cx(re: f64, im: f64) -> Self;
    fn recip(self) -> Self;
    fn from(v: &[f64]) -> Self;
    fn put(self, v: &mut [f64]);
    fn is_zero(self) -> bool {
        self.re() == 0.0 && self.im() == 0.0
    }
    fn sc(self, f: f64) -> Self {
        self * Self::cx(f, 0.0)
    }
}

impl Hn for f64 {
    const ZERO: Self = 0.0;
    const ONE: Self = 1.0;
    fn conj(self) -> Self {
        self
    }
    fn re(self) -> f64 {
        self
    }
    fn im(self) -> f64 {
        0.0
    }
    fn cx(re: f64, _im: f64) -> Self {
        re
    }
    fn recip(self) -> Self {
        1.0 / self
    }
    fn from(v: &[f64]) -> Self {
        v[0]
    }
    fn put(self, v: &mut [f64]) {
        v[0] = self;
    }
    fn sc(self, f: f64) -> Self {
        self * f
    }
}

#[derive(Clone, Copy)]
struct Cz(f64, f64);

impl Add for Cz {
    type Output = Cz;
    fn add(self, o: Cz) -> Cz {
        Cz(self.0 + o.0, self.1 + o.1)
    }
}
impl Sub for Cz {
    type Output = Cz;
    fn sub(self, o: Cz) -> Cz {
        Cz(self.0 - o.0, self.1 - o.1)
    }
}
impl Mul for Cz {
    type Output = Cz;
    fn mul(self, o: Cz) -> Cz {
        Cz(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
}
impl Neg for Cz {
    type Output = Cz;
    fn neg(self) -> Cz {
        Cz(-self.0, -self.1)
    }
}

impl Hn for Cz {
    const ZERO: Self = Cz(0.0, 0.0);
    const ONE: Self = Cz(1.0, 0.0);
    fn conj(self) -> Self {
        Cz(self.0, -self.1)
    }
    fn re(self) -> f64 {
        self.0
    }
    fn im(self) -> f64 {
        self.1
    }
    fn cx(re: f64, im: f64) -> Self {
        Cz(re, im)
    }
    fn recip(self) -> Self {
        // Smith's division of 1
        let (a, b) = (self.0, self.1);
        if b.abs() <= a.abs() {
            let r = b / a;
            let d = a + b * r;
            Cz(1.0 / d, -r / d)
        } else {
            let r = a / b;
            let d = a * r + b;
            Cz(r / d, -1.0 / d)
        }
    }
    fn from(v: &[f64]) -> Self {
        Cz(v[0], v[1])
    }
    fn put(self, v: &mut [f64]) {
        v[0] = self.0;
        v[1] = self.1;
    }
    fn sc(self, f: f64) -> Self {
        Cz(self.0 * f, self.1 * f)
    }
}

/// a column-major rows x cols matrix on the host
struct M<N> {
    r: usize,
    v: Vec<N>,
}

impl<N: Hn> M<N> {
    fn eye(r: usize, c: usize) -> Self {
        let mut v = vec![N::ZERO; r * c];
        for i in 0..r.min(c) {
            v[i + i * r] = N::ONE;
        }
        M { r, v }
    }
    fn cols(&self) -> usize {
        if self.r == 0 { 0 } else { self.v.len() / self.r }
    }
    fn at(&self, i: usize, j: usize) -> N {
        self.v[i + j * self.r]
    }
    fn set(&mut self, i: usize, j: usize, x: N) {
        self.v[i + j * self.r] = x;
    }
    /// C := (I - tau v v^H) C, v over rows r0 .. r0 + v.len()
    fn left(&mut self, r0: usize, v: &[N], tau: N) {
        self.left_cols(r0, v, tau, 0)
    }
    /// the same on the columns from c1 only
    fn left_cols(&mut self, r0: usize, v: &[N], tau: N, c1: usize) {
        if tau.is_zero() {
            return;
        }
        let r = self.r;
        for j in c1..self.cols() {
            let col = &mut self.v[j * r + r0..j * r + r0 + v.len()];
            let mut s = N::ZERO;
            for (x, &vi) in col.iter().zip(v) {
                s = s + vi.conj() * *x;
            }
            let s = tau * s;
            for (x, &vi) in col.iter_mut().zip(v) {
                *x = *x - vi * s;
            }
        }
    }
    /// C := C (I - tau v v^H), v over columns c0 .. c0 + v.len()
    fn right(&mut self, c0: usize, v: &[N], tau: N) {
        self.right_rows(c0, v, tau, 0)
    }
    /// the same on the rows from r1 only
    fn right_rows(&mut self, c0: usize, v: &[N], tau: N, r1: usize) {
        if tau.is_zero() || r1 >= self.r {
            return;
        }
        let r = self.r;
        let mut w = vec![N::ZERO; r - r1];
        for (j, &vj) in v.iter().enumerate() {
            let col = &self.v[(c0 + j) * r + r1..(c0 + j + 1) * r];
            for (wi, &x) in w.iter_mut().zip(col) {
                *wi = *wi + x * vj;
            }
        }
        for wi in w.iter_mut() {
            *wi = tau * *wi;
        }
        for (j, &vj) in v.iter().enumerate() {
            let cj = vj.conj();
            let col = &mut self.v[(c0 + j) * r + r1..(c0 + j + 1) * r];
            for (x, &wi) in col.iter_mut().zip(&w) {
                *x = *x - wi * cj;
            }
        }
    }
}

/// ||x||_2 without overflow
fn nrm2<N: Hn>(x: &[N]) -> f64 {
    let s = x.iter().fold(0.0f64, |s, z| s.max(z.re().abs()).max(z.im().abs()));
    if s == 0.0 || !s.is_finite() {
        return s;
    }
    s * x.iter().map(|z| (z.re() / s).powi(2) + (z.im() / s).powi(2)).sum::<f64>().sqrt()
}

/// ZLARFG: H^H (alpha; x) = (beta; 0), H = I - tau (1; x') (1; x')^H, beta real; x is overwritten by x'.
/// Returns (beta, tau); tau = 0 (H = I) when x = 0 and alpha is real
fn larfg<N: Hn>(alpha: N, x: &mut [N]) -> (f64, N) {
    let xn = nrm2(x);
    let (ar, ai) = (alpha.re(), alpha.im());
    if xn == 0.0 && ai == 0.0 {
        return (ar, N::ZERO);
    }
    let s = ar.abs().max(ai.abs()).max(xn);
    let mag = s * ((ar / s).powi(2) + (ai / s).powi(2) + (xn / s).powi(2)).sqrt();
    let beta = if ar >= 0.0 { -mag } else { mag };
    let tau = N::cx((beta - ar) / beta, -ai / beta);
    let f = (alpha - N::cx(beta, 0.0)).recip();
    for z in x.iter_mut() {
        *z = f * *z;
    }
    (beta, tau)
}

/// the reflectors of a product Q = H_0 H_1 ...: (first index, vector, tau)
type Refl<N> = Vec<(usize, Vec<N>, N)>;

/// C := op(Q) C (left) or C op(Q) (right) for Q = the product of `q` in order; `h`: Q^H
fn apply<N: Hn>(c: &mut M<N>, q: &Refl<N>, left: bool, h: bool) {
    let t = |tau: N| if h { tau.conj() } else { tau };
    // left, N: H_0 (H_1 (... C)); left, H: H_k^H ... H_0^H C; right, N: ((C H_0) H_1) ...; right, H: C H_k^H ... H_0^H
    let rev = left != h;
    let mut go = |(i, v, tau): &(usize, Vec<N>, N)| {
        if left {
            c.left(*i, v, t(*tau))
        } else {
            c.right(*i, v, t(*tau))
        }
    };
    if rev {
        q.iter().rev().for_each(&mut go)
    } else {
        q.iter().for_each(&mut go)
    }
}

/// (?sytd2 / ?hetd2) A, n x n of which `lower`'s triangle is read, in place; returns (d, e, tau)
fn tridiag<N: Hn>(a: &mut M<N>, lower: bool) -> (Vec<f64>, Vec<f64>, Vec<N>) {
    let n = a.r;
    // the full Hermitian matrix (real diagonal) from the triangle
    let mut f = M { r: n, v: a.v.clone() };
    for j in 0..n {
        for i in 0..n {
            if i == j {
                f.set(i, i, N::cx(a.at(i, i).re(), 0.0));
            } else if (i > j) != lower {
                f.set(i, j, a.at(j, i).conj());
            }
        }
    }
    let (mut d, mut e, mut tau) = (vec![0.0; n], vec![0.0; n.saturating_sub(1)], vec![N::ZERO; n.saturating_sub(1)]);
    if n == 0 {
        return (d, e, tau);
    }
    for s in 0..n - 1 {
        // lower: the column s below its subdiagonal (rows s + 1 ..); upper: column i + 1 above row i (i = n-2-s)
        let (i, c, r0, p) = if lower { (s, s, s + 1, n - s - 1) } else { (n - 2 - s, n - 1 - s, 0, n - 1 - s) };
        let ai = if lower { r0 } else { i };
        let mut x: Vec<N> = if lower {
            (r0 + 1..n).map(|r| f.at(r, c)).collect()
        } else {
            (0..i).map(|r| f.at(r, c)).collect()
        };
        let (beta, ti) = larfg(f.at(ai, c), &mut x);
        // v over rows r0 .. r0 + p, its 1 at row ai
        let v: Vec<N> = if lower {
            std::iter::once(N::ONE).chain(x.iter().copied()).collect()
        } else {
            x.iter().copied().chain(std::iter::once(N::ONE)).collect()
        };
        if !ti.is_zero() {
            // w = tau A v; w += -1/2 tau (w^H v) v; A -= v w^H + w v^H on the p x p block at (r0, r0)
            let mut w = vec![N::ZERO; p];
            for (cc, &vc) in v.iter().enumerate() {
                for (rr, wr) in w.iter_mut().enumerate() {
                    *wr = *wr + f.at(r0 + rr, r0 + cc) * vc;
                }
            }
            for wr in w.iter_mut() {
                *wr = ti * *wr;
            }
            let mut dot = N::ZERO;
            for (wr, &vr) in w.iter().zip(&v) {
                dot = dot + wr.conj() * vr;
            }
            let al = -(ti * dot).sc(0.5);
            for (wr, &vr) in w.iter_mut().zip(&v) {
                *wr = *wr + al * vr;
            }
            for cc in 0..p {
                let (vc, wc) = (v[cc].conj(), w[cc].conj());
                for rr in 0..p {
                    let x = f.at(r0 + rr, r0 + cc) - v[rr] * wc - w[rr] * vc;
                    f.set(r0 + rr, r0 + cc, x);
                }
                let dg = f.at(r0 + cc, r0 + cc).re();
                f.set(r0 + cc, r0 + cc, N::cx(dg, 0.0));
            }
        }
        // the reflector into the column (where `lower`'s triangle keeps it), beta beside the diagonal
        for (k, &xv) in x.iter().enumerate() {
            let r = if lower { r0 + 1 + k } else { k };
            f.set(r, c, xv);
        }
        f.set(ai, c, N::cx(beta, 0.0));
        e[i] = beta;
        tau[i] = ti;
        if lower {
            d[s] = f.at(s, s).re();
        } else {
            d[c] = f.at(c, c).re();
        }
    }
    let last = if lower { n - 1 } else { 0 };
    d[last] = f.at(last, last).re();
    // the triangle back; the other keeps what A held
    for j in 0..n {
        for i in 0..n {
            if i == j || (i > j) == lower {
                let x = if i == j { N::cx(d[i], 0.0) } else { f.at(i, j) };
                a.set(i, j, x);
            }
        }
    }
    (d, e, tau)
}

/// the reflectors of sytrd's Q (n x n) from A (its `lower` triangle) and tau
fn tr_refl<N: Hn>(a: &M<N>, lower: bool, tau: &[N]) -> Refl<N> {
    let n = a.r;
    let mut q = Refl::new();
    if n < 2 {
        return q;
    }
    if lower {
        // Q = H(0) ... H(n-2), H(i)'s vector over rows i + 1 ..
        for i in 0..n - 1 {
            let v = std::iter::once(N::ONE).chain((i + 2..n).map(|r| a.at(r, i))).collect();
            q.push((i + 1, v, tau[i]));
        }
    } else {
        // Q = H(n-2) ... H(0), H(i)'s vector over rows 0 ..= i
        for i in (0..n - 1).rev() {
            let v = (0..i).map(|r| a.at(r, i + 1)).chain(std::iter::once(N::ONE)).collect();
            q.push((0, v, tau[i]));
        }
    }
    q
}

/// (?gebd2) A, m x n in place; returns (d, e, tauq, taup)
fn bidiag<N: Hn>(a: &mut M<N>) -> (Vec<f64>, Vec<f64>, Vec<N>, Vec<N>) {
    let (m, n) = (a.r, a.cols());
    let k = m.min(n);
    let (mut d, mut e) = (vec![0.0; k], vec![0.0; k.saturating_sub(1)]);
    let (mut tq, mut tp) = (vec![N::ZERO; k], vec![N::ZERO; k]);
    // H(i) on the column i from row r (r = i: upper; i + 1: lower), G(i) on the row i from column c
    let col = |a: &mut M<N>, i: usize, r: usize| -> (f64, N) {
        let mut x: Vec<N> = (r + 1..m).map(|rr| a.at(rr, i)).collect();
        let (beta, t) = larfg(a.at(r, i), &mut x);
        let v: Vec<N> = std::iter::once(N::ONE).chain(x.iter().copied()).collect();
        // H^H from the left on the columns after i
        a.left_cols(r, &v, t.conj(), i + 1);
        for (kk, &xv) in x.iter().enumerate() {
            a.set(r + 1 + kk, i, xv);
        }
        a.set(r, i, N::cx(beta, 0.0));
        (beta, t)
    };
    let row = |a: &mut M<N>, i: usize, c: usize| -> (f64, N) {
        // the conjugated row's reflector; G from the right on the rows after i; the row stored conjugated
        let mut x: Vec<N> = (c + 1..n).map(|cc| a.at(i, cc).conj()).collect();
        let (beta, t) = larfg(a.at(i, c).conj(), &mut x);
        let v: Vec<N> = std::iter::once(N::ONE).chain(x.iter().copied()).collect();
        a.right_rows(c, &v, t, i + 1);
        for (kk, &xv) in x.iter().enumerate() {
            a.set(i, c + 1 + kk, xv.conj());
        }
        a.set(i, c, N::cx(beta, 0.0));
        (beta, t)
    };
    for i in 0..k {
        if m >= n {
            (d[i], tq[i]) = col(a, i, i);
            if i + 1 < n {
                (e[i], tp[i]) = row(a, i, i + 1);
            }
        } else {
            (d[i], tp[i]) = row(a, i, i);
            if i + 1 < m {
                (e[i], tq[i]) = col(a, i, i + 1);
            }
        }
    }
    (d, e, tq, tp)
}

/// orgbr's reflectors: left (Q, m x m, gebrd of an m x k matrix), else P (n x n, gebrd of a k x n matrix); the
/// vectors from A (m x n) and tau
fn br_refl<N: Hn>(a: &M<N>, left: bool, k: usize, tau: &[N]) -> Refl<N> {
    let (m, n) = (a.r, a.cols());
    let mut q = Refl::new();
    if left {
        // m >= k: H(i) over rows i .., below the diagonal; m < k: m - 1 of them, below the subdiagonal
        let (r, sh) = if m >= k { (k, 0) } else { (m.saturating_sub(1), 1) };
        for i in 0..r {
            let v = std::iter::once(N::ONE).chain((i + sh + 1..m).map(|rr| a.at(rr, i))).collect();
            q.push((i + sh, v, tau[i]));
        }
    } else {
        // the conjugated rows: k < n: G(i) over columns i ..; k >= n: n - 1 of them, from column i + 1
        let (r, sh) = if k < n { (k, 0) } else { (n.saturating_sub(1), 1) };
        for i in 0..r {
            let v = std::iter::once(N::ONE).chain((i + sh + 1..n).map(|cc| a.at(i, cc).conj())).collect();
            q.push((i + sh, v, tau[i]));
        }
    }
    q
}

// ------------------------------------------------------------------------------------------------ the entries

/// the routines for real (f64) or complex (Cz) host arithmetic
pub(super) trait Hh: Field {
    unsafe fn sytrd(uplo: c_int, n: c_int, a: u64, lda: c_int, d: u64, e: u64, tau: u64) -> R;
    unsafe fn orgtr(uplo: c_int, n: c_int, a: u64, lda: c_int, tau: u64) -> R;
    unsafe fn ormtr(left: bool, uplo: c_int, h: bool, m: c_int, n: c_int, a: u64, lda: c_int, tau: u64, c: u64,
                    ldc: c_int) -> R;
    unsafe fn gebrd(m: c_int, n: c_int, a: u64, lda: c_int, d: u64, e: u64, tq: u64, tp: u64) -> R;
    unsafe fn orgbr(left: bool, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, tau: u64) -> R;
}

unsafe fn ld<F: Field, N: Hn>(a: u64, lda: c_int, m: c_int, n: c_int) -> R<M<N>> {
    Ok(M { r: m as usize, v: load::<F>(a, lda, m, n)?.chunks(F::K).map(N::from).collect() })
}

unsafe fn st<F: Field, N: Hn>(x: &M<N>, a: u64, lda: c_int) -> R {
    let mut f = vec![0.0; F::K * x.v.len()];
    for (z, o) in x.v.iter().zip(f.chunks_mut(F::K)) {
        z.put(o);
    }
    store::<F>(&f, a, lda, x.r as c_int, x.cols() as c_int)
}

/// a vector of n elements
unsafe fn ldv<F: Field, N: Hn>(p: u64, n: usize) -> R<Vec<N>> {
    Ok(ld::<F, N>(p, n.max(1) as c_int, n as c_int, 1)?.v)
}

unsafe fn stv<F: Field, N: Hn>(v: Vec<N>, p: u64) -> R {
    let n = v.len();
    st::<F, N>(&M { r: n, v }, p, n.max(1) as c_int)
}

/// a real vector (d, e) in F's real precision
unsafe fn stre<F: Field>(v: &[f64], p: u64) -> R {
    if v.is_empty() {
        return Ok(());
    }
    let x: Vec<F::E> = v.iter().map(|&y| F::E::from_f64(y)).collect();
    write_slice(p, &x).ok_or(CUSOLVER_STATUS_INVALID_VALUE)
}

unsafe fn sytrd_n<F: Field, N: Hn>(uplo: c_int, n: c_int, a: u64, lda: c_int, d: u64, e: u64, tau: u64) -> R {
    let mut x = ld::<F, N>(a, lda, n, n)?;
    let (dv, ev, tv) = tridiag(&mut x, uplo == LOWER);
    st::<F, N>(&x, a, lda)?;
    stre::<F>(&dv, d)?;
    stre::<F>(&ev, e)?;
    stv::<F, N>(tv, tau)
}

unsafe fn ormtr_n<F: Field, N: Hn>(left: bool, uplo: c_int, h: bool, m: c_int, n: c_int, a: u64, lda: c_int, tau: u64,
                                   c: u64, ldc: c_int) -> R {
    let nq = if left { m } else { n };
    let q = ld::<F, N>(a, lda, nq, nq)?;
    let t = ldv::<F, N>(tau, (nq as usize).saturating_sub(1))?;
    let mut x = ld::<F, N>(c, ldc, m, n)?;
    apply(&mut x, &tr_refl(&q, uplo == LOWER, &t), left, h);
    st::<F, N>(&x, c, ldc)
}

unsafe fn orgtr_n<F: Field, N: Hn>(uplo: c_int, n: c_int, a: u64, lda: c_int, tau: u64) -> R {
    let q = ld::<F, N>(a, lda, n, n)?;
    let t = ldv::<F, N>(tau, (n as usize).saturating_sub(1))?;
    let mut x = M::eye(n as usize, n as usize);
    apply(&mut x, &tr_refl(&q, uplo == LOWER, &t), true, false);
    st::<F, N>(&x, a, lda)
}

unsafe fn gebrd_n<F: Field, N: Hn>(m: c_int, n: c_int, a: u64, lda: c_int, d: u64, e: u64, tq: u64, tp: u64) -> R {
    let mut x = ld::<F, N>(a, lda, m, n)?;
    let (dv, ev, q, p) = bidiag(&mut x);
    st::<F, N>(&x, a, lda)?;
    stre::<F>(&dv, d)?;
    stre::<F>(&ev, e)?;
    stv::<F, N>(q, tq)?;
    stv::<F, N>(p, tp)
}

unsafe fn orgbr_n<F: Field, N: Hn>(left: bool, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, tau: u64) -> R {
    let x = ld::<F, N>(a, lda, m, n)?;
    let (mu, nu, ku) = (m as usize, n as usize, k as usize);
    let t = ldv::<F, N>(tau, if left { mu.min(ku) } else { nu.min(ku) })?;
    let q = br_refl(&x, left, ku, &t);
    let out = if left {
        // Q's first n columns: Q applied to I (m x n)
        let mut y = M::eye(mu, nu);
        apply(&mut y, &q, true, false);
        y
    } else {
        // P^H's first m rows: (P I (n x m))^H
        let mut y = M::eye(nu, mu);
        apply(&mut y, &q, true, false);
        let mut z = M { r: mu, v: vec![N::ZERO; mu * nu] };
        for i in 0..nu {
            for j in 0..mu {
                z.set(j, i, y.at(i, j).conj());
            }
        }
        z
    };
    st::<F, N>(&out, a, lda)
}

impl<T: Elem> Hh for Re<T> {
    unsafe fn sytrd(uplo: c_int, n: c_int, a: u64, lda: c_int, d: u64, e: u64, tau: u64) -> R {
        sytrd_n::<Self, f64>(uplo, n, a, lda, d, e, tau)
    }
    unsafe fn orgtr(uplo: c_int, n: c_int, a: u64, lda: c_int, tau: u64) -> R {
        orgtr_n::<Self, f64>(uplo, n, a, lda, tau)
    }
    unsafe fn ormtr(left: bool, uplo: c_int, h: bool, m: c_int, n: c_int, a: u64, lda: c_int, tau: u64, c: u64,
                    ldc: c_int) -> R {
        ormtr_n::<Self, f64>(left, uplo, h, m, n, a, lda, tau, c, ldc)
    }
    unsafe fn gebrd(m: c_int, n: c_int, a: u64, lda: c_int, d: u64, e: u64, tq: u64, tp: u64) -> R {
        gebrd_n::<Self, f64>(m, n, a, lda, d, e, tq, tp)
    }
    unsafe fn orgbr(left: bool, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, tau: u64) -> R {
        orgbr_n::<Self, f64>(left, m, n, k, a, lda, tau)
    }
}

impl<T: complex::CElem> Hh for Co<T> {
    unsafe fn sytrd(uplo: c_int, n: c_int, a: u64, lda: c_int, d: u64, e: u64, tau: u64) -> R {
        sytrd_n::<Self, Cz>(uplo, n, a, lda, d, e, tau)
    }
    unsafe fn orgtr(uplo: c_int, n: c_int, a: u64, lda: c_int, tau: u64) -> R {
        orgtr_n::<Self, Cz>(uplo, n, a, lda, tau)
    }
    unsafe fn ormtr(left: bool, uplo: c_int, h: bool, m: c_int, n: c_int, a: u64, lda: c_int, tau: u64, c: u64,
                    ldc: c_int) -> R {
        ormtr_n::<Self, Cz>(left, uplo, h, m, n, a, lda, tau, c, ldc)
    }
    unsafe fn gebrd(m: c_int, n: c_int, a: u64, lda: c_int, d: u64, e: u64, tq: u64, tp: u64) -> R {
        gebrd_n::<Self, Cz>(m, n, a, lda, d, e, tq, tp)
    }
    unsafe fn orgbr(left: bool, m: c_int, n: c_int, k: c_int, a: u64, lda: c_int, tau: u64) -> R {
        orgbr_n::<Self, Cz>(left, m, n, k, a, lda, tau)
    }
}

fn need(ok: bool) -> R {
    if ok { Ok(()) } else { Err(CUSOLVER_STATUS_INVALID_VALUE) }
}

/// the workspace size of every routine here: one element (nothing is used)
unsafe fn lw1(h: cusolverDnHandle_t, lw: *mut c_int) -> R {
    hd(h)?;
    lwork(lw, 1)
}

unsafe fn sytrd_entry<F: Hh>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, d: *mut c_void,
                             e: *mut c_void, tau: *mut c_void, inf: *mut c_int) -> R {
    hd(h)?;
    need(matches!(uplo, LOWER | UPPER) && n >= 0 && lda >= n.max(1))?;
    if n > 0 {
        F::sytrd(uplo, n, a as u64, lda, d as u64, e as u64, tau as u64)?;
    }
    info(inf, 0)
}

unsafe fn orgtr_entry<F: Hh>(h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
                             tau: *const c_void, inf: *mut c_int) -> R {
    hd(h)?;
    need(matches!(uplo, LOWER | UPPER) && n >= 0 && lda >= n.max(1))?;
    if n > 0 {
        F::orgtr(uplo, n, a as u64, lda, tau as u64)?;
    }
    info(inf, 0)
}

/// op: N, or T for real / C for complex (real also takes C)
fn op_h<F: Field>(trans: c_int) -> R<bool> {
    match trans {
        OP_N => Ok(false),
        OP_C => Ok(true),
        OP_T if F::K == 1 => Ok(true),
        _ => Err(CUSOLVER_STATUS_INVALID_VALUE),
    }
}

unsafe fn ormtr_entry<F: Hh>(h: cusolverDnHandle_t, side: c_int, uplo: c_int, trans: c_int, m: c_int, n: c_int,
                             a: *const c_void, lda: c_int, tau: *const c_void, c: *mut c_void, ldc: c_int,
                             inf: *mut c_int) -> R {
    hd(h)?;
    let hh = op_h::<F>(trans)?;
    let nq = if side == LEFT { m } else { n };
    need(matches!(side, LEFT | RIGHT) && matches!(uplo, LOWER | UPPER) && m >= 0 && n >= 0 && lda >= nq.max(1)
        && ldc >= m.max(1))?;
    if m > 0 && n > 0 {
        F::ormtr(side == LEFT, uplo, hh, m, n, a as u64, lda, tau as u64, c as u64, ldc)?;
    }
    info(inf, 0)
}

unsafe fn gebrd_entry<F: Hh>(h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int, d: *mut c_void,
                             e: *mut c_void, tq: *mut c_void, tp: *mut c_void, inf: *mut c_int) -> R {
    hd(h)?;
    need(m >= 0 && n >= 0 && lda >= m.max(1))?;
    if m > 0 && n > 0 {
        F::gebrd(m, n, a as u64, lda, d as u64, e as u64, tq as u64, tp as u64)?;
    }
    info(inf, 0)
}

unsafe fn orgbr_entry<F: Hh>(h: cusolverDnHandle_t, side: c_int, m: c_int, n: c_int, k: c_int, a: *mut c_void,
                             lda: c_int, tau: *const c_void, inf: *mut c_int) -> R {
    hd(h)?;
    let left = side == LEFT;
    // LAPACK's: Q: m >= n >= min(m, k); P^H: n >= m >= min(n, k)
    let ok = if left { m >= n && n >= m.min(k) } else { n >= m && m >= n.min(k) };
    need(matches!(side, LEFT | RIGHT) && m >= 0 && n >= 0 && k >= 0 && ok && lda >= m.max(1))?;
    if m > 0 && n > 0 {
        F::orgbr(left, m, n, k, a as u64, lda, tau as u64)?;
    }
    info(inf, 0)
}

macro_rules! sdcz_hh {
    ($($s:ident $d:ident $c:ident $z:ident ($($a:ident: $t:ty),*) => $f:ident($($call:expr),*);)*) => {
        entry! {$(
            fn $s($($a: $t),*) { $f::<Re<f32>>($($call),*) }
            fn $d($($a: $t),*) { $f::<Re<f64>>($($call),*) }
            fn $c($($a: $t),*) { $f::<Co<f32>>($($call),*) }
            fn $z($($a: $t),*) { $f::<Co<f64>>($($call),*) }
        )*}
    };
}

entry! {
    fn cusolverDnSsytrd_bufferSize(h: cusolverDnHandle_t, _uplo: c_int, _n: c_int, _a: *const c_void, _lda: c_int,
                                   _d: *const c_void, _e: *const c_void, _tau: *const c_void, lw: *mut c_int) {
        lw1(h, lw)
    }
    fn cusolverDnDsytrd_bufferSize(h: cusolverDnHandle_t, _uplo: c_int, _n: c_int, _a: *const c_void, _lda: c_int,
                                   _d: *const c_void, _e: *const c_void, _tau: *const c_void, lw: *mut c_int) {
        lw1(h, lw)
    }
    fn cusolverDnChetrd_bufferSize(h: cusolverDnHandle_t, _uplo: c_int, _n: c_int, _a: *const c_void, _lda: c_int,
                                   _d: *const c_void, _e: *const c_void, _tau: *const c_void, lw: *mut c_int) {
        lw1(h, lw)
    }
    fn cusolverDnZhetrd_bufferSize(h: cusolverDnHandle_t, _uplo: c_int, _n: c_int, _a: *const c_void, _lda: c_int,
                                   _d: *const c_void, _e: *const c_void, _tau: *const c_void, lw: *mut c_int) {
        lw1(h, lw)
    }
    fn cusolverDnSgebrd_bufferSize(h: cusolverDnHandle_t, _m: c_int, _n: c_int, lw: *mut c_int) {
        lw1(h, lw)
    }
    fn cusolverDnDgebrd_bufferSize(h: cusolverDnHandle_t, _m: c_int, _n: c_int, lw: *mut c_int) {
        lw1(h, lw)
    }
    fn cusolverDnCgebrd_bufferSize(h: cusolverDnHandle_t, _m: c_int, _n: c_int, lw: *mut c_int) {
        lw1(h, lw)
    }
    fn cusolverDnZgebrd_bufferSize(h: cusolverDnHandle_t, _m: c_int, _n: c_int, lw: *mut c_int) {
        lw1(h, lw)
    }
}

sdcz_hh! {
    cusolverDnSsytrd cusolverDnDsytrd cusolverDnChetrd cusolverDnZhetrd
        (h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, d: *mut c_void, e: *mut c_void,
         tau: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int)
        => sytrd_entry(h, uplo, n, a, lda, d, e, tau, inf);
    cusolverDnSorgtr_bufferSize cusolverDnDorgtr_bufferSize cusolverDnCungtr_bufferSize cusolverDnZungtr_bufferSize
        (h: cusolverDnHandle_t, _uplo: c_int, _n: c_int, _a: *const c_void, _lda: c_int, _tau: *const c_void,
         lw: *mut c_int) => lw1_f(h, lw);
    cusolverDnSorgtr cusolverDnDorgtr cusolverDnCungtr cusolverDnZungtr
        (h: cusolverDnHandle_t, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int, tau: *const c_void,
         _work: *mut c_void, _lwork: c_int, inf: *mut c_int) => orgtr_entry(h, uplo, n, a, lda, tau, inf);
    cusolverDnSormtr_bufferSize cusolverDnDormtr_bufferSize cusolverDnCunmtr_bufferSize cusolverDnZunmtr_bufferSize
        (h: cusolverDnHandle_t, _side: c_int, _uplo: c_int, _trans: c_int, _m: c_int, _n: c_int, _a: *const c_void,
         _lda: c_int, _tau: *const c_void, _c: *const c_void, _ldc: c_int, lw: *mut c_int) => lw1_f(h, lw);
    cusolverDnSormtr cusolverDnDormtr cusolverDnCunmtr cusolverDnZunmtr
        (h: cusolverDnHandle_t, side: c_int, uplo: c_int, trans: c_int, m: c_int, n: c_int, a: *mut c_void,
         lda: c_int, tau: *mut c_void, c: *mut c_void, ldc: c_int, _work: *mut c_void, _lwork: c_int,
         inf: *mut c_int) => ormtr_entry(h, side, uplo, trans, m, n, a, lda, tau, c, ldc, inf);
    cusolverDnSgebrd cusolverDnDgebrd cusolverDnCgebrd cusolverDnZgebrd
        (h: cusolverDnHandle_t, m: c_int, n: c_int, a: *mut c_void, lda: c_int, d: *mut c_void, e: *mut c_void,
         tq: *mut c_void, tp: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int)
        => gebrd_entry(h, m, n, a, lda, d, e, tq, tp, inf);
    cusolverDnSorgbr_bufferSize cusolverDnDorgbr_bufferSize cusolverDnCungbr_bufferSize cusolverDnZungbr_bufferSize
        (h: cusolverDnHandle_t, _side: c_int, _m: c_int, _n: c_int, _k: c_int, _a: *const c_void, _lda: c_int,
         _tau: *const c_void, lw: *mut c_int) => lw1_f(h, lw);
    cusolverDnSorgbr cusolverDnDorgbr cusolverDnCungbr cusolverDnZungbr
        (h: cusolverDnHandle_t, side: c_int, m: c_int, n: c_int, k: c_int, a: *mut c_void, lda: c_int,
         tau: *const c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int)
        => orgbr_entry(h, side, m, n, k, a, lda, tau, inf);
}

unsafe fn lw1_f<F: Field>(h: cusolverDnHandle_t, lw: *mut c_int) -> R {
    lw1(h, lw)
}
