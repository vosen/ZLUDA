#!/usr/bin/env python3
"""ZLUDA's cuDNN (src/dnn.rs, dnn/gen_kernels.py) against numpy references: convolutions forward, backward data,
backward filter and bias (cross-correlation and convolution, padding, strides, dilation, groups, NCHW and NHWC
tensors and filters, 1x1 and 3-d filters, f32 / f64 / f16, alpha and beta), ConvolutionBiasActivationForward,
activations forward / backward, softmax (fast, accurate, log; instance and channel modes), pooling (max, average
with and without padding, 2-d and 3-d), OpTensor / AddTensor / SetTensor / ScaleTensor / TransformTensor,
ReduceTensor with indices, batch normalization (inference, training, backward; spatial and per activation),
dropout, and the descriptor queries.

  test_dnn.py [--lib LIB] [-k SUBSTR] [-v]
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

c_int, c_void_p, c_double, c_float, c_size_t = ctypes.c_int, ctypes.c_void_p, ctypes.c_double, ctypes.c_float, ctypes.c_size_t
FLOAT, DOUBLE, HALF = 0, 1, 2
NCHW, NHWC = 0, 1
DT = {np.float32: FLOAT, np.float64: DOUBLE, np.float16: HALF}
TOL = {np.float32: 2e-5, np.float64: 1e-12, np.float16: 4e-3}
rng = np.random.default_rng(2026)
CASES = []


def case(f):
    CASES.append(f)
    return f


def rel(got, want, scale=None):
    """the largest error over the largest |want| (or over scale's largest, when that is larger: a sum's error is
    relative to the sum of the magnitudes, not to the sum, which can cancel to almost nothing)"""
    got, want = np.asarray(got, np.float64), np.asarray(want, np.float64)
    if not want.size:
        return 0.0
    den = np.max(np.abs(want))
    if scale is not None:
        den = max(den, float(np.max(np.abs(scale))))
    return float(np.max(np.abs(got - want)) / max(den, 1e-30))


def sum_scale(op, af, ax, c0):
    """the magnitude a reduction's rounding is relative to: for sums and means, of the magnitudes"""
    if op == 0:
        return np.abs(af).sum(axis=ax, keepdims=True) + 0.5 * np.abs(c0)
    if op == 5:
        return np.abs(af).mean(axis=ax, keepdims=True) + 0.5 * np.abs(c0)
    return None


class Dnn:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = self.cu.l
        self.h = c_void_p()
        self.ok(self.l.cudnnCreate(ctypes.byref(self.h)), "cudnnCreate")
        self.l.cudnnGetVersion.restype = c_size_t
        for f in ("cudnnSetActivationDescriptor",):
            getattr(self.l, f).argtypes = [c_void_p, c_int, c_int, c_double]

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def call(self, name, *args):
        self.ok(getattr(self.l, name)(*args), name)

    # memory: an array in device memory as its logical (strided) view
    def put(self, a):
        a = np.ascontiguousarray(a)
        return c_void_p(self.cu.alloc(a.tobytes()))

    def put_raw(self, buf):
        return c_void_p(self.cu.alloc(buf.tobytes()))

    def get_raw(self, p, like):
        return np.frombuffer(self.cu.read(p.value, like.nbytes), dtype=like.dtype).reshape(like.shape).copy()

    # descriptors
    def tensor(self, dt, dims, strides=None):
        d = c_void_p()
        self.call("cudnnCreateTensorDescriptor", ctypes.byref(d))
        dims = list(dims)
        if strides is None:
            strides = [int(np.prod(dims[j + 1:])) for j in range(len(dims))]
        n = len(dims)
        self.call("cudnnSetTensorNdDescriptor", d, DT[dt], n, (c_int * n)(*dims), (c_int * n)(*strides))
        return d

    def filt(self, dt, dims, fmt=NCHW):
        d = c_void_p()
        self.call("cudnnCreateFilterDescriptor", ctypes.byref(d))
        n = len(dims)
        self.call("cudnnSetFilterNdDescriptor", d, DT[dt], fmt, n, (c_int * n)(*dims))
        return d

    def conv(self, pad, stride, dil, mode=1, groups=1, dt=FLOAT):
        d = c_void_p()
        self.call("cudnnCreateConvolutionDescriptor", ctypes.byref(d))
        n = len(pad)
        self.call("cudnnSetConvolutionNdDescriptor", d, n, (c_int * n)(*pad), (c_int * n)(*stride),
                  (c_int * n)(*dil), mode, dt)
        if groups != 1:
            self.call("cudnnSetConvolutionGroupCount", d, groups)
        return d


def scal(v, dt):
    """alpha / beta: double for double data, else float"""
    return ctypes.byref(c_double(v)) if dt == np.float64 else ctypes.byref(c_float(v))


def strided(a, layout):
    """(buffer holding a in the layout, strides): layout 'nchw' packed, 'nhwc' channels last, 'pad' with gaps"""
    nd = a.ndim
    if layout == "nchw":
        return np.ascontiguousarray(a), [int(np.prod(a.shape[j + 1:])) for j in range(nd)]
    if layout == "nhwc":
        perm = [0] + list(range(2, nd)) + [1]
        buf = np.ascontiguousarray(a.transpose(perm))
        st = [0] * nd
        bst = [int(np.prod(buf.shape[j + 1:])) for j in range(nd)]
        for j, p in enumerate(perm):
            st[p] = bst[j]
        return buf, st
    # padded: every dim's extent one more
    big = np.zeros([s + 1 for s in a.shape], a.dtype)
    big[tuple(slice(0, s) for s in a.shape)] = a
    return np.ascontiguousarray(big), [int(np.prod(big.shape[j + 1:])) for j in range(nd)]


def unstride(buf, shape, st, dt):
    flat = buf.reshape(-1)
    idx = np.zeros(shape, np.int64)
    for j, (s, k) in enumerate(zip(shape, st)):
        sh = [1] * len(shape)
        sh[j] = s
        idx = idx + (np.arange(s) * k).reshape(sh)
    return flat[idx].astype(dt)


# ------------------------------------------------------------------------------------------- convolution refs

def conv_ref(x, w, pad, stride, dil, groups, flip):
    x, w = x.astype(np.float64), w.astype(np.float64)
    nsp = x.ndim - 2
    if flip:
        w = w[(slice(None), slice(None)) + (slice(None, None, -1),) * nsp]
    N, C = x.shape[:2]
    K, Cg = w.shape[:2]
    G = groups
    xp = np.pad(x, [(0, 0), (0, 0)] + [(p, p) for p in pad])
    osz = [(x.shape[2 + j] + 2 * pad[j] - (w.shape[2 + j] - 1) * dil[j] - 1) // stride[j] + 1 for j in range(nsp)]
    y = np.zeros([N, K] + osz)
    Kg = K // G
    for g in range(G):
        for tap in np.ndindex(*w.shape[2:]):
            sl = tuple(slice(tap[j] * dil[j], tap[j] * dil[j] + (osz[j] - 1) * stride[j] + 1, stride[j])
                       for j in range(nsp))
            xs = xp[(slice(None), slice(g * Cg, (g + 1) * Cg)) + sl]
            ws = w[(slice(g * Kg, (g + 1) * Kg), slice(None)) + tap]
            y[:, g * Kg:(g + 1) * Kg] += np.einsum("nc...,kc->nk...", xs, ws)
    return y


def conv_bwd_data_ref(dy, w, xshape, pad, stride, dil, groups, flip):
    w = w.astype(np.float64)
    nsp = dy.ndim - 2
    if flip:
        w = w[(slice(None), slice(None)) + (slice(None, None, -1),) * nsp]
    N, C = xshape[:2]
    K, Cg = w.shape[:2]
    G, Kg = groups, K // groups
    dxp = np.zeros([N, C] + [xshape[2 + j] + 2 * pad[j] for j in range(nsp)])
    osz = dy.shape[2:]
    for g in range(G):
        for tap in np.ndindex(*w.shape[2:]):
            sl = tuple(slice(tap[j] * dil[j], tap[j] * dil[j] + (osz[j] - 1) * stride[j] + 1, stride[j])
                       for j in range(nsp))
            ws = w[(slice(g * Kg, (g + 1) * Kg), slice(None)) + tap]
            dxp[(slice(None), slice(g * Cg, (g + 1) * Cg)) + sl] += np.einsum(
                "nk...,kc->nc...", dy[:, g * Kg:(g + 1) * Kg].astype(np.float64), ws)
    return dxp[(slice(None), slice(None)) + tuple(slice(p, p + xshape[2 + j]) for j, p in enumerate(pad))]


def conv_bwd_filter_ref(x, dy, wshape, pad, stride, dil, groups, flip):
    x = x.astype(np.float64)
    nsp = x.ndim - 2
    K, Cg = wshape[:2]
    G, Kg = groups, K // groups
    xp = np.pad(x, [(0, 0), (0, 0)] + [(p, p) for p in pad])
    osz = dy.shape[2:]
    dw = np.zeros(wshape)
    for g in range(G):
        for tap in np.ndindex(*wshape[2:]):
            sl = tuple(slice(tap[j] * dil[j], tap[j] * dil[j] + (osz[j] - 1) * stride[j] + 1, stride[j])
                       for j in range(nsp))
            xs = xp[(slice(None), slice(g * Cg, (g + 1) * Cg)) + sl]
            axes = [0] + list(range(2, 2 + nsp))
            dw[(slice(g * Kg, (g + 1) * Kg), slice(None)) + tap] = np.tensordot(
                dy[:, g * Kg:(g + 1) * Kg].astype(np.float64), xs, axes=(axes, axes))
    if flip:
        dw = dw[(slice(None), slice(None)) + (slice(None, None, -1),) * nsp]
    return dw


CONV_CASES = [
    # (name, dtype, x shape, w shape, pad, stride, dil, groups, mode (1 xcorr, 0 conv), layout, filter fmt, alpha, beta)
    ("basic", np.float32, (2, 3, 7, 6), (4, 3, 3, 3), (1, 1), (1, 1), (1, 1), 1, 1, "nchw", NCHW, 1.0, 0.0),
    ("stride_dil_conv", np.float32, (1, 2, 9, 8), (3, 2, 3, 2), (2, 0), (2, 1), (2, 1), 1, 0, "nchw", NCHW, 0.5, 0.75),
    ("groups", np.float32, (2, 4, 5, 5), (6, 2, 3, 3), (1, 1), (1, 2), (1, 1), 2, 1, "nchw", NCHW, 1.0, 1.0),
    ("nhwc", np.float32, (2, 3, 6, 5), (4, 3, 2, 3), (0, 1), (1, 1), (1, 1), 1, 1, "nhwc", NHWC, 1.0, -0.5),
    ("padded_strides", np.float32, (1, 2, 5, 4), (2, 2, 3, 3), (1, 1), (1, 1), (1, 1), 1, 1, "pad", NCHW, 1.0, 0.5),
    ("pointwise", np.float32, (3, 5, 4, 4), (7, 5, 1, 1), (0, 0), (1, 1), (1, 1), 1, 1, "nchw", NCHW, 1.0, 0.0),
    ("f64", np.float64, (2, 3, 6, 6), (2, 3, 3, 3), (1, 1), (2, 2), (1, 1), 1, 1, "nchw", NCHW, 1.0, 0.25),
    ("f16", np.float16, (2, 4, 6, 6), (4, 4, 3, 3), (1, 1), (1, 1), (1, 1), 1, 1, "nchw", NCHW, 1.0, 0.0),
    ("3d", np.float32, (1, 2, 4, 5, 4), (3, 2, 2, 3, 2), (1, 1, 0), (1, 2, 1), (1, 1, 1), 1, 1, "nchw", NCHW, 1.0, 0.0),
    ("1d_as_3dim", np.float32, (2, 3, 11), (4, 3, 3), (1,), (2,), (1,), 1, 1, "nchw", NCHW, 1.0, 0.0),
]


def conv_setup(d, c):
    name, dt, xs, ws, pad, stride, dil, G, mode, lay, fmt, al, be = c
    x = rng.standard_normal(xs).astype(dt)
    w = (rng.standard_normal(ws) / np.sqrt(np.prod(ws[1:]))).astype(dt)
    y_ref = conv_ref(x, w, pad, stride, dil, G, mode == 0)
    return x, w, y_ref


def filt_buf(w, fmt):
    if fmt == NCHW:
        return np.ascontiguousarray(w)
    return np.ascontiguousarray(np.moveaxis(w, 1, -1))


@case
def conv_forward(d):
    err = 0.0
    for c in CONV_CASES:
        name, dt, xs, ws, pad, stride, dil, G, mode, lay, fmt, al, be = c
        x, w, yr = conv_setup(d, c)
        y0 = rng.standard_normal(yr.shape).astype(dt)
        xb, xst = strided(x, lay)
        yb, yst = strided(y0, lay)
        xd, yd = d.tensor(dt, x.shape, xst), d.tensor(dt, yr.shape, yst)
        wd = d.filt(dt, ws, fmt)
        cd = d.conv(pad, stride, dil, mode, G, DT[dt] if dt != np.float16 else FLOAT)
        # output dims query
        od = (c_int * len(xs))()
        d.call("cudnnGetConvolutionNdForwardOutputDim", cd, xd, wd, len(xs), od)
        if list(od) != list(yr.shape):
            raise RuntimeError("%s: output dims %s, want %s" % (name, list(od), yr.shape))
        px, pw, py = d.put_raw(xb), d.put_raw(filt_buf(w, fmt)), d.put_raw(yb)
        d.call("cudnnConvolutionForward", d.h, scal(al, dt), xd, px, wd, pw, cd, 1, None, c_size_t(0), scal(be, dt), yd, py)
        got = unstride(d.get_raw(py, yb), yr.shape, yst, np.float64)
        want = al * yr + be * y0.astype(np.float64)
        e = rel(got, want) / TOL[dt]
        if e > 1:
            print("  conv_forward %s: rel err %.3g" % (name, e * TOL[dt]))
        err = max(err, e)
    return err, 1.0


@case
def conv_backward_data(d):
    err = 0.0
    for c in CONV_CASES:
        name, dt, xs, ws, pad, stride, dil, G, mode, lay, fmt, al, be = c
        x, w, yr = conv_setup(d, c)
        dy = rng.standard_normal(yr.shape).astype(dt)
        dx0 = rng.standard_normal(xs).astype(dt)
        want = al * conv_bwd_data_ref(dy, w, xs, pad, stride, dil, G, mode == 0) + be * dx0.astype(np.float64)
        dyb, dyst = strided(dy, lay)
        dxb, dxst = strided(dx0, lay)
        dyd, dxd = d.tensor(dt, dy.shape, dyst), d.tensor(dt, xs, dxst)
        wd = d.filt(dt, ws, fmt)
        cd = d.conv(pad, stride, dil, mode, G, DT[dt] if dt != np.float16 else FLOAT)
        pdy, pw, pdx = d.put_raw(dyb), d.put_raw(filt_buf(w, fmt)), d.put_raw(dxb)
        d.call("cudnnConvolutionBackwardData", d.h, scal(al, dt), wd, pw, dyd, pdy, cd, 1, None, c_size_t(0), scal(be, dt), dxd, pdx)
        got = unstride(d.get_raw(pdx, dxb), xs, dxst, np.float64)
        e = rel(got, want) / TOL[dt]
        if e > 1:
            print("  conv_backward_data %s: rel err %.3g" % (name, e * TOL[dt]))
        err = max(err, e)
    return err, 1.0


@case
def conv_backward_filter(d):
    err = 0.0
    for c in CONV_CASES:
        name, dt, xs, ws, pad, stride, dil, G, mode, lay, fmt, al, be = c
        x, w, yr = conv_setup(d, c)
        dy = rng.standard_normal(yr.shape).astype(dt)
        dw0 = rng.standard_normal(ws).astype(dt)
        want = al * conv_bwd_filter_ref(x, dy, ws, pad, stride, dil, G, mode == 0) + be * dw0.astype(np.float64)
        xb, xst = strided(x, lay)
        dyb, dyst = strided(dy, lay)
        xd, dyd = d.tensor(dt, xs, xst), d.tensor(dt, dy.shape, dyst)
        wd = d.filt(dt, ws, fmt)
        cd = d.conv(pad, stride, dil, mode, G, DT[dt] if dt != np.float16 else FLOAT)
        dwb = filt_buf(dw0, fmt)
        px, pdy, pdw = d.put_raw(xb), d.put_raw(dyb), d.put_raw(dwb)
        d.call("cudnnConvolutionBackwardFilter", d.h, scal(al, dt), xd, px, dyd, pdy, cd, 1, None, c_size_t(0), scal(be, dt), wd, pdw)
        got = d.get_raw(pdw, dwb).astype(np.float64)
        if fmt == NHWC:
            got = np.moveaxis(got, -1, 1)
        tol = TOL[dt] * (8 if dt == np.float16 else 1)
        e = rel(got, want) / tol
        if e > 1:
            print("  conv_backward_filter %s: rel err %.3g" % (name, e * tol))
        err = max(err, e)
    return err, 1.0


@case
def conv_chunked(d):
    """the three passes with the columns cut into chunks of one or two images (ZLUDA_CUDNN_COL_BYTES)"""
    err = 0.0
    cases = [("chunked", np.float32, (5, 3, 7, 6), (4, 3, 3, 3), (1, 1), (1, 1), (1, 1), 1, 1, "nchw", NCHW, 1.0, 0.5),
             ("chunked_groups", np.float32, (3, 4, 5, 5), (6, 2, 3, 3), (1, 1), (1, 2), (1, 1), 2, 1, "nchw", NCHW,
              0.5, 1.0),
             ("chunked_pointwise", np.float64, (5, 5, 4, 4), (7, 5, 1, 1), (0, 0), (1, 1), (1, 1), 1, 1, "nchw",
              NCHW, 1.0, -1.0)]
    for c in cases:
        name, dt, xs, ws, pad, stride, dil, G, mode, lay, fmt, al, be = c
        # two images' columns a chunk: chunks of 2, 2, 1 (or 2, 1)
        crs = ws[1] * ws[2] * ws[3]
        x, w, yr = conv_setup(d, c)
        pq = yr.shape[2] * yr.shape[3]
        os.environ["ZLUDA_CUDNN_COL_BYTES"] = str(2 * crs * pq * np.dtype(dt).itemsize)
        try:
            xd, yd = d.tensor(dt, xs), d.tensor(dt, yr.shape)
            wd = d.filt(dt, ws, fmt)
            cd = d.conv(pad, stride, dil, mode, G, DT[dt])
            y0 = rng.standard_normal(yr.shape).astype(dt)
            py = d.put(y0)
            d.call("cudnnConvolutionForward", d.h, scal(al, dt), xd, d.put(x), wd, d.put(w), cd, 0, None,
                   c_size_t(0), scal(be, dt), yd, py)
            tol = 1e-5 if dt == np.float32 else 1e-12
            e1 = rel(d.get_raw(py, y0), al * yr + be * y0.astype(np.float64)) / tol
            dy = rng.standard_normal(yr.shape).astype(dt)
            dx0 = rng.standard_normal(xs).astype(dt)
            pdx = d.put(dx0)
            d.call("cudnnConvolutionBackwardData", d.h, scal(al, dt), wd, d.put(w), yd, d.put(dy), cd, 0, None,
                   c_size_t(0), scal(be, dt), xd, pdx)
            e2 = rel(d.get_raw(pdx, dx0), al * conv_bwd_data_ref(dy, w, xs, pad, stride, dil, G, False)
                     + be * dx0.astype(np.float64)) / tol
            dw0 = rng.standard_normal(ws).astype(dt)
            pdw = d.put(dw0)
            d.call("cudnnConvolutionBackwardFilter", d.h, scal(al, dt), xd, d.put(x), yd, d.put(dy), cd, 0, None,
                   c_size_t(0), scal(be, dt), wd, pdw)
            e3 = rel(d.get_raw(pdw, dw0), al * conv_bwd_filter_ref(x, dy, ws, pad, stride, dil, G, False)
                     + be * dw0.astype(np.float64)) / tol
        finally:
            del os.environ["ZLUDA_CUDNN_COL_BYTES"]
        if max(e1, e2, e3) > 1:
            print("  %s: fwd %.3g data %.3g filter %.3g" % (name, e1 * tol, e2 * tol, e3 * tol))
        err = max(err, e1, e2, e3)
    return err, 1.0


@case
def conv_bias_and_fused(d):
    """BackwardBias, and ConvolutionBiasActivationForward (ReLU and identity; z = y)"""
    err = 0.0
    dt = np.float32
    dy = rng.standard_normal((3, 5, 4, 6)).astype(dt)
    db0 = rng.standard_normal((1, 5, 1, 1)).astype(dt)
    dyd, dbd = d.tensor(dt, dy.shape), d.tensor(dt, db0.shape)
    pdy, pdb = d.put(dy), d.put(db0)
    d.call("cudnnConvolutionBackwardBias", d.h, scal(2.0, dt), dyd, pdy, scal(0.5, dt), dbd, pdb)
    want = 2.0 * dy.astype(np.float64).sum(axis=(0, 2, 3), keepdims=True) + 0.5 * db0
    err = max(err, rel(d.get_raw(pdb, db0), want) / 1e-5)
    x = rng.standard_normal((2, 3, 6, 6)).astype(dt)
    w = (rng.standard_normal((4, 3, 3, 3)) / 5).astype(dt)
    bias = rng.standard_normal((1, 4, 1, 1)).astype(dt)
    yr = conv_ref(x, w, (1, 1), (1, 1), (1, 1), 1, False)
    for mode in (1, 5):
        z = rng.standard_normal(yr.shape).astype(dt)
        want = 0.75 * yr + 0.5 * z + bias
        if mode == 1:
            want = np.maximum(want, 0)
        xd, yd, bd = d.tensor(dt, x.shape), d.tensor(dt, yr.shape), d.tensor(dt, bias.shape)
        wd = d.filt(dt, w.shape)
        cd = d.conv((1, 1), (1, 1), (1, 1))
        ad = c_void_p()
        d.call("cudnnCreateActivationDescriptor", ctypes.byref(ad))
        d.call("cudnnSetActivationDescriptor", ad, mode, 0, 0.0)
        px, pw, pz, pb = d.put(x), d.put(w), d.put(z), d.put(bias)
        d.call("cudnnConvolutionBiasActivationForward", d.h, scal(0.75, dt), xd, px, wd, pw, cd, 0, None, c_size_t(0),
               scal(0.5, dt), yd, pz, bd, pb, ad, yd, pz)
        err = max(err, rel(d.get_raw(pz, z), want) / 2e-5)
    return err, 1.0


@case
def conv_queries(d):
    """algorithm lists, workspace sizes, descriptor getters"""
    dt = np.float32
    xd, wd = d.tensor(dt, (2, 3, 8, 8)), d.filt(dt, (4, 3, 3, 3))
    cd = d.c = d.conv((1, 1), (2, 2), (1, 1))
    n, c, h, w = c_int(), c_int(), c_int(), c_int()
    d.call("cudnnGetConvolution2dForwardOutputDim", cd, xd, wd, ctypes.byref(n), ctypes.byref(c), ctypes.byref(h), ctypes.byref(w))
    bad = 0
    bad += (n.value, c.value, h.value, w.value) != (2, 4, 4, 4)
    yd = d.tensor(dt, (2, 4, 4, 4))
    perf = (ctypes.c_byte * (48 * 8))()
    cnt = c_int()
    d.call("cudnnGetConvolutionForwardAlgorithmMaxCount", d.h, ctypes.byref(cnt))
    bad += cnt.value != 8
    d.call("cudnnGetConvolutionForwardAlgorithm_v7", d.h, xd, wd, cd, yd, 8, ctypes.byref(cnt), perf)
    words = np.frombuffer(bytes(perf), np.int32)
    bad += cnt.value != 8 or words[1] != 0
    d.call("cudnnFindConvolutionBackwardFilterAlgorithm", d.h, xd, yd, cd, wd, 3, ctypes.byref(cnt), perf)
    bad += cnt.value != 3
    sz = c_size_t(99)
    d.call("cudnnGetConvolutionForwardWorkspaceSize", d.h, xd, wd, cd, yd, 1, ctypes.byref(sz))
    bad += sz.value != 0
    p = [c_int() for _ in range(8)]
    d.call("cudnnGetConvolution2dDescriptor", cd, *[ctypes.byref(v) for v in p])
    bad += [v.value for v in p] != [1, 1, 2, 2, 1, 1, 1, 0]
    dtv, nd = c_int(), c_int()
    dims, st = (c_int * 8)(), (c_int * 8)()
    d.call("cudnnGetTensorNdDescriptor", xd, 8, ctypes.byref(dtv), ctypes.byref(nd), dims, st)
    bad += (nd.value, list(dims[:4]), list(st[:4])) != (4, [2, 3, 8, 8], [192, 64, 8, 1])
    sz = c_size_t()
    d.call("cudnnGetTensorSizeInBytes", xd, ctypes.byref(sz))
    bad += sz.value != 2 * 3 * 64 * 4
    # mismatched y dims are refused
    yb = d.tensor(dt, (2, 4, 5, 4))
    r = d.l.cudnnConvolutionForward(d.h, scal(1.0, dt), xd, None, wd, None, cd, 0, None, c_size_t(0), scal(0.0, dt), yb, None)
    bad += r != 2000
    ver = d.l.cudnnGetVersion()
    bad += ver < 90000
    return float(bad), 0.0


# ------------------------------------------------------------------------------------------------ activations

def act_ref(mode, x, coef, sb=1.0):
    sig = lambda v: 1 / (1 + np.exp(-v))  # noqa: E731
    return {0: sig(x), 1: np.maximum(x, 0), 2: np.tanh(x), 3: np.clip(x, 0, coef),
            4: np.where(x > 0, x, coef * (np.exp(x) - 1)), 5: x, 6: x * sig(sb * x)}[mode]


def act_grad(mode, x, y, dy, coef, sb=1.0):
    sig = lambda v: 1 / (1 + np.exp(-v))  # noqa: E731
    if mode == 6:
        s = sig(sb * x)
        return dy * (s + sb * x * s * (1 - s))
    return dy * {0: y * (1 - y), 1: (x > 0) * 1.0, 2: 1 - y * y, 3: ((x > 0) & (x < coef)) * 1.0,
                 4: np.where(x > 0, 1.0, y + coef), 5: np.ones_like(x)}[mode]


@case
def activations(d):
    err = 0.0
    for dt in (np.float32, np.float64, np.float16):
        for mode in range(7):
            coef = 1.5 if mode == 3 else 0.7
            x = (rng.standard_normal((2, 3, 4, 5)) * 2).astype(dt)
            y0 = rng.standard_normal(x.shape).astype(dt)
            ad = c_void_p()
            d.call("cudnnCreateActivationDescriptor", ctypes.byref(ad))
            d.call("cudnnSetActivationDescriptor", ad, mode, 0, coef)
            if mode == 6:
                d.l.cudnnSetActivationDescriptorSwishBeta.argtypes = [c_void_p, c_double]
                d.call("cudnnSetActivationDescriptorSwishBeta", ad, 1.25)
            sb = 1.25 if mode == 6 else 1.0
            # y in NHWC, x NCHW
            yb, yst = strided(y0, "nhwc")
            xd, yd = d.tensor(dt, x.shape), d.tensor(dt, x.shape, yst)
            px, py = d.put(x), d.put_raw(yb)
            d.call("cudnnActivationForward", d.h, ad, scal(1.5, dt), xd, px, scal(0.5, dt), yd, py)
            xf = x.astype(np.float64)
            yr = act_ref(mode, xf, coef, sb)
            want = 1.5 * yr + 0.5 * y0
            got = unstride(d.get_raw(py, yb), x.shape, yst, np.float64)
            tol = {np.float32: 1e-5, np.float64: 1e-12, np.float16: 2e-3}[dt]
            e = rel(got, want) / tol
            # backward with y = act(x)
            dy = rng.standard_normal(x.shape).astype(dt)
            dx0 = rng.standard_normal(x.shape).astype(dt)
            yv = act_ref(mode, xf, coef, sb).astype(dt)
            py2, pdy, pdx = d.put(yv), d.put(dy), d.put(dx0)
            d.call("cudnnActivationBackward", d.h, ad, scal(2.0, dt), xd, py2, xd, pdy, xd, px, scal(-1.0, dt), xd, pdx)
            gw = 2.0 * act_grad(mode, xf, yv.astype(np.float64), dy.astype(np.float64), coef, sb) - dx0
            e2 = rel(d.get_raw(pdx, dx0), gw) / tol
            if max(e, e2) > 1:
                print("  activation %s mode %d: fwd %.3g bwd %.3g" % (np.dtype(dt).name, mode, e * tol, e2 * tol))
            err = max(err, e, e2)
    return err, 1.0


@case
def softmax(d):
    err = 0.0
    for dt in (np.float32, np.float64, np.float16):
        for mode in (0, 1):
            for algo in (0, 1, 2):
                x = (rng.standard_normal((3, 5, 2, 3)) * 2).astype(dt)
                y0 = rng.standard_normal(x.shape).astype(dt)
                xf = x.astype(np.float64)
                ax = (1, 2, 3) if mode == 0 else (1,)
                m = xf.max(axis=ax, keepdims=True)
                e_ = np.exp(xf - m)
                s = e_.sum(axis=ax, keepdims=True)
                yr = (xf - m - np.log(s)) if algo == 2 else e_ / s
                xd = d.tensor(dt, x.shape)
                px, py = d.put(x), d.put(y0)
                d.call("cudnnSoftmaxForward", d.h, algo, mode, scal(1.0, dt), xd, px, scal(0.25, dt), xd, py)
                want = yr + 0.25 * y0
                tol = {np.float32: 2e-5, np.float64: 1e-12, np.float16: 3e-3}[dt]
                e1 = rel(d.get_raw(py, y0), want) / tol
                yv = yr.astype(dt).astype(np.float64)
                dy = rng.standard_normal(x.shape).astype(dt)
                py2, pdy, pdx = d.put(yv.astype(dt)), d.put(dy), d.put(np.zeros_like(x))
                d.call("cudnnSoftmaxBackward", d.h, algo, mode, scal(1.0, dt), xd, py2, xd, pdy, scal(0.0, dt), xd, pdx)
                dyf = dy.astype(np.float64)
                if algo == 2:
                    gw = dyf - np.exp(yv) * dyf.sum(axis=ax, keepdims=True)
                else:
                    gw = yv * (dyf - (dyf * yv).sum(axis=ax, keepdims=True))
                e2 = rel(d.get_raw(pdx, dy), gw) / tol
                if max(e1, e2) > 1:
                    print("  softmax %s mode %d algo %d: fwd %.3g bwd %.3g" % (np.dtype(dt).name, mode, algo, e1 * tol, e2 * tol))
                err = max(err, e1, e2)
    return err, 1.0


# ---------------------------------------------------------------------------------------------------- pooling

def pool_ref(x, mode, win, pad, stride):
    nsp = x.ndim - 2
    xf = x.astype(np.float64)
    osz = [1 + (x.shape[2 + j] + 2 * pad[j] - win[j]) // stride[j] for j in range(nsp)]
    y = np.zeros(list(x.shape[:2]) + osz)
    arg = np.zeros(list(x.shape[:2]) + osz + [nsp], np.int64)
    for o in np.ndindex(*osz):
        lo = [o[j] * stride[j] - pad[j] for j in range(nsp)]
        hi = [lo[j] + win[j] for j in range(nsp)]
        clo = [max(v, 0) for v in lo]
        chi = [min(hi[j], x.shape[2 + j]) for j in range(nsp)]
        sl = tuple(slice(a, b) for a, b in zip(clo, chi))
        blk = xf[(slice(None), slice(None)) + sl]
        if mode in (0, 3):
            y[(slice(None), slice(None)) + o] = blk.reshape(blk.shape[0], blk.shape[1], -1).max(axis=2)
        else:
            cnt = np.prod(win) if mode == 1 else np.prod([b - a for a, b in zip(clo, chi)])
            y[(slice(None), slice(None)) + o] = blk.reshape(blk.shape[0], blk.shape[1], -1).sum(axis=2) / cnt
    return y


def pool_bwd_ref(x, dy, mode, win, pad, stride):
    nsp = x.ndim - 2
    xf = x.astype(np.float64)
    dx = np.zeros(x.shape)
    for o in np.ndindex(*dy.shape[2:]):
        lo = [o[j] * stride[j] - pad[j] for j in range(nsp)]
        clo = [max(v, 0) for v in lo]
        chi = [min(lo[j] + win[j], x.shape[2 + j]) for j in range(nsp)]
        sl = tuple(slice(a, b) for a, b in zip(clo, chi))
        for n in range(x.shape[0]):
            for c in range(x.shape[1]):
                g = dy[(n, c) + o]
                blk = xf[(n, c) + sl]
                if mode in (0, 3):
                    # the first maximum in the window's (padded) order is the first in the clipped block's order
                    k = np.unravel_index(np.argmax(blk), blk.shape)
                    dx[(n, c) + tuple(a + b for a, b in zip(clo, k))] += g
                else:
                    cnt = np.prod(win) if mode == 1 else blk.size
                    dx[(n, c) + sl] += g / cnt
    return dx


@case
def pooling(d):
    err = 0.0
    cases = [((2, 3, 7, 6), (3, 2), (1, 0), (2, 2)), ((1, 2, 5, 5), (2, 2), (0, 0), (2, 2)),
             ((1, 2, 6, 5), (3, 3), (1, 1), (1, 1)), ((1, 2, 4, 5, 4), (2, 3, 2), (0, 1, 1), (2, 1, 2))]
    for dt in (np.float32, np.float16):
        for shape, win, pad, stride in cases:
            for mode in (0, 1, 2):
                x = rng.standard_normal(shape).astype(dt)
                yr = pool_ref(x, mode, win, pad, stride)
                pd = c_void_p()
                d.call("cudnnCreatePoolingDescriptor", ctypes.byref(pd))
                n = len(win)
                d.call("cudnnSetPoolingNdDescriptor", pd, mode, 0, n, (c_int * n)(*win), (c_int * n)(*pad), (c_int * n)(*stride))
                od = (c_int * len(shape))()
                d.call("cudnnGetPoolingNdForwardOutputDim", pd, d.tensor(dt, shape), len(shape), od)
                if list(od) != list(yr.shape):
                    raise RuntimeError("pool dims %s want %s" % (list(od), yr.shape))
                xb, xst = strided(x, "nhwc")
                xd, yd = d.tensor(dt, shape, xst), d.tensor(dt, yr.shape)
                px, py = d.put_raw(xb), d.put(np.zeros(yr.shape, dt))
                d.call("cudnnPoolingForward", d.h, pd, scal(1.0, dt), xd, px, scal(0.0, dt), yd, py)
                tol = 1e-6 if dt == np.float32 else 2e-3
                e1 = rel(d.get_raw(py, np.zeros(yr.shape, dt)), yr) / tol
                dy = rng.standard_normal(yr.shape).astype(dt)
                dx0 = rng.standard_normal(shape).astype(dt)
                pdy, pdx = d.put(dy), d.put(dx0)
                d.call("cudnnPoolingBackward", d.h, pd, scal(1.0, dt), yd, py, yd, pdy, xd, px, scal(0.5, dt), d.tensor(dt, shape), pdx)
                want = pool_bwd_ref(x, dy.astype(np.float64), mode, win, pad, stride) + 0.5 * dx0
                e2 = rel(d.get_raw(pdx, dx0), want) / tol
                if max(e1, e2) > 1:
                    print("  pooling %s %s mode %d: fwd %.3g bwd %.3g" % (np.dtype(dt).name, shape, mode, e1 * tol, e2 * tol))
                err = max(err, e1, e2)
    return err, 1.0


# ------------------------------------------------------------------------------------------------ tensor ops

@case
def tensor_ops(d):
    err = 0.0
    dt = np.float32
    shape = (2, 3, 4, 5)
    a = rng.standard_normal(shape).astype(dt)
    b = rng.standard_normal((1, 3, 1, 1)).astype(dt)
    c0 = rng.standard_normal(shape).astype(dt)
    od = c_void_p()
    d.call("cudnnCreateOpTensorDescriptor", ctypes.byref(od))
    for op in range(6):
        d.call("cudnnSetOpTensorDescriptor", od, op, FLOAT, 0)
        aa = np.abs(a) if op == 4 else a
        pa, pb, pc = d.put(aa), d.put(b), d.put(c0)
        d.call("cudnnOpTensor", d.h, od, scal(1.5, dt), d.tensor(dt, shape), pa, scal(-0.5, dt), d.tensor(dt, b.shape), pb,
               scal(0.25, dt), d.tensor(dt, shape), pc)
        x1, x2 = 1.5 * aa.astype(np.float64), -0.5 * b.astype(np.float64)
        r = [lambda: x1 + x2, lambda: x1 * x2, lambda: np.minimum(x1, x2), lambda: np.maximum(x1, x2),
             lambda: np.sqrt(x1), lambda: 1 - x1][op]()
        err = max(err, rel(d.get_raw(pc, c0), r + 0.25 * c0) / 1e-5)
    # AddTensor: a bias over C, into an NHWC c
    cb, cst = strided(c0, "nhwc")
    pc = d.put_raw(cb)
    d.call("cudnnAddTensor", d.h, scal(2.0, dt), d.tensor(dt, b.shape), d.put(b), scal(1.0, dt), d.tensor(dt, shape, cst), pc)
    err = max(err, rel(unstride(d.get_raw(pc, cb), shape, cst, np.float64), 2.0 * b + c0) / 1e-5)
    # TransformTensor NCHW -> NHWC; SetTensor; ScaleTensor
    y0 = rng.standard_normal(shape).astype(dt)
    yb, yst = strided(y0, "nhwc")
    py = d.put_raw(yb)
    d.call("cudnnTransformTensor", d.h, scal(0.5, dt), d.tensor(dt, shape), d.put(a), scal(2.0, dt), d.tensor(dt, shape, yst), py)
    err = max(err, rel(unstride(d.get_raw(py, yb), shape, yst, np.float64), 0.5 * a + 2.0 * y0) / 1e-5)
    pz = d.put(y0)
    d.call("cudnnSetTensor", d.h, d.tensor(dt, shape), pz, ctypes.byref(c_float(3.25)))
    err = max(err, rel(d.get_raw(pz, y0), np.full(shape, 3.25)) / 1e-6)
    d.call("cudnnScaleTensor", d.h, d.tensor(dt, shape), pz, scal(-2.0, dt))
    err = max(err, rel(d.get_raw(pz, y0), np.full(shape, -6.5)) / 1e-6)
    h = np.zeros(shape, np.float16)
    ph = d.put(h)
    d.call("cudnnSetTensor", d.h, d.tensor(np.float16, shape), ph, ctypes.byref(ctypes.c_uint16(np.float16(1.5).view(np.uint16))))
    err = max(err, rel(d.get_raw(ph, h), np.full(shape, 1.5)) / 1e-6)
    return err, 1.0


@case
def reduce_tensor(d):
    err = 0.0
    for dt in (np.float32, np.float64):
        a = rng.standard_normal((3, 4, 5, 6)).astype(dt)
        af = a.astype(np.float64)
        for cshape in ((1, 4, 1, 1), (3, 1, 5, 1), (1, 1, 1, 1), (3, 4, 5, 1)):
            ax = tuple(j for j in range(4) if cshape[j] == 1 and a.shape[j] > 1)
            for op in range(9):
                rd = c_void_p()
                d.call("cudnnCreateReduceTensorDescriptor", ctypes.byref(rd))
                want_idx = op in (2, 3, 4)
                d.call("cudnnSetReduceTensorDescriptor", rd, op, DT[dt], 0, 1 if want_idx else 0, 0)
                c0 = rng.standard_normal(cshape).astype(dt)
                pa, pc = d.put(a), d.put(c0)
                isz = c_size_t()
                ad, cd = d.tensor(dt, a.shape), d.tensor(dt, cshape)
                d.call("cudnnGetReductionIndicesSize", d.h, rd, ad, cd, ctypes.byref(isz))
                idx = np.zeros(max(isz.value // 4, 1), np.int32)
                pi = d.put(idx)
                d.call("cudnnReduceTensor", d.h, rd, pi, c_size_t(isz.value), None, c_size_t(0), scal(1.0, dt), ad, pa,
                       scal(0.5, dt), cd, pc)
                fn = {0: lambda v: v.sum(axis=ax, keepdims=True), 1: lambda v: v.prod(axis=ax, keepdims=True),
                      2: lambda v: v.min(axis=ax, keepdims=True), 3: lambda v: v.max(axis=ax, keepdims=True),
                      4: lambda v: np.abs(v).max(axis=ax, keepdims=True), 5: lambda v: v.mean(axis=ax, keepdims=True),
                      6: lambda v: np.abs(v).sum(axis=ax, keepdims=True),
                      7: lambda v: np.sqrt((v * v).sum(axis=ax, keepdims=True)),
                      8: lambda v: np.where(v == 0, 1, v).prod(axis=ax, keepdims=True)}[op]
                want = fn(af) + 0.5 * c0
                tol = 1e-5 if dt == np.float32 else 1e-12
                e = rel(d.get_raw(pc, c0), want, sum_scale(op, af, ax, c0.astype(np.float64))) / tol
                if want_idx and ax:
                    # the flattened index over the reduced dims of the first extreme
                    src = np.abs(af) if op == 4 else af
                    moved = np.moveaxis(src, ax, list(range(4 - len(ax), 4)))
                    flat = moved.reshape(moved.shape[:4 - len(ax)] + (-1,))
                    wi = (flat.argmin(axis=-1) if op == 2 else flat.argmax(axis=-1)).reshape(-1)
                    gi = d.get_raw(pi, idx)[:wi.size]
                    e = max(e, 0.0 if np.array_equal(gi, wi) else 1e9)
                if e > 1:
                    print("  reduce %s %s op %d: %.3g" % (np.dtype(dt).name, cshape, op, e * tol))
                err = max(err, e)
    return err, 1.0


@case
def reduce_split(d):
    """reductions of many elements into few outputs"""
    err = 0.0
    for dt, comp in ((np.float32, np.float32), (np.float64, np.float64), (np.float16, np.float32)):
        a = (1 + 0.001 * rng.standard_normal((4, 3, 40, 50))).astype(dt)
        a.reshape(-1)[::997] = 0  # zeros for the product skipping them
        af = a.astype(np.float64)
        for cshape in ((1, 3, 1, 1), (1, 1, 1, 1), (4, 1, 40, 1)):
            ax = tuple(j for j in range(4) if cshape[j] == 1 and a.shape[j] > 1)
            for op in range(9):
                rd = c_void_p()
                d.call("cudnnCreateReduceTensorDescriptor", ctypes.byref(rd))
                d.call("cudnnSetReduceTensorDescriptor", rd, op, DT[comp], 0, 0, 0)
                c0 = rng.standard_normal(cshape).astype(dt)
                pa, pc = d.put(a), d.put(c0)
                ad, cd = d.tensor(dt, a.shape), d.tensor(dt, cshape)
                d.call("cudnnReduceTensor", d.h, rd, None, c_size_t(0), None, c_size_t(0), scal(1.0, comp), ad, pa,
                       scal(0.5, comp), cd, pc)
                fn = {0: lambda v: v.sum(axis=ax, keepdims=True), 1: lambda v: v.prod(axis=ax, keepdims=True),
                      2: lambda v: v.min(axis=ax, keepdims=True), 3: lambda v: v.max(axis=ax, keepdims=True),
                      4: lambda v: np.abs(v).max(axis=ax, keepdims=True), 5: lambda v: v.mean(axis=ax, keepdims=True),
                      6: lambda v: np.abs(v).sum(axis=ax, keepdims=True),
                      7: lambda v: np.sqrt((v * v).sum(axis=ax, keepdims=True)),
                      8: lambda v: np.where(v == 0, 1, v).prod(axis=ax, keepdims=True)}[op]
                want = fn(af) + 0.5 * c0.astype(np.float64)
                tol = {np.float32: 2e-5, np.float64: 1e-12, np.float16: 2e-3}[dt]
                e = rel(d.get_raw(pc, c0), want, sum_scale(op, af, ax, c0.astype(np.float64))) / tol
                if e > 1:
                    print("  reduce_split %s %s op %d: %.3g" % (np.dtype(dt).name, cshape, op, e * tol))
                err = max(err, e)
    return err, 1.0


# ------------------------------------------------------------------------------------------------------- LRN

def lrn_ref(x, n, alpha, beta, k):
    """(y, the scales s): s_c = k + alpha / n sum of x^2 over channels [c - (n - 1) // 2, ..+n), y = x s^-beta"""
    C = x.shape[1]
    lb = (n - 1) // 2
    sq = x * x
    s = np.empty_like(x)
    for c in range(C):
        lo, hi = max(c - lb, 0), min(c - lb + n, C)
        s[:, c] = k + alpha / n * sq[:, lo:hi].sum(axis=1)
    return x * s ** -beta, s


def lrn_bwd_ref(x, dy, n, alpha, beta, k):
    y, s = lrn_ref(x, n, alpha, beta, k)
    C = x.shape[1]
    lb = (n - 1) // 2
    t = dy * y / s
    dx = dy * s ** -beta
    for j in range(C):
        # the channels c whose window holds j
        lo, hi = max(j + lb - n + 1, 0), min(j + lb + 1, C)
        dx[:, j] -= 2 * alpha / n * beta * x[:, j] * t[:, lo:hi].sum(axis=1)
    return dx


@case
def lrn(d):
    err = 0.0
    # the backward reference against central differences
    x = rng.standard_normal((1, 6, 2, 3))
    dy = rng.standard_normal(x.shape)
    g = lrn_bwd_ref(x, dy, 3, 0.7, 0.75, 1.5)
    num = np.zeros_like(x)
    for idx in np.ndindex(x.shape):
        xp, xm = x.copy(), x.copy()
        xp[idx] += 1e-6
        xm[idx] -= 1e-6
        num[idx] = ((lrn_ref(xp, 3, 0.7, 0.75, 1.5)[0] - lrn_ref(xm, 3, 0.7, 0.75, 1.5)[0]) * dy).sum() / 2e-6
    err = max(err, rel(g, num) / 1e-6)
    for dt, n, alpha, beta, k, lay in ((np.float32, 5, 1e-2, 0.75, 2.0, "nchw"), (np.float64, 4, 0.5, 0.6, 1.0, "nhwc"),
                                       (np.float16, 3, 0.1, 0.75, 1.0, "nchw"), (np.float32, 1, 0.3, 0.9, 1.5, "pad")):
        x = rng.standard_normal((2, 7, 4, 5)).astype(dt)
        xf = x.astype(np.float64)
        ld = c_void_p()
        d.call("cudnnCreateLRNDescriptor", ctypes.byref(ld))
        d.l.cudnnSetLRNDescriptor.argtypes = [c_void_p, ctypes.c_uint, c_double, c_double, c_double]
        d.call("cudnnSetLRNDescriptor", ld, n, alpha, beta, k)
        xb, xst = strided(x, lay)
        y0 = rng.standard_normal(x.shape).astype(dt)
        yb, yst = strided(y0, lay)
        xd, yd = d.tensor(dt, x.shape, xst), d.tensor(dt, x.shape, yst)
        py = d.put(yb)
        d.call("cudnnLRNCrossChannelForward", d.h, ld, 0, scal(1.5, dt), xd, d.put(xb), scal(0.5, dt), yd, py)
        yref = lrn_ref(xf, n, alpha, beta, k)[0]
        tol = {np.float32: 1e-5, np.float64: 1e-12, np.float16: 4e-3}[dt]
        e1 = rel(unstride(d.get_raw(py, yb), x.shape, yst, np.float64), 1.5 * yref + 0.5 * y0.astype(np.float64)) / tol
        dy = rng.standard_normal(x.shape).astype(dt)
        dx0 = rng.standard_normal(x.shape).astype(dt)
        y = yref.astype(dt)
        ybb, _ = strided(y, lay)
        dyb, _ = strided(dy, lay)
        dxb, _ = strided(dx0, lay)
        pdx = d.put(dxb)
        d.call("cudnnLRNCrossChannelBackward", d.h, ld, 0, scal(1.0, dt), yd, d.put(ybb), yd, d.put(dyb), xd,
               d.put(xb), scal(0.25, dt), xd, pdx)
        want = lrn_bwd_ref(xf, dy.astype(np.float64), n, alpha, beta, k) + 0.25 * dx0.astype(np.float64)
        e2 = rel(unstride(d.get_raw(pdx, dxb), x.shape, xst, np.float64), want) / tol / 4
        if max(e1, e2) > 1:
            print("  lrn %s n %d %s: fwd %.3g bwd %.3g" % (np.dtype(dt).name, n, lay, e1 * tol, e2 * tol * 4))
        err = max(err, e1, e2)
    return err, 1.0


# ------------------------------------------------------------------------------------------- batch normalization

@case
def batchnorm(d):
    err = 0.0
    for dt in (np.float32, np.float64, np.float16):
        pt = np.float64 if dt == np.float64 else np.float32
        # (8, 3, 32, 32) spatial: reductions over 8192 elements
        for mode, shape in ((1, (4, 3, 5, 6)), (0, (4, 3, 5, 6)), (1, (8, 3, 32, 32))):
            x = (rng.standard_normal(shape) * 2 + 1).astype(dt)
            xf = x.astype(np.float64)
            ax = (0, 2, 3) if mode == 1 else (0,)
            pshape = (1, 3, 1, 1) if mode == 1 else (1, 3, 5, 6)
            bnd = c_void_p()
            d.call("cudnnCreateTensorDescriptor", ctypes.byref(bnd))
            xd = d.tensor(dt, shape)
            d.call("cudnnDeriveBNTensorDescriptor", bnd, xd, mode)
            scale = rng.standard_normal(pshape).astype(pt)
            bias = rng.standard_normal(pshape).astype(pt)
            eps = 1e-3
            tol = {np.float32: 2e-5, np.float64: 1e-11, np.float16: 4e-3}[dt]
            # inference
            em, ev = rng.standard_normal(pshape).astype(pt), (rng.random(pshape) + 0.5).astype(pt)
            y0 = rng.standard_normal(shape).astype(dt)
            px, py = d.put(x), d.put(y0)
            d.l.cudnnBatchNormalizationForwardInference.argtypes = [c_void_p, c_int, c_void_p, c_void_p] + [c_void_p] * 9 + [c_double]
            d.call("cudnnBatchNormalizationForwardInference", d.h, mode, scal(1.0, dt), scal(0.5, dt), xd, px, xd, py, bnd,
                   d.put(scale), d.put(bias), d.put(em), d.put(ev), eps)
            want = scale * (xf - em) / np.sqrt(ev + eps) + bias + 0.5 * y0
            e1 = rel(d.get_raw(py, y0), want) / tol
            # training
            rm, rv = rng.standard_normal(pshape).astype(pt), (rng.random(pshape) + 0.5).astype(pt)
            prm, prv = d.put(rm), d.put(rv)
            sm, si = np.zeros(pshape, pt), np.zeros(pshape, pt)
            psm, psi = d.put(sm), d.put(si)
            py = d.put(np.zeros(shape, dt))
            d.l.cudnnBatchNormalizationForwardTraining.argtypes = [c_void_p, c_int] + [c_void_p] * 9 + [c_double, c_void_p, c_void_p, c_double, c_void_p, c_void_p]
            d.call("cudnnBatchNormalizationForwardTraining", d.h, mode, scal(1.0, dt), scal(0.0, dt), xd, px, xd, py, bnd,
                   d.put(scale), d.put(bias), 0.1, prm, prv, eps, psm, psi)
            mu = xf.mean(axis=ax, keepdims=True)
            var = xf.var(axis=ax, keepdims=True)
            L = np.prod([shape[a] for a in ax])
            inv = 1 / np.sqrt(var + eps)
            want = scale * (xf - mu) * inv + bias
            e2 = rel(d.get_raw(py, np.zeros(shape, dt)), want) / tol
            e3 = max(rel(d.get_raw(psm, sm), mu) / tol, rel(d.get_raw(psi, si), inv) / tol,
                     rel(d.get_raw(prm, rm), 0.9 * rm + 0.1 * mu) / tol,
                     rel(d.get_raw(prv, rv), 0.9 * rv + 0.1 * var * L / (L - 1)) / tol)
            # backward, with the saved statistics and without
            dy = rng.standard_normal(shape).astype(dt)
            dyf = dy.astype(np.float64)
            xh = (xf - mu) * inv
            dbias = dyf.sum(axis=ax, keepdims=True)
            dscale = (dyf * xh).sum(axis=ax, keepdims=True)
            dxw = scale * inv / L * (L * dyf - dbias - xh * dscale)
            e4 = 0.0
            for saved in (True, False):
                dx0 = rng.standard_normal(shape).astype(dt)
                ds0, db0 = rng.standard_normal(pshape).astype(pt), rng.standard_normal(pshape).astype(pt)
                pdx, pds, pdb = d.put(dx0), d.put(ds0), d.put(db0)
                d.l.cudnnBatchNormalizationBackward.argtypes = [c_void_p, c_int] + [c_void_p] * 14 + [c_double, c_void_p, c_void_p]
                d.call("cudnnBatchNormalizationBackward", d.h, mode, scal(1.0, dt), scal(0.5, dt), scal(2.0, dt), scal(1.0, dt),
                       xd, px, xd, d.put(dy), xd, pdx, bnd, d.put(scale), pds, pdb, eps,
                       psm if saved else None, psi if saved else None)
                e4 = max(e4, rel(d.get_raw(pdx, dx0), dxw + 0.5 * dx0) / tol / 4,
                         rel(d.get_raw(pds, ds0), 2 * dscale + ds0) / tol / 4,
                         rel(d.get_raw(pdb, db0), 2 * dbias + db0) / tol / 4)
            if max(e1, e2, e3, e4) > 1:
                print("  batchnorm %s mode %d: inf %.3g train %.3g stats %.3g bwd %.3g"
                      % (np.dtype(dt).name, mode, e1 * tol, e2 * tol, e3 * tol, e4 * tol * 4))
            err = max(err, e1, e2, e3, e4)
    return err, 1.0


@case
def dropout(d):
    dt = np.float32
    shape = (4, 8, 16, 16)
    x = rng.standard_normal(shape).astype(dt)
    dd = c_void_p()
    d.call("cudnnCreateDropoutDescriptor", ctypes.byref(dd))
    ss, rs = c_size_t(), c_size_t()
    d.call("cudnnDropoutGetStatesSize", d.h, ctypes.byref(ss))
    xd = d.tensor(dt, shape)
    d.call("cudnnDropoutGetReserveSpaceSize", xd, ctypes.byref(rs))
    states = d.put(np.zeros(ss.value, np.uint8))
    d.l.cudnnSetDropoutDescriptor.argtypes = [c_void_p, c_void_p, c_float, c_void_p, c_size_t, ctypes.c_ulonglong]
    d.call("cudnnSetDropoutDescriptor", dd, d.h, 0.3, states, ss.value, 1234)
    reserve = d.put(np.zeros(rs.value, np.uint8))
    px, py = d.put(x), d.put(np.zeros_like(x))
    d.call("cudnnDropoutForward", d.h, dd, xd, px, xd, py, reserve, rs.value)
    y = d.get_raw(py, x)
    kept = y != 0
    frac = kept.mean()
    bad = abs(frac - 0.7) > 0.02
    bad += rel(y[kept], x[kept] / 0.7) > 1e-6
    dy = rng.standard_normal(shape).astype(dt)
    pdx = d.put(np.zeros_like(x))
    d.call("cudnnDropoutBackward", d.h, dd, xd, d.put(dy), xd, pdx, reserve, rs.value)
    dx = d.get_raw(pdx, x)
    bad += not np.array_equal(dx != 0, kept)
    bad += rel(dx[kept], dy[kept] / 0.7) > 1e-6
    # a second forward call drops other elements
    d.call("cudnnDropoutForward", d.h, dd, xd, px, xd, py, reserve, rs.value)
    bad += np.array_equal(d.get_raw(py, x) != 0, kept)
    return float(bad), 0.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    d = Dnn(a.lib)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            e, t = c(d)
            ok = e <= t
        except Exception:  # noqa: BLE001
            traceback.print_exc()
            e, t, ok = float("nan"), 0.0, False
        npass += ok
        nfail += not ok
        if a.v or not ok:
            print("%-6s %-24s err %.3g (tol %.3g)" % ("PASS" if ok else "FAIL", c.__name__, e, t), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
