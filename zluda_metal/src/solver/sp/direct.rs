//! Sparse direct factorizations for csrlsvqr / csrlsvchol / csrlsvlu (device and Host forms) of matrices above
//! `SPARSE_MIN` rows, so that memory and time follow the factors' fill instead of m^2 and m^3:
//!
//! * the fill-reducing ordering is sp/more.rs's nested dissection (level-structure separators, minimum degree on
//!   small parts) or approximate minimum degree, whichever gives the cheaper Cholesky factor of the graph, of
//!   A + A^T (Cholesky, LU) or of A^T A (QR; A + A^T when A^T A would be large): nested dissection for grids,
//!   minimum degree for irregular matrices
//! * LU: left-looking (Gilbert and Peierls: a sparse triangular solve per column, its pattern by depth-first search
//!   on L's graph) with partial pivoting, A Q = P^T L U, while the factors are sparse; the trailing columns where
//!   the symbolic estimate says they are dense are reduced by the sparse part and finished by a blocked dense LU.
//!   A random 8000 x 8000 at 5 per row: 80 s with nested dissection alone, 41 with minimum degree, 3.2 with the
//!   dense tail, 1.2 with its trailing updates on four threads (SuperLU 5.2 with its best ordering); a 30^3 grid
//!   8.4 -> 5.9
//! * Cholesky: up-looking, one row of L per step from the elimination tree's reach (P A P^T = L L^H, from A's lower
//!   triangle as the dense routine)
//! * QR: Givens rotations row by row (George and Heath): R's structure first (that of the Cholesky factor of
//!   (A Q)^T A Q, from its elimination tree, found from A Q without forming the product), then each row of A Q,
//!   with its entry of b, is rotated into the rows of R in turn; Q is never formed, x = Q R^-1 (Q^H b). Where R's
//!   structure turns dense (as LU's tail), the rows reaching it are stacked and finished by one blocked dense
//!   Householder QR (ZLUDA_SPQR_DENSE=0 disables): the random 8000 x 8000 89 s -> 11.4, a 30^3 grid 18.6 -> 13.9
//! * the dense tails' trailing updates are spread over the machine's threads (at most 8) by columns
//!
//! A pivot at or below tol (or a matrix that is not positive definite for Cholesky) returns `Err(step)` and the
//! caller repeats the dense routine, which reports the singularity in the matrix's own column order; the steps
//! here are in the permuted order.

use super::*;

/// Matrices with at most this many rows use the dense routines
pub(super) const SPARSE_MIN: usize = 32;

/// A CSR matrix read once: (row offsets, column indices, values), duplicates still separate
pub(super) struct Csr<N> {
    pub(super) n: usize,
    pub(super) rp: Vec<usize>,
    pub(super) ci: Vec<usize>,
    pub(super) v: Vec<N>,
}

fn inverse(p: &[usize]) -> Vec<usize> {
    let mut q = vec![0; p.len()];
    for (k, &i) in p.iter().enumerate() {
        q[i] = k;
    }
    q
}

/// The columns of a matrix given as (row, column, value) triples, sorted by row with duplicates summed and exact
/// zeros kept (they are structure)
fn columns<N: Sc>(n: usize, trip: impl Iterator<Item = (usize, usize, N)>) -> Vec<Vec<(usize, N)>> {
    let mut cols: Vec<Vec<(usize, N)>> = vec![Vec::new(); n];
    for (i, j, v) in trip {
        cols[j].push((i, v));
    }
    for c in cols.iter_mut() {
        c.sort_by_key(|e| e.0);
        let mut out: Vec<(usize, N)> = Vec::with_capacity(c.len());
        for &(i, v) in c.iter() {
            match out.last_mut() {
                Some(l) if l.0 == i => l.1 = l.1 + v,
                _ => out.push((i, v)),
            }
        }
        *c = out;
    }
    cols
}

// ---------------------------------------------------------------------------------------------------- Cholesky

/// P A P^T = L L^H: P the order (p[k] the row of A at step k), L by columns below its diagonal (rows in increasing
/// order), its diagonal apart (as many entries as steps done)
pub(super) struct Chol<N> {
    p: Vec<usize>,
    lc: Vec<Vec<(usize, N)>>,
    pub(super) diag: Vec<f64>,
}

/// x = A^-1 b with A Hermitian positive definite, from its lower triangle; Err(step) when not, or at the first
/// diagonal entry of L at or below tol
pub(super) fn chol_solve<N: Sc>(a: &Csr<N>, b: &[N], tol: f64) -> Result<Vec<N>, usize> {
    let (f, fail) = chol_factor(a, true);
    match f.diag.iter().position(|&d| d <= tol).or(fail) {
        Some(k) => Err(k),
        None => Ok(f.solve(b)),
    }
}

/// The Cholesky factor of A's lower triangle, of P A P^T with P a fill-reducing order when `order`, else of A
/// itself; where A is not positive definite it stops, and that step is returned with the factor so far
pub(super) fn chol_factor<N: Sc>(a: &Csr<N>, order: bool) -> (Chol<N>, Option<usize>) {
    let n = a.n;
    let lower = || {
        (0..n).flat_map(move |i| (a.rp[i]..a.rp[i + 1]).map(move |k| (i, a.ci[k], a.v[k]))).filter(|e| e.1 <= e.0)
    };
    // the ordering, of the full symmetric pattern
    let p = if order {
        let mut adj = vec![Vec::new(); n];
        for (i, j, _) in lower() {
            if i != j {
                adj[i].push(j);
                adj[j].push(i);
            }
        }
        for l in adj.iter_mut() {
            l.sort_unstable();
            l.dedup();
        }
        more::fill_order(&adj)
    } else {
        (0..n).collect()
    };
    let pinv = inverse(&p);
    // B = P A P^T's upper triangle by columns: B(r, c) with r <= c: B(P i, P j) = A(i, j) (i >= j), B(P j, P i) its conjugate
    let up = columns(n, lower().map(|(i, j, v)| {
        let (r, c) = (pinv[i], pinv[j]);
        if r <= c { (r, c, v) } else { (c, r, v.conj()) }
    }));
    // the elimination tree, with path compression through `anc`
    let none = usize::MAX;
    let mut parent = vec![none; n];
    let mut anc = vec![none; n];
    for k in 0..n {
        for &(i, _) in &up[k] {
            let mut i = i;
            while i != none && i < k {
                let next = anc[i];
                anc[i] = k;
                if next == none {
                    parent[i] = k;
                }
                i = next;
            }
        }
    }
    // up-looking numeric factorization: L by columns (rows in increasing order), its diagonal apart
    let mut lc: Vec<Vec<(usize, N)>> = vec![Vec::new(); n];
    let mut diag = vec![0.0f64; n];
    let mut x = vec![N::ZERO; n];
    let mut mark = vec![none; n];
    let mut pat = Vec::new();
    for k in 0..n {
        // the pattern of row k of L: the etree paths from B(0..k, k)'s rows up to k
        pat.clear();
        mark[k] = k;
        let mut bkk = 0.0;
        for &(i, v) in &up[k] {
            if i == k {
                bkk = v.real();
                continue;
            }
            x[i] = v;
            let mut i = i;
            while mark[i] != k {
                mark[i] = k;
                pat.push(i);
                i = parent[i];
            }
        }
        // increasing order is topological (a parent comes after its children)
        pat.sort_unstable();
        let mut d = bkk;
        for &i in &pat {
            let y = x[i].scale(1.0 / diag[i]);
            x[i] = N::ZERO;
            for &(r, l) in &lc[i] {
                x[r] = x[r] - l * y;
            }
            d -= y.abs().powi(2);
            lc[i].push((k, y.conj()));
        }
        if d.is_nan() || d <= 0.0 {
            diag.truncate(k);
            return (Chol { p, lc, diag }, Some(k));
        }
        diag[k] = d.sqrt();
    }
    (Chol { p, lc, diag }, None)
}

impl<N: Sc> Chol<N> {
    /// x = A^-1 b of a complete factor: L y = P b, L^H z = y, x = P^T z
    pub(super) fn solve(&self, b: &[N]) -> Vec<N> {
        let (p, lc, diag) = (&self.p, &self.lc, &self.diag);
        let n = p.len();
        let mut z: Vec<N> = p.iter().map(|&i| b[i]).collect();
        for j in 0..n {
            z[j] = z[j].scale(1.0 / diag[j]);
            let zj = z[j];
            for &(r, l) in &lc[j] {
                z[r] = z[r] - l * zj;
            }
        }
        for j in (0..n).rev() {
            let mut s = z[j];
            for &(r, l) in &lc[j] {
                s = s - l.conj() * z[r];
            }
            z[j] = s.scale(1.0 / diag[j]);
        }
        let mut out = vec![N::ZERO; n];
        for (k, &i) in p.iter().enumerate() {
            out[i] = z[k];
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------------------- LU

/// A Q = P^T L U: L by columns below its unit diagonal (original row numbers), U by columns above its diagonal
/// (steps), Q the column order, prow[k] the row pivoted at step k
pub(super) struct Lu<N> {
    pub(super) q: Vec<usize>,
    pub(super) prow: Vec<usize>,
    lcols: Vec<Vec<(usize, N)>>,
    ucols: Vec<Vec<(usize, N)>>,
    pub(super) udiag: Vec<N>,
}

/// x = A^-1 b by sparse LU with partial pivoting; Err(step) when a pivot's modulus is at or below tol
pub(super) fn lu_solve<N: Sc>(a: &Csr<N>, b: &[N], tol: f64) -> Result<Vec<N>, usize> {
    lu_factor(a, tol, None, true, 1.0).map(|f| f.solve(b))
}

/// The dense tail of a sparse LU takes the trailing columns from the first step after which every column of the
/// Cholesky factor of A + A^T's pattern (an estimate of L's) is at least this full
const DENSE_FRAC: f64 = 0.4;
/// ... when there are at least this many of them
const DENSE_MIN: usize = 128;
/// ... and their dense copy takes at most this many bytes
const DENSE_BYTES: usize = 1 << 29;

/// Sparse LU with threshold partial pivoting: the column's own diagonal row is kept while its modulus is at least
/// `thr` times the largest (thr = 1: partial pivoting); the columns in a fill-reducing order when `order`, else as
/// they are. Err(step) when a pivot's modulus is at or below tol (with `fix`, such a pivot is replaced by `fix`
/// instead, as the dense routine's).
///
/// Left-looking column by column while the factors are sparse; the trailing columns where they are dense (by the
/// symbolic estimate) are reduced by the sparse columns, gathered into a dense matrix and finished by a blocked dense
/// LU with partial pivoting (ZLUDA_SPLU_DENSE=0 disables).
pub(super) fn lu_factor<N: Sc>(a: &Csr<N>, tol: f64, fix: Option<f64>, order: bool, thr: f64)
    -> Result<Lu<N>, usize> {
    let n = a.n;
    let g = more::sym_graph(n, &a.rp, &a.ci);
    let q: Vec<usize> = if order { more::fill_order(&g) } else { (0..n).collect() };
    // (the dense tail pivots by partial pivoting only)
    let k0 = if thr < 1.0 || std::env::var("ZLUDA_SPLU_DENSE").as_deref() == Ok("0") {
        n
    } else {
        dense_start(&more::chol_counts(&g, &q), std::mem::size_of::<N>())
    };
    drop(g);
    let acol = columns(n, (0..n).flat_map(|i| (a.rp[i]..a.rp[i + 1]).map(move |k| (i, a.ci[k], a.v[k]))));
    let none = usize::MAX;
    let mut pinv = vec![none; n]; // original row -> pivot step
    let mut prow = vec![0; n]; // pivot step -> original row
    let mut lcols: Vec<Vec<(usize, N)>> = Vec::with_capacity(n); // below the unit diagonal, original rows
    let mut ucols: Vec<Vec<(usize, N)>> = Vec::with_capacity(n); // steps above the diagonal
    let mut udiag = Vec::with_capacity(n);
    let mut ws = Work::new(n);
    for k in 0..k0 {
        let ucol = ws.reduce(&acol[q[k]], &lcols, &pinv, &prow, k);
        let (x, rows) = (&mut ws.x, &ws.rows);
        // the pivot: the largest of the rows not yet pivoted, or the diagonal row within thr of it
        let mut piv = none;
        let mut best = -1.0;
        for &r in rows {
            if pinv[r] == none && x[r].abs() > best {
                best = x[r].abs();
                piv = r;
            }
        }
        let dr = q[k];
        if piv != none && thr < 1.0 && dr != piv && pinv[dr] == none && ws.seen[dr] == k {
            let v = x[dr].abs();
            if v != 0.0 && v >= thr * best {
                piv = dr;
            }
        }
        let mut d = if piv == none { N::ZERO } else { x[piv] };
        if piv == none || best <= tol {
            match fix {
                Some(f) => {
                    if piv == none {
                        // an empty column: any row not yet pivoted
                        piv = (0..n).find(|&r| pinv[r] == none).unwrap();
                    }
                    d = N::re(f);
                }
                None => {
                    for &r in rows {
                        x[r] = N::ZERO;
                    }
                    return Err(k);
                }
            }
        }
        let mut lcol = Vec::new();
        for &r in rows {
            if pinv[r] == none && r != piv && x[r].abs() != 0.0 {
                lcol.push((r, x[r].div(d)));
            }
            x[r] = N::ZERO;
        }
        pinv[piv] = k;
        prow[k] = piv;
        lcols.push(lcol);
        ucols.push(ucol);
        udiag.push(d);
    }
    if k0 < n {
        // the trailing columns reduced by the sparse ones: their U parts, and the rest into S (rows not yet pivoted)
        let m = n - k0;
        let left: Vec<usize> = (0..n).filter(|&r| pinv[r] == none).collect();
        let mut local = vec![none; n];
        for (i, &r) in left.iter().enumerate() {
            local[r] = i;
        }
        let mut sm = vec![N::ZERO; m * m];
        for j in 0..m {
            let ucol = ws.reduce(&acol[q[k0 + j]], &lcols, &pinv, &prow, k0 + j);
            for &r in &ws.rows {
                if pinv[r] == none {
                    sm[local[r] + j * m] = ws.x[r];
                }
                ws.x[r] = N::ZERO;
            }
            ucols.push(ucol);
        }
        drop(acol);
        let (perm, bad) = dense_lu(m, &mut sm, tol, fix);
        if let (Some(j), None) = (bad, fix) {
            return Err(k0 + j);
        }
        for j in 0..m {
            let k = k0 + j;
            prow[k] = left[perm[j]];
            pinv[left[perm[j]]] = k;
            let col = &sm[j * m..(j + 1) * m];
            ucols[k].extend((0..j).filter(|&i| col[i].abs() != 0.0).map(|i| (k0 + i, col[i])));
            udiag.push(col[j]);
            lcols.push((j + 1..m).filter(|&i| col[i].abs() != 0.0).map(|i| (left[perm[i]], col[i])).collect());
        }
    }
    Ok(Lu { q, prow, lcols, ucols, udiag })
}

/// The first step of the dense tail (n for none): from the symbolic column counts of L
fn dense_start(counts: &[f64], elem: usize) -> usize {
    let n = counts.len();
    let mut k0 = n;
    for j in (0..n).rev() {
        if counts[j] < DENSE_FRAC * (n - j) as f64 {
            break;
        }
        k0 = j;
    }
    // at most DENSE_BYTES of dense matrix
    let most = ((DENSE_BYTES / elem) as f64).sqrt() as usize;
    if n - k0 > most {
        k0 = n - most;
    }
    if n - k0 < DENSE_MIN { n } else { k0 }
}

/// The scratch of the column-by-column reduction
struct Work<N> {
    x: Vec<N>,
    /// the rows in the current column's pattern (seen[r] == the column's step)
    seen: Vec<usize>,
    rows: Vec<usize>,
    visited: Vec<usize>,
    topo: Vec<usize>,
    stack: Vec<(usize, usize)>,
}

impl<N: Sc> Work<N> {
    fn new(n: usize) -> Work<N> {
        let none = usize::MAX;
        Work { x: vec![N::ZERO; n], seen: vec![none; n], rows: Vec::new(), visited: vec![none; n], topo: Vec::new(),
               stack: Vec::new() }
    }

    /// x = L^-1 of a column of A (step k) over the steps done: its U part (steps, values) returned, the rest left in
    /// x at `rows` (those not yet pivoted)
    fn reduce(&mut self, col: &[(usize, N)], lcols: &[Vec<(usize, N)>], pinv: &[usize], prow: &[usize], k: usize)
        -> Vec<(usize, N)> {
        let none = usize::MAX;
        let Work { x, seen, rows, visited, topo, stack } = self;
        rows.clear();
        topo.clear();
        for &(r, v) in col {
            x[r] = v;
            if seen[r] != k {
                seen[r] = k;
                rows.push(r);
            }
        }
        // the steps reachable in L's graph from the pivoted rows, in postorder (reversed: topological)
        for t in 0..rows.len() {
            let s = pinv[rows[t]];
            if s == none || visited[s] == k {
                continue;
            }
            visited[s] = k;
            stack.push((s, 0));
            while let Some(&(j, start)) = stack.last() {
                let lc = &lcols[j];
                let mut pos = start;
                let mut next = none;
                while pos < lc.len() {
                    let r = lc[pos].0;
                    pos += 1;
                    if seen[r] != k {
                        seen[r] = k;
                        rows.push(r);
                    }
                    let s2 = pinv[r];
                    if s2 != none && visited[s2] != k {
                        next = s2;
                        break;
                    }
                }
                stack.last_mut().unwrap().1 = pos;
                if next != none {
                    visited[next] = k;
                    stack.push((next, 0));
                } else {
                    topo.push(j);
                    stack.pop();
                }
            }
        }
        // the triangular solve over those steps
        let mut ucol = Vec::with_capacity(topo.len());
        for &j in topo.iter().rev() {
            let u = x[prow[j]];
            x[prow[j]] = N::ZERO;
            ucol.push((j, u));
            if u.abs() == 0.0 {
                continue;
            }
            for &(r, l) in &lcols[j] {
                x[r] = x[r] - l * u;
            }
        }
        ucol
    }
}

/// Dense LU with partial pivoting of the column-major m x m `a` in place (L below its unit diagonal, U on and above):
/// row i of the result is row perm[i] of `a`; the first pivot whose modulus is at or below tol is returned (with
/// `fix` such pivots are replaced by `fix`, otherwise the factorization stops there). Right-looking by panels of NB
/// columns: a panel's columns by rank-1 updates within it, then U's block row by a triangular solve and the
/// trailing matrix by one rank-NB update, column by column (contiguous)
fn dense_lu<N: Sc>(m: usize, a: &mut [N], tol: f64, fix: Option<f64>) -> (Vec<usize>, Option<usize>) {
    const NB: usize = 48;
    let mut perm: Vec<usize> = (0..m).collect();
    let mut bad = None;
    let mut j0 = 0;
    while j0 < m {
        let nb = NB.min(m - j0);
        let j1 = j0 + nb;
        for j in j0..j1 {
            let mut p = j;
            let mut best = -1.0;
            for i in j..m {
                let v = a[i + j * m].abs();
                if v > best {
                    best = v;
                    p = i;
                }
            }
            if p != j {
                // the whole rows: the done part of L, this panel and the rest
                for c in 0..m {
                    a.swap(j + c * m, p + c * m);
                }
                perm.swap(j, p);
            }
            if best <= tol {
                bad.get_or_insert(j);
                match fix {
                    Some(f) => a[j + j * m] = N::re(f),
                    None => return (perm, bad),
                }
            }
            let d = a[j + j * m];
            if d.abs() != 0.0 {
                for i in j + 1..m {
                    a[i + j * m] = a[i + j * m].div(d);
                }
            }
            // the rest of the panel
            for c in j + 1..j1 {
                let u = a[j + c * m];
                if u.abs() == 0.0 {
                    continue;
                }
                let (lc, rc) = a.split_at_mut(c * m);
                let l = &lc[j * m + j + 1..j * m + m];
                for (t, &lv) in rc[j + 1..m].iter_mut().zip(l) {
                    *t = *t - lv * u;
                }
            }
        }
        // U's block row: L11^-1 A12, column by column, and the trailing update, the columns spread over threads
        let (lc, rest) = a.split_at_mut(j1 * m);
        let lc: &[N] = lc;
        par_columns(rest, m, 2 * (m - j1) * (m - j1) * (j1 - j0), |col| {
            for j in j0..j1 {
                let u = col[j];
                if u.abs() == 0.0 {
                    continue;
                }
                for i in j + 1..j1 {
                    col[i] = col[i] - lc[i + j * m] * u;
                }
            }
            // the trailing update: col(j1..) -= L21 U12(:, c)
            for j in j0..j1 {
                let u = col[j];
                if u.abs() == 0.0 {
                    continue;
                }
                let l = &lc[j * m + j1..j * m + m];
                for (t, &lv) in col[j1..m].iter_mut().zip(l) {
                    *t = *t - lv * u;
                }
            }
        });
        j0 = j1;
    }
    (perm, bad)
}

/// f on each column (`len` entries, consecutive) of `data`, on as many threads as the machine has (at most 8) when
/// `work` (about the flops) is worth it
fn par_columns<N: Send>(data: &mut [N], len: usize, work: usize, f: impl Fn(&mut [N]) + Sync) {
    let ncol = data.len() / len.max(1);
    let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(8).min(ncol);
    if threads <= 1 || work < 1 << 22 {
        data.chunks_mut(len.max(1)).for_each(&f);
        return;
    }
    let per = ncol.div_ceil(threads);
    std::thread::scope(|sc| {
        for part in data.chunks_mut(per * len) {
            let f = &f;
            sc.spawn(move || part.chunks_mut(len).for_each(f));
        }
    });
}

impl<N: Sc> Lu<N> {
    /// L (its unit diagonal stored) and U as CSR (row offsets, columns, values) in steps: A(prow, q) = L U; U's
    /// exact zeros off its diagonal are left out
    #[allow(clippy::type_complexity)]
    pub(super) fn csr(&self) -> [(Vec<usize>, Vec<usize>, Vec<N>); 2] {
        let n = self.q.len();
        let pinv = inverse(&self.prow);
        let mut lr: Vec<Vec<(usize, N)>> = (0..n).map(|k| vec![(k, N::ONE)]).collect();
        let mut ur: Vec<Vec<(usize, N)>> = (0..n).map(|k| vec![(k, self.udiag[k])]).collect();
        for j in 0..n {
            for &(r, l) in &self.lcols[j] {
                lr[pinv[r]].push((j, l));
            }
            for &(i, u) in &self.ucols[j] {
                if u.abs() != 0.0 {
                    ur[i].push((j, u));
                }
            }
        }
        [lr, ur].map(|rows| {
            let mut out = (vec![0], Vec::new(), Vec::new());
            for mut row in rows {
                row.sort_by_key(|e| e.0);
                for (c, v) in row {
                    out.1.push(c);
                    out.2.push(v);
                }
                out.0.push(out.1.len());
            }
            out
        })
    }

    /// x = A^-1 b: L y = P b (rows in original numbering), U z = y, x(q) = z
    pub(super) fn solve(&self, b: &[N]) -> Vec<N> {
        let n = self.q.len();
        let mut w = b.to_vec();
        let mut y = vec![N::ZERO; n];
        for j in 0..n {
            let yj = w[self.prow[j]];
            y[j] = yj;
            for &(r, l) in &self.lcols[j] {
                w[r] = w[r] - l * yj;
            }
        }
        let mut out = vec![N::ZERO; n];
        for k in (0..n).rev() {
            let zk = y[k].div(self.udiag[k]);
            out[self.q[k]] = zk;
            for &(j, u) in &self.ucols[k] {
                y[j] = y[j] - u * zk;
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------------------- QR

/// A rotated entry at most this times the sum of its two terms' moduli is taken as zero
const CANCEL: f64 = 8.0 * f64::EPSILON;

/// Above this many entries in A^T A's pattern (counted with repeats), QR orders A + A^T instead
const ATA_LIMIT: usize = 1 << 25;

/// x = A^-1 b by Givens QR of A Q; Err(step) when |R(step, step)| is at or below tol (or R has no row there)
pub(super) fn qr_solve<N: Sc>(a: &Csr<N>, b: &[N], tol: f64) -> Result<Vec<N>, usize> {
    let n = a.n;
    let work: usize = (0..n).map(|i| (a.rp[i + 1] - a.rp[i]).pow(2)).sum();
    let q = if work <= ATA_LIMIT {
        // the column intersection graph: columns sharing a row
        let mut adj = vec![Vec::new(); n];
        for i in 0..n {
            let cs = &a.ci[a.rp[i]..a.rp[i + 1]];
            for &c in cs {
                adj[c].extend(cs.iter().copied().filter(|&d| d != c));
            }
        }
        for l in adj.iter_mut() {
            l.sort_unstable();
            l.dedup();
        }
        more::fill_order(&adj)
    } else {
        more::fill_order(&more::sym_graph(n, &a.rp, &a.ci))
    };
    let qinv = inverse(&q);
    let none = usize::MAX;
    // the rows of A Q: sorted, duplicates summed, exact zeros dropped
    let rows: Vec<Vec<(usize, N)>> = (0..n)
        .map(|i| {
            let mut r: Vec<(usize, N)> = (a.rp[i]..a.rp[i + 1]).map(|k| (qinv[a.ci[k]], a.v[k])).collect();
            r.sort_by_key(|e| e.0);
            let mut out: Vec<(usize, N)> = Vec::with_capacity(r.len());
            for (c, v) in r {
                match out.last_mut() {
                    Some(l) if l.0 == c => l.1 = l.1 + v,
                    _ => out.push((c, v)),
                }
            }
            out.retain(|e| e.1.abs() != 0.0);
            out
        })
        .collect();
    let leftmost: Vec<usize> = rows.iter().map(|r| r.first().map(|e| e.0).unwrap_or(none)).collect();
    // A Q by columns (row numbers)
    let mut cols: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, r) in rows.iter().enumerate() {
        for &(c, _) in r {
            cols[c].push(i);
        }
    }
    // the elimination tree of (A Q)^T (A Q), from A Q (Liu): a row links its columns in order
    let mut parent = vec![none; n];
    let mut anc = vec![none; n];
    let mut prev = vec![none; n];
    for k in 0..n {
        for &i in &cols[k] {
            let mut j = prev[i];
            while j != none && j != k {
                let next = anc[j];
                anc[j] = k;
                if next == none {
                    parent[j] = k;
                }
                j = next;
            }
            prev[i] = k;
        }
    }
    // R's row patterns (George and Heath: those of the Cholesky factor of A^T A transposed): R(j, k) != 0 for j on
    // the tree path from leftmost(i) up to k, for each row i with a column k
    let mut pat: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut mark = vec![none; n];
    for k in 0..n {
        pat[k].push(k);
        mark[k] = k;
        for &i in &cols[k] {
            let mut j = leftmost[i];
            while j != none && mark[j] != k {
                mark[j] = k;
                pat[j].push(k);
                j = parent[j];
            }
        }
    }
    drop(cols);
    // the dense tail: R's rows from k0 on (where its structure is dense) come from one dense Householder QR of the
    // rows of A Q that reach column k0, as rotated by R's rows above it
    let k0 = if std::env::var("ZLUDA_SPQR_DENSE").as_deref() == Ok("0") {
        n
    } else {
        dense_start(&pat.iter().map(|p| p.len() as f64).collect::<Vec<_>>(), std::mem::size_of::<N>())
    };
    let m = n - k0;
    let mut tail: Vec<N> = Vec::new(); // the rows reaching k0, their columns k0.. (row after row)
    let mut tb: Vec<N> = Vec::new(); // and their entries of Q^H b
    for p in pat[k0..].iter_mut() {
        *p = Vec::new();
    }
    let mut val: Vec<Vec<N>> = pat.iter().map(|p| vec![N::ZERO; p.len()]).collect();
    let mut filled = vec![false; n];
    let mut c = vec![N::ZERO; n]; // Q^H b
    let mut w = vec![N::ZERO; n]; // the row being rotated, scattered
    let small = |v: N, t1: N, t2: N| v.abs() <= CANCEL * (t1.abs() + t2.abs());
    // rows in order of their first column
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| leftmost[i]);
    for i in order {
        let mut j = leftmost[i];
        if j == none {
            continue;
        }
        for &(col, v) in &rows[i] {
            w[col] = v;
        }
        let mut beta = b[i];
        let mut placed = false;
        while j != none && j < k0 {
            let (pj, vj) = (&pat[j], &mut val[j]);
            if !filled[j] {
                for (t, &col) in pj.iter().enumerate() {
                    vj[t] = w[col];
                    w[col] = N::ZERO;
                }
                c[j] = beta;
                filled[j] = true;
                placed = true;
                break;
            }
            // [u'; w'] = [conj(r) conj(s); -s r] [u; w] / |(r, s)|: w'(j) = 0, u'(j) = |(r, s)|. An entry that
            // cancels to within a few ulps of its terms is rounding residue of an exact zero: kept, it would lead
            // its row into R with a diagonal of noise, whose rotations shrink it until 1 / |(r, s)| overflows
            let (r, s) = (vj[0], w[j]);
            // hypot: such residue can be far below 1e-154, whose square underflows
            let nrm = r.abs().hypot(s.abs());
            let inv = 1.0 / nrm;
            w[j] = N::ZERO;
            let mut next = none;
            if inv.is_finite() {
                let (ca, cb) = (r.conj().scale(inv), s.conj().scale(inv));
                let (cc, cd) = (s.scale(-inv), r.scale(inv));
                vj[0] = N::re(nrm);
                for t in 1..pj.len() {
                    let col = pj[t];
                    let (uv, wv) = (vj[t], w[col]);
                    if wv.abs() == 0.0 {
                        if uv.abs() != 0.0 {
                            vj[t] = ca * uv;
                            let x = cc * uv;
                            w[col] = x;
                            if next == none && x.abs() != 0.0 {
                                next = col;
                            }
                        }
                        continue;
                    }
                    let (t1, t2) = (ca * uv, cb * wv);
                    let x = t1 + t2;
                    vj[t] = if small(x, t1, t2) { N::ZERO } else { x };
                    let (t1, t2) = (cc * uv, cd * wv);
                    let x = t1 + t2;
                    let x = if small(x, t1, t2) { N::ZERO } else { x };
                    w[col] = x;
                    if next == none && x.abs() != 0.0 {
                        next = col;
                    }
                }
                let (cj, cbeta) = (ca * c[j] + cb * beta, cc * c[j] + cd * beta);
                c[j] = cj;
                beta = cbeta;
            } else {
                // r and s both below the smallest normal: residue, dropped
                next = pj[1..].iter().copied().find(|&col| w[col].abs() != 0.0).unwrap_or(none);
            }
            j = next;
        }
        if !placed && j != none {
            // what is left is in the dense tail's columns
            tail.extend(w[k0..].iter().copied());
            w[k0..].iter_mut().for_each(|x| *x = N::ZERO);
            tb.push(beta);
        }
    }
    for j in 0..k0 {
        if !filled[j] || val[j][0].abs() <= tol {
            return Err(j);
        }
    }
    let mut z = c;
    if m > 0 {
        let r = tb.len();
        if r < m {
            return Err(k0 + r);
        }
        // column-major r x m
        let mut sm = vec![N::ZERO; r * m];
        for (i, row) in tail.chunks(m).enumerate() {
            for (k, &v) in row.iter().enumerate() {
                sm[i + k * r] = v;
            }
        }
        drop(tail);
        dense_qr(r, m, &mut sm, &mut tb);
        for jj in (0..m).rev() {
            let d = sm[jj + jj * r];
            if d.abs() <= tol {
                return Err(k0 + jj);
            }
            let mut s = tb[jj];
            for kk in jj + 1..m {
                s = s - sm[jj + kk * r] * z[k0 + kk];
            }
            z[k0 + jj] = s.div(d);
        }
    }
    for j in (0..k0).rev() {
        let mut s = z[j];
        for t in 1..pat[j].len() {
            s = s - val[j][t] * z[pat[j][t]];
        }
        z[j] = s.div(val[j][0]);
    }
    let mut out = vec![N::ZERO; n];
    for (k, &col) in q.iter().enumerate() {
        out[col] = z[k];
    }
    Ok(out)
}

/// Householder QR of the column-major r x m `a` (r >= m) in place, R in its upper triangle, and b := Q^H b. By
/// panels of NB columns: a panel's reflectors within it, then applied to each later column in turn (one column of
/// the trailing matrix in cache for all of them)
fn dense_qr<N: Sc>(r: usize, m: usize, a: &mut [N], b: &mut [N]) {
    const NB: usize = 32;
    let mut taus = vec![N::ZERO; m];
    // H^H x for the reflector of column j (v(j) = 1 implicit, v below in a's column j)
    let apply = |vcol: &[N], tau: N, j: usize, x: &mut [N]| {
        let mut s = x[j];
        for (vi, xi) in vcol[j + 1..r].iter().zip(&x[j + 1..r]) {
            s = s + vi.conj() * *xi;
        }
        let f = tau.conj() * s;
        x[j] = x[j] - f;
        for (vi, xi) in vcol[j + 1..r].iter().zip(&mut x[j + 1..r]) {
            *xi = *xi - *vi * f;
        }
    };
    let mut j0 = 0;
    while j0 < m {
        let j1 = (j0 + NB).min(m);
        for j in j0..j1 {
            let (done, rest) = a.split_at_mut((j + 1) * r);
            let col = &mut done[j * r..];
            // scaled by the largest entry: rounding residue far below 1e-154 would underflow when squared
            let big = col[j..r].iter().map(|v| v.abs()).fold(0.0, f64::max);
            if big == 0.0 || !big.is_finite() {
                continue;
            }
            let norm = big * col[j..r].iter().map(|v| (v.abs() / big).powi(2)).sum::<f64>().sqrt();
            let alpha = col[j];
            // alpha / |alpha| (exact for subnormal alpha, whose reciprocal would overflow)
            let ph = if alpha.abs() == 0.0 { N::ONE } else { alpha.div(N::re(alpha.abs())) };
            let beta = ph.scale(-norm);
            let v0 = alpha - beta;
            for x in col[j + 1..r].iter_mut() {
                *x = x.div(v0);
            }
            taus[j] = (beta - alpha).div(beta);
            col[j] = beta;
            let col: &[N] = col;
            for k in j + 1..j1 {
                apply(col, taus[j], j, &mut rest[(k - j - 1) * r..(k - j) * r]);
            }
        }
        let (panel, rest) = a.split_at_mut(j1 * r);
        let (panel, taus_): (&[N], &[N]) = (panel, &taus);
        let each = |x: &mut [N]| {
            for j in j0..j1 {
                if taus_[j].abs() != 0.0 {
                    apply(&panel[j * r..(j + 1) * r], taus_[j], j, x);
                }
            }
        };
        par_columns(rest, r, 4 * (m - j1) * (r - j0) * (j1 - j0), each);
        each(b);
        j0 = j1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(k: usize, shift: f64, skew: f64) -> Csr<f64> {
        let n = k * k;
        let (mut rp, mut ci, mut v) = (vec![0], Vec::new(), Vec::new());
        for i in 0..n {
            let (x, y) = (i % k, i / k);
            let mut push = |j: usize, a: f64| {
                ci.push(j);
                v.push(a);
            };
            if y > 0 {
                push(i - k, -1.0 - skew);
            }
            if x > 0 {
                push(i - 1, -1.0 + skew);
            }
            push(i, 4.0 + shift);
            if x + 1 < k {
                push(i + 1, -1.0 - skew);
            }
            if y + 1 < k {
                push(i + k, -1.0 + skew);
            }
            rp.push(ci.len());
        }
        Csr { n, rp, ci, v }
    }

    fn residual(a: &Csr<f64>, x: &[f64], b: &[f64]) -> f64 {
        (0..a.n)
            .map(|i| ((a.rp[i]..a.rp[i + 1]).map(|k| a.v[k] * x[a.ci[k]]).sum::<f64>() - b[i]).abs())
            .fold(0.0, f64::max)
    }

    #[test]
    fn grid_solves() {
        let a = grid(30, 0.1, 0.0);
        let b: Vec<f64> = (0..a.n).map(|i| ((i * 7919) % 101) as f64 / 50.0 - 1.0).collect();
        for x in [chol_solve(&a, &b, 0.0), lu_solve(&a, &b, 0.0), qr_solve(&a, &b, 0.0)] {
            let x = x.unwrap();
            assert!(residual(&a, &x, &b) < 1e-10);
        }
        let a = grid(25, 0.0, 0.3);
        for x in [lu_solve(&a, &b[..a.n], 0.0), qr_solve(&a, &b[..a.n], 0.0)] {
            assert!(residual(&a, &x.unwrap(), &b[..a.n]) < 1e-10);
        }
        // not positive definite
        assert!(chol_solve(&grid(10, -8.0, 0.0), &b[..100], 0.0).is_err());
    }
}
