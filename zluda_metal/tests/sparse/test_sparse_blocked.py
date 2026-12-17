#!/usr/bin/env python3
"""ZLUDA's generic blocked sparse formats (src/sparse/blocked.rs) against dense numpy: BSR (cusparseCreateBsr /
CreateConstBsr, either block order, square and rectangular blocks), Blocked-ELL (cusparseCreateBlockedEll, -1
padding blocks) and Sliced ELLPACK (cusparseCreateSlicedEll, padded slices), s / d / c / z, 32- and 64-bit indices,
both index bases: SpMV (N / T / C, beta = 0 over NaN), SpMM (op(A) N / T, either dense order), SparseToDense, the
getters (SpMatGetFormat / GetSize, BlockedEllGet), the values gathered or reached through the permutation
(ZLUDA_SPARSE_PERM_VALS=1), and the refusals (DenseToSparse into a blocked format, a BSR batch, bad sizes).

  test_sparse_blocked.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_sparse_api import Sparse, DT, R32F, R64F, C32F, C64F, I32, I64, OPN, OPT, OPC, COL, ROW, rel, tol, scal  # noqa: E402

c_int, c_void_p, c_int64, u64 = ctypes.c_int, ctypes.c_void_p, ctypes.c_int64, ctypes.c_uint64
NOT_SUPPORTED, INVALID = 10, 3
FMT_BELL, FMT_BSR, FMT_SELL = 5, 6, 7
rng = np.random.default_rng(29)
CASES = []


def case(f):
    CASES.append(f)
    return f


def rvals(shape, dt):
    x = rng.standard_normal(shape)
    if np.iscomplexobj(np.zeros(1, dt)):
        x = x + 1j * rng.standard_normal(shape)
    return x.astype(dt)


def setup(s):
    l = s.l
    l.cusparseCreateBsr.argtypes = [c_void_p] + [c_int64] * 5 + [u64] * 3 + [c_int] * 5
    l.cusparseCreateConstBsr.argtypes = l.cusparseCreateBsr.argtypes
    l.cusparseBsrSetStridedBatch.argtypes = [c_void_p, c_int, c_int64, c_int64, c_int64]
    l.cusparseCreateBlockedEll.argtypes = [c_void_p] + [c_int64] * 4 + [u64] * 2 + [c_int] * 3
    l.cusparseCreateConstBlockedEll.argtypes = l.cusparseCreateBlockedEll.argtypes
    l.cusparseBlockedEllGet.argtypes = [c_void_p] * 10
    l.cusparseCreateSlicedEll.argtypes = [c_void_p] + [c_int64] * 5 + [u64] * 3 + [c_int] * 4
    l.cusparseSparseToDense.argtypes = [c_void_p, c_void_p, c_void_p, c_int, c_void_p]
    l.cusparseDenseToSparse_analysis.argtypes = [c_void_p, c_void_p, c_void_p, c_int, c_void_p]
    l.cusparseSpMatGetFormat.argtypes = [c_void_p, c_void_p]
    l.cusparseSpMatGetSize.argtypes = [c_void_p] * 4


def make_bsr(s, vt, it, base, mb, nb, rb, cb, order, density=0.35, const=False):
    dt, idt = DT[vt], (np.int32 if it == I32 else np.int64)
    pat = rng.random((mb, nb)) < density
    ptr, ind, blocks = [0], [], []
    A = np.zeros((mb * rb, nb * cb), dt)
    for i in range(mb):
        for j in np.flatnonzero(pat[i]):
            blk = rvals((rb, cb), dt)
            A[i * rb:(i + 1) * rb, j * cb:(j + 1) * cb] = blk
            ind.append(j)
            blocks.append(blk if order == ROW else blk.T)
        ptr.append(len(ind))
    vals = np.concatenate([b.ravel() for b in blocks]) if blocks else np.zeros(1, dt)
    keep = [s.dev((np.array(ptr) + base).astype(idt)), s.dev((np.array(ind or [0]) + base).astype(idt)), s.dev(vals)]
    d = c_void_p()
    f = s.l.cusparseCreateConstBsr if const else s.l.cusparseCreateBsr
    s.ok(f(ctypes.byref(d), mb, nb, len(ind), rb, cb, *keep, it, it, base, vt, order), "CreateBsr")
    return d, A, keep


def make_bell(s, vt, it, base, mb, cols, bs, width):
    dt, idt = DT[vt], (np.int32 if it == I32 else np.int64)
    nbc = cols // bs
    ind = np.full((mb, width), -1, np.int64)
    vals = np.zeros((mb * bs, width * bs), dt)
    A = np.zeros((mb * bs, cols), dt)
    for i in range(mb):
        k = int(rng.integers(0, width + 1))
        cs = rng.choice(nbc, size=k, replace=False)
        slots = rng.choice(width, size=k, replace=False)
        for c, j in zip(cs, slots):
            blk = rvals((bs, bs), dt)
            ind[i, j] = c + base
            vals[i * bs:(i + 1) * bs, j * bs:(j + 1) * bs] = blk
            A[i * bs:(i + 1) * bs, c * bs:(c + 1) * bs] = blk
        # some padding blocks hold garbage: it must not be read
        for j in range(width):
            if ind[i, j] < base:
                vals[i * bs:(i + 1) * bs, j * bs:(j + 1) * bs] = np.nan
    keep = [s.dev(ind.astype(idt)), s.dev(vals)]
    d = c_void_p()
    s.ok(s.l.cusparseCreateBlockedEll(ctypes.byref(d), mb * bs, cols, bs, width * bs, *keep, it, base, vt), "BlockedEll")
    return d, A, keep


def make_sell(s, vt, it, base, rows, cols, ss, density=0.2):
    dt, idt = DT[vt], (np.int32 if it == I32 else np.int64)
    A = np.where(rng.random((rows, cols)) < density, rvals((rows, cols), dt), 0).astype(dt)
    offs, colind, vals = [0], [], []
    for s0 in range(0, rows, ss):
        rws = [np.flatnonzero(A[r]) if r < rows else np.array([], int) for r in range(s0, s0 + ss)]
        w = max(len(x) for x in rws) + int(rng.integers(0, 2))  # sometimes a column of padding more
        for k in range(w):
            for j, r in enumerate(range(s0, s0 + ss)):
                if k < len(rws[j]):
                    colind.append(rws[j][k] + base)
                    vals.append(A[r, rws[j][k]])
                else:
                    colind.append(-1)
                    vals.append(np.nan)
        offs.append(len(vals))
    nnz = int(np.count_nonzero(A))
    size = len(vals)
    keep = [s.dev((np.array(offs) + base).astype(idt)), s.dev(np.array(colind or [0]).astype(idt)),
            s.dev(np.array(vals or [0], dt))]
    d = c_void_p()
    s.ok(s.l.cusparseCreateSlicedEll(ctypes.byref(d), rows, cols, nnz, size, ss, *keep, it, it, base, vt), "SlicedEll")
    return d, A, keep


def opmat(a, op):
    return a if op == OPN else (a.T if op == OPT else a.conj().T)


def check_spmv(s, d, A, vt, op, beta=-0.5, what=""):
    dt = DT[vt]
    rows, cols = opmat(A, op).shape
    x, y = rvals(cols, dt), rvals(rows, dt)
    if beta == 0:
        y[:] = np.nan
    px, py = s.dev(x), s.dev(y)
    dx, dy = c_void_p(), c_void_p()
    s.ok(s.l.cusparseCreateDnVec(ctypes.byref(dx), cols, px, vt), "dnvec")
    s.ok(s.l.cusparseCreateDnVec(ctypes.byref(dy), rows, py, vt), "dnvec")
    _, alp = scal(vt, 1.25)
    _, bep = scal(vt, beta)
    s.ok(s.l.cusparseSpMV(s.h, op, alp, d, dx, bep, dy, vt, 0, None), "SpMV " + what)
    got = s.get(py, dt, rows)
    want = 1.25 * (opmat(A.astype(np.complex128), op) @ x)
    if beta != 0:
        want = want + beta * y
    e = rel(got, want)
    assert e < tol(vt) * 4, "SpMV %s %s op %d: %g" % (what, dt.__name__, op, e)
    s.l.cusparseDestroyDnVec(dx)
    s.l.cusparseDestroyDnVec(dy)


def check_spmm(s, d, A, vt, opa, ob, oc, n=5, what=""):
    dt = DT[vt]
    m, k = opmat(A, opa).shape
    b, c = rvals((k, n), dt), rvals((m, n), dt)

    def dn(mat, order):
        r, cc = mat.shape
        data, ld = (mat.T.copy(), r) if order == COL else (mat.copy(), cc)
        p = s.dev(data)
        h = c_void_p()
        s.ok(s.l.cusparseCreateDnMat(ctypes.byref(h), r, cc, ld, p, vt, order), "dnmat")
        return h, p

    db, _ = dn(b, ob)
    dc, pc = dn(c, oc)
    _, alp = scal(vt, 0.75)
    _, bep = scal(vt, 0.5)
    s.ok(s.l.cusparseSpMM(s.h, opa, OPN, alp, d, db, bep, dc, vt, 0, None), "SpMM " + what)
    raw = s.get(pc, dt, m * n)
    got = raw.reshape(n, m).T if oc == COL else raw.reshape(m, n)
    want = 0.75 * (opmat(A.astype(np.complex128), opa) @ b) + 0.5 * c
    e = rel(got, want)
    assert e < tol(vt) * 4, "SpMM %s %s opa %d: %g" % (what, dt.__name__, opa, e)
    s.l.cusparseDestroyDnMat(db)
    s.l.cusparseDestroyDnMat(dc)


def check_dense(s, d, A, vt, order):
    dt = DT[vt]
    m, n = A.shape
    data, ld = (np.full((n, m), np.nan, dt), m) if order == COL else (np.full((m, n), np.nan, dt), n)
    p = s.dev(data)
    D = c_void_p()
    s.ok(s.l.cusparseCreateDnMat(ctypes.byref(D), m, n, ld, p, vt, order), "dnmat")
    s.ok(s.l.cusparseSparseToDense(s.h, d, D, 0, None), "SparseToDense")
    raw = s.get(p, dt, m * n)
    got = raw.reshape(n, m).T if order == COL else raw.reshape(m, n)
    assert np.array_equal(got, A), "SparseToDense"
    s.l.cusparseDestroyDnMat(D)


def all_ops(s, d, A, vt, what):
    ops = (OPN, OPT, OPC) if vt in (C32F, C64F) else (OPN, OPT)
    for op in ops:
        check_spmv(s, d, A, vt, op, what=what)
    check_spmv(s, d, A, vt, OPN, beta=0, what=what)
    check_spmm(s, d, A, vt, OPN, COL, COL, what=what)
    check_spmm(s, d, A, vt, OPT, ROW, COL, what=what)
    check_spmm(s, d, A, vt, OPN, ROW, ROW, n=1, what=what)
    check_dense(s, d, A, vt, COL)
    check_dense(s, d, A, vt, ROW)


@case
def bsr(s):
    for vt, it, base, (mb, nb, rb, cb), order in ((R32F, I32, 0, (7, 5, 3, 3), ROW), (R64F, I64, 1, (6, 9, 2, 4), COL),
                                                  (C32F, I32, 1, (4, 4, 4, 2), COL), (C64F, I64, 0, (5, 3, 1, 1), ROW),
                                                  (R64F, I32, 0, (3, 3, 5, 5), COL)):
        d, A, keep = make_bsr(s, vt, it, base, mb, nb, rb, cb, order, const=(vt == C64F))
        all_ops(s, d, A, vt, "bsr")
        f = c_int()
        s.ok(s.l.cusparseSpMatGetFormat(d, ctypes.byref(f)), "format")
        assert f.value == FMT_BSR
        r, c, n = c_int64(), c_int64(), c_int64()
        s.ok(s.l.cusparseSpMatGetSize(d, ctypes.byref(r), ctypes.byref(c), ctypes.byref(n)), "size")
        assert (r.value, c.value) == A.shape
        s.ok(s.l.cusparseBsrSetStridedBatch(d, 1, 0, 0, 0), "batch of 1")
        assert s.l.cusparseBsrSetStridedBatch(d, 2, mb + 1, 4, 16) == NOT_SUPPORTED
        s.l.cusparseDestroySpMat(d)


@case
def blocked_ell(s):
    for vt, it, base, (mb, cols, bs, w) in ((R32F, I32, 0, (6, 24, 4, 3)), (R64F, I64, 1, (5, 10, 2, 5)),
                                           (C32F, I32, 0, (3, 9, 3, 2)), (C64F, I64, 1, (8, 8, 1, 4))):
        d, A, keep = make_bell(s, vt, it, base, mb, cols, bs, w)
        all_ops(s, d, A, vt, "bell")
        f = c_int()
        s.ok(s.l.cusparseSpMatGetFormat(d, ctypes.byref(f)), "format")
        assert f.value == FMT_BELL
        r, c, b, ec = c_int64(), c_int64(), c_int64(), c_int64()
        ip, vp = c_void_p(), c_void_p()
        ity, bse, vty = c_int(), c_int(), c_int()
        s.ok(s.l.cusparseBlockedEllGet(d, ctypes.byref(r), ctypes.byref(c), ctypes.byref(b), ctypes.byref(ec),
                                       ctypes.byref(ip), ctypes.byref(vp), ctypes.byref(ity), ctypes.byref(bse),
                                       ctypes.byref(vty)), "BlockedEllGet")
        assert (r.value, c.value, b.value, ec.value) == (mb * bs, cols, bs, w * bs)
        assert (ip.value, vp.value, ity.value, bse.value, vty.value) == (keep[0], keep[1], it, base, vt)
        s.l.cusparseDestroySpMat(d)


@case
def sliced_ell(s):
    for vt, it, base, (rows, cols, ss) in ((R32F, I32, 0, (21, 17, 4)), (R64F, I64, 1, (16, 30, 8)),
                                           (C32F, I32, 1, (9, 9, 2)), (C64F, I64, 0, (13, 5, 13))):
        d, A, keep = make_sell(s, vt, it, base, rows, cols, ss)
        all_ops(s, d, A, vt, "sell")
        f = c_int()
        s.ok(s.l.cusparseSpMatGetFormat(d, ctypes.byref(f)), "format")
        assert f.value == FMT_SELL
        s.l.cusparseDestroySpMat(d)


@case
def permuted_values(s):
    """the kernels reaching the values through the permutation instead of a gathered copy"""
    os.environ["ZLUDA_SPARSE_PERM_VALS"] = "1"
    try:
        d, A, keep = make_bsr(s, R64F, I32, 0, 6, 6, 3, 2, COL)
        check_spmv(s, d, A, R64F, OPT, what="perm")
        check_spmm(s, d, A, R64F, OPN, COL, COL, what="perm")
        s.l.cusparseDestroySpMat(d)
        d, A, keep = make_bell(s, C64F, I32, 0, 4, 12, 3, 2)
        check_spmv(s, d, A, C64F, OPC, what="perm")
        s.l.cusparseDestroySpMat(d)
    finally:
        del os.environ["ZLUDA_SPARSE_PERM_VALS"]


@case
def larger(s):
    """a larger BSR and Blocked-ELL (the skewed-row and wide-cluster paths of the kernels)"""
    d, A, keep = make_bsr(s, R32F, I32, 0, 64, 64, 8, 8, ROW, density=0.1)
    check_spmv(s, d, A, R32F, OPN, what="big bsr")
    check_spmm(s, d, A, R32F, OPN, COL, COL, n=32, what="big bsr")
    s.l.cusparseDestroySpMat(d)
    d, A, keep = make_bell(s, R64F, I32, 0, 128, 256, 4, 6)
    check_spmv(s, d, A, R64F, OPT, what="big bell")
    check_spmm(s, d, A, R64F, OPT, ROW, ROW, n=16, what="big bell")
    s.l.cusparseDestroySpMat(d)


@case
def refusals(s):
    l = s.l
    d = c_void_p()
    p = s.dev(np.zeros(16, np.int32))
    # bad sizes
    assert l.cusparseCreateBsr(ctypes.byref(d), 2, 2, 1, 0, 2, p, p, p, I32, I32, 0, R32F, ROW) == INVALID
    assert l.cusparseCreateBsr(ctypes.byref(d), 2, 2, 1, 2, 2, p, p, p, I32, I32, 0, R32F, 7) == INVALID
    assert l.cusparseCreateBlockedEll(ctypes.byref(d), 6, 8, 4, 4, p, p, I32, 0, R32F) == INVALID
    assert l.cusparseCreateBlockedEll(ctypes.byref(d), 8, 8, 4, 6, p, p, I32, 0, R32F) == INVALID
    assert l.cusparseCreateSlicedEll(ctypes.byref(d), 4, 4, 5, 4, 2, p, p, p, I32, I32, 0, R32F) == INVALID
    # BlockedEllGet of another format
    d, A, keep = make_bsr(s, R32F, I32, 0, 3, 3, 2, 2, ROW)
    x = c_int64()
    assert l.cusparseBlockedEllGet(d, *([ctypes.byref(x)] * 9)) == INVALID
    # DenseToSparse into a blocked format
    D = c_void_p()
    s.ok(l.cusparseCreateDnMat(ctypes.byref(D), 6, 6, 6, s.dev(np.zeros(36, np.float32)), R32F, COL), "dnmat")
    assert l.cusparseDenseToSparse_analysis(s.h, D, d, 0, None) == NOT_SUPPORTED
    l.cusparseDestroyDnMat(D)
    # a block column out of range
    bad = [s.dev(np.array([0, 1], np.int32)), s.dev(np.array([5], np.int32)), s.dev(np.zeros(4, np.float32))]
    e = c_void_p()
    s.ok(l.cusparseCreateBsr(ctypes.byref(e), 1, 2, 1, 2, 2, *bad, I32, I32, 0, R32F, ROW), "bsr")
    x_, y_ = c_void_p(), c_void_p()
    s.ok(l.cusparseCreateDnVec(ctypes.byref(x_), 4, s.dev(np.zeros(4, np.float32)), R32F), "x")
    s.ok(l.cusparseCreateDnVec(ctypes.byref(y_), 2, s.dev(np.zeros(2, np.float32)), R32F), "y")
    _, one = scal(R32F, 1.0)
    assert l.cusparseSpMV(s.h, OPN, one, e, x_, one, y_, R32F, 0, None) == INVALID
    l.cusparseDestroySpMat(d)
    l.cusparseDestroySpMat(e)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Sparse(a.lib)
    setup(s)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            c(s)
            npass += 1
            if a.v:
                print("PASS", c.__name__, flush=True)
        except Exception as e:  # noqa: BLE001
            nfail += 1
            print("FAIL", c.__name__, e, flush=True)
            if a.v:
                traceback.print_exc()
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
