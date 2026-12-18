#!/usr/bin/env python3
"""The rest of ZLUDA's cuBLAS API (src/blas/more.rs, src/blas/xt.rs) against numpy: cublasXt's level-3 routines on
host and device memory (gemm, symm, syrk, syr2k, syrkx, trsm, trmm, spmm; hemm, herk, her2k, herkx) and its
handle settings, the mixed-precision gemv batches (HSH, HSS, TST, TSS, strided and pointer arrays), the _64 Ex
routines and grouped gemms, RotgEx / RotmEx / RotmgEx against the typed routines, the emulation settings of cuBLAS
and cuSOLVER, the logger callback and cublasXerbla.

  test_blas_more.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_blas_extra import Blas, bf16_bits, bf16_val  # noqa: E402

c_int, c_void_p, c_int64, c_size_t, c_float, c_double = (ctypes.c_int, ctypes.c_void_p, ctypes.c_int64,
                                                         ctypes.c_size_t, ctypes.c_float, ctypes.c_double)
INVALID = 7
R16F, R32F, R64F, C32F, C64F, R16BF = 2, 0, 1, 4, 5, 14
rng = np.random.default_rng(4321)
CASES = []
TYPES = (("S", np.float32, 1e-5), ("D", np.float64, 1e-12), ("C", np.complex64, 1e-5), ("Z", np.complex128, 1e-12))


REST8 = [c_void_p, c_void_p, c_size_t, c_void_p, c_size_t, c_void_p, c_void_p, c_size_t]


def rel(got, want):
    got, want = np.asarray(got, np.complex128), np.asarray(want, np.complex128)
    return float(np.max(np.abs(got - want)) / max(np.max(np.abs(want)), 1e-30))


def case(f):
    CASES.append(f)
    return f


def rnd(shape, dt):
    a = rng.standard_normal(shape)
    if np.issubdtype(dt, np.complexfloating):
        a = a + 1j * rng.standard_normal(shape)
    return a.astype(dt)


def scal(v, dt):
    """a host scalar of dt, kept alive by the caller"""
    return np.array([v], dt)


def hp(a):
    return a.ctypes.data_as(c_void_p)


def stored(rows, cols, ld, dt):
    """a column-major rows x cols matrix in an ld x cols buffer (Fortran order), and the buffer"""
    buf = rnd((ld, cols), dt)
    return np.asfortranarray(buf)


def view(buf, rows):
    return buf[:rows, :]


def opm(M, t):
    return M if t == 0 else (M.T if t == 1 else M.conj().T)


def real_dt(dt):
    return np.float32 if dt in (np.float32, np.complex64) else np.float64


@case
def xt_level3(b):
    """cublasXt level-3 routines on host memory (and one gemm on device memory) against numpy"""
    l = b.l
    xh = c_void_p()
    b.ok(l.cublasXtCreate(ctypes.byref(xh)), "XtCreate")
    ids = (c_int * 1)(0)
    b.ok(l.cublasXtDeviceSelect(xh, 1, ids), "XtDeviceSelect")
    err = 0.0
    for p, dt, tol in TYPES:
        cx = np.issubdtype(dt, np.complexfloating)
        al, be = (scal(1.5 - 0.5j, dt), scal(-0.75 + 0.25j, dt)) if cx else (scal(1.5, dt), scal(-0.75, dt))
        a_, b_ = al[0], be[0]
        for ta, tb in ((0, 0), (1, 0), (0, 2 if cx else 1)):
            m, n, k = 37, 29, 23
            ar, ac = (m, k) if ta == 0 else (k, m)
            br, bc = (k, n) if tb == 0 else (n, k)
            A, B, C = stored(ar, ac, ar + 3, dt), stored(br, bc, br + 1, dt), stored(m, n, m + 2, dt)
            want = a_ * opm(view(A, ar), ta) @ opm(view(B, br), tb) + b_ * view(C, m)
            f = getattr(l, "cublasXt%sgemm" % p)
            f.argtypes = [c_void_p, c_int, c_int, c_size_t, c_size_t, c_size_t] + REST8
            b.ok(f(xh, ta, tb, m, n, k, hp(al), hp(A), A.shape[0], hp(B), B.shape[0], hp(be), hp(C), C.shape[0]),
                 "Xtgemm")
            err = max(err, rel(view(C, m), want) / tol / np.sqrt(k))
        # symm / spmm, both sides and triangles
        for side in (0, 1):
            for uplo in (0, 1):
                m, n = 21, 17
                ka = m if side == 0 else n
                S = rnd((ka, ka), dt)
                S = np.tril(S) + np.tril(S, -1).T
                Aful = np.asfortranarray(S if uplo == 0 else S.T)
                B, C = stored(m, n, m, dt), stored(m, n, m + 1, dt)
                C2 = C.copy(order="F")
                want = a_ * (S @ view(B, m) if side == 0 else view(B, m) @ S) + b_ * view(C, m)
                f = getattr(l, "cublasXt%ssymm" % p)
                f.argtypes = [c_void_p, c_int, c_int, c_size_t, c_size_t] + REST8
                b.ok(f(xh, side, uplo, m, n, hp(al), hp(Aful), ka, hp(B), m, hp(be), hp(C), C.shape[0]), "Xtsymm")
                err = max(err, rel(view(C, m), want) / tol / np.sqrt(ka))
                # packed: column-major triangle
                if uplo == 0:
                    ap = np.concatenate([S[j:, j] for j in range(ka)]).astype(dt)
                else:
                    ap = np.concatenate([S[:j + 1, j] for j in range(ka)]).astype(dt)
                f = getattr(l, "cublasXt%sspmm" % p)
                f.argtypes = [c_void_p, c_int, c_int, c_size_t, c_size_t, c_void_p, c_void_p, c_void_p, c_size_t,
                              c_void_p, c_void_p, c_size_t]
                b.ok(f(xh, side, uplo, m, n, hp(al), hp(ap), hp(B), m, hp(be), hp(C2), C2.shape[0]), "Xtspmm")
                err = max(err, rel(view(C2, m), want) / tol / np.sqrt(ka))
        # syrk / syr2k / syrkx (the uplo triangle of C)
        for uplo in (0, 1):
            for t in (0, 1):
                n, k = 19, 13
                ar, ac = (n, k) if t == 0 else (k, n)
                A, B2, C = stored(ar, ac, ar, dt), stored(ar, ac, ar + 2, dt), stored(n, n, n + 1, dt)
                tri = np.tril if uplo == 0 else np.triu
                for name in ("syrk", "syr2k", "syrkx"):
                    Cc = C.copy(order="F")
                    oa, ob = opm(view(A, ar), t), opm(view(B2, ar), t)
                    if name == "syrk":
                        want = a_ * oa @ oa.T + b_ * view(Cc, n)
                    elif name == "syr2k":
                        want = a_ * (oa @ ob.T + ob @ oa.T) + b_ * view(Cc, n)
                    else:
                        want = a_ * oa @ ob.T + b_ * view(Cc, n)
                    f = getattr(l, "cublasXt%s%s" % (p, name))
                    if name == "syrk":
                        f.argtypes = [c_void_p, c_int, c_int, c_size_t, c_size_t, c_void_p, c_void_p, c_size_t,
                                      c_void_p, c_void_p, c_size_t]
                        b.ok(f(xh, uplo, t, n, k, hp(al), hp(A), A.shape[0], hp(be), hp(Cc), Cc.shape[0]), name)
                    else:
                        f.argtypes = [c_void_p, c_int, c_int, c_size_t, c_size_t] + REST8
                        b.ok(f(xh, uplo, t, n, k, hp(al), hp(A), A.shape[0], hp(B2), B2.shape[0], hp(be), hp(Cc),
                               Cc.shape[0]), name)
                    err = max(err, rel(tri(view(Cc, n)), tri(want)) / tol / np.sqrt(k))
        # trsm / trmm
        for side in (0, 1):
            for uplo in (0, 1):
                m, n = 18, 14
                ka = m if side == 0 else n
                T = (rnd((ka, ka), dt) * 0.1 + 3 * np.eye(ka)).astype(dt)
                Tt = np.tril(T) if uplo == 0 else np.triu(T)
                A = np.asfortranarray(T)
                Bm = stored(m, n, m + 1, dt)
                B0 = view(Bm, m).copy()
                f = getattr(l, "cublasXt%strsm" % p)
                f.argtypes = [c_void_p, c_int, c_int, c_int, c_int, c_size_t, c_size_t, c_void_p, c_void_p, c_size_t,
                              c_void_p, c_size_t]
                b.ok(f(xh, side, uplo, 0, 0, m, n, hp(al), hp(A), ka, hp(Bm), Bm.shape[0]), "Xttrsm")
                X = view(Bm, m)
                got = Tt @ X if side == 0 else X @ Tt
                err = max(err, rel(got, a_ * B0) / tol / 10)
                Cm = stored(m, n, m, dt)
                f = getattr(l, "cublasXt%strmm" % p)
                f.argtypes = [c_void_p, c_int, c_int, c_int, c_int, c_size_t, c_size_t, c_void_p, c_void_p, c_size_t,
                              c_void_p, c_size_t, c_void_p, c_size_t]
                Bc = np.asfortranarray(B0)
                b.ok(f(xh, side, uplo, 0, 0, m, n, hp(al), hp(A), ka, hp(Bc), m, hp(Cm), m), "Xttrmm")
                want = a_ * (Tt @ B0 if side == 0 else B0 @ Tt)
                err = max(err, rel(Cm, want) / tol / np.sqrt(ka))
        if cx:
            rt = real_dt(dt)
            ra, rb = scal(0.5, rt), scal(1.25, rt)
            n, k = 16, 11
            for uplo in (0, 1):
                tri = np.tril if uplo == 0 else np.triu
                for t in (0, 2):
                    ar, ac = (n, k) if t == 0 else (k, n)
                    A, B2 = stored(ar, ac, ar, dt), stored(ar, ac, ar, dt)
                    C = rnd((n, n), dt)
                    C = np.asfortranarray(C + C.conj().T)
                    oa, ob = opm(A, t), opm(B2, t)
                    for name in ("herk", "her2k", "herkx"):
                        Cc = C.copy(order="F")
                        f = getattr(l, "cublasXt%s%s" % (p, name))
                        if name == "herk":
                            want = ra[0] * oa @ oa.conj().T + rb[0] * C
                            f.argtypes = [c_void_p, c_int, c_int, c_size_t, c_size_t, c_void_p, c_void_p, c_size_t,
                                          c_void_p, c_void_p, c_size_t]
                            b.ok(f(xh, uplo, t, n, k, hp(ra), hp(A), ar, hp(rb), hp(Cc), n), name)
                        else:
                            if name == "her2k":
                                want = a_ * oa @ ob.conj().T + np.conj(a_) * ob @ oa.conj().T + rb[0] * C
                            else:
                                want = a_ * oa @ ob.conj().T + rb[0] * C
                            f.argtypes = [c_void_p, c_int, c_int, c_size_t, c_size_t] + REST8
                            b.ok(f(xh, uplo, t, n, k, hp(al), hp(A), ar, hp(B2), ar, hp(rb), hp(Cc), n), name)
                        # the diagonal's imaginary parts are not compared (zero in exact arithmetic)
                        got, w = tri(Cc), tri(want)
                        np.fill_diagonal(got, got.diagonal().real)
                        np.fill_diagonal(w, w.diagonal().real)
                        err = max(err, rel(got, w) / tol / np.sqrt(k))
                for side in (0, 1):
                    m2, n2 = 12, 9
                    ka = m2 if side == 0 else n2
                    H = rnd((ka, ka), dt)
                    H = (np.tril(H, -1) + np.tril(H, -1).conj().T + np.diag(rng.standard_normal(ka))).astype(dt)
                    A = np.asfortranarray(H)
                    Bm, Cm = stored(m2, n2, m2, dt), stored(m2, n2, m2, dt)
                    want = a_ * (H @ Bm if side == 0 else Bm @ H) + b_ * Cm
                    f = getattr(l, "cublasXt%shemm" % p)
                    f.argtypes = [c_void_p, c_int, c_int, c_size_t, c_size_t] + REST8
                    b.ok(f(xh, side, uplo, m2, n2, hp(al), hp(A), ka, hp(Bm), m2, hp(be), hp(Cm), m2), "Xthemm")
                    err = max(err, rel(Cm, want) / tol / np.sqrt(ka))
    # operands in device memory: used in place
    m = n = k = 24
    A, B, C = rnd((m, k), np.float32), rnd((k, n), np.float32), rnd((m, n), np.float32)
    pa, _ = b.dev(np.asfortranarray(A).ravel(order="F"))
    pb, _ = b.dev(np.asfortranarray(B).ravel(order="F"))
    pc, cbuf = b.dev(np.asfortranarray(C).ravel(order="F"))
    al, be = scal(1.0, np.float32), scal(0.5, np.float32)
    f = l.cublasXtSgemm
    b.ok(f(xh, 0, 0, m, n, k, hp(al), c_void_p(pa), m, c_void_p(pb), k, hp(be), c_void_p(pc), m), "Xtgemm device")
    got = b.get(pc, cbuf).reshape(n, m).T
    err = max(err, rel(got, A @ B + 0.5 * C) / 1e-5 / np.sqrt(k))
    b.ok(l.cublasXtDestroy(xh), "XtDestroy")
    return err, 30.0


@case
def xt_settings(b):
    """cublasXt handle settings, device selection and board queries"""
    l = b.l
    xh = c_void_p()
    b.ok(l.cublasXtCreate(ctypes.byref(xh)), "XtCreate")
    bad = 0
    v = c_int()
    b.ok(l.cublasXtMaxBoards(ctypes.byref(v)), "MaxBoards")
    bad += v.value != 1
    ids = (c_int * 2)(0, 1)
    b.ok(l.cublasXtGetNumBoards(1, ids, ctypes.byref(v)), "GetNumBoards")
    bad += v.value != 1
    bad += l.cublasXtDeviceSelect(xh, 2, ids) != INVALID
    b.ok(l.cublasXtDeviceSelect(xh, 1, ids), "DeviceSelect")
    b.ok(l.cublasXtSetBlockDim(xh, 2048), "SetBlockDim")
    b.ok(l.cublasXtGetBlockDim(xh, ctypes.byref(v)), "GetBlockDim")
    bad += v.value != 2048
    bad += l.cublasXtSetBlockDim(xh, 0) != INVALID
    b.ok(l.cublasXtSetPinningMemMode(xh, 1), "SetPinning")
    b.ok(l.cublasXtGetPinningMemMode(xh, ctypes.byref(v)), "GetPinning")
    bad += v.value != 1
    l.cublasXtSetCpuRatio.argtypes = [c_void_p, c_int, c_int, c_float]
    b.ok(l.cublasXtSetCpuRatio(xh, 0, 0, 0.25), "SetCpuRatio")
    bad += l.cublasXtSetCpuRatio(xh, 0, 0, 1.5) != INVALID
    b.ok(l.cublasXtSetCpuRoutine(xh, 0, 1, None), "SetCpuRoutine")
    b.ok(l.cublasXtDestroy(xh), "XtDestroy")
    return float(bad), 0.0


def f16_round(x):
    return np.asarray(x, np.float32).astype(np.float16)


@case
def gemv_mixed(b):
    """HSH / HSS / TST / TSS gemv batches (strided and pointer arrays) against numpy in f32"""
    l = b.l
    err = 0.0
    for kind in ("HSH", "HSS", "TST", "TSS"):
        half = kind[0] == "H"
        yhalf = kind[2] != "S"
        for t in (0, 1):
            for incx, incy in ((1, 1), (2, 3)):
                m, n, batch = 45, 31, 3
                lda = m + 5
                rows, inner = (m, n) if t == 0 else (n, m)
                A = rng.standard_normal((batch, n, lda)).astype(np.float32)  # column-major: [col][row]
                X = rng.standard_normal((batch, inner * incx)).astype(np.float32)
                Y = rng.standard_normal((batch, rows * incy)).astype(np.float32)
                if half:
                    enc = lambda v: f16_round(v).view(np.uint16)  # noqa: E731
                    dec = lambda u: u.view(np.float16).astype(np.float32)  # noqa: E731
                else:
                    enc = lambda v: bf16_bits(v)  # noqa: E731
                    dec = lambda u: bf16_val(u)  # noqa: E731
                Ab, Xb = enc(A), enc(X)
                Yb = enc(Y) if yhalf else Y.copy()
                Ad, Xd = dec(Ab), dec(Xb)
                Yd = dec(Yb) if yhalf else Yb
                alpha, beta = np.array([1.25], np.float32), np.array([-0.5], np.float32)
                want = []
                for j in range(batch):
                    Am = Ad[j].T[:m, :]  # m x n
                    op = Am if t == 0 else Am.T
                    x = Xd[j][::incx][:inner]
                    y = Yd[j][::incy][:rows]
                    want.append(alpha[0] * (op.astype(np.float64) @ x) + beta[0] * y)
                for strided in (True, False):
                    pa, _ = b.dev(Ab)
                    px, _ = b.dev(Xb)
                    py, ybuf = b.dev(Yb)
                    es_a, es_x, es_y = Ab[0].nbytes, Xb[0].nbytes, Yb[0].nbytes
                    if strided:
                        f = getattr(l, "cublas%sgemvStridedBatched" % kind)
                        f.argtypes = [c_void_p, c_int, c_int, c_int, c_void_p, c_void_p, c_int, c_int64, c_void_p,
                                      c_int, c_int64, c_void_p, c_void_p, c_int, c_int64, c_int]
                        b.ok(f(b.h, t, m, n, hp(alpha), c_void_p(pa), lda, n * lda, c_void_p(px), incx, inner * incx,
                               hp(beta), c_void_p(py), incy, rows * incy, batch), kind + " strided")
                    else:
                        arrs = [b.dev(np.array([base + j * es for j in range(batch)], np.uint64))[0]
                                for base, es in ((pa, es_a), (px, es_x), (py, es_y))]
                        f = getattr(l, "cublas%sgemvBatched_64" % kind)
                        f.argtypes = [c_void_p, c_int, c_int64, c_int64, c_void_p, c_void_p, c_int64, c_void_p,
                                      c_int64, c_void_p, c_void_p, c_int64, c_int64]
                        b.ok(f(b.h, t, m, n, hp(alpha), c_void_p(arrs[0]), lda, c_void_p(arrs[1]), incx, hp(beta),
                               c_void_p(arrs[2]), incy, batch), kind + " batched")
                    out = b.get(py, ybuf)
                    for j in range(batch):
                        got = (dec(out[j]) if yhalf else out[j])[::incy][:rows]
                        tol = (1e-2 if half else 2e-2) if yhalf else 1e-4
                        err = max(err, rel(got, want[j]) / tol)
                        # the gaps between y's elements are untouched
                        if incy > 1:
                            gaps = np.delete(out[j], np.arange(0, rows * incy, incy))
                            err = max(err, 0.0 if np.array_equal(gaps, np.delete(Yb[j], np.arange(0, rows * incy, incy)))
                                      else 1e9)
    return err, 1.0


@case
def ex_64(b):
    """the Ex _64 routines against their 32-bit forms, IamaxEx_64's 64-bit result, SgemmGroupedBatched_64"""
    l = b.l
    err = 0.0
    n = 1000
    x, y = rng.standard_normal(n), rng.standard_normal(n)
    px, _ = b.dev(x)
    py, ybuf = b.dev(y)
    r = np.zeros(1)
    l.cublasDotEx_64.argtypes = [c_void_p, c_int64, c_void_p, c_int, c_int64, c_void_p, c_int, c_int64, c_void_p, c_int,
                                 c_int]
    b.ok(l.cublasDotEx_64(b.h, n, c_void_p(px), R64F, 1, c_void_p(py), R64F, 1, hp(r), R64F, R64F), "DotEx_64")
    err = max(err, abs(r[0] - x @ y) / abs(x @ y) / 1e-12)
    l.cublasNrm2Ex_64.argtypes = [c_void_p, c_int64, c_void_p, c_int, c_int64, c_void_p, c_int, c_int]
    b.ok(l.cublasNrm2Ex_64(b.h, n, c_void_p(px), R64F, 1, hp(r), R64F, R64F), "Nrm2Ex_64")
    err = max(err, abs(r[0] - np.linalg.norm(x)) / np.linalg.norm(x) / 1e-12)
    i64 = np.zeros(1, np.int64)
    l.cublasIamaxEx_64.argtypes = [c_void_p, c_int64, c_void_p, c_int, c_int64, c_void_p]
    b.ok(l.cublasIamaxEx_64(b.h, n, c_void_p(px), R64F, 1, hp(i64)), "IamaxEx_64")
    err = max(err, 0.0 if i64[0] == np.argmax(np.abs(x)) + 1 else 1e9)
    l.cublasIaminEx_64.argtypes = l.cublasIamaxEx_64.argtypes
    b.ok(l.cublasIaminEx_64(b.h, n, c_void_p(px), R64F, 1, hp(i64)), "IaminEx_64")
    err = max(err, 0.0 if i64[0] == np.argmin(np.abs(x)) + 1 else 1e9)
    al = np.array([0.5])
    l.cublasAxpyEx_64.argtypes = [c_void_p, c_int64, c_void_p, c_int, c_void_p, c_int, c_int64, c_void_p, c_int, c_int64,
                                  c_int]
    b.ok(l.cublasAxpyEx_64(b.h, n, hp(al), R64F, c_void_p(px), R64F, 1, c_void_p(py), R64F, 1, R64F), "AxpyEx_64")
    err = max(err, rel(b.get(py, ybuf), 0.5 * x + y) / 1e-12)
    # grouped: two groups of 2 and 1 problems
    groups = [(0, 0, 9, 7, 5, 2), (1, 0, 6, 8, 4, 1)]
    ta = np.array([g[0] for g in groups], np.int32)
    tb = np.array([g[1] for g in groups], np.int32)
    ms = np.array([g[2] for g in groups], np.int64)
    ns = np.array([g[3] for g in groups], np.int64)
    ks = np.array([g[4] for g in groups], np.int64)
    sizes = np.array([g[5] for g in groups], np.int64)
    lda = np.array([g[2] if g[0] == 0 else g[4] for g in groups], np.int64)
    ldb = ks.copy()
    ldc = ms.copy()
    alphas, betas = np.array([1.0, -2.0], np.float32), np.array([0.5, 0.0], np.float32)
    As, Bs, Cs, keep, wants = [], [], [], [], []
    for gi, (t_a, t_b, m, nn, k, cnt) in enumerate(groups):
        for _ in range(cnt):
            A = rng.standard_normal((m, k) if t_a == 0 else (k, m)).astype(np.float32)
            B = rng.standard_normal((k, nn)).astype(np.float32)
            C = rng.standard_normal((m, nn)).astype(np.float32)
            wants.append(alphas[gi] * (opm(A, t_a) @ B) + betas[gi] * C)
            pa, _ = b.dev(np.asfortranarray(A).ravel(order="F"))
            pb, _ = b.dev(np.asfortranarray(B).ravel(order="F"))
            pc, cb = b.dev(np.asfortranarray(C).ravel(order="F"))
            As.append(pa)
            Bs.append(pb)
            Cs.append(pc)
            keep.append((pc, cb, m, nn))
    pA, _ = b.dev(np.array(As, np.uint64))
    pB, _ = b.dev(np.array(Bs, np.uint64))
    pC, _ = b.dev(np.array(Cs, np.uint64))
    l.cublasSgemmGroupedBatched_64.argtypes = [c_void_p] * 14 + [c_int64, c_void_p]
    b.ok(l.cublasSgemmGroupedBatched_64(b.h, hp(ta), hp(tb), hp(ms), hp(ns), hp(ks), hp(alphas), c_void_p(pA),
                                        hp(lda), c_void_p(pB), hp(ldb), hp(betas), c_void_p(pC), hp(ldc), 2, hp(sizes)),
         "SgemmGroupedBatched_64")
    for (pc, cb, m, nn), w in zip(keep, wants):
        got = b.get(pc, cb).reshape(nn, m).T
        err = max(err, rel(got, w) / 1e-5)
    return err, 10.0


@case
def complex_gemm_ex(b):
    """GemmEx, GemmStridedBatchedEx and GemmBatchedEx with complex f32 / f64 A, B and C (CUDA_C_32F with
    CUBLAS_COMPUTE_32F, CUDA_C_64F with CUBLAS_COMPUTE_64F, and the legacy compute = data type), transposes,
    conjugates and padded leading dimensions; a complex call with a real compute type is not supported"""
    l = b.l
    err = 0.0
    for code, dt, tol, computes in ((C32F, np.complex64, 1e-5, (68, C32F)), (C64F, np.complex128, 1e-12, (70, C64F))):
        al, be = scal(0.75 - 0.5j, dt), scal(-0.25 + 1j, dt)
        for ta, tb, m, n, k, compute in ((0, 0, 17, 9, 23, computes[0]), (1, 2, 8, 30, 12, computes[1]),
                                         (2, 0, 33, 5, 40, computes[0])):
            lda, ldb, ldc = (m if ta == 0 else k) + 2, (k if tb == 0 else n) + 1, m + 3
            A = stored(m if ta == 0 else k, k if ta == 0 else m, lda, dt)
            B = stored(k if tb == 0 else n, n if tb == 0 else k, ldb, dt)
            C = stored(m, n, ldc, dt)
            Av = A[:(m if ta == 0 else k), :]
            Bv = B[:(k if tb == 0 else n), :]
            want = al[0] * (opm(Av, ta) @ opm(Bv, tb)) + be[0] * C[:m, :]
            pa, _ = b.dev(A.ravel(order="F"))
            pb, _ = b.dev(B.ravel(order="F"))
            pc, cb = b.dev(C.ravel(order="F"))
            b.call("cublasGemmEx", b.h, ta, tb, m, n, k, hp(al), c_void_p(pa), code, lda, c_void_p(pb), code, ldb,
                   hp(be), c_void_p(pc), code, ldc, compute, -1)
            got = b.get(pc, cb).reshape(n, ldc).T[:m, :]
            err = max(err, rel(got, want) / tol)
        # strided batch of 3 and a pointer-array batch of 2
        m, n, k, batch = 12, 10, 15, 3
        # flat column-major storage: A_i k x m (op C^H), B_i k x n, C_i m x n
        As, Bs, Cs = rnd((batch, m * k), dt), rnd((batch, n * k), dt), rnd((batch, n * m), dt)
        pa, _ = b.dev(As.copy())
        pb, _ = b.dev(Bs.copy())
        pc, cb = b.dev(Cs.copy())
        b.call("cublasGemmStridedBatchedEx", b.h, 2, 0, m, n, k, hp(al), c_void_p(pa), code, k, c_int64(k * m),
               c_void_p(pb), code, k, c_int64(k * n), hp(be), c_void_p(pc), code, m, c_int64(m * n), batch,
               computes[0], -1)
        got = b.get(pc, cb)
        for i in range(batch):
            A_ = As[i].reshape(m, k).T
            B_ = Bs[i].reshape(n, k).T
            C_ = Cs[i].reshape(n, m).T
            w = al[0] * (A_.conj().T @ B_) + be[0] * C_
            err = max(err, rel(got[i].reshape(n, m).T, w) / tol)
        ptrs_a, ptrs_b, ptrs_c, keep = [], [], [], []
        for i in range(2):
            A_, B_, C_ = rnd((m, k), dt), rnd((k, n), dt), rnd((m, n), dt)
            pa, _ = b.dev(A_.ravel(order="F"))
            pb, _ = b.dev(B_.ravel(order="F"))
            pc, cb = b.dev(C_.ravel(order="F"))
            ptrs_a.append(pa)
            ptrs_b.append(pb)
            ptrs_c.append(pc)
            keep.append((pc, cb, al[0] * (A_ @ B_) + be[0] * C_))
        xa, _ = b.dev(np.array(ptrs_a, np.uint64))
        xb, _ = b.dev(np.array(ptrs_b, np.uint64))
        xc, _ = b.dev(np.array(ptrs_c, np.uint64))
        b.call("cublasGemmBatchedEx", b.h, 0, 0, m, n, k, hp(al), c_void_p(xa), code, m, c_void_p(xb), code, k,
               hp(be), c_void_p(xc), code, m, 2, computes[1], -1)
        for pc, cb, w in keep:
            err = max(err, rel(b.get(pc, cb).reshape(n, m).T, w) / tol)
    # complex data with a real f64 compute type, and mixed complex / real types
    dummy, _ = b.dev(np.zeros(4, np.complex64))
    al = scal(1, np.complex64)
    l.cublasGemmEx.argtypes = None
    for at, ct, compute in ((C32F, C32F, 70), (C32F, R32F, 68), (R32F, C32F, 68)):
        r = l.cublasGemmEx(b.h, 0, 0, 1, 1, 1, hp(al), c_void_p(dummy), at, 1, c_void_p(dummy), at, 1, hp(al),
                           c_void_p(dummy), ct, 1, compute, -1)
        err = max(err, 0.0 if r == 15 else 1e9)
    return err, 10.0


@case
def rot_ex(b):
    """RotgEx / RotmEx / RotmgEx against Srotg / Drotg / Crotg, Srotm / Drotm and Srotmg / Drotmg"""
    l = b.l
    bad = 0
    for dt, t, p in ((np.float32, R32F, "S"), (np.float64, R64F, "D")):
        a1, b1, c1, s1 = (np.array([v], dt) for v in (3.0, -4.0, 0.0, 0.0))
        a2, b2, c2, s2 = (x.copy() for x in (a1, b1, c1, s1))
        b.ok(l.cublasRotgEx(b.h, hp(a1), hp(b1), t, hp(c1), hp(s1), t, t), "RotgEx")
        b.ok(getattr(l, "cublas%srotg_v2" % p)(b.h, hp(a2), hp(b2), hp(c2), hp(s2)), "rotg")
        bad += not all(np.array_equal(u, v) for u, v in ((a1, a2), (b1, b2), (c1, c2), (s1, s2)))
        n = 50
        x, y = rng.standard_normal(n).astype(dt), rng.standard_normal(n).astype(dt)
        param = np.array([-1.0, 0.5, -0.25, 0.75, 1.5], dt)
        outs = []
        for which in ("ex", "typed"):
            px, xb = b.dev(x)
            py, yb = b.dev(y)
            if which == "ex":
                l.cublasRotmEx_64.argtypes = [c_void_p, c_int64, c_void_p, c_int, c_int64, c_void_p, c_int, c_int64,
                                              c_void_p, c_int, c_int]
                b.ok(l.cublasRotmEx_64(b.h, n, c_void_p(px), t, 1, c_void_p(py), t, 1, hp(param), t, t), "RotmEx_64")
            else:
                b.ok(getattr(l, "cublas%srotm_v2" % p)(b.h, n, c_void_p(px), 1, c_void_p(py), 1, hp(param)), "rotm")
            outs.append((b.get(px, xb).copy(), b.get(py, yb).copy()))
        bad += not (np.array_equal(outs[0][0], outs[1][0]) and np.array_equal(outs[0][1], outs[1][1]))
        res = []
        for which in ("ex", "typed"):
            d1, d2, x1, y1, pr = tuple(np.array([v], dt) for v in (2.0, 3.0, 1.5, -0.5)) + (np.zeros(5, dt),)
            if which == "ex":
                b.ok(l.cublasRotmgEx(b.h, hp(d1), t, hp(d2), t, hp(x1), t, hp(y1), t, hp(pr), t, t), "RotmgEx")
            else:
                b.ok(getattr(l, "cublas%srotmg_v2" % p)(b.h, hp(d1), hp(d2), hp(x1), hp(y1), hp(pr)), "rotmg")
            res.append(np.concatenate([d1, d2, x1, pr]))
        bad += not np.array_equal(res[0], res[1])
    # complex rotg: c real, s complex
    a1, b1 = np.array([1 + 2j], np.complex64), np.array([3 - 1j], np.complex64)
    c1, s1 = np.zeros(1, np.float32), np.zeros(1, np.complex64)
    a2, b2, c2, s2 = a1.copy(), b1.copy(), c1.copy(), s1.copy()
    b.ok(l.cublasRotgEx(b.h, hp(a1), hp(b1), C32F, hp(c1), hp(s1), C32F, C32F), "RotgEx C")
    b.ok(l.cublasCrotg_v2(b.h, hp(a2), hp(b2), hp(c2), hp(s2)), "Crotg")
    bad += not (np.array_equal(a1, a2) and np.array_equal(c1, c2) and np.array_equal(s1, s2))
    bad += l.cublasRotmEx(b.h, 1, None, C32F, 1, None, C32F, 1, None, C32F, C32F) != 15
    return float(bad), 0.0


@case
def settings(b):
    """emulation settings (cuBLAS and cuSOLVER), the logger callback, cublasXerbla"""
    l = b.l
    bad = 0
    v = c_int()
    for name, val in (("EmulationStrategy", 2), ("EmulationSpecialValuesSupport", 0xff),
                      ("FixedPointEmulationMantissaControl", 1), ("FixedPointEmulationMaxMantissaBitCount", 40),
                      ("FixedPointEmulationMantissaBitOffset", -3)):
        b.ok(getattr(l, "cublasSet" + name)(b.h, val), "cublasSet" + name)
        b.ok(getattr(l, "cublasGet" + name)(b.h, ctypes.byref(v)), "cublasGet" + name)
        bad += v.value != val
    bad += l.cublasSetEmulationStrategy(b.h, 7) != INVALID
    cnt = c_int(13)
    b.ok(l.cublasSetFixedPointEmulationMantissaBitCountPointer(b.h, ctypes.byref(cnt)), "SetBitCountPointer")
    pp = c_void_p()
    b.ok(l.cublasGetFixedPointEmulationMantissaBitCountPointer(b.h, ctypes.byref(pp)), "GetBitCountPointer")
    bad += pp.value != ctypes.addressof(cnt)
    sh = c_void_p()
    b.ok(l.cusolverDnCreate(ctypes.byref(sh)), "cusolverDnCreate")
    for name, val in (("EmulationStrategy", 1), ("EmulationSpecialValuesSupport", 3),
                      ("FixedPointEmulationMantissaControl", 1), ("FixedPointEmulationMaxMantissaBitCount", 30),
                      ("FixedPointEmulationMantissaBitOffset", 2)):
        b.ok(getattr(l, "cusolverDnSet" + name)(sh, val), "cusolverDnSet" + name)
        b.ok(getattr(l, "cusolverDnGet" + name)(sh, ctypes.byref(v)), "cusolverDnGet" + name)
        bad += v.value != val
    b.ok(l.cusolverDnDestroy(sh), "cusolverDnDestroy")
    CB = ctypes.CFUNCTYPE(None, ctypes.c_char_p)
    cb = CB(lambda msg: None)
    b.ok(l.cublasSetLoggerCallback(cb), "SetLoggerCallback")
    got = c_void_p()
    b.ok(l.cublasGetLoggerCallback(ctypes.byref(got)), "GetLoggerCallback")
    bad += got.value != ctypes.cast(cb, c_void_p).value
    b.ok(l.cublasSetLoggerCallback(None), "SetLoggerCallback(NULL)")
    b.ok(l.cublasGetLoggerCallback(ctypes.byref(got)), "GetLoggerCallback")
    bad += got.value is not None
    l.cublasXerbla.restype = None
    l.cublasXerbla(b"cublasSgemm", 3)
    return float(bad), 0.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    b = Blas(a.lib)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            e, t = c(b)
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
