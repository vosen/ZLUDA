#!/usr/bin/env python3
"""ZLUDA's cuSOLVER dense API (src/solver.rs, on cuBLAS's MLIR kernels on the AGX backend), against numpy.

Random well-conditioned matrices (seeded): getrf / getrs (pivoting and none, N and T, several right-hand sides, a
singular matrix's info), potrf / potrs (lower and upper, a non-positive-definite matrix's info), the batched
Cholesky forms, geqrf with orgqr (Q orthonormal, Q R = A) and ormqr (every side / trans), syevd (eigenvalues and
vectors), gesvd (singular values, U and VT for jobs A / S / N), the Jacobi API (syevj / gesvdj, batched, their
info objects), and the 64-bit generic forms. Sizes cross the
32-column panel width.

  test_solver.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_void_p, c_int, c_int64, c_char = ctypes.c_void_p, ctypes.c_int, ctypes.c_int64, ctypes.c_char
CASES = []
TYPES = (("S", np.float32, 2e-3), ("D", np.float64, 1e-10))
CUDA_R = {np.float32: 0, np.float64: 1}
OP_N, OP_T = 0, 1
LOWER, UPPER = 0, 1
LEFT, RIGHT = 0, 1


def case(f):
    CASES.append(f)
    return f


class Solver:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = self.cu.l
        self.h = c_void_p()
        self.ok(self.l.cusolverDnCreate(ctypes.byref(self.h)), "cusolverDnCreate")
        self.rng = np.random.default_rng(7)
        for p in "SD":
            getattr(self.l, "cusolverDn%sgesvd" % p).argtypes = [c_void_p, c_char, c_char, c_int, c_int] + [c_void_p, c_int] + \
                [c_void_p, c_void_p, c_int, c_void_p, c_int, c_void_p, c_int, c_void_p, c_void_p]

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def f(self, name):
        return getattr(self.l, name)

    def put(self, a):
        """a numpy array (column-major for matrices) in device memory"""
        a = np.asfortranarray(a)
        return self.cu.alloc(a.tobytes(order="F"))

    def get(self, p, shape, dtype, ld=None):
        if len(shape) == 1:
            return np.frombuffer(self.cu.read(p, shape[0] * np.dtype(dtype).itemsize), dtype=dtype).copy()
        m, n = shape
        ld = ld or m
        flat = np.frombuffer(self.cu.read(p, ld * n * np.dtype(dtype).itemsize), dtype=dtype)
        return flat.reshape((n, ld)).T[:m, :].copy()

    def info(self):
        return self.cu.alloc(b"\xff\xff\xff\x7f")

    def read_info(self, p):
        return int(np.frombuffer(self.cu.read(p, 4), dtype=np.int32)[0])

    def mat(self, m, n, dtype, spd=False):
        a = self.rng.standard_normal((m, n))
        if spd:
            a = a @ a.T + m * np.eye(m)
        elif m == n:
            a += n * 0.25 * np.eye(n)
        return a.astype(dtype)


def close(x, y, tol, what):
    scale = max(1.0, float(np.max(np.abs(y))) if y.size else 1.0)
    err = float(np.max(np.abs(x - y))) if x.size else 0.0
    assert err <= tol * scale * 50, "%s: max error %g (scale %g)" % (what, err, scale)


def lu_unpack(lu, piv, m, n):
    k = min(m, n)
    L = np.tril(lu[:, :k], -1) + np.eye(m, k)
    U = np.triu(lu[:k, :])
    P = np.arange(m)
    for i in range(k):
        j = piv[i] - 1
        P[i], P[j] = P[j], P[i]
    return L, U, P


@case
def getrf_getrs(s):
    for p, dt, tol in TYPES:
        for (m, n) in ((1, 1), (5, 5), (40, 40), (70, 50), (50, 70), (97, 97)):
            a = s.mat(m, n, dt)
            pa, ipiv, inf = s.put(a), s.cu.alloc(bytes(4 * min(m, n))), s.info()
            lw = c_int()
            s.ok(s.f("cusolverDn%sgetrf_bufferSize" % p)(s.h, m, n, c_void_p(pa), m, ctypes.byref(lw)), "bufferSize")
            assert lw.value > 0
            s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, m, n, c_void_p(pa), m, None, c_void_p(ipiv), c_void_p(inf)), "getrf")
            assert s.read_info(inf) == 0
            lu = s.get(pa, (m, n), dt)
            piv = s.get(ipiv, (min(m, n),), np.int32)
            L, U, P = lu_unpack(lu.astype(np.float64), piv, m, n)
            close(L @ U, a[P].astype(np.float64), tol, "%sgetrf %dx%d" % (p, m, n))
            if m != n:
                continue
            for trans in (OP_N, OP_T):
                for nrhs in (1, 3):
                    b = s.mat(n, nrhs, dt)
                    pb = s.put(b)
                    s.ok(s.f("cusolverDn%sgetrs" % p)(s.h, trans, n, nrhs, c_void_p(pa), n, c_void_p(ipiv), c_void_p(pb),
                                                       n, c_void_p(inf)), "getrs")
                    x = s.get(pb, (n, nrhs), dt)
                    op = a if trans == OP_N else a.T
                    close(op.astype(np.float64) @ x, b.astype(np.float64), tol * n, "%sgetrs %d %d" % (p, trans, nrhs))


@case
def getrf_no_pivot_and_singular(s):
    for p, dt, tol in TYPES:
        n = 36
        a = s.mat(n, n, dt) + 4 * n * np.eye(n, dtype=dt)
        pa, inf = s.put(a), s.info()
        s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, n, n, c_void_p(pa), n, None, None, c_void_p(inf)), "getrf")
        lu = s.get(pa, (n, n), dt).astype(np.float64)
        close((np.tril(lu, -1) + np.eye(n)) @ np.triu(lu), a.astype(np.float64), tol, "no pivoting")
        b = s.mat(n, 2, dt)
        pb = s.put(b)
        s.ok(s.f("cusolverDn%sgetrs" % p)(s.h, OP_N, n, 2, c_void_p(pa), n, None, c_void_p(pb), n, c_void_p(inf)), "getrs")
        close(a.astype(np.float64) @ s.get(pb, (n, 2), dt), b.astype(np.float64), tol * n, "getrs no pivoting")
        # a zero column: info names it (1-based)
        z = s.mat(6, 6, dt)
        z[:, 3] = 0
        pz, ipiv = s.put(z), s.cu.alloc(bytes(24))
        s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, 6, 6, c_void_p(pz), 6, None, c_void_p(ipiv), c_void_p(inf)), "getrf")
        assert s.read_info(inf) == 4, "singular info %d" % s.read_info(inf)


@case
def potrf_potrs(s):
    for p, dt, tol in TYPES:
        for n in (1, 7, 33, 80):
            a = s.mat(n, n, dt, spd=True)
            for uplo in (LOWER, UPPER):
                pa, inf = s.put(a), s.info()
                s.ok(s.f("cusolverDn%spotrf" % p)(s.h, uplo, n, c_void_p(pa), n, None, 0, c_void_p(inf)), "potrf")
                assert s.read_info(inf) == 0
                f = s.get(pa, (n, n), dt).astype(np.float64)
                if uplo == LOWER:
                    L = np.tril(f)
                    close(L @ L.T, a.astype(np.float64), tol, "%spotrf L %d" % (p, n))
                else:
                    U = np.triu(f)
                    close(U.T @ U, a.astype(np.float64), tol, "%spotrf U %d" % (p, n))
                b = s.mat(n, 2, dt)
                pb = s.put(b)
                s.ok(s.f("cusolverDn%spotrs" % p)(s.h, uplo, n, 2, c_void_p(pa), n, c_void_p(pb), n, c_void_p(inf)),
                     "potrs")
                close(a.astype(np.float64) @ s.get(pb, (n, 2), dt), b.astype(np.float64), tol * n, "%spotrs" % p)
        # not positive definite: info is the order of the failing minor
        a = np.eye(5, dtype=dt)
        a[2, 2] = -1
        pa, inf = s.put(a), s.info()
        s.ok(s.f("cusolverDn%spotrf" % p)(s.h, LOWER, 5, c_void_p(pa), 5, None, 0, c_void_p(inf)), "potrf")
        assert s.read_info(inf) == 3, "info %d" % s.read_info(inf)


@case
def potrf_batched(s):
    for p, dt, tol in TYPES:
        n, batch = 9, 3
        mats = [s.mat(n, n, dt, spd=True) for _ in range(batch)]
        ptrs = [s.put(a) for a in mats]
        parr = s.cu.alloc(np.array(ptrs, dtype=np.uint64).tobytes())
        infos = s.cu.alloc(bytes(4 * batch))
        s.ok(s.f("cusolverDn%spotrfBatched" % p)(s.h, LOWER, n, c_void_p(parr), n, c_void_p(infos), batch), "batched")
        assert not np.any(s.get(infos, (batch,), np.int32))
        bs = [s.mat(n, 1, dt) for _ in range(batch)]
        bptrs = [s.put(b) for b in bs]
        barr = s.cu.alloc(np.array(bptrs, dtype=np.uint64).tobytes())
        inf = s.info()
        s.ok(s.f("cusolverDn%spotrsBatched" % p)(s.h, LOWER, n, 1, c_void_p(parr), n, c_void_p(barr), n, c_void_p(inf),
                                                  batch), "potrsBatched")
        for i in range(batch):
            close(mats[i].astype(np.float64) @ s.get(bptrs[i], (n, 1), dt), bs[i].astype(np.float64), tol * n,
                  "batched %d" % i)


@case
def geqrf_orgqr_ormqr(s):
    for p, dt, tol in TYPES:
        for (m, n) in ((1, 1), (6, 4), (40, 40), (75, 37)):
            a = s.mat(m, n, dt)
            pa, tau, inf = s.put(a), s.cu.alloc(bytes(n * np.dtype(dt).itemsize)), s.info()
            s.ok(s.f("cusolverDn%sgeqrf" % p)(s.h, m, n, c_void_p(pa), m, c_void_p(tau), None, 0, c_void_p(inf)), "geqrf")
            qr = s.get(pa, (m, n), dt)
            R = np.triu(qr[:n, :]).astype(np.float64)
            # ormqr on the identity gives Q (left N) and Q^T (left T); right side the same transposed
            for side in (LEFT, RIGHT):
                for trans in (OP_N, OP_T):
                    pc = s.put(np.eye(m, dtype=dt))
                    s.ok(s.f("cusolverDn%sormqr" % p)(s.h, side, trans, m, m, n, c_void_p(pa), m, c_void_p(tau),
                                                       c_void_p(pc), m, None, 0, c_void_p(inf)), "ormqr")
                    q = s.get(pc, (m, m), dt).astype(np.float64)
                    if trans == OP_T:  # Q^T I or I Q^T
                        q = q.T
                    close(q.T @ q, np.eye(m), tol, "%sormqr orthogonal" % p)
                    close(q[:, :n] @ R, a.astype(np.float64), tol * 4, "%sormqr %d %d (%dx%d)" % (p, side, trans, m, n))
            s.ok(s.f("cusolverDn%sorgqr" % p)(s.h, m, n, n, c_void_p(pa), m, c_void_p(tau), None, 0, c_void_p(inf)),
                 "orgqr")
            q = s.get(pa, (m, n), dt).astype(np.float64)
            close(q.T @ q, np.eye(n), tol, "%sorgqr orthonormal" % p)
            close(q @ R, a.astype(np.float64), tol * 4, "%sorgqr QR=A %dx%d" % (p, m, n))


@case
def ormqr_orgqr_match_lapack(s):
    """ormqr (both sides, both transposes, rectangular C, padded leading dimensions) and orgqr (k <= n) on
    LAPACK's own geqrf output against LAPACK's ormqr / orgqr; k below and above the 32-reflector blocks and above
    a group of 8 blocks (prepared together), with a partial last block"""
    import scipy.linalg.lapack as la
    r = np.random.default_rng(9)
    for p, dt, tol in TYPES:
        geqrf, ormqr, orgqr = la.get_lapack_funcs(("geqrf", "ormqr", "orgqr"), dtype=dt)
        for (nq, k, nc) in ((7, 3, 5), (40, 33, 9), (100, 70, 31), (65, 64, 1), (33, 1, 40), (300, 290, 3)):
            qr, tau, _, _ = geqrf(r.standard_normal((nq, k)).astype(dt))
            lda = nq + 2
            st = np.zeros((lda, k), dt)
            st[:nq] = qr
            pa, ptau, inf = s.put(st), s.put(tau.astype(dt)), s.info()
            for side, sd in ((LEFT, "L"), (RIGHT, "R")):
                for trans, tc in ((OP_N, "N"), (OP_T, "T")):
                    c = r.standard_normal((nq, nc) if side == LEFT else (nc, nq)).astype(dt)
                    m, n = c.shape
                    ldc = m + 1
                    cs = np.zeros((ldc, n), dt)
                    cs[:m] = c
                    pc = s.put(cs)
                    s.ok(s.f("cusolverDn%sormqr" % p)(s.h, side, trans, m, n, k, c_void_p(pa), lda, c_void_p(ptau),
                                                       c_void_p(pc), ldc, None, 0, c_void_p(inf)), "ormqr")
                    got = s.get(pc, (ldc, n), dt)
                    want, _, info = ormqr(sd, tc, qr, tau, c, max(1, n if side == LEFT else m) * 64)
                    assert info == 0
                    close(got[:m].astype(np.float64), want.astype(np.float64), tol,
                          "%sormqr %s%s nq %d k %d C %dx%d" % (p, sd, tc, nq, k, m, n))
                    assert np.all(got[m:] == 0), "ormqr wrote C's padding"
            for n in sorted({k, min(nq, k + 3)}):
                full = np.zeros((nq, n), dt)
                full[:, :k] = qr
                st = np.zeros((lda, n), dt)
                st[:nq] = full
                pq = s.put(st)
                s.ok(s.f("cusolverDn%sorgqr" % p)(s.h, nq, n, k, c_void_p(pq), lda, c_void_p(ptau), None, 0,
                                                   c_void_p(inf)), "orgqr")
                want, _, info = orgqr(full, tau, max(1, n) * 64)
                assert info == 0
                close(s.get(pq, (lda, n), dt)[:nq].astype(np.float64), want.astype(np.float64), tol,
                      "%sorgqr %dx%d k %d" % (p, nq, n, k))


@case
def geqrf_matches_lapack(s):
    """the packed factor (R and the reflectors) and tau equal LAPACK's geqrf: panels factored in threadgroup memory
    (a thread per row: up to 1024 rows in f32, 512 in f64) and panels too tall for it, wide matrices, lda padding
    left alone"""
    import scipy.linalg.lapack as lp
    for p, dt, tol in TYPES:
        for (m, n, pad) in ((5, 3, 0), (64, 64, 3), (100, 70, 0), (70, 100, 2), (250, 80, 0), (530, 40, 1), (33, 1, 0), (1030, 33, 0)):
            a = s.mat(m, n, dt)
            lda = m + pad
            full = np.full((lda, n), 7.0, dt)
            full[:m] = a
            pa, tau, inf = s.put(full), s.cu.alloc(bytes(min(m, n) * np.dtype(dt).itemsize)), s.info()
            s.ok(s.f("cusolverDn%sgeqrf" % p)(s.h, m, n, c_void_p(pa), lda, c_void_p(tau), None, 0, c_void_p(inf)),
                 "geqrf")
            assert s.read_info(inf) == 0
            got = s.get(pa, (lda, n), dt)
            assert np.all(got[m:] == 7.0), "%sgeqrf %dx%d: lda padding changed" % (p, m, n)
            qr_ref, tau_ref, _, info = lp.dgeqrf(a.astype(np.float64))
            assert info == 0
            close(got[:m].astype(np.float64), qr_ref, tol * 4, "%sgeqrf %dx%d factor" % (p, m, n))
            close(s.get(tau, (min(m, n),), dt).astype(np.float64), tau_ref, tol, "%sgeqrf %dx%d tau" % (p, m, n))


@case
def syevd(s):
    for p, dt, tol in TYPES:
        for n in (1, 4, 30):
            a = s.mat(n, n, dt)
            a = (a + a.T).astype(dt)
            ref = np.linalg.eigvalsh(a.astype(np.float64))
            for uplo in (LOWER, UPPER):
                junk = np.triu(np.full((n, n), 99.0), 1) if uplo == LOWER else np.tril(np.full((n, n), 99.0), -1)
                pa = s.put((np.tril(a) if uplo == LOWER else np.triu(a)) + junk.astype(dt))
                w, inf = s.cu.alloc(bytes(n * np.dtype(dt).itemsize)), s.info()
                lw = c_int()
                s.ok(s.f("cusolverDn%ssyevd_bufferSize" % p)(s.h, 1, uplo, n, c_void_p(pa), n, c_void_p(w),
                                                              ctypes.byref(lw)), "bufferSize")
                s.ok(s.f("cusolverDn%ssyevd" % p)(s.h, 1, uplo, n, c_void_p(pa), n, c_void_p(w), None, lw, c_void_p(inf)),
                     "syevd")
                ev = s.get(w, (n,), dt)
                close(ev, ref, tol, "%ssyevd values" % p)
                v = s.get(pa, (n, n), dt).astype(np.float64)
                close(a.astype(np.float64) @ v, v * ev.astype(np.float64), tol * n, "%ssyevd vectors" % p)


@case
def gesvd(s):
    for p, dt, tol in TYPES:
        for (m, n) in ((1, 1), (5, 3), (24, 24), (50, 20)):
            a = s.mat(m, n, dt)
            ref = np.linalg.svd(a.astype(np.float64), compute_uv=False)
            for job in (b"A", b"S", b"N"):
                pa = s.put(a)
                ucols = m if job == b"A" else n
                isz = np.dtype(dt).itemsize
                ps, pu, pvt, inf = (s.cu.alloc(bytes(n * isz)), s.cu.alloc(bytes(m * ucols * isz)),
                                    s.cu.alloc(bytes(n * n * isz)), s.info())
                s.ok(s.f("cusolverDn%sgesvd" % p)(s.h, job, job, m, n, pa, m, ps, pu, m, pvt, n, None, 0, None, inf),
                     "gesvd")
                sv = s.get(ps, (n,), dt)
                close(sv, ref, tol, "%sgesvd values" % p)
                if job == b"N":
                    continue
                u = s.get(pu, (m, ucols), dt).astype(np.float64)
                vt = s.get(pvt, (n, n), dt).astype(np.float64)
                close(u.T @ u, np.eye(ucols), tol * 4, "%sgesvd U orthonormal %s" % (p, job))
                close(u[:, :n] @ np.diag(sv.astype(np.float64)) @ vt, a.astype(np.float64), tol * 4,
                      "%sgesvd USVT %s" % (p, job))


@case
def eig_svd_hard(s):
    """syevd: eigenvalue pairs of opposite sign (+-l), repeated eigenvalues, the zero matrix, a diagonal matrix (no
    rotation), an odd and a larger n (the three Jacobi kernels), a padded lda, eigenvalues only (jobz 0); gesvd:
    rank-deficient matrices (zero and repeated columns), U or VT over A (job O), a tall matrix, n = 1, padded
    leading dimensions"""
    for p, dt, tol in (("S", np.float32, 2e-5), ("D", np.float64, 1e-12)):
        r = np.random.default_rng(11)

        def orth(n):
            return np.linalg.qr(r.standard_normal((n, n)))[0]

        sym = []
        q = orth(10)
        sym.append(q @ np.diag([3, -3, 2, -2, 1, -1, 0.5, -0.5, 7, -7.0]) @ q.T)  # +-l pairs
        q = orth(9)
        sym.append(q @ np.diag([2, 2, 2, 2, -1, -1, 5, 5, 5.0]) @ q.T)  # repeated
        sym.append(np.zeros((6, 6)))
        sym.append(np.diag(np.arange(8, 0, -1.0)))
        a = r.standard_normal((65, 65))
        sym.append(a + a.T)
        # S 130: a launch per round; D 70 and S 65: a sweep per launch; the rest in threadgroup memory
        big = 130 if p == "S" else 70
        a = r.standard_normal((big, big))
        sym.append(a + a.T)
        for k, a in enumerate(sym):
            a = a.astype(dt)
            n = a.shape[0]
            ref = np.linalg.eigvalsh(a.astype(np.float64))
            scale = max(1.0, float(np.max(np.abs(ref))))
            for uplo, jobz, lda in ((LOWER, 1, n), (UPPER, 1, n + 3), (LOWER, 0, n)):
                full = np.full((lda, n), 99.0, dt)
                full[:n] = np.tril(a) if uplo == LOWER else np.triu(a)
                full[:n] += (np.triu(np.full((n, n), 99.0), 1) if uplo == LOWER else
                             np.tril(np.full((n, n), 99.0), -1)).astype(dt)
                pa = s.put(full)
                w, inf = s.cu.alloc(bytes(n * np.dtype(dt).itemsize)), s.info()
                s.ok(s.f("cusolverDn%ssyevd" % p)(s.h, jobz, uplo, n, c_void_p(pa), lda, c_void_p(w), None, 0,
                                                  c_void_p(inf)), "syevd")
                ev = s.get(w, (n,), dt).astype(np.float64)
                what = "%ssyevd matrix %d uplo %d jobz %d" % (p, k, uplo, jobz)
                close(ev, ref, tol * n, what + " values")
                assert np.all(np.diff(ev) >= 0), what + " ascending"
                if jobz:
                    v = s.get(pa, (n, n), dt, ld=lda).astype(np.float64)
                    close(v.T @ v, np.eye(n), tol * n, what + " orthonormal")
                    close(a.astype(np.float64) @ v, v * ev, tol * n * scale, what + " A V = V L")
                    rest = s.get(pa, (lda, n), dt, ld=lda)[n:]
                    assert np.all(rest == 99.0), what + " rows beyond n"
                assert s.read_info(inf) == 0

        mats = []
        a = r.standard_normal((12, 7))
        a[:, 3] = 0.0
        a[:, 5] = a[:, 1]
        mats.append(a)  # rank 5
        mats.append(r.standard_normal((200, 9)))
        mats.append(r.standard_normal((6, 1)))
        mats.append(np.zeros((5, 4)))
        mats.append(r.standard_normal((33, 33)))
        isz = np.dtype(dt).itemsize
        for k, a in enumerate(mats):
            a = a.astype(dt)
            m, n = a.shape
            ref = np.linalg.svd(a.astype(np.float64), compute_uv=False)
            for ju, jv in ((b"A", b"A"), (b"O", b"S"), (b"S", b"O"), (b"N", b"S"), (b"A", b"N")):
                lda, ldu, ldvt = m + 2, m + 1, n + 2
                full = np.zeros((lda, n), dt)
                full[:m] = a
                pa = s.put(full)
                ucols = m if ju == b"A" else n
                ps, pu, pvt, inf = (s.cu.alloc(bytes(n * isz)), s.cu.alloc(bytes(ldu * ucols * isz)),
                                    s.cu.alloc(bytes(ldvt * n * isz)), s.info())
                s.ok(s.f("cusolverDn%sgesvd" % p)(s.h, ju, jv, m, n, pa, lda, ps, pu, ldu, pvt, ldvt, None, 0, None,
                                                  inf), "gesvd")
                what = "%sgesvd matrix %d %s%s" % (p, k, ju.decode(), jv.decode())
                sv = s.get(ps, (n,), dt).astype(np.float64)
                close(sv, ref, tol * m, what + " values")
                u = vt = None
                if ju in (b"A", b"S"):
                    u = s.get(pu, (m, ucols), dt, ld=ldu).astype(np.float64)
                elif ju == b"O":
                    u = s.get(pa, (m, n), dt, ld=lda).astype(np.float64)
                if jv in (b"A", b"S"):
                    vt = s.get(pvt, (n, n), dt, ld=ldvt).astype(np.float64)
                elif jv == b"O":
                    vt = s.get(pa, (n, n), dt, ld=lda).astype(np.float64)
                if u is not None:
                    close(u.T @ u, np.eye(u.shape[1]), tol * m, what + " U orthonormal")
                if vt is not None:
                    close(vt @ vt.T, np.eye(n), tol * m, what + " VT orthogonal")
                if u is not None and vt is not None:
                    close(u[:, :n] @ np.diag(sv) @ vt, a.astype(np.float64), tol * m, what + " U S VT = A")


@case
def jacobi_row_ranges(s):
    """syevd and gesvd at the sizes of each Jacobi variant's register path: columns of 33 to 64 rows in threadgroup
    memory (jsmall2), 129 to 256 rows by column blocks (jblock8), and around the edges (32, 64, 128, 256 rows); f64
    (emulated, slow to simulate) at fewer sizes. gesvd factors A = QR first for m >= 2n, except with U over A (job O),
    which the matrices of more than 128 rows take to keep their rows"""
    for p, dt, tol in (("S", np.float32, 2e-5), ("D", np.float64, 1e-12)):
        r = np.random.default_rng(23)
        for n in ((33, 40, 64, 129, 150) if p == "S" else (40, 130)):
            a = r.standard_normal((n, n))
            a = (a + a.T).astype(dt)
            ref = np.linalg.eigvalsh(a.astype(np.float64))
            scale = max(1.0, float(np.max(np.abs(ref))))
            pa = s.put(np.tril(a))
            w, inf = s.cu.alloc(bytes(n * np.dtype(dt).itemsize)), s.info()
            s.ok(s.f("cusolverDn%ssyevd" % p)(s.h, 1, LOWER, n, c_void_p(pa), n, c_void_p(w), None, 0,
                                              c_void_p(inf)), "syevd")
            what = "%ssyevd n %d" % (p, n)
            ev = s.get(w, (n,), dt).astype(np.float64)
            close(ev, ref, tol * n * scale, what + " values")
            v = s.get(pa, (n, n), dt).astype(np.float64)
            close(v.T @ v, np.eye(n), tol * n, what + " orthonormal")
            close(a.astype(np.float64) @ v, v * ev, tol * n * scale, what + " A V = V L")
            assert s.read_info(inf) == 0
        isz = np.dtype(dt).itemsize
        for m, n in (((32, 32), (48, 20), (64, 40), (128, 40), (200, 30), (256, 16)) if p == "S" else
                     ((48, 20), (200, 30))):
            a = r.standard_normal((m, n)).astype(dt)
            ref = np.linalg.svd(a.astype(np.float64), compute_uv=False)
            pa = s.put(a)
            ju = b"O" if m > 128 else b"S"
            ps, pu, pvt, inf = (s.cu.alloc(bytes(n * isz)), s.cu.alloc(bytes(m * n * isz)),
                                s.cu.alloc(bytes(n * n * isz)), s.info())
            s.ok(s.f("cusolverDn%sgesvd" % p)(s.h, ju, b"S", m, n, pa, m, ps, pu, m, pvt, n, None, 0, None, inf),
                 "gesvd")
            what = "%sgesvd %d x %d %s" % (p, m, n, ju.decode())
            sv = s.get(ps, (n,), dt).astype(np.float64)
            close(sv, ref, tol * m * ref[0], what + " values")
            u = s.get(pa if ju == b"O" else pu, (m, n), dt).astype(np.float64)
            vt = s.get(pvt, (n, n), dt).astype(np.float64)
            close(u.T @ u, np.eye(n), tol * m, what + " U orthonormal")
            close(vt @ vt.T, np.eye(n), tol * m, what + " VT orthogonal")
            close(u @ np.diag(sv) @ vt, a.astype(np.float64), tol * m * ref[0], what + " U S VT = A")


@case
def gesvd_tall(s):
    """gesvd of 4100 x 6 and of the same with a zero column (U completed on the host): A = QR first, then 6 x 6 R's
    columns rotated; with U over A (job O) A's own (B of 4096 rows or more: a workgroup per column pair)"""
    for p, dt, tol in (("S", np.float32, 2e-5), ("D", np.float64, 1e-12)):
        r = np.random.default_rng(5)
        m, n = 4100, 6
        a0 = r.standard_normal((m, n)) * np.array([1.0, 3.0, 0.5, 10.0, 1.0, 2.0])
        a1 = a0.copy()
        a1[:, 2] = 0.0
        for k, a in enumerate((a0, a1)):
            a = a.astype(dt)
            ref = np.linalg.svd(a.astype(np.float64), compute_uv=False)
            for ju, jv in ((b"S", b"S"), (b"N", b"N"), (b"O", b"S")):
                pa = s.put(a)
                ps, pu, pvt, inf = (s.cu.alloc(bytes(n * a.itemsize)), s.cu.alloc(bytes(m * n * a.itemsize)),
                                    s.cu.alloc(bytes(n * n * a.itemsize)), s.info())
                s.ok(s.f("cusolverDn%sgesvd" % p)(s.h, ju, jv, m, n, pa, m, ps, pu, m, pvt, n, None, 0, None, inf),
                     "gesvd")
                what = "%sgesvd tall %d %s%s" % (p, k, ju.decode(), jv.decode())
                sv = s.get(ps, (n,), dt).astype(np.float64)
                close(sv, ref, tol * 64, what + " values")
                if ju != b"N":
                    u = s.get(pa if ju == b"O" else pu, (m, n), dt).astype(np.float64)
                    vt = s.get(pvt, (n, n), dt).astype(np.float64)
                    close(u.T @ u, np.eye(n), tol * 64, what + " U orthonormal")
                    close(vt @ vt.T, np.eye(n), tol * 64, what + " VT orthogonal")
                    close(u @ np.diag(sv) @ vt, a.astype(np.float64), tol * 64, what + " U S VT = A")


@case
def generic_64bit(s):
    l = s.l
    for name in ("cusolverDnXgetrf", "cusolverDnXgetrs", "cusolverDnXpotrf", "cusolverDnXpotrs", "cusolverDnXgeqrf",
                 "cusolverDnXsyevd"):
        getattr(l, name).restype = c_int
    params = c_void_p()
    s.ok(l.cusolverDnCreateParams(ctypes.byref(params)), "CreateParams")
    l.cusolverDnXgetrf.argtypes = [c_void_p, c_void_p, c_int64, c_int64, c_int, c_void_p, c_int64, c_void_p, c_int,
                                   c_void_p, ctypes.c_size_t, c_void_p, ctypes.c_size_t, c_void_p]
    l.cusolverDnXgetrs.argtypes = [c_void_p, c_void_p, c_int, c_int64, c_int64, c_int, c_void_p, c_int64, c_void_p,
                                   c_int, c_void_p, c_int64, c_void_p]
    l.cusolverDnXpotrf.argtypes = [c_void_p, c_void_p, c_int, c_int64, c_int, c_void_p, c_int64, c_int, c_void_p,
                                   ctypes.c_size_t, c_void_p, ctypes.c_size_t, c_void_p]
    l.cusolverDnXsyevd.argtypes = [c_void_p, c_void_p, c_int, c_int, c_int64, c_int, c_void_p, c_int64, c_int, c_void_p,
                                   c_int, c_void_p, ctypes.c_size_t, c_void_p, ctypes.c_size_t, c_void_p]
    for p, dt, tol in TYPES:
        t = CUDA_R[dt]
        n = 20
        a = s.mat(n, n, dt)
        pa, ipiv, inf = s.put(a), s.cu.alloc(bytes(8 * n)), s.info()
        s.ok(l.cusolverDnXgetrf(s.h, params, n, n, t, pa, n, ipiv, t, None, 0, None, 0, inf), "Xgetrf")
        b = s.mat(n, 1, dt)
        pb = s.put(b)
        s.ok(l.cusolverDnXgetrs(s.h, params, OP_N, n, 1, t, pa, n, ipiv, t, pb, n, inf), "Xgetrs")
        close(a.astype(np.float64) @ s.get(pb, (n, 1), dt), b.astype(np.float64), tol * n, "Xgetrs")
        spd = s.mat(n, n, dt, spd=True)
        pa = s.put(spd)
        s.ok(l.cusolverDnXpotrf(s.h, params, LOWER, n, t, pa, n, t, None, 0, None, 0, inf), "Xpotrf")
        L = np.tril(s.get(pa, (n, n), dt).astype(np.float64))
        close(L @ L.T, spd.astype(np.float64), tol, "Xpotrf")
        sym = (a + a.T).astype(dt)
        pa, w = s.put(sym), s.cu.alloc(bytes(n * np.dtype(dt).itemsize))
        s.ok(l.cusolverDnXsyevd(s.h, params, 0, LOWER, n, t, pa, n, t, w, t, None, 0, None, 0, inf), "Xsyevd")
        close(s.get(w, (n,), dt), np.linalg.eigvalsh(sym.astype(np.float64)), tol, "Xsyevd")
    s.ok(l.cusolverDnDestroyParams(params), "DestroyParams")


@case
def syevj(s):
    """syevj / syevjBatched with an info object: tolerance, max sweeps, the residual and sweeps it reports"""
    l = s.l
    l.cusolverDnXsyevjSetTolerance.argtypes = [c_void_p, ctypes.c_double]
    info = c_void_p()
    s.ok(l.cusolverDnCreateSyevjInfo(ctypes.byref(info)), "CreateSyevjInfo")
    for p, dt, tol in TYPES:
        s.ok(l.cusolverDnXsyevjSetTolerance(info, 1e-7 if p == "S" else 1e-14), "SetTolerance")
        s.ok(l.cusolverDnXsyevjSetMaxSweeps(info, 30), "SetMaxSweeps")
        s.ok(l.cusolverDnXsyevjSetSortEig(info, 1), "SetSortEig")
        for n in (1, 7, 33, 90):
            a = s.mat(n, n, dt)
            a = (a + a.T).astype(dt)
            ref = np.linalg.eigvalsh(a.astype(np.float64))
            for uplo in (LOWER, UPPER):
                pa, w, inf = s.put(np.tril(a) if uplo == LOWER else np.triu(a)), s.cu.alloc(bytes(n * np.dtype(dt).itemsize)), s.info()
                lw = c_int()
                s.ok(s.f("cusolverDn%ssyevj_bufferSize" % p)(s.h, 1, uplo, n, c_void_p(pa), n, c_void_p(w),
                                                              ctypes.byref(lw), info), "bufferSize")
                s.ok(s.f("cusolverDn%ssyevj" % p)(s.h, 1, uplo, n, c_void_p(pa), n, c_void_p(w), None, lw,
                                                  c_void_p(inf), info), "syevj")
                assert s.read_info(inf) == 0
                ev = s.get(w, (n,), dt)
                close(ev, ref, tol, "%ssyevj values" % p)
                v = s.get(pa, (n, n), dt).astype(np.float64)
                close(v.T @ v, np.eye(n), tol * n, "%ssyevj vectors orthonormal" % p)
                close(a.astype(np.float64) @ v, v * ev.astype(np.float64), tol * n, "%ssyevj vectors" % p)
                r, sw = ctypes.c_double(), c_int()
                s.ok(l.cusolverDnXsyevjGetResidual(s.h, info, ctypes.byref(r)), "GetResidual")
                s.ok(l.cusolverDnXsyevjGetSweeps(s.h, info, ctypes.byref(sw)), "GetSweeps")
                want = np.linalg.norm(a.astype(np.float64) @ v - v * ev.astype(np.float64))
                scale = np.linalg.norm(a.astype(np.float64))
                assert abs(r.value - want) <= tol * 50 * scale, "%ssyevj residual %g, want %g" % (p, r.value, want)
                assert (n == 1 and sw.value == 0) or 1 <= sw.value <= 30, "%ssyevj sweeps %d" % (p, sw.value)
        # batched: contiguous matrices, eigenvalues only for one call and vectors for another
        n, batch = 12, 5
        mats = []
        for _ in range(batch):
            a = s.mat(n, n, dt)
            mats.append(((a + a.T) / 2).astype(dt))
        for jobz in (0, 1):
            pa = s.put(np.concatenate(mats, axis=1))
            w, inf = s.cu.alloc(bytes(n * batch * np.dtype(dt).itemsize)), s.cu.alloc(b"\xff" * 4 * batch)
            s.ok(s.f("cusolverDn%ssyevjBatched" % p)(s.h, jobz, LOWER, n, c_void_p(pa), n, c_void_p(w), None, 0,
                                                     c_void_p(inf), info, batch), "syevjBatched")
            assert list(np.frombuffer(s.cu.read(inf, 4 * batch), np.int32)) == [0] * batch
            ws = s.get(w, (n * batch,), dt).reshape(batch, n)
            allv = s.get(pa, (n, n * batch), dt).astype(np.float64)
            for i, a in enumerate(mats):
                close(ws[i], np.linalg.eigvalsh(a.astype(np.float64)), tol, "%ssyevjBatched values %d" % (p, i))
                if jobz:
                    v = allv[:, i * n:(i + 1) * n]
                    close(a.astype(np.float64) @ v, v * ws[i].astype(np.float64), tol * n, "%ssyevjBatched vectors" % p)
    s.ok(l.cusolverDnDestroySyevjInfo(info), "DestroySyevjInfo")


@case
def gesvdj(s):
    """gesvdj (wide and tall, econ and full, values only) and gesvdjBatched; V not transposed"""
    l = s.l
    info = c_void_p()
    s.ok(l.cusolverDnCreateGesvdjInfo(ctypes.byref(info)), "CreateGesvdjInfo")
    isz = lambda dt: np.dtype(dt).itemsize
    for p, dt, tol in TYPES:
        for (m, n) in ((1, 1), (6, 4), (4, 6), (40, 40), (70, 30), (30, 70)):
            a = s.mat(m, n, dt)
            k = min(m, n)
            ref = np.linalg.svd(a.astype(np.float64), compute_uv=False)
            for jobz, econ in ((1, 1), (1, 0), (0, 0)):
                ucols, vcols = (k, k) if econ else (m, n)
                pa, ps, inf = s.put(a), s.cu.alloc(bytes(k * isz(dt))), s.info()
                ldu, ldv = m + 1, n + 2
                pu, pv = s.cu.alloc(bytes(ldu * m * isz(dt))), s.cu.alloc(bytes(ldv * n * isz(dt)))
                lw = c_int()
                s.ok(s.f("cusolverDn%sgesvdj_bufferSize" % p)(s.h, jobz, econ, m, n, c_void_p(pa), m, c_void_p(ps),
                                                               c_void_p(pu), ldu, c_void_p(pv), ldv, ctypes.byref(lw),
                                                               info), "bufferSize")
                s.ok(s.f("cusolverDn%sgesvdj" % p)(s.h, jobz, econ, m, n, c_void_p(pa), m, c_void_p(ps), c_void_p(pu),
                                                   ldu, c_void_p(pv), ldv, None, lw, c_void_p(inf), info), "gesvdj")
                assert s.read_info(inf) == 0
                sv = s.get(ps, (k,), dt)
                close(sv, ref, tol, "%sgesvdj values %dx%d" % (p, m, n))
                if not jobz:
                    continue
                u = s.get(pu, (m, ucols), dt, ldu).astype(np.float64)
                v = s.get(pv, (n, vcols), dt, ldv).astype(np.float64)
                what = "%sgesvdj %dx%d econ=%d" % (p, m, n, econ)
                close(u.T @ u, np.eye(ucols), tol * 4, what + " U orthonormal")
                close(v.T @ v, np.eye(vcols), tol * 4, what + " V orthonormal")
                close(u[:, :k] @ np.diag(sv.astype(np.float64)) @ v[:, :k].T, a.astype(np.float64), tol * 4, what + " USV^T")
                r, sw = ctypes.c_double(), c_int()
                s.ok(l.cusolverDnXgesvdjGetResidual(s.h, info, ctypes.byref(r)), "GetResidual")
                s.ok(l.cusolverDnXgesvdjGetSweeps(s.h, info, ctypes.byref(sw)), "GetSweeps")
                want = np.linalg.norm(u[:, :k] @ np.diag(sv.astype(np.float64)) @ v[:, :k].T - a.astype(np.float64))
                assert abs(r.value - want) <= tol * 50 * max(1.0, np.linalg.norm(a)), what + " residual %g / %g" % (r.value, want)
                assert k == 1 or sw.value >= 1, what + " sweeps %d" % sw.value
        m, n, batch = 9, 7, 4
        mats = [s.mat(m, n, dt) for _ in range(batch)]
        pa = s.put(np.concatenate(mats, axis=1))
        ps, pu, pv = (s.cu.alloc(bytes(n * batch * isz(dt))), s.cu.alloc(bytes(m * m * batch * isz(dt))),
                      s.cu.alloc(bytes(n * n * batch * isz(dt))))
        inf = s.cu.alloc(b"\xff" * 4 * batch)
        s.ok(s.f("cusolverDn%sgesvdjBatched" % p)(s.h, 1, m, n, c_void_p(pa), m, c_void_p(ps), c_void_p(pu), m,
                                                  c_void_p(pv), n, None, 0, c_void_p(inf), info, batch), "gesvdjBatched")
        sv = s.get(ps, (n * batch,), dt).reshape(batch, n).astype(np.float64)
        us = s.get(pu, (m, m * batch), dt).astype(np.float64)
        vs = s.get(pv, (n, n * batch), dt).astype(np.float64)
        for i, a in enumerate(mats):
            u, v = us[:, i * m:(i + 1) * m], vs[:, i * n:(i + 1) * n]
            close(u[:, :n] @ np.diag(sv[i]) @ v.T, a.astype(np.float64), tol * 4, "%sgesvdjBatched %d" % (p, i))
            close(u.T @ u, np.eye(m), tol * 4, "%sgesvdjBatched U %d" % (p, i))
    s.ok(l.cusolverDnDestroyGesvdjInfo(info), "DestroyGesvdjInfo")


@case
def xgesvd(s):
    """the 64-bit cusolverDnXgesvd"""
    l = s.l
    l.cusolverDnXgesvd.argtypes = [c_void_p, c_void_p, c_char, c_char, c_int64, c_int64, c_int, c_void_p, c_int64, c_int,
                                   c_void_p, c_int, c_void_p, c_int64, c_int, c_void_p, c_int64, c_int, c_void_p,
                                   ctypes.c_size_t, c_void_p, ctypes.c_size_t, c_void_p]
    l.cusolverDnXgesvd_bufferSize.argtypes = [c_void_p, c_void_p, c_char, c_char, c_int64, c_int64, c_int, c_void_p,
                                              c_int64, c_int, c_void_p, c_int, c_void_p, c_int64, c_int, c_void_p,
                                              c_int64, c_int, c_void_p, c_void_p]
    params = c_void_p()
    s.ok(l.cusolverDnCreateParams(ctypes.byref(params)), "CreateParams")
    for p, dt, tol in TYPES:
        t, (m, n) = CUDA_R[dt], (30, 12)
        a = s.mat(m, n, dt)
        isz = np.dtype(dt).itemsize
        pa, ps, pu, pvt, inf = (s.put(a), s.cu.alloc(bytes(n * isz)), s.cu.alloc(bytes(m * n * isz)),
                                s.cu.alloc(bytes(n * n * isz)), s.info())
        dev, host = ctypes.c_size_t(), ctypes.c_size_t()
        s.ok(l.cusolverDnXgesvd_bufferSize(s.h, params, b"S", b"S", m, n, t, pa, m, t, ps, t, pu, m, t, pvt, n, t,
                                           ctypes.byref(dev), ctypes.byref(host)), "Xgesvd_bufferSize")
        s.ok(l.cusolverDnXgesvd(s.h, params, b"S", b"S", m, n, t, pa, m, t, ps, t, pu, m, t, pvt, n, t, None, dev.value,
                                None, host.value, inf), "Xgesvd")
        sv = s.get(ps, (n,), dt).astype(np.float64)
        close(sv, np.linalg.svd(a.astype(np.float64), compute_uv=False), tol, "%s Xgesvd values" % p)
        u, vt = s.get(pu, (m, n), dt).astype(np.float64), s.get(pvt, (n, n), dt).astype(np.float64)
        close(u @ np.diag(sv) @ vt, a.astype(np.float64), tol * 4, "%s Xgesvd USVT" % p)
    s.ok(l.cusolverDnDestroyParams(params), "DestroyParams")


@case
def errors(s):
    l = s.l
    inf = s.info()
    assert l.cusolverDnDgetrf(None, 2, 2, None, 2, None, None, None) == 1  # NOT_INITIALIZED
    assert l.cusolverDnDgetrf(s.h, -1, 2, None, 2, None, None, c_void_p(inf)) == 3  # INVALID_VALUE
    assert l.cusolverDnDpotrf(s.h, 7, 2, None, 2, None, 0, c_void_p(inf)) == 3
    assert l.cusolverDnDgetrs(s.h, OP_N, 4, 1, None, 2, None, None, 4, c_void_p(inf)) == 3  # lda < n
    v = c_int()
    assert l.cusolverGetVersion(ctypes.byref(v)) == 0 and v.value >= 11000


@case
def handles_and_sizes(s):
    """a second handle's stream and destruction, the 64-bit forms' buffer sizes, version properties"""
    l = s.l
    h = c_void_p()
    s.ok(l.cusolverDnCreate(ctypes.byref(h)), "Create")
    st = c_void_p(1)
    s.ok(l.cusolverDnGetStream(h, ctypes.byref(st)), "GetStream")
    assert not st.value
    s.ok(l.cusolverDnSetStream(h, None), "SetStream")
    assert l.cusolverDnGetStream(h, None) != 0
    # the second handle works and is independent of the first
    a = s.mat(8, 8, np.float64, spd=True)
    pa, inf = s.put(a), s.info()
    s.ok(l.cusolverDnDpotrf(h, LOWER, 8, c_void_p(pa), 8, None, 0, c_void_p(inf)), "potrf (second handle)")
    L = np.tril(s.get(pa, (8, 8), np.float64))
    close(L @ L.T, a, 1e-10, "potrf (second handle)")
    s.ok(l.cusolverDnDestroy(h), "Destroy")
    params = c_void_p()
    s.ok(l.cusolverDnCreateParams(ctypes.byref(params)), "CreateParams")
    s.ok(l.cusolverDnSetAdvOptions(params, 0, 0), "SetAdvOptions")
    assert l.cusolverDnSetAdvOptions(None, 0, 0) != 0
    dev, host = ctypes.c_size_t(), ctypes.c_size_t()
    sz = [c_void_p, c_void_p]
    for name, args in (("cusolverDnXgetrf_bufferSize", [c_int64, c_int64, c_int, c_void_p, c_int64, c_int]),
                       ("cusolverDnXpotrf_bufferSize", [c_int, c_int64, c_int, c_void_p, c_int64, c_int]),
                       ("cusolverDnXgeqrf_bufferSize", [c_int64, c_int64, c_int, c_void_p, c_int64, c_int, c_void_p,
                                                        c_int]),
                       ("cusolverDnXsyevd_bufferSize", [c_int, c_int, c_int64, c_int, c_void_p, c_int64, c_int,
                                                        c_void_p, c_int])):
        f = getattr(l, name)
        f.argtypes = [c_void_p, c_void_p] + args + sz
        vals = {"cusolverDnXgetrf_bufferSize": (50, 50, 1, None, 50, 1),
                "cusolverDnXpotrf_bufferSize": (LOWER, 50, 1, None, 50, 1),
                "cusolverDnXgeqrf_bufferSize": (60, 50, 1, None, 60, 1, None, 1),
                "cusolverDnXsyevd_bufferSize": (1, LOWER, 50, 1, None, 50, 1, None, 1)}[name]
        dev.value = host.value = 1 << 60
        s.ok(f(s.h, params, *vals, ctypes.byref(dev), ctypes.byref(host)), name)
        assert dev.value < 1 << 40 and host.value < 1 << 40, name
    s.ok(l.cusolverDnDestroyParams(params), "DestroyParams")
    v, ver = c_int(), c_int()
    got = []
    for ty in (0, 1, 2):
        s.ok(l.cusolverGetProperty(ty, ctypes.byref(v)), "GetProperty")
        got.append(v.value)
    s.ok(l.cusolverGetVersion(ctypes.byref(ver)), "GetVersion")
    assert ver.value == got[0] * 1000 + got[1] * 100 + got[2], (ver.value, got)


@case
def cublas_batched(s):
    """cuBLAS's getrf / getrs / getri / matinv / geqrfBatched (src/solver.rs), on a cuBLAS handle"""
    l = s.l
    bh = c_void_p()
    s.ok(l.cublasCreate_v2(ctypes.byref(bh)), "cublasCreate")
    for p, dt, tol in TYPES:
        n, batch = 12, 3
        mats = [s.mat(n, n, dt) for _ in range(batch)]
        ptrs = [s.put(a) for a in mats]
        parr = s.cu.alloc(np.array(ptrs, dtype=np.uint64).tobytes())
        piv, infos = s.cu.alloc(bytes(4 * n * batch)), s.cu.alloc(bytes(4 * batch))
        s.ok(s.f("cublas%sgetrfBatched" % p)(bh, n, c_void_p(parr), n, c_void_p(piv), c_void_p(infos), batch), "getrfB")
        assert not np.any(s.get(infos, (batch,), np.int32))
        bs = [s.mat(n, 2, dt) for _ in range(batch)]
        bptrs = [s.put(b) for b in bs]
        barr = s.cu.alloc(np.array(bptrs, dtype=np.uint64).tobytes())
        hinfo = c_int(5)
        s.ok(s.f("cublas%sgetrsBatched" % p)(bh, OP_N, n, 2, c_void_p(parr), n, c_void_p(piv), c_void_p(barr), n,
                                             ctypes.byref(hinfo), batch), "getrsB")
        assert hinfo.value == 0
        for i in range(batch):
            close(mats[i].astype(np.float64) @ s.get(bptrs[i], (n, 2), dt), bs[i].astype(np.float64), tol * n,
                  "getrsBatched %d" % i)
        cptrs = [s.cu.alloc(bytes(n * n * np.dtype(dt).itemsize)) for _ in range(batch)]
        carr = s.cu.alloc(np.array(cptrs, dtype=np.uint64).tobytes())
        s.ok(s.f("cublas%sgetriBatched" % p)(bh, n, c_void_p(parr), n, c_void_p(piv), c_void_p(carr), n,
                                             c_void_p(infos), batch), "getriB")
        for i in range(batch):
            close(s.get(cptrs[i], (n, n), dt) @ mats[i].astype(np.float64), np.eye(n), tol * n, "getri %d" % i)
        # matinv keeps A
        ptrs = [s.put(a) for a in mats]
        parr = s.cu.alloc(np.array(ptrs, dtype=np.uint64).tobytes())
        s.ok(s.f("cublas%smatinvBatched" % p)(bh, n, c_void_p(parr), n, c_void_p(carr), n, c_void_p(infos), batch),
             "matinvB")
        for i in range(batch):
            assert np.array_equal(s.get(ptrs[i], (n, n), dt), mats[i])
            close(s.get(cptrs[i], (n, n), dt) @ mats[i].astype(np.float64), np.eye(n), tol * n, "matinv %d" % i)
        # geqrf: R's diagonal magnitudes match numpy's
        m = 16
        qs = [s.mat(m, n, dt) for _ in range(batch)]
        qptrs = [s.put(a) for a in qs]
        qarr = s.cu.alloc(np.array(qptrs, dtype=np.uint64).tobytes())
        tptrs = [s.cu.alloc(bytes(n * np.dtype(dt).itemsize)) for _ in range(batch)]
        tarr = s.cu.alloc(np.array(tptrs, dtype=np.uint64).tobytes())
        s.ok(s.f("cublas%sgeqrfBatched" % p)(bh, m, n, c_void_p(qarr), m, c_void_p(tarr), ctypes.byref(hinfo), batch),
             "geqrfB")
        for i in range(batch):
            r = np.triu(s.get(qptrs[i], (m, n), dt)[:n]).astype(np.float64)
            close(np.abs(np.diag(r)), np.abs(np.diag(np.linalg.qr(qs[i].astype(np.float64))[1])), tol * 4, "geqrfB")
    # an invalid argument: info names it
    assert l.cublasSgetrsBatched(bh, 9, 2, 1, None, 2, None, None, 2, ctypes.byref(hinfo), 1) == 7 and hinfo.value == -2
    l.cublasDestroy_v2(bh)


@case
def getrf_matches_lapack(s):
    """the pivots equal LAPACK's (scipy.linalg.lu_factor, double precision) and the padding rows of lda > m are
    left alone; sizes cross the 32-column panels"""
    import scipy.linalg
    r = np.random.default_rng(5)
    # panels of up to 1024 rows (f64: 512) are factored with a thread per row in registers, taller ones in device
    # memory: (530, 70) and (1050, 64) have both. The register kernel also swaps the other columns' rows up to
    # n = 1024, beyond that laswp does: (40, 1060), (70, 1030)
    for p, dt, tol, shapes in (("D", np.float64, 1e-10, ((33, 33), (100, 64), (64, 100), (130, 130), (1, 7), (7, 1),
                                                         (530, 70), (40, 1060))),
                               ("S", np.float32, 2e-4, ((1050, 64), (40, 40), (300, 300), (70, 1030), (65, 1024)))):
        for (m, n) in shapes:
            a = r.standard_normal((m, n)).astype(dt)
            lda = m + 3
            store = np.full((lda, n), 777.0, dt)
            store[:m] = a
            pa, ipiv, inf = s.put(store), s.cu.alloc(bytes(4 * min(m, n))), s.info()
            s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, m, n, c_void_p(pa), lda, None, c_void_p(ipiv), c_void_p(inf)),
                 "getrf")
            got = s.get(pa, (lda, n), dt)
            assert np.all(got[m:] == 777.0), "padding rows changed"
            lu, piv = scipy.linalg.lu_factor(a, check_finite=False)
            mine = s.get(ipiv, (min(m, n),), np.int32)
            assert np.array_equal(mine, piv[:min(m, n)] + 1), "%s %dx%d: pivots %s vs LAPACK %s" % (
                p, m, n, mine[:8], piv[:8] + 1)
            close(got[:m].astype(np.float64), lu.astype(np.float64), tol, "%s LU factors %dx%d" % (p, m, n))


@case
def getrf_pivot_ties(s):
    """entries in {-1, 0, 1}: every column has many equal |values|, and LAPACK takes the first in the current
    row order (the register kernel keeps rows in place and breaks ties by their position after the swaps, across
    SIMD groups too). The pivots equal scipy's (LAPACK) and P L U reproduces A"""
    import scipy.linalg
    r = np.random.default_rng(17)
    for p, dt, tol in TYPES:
        for (m, n) in ((32, 32), (40, 40), (70, 50), (130, 64), (33, 90)):
            a = r.integers(-1, 2, (m, n)).astype(dt)
            pa, ipiv, inf = s.put(a), s.cu.alloc(bytes(4 * min(m, n))), s.info()
            s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, m, n, c_void_p(pa), m, None, c_void_p(ipiv), c_void_p(inf)),
                 "getrf")
            got = s.get(pa, (m, n), dt).astype(np.float64)
            mine = s.get(ipiv, (min(m, n),), np.int32)
            _, piv = scipy.linalg.lu_factor(a.astype(np.float64), check_finite=False)
            # in f32 later columns round differently from f64 LAPACK; the first panel's pivots are exact ties
            k = min(m, n) if dt == np.float64 else 1
            assert np.array_equal(mine[:k], piv[:k] + 1), "%s %dx%d: pivots %s vs LAPACK %s" % (
                p, m, n, mine[:12], piv[:12] + 1)
            kk = min(m, n)
            L = np.tril(got[:, :kk], -1) + np.eye(m, kk)
            U = np.triu(got[:kk])
            pa_ = a.astype(np.float64).copy()
            for i, q in enumerate(mine):
                pa_[[i, q - 1]] = pa_[[q - 1, i]]
            close(L @ U, pa_, tol * max(m, n), "%s P L U %dx%d" % (p, m, n))


@case
def getrf_singular_cases(s):
    for p, dt, _ in TYPES:
        # a zero column inside the second panel: info names it, the rest is still factored
        n = 48
        a = s.mat(n, n, dt)
        a[:, 40] = 0
        pa, ipiv, inf = s.put(a), s.cu.alloc(bytes(4 * n)), s.info()
        s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, n, n, c_void_p(pa), n, None, c_void_p(ipiv), c_void_p(inf)), "getrf")
        assert s.read_info(inf) == 41, "info %d" % s.read_info(inf)
        # the zero matrix: info 1, no interchanges
        z = np.zeros((5, 5), dt)
        pz = s.put(z)
        s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, 5, 5, c_void_p(pz), 5, None, c_void_p(ipiv), c_void_p(inf)), "getrf")
        assert s.read_info(inf) == 1
        assert list(s.get(ipiv, (5,), np.int32)) == [1, 2, 3, 4, 5]
        # equal magnitudes: the first one is the pivot
        o = np.ones((4, 4), dt)
        o[2, 0] = -1
        po = s.put(o)
        s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, 4, 4, c_void_p(po), 4, None, c_void_p(ipiv), c_void_p(inf)), "getrf")
        assert s.get(ipiv, (1,), np.int32)[0] == 1


@case
def potrf_failures_and_padding(s):
    for p, dt, tol in TYPES:
        n = 50
        a = s.mat(n, n, dt, spd=True)
        for uplo in (LOWER, UPPER):
            # not positive definite at order 40 (second panel)
            b = a.astype(np.float64).copy()
            b[39, 39] = -1e3
            pa, inf = s.put(b.astype(dt)), s.info()
            s.ok(s.f("cusolverDn%spotrf" % p)(s.h, uplo, n, c_void_p(pa), n, None, 0, c_void_p(inf)), "potrf")
            assert s.read_info(inf) == 40, "info %d" % s.read_info(inf)
            # lda > n: the padding and the other triangle are left alone
            lda = n + 2
            store = np.full((lda, n), 555.0)
            store[:n] = a
            pa = s.put(store.astype(dt))
            s.ok(s.f("cusolverDn%spotrf" % p)(s.h, uplo, n, c_void_p(pa), lda, None, 0, c_void_p(inf)), "potrf")
            assert s.read_info(inf) == 0
            got = s.get(pa, (lda, n), dt).astype(np.float64)
            assert np.all(got[n:] == 555.0), "padding changed"
            other = np.triu(got[:n], 1) if uplo == LOWER else np.tril(got[:n], -1)
            want = np.triu(a, 1) if uplo == LOWER else np.tril(a, -1)
            assert np.array_equal(other, want.astype(dt).astype(np.float64)), "the other triangle changed"
            f = np.tril(got[:n]) if uplo == LOWER else np.triu(got[:n]).T
            close(f @ f.T, a.astype(np.float64), tol, "%spotrf lda %d" % (p, lda))


@case
def random_sweep(s):
    """seeded random sizes: LU solves, Cholesky solves and QR, single and double"""
    r = np.random.default_rng(9)
    for _ in range(10):
        p, dt, tol = TYPES[int(r.integers(0, 2))]
        n = int(r.integers(1, 100))
        a = s.mat(n, n, dt)
        pa, ipiv, inf = s.put(a), s.cu.alloc(bytes(4 * n)), s.info()
        s.ok(s.f("cusolverDn%sgetrf" % p)(s.h, n, n, c_void_p(pa), n, None, c_void_p(ipiv), c_void_p(inf)), "getrf")
        b = s.mat(n, 2, dt)
        pb = s.put(b)
        s.ok(s.f("cusolverDn%sgetrs" % p)(s.h, OP_N, n, 2, c_void_p(pa), n, c_void_p(ipiv), c_void_p(pb), n,
                                           c_void_p(inf)), "getrs")
        close(a.astype(np.float64) @ s.get(pb, (n, 2), dt), b.astype(np.float64), tol * n, "getrs %d" % n)
        spd = s.mat(n, n, dt, spd=True)
        uplo = int(r.integers(0, 2))
        pa, pb = s.put(spd), s.put(b)
        s.ok(s.f("cusolverDn%spotrf" % p)(s.h, uplo, n, c_void_p(pa), n, None, 0, c_void_p(inf)), "potrf")
        s.ok(s.f("cusolverDn%spotrs" % p)(s.h, uplo, n, 2, c_void_p(pa), n, c_void_p(pb), n, c_void_p(inf)), "potrs")
        close(spd.astype(np.float64) @ s.get(pb, (n, 2), dt), b.astype(np.float64), tol * n, "potrs %d" % n)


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
