#!/usr/bin/env python3
"""ZLUDA's generic SpGEAM (src/sparse/extra/legacy/spgeam.rs) against scipy / numpy: C = alpha op(A) + beta op(B),
C in CSR with the union pattern (columns ascending), s / d / c / z, A and B in CSR / CSC / COO / BSR, ops N / T / C,
C's index width and base, the workflow (bufferSize, nnz, SpMatGetSize, CsrSetPointers, SpGEAM), C's row offsets
written by the nnz step, overlapping and disjoint patterns, an empty operand, and the refusals (C not CSR, SpGEAM
before nnz, a pattern changed since nnz, mixed types, mismatched shapes).

  test_sparse_spgeam.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np
import scipy.sparse as sp

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_sparse_api import (Sparse, DT, R32F, R64F, C32F, C64F, I32, I64, OPN, OPT, OPC, make_spmat, rmat, rel,  # noqa: E402
                             tol, scal)
import test_sparse_blocked as tb  # noqa: E402

c_int, c_void_p, c_int64, c_size_t, u64 = ctypes.c_int, ctypes.c_void_p, ctypes.c_int64, ctypes.c_size_t, ctypes.c_uint64
NOT_SUPPORTED, INVALID = 10, 3
rng = np.random.default_rng(31)
CASES = []


def case(f):
    CASES.append(f)
    return f


def setup(s):
    l = s.l
    tb.setup(s)
    args = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, c_int, c_int, c_void_p]
    l.cusparseSpGEAM_bufferSize.argtypes = args + [c_void_p]
    l.cusparseSpGEAM_nnz.argtypes = args + [c_void_p]
    l.cusparseSpGEAM.argtypes = args + [c_void_p]
    l.cusparseSpGEAM_createDescr.argtypes = [c_void_p]
    l.cusparseSpGEAM_destroyDescr.argtypes = [c_void_p]
    l.cusparseCsrSetPointers.argtypes = [c_void_p, u64, u64, u64]


def opmat(a, op):
    return a if op == OPN else (a.T if op == OPT else a.conj().T)


def stored(a, fmt):
    """the pattern of a's stored entries in fmt (BSR: whole 2 x 2 blocks, their zeros included)"""
    p = (a != 0).astype(np.int8)
    if fmt == "bsr":
        m, n = a.shape
        blocks = p.toarray().reshape(m // 2, 2, n // 2, 2).any(axis=(1, 3))
        p = sp.csr_matrix(np.kron(blocks, np.ones((2, 2), np.int8)))
    return p


def operand(s, fmt, a, vt, base=0):
    """a descriptor of the scipy matrix a in fmt ('csr', 'csc', 'coo', 'bsr')"""
    if fmt != "bsr":
        return make_spmat(s, fmt, a, I32, base, vt), None
    # a BSR of 2 x 2 blocks of a's dense form (rows and columns even)
    dense = a.toarray()
    m, n = dense.shape
    blocks = dense.reshape(m // 2, 2, n // 2, 2).transpose(0, 2, 1, 3)
    pat = np.abs(blocks).sum(axis=(2, 3)) != 0
    ptr, ind, vals = [0], [], []
    for i in range(m // 2):
        for j in np.flatnonzero(pat[i]):
            ind.append(j)
            vals.append(blocks[i, j].ravel())
        ptr.append(len(ind))
    keep = [s.dev(np.array(ptr, np.int32) + base), s.dev(np.array(ind or [0], np.int32) + base),
            s.dev(np.concatenate(vals).astype(DT[vt]) if vals else np.zeros(1, DT[vt]))]
    d = c_void_p()
    s.ok(s.l.cusparseCreateBsr(ctypes.byref(d), m // 2, n // 2, len(ind), 2, 2, *keep, I32, I32, base, vt, 2), "bsr")
    return d, keep


def spgeam(s, vt, A, B, opa, opb, alpha, beta, fmts=("csr", "csr"), cit=I32, cbase=0, rp_first=True):
    """runs the workflow; returns (rowptr, colind, values) of C, base removed"""
    l, dt = s.l, DT[vt]
    idt = np.int32 if cit == I32 else np.int64
    da, ka = operand(s, fmts[0], A, vt)
    db, kb = operand(s, fmts[1], B, vt)
    m, n = opmat(A, opa).shape
    rp = s.dev(np.full(m + 1, -7, idt))
    dc = c_void_p()
    s.ok(l.cusparseCreateCsr(ctypes.byref(dc), m, n, 0, rp if rp_first else 0, 0, 0, cit, cit, cbase, vt), "C")
    g = c_void_p()
    s.ok(l.cusparseSpGEAM_createDescr(ctypes.byref(g)), "createDescr")
    _, alp = scal(vt, alpha)
    _, bep = scal(vt, beta)
    size = c_size_t()
    s.ok(l.cusparseSpGEAM_bufferSize(s.h, opa, opb, alp, da, bep, db, dc, vt, 0, g, ctypes.byref(size)), "bufferSize")
    buf = s.cu.alloc(bytes(max(size.value, 1)))
    s.ok(l.cusparseSpGEAM_nnz(s.h, opa, opb, alp, da, bep, db, dc, vt, 0, g, buf), "nnz")
    r, c, nnz = c_int64(), c_int64(), c_int64()
    s.ok(l.cusparseSpMatGetSize(dc, ctypes.byref(r), ctypes.byref(c), ctypes.byref(nnz)), "GetSize")
    if rp_first:
        early = s.get(rp, idt, m + 1) - cbase
        assert early[-1] == nnz.value, "row offsets from the nnz step"
    ci = s.dev(np.full(max(nnz.value, 1), -9, idt))
    cv = s.dev(np.full(max(nnz.value, 1), np.nan, dt))
    s.ok(l.cusparseCsrSetPointers(dc, rp, ci, cv), "SetPointers")
    s.ok(l.cusparseSpGEAM(s.h, opa, opb, alp, da, bep, db, dc, vt, 0, g, buf), "SpGEAM")
    out = (s.get(rp, idt, m + 1) - cbase, s.get(ci, idt, nnz.value) - cbase, s.get(cv, dt, nnz.value))
    for d in (da, db, dc):
        l.cusparseDestroySpMat(d)
    l.cusparseSpGEAM_destroyDescr(g)
    return out


def check(vt, A, B, opa, opb, alpha, beta, got, what, fmts=("csr", "csr")):
    rp, ci, cv = got
    oa, ob = opmat(A.astype(np.complex128), opa), opmat(B.astype(np.complex128), opb)
    want = (alpha * oa + beta * ob).toarray()
    # the union of the stored patterns, columns ascending
    pat = ((opmat(stored(A, fmts[0]), opa) + opmat(stored(B, fmts[1]), opb)) != 0).astype(np.int8).tocsr()
    pat.sort_indices()
    assert np.array_equal(rp, pat.indptr), what + ": row offsets"
    assert np.array_equal(ci, pat.indices), what + ": column indices"
    C = sp.csr_matrix((cv, ci, rp), shape=want.shape).toarray()
    e = rel(C, want)
    assert e < tol(vt) * 4, "%s: relative error %g" % (what, e)


@case
def types_and_ops(s):
    for vt in (R32F, R64F, C32F, C64F):
        ops = (OPN, OPT, OPC) if vt in (C32F, C64F) else (OPN, OPT)
        for opa in ops:
            for opb in ops:
                m, n = 14, 10
                A = rmat(m, n, 0.25, DT[vt]) if opa == OPN else rmat(n, m, 0.25, DT[vt])
                B = rmat(m, n, 0.25, DT[vt]) if opb == OPN else rmat(n, m, 0.25, DT[vt])
                got = spgeam(s, vt, A, B, opa, opb, 1.5, -0.75)
                check(vt, A, B, opa, opb, 1.5, -0.75, got, "vt %d op %d %d" % (vt, opa, opb))


@case
def formats(s):
    for fa, fb in (("csc", "coo"), ("coo", "csr"), ("bsr", "csc"), ("bsr", "bsr")):
        A, B = rmat(12, 8, 0.3, np.float64), rmat(12, 8, 0.3, np.float64)
        got = spgeam(s, R64F, A, B, OPN, OPN, 2.0, 0.5, fmts=(fa, fb))
        check(R64F, A, B, OPN, OPN, 2.0, 0.5, got, fa + "+" + fb, fmts=(fa, fb))
    A, B = rmat(8, 6, 0.4, np.complex64), rmat(6, 8, 0.4, np.complex64)
    got = spgeam(s, C32F, A, B, OPC, OPN, 1.0, 1.0, fmts=("bsr", "coo"))
    check(C32F, A, B, OPC, OPN, 1.0, 1.0, got, "bsr^H + coo", fmts=("bsr", "coo"))


@case
def c_index_and_base(s):
    for cit, cbase in ((I64, 0), (I32, 1), (I64, 1)):
        A, B = rmat(20, 15, 0.2, np.float32), rmat(20, 15, 0.2, np.float32)
        got = spgeam(s, R32F, A, B, OPN, OPN, 1.0, 2.0, cit=cit, cbase=cbase)
        check(R32F, A, B, OPN, OPN, 1.0, 2.0, got, "C index %d base %d" % (cit, cbase))
    # C's row offsets set only after the nnz step
    A, B = rmat(9, 9, 0.3, np.float64), rmat(9, 9, 0.3, np.float64)
    got = spgeam(s, R64F, A, B, OPN, OPN, 1.0, 1.0, rp_first=False)
    check(R64F, A, B, OPN, OPN, 1.0, 1.0, got, "late row offsets")


@case
def patterns(s):
    # identical patterns: cancellation keeps the entries (structural zeros)
    A = rmat(10, 10, 0.3, np.float64)
    got = spgeam(s, R64F, A, A, OPN, OPN, 1.0, -1.0)
    assert np.array_equal(got[0], A.indptr) and np.all(got[2] == 0), "A - A keeps A's pattern"
    # disjoint patterns, an empty operand, A^T + A (symmetric part)
    d = rng.standard_normal((10, 10))
    A, B = sp.csr_matrix(np.triu(d, 1)), sp.csr_matrix(np.tril(d, -1))
    check(R64F, A, B, OPN, OPN, 1.0, 1.0, spgeam(s, R64F, A, B, OPN, OPN, 1.0, 1.0), "disjoint")
    E = sp.csr_matrix((10, 10))
    check(R64F, A, E, OPN, OPN, 3.0, 1.0, spgeam(s, R64F, A, E, OPN, OPN, 3.0, 1.0), "empty B")
    S = rmat(30, 30, 0.1, np.float64)
    check(R64F, S, S, OPT, OPN, 0.5, 0.5, spgeam(s, R64F, S, S, OPT, OPN, 0.5, 0.5), "A^T + A")
    big_a, big_b = rmat(300, 200, 0.05, np.float32), rmat(300, 200, 0.05, np.float32)
    check(R32F, big_a, big_b, OPN, OPN, 1.0, 1.0, spgeam(s, R32F, big_a, big_b, OPN, OPN, 1.0, 1.0), "300 x 200")


@case
def refusals(s):
    l = s.l
    A, B = rmat(6, 6, 0.4, np.float64), rmat(6, 6, 0.4, np.float64)
    da = make_spmat(s, "csr", A, I32, 0, R64F)
    db = make_spmat(s, "csr", B, I32, 0, R64F)
    dcoo = make_spmat(s, "coo", B, I32, 0, R64F)
    g = c_void_p()
    s.ok(l.cusparseSpGEAM_createDescr(ctypes.byref(g)), "createDescr")
    _, one = scal(R64F, 1.0)
    # C in COO
    assert l.cusparseSpGEAM_nnz(s.h, OPN, OPN, one, da, one, db, dcoo, R64F, 0, g, None) == NOT_SUPPORTED
    rp = s.dev(np.zeros(7, np.int32))
    dc = c_void_p()
    s.ok(l.cusparseCreateCsr(ctypes.byref(dc), 6, 6, 0, rp, 0, 0, I32, I32, 0, R64F), "C")
    # SpGEAM before nnz
    assert l.cusparseSpGEAM(s.h, OPN, OPN, one, da, one, db, dc, R64F, 0, g, None) == INVALID
    # mixed compute type, a bad op
    assert l.cusparseSpGEAM_nnz(s.h, OPN, OPN, one, da, one, db, dc, R32F, 0, g, None) == NOT_SUPPORTED
    assert l.cusparseSpGEAM_nnz(s.h, 3, OPN, one, da, one, db, dc, R64F, 0, g, None) == INVALID
    # mismatched shapes
    dr = make_spmat(s, "csr", rmat(6, 5, 0.4, np.float64), I32, 0, R64F)
    assert l.cusparseSpGEAM_nnz(s.h, OPN, OPN, one, da, one, dr, dc, R64F, 0, g, None) == INVALID
    # the pattern changed since the nnz step
    s.ok(l.cusparseSpGEAM_nnz(s.h, OPN, OPN, one, da, one, db, dc, R64F, 0, g, None), "nnz")
    n = c_int64()
    x = c_int64()
    s.ok(l.cusparseSpMatGetSize(dc, ctypes.byref(x), ctypes.byref(x), ctypes.byref(n)), "size")
    s.ok(l.cusparseCsrSetPointers(dc, rp, s.dev(np.zeros(n.value, np.int32)), s.dev(np.zeros(n.value))), "set")
    db2 = make_spmat(s, "csr", rmat(6, 6, 0.6, np.float64), I32, 0, R64F)
    assert l.cusparseSpGEAM(s.h, OPN, OPN, one, da, one, db2, dc, R64F, 0, g, None) == INVALID
    s.ok(l.cusparseSpGEAM(s.h, OPN, OPN, one, da, one, db, dc, R64F, 0, g, None), "SpGEAM")
    for d in (da, db, dcoo, dc, dr, db2):
        l.cusparseDestroySpMat(d)
    l.cusparseSpGEAM_destroyDescr(g)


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
