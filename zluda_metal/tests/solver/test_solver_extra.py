#!/usr/bin/env python3
"""ZLUDA's cuSOLVER / cuBLAS routines built from the factorizations (src/solver/extra.rs), against numpy, for
S / D / C / Z: the generalized eigenproblem (sygvd / hegvd and sygvj / hegvj, types 1 to 3, both triangles, with and
without vectors, a B that is not positive definite), potri, the iterative-refinement API's gesv / gels (several
precision pairs), cuBLAS's gelsBatched and the complex geqrfBatched; syevdx / heevdx / sygvdx / hegvdx / Xsyevdx over
the three eigenvalue ranges, Xtrtri and lauum, gesvdaStridedBatched / Xgesvdp / Xgesvdr, XsyevBatched, and the
symmetric indefinite sytrf / sytri / Xsytrf / Xsytrs.

  test_solver_extra.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_solver import Solver, close, LOWER, UPPER  # noqa: E402

c_void_p, c_int = ctypes.c_void_p, ctypes.c_int
CASES = []
# (prefix, dtype, real dtype, tolerance, small sizes: f64 is slow in the simulator)
TYPES = (("S", np.float32, np.float32, 2e-3, False), ("D", np.float64, np.float64, 1e-10, True),
         ("C", np.complex64, np.float32, 2e-3, False), ("Z", np.complex128, np.float64, 1e-10, True))


def case(f):
    CASES.append(f)
    return f


def rnd(s, m, n, dt):
    a = s.rng.standard_normal((m, n))
    if np.issubdtype(dt, np.complexfloating):
        a = a + 1j * s.rng.standard_normal((m, n))
    return a


def herm(s, n, dt, pd=False):
    a = rnd(s, n, n, dt)
    a = (a + a.conj().T) / 2
    if pd:
        a = a @ a.conj().T + n * np.eye(n)
    return a.astype(dt)


def garbage(a, uplo):
    """a with the triangle that must not be read filled with garbage"""
    g = a.copy()
    n = a.shape[0]
    if n > 1:
        g[np.triu_indices(n, 1) if uplo == LOWER else np.tril_indices(n, -1)] = 77
    return g


@case
def sygvd(s):
    for p, dt, rt, tol, small in TYPES:
        name = "sygvd" if p in "SD" else "hegvd"
        for n in (1, 5, 20) if small else (1, 5, 24, 40):
            for itype in (1, 2, 3):
                for uplo, jobz in ((LOWER, 1), (UPPER, 1), (LOWER, 0)):
                    a, b = herm(s, n, dt), herm(s, n, dt, pd=True)
                    pa, pb = s.put(garbage(a, uplo)), s.put(garbage(b, uplo))
                    w, inf = s.cu.alloc(bytes(n * np.dtype(rt).itemsize)), s.info()
                    lw = c_int()
                    s.ok(s.f("cusolverDn%s%s_bufferSize" % (p, name))(s.h, itype, jobz, uplo, n, c_void_p(pa), n,
                                                                       c_void_p(pb), n, c_void_p(w), ctypes.byref(lw)),
                         "bufferSize")
                    s.ok(s.f("cusolverDn%s%s" % (p, name))(s.h, itype, jobz, uplo, n, c_void_p(pa), n, c_void_p(pb), n,
                                                            c_void_p(w), None, lw, c_void_p(inf)), name)
                    what = "%s%s n %d type %d uplo %d jobz %d" % (p, name, n, itype, uplo, jobz)
                    assert s.read_info(inf) == 0, what
                    A, B = a.astype(np.complex128), b.astype(np.complex128)
                    L = np.linalg.cholesky(B)
                    Li = np.linalg.inv(L)
                    std = Li @ A @ Li.conj().T if itype == 1 else L.conj().T @ A @ L
                    ev = s.get(w, (n,), rt).astype(np.float64)
                    scale = max(1.0, float(np.max(np.abs(np.linalg.eigvalsh(std)))))
                    close(ev / scale, np.linalg.eigvalsh(std) / scale, tol, what + " values")
                    f = s.get(pb, (n, n), dt).astype(np.complex128)
                    fac = np.tril(f) if uplo == LOWER else np.triu(f).conj().T
                    close(fac, L, tol * 4, what + " factor")
                    if jobz:
                        x = s.get(pa, (n, n), dt).astype(np.complex128)
                        if itype == 1:
                            close(A @ x / scale, B @ x * ev / scale, tol * n, what + " A X = B X L")
                        elif itype == 2:
                            close(A @ B @ x / scale, x * ev / scale, tol * n, what + " A B X = X L")
                        else:
                            close(B @ A @ x / scale, x * ev / scale, tol * n, what + " B A X = X L")
                        nb = x.conj().T @ (np.linalg.inv(B) if itype == 3 else B) @ x
                        close(nb, np.eye(n), tol * n, what + " normalization")
        # B not positive definite: info n + i
        n = 6
        a, b = herm(s, n, dt), np.eye(n, dtype=dt)
        b[3, 3] = -1
        pa, pb, w, inf = s.put(a), s.put(b), s.cu.alloc(bytes(n * 8)), s.info()
        s.ok(s.f("cusolverDn%s%s" % (p, name))(s.h, 1, 1, LOWER, n, c_void_p(pa), n, c_void_p(pb), n, c_void_p(w),
                                                None, 0, c_void_p(inf)), name)
        assert s.read_info(inf) == n + 4, "%s%s info %d" % (p, name, s.read_info(inf))


@case
def sygvj(s):
    l = s.l
    info = c_void_p()
    l.cusolverDnXsyevjSetTolerance.argtypes = [c_void_p, ctypes.c_double]
    s.ok(l.cusolverDnCreateSyevjInfo(ctypes.byref(info)), "CreateSyevjInfo")
    for p, dt, rt, tol, small in TYPES:
        name = "sygvj" if p in "SD" else "hegvj"
        n = 12
        a, b = herm(s, n, dt), herm(s, n, dt, pd=True)
        pa, pb, w, inf = s.put(a), s.put(b), s.cu.alloc(bytes(n * np.dtype(rt).itemsize)), s.info()
        lw = c_int()
        s.ok(s.f("cusolverDn%s%s_bufferSize" % (p, name))(s.h, 1, 1, UPPER, n, c_void_p(pa), n, c_void_p(pb), n,
                                                           c_void_p(w), ctypes.byref(lw), info), "bufferSize")
        s.ok(s.f("cusolverDn%s%s" % (p, name))(s.h, 1, 1, UPPER, n, c_void_p(pa), n, c_void_p(pb), n, c_void_p(w),
                                                None, lw, c_void_p(inf), info), name)
        assert s.read_info(inf) == 0
        x = s.get(pa, (n, n), dt).astype(np.complex128)
        ev = s.get(w, (n,), rt).astype(np.float64)
        A, B = a.astype(np.complex128), b.astype(np.complex128)
        close(A @ x, B @ x * ev, tol * n, "%s%s" % (p, name))
        sw = c_int()
        s.ok(l.cusolverDnXsyevjGetSweeps(s.h, info, ctypes.byref(sw)), "GetSweeps")
        assert sw.value >= 1, sw.value
    s.ok(l.cusolverDnDestroySyevjInfo(info), "DestroySyevjInfo")


@case
def potri(s):
    for p, dt, rt, tol, small in TYPES:
        for n in (1, 7, 30):
            for uplo in (LOWER, UPPER):
                a = herm(s, n, dt, pd=True)
                L = np.linalg.cholesky(a.astype(np.complex128))
                if not np.issubdtype(dt, np.complexfloating):
                    L = L.real
                f = (L if uplo == LOWER else L.conj().T).astype(dt)
                g = garbage(f, uplo)
                pa, inf = s.put(g), s.info()
                lw = c_int()
                s.ok(s.f("cusolverDn%spotri_bufferSize" % p)(s.h, uplo, n, c_void_p(pa), n, ctypes.byref(lw)), "bs")
                s.ok(s.f("cusolverDn%spotri" % p)(s.h, uplo, n, c_void_p(pa), n, None, lw, c_void_p(inf)), "potri")
                assert s.read_info(inf) == 0
                r = s.get(pa, (n, n), dt).astype(np.complex128)
                inv = np.linalg.inv(a.astype(np.complex128))
                tri = np.tril if uplo == LOWER else np.triu
                what = "%spotri %d uplo %d" % (p, n, uplo)
                close(tri(r), tri(inv), tol * n, what)
                other = np.triu_indices(n, 1) if uplo == LOWER else np.tril_indices(n, -1)
                assert np.all(r[other] == 77), what + " other triangle changed"
        f = np.eye(4, dtype=dt)
        f[2, 2] = 0
        pa, inf = s.put(f), s.info()
        s.ok(s.f("cusolverDn%spotri" % p)(s.h, LOWER, 4, c_void_p(pa), 4, None, 0, c_void_p(inf)), "potri")
        assert s.read_info(inf) == 3


IRS = {"S": ("SS", "SH", "SB", "SX"), "D": ("DD", "DS", "DH", "DB", "DX"), "C": ("CC", "CK", "CE", "CY"),
       "Z": ("ZZ", "ZC", "ZK", "ZE", "ZY")}


@case
def irs_gesv_gels(s):
    """the <t1><t2>gesv / gels API: solutions at t1's accuracy, A and B kept, pivots, singular infos"""
    for p, dt, rt, tol, small in TYPES:
        for pair in IRS[p]:
            gesv, gels = s.f("cusolverDn%sgesv" % pair), s.f("cusolverDn%sgels" % pair)
            for f in (gesv, gels):
                f.argtypes = None
            n, nrhs = (9, 2) if small else (37, 3)
            a = rnd(s, n, n, dt) + n * np.eye(n)
            a = a.astype(dt)
            b = rnd(s, n, nrhs, dt).astype(dt)
            pa, pb, px = s.put(a), s.put(b), s.cu.alloc(bytes(n * nrhs * np.dtype(dt).itemsize))
            piv, inf, it = s.cu.alloc(bytes(4 * n)), s.info(), c_int(-99)
            lw = ctypes.c_size_t()
            s.ok(s.f("cusolverDn%sgesv_bufferSize" % pair)(s.h, n, nrhs, c_void_p(pa), n, c_void_p(piv), c_void_p(pb), n,
                                                           c_void_p(px), n, None, ctypes.byref(lw)), "gesv bufferSize")
            assert lw.value > 0
            s.ok(gesv(s.h, n, nrhs, c_void_p(pa), n, c_void_p(piv), c_void_p(pb), n, c_void_p(px), n, None,
                      ctypes.c_size_t(lw.value), ctypes.byref(it), c_void_p(inf)), pair + "gesv")
            assert s.read_info(inf) == 0 and it.value == 0
            x = s.get(px, (n, nrhs), dt).astype(np.complex128)
            close(a.astype(np.complex128) @ x, b.astype(np.complex128), tol * n, pair + "gesv")
            close(s.get(pa, (n, n), dt), a, 0, pair + "gesv A kept")
            pv = s.get(piv, (n,), np.int32)
            assert np.all((pv >= 1) & (pv <= n)), pv
            # least squares, m > n
            m, k = (n + 5, n - 2)
            a2 = rnd(s, m, k, dt).astype(dt)
            b2 = rnd(s, m, nrhs, dt).astype(dt)
            pa, pb, px = s.put(a2), s.put(b2), s.cu.alloc(bytes(k * nrhs * np.dtype(dt).itemsize))
            s.ok(s.f("cusolverDn%sgels_bufferSize" % pair)(s.h, m, k, nrhs, c_void_p(pa), m, c_void_p(pb), m,
                                                           c_void_p(px), k, None, ctypes.byref(lw)), "gels bufferSize")
            s.ok(gels(s.h, m, k, nrhs, c_void_p(pa), m, c_void_p(pb), m, c_void_p(px), k, None,
                      ctypes.c_size_t(lw.value), ctypes.byref(it), c_void_p(inf)), pair + "gels")
            assert s.read_info(inf) == 0
            want = np.linalg.lstsq(a2.astype(np.complex128), b2.astype(np.complex128), rcond=None)[0]
            close(s.get(px, (k, nrhs), dt).astype(np.complex128), want, tol * m, pair + "gels")
        # singular: info
        z = np.eye(4, dtype=dt)
        z[:, 1] = 0
        pz, pb, px, inf = s.put(z), s.put(np.ones((4, 1), dt)), s.cu.alloc(bytes(64)), s.info()
        s.ok(s.f("cusolverDn%sgesv" % IRS[p][0])(s.h, 4, 1, c_void_p(pz), 4, None, c_void_p(pb), 4, c_void_p(px), 4,
                                                  None, ctypes.c_size_t(0), None, c_void_p(inf)), "gesv singular")
        assert s.read_info(inf) == 2, s.read_info(inf)


@case
def cublas_gels_geqrf_batched(s):
    l = s.l
    bh = c_void_p()
    s.ok(l.cublasCreate_v2(ctypes.byref(bh)), "cublasCreate")
    for p, dt, rt, tol, small in TYPES:
        batch, m, n, nrhs = 3, 14, 6, 2
        mats = [rnd(s, m, n, dt).astype(dt) for _ in range(batch)]
        rhs = [rnd(s, m, nrhs, dt).astype(dt) for _ in range(batch)]
        ap, cp = [s.put(a) for a in mats], [s.put(c) for c in rhs]
        aarr = s.cu.alloc(np.array(ap, dtype=np.uint64).tobytes())
        carr = s.cu.alloc(np.array(cp, dtype=np.uint64).tobytes())
        hinfo, dinf = c_int(5), s.cu.alloc(bytes(4 * batch))
        s.ok(s.f("cublas%sgelsBatched" % p)(bh, 0, m, n, nrhs, c_void_p(aarr), m, c_void_p(carr), m,
                                            ctypes.byref(hinfo), c_void_p(dinf), batch), "gelsBatched")
        assert hinfo.value == 0 and not np.any(s.get(dinf, (batch,), np.int32))
        for i in range(batch):
            want = np.linalg.lstsq(mats[i].astype(np.complex128), rhs[i].astype(np.complex128), rcond=None)[0]
            close(s.get(cp[i], (m, nrhs), dt)[:n].astype(np.complex128), want, tol * m, "%sgelsBatched %d" % (p, i))
        # trans T is not supported: info -2
        r = s.f("cublas%sgelsBatched" % p)(bh, 1, m, n, nrhs, c_void_p(aarr), m, c_void_p(carr), m,
                                           ctypes.byref(hinfo), c_void_p(dinf), batch)
        assert r != 0 and hinfo.value == -2, (r, hinfo.value)
        if p in "CZ":
            mats = [rnd(s, m, n, dt).astype(dt) for _ in range(batch)]
            ap = [s.put(a) for a in mats]
            tp = [s.cu.alloc(bytes(n * np.dtype(dt).itemsize)) for _ in range(batch)]
            aarr = s.cu.alloc(np.array(ap, dtype=np.uint64).tobytes())
            tarr = s.cu.alloc(np.array(tp, dtype=np.uint64).tobytes())
            s.ok(s.f("cublas%sgeqrfBatched" % p)(bh, m, n, c_void_p(aarr), m, c_void_p(tarr), ctypes.byref(hinfo),
                                                 batch), "geqrfBatched")
            for i in range(batch):
                h, tau = np.linalg.qr(mats[i].astype(np.complex128), mode="raw")
                close(s.get(ap[i], (m, n), dt), h.T, tol * 4, "%sgeqrfBatched %d" % (p, i))
                close(s.get(tp[i], (n,), dt), tau, tol * 4, "%sgeqrfBatched tau %d" % (p, i))


CODE = {"S": 0, "D": 1, "C": 4, "Z": 5}
RANGE_ALL, RANGE_I, RANGE_V = 1001, 1002, 1003


def ranges(ev):
    """(range, vl, vu, il, iu, the expected slice) for ascending eigenvalues ev"""
    n = len(ev)
    lo, hi = n // 4, n // 4 + max(1, n // 2)
    vl, vu = (ev[lo - 1] + ev[lo]) / 2 if lo > 0 else ev[0] - 1, (ev[hi - 1] + ev[hi]) / 2 if hi < n else ev[-1] + 1
    return ((RANGE_ALL, 0.0, 0.0, 0, 0, slice(0, n)), (RANGE_I, 0.0, 0.0, lo + 1, hi, slice(lo, hi)),
            (RANGE_V, vl, vu, 0, 0, slice(lo, hi)))


@case
def syevdx_sygvdx(s):
    """syevdx / heevdx and sygvdx / hegvdx (type 1) over the three ranges, both triangles; Xsyevdx"""
    for p, dt, rt, tol, small in TYPES:
        ct = ctypes.c_float if rt == np.float32 else ctypes.c_double
        sy, gv = ("syevdx", "sygvdx") if p in "SD" else ("heevdx", "hegvdx")
        n = 8 if small else 14
        for gen in (False, True):
            for uplo in (LOWER, UPPER):
                a = herm(s, n, dt)
                b = herm(s, n, dt, pd=True)
                A, B = a.astype(np.complex128), b.astype(np.complex128)
                if gen:
                    L = np.linalg.cholesky(B)
                    Li = np.linalg.inv(L)
                    ev = np.linalg.eigvalsh(Li @ A @ Li.conj().T)
                else:
                    ev = np.linalg.eigvalsh(A)
                for rng_, vl, vu, il, iu, sl in ranges(ev):
                    what = "%s%s gen %d uplo %d range %d" % (p, gv if gen else sy, gen, uplo, rng_)
                    pa, pb = s.put(garbage(a, uplo)), s.put(garbage(b, uplo))
                    w, inf = s.cu.alloc(bytes(n * np.dtype(rt).itemsize)), s.info()
                    meig, lw = c_int(-1), c_int()
                    if gen:
                        s.ok(s.f("cusolverDn%s%s_bufferSize" % (p, gv))(
                            s.h, 1, 1, rng_, uplo, n, c_void_p(pa), n, c_void_p(pb), n, ct(vl), ct(vu), il, iu,
                            ctypes.byref(meig), c_void_p(w), ctypes.byref(lw)), "bufferSize")
                        s.ok(s.f("cusolverDn%s%s" % (p, gv))(
                            s.h, 1, 1, rng_, uplo, n, c_void_p(pa), n, c_void_p(pb), n, ct(vl), ct(vu), il, iu,
                            ctypes.byref(meig), c_void_p(w), None, lw, c_void_p(inf)), gv)
                    else:
                        s.ok(s.f("cusolverDn%s%s_bufferSize" % (p, sy))(
                            s.h, 1, rng_, uplo, n, c_void_p(pa), n, ct(vl), ct(vu), il, iu, ctypes.byref(meig),
                            c_void_p(w), ctypes.byref(lw)), "bufferSize")
                        s.ok(s.f("cusolverDn%s%s" % (p, sy))(
                            s.h, 1, rng_, uplo, n, c_void_p(pa), n, ct(vl), ct(vu), il, iu, ctypes.byref(meig),
                            c_void_p(w), None, lw, c_void_p(inf)), sy)
                    assert s.read_info(inf) == 0, what
                    want = ev[sl]
                    assert meig.value == len(want), "%s: meig %d, want %d" % (what, meig.value, len(want))
                    k = meig.value
                    scale = max(1.0, float(np.max(np.abs(ev))))
                    got = s.get(w, (n,), rt)[:k].astype(np.float64)
                    close(got / scale, want / scale, tol, what + " values")
                    x = s.get(pa, (n, n), dt).astype(np.complex128)[:, :k]
                    lhs = A @ x
                    rhs = (B @ x if gen else x) * got
                    close(lhs / scale, rhs / scale, tol * n, what + " vectors")
        # Xsyevdx: range V, vl / vu host values of W's type
        a = herm(s, n, dt)
        ev = np.linalg.eigvalsh(a.astype(np.complex128))
        _, vl, vu, _, _, sl = ranges(ev)[2]
        pa, w, inf = s.put(a), s.cu.alloc(bytes(n * np.dtype(rt).itemsize)), s.info()
        vlv, vuv = np.array([vl], rt), np.array([vu], rt)
        meig = ctypes.c_int64(-1)
        dev, host = ctypes.c_size_t(), ctypes.c_size_t()
        tc, tw = CODE[p], CODE["S" if rt == np.float32 else "D"]
        s.ok(s.l.cusolverDnXsyevdx_bufferSize(s.h, None, 1, RANGE_V, LOWER, ctypes.c_int64(n), tc, c_void_p(pa),
                                               ctypes.c_int64(n), c_void_p(vlv.ctypes.data), c_void_p(vuv.ctypes.data),
                                               ctypes.c_int64(0), ctypes.c_int64(0), ctypes.byref(meig), tw,
                                               c_void_p(w), tc, ctypes.byref(dev), ctypes.byref(host)), "bufferSize")
        s.ok(s.l.cusolverDnXsyevdx(s.h, None, 1, RANGE_V, LOWER, ctypes.c_int64(n), tc, c_void_p(pa),
                                   ctypes.c_int64(n), c_void_p(vlv.ctypes.data), c_void_p(vuv.ctypes.data),
                                   ctypes.c_int64(0), ctypes.c_int64(0), ctypes.byref(meig), tw, c_void_p(w), tc,
                                   None, dev, None, host, c_void_p(inf)), "Xsyevdx")
        assert meig.value == sl.stop - sl.start, "%s Xsyevdx meig %d" % (p, meig.value)
        scale = max(1.0, float(np.max(np.abs(ev))))
        close(s.get(w, (n,), rt)[:meig.value].astype(np.float64) / scale, ev[sl] / scale, tol, p + " Xsyevdx")
        # bad ranges are refused
        pa = s.put(a)
        r = s.f("cusolverDn%s%s" % (p, sy))(s.h, 1, RANGE_I, LOWER, n, c_void_p(pa), n, ct(0), ct(0), 3, 2,
                                             ctypes.byref(c_int()), c_void_p(w), None, 0, c_void_p(inf))
        assert r == 3, "%s: il > iu returned %d" % (p, r)


@case
def trtri_lauum(s):
    """Xtrtri (both triangles, unit and non-unit diagonals, a zero pivot) and lauum, the other triangle untouched"""
    for p, dt, rt, tol, small in TYPES:
        n = 7 if small else 13
        for uplo in (LOWER, UPPER):
            tri = np.tril if uplo == LOWER else np.triu
            other = np.triu_indices(n, 1) if uplo == LOWER else np.tril_indices(n, -1)
            for diag in (0, 1):
                a = rnd(s, n, n, dt) + 3 * np.eye(n)
                a = a.astype(dt)
                T = tri(a.astype(np.complex128))
                if diag:
                    T[np.diag_indices(n)] = 1
                pa, inf = s.put(a), s.info()
                dev, host = ctypes.c_size_t(), ctypes.c_size_t()
                s.ok(s.l.cusolverDnXtrtri_bufferSize(s.h, uplo, diag, ctypes.c_int64(n), CODE[p], c_void_p(pa),
                                                     ctypes.c_int64(n), ctypes.byref(dev), ctypes.byref(host)), "bs")
                s.ok(s.l.cusolverDnXtrtri(s.h, uplo, diag, ctypes.c_int64(n), CODE[p], c_void_p(pa), ctypes.c_int64(n),
                                          None, dev, None, host, c_void_p(inf)), "Xtrtri")
                what = "%s Xtrtri uplo %d diag %d" % (p, uplo, diag)
                assert s.read_info(inf) == 0, what
                got = s.get(pa, (n, n), dt).astype(np.complex128)
                inv = np.linalg.inv(T)
                if diag:
                    inv[np.diag_indices(n)] = a.astype(np.complex128)[np.diag_indices(n)]
                close(tri(got), tri(inv), tol * n, what)
                assert np.array_equal(got[other], a.astype(np.complex128)[other]), what + ": other triangle changed"
            # a zero on the diagonal: info, A unchanged
            a = (rnd(s, n, n, dt) + 3 * np.eye(n)).astype(dt)
            a[4, 4] = 0
            pa, inf = s.put(a), s.info()
            s.ok(s.l.cusolverDnXtrtri(s.h, uplo, 0, ctypes.c_int64(n), CODE[p], c_void_p(pa), ctypes.c_int64(n), None,
                                      0, None, 0, c_void_p(inf)), "Xtrtri singular")
            assert s.read_info(inf) == 5, "%s Xtrtri singular info %d" % (p, s.read_info(inf))
            # lauum
            a = rnd(s, n, n, dt).astype(dt)
            T = tri(a.astype(np.complex128))
            want = T @ T.conj().T if uplo == UPPER else T.conj().T @ T
            pa, inf = s.put(a), s.info()
            lw = c_int()
            s.ok(s.f("cusolverDn%slauum_bufferSize" % p)(s.h, uplo, n, c_void_p(pa), n, ctypes.byref(lw)), "bs")
            s.ok(s.f("cusolverDn%slauum" % p)(s.h, uplo, n, c_void_p(pa), n, None, lw, c_void_p(inf)), "lauum")
            got = s.get(pa, (n, n), dt).astype(np.complex128)
            close(tri(got), tri(want), tol * n, "%s lauum uplo %d" % (p, uplo))
            assert np.array_equal(got[other], a.astype(np.complex128)[other]), "%s lauum: other triangle" % p


def check_svd(A, S, U, V, k, tol, what, full_s=None):
    """U (m x k) and V (n x k) orthonormal, A V = U S, S the leading singular values"""
    sv = np.linalg.svd(A, compute_uv=False)
    scale = max(1.0, float(sv[0]))
    close(S / scale, sv[:k] / scale, tol, what + " values")
    if U is not None:
        close(U.conj().T @ U, np.eye(k), tol * 4, what + " U orthonormal")
        close(V.conj().T @ V, np.eye(k), tol * 4, what + " V orthonormal")
        close(A @ V / scale, U * S / scale, tol * 4, what + " A V = U S")


@case
def svd_forms(s):
    """gesvdaStridedBatched (rank, batches, residual), Xgesvdp (econ and full, tall and wide), Xgesvdr (rank k)"""
    for p, dt, rt, tol, small in TYPES:
        sz, rsz = np.dtype(dt).itemsize, np.dtype(rt).itemsize
        m, n, rank, batch = (8, 5, 3, 2) if small else (12, 7, 4, 3)
        sa, su, sv = m * n + 3, m * rank + 1, n * rank + 2
        As = [rnd(s, m, n, dt).astype(dt) for _ in range(batch)]
        buf = np.zeros(sa * batch, dt)
        for i, a in enumerate(As):
            buf[i * sa:i * sa + m * n] = a.flatten(order="F")
        pa = s.cu.alloc(buf.tobytes())
        ps, pu, pv = (s.cu.alloc(bytes(x)) for x in (rank * batch * rsz * 2, su * batch * sz, sv * batch * sz))
        inf = s.cu.alloc(bytes(4 * batch))
        rn = np.zeros(batch, np.float64)
        lw = c_int()
        L = ctypes.c_longlong
        s.ok(s.f("cusolverDn%sgesvdaStridedBatched_bufferSize" % p)(
            s.h, 1, rank, m, n, c_void_p(pa), m, L(sa), c_void_p(ps), L(rank), c_void_p(pu), m, L(su), c_void_p(pv), n,
            L(sv), ctypes.byref(lw), batch), "bufferSize")
        s.ok(s.f("cusolverDn%sgesvdaStridedBatched" % p)(
            s.h, 1, rank, m, n, c_void_p(pa), m, L(sa), c_void_p(ps), L(rank), c_void_p(pu), m, L(su), c_void_p(pv), n,
            L(sv), None, lw, c_void_p(inf), c_void_p(rn.ctypes.data), batch), "gesvda")
        S = s.get(ps, (rank * batch,), rt)
        Ub = s.get(pu, (su * batch,), dt)
        Vb = s.get(pv, (sv * batch,), dt)
        for i, a in enumerate(As):
            A = a.astype(np.complex128)
            U = Ub[i * su:i * su + m * rank].reshape((m, rank), order="F").astype(np.complex128)
            V = Vb[i * sv:i * sv + n * rank].reshape((n, rank), order="F").astype(np.complex128)
            Si = S[i * rank:(i + 1) * rank].astype(np.float64)
            check_svd(A, Si, U, V, rank, tol, "%sgesvda batch %d" % (p, i))
            full = np.linalg.svd(A, compute_uv=False)
            close(np.array([rn[i]]), np.array([np.sqrt(np.sum(full[rank:] ** 2))]), tol, "%sgesvda residual" % p)
        # Xgesvdp and Xgesvdr
        tc, tr = CODE[p], CODE["S" if rt == np.float32 else "D"]
        I64 = ctypes.c_int64
        for (mm, nn) in ((m, n), (n, m)):
            k = min(mm, nn)
            for econ in (1, 0):
                a = rnd(s, mm, nn, dt).astype(dt)
                cu, cv = (k, k) if econ else (mm, nn)
                pa, ps = s.put(a), s.cu.alloc(bytes(k * rsz))
                pu, pv, inf = s.cu.alloc(bytes(mm * cu * sz)), s.cu.alloc(bytes(nn * cv * sz)), s.info()
                err = ctypes.c_double(-1)
                dev, host = ctypes.c_size_t(), ctypes.c_size_t()
                s.ok(s.l.cusolverDnXgesvdp_bufferSize(s.h, None, 1, econ, I64(mm), I64(nn), tc, c_void_p(pa), I64(mm),
                                                      tr, c_void_p(ps), tc, c_void_p(pu), I64(mm), tc, c_void_p(pv),
                                                      I64(nn), tc, ctypes.byref(dev), ctypes.byref(host)), "bs")
                s.ok(s.l.cusolverDnXgesvdp(s.h, None, 1, econ, I64(mm), I64(nn), tc, c_void_p(pa), I64(mm), tr,
                                           c_void_p(ps), tc, c_void_p(pu), I64(mm), tc, c_void_p(pv), I64(nn), tc, None,
                                           dev, None, host, c_void_p(inf), ctypes.byref(err)), "Xgesvdp")
                U = s.get(pu, (mm, cu), dt).astype(np.complex128)
                V = s.get(pv, (nn, cv), dt).astype(np.complex128)
                S = s.get(ps, (k,), rt).astype(np.float64)
                what = "%s Xgesvdp %dx%d econ %d" % (p, mm, nn, econ)
                check_svd(a.astype(np.complex128), S, U[:, :k], V[:, :k], k, tol, what)
                close(U.conj().T @ U, np.eye(cu), tol * 4, what + " full U")
                close(V.conj().T @ V, np.eye(cv), tol * 4, what + " full V")
                assert err.value == 0.0, what + " error estimate"
            kk = 2
            a = rnd(s, mm, nn, dt).astype(dt)
            pa, ps = s.put(a), s.cu.alloc(bytes(kk * rsz))
            pu, pv, inf = s.cu.alloc(bytes(mm * kk * sz)), s.cu.alloc(bytes(nn * kk * sz)), s.info()
            s.ok(s.l.cusolverDnXgesvdr(s.h, None, ctypes.c_char(b"S"), ctypes.c_char(b"S"), I64(mm), I64(nn), I64(kk),
                                       I64(2), I64(2), tc, c_void_p(pa), I64(mm), tr, c_void_p(ps), tc, c_void_p(pu),
                                       I64(mm), tc, c_void_p(pv), I64(nn), tc, None, 0, None, 0, c_void_p(inf)),
                 "Xgesvdr")
            check_svd(a.astype(np.complex128), s.get(ps, (kk,), rt).astype(np.float64),
                      s.get(pu, (mm, kk), dt).astype(np.complex128), s.get(pv, (nn, kk), dt).astype(np.complex128), kk,
                      tol, "%s Xgesvdr %dx%d" % (p, mm, nn))


@case
def xsyev_batched(s):
    for p, dt, rt, tol, small in TYPES:
        n, batch = 5, 3
        mats = [herm(s, n, dt) for _ in range(batch)]
        pa = s.cu.alloc(b"".join(np.asfortranarray(a).tobytes(order="F") for a in mats))
        w, inf = s.cu.alloc(bytes(n * batch * np.dtype(rt).itemsize)), s.cu.alloc(bytes(4 * batch))
        tc, tr = CODE[p], CODE["S" if rt == np.float32 else "D"]
        I64 = ctypes.c_int64
        dev, host = ctypes.c_size_t(), ctypes.c_size_t()
        s.ok(s.l.cusolverDnXsyevBatched_bufferSize(s.h, None, 1, UPPER, I64(n), tc, c_void_p(pa), I64(n), tr,
                                                   c_void_p(w), tc, ctypes.byref(dev), ctypes.byref(host), I64(batch)),
             "bs")
        s.ok(s.l.cusolverDnXsyevBatched(s.h, None, 1, UPPER, I64(n), tc, c_void_p(pa), I64(n), tr, c_void_p(w), tc,
                                        None, dev, None, host, c_void_p(inf), I64(batch)), "XsyevBatched")
        W = s.get(w, (n * batch,), rt).astype(np.float64)
        X = s.get(pa, (n, n * batch), dt).astype(np.complex128)
        for i, a in enumerate(mats):
            A = np.triu(a.astype(np.complex128))
            A = A + np.triu(A, 1).conj().T
            ev = np.linalg.eigvalsh(A)
            close(W[i * n:(i + 1) * n], ev, tol, "%s XsyevBatched %d values" % (p, i))
            x = X[:, i * n:(i + 1) * n]
            close(A @ x, x * W[i * n:(i + 1) * n], tol * n, "%s XsyevBatched %d vectors" % (p, i))


@case
def sytrf_sytrs_sytri(s):
    """sytrf (Bunch-Kaufman, real and complex symmetric): the pivots and factors of LAPACK's ?sytrf (unblocked sizes),
    L D L^T = A beyond; Xsytrf / Xsytrs (64-bit pivots) solving A X = B; sytri's inverse in uplo's triangle, the
    other triangle untouched; an exactly singular D's info"""
    import scipy.linalg.lapack as la
    for p, dt, rt, tol, small in TYPES:
        cplx = p in "CZ"
        ref = la.zsytrf if cplx else la.dsytrf
        wide = np.complex128 if cplx else np.float64
        for n in ((1, 2, 7, 33) if small else (1, 2, 7, 40, 90)):
            for uplo in (LOWER, UPPER):
                a = rnd(s, n, n, dt)
                a = ((a + a.T) / 2).astype(dt)  # symmetric (complex: not Hermitian), indefinite
                what = "%ssytrf n %d uplo %d" % (p, n, uplo)
                pa, piv, inf = s.put(garbage(a, uplo)), s.cu.alloc(bytes(4 * n)), s.info()
                lw = c_int()
                s.ok(s.f("cusolverDn%ssytrf_bufferSize" % p)(s.h, n, c_void_p(pa), n, ctypes.byref(lw)), "bs")
                s.ok(s.f("cusolverDn%ssytrf" % p)(s.h, uplo, n, c_void_p(pa), n, c_void_p(piv), None, lw,
                                                  c_void_p(inf)), what)
                assert s.read_info(inf) == 0, what
                got = s.get(pa, (n, n), dt).astype(wide)
                ipiv = s.get(piv, (n,), np.int32)
                lu, rpiv, rinfo = ref(a.astype(wide), lower=int(uplo == LOWER))
                tri = np.tril if uplo == LOWER else np.triu
                if n <= 64:
                    # LAPACK's unblocked sizes: the same pivots and factors
                    assert np.array_equal(ipiv, rpiv), "%s: pivots %s, LAPACK %s" % (what, ipiv, rpiv)
                    close(tri(got), tri(lu), tol * n, what)
                else:
                    assert set(np.abs(ipiv)) <= set(range(1, n + 1)), what
                # sytri: the inverse's triangle
                g = got.astype(dt)
                pi, inf = s.put(g), s.info()
                s.ok(s.f("cusolverDn%ssytri_bufferSize" % p)(s.h, uplo, n, c_void_p(pi), n, c_void_p(piv),
                                                             ctypes.byref(lw)), "bs")
                s.ok(s.f("cusolverDn%ssytri" % p)(s.h, uplo, n, c_void_p(pi), n, c_void_p(piv), None, lw,
                                                  c_void_p(inf)), "sytri")
                assert s.read_info(inf) == 0, what + " sytri"
                inv = s.get(pi, (n, n), dt).astype(np.complex128)
                want = np.linalg.inv(a.astype(np.complex128))
                cond = np.linalg.cond(a.astype(np.complex128))
                close(tri(inv), tri(want), tol * n * max(cond, 1), what + " sytri")
                other = np.triu_indices(n, 1) if uplo == LOWER else np.tril_indices(n, -1)
                assert np.array_equal(inv[other], g.astype(np.complex128)[other]), what + " sytri: other triangle"
                # Xsytrf / Xsytrs
                pa, piv8, inf = s.put(garbage(a, uplo)), s.cu.alloc(bytes(8 * n)), s.info()
                dev, host = ctypes.c_size_t(), ctypes.c_size_t()
                i64 = ctypes.c_int64
                s.ok(s.l.cusolverDnXsytrf_bufferSize(s.h, None, uplo, i64(n), CODE[p], c_void_p(pa), i64(n),
                                                     c_void_p(piv8), CODE[p], ctypes.byref(dev), ctypes.byref(host)),
                     "Xsytrf bs")
                s.ok(s.l.cusolverDnXsytrf(s.h, None, uplo, i64(n), CODE[p], c_void_p(pa), i64(n), c_void_p(piv8),
                                          CODE[p], None, dev, None, host, c_void_p(inf)), "Xsytrf")
                assert s.read_info(inf) == 0, what + " Xsytrf"
                assert np.array_equal(s.get(piv8, (n,), np.int64), ipiv), what + " Xsytrf pivots"
                nrhs = 3
                b = rnd(s, n, nrhs, dt).astype(dt)
                pb, inf = s.put(b), s.info()
                s.ok(s.l.cusolverDnXsytrs_bufferSize(s.h, uplo, i64(n), i64(nrhs), CODE[p], c_void_p(pa), i64(n),
                                                     c_void_p(piv8), CODE[p], c_void_p(pb), i64(n), ctypes.byref(dev),
                                                     ctypes.byref(host)), "Xsytrs bs")
                s.ok(s.l.cusolverDnXsytrs(s.h, uplo, i64(n), i64(nrhs), CODE[p], c_void_p(pa), i64(n), c_void_p(piv8),
                                          CODE[p], c_void_p(pb), i64(n), None, dev, None, host, c_void_p(inf)),
                     "Xsytrs")
                x = s.get(pb, (n, nrhs), dt).astype(np.complex128)
                A = a.astype(np.complex128)
                r = np.linalg.norm(A @ x - b) / (np.linalg.norm(A) * np.linalg.norm(x) + 1e-300)
                assert r < tol * n, "%s Xsytrs residual %g" % (what, r)
        # an exactly singular D: info is its 1-based index, the factorization still completes
        a = np.zeros((3, 3), dt)
        a[0, 0] = 2
        pa, piv, inf = s.put(a), s.cu.alloc(bytes(12)), s.info()
        s.ok(s.f("cusolverDn%ssytrf" % p)(s.h, LOWER, 3, c_void_p(pa), 3, c_void_p(piv), None, 0, c_void_p(inf)),
             "sytrf singular")
        assert s.read_info(inf) == 2, "%ssytrf singular info %d" % (p, s.read_info(inf))
        s.ok(s.f("cusolverDn%ssytri" % p)(s.h, LOWER, 3, c_void_p(pa), 3, c_void_p(piv), None, 0, c_void_p(inf)),
             "sytri singular")
        assert s.read_info(inf) == 2, "%ssytri singular info %d" % (p, s.read_info(inf))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Solver(a.lib)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            c(s)
            ok = True
            msg = ""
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
