#!/usr/bin/env python3
"""ZLUDA's complex cuSOLVER LU and Cholesky (src/solver/complex.rs), against numpy.

Random well-conditioned complex matrices (seeded): C / Z getrf (partial pivoting and none, square and rectangular,
sizes crossing the 32-column panel) with getrs (N, T and C, several right-hand sides), a singular matrix's info,
potrf / potrs (lower and upper, Hermitian positive definite), a non-positive-definite matrix's info, the batched
Cholesky forms, the 64-bit generic forms with CUDA_C_32F / CUDA_C_64F, and cuBLAS's batched getrf / getrs /
getri / matinv.

  test_solver_complex.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_solver import Solver, close, lu_unpack, LOWER, UPPER, OP_N, OP_T  # noqa: E402

c_void_p, c_int, c_int64 = ctypes.c_void_p, ctypes.c_int, ctypes.c_int64
OP_C = 2
CASES = []
TYPES = (("C", np.complex64, 2e-3), ("Z", np.complex128, 1e-10))
CUDA_C = {np.complex64: 4, np.complex128: 5}


def case(f):
    CASES.append(f)
    return f


def cmat(s, m, n, dt, hpd=False):
    a = s.rng.standard_normal((m, n)) + 1j * s.rng.standard_normal((m, n))
    if hpd:
        a = a @ a.conj().T + m * np.eye(m)
    elif m == n:
        a += n * 0.25 * np.eye(n)
    return a.astype(dt)


def op(a, trans):
    return a if trans == OP_N else (a.T if trans == OP_T else a.conj().T)


@case
def getrf_getrs(s):
    for p, dt, tol in TYPES:
        for (m, n) in ((1, 1), (5, 5), (40, 40), (70, 50), (50, 70), (97, 97)):
            a = cmat(s, m, n, dt)
            pa, ipiv, inf = s.put(a), s.cu.alloc(bytes(4 * min(m, n))), s.info()
            lw = c_int()
            s.ok(s.f("cusolverDn%sgetrf_bufferSize" % p)(s.h, m, n, c_void_p(pa), m, ctypes.byref(lw)), "bufferSize")
            assert lw.value > 0
            s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, m, n, c_void_p(pa), m, None, c_void_p(ipiv), c_void_p(inf)), "getrf")
            assert s.read_info(inf) == 0
            lu = s.get(pa, (m, n), dt).astype(np.complex128)
            piv = s.get(ipiv, (min(m, n),), np.int32)
            L, U, P = lu_unpack(lu, piv, m, n)
            close(L @ U, a[P].astype(np.complex128), tol, "%sgetrf %dx%d" % (p, m, n))
            if m != n:
                continue
            for trans in (OP_N, OP_T, OP_C):
                for nrhs in (1, 3):
                    b = cmat(s, n, nrhs, dt)
                    pb = s.put(b)
                    s.ok(s.f("cusolverDn%sgetrs" % p)(s.h, trans, n, nrhs, c_void_p(pa), n, c_void_p(ipiv), c_void_p(pb),
                                                       n, c_void_p(inf)), "getrs")
                    x = s.get(pb, (n, nrhs), dt)
                    close(op(a, trans).astype(np.complex128) @ x, b.astype(np.complex128), tol * n,
                          "%sgetrs %dx%d trans %d nrhs %d" % (p, n, n, trans, nrhs))


@case
def getrf_no_pivot_and_singular(s):
    for p, dt, tol in TYPES:
        n = 36
        a = cmat(s, n, n, dt) + 4 * n * np.eye(n, dtype=dt)
        pa, inf = s.put(a), s.info()
        s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, n, n, c_void_p(pa), n, None, None, c_void_p(inf)), "getrf")
        lu = s.get(pa, (n, n), dt).astype(np.complex128)
        close((np.tril(lu, -1) + np.eye(n)) @ np.triu(lu), a.astype(np.complex128), tol, "no pivoting")
        b = cmat(s, n, 2, dt)
        pb = s.put(b)
        s.ok(s.f("cusolverDn%sgetrs" % p)(s.h, OP_N, n, 2, c_void_p(pa), n, None, c_void_p(pb), n, c_void_p(inf)), "getrs")
        close(a.astype(np.complex128) @ s.get(pb, (n, 2), dt), b.astype(np.complex128), tol * n, "getrs no pivoting")
        z = cmat(s, 6, 6, dt)
        z[:, 3] = 0
        pz, ipiv = s.put(z), s.cu.alloc(bytes(24))
        s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, 6, 6, c_void_p(pz), 6, None, c_void_p(ipiv), c_void_p(inf)), "getrf")
        assert s.read_info(inf) == 4, "singular info %d" % s.read_info(inf)
        # a pivot that only the imaginary part makes largest (|re| + |im|)
        w = np.eye(3, dtype=dt)
        w[:, 0] = [0.5 + 0.0j, 0.1 + 0.9j, 0.6 + 0.0j]
        pw, ipiv = s.put(w), s.cu.alloc(bytes(12))
        s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, 3, 3, c_void_p(pw), 3, None, c_void_p(ipiv), c_void_p(inf)), "getrf")
        assert s.get(ipiv, (3,), np.int32)[0] == 2, s.get(ipiv, (3,), np.int32)


@case
def potrf_potrs(s):
    for p, dt, tol in TYPES:
        for n in (1, 7, 33, 80):
            a = cmat(s, n, n, dt, hpd=True)
            for uplo in (LOWER, UPPER):
                # the other triangle holds garbage: it must not be read
                g = a.copy()
                if uplo == LOWER:
                    g[np.triu_indices(n, 1)] = 1e6 + 1e6j
                else:
                    g[np.tril_indices(n, -1)] = 1e6 + 1e6j
                pa, inf = s.put(g), s.info()
                s.ok(s.f("cusolverDn%spotrf" % p)(s.h, uplo, n, c_void_p(pa), n, None, 0, c_void_p(inf)), "potrf")
                assert s.read_info(inf) == 0
                f = s.get(pa, (n, n), dt).astype(np.complex128)
                if uplo == LOWER:
                    L = np.tril(f)
                    close(L @ L.conj().T, a.astype(np.complex128), tol, "%spotrf L %d" % (p, n))
                else:
                    U = np.triu(f)
                    close(U.conj().T @ U, a.astype(np.complex128), tol, "%spotrf U %d" % (p, n))
                assert np.all(np.diag(f).imag == 0)
                b = cmat(s, n, 2, dt)
                pb = s.put(b)
                s.ok(s.f("cusolverDn%spotrs" % p)(s.h, uplo, n, 2, c_void_p(pa), n, c_void_p(pb), n, c_void_p(inf)),
                     "potrs")
                close(a.astype(np.complex128) @ s.get(pb, (n, 2), dt), b.astype(np.complex128), tol * n,
                      "%spotrs %d %d" % (p, n, uplo))
        for n_bad, at in ((5, 2), (40, 35)):
            a = np.eye(n_bad, dtype=dt)
            a[at, at] = -1
            pa, inf = s.put(a), s.info()
            s.ok(s.f("cusolverDn%spotrf" % p)(s.h, UPPER, n_bad, c_void_p(pa), n_bad, None, 0, c_void_p(inf)), "potrf")
            assert s.read_info(inf) == at + 1, "info %d" % s.read_info(inf)


@case
def potrf_batched(s):
    for p, dt, tol in TYPES:
        n, batch = 9, 3
        mats = [cmat(s, n, n, dt, hpd=True) for _ in range(batch)]
        ptrs = [s.put(a) for a in mats]
        parr = s.cu.alloc(np.array(ptrs, dtype=np.uint64).tobytes())
        infos = s.cu.alloc(bytes(4 * batch))
        s.ok(s.f("cusolverDn%spotrfBatched" % p)(s.h, LOWER, n, c_void_p(parr), n, c_void_p(infos), batch), "batched")
        assert not np.any(s.get(infos, (batch,), np.int32))
        bs = [cmat(s, n, 1, dt) for _ in range(batch)]
        bptrs = [s.put(b) for b in bs]
        barr = s.cu.alloc(np.array(bptrs, dtype=np.uint64).tobytes())
        inf = s.info()
        s.ok(s.f("cusolverDn%spotrsBatched" % p)(s.h, LOWER, n, 1, c_void_p(parr), n, c_void_p(barr), n, c_void_p(inf),
                                                  batch), "potrsBatched")
        for i in range(batch):
            close(mats[i].astype(np.complex128) @ s.get(bptrs[i], (n, 1), dt), bs[i].astype(np.complex128), tol * n,
                  "batched %d" % i)


@case
def generic_64bit(s):
    l = s.l
    for name in ("cusolverDnXgetrf", "cusolverDnXgetrs", "cusolverDnXpotrf", "cusolverDnXpotrs"):
        getattr(l, name).restype = c_int
    params = c_void_p()
    s.ok(l.cusolverDnCreateParams(ctypes.byref(params)), "CreateParams")
    l.cusolverDnXgetrf.argtypes = [c_void_p, c_void_p, c_int64, c_int64, c_int, c_void_p, c_int64, c_void_p, c_int,
                                   c_void_p, ctypes.c_size_t, c_void_p, ctypes.c_size_t, c_void_p]
    l.cusolverDnXgetrs.argtypes = [c_void_p, c_void_p, c_int, c_int64, c_int64, c_int, c_void_p, c_int64, c_void_p,
                                   c_int, c_void_p, c_int64, c_void_p]
    l.cusolverDnXpotrf.argtypes = [c_void_p, c_void_p, c_int, c_int64, c_int, c_void_p, c_int64, c_int, c_void_p,
                                   ctypes.c_size_t, c_void_p, ctypes.c_size_t, c_void_p]
    l.cusolverDnXpotrs.argtypes = [c_void_p, c_void_p, c_int, c_int64, c_int64, c_int, c_void_p, c_int64, c_int,
                                   c_void_p, c_int64, c_void_p]
    for p, dt, tol in TYPES:
        t = CUDA_C[dt]
        n = 40
        a = cmat(s, n, n, dt)
        pa, ipiv, inf = s.put(a), s.cu.alloc(bytes(8 * n)), s.info()
        s.ok(l.cusolverDnXgetrf(s.h, params, n, n, t, pa, n, ipiv, t, None, 0, None, 0, inf), "Xgetrf")
        b = cmat(s, n, 2, dt)
        pb = s.put(b)
        s.ok(l.cusolverDnXgetrs(s.h, params, OP_C, n, 2, t, pa, n, ipiv, t, pb, n, inf), "Xgetrs")
        close(a.conj().T.astype(np.complex128) @ s.get(pb, (n, 2), dt), b.astype(np.complex128), tol * n, "Xgetrs")
        hpd = cmat(s, n, n, dt, hpd=True)
        pa = s.put(hpd)
        s.ok(l.cusolverDnXpotrf(s.h, params, LOWER, n, t, pa, n, t, None, 0, None, 0, inf), "Xpotrf")
        L = np.tril(s.get(pa, (n, n), dt).astype(np.complex128))
        close(L @ L.conj().T, hpd.astype(np.complex128), tol, "Xpotrf")
        pb = s.put(b)
        s.ok(l.cusolverDnXpotrs(s.h, params, LOWER, n, 2, t, pa, n, t, pb, n, inf), "Xpotrs")
        close(hpd.astype(np.complex128) @ s.get(pb, (n, 2), dt), b.astype(np.complex128), tol * n, "Xpotrs")
    s.ok(l.cusolverDnDestroyParams(params), "DestroyParams")


@case
def cublas_batched(s):
    """cuBLAS's complex getrf / getrs / getri / matinvBatched (src/solver/complex.rs), on a cuBLAS handle"""
    l = s.l
    bh = c_void_p()
    s.ok(l.cublasCreate_v2(ctypes.byref(bh)), "cublasCreate")
    for p, dt, tol in TYPES:
        for n in (12, 40):
            batch = 3
            mats = [cmat(s, n, n, dt) for _ in range(batch)]
            ptrs = [s.put(a) for a in mats]
            parr = s.cu.alloc(np.array(ptrs, dtype=np.uint64).tobytes())
            piv, infos = s.cu.alloc(bytes(4 * n * batch)), s.cu.alloc(bytes(4 * batch))
            s.ok(s.f("cublas%sgetrfBatched" % p)(bh, n, c_void_p(parr), n, c_void_p(piv), c_void_p(infos), batch),
                 "getrfB")
            assert not np.any(s.get(infos, (batch,), np.int32))
            bs = [cmat(s, n, 2, dt) for _ in range(batch)]
            bptrs = [s.put(b) for b in bs]
            barr = s.cu.alloc(np.array(bptrs, dtype=np.uint64).tobytes())
            hinfo = c_int(5)
            s.ok(s.f("cublas%sgetrsBatched" % p)(bh, OP_C, n, 2, c_void_p(parr), n, c_void_p(piv), c_void_p(barr), n,
                                                 ctypes.byref(hinfo), batch), "getrsB")
            assert hinfo.value == 0
            for i in range(batch):
                close(mats[i].conj().T.astype(np.complex128) @ s.get(bptrs[i], (n, 2), dt),
                      bs[i].astype(np.complex128), tol * n, "getrsBatched %d" % i)
            cptrs = [s.cu.alloc(bytes(n * n * np.dtype(dt).itemsize)) for _ in range(batch)]
            carr = s.cu.alloc(np.array(cptrs, dtype=np.uint64).tobytes())
            s.ok(s.f("cublas%sgetriBatched" % p)(bh, n, c_void_p(parr), n, c_void_p(piv), c_void_p(carr), n,
                                                 c_void_p(infos), batch), "getriB")
            for i in range(batch):
                close(s.get(cptrs[i], (n, n), dt) @ mats[i].astype(np.complex128), np.eye(n), tol * n,
                      "getri %d" % i)
            if n > 32:
                continue
            ptrs = [s.put(a) for a in mats]
            parr = s.cu.alloc(np.array(ptrs, dtype=np.uint64).tobytes())
            s.ok(s.f("cublas%smatinvBatched" % p)(bh, n, c_void_p(parr), n, c_void_p(carr), n, c_void_p(infos),
                                                  batch), "matinvB")
            for i in range(batch):
                assert np.array_equal(s.get(ptrs[i], (n, n), dt), mats[i])
                close(s.get(cptrs[i], (n, n), dt) @ mats[i].astype(np.complex128), np.eye(n), tol * n,
                      "matinv %d" % i)
    hinfo = c_int(5)
    assert l.cublasCgetrsBatched(bh, 9, 2, 1, None, 2, None, None, 2, ctypes.byref(hinfo), 1) == 7 and hinfo.value == -2


@case
def geqrf_ungqr_unmqr(s):
    """geqrf against LAPACK's zgeqrf (numpy's qr mode 'raw': the same reflectors and taus), ungqr (Q^H Q = I,
    Q R = A), unmqr for every side and op against the explicit Q"""
    for p, dt, tol in TYPES:
        isz = np.dtype(dt).itemsize
        for (m, n) in ((1, 1), (5, 3), (40, 40), (70, 50), (50, 70), (100, 40)):
            a = cmat(s, m, n, dt)
            k = min(m, n)
            pa, tau, inf = s.put(a), s.cu.alloc(bytes(k * isz)), s.info()
            lw = c_int()
            s.ok(s.f("cusolverDn%sgeqrf_bufferSize" % p)(s.h, m, n, c_void_p(pa), m, ctypes.byref(lw)), "bufferSize")
            assert lw.value > 0
            s.ok(s.f("cusolverDn%sgeqrf" % p)(s.h, m, n, c_void_p(pa), m, c_void_p(tau), None, 0, c_void_p(inf)),
                 "geqrf")
            assert s.read_info(inf) == 0
            f = s.get(pa, (m, n), dt).astype(np.complex128)
            tv = s.get(tau, (k,), dt).astype(np.complex128)
            h, tref = np.linalg.qr(a.astype(np.complex128), mode="raw")
            close(f, h.T, tol, "%sgeqrf %dx%d factors" % (p, m, n))
            close(tv, tref, tol, "%sgeqrf %dx%d tau" % (p, m, n))
            # the explicit Q from the reflectors: Q = H_1 ... H_k, H_j = I - tau_j v_j v_j^H
            Q = np.eye(m, dtype=np.complex128)
            for j in range(k):
                v = np.zeros(m, np.complex128)
                v[j] = 1
                v[j + 1:] = f[j + 1:, j]
                Q = Q @ (np.eye(m) - tv[j] * np.outer(v, v.conj()))
            close(Q[:, :k] @ np.triu(f[:k, :]), a.astype(np.complex128), tol * 4, "%sgeqrf %dx%d QR" % (p, m, n))
            if m >= n:
                # ungqr: the first n columns of Q
                pq = s.put(f.astype(dt))
                s.ok(s.f("cusolverDn%sungqr" % p)(s.h, m, n, k, c_void_p(pq), m, c_void_p(tau), None, 0,
                                                   c_void_p(inf)), "ungqr")
                q = s.get(pq, (m, n), dt).astype(np.complex128)
                close(q, Q[:, :n], tol * 4, "%sungqr %dx%d" % (p, m, n))
                close(q.conj().T @ q, np.eye(n), tol * 4, "%sungqr %dx%d orthonormal" % (p, m, n))
            for side in (0, 1):
                for trans in (OP_N, 2):
                    cm, cn = (m, 7) if side == 0 else (7, m)
                    c = cmat(s, cm, cn, dt)
                    pc = s.put(c)
                    s.ok(s.f("cusolverDn%sunmqr" % p)(s.h, side, trans, cm, cn, k, c_void_p(pa), m, c_void_p(tau),
                                                       c_void_p(pc), cm, None, 0, c_void_p(inf)), "unmqr")
                    oq = Q if trans == OP_N else Q.conj().T
                    want = oq @ c if side == 0 else c @ oq
                    close(s.get(pc, (cm, cn), dt).astype(np.complex128), want, tol * 4,
                          "%sunmqr %dx%d side %d trans %d" % (p, m, n, side, trans))
            # unmqr's op T is not defined for complex Q
            assert s.f("cusolverDn%sunmqr" % p)(s.h, 0, OP_T, m, 2, k, c_void_p(pa), m, c_void_p(tau), c_void_p(pa), m,
                                                None, 0, c_void_p(inf)) == 3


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
