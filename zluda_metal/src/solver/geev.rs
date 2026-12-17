//! cusolverDnXgeev: the eigenvalues and right / left eigenvectors of a general (nonsymmetric) n x n matrix, on the
//! host in f64 / complex f64. Written from the published algorithms (EISPACK's orthes / hqr2 and the QR algorithm),
//! as LAPACK's ?geev returns them:
//!
//! * real A: balanced (diagonal scaling by powers of 2), reduced to Hessenberg form by Householder reflections, then
//!   the Francis double-shift QR algorithm to the real Schur form; the eigenvectors by back substitution in the
//!   quasi-triangular factor. W (complex) holds conjugate pairs together, the one of positive imaginary part
//!   first; V in LAPACK's real format: a real eigenvalue's vector in its column, a pair's u + i v in columns j
//!   (u) and j + 1 (v), the second eigenvalue's vector being the conjugate;
//! * complex A: Hessenberg form, then the single-shift QR algorithm (Wilkinson shifts, Givens rotations) to the
//!   Schur form, the eigenvectors by back substitution in the triangle.
//!
//! Each eigenvector has Euclidean norm 1 and its component of largest magnitude real, as LAPACK's. The left
//! eigenvectors (u^H A = lambda u^H) from the same Schur form (the real one made complex triangular), by forward
//! substitution in T^H. A is not changed; info is i > 0 if the QR algorithm did not converge (W's elements i .. n - 1 are the ones found).

use super::extra::{load, store, Co, Field, Re};
use super::*;

const EPS: f64 = f64::EPSILON;

#[derive(Clone, Copy, Debug, PartialEq)]
struct C(f64, f64);

impl C {
    fn add(self, o: C) -> C {
        C(self.0 + o.0, self.1 + o.1)
    }
    fn sub(self, o: C) -> C {
        C(self.0 - o.0, self.1 - o.1)
    }
    fn mul(self, o: C) -> C {
        C(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
    fn conj(self) -> C {
        C(self.0, -self.1)
    }
    fn sc(self, f: f64) -> C {
        C(self.0 * f, self.1 * f)
    }
    fn abs1(self) -> f64 {
        self.0.abs() + self.1.abs()
    }
    fn abs(self) -> f64 {
        self.0.hypot(self.1)
    }
    fn div(self, o: C) -> C {
        let (xr, xi) = cdiv(self.0, self.1, o.0, o.1);
        C(xr, xi)
    }
    fn sqrt(self) -> C {
        let r = self.abs();
        if r == 0.0 {
            return C(0.0, 0.0);
        }
        let t = ((r + self.0.abs()) / 2.0).sqrt();
        if self.0 >= 0.0 {
            C(t, self.1 / (2.0 * t))
        } else {
            C(self.1.abs() / (2.0 * t), if self.1 >= 0.0 { t } else { -t })
        }
    }
}

/// (xr + i xi) / (yr + i yi), Smith's
fn cdiv(xr: f64, xi: f64, yr: f64, yi: f64) -> (f64, f64) {
    if yr.abs() > yi.abs() {
        let r = yi / yr;
        let d = yr + r * yi;
        ((xr + r * xi) / d, (xi - r * xr) / d)
    } else {
        let r = yr / yi;
        let d = yi + r * yr;
        ((r * xr + xi) / d, (r * xi - xr) / d)
    }
}

/// a row-major n x n matrix
struct Sq<T> {
    n: usize,
    v: Vec<T>,
}

impl<T: Copy> Sq<T> {
    fn g(&self, i: usize, j: usize) -> T {
        self.v[i * self.n + j]
    }
    fn s(&mut self, i: usize, j: usize, x: T) {
        self.v[i * self.n + j] = x;
    }
}

/// Diagonal scaling by powers of 2 (EISPACK's balanc without the permutations): A := D^-1 A D, returns D
fn balance<T: Copy>(a: &mut Sq<T>, abs1: impl Fn(T) -> f64, scale: impl Fn(T, f64) -> T) -> Vec<f64> {
    let n = a.n;
    let mut d = vec![1.0; n];
    let (b, b2) = (2.0f64, 4.0f64);
    for _ in 0..100 {
        let mut noconv = false;
        for i in 0..n {
            let (mut c, mut r) = (0.0, 0.0);
            for j in 0..n {
                if j != i {
                    c += abs1(a.g(j, i));
                    r += abs1(a.g(i, j));
                }
            }
            if c == 0.0 || r == 0.0 {
                continue;
            }
            let s = c + r;
            let mut f = 1.0;
            let mut g = r / b;
            while c < g {
                f *= b;
                c *= b2;
            }
            g = r * b;
            while c >= g {
                f /= b;
                c /= b2;
            }
            if (c + r) / f < 0.95 * s {
                d[i] *= f;
                noconv = true;
                for j in 0..n {
                    let x = a.g(i, j);
                    a.s(i, j, scale(x, 1.0 / f));
                    let y = a.g(j, i);
                    a.s(j, i, scale(y, f));
                }
            }
        }
        if !noconv {
            break;
        }
    }
    d
}

// --------------------------------------------------------------------------------------------------- real

/// Householder reduction to Hessenberg form, H := Q^T H Q, returns Q (EISPACK's orthes / ortran)
fn hessenberg_real(h: &mut Sq<f64>) -> Sq<f64> {
    let n = h.n;
    let mut ort = vec![0.0; n];
    let mut keep = vec![(0.0, 0.0); n];
    for m in 1..n.saturating_sub(1) {
        let scale: f64 = (m..n).map(|i| h.g(i, m - 1).abs()).sum();
        if scale == 0.0 {
            continue;
        }
        let mut hh = 0.0;
        for i in (m..n).rev() {
            ort[i] = h.g(i, m - 1) / scale;
            hh += ort[i] * ort[i];
        }
        let mut g = hh.sqrt();
        if ort[m] > 0.0 {
            g = -g;
        }
        hh -= ort[m] * g;
        ort[m] -= g;
        // H := (I - u u^T / hh) H (I - u u^T / hh)
        for j in m..n {
            let f = (m..n).map(|i| ort[i] * h.g(i, j)).sum::<f64>() / hh;
            for i in m..n {
                let x = h.g(i, j) - f * ort[i];
                h.s(i, j, x);
            }
        }
        for i in 0..n {
            let f = (m..n).map(|j| ort[j] * h.g(i, j)).sum::<f64>() / hh;
            for j in m..n {
                let x = h.g(i, j) - f * ort[j];
                h.s(i, j, x);
            }
        }
        ort[m] *= scale;
        // the vector's other elements stay in H(m + 1.., m - 1) (scaled as ort[m]) until Q is formed
        h.s(m, m - 1, scale * g);
        keep[m] = (ort[m], scale * g);
    }
    // Q = product of the reflections, applied to I backwards
    let mut q = Sq { n, v: vec![0.0; n * n] };
    for i in 0..n {
        q.s(i, i, 1.0);
    }
    for m in (1..n.saturating_sub(1)).rev() {
        let (om, hm) = keep[m];
        if hm == 0.0 || om == 0.0 {
            continue;
        }
        ort[m] = om;
        for i in m + 1..n {
            ort[i] = h.g(i, m - 1);
        }
        for j in m..n {
            let g = (m..n).map(|i| ort[i] * q.g(i, j)).sum::<f64>() / om / hm;
            for i in m..n {
                let x = q.g(i, j) + g * ort[i];
                q.s(i, j, x);
            }
        }
    }
    for j in 0..n {
        for i in j + 2..n {
            h.s(i, j, 0.0);
        }
    }
    q
}

/// The Francis double-shift QR algorithm on the Hessenberg H with the transformations accumulated in V (EISPACK's
/// hqr2): H becomes the real Schur form T (A = V T V^T), the eigenvalues d + i e. Returns the Hessenberg matrix's
/// norm (for hqr2_vectors); Err(i + 1): eigenvalue i did not converge. Not `full`: the eigenvalues only (the
/// active block alone updated, V not)
#[allow(unused_assignments)]
fn hqr2(h: &mut Sq<f64>, v: &mut Sq<f64>, d: &mut [f64], e: &mut [f64], full: bool) -> Result<f64, usize> {
    let nn = h.n;
    let mut n = nn as isize - 1;
    let (low, high) = (0isize, nn as isize - 1);
    let mut exshift = 0.0;
    let (mut p, mut q, mut r, mut s, mut z) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let (mut w, mut x, mut y) = (0.0f64, 0.0f64, 0.0f64);
    let mut norm = 0.0;
    for i in 0..nn {
        for j in i.saturating_sub(1)..nn {
            norm += h.g(i, j).abs();
        }
    }
    let mut iter = 0usize;
    macro_rules! hh {
        ($i:expr, $j:expr) => {
            h.v[($i) as usize * nn + ($j) as usize]
        };
    }
    macro_rules! vv {
        ($i:expr, $j:expr) => {
            v.v[($i) as usize * nn + ($j) as usize]
        };
    }
    while n >= low {
        // a single small subdiagonal element
        let mut l = n;
        while l > low {
            s = hh!(l - 1, l - 1).abs() + hh!(l, l).abs();
            if s == 0.0 {
                s = norm;
            }
            if hh!(l, l - 1).abs() <= EPS * s {
                break;
            }
            l -= 1;
        }
        if l == n {
            // one root
            hh!(n, n) += exshift;
            d[n as usize] = hh!(n, n);
            e[n as usize] = 0.0;
            n -= 1;
            iter = 0;
        } else if l == n - 1 {
            // two roots
            w = hh!(n, n - 1) * hh!(n - 1, n);
            p = (hh!(n - 1, n - 1) - hh!(n, n)) / 2.0;
            q = p * p + w;
            z = q.abs().sqrt();
            hh!(n, n) += exshift;
            hh!(n - 1, n - 1) += exshift;
            x = hh!(n, n);
            if q >= 0.0 && !full {
                z = if p >= 0.0 { p + z } else { p - z };
                d[n as usize - 1] = x + z;
                d[n as usize] = if z != 0.0 { x - w / z } else { x + z };
                e[n as usize - 1] = 0.0;
                e[n as usize] = 0.0;
            } else if q >= 0.0 {
                // a real pair, and the 2 x 2 block made triangular
                z = if p >= 0.0 { p + z } else { p - z };
                d[n as usize - 1] = x + z;
                d[n as usize] = d[n as usize - 1];
                if z != 0.0 {
                    d[n as usize] = x - w / z;
                }
                e[n as usize - 1] = 0.0;
                e[n as usize] = 0.0;
                x = hh!(n, n - 1);
                s = x.abs() + z.abs();
                p = x / s;
                q = z / s;
                r = (p * p + q * q).sqrt();
                p /= r;
                q /= r;
                for j in (n - 1)..nn as isize {
                    z = hh!(n - 1, j);
                    hh!(n - 1, j) = q * z + p * hh!(n, j);
                    hh!(n, j) = q * hh!(n, j) - p * z;
                }
                for i in 0..=n {
                    z = hh!(i, n - 1);
                    hh!(i, n - 1) = q * z + p * hh!(i, n);
                    hh!(i, n) = q * hh!(i, n) - p * z;
                }
                for i in low..=high {
                    z = vv!(i, n - 1);
                    vv!(i, n - 1) = q * z + p * vv!(i, n);
                    vv!(i, n) = q * vv!(i, n) - p * z;
                }
            } else {
                // a complex pair
                d[n as usize - 1] = x + p;
                d[n as usize] = x + p;
                e[n as usize - 1] = z;
                e[n as usize] = -z;
            }
            n -= 2;
            iter = 0;
        } else {
            // the shift
            x = hh!(n, n);
            y = 0.0;
            w = 0.0;
            if l < n {
                y = hh!(n - 1, n - 1);
                w = hh!(n, n - 1) * hh!(n - 1, n);
            }
            if iter == 10 {
                // Wilkinson's ad hoc shift
                exshift += x;
                for i in low..=n {
                    hh!(i, i) -= x;
                }
                s = hh!(n, n - 1).abs() + hh!(n - 1, n - 2).abs();
                x = 0.75 * s;
                y = x;
                w = -0.4375 * s * s;
            }
            if iter == 30 {
                // a second exceptional shift
                s = (y - x) / 2.0;
                s = s * s + w;
                if s > 0.0 {
                    s = s.sqrt();
                    if y < x {
                        s = -s;
                    }
                    s = x - w / ((y - x) / 2.0 + s);
                    for i in low..=n {
                        hh!(i, i) -= s;
                    }
                    exshift += s;
                    x = 0.964;
                    y = x;
                    w = x;
                }
            }
            iter += 1;
            if iter > 30 * nn.max(10) {
                return Err(n as usize + 1);
            }
            // two consecutive small subdiagonal elements
            let mut m = n - 2;
            while m >= l {
                z = hh!(m, m);
                r = x - z;
                s = y - z;
                p = (r * s - w) / hh!(m + 1, m) + hh!(m, m + 1);
                q = hh!(m + 1, m + 1) - z - r - s;
                r = hh!(m + 2, m + 1);
                s = p.abs() + q.abs() + r.abs();
                p /= s;
                q /= s;
                r /= s;
                if m == l {
                    break;
                }
                if hh!(m, m - 1).abs() * (q.abs() + r.abs())
                    < EPS * (p.abs() * (hh!(m - 1, m - 1).abs() + z.abs() + hh!(m + 1, m + 1).abs()))
                {
                    break;
                }
                m -= 1;
            }
            for i in m + 2..=n {
                hh!(i, i - 2) = 0.0;
                if i > m + 2 {
                    hh!(i, i - 3) = 0.0;
                }
            }
            // the double QR step on rows l .. n and columns m .. n
            let mut k = m;
            while k <= n - 1 {
                let notlast = k != n - 1;
                if k != m {
                    p = hh!(k, k - 1);
                    q = hh!(k + 1, k - 1);
                    r = if notlast { hh!(k + 2, k - 1) } else { 0.0 };
                    x = p.abs() + q.abs() + r.abs();
                    if x == 0.0 {
                        k += 1;
                        continue;
                    }
                    p /= x;
                    q /= x;
                    r /= x;
                }
                s = (p * p + q * q + r * r).sqrt();
                if p < 0.0 {
                    s = -s;
                }
                if s != 0.0 {
                    if k != m {
                        hh!(k, k - 1) = -s * x;
                    } else if l != m {
                        hh!(k, k - 1) = -hh!(k, k - 1);
                    }
                    p += s;
                    x = p / s;
                    y = q / s;
                    z = r / s;
                    q /= p;
                    r /= p;
                    let (jend, i0) = if full { (nn as isize, 0) } else { (n + 1, l) };
                    for j in k..jend {
                        p = hh!(k, j) + q * hh!(k + 1, j);
                        if notlast {
                            p += r * hh!(k + 2, j);
                            hh!(k + 2, j) -= p * z;
                        }
                        hh!(k, j) -= p * x;
                        hh!(k + 1, j) -= p * y;
                    }
                    for i in i0..=n.min(k + 3) {
                        p = x * hh!(i, k) + y * hh!(i, k + 1);
                        if notlast {
                            p += z * hh!(i, k + 2);
                            hh!(i, k + 2) -= p * r;
                        }
                        hh!(i, k) -= p;
                        hh!(i, k + 1) -= p * q;
                    }
                    for i in if full { low..=high } else { 1..=0 } {
                        p = x * vv!(i, k) + y * vv!(i, k + 1);
                        if notlast {
                            p += z * vv!(i, k + 2);
                            vv!(i, k + 2) -= p * r;
                        }
                        vv!(i, k) -= p;
                        vv!(i, k + 1) -= p * q;
                    }
                }
                k += 1;
            }
        }
    }
    Ok(norm)
}

/// hqr2's back substitution: T's eigenvectors (in T's place), back-transformed into V (real format)
#[allow(unused_assignments)]
fn hqr2_vectors(h: &mut Sq<f64>, v: &mut Sq<f64>, d: &[f64], e: &[f64], norm: f64) {
    if norm == 0.0 {
        return;
    }
    let nn = h.n;
    let (mut p, mut q, mut r, mut s, mut z) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let (mut t, mut w, mut x, mut y) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    macro_rules! hh {
        ($i:expr, $j:expr) => {
            h.v[($i) as usize * nn + ($j) as usize]
        };
    }
    // back substitution: the eigenvectors of the quasi-triangular H
    for n in (0..nn as isize).rev() {
        p = d[n as usize];
        q = e[n as usize];
        if q == 0.0 {
            let mut l = n;
            hh!(n, n) = 1.0;
            for i in (0..n).rev() {
                w = hh!(i, i) - p;
                r = 0.0;
                for j in l..=n {
                    r += hh!(i, j) * hh!(j, n);
                }
                if e[i as usize] < 0.0 {
                    z = w;
                    s = r;
                } else {
                    l = i;
                    if e[i as usize] == 0.0 {
                        hh!(i, n) = if w != 0.0 { -r / w } else { -r / (EPS * norm) };
                    } else {
                        x = hh!(i, i + 1);
                        y = hh!(i + 1, i);
                        q = (d[i as usize] - p) * (d[i as usize] - p) + e[i as usize] * e[i as usize];
                        t = (x * s - z * r) / q;
                        hh!(i, n) = t;
                        hh!(i + 1, n) = if x.abs() > z.abs() { (-r - w * t) / x } else { (-s - y * t) / z };
                    }
                    t = hh!(i, n).abs();
                    if (EPS * t) * t > 1.0 {
                        for j in i..=n {
                            hh!(j, n) /= t;
                        }
                    }
                }
            }
        } else if q < 0.0 {
            // the pair's vector: real part in column n - 1, imaginary in n (for d + i |e|, as LAPACK's)
            let mut l = n - 1;
            if hh!(n, n - 1).abs() > hh!(n - 1, n).abs() {
                hh!(n - 1, n - 1) = q / hh!(n, n - 1);
                hh!(n - 1, n) = -(hh!(n, n) - p) / hh!(n, n - 1);
            } else {
                let (cr, ci) = cdiv(0.0, -hh!(n - 1, n), hh!(n - 1, n - 1) - p, q);
                hh!(n - 1, n - 1) = cr;
                hh!(n - 1, n) = ci;
            }
            hh!(n, n - 1) = 0.0;
            hh!(n, n) = 1.0;
            let mut i = n - 2;
            while i >= 0 {
                let (mut ra, mut sa) = (0.0, 0.0);
                for j in l..=n {
                    ra += hh!(i, j) * hh!(j, n - 1);
                    sa += hh!(i, j) * hh!(j, n);
                }
                w = hh!(i, i) - p;
                if e[i as usize] < 0.0 {
                    z = w;
                    r = ra;
                    s = sa;
                } else {
                    l = i;
                    if e[i as usize] == 0.0 {
                        let (cr, ci) = cdiv(-ra, -sa, w, q);
                        hh!(i, n - 1) = cr;
                        hh!(i, n) = ci;
                    } else {
                        x = hh!(i, i + 1);
                        y = hh!(i + 1, i);
                        let di = d[i as usize] - p;
                        let mut vr = di * di + e[i as usize] * e[i as usize] - q * q;
                        let vi = di * 2.0 * q;
                        if vr == 0.0 && vi == 0.0 {
                            vr = EPS * norm * (w.abs() + q.abs() + x.abs() + y.abs() + z.abs());
                        }
                        let (cr, ci) = cdiv(x * r - z * ra + q * sa, x * s - z * sa - q * ra, vr, vi);
                        hh!(i, n - 1) = cr;
                        hh!(i, n) = ci;
                        if x.abs() > z.abs() + q.abs() {
                            hh!(i + 1, n - 1) = (-ra - w * hh!(i, n - 1) + q * hh!(i, n)) / x;
                            hh!(i + 1, n) = (-sa - w * hh!(i, n) - q * hh!(i, n - 1)) / x;
                        } else {
                            let (cr, ci) = cdiv(-r - y * hh!(i, n - 1), -s - y * hh!(i, n), z, q);
                            hh!(i + 1, n - 1) = cr;
                            hh!(i + 1, n) = ci;
                        }
                    }
                    t = hh!(i, n - 1).abs().max(hh!(i, n).abs());
                    if (EPS * t) * t > 1.0 {
                        for j in i..=n {
                            hh!(j, n - 1) /= t;
                            hh!(j, n) /= t;
                        }
                    }
                }
                i -= 1;
            }
        }
    }
    // V := V * (H's vectors), column j using rows 0 ..= j
    for j in (0..nn).rev() {
        for i in 0..nn {
            let mut zz = 0.0;
            for k in 0..=j {
                zz += v.g(i, k) * h.g(k, j);
            }
            v.s(i, j, zz);
        }
    }
}

// ------------------------------------------------------------------------------------------------ complex

/// Householder reduction to Hessenberg form, H := Q^H H Q, returns Q
fn hessenberg_cx(h: &mut Sq<C>) -> Sq<C> {
    let n = h.n;
    let mut q = Sq { n, v: vec![C(0.0, 0.0); n * n] };
    for i in 0..n {
        q.s(i, i, C(1.0, 0.0));
    }
    for m in 1..n.saturating_sub(1) {
        // the reflector of x = H(m.., m - 1): H x = beta e1, H = I - tau u u^H, u(0) = 1
        let alpha = h.g(m, m - 1);
        let xn2: f64 = (m + 1..n).map(|i| h.g(i, m - 1).abs().powi(2)).sum();
        if xn2 == 0.0 && alpha.1 == 0.0 {
            continue;
        }
        let mag = (alpha.abs().powi(2) + xn2).sqrt();
        let beta = if alpha.0 >= 0.0 { -mag } else { mag };
        let tau = C((beta - alpha.0) / beta, -alpha.1 / beta);
        let f = C(1.0, 0.0).div(alpha.sub(C(beta, 0.0)));
        let mut u = vec![C(1.0, 0.0); n - m];
        for i in m + 1..n {
            u[i - m] = f.mul(h.g(i, m - 1));
        }
        // H := P^H H P with P = I - tau u u^H (P^H (alpha; x) = (beta; 0))
        let tc = tau.conj();
        for j in m - 1..n {
            let mut s = C(0.0, 0.0);
            for i in m..n {
                s = s.add(u[i - m].conj().mul(h.g(i, j)));
            }
            let s = tc.mul(s);
            for i in m..n {
                let x = h.g(i, j).sub(u[i - m].mul(s));
                h.s(i, j, x);
            }
        }
        for i in 0..n {
            let mut s = C(0.0, 0.0);
            for j in m..n {
                s = s.add(h.g(i, j).mul(u[j - m]));
            }
            let s = tau.mul(s);
            for j in m..n {
                let x = h.g(i, j).sub(s.mul(u[j - m].conj()));
                h.s(i, j, x);
            }
        }
        // Q := Q P
        for i in 0..n {
            let mut s = C(0.0, 0.0);
            for j in m..n {
                s = s.add(q.g(i, j).mul(u[j - m]));
            }
            let s = tau.mul(s);
            for j in m..n {
                let x = q.g(i, j).sub(s.mul(u[j - m].conj()));
                q.s(i, j, x);
            }
        }
        h.s(m, m - 1, C(beta, 0.0));
        for i in m + 1..n {
            h.s(i, m - 1, C(0.0, 0.0));
        }
    }
    q
}

/// The single-shift QR algorithm on the Hessenberg H (to the Schur form T = Z^H A Z), Z accumulated. Err(i + 1):
/// eigenvalue i did not converge. Not `full`: the eigenvalues only (the active block alone updated, Z not)
fn schur_cx(h: &mut Sq<C>, z: &mut Sq<C>, full: bool) -> Result<(), usize> {
    let n = h.n;
    if n == 0 {
        return Ok(());
    }
    let norm: f64 = h.v.iter().map(|x| x.abs1()).sum();
    let mut hi = n - 1;
    let mut iter = 0usize;
    let mut total = 0usize;
    while hi > 0 {
        // the active block l ..= hi
        let mut l = hi;
        while l > 0 {
            let mut s = h.g(l - 1, l - 1).abs1() + h.g(l, l).abs1();
            if s == 0.0 {
                s = norm;
            }
            if h.g(l, l - 1).abs1() <= EPS * s {
                h.s(l, l - 1, C(0.0, 0.0));
                break;
            }
            l -= 1;
        }
        if l == hi {
            hi -= 1;
            iter = 0;
            continue;
        }
        iter += 1;
        total += 1;
        if total > 30 * n.max(10) {
            return Err(hi + 1);
        }
        let mu = if iter % 10 == 0 {
            // exceptional shift
            let t = h.g(hi, hi - 1).0.abs() + if hi >= 2 { h.g(hi - 1, hi - 2).0.abs() } else { 0.0 };
            h.g(hi, hi).add(C(t, 0.0))
        } else {
            // Wilkinson's: the eigenvalue of the trailing 2 x 2 nearer its last diagonal element
            let (a, b, c, d) = (h.g(hi - 1, hi - 1), h.g(hi - 1, hi), h.g(hi, hi - 1), h.g(hi, hi));
            let half = a.sub(d).sc(0.5);
            let disc = half.mul(half).add(b.mul(c)).sqrt();
            let mid = a.add(d).sc(0.5);
            let (e1, e2) = (mid.add(disc), mid.sub(disc));
            if e1.sub(d).abs() <= e2.sub(d).abs() { e1 } else { e2 }
        };
        // the implicit QR step: Givens rotations chasing the bulge from row l
        let mut x = h.g(l, l).sub(mu);
        let mut y = h.g(l + 1, l);
        for k in l..hi {
            if k > l {
                x = h.g(k, k - 1);
                y = h.g(k + 1, k - 1);
            }
            let (xa, ya) = (x.abs(), y.abs());
            let r = xa.hypot(ya);
            if r == 0.0 {
                continue;
            }
            // G = [c s; -conj(s) c], G (x; y) = (r'; 0)
            let (c, s) = if xa == 0.0 {
                (0.0, C(1.0, 0.0).mul(y.conj()).sc(1.0 / ya))
            } else {
                (xa / r, x.sc(1.0 / xa).mul(y.conj()).sc(1.0 / r))
            };
            let sc = s.conj();
            let (jend, i0) = if full { (n, 0) } else { (hi + 1, l) };
            for j in (if k > l { k - 1 } else { k })..jend {
                let (p, q) = (h.g(k, j), h.g(k + 1, j));
                h.s(k, j, p.sc(c).add(s.mul(q)));
                h.s(k + 1, j, q.sc(c).sub(sc.mul(p)));
            }
            for i in i0..=(k + 2).min(hi) {
                let (p, q) = (h.g(i, k), h.g(i, k + 1));
                h.s(i, k, p.sc(c).add(sc.mul(q)));
                h.s(i, k + 1, q.sc(c).sub(s.mul(p)));
            }
            for i in 0..if full { n } else { 0 } {
                let (p, q) = (z.g(i, k), z.g(i, k + 1));
                z.s(i, k, p.sc(c).add(sc.mul(q)));
                z.s(i, k + 1, q.sc(c).sub(s.mul(p)));
            }
            if k > l {
                h.s(k + 1, k - 1, C(0.0, 0.0));
            }
        }
    }
    Ok(())
}

/// the eigenvectors of the upper triangular T, back-transformed by Z (columns of the result)
fn trevc_cx(t: &Sq<C>, z: &Sq<C>) -> Sq<C> {
    let n = t.n;
    let norm: f64 = t.v.iter().map(|x| x.abs1()).sum::<f64>().max(f64::MIN_POSITIVE);
    let small = EPS * norm;
    let mut out = Sq { n, v: vec![C(0.0, 0.0); n * n] };
    let mut x = vec![C(0.0, 0.0); n];
    for k in 0..n {
        let lam = t.g(k, k);
        for v in x.iter_mut() {
            *v = C(0.0, 0.0);
        }
        x[k] = C(1.0, 0.0);
        for i in (0..k).rev() {
            let mut s = C(0.0, 0.0);
            for j in i + 1..=k {
                s = s.add(t.g(i, j).mul(x[j]));
            }
            let mut den = t.g(i, i).sub(lam);
            if den.abs1() < small {
                den = C(small, 0.0);
            }
            x[i] = C(0.0, 0.0).sub(s).div(den);
            let m = x[i].abs1();
            if m > 1e100 {
                for v in x[i..=k].iter_mut() {
                    *v = v.sc(1.0 / m);
                }
            }
        }
        for i in 0..n {
            let mut s = C(0.0, 0.0);
            for j in 0..=k {
                s = s.add(z.g(i, j).mul(x[j]));
            }
            out.s(i, k, s);
        }
    }
    out
}

/// the left eigenvectors (y^H T = T(k, k) y^H) of the upper triangular T, back-transformed by Z: u = Z y
fn trevc_left_cx(t: &Sq<C>, z: &Sq<C>) -> Sq<C> {
    let n = t.n;
    let norm: f64 = t.v.iter().map(|x| x.abs1()).sum::<f64>().max(f64::MIN_POSITIVE);
    let small = EPS * norm;
    let mut out = Sq { n, v: vec![C(0.0, 0.0); n * n] };
    let mut y = vec![C(0.0, 0.0); n];
    for k in 0..n {
        // T^H y = conj(lam) y: y(k) = 1, then forward over i > k
        let lam = t.g(k, k).conj();
        for v in y.iter_mut() {
            *v = C(0.0, 0.0);
        }
        y[k] = C(1.0, 0.0);
        for i in k + 1..n {
            let mut s = C(0.0, 0.0);
            for j in k..i {
                s = s.add(t.g(j, i).conj().mul(y[j]));
            }
            let mut den = t.g(i, i).conj().sub(lam);
            if den.abs1() < small {
                den = C(small, 0.0);
            }
            y[i] = C(0.0, 0.0).sub(s).div(den);
            let m = y[i].abs1();
            if m > 1e100 {
                for v in y[k..=i].iter_mut() {
                    *v = v.sc(1.0 / m);
                }
            }
        }
        for i in 0..n {
            let mut s = C(0.0, 0.0);
            for j in k..n {
                s = s.add(z.g(i, j).mul(y[j]));
            }
            out.s(i, k, s);
        }
    }
    out
}

/// The real Schur form T (2 x 2 blocks for the pairs, d + i e) made complex upper triangular, Z updated alike
/// (A = Z T Z^H): each pair's block rotated by the unitary [x, x_perp], x its eigenvector for d + i e, which puts
/// d + i e first on the diagonal, as W has it
fn complex_schur(t: &Sq<f64>, z: &Sq<f64>, d: &[f64], e: &[f64]) -> (Sq<C>, Sq<C>) {
    let n = t.n;
    let mut tc = Sq { n, v: t.v.iter().map(|&x| C(x, 0.0)).collect() };
    let mut zc = Sq { n, v: z.v.iter().map(|&x| C(x, 0.0)).collect() };
    let mut j = 0;
    while j < n {
        if e[j] == 0.0 || j + 1 == n {
            j += 1;
            continue;
        }
        let lam = C(d[j], e[j]);
        let (a, b, c, dd) = (tc.g(j, j), tc.g(j, j + 1), tc.g(j + 1, j), tc.g(j + 1, j + 1));
        // (B - lam) x = 0: x = (b, lam - a) or (lam - d, c), the better conditioned
        let (x1, x2) = if b.abs() + lam.sub(a).abs() >= lam.sub(dd).abs() + c.abs() {
            (b, lam.sub(a))
        } else {
            (lam.sub(dd), c)
        };
        let nr = x1.abs().hypot(x2.abs());
        let (x1, x2) = (x1.sc(1.0 / nr), x2.sc(1.0 / nr));
        // G = [x1 -conj(x2); x2 conj(x1)]; T := G^H T G, Z := Z G
        let g = [[x1, x2.conj().sc(-1.0)], [x2, x1.conj()]];
        for col in 0..n {
            let (p, q) = (tc.g(j, col), tc.g(j + 1, col));
            tc.s(j, col, g[0][0].conj().mul(p).add(g[1][0].conj().mul(q)));
            tc.s(j + 1, col, g[0][1].conj().mul(p).add(g[1][1].conj().mul(q)));
        }
        for row in 0..n {
            let (p, q) = (tc.g(row, j), tc.g(row, j + 1));
            tc.s(row, j, p.mul(g[0][0]).add(q.mul(g[1][0])));
            tc.s(row, j + 1, p.mul(g[0][1]).add(q.mul(g[1][1])));
            let (p, q) = (zc.g(row, j), zc.g(row, j + 1));
            zc.s(row, j, p.mul(g[0][0]).add(q.mul(g[1][0])));
            zc.s(row, j + 1, p.mul(g[0][1]).add(q.mul(g[1][1])));
        }
        tc.s(j + 1, j, C(0.0, 0.0));
        tc.s(j, j, lam);
        tc.s(j + 1, j + 1, lam.conj());
        j += 2;
    }
    (tc, zc)
}

/// the left vectors (columns) from the complex Schur form, balancing undone (rows / D), normalized
fn left_vectors(t: &Sq<C>, z: &Sq<C>, dsc: &[f64]) -> Vec<Vec<C>> {
    let n = t.n;
    let u = trevc_left_cx(t, z);
    (0..n)
        .map(|j| {
            let mut c: Vec<C> = (0..n).map(|i| u.g(i, j).sc(1.0 / dsc[i])).collect();
            normalize(&mut c);
            c
        })
        .collect()
}

// ------------------------------------------------------------------------------------------- shared steps

/// unit norm, the component of largest magnitude real (LAPACK's normalization); v complex
fn normalize(v: &mut [C]) {
    let nrm = v.iter().map(|x| x.abs()).fold(0.0f64, f64::hypot);
    if nrm == 0.0 {
        return;
    }
    let (mut k, mut best) = (0, -1.0);
    for (i, x) in v.iter().enumerate() {
        let a = x.0 * x.0 + x.1 * x.1;
        if a > best {
            best = a;
            k = i;
        }
    }
    let ph = v[k].conj().sc(1.0 / v[k].abs());
    for x in v.iter_mut() {
        *x = x.mul(ph).sc(1.0 / nrm);
    }
    v[k].1 = 0.0;
}

/// (eigenvalues, right vectors, left vectors) of a real A (row-major), the vectors as complex columns
fn geev_real(a: Sq<f64>, right: bool, left: bool) -> Result<(Vec<C>, Option<Vec<Vec<C>>>, Option<Vec<Vec<C>>>), usize> {
    let n = a.n;
    let mut h = a;
    let dsc = balance(&mut h, |x| x.abs(), |x, f| x * f);
    let mut v = hessenberg_real(&mut h);
    let (mut d, mut e) = (vec![0.0; n], vec![0.0; n]);
    let norm = hqr2(&mut h, &mut v, &mut d, &mut e, right || left)?;
    let w: Vec<C> = d.iter().zip(&e).map(|(&x, &y)| C(x, y)).collect();
    let lv = left.then(|| {
        let (tc, zc) = complex_schur(&h, &v, &d, &e);
        left_vectors(&tc, &zc, &dsc)
    });
    if !right {
        return Ok((w, None, lv));
    }
    hqr2_vectors(&mut h, &mut v, &d, &e, norm);
    // complex columns: undo the balancing (rows times D), pairs from (u, v) columns
    let mut cols = Vec::with_capacity(n);
    let mut j = 0;
    while j < n {
        if e[j] == 0.0 || j + 1 == n {
            cols.push((0..n).map(|i| C(v.g(i, j) * dsc[i], 0.0)).collect::<Vec<C>>());
            j += 1;
        } else {
            let c: Vec<C> = (0..n).map(|i| C(v.g(i, j) * dsc[i], v.g(i, j + 1) * dsc[i])).collect();
            cols.push(c.clone());
            cols.push(c.iter().map(|x| x.conj()).collect());
            j += 2;
        }
    }
    for c in cols.iter_mut() {
        normalize(c);
    }
    // keep the pairs exactly conjugate after normalizing
    let mut j = 0;
    while j < n {
        if e[j] != 0.0 && j + 1 < n {
            cols[j + 1] = cols[j].iter().map(|x| x.conj()).collect();
            j += 2;
        } else {
            j += 1;
        }
    }
    Ok((w, Some(cols), lv))
}

fn geev_cx(a: Sq<C>, right: bool, left: bool) -> Result<(Vec<C>, Option<Vec<Vec<C>>>, Option<Vec<Vec<C>>>), usize> {
    let n = a.n;
    let mut h = a;
    let dsc = balance(&mut h, |x| x.abs1(), |x, f| x.sc(f));
    let mut z = hessenberg_cx(&mut h);
    schur_cx(&mut h, &mut z, right || left)?;
    let w: Vec<C> = (0..n).map(|i| h.g(i, i)).collect();
    if !(right || left) {
        return Ok((w, None, None));
    }
    let lv = left.then(|| left_vectors(&h, &z, &dsc));
    if !right {
        return Ok((w, None, lv));
    }
    let vs = trevc_cx(&h, &z);
    let mut cols: Vec<Vec<C>> = (0..n).map(|j| (0..n).map(|i| vs.g(i, j).sc(dsc[i])).collect()).collect();
    for c in cols.iter_mut() {
        normalize(c);
    }
    Ok((w, Some(cols), lv))
}

/// The eigenvalues (re, im) of a real n x n matrix (row-major)
pub(super) fn eigenvalues_real(n: usize, a: Vec<f64>) -> Result<Vec<(f64, f64)>, usize> {
    geev_real(Sq { n, v: a }, false, false).map(|(w, _, _)| w.iter().map(|c| (c.0, c.1)).collect())
}

/// The eigenvalues (re, im) of a complex n x n matrix (row-major)
pub(super) fn eigenvalues_cx(n: usize, a: Vec<(f64, f64)>) -> Result<Vec<(f64, f64)>, usize> {
    let v = a.into_iter().map(|(r, i)| C(r, i)).collect();
    geev_cx(Sq { n, v }, false, false).map(|(w, _, _)| w.iter().map(|c| (c.0, c.1)).collect())
}

// ------------------------------------------------------------------------------------------------ entries

pub(super) trait Geev: Field {
    /// Ok(info)
    unsafe fn geev(n: c_int, a: u64, lda: c_int, w: u64, vl: Option<(u64, c_int)>, vr: Option<(u64, c_int)>)
                   -> R<c_int>;
}

/// the eigenvalues (complex, in F's precision) to w
unsafe fn put_w<F: Field>(w: &[C], p: u64) -> R {
    let mut f = Vec::with_capacity(2 * w.len());
    for x in w {
        f.push(x.0);
        f.push(x.1);
    }
    let v: Vec<F::E> = f.iter().map(|&x| F::E::from_f64(x)).collect();
    write_slice(p, &v).ok_or(CUSOLVER_STATUS_INVALID_VALUE)
}

/// complex columns to the matrix at p (ld): complex F as they are; real F in LAPACK's real format, by e
unsafe fn put_v<F: Field>(cols: &[Vec<C>], w: &[C], p: u64, ld: c_int) -> R {
    let n = cols.len();
    let mut f = vec![0.0; F::K * n * n];
    if F::K == 2 {
        for (j, c) in cols.iter().enumerate() {
            for (i, x) in c.iter().enumerate() {
                f[2 * (i + j * n)] = x.0;
                f[2 * (i + j * n) + 1] = x.1;
            }
        }
    } else {
        let mut j = 0;
        while j < n {
            if w[j].1 != 0.0 && j + 1 < n {
                for i in 0..n {
                    f[i + j * n] = cols[j][i].0;
                    f[i + (j + 1) * n] = cols[j][i].1;
                }
                j += 2;
            } else {
                for i in 0..n {
                    f[i + j * n] = cols[j][i].0;
                }
                j += 1;
            }
        }
    }
    store::<F>(&f, p, ld, n as c_int, n as c_int)
}

unsafe fn geev_n<F: Field>(n: c_int, a: u64, lda: c_int, w: u64, vl: Option<(u64, c_int)>, vr: Option<(u64, c_int)>)
                           -> R<c_int> {
    let nu = n as usize;
    let raw = load::<F>(a, lda, n, n)?;
    let r = if F::K == 1 {
        let mut s = Sq { n: nu, v: vec![0.0; nu * nu] };
        for j in 0..nu {
            for i in 0..nu {
                s.s(i, j, raw[i + j * nu]);
            }
        }
        geev_real(s, vr.is_some(), vl.is_some())
    } else {
        let mut s = Sq { n: nu, v: vec![C(0.0, 0.0); nu * nu] };
        for j in 0..nu {
            for i in 0..nu {
                let k = 2 * (i + j * nu);
                s.s(i, j, C(raw[k], raw[k + 1]));
            }
        }
        geev_cx(s, vr.is_some(), vl.is_some())
    };
    match r {
        Ok((ev, rv, lv)) => {
            put_w::<F>(&ev, w)?;
            if let (Some((p, ld)), Some(c)) = (vr, rv) {
                put_v::<F>(&c, &ev, p, ld)?;
            }
            if let (Some((p, ld)), Some(c)) = (vl, lv) {
                put_v::<F>(&c, &ev, p, ld)?;
            }
            Ok(0)
        }
        Err(i) => Ok(i as c_int),
    }
}

impl<T: Elem> Geev for Re<T> {
    unsafe fn geev(n: c_int, a: u64, lda: c_int, w: u64, vl: Option<(u64, c_int)>, vr: Option<(u64, c_int)>)
                   -> R<c_int> {
        geev_n::<Self>(n, a, lda, w, vl, vr)
    }
}

impl<T: complex::CElem> Geev for Co<T> {
    unsafe fn geev(n: c_int, a: u64, lda: c_int, w: u64, vl: Option<(u64, c_int)>, vr: Option<(u64, c_int)>)
                   -> R<c_int> {
        geev_n::<Self>(n, a, lda, w, vl, vr)
    }
}

/// the complex type of the same precision
fn cplx_of(t: c_int) -> c_int {
    match t {
        CUDA_R_32F | complex::CUDA_C_32F => complex::CUDA_C_32F,
        CUDA_R_64F | complex::CUDA_C_64F => complex::CUDA_C_64F,
        _ => -1,
    }
}

/// the types: A, VL, VR and the compute type alike, W complex of the same precision
fn geev_types(ta: c_int, tw: c_int, tvl: c_int, tvr: c_int, tc: c_int) -> R {
    if cplx_of(ta) < 0 || tw != cplx_of(ta) || tvl != ta || tvr != ta || tc != ta {
        return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
    }
    Ok(())
}

unsafe fn geev_entry<F: Geev>(jobvl: c_int, jobvr: c_int, n: i64, a: *mut c_void, lda: i64, w: *mut c_void,
                              vl: *mut c_void, ldvl: i64, vr: *mut c_void, ldvr: i64, inf: *mut c_int) -> R {
    if !matches!(jobvl, 0 | 1) || !matches!(jobvr, 0 | 1) || n < 0 || n > c_int::MAX as i64 || lda < n.max(1)
        || (jobvl == 1 && ldvl < n.max(1)) || (jobvr == 1 && ldvr < n.max(1)) || ldvl < 1 || ldvr < 1
        || lda > c_int::MAX as i64 || ldvl > c_int::MAX as i64 || ldvr > c_int::MAX as i64
    {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mut r = 0;
    if n > 0 {
        let l = (jobvl == 1).then_some((vl as u64, ldvl as c_int));
        let rv = (jobvr == 1).then_some((vr as u64, ldvr as c_int));
        r = F::geev(n as c_int, a as u64, lda as c_int, w as u64, l, rv)?;
    }
    info(inf, r)
}

entry! {
    fn cusolverDnXgeev_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _jobvl: c_int, _jobvr: c_int,
                                  _n: i64, ta: c_int, _a: *const c_void, _lda: i64, tw: c_int, _w: *const c_void,
                                  tvl: c_int, _vl: *const c_void, _ldvl: i64, tvr: c_int, _vr: *const c_void,
                                  _ldvr: i64, tc: c_int, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        geev_types(ta, tw, tvl, tvr, tc)?;
        bytes(dev, host, 8)
    }
    fn cusolverDnXgeev(h: cusolverDnHandle_t, _p: cusolverDnParams_t, jobvl: c_int, jobvr: c_int, n: i64, ta: c_int,
                       a: *mut c_void, lda: i64, tw: c_int, w: *mut c_void, tvl: c_int, vl: *mut c_void, ldvl: i64,
                       tvr: c_int, vr: *mut c_void, ldvr: i64, tc: c_int, _bd: *mut c_void, _sd: usize,
                       _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        hd(h)?;
        geev_types(ta, tw, tvl, tvr, tc)?;
        match ta {
            CUDA_R_32F => geev_entry::<Re<f32>>(jobvl, jobvr, n, a, lda, w, vl, ldvl, vr, ldvr, inf),
            CUDA_R_64F => geev_entry::<Re<f64>>(jobvl, jobvr, n, a, lda, w, vl, ldvl, vr, ldvr, inf),
            complex::CUDA_C_32F => geev_entry::<Co<f32>>(jobvl, jobvr, n, a, lda, w, vl, ldvl, vr, ldvr, inf),
            _ => geev_entry::<Co<f64>>(jobvl, jobvr, n, a, lda, w, vl, ldvl, vr, ldvr, inf),
        }
    }
}
