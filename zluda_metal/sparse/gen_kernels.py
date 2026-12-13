#!/usr/bin/env python3
"""Generates the MLIR (GPU dialect) of ZLUDA's cuSPARSE for Apple GPUs (src/sparse.rs launches the kernels;
mlir/build.sh compiles them).

Value types s / d / c / z (complex: interleaved re, im in a buffer of the real type), index types i32 / i64 (the
user's index arrays; values beyond 2^31 are not supported). Every product runs on CSR with op(A) = A: CSC is the
CSR of A^T, and a transposed CSR or a COO matrix is first converted by a counting sort (src/sparse.rs: count with
32-bit atomics, scan, fill, sort each row by column), so no floating point atomics are needed and the results are
deterministic. Internal index arrays are i32 and 0-based.

Kernels (V a value type, I an index type):
* csrmv_V_I: y = alpha op(A) x + beta y, one SIMD group per row (lanes over the row's entries, then a reduction);
* csrmm_V_I: C = alpha A op(B) + beta C, a thread per element of C (dense matrices by row and column strides);
* scale_V: Y = beta Y on a strided matrix (beta = 0 writes zeros);
* expand_I: the row of each entry of a CSR matrix (csr2coo); rowptr_I: row offsets of a row-sorted COO matrix by
  binary search (coo2csr);
* count_I, scan, fill_V_I, sortseg_V: the counting sort (keys -> counts -> offsets -> placed entries -> rows sorted);
* sgather_V_I, sscatter_V_I, saxpy_V_I, spvv_V_I: sparse vector operations;
* csr2dense_V_I, dense_count_V, dense2csr_V_I: conversions between CSR and dense matrices.
"""
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
from mlirgen import Kernel, buf, module  # noqa: E402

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


def axpby_store(k, e, val, alpha, beta, mem, i):
    """mem[i] = alpha val + (beta == 0 ? 0 : beta mem[i])"""
    av = e.mul(alpha, val)
    old = e.load(mem, i)
    bz = e.is_zero(beta)
    bo = e.mul(beta, old)
    r = e.add(av, e.select(bz, e.zero(), bo))
    e.store(r, mem, i)


def csrmv(v, it):
    k = Kernel("csrmv_%s_%s" % (v, it), [("m", "i32"), ("rowptr", buf(it)), ("colind", buf(it)), ("vals", vbuf(v)),
                                         ("base", "i32"), ("conj", "i32")] + V(None, v).args("alpha") +
               [("x", vbuf(v))] + V(None, v).args("beta") + [("y", vbuf(v))])
    e = V(k, v)
    k.ids()
    lane = k.from_index(k.lane())
    # SIMD groups of the grid: global thread / 32
    gi, gn = k.ids()
    sg = k.divu(gi, 32)
    nsg = k.divu(gn, 32)
    alpha, beta = e.arg("alpha"), e.arg("beta")
    with k.for_(sg, "m", nsg) as row:
        lo = k.sub(idx(k, "rowptr", row, it), "base")
        hi = k.sub(idx(k, "rowptr", k.add(row, 1), it), "base")
        with k.for_(k.add(lo, lane), hi, 32, e.flat(e.zero())) as (j, acc):
            col = k.sub(idx(k, "colind", j, it), "base")
            a = e.conj_if(e.load("vals", j), "conj")
            xv = e.load("x", col)
            s = e.add(e.from_flat(acc), e.mul(a, xv))
            k.yield_(*e.flat(s))
        total = e.reduce(e.from_flat(k._last_for.results))
        with k.if_(k.cmpi("eq", lane, 0)):
            axpby_store(k, e, total, alpha, beta, "y", row)
            k.yield_()
    return k.text()


def csrmm(v, it):
    """C (m x n) = alpha A op(B) + beta C; B(r, c) = B[r * brs + c * bcs], C(i, j) = C[i * crs + j * ccs]"""
    k = Kernel("csrmm_%s_%s" % (v, it), [("m", "i32"), ("n", "i32"), ("rowptr", buf(it)), ("colind", buf(it)),
                                         ("vals", vbuf(v)), ("base", "i32"), ("conj", "i32"), ("conjb", "i32")] +
               V(None, v).args("alpha") + [("b", vbuf(v)), ("brs", "i32"), ("bcs", "i32")] +
               V(None, v).args("beta") + [("c", vbuf(v)), ("crs", "i32"), ("ccs", "i32")])
    e = V(k, v)
    total = k.mul("m", "n")
    with k.grid_loop(total) as w:
        i = k.remu(w, "m")
        j = k.divu(w, "m")
        lo = k.sub(idx(k, "rowptr", i, it), "base")
        hi = k.sub(idx(k, "rowptr", k.add(i, 1), it), "base")
        jb = k.mul(j, "bcs")
        with k.for_(lo, hi, 1, e.flat(e.zero())) as (p, acc):
            col = k.sub(idx(k, "colind", p, it), "base")
            a = e.conj_if(e.load("vals", p), "conj")
            bv = e.conj_if(e.load("b", k.add(k.mul(col, "brs"), jb)), "conjb")
            k.yield_(*e.flat(e.add(e.from_flat(acc), e.mul(a, bv))))
        s = e.from_flat(k._last_for.results)
        axpby_store(k, e, s, e.arg("alpha"), e.arg("beta"), "c", k.add(k.mul(i, "crs"), k.mul(j, "ccs")))
    return k.text()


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


def expand(it):
    """rows[p] = row of entry p + obase (i32)"""
    k = Kernel("expand_" + it, [("m", "i32"), ("rowptr", buf(it)), ("base", "i32"), ("obase", "i32"),
                                ("rows", buf("i32"))])
    with k.grid_loop("m") as r:
        lo = k.sub(idx(k, "rowptr", r, it), "base")
        hi = k.sub(idx(k, "rowptr", k.add(r, 1), it), "base")
        ro = k.add(r, "obase")
        with k.for_(lo, hi, 1) as p:
            k.store(ro, "rows", p)
    return k.text()


def rowptr(it):
    """ptr[i] = (first entry whose row >= i) + base for i <= m, rows sorted (cusparseXcoo2csr)"""
    k = Kernel("rowptr_" + it, [("m", "i32"), ("nnz", "i32"), ("rows", buf(it)), ("base", "i32"),
                                ("ptr", buf("i32"))])
    m1 = k.add("m", 1)
    with k.grid_loop(m1) as i:
        key = k.add(i, "base")
        # lower bound in [lo, hi)
        with k.for_(0, 32, 1, [k.const(0, "i32"), "nnz"]) as (_, (lo, hi)):
            done = k.cmpi("sge", lo, hi)
            mid = k.add(lo, k.shru(k.sub(hi, lo), 1))
            midc = k.select(done, k.const(0, "i32"), mid)
            mv = idx(k, "rows", midc, it)
            less = k.cmpi("slt", mv, key)
            nlo = k.select(less, k.add(mid, 1), lo)
            nhi = k.select(less, hi, mid)
            k.yield_(k.select(done, lo, nlo), k.select(done, hi, nhi))
        k.store(k.add(k._last_for.results[0], "base"), "ptr", i)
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


def fill(v, it):
    """entry p goes to position cursor[major[p] - base]++ : minor_out = minor[p] - base, vals_out = vals[p] (if copy)"""
    k = Kernel("fill_%s_%s" % (v, it), [("nnz", "i32"), ("major", buf(it)), ("minor", buf(it)), ("base", "i32"),
                                        ("vals", vbuf(v)), ("copy", "i32"), ("cursor", buf("i32")),
                                        ("minor_out", buf("i32")), ("vals_out", vbuf(v))])
    e = V(k, v)
    cp = k.cmpi("ne", "copy", 0)
    with k.grid_loop("nnz") as p:
        key = k.sub(idx(k, "major", p, it), "base")
        pos = k.atomic("addi", k.const(1, "i32"), "cursor", key)
        k.store(k.sub(idx(k, "minor", p, it), "base"), "minor_out", pos)
        with k.if_(cp):
            e.store(e.load("vals", p), "vals_out", pos)
            k.yield_()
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


def main():
    funcs = [scan(), set_i32(), widen()]
    for it in ITYPES:
        funcs += [expand(it), rowptr(it), count(it), toi32(it)]
    for v in VTYPES:
        funcs += [scale(v), sortseg(v), dense_count(v)]
        for it in ITYPES:
            funcs += [csrmv(v, it), csrmm(v, it), fill(v, it), tfill(v, it), sgather(v, it), sscatter(v, it), saxpy(v, it),
                      spvv(v, it), csr2dense(v, it), dense2csr(v, it)]
    print(module("zluda_sparse", funcs))


main()
