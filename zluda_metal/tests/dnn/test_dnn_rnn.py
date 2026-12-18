"""ZLUDA's cuDNN RNN API (src/dnn/rnn.rs) against a numpy reference of the cells' documented equations: RNN with
ReLU and tanh, LSTM (with and without cell clipping), GRU; one and two directions, stacked layers, every bias mode,
sequences of their own lengths in the three data layouts (padding filled), absent initial states; inference and
training forward; backward data and backward weights (set and add) against central differences of the reference
in double; the descriptors' queries and refusals.

  test_dnn_rnn.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_dnn import DT, Dnn  # noqa: E402

c_int, c_uint, c_void_p, c_size_t, c_double = ctypes.c_int, ctypes.c_uint, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_double
rng = np.random.default_rng(11)
CASES = []
RELU, TANH, LSTM, GRU = 0, 1, 2, 3
NO_BIAS, INP_BIAS, DOUBLE_BIAS, REC_BIAS = 0, 1, 2, 3
SEQ, PACKED, BATCH = 0, 1, 2
INFERENCE, TRAINING = 0, 1
GATES = {RELU: 1, TANH: 1, LSTM: 4, GRU: 3}
NAMES = {RELU: "relu", TANH: "tanh", LSTM: "lstm", GRU: "gru"}
BAD_PARAM, NOT_SUPPORTED = 2000, 3000


def case(f):
    CASES.append(f)
    return f


def sig(v):
    return 1 / (1 + np.exp(-v))


class Cfg:
    def __init__(self, mode, inp, hid, layers, dirs, bias=DOUBLE_BIAS, clip=None):
        self.mode, self.inp, self.hid, self.layers, self.dirs, self.bias, self.clip = mode, inp, hid, layers, dirs, bias, clip
        self.g = GATES[mode]

    def in_size(self, l):
        return self.inp if l == 0 else self.hid * self.dirs

    def name(self):
        return "%s L%d %s%s%s" % (NAMES[self.mode], self.layers, "bi" if self.dirs == 2 else "uni",
                                  " bias%d" % self.bias if self.bias != DOUBLE_BIAS else "", " clip" if self.clip else "")


def ref_forward(cfg, params, x, lens, hx, cx):
    """y [T][B][dirs H] (0 past a sequence's end), hy, cy; params[p] = (W, R, bW, bR), gates stacked"""
    T, B = x.shape[:2]
    H = cfg.hid
    inp = x.astype(np.float64)
    hy = np.zeros((cfg.layers * cfg.dirs, B, H))
    cy = np.zeros_like(hy)
    act_all = np.arange(T)[:, None] < np.asarray(lens)[None, :]
    for l in range(cfg.layers):
        out = np.zeros((T, B, cfg.dirs * H))
        for d in range(cfg.dirs):
            p = l * cfg.dirs + d
            W, R, bW, bR = params[p]
            h, c = hx[p].astype(np.float64).copy(), cx[p].astype(np.float64).copy()
            for t in (range(T) if d == 0 else range(T - 1, -1, -1)):
                xp = inp[t] @ W.T + bW
                rp = h @ R.T + bR
                if cfg.mode in (RELU, TANH):
                    a = xp + rp
                    hn, cn = (np.maximum(a, 0) if cfg.mode == RELU else np.tanh(a)), c
                elif cfg.mode == LSTM:
                    a = xp + rp
                    i, f, g, o = sig(a[:, :H]), sig(a[:, H:2 * H]), np.tanh(a[:, 2 * H:3 * H]), sig(a[:, 3 * H:])
                    cn = f * c + i * g
                    if cfg.clip:
                        cn = np.clip(cn, *cfg.clip)
                    hn = o * np.tanh(cn)
                else:
                    r, z = sig(xp[:, :H] + rp[:, :H]), sig(xp[:, H:2 * H] + rp[:, H:2 * H])
                    hh = np.tanh(xp[:, 2 * H:] + r * rp[:, 2 * H:])
                    hn, cn = (1 - z) * hh + z * h, c
                m = act_all[t][:, None]
                h, c = np.where(m, hn, h), np.where(m, cn, c)
                out[t, :, d * H:(d + 1) * H] = np.where(m, hn, 0)
            hy[p], cy[p] = h, c
        inp = out
    return inp, hy, cy


def to_layout(a, lens, layout):
    """the [T][B][v] array as the layout's buffer (packed: sequences sorted by decreasing length)"""
    T, B, v = a.shape
    if layout == SEQ:
        return np.ascontiguousarray(a.reshape(T * B, v))
    if layout == BATCH:
        return np.ascontiguousarray(a.transpose(1, 0, 2).reshape(B * T, v))
    rows = [a[t, b] for t in range(T) for b in range(B) if lens[b] > t]
    return np.ascontiguousarray(np.array(rows).reshape(-1, v))


def from_layout(buf, lens, layout, T, B):
    v = buf.shape[-1]
    if layout == SEQ:
        return buf.reshape(T, B, v)
    if layout == BATCH:
        return buf.reshape(B, T, v).transpose(1, 0, 2)
    out = np.zeros((T, B, v), buf.dtype)
    r = 0
    for t in range(T):
        for b in range(B):
            if lens[b] > t:
                out[t, b] = buf[r]
                r += 1
    return out


class Rnn:
    def __init__(self, d, cfg, dt):
        self.d, self.cfg, self.dt = d, cfg, dt
        l = d.l
        l.cudnnSetRNNDescriptor_v8.argtypes = [c_void_p] + [c_int] * 8 + [ctypes.c_int32] * 4 + [c_void_p, c_uint]
        l.cudnnSetRNNDataDescriptor.argtypes = [c_void_p, c_int, c_int, c_int, c_int, c_int, c_void_p, c_void_p]
        l.cudnnGetRNNWeightSpaceSize.argtypes = [c_void_p, c_void_p, ctypes.POINTER(c_size_t)]
        l.cudnnGetRNNTempSpaceSizes.argtypes = [c_void_p, c_void_p, c_int, c_void_p, ctypes.POINTER(c_size_t),
                                                ctypes.POINTER(c_size_t)]
        l.cudnnGetRNNWeightParams.argtypes = [c_void_p, c_void_p, ctypes.c_int32, c_size_t, c_void_p, ctypes.c_int32,
                                              c_void_p, ctypes.POINTER(c_void_p), c_void_p, ctypes.POINTER(c_void_p)]
        l.cudnnRNNForward.argtypes = ([c_void_p, c_void_p, c_int, c_void_p] + [c_void_p] * 10
                                      + [c_size_t, c_void_p, c_size_t, c_void_p, c_size_t, c_void_p])
        l.cudnnRNNBackwardData_v8.argtypes = ([c_void_p, c_void_p, c_void_p] + [c_void_p] * 13
                                              + [c_size_t, c_void_p, c_size_t, c_void_p, c_size_t, c_void_p])
        l.cudnnRNNBackwardWeights_v8.argtypes = ([c_void_p, c_void_p, c_int, c_void_p] + [c_void_p] * 6
                                                 + [c_size_t, c_void_p, c_size_t, c_void_p, c_size_t, c_void_p])
        l.cudnnRNNSetClip_v8.argtypes = [c_void_p, c_int, c_int, c_double, c_double]
        self.desc = c_void_p()
        d.call("cudnnCreateRNNDescriptor", ctypes.byref(self.desc))
        d.call("cudnnSetRNNDescriptor_v8", self.desc, 0, cfg.mode, cfg.bias, cfg.dirs - 1, 0, DT[dt], DT[dt], 0,
               cfg.inp, cfg.hid, cfg.hid, cfg.layers, None, 0)
        if cfg.clip:
            d.call("cudnnRNNSetClip_v8", self.desc, 1, 0, cfg.clip[0], cfg.clip[1])
        sz = c_size_t()
        d.call("cudnnGetRNNWeightSpaceSize", d.h, self.desc, ctypes.byref(sz))
        self.wsize = sz.value
        self.es = np.dtype(dt).itemsize

    def params(self, wv, wptr):
        """each pseudo-layer's (W, R, bW, bR) from the weight vector wv, as cudnnGetRNNWeightParams places them"""
        if getattr(self, "places", None) is None:
            self.places = self.query(wptr)
        g = self.cfg.g
        out = []
        for mats, biases in self.places:
            m = [wv[o:o + rr * cc].reshape(rr, cc) for o, rr, cc in mats]
            b = [wv[o:o + rr] if o is not None else np.zeros(rr) for o, rr in biases]
            out.append((np.concatenate(m[:g]), np.concatenate(m[g:]), np.concatenate(b[:g]), np.concatenate(b[g:])))
        return out

    def query(self, wptr):
        """per pseudo-layer the (offset, rows, cols) of each linear layer's matrix and (offset or None, rows) of its
        bias, in elements"""
        d, cfg = self.d, self.cfg
        md, bd = c_void_p(), c_void_p()
        d.call("cudnnCreateTensorDescriptor", ctypes.byref(md))
        d.call("cudnnCreateTensorDescriptor", ctypes.byref(bd))
        out = []
        for p in range(cfg.layers * cfg.dirs):
            mats, biases = [], []
            for lin in range(2 * cfg.g):
                ma, ba = c_void_p(), c_void_p()
                d.call("cudnnGetRNNWeightParams", d.h, self.desc, p, self.wsize, wptr, lin, md, ctypes.byref(ma), bd,
                       ctypes.byref(ba))
                dt, nd = c_int(), c_int()
                dims, st = (c_int * 8)(), (c_int * 8)()
                d.call("cudnnGetTensorNdDescriptor", md, 8, ctypes.byref(dt), ctypes.byref(nd), dims, st)
                rows, cols = dims[1], dims[2]
                mats.append((((ma.value or 0) - wptr.value) // self.es, rows, cols))
                biases.append(((ba.value - wptr.value) // self.es if ba.value else None, rows))
            out.append((mats, biases))
        return out

    def data(self, T, B, v, lens, layout, fill=None):
        dd = c_void_p()
        self.d.call("cudnnCreateRNNDataDescriptor", ctypes.byref(dd))
        f = None
        if fill is not None:
            f = ctypes.byref(np.ctypeslib.as_ctypes_type(self.dt)(fill))
        self.d.call("cudnnSetRNNDataDescriptor", dd, DT[self.dt], layout, T, B, v, (c_int * B)(*lens), f)
        return dd

    def state(self, B):
        return self.d.tensor(self.dt, (self.cfg.layers * self.cfg.dirs, B, self.cfg.hid))

    def sizes(self, xd, mode):
        ws, rs = c_size_t(), c_size_t()
        self.d.call("cudnnGetRNNTempSpaceSizes", self.d.h, self.desc, mode, xd, ctypes.byref(ws), ctypes.byref(rs))
        return ws.value, rs.value


def setup(d, cfg, dt, T, lens, layout, fill=None, with_h=True, with_c=True):
    B = len(lens)
    r = Rnn(d, cfg, dt)
    nw = r.wsize // r.es
    wv = (rng.standard_normal(nw) / np.sqrt(cfg.hid)).astype(dt)
    wptr = d.put(wv)
    params = r.params(wv.astype(np.float64), wptr)
    x = rng.standard_normal((T, B, cfg.inp)).astype(dt)
    ns = cfg.layers * cfg.dirs
    hx = (rng.standard_normal((ns, B, cfg.hid)) * 0.5).astype(dt) if with_h else np.zeros((ns, B, cfg.hid), dt)
    cx = (rng.standard_normal((ns, B, cfg.hid)) * 0.5).astype(dt) if with_c else np.zeros((ns, B, cfg.hid), dt)
    xd = r.data(T, B, cfg.inp, lens, layout)
    yd = r.data(T, B, cfg.hid * cfg.dirs, lens, layout, fill)
    return r, wv, wptr, params, x, hx, cx, xd, yd


def run_forward(d, r, mode, T, lens, layout, wptr, x, hx, cx, xd, yd, with_h=True, with_c=True, rbuf=None):
    cfg = r.cfg
    B = len(lens)
    ny = to_layout(np.zeros((T, B, cfg.hid * cfg.dirs), r.dt), lens, layout).shape
    py = d.put(np.full(ny, 7.0, r.dt))
    hd = r.state(B)
    ph, pc = d.put(np.zeros(hx.shape, r.dt)), d.put(np.zeros(hx.shape, r.dt))
    ws, rs = r.sizes(xd, mode)
    pws = d.put(np.zeros(max(ws, 16), np.uint8))
    prs = rbuf if rbuf is not None else (d.put(np.zeros(max(rs, 16), np.uint8)) if rs else None)
    lc = cfg.mode == LSTM
    d.call("cudnnRNNForward", d.h, r.desc, mode, None, xd, d.put(to_layout(x, lens, layout)), yd, py, hd,
           d.put(hx) if with_h else None, ph, hd, d.put(cx) if (lc and with_c) else None, pc if lc else None,
           r.wsize, wptr, ws, pws, rs, prs)
    y = from_layout(d.get_raw(py, np.zeros(ny, r.dt)), lens, layout, T, B)
    hy = d.get_raw(ph, np.zeros(hx.shape, r.dt))
    cy = d.get_raw(pc, np.zeros(hx.shape, r.dt))
    return y, hy, cy, prs, rs, py, ny


def valid(T, lens):
    return (np.arange(T)[:, None] < np.asarray(lens)[None, :])[:, :, None]


def rel(got, want):
    den = max(np.abs(want).max(), 1e-30)
    return float(np.abs(np.asarray(got, np.float64) - want).max() / den)


FWD_CONFIGS = [
    (Cfg(RELU, 5, 6, 1, 1), SEQ, [4, 4, 4]),
    (Cfg(TANH, 5, 6, 2, 2), SEQ, [5, 2, 3, 1]),
    (Cfg(LSTM, 7, 8, 2, 2), BATCH, [5, 3, 4]),
    (Cfg(LSTM, 7, 8, 1, 1, INP_BIAS), PACKED, [5, 4, 4, 2]),
    (Cfg(LSTM, 6, 5, 1, 2, NO_BIAS, clip=(-0.4, 0.5)), SEQ, [4, 4, 2]),
    (Cfg(GRU, 6, 7, 2, 2), PACKED, [6, 5, 3]),
    (Cfg(GRU, 6, 7, 3, 1, REC_BIAS), BATCH, [4, 1, 3]),
]


@case
def forward(d):
    """inference and training forward against the reference (f32 and f64), padding filled, absent hx / cx"""
    err = 0.0
    for dt, tol in ((np.float32, 2e-5), (np.float64, 1e-12)):
        for cfg, layout, lens in FWD_CONFIGS:
            T = max(lens) + 1
            fill = -3.0 if layout != PACKED else None
            for with_h in (True, False):
                r, wv, wptr, params, x, hx, cx, xd, yd = setup(d, cfg, dt, T, lens, layout, fill, with_h, with_h)
                yr, hyr, cyr = ref_forward(cfg, params, x, lens, hx, cx)
                for mode in (INFERENCE, TRAINING):
                    y, hy, cy, *_ = run_forward(d, r, mode, T, lens, layout, wptr, x, hx, cx, xd, yd, with_h, with_h)
                    m = valid(T, lens)
                    checks = [("y", np.where(m, y, 0), yr), ("hy", hy, hyr)]
                    if cfg.mode == LSTM:
                        checks.append(("cy", cy, cyr))
                    if fill is not None:
                        checks.append(("padding", np.where(m, 0, y), np.where(m, 0, fill)))
                    for what, got, want in checks:
                        e = rel(got, want) / tol
                        if e > 1:
                            print("  %s %s %s layout %d %s%s: rel err %.3g" % (
                                np.dtype(dt).name, cfg.name(), what, layout, "train" if mode else "infer",
                                "" if with_h else " no hx", e * tol))
                        err = max(err, e)
    return err, 1.0


GRAD_CONFIGS = [
    (Cfg(RELU, 3, 4, 2, 1), SEQ, [3, 2]),
    (Cfg(TANH, 3, 4, 2, 2), BATCH, [3, 1, 2]),
    (Cfg(LSTM, 3, 3, 2, 2), SEQ, [3, 2]),
    (Cfg(LSTM, 4, 3, 1, 1, INP_BIAS), PACKED, [3, 3, 1]),
    (Cfg(GRU, 3, 4, 2, 2), PACKED, [3, 2, 2]),
    (Cfg(GRU, 3, 3, 1, 2, REC_BIAS), SEQ, [2, 3]),
    (Cfg(RELU, 3, 3, 1, 2, NO_BIAS), BATCH, [2, 2]),
]


@case
def gradients(d):
    """backward data (dx, dhx, dcx) and backward weights (set, then add) in double against central differences"""
    err = 0.0
    dt = np.float64
    for cfg, layout, lens in GRAD_CONFIGS:
        T = max(lens)
        B = len(lens)
        r, wv, wptr, params, x, hx, cx, xd, yd = setup(d, cfg, dt, T, lens, layout)
        if cfg.mode == RELU:
            x = x + 0.3  # (away from relu's kink)
        y, hy, cy, prs, rs, py, ny = run_forward(d, r, TRAINING, T, lens, layout, wptr, x, hx, cx, xd, yd)
        m = valid(T, lens)
        gy = rng.standard_normal(y.shape) * m
        ghy = rng.standard_normal(hy.shape)
        gcy = rng.standard_normal(cy.shape) if cfg.mode == LSTM else np.zeros_like(cy)

        def loss(xv, hxv, cxv, wvv):
            ps = r.params(wvv, wptr)
            yy, hh, cc = ref_forward(cfg, ps, xv, lens, hxv, cxv)
            return (yy * gy).sum() + (hh * ghy).sum() + (cc * gcy).sum()

        def numgrad(f, a):
            g = np.zeros(a.shape)
            flat = a.reshape(-1)
            gf = g.reshape(-1)
            eps = 1e-6
            for j in range(flat.size):
                v = flat[j]
                flat[j] = v + eps
                lp = f()
                flat[j] = v - eps
                lm = f()
                flat[j] = v
                gf[j] = (lp - lm) / (2 * eps)
            return g

        xw, hxw, cxw, wvw = x.astype(np.float64), hx.astype(np.float64), cx.astype(np.float64), wv.astype(np.float64)
        L = lambda: loss(xw, hxw, cxw, wvw)  # noqa: E731
        ngx = numgrad(L, xw) * m  # (padding: no gradient)
        nghx = numgrad(L, hxw)
        ngcx = numgrad(L, cxw) if cfg.mode == LSTM else None
        ngw = numgrad(L, wvw)
        hd = r.state(B)
        pdx = d.put(np.full(to_layout(x, lens, layout).shape, 5.0, dt))
        pdhx, pdcx = d.put(np.zeros(hx.shape, dt)), d.put(np.zeros(hx.shape, dt))
        lc = cfg.mode == LSTM
        ws, _ = r.sizes(xd, TRAINING)
        pws = d.put(np.zeros(max(ws, 16), np.uint8))
        d.call("cudnnRNNBackwardData_v8", d.h, r.desc, None, yd, py, d.put(to_layout(gy, lens, layout)), xd, pdx, hd,
               d.put(hx), d.put(ghy), pdhx, hd, d.put(cx) if lc else None, d.put(gcy) if lc else None,
               pdcx if lc else None, r.wsize, wptr, ws, pws, rs, prs)
        dx = from_layout(d.get_raw(pdx, np.zeros(to_layout(x, lens, layout).shape, dt)), lens, layout, T, B)
        if layout == PACKED:
            dx = dx * m
        checks = [("dx", dx, ngx), ("dhx", d.get_raw(pdhx, hx), nghx)]
        if lc:
            checks.append(("dcx", d.get_raw(pdcx, cx), ngcx))
        pdw = d.put(np.full(wv.shape, 9.0, dt))
        xin = d.put(to_layout(x, lens, layout))
        for add in (0, 1):  # SET, then ADD (doubling)
            d.call("cudnnRNNBackwardWeights_v8", d.h, r.desc, 1 - add, None, xd, xin, hd, d.put(hx), yd, py, r.wsize,
                   pdw, ws, pws, rs, prs)
            dw = d.get_raw(pdw, wv)
            checks.append(("dw" + (" add" if add else ""), dw, ngw * (2 if add else 1)))
        for what, got, want in checks:
            e = rel(got, want) / 1e-6
            if e > 1:
                print("  %s layout %d %s: rel err %.3g" % (cfg.name(), layout, what, e * 1e-6))
            err = max(err, e)
    return err, 1.0


@case
def api_queries(d):
    """descriptor round trips, weight params, sizes, refusals"""
    bad = []
    cfg = Cfg(LSTM, 5, 6, 2, 2)
    r = Rnn(d, cfg, np.float32)
    l = d.l
    vals = [c_int() for _ in range(8)] + [ctypes.c_int32() for _ in range(4)] + [c_void_p(), c_uint()]
    d.call("cudnnGetRNNDescriptor_v8", r.desc, *[ctypes.byref(v) for v in vals])
    got = [v.value for v in vals[:12]]
    if got != [0, LSTM, DOUBLE_BIAS, 1, 0, 0, 0, 0, 5, 6, 6, 2]:
        bad.append("GetRNNDescriptor_v8 %s" % got)
    # weight space: 2 layers x 2 directions, 4 gates, W, R, two biases
    want = 4 * 6 * (5 + 6 + 2) * 2 + 4 * 6 * (12 + 6 + 2) * 2
    if r.wsize != want * 4:
        bad.append("weight space %d, want %d" % (r.wsize, want * 4))
    lens = [3, 2]
    xd = r.data(3, 2, 5, lens, SEQ)
    ws, rs = r.sizes(xd, INFERENCE)
    if rs != 0:
        bad.append("inference reserve %d" % rs)
    ws, rs = r.sizes(xd, TRAINING)
    if rs <= 0:
        bad.append("training reserve %d" % rs)
    # data descriptor round trip
    dt, lay, mt, bs, vs = c_int(), c_int(), c_int(), c_int(), c_int()
    ls = (c_int * 4)()
    fill = ctypes.c_float()
    l.cudnnGetRNNDataDescriptor.argtypes = [c_void_p] + [c_void_p] * 5 + [c_int, c_void_p, c_void_p]
    d.call("cudnnGetRNNDataDescriptor", xd, ctypes.byref(dt), ctypes.byref(lay), ctypes.byref(mt), ctypes.byref(bs),
           ctypes.byref(vs), 4, ls, ctypes.byref(fill))
    if (dt.value, lay.value, mt.value, bs.value, vs.value, list(ls[:2])) != (0, SEQ, 3, 2, 5, lens):
        bad.append("GetRNNDataDescriptor")
    # out-of-range linear layer id; a projection; half data; a mismatched x
    ma, ba = c_void_p(), c_void_p()
    rr = l.cudnnGetRNNWeightParams(d.h, r.desc, 0, r.wsize, None, 8, None, ctypes.byref(ma), None, ctypes.byref(ba))
    if rr != BAD_PARAM:
        bad.append("lin layer 8 of an LSTM: %d" % rr)
    rr = l.cudnnGetRNNWeightParams(d.h, r.desc, 4, r.wsize, None, 0, None, ctypes.byref(ma), None, ctypes.byref(ba))
    if rr != BAD_PARAM:
        bad.append("pseudo-layer 4 of 4: %d" % rr)
    sz = c_size_t()
    l.cudnnSetRNNDescriptor_v8(r.desc, 0, LSTM, DOUBLE_BIAS, 0, 0, 0, 0, 0, 5, 6, 4, 1, None, 0)
    rr = l.cudnnGetRNNWeightSpaceSize(d.h, r.desc, ctypes.byref(sz))
    if rr != NOT_SUPPORTED:
        bad.append("projection: %d" % rr)
    l.cudnnSetRNNDescriptor_v8(r.desc, 0, LSTM, DOUBLE_BIAS, 0, 0, 2, 2, 0, 5, 6, 6, 1, None, 0)
    rr = l.cudnnGetRNNWeightSpaceSize(d.h, r.desc, ctypes.byref(sz))
    if rr != NOT_SUPPORTED:
        bad.append("half: %d" % rr)
    rr = l.cudnnSetRNNDescriptor_v8(r.desc, 0, 7, DOUBLE_BIAS, 0, 0, 0, 0, 0, 5, 6, 6, 1, None, 0)
    if rr != BAD_PARAM:
        bad.append("cell mode 7: %d" % rr)
    l.cudnnSetRNNDescriptor_v8(r.desc, 0, LSTM, DOUBLE_BIAS, 0, 0, 0, 0, 0, 5, 6, 6, 1, None, 0)
    # packed sequences not in decreasing order
    xd2 = r.data(3, 2, 5, [2, 3], PACKED)
    rr = l.cudnnGetRNNTempSpaceSizes(d.h, r.desc, TRAINING, xd2, ctypes.byref(c_size_t()), ctypes.byref(c_size_t()))
    if rr != BAD_PARAM:
        bad.append("unsorted packed: %d" % rr)
    for b in bad:
        print("  " + b)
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
