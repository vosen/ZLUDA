#!/usr/bin/env python3
"""Generates the MLIR (GPU dialect) of ZLUDA's cuSOLVER kernels for Apple GPUs (src/solver.rs launches them;
solver/build.sh compiles them). p = s (f32) or d (f64, emulated). Matrices are column-major: A(i, j) = a[i + j lda].
The panel kernels are one workgroup each; jb <= 32 columns.

* {p}getf2r(m, jb, lda, j0, a, piv, info): LU with partial pivoting of the panel A(j0:m, j0:j0+jb), a thread per
  row (up to 1024 rows) holding the row in registers. Per column: the pivot (the first largest |A(i, j)|, by
  subgroup reductions and one more over the SIMD groups' results), the pivot row and row j to every lane through
  threadgroup memory (a store per lane, then shuffles), the swap and the rank-1 update in registers.
  piv[j] = p + 1 (1-based rows of A), info[0] = the first zero pivot's column + 1 if info[0] was 0.
* {p}getf2(...): the same for taller panels, rows in device memory: row r belongs to thread (r - j0) % T.
* {p}laswp(n, lda, j0, jb, a, piv): the panel's row swaps on the columns outside it (thread per column, in order).
* {p}potf2(jb, lda, uplo, j0, a, info): Cholesky of the jb x jb diagonal block at A(j0, j0) by one SIMD group, a
  row per lane in registers, the columns by shuffles (lower: L L^T; upper: U^T U, the transpose). info[0] =
  j0 + j + 1 for the first non-positive pivot (if info[0] was 0); the block is left as far as it was factored.
* {p}geqr2r(m, jb, lda, j0, a, tau, v, tt): Householder QR of the panel as LAPACK's dgeqr2 (beta =
  -sign(alpha) |(alpha, x)|, tau = (beta - alpha) / beta, v = x / (alpha - beta)), a thread per row (up to 1024
  rows) holding the row in registers, and the blocked form of its reflectors (dlarft): V (m - j0 x jb, unit lower
  trapezoidal, zeros above) and the upper triangular T (jb x jb) with H_1 ... H_jb = I - V T V^T.

One-sided Jacobi (Hestenes) for gesvd and syevd: B V = W with W's columns orthogonal, by rounds of rotations on
disjoint column pairs (a round-robin tournament: every pair once in nn - 1 rounds, nn = n rounded up to even).
* {p}jrot(m, n, nn, rnd, b, ldb, v, ldv, withv, tol, flag): round rnd, a workgroup per pair (p, q): alpha = |b_p|^2,
  beta = |b_q|^2, gamma = b_p . b_q by subgroup reductions; if |gamma| > tol sqrt(alpha beta) the rotation that
  makes b_p and b_q orthogonal is applied to B's columns and (withv) V's, and flag[0] = 1.
  For very tall B (rows over a whole workgroup).
* {p}jblock(m, n, nb, nblk, rnd, b, ldb, v, ldv, withv, tol, flag): outer round rnd of a round-robin of column blocks,
  a workgroup per block pair doing an inner sweep over its 2 nb columns (a SIMD group per pair, a barrier between
  the rounds). The usual path; with two blocks it is a whole sweep in one launch.
* {p}jsmall(m, n, nn, b, v, withv, tol, maxsw, flag): every sweep in one launch with B and V in threadgroup memory
  (small matrices); flag[0] = the sweeps done.
* {p}jinit(m, n, mode, a, lda, b, b2, dup, v, colsum): B = A (mode 0, m x n), the symmetric matrix of A's lower (1) or
  upper (2) triangle, or A's upper triangle (3); B2 = B too (dup); V = I (n x n); colsum[j] = sum |B(i, j)|.
  A SIMD group per column.
* {p}diagadd(n, b, ldb, s): B(i, i) += s.
* {p}coldot(m, n, x, ldx, y, ldy, out): out[j] = x_j . y_j, a SIMD group per column.
* {p}permcols(m, n, src, lds, idx, scl, usescl, dst, ldd, trans): dst(:, c) = src(:, idx[c]) * scl[c] (usescl),
  or into row c of dst (trans).
"""
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
from mlirgen import Kernel, buf, module  # noqa: E402

TYPES = {"s": "f32", "d": "f64"}
TMAX = 1024
NB = 32


def at(k, i, j):
    """the index of A(i, j)"""
    return k.add(i, k.mul(j, "lda"))


def getf2(p, t):
    k = Kernel("%sgetf2" % p, [("m", "i32"), ("jb", "i32"), ("lda", "i32"), ("j0", "i32"), ("a", buf(t)),
                               ("piv", buf("i32")), ("info", buf("i32"))],
               workgroup=[("sv", "memref<%dx%s, 3>" % (TMAX // 32, t)), ("si", "memref<%dxi32, 3>" % (TMAX // 32)),
                          ("prow", "memref<%dx%s, 3>" % (NB, t)), ("orow", "memref<%dx%s, 3>" % (NB, t))])
    k.ids()
    tid = k.from_index(k.tid)
    T = k.from_index(k.bdim)
    zero = k.const(0.0, t)
    first = k.add("j0", tid)  # this thread's first row
    with k.for_(0, "jb", 1) as jj:
        j = k.add("j0", jj)
        # 1. the first largest |A(r, j)|, r >= j, over this thread's rows (ascending, so the first is kept)
        lo = k.add(first, k.mul(k.divu(k.add(k.sub(j, first), k.sub(T, 1)), T), T))
        lo = k.select(k.cmpi("sge", first, j), first, lo)
        with k.for_(lo, "m", T, [k.const(-1.0, t), k.const(-1, "i32")]) as (r, (bv, bi)):
            v = k.math("absf", k.load("a", at(k, r, j)))
            better = k.cmpf("ogt", v, bv)
            k.yield_(k.select(better, v, bv), k.select(better, r, bi))
        bv, bi = k._last_for.results
        # the SIMD group's first largest (two subgroup reductions), then its lane 0's into threadgroup memory
        mx = k.op("gpu.subgroup_reduce maxnumf %%%s : (%s) -> %s" % (bv, t, t), t)
        cand = k.select(k.band(k.cmpf("oeq", bv, mx), k.cmpi("sge", bi, 0)), bi, k.const(0x7FFFFFFF, "i32"))
        ci = k.op("gpu.subgroup_reduce minsi %%%s : (i32) -> i32" % cand, "i32")
        with k.if_(k.cmpi("eq", k.remu(tid, 32), 0)):
            k.store(mx, "sv", k.divu(tid, 32))
            k.store(ci, "si", k.divu(tid, 32))
            k.yield_()
        k.barrier()
        # every thread combines the SIMD groups' (in order: the larger value, then the smaller row)
        with k.for_(0, k.divu(k.add(T, 31), 32), 1, [k.const(-1.0, t), k.const(0x7FFFFFFF, "i32")]) as (g, (gv, gi)):
            v1, i1 = k.load("sv", g), k.load("si", g)
            take = k.bor(k.cmpf("ogt", v1, gv), k.band(k.cmpf("oeq", v1, gv), k.cmpi("slt", i1, gi)))
            k.yield_(k.select(take, v1, gv), k.select(take, i1, gi))
        prow_i = k._last_for.results[1]
        pr = k.select(k.bor(k.cmpi("slt", prow_i, 0), k.cmpi("sge", prow_i, "m")), j, prow_i)
        # 2. the pivot row and row j of the panel into threadgroup memory (by their owners)
        owner_p = k.cmpi("eq", k.remu(k.sub(pr, "j0"), T), tid)
        owner_j = k.cmpi("eq", k.remu(k.sub(j, "j0"), T), tid)
        with k.if_(owner_p):
            with k.for_(0, "jb", 1) as c:
                k.store(k.load("a", at(k, pr, k.add("j0", c))), "prow", c)
            k.yield_()
        with k.if_(owner_j):
            with k.for_(0, "jb", 1) as c:
                k.store(k.load("a", at(k, j, k.add("j0", c))), "orow", c)
            k.yield_()
        k.barrier()
        # 3. the swap, the multipliers and the rank-1 update of the panel, each row by its owner
        with k.if_(k.band(owner_p, k.cmpi("ne", pr, j))):
            with k.for_(0, "jb", 1) as c:
                k.store(k.load("orow", c), "a", at(k, pr, k.add("j0", c)))
            k.yield_()
        with k.if_(owner_j):
            with k.for_(0, "jb", 1) as c:
                k.store(k.load("prow", c), "a", at(k, j, k.add("j0", c)))
            k.yield_()
        pivot = k.load("prow", jj)
        nonzero = k.cmpf("une", pivot, zero)
        with k.if_(k.cmpi("eq", tid, 0)):
            k.store(k.add(pr, 1), "piv", j)
            with k.if_(k.band(k.cmpi("eq", k.load("info", 0), 0), k.bxor(nonzero, k.const(1, "i1")))):
                k.store(k.add(j, 1), "info", 0)
                k.yield_()
            k.yield_()
        with k.if_(nonzero):
            inv = k.divf(k.const(1.0, t), pivot)
            lo2 = k.add(first, k.mul(k.divu(k.add(k.sub(k.add(j, 1), first), k.sub(T, 1)), T), T))
            lo2 = k.select(k.cmpi("sgt", first, j), first, lo2)
            with k.for_(lo2, "m", T) as r:
                l = k.mul(k.load("a", at(k, r, j)), inv)
                k.store(l, "a", at(k, r, j))
                with k.for_(k.add(jj, 1), "jb", 1) as c:
                    ix = at(k, r, k.add("j0", c))
                    k.store(k.sub(k.load("a", ix), k.mul(l, k.load("prow", c))), "a", ix)
            k.yield_()
        k.barrier()
    return k.text()


def laswp(p, t):
    k = Kernel("%slaswp" % p, [("n", "i32"), ("lda", "i32"), ("j0", "i32"), ("jb", "i32"), ("a", buf(t)),
                               ("piv", buf("i32"))])
    with k.grid_loop("n") as c:
        inpanel = k.band(k.cmpi("sge", c, "j0"), k.cmpi("slt", c, k.add("j0", "jb")))
        with k.if_(k.bxor(inpanel, k.const(1, "i1"))):
            with k.for_("j0", k.add("j0", "jb"), 1) as j:
                pr = k.sub(k.load("piv", j), 1)
                with k.if_(k.cmpi("ne", pr, j)):
                    x, y = at(k, j, c), at(k, pr, c)
                    vx, vy = k.load("a", x), k.load("a", y)
                    k.store(vy, "a", x)
                    k.store(vx, "a", y)
                    k.yield_()
            k.yield_()
    return k.text()


def bcast(k, x, src, t):
    """src's value of x in every lane of the SIMD group"""
    r = k.fresh("bc")
    k.emit("%%%s, %%%s_ok = gpu.shuffle idx %%%s, %%%s, %%%s : %s" % (r, r, x, src, k.const(32, "i32"), t))
    k.types[r] = t
    return r


def lane_bits(k, lane):
    """lane's 5 bits as predicates, lowest first"""
    return [k.cmpi("ne", k.band(lane, k.const(1 << b, "i32")), k.const(0, "i32")) for b in range(5)]


def mux(k, vals, bits):
    """vals[lane] (32 values) by a tree of selects on the lane's bits: depth 5 rather than a chain of 32"""
    for b in bits:
        vals = [k.select(b, vals[i + 1], vals[i]) for i in range(0, len(vals), 2)]
    return vals[0]


def pick(k, vals, j, C):
    """vals[j] for a run-time j (selects)"""
    r = vals[0]
    for c in range(1, len(vals)):
        r = k.select(k.cmpi("eq", j, C[c]), vals[c], r)
    return r


def potf2(p, t):
    """one SIMD group: lane i holds row i of the block in registers; column j's entries go to every lane by
    shuffles (no threadgroup memory, no barriers)"""
    k = Kernel("%spotf2" % p, [("jb", "i32"), ("lda", "i32"), ("uplo", "i32"), ("j0", "i32"), ("a", buf(t)),
                               ("info", buf("i32"))])
    k.ids()
    i = k.remu(k.from_index(k.tid), 32)
    upper = k.cmpi("ne", "uplo", 0)
    zero = k.const(0.0, t)
    C = [k.const(c, "i32") for c in range(NB)]
    act = k.cmpi("slt", i, "jb")

    def gidx(r, c):
        # lower: A(j0 + r, j0 + c); upper: the transpose A(j0 + c, j0 + r)
        return at(k, k.add("j0", k.select(upper, c, r)), k.add("j0", k.select(upper, r, c)))

    v0 = []
    for c in range(NB):
        with k.if_(k.band(act, k.cmpi("sle", C[c], i)), [t]) as f:
            k.yield_(k.load("a", gidx(i, C[c])))
            f.else_()
            k.yield_(zero)
        v0.append(f.results[0])
    with k.for_(0, "jb", 1, v0 + [k.const(0, "i32")]) as (j, vz):
        # the row rotates with the column: position q holds column (j + q) % 32, column j is at 0. Entries above
        # the diagonal are never stored
        v, iz = vz[:NB], vz[NB]
        ok = k.cmpi("eq", iz, 0)
        vj = v[0]
        d = bcast(k, vj, j, t)
        good = k.band(ok, k.cmpf("ogt", d, zero))
        # no branch (its else would copy the row) and no masks: rows above the diagonal broadcast 0 (their column
        # j entry is never stored), and so does every row of a failed column, so the update leaves the finished
        # columns (L(c, j) = 0 for c < j) and a failed column's rows as they are
        sq = k.math("sqrt", d)
        nv = k.select(k.cmpi("sgt", i, j), k.divf(vj, sq), k.select(k.cmpi("eq", i, j), sq, zero))
        bv = k.select(good, nv, zero)
        # A(i, c) -= L(i, j) L(c, j) for c = j + q: lane c's L(c, j) is lane q's after rotating the lanes by j.
        # All the shuffles first, then the products (one SIMD group: nothing else hides the latency)
        rot = bcast(k, bv, k.band(k.add(i, j), k.const(NB - 1, "i32")), t)
        L = [bcast(k, rot, C[q], t) for q in range(1, NB)]
        mn = k.neg(bv)
        r = [k.select(good, nv, vj)] + [k.fma(mn, L[q - 1], v[q]) for q in range(1, NB)]
        iz2 = k.select(k.band(ok, k.bxor(good, k.const(1, "i1"))), k.add(j, 1), iz)
        k.yield_(*(r[1:] + r[:1]), iz2)
    v, iz = k._last_for.results[:NB], k._last_for.results[NB]
    for q in range(NB):
        c = k.band(k.add("jb", C[q]), k.const(NB - 1, "i32"))  # position q's column
        with k.if_(k.band(act, k.cmpi("sle", c, i))):
            k.store(v[q], "a", gidx(i, c))
            k.yield_()
    with k.if_(k.band(k.cmpi("eq", i, 0), k.cmpi("ne", iz, 0))):
        with k.if_(k.cmpi("eq", k.load("info", 0), 0)):
            k.store(k.add("j0", iz), "info", 0)
            k.yield_()
        k.yield_()
    return k.text()

def getf2r(p, t, single=False):
    """{p}getf2r: getf2 with the panel's rows in registers, a thread per row (T >= m - j0 threads, up to 1024): the
    row's 32 values are carried through the column loop (rotating, so that column jj is the first: the loop stays
    small enough for the instruction cache). Rows are not moved: each thread keeps its row and its logical position
    (cur: the swaps applied to its index) and stores the row there at the end. Per column the pivot is the largest
    |A(i, jj)| over the rows not yet pivoted, the smallest logical position among equals (idamax's first): a
    subgroup max and min. One SIMD group (up to 32 rows) takes the pivot row by shuffles, with no barrier; more put
    each group's candidate row and (value, position) into threadgroup memory (two buffers, by column parity), one
    barrier, then every thread reduces the groups' candidates and reads the winner's row. The finished columns of
    the pivot row are zeroed, so the update is an fma per column. Then (laswp) the panel's row swaps on columns
    [0, nsw) outside the panel: each moved row gathers its new contents."""
    INT_MAX = 0x7FFFFFFF
    k = Kernel("%sgetf2r%s" % (p, "1" if single else ""), [("m", "i32"), ("jb", "i32"), ("lda", "i32"), ("j0", "i32"), ("a", buf(t)),
                                ("piv", buf("i32")), ("info", buf("i32")), ("nsw", "i32")],
               workgroup=[] if single else [("sv", "memref<64x%s, 3>" % t), ("si", "memref<64xi32, 3>"),
                                         ("prow", "memref<%dx%s, 3>" % (2 * 32 * NB, t))])
    k.ids()
    tid = k.from_index(k.tid)
    T = k.from_index(k.bdim)
    lane = k.remu(tid, 32)
    grp = k.divu(tid, 32)
    ngrp = k.divu(T, 32)
    bits = lane_bits(k, lane)
    rows = k.sub("m", "j0")
    act = k.cmpi("slt", tid, rows)
    row = k.add("j0", k.select(act, tid, k.const(0, "i32")))
    zero, one = k.const(0.0, t), k.const(1.0, t)
    C = [k.const(c, "i32") for c in range(NB)]
    v0 = []
    for c in range(NB):
        with k.if_(k.band(act, k.cmpi("slt", C[c], "jb")), [t]) as f:
            k.yield_(k.load("a", at(k, row, k.add("j0", C[c]))))
            f.else_()
            k.yield_(zero)
        v0.append(f.results[0])

    def bcast(x, src, ty=t):
        """src's value of x in every lane of the SIMD group"""
        r = k.fresh("bc")
        k.emit("%%%s, %%%s_ok = gpu.shuffle idx %%%s, %%%s, %%%s : %s" % (r, r, x, src, k.const(32, "i32"), ty))
        k.types[r] = ty
        return r

    with k.for_(0, "jb", 1, v0 + [k.const(0, "i32"), k.const(0, "i32"), tid]) as (jj, vz):
        # the row rotates with the column: position q holds column (jj + q) % 32, so column jj is at 0
        v, iz, pvl, cur = vz[:NB], vz[NB], vz[NB + 1], vz[NB + 2]
        lim = k.sub(k.const(NB, "i32"), jj)  # positions from lim on hold columns left of jj
        cand = k.band(act, k.cmpi("sge", cur, jj))
        a0 = k.math("absf", v[0])
        # NaN below every number (chosen only if all are NaN), rows not candidates below that
        av = k.select(cand, k.select(k.cmpf("oeq", a0, a0), a0, k.const(-0.5, t)), k.const(-1.0, t))
        mx = k.op("gpu.subgroup_reduce maxnumf %%%s : (%s) -> %s" % (av, t, t), t)
        key = k.add(k.mul(cur, k.const(1024, "i32")), tid)  # position, then thread
        ci = k.op("gpu.subgroup_reduce minsi %%%s : (i32) -> i32" % k.select(
            k.band(cand, k.cmpf("oeq", av, mx)), key, k.const(INT_MAX, "i32")), "i32")
        src = k.band(ci, k.const(31, "i32"))
        if single:
            # one SIMD group: the pivot row by shuffles (finished columns zeroed)
            P = [bcast(v[c], src) for c in range(NB)]
            P, gx = [P[0]] + [k.select(k.cmpi("slt", C[c], lim), P[c], zero) for c in range(1, NB)], ci
        else:
            # each group's candidate into buffer jj % 2, then the best of the groups'
            base = k.mul(k.band(jj, k.const(1, "i32")), k.const(32, "i32"))
            with k.if_(k.cmpi("eq", lane, k.const(0, "i32"))):
                k.store(mx, "sv", k.add(base, grp))
                k.store(ci, "si", k.add(base, grp))
                k.yield_()
            k.store(mux(k, [bcast(v[c], src) for c in range(NB)], bits), "prow",
                    k.add(k.mul(k.add(base, grp), k.const(NB, "i32")), lane))
            k.barrier()
            live = k.cmpi("ult", lane, ngrp)
            gv = k.select(live, k.load("sv", k.add(base, lane)), k.const(-2.0, t))
            gi = k.select(live, k.load("si", k.add(base, lane)), k.const(INT_MAX, "i32"))
            gm = k.op("gpu.subgroup_reduce maxnumf %%%s : (%s) -> %s" % (gv, t, t), t)
            gx = k.op("gpu.subgroup_reduce minsi %%%s : (i32) -> i32" % k.select(
                k.cmpf("oeq", gv, gm), gi, k.const(INT_MAX, "i32")), "i32")
            wg = k.divu(k.band(gx, k.const(1023, "i32")), k.const(32, "i32"))
            pl = k.load("prow", k.add(k.mul(k.add(base, wg), k.const(NB, "i32")), lane))
            pl = k.select(k.cmpi("slt", lane, lim), pl, zero)
            P = [bcast(pl, C[c]) for c in range(NB)]
        pos = k.shru(gx, k.const(10, "i32"))  # the pivot's logical position
        is_p = k.cmpi("eq", tid, k.band(gx, k.const(1023, "i32")))
        pivot = P[0]
        nonzero = k.cmpf("une", pivot, zero)
        with k.if_(k.cmpi("eq", tid, k.const(0, "i32"))):
            k.store(k.add(k.add("j0", pos), k.const(1, "i32")), "piv", k.add("j0", jj))
            k.yield_()
        # the first zero pivot's column + 1 (written to info at the end)
        iz = k.select(k.band(k.cmpi("eq", iz, k.const(0, "i32")), k.bxor(nonzero, k.const(1, "i1"))),
                      k.add(jj, k.const(1, "i32")), iz)
        # the rows left (the pivot's excluded): l = A(i, jj) / pivot, A(i, c) -= l A(pivot, c)
        below = k.band(k.band(cand, k.bxor(is_p, k.const(1, "i1"))), nonzero)
        with k.if_(below, [t] * NB) as f:
            l = k.mul(v[0], k.divf(one, pivot))
            nl = k.neg(l)
            k.yield_(*([l] + [k.fma(nl, P[c], v[c]) for c in range(1, NB)]))
            f.else_()
            k.yield_(*v)
        r = f.results
        # the swap of positions jj and pos
        cur = k.select(is_p, jj, k.select(k.cmpi("eq", cur, jj), pos, cur))
        pvl = k.select(k.cmpi("eq", lane, jj), k.add("j0", pos), pvl)  # lane jj: column jj's pivot row
        k.yield_(*(r[1:] + r[:1]), iz, pvl, cur)
    v, iz, pvl, cur = (k._last_for.results[:NB], k._last_for.results[NB], k._last_for.results[NB + 1],
                       k._last_for.results[NB + 2])
    with k.if_(k.band(k.cmpi("eq", tid, 0), k.cmpi("ne", iz, 0))):
        with k.if_(k.cmpi("eq", k.load("info", 0), 0)):
            k.store(k.add("j0", iz), "info", 0)
            k.yield_()
        k.yield_()
    for q in range(NB):
        c = k.band(k.add("jb", C[q]), k.const(NB - 1, "i32"))  # position q's column
        with k.if_(k.band(act, k.cmpi("slt", c, "jb"))):
            k.store(v[q], "a", at(k, k.add("j0", cur), k.add("j0", c)))
            k.yield_()
    # the swaps on the other columns, in order (the pivots to every lane while all are active)
    prs = []
    for q in range(NB):
        r = k.fresh("pv")
        k.emit("%%%s, %%%s_ok = gpu.shuffle idx %%%s, %%%s, %%%s : i32" % (r, r, pvl, C[q], k.const(32, "i32")))
        k.types[r] = "i32"
        prs.append(r)
    # this row's content after the swaps came from row src (the swaps applied backwards): a gather by the rows
    # that change, 32 columns at a time (all loads, a barrier, all stores)
    src = row
    for q in reversed(range(NB)):
        j = k.add("j0", C[q])
        ok = k.cmpi("slt", C[q], "jb")
        src = k.select(k.band(ok, k.cmpi("eq", src, j)), prs[q],
                       k.select(k.band(ok, k.cmpi("eq", src, prs[q])), j, src))
    moved = k.band(act, k.cmpi("ne", src, row))
    for lo, hi in ((0, k.select(k.cmpi("slt", "j0", "nsw"), "j0", "nsw")), (k.add("j0", "jb"), "nsw")):
        with k.for_(lo, hi, NB) as c0:
            with k.if_(moved, [t] * NB) as f:
                last = k.sub(hi, 1)
                cols = [k.select(k.cmpi("slt", k.add(c0, C[q]), hi), k.add(c0, C[q]), last) for q in range(NB)]
                k.yield_(*[k.load("a", at(k, src, cols[q])) for q in range(NB)])
                f.else_()
                k.yield_(*[zero] * NB)
            vals = f.results
            k.barrier()
            with k.if_(moved):
                for q in range(NB):
                    cq = k.add(c0, C[q])
                    with k.if_(k.cmpi("slt", cq, hi)):
                        k.store(vals[q], "a", at(k, row, cq))
                        k.yield_()
                k.yield_()
    return k.text()

def xshfl(k, x, mask, t):
    """the value of x in lane ^ mask"""
    r = k.fresh("sx")
    k.emit("%%%s, %%%s_ok = gpu.shuffle xor %%%s, %%%s, %%%s : %s" % (r, r, x, k.const(mask, "i32"), k.const(32, "i32"), t))
    k.types[r] = t
    return r


def transpose_sum(k, vals, lane, t):
    """vals[c] summed over the SIMD group's lanes, ending in lane c (32 values): recursive halving, each lane
    keeping the half its lane bit selects and receiving the partner's sums of it (31 shuffles in all)"""
    n = len(vals)
    assert n == 32
    for s in (16, 8, 4, 2, 1):
        hi = k.cmpi("ne", k.band(lane, k.const(s, "i32")), k.const(0, "i32"))
        nxt = []
        for c in range(s):
            lo_v, hi_v = vals[c], vals[c + s]
            send = k.select(hi, lo_v, hi_v)
            keep = k.select(hi, hi_v, lo_v)
            nxt.append(k.add(keep, xshfl(k, send, s, t)))
        vals = nxt
    return vals[0]


def geqr2r(p, t, single=False):
    """{p}geqr2r: a thread per row (as many rows as its registers allow a workgroup) holding the row in registers.
    Per column: the norm (a block reduction, also carrying alpha), then w_c = v^T A(:, c) (c > jj) and z_c = v^T V(:, c)
    (c < jj, the Gram matrix's column jj) in one reduction (a transposing SIMD-group sum, a store per lane, the
    groups' partial sums), the update in registers: two barriers a column. T's column jj (dlarft) follows from
    z: in f32 every lane r carries T's row r through the loop; in f64 (registers) one SIMD group builds T at the
    end from the Gram matrix."""
    t_in_loop = t == "f32"
    wg = [] if single else [("sv", "memref<32x%s, 3>" % t), ("al", "memref<1x%s, 3>" % t),
                         ("part", "memref<%dx%s, 3>" % (32 * NB, t))]
    if not t_in_loop:
        wg += [("gm", "memref<%dx%s, 3>" % (NB * NB, t)), ("tv", "memref<%dx%s, 3>" % (NB, t))]
    k = Kernel("%sgeqr2r%s" % (p, "1" if single else ""), [("m", "i32"), ("jb", "i32"), ("lda", "i32"), ("j0", "i32"), ("a", buf(t)),
                                ("tau", buf(t)), ("v", buf(t)), ("tt", buf(t))], workgroup=wg)
    k.ids()
    tid = k.from_index(k.tid)
    T = k.from_index(k.bdim)
    lane = k.remu(tid, 32)
    grp = k.divu(tid, 32)
    ngrp = k.divu(T, 32)
    rows = k.sub("m", "j0")
    act = k.cmpi("slt", tid, rows)
    row = k.add("j0", k.select(act, tid, k.const(0, "i32")))
    zero, one = k.const(0.0, t), k.const(1.0, t)
    C = [k.const(c, "i32") for c in range(NB)]
    live = k.cmpi("ult", lane, ngrp)

    def ssum(x):
        return k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (x, t, t), t)

    v0 = []
    for c in range(NB):
        with k.if_(k.band(act, k.cmpi("slt", C[c], "jb")), [t]) as f:
            k.yield_(k.load("a", at(k, row, k.add("j0", C[c]))))
            f.else_()
            k.yield_(zero)
        v0.append(f.results[0])
    carried = v0 + ([zero] * NB if t_in_loop else [])
    with k.for_(0, "jb", 1, carried) as (jj, state):
        # rows rotate with the column: position q holds column (jj + q) % 32 (T's rows too), column jj is at 0
        v, tr = state[:NB], state[NB:]
        x = v[0]
        lim = k.sub(k.const(NB, "i32"), jj)  # positions from lim on hold columns left of jj
        is_j = k.cmpi("eq", tid, jj)
        below = k.band(act, k.cmpi("sgt", tid, jj))
        # |x|^2 below the diagonal and alpha = A(jj, jj)
        s1 = ssum(k.select(below, k.mul(x, x), zero))
        if single:
            # one SIMD group (geqr2r1): its sum and a shuffle, no threadgroup memory
            xn2, alpha = s1, bcast(k, x, jj, t)
        else:
            with k.if_(k.cmpi("eq", lane, 0)):
                k.store(s1, "sv", grp)
                k.yield_()
            with k.if_(is_j):
                k.store(x, "al", k.const(0, "i32"))
                k.yield_()
            k.barrier()
            xn2 = ssum(k.select(live, k.load("sv", lane), zero))
            alpha = k.load("al", k.const(0, "i32"))
        h = k.math("sqrt", k.fma(alpha, alpha, xn2))
        beta = k.select(k.cmpf("oge", alpha, zero), k.neg(h), h)
        nz = k.cmpf("une", xn2, zero)
        tau = k.select(nz, k.divf(k.sub(beta, alpha), beta), zero)
        scale = k.divf(one, k.sub(alpha, beta))
        # this row's reflector entry (1 on the diagonal, 0 above it)
        vi = k.select(is_j, one, k.select(k.band(below, nz), k.mul(x, scale), x))
        vi = k.select(k.band(act, k.cmpi("sge", tid, jj)), vi, zero)
        # products with the columns: A(i, c) right of jj, V(i, c) left of it. vi is 0 above row jj, where
        # V(:, c < jj) would need masking, so the registers serve as they are; column jj's own sum is unused
        mine = transpose_sum(k, [k.mul(vi, v[c]) for c in range(NB)], lane, t)
        if single:
            tot = mine
        else:
            k.store(mine, "part", k.add(k.mul(grp, 32), lane))
            k.barrier()
            with k.for_(0, ngrp, 1, [zero]) as (g, (acc,)):
                k.yield_(k.add(acc, k.load("part", k.add(k.mul(g, 32), lane))))
            tot = k._last_for.results[0]
        W = [bcast(k, tot, C[c], t) for c in range(NB)]
        with k.if_(k.cmpi("eq", tid, 0)):
            k.store(tau, "tau", k.add("j0", jj))
            if not t_in_loop:
                k.store(tau, "tv", jj)
            k.yield_()
        if t_in_loop:
            # T(r, jj) = -tau sum_{l<jj} T(r, l) z_l (row r's entries are 0 left of r and from jj on, and
            # position 0, column jj, is still 0)
            acc = zero
            for l in range(NB):
                acc = k.fma(tr[l], W[l], acc)
            tval = k.select(k.cmpi("slt", lane, jj), k.mul(k.neg(tau), acc),
                            k.select(k.cmpi("eq", lane, jj), tau, zero))
            tr = [tval] + list(tr[1:])
        else:
            # the Gram matrix's column jj (rows c < jj: lanes from lim on), for T
            with k.if_(k.band(k.cmpi("eq", grp, 0), k.cmpi("sge", lane, lim))):
                c = k.band(k.add(jj, lane), k.const(NB - 1, "i32"))
                k.store(tot, "gm", k.add(c, k.mul(jj, NB)))
                k.yield_()
        # A(i, c) -= tau v_i w_c for c > jj; column jj: beta on the diagonal, the reflector below
        tvi = k.mul(tau, vi)
        colj = k.select(is_j, k.select(nz, beta, x), k.select(below, vi, x))
        out = [colj]
        for c in range(1, NB):
            out.append(k.select(k.cmpi("slt", C[c], lim), k.sub(v[c], k.mul(tvi, W[c])), v[c]))
        tr = list(tr)
        k.yield_(*(out[1:] + out[:1] + tr[1:] + tr[:1]))
    res = k._last_for.results
    v = res[:NB]
    cols = [k.band(k.add("jb", C[q]), k.const(NB - 1, "i32")) for q in range(NB)]  # position q's column
    for q in range(NB):
        c = cols[q]
        with k.if_(k.band(act, k.cmpi("slt", c, "jb"))):
            k.store(v[q], "a", at(k, row, k.add("j0", c)))
            vv = k.select(k.cmpi("sgt", tid, c), v[q], k.select(k.cmpi("eq", tid, c), one, zero))
            k.store(vv, "v", k.add(tid, k.mul(c, rows)))
            k.yield_()
    if t_in_loop:
        tr = res[NB:]
        with k.if_(k.cmpi("eq", grp, 0)):
            for q in range(NB):
                c = cols[q]
                with k.if_(k.band(k.cmpi("slt", lane, "jb"), k.cmpi("slt", c, "jb"))):
                    k.store(tr[q], "tt", k.add(lane, k.mul(c, "jb")))
                    k.yield_()
            k.yield_()
        return k.text()
    k.barrier()
    # T (dlarft): column i: T(r, i) = -tau_i sum_{l=r}^{i-1} T(r, l) G(l, i), T(i, i) = tau_i; lane r holds row r
    with k.if_(k.cmpi("eq", grp, 0)):
        trow = [zero] * NB
        with k.for_(0, "jb", 1, trow) as (i, tr):
            gl = k.select(k.cmpi("slt", lane, i), k.load("gm", k.add(lane, k.mul(i, NB))), zero)
            acc = zero
            for l in range(NB):
                acc = k.fma(tr[l], bcast(k, gl, C[l], t), acc)
            ti = k.load("tv", i)
            val = k.select(k.cmpi("slt", lane, i), k.mul(k.neg(ti), acc), k.select(k.cmpi("eq", lane, i), ti, zero))
            k.yield_(*[k.select(k.cmpi("eq", i, C[c]), val, tr[c]) for c in range(NB)])
        tr = k._last_for.results
        for c in range(NB):
            with k.if_(k.band(k.cmpi("slt", lane, "jb"), k.cmpi("slt", C[c], "jb"))):
                k.store(tr[c], "tt", k.add(lane, k.mul(C[c], "jb")))
                k.yield_()
        k.yield_()
    return k.text()


def jrot(p, t):
    k = Kernel("%sjrot" % p, [("m", "i32"), ("n", "i32"), ("nn", "i32"), ("rnd", "i32"), ("b", buf(t)),
                              ("ldb", "i32"), ("v", buf(t)), ("ldv", "i32"), ("withv", "i32"), ("tol", t),
                              ("flag", buf("i32"))],
               workgroup=[("red", "memref<96x%s, 3>" % t)])
    k.ids()
    tid = k.from_index(k.tid)
    bid = k.from_index(k.bid)
    T = k.from_index(k.bdim)
    lane = k.remu(tid, 32)
    grp = k.divu(tid, 32)
    zero, one = k.const(0.0, t), k.const(1.0, t)
    n1 = k.sub("nn", 1)

    def slot(x):
        return k.select(k.cmpi("eq", x, 0), k.const(0, "i32"), wrap1(k, x, "rnd", n1))

    s0, s1 = slot(bid), slot(k.sub(n1, bid))
    pc, qc = k.mins(s0, s1), k.maxs(s0, s1)
    valid = k.cmpi("slt", qc, "n")
    qe = k.select(valid, qc, pc)
    bp, bq = k.mul(pc, "ldb"), k.mul(qe, "ldb")
    with k.for_(tid, "m", T, [zero, zero, zero]) as (i, (al, be, ga)):
        x = k.load("b", k.add(i, bp))
        y = k.load("b", k.add(i, bq))
        k.yield_(k.fma(x, x, al), k.fma(y, y, be), k.fma(x, y, ga))
    parts = k._last_for.results
    for c in range(3):
        r = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (parts[c], t, t), t)
        with k.if_(k.cmpi("eq", lane, 0)):
            k.store(r, "red", k.add(grp, 32 * c))
            k.yield_()
    k.barrier()
    ng = k.divu(T, 32)
    with k.for_(0, ng, 1, [zero, zero, zero]) as (g, (al, be, ga)):
        k.yield_(k.add(al, k.load("red", g)), k.add(be, k.load("red", k.add(g, 32))),
                 k.add(ga, k.load("red", k.add(g, 64))))
    al, be, ga = k._last_for.results
    big = k.cmpf("ogt", k.math("absf", ga), k.mul("tol", k.math("sqrt", k.mul(al, be))))
    with k.if_(k.band(valid, big)):
        zeta = k.divf(k.sub(be, al), k.add(ga, ga))
        sg = k.select(k.cmpf("oge", zeta, zero), one, k.const(-1.0, t))
        tt = k.divf(sg, k.add(k.math("absf", zeta), k.math("sqrt", k.fma(zeta, zeta, one))))
        c = k.divf(one, k.math("sqrt", k.fma(tt, tt, one)))
        sn = k.mul(c, tt)
        ns = k.neg(sn)
        with k.for_(tid, "m", T) as i:
            ip, iq = k.add(i, bp), k.add(i, bq)
            x = k.load("b", ip)
            y = k.load("b", iq)
            k.store(k.fma(c, x, k.mul(ns, y)), "b", ip)
            k.store(k.fma(sn, x, k.mul(c, y)), "b", iq)
        with k.if_(k.cmpi("ne", "withv", 0)):
            vp, vq = k.mul(pc, "ldv"), k.mul(qe, "ldv")
            with k.for_(tid, "n", T) as i:
                ip, iq = k.add(i, vp), k.add(i, vq)
                x = k.load("v", ip)
                y = k.load("v", iq)
                k.store(k.fma(c, x, k.mul(ns, y)), "v", ip)
                k.store(k.fma(sn, x, k.mul(c, y)), "v", iq)
            k.yield_()
        with k.if_(k.cmpi("eq", tid, 0)):
            k.store(k.const(1, "i32"), "flag", 0)
            k.yield_()
        k.yield_()
    return k.text()


def rotate_pair(k, t, mem, bp, bq, lane, rows, valid, tol, vmem=None, vp=None, vq=None, vrows=None, wv=None,
                ru=None, fit_only=False):
    """one SIMD group: the dot products of columns at bp and bq (rows entries), and the rotation that makes them
    orthogonal if they are not (and valid), applied to them and to V's columns at vp, vq (wv); returns whether it
    rotated. The row loops take ru rows per lane at a time (indices clamped, loads all issued before use) so their
    memory latencies overlap; when both columns of B and of V fit (rows, vrows <= 32 ru) every load is issued at the
    start and the values stay in registers (one memory wait per rotation instead of three)"""
    ru = ru or RU
    zero, one = k.const(0.0, t), k.const(1.0, t)

    def rows_at(i, n_):
        rs = [k.add(i, 32 * u) for u in range(ru)]
        return [k.cmpi("slt", r, n_) for r in rs], [k.mins(r, k.sub(n_, 1)) for r in rs]

    def masked(m_, base, ok, rc):
        return [k.select(o, k.load(m_, k.add(r, base)), zero) for o, r in zip(ok, rc)]

    def dots(xs, ys, acc):
        al, be, ga = acc
        for x, y in zip(xs, ys):
            al, be, ga = k.fma(x, x, al), k.fma(y, y, be), k.fma(x, y, ga)
        return al, be, ga

    def rotation(parts):
        """(whether to rotate, c, s) from the lanes' partial sums"""
        al, be, ga = [k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (x, t, t), t) for x in parts]
        # f32: the hardware's square roots and reciprocals (FAST): the angle need not be exact, and c^2 + s^2 = 1
        # within an ulp or two as before (s = c t, c = 1 / sqrt(1 + t^2)); syevd 40: 393 -> 329 us, with errors no
        # larger (values, residual, orthogonality at n = 40 to 100). f64 is emulated and exact either way
        f = FAST and t == "f32"
        big = k.band(valid, k.cmpf("ogt", k.math("absf", ga), k.mul(tol, k.math("sqrt", k.mul(al, be), f))))
        # c = s = 0 when not rotating: the values are not used then (the guard is big)
        gs = k.select(big, ga, one)
        zeta = k.divf(k.sub(be, al), k.add(gs, gs), f)
        sg = k.select(k.cmpf("oge", zeta, zero), one, k.const(-1.0, t))
        tt = k.divf(sg, k.add(k.math("absf", zeta), k.math("sqrt", k.fma(zeta, zeta, one), f)), f)
        c = k.math("rsqrt", k.fma(tt, tt, one), f) if f else k.divf(one, k.math("sqrt", k.fma(tt, tt, one)))
        return big, c, k.mul(c, tt)

    def put(m_, p_, q_, ok, rc, xs, ys, c, sn):
        ns = k.neg(sn)
        for o, r, x, y in zip(ok, rc, xs, ys):
            with k.if_(o):
                k.store(k.fma(c, x, k.mul(ns, y)), m_, k.add(r, p_))
                k.store(k.fma(sn, x, k.mul(c, y)), m_, k.add(r, q_))
                k.yield_()

    if fit_only:
        # the caller's columns always fit (rows, vrows <= 32 ru): no loop path, fewer registers
        ok, rc = rows_at(lane, rows)
        xs, ys = masked(mem, bp, ok, rc), masked(mem, bq, ok, rc)
        if vmem is not None:
            vok, vrc = rows_at(lane, vrows)
            vxs, vys = masked(vmem, vp, vok, vrc), masked(vmem, vq, vok, vrc)
        big, c, sn = rotation(dots(xs, ys, (zero, zero, zero)))
        with k.if_(big):
            put(mem, bp, bq, ok, rc, xs, ys, c, sn)
            if vmem is not None:
                with k.if_(wv):
                    put(vmem, vp, vq, vok, vrc, vxs, vys, c, sn)
                    k.yield_()
            k.yield_()
        return big
    cap = k.const(32 * ru, "i32")
    fits = k.cmpi("sle", rows, cap)
    if vmem is not None:
        fits = k.band(fits, k.cmpi("sle", vrows, cap))
    with k.if_(fits, ["i1"]) as fi:
        ok, rc = rows_at(lane, rows)
        xs, ys = masked(mem, bp, ok, rc), masked(mem, bq, ok, rc)
        if vmem is not None:
            vok, vrc = rows_at(lane, vrows)
            vxs, vys = masked(vmem, vp, vok, vrc), masked(vmem, vq, vok, vrc)
        big, c, sn = rotation(dots(xs, ys, (zero, zero, zero)))
        with k.if_(big):
            put(mem, bp, bq, ok, rc, xs, ys, c, sn)
            if vmem is not None:
                with k.if_(wv):
                    put(vmem, vp, vq, vok, vrc, vxs, vys, c, sn)
                    k.yield_()
            k.yield_()
        k.yield_(big)
        fi.else_()
        with k.for_(lane, rows, 32 * ru, [zero, zero, zero]) as (i, acc):
            ok, rc = rows_at(i, rows)
            k.yield_(*dots(masked(mem, bp, ok, rc), masked(mem, bq, ok, rc), acc))
        big, c, sn = rotation(k._last_for.results)
        with k.if_(big):
            def apply(m_, p_, q_, n_):
                with k.for_(lane, n_, 32 * ru) as i:
                    ok, rc = rows_at(i, n_)
                    xs = [k.load(m_, k.add(r, p_)) for r in rc]
                    ys = [k.load(m_, k.add(r, q_)) for r in rc]
                    put(m_, p_, q_, ok, rc, xs, ys, c, sn)

            apply(mem, bp, bq, rows)
            if vmem is not None:
                with k.if_(wv):
                    apply(vmem, vp, vq, vrows)
                    k.yield_()
            k.yield_()
        k.yield_(big)
    return fi.results[0]


RU = 4
# the rotations' square roots and divisions as the hardware's approximations (ZLUDA_SOLVER_GEN_FAST=0: exact)
FAST = os.environ.get("ZLUDA_SOLVER_GEN_FAST", "1") != "0"


def tournament(k, x, rnd, n1):
    """the player at slot x in round rnd of a round-robin of n1 + 1 players (slot 0 fixed)"""
    return k.select(k.cmpi("eq", x, 0), k.const(0, "i32"), wrap1(k, x, rnd, n1))


def wrap1(k, x, rnd, n1):
    """(x - 1 + rnd) mod n1 + 1 for x in [1, n1] and rnd in [0, n1): one compare and select, not a division"""
    v = k.add(k.sub(x, 1), rnd)
    return k.add(k.select(k.cmpi("sge", v, n1), k.sub(v, n1), v), 1)


def jblock(p, t, ru=None):
    """{p}jblock(m, n, nb, nblk, rnd, b, ldb, v, ldv, withv, tol, flag): outer round rnd of a round-robin of nblk
    (even) blocks of nb columns, a workgroup per block pair (I, J): an inner sweep over the 2 nb columns of I and J
    (2 nb - 1 rounds, a SIMD group per pair, a barrier between rounds), columns beyond n skipped"""
    k = Kernel("%sjblock%s" % (p, ru or ""), [("m", "i32"), ("n", "i32"), ("nb", "i32"), ("nblk", "i32"),
                                              ("rnd", "i32"), ("b", buf(t)), ("ldb", "i32"), ("v", buf(t)),
                                              ("ldv", "i32"), ("withv", "i32"), ("tol", t), ("flag", buf("i32"))])
    k.ids()
    tid = k.from_index(k.tid)
    bid = k.from_index(k.bid)
    T = k.from_index(k.bdim)
    lane = k.remu(tid, 32)
    grp = k.divu(tid, 32)
    ng = k.divu(T, 32)
    nb1 = k.sub("nblk", 1)
    b0, b1 = tournament(k, bid, "rnd", nb1), tournament(k, k.sub(nb1, bid), "rnd", nb1)
    c0, c1 = k.mul(b0, "nb"), k.mul(b1, "nb")
    w = k.add("nb", "nb")
    w1 = k.sub(w, 1)
    wv = k.cmpi("ne", "withv", 0)

    def col(l):
        return k.select(k.cmpi("slt", l, "nb"), k.add(c0, l), k.add(c1, k.sub(l, "nb")))

    with k.for_(0, w1, 1, [k.const(0, "i32")]) as (ir, (rot0,)):
        with k.for_(grp, "nb", ng, [rot0]) as (pr, (rot,)):
            g0, g1 = col(tournament(k, pr, ir, w1)), col(tournament(k, k.sub(w1, pr), ir, w1))
            pc, qc = k.mins(g0, g1), k.maxs(g0, g1)
            valid = k.cmpi("slt", qc, "n")
            # the last block pads beyond n: both columns may be past it (read column 0 then, not rotated)
            pe = k.select(k.cmpi("slt", pc, "n"), pc, k.const(0, "i32"))
            qe = k.select(valid, qc, pe)
            big = rotate_pair(k, t, "b", k.mul(pe, "ldb"), k.mul(qe, "ldb"), lane, "m", valid, "tol",
                              "v", k.mul(pe, "ldv"), k.mul(qe, "ldv"), "n", wv, ru=ru, fit_only=ru is not None)
            k.yield_(k.select(big, k.const(1, "i32"), rot))
        k.barrier()
        k.yield_(k._last_for.results[0])
    with k.if_(k.band(k.cmpi("ne", k._last_for.results[0], 0), k.cmpi("eq", lane, 0))):
        k.store(k.const(1, "i32"), "flag", 0)
        k.yield_()
    return k.text()


JCAP = {"f32": 7936, "f64": 3968}


def jsmall(p, t, ru=1):
    """the whole Jacobi (up to maxsw sweeps) in one workgroup with B (m x n) and V (n x n, withv) in threadgroup memory
    ((m + n) n <= JCAP): a SIMD group per pair, barriers between rounds; flag[0] = the sweeps done"""
    cap = JCAP[t]
    k = Kernel("%sjsmall%s" % (p, "" if ru == 1 else ru), [("m", "i32"), ("n", "i32"), ("nn", "i32"),
                                                           ("b", buf(t)), ("v", buf(t)), ("withv", "i32"),
                                                           ("tol", t), ("maxsw", "i32"), ("flag", buf("i32"))],
               workgroup=[("sh", "memref<%dx%s, 3>" % (cap, t)), ("gf", "memref<32xi32, 3>")])
    k.ids()
    tid = k.from_index(k.tid)
    T = k.from_index(k.bdim)
    lane = k.remu(tid, 32)
    grp = k.divu(tid, 32)
    ng = k.divu(T, 32)
    zero, one = k.const(0.0, t), k.const(1.0, t)
    n1 = k.sub("nn", 1)
    half = k.divu("nn", 2)
    wv = k.cmpi("ne", "withv", 0)
    mn = k.mul("m", "n")
    nsq = k.mul("n", "n")
    with k.for_(tid, mn, T) as e:
        k.store(k.load("b", e), "sh", e)
    with k.if_(wv):
        with k.for_(tid, nsq, T) as e:
            k.store(k.select(k.cmpi("eq", k.remu(e, "n"), k.divu(e, "n")), one, zero), "sh", k.add(mn, e))
        k.yield_()
    k.barrier()
    with k.for_(0, "maxsw", 1, [k.const(1, "i32"), k.const(0, "i32")]) as (sw, (cont, done)):
        with k.if_(k.cmpi("ne", cont, 0), ["i32", "i32"]) as fi:
            with k.for_(0, n1, 1, [k.const(0, "i32")]) as (rnd, (rot0,)):
                with k.for_(grp, half, ng, [rot0]) as (pr, (rot,)):
                    def slot(x):
                        return k.select(k.cmpi("eq", x, 0), k.const(0, "i32"), wrap1(k, x, rnd, n1))

                    s0, s1 = slot(pr), slot(k.sub(n1, pr))
                    pc, qc = k.mins(s0, s1), k.maxs(s0, s1)
                    valid = k.cmpi("slt", qc, "n")
                    qe = k.select(valid, qc, pc)
                    big = rotate_pair(k, t, "sh", k.mul(pc, "m"), k.mul(qe, "m"), lane, "m", valid, "tol",
                                      "sh", k.add(mn, k.mul(pc, "n")), k.add(mn, k.mul(qe, "n")), "n", wv, ru=ru,
                                      fit_only=ru > 1)
                    k.yield_(k.select(big, k.const(1, "i32"), rot))
                k.barrier()
                k.yield_(k._last_for.results[0])
            mine = k._last_for.results[0]
            with k.if_(k.cmpi("eq", lane, 0)):
                k.store(mine, "gf", grp)
                k.yield_()
            k.barrier()
            with k.for_(0, ng, 1, [k.const(0, "i32")]) as (g, (anyr,)):
                k.yield_(k.bor(anyr, k.load("gf", g)))
            anyr = k._last_for.results[0]
            k.barrier()
            k.yield_(anyr, k.add(done, 1))
            fi.else_()
            k.yield_(cont, done)
        k.yield_(*fi.results)
    sweeps = k._last_for.results[1]
    with k.for_(tid, mn, T) as e:
        k.store(k.load("sh", e), "b", e)
    with k.if_(wv):
        with k.for_(tid, nsq, T) as e:
            k.store(k.load("sh", k.add(mn, e)), "v", e)
        k.yield_()
    with k.if_(k.cmpi("eq", tid, 0)):
        k.store(sweeps, "flag", 0)
        k.yield_()
    return k.text()


def crotate_pair(k, t, mem, bp, bq, lane, rows, valid, tol, vmem, vp, vq, vrows, wv, ru=2, fit_only=False):
    """rotate_pair for complex columns (interleaved re, im; bp, bq, vp, vq offsets in reals): with the dots
    al = |x|^2, be = |y|^2, g = x^H y, y is turned by conj(e), e = g / |g| (x^H y real then), and the real rotation
    of (al, be, |g|) applied; V's columns the same. Returns whether it rotated"""
    zero, one = k.const(0.0, t), k.const(1.0, t)
    f = FAST and t == "f32"

    def rows_at(i, n_):
        rs = [k.add(i, 32 * u) for u in range(ru)]
        return [k.cmpi("slt", r, n_) for r in rs], [k.mins(r, k.sub(n_, 1)) for r in rs]

    def masked(m_, base, ok, rc):
        out = []
        for o, r in zip(ok, rc):
            e = k.add(base, k.add(r, r))
            out.append((k.select(o, k.load(m_, e), zero), k.select(o, k.load(m_, k.add(e, 1)), zero)))
        return out

    def dots(xs, ys, acc):
        al, be, gr, gi = acc
        for (xr, xi), (yr, yi) in zip(xs, ys):
            al = k.fma(xi, xi, k.fma(xr, xr, al))
            be = k.fma(yi, yi, k.fma(yr, yr, be))
            gr = k.fma(xi, yi, k.fma(xr, yr, gr))
            gi = k.fma(xr, yi, k.fma(k.neg(xi), yr, gi))
        return al, be, gr, gi

    def rotation(parts):
        al, be, gr, gi = [k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (x, t, t), t) for x in parts]
        ga = k.math("sqrt", k.fma(gr, gr, k.mul(gi, gi)), f)
        big = k.band(valid, k.cmpf("ogt", ga, k.mul(tol, k.math("sqrt", k.mul(al, be), f))))
        gs = k.select(big, ga, one)
        rg = k.divf(one, gs, f)
        er, ei = k.mul(gr, rg), k.mul(gi, rg)
        zeta = k.divf(k.sub(be, al), k.add(gs, gs), f)
        sg = k.select(k.cmpf("oge", zeta, zero), one, k.const(-1.0, t))
        tt = k.divf(sg, k.add(k.math("absf", zeta), k.math("sqrt", k.fma(zeta, zeta, one), f)), f)
        c = k.math("rsqrt", k.fma(tt, tt, one), f) if f else k.divf(one, k.math("sqrt", k.fma(tt, tt, one)))
        return big, c, k.mul(c, tt), er, ei

    def put(m_, p_, q_, ok, rc, xs, ys, c, sn, er, ei):
        ns = k.neg(sn)
        for o, r, (xr, xi), (yr, yi) in zip(ok, rc, xs, ys):
            with k.if_(o):
                # y~ = conj(e) y
                tr = k.fma(er, yr, k.mul(ei, yi))
                ti = k.fma(er, yi, k.mul(k.neg(ei), yr))
                ep, eq = k.add(p_, k.add(r, r)), k.add(q_, k.add(r, r))
                k.store(k.fma(c, xr, k.mul(ns, tr)), m_, ep)
                k.store(k.fma(c, xi, k.mul(ns, ti)), m_, k.add(ep, 1))
                k.store(k.fma(sn, xr, k.mul(c, tr)), m_, eq)
                k.store(k.fma(sn, xi, k.mul(c, ti)), m_, k.add(eq, 1))
                k.yield_()

    z4 = (zero, zero, zero, zero)
    if fit_only:
        # the caller's columns always fit (rows, vrows <= 32 ru): no loop path, fewer registers
        ok, rc = rows_at(lane, rows)
        xs, ys = masked(mem, bp, ok, rc), masked(mem, bq, ok, rc)
        vok, vrc = rows_at(lane, vrows)
        vxs, vys = masked(vmem, vp, vok, vrc), masked(vmem, vq, vok, vrc)
        big, c, sn, er, ei = rotation(dots(xs, ys, z4))
        with k.if_(big):
            put(mem, bp, bq, ok, rc, xs, ys, c, sn, er, ei)
            with k.if_(wv):
                put(vmem, vp, vq, vok, vrc, vxs, vys, c, sn, er, ei)
                k.yield_()
            k.yield_()
        return big
    cap = k.const(32 * ru, "i32")
    fits = k.band(k.cmpi("sle", rows, cap), k.cmpi("sle", vrows, cap))
    with k.if_(fits, ["i1"]) as fi:
        ok, rc = rows_at(lane, rows)
        xs, ys = masked(mem, bp, ok, rc), masked(mem, bq, ok, rc)
        vok, vrc = rows_at(lane, vrows)
        vxs, vys = masked(vmem, vp, vok, vrc), masked(vmem, vq, vok, vrc)
        big, c, sn, er, ei = rotation(dots(xs, ys, z4))
        with k.if_(big):
            put(mem, bp, bq, ok, rc, xs, ys, c, sn, er, ei)
            with k.if_(wv):
                put(vmem, vp, vq, vok, vrc, vxs, vys, c, sn, er, ei)
                k.yield_()
            k.yield_()
        k.yield_(big)
        fi.else_()
        with k.for_(lane, rows, 32 * ru, list(z4)) as (i, acc):
            ok, rc = rows_at(i, rows)
            k.yield_(*dots(masked(mem, bp, ok, rc), masked(mem, bq, ok, rc), acc))
        big, c, sn, er, ei = rotation(k._last_for.results)
        with k.if_(big):
            def apply(m_, p_, q_, n_):
                with k.for_(lane, n_, 32 * ru) as i:
                    ok, rc = rows_at(i, n_)
                    put(m_, p_, q_, ok, rc, masked(m_, p_, ok, rc), masked(m_, q_, ok, rc), c, sn, er, ei)

            apply(mem, bp, bq, rows)
            with k.if_(wv):
                apply(vmem, vp, vq, vrows)
                k.yield_()
            k.yield_()
        k.yield_(big)
    return fi.results[0]


def cjsmall(p, t, ru=2, fit_only=False):
    """{p}cjsmall(m, n, nn, b, v, withv, tol, maxsw, flag): jsmall for a complex B (m x n) and V (n x n), interleaved
    re, im (2 (m + n) n <= JCAP reals): the whole one-sided Jacobi in one workgroup; flag[0] = the sweeps done"""
    cap = JCAP[t]
    k = Kernel("%scjsmall%s" % (p, "f%d" % ru if fit_only else ""), [("m", "i32"), ("n", "i32"), ("nn", "i32"), ("b", buf(t)), ("v", buf(t)),
                                 ("withv", "i32"), ("tol", t), ("maxsw", "i32"), ("flag", buf("i32"))],
               workgroup=[("sh", "memref<%dx%s, 3>" % (cap, t)), ("gf", "memref<32xi32, 3>")])
    k.ids()
    tid = k.from_index(k.tid)
    T = k.from_index(k.bdim)
    lane = k.remu(tid, 32)
    grp = k.divu(tid, 32)
    ng = k.divu(T, 32)
    zero, one = k.const(0.0, t), k.const(1.0, t)
    n1 = k.sub("nn", 1)
    half = k.divu("nn", 2)
    wv = k.cmpi("ne", "withv", 0)
    mn = k.mul(k.mul("m", "n"), 2)
    nsq = k.mul(k.mul("n", "n"), 2)
    m2, n2 = k.add("m", "m"), k.add("n", "n")
    with k.for_(tid, mn, T) as e:
        k.store(k.load("b", e), "sh", e)
    with k.if_(wv):
        with k.for_(tid, nsq, T) as e:
            # real part (even e) of a diagonal entry: e / 2 = i + j n with i = j
            h = k.divu(e, 2)
            d = k.band(k.cmpi("eq", k.remu(e, 2), 0), k.cmpi("eq", k.remu(h, "n"), k.divu(h, "n")))
            k.store(k.select(d, one, zero), "sh", k.add(mn, e))
        k.yield_()
    k.barrier()
    with k.for_(0, "maxsw", 1, [k.const(1, "i32"), k.const(0, "i32")]) as (sw, (cont, done)):
        with k.if_(k.cmpi("ne", cont, 0), ["i32", "i32"]) as fi:
            with k.for_(0, n1, 1, [k.const(0, "i32")]) as (rnd, (rot0,)):
                with k.for_(grp, half, ng, [rot0]) as (pr, (rot,)):
                    def slot(x):
                        return k.select(k.cmpi("eq", x, 0), k.const(0, "i32"), wrap1(k, x, rnd, n1))

                    s0, s1 = slot(pr), slot(k.sub(n1, pr))
                    pc, qc = k.mins(s0, s1), k.maxs(s0, s1)
                    valid = k.cmpi("slt", qc, "n")
                    qe = k.select(valid, qc, pc)
                    big = crotate_pair(k, t, "sh", k.mul(pc, m2), k.mul(qe, m2), lane, "m", valid, "tol",
                                       "sh", k.add(mn, k.mul(pc, n2)), k.add(mn, k.mul(qe, n2)), "n", wv, ru=ru,
                                       fit_only=fit_only)
                    k.yield_(k.select(big, k.const(1, "i32"), rot))
                k.barrier()
                k.yield_(k._last_for.results[0])
            mine = k._last_for.results[0]
            with k.if_(k.cmpi("eq", lane, 0)):
                k.store(mine, "gf", grp)
                k.yield_()
            k.barrier()
            with k.for_(0, ng, 1, [k.const(0, "i32")]) as (g, (anyr,)):
                k.yield_(k.bor(anyr, k.load("gf", g)))
            anyr = k._last_for.results[0]
            k.barrier()
            k.yield_(anyr, k.add(done, 1))
            fi.else_()
            k.yield_(cont, done)
        k.yield_(*fi.results)
    sweeps = k._last_for.results[1]
    with k.for_(tid, mn, T) as e:
        k.store(k.load("sh", e), "b", e)
    with k.if_(wv):
        with k.for_(tid, nsq, T) as e:
            k.store(k.load("sh", k.add(mn, e)), "v", e)
        k.yield_()
    with k.if_(k.cmpi("eq", tid, 0)):
        k.store(sweeps, "flag", 0)
        k.yield_()
    return k.text()


def cjblock(p, t, ru=2, fit_only=False):
    """{p}cjblock(m, n, nb, nblk, rnd, b, ldb, v, ldv, withv, tol, flag): jblock for complex B and V (interleaved
    re, im; ldb, ldv in complex entries): outer round rnd of a round-robin of nblk blocks of nb columns, a workgroup
    per block pair, an inner sweep over their 2 nb columns (a SIMD group per pair, a barrier between rounds)"""
    k = Kernel("%scjblock%s" % (p, "f%d" % ru if fit_only else ""),
               [("m", "i32"), ("n", "i32"), ("nb", "i32"), ("nblk", "i32"), ("rnd", "i32"), ("b", buf(t)),
                ("ldb", "i32"), ("v", buf(t)), ("ldv", "i32"), ("withv", "i32"), ("tol", t), ("flag", buf("i32"))])
    k.ids()
    tid = k.from_index(k.tid)
    bid = k.from_index(k.bid)
    T = k.from_index(k.bdim)
    lane = k.remu(tid, 32)
    grp = k.divu(tid, 32)
    ng = k.divu(T, 32)
    nb1 = k.sub("nblk", 1)
    b0, b1 = tournament(k, bid, "rnd", nb1), tournament(k, k.sub(nb1, bid), "rnd", nb1)
    c0, c1 = k.mul(b0, "nb"), k.mul(b1, "nb")
    w = k.add("nb", "nb")
    w1 = k.sub(w, 1)
    wv = k.cmpi("ne", "withv", 0)
    lb2, lv2 = k.add("ldb", "ldb"), k.add("ldv", "ldv")

    def col(l):
        return k.select(k.cmpi("slt", l, "nb"), k.add(c0, l), k.add(c1, k.sub(l, "nb")))

    with k.for_(0, w1, 1, [k.const(0, "i32")]) as (ir, (rot0,)):
        with k.for_(grp, "nb", ng, [rot0]) as (pr, (rot,)):
            g0, g1 = col(tournament(k, pr, ir, w1)), col(tournament(k, k.sub(w1, pr), ir, w1))
            pc, qc = k.mins(g0, g1), k.maxs(g0, g1)
            valid = k.cmpi("slt", qc, "n")
            pe = k.select(k.cmpi("slt", pc, "n"), pc, k.const(0, "i32"))
            qe = k.select(valid, qc, pe)
            big = crotate_pair(k, t, "b", k.mul(pe, lb2), k.mul(qe, lb2), lane, "m", valid, "tol",
                               "v", k.mul(pe, lv2), k.mul(qe, lv2), "n", wv, ru=ru, fit_only=fit_only)
            k.yield_(k.select(big, k.const(1, "i32"), rot))
        k.barrier()
        k.yield_(k._last_for.results[0])
    with k.if_(k.band(k.cmpi("ne", k._last_for.results[0], 0), k.cmpi("eq", lane, 0))):
        k.store(k.const(1, "i32"), "flag", 0)
        k.yield_()
    return k.text()


def jinit(p, t):
    """B (m x n) = A, its symmetric completion (mode 1 lower, 2 upper) or its upper triangle (3), and B2 = B too if
    dup, V = I, colsum = the column sums of |B|: a SIMD group a column, its lanes over the rows 4 at a time (the loads
    issued before use)"""
    k = Kernel("%sjinit" % p, [("m", "i32"), ("n", "i32"), ("mode", "i32"), ("a", buf(t)), ("lda", "i32"),
                               ("b", buf(t)), ("b2", buf(t)), ("dup", "i32"), ("v", buf(t)), ("colsum", buf(t))])
    dup = k.cmpi("ne", "dup", 0)
    zero, one = k.const(0.0, t), k.const(1.0, t)
    lower = k.cmpi("eq", "mode", 1)
    upper = k.cmpi("eq", "mode", 2)
    triu = k.cmpi("eq", "mode", 3)
    lane = k.from_index(k.lane())
    gi, gn = k.ids()
    with k.for_(k.divu(gi, 32), "n", k.divu(gn, 32)) as j:
        with k.for_(lane, "m", 128, [zero]) as (i0, (acc,)):
            rows = [k.add(i0, 32 * u) for u in range(4)]
            oks = [k.cmpi("slt", i, "m") for i in rows]
            xs = []
            for i, ok in zip(rows, oks):
                ic = k.mins(i, k.sub("m", 1))
                # the mirror (A(j, i)) where the stored triangle does not hold A(i, j)
                mirror = k.bor(k.band(lower, k.cmpi("slt", ic, j)), k.band(upper, k.cmpi("sgt", ic, j)))
                x = k.load("a", k.select(mirror, k.add(j, k.mul(ic, "lda")), k.add(ic, k.mul(j, "lda"))))
                xs.append(k.select(k.band(triu, k.cmpi("sgt", ic, j)), zero, x))
            for i, ok, x in zip(rows, oks, xs):
                with k.if_(ok):
                    e = k.add(i, k.mul(j, "m"))
                    k.store(x, "b", e)
                    with k.if_(dup):
                        k.store(x, "b2", e)
                        k.yield_()
                    k.yield_()
                acc = k.add(acc, k.select(ok, k.math("absf", x), zero))
            k.yield_(acc)
        tot = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (k._last_for.results[0], t, t), t)
        with k.if_(k.cmpi("eq", lane, 0)):
            k.store(tot, "colsum", j)
            k.yield_()
        with k.for_(lane, "n", 32) as i:
            k.store(k.select(k.cmpi("eq", i, j), one, zero), "v", k.add(i, k.mul(j, "n")))
    return k.text()


def diagadd(p, t):
    k = Kernel("%sdiagadd" % p, [("n", "i32"), ("b", buf(t)), ("ldb", "i32"), ("s", t)])
    with k.grid_loop("n") as i:
        ix = k.add(i, k.mul(i, "ldb"))
        k.store(k.add(k.load("b", ix), "s"), "b", ix)
    return k.text()


def coldot(p, t):
    """out[j] = x_j . y_j: a SIMD group a column, its lanes over the rows 4 at a time"""
    k = Kernel("%scoldot" % p, [("m", "i32"), ("n", "i32"), ("x", buf(t)), ("ldx", "i32"), ("y", buf(t)),
                                ("ldy", "i32"), ("out", buf(t))])
    zero = k.const(0.0, t)
    lane = k.from_index(k.lane())
    gi, gn = k.ids()
    with k.for_(k.divu(gi, 32), "n", k.divu(gn, 32)) as j:
        bx, by = k.mul(j, "ldx"), k.mul(j, "ldy")
        with k.for_(lane, "m", 128, [zero]) as (i0, (acc,)):
            rows = [k.add(i0, 32 * u) for u in range(4)]
            oks = [k.cmpi("slt", i, "m") for i in rows]
            ics = [k.mins(i, k.sub("m", 1)) for i in rows]
            xs = [k.load("x", k.add(i, bx)) for i in ics]
            ys = [k.load("y", k.add(i, by)) for i in ics]
            for ok, x, y in zip(oks, xs, ys):
                acc = k.fma(k.select(ok, x, zero), y, acc)
            k.yield_(acc)
        tot = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (k._last_for.results[0], t, t), t)
        with k.if_(k.cmpi("eq", lane, 0)):
            k.store(tot, "out", j)
            k.yield_()
    return k.text()


def permcols(p, t):
    k = Kernel("%spermcols" % p, [("m", "i32"), ("n", "i32"), ("src", buf(t)), ("lds", "i32"), ("idx", buf("i32")),
                                  ("scl", buf(t)), ("usescl", "i32"), ("dst", buf(t)), ("ldd", "i32"),
                                  ("trans", "i32")])
    tr = k.cmpi("ne", "trans", 0)
    us = k.cmpi("ne", "usescl", 0)
    total = k.mul("m", "n")
    with k.grid_loop(total) as e:
        i = k.remu(e, "m")
        c = k.divu(e, "m")
        x = k.load("src", k.add(i, k.mul(k.load("idx", c), "lds")))
        sc = k.select(us, k.load("scl", k.select(us, c, k.const(0, "i32"))), k.const(1.0, t))
        k.store(k.mul(x, sc), "dst", k.select(tr, k.add(c, k.mul(i, "ldd")), k.add(i, k.mul(c, "ldd"))))
    return k.text()


def main():
    funcs = []
    for p, t in TYPES.items():
        funcs += [getf2(p, t), getf2r(p, t), getf2r(p, t, single=True), laswp(p, t), potf2(p, t), geqr2r(p, t), geqr2r(p, t, single=True), jrot(p, t), jsmall(p, t), jsmall(p, t, 2), jblock(p, t), jblock(p, t, 8), jinit(p, t),
                  diagadd(p, t), coldot(p, t), permcols(p, t), cjsmall(p, t), cjsmall(p, t, 1, True),
                  cjsmall(p, t, 2, True), cjblock(p, t), cjblock(p, t, 2, True),
                  cjblock(p, t, 4, True)]
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import gen_extra  # the complex kernels
    funcs += gen_extra.kernels()
    print(module("zluda_solver", funcs))


main()
