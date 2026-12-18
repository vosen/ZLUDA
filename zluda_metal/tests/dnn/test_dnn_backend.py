#!/usr/bin/env python3
"""ZLUDA's cuDNN backend (graph) API (src/dnn/backend.rs) against numpy references, through the raw
cudnnBackend* calls a frontend makes: tensors, operation graphs, heuristics, engine configurations, execution plans
and variant packs. Graphs: convolution forward with a bias and activation fused after it (virtual tensors),
backward data and backward filter (alpha, beta, NHWC, groups, f16 / f64), every supported pointwise mode and its
gradient, comparisons, logic, binary select and generated indices, by-value scalars and broadcasts, batched matmul
(broadcast batch, transposed operands), reductions, an attention graph of primitive operations (causal mask,
softmax), graphs mixing half, float and double tensors, layer / instance / batch / RMS normalization forward
(training, inference, running averages) and backward, and the API's queries and refusals.

  test_dnn_backend.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import math
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_dnn import (CONV_CASES, DT, TOL, Dnn, conv_bwd_data_ref, conv_bwd_filter_ref, conv_ref, rel,  # noqa: E402
                      strided, unstride)

c_int, c_int64, c_void_p = ctypes.c_int, ctypes.c_int64, ctypes.c_void_p
rng = np.random.default_rng(7)
CASES = []

# cudnnBackendDescriptorType_t
POINTWISE, CONVOLUTION, ENGINE, ENGINECFG, ENGINEHEUR, EXECUTION_PLAN = 0, 1, 2, 3, 4, 5
OP_CONV_FWD, OP_CONV_BWD_FILTER, OP_CONV_BWD_DATA, OP_POINTWISE = 10, 11, 12, 13
OPERATIONGRAPH, VARIANT_PACK, TENSOR, MATMUL, OP_MATMUL, REDUCTION, OP_REDUCTION = 15, 16, 17, 18, 19, 21, 22
# cudnnBackendAttributeType_t
T_HANDLE, T_DATA_TYPE, T_BOOLEAN, T_INT64, T_FLOAT, T_DOUBLE, T_VOID_PTR = 0, 1, 2, 3, 4, 5, 6
T_CONV_MODE, T_HEUR_MODE, T_POINTWISE_MODE, T_DESC, T_REDUCTION_OP, T_CHAR = 7, 8, 14, 15, 18, 24
CTYPE = {T_HANDLE: c_void_p, T_DATA_TYPE: c_int, T_BOOLEAN: ctypes.c_bool, T_INT64: c_int64, T_FLOAT: ctypes.c_float,
         T_DOUBLE: ctypes.c_double, T_VOID_PTR: c_void_p, T_CONV_MODE: c_int, T_HEUR_MODE: c_int, 27: c_int, 28: c_int,
         T_POINTWISE_MODE: c_int, T_DESC: c_void_p, T_REDUCTION_OP: c_int, T_CHAR: ctypes.c_char}
# cudnnBackendAttributeName_t
PW_MODE, PW_MATH_PREC, PW_RELU_LO, PW_RELU_HI, PW_RELU_SLOPE, PW_ELU_ALPHA, PW_SOFTPLUS_BETA, PW_SWISH_BETA = 0, 1, 3, 4, 5, 6, 7, 8
PW_AXIS = 9
CONV_COMP_TYPE, CONV_MODE, CONV_DIL, CONV_STRIDES, CONV_POST, CONV_PRE, CONV_SPATIAL = 100, 101, 102, 103, 104, 105, 106
HEUR_MODE, HEUR_GRAPH, HEUR_RESULTS = 200, 201, 202
CFG_ENGINE, CFG_KNOBS, CFG_WORKSPACE = 300, 302, 303
PLAN_HANDLE, PLAN_CFG, PLAN_WORKSPACE, PLAN_JSON = 400, 401, 402, 405
FWD, BWD_DATA, BWD_FILTER = 700, 706, 712
OPW_PW, OPW_X, OPW_B, OPW_Y, OPW_ALPHA1, OPW_ALPHA2, OPW_DX, OPW_DY, OPW_T = 750, 751, 752, 753, 754, 755, 756, 757, 758
GRAPH_HANDLE, GRAPH_OPS, GRAPH_ENGINES = 800, 801, 802
TS_ALIGN, TS_DT, TS_DIMS, TS_STRIDES, TS_UID, TS_VIRTUAL, TS_BY_VALUE = 900, 901, 902, 903, 906, 907, 908
VP_UIDS, VP_PTRS, VP_WORKSPACE = 1000, 1001, 1003
ENGINE_GRAPH, ENGINE_INDEX, ENGINE_KNOBS, ENGINE_NOTES = 1300, 1301, 1302, 1303
MM_COMP, OPMM_A, OPMM_B, OPMM_C, OPMM_DESC = 1500, 1520, 1521, 1522, 1523
RED_OP, RED_COMP, OPRED_X, OPRED_Y, OPRED_DESC = 1600, 1601, 1610, 1611, 1612
OP_NORM_FWD, OP_NORM_BWD, T_NORM_MODE, T_NORM_PHASE = 29, 30, 27, 28
NF = dict(mode=2000, phase=2001, x=2002, mean=2003, inv=2004, scale=2005, bias=2006, eps=2007, factor=2008,
          in_rm=2009, in_rv=2010, out_rm=2011, out_rv=2012, y=2013)
NB = dict(mode=2100, x=2101, mean=2102, inv=2103, dy=2104, scale=2105, eps=2106, dscale=2107, dbias=2108, dx=2109)
LAYER, INSTANCE, BATCH, GROUP, RMS = 0, 1, 2, 3, 4

BAD_PARAM, NOT_SUPPORTED = 2000, 3000


def case(f):
    CASES.append(f)
    return f


class Backend:
    def __init__(self, d):
        self.d, l = d, d.l
        l.cudnnBackendCreateDescriptor.argtypes = [c_int, ctypes.POINTER(c_void_p)]
        l.cudnnBackendSetAttribute.argtypes = [c_void_p, c_int, c_int, c_int64, c_void_p]
        l.cudnnBackendGetAttribute.argtypes = [c_void_p, c_int, c_int, c_int64, ctypes.POINTER(c_int64), c_void_p]
        for f in ("cudnnBackendFinalize", "cudnnBackendDestroyDescriptor"):
            getattr(l, f).argtypes = [c_void_p]
        l.cudnnBackendExecute.argtypes = [c_void_p, c_void_p, c_void_p]
        l.cudnnGetExecutionPlanWorkspaceSize.argtypes = [c_void_p, c_void_p, c_void_p, ctypes.POINTER(ctypes.c_size_t)]
        self.uid = 100

    def create(self, kind):
        p = c_void_p()
        self.d.call("cudnnBackendCreateDescriptor", kind, ctypes.byref(p))
        return p

    def set(self, desc, name, ty, *vals):
        arr = (CTYPE[ty] * len(vals))(*[v.value if isinstance(v, c_void_p) else v for v in vals])
        self.d.call("cudnnBackendSetAttribute", desc, name, ty, len(vals), ctypes.cast(arr, c_void_p))

    def get(self, desc, name, ty, n=16):
        arr = (CTYPE[ty] * n)()
        cnt = c_int64()
        self.d.call("cudnnBackendGetAttribute", desc, name, ty, n, ctypes.byref(cnt), ctypes.cast(arr, c_void_p))
        return list(arr[:cnt.value])

    def fin(self, desc):
        r = self.d.l.cudnnBackendFinalize(desc)
        if r:
            raise RuntimeError("cudnnBackendFinalize returned %d" % r)
        return desc

    def tensor(self, dt, dims, strides=None, virtual=False, by_value=False):
        """a finalized tensor descriptor and its unique id"""
        dims = list(dims)
        if strides is None:
            strides = [int(np.prod(dims[j + 1:])) for j in range(len(dims))]
        t = self.create(TENSOR)
        self.uid += 1
        self.set(t, TS_DT, T_DATA_TYPE, DT[dt])
        self.set(t, TS_DIMS, T_INT64, *dims)
        self.set(t, TS_STRIDES, T_INT64, *strides)
        self.set(t, TS_UID, T_INT64, self.uid)
        self.set(t, TS_ALIGN, T_INT64, 16)
        if virtual:
            self.set(t, TS_VIRTUAL, T_BOOLEAN, True)
        if by_value:
            self.set(t, TS_BY_VALUE, T_BOOLEAN, True)
        self.fin(t)
        return t, self.uid

    def conv(self, pad, stride, dil, mode=1, comp=0):
        c = self.create(CONVOLUTION)
        n = len(pad)
        self.set(c, CONV_SPATIAL, T_INT64, n)
        self.set(c, CONV_COMP_TYPE, T_DATA_TYPE, comp)
        self.set(c, CONV_MODE, T_CONV_MODE, mode)
        self.set(c, CONV_PRE, T_INT64, *pad)
        self.set(c, CONV_POST, T_INT64, *pad)
        self.set(c, CONV_STRIDES, T_INT64, *stride)
        self.set(c, CONV_DIL, T_INT64, *dil)
        return self.fin(c)

    def pw_desc(self, mode, **params):
        p = self.create(POINTWISE)
        self.set(p, PW_MODE, T_POINTWISE_MODE, mode)
        self.set(p, PW_MATH_PREC, T_DATA_TYPE, 0)
        names = {"lo": PW_RELU_LO, "hi": PW_RELU_HI, "slope": PW_RELU_SLOPE, "elu": PW_ELU_ALPHA,
                 "softplus": PW_SOFTPLUS_BETA, "swish": PW_SWISH_BETA}
        for k, v in params.items():
            if k == "axis":
                self.set(p, PW_AXIS, T_INT64, v)
            else:
                self.set(p, names[k], T_DOUBLE, v)
        return self.fin(p)

    def pw(self, mode, x, y, b=None, dy=None, alpha1=None, alpha2=None, t=None, **params):
        op = self.create(OP_POINTWISE)
        self.set(op, OPW_PW, T_DESC, self.pw_desc(mode, **params))
        self.set(op, OPW_X, T_DESC, x)
        if dy is not None:
            self.set(op, OPW_DY, T_DESC, dy)
            self.set(op, OPW_DX, T_DESC, y)
        else:
            self.set(op, OPW_Y, T_DESC, y)
        if b is not None:
            self.set(op, OPW_B, T_DESC, b)
        if t is not None:
            self.set(op, OPW_T, T_DESC, t)
        if alpha1 is not None:
            self.set(op, OPW_ALPHA1, T_FLOAT, alpha1)
        if alpha2 is not None:
            self.set(op, OPW_ALPHA2, T_FLOAT, alpha2)
        return self.fin(op)

    def conv_op(self, kind, tensors, conv, alpha=1.0, beta=0.0, dt=np.float32):
        """kind's operation; tensors in attribute order after (alpha, beta, conv): fwd (w, x, y), bwd data
        (w, dx, dy), bwd filter (dw, x, dy)"""
        a0 = {OP_CONV_FWD: FWD, OP_CONV_BWD_DATA: BWD_DATA, OP_CONV_BWD_FILTER: BWD_FILTER}[kind]
        op = self.create(kind)
        sty = T_DOUBLE if dt == np.float64 else T_FLOAT
        self.set(op, a0, sty, alpha)
        self.set(op, a0 + 1, sty, beta)
        self.set(op, a0 + 2, T_DESC, conv)
        for j, t in enumerate(tensors):
            self.set(op, a0 + 3 + j, T_DESC, t)
        return self.fin(op)

    def matmul(self, a, b, c):
        mm = self.create(MATMUL)
        self.set(mm, MM_COMP, T_DATA_TYPE, 0)
        self.fin(mm)
        op = self.create(OP_MATMUL)
        self.set(op, OPMM_A, T_DESC, a)
        self.set(op, OPMM_B, T_DESC, b)
        self.set(op, OPMM_C, T_DESC, c)
        self.set(op, OPMM_DESC, T_DESC, mm)
        return self.fin(op)

    def reduction(self, op, x, y):
        r = self.create(REDUCTION)
        self.set(r, RED_OP, T_REDUCTION_OP, op)
        self.set(r, RED_COMP, T_DATA_TYPE, 0)
        self.fin(r)
        o = self.create(OP_REDUCTION)
        self.set(o, OPRED_X, T_DESC, x)
        self.set(o, OPRED_Y, T_DESC, y)
        self.set(o, OPRED_DESC, T_DESC, r)
        return self.fin(o)

    def norm(self, kind, mode, phase=None, **tensors):
        """a normalization operation: tensors by the NF / NB names"""
        o = self.create(kind)
        names = NF if kind == OP_NORM_FWD else NB
        self.set(o, names["mode"], T_NORM_MODE, mode)
        if phase is not None:
            self.set(o, NF["phase"], T_NORM_PHASE, phase)
        for k, v in tensors.items():
            self.set(o, names[k], T_DESC, v)
        return self.fin(o)

    def graph(self, *ops):
        g = self.create(OPERATIONGRAPH)
        self.set(g, GRAPH_HANDLE, T_HANDLE, self.d.h)
        self.set(g, GRAPH_OPS, T_DESC, *ops)
        return self.fin(g)

    def configs(self, g):
        h = self.create(ENGINEHEUR)
        self.set(h, HEUR_GRAPH, T_DESC, g)
        self.set(h, HEUR_MODE, T_HEUR_MODE, 0)
        self.fin(h)
        cnt = c_int64()
        self.d.call("cudnnBackendGetAttribute", h, HEUR_RESULTS, T_DESC, 0, ctypes.byref(cnt), None)
        cfgs = [self.create(ENGINECFG) for _ in range(cnt.value)]
        if cfgs:
            arr = (c_void_p * len(cfgs))(*[c.value for c in cfgs])
            got = c_int64()
            self.d.call("cudnnBackendGetAttribute", h, HEUR_RESULTS, T_DESC, len(cfgs), ctypes.byref(got),
                        ctypes.cast(arr, c_void_p))
        return cfgs

    def plan(self, *ops):
        g = self.graph(*ops)
        cfgs = self.configs(g)
        if not cfgs:
            raise RuntimeError("heuristics returned no engine configuration")
        p = self.create(EXECUTION_PLAN)
        self.set(p, PLAN_HANDLE, T_HANDLE, self.d.h)
        self.set(p, PLAN_CFG, T_DESC, cfgs[0])
        return self.fin(p)

    def run(self, plan, data):
        """execute with data {uid: device pointer (c_void_p) or host scalar (ctypes value)}"""
        vp = self.create(VARIANT_PACK)
        uids = list(data)
        ptrs = [v.value if isinstance(v, c_void_p) else ctypes.addressof(v) for v in data.values()]
        self.set(vp, VP_UIDS, T_INT64, *uids)
        self.set(vp, VP_PTRS, T_VOID_PTR, *ptrs)
        self.set(vp, VP_WORKSPACE, T_VOID_PTR, None)
        self.fin(vp)
        return self.d.l.cudnnBackendExecute(self.d.h, plan, vp)


def get(d, p, like):
    return d.get_raw(p, like).astype(np.float64)


def sig(x):
    return 1.0 / (1.0 + np.exp(-x))


ERF = np.vectorize(math.erf)
GC = math.sqrt(2 / math.pi)


def phi(x):
    return 0.5 * (1 + ERF(x / math.sqrt(2)))


def softplus(x, b):
    return np.logaddexp(0, b * x) / b


# pointwise modes: (mode, name, binary, reference (x, b), input range, params)
FWD_MODES = [
    (0, "add", True, lambda x, b: x + b, None, {}),
    (9, "sub", True, lambda x, b: x - b, None, {}),
    (1, "mul", True, lambda x, b: x * b, None, {}),
    (2, "min", True, np.minimum, None, {}),
    (3, "max", True, np.maximum, None, {}),
    (6, "div", True, lambda x, b: x / b, "away", {}),
    (5, "add_square", True, lambda x, b: x + b * b, None, {}),
    (8, "pow", True, lambda x, b: x ** b, "pos", {}),
    (4, "sqrt", False, lambda x, b: np.sqrt(x), "pos", {}),
    (10, "abs", False, lambda x, b: np.abs(x), None, {}),
    (11, "ceil", False, lambda x, b: np.ceil(x), None, {}),
    (12, "cos", False, lambda x, b: np.cos(x), None, {}),
    (13, "exp", False, lambda x, b: np.exp(x), None, {}),
    (14, "floor", False, lambda x, b: np.floor(x), None, {}),
    (15, "log", False, lambda x, b: np.log(x), "pos", {}),
    (16, "neg", False, lambda x, b: -x, None, {}),
    (17, "rsqrt", False, lambda x, b: 1 / np.sqrt(x), "pos", {}),
    (18, "sin", False, lambda x, b: np.sin(x), None, {}),
    (19, "tan", False, lambda x, b: np.tan(x), "small", {}),
    (20, "erf", False, lambda x, b: ERF(x), None, {}),
    (21, "identity", False, lambda x, b: x, None, {}),
    (22, "reciprocal", False, lambda x, b: 1 / x, "away", {}),
    (100, "relu", False, lambda x, b: np.maximum(x, 0), None, {}),
    (100, "relu_clipped_leaky", False, lambda x, b: np.minimum(np.where(x > 0, x, 0.1 * x), 0.8), None,
     {"slope": 0.1, "hi": 0.8}),
    (101, "tanh", False, lambda x, b: np.tanh(x), None, {}),
    (102, "sigmoid", False, lambda x, b: sig(x), None, {}),
    (103, "elu", False, lambda x, b: np.where(x > 0, x, 0.7 * (np.exp(x) - 1)), None, {"elu": 0.7}),
    (104, "gelu", False, lambda x, b: x * phi(x), None, {}),
    (105, "softplus", False, lambda x, b: softplus(x, 1.5), "wide", {"softplus": 1.5}),
    (106, "swish", False, lambda x, b: x * sig(1.3 * x), None, {"swish": 1.3}),
    (107, "gelu_tanh", False, lambda x, b: 0.5 * x * (1 + np.tanh(GC * (x + 0.044715 * x ** 3))), None, {}),
]


def gelu_tanh_grad(x):
    u = GC * (x + 0.044715 * x ** 3)
    th = np.tanh(u)
    return 0.5 * (1 + th) + 0.5 * x * (1 - th * th) * GC * (1 + 3 * 0.044715 * x * x)


# gradients: (mode, name, f'(x), params)
BWD_MODES = [
    (200, "relu_bwd", lambda x: (x > 0).astype(float), {}),
    (200, "relu_bwd_leaky", lambda x: np.where(x > 0, np.where(x < 0.8, 1.0, 0.0), 0.1), {"slope": 0.1, "hi": 0.8}),
    (201, "tanh_bwd", lambda x: 1 - np.tanh(x) ** 2, {}),
    (202, "sigmoid_bwd", lambda x: sig(x) * (1 - sig(x)), {}),
    (203, "elu_bwd", lambda x: np.where(x > 0, 1.0, 0.7 * np.exp(x)), {"elu": 0.7}),
    (204, "gelu_bwd", lambda x: phi(x) + x * np.exp(-x * x / 2) / math.sqrt(2 * math.pi), {}),
    (205, "softplus_bwd", lambda x: sig(1.5 * x), {"softplus": 1.5}),
    (206, "swish_bwd", lambda x: sig(1.3 * x) + 1.3 * x * sig(1.3 * x) * (1 - sig(1.3 * x)), {"swish": 1.3}),
    (207, "gelu_tanh_bwd", gelu_tanh_grad, {}),
]


def inputs(shape, kind, dt):
    x = rng.standard_normal(shape)
    if kind == "pos":
        x = np.abs(x) + 0.1
    elif kind == "away":
        x = np.sign(x) * (np.abs(x) + 0.5)
    elif kind == "small":
        x = x * 0.4
    elif kind == "wide":
        x = x * 8
    return x.astype(dt)


@case
def pointwise_modes(d):
    bk = Backend(d)
    err = 0.0
    shape = (2, 3, 5, 7)
    for dt in (np.float32, np.float64):
        tol = 2e-6 if dt == np.float32 else 1e-6  # (erf: Abramowitz and Stegun 7.1.26, 1.5e-7 absolute)
        for mode, name, binary, ref, kind, params in FWD_MODES:
            if dt == np.float64 and mode not in (0, 6, 13, 104, 105, 107):
                continue
            x = inputs(shape, kind, dt)
            b = inputs(shape, "pos" if mode == 8 else "away" if mode == 6 else None, dt) if binary else None
            if mode == 8:
                b = (b * 0.5).astype(dt)
            xd, xu = bk.tensor(dt, shape)
            yd, yu = bk.tensor(dt, shape)
            data = {xu: d.put(x), yu: d.put(np.zeros(shape, dt))}
            bd = None
            if binary:
                bd, bu = bk.tensor(dt, shape)
                data[bu] = d.put(b)
            plan = bk.plan(bk.pw(mode, xd, yd, b=bd, **params))
            d.ok(bk.run(plan, data), "execute " + name)
            want = ref(x.astype(np.float64), None if b is None else b.astype(np.float64))
            e = rel(get(d, data[yu], x), want)
            if mode in (11, 14):  # floor / ceil: exact
                e = float(np.max(np.abs(get(d, data[yu], x) - want)))
            if e > tol:
                print("  pointwise %s %s: rel err %.3g" % (np.dtype(dt).name, name, e))
            err = max(err, e / tol)
        for mode, name, grad, params in BWD_MODES:
            if dt == np.float64 and mode not in (200, 204):
                continue
            x = inputs(shape, None, dt)
            dy = inputs(shape, None, dt)
            xd, xu = bk.tensor(dt, shape)
            dyd, dyu = bk.tensor(dt, shape)
            dxd, dxu = bk.tensor(dt, shape)
            data = {xu: d.put(x), dyu: d.put(dy), dxu: d.put(np.zeros(shape, dt))}
            plan = bk.plan(bk.pw(mode, xd, dxd, dy=dyd, **params))
            d.ok(bk.run(plan, data), "execute " + name)
            want = grad(x.astype(np.float64)) * dy
            e = rel(get(d, data[dxu], x), want)
            if e > tol:
                print("  pointwise %s %s: rel err %.3g" % (np.dtype(dt).name, name, e))
            err = max(err, e / tol)
    return err, 1.0


@case
def pointwise_broadcast_scalar(d):
    """y = (x * scale) + bias[c] then relu: a by-value scalar, a broadcast bias, alphas, two virtual tensors"""
    bk = Backend(d)
    err = 0.0
    for dt in (np.float32, np.float16, np.float64):
        shape = (2, 4, 3, 5)
        x = rng.standard_normal(shape).astype(dt)
        bias = rng.standard_normal((1, 4, 1, 1)).astype(dt)
        xd, xu = bk.tensor(dt, shape)
        sd, su = bk.tensor(np.float32, (1, 1, 1, 1), by_value=True)
        bd, bu = bk.tensor(dt, (1, 4, 1, 1))
        t1, _ = bk.tensor(dt, shape, virtual=True)
        t2, _ = bk.tensor(dt, shape, virtual=True)
        yd, yu = bk.tensor(dt, shape)
        ops = [bk.pw(1, xd, t1, b=sd), bk.pw(0, t1, t2, b=bd, alpha1=2.0, alpha2=0.5), bk.pw(100, t2, yd)]
        plan = bk.plan(*reversed(ops))  # (any order: the graph sorts them)
        py = d.put(np.zeros(shape, dt))
        d.ok(bk.run(plan, {xu: d.put(x), su: ctypes.c_float(1.5), bu: d.put(bias), yu: py}), "execute")
        want = np.maximum(2 * (x.astype(np.float64) * 1.5) + 0.5 * bias.astype(np.float64), 0)
        e = rel(get(d, py, x), want) / TOL[dt]
        if e > 1:
            print("  pointwise_broadcast_scalar %s: %.3g" % (np.dtype(dt).name, e * TOL[dt]))
        err = max(err, e)
    return err, 1.0


def conv_tensors(bk, dt, shape, lay):
    st = strided(np.zeros(shape, dt), lay)[1]
    return bk.tensor(dt, shape, st), st


@case
def conv_bias_relu_graph(d):
    """conv -> + bias -> relu, the conv's and the add's outputs virtual"""
    bk = Backend(d)
    err = 0.0
    for c in CONV_CASES:
        name, dt, xs, ws, pad, stride, dil, G, mode, lay, fmt, al, be = c
        x = rng.standard_normal(xs).astype(dt)
        w = (rng.standard_normal(ws) / np.sqrt(np.prod(ws[1:]))).astype(dt)
        yr = conv_ref(x, w, pad, stride, dil, G, mode == 0)
        bias = rng.standard_normal((1, yr.shape[1]) + (1,) * (len(xs) - 2)).astype(dt)
        (xd, xu), xst = conv_tensors(bk, dt, xs, lay)
        (wd, wu), wst = conv_tensors(bk, dt, ws, "nhwc" if fmt == 1 else "nchw")
        (yd, yu), yst = conv_tensors(bk, dt, yr.shape, lay)
        cv, _ = bk.tensor(dt, yr.shape, yst, virtual=True)
        sv, _ = bk.tensor(dt, yr.shape, yst, virtual=True)
        bd, bu = bk.tensor(dt, bias.shape)
        conv = bk.conv(pad, stride, dil, mode, DT[dt] if dt != np.float16 else 0)
        plan = bk.plan(bk.conv_op(OP_CONV_FWD, [wd, xd, cv], conv, dt=dt), bk.pw(0, cv, sv, b=bd), bk.pw(100, sv, yd))
        yb = strided(np.zeros(yr.shape, dt), lay)[0]
        py = d.put_raw(yb)
        data = {xu: d.put_raw(strided(x, lay)[0]), wu: d.put_raw(strided(w, "nhwc" if fmt == 1 else "nchw")[0]),
                bu: d.put(bias), yu: py}
        d.ok(bk.run(plan, data), "execute " + name)
        got = unstride(d.get_raw(py, yb), yr.shape, yst, np.float64)
        want = np.maximum(yr + bias.astype(np.float64), 0)
        e = rel(got, want) / TOL[dt]
        if e > 1:
            print("  conv_bias_relu_graph %s: rel err %.3g" % (name, e * TOL[dt]))
        err = max(err, e)
    return err, 1.0


@case
def conv_backward_graphs(d):
    bk = Backend(d)
    err = 0.0
    for c in CONV_CASES:
        name, dt, xs, ws, pad, stride, dil, G, mode, lay, fmt, al, be = c
        flay = "nhwc" if fmt == 1 else "nchw"
        x = rng.standard_normal(xs).astype(dt)
        w = (rng.standard_normal(ws) / np.sqrt(np.prod(ws[1:]))).astype(dt)
        ys = conv_ref(x, w, pad, stride, dil, G, mode == 0).shape
        dy = rng.standard_normal(ys).astype(dt)
        conv = bk.conv(pad, stride, dil, mode, DT[dt] if dt != np.float16 else 0)
        (xd, xu), xst = conv_tensors(bk, dt, xs, lay)
        (wd, wu), wst = conv_tensors(bk, dt, ws, flay)
        (dyd, dyu), dyst = conv_tensors(bk, dt, ys, lay)
        # backward data: dx = al conv_bwd_data + be dx
        dx0 = rng.standard_normal(xs).astype(dt)
        dxb = strided(dx0, lay)[0]
        pdx = d.put_raw(dxb)
        plan = bk.plan(bk.conv_op(OP_CONV_BWD_DATA, [wd, xd, dyd], conv, al, be, dt))
        d.ok(bk.run(plan, {wu: d.put_raw(strided(w, flay)[0]), xu: pdx, dyu: d.put_raw(strided(dy, lay)[0])}),
             "execute bwd data " + name)
        want = al * conv_bwd_data_ref(dy, w, xs, pad, stride, dil, G, mode == 0) + be * dx0.astype(np.float64)
        e = rel(unstride(d.get_raw(pdx, dxb), xs, xst, np.float64), want) / TOL[dt]
        if e > 1:
            print("  conv_backward_graphs data %s: rel err %.3g" % (name, e * TOL[dt]))
        err = max(err, e)
        # backward filter: dw = al conv_bwd_filter + be dw
        dw0 = rng.standard_normal(ws).astype(dt)
        dwb = strided(dw0, flay)[0]
        pdw = d.put_raw(dwb)
        plan = bk.plan(bk.conv_op(OP_CONV_BWD_FILTER, [wd, xd, dyd], conv, al, be, dt))
        d.ok(bk.run(plan, {wu: pdw, xu: d.put_raw(strided(x, lay)[0]), dyu: d.put_raw(strided(dy, lay)[0])}),
             "execute bwd filter " + name)
        want = al * conv_bwd_filter_ref(x, dy, ws, pad, stride, dil, G, mode == 0) + be * dw0.astype(np.float64)
        tol = TOL[dt] * (4 if dt == np.float16 else 1)
        e = rel(unstride(d.get_raw(pdw, dwb), ws, wst, np.float64), want) / tol
        if e > 1:
            print("  conv_backward_graphs filter %s: rel err %.3g" % (name, e * tol))
        err = max(err, e)
    return err, 1.0


@case
def matmul_graphs(d):
    bk = Backend(d)
    err = 0.0
    # (name, dtype, a dims, b dims, a transposed (column-major storage), b transposed)
    cases = [("plain", np.float32, (3, 17, 9), (3, 9, 13), False, False),
             ("bcast_b", np.float32, (4, 8, 5), (1, 5, 6), False, False),
             ("trans_a", np.float32, (2, 7, 11), (2, 11, 5), True, False),
             ("trans_b", np.float64, (2, 6, 4), (2, 4, 9), False, True),
             ("2d", np.float32, (33, 20), (20, 31), False, False),
             ("4d", np.float32, (2, 3, 5, 4), (2, 3, 4, 6), False, False),
             ("f16", np.float16, (2, 32, 64), (2, 64, 16), False, False)]
    for name, dt, ash, bsh, ta, tb in cases:
        a = rng.standard_normal(ash).astype(dt)
        b = rng.standard_normal(bsh).astype(dt)
        cs = np.broadcast_shapes(ash[:-2], bsh[:-2]) + (ash[-2], bsh[-1])

        def stored(m, trans):
            if not trans:
                return np.ascontiguousarray(m), None
            buf = np.ascontiguousarray(np.swapaxes(m, -1, -2))
            st = [int(np.prod(buf.shape[j + 1:])) for j in range(m.ndim)]
            st[-1], st[-2] = st[-2], st[-1]
            return buf, st
        ab, ast = stored(a, ta)
        bb, bst = stored(b, tb)
        ad, au = bk.tensor(dt, ash, ast)
        bd, bu = bk.tensor(dt, bsh, bst)
        cd, cu = bk.tensor(dt, cs)
        mm = bk.create(MATMUL)
        bk.set(mm, MM_COMP, T_DATA_TYPE, DT[dt] if dt != np.float16 else 0)
        bk.fin(mm)
        op = bk.create(OP_MATMUL)
        bk.set(op, OPMM_A, T_DESC, ad)
        bk.set(op, OPMM_B, T_DESC, bd)
        bk.set(op, OPMM_C, T_DESC, cd)
        bk.set(op, OPMM_DESC, T_DESC, mm)
        bk.fin(op)
        plan = bk.plan(op)
        pc = d.put(np.zeros(cs, dt))
        d.ok(bk.run(plan, {au: d.put_raw(ab), bu: d.put_raw(bb), cu: pc}), "execute " + name)
        want = np.matmul(a.astype(np.float64), b.astype(np.float64))
        e = rel(get(d, pc, np.zeros(cs, dt)), want) / TOL[dt]
        if e > 1:
            print("  matmul %s: rel err %.3g" % (name, e * TOL[dt]))
        err = max(err, e)
    return err, 1.0


@case
def reduction_graphs(d):
    bk = Backend(d)
    err = 0.0
    shape = (3, 4, 50)
    x = rng.standard_normal(shape).astype(np.float32)
    refs = {0: lambda v, ax: v.sum(ax, keepdims=True), 2: lambda v, ax: v.min(ax, keepdims=True),
            3: lambda v, ax: v.max(ax, keepdims=True), 5: lambda v, ax: v.mean(ax, keepdims=True),
            7: lambda v, ax: np.sqrt((v * v).sum(ax, keepdims=True))}
    for op, ref in refs.items():
        for ax in ((2,), (0, 2)):
            ysh = tuple(1 if j in ax else s for j, s in enumerate(shape))
            xd, xu = bk.tensor(np.float32, shape)
            yd, yu = bk.tensor(np.float32, ysh)
            r = bk.create(REDUCTION)
            bk.set(r, RED_OP, T_REDUCTION_OP, op)
            bk.set(r, RED_COMP, T_DATA_TYPE, 0)
            bk.fin(r)
            o = bk.create(OP_REDUCTION)
            bk.set(o, OPRED_X, T_DESC, xd)
            bk.set(o, OPRED_Y, T_DESC, yd)
            bk.set(o, OPRED_DESC, T_DESC, r)
            bk.fin(o)
            plan = bk.plan(o)
            py = d.put(np.zeros(ysh, np.float32))
            d.ok(bk.run(plan, {xu: d.put(x), yu: py}), "execute reduction %d" % op)
            want = ref(x.astype(np.float64), ax)
            e = rel(get(d, py, np.zeros(ysh, np.float32)), want, np.abs(x).sum(ax, keepdims=True)) / 2e-6
            if e > 1:
                print("  reduction op %d axes %s: rel err %.3g" % (op, ax, e * 2e-6))
            err = max(err, e)
    return err, 1.0


@case
def compare_select_index(d):
    """comparisons and logic (1 / 0), binary select, generated indices"""
    bk = Backend(d)
    shape = (2, 3, 5, 7)
    err = 0.0
    x = rng.integers(-2, 3, shape).astype(np.float32)
    b = rng.integers(-2, 3, shape).astype(np.float32)
    refs = [(300, np.equal), (301, np.not_equal), (302, np.greater), (303, np.greater_equal), (304, np.less),
            (305, np.less_equal), (400, lambda u, v: (u != 0) & (v != 0)), (401, lambda u, v: (u != 0) | (v != 0)),
            (402, lambda u, v: u == 0)]
    for mode, ref in refs:
        xd, xu = bk.tensor(np.float32, shape)
        yd, yu = bk.tensor(np.float32, shape)
        data = {xu: d.put(x), yu: d.put(np.zeros(shape, np.float32))}
        bd = None
        if mode != 402:
            bd, bu = bk.tensor(np.float32, shape)
            data[bu] = d.put(b)
        d.ok(bk.run(bk.plan(bk.pw(mode, xd, yd, b=bd)), data), "execute %d" % mode)
        e = float(np.max(np.abs(get(d, data[yu], x) - ref(x, b).astype(np.float64))))
        if e:
            print("  compare mode %d: %d wrong" % (mode, np.count_nonzero(get(d, data[yu], x) - ref(x, b))))
        err = max(err, e)
    for dt in (np.float32, np.float16):
        xs = rng.standard_normal(shape).astype(dt)
        bs = rng.standard_normal(shape).astype(dt)
        cs = rng.integers(0, 2, (1, 3, 5, 1)).astype(dt)
        xd, xu = bk.tensor(dt, shape)
        bd, bu = bk.tensor(dt, shape)
        cd, cu = bk.tensor(dt, cs.shape)
        yd, yu = bk.tensor(dt, shape)
        py = d.put(np.zeros(shape, dt))
        d.ok(bk.run(bk.plan(bk.pw(601, xd, yd, b=bd, t=cd)), {xu: d.put(xs), bu: d.put(bs), cu: d.put(cs), yu: py}),
             "execute select")
        err = max(err, float(np.max(np.abs(get(d, py, xs) - np.where(cs != 0, xs, bs)))))
        for axis in range(4):
            xd, xu = bk.tensor(dt, shape)
            yd, yu = bk.tensor(dt, shape)
            py = d.put(np.zeros(shape, dt))
            d.ok(bk.run(bk.plan(bk.pw(501, xd, yd, axis=axis)), {xu: d.put(xs), yu: py}), "execute gen_index")
            want = np.broadcast_to(np.arange(shape[axis]).reshape([-1 if j == axis else 1 for j in range(4)]), shape)
            err = max(err, float(np.max(np.abs(get(d, py, xs) - want))))
    return err, 0.0


@case
def attention_graph(d):
    """O = softmax(causal(Q K^T scale)) V from primitive operations: two matmuls (K read transposed), a by-value
    scale, generated row and column indices, a comparison and a select with a by-value -inf, max and sum
    reductions, sub, exp and div; everything between Q, K, V and O virtual"""
    bk = Backend(d)
    err = 0.0
    B, H, S, D = 2, 3, 24, 16
    for dt, tol in ((np.float32, 2e-5), (np.float16, 1e-2)):
        q = rng.standard_normal((B, H, S, D)).astype(dt)
        k = rng.standard_normal((B, H, S, D)).astype(dt)
        v = rng.standard_normal((B, H, S, D)).astype(dt)
        qd, qu = bk.tensor(dt, (B, H, S, D))
        # K^T as [B, H, D, S] over K's [B, H, S, D] storage
        ktd, ku = bk.tensor(dt, (B, H, D, S), (H * S * D, S * D, 1, D))
        vd, vu = bk.tensor(dt, (B, H, S, D))
        od, ou = bk.tensor(dt, (B, H, S, D))
        ss = (B, H, S, S)
        st = (B, H, S, 1)
        vt = lambda shape: bk.tensor(dt, shape, virtual=True)[0]  # noqa: E731
        s1, s2, row, col, mask, s3, mx, s4, s5, sm, p = (vt(ss), vt(ss), vt(ss), vt(ss), vt(ss), vt(ss), vt(st),
                                                         vt(ss), vt(ss), vt(st), vt(ss))
        scd, scu = bk.tensor(np.float32, (1, 1, 1, 1), by_value=True)
        nid, niu = bk.tensor(np.float32, (1, 1, 1, 1), by_value=True)
        ops = [bk.matmul(qd, ktd, s1), bk.pw(1, s1, s2, b=scd), bk.pw(501, s2, row, axis=2),
               bk.pw(501, s2, col, axis=3), bk.pw(303, row, mask, b=col), bk.pw(601, s2, s3, b=nid, t=mask),
               bk.reduction(3, s3, mx), bk.pw(9, s3, s4, b=mx), bk.pw(13, s4, s5), bk.reduction(0, s5, sm),
               bk.pw(6, s5, p, b=sm), bk.matmul(p, vd, od)]
        plan = bk.plan(*ops)
        po = d.put(np.zeros((B, H, S, D), dt))
        scale = 1 / math.sqrt(D)
        d.ok(bk.run(plan, {qu: d.put(q), ku: d.put(k), vu: d.put(v), ou: po, scu: ctypes.c_float(scale),
                           niu: ctypes.c_float(-np.inf)}), "execute attention")
        q64, k64, v64 = (a.astype(np.float64) for a in (q, k, v))
        sc = np.einsum("bhsd,bhtd->bhst", q64, k64) * scale
        sc = np.where(np.tril(np.ones((S, S), bool)), sc, -np.inf)
        pr = np.exp(sc - sc.max(-1, keepdims=True))
        pr /= pr.sum(-1, keepdims=True)
        want = np.einsum("bhst,bhtd->bhsd", pr, v64)
        e = rel(get(d, po, q), want) / tol
        if e > 1:
            print("  attention %s: rel err %.3g" % (np.dtype(dt).name, e * tol))
        err = max(err, e)
    return err, 1.0


@case
def mixed_types(d):
    """tensors of different types in one graph: converted to and from the compute type"""
    bk = Backend(d)
    err = 0.0
    shape = (2, 3, 6, 5)
    # half x + float bias -> double y (computed in double)
    x = rng.standard_normal(shape).astype(np.float16)
    bias = rng.standard_normal((1, 3, 1, 1)).astype(np.float32)
    xd, xu = bk.tensor(np.float16, shape)
    bd, bu = bk.tensor(np.float32, bias.shape)
    yd, yu = bk.tensor(np.float64, shape)
    py = d.put(np.zeros(shape, np.float64))
    d.ok(bk.run(bk.plan(bk.pw(0, xd, yd, b=bd)), {xu: d.put(x), bu: d.put(bias), yu: py}), "execute add")
    err = max(err, rel(get(d, py, np.zeros(shape)), x.astype(np.float64) + bias) / 1e-12)
    # a half convolution with a float output, strided (NHWC) half input, relu in float
    xs, ws, pad = (2, 4, 7, 6), (5, 4, 3, 3), (1, 1)
    xh = rng.standard_normal(xs).astype(np.float16)
    wh = (rng.standard_normal(ws) / 6).astype(np.float16)
    yr = np.maximum(conv_ref(xh, wh, pad, (1, 1), (1, 1), 1, False), 0)
    (xd, xu), _ = conv_tensors(bk, np.float16, xs, "nhwc")
    wd, wu = bk.tensor(np.float16, ws)
    cv, _ = bk.tensor(np.float16, yr.shape, virtual=True)
    yd, yu = bk.tensor(np.float32, yr.shape)
    conv = bk.conv(pad, (1, 1), (1, 1), 1, 0)
    py = d.put(np.zeros(yr.shape, np.float32))
    plan = bk.plan(bk.conv_op(OP_CONV_FWD, [wd, xd, cv], conv), bk.pw(100, cv, yd))
    d.ok(bk.run(plan, {xu: d.put_raw(strided(xh, "nhwc")[0]), wu: d.put(wh), yu: py}), "execute conv")
    e = rel(get(d, py, np.zeros(yr.shape, np.float32)), yr) / 2e-5
    if e > 1:
        print("  mixed conv: rel err %.3g" % (e * 2e-5))
    err = max(err, e)
    return err, 1.0


def norm_ref(x, mode, ax, scale, bias, eps):
    """y, mean, inv (the statistics with x's rank) of a normalization over the axes ax"""
    x = x.astype(np.float64)
    mean = x.mean(ax, keepdims=True)
    var = (x * x).mean(ax, keepdims=True) if mode == RMS else x.var(ax, keepdims=True)
    inv = 1 / np.sqrt(var + eps)
    y = ((x if mode == RMS else x - mean) * inv) * scale
    if bias is not None:
        y = y + bias
    return y, mean, inv, var


NORM_AXES = {LAYER: (1, 2, 3), INSTANCE: (2, 3), BATCH: (0, 2, 3), RMS: (1, 2, 3)}


def stat_shape(shape, ax):
    return tuple(1 if j in ax else v for j, v in enumerate(shape))


@case
def norm_forward(d):
    """layer, instance, batch (training with running averages, inference) and RMS norm forward; half data with
    float (or half) parameters and statistics"""
    bk = Backend(d)
    err = 0.0
    shape = (4, 6, 5, 3)
    eps = 1e-4
    for case in ((np.float32, LAYER, True), (np.float32, LAYER, False), (np.float32, INSTANCE, True),
                            (np.float32, BATCH, True), (np.float32, BATCH, False), (np.float32, RMS, True),
                            (np.float32, RMS, False), (np.float64, LAYER, True), (np.float16, LAYER, True),
                            (np.float16, BATCH, True), (np.float16, LAYER, True, np.float16),
                            (np.float16, BATCH, False, np.float16)):
        dt, mode, train, pt = case + ((np.float32 if case[0] == np.float16 else case[0]),) * (4 - len(case))
        ax = NORM_AXES[mode]
        ss = stat_shape(shape, ax)
        ps = (1,) + shape[1:] if mode in (LAYER, RMS) else (1, shape[1], 1, 1)
        x = (rng.standard_normal(shape) * 2 + 0.5).astype(dt)
        scale = rng.standard_normal(ps).astype(pt)
        bias = rng.standard_normal(ps).astype(pt)
        use_bias = mode != RMS or train
        y, mean, inv, var = norm_ref(x, mode, ax, scale, bias if use_bias else None, eps)
        t = {}
        data = {}
        for name, arr, dtype in (("x", x, dt), ("scale", scale, pt), ("bias", bias, pt)):
            if name == "bias" and not use_bias:
                continue
            desc, u = bk.tensor(dtype, arr.shape)
            t[name] = desc
            data[u] = d.put(arr)
        yd, yu = bk.tensor(dt, shape)
        t["y"] = yd
        py = d.put(np.zeros(shape, dt))
        data[yu] = py
        ed, eu = bk.tensor(np.float32, (1, 1, 1, 1), by_value=True)
        t["eps"] = ed
        data[eu] = ctypes.c_float(eps)
        outs = {}
        if train:
            for name in (("inv",) if mode == RMS else ("mean", "inv")):
                desc, u = bk.tensor(pt, ss)
                t[name] = desc
                outs[name] = d.put(np.zeros(ss, pt))
                data[u] = outs[name]
            if mode == BATCH:
                f = 0.25
                fd, fu = bk.tensor(np.float32, (1, 1, 1, 1), by_value=True)
                t["factor"] = fd
                data[fu] = ctypes.c_float(f)
                rm = rng.standard_normal(ss).astype(pt)
                rv = rng.random(ss).astype(pt) + 0.5
                for name, arr in (("in_rm", rm), ("in_rv", rv), ("out_rm", None), ("out_rv", None)):
                    desc, u = bk.tensor(pt, ss)
                    t[name] = desc
                    if arr is None:
                        outs[name] = d.put(np.zeros(ss, pt))
                        data[u] = outs[name]
                    else:
                        data[u] = d.put(arr)
                n = x.size // int(np.prod(ss))
                want_rm = (1 - f) * rm + f * mean
                want_rv = (1 - f) * rv + f * var * n / (n - 1)
        elif mode == BATCH:
            # inference from given statistics
            mean = rng.standard_normal(ss).astype(pt).astype(np.float64)
            inv = (rng.random(ss) + 0.5).astype(pt).astype(np.float64)
            y = (x.astype(np.float64) - mean) * inv * scale + bias
            for name, arr in (("mean", mean), ("inv", inv)):
                desc, u = bk.tensor(pt, ss)
                t[name] = desc
                data[u] = d.put(arr.astype(pt))
        tag = "%s %s %s" % (np.dtype(dt).name, {0: "layer", 1: "instance", 2: "batch", 4: "rms"}[mode],
                            "training" if train else "inference")
        op = bk.norm(OP_NORM_FWD, mode, 1 if train else 0, **t)
        d.ok(bk.run(bk.plan(op), data), "execute norm " + tag)
        tol = {np.float64: 1e-12, np.float32: 2e-6, np.float16: 2e-3}[dt]
        if pt == np.float16:
            tol = 4e-3  # (the statistics rounded to half too)
        checks = [("y", get(d, py, np.zeros(shape, dt)), y)]
        if train:
            checks.append(("inv", get(d, outs["inv"], np.zeros(ss, pt)), inv))
            if mode != RMS:
                checks.append(("mean", get(d, outs["mean"], np.zeros(ss, pt)), mean))
            if mode == BATCH:
                checks.append(("running mean", get(d, outs["out_rm"], np.zeros(ss, pt)), want_rm))
                checks.append(("running var", get(d, outs["out_rv"], np.zeros(ss, pt)), want_rv))
        for what, got, want in checks:
            e = rel(got, want) / tol
            if e > 1:
                print("  norm %s %s: rel err %.3g" % (tag, what, e * tol))
            err = max(err, e)
    # group norm is not supported: no engine configuration
    xd, _ = bk.tensor(np.float32, shape)
    yd, _ = bk.tensor(np.float32, shape)
    sd, _ = bk.tensor(np.float32, (1, shape[1], 1, 1))
    op = bk.norm(OP_NORM_FWD, GROUP, 0, x=xd, y=yd, scale=sd)
    if bk.configs(bk.graph(op)):
        print("  group norm: an engine configuration was offered")
        err = max(err, 2.0)
    return err, 1.0


@case
def norm_backward(d):
    """layer, instance, batch and RMS norm backward from the saved statistics: dx, dscale, dbias"""
    bk = Backend(d)
    err = 0.0
    shape = (4, 6, 5, 3)
    eps = 1e-4
    for dt, mode in ((np.float32, LAYER), (np.float32, INSTANCE), (np.float32, BATCH), (np.float32, RMS),
                     (np.float64, BATCH), (np.float16, LAYER)):
        ax = NORM_AXES[mode]
        ss = stat_shape(shape, ax)
        ps = (1,) + shape[1:] if mode in (LAYER, RMS) else (1, shape[1], 1, 1)
        pax = tuple(j for j in range(4) if ps[j] == 1)
        pt = np.float32 if dt == np.float16 else dt
        x = (rng.standard_normal(shape) * 2 + 0.5).astype(dt)
        dy = rng.standard_normal(shape).astype(dt)
        scale = rng.standard_normal(ps).astype(pt)
        _, mean, inv, _ = norm_ref(x, mode, ax, scale, None, eps)
        x64, dy64 = x.astype(np.float64), dy.astype(np.float64)
        xh = (x64 if mode == RMS else x64 - mean) * inv
        g = dy64 * scale
        dx = g - xh * (g * xh).mean(ax, keepdims=True)
        if mode != RMS:
            dx = dx - g.mean(ax, keepdims=True)
        dx = dx * inv
        dscale = (dy64 * xh).sum(pax, keepdims=True)
        dbias = dy64.sum(pax, keepdims=True)
        t, data, outs = {}, {}, {}
        ins = [("x", x, dt), ("dy", dy, dt), ("scale", scale, pt), ("inv", inv.astype(pt), pt)]
        if mode != RMS:
            ins.append(("mean", mean.astype(pt), pt))
        for name, arr, dtype in ins:
            desc, u = bk.tensor(dtype, arr.shape)
            t[name] = desc
            data[u] = d.put(arr)
        for name, sh, dtype in (("dx", shape, dt), ("dscale", ps, pt), ("dbias", ps, pt)):
            desc, u = bk.tensor(dtype, sh)
            t[name] = desc
            outs[name] = d.put(np.zeros(sh, dtype))
            data[u] = outs[name]
        tag = "%s %s" % (np.dtype(dt).name, {0: "layer", 1: "instance", 2: "batch", 4: "rms"}[mode])
        d.ok(bk.run(bk.plan(bk.norm(OP_NORM_BWD, mode, **t)), data), "execute norm backward " + tag)
        tol = {np.float64: 1e-11, np.float32: 1e-5, np.float16: 5e-3}[dt]
        for what, want, sh, dtype in (("dx", dx, shape, dt), ("dscale", dscale, ps, pt), ("dbias", dbias, ps, pt)):
            got = get(d, outs[what], np.zeros(sh, dtype))
            e = rel(got, want) / tol
            if e > 1:
                print("  norm backward %s %s: rel err %.3g" % (tag, what, e * tol))
            err = max(err, e)
    return err, 1.0


@case
def api_queries(d):
    """the queries a frontend makes, and what is refused"""
    bk = Backend(d)
    bad = []
    shape = (2, 3, 4, 4)
    xd, xu = bk.tensor(np.float32, shape)
    yd, yu = bk.tensor(np.float32, shape)
    if bk.get(xd, TS_DIMS, T_INT64) != list(shape) or bk.get(xd, TS_UID, T_INT64) != [xu]:
        bad.append("tensor attributes read back")
    if bk.get(xd, TS_DT, T_DATA_TYPE) != [0]:
        bad.append("tensor data type read back")
    op = bk.pw(100, xd, yd)
    g = bk.graph(op)
    if bk.get(g, GRAPH_ENGINES, T_INT64) != [1]:
        bad.append("engine global count")
    cfgs = bk.configs(g)
    if len(cfgs) != 1:
        bad.append("heuristics: %d configurations" % len(cfgs))
    else:
        if bk.get(cfgs[0], CFG_WORKSPACE, T_INT64) != [0]:
            bad.append("config workspace")
        eng = bk.create(ENGINE)
        arr = (c_void_p * 1)(eng.value)
        cnt = c_int64()
        d.call("cudnnBackendGetAttribute", cfgs[0], CFG_ENGINE, T_DESC, 1, ctypes.byref(cnt), ctypes.cast(arr, c_void_p))
        if cnt.value != 1 or bk.get(eng, ENGINE_INDEX, T_INT64) != [0] or bk.get(eng, ENGINE_KNOBS, T_DESC) != []:
            bad.append("engine of the configuration")
        p = bk.create(EXECUTION_PLAN)
        bk.set(p, PLAN_HANDLE, T_HANDLE, d.h)
        bk.set(p, PLAN_CFG, T_DESC, cfgs[0])
        bk.fin(p)
        if bk.get(p, PLAN_WORKSPACE, T_INT64) != [0]:
            bad.append("plan workspace")
        ws = ctypes.c_size_t(99)
        d.call("cudnnGetExecutionPlanWorkspaceSize", d.h, p, None, ctypes.byref(ws))
        if ws.value != 0:
            bad.append("cudnnGetExecutionPlanWorkspaceSize")
        if not bytes(bk.get(p, PLAN_JSON, T_CHAR, 256)).startswith(b"{"):
            bad.append("plan JSON")
        # a variant pack without one of the graph's tensors
        if bk.run(p, {xu: d.put(np.zeros(shape, np.float32))}) != BAD_PARAM:
            bad.append("execute without y's pointer")
    # an unsupported pointwise mode (atan2): no configurations
    zd, zu = bk.tensor(np.float32, shape)
    g2 = bk.graph(bk.pw(23, xd, zd, b=yd))
    if bk.configs(g2):
        bad.append("heuristics for a comparison graph")
    # descriptor misuse
    t = bk.create(TENSOR)
    if d.l.cudnnBackendFinalize(t) != BAD_PARAM:
        bad.append("finalizing a tensor with nothing set")
    if d.l.cudnnBackendSetAttribute(xd, TS_UID, T_INT64, 1, ctypes.cast(ctypes.byref(c_int64(5)), c_void_p)) != BAD_PARAM:
        bad.append("SetAttribute after Finalize")
    for b in bad:
        print("  api_queries:", b)
    return float(len(bad)), 0.0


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
            print("%-6s %-28s err %.3g (tol %.3g)" % ("PASS" if ok else "FAIL", c.__name__, e, t), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
