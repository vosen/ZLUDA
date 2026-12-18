#!/usr/bin/env python3
"""ZLUDA's remaining cusolverDn API (src/solver/extra/more.rs): Xsygvd / Xsygvdx / XsygvStridedBatched against scipy's
generalized eigensolver (eigenvalues, and the vectors through the problem's equation and B-normalization), the IRS
objects with IRSXgesv / IRSXgels (settings checked, solutions against numpy), {S,D,C,Z}laswp against LAPACK's
(scipy), the deterministic and math modes, the logger.

  test_solver_more.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np
import scipy.linalg as sla
import scipy.linalg.lapack as lapack

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_solver import Solver, LOWER, UPPER  # noqa: E402

c_void_p, c_int, c_int64, c_size_t = ctypes.c_void_p, ctypes.c_int, ctypes.c_int64, ctypes.c_size_t
CASES = []
# (prefix, cudaDataType, W's cudaDataType, dtype, real dtype, tolerance)
TYPES = (("S", 0, 0, np.float32, np.float32, 3e-5), ("D", 1, 1, np.float64, np.float64, 1e-13),
         ("C", 4, 0, np.complex64, np.float32, 3e-5), ("Z", 5, 1, np.complex128, np.float64, 1e-13))
RANGE_ALL, RANGE_I, RANGE_V = 1001, 1002, 1003


def case(f):
    CASES.append(f)
    return f


def rnd(s, m, n, dt):
    a = s.rng.standard_normal((m, n))
    if np.issubdtype(dt, np.complexfloating):
        a = a + 1j * s.rng.standard_normal((m, n))
    return a.astype(dt)


def herm(s, n, dt, spd=False):
    a = rnd(s, n, n, dt)
    a = (a + a.conj().T) / 2
    if spd:
        a = a @ a.conj().T + n * np.eye(n, dtype=dt)
    return a.astype(dt)


def near(x, y, tol, what, scale=None):
    x, y = np.asarray(x, np.complex128), np.asarray(y, np.complex128)
    sc = scale if scale is not None else max(1.0, float(np.max(np.abs(y))) if y.size else 1.0)
    err = float(np.max(np.abs(x - y))) if x.size else 0.0
    assert err <= tol * sc * 50, "%s: max error %g (scale %g)" % (what, err, sc)


def tri(a, uplo):
    """the triangle cuSOLVER reads, the other filled with junk"""
    junk = np.full(a.shape, 1e3, a.dtype)
    m = np.tril(np.ones(a.shape, bool)) if uplo == LOWER else np.triu(np.ones(a.shape, bool))
    return np.where(m, a, junk)


def check_gv(a, b, w, x, itype, tol, what):
    """the eigenpairs of the generalized problem: equation and normalization"""
    a, b, x = (np.asarray(v, np.complex128) for v in (a, b, x))
    if itype == 1:
        r = a @ x - b @ x * w
        g = x.conj().T @ b @ x
    elif itype == 2:
        r = a @ b @ x - x * w
        g = x.conj().T @ b @ x
    else:
        r = b @ a @ x - x * w
        g = x.conj().T @ np.linalg.solve(b, x)
    sc = max(1.0, float(np.max(np.abs(w)))) * max(1.0, float(np.linalg.norm(b, 2))) * max(1.0, float(np.max(np.abs(x))))
    near(r, np.zeros_like(r), tol * a.shape[0], what + " residual", scale=sc)
    near(g, np.eye(len(w)), tol * a.shape[0], what + " normalization")


@case
def xsygvd(s):
    f, fb = s.f("cusolverDnXsygvd"), s.f("cusolverDnXsygvd_bufferSize")
    params = c_void_p()
    s.ok(s.f("cusolverDnCreateParams")(ctypes.byref(params)), "params")
    for p, ta, tw, dt, rt, tol in TYPES:
        for n in (1, 7, 40):
            for itype in (1, 2, 3):
                for uplo in (LOWER, UPPER):
                    a, b = herm(s, n, dt), herm(s, n, dt, spd=True)
                    lda = n + 2
                    pa, pb = s.put(np.vstack([tri(a, uplo), np.zeros((2, n), dt)])), s.put(
                        np.vstack([tri(b, uplo), np.zeros((2, n), dt)]))
                    pw, inf = s.cu.alloc(bytes(n * np.dtype(rt).itemsize)), s.info()
                    dev, host = c_size_t(), c_size_t()
                    s.ok(fb(s.h, params, itype, 1, uplo, c_int64(n), ta, c_void_p(pa), c_int64(lda), ta, c_void_p(pb),
                            c_int64(lda), tw, c_void_p(pw), ta, ctypes.byref(dev), ctypes.byref(host)), "bufferSize")
                    ws = s.cu.alloc(bytes(dev.value))
                    s.ok(f(s.h, params, itype, 1, uplo, c_int64(n), ta, c_void_p(pa), c_int64(lda), ta, c_void_p(pb),
                           c_int64(lda), tw, c_void_p(pw), ta, c_void_p(ws), c_size_t(dev.value), None, c_size_t(0),
                           c_void_p(inf)), "Xsygvd")
                    what = "%s Xsygvd n=%d itype=%d uplo=%d" % (p, n, itype, uplo)
                    assert s.read_info(inf) == 0, what
                    w = s.get(pw, (n,), rt)
                    x = s.get(pa, (lda, n), dt)[:n]
                    want = sla.eigh(a.astype(np.complex128), b.astype(np.complex128), type=itype, eigvals_only=True)
                    near(w, want, tol, what + " eigenvalues")
                    check_gv(a, b, w, x, itype, tol, what)
    # B not positive definite: info n + i; mismatched types refused
    n = 4
    a, b = herm(s, n, np.float64), -np.eye(n)
    pa, pb, pw, inf = s.put(a), s.put(b), s.cu.alloc(bytes(8 * n)), s.info()
    s.ok(f(s.h, params, 1, 0, LOWER, c_int64(n), 1, c_void_p(pa), c_int64(n), 1, c_void_p(pb), c_int64(n), 1,
           c_void_p(pw), 1, None, c_size_t(0), None, c_size_t(0), c_void_p(inf)), "Xsygvd")
    assert s.read_info(inf) == n + 1, s.read_info(inf)
    assert f(s.h, params, 1, 0, LOWER, c_int64(n), 1, c_void_p(pa), c_int64(n), 0, c_void_p(pb), c_int64(n), 1,
             c_void_p(pw), 1, None, c_size_t(0), None, c_size_t(0), c_void_p(inf)) == 9
    assert f(s.h, params, 4, 0, LOWER, c_int64(n), 1, c_void_p(pa), c_int64(n), 1, c_void_p(pb), c_int64(n), 1,
             c_void_p(pw), 1, None, c_size_t(0), None, c_size_t(0), c_void_p(inf)) == 3
    s.f("cusolverDnDestroyParams")(params)


@case
def xsygvdx(s):
    f = s.f("cusolverDnXsygvdx")
    for p, ta, tw, dt, rt, tol in TYPES:
        n = 12
        for itype in (1, 3):
            a, b = herm(s, n, dt), herm(s, n, dt, spd=True)
            want = sla.eigh(a.astype(np.complex128), b.astype(np.complex128), type=itype, eigvals_only=True)
            mid = (want[3] + want[4]) / 2, (want[8] + want[9]) / 2
            for rng, vl, vu, il, iu, sel in ((RANGE_I, 0, 0, 3, 7, slice(2, 7)),
                                              (RANGE_V, mid[0], mid[1], 0, 0, slice(4, 9)),
                                              (RANGE_ALL, 0, 0, 0, 0, slice(0, n))):
                pa, pb = s.put(a), s.put(b)
                pw, inf = s.cu.alloc(bytes(n * np.dtype(rt).itemsize)), s.info()
                cv = ctypes.c_float if rt == np.float32 else ctypes.c_double
                vlv, vuv, meig = cv(vl), cv(vu), c_int64(-1)
                s.ok(f(s.h, None, itype, 1, rng, UPPER, c_int64(n), ta, c_void_p(pa), c_int64(n), ta, c_void_p(pb),
                       c_int64(n), ctypes.byref(vlv), ctypes.byref(vuv), c_int64(il), c_int64(iu), ctypes.byref(meig),
                       tw, c_void_p(pw), ta, None, c_size_t(0), None, c_size_t(0), c_void_p(inf)), "Xsygvdx")
                what = "%s Xsygvdx itype=%d range=%d" % (p, itype, rng)
                assert s.read_info(inf) == 0, what
                k = len(want[sel])
                assert meig.value == k, (what, meig.value, k)
                w = s.get(pw, (k,), rt)
                near(w, want[sel], tol, what)
                x = s.get(pa, (n, n), dt)[:, :k]
                r = (a @ x - b @ x * w) if itype == 1 else (b @ a @ x - x * w)
                near(r, np.zeros_like(r), tol * n, what + " vectors",
                     scale=max(1.0, float(np.max(np.abs(w)))) * float(np.linalg.norm(b, 2)) * max(1, np.abs(x).max()))


@case
def xsygv_strided_batched(s):
    f = s.f("cusolverDnXsygvStridedBatched")
    for p, ta, tw, dt, rt, tol in TYPES:
        n, batch, lda = 9, 4, 10
        sa, sw = lda * n + 3, n + 2
        A = [herm(s, n, dt) for _ in range(batch)]
        B = [herm(s, n, dt, spd=True) for _ in range(batch)]
        # the last problem's B is indefinite
        B[-1] = -B[-1]
        ab = np.zeros(sa * batch, dt)
        bb = np.zeros(sa * batch, dt)
        for i in range(batch):
            for M, buf in ((A[i], ab), (B[i], bb)):
                blk = np.zeros((lda, n), dt)
                blk[:n] = M
                buf[i * sa:i * sa + lda * n] = blk.flatten(order="F")
        pa, pb = s.cu.alloc(ab.tobytes()), s.cu.alloc(bb.tobytes())
        pw = s.cu.alloc(bytes(sw * batch * np.dtype(rt).itemsize))
        inf = s.cu.alloc(bytes(4 * batch))
        s.ok(f(s.h, None, 1, 1, LOWER, c_int64(n), ta, c_void_p(pa), c_int64(lda), c_int64(sa), ta, c_void_p(pb),
               c_int64(lda), c_int64(sa), tw, c_void_p(pw), c_int64(sw), ta, c_int64(batch), None, c_size_t(0), None,
               c_size_t(0), c_void_p(inf)), "XsygvStridedBatched")
        infos = np.frombuffer(s.cu.read(inf, 4 * batch), np.int32)
        assert list(infos[:-1]) == [0] * (batch - 1) and infos[-1] == n + 1, infos
        wall = np.frombuffer(s.cu.read(pw, sw * batch * np.dtype(rt).itemsize), rt)
        xall = np.frombuffer(s.cu.read(pa, sa * batch * np.dtype(dt).itemsize), dt)
        for i in range(batch - 1):
            w = wall[i * sw:i * sw + n]
            x = xall[i * sa:i * sa + lda * n].reshape((n, lda)).T[:n]
            want = sla.eigh(A[i].astype(np.complex128), B[i].astype(np.complex128), eigvals_only=True)
            near(w, want, tol, "%s batched %d" % (p, i))
            check_gv(A[i], B[i], w, x, 1, tol, "%s batched %d" % (p, i))


@case
def irs(s):
    l = s.l
    for fn in ("cusolverDnIRSXgesv", "cusolverDnIRSXgels"):
        getattr(l, fn).restype = c_int
    params, infos = c_void_p(), c_void_p()
    s.ok(l.cusolverDnIRSParamsCreate(ctypes.byref(params)), "params")
    s.ok(l.cusolverDnIRSInfosCreate(ctypes.byref(infos)), "infos")
    n, nrhs = 30, 3
    a = s.mat(n, n, np.float64)
    b = s.rng.standard_normal((n, nrhs))
    pa, pb, px, inf = s.put(a), s.put(b), s.cu.alloc(bytes(8 * n * nrhs)), s.info()
    it = c_int(-5)
    lw = c_size_t()
    args = (s.h, params, infos, n, nrhs, c_void_p(pa), n, c_void_p(pb), n, c_void_p(px), n, None, c_size_t(0),
            ctypes.byref(it), c_void_p(inf))
    # neither precision nor refinement set
    assert l.cusolverDnIRSXgesv(*args) == 12
    s.ok(l.cusolverDnIRSParamsSetRefinementSolver(params, 1102), "refine")
    assert l.cusolverDnIRSXgesv(*args) == 12
    assert l.cusolverDnIRSParamsSetSolverMainPrecision(params, 999) == 14
    assert l.cusolverDnIRSParamsSetRefinementSolver(params, 1200) == 15
    assert l.cusolverDnIRSParamsSetMaxIters(params, -1) == 16
    l.cusolverDnIRSParamsSetTol.argtypes = [c_void_p, ctypes.c_double]
    s.ok(l.cusolverDnIRSParamsSetTol(params, ctypes.c_double(1e-10)), "tol")
    s.ok(l.cusolverDnIRSParamsSetMaxIters(params, 20), "maxiters")
    mi = c_int()
    s.ok(l.cusolverDnIRSParamsGetMaxIters(params, ctypes.byref(mi)), "get")
    assert mi.value == 20
    s.ok(l.cusolverDnIRSParamsSetSolverPrecisions(params, 1203, 1204), "precisions")
    s.ok(l.cusolverDnIRSInfosRequestResidual(infos), "request")
    s.ok(l.cusolverDnIRSXgesv_bufferSize(s.h, params, n, nrhs, ctypes.byref(lw)), "bufferSize")
    assert lw.value >= 8
    s.ok(l.cusolverDnIRSXgesv(*args), "IRSXgesv")
    assert s.read_info(inf) == 0 and it.value == 0
    near(s.get(px, (n, nrhs), np.float64), np.linalg.solve(a, b), 1e-13, "IRSXgesv")
    near(s.get(pa, (n, n), np.float64), a, 0, "A kept")
    v = c_int(-1)
    s.ok(l.cusolverDnIRSInfosGetNiters(infos, ctypes.byref(v)), "niters")
    assert v.value == 0
    s.ok(l.cusolverDnIRSInfosGetMaxIters(infos, ctypes.byref(v)), "maxiters")
    assert v.value == 20
    hist = c_void_p()
    s.ok(l.cusolverDnIRSInfosGetResidualHistory(infos, ctypes.byref(hist)), "history")
    assert hist.value
    # complex single with a lowest precision of the other domain: refused; then least squares
    s.ok(l.cusolverDnIRSParamsSetSolverPrecisions(params, 1214, 1205), "precisions")
    assert l.cusolverDnIRSXgesv(*args) == 14
    s.ok(l.cusolverDnIRSParamsSetSolverPrecisions(params, 1214, 1215), "precisions")
    m = 50
    ac = rnd(s, m, n, np.complex64)
    bc = rnd(s, m, nrhs, np.complex64)
    pa, pb, px = s.put(ac), s.put(bc), s.cu.alloc(bytes(8 * n * nrhs))
    s.ok(l.cusolverDnIRSXgels_bufferSize(s.h, params, m, n, nrhs, ctypes.byref(lw)), "bufferSize")
    s.ok(l.cusolverDnIRSXgels(s.h, params, infos, m, n, nrhs, c_void_p(pa), m, c_void_p(pb), m, c_void_p(px), n, None,
                              c_size_t(0), ctypes.byref(it), c_void_p(inf)), "IRSXgels")
    assert s.read_info(inf) == 0
    want = np.linalg.lstsq(ac.astype(np.complex128), bc.astype(np.complex128), rcond=None)[0]
    near(s.get(px, (n, nrhs), np.complex64), want, 3e-5, "IRSXgels")
    # a null infos is refused
    assert l.cusolverDnIRSXgels(s.h, params, None, m, n, nrhs, c_void_p(pa), m, c_void_p(pb), m, c_void_p(px), n,
                                None, c_size_t(0), ctypes.byref(it), c_void_p(inf)) == 25
    s.ok(l.cusolverDnIRSInfosDestroy(infos), "destroy")
    s.ok(l.cusolverDnIRSParamsDestroy(params), "destroy")


@case
def laswp(s):
    ref = {"S": lapack.slaswp, "D": lapack.dlaswp, "C": lapack.claswp, "Z": lapack.zlaswp}
    for p, ta, tw, dt, rt, tol in TYPES:
        m, n, lda = 11, 6, 13
        for k1, k2, inc in ((1, 11, 1), (3, 8, 1), (1, 11, -1), (2, 6, -1), (1, 5, 2)):
            a = rnd(s, m, n, dt)
            span = 1 + (k2 - k1) * abs(inc)
            # ipiv as LAPACK reads it: entry k1 + (i - k1) |incx| for row i (incx < 0: rows k2 down to k1)
            size = k1 - 1 + span
            piv = s.rng.integers(1, m + 1, size).astype(np.int32)
            buf = np.zeros((lda, n), dt)
            buf[:m] = a
            pa, pp = s.put(buf), s.cu.alloc(piv.tobytes())
            s.ok(s.f("cusolverDn%slaswp" % p)(s.h, n, c_void_p(pa), lda, k1, k2, c_void_p(pp), inc), "laswp")
            got = s.get(pa, (lda, n), dt)[:m]
            want = ref[p](a.copy(order="F"), piv - 1, k1=k1 - 1, k2=k2 - 1, off=0, inc=inc)
            near(got, want, 0, "%s laswp k1=%d k2=%d inc=%d" % (p, k1, k2, inc))
    pa = s.put(np.zeros((4, 4)))
    pp = s.cu.alloc(np.array([9, 1, 1, 1], np.int32).tobytes())
    assert s.f("cusolverDnDlaswp")(s.h, 4, c_void_p(pa), 4, 1, 4, c_void_p(pp), 1) == 3
    assert s.f("cusolverDnDlaswp")(s.h, 4, c_void_p(pa), 4, 3, 2, c_void_p(pp), 1) == 3


@case
def modes_and_logger(s):
    l, v = s.l, c_int()
    s.ok(l.cusolverDnGetDeterministicMode(s.h, ctypes.byref(v)), "get")
    assert v.value == 1
    s.ok(l.cusolverDnSetDeterministicMode(s.h, 2), "set")
    s.ok(l.cusolverDnGetDeterministicMode(s.h, ctypes.byref(v)), "get")
    assert v.value == 2
    assert l.cusolverDnSetDeterministicMode(s.h, 3) == 3
    s.ok(l.cusolverDnSetDeterministicMode(s.h, 1), "set")
    s.ok(l.cusolverDnGetMathMode(s.h, ctypes.byref(v)), "get")
    assert v.value == 1
    s.ok(l.cusolverDnSetMathMode(s.h, 6), "set")
    s.ok(l.cusolverDnGetMathMode(s.h, ctypes.byref(v)), "get")
    assert v.value == 6
    assert l.cusolverDnSetMathMode(s.h, 3) == 3
    s.ok(l.cusolverDnSetMathMode(s.h, 1), "set")
    assert l.cusolverDnGetMathMode(None, ctypes.byref(v)) == 1
    s.ok(l.cusolverDnLoggerSetLevel(0), "logger")
    s.ok(l.cusolverDnLoggerSetMask(0), "logger")
    s.ok(l.cusolverDnLoggerSetCallback(None), "logger")
    s.ok(l.cusolverDnLoggerForceDisable(), "logger")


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
