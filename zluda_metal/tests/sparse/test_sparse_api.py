#!/usr/bin/env python3
"""ZLUDA's cuSPARSE (src/sparse.rs, src/sparse/extra.rs: MLIR kernels on the AGX backend) against scipy.sparse /
numpy, from the dreamy-clarke line (test_sparse.py has the larger sweep of the real SpMV / SpMM paths).

Each case builds random sparse matrices, calls the cusparse* generic API through ctypes and compares with
scipy's (float64 / complex128) result: max |got - want| / max |want| within 1e-5 (single) or 1e-12 (double).
Cases: SpMV and SpMM for CSR / CSC / COO, every op(A) (N, T, C), op(B), column- and row-major dense matrices,
32- and 64-bit indices, 0- and 1-based, all four value types, alpha / beta (beta = 0 ignores NaN in the output),
device pointer mode; SpVV, Axpby, Gather, Scatter; SparseToDense, DenseToSparse; Xcoo2csr, Xcsr2coo,
Csr2cscEx2; argument errors.

  test_sparse_api.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np
import scipy.sparse as sp

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_int, c_void_p, c_int64, c_size_t, u64 = ctypes.c_int, ctypes.c_void_p, ctypes.c_int64, ctypes.c_size_t, ctypes.c_uint64
R32F, R64F, C32F, C64F = 0, 1, 4, 5
I32, I64 = 2, 3
OPN, OPT, OPC = 0, 1, 2
COL, ROW = 1, 2
DT = {R32F: np.float32, R64F: np.float64, C32F: np.complex64, C64F: np.complex128}
rng = np.random.default_rng(3)
CASES = []


def case(f):
    CASES.append(f)
    return f


class Sparse:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = l = self.cu.l
        self.h = c_void_p()
        self.ok(l.cusparseCreate(ctypes.byref(self.h)), "cusparseCreate")
        l.cusparseCreateCsr.argtypes = [c_void_p, c_int64, c_int64, c_int64, u64, u64, u64, c_int, c_int, c_int, c_int]
        l.cusparseCreateCsc.argtypes = l.cusparseCreateCsr.argtypes
        l.cusparseCreateCoo.argtypes = [c_void_p, c_int64, c_int64, c_int64, u64, u64, u64, c_int, c_int, c_int]
        l.cusparseCreateDnVec.argtypes = [c_void_p, c_int64, u64, c_int]
        l.cusparseCreateDnMat.argtypes = [c_void_p, c_int64, c_int64, c_int64, u64, c_int, c_int]
        l.cusparseCreateSpVec.argtypes = [c_void_p, c_int64, c_int64, u64, u64, c_int, c_int, c_int]
        l.cusparseSpMV.argtypes = [c_void_p, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, c_int, c_int,
                                   c_void_p]
        l.cusparseSpMM.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, c_int,
                                   c_int, c_void_p]
        for f in ("cusparseDestroySpMat", "cusparseDestroyDnVec", "cusparseDestroyDnMat", "cusparseDestroySpVec"):
            getattr(l, f).argtypes = [c_void_p]
        l.cusparseXcoo2csr.argtypes = [c_void_p, u64, c_int, c_int, u64, c_int]
        l.cusparseXcsr2coo.argtypes = [c_void_p, u64, c_int, c_int, u64, c_int]
        l.cusparseCsr2cscEx2.argtypes = [c_void_p, c_int, c_int, c_int, u64, u64, u64, u64, u64, u64, c_int, c_int,
                                         c_int, c_int, c_void_p]

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def dev(self, a):
        return self.cu.alloc(np.ascontiguousarray(a).tobytes())

    def get(self, p, dtype, n):
        return np.frombuffer(self.cu.read(p, n * np.dtype(dtype).itemsize), dtype=dtype).copy()


def rmat(m, n, density, dtype):
    a = sp.random(m, n, density=density, format="csr", random_state=rng, dtype=np.float64)
    a.data = rng.standard_normal(a.nnz)
    if np.iscomplexobj(np.zeros(1, dtype)):
        a = a + 1j * sp.csr_matrix((rng.standard_normal(a.nnz), a.indices, a.indptr), shape=a.shape)
    a = a.astype(dtype)
    a.sort_indices()
    return a


def rvec(shape, dtype):
    x = rng.standard_normal(shape)
    if np.iscomplexobj(np.zeros(1, dtype)):
        x = x + 1j * rng.standard_normal(shape)
    return x.astype(dtype)


def rel(got, want):
    got, want = np.asarray(got, np.complex128), np.asarray(want, np.complex128)
    den = max(float(np.max(np.abs(want))) if want.size else 0.0, 1e-30)
    return float(np.max(np.abs(got - want)) / den) if got.size else 0.0


def tol(vt):
    return 1e-12 if vt in (R64F, C64F) else 2e-5


def scal(vt, v):
    """a host scalar of the value type"""
    a = np.array([v], dtype=DT[vt])
    return a, a.ctypes.data_as(c_void_p)


def make_spmat(s, fmt, a, it, base, vt):
    """a cusparseSpMatDescr of the scipy matrix a (format 'csr' / 'csc' / 'coo')"""
    idt = np.int32 if it == I32 else np.int64
    d = c_void_p()
    keep = []
    if fmt == "csr":
        a = a.tocsr()
        p, i, v = s.dev((a.indptr + base).astype(idt)), s.dev((a.indices + base).astype(idt)), s.dev(a.data)
        s.ok(s.l.cusparseCreateCsr(ctypes.byref(d), a.shape[0], a.shape[1], a.nnz, p, i, v, it, it, base, vt), "csr")
    elif fmt == "csc":
        a = a.tocsc()
        a.sort_indices()
        p, i, v = s.dev((a.indptr + base).astype(idt)), s.dev((a.indices + base).astype(idt)), s.dev(a.data)
        s.ok(s.l.cusparseCreateCsc(ctypes.byref(d), a.shape[0], a.shape[1], a.nnz, p, i, v, it, it, base, vt), "csc")
    else:
        a = a.tocoo()
        # unsorted COO: a permutation of the entries
        perm = rng.permutation(a.nnz)
        r, c, v = (s.dev((a.row[perm] + base).astype(idt)), s.dev((a.col[perm] + base).astype(idt)),
                   s.dev(a.data[perm]))
        s.ok(s.l.cusparseCreateCoo(ctypes.byref(d), a.shape[0], a.shape[1], a.nnz, r, c, v, it, base, vt), "coo")
    keep.append(d)
    return d


def opmat(a, op):
    if op == OPN:
        return a
    if op == OPT:
        return a.T
    return a.conj().T


def spmv_case(s, fmt, vt, it, base, op, m, n, alpha=1.5, beta=-0.5, nan_y=False, density=0.2, a=None):
    dt = DT[vt]
    a = rmat(m, n, density, dt) if a is None else a.astype(dt)
    rows, cols = (m, n) if op == OPN else (n, m)
    x = rvec(cols, dt)
    y = rvec(rows, dt)
    if nan_y:
        y[:] = np.nan
    A = make_spmat(s, fmt, a, it, base, vt)
    px, py = s.dev(x), s.dev(y)
    dx, dy = c_void_p(), c_void_p()
    s.ok(s.l.cusparseCreateDnVec(ctypes.byref(dx), cols, px, vt), "dnvec")
    s.ok(s.l.cusparseCreateDnVec(ctypes.byref(dy), rows, py, vt), "dnvec")
    al, alp = scal(vt, alpha)
    be, bep = scal(vt, beta)
    s.ok(s.l.cusparseSpMV(s.h, op, alp, A, dx, bep, dy, vt, 0, None), "cusparseSpMV")
    got = s.get(py, dt, rows)
    want = alpha * (opmat(a.astype(np.complex128), op) @ x.astype(np.complex128))
    if beta != 0:
        want = want + beta * y
    for o in (A,):
        s.l.cusparseDestroySpMat(o)
    s.l.cusparseDestroyDnVec(dx)
    s.l.cusparseDestroyDnVec(dy)
    e = rel(got, want)
    assert e < tol(vt), "%s %s op %d: relative error %g" % (fmt, dt.__name__, op, e)


@case
def spmv_formats_ops(s):
    for fmt in ("csr", "csc", "coo"):
        for op in (OPN, OPT):
            spmv_case(s, fmt, R32F, I32, 0, op, 37, 23)
    spmv_case(s, "csr", R32F, I32, 0, OPN, 300, 400)


@case
def spmv_types(s):
    for vt in (R32F, R64F, C32F, C64F):
        for op in (OPN, OPT, OPC):
            spmv_case(s, "csr", vt, I32, 0, op, 20, 31)
    spmv_case(s, "coo", C64F, I64, 1, OPC, 15, 9)


@case
def spmv_indices(s):
    spmv_case(s, "csr", R64F, I64, 0, OPN, 40, 40)
    spmv_case(s, "csr", R32F, I32, 1, OPN, 40, 40)
    spmv_case(s, "csc", R32F, I64, 1, OPT, 25, 33)
    spmv_case(s, "coo", R32F, I32, 1, OPN, 25, 33)


@case
def spmv_transpose_repeat(s):
    """op(A) = T of a CSR matrix and N of a CSC one sort the entries by column: a dense row and a dense column among
    sparse ones, 64-bit 1-based indices; the result is the same bits on every call"""
    a = rmat(700, 300, 0.01, np.float32).tolil()
    a[5, :] = rng.standard_normal(300).astype(np.float32)
    a[:, 7] = rng.standard_normal((700, 1)).astype(np.float32)
    a = a.tocsr()
    x = rvec(700, np.float32)
    want = a.T.astype(np.float64) @ x.astype(np.float64)
    for fmt, op, aa in (("csr", OPT, a), ("csc", OPN, a.T.tocsr())):
        A = make_spmat(s, fmt, aa, I64, 1, R32F)
        rows, cols = (300, 700)
        px, py = s.dev(x), s.dev(np.zeros(rows, np.float32))
        dx, dy = c_void_p(), c_void_p()
        s.ok(s.l.cusparseCreateDnVec(ctypes.byref(dx), cols, px, R32F), "dnvec")
        s.ok(s.l.cusparseCreateDnVec(ctypes.byref(dy), rows, py, R32F), "dnvec")
        _, alp = scal(R32F, 1.0)
        _, bep = scal(R32F, 0.0)
        got = []
        for _ in range(3):
            s.ok(s.l.cusparseSpMV(s.h, op, alp, A, dx, bep, dy, R32F, 0, None), "cusparseSpMV")
            got.append(s.get(py, np.float32, rows).copy())
        s.l.cusparseDestroySpMat(A)
        s.l.cusparseDestroyDnVec(dx)
        s.l.cusparseDestroyDnVec(dy)
        assert all(np.array_equal(got[0], g) for g in got[1:]), fmt
        e = rel(got[0], want)
        assert e < tol(R32F), "%s: relative error %g" % (fmt, e)


@case
def spmv_beta_zero(s):
    spmv_case(s, "csr", R32F, I32, 0, OPN, 30, 30, alpha=2.0, beta=0.0, nan_y=True)


@case
def spmv_device_pointers(s):
    vt, dt = R32F, np.float32
    a = rmat(20, 20, 0.3, dt)
    x, y = rvec(20, dt), rvec(20, dt)
    A = make_spmat(s, "csr", a, I32, 0, vt)
    px, py = s.dev(x), s.dev(y)
    dx, dy = c_void_p(), c_void_p()
    s.ok(s.l.cusparseCreateDnVec(ctypes.byref(dx), 20, px, vt), "dnvec")
    s.ok(s.l.cusparseCreateDnVec(ctypes.byref(dy), 20, py, vt), "dnvec")
    pa, pb = s.dev(np.array([3.0], dt)), s.dev(np.array([1.0], dt))
    s.ok(s.l.cusparseSetPointerMode(s.h, 1), "pointer mode")
    try:
        s.ok(s.l.cusparseSpMV(s.h, OPN, c_void_p(pa), A, dx, c_void_p(pb), dy, vt, 0, None), "SpMV")
    finally:
        s.l.cusparseSetPointerMode(s.h, 0)
    got = s.get(py, dt, 20)
    assert rel(got, 3.0 * (a @ x) + y) < 2e-5


def spmm_case(s, fmt, vt, opa, opb, order_b, order_c, m, k, n, it=I32, base=0, density=0.25):
    dt = DT[vt]
    a = rmat(m, k, density, dt) if opa == OPN else rmat(k, m, density, dt)
    bshape = (k, n) if opb == OPN else (n, k)
    b = rvec(bshape, dt)
    c = rvec((m, n), dt)
    A = make_spmat(s, fmt, a, it, base, vt)

    def dn(mat, order):
        r, cc = mat.shape
        if order == COL:
            data, ld = np.asfortranarray(mat).T.copy(), r
        else:
            data, ld = np.ascontiguousarray(mat), cc
        p = s.dev(data)
        d = c_void_p()
        s.ok(s.l.cusparseCreateDnMat(ctypes.byref(d), r, cc, ld, p, vt, order), "dnmat")
        return d, p

    db, _ = dn(b, order_b)
    dc, pc = dn(c, order_c)
    al, alp = scal(vt, 0.75)
    be, bep = scal(vt, 0.5)
    s.ok(s.l.cusparseSpMM(s.h, opa, opb, alp, A, db, bep, dc, vt, 0, None), "cusparseSpMM")
    raw = s.get(pc, dt, m * n)
    got = raw.reshape(n, m).T if order_c == COL else raw.reshape(m, n)
    want = 0.75 * (opmat(a.astype(np.complex128), opa) @ opmat(b.astype(np.complex128), opb)) + 0.5 * c
    s.l.cusparseDestroySpMat(A)
    s.l.cusparseDestroyDnMat(db)
    s.l.cusparseDestroyDnMat(dc)
    e = rel(got, want)
    assert e < tol(vt), "SpMM %s %s opa %d opb %d: %g" % (fmt, dt.__name__, opa, opb, e)


@case
def spmm(s):
    for fmt in ("csr", "csc", "coo"):
        spmm_case(s, fmt, R32F, OPN, OPN, COL, COL, 30, 20, 7)
    spmm_case(s, "csr", R32F, OPT, OPN, COL, COL, 15, 25, 4)
    spmm_case(s, "csr", R32F, OPN, OPT, ROW, ROW, 12, 9, 5)
    spmm_case(s, "csr", R64F, OPN, OPN, ROW, COL, 10, 10, 10, it=I64, base=1)
    spmm_case(s, "csr", C32F, OPC, OPC, COL, ROW, 8, 6, 3)
    spmm_case(s, "coo", C64F, OPT, OPN, COL, COL, 9, 7, 2)


@case
def random_products(s):
    """SpMV and SpMM on random draws of format, value and index type, base, ops, dense orders and shape (1 to 90
    rows or columns, densities from empty to dense)"""
    g = np.random.default_rng(11)
    for t in range(40):
        fmt = ("csr", "csc", "coo")[g.integers(3)]
        vt = (R32F, R64F, C32F, C64F)[g.integers(4)]
        it, base = (I32, I64)[g.integers(2)], int(g.integers(2))
        m, n = (int(v) for v in g.integers(1, 91, 2))
        density = (0.0, 0.02, 0.1, 0.5, 1.0)[g.integers(5)]
        if t % 2 == 0:
            spmv_case(s, fmt, vt, it, base, (OPN, OPT, OPC)[g.integers(3)], m, n, density=density)
        else:
            spmm_case(s, fmt, vt, (OPN, OPT, OPC)[g.integers(3)], (OPN, OPT, OPC)[g.integers(3)],
                      (COL, ROW)[g.integers(2)], (COL, ROW)[g.integers(2)], m, n, int(g.integers(1, 9)), it=it,
                      base=base, density=density)


def spvec(s, vt, it, base, size, nnz):
    dt = DT[vt]
    ind = np.sort(rng.choice(size, nnz, replace=False))
    vals = rvec(nnz, dt)
    pi = s.dev((ind + base).astype(np.int32 if it == I32 else np.int64))
    pv = s.dev(vals)
    d = c_void_p()
    s.ok(s.l.cusparseCreateSpVec(ctypes.byref(d), size, nnz, pi, pv, it, base, vt), "spvec")
    return d, ind, vals, pv


def dnvec(s, x, vt):
    p = s.dev(x)
    d = c_void_p()
    s.ok(s.l.cusparseCreateDnVec(ctypes.byref(d), len(x), p, vt), "dnvec")
    return d, p


@case
def sparse_vectors(s):
    for vt, it, base in ((R32F, I32, 0), (R64F, I64, 1), (C32F, I32, 1), (C64F, I64, 0)):
        dt = DT[vt]
        size, nnz = 50, 13
        X, ind, vals, pv = spvec(s, vt, it, base, size, nnz)
        y = rvec(size, dt)
        Y, py = dnvec(s, y, vt)
        # Axpby: y = alpha x + beta y
        al, alp = scal(vt, 2.0)
        be, bep = scal(vt, -1.0)
        s.l.cusparseAxpby.argtypes = [c_void_p, c_void_p, c_void_p, c_void_p, c_void_p]
        s.ok(s.l.cusparseAxpby(s.h, alp, X, bep, Y), "Axpby")
        want = -1.0 * y.astype(np.complex128)
        want[ind] += 2.0 * vals
        assert rel(s.get(py, dt, size), want) < tol(vt), "Axpby"
        y2 = s.get(py, dt, size)
        # Gather: x = y[ind]
        s.l.cusparseGather.argtypes = [c_void_p, c_void_p, c_void_p]
        s.ok(s.l.cusparseGather(s.h, Y, X), "Gather")
        assert np.array_equal(s.get(pv, dt, nnz), y2[ind]), "Gather"
        # Scatter: y[ind] = x (after changing x)
        newx = rvec(nnz, dt)
        s.cu.cuMemcpyHtoD_v2(pv, newx.tobytes(), newx.nbytes)
        s.l.cusparseScatter.argtypes = [c_void_p, c_void_p, c_void_p]
        s.ok(s.l.cusparseScatter(s.h, X, Y), "Scatter")
        y3 = y2.copy()
        y3[ind] = newx
        assert np.array_equal(s.get(py, dt, size), y3), "Scatter"
        # SpVV: x . y (conjugated for op C)
        for op in ((OPN, OPC) if vt in (C32F, C64F) else (OPN,)):
            res = np.zeros(1, dt)
            s.l.cusparseSpVV.argtypes = [c_void_p, c_int, c_void_p, c_void_p, c_void_p, c_int, c_void_p]
            s.ok(s.l.cusparseSpVV(s.h, op, X, Y, res.ctypes.data_as(c_void_p), vt, None), "SpVV")
            xv = newx.astype(np.complex128)
            if op == OPC:
                xv = xv.conj()
            want = np.sum(xv * y3[ind])
            assert rel(res, [want]) < tol(vt), "SpVV"
        s.l.cusparseDestroySpVec(X)
        s.l.cusparseDestroyDnVec(Y)


@case
def sparse_to_dense(s):
    for fmt, vt, order in (("csr", R32F, COL), ("coo", R64F, ROW), ("csc", C32F, COL)):
        dt = DT[vt]
        a = rmat(13, 17, 0.2, dt)
        A = make_spmat(s, fmt, a, I32, 0, vt)
        dense = np.full((13, 17), np.nan, dt)
        if order == COL:
            data, ld = dense.T.copy(), 13
        else:
            data, ld = dense.copy(), 17
        p = s.dev(data)
        D = c_void_p()
        s.ok(s.l.cusparseCreateDnMat(ctypes.byref(D), 13, 17, ld, p, vt, order), "dnmat")
        s.l.cusparseSparseToDense.argtypes = [c_void_p, c_void_p, c_void_p, c_int, c_void_p]
        s.ok(s.l.cusparseSparseToDense(s.h, A, D, 0, None), "SparseToDense")
        raw = s.get(p, dt, 13 * 17)
        got = raw.reshape(17, 13).T if order == COL else raw.reshape(13, 17)
        assert np.array_equal(got, a.toarray()), fmt
        s.l.cusparseDestroySpMat(A)
        s.l.cusparseDestroyDnMat(D)


@case
def dense_to_sparse(s):
    for vt, it, base in ((R32F, I32, 0), (C64F, I64, 1)):
        dt = DT[vt]
        a = rmat(11, 9, 0.3, dt)
        dense = a.toarray()
        p = s.dev(dense.T.copy())
        D = c_void_p()
        s.ok(s.l.cusparseCreateDnMat(ctypes.byref(D), 11, 9, 11, p, vt, COL), "dnmat")
        idt = np.int32 if it == I32 else np.int64
        prow = s.dev(np.zeros(12, idt))
        S = c_void_p()
        s.ok(s.l.cusparseCreateCsr(ctypes.byref(S), 11, 9, 0, prow, 0, 0, it, it, base, vt), "csr")
        for f in ("cusparseDenseToSparse_analysis", "cusparseDenseToSparse_convert"):
            getattr(s.l, f).argtypes = [c_void_p, c_void_p, c_void_p, c_int, c_void_p]
        s.ok(s.l.cusparseDenseToSparse_analysis(s.h, D, S, 0, None), "analysis")
        r, c, nnz = c_int64(), c_int64(), c_int64()
        s.l.cusparseSpMatGetSize.argtypes = [c_void_p, c_void_p, c_void_p, c_void_p]
        s.ok(s.l.cusparseSpMatGetSize(S, ctypes.byref(r), ctypes.byref(c), ctypes.byref(nnz)), "size")
        assert nnz.value == a.nnz, (nnz.value, a.nnz)
        pc, pv = s.dev(np.zeros(a.nnz, idt)), s.dev(np.zeros(a.nnz, dt))
        s.l.cusparseCsrSetPointers.argtypes = [c_void_p, u64, u64, u64]
        s.ok(s.l.cusparseCsrSetPointers(S, prow, pc, pv), "set pointers")
        s.ok(s.l.cusparseDenseToSparse_convert(s.h, D, S, 0, None), "convert")
        assert np.array_equal(s.get(prow, idt, 12), a.indptr + base)
        assert np.array_equal(s.get(pc, idt, a.nnz), a.indices + base)
        assert np.array_equal(s.get(pv, dt, a.nnz), a.data)
        s.l.cusparseDestroySpMat(S)
        s.l.cusparseDestroyDnMat(D)


@case
def dense_to_sparse_csc_coo(s):
    """DenseToSparse into CSC (the CSR of the transpose) and COO (rows in order), column- and row-major dense, 32- and
    64-bit indices, bases 0 and 1"""
    for f in ("cusparseDenseToSparse_analysis", "cusparseDenseToSparse_convert"):
        getattr(s.l, f).argtypes = [c_void_p, c_void_p, c_void_p, c_int, c_void_p]
    s.l.cusparseSpMatGetSize.argtypes = [c_void_p, c_void_p, c_void_p, c_void_p]
    s.l.cusparseCscSetPointers.argtypes = [c_void_p, u64, u64, u64]
    s.l.cusparseCooSetPointers.argtypes = [c_void_p, u64, u64, u64]
    for fmt, vt, it, base, order in (("csc", R32F, I32, 0, COL), ("csc", C64F, I64, 1, ROW), ("coo", R64F, I32, 1, COL),
                                     ("coo", C32F, I64, 0, ROW), ("csc", R64F, I32, 0, COL), ("coo", R32F, I32, 0, ROW)):
        dt = DT[vt]
        m, n = 14, 10
        a = rmat(m, n, 0.3, dt)
        dense = a.toarray()
        p = s.dev(dense.T.copy() if order == COL else dense.copy())
        D = c_void_p()
        s.ok(s.l.cusparseCreateDnMat(ctypes.byref(D), m, n, m if order == COL else n, p, vt, order), "dnmat")
        idt = np.int32 if it == I32 else np.int64
        S = c_void_p()
        if fmt == "csc":
            pptr = s.dev(np.zeros(n + 1, idt))
            s.ok(s.l.cusparseCreateCsc(ctypes.byref(S), m, n, 0, pptr, 0, 0, it, it, base, vt), "csc")
        else:
            s.ok(s.l.cusparseCreateCoo(ctypes.byref(S), m, n, 0, 0, 0, 0, it, base, vt), "coo")
        s.ok(s.l.cusparseDenseToSparse_analysis(s.h, D, S, 0, None), "analysis")
        r, c, nnz = c_int64(), c_int64(), c_int64()
        s.ok(s.l.cusparseSpMatGetSize(S, ctypes.byref(r), ctypes.byref(c), ctypes.byref(nnz)), "size")
        assert nnz.value == a.nnz, (fmt, nnz.value, a.nnz)
        pi, pv = s.dev(np.zeros(a.nnz, idt)), s.dev(np.zeros(a.nnz, dt))
        if fmt == "csc":
            s.ok(s.l.cusparseCscSetPointers(S, pptr, pi, pv), "set pointers")
        else:
            pr = s.dev(np.zeros(a.nnz, idt))
            s.ok(s.l.cusparseCooSetPointers(S, pr, pi, pv), "set pointers")
        s.ok(s.l.cusparseDenseToSparse_convert(s.h, D, S, 0, None), "convert")
        if fmt == "csc":
            ac = a.tocsc()
            ac.sort_indices()
            assert np.array_equal(s.get(pptr, idt, n + 1), ac.indptr + base), fmt
            assert np.array_equal(s.get(pi, idt, a.nnz), ac.indices + base), fmt
            assert np.array_equal(s.get(pv, dt, a.nnz), ac.data), fmt
        else:
            ar = a.tocsr()
            ar.sort_indices()
            co = ar.tocoo()
            assert np.array_equal(s.get(pr, idt, a.nnz), co.row + base), fmt
            assert np.array_equal(s.get(pi, idt, a.nnz), co.col + base), fmt
            assert np.array_equal(s.get(pv, dt, a.nnz), co.data), fmt
        s.l.cusparseDestroySpMat(S)
        s.l.cusparseDestroyDnMat(D)


@case
def conversions(s):
    a = rmat(20, 15, 0.25, np.float32)
    for base in (0, 1):
        coo = a.tocoo()
        prows = s.dev((coo.row + base).astype(np.int32))
        pptr = s.dev(np.zeros(21, np.int32))
        s.ok(s.l.cusparseXcoo2csr(s.h, prows, a.nnz, 20, pptr, base), "Xcoo2csr")
        assert np.array_equal(s.get(pptr, np.int32, 21), a.indptr + base)
        pr2 = s.dev(np.zeros(a.nnz, np.int32))
        s.ok(s.l.cusparseXcsr2coo(s.h, pptr, a.nnz, 20, pr2, base), "Xcsr2coo")
        assert np.array_equal(s.get(pr2, np.int32, a.nnz), coo.row + base)
        # Csr2cscEx2
        pp = s.dev((a.indptr + base).astype(np.int32))
        pi = s.dev((a.indices + base).astype(np.int32))
        pv = s.dev(a.data)
        cv, cp, ci = s.dev(np.zeros(a.nnz, np.float32)), s.dev(np.zeros(16, np.int32)), s.dev(np.zeros(a.nnz, np.int32))
        s.ok(s.l.cusparseCsr2cscEx2(s.h, 20, 15, a.nnz, pv, pp, pi, cv, cp, ci, R32F, 1, base, 1, None), "csr2csc")
        csc = a.tocsc()
        csc.sort_indices()
        assert np.array_equal(s.get(cp, np.int32, 16), csc.indptr + base)
        assert np.array_equal(s.get(ci, np.int32, a.nnz), csc.indices + base)
        assert np.array_equal(s.get(cv, np.float32, a.nnz), csc.data)


@case
def transpose_sizes(s):
    """Csr2cscEx2 counts and scans the column pointers: column counts around the scan's SIMD-group (32) and block
    (1024) sizes, one row, an empty matrix and one dense column"""
    for m, n, d in ((1, 50, 0.5), (5, 1, 0.5), (7, 31, 0.3), (7, 32, 0.3), (7, 33, 0.3), (3, 1023, 0.2), (3, 1024, 0.2),
                    (3, 1025, 0.2), (4, 2049, 0.1), (2, 5000, 0.05), (6, 40, 0.0), (300, 3, 1.0)):
        a = rmat(m, n, d, np.float32)
        nnz = a.nnz
        pp = s.dev(a.indptr.astype(np.int32))
        pi = s.dev(a.indices.astype(np.int32) if nnz else np.zeros(1, np.int32))
        pv = s.dev(a.data if nnz else np.zeros(1, np.float32))
        k = max(nnz, 1)
        cv, cp, ci = s.dev(np.zeros(k, np.float32)), s.dev(np.zeros(n + 1, np.int32)), s.dev(np.zeros(k, np.int32))
        s.ok(s.l.cusparseCsr2cscEx2(s.h, m, n, nnz, pv, pp, pi, cv, cp, ci, R32F, 1, 0, 1, None), "csr2csc %dx%d" % (m, n))
        csc = a.tocsc()
        csc.sort_indices()
        assert np.array_equal(s.get(cp, np.int32, n + 1), csc.indptr), (m, n)
        if nnz:
            assert np.array_equal(s.get(ci, np.int32, nnz), csc.indices), (m, n)
            assert np.array_equal(s.get(cv, np.float32, nnz), csc.data), (m, n)


@case
def transpose_types(s):
    """Csr2cscEx2 with f64 and complex values (8- and 16-byte entries), the pattern only (action 0: the values are
    not written), 1-based, nnz = 0 (all column pointers at the base)"""
    a0 = rmat(37, 29, 0.2, np.float64)
    csc0 = a0.tocsc()
    csc0.sort_indices()
    for vt, base, action in ((R64F, 1, 1), (C32F, 0, 1), (C64F, 1, 1), (C64F, 0, 0)):
        a = a0.astype(DT[vt])
        if vt in (C32F, C64F):
            a.data = a.data + 1j * rng.standard_normal(a.nnz)
        csc = a.tocsc()
        csc.sort_indices()
        pp, pi = s.dev((a.indptr + base).astype(np.int32)), s.dev((a.indices + base).astype(np.int32))
        pv = s.dev(a.data.astype(DT[vt]))
        marker = np.full(a.nnz, 7, DT[vt])
        cv, cp, ci = s.dev(marker), s.dev(np.zeros(30, np.int32)), s.dev(np.zeros(a.nnz, np.int32))
        s.ok(s.l.cusparseCsr2cscEx2(s.h, 37, 29, a.nnz, pv, pp, pi, cv, cp, ci, vt, action, base, 1, None),
             "csr2csc vt %d" % vt)
        assert np.array_equal(s.get(cp, np.int32, 30), csc0.indptr + base), vt
        assert np.array_equal(s.get(ci, np.int32, a.nnz), csc0.indices + base), vt
        want = csc.data.astype(DT[vt]) if action else marker
        assert np.array_equal(s.get(cv, DT[vt], a.nnz), want), vt
    for base in (0, 1):
        cp = s.dev(np.full(9, 99, np.int32))
        s.ok(s.l.cusparseCsr2cscEx2(s.h, 5, 8, 0, 0, s.dev(np.full(6, base, np.int32)), 0, 0, cp, 0, R32F, 1, base,
                                    1, None), "csr2csc nnz 0")
        assert np.array_equal(s.get(cp, np.int32, 9), np.full(9, base)), base


@case
def errors(s):
    d = c_void_p()
    assert s.l.cusparseCreateDnMat(ctypes.byref(d), 10, 10, 5, 0, R32F, COL) == 3  # ld < rows
    assert s.l.cusparseCreateSpVec(ctypes.byref(d), 5, 6, 0, 0, I32, 0, R32F) == 3  # nnz > size
    # SpMV with mismatched sizes
    a = rmat(5, 4, 0.5, np.float32)
    A = make_spmat(s, "csr", a, I32, 0, R32F)
    X, _ = dnvec(s, np.zeros(5, np.float32), R32F)
    Y, _ = dnvec(s, np.zeros(5, np.float32), R32F)
    al, alp = scal(R32F, 1.0)
    assert s.l.cusparseSpMV(s.h, OPN, alp, A, X, alp, Y, R32F, 0, None) == 3
    # compute type other than the value type
    X2, _ = dnvec(s, np.zeros(4, np.float32), R32F)
    assert s.l.cusparseSpMV(s.h, OPN, alp, A, X2, alp, Y, R64F, 0, None) == 10
    v = c_int()
    s.ok(s.l.cusparseGetVersion(s.h, ctypes.byref(v)), "version")
    s.l.cusparseGetErrorName.restype = ctypes.c_char_p
    assert s.l.cusparseGetErrorName(3) == b"CUSPARSE_STATUS_INVALID_VALUE"


@case
def degenerate_shapes(s):
    """empty matrices, no entries, one row / column, a dense row (longer than a SIMD group's sweep)"""
    for fmt in ("csr", "csc", "coo"):
        for (m, n) in ((1, 1), (1, 50), (50, 1), (7, 9)):
            spmv_case(s, fmt, R32F, I32, 0, OPN, m, n, density=0.0)
            spmv_case(s, fmt, R32F, I32, 0, OPT, m, n, density=1.0)
    heavy = sp.lil_matrix((40, 3000))
    heavy[5, :] = rng.standard_normal(3000)
    heavy[30, ::7] = rng.standard_normal(len(range(0, 3000, 7)))
    heavy = heavy.tocsr()
    for op in (OPN, OPT):
        for fmt in ("csr", "coo"):
            spmv_case(s, fmt, R64F, I32, 0, op, 40, 3000, a=heavy)
    spmm_case(s, "csr", R32F, OPN, OPN, COL, COL, 9, 11, 3, density=0.0)
    spmm_case(s, "coo", R32F, OPN, OPN, COL, ROW, 1, 40, 2, density=1.0)


@case
def descriptors(s):
    """getters / setters of the generic API's descriptors, buffer sizes, handle state, legacy matrix descriptors"""
    l, P, I64p, Ip = s.l, ctypes.POINTER, ctypes.POINTER(c_int64), ctypes.POINTER(c_int)
    vt, dt = R32F, np.float32
    a = rmat(12, 9, 0.3, dt)
    idx = a.indptr.astype(np.int32), a.indices.astype(np.int32)
    pp, pi, pv = s.dev(idx[0]), s.dev(idx[1]), s.dev(a.data)
    for create in ("cusparseCreateCsr", "cusparseCreateConstCsr"):
        A = c_void_p()
        getattr(l, create).argtypes = l.cusparseCreateCsr.argtypes
        s.ok(getattr(l, create)(ctypes.byref(A), 12, 9, a.nnz, pp, pi, pv, I32, I32, 1, vt), create)
        rows, cols, nnz = c_int64(), c_int64(), c_int64()
        p0, p1, p2 = c_void_p(), c_void_p(), c_void_p()
        t0, t1, base, v = c_int(), c_int(), c_int(), c_int()
        s.ok(l.cusparseCsrGet(A, ctypes.byref(rows), ctypes.byref(cols), ctypes.byref(nnz), ctypes.byref(p0),
                              ctypes.byref(p1), ctypes.byref(p2), ctypes.byref(t0), ctypes.byref(t1),
                              ctypes.byref(base), ctypes.byref(v)), "CsrGet")
        assert (rows.value, cols.value, nnz.value) == (12, 9, a.nnz)
        assert (p0.value, p1.value, p2.value) == (pp, pi, pv)
        assert (t0.value, t1.value, base.value, v.value) == (I32, I32, 1, vt)
        f = c_int()
        s.ok(l.cusparseSpMatGetFormat(A, ctypes.byref(f)), "GetFormat")
        assert f.value == 1, f.value
        s.ok(l.cusparseSpMatGetIndexBase(A, ctypes.byref(base)), "GetIndexBase")
        assert base.value == 1
        s.ok(l.cusparseSpMatGetValues(A, ctypes.byref(p2)), "GetValues")
        assert p2.value == pv
        # attributes: fill mode (0) and diagonal type (1) round trip
        for attr, val in ((0, 1), (1, 1), (0, 0)):
            x = c_int(val)
            l.cusparseSpMatSetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t]
            l.cusparseSpMatGetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t]
            s.ok(l.cusparseSpMatSetAttribute(A, attr, ctypes.byref(x), 4), "SetAttribute")
            y = c_int(-1)
            s.ok(l.cusparseSpMatGetAttribute(A, attr, ctypes.byref(y), 4), "GetAttribute")
            assert y.value == val
        assert l.cusparseSpMatGetAttribute(A, 7, ctypes.byref(c_int()), 4) != 0
        l.cusparseDestroySpMat(A)

    # SetValues / CsrSetPointers: SpMV uses the new arrays
    A = make_spmat(s, "csr", a, I32, 0, vt)
    x = rvec(9, dt)
    dx, px = dnvec(s, x, vt)
    dy, py = dnvec(s, np.zeros(12, dt), vt)
    al, alp = scal(vt, 1.0)
    be, bep = scal(vt, 0.0)

    def spmv():
        s.ok(l.cusparseSpMV(s.h, OPN, alp, A, dx, bep, dy, vt, 0, None), "SpMV")
        return s.get(py, dt, 12)
    nv = rvec(a.nnz, dt)
    l.cusparseSpMatSetValues.argtypes = [c_void_p, u64]
    s.ok(l.cusparseSpMatSetValues(A, s.dev(nv)), "SetValues")
    b = a.copy()
    b.data = nv
    assert rel(spmv(), b @ x) < 2e-5, "SpMV after SetValues"
    # another pattern with as many entries (nnz is not one of the pointers)
    c = rmat(12, 9, 0.3, dt)
    assert c.nnz == a.nnz
    l.cusparseCsrSetPointers.argtypes = [c_void_p, u64, u64, u64]
    s.ok(l.cusparseCsrSetPointers(A, s.dev(c.indptr.astype(np.int32)), s.dev(c.indices.astype(np.int32)),
                                  s.dev(c.data)), "CsrSetPointers")
    assert rel(spmv(), c @ x) < 2e-5, "SpMV after CsrSetPointers"
    # buffer sizes: callable, and SpMV's (with and without preprocess) accepted with that buffer
    sz = c_size_t(12345)
    l.cusparseSpMV_bufferSize.argtypes = [c_void_p, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, c_int,
                                          c_int, P(c_size_t)]
    s.ok(l.cusparseSpMV_bufferSize(s.h, OPN, alp, A, dx, bep, dy, vt, 0, ctypes.byref(sz)), "SpMV_bufferSize")
    assert sz.value < 1 << 40
    buf = s.dev(np.zeros(max(sz.value, 8), np.uint8))
    l.cusparseSpMV_preprocess.argtypes = [c_void_p, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, c_int,
                                          c_int, u64]
    s.ok(l.cusparseSpMV_preprocess(s.h, OPN, alp, A, dx, bep, dy, vt, 0, buf), "SpMV_preprocess")
    s.ok(l.cusparseSpMatSetValues(A, s.dev(nv)), "SetValues")
    s.ok(l.cusparseCsrSetPointers(A, pp, pi, s.dev(nv)), "CsrSetPointers")
    assert rel(spmv(), b @ x) < 2e-5, "SpMV after CsrSetPointers (back)"

    # dense vector / matrix descriptors
    size, p0, v = c_int64(), c_void_p(), c_int()
    s.ok(l.cusparseDnVecGet(dx, ctypes.byref(size), ctypes.byref(p0), ctypes.byref(v)), "DnVecGet")
    assert (size.value, p0.value, v.value) == (9, px, vt)
    x2 = rvec(9, dt)
    l.cusparseDnVecSetValues.argtypes = [c_void_p, u64]
    s.ok(l.cusparseDnVecSetValues(dx, s.dev(x2)), "DnVecSetValues")
    s.ok(l.cusparseDnVecGetValues(dx, ctypes.byref(p0)), "DnVecGetValues")
    assert p0.value != px
    assert rel(spmv(), b @ x2) < 2e-5, "SpMV after DnVecSetValues"
    D = c_void_p()
    pd = s.dev(np.zeros(4 * 6, dt))
    s.ok(l.cusparseCreateDnMat(ctypes.byref(D), 3, 5, 4, pd, vt, COL), "dnmat")
    r, cc, ld, o = c_int64(), c_int64(), c_int64(), c_int()
    s.ok(l.cusparseDnMatGet(D, ctypes.byref(r), ctypes.byref(cc), ctypes.byref(ld), ctypes.byref(p0), ctypes.byref(v),
                            ctypes.byref(o)), "DnMatGet")
    assert (r.value, cc.value, ld.value, p0.value, v.value, o.value) == (3, 5, 4, pd, vt, COL)
    l.cusparseDnMatSetValues.argtypes = [c_void_p, u64]
    s.ok(l.cusparseDnMatSetValues(D, px), "DnMatSetValues")
    s.ok(l.cusparseDnMatGetValues(D, ctypes.byref(p0)), "DnMatGetValues")
    assert p0.value == px
    l.cusparseDestroyDnMat(D)

    # sparse vector descriptor
    X, ind, vals, pvv = spvec(s, R64F, I64, 1, 30, 7)
    nnz, it = c_int64(), c_int()
    p1 = c_void_p()
    s.ok(l.cusparseSpVecGet(X, ctypes.byref(size), ctypes.byref(nnz), ctypes.byref(p0), ctypes.byref(p1),
                            ctypes.byref(it), ctypes.byref(base), ctypes.byref(v)), "SpVecGet")
    assert (size.value, nnz.value, p1.value, it.value, base.value, v.value) == (30, 7, pvv, I64, 1, R64F)
    l.cusparseSpVecSetValues.argtypes = [c_void_p, u64]
    s.ok(l.cusparseSpVecSetValues(X, px), "SpVecSetValues")
    s.ok(l.cusparseSpVecGetValues(X, ctypes.byref(p1)), "SpVecGetValues")
    assert p1.value == px
    l.cusparseDestroySpVec(X)

    # COO / CSC descriptors
    co = a.tocoo()
    C = c_void_p()
    pr, pc, pv2 = s.dev(co.row.astype(np.int64)), s.dev(co.col.astype(np.int64)), s.dev(co.data)
    l.cusparseCreateConstCoo.argtypes = l.cusparseCreateCoo.argtypes
    s.ok(l.cusparseCreateConstCoo(ctypes.byref(C), 12, 9, co.nnz, pr, pc, pv2, I64, 0, vt), "CreateConstCoo")
    p2 = c_void_p()
    s.ok(l.cusparseCooGet(C, ctypes.byref(r), ctypes.byref(cc), ctypes.byref(nnz), ctypes.byref(p0), ctypes.byref(p1),
                          ctypes.byref(p2), ctypes.byref(it), ctypes.byref(base), ctypes.byref(v)), "CooGet")
    assert (r.value, cc.value, nnz.value, p0.value, p1.value, p2.value, it.value, base.value) == \
        (12, 9, co.nnz, pr, pc, pv2, I64, 0)
    s.ok(l.cusparseSpMatGetFormat(C, ctypes.byref(o)), "GetFormat")
    assert o.value == 3
    # new values through CooSetPointers
    l.cusparseCooSetPointers.argtypes = [c_void_p, u64, u64, u64]
    s.ok(l.cusparseCooSetPointers(C, pr, pc, s.dev(-co.data)), "CooSetPointers")
    A2, A = A, C
    assert rel(spmv(), -(a @ x2)) < 2e-5, "SpMV after CooSetPointers"
    A = A2
    l.cusparseDestroySpMat(C)
    cs = a.tocsc()
    cs.sort_indices()
    S = c_void_p()
    l.cusparseCreateConstCsc.argtypes = l.cusparseCreateCsc.argtypes
    s.ok(l.cusparseCreateConstCsc(ctypes.byref(S), 12, 9, cs.nnz, s.dev(cs.indptr.astype(np.int32)),
                                  s.dev(cs.indices.astype(np.int32)), s.dev(cs.data), I32, I32, 0, vt), "ConstCsc")
    s.ok(l.cusparseSpMatGetFormat(S, ctypes.byref(o)), "GetFormat")
    assert o.value == 2
    l.cusparseCscSetPointers.argtypes = [c_void_p, u64, u64, u64]
    s.ok(l.cusparseCscSetPointers(S, s.dev(cs.indptr.astype(np.int32)), s.dev(cs.indices.astype(np.int32)),
                                  s.dev(2 * cs.data)), "CscSetPointers")
    A2 = A
    A = S
    assert rel(spmv(), 2 * (a @ x2)) < 2e-5, "SpMV after CscSetPointers"
    A = A2
    l.cusparseDestroySpMat(S)
    l.cusparseCreateConstDnVec.argtypes = l.cusparseCreateDnVec.argtypes
    l.cusparseCreateConstDnMat.argtypes = l.cusparseCreateDnMat.argtypes
    l.cusparseCreateConstSpVec.argtypes = l.cusparseCreateSpVec.argtypes
    V, M, W = c_void_p(), c_void_p(), c_void_p()
    s.ok(l.cusparseCreateConstDnVec(ctypes.byref(V), 9, px, vt), "ConstDnVec")
    s.ok(l.cusparseCreateConstDnMat(ctypes.byref(M), 3, 3, 3, px, vt, ROW), "ConstDnMat")
    s.ok(l.cusparseCreateConstSpVec(ctypes.byref(W), 9, 2, pi, px, I32, 0, vt), "ConstSpVec")
    l.cusparseDestroyDnVec(V)
    l.cusparseDestroyDnMat(M)
    l.cusparseDestroySpVec(W)

    # other buffer sizes
    l.cusparseSpVV_bufferSize.argtypes = [c_void_p, c_int, c_void_p, c_void_p, c_void_p, c_int, P(c_size_t)]
    X, _, _, _ = spvec(s, vt, I32, 0, 9, 3)
    res = np.zeros(1, dt)
    s.ok(l.cusparseSpVV_bufferSize(s.h, OPN, X, dx, res.ctypes.data_as(c_void_p), vt, ctypes.byref(sz)), "SpVV_bs")
    l.cusparseDestroySpVec(X)
    Bm, Cm = c_void_p(), c_void_p()
    s.ok(l.cusparseCreateDnMat(ctypes.byref(Bm), 9, 2, 9, s.dev(rvec(18, dt)), vt, COL), "dnmat")
    pcm = s.dev(np.zeros(24, dt))
    s.ok(l.cusparseCreateDnMat(ctypes.byref(Cm), 12, 2, 12, pcm, vt, COL), "dnmat")
    l.cusparseSpMM_bufferSize.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p,
                                          c_int, c_int, P(c_size_t)]
    s.ok(l.cusparseSpMM_bufferSize(s.h, OPN, OPN, alp, A, Bm, bep, Cm, vt, 0, ctypes.byref(sz)), "SpMM_bs")
    l.cusparseSpMM_preprocess.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p,
                                          c_int, c_int, u64]
    s.ok(l.cusparseSpMM_preprocess(s.h, OPN, OPN, alp, A, Bm, bep, Cm, vt, 0, buf), "SpMM_preprocess")
    l.cusparseSparseToDense_bufferSize.argtypes = [c_void_p, c_void_p, c_void_p, c_int, P(c_size_t)]
    l.cusparseDenseToSparse_bufferSize.argtypes = [c_void_p, c_void_p, c_void_p, c_int, P(c_size_t)]
    s.ok(l.cusparseSparseToDense_bufferSize(s.h, A, Cm, 0, ctypes.byref(sz)), "S2D_bs")
    s.ok(l.cusparseDenseToSparse_bufferSize(s.h, Cm, A, 0, ctypes.byref(sz)), "D2S_bs")
    l.cusparseCsr2cscEx2_bufferSize.argtypes = [c_void_p, c_int, c_int, c_int, u64, u64, u64, u64, u64, u64, c_int,
                                                c_int, c_int, c_int, P(c_size_t)]
    s.ok(l.cusparseCsr2cscEx2_bufferSize(s.h, 12, 9, a.nnz, pv, pp, pi, pv, pp, pi, vt, 1, 0, 1, ctypes.byref(sz)),
         "Csr2cscEx2_bs")
    for o_ in (Bm, Cm):
        l.cusparseDestroyDnMat(o_)
    l.cusparseDestroySpMat(A)
    l.cusparseDestroyDnVec(dx)
    l.cusparseDestroyDnVec(dy)

    # handle state
    mode = c_int(-1)
    s.ok(l.cusparseGetPointerMode(s.h, ctypes.byref(mode)), "GetPointerMode")
    assert mode.value == 0
    st = c_void_p(1)
    s.ok(l.cusparseGetStream(s.h, ctypes.byref(st)), "GetStream")
    assert not st.value
    s.ok(l.cusparseSetStream(s.h, None), "SetStream")
    l.cusparseGetErrorString.restype = ctypes.c_char_p
    assert l.cusparseGetErrorString(0) and l.cusparseGetErrorString(3)
    ver = c_int()
    s.ok(l.cusparseGetProperty(0, ctypes.byref(ver)), "GetProperty")
    assert ver.value > 0
    assert l.cusparseGetProperty(9, ctypes.byref(ver)) != 0
    # legacy matrix descriptors
    md = c_void_p()
    s.ok(l.cusparseCreateMatDescr(ctypes.byref(md)), "CreateMatDescr")
    l.cusparseSetMatType.argtypes = l.cusparseSetMatIndexBase.argtypes = [c_void_p, c_int]
    l.cusparseSetMatFillMode.argtypes = l.cusparseSetMatDiagType.argtypes = [c_void_p, c_int]
    for f_, val in (("cusparseSetMatType", 0), ("cusparseSetMatIndexBase", 1), ("cusparseSetMatFillMode", 1),
                    ("cusparseSetMatDiagType", 1)):
        s.ok(getattr(l, f_)(md, val), f_)
    l.cusparseDestroyMatDescr.argtypes = [c_void_p]
    s.ok(l.cusparseDestroyMatDescr(md), "DestroyMatDescr")


@case
def random_sweep(s):
    """seeded random formats, types, index widths, bases, ops, shapes and densities"""
    r = np.random.default_rng(13)
    vts = (R32F, R64F, C32F, C64F)
    for _ in range(24):
        fmt = ("csr", "csc", "coo")[int(r.integers(0, 3))]
        vt = vts[int(r.integers(0, 4))]
        op = int(r.integers(0, 3)) if vt in (C32F, C64F) else int(r.integers(0, 2))
        m, n = int(r.integers(1, 120)), int(r.integers(1, 120))
        dens = float(r.choice([0.0, 0.01, 0.1, 0.5]))
        beta = float(r.choice([0.0, 1.0, -0.25]))
        spmv_case(s, fmt, vt, (I32, I64)[int(r.integers(0, 2))], int(r.integers(0, 2)), op, m, n, beta=beta,
                  density=dens)
    for _ in range(10):
        fmt = ("csr", "csc", "coo")[int(r.integers(0, 3))]
        vt = vts[int(r.integers(0, 4))]
        ops = (OPN, OPT, OPC) if vt in (C32F, C64F) else (OPN, OPT)
        spmm_case(s, fmt, vt, ops[int(r.integers(0, len(ops)))], ops[int(r.integers(0, len(ops)))],
                  (COL, ROW)[int(r.integers(0, 2))], (COL, ROW)[int(r.integers(0, 2))], int(r.integers(1, 40)),
                  int(r.integers(1, 40)), int(r.integers(1, 9)), density=float(r.choice([0.0, 0.05, 0.3])))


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
            npass += 1
            if a.v:
                print("PASS", c.__name__)
        except Exception as e:  # noqa: BLE001
            nfail += 1
            print("FAIL", c.__name__, e)
            if a.v:
                traceback.print_exc()
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
