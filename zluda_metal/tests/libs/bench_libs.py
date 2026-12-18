#!/usr/bin/env python3
"""Predicted times of representative cuFFT / cuRAND / cuSPARSE / cuSOLVER / cuBLASLt / cuDNN calls on the AGX Performance
Simulator (ZLUDA_AGX_STATS: one JSON line per launch). Prints each call's total, its launch count and the kernels
that took the most time, and the host wall time of the call (which includes the simulation). Results are not
checked here (the libraries' test_*.py do that).

  bench_libs.py [--lib LIB] [-k SUBSTR]... [-x SUBSTR]... [--json OUT]
"""
import argparse
import collections
import ctypes
import json
import os
import sys
import tempfile
import time

import numpy as np
import scipy.sparse as sp

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_void_p, c_int, c_int64, c_size_t, u64 = ctypes.c_void_p, ctypes.c_int, ctypes.c_int64, ctypes.c_size_t, ctypes.c_uint64
STATS = os.path.join(tempfile.mkdtemp(prefix="zluda-libs-bench-"), "stats.jsonl")
os.environ["ZLUDA_AGX_STATS"] = STATS
rng = np.random.default_rng(7)


def _bind(l, name, types):
    """argtypes of an entry point; a library without it fails only the cases that call it"""
    if hasattr(l, name):
        getattr(l, name).argtypes = types


class B:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = l = self.cu.l
        _bind(l, 'cufftExecC2C', [c_int, u64, u64, c_int])
        _bind(l, 'cufftExecZ2Z', [c_int, u64, u64, c_int])
        _bind(l, 'cufftExecR2C', [c_int, u64, u64])
        _bind(l, 'cufftPlanMany', [c_void_p, c_int, c_void_p, c_void_p, c_int, c_int, c_void_p, c_int, c_int, c_int,
                                    c_int])
        for f, extra in (("curandGenerateUniform", []), ("curandGenerateNormal", [ctypes.c_float, ctypes.c_float]),
                         ("curandGeneratePoisson", [ctypes.c_double]), ("curandGenerate", [])):
            _bind(l, f, [c_void_p, u64, c_size_t] + extra)
        _bind(l, 'curandSetQuasiRandomGeneratorDimensions', [c_void_p, ctypes.c_uint])
        _bind(l, 'cusparseCreateCsr', [c_void_p, c_int64, c_int64, c_int64, u64, u64, u64, c_int, c_int, c_int, c_int])
        _bind(l, 'cusparseCreateDnVec', [c_void_p, c_int64, u64, c_int])
        _bind(l, 'cusparseCreateDnMat', [c_void_p, c_int64, c_int64, c_int64, u64, c_int, c_int])
        _bind(l, 'cusparseSpMV', [c_void_p, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, c_int, c_int,
                                   c_void_p])
        _bind(l, 'cusparseSpMM', [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, c_int,
                                   c_int, c_void_p])
        _bind(l, 'cusparseSDDMM', [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, c_int,
                                    c_int, c_void_p])
        _bind(l, 'cusparseCsr2cscEx2', [c_void_p, c_int, c_int, c_int, u64, u64, u64, u64, u64, u64, c_int, c_int,
                                         c_int, c_int, c_void_p])
        self.sh = c_void_p()
        assert l.cusparseCreate(ctypes.byref(self.sh)) == 0
        self.dn = c_void_p()
        assert l.cusolverDnCreate(ctypes.byref(self.dn)) == 0
        self.dnn = c_void_p()
        if hasattr(l, "cudnnCreate"):
            assert l.cudnnCreate(ctypes.byref(self.dnn)) == 0

    def tensor(self, dims, dt=0):
        """a packed NCHW (or NCDHW) cuDNN tensor descriptor"""
        d = c_void_p()
        assert self.l.cudnnCreateTensorDescriptor(ctypes.byref(d)) == 0
        st = [int(np.prod(dims[i + 1:])) for i in range(len(dims))]
        assert self.l.cudnnSetTensorNdDescriptor(d, dt, len(dims), (c_int * len(dims))(*dims),
                                                 (c_int * len(dims))(*st)) == 0
        return d

    def dev(self, a):
        return self.cu.alloc(np.ascontiguousarray(a).tobytes())


def cases():
    out = []

    def fft(n, batch=1, dims=None, kind="c2c"):
        dims = dims or [n]
        name = "fft %s %s x%d" % (kind, "x".join(map(str, dims)), batch)

        def run(b):
            plan = c_int()
            nd = (c_int * len(dims))(*dims)
            ty = {"c2c": 0x29, "z2z": 0x69, "r2c": 0x2a}[kind]
            assert b.l.cufftPlanMany(ctypes.byref(plan), len(dims), nd, None, 1, 0, None, 1, 0, ty, batch) == 0
            tot = int(np.prod(dims)) * batch
            if kind == "r2c":
                x = b.dev(rng.standard_normal(tot).astype(np.float32))
                y = b.cu.alloc(bytes(16 * tot))
                return lambda: b.l.cufftExecR2C(plan.value, x, y)
            dt = np.complex64 if kind == "c2c" else np.complex128
            x = b.dev((rng.standard_normal(tot) + 1j * rng.standard_normal(tot)).astype(dt))
            y = b.cu.alloc(bytes(np.dtype(dt).itemsize * tot))
            f = b.l.cufftExecC2C if kind == "c2c" else b.l.cufftExecZ2Z
            return lambda: f(plan.value, x, y, -1)
        out.append((name, run))

    for n in (256, 1024, 4096, 16384):
        fft(n)
    fft(4096, batch=16)
    fft(4096, batch=128)
    fft(2048, batch=16, kind="z2z")
    fft(1000)
    fft(1009)
    fft(4096, kind="z2z")
    fft(4096, batch=4, kind="z2z")
    fft(4096, batch=32, kind="z2z")
    fft(4096, kind="r2c")
    fft(0, dims=[256, 256])
    fft(256, batch=16)
    fft(256, batch=128)
    fft(1024, batch=32)

    def rand(fn, n, ty=161, extra=(), dims=None, tag=""):
        def run(b):
            g = c_void_p()
            assert b.l.curandCreateGenerator(ctypes.byref(g), ty) == 0
            if dims:
                assert b.l.curandSetQuasiRandomGeneratorDimensions(g, dims) == 0
            p = b.cu.alloc(bytes(8 * n))
            return lambda: getattr(b.l, fn)(g, p, n, *extra)
        out.append(("rand %s %s%s %d" % ({161: "philox", 201: "sobol32"}[ty], fn[14:] or "u32", tag, n), run))

    rand("curandGenerate", 1 << 16)
    rand("curandGenerateUniform", 1 << 16)
    rand("curandGenerateNormal", 1 << 16, extra=(ctypes.c_float(0), ctypes.c_float(1)))
    rand("curandGeneratePoisson", 1 << 16, extra=(ctypes.c_double(4.0),), tag=" 4")
    rand("curandGeneratePoisson", 1 << 16, extra=(ctypes.c_double(100.0),), tag=" 100")
    rand("curandGenerateUniform", 1 << 16, ty=201, dims=4)
    rand("curandGenerateNormal", 1 << 16, ty=201, dims=4, extra=(ctypes.c_float(0), ctypes.c_float(1)))
    rand("curandGenerateNormalDouble", 1 << 16, ty=201, dims=4, extra=(ctypes.c_double(0), ctypes.c_double(1)))

    def csr(b, m, n, density):
        a = sp.random(m, n, density=density, format="csr", random_state=rng, dtype=np.float64).astype(np.float32)
        a.sort_indices()
        d = c_void_p()
        p, i, v = b.dev(a.indptr.astype(np.int32)), b.dev(a.indices.astype(np.int32)), b.dev(a.data)
        assert b.l.cusparseCreateCsr(ctypes.byref(d), m, n, a.nnz, p, i, v, 2, 2, 0, 0) == 0
        return d, a, (p, i, v)

    def spmv(m, n, density, op=0):
        def run(b):
            d, a, _ = csr(b, m, n, density)
            xs, ys = (n, m) if op == 0 else (m, n)
            x, y = c_void_p(), c_void_p()
            assert b.l.cusparseCreateDnVec(ctypes.byref(x), xs, b.dev(rng.standard_normal(xs).astype(np.float32)), 0) == 0
            assert b.l.cusparseCreateDnVec(ctypes.byref(y), ys, b.cu.alloc(bytes(4 * ys)), 0) == 0
            al, be = ctypes.c_float(1), ctypes.c_float(0)
            return lambda: b.l.cusparseSpMV(b.sh, op, ctypes.byref(al), d, x, ctypes.byref(be), y, 0, 0, None)
        out.append(("spmv %s %dx%d d=%g" % ("NT"[op], m, n, density), run))

    spmv(4000, 4000, 1e-3)
    spmv(4000, 4000, 1e-3, op=1)
    spmv(1000, 1000, 2e-2)

    def spmm(m, n, k, density):
        def run(b):
            d, a, _ = csr(b, m, k, density)
            bm, cm = c_void_p(), c_void_p()
            assert b.l.cusparseCreateDnMat(ctypes.byref(bm), k, n, k, b.dev(rng.standard_normal(k * n).astype(np.float32)),
                                           0, 1) == 0
            assert b.l.cusparseCreateDnMat(ctypes.byref(cm), m, n, m, b.cu.alloc(bytes(4 * m * n)), 0, 1) == 0
            al, be = ctypes.c_float(1), ctypes.c_float(0)
            return lambda: b.l.cusparseSpMM(b.sh, 0, 0, ctypes.byref(al), d, bm, ctypes.byref(be), cm, 0, 0, None)
        out.append(("spmm %dx%dx%d d=%g" % (m, n, k, density), run))

    spmm(1000, 16, 1000, 1e-2)
    spmm(2000, 32, 2000, 8e-3)
    spmm(4000, 64, 4000, 4e-3)

    def csr2csc(m, n, density):
        def run(b):
            _, a, (p, i, v) = csr(b, m, n, density)
            cv, cp, ci = b.cu.alloc(bytes(4 * a.nnz)), b.cu.alloc(bytes(4 * (n + 1))), b.cu.alloc(bytes(4 * a.nnz))
            return lambda: b.l.cusparseCsr2cscEx2(b.sh, m, n, a.nnz, v, p, i, cv, cp, ci, 0, 1, 0, 1, None)
        out.append(("csr2csc %dx%d d=%g" % (m, n, density), run))

    csr2csc(4000, 4000, 1e-3)

    def spsv(n, kind, cols=0):
        """SpSV (cols 0) or SpSM of a lower triangle: rand (about 5 per row: a few dozen levels), deep (bidiagonal:
        a level per row), wide (row r reads r - n / 4: four levels)"""
        def run(b):
            if kind == "rand":
                a = sp.tril(sp.random(n, n, density=5.0 / n, random_state=rng), k=-1)
            elif kind == "deep":
                a = sp.eye(n, k=-1)
            else:
                a = sp.eye(n, k=-(n // 4))
            a = (a * 0.1 + sp.eye(n) * 2).tocsr().astype(np.float32)
            a.sort_indices()
            d = c_void_p()
            p, i, v = b.dev(a.indptr.astype(np.int32)), b.dev(a.indices.astype(np.int32)), b.dev(a.data)
            assert b.l.cusparseCreateCsr(ctypes.byref(d), n, n, a.nnz, p, i, v, 2, 2, 0, 0) == 0
            al = ctypes.c_float(1)
            sd = c_void_p()
            if cols == 0:
                x, y = c_void_p(), c_void_p()
                assert b.l.cusparseCreateDnVec(ctypes.byref(x), n, b.dev(rng.standard_normal(n).astype(np.float32)), 0) == 0
                assert b.l.cusparseCreateDnVec(ctypes.byref(y), n, b.cu.alloc(bytes(4 * n)), 0) == 0
                assert b.l.cusparseSpSV_createDescr(ctypes.byref(sd)) == 0
                assert b.l.cusparseSpSV_analysis(b.sh, 0, ctypes.byref(al), d, x, y, 0, 0, sd, None) == 0
                return lambda: b.l.cusparseSpSV_solve(b.sh, 0, ctypes.byref(al), d, x, y, 0, 0, sd)
            bm, cm = c_void_p(), c_void_p()
            assert b.l.cusparseCreateDnMat(ctypes.byref(bm), n, cols, n,
                                           b.dev(rng.standard_normal(n * cols).astype(np.float32)), 0, 1) == 0
            assert b.l.cusparseCreateDnMat(ctypes.byref(cm), n, cols, n, b.cu.alloc(bytes(4 * n * cols)), 0, 1) == 0
            assert b.l.cusparseSpSM_createDescr(ctypes.byref(sd)) == 0
            assert b.l.cusparseSpSM_analysis(b.sh, 0, 0, ctypes.byref(al), d, bm, cm, 0, 0, sd, None) == 0
            return lambda: b.l.cusparseSpSM_solve(b.sh, 0, 0, ctypes.byref(al), d, bm, cm, 0, 0, sd)
        out.append(("%s %s %d%s" % ("spsv" if cols == 0 else "spsm", kind, n, " x%d" % cols if cols else ""), run))

    def spgemm(m, density, skew=False):
        """SpGEMM's compute (C = A A, A m x m CSR; with skew a few full rows) on a descriptor whose work estimation
        ran; the symbolic phase on the host is not in the simulated time"""
        def run(b):
            d, a, _ = csr(b, m, m, density)
            if skew:
                a = a.tolil()
                for r in (3, 17, 400):
                    a[r, :] = 1.0
                a = a.tocsr().astype(np.float32)
                a.sort_indices()
                d = c_void_p()
                p, i, v = b.dev(a.indptr.astype(np.int32)), b.dev(a.indices.astype(np.int32)), b.dev(a.data)
                assert b.l.cusparseCreateCsr(ctypes.byref(d), m, m, a.nnz, p, i, v, 2, 2, 0, 0) == 0
            c = c_void_p()
            assert b.l.cusparseCreateCsr(ctypes.byref(c), m, m, 0, 0, 0, 0, 2, 2, 0, 0) == 0
            al, be = ctypes.c_float(1), ctypes.c_float(0)
            sd = c_void_p()
            assert b.l.cusparseSpGEMM_createDescr(ctypes.byref(sd)) == 0
            size = ctypes.c_size_t(8)
            buf = b.cu.alloc(bytes(64))
            assert b.l.cusparseSpGEMM_workEstimation(b.sh, 0, 0, ctypes.byref(al), d, d, ctypes.byref(be), c, 0, 0, sd,
                                                     ctypes.byref(size), c_void_p(buf)) == 0
            return lambda: b.l.cusparseSpGEMM_compute(b.sh, 0, 0, ctypes.byref(al), d, d, ctypes.byref(be), c, 0, 0, sd,
                                                      ctypes.byref(size), c_void_p(buf))
        out.append(("spgemm %dx%d d=%g%s" % (m, m, density, " skew" if skew else ""), run))

    def sddmm(m, n, k, density, row=True):
        """SDDMM (C = (A B) o spy(C), C m x n CSR): row, A m x k and K n x k row-major with op(B) = K^T (attention's
        Q K^T, a mask); else A and B column-major, op N"""
        def run(b):
            d, a, _ = csr(b, m, n, density)
            am, bm = c_void_p(), c_void_p()
            av = b.dev(rng.standard_normal(m * k).astype(np.float32))
            bv = b.dev(rng.standard_normal(k * n).astype(np.float32))
            if row:
                assert b.l.cusparseCreateDnMat(ctypes.byref(am), m, k, k, av, 0, 2) == 0
                assert b.l.cusparseCreateDnMat(ctypes.byref(bm), n, k, k, bv, 0, 2) == 0
            else:
                assert b.l.cusparseCreateDnMat(ctypes.byref(am), m, k, m, av, 0, 1) == 0
                assert b.l.cusparseCreateDnMat(ctypes.byref(bm), k, n, k, bv, 0, 1) == 0
            al, be = ctypes.c_float(1), ctypes.c_float(0)
            opb = 1 if row else 0
            return lambda: b.l.cusparseSDDMM(b.sh, 0, opb, ctypes.byref(al), am, bm, ctypes.byref(be), d, 0, 0, None)
        out.append(("sddmm %dx%dx%d d=%g %s" % (m, n, k, density, "QK^T" if row else "NN"), run))

    sddmm(512, 512, 64, 0.1)
    sddmm(512, 512, 64, 0.1, row=False)
    sddmm(4000, 4000, 32, 1e-3)

    def gtsv(kind, m, batch):
        """tridiagonal solves: gtsv2 (one system, pivoting), a strided batch, an interleaved batch (algo 0)"""
        def run(b):
            n = m * batch
            dl, d, du = (b.dev(rng.standard_normal(n).astype(np.float32)) for _ in range(3))
            d = b.dev((rng.standard_normal(n) + 4).astype(np.float32))
            x = b.dev(rng.standard_normal(n).astype(np.float32))
            V = c_void_p
            sz = ctypes.c_size_t()
            if kind == "gtsv2":
                assert b.l.cusparseSgtsv2_bufferSizeExt(b.sh, m, batch, V(dl), V(d), V(du), V(x), m,
                                                        ctypes.byref(sz)) == 0
            w = b.cu.alloc(bytes(max(sz.value, 4 * 4 * n + 256)))
            if kind == "gtsv2":
                return lambda: b.l.cusparseSgtsv2(b.sh, m, batch, V(dl), V(d), V(du), V(x), m, V(w))
            if kind == "strided":
                return lambda: b.l.cusparseSgtsv2StridedBatch(b.sh, m, V(dl), V(d), V(du), V(x), batch, m, V(w))
            return lambda: b.l.cusparseSgtsvInterleavedBatch(b.sh, 0, m, V(dl), V(d), V(du), V(x), batch, V(w))
        out.append(("gtsv %s m=%d x%d" % (kind, m, batch), run))

    gtsv("gtsv2", 4096, 1)
    gtsv("strided", 256, 256)
    gtsv("interleaved", 256, 256)
    gtsv("strided", 32, 8192)
    gtsv("interleaved", 64, 4096)
    gtsv("strided", 1024, 16)

    spgemm(4000, 1e-3)
    spgemm(2000, 4e-3)
    spgemm(4000, 1e-3, skew=True)

    spsv(4000, "rand")
    spsv(4000, "deep")
    spsv(40000, "wide")
    spsv(4000, "rand", cols=16)

    def solver(fn, n):
        def run(b):
            a = rng.standard_normal((n, n))
            if fn in ("potrf",):
                a = a @ a.T + n * np.eye(n)
            elif fn == "syevd":
                a = a + a.T
            else:
                a += n * 0.25 * np.eye(n)
            pa = b.dev(np.asfortranarray(a.astype(np.float32)).tobytes(order="F"))
            inf, piv, tau = b.cu.alloc(bytes(4)), b.cu.alloc(bytes(4 * n)), b.cu.alloc(bytes(4 * n))
            w = b.cu.alloc(bytes(4 * n))
            calls = {
                "getrf": lambda: b.l.cusolverDnSgetrf(b.dn, n, n, c_void_p(pa), n, None, c_void_p(piv), c_void_p(inf)),
                "potrf": lambda: b.l.cusolverDnSpotrf(b.dn, 0, n, c_void_p(pa), n, None, 0, c_void_p(inf)),
                "geqrf": lambda: b.l.cusolverDnSgeqrf(b.dn, n, n, c_void_p(pa), n, c_void_p(tau), None, 0, c_void_p(inf)),
                "syevd": lambda: b.l.cusolverDnSsyevd(b.dn, 1, 0, n, c_void_p(pa), n, c_void_p(w), None, 0,
                                                      c_void_p(inf)),
                # Q from geqrf (setup), then Q^T C for an n x n C
                "orgqr": lambda: b.l.cusolverDnSorgqr(b.dn, n, n, n, c_void_p(pa), n, c_void_p(tau), None, 0,
                                                      c_void_p(inf)),
                "ormqr": lambda: b.l.cusolverDnSormqr(b.dn, 0, 1, n, n, n, c_void_p(pa), n, c_void_p(tau),
                                                      c_void_p(pc), n, None, 0, c_void_p(inf)),
            }
            if fn == "gesvd":
                # a 2n x n matrix, U (2n x n) and VT
                from ctypes import c_char, c_int as ci
                b.l.cusolverDnSgesvd.argtypes = [c_void_p, c_char, c_char, ci, ci, c_void_p, ci, c_void_p, c_void_p,
                                                 ci, c_void_p, ci, c_void_p, ci, c_void_p, c_void_p]
                pg = b.dev(rng.standard_normal(2 * n * n).astype(np.float32))
                pu, pvt = b.cu.alloc(bytes(8 * n * n)), b.cu.alloc(bytes(4 * n * n))
                return lambda: b.l.cusolverDnSgesvd(b.dn, b"S", b"S", 2 * n, n, pg, 2 * n, w, pu, 2 * n, pvt, n, None,
                                                    0, None, inf)
            if fn in ("orgqr", "ormqr"):
                pc = b.dev(rng.standard_normal(n * n).astype(np.float32))
                calls["geqrf"]()
            return calls[fn]
        out.append(("solver %s %d" % (fn, n), run))

    for fn in ("getrf", "potrf", "geqrf"):
        solver(fn, 32)
        solver(fn, 64)
        solver(fn, 192)
    def csolver(fn, n):
        """complex64 getrf / potrf / geqrf / heevd / gesvd"""
        def run(b):
            a = rng.standard_normal((n, n)) + 1j * rng.standard_normal((n, n))
            if fn == "potrf":
                a = a @ a.conj().T + n * np.eye(n)
            elif fn in ("heevd", "heevj1"):
                a = a + a.conj().T
            elif fn == "gesvd":
                pass
            else:
                a += n * 0.25 * np.eye(n)
            pa = b.dev(np.asfortranarray(a.astype(np.complex64)).tobytes(order="F"))
            inf, piv = b.cu.alloc(bytes(4)), b.cu.alloc(bytes(8 * n))
            if fn == "geqrf":
                return lambda: b.l.cusolverDnCgeqrf(b.dn, n, n, c_void_p(pa), n, c_void_p(piv), None, 0, c_void_p(inf))
            if fn == "heevj1":
                # one Jacobi sweep: a size whose whole solve is too slow to simulate (times its sweeps)
                info = c_void_p()
                b.l.cusolverDnCreateSyevjInfo(ctypes.byref(info))
                b.l.cusolverDnXsyevjSetMaxSweeps(info, 1)
                return lambda: b.l.cusolverDnCheevj(b.dn, 1, 0, n, c_void_p(pa), n, c_void_p(piv), None, 0,
                                                    c_void_p(inf), info)
            if fn == "heevd":
                return lambda: b.l.cusolverDnCheevd(b.dn, 1, 0, n, c_void_p(pa), n, c_void_p(piv), None, 0,
                                                    c_void_p(inf))
            if fn == "gesvd":
                from ctypes import c_char, c_int as ci
                b.l.cusolverDnCgesvd.argtypes = [c_void_p, c_char, c_char, ci, ci, c_void_p, ci, c_void_p, c_void_p,
                                                 ci, c_void_p, ci, c_void_p, ci, c_void_p, c_void_p]
                pu, pvt = b.cu.alloc(bytes(8 * n * n)), b.cu.alloc(bytes(8 * n * n))
                return lambda: b.l.cusolverDnCgesvd(b.dn, b"S", b"S", n, n, pa, n, piv, pu, n, pvt, n, None, 0, None,
                                                    inf)
            if fn == "getrf":
                return lambda: b.l.cusolverDnCgetrf(b.dn, n, n, c_void_p(pa), n, None, c_void_p(piv), c_void_p(inf))
            return lambda: b.l.cusolverDnCpotrf(b.dn, 0, n, c_void_p(pa), n, None, 0, c_void_p(inf))
        out.append(("solver c%s %d" % (fn, n), run))

    for fn in ("getrf", "potrf", "geqrf"):
        csolver(fn, 64)
        csolver(fn, 192)
    csolver("heevd", 24)
    csolver("heevd", 40)
    csolver("heevd", 48)
    csolver("heevj1", 96)
    csolver("gesvd", 24)
    solver("syevd", 40)
    solver("syevd", 48)
    solver("syevd", 160)
    solver("gesvd", 48)
    solver("orgqr", 192)
    solver("ormqr", 192)
    def dnn(kind, n, c, h, k=0, r=3, pad=1, stride=1, dt=0):
        """cuDNN on float NCHW: conv (fwd / bwd_data / bwd_filter), bn_train, softmax, pool, relu"""
        name = "dnn %s%s %dx%dx%dx%d" % (kind, " f16" if dt == 2 else "", n, c, h, h) + (" k%d r%d s%d" % (k, r, stride) if k else "")

        def run(b):
            l, hd = b.l, b.dnn
            esz = 4 if dt == 0 else 2
            one, zero = (ctypes.byref(ctypes.c_float(1)), ctypes.byref(ctypes.c_float(0)))
            xd = b.tensor([n, c, h, h], dt)
            x = b.cu.alloc(rng.standard_normal(n * c * h * h).astype(np.float32 if dt == 0 else np.float16).tobytes())
            if kind.startswith("conv"):
                wd, cd = c_void_p(), c_void_p()
                assert l.cudnnCreateFilterDescriptor(ctypes.byref(wd)) == 0
                assert l.cudnnSetFilter4dDescriptor(wd, dt, 0, k, c, r, r) == 0
                assert l.cudnnCreateConvolutionDescriptor(ctypes.byref(cd)) == 0
                assert l.cudnnSetConvolution2dDescriptor(cd, pad, pad, stride, stride, 1, 1, 1, 0) == 0
                o = (h + 2 * pad - r) // stride + 1
                yd = b.tensor([n, k, o, o], dt)
                w = b.cu.alloc(bytes(esz * k * c * r * r))
                y = b.cu.alloc(bytes(esz * n * k * o * o))
                z = c_size_t(0)
                if kind == "conv":
                    return lambda: l.cudnnConvolutionForward(hd, one, xd, u64(x), wd, u64(w), cd, 0, None, z, zero,
                                                             yd, u64(y))
                if kind == "conv_bwd_data":
                    return lambda: l.cudnnConvolutionBackwardData(hd, one, wd, u64(w), yd, u64(y), cd, 0, None, z,
                                                                  zero, xd, u64(x))
                return lambda: l.cudnnConvolutionBackwardFilter(hd, one, xd, u64(x), yd, u64(y), cd, 0, None, z,
                                                                zero, wd, u64(w))
            y = b.cu.alloc(bytes(esz * n * c * h * h))
            if kind == "bn_train":
                pd = b.tensor([1, c, 1, 1])
                sc = b.dev(np.ones(c, np.float32))
                bi, rm, rv, sm, si = (b.cu.alloc(bytes(4 * c)) for _ in range(5))
                return lambda: l.cudnnBatchNormalizationForwardTraining(
                    hd, 1, one, zero, xd, u64(x), xd, u64(y), pd, u64(sc), u64(bi), ctypes.c_double(0.1), u64(rm),
                    u64(rv), ctypes.c_double(1e-5), u64(sm), u64(si))
            if kind == "softmax":
                return lambda: l.cudnnSoftmaxForward(hd, 1, 1, one, xd, u64(x), zero, xd, u64(y))
            if kind == "relu":
                ad = c_void_p()
                assert l.cudnnCreateActivationDescriptor(ctypes.byref(ad)) == 0
                assert l.cudnnSetActivationDescriptor(ad, 1, 0, ctypes.c_double(0)) == 0
                return lambda: l.cudnnActivationForward(hd, ad, one, xd, u64(x), zero, xd, u64(y))
            pd = c_void_p()
            assert l.cudnnCreatePoolingDescriptor(ctypes.byref(pd)) == 0
            assert l.cudnnSetPooling2dDescriptor(pd, 0, 0, 3, 3, 1, 1, 2, 2) == 0
            o = (h + 2 - 3) // 2 + 1
            yd = b.tensor([n, c, o, o], dt)
            return lambda: l.cudnnPoolingForward(hd, pd, one, xd, u64(x), zero, yd, u64(y))
        out.append((name, run))

    dnn("conv", 1, 64, 28, k=64)
    dnn("conv", 8, 64, 28, k=64)
    dnn("conv", 1, 64, 28, k=256, r=1, pad=0)
    dnn("conv", 1, 3, 112, k=64, r=7, pad=3, stride=2)
    dnn("conv", 1, 64, 28, k=64, dt=2)
    dnn("conv_bwd_data", 1, 64, 28, k=64)
    dnn("conv_bwd_filter", 1, 64, 28, k=64)
    dnn("conv_bwd_filter", 8, 64, 28, k=64)
    dnn("bn_train", 8, 64, 28)
    dnn("softmax", 64, 1000, 1)
    dnn("pool", 8, 64, 56)
    dnn("relu", 8, 64, 56)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k", action="append", help="only the cases containing one of these")
    ap.add_argument("-x", action="append", help="not the cases containing one of these")
    ap.add_argument("--top", type=int, default=3)
    ap.add_argument("--json")
    ap.add_argument("--one", help="run this case only, in this process")
    a = ap.parse_args()
    res = {}
    if a.one is None:
        # each case in its own process (a launch copies every live allocation, so cases must not accumulate them)
        import subprocess
        for name, _ in cases():
            if (a.k and not any(k in name for k in a.k)) or (a.x and any(x in name for x in a.x)):
                continue
            r = subprocess.run([sys.executable, __file__, "--lib", a.lib, "--one", name, "--top", str(a.top)],
                               capture_output=True, text=True)
            line = r.stdout.strip().splitlines()[-1] if r.stdout.strip() else "%-34s failed: %s" % (
                name, r.stderr.strip().splitlines()[-1:] or "?")
            print(line, flush=True)
            try:
                res[name] = json.loads(r.stdout.strip().splitlines()[-2])
            except (IndexError, ValueError):
                pass
        if a.json:
            json.dump(res, open(a.json, "w"), indent=1)
        return
    b = B(a.lib)
    for name, setup in cases():
        if name != a.one:
            continue
        call = setup(b)
        call()  # first call: kernels loaded, plans and tables built
        open(STATS, "w").close()
        t0 = time.time()
        st = call()
        wall = time.time() - t0
        lines = [json.loads(x) for x in open(STATS)]
        # a launch the timing model refused counts 0: say so
        untimed = sorted({"%s (%s)" % (x["kernel"], x.get("timing_error") or "?")
                          for x in lines if x["time_us"] is None})
        t = sum(x["time_us"] or 0 for x in lines)
        per = collections.Counter()
        for x in lines:
            per[x["kernel"]] += x["time_us"] or 0
        top = ", ".join("%s %.1f" % kv for kv in per.most_common(a.top))
        print(json.dumps({"time_us": t, "launches": len(lines), "wall_s": wall}))
        note = ("" if st == 0 else "  status %d" % st) + ("  UNTIMED: " + "; ".join(untimed) if untimed else "")
        print("%-34s %10.1f us %5d launches %7.2f s wall  [%s]%s" % (name, t, len(lines), wall, top, note),
              flush=True)


main()
