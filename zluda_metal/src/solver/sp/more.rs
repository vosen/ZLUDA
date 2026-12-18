//! The rest of cusolverSp: batched QR (csrqrsvBatched with its info object, analysis and buffer query), the Host
//! reorderings (symrcm, symmdq, symamd, metisnd) and csrperm, csrzfd (zero-free diagonal), csrlsqvqr (least
//! squares by column-pivoted QR) and csreigs (eigenvalues inside a box).
//!
//! All of it runs on the host, in f64 / complex f64 like the rest of this module. Permutation vectors are 0-based
//! whatever the matrix's index base. The orderings are valid fill-reducing / bandwidth-reducing permutations built
//! from the published algorithms (reverse Cuthill-McKee from a pseudo-peripheral node; approximate minimum degree
//! on the quotient graph, used for both symmdq and symamd; nested dissection by level-structure separators down to
//! small parts ordered by minimum degree, metisnd's options ignored), so they are not bit-identical to NVIDIA's. The graph of the reorderings is that of A + A^T without the diagonal.

use super::*;
use std::collections::{BinaryHeap, HashSet, VecDeque};
use std::cmp::Reverse;

// ------------------------------------------------------------------------------------------------ dense helpers

/// The dense column-major m x n copy of an m x n CSR matrix (duplicates summed), values from `v`
pub(super) fn dense_of<T: El>(m: usize, n: usize, rp: &[usize], ci: &[usize], v: &[T]) -> Vec<T::N> {
    let mut a = vec![T::N::ZERO; m * n];
    for i in 0..m {
        for k in rp[i]..rp[i + 1] {
            let p = i + ci[k] * m;
            a[p] = a[p] + v[k].get();
        }
    }
    a
}

pub(super) fn check_size(m: usize, n: usize, elem: usize) -> R {
    if (m as u64) * (n as u64) * elem as u64 > 1 << 30 {
        return Err(CUSOLVER_STATUS_ALLOC_FAILED);
    }
    Ok(())
}

/// Householder QR (with column pivoting if `pivot`) of the m x n (m >= n) column-major A, in place: R in the upper
/// triangle, reflector j's v (v(j) = 1) below the diagonal, H_j = I - tau_j v v^H. Returns (perm, rank, tau):
/// A(:, perm) = Q R; rank is the number of leading pivots |R(j, j)| > tol when pivoting (no reflectors past it), n
/// otherwise
pub(super) fn qr_factor<N: Sc>(m: usize, n: usize, a: &mut [N], pivot: bool, tol: f64) -> (Vec<usize>, usize, Vec<N>) {
    let mut perm: Vec<usize> = (0..n).collect();
    let mut taus = vec![N::ZERO; n];
    let mut rank = n;
    let mut cn = vec![0.0f64; n];
    for j in 0..n {
        if pivot {
            // the remaining column of largest norm (recomputed: no downdating error)
            for k in j..n {
                cn[k] = (j..m).map(|i| a[i + k * m].abs().powi(2)).sum();
            }
            let mut best = j;
            for k in j + 1..n {
                if cn[k] > cn[best] {
                    best = k;
                }
            }
            if best != j {
                for i in 0..m {
                    a.swap(i + j * m, i + best * m);
                }
                perm.swap(j, best);
                cn.swap(j, best);
            }
            if cn[j].sqrt() <= tol {
                rank = j;
                break;
            }
        }
        let col = |i: usize| i + j * m;
        let norm = (j..m).map(|i| a[col(i)].abs().powi(2)).sum::<f64>().sqrt();
        if norm == 0.0 {
            continue;
        }
        let alpha = a[col(j)];
        // alpha / |alpha| (exact for subnormal alpha, whose reciprocal would overflow)
        let ph = if alpha.abs() == 0.0 { N::ONE } else { alpha.div(N::re(alpha.abs())) };
        let beta = ph.scale(-norm);
        let v0 = alpha - beta;
        for i in j + 1..m {
            a[col(i)] = a[col(i)].div(v0);
        }
        let tau = (beta - alpha).div(beta);
        taus[j] = tau;
        a[col(j)] = beta;
        let v = |a: &[N], i: usize| if i == j { N::ONE } else { a[col(i)] };
        for k in j + 1..n {
            let mut s = N::ZERO;
            for i in j..m {
                s = s + v(a, i).conj() * a[i + k * m];
            }
            let f = tau.conj() * s;
            for i in j..m {
                a[i + k * m] = a[i + k * m] - v(a, i) * f;
            }
        }
    }
    (perm, rank, taus)
}

/// b := Q^H b with the reflectors qr_factor left in a (tau 0: none)
pub(super) fn apply_qh<N: Sc>(m: usize, a: &[N], taus: &[N], b: &mut [N]) {
    for (j, &tau) in taus.iter().enumerate() {
        if tau.abs() == 0.0 {
            continue;
        }
        let v = |i: usize| if i == j { N::ONE } else { a[i + j * m] };
        let mut s = N::ZERO;
        for i in j..m {
            s = s + v(i).conj() * b[i];
        }
        let f = tau.conj() * s;
        for i in j..m {
            b[i] = b[i] - v(i) * f;
        }
    }
}

/// qr_factor, then b := Q^H b: (perm, rank)
fn qr_ls<N: Sc>(m: usize, n: usize, a: &mut [N], b: &mut [N], pivot: bool, tol: f64) -> (Vec<usize>, usize) {
    let (perm, rank, taus) = qr_factor(m, n, a, pivot, tol);
    apply_qh(m, a, &taus, b);
    (perm, rank)
}

/// z = R(0..r, 0..r)^-1 c(0..r) after qr_ls, scattered through perm into x (n), zeros past the rank
pub(super) fn back_solve<N: Sc>(m: usize, n: usize, a: &[N], c: &[N], perm: &[usize], r: usize) -> Vec<N> {
    let mut z: Vec<N> = c[..r].to_vec();
    for j in (0..r).rev() {
        z[j] = z[j].div(a[j + j * m]);
        for i in 0..j {
            z[i] = z[i] - a[i + j * m] * z[j];
        }
    }
    let mut x = vec![N::ZERO; n];
    for k in 0..r {
        x[perm[k]] = z[k];
    }
    x
}

// ------------------------------------------------------------------------------------------------ batched QR

pub use super::low::Info as CsrqrInfo;
pub type csrqrInfo_t = *mut CsrqrInfo;

unsafe fn analysed(info: csrqrInfo_t, m: c_int, n: c_int, nnz: c_int) -> R {
    let info = info.as_ref().ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    if info.dims != Some((m, n, nnz)) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    Ok(())
}

/// csrqrsvBatched: x_j = argmin |A_j x - b_j| (A_j m x n, m >= n, one pattern; values at j nnz, b at j m, x at j n)
#[allow(clippy::too_many_arguments)]
unsafe fn qrsv_batched<T: El>(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, descr: Descr, vals: *const T,
                              rowptr: *const c_int, colind: *const c_int, b: *const T, x: *mut T, batch: c_int,
                              info: csrqrInfo_t) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    if m < n || batch < 0 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    analysed(info, m, n, nnz)?;
    let (rp, ci) = structure_mn(m, n, nnz, descr, rowptr, colind, false)?;
    let (m, n, nnz, batch) = (m as usize, n as usize, nnz as usize, batch as usize);
    check_size(m, n, std::mem::size_of::<T::N>())?;
    let v = std::slice::from_raw_parts(at(vals, nnz * batch, false)?, nnz * batch);
    let bv = read_vec(b, m * batch, false)?;
    let mut out = Vec::with_capacity(n * batch);
    for j in 0..batch {
        let mut a = dense_of::<T>(m, n, &rp, &ci, &v[j * nnz..(j + 1) * nnz]);
        let mut c = bv[j * m..(j + 1) * m].to_vec();
        let (perm, _) = qr_ls(m, n, &mut a, &mut c, false, 0.0);
        out.extend(back_solve(m, n, &a, &c, &perm, n));
    }
    write_vec(x, &out, false)
}

// ------------------------------------------------------------------------------------------------ least squares, eigenvalues

/// csrlsqvqrHost: x = argmin |A x - b| by QR with column pivoting, the basic solution when A is rank deficient
/// (rank from tol); p[k] the column of A in position k (A(:, p) = Q R); min_norm = |A x - b|
#[allow(clippy::too_many_arguments)]
unsafe fn lsqvqr<T: El>(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, descr: Descr, vals: *const T,
                        rowptr: *const c_int, colind: *const c_int, b: *const T, tol: f64, rank: *mut c_int,
                        x: *mut T, p: *mut c_int, min_norm: *mut f64) -> R<()> {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    if m < n || tol < 0.0 || rank.is_null() || min_norm.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (rp, ci) = structure_mn(m, n, nnz, descr, rowptr, colind, true)?;
    let (mu, nu) = (m as usize, n as usize);
    check_size(mu, nu, std::mem::size_of::<T::N>())?;
    let v = std::slice::from_raw_parts(at(vals, nnz as usize, true)?, nnz as usize);
    let a0 = dense_of::<T>(mu, nu, &rp, &ci, v);
    let b0 = read_vec(b, mu, true)?;
    let (mut a, mut c) = (a0.clone(), b0.clone());
    let (perm, r) = qr_ls(mu, nu, &mut a, &mut c, true, tol);
    let xs = back_solve(mu, nu, &a, &c, &perm, r);
    // the residual from A itself
    let mut res = b0;
    for k in 0..nu {
        for i in 0..mu {
            res[i] = res[i] - a0[i + k * mu] * xs[k];
        }
    }
    write_vec(x, &xs, true)?;
    let po = std::slice::from_raw_parts_mut(at(p as *const c_int, nu, true)?, nu);
    for (d, s) in po.iter_mut().zip(&perm) {
        *d = *s as c_int;
    }
    *rank = r as c_int;
    *min_norm = norm(&res);
    Ok(())
}

/// The eigenvalues of a dense column-major m x m matrix
trait Eigs: Sc {
    fn eigs(m: usize, a: &[Self]) -> Result<Vec<(f64, f64)>, usize>;
}
impl Eigs for f64 {
    fn eigs(m: usize, a: &[f64]) -> Result<Vec<(f64, f64)>, usize> {
        let rm = (0..m * m).map(|k| a[(k % m) * m + k / m]).collect();
        super::super::geev::eigenvalues_real(m, rm)
    }
}
impl Eigs for Z {
    fn eigs(m: usize, a: &[Z]) -> Result<Vec<(f64, f64)>, usize> {
        let rm = (0..m * m).map(|k| { let z = a[(k % m) * m + k / m]; (z.0, z.1) }).collect();
        super::super::geev::eigenvalues_cx(m, rm)
    }
}

/// csreigsHost: the number of eigenvalues in the closed box [lb.re, ru.re] x [lb.im, ru.im] (all eigenvalues from
/// the dense QR algorithm, where cuSOLVER integrates a contour: a value on the box's edge may count differently)
#[allow(clippy::too_many_arguments)]
unsafe fn eigs_in_box<T: El>(h: cusolverSpHandle_t, m: c_int, nnz: c_int, descr: Descr, vals: *const T,
                             rowptr: *const c_int, colind: *const c_int, lb: (f64, f64), ru: (f64, f64),
                             num: *mut c_int) -> R
where
    T::N: Eigs,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    if num.is_null() || lb.0 > ru.0 || lb.1 > ru.1 {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let a = dense::<T>(m, nnz, descr, vals, rowptr, colind, true)?;
    let w = T::N::eigs(m as usize, &a).map_err(|_| CUSOLVER_STATUS_EXECUTION_FAILED)?;
    *num = w.iter().filter(|&&(re, im)| re >= lb.0 && re <= ru.0 && im >= lb.1 && im <= ru.1).count() as c_int;
    Ok(())
}

// ------------------------------------------------------------------------------------------------ graphs

/// The adjacency lists (sorted, no self loops) of A + A^T
pub(super) fn sym_graph(n: usize, rp: &[usize], ci: &[usize]) -> Vec<Vec<usize>> {
    let mut adj = vec![Vec::new(); n];
    for i in 0..n {
        for &j in &ci[rp[i]..rp[i + 1]] {
            if i != j {
                adj[i].push(j);
                adj[j].push(i);
            }
        }
    }
    for a in adj.iter_mut() {
        a.sort_unstable();
        a.dedup();
    }
    adj
}

/// BFS levels of the vertices reachable from s among those with inside(v): (levels, every visited vertex)
fn levels(adj: &[Vec<usize>], s: usize, inside: &dyn Fn(usize) -> bool, mark: &mut [u32], stamp: u32)
    -> Vec<Vec<usize>> {
    let mut ls = vec![vec![s]];
    mark[s] = stamp;
    loop {
        let mut next = Vec::new();
        for &u in ls.last().unwrap() {
            for &w in &adj[u] {
                if mark[w] != stamp && inside(w) {
                    mark[w] = stamp;
                    next.push(w);
                }
            }
        }
        if next.is_empty() {
            return ls;
        }
        ls.push(next);
    }
}

/// George and Liu's pseudo-peripheral node of s's component (degree counted within it), with its level structure
fn peripheral(adj: &[Vec<usize>], s: usize, inside: &dyn Fn(usize) -> bool, mark: &mut [u32], stamp: &mut u32)
    -> (usize, Vec<Vec<usize>>) {
    let deg = |v: usize| adj[v].iter().filter(|&&w| inside(w)).count();
    let mut r = s;
    *stamp += 1;
    let mut ls = levels(adj, r, inside, mark, *stamp);
    loop {
        let last = ls.last().unwrap();
        let x = *last.iter().min_by_key(|&&v| (deg(v), v)).unwrap();
        *stamp += 1;
        let lx = levels(adj, x, inside, mark, *stamp);
        if lx.len() > ls.len() {
            r = x;
            ls = lx;
        } else {
            return (r, ls);
        }
    }
}

/// Reverse Cuthill-McKee: p[k] = the vertex placed k-th
fn rcm(adj: &[Vec<usize>]) -> Vec<usize> {
    let n = adj.len();
    let mut mark = vec![0u32; n];
    let mut stamp = 0;
    let mut done = vec![false; n];
    let mut order = Vec::with_capacity(n);
    let mut by_deg: Vec<usize> = (0..n).collect();
    by_deg.sort_by_key(|&v| (adj[v].len(), v));
    for &seed in &by_deg {
        if done[seed] {
            continue;
        }
        let (start, _) = peripheral(adj, seed, &|_| true, &mut mark, &mut stamp);
        let mut q = VecDeque::from([start]);
        done[start] = true;
        while let Some(u) = q.pop_front() {
            order.push(u);
            let mut nb: Vec<usize> = adj[u].iter().copied().filter(|&w| !done[w]).collect();
            nb.sort_by_key(|&w| (adj[w].len(), w));
            for w in nb {
                done[w] = true;
                q.push_back(w);
            }
        }
    }
    order.reverse();
    order
}

/// Minimum degree on the explicit elimination graph (ties to the lower index): the elimination order
fn min_degree(adj: &[Vec<usize>]) -> Vec<usize> {
    let n = adj.len();
    let mut g: Vec<HashSet<usize>> = adj.iter().map(|a| a.iter().copied().collect()).collect();
    let mut gone = vec![false; n];
    let mut heap: BinaryHeap<Reverse<(usize, usize)>> = (0..n).map(|v| Reverse((g[v].len(), v))).collect();
    let mut order = Vec::with_capacity(n);
    while let Some(Reverse((d, v))) = heap.pop() {
        if gone[v] || d != g[v].len() {
            continue;
        }
        gone[v] = true;
        order.push(v);
        let nb: Vec<usize> = std::mem::take(&mut g[v]).into_iter().collect();
        for &u in &nb {
            g[u].remove(&v);
        }
        // the neighbours become a clique
        for (k, &u) in nb.iter().enumerate() {
            for &w in &nb[k + 1..] {
                if g[u].insert(w) {
                    g[w].insert(u);
                }
            }
        }
        for &u in &nb {
            heap.push(Reverse((g[u].len(), u)));
        }
    }
    order
}

/// Approximate minimum degree (Amestoy, Davis and Duff) on the quotient graph: an eliminated vertex becomes an
/// element (the set of its uneliminated neighbours, absorbing the elements it was adjacent to), so the elimination
/// graph's cliques are never formed; a vertex's degree is bounded by its own neighbours, the new element and the
/// parts of its other elements outside the new one (|Le \ Lp|), elements inside the new one being absorbed. Time
/// about that of the factor's fill (explicit minimum degree, by cliques: 205 s on a random 8000 x 8000 at 5 per
/// row, 96 s on a 30^3 grid; this, the variables in lists by degree: 0.13 s and 0.17 s).
pub(super) fn amd(adj: &[Vec<usize>]) -> Vec<usize> {
    amd_within(adj, f64::INFINITY).unwrap()
}

/// amd, given up (None) once the factor's fill passes `limit` (as counted by the new elements' sizes)
fn amd_within(adj: &[Vec<usize>], limit: f64) -> Option<Vec<usize>> {
    let n = adj.len();
    let none = usize::MAX;
    let mut a: Vec<Vec<usize>> =
        adj.iter().enumerate().map(|(i, l)| l.iter().copied().filter(|&j| j != i).collect()).collect();
    let mut el: Vec<Vec<usize>> = vec![Vec::new(); n]; // a variable's elements
    let mut le: Vec<Vec<usize>> = vec![Vec::new(); n]; // an element's variables (all uneliminated)
    let mut elim = vec![false; n];
    let mut absorbed = vec![false; n];
    let mut deg: Vec<usize> = a.iter().map(|l| l.len()).collect();
    // the variables by degree: doubly linked lists
    let (mut head, mut next, mut prev) = (vec![none; n.max(1)], vec![none; n], vec![none; n]);
    let insert = |head: &mut [usize], next: &mut [usize], prev: &mut [usize], v: usize, d: usize| {
        next[v] = head[d];
        prev[v] = none;
        if head[d] != none {
            prev[head[d]] = v;
        }
        head[d] = v;
    };
    let remove = |head: &mut [usize], next: &mut [usize], prev: &mut [usize], v: usize, d: usize| {
        if prev[v] != none {
            next[prev[v]] = next[v];
        } else {
            head[d] = next[v];
        }
        if next[v] != none {
            prev[next[v]] = prev[v];
        }
    };
    for v in (0..n).rev() {
        deg[v] = deg[v].min(n - 1);
        insert(&mut head, &mut next, &mut prev, v, deg[v]);
    }
    let mut mindeg = 0;
    let mut fill = 0.0;
    let mut mark = vec![0u32; n];
    let mut wmark = vec![0u32; n];
    let mut w = vec![0usize; n];
    let mut order = Vec::with_capacity(n);
    let mut lp: Vec<usize> = Vec::new();
    while order.len() < n {
        while head[mindeg] == none {
            mindeg += 1;
        }
        let p = head[mindeg];
        remove(&mut head, &mut next, &mut prev, p, mindeg);
        elim[p] = true;
        order.push(p);
        let k = order.len() as u32;
        mark[p] = k;
        // the new element: p's neighbours and its elements' variables
        lp.clear();
        for &v in &a[p] {
            if !elim[v] && mark[v] != k {
                mark[v] = k;
                lp.push(v);
            }
        }
        for &e in &el[p] {
            if absorbed[e] {
                continue;
            }
            for &v in &le[e] {
                if !elim[v] && mark[v] != k {
                    mark[v] = k;
                    lp.push(v);
                }
            }
            absorbed[e] = true;
            le[e] = Vec::new();
        }
        a[p] = Vec::new();
        el[p] = Vec::new();
        fill += lp.len() as f64 + 1.0;
        if fill > limit {
            return None;
        }
        // w(e) = |Le \ Lp| for the elements next to the new one; those inside it are absorbed
        for &i in &lp {
            for &e in &el[i] {
                if absorbed[e] {
                    continue;
                }
                if wmark[e] != k {
                    wmark[e] = k;
                    w[e] = le[e].len();
                }
                w[e] -= 1;
            }
        }
        for &i in &lp {
            for &e in &el[i] {
                if !absorbed[e] && w[e] == 0 {
                    absorbed[e] = true;
                    le[e] = Vec::new();
                }
            }
        }
        let rest = n - order.len();
        for &i in &lp {
            a[i].retain(|&v| !elim[v] && mark[v] != k);
            el[i].retain(|&e| !absorbed[e]);
            let mut ext = a[i].len() + lp.len() - 1;
            for &e in &el[i] {
                ext += w[e];
            }
            el[i].push(p);
            let d = ext.min(deg[i] + lp.len() - 1).min(rest - 1);
            remove(&mut head, &mut next, &mut prev, i, deg[i]);
            deg[i] = d;
            insert(&mut head, &mut next, &mut prev, i, d);
            mindeg = mindeg.min(d);
        }
        le[p] = lp.clone();
    }
    Some(order)
}

/// The flops of a Cholesky factor from its column counts
fn cost(counts: &[f64]) -> f64 {
    counts.iter().map(|c| c * c).sum()
}

/// The column counts (diagonal included, by step) of the Cholesky factor of the graph's matrix in the order `order`
/// (order[k] the vertex eliminated at step k), from the elimination tree's row subtrees
pub(super) fn chol_counts(adj: &[Vec<usize>], order: &[usize]) -> Vec<f64> {
    let n = adj.len();
    let none = usize::MAX;
    let mut pinv = vec![0; n];
    for (k, &v) in order.iter().enumerate() {
        pinv[v] = k;
    }
    let mut parent = vec![none; n];
    let mut anc = vec![none; n];
    for k in 0..n {
        for &v in &adj[order[k]] {
            let mut i = pinv[v];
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
    let mut count = vec![1.0f64; n];
    let mut mark = vec![none; n];
    for k in 0..n {
        mark[k] = k;
        for &v in &adj[order[k]] {
            let mut i = pinv[v];
            if i >= k {
                continue;
            }
            while mark[i] != k {
                mark[i] = k;
                count[i] += 1.0;
                i = parent[i];
            }
        }
    }
    count
}

/// The cheaper (Cholesky flops) of nested dissection and approximate minimum degree
pub(super) fn fill_order(adj: &[Vec<usize>]) -> Vec<usize> {
    let nd = nested_dissection(adj);
    let cn = chol_counts(adj, &nd);
    // minimum degree is given up once its fill passes nested dissection's (a grid's: there it costs a fraction)
    match amd_within(adj, cn.iter().sum()) {
        Some(md) if cost(&chol_counts(adj, &md)) < cost(&cn) => md,
        _ => nd,
    }
}

/// Minimum degree of the subgraph induced by `vs`: the order (as vertices of the whole graph)
fn min_degree_of(adj: &[Vec<usize>], vs: &[usize], local: &mut [usize]) -> Vec<usize> {
    for (k, &v) in vs.iter().enumerate() {
        local[v] = k;
    }
    let inside: HashSet<usize> = vs.iter().copied().collect();
    let sub: Vec<Vec<usize>> =
        vs.iter().map(|&v| adj[v].iter().filter(|w| inside.contains(w)).map(|&w| local[w]).collect()).collect();
    min_degree(&sub).into_iter().map(|k| vs[k]).collect()
}

/// Nested dissection: parts of at most this many vertices are ordered by minimum degree
const ND_LEAF: usize = 64;

pub(super) fn nested_dissection(adj: &[Vec<usize>]) -> Vec<usize> {
    let n = adj.len();
    let mut part = vec![0u32; n]; // the id of the part a vertex is in
    let mut mark = vec![0u32; n];
    let mut stamp = 0;
    let mut local = vec![0usize; n];
    let mut next_id = 1u32;
    let mut order = Vec::with_capacity(n);
    // an explicit stack: (part id, its vertices, separator to append after it, or None for a part to split)
    enum Job {
        Split(u32, Vec<usize>),
        Emit(Vec<usize>),
    }
    let mut stack = vec![Job::Split(0, (0..n).collect())];
    while let Some(job) = stack.pop() {
        let (id, vs) = match job {
            Job::Emit(s) => {
                order.extend(s);
                continue;
            }
            Job::Split(id, vs) => (id, vs),
        };
        if vs.len() <= ND_LEAF {
            order.extend(min_degree_of(adj, &vs, &mut local));
            continue;
        }
        let inside = |v: usize| part[v] == id;
        // one component's level structure from a pseudo-peripheral node
        let (_, ls) = peripheral(adj, vs[0], &inside, &mut mark, &mut stamp);
        let reached: usize = ls.iter().map(|l| l.len()).sum();
        if reached < vs.len() {
            // disconnected: this component and the rest separately
            let (a_id, b_id) = (next_id, next_id + 1);
            next_id += 2;
            let comp: Vec<usize> = ls.concat();
            for &v in &comp {
                part[v] = a_id;
            }
            let rest: Vec<usize> = vs.iter().copied().filter(|&v| part[v] == id).collect();
            for &v in &rest {
                part[v] = b_id;
            }
            stack.push(Job::Split(b_id, rest));
            stack.push(Job::Split(a_id, comp));
            continue;
        }
        if ls.len() < 3 {
            order.extend(min_degree_of(adj, &vs, &mut local));
            continue;
        }
        // the separator: the level at which half the vertices are reached
        let mut acc = 0;
        let mut mid = 1;
        for (k, l) in ls.iter().enumerate() {
            acc += l.len();
            if 2 * acc >= vs.len() {
                mid = k.clamp(1, ls.len() - 2);
                break;
            }
        }
        let (a_id, b_id, s_id) = (next_id, next_id + 1, next_id + 2);
        next_id += 3;
        for (k, l) in ls.iter().enumerate() {
            let t = if k < mid { a_id } else if k > mid { b_id } else { s_id };
            for &v in l {
                part[v] = t;
            }
        }
        // thinner: separator vertices with no neighbour in B join A
        let mut sep = Vec::new();
        for &v in &ls[mid] {
            if adj[v].iter().any(|&w| part[w] == b_id) {
                sep.push(v);
            } else {
                part[v] = a_id;
            }
        }
        let a: Vec<usize> = ls[..=mid].iter().flatten().copied().filter(|&v| part[v] == a_id).collect();
        let b: Vec<usize> = ls[mid + 1..].concat();
        // A, then B, then the separator: pushed in reverse
        stack.push(Job::Emit(sep));
        stack.push(Job::Split(b_id, b));
        stack.push(Job::Split(a_id, a));
    }
    order
}

/// Maximum bipartite matching of rows to columns over the nonzero entries: P with A(P[j], j) != 0 for as many
/// columns as possible (augmenting paths, depth-first, iterative), unmatched columns given the unmatched rows in order
fn zero_free(n: usize, rp: &[usize], ci: &[usize], nz: &[bool]) -> (Vec<usize>, usize) {
    // the column-wise adjacency: rows of each column
    let mut cols: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        for k in rp[i]..rp[i + 1] {
            if nz[k] {
                cols[ci[k]].push(i);
            }
        }
    }
    for c in cols.iter_mut() {
        c.sort_unstable();
        c.dedup();
    }
    let mut row_of = vec![usize::MAX; n]; // column -> row
    let mut col_of = vec![usize::MAX; n]; // row -> column
    // cheap greedy start
    for j in 0..n {
        if let Some(&i) = cols[j].iter().find(|&&i| col_of[i] == usize::MAX) {
            row_of[j] = i;
            col_of[i] = j;
        }
    }
    let mut seen = vec![usize::MAX; n]; // row -> the column search that visited it
    for j0 in 0..n {
        if row_of[j0] != usize::MAX {
            continue;
        }
        // DFS over (column, next row index); parent links through rows
        let mut stack: Vec<(usize, usize)> = vec![(j0, 0)];
        let mut via = Vec::new(); // the rows taken along the path, one per stack level below the top
        let mut found = None;
        while let Some(&mut (j, ref mut k)) = stack.last_mut() {
            if *k < cols[j].len() {
                let i = cols[j][*k];
                *k += 1;
                if seen[i] == j0 {
                    continue;
                }
                seen[i] = j0;
                if col_of[i] == usize::MAX {
                    via.push(i);
                    found = Some(());
                    break;
                }
                via.push(i);
                stack.push((col_of[i], 0));
            } else {
                stack.pop();
                via.pop();
            }
        }
        if found.is_some() {
            // stack[t].0 takes row via[t]
            for (t, &(j, _)) in stack.iter().enumerate() {
                let i = via[t];
                row_of[j] = i;
                col_of[i] = j;
            }
        }
    }
    let matched = row_of.iter().filter(|&&r| r != usize::MAX).count();
    let mut free = (0..n).filter(|&i| col_of[i] == usize::MAX);
    let p = row_of.iter().map(|&r| if r == usize::MAX { free.next().unwrap() } else { r }).collect();
    (p, matched)
}

// ------------------------------------------------------------------------------------------------ entries' bodies

unsafe fn write_perm(p: *mut c_int, v: &[usize]) -> R {
    let o = std::slice::from_raw_parts_mut(at(p as *const c_int, v.len(), true)?, v.len());
    for (d, s) in o.iter_mut().zip(v) {
        *d = *s as c_int;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Ordering {
    Rcm,
    MinDegree,
    Nd,
}

unsafe fn reorder(h: cusolverSpHandle_t, n: c_int, nnz: c_int, descr: Descr, rowptr: *const c_int,
                  colind: *const c_int, p: *mut c_int, how: Ordering) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let (rp, ci) = structure(n, nnz, descr, rowptr, colind, true)?;
    let adj = sym_graph(n as usize, &rp, &ci);
    let order = match how {
        Ordering::Rcm => rcm(&adj),
        Ordering::MinDegree => amd(&adj),
        Ordering::Nd => nested_dissection(&adj),
    };
    write_perm(p, &order)
}

/// a permutation of 0..n read from p
unsafe fn read_perm(p: *const c_int, n: usize) -> R<Vec<usize>> {
    let s = std::slice::from_raw_parts(at(p, n, true)?, n);
    let mut seen = vec![false; n];
    let mut v = Vec::with_capacity(n);
    for &x in s {
        if x < 0 || x as usize >= n || seen[x as usize] {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        seen[x as usize] = true;
        v.push(x as usize);
    }
    Ok(v)
}

/// Xcsrperm: B = A(p, q) in place (rows of B the rows p[i] of A, columns renumbered by q^-1 and sorted), map
/// permuted along with the column indices
#[allow(clippy::too_many_arguments)]
unsafe fn csrperm(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, descr: Descr, rowptr: *mut c_int,
                  colind: *mut c_int, p: *const c_int, q: *const c_int, map: *mut c_int) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let base = base_of(descr)? as c_int;
    let (rp, ci) = structure_mn(m, n, nnz, descr, rowptr, colind, true)?;
    let (m, n, nnz) = (m as usize, n as usize, nnz as usize);
    let p = read_perm(p, m)?;
    let q = read_perm(q, n)?;
    let mut qinv = vec![0; n];
    for (j, &c) in q.iter().enumerate() {
        qinv[c] = j;
    }
    let mp = std::slice::from_raw_parts_mut(at(map as *const c_int, nnz, true)?, nnz);
    let old_map = mp.to_vec();
    let rpo = std::slice::from_raw_parts_mut(at(rowptr as *const c_int, m + 1, true)?, m + 1);
    let cio = std::slice::from_raw_parts_mut(at(colind as *const c_int, nnz, true)?, nnz);
    let mut pos = 0;
    rpo[0] = base;
    let mut row: Vec<(usize, c_int)> = Vec::new();
    for i in 0..m {
        let r = p[i];
        row.clear();
        row.extend((rp[r]..rp[r + 1]).map(|k| (qinv[ci[k]], old_map[k])));
        row.sort_by_key(|e| e.0);
        for &(c, mv) in &row {
            cio[pos] = c as c_int + base;
            mp[pos] = mv;
            pos += 1;
        }
        rpo[i + 1] = pos as c_int + base;
    }
    Ok(())
}

unsafe fn zfd<T: El>(h: cusolverSpHandle_t, n: c_int, nnz: c_int, descr: Descr, vals: *const T, rowptr: *const c_int,
                     colind: *const c_int, p: *mut c_int, numnz: *mut c_int) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    if numnz.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let (rp, ci) = structure(n, nnz, descr, rowptr, colind, true)?;
    let v = std::slice::from_raw_parts(at(vals, nnz as usize, true)?, nnz as usize);
    let nz: Vec<bool> = v.iter().map(|x| x.get().abs() != 0.0).collect();
    let (perm, matched) = zero_free(n as usize, &rp, &ci, &nz);
    write_perm(p, &perm)?;
    *numnz = matched as c_int;
    Ok(())
}

// ------------------------------------------------------------------------------------------------ entries

macro_rules! typed_entries {
    ($($t:ty, $r:ty, $c:ty: $buf:ident $sv:ident $zfd:ident $lsq:ident $eigs:ident;)*) => {$(
        entry! {
            fn $buf(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                    ci: *const c_int, batch: c_int, info: csrqrInfo_t, internal: *mut usize, work: *mut usize) {
                let _ = (d, v, rp, ci);
                if h.is_null() {
                    return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
                }
                if batch < 0 || internal.is_null() || work.is_null() {
                    return Err(CUSOLVER_STATUS_INVALID_VALUE);
                }
                analysed(info, m, n, nnz)?;
                // the factors live on the host: nothing in device memory but a token workspace
                *internal = 0;
                *work = 256;
                Ok(())
            }
            fn $sv(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                   ci: *const c_int, b: *const $t, x: *mut $t, batch: c_int, info: csrqrInfo_t, buf: *mut c_void) {
                let _ = buf;
                qrsv_batched(h, m, n, nnz, d, v, rp, ci, b, x, batch, info)
            }
            fn $zfd(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                    ci: *const c_int, p: *mut c_int, numnz: *mut c_int) {
                zfd(h, n, nnz, d, v, rp, ci, p, numnz)
            }
            fn $lsq(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                    ci: *const c_int, b: *const $t, tol: $r, rank: *mut c_int, x: *mut $t, p: *mut c_int,
                    min_norm: *mut $r) {
                if min_norm.is_null() {
                    return Err(CUSOLVER_STATUS_INVALID_VALUE);
                }
                let mut mn = 0.0f64;
                lsqvqr(h, m, n, nnz, d, v, rp, ci, b, tol as f64, rank, x, p, &mut mn)?;
                *min_norm = mn as $r;
                Ok(())
            }
            fn $eigs(h: cusolverSpHandle_t, m: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                     ci: *const c_int, lb: $c, ru: $c, num: *mut c_int) {
                eigs_in_box(h, m, nnz, d, v, rp, ci, (lb.re as f64, lb.im as f64), (ru.re as f64, ru.im as f64), num)
            }
        }
    )*};
}

typed_entries! {
    f32, f32, C32: cusolverSpScsrqrBufferInfoBatched cusolverSpScsrqrsvBatched cusolverSpScsrzfdHost
        cusolverSpScsrlsqvqrHost cusolverSpScsreigsHost;
    f64, f64, C64: cusolverSpDcsrqrBufferInfoBatched cusolverSpDcsrqrsvBatched cusolverSpDcsrzfdHost
        cusolverSpDcsrlsqvqrHost cusolverSpDcsreigsHost;
    C32, f32, C32: cusolverSpCcsrqrBufferInfoBatched cusolverSpCcsrqrsvBatched cusolverSpCcsrzfdHost
        cusolverSpCcsrlsqvqrHost cusolverSpCcsreigsHost;
    C64, f64, C64: cusolverSpZcsrqrBufferInfoBatched cusolverSpZcsrqrsvBatched cusolverSpZcsrzfdHost
        cusolverSpZcsrlsqvqrHost cusolverSpZcsreigsHost;
}

entry! {
    fn cusolverSpCreateCsrqrInfo(info: *mut csrqrInfo_t) {
        if info.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        *info = Box::into_raw(Box::new(CsrqrInfo::new()));
        Ok(())
    }
    fn cusolverSpDestroyCsrqrInfo(info: csrqrInfo_t) {
        if info.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        drop(Box::from_raw(info));
        Ok(())
    }
    fn cusolverSpXcsrqrAnalysisBatched(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr,
                                       rp: *const c_int, ci: *const c_int, info: csrqrInfo_t) {
        if h.is_null() {
            return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
        }
        let info = info.as_mut().ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
        if m < n {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        structure_mn(m, n, nnz, d, rp, ci, false)?;
        info.analyse(m, n, nnz);
        Ok(())
    }
    fn cusolverSpXcsrsymrcmHost(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, rp: *const c_int,
                                ci: *const c_int, p: *mut c_int) {
        reorder(h, n, nnz, d, rp, ci, p, Ordering::Rcm)
    }
    fn cusolverSpXcsrsymmdqHost(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, rp: *const c_int,
                                ci: *const c_int, p: *mut c_int) {
        reorder(h, n, nnz, d, rp, ci, p, Ordering::MinDegree)
    }
    fn cusolverSpXcsrsymamdHost(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, rp: *const c_int,
                                ci: *const c_int, p: *mut c_int) {
        reorder(h, n, nnz, d, rp, ci, p, Ordering::MinDegree)
    }
    fn cusolverSpXcsrmetisndHost(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, rp: *const c_int,
                                 ci: *const c_int, options: *const i64, p: *mut c_int) {
        let _ = options;
        reorder(h, n, nnz, d, rp, ci, p, Ordering::Nd)
    }
    fn cusolverSpXcsrperm_bufferSizeHost(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr,
                                         rp: *const c_int, ci: *const c_int, p: *const c_int, q: *const c_int,
                                         size: *mut usize) {
        let _ = (d, rp, ci, p, q);
        if h.is_null() {
            return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
        }
        if m < 0 || n < 0 || nnz < 0 || size.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        *size = 4 * (m as usize + n as usize + nnz as usize + 1);
        Ok(())
    }
    fn cusolverSpXcsrpermHost(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, rp: *mut c_int,
                              ci: *mut c_int, p: *const c_int, q: *const c_int, map: *mut c_int, buf: *mut c_void) {
        let _ = buf;
        csrperm(h, m, n, nnz, d, rp, ci, p, q, map)
    }
}
