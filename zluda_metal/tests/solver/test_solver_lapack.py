#!/usr/bin/env python3
"""ZLUDA's LAPACK-shaped cusolverDn routines (src/solver/extra/lapack.rs): Xhetrf against LAPACK's ?hetrf / ?sytrf
(scipy: the same pivots and factors) and Xhetrs against numpy's solve, Xlarft against the product of the reflectors
built explicitly (FORWARD / BACKWARD, COLUMNWISE / ROWWISE, implied entries filled with junk, a zero tau), Xstedc
against numpy's eigvalsh and the eigenvector equations (COMPZ N / I / V, real and complex Z).

  test_solver_lapack.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np
import scipy.linalg.lapack as lapack

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_solver import Solver, LOWER, UPPER  # noqa: E402
from test_solver_more import TYPES, rnd, herm, near, tri  # noqa: E402

c_void_p, c_int, c_int64, c_size_t = ctypes.c_void_p, ctypes.c_int, ctypes.c_int64, ctypes.c_size_t
CASES = []
FORWARD, BACKWARD, COLUMNWISE, ROWWISE = 0, 1, 0, 1
COMP_N, COMP_I, COMP_V = 10, 11, 12


def case(f):
    CASES.append(f)
    return f


def lapack_hetrf(a, lower):
    """LAPACK's Bunch-Kaufman of a (as f64 / c128) via scipy"""
    if np.iscomplexobj(a):
        lu, piv, info = lapack.zhetrf(a.astype(np.complex128), lower=lower)
    else:
        lu, piv, info = lapack.dsytrf(a.astype(np.float64), lower=lower)
    return lu, piv, info


@case
def xhetrf_xhetrs(s):
    f, fs = s.f("cusolverDnXhetrf"), s.f("cusolverDnXhetrs")
    fb = s.f("cusolverDnXhetrf_bufferSize")
    params = c_void_p()
    s.ok(s.f("cusolverDnCreateParams")(ctypes.byref(params)), "params")
    for p, ta, tw, dt, rt, tol in TYPES:
        for n in (1, 2, 9, 33):
            for uplo in (LOWER, UPPER):
                a = herm(s, n, dt)
                # a small diagonal: 2 x 2 pivots
                a = a - np.diag(np.diag(a)) * 0.95
                if np.iscomplexobj(a):
                    a = a + np.diag(1j * s.rng.standard_normal(n)).astype(dt)  # imaginary diagonal: ignored
                lda = n + 1
                pa = s.put(np.vstack([tri(a, uplo), np.zeros((1, n), dt)]))
                piv, inf = s.cu.alloc(bytes(8 * n)), s.info()
                dev, host = c_size_t(), c_size_t()
                s.ok(fb(s.h, params, uplo, c_int64(n), ta, c_void_p(pa), c_int64(lda), c_void_p(piv), ta,
                        ctypes.byref(dev), ctypes.byref(host)), "bufferSize")
                s.ok(f(s.h, params, uplo, c_int64(n), ta, c_void_p(pa), c_int64(lda), c_void_p(piv), ta, None,
                       c_size_t(0), None, c_size_t(0), c_void_p(inf)), "Xhetrf")
                what = "%s Xhetrf n=%d uplo=%d" % (p, n, uplo)
                assert s.read_info(inf) == 0, what
                ah = a.copy()
                if np.iscomplexobj(ah):
                    ah[np.diag_indices(n)] = ah.diagonal().real
                lu, lpiv, linfo = lapack_hetrf(ah, uplo == LOWER)
                got_piv = s.get(piv, (n,), np.int64)
                assert np.array_equal(got_piv, lpiv), "%s: ipiv %s, LAPACK %s" % (what, got_piv, lpiv)
                fac = s.get(pa, (n, n), dt, ld=lda)
                m = np.tril(np.ones((n, n), bool)) if uplo == LOWER else np.triu(np.ones((n, n), bool))
                near(np.where(m, fac, 0), np.where(m, lu, 0), tol * n, what + " factors")
                # solve 3 right-hand sides
                b = rnd(s, n, 3, dt)
                pb = s.put(b)
                s.ok(fs(s.h, params, uplo, c_int64(n), c_int64(3), ta, c_void_p(pa), c_int64(lda), c_void_p(piv), ta,
                        c_void_p(pb), c_int64(n), None, c_size_t(0), None, c_size_t(0), c_void_p(inf)), "Xhetrs")
                x = s.get(pb, (n, 3), dt)
                want = np.linalg.solve(ah.astype(np.complex128), b.astype(np.complex128))
                cond = np.linalg.cond(ah.astype(np.complex128))
                near(x, want, tol * n * max(1.0, cond), what + " solve")
    # a zero pivot: info k + 1; ipiv entries out of range refused by Xhetrs; mismatched types
    n = 3
    a = np.zeros((n, n), np.complex128)
    a[0, 0] = 1
    pa, piv, inf = s.put(a), s.cu.alloc(bytes(8 * n)), s.info()
    s.ok(f(s.h, params, LOWER, c_int64(n), 5, c_void_p(pa), c_int64(n), c_void_p(piv), 5, None, c_size_t(0), None,
           c_size_t(0), c_void_p(inf)), "Xhetrf")
    assert s.read_info(inf) == 2, s.read_info(inf)
    bad = s.cu.alloc(np.array([1, 7, 1], np.int64).tobytes())
    pb = s.put(np.ones((n, 1), np.complex128))
    assert fs(s.h, params, LOWER, c_int64(n), c_int64(1), 5, c_void_p(pa), c_int64(n), c_void_p(bad), 5, c_void_p(pb),
              c_int64(n), None, c_size_t(0), None, c_size_t(0), c_void_p(inf)) == 3
    assert f(s.h, params, LOWER, c_int64(n), 5, c_void_p(pa), c_int64(n), c_void_p(piv), 4, None, c_size_t(0), None,
             c_size_t(0), c_void_p(inf)) == 9
    s.f("cusolverDnDestroyParams")(params)


def reflectors(s, n, k, dt, direct):
    """k reflector vectors (n x k, units at their places, zeros past them) and taus"""
    vc = rnd(s, n, k, dt)
    for i in range(k):
        u = i if direct == FORWARD else n - k + i
        vc[u, i] = 1
        if direct == FORWARD:
            vc[:u, i] = 0
        else:
            vc[u + 1:, i] = 0
    tau = rnd(s, k, 1, dt)[:, 0] * 0.5
    return vc, tau


@case
def xlarft(s):
    f, fb = s.f("cusolverDnXlarft"), s.f("cusolverDnXlarft_bufferSize")
    for p, ta, tw, dt, rt, tol in TYPES:
        for n, k in ((6, 3), (9, 9), (12, 1), (20, 7)):
            for direct in (FORWARD, BACKWARD):
                for storev in (COLUMNWISE, ROWWISE):
                    vc, tau = reflectors(s, n, k, dt, direct)
                    if k > 2:
                        tau[1] = 0
                    # the stored V: implied entries (units and zeros) as junk
                    junk = vc.copy()
                    for i in range(k):
                        u = i if direct == FORWARD else n - k + i
                        if direct == FORWARD:
                            junk[:u + 1, i] = 77
                        else:
                            junk[u:, i] = 77
                    if storev == COLUMNWISE:
                        stored, ldv = junk, n
                    else:
                        stored, ldv = junk.conj().T.copy(), k
                    pv, ptau = s.put(stored), s.put(tau)
                    pt = s.put(np.full((k, k), 55, dt))
                    dev, host = c_size_t(), c_size_t()
                    s.ok(fb(s.h, None, direct, storev, c_int64(n), c_int64(k), ta, c_void_p(pv), c_int64(ldv), ta,
                            c_void_p(ptau), ta, c_void_p(pt), c_int64(k), ta, ctypes.byref(dev), ctypes.byref(host)),
                         "bufferSize")
                    s.ok(f(s.h, None, direct, storev, c_int64(n), c_int64(k), ta, c_void_p(pv), c_int64(ldv), ta,
                           c_void_p(ptau), ta, c_void_p(pt), c_int64(k), ta, None, c_size_t(0), None, c_size_t(0)),
                         "Xlarft")
                    t = s.get(pt, (k, k), dt)
                    tmask = np.triu(np.ones((k, k), bool)) if direct == FORWARD else np.tril(np.ones((k, k), bool))
                    what = "%s Xlarft n=%d k=%d direct=%d storev=%d" % (p, n, k, direct, storev)
                    assert np.all(t[~tmask] == 55), what + ": wrote outside its triangle"
                    t = np.where(tmask, t, 0).astype(np.complex128)
                    v = vc.astype(np.complex128)
                    hs = [np.eye(n) - tau[i] * np.outer(v[:, i], v[:, i].conj()) for i in range(k)]
                    href = np.eye(n, dtype=np.complex128)
                    for h in (hs if direct == FORWARD else hs[::-1]):
                        href = href @ h
                    near(np.eye(n) - v @ t @ v.conj().T, href, tol * n, what)
    # bad arguments
    pv = s.put(np.zeros((4, 2)))
    assert f(s.h, None, 2, 0, c_int64(4), c_int64(2), 1, c_void_p(pv), c_int64(4), 1, c_void_p(pv), 1, c_void_p(pv),
             c_int64(2), 1, None, c_size_t(0), None, c_size_t(0)) == 3
    assert f(s.h, None, 0, 0, c_int64(4), c_int64(2), 1, c_void_p(pv), c_int64(4), 0, c_void_p(pv), 1, c_void_p(pv),
             c_int64(2), 1, None, c_size_t(0), None, c_size_t(0)) == 9


@case
def xstedc(s):
    f, fb = s.f("cusolverDnXstedc"), s.f("cusolverDnXstedc_bufferSize")
    for p, ta, tw, dt, rt, tol in TYPES:
        for n in (1, 2, 10, 64):
            d = s.rng.standard_normal(n)
            e = s.rng.standard_normal(max(n - 1, 0))
            if n > 6:
                e[3] = 0  # a split
                d[5] = d[4]  # a repeated diagonal
            T = np.diag(d) + np.diag(e, 1) + np.diag(e, -1)
            want = np.linalg.eigvalsh(T)
            for comp in (COMP_N, COMP_I, COMP_V):
                pd, pe = s.put(d.astype(rt)), s.put(np.concatenate([e, [0]]).astype(rt))
                q = None
                if comp == COMP_V:
                    q = np.linalg.qr(rnd(s, n, n, dt).astype(np.promote_types(dt, np.float64)))[0].astype(dt)
                pz = s.put(q if q is not None else np.zeros((n, n), dt))
                inf = s.info()
                dev, host = c_size_t(), c_size_t()
                s.ok(fb(s.h, None, comp, c_int64(n), tw, c_void_p(pd), c_void_p(pe), ta, c_void_p(pz), c_int64(n), ta,
                        ctypes.byref(dev), ctypes.byref(host)), "bufferSize")
                s.ok(f(s.h, None, comp, c_int64(n), tw, c_void_p(pd), c_void_p(pe), ta, c_void_p(pz), c_int64(n), ta,
                       None, c_size_t(0), None, c_size_t(0), c_void_p(inf)), "Xstedc")
                what = "%s Xstedc n=%d compz=%d" % (p, n, comp)
                assert s.read_info(inf) == 0, what
                w = s.get(pd, (n,), rt)
                near(w, want, tol * n, what + " eigenvalues")
                assert np.all(np.diff(w) >= 0), what + " ascending"
                if comp == COMP_N:
                    continue
                z = s.get(pz, (n, n), dt).astype(np.complex128)
                a = T if comp == COMP_I else q.astype(np.complex128) @ T @ q.astype(np.complex128).conj().T
                near(a @ z - z * w, np.zeros((n, n)), tol * n, what + " residual",
                     scale=max(1.0, float(np.max(np.abs(w)))))
                near(z.conj().T @ z, np.eye(n), tol * n, what + " orthonormal")
    # D's type must be Z's real type; bad compz
    pd = s.put(np.ones(3))
    assert f(s.h, None, COMP_N, c_int64(3), 0, c_void_p(pd), c_void_p(pd), 5, c_void_p(pd), c_int64(3), 5, None,
             c_size_t(0), None, c_size_t(0), None) == 9
    assert f(s.h, None, 13, c_int64(3), 1, c_void_p(pd), c_void_p(pd), 1, c_void_p(pd), c_int64(3), 1, None,
             c_size_t(0), None, c_size_t(0), None) == 3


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
