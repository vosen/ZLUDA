#!/usr/bin/env python3
"""ZLUDA's cuBLAS (src/blas.rs: MLIR kernels on the AGX backend) against numpy references.

Each case calls the cublas* entry point of libzluda_metal.so through ctypes, with random data, and compares the
result with numpy's (float64) result: relative error (max |got - want| / max |want|) within a tolerance per type
(f32 1e-5 * sqrt(k), f64 1e-12, f16 / bf16 outputs their precision). Cases cover transposes, leading dimensions
larger than the rows, negative and non-unit increments, alpha / beta = 0 and 1, both pointer modes, batches.

  test_blas.py [--lib LIB] [-k SUBSTR] [-v]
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

c_int, c_void_p, c_int64 = ctypes.c_int, ctypes.c_void_p, ctypes.c_int64
N, T = 0, 1
rng = np.random.default_rng(1234)


class Blas:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        sib = os.path.normpath(os.path.join(HERE, "..", "..", "..", "..", "llvm-project", "build", "bin", "llvm-air2agx"))
        if os.path.exists(sib):
            os.environ.setdefault("ZLUDA_AGX_AIR2AGX", sib)
        self.cu = ptxconf.Cuda(lib)
        self.l = self.cu.l
        self.h = c_void_p()
        self.ok(self.l.cublasCreate_v2(ctypes.byref(self.h)), "cublasCreate")

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def dev(self, a):
        a = np.ascontiguousarray(a)
        return self.cu.alloc(a.tobytes()), a

    def get(self, p, like):
        return np.frombuffer(self.cu.read(p, like.nbytes), dtype=like.dtype).reshape(like.shape)

    def call(self, name, *args):
        f = getattr(self.l, name)
        conv = []
        for a in args:
            if isinstance(a, float):
                raise TypeError("pass scalars by pointer")
            conv.append(a)
        self.ok(f(*conv), name)

    def set_pointer_mode(self, m):
        self.ok(self.l.cublasSetPointerMode_v2(self.h, m), "cublasSetPointerMode")


def ptr(v, t):
    x = t(v)
    return ctypes.byref(x), x


def rel(got, want):
    got, want = np.asarray(got, np.float64), np.asarray(want, np.float64)
    den = max(np.max(np.abs(want)), 1e-30)
    return float(np.max(np.abs(got - want)) / den)


CASES = []


def case(f):
    CASES.append(f)
    return f


def ctype(dt):
    return ctypes.c_float if dt == np.float32 else ctypes.c_double


def tol(dt, k=1):
    return 2e-5 * max(1, np.sqrt(k)) if dt == np.float32 else 1e-12 * max(1, np.sqrt(k))


def P(dt):
    return "S" if dt == np.float32 else "D"


def strided(n, inc, dt):
    """a vector of n elements at increment inc (storage, logical view as numpy indexes)"""
    store = rng.standard_normal(max(1, 1 + (n - 1) * abs(inc))).astype(dt)
    idx = np.arange(n) * abs(inc)
    if inc < 0:
        idx = idx[::-1]
    return store, idx


for dt in (np.float32, np.float64):
    for n, incx, incy in ((1, 1, 1), (1000, 1, 1), (777, 2, -3), (5000, -1, 2)):
        @case
        def axpy(b, dt=dt, n=n, incx=incx, incy=incy):
            x, ix = strided(n, incx, dt)
            y, iy = strided(n, incy, dt)
            alpha = 0.75
            px, _ = b.dev(x)
            py, y0 = b.dev(y)
            a, _keep = ptr(alpha, ctype(dt))
            b.call("cublas%saxpy_v2" % P(dt), b.h, n, a, c_void_p(px), incx, c_void_p(py), incy)
            want = y0.astype(np.float64).copy()
            want[iy] += alpha * x.astype(np.float64)[ix]
            return rel(b.get(py, y0), want), tol(dt)

        @case
        def dot(b, dt=dt, n=n, incx=incx, incy=incy):
            x, ix = strided(n, incx, dt)
            y, iy = strided(n, incy, dt)
            px, _ = b.dev(x)
            py, _ = b.dev(y)
            r = ctype(dt)()
            b.call("cublas%sdot_v2" % P(dt), b.h, n, c_void_p(px), incx, c_void_p(py), incy, ctypes.byref(r))
            want = np.dot(x.astype(np.float64)[ix], y.astype(np.float64)[iy])
            return abs(r.value - want) / max(1.0, np.sum(np.abs(x[ix] * y[iy]))), tol(dt, n)

    for n, inc in ((1, 1), (3000, 1), (999, 3)):
        @case
        def scal_nrm2_asum_amax(b, dt=dt, n=n, inc=inc):
            x, ix = strided(n, inc, dt)
            px, x0 = b.dev(x)
            r = ctype(dt)()
            b.call("cublas%snrm2_v2" % P(dt), b.h, n, c_void_p(px), inc, ctypes.byref(r))
            e = abs(r.value - np.linalg.norm(x.astype(np.float64)[ix])) / np.linalg.norm(x[ix])
            b.call("cublas%sasum_v2" % P(dt), b.h, n, c_void_p(px), inc, ctypes.byref(r))
            e = max(e, abs(r.value - np.sum(np.abs(x.astype(np.float64)[ix]))) / np.sum(np.abs(x[ix])))
            i = c_int()
            b.call("cublasI%samax_v2" % P(dt).lower(), b.h, n, c_void_p(px), inc, ctypes.byref(i))
            if i.value != int(np.argmax(np.abs(x[ix]))) + 1:
                return 1.0, 0
            b.call("cublasI%samin_v2" % P(dt).lower(), b.h, n, c_void_p(px), inc, ctypes.byref(i))
            if i.value != int(np.argmin(np.abs(x[ix]))) + 1:
                return 1.0, 0
            a, _keep = ptr(-2.0, ctype(dt))
            b.call("cublas%sscal_v2" % P(dt), b.h, n, a, c_void_p(px), inc)
            want = x0.astype(np.float64).copy()
            want[ix] *= -2.0
            return max(e, rel(b.get(px, x0), want)), tol(dt, n)

    @case
    def copy_swap(b, dt=dt):
        n = 1234
        x, ix = strided(n, 2, dt)
        y, iy = strided(n, -1, dt)
        px, x0 = b.dev(x)
        py, y0 = b.dev(y)
        b.call("cublas%sswap_v2" % P(dt), b.h, n, c_void_p(px), 2, c_void_p(py), -1)
        wx, wy = x0.copy(), y0.copy()
        wx[ix], wy[iy] = y0[iy], x0[ix]
        e = max(rel(b.get(px, x0), wx), rel(b.get(py, y0), wy))
        b.call("cublas%scopy_v2" % P(dt), b.h, n, c_void_p(px), 2, c_void_p(py), -1)
        wy2 = wy.copy()
        wy2[iy] = wx[ix]
        return max(e, rel(b.get(py, y0), wy2)), 0 if e == 0 else 1e-30

    # (the last two: few rows of a long dot product, split into column chunks with a remainder)
    for trans, m, n, lda in ((N, 100, 70, 100), (T, 64, 129, 80), (N, 1, 300, 5), (T, 9001, 40, 9003), (N, 30, 8500, 31),
                                  # (short contiguous rows over many rows: gemv_n, lanes over rows)
                                  (T, 16, 3000, 18),
                                  # (f64, and f32 under 512 rows: many rows, long rows split into chunks with a remainder)
                                  (N, 200, 4301, 203)):
        @case
        def gemv(b, dt=dt, trans=trans, m=m, n=n, lda=lda):
            A = rng.standard_normal((n, lda)).astype(dt)  # column-major m x n with leading dimension lda: A[j, i]
            xs, ys = (n, m) if trans == N else (m, n)
            x, ix = strided(xs, 1, dt)
            y, iy = strided(ys, -2, dt)
            pa, _ = b.dev(A)
            px, _ = b.dev(x)
            py, y0 = b.dev(y)
            al, _k1 = ptr(1.5, ctype(dt))
            be, _k2 = ptr(-0.5, ctype(dt))
            b.call("cublas%sgemv_v2" % P(dt), b.h, trans, m, n, al, c_void_p(pa), lda, c_void_p(px), 1, be,
                   c_void_p(py), -2)
            Am = A.astype(np.float64)[:, :m].T  # m x n
            op = Am if trans == N else Am.T
            want = y0.astype(np.float64).copy()
            want[iy] = 1.5 * op @ x.astype(np.float64)[ix] - 0.5 * want[iy]
            return rel(b.get(py, y0), want), tol(dt, max(m, n))

    # (the shapes with m, n multiples of 16 and k of 8 take the SIMD-group matrix kernel for f32)
    for ta, tb, m, n, k, beta in ((N, N, 64, 64, 64, 0.0), (T, N, 100, 37, 81, 1.0), (N, T, 129, 130, 3, -0.5),
                                  (T, T, 7, 200, 65, 0.25), (N, N, 48, 32, 40, 1.0), (T, N, 32, 64, 16, -1.0),
                                  (N, T, 16, 16, 8, 0.5), (T, T, 80, 48, 24, 2.0),
                                  # (f32 split K: few tiles and a long k, the slices summed by ksum_f32)
                                  (N, N, 32, 48, 1024, 0.0), (T, T, 40, 24, 512, 0.75),
                                  # (dgemm split K from k = 128: 32-wide slices, summed by dksum)
                                  (N, T, 50, 70, 150, -0.5),
                                  # (gemm_tiny: m or n under 16, m n k at most 16384)
                                  (T, N, 5, 9, 12, 1.0), (N, T, 12, 3, 40, 0.0),
                                  # (past gemm_tiny with one side under 16: a batched GEMV; f32 from m n k 2^22 that side
                                  # padded to 16 for the matrix kernel)
                                  (N, N, 256, 8, 40, 0.5), (T, N, 9, 300, 64, 1.0), (N, T, 100, 15, 33, 0.0),
                                  (T, T, 15, 200, 40, -1.0), (N, N, 3000, 4, 5, 0.5), (T, N, 7, 3000, 3, 0.0),
                                  (N, T, 2100, 8, 256, 0.5), (T, N, 9, 2000, 256, 1.0),
                                  # (matrix kernel, tiles overlapping in one dimension only with beta: the bands of C
                                  # copied for the last two block rows / columns; 32 x 32 tiles from 256 of them)
                                  (N, N, 40, 48, 24, 1.0), (T, N, 48, 70, 32, 0.5), (N, N, 520, 512, 16, 0.5),
                                  (N, T, 512, 530, 8, -1.0),
                                  # (m or n of 1: a GEMV; a long k its column-split path)
                                  (N, N, 1, 70, 33, 0.5), (T, N, 1, 40, 100, 0.0), (N, T, 1, 20, 9000, 1.0),
                                  (T, T, 1, 300, 50, -0.5), (N, N, 90, 1, 20, 1.0), (T, N, 64, 1, 128, 0.0),
                                  (N, T, 33, 1, 8200, 0.5), (T, T, 45, 1, 17, 2.0), (N, T, 1, 1, 10000, 0.5), (N, N, 1, 2500, 20, 0.5)):
        @case
        def gemm(b, dt=dt, ta=ta, tb=tb, m=m, n=n, k=k, beta=beta):
            lda = (m if ta == N else k) + 3
            ldb = (k if tb == N else n) + 1
            ldc = m + 2
            A = rng.standard_normal(((k if ta == N else m), lda)).astype(dt)
            B = rng.standard_normal(((n if tb == N else k), ldb)).astype(dt)
            C = rng.standard_normal((n, ldc)).astype(dt)
            pa, _ = b.dev(A)
            pb, _ = b.dev(B)
            pc, c0 = b.dev(C)
            al, _k1 = ptr(0.5, ctype(dt))
            be, _k2 = ptr(beta, ctype(dt))
            b.call("cublas%sgemm_v2" % P(dt), b.h, ta, tb, m, n, k, al, c_void_p(pa), lda, c_void_p(pb), ldb, be,
                   c_void_p(pc), ldc)
            Am = A.astype(np.float64)[:, :(m if ta == N else k)].T
            Bm = B.astype(np.float64)[:, :(k if tb == N else n)].T
            opA = Am if ta == N else Am.T
            opB = Bm if tb == N else Bm.T
            want = c0.astype(np.float64).copy()
            want[:, :m] = (0.5 * opA @ opB + beta * want[:, :m].T).T
            return rel(b.get(pc, c0), want), tol(dt, k)

    @case
    def gemm_strided_batched_device_scalars(b, dt=dt):
        m, n, k, batch = 33, 17, 40, 3
        return batched(b, dt, m, n, k, batch)

    @case
    def gemm_strided_batched_mma(b, dt=dt):
        return batched(b, dt, 32, 48, 24, 4)

    @case
    def gemm_strided_batched_tiny(b, dt=dt):
        return batched(b, dt, 4, 6, 5, 300)

    @case
    def gemm_strided_batched_m1(b, dt=dt):
        return batched(b, dt, 1, 30, 20, 5)

    @case
    def gemm_strided_batched_n1(b, dt=dt):
        return batched(b, dt, 25, 1, 40, 6)

    def batched(b, dt, m, n, k, batch):
        A = rng.standard_normal((batch, k, m)).astype(dt)
        B = rng.standard_normal((batch, n, k)).astype(dt)
        C = rng.standard_normal((batch, n, m)).astype(dt)
        pa, _ = b.dev(A)
        pb, _ = b.dev(B)
        pc, c0 = b.dev(C)
        pal, _ = b.dev(np.array([2.0], dt))
        pbe, _ = b.dev(np.array([1.0], dt))
        b.set_pointer_mode(1)
        try:
            b.call("cublas%sgemmStridedBatched" % P(dt), b.h, N, N, m, n, k, c_void_p(pal), c_void_p(pa), m,
                   c_int64(m * k), c_void_p(pb), k, c_int64(k * n), c_void_p(pbe), c_void_p(pc), m, c_int64(m * n), batch)
        finally:
            b.set_pointer_mode(0)
        want = np.stack([(2.0 * A[i].T.astype(np.float64) @ B[i].T.astype(np.float64) + C[i].T).T for i in range(batch)])
        return rel(b.get(pc, c0), want), tol(dt, k)


# ------------------------------------------------------------------------------------------- level 1 / 2 / 3
LOWER, UPPER = 0, 1
LEFT, RIGHT = 0, 1


def colmajor(rows, cols, ld, dt):
    """storage of a column-major rows x cols matrix with leading dimension ld (numpy [col, row]) and its matrix"""
    st = rng.standard_normal((max(cols, 1), ld)).astype(dt)
    return st, st.astype(np.float64)[:cols, :rows].T


def vec(n, inc, dt):
    x, ix = strided(n, inc, dt)
    return x, ix, x.astype(np.float64)[ix]


def tri_of(M, uplo, diag):
    T = np.triu(M) if uplo == UPPER else np.tril(M)
    if diag == 1:
        np.fill_diagonal(T, 1.0)
    return T


def sym_of(M, uplo):
    T = np.triu(M) if uplo == UPPER else np.tril(M)
    return T + T.T - np.diag(np.diag(M))


def band_store(M, kl, ku, ld, dt):
    """LAPACK band storage of M (m x n): AB[ku + i - j, j]"""
    m, n = M.shape
    st = rng.standard_normal((n, ld)).astype(dt)  # garbage outside the band
    for j in range(n):
        for i in range(max(0, j - ku), min(m, j + kl + 1)):
            st[j, ku + i - j] = M[i, j]
    return st


def packed_store(M, uplo, dt):
    n = M.shape[0]
    out = []
    for j in range(n):
        out += list(M[:j + 1, j]) if uplo == UPPER else list(M[j:, j])
    return np.array(out, dt)


def tri_band_store(M, uplo, k, ld, dt):
    """symmetric / triangular band storage: upper AB[k + i - j, j], lower AB[i - j, j]"""
    n = M.shape[0]
    st = rng.standard_normal((n, ld)).astype(dt)
    for j in range(n):
        rng_i = range(max(0, j - k), j + 1) if uplo == UPPER else range(j, min(n, j + k + 1))
        for i in rng_i:
            st[j, (k + i - j) if uplo == UPPER else (i - j)] = M[i, j]
    return st


def banded(M, kl, ku):
    m, n = M.shape
    i, j = np.indices((m, n))
    return np.where((i - j <= kl) & (j - i <= ku), M, 0.0)


for dt in (np.float32, np.float64):

    @case
    def rot_rotm(b, dt=dt):
        n = 300
        x, ix, xv = vec(n, 2, dt)
        y, iy, yv = vec(n, -1, dt)
        px, x0 = b.dev(x)
        py, y0 = b.dev(y)
        c, s = 0.6, 0.8
        b.call("cublas%srot_v2" % P(dt), b.h, n, c_void_p(px), 2, c_void_p(py), -1, ptr(c, ctype(dt))[0], ptr(s, ctype(dt))[0])
        wx, wy = x0.astype(np.float64).copy(), y0.astype(np.float64).copy()
        wx[ix], wy[iy] = c * xv + s * yv, c * yv - s * xv
        e = max(rel(b.get(px, x0), wx), rel(b.get(py, y0), wy))
        for flag in (-1.0, 0.0, 1.0, -2.0):
            hp = np.array([flag, 0.5, -0.25, 1.5, 2.0], dt)
            x1, y1 = b.get(px, x0).astype(np.float64).copy(), b.get(py, y0).astype(np.float64).copy()
            b.call("cublas%srotm_v2" % P(dt), b.h, n, c_void_p(px), 2, c_void_p(py), -1, hp.ctypes.data_as(c_void_p))
            h11, h21, h12, h22 = {-1.0: (0.5, -0.25, 1.5, 2.0), 0.0: (1, -0.25, 1.5, 1), 1.0: (0.5, -1, 1, 2.0),
                                  -2.0: (1, 0, 0, 1)}[flag]
            a_, b_ = x1[ix].copy(), y1[iy].copy()
            x1[ix], y1[iy] = h11 * a_ + h12 * b_, h21 * a_ + h22 * b_
            e = max(e, rel(b.get(px, x0), x1), rel(b.get(py, y0), y1))
        return e, tol(dt, 4)

    @case
    def rotg_rotmg(b, dt=dt):
        ct = ctype(dt)
        e = 0.0
        for a0, b0 in ((3.0, 4.0), (-5.0, 2.0), (0.0, 0.0), (1.0, -7.0)):
            a, bb, c, s = ct(a0), ct(b0), ct(), ct()
            b.call("cublas%srotg_v2" % P(dt), b.h, ctypes.byref(a), ctypes.byref(bb), ctypes.byref(c), ctypes.byref(s))
            r = np.hypot(a0, b0)
            if r == 0:
                e = max(e, abs(c.value - 1) + abs(s.value) + abs(a.value))
                continue
            r = np.copysign(r, a0 if abs(a0) > abs(b0) else b0)
            e = max(e, abs(a.value - r) / abs(r), abs(c.value - a0 / r), abs(s.value - b0 / r))
            # (c s; -s c) (a b)^T = (r 0)^T
            e = max(e, abs(-s.value * a0 + c.value * b0) / abs(r))
        for d1v, d2v, x1v, y1v in ((2.0, 3.0, 1.5, 0.5), (1.0, 1.0, 0.25, 2.0), (4.0, 0.5, -1.0, 3.0)):
            d1, d2, x1, y1 = ct(d1v), ct(d2v), ct(x1v), ct(y1v)
            prm = (ct * 5)()
            b.call("cublas%srotmg_v2" % P(dt), b.h, ctypes.byref(d1), ctypes.byref(d2), ctypes.byref(x1), ctypes.byref(y1), prm)
            flag = prm[0]
            H = {-1.0: [[prm[1], prm[3]], [prm[2], prm[4]]], 0.0: [[1, prm[3]], [prm[2], 1]],
                 1.0: [[prm[1], 1], [-1, prm[4]]], -2.0: [[1, 0], [0, 1]]}[flag]
            # H (sqrt(d1) x1, sqrt(d2) y1) in the scaled basis: the second component vanishes
            v = np.array(H) @ np.array([x1v, y1v])
            e = max(e, abs(v[1]) / max(abs(v[0]), 1e-30), abs(v[0] - x1.value) / abs(v[0]))
            # d1' x1'^2 + ... preserves the weighted norm: d1 x1^2 + d2 y1^2 = d1' (x1')^2
            e = max(e, abs(d1v * x1v ** 2 + d2v * y1v ** 2 - d1.value * x1.value ** 2) / (d1v * x1v ** 2 + d2v * y1v ** 2))
        return e, tol(dt, 16)

    for m, n, incx, incy in ((70, 50, 1, 1), (33, 97, -2, 3)):
        @case
        def ger(b, dt=dt, m=m, n=n, incx=incx, incy=incy):
            lda = m + 3
            A, Am = colmajor(m, n, lda, dt)
            x, ix, xv = vec(m, incx, dt)
            y, iy, yv = vec(n, incy, dt)
            pa, a0 = b.dev(A)
            px, _ = b.dev(x)
            py, _ = b.dev(y)
            b.call("cublas%sger_v2" % P(dt), b.h, m, n, ptr(0.75, ctype(dt))[0], c_void_p(px), incx, c_void_p(py), incy, c_void_p(pa), lda)
            want = a0.astype(np.float64).copy()
            want[:n, :m] += (0.75 * np.outer(xv, yv)).T
            return rel(b.get(pa, a0), want), tol(dt)

    for uplo in (LOWER, UPPER):
        @case
        def syr_syr2(b, dt=dt, uplo=uplo):
            n, lda = 45, 50
            A, Am = colmajor(n, n, lda, dt)
            x, ix, xv = vec(n, 1, dt)
            y, iy, yv = vec(n, -2, dt)
            pa, a0 = b.dev(A)
            px, _ = b.dev(x)
            py, _ = b.dev(y)
            b.call("cublas%ssyr_v2" % P(dt), b.h, uplo, n, ptr(0.5, ctype(dt))[0], c_void_p(px), 1, c_void_p(pa), lda)
            b.call("cublas%ssyr2_v2" % P(dt), b.h, uplo, n, ptr(-1.5, ctype(dt))[0], c_void_p(px), 1, c_void_p(py), -2, c_void_p(pa), lda)
            upd = 0.5 * np.outer(xv, xv) - 1.5 * (np.outer(xv, yv) + np.outer(yv, xv))
            mask = np.triu(np.ones((n, n))) if uplo == UPPER else np.tril(np.ones((n, n)))
            want = a0.astype(np.float64).copy()
            want[:n, :n] += (upd * mask).T
            return rel(b.get(pa, a0), want), tol(dt, 4)

        for n, lda in ((61, 64), (150, 153)):  # (150: the triangle kernels' 32-row blocks)
            @case
            def symv_sbmv_spmv(b, dt=dt, uplo=uplo, n=n, lda=lda):
                k = 5
                A, Am = colmajor(n, n, lda, dt)
                x, ix, xv = vec(n, 2, dt)
                e = 0.0
                for kind in ("symv", "sbmv", "spmv"):
                    y, iy, yv = vec(n, -1, dt)
                    py, y0 = b.dev(y)
                    px, _ = b.dev(x)
                    if kind == "symv":
                        S_ = sym_of(Am, uplo)
                        pa, _ = b.dev(A)
                        b.call("cublas%ssymv_v2" % P(dt), b.h, uplo, n, ptr(1.25, ctype(dt))[0], c_void_p(pa), lda, c_void_p(px), 2,
                               ptr(0.5, ctype(dt))[0], c_void_p(py), -1)
                    elif kind == "sbmv":
                        S_ = banded(sym_of(Am, uplo), k, k)
                        pa, _ = b.dev(tri_band_store(S_, uplo, k, k + 2, dt))
                        b.call("cublas%ssbmv_v2" % P(dt), b.h, uplo, n, k, ptr(1.25, ctype(dt))[0], c_void_p(pa), k + 2, c_void_p(px), 2,
                               ptr(0.5, ctype(dt))[0], c_void_p(py), -1)
                    else:
                        S_ = sym_of(Am, uplo)
                        pa, _ = b.dev(packed_store(S_, uplo, dt))
                        b.call("cublas%sspmv_v2" % P(dt), b.h, uplo, n, ptr(1.25, ctype(dt))[0], c_void_p(pa), c_void_p(px), 2,
                               ptr(0.5, ctype(dt))[0], c_void_p(py), -1)
                    S_ = S_.astype(dt).astype(np.float64)
                    want = y0.astype(np.float64).copy()
                    want[iy] = 1.25 * S_ @ xv + 0.5 * yv
                    e = max(e, rel(b.get(py, y0), want))
                return e, tol(dt, n)

        for trans, diag, n, inc in ((N, 0, 57, -3), (N, 1, 57, -3), (T, 0, 57, -3), (T, 1, 57, -3), (N, 0, 150, 1), (T, 1, 150, 1), (T, 0, 200, -2)):
                @case
                def trmv_trsv(b, dt=dt, uplo=uplo, trans=trans, diag=diag, n=n, inc=inc):
                    lda, k = n + 3, 4
                    A, Am = colmajor(n, n, lda, dt)
                    A *= dt(2.0 / n)  # well conditioned, with the unit diagonal too
                    for i in range(n):
                        A[i, i] += 1
                    Am = A.astype(np.float64)[:n, :n].T
                    e = 0.0
                    for kind in ("tr", "tb", "tp"):
                        Tm = tri_of(Am, uplo, diag)
                        if kind == "tb":
                            Tm = banded(Tm, k, k)
                            store, lda_ = tri_band_store(Tm, uplo, k, k + 1, dt), k + 1
                        elif kind == "tp":
                            store, lda_ = packed_store(Tm, uplo, dt), None
                        else:
                            store, lda_ = A, lda
                        op = Tm if trans == N else Tm.T
                        x, ix, xv = vec(n, inc, dt)
                        pa, _ = b.dev(store)
                        for nm in ("mv", "sv"):
                            px, x0 = b.dev(x)
                            args = (b.h, uplo, trans, diag, n) + ((k,) if kind == "tb" else ()) + (c_void_p(pa),) + \
                                (() if kind == "tp" else (lda_,)) + (c_void_p(px), inc)
                            b.call("cublas%s%s%s_v2" % (P(dt), kind, nm), *args)
                            want = x0.astype(np.float64).copy()
                            want[ix] = op @ xv if nm == "mv" else np.linalg.solve(op, xv)
                            e = max(e, rel(b.get(px, x0), want))
                    return e, tol(dt, n)

    for trans, m, n, kl, ku in ((N, 50, 40, 3, 6), (T, 37, 64, 0, 2), (N, 120, 100, 2, 3)):  # (the last two: the band kernel)
        @case
        def gbmv(b, dt=dt, trans=trans, m=m, n=n, kl=kl, ku=ku):
            M = banded(rng.standard_normal((m, n)), kl, ku).astype(dt).astype(np.float64)
            lda = kl + ku + 2
            pa, _ = b.dev(band_store(M, kl, ku, lda, dt))
            xs, ys = (n, m) if trans == N else (m, n)
            x, ix, xv = vec(xs, 1, dt)
            y, iy, yv = vec(ys, 2, dt)
            px, _ = b.dev(x)
            py, y0 = b.dev(y)
            b.call("cublas%sgbmv_v2" % P(dt), b.h, trans, m, n, kl, ku, ptr(2.0, ctype(dt))[0], c_void_p(pa), lda, c_void_p(px), 1,
                   ptr(-1.0, ctype(dt))[0], c_void_p(py), 2)
            want = y0.astype(np.float64).copy()
            want[iy] = 2.0 * (M if trans == N else M.T) @ xv - yv
            return rel(b.get(py, y0), want), tol(dt, n)

    for trans in (N, T):
        @case
        def gemv_strided_batched(b, dt=dt, trans=trans):
            m, n, lda, batch = 40, 75, 41, 40  # (40 batches: gemv_n's reduced column groups, >= 64 blocks)
            sa = lda * n + 7
            A = rng.standard_normal(sa * batch).astype(dt)
            xs, ys = (n, m) if trans == N else (m, n)
            sx, sy = 2 * xs + 1, ys + 3
            x = rng.standard_normal(sx * batch).astype(dt)
            y = rng.standard_normal(sy * batch).astype(dt)
            pa, _ = b.dev(A)
            px, _ = b.dev(x)
            py, y0 = b.dev(y)
            b.call("cublas%sgemvStridedBatched" % P(dt), b.h, trans, m, n, ptr(1.0, ctype(dt))[0], c_void_p(pa), lda, c_int64(sa),
                   c_void_p(px), 2, c_int64(sx), ptr(0.25, ctype(dt))[0], c_void_p(py), 1, c_int64(sy), batch)
            want = y0.astype(np.float64).copy()
            for q in range(batch):
                Am = A[q * sa:q * sa + lda * n].astype(np.float64).reshape(n, lda)[:, :m].T
                op = Am if trans == N else Am.T
                xv = x[q * sx:q * sx + 2 * xs:2].astype(np.float64)
                want[q * sy:q * sy + ys] = op @ xv + 0.25 * want[q * sy:q * sy + ys]
            # gemvBatched on the same data through pointer arrays (device memory)
            # (evenly spaced: one strided-batched launch; reversed: a negative stride; shuffled: one launch per batch)
            e = rel(b.get(py, y0), want)
            sz = np.dtype(dt).itemsize
            for order in (range(batch), range(batch)[::-1], (1, 0) + tuple(range(2, batch))):
                pyb, y1 = b.dev(y)
                arr = lambda base, stride: b.dev(np.array([base + q * stride * sz for q in order], np.uint64))[0]
                b.call("cublas%sgemvBatched" % P(dt), b.h, trans, m, n, ptr(1.0, ctype(dt))[0], c_void_p(arr(pa, sa)), lda,
                       c_void_p(arr(px, sx)), 2, ptr(0.25, ctype(dt))[0], c_void_p(arr(pyb, sy)), 1, batch)
                e = max(e, rel(b.get(pyb, y1), want))
            return e, tol(dt, n)

    for side in (LEFT, RIGHT):
        for uplo in (LOWER, UPPER):
            @case
            def symm(b, dt=dt, side=side, uplo=uplo):
                m, n = 40, 24
                k = m if side == LEFT else n
                A, Am = colmajor(k, k, k + 1, dt)
                B, Bm = colmajor(m, n, m + 2, dt)
                C, Cm = colmajor(m, n, m, dt)
                pa, _ = b.dev(A)
                pb, _ = b.dev(B)
                pc, c0 = b.dev(C)
                b.call("cublas%ssymm_v2" % P(dt), b.h, side, uplo, m, n, ptr(0.5, ctype(dt))[0], c_void_p(pa), k + 1, c_void_p(pb),
                       m + 2, ptr(2.0, ctype(dt))[0], c_void_p(pc), m)
                S_ = sym_of(Am, uplo)
                want = 0.5 * (S_ @ Bm if side == LEFT else Bm @ S_) + 2.0 * Cm
                return rel(b.get(pc, c0).astype(np.float64)[:n, :m].T, want), tol(dt, k)

            for trans, diag, m, n in ((N, 0, 33, 20), (N, 1, 33, 20), (T, 0, 33, 20), (T, 1, 33, 20), (N, 0, 200, 150), (T, 1, 200, 150), (N, 0, 150, 5), (T, 1, 6, 140), (N, 1, 200, 40)):
                    @case
                    def trmm_trsm(b, dt=dt, side=side, uplo=uplo, trans=trans, diag=diag, m=m, n=n):
                        k = m if side == LEFT else n
                        A, Am = colmajor(k, k, k + 3, dt)
                        A *= dt(2.0 / k)
                        for i in range(k):
                            A[i, i] += 1
                        Am = A.astype(np.float64)[:k, :k].T
                        Tm = tri_of(Am, uplo, diag)
                        op = Tm if trans == N else Tm.T
                        B, Bm = colmajor(m, n, m + 1, dt)
                        pa, _ = b.dev(A)
                        pb, b0 = b.dev(B)
                        C, _ = colmajor(m, n, m + 4, dt)
                        pc, c0 = b.dev(C)
                        b.call("cublas%strmm_v2" % P(dt), b.h, side, uplo, trans, diag, m, n, ptr(1.5, ctype(dt))[0], c_void_p(pa),
                               k + 3, c_void_p(pb), m + 1, c_void_p(pc), m + 4)
                        want = 1.5 * (op @ Bm if side == LEFT else Bm @ op)
                        e = rel(b.get(pc, c0).astype(np.float64)[:n, :m].T, want)
                        # in place (C = B)
                        b.call("cublas%strmm_v2" % P(dt), b.h, side, uplo, trans, diag, m, n, ptr(1.5, ctype(dt))[0], c_void_p(pa),
                               k + 3, c_void_p(pb), m + 1, c_void_p(pb), m + 1)
                        e = max(e, rel(b.get(pb, b0).astype(np.float64)[:n, :m].T, want))
                        # trsm undoes it: op(A) X = (1 / 1.5) B'
                        b.call("cublas%strsm_v2" % P(dt), b.h, side, uplo, trans, diag, m, n, ptr(1 / 1.5, ctype(dt))[0], c_void_p(pa),
                               k + 3, c_void_p(pb), m + 1)
                        e = max(e, rel(b.get(pb, b0).astype(np.float64)[:n, :m].T, Bm))
                        return e, tol(dt, k) * 4

    for side, uplo, trans, diag in ((LEFT, LOWER, N, 0), (LEFT, UPPER, T, 1), (RIGHT, UPPER, N, 0), (RIGHT, LOWER, T, 1)):
        @case
        def trsm_batched(b, dt=dt, side=side, uplo=uplo, trans=trans, diag=diag):
            """trsmBatched with the systems in one buffer: in order and reversed (one launch over the batch),
            shuffled (trsm per batch)"""
            m, n, batch = 20, 12, 5
            k = m if side == LEFT else n
            lda, ldb = k + 2, m + 3
            A = rng.standard_normal((batch, k, lda)).astype(dt) * dt(2.0 / k)
            for q in range(batch):
                for i in range(k):
                    A[q, i, i] += 1
            Bst = rng.standard_normal((batch, n, ldb)).astype(dt)
            pa, _ = b.dev(A)
            sz = np.dtype(dt).itemsize
            e = 0.0
            for order in (range(batch), range(batch)[::-1], (3, 0, 4, 1, 2)):
                pb, b0 = b.dev(Bst)
                arr = lambda base, stride: b.dev(np.array([base + q * stride * sz for q in order], np.uint64))[0]
                b.call("cublas%strsmBatched" % P(dt), b.h, side, uplo, trans, diag, m, n, ptr(0.5, ctype(dt))[0],
                       c_void_p(arr(pa, k * lda)), lda, c_void_p(arr(pb, n * ldb)), ldb, batch)
                got = b.get(pb, b0).astype(np.float64)
                for q in range(batch):
                    Tm = tri_of(A[q].astype(np.float64)[:, :k].T, uplo, diag)
                    op = Tm if trans == N else Tm.T
                    X = got[q, :, :m].T
                    Bm = b0[q].astype(np.float64)[:, :m].T
                    res = (op @ X if side == LEFT else X @ op) - 0.5 * Bm
                    e = max(e, np.abs(res).max() / np.abs(Bm).max())
                    e = max(e, rel(got[q, :, m:], b0[q].astype(np.float64)[:, m:]))
            return e, tol(dt, k) * 4

    for uplo in (LOWER, UPPER):
        for trans in (N, T):
            @case
            def syrk_syr2k_syrkx(b, dt=dt, uplo=uplo, trans=trans):
                n, k = 48, 29
                r, c = (n, k) if trans == N else (k, n)
                A, Am = colmajor(r, c, r + 1, dt)
                B, Bm = colmajor(r, c, r + 2, dt)
                opA, opB = (Am, Bm) if trans == N else (Am.T, Bm.T)
                pa, _ = b.dev(A)
                pb, _ = b.dev(B)
                mask = np.triu(np.ones((n, n))) if uplo == UPPER else np.tril(np.ones((n, n)))
                e = 0.0
                for nm, upd, beta in (("syrk_v2", opA @ opA.T, 0.5), ("syr2k_v2", opA @ opB.T + opB @ opA.T, -1.0),
                                      ("syrkx", opA @ opB.T, 0.0)):
                    C, Cm = colmajor(n, n, n + 3, dt)
                    pc, c0 = b.dev(C)
                    args = (b.h, uplo, trans, n, k, ptr(0.75, ctype(dt))[0], c_void_p(pa), r + 1) + \
                        (() if nm == "syrk_v2" else (c_void_p(pb), r + 2)) + (ptr(beta, ctype(dt))[0], c_void_p(pc), n + 3)
                    b.call("cublas%s%s" % (P(dt), nm), *args)
                    want = c0.astype(np.float64).copy()
                    want[:n, :n] = np.where(mask, 0.75 * upd + beta * Cm, Cm).T
                    e = max(e, rel(b.get(pc, c0), want))
                return e, tol(dt, k)

    for ta, tb in ((N, N), (T, N), (N, T), (T, T)):
        @case
        def geam(b, dt=dt, ta=ta, tb=tb):
            m, n = 37, 53
            A, Am = colmajor(*((m, n) if ta == N else (n, m)), (m if ta == N else n) + 1, dt)
            B, Bm = colmajor(*((m, n) if tb == N else (n, m)), (m if tb == N else n) + 2, dt)
            pa, _ = b.dev(A)
            pb, _ = b.dev(B)
            C, _ = colmajor(m, n, m + 1, dt)
            pc, c0 = b.dev(C)
            b.call("cublas%sgeam" % P(dt), b.h, ta, tb, m, n, ptr(0.5, ctype(dt))[0], c_void_p(pa), A.shape[1], ptr(-2.0, ctype(dt))[0],
                   c_void_p(pb), B.shape[1], c_void_p(pc), m + 1)
            want = 0.5 * (Am if ta == N else Am.T) - 2.0 * (Bm if tb == N else Bm.T)
            e = rel(b.get(pc, c0).astype(np.float64)[:n, :m].T, want)
            # beta 0: B is not read (a null pointer)
            b.call("cublas%sgeam" % P(dt), b.h, ta, tb, m, n, ptr(0.5, ctype(dt))[0], c_void_p(pa), A.shape[1], ptr(0.0, ctype(dt))[0],
                   c_void_p(0), B.shape[1], c_void_p(pc), m + 1)
            e = max(e, rel(b.get(pc, c0).astype(np.float64)[:n, :m].T, 0.5 * (Am if ta == N else Am.T)))
            return e, tol(dt)

    for side in (LEFT, RIGHT):
        @case
        def dgmm(b, dt=dt, side=side):
            m, n = 30, 44
            A, Am = colmajor(m, n, m + 2, dt)
            x, ix, xv = vec(m if side == LEFT else n, -2, dt)
            pa, _ = b.dev(A)
            px, _ = b.dev(x)
            C, _ = colmajor(m, n, m, dt)
            pc, c0 = b.dev(C)
            b.call("cublas%sdgmm" % P(dt), b.h, side, m, n, c_void_p(pa), m + 2, c_void_p(px), -2, c_void_p(pc), m)
            want = (np.diag(xv) @ Am) if side == LEFT else (Am @ np.diag(xv))
            return rel(b.get(pc, c0).astype(np.float64)[:n, :m].T, want), tol(dt)


@case
def argument_checks(b):
    """CUBLAS_STATUS_INVALID_VALUE (7) for bad enums and dimensions"""
    f = b.l
    one = ctypes.c_float(1.0)
    bad = [
        f.cublasSgemv_v2(b.h, 5, 4, 4, ctypes.byref(one), None, 4, None, 1, ctypes.byref(one), None, 1),
        f.cublasSgemv_v2(b.h, N, 4, 4, ctypes.byref(one), None, 3, None, 1, ctypes.byref(one), None, 1),
        f.cublasStrsv_v2(b.h, 2, N, 0, 4, None, 4, None, 1),
        f.cublasStrsm_v2(b.h, LEFT, LOWER, N, 3, 4, 4, ctypes.byref(one), None, 4, None, 4),
        f.cublasSsyrk_v2(b.h, UPPER, N, 4, 4, ctypes.byref(one), None, 3, ctypes.byref(one), None, 4),
        f.cublasSger_v2(b.h, 4, 4, ctypes.byref(one), None, 0, None, 1, None, 4),
        f.cublasSgeam(b.h, N, N, 4, 4, ctypes.byref(one), None, 2, ctypes.byref(one), None, 4, None, 4),
        f.cublasSdgmm(b.h, 2, 4, 4, None, 4, None, 1, None, 4),
        f.cublasSgbmv_v2(b.h, N, 4, 4, 1, 1, ctypes.byref(one), None, 2, None, 1, ctypes.byref(one), None, 1),
    ]
    return sum(r != 7 for r in bad), 0


# ------------------------------------------------------------------------------------------- complex
CPX = {np.complex64: ("C", ctypes.c_float, np.float32), np.complex128: ("Z", ctypes.c_double, np.float64)}


def cstrided(n, inc, dt):
    st = (rng.standard_normal(max(1, 1 + (n - 1) * abs(inc))) + 1j * rng.standard_normal(max(1, 1 + (n - 1) * abs(inc)))).astype(dt)
    idx = np.arange(n) * abs(inc)
    if inc < 0:
        idx = idx[::-1]
    return st, idx


def cptr(v, rt):
    x = (rt * 2)(v.real, v.imag)
    return ctypes.byref(x), x


def crel(got, want):
    return float(np.max(np.abs(np.asarray(got) - want)) / max(np.max(np.abs(want)), 1e-30))


def ctol(dt, k=1):
    return (4e-5 if dt == np.complex64 else 2e-12) * max(1, np.sqrt(k))


for dt in (np.complex64, np.complex128):
    @case
    def complex_level1(b, dt=dt):
        Pc, rt, real = CPX[dt]
        n = 513
        x, ix = cstrided(n, 2, dt)
        y, iy = cstrided(n, -3, dt)
        px, x0 = b.dev(x)
        py, y0 = b.dev(y)
        al = 0.5 - 1.25j
        b.call("cublas%saxpy_v2" % Pc, b.h, n, cptr(al, rt)[0], c_void_p(px), 2, c_void_p(py), -3)
        want = y0.astype(np.complex128).copy()
        want[iy] += al * x0.astype(np.complex128)[ix]
        e = crel(b.get(py, y0), want)
        yv = b.get(py, y0).astype(np.complex128)
        xv = x0.astype(np.complex128)
        r = (rt * 2)()
        for nm, wantd in (("dotu", np.sum(xv[ix] * yv[iy])), ("dotc", np.sum(np.conj(xv[ix]) * yv[iy]))):
            b.call("cublas%s%s_v2" % (Pc, nm), b.h, n, c_void_p(px), 2, c_void_p(py), -3, r)
            e = max(e, abs(complex(r[0], r[1]) - wantd) / np.sum(np.abs(xv[ix] * yv[iy])))
        rr = rt()
        nn = "Sc" if Pc == "C" else "Dz"
        for inc in (1, 2):
            sel = xv[::inc][:n // inc]
            b.call("cublas%snrm2_v2" % nn, b.h, n // inc, c_void_p(px), inc, ctypes.byref(rr))
            e = max(e, abs(rr.value - np.linalg.norm(sel)) / np.linalg.norm(sel))
            b.call("cublas%sasum_v2" % nn, b.h, n // inc, c_void_p(px), inc, ctypes.byref(rr))
            w = np.sum(np.abs(sel.real) + np.abs(sel.imag))
            e = max(e, abs(rr.value - w) / w)
        # scal, sscal, rot, swap, copy
        b.call("cublas%sscal_v2" % Pc, b.h, n, cptr(2 - 1j, rt)[0], c_void_p(px), 2)
        xv2 = xv.copy()
        xv2[ix] *= 2 - 1j
        b.call("cublas%s%sscal_v2" % (Pc, "s" if Pc == "C" else "d"), b.h, n, ctypes.byref(rt(-0.5)), c_void_p(px), 2)
        xv2[ix] *= -0.5
        e = max(e, crel(b.get(px, x0), xv2))
        c_, s_ = 0.8, 0.6
        b.call("cublas%srot_v2" % ("Cs" if Pc == "C" else "Zd"), b.h, n, c_void_p(px), 2, c_void_p(py), -3,
               ctypes.byref(rt(c_)), ctypes.byref(rt(s_)))
        wx, wy = xv2.copy(), yv.copy()
        wx[ix], wy[iy] = c_ * xv2[ix] + s_ * yv[iy], c_ * yv[iy] - s_ * xv2[ix]
        e = max(e, crel(b.get(px, x0), wx), crel(b.get(py, y0), wy))
        b.call("cublas%sswap_v2" % Pc, b.h, n, c_void_p(px), 2, c_void_p(py), -3)
        wx2, wy2 = wx.copy(), wy.copy()
        wx2[ix], wy2[iy] = wy[iy], wx[ix]
        b.call("cublas%scopy_v2" % Pc, b.h, n, c_void_p(py), -3, c_void_p(px), 2)
        wx2[ix] = wy2[iy]
        e = max(e, crel(b.get(px, x0), wx2), crel(b.get(py, y0), wy2))
        return e, ctol(dt, n)

    for trans, m, n, lda, incx, incy in ((N, 45, 70, 47, 1, -2), (T, 45, 70, 47, 1, -2), (2, 45, 70, 47, 1, -2),
                                          (N, 40, 1500, 41, 2, 1), (2, 1300, 30, 1301, 1, 1), (T, 1100, 50, 1100, 3, 1),
                                          (N, 300, 700, 301, 1, -1), (2, 2000, 30, 2001, -1, 2)):
        @case
        def complex_gemv(b, dt=dt, trans=trans, m=m, n=n, lda=lda, incx=incx, incy=incy):
            Pc, rt, real = CPX[dt]
            A = (rng.standard_normal((n, lda)) + 1j * rng.standard_normal((n, lda))).astype(dt)
            Am = A.astype(np.complex128)[:, :m].T
            op = {N: Am, T: Am.T, 2: Am.conj().T}[trans]
            x, ix = cstrided(op.shape[1], incx, dt)
            y, iy = cstrided(op.shape[0], incy, dt)
            pa, _ = b.dev(A)
            px, _ = b.dev(x)
            py, y0 = b.dev(y)
            al, be = 1 + 0.5j, -0.25 + 1j
            b.call("cublas%sgemv_v2" % Pc, b.h, trans, m, n, cptr(al, rt)[0], c_void_p(pa), lda, c_void_p(px), incx,
                   cptr(be, rt)[0], c_void_p(py), incy)
            want = y0.astype(np.complex128).copy()
            want[iy] = al * op @ x.astype(np.complex128)[ix] + be * want[iy]
            return crel(b.get(py, y0), want), ctol(dt, n)

    for ta, tb, m, n, k, beta in ((N, N, 40, 33, 20, 0j), (2, T, 17, 64, 50, 1 - 1j), (T, 2, 64, 48, 32, 0.5j),
                                    (N, 2, 30, 20, 521, 0j), (2, N, 48, 40, 1024, 1 - 1j),
                                    (T, N, 50, 36, 40, 0.5 + 0j), (2, N, 64, 48, 100, -1 + 0j),
                                    (N, T, 40, 36, 24, 0j), (T, 2, 48, 40, 30, 1 + 0j)):
        @case
        def complex_gemm(b, dt=dt, ta=ta, tb=tb, m=m, n=n, k=k, beta=beta):
            Pc, rt, real = CPX[dt]
            ra, ca = (m, k) if ta == N else (k, m)
            rb, cb = (k, n) if tb == N else (n, k)
            A = (rng.standard_normal((ca, ra + 1)) + 1j * rng.standard_normal((ca, ra + 1))).astype(dt)
            B = (rng.standard_normal((cb, rb + 2)) + 1j * rng.standard_normal((cb, rb + 2))).astype(dt)
            C = (rng.standard_normal((n, m + 3)) + 1j * rng.standard_normal((n, m + 3))).astype(dt)
            pa, _ = b.dev(A)
            pb, _ = b.dev(B)
            pc, c0 = b.dev(C)
            al = 0.5 + 2j
            for nm in ("gemm_v2", "gemm3m"):
                pc, c0 = b.dev(C)
                b.call("cublas%s%s" % (Pc, nm), b.h, ta, tb, m, n, k, cptr(al, rt)[0], c_void_p(pa), ra + 1, c_void_p(pb), rb + 2,
                       cptr(beta, rt)[0], c_void_p(pc), m + 3)
            opf = lambda M, t: {N: M, T: M.T, 2: M.conj().T}[t]
            Am = A.astype(np.complex128)[:, :ra].T
            Bm = B.astype(np.complex128)[:, :rb].T
            want = c0.astype(np.complex128).copy()
            want[:, :m] = (al * opf(Am, ta) @ opf(Bm, tb) + beta * want[:, :m].T).T
            return crel(b.get(pc, c0), want), ctol(dt, k)

    @case
    def complex_gemm_batched_pointer_arrays(b, dt=dt):
        """cgemmBatched / zgemmBatched with the matrices in one buffer: in order and reversed (one strided-batched
        launch), shuffled (one launch per batch)"""
        Pc, rt, real = CPX[dt]
        m, n, k, batch, lda, ldc = 9, 7, 6, 4, 11, 10
        A = (rng.standard_normal((batch, k, lda)) + 1j * rng.standard_normal((batch, k, lda))).astype(dt)
        B = (rng.standard_normal((batch, n, k)) + 1j * rng.standard_normal((batch, n, k))).astype(dt)
        C = (rng.standard_normal((batch, n, ldc)) + 1j * rng.standard_normal((batch, n, ldc))).astype(dt)
        pa, _ = b.dev(A)
        pb, _ = b.dev(B)
        al, be = 0.5 - 1j, 1j
        sz = np.dtype(dt).itemsize
        e = 0.0
        for order in (range(batch), range(batch)[::-1], (2, 0, 3, 1)):
            pc, c0 = b.dev(C)
            arr = lambda base, stride: b.dev(np.array([base + q * stride * sz for q in order], np.uint64))[0]
            b.call("cublas%sgemmBatched" % Pc, b.h, N, N, m, n, k, cptr(al, rt)[0], c_void_p(arr(pa, k * lda)), lda,
                   c_void_p(arr(pb, n * k)), k, cptr(be, rt)[0], c_void_p(arr(pc, n * ldc)), ldc, batch)
            want = c0.astype(np.complex128).copy()
            for q in range(batch):
                want[q, :, :m] = (al * A[q].astype(np.complex128)[:, :m].T @ B[q].T + be * want[q, :, :m].T).T
            e = max(e, crel(b.get(pc, c0), want))
        return e, ctol(dt, k)

    @case
    def complex_gemm_strided_batched(b, dt=dt):
        Pc, rt, real = CPX[dt]
        m, n, k, batch = 40, 36, 20, 3  # (the real-GEMM path: m, n >= 32, k >= 16)
        A = (rng.standard_normal((batch, k, m)) + 1j * rng.standard_normal((batch, k, m))).astype(dt)
        B = (rng.standard_normal((batch, n, k)) + 1j * rng.standard_normal((batch, n, k))).astype(dt)
        C = (rng.standard_normal((batch, n, m)) + 1j * rng.standard_normal((batch, n, m))).astype(dt)
        pa, _ = b.dev(A)
        pb, _ = b.dev(B)
        pc, c0 = b.dev(C)
        b.call("cublas%sgemmStridedBatched" % Pc, b.h, N, N, m, n, k, cptr(1j, rt)[0], c_void_p(pa), m, c_int64(m * k),
               c_void_p(pb), k, c_int64(k * n), cptr(1 + 0j, rt)[0], c_void_p(pc), m, c_int64(m * n), batch)
        want = np.stack([(1j * A[i].T.astype(np.complex128) @ B[i].T + C[i].T).T for i in range(batch)])
        return crel(b.get(pc, c0), want), ctol(dt, k)


@case
def misc_api_and_64(b):
    """GetProperty, atomics mode, the Async copies, the _64 entry points"""
    f = b.l
    e = 0.0
    v = c_int()
    for kind, want in ((0, 12), (1, 4), (2, 0)):
        b.ok(f.cublasGetProperty(kind, ctypes.byref(v)), "cublasGetProperty")
        e += v.value != want
    b.ok(f.cublasSetAtomicsMode(b.h, 1), "cublasSetAtomicsMode")
    b.ok(f.cublasGetAtomicsMode(b.h, ctypes.byref(v)), "cublasGetAtomicsMode")
    e += v.value != 1
    e += f.cublasSetAtomicsMode(b.h, 5) != 7
    b.ok(f.cublasSetAtomicsMode(b.h, 0), "cublasSetAtomicsMode")
    n = 100
    x = rng.standard_normal(2 * n).astype(np.float32)
    p = c_void_p(b.cu.alloc(bytes(4 * n)))
    b.ok(f.cublasSetVectorAsync(n, 4, x.ctypes.data_as(c_void_p), 2, p, 1, None), "cublasSetVectorAsync")
    out = np.zeros(n, np.float32)
    b.ok(f.cublasGetVectorAsync_64(c_int64(n), 4, p, c_int64(1), out.ctypes.data_as(c_void_p), c_int64(1), None), "GetVectorAsync_64")
    e += rel(out, x[::2])
    m2 = np.zeros((5, 3), np.float32)
    b.ok(f.cublasGetMatrixAsync(3, 5, 4, p, 10, m2.ctypes.data_as(c_void_p), 3, None), "cublasGetMatrixAsync")
    e += rel(m2.ravel(), np.concatenate([x[::2][10 * j:10 * j + 3] for j in range(5)]))
    # _64 compute routines
    y = rng.standard_normal(n).astype(np.float32)
    py, y0 = b.dev(y)
    al = ctypes.c_float(2.0)
    b.ok(f.cublasSaxpy_v2_64(b.h, c_int64(n), ctypes.byref(al), p, c_int64(1), py, c_int64(1)), "cublasSaxpy_v2_64")
    e += rel(b.get(py, y0), y.astype(np.float64) + 2.0 * x[::2])
    i64 = c_int64()
    b.ok(f.cublasIsamax_v2_64(b.h, c_int64(n), p, c_int64(1), ctypes.byref(i64)), "cublasIsamax_v2_64")
    e += i64.value != int(np.argmax(np.abs(x[::2]))) + 1
    A = rng.standard_normal((8, 8)).astype(np.float32)
    pa, _ = b.dev(A)
    pc, c0 = b.dev(np.zeros((8, 8), np.float32))
    zero = ctypes.c_float(0.0)
    b.ok(f.cublasSgemm_v2_64(b.h, N, N, c_int64(8), c_int64(8), c_int64(8), ctypes.byref(al), c_void_p(pa), c_int64(8),
                             c_void_p(pa), c_int64(8), ctypes.byref(zero), c_void_p(pc), c_int64(8)), "cublasSgemm_v2_64")
    e += rel(b.get(pc, c0), (2.0 * A.T.astype(np.float64) @ A.T).T)
    e += f.cublasSscal_v2_64(b.h, c_int64(1 << 40), ctypes.byref(al), p, c_int64(1)) != 15
    return e, 1e-5


def f16(x):
    return x.astype(np.float16)


def bf16_bits(x):
    u = x.astype(np.float32).view(np.uint32)
    return ((u + 0x7FFF + ((u >> 16) & 1)) >> 16).astype(np.uint16)


def bf16_val(bits):
    return (bits.astype(np.uint32) << 16).view(np.float32).astype(np.float64)


for at, ct, m, n, k in (("f16", "f16", 72, 40, 96), ("f16", "f32", 72, 40, 96), ("bf16", "bf16", 72, 40, 96),
                        ("bf16", "f32", 72, 40, 96), ("f16", "f32", 64, 48, 32), ("bf16", "f32", 32, 16, 64),
                        # (split K: f32 partial products, ksum_<C's type>)
                        ("f16", "f16", 40, 48, 1024), ("bf16", "bf16", 64, 32, 512), ("f16", "f32", 48, 16, 768),
                        # (one side under 16 from m n k 2^16: that operand padded to 16 for the matrix kernel; split K
                        # inside it for the long k)
                        ("f16", "f16", 256, 8, 64), ("bf16", "f32", 8, 300, 64), ("f16", "f32", 1, 1000, 96),
                        ("bf16", "bf16", 500, 3, 64), ("f16", "f16", 12, 64, 1024), ("f16", "f32", 300, 1, 300)):
    @case
    def gemm_ex(b, at=at, ct=ct, m=m, n=n, k=k):
        codes = {"f16": 2, "bf16": 14, "f32": 0}
        Af = rng.standard_normal((k, m)).astype(np.float32)
        Bf = rng.standard_normal((n, k)).astype(np.float32)
        Cf = rng.standard_normal((n, m)).astype(np.float32)
        conv = (lambda x: f16(x)) if at == "f16" else bf16_bits
        val = (lambda x: x.astype(np.float64)) if at == "f16" else bf16_val
        A, B = conv(Af), conv(Bf)
        C = Cf if ct == "f32" else conv(Cf)
        cval = (lambda x: x.astype(np.float64)) if ct == "f32" else val
        pa, _ = b.dev(A)
        pb, _ = b.dev(B)
        pc, c0 = b.dev(C)
        al, _k1 = ptr(1.0, ctypes.c_float)
        be, _k2 = ptr(0.5, ctypes.c_float)
        b.call("cublasGemmEx", b.h, N, N, m, n, k, al, c_void_p(pa), codes[at], m, c_void_p(pb), codes[at], k, be,
               c_void_p(pc), codes[ct], m, 68, 0)
        want = (val(A).T @ val(B).T + 0.5 * cval(c0).T).T
        got = cval(b.get(pc, c0))
        return rel(got, want), (2e-5 * np.sqrt(k) if ct == "f32" else (2e-3 if at == "f16" else 1.6e-2))


def i8_op(X, trans):
    """op() of a column-major matrix stored as X[col, row] (rows padded to the leading dimension)"""
    return X.T if trans == N else X


for ta, tb, m, n, k, alpha, beta, mode in ((N, N, 40, 24, 64, 1, 0, 0), (T, N, 33, 17, 100, 2, -1, 0),
                                          (N, T, 64, 64, 256, 1, 1, 1), (T, T, 7, 9, 5, -3, 2, 0),
                                          (N, N, 128, 96, 300, 1, 0, 1), (T, N, 48, 32, 2049, 1, 1, 0),
                                          (N, T, 40, 33, 1024, 1, 0, 2), (N, N, 32, 16, 1024, 1000, 3, 2),
                                          (T, T, 17, 64, 1500, -1, 0, 2)):
    @case
    def gemm_ex_i8(b, ta=ta, tb=tb, m=m, n=n, k=k, alpha=alpha, beta=beta, mode=mode):
        """cublasGemmEx with int8 A / B and an int32 C (CUDA_R_8I = 3, CUDA_R_32I = 10, CUBLAS_COMPUTE_32I = 72):
        exact against numpy's integer product; transposes, padded leading dimensions, i32 alpha / beta from host or
        device memory (mode 1), several k-chunks of the f16 matrix-kernel route, and (mode 2) every entry -128:
        chunk sums of exactly 2^24, and with alpha 1000 int32 wraparound"""
        ra, ca = (m, k) if ta == N else (k, m)
        rb, cb = (k, n) if tb == N else (n, k)
        lda, ldb, ldc = ra + 3, rb + 1, m + 2
        A = rng.integers(-128, 128, (ca, lda), dtype=np.int8)
        B = rng.integers(-128, 128, (cb, ldb), dtype=np.int8)
        if mode == 2:
            A[:], B[:] = -128, -128
        C = rng.integers(-1000, 1000, (n, ldc), dtype=np.int32)
        pa, pb = b.dev(A)[0], b.dev(B)[0]
        pc, c0 = b.dev(C)
        if mode == 1:
            al, be = b.dev(np.array([alpha], np.int32))[0], b.dev(np.array([beta], np.int32))[0]
            b.set_pointer_mode(1)
            al, be = c_void_p(al), c_void_p(be)
        else:
            al, _k1 = ptr(alpha, ctypes.c_int32)
            be, _k2 = ptr(beta, ctypes.c_int32)
        try:
            b.call("cublasGemmEx", b.h, ta, tb, m, n, k, al, c_void_p(pa), 3, lda, c_void_p(pb), 3, ldb, be,
                   c_void_p(pc), 10, ldc, 72, 0)
        finally:
            b.set_pointer_mode(0)
        opa = i8_op(A[:, :ra].astype(np.int64), ta)  # m x k
        opb = i8_op(B[:, :rb].astype(np.int64), tb)  # k x n
        want = C.astype(np.int64).copy()
        want[:, :m] = (alpha * (opa @ opb) + beta * want[:, :m].T).T
        got = b.get(pc, c0)
        return float(np.count_nonzero(got != (want & 0xFFFFFFFF).astype(np.uint32).view(np.int32))), 0.5


for fn, ta, tb, m, n, k, batch in (("GemmEx", N, N, 40, 24, 64, 1), ("GemmEx", T, N, 70, 33, 200, 1),
                                   ("SgemmEx", N, T, 64, 64, 96, 1), ("GemmEx", T, T, 9, 7, 13, 1),
                                   ("GemmStridedBatchedEx", N, N, 48, 32, 40, 3), ("GemmEx", N, N, 32, 32, 1500, 1)):
    @case
    def gemm_ex_i8_f32(b, fn=fn, ta=ta, tb=tb, m=m, n=n, k=k, batch=batch):
        """int8 A / B into an f32 C with f32 scalars and accumulation (CUBLAS_COMPUTE_32F; SgemmEx); transposes,
        padded leading dimensions, strided batches"""
        ra, ca = (m, k) if ta == N else (k, m)
        rb, cb = (k, n) if tb == N else (n, k)
        lda, ldb, ldc = ra + 1, rb + 2, m + 3
        A = rng.integers(-128, 128, (batch, ca, lda), dtype=np.int8)
        B = rng.integers(-128, 128, (batch, cb, ldb), dtype=np.int8)
        C = rng.standard_normal((batch, n, ldc)).astype(np.float32)
        pa, pb = b.dev(A)[0], b.dev(B)[0]
        pc, c0 = b.dev(C)
        al, _k1 = ptr(1.5, ctypes.c_float)
        be, _k2 = ptr(-0.25, ctypes.c_float)
        if fn == "GemmEx":
            b.call("cublasGemmEx", b.h, ta, tb, m, n, k, al, c_void_p(pa), 3, lda, c_void_p(pb), 3, ldb, be, c_void_p(pc),
                   0, ldc, 68, 0)
        elif fn == "SgemmEx":
            b.call("cublasSgemmEx", b.h, ta, tb, m, n, k, al, c_void_p(pa), 3, lda, c_void_p(pb), 3, ldb, be,
                   c_void_p(pc), 0, ldc)
        else:
            b.call("cublasGemmStridedBatchedEx", b.h, ta, tb, m, n, k, al, c_void_p(pa), 3, lda, c_int64(ca * lda),
                   c_void_p(pb), 3, ldb, c_int64(cb * ldb), be, c_void_p(pc), 0, ldc, c_int64(n * ldc), batch, 68, 0)
        want = C.astype(np.float64).copy()
        for q in range(batch):
            opa = i8_op(A[q, :, :ra].astype(np.float64), ta)
            opb = i8_op(B[q, :, :rb].astype(np.float64), tb)
            want[q, :, :m] = (1.5 * (opa @ opb) - 0.25 * want[q, :, :m].T).T
        return rel(b.get(pc, c0), want), 1e-6


@case
def tpttr_trttp(b):
    """{S,D,C,Z}tpttr / trttp: the packed triangle to and from a full matrix (padded lda); the other triangle and
    the padding are left as they are"""
    bad = 0
    for p, dt in (("S", np.float32), ("D", np.float64), ("C", np.complex64), ("Z", np.complex128)):
        for uplo in (LOWER, UPPER):
            for n in (1, 5, 37):
                lda = n + 3
                full = (rng.standard_normal((n, lda)) + (1j * rng.standard_normal((n, lda)) if dt in (np.complex64, np.complex128) else 0)).astype(dt)
                M = full[:, :n].T  # M[i, j] = full[j, i]: column-major A(i, j)
                tri = [(i, j) for j in range(n) for i in (range(j, n) if uplo == LOWER else range(0, j + 1))]
                packed = np.array([M[i, j] for i, j in tri], dt)
                # trttp: A -> AP
                pa, _ = b.dev(full)
                pp, p0 = b.dev(np.zeros_like(packed))
                b.call("cublas%strttp" % p, b.h, uplo, n, c_void_p(pa), lda, c_void_p(pp))
                bad += np.count_nonzero(b.get(pp, p0) != packed)
                # tpttr: AP -> A over a matrix of other values
                other = (full * 2 + 1).astype(dt)
                pa2, a0 = b.dev(other)
                pp2, _ = b.dev(packed)
                b.call("cublas%stpttr" % p, b.h, uplo, n, c_void_p(pp2), c_void_p(pa2), lda)
                want = other.copy()
                for i, j in tri:
                    want[j, i] = M[i, j]
                bad += np.count_nonzero(b.get(pa2, a0) != want)
    # invalid arguments
    f = b.l.cublasStpttr
    bad += f(b.h, 2, 4, c_void_p(pp), c_void_p(pa), 4) != 7
    bad += f(b.h, LOWER, 4, c_void_p(pp), c_void_p(pa), 3) != 7
    return float(bad), 0.5


@case
def gemm_ex_i8_batched(b):
    """int8 GemmStridedBatchedEx and GemmBatchedEx (pointer arrays): exact int32 results, beta 1"""
    batch, m, n, k = 3, 24, 20, 48
    lda, ldb, ldc = k + 4, k, m
    A = rng.integers(-128, 128, (batch, m, lda), dtype=np.int8)  # op(A) = A^T: stored k x m
    B = rng.integers(-128, 128, (batch, n, ldb), dtype=np.int8)
    C = rng.integers(-50, 50, (batch, n, ldc), dtype=np.int32)
    pa, pb = b.dev(A)[0], b.dev(B)[0]
    want = C.astype(np.int64).copy()
    for q in range(batch):
        want[q] = (A[q, :, :k].astype(np.int64) @ B[q, :, :k].astype(np.int64).T + want[q].T).T
    al, _k1 = ptr(1, ctypes.c_int32)
    be, _k2 = ptr(1, ctypes.c_int32)
    bad = 0
    pc, c0 = b.dev(C)
    b.call("cublasGemmStridedBatchedEx", b.h, T, N, m, n, k, al, c_void_p(pa), 3, lda, c_int64(m * lda),
           c_void_p(pb), 3, ldb, c_int64(n * ldb), be, c_void_p(pc), 10, ldc, c_int64(n * ldc), batch, 72, 0)
    bad += np.count_nonzero(b.get(pc, c0) != want)
    pc, c0 = b.dev(C)
    arr = lambda base, stride: b.dev(np.array([base + q * stride for q in (2, 0, 1)], np.uint64))[0]
    xa, xb, xc = arr(pa, m * lda), arr(pb, n * ldb), arr(pc, n * ldc * 4)
    b.call("cublasGemmBatchedEx", b.h, T, N, m, n, k, al, c_void_p(xa), 3, lda, c_void_p(xb), 3, ldb, be,
           c_void_p(xc), 10, ldc, batch, 72, 0)
    bad += np.count_nonzero(b.get(pc, c0) != want)
    return float(bad), 0.5


for at, ct in (("f32", "f32"), ("f16", "f32"), ("f16", "f16"), ("bf16", "f32"), ("bf16", "bf16")):
    @case
    def sgemm_ex(b, at=at, ct=ct):
        """cublasSgemmEx: f32 scalars and computation, A / B / C of the given types (T, N, padded ld)"""
        codes = {"f16": 2, "bf16": 14, "f32": 0}
        m, n, k = 45, 30, 70
        Af = rng.standard_normal((m, k + 3)).astype(np.float32)  # A^T stored: k x m with ld k + 3
        Bf = rng.standard_normal((n, k)).astype(np.float32)
        Cf = rng.standard_normal((n, m)).astype(np.float32)
        conv = {"f32": lambda x: x, "f16": f16, "bf16": bf16_bits}
        val = {"f32": lambda x: x.astype(np.float64), "f16": lambda x: x.astype(np.float64), "bf16": bf16_val}
        A, B, C = conv[at](Af), conv[at](Bf), conv[ct](Cf)
        pa, _ = b.dev(A)
        pb, _ = b.dev(B)
        pc, c0 = b.dev(C)
        al, _k1 = ptr(1.5, ctypes.c_float)
        be, _k2 = ptr(-0.25, ctypes.c_float)
        b.call("cublasSgemmEx", b.h, T, N, m, n, k, al, c_void_p(pa), codes[at], k + 3, c_void_p(pb), codes[at], k,
               be, c_void_p(pc), codes[ct], m)
        want = 1.5 * (val[at](A)[:, :k] @ val[at](B).T).T - 0.25 * val[ct](c0)
        got = val[ct](b.get(pc, c0))
        return rel(got, want), (2e-5 * np.sqrt(k) if ct == "f32" else (2e-3 if ct == "f16" else 1.6e-2))


@case
def cgemm_ex(b):
    """cublasCgemmEx with complex f32 throughout (Cgemm), and another type refused (CUBLAS_STATUS_NOT_SUPPORTED)"""
    m, n, k = 20, 17, 33
    A = (rng.standard_normal((k, m)) + 1j * rng.standard_normal((k, m))).astype(np.complex64)
    B = (rng.standard_normal((n, k)) + 1j * rng.standard_normal((n, k))).astype(np.complex64)
    C = (rng.standard_normal((n, m)) + 1j * rng.standard_normal((n, m))).astype(np.complex64)
    pa, _ = b.dev(A)
    pb, _ = b.dev(B)
    pc, c0 = b.dev(C)
    al, _k1 = ptr_c(0.5 - 1j, np.complex64)
    be, _k2 = ptr_c(0.25 + 0.5j, np.complex64)
    b.call("cublasCgemmEx", b.h, N, N, m, n, k, al, c_void_p(pa), 4, m, c_void_p(pb), 4, k, be, c_void_p(pc), 4, m)
    want = ((0.5 - 1j) * (A.T.astype(np.complex128) @ B.T) + (0.25 + 0.5j) * c0.T).T
    e = crel(b.get(pc, c0), want)
    r = b.l.cublasCgemmEx(b.h, N, N, m, n, k, al, c_void_p(pa), 0, m, c_void_p(pb), 4, k, be, c_void_p(pc), 4, m)
    return max(e, 0.0 if r == 15 else 1.0), 4e-5 * np.sqrt(k)


def ptr_c(v, dt):
    x = np.array([v], dt)
    return ctypes.c_void_p(x.ctypes.data), x


for code, dt in ((0, np.float32), (1, np.float64), (4, np.complex64), (5, np.complex128)):
    @case
    def level1_ex(b, code=code, dt=dt):
        """Nrm2Ex, DotEx, DotcEx, AxpyEx, ScalEx (and Csscal / Zdscal through ScalEx with a real alpha) in one type"""
        n, incx, incy = 300, 2, 3
        cplx = np.issubdtype(dt, np.complexfloating)
        rdt = np.float32 if dt in (np.float32, np.complex64) else np.float64
        rcode = 0 if rdt == np.float32 else 1

        def rnd(size):
            v = rng.standard_normal(size)
            if cplx:
                v = v + 1j * rng.standard_normal(size)
            return v.astype(dt)

        x, y = rnd(n * incx), rnd(n * incy)
        xs, ys = x[::incx].astype(np.complex128 if cplx else np.float64), y[::incy].astype(np.complex128 if cplx else np.float64)
        px, _ = b.dev(x)
        py, y0 = b.dev(y)
        r = np.zeros(1, rdt)
        b.call("cublasNrm2Ex", b.h, n, c_void_p(px), code, incx, c_void_p(r.ctypes.data), rcode, code)
        e = abs(r[0] - np.linalg.norm(xs)) / np.linalg.norm(xs)
        d = np.zeros(1, dt)
        b.call("cublasDotEx", b.h, n, c_void_p(px), code, incx, c_void_p(py), code, incy, c_void_p(d.ctypes.data), code,
               code)
        e = max(e, abs(d[0] - np.sum(xs * ys)) / np.linalg.norm(xs) / np.linalg.norm(ys))
        b.call("cublasDotcEx", b.h, n, c_void_p(px), code, incx, c_void_p(py), code, incy, c_void_p(d.ctypes.data), code,
               code)
        e = max(e, abs(d[0] - np.sum(np.conj(xs) * ys)) / np.linalg.norm(xs) / np.linalg.norm(ys))
        av = (0.75 - 0.5j) if cplx else 0.75
        al, _k = ptr_c(av, dt)
        b.call("cublasAxpyEx", b.h, n, al, code, c_void_p(px), code, incx, c_void_p(py), code, incy, code)
        want = y0.astype(np.complex128 if cplx else np.float64)
        want[::incy] += av * xs
        e = max(e, crel(b.get(py, y0), want))
        b.call("cublasScalEx", b.h, n, al, code, c_void_p(px), code, incx, code)
        wx = x.astype(np.complex128 if cplx else np.float64)
        wx[::incx] *= av
        e = max(e, crel(b.get(px, x), wx))
        if cplx:
            ra, _k2 = ptr_c(-1.5, rdt)
            b.call("cublasScalEx", b.h, n, ra, rcode, c_void_p(px), code, incx, code)
            wx[::incx] *= -1.5
            e = max(e, crel(b.get(px, x), wx))
        # mixed types are refused
        bad = b.l.cublasDotEx(b.h, n, c_void_p(px), code, incx, c_void_p(py), 2, incy, c_void_p(d.ctypes.data), code,
                              code)
        e = max(e, 0.0 if bad == 15 else 1.0)
        return e, (2e-5 if rdt == np.float32 else 1e-12) * np.sqrt(n)


for code, dt in ((0, np.float32), (1, np.float64), (4, np.complex64), (5, np.complex128)):
    @case
    def level1_ex_more(b, code=code, dt=dt):
        """CopyEx, SwapEx, IamaxEx, IaminEx, AsumEx, RotEx (complex data: a complex s, Crot, and a real one, Csrot)"""
        n, incx, incy = 257, 3, 2
        cplx = np.issubdtype(dt, np.complexfloating)
        rdt = np.float32 if dt in (np.float32, np.complex64) else np.float64
        rcode = 0 if rdt == np.float32 else 1
        wide = np.complex128 if cplx else np.float64

        def rnd(size):
            v = rng.standard_normal(size)
            if cplx:
                v = v + 1j * rng.standard_normal(size)
            return v.astype(dt)

        x, y = rnd(n * incx), rnd(n * incy)
        e = 0.0
        px, _ = b.dev(x)
        py, _ = b.dev(y)
        b.call("cublasCopyEx", b.h, n, c_void_p(px), code, incx, c_void_p(py), code, incy)
        want = y.copy()
        want[::incy] = x[::incx]
        e = max(e, crel(b.get(py, y), want))
        py, _ = b.dev(y)
        b.call("cublasSwapEx", b.h, n, c_void_p(px), code, incx, c_void_p(py), code, incy)
        wx, wy = x.copy(), y.copy()
        wx[::incx], wy[::incy] = y[::incy], x[::incx]
        e = max(e, crel(b.get(px, x), wx), crel(b.get(py, y), wy))
        px, _ = b.dev(x)
        py, _ = b.dev(y)
        xs = x[::incx].astype(wide)
        mag = np.abs(xs.real) + np.abs(xs.imag) if cplx else np.abs(xs)
        r = np.zeros(1, np.int32)
        b.call("cublasIamaxEx", b.h, n, c_void_p(px), code, incx, c_void_p(r.ctypes.data))
        e = max(e, 0.0 if r[0] == np.argmax(mag) + 1 else 1.0)
        b.call("cublasIaminEx", b.h, n, c_void_p(px), code, incx, c_void_p(r.ctypes.data))
        e = max(e, 0.0 if r[0] == np.argmin(mag) + 1 else 1.0)
        a = np.zeros(1, rdt)
        b.call("cublasAsumEx", b.h, n, c_void_p(px), code, incx, c_void_p(a.ctypes.data), rcode, code)
        e = max(e, abs(a[0] - mag.sum()) / mag.sum())
        ys = y[::incy].astype(wide)
        cv, cvk = ptr_c(0.6, rdt)
        for sv in ([0.8 + 0.3j, -0.2j] if cplx else [0.8]) + [0.8]:
            scode = code if isinstance(sv, complex) else rcode
            sp, spk = ptr_c(sv, dt if isinstance(sv, complex) else rdt)
            px, _ = b.dev(x)
            py, _ = b.dev(y)
            b.call("cublasRotEx", b.h, n, c_void_p(px), code, incx, c_void_p(py), code, incy, cv, sp, scode, code)
            # x' = c x + s y, y' = -conj(s) x + c y
            wx, wy = x.astype(wide), y.astype(wide)
            wx[::incx] = 0.6 * xs + sv * ys
            wy[::incy] = -np.conj(sv) * xs + 0.6 * ys
            e = max(e, crel(b.get(px, x), wx), crel(b.get(py, y), wy))
        return e, (2e-5 if rdt == np.float32 else 1e-12) * np.sqrt(n)


@case
def hgemm_batched(b):
    """HgemmBatched with the matrices in one buffer, shuffled pointer arrays"""
    m, n, k, batch = 20, 12, 32, 4
    A = f16(rng.standard_normal((batch, k, m)))
    B = f16(rng.standard_normal((batch, n, k)))
    C = f16(rng.standard_normal((batch, n, m)))
    pa, _ = b.dev(A)
    pb, _ = b.dev(B)
    pc, c0 = b.dev(C)
    order = (2, 0, 3, 1)
    arr = lambda base, size: b.dev(np.array([base + q * size * 2 for q in order], np.uint64))[0]
    one = np.array([1.0], np.float16).view(np.uint16)
    half = np.array([0.5], np.float16).view(np.uint16)
    alp, _k1 = ptr(int(one[0]), ctypes.c_uint16)
    bep, _k2 = ptr(int(half[0]), ctypes.c_uint16)
    b.call("cublasHgemmBatched", b.h, N, N, m, n, k, alp, c_void_p(arr(pa, k * m)), m, c_void_p(arr(pb, n * k)), k,
           bep, c_void_p(arr(pc, n * m)), m, batch)
    got = b.get(pc, c0).astype(np.float64)
    e = 0.0
    for q in range(batch):
        want = (A[q].astype(np.float64).T @ B[q].astype(np.float64).T + 0.5 * c0[q].astype(np.float64).T).T
        e = max(e, rel(got[q], want))
    return e, 2e-3


for dt in (np.float32, np.float64):
    @case
    def gemm_grouped_batched(b, dt=dt):
        """Sgemm / DgemmGroupedBatched and GemmGroupedBatchedEx: two groups of different shapes, operations and
        scalars, their problems in one pointer array each; device pointer mode does not change the host scalars"""
        groups = [(N, N, 7, 5, 9, 1.5, 0.0, 2), (T, N, 4, 6, 3, -1.0, 0.5, 3)]
        tot = sum(g[-1] for g in groups)
        mats, want = [], []
        for ta, tb, m, n, k, al, be, cnt in groups:
            for _ in range(cnt):
                # column-major storage: numpy arrays of shape (columns, rows)
                A = rng.standard_normal((k, m) if ta == N else (m, k)).astype(dt)
                B = rng.standard_normal((n, k)).astype(dt)
                C = rng.standard_normal((n, m)).astype(dt)
                mats.append((A, B, C))
        e = 0.0
        for fn in ("cublas%sgemmGroupedBatched" % P(dt), "cublasGemmGroupedBatchedEx"):
            for mode in (0, 1):
                ptrs_a, ptrs_b, ptrs_c, c0s = [], [], [], []
                for A, B, C in mats:
                    ptrs_a.append(b.dev(A)[0])
                    ptrs_b.append(b.dev(B)[0])
                    pc, c0 = b.dev(C)
                    ptrs_c.append(pc)
                    c0s.append(c0)
                pa = b.dev(np.array(ptrs_a, np.uint64))[0]
                pb = b.dev(np.array(ptrs_b, np.uint64))[0]
                pcs = b.dev(np.array(ptrs_c, np.uint64))[0]
                I = lambda vals: np.array(vals, np.int32)
                ta_, tb_ = I([g[0] for g in groups]), I([g[1] for g in groups])
                ms, ns, ks = I([g[2] for g in groups]), I([g[3] for g in groups]), I([g[4] for g in groups])
                lda = I([g[2] if g[0] == N else g[4] for g in groups])
                ldb, ldc = I([g[4] for g in groups]), I([g[2] for g in groups])
                als, bes = np.array([g[5] for g in groups], dt), np.array([g[6] for g in groups], dt)
                sizes = I([g[-1] for g in groups])
                P_ = lambda v: c_void_p(v.ctypes.data)
                b.set_pointer_mode(mode)
                try:
                    if fn.endswith("Ex"):
                        tc = 0 if dt == np.float32 else 1
                        comp = 68 if dt == np.float32 else 70
                        b.call(fn, b.h, P_(ta_), P_(tb_), P_(ms), P_(ns), P_(ks), P_(als), c_void_p(pa), tc, P_(lda),
                               c_void_p(pb), tc, P_(ldb), P_(bes), c_void_p(pcs), tc, P_(ldc), len(groups), P_(sizes),
                               comp)
                    else:
                        b.call(fn, b.h, P_(ta_), P_(tb_), P_(ms), P_(ns), P_(ks), P_(als), c_void_p(pa), P_(lda),
                               c_void_p(pb), P_(ldb), P_(bes), c_void_p(pcs), P_(ldc), len(groups), P_(sizes))
                finally:
                    b.set_pointer_mode(0)
                q = 0
                for ta, tb, m, n, k, al, be, cnt in groups:
                    for _ in range(cnt):
                        A, B, C = mats[q]
                        Acm = A.T.astype(np.float64)
                        opA = Acm if ta == N else Acm.T
                        Bcm = B.T.astype(np.float64)
                        w = al * opA @ Bcm + be * c0s[q].T.astype(np.float64)
                        e = max(e, rel(b.get(ptrs_c[q], c0s[q]).T, w))
                        q += 1
        return e, tol(dt, 9)


@case
def cgemm3m_forms(b):
    """Cgemm3mStridedBatched, Cgemm3mBatched and Cgemm3mEx against numpy"""
    m, n, k, batch = 6, 5, 7, 3
    cx = lambda *sh: (rng.standard_normal(sh) + 1j * rng.standard_normal(sh)).astype(np.complex64)
    A, B, C = cx(batch, k, m), cx(batch, n, k), cx(batch, n, m)
    al, be = np.array([0.5 + 1j], np.complex64), np.array([-1.0 + 0.5j], np.complex64)
    pal, pbe = c_void_p(al.ctypes.data), c_void_p(be.ctypes.data)
    pa, _ = b.dev(A)
    pb, _ = b.dev(B)
    want = [(al[0] * A[q].T.astype(np.complex128) @ B[q].T + be[0] * C[q].T).T for q in range(batch)]
    e = 0.0
    pc, c0 = b.dev(C)
    b.call("cublasCgemm3mStridedBatched", b.h, N, N, m, n, k, pal, c_void_p(pa), m, c_int64(k * m), c_void_p(pb), k,
           c_int64(n * k), pbe, c_void_p(pc), m, c_int64(n * m), batch)
    e = max(e, max(crel(b.get(pc, c0)[q], want[q]) for q in range(batch)))
    pc, c0 = b.dev(C)
    arr = lambda base, size: b.dev(np.array([base + q * size * 8 for q in range(batch)], np.uint64))[0]
    b.call("cublasCgemm3mBatched", b.h, N, N, m, n, k, pal, c_void_p(arr(pa, k * m)), m, c_void_p(arr(pb, n * k)), k,
           pbe, c_void_p(arr(pc, n * m)), m, batch)
    e = max(e, max(crel(b.get(pc, c0)[q], want[q]) for q in range(batch)))
    pc, c0 = b.dev(C)
    b.call("cublasCgemm3mEx", b.h, N, N, m, n, k, pal, c_void_p(pa), 4, m, c_void_p(pb), 4, k, pbe, c_void_p(pc), 4, m)
    e = max(e, crel(b.get(pc, c0)[0], want[0]))
    return e, 2e-5 * np.sqrt(k)


@case
def csyrk_cherk_ex(b):
    """CsyrkEx, Csyrk3mEx, CherkEx, Cherk3mEx (complex f32 data) against numpy, the other triangle untouched"""
    n, k = 9, 6
    A = (rng.standard_normal((k, n)) + 1j * rng.standard_normal((k, n))).astype(np.complex64)  # col-major n x k
    C = (rng.standard_normal((n, n)) + 1j * rng.standard_normal((n, n))).astype(np.complex64)
    pa, _ = b.dev(A)
    Acm = A.T.astype(np.complex128)
    e = 0.0
    lower = np.tril(np.ones((n, n), bool))
    for fn, herm in (("cublasCsyrkEx", False), ("cublasCsyrk3mEx", False), ("cublasCherkEx", True),
                     ("cublasCherk3mEx", True)):
        pc, c0 = b.dev(C)
        if herm:
            al, alk = ptr(0.5, ctypes.c_float)
            be, bek = ptr(2.0, ctypes.c_float)
            w = 0.5 * Acm @ Acm.conj().T + 2.0 * c0.T
        else:
            ala, be_a = np.array([0.5 - 1j], np.complex64), np.array([2.0 + 0j], np.complex64)
            al, be = c_void_p(ala.ctypes.data), c_void_p(be_a.ctypes.data)
            w = (0.5 - 1j) * Acm @ Acm.T + 2.0 * c0.T
        b.call(fn, b.h, 0, N, n, k, al, c_void_p(pa), 4, n, be, c_void_p(pc), 4, n)
        got = b.get(pc, c0).T.astype(np.complex128)
        if herm:
            w[np.diag_indices(n)] = w[np.diag_indices(n)].real
        e = max(e, crel(got[lower], w[lower]), 0.0 if np.array_equal(got[~lower], c0.T[~lower]) else 1.0)
    return e, 2e-5 * np.sqrt(k)


for ta, tb in ((N, N), (T, T)):
    @case
    def gemm_padded_batched(b, ta=ta, tb=tb):
        """odd shapes, transposes and batches through the SIMD-group matrix kernel's padded copies (S, H)"""
        m, n, k, batch = 50, 41, 70, 3
        e = 0.0
        for h in (False, True):
            dt = np.float16 if h else np.float32
            ra, ca = (m, k) if ta == N else (k, m)
            rb, cb = (k, n) if tb == N else (n, k)
            lda, ldb, ldc = ra + 1, rb + 3, m + 2
            sa, sb, sc = ca * lda + 5, cb * ldb, n * ldc + 1
            A = rng.standard_normal(sa * batch).astype(dt)
            B = rng.standard_normal(sb * batch).astype(dt)
            C = rng.standard_normal(sc * batch).astype(dt)
            pa, _ = b.dev(A)
            pb, _ = b.dev(B)
            pc, c0 = b.dev(C)
            if h:
                al, be = ptr(0x3800, ctypes.c_uint16), ptr(0xB800, ctypes.c_uint16)  # 0.5, -0.5
                b.call("cublasHgemmStridedBatched", b.h, ta, tb, m, n, k, al[0], c_void_p(pa), lda, c_int64(sa), c_void_p(pb), ldb,
                       c_int64(sb), be[0], c_void_p(pc), ldc, c_int64(sc), batch)
            else:
                al, be = ptr(0.5, ctypes.c_float), ptr(-0.5, ctypes.c_float)
                b.call("cublasSgemmStridedBatched", b.h, ta, tb, m, n, k, al[0], c_void_p(pa), lda, c_int64(sa), c_void_p(pb), ldb,
                       c_int64(sb), be[0], c_void_p(pc), ldc, c_int64(sc), batch)
            want = c0.astype(np.float64).copy()
            for q in range(batch):
                Am = A[q * sa:q * sa + ca * lda].astype(np.float64).reshape(ca, lda)[:, :ra].T
                Bm = B[q * sb:q * sb + cb * ldb].astype(np.float64).reshape(cb, ldb)[:, :rb].T
                Cv = want[q * sc:q * sc + n * ldc].reshape(n, ldc)
                Cv[:, :m] = (0.5 * (Am if ta == N else Am.T) @ (Bm if tb == N else Bm.T) - 0.5 * Cv[:, :m].T).T
            e = max(e, rel(b.get(pc, c0), want) / (100 if h else 1))
        return e, tol(np.float32, k)


for name, dt, m, n, k in (("S", np.float32, 32, 48, 16), ("S", np.float32, 13, 7, 5), ("S", np.float32, 70, 50, 60),
                          ("D", np.float64, 20, 9, 11), ("Ex", np.float16, 64, 32, 40), ("Ex", np.float16, 33, 40, 100)):
  for beta in (0.5, 0.0):
    @case
    def gemm_batched_pointer_arrays(b, name=name, dt=dt, m=m, n=n, k=k, beta=beta):
        """gemmBatched: the kernels read the matrices' addresses from device arrays (not in batch order in memory);
        with beta 0 unaligned shapes run in one launch, with beta 0.5 one GEMM per batch"""
        batch = 4
        mats = [(rng.standard_normal((k, m + 1)).astype(dt), rng.standard_normal((n, k)).astype(dt),
                 rng.standard_normal((n, m + 2)).astype(dt)) for _ in range(batch)]
        devs = [(b.dev(A)[0], b.dev(B)[0], b.dev(C)) for A, B, C in mats][::-1]
        devs = devs[::-1]
        arr = lambda q: b.dev(np.array([d[q] if q < 2 else d[2][0] for d in devs], np.uint64))[0]
        pa, pb, pc = arr(0), arr(1), arr(2)
        if name == "Ex":
            al, be = ptr(1.0, ctypes.c_float), ptr(beta, ctypes.c_float)
            b.call("cublasGemmBatchedEx", b.h, N, N, m, n, k, al[0], c_void_p(pa), 2, m + 1, c_void_p(pb), 2, k, be[0],
                   c_void_p(pc), 2, m + 2, batch, 68, 0)
        else:
            al, be = ptr(1.0, ctype(dt)), ptr(beta, ctype(dt))
            b.call("cublas%sgemmBatched" % name, b.h, N, N, m, n, k, al[0], c_void_p(pa), m + 1, c_void_p(pb), k, be[0],
                   c_void_p(pc), m + 2, batch)
        e = 0.0
        for (A, B, C), d in zip(mats, devs):
            want = C.astype(np.float64).copy()
            want[:, :m] = (A.astype(np.float64)[:, :m].T @ B.astype(np.float64).T + beta * want[:, :m].T).T
            e = max(e, rel(b.get(d[2][0], d[2][1]), want))
        return e, (2e-3 if dt == np.float16 else tol(dt, k))


for name, dt, m, n, k in (("S", np.float32, 20, 9, 11), ("D", np.float64, 33, 40, 17), ("Ex", np.float16, 33, 40, 24),
                          ("S", np.float32, 48, 32, 16)):
    @case
    def gemm_batched_uniform(b, name=name, dt=dt, m=m, n=n, k=k):
        """gemmBatched with the matrices in one buffer: in order and reversed (the strided-batched paths, one
        launch), shuffled (pointer arrays); beta 0.5"""
        batch, lda, ldc = 4, m + 1, m + 2
        A = rng.standard_normal((batch, k, lda)).astype(dt)
        B = rng.standard_normal((batch, n, k)).astype(dt)
        C = rng.standard_normal((batch, n, ldc)).astype(dt)
        pa, _ = b.dev(A)
        pb, _ = b.dev(B)
        sz = np.dtype(dt).itemsize
        e = 0.0
        for order in (range(batch), range(batch)[::-1], (2, 0, 3, 1)):
            pc, c0 = b.dev(C)
            arr = lambda base, stride: b.dev(np.array([base + q * stride * sz for q in order], np.uint64))[0]
            xa, xb, xc = arr(pa, k * lda), arr(pb, n * k), arr(pc, n * ldc)
            if name == "Ex":
                al, be = ptr(1.0, ctypes.c_float), ptr(0.5, ctypes.c_float)
                b.call("cublasGemmBatchedEx", b.h, N, N, m, n, k, al[0], c_void_p(xa), 2, lda, c_void_p(xb), 2, k, be[0],
                       c_void_p(xc), 2, ldc, batch, 68, 0)
            else:
                al, be = ptr(1.0, ctype(dt)), ptr(0.5, ctype(dt))
                b.call("cublas%sgemmBatched" % name, b.h, N, N, m, n, k, al[0], c_void_p(xa), lda, c_void_p(xb), k, be[0],
                       c_void_p(xc), ldc, batch)
            want = c0.astype(np.float64).copy()
            for q in range(batch):
                want[q, :, :m] = (A[q].astype(np.float64)[:, :m].T @ B[q].astype(np.float64).T + 0.5 * want[q, :, :m].T).T
            e = max(e, rel(b.get(pc, c0), want))
        return e, (2e-3 if dt == np.float16 else tol(dt, k))


@case
def hgemm(b):
    m, n, k = 50, 30, 64
    A = f16(rng.standard_normal((k, m)))
    B = f16(rng.standard_normal((n, k)))
    C = f16(rng.standard_normal((n, m)))
    pa, _ = b.dev(A)
    pb, _ = b.dev(B)
    pc, c0 = b.dev(C)
    al = np.array([1.0], np.float16).view(np.uint16)
    be = np.array([1.0], np.float16).view(np.uint16)
    alp, _k1 = ptr(int(al[0]), ctypes.c_uint16)
    bep, _k2 = ptr(int(be[0]), ctypes.c_uint16)
    b.call("cublasHgemm", b.h, N, N, m, n, k, alp, c_void_p(pa), m, c_void_p(pb), k, bep, c_void_p(pc), m)
    want = (A.astype(np.float64).T @ B.astype(np.float64).T + c0.astype(np.float64).T).T
    return rel(b.get(pc, c0).astype(np.float64), want), 2e-3


@case
def set_get_matrix(b):
    rows, cols = 7, 5
    a = rng.standard_normal((cols, 9)).astype(np.float32)  # lda 9
    p = c_void_p(b.cu.alloc(bytes(4 * 8 * cols)))  # ldb 8
    b.call("cublasSetMatrix", rows, cols, 4, a.ctypes.data_as(c_void_p), 9, p, 8)
    out = np.zeros((cols, 6), np.float32)  # ldc 6... rows 7 do not fit: use 7
    out = np.zeros((cols, 7), np.float32)
    b.call("cublasGetMatrix", rows, cols, 4, p, 8, out.ctypes.data_as(c_void_p), 7)
    return rel(out[:, :rows], a[:, :rows]), 1e-30


for dt in (np.float32, np.float64):
    @case
    def trsv_trsm_long(b, dt=dt):
        """systems longer than one workgroup's threads (each thread owns several unknowns of the blocked kernel):
        trsv of 300 and 517 unknowns in both triangles and transposes, increment 2, and trsm of 270 to 300 unknowns
        from either side, lower and upper, for a few vectors and for over 32"""
        e = 0.0
        for n in (300, 517):
            for uplo in (LOWER, UPPER):
                for trans in (N, T):
                    A, Am = colmajor(n, n, n + 1, dt)
                    A *= dt(0.5 / np.sqrt(n))
                    for i in range(n):
                        A[i, i] += 1
                    Am = A.astype(np.float64)[:n, :n].T
                    op = tri_of(Am, uplo, 0)
                    op = op if trans == N else op.T
                    x, ix, xv = vec(n, 2, dt)
                    pa, _ = b.dev(A)
                    px, x0 = b.dev(x)
                    b.call("cublas%strsv_v2" % P(dt), b.h, uplo, trans, 0, n, c_void_p(pa), n + 1, c_void_p(px), 2)
                    want = x0.astype(np.float64).copy()
                    want[ix] = np.linalg.solve(op, xv)
                    e = max(e, rel(b.get(px, x0), want))
        # few vectors (blocks of 256 and a GEMV-like update) and many (blocks of 64, GEMM updates)
        for side, uplo, (m, n) in ((LEFT, LOWER, (300, 6)), (LEFT, UPPER, (300, 3)), (RIGHT, LOWER, (5, 290)),
                                   (RIGHT, UPPER, (4, 290)), (LEFT, UPPER, (270, 40)), (RIGHT, LOWER, (33, 280))):
            k = m if side == LEFT else n
            A, Am = colmajor(k, k, k, dt)
            A *= dt(0.5 / np.sqrt(k))
            for i in range(k):
                A[i, i] += 1
            op = tri_of(A.astype(np.float64)[:k, :k].T, uplo, 0)
            B, Bm = colmajor(m, n, m, dt)
            pa, _ = b.dev(A)
            pb, b0 = b.dev(B)
            b.call("cublas%strsm_v2" % P(dt), b.h, side, uplo, N, 0, m, n, ptr(1.25, ctype(dt))[0], c_void_p(pa), k,
                   c_void_p(pb), m)
            want = np.linalg.solve(op, 1.25 * Bm) if side == LEFT else np.linalg.solve(op.T, 1.25 * Bm.T).T
            e = max(e, rel(b.get(pb, b0).astype(np.float64)[:n, :m].T, want))
        return e, tol(dt, 517) * 4


for dt in (np.float32, np.float64):
    @case
    def alpha_zero(b, dt=dt):
        """alpha = 0 (as the reference BLAS): A, B and x are not read (NaN there stays out of the result), C = beta C;
        with beta = 0 as well C is not read either: gemm (aligned and not, batched), gemv both ways, symm, trmm
        and trsm (X = 0)"""
        nan = lambda *sh: np.full(sh, np.nan, dt)
        z, two = ptr(0.0, ctype(dt)), ptr(2.0, ctype(dt))
        for n in (8, 40, 64):
            pa, pb = b.dev(nan(n * n))[0], b.dev(nan(n * n))[0]
            C = rng.standard_normal(2 * n * n).astype(dt)
            for beta, want in ((two, 2 * C), (z, np.zeros_like(C))):
                pc, c0 = b.dev(C if beta is two else nan(2 * n * n))
                b.call("cublas%sgemmStridedBatched" % P(dt), b.h, N, T, n, n, n, z[0], c_void_p(pa), n, c_int64(0),
                       c_void_p(pb), n, c_int64(0), beta[0], c_void_p(pc), n, c_int64(n * n), 2)
                assert np.array_equal(b.get(pc, c0), want), ("gemm", n)
                pc, c0 = b.dev(C if beta is two else nan(2 * n * n))
                b.call("cublas%ssymm_v2" % P(dt), b.h, LEFT, LOWER, n, n, z[0], c_void_p(pa), n, c_void_p(pb), n,
                       beta[0], c_void_p(pc), n)
                assert np.array_equal(b.get(pc, c0)[:n * n], want[:n * n]), ("symm", n)
                for t in (N, T):
                    pc, c0 = b.dev(C[:n] if beta is two else nan(n))
                    b.call("cublas%sgemv_v2" % P(dt), b.h, t, n, n, z[0], c_void_p(pa), n, c_void_p(pb), 1, beta[0],
                           c_void_p(pc), 1)
                    assert np.array_equal(b.get(pc, c0), want[:n]), ("gemv", n, t)
            for side in (LEFT, RIGHT):
                pc, c0 = b.dev(nan(n * n))
                b.call("cublas%strsm_v2" % P(dt), b.h, side, UPPER, N, 0, n, n, z[0], c_void_p(pa), n, c_void_p(pc), n)
                assert np.array_equal(b.get(pc, c0), np.zeros_like(c0)), ("trsm", n, side)
                pc, c0 = b.dev(nan(n * n))
                b.call("cublas%strmm_v2" % P(dt), b.h, side, UPPER, N, 0, n, n, z[0], c_void_p(pa), n, c_void_p(pb), n,
                       c_void_p(pc), n)
                assert np.array_equal(b.get(pc, c0), np.zeros_like(c0)), ("trmm", n, side)
        return 0.0, 1.0


for seed in range(12):
    @case
    def gemm_mma_edges(b, seed=seed):
        """random shapes (most not multiples of the tile or of 8 in k), transposes, leading dimensions and beta on
        the SIMD-group matrix kernel's epilogue form: S, GemmEx f16 / bf16 with an f16 / bf16 or f32 C. Matrices are
        allocated exactly (a read beyond them faults), C's rows beyond m must stay as they were, and with beta = 0
        C holds NaN (it must not be read)."""
        r = np.random.default_rng(1000 + seed)
        m, n, k = (int(x) for x in r.integers(16, 90, 3))
        k = int(r.integers(8, 70))
        ta, tb = int(r.integers(0, 2)), int(r.integers(0, 2))
        kind = ["S", "f16", "bf16", "f16f32"][seed % 4]
        beta = [0.0, 0.75][seed // 4 % 2]
        return mma_check(b, r, m, n, k, ta, tb, kind, beta)


def mma_check(b, r, m, n, k, ta, tb, kind, beta):
    """gemm_mma_edges' check: S or GemmEx (f16 / bf16 inputs, kind f16 / bf16: that C, f16f32 / bf16f32: f32 C),
    alpha 1.25, exact allocations, padded leading dimensions, NaN in C for beta = 0"""
    ra, ca = (m, k) if ta == N else (k, m)
    rb, cb = (k, n) if tb == N else (n, k)
    lda, ldb, ldc = ra + int(r.integers(0, 3)), rb + int(r.integers(0, 3)), m + int(r.integers(0, 3))
    Af = r.standard_normal((ca, lda)).astype(np.float32)
    Bf = r.standard_normal((cb, ldb)).astype(np.float32)
    Cf = r.standard_normal((n, ldc)).astype(np.float32)
    if beta == 0.0:
        Cf[:, :m] = np.nan  # beta = 0: C is not read
    if kind == "S":
        A, B, C = Af, Bf, Cf
        val = cval = lambda x: x.astype(np.float64)
    else:
        bfl = kind.startswith("bf16")
        conv = f16 if not bfl else bf16_bits
        val = (lambda x: x.astype(np.float64)) if not bfl else bf16_val
        A, B = conv(Af), conv(Bf)
        c32 = kind.endswith("f32")
        C = Cf if c32 else conv(Cf)
        cval = (lambda x: x.astype(np.float64)) if c32 else val
    pa, _ = b.dev(A)
    pb, _ = b.dev(B)
    pc, c0 = b.dev(C)
    al, _k1 = ptr(1.25, ctypes.c_float)
    be, _k2 = ptr(beta, ctypes.c_float)
    if kind == "S":
        b.call("cublasSgemm_v2", b.h, ta, tb, m, n, k, al, c_void_p(pa), lda, c_void_p(pb), ldb, be, c_void_p(pc),
               ldc)
    else:
        codes = {"f16": 2, "bf16": 14}
        at = codes["bf16" if bfl else "f16"]
        ct = 0 if c32 else at
        b.call("cublasGemmEx", b.h, ta, tb, m, n, k, al, c_void_p(pa), at, lda, c_void_p(pb), at, ldb, be,
               c_void_p(pc), ct, ldc, 68, 0)
    Am, Bm = val(A)[:, :ra].T, val(B)[:, :rb].T
    want = cval(c0).copy()
    prod = 1.25 * (Am if ta == N else Am.T) @ (Bm if tb == N else Bm.T)
    want[:, :m] = (prod + beta * want[:, :m].T).T if beta else prod.T
    got = cval(b.get(pc, c0))
    assert np.array_equal(got[:, m:], cval(c0)[:, m:]), "C beyond m changed"
    t = {"S": tol(np.float32, k), "f16": 2e-3, "bf16": 1.6e-2, "f16f32": 2e-5 * np.sqrt(k),
         "bf16f32": 2e-5 * np.sqrt(k)}[kind]
    return rel(got, want), t


for seed in range(8):
    @case
    def gemm_split_k(b, seed=seed):
        """few tiles of C and a long k (a multiple of 8: 24 to 120 steps): the GEMM split along k and summed
        (src/blas.rs split_k), f32 C (S, GemmEx f16 / bf16 inputs), transposes, padded leading dimensions, beta 0 (C
        holds NaN) and not; a half C (not split) for comparison"""
        r = np.random.default_rng(2000 + seed)
        m, n = int(r.integers(16, 100)), int(r.integers(16, 60))
        k = 8 * int(r.integers(24, 121))
        ta, tb = int(r.integers(0, 2)), int(r.integers(0, 2))
        kind = ["S", "f16f32", "bf16f32", "S", "f16", "S", "f16f32", "S"][seed]
        beta = [0.0, 0.75][seed % 2]
        return mma_check(b, r, m, n, k, ta, tb, kind, beta)


@case
def entry_points_64(b):
    """the _64 forms (int64 dimensions) against numpy: level 1 with results (host and device pointer mode, the
    index as an int64), gemv, gemm, gemmStridedBatched; a dimension beyond 2^31 is NOT_SUPPORTED"""
    L = ctypes.c_int64
    errs = []
    for dt in (np.float32, np.float64):
        p, ct = P(dt), ctype(dt)
        n = 37
        x = rng.standard_normal(n).astype(dt)
        y = rng.standard_normal(n).astype(dt)
        px, _ = b.dev(x)
        py, _ = b.dev(y)
        r = ct()
        b.call("cublas%sdot_v2_64" % p, b.h, L(n), c_void_p(px), L(1), c_void_p(py), L(1), ctypes.byref(r))
        errs.append(abs(r.value - float(np.dot(x.astype(np.float64), y))) / np.sum(np.abs(x * y)))
        b.call("cublas%snrm2_v2_64" % p, b.h, L(n), c_void_p(px), L(1), ctypes.byref(r))
        errs.append(abs(r.value - float(np.linalg.norm(x.astype(np.float64)))) / np.linalg.norm(x))
        idx = L(-1)
        b.call("cublasI%samax_v2_64" % p.lower(), b.h, L(n), c_void_p(px), L(1), ctypes.byref(idx))
        errs.append(float(idx.value != int(np.argmax(np.abs(x))) + 1))
        # device pointer mode: an int64 index in device memory, the bytes after it untouched
        pr = b.cu.alloc(b"\xab" * 16)
        b.set_pointer_mode(1)
        try:
            b.call("cublasI%samin_v2_64" % p.lower(), b.h, L(n), c_void_p(px), L(1), c_void_p(pr))
        finally:
            b.set_pointer_mode(0)
        raw = b.cu.read(pr, 16)
        errs.append(float(np.frombuffer(raw[:8], np.int64)[0] != int(np.argmin(np.abs(x))) + 1))
        errs.append(float(raw[8:] != b"\xab" * 8))
        al, _ = ptr(0.5, ct)
        b.call("cublas%saxpy_v2_64" % p, b.h, L(n), al, c_void_p(px), L(1), c_void_p(py), L(1))
        errs.append(rel(b.get(py, y), 0.5 * x.astype(np.float64) + y))
        m, k, nn = 9, 7, 5
        A = rng.standard_normal((k, m)).astype(dt)  # column-major m x k, lda m
        B = rng.standard_normal((nn, k)).astype(dt)
        C = rng.standard_normal((nn, m)).astype(dt)
        pa, _ = b.dev(A)
        pb, _ = b.dev(B)
        pc, _ = b.dev(C)
        be, _ = ptr(-1.0, ct)
        b.call("cublas%sgemm_v2_64" % p, b.h, 0, 0, L(m), L(nn), L(k), al, c_void_p(pa), L(m), c_void_p(pb), L(k), be,
               c_void_p(pc), L(m))
        want = 0.5 * (A.T.astype(np.float64) @ B.T) - C.T
        errs.append(rel(b.get(pc, C).T, want) / tol(dt, k) * tol(np.float32))
        xv = rng.standard_normal(k).astype(dt)
        pxv, _ = b.dev(xv)
        yv = np.zeros(m, dt)
        pyv, _ = b.dev(yv)
        b.call("cublas%sgemv_v2_64" % p, b.h, 0, L(m), L(k), al, c_void_p(pa), L(m), c_void_p(pxv), L(1), be,
               c_void_p(pyv), L(1))
        errs.append(rel(b.get(pyv, yv), 0.5 * (A.T.astype(np.float64) @ xv)) / tol(dt, k) * tol(np.float32))
        batch = 3
        As = rng.standard_normal((batch, k, m)).astype(dt)
        Bs = rng.standard_normal((batch, nn, k)).astype(dt)
        Cs = np.zeros((batch, nn, m), dt)
        pas, _ = b.dev(As)
        pbs, _ = b.dev(Bs)
        pcs, _ = b.dev(Cs)
        zero, _ = ptr(0.0, ct)
        b.call("cublas%sgemmStridedBatched_64" % p, b.h, 0, 0, L(m), L(nn), L(k), al, c_void_p(pas), L(m), L(m * k),
               c_void_p(pbs), L(k), L(k * nn), zero, c_void_p(pcs), L(m), L(m * nn), L(batch))
        got = b.get(pcs, Cs)
        for i in range(batch):
            errs.append(rel(got[i].T, 0.5 * (As[i].T.astype(np.float64) @ Bs[i].T)) / tol(dt, k) * tol(np.float32))
        st = getattr(b.l, "cublas%sscal_v2_64" % p)(b.h, L(1 << 33), al, c_void_p(px), L(1))
        errs.append(float(st != 15))  # CUBLAS_STATUS_NOT_SUPPORTED
    return max(errs), tol(np.float32, 64)


@case
def strided_batched_ex_and_trsm_batched(b):
    """GemmStridedBatchedEx (f32, and f16 inputs into an f32 C; A transposed, padded leading dimensions, strides
    beyond the matrices) and {S,D}trsmBatched (pointer arrays, left lower and right upper)"""
    e, batch = 0.0, 3
    for at, ct, dt in ((0, 0, np.float32), (2, 0, np.float16)):
        m, n, k = 21, 17, 40
        lda, ldb, ldc = k + 3, k + 1, m + 2
        sa, sb, sc = lda * m + 5, ldb * n + 7, ldc * n + 3
        A = rng.standard_normal(sa * batch).astype(dt)
        B = rng.standard_normal(sb * batch).astype(dt)
        C = rng.standard_normal(sc * batch).astype(np.float32)
        pa, pb = b.dev(A)[0], b.dev(B)[0]
        pc, c0 = b.dev(C)
        al, be = ptr(0.75, ctypes.c_float), ptr(-0.5, ctypes.c_float)
        b.call("cublasGemmStridedBatchedEx", b.h, T, N, m, n, k, al[0], c_void_p(pa), at, lda, c_int64(sa),
               c_void_p(pb), at, ldb, c_int64(sb), be[0], c_void_p(pc), ct, ldc, c_int64(sc), batch, 68, 0)
        got = b.get(pc, c0).astype(np.float64)
        want = C.astype(np.float64)
        for q in range(batch):
            Aq = A[q * sa:q * sa + lda * m].reshape(m, lda)[:, :k].astype(np.float64)  # op(A) = A^T: m x k
            Bq = B[q * sb:q * sb + ldb * n].reshape(n, ldb)[:, :k].astype(np.float64).T
            Cq = want[q * sc:q * sc + ldc * n].reshape(n, ldc)
            Cq[:, :m] = (0.75 * (Aq @ Bq) - 0.5 * Cq[:, :m].T).T
        e = max(e, rel(got, want) / (1e2 if dt == np.float16 else 1))
    for name, dt in (("S", np.float32), ("D", np.float64)):
        for side, uplo, m, n in ((LEFT, LOWER, 20, 5), (RIGHT, UPPER, 6, 18)):
            na = m if side == LEFT else n
            mats = []
            for _ in range(batch):
                Am = np.tril(rng.standard_normal((na, na))) if uplo == LOWER else np.triu(rng.standard_normal((na, na)))
                Am += np.eye(na) * (na + 2)
                mats.append((Am.astype(dt), rng.standard_normal((m, n)).astype(dt)))
            devs = [(b.dev(np.asfortranarray(Am).T.copy())[0], b.dev(np.asfortranarray(Bm).T.copy())) for Am, Bm in mats]
            pa = b.dev(np.array([d[0] for d in devs], np.uint64))[0]
            pb = b.dev(np.array([d[1][0] for d in devs], np.uint64))[0]
            al = ptr(2.0, ctype(dt))
            b.call("cublas%strsmBatched" % name, b.h, side, uplo, N, 0, m, n, al[0], c_void_p(pa), na, c_void_p(pb), m,
                   batch)
            for (Am, Bm), d in zip(mats, devs):
                X = b.get(d[1][0], d[1][1]).T.astype(np.float64)
                A64 = Am.astype(np.float64)
                back = A64 @ X if side == LEFT else X @ A64
                e = max(e, rel(back, 2.0 * Bm.astype(np.float64)))
    return e, 1e-4


@case
def host_copies_and_handle_settings(b):
    """Set/GetMatrixAsync and Set/GetVectorAsync (strided, padded), SetWorkspace, Set/GetMathMode and the status
    strings"""
    rows, cols, lda, ldb = 7, 5, 9, 8
    host = rng.standard_normal((cols, lda)).astype(np.float64)
    dev, d0 = b.dev(np.zeros((cols, ldb), np.float64))
    b.call("cublasSetMatrixAsync", rows, cols, 8, c_void_p(host.ctypes.data), lda, c_void_p(dev), ldb, None)
    got = b.get(dev, d0)
    ok = np.array_equal(got[:, :rows], host[:, :rows]) and np.all(got[:, rows:] == 0)
    back = np.zeros((cols, lda), np.float64)
    b.call("cublasGetMatrixAsync", rows, cols, 8, c_void_p(dev), ldb, c_void_p(back.ctypes.data), lda, None)
    ok = ok and np.array_equal(back[:, :rows], host[:, :rows]) and np.all(back[:, rows:] == 0)
    x = rng.standard_normal(12).astype(np.float32)
    dv, v0 = b.dev(np.zeros(18, np.float32))
    b.call("cublasSetVectorAsync", 6, 4, c_void_p(x.ctypes.data), 2, c_void_p(dv), 3, None)
    ok = ok and np.array_equal(b.get(dv, v0)[::3], x[::2])
    y = np.zeros(6, np.float32)
    b.call("cublasGetVectorAsync", 6, 4, c_void_p(dv), 3, c_void_p(y.ctypes.data), 1, None)
    ok = ok and np.array_equal(y, x[::2])
    ws, _ = b.dev(np.zeros(1024, np.uint8))
    b.call("cublasSetWorkspace_v2", b.h, c_void_p(ws), ctypes.c_size_t(1024))
    mode = c_int(-1)
    b.call("cublasSetMathMode", b.h, 1)
    b.call("cublasGetMathMode", b.h, ctypes.byref(mode))
    ok = ok and mode.value == 1
    b.call("cublasSetMathMode", b.h, 0)
    b.l.cublasGetStatusString.restype = ctypes.c_char_p
    b.l.cublasGetStatusName.restype = ctypes.c_char_p
    ok = ok and b.l.cublasGetStatusName(7) == b"CUBLAS_STATUS_INVALID_VALUE" and b.l.cublasGetStatusString(0)
    return (0.0 if ok else 1.0), 0.5


# ---- random sweep of the real level 2 / level 3 routines ----------------------------------------------------------

L2L3 = ("gemv", "ger", "symv", "syr", "syr2", "trmv", "trsv", "gemm", "symm", "syrk", "syr2k", "trmm", "trsm",
        "geam", "dgmm")


def _store(st, M):
    """the expected column-major storage: st with its leading rows x cols block replaced by M"""
    w = st.astype(np.float64).copy()
    w[:M.shape[1], :M.shape[0]] = M.T
    return w


for seed in range(300):
    @case
    def l2l3_random_sweep(b, seed=seed):
        """one level 2 or 3 routine per seed with random sizes (some 0 or 1), operations, leading dimensions,
        increments of either sign, alpha / beta (0, 1 or random; beta 0 with NaN in the output, which must not be
        read) and the 32- or 64-bit entry point. The whole output storage is compared, so writes outside the
        operand (padding, the other triangle, skipped vector elements) fail too."""
        r = np.random.default_rng(5000 + seed)
        nm = L2L3[seed % len(L2L3)]
        dt = (np.float32, np.float64)[seed // len(L2L3) % 2]
        w64 = seed // (2 * len(L2L3)) % 2 == 1
        I = (lambda v: c_int64(v)) if w64 else (lambda v: v)
        fn = "cublas%s%s%s" % (P(dt), nm, "" if nm in ("geam", "dgmm") else "_v2") + ("_64" if w64 else "")
        sz = lambda: int(r.choice([0, 1, int(r.integers(2, 40)), int(r.integers(40, 200))], p=[.03, .07, .45, .45]))
        pad = lambda: int(r.choice([0, 0, 1, 3, 17]))
        inc = lambda: int(r.choice([1, 1, 2, -1, -3]))
        scal = lambda: float(r.choice([0.0, 1.0, round(float(r.uniform(-2, 2)), 3)], p=[.1, .15, .75]))
        al, be = scal(), scal()
        A_ = lambda v: ptr(v, ctype(dt))[0]
        uplo, trans, diag, side = (int(r.integers(2)) for _ in range(4))
        ta, tb = int(r.integers(2)), int(r.integers(2))
        tolk = 1

        def mat(rows, cols, ld=None, nan=False):
            ld = max(1, rows + pad()) if ld is None else ld
            st, M = colmajor(rows, cols, ld, dt)
            if nan:
                st[:cols, :rows] = np.nan
                M = np.zeros_like(M)
            p, s0 = b.dev(st)
            return p, s0, M, ld

        def vect(n, nan=False):
            i = inc()
            x, ix, xv = vec(n, i, dt)
            if nan:
                x[ix] = np.nan
                xv = np.zeros_like(xv)
            p, x0 = b.dev(x)
            return p, x0, ix, xv, i

        def vwant(x0, ix, v):
            w = x0.astype(np.float64).copy()
            w[ix] = v
            w[~np.isin(np.arange(len(w)), ix)] = x0[~np.isin(np.arange(len(w)), ix)]
            return w

        def wellcond(n, ld):
            p, s0, M, ld = mat(n, n, ld)
            st = s0.copy()
            st[:n, :n] *= dt(2.0 / max(n, 1))
            st[np.arange(n), np.arange(n)] += 1
            p, s0 = b.dev(st)
            return p, s0, st.astype(np.float64)[:n, :n].T, ld

        if nm in ("gemv", "ger"):
            m, n = sz(), sz()
            pa, a0, Am, lda = mat(m, n, nan=False)
            lx, ly = (n, m) if (nm == "ger" or trans == N) else (m, n)
            if nm == "ger":
                lx, ly = m, n
            px, x0, ix, xv, ix_ = vect(lx)
            py, y0, iy, yv, iy_ = vect(ly, nan=(nm == "gemv" and be == 0.0))
            if nm == "gemv":
                b.call(fn, b.h, trans, I(m), I(n), A_(al), c_void_p(pa), I(lda), c_void_p(px), I(ix_), A_(be),
                       c_void_p(py), I(iy_))
                op = Am if trans == N else Am.T
                got, want, tolk = b.get(py, y0), vwant(y0, iy, al * (op @ xv) + be * yv if len(iy) else yv), m + n
            else:
                b.call(fn, b.h, I(m), I(n), A_(al), c_void_p(px), I(ix_), c_void_p(py), I(iy_), c_void_p(pa), I(lda))
                got, want = b.get(pa, a0), _store(a0, Am + al * np.outer(xv, yv))
        elif nm in ("symv", "syr", "syr2"):
            n = sz()
            pa, a0, Am, lda = mat(n, n)
            mask = (np.triu if uplo == UPPER else np.tril)(np.ones((n, n), bool))
            px, x0, ix, xv, ix_ = vect(n)
            py, y0, iy, yv, iy_ = vect(n, nan=(nm == "symv" and be == 0.0))
            tolk = n
            if nm == "symv":
                b.call(fn, b.h, uplo, I(n), A_(al), c_void_p(pa), I(lda), c_void_p(px), I(ix_), A_(be), c_void_p(py),
                       I(iy_))
                got, want = b.get(py, y0), vwant(y0, iy, al * (sym_of(Am, uplo) @ xv) + be * yv)
            elif nm == "syr":
                b.call(fn, b.h, uplo, I(n), A_(al), c_void_p(px), I(ix_), c_void_p(pa), I(lda))
                got, want = b.get(pa, a0), _store(a0, np.where(mask, Am + al * np.outer(xv, xv), Am))
            else:
                b.call(fn, b.h, uplo, I(n), A_(al), c_void_p(px), I(ix_), c_void_p(py), I(iy_), c_void_p(pa), I(lda))
                upd = al * (np.outer(xv, yv) + np.outer(yv, xv))
                got, want = b.get(pa, a0), _store(a0, np.where(mask, Am + upd, Am))
        elif nm in ("trmv", "trsv"):
            n = sz()
            pa, a0, Am, lda = wellcond(n, max(1, n + pad()))
            op = tri_of(Am, uplo, diag)
            op = op if trans == N else op.T
            px, x0, ix, xv, ix_ = vect(n)
            b.call(fn, b.h, uplo, trans, diag, I(n), c_void_p(pa), I(lda), c_void_p(px), I(ix_))
            got = b.get(px, x0)
            want = vwant(x0, ix, op @ xv if nm == "trmv" else (np.linalg.solve(op, xv) if n else xv))
            tolk = 4 * max(n, 1) ** 2 if nm == "trsv" else n
        elif nm == "gemm":
            m, n, k = sz(), sz(), sz()
            pa, _, Am, lda = mat(*((m, k) if ta == N else (k, m)))
            pb, _, Bm, ldb = mat(*((k, n) if tb == N else (n, k)))
            pc, c0, Cm, ldc = mat(m, n, nan=(be == 0.0))
            b.call(fn, b.h, ta, tb, I(m), I(n), I(k), A_(al), c_void_p(pa), I(lda), c_void_p(pb), I(ldb), A_(be),
                   c_void_p(pc), I(ldc))
            opA, opB = (Am if ta == N else Am.T), (Bm if tb == N else Bm.T)
            got, want, tolk = b.get(pc, c0), _store(c0, al * (opA @ opB) + be * Cm), k
            if be == 0.0:
                want[:n, :m] = (al * (opA @ opB)).T
        elif nm == "symm":
            m, n = sz(), sz()
            ka = m if side == LEFT else n
            pa, _, Am, lda = mat(ka, ka)
            pb, _, Bm, ldb = mat(m, n)
            pc, c0, Cm, ldc = mat(m, n, nan=(be == 0.0))
            b.call(fn, b.h, side, uplo, I(m), I(n), A_(al), c_void_p(pa), I(lda), c_void_p(pb), I(ldb), A_(be),
                   c_void_p(pc), I(ldc))
            S = sym_of(Am, uplo)
            prod = S @ Bm if side == LEFT else Bm @ S
            got, want, tolk = b.get(pc, c0), _store(c0, al * prod + be * Cm), ka
            if be == 0.0:
                want[:n, :m] = (al * prod).T
        elif nm in ("syrk", "syr2k"):
            n, k = sz(), sz()
            rr, cc = (n, k) if trans == N else (k, n)
            pa, _, Am, lda = mat(rr, cc)
            pb, _, Bm, ldb = mat(rr, cc)
            mask = (np.triu if uplo == UPPER else np.tril)(np.ones((n, n), bool))
            ldc = max(1, n + pad())
            C, Cm = colmajor(n, n, max(ldc, 1), dt)
            if be == 0.0:  # NaN in the triangle that is written (the other one must stay as it is)
                C[:n, :n][mask.T] = np.nan
                Cm = np.nan_to_num(Cm)
            pc, c0 = b.dev(C)
            opA, opB = (Am, Bm) if trans == N else (Am.T, Bm.T)
            if nm == "syrk":
                b.call(fn, b.h, uplo, trans, I(n), I(k), A_(al), c_void_p(pa), I(lda), A_(be), c_void_p(pc), I(ldc))
                upd = opA @ opA.T
            else:
                b.call(fn, b.h, uplo, trans, I(n), I(k), A_(al), c_void_p(pa), I(lda), c_void_p(pb), I(ldb), A_(be),
                       c_void_p(pc), I(ldc))
                upd = opA @ opB.T + opB @ opA.T
            got = b.get(pc, c0)
            want = _store(c0, np.where(mask, al * upd + be * Cm, c0.astype(np.float64)[:n, :n].T))
            tolk = k
            assert np.array_equal(np.isnan(got), np.isnan(want)), "%s: NaN pattern (beta 0 read C?)" % fn
            return rel(np.nan_to_num(got), np.nan_to_num(want)), tol(dt, tolk) * 4
        elif nm in ("trmm", "trsm"):
            m, n = sz(), sz()
            ka = m if side == LEFT else n
            pa, _, Am, lda = wellcond(ka, max(1, ka + pad()))
            op = tri_of(Am, uplo, diag)
            op = op if trans == N else op.T
            pb, b0, Bm, ldb = mat(m, n)
            if nm == "trmm":
                pc, c0, _, ldc = mat(m, n)
                b.call(fn, b.h, side, uplo, trans, diag, I(m), I(n), A_(al), c_void_p(pa), I(lda), c_void_p(pb),
                       I(ldb), c_void_p(pc), I(ldc))
                got, want, tolk = b.get(pc, c0), _store(c0, al * (op @ Bm if side == LEFT else Bm @ op)), ka
            else:
                b.call(fn, b.h, side, uplo, trans, diag, I(m), I(n), A_(al), c_void_p(pa), I(lda), c_void_p(pb), I(ldb))
                if ka == 0 or m == 0 or n == 0:
                    X = Bm * al
                else:
                    X = al * (np.linalg.solve(op, Bm) if side == LEFT else np.linalg.solve(op.T, Bm.T).T)
                got, want, tolk = b.get(pb, b0), _store(b0, X), 4 * max(ka, 1) ** 2
        elif nm == "geam":
            m, n = sz(), sz()
            pa, _, Am, lda = mat(*((m, n) if ta == N else (n, m)))
            pb, _, Bm, ldb = mat(*((m, n) if tb == N else (n, m)), nan=(be == 0.0))
            pc, c0, _, ldc = mat(m, n)
            b.call(fn, b.h, ta, tb, I(m), I(n), A_(al), c_void_p(pa), I(lda), A_(be), c_void_p(pb), I(ldb),
                   c_void_p(pc), I(ldc))
            got = b.get(pc, c0)
            want = _store(c0, al * (Am if ta == N else Am.T) + be * (Bm if tb == N else Bm.T))
        else:  # dgmm
            m, n = sz(), sz()
            pa, _, Am, lda = mat(m, n)
            px, _, ix, xv, ix_ = vect(m if side == LEFT else n)
            pc, c0, _, ldc = mat(m, n)
            b.call(fn, b.h, side, I(m), I(n), c_void_p(pa), I(lda), c_void_p(px), I(ix_), c_void_p(pc), I(ldc))
            got = b.get(pc, c0)
            want = _store(c0, (xv[:, None] * Am) if side == LEFT else (Am * xv[None, :]))
        assert not np.isnan(got).any(), "%s: NaN in the output (beta 0 read the output?)" % fn
        return rel(got, want), tol(dt, tolk) * 4


# ---- random sweep of the complex level 2 / level 3 routines -------------------------------------------------------

CL2L3 = ("geru", "gerc", "hemv", "symv", "hbmv", "hpmv", "her", "her2", "syr", "syr2", "trmv", "tbmv", "tpmv", "trsv",
         "tbsv", "tpsv", "gbmv", "gemvStridedBatched", "gemvBatched", "hemm", "symm", "herk", "syrk", "her2k", "syr2k",
         "herkx", "syrkx", "trmm", "trsm", "trsmBatched", "geam", "dgmm", "amax")
NO_V2 = ("gemvStridedBatched", "gemvBatched", "herkx", "syrkx", "trsmBatched", "geam", "dgmm")


def herm_of(M, uplo):
    """the Hermitian matrix of M's triangle uplo (the diagonal's imaginary part ignored)"""
    T = np.triu(M, 1) if uplo == UPPER else np.tril(M, -1)
    return T + T.conj().T + np.diag(np.diag(M).real)


def opm(M, t):
    return M if t == N else (M.T if t == T else M.conj().T)


for seed in range(4 * len(CL2L3) * 2):
    @case
    def cl2l3_random_sweep(b, seed=seed):
        """one complex level 2 / 3 routine (or Icamax / Icamin) per seed with random sizes (some 0 or 1), operations
        (conjugate transposes too), leading dimensions, increments of either sign, alpha / beta (0, 1 or random;
        beta 0 with NaN in the output) and the 32- or 64-bit entry point; the whole output storage is compared"""
        r = np.random.default_rng(9000 + seed)
        L = len(CL2L3)
        nm = CL2L3[seed % L]
        dt = (np.complex64, np.complex128)[seed // L % 2]
        w64 = seed // (2 * L) % 2 == 1
        Pc, rt, real = CPX[dt]
        I = (lambda v: c_int64(v)) if w64 else (lambda v: v)
        fn = "cublas%s%s%s%s" % (Pc, nm, "" if nm in NO_V2 else "_v2", "_64" if w64 else "")
        sz = lambda: int(r.choice([0, 1, int(r.integers(2, 40)), int(r.integers(40, 150))], p=[.03, .07, .5, .4]))
        pad = lambda: int(r.choice([0, 0, 1, 3, 17]))
        inc = lambda: int(r.choice([1, 1, 2, -1, -3]))
        rsc = lambda: float(r.choice([0.0, 1.0, round(float(r.uniform(-2, 2)), 3)], p=[.1, .15, .75]))
        csc = lambda: complex(r.choice([0j, 1 + 0j, complex(round(float(r.uniform(-2, 2)), 3),
                                                            round(float(r.uniform(-2, 2)), 3))], p=[.1, .15, .75]))
        al, be = csc(), csc()
        C_ = lambda v: cptr(v, rt)[0]
        R_ = lambda v: ptr(v, rt)[0]
        uplo, diag, side = (int(r.integers(2)) for _ in range(3))
        trans, ta, tb = (int(r.integers(3)) for _ in range(3))
        tolk = 1

        def cst(shape):
            return (rng.standard_normal(shape) + 1j * rng.standard_normal(shape)).astype(dt)

        def mat(rows, cols, ld=None, nan=False):
            ld = max(1, rows + pad()) if ld is None else ld
            st = cst((max(cols, 1), ld))
            M = st.astype(np.complex128)[:cols, :rows].T
            if nan:
                st[:cols, :rows] = np.nan
                M = np.zeros_like(M)
            p, s0 = b.dev(st)
            return p, s0, M, ld

        def vect(n, nan=False, i=None):
            i = inc() if i is None else i
            x, ix = cstrided(n, i, dt)
            xv = x.astype(np.complex128)[ix]
            if nan:
                x[ix] = np.nan
                xv = np.zeros_like(xv)
            p, x0 = b.dev(x)
            return p, x0, ix, xv, i

        def vwant(x0, ix, v):
            w = x0.astype(np.complex128).copy()
            w[ix] = v
            return w

        def store(st, M):
            w = st.astype(np.complex128).copy()
            w[:M.shape[1], :M.shape[0]] = M.T
            return w

        def wellcond(n):
            M = cst((n, n)).astype(np.complex128) * (2.0 / max(n, 1)) + np.eye(n)
            return M

        def devp(ptrs_):
            return b.cu.alloc(np.array(ptrs_, np.uint64).tobytes())

        if nm in ("geru", "gerc"):
            m, n = sz(), sz()
            pa, a0, Am, lda = mat(m, n)
            px, _, _, xv, ix_ = vect(m)
            py, _, _, yv, iy_ = vect(n)
            b.call(fn, b.h, I(m), I(n), C_(al), c_void_p(px), I(ix_), c_void_p(py), I(iy_), c_void_p(pa), I(lda))
            yy = yv.conj() if nm == "gerc" else yv
            got, want = b.get(pa, a0), store(a0, Am + al * np.outer(xv, yy))
        elif nm in ("hemv", "symv", "hbmv", "hpmv"):
            n = sz()
            k = int(r.integers(0, max(1, n))) if nm == "hbmv" else n
            M = cst((n, n)).astype(np.complex128)
            if nm == "hbmv":
                M = banded(M, k, k)
            S = herm_of(M, uplo) if nm != "symv" else sym_of(M, uplo)
            if nm == "hbmv":
                lda = k + 1 + pad()
                st = tri_band_store(S, uplo, k, lda, dt).astype(dt)
            elif nm == "hpmv":
                st, lda = packed_store(S, uplo, dt), None
            else:
                lda = max(1, n + pad())
                st = cst((max(n, 1), lda))
                st[:n, :n] = M.T.astype(dt)  # the diagonal's imaginary part is not read (hemv)
            pa, _ = b.dev(st)
            px, _, _, xv, ix_ = vect(n)
            py, y0, iy, yv, iy_ = vect(n, nan=(be == 0))
            args = (b.h, uplo, I(n)) + ((I(k),) if nm == "hbmv" else ()) + (C_(al), c_void_p(pa)) + \
                (() if nm == "hpmv" else (I(lda),)) + (c_void_p(px), I(ix_), C_(be), c_void_p(py), I(iy_))
            b.call(fn, *args)
            got, want, tolk = b.get(py, y0), vwant(y0, iy, al * (S @ xv) + be * yv), n
        elif nm in ("her", "her2", "syr", "syr2"):
            n = sz()
            herm = nm.startswith("her")
            if nm == "her":
                al = rsc()
            pa, a0, Am, lda = mat(n, n)
            px, _, _, xv, ix_ = vect(n)
            two = nm.endswith("2")
            if two:
                py, _, _, yv, iy_ = vect(n)
            cv = (lambda v: v.conj()) if herm else (lambda v: v)
            upd = al * np.outer(xv, cv(yv if two else xv))
            if two:
                upd = upd + (np.conj(al) if herm else al) * np.outer(yv, cv(xv))
            mask = np.triu(np.ones((n, n), bool)) if uplo == UPPER else np.tril(np.ones((n, n), bool))
            W = np.where(mask, Am + upd, Am)
            if herm and al != 0 and n:
                W[np.arange(n), np.arange(n)] = W.diagonal().real
            args = (b.h, uplo, I(n), (R_ if nm == "her" else C_)(al), c_void_p(px), I(ix_)) + \
                ((c_void_p(py), I(iy_)) if two else ()) + (c_void_p(pa), I(lda))
            b.call(fn, *args)
            got, want = b.get(pa, a0), store(a0, W)
        elif nm in ("trmv", "tbmv", "tpmv", "trsv", "tbsv", "tpsv"):
            n = sz()
            kind = nm[:2]
            k = int(r.integers(0, max(1, n))) if kind == "tb" else n
            Tm = tri_of(wellcond(n), uplo, diag)
            if kind == "tb":
                Tm = banded(Tm, k, k)
                lda = k + 1 + pad()
                st = tri_band_store(Tm, uplo, k, lda, dt).astype(dt)
            elif kind == "tp":
                st, lda = packed_store(Tm, uplo, dt), None
            else:
                lda = max(1, n + pad())
                st = cst((max(n, 1), lda))
                st[:n, :n] = np.where(tri_of(np.ones((n, n)), uplo, 0) > 0, Tm, st[:n, :n].T).T.astype(dt)
                if diag == 1 and n:
                    st[np.arange(n), np.arange(n)] = 7 - 3j  # not read
            pa, _ = b.dev(st)
            px, x0, ix, xv, ix_ = vect(n)
            args = (b.h, uplo, trans, diag, I(n)) + ((I(k),) if kind == "tb" else ()) + (c_void_p(pa),) + \
                (() if kind == "tp" else (I(lda),)) + (c_void_p(px), I(ix_))
            b.call(fn, *args)
            op = opm(Tm, trans)
            sol = nm.endswith("sv")
            got = b.get(px, x0)
            want = vwant(x0, ix, (np.linalg.solve(op, xv) if n else xv) if sol else op @ xv)
            tolk = 4 * max(n, 1) ** 2 if sol else n
        elif nm == "gbmv":
            m, n = sz(), sz()
            kl, ku = int(r.integers(0, max(1, m))), int(r.integers(0, max(1, n)))
            Mb = banded(cst((max(m, 1), max(n, 1))).astype(np.complex128)[:m, :n], kl, ku)
            lda = kl + ku + 1 + pad()
            st = band_store(Mb, kl, ku, lda, dt).astype(dt)
            pa, _ = b.dev(st)
            rows, cols = (m, n) if trans == N else (n, m)
            px, _, _, xv, ix_ = vect(cols)
            py, y0, iy, yv, iy_ = vect(rows, nan=(be == 0 and m > 0 and n > 0))
            b.call(fn, b.h, trans, I(m), I(n), I(kl), I(ku), C_(al), c_void_p(pa), I(lda), c_void_p(px), I(ix_), C_(be),
                   c_void_p(py), I(iy_))
            # an empty matrix returns at once (reference BLAS), y not scaled
            yw = al * (opm(Mb, trans) @ xv) + be * yv if m and n else y0.astype(np.complex128)[iy]
            got, want, tolk = b.get(py, y0), vwant(y0, iy, yw), m + n
        elif nm in ("gemvStridedBatched", "gemvBatched"):
            m, n = sz(), sz()
            nb = int(r.integers(1, 4))
            rows, cols = (m, n) if trans == N else (n, m)
            lda = max(1, m + pad())
            xinc, yinc = inc(), inc()
            As, xs, ys = [], [], []
            for _ in range(nb):
                As.append(mat(m, n, lda))
                xs.append(vect(cols, i=xinc))
                ys.append(vect(rows, nan=(be == 0), i=yinc))
            if nm == "gemvBatched":
                pa, px, py = devp([a[0] for a in As]), devp([x[0] for x in xs]), devp([y[0] for y in ys])
                b.call(fn, b.h, trans, I(m), I(n), C_(al), c_void_p(pa), I(lda), c_void_p(px), I(xinc), C_(be),
                       c_void_p(py), I(yinc), I(nb))
            else:
                # one allocation per operand, the batch members sa / sx / sy elements apart
                sa = lda * max(n, 1) + 5
                sx, sy = len(xs[0][1]) + 2, len(ys[0][1]) + 3
                abuf, xbuf, ybuf = (np.zeros(s * nb, dt) for s in (sa, sx, sy))
                for q in range(nb):
                    abuf[q * sa:q * sa + As[q][1].size] = As[q][1].ravel()
                    xbuf[q * sx:q * sx + len(xs[q][1])] = xs[q][1]
                    ybuf[q * sy:q * sy + len(ys[q][1])] = ys[q][1]
                pa, _ = b.dev(abuf)
                px, _ = b.dev(xbuf)
                py, yb0 = b.dev(ybuf)
                b.call(fn, b.h, trans, I(m), I(n), C_(al), c_void_p(pa), I(lda), c_int64(sa), c_void_p(px), I(xinc),
                       c_int64(sx), C_(be), c_void_p(py), I(yinc), c_int64(sy), I(nb))
                gb = b.get(py, yb0)
            e = 0.0
            for q in range(nb):
                want = vwant(ys[q][1], ys[q][2], al * (opm(As[q][2], trans) @ xs[q][3]) + be * ys[q][3])
                got = b.get(ys[q][0], ys[q][1]) if nm == "gemvBatched" else gb[q * sy:q * sy + len(ys[q][1])]
                assert not np.isnan(got).any(), "%s: NaN in the output" % fn
                e = max(e, crel(got, want) if np.max(np.abs(want), initial=0) else float(np.max(np.abs(got - want), initial=0)))
            return e, ctol(dt, m + n) * 4
        elif nm in ("hemm", "symm"):
            m, n = sz(), sz()
            ka = m if side == LEFT else n
            pa, _, Am, lda = mat(ka, ka)
            S = herm_of(Am, uplo) if nm == "hemm" else sym_of(Am, uplo)
            pb, _, Bm, ldb = mat(m, n)
            pc, c0, Cm, ldc = mat(m, n, nan=(be == 0))
            b.call(fn, b.h, side, uplo, I(m), I(n), C_(al), c_void_p(pa), I(lda), c_void_p(pb), I(ldb), C_(be),
                   c_void_p(pc), I(ldc))
            prod = S @ Bm if side == LEFT else Bm @ S
            got, want, tolk = b.get(pc, c0), store(c0, al * prod + be * Cm), ka
        elif nm in ("herk", "syrk", "her2k", "syr2k", "herkx", "syrkx"):
            herm = nm.startswith("her")
            tr = int(r.choice([N, 2 if herm else T]))  # 2: conjugate transpose
            n, k = sz(), sz()
            if herm:
                be = rsc()
                if nm == "herk":
                    al = rsc()
            rr, cc = (n, k) if tr == N else (k, n)
            pa, _, Am, lda = mat(rr, cc)
            pb, _, Bm, ldb = mat(rr, cc)
            mask = (np.triu if uplo == UPPER else np.tril)(np.ones((n, n), bool))
            ldc = max(1, n + pad())
            Cs = cst((max(n, 1), ldc))
            if be == 0:
                Cs[:n, :n][mask.T] = np.nan
            Cm = np.nan_to_num(Cs.astype(np.complex128)[:n, :n].T)
            pc, c0 = b.dev(Cs)
            hc = (lambda X: X.conj().T) if herm else (lambda X: X.T)
            oA, oB = opm(Am, tr), opm(Bm, tr)
            if nm.endswith("k") and not nm.endswith("2k"):
                upd = al * (oA @ hc(oA))
                args = (b.h, uplo, tr, I(n), I(k), (R_ if herm else C_)(al), c_void_p(pa), I(lda))
            else:
                upd = al * (oA @ hc(oB))
                if nm.endswith("2k"):
                    upd = upd + (np.conj(al) if herm else al) * (oB @ hc(oA))
                args = (b.h, uplo, tr, I(n), I(k), C_(al), c_void_p(pa), I(lda), c_void_p(pb), I(ldb))
            b.call(fn, *(args + ((R_ if herm else C_)(be), c_void_p(pc), I(ldc))))
            got = b.get(pc, c0)
            if (k == 0 or al == 0) and be == 1:
                want = c0.astype(np.complex128)
            else:
                W = np.where(mask, upd + be * Cm, c0.astype(np.complex128)[:n, :n].T)
                if herm and n:
                    W[np.arange(n), np.arange(n)] = W.diagonal().real
                want = store(c0, W)
            assert np.array_equal(np.isnan(got), np.isnan(want)), "%s: NaN pattern (beta 0 read C?)" % fn
            return crel(np.nan_to_num(got), np.nan_to_num(want)), ctol(dt, k) * 4
        elif nm in ("trmm", "trsm", "trsmBatched"):
            m, n = sz(), sz()
            ka = m if side == LEFT else n
            Tm = tri_of(wellcond(ka), uplo, diag)
            lda = max(1, ka + pad())
            st = cst((max(ka, 1), lda))
            st[:ka, :ka] = np.where(tri_of(np.ones((ka, ka)), uplo, 0) > 0, Tm, st[:ka, :ka].T).T.astype(dt)
            if diag == 1 and ka:
                st[np.arange(ka), np.arange(ka)] = 7 - 3j  # not read
            pa, _ = b.dev(st)
            op = opm(Tm, trans)
            if nm == "trmm":
                pb, b0, Bm, ldb = mat(m, n)
                inplace = bool(r.integers(2))
                if inplace:
                    pc, c0, ldc = pb, b0, ldb
                else:
                    pc, c0, _, ldc = mat(m, n)
                b.call(fn, b.h, side, uplo, trans, diag, I(m), I(n), C_(al), c_void_p(pa), I(lda), c_void_p(pb), I(ldb),
                       c_void_p(pc), I(ldc))
                got, want, tolk = b.get(pc, c0), store(c0, al * (op @ Bm if side == LEFT else Bm @ op)), ka
            else:
                nb = int(r.integers(1, 4)) if nm == "trsmBatched" else 1
                Bs = [mat(m, n) for _ in range(nb)]
                ldb = Bs[0][3]
                Bs = [Bs[0]] + [mat(m, n, ldb) for _ in range(nb - 1)]
                if nm == "trsmBatched":
                    b.call(fn, b.h, side, uplo, trans, diag, I(m), I(n), C_(al), c_void_p(devp([pa] * nb)), I(lda),
                           c_void_p(devp([x[0] for x in Bs])), I(ldb), I(nb))
                else:
                    b.call(fn, b.h, side, uplo, trans, diag, I(m), I(n), C_(al), c_void_p(pa), I(lda), c_void_p(Bs[0][0]),
                           I(ldb))
                e = 0.0
                for pb, b0, Bm, _ in Bs:
                    if ka == 0 or m == 0 or n == 0:
                        X = Bm * al
                    else:
                        X = al * (np.linalg.solve(op, Bm) if side == LEFT else np.linalg.solve(op.T, Bm.T).T)
                    got, want = b.get(pb, b0), store(b0, X)
                    assert not np.isnan(got).any(), "%s: NaN in the output" % fn
                    e = max(e, crel(got, want) if np.max(np.abs(want), initial=0) else float(np.max(np.abs(got - want), initial=0)))
                return e, ctol(dt, 4 * max(ka, 1) ** 2) * 4
        elif nm == "geam":
            m, n = sz(), sz()
            pa, _, Am, lda = mat(*((m, n) if ta == N else (n, m)))
            pb, _, Bm, ldb = mat(*((m, n) if tb == N else (n, m)), nan=(be == 0))
            pc, c0, _, ldc = mat(m, n)
            b.call(fn, b.h, ta, tb, I(m), I(n), C_(al), c_void_p(pa), I(lda), C_(be), c_void_p(pb), I(ldb), c_void_p(pc),
                   I(ldc))
            got, want = b.get(pc, c0), store(c0, al * opm(Am, ta) + be * opm(Bm, tb))
        elif nm == "dgmm":
            m, n = sz(), sz()
            pa, _, Am, lda = mat(m, n)
            px, _, _, xv, ix_ = vect(m if side == LEFT else n)
            pc, c0, _, ldc = mat(m, n)
            b.call(fn, b.h, side, I(m), I(n), c_void_p(pa), I(lda), c_void_p(px), I(ix_), c_void_p(pc), I(ldc))
            got = b.get(pc, c0)
            want = store(c0, (xv[:, None] * Am) if side == LEFT else (Am * xv[None, :]))
        else:  # Icamax / Icamin
            n = sz() + int(r.integers(0, 3000)) * int(r.integers(2))
            i = int(r.choice([1, 2, 3]))
            x, ix = cstrided(n, i, dt)
            if n > 3:  # ties: the first index
                x[ix[n // 3]] = x[ix[n // 2]] = 9 + 9j
                x[ix[n // 4]] = x[ix[2 * n // 3]] = 1e-6
            px, _ = b.dev(x)
            mn = seed // (4 * L) % 2 == 1
            fn = "cublasI%sam%s_v2%s" % (Pc.lower(), "in" if mn else "ax", "_64" if w64 else "")
            res = (c_int64 if w64 else ctypes.c_int)()
            b.call(fn, b.h, I(n), c_void_p(px), I(i), ctypes.byref(res))
            v = np.abs(x[ix].real) + np.abs(x[ix].imag) if n else np.array([])
            want = 0 if n == 0 else 1 + int(np.argmin(v) if mn else np.argmax(v))
            return float(res.value != want), 0.5
        assert not np.isnan(got).any(), "%s: NaN in the output (beta 0 read the output?)" % fn
        if not np.max(np.abs(want), initial=0):
            return float(np.max(np.abs(got - want), initial=0)), ctol(dt)
        return crel(got, want), ctol(dt, tolk) * 4


# ---- packed rank updates, complex rot / rotg ------------------------------------------------------------------------

for seed in range(24):
    @case
    def packed_rank_updates(b, seed=seed):
        """spr / spr2 (real) and hpr / hpr2 (complex) on random sizes, both triangles, increments of either sign:
        the packed triangle updated (hpr: its diagonal real), nothing written past it"""
        r = np.random.default_rng(12000 + seed)
        dt = (np.float32, np.float64, np.complex64, np.complex128)[seed % 4]
        cplx = seed % 4 >= 2
        two = seed // 4 % 2 == 1
        uplo = int(seed // 8 % 2)
        n = int(r.choice([0, 1, int(r.integers(2, 40)), int(r.integers(40, 130))], p=[.05, .1, .45, .4]))
        incx, incy = int(r.choice([1, 2, -1, -3])), int(r.choice([1, 2, -1, -3]))
        M = rng.standard_normal((n, n)) + (1j * rng.standard_normal((n, n)) if cplx else 0)
        S = (herm_of(M, uplo) if cplx else sym_of(M, uplo))
        ap = packed_store(S, uplo, dt)
        if cplx and n:  # the diagonal's imaginary part is not read
            k = 0
            for j in range(n):
                d = j if uplo == UPPER else 0
                ap[k + d] = ap[k + d].real + 0.375j
                k += j + 1 if uplo == UPPER else n - j
        pad = np.concatenate([ap, np.full(3, 5.0, dt)])
        pa, a0 = b.dev(pad)
        if cplx:
            x, ix = cstrided(n, incx, dt)
            y, iy = cstrided(n, incy, dt)
        else:
            x, ix = strided(n, incx, dt)
            y, iy = strided(n, incy, dt)
        px, _ = b.dev(x)
        py, _ = b.dev(y)
        xv, yv = x.astype(np.complex128)[ix], y.astype(np.complex128)[iy]
        Pn = CPX[dt][0] if cplx else P(dt)
        rt = CPX[dt][1] if cplx else ctype(dt)
        al = complex(0.75, -0.5) if (cplx and two) else 0.75
        apv = cptr(al, rt)[0] if (cplx and two) else ptr(al, rt)[0]
        nm = ("hpr" if cplx else "spr") + ("2" if two else "")
        args = (b.h, uplo, n, apv, c_void_p(px), incx) + ((c_void_p(py), incy) if two else ()) + (c_void_p(pa),)
        b.call("cublas%s%s_v2" % (Pn, nm), *args)
        cv = np.conj if cplx else (lambda v: v)
        upd = al * np.outer(xv, cv(yv if two else xv))
        if two:
            upd = upd + (np.conj(al) if cplx else al) * np.outer(yv, cv(xv))
        W = S + upd
        if cplx and n:
            W[np.arange(n), np.arange(n)] = W.diagonal().real
        want = np.concatenate([packed_store(W, uplo, np.complex128), np.full(3, 5.0)])
        got = b.get(pa, a0).astype(np.complex128)
        return crel(got, want) if n else float(np.max(np.abs(got - want))), (ctol(dt, n) if cplx else tol(dt, n)) * 4


def crotg_ref(a, b):
    """reference BLAS crotg: (c, s, r)"""
    if abs(a) == 0:
        return 0.0, 1 + 0j, b
    scale = abs(a) + abs(b)
    norm = scale * np.sqrt(abs(a / scale) ** 2 + abs(b / scale) ** 2)
    alpha = a / abs(a)
    return abs(a) / norm, alpha * np.conj(b) / norm, alpha * norm


for dt in (np.complex64, np.complex128):
    @case
    def complex_rot_rotg(b, dt=dt):
        """Crot / Zrot with a complex sine (increments of either sign, host and device scalars) and Crotg / Zrotg
        (a = 0 too, host and device pointer modes)"""
        Pc, rt, real = CPX[dt]
        e = 0.0
        for n, incx, incy, mode in ((1, 1, 1, 0), (300, 2, -3, 0), (517, -1, 1, 1)):
            x, ix = cstrided(n, incx, dt)
            y, iy = cstrided(n, incy, dt)
            px, x0 = b.dev(x)
            py, y0 = b.dev(y)
            c, s = 0.6, complex(0.48, -0.64)
            if mode:
                pcv = b.cu.alloc(np.array([c], real).tobytes())
                psv = b.cu.alloc(np.array([s], dt).tobytes())
                b.set_pointer_mode(1)
                try:
                    b.call("cublas%srot_v2" % Pc, b.h, n, c_void_p(px), incx, c_void_p(py), incy, c_void_p(pcv),
                           c_void_p(psv))
                finally:
                    b.set_pointer_mode(0)
            else:
                b.call("cublas%srot_v2" % Pc, b.h, n, c_void_p(px), incx, c_void_p(py), incy, ptr(c, rt)[0],
                       cptr(s, rt)[0])
            xv, yv = x0.astype(np.complex128)[ix], y0.astype(np.complex128)[iy]
            wx, wy = x0.astype(np.complex128).copy(), y0.astype(np.complex128).copy()
            wx[ix] = c * xv + s * yv
            wy[iy] = c * yv - np.conj(s) * xv
            e = max(e, crel(b.get(px, x0), wx), crel(b.get(py, y0), wy))
        for a, bb in ((3 - 4j, 1 + 2j), (0j, 2 - 1j), (1e-3 + 2j, -5 + 0.5j), (2 + 0j, 0j)):
            cw, sw, rw = crotg_ref(complex(dt(a)), complex(dt(bb)))
            for mode in (0, 1):
                if mode:
                    pa_, pb_ = b.cu.alloc(np.array([a], dt).tobytes()), b.cu.alloc(np.array([bb], dt).tobytes())
                    pc_, ps_ = b.cu.alloc(np.zeros(1, real).tobytes()), b.cu.alloc(np.zeros(1, dt).tobytes())
                    b.set_pointer_mode(1)
                    try:
                        b.call("cublas%srotg_v2" % Pc, b.h, c_void_p(pa_), c_void_p(pb_), c_void_p(pc_), c_void_p(ps_))
                    finally:
                        b.set_pointer_mode(0)
                    r_ = b.get(pa_, np.zeros(1, dt))[0]
                    c_ = b.get(pc_, np.zeros(1, real))[0]
                    s_ = b.get(ps_, np.zeros(1, dt))[0]
                else:
                    av, bv = (rt * 2)(a.real, a.imag), (rt * 2)(bb.real, bb.imag)
                    cvv, svv = rt(), (rt * 2)()
                    b.call("cublas%srotg_v2" % Pc, b.h, ctypes.byref(av), ctypes.byref(bv), ctypes.byref(cvv),
                           ctypes.byref(svv))
                    r_, c_, s_ = complex(av[0], av[1]), cvv.value, complex(svv[0], svv[1])
                e = max(e, abs(r_ - rw) / max(abs(rw), 1e-30), abs(c_ - cw), abs(s_ - sw))
                # the rotation zeroes b
                assert abs(-np.conj(s_) * a + c_ * bb) <= 1e-5 * max(abs(a), abs(bb)), ("rotg", a, bb)
        return e, ctol(dt, 4)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    b = Blas(a.lib)
    npass = nfail = 0
    for i, f in enumerate(CASES):
        d = f.__defaults__ or ()
        label = "%s%s" % (f.__name__, tuple(x.__name__ if isinstance(x, type) else x for x in d if x is not None))
        if a.k and a.k not in label:
            continue
        try:
            err, t = f(b)
            good = err <= t
            msg = "rel %.3g (tol %.3g)" % (err, t)
        except Exception as e:  # noqa: BLE001
            good, msg = False, "".join(traceback.format_exception_only(type(e), e)).strip()
        npass += good
        nfail += not good
        if a.v or not good:
            print("%-5s %s  %s" % ("PASS" if good else "FAIL", label, msg), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


main()
