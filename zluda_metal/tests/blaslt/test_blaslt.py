#!/usr/bin/env python3
"""ZLUDA's cuBLASLt (src/blaslt.rs: cuBLAS's MLIR GEMM kernels plus the lt_epilogue kernel on the AGX backend),
against numpy: D = epilogue(alpha op(A) op(B) + beta C [+ bias]) for f32, f64, f16 / bf16 (f16 / bf16 or f32
outputs), column- and row-major layouts, transposes, padded leading dimensions, C distinct from or equal to D (NaN in
C for beta 0: not read), strided batches, the algorithm API (ids, init, check, attributes), MatrixTransform, the epilogues RELU / BIAS / RELU_BIAS / GELU / GELU_BIAS, int8 A / B into an int32 C (exact) or an f32 C, and the descriptor / layout / heuristic API.

  test_blaslt.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import itertools
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_void_p, c_size_t, c_int, c_uint64, c_int64 = ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int, ctypes.c_uint64, ctypes.c_int64
CODES = {"f32": 0, "f64": 1, "f16": 2, "bf16": 14, "i8": 3, "i32": 10}
COMPUTE = {"f32": 68, "f64": 70, "f16": 68, "bf16": 68, "i8": 68}  # CUBLAS_COMPUTE_32F / 64F
EPI = {"default": 1, "relu": 2, "bias": 4, "relu_bias": 6, "gelu": 32, "gelu_bias": 36}
# matmul descriptor / layout attributes
TRANSA, TRANSB, EPILOGUE, BIAS_POINTER, BIAS_BATCH_STRIDE = 3, 4, 7, 8, 10
ORDER, BATCH_COUNT, STRIDED_BATCH_OFFSET = 1, 5, 6


def to_dev(x, t):
    """the bytes of x stored as t, and x rounded to t (float64)"""
    x = np.asarray(x, np.float64)
    if t == "i8":
        y = x.astype(np.int8)
        return y.tobytes(), y.astype(np.float64)
    if t == "f64":
        return x.astype(np.float64).tobytes(), x
    if t == "f32":
        y = x.astype(np.float32)
        return y.tobytes(), y.astype(np.float64)
    if t == "f16":
        y = x.astype(np.float16)
        return y.tobytes(), y.astype(np.float64)
    bits = (x.astype(np.float32).view(np.uint32) + 0x7FFF + ((x.astype(np.float32).view(np.uint32) >> 16) & 1)) >> 16
    bits = bits.astype(np.uint16)
    return bits.tobytes(), (bits.astype(np.uint32) << 16).view(np.float32).astype(np.float64)


def from_dev(b, t, shape):
    if t == "bf16":
        v = (np.frombuffer(b, np.uint16).astype(np.uint32) << 16).view(np.float32)
    else:
        v = np.frombuffer(b, {"f64": np.float64, "f32": np.float32, "f16": np.float16}[t])
    return v.astype(np.float64).reshape(shape)


def store(x, order, ld, batch_stride=None):
    """x (batch, rows, cols) as a flat buffer: column-major (ld >= rows) or row-major (ld >= cols)"""
    bsz, r, c = x.shape
    per = (ld * c) if order == 0 else (ld * r)
    bs = batch_stride if batch_stride is not None else per
    buf = np.zeros(bs * (bsz - 1) + per)
    for b in range(bsz):
        for i in range(r):
            for j in range(c):
                buf[b * bs + (j * ld + i if order == 0 else i * ld + j)] = x[b, i, j]
    return buf


def load(buf, order, ld, shape, bs):
    bsz, r, c = shape
    x = np.zeros(shape)
    for b in range(bsz):
        for i in range(r):
            for j in range(c):
                x[b, i, j] = buf[b * bs + (j * ld + i if order == 0 else i * ld + j)]
    return x


class Lt:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        l = self.l = self.cu.l
        l.cublasLtMatmulDescCreate.argtypes = [c_void_p, c_int, c_int]
        l.cublasLtMatmulDescSetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t]
        l.cublasLtMatmulDescGetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t, c_void_p]
        l.cublasLtMatrixLayoutCreate.argtypes = [c_void_p, c_int, c_uint64, c_uint64, c_int64]
        l.cublasLtMatrixLayoutSetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t]
        l.cublasLtMatrixLayoutGetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t, c_void_p]
        l.cublasLtMatmulPreferenceSetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t]
        l.cublasLtMatmulAlgoGetHeuristic.argtypes = [c_void_p] * 7 + [c_int, c_void_p, c_void_p]
        l.cublasLtMatmul.argtypes = [c_void_p] * 12 + [c_void_p, c_void_p, c_size_t, c_void_p]
        l.cublasLtGetVersion.restype = c_size_t
        self.h = c_void_p()
        self.ok(l.cublasLtCreate(ctypes.byref(self.h)), "cublasLtCreate")

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d: %s" % (what, r, self.cu.last_error()))

    def set(self, f, obj, attr, v, ctype):
        x = ctype(v)
        self.ok(getattr(self.l, f)(obj, attr, ctypes.byref(x), ctypes.sizeof(x)), f)

    def layout(self, t, rows, cols, ld, order, batch, bstride):
        h = c_void_p()
        self.ok(self.l.cublasLtMatrixLayoutCreate(ctypes.byref(h), CODES[t], rows, cols, ld), "LayoutCreate")
        self.set("cublasLtMatrixLayoutSetAttribute", h, ORDER, order, ctypes.c_int32)
        if batch > 1:
            self.set("cublasLtMatrixLayoutSetAttribute", h, BATCH_COUNT, batch, ctypes.c_int32)
            self.set("cublasLtMatrixLayoutSetAttribute", h, STRIDED_BATCH_OFFSET, bstride, ctypes.c_int64)
        return h


def gelu(x):
    return 0.5 * x * (1 + np.tanh(0.7978845608028654 * (x + 0.044715 * x ** 3)))


CASES = []


def run_case(lt, at, ct, m, n, k, ta, tb, order, pad, batch, epi, alpha, beta, inplace, seed):
    rng = np.random.default_rng(seed)
    A = rng.standard_normal((batch,) + ((m, k) if not ta else (k, m)))
    B = rng.standard_normal((batch,) + ((k, n) if not tb else (n, k)))
    C = rng.standard_normal((batch, m, n))
    if beta == 0:
        C[:] = np.nan  # beta 0: C is not read
    bias = rng.standard_normal((batch, m))
    if at == "i8":
        A, B = rng.integers(-128, 128, A.shape).astype(np.float64), rng.integers(-128, 128, B.shape).astype(np.float64)
    lda_rows = (A.shape[1] if order == 0 else A.shape[2]) + pad
    ldb = (B.shape[1] if order == 0 else B.shape[2]) + pad
    ldc = (m if order == 0 else n) + pad
    sa = lda_rows * (A.shape[2] if order == 0 else A.shape[1]) + 3
    sb = ldb * (B.shape[2] if order == 0 else B.shape[1]) + 5
    sc = ldc * (n if order == 0 else m) + 7
    Ab, Ar = to_dev(store(A, order, lda_rows, sa), at)
    Bb, Br = to_dev(store(B, order, ldb, sb), at)
    Cb, Cr = to_dev(store(C, order, ldc, sc), ct)
    biasb, biasr = to_dev(bias.reshape(-1), ct)
    Ar, Br, Cr = load(Ar, order, lda_rows, A.shape, sa), load(Br, order, ldb, B.shape, sb), load(Cr, order, ldc, C.shape, sc)
    pa, pb, pc = lt.cu.alloc(Ab), lt.cu.alloc(Bb), lt.cu.alloc(Cb)
    pd = pc if inplace else lt.cu.alloc(bytes(len(Cb)))
    pbias = lt.cu.alloc(biasb)
    st = "f64" if at == "f64" else "f32"
    desc = c_void_p()
    lt.ok(lt.l.cublasLtMatmulDescCreate(ctypes.byref(desc), COMPUTE[at], CODES[st]), "DescCreate")
    lt.set("cublasLtMatmulDescSetAttribute", desc, TRANSA, int(ta), ctypes.c_int32)
    lt.set("cublasLtMatmulDescSetAttribute", desc, TRANSB, int(tb), ctypes.c_int32)
    lt.set("cublasLtMatmulDescSetAttribute", desc, EPILOGUE, EPI[epi], ctypes.c_uint32)
    if "bias" in epi:
        lt.set("cublasLtMatmulDescSetAttribute", desc, BIAS_POINTER, pbias, ctypes.c_uint64)
        lt.set("cublasLtMatmulDescSetAttribute", desc, BIAS_BATCH_STRIDE, m, ctypes.c_int64)
    la = lt.layout(at, A.shape[1], A.shape[2], lda_rows, order, batch, sa)
    lb = lt.layout(at, B.shape[1], B.shape[2], ldb, order, batch, sb)
    lc = lt.layout(ct, m, n, ldc, order, batch, sc)
    pref = c_void_p()
    lt.ok(lt.l.cublasLtMatmulPreferenceCreate(ctypes.byref(pref)), "PrefCreate")
    res = ctypes.create_string_buffer(96)
    cnt = c_int()
    lt.ok(lt.l.cublasLtMatmulAlgoGetHeuristic(lt.h, desc, la, lb, lc, lc, pref, 1, res, ctypes.byref(cnt)), "Heuristic")
    sc_t = ctypes.c_double if st == "f64" else ctypes.c_float
    al, be = sc_t(alpha), sc_t(beta)
    lt.ok(lt.l.cublasLtMatmul(lt.h, desc, ctypes.byref(al), pa, la, pb, lb, ctypes.byref(be), pc, lc, pd, lc, res, None,
                              0, None), "cublasLtMatmul")
    got = load(from_dev(lt.cu.read(pd, len(Cb)), ct, (-1,)), order, ldc, C.shape, sc)
    opA = Ar.transpose(0, 2, 1) if ta else Ar
    opB = Br.transpose(0, 2, 1) if tb else Br
    want = alpha * opA @ opB + (beta * Cr if beta else 0)
    if "bias" in epi:
        want = want + biasr.reshape(batch, m)[:, :, None]
    if "relu" in epi:
        want = np.maximum(want, 0)
    if "gelu" in epi:
        want = gelu(want)
    for h in (la, lb, lc):
        lt.l.cublasLtMatrixLayoutDestroy(h)
    lt.l.cublasLtMatmulDescDestroy(desc)
    lt.l.cublasLtMatmulPreferenceDestroy(pref)
    err = np.max(np.abs(got - want)) / max(1.0, np.max(np.abs(want)))
    tol = {"f64": 1e-12, "f32": 2e-5 * np.sqrt(k)}.get(ct, 2e-3 if ct == "f16" else 1.6e-2)
    if at in ("f16", "bf16", "i8") and ct == "f32":
        tol = 2e-5 * np.sqrt(k)
    return err + (cnt.value != 1), tol


def add(name, **kw):
    def f(lt, kw=kw, name=name):
        return run_case(lt, **kw)
    CASES.append(f)


i = 0
for (at, ct), order, (ta, tb), epi in itertools.product(
        (("f32", "f32"), ("f64", "f64"), ("f16", "f16"), ("f16", "f32"), ("bf16", "bf16"), ("bf16", "f32")),
        (0, 1), ((False, False), (True, False), (False, True), (True, True)),
        ("default", "relu", "bias", "relu_bias", "gelu", "gelu_bias")):
    i += 1
    m, n, k = (37, 21, 45) if i % 3 else (64, 32, 16)
    batch = 1 if i % 4 else 3
    pad = (i * 7) % 5
    inplace = i % 5 == 0
    beta = 0.0 if i % 6 == 1 else (1.0 if i % 6 == 2 else -0.75)
    add("%s_%s_%s_t%d%d_%s_b%d" % (at, ct, "row" if order else "col", ta, tb, epi, batch), at=at, ct=ct, m=m, n=n, k=k,
        ta=ta, tb=tb, order=order, pad=pad, batch=batch, epi=epi, alpha=1.25, beta=beta, inplace=inplace, seed=i)

# int8 A / B into an f32 C / D (CUBLAS_COMPUTE_32F, f32 scale), epilogues included
for j, (order, (ta, tb), epi) in enumerate(itertools.product((0, 1), ((False, False), (True, True)),
                                                             ("default", "relu_bias", "gelu"))):
    add("i8_f32_%s_t%d%d_%s" % ("row" if order else "col", ta, tb, epi), at="i8", ct="f32", m=(37, 64)[j % 2],
        n=(21, 32)[j % 2], k=(45, 96)[j % 2], ta=ta, tb=tb, order=order, pad=j % 3, batch=1 if j % 4 else 2, epi=epi,
        alpha=1.25, beta=(0.0, -0.75)[j % 2], inplace=j == 3, seed=200 + j)

def run_i8(lt, m, n, k, ta, tb, order, pad, batch, alpha, beta, inplace, seed, name="i8"):
    """int8 A / B, int32 C / D, CUBLAS_COMPUTE_32I and an int32 scale type: exact; the epilogue and an f32 scale type
    are refused (NOT_SUPPORTED)"""
    rng = np.random.default_rng(seed)
    A = rng.integers(-128, 128, (batch,) + ((m, k) if not ta else (k, m))).astype(np.float64)
    B = rng.integers(-128, 128, (batch,) + ((k, n) if not tb else (n, k))).astype(np.float64)
    C = rng.integers(-5000, 5000, (batch, m, n)).astype(np.float64)
    lda = (A.shape[1] if order == 0 else A.shape[2]) + pad
    ldb = (B.shape[1] if order == 0 else B.shape[2]) + pad
    ldc = (m if order == 0 else n) + pad
    sa = lda * (A.shape[2] if order == 0 else A.shape[1]) + 3
    sb = ldb * (B.shape[2] if order == 0 else B.shape[1]) + 5
    sc = ldc * (n if order == 0 else m) + 7
    Ab = store(A, order, lda, sa).astype(np.int8).tobytes()
    Bb = store(B, order, ldb, sb).astype(np.int8).tobytes()
    Cb = store(C, order, ldc, sc).astype(np.int32).tobytes()
    pa, pb, pc = lt.cu.alloc(Ab), lt.cu.alloc(Bb), lt.cu.alloc(Cb)
    pd = pc if inplace else lt.cu.alloc(bytes(len(Cb)))
    desc = c_void_p()
    lt.ok(lt.l.cublasLtMatmulDescCreate(ctypes.byref(desc), 72, CODES["i32"]), "DescCreate")
    lt.set("cublasLtMatmulDescSetAttribute", desc, TRANSA, int(ta), ctypes.c_int32)
    lt.set("cublasLtMatmulDescSetAttribute", desc, TRANSB, int(tb), ctypes.c_int32)
    la = lt.layout("i8", A.shape[1], A.shape[2], lda, order, batch, sa)
    lb = lt.layout("i8", B.shape[1], B.shape[2], ldb, order, batch, sb)
    lc = lt.layout("i32", m, n, ldc, order, batch, sc)
    pref = c_void_p()
    lt.ok(lt.l.cublasLtMatmulPreferenceCreate(ctypes.byref(pref)), "PrefCreate")
    res = ctypes.create_string_buffer(96)
    cnt = c_int()
    lt.ok(lt.l.cublasLtMatmulAlgoGetHeuristic(lt.h, desc, la, lb, lc, lc, pref, 1, res, ctypes.byref(cnt)), "Heuristic")
    al, be = ctypes.c_int32(alpha), ctypes.c_int32(beta)
    lt.ok(lt.l.cublasLtMatmul(lt.h, desc, ctypes.byref(al), pa, la, pb, lb, ctypes.byref(be), pc, lc, pd, lc, res, None,
                              0, None), "cublasLtMatmul")
    got = load(np.frombuffer(lt.cu.read(pd, len(Cb)), np.int32).astype(np.float64), order, ldc, C.shape, sc)
    opA = A.transpose(0, 2, 1) if ta else A
    opB = B.transpose(0, 2, 1) if tb else B
    want = alpha * np.einsum("bij,bjk->bik", opA.astype(np.int64), opB.astype(np.int64)) + beta * C.astype(np.int64)
    bad = np.count_nonzero(got != want) + (cnt.value != 1)
    # refused: an epilogue, and a float scale type
    lt.set("cublasLtMatmulDescSetAttribute", desc, EPILOGUE, EPI["relu"], ctypes.c_uint32)
    bad += lt.l.cublasLtMatmul(lt.h, desc, ctypes.byref(al), pa, la, pb, lb, ctypes.byref(be), pc, lc, pd, lc, None,
                               None, 0, None) != 15
    desc2 = c_void_p()
    lt.ok(lt.l.cublasLtMatmulDescCreate(ctypes.byref(desc2), 72, CODES["f32"]), "DescCreate")
    lt.set("cublasLtMatmulDescSetAttribute", desc2, TRANSA, int(ta), ctypes.c_int32)
    lt.set("cublasLtMatmulDescSetAttribute", desc2, TRANSB, int(tb), ctypes.c_int32)
    bad += lt.l.cublasLtMatmul(lt.h, desc2, ctypes.byref(al), pa, la, pb, lb, ctypes.byref(be), pc, lc, pd, lc, None,
                               None, 0, None) != 15
    for h in (la, lb, lc):
        lt.l.cublasLtMatrixLayoutDestroy(h)
    lt.l.cublasLtMatmulDescDestroy(desc)
    lt.l.cublasLtMatmulDescDestroy(desc2)
    lt.l.cublasLtMatmulPreferenceDestroy(pref)
    return float(bad), 0.5


for j, (order, (ta, tb)) in enumerate(itertools.product((0, 1), ((False, False), (True, False), (False, True),
                                                                  (True, True)))):
    m, n, k = (37, 21, 45) if j % 2 else (64, 32, 96)
    add_i8 = lambda kw, nm: CASES.append(lambda lt, kw=kw, name=nm: run_i8(lt, **kw))
    add_i8(dict(m=m, n=n, k=k, ta=ta, tb=tb, order=order, pad=j % 3, batch=1 if j % 3 else 2, alpha=1 + j % 2,
                beta=(0, 1, -2)[j % 3], inplace=j == 5, seed=100 + j),
           "i8_i32_%s_t%d%d" % ("row" if order else "col", ta, tb))


def api(lt, name="api"):
    e = float(lt.l.cublasLtGetVersion() <= 0)
    lay = lt.layout("f32", 5, 7, 9, 1, 1, 0)
    v, w = ctypes.c_int64(), c_size_t()
    lt.ok(lt.l.cublasLtMatrixLayoutGetAttribute(lay, 4, ctypes.byref(v), 8, ctypes.byref(w)), "LayoutGet")
    e += float(v.value != 9 or w.value != 8)
    o = ctypes.c_int32()
    lt.ok(lt.l.cublasLtMatrixLayoutGetAttribute(lay, ORDER, ctypes.byref(o), 4, None), "LayoutGet order")
    e += float(o.value != 1)
    desc = c_void_p()
    lt.ok(lt.l.cublasLtMatmulDescCreate(ctypes.byref(desc), 68, 0), "DescCreate")
    lt.set("cublasLtMatmulDescSetAttribute", desc, EPILOGUE, EPI["relu"], ctypes.c_uint32)
    ep = ctypes.c_uint32()
    lt.ok(lt.l.cublasLtMatmulDescGetAttribute(desc, EPILOGUE, ctypes.byref(ep), 4, ctypes.byref(w)), "DescGet")
    e += float(ep.value != 2 or w.value != 4)
    # mismatched shapes
    a, b, c = lt.layout("f32", 4, 5, 4, 0, 1, 0), lt.layout("f32", 6, 3, 6, 0, 1, 0), lt.layout("f32", 4, 3, 4, 0, 1, 0)
    one = ctypes.c_float(1)
    p = lt.cu.alloc(bytes(256))
    e += float(lt.l.cublasLtMatmul(lt.h, desc, ctypes.byref(one), p, a, p, b, ctypes.byref(one), p, c, p, c, None, None,
                                   0, None) != 7)  # INVALID_VALUE
    for h in (lay, a, b, c):
        lt.l.cublasLtMatrixLayoutDestroy(h)
    lt.l.cublasLtMatmulDescDestroy(desc)
    return e, 0.0


CASES.append(api)


def algos(lt, name="algos"):
    """the algorithm API: AlgoGetIds / AlgoInit (one algorithm, id 0, for the supported types), configuration
    attributes set and read back, capability attributes, AlgoCheck (and its refusals), Matmul run with the
    initialized algorithm, and the heuristic's NOT_SUPPORTED for unsupported types"""
    l, e = lt.l, 0.0
    l.cublasLtMatmulAlgoGetIds.argtypes = [c_void_p] + [c_int] * 7 + [c_void_p, c_void_p]
    l.cublasLtMatmulAlgoInit.argtypes = [c_void_p] + [c_int] * 7 + [c_void_p]
    l.cublasLtMatmulAlgoCheck.argtypes = [c_void_p] * 8
    l.cublasLtMatmulAlgoCapGetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t, c_void_p]
    l.cublasLtMatmulAlgoConfigSetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t]
    l.cublasLtMatmulAlgoConfigGetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t, c_void_p]
    ids, cnt = (c_int * 4)(-1, -1, -1, -1), c_int(-1)
    lt.ok(l.cublasLtMatmulAlgoGetIds(lt.h, 68, 0, 0, 0, 0, 0, 4, ids, ctypes.byref(cnt)), "GetIds")
    e += float(cnt.value != 1 or ids[0] != 0)
    lt.ok(l.cublasLtMatmulAlgoGetIds(lt.h, 68, 4, 4, 4, 4, 4, 4, ids, ctypes.byref(cnt)), "GetIds complex")
    e += float(cnt.value != 0)
    algo = (ctypes.c_uint64 * 8)(*([7] * 8))
    lt.ok(l.cublasLtMatmulAlgoInit(lt.h, 68, 0, 0, 0, 0, 0, 0, algo), "AlgoInit")
    e += float(any(algo))
    e += float(l.cublasLtMatmulAlgoInit(lt.h, 68, 0, 0, 0, 0, 0, 3, algo) != 7)
    # configuration: set and read back, the two 16-bit shape ids independently
    for attr, v, ct in ((2, 4, ctypes.c_uint32), (6, 9, ctypes.c_uint32), (7, 5, ctypes.c_uint16),
                        (8, 3, ctypes.c_uint16)):
        lt.set("cublasLtMatmulAlgoConfigSetAttribute", algo, attr, v, ct)
    for attr, v, ct in ((2, 4, ctypes.c_uint32), (6, 9, ctypes.c_uint32), (7, 5, ctypes.c_uint16),
                        (8, 3, ctypes.c_uint16), (0, 0, ctypes.c_int32)):
        x, w = ct(), c_size_t()
        lt.ok(l.cublasLtMatmulAlgoConfigGetAttribute(algo, attr, ctypes.byref(x), ctypes.sizeof(x), ctypes.byref(w)),
              "ConfigGet %d" % attr)
        e += float(x.value != v or w.value != ctypes.sizeof(x))
    bad = ctypes.c_int32(2)
    e += float(l.cublasLtMatmulAlgoConfigSetAttribute(algo, 0, ctypes.byref(bad), 4) != 7)  # only id 0
    # capabilities
    w = c_size_t()
    lt.ok(l.cublasLtMatmulAlgoCapGetAttribute(algo, 6, None, 0, ctypes.byref(w)), "TILE_IDS size")
    e += float(w.value != 4)
    m = ctypes.c_uint32()
    lt.ok(l.cublasLtMatmulAlgoCapGetAttribute(algo, 12, ctypes.byref(m), 4, None), "EPILOGUE_MASK")
    e += float(m.value != 1 | 2 | 4 | 32)
    lt.ok(l.cublasLtMatmulAlgoCapGetAttribute(algo, 3, ctypes.byref(m), 4, None), "STRIDED_BATCH")
    e += float(m.value != 1)
    # AlgoCheck and Matmul with the algorithm: f32 37 x 21 x 45
    mm, nn, kk = 37, 21, 45
    A = np.random.default_rng(5).standard_normal((kk, mm)).astype(np.float32)
    B = np.random.default_rng(6).standard_normal((nn, kk)).astype(np.float32)
    pa, pb, pd = lt.cu.alloc(A.tobytes()), lt.cu.alloc(B.tobytes()), lt.cu.alloc(bytes(4 * mm * nn))
    desc = c_void_p()
    lt.ok(l.cublasLtMatmulDescCreate(ctypes.byref(desc), 68, 0), "DescCreate")
    la, lb, lc = lt.layout("f32", mm, kk, mm, 0, 1, 0), lt.layout("f32", kk, nn, kk, 0, 1, 0), lt.layout("f32", mm, nn, mm, 0, 1, 0)
    res = ctypes.create_string_buffer(96)
    lt.ok(l.cublasLtMatmulAlgoCheck(lt.h, desc, la, lb, lc, lc, algo, res), "AlgoCheck")
    ws = ctypes.c_size_t.from_buffer(res, 64).value
    state = ctypes.c_int.from_buffer(res, 72).value
    e += float(ws != 0 or state != 0 or bytes(res[:64]) != bytes(algo))
    e += float(l.cublasLtMatmulAlgoCheck(lt.h, desc, lb, la, lc, lc, algo, res) != 7)  # mismatched shapes
    one, zero = ctypes.c_float(1), ctypes.c_float(0)
    lt.ok(l.cublasLtMatmul(lt.h, desc, ctypes.byref(one), pa, la, pb, lb, ctypes.byref(zero), pd, lc, pd, lc, algo, None,
                           0, None), "Matmul with algo")
    got = np.frombuffer(lt.cu.read(pd, 4 * mm * nn), np.float32).reshape(nn, mm).T
    want = A.T.astype(np.float64) @ B.T.astype(np.float64)
    e += float(np.max(np.abs(got - want)) / np.max(np.abs(want)) > 1e-5)
    # the heuristic refuses unsupported types: no result
    lz = lt.layout("f16", mm, nn, mm, 0, 1, 0)  # f32 A / B with an f16 C / D: not a supported combination
    pref = c_void_p()
    lt.ok(l.cublasLtMatmulPreferenceCreate(ctypes.byref(pref)), "PrefCreate")
    cnt = c_int(-1)
    r = l.cublasLtMatmulAlgoGetHeuristic(lt.h, desc, la, lb, lz, lz, pref, 1, res, ctypes.byref(cnt))
    e += float(r != 15 or cnt.value != 0)
    for hh in (la, lb, lc, lz):
        l.cublasLtMatrixLayoutDestroy(hh)
    l.cublasLtMatmulDescDestroy(desc)
    l.cublasLtMatmulPreferenceDestroy(pref)
    return e, 0.0


CASES.append(algos)


def transform(lt, name="matrix_transform"):
    """cublasLtMatrixTransform: C = alpha op(A) + beta op(B) for f32 / f64 with COL / ROW layouts (an order
    conversion with B absent), transposes, padded leading dimensions, strided batches, device scalars; the
    descriptor's attributes read back"""
    l, e = lt.l, 0.0
    l.cublasLtMatrixTransformDescCreate.argtypes = [c_void_p, c_int]
    l.cublasLtMatrixTransformDescSetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t]
    l.cublasLtMatrixTransformDescGetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t, c_void_p]
    l.cublasLtMatrixTransform.argtypes = [c_void_p] * 11
    rng = np.random.default_rng(31)
    for t, (ta, tb), (oa, ob, oc), with_b, batch, dev in (
            ("f32", (0, 0), (0, 1, 1), False, 1, False), ("f64", (1, 0), (1, 0, 0), True, 1, False),
            ("f32", (0, 1), (1, 1, 0), True, 3, True), ("f64", (1, 1), (0, 0, 1), True, 2, False)):
        m, n = 13, 9
        dt = np.float32 if t == "f32" else np.float64
        A = rng.standard_normal((batch, m, n) if ta == 0 else (batch, n, m))
        B = rng.standard_normal((batch, m, n) if tb == 0 else (batch, n, m))
        C = rng.standard_normal((batch, m, n))
        lda = (A.shape[1] if oa == 0 else A.shape[2]) + 2
        ldb = (B.shape[1] if ob == 0 else B.shape[2]) + 1
        ldc = (m if oc == 0 else n) + 3
        sa, sb, sc = lda * (A.shape[2] if oa == 0 else A.shape[1]) + 5, ldb * (B.shape[2] if ob == 0 else B.shape[1]) + 2, ldc * (n if oc == 0 else m) + 4
        Ab, Bb, Cb = (store(x, o, ld, s_).astype(dt) for x, o, ld, s_ in ((A, oa, lda, sa), (B, ob, ldb, sb), (C, oc, ldc, sc)))
        pa, pb, pc = lt.cu.alloc(Ab.tobytes()), lt.cu.alloc(Bb.tobytes()), lt.cu.alloc(Cb.tobytes())
        la = lt.layout(t, A.shape[1], A.shape[2], lda, oa, batch, sa)
        lb = lt.layout(t, B.shape[1], B.shape[2], ldb, ob, batch, sb)
        lc = lt.layout(t, m, n, ldc, oc, batch, sc)
        d = c_void_p()
        lt.ok(l.cublasLtMatrixTransformDescCreate(ctypes.byref(d), CODES[t]), "TransformDescCreate")
        lt.set("cublasLtMatrixTransformDescSetAttribute", d, 2, ta, ctypes.c_int32)
        lt.set("cublasLtMatrixTransformDescSetAttribute", d, 3, tb, ctypes.c_int32)
        x, w = ctypes.c_int32(), c_size_t()
        lt.ok(l.cublasLtMatrixTransformDescGetAttribute(d, 2, ctypes.byref(x), 4, ctypes.byref(w)), "TransformDescGet")
        e += float(x.value != ta or w.value != 4)
        alpha, beta = 1.5, (-0.5 if with_b else 0.0)
        sct = ctypes.c_float if t == "f32" else ctypes.c_double
        if dev:
            lt.set("cublasLtMatrixTransformDescSetAttribute", d, 1, 1, ctypes.c_int32)
            al = c_void_p(lt.cu.alloc(np.array([alpha], dt).tobytes()))
            be = c_void_p(lt.cu.alloc(np.array([beta], dt).tobytes()))
        else:
            ah, bh = sct(alpha), sct(beta)
            al, be = ctypes.cast(ctypes.byref(ah), c_void_p), ctypes.cast(ctypes.byref(bh), c_void_p)
        lt.ok(l.cublasLtMatrixTransform(lt.h, d, al, pa, la, be, pb if with_b else None, lb if with_b else None, pc, lc,
                                        None), "MatrixTransform")
        got = load(np.frombuffer(lt.cu.read(pc, Cb.nbytes), dt).astype(np.float64), oc, ldc, C.shape, sc)
        Ar = load(Ab.astype(np.float64), oa, lda, A.shape, sa)
        Br = load(Bb.astype(np.float64), ob, ldb, B.shape, sb)
        want = alpha * (Ar.transpose(0, 2, 1) if ta else Ar)
        if with_b:
            want = want + beta * (Br.transpose(0, 2, 1) if tb else Br)
        e = max(e, float(np.max(np.abs(got - want)) / np.max(np.abs(want))) / (1e-6 if t == "f32" else 1e-14))
        # the gaps between C's matrices are left as they were
        mask = np.ones(Cb.size, bool)
        for q in range(batch):
            for i in range(m):
                for j in range(n):
                    mask[q * sc + (j * ldc + i if oc == 0 else i * ldc + j)] = False
        e += float(not np.array_equal(np.frombuffer(lt.cu.read(pc, Cb.nbytes), dt)[mask], Cb[mask]))
        for h in (la, lb, lc):
            l.cublasLtMatrixLayoutDestroy(h)
        l.cublasLtMatrixTransformDescDestroy(d)
    return e, 1.0


CASES.append(transform)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    lt = Lt(a.lib)
    npass = nfail = 0
    for c in CASES:
        name = c.__defaults__[-1]
        if a.k and a.k not in name:
            continue
        try:
            e, t = c(lt)
            ok = e <= t
        except Exception:  # noqa: BLE001
            traceback.print_exc()
            e, t, ok = float("nan"), 0.0, False
        npass += ok
        nfail += not ok
        if a.v or not ok:
            print("%-6s %-44s err %.3g (tol %.3g)" % ("PASS" if ok else "FAIL", name, e, t), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
