#!/usr/bin/env python3
"""ZLUDA's cuSOLVER / cuBLAS routines built from the factorizations (src/solver/extra.rs), against numpy, for
S / D / C / Z: the generalized eigenproblem (sygvd / hegvd and sygvj / hegvj, types 1 to 3, both triangles, with and
without vectors, a B that is not positive definite), potri, the iterative-refinement API's gesv / gels (several
precision pairs), cuBLAS's gelsBatched and the complex geqrfBatched.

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
