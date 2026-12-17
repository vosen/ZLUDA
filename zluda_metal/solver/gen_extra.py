"""cuSOLVER's complex kernels (q = c: complex f32, z: complex f64, emulated), imported by gen_kernels.py. A complex
matrix is its real type's buffer with A(i, j) = (a[2 (i + j lda)], a[2 (i + j lda) + 1]), column-major.

* {q}getf2(m, jb, lda, j0, a, piv, info, pivot): LU with partial pivoting (none if pivot = 0) of the panel A(j0:m, j0:j0+jb), one workgroup,
  row r belonging to thread (r - j0) % T. The pivot is the first largest |re| + |im| (LAPACK's icamax), the
  multipliers A(i, j) / pivot by a scaled reciprocal (no overflow for large pivots), the rank-1 update over the
  panel's columns. piv[j] = p + 1, info[0] = the first zero pivot's column + 1 (if info[0] was 0).
* {q}laswp(n, lda, j0, jb, a, piv, rev, skip): the row interchanges piv[j0 .. j0 + jb) on n columns, a thread per
  column, in order (rev: backwards); skip: not the panel's own columns [j0, j0 + jb).
* {q}getf2r(m, jb, lda, j0, a, piv, info, pivot), {q}getf2r1(...): the same with the panel's rows in registers, a
  thread per row (up to 32 SIMD groups for c, 16 for z; getf2r1 one SIMD group), as the real {p}getf2r.
* {q}potf2(jb, lda, uplo, j0, a, info): Hermitian Cholesky of the jb x jb diagonal block at A(j0, j0) (jb <= 32) by
  one SIMD group, a row per lane in registers, the columns by shuffles: lower L L^H, upper U^H U with U = L^H
  (read and written conjugated and transposed). The diagonal's imaginary parts are ignored and set to 0.
  info[0] = j0 + j + 1 for the first non-positive (or NaN) pivot (if info[0] was 0); the block is left as far as it
  was factored.
* {q}geqr2(m, jb, lda, j0, a, tau): Householder QR of the panel as LAPACK's zgeqr2 (zlarfg's reflectors), one
  workgroup, the panel in device memory.

Simulated, complex f32: getrf 64 696.4 -> 282.8 us and 192 2312.6 -> 947.6 with the register panels against
{q}getf2's; potrf 64 273.6 -> 82.3, 192 894.8 -> 320.8 with the register block against a thread per row in device
memory.
"""
from mlirgen import Kernel, buf

CTYPES = {"c": "f32", "z": "f64"}
TMAX = 1024
NB = 32


def _idx(k, i, j):
    """the index of A(i, j)'s real part"""
    return k.mul(k.add(i, k.mul(j, "lda")), k.const(2, "i32"))


def _ld(k, mem, ix):
    return k.load(mem, ix), k.load(mem, k.add(ix, k.const(1, "i32")))


def _st(k, v, mem, ix):
    k.store(v[0], mem, ix)
    k.store(v[1], mem, k.add(ix, k.const(1, "i32")))


def _mul(k, a, b):
    return (k.sub(k.mul(a[0], b[0]), k.mul(a[1], b[1])), k.add(k.mul(a[0], b[1]), k.mul(a[1], b[0])))


def _abs1(k, v):
    return k.add(k.math("absf", v[0]), k.math("absf", v[1]))


def getf2(q, t):
    k = Kernel("%sgetf2" % q, [("m", "i32"), ("jb", "i32"), ("lda", "i32"), ("j0", "i32"), ("a", buf(t)),
                               ("piv", buf("i32")), ("info", buf("i32")), ("pivot", "i32")],
               workgroup=[("sv", "memref<%dx%s, 3>" % (TMAX // 32, t)), ("si", "memref<%dxi32, 3>" % (TMAX // 32)),
                          ("prow", "memref<%dx%s, 3>" % (2 * NB, t)), ("orow", "memref<%dx%s, 3>" % (2 * NB, t))])
    k.ids()
    tid = k.from_index(k.tid)
    T = k.from_index(k.bdim)
    zero = k.const(0.0, t)
    two = k.const(2, "i32")
    first = k.add("j0", tid)
    with k.for_(0, "jb", 1) as jj:
        j = k.add("j0", jj)
        # 1. the first largest |re| + |im| in column j, rows >= j: this thread's rows, its SIMD group's, all
        lo = k.add(first, k.mul(k.divu(k.add(k.sub(j, first), k.sub(T, 1)), T), T))
        lo = k.select(k.cmpi("sge", first, j), first, lo)
        with k.for_(lo, "m", T, [k.const(-1.0, t), k.const(-1, "i32")]) as (r, (bv, bi)):
            v = _abs1(k, _ld(k, "a", _idx(k, r, j)))
            better = k.cmpf("ogt", v, bv)
            k.yield_(k.select(better, v, bv), k.select(better, r, bi))
        bv, bi = k._last_for.results
        mx = k.op("gpu.subgroup_reduce maxnumf %%%s : (%s) -> %s" % (bv, t, t), t)
        cand = k.select(k.band(k.cmpf("oeq", bv, mx), k.cmpi("sge", bi, 0)), bi, k.const(0x7FFFFFFF, "i32"))
        ci = k.op("gpu.subgroup_reduce minsi %%%s : (i32) -> i32" % cand, "i32")
        with k.if_(k.cmpi("eq", k.remu(tid, 32), 0)):
            k.store(mx, "sv", k.divu(tid, 32))
            k.store(ci, "si", k.divu(tid, 32))
            k.yield_()
        k.barrier()
        with k.for_(0, k.divu(k.add(T, 31), 32), 1, [k.const(-1.0, t), k.const(0x7FFFFFFF, "i32")]) as (g, (gv, gi)):
            v1, i1 = k.load("sv", g), k.load("si", g)
            take = k.bor(k.cmpf("ogt", v1, gv), k.band(k.cmpf("oeq", v1, gv), k.cmpi("slt", i1, gi)))
            k.yield_(k.select(take, v1, gv), k.select(take, i1, gi))
        prow_i = k._last_for.results[1]
        pr = k.select(k.bor(k.cmpi("slt", prow_i, 0), k.cmpi("sge", prow_i, "m")), j, prow_i)
        pr = k.select(k.cmpi("ne", "pivot", k.const(0, "i32")), pr, j)
        # 2. the pivot row and row j of the panel into threadgroup memory (by their owners)
        owner_p = k.cmpi("eq", k.remu(k.sub(pr, "j0"), T), tid)
        owner_j = k.cmpi("eq", k.remu(k.sub(j, "j0"), T), tid)
        for owner, row, dst in ((owner_p, pr, "prow"), (owner_j, j, "orow")):
            with k.if_(owner):
                with k.for_(0, "jb", 1) as c:
                    _st(k, _ld(k, "a", _idx(k, row, k.add("j0", c))), dst, k.mul(c, two))
                k.yield_()
        k.barrier()
        # 3. the swap, the multipliers and the rank-1 update, each row by its owner
        with k.if_(k.band(owner_p, k.cmpi("ne", pr, j))):
            with k.for_(0, "jb", 1) as c:
                _st(k, _ld(k, "orow", k.mul(c, two)), "a", _idx(k, pr, k.add("j0", c)))
            k.yield_()
        with k.if_(owner_j):
            with k.for_(0, "jb", 1) as c:
                _st(k, _ld(k, "prow", k.mul(c, two)), "a", _idx(k, j, k.add("j0", c)))
            k.yield_()
        pv = _ld(k, "prow", k.mul(jj, two))
        nonzero = k.bor(k.cmpf("une", pv[0], zero), k.cmpf("une", pv[1], zero))
        with k.if_(k.cmpi("eq", tid, 0)):
            k.store(k.add(pr, 1), "piv", j)
            with k.if_(k.band(k.cmpi("eq", k.load("info", 0), 0), k.bxor(nonzero, k.const(1, "i1")))):
                k.store(k.add(j, 1), "info", 0)
                k.yield_()
            k.yield_()
        with k.if_(nonzero):
            # 1 / p = conj(p) / |p|^2, scaled by s = max(|re|, |im|)
            ar, ai = k.math("absf", pv[0]), k.math("absf", pv[1])
            s = k.select(k.cmpf("ogt", ar, ai), ar, ai)
            pr_, pi_ = k.divf(pv[0], s), k.divf(pv[1], s)
            d = k.mul(s, k.fma(pr_, pr_, k.mul(pi_, pi_)))
            inv = (k.divf(pr_, d), k.neg(k.divf(pi_, d)))
            lo2 = k.add(first, k.mul(k.divu(k.add(k.sub(k.add(j, 1), first), k.sub(T, 1)), T), T))
            lo2 = k.select(k.cmpi("sgt", first, j), first, lo2)
            with k.for_(lo2, "m", T) as r:
                ix = _idx(k, r, j)
                l = _mul(k, _ld(k, "a", ix), inv)
                _st(k, l, "a", ix)
                with k.for_(k.add(jj, 1), "jb", 1) as c:
                    ix2 = _idx(k, r, k.add("j0", c))
                    x = _ld(k, "a", ix2)
                    u = _mul(k, l, _ld(k, "prow", k.mul(c, two)))
                    _st(k, (k.sub(x[0], u[0]), k.sub(x[1], u[1])), "a", ix2)
            k.yield_()
    return k.text()


def laswp(q, t):
    k = Kernel("%slaswp" % q, [("n", "i32"), ("lda", "i32"), ("j0", "i32"), ("jb", "i32"), ("a", buf(t)),
                               ("piv", buf("i32")), ("rev", "i32"), ("skip", "i32")])
    rev = k.cmpi("ne", "rev", k.const(0, "i32"))
    skip = k.cmpi("ne", "skip", k.const(0, "i32"))
    with k.grid_loop("n") as c:
        inpanel = k.band(skip, k.band(k.cmpi("sge", c, "j0"), k.cmpi("slt", c, k.add("j0", "jb"))))
        with k.if_(k.bxor(inpanel, k.const(1, "i1"))):
            with k.for_(0, "jb", 1) as s:
                j = k.add("j0", k.select(rev, k.sub(k.sub("jb", 1), s), s))
                pr = k.sub(k.load("piv", j), 1)
                with k.if_(k.cmpi("ne", pr, j)):
                    x, y = _idx(k, j, c), _idx(k, pr, c)
                    vx, vy = _ld(k, "a", x), _ld(k, "a", y)
                    _st(k, vy, "a", x)
                    _st(k, vx, "a", y)
                    k.yield_()
            k.yield_()
    return k.text()


def _bcast(k, x, src, t):
    """src's value of x in every lane of the SIMD group"""
    r = k.fresh("bc")
    k.emit("%%%s, %%%s_ok = gpu.shuffle idx %%%s, %%%s, %%%s : %s" % (r, r, x, src, k.const(32, "i32"), t))
    k.types[r] = t
    return r


def potf2(q, t):
    """one SIMD group: lane i holds row i of L (32 complex values) in registers, rotating so that column j is at
    position 0; column j's entries reach every lane by shuffles (no threadgroup memory, no barriers). As the real
    {p}potf2: rows above the diagonal and a failed column broadcast 0, so the update needs no branch or mask."""
    k = Kernel("%spotf2" % q, [("jb", "i32"), ("lda", "i32"), ("uplo", "i32"), ("j0", "i32"), ("a", buf(t)),
                               ("info", buf("i32"))])
    k.ids()
    i = k.remu(k.from_index(k.tid), 32)
    upper = k.cmpi("ne", "uplo", k.const(0, "i32"))
    zero = k.const(0.0, t)
    C = [k.const(c, "i32") for c in range(NB)]
    act = k.cmpi("slt", i, "jb")

    def gidx(r, c):
        """L(r, c): lower A(j0 + r, j0 + c); upper A(j0 + c, j0 + r), conjugated"""
        return _idx(k, k.add("j0", k.select(upper, c, r)), k.add("j0", k.select(upper, r, c)))

    v0 = []
    for c in range(NB):
        with k.if_(k.band(act, k.cmpi("sle", C[c], i)), [t, t]) as f:
            re, im = _ld(k, "a", gidx(i, C[c]))
            k.yield_(re, k.select(upper, k.neg(im), im))
            f.else_()
            k.yield_(zero, zero)
        v0 += list(f.results)
    with k.for_(0, "jb", 1, v0 + [k.const(0, "i32")]) as (j, vz):
        v = [(vz[2 * c], vz[2 * c + 1]) for c in range(NB)]
        iz = vz[2 * NB]
        ok = k.cmpi("eq", iz, k.const(0, "i32"))
        vj = v[0]
        d = _bcast(k, vj[0], j, t)  # the diagonal's real part (its imaginary part is ignored)
        good = k.band(ok, k.cmpf("ogt", d, zero))
        sq = k.math("sqrt", d)
        below, diag = k.cmpi("sgt", i, j), k.cmpi("eq", i, j)
        nv = (k.select(below, k.divf(vj[0], sq), k.select(diag, sq, zero)),
              k.select(below, k.divf(vj[1], sq), zero))
        bv = (k.select(good, nv[0], zero), k.select(good, nv[1], zero))
        # A(i, c) -= L(i, j) conj(L(c, j)) for c = j + q: lane c's L(c, j) is lane q's after rotating by j
        src = k.band(k.add(i, j), k.const(NB - 1, "i32"))
        rot = (_bcast(k, bv[0], src, t), _bcast(k, bv[1], src, t))
        L = [(_bcast(k, rot[0], C[qq], t), _bcast(k, rot[1], C[qq], t)) for qq in range(1, NB)]
        r = [(k.select(good, nv[0], vj[0]), k.select(good, nv[1], vj[1]))]
        for qq in range(1, NB):
            lr, li = L[qq - 1]
            # bv conj(l) = (br lr + bi li) + i (bi lr - br li)
            pre = k.fma(bv[0], lr, k.mul(bv[1], li))
            pim = k.sub(k.mul(bv[1], lr), k.mul(bv[0], li))
            r.append((k.sub(v[qq][0], pre), k.sub(v[qq][1], pim)))
        iz2 = k.select(k.band(ok, k.bxor(good, k.const(1, "i1"))), k.add(j, k.const(1, "i32")), iz)
        rr = r[1:] + r[:1]
        k.yield_(*[x for pair in rr for x in pair], iz2)
    res = k._last_for.results
    v, iz = [(res[2 * c], res[2 * c + 1]) for c in range(NB)], res[2 * NB]
    for qq in range(NB):
        c = k.band(k.add("jb", C[qq]), k.const(NB - 1, "i32"))  # position qq's column
        with k.if_(k.band(act, k.cmpi("sle", c, i))):
            _st(k, (v[qq][0], k.select(upper, k.neg(v[qq][1]), v[qq][1])), "a", gidx(i, c))
            k.yield_()
    with k.if_(k.band(k.cmpi("eq", i, k.const(0, "i32")), k.cmpi("ne", iz, k.const(0, "i32")))):
        with k.if_(k.cmpi("eq", k.load("info", 0), k.const(0, "i32"))):
            k.store(k.add("j0", iz), "info", 0)
            k.yield_()
        k.yield_()
    return k.text()


GROUPS = {"c": 32, "z": 16}  # getf2r's SIMD groups at most: its threadgroup buffers within 16 KiB


def _mux(k, vals, lane):
    """vals[lane] (32 values) by a tree of selects on the lane's bits"""
    for b in range(5):
        bit = k.cmpi("ne", k.band(lane, k.const(1 << b, "i32")), k.const(0, "i32"))
        vals = [k.select(bit, vals[i + 1], vals[i]) for i in range(0, len(vals), 2)]
    return vals[0]


def _transpose_sum(k, vals, lane, t):
    """vals[c] summed over the SIMD group's lanes, ending in lane c (32 values): recursive halving, each lane keeping
    the half its lane bit selects and receiving the partner's sums of it (31 shuffles in all; as gen_kernels.py's)"""
    assert len(vals) == 32
    for s in (16, 8, 4, 2, 1):
        hi = k.cmpi("ne", k.band(lane, k.const(s, "i32")), k.const(0, "i32"))
        nxt = []
        for c in range(s):
            lo_v, hi_v = vals[c], vals[c + s]
            send = k.select(hi, lo_v, hi_v)
            keep = k.select(hi, hi_v, lo_v)
            r = k.fresh("xs")
            k.emit("%%%s, %%%s_ok = gpu.shuffle xor %%%s, %%%s, %%%s : %s" % (r, r, send, k.const(s, "i32"), k.const(32, "i32"), t))
            k.types[r] = t
            nxt.append(k.add(keep, r))
        vals = nxt
    return vals[0]


def getf2r(q, t, single=False):
    """{q}getf2r, {q}getf2r1: getf2 with the panel's rows in registers, a thread per row (T >= m - j0, up to
    GROUPS[q] SIMD groups; getf2r1 one SIMD group with no threadgroup memory), as the real {p}getf2r: each row's 32
    complex values rotate so that column jj is at position 0; rows are not moved: each thread keeps its row and its
    logical position (cur) and stores the row there at the end. The pivot is the largest |re| + |im| over the rows not
    yet pivoted, the smallest position among equals (a subgroup max and min); with pivot = 0 the row at position jj.
    One SIMD group takes the pivot row by shuffles; more put each group's candidate row and (value, position) into
    threadgroup memory (two buffers by column parity), one barrier, then every thread reduces the groups'
    candidates. The pivot row's finished columns are zeroed, so the update needs no mask. The interchanges outside
    the panel are left to {q}laswp."""
    INT_MAX = 0x7FFFFFFF
    G = GROUPS[q]
    k = Kernel("%sgetf2r%s" % (q, "1" if single else ""),
               [("m", "i32"), ("jb", "i32"), ("lda", "i32"), ("j0", "i32"), ("a", buf(t)), ("piv", buf("i32")),
                ("info", buf("i32")), ("pivot", "i32")],
               workgroup=[] if single else [("sv", "memref<%dx%s, 3>" % (2 * G, t)), ("si", "memref<%dxi32, 3>" % (2 * G)),
                                            ("prow", "memref<%dx%s, 3>" % (2 * G * NB * 2, t))])
    k.ids()
    tid = k.from_index(k.tid)
    T = k.from_index(k.bdim)
    i0, i1 = k.const(0, "i32"), k.const(1, "i32")
    lane = k.remu(tid, 32)
    grp = k.divu(tid, 32)
    ngrp = k.divu(T, 32)
    rows = k.sub("m", "j0")
    act = k.cmpi("slt", tid, rows)
    row = k.add("j0", k.select(act, tid, i0))
    zero = k.const(0.0, t)
    piv_on = k.cmpi("ne", "pivot", i0)
    C = [k.const(c, "i32") for c in range(NB)]
    v0 = []
    for c in range(NB):
        with k.if_(k.band(act, k.cmpi("slt", C[c], "jb")), [t, t]) as f:
            k.yield_(*_ld(k, "a", _idx(k, row, k.add("j0", C[c]))))
            f.else_()
            k.yield_(zero, zero)
        v0 += list(f.results)

    with k.for_(0, "jb", 1, v0 + [i0, tid]) as (jj, vz):
        v = [(vz[2 * c], vz[2 * c + 1]) for c in range(NB)]
        iz, cur = vz[2 * NB], vz[2 * NB + 1]
        lim = k.sub(C[NB - 1], jj)  # positions above lim hold columns left of jj
        cand = k.band(act, k.cmpi("sge", cur, jj))
        a0 = _abs1(k, v[0])
        # NaN below every number, rows not candidates below that; no pivoting: only the row at position jj
        av = k.select(cand, k.select(k.cmpf("oeq", a0, a0), a0, k.const(-0.5, t)), k.const(-1.0, t))
        av = k.select(piv_on, av, k.select(k.band(cand, k.cmpi("eq", cur, jj)), k.const(1.0, t), k.const(-1.0, t)))
        mx = k.op("gpu.subgroup_reduce maxnumf %%%s : (%s) -> %s" % (av, t, t), t)
        key = k.add(k.mul(cur, k.const(1024, "i32")), tid)
        ci = k.op("gpu.subgroup_reduce minsi %%%s : (i32) -> i32" % k.select(
            k.band(cand, k.cmpf("oeq", av, mx)), key, k.const(INT_MAX, "i32")), "i32")
        src = k.band(ci, k.const(31, "i32"))
        if single:
            P = [(_bcast(k, v[c][0], src, t), _bcast(k, v[c][1], src, t)) for c in range(NB)]
            gx = ci
        else:
            base = k.mul(k.band(jj, i1), k.const(G, "i32"))
            with k.if_(k.cmpi("eq", lane, i0)):
                k.store(mx, "sv", k.add(base, grp))
                k.store(ci, "si", k.add(base, grp))
                k.yield_()
            slot = k.mul(k.add(k.mul(k.add(base, grp), k.const(NB, "i32")), lane), k.const(2, "i32"))
            _st(k, (_mux(k, [_bcast(k, v[c][0], src, t) for c in range(NB)], lane),
                    _mux(k, [_bcast(k, v[c][1], src, t) for c in range(NB)], lane)), "prow", slot)
            k.barrier()
            live = k.cmpi("ult", lane, ngrp)
            gv = k.select(live, k.load("sv", k.add(base, k.select(live, lane, i0))), k.const(-2.0, t))
            gi = k.select(live, k.load("si", k.add(base, k.select(live, lane, i0))), k.const(INT_MAX, "i32"))
            gm = k.op("gpu.subgroup_reduce maxnumf %%%s : (%s) -> %s" % (gv, t, t), t)
            gx = k.op("gpu.subgroup_reduce minsi %%%s : (i32) -> i32" % k.select(
                k.cmpf("oeq", gv, gm), gi, k.const(INT_MAX, "i32")), "i32")
            wg = k.divu(k.band(gx, k.const(1023, "i32")), k.const(32, "i32"))
            pl = _ld(k, "prow", k.mul(k.add(k.mul(k.add(base, wg), k.const(NB, "i32")), lane), k.const(2, "i32")))
            P = [(_bcast(k, pl[0], C[c], t), _bcast(k, pl[1], C[c], t)) for c in range(NB)]
        # the pivot row's finished columns (positions past lim) as zeros
        P = [P[0]] + [(k.select(k.cmpi("sle", C[c], lim), P[c][0], zero),
                       k.select(k.cmpi("sle", C[c], lim), P[c][1], zero)) for c in range(1, NB)]
        pos = k.shru(gx, k.const(10, "i32"))
        is_p = k.cmpi("eq", tid, k.band(gx, k.const(1023, "i32")))
        pv = P[0]
        nonzero = k.bor(k.cmpf("une", pv[0], zero), k.cmpf("une", pv[1], zero))
        with k.if_(k.cmpi("eq", tid, i0)):
            k.store(k.add(k.add("j0", pos), i1), "piv", k.add("j0", jj))
            k.yield_()
        iz = k.select(k.band(k.cmpi("eq", iz, i0), k.bxor(nonzero, k.const(1, "i1"))), k.add(jj, i1), iz)
        below = k.band(k.band(cand, k.bxor(is_p, k.const(1, "i1"))), nonzero)
        with k.if_(below, [t] * (2 * NB)) as f:
            ar, ai = k.math("absf", pv[0]), k.math("absf", pv[1])
            sc = k.select(k.cmpf("ogt", ar, ai), ar, ai)
            pr_, pi_ = k.divf(pv[0], sc), k.divf(pv[1], sc)
            d = k.mul(sc, k.fma(pr_, pr_, k.mul(pi_, pi_)))
            inv = (k.divf(pr_, d), k.neg(k.divf(pi_, d)))
            l = _mul(k, v[0], inv)
            out = list(l)
            for c in range(1, NB):
                u = _mul(k, l, P[c])
                out += [k.sub(v[c][0], u[0]), k.sub(v[c][1], u[1])]
            k.yield_(*out)
            f.else_()
            k.yield_(*[x for pair in v for x in pair])
        r = f.results
        cur = k.select(is_p, jj, k.select(k.cmpi("eq", cur, jj), pos, cur))
        k.yield_(*(r[2:] + r[:2]), iz, cur)
    res = k._last_for.results
    v, iz, cur = [(res[2 * c], res[2 * c + 1]) for c in range(NB)], res[2 * NB], res[2 * NB + 1]
    with k.if_(k.band(k.cmpi("eq", tid, i0), k.cmpi("ne", iz, i0))):
        with k.if_(k.cmpi("eq", k.load("info", 0), i0)):
            k.store(k.add("j0", iz), "info", 0)
            k.yield_()
        k.yield_()
    for qq in range(NB):
        c = k.band(k.add("jb", C[qq]), k.const(NB - 1, "i32"))  # position qq's column
        with k.if_(k.band(act, k.cmpi("slt", c, "jb"))):
            _st(k, v[qq], "a", _idx(k, k.add("j0", cur), k.add("j0", c)))
            k.yield_()
    return k.text()


def geqr2(q, t):
    """{q}geqr2(m, jb, lda, j0, a, tau): Householder QR of the panel A(j0:m, j0:j0+jb) as LAPACK's zgeqr2 / zlarfg,
    one workgroup, row r belonging to thread (r - j0) % T: per column the reflector H = I - tau v v^H with
    beta = -sign(Re alpha) |(alpha, x)|, tau = ((beta - Re alpha) / beta, -Im alpha / beta), v = (1, x / (alpha -
    beta)) (tau = 0 when x = 0 and alpha is real), then H^H applied to the panel's later columns: every column's
    v^H A(:, c) summed in one pass (subgroup sums, then the SIMD groups' through threadgroup memory)."""
    k = Kernel("%sgeqr2" % q, [("m", "i32"), ("jb", "i32"), ("lda", "i32"), ("j0", "i32"), ("a", buf(t)),
                               ("tau", buf(t))],
               workgroup=[("sw", "memref<%dx%s, 3>" % (TMAX // 32 * NB * 2, t)), ("sn", "memref<%dx%s, 3>" % (TMAX // 32, t))])
    k.ids()
    tid = k.from_index(k.tid)
    T = k.from_index(k.bdim)
    i0, i1, two = k.const(0, "i32"), k.const(1, "i32"), k.const(2, "i32")
    zero, one = k.const(0.0, t), k.const(1.0, t)
    lane, grp = k.remu(tid, 32), k.divu(tid, 32)
    ngrp = k.divu(k.add(T, k.const(31, "i32")), k.const(32, "i32"))
    first = k.add("j0", tid)
    with k.for_(0, "jb", 1) as jj:
        j = k.add("j0", jj)
        # this thread's first row below j
        lo = k.add(first, k.mul(k.divu(k.add(k.sub(k.add(j, i1), first), k.sub(T, i1)), T), T))
        lo = k.select(k.cmpi("sgt", first, j), first, lo)
        # 1. |x|^2 over the rows below j
        with k.for_(lo, "m", T, [zero]) as (r, (acc,)):
            x = _ld(k, "a", _idx(k, r, j))
            k.yield_(k.fma(x[0], x[0], k.fma(x[1], x[1], acc)))
        part = k._last_for.results[0]
        gs = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (part, t, t), t)
        with k.if_(k.cmpi("eq", lane, i0)):
            k.store(gs, "sn", grp)
            k.yield_()
        k.barrier()
        with k.for_(0, ngrp, 1, [zero]) as (g, (acc,)):
            k.yield_(k.add(acc, k.load("sn", g)))
        xn2 = k._last_for.results[0]
        al = _ld(k, "a", _idx(k, j, j))
        k.barrier()  # every thread has read sn and alpha
        trivial = k.band(k.cmpf("oeq", xn2, zero), k.cmpf("oeq", al[1], zero))
        nrm = k.math("sqrt", k.fma(al[0], al[0], k.fma(al[1], al[1], xn2)))
        beta = k.select(k.cmpf("olt", al[0], zero), nrm, k.neg(nrm))
        tau = (k.select(trivial, zero, k.divf(k.sub(beta, al[0]), beta)),
               k.select(trivial, zero, k.neg(k.divf(al[1], beta))))
        # 1 / (alpha - beta), scaled by max(|re|, |im|)
        dr, di = k.sub(al[0], beta), al[1]
        adr, adi = k.math("absf", dr), k.math("absf", di)
        sc = k.select(k.cmpf("ogt", adr, adi), adr, adi)
        sc = k.select(trivial, one, sc)
        pr_, pi_ = k.divf(dr, sc), k.divf(di, sc)
        dd = k.mul(sc, k.fma(pr_, pr_, k.mul(pi_, pi_)))
        inv = (k.divf(pr_, dd), k.neg(k.divf(pi_, dd)))
        with k.if_(k.cmpi("eq", tid, i0)):
            _st(k, tau, "tau", k.mul(j, two))
            k.yield_()
        with k.if_(k.bxor(trivial, k.const(1, "i1"))):
            # v = x / (alpha - beta); this thread's part of v^H A(:, c) for the later columns (v_j = 1)
            owner_j = k.cmpi("eq", k.remu(k.sub(j, "j0"), T), tid)
            with k.for_(lo, "m", T) as r:
                ix = _idx(k, r, j)
                _st(k, _mul(k, _ld(k, "a", ix), inv), "a", ix)
            k.yield_()
        k.barrier()
        with k.if_(k.bxor(trivial, k.const(1, "i1"))):
            owner_j = k.cmpi("eq", k.remu(k.sub(j, "j0"), T), tid)
            with k.for_(k.add(jj, i1), "jb", 1) as c:
                col = k.add("j0", c)
                w0 = k.select(owner_j, _ld(k, "a", _idx(k, j, col))[0], zero)
                w1 = k.select(owner_j, _ld(k, "a", _idx(k, j, col))[1], zero)
                with k.for_(lo, "m", T, [w0, w1]) as (r, (wr_, wi_)):
                    v = _ld(k, "a", _idx(k, r, j))
                    x = _ld(k, "a", _idx(k, r, col))
                    # conj(v) x
                    k.yield_(k.fma(v[0], x[0], k.fma(v[1], x[1], wr_)), k.fma(v[0], x[1], k.sub(wi_, k.mul(v[1], x[0]))))
                pw = k._last_for.results
                sr = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (pw[0], t, t), t)
                si = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (pw[1], t, t), t)
                with k.if_(k.cmpi("eq", lane, i0)):
                    _st(k, (sr, si), "sw", k.mul(k.add(k.mul(grp, k.const(NB, "i32")), c), two))
                    k.yield_()
            k.yield_()
        k.barrier()
        with k.if_(k.bxor(trivial, k.const(1, "i1"))):
            owner_j = k.cmpi("eq", k.remu(k.sub(j, "j0"), T), tid)
            ctau = (tau[0], k.neg(tau[1]))
            with k.for_(k.add(jj, i1), "jb", 1) as c:
                col = k.add("j0", c)
                with k.for_(0, ngrp, 1, [zero, zero]) as (g, (wr_, wi_)):
                    w = _ld(k, "sw", k.mul(k.add(k.mul(g, k.const(NB, "i32")), c), two))
                    k.yield_(k.add(wr_, w[0]), k.add(wi_, w[1]))
                w = k._last_for.results
                tw = _mul(k, ctau, (w[0], w[1]))  # conj(tau) w; A(:, c) -= v conj(tau) w
                with k.if_(owner_j):
                    ix = _idx(k, j, col)
                    x = _ld(k, "a", ix)
                    _st(k, (k.sub(x[0], tw[0]), k.sub(x[1], tw[1])), "a", ix)
                    k.yield_()
                with k.for_(lo, "m", T) as r:
                    v = _ld(k, "a", _idx(k, r, j))
                    u = _mul(k, v, tw)
                    ix = _idx(k, r, col)
                    x = _ld(k, "a", ix)
                    _st(k, (k.sub(x[0], u[0]), k.sub(x[1], u[1])), "a", ix)
            with k.if_(owner_j):
                _st(k, (beta, zero), "a", _idx(k, j, j))
                k.yield_()
            k.yield_()
        k.barrier()
    return k.text()


def geqr2r(q, t):
    """{q}geqr2r(m, jb, lda, j0, a, tau): {q}geqr2 with the panel's rows in registers, a thread per row (up to GROUPS[q]
    SIMD groups), each row's 32 complex values rotating so that column jj is at position 0. Per column two barriers:
    |x|^2 (subgroup sums, the groups' through threadgroup memory) with alpha from row j's thread, then the 31 sums
    v^H A(:, c) (each group's by a transposing sum ending in lane c, the groups' summed by lane c, then shuffled to
    every lane) for the update A(:, c) -= v conj(tau) w_c. Simulated, cgeqrf 192: the panels 2788.7 us with geqr2,
    1068.9 with a subgroup reduction per sum, 967.6 with the transposing sums."""
    G = GROUPS[q]
    k = Kernel("%sgeqr2r" % q, [("m", "i32"), ("jb", "i32"), ("lda", "i32"), ("j0", "i32"), ("a", buf(t)),
                                ("tau", buf(t))],
               workgroup=[("sn", "memref<%dx%s, 3>" % (G, t)), ("sa", "memref<2x%s, 3>" % t),
                          ("sw", "memref<%dx%s, 3>" % (G * NB * 2, t))])
    k.ids()
    tid = k.from_index(k.tid)
    T = k.from_index(k.bdim)
    i0, i1, two = k.const(0, "i32"), k.const(1, "i32"), k.const(2, "i32")
    zero, one = k.const(0.0, t), k.const(1.0, t)
    lane, grp = k.remu(tid, 32), k.divu(tid, 32)
    ngrp = k.divu(T, k.const(32, "i32"))
    rows = k.sub("m", "j0")
    act = k.cmpi("slt", tid, rows)
    row = k.add("j0", k.select(act, tid, i0))
    C = [k.const(c, "i32") for c in range(NB)]
    v0 = []
    for c in range(NB):
        with k.if_(k.band(act, k.cmpi("slt", C[c], "jb")), [t, t]) as f:
            k.yield_(*_ld(k, "a", _idx(k, row, k.add("j0", C[c]))))
            f.else_()
            k.yield_(zero, zero)
        v0 += list(f.results)
    with k.for_(0, "jb", 1, v0) as (jj, vz):
        v = [(vz[2 * c], vz[2 * c + 1]) for c in range(NB)]
        x = v[0]
        part = k.band(act, k.cmpi("sge", tid, jj))
        below = k.band(act, k.cmpi("sgt", tid, jj))
        isj = k.cmpi("eq", tid, jj)
        n2 = k.select(below, k.fma(x[0], x[0], k.mul(x[1], x[1])), zero)
        gs = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (n2, t, t), t)
        with k.if_(k.cmpi("eq", lane, i0)):
            k.store(gs, "sn", grp)
            k.yield_()
        with k.if_(isj):
            _st(k, x, "sa", i0)
            k.yield_()
        k.barrier()
        live = k.cmpi("ult", lane, ngrp)
        gv = k.select(live, k.load("sn", k.select(live, lane, i0)), zero)
        xn2 = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (gv, t, t), t)
        al = _ld(k, "sa", i0)
        trivial = k.band(k.cmpf("oeq", xn2, zero), k.cmpf("oeq", al[1], zero))
        nrm = k.math("sqrt", k.fma(al[0], al[0], k.fma(al[1], al[1], xn2)))
        beta = k.select(k.cmpf("olt", al[0], zero), nrm, k.neg(nrm))
        tau = (k.select(trivial, zero, k.divf(k.sub(beta, al[0]), beta)),
               k.select(trivial, zero, k.neg(k.divf(al[1], beta))))
        dr, di = k.sub(al[0], beta), al[1]
        adr, adi = k.math("absf", dr), k.math("absf", di)
        sc = k.select(trivial, one, k.select(k.cmpf("ogt", adr, adi), adr, adi))
        pr_, pi_ = k.divf(dr, sc), k.divf(di, sc)
        dd = k.mul(sc, k.fma(pr_, pr_, k.mul(pi_, pi_)))
        inv = (k.divf(pr_, dd), k.neg(k.divf(pi_, dd)))
        with k.if_(k.cmpi("eq", tid, i0)):
            _st(k, tau, "tau", k.mul(k.add("j0", jj), two))
            k.yield_()
        # this row's v: x / (alpha - beta) below j, 1 at j, 0 above (x itself when the reflector is trivial)
        sx = _mul(k, x, inv)
        vr = (k.select(below, k.select(trivial, x[0], sx[0]), k.select(isj, one, zero)),
              k.select(below, k.select(trivial, x[1], sx[1]), zero))
        # w_c = sum conj(v) A(:, c): the group's sums gathered into lane c, into threadgroup memory
        pre, pim = [zero], [zero]
        for c in range(1, NB):
            y = v[c]
            pre.append(k.fma(vr[0], y[0], k.mul(vr[1], y[1])))
            pim.append(k.sub(k.mul(vr[0], y[1]), k.mul(vr[1], y[0])))
        slot = k.mul(k.add(k.mul(grp, k.const(NB, "i32")), lane), two)
        _st(k, (_transpose_sum(k, pre, lane, t), _transpose_sum(k, pim, lane, t)), "sw", slot)
        k.barrier()
        with k.for_(0, ngrp, 1, [zero, zero]) as (g, (wr_, wi_)):
            w = _ld(k, "sw", k.mul(k.add(k.mul(g, k.const(NB, "i32")), lane), two))
            k.yield_(k.add(wr_, w[0]), k.add(wi_, w[1]))
        wl = k._last_for.results
        ct = (tau[0], k.neg(tau[1]))
        lim = k.sub(C[NB - 1], jj)  # positions above lim hold the finished columns (left of jj)
        out = []
        for c in range(1, NB):
            u = _mul(k, ct, (_bcast(k, wl[0], C[c], t), _bcast(k, wl[1], C[c], t)))
            d = _mul(k, vr, u)
            upd = k.band(part, k.cmpi("sle", C[c], lim))
            out.append((k.select(upd, k.sub(v[c][0], d[0]), v[c][0]), k.select(upd, k.sub(v[c][1], d[1]), v[c][1])))
        first = (k.select(below, vr[0], k.select(isj, k.select(trivial, x[0], beta), x[0])),
                 k.select(below, vr[1], k.select(isj, k.select(trivial, x[1], zero), x[1])))
        rr = out + [first]
        k.yield_(*[e for pair in rr for e in pair])
    res = k._last_for.results
    v = [(res[2 * c], res[2 * c + 1]) for c in range(NB)]
    for qq in range(NB):
        c = k.band(k.add("jb", C[qq]), k.const(NB - 1, "i32"))  # position qq's column
        with k.if_(k.band(act, k.cmpi("slt", c, "jb"))):
            _st(k, v[qq], "a", _idx(k, row, k.add("j0", c)))
            k.yield_()
    return k.text()


def kernels():
    out = []
    for q, t in CTYPES.items():
        out += [getf2(q, t), getf2r(q, t), getf2r(q, t, single=True), laswp(q, t), potf2(q, t), geqr2(q, t), geqr2r(q, t)]
    return out
