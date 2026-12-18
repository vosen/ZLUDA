#!/usr/bin/env python3
"""ZLUDA's legacy cuSPARSE helpers (src/sparse/extra/legacy.rs) against numpy / scipy.sparse, s / d / c / z, both
index bases: Xcsrsort / Xcscsort / Xcoosort (sorted indices, the permutation carried along),
CreateIdentityPermutation, nnz (rows and columns, host and device pointer modes), nnz_compress + csr2csr_compress
(tol 0 and above), csrgeam2 (C = alpha A + beta B with Xcsrgeam2Nnz, mixed bases), gemvi (N / T / C, beta = 0 over
NaN), csrilu02 (ILU(0): (L U)(i, j) = A(i, j) on A's pattern, exact for a tridiagonal matrix; zeroPivot for a
missing and a zero diagonal; numericBoost) and csric02 (IC(0): (L L^H)(i, j) = A(i, j) on the lower pattern, exact
Cholesky for a tridiagonal matrix), the descriptor getters.

  test_sparse_legacy.py [--lib LIB] [-k SUBSTR] [-v]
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
from test_sparse_api import Sparse  # noqa: E402

c_int, c_void_p, c_size_t, c_double, c_float = ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_double, \
    ctypes.c_float
TYPES = (("S", np.float32, 2e-5), ("D", np.float64, 1e-12), ("C", np.complex64, 2e-5), ("Z", np.complex128, 1e-12))
rng = np.random.default_rng(11)
CASES = []
ZERO_PIVOT = 9


class C32(ctypes.Structure):
    _fields_ = [("re", c_float), ("im", c_float)]


class C64(ctypes.Structure):
    _fields_ = [("re", c_double), ("im", c_double)]


def case(f):
    CASES.append(f)
    return f


def cplx(dt):
    return np.issubdtype(dt, np.complexfloating)


def rvals(n, dt):
    v = rng.standard_normal(n)
    if cplx(dt):
        v = v + 1j * rng.standard_normal(n)
    return v.astype(dt)


def rcsr(m, n, density, dt):
    a = sp.random(m, n, density=density, format="csr", random_state=rng, dtype=np.float64)
    a = sp.csr_matrix((rvals(a.nnz, dt), a.indices, a.indptr), shape=(m, n))
    a.sort_indices()
    return a


def descr(s, base, ty=0):
    d = c_void_p()
    s.ok(s.l.cusparseCreateMatDescr(ctypes.byref(d)), "CreateMatDescr")
    s.ok(s.l.cusparseSetMatIndexBase(d, base), "SetMatIndexBase")
    s.ok(s.l.cusparseSetMatType(d, ty), "SetMatType")
    return d


def scalar(dt, v):
    return np.array([v], dt).ctypes.data_as(c_void_p), np.array([v], dt)


def near(got, want, tol, what):
    got, want = np.asarray(got, np.complex128), np.asarray(want, np.complex128)
    sc = max(1.0, float(np.max(np.abs(want))) if want.size else 1.0)
    err = float(np.max(np.abs(got - want))) if want.size else 0.0
    assert err <= tol * sc * 100, "%s: error %g (scale %g)" % (what, err, sc)


@case
def sorting(s):
    for base in (0, 1):
        d = descr(s, base)
        for m, n in ((1, 1), (7, 9), (40, 33)):
            a = rcsr(m, n, 0.3, np.float64)
            ind = a.indices.copy()
            for i in range(m):  # shuffle each row
                seg = ind[a.indptr[i]:a.indptr[i + 1]]
                rng.shuffle(seg)
            nnz = a.nnz
            pr, pc = s.dev((a.indptr + base).astype(np.int32)), s.dev((ind + base).astype(np.int32))
            pp = s.dev(np.zeros(max(nnz, 1), np.int32))
            s.ok(s.l.cusparseCreateIdentityPermutation(s.h, nnz, c_void_p(pp)), "identity")
            size = c_size_t()
            s.ok(s.l.cusparseXcsrsort_bufferSizeExt(s.h, m, n, nnz, c_void_p(pr), c_void_p(pc), ctypes.byref(size)),
                 "bufferSize")
            buf = s.cu.alloc(bytes(max(size.value, 1)))
            s.ok(s.l.cusparseXcsrsort(s.h, m, n, nnz, d, c_void_p(pr), c_void_p(pc), c_void_p(pp), c_void_p(buf)),
                 "Xcsrsort")
            got, p = s.get(pc, np.int32, nnz) - base, s.get(pp, np.int32, nnz)
            for i in range(m):
                lo, hi = a.indptr[i], a.indptr[i + 1]
                assert list(got[lo:hi]) == sorted(ind[lo:hi]), "csrsort row %d" % i
            assert np.array_equal(ind[p], got), "csrsort permutation"
            # the same as CSC (the transpose's structure)
            pc2, pp2 = s.dev((ind + base).astype(np.int32)), s.dev(np.arange(max(nnz, 1), dtype=np.int32))
            s.ok(s.l.cusparseXcscsort(s.h, n, m, nnz, d, c_void_p(pr), c_void_p(pc2), c_void_p(pp2), c_void_p(buf)),
                 "Xcscsort")
            assert np.array_equal(s.get(pc2, np.int32, nnz) - base, got), "cscsort"
            # COO by row and by column
            r = np.repeat(np.arange(m), np.diff(a.indptr))
            perm = rng.permutation(nnz)
            rr, cc = r[perm], ind[perm]
            for by_row in (True, False):
                prr, pcc = s.dev((rr + base).astype(np.int32)), s.dev((cc + base).astype(np.int32))
                pp3 = s.dev(np.arange(max(nnz, 1), dtype=np.int32))
                s.ok(s.l.cusparseXcoosort_bufferSizeExt(s.h, m, n, nnz, c_void_p(prr), c_void_p(pcc),
                                                        ctypes.byref(size)), "coo bufferSize")
                f = s.l.cusparseXcoosortByRow if by_row else s.l.cusparseXcoosortByColumn
                s.ok(f(s.h, m, n, nnz, c_void_p(prr), c_void_p(pcc), c_void_p(pp3), c_void_p(buf)), "Xcoosort")
                gr, gc, gp = s.get(prr, np.int32, nnz) - base, s.get(pcc, np.int32, nnz) - base, \
                    s.get(pp3, np.int32, nnz)
                keys = list(zip(gr, gc)) if by_row else list(zip(gc, gr))
                assert keys == sorted(keys), "coosort order (by row %s)" % by_row
                assert np.array_equal(rr[gp], gr) and np.array_equal(cc[gp], gc), "coosort permutation"
        s.l.cusparseDestroyMatDescr(d)


@case
def nnz_dense(s):
    for p, dt, _ in TYPES:
        for m, n in ((1, 1), (6, 4), (30, 17)):
            a = rvals(m * n, dt).reshape(m, n)
            a[rng.random((m, n)) < 0.6] = 0
            lda = m + 2
            buf = np.zeros((lda, n), dt)
            buf[:m] = a
            pa = s.dev(buf.T.copy())  # column-major
            d = descr(s, 0)
            for dirn in (0, 1):
                per = s.dev(np.zeros(max(m, n), np.int32))
                for mode in (0, 1):
                    s.ok(s.l.cusparseSetPointerMode(s.h, mode), "SetPointerMode")
                    if mode == 0:
                        tot = c_int(-1)
                        tp = ctypes.byref(tot)
                    else:
                        dtot = s.dev(np.array([-1], np.int32))
                        tp = c_void_p(dtot)
                    s.ok(getattr(s.l, "cusparse%snnz" % p)(s.h, dirn, m, n, d, c_void_p(pa), lda, c_void_p(per), tp),
                         "%snnz" % p)
                    total = tot.value if mode == 0 else int(s.get(dtot, np.int32, 1)[0])
                    want = (a != 0).sum(axis=1 - dirn)
                    assert np.array_equal(s.get(per, np.int32, len(want)), want), "%snnz dir %d" % (p, dirn)
                    assert total == want.sum(), "%snnz total" % p
            s.ok(s.l.cusparseSetPointerMode(s.h, 0), "SetPointerMode")
            s.l.cusparseDestroyMatDescr(d)


@case
def compress(s):
    for p, dt, tol in TYPES:
        for base in (0, 1):
            m, n = 25, 19
            a = rcsr(m, n, 0.4, dt)
            v = a.data.copy()
            v[rng.random(len(v)) < 0.3] = 0
            v[rng.random(len(v)) < 0.1] *= 0.01
            d = descr(s, base)
            for t in (0.0, 0.05):
                pv, pr, pc = s.dev(v), s.dev((a.indptr + base).astype(np.int32)), s.dev((a.indices + base).astype(np.int32))
                per, nc = s.dev(np.zeros(m, np.int32)), c_int()
                tv = {"S": c_float(t), "D": c_double(t), "C": C32(t, 0), "Z": C64(t, 0)}[p]
                f = getattr(s.l, "cusparse%snnz_compress" % p)
                f.argtypes = [c_void_p, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, type(tv)]
                s.ok(f(s.h, m, d, pv, pr, per, ctypes.byref(nc), tv), "%snnz_compress" % p)
                keep = np.abs(v.astype(np.complex128)) > t
                want_rows = [int(keep[a.indptr[i]:a.indptr[i + 1]].sum()) for i in range(m)]
                assert list(s.get(per, np.int32, m)) == want_rows and nc.value == sum(want_rows), \
                    "%snnz_compress tol %g" % (p, t)
                k = nc.value
                vc, cc, rc = s.dev(np.zeros(max(k, 1), dt)), s.dev(np.zeros(max(k, 1), np.int32)), \
                    s.dev(np.zeros(m + 1, np.int32))
                g = getattr(s.l, "cusparse%scsr2csr_compress" % p)
                g.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_int, c_void_p,
                              c_void_p, c_void_p, c_void_p, type(tv)]
                s.ok(g(s.h, m, n, d, pv, pc, pr, a.nnz, per, vc, cc, rc, tv), "%scsr2csr_compress" % p)
                want = sp.csr_matrix((np.where(keep, v, 0), a.indices, a.indptr), shape=(m, n))
                want.eliminate_zeros()
                got = sp.csr_matrix((s.get(vc, dt, k), s.get(cc, np.int32, k) - base, s.get(rc, np.int32, m + 1) - base),
                                    shape=(m, n))
                assert np.array_equal(got.indptr, want.indptr) and np.array_equal(got.indices, want.indices), \
                    "%scsr2csr_compress structure" % p
                near(got.data, want.data, tol, "%scsr2csr_compress values" % p)
            s.l.cusparseDestroyMatDescr(d)


@case
def geam2(s):
    for p, dt, tol in TYPES:
        for (ba, bb, bc) in ((0, 0, 0), (1, 0, 1), (0, 1, 1)):
            for m, n in ((1, 1), (9, 13), (40, 31)):
                a, b = rcsr(m, n, 0.25, dt), rcsr(m, n, 0.2, dt)
                al, be = (1.5 - 0.5j, -0.75 + 2j) if cplx(dt) else (1.5, -0.75)
                da, db, dc = descr(s, ba), descr(s, bb), descr(s, bc)
                args_a = (a.nnz, s.dev(a.data), s.dev((a.indptr + ba).astype(np.int32)),
                          s.dev((a.indices + ba).astype(np.int32)))
                args_b = (b.nnz, s.dev(b.data), s.dev((b.indptr + bb).astype(np.int32)),
                          s.dev((b.indices + bb).astype(np.int32)))
                rc = s.dev(np.zeros(m + 1, np.int32))
                tot = c_int()
                s.ok(s.l.cusparseXcsrgeam2Nnz(s.h, m, n, da, args_a[0], c_void_p(args_a[2]), c_void_p(args_a[3]), db,
                                              args_b[0], c_void_p(args_b[2]), c_void_p(args_b[3]), dc, c_void_p(rc),
                                              ctypes.byref(tot), None), "Xcsrgeam2Nnz")
                want = (al * a.astype(np.complex128) + be * b.astype(np.complex128)).tocsr()
                want.sort_indices()
                union = (abs(a) + abs(b)).tocsr()
                assert tot.value == union.nnz, "%scsrgeam2Nnz %d vs %d" % (p, tot.value, union.nnz)
                k = tot.value
                vc, cc = s.dev(np.zeros(max(k, 1), dt)), s.dev(np.zeros(max(k, 1), np.int32))
                pal, _ = scalar(dt, al)
                pbe, _ = scalar(dt, be)
                size = c_size_t()
                f = getattr(s.l, "cusparse%scsrgeam2_bufferSizeExt" % p)
                s.ok(f(s.h, m, n, pal, da, args_a[0], c_void_p(args_a[1]), c_void_p(args_a[2]), c_void_p(args_a[3]),
                       pbe, db, args_b[0], c_void_p(args_b[1]), c_void_p(args_b[2]), c_void_p(args_b[3]), dc,
                       c_void_p(vc), c_void_p(rc), c_void_p(cc), ctypes.byref(size)), "bufferSize")
                g = getattr(s.l, "cusparse%scsrgeam2" % p)
                s.ok(g(s.h, m, n, pal, da, args_a[0], c_void_p(args_a[1]), c_void_p(args_a[2]), c_void_p(args_a[3]),
                       pbe, db, args_b[0], c_void_p(args_b[1]), c_void_p(args_b[2]), c_void_p(args_b[3]), dc,
                       c_void_p(vc), c_void_p(rc), c_void_p(cc), None), "%scsrgeam2" % p)
                got = sp.csr_matrix((s.get(vc, dt, k), s.get(cc, np.int32, k) - bc, s.get(rc, np.int32, m + 1) - bc),
                                    shape=(m, n))
                assert np.array_equal(got.indptr, union.indptr) and np.array_equal(got.indices, union.indices), \
                    "%scsrgeam2 structure" % p
                near(got.toarray(), want.toarray(), tol, "%scsrgeam2 %dx%d bases %s" % (p, m, n, (ba, bb, bc)))
                for x in (da, db, dc):
                    s.l.cusparseDestroyMatDescr(x)


@case
def gemvi(s):
    for p, dt, tol in TYPES:
        for trans in (0, 1, 2):
            if trans == 2 and not cplx(dt):
                continue
            for base in (0, 1):
                for m, n in ((1, 1), (7, 5), (30, 41)):
                    a = rvals(m * n, dt).reshape(m, n)
                    lda = m + 1
                    buf = np.zeros((n, lda), dt)
                    buf[:, :m] = a.T
                    xl = n if trans == 0 else m
                    yl = m if trans == 0 else n
                    nnz = max(1, xl // 3)
                    xi = np.sort(rng.choice(xl, nnz, replace=False)).astype(np.int32)
                    xv = rvals(nnz, dt)
                    for beta in (0.0, 0.5):
                        y0 = rvals(yl, dt)
                        if beta == 0:
                            y0[:] = np.nan
                        py = s.dev(y0)
                        sz = c_int()
                        s.ok(getattr(s.l, "cusparse%sgemvi_bufferSize" % p)(s.h, trans, m, n, nnz, ctypes.byref(sz)),
                             "bufferSize")
                        pal, _ = scalar(dt, 1.25)
                        pbe, _ = scalar(dt, beta)
                        s.ok(getattr(s.l, "cusparse%sgemvi" % p)(s.h, trans, m, n, pal, c_void_p(s.dev(buf)), lda, nnz,
                                                                 c_void_p(s.dev(xv)), c_void_p(s.dev(xi + base)), pbe,
                                                                 c_void_p(py), base, None), "%sgemvi" % p)
                        x = np.zeros(xl, np.complex128)
                        x[xi] = xv
                        op = a if trans == 0 else (a.T if trans == 1 else a.conj().T)
                        want = 1.25 * op.astype(np.complex128) @ x + (beta * y0 if beta else 0)
                        near(s.get(py, dt, yl), want, tol * max(m, n), "%sgemvi trans %d %dx%d beta %g" % (
                            p, trans, m, n, beta))


def lower_upper(a):
    """L (unit lower) and U from an in-place ILU's values"""
    d = a.toarray()
    return np.tril(d, -1) + np.eye(a.shape[0]), np.triu(d)


def fact(s, p, kind, a, base, boost=None):
    """csrilu02 / csric02 on a (scipy CSR); returns (status of zeroPivot, position, factored values)"""
    m = a.shape[0]
    d = descr(s, base)
    info = c_void_p()
    name = "csrilu02" if kind == "ilu" else "csric02"
    s.ok(getattr(s.l, "cusparseCreate%sInfo" % name.capitalize())(ctypes.byref(info)), "CreateInfo")
    pv, pr, pc = s.dev(a.data), s.dev((a.indptr + base).astype(np.int32)), s.dev((a.indices + base).astype(np.int32))
    sz = c_int()
    s.ok(getattr(s.l, "cusparse%s%s_bufferSize" % (p, name))(s.h, m, a.nnz, d, c_void_p(pv), c_void_p(pr),
                                                             c_void_p(pc), info, ctypes.byref(sz)), "bufferSize")
    szx = c_size_t()
    s.ok(getattr(s.l, "cusparse%s%s_bufferSizeExt" % (p, name))(s.h, m, a.nnz, d, c_void_p(pv), c_void_p(pr),
                                                                c_void_p(pc), info, ctypes.byref(szx)), "bufferSizeExt")
    buf = s.cu.alloc(bytes(max(sz.value, 1)))
    s.ok(getattr(s.l, "cusparse%s%s_analysis" % (p, name))(s.h, m, a.nnz, d, c_void_p(pv), c_void_p(pr), c_void_p(pc),
                                                           info, 1, c_void_p(buf)), "analysis")
    pos = c_int()
    st_an = getattr(s.l, "cusparseX%s_zeroPivot" % name)(s.h, info, ctypes.byref(pos))
    pos_an = pos.value
    if boost is not None:
        tolv = c_double(boost[0])
        bv = np.array([boost[1]], a.dtype)
        s.ok(getattr(s.l, "cusparse%s%s_numericBoost" % (p, name))(s.h, info, 1, ctypes.byref(tolv),
                                                                   bv.ctypes.data_as(c_void_p)), "numericBoost")
    s.ok(getattr(s.l, "cusparse%s%s" % (p, name))(s.h, m, a.nnz, d, c_void_p(pv), c_void_p(pr), c_void_p(pc), info, 1,
                                                  c_void_p(buf)), name)
    st_f = getattr(s.l, "cusparseX%s_zeroPivot" % name)(s.h, info, ctypes.byref(pos))
    vals = s.get(pv, a.dtype, a.nnz)
    getattr(s.l, "cusparseDestroy%sInfo" % name.capitalize())(info)
    s.l.cusparseDestroyMatDescr(d)
    return (st_an, pos_an), (st_f, pos.value), sp.csr_matrix((vals, a.indices, a.indptr), shape=a.shape)


def dominant(m, density, dt, herm=False):
    a = rcsr(m, m, density, dt)
    if herm:
        a = (a + a.conj().T).tocsr()
    a = a + sp.diags(np.full(m, 4.0 * max(1, a.multiply(a.conj()).sum(axis=1).max() ** 0.5)), format="csr")
    a = sp.csr_matrix(a.astype(dt))
    a.sort_indices()
    return a


@case
def ilu0(s):
    for p, dt, tol in TYPES:
        for base in (0, 1):
            # ILU(0): L U agrees with A on A's pattern
            a = dominant(40, 0.1, dt)
            (sa, pa), (sf, pf), f = fact(s, p, "ilu", a, base)
            assert sa == 0 and pa == -1 and sf == 0 and pf == -1, "%scsrilu02 zero pivot %s" % (p, (sa, pa, sf, pf))
            L, U = lower_upper(f)
            lu = (L.astype(np.complex128) @ U.astype(np.complex128))
            mask = a.toarray() != 0
            near(lu[mask], a.toarray()[mask], tol * 40, "%scsrilu02 LU on the pattern" % p)
            # a tridiagonal matrix: ILU(0) is the LU factorization
            m = 12
            t = sp.diags([rvals(m - 1, dt), np.full(m, 5, dt) + rvals(m, dt), rvals(m - 1, dt)], [-1, 0, 1],
                         format="csr").astype(dt)
            t.sort_indices()
            _, _, f = fact(s, p, "ilu", t, base)
            L, U = lower_upper(f)
            near(L @ U, t.toarray(), tol * 10, "%scsrilu02 tridiagonal" % p)
        # a missing diagonal entry (row 3) and a zero pivot (row 5)
        m = 8
        dense = np.eye(m, dtype=dt) * 3 + np.eye(m, k=1, dtype=dt)
        dense[3, 3] = 0
        miss = sp.csr_matrix(dense)
        miss.eliminate_zeros()
        (sa, pa), (sf, pf), _ = fact(s, p, "ilu", miss, 1)
        assert sa == ZERO_PIVOT and pa == 4 and sf == ZERO_PIVOT and pf == 4, "%s missing diagonal: %s" % (
            p, (sa, pa, sf, pf))
        # the diagonal and the subdiagonal, U(5, 5) an explicit zero
        ip, ix, iv = [0], [], []
        for i in range(m):
            if i:
                ix.append(i - 1)
                iv.append(1)
            ix.append(i)
            iv.append(0 if i == 5 else 3)
            ip.append(len(ix))
        zp = sp.csr_matrix((np.array(iv, dt), np.array(ix), np.array(ip)), shape=(m, m))
        (sa, pa), (sf, pf), _ = fact(s, p, "ilu", zp, 0)
        assert sa == 0 and sf == ZERO_PIVOT and pf == 5, "%s zero pivot: %s" % (p, (sa, pa, sf, pf))
        # numericBoost replaces it
        (sa, pa), (sf, pf), f = fact(s, p, "ilu", zp, 0, boost=(1e-3, 7.0))
        assert sf == 0 and pf == -1, "%s boosted: %s" % (p, (sf, pf))
        assert abs(f.toarray()[5, 5] - 7.0) < 1e-6, "%s boost value %s" % (p, f.toarray()[5, 5])


@case
def ic0(s):
    for p, dt, tol in TYPES:
        for base in (0, 1):
            a = dominant(40, 0.08, dt, herm=True)
            (sa, pa), (sf, pf), f = fact(s, p, "ic", a, base)
            assert sa == 0 and pa == -1 and sf == 0 and pf == -1, "%scsric02 zero pivot %s" % (p, (sa, pa, sf, pf))
            full = f.toarray()
            L = np.tril(full)
            # the upper triangle unchanged
            assert np.array_equal(np.triu(full, 1), np.triu(a.toarray(), 1)), "%scsric02 changed the upper part" % p
            llh = L.astype(np.complex128) @ L.conj().T.astype(np.complex128)
            mask = np.tril(a.toarray() != 0)
            near(llh[mask], a.toarray()[mask], tol * 40, "%scsric02 L L^H on the pattern" % p)
            m = 12
            off = rvals(m - 1, dt)
            t = sp.diags([off, np.full(m, 6, dt), off.conj()], [-1, 0, 1], format="csr").astype(dt)
            t.sort_indices()
            _, _, f = fact(s, p, "ic", t, base)
            near(np.tril(f.toarray()), np.linalg.cholesky(t.toarray().astype(np.complex128)), tol * 10,
                 "%scsric02 tridiagonal" % p)
        # not positive definite: a zero pivot reported
        t = sp.csr_matrix(np.array([[1, 2], [2, 1]], dt))
        _, (sf, pf), _ = fact(s, p, "ic", t, 0)
        assert sf == ZERO_PIVOT and pf == 1, "%scsric02 indefinite: %s" % (p, (sf, pf))


@case
def getters(s):
    d = descr(s, 1, ty=3)
    s.ok(s.l.cusparseSetMatFillMode(d, 1), "fill")
    s.ok(s.l.cusparseSetMatDiagType(d, 1), "diag")
    assert (s.l.cusparseGetMatType(d), s.l.cusparseGetMatFillMode(d), s.l.cusparseGetMatDiagType(d),
            s.l.cusparseGetMatIndexBase(d)) == (3, 1, 1, 1)
    s.l.cusparseDestroyMatDescr(d)
    v = c_void_p()
    ind, vals = s.dev(np.array([0, 2], np.int32)), s.dev(np.array([1.0, 2.0], np.float32))
    s.ok(s.l.cusparseCreateSpVec(ctypes.byref(v), 4, 2, ind, vals, 2, 1, 0), "CreateSpVec")
    b = c_int(-1)
    s.ok(s.l.cusparseSpVecGetIndexBase(v, ctypes.byref(b)), "SpVecGetIndexBase")
    assert b.value == 1
    s.l.cusparseDestroySpVec(v)
    m = c_void_p()
    a = rcsr(5, 4, 0.5, np.float64).tocsc()
    s.ok(s.l.cusparseCreateCsc(ctypes.byref(m), 5, 4, a.nnz, s.dev(a.indptr.astype(np.int32)),
                               s.dev(a.indices.astype(np.int32)), s.dev(a.data), 2, 2, 0, 1), "CreateCsc")
    r, c, z = ctypes.c_int64(), ctypes.c_int64(), ctypes.c_int64()
    p0, p1, pv = c_void_p(), c_void_p(), c_void_p()
    t0, t1, bb, vt = c_int(), c_int(), c_int(), c_int()
    for f in ("cusparseCscGet", "cusparseConstCscGet"):
        s.ok(getattr(s.l, f)(m, ctypes.byref(r), ctypes.byref(c), ctypes.byref(z), ctypes.byref(p0), ctypes.byref(p1),
                             ctypes.byref(pv), ctypes.byref(t0), ctypes.byref(t1), ctypes.byref(bb), ctypes.byref(vt)), f)
        assert (r.value, c.value, z.value, t0.value, t1.value, bb.value, vt.value) == (5, 4, a.nnz, 2, 2, 0, 1), f
    cnt = c_int()
    s.ok(s.l.cusparseSpMatGetStridedBatch(m, ctypes.byref(cnt)), "GetStridedBatch")
    assert cnt.value == 1
    assert s.l.cusparseCsrSetStridedBatch(m, 1, ctypes.c_int64(0), ctypes.c_int64(0)) == 0
    assert s.l.cusparseCsrSetStridedBatch(m, 3, ctypes.c_int64(0), ctypes.c_int64(0)) == 10
    s.l.cusparseDestroySpMat(m)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Sparse(a.lib)
    s.l.cusparseCreateIdentityPermutation.argtypes = [c_void_p, c_int, c_void_p]
    s.l.cusparseCsrSetStridedBatch.argtypes = [c_void_p, c_int, ctypes.c_int64, ctypes.c_int64]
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
