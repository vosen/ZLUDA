//! cuSOLVER's complex Hermitian eigenproblem and SVD: heevd, heevj, heevjBatched, gesvd, gesvdj, gesvdjBatched, their
//! buffer-size queries and the generic API's complex Xsyevd / Xgesvd. By the complex one-sided Jacobi (cjacobi: in
//! one workgroup when B and V fit its threadgroup memory, else by column blocks in device memory; cheevd 40:
//! 1187.6 -> 458.2 us). With `ZLUDA_SOLVER_CJ=0` through the real Jacobi routines (src/solver.rs) on the real
//! embedding [[Re, -Im], [Im, Re]] of twice the size: every eigenvalue (singular value) of the complex matrix
//! appears there twice, the real vector [x; y] of the complex vector z = x + iy beside the one of i z. Of each group
//! of (nearly) equal values the complex vectors are picked by Gram-Schmidt with pivoting (the most independent first)
//! on the host, half of the group's; vectors of distinct values are orthogonal already.

use super::*;

/// a complex number on the host
type C = [f64; 2];

/// x^H y
fn cdot(x: &[C], y: &[C]) -> C {
    let mut s = [0.0, 0.0];
    for (a, b) in x.iter().zip(y) {
        s[0] += a[0] * b[0] + a[1] * b[1];
        s[1] += a[0] * b[1] - a[1] * b[0];
    }
    s
}

/// y -= c x
fn csub(c: C, x: &[C], y: &mut [C]) {
    for (a, b) in x.iter().zip(y.iter_mut()) {
        b[0] -= c[0] * a[0] - c[1] * a[1];
        b[1] -= c[0] * a[1] + c[1] * a[0];
    }
}

fn norm2(x: &[C]) -> f64 {
    x.iter().map(|v| v[0] * v[0] + v[1] * v[1]).sum()
}

fn scaled(x: &[C], s: f64) -> Vec<C> {
    x.iter().map(|v| [v[0] * s, v[1] * s]).collect()
}

/// values of one group differ by at most this, relative to the largest
fn group_tol<T: Elem>() -> f64 {
    if T::P == "s" { 1e-3 } else { 1e-8 }
}

/// The half of the 2k candidates (complex vectors of the embedding's vectors, in the order of their values `vals`)
/// that spans their complex space: groups of values within `tol` of the previous one, with an even number of
/// vectors; in each, Gram-Schmidt picking the largest remainder each time, half of the group's. `mirror` (the left
/// singular vectors of the SVD) gets the same operations. Returns (value, vector, mirror's vector).
fn pick(vals: &[f64], mut cand: Vec<Vec<C>>, mut mirror: Option<Vec<Vec<C>>>, tol: f64)
        -> Vec<(f64, Vec<C>, Option<Vec<C>>)> {
    let total = vals.len();
    let mut out = Vec::with_capacity(total / 2);
    let mut s = 0;
    while s < total {
        let mut e = s + 1;
        while e < total && ((e - s) % 2 == 1 || (vals[e] - vals[e - 1]).abs() <= tol) {
            e += 1;
        }
        let mut left: Vec<usize> = (s..e).collect();
        for _ in 0..(e - s) / 2 {
            let mut best = 0;
            for p in 1..left.len() {
                if norm2(&cand[left[p]]) > norm2(&cand[left[best]]) {
                    best = p;
                }
            }
            let j = left.swap_remove(best);
            let r = 1.0 / norm2(&cand[j]).sqrt().max(1e-300);
            let q = scaled(&cand[j], r);
            let qm = mirror.as_ref().map(|m| scaled(&m[j], r));
            for &k in &left {
                let c = cdot(&q, &cand[k]);
                csub(c, &q, &mut cand[k]);
                if let (Some(m), Some(qm)) = (mirror.as_mut(), qm.as_ref()) {
                    csub(c, qm, &mut m[k]);
                }
            }
            out.push((vals[j], q, qm));
        }
        s = e;
    }
    out
}

/// Columns `given.len() .. cols` of an orthonormal basis of `rows`-vectors, and those of the first whose `given` is
/// false: Gram-Schmidt of unit vectors against the others
fn complete(u: &mut Vec<Vec<C>>, rows: usize, cols: usize, given: &[bool]) {
    u.resize(cols.max(u.len()), vec![[0.0, 0.0]; rows]);
    let mut have: Vec<usize> = (0..given.len().min(cols)).filter(|&j| given[j]).collect();
    let mut unit = 0;
    for j in 0..cols {
        if j < given.len() && given[j] {
            continue;
        }
        while unit < 2 * rows {
            let mut x = vec![[0.0, 0.0]; rows];
            x[unit % rows] = [1.0, 0.0];
            unit += 1;
            for _ in 0..2 {
                for &h in &have {
                    let c = cdot(&u[h], &x);
                    csub(c, &u[h].clone(), &mut x);
                }
            }
            let nrm = norm2(&x).sqrt();
            if nrm > 1e-8 {
                u[j] = scaled(&x, 1.0 / nrm);
                have.push(j);
                break;
            }
        }
    }
    u.truncate(cols);
}

/// the m x n complex matrix at a (leading dimension lda)
unsafe fn load_c<T: CElem>(a: u64, lda: c_int, m: usize, n: usize) -> R<Vec<C>> {
    let mut v = Vec::with_capacity(m * n);
    for j in 0..n {
        let col: Vec<T> = read_slice(ca::<T>(a, lda, 0, j as c_int), 2 * m).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        v.extend((0..m).map(|i| [col[2 * i].to_f64(), col[2 * i + 1].to_f64()]));
    }
    Ok(v)
}

/// columns (each `rows` long) to the matrix at a; conj: their conjugates as rows instead (V^H)
unsafe fn store_c<T: CElem>(cols: &[Vec<C>], rows: usize, a: u64, lda: c_int, conj: bool) -> R {
    let (outr, outc) = if conj { (cols.len(), rows) } else { (rows, cols.len()) };
    for j in 0..outc {
        let col: Vec<T> = (0..outr)
            .flat_map(|i| {
                let v = if conj { [cols[i][j][0], -cols[i][j][1]] } else { cols[j][i] };
                [T::from_f64(v[0]), T::from_f64(v[1])]
            })
            .collect();
        write_slice(ca::<T>(a, lda, 0, j as c_int), &col).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    }
    Ok(())
}

unsafe fn store_real<T: Elem>(v: &[f64], p: u64) -> R {
    let t: Vec<T> = v.iter().map(|&x| T::from_f64(x)).collect();
    write_slice(p, &t).ok_or(CUSOLVER_STATUS_INVALID_VALUE)
}

// ------------------------------------------------------------------------------------------ eigenproblem

/// The complex one-sided Jacobi on the device: B (m x n complex, interleaved, column-major) := B V with orthogonal
/// columns, V (n x n; withv) unitary. In one workgroup if B and V fit its threadgroup memory (solver/gen_kernels.py
/// {p}cjsmall: every sweep in one launch), else by round-robin rounds of column blocks in device memory
/// ({p}cjblock, a workgroup per block pair, nb = 8 columns up to 256, 16 beyond). Returns (B, V, the sweeps done),
/// or None with `ZLUDA_SOLVER_CJ=0` (the real Jacobi on the embedding then). A quarter of the work of the real
/// Jacobi on the embedding of twice the size, and no grouping of the embedding's doubled values on the host
unsafe fn cjacobi<T: CElem>(m: usize, n: usize, b: &[T], withv: bool, o: &JOpts) -> R<Option<(Vec<T>, Vec<T>, c_int)>> {
    let cap = if T::P == "s" { 7936 } else { 3968 };
    let off = std::env::var("ZLUDA_SOLVER_CJ").map(|v| v == "0").unwrap_or(false);
    if off || n == 0 {
        return Ok(None);
    }
    let nn = (n + (n & 1)) as c_int;
    let eps = if T::P == "s" { f32::EPSILON as f64 } else { f64::EPSILON };
    let tolv = T::from_f64((2.0 * eps * (m as f64).sqrt().max(4.0)).max(o.tol));
    let tol = || crate::agx::Arg::Value(tolv.bytes());
    let maxsw = o.max_sweeps.clamp(1, 1000);
    let sz = std::mem::size_of::<T>() as u64;
    let bt = Tmp::with(b).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    let flag = tmp(4)?;
    // the register-only variants when B's and V's columns fit 32 or 64 rows (ZLUDA_SOLVER_CJF=0: the base kernels)
    let rows = m.max(n);
    let fit = std::env::var("ZLUDA_SOLVER_CJF").map(|v| v != "0").unwrap_or(true);
    let (mi, ni) = (m as c_int, n as c_int);
    let small = std::env::var("ZLUDA_SOLVER_JSMALL").map(|v| v != "0").unwrap_or(true);
    // V's space is kept without withv too: the rotations load V's columns before they know whether to rotate
    // (V in device memory and B in threadgroup memory lost to the blocks: cheevd 48 727.4 us against 545.9)
    let (vt, sweeps) = if small && 2 * (m + n) * n <= cap {
        let vt = tmp((2 * n * n) as u64 * sz)?;
        let name = match rows {
            _ if !fit => format!("{}cjsmall", T::P),
            0..=32 => format!("{}cjsmallf1", T::P),
            33..=64 => format!("{}cjsmallf2", T::P),
            _ => format!("{}cjsmall", T::P),
        };
        klaunch(&name, 1, groups(&name, nn / 2), &[
            i32a(mi), i32a(ni), i32a(nn), ptr(bt.0), ptr(vt.0), i32a(withv as i32), tol(), i32a(maxsw), ptr(flag.0),
        ])?;
        (vt, read::<i32>(flag.0).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?)
    } else {
        let mut id = vec![T::from_f64(0.0); 2 * n * n];
        for j in 0..n {
            id[2 * (j + j * n)] = T::from_f64(1.0);
        }
        let vt = Tmp::with(&id).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
        let jb: c_int = std::env::var("ZLUDA_SOLVER_JB").ok().and_then(|v| v.parse().ok())
            .unwrap_or(if n <= 256 { 8 } else { 16 });
        let nblk = (ni + jb - 1) / jb;
        let nblk = (nblk + (nblk & 1)).max(2);
        // register-only variants for columns of up to 64 and 128 rows, where their registers allow a SIMD group a pair
        let v = match rows {
            _ if !fit => "",
            0..=64 => "f2",
            65..=128 => "f4",
            _ => "",
        };
        let name = format!("{}cjblock{v}", T::P);
        let name = if LIB.max_block(&name) >= jb.clamp(1, 32) as u32 * 32 { name } else { format!("{}cjblock", T::P) };
        let mut done = 0;
        for _ in 0..maxsw {
            done += 1;
            write(flag.0, 0i32).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
            for rnd in 0..nblk - 1 {
                klaunch(&name, (nblk / 2) as u32, groups(&name, jb), &[
                    i32a(mi), i32a(ni), i32a(jb), i32a(nblk), i32a(rnd), ptr(bt.0), i32a(mi), ptr(vt.0), i32a(ni),
                    i32a(withv as i32), tol(), ptr(flag.0),
                ])?;
            }
            if read::<i32>(flag.0).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)? == 0 {
                break;
            }
        }
        (vt, done)
    };
    let bo: Vec<T> = read_slice(bt.0, 2 * m * n).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    let vo: Vec<T> = if withv { read_slice(vt.0, 2 * n * n).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)? } else { vec![] };
    Ok(Some((bo, vo, sweeps)))
}

/// column j (`rows` long) of an interleaved complex matrix on the host
fn ccol<T: Elem>(x: &[T], rows: usize, j: usize) -> Vec<C> {
    (0..rows).map(|i| [x[2 * (i + j * rows)].to_f64(), x[2 * (i + j * rows) + 1].to_f64()]).collect()
}

/// heev by the complex Jacobi on B = A + s I (s = the largest column sum of |A|, B positive semidefinite) unless
/// it is off: V's columns are the eigenvectors and (B = (A + s I) V) lambda_j = Re(v_j^H b_j) - s. Ok(false) if not
unsafe fn heev_native<T: CElem>(jobz: c_int, uplo: c_int, nu: usize, a: u64, lda: c_int, w: u64, o: &mut JOpts)
                                -> R<bool> {
    let mut h = vec![[0.0f64; 2]; nu * nu];
    for j in 0..nu {
        let col: Vec<T> = read_slice(ca::<T>(a, lda, 0, j as c_int), 2 * nu).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        for i in 0..nu {
            if (uplo == LOWER && i < j) || (uplo == UPPER && i > j) {
                continue;
            }
            let v = [col[2 * i].to_f64(), if i == j { 0.0 } else { col[2 * i + 1].to_f64() }];
            h[i + j * nu] = v;
            h[j + i * nu] = [v[0], -v[1]];
        }
    }
    let shift = (0..nu)
        .map(|j| (0..nu).map(|i| { let v = h[i + j * nu]; v[0].hypot(v[1]) }).sum::<f64>())
        .fold(0.0, f64::max);
    let mut b = Vec::with_capacity(2 * nu * nu);
    for (e, v) in h.iter().enumerate() {
        let d = if e % nu == e / nu { shift } else { 0.0 };
        b.push(T::from_f64(v[0] + d));
        b.push(T::from_f64(v[1]));
    }
    let Some((bo, vo, sw)) = cjacobi::<T>(nu, nu, &b, true, o)? else { return Ok(false) };
    o.sweeps = sw;
    let (bc, vc): (Vec<Vec<C>>, Vec<Vec<C>>) = (0..nu).map(|j| (ccol(&bo, nu, j), ccol(&vo, nu, j))).unzip();
    let lam: Vec<f64> = (0..nu).map(|j| cdot(&vc[j], &bc[j])[0] - shift).collect();
    let idx = order(&lam, false);
    store_real::<T>(&idx.iter().map(|&i| lam[i as usize]).collect::<Vec<_>>(), w)?;
    if jobz == 1 {
        // |A V - V L|_F = |B - V (L + s)|_F
        let mut r = 0.0;
        for j in 0..nu {
            let l = lam[j] + shift;
            for (x, y) in bc[j].iter().zip(&vc[j]) {
                r += (x[0] - l * y[0]).powi(2) + (x[1] - l * y[1]).powi(2);
            }
        }
        o.residual = r.sqrt();
        let vecs: Vec<Vec<C>> = idx.iter().map(|&i| vc[i as usize].clone()).collect();
        store_c::<T>(&vecs, nu, a, lda, false)?;
    }
    Ok(true)
}

/// The Hermitian eigenproblem of A's `uplo` triangle (the diagonal's imaginary parts ignored): W ascending (real),
/// with jobz the eigenvectors in A. o: the Jacobi options, the sweeps and residual of the embedding's
pub(in crate::solver) unsafe fn heev<T: CElem>(bh: cublasHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: u64, lda: c_int, w: u64,
                         o: &mut JOpts) -> R {
    if !matches!(jobz, 0 | 1) || !matches!(uplo, LOWER | UPPER) || n < 0 || lda < n.max(1) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    o.sweeps = 0;
    o.residual = 0.0;
    if n == 0 {
        return Ok(());
    }
    let nu = n as usize;
    if heev_native::<T>(jobz, uplo, nu, a, lda, w, o)? {
        return Ok(());
    }
    let m2 = 2 * nu;
    let zero = T::from_f64(0.0);
    let mut e = vec![zero; m2 * m2];
    for j in 0..nu {
        let col: Vec<T> = read_slice(ca::<T>(a, lda, 0, j as c_int), 2 * nu).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        for i in 0..nu {
            if (uplo == LOWER && i < j) || (uplo == UPPER && i > j) {
                continue;
            }
            // H(i, j) = re + i im, H(j, i) its conjugate: E = [[Re, -Im], [Im, Re]]
            let re = col[2 * i];
            let im = if i == j { 0.0 } else { col[2 * i + 1].to_f64() };
            let (pi, ni) = (T::from_f64(im), T::from_f64(-im));
            for (r, c, v) in [(i, j, re), (j, i, re), (nu + i, nu + j, re), (nu + j, nu + i, re), (nu + i, j, pi),
                              (j, nu + i, pi), (nu + j, i, ni), (i, nu + j, ni)] {
                e[r + c * m2] = v;
            }
        }
    }
    let et = Tmp::with(&e).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    let wt = tmp((m2 * std::mem::size_of::<T>()) as u64)?;
    syevd_opts::<T>(bh, jobz, LOWER, 2 * n, et.0 as *mut T, 2 * n, wt.0 as *mut T, o)?;
    // |E V - V L|_F counts each complex residual twice
    o.residual /= std::f64::consts::SQRT_2;
    let w2: Vec<f64> = read_slice::<T>(wt.0, m2).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?.iter().map(|x| x.to_f64()).collect();
    if jobz == 0 {
        let wv: Vec<f64> = (0..nu).map(|i| 0.5 * (w2[2 * i] + w2[2 * i + 1])).collect();
        return store_real::<T>(&wv, w);
    }
    let ev: Vec<T> = read_slice(et.0, m2 * m2).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    let cand: Vec<Vec<C>> = (0..m2)
        .map(|j| (0..nu).map(|i| [ev[i + j * m2].to_f64(), ev[nu + i + j * m2].to_f64()]).collect())
        .collect();
    let scale = w2.iter().fold(0.0f64, |s, x| s.max(x.abs()));
    let mut got = pick(&w2, cand, None, scale * group_tol::<T>());
    got.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
    store_real::<T>(&got.iter().map(|g| g.0).collect::<Vec<_>>(), w)?;
    let vecs: Vec<Vec<C>> = got.into_iter().map(|g| g.1).collect();
    store_c::<T>(&vecs, nu, a, lda, false)
}

pub(in crate::solver) unsafe fn syevd_entry<T: CElem>(h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int,
                                                      a: *mut c_void, lda: c_int, w: *mut c_void, inf: *mut c_int) -> R {
    heev::<T>(hd(h)?.bh(), jobz, uplo, n, a as u64, lda, w as u64, &mut JOpts::default())?;
    info(inf, 0)
}

pub(in crate::solver) unsafe fn heevj_entry<T: CElem>(h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: *mut c_void, lda: c_int,
                                w: *mut c_void, inf: *mut c_int, p: jacobiInfo_t, batch: c_int) -> R {
    let h = hd(h)?;
    if batch < 0 || n < 0 || lda < 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mut o = jo(p);
    let sz = std::mem::size_of::<T>() as u64;
    for i in 0..batch as u64 {
        let ai = a as u64 + i * (lda * n) as u64 * 2 * sz;
        let wi = w as u64 + i * n as u64 * sz;
        heev::<T>(h.bh(), jobz, uplo, n, ai, lda, wi, &mut o)?;
        info(if inf.is_null() { inf } else { inf.add(i as usize) }, 0)?;
    }
    jo_store(p, o);
    Ok(())
}

// -------------------------------------------------------------------------------------------------- SVD

/// M (m x n, on the host) = U S V^H over k = min(m, n): S descending, with vecs U (m x k) and V (n x k) and which
/// columns of U have a direction (S above the rounding floor; the others are to be completed)
unsafe fn csvd<T: CElem>(h: &mut Handle, m: usize, n: usize, mat: &[C], vecs: bool, o: &mut JOpts)
                         -> R<(Vec<f64>, Vec<Vec<C>>, Vec<Vec<C>>, Vec<bool>)> {
    if m < n {
        // M^H = V S U^H
        let mut mh = vec![[0.0, 0.0]; m * n];
        for j in 0..n {
            for i in 0..m {
                let v = mat[i + j * m];
                mh[j + i * n] = [v[0], -v[1]];
            }
        }
        let (s, u, v, given) = csvd::<T>(h, n, m, &mh, vecs, o)?;
        // V's columns always have a direction; U's (the former V) too
        let _ = given;
        return Ok((s, v, u, vec![true; m]));
    }
    if let Some(got) = csvd_native::<T>(m, n, mat, vecs, o)? {
        return Ok(got);
    }
    let (r, c) = (2 * m, 2 * n);
    let zero = T::from_f64(0.0);
    let mut e = vec![zero; r * c];
    for j in 0..n {
        for i in 0..m {
            let [re, im] = mat[i + j * m];
            let (re, im, nim) = (T::from_f64(re), T::from_f64(im), T::from_f64(-im));
            e[i + j * r] = re;
            e[m + i + (n + j) * r] = re;
            e[m + i + j * r] = im;
            e[i + (n + j) * r] = nim;
        }
    }
    let sz = std::mem::size_of::<T>() as u64;
    let et = Tmp::with(&e).map_err(|_| CUSOLVER_STATUS_ALLOC_FAILED)?;
    let st = tmp(c as u64 * sz)?;
    let (ut, vt) = if vecs { (Some(tmp((r * c) as u64 * sz)?), Some(tmp((c * c) as u64 * sz)?)) } else { (None, None) };
    let nul = 0u64;
    let (jo, ldu, ldv) = if vecs { (b'S', r as c_int, c as c_int) } else { (b'N', 1, 1) };
    gesvd_opts::<T>(h, jo as c_char, if vecs { b'A' } else { b'N' } as c_char, r as c_int, c as c_int, et.0 as *mut T,
                    r as c_int, st.0 as *mut T, ut.as_ref().map_or(nul, |t| t.0) as *mut T, ldu,
                    vt.as_ref().map_or(nul, |t| t.0) as *mut T, ldv, o)?;
    let s2: Vec<f64> = read_slice::<T>(st.0, c).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?.iter().map(|x| x.to_f64()).collect();
    if !vecs {
        return Ok(((0..n).map(|i| 0.5 * (s2[2 * i] + s2[2 * i + 1])).collect(), vec![], vec![], vec![]));
    }
    let uu: Vec<T> = read_slice(ut.unwrap().0, r * c).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    let vv: Vec<T> = read_slice(vt.unwrap().0, c * c).ok_or(CUSOLVER_STATUS_INTERNAL_ERROR)?;
    // V^T's row j is the embedding's v_j
    let vc: Vec<Vec<C>> = (0..c).map(|j| (0..n).map(|i| [vv[j + i * c].to_f64(), vv[j + (n + i) * c].to_f64()]).collect())
        .collect();
    let uc: Vec<Vec<C>> = (0..c).map(|j| (0..m).map(|i| [uu[i + j * r].to_f64(), uu[m + i + j * r].to_f64()]).collect())
        .collect();
    let smax = s2.iter().fold(0.0f64, |s, x| s.max(*x));
    let mut got = pick(&s2, vc, Some(uc), smax * group_tol::<T>());
    got.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal));
    let eps = if T::P == "s" { f32::EPSILON as f64 } else { f64::EPSILON };
    let floor = smax * eps * r as f64;
    let mut s = Vec::with_capacity(n);
    let (mut u, mut v, mut given) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
    for (sv, q, qm) in got {
        let g = sv > floor && sv > 0.0;
        let mut p = qm.unwrap();
        if g {
            let nr = norm2(&p).sqrt();
            p = scaled(&p, 1.0 / nr.max(1e-300));
        }
        s.push(sv);
        v.push(q);
        u.push(p);
        given.push(g);
    }
    Ok((s, u, v, given))
}

/// csvd (m >= n) by the complex Jacobi on B = M unless it is off: B V's columns are U S, so s_j = |b_j|, u_j = b_j / s_j
unsafe fn csvd_native<T: CElem>(m: usize, n: usize, mat: &[C], vecs: bool, o: &mut JOpts)
                                -> R<Option<(Vec<f64>, Vec<Vec<C>>, Vec<Vec<C>>, Vec<bool>)>> {
    let b: Vec<T> = mat.iter().flat_map(|v| [T::from_f64(v[0]), T::from_f64(v[1])]).collect();
    let Some((bo, vo, sw)) = cjacobi::<T>(m, n, &b, vecs, o)? else { return Ok(None) };
    o.sweeps = sw;
    let bc: Vec<Vec<C>> = (0..n).map(|j| ccol(&bo, m, j)).collect();
    let sv: Vec<f64> = bc.iter().map(|c| norm2(c).sqrt()).collect();
    let idx = order(&sv, true);
    let s: Vec<f64> = idx.iter().map(|&i| sv[i as usize]).collect();
    if !vecs {
        return Ok(Some((s, vec![], vec![], vec![])));
    }
    let eps = if T::P == "s" { f32::EPSILON as f64 } else { f64::EPSILON };
    let floor = s.first().copied().unwrap_or(0.0) * eps * m as f64;
    let mut u = Vec::with_capacity(n);
    let mut v = Vec::with_capacity(n);
    let mut given = Vec::with_capacity(n);
    for &i in &idx {
        let (i, sj) = (i as usize, sv[i as usize]);
        let g = sj > floor && sj > 0.0;
        u.push(if g { scaled(&bc[i], 1.0 / sj) } else { bc[i].clone() });
        v.push(ccol(&vo, n, i));
        given.push(g);
    }
    Ok(Some((s, u, v, given)))
}

/// gesvd: m >= n, U per jobu (A: m x m, S: m x n, O: in A, N: none), V^H per jobvt (A / S: n x n, O: in A)
unsafe fn gesvd<T: CElem>(h: &mut Handle, jobu: c_char, jobvt: c_char, m: c_int, n: c_int, a: u64, lda: c_int, s: u64,
                          u: u64, ldu: c_int, vt: u64, ldvt: c_int) -> R {
    let (ju, jv) = (jobu as u8, jobvt as u8);
    if !b"ASON".contains(&ju) || !b"ASON".contains(&jv) || (ju == b'O' && jv == b'O') || m < n || n < 0
        || lda < m.max(1) || (matches!(ju, b'A' | b'S') && ldu < m.max(1)) || (matches!(jv, b'A' | b'S') && ldvt < n.max(1))
    {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let (mu, nu) = (m as usize, n as usize);
    let mat = load_c::<T>(a, lda, mu, nu)?;
    let (sv, mut uu, vv, given) = csvd::<T>(h, mu, nu, &mat, ju != b'N' || jv != b'N', &mut JOpts::default())?;
    store_real::<T>(&sv, s)?;
    if ju != b'N' {
        complete(&mut uu, mu, if ju == b'A' { mu } else { nu }, &given);
        let (dst, ldd) = if ju == b'O' { (a, lda) } else { (u, ldu) };
        store_c::<T>(&uu, mu, dst, ldd, false)?;
    }
    match jv {
        b'A' | b'S' => store_c::<T>(&vv, nu, vt, ldvt, true),
        b'O' => store_c::<T>(&vv, nu, a, lda, true),
        _ => Ok(()),
    }
}

unsafe fn gesvd_entry<T: CElem>(h: cusolverDnHandle_t, jobu: c_char, jobvt: c_char, m: c_int, n: c_int, a: *mut c_void,
                                lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, vt: *mut c_void, ldvt: c_int,
                                inf: *mut c_int) -> R {
    gesvd::<T>(hd(h)?, jobu, jobvt, m, n, a as u64, lda, s as u64, u as u64, ldu, vt as u64, ldvt)?;
    info(inf, 0)
}

/// cusolverDnXgesvd's complex form (S real)
pub(in crate::solver) unsafe fn xgesvd<T: CElem>(h: cusolverDnHandle_t, jobu: c_char, jobvt: c_char, m: i64, n: i64,
                                                 a: *mut c_void, lda: i64, s: *mut c_void, u: *mut c_void, ldu: i64,
                                                 vt: *mut c_void, ldvt: i64, inf: *mut c_int) -> R {
    let (m, n, lda, ldu, ldvt) = (i32of(m)?, i32of(n)?, i32of(lda)?, i32of(ldu)?, i32of(ldvt)?);
    gesvd_entry::<T>(h, jobu, jobvt, m, n, a, lda, s, u, ldu, vt, ldvt, inf)
}

/// gesvdj: A = U S V^H for any m x n, V not transposed; econ: U m x k, V n x k, else full; with vectors the residual
/// |A - U S V^H|_F
pub(in crate::solver) unsafe fn gesvdj<T: CElem>(h: &mut Handle, jobz: c_int, econ: bool, m: c_int, n: c_int, a: u64, lda: c_int, s: u64,
                           u: u64, ldu: c_int, v: u64, ldv: c_int, o: &mut JOpts) -> R {
    if !matches!(jobz, 0 | 1) || m < 0 || n < 0 || lda < m.max(1) || (jobz == 1 && (ldu < m.max(1) || ldv < n.max(1))) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    o.sweeps = 0;
    o.residual = 0.0;
    let (mu, nu) = (m as usize, n as usize);
    let k = mu.min(nu);
    if k == 0 {
        return Ok(());
    }
    let mat = load_c::<T>(a, lda, mu, nu)?;
    let (sv, mut uu, mut vv, given) = csvd::<T>(h, mu, nu, &mat, jobz == 1, o)?;
    store_real::<T>(&sv, s)?;
    if jobz == 1 {
        // A - U S V^H over the k triplets
        let mut r = 0.0;
        for j in 0..nu {
            for i in 0..mu {
                let mut x = mat[i + j * mu];
                for t in 0..k {
                    let (p, q) = (uu[t][i], vv[t][j]);
                    // u_i s conj(v_j)
                    x[0] -= sv[t] * (p[0] * q[0] + p[1] * q[1]);
                    x[1] -= sv[t] * (p[1] * q[0] - p[0] * q[1]);
                }
                r += x[0] * x[0] + x[1] * x[1];
            }
        }
        o.residual = r.sqrt();
        complete(&mut uu, mu, if econ { k } else { mu }, &given);
        complete(&mut vv, nu, if econ { k } else { nu }, &vec![true; k]);
        store_c::<T>(&uu, mu, u, ldu, false)?;
        store_c::<T>(&vv, nu, v, ldv, false)?;
    }
    Ok(())
}

unsafe fn gesvdj_entry<T: CElem>(h: cusolverDnHandle_t, jobz: c_int, econ: c_int, m: c_int, n: c_int, a: *mut c_void,
                                 lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, v: *mut c_void, ldv: c_int,
                                 inf: *mut c_int, p: jacobiInfo_t) -> R {
    let mut o = jo(p);
    gesvdj::<T>(hd(h)?, jobz, econ != 0, m, n, a as u64, lda, s as u64, u as u64, ldu, v as u64, ldv, &mut o)?;
    jo_store(p, o);
    info(inf, 0)
}

/// gesvdjBatched: full U (m x m) and V (n x n) of each A (lda n apart), S min(m, n) apart, U ldu m, V ldv n
unsafe fn gesvdj_batched<T: CElem>(h: cusolverDnHandle_t, jobz: c_int, m: c_int, n: c_int, a: *mut c_void, lda: c_int,
                                   s: *mut c_void, u: *mut c_void, ldu: c_int, v: *mut c_void, ldv: c_int,
                                   inf: *mut c_int, p: jacobiInfo_t, batch: c_int) -> R {
    let h = hd(h)?;
    if batch < 0 || m < 0 || n < 0 || lda < 0 || ldu < 0 || ldv < 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let mut o = jo(p);
    let sz = std::mem::size_of::<T>() as u64;
    let (m_, n_) = (m as u64, n as u64);
    for i in 0..batch as u64 {
        let ai = a as u64 + i * lda as u64 * n_ * 2 * sz;
        let si = s as u64 + i * m_.min(n_) * sz;
        let (ui, vi) = if jobz == 1 {
            (u as u64 + i * ldu as u64 * m_ * 2 * sz, v as u64 + i * ldv as u64 * n_ * 2 * sz)
        } else {
            (u as u64, v as u64)
        };
        gesvdj::<T>(h, jobz, false, m, n, ai, lda, si, ui, ldu, vi, ldv, &mut o)?;
        info(if inf.is_null() { inf } else { inf.add(i as usize) }, 0)?;
    }
    jo_store(p, o);
    Ok(())
}

cz! {
    cusolverDnCheevd_bufferSize cusolverDnZheevd_bufferSize (h: cusolverDnHandle_t, _jobz: c_int, _uplo: c_int,
        n: c_int, _a: *const c_void, _lda: c_int, _w: *const c_void, lwk: *mut c_int) => lw_typed(h, n, lwk);
    cusolverDnCheevd cusolverDnZheevd (h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: *mut c_void,
        lda: c_int, w: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int)
        => syevd_entry(h, jobz, uplo, n, a, lda, w, inf);
    cusolverDnCheevj_bufferSize cusolverDnZheevj_bufferSize (h: cusolverDnHandle_t, _jobz: c_int, _uplo: c_int,
        n: c_int, _a: *const c_void, _lda: c_int, _w: *const c_void, lwk: *mut c_int, _p: jacobiInfo_t)
        => lw_typed(h, n, lwk);
    cusolverDnCheevj cusolverDnZheevj (h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int, a: *mut c_void,
        lda: c_int, w: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int, p: jacobiInfo_t)
        => heevj_entry(h, jobz, uplo, n, a, lda, w, inf, p, 1);
    cusolverDnCheevjBatched_bufferSize cusolverDnZheevjBatched_bufferSize (h: cusolverDnHandle_t, _jobz: c_int,
        _uplo: c_int, n: c_int, _a: *const c_void, _lda: c_int, _w: *const c_void, lwk: *mut c_int, _p: jacobiInfo_t,
        _batch: c_int) => lw_typed(h, n, lwk);
    cusolverDnCheevjBatched cusolverDnZheevjBatched (h: cusolverDnHandle_t, jobz: c_int, uplo: c_int, n: c_int,
        a: *mut c_void, lda: c_int, w: *mut c_void, _work: *mut c_void, _lwork: c_int, inf: *mut c_int,
        p: jacobiInfo_t, batch: c_int) => heevj_entry(h, jobz, uplo, n, a, lda, w, inf, p, batch);
    cusolverDnCgesvd_bufferSize cusolverDnZgesvd_bufferSize (h: cusolverDnHandle_t, m: c_int, n: c_int,
        lwk: *mut c_int) => lw2(h, m, n, lwk);
    cusolverDnCgesvd cusolverDnZgesvd (h: cusolverDnHandle_t, jobu: c_char, jobvt: c_char, m: c_int, n: c_int,
        a: *mut c_void, lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, vt: *mut c_void, ldvt: c_int,
        _work: *mut c_void, _lwork: c_int, _rwork: *mut c_void, inf: *mut c_int)
        => gesvd_entry(h, jobu, jobvt, m, n, a, lda, s, u, ldu, vt, ldvt, inf);
    cusolverDnCgesvdj_bufferSize cusolverDnZgesvdj_bufferSize (h: cusolverDnHandle_t, _jobz: c_int, _econ: c_int,
        m: c_int, n: c_int, _a: *const c_void, _lda: c_int, _s: *const c_void, _u: *const c_void, _ldu: c_int,
        _v: *const c_void, _ldv: c_int, lwk: *mut c_int, _p: jacobiInfo_t) => lw2(h, m, n, lwk);
    cusolverDnCgesvdj cusolverDnZgesvdj (h: cusolverDnHandle_t, jobz: c_int, econ: c_int, m: c_int, n: c_int,
        a: *mut c_void, lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, v: *mut c_void, ldv: c_int,
        _work: *mut c_void, _lwork: c_int, inf: *mut c_int, p: jacobiInfo_t)
        => gesvdj_entry(h, jobz, econ, m, n, a, lda, s, u, ldu, v, ldv, inf, p);
    cusolverDnCgesvdjBatched_bufferSize cusolverDnZgesvdjBatched_bufferSize (h: cusolverDnHandle_t, _jobz: c_int,
        m: c_int, n: c_int, _a: *const c_void, _lda: c_int, _s: *const c_void, _u: *const c_void, _ldu: c_int,
        _v: *const c_void, _ldv: c_int, lwk: *mut c_int, _p: jacobiInfo_t, _batch: c_int) => lw2(h, m, n, lwk);
    cusolverDnCgesvdjBatched cusolverDnZgesvdjBatched (h: cusolverDnHandle_t, jobz: c_int, m: c_int, n: c_int,
        a: *mut c_void, lda: c_int, s: *mut c_void, u: *mut c_void, ldu: c_int, v: *mut c_void, ldv: c_int,
        _work: *mut c_void, _lwork: c_int, inf: *mut c_int, p: jacobiInfo_t, batch: c_int)
        => gesvdj_batched(h, jobz, m, n, a, lda, s, u, ldu, v, ldv, inf, p, batch);
}
