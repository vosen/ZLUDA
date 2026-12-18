#!/usr/bin/env python3
"""ZLUDA's cuSPARSE (src/sparse.rs: MLIR kernels on the AGX backend) against numpy references.

Random sparse matrices (with empty rows and columns, duplicate-free) in CSR, CSC and COO (unsorted COO too), 32-
and 64-bit indices, base 0 and 1, f32 and f64; SpMV with every op(A), alpha / beta (beta 0 with NaN in y), host
and device pointer modes; SpMM with every op(A) / op(B) and both dense orders; Xcoo2csr / Xcsr2coo. Relative
error max |got - want| / max |want| within f32 1e-5, f64 1e-13.

  test_sparse.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_int, c_void_p, c_int64 = ctypes.c_int, ctypes.c_void_p, ctypes.c_int64
I32, I64 = 2, 3
ROW, COL = 2, 1
R32F, R64F = 0, 1
rng = np.random.default_rng(99)


class Sp:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = self.cu.l
        self.h = c_void_p()
        self.ok(self.l.cusparseCreate(ctypes.byref(self.h)), "cusparseCreate")
        for f in ("cusparseCreateCsr", "cusparseCreateCsc", "cusparseCreateCoo", "cusparseCreateDnVec",
                  "cusparseCreateDnMat"):
            getattr(self.l, f).restype = c_int
        self.l.cusparseCreateCsr.argtypes = [c_void_p, c_int64, c_int64, c_int64, c_void_p, c_void_p, c_void_p,
                                             c_int, c_int, c_int, c_int]
        self.l.cusparseCreateCsc.argtypes = self.l.cusparseCreateCsr.argtypes
        self.l.cusparseCreateCoo.argtypes = [c_void_p, c_int64, c_int64, c_int64, c_void_p, c_void_p, c_void_p,
                                             c_int, c_int, c_int]
        self.l.cusparseCreateDnVec.argtypes = [c_void_p, c_int64, c_void_p, c_int]
        self.l.cusparseCreateDnMat.argtypes = [c_void_p, c_int64, c_int64, c_int64, c_void_p, c_int, c_int]

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def dev(self, a):
        return self.cu.alloc(np.ascontiguousarray(a).tobytes())

    def get(self, p, like):
        return np.frombuffer(self.cu.read(p, like.nbytes), dtype=like.dtype).reshape(like.shape).copy()


def rel(got, want):
    got, want = np.asarray(got, np.float64), np.asarray(want, np.float64)
    den = max(np.max(np.abs(want)) if want.size else 0, 1e-30)
    return float(np.max(np.abs(got - want)) / den) if want.size else 0.0


def tol(dt):
    return 1e-5 if dt == np.float32 else 1e-13


def random_sparse(m, n, density, dt):
    """(a negative density: that density plus two full rows and a full column, skewed rows for op(A) and its
    transpose: SpMV's split of long rows)"""
    a = np.zeros((m, n), np.float64)
    mask = rng.random((m, n)) < abs(density)
    if density < 0:
        mask[[5, 17], :] = True
        mask[:, 7] = True
    if m > 2:
        mask[1, :] = False  # an empty row
    if n > 2:
        mask[:, n // 2] = False  # an empty column
    a[mask] = rng.standard_normal(mask.sum())
    return a.astype(dt)


def make_mat(s, a, fmt, itype, base, shuffle=False):
    """the descriptor of dense a stored as fmt; returns (descr, keepalive)"""
    m, n = a.shape
    vt = R32F if a.dtype == np.float32 else R64F
    it = np.int32 if itype == I32 else np.int64
    d = c_void_p()
    if fmt == "csr":
        r, c = np.nonzero(a)
        ptr = np.concatenate([[0], np.cumsum(np.bincount(r, minlength=m))]).astype(it) + base
        vals = a[r, c]
        bufs = [s.dev(ptr), s.dev((c + base).astype(it)), s.dev(vals)]
        s.ok(s.l.cusparseCreateCsr(ctypes.byref(d), m, n, len(vals), *bufs, itype, itype, base, vt), "CreateCsr")
    elif fmt == "csc":
        c, r = np.nonzero(a.T)
        ptr = np.concatenate([[0], np.cumsum(np.bincount(c, minlength=n))]).astype(it) + base
        vals = a[r, c]
        bufs = [s.dev(ptr), s.dev((r + base).astype(it)), s.dev(vals)]
        s.ok(s.l.cusparseCreateCsc(ctypes.byref(d), m, n, len(vals), *bufs, itype, itype, base, vt), "CreateCsc")
    else:
        r, c = np.nonzero(a)
        if shuffle:
            p = rng.permutation(len(r))
            r, c = r[p], c[p]
        vals = a[r, c]
        bufs = [s.dev((r + base).astype(it)), s.dev((c + base).astype(it)), s.dev(vals)]
        s.ok(s.l.cusparseCreateCoo(ctypes.byref(d), m, n, len(vals), *bufs, itype, base, vt), "CreateCoo")
    return d, bufs


def scal(v, dt, s, device):
    x = np.array([v], dt)
    if device:
        return c_void_p(s.dev(x)), x
    b = (ctypes.c_float if dt == np.float32 else ctypes.c_double)(v)
    return ctypes.cast(ctypes.byref(b), c_void_p), b


CASES = []


def case(f):
    CASES.append(f)
    return f


SHAPES = ((1, 1, 1.0), (7, 5, 0.5), (64, 48, 0.1), (300, 200, 0.02), (1000, 1000, 0.003), (8, 20000, 0.4))
for dt in (np.float32, np.float64):
    vt = R32F if dt == np.float32 else R64F
    for (m, n, dens) in SHAPES + ((2000, 3000, -0.001),):
        for fmt in ("csr", "csc", "coo"):
            for op in (0, 1):
                for itype, base in ((I32, 0), (I64, 1)):
                    @case
                    def spmv(s, dt=dt, vt=vt, m=m, n=n, dens=dens, fmt=fmt, op=op, itype=itype, base=base,
                             name="spmv_%s_%s_%dx%d_op%d_i%d_b%d" % (np.dtype(dt).name, fmt, m, n, op, itype, base)):
                        a = random_sparse(m, n, dens, dt)
                        d, keep = make_mat(s, a, fmt, itype, base, shuffle=True)
                        oa = a.T if op else a
                        x = rng.standard_normal(oa.shape[1]).astype(dt)
                        e = 0.0
                        for alpha, beta, device in ((1.0, 0.0, False), (0.5, -1.25, True), (2.0, 1.0, False)):
                            y0 = rng.standard_normal(oa.shape[0]).astype(dt)
                            if beta == 0.0:
                                y0[:] = np.nan
                            px, py = s.dev(x), s.dev(y0)
                            vx, vy = c_void_p(), c_void_p()
                            s.ok(s.l.cusparseCreateDnVec(ctypes.byref(vx), len(x), px, vt), "CreateDnVec")
                            s.ok(s.l.cusparseCreateDnVec(ctypes.byref(vy), len(y0), py, vt), "CreateDnVec")
                            s.ok(s.l.cusparseSetPointerMode(s.h, 1 if device else 0), "SetPointerMode")
                            al, _k1 = scal(alpha, dt, s, device)
                            be, _k2 = scal(beta, dt, s, device)
                            size = ctypes.c_size_t()
                            s.ok(s.l.cusparseSpMV_bufferSize(s.h, op, al, d, vx, be, vy, vt, 0, ctypes.byref(size)),
                                 "SpMV_bufferSize")
                            s.ok(s.l.cusparseSpMV(s.h, op, al, d, vx, be, vy, vt, 0, None), "SpMV")
                            want = alpha * (oa.astype(np.float64) @ x.astype(np.float64))
                            if beta != 0.0:
                                want += beta * y0.astype(np.float64)
                            e = max(e, rel(s.get(py, y0), want))
                            s.l.cusparseDestroyDnVec(vx)
                            s.l.cusparseDestroyDnVec(vy)
                        s.ok(s.l.cusparseSetPointerMode(s.h, 0), "SetPointerMode")
                        s.l.cusparseDestroySpMat(d)
                        return e, tol(dt)

    for (m, n, dens) in SHAPES[1:4] + ((8, 20000, 0.4), (2000, 3000, -0.001)):
        for fmt in ("csr", "csc", "coo"):
            for opa in (0, 1):
                for opb in (0, 1):
                    for order in (COL, ROW):
                        @case
                        def spmm(s, dt=dt, vt=vt, m=m, n=n, dens=dens, fmt=fmt, opa=opa, opb=opb, order=order,
                                 name="spmm_%s_%s_%dx%d_a%d_b%d_%s" % (np.dtype(dt).name, fmt, m, n, opa, opb,
                                                                      "row" if order == ROW else "col")):
                            a = random_sparse(m, n, dens, dt)
                            d, keep = make_mat(s, a, fmt, I32, 0)
                            oa = a.T if opa else a
                            k, cols = oa.shape[1], 5
                            ob = rng.standard_normal((k, cols)).astype(dt)
                            bst = ob.T if opb else ob  # the stored B
                            c0 = rng.standard_normal((oa.shape[0], cols)).astype(dt)

                            def store(x, ld_extra=2):
                                r, c = x.shape
                                if order == COL:
                                    ld = r + ld_extra
                                    buf = np.zeros((c, ld), dt)
                                    buf[:, :r] = x.T
                                else:
                                    ld = c + ld_extra
                                    buf = np.zeros((r, ld), dt)
                                    buf[:, :c] = x
                                return buf, ld

                            def load(buf, shape):
                                r, c = shape
                                return buf[:, :r].T if order == COL else buf[:, :c]

                            bb, bld = store(bst)
                            cb, cld = store(c0)
                            pb, pc = s.dev(bb), s.dev(cb)
                            mb, mc = c_void_p(), c_void_p()
                            s.ok(s.l.cusparseCreateDnMat(ctypes.byref(mb), bst.shape[0], bst.shape[1], bld, pb, vt,
                                                         order), "CreateDnMat")
                            s.ok(s.l.cusparseCreateDnMat(ctypes.byref(mc), c0.shape[0], c0.shape[1], cld, pc, vt,
                                                         order), "CreateDnMat")
                            al, _k1 = scal(1.5, dt, s, False)
                            be, _k2 = scal(-0.5, dt, s, False)
                            s.ok(s.l.cusparseSpMM(s.h, opa, opb, al, d, mb, be, mc, vt, 0, None), "SpMM")
                            got = load(s.get(pc, cb), c0.shape)
                            want = 1.5 * (oa.astype(np.float64) @ ob.astype(np.float64)) - 0.5 * c0
                            s.l.cusparseDestroyDnMat(mb)
                            s.l.cusparseDestroyDnMat(mc)
                            s.l.cusparseDestroySpMat(d)
                            return rel(got, want), tol(dt)


for base in (0, 1):
    @case
    def conversions(s, base=base, name="coo2csr_csr2coo_b%d" % base):
        m, nnz = 50, 300
        rows = np.sort(rng.integers(0, m, nnz)).astype(np.int32)
        rows[rows == 3] = 4  # an empty row
        rows = np.sort(rows)
        pr = s.dev(rows + base)
        pp = s.dev(np.zeros(m + 1, np.int32))
        s.ok(s.l.cusparseXcoo2csr(s.h, c_void_p(pr), nnz, m, c_void_p(pp), base), "Xcoo2csr")
        ptr = s.get(pp, np.zeros(m + 1, np.int32))
        want = np.concatenate([[0], np.cumsum(np.bincount(rows, minlength=m))]) + base
        e = float(np.any(ptr != want))
        pr2 = s.dev(np.zeros(nnz, np.int32))
        s.ok(s.l.cusparseXcsr2coo(s.h, c_void_p(pp), nnz, m, c_void_p(pr2), base), "Xcsr2coo")
        e = max(e, float(np.any(s.get(pr2, rows) != rows + base)))
        return e, 0.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Sp(a.lib)
    npass = nfail = 0
    for c in CASES:
        name = c.__defaults__[-1]
        if a.k and a.k not in name:
            continue
        try:
            e, t = c(s)
            ok = e <= t
        except Exception:  # noqa: BLE001
            traceback.print_exc()
            e, t, ok = float("nan"), 0.0, False
        npass += ok
        nfail += not ok
        if a.v or not ok:
            print("%-6s %-44s err %.3g (tol %.3g)" % ("PASS" if ok else "FAIL", name, e, t), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
