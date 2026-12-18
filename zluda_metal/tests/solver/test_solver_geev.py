#!/usr/bin/env python3
"""ZLUDA's cusolverDnXgeev (src/solver/geev.rs) for real and complex, single and double precision, against numpy:
the eigenvalues as a set (real A: conjugate pairs together, positive imaginary part first, real eigenvalues with
imaginary part exactly 0), A V = V diag(W) for the right eigenvectors (real A: LAPACK's real format, as CuPy's
linalg.eig unpacks it), U^H A = diag(W) U^H for the left ones, unit norm and largest component real; matrices with
complex eigenvalues, repeated ones, a triangular one, a badly scaled one (balancing), a rotation (all complex), a
permutation, the zero matrix and n = 1; and the argument checks.

  test_solver_geev.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_solver import Solver  # noqa: E402

c_void_p, c_int, c_int64, c_size_t = ctypes.c_void_p, ctypes.c_int, ctypes.c_int64, ctypes.c_size_t
CASES = []
R32, R64, C32, C64 = 0, 1, 4, 5
# (cuda type, dtype, complex type, complex dtype, tolerance)
TYPES = ((R32, np.float32, C32, np.complex64, 2e-5), (R64, np.float64, C64, np.complex128, 1e-13),
         (C32, np.complex64, C32, np.complex64, 2e-5), (C64, np.complex128, C64, np.complex128, 1e-13))
NOVECTOR, VECTOR = 0, 1


def case(f):
    CASES.append(f)
    return f


def setup(s):
    l = s.l
    l.cusolverDnXgeev_bufferSize.argtypes = [c_void_p, c_void_p, c_int, c_int, c_int64, c_int, c_void_p, c_int64,
                                             c_int, c_void_p, c_int, c_void_p, c_int64, c_int, c_void_p, c_int64,
                                             c_int, c_void_p, c_void_p]
    l.cusolverDnXgeev.argtypes = [c_void_p, c_void_p, c_int, c_int, c_int64, c_int, c_void_p, c_int64, c_int,
                                  c_void_p, c_int, c_void_p, c_int64, c_int, c_void_p, c_int64, c_int, c_void_p,
                                  c_size_t, c_void_p, c_size_t, c_void_p]
    if not hasattr(s, "params"):
        s.params = c_void_p()
        s.ok(l.cusolverDnCreateParams(ctypes.byref(s.params)), "CreateParams")


def unpack(w, v):
    """LAPACK's real format to complex vectors (as CuPy's linalg.eig does)"""
    n = len(w)
    out = np.zeros((n, n), np.complex128)
    j = 0
    while j < n:
        if w[j].imag != 0 and j + 1 < n:
            out[:, j] = v[:, j] + 1j * v[:, j + 1]
            out[:, j + 1] = v[:, j] - 1j * v[:, j + 1]
            j += 2
        else:
            out[:, j] = v[:, j]
            j += 1
    return out


def geev(s, t, a, jobvl, jobvr, ld_pad=0):
    ta, dt, tw, wdt, _ = t
    n = a.shape[0]
    lda = n + ld_pad
    buf = np.full((max(lda, 1), n), 55, dt)
    buf[:n] = a
    pa = s.put(buf)
    pw = s.cu.alloc(bytes(max(n, 1) * np.dtype(wdt).itemsize))
    ldv = max(n + 1, 1)
    pl = s.put(np.full((ldv, max(n, 1)), 99, dt))
    pr = s.put(np.full((ldv, max(n, 1)), 99, dt))
    dev, host = c_size_t(), c_size_t()
    s.ok(s.l.cusolverDnXgeev_bufferSize(s.h, s.params, jobvl, jobvr, n, ta, pa, lda, tw, pw, ta, pl, ldv, ta, pr, ldv,
                                        ta, ctypes.byref(dev), ctypes.byref(host)), "Xgeev_bufferSize")
    bd = s.cu.alloc(bytes(max(dev.value, 1)))
    bh = ctypes.create_string_buffer(max(host.value, 1))
    inf = s.info()
    s.ok(s.l.cusolverDnXgeev(s.h, s.params, jobvl, jobvr, n, ta, pa, lda, tw, pw, ta, pl, ldv, ta, pr, ldv, ta, bd,
                             dev.value, ctypes.cast(bh, c_void_p), host.value, inf), "Xgeev")
    info = s.read_info(inf)
    after = s.get(pa, (max(lda, 1), n), dt)
    assert np.array_equal(after[:n], a) and np.all(after[n:] == 55), "Xgeev changed A"
    w = s.get(pw, (n,), wdt).astype(np.complex128)
    vl = s.get(pl, (ldv, max(n, 1)), dt)
    vr = s.get(pr, (ldv, max(n, 1)), dt)
    if jobvl == NOVECTOR:
        assert np.all(vl == 99), "VL written with jobvl NOVECTOR"
    if jobvr == NOVECTOR:
        assert np.all(vr == 99), "VR written with jobvr NOVECTOR"
    assert np.all(vl[n:] == 99) and np.all(vr[n:] == 99), "rows below n of VL / VR written"
    real = ta in (R32, R64)
    cv = (lambda v: unpack(w, v[:n, :n].astype(np.float64))) if real else (lambda v: v[:n, :n].astype(np.complex128))
    return info, w, cv(vl), cv(vr)


def check(t, a, w, vl, vr, jobvl, jobvr, what, tol_scale=1.0):
    ta, dt, _, _, tol = t
    n = a.shape[0]
    tol = tol * tol_scale
    A = a.astype(np.complex128)
    nrm = max(np.linalg.norm(A, 2), 1e-300) if n else 1.0
    ref = np.linalg.eigvals(A)
    # the eigenvalues as a multiset (greedy matching), errors relative to ||A||
    left = list(ref)
    for x in w:
        k = int(np.argmin([abs(x - y) for y in left]))
        assert abs(x - left[k]) <= max(tol, 1e-300) * nrm * 50 * max(1, n) ** 0.5 + 1e-30 or \
            abs(x - left[k]) <= np.sqrt(tol) * nrm * 5, "%s: eigenvalue %s vs %s" % (what, x, left[k])
        left.pop(k)
    if ta in (R32, R64):
        j = 0
        while j < n:
            if w[j].imag != 0:
                assert w[j].imag > 0 and j + 1 < n and w[j + 1] == np.conj(w[j]), "%s: pair at %d: %s %s" % (
                    what, j, w[j], w[j + 1] if j + 1 < n else None)
                j += 2
            else:
                j += 1
    for job, v, side in ((jobvr, vr, "right"), (jobvl, vl, "left")):
        if job != VECTOR:
            continue
        for j in range(n):
            x = v[:, j]
            assert abs(np.linalg.norm(x) - 1) < tol * 50, "%s: %s vector %d norm %g" % (what, side, j, np.linalg.norm(x))
            # a component of largest magnitude (up to rounding: ties) is real
            big = np.abs(x) >= np.max(np.abs(x)) * (1 - tol * 100)
            assert np.min(np.abs(x[big].imag)) <= tol * 10, "%s: %s vector %d largest component not real" % (
                what, side, j)
            res = A @ x - w[j] * x if side == "right" else x.conj() @ A - w[j] * x.conj()
            assert np.linalg.norm(res) <= tol * nrm * 100 * max(1, n), "%s: %s vector %d residual %g" % (
                what, side, j, np.linalg.norm(res))


@case
def random(s):
    setup(s)
    for t in TYPES:
        ta, dt = t[0], t[1]
        for n in (1, 2, 3, 4, 7, 16, 33, 64):
            a = s.rng.standard_normal((n, n))
            if ta in (C32, C64):
                a = a + 1j * s.rng.standard_normal((n, n))
            a = a.astype(dt)
            for jobvl, jobvr in ((NOVECTOR, VECTOR), (NOVECTOR, NOVECTOR), (VECTOR, VECTOR), (VECTOR, NOVECTOR)):
                if n > 16 and (jobvl, jobvr) not in ((NOVECTOR, VECTOR),):
                    continue
                info, w, vl, vr = geev(s, t, a, jobvl, jobvr, ld_pad=2)
                what = "type %d n %d jobvl %d jobvr %d" % (ta, n, jobvl, jobvr)
                assert info == 0, what + " info %d" % info
                check(t, a, w, vl, vr, jobvl, jobvr, what)


@case
def special(s):
    setup(s)
    for t in TYPES:
        ta, dt = t[0], t[1]
        th = 0.7
        rot = np.array([[np.cos(th), -np.sin(th)], [np.sin(th), np.cos(th)]])
        mats = {
            "rotation": rot,
            "rotations": np.kron(np.eye(3), rot) + np.triu(np.ones((6, 6)), 2) * 0.1,
            "permutation": np.eye(5)[[1, 2, 3, 4, 0]],
            "triangular": np.triu(np.arange(1, 37).reshape(6, 6).astype(float)),
            "repeated": np.diag([2.0, 2.0, 2.0, -1.0, -1.0]) + np.diag([0.0, 0.0, 0.0, 0.0], 1),
            "zero": np.zeros((4, 4)),
            "scaled": np.array([[1, 1e6, 0, 0], [1e-6, 1, 1e6, 0], [0, 1e-6, 1, 1e6], [0, 0, 1e-6, 1.0]]),
            "companion": np.vstack([-np.array([[1.0, -10, 35, -50, 24][1:]]), np.eye(4)[:3]]),
            "1x1": np.array([[3.5]]),
        }
        if ta in (C32, C64):
            mats["complex diag"] = np.diag([1 + 2j, 1 - 2j, 3j, -1])
            mats["hermitian"] = (lambda m: m + m.conj().T)(np.arange(16).reshape(4, 4) * (1 + 0.5j))
        for name, m in mats.items():
            a = np.asarray(m).astype(dt)
            for jobvl, jobvr in ((NOVECTOR, VECTOR), (VECTOR, VECTOR)):
                if name == "repeated" and jobvl == VECTOR:
                    continue
                info, w, vl, vr = geev(s, t, a, jobvl, jobvr)
                what = "type %d %s jobvl %d" % (ta, name, jobvl)
                assert info == 0, what + " info %d" % info
                check(t, a, w, vl, vr, jobvl, jobvr, what, tol_scale=1e3 if name == "scaled" else 1.0)
                if name in ("rotation", "rotations") and ta in (R32, R64):
                    assert np.all(w.imag != 0), what + ": complex eigenvalues"
                if name == "triangular":
                    assert np.all(w.imag == 0) or ta in (C32, C64)


@case
def args(s):
    setup(s)
    a = s.put(np.eye(3, dtype=np.float64))
    w = s.cu.alloc(bytes(3 * 16))
    v = s.put(np.zeros((3, 3)))
    d, h = c_size_t(), c_size_t()
    for ta, tw, tv, tc, want in ((R64, R64, R64, R64, 9), (R64, C32, R64, R64, 9), (R64, C64, C64, R64, 9),
                                 (R64, C64, R64, R32, 9), (2, C64, 2, 2, 9)):
        r = s.l.cusolverDnXgeev_bufferSize(s.h, s.params, 0, 1, 3, ta, a, 3, tw, w, tv, v, 3, tv, v, 3, tc,
                                           ctypes.byref(d), ctypes.byref(h))
        assert r == want, "types %d %d %d %d returned %d" % (ta, tw, tv, tc, r)
    inf = s.info()
    for jobvl, jobvr, n, lda, ldv in ((2, 1, 3, 3, 3), (0, 1, -1, 3, 3), (0, 1, 3, 2, 3), (0, 1, 3, 3, 2),
                                      (1, 0, 3, 3, 2)):
        r = s.l.cusolverDnXgeev(s.h, s.params, jobvl, jobvr, n, R64, a, lda, C64, w, R64, v, ldv, R64, v, ldv, R64,
                                None, 0, None, 0, inf)
        assert r == 3, "jobvl %d jobvr %d n %d lda %d ldv %d returned %d" % (jobvl, jobvr, n, lda, ldv, r)
    s.ok(s.l.cusolverDnXgeev(s.h, s.params, 0, 1, 0, R64, None, 1, C64, None, R64, None, 1, R64, None, 1, R64, None,
                             0, None, 0, inf), "n 0")
    assert s.read_info(inf) == 0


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
