//! Sparse direct factorizations for csrlsvqr / csrlsvchol / csrlsvlu (device and Host forms) of matrices above
//! `SPARSE_MIN` rows, so that memory and time follow the factors' fill instead of m^2 and m^3:
//!
//! * the fill-reducing ordering is sp/more.rs's nested dissection (level-structure separators, minimum degree on
//!   small parts) or approximate minimum degree, whichever gives the cheaper Cholesky factor of the graph, of
//!   A + A^T (Cholesky, LU) or of A^T A (QR; A + A^T when A^T A would be large): nested dissection for grids,
//!   minimum degree for irregular matrices
//! * LU of a mostly symmetric pattern: multifrontal (fronts the supernodes of the Cholesky factor of A + A^T's
//!   pattern), each front a dense matrix of its entries and its children's contributions whose fully summed rows
//!   and columns are factored with threshold partial pivoting (a pivot at least 0.1 of its column's largest, among
//!   the fully summed rows), a column without one delayed to the parent front; one step of iterative refinement.
//!   A 30^3 grid 5.9 s -> 0.6, a 300^2 grid 1.3 -> 0.5, a 12000-row saddle-point matrix (zero diagonal block)
//!   135 -> 3.2. csreigvsi's A - mu I too (any nonzero pivot taken, no refinement)
//! * LU otherwise (and the low-level csrlu): left-looking (Gilbert and Peierls: a sparse triangular solve per
//!   column, its pattern by depth-first search on L's graph) with partial pivoting, A Q = P^T L U, while the
//!   factors are sparse; the trailing columns where the symbolic estimate says they are dense are reduced by the
//!   sparse part and finished by a blocked dense LU.
//!   A random 8000 x 8000 at 5 per row: 80 s with nested dissection alone, 41 with minimum degree, 3.2 with the
//!   dense tail, 1.2 with its trailing updates on four threads (SuperLU 5.2 with its best ordering); a 30^3 grid
//!   8.4 -> 5.9
//! * Cholesky: supernodal left-looking (P A P^T = L L^H, from A's lower triangle as the dense routine): the
//!   elimination tree postordered, its chains of columns with the same rows below (relaxed: a few explicit zeros
//!   where that makes larger blocks) kept as dense blocks, each updated by the supernodes below with rows in it
//!   (four of its columns at a time, on threads when large) and factored by a blocked dense Cholesky. A 30^3 grid:
//!   1.66 s up-looking (one row of L per step), 0.42 supernodal
//! * QR: multifrontal Householder: R's structure is that of the Cholesky factor of (A Q)^T A Q (found from A Q
//!   without forming the product), whose supernodes are the fronts; a row of A Q, with its entry of b, goes to the
//!   front of its leftmost column, and each front stacks its rows and its children's leftover rows into a dense
//!   matrix whose Householder QR (of its pivotal columns) gives R's rows there and the rows passed to the parent.
//!   Q is never formed, x = Q R^-1 (Q^H b). The random 8000 x 8000 89 s (Givens) -> 6.2, a 30^3 grid 18.6 -> 2.4,
//!   a 300^2 grid 3.1 -> 1.1. ZLUDA_SPQR_MF=0: Givens rotations row by row (George and Heath) into R's rows,
//!   finished by a dense Householder QR where R turns dense (ZLUDA_SPQR_DENSE=0 disables that)
//! * the dense trailing updates are spread over the machine's threads (at most 8) by columns, four columns at a
//!   time (each entry of the panel loaded once for them)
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

/// P A P^T = L L^H: P the order (p[k] the row of A at step k), L by supernodes, its diagonal apart (as many entries
/// as steps done)
pub(super) struct Chol<N> {
    p: Vec<usize>,
    /// supernode s: columns sf[s]..sf[s + 1], rows rows[s] (increasing, its columns first), L's entries there in
    /// blk[s] (column-major)
    sf: Vec<usize>,
    rows: Vec<Vec<usize>>,
    blk: Vec<Vec<N>>,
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
/// itself; where A is not positive definite it stops, and that step is returned with the factor so far.
///
/// Supernodal: the columns of the factor with the same rows below (in a postorder of the elimination tree when
/// ordering; with a few explicit zeros where that makes larger blocks) are dense blocks, each updated by those below
/// it and factored by a blocked dense Cholesky.
pub(super) fn chol_factor<N: Sc>(a: &Csr<N>, order: bool) -> (Chol<N>, Option<usize>) {
    let n = a.n;
    let none = usize::MAX;
    let lower = || {
        (0..n).flat_map(move |i| (a.rp[i]..a.rp[i + 1]).map(move |k| (i, a.ci[k], a.v[k]))).filter(|e| e.1 <= e.0)
    };
    // the ordering, of the full symmetric pattern
    let mut p = if order {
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
    // B = P A P^T's upper triangle by columns: B(r, c) with r <= c: B(P i, P j) = A(i, j) (i >= j), B(P j, P i) its
    // conjugate
    let upper = |p: &[usize]| {
        let pinv = inverse(p);
        columns(n, lower().map(|(i, j, v)| {
            let (r, c) = (pinv[i], pinv[j]);
            if r <= c { (r, c, v) } else { (c, r, v.conj()) }
        }))
    };
    let Symb { sf, sn, rows, .. } =
        symbolic(n, &mut p, order, |p| upper(p).into_iter().map(|c| c.into_iter().map(|e| e.0).collect()).collect());
    let ns = sf.len() - 1;
    // B's lower triangle by columns
    let mut lo: Vec<Vec<(usize, N)>> = vec![Vec::new(); n];
    for (k, col) in upper(&p).into_iter().enumerate() {
        for (i, v) in col {
            lo[i].push((k, v.conj()));
        }
    }
    // left-looking numeric factorization, a dense block per supernode (its rows by its columns): its columns of B,
    // less the updates of the supernodes below with rows in its columns (linked to the supernode of their next such
    // row), then a dense Cholesky
    let mut blk: Vec<Vec<N>> = Vec::with_capacity(ns);
    let mut rel = vec![0usize; n];
    let mut head = vec![none; ns];
    let mut link = vec![none; ns];
    let mut pos = vec![0usize; ns];
    let mut fail = None;
    for s in 0..ns {
        let (f, e) = (sf[s], sf[s + 1]);
        let r = &rows[s];
        let (nr, nc) = (r.len(), e - f);
        for (t, &i) in r.iter().enumerate() {
            rel[i] = t;
        }
        let mut b = vec![N::ZERO; nr * nc];
        for c in f..e {
            for &(i, v) in &lo[c] {
                b[(c - f) * nr + rel[i]] = v;
            }
        }
        let mut d = head[s];
        while d != none {
            let next = link[d];
            let rd = &rows[d];
            let p1 = pos[d];
            let p2 = p1 + rd[p1..].partition_point(|&i| i < e);
            snode_update(&blk[d], rd, p1, p2, &mut b, nr, f, &rel);
            pos[d] = p2;
            if p2 < rd.len() {
                let t = sn[rd[p2]];
                link[d] = head[t];
                head[t] = d;
            }
            d = next;
        }
        if let Err(j) = dense_chol(nr, nc, &mut b) {
            fail = Some(f + j);
            blk.push(b);
            break;
        }
        if nc < nr {
            pos[s] = nc;
            let t = sn[r[nc]];
            link[s] = head[t];
            head[t] = s;
        }
        blk.push(b);
    }
    let done = fail.unwrap_or(n);
    let mut diag = vec![0.0f64; done];
    for (s, b) in blk.iter().enumerate() {
        let nr = rows[s].len();
        for j in 0..(sf[s + 1].min(done) - sf[s]) {
            diag[sf[s] + j] = b[j * nr + j].real();
        }
    }
    (Chol { p, sf, rows, blk, diag }, fail)
}

/// The supernodes of a Cholesky factor
struct Symb {
    /// supernode s: columns sf[s]..sf[s + 1]
    sf: Vec<usize>,
    /// each column's supernode
    sn: Vec<usize>,
    /// each supernode's rows: its columns, then those below (increasing)
    rows: Vec<Vec<usize>>,
    /// each supernode's parent (that of its first row below), none for a root
    parent: Vec<usize>,
}

/// The supernodes of the Cholesky factor of a symmetric pattern in the order p (`upper(p)`: each column's rows at or
/// above its diagonal), p postordered (the elimination tree's) in place first when `post`: chains of columns with
/// the same rows below, relaxed (a few explicit zeros where that makes larger blocks)
fn symbolic(n: usize, p: &mut Vec<usize>, post: bool, upper: impl Fn(&[usize]) -> Vec<Vec<usize>>) -> Symb {
    let none = usize::MAX;
    let mut up = upper(p);
    let mut parent = etree(&up);
    if post {
        let order = postorder(&parent);
        if order.iter().enumerate().any(|(k, &j)| k != j) {
            *p = order.iter().map(|&k| p[k]).collect();
            up = upper(p);
            parent = etree(&up);
        }
    }
    // the column counts, from each row's subtree
    let mut count = vec![1usize; n];
    let mut mark = vec![none; n];
    for k in 0..n {
        mark[k] = k;
        for &i in &up[k] {
            let mut i = i;
            while mark[i] != k {
                mark[i] = k;
                count[i] += 1;
                i = parent[i];
            }
        }
    }
    // the lower triangle's pattern by columns
    let mut lo: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (k, col) in up.iter().enumerate() {
        for &i in col {
            lo[i].push(k);
        }
    }
    drop(up);
    // j joins j - 1's supernode when it is its parent and its column is j - 1's but for j - 1, or (relaxed) when
    // the explicit zeros that adds are few for the supernode's size
    let mut sf = vec![0];
    let mut nz = count.first().copied().unwrap_or(0);
    for j in 1..n {
        let f = sf[sf.len() - 1];
        let nc = j + 1 - f;
        let all = nc * (nc + 1) / 2 + nc * (count[j] - 1);
        let z = all.saturating_sub(nz + count[j]) as f64 / all as f64;
        let relaxed = nc <= 4 || (nc <= 16 && z < 0.8) || (nc <= 48 && z < 0.1) || z < 0.05;
        if parent[j - 1] == j && (count[j - 1] == count[j] + 1 || relaxed) {
            nz += count[j];
        } else {
            sf.push(j);
            nz = count[j];
        }
    }
    sf.push(n);
    let ns = sf.len() - 1;
    let mut sn = vec![0; n];
    for s in 0..ns {
        sn[sf[s]..sf[s + 1]].fill(s);
    }
    // each supernode's rows: its columns, then the pattern's rows below them and its children's
    let mut kid = vec![none; ns];
    let mut sib = vec![none; ns];
    let mut sparent = vec![none; ns];
    let mut rows: Vec<Vec<usize>> = Vec::with_capacity(ns);
    mark.fill(none);
    for s in 0..ns {
        let (f, e) = (sf[s], sf[s + 1]);
        let mut r: Vec<usize> = (f..e).collect();
        mark[f..e].fill(s);
        let mut add = |i: usize, r: &mut Vec<usize>| {
            if i >= e && mark[i] != s {
                mark[i] = s;
                r.push(i);
            }
        };
        for c in f..e {
            for &i in &lo[c] {
                add(i, &mut r);
            }
        }
        let mut c = kid[s];
        while c != none {
            for &i in &rows[c] {
                add(i, &mut r);
            }
            c = sib[c];
        }
        r[e - f..].sort_unstable();
        if r.len() > e - f {
            let t = sn[r[e - f]];
            sparent[s] = t;
            sib[s] = kid[t];
            kid[t] = s;
        }
        rows.push(r);
    }
    Symb { sf, sn, rows, parent: sparent }
}

/// The elimination tree of a matrix from its upper triangle by columns (none for a root), with path compression
fn etree<E: Copy + Into<usize>>(up: &[Vec<E>]) -> Vec<usize> {
    let n = up.len();
    let none = usize::MAX;
    let mut parent = vec![none; n];
    let mut anc = vec![none; n];
    for k in 0..n {
        for &i in &up[k] {
            let mut i: usize = i.into();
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
    parent
}

/// A postorder of a forest (post[k] the node at position k), children in increasing order
fn postorder(parent: &[usize]) -> Vec<usize> {
    let n = parent.len();
    let none = usize::MAX;
    let mut head = vec![none; n];
    let mut next = vec![none; n];
    for j in (0..n).rev() {
        if parent[j] != none {
            next[j] = head[parent[j]];
            head[parent[j]] = j;
        }
    }
    let mut post = Vec::with_capacity(n);
    let mut stack = Vec::new();
    for root in (0..n).filter(|&j| parent[j] == none) {
        stack.push(root);
        while let Some(&t) = stack.last() {
            let c = head[t];
            if c == none {
                stack.pop();
                post.push(t);
            } else {
                head[t] = next[c];
                stack.push(c);
            }
        }
    }
    post
}

/// The update of a supernode's block `b` (nr rows, its first column f, rel its rows' positions) by supernode d (rows
/// rd, block ld) whose rows rd[p1..p2] are in b's columns: b(rd[i], rd[j]) -= sum_k ld(i, k) conj(ld(j, k)) for
/// p1 <= j < p2, i >= j; four target columns at a time, their column ranges of b on threads when it is worth it
#[allow(clippy::too_many_arguments)]
fn snode_update<N: Sc>(ld: &[N], rd: &[usize], p1: usize, p2: usize, b: &mut [N], nr: usize, f: usize, rel: &[usize]) {
    let nrd = rd.len();
    let ncd = ld.len() / nrd;
    // targets j0..j1 into b's columns from c0 on
    let run = |j0: usize, j1: usize, b: &mut [N], c0: usize| {
        let mut w = vec![N::ZERO; 4 * (nrd - j0)];
        for g in (j0..j1).step_by(4) {
            let len = nrd - g;
            let jn = (j1 - g).min(4);
            let w = &mut w[..4 * len];
            w.fill(N::ZERO);
            let (w0, w) = w.split_at_mut(len);
            let (w1, w) = w.split_at_mut(len);
            let (w2, w3) = w.split_at_mut(len);
            for k in 0..ncd {
                let col = &ld[k * nrd + g..(k + 1) * nrd];
                let u = |q: usize| if q < jn { col[q].conj() } else { N::ZERO };
                let (u0, u1, u2, u3) = (u(0), u(1), u(2), u(3));
                for i in 0..len {
                    let l = col[i];
                    w0[i] = w0[i] + l * u0;
                    w1[i] = w1[i] + l * u1;
                    w2[i] = w2[i] + l * u2;
                    w3[i] = w3[i] + l * u3;
                }
            }
            for (q, wq) in [&*w0, &*w1, &*w2, &*w3].into_iter().enumerate().take(jn) {
                let j = g + q;
                let tc = (rd[j] - f - c0) * nr;
                for i in j..nrd {
                    let t = &mut b[tc + rel[rd[i]]];
                    *t = *t - wq[i - g];
                }
            }
        }
    };
    let threads = threads();
    let nj = p2 - p1;
    if threads <= 1 || ncd * nj * (nrd - p1) < 1 << 22 || nj < 8 * threads {
        run(p1, p2, b, 0);
        return;
    }
    // equal shares of the work (the targets further down have fewer rows), split at multiples of four
    let total: usize = (p1..p2).map(|j| nrd - j).sum();
    let mut cuts = vec![p1];
    let mut acc = 0;
    for j in p1..p2 {
        acc += nrd - j;
        if acc * threads >= total * cuts.len() && (j + 1 - cuts[cuts.len() - 1]) % 4 == 0 && j + 1 < p2 {
            cuts.push(j + 1);
        }
    }
    cuts.push(p2);
    std::thread::scope(|sc| {
        let mut rest = b;
        let mut c0 = 0;
        for w in cuts.windows(2) {
            let c1 = if w[1] == p2 { (rest.len() / nr) + c0 } else { rd[w[1]] - f };
            let (part, tail) = rest.split_at_mut((c1 - c0) * nr);
            rest = tail;
            let (j0, j1, cs) = (w[0], w[1], c0);
            let run = &run;
            sc.spawn(move || run(j0, j1, part, cs));
            c0 = c1;
        }
    });
}

impl<N: Sc> Chol<N> {
    /// x = A^-1 b of a complete factor: L y = P b, L^H z = y, x = P^T z
    pub(super) fn solve(&self, b: &[N]) -> Vec<N> {
        let n = self.p.len();
        let mut z: Vec<N> = self.p.iter().map(|&i| b[i]).collect();
        for (s, l) in self.blk.iter().enumerate() {
            let (f, r) = (self.sf[s], &self.rows[s]);
            let nr = r.len();
            for j in 0..self.sf[s + 1] - f {
                let col = &l[j * nr..(j + 1) * nr];
                let zj = z[f + j].div(col[j]);
                z[f + j] = zj;
                for (&i, &v) in r[j + 1..].iter().zip(&col[j + 1..]) {
                    z[i] = z[i] - v * zj;
                }
            }
        }
        for (s, l) in self.blk.iter().enumerate().rev() {
            let (f, r) = (self.sf[s], &self.rows[s]);
            let nr = r.len();
            for j in (0..self.sf[s + 1] - f).rev() {
                let col = &l[j * nr..(j + 1) * nr];
                let mut t = z[f + j];
                for (&i, &v) in r[j + 1..].iter().zip(&col[j + 1..]) {
                    t = t - v.conj() * z[i];
                }
                z[f + j] = t.div(col[j]);
            }
        }
        let mut out = vec![N::ZERO; n];
        for (k, &i) in self.p.iter().enumerate() {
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

/// x = A^-1 b by sparse LU; Err(step) when a pivot's modulus is at or below tol (or no pivot is acceptable).
/// A mostly symmetric pattern (at least MF_SYMMETRY of the entries off the diagonal mirrored) is factored
/// multifrontally with threshold partial pivoting, then one step of iterative refinement; others (whose A + A^T
/// would overstate the fill) left-looking with partial pivoting. ZLUDA_SPLU_MF=0 / 1 forces either.
pub(super) fn lu_solve<N: Sc>(a: &Csr<N>, b: &[N], tol: f64) -> Result<Vec<N>, usize> {
    let g = more::sym_graph(a.n, &a.rp, &a.ci);
    if !use_mf(a, &g) {
        drop(g);
        return lu_factor(a, tol, None, true, 1.0).map(|f| f.solve(b));
    }
    let f = mf_lu(a, g, tol)?;
    let mut x = f.solve(b);
    let r: Vec<N> = (0..a.n)
        .map(|i| (a.rp[i]..a.rp[i + 1]).fold(b[i], |s, k| s - a.v[k] * x[a.ci[k]]))
        .collect();
    for (x, d) in x.iter_mut().zip(f.solve(&r)) {
        *x = *x + d;
    }
    Ok(x)
}

/// Whether LU is multifrontal: A's pattern mostly symmetric (g its graph), or as ZLUDA_SPLU_MF=0 / 1 says
fn use_mf<N: Sc>(a: &Csr<N>, g: &[Vec<usize>]) -> bool {
    let off = (0..a.n).map(|i| a.ci[a.rp[i]..a.rp[i + 1]].iter().filter(|&&j| j != i).count()).sum::<usize>();
    // the pairs of entries mirrored: those off the diagonal less the graph's edges
    let pairs = off.saturating_sub(g.iter().map(Vec::len).sum::<usize>() / 2);
    match std::env::var("ZLUDA_SPLU_MF").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => 2 * pairs >= (MF_SYMMETRY * off as f64) as usize,
    }
}

/// An LU for repeated solves
pub(super) enum AnyLu<N> {
    Mf(Mf<N>),
    Left(Lu<N>),
}

impl<N: Sc> AnyLu<N> {
    pub(super) fn solve(&self, b: &[N]) -> Vec<N> {
        match self {
            AnyLu::Mf(f) => f.solve(b),
            AnyLu::Left(f) => f.solve(b),
        }
    }
}

/// The LU of a matrix meant to be nearly singular (inverse iteration's A - mu I): multifrontal for a mostly
/// symmetric pattern (any nonzero pivot taken), else (or where that finds no pivot) left-looking with a pivot at or
/// below `tiny` replaced by `tiny`
pub(super) fn lu_shifted<N: Sc>(a: &Csr<N>, tiny: f64) -> Result<AnyLu<N>, usize> {
    let g = more::sym_graph(a.n, &a.rp, &a.ci);
    if use_mf(a, &g) {
        if let Ok(f) = mf_lu(a, g, 0.0) {
            return Ok(AnyLu::Mf(f));
        }
    }
    lu_factor(a, 0.0, Some(tiny), true, 1.0).map(AnyLu::Left)
}

/// A multifrontal LU: B = A(q, q), its fronts' pivots in turn (B's rows `rows[t]` and columns `cols[t]` of each
/// front's first `np` positions) give P B Q = L U
pub(super) struct Mf<N> {
    q: Vec<usize>,
    fronts: Vec<Front<N>>,
}

struct Front<N> {
    rows: Vec<usize>,
    cols: Vec<usize>,
    np: usize,
    /// the pivot columns, all the front's rows (column-major): U11 on and above the diagonal, L below it
    l: Vec<N>,
    /// U's rows right of the pivot columns (row-major, np x (m - np))
    u: Vec<N>,
}

/// A front's contribution to its parent: rows and columns (the first `nd` of each delayed pivots), the values
struct Cb<N> {
    rows: Vec<usize>,
    cols: Vec<usize>,
    nd: usize,
    v: Vec<N>,
}

/// The pivot threshold: a fully summed entry is a pivot when at least this fraction of its column's largest
const MF_THRESHOLD: f64 = 0.1;

/// The structural symmetry (the fraction of entries off the diagonal whose mirror is an entry) from which LU is
/// multifrontal
const MF_SYMMETRY: f64 = 0.5;

/// The multifrontal LU of A: the supernodes of the Cholesky factor of A + A^T's pattern (fill-reducing order, the
/// elimination tree postordered) are the fronts; each front gathers its entries of B and its children's
/// contributions into a dense matrix and factors its fully summed rows and columns with threshold partial pivoting
/// among the fully summed rows, a column without an acceptable pivot passed (delayed) to the parent
fn mf_lu<N: Sc>(a: &Csr<N>, g: Vec<Vec<usize>>, tol: f64) -> Result<Mf<N>, usize> {
    let n = a.n;
    let mut q = more::fill_order(&g);
    let Symb { sf, rows: srows, parent, .. } = symbolic(n, &mut q, true, |p| {
        let pinv = inverse(p);
        let mut up = vec![Vec::new(); n];
        for (v, adj) in g.iter().enumerate() {
            for &w in adj {
                if pinv[w] < pinv[v] {
                    up[pinv[v]].push(pinv[w]);
                }
            }
        }
        up
    });
    drop(g);
    let ns = sf.len() - 1;
    // B's entries by the smaller of their row and column
    let qinv = inverse(&q);
    let mut ent: Vec<Vec<(usize, usize, N)>> = vec![Vec::new(); n];
    for i in 0..n {
        for k in a.rp[i]..a.rp[i + 1] {
            let (r, c) = (qinv[i], qinv[a.ci[k]]);
            ent[r.min(c)].push((r, c, a.v[k]));
        }
    }
    let none = usize::MAX;
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); ns];
    for s in 0..ns {
        if parent[s] != none {
            kids[parent[s]].push(s);
        }
    }
    let mut cbs: Vec<Option<Cb<N>>> = (0..ns).map(|_| None).collect();
    let mut fronts = Vec::with_capacity(ns);
    let mut rpos = vec![0usize; n];
    let mut cpos = vec![0usize; n];
    let mut done = 0;
    for s in 0..ns {
        let (f, e) = (sf[s], sf[s + 1]);
        let below = &srows[s][e - f..];
        let kcb: Vec<Cb<N>> = kids[s].iter().map(|&c| cbs[c].take().unwrap()).collect();
        // fully summed: the children's delayed pivots and this supernode's columns; then the rows below
        let mut fr: Vec<usize> = kcb.iter().flat_map(|c| c.rows[..c.nd].iter().copied()).collect();
        let mut fc: Vec<usize> = kcb.iter().flat_map(|c| c.cols[..c.nd].iter().copied()).collect();
        fr.extend(f..e);
        fc.extend(f..e);
        let k = fr.len();
        fr.extend_from_slice(below);
        fc.extend_from_slice(below);
        let m = fr.len();
        for t in 0..m {
            rpos[fr[t]] = t;
            cpos[fc[t]] = t;
        }
        let mut fm = vec![N::ZERO; m * m];
        for c in f..e {
            for &(i, j, v) in &ent[c] {
                let t = &mut fm[cpos[j] * m + rpos[i]];
                *t = *t + v;
            }
        }
        for cb in &kcb {
            let mc = cb.rows.len();
            let rp: Vec<usize> = cb.rows.iter().map(|&i| rpos[i]).collect();
            for (b, &j) in cb.cols.iter().enumerate() {
                let col = &mut fm[cpos[j] * m..(cpos[j] + 1) * m];
                for (&r, &v) in rp.iter().zip(&cb.v[b * mc..(b + 1) * mc]) {
                    col[r] = col[r] + v;
                }
            }
        }
        drop(kcb);
        let np = front_lu(m, k, &mut fm, &mut fr, &mut fc, tol, below.is_empty());
        if below.is_empty() && np < k {
            return Err(done + np);
        }
        done += np;
        let mc = m - np;
        if mc > 0 {
            let mut v = vec![N::ZERO; mc * mc];
            for c in 0..mc {
                v[c * mc..(c + 1) * mc].copy_from_slice(&fm[(np + c) * m + np..(np + c + 1) * m]);
            }
            cbs[s] = Some(Cb { rows: fr[np..].to_vec(), cols: fc[np..].to_vec(), nd: k - np, v });
        }
        let mut u = vec![N::ZERO; np * mc];
        for c in 0..mc {
            for t in 0..np {
                u[t * mc + c] = fm[(np + c) * m + t];
            }
        }
        fm.truncate(np * m);
        fronts.push(Front { rows: fr, cols: fc, np, l: fm, u });
    }
    Ok(Mf { q, fronts })
}

/// Factors a front (m x m column-major; rows and columns 0..k fully summed; `rows` / `cols` its row and column
/// numbers, permuted with it): blocked, each panel left-looking column by column, a column's pivot the largest
/// fully summed entry if at least MF_THRESHOLD of the column's largest and above tol, else the column moved past the
/// fully summed ones not yet tried (delayed: with the root, where nothing can be delayed, that ends it); then the
/// rest by the panel's rank update, columns on threads. The number of pivots
fn front_lu<N: Sc>(m: usize, k: usize, a: &mut [N], rows: &mut [usize], cols: &mut [usize], tol: f64, root: bool)
    -> usize {
    const NB: usize = 32;
    let mut tmp = vec![N::ZERO; m];
    let mut j0 = 0;
    let mut kend = k;
    while j0 < kend {
        let ps = j0;
        while j0 < kend && j0 - ps < NB {
            // the candidate at j0, brought up to date with the panel's pivots
            tmp.copy_from_slice(&a[j0 * m..(j0 + 1) * m]);
            for t in ps..j0 {
                let ut = tmp[t];
                if ut.abs() == 0.0 {
                    continue;
                }
                for (x, &l) in tmp[t + 1..].iter_mut().zip(&a[t * m + t + 1..(t + 1) * m]) {
                    *x = *x - l * ut;
                }
            }
            let mut best = -1.0;
            let mut p = j0;
            for (i, v) in tmp.iter().enumerate().take(k).skip(j0) {
                let v = v.abs();
                if v > best {
                    best = v;
                    p = i;
                }
            }
            let colmax = tmp[k..].iter().fold(best, |x, v| x.max(v.abs()));
            if best > tol && best >= MF_THRESHOLD * colmax {
                a[j0 * m..(j0 + 1) * m].copy_from_slice(&tmp);
                if p != j0 {
                    for c in 0..m {
                        a.swap(c * m + j0, c * m + p);
                    }
                    rows.swap(j0, p);
                }
                let d = a[j0 * m + j0];
                for x in a[j0 * m + j0 + 1..(j0 + 1) * m].iter_mut() {
                    *x = x.div(d);
                }
                j0 += 1;
            } else {
                if root {
                    return j0;
                }
                kend -= 1;
                if kend != j0 {
                    let (x, y) = a.split_at_mut(kend * m);
                    x[j0 * m..(j0 + 1) * m].swap_with_slice(&mut y[..m]);
                    cols.swap(j0, kend);
                }
            }
        }
        // the rest: U's rows of the panel and the rank update below them
        if j0 > ps {
            let (lc, rest) = a.split_at_mut(j0 * m);
            let lc: &[N] = lc;
            par_groups(rest, m, 4, 2 * (m - j0) * (m - ps) * (j0 - ps), |_, cols| lu_cols(cols, m, lc, ps, j0));
        }
    }
    j0
}

impl<N: Sc> Mf<N> {
    /// x = A^-1 b: L y = P B's right side, U z = y, by the fronts in turn and back
    fn solve(&self, b: &[N]) -> Vec<N> {
        let n = self.q.len();
        let mut y: Vec<N> = self.q.iter().map(|&i| b[i]).collect();
        for fr in &self.fronts {
            let m = fr.rows.len();
            for t in 0..fr.np {
                let yt = y[fr.rows[t]];
                if yt.abs() == 0.0 {
                    continue;
                }
                for (&i, &l) in fr.rows[t + 1..].iter().zip(&fr.l[t * m + t + 1..(t + 1) * m]) {
                    y[i] = y[i] - l * yt;
                }
            }
        }
        let mut z = vec![N::ZERO; n];
        for fr in self.fronts.iter().rev() {
            let m = fr.rows.len();
            let (np, mc) = (fr.np, m - fr.np);
            for t in (0..np).rev() {
                let mut s = y[fr.rows[t]];
                for c in t + 1..np {
                    s = s - fr.l[c * m + t] * z[fr.cols[c]];
                }
                for (&j, &u) in fr.cols[np..].iter().zip(&fr.u[t * mc..(t + 1) * mc]) {
                    s = s - u * z[j];
                }
                z[fr.cols[t]] = s.div(fr.l[t * m + t]);
            }
        }
        let mut x = vec![N::ZERO; n];
        for (j, &i) in self.q.iter().enumerate() {
            x[i] = z[j];
        }
        x
    }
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
        par_groups(rest, m, 4, 2 * (m - j1) * (m - j1) * (j1 - j0), |_, cols| lu_cols(cols, m, lc, j0, j1));
        j0 = j1;
    }
    (perm, bad)
}

/// The threads to use: as many as the machine has, at most 8 (asked once: it reads files)
fn threads() -> usize {
    static T: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::thread::available_parallelism().map_or(1, |t| t.get()).min(8))
}

/// f(index, column) on each column (`len` entries, consecutive) of `data`, on as many threads as the machine has
/// (at most 8) when `work` (about the flops) is worth it
fn par_columns<N: Send>(data: &mut [N], len: usize, work: usize, f: impl Fn(usize, &mut [N]) + Sync) {
    par_groups(data, len, 1, work, f)
}

/// f(first index, columns) on each group of `g` consecutive columns (`len` entries each; the last group can be
/// smaller) of `data`, the groups spread over threads as par_columns
fn par_groups<N: Send>(data: &mut [N], len: usize, g: usize, work: usize, f: impl Fn(usize, &mut [N]) + Sync) {
    let len = len.max(1);
    let ncol = data.len() / len;
    let threads = threads().min(ncol.div_ceil(g));
    if threads <= 1 || work < 1 << 22 {
        data.chunks_mut(len * g).enumerate().for_each(|(c, x)| f(c * g, x));
        return;
    }
    let per = ncol.div_ceil(threads).div_ceil(g) * g;
    std::thread::scope(|sc| {
        for (t, part) in data.chunks_mut(per * len).enumerate() {
            let f = &f;
            sc.spawn(move || part.chunks_mut(len * g).enumerate().for_each(|(c, x)| f(t * per + c * g, x)));
        }
    });
}

/// x[t + 1..] -= L(t + 1.., t) x[t] for t in p0..p1 in turn, for each column x of `cols` (m entries each), L's
/// columns in `lc` (m entries each): four columns at a time, each of L's entries loaded once for them
fn lu_cols<N: Sc>(cols: &mut [N], m: usize, lc: &[N], p0: usize, p1: usize) {
    if cols.len() != 4 * m {
        for x in cols.chunks_mut(m) {
            for t in p0..p1 {
                let u = x[t];
                if u.abs() == 0.0 {
                    continue;
                }
                for (y, &l) in x[t + 1..].iter_mut().zip(&lc[t * m + t + 1..(t + 1) * m]) {
                    *y = *y - l * u;
                }
            }
        }
        return;
    }
    let (x0, r) = cols.split_at_mut(m);
    let (x1, r) = r.split_at_mut(m);
    let (x2, x3) = r.split_at_mut(m);
    for t in p0..p1 {
        let (u0, u1, u2, u3) = (x0[t], x1[t], x2[t], x3[t]);
        if u0.abs() == 0.0 && u1.abs() == 0.0 && u2.abs() == 0.0 && u3.abs() == 0.0 {
            continue;
        }
        let l = &lc[t * m + t + 1..(t + 1) * m];
        let n = l.len();
        let (y0, y1, y2, y3) = (&mut x0[t + 1..][..n], &mut x1[t + 1..][..n], &mut x2[t + 1..][..n], &mut x3[t + 1..][..n]);
        for i in 0..n {
            let v = l[i];
            y0[i] = y0[i] - v * u0;
            y1[i] = y1[i] - v * u1;
            y2[i] = y2[i] - v * u2;
            y3[i] = y3[i] - v * u3;
        }
    }
}

/// The reflectors j0..j1 (v(j) = 1 implicit, v below in `panel`'s column j, r entries each) applied in turn to the
/// four columns of `cols` (H^H x), each of v's entries loaded once for them
fn qr_cols4<N: Sc>(cols: &mut [N], r: usize, panel: &[N], taus: &[N], j0: usize, j1: usize) {
    let (x0, rest) = cols.split_at_mut(r);
    let (x1, rest) = rest.split_at_mut(r);
    let (x2, x3) = rest.split_at_mut(r);
    for j in j0..j1 {
        let tau = taus[j];
        if tau.abs() == 0.0 {
            continue;
        }
        let v = &panel[j * r + j + 1..(j + 1) * r];
        let n = v.len();
        let (mut s0, mut s1, mut s2, mut s3) = (x0[j], x1[j], x2[j], x3[j]);
        {
            let (y0, y1, y2, y3) = (&x0[j + 1..][..n], &x1[j + 1..][..n], &x2[j + 1..][..n], &x3[j + 1..][..n]);
            for i in 0..n {
                let vc = v[i].conj();
                s0 = s0 + vc * y0[i];
                s1 = s1 + vc * y1[i];
                s2 = s2 + vc * y2[i];
                s3 = s3 + vc * y3[i];
            }
        }
        let tc = tau.conj();
        let (f0, f1, f2, f3) = (tc * s0, tc * s1, tc * s2, tc * s3);
        x0[j] = x0[j] - f0;
        x1[j] = x1[j] - f1;
        x2[j] = x2[j] - f2;
        x3[j] = x3[j] - f3;
        let (y0, y1, y2, y3) = (&mut x0[j + 1..][..n], &mut x1[j + 1..][..n], &mut x2[j + 1..][..n], &mut x3[j + 1..][..n]);
        for i in 0..n {
            let vi = v[i];
            y0[i] = y0[i] - vi * f0;
            y1[i] = y1[i] - vi * f1;
            y2[i] = y2[i] - vi * f2;
            y3[i] = y3[i] - vi * f3;
        }
    }
}

/// The first `nc` columns of the lower Cholesky factor of a Hermitian matrix (m x nc column-major, the lower
/// triangle of its leading nc x nc block and the rows below it) in place, blocked right-looking; Err(j) at the first
/// pivot that is not positive (columns before j done)
fn dense_chol<N: Sc>(m: usize, nc: usize, a: &mut [N]) -> Result<(), usize> {
    const NB: usize = 48;
    let mut j0 = 0;
    while j0 < nc {
        let j1 = (j0 + NB).min(nc);
        for j in j0..j1 {
            let d = a[j + j * m].real();
            if d.is_nan() || d <= 0.0 {
                return Err(j);
            }
            let d = d.sqrt();
            a[j + j * m] = N::re(d);
            for x in a[j * m + j + 1..j * m + m].iter_mut() {
                *x = x.scale(1.0 / d);
            }
            // the rest of the panel: A(c.., c) -= L(c.., j) conj(L(c, j))
            let (lc, rc) = a.split_at_mut((j + 1) * m);
            let l = &lc[j * m..];
            for c in j + 1..j1 {
                let u = l[c].conj();
                if u.abs() == 0.0 {
                    continue;
                }
                let col = &mut rc[(c - j - 1) * m..(c - j) * m];
                for (t, &lv) in col[c..].iter_mut().zip(&l[c..m]) {
                    *t = *t - lv * u;
                }
            }
        }
        // the trailing columns, spread over threads: A(c.., c) -= L(c.., j0..j1) L(c, j0..j1)^H
        let (lc, rest) = a[..nc * m].split_at_mut(j1 * m);
        let lc: &[N] = lc;
        par_columns(rest, m, (m - j1) * (nc - j1) * (j1 - j0), |i, col| {
            let c = j1 + i;
            for j in j0..j1 {
                let l = &lc[j * m..(j + 1) * m];
                let u = l[c].conj();
                if u.abs() == 0.0 {
                    continue;
                }
                for (t, &lv) in col[c..].iter_mut().zip(&l[c..]) {
                    *t = *t - lv * u;
                }
            }
        });
        j0 = j1;
    }
    Ok(())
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

/// x = A^-1 b by sparse QR: multifrontal Householder (ZLUDA_SPQR_MF=0: Givens row by row); Err(step) when
/// |R(step, step)| is at or below tol (or R has no row there)
pub(super) fn qr_solve<N: Sc>(a: &Csr<N>, b: &[N], tol: f64) -> Result<Vec<N>, usize> {
    let q = qr_order(a);
    if std::env::var("ZLUDA_SPQR_MF").as_deref() == Ok("0") {
        givens_qr_solve(a, b, tol, q)
    } else {
        mf_qr_solve(a, b, tol, q)
    }
}

/// QR's fill-reducing column order: of A^T A's pattern (columns sharing a row), or of A + A^T's when that would be
/// large
fn qr_order<N: Sc>(a: &Csr<N>) -> Vec<usize> {
    let n = a.n;
    let work: usize = (0..n).map(|i| (a.rp[i + 1] - a.rp[i]).pow(2)).sum();
    if work <= ATA_LIMIT {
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
    }
}

/// A's rows: sorted, duplicates summed, exact zeros dropped (A's own column numbers)
fn clean_rows<N: Sc>(a: &Csr<N>) -> Vec<Vec<(usize, N)>> {
    rows_of(a.n, &a.rp, &a.ci, &a.v)
}

/// The rows of the m-row CSR matrix (rp, ci, v): sorted, duplicates summed, exact zeros dropped
pub(super) fn rows_of<N: Sc>(m: usize, rp: &[usize], ci: &[usize], v: &[N]) -> Vec<Vec<(usize, N)>> {
    (0..m)
        .map(|i| {
            let mut r: Vec<(usize, N)> = (rp[i]..rp[i + 1]).map(|k| (ci[k], v[k])).collect();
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
        .collect()
}

/// x = A^-1 b by multifrontal QR (b carried through the fronts, Q not kept)
fn mf_qr_solve<N: Sc>(a: &Csr<N>, b: &[N], tol: f64, q: Vec<usize>) -> Result<Vec<N>, usize> {
    let f = mf_qr(clean_rows(a), a.n, q, true, Some(b), false);
    if let Some(j) = f.rdiag().iter().position(|d| d.abs() <= tol) {
        return Err(j);
    }
    let c: Vec<Vec<N>> = f.fronts.iter().map(|fr| fr.c.clone()).collect();
    Ok(f.back(&c))
}

/// Multifrontal Householder QR of A Q (A m x n by its rows; Q the column order q, its elimination tree postordered
/// first when `post`), R n x n
pub(super) struct MfQr<N> {
    q: Vec<usize>,
    sf: Vec<usize>,
    /// each front's columns (steps), its pivotal ones first
    scols: Vec<Vec<usize>>,
    /// each front's rows of A, and the children whose leftover rows it stacks after them, in order
    own: Vec<Vec<usize>>,
    kids: Vec<Vec<usize>>,
    fronts: Vec<QrFront<N>>,
}

struct QrFront<N> {
    /// the rows stacked (zero rows added up to the pivotal columns), the leftover rows passed to the parent
    mf: usize,
    rcb: usize,
    /// R's rows (pivotal columns x the front's columns, row-major)
    rv: Vec<N>,
    /// Q^H b there (when b was given)
    c: Vec<N>,
    /// the reflectors (kept: mf x pivotal columns, column-major, below the diagonal) and their factors
    v: Vec<N>,
    taus: Vec<N>,
}

/// The multifrontal Householder QR (see `MfQr`): the fronts are the supernodes of R's structure (that of the
/// Cholesky factor of (A Q)^T A Q, from a pattern with an entry (leftmost(i), k) for each column k of each row i,
/// so the product is never formed); a row of A goes to the front of its leftmost column (with its entry of b), and
/// each front stacks its rows and its children's leftover rows into a dense matrix whose blocked Householder QR of
/// its pivotal columns gives R's rows there and the rows passed to the parent. A front with fewer rows than pivotal
/// columns gets zero rows (R's diagonal 0 there). With `keep` the reflectors are kept, for Q^H b of later b.
pub(super) fn mf_qr<N: Sc>(arows: Vec<Vec<(usize, N)>>, n: usize, mut q: Vec<usize>, post: bool, b: Option<&[N]>,
                           keep: bool) -> MfQr<N> {
    let none = usize::MAX;
    let Symb { sf, sn, rows: scols, parent } = symbolic(n, &mut q, post, |p| {
        let pinv = inverse(p);
        let mut up: Vec<Vec<usize>> = (0..n).map(|k| vec![k]).collect();
        for r in &arows {
            if let Some(lm) = r.iter().map(|e| pinv[e.0]).min() {
                for &(c, _) in r {
                    if pinv[c] != lm {
                        up[pinv[c]].push(lm);
                    }
                }
            }
        }
        up
    });
    let ns = sf.len() - 1;
    let qinv = inverse(&q);
    let mut own: Vec<Vec<usize>> = vec![Vec::new(); ns];
    for (i, r) in arows.iter().enumerate() {
        if let Some(lm) = r.iter().map(|e| qinv[e.0]).min() {
            own[sn[lm]].push(i);
        }
    }
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); ns];
    for s in 0..ns {
        if parent[s] != none {
            kids[parent[s]].push(s);
        }
    }
    // a front's leftover rows: rows x its columns past the pivotal ones (column-major), and their entries of b
    let mut cbs: Vec<Option<(Vec<N>, Vec<N>)>> = (0..ns).map(|_| None).collect();
    let mut fronts: Vec<QrFront<N>> = Vec::with_capacity(ns);
    let mut cpos = vec![0usize; n];
    for s in 0..ns {
        let (f, e) = (sf[s], sf[s + 1]);
        let cols = &scols[s];
        let (nf, np) = (cols.len(), e - f);
        for (t, &c) in cols.iter().enumerate() {
            cpos[c] = t;
        }
        let rows = own[s].len() + kids[s].iter().map(|&c| fronts[c].rcb).sum::<usize>();
        let mf = rows.max(np);
        let mut fm = vec![N::ZERO; mf * nf];
        let mut bf = vec![N::ZERO; mf];
        for (t, &i) in own[s].iter().enumerate() {
            for &(c, v) in &arows[i] {
                fm[cpos[qinv[c]] * mf + t] = v;
            }
            if let Some(b) = b {
                bf[t] = b[i];
            }
        }
        let mut t0 = own[s].len();
        for &c in &kids[s] {
            let r = fronts[c].rcb;
            if r == 0 {
                continue;
            }
            let (v, bv) = cbs[c].take().unwrap();
            let ccols = &scols[c][sf[c + 1] - sf[c]..];
            for (k, &col) in ccols.iter().enumerate() {
                fm[cpos[col] * mf + t0..cpos[col] * mf + t0 + r].copy_from_slice(&v[k * r..(k + 1) * r]);
            }
            bf[t0..t0 + r].copy_from_slice(&bv);
            t0 += r;
        }
        let taus = dense_qr(mf, nf, np, &mut fm, &mut bf);
        let mut rv = vec![N::ZERO; np * nf];
        for t in 0..np {
            for c in t..nf {
                rv[t * nf + c] = fm[c * mf + t];
            }
        }
        // the rows below the pivotal ones, as far as they can be nonzero (upper trapezoidal), to the parent
        let rcb = if parent[s] != none { mf.min(nf) - np } else { 0 };
        if rcb > 0 {
            let mut v = vec![N::ZERO; rcb * (nf - np)];
            for k in 0..nf - np {
                v[k * rcb..(k + 1) * rcb].copy_from_slice(&fm[(np + k) * mf + np..(np + k) * mf + np + rcb]);
            }
            cbs[s] = Some((v, bf[np..np + rcb].to_vec()));
        }
        bf.truncate(if b.is_some() { np } else { 0 });
        fm.truncate(if keep { np * mf } else { 0 });
        fronts.push(QrFront { mf, rcb, rv, c: bf, v: fm, taus: if keep { taus } else { Vec::new() } });
    }
    MfQr { q, sf, scols, own, kids, fronts }
}

impl<N: Sc> MfQr<N> {
    /// R's diagonal, by step
    pub(super) fn rdiag(&self) -> Vec<N> {
        let mut d = Vec::with_capacity(self.q.len());
        for (s, fr) in self.fronts.iter().enumerate() {
            let (np, nf) = (self.sf[s + 1] - self.sf[s], self.scols[s].len());
            d.extend((0..np).map(|t| fr.rv[t * nf + t]));
        }
        d
    }

    /// Q^H b by fronts (the reflectors kept), as the factorization stacked the rows
    pub(super) fn qh(&self, b: &[N]) -> Vec<Vec<N>> {
        let mut out: Vec<Vec<N>> = Vec::with_capacity(self.fronts.len());
        let mut left: Vec<Vec<N>> = vec![Vec::new(); self.fronts.len()];
        for (s, fr) in self.fronts.iter().enumerate() {
            let np = self.sf[s + 1] - self.sf[s];
            let mf = fr.mf;
            let mut bf = vec![N::ZERO; mf];
            for (t, &i) in self.own[s].iter().enumerate() {
                bf[t] = b[i];
            }
            let mut t0 = self.own[s].len();
            for &c in &self.kids[s] {
                let l = std::mem::take(&mut left[c]);
                bf[t0..t0 + l.len()].copy_from_slice(&l);
                t0 += l.len();
            }
            for j in 0..np {
                let tau = fr.taus[j];
                if tau.abs() == 0.0 {
                    continue;
                }
                let v = &fr.v[j * mf + j + 1..(j + 1) * mf];
                let mut acc = bf[j];
                for (vi, xi) in v.iter().zip(&bf[j + 1..]) {
                    acc = acc + vi.conj() * *xi;
                }
                let g = tau.conj() * acc;
                bf[j] = bf[j] - g;
                for (vi, xi) in v.iter().zip(&mut bf[j + 1..]) {
                    *xi = *xi - *vi * g;
                }
            }
            left[s] = bf[np..np + fr.rcb].to_vec();
            bf.truncate(np);
            out.push(bf);
        }
        out
    }

    /// x (A's column numbers) from R x = c (by fronts)
    pub(super) fn back(&self, c: &[Vec<N>]) -> Vec<N> {
        let n = self.q.len();
        let mut z = vec![N::ZERO; n];
        for (s, fr) in self.fronts.iter().enumerate().rev() {
            let cols = &self.scols[s];
            let nf = cols.len();
            for t in (0..self.sf[s + 1] - self.sf[s]).rev() {
                let row = &fr.rv[t * nf..(t + 1) * nf];
                let mut acc = c[s][t];
                for (&col, &v) in cols[t + 1..].iter().zip(&row[t + 1..]) {
                    acc = acc - v * z[col];
                }
                z[cols[t]] = acc.div(row[t]);
            }
        }
        let mut out = vec![N::ZERO; n];
        for (k, &col) in self.q.iter().enumerate() {
            out[col] = z[k];
        }
        out
    }
}

/// x = A^-1 b by Givens QR of A Q; Err(step) when |R(step, step)| is at or below tol (or R has no row there)
fn givens_qr_solve<N: Sc>(a: &Csr<N>, b: &[N], tol: f64, q: Vec<usize>) -> Result<Vec<N>, usize> {
    let n = a.n;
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
        let _ = dense_qr(r, m, m, &mut sm, &mut tb);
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

/// Householder QR of the first np columns of the column-major r x m `a` (np <= r, m) in place, R in its upper
/// trapezoid (the reflectors applied to the columns after), and b := Q^H b. By panels of NB columns: a panel's
/// reflectors within it, then applied to each later column in turn (one column of the trailing matrix in cache
/// for all of them)
fn dense_qr<N: Sc>(r: usize, m: usize, np: usize, a: &mut [N], b: &mut [N]) -> Vec<N> {
    const NB: usize = 32;
    let mut taus = vec![N::ZERO; np];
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
    while j0 < np {
        let j1 = (j0 + NB).min(np);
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
        let (panel, rest) = a[..m * r].split_at_mut(j1 * r);
        let (panel, taus_): (&[N], &[N]) = (panel, &taus);
        let each = |x: &mut [N]| {
            for j in j0..j1 {
                if taus_[j].abs() != 0.0 {
                    apply(&panel[j * r..(j + 1) * r], taus_[j], j, x);
                }
            }
        };
        par_groups(rest, r, 4, 4 * (m - j1) * (r - j0) * (j1 - j0), |_, x| {
            if x.len() == 4 * r {
                qr_cols4(x, r, panel, taus_, j0, j1)
            } else {
                x.chunks_mut(r).for_each(each)
            }
        });
        each(b);
        j0 = j1;
    }
    taus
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
