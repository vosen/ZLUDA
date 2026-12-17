//! cuSOLVER's generic routines that follow single LAPACK routines, on the host (the arrays are shared with the GPU
//! on Apple silicon), each with LAPACK's semantics:
//!
//! * Xhetrf / Xhetrs: Hermitian Bunch-Kaufman, A = U D U^H or L D L^H as LAPACK's ?hetf2 / ?hetrs (the same
//!   pivots and factors, ipiv 1-based, a 2 x 2 block's two entries both -p; D's diagonal real), A's imaginary
//!   diagonal ignored. For real data the same as Xsytrf / Xsytrs.
//! * Xlarft: the triangular factor T of a block of k Householder reflectors (?larft): FORWARD H = H(1) ... H(k),
//!   T upper; BACKWARD H = H(k) ... H(1), T lower; V's reflectors stored COLUMNWISE (n x k) or ROWWISE (k x n),
//!   their unit entries implied. Only T's triangle is written.
//! * Xstedc: the eigenvalues (ascending, in D) and optionally eigenvectors of a real symmetric tridiagonal matrix
//!   (?stedc's interface: COMPZ N values only, I the tridiagonal matrix's eigenvectors in Z, V Z := Z Q for the Q
//!   that reduced a matrix to the tridiagonal one, Z real or complex). Computed by the implicit QL algorithm with
//!   Wilkinson shifts (not divide and conquer: the same results to rounding); info i > 0 if eigenvalue i failed to
//!   converge in 30 n sweeps.

use super::*;

/// The host arithmetic of a data type
trait Lap: Field {
    type N: Num;
}
impl<T: Elem> Lap for Re<T> {
    type N = f64;
}
impl<T: complex::CElem> Lap for Co<T> {
    type N = Cn;
}

const DIRECT_FORWARD: c_int = 0;
const DIRECT_BACKWARD: c_int = 1;
const STOREV_COLUMNWISE: c_int = 0;
const STOREV_ROWWISE: c_int = 1;
const EIG_COMP_N: c_int = 10;
const EIG_COMP_I: c_int = 11;
const EIG_COMP_V: c_int = 12;

// ------------------------------------------------------------------------------------------------- hetrf, hetrs

fn re<N: Num>(x: N) -> N {
    N::of_real(x.real())
}

fn scale<N: Num>(r: f64, x: N) -> N {
    N::of_real(r) * x
}

/// Hermitian Bunch-Kaufman in place as LAPACK's ?hetf2; returns the info (k + 1 for the first zero D(k, k))
fn he_factor<N: Num>(a: &mut Sq<N>, lower: bool, ipiv: &mut [i64]) -> c_int {
    let n = a.n;
    let alpha = (1.0 + 17f64.sqrt()) / 8.0;
    let mut info = 0;
    let mut kk_ = if lower { 0isize } else { n as isize - 1 };
    while if lower { (kk_ as usize) < n } else { kk_ >= 0 } {
        let k = kk_ as usize;
        let mut kstep = 1;
        let absakk = a.at(k, k).real().abs();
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
            let d = re(a.at(k, k));
            a.set(k, k, d);
        } else {
            if absakk >= alpha * colmax {
                kp = k;
            } else {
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
                } else if a.at(imax, imax).real().abs() >= alpha * rowmax {
                    kp = imax;
                } else {
                    kp = imax;
                    kstep = 2;
                }
            }
            let kk = if lower { k + kstep - 1 } else { k + 1 - kstep };
            if kp != kk {
                // rows and columns kk and kp interchanged in the trailing (leading) submatrix
                let (outer, inner): (Vec<usize>, Vec<usize>) =
                    if lower { ((kp + 1..n).collect(), (kk + 1..kp).collect()) } else { ((0..kp).collect(), (kp + 1..kk).collect()) };
                for i in outer {
                    a.swap((i, kk), (i, kp));
                }
                for j in inner {
                    let t = a.at(j, kk).conj();
                    let u = a.at(kp, j).conj();
                    a.set(j, kk, u);
                    a.set(kp, j, t);
                }
                let x = a.at(kp, kk).conj();
                a.set(kp, kk, x);
                let r1 = a.at(kk, kk).real();
                let d = re(a.at(kp, kp));
                a.set(kk, kk, d);
                a.set(kp, kp, N::of_real(r1));
                if kstep == 2 {
                    let d = re(a.at(k, k));
                    a.set(k, k, d);
                    let o = if lower { k + 1 } else { k - 1 };
                    a.swap((o, k), (kp, k));
                }
            } else {
                let d = re(a.at(k, k));
                a.set(k, k, d);
                if kstep == 2 {
                    let o = if lower { k + 1 } else { k - 1 };
                    let d = re(a.at(o, o));
                    a.set(o, o, d);
                }
            }
            if kstep == 1 {
                // A := A - (1 / D(k)) x x^H over the rest, x the column of k; then L(:, k) = x / D(k)
                let rng: Vec<usize> = if lower { (k + 1..n).collect() } else { (0..k).collect() };
                let r1 = 1.0 / a.at(k, k).real();
                for &j in &rng {
                    let cj = a.at(j, k).conj();
                    let (i0, i1) = if lower { (j, n) } else { (0, j + 1) };
                    for i in i0..i1 {
                        let x = a.at(i, j) - scale(r1, a.at(i, k) * cj);
                        a.set(i, j, x);
                    }
                    let d = re(a.at(j, j));
                    a.set(j, j, d);
                }
                for &i in &rng {
                    let x = scale(r1, a.at(i, k));
                    a.set(i, k, x);
                }
            } else if lower {
                if k + 2 < n {
                    let d21v = a.at(k + 1, k);
                    let d = (d21v * d21v.conj()).real().sqrt();
                    let d11 = a.at(k + 1, k + 1).real() / d;
                    let d22 = a.at(k, k).real() / d;
                    let tt = 1.0 / (d11 * d22 - 1.0);
                    let d21 = scale(1.0 / d, d21v);
                    let dd = tt / d;
                    for j in k + 2..n {
                        let wk = scale(dd, scale(d11, a.at(j, k)) - d21 * a.at(j, k + 1));
                        let wkp1 = scale(dd, scale(d22, a.at(j, k + 1)) - d21.conj() * a.at(j, k));
                        for i in j..n {
                            let x = a.at(i, j) - a.at(i, k) * wk.conj() - a.at(i, k + 1) * wkp1.conj();
                            a.set(i, j, x);
                        }
                        a.set(j, k, wk);
                        a.set(j, k + 1, wkp1);
                        let dj = re(a.at(j, j));
                        a.set(j, j, dj);
                    }
                }
            } else if k > 1 {
                let d12v = a.at(k - 1, k);
                let d = (d12v * d12v.conj()).real().sqrt();
                let d22 = a.at(k - 1, k - 1).real() / d;
                let d11 = a.at(k, k).real() / d;
                let tt = 1.0 / (d11 * d22 - 1.0);
                let d12 = scale(1.0 / d, d12v);
                let dd = tt / d;
                for j in (0..k - 1).rev() {
                    let wkm1 = scale(dd, scale(d11, a.at(j, k - 1)) - d12.conj() * a.at(j, k));
                    let wk = scale(dd, scale(d22, a.at(j, k)) - d12 * a.at(j, k - 1));
                    for i in 0..=j {
                        let x = a.at(i, j) - a.at(i, k) * wk.conj() - a.at(i, k - 1) * wkm1.conj();
                        a.set(i, j, x);
                    }
                    a.set(j, k, wk);
                    a.set(j, k - 1, wkm1);
                    let dj = re(a.at(j, j));
                    a.set(j, j, dj);
                }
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

/// Solve A X = B (n x nrhs, ld n) from he_factor's factors, as LAPACK's ?hetrs
fn he_solve<N: Num>(a: &Sq<N>, lower: bool, ipiv: &[i64], b: &mut [N], nrhs: usize) {
    let n = a.n;
    let swap_rows = |b: &mut [N], r: usize, s: usize| {
        if r != s {
            for c in 0..nrhs {
                b.swap(r + c * n, s + c * n);
            }
        }
    };
    // the 2 x 2 block of D in rows p < q: off = D(p, q) (upper) or conj(D(q, p)) (lower)
    let solve2 = |b: &mut [N], p: usize, q: usize| {
        let off = if lower { a.at(q, p).conj() } else { a.at(p, q) };
        let akm1 = a.at(p, p).div(off);
        let ak = a.at(q, q).div(off.conj());
        let denom = akm1 * ak - N::ONE;
        for c in 0..nrhs {
            let bkm1 = b[p + c * n].div(off);
            let bk = b[q + c * n].div(off.conj());
            b[p + c * n] = (ak * bkm1 - bk).div(denom);
            b[q + c * n] = (akm1 * bk - bkm1).div(denom);
        }
    };
    // B(row) -= sum over `range` of conj(A(i, col)) B(i)
    let dot_sub = |b: &mut [N], row: usize, col: usize, range: std::ops::Range<usize>| {
        for c in 0..nrhs {
            let mut s = N::ZERO;
            for i in range.clone() {
                s = s + a.at(i, col).conj() * b[i + c * n];
            }
            b[row + c * n] = b[row + c * n] - s;
        }
    };
    if lower {
        let mut k = 0;
        while k < n {
            if ipiv[k] > 0 {
                swap_rows(b, k, ipiv[k] as usize - 1);
                let r = 1.0 / a.at(k, k).real();
                for c in 0..nrhs {
                    let bk = b[k + c * n];
                    for i in k + 1..n {
                        b[i + c * n] = b[i + c * n] - a.at(i, k) * bk;
                    }
                    b[k + c * n] = scale(r, bk);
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
        let mut k = n as isize - 1;
        while k >= 0 {
            let ku = k as usize;
            if ipiv[ku] > 0 {
                dot_sub(b, ku, ku, ku + 1..n);
                swap_rows(b, ku, ipiv[ku] as usize - 1);
                k -= 1;
            } else {
                dot_sub(b, ku, ku, ku + 1..n);
                dot_sub(b, ku - 1, ku - 1, ku + 1..n);
                swap_rows(b, ku, (-ipiv[ku]) as usize - 1);
                k -= 2;
            }
        }
    } else {
        let mut k = n as isize - 1;
        while k >= 0 {
            let ku = k as usize;
            if ipiv[ku] > 0 {
                swap_rows(b, ku, ipiv[ku] as usize - 1);
                let r = 1.0 / a.at(ku, ku).real();
                for c in 0..nrhs {
                    let bk = b[ku + c * n];
                    for i in 0..ku {
                        b[i + c * n] = b[i + c * n] - a.at(i, ku) * bk;
                    }
                    b[ku + c * n] = scale(r, bk);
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
        let mut k = 0;
        while k < n {
            if ipiv[k] > 0 {
                dot_sub(b, k, k, 0..k);
                swap_rows(b, k, ipiv[k] as usize - 1);
                k += 1;
            } else {
                dot_sub(b, k, k, 0..k);
                dot_sub(b, k + 1, k + 1, 0..k);
                swap_rows(b, k, (-ipiv[k]) as usize - 1);
                k += 2;
            }
        }
    }
}

unsafe fn xhetrf<F: Lap>(h: cusolverDnHandle_t, uplo: c_int, n: i64, a: *mut c_void, lda: i64, ipiv: *mut i64,
                         inf: *mut c_int) -> R {
    hd(h)?;
    sym_ok(uplo, n, lda)?;
    let (n, lda) = (i32of(n)?, i32of(lda)?);
    if n > 0 && ipiv.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mut piv = vec![0i64; n as usize];
    let mut r = 0;
    if n > 0 {
        let mut m = Sq { n: n as usize, v: load_n::<F, F::N>(a as u64, lda, n, n)? };
        r = he_factor(&mut m, uplo == LOWER, &mut piv);
        store_n::<F, F::N>(&m.v, a as u64, lda, n, n)?;
    }
    piv_write(ipiv as u64, &piv, true)?;
    info(inf, r)
}

unsafe fn xhetrs<F: Lap>(h: cusolverDnHandle_t, uplo: c_int, n: i64, nrhs: i64, a: *const c_void, lda: i64,
                         ipiv: *const i64, b: *mut c_void, ldb: i64, inf: *mut c_int) -> R {
    hd(h)?;
    sym_ok(uplo, n, lda)?;
    if nrhs < 0 || ldb < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n > 0 && nrhs > 0 {
        let piv = piv_read(ipiv as u64, n as usize, true)?;
        if piv.iter().any(|&p| p == 0 || p.abs() > n) {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        let (n, nrhs, lda, ldb) = (i32of(n)?, i32of(nrhs)?, i32of(lda)?, i32of(ldb)?);
        let m = Sq { n: n as usize, v: load_n::<F, F::N>(a as u64, lda, n, n)? };
        let mut x = load_n::<F, F::N>(b as u64, ldb, n, nrhs)?;
        he_solve(&m, uplo == LOWER, &piv, &mut x, nrhs as usize);
        store_n::<F, F::N>(&x, b as u64, ldb, n, nrhs)?;
    }
    info(inf, 0)
}

// ------------------------------------------------------------------------------------------------------- larft

unsafe fn xlarft<F: Lap>(h: cusolverDnHandle_t, direct: c_int, storev: c_int, n: i64, k: i64, v: *const c_void,
                         ldv: i64, tau: *const c_void, t: *mut c_void, ldt: i64) -> R {
    hd(h)?;
    if !matches!(direct, DIRECT_FORWARD | DIRECT_BACKWARD) || !matches!(storev, STOREV_COLUMNWISE | STOREV_ROWWISE)
        || n < 0 || k < 1 || k > n.max(1) || ldt < k
        || ldv < if storev == STOREV_COLUMNWISE { n.max(1) } else { k }
    {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let (nu, ku) = (n as usize, k as usize);
    let col = storev == STOREV_COLUMNWISE;
    let (vr, vc) = if col { (n, k) } else { (k, n) };
    let vm = load_n::<F, F::N>(v as u64, i32of(ldv)?, i32of(vr)?, i32of(vc)?)?;
    // entry l of reflector j's vector v_j (H(j) = I - tau_j v_j v_j^H): column j of V, or row j conjugated
    // (ROWWISE stores v_j^H, H = I - V^H T V)
    let x = |j: usize, l: usize| if col { vm[l + j * nu] } else { vm[j + l * ku].conj() };
    let tv = load_n::<F, F::N>(tau as u64, i32of(k)?, i32of(k)?, 1)?;
    let mut tm = load_n::<F, F::N>(t as u64, i32of(ldt)?, i32of(k)?, i32of(k)?)?;
    let ti = |i: usize, j: usize| i + j * ku;
    // v_j^H v_i over v_i's support: its unit entry at unit_i, then `range`
    let w = |j: usize, i: usize, unit_i: usize, range: std::ops::Range<usize>| {
        let mut s = x(j, unit_i).conj();
        for l in range {
            s = s + x(j, l).conj() * x(i, l);
        }
        s
    };
    if direct == DIRECT_FORWARD {
        for i in 0..ku {
            let tau_i = tv[i];
            if tau_i.abs1() == 0.0 {
                for j in 0..=i {
                    tm[ti(j, i)] = F::N::ZERO;
                }
                continue;
            }
            // T(0..i, i) = -tau(i) v_j^H v_i for j < i
            let mut z = vec![F::N::ZERO; i];
            for (j, zj) in z.iter_mut().enumerate() {
                *zj = F::N::ZERO - tau_i * w(j, i, i, i + 1..nu);
            }
            // T(0..i, i) = T(0..i, 0..i) z (upper triangular)
            for r in 0..i {
                let mut s = F::N::ZERO;
                for c in r..i {
                    s = s + tm[ti(r, c)] * z[c];
                }
                tm[ti(r, i)] = s;
            }
            tm[ti(i, i)] = tau_i;
        }
    } else {
        for i in (0..ku).rev() {
            let tau_i = tv[i];
            if tau_i.abs1() == 0.0 {
                for j in i..ku {
                    tm[ti(j, i)] = F::N::ZERO;
                }
                continue;
            }
            if i + 1 < ku {
                // reflector i's unit entry at n - k + i, its entries below zero
                let u = nu - ku + i;
                let mut z = vec![F::N::ZERO; ku - i - 1];
                for (q, zq) in z.iter_mut().enumerate() {
                    let j = i + 1 + q;
                    *zq = F::N::ZERO - tau_i * w(j, i, u, 0..u);
                }
                // T(i+1.., i) = T(i+1.., i+1..) z (lower triangular)
                for r in (i + 1..ku).rev() {
                    let mut s = F::N::ZERO;
                    for c in i + 1..=r {
                        s = s + tm[ti(r, c)] * z[c - i - 1];
                    }
                    tm[ti(r, i)] = s;
                }
            }
            tm[ti(i, i)] = tau_i;
        }
    }
    store_n::<F, F::N>(&tm, t as u64, i32of(ldt)?, i32of(k)?, i32of(k)?)
}

// ------------------------------------------------------------------------------------------------------- stedc

/// The eigenvalues (ascending) of the symmetric tridiagonal (d, e) and, with z, its eigenvectors (z: n x n identity
/// on entry, column-major; columns permuted with the values). Implicit QL with Wilkinson shifts; Err(i + 1) if
/// eigenvalue i did not converge
fn tql(d: &mut [f64], e: &mut [f64], mut z: Option<&mut [f64]>) -> Result<(), c_int> {
    let n = d.len();
    if n == 0 {
        return Ok(());
    }
    let mut e2 = vec![0.0; n];
    e2[..n - 1].copy_from_slice(&e[..n - 1]);
    let e = &mut e2;
    for l in 0..n {
        let mut iter = 0;
        loop {
            // the first negligible off-diagonal entry from l
            let mut m = l;
            while m + 1 < n {
                let dd = d[m].abs() + d[m + 1].abs();
                if e[m].abs() <= f64::EPSILON * dd {
                    break;
                }
                m += 1;
            }
            if m == l {
                break;
            }
            iter += 1;
            if iter > 30 * n {
                return Err(l as c_int + 1);
            }
            let mut g = (d[l + 1] - d[l]) / (2.0 * e[l]);
            let mut r = g.hypot(1.0);
            g = d[m] - d[l] + e[l] / (g + if g >= 0.0 { r.abs() } else { -r.abs() });
            let (mut s, mut c, mut p) = (1.0, 1.0, 0.0);
            let mut i = m;
            let mut underflow = false;
            while i > l {
                i -= 1;
                let f = s * e[i];
                let b = c * e[i];
                r = f.hypot(g);
                e[i + 1] = r;
                if r == 0.0 {
                    d[i + 1] -= p;
                    e[m] = 0.0;
                    underflow = true;
                    break;
                }
                s = f / r;
                c = g / r;
                g = d[i + 1] - p;
                r = (d[i] - g) * s + 2.0 * c * b;
                p = s * r;
                d[i + 1] = g + p;
                g = c * r - b;
                if let Some(z) = z.as_deref_mut() {
                    for k in 0..n {
                        let f = z[k + (i + 1) * n];
                        z[k + (i + 1) * n] = s * z[k + i * n] + c * f;
                        z[k + i * n] = c * z[k + i * n] - s * f;
                    }
                }
            }
            if underflow {
                continue;
            }
            d[l] -= p;
            e[l] = g;
            e[m] = 0.0;
        }
    }
    // ascending, vectors along
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| d[a].total_cmp(&d[b]));
    let dv: Vec<f64> = order.iter().map(|&i| d[i]).collect();
    d.copy_from_slice(&dv);
    if let Some(z) = z {
        let old = z.to_vec();
        for (j, &src) in order.iter().enumerate() {
            z[j * n..(j + 1) * n].copy_from_slice(&old[src * n..(src + 1) * n]);
        }
    }
    Ok(())
}

unsafe fn xstedc<F: Lap>(h: cusolverDnHandle_t, compz: c_int, n: i64, tde: c_int, d: *mut c_void, e: *mut c_void,
                         z: *mut c_void, ldz: i64, inf: *mut c_int) -> R {
    hd(h)?;
    if !matches!(compz, EIG_COMP_N | EIG_COMP_I | EIG_COMP_V) || n < 0 || (compz != EIG_COMP_N && ldz < n.max(1)) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    // D and E are of Z's real type
    let real = if F::E::P == "s" { CUDA_R_32F } else { CUDA_R_64F };
    if tde != real {
        return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
    }
    if n == 0 {
        return info(inf, 0);
    }
    let ni = i32of(n)?;
    let nu = n as usize;
    let (ld, ldv, sd, sv) = load_real(real, d as u64, e as u64, ni)?;
    let mut dv = ld;
    let mut ev = ldv;
    let mut q = if compz == EIG_COMP_N { None } else { Some(vec![0.0; nu * nu]) };
    if let Some(q) = q.as_mut() {
        for i in 0..nu {
            q[i + i * nu] = 1.0;
        }
    }
    let r = tql(&mut dv, &mut ev, q.as_deref_mut());
    if let Err(i) = r {
        return info(inf, i);
    }
    sd(&dv)?;
    sv(&vec![0.0; nu.saturating_sub(1)])?;
    if let Some(q) = q {
        let ldz = i32of(ldz)?;
        if compz == EIG_COMP_I {
            let qn: Vec<F::N> = q.iter().map(|&x| F::N::of_real(x)).collect();
            store_n::<F, F::N>(&qn, z as u64, ldz, ni, ni)?;
        } else {
            // Z := Z Q
            let zin = load_n::<F, F::N>(z as u64, ldz, ni, ni)?;
            let mut out = vec![F::N::ZERO; nu * nu];
            for j in 0..nu {
                for l in 0..nu {
                    let qlj = q[l + j * nu];
                    if qlj == 0.0 {
                        continue;
                    }
                    for i in 0..nu {
                        out[i + j * nu] = out[i + j * nu] + scale(qlj, zin[i + l * nu]);
                    }
                }
            }
            store_n::<F, F::N>(&out, z as u64, ldz, ni, ni)?;
        }
    }
    info(inf, 0)
}

type Writer = Box<dyn Fn(&[f64]) -> R>;

/// D (n) and E (n - 1) of the real type as f64, with writers back
unsafe fn load_real(ty: c_int, d: u64, e: u64, n: c_int) -> R<(Vec<f64>, Vec<f64>, Writer, Writer)> {
    let m = n - 1;
    let (ld, le) = if ty == CUDA_R_32F {
        (load::<Re<f32>>(d, n, n, 1)?, if m > 0 { load::<Re<f32>>(e, m, m, 1)? } else { vec![] })
    } else {
        (load::<Re<f64>>(d, n, n, 1)?, if m > 0 { load::<Re<f64>>(e, m, m, 1)? } else { vec![] })
    };
    let w = move |p: u64, len: c_int| -> Writer {
        Box::new(move |v: &[f64]| {
            if len <= 0 {
                return Ok(());
            }
            if ty == CUDA_R_32F { store::<Re<f32>>(v, p, len, len, 1) } else { store::<Re<f64>>(v, p, len, len, 1) }
        })
    };
    Ok((ld, le, w(d, n), w(e, m)))
}

entry! {
    fn cusolverDnXhetrf_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _uplo: c_int, n: i64, _ta: c_int,
                                   _a: *const c_void, _lda: i64, _ipiv: *const i64, _tc: c_int, dev: *mut usize,
                                   host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXhetrf(h: cusolverDnHandle_t, _p: cusolverDnParams_t, uplo: c_int, n: i64, ta: c_int, a: *mut c_void,
                        lda: i64, ipiv: *mut i64, tc: c_int, _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize,
                        inf: *mut c_int) {
        if tc != ta {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        by_field!(ta, xhetrf, h, uplo, n, a, lda, ipiv, inf)
    }
    fn cusolverDnXhetrs_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _uplo: c_int, n: i64, _nrhs: i64,
                                   _ta: c_int, _a: *const c_void, _lda: i64, _ipiv: *const i64, _tb: c_int,
                                   _b: *const c_void, _ldb: i64, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXhetrs(h: cusolverDnHandle_t, _p: cusolverDnParams_t, uplo: c_int, n: i64, nrhs: i64, ta: c_int,
                        a: *const c_void, lda: i64, ipiv: *const i64, tb: c_int, b: *mut c_void, ldb: i64,
                        _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        if tb != ta {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        by_field!(ta, xhetrs, h, uplo, n, nrhs, a, lda, ipiv, b, ldb, inf)
    }
    fn cusolverDnXlarft_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _direct: c_int, _storev: c_int,
                                   _n: i64, k: i64, _tv: c_int, _v: *const c_void, _ldv: i64, _ttau: c_int,
                                   _tau: *const c_void, _tt: c_int, _t: *const c_void, _ldt: i64, _tc: c_int,
                                   dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, k.max(1) as usize * 8)
    }
    fn cusolverDnXlarft(h: cusolverDnHandle_t, _p: cusolverDnParams_t, direct: c_int, storev: c_int, n: i64, k: i64,
                        tv: c_int, v: *const c_void, ldv: i64, ttau: c_int, tau: *const c_void, tt: c_int,
                        t: *mut c_void, ldt: i64, tc: c_int, _bd: *mut c_void, _sd: usize, _bh: *mut c_void,
                        _sh: usize) {
        if ttau != tv || tt != tv || tc != tv {
            return Err(CUSOLVER_STATUS_NOT_SUPPORTED);
        }
        by_field!(tv, xlarft, h, direct, storev, n, k, v, ldv, tau, t, ldt)
    }
    fn cusolverDnXstedc_bufferSize(h: cusolverDnHandle_t, _p: cusolverDnParams_t, _compz: c_int, n: i64, _tde: c_int,
                                   _d: *const c_void, _e: *const c_void, _tz: c_int, _z: *const c_void, _ldz: i64,
                                   _tc: c_int, dev: *mut usize, host: *mut usize) {
        hd(h)?;
        bytes(dev, host, n.max(1) as usize * 8)
    }
    fn cusolverDnXstedc(h: cusolverDnHandle_t, _p: cusolverDnParams_t, compz: c_int, n: i64, tde: c_int,
                        d: *mut c_void, e: *mut c_void, tz: c_int, z: *mut c_void, ldz: i64, _tc: c_int,
                        _bd: *mut c_void, _sd: usize, _bh: *mut c_void, _sh: usize, inf: *mut c_int) {
        by_field!(tz, xstedc, h, compz, n, tde, d, e, z, ldz, inf)
    }
}
