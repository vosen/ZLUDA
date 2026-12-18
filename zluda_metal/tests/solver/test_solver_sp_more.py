#!/usr/bin/env python3
"""ZLUDA's cusolverSp extras (src/solver/sp/more.rs) against numpy / scipy: csrqrsvBatched (with CreateCsrqrInfo,
XcsrqrAnalysisBatched, csrqrBufferInfoBatched) on batches of tall least-squares problems, csrlsqvqrHost on full
rank and rank-deficient matrices, csreigsHost's eigenvalue count in a box, the Host reorderings (symrcm: bandwidth;
symmdq / symamd / metisnd: Cholesky fill against the natural order), XcsrpermHost (B = A(p, q) and map) and
csrzfdHost (zero-free diagonal, structural rank), and the low-level csrqr (device and Host: Setup with a shift,
Factor, ZeroPivot, Solve), csrchol (device and Host, Diag) and csrluHost (Factor, Solve, Nnz, Extract) info APIs
(csrchol and csrlu dense and, above 32 rows, sparse), for S / D / C / Z and index bases 0 / 1 where they apply.

  test_solver_sp_more.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np
import scipy.sparse as sps
from scipy.sparse.csgraph import maximum_bipartite_matching, reverse_cuthill_mckee

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_solver_sp import C32, C64, TYPES, Sp, csr, operands, read, vec  # noqa: E402

c_void_p, c_int, c_float, c_double = ctypes.c_void_p, ctypes.c_int, ctypes.c_float, ctypes.c_double
c_size_t = ctypes.c_size_t
CASES = []


def case(f):
    CASES.append(f)
    return f


def cplx(s, a, dt):
    if np.issubdtype(dt, np.complexfloating):
        return a + 1j * s.rng.standard_normal(a.shape) * (a != 0)
    return a


def hp(x):
    return x.ctypes.data_as(c_void_p)


@case
def qrsv_batched(s):
    """csrqrsvBatched: per-matrix least squares against numpy's lstsq"""
    e = 0.0
    for p, dt, rt, tol in TYPES:
        for base in (0, 1):
            m, n, batch = 31, 19, 6
            mask = s.rng.random((m, n)) < 0.25
            mask[np.arange(n), np.arange(n)] = True
            r, c = np.nonzero(mask)
            ptr = (np.concatenate([[0], np.cumsum(np.bincount(r, minlength=m))]) + base).astype(np.int32)
            col = (c + base).astype(np.int32)
            nnz = len(r)
            mats = []
            vals = []
            for _ in range(batch):
                a = np.zeros((m, n), dt)
                a[r, c] = cplx(s, s.rng.standard_normal(nnz), dt) + 3 * (r == c)
                mats.append(a)
                vals.append(a[r, c])
            bs = cplx(s, s.rng.standard_normal((batch, m)), dt).astype(dt)
            d = s.descr(base)
            info = c_void_p()
            s.ok(s.l.cusolverSpCreateCsrqrInfo(ctypes.byref(info)), "CreateCsrqrInfo")
            pv, pp, pc = s.dev(np.concatenate(vals).astype(dt)), s.dev(ptr), s.dev(col)
            s.ok(s.l.cusolverSpXcsrqrAnalysisBatched(s.h, m, n, nnz, d, pp, pc, info), "AnalysisBatched")
            internal, work = c_size_t(), c_size_t()
            s.ok(getattr(s.l, "cusolverSp%scsrqrBufferInfoBatched" % p)(
                s.h, m, n, nnz, d, pv, pp, pc, batch, info, ctypes.byref(internal), ctypes.byref(work)), "BufferInfo")
            buf = s.dev(np.zeros(max(work.value, 1), np.uint8))
            pb = s.dev(bs.ravel())
            px = s.dev(np.zeros(batch * n, dt))
            s.ok(getattr(s.l, "cusolverSp%scsrqrsvBatched" % p)(
                s.h, m, n, nnz, d, pv, pp, pc, pb, px, batch, info, buf), "csrqrsvBatched")
            x = s.get(px, dt, batch * n).reshape(batch, n)
            for j in range(batch):
                ref = np.linalg.lstsq(mats[j].astype(np.complex128), bs[j].astype(np.complex128), rcond=None)[0]
                e = max(e, np.abs(x[j] - ref).max() / np.abs(ref).max() / tol)
            s.ok(s.l.cusolverSpDestroyCsrqrInfo(info), "DestroyCsrqrInfo")
            s.l.cusparseDestroyMatDescr(d)
    return e, 50.0


def lsq(s, p, dt, rt, a, b, base, tol):
    m, n = a.shape
    v, ptr, col = csr(a, base)
    v = v.astype(dt)
    rank = c_int(-1)
    x = np.zeros(n, dt)
    perm = np.full(n, -1, np.int32)
    mn = rt(-1)
    d = s.descr(base)
    f = getattr(s.l, "cusolverSp%scsrlsqvqrHost" % p)
    f.argtypes = [c_void_p, c_int, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, rt, c_void_p,
                  c_void_p, c_void_p, c_void_p]
    b = b.astype(dt)
    s.ok(f(s.h, m, n, len(v), d, hp(v), hp(ptr), hp(col), hp(b), tol, ctypes.byref(rank), hp(x), hp(perm),
           ctypes.byref(mn)), "csrlsqvqrHost")
    s.l.cusparseDestroyMatDescr(d)
    return x, rank.value, perm, mn.value


@case
def lsqvqr(s):
    """csrlsqvqrHost: full rank (x and min_norm against lstsq), rank deficient (rank, residual, permutation)"""
    e = 0.0
    for p, dt, rt, tol in TYPES:
        for base in (0, 1):
            m, n = 27, 16
            a = cplx(s, s.rng.standard_normal((m, n)) * (s.rng.random((m, n)) < 0.4), dt)
            a[np.arange(n), np.arange(n)] += 2
            b = cplx(s, s.rng.standard_normal(m), dt)
            x, rank, perm, mn = lsq(s, p, dt, rt, a, b, base, 1e-6)
            ref, res = np.linalg.lstsq(a, b, rcond=None)[:2]
            assert rank == n, rank
            assert sorted(perm) == list(range(n)), perm
            e = max(e, np.abs(x - ref).max() / np.abs(ref).max() / tol)
            e = max(e, abs(mn - np.sqrt(res[0])) / np.sqrt(res[0]) / tol)
            # rank 7: A = B C, the residual is that of any least squares solution
            k = 7
            a2 = cplx(s, s.rng.standard_normal((m, k)), dt) @ cplx(s, s.rng.standard_normal((k, n)), dt)
            x, rank, perm, mn = lsq(s, p, dt, rt, a2, b, base, 1e-3 if p in "SC" else 1e-8)
            assert rank == k, (p, rank)
            assert sorted(perm) == list(range(n)), perm
            ref = np.linalg.lstsq(a2, b, rcond=None)[0]
            rmin = np.linalg.norm(a2 @ ref - b)
            e = max(e, abs(np.linalg.norm(a2 @ x - b) - rmin) / rmin / tol / 10)
            e = max(e, abs(mn - rmin) / rmin / tol / 10)
            # the basic solution: zero past the rank in pivot order
            assert np.all(x[perm[k:]] == 0)
    return e, 50.0


@case
def eigs(s):
    """csreigsHost: the eigenvalue count in boxes against numpy's eigvals"""
    bad = 0
    for p, dt, rt, tol in TYPES:
        ct = C32 if rt is c_float else C64
        for base in (0, 1):
            m = 24
            a = cplx(s, s.rng.standard_normal((m, m)) * (s.rng.random((m, m)) < 0.3), dt) + np.diag(
                s.rng.standard_normal(m) * 3)
            w = np.linalg.eigvals(a.astype(np.complex128))
            v, ptr, col = csr(a, base)
            v = v.astype(dt)
            f = getattr(s.l, "cusolverSp%scsreigsHost" % p)
            f.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, ct, ct, c_void_p]
            d = s.descr(base)
            for _ in range(6):
                # a box whose edges stay clear of every eigenvalue
                while True:
                    lo = s.rng.uniform(-6, 2, 2)
                    hi = lo + s.rng.uniform(0.5, 6, 2)
                    if min(np.abs(w.real[:, None] - [lo[0], hi[0]]).min(),
                           np.abs(w.imag[:, None] - [lo[1], hi[1]]).min()) > 1e-2:
                        break
                ref = int(np.sum((w.real >= lo[0]) & (w.real <= hi[0]) & (w.imag >= lo[1]) & (w.imag <= hi[1])))
                num = c_int(-1)
                s.ok(f(s.h, m, len(v), d, hp(v), hp(ptr), hp(col), ct(lo[0], lo[1]), ct(hi[0], hi[1]),
                       ctypes.byref(num)), "csreigsHost")
                bad += num.value != ref
            s.l.cusparseDestroyMatDescr(d)
    return float(bad), 0.0


def order(s, fn, a, base, extra=()):
    n = a.shape[0]
    v, ptr, col = csr(a, base)
    p = np.full(n, -1, np.int32)
    d = s.descr(base)
    s.ok(getattr(s.l, fn)(s.h, n, len(v), d, hp(ptr), hp(col), *extra, hp(p)), fn)
    s.l.cusparseDestroyMatDescr(d)
    assert sorted(p) == list(range(n)), fn
    return p


def bandwidth(a):
    r, c = np.nonzero(a)
    return int(np.abs(r - c).max())


def fill(a, p):
    """nonzeros of the Cholesky factor of the pattern of (A + A^T)(p, p), by symbolic elimination"""
    g = (a != 0) | (a.T != 0)
    g = g[np.ix_(p, p)]
    n = len(p)
    adj = [set(np.nonzero(g[i])[0]) - {i} for i in range(n)]
    total = 0
    for v in range(n):
        later = {u for u in adj[v] if u > v}
        total += len(later)
        for u in later:
            adj[u] |= later - {u}
    return total + n


def grid(k):
    n = k * k
    a = np.zeros((n, n))
    for i in range(k):
        for j in range(k):
            v = i * k + j
            a[v, v] = 4
            if i + 1 < k:
                a[v, v + k] = a[v + k, v] = -1
            if j + 1 < k:
                a[v, v + 1] = a[v + 1, v] = -1
    return a


@case
def reorderings(s):
    """symrcm (bandwidth of a shuffled banded matrix, against scipy's RCM); symmdq / symamd / metisnd (Cholesky fill
    of a shuffled 2D grid against the natural grid order)"""
    e = 0.0
    for base in (0, 1):
        n, band = 300, 4
        a = np.zeros((n, n))
        for k in range(-band, band + 1):
            a += np.diag(s.rng.standard_normal(n - abs(k)) * (s.rng.random(n - abs(k)) < 0.7), k)
        a += np.eye(n)
        sh = s.rng.permutation(n)
        a = a[np.ix_(sh, sh)]
        p = order(s, "cusolverSpXcsrsymrcmHost", a, base)
        sym = sps.csr_matrix((a != 0) | (a.T != 0))
        ref = reverse_cuthill_mckee(sym, symmetric_mode=True)
        b, bref = bandwidth(a[np.ix_(p, p)]), bandwidth(a[np.ix_(ref, ref)])
        e = max(e, b / max(bref, 1))
        g = grid(18)
        sh = s.rng.permutation(g.shape[0])
        nat = fill(g, np.arange(g.shape[0]))
        g = g[np.ix_(sh, sh)]
        for fn, extra in (("cusolverSpXcsrsymmdqHost", ()), ("cusolverSpXcsrsymamdHost", ()),
                          ("cusolverSpXcsrmetisndHost", (c_void_p(),))):
            p = order(s, fn, g, base, extra)
            e = max(e, fill(g, p) / nat)
    return e, 1.0


@case
def csrperm(s):
    """XcsrpermHost: B = A(p, q) with sorted columns, map carried along"""
    bad = 0
    for base in (0, 1):
        m, n = 23, 17
        a = s.rng.standard_normal((m, n)) * (s.rng.random((m, n)) < 0.3)
        v, ptr, col = csr(a, base)
        nnz = len(v)
        p = s.rng.permutation(m).astype(np.int32)
        q = s.rng.permutation(n).astype(np.int32)
        mp = np.arange(nnz, dtype=np.int32)
        d = s.descr(base)
        size = c_size_t()
        s.ok(s.l.cusolverSpXcsrperm_bufferSizeHost(s.h, m, n, nnz, d, hp(ptr), hp(col), hp(p), hp(q),
                                                   ctypes.byref(size)), "csrperm_bufferSizeHost")
        buf = np.zeros(max(size.value, 1), np.uint8)
        s.ok(s.l.cusolverSpXcsrpermHost(s.h, m, n, nnz, d, hp(ptr), hp(col), hp(p), hp(q), hp(mp), hp(buf)),
             "csrpermHost")
        s.l.cusparseDestroyMatDescr(d)
        ref = a[np.ix_(p, q)]
        rv, rptr, rcol = csr(ref, base)
        bad += not (np.array_equal(ptr, rptr) and np.array_equal(col, rcol) and np.array_equal(v[mp], rv))
    return float(bad), 0.0


@case
def zfd(s):
    """csrzfdHost: A(P, :) has a zero-free diagonal; numnz is the structural rank (scipy's matching)"""
    bad = 0
    for p, dt, rt, tol in TYPES:
        for base in (0, 1):
            n = 40
            a = cplx(s, s.rng.standard_normal((n, n)) * (s.rng.random((n, n)) < 0.06), dt)
            a = a + np.eye(n)
            a = a[s.rng.permutation(n)]
            singular = a.copy()
            singular[:, 3] = 0  # an empty column: structural rank n - 1
            singular[5, 3] = 0.0
            for mat, full in ((a, True), (singular, False)):
                v, ptr, col = csr(mat, base)
                v = v.astype(dt)
                perm = np.full(n, -1, np.int32)
                numnz = c_int(-1)
                d = s.descr(base)
                s.ok(getattr(s.l, "cusolverSp%scsrzfdHost" % p)(s.h, n, len(v), d, hp(v), hp(ptr), hp(col), hp(perm),
                                                                 ctypes.byref(numnz)), "csrzfdHost")
                s.l.cusparseDestroyMatDescr(d)
                rank = int(np.sum(maximum_bipartite_matching(sps.csr_matrix(mat != 0), perm_type="column") >= 0))
                bad += sorted(perm) != list(range(n))
                bad += numnz.value != rank
                diag = mat[perm, np.arange(n)] != 0
                bad += int(diag.sum()) != numnz.value
                if full:
                    bad += not diag.all()
    return float(bad), 0.0


def scalar(dt, rt, v):
    if np.issubdtype(dt, np.complexfloating):
        return (C32 if rt is c_float else C64)(v.real, v.imag), (C32 if rt is c_float else C64)
    return rt(v.real), rt


def ptrs(s, host, *xs):
    return [hp(x) if host else s.dev(x) for x in xs]


def fetch(s, host, x, p):
    return x.copy() if host else s.get(p, x.dtype, len(x))


@case
def qr_low(s):
    """csrqr Analysis / BufferInfo / Setup (shift mu) / Factor (with b) / ZeroPivot / Solve against lstsq; 120 x 80
    by the sparse (multifrontal) factorization, the reflectors kept for Solve's new b"""
    e = 0.0
    bad = 0
    for p, dt, rt, tol in TYPES:
        for host in (False, True):
            for base, (m, n) in [(b_, mn) for b_ in (0, 1) for mn in ((29, 18), (120, 80))]:
                hs = "Host" if host else ""
                a = cplx(s, s.rng.standard_normal((m, n)) * (s.rng.random((m, n)) < 0.3), dt)
                a[np.arange(n), np.arange(n)] += 3
                mu = complex(s.rng.standard_normal(), s.rng.standard_normal() if np.issubdtype(dt, np.complexfloating) else 0)
                v, ptr, col = csr(a, base)
                v = v.astype(dt)
                b = cplx(s, s.rng.standard_normal(m), dt).astype(dt)
                b2 = cplx(s, s.rng.standard_normal(m), dt).astype(dt)
                x, x2 = np.zeros(n, dt), np.zeros(n, dt)
                pv, pp, pc, pb, pb2, px, px2 = ptrs(s, host, v, ptr, col, b, b2, x, x2)
                d = s.descr(base)
                info = c_void_p()
                s.ok(getattr(s.l, "cusolverSpCreateCsrqrInfo" + hs)(ctypes.byref(info)), "CreateCsrqrInfo")
                s.ok(getattr(s.l, "cusolverSpXcsrqrAnalysis" + hs)(s.h, m, n, len(v), d, pp, pc, info), "Analysis")
                internal, work = c_size_t(), c_size_t()
                s.ok(getattr(s.l, "cusolverSp%scsrqrBufferInfo%s" % (p, hs))(
                    s.h, m, n, len(v), d, pv, pp, pc, info, ctypes.byref(internal), ctypes.byref(work)), "BufferInfo")
                buf = ptrs(s, host, np.zeros(max(work.value, 1), np.uint8))[0]
                muv, mt = scalar(dt, rt, mu)
                f = getattr(s.l, "cusolverSp%scsrqrSetup%s" % (p, hs))
                f.argtypes = [c_void_p, c_int, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, mt, c_void_p]
                s.ok(f(s.h, m, n, len(v), d, pv, pp, pc, muv, info), "Setup")
                s.ok(getattr(s.l, "cusolverSp%scsrqrFactor%s" % (p, hs))(s.h, m, n, len(v), pb, px, info, buf), "Factor")
                pos = c_int(-7)
                zp = getattr(s.l, "cusolverSp%scsrqrZeroPivot%s" % (p, hs))
                zp.argtypes = [c_void_p, c_void_p, rt, c_void_p]
                s.ok(zp(s.h, info, 1e-6, ctypes.byref(pos)), "ZeroPivot")
                bad += pos.value != -1
                s.ok(getattr(s.l, "cusolverSp%scsrqrSolve%s" % (p, hs))(s.h, m, n, pb2, px2, info, buf), "Solve")
                sh = a.astype(np.complex128)
                sh[np.arange(n), np.arange(n)] -= mu if np.issubdtype(dt, np.complexfloating) else mu.real
                for xv, xp, bv in ((x, px, b), (x2, px2, b2)):
                    got = fetch(s, host, xv, xp)
                    ref = np.linalg.lstsq(sh, bv.astype(np.complex128), rcond=None)[0]
                    e = max(e, np.abs(got - ref).max() / np.abs(ref).max() / tol)
                # a zero column j: R(j, j) = 0 without a shift
                z = a.copy()
                z[:, 5] = 0
                zv, zptr, zcol = csr(z, base)
                zv = zv.astype(dt)
                pv, pp, pc = ptrs(s, host, zv, zptr, zcol)
                s.ok(getattr(s.l, "cusolverSpXcsrqrAnalysis" + hs)(s.h, m, n, len(zv), d, pp, pc, info), "Analysis")
                s.ok(f(s.h, m, n, len(zv), d, pv, pp, pc, scalar(dt, rt, 0j)[0], info), "Setup")
                s.ok(getattr(s.l, "cusolverSp%scsrqrFactor%s" % (p, hs))(s.h, m, n, len(zv), None, None, info, buf),
                     "Factor")
                s.ok(zp(s.h, info, 1e-6, ctypes.byref(pos)), "ZeroPivot")
                bad += pos.value != 5
                s.ok(getattr(s.l, "cusolverSpDestroyCsrqrInfo" + hs)(info), "DestroyCsrqrInfo")
                s.l.cusparseDestroyMatDescr(d)
    return e + 1000 * bad, 50.0


@case
def chol_low(s):
    """csrchol Analysis / BufferInfo / Factor / ZeroPivot / Solve / Diag against numpy; an indefinite matrix's
    failing column"""
    e = 0.0
    bad = 0
    for p, dt, rt, tol in TYPES:
        for host in (False, True):
            for base in (0, 1):
                hs = "Host" if host else ""
                n = 26
                g = cplx(s, s.rng.standard_normal((n, n)) * (s.rng.random((n, n)) < 0.2), dt)
                a = g @ g.conj().T + n * np.eye(n)
                v, ptr, col = csr(a, base)
                v = v.astype(dt)
                b = cplx(s, s.rng.standard_normal(n), dt).astype(dt)
                x = np.zeros(n, dt)
                pv, pp, pc, pb, px = ptrs(s, host, v, ptr, col, b, x)
                d = s.descr(base)
                info = c_void_p()
                s.ok(getattr(s.l, "cusolverSpCreateCsrcholInfo" + hs)(ctypes.byref(info)), "CreateCsrcholInfo")
                s.ok(getattr(s.l, "cusolverSpXcsrcholAnalysis" + hs)(s.h, n, len(v), d, pp, pc, info), "Analysis")
                internal, work = c_size_t(), c_size_t()
                s.ok(getattr(s.l, "cusolverSp%scsrcholBufferInfo%s" % (p, hs))(
                    s.h, n, len(v), d, pv, pp, pc, info, ctypes.byref(internal), ctypes.byref(work)), "BufferInfo")
                buf = ptrs(s, host, np.zeros(max(work.value, 1), np.uint8))[0]
                fac = getattr(s.l, "cusolverSp%scsrcholFactor%s" % (p, hs))
                s.ok(fac(s.h, n, len(v), d, pv, pp, pc, info, buf), "Factor")
                zp = getattr(s.l, "cusolverSp%scsrcholZeroPivot%s" % (p, hs))
                zp.argtypes = [c_void_p, c_void_p, rt, c_void_p]
                pos = c_int(-7)
                s.ok(zp(s.h, info, 1e-6, ctypes.byref(pos)), "ZeroPivot")
                bad += pos.value != -1
                s.ok(getattr(s.l, "cusolverSp%scsrcholSolve%s" % (p, hs))(s.h, n, pb, px, info, buf), "Solve")
                ref = np.linalg.solve(a.astype(np.complex128), b.astype(np.complex128))
                e = max(e, np.abs(fetch(s, host, x, px) - ref).max() / np.abs(ref).max() / tol)
                if not host:
                    rdt = np.float32 if rt is c_float else np.float64
                    pd = s.dev(np.zeros(n, rdt))
                    s.ok(getattr(s.l, "cusolverSp%scsrcholDiag" % p)(s.h, info, pd), "Diag")
                    ld = np.diag(np.linalg.cholesky(a.astype(np.complex128))).real
                    e = max(e, np.abs(s.get(pd, rdt, n) - ld).max() / ld.max() / tol)
                # indefinite at column 3
                ind = np.diag(np.array([4, 4, 4, -1] + [4] * (n - 4), float)).astype(dt)
                iv, iptr, icol = csr(ind, base)
                iv = iv.astype(dt)
                pv, pp, pc = ptrs(s, host, iv, iptr, icol)
                s.ok(getattr(s.l, "cusolverSpXcsrcholAnalysis" + hs)(s.h, n, len(iv), d, pp, pc, info), "Analysis")
                s.ok(fac(s.h, n, len(iv), d, pv, pp, pc, info, buf), "Factor")
                s.ok(zp(s.h, info, 0.0, ctypes.byref(pos)), "ZeroPivot")
                bad += pos.value != 3
                s.ok(getattr(s.l, "cusolverSpDestroyCsrcholInfo" + hs)(info), "DestroyCsrcholInfo")
                s.l.cusparseDestroyMatDescr(d)
    return e + 1000 * bad, 50.0


@case
def lu_low(s):
    """csrluHost Analysis / BufferInfo / Factor / ZeroPivot / Solve / Nnz / Extract (L U = A(P, :))"""
    e = 0.0
    bad = 0
    for p, dt, rt, tol in TYPES:
        for base in (0, 1):
            for thr in (1.0, 0.1):
                n = 31
                a = cplx(s, s.rng.standard_normal((n, n)) * (s.rng.random((n, n)) < 0.25), dt) + np.eye(n)
                v, ptr, col = csr(a, base)
                v = v.astype(dt)
                b = cplx(s, s.rng.standard_normal(n), dt).astype(dt)
                x = np.zeros(n, dt)
                d = s.descr(base)
                info = c_void_p()
                s.ok(s.l.cusolverSpCreateCsrluInfoHost(ctypes.byref(info)), "CreateCsrluInfoHost")
                s.ok(s.l.cusolverSpXcsrluAnalysisHost(s.h, n, len(v), d, hp(ptr), hp(col), info), "Analysis")
                internal, work = c_size_t(), c_size_t()
                s.ok(getattr(s.l, "cusolverSp%scsrluBufferInfoHost" % p)(
                    s.h, n, len(v), d, hp(v), hp(ptr), hp(col), info, ctypes.byref(internal), ctypes.byref(work)),
                    "BufferInfo")
                buf = np.zeros(max(work.value, 1), np.uint8)
                fac = getattr(s.l, "cusolverSp%scsrluFactorHost" % p)
                fac.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, rt, c_void_p]
                s.ok(fac(s.h, n, len(v), d, hp(v), hp(ptr), hp(col), info, thr, hp(buf)), "Factor")
                zp = getattr(s.l, "cusolverSp%scsrluZeroPivotHost" % p)
                zp.argtypes = [c_void_p, c_void_p, rt, c_void_p]
                pos = c_int(-7)
                s.ok(zp(s.h, info, 1e-7, ctypes.byref(pos)), "ZeroPivot")
                bad += pos.value != -1
                s.ok(getattr(s.l, "cusolverSp%scsrluSolveHost" % p)(s.h, n, hp(b), hp(x), info, hp(buf)), "Solve")
                ref = np.linalg.solve(a.astype(np.complex128), b.astype(np.complex128))
                e = max(e, np.abs(x - ref).max() / np.abs(ref).max() / tol)
                nl, nu = c_int(), c_int()
                s.ok(s.l.cusolverSpXcsrluNnzHost(s.h, ctypes.byref(nl), ctypes.byref(nu), info), "Nnz")
                P, Q = np.zeros(n, np.int32), np.zeros(n, np.int32)
                lv, lp, lc = np.zeros(nl.value, dt), np.zeros(n + 1, np.int32), np.zeros(nl.value, np.int32)
                uv, up, uc = np.zeros(nu.value, dt), np.zeros(n + 1, np.int32), np.zeros(nu.value, np.int32)
                dl, du = s.descr(base), s.descr(base)
                s.ok(getattr(s.l, "cusolverSp%scsrluExtractHost" % p)(
                    s.h, hp(P), hp(Q), dl, hp(lv), hp(lp), hp(lc), du, hp(uv), hp(up), hp(uc), info, hp(buf)),
                    "Extract")
                L = sps.csr_matrix((lv, lc - base, lp - base), shape=(n, n)).toarray()
                U = sps.csr_matrix((uv, uc - base, up - base), shape=(n, n)).toarray()
                bad += not (np.allclose(np.tril(L), L) and np.allclose(np.triu(U), U) and np.allclose(np.diag(L), 1))
                bad += sorted(P) != list(range(n)) or list(Q) != list(range(n))
                pa = a[P][:, Q].astype(np.complex128)
                e = max(e, np.abs(L @ U - pa).max() / np.abs(pa).max() / tol)
                if thr == 1.0:
                    # partial pivoting: |L| <= 1
                    bad += np.abs(L).max() > 1 + 1e-6
                for x_ in (d, dl, du):
                    s.l.cusparseDestroyMatDescr(x_)
                s.ok(s.l.cusolverSpDestroyCsrluInfoHost(info), "DestroyCsrluInfoHost")
    return e + 1000 * bad, 50.0


def spcsr(a, base):
    a = sps.csr_matrix(a)
    a.sort_indices()
    return a.data.copy(), (a.indptr + base).astype(np.int32), (a.indices + base).astype(np.int32)


@case
def low_sparse(s):
    """csrchol (device and Host) and csrluHost above 32 rows, where they factor the sparse matrix in its own order:
    a 40 x 40 grid (Cholesky: Solve, Diag against numpy's factor, an indefinite matrix's failing column; LU: Solve,
    Extract with L U = A(P, :), partial pivoting's |L| <= 1, a threshold keeping more of the diagonal, an empty
    column's zero pivot)"""
    from scipy.sparse.linalg import spsolve
    e = 0.0
    bad = 0
    k = 40
    n = k * k
    t = sps.diags([-1.0, 2.5, -1.0], [-1, 0, 1], shape=(k, k))
    lap = (sps.kron(sps.eye(k), t) + sps.kron(t, sps.eye(k))).tocsr()
    skew = sps.triu(lap, 1) * 0.3
    for p, dt, rt, tol in TYPES:
        cx = np.issubdtype(dt, np.complexfloating)
        a = (lap + 1j * (skew - skew.T)) if cx else lap.copy()
        a = sps.csr_matrix(a).astype(dt)
        ac = a.astype(np.complex128).tocsc()
        ld = np.diag(np.linalg.cholesky(ac.toarray())).real
        for host in (False, True):
            hs = "Host" if host else ""
            base = int(host)
            v, ptr, col = spcsr(a, base)
            b = cplx(s, s.rng.standard_normal(n), dt).astype(dt)
            x = np.zeros(n, dt)
            pv, pp, pc, pb, px = ptrs(s, host, v, ptr, col, b, x)
            d = s.descr(base)
            info = c_void_p()
            s.ok(getattr(s.l, "cusolverSpCreateCsrcholInfo" + hs)(ctypes.byref(info)), "CreateCsrcholInfo")
            s.ok(getattr(s.l, "cusolverSpXcsrcholAnalysis" + hs)(s.h, n, len(v), d, pp, pc, info), "Analysis")
            internal, work = c_size_t(), c_size_t()
            s.ok(getattr(s.l, "cusolverSp%scsrcholBufferInfo%s" % (p, hs))(
                s.h, n, len(v), d, pv, pp, pc, info, ctypes.byref(internal), ctypes.byref(work)), "BufferInfo")
            buf = ptrs(s, host, np.zeros(max(work.value, 1), np.uint8))[0]
            fac = getattr(s.l, "cusolverSp%scsrcholFactor%s" % (p, hs))
            s.ok(fac(s.h, n, len(v), d, pv, pp, pc, info, buf), "Factor")
            zp = getattr(s.l, "cusolverSp%scsrcholZeroPivot%s" % (p, hs))
            zp.argtypes = [c_void_p, c_void_p, rt, c_void_p]
            pos = c_int(-7)
            s.ok(zp(s.h, info, 1e-6, ctypes.byref(pos)), "ZeroPivot")
            bad += pos.value != -1
            s.ok(getattr(s.l, "cusolverSp%scsrcholSolve%s" % (p, hs))(s.h, n, pb, px, info, buf), "Solve")
            ref = spsolve(ac, b.astype(np.complex128))
            e = max(e, np.abs(fetch(s, host, x, px) - ref).max() / np.abs(ref).max() / tol)
            if not host:
                rdt = np.float32 if rt is c_float else np.float64
                pd = s.dev(np.zeros(n, rdt))
                s.ok(getattr(s.l, "cusolverSp%scsrcholDiag" % p)(s.h, info, pd), "Diag")
                e = max(e, np.abs(s.get(pd, rdt, n) - ld).max() / ld.max() / tol)
            # indefinite from column 57 on
            dg = np.full(n, 4.0)
            dg[57] = -1.0
            ind = sps.csr_matrix(sps.diags(dg) + sps.diags([0.5, 0.5], [-1, 1], shape=(n, n))).astype(dt)
            iv, iptr, icol = spcsr(ind, base)
            pv, pp, pc = ptrs(s, host, iv, iptr, icol)
            s.ok(getattr(s.l, "cusolverSpXcsrcholAnalysis" + hs)(s.h, n, len(iv), d, pp, pc, info), "Analysis")
            s.ok(fac(s.h, n, len(iv), d, pv, pp, pc, info, buf), "Factor")
            s.ok(zp(s.h, info, 0.0, ctypes.byref(pos)), "ZeroPivot")
            bad += pos.value != 57
            s.ok(getattr(s.l, "cusolverSpDestroyCsrcholInfo" + hs)(info), "DestroyCsrcholInfo")
            s.l.cusparseDestroyMatDescr(d)
        # LU: the grid's pattern with random values and a weak diagonal, so that rows are exchanged
        g = sps.csr_matrix(lap, copy=True)
        g.data = s.rng.standard_normal(g.nnz)
        g = g + sps.diags(0.3 * s.rng.standard_normal(n))
        if cx:
            g = g + 1j * sps.csr_matrix((s.rng.standard_normal(g.nnz), g.indices, g.indptr), shape=g.shape)
        empty = sps.csr_matrix(g, copy=True).tolil()
        empty[:, 40] = 0
        empty = sps.csr_matrix(empty)
        empty.eliminate_zeros()
        fixed = {}
        for base in (0, 1):
            for thr, mat in ((1.0, g), (0.1, g), (1.0, empty)):
                a = sps.csr_matrix(mat).astype(dt)
                v, ptr, col = spcsr(a, base)
                b = cplx(s, s.rng.standard_normal(n), dt).astype(dt)
                x = np.zeros(n, dt)
                d = s.descr(base)
                info = c_void_p()
                s.ok(s.l.cusolverSpCreateCsrluInfoHost(ctypes.byref(info)), "CreateCsrluInfoHost")
                s.ok(s.l.cusolverSpXcsrluAnalysisHost(s.h, n, len(v), d, hp(ptr), hp(col), info), "Analysis")
                internal, work = c_size_t(), c_size_t()
                s.ok(getattr(s.l, "cusolverSp%scsrluBufferInfoHost" % p)(
                    s.h, n, len(v), d, hp(v), hp(ptr), hp(col), info, ctypes.byref(internal), ctypes.byref(work)),
                    "BufferInfo")
                buf = np.zeros(max(work.value, 1), np.uint8)
                fac = getattr(s.l, "cusolverSp%scsrluFactorHost" % p)
                fac.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, rt, c_void_p]
                s.ok(fac(s.h, n, len(v), d, hp(v), hp(ptr), hp(col), info, thr, hp(buf)), "Factor")
                zp = getattr(s.l, "cusolverSp%scsrluZeroPivotHost" % p)
                zp.argtypes = [c_void_p, c_void_p, rt, c_void_p]
                pos = c_int(-7)
                s.ok(zp(s.h, info, 0.0, ctypes.byref(pos)), "ZeroPivot")
                if mat is empty:
                    bad += pos.value != 40
                    s.ok(s.l.cusolverSpDestroyCsrluInfoHost(info), "DestroyCsrluInfoHost")
                    s.l.cusparseDestroyMatDescr(d)
                    continue
                bad += pos.value != -1
                s.ok(getattr(s.l, "cusolverSp%scsrluSolveHost" % p)(s.h, n, hp(b), hp(x), info, hp(buf)), "Solve")
                ac = a.astype(np.complex128).tocsc()
                ref = spsolve(ac, b.astype(np.complex128))
                e = max(e, np.abs(x - ref).max() / np.abs(ref).max() / tol)
                nl, nu = c_int(), c_int()
                s.ok(s.l.cusolverSpXcsrluNnzHost(s.h, ctypes.byref(nl), ctypes.byref(nu), info), "Nnz")
                P, Q = np.zeros(n, np.int32), np.zeros(n, np.int32)
                lv, lp, lc = np.zeros(nl.value, dt), np.zeros(n + 1, np.int32), np.zeros(nl.value, np.int32)
                uv, up, uc = np.zeros(nu.value, dt), np.zeros(n + 1, np.int32), np.zeros(nu.value, np.int32)
                dl, du = s.descr(base), s.descr(base)
                s.ok(getattr(s.l, "cusolverSp%scsrluExtractHost" % p)(
                    s.h, hp(P), hp(Q), dl, hp(lv), hp(lp), hp(lc), du, hp(uv), hp(up), hp(uc), info, hp(buf)),
                    "Extract")
                L = sps.csr_matrix((lv, lc - base, lp - base), shape=(n, n)).astype(np.complex128)
                U = sps.csr_matrix((uv, uc - base, up - base), shape=(n, n)).astype(np.complex128)
                bad += sps.triu(L, 1).nnz + sps.tril(U, -1).nnz
                bad += not np.allclose(L.diagonal(), 1)
                bad += sorted(P) != list(range(n)) or list(Q) != list(range(n))
                pa = ac.tocsr()[P]
                e = max(e, abs(L @ U - pa).max() / abs(pa).max() / tol)
                if thr == 1.0:
                    bad += abs(L).max() > 1 + 1e-6
                fixed[thr] = int((P == np.arange(n)).sum())
                for x_ in (d, dl, du):
                    s.l.cusparseDestroyMatDescr(x_)
                s.ok(s.l.cusolverSpDestroyCsrluInfoHost(info), "DestroyCsrluInfoHost")
            bad += fixed[0.1] <= fixed[1.0]
    return e + 1000 * bad, 50.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Sp(a.lib)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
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
            print("%-6s %-30s err %.3g (tol %.3g)" % ("PASS" if ok else "FAIL", c.__name__, e, t), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
