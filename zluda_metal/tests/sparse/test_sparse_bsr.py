#!/usr/bin/env python3
"""ZLUDA's BSR routines (src/sparse/extra/legacy/bsr.rs) against scipy.sparse's bsr_matrix and dense numpy, s / d /
c / z, both block directions and both index bases: Xcsr2bsrNnz + csr2bsr, bsr2csr (also with padding), csr2gebsr,
gebsr2csr / Xgebsr2csr, gebsr2gebsc, Xgebsr2gebsrNnz + gebsr2gebsr; bsrmv (N / T / C, beta = 0 over NaN), bsrxmv
(masked rows, shortened rows), bsrmm (op(B) N / T); bsrsv2 / bsrsm2 (lower / upper, unit / non-unit, N / T / C,
transXY N / T, zeroPivot); bsrilu02 ((L U)(i, j) = A(i, j) on the pattern, exact for block tridiagonal, zero
pivot, boost) and bsric02 (exact Cholesky for a block tridiagonal SPD matrix).

  test_sparse_bsr.py [--lib LIB] [-k SUBSTR] [-v]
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

c_int, c_void_p, c_size_t, c_double = ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_double
TYPES = (("S", np.float32, 2e-5), ("D", np.float64, 1e-12), ("C", np.complex64, 2e-5), ("Z", np.complex128, 1e-12))
ROW, COL = 0, 1
rng = np.random.default_rng(23)
CASES = []
ZERO_PIVOT = 9


def case(f):
    CASES.append(f)
    return f


def cplx(dt):
    return np.issubdtype(dt, np.complexfloating)


def rvals(shape, dt):
    v = rng.standard_normal(shape)
    if cplx(dt):
        v = v + 1j * rng.standard_normal(shape)
    return v.astype(dt)


def descr(s, base, fill=0, diag=0):
    d = c_void_p()
    s.ok(s.l.cusparseCreateMatDescr(ctypes.byref(d)), "CreateMatDescr")
    s.ok(s.l.cusparseSetMatIndexBase(d, base), "base")
    s.ok(s.l.cusparseSetMatFillMode(d, fill), "fill")
    s.ok(s.l.cusparseSetMatDiagType(d, diag), "diag")
    return d


def scalar(dt, v):
    a = np.array([v], dt)
    return a.ctypes.data_as(c_void_p), a


def near(got, want, tol, what):
    got, want = np.asarray(got, np.complex128), np.asarray(want, np.complex128)
    sc = max(1.0, float(np.max(np.abs(want))) if want.size else 1.0)
    err = float(np.max(np.abs(got - want))) if want.size else 0.0
    assert err <= tol * sc * 100, "%s: error %g (scale %g)" % (what, err, sc)


def blocks_flat(data, dirn):
    """scipy's (nnzb, R, C) blocks as cuSPARSE's value array"""
    return (data if dirn == ROW else data.transpose(0, 2, 1)).reshape(-1)


def unflat(v, nnzb, r, c, dirn):
    return v.reshape(nnzb, r, c) if dirn == ROW else v.reshape(nnzb, c, r).transpose(0, 2, 1)


def rbsr(mb, nb, r, c, density, dt, diag=False):
    """a random BSR matrix (scipy) with mb x nb blocks of r x c (with every diagonal block when diag)"""
    pat = rng.random((mb, nb)) < density
    if diag:
        np.fill_diagonal(pat, True)
    rows, cols = np.nonzero(pat)
    data = rvals((len(rows), r, c), dt)
    indptr = np.concatenate([[0], np.cumsum(np.bincount(rows, minlength=mb))]).astype(np.int32)
    return sp.bsr_matrix((data, cols.astype(np.int32), indptr), shape=(mb * r, nb * c))


def put_bsr(s, a, dirn, base):
    return (s.dev(blocks_flat(a.data, dirn)), s.dev(a.indptr.astype(np.int32) + base),
            s.dev(a.indices.astype(np.int32) + base))


@case
def conversions(s):
    l = s.l
    for p, dt, tol in TYPES:
        for dirn in (ROW, COL):
            for base in (0, 1):
                da, dc = descr(s, base), descr(s, 1 - base)
                # csr2bsr / bsr2csr, m and n multiples of the block and not
                for m, n, bd in ((12, 15, 3), (10, 11, 4)):
                    a = sp.random(m, n, density=0.2, format="csr", random_state=rng)
                    a = sp.csr_matrix((rvals(a.nnz, dt), a.indices, a.indptr), shape=(m, n))
                    a.sort_indices()
                    mb, nb = -(-m // bd), -(-n // bd)
                    P = np.zeros((mb * bd, nb * bd), dt)
                    P[:m, :n] = a.toarray()
                    pad = sp.csr_matrix(P)
                    ref = pad.tobsr(blocksize=(bd, bd))
                    ref.sort_indices()
                    pv, pr, pc = s.dev(a.data), s.dev(a.indptr.astype(np.int32) + base), \
                        s.dev(a.indices.astype(np.int32) + base)
                    prc = s.cu.alloc(bytes(4 * (mb + 1)))
                    nnzb = c_int(-1)
                    s.ok(l.cusparseXcsr2bsrNnz(s.h, dirn, m, n, da, c_void_p(pr), c_void_p(pc), bd, dc,
                                               c_void_p(prc), ctypes.byref(nnzb)), "Xcsr2bsrNnz")
                    what = "%s csr2bsr %dx%d/%d dir %d base %d" % (p, m, n, bd, dirn, base)
                    assert nnzb.value == ref.nnz // (bd * bd) == len(ref.indices), (what, nnzb.value)
                    k = nnzb.value
                    pvc, pcc = s.cu.alloc(bytes(k * bd * bd * np.dtype(dt).itemsize)), s.cu.alloc(bytes(4 * k))
                    s.ok(getattr(l, "cusparse%scsr2bsr" % p)(s.h, dirn, m, n, da, c_void_p(pv), c_void_p(pr),
                                                             c_void_p(pc), bd, dc, c_void_p(pvc), c_void_p(prc),
                                                             c_void_p(pcc)), what)
                    assert np.array_equal(s.get(prc, np.int32, mb + 1) - (1 - base), ref.indptr), what
                    assert np.array_equal(s.get(pcc, np.int32, k) - (1 - base), ref.indices), what
                    near(s.get(pvc, dt, k * bd * bd), blocks_flat(ref.data, dirn), 0, what)
                    # back: every block value an entry
                    n2 = k * bd * bd
                    p2v, p2r, p2c = s.cu.alloc(bytes(n2 * np.dtype(dt).itemsize)), s.cu.alloc(
                        bytes(4 * (mb * bd + 1))), s.cu.alloc(bytes(4 * n2))
                    s.ok(getattr(l, "cusparse%sbsr2csr" % p)(s.h, dirn, mb, nb, dc, c_void_p(pvc), c_void_p(prc),
                                                             c_void_p(pcc), bd, da, c_void_p(p2v), c_void_p(p2r),
                                                             c_void_p(p2c)), "bsr2csr")
                    back = sp.csr_matrix((s.get(p2v, dt, n2), s.get(p2c, np.int32, n2) - base,
                                          s.get(p2r, np.int32, mb * bd + 1) - base), shape=(mb * bd, nb * bd))
                    assert back.nnz == n2
                    near(back.toarray()[:m, :n], a.toarray(), 0, what + " back")
                    assert not back.toarray()[m:].any() and not back.toarray()[:, n:].any()
                # general blocks 2 x 3: csr2gebsr, gebsr2csr, gebsc, gebsr2gebsr to 3 x 2
                m, n, r, c = 12, 18, 2, 3
                a = sp.random(m, n, density=0.15, format="csr", random_state=rng)
                a = sp.csr_matrix((rvals(a.nnz, dt), a.indices, a.indptr), shape=(m, n))
                a.sort_indices()
                ref = a.tobsr(blocksize=(r, c))
                ref.sort_indices()
                mb, nb = m // r, n // c
                pv, pr, pc = s.dev(a.data), s.dev(a.indptr.astype(np.int32) + base), \
                    s.dev(a.indices.astype(np.int32) + base)
                size = c_int()
                s.ok(getattr(l, "cusparse%scsr2gebsr_bufferSize" % p)(s.h, dirn, m, n, da, c_void_p(pv),
                                                                      c_void_p(pr), c_void_p(pc), r, c,
                                                                      ctypes.byref(size)), "bufferSize")
                buf = s.cu.alloc(bytes(max(size.value, 8)))
                prc, nnzb = s.cu.alloc(bytes(4 * (mb + 1))), c_int()
                s.ok(l.cusparseXcsr2gebsrNnz(s.h, dirn, m, n, da, c_void_p(pr), c_void_p(pc), dc, c_void_p(prc), r,
                                             c, ctypes.byref(nnzb), c_void_p(buf)), "Xcsr2gebsrNnz")
                k = nnzb.value
                assert k == len(ref.indices)
                pvc, pcc = s.cu.alloc(bytes(k * r * c * np.dtype(dt).itemsize)), s.cu.alloc(bytes(4 * k))
                s.ok(getattr(l, "cusparse%scsr2gebsr" % p)(s.h, dirn, m, n, da, c_void_p(pv), c_void_p(pr),
                                                           c_void_p(pc), dc, c_void_p(pvc), c_void_p(prc),
                                                           c_void_p(pcc), r, c, c_void_p(buf)), "csr2gebsr")
                what = "%s gebsr dir %d base %d" % (p, dirn, base)
                assert np.array_equal(s.get(pcc, np.int32, k) - (1 - base), ref.indices), what
                vals = s.get(pvc, dt, k * r * c)
                near(vals, blocks_flat(ref.data, dirn), 0, what)
                # Xgebsr2csr: the structure alone
                n2 = k * r * c
                p2r, p2c = s.cu.alloc(bytes(4 * (m + 1))), s.cu.alloc(bytes(4 * n2))
                s.ok(l.cusparseXgebsr2csr(s.h, dirn, mb, nb, dc, c_void_p(prc), c_void_p(pcc), r, c, da,
                                          c_void_p(p2r), c_void_p(p2c)), "Xgebsr2csr")
                full = ref.tocsr()
                full.sort_indices()
                assert np.array_equal(s.get(p2r, np.int32, m + 1) - base, full.indptr), what
                # gebsc: by block columns, blocks unchanged
                pbv, pbr, pbc = s.cu.alloc(bytes(n2 * np.dtype(dt).itemsize)), s.cu.alloc(bytes(4 * k)), \
                    s.cu.alloc(bytes(4 * (nb + 1)))
                pv0, pr0, pc0 = put_bsr(s, ref, dirn, base)
                s.ok(getattr(l, "cusparse%sgebsr2gebsc" % p)(s.h, mb, nb, k, c_void_p(pv0), c_void_p(pr0),
                                                             c_void_p(pc0), r, c, c_void_p(pbv), c_void_p(pbr),
                                                             c_void_p(pbc), 1, base, c_void_p(buf)), "gebsr2gebsc")
                rows_of = np.repeat(np.arange(mb), np.diff(ref.indptr))
                order = np.lexsort((rows_of, ref.indices))
                assert np.array_equal(s.get(pbr, np.int32, k) - base, rows_of[order]), what + " gebsc rows"
                assert np.array_equal(s.get(pbc, np.int32, nb + 1) - base,
                                      np.concatenate([[0], np.cumsum(np.bincount(ref.indices, minlength=nb))]))
                near(unflat(s.get(pbv, dt, n2), k, r, c, dirn), ref.data[order], 0, what + " gebsc values")
                # gebsr2gebsr to 3 x 2 blocks (from the 2 x 3 element pattern, zeros of the blocks included)
                r2, c2 = 3, 2
                ref2 = sp.csr_matrix(ref.tocsr(), copy=True)
                ref2 = ref2.tobsr(blocksize=(r2, c2))
                ref2.sort_indices()
                mb2 = m // r2
                prc2, nnzb2 = s.cu.alloc(bytes(4 * (mb2 + 1))), c_int()
                s.ok(l.cusparseXgebsr2gebsrNnz(s.h, dirn, mb, nb, k, dc, c_void_p(prc), c_void_p(pcc), r, c, da,
                                               c_void_p(prc2), r2, c2, ctypes.byref(nnzb2), c_void_p(buf)),
                     "Xgebsr2gebsrNnz")
                k2 = nnzb2.value
                assert k2 == len(ref2.indices), (what, k2, len(ref2.indices))
                pvc2, pcc2 = s.cu.alloc(bytes(k2 * r2 * c2 * np.dtype(dt).itemsize)), s.cu.alloc(bytes(4 * k2))
                s.ok(getattr(l, "cusparse%sgebsr2gebsr" % p)(s.h, dirn, mb, nb, k, dc, c_void_p(pvc), c_void_p(prc),
                                                             c_void_p(pcc), r, c, da, c_void_p(pvc2),
                                                             c_void_p(prc2), c_void_p(pcc2), r2, c2, c_void_p(buf)),
                     "gebsr2gebsr")
                assert np.array_equal(s.get(pcc2, np.int32, k2) - base, ref2.indices), what
                near(s.get(pvc2, dt, k2 * r2 * c2), blocks_flat(ref2.data, dirn), 0, what + " gebsr2gebsr")


def mv_args(s, p, dt, dirn, base, a, bd):
    pv, pr, pc = put_bsr(s, a, dirn, base)
    return pv, pr, pc


@case
def bsrmv_bsrxmv_bsrmm(s):
    l = s.l
    for p, dt, tol in TYPES:
        for dirn in (ROW, COL):
            for base in (0, 1):
                bd, mb, nb = 3, 7, 5
                a = rbsr(mb, nb, bd, bd, 0.4, dt)
                A = a.toarray()
                d = descr(s, base)
                pv, pr, pc = put_bsr(s, a, dirn, base)
                k = len(a.indices)
                al, _ = scalar(dt, 1.5 - 0.5j if cplx(dt) else 1.5)
                for op in (0, 1, 2):
                    opA = A if op == 0 else (A.T if op == 1 else A.conj().T)
                    x = rvals(opA.shape[1], dt)
                    for bv in (0.0, -0.75):
                        be, _ = scalar(dt, bv)
                        y0 = np.full(opA.shape[0], np.nan, dt) if bv == 0 else rvals(opA.shape[0], dt)
                        py = s.dev(y0)
                        s.ok(getattr(l, "cusparse%sbsrmv" % p)(s.h, dirn, op, mb, nb, k, al, d, c_void_p(pv),
                                                               c_void_p(pr), c_void_p(pc), bd, c_void_p(s.dev(x)), be,
                                                               c_void_p(py)), "bsrmv")
                        want = (1.5 - 0.5j if cplx(dt) else 1.5) * (opA @ x) + (0 if bv == 0 else bv * y0)
                        near(s.get(py, dt, opA.shape[0]), want, tol, "%s bsrmv op %d dir %d" % (p, op, dirn))
                # bsrxmv: block rows 1, 4, 6; row 4 shortened to its first block
                x = rvals(nb * bd, dt)
                y0 = rvals(mb * bd, dt)
                mask = np.array([1, 4, 6], np.int32)
                st = a.indptr[:-1].astype(np.int32)
                en = a.indptr[1:].astype(np.int32).copy()
                en[4] = min(en[4], st[4] + 1)
                be, _ = scalar(dt, 2.0)
                py = s.dev(y0)
                s.ok(getattr(l, "cusparse%sbsrxmv" % p)(s.h, dirn, 0, len(mask), mb, nb, k, al, d, c_void_p(pv),
                                                        c_void_p(s.dev(mask + base)), c_void_p(s.dev(st + base)),
                                                        c_void_p(s.dev(en + base)), c_void_p(pc), bd,
                                                        c_void_p(s.dev(x)), be, c_void_p(py)), "bsrxmv")
                want = y0.astype(np.complex128).copy()
                alv = 1.5 - 0.5j if cplx(dt) else 1.5
                for i in mask:
                    acc = np.zeros(bd, np.complex128)
                    for kk in range(st[i], en[i]):
                        j = a.indices[kk]
                        acc += a.data[kk] @ x[j * bd:(j + 1) * bd]
                    want[i * bd:(i + 1) * bd] = alv * acc + 2.0 * y0[i * bd:(i + 1) * bd]
                near(s.get(py, dt, mb * bd), want, tol, "%s bsrxmv dir %d" % (p, dirn))
                # bsrmm: C = alpha A op(B) + beta C
                n = 6
                for tb in (0, 1):
                    Bm = rvals((nb * bd, n), dt)
                    ldb = nb * bd + 2 if tb == 0 else n + 1
                    store = np.zeros((ldb, n if tb == 0 else nb * bd), dt)
                    if tb == 0:
                        store[:nb * bd] = Bm
                    else:
                        store[:n] = Bm.T
                    ldc = mb * bd + 3
                    C0 = rvals((ldc, n), dt)
                    pcm = s.dev(np.asfortranarray(C0).T.copy())
                    be, _ = scalar(dt, 0.5)
                    s.ok(getattr(l, "cusparse%sbsrmm" % p)(s.h, dirn, 0, tb, mb, n, nb, k, al, d, c_void_p(pv),
                                                           c_void_p(pr), c_void_p(pc), bd,
                                                           c_void_p(s.dev(np.asfortranarray(store).T.copy())), ldb,
                                                           be, c_void_p(pcm), ldc), "bsrmm")
                    got = s.get(pcm, dt, ldc * n).reshape(n, ldc).T
                    want = C0.astype(np.complex128).copy()
                    want[:mb * bd] = alv * (A @ Bm) + 0.5 * C0[:mb * bd]
                    near(got, want, tol, "%s bsrmm tb %d dir %d" % (p, tb, dirn))


def tri_bsr(mb, bd, dt, lower, scale_diag=True):
    """a block triangular BSR matrix (blocks on one side, junk in the diagonal blocks' other triangle) and its
    element-level triangle"""
    a = rbsr(mb, mb, bd, bd, 0.35, dt, diag=True)
    rows = np.repeat(np.arange(mb), np.diff(a.indptr))
    keep = (a.indices <= rows) if lower else (a.indices >= rows)
    data = a.data[keep] * 0.3
    ind = a.indices[keep]
    indptr = np.concatenate([[0], np.cumsum(np.bincount(rows[keep], minlength=mb))]).astype(np.int32)
    t = sp.bsr_matrix((data, ind, indptr), shape=(mb * bd, mb * bd))
    for kk in range(len(ind)):
        r = np.searchsorted(indptr, kk, side="right") - 1
        if ind[kk] == r and scale_diag:
            t.data[kk] += 4 * np.eye(bd, dtype=dt)
    T = t.toarray()
    T = np.tril(T) if lower else np.triu(T)
    return t, T


@case
def bsrsv2_bsrsm2(s):
    l = s.l
    for p, dt, tol in TYPES:
        for dirn in (ROW, COL):
            for base in (0, 1):
                for lower in (True, False):
                    for unit in (False, True):
                        mb, bd = 6, 3
                        t, T = tri_bsr(mb, bd, dt, lower)
                        Tu = T.copy()
                        if unit:
                            np.fill_diagonal(Tu, 1)
                        d = descr(s, base, 0 if lower else 1, 1 if unit else 0)
                        pv, pr, pc = put_bsr(s, t, dirn, base)
                        k = len(t.indices)
                        info = c_void_p()
                        s.ok(l.cusparseCreateBsrsv2Info(ctypes.byref(info)), "info")
                        buf = s.cu.alloc(bytes(64))
                        pos = c_int()
                        for op in (0, 1, 2):
                            what = "%s bsrsv2 dir %d base %d lower %d unit %d op %d" % (p, dirn, base, lower, unit, op)
                            s.ok(getattr(l, "cusparse%sbsrsv2_analysis" % p)(s.h, dirn, op, mb, k, d, c_void_p(pv),
                                                                             c_void_p(pr), c_void_p(pc), bd, info, 1,
                                                                             c_void_p(buf)), what)
                            f = rvals(mb * bd, dt)
                            px = s.dev(np.zeros(mb * bd, dt))
                            al, _ = scalar(dt, 2.0)
                            s.ok(getattr(l, "cusparse%sbsrsv2_solve" % p)(s.h, dirn, op, mb, k, al, d, c_void_p(pv),
                                                                          c_void_p(pr), c_void_p(pc), bd, info,
                                                                          c_void_p(s.dev(f)), c_void_p(px), 1,
                                                                          c_void_p(buf)), what)
                            assert l.cusparseXbsrsv2_zeroPivot(s.h, info, ctypes.byref(pos)) == 0, what
                            opT = Tu if op == 0 else (Tu.T if op == 1 else Tu.conj().T)
                            near(s.get(px, dt, mb * bd), np.linalg.solve(opT, 2.0 * f), tol, what)
                        s.l.cusparseDestroyBsrsv2Info(info)
                        # bsrsm2 with X, B (and their transposes)
                        info = c_void_p()
                        s.ok(l.cusparseCreateBsrsm2Info(ctypes.byref(info)), "info")
                        nr = 4
                        for op, txy in ((0, 0), (1, 0), (0, 1), (2, 1)):
                            s.ok(getattr(l, "cusparse%sbsrsm2_analysis" % p)(s.h, dirn, op, txy, mb, nr, k, d,
                                                                             c_void_p(pv), c_void_p(pr), c_void_p(pc),
                                                                             bd, info, 1, c_void_p(buf)), "analysis")
                            Bm = rvals((mb * bd, nr), dt)
                            if txy == 0:
                                ld = mb * bd + 1
                                store = np.zeros((ld, nr), dt)
                                store[:mb * bd] = Bm
                            else:
                                ld = nr + 2
                                store = np.zeros((ld, mb * bd), dt)
                                store[:nr] = Bm.T
                            pb = s.dev(np.asfortranarray(store).T.copy())
                            px = s.dev(np.zeros(store.size, dt))
                            al, _ = scalar(dt, 1.0)
                            s.ok(getattr(l, "cusparse%sbsrsm2_solve" % p)(s.h, dirn, op, txy, mb, nr, k, al, d,
                                                                          c_void_p(pv), c_void_p(pr), c_void_p(pc), bd,
                                                                          info, c_void_p(pb), ld, c_void_p(px), ld, 1,
                                                                          c_void_p(buf)), "bsrsm2")
                            got = s.get(px, dt, store.size).reshape(store.shape[1], ld).T
                            got = got[:mb * bd] if txy == 0 else got[:nr].T
                            opT = Tu if op == 0 else (Tu.T if op == 1 else Tu.conj().T)
                            # with transXY the solve is of op(B)'s columns, op as given (T: B^T stored)
                            rhs = Bm if txy == 0 else Bm
                            want = np.linalg.solve(opT, rhs)
                            near(got, want, tol, "%s bsrsm2 op %d txy %d lower %d unit %d" % (p, op, txy, lower, unit))
                        s.l.cusparseDestroyBsrsm2Info(info)
        # a zero on the diagonal: zeroPivot gives its block row
        mb, bd = 5, 2
        t, T = tri_bsr(mb, bd, dt, True)
        rows = np.repeat(np.arange(mb), np.diff(t.indptr))
        kk = int(np.nonzero((t.indices == 3) & (rows == 3))[0][0])
        t.data[kk][1, 1] = 0
        d = descr(s, 1, 0, 0)
        pv, pr, pc = put_bsr(s, t, ROW, 1)
        info, pos, buf = c_void_p(), c_int(), s.cu.alloc(bytes(64))
        s.ok(l.cusparseCreateBsrsv2Info(ctypes.byref(info)), "info")
        s.ok(getattr(l, "cusparse%sbsrsv2_analysis" % p)(s.h, ROW, 0, mb, len(t.indices), d, c_void_p(pv),
                                                         c_void_p(pr), c_void_p(pc), bd, info, 1, c_void_p(buf)), "an")
        al, _ = scalar(dt, 1.0)
        s.ok(getattr(l, "cusparse%sbsrsv2_solve" % p)(s.h, ROW, 0, mb, len(t.indices), al, d, c_void_p(pv),
                                                      c_void_p(pr), c_void_p(pc), bd, info,
                                                      c_void_p(s.dev(rvals(mb * bd, dt))),
                                                      c_void_p(s.dev(np.zeros(mb * bd, dt))), 1, c_void_p(buf)), "sv")
        assert l.cusparseXbsrsv2_zeroPivot(s.h, info, ctypes.byref(pos)) == ZERO_PIVOT and pos.value == 3 + 1, pos
        s.l.cusparseDestroyBsrsv2Info(info)


def block_tridiag(mb, bd, dt, spd=False):
    blocks, cols, ptr = [], [], [0]
    for i in range(mb):
        for j in (i - 1, i, i + 1):
            if 0 <= j < mb:
                cols.append(j)
                blocks.append(rvals((bd, bd), dt) * 0.3)
        ptr.append(len(cols))
    a = sp.bsr_matrix((np.array(blocks), np.array(cols, np.int32), np.array(ptr, np.int32)), shape=(mb * bd, mb * bd))
    A = a.toarray()
    if spd:
        A = (A + A.conj().T) / 2 + 4 * np.eye(mb * bd)
    else:
        A = A + 4 * np.eye(mb * bd)
    # back into the blocks
    for i in range(mb):
        for kk in range(a.indptr[i], a.indptr[i + 1]):
            j = a.indices[kk]
            a.data[kk] = A[i * bd:(i + 1) * bd, j * bd:(j + 1) * bd]
    return a, A


@case
def bsrilu02_bsric02(s):
    l = s.l
    for p, dt, tol in TYPES:
        for dirn in (ROW, COL):
            for base in (0, 1):
                mb, bd = 6, 3
                d = descr(s, base)
                buf, pos = s.cu.alloc(bytes(64)), c_int()
                # ILU(0) of a block tridiagonal matrix is its LU
                a, A = block_tridiag(mb, bd, dt)
                pv, pr, pc = put_bsr(s, a, dirn, base)
                k = len(a.indices)
                info = c_void_p()
                s.ok(l.cusparseCreateBsrilu02Info(ctypes.byref(info)), "info")
                s.ok(getattr(l, "cusparse%sbsrilu02_analysis" % p)(s.h, dirn, mb, k, d, c_void_p(pv), c_void_p(pr),
                                                                   c_void_p(pc), bd, info, 1, c_void_p(buf)), "an")
                s.ok(getattr(l, "cusparse%sbsrilu02" % p)(s.h, dirn, mb, k, d, c_void_p(pv), c_void_p(pr),
                                                          c_void_p(pc), bd, info, 1, c_void_p(buf)), "bsrilu02")
                assert l.cusparseXbsrilu02_zeroPivot(s.h, info, ctypes.byref(pos)) == 0
                f = sp.bsr_matrix((unflat(s.get(pv, dt, k * bd * bd), k, bd, bd, dirn), a.indices, a.indptr),
                                  shape=A.shape).toarray()
                L = np.tril(f, -1) + np.eye(len(A))
                U = np.triu(f)
                near(L @ U, A, tol * 10, "%s bsrilu02 dir %d base %d" % (p, dirn, base))
                # a general pattern: (L U)(i, j) = A(i, j) on it
                g = rbsr(mb, mb, bd, bd, 0.4, dt, diag=True)
                for kk in range(len(g.indices)):
                    r = np.searchsorted(g.indptr, kk, side="right") - 1
                    if g.indices[kk] == r:
                        g.data[kk] += 6 * np.eye(bd, dtype=dt)
                G = g.toarray()
                pv, pr, pc = put_bsr(s, g, dirn, base)
                k = len(g.indices)
                s.ok(getattr(l, "cusparse%sbsrilu02_analysis" % p)(s.h, dirn, mb, k, d, c_void_p(pv), c_void_p(pr),
                                                                   c_void_p(pc), bd, info, 1, c_void_p(buf)), "an")
                s.ok(getattr(l, "cusparse%sbsrilu02" % p)(s.h, dirn, mb, k, d, c_void_p(pv), c_void_p(pr),
                                                          c_void_p(pc), bd, info, 1, c_void_p(buf)), "bsrilu02")
                f = sp.bsr_matrix((unflat(s.get(pv, dt, k * bd * bd), k, bd, bd, dirn), g.indices, g.indptr),
                                  shape=G.shape).toarray()
                mask = sp.bsr_matrix((np.ones((k, bd, bd)), g.indices, g.indptr), shape=G.shape).toarray() != 0
                L = np.tril(f, -1) + np.eye(len(G))
                U = np.triu(f)
                near((L @ U)[mask], G[mask], tol * 10, "%s bsrilu02 pattern dir %d" % (p, dirn))
                # a zero pivot (block row 2), then boosted away
                a, A = block_tridiag(mb, bd, dt)
                rows = np.repeat(np.arange(mb), np.diff(a.indptr))
                kd = int(np.nonzero((rows == 2) & (a.indices == 2))[0][0])
                kl = int(np.nonzero((rows == 2) & (a.indices == 1))[0][0])
                a.data[kd][0, :] = 0  # block row 2's diagonal block: row 0 zero
                a.data[kd][:, 0] = 0
                a.data[kl][0, :] = 0  # and its left neighbour's row (no update reaches the pivot)
                pv, pr, pc = put_bsr(s, a, dirn, base)
                k = len(a.indices)
                s.ok(getattr(l, "cusparse%sbsrilu02" % p)(s.h, dirn, mb, k, d, c_void_p(pv), c_void_p(pr),
                                                          c_void_p(pc), bd, info, 1, c_void_p(buf)), "bsrilu02")
                assert l.cusparseXbsrilu02_zeroPivot(s.h, info, ctypes.byref(pos)) == ZERO_PIVOT and \
                    pos.value == 2 + base, (p, pos.value)
                tolv = c_double(1e-30)
                bv, _ = scalar(dt, 1.0)
                pv, pr, pc = put_bsr(s, a, dirn, base)
                s.ok(getattr(l, "cusparse%sbsrilu02_numericBoost" % p)(s.h, info, 1, ctypes.byref(tolv), bv), "boost")
                s.ok(getattr(l, "cusparse%sbsrilu02" % p)(s.h, dirn, mb, k, d, c_void_p(pv), c_void_p(pr),
                                                          c_void_p(pc), bd, info, 1, c_void_p(buf)), "bsrilu02")
                assert l.cusparseXbsrilu02_zeroPivot(s.h, info, ctypes.byref(pos)) == 0
                s.l.cusparseDestroyBsrilu02Info(info)
                # IC(0) of a block tridiagonal SPD matrix: its Cholesky factor
                a, A = block_tridiag(mb, bd, dt, spd=True)
                pv, pr, pc = put_bsr(s, a, dirn, base)
                k = len(a.indices)
                info = c_void_p()
                s.ok(l.cusparseCreateBsric02Info(ctypes.byref(info)), "info")
                s.ok(getattr(l, "cusparse%sbsric02_analysis" % p)(s.h, dirn, mb, k, d, c_void_p(pv), c_void_p(pr),
                                                                  c_void_p(pc), bd, info, 1, c_void_p(buf)), "an")
                s.ok(getattr(l, "cusparse%sbsric02" % p)(s.h, dirn, mb, k, d, c_void_p(pv), c_void_p(pr),
                                                         c_void_p(pc), bd, info, 1, c_void_p(buf)), "bsric02")
                assert l.cusparseXbsric02_zeroPivot(s.h, info, ctypes.byref(pos)) == 0
                f = sp.bsr_matrix((unflat(s.get(pv, dt, k * bd * bd), k, bd, bd, dirn), a.indices, a.indptr),
                                  shape=A.shape).toarray()
                L = np.tril(f)
                near(L @ L.conj().T, A, tol * 10, "%s bsric02 dir %d base %d" % (p, dirn, base))
                near(L, np.linalg.cholesky(A), tol * 10, "%s bsric02 vs cholesky" % p)
                s.l.cusparseDestroyBsric02Info(info)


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
