#!/usr/bin/env python3
"""cuSPARSE's sparse-vector operations and format conversions, MLIR on mlir/mlirgen.py (ported from the dreamy-clarke
line's sparse/gen_kernels.py); sparse/gen_kernels.py appends them to its module, src/sparse/extra.rs launches them.

Value types s / d / c / z (complex: interleaved re, im in a buffer of the real type), index types i32 / i64.
* scale_V: Y = beta Y on a strided matrix (beta = 0 writes zeros);
* count_I, scan, tfill_V_I, sortseg_V: the counting sort of Csr2cscEx2 (keys -> counts -> offsets -> placed
  entries -> each column's rows sorted): deterministic, integer atomics only;
* sgather_V_I, sscatter_V_I, saxpy_V_I, spvv_V_I: sparse vector operations;
* csr2dense_V_I, coo2dense_V_I, dense_count_V, dense2csr_V_I, toi32_I, widen, set_i32: conversions;
* band1_V, band2_V: tridiagonal and pentadiagonal solvers (gtsv2*, gtsvInterleavedBatch, gpsvInterleavedBatch).
"""
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
from mlirgen import Kernel, buf  # noqa: E402

VTYPES = {"s": ("f32", False), "d": ("f64", False), "c": ("f32", True), "z": ("f64", True)}
ITYPES = ("i32", "i64")


class V:
    """element helpers of a value type (complex values are (re, im) pairs)"""

    def __init__(self, k, v):
        self.k = k
        self.t, self.cx = VTYPES[v]

    def load(self, mem, i):
        k = self.k
        if not self.cx:
            return (k.load(mem, i), None)
        i2 = k.mul(i, 2)
        return (k.load(mem, i2), k.load(mem, k.add(i2, 1)))

    def store(self, v, mem, i):
        k = self.k
        if not self.cx:
            k.store(v[0], mem, i)
            return
        i2 = k.mul(i, 2)
        k.store(v[0], mem, i2)
        k.store(v[1], mem, k.add(i2, 1))

    def zero(self):
        z = self.k.const(0.0, self.t)
        return (z, z if self.cx else None)

    def add(self, a, b):
        k = self.k
        return (k.add(a[0], b[0]), k.add(a[1], b[1]) if self.cx else None)

    def mul(self, a, b):
        k = self.k
        if not self.cx:
            return (k.mul(a[0], b[0]), None)
        return (k.sub(k.mul(a[0], b[0]), k.mul(a[1], b[1])), k.add(k.mul(a[0], b[1]), k.mul(a[1], b[0])))

    def conj_if(self, a, flag):
        """conj(a) when the i32 flag is non-zero"""
        if not self.cx:
            return a
        k = self.k
        return (a[0], k.select(k.cmpi("ne", flag, 0), k.neg(a[1]), a[1]))

    def args(self, name):
        """a scalar argument: (re[, im])"""
        if self.cx:
            return [(name + "_re", self.t), (name + "_im", self.t)]
        return [(name, self.t)]

    def arg(self, name):
        return (name + "_re", name + "_im") if self.cx else (name, None)

    def flat(self, v):
        return [v[0], v[1]] if self.cx else [v[0]]

    def types(self):
        return [self.t, self.t] if self.cx else [self.t]

    def from_flat(self, r):
        return (r[0], r[1]) if self.cx else (r[0], None)

    def is_zero(self, v):
        """an i1: v == 0"""
        k = self.k
        z = k.cmpf("oeq", v[0], k.const(0.0, self.t))
        if self.cx:
            z = k.band(z, k.cmpf("oeq", v[1], k.const(0.0, self.t)))
        return z

    def select(self, c, a, b):
        k = self.k
        return (k.select(c, a[0], b[0]), k.select(c, a[1], b[1]) if self.cx else None)

    def reduce(self, v):
        """the SIMD group's sum"""
        k = self.k
        r = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (v[0], self.t, self.t), self.t)
        i = None
        if self.cx:
            i = k.op("gpu.subgroup_reduce add %%%s : (%s) -> %s" % (v[1], self.t, self.t), self.t)
        return (r, i)


def idx(k, mem, i, it):
    """an index array element as i32"""
    v = k.load(mem, i, it)
    return k.cast("trunci", v, "i32") if it == "i64" else v


def vbuf(v):
    return buf(VTYPES[v][0])


def scale(v):
    k = Kernel("scale_" + v, [("rows", "i32"), ("cols", "i32"), ("rs", "i32"), ("cs", "i32")] +
               V(None, v).args("beta") + [("y", vbuf(v))])
    e = V(k, v)
    with k.grid_loop(k.mul("rows", "cols")) as w:
        i = k.remu(w, "rows")
        j = k.divu(w, "rows")
        p = k.add(k.mul(i, "rs"), k.mul(j, "cs"))
        beta = e.arg("beta")
        r = e.select(e.is_zero(beta), e.zero(), e.mul(beta, e.load("y", p)))
        e.store(r, "y", p)
    return k.text()


def toi32(it):
    """out[p] = a[p] - base as i32"""
    k = Kernel("toi32_" + it, [("n", "i32"), ("a", buf(it)), ("base", "i32"), ("out", buf("i32"))])
    with k.grid_loop("n") as p:
        k.store(k.sub(idx(k, "a", p, it), "base"), "out", p)
    return k.text()


def set_i32():
    """out[p] = v"""
    k = Kernel("set_i32", [("n", "i32"), ("v", "i32"), ("out", buf("i32"))])
    with k.grid_loop("n") as p:
        k.store("v", "out", p)
    return k.text()


def widen():
    """out[p] = a[p] + base as i64"""
    k = Kernel("widen", [("n", "i32"), ("a", buf("i32")), ("base", "i32"), ("out", buf("i64"))])
    with k.grid_loop("n") as p:
        k.store(k.cast("extsi", k.add(k.load("a", p), "base"), "i64"), "out", p)
    return k.text()


def count(it):
    """counts[key[p] - base] += 1"""
    k = Kernel("count_" + it, [("nnz", "i32"), ("keys", buf(it)), ("base", "i32"), ("counts", buf("i32"))])
    with k.grid_loop("nnz") as p:
        key = k.sub(idx(k, "keys", p, it), "base")
        k.atomic("addi", k.const(1, "i32"), "counts", key)
    return k.text()


def simd_scan(k, v, lane):
    """the inclusive prefix sum of v (i32) over the SIMD-group's lanes, by shuffles up"""
    for off in (1, 2, 4, 8, 16):
        r = k.fresh("sh")
        k.emit("%%%s, %%%s_ok = gpu.shuffle up %%%s, %%%s, %%%s : i32" % (
            r, r, v, k.const(off, "i32"), k.const(32, "i32")))
        k.types[r] = "i32"
        v = k.select(k.cmpi("uge", lane, off), k.add(v, r), v)
    return v


def scan():
    """exclusive prefix sum of a[0..n) in place, a[n] = the total; one block of 1024 threads: each sums its chunk,
    the chunk sums are scanned by SIMD-group shuffles and then across the 32 SIMD-groups"""
    k = Kernel("scan", [("n", "i32"), ("a", buf("i32"))], workgroup=[("gs", "memref<32xi32, 3>")])
    k.ids()
    tid = k.from_index(k.tid)
    lane = k.remu(tid, 32)
    grp = k.divu(tid, 32)
    chunk = k.divu(k.add("n", 1023), 1024)
    lo = k.minu(k.mul(tid, chunk), "n")
    hi = k.minu(k.add(lo, chunk), "n")
    with k.for_(lo, hi, 1, [k.const(0, "i32")]) as (i, (s,)):
        k.yield_(k.add(s, k.load("a", i)))
    own = k._last_for.results[0]
    inc = simd_scan(k, own, lane)
    with k.if_(k.cmpi("eq", lane, 31)):
        k.store(inc, "gs", grp)
        k.yield_()
    k.barrier()
    with k.if_(k.cmpi("eq", grp, 0)):
        gv = k.load("gs", lane)
        gi = simd_scan(k, gv, lane)
        k.store(k.sub(gi, gv), "gs", lane)
        with k.if_(k.cmpi("eq", lane, 31)):
            k.store(gi, "a", "n")
            k.yield_()
        k.yield_()
    k.barrier()
    start = k.add(k.load("gs", grp), k.sub(inc, own))
    with k.for_(lo, hi, 1, [start]) as (i, (s,)):
        av = k.load("a", i)
        k.store(s, "a", i)
        k.yield_(k.add(s, av))
    return k.text()


def tfill(v, it):
    """the transpose of compressed rows r < nsrc: entry p goes to position cursor[ind[p] - base]++ with
    minor_out = r + obase and vals_out = vals[p] (if copy); one thread an entry, its row the last one whose offset is
    <= p, by `steps` >= log2(nsrc) halvings of [0, nsrc)"""
    k = Kernel("tfill_%s_%s" % (v, it), [("nnz", "i32"), ("nsrc", "i32"), ("steps", "i32"), ("ptr", buf(it)),
                                         ("ind", buf(it)), ("base", "i32"), ("obase", "i32"), ("vals", vbuf(v)),
                                         ("copy", "i32"), ("cursor", buf("i32")), ("minor_out", buf("i32")),
                                         ("vals_out", vbuf(v))])
    e = V(k, v)
    cp = k.cmpi("ne", "copy", 0)
    with k.grid_loop("nnz") as p:
        key = k.sub(idx(k, "ind", p, it), "base")
        pb = k.add(p, "base")
        with k.for_(0, "steps", 1, [k.const(0, "i32"), "nsrc"]) as (_, (lo, hi)):
            mid = k.add(lo, k.shru(k.sub(hi, lo), 1))
            le = k.cmpi("sle", idx(k, "ptr", mid, it), pb)
            k.yield_(k.select(le, mid, lo), k.select(le, hi, mid))
        r = k._last_for.results[0]
        pos = k.atomic("addi", k.const(1, "i32"), "cursor", key)
        k.store(k.add(r, "obase"), "minor_out", pos)
        with k.if_(cp):
            e.store(e.load("vals", p), "vals_out", pos)
            k.yield_()
    return k.text()


def sortseg(v):
    """sort each segment [ptr[s], ptr[s+1]) by minor (insertion sort, each entry moving down only while it must),
    moving the values with it if copy"""
    k = Kernel("sortseg_" + v, [("nseg", "i32"), ("ptr", buf("i32")), ("minor", buf("i32")), ("vals", vbuf(v)),
                                ("copy", "i32")])
    e = V(k, v)
    cp = k.cmpi("ne", "copy", 0)
    with k.grid_loop("nseg") as s:
        lo = k.load("ptr", s)
        hi = k.load("ptr", k.add(s, 1))
        with k.for_(k.add(lo, 1), hi, 1) as i:
            key = k.load("minor", i)
            val = e.load("vals", i)
            # j = i - 1 down to lo while minor[j] > key: move entry j up; the key's slot is after the last j
            with k.while_([k.sub(i, 1)]) as w:
                (j,) = w.args
                inside = k.cmpi("sge", j, lo)
                kj = k.load("minor", k.select(inside, j, lo))
                w.do(k.band(inside, k.cmpi("sgt", kj, key)))
                (j,) = w.args
                j1 = k.add(j, 1)
                k.store(k.load("minor", j), "minor", j1)
                with k.if_(cp):
                    e.store(e.load("vals", j), "vals", j1)
                    k.yield_()
                k.yield_(k.sub(j, 1))
            slot = k.add(w.results[0], 1)
            k.store(key, "minor", slot)
            with k.if_(cp):
                e.store(val, "vals", slot)
                k.yield_()
    return k.text()


def sgather(v, it):
    """x[p] = y[idx[p] - base]"""
    k = Kernel("sgather_%s_%s" % (v, it), [("nnz", "i32"), ("ind", buf(it)), ("base", "i32"), ("y", vbuf(v)),
                                           ("x", vbuf(v))])
    e = V(k, v)
    with k.grid_loop("nnz") as p:
        e.store(e.load("y", k.sub(idx(k, "ind", p, it), "base")), "x", p)
    return k.text()


def sscatter(v, it):
    """y[idx[p] - base] = x[p]"""
    k = Kernel("sscatter_%s_%s" % (v, it), [("nnz", "i32"), ("ind", buf(it)), ("base", "i32"), ("x", vbuf(v)),
                                            ("y", vbuf(v))])
    e = V(k, v)
    with k.grid_loop("nnz") as p:
        e.store(e.load("x", p), "y", k.sub(idx(k, "ind", p, it), "base"))
    return k.text()


def saxpy(v, it):
    """y[idx[p] - base] += alpha x[p] (indices of a sparse vector are distinct)"""
    k = Kernel("saxpy_%s_%s" % (v, it), [("nnz", "i32"), ("ind", buf(it)), ("base", "i32")] +
               V(None, v).args("alpha") + [("x", vbuf(v)), ("y", vbuf(v))])
    e = V(k, v)
    with k.grid_loop("nnz") as p:
        q = k.sub(idx(k, "ind", p, it), "base")
        e.store(e.add(e.load("y", q), e.mul(e.arg("alpha"), e.load("x", p))), "y", q)
    return k.text()


def spvv(v, it):
    """partial sums of op(x) . y per block of 256 threads: out[block] (the host adds them in order)"""
    t = VTYPES[v][0]
    k = Kernel("spvv_%s_%s" % (v, it), [("nnz", "i32"), ("ind", buf(it)), ("base", "i32"), ("conj", "i32"),
                                        ("x", vbuf(v)), ("y", vbuf(v)), ("out", vbuf(v))],
               workgroup=[("sre", "memref<8x%s, 3>" % t), ("sim", "memref<8x%s, 3>" % t)])
    e = V(k, v)
    with k.grid_loop("nnz", e.flat(e.zero())) as (p, acc):
        xv = e.conj_if(e.load("x", p), "conj")
        yv = e.load("y", k.sub(idx(k, "ind", p, it), "base"))
        k.yield_(*e.flat(e.add(e.from_flat(acc), e.mul(xv, yv))))
    s = e.reduce(e.from_flat(k._last_for.results))
    lane = k.from_index(k.lane())
    sid = k.op("gpu.subgroup_id : index", "index")
    with k.if_(k.cmpi("eq", lane, 0)):
        k.store(s[0], "sre", sid)
        if e.cx:
            k.store(s[1], "sim", sid)
        k.yield_()
    k.barrier()
    tid = k.from_index(k.tid)
    with k.if_(k.cmpi("eq", tid, 0)):
        with k.for_(0, 8, 1, e.flat(e.zero())) as (q, acc):
            pv = (k.load("sre", q), k.load("sim", q) if e.cx else None)
            k.yield_(*e.flat(e.add(e.from_flat(acc), pv)))
        e.store(e.from_flat(k._last_for.results), "out", k.from_index(k.bid))
        k.yield_()
    return k.text()


def csr2dense(v, it):
    """D(i, col) = A(i, col) for the entries of row i (D zeroed before): D[i * rs + c * cs]"""
    k = Kernel("csr2dense_%s_%s" % (v, it), [("m", "i32"), ("rowptr", buf(it)), ("colind", buf(it)),
                                             ("vals", vbuf(v)), ("base", "i32"), ("d", vbuf(v)), ("rs", "i32"),
                                             ("cs", "i32")])
    e = V(k, v)
    with k.grid_loop("m") as i:
        lo = k.sub(idx(k, "rowptr", i, it), "base")
        hi = k.sub(idx(k, "rowptr", k.add(i, 1), it), "base")
        with k.for_(lo, hi, 1) as p:
            col = k.sub(idx(k, "colind", p, it), "base")
            e.store(e.load("vals", p), "d", k.add(k.mul(i, "rs"), k.mul(col, "cs")))
    return k.text()


def dense_count(v):
    """counts[i] = non-zeros of row i of D (m x n)"""
    k = Kernel("dense_count_" + v, [("m", "i32"), ("n", "i32"), ("d", vbuf(v)), ("rs", "i32"), ("cs", "i32"),
                                    ("counts", buf("i32"))])
    e = V(k, v)
    with k.grid_loop("m") as i:
        with k.for_(0, "n", 1, [k.const(0, "i32")]) as (j, (c,)):
            nz = e.is_zero(e.load("d", k.add(k.mul(i, "rs"), k.mul(j, "cs"))))
            k.yield_(k.select(nz, c, k.add(c, 1)))
        k.store(k._last_for.results[0], "counts", i)
    return k.text()


def dense2csr(v, it):
    """the entries of row i at rowptr[i] - base on (columns in order)"""
    k = Kernel("dense2csr_%s_%s" % (v, it), [("m", "i32"), ("n", "i32"), ("d", vbuf(v)), ("rs", "i32"),
                                             ("cs", "i32"), ("rowptr", buf(it)), ("base", "i32"),
                                             ("colind", buf(it)), ("vals", vbuf(v))])
    e = V(k, v)
    with k.grid_loop("m") as i:
        lo = k.sub(idx(k, "rowptr", i, it), "base")
        with k.for_(0, "n", 1, [lo]) as (j, (p,)):
            x = e.load("d", k.add(k.mul(i, "rs"), k.mul(j, "cs")))
            nz = e.is_zero(x)
            with k.if_(k.bxor(nz, k.const(1, "i1"))):
                jb = k.add(j, "base")
                k.store(jb if it == "i32" else k.cast("extsi", jb, "i64"), "colind", p)
                e.store(x, "vals", p)
                k.yield_()
            k.yield_(k.select(nz, p, k.add(p, 1)))
    return k.text()


def coo2dense(v, it):
    """D(row[p] - base, col[p] - base) = vals[p] (D zeroed before): D[r * rs + c * cs]"""
    k = Kernel("coo2dense_%s_%s" % (v, it), [("nnz", "i32"), ("rows", buf(it)), ("cols", buf(it)), ("vals", vbuf(v)),
                                             ("base", "i32"), ("d", vbuf(v)), ("rs", "i32"), ("cs", "i32")])
    e = V(k, v)
    with k.grid_loop("nnz") as p:
        r = k.sub(idx(k, "rows", p, it), "base")
        c = k.sub(idx(k, "cols", p, it), "base")
        e.store(e.load("vals", p), "d", k.add(k.mul(r, "rs"), k.mul(c, "cs")))
    return k.text()


def ccsrmm(v):
    """complex C = alpha op(A) op(B) + beta C (SpMM, and SpMV as n = 1) on a CSR view of op(A) (32-bit indices, values
    through perm when usep), one thread per element of C, adjacent threads along a row of C; conja / conjb conjugate
    A's values / B; beta = 0 does not read C"""
    k = Kernel(v + "csrmm", [("rows", "i32"), ("n", "i32")] + V(None, v).args("alpha") + V(None, v).args("beta") +
               [("rowptr", buf("i32")), ("colind", buf("i32")), ("vals", vbuf(v)), ("perm", buf("i32")),
                ("usep", "i32"), ("base", "i32"), ("conja", "i32"), ("conjb", "i32"), ("b", vbuf(v)), ("brs", "i32"),
                ("bcs", "i32"), ("c", vbuf(v)), ("crs", "i32"), ("ccs", "i32")])
    e = V(k, v)
    usep = k.cmpi("ne", "usep", 0)
    with k.grid_loop(k.mul("rows", "n")) as g:
        r = k.divu(g, "n")
        col = k.remu(g, "n")
        k0 = k.sub(k.load("rowptr", r), "base")
        k1 = k.sub(k.load("rowptr", k.add(r, 1)), "base")
        bc = k.mul(col, "bcs")
        with k.for_(k0, k1, 1, e.flat(e.zero())) as (q, acc):
            ci = k.sub(k.load("colind", q), "base")
            # perm is read at 0 when unused (a direct view passes its offsets array there)
            vq = k.select(usep, k.load("perm", k.select(usep, q, k.const(0, "i32"))), q)
            av = e.conj_if(e.load("vals", vq), "conja")
            bv = e.conj_if(e.load("b", k.add(k.mul(ci, "brs"), bc)), "conjb")
            k.yield_(*e.flat(e.add(e.from_flat(acc), e.mul(av, bv))))
        ax = e.mul(e.arg("alpha"), e.from_flat(k._last_for.results))
        cp = k.add(k.mul(r, "crs"), k.mul(col, "ccs"))
        beta = e.arg("beta")
        with k.if_(e.is_zero(beta)) as f:
            e.store(ax, "c", cp)
            k.yield_()
            f.else_()
            e.store(e.add(ax, e.mul(beta, e.load("c", cp))), "c", cp)
            k.yield_()
    return k.text()

def band(v, kl):
    """{v}band{kl}: gtsv / gpsv, the banded systems of bandwidth kl below and above the diagonal (1: tridiagonal, the
    bands dl d du; 2: pentadiagonal, ds dl d du dw; band entry j of row r is A(r, r - kl + j)), a thread per system:
    Gaussian elimination with partial pivoting among the kl + 1 candidate rows (piv != 0; the absolute value |re| +
    |im|) or none (piv = 0, the Thomas algorithm for kl = 1), then back substitution. The rows not yet eliminated
    that reach column i live in registers: a window of kl + 1 rows by 2 kl + 1 columns (the upper bandwidth grows to
    2 kl with the interchanges) and their right-hand sides; each eliminated row of U and its right-hand side goes to
    the workspace w (2 kl + 2 fields of m x cnt values, (field m + row) cnt + system: adjacent systems adjacent).
    Thread g solves the system whose band entries of row r are at g cs + r ce and whose right-hand side / solution
    entry r is x[g xs + r xe]: gtsv2 (cs = 0 for every right-hand side), strided and interleaved batches."""
    t, cx = VTYPES[v]
    names = ("ds", "dl", "d", "du", "dw") if kl == 2 else ("dl", "d", "du")
    nb = 2 * kl + 1  # band entries per row, and the window's columns
    k = Kernel("%sband%d" % (v, kl), [("m", "i32"), ("cnt", "i32"), ("cs", "i32"), ("ce", "i32"), ("xs", "i32"),
                                       ("xe", "i32"), ("piv", "i32")] + [(n, buf(t)) for n in names] +
               [("x", buf(t)), ("w", buf(t))])
    E = V(k, v)
    zero = E.zero()

    def sub(a, b):
        return (k.sub(a[0], b[0]), k.sub(a[1], b[1]) if cx else None)

    def div(a, b):
        if not cx:
            return (k.divf(a[0], b[0]), None)
        den = k.add(k.mul(b[0], b[0]), k.mul(b[1], b[1]))
        re = k.add(k.mul(a[0], b[0]), k.mul(a[1], b[1]))
        im = k.sub(k.mul(a[1], b[0]), k.mul(a[0], b[1]))
        return (k.divf(re, den), k.divf(im, den))

    def abs1(a):
        r = k.math("absf", a[0])
        return k.add(r, k.math("absf", a[1])) if cx else r

    def sel(c, a, b):
        return (k.select(c, a[0], b[0]), k.select(c, a[1], b[1]) if cx else None)

    def flat(vals):
        out = []
        for x in vals:
            out += E.flat(x)
        return out

    def unflat(names_, n):
        step = 2 if cx else 1
        return [(names_[i * step], names_[i * step + 1] if cx else None) for i in range(n)]

    gi, _ = k.ids()
    m1 = k.sub("m", 1)
    with k.if_(k.cmpi("slt", gi, "cnt")):
        cb, xb = k.mul(gi, "cs"), k.mul(gi, "xs")

        def row_raw(r, c0, dr):
            """row r's entries at columns c0 .. c0 + nb - 1 (r - c0 = dr: column c0 + q is band entry q - dr + kl)
            and its right-hand side as loaded, with the flags that keep them (inside the band and the matrix): the
            loads are issued here and masked by `masked` an iteration later, so that the loop does not wait on them"""
            rc = k.mins(r, m1)
            inr = k.cmpi("slt", r, "m")
            ci = k.add(cb, k.mul(rc, "ce"))
            vals, oks = [], []
            for q in range(nb):
                bj = q - dr + kl
                if not 0 <= bj < nb:
                    continue
                oks.append(k.band(inr, k.cmpi("slt", k.add(c0, q), "m")))
                vals.append(E.load(names[bj], ci))
            rhs = E.load("x", k.add(xb, k.mul(rc, "xe")))
            return vals, oks, rhs, inr

        def masked(dr, vals, oks, rhs, inr):
            out, it = [], 0
            for q in range(nb):
                if not 0 <= q - dr + kl < nb:
                    out.append(zero)
                    continue
                out.append(sel(oks[it], vals[it], zero))
                it += 1
            return out, sel(inr, rhs, zero)

        def pend_flat(vals, oks, rhs, inr):
            return flat(vals) + oks + E.flat(rhs) + [inr]

        def pend_unflat(args, n):
            step = 2 if cx else 1
            vals = unflat(args[:n * step], n)
            oks = args[n * step:n * step + n]
            rhs = unflat(args[n * step + n:n * step + n + step], 1)[0]
            return vals, oks, rhs, args[n * step + n + step]

        win, rhs = [], []
        for j in range(kl):
            a_, b_ = masked(j, *row_raw(k.const(j, "i32"), k.const(0, "i32"), j))
            win.append(a_)
            rhs.append(b_)
        pend = row_raw(k.const(kl, "i32"), k.const(0, "i32"), kl)
        npend = len(pend[0])
        carried = flat([x for r_ in win for x in r_]) + flat(rhs) + pend_flat(*pend)
        with k.for_(0, "m", 1, carried=carried) as (i, args):
            per = nb * (2 if cx else 1)
            win = [unflat(args[j * per:(j + 1) * per], nb) for j in range(kl)]
            rest = args[kl * per:]
            rstep = 2 if cx else 1
            rhs = unflat(rest[:kl * rstep], kl)
            last, lrhs = masked(kl, *pend_unflat(rest[kl * rstep:], npend))
            win.append(last)
            rhs.append(lrhs)
            # the next row's loads first: they complete while this row is eliminated
            i1 = k.add(i, 1)
            nxt = row_raw(k.add(i1, kl), i1, kl)
            pv = k.cmpi("ne", "piv", 0)
            # the largest |A(r, i)| of the candidate rows to the top (compare and swap)
            for j in range(1, kl + 1):
                c = k.band(pv, k.cmpf("ogt", abs1(win[j][0]), abs1(win[0][0])))
                top, oth = win[0], win[j]
                win[0] = [sel(c, oth[q], top[q]) for q in range(nb)]
                win[j] = [sel(c, top[q], oth[q]) for q in range(nb)]
                rhs[0], rhs[j] = sel(c, rhs[j], rhs[0]), sel(c, rhs[0], rhs[j])
            for j in range(1, kl + 1):
                f = div(win[j][0], win[0][0])
                win[j] = [zero] + [sub(win[j][q], E.mul(f, win[0][q])) for q in range(1, nb)]
                rhs[j] = sub(rhs[j], E.mul(f, rhs[0]))
            for q in range(nb):
                E.store(win[0][q], "w", k.add(k.mul(k.add(k.mul(q, "m"), i), "cnt"), gi))
            E.store(rhs[0], "w", k.add(k.mul(k.add(k.mul(nb, "m"), i), "cnt"), gi))
            nwin = [win[j + 1][1:] + [zero] for j in range(kl)]
            k.yield_(*(flat([x for r_ in nwin for x in r_]) + flat(rhs[1:]) + pend_flat(*nxt)))

        # back substitution, the last nb - 1 unknowns carried, each row's U entries loaded an iteration ahead
        def urow(r):
            return [E.load("w", k.add(k.mul(k.add(k.mul(q, "m"), r), "cnt"), gi)) for q in range(nb + 1)]

        first = urow(m1)
        with k.for_(0, "m", 1, carried=flat([zero] * (nb - 1)) + flat(first)) as (jj, args):
            step = 2 if cx else 1
            xs_ = unflat(args[:(nb - 1) * step], nb - 1)
            u = unflat(args[(nb - 1) * step:], nb + 1)
            r = k.sub(m1, jj)
            nu = urow(k.maxs(k.sub(r, 1), 0))
            s_ = u[nb]
            for q in range(1, nb):
                s_ = sub(s_, E.mul(u[q], xs_[q - 1]))
            xr = div(s_, u[0])
            E.store(xr, "x", k.add(xb, k.mul(r, "xe")))
            k.yield_(*(flat([xr] + xs_[:-1]) + flat(nu)))
        k.yield_()
    return k.text()



def kernels():
    funcs = [scan(), set_i32(), widen(), ccsrmm("c"), ccsrmm("z")]
    for it in ITYPES:
        funcs += [count(it), toi32(it)]
    for v in VTYPES:
        funcs += [scale(v), sortseg(v), dense_count(v), band(v, 1), band(v, 2)]
        for it in ITYPES:
            funcs += [tfill(v, it), sgather(v, it), sscatter(v, it), saxpy(v, it), spvv(v, it), csr2dense(v, it),
                      coo2dense(v, it), dense2csr(v, it)]
    return funcs
