#!/usr/bin/env python3
"""ZLUDA's cuSPARSE SDDMM (src/sparse/sddmm.rs) against numpy: C = alpha (op(A) op(B)) o spy(C) + beta C.

The documented call sequence (bufferSize, preprocess, SDDMM) on random dense A and B (column- and row-major, with
leading dimensions past their rows / columns, op N and T) and sparse C (CSR / CSC / COO, shuffled COO, 32- and
64-bit indices, base 0 / 1, empty rows and columns), f32 and f64, beta 0 (C's values NaN: not read) and nonzero;
k = 1, a long k, an empty C. Checks every stored value in storage order (relative error within f32 1e-5,
f64 1e-13).

  test_sddmm.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_sparse import Sp, make_mat, scal, I32, I64, R32F, R64F, ROW, COL  # noqa: E402

c_int, c_void_p, c_size_t, c_int64 = ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int64
rng = np.random.default_rng(23)


def tol(dt):
    return 1e-5 if dt == np.float32 else 1e-13


def dense(s, x, order, pad):
    """a DnMat of x (rows x cols) in the given order with a leading dimension pad past the minimum"""
    vt = R32F if x.dtype == np.float32 else R64F
    m, n = x.shape
    if order == COL:
        ld = m + pad
        st = np.zeros((n, ld), x.dtype)
        st[:, :m] = x.T
    else:
        ld = n + pad
        st = np.zeros((m, ld), x.dtype)
        st[:, :n] = x
    p = s.dev(st if st.size else np.zeros(1, x.dtype))
    d = c_void_p()
    s.ok(s.l.cusparseCreateDnMat(ctypes.byref(d), m, n, max(ld, 1), c_void_p(p), vt, order), "CreateDnMat")
    return d


def stored(s, d, bufs, fmt, m, n, nnz, itype, base):
    """(rows, cols) of C's entries in storage order, read back from its index arrays"""
    it = np.int32 if itype == I32 else np.int64
    if nnz == 0:
        return np.zeros(0, int), np.zeros(0, int)
    outer_n = m if fmt == "csr" else n
    if fmt == "coo":
        r = s.get(bufs[0], np.zeros(nnz, it)) - base
        c = s.get(bufs[1], np.zeros(nnz, it)) - base
        return r, c
    ptr = s.get(bufs[0], np.zeros(outer_n + 1, it)) - base
    inner = s.get(bufs[1], np.zeros(nnz, it)) - base
    outer = np.repeat(np.arange(outer_n), np.diff(ptr))
    return (outer, inner) if fmt == "csr" else (inner, outer)


CASES = []


def case(dt, m, k, n, dens, fmt="csr", opa=0, opb=0, ordera=COL, orderb=COL, itype=I32, base=0, beta=0.0, pad=0):
    name = "sddmm_%s_%dx%dx%d_%s_a%d%s_b%d%s_i%d_b%d%s%s" % (
        np.dtype(dt).name, m, k, n, fmt, opa, "r" if ordera == ROW else "c", opb, "r" if orderb == ROW else "c",
        itype, base, "_beta" if beta else "", "_pad" if pad else "")

    def run(s, name=name):
        vt = R32F if dt == np.float32 else R64F
        oa = rng.standard_normal((m, k)).astype(dt)  # op(A)
        ob = rng.standard_normal((k, n)).astype(dt)  # op(B)
        da = dense(s, oa.T.copy() if opa else oa, ordera, pad)
        db = dense(s, ob.T.copy() if opb else ob, orderb, pad)
        mask = rng.random((m, n)) < dens
        if m > 3:
            mask[2, :] = False
        if n > 3:
            mask[:, n - 2] = False
        c0 = np.zeros((m, n), dt)
        c0[mask] = rng.standard_normal(int(mask.sum())) if beta else np.nan
        dc, bufs = make_mat(s, c0, fmt, itype, base, shuffle=True)
        nnz = int(mask.sum())
        al, _k1 = scal(1.25, dt, s, False)
        be, _k2 = scal(beta, dt, s, False)
        size = c_size_t()
        s.ok(s.l.cusparseSDDMM_bufferSize(s.h, opa, opb, al, da, db, be, dc, vt, 0, ctypes.byref(size)), "bufferSize")
        buf = s.cu.alloc(bytes(max(size.value, 1)))
        s.ok(s.l.cusparseSDDMM_preprocess(s.h, opa, opb, al, da, db, be, dc, vt, 0, c_void_p(buf)), "preprocess")
        s.ok(s.l.cusparseSDDMM(s.h, opa, opb, al, da, db, be, dc, vt, 0, c_void_p(buf)), "SDDMM")
        r, c = stored(s, dc, bufs, fmt, m, n, nnz, itype, base)
        prod = oa.astype(np.float64) @ ob.astype(np.float64)
        want = 1.25 * prod[r, c] + (beta * c0.astype(np.float64)[r, c] if beta else 0.0)
        got = s.get(bufs[2], np.zeros(nnz, dt)).astype(np.float64) if nnz else np.zeros(0)
        for d in (da, db):
            s.l.cusparseDestroyDnMat(d)
        s.l.cusparseDestroySpMat(dc)
        if not np.all(np.isfinite(got)):
            return float("inf"), tol(dt)
        den = max(np.max(np.abs(want)) if want.size else 0, 1e-30)
        return (float(np.max(np.abs(got - want)) / den) if want.size else 0.0), tol(dt)

    CASES.append(run)


for dt in (np.float32, np.float64):
    for (m, k, n, dens) in ((1, 1, 1, 1.0), (7, 5, 9, 0.5), (60, 40, 50, 0.1), (300, 64, 250, 0.02)):
        case(dt, m, k, n, dens)
        case(dt, m, k, n, dens, beta=-0.5)
    for opa in (0, 1):
        for opb in (0, 1):
            for oa_ in (COL, ROW):
                for ob_ in (COL, ROW):
                    case(dt, 50, 33, 40, 0.2, opa=opa, opb=opb, ordera=oa_, orderb=ob_, pad=3)
    case(dt, 120, 17, 90, 0.05, "csc", itype=I64, base=1, beta=2.0)
    case(dt, 120, 17, 90, 0.05, "coo", itype=I32, base=1, beta=0.5)
    case(dt, 120, 17, 90, 0.05, "coo", itype=I64, base=0)
    case(dt, 128, 1, 128, 0.1)  # k = 1
    case(dt, 64, 1024, 64, 0.05, opa=0, opb=1, ordera=ROW, orderb=ROW)  # a long k (attention-shaped: Q K^T)
    case(dt, 50, 30, 40, 0.0)  # an empty C


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Sp(a.lib)
    for f in ("cusparseSDDMM_bufferSize", "cusparseSDDMM_preprocess", "cusparseSDDMM"):
        getattr(s.l, f).restype = c_int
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
            print("%-6s %-60s err %.3g (tol %.3g)" % ("PASS" if ok else "FAIL", name, e, t), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
