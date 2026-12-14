#!/usr/bin/env python3
"""ZLUDA's cuBLASLt matmul (src/blaslt.rs) against numpy, from the dreamy-clarke line (test_blaslt.py has the larger
sweep).

Types f32 / f64 / f16 / bf16 (and f16 inputs with f32 output), every transpose, column- and row-major layouts
mixed, C != D and C == D, strided batches with a broadcast operand, device-pointer alpha / beta, the bias / ReLU /
GELU epilogues, the heuristic query, attribute round trips and the documented errors.

  test_blaslt_extra.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import math
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_void_p, c_int, c_int64, c_uint64, c_size_t = (ctypes.c_void_p, ctypes.c_int, ctypes.c_int64, ctypes.c_uint64,
                                                ctypes.c_size_t)
R32F, R64F, R16F, R16BF = 0, 1, 2, 14
COMPUTE_32F, COMPUTE_64F = 68, 70
DESC_POINTER_MODE, DESC_TRANSA, DESC_TRANSB, DESC_EPILOGUE, DESC_BIAS_POINTER = 2, 3, 4, 7, 8
DESC_BIAS_BATCH_STRIDE = 10
LAYOUT_ORDER, LAYOUT_BATCH_COUNT, LAYOUT_STRIDED_BATCH_OFFSET = 1, 5, 6
EPI = {"default": 1, "relu": 2, "bias": 4, "relu_bias": 6, "gelu": 32, "gelu_bias": 36}
CASES = []


def case(f):
    CASES.append(f)
    return f


def to_bf16(x):
    b = np.asarray(x, dtype=np.float32).view(np.uint32).astype(np.uint64)
    return ((b + 0x7FFF + ((b >> 16) & 1)) >> 16).astype(np.uint16)


def from_bf16(u):
    return (np.asarray(u, dtype=np.uint32) << 16).view(np.float32)


# (cuda type, numpy storage dtype, encode, decode, tolerance)
TY = {
    R32F: (np.float32, lambda x: x.astype(np.float32), lambda x: x.astype(np.float64), 1e-4),
    R64F: (np.float64, lambda x: x.astype(np.float64), lambda x: x, 1e-11),
    R16F: (np.float16, lambda x: x.astype(np.float16), lambda x: x.astype(np.float64), 2e-2),
    R16BF: (np.uint16, to_bf16, lambda x: from_bf16(x).astype(np.float64), 6e-2),
}


class Lt:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = l = self.cu.l
        l.cublasLtMatrixLayoutCreate.argtypes = [c_void_p, ctypes.c_uint32, c_uint64, c_uint64, c_int64]
        l.cublasLtMatmulDescCreate.argtypes = [c_void_p, c_int, ctypes.c_uint32]
        for f in ("cublasLtMatmulDescSetAttribute", "cublasLtMatrixLayoutSetAttribute",
                  "cublasLtMatmulPreferenceSetAttribute"):
            getattr(l, f).argtypes = [c_void_p, c_int, c_void_p, c_size_t]
        l.cublasLtMatmulDescGetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t, c_void_p]
        l.cublasLtMatmul.argtypes = [c_void_p] * 16
        l.cublasLtMatmulAlgoGetHeuristic.argtypes = [c_void_p] * 7 + [c_int, c_void_p, c_void_p]
        l.cublasLtGetVersion.restype = c_size_t
        self.h = c_void_p()
        self.ok(l.cublasLtCreate(ctypes.byref(self.h)), "cublasLtCreate")
        self.rng = np.random.default_rng(3)

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def attr(self, f, obj, a, v):
        self.ok(getattr(self.l, f)(obj, a, ctypes.byref(v), ctypes.sizeof(v)), f)

    def layout(self, ty, rows, cols, row_major, batch=1, stride=0, ld=None):
        ld = ld or (cols if row_major else rows)
        p = c_void_p()
        self.ok(self.l.cublasLtMatrixLayoutCreate(ctypes.byref(p), ty, rows, cols, ld), "layout")
        if row_major:
            self.attr("cublasLtMatrixLayoutSetAttribute", p, LAYOUT_ORDER, ctypes.c_int32(1))
        if batch != 1 or stride:
            self.attr("cublasLtMatrixLayoutSetAttribute", p, LAYOUT_BATCH_COUNT, ctypes.c_int32(batch))
            self.attr("cublasLtMatrixLayoutSetAttribute", p, LAYOUT_STRIDED_BATCH_OFFSET, c_int64(stride))
        return p, ld

    def put(self, x, ty, row_major, ld):
        """a logical matrix (batch, rows, cols) in storage order with leading dimension ld"""
        enc = TY[ty][1](x)
        b, r, c = x.shape
        if row_major:
            st = np.zeros((b, r, ld), dtype=enc.dtype)
            st[:, :, :c] = enc
        else:
            st = np.zeros((b, c, ld), dtype=enc.dtype)
            st[:, :, :r] = enc.transpose(0, 2, 1)
        return self.cu.alloc(st.tobytes()), st[0].size

    def get(self, p, ty, shape, row_major, ld):
        b, r, c = shape
        dt = TY[ty][0]
        outer = r if row_major else c
        st = np.frombuffer(self.cu.read(p, b * outer * ld * np.dtype(dt).itemsize), dtype=dt).reshape(b, outer, ld)
        x = TY[ty][2](st)
        return x[:, :, :c] if row_major else x[:, :, :r].transpose(0, 2, 1)


def matmul(s, m, n, k, ab_ty=R32F, cd_ty=R32F, compute=COMPUTE_32F, ta=0, tb=0, orders=(False,) * 4, batch=1,
           bcast_a=False, alpha=1.5, beta=0.5, same_cd=False, epi="default", device_scalars=False, bias_batched=False,
           scale_in=1.0):
    rng = s.rng
    a_rows, a_cols = (m, k) if ta == 0 else (k, m)
    b_rows, b_cols = (k, n) if tb == 0 else (n, k)
    na = 1 if bcast_a else batch
    A = TY[ab_ty][2](TY[ab_ty][1](scale_in * rng.standard_normal((na, a_rows, a_cols))))
    B = TY[ab_ty][2](TY[ab_ty][1](rng.standard_normal((batch, b_rows, b_cols))))
    C = TY[cd_ty][2](TY[cd_ty][1](rng.standard_normal((batch, m, n))))
    lay = []
    for (x, ty, ro, nb) in ((A, ab_ty, orders[0], na), (B, ab_ty, orders[1], batch), (C, cd_ty, orders[2], batch)):
        b, r, c = x.shape
        ld = (c if ro else r) + 3
        p, size = s.put(x, ty, ro, ld)
        stride = 0 if (nb == 1 and batch > 1) else size
        lay.append((p, s.layout(ty, r, c, ro, nb, stride if batch > 1 else 0, ld)[0], ld))
    if same_cd:
        dp, dl, dld = lay[2]
    else:
        dld = (n if orders[3] else m) + 1
        dp, _ = s.put(np.zeros((batch, m, n)), cd_ty, orders[3], dld)
        dl = s.layout(cd_ty, m, n, orders[3], batch, (m if orders[3] else n) * dld if batch > 1 else 0, dld)[0]
    scale_ty = R64F if compute == COMPUTE_64F else R32F
    desc = c_void_p()
    s.ok(s.l.cublasLtMatmulDescCreate(ctypes.byref(desc), compute, scale_ty), "desc")
    s.attr("cublasLtMatmulDescSetAttribute", desc, DESC_TRANSA, ctypes.c_int32(ta))
    s.attr("cublasLtMatmulDescSetAttribute", desc, DESC_TRANSB, ctypes.c_int32(tb))
    bias = None
    if epi != "default":
        s.attr("cublasLtMatmulDescSetAttribute", desc, DESC_EPILOGUE, ctypes.c_uint32(EPI[epi]))
    if "bias" in epi:
        bias = TY[cd_ty][2](TY[cd_ty][1](rng.standard_normal((batch if bias_batched else 1, m))))
        bp = s.cu.alloc(TY[cd_ty][1](bias).tobytes())
        s.attr("cublasLtMatmulDescSetAttribute", desc, DESC_BIAS_POINTER, c_uint64(bp))
        if bias_batched:
            s.attr("cublasLtMatmulDescSetAttribute", desc, DESC_BIAS_BATCH_STRIDE, ctypes.c_int64(m))
    sdt = np.float64 if scale_ty == R64F else np.float32
    al, be = np.array([alpha], dtype=sdt), np.array([beta], dtype=sdt)
    if device_scalars:
        s.attr("cublasLtMatmulDescSetAttribute", desc, DESC_POINTER_MODE, ctypes.c_int32(1))
        alp, bep = s.cu.alloc(al.tobytes()), s.cu.alloc(be.tobytes())
    else:
        alp, bep = al.ctypes.data, be.ctypes.data
    # the heuristic answers one algorithm
    res = (ctypes.c_uint8 * 96)()
    cnt = c_int()
    s.ok(s.l.cublasLtMatmulAlgoGetHeuristic(s.h, desc, lay[0][1], lay[1][1], lay[2][1], dl, None, 4, res,
                                            ctypes.byref(cnt)), "heuristic")
    assert cnt.value == 1
    s.ok(s.l.cublasLtMatmul(s.h, desc, alp, lay[0][0], lay[0][1], lay[1][0], lay[1][1], bep, lay[2][0], lay[2][1], dp, dl,
                            res, None, 0, None), "cublasLtMatmul")
    D = s.get(dp, cd_ty, (batch, m, n), orders[3] if not same_cd else orders[2], dld)
    opA = A if ta == 0 else A.transpose(0, 2, 1)
    opB = B if tb == 0 else B.transpose(0, 2, 1)
    ref = alpha * np.matmul(opA, opB) + beta * C
    if bias is not None:
        ref = ref + bias[:, :, None]
    if "relu" in epi:
        ref = np.maximum(ref, 0)
    if "gelu" in epi:
        ref = 0.5 * ref * (1 + np.tanh(math.sqrt(2 / math.pi) * (ref + 0.044715 * ref ** 3)))
    tol = TY[cd_ty][3] if TY[cd_ty][3] > TY[ab_ty][3] else TY[ab_ty][3]
    err = float(np.max(np.abs(D - ref))) if D.size else 0.0
    scale = max(1.0, float(np.max(np.abs(ref)))) if ref.size else 1.0
    assert err <= tol * scale * max(4, k ** 0.5), "max error %g (scale %g)" % (err, scale)
    s.l.cublasLtMatmulDescDestroy(desc)


@case
def types(s):
    for ab, cd, comp in ((R32F, R32F, COMPUTE_32F), (R64F, R64F, COMPUTE_64F), (R16F, R16F, COMPUTE_32F),
                         (R16BF, R16BF, COMPUTE_32F), (R16F, R32F, COMPUTE_32F), (R16BF, R32F, COMPUTE_32F)):
        matmul(s, 37, 29, 41, ab, cd, comp)


@case
def transposes_and_orders(s):
    for ta in (0, 1):
        for tb in (0, 1):
            for orders in ((False,) * 4, (True,) * 4, (True, False, False, False), (False, True, True, True)):
                matmul(s, 19, 23, 17, ta=ta, tb=tb, orders=orders)


@case
def c_is_d(s):
    matmul(s, 16, 20, 12, same_cd=True)
    matmul(s, 16, 20, 12, same_cd=True, orders=(False, False, True, True))


@case
def batched(s):
    matmul(s, 8, 9, 10, batch=3)
    matmul(s, 8, 9, 10, batch=3, bcast_a=True, orders=(True, False, True, True))


@case
def device_scalars(s):
    matmul(s, 12, 12, 12, device_scalars=True, alpha=-0.75, beta=2.0)


@case
def epilogues(s):
    for epi in ("relu", "bias", "relu_bias", "gelu", "gelu_bias"):
        matmul(s, 14, 11, 9, epi=epi, beta=0.0)
        matmul(s, 14, 11, 9, epi=epi, orders=(True,) * 4)
    matmul(s, 14, 11, 9, R16F, R16F, epi="relu_bias")


@case
def epilogue_batches_types(s):
    """the epilogue kernel: a bias per batch (its batch stride), row-major D, f64 / bf16 / f16 GELU, and large values
    (the tanh form's exp overflows to infinity: GELU(x) is x, or 0)"""
    matmul(s, 37, 20, 16, epi="relu_bias", batch=3, bias_batched=True)
    matmul(s, 37, 20, 16, epi="gelu_bias", batch=2, bias_batched=True, orders=(True,) * 4)
    matmul(s, 21, 33, 12, R64F, R64F, COMPUTE_64F, epi="gelu_bias", batch=2, bias_batched=True)
    matmul(s, 21, 33, 12, R16BF, R16BF, epi="gelu")
    matmul(s, 40, 17, 24, R16F, R16F, epi="gelu_bias", orders=(False, True, True, True))
    matmul(s, 30, 30, 30, epi="gelu", scale_in=30.0, beta=0.0)


@case
def long_k(s):
    """few tiles of D and a long k (the GEMM split along k, then summed: src/blas.rs split_k) under every epilogue
    kind, transposes and row-major orders, beta 0 and not, f32 and f16 / bf16 inputs with an f32 D"""
    matmul(s, 20, 24, 512, epi="gelu_bias", beta=0.0)
    matmul(s, 37, 18, 1000, ta=1, epi="relu_bias")
    matmul(s, 16, 16, 1024, R16F, R32F, epi="bias", orders=(True, False, True, True))
    matmul(s, 30, 45, 768, R16BF, R32F, tb=1, epi="gelu", beta=0.0)
    matmul(s, 50, 40, 264, alpha=-0.5, beta=1.0)


@case
def attributes_and_errors(s):
    l = s.l
    desc = c_void_p()
    s.ok(l.cublasLtMatmulDescCreate(ctypes.byref(desc), COMPUTE_32F, R32F), "desc")
    s.attr("cublasLtMatmulDescSetAttribute", desc, DESC_TRANSA, ctypes.c_int32(1))
    v, w = ctypes.c_int32(), c_size_t()
    s.ok(l.cublasLtMatmulDescGetAttribute(desc, DESC_TRANSA, ctypes.byref(v), 4, ctypes.byref(w)), "get")
    assert v.value == 1 and w.value == 4
    s.ok(l.cublasLtMatmulDescGetAttribute(desc, DESC_TRANSA, None, 0, ctypes.byref(w)), "get size")
    assert w.value == 4
    # an unsupported epilogue (auxiliary output)
    s.attr("cublasLtMatmulDescSetAttribute", desc, DESC_EPILOGUE, ctypes.c_uint32(130))
    a, _ = s.layout(R32F, 4, 4, False)
    one = np.array([1.0], dtype=np.float32)
    p = s.cu.alloc(bytes(64))
    assert l.cublasLtMatmul(s.h, desc, one.ctypes.data, p, a, p, a, one.ctypes.data, p, a, p, a, None, None, 0,
                            None) == 15
    # mismatched shapes
    s.attr("cublasLtMatmulDescSetAttribute", desc, DESC_EPILOGUE, ctypes.c_uint32(1))
    bad, _ = s.layout(R32F, 5, 4, False)
    assert l.cublasLtMatmul(s.h, desc, one.ctypes.data, p, a, p, bad, one.ctypes.data, p, a, p, a, None, None, 0,
                            None) == 7
    assert l.cublasLtMatmul(None, desc, one.ctypes.data, p, a, p, a, one.ctypes.data, p, a, p, a, None, None, 0,
                            None) == 1
    assert l.cublasLtGetVersion() >= 120000
    l.cublasLtMatmulDescDestroy(desc)


@case
def random_sweep(s):
    """seeded random shapes (1 to 70, crossing the GEMM tiles), types, transposes, orders, batches, scalars and
    epilogues"""
    r = np.random.default_rng(17)
    combos = ((R32F, R32F, COMPUTE_32F), (R64F, R64F, COMPUTE_64F), (R16F, R16F, COMPUTE_32F),
              (R16BF, R16BF, COMPUTE_32F), (R16F, R32F, COMPUTE_32F))
    for _ in range(20):
        ab, cd, comp = combos[int(r.integers(0, len(combos)))]
        m, n, k = (int(r.integers(1, 70)) for _ in range(3))
        orders = tuple(bool(r.integers(0, 2)) for _ in range(3))
        orders = orders + (orders[2],)
        batch = int(r.integers(1, 4))
        epi = ("default", "relu", "bias", "gelu_bias")[int(r.integers(0, 4))]
        matmul(s, m, n, k, ab, cd, comp, ta=int(r.integers(0, 2)), tb=int(r.integers(0, 2)), orders=orders,
               batch=batch, bcast_a=batch > 1 and bool(r.integers(0, 2)), alpha=float(r.choice([1.0, -0.5, 2.0])),
               beta=float(r.choice([0.0, 1.0, 0.25])), same_cd=bool(r.integers(0, 2)), epi=epi)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Lt(a.lib)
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
