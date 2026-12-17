#!/usr/bin/env python3
"""ZLUDA's Householder reductions (src/solver/hh.rs) for S / D / C / Z: sytrd / hetrd against LAPACK's (scipy) and
Q^H A Q = T, orgtr / ungtr, ormtr / unmtr (both sides, both ops, both triangles) against the Q built from the
reflectors as LAPACK documents them, gebrd (Q^H A P = B from the reflectors, m >= n and m < n) and orgbr / ungbr
(A = Q B P^H from the generated Q and P^H).

  test_solver_hh.py [--lib LIB] [-k SUBSTR] [-v]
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

c_void_p, c_int = ctypes.c_void_p, ctypes.c_int
LEFT, RIGHT = 0, 1
OP_N, OP_T, OP_C = 0, 1, 2
CASES = []
# (prefix, dtype, real dtype, tolerance)
TYPES = (("S", np.float32, np.float32, 3e-5), ("D", np.float64, np.float64, 1e-13),
         ("C", np.complex64, np.float32, 3e-5), ("Z", np.complex128, np.float64, 1e-13))


def case(f):
    CASES.append(f)
    return f


def cplx(dt):
    return np.issubdtype(dt, np.complexfloating)


def rnd(s, m, n, dt):
    a = s.rng.standard_normal((m, n))
    if cplx(dt):
        a = a + 1j * s.rng.standard_normal((m, n))
    return a.astype(dt)


def near(x, y, tol, what, scale=None):
    x, y = np.asarray(x, np.complex128), np.asarray(y, np.complex128)
    sc = scale if scale is not None else max(1.0, float(np.max(np.abs(y))) if y.size else 1.0)
    err = float(np.max(np.abs(x - y))) if x.size else 0.0
    assert err <= tol * sc * 50, "%s: max error %g (scale %g)" % (what, err, sc)


def put_ld(s, a, ld, fill=77):
    """a (m x n) in device memory with leading dimension ld (the rows below m filled)"""
    m, n = a.shape
    b = np.full((ld, n), fill, a.dtype)
    b[:m] = a
    return s.put(b)


def refl(n, i, v, tau):
    """I - tau v v^H for v over rows i .. of n"""
    w = np.zeros(n, np.complex128)
    w[i:i + len(v)] = v
    return np.eye(n) - tau * np.outer(w, w.conj())


def tr_q(a, lower, tau):
    """sytrd's Q from its output (LAPACK's documentation): upper Q = H(n-1) ... H(1), v(1:i-1) in A(1:i-1, i+1)
    and v(i) = 1; lower Q = H(1) ... H(n-1), v(i+1) = 1 and v(i+2:n) in A(i+2:n, i)"""
    n = a.shape[0]
    q = np.eye(n, dtype=np.complex128)
    for i in range(n - 1):
        if lower:
            h = refl(n, i + 1, np.concatenate(([1], a[i + 2:, i])), tau[i])
            q = q @ h
        else:
            h = refl(n, 0, np.concatenate((a[:i, i + 1], [1])), tau[i])
            q = h @ q
    return q


def tri(d, e):
    return np.diag(d).astype(np.complex128) + np.diag(e, 1) + np.diag(e, -1)


def sytrd_run(s, p, dt, rt, n, uplo, lda):
    name = "sytrd" if p in "SD" else "hetrd"
    a = rnd(s, n, n, dt)
    a = (a + a.conj().T) / 2
    g = a.copy()
    if n > 1:
        g[np.triu_indices(n, 1) if uplo == LOWER else np.tril_indices(n, -1)] = 77
    pa = put_ld(s, g, lda)
    it, rs = np.dtype(dt).itemsize, np.dtype(rt).itemsize
    pd, pe, pt = s.cu.alloc(bytes(max(n, 1) * rs)), s.cu.alloc(bytes(max(n, 1) * rs)), s.cu.alloc(bytes(max(n, 1) * it))
    lw, inf = c_int(), s.info()
    s.ok(s.f("cusolverDn%s%s_bufferSize" % (p, name))(s.h, uplo, n, c_void_p(pa), lda, c_void_p(pd), c_void_p(pe),
                                                       c_void_p(pt), ctypes.byref(lw)), "bufferSize")
    w = s.cu.alloc(bytes(max(lw.value, 1) * it))
    s.ok(s.f("cusolverDn%s%s" % (p, name))(s.h, uplo, n, c_void_p(pa), lda, c_void_p(pd), c_void_p(pe), c_void_p(pt),
                                            c_void_p(w), lw, c_void_p(inf)), name)
    what = "%s%s n %d uplo %d" % (p, name, n, uplo)
    assert s.read_info(inf) == 0, what
    out = s.get(pa, (lda, n), dt)
    return a, g, out, s.get(pd, (n,), rt), s.get(pe, (max(n - 1, 0),), rt), s.get(pt, (max(n - 1, 0),), dt), \
        pa, pt, what


@case
def sytrd(s):
    for p, dt, rt, tol in TYPES:
        for n in (1, 2, 3, 6, 17, 40):
            for uplo in (LOWER, UPPER):
                lda = n + 3
                a, g, out, d, e, tau, _, _, what = sytrd_run(s, p, dt, rt, n, uplo, lda)
                assert np.all(out[n:] == 77), what + ": rows below n written"
                r = out[:n]
                # the other triangle as it was
                if n > 1:
                    idx = np.triu_indices(n, 1) if uplo == LOWER else np.tril_indices(n, -1)
                    assert np.all(r[idx] == 77), what + ": the other triangle written"
                # LAPACK's (in double precision)
                ref = (lapack.zhetrd if cplx(dt) else lapack.dsytrd)(g.astype(np.complex128 if cplx(dt) else
                                                                                np.float64), lower=uplo == LOWER)
                rc, rd, re, rtau, rinf = ref
                assert rinf == 0
                tri_idx = np.tril_indices(n) if uplo == LOWER else np.triu_indices(n)
                near(r[tri_idx], rc[tri_idx], tol, what + " A")
                near(d, rd, tol, what + " d")
                near(e, re, tol, what + " e")
                near(tau, rtau, tol, what + " tau")
                # Q^H A Q = T with Q from the reflectors
                q = tr_q(r.astype(np.complex128), uplo == LOWER, tau.astype(np.complex128))
                near(q.conj().T @ a @ q, tri(d, e), tol * n, what + " Q^H A Q")


@case
def orgtr_ormtr(s):
    for p, dt, rt, tol in TYPES:
        go, mo = ("orgtr", "ormtr") if p in "SD" else ("ungtr", "unmtr")
        it = np.dtype(dt).itemsize
        for n in (1, 2, 7, 23):
            for uplo in (LOWER, UPPER):
                lda = n + 2
                a, g, out, d, e, tau, pa, pt, what = sytrd_run(s, p, dt, rt, n, uplo, lda)
                q = tr_q(out[:n].astype(np.complex128), uplo == LOWER, tau.astype(np.complex128))
                # ormtr: both sides, N and T / C, C with ldc > m
                for side in (LEFT, RIGHT):
                    for trans in (OP_N, OP_C if cplx(dt) else OP_T):
                        m_, n_ = (n, 3) if side == LEFT else (4, n)
                        c = rnd(s, m_, n_, dt)
                        ldc = m_ + 1
                        pc = put_ld(s, c, ldc)
                        lw, inf = c_int(), s.info()
                        s.ok(s.f("cusolverDn%s%s_bufferSize" % (p, mo))(s.h, side, uplo, trans, m_, n_, c_void_p(pa),
                                                                         lda, c_void_p(pt), c_void_p(pc), ldc,
                                                                         ctypes.byref(lw)), "bufferSize")
                        w = s.cu.alloc(bytes(max(lw.value, 1) * it))
                        s.ok(s.f("cusolverDn%s%s" % (p, mo))(s.h, side, uplo, trans, m_, n_, c_void_p(pa), lda,
                                                              c_void_p(pt), c_void_p(pc), ldc, c_void_p(w), lw,
                                                              c_void_p(inf)), mo)
                        assert s.read_info(inf) == 0
                        op = q if trans == OP_N else q.conj().T
                        want = op @ c if side == LEFT else c @ op
                        got = s.get(pc, (ldc, n_), dt)
                        near(got[:m_], want, tol * n, "%s%s n %d uplo %d side %d trans %d" % (p, mo, n, uplo, side,
                                                                                              trans))
                        assert np.all(got[m_:] == 77), "%s%s wrote below m" % (p, mo)
                # orgtr: Q itself
                lw, inf = c_int(), s.info()
                s.ok(s.f("cusolverDn%s%s_bufferSize" % (p, go))(s.h, uplo, n, c_void_p(pa), lda, c_void_p(pt),
                                                                 ctypes.byref(lw)), "bufferSize")
                w = s.cu.alloc(bytes(max(lw.value, 1) * it))
                s.ok(s.f("cusolverDn%s%s" % (p, go))(s.h, uplo, n, c_void_p(pa), lda, c_void_p(pt), c_void_p(w), lw,
                                                      c_void_p(inf)), go)
                assert s.read_info(inf) == 0
                got = s.get(pa, (lda, n), dt)
                wq = "%s%s n %d uplo %d" % (p, go, n, uplo)
                near(got[:n], q, tol * n, wq)
                near(got[:n].conj().T @ got[:n], np.eye(n), tol * n, wq + " Q^H Q")
                near(got[:n].conj().T @ a @ got[:n], tri(d, e), tol * n, wq + " Q^H A Q")
                assert np.all(got[n:] == 77), wq + " wrote below n"


def br_qp(a, tq, tp):
    """gebrd's Q (m x m) and P (n x n) from its output: Q = H(1) H(2) ..., P = G(1) G(2) ...; m >= n: v(i+1:m) in
    A(i+1:m, i), u(i+2:n) conjugated in A(i, i+2:n); m < n: v(i+2:m) in A(i+2:m, i), u(i+1:n) conjugated in
    A(i, i+1:n)"""
    m, n = a.shape
    q, p = np.eye(m, dtype=np.complex128), np.eye(n, dtype=np.complex128)
    for i in range(min(m, n)):
        if m >= n:
            q = q @ refl(m, i, np.concatenate(([1], a[i + 1:, i])), tq[i])
            if i < n - 1:
                p = p @ refl(n, i + 1, np.concatenate(([1], a[i, i + 2:].conj())), tp[i])
        else:
            p = p @ refl(n, i, np.concatenate(([1], a[i, i + 1:].conj())), tp[i])
            if i < m - 1:
                q = q @ refl(m, i + 1, np.concatenate(([1], a[i + 2:, i])), tq[i])
    return q, p


@case
def gebrd_orgbr(s):
    for p, dt, rt, tol in TYPES:
        gb = "orgbr" if p in "SD" else "ungbr"
        it, rs = np.dtype(dt).itemsize, np.dtype(rt).itemsize
        for m, n in ((1, 1), (1, 4), (4, 1), (2, 2), (5, 3), (3, 5), (8, 8), (21, 13), (13, 21)):
            k = min(m, n)
            a = rnd(s, m, n, dt)
            lda = m + 2
            pa = put_ld(s, a, lda)
            pd, pe = s.cu.alloc(bytes(k * rs)), s.cu.alloc(bytes(max(k, 1) * rs))
            pq, pp = s.cu.alloc(bytes(k * it)), s.cu.alloc(bytes(k * it))
            lw, inf = c_int(), s.info()
            s.ok(s.f("cusolverDn%sgebrd_bufferSize" % p)(s.h, m, n, ctypes.byref(lw)), "bufferSize")
            w = s.cu.alloc(bytes(max(lw.value, 1) * it))
            s.ok(s.f("cusolverDn%sgebrd" % p)(s.h, m, n, c_void_p(pa), lda, c_void_p(pd), c_void_p(pe), c_void_p(pq),
                                               c_void_p(pp), c_void_p(w), lw, c_void_p(inf)), "gebrd")
            what = "%sgebrd %d x %d" % (p, m, n)
            assert s.read_info(inf) == 0, what
            out = s.get(pa, (lda, n), dt)
            assert np.all(out[m:] == 77), what + ": rows below m written"
            r = out[:m].astype(np.complex128)
            d, e = s.get(pd, (k,), rt), s.get(pe, (k - 1,), rt)
            tq, tp = s.get(pq, (k,), dt).astype(np.complex128), s.get(pp, (k,), dt).astype(np.complex128)
            b = np.diag(d).astype(np.complex128) + (np.diag(e, 1) if m >= n else np.diag(e, -1))
            q, pm = br_qp(r, tq, tp)
            near(q.conj().T @ a @ pm, np.pad(b, ((0, m - k), (0, n - k))), tol * max(m, n), what + " Q^H A P")
            # the diagonal and the band in A are d and e
            near(np.diag(r)[:k], d, tol, what + " diag")
            # orgbr: Q's first k columns (side LEFT) and P^H's first k rows (side RIGHT)
            res = {}
            for side in (LEFT, RIGHT):
                # LEFT: Q's first k columns (gebrd of an m x n: orgbr's k = n; m < n takes its m < k branch);
                # RIGHT: P^H's first k rows (orgbr's k = m; m >= n takes its k >= n branch)
                mm, nn, kk = (m, k, n) if side == LEFT else (k, n, m)
                ldo = mm + 1
                src = np.full((ldo, nn), 77, dt)
                src[:mm] = out[:mm, :nn]
                po = s.put(src)
                lw, inf = c_int(), s.info()
                ptau = pq if side == LEFT else pp
                s.ok(s.f("cusolverDn%s%s_bufferSize" % (p, gb))(s.h, side, mm, nn, kk, c_void_p(po), ldo,
                                                                 c_void_p(ptau), ctypes.byref(lw)), "bufferSize")
                w = s.cu.alloc(bytes(max(lw.value, 1) * it))
                s.ok(s.f("cusolverDn%s%s" % (p, gb))(s.h, side, mm, nn, kk, c_void_p(po), ldo, c_void_p(ptau),
                                                      c_void_p(w), lw, c_void_p(inf)), gb)
                assert s.read_info(inf) == 0
                got = s.get(po, (ldo, nn), dt)
                assert np.all(got[mm:] == 77), "%s%s side %d wrote below m" % (p, gb, side)
                res[side] = got[:mm].astype(np.complex128)
                wq = "%s%s %d x %d side %d" % (p, gb, m, n, side)
                if side == LEFT:
                    near(res[side], q[:, :k], tol * m, wq)
                else:
                    near(res[side], pm.conj().T[:k], tol * n, wq)
            near(res[LEFT] @ b @ res[RIGHT], a, tol * max(m, n), what + " Q B P^H")


@case
def bad_args(s):
    pa = s.put(np.zeros((4, 4), np.float32))
    lw = c_int()
    for r, what in (
            (s.f("cusolverDnSsytrd")(s.h, 2, 4, c_void_p(pa), 4, c_void_p(pa), c_void_p(pa), c_void_p(pa), None, 0,
                                     None), "sytrd uplo"),
            (s.f("cusolverDnSsytrd")(s.h, LOWER, 4, c_void_p(pa), 3, c_void_p(pa), c_void_p(pa), c_void_p(pa), None, 0,
                                     None), "sytrd lda"),
            (s.f("cusolverDnSormtr")(s.h, LEFT, LOWER, 5, 4, 4, c_void_p(pa), 4, c_void_p(pa), c_void_p(pa), 4, None, 0,
                                     None), "ormtr trans"),
            (s.f("cusolverDnCunmtr")(s.h, LEFT, LOWER, OP_T, 2, 2, c_void_p(pa), 2, c_void_p(pa), c_void_p(pa), 2,
                                     None, 0, None), "unmtr T"),
            (s.f("cusolverDnSgebrd")(s.h, 4, 4, c_void_p(pa), 3, c_void_p(pa), c_void_p(pa), c_void_p(pa),
                                     c_void_p(pa), None, 0, None), "gebrd lda"),
            (s.f("cusolverDnSorgbr")(s.h, LEFT, 3, 4, 4, c_void_p(pa), 4, c_void_p(pa), None, 0, None), "orgbr n > m"),
            (s.f("cusolverDnSorgbr")(s.h, RIGHT, 4, 3, 4, c_void_p(pa), 4, c_void_p(pa), None, 0, None),
             "orgbr m > n"),
            (s.f("cusolverDnSorgbr")(s.h, LEFT, 4, 2, 4, c_void_p(pa), 4, c_void_p(pa), None, 0, None),
             "orgbr n < min(m, k)"),
            (s.f("cusolverDnSgebrd_bufferSize")(s.h, 4, 4, None), "bufferSize null")):
        assert r == 3, "%s returned %d, not 3 (invalid value)" % (what, r)
    # empty sizes do nothing
    s.ok(s.f("cusolverDnDsytrd")(s.h, LOWER, 0, None, 1, None, None, None, None, 0, None), "sytrd n 0")
    s.ok(s.f("cusolverDnDgebrd")(s.h, 0, 3, None, 1, None, None, None, None, None, 0, None), "gebrd m 0")
    s.ok(s.f("cusolverDnSgebrd_bufferSize")(s.h, 4, 4, ctypes.byref(lw)), "bufferSize")
    assert lw.value >= 1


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
