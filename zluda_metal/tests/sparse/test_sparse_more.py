#!/usr/bin/env python3
"""ZLUDA's remaining legacy cuSPARSE helpers (src/sparse/extra/legacy/more.rs) against numpy: the prune family (H / S
/ D, dense and CSR sources, by threshold in host and device pointer modes and by percentage as cuSPARSE documents
it, both bases), csru2csr / csr2csru (sorted, then the original order back), csrcolor (a proper coloring, the
reordering grouped by color), Rot (S / D / C / Z) and the logger.

  test_sparse_more.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import math
import os
import sys
import traceback

import numpy as np
import scipy.sparse as sp

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_sparse_api import Sparse  # noqa: E402

c_int, c_void_p, c_size_t, c_float, c_int64 = ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_float, \
    ctypes.c_int64
rng = np.random.default_rng(5)
CASES = []
PRUNE = (("H", np.float16), ("S", np.float32), ("D", np.float64))


def case(f):
    CASES.append(f)
    return f


def descr(s, base):
    d = c_void_p()
    s.ok(s.l.cusparseCreateMatDescr(ctypes.byref(d)), "CreateMatDescr")
    s.ok(s.l.cusparseSetMatIndexBase(d, base), "base")
    return d


def keep_rows(a, t):
    """rows of (col, value) with |value| > t from a dense array"""
    return [[(j, a[i, j]) for j in range(a.shape[1]) if abs(float(a[i, j])) > t] for i in range(a.shape[0])]


def pct_t(mags, pct):
    mags = np.sort(np.asarray(mags, np.float64))
    if len(mags) == 0:
        return 0.0
    pos = min(max(math.ceil(len(mags) * pct / 100.0) - 1, 0), len(mags) - 1)
    return mags[pos]


def check_csr(s, rows, base, prc, pcc, pvc, dt, what):
    off = np.concatenate([[0], np.cumsum([len(r) for r in rows])])
    nnz = int(off[-1])
    assert np.array_equal(s.get(prc, np.int32, len(rows) + 1) - base, off), what + " offsets"
    assert np.array_equal(s.get(pcc, np.int32, nnz) - base, [e[0] for r in rows for e in r]), what + " columns"
    assert np.array_equal(s.get(pvc, dt, nnz), np.array([e[1] for r in rows for e in r], dt)), what + " values"


@case
def prune(s):
    l = s.l
    for p, dt in PRUNE:
        for base in (0, 1):
            for mode in (0, 1):
                s.ok(l.cusparseSetPointerMode(s.h, mode), "pointer mode")
                m, n, lda = 9, 7, 11
                a = rng.standard_normal((m, n)).astype(dt)
                a[rng.random((m, n)) < 0.2] = 0
                store = np.zeros((lda, n), dt)
                store[:m] = a
                pa = s.dev(np.asfortranarray(store).T.copy())
                t = np.array([0.6], dt)
                tp = s.dev(t) if mode == 1 else t.ctypes.data
                dc = descr(s, base)
                prc = s.cu.alloc(bytes(4 * (m + 1)))
                tot = s.dev(np.array([-1], np.int32)) if mode == 1 else None
                nh = c_int(-1)
                size = c_size_t()
                s.ok(getattr(l, "cusparse%spruneDense2csr_bufferSizeExt" % p)(s.h, m, n, c_void_p(pa), lda,
                                                                              c_void_p(tp), dc, None, None, None,
                                                                              ctypes.byref(size)), "bufferSize")
                buf = s.cu.alloc(bytes(max(size.value, 8)))
                s.ok(getattr(l, "cusparse%spruneDense2csrNnz" % p)(s.h, m, n, c_void_p(pa), lda, c_void_p(tp), dc,
                                                                   c_void_p(prc),
                                                                   c_void_p(tot) if mode else ctypes.byref(nh),
                                                                   c_void_p(buf)), "Nnz")
                rows = keep_rows(a, float(t[0]))
                k = sum(len(r) for r in rows)
                got = int(s.get(tot, np.int32, 1)[0]) if mode else nh.value
                what = "%s pruneDense2csr base %d mode %d" % (p, base, mode)
                assert got == k, (what, got, k)
                pvc, pcc = s.cu.alloc(bytes(max(k, 1) * np.dtype(dt).itemsize)), s.cu.alloc(bytes(4 * max(k, 1)))
                s.ok(getattr(l, "cusparse%spruneDense2csr" % p)(s.h, m, n, c_void_p(pa), lda, c_void_p(tp), dc,
                                                                c_void_p(pvc), c_void_p(prc), c_void_p(pcc),
                                                                c_void_p(buf)), what)
                check_csr(s, rows, base, prc, pcc, pvc, dt, what)
                # from CSR (the other base in)
                csr = sp.csr_matrix(a.astype(np.float64))
                csr.sort_indices()
                da = descr(s, 1 - base)
                pv, pr, pc = s.dev(csr.data.astype(dt)), s.dev(csr.indptr.astype(np.int32) + 1 - base), \
                    s.dev(csr.indices.astype(np.int32) + 1 - base)
                s.ok(getattr(l, "cusparse%spruneCsr2csrNnz" % p)(s.h, m, n, csr.nnz, da, c_void_p(pv), c_void_p(pr),
                                                                 c_void_p(pc), c_void_p(tp), dc, c_void_p(prc),
                                                                 c_void_p(tot) if mode else ctypes.byref(nh),
                                                                 c_void_p(buf)), "csr Nnz")
                got = int(s.get(tot, np.int32, 1)[0]) if mode else nh.value
                assert got == k
                s.ok(getattr(l, "cusparse%spruneCsr2csr" % p)(s.h, m, n, csr.nnz, da, c_void_p(pv), c_void_p(pr),
                                                              c_void_p(pc), c_void_p(tp), dc, c_void_p(pvc),
                                                              c_void_p(prc), c_void_p(pcc), c_void_p(buf)), "csr")
                check_csr(s, rows, base, prc, pcc, pvc, dt, what + " csr")
                # by percentage
                info = c_void_p()
                s.ok(l.cusparseCreatePruneInfo(ctypes.byref(info)), "info")
                for pct in (0.0, 30.0, 55.5, 100.0):
                    tt = pct_t(np.abs(a.astype(np.float64)).ravel(), pct)
                    rows = keep_rows(a, tt)
                    k = sum(len(r) for r in rows)
                    pvc, pcc = s.cu.alloc(bytes(max(k, 1) * np.dtype(dt).itemsize)), s.cu.alloc(bytes(4 * max(k, 1)))
                    s.ok(getattr(l, "cusparse%spruneDense2csrNnzByPercentage" % p)(
                        s.h, m, n, c_void_p(pa), lda, c_float(pct), dc, c_void_p(prc),
                        c_void_p(tot) if mode else ctypes.byref(nh), info, c_void_p(buf)), "pct Nnz")
                    got = int(s.get(tot, np.int32, 1)[0]) if mode else nh.value
                    assert got == k, (what, pct, got, k)
                    s.ok(getattr(l, "cusparse%spruneDense2csrByPercentage" % p)(
                        s.h, m, n, c_void_p(pa), lda, c_float(pct), dc, c_void_p(pvc), c_void_p(prc), c_void_p(pcc),
                        info, c_void_p(buf)), "pct")
                    check_csr(s, rows, base, prc, pcc, pvc, dt, what + " %g%%" % pct)
                    tt = pct_t(np.abs(csr.data), pct)
                    rows = keep_rows(a, tt)
                    k = sum(len(r) for r in rows)
                    pvc, pcc = s.cu.alloc(bytes(max(k, 1) * np.dtype(dt).itemsize)), s.cu.alloc(bytes(4 * max(k, 1)))
                    s.ok(getattr(l, "cusparse%spruneCsr2csrByPercentage" % p)(
                        s.h, m, n, csr.nnz, da, c_void_p(pv), c_void_p(pr), c_void_p(pc), c_float(pct), dc,
                        c_void_p(pvc), c_void_p(prc), c_void_p(pcc), info, c_void_p(buf)), "csr pct")
                    check_csr(s, rows, base, prc, pcc, pvc, dt, what + " csr %g%%" % pct)
                assert getattr(l, "cusparse%spruneDense2csrByPercentage" % p)(
                    s.h, m, n, c_void_p(pa), lda, c_float(101.0), dc, c_void_p(pvc), c_void_p(prc), c_void_p(pcc),
                    info, c_void_p(buf)) == 3
                s.ok(l.cusparseDestroyPruneInfo(info), "destroy")
    s.ok(l.cusparseSetPointerMode(s.h, 0), "pointer mode")


@case
def half_values(s):
    """the f16 conversions: every finite f16 bit pattern through a prune with threshold -1 (all kept)"""
    l = s.l
    bits = np.arange(0, 1 << 16, dtype=np.uint32).astype(np.uint16)
    vals = bits.view(np.float16)
    vals = vals[np.isfinite(vals)]
    m = len(vals)
    pa = s.dev(vals)
    t = np.array([-1.0], np.float16)
    dc = descr(s, 0)
    prc, pcc, pvc = s.cu.alloc(bytes(4 * (m + 1))), s.cu.alloc(bytes(4 * m)), s.cu.alloc(bytes(2 * m))
    s.ok(l.cusparseHpruneDense2csr(s.h, m, 1, c_void_p(pa), m, t.ctypes.data_as(c_void_p), dc, c_void_p(pvc),
                                   c_void_p(prc), c_void_p(pcc), None), "Hprune")
    got = s.get(pvc, np.uint16, m)
    want = vals.view(np.uint16)
    # -0 compares equal to 0 by magnitude, so it is kept too; every pattern comes back bit-exact
    assert np.array_equal(got, want), "f16 round trip: %d differ" % np.count_nonzero(got != want)


@case
def csru2csr(s):
    l = s.l
    for p, dt in (("S", np.float32), ("D", np.float64), ("C", np.complex64), ("Z", np.complex128)):
        for base in (0, 1):
            m, n = 8, 10
            a = sp.random(m, n, density=0.4, format="csr", random_state=rng)
            a.sort_indices()
            vals = (a.data + (1j * rng.standard_normal(a.nnz) if np.iscomplexobj(np.zeros(1, dt)) else 0)).astype(dt)
            # shuffle within the rows
            ind, v = a.indices.copy(), vals.copy()
            for i in range(m):
                sl = slice(a.indptr[i], a.indptr[i + 1])
                perm = rng.permutation(a.indptr[i + 1] - a.indptr[i])
                ind[sl], v[sl] = ind[sl][perm], v[sl][perm]
            d = descr(s, base)
            pv, pr, pc = s.dev(v), s.dev(a.indptr.astype(np.int32) + base), s.dev(ind.astype(np.int32) + base)
            info = c_void_p()
            s.ok(l.cusparseCreateCsru2csrInfo(ctypes.byref(info)), "info")
            size = c_size_t()
            s.ok(getattr(l, "cusparse%scsru2csr_bufferSizeExt" % p)(s.h, m, n, a.nnz, c_void_p(pv), c_void_p(pr),
                                                                    c_void_p(pc), info, ctypes.byref(size)), "bs")
            buf = s.cu.alloc(bytes(max(size.value, 8)))
            s.ok(getattr(l, "cusparse%scsru2csr" % p)(s.h, m, n, a.nnz, d, c_void_p(pv), c_void_p(pr), c_void_p(pc),
                                                      info, c_void_p(buf)), "csru2csr")
            assert np.array_equal(s.get(pc, np.int32, a.nnz) - base, a.indices), p
            assert np.array_equal(s.get(pv, dt, a.nnz), vals), p
            s.ok(getattr(l, "cusparse%scsr2csru" % p)(s.h, m, n, a.nnz, d, c_void_p(pv), c_void_p(pr), c_void_p(pc),
                                                      info, c_void_p(buf)), "csr2csru")
            assert np.array_equal(s.get(pc, np.int32, a.nnz) - base, ind), p
            assert np.array_equal(s.get(pv, dt, a.nnz), v), p
            s.ok(l.cusparseDestroyCsru2csrInfo(info), "destroy")


@case
def csrcolor(s):
    l = s.l
    for p, dt, ft in (("S", np.float32, np.float32), ("D", np.float64, np.float64), ("Z", np.complex128, np.float64)):
        for base in (0, 1):
            m = 40
            a = sp.random(m, m, density=0.08, format="csr", random_state=rng)
            a = (a + a.T + sp.eye(m)).tocsr()
            a.sort_indices()
            d = descr(s, base)
            pv, pr, pc = s.dev(a.data.astype(dt)), s.dev(a.indptr.astype(np.int32) + base), \
                s.dev(a.indices.astype(np.int32) + base)
            info = c_void_p()
            s.ok(l.cusparseCreateColorInfo(ctypes.byref(info)), "info")
            frac = np.array([1.0], ft)
            nc = c_int(-1)
            pcol, pre = s.cu.alloc(bytes(4 * m)), s.cu.alloc(bytes(4 * m))
            s.ok(getattr(l, "cusparse%scsrcolor" % p)(s.h, m, a.nnz, d, c_void_p(pv), c_void_p(pr), c_void_p(pc),
                                                      frac.ctypes.data_as(c_void_p), ctypes.byref(nc),
                                                      c_void_p(pcol), c_void_p(pre), info), "csrcolor")
            col = s.get(pcol, np.int32, m)
            re = s.get(pre, np.int32, m) - base
            assert col.min() == 0 and col.max() == nc.value - 1, (col, nc.value)
            co = a.tocoo()
            off = co.row != co.col
            assert np.all(col[co.row[off]] != col[co.col[off]]), "adjacent rows share a color"
            assert sorted(re) == list(range(m)) and np.all(np.diff(col[re]) >= 0), "reordering"
            s.ok(l.cusparseDestroyColorInfo(info), "destroy")


@case
def rot(s):
    l = s.l
    l.cusparseCreateSpVec.argtypes = [c_void_p, c_int64, c_int64, ctypes.c_uint64, ctypes.c_uint64, c_int, c_int,
                                      c_int]
    l.cusparseCreateDnVec.argtypes = [c_void_p, c_int64, ctypes.c_uint64, c_int]
    for dt, ct in ((np.float32, 0), (np.float64, 1), (np.complex64, 4), (np.complex128, 5)):
        n, nnz = 20, 7
        idx = np.sort(rng.choice(n, nnz, replace=False)).astype(np.int32)
        cplx = np.iscomplexobj(np.zeros(1, dt))
        x = (rng.standard_normal(nnz) + (1j * rng.standard_normal(nnz) if cplx else 0)).astype(dt)
        y = (rng.standard_normal(n) + (1j * rng.standard_normal(n) if cplx else 0)).astype(dt)
        px, pi, py = s.dev(x), s.dev(idx + 1), s.dev(y)
        vx, vy = c_void_p(), c_void_p()
        s.ok(l.cusparseCreateSpVec(ctypes.byref(vx), n, nnz, pi, px, 2, 1, ct), "SpVec")
        s.ok(l.cusparseCreateDnVec(ctypes.byref(vy), n, py, ct), "DnVec")
        c = np.array([0.6], dt)
        sn = np.array([0.8 - 0.1j if cplx else 0.8], dt)
        s.ok(l.cusparseRot(s.h, c.ctypes.data_as(c_void_p), sn.ctypes.data_as(c_void_p), vx, vy), "Rot")
        wx = c[0] * x + sn[0] * y[idx]
        wy = y.copy()
        wy[idx] = c[0] * y[idx] - sn[0] * x
        tol = 1e-5 if dt in (np.float32, np.complex64) else 1e-13
        assert np.allclose(s.get(px, dt, nnz), wx, atol=tol) and np.allclose(s.get(py, dt, n), wy, atol=tol), dt
        l.cusparseDestroySpVec(vx)
        l.cusparseDestroyDnVec(vy)
    for f in ("cusparseLoggerSetLevel", "cusparseLoggerSetMask"):
        s.ok(getattr(l, f)(1), f)
    s.ok(l.cusparseLoggerForceDisable(), "logger")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Sparse(a.lib)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            c(s)
            ok, msg = True, ""
        except Exception as e:  # noqa: BLE001
            if a.v:
                traceback.print_exc()
            ok, msg = False, str(e)
        npass += ok
        nfail += not ok
        if a.v or not ok:
            print("%-6s %-40s %s" % ("PASS" if ok else "FAIL", c.__name__, msg), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
