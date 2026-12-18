#!/usr/bin/env python3
"""cuDNN's device code (src/dnn.rs): MLIR (GPU dialect) kernels, printed as one module for dnn/build.sh.

Each kernel comes in the data types f32, f64 and f16 (suffix _f32 / _f64 / _f16); arithmetic is f32 for f32 and
f16 data, f64 for f64. Tensors are addressed through a shape table (a device buffer of i32, written by the host):
an element's linear index is split over the table's dims (outermost first) and its offset in each operand is the
sum of coordinate x stride; a broadcast operand has stride 0 in that dim.

  ew        y = act(op(al1 a, al2 b)) post + beta y  (OpTensor, AddTensor, Transform/Set/ScaleTensor, activation)
  ew2       the same for the backend API's further pointwise modes (comparisons, logic, exp, log, GELU, gradients ...)
  sel / cvt              binary select; a strided copy into another type
  act_bwd   dx = alpha f'(x, y) dy + beta dx
  reduce    out[o] = alpha post(R_j pre(a, b, mean[o])) + beta out[o], one workgroup an output (ReduceTensor,
            BackwardBias, batch normalization's sums); the index of the min / max with it
  softmax / softmax_bwd   one workgroup a row
  pool / pool_bwd         one thread an output / input element, up to 3 spatial dims
  im2col / col2im         a convolution's columns for GEMM (src/dnn.rs runs the GEMM on cuBLAS's kernels)
  bn_apply / bn_bwd / bn_fin / bn_dparam   batch normalization
  norm_apply / norm_dx    the backend API's normalizations: statistics and parameters of their own shapes
  rnn_fwd / rnn_bwd       one time step of an RNN cell (relu, tanh, LSTM, GRU), forward and backward
  dropout                 a counter-based hash of (seed, call, element) keeps or drops each element
"""
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
from mlirgen import Kernel, buf, module  # noqa: E402

TYPES = ("f32", "f64", "f16")
WG = 256


def ctype(t):
    return "f64" if t == "f64" else "f32"


def ld(k, mem, i, t):
    v = k.load(mem, i, t)
    return k.cast("extf", v, "f32") if t == "f16" else v


def st(k, v, mem, i, t):
    k.store(k.cast("truncf", v, "f16") if t == "f16" else v, mem, i)


def outer_strides(k, sh, stride_ats):
    """the operands' outermost strides, loaded once before a loop of offsets(..., outer=)"""
    return [k.load(sh, sa) for sa in stride_ats]


def offsets(k, i, nd, sh, dims_at, stride_ats, outer=None, magic_at=None):
    """the offsets of linear index i in each operand: i split over sh[dims_at ..+nd) (outermost first), the
    coordinates times sh[stride_at ..+nd); outer: outer_strides(k, sh, stride_ats); magic_at: the dims' magic
    pairs (m, l) at sh[magic_at + 2 d ..], for i < 2^31 (no division)"""
    zero = k.const(0, "i32")
    # the dims but the outermost (whose coordinate is what is left of i: no division, none for one dim)
    with k.for_(0, k.sub(nd, 1), 1, [i] + [zero] * len(stride_ats)) as (j, carried):
        rem, offs = carried[0], carried[1:]
        d = k.sub(k.sub(nd, 1), j)
        dim = k.load(sh, k.add(dims_at, d) if not (isinstance(dims_at, int) and dims_at == 0) else d)
        if magic_at is None:
            q = k.divu(rem, dim)
        else:
            ma = k.add(magic_at, k.mul(d, 2))
            q = k.shru(k.mului_ext(k.shl(rem, 1), k.load(sh, ma))[1], k.load(sh, k.add(ma, 1)))
        c = k.sub(rem, k.mul(q, dim))
        new = [k.add(o, k.mul(c, k.load(sh, k.add(sa, d)))) for o, sa in zip(offs, stride_ats)]
        k.yield_(q, *new)
    res = k._last_for.results
    outer = outer or outer_strides(k, sh, stride_ats)
    return [k.add(o, k.mul(res[0], so)) for o, so in zip(res[1:], outer)]


def switch(k, sel, cases, default, t):
    """value of the case whose code equals sel (an i32, or a Python int: the case chosen here), else default();
    each case a function emitting its value"""
    if isinstance(sel, int):
        return dict(cases).get(sel, default)()
    if not cases:
        return default()
    code, fn = cases[0]
    with k.if_(k.cmpi("eq", sel, code), [t]) as f:
        k.yield_(fn())
        f.else_()
        k.yield_(switch(k, sel, cases[1:], default, t))
    return f.results[0]


def specialize(k, sel, codes, body):
    """body(code) under the branch where sel (an i32) equals code, body(None) where it is none of codes: a
    switch hoisted out of a loop, each branch its own copy of the loop"""
    if not codes:
        body(None)
        return
    with k.if_(k.cmpi("eq", sel, codes[0])) as f:
        body(codes[0])
        f.else_()
        specialize(k, sel, codes[1:], body)


def choose(k, cases, default, types):
    """the values of the first case whose condition (an i1, made by its cond()) holds, else default(): each case
    (cond, body) with body() emitting the values"""
    if not cases:
        return default()
    cond, body = cases[0]
    with k.if_(cond(), types) as f:
        k.yield_(*body())
        f.else_()
        k.yield_(*choose(k, cases[1:], default, types))
    return f.results


def sigmoid(k, x):
    one = k.const(1.0, k.ty(x))
    return k.divf(one, k.add(one, k.math("exp", k.neg(x))))


def activation(k, x, act, coef, coef2):
    """cudnnActivationMode_t act (-1: none) of x; coef: the clipped ReLU's ceiling, ELU's alpha; coef2: swish's
    beta"""
    t = k.ty(x)
    zero = k.const(0.0, t)
    one = k.const(1.0, t)
    return switch(k, act, [
        (0, lambda: sigmoid(k, x)),
        (1, lambda: k.select(k.cmpf("ogt", x, zero), x, zero)),
        (2, lambda: k.math("tanh", x)),
        (3, lambda: k.select(k.cmpf("ogt", x, coef), coef, k.select(k.cmpf("ogt", x, zero), x, zero))),
        (4, lambda: k.select(k.cmpf("ogt", x, zero), x, k.mul(coef, k.sub(k.math("exp", x), one)))),
        (6, lambda: k.mul(x, sigmoid(k, k.mul(coef2, x)))),
    ], lambda: x, t)


def blend(k, r, beta, bnz, mem, off, t):
    """r + beta mem[off] (mem not read when bnz is 0: beta 0 ignores NaN there)"""
    with k.if_(k.cmpi("ne", bnz, 0), [k.ty(r)]) as f:
        k.yield_(k.fma(beta, ld(k, mem, off, t), r))
        f.else_()
        k.yield_(r)
    return f.results[0]


def ew(t, more=False):
    """more: ew2, the same for EW_MORE's ops (a kernel of its own keeps ew's code small)"""
    ct = ctype(t)
    k = Kernel(("ew2_" if more else "ew_") + t, [("n", "i32"), ("nd", "i32"), ("sh", buf("i32")), ("op", "i32"), ("act", "i32"),
                           ("coef", ct), ("coef2", ct), ("a", buf(t)), ("b", buf(t)), ("y", buf(t)), ("al1", ct),
                           ("al2", ct), ("post", ct), ("beta", ct), ("bnz", "i32")])
    nd = "nd"
    # op and act chosen outside the element loop (one loop each, no branches in it); act -1 (none) is the default
    k.ids()  # (cached) at the top, outside the branches
    # (the host pairs activations only with add (bias + activation) and copy (activation forward): the other ops
    # keep the activation's switch in their loop)
    def per_op(op):
        if op is None:
            return  # (an op the host never passes)
        if op in (0, 6):
            specialize(k, "act", [0, 1, 2, 3, 4, 6], lambda act: ew_loop(k, t, ct, nd, op, -1 if act is None else act))
        elif op in EW_MORE:
            ew_loop(k, t, ct, nd, op, -1)  # (never with an activation)
        else:
            ew_loop(k, t, ct, nd, op, "act")
    # copy (activation forward, transforms) and add first: the most used, the fewest compares before their loop
    specialize(k, "op", EW_MORE if more else [6, 0, 1, 2, 3, 4, 5, 8], per_op)
    return k.text()


# ew's further ops (the backend API's pointwise modes): unary on al1 a, binary on (al1 a, al2 b); the gradients
# (40 ..) take a = x (the forward input, al1 applied) and b = dy (al2 not applied)
EW_MORE = list(range(9, 38)) + list(range(40, 48))
CMP = {28: "oeq", 29: "une", 30: "ogt", 31: "oge", 32: "olt", 33: "ole"}
SQRT1_2 = 0.7071067811865476
GELU_C = 0.7978845608028654  # sqrt(2 / pi)


def erf(k, x):
    """erf(x) by Abramowitz and Stegun 7.1.26 (absolute error under 1.5e-7)"""
    t = k.ty(x)
    one = k.const(1.0, t)
    ax = k.math("absf", x)
    u = k.divf(one, k.fma(k.const(0.3275911, t), ax, one))
    p = k.const(1.061405429, t)
    for c in (-1.453152027, 1.421413741, -0.284496736, 0.254829592):
        p = k.fma(p, u, k.const(c, t))
    r = k.sub(one, k.mul(k.mul(p, u), k.math("exp", k.neg(k.mul(x, x)))))
    return k.select(k.cmpf("olt", x, k.const(0.0, t)), k.neg(r), r)


def gelu_cdf(k, x):
    """Phi(x) = (1 + erf(x / sqrt 2)) / 2"""
    t = k.ty(x)
    half = k.const(0.5, t)
    return k.mul(half, k.add(k.const(1.0, t), erf(k, k.mul(x, k.const(SQRT1_2, t)))))


def gelu_tanh_inner(k, x):
    t = k.ty(x)
    return k.mul(k.const(GELU_C, t), k.fma(k.mul(k.const(0.044715, t), k.mul(x, x)), x, x))


def softplus(k, x, beta):
    """log(1 + exp(beta x)) / beta, without overflow"""
    t = k.ty(x)
    bx = k.mul(beta, x)
    zero = k.const(0.0, t)
    m = k.select(k.cmpf("ogt", bx, zero), bx, zero)
    l1p = k.math("log", k.add(k.const(1.0, t), k.math("exp", k.neg(k.math("absf", bx)))))
    return k.divf(k.add(m, l1p), beta)


def ew_more(k, op, x1, two, b, ct):
    """the value of EW_MORE's op"""
    one, zero, half = k.const(1.0, ct), k.const(0.0, ct), k.const(0.5, ct)
    if op == 9:
        y2 = two()
        return k.fma(y2, y2, x1)
    if op == 10:
        return k.divf(x1, two())
    unary = {11: lambda: k.math("exp", x1), 12: lambda: k.math("log", x1), 13: lambda: k.math("absf", x1),
             14: lambda: k.neg(x1), 15: lambda: k.divf(one, x1), 16: lambda: k.math("rsqrt", x1),
             17: lambda: k.mul(x1, gelu_cdf(k, x1)),
             18: lambda: k.mul(k.mul(half, x1), k.add(one, k.math("tanh", gelu_tanh_inner(k, x1)))),
             19: lambda: softplus(k, x1, "coef2"), 20: lambda: k.math("sin", x1), 21: lambda: k.math("cos", x1),
             22: lambda: k.divf(k.math("sin", x1), k.math("cos", x1)),
             23: lambda: k.math("exp", k.mul(two(), k.math("log", x1))), 24: lambda: erf(k, x1),
             25: lambda: k.math("floor", x1), 26: lambda: k.neg(k.math("floor", k.neg(x1))),
             37: lambda: k.math("rsqrt", k.add(x1, "coef"))}
    if op in unary:
        return unary[op]()
    if op == 27:
        # ReLU with clips: x above the lower clip (coef) as it is, below it the lower clip slope (al2) times its
        # distance; then at most the upper clip (coef2)
        lo = "coef"
        r = k.select(k.cmpf("ogt", x1, lo), x1, k.fma("al2", k.sub(x1, lo), lo))
        return k.select(k.cmpf("olt", r, "coef2"), r, "coef2")
    if op in CMP:
        return k.select(k.cmpf(CMP[op], x1, two()), one, zero)
    if op in (34, 35):
        # logical and / or of nonzero
        nz1, nz2 = k.cmpf("une", x1, zero), k.cmpf("une", two(), zero)
        return k.select((k.band if op == 34 else k.bor)(nz1, nz2, "i1"), one, zero)
    if op == 36:
        return k.select(k.cmpf("oeq", x1, zero), one, zero)
    g = b()
    if op == 40:
        lo = "coef"
        inside = k.band(k.cmpf("ogt", x1, lo), k.cmpf("olt", x1, "coef2"), "i1")
        below = k.cmpf("ole", x1, lo)
        return k.select(inside, g, k.select(below, k.mul("al2", g), zero))
    if op == 41:
        th = k.math("tanh", x1)
        return k.mul(g, k.sub(one, k.mul(th, th)))
    if op == 42:
        s = sigmoid(k, x1)
        return k.mul(g, k.mul(s, k.sub(one, s)))
    if op == 43:
        return k.select(k.cmpf("ogt", x1, zero), g, k.mul(g, k.mul("coef", k.math("exp", x1))))
    if op == 44:
        pdf = k.mul(k.const(0.3989422804014327, ct), k.math("exp", k.mul(k.mul(x1, x1), k.const(-0.5, ct))))
        return k.mul(g, k.fma(x1, pdf, gelu_cdf(k, x1)))
    if op == 45:
        return k.mul(g, sigmoid(k, k.mul("coef2", x1)))
    if op == 46:
        bx = k.mul("coef2", x1)
        s = sigmoid(k, bx)
        return k.mul(g, k.add(s, k.mul(bx, k.mul(s, k.sub(one, s)))))
    if op == 47:
        th = k.math("tanh", gelu_tanh_inner(k, x1))
        du = k.mul(k.const(GELU_C, ct), k.fma(k.const(3 * 0.044715, ct), k.mul(x1, x1), one))
        d = k.fma(k.mul(k.mul(half, x1), k.sub(one, k.mul(th, th))), du, k.mul(half, k.add(one, th)))
        return k.mul(g, d)
    raise ValueError(op)


def ew_loop(k, t, ct, nd, op, act):
    sas = [nd, k.mul(nd, 2), k.mul(nd, 3)]
    outer = outer_strides(k, "sh", sas)
    with k.grid_loop("n") as i:
        oa, ob, oy = offsets(k, i, nd, "sh", 0, sas, outer, k.mul(nd, len(sas) + 1))
        x1 = k.mul("al1", ld(k, "a", oa, t)) if op != 8 else None
        one = k.const(1.0, ct)

        def two():
            return k.mul("al2", ld(k, "b", ob, t))
        r = switch(k, op, [
            (0, lambda: k.add(x1, two())),
            (1, lambda: k.mul(x1, two())),
            (2, lambda: (lambda y2: k.select(k.cmpf("olt", y2, x1), y2, x1))(two())),
            (3, lambda: (lambda y2: k.select(k.cmpf("ogt", y2, x1), y2, x1))(two())),
            (4, lambda: k.math("sqrt", x1)),
            (5, lambda: k.sub(one, x1)),
            (8, lambda: k.add("al1", k.const(0.0, ct), ct)),
        ] + [(m, (lambda m: lambda: ew_more(k, m, x1, two, lambda: ld(k, "b", ob, t), ct))(m)) for m in EW_MORE],
            lambda: x1, ct)
        r = activation(k, r, act, "coef", "coef2")
        r = k.mul(r, "post")
        r = blend(k, r, "beta", "bnz", "y", oy, t)
        st(k, r, "y", oy, t)


def sel(t):
    """y = c != 0 ? x : b (the backend API's binary select). Table: dims, x, b, c and y strides, magic pairs"""
    k = Kernel("sel_" + t, [("n", "i32"), ("nd", "i32"), ("sh", buf("i32")), ("x", buf(t)), ("b", buf(t)),
                            ("c", buf(t)), ("y", buf(t))])
    nd = "nd"
    sas = [nd, k.mul(nd, 2), k.mul(nd, 3), k.mul(nd, 4)]
    outer = outer_strides(k, "sh", sas)
    with k.grid_loop("n") as i:
        ox, ob, oc, oy = offsets(k, i, nd, "sh", 0, sas, outer, k.mul(nd, len(sas) + 1))
        c = ld(k, "c", oc, t)
        r = k.select(k.cmpf("une", c, k.const(0.0, ctype(t))), k.load("x", ox), k.load("b", ob))
        k.store(r, "y", oy)
    return k.text()


def cvt(s, d):
    """y (type d) = a (type s), any strides. Table: dims, a and y strides, magic pairs"""
    k = Kernel("cvt_%s_%s" % (s, d), [("n", "i32"), ("nd", "i32"), ("sh", buf("i32")), ("a", buf(s)), ("y", buf(d))])
    nd = "nd"
    sas = [nd, k.mul(nd, 2)]
    outer = outer_strides(k, "sh", sas)
    with k.grid_loop("n") as i:
        oa, oy = offsets(k, i, nd, "sh", 0, sas, outer, k.mul(nd, len(sas) + 1))
        v = k.load("a", oa)
        bits = {"f16": 16, "f32": 32, "f64": 64}
        k.store(k.cast("extf" if bits[d] > bits[s] else "truncf", v, d), "y", oy)
    return k.text()


def act_bwd(t):
    ct = ctype(t)
    k = Kernel("act_bwd_" + t, [("n", "i32"), ("nd", "i32"), ("sh", buf("i32")), ("act", "i32"), ("coef", ct),
                                ("coef2", ct), ("y", buf(t)), ("dy", buf(t)), ("x", buf(t)), ("dx", buf(t)),
                                ("alpha", ct), ("beta", ct), ("bnz", "i32")])
    nd = "nd"
    k.ids()
    specialize(k, "act", [0, 1, 2, 3, 4, 6], lambda act: act_bwd_loop(k, t, ct, nd, -1 if act is None else act))
    return k.text()


def act_bwd_loop(k, t, ct, nd, act):
    sas = [nd, k.mul(nd, 2), k.mul(nd, 3), k.mul(nd, 4)]
    outer = outer_strides(k, "sh", sas)
    with k.grid_loop("n") as i:
        oy, ody, ox, odx = offsets(k, i, nd, "sh", 0, sas, outer, k.mul(nd, len(sas) + 1))
        g = ld(k, "dy", ody, t)
        zero, one = k.const(0.0, ct), k.const(1.0, ct)

        def yv():
            return ld(k, "y", oy, t)

        def xv():
            return ld(k, "x", ox, t)

        def sig():
            y = yv()
            return k.mul(g, k.mul(y, k.sub(one, y)))

        def tanh_():
            y = yv()
            return k.mul(g, k.sub(one, k.mul(y, y)))

        def relu():
            return k.select(k.cmpf("ogt", xv(), zero), g, zero)

        def clipped():
            x = xv()
            return k.select(k.band(k.cmpf("ogt", x, zero), k.cmpf("olt", x, "coef"), "i1"), g, zero)

        def elu():
            x = xv()
            return k.select(k.cmpf("ogt", x, zero), g, k.mul(g, k.add(yv(), "coef")))

        def swish():
            x = xv()
            s = sigmoid(k, k.mul("coef2", x))
            return k.mul(g, k.add(s, k.mul(k.mul("coef2", x), k.mul(s, k.sub(one, s)))))
        r = switch(k, act, [(0, sig), (1, relu), (2, tanh_), (3, clipped), (4, elu), (6, swish)], lambda: g, ct)
        r = k.mul(r, "alpha")
        r = blend(k, r, "beta", "bnz", "dx", odx, t)
        st(k, r, "dx", odx, t)


# ------------------------------------------------------------------------------------- workgroup reductions

def red_table(k):
    """the positions in a reduction's shape table: kept dims, 3 stride arrays over them, reduced dims, 3 stride
    arrays over those, the reduced dims' magic pairs (src/dnn.rs red_table)"""
    nk, nr = "nk", "nr"
    k4 = k.mul(nk, 4)
    return {"dk": 0, "k0": nk, "k1": k.mul(nk, 2), "k2": k.mul(nk, 3), "dr": k4, "r0": k.add(k4, nr),
            "r1": k.add(k4, k.mul(nr, 2)), "r2": k.add(k4, k.mul(nr, 3)), "mr": k.add(k4, k.mul(nr, 4))}


def combine(k, rop, a, b, ia=None, ib=None):
    """a (op) b for rop 0 sum, 1 product, 2 min, 3 max, 4 product skipping zeros (b: a new value); with indices
    (min / max) the index of the kept one (ties: the smaller index)"""
    t = k.ty(a)
    zero, one = k.const(0.0, t), k.const(1.0, t)

    def keep_b(cmp):
        better = k.cmpf(cmp, b, a)
        if ia is not None:
            tie = k.band(k.cmpf("oeq", b, a), k.cmpi("slt", ib, ia), "i1")
            better = k.bor(better, tie, "i1")
        return better
    if ia is None:
        return switch(k, rop, [
            (0, lambda: k.add(a, b)),
            (1, lambda: k.mul(a, b)),
            (2, lambda: k.select(keep_b("olt"), b, a)),
            (3, lambda: k.select(keep_b("ogt"), b, a)),
            (4, lambda: k.mul(a, k.select(k.cmpf("oeq", b, zero), one, b))),
        ], lambda: k.add(a, b), t)
    if isinstance(rop, int):
        take = keep_b("olt") if rop == 2 else keep_b("ogt") if rop == 3 else k.const(0, "i1")
        return combine(k, rop, a, b), k.select(take, ib, ia)
    with k.if_(k.cmpi("eq", rop, 2), ["i1"]) as f:
        k.yield_(keep_b("olt"))
        f.else_()
        with k.if_(k.cmpi("eq", rop, 3), ["i1"]) as g:
            k.yield_(keep_b("ogt"))
            g.else_()
            k.yield_(k.const(0, "i1"))
        k.yield_(g.results[0])
    take = f.results[0]
    v = combine(k, rop, a, b)
    return v, k.select(take, ib, ia)


def identity(k, rop, t):
    inf = float("inf")
    return switch(k, rop, [(1, lambda: k.const(1.0, t)), (4, lambda: k.const(1.0, t)),
                           (2, lambda: k.const(inf, t)), (3, lambda: k.const(-inf, t))],
                  lambda: k.const(0.0, t), t)


def shfl_down(k, v, off):
    """v of lane + off of this SIMD group (32 lanes; undefined past the last lane)"""
    t = k.ty(v)
    r = k.fresh("sh")
    k.emit("%%%s, %%%s_ok = gpu.shuffle down %%%s, %%%s, %%%s : %s" % (
        r, r, v, k.val(k.const(off, "i32"), "i32"), k.val(k.const(32, "i32"), "i32"), t))
    k.types[r] = t
    return r


def simd_reduce(k, v, rop, iv=None):
    """v combined over this SIMD group, in its lane 0"""
    for off in (16, 8, 4, 2, 1):
        b = shfl_down(k, v, off)
        if iv is not None:
            ib = shfl_down(k, iv, off)
            v, iv = combine(k, rop, v, b, iv, ib)
        else:
            v = combine(k, rop, v, b)
    return v, iv


def wg_reduce(k, v, rop, sv, si=None, iv=None):
    """the reduction of v over the workgroup (block size a power of 2 from 32 up to WG), in every thread: within
    each SIMD group by shuffles, then over the groups' results by the first group"""
    tid = k.from_index(k.tid)
    bd = k.from_index(k.bdim)
    t = k.ty(v)
    lane = k.band(tid, 31)
    sg = k.shru(tid, 5)
    v, iv = simd_reduce(k, v, rop, iv if si else None)
    with k.if_(k.cmpi("eq", lane, 0)):
        k.store(v, sv, sg)
        if si:
            k.store(iv, si, sg)
        k.yield_()
    k.barrier()
    with k.if_(k.cmpi("ult", tid, 32)):
        ok = k.cmpi("ult", tid, k.shru(bd, 5))
        w = k.select(ok, k.load(sv, k.minu(tid, WG // 32 - 1)), identity(k, rop, t))
        wi = k.select(ok, k.load(si, k.minu(tid, WG // 32 - 1)), k.const(0x7FFFFFFF, "i32")) if si else None
        w, wi = simd_reduce(k, w, rop, wi)
        with k.if_(k.cmpi("eq", tid, 0)):
            k.store(w, sv, k.const(WG // 32, "i32"))
            if si:
                k.store(wi, si, k.const(WG // 32, "i32"))
            k.yield_()
        k.yield_()
    k.barrier()
    out = k.load(sv, k.const(WG // 32, "i32"))
    oi = k.load(si, k.const(WG // 32, "i32")) if si else None
    k.barrier()
    return out, oi


def reduce_k(t, o):
    ct = ctype(t)
    k = Kernel("reduce_%s_%s" % (t, o), [
        ("m", "i32"), ("nk", "i32"), ("nr", "i32"), ("L", "i32"), ("sh", buf("i32")), ("pre", "i32"), ("rop", "i32"),
        ("post", "i32"), ("a", buf(t)), ("b", buf(t)), ("mean", buf(ct)), ("out", buf(o)), ("idx", buf("i32")),
        ("want_idx", "i32"), ("alpha", ct), ("beta", ct), ("bnz", "i32")],
        workgroup=[("sv", "memref<%dx%s, 3>" % (WG, ct)), ("si", "memref<%dxi32, 3>" % WG)])
    k.ids()
    tb = red_table(k)
    ro = outer_strides(k, "sh", [tb["r0"], tb["r1"], tb["r2"]])
    tid = k.from_index(k.tid)
    bd = k.from_index(k.bdim)
    bid = k.from_index(k.bid)
    gd = k.from_index(k.gdim)
    with k.for_(bid, "m", gd) as ob:
        oa, obb, oo = offsets(k, ob, "nk", "sh", tb["dk"], [tb["k0"], tb["k1"], tb["k2"]])
        mu = k.load("mean", ob)

        def elements(pre, rop):
            """this thread's share of the reduction: (value, index)"""
            init = identity(k, rop, ct)
            with k.for_(tid, "L", bd, [init, k.const(0x7FFFFFFF, "i32")]) as (j, (acc, ai)):
                ra, rb = offsets(k, j, "nr", "sh", tb["dr"], [tb["r0"], tb["r1"]], ro[:2], tb["mr"])
                av = ld(k, "a", k.add(oa, ra), t)

                def bv():
                    return ld(k, "b", k.add(obb, rb), t)
                g = switch(k, pre, [
                    (1, lambda: (lambda d: k.mul(d, d))(k.sub(av, mu))),
                    (2, lambda: k.mul(av, k.sub(bv(), mu))),
                    (3, lambda: k.math("absf", av)),
                    (4, lambda: k.mul(av, av)),
                ], lambda: av, ct)
                if isinstance(rop, int) and rop not in (2, 3):
                    r, ri = combine(k, rop, acc, g), ai
                else:
                    r, ri = combine(k, rop, acc, g, ai, j)
                k.yield_(r, ri)
            acc, ai = k._last_for.results
            # the tree over the workgroup in the same branch (its code only executed for this pair)
            if isinstance(rop, int) and rop not in (2, 3):
                tot, _ = wg_reduce(k, acc, rop, "sv")
                return tot, ai
            return wg_reduce(k, acc, rop, "sv", "si", ai)
        # the (pre, rop) pairs the host uses get loops without branches; others the generic loop
        pairs = [(0, 0), (0, 1), (0, 2), (0, 3), (0, 4), (1, 0), (2, 0), (3, 0), (3, 3), (4, 0)]
        tot, ti = choose(k, [((lambda p, r: lambda: k.band(k.cmpi("eq", "pre", p), k.cmpi("eq", "rop", r), "i1"))(p, r),
                              (lambda p, r: lambda: elements(p, r))(p, r)) for p, r in pairs],
                         lambda: elements("pre", "rop"), [ct, "i32"])
        with k.if_(k.cmpi("eq", tid, 0)):
            lf = k.cast("uitofp", "L", ct)
            # post 3: an inverse deviation, 1 / sqrt(mean + alpha) (alpha the epsilon, not a factor)
            v = switch(k, "post", [(1, lambda: k.divf(tot, lf)), (2, lambda: k.math("sqrt", tot)),
                                   (3, lambda: k.math("rsqrt", k.add(k.divf(tot, lf), "alpha")))], lambda: tot, ct)
            v = k.select(k.cmpi("eq", "post", 3), v, k.mul(v, "alpha"))
            v = blend(k, v, "beta", "bnz", "out", oo, o)
            st(k, v, "out", oo, o)
            with k.if_(k.cmpi("ne", "want_idx", 0)):
                k.store(ti, "idx", ob)
                k.yield_()
            k.yield_()
        k.barrier()
    return k.text()


def softmax(t):
    """algo 0 fast (no max), 1 accurate, 2 log: y = alpha softmax(x) + beta y over the reduced dims of each row"""
    ct = ctype(t)
    k = Kernel("softmax_" + t, [("m", "i32"), ("nk", "i32"), ("nr", "i32"), ("L", "i32"), ("sh", buf("i32")),
                                ("algo", "i32"), ("x", buf(t)), ("y", buf(t)), ("alpha", ct), ("beta", ct),
                                ("bnz", "i32")],
               workgroup=[("sv", "memref<%dx%s, 3>" % (WG, ct))])
    k.ids()
    tb = red_table(k)
    ro = outer_strides(k, "sh", [tb["r0"], tb["r1"], tb["r2"]])
    tid = k.from_index(k.tid)
    bd = k.from_index(k.bdim)
    bid = k.from_index(k.bid)
    gd = k.from_index(k.gdim)
    sum_, max_ = 0, 3
    with k.for_(bid, "m", gd) as ob:
        ox, oy = offsets(k, ob, "nk", "sh", tb["dk"], [tb["k0"], tb["k1"]])
        ninf = k.const(float("-inf"), ct)
        with k.for_(tid, "L", bd, [ninf]) as (j, (acc,)):
            rx, = offsets(k, j, "nr", "sh", tb["dr"], [tb["r0"]], ro[:1], tb["mr"])
            v = ld(k, "x", k.add(ox, rx), t)
            k.yield_(k.select(k.cmpf("ogt", v, acc), v, acc))
        mx, _ = wg_reduce(k, k._last_for.results[0], max_, "sv")
        mx = k.select(k.cmpi("eq", "algo", 0), k.const(0.0, ct), mx)
        with k.for_(tid, "L", bd, [k.const(0.0, ct)]) as (j, (acc,)):
            rx, = offsets(k, j, "nr", "sh", tb["dr"], [tb["r0"]], ro[:1], tb["mr"])
            v = ld(k, "x", k.add(ox, rx), t)
            k.yield_(k.add(acc, k.math("exp", k.sub(v, mx))))
        s, _ = wg_reduce(k, k._last_for.results[0], sum_, "sv")
        ls = k.math("log", s)
        with k.for_(tid, "L", bd) as j:
            rx, ry = offsets(k, j, "nr", "sh", tb["dr"], [tb["r0"], tb["r1"]], ro[:2], tb["mr"])
            v = k.sub(ld(k, "x", k.add(ox, rx), t), mx)
            r = k.select(k.cmpi("eq", "algo", 2), k.sub(v, ls), k.divf(k.math("exp", v), s))
            r = k.mul(r, "alpha")
            yo = k.add(oy, ry)
            r = blend(k, r, "beta", "bnz", "y", yo, t)
            st(k, r, "y", yo, t)
    return k.text()


def softmax_bwd(t):
    """dx = alpha (y (dy - sum dy y)) + beta dx; log: alpha (dy - exp(y) sum dy) + beta dx"""
    ct = ctype(t)
    k = Kernel("softmax_bwd_" + t, [("m", "i32"), ("nk", "i32"), ("nr", "i32"), ("L", "i32"), ("sh", buf("i32")),
                                    ("algo", "i32"), ("y", buf(t)), ("dy", buf(t)), ("dx", buf(t)), ("alpha", ct),
                                    ("beta", ct), ("bnz", "i32")],
               workgroup=[("sv", "memref<%dx%s, 3>" % (WG, ct))])
    k.ids()
    tb = red_table(k)
    ro = outer_strides(k, "sh", [tb["r0"], tb["r1"], tb["r2"]])
    tid = k.from_index(k.tid)
    bd = k.from_index(k.bdim)
    bid = k.from_index(k.bid)
    gd = k.from_index(k.gdim)
    islog = k.cmpi("eq", "algo", 2)
    with k.for_(bid, "m", gd) as ob:
        oy, ody, odx = offsets(k, ob, "nk", "sh", tb["dk"], [tb["k0"], tb["k1"], tb["k2"]])
        with k.for_(tid, "L", bd, [k.const(0.0, ct)]) as (j, (acc,)):
            ry, rdy = offsets(k, j, "nr", "sh", tb["dr"], [tb["r0"], tb["r1"]], ro[:2], tb["mr"])
            g = ld(k, "dy", k.add(ody, rdy), t)
            yv = ld(k, "y", k.add(oy, ry), t)
            k.yield_(k.add(acc, k.select(islog, g, k.mul(g, yv))))
        s, _ = wg_reduce(k, k._last_for.results[0], 0, "sv")
        with k.for_(tid, "L", bd) as j:
            ry, rdy, rdx = offsets(k, j, "nr", "sh", tb["dr"], [tb["r0"], tb["r1"], tb["r2"]], ro, tb["mr"])
            g = ld(k, "dy", k.add(ody, rdy), t)
            yv = ld(k, "y", k.add(oy, ry), t)
            r = k.select(islog, k.sub(g, k.mul(k.math("exp", yv), s)), k.mul(yv, k.sub(g, s)))
            r = k.mul(r, "alpha")
            xo = k.add(odx, rdx)
            r = blend(k, r, "beta", "bnz", "dx", xo, t)
            st(k, r, "dx", xo, t)
    return k.text()


# ------------------------------------------------------------------------------------------------- pooling

def pool_params(k):
    """the pooling table: N C D H W, oD oH oW, x strides (n c d h w), y strides, window (3), padding (3), strides
    (3), [dy strides, dx strides]"""
    names = ["N", "C", "D", "H", "W", "oD", "oH", "oW"] + ["xs%d" % i for i in range(5)] + \
        ["ys%d" % i for i in range(5)] + ["wd", "wh", "ww", "pd", "ph", "pw", "sd", "shh", "sw"] + \
        ["dys%d" % i for i in range(5)] + ["dxs%d" % i for i in range(5)]
    for d in POOL_DIVS:
        names += ["m_" + d, "l_" + d]
    return {nm: k.load("sh", k.const(j, "i32")) for j, nm in enumerate(names)}


# the pooling table's divisors with magic pairs (src/dnn.rs pool_table)
POOL_DIVS = ["C", "D", "H", "W", "oD", "oH", "oW", "sd", "shh", "sw"]


def dot5(k, cs, ss):
    o = k.mul(cs[0], ss[0])
    for c, s in zip(cs[1:], ss[1:]):
        o = k.add(o, k.mul(c, s))
    return o


def window_max(k, p, n, c, od, oh, ow, t, ct):
    """(max, index within the window (first max)) of x over the window of output (od, oh, ow), padding left out;
    -inf and -1 when the window holds no element"""
    xs = [p["xs%d" % i] for i in range(5)]
    d0 = k.sub(k.mul(od, p["sd"]), p["pd"])
    h0 = k.sub(k.mul(oh, p["shh"]), p["ph"])
    w0 = k.sub(k.mul(ow, p["sw"]), p["pw"])
    base = k.add(k.mul(n, xs[0]), k.mul(c, xs[1]))
    ninf = k.const(float("-inf"), ct)
    m1 = k.const(-1, "i32")
    with k.for_(0, p["wd"], 1, [ninf, m1]) as (a, (mx, mi)):
        d, okd, od_ = window_coord(k, d0, a, p["D"], xs[2], base)
        with k.for_(0, p["wh"], 1, [mx, mi]) as (b, (mx2, mi2)):
            h, okh, oh_ = window_coord(k, h0, b, p["H"], xs[3], od_)
            okh = k.band(okd, okh, "i1")
            pab = k.mul(k.add(k.mul(a, p["wh"]), b), p["ww"])
            with k.for_(0, p["ww"], 1, [mx2, mi2]) as (cc, (mx3, mi3)):
                # branch-free: the clamped element loaded, kept only inside the input
                w, okw, off = window_coord(k, w0, cc, p["W"], xs[4], oh_)
                ok = k.band(okh, okw, "i1")
                v = ld(k, "x", off, t)
                better = k.band(ok, k.bor(k.cmpf("ogt", v, mx3), k.cmpi("slt", mi3, 0), "i1"), "i1")
                k.yield_(k.select(better, v, mx3), k.select(better, k.add(pab, cc), mi3))
            k.yield_(*k._last_for.results)
        k.yield_(*k._last_for.results)
    return k._last_for.results


def window_coord(k, c0, j, dim, stride, off):
    """(c0 + j, whether it is inside [0, dim), off + (c0 + j clamped into the dim) stride)"""
    c = k.add(c0, j)
    ok = k.band(k.cmpi("sge", c, 0), k.cmpi("slt", c, dim), "i1")
    cc = k.mins(k.maxs(c, 0), k.sub(dim, 1))
    return c, ok, k.add(off, k.mul(cc, stride))


def pool(t):
    """mode 0 / 3 max, 1 average counting the padding, 2 average over the elements in the input"""
    ct = ctype(t)
    k = Kernel("pool_" + t, [("n", "i32"), ("sh", buf("i32")), ("mode", "i32"), ("x", buf(t)), ("y", buf(t)),
                             ("alpha", ct), ("beta", ct), ("bnz", "i32")])
    p = pool_params(k)
    with k.grid_loop("n") as i:
        n, c, od, oh, ow = split_magic(k, p, i, ["C", "oD", "oH", "oW"])
        ismax = k.bor(k.cmpi("eq", "mode", 0), k.cmpi("eq", "mode", 3), "i1")
        with k.if_(ismax, [ct]) as f:
            mx, _ = window_max(k, p, n, c, od, oh, ow, t, ct)
            k.yield_(mx)
            f.else_()
            xs = [p["xs%d" % j] for j in range(5)]
            d0 = k.sub(k.mul(od, p["sd"]), p["pd"])
            h0 = k.sub(k.mul(oh, p["shh"]), p["ph"])
            w0 = k.sub(k.mul(ow, p["sw"]), p["pw"])
            base = k.add(k.mul(n, xs[0]), k.mul(c, xs[1]))
            zero = k.const(0.0, ct)
            with k.for_(0, p["wd"], 1, [zero, k.const(0, "i32")]) as (a, (s1, c1)):
                d, okd, od_ = window_coord(k, d0, a, p["D"], xs[2], base)
                with k.for_(0, p["wh"], 1, [s1, c1]) as (b, (s2, c2)):
                    h, okh, oh_ = window_coord(k, h0, b, p["H"], xs[3], od_)
                    okh = k.band(okd, okh, "i1")
                    with k.for_(0, p["ww"], 1, [s2, c2]) as (cc, (s3, c3)):
                        w, okw, off = window_coord(k, w0, cc, p["W"], xs[4], oh_)
                        ok = k.band(okh, okw, "i1")
                        v = ld(k, "x", off, t)
                        k.yield_(k.add(s3, k.select(ok, v, zero)), k.add(c3, k.select(ok, k.const(1, "i32"),
                                                                                       k.const(0, "i32"))))
                    k.yield_(*k._last_for.results)
                k.yield_(*k._last_for.results)
            s, cnt = k._last_for.results
            full = k.mul(k.mul(p["wd"], p["wh"]), p["ww"])
            div = k.select(k.cmpi("eq", "mode", 1), full, k.maxs(cnt, 1))
            k.yield_(k.divf(s, k.cast("sitofp", div, ct)))
        r = k.mul(f.results[0], "alpha")
        yo = dot5(k, [n, c, od, oh, ow], [p["ys%d" % j] for j in range(5)])
        r = blend(k, r, "beta", "bnz", "y", yo, t)
        st(k, r, "y", yo, t)
    return k.text()


def pool_bwd(t):
    """dx = alpha (sum over the windows holding the element of dy: max (to its first maximum), or dy / count) +
    beta dx"""
    ct = ctype(t)
    k = Kernel("pool_bwd_" + t, [("n", "i32"), ("sh", buf("i32")), ("mode", "i32"), ("x", buf(t)), ("dy", buf(t)),
                                 ("dx", buf(t)), ("alpha", ct), ("beta", ct), ("bnz", "i32")])
    p = pool_params(k)
    ismax = k.bor(k.cmpi("eq", "mode", 0), k.cmpi("eq", "mode", 3), "i1")
    full = k.mul(k.mul(p["wd"], p["wh"]), p["ww"])

    def orange(x, pad, win, s, on):
        # outputs o with o s - pad <= x <= o s - pad + win - 1: o in [ceil((x + pad - win + 1) / s), (x + pad) / s]
        num = k.add(k.sub(k.add(x, pad), win), 1)
        lo = k.select(k.cmpi("sle", num, 0), k.const(0, "i32"), udiv(k, p, k.add(k.maxs(num, 0), k.sub(p[s], 1)), s))
        hi = k.add(udiv(k, p, k.add(x, pad), s), 1)
        return lo, k.mins(hi, on)
    with k.grid_loop("n") as i:
        n, c, d, h, w = split_magic(k, p, i, ["C", "D", "H", "W"])
        dlo, dhi = orange(d, p["pd"], p["wd"], "sd", p["oD"])
        hlo, hhi = orange(h, p["ph"], p["wh"], "shh", p["oH"])
        wlo, whi = orange(w, p["pw"], p["ww"], "sw", p["oW"])
        zero = k.const(0.0, ct)
        dys = [p["dys%d" % j] for j in range(5)]
        with k.for_(dlo, dhi, 1, [zero]) as (od, (s1,)):
            with k.for_(hlo, hhi, 1, [s1]) as (oh, (s2,)):
                with k.for_(wlo, whi, 1, [s2]) as (ow, (s3,)):
                    g = ld(k, "dy", dot5(k, [n, c, od, oh, ow], dys), t)
                    with k.if_(ismax, [ct]) as f:
                        _, mi = window_max(k, p, n, c, od, oh, ow, t, ct)
                        a = k.sub(d, k.sub(k.mul(od, p["sd"]), p["pd"]))
                        b = k.sub(h, k.sub(k.mul(oh, p["shh"]), p["ph"]))
                        cc = k.sub(w, k.sub(k.mul(ow, p["sw"]), p["pw"]))
                        pos = k.add(k.mul(k.add(k.mul(a, p["wh"]), b), p["ww"]), cc)
                        k.yield_(k.select(k.cmpi("eq", mi, pos), g, zero))
                        f.else_()
                        with k.if_(k.cmpi("eq", "mode", 1), ["i32"]) as e:
                            k.yield_(full)
                            e.else_()
                            # the count of input elements in the window of (od, oh, ow)
                            cnt = None
                            for (o, pad, win, s, dim) in ((od, p["pd"], p["wd"], p["sd"], p["D"]),
                                                          (oh, p["ph"], p["wh"], p["shh"], p["H"]),
                                                          (ow, p["pw"], p["ww"], p["sw"], p["W"])):
                                lo = k.sub(k.mul(o, s), pad)
                                hi = k.add(lo, win)
                                ext = k.sub(k.mins(hi, dim), k.maxs(lo, 0))
                                ext = k.maxs(ext, 0)
                                cnt = ext if cnt is None else k.mul(cnt, ext)
                            k.yield_(k.maxs(cnt, 1))
                        k.yield_(k.divf(g, k.cast("sitofp", e.results[0], ct)))
                    k.yield_(k.add(s3, f.results[0]))
                k.yield_(k._last_for.results[0])
            k.yield_(k._last_for.results[0])
        r = k.mul(k._last_for.results[0], "alpha")
        xo = dot5(k, [n, c, d, h, w], [p["dxs%d" % j] for j in range(5)])
        r = blend(k, r, "beta", "bnz", "dx", xo, t)
        st(k, r, "dx", xo, t)
    return k.text()


# ----------------------------------------------------------------------------------------------- convolution

CONV_NAMES = ["C", "D", "H", "W", "T", "R", "S", "oD", "oH", "oW", "pd", "ph", "pw", "sd", "shh", "sw", "dd", "dh",
              "dw", "xs0", "xs1", "xs2", "xs3", "xs4", "flip", "n0", "c0", "cm", "nb"]
# divisors with a magic pair (m, l) after the table's fields: n / d = mulhi(2 n, m) >> l for 0 <= n < 2^31
CONV_DIVS = ["C", "D", "H", "W", "T", "R", "S", "oD", "oH", "oW", "sd", "shh", "sw", "oWv"]
# im2col's outputs a thread writes along a row (the table's oWv = ceil(oW / IM2COL_V)); src/dnn.rs IM2COL_V
IM2COL_V = 4
for _d in CONV_DIVS:
    CONV_NAMES += ["m_" + _d, "l_" + _d]


def udiv(k, p, n, d):
    """n / p[d] (0 <= n < 2^31) by p's magic pair: Apple GPUs have no integer divide"""
    return k.shru(k.mului_ext(k.shl(n, 1), p["m_" + d])[1], p["l_" + d])


def udivrem(k, p, n, d):
    q = udiv(k, p, n, d)
    return q, k.sub(n, k.mul(q, p[d]))


def split_magic(k, p, i, dims):
    """coordinates of i over dims (names of p, outermost first) and the quotient left over"""
    cs = []
    for d in reversed(dims):
        i, r = udivrem(k, p, i, d)
        cs.append(r)
    return [i] + list(reversed(cs))


def conv_params(k):
    p = {nm: k.load("sh", k.const(j, "i32")) for j, nm in enumerate(CONV_NAMES)}
    p["oWv"] = k.shru(k.add(p["oW"], IM2COL_V - 1), IM2COL_V.bit_length() - 1)
    return p


def im2col(t):
    """col[b][(c T + t) R S + r S + s][(od oH + oh) oW + ow] = x[n0 + b][c0 + c][od sd - pd + t dd][..][..] (0 in
    the padding), or with cm col[(c T + t) R S + r S + s][b][..]; flip: the filter's taps reversed (convolution
    rather than cross-correlation). A thread writes IM2COL_V consecutive ow; n counts b C T R S oD oH oWv"""
    k = Kernel("im2col_" + t, [("n", "i32"), ("sh", buf("i32")), ("x", buf(t)), ("col", buf(t))])
    p = conv_params(k)
    flip = k.cmpi("ne", p["flip"], 0)
    zero = k.const(0.0, t) if t != "f16" else k.cast("truncf", k.const(0.0, "f32"), "f16")
    with k.grid_loop("n") as i:
        b, c, tt, r, s, od, oh, ov = split_magic(k, p, i, ["C", "T", "R", "S", "oD", "oH", "oWv"])
        tf = k.select(flip, k.sub(k.sub(p["T"], 1), tt), tt)
        rf = k.select(flip, k.sub(k.sub(p["R"], 1), r), r)
        sf = k.select(flip, k.sub(k.sub(p["S"], 1), s), s)
        d = k.add(k.sub(k.mul(od, p["sd"]), p["pd"]), k.mul(tf, p["dd"]))
        h = k.add(k.sub(k.mul(oh, p["shh"]), p["ph"]), k.mul(rf, p["dh"]))
        ok_dh = k.band(k.band(k.cmpi("sge", d, 0), k.cmpi("slt", d, p["D"]), "i1"),
                       k.band(k.cmpi("sge", h, 0), k.cmpi("slt", h, p["H"]), "i1"), "i1")
        ow0 = k.mul(ov, IM2COL_V)
        w0 = k.add(k.sub(k.mul(ow0, p["sw"]), p["pw"]), k.mul(sf, p["dw"]))
        xrow = dot5(k, [k.add(p["n0"], b), k.add(p["c0"], c), d, h, k.const(0, "i32")],
                    [p["xs%d" % j] for j in range(5)])
        # the row's place: i / oWv rows of oW before it
        # the row: [b][crs][od][oh], or with cm [crs][b][od][oh] (nb images: backward filter's one GEMM a group)
        row = udiv(k, p, i, "oWv")
        crs = k.add(k.mul(k.add(k.mul(k.add(k.mul(c, p["T"]), tt), p["R"]), r), p["S"]), s)
        row_cm = k.add(k.mul(k.add(k.mul(crs, p["nb"]), b), k.mul(p["oD"], p["oH"])), k.add(k.mul(od, p["oH"]), oh))
        row = k.select(k.cmpi("ne", p["cm"], 0), row_cm, row)
        crow = k.add(k.mul(row, p["oW"]), ow0)
        for j in range(IM2COL_V):
            w = k.add(w0, k.mul(p["sw"], j)) if j else w0
            ok = k.band(ok_dh, k.band(k.cmpi("sge", w, 0), k.cmpi("slt", w, p["W"]), "i1"), "i1")
            with k.if_(k.cmpi("slt", k.add(ow0, j), p["oW"])):
                with k.if_(ok, [t]) as f:
                    k.yield_(k.load("x", k.add(xrow, k.mul(w, p["xs4"])), t))
                    f.else_()
                    k.yield_(zero)
                k.store(f.results[0], "col", k.add(crow, j))
    return k.text()


def col2im(t):
    """dx[n0 + b][c0 + c][d][h][w] = alpha (sum of the columns holding it) + beta dx; the table's x strides are dx's"""
    ct = ctype(t)
    k = Kernel("col2im_" + t, [("n", "i32"), ("sh", buf("i32")), ("col", buf(t)), ("dx", buf(t)), ("alpha", ct),
                               ("beta", ct), ("bnz", "i32")])
    p = conv_params(k)
    flip = k.cmpi("ne", p["flip"], 0)
    TRS = k.mul(k.mul(p["T"], p["R"]), p["S"])
    PQ = k.mul(k.mul(p["oD"], p["oH"]), p["oW"])
    CRS = k.mul(p["C"], TRS)
    zero = k.const(0.0, ct)
    with k.grid_loop("n") as i:
        b, c, d, h, w = split_magic(k, p, i, ["C", "D", "H", "W"])
        cb = k.add(k.mul(b, k.mul(CRS, PQ)), k.mul(k.mul(c, TRS), PQ))
        with k.for_(0, p["T"], 1, [zero]) as (tt, (s1,)):
            od_n = k.sub(k.add(d, p["pd"]), k.mul(tt, p["dd"]))
            od, od_r = udivrem(k, p, k.maxs(od_n, 0), "sd")
            okd = k.band(k.cmpi("sge", od_n, 0), k.cmpi("eq", od_r, 0), "i1")
            okd = k.band(okd, k.cmpi("slt", od, p["oD"]), "i1")
            tf = k.select(flip, k.sub(k.sub(p["T"], 1), tt), tt)
            with k.for_(0, p["R"], 1, [s1]) as (r, (s2,)):
                oh_n = k.sub(k.add(h, p["ph"]), k.mul(r, p["dh"]))
                oh, oh_r = udivrem(k, p, k.maxs(oh_n, 0), "shh")
                okh = k.band(k.cmpi("sge", oh_n, 0), k.cmpi("eq", oh_r, 0), "i1")
                okh = k.band(k.band(okh, k.cmpi("slt", oh, p["oH"]), "i1"), okd, "i1")
                rf = k.select(flip, k.sub(k.sub(p["R"], 1), r), r)
                with k.for_(0, p["S"], 1, [s2]) as (s, (s3,)):
                    ow_n = k.sub(k.add(w, p["pw"]), k.mul(s, p["dw"]))
                    ow, ow_r = udivrem(k, p, k.maxs(ow_n, 0), "sw")
                    okw = k.band(k.cmpi("sge", ow_n, 0), k.cmpi("eq", ow_r, 0), "i1")
                    ok = k.band(k.band(okw, k.cmpi("slt", ow, p["oW"]), "i1"), okh, "i1")
                    sf = k.select(flip, k.sub(k.sub(p["S"], 1), s), s)
                    with k.if_(ok, [ct]) as f:
                        row = k.add(k.mul(k.add(k.mul(tf, p["R"]), rf), p["S"]), sf)
                        q = k.add(k.mul(k.add(k.mul(od, p["oH"]), oh), p["oW"]), ow)
                        v = ld(k, "col", k.add(cb, k.add(k.mul(row, PQ), q)), t)
                        k.yield_(k.add(s3, v))
                        f.else_()
                        k.yield_(s3)
                    k.yield_(f.results[0])
                k.yield_(k._last_for.results[0])
            k.yield_(k._last_for.results[0])
        r_ = k.mul(k._last_for.results[0], "alpha")
        off = dot5(k, [k.add(p["n0"], b), k.add(p["c0"], c), d, h, w], [p["xs%d" % j] for j in range(5)])
        r_ = blend(k, r_, "beta", "bnz", "dx", off, t)
        st(k, r_, "dx", off, t)
    return k.text()


# ------------------------------------------------------------------------------------------------------- LRN

LRN_NAMES = ["N", "C", "D", "H", "W"] + ["%s%d" % (o, j) for o in ("xs", "ys", "dys", "dxs") for j in range(5)]
for _d in ("C", "D", "H", "W"):
    LRN_NAMES += ["m_" + _d, "l_" + _d]


def lrn_params(k):
    return {nm: k.load("sh", k.const(j, "i32")) for j, nm in enumerate(LRN_NAMES)}


def lrn_scale(k, p, n, c, d, h, w, t, ct):
    """k + a sum of x^2 over the channel window of c: [c - lb, c - lb + width) within [0, C)"""
    base = dot5(k, [n, k.const(0, "i32"), d, h, w], [p["xs%d" % j] for j in range(5)])
    lo = k.maxs(k.sub(c, "lb"), 0)
    hi = k.mins(k.add(k.sub(c, "lb"), "width"), p["C"])
    with k.for_(lo, hi, 1, [k.const(0.0, ct)]) as (cc, (acc,)):
        v = ld(k, "x", k.add(base, k.mul(cc, p["xs1"])), t)
        k.yield_(k.fma(v, v, acc))
    return k.fma("a", k._last_for.results[0], "kk")


def npow(k, s, pw):
    """s^-pw for s > 0 (the scale is at least k >= 1e-5)"""
    return k.math("exp", k.mul(k.neg(pw), k.math("log", s)))


def lrn_fwd(t):
    """y = alpha x (k + a sum x^2)^-beta + beta y, a = lrnAlpha / width, the sum over the channel window"""
    ct = ctype(t)
    k = Kernel("lrn_fwd_" + t, [("n", "i32"), ("sh", buf("i32")), ("width", "i32"), ("lb", "i32"), ("a", ct),
                                ("pw", ct), ("kk", ct), ("x", buf(t)), ("y", buf(t)), ("alpha", ct), ("beta", ct),
                                ("bnz", "i32")])
    p = lrn_params(k)
    with k.grid_loop("n") as i:
        n, c, d, h, w = split_magic(k, p, i, ["C", "D", "H", "W"])
        sc = lrn_scale(k, p, n, c, d, h, w, t, ct)
        xv = ld(k, "x", dot5(k, [n, c, d, h, w], [p["xs%d" % j] for j in range(5)]), t)
        r = k.mul("alpha", k.mul(xv, npow(k, sc, "pw")))
        yo = dot5(k, [n, c, d, h, w], [p["ys%d" % j] for j in range(5)])
        r = blend(k, r, "beta", "bnz", "y", yo, t)
        st(k, r, "y", yo, t)
    return k.text()


def lrn_bwd(t):
    """dx_j = alpha (dy_j s_j^-pw - 2 a pw x_j sum over the windows c holding j of dy_c y_c / s_c) + beta dx_j,
    s_c = k + a sum x^2 over c's window (recomputed from x)"""
    ct = ctype(t)
    k = Kernel("lrn_bwd_" + t, [("n", "i32"), ("sh", buf("i32")), ("width", "i32"), ("lb", "i32"), ("a", ct),
                                ("pw", ct), ("kk", ct), ("x", buf(t)), ("y", buf(t)), ("dy", buf(t)), ("dx", buf(t)),
                                ("alpha", ct), ("beta", ct), ("bnz", "i32")])
    p = lrn_params(k)
    with k.grid_loop("n") as i:
        n, c, d, h, w = split_magic(k, p, i, ["C", "D", "H", "W"])
        sj = lrn_scale(k, p, n, c, d, h, w, t, ct)
        xj = ld(k, "x", dot5(k, [n, c, d, h, w], [p["xs%d" % j] for j in range(5)]), t)
        dyj = ld(k, "dy", dot5(k, [n, c, d, h, w], [p["dys%d" % j] for j in range(5)]), t)
        # c's window holds j when c - lb <= j < c - lb + width: c in (j + lb - width, j + lb]
        lo = k.maxs(k.add(k.sub(c, "width"), k.add("lb", 1)), 0)
        hi = k.mins(k.add(k.add(c, "lb"), 1), p["C"])
        ybase = dot5(k, [n, k.const(0, "i32"), d, h, w], [p["ys%d" % j] for j in range(5)])
        dybase = dot5(k, [n, k.const(0, "i32"), d, h, w], [p["dys%d" % j] for j in range(5)])
        with k.for_(lo, hi, 1, [k.const(0.0, ct)]) as (cc, (acc,)):
            sc = lrn_scale(k, p, n, cc, d, h, w, t, ct)
            yc = ld(k, "y", k.add(ybase, k.mul(cc, p["ys1"])), t)
            dyc = ld(k, "dy", k.add(dybase, k.mul(cc, p["dys1"])), t)
            k.yield_(k.add(acc, k.divf(k.mul(dyc, yc), sc)))
        tot = k._last_for.results[0]
        two = k.const(2.0, ct)
        g = k.sub(k.mul(dyj, npow(k, sj, "pw")), k.mul(k.mul(k.mul(two, "a"), "pw"), k.mul(xj, tot)))
        r = k.mul("alpha", g)
        xo = dot5(k, [n, c, d, h, w], [p["dxs%d" % j] for j in range(5)])
        r = blend(k, r, "beta", "bnz", "dx", xo, t)
        st(k, r, "dx", xo, t)
    return k.text()


# ----------------------------------------------------------------------------------------- batch normalization

def bn_apply(t):
    """y = alpha (scale (x - mean) invstd + bias) + beta y; inv 0: the 4th parameter is the variance (invstd =
    1 / sqrt(var + eps)). Table: dims, x strides, y strides, parameter strides"""
    ct = ctype(t)
    k = Kernel("bn_apply_" + t, [("n", "i32"), ("nd", "i32"), ("sh", buf("i32")), ("x", buf(t)), ("y", buf(t)),
                                 ("scale", buf(ct)), ("bias", buf(ct)), ("mean", buf(ct)), ("var", buf(ct)),
                                 ("inv", "i32"), ("eps", ct), ("alpha", ct), ("beta", ct), ("bnz", "i32")])
    nd = "nd"
    sas = [nd, k.mul(nd, 2), k.mul(nd, 3)]
    outer = outer_strides(k, "sh", sas)
    with k.grid_loop("n") as i:
        ox, oy, op = offsets(k, i, nd, "sh", 0, sas, outer, k.mul(nd, len(sas) + 1))
        v = k.load("var", op)
        one = k.const(1.0, ct)
        invstd = k.select(k.cmpi("ne", "inv", 0), v, k.divf(one, k.math("sqrt", k.add(v, "eps"))))
        xh = k.mul(k.sub(ld(k, "x", ox, t), k.load("mean", op)), invstd)
        r = k.fma(k.load("scale", op), xh, k.load("bias", op))
        r = k.mul(r, "alpha")
        r = blend(k, r, "beta", "bnz", "y", oy, t)
        st(k, r, "y", oy, t)
    return k.text()


def norm_apply(t):
    """y = (x - mean) inv scale + bias (the backend API's normalizations); mean, scale and bias left out where hm /
    hs / hb are 0. Table: dims, x, y, statistics (mean, inv) and parameter (scale, bias) strides, magic pairs"""
    ct = ctype(t)
    k = Kernel("norm_apply_" + t, [("n", "i32"), ("nd", "i32"), ("sh", buf("i32")), ("x", buf(t)), ("y", buf(t)),
                                   ("mean", buf(ct)), ("inv", buf(ct)), ("scale", buf(ct)), ("bias", buf(ct)),
                                   ("hm", "i32"), ("hs", "i32"), ("hb", "i32")])
    nd = "nd"
    sas = [nd, k.mul(nd, 2), k.mul(nd, 3), k.mul(nd, 4)]
    outer = outer_strides(k, "sh", sas)
    zero, one = k.const(0.0, ct), k.const(1.0, ct)
    hm, hs, hb = (k.cmpi("ne", f, 0) for f in ("hm", "hs", "hb"))
    with k.grid_loop("n") as i:
        ox, oy, os_, op = offsets(k, i, nd, "sh", 0, sas, outer, k.mul(nd, len(sas) + 1))
        m = k.select(hm, k.load("mean", os_), zero)
        xh = k.mul(k.sub(ld(k, "x", ox, t), m), k.load("inv", os_))
        r = k.fma(xh, k.select(hs, k.load("scale", op), one), k.select(hb, k.load("bias", op), zero))
        st(k, r, "y", oy, t)
    return k.text()


def norm_dx(t):
    """the backend API's normalization backward: dx = inv (g - f s1 / L - xh inv f s2 / L), g = dy scale, xh = (x -
    hm mean) inv, s1 / s2 the sums over the normalized dims of G and G (x - hm mean), f = scale where G was dy (scale
    constant over those dims; gs 1) and 1 where G was g; optionally p = dy xh (for dscale). Table: dims, x, dy, dx,
    statistics, parameter, p strides, magic pairs"""
    ct = ctype(t)
    k = Kernel("norm_dx_" + t, [("n", "i32"), ("nd", "i32"), ("sh", buf("i32")), ("x", buf(t)), ("dy", buf(t)),
                                ("dx", buf(t)), ("mean", buf(ct)), ("inv", buf(ct)), ("s1", buf(ct)), ("s2", buf(ct)),
                                ("scale", buf(ct)), ("p", buf(ct)), ("rl", ct), ("hm", "i32"), ("gs", "i32"),
                                ("hp", "i32")])
    nd = "nd"
    sas = [nd, k.mul(nd, 2), k.mul(nd, 3), k.mul(nd, 4), k.mul(nd, 5), k.mul(nd, 6)]
    outer = outer_strides(k, "sh", sas)
    zero, one = k.const(0.0, ct), k.const(1.0, ct)
    hm, gs, hp = (k.cmpi("ne", f, 0) for f in ("hm", "gs", "hp"))
    with k.grid_loop("n") as i:
        ox, ody, odx, os_, op, opp = offsets(k, i, nd, "sh", 0, sas, outer, k.mul(nd, len(sas) + 1))
        inv = k.load("inv", os_)
        xh = k.mul(k.sub(ld(k, "x", ox, t), k.select(hm, k.load("mean", os_), zero)), inv)
        dy = ld(k, "dy", ody, t)
        sc = k.load("scale", op)
        f = k.mul(k.select(gs, sc, one), "rl")
        a = k.mul(f, k.select(hm, k.load("s1", os_), zero))
        b = k.mul(k.mul(f, inv), k.load("s2", os_))
        r = k.mul(inv, k.sub(k.sub(k.mul(dy, sc), a), k.mul(xh, b)))
        st(k, r, "dx", odx, t)
        with k.if_(hp):
            k.store(k.mul(dy, xh), "p", opp)
            k.yield_()
    return k.text()


RNN_GATES = {0: 1, 1: 1, 2: 4, 3: 3}  # relu, tanh, LSTM (i, f, c', o), GRU (r, z, h')


def rnn_fwd(t):
    """one time step of an RNN layer's direction, a thread a (batch b, unit j): the gates from xw (the input
    projection, row xr0 + b xrs) + bw + rh (the recurrent product) + br; LSTM c = f cp + i c' (clipped to [lo, hi]
    with clip), h = o tanh c; GRU h' = tanh(xw_h + bw_h + r (rh_h + br_h)), h = (1 - z) h' + z hp, hn / cn its h and
    (rh_h + br_h); relu / tanh h = act(sum). Saves the gates' activations, writes h to y (row yr0 + b yrs, of yw
    elements, from yoff). Sequences ended (ts >= lens[b]) keep their state and get fill in y with fill_on"""
    k = Kernel("rnn_fwd_" + t, [("n", "i32"), ("H", "i32"), ("mode", "i32"), ("xw", buf(t)), ("xr0", "i32"),
                                ("xrs", "i32"), ("rh", buf(t)), ("bw", buf(t)), ("br", buf(t)), ("hp", buf(t)),
                                ("cp", buf(t)), ("hn", buf(t)), ("cn", buf(t)), ("gates", buf(t)), ("y", buf(t)),
                                ("yr0", "i32"), ("yrs", "i32"), ("yw", "i32"), ("yoff", "i32"), ("fill_on", "i32"),
                                ("fill", t), ("lens", buf("i32")), ("ts", "i32"), ("clip_on", "i32"), ("lo", t),
                                ("hi", t)])
    k.ids()

    def body(mode):
        if mode is None:
            return
        g_n = RNN_GATES[mode]
        one, zero = k.const(1.0, t), k.const(0.0, t)
        with k.grid_loop("n") as i:
            b = k.divu(i, "H")
            j = k.sub(i, k.mul(b, "H"))
            gh = k.mul("H", g_n)
            with k.if_(k.cmpi("slt", "ts", k.load("lens", b))) as f:
                xb = k.mul(k.add("xr0", k.mul(b, "xrs")), gh)
                rb = k.mul(b, gh)
                offs = [k.add(k.mul("H", g), j) if g else j for g in range(g_n)]

                def xpart(g):
                    return k.add(k.load("xw", k.add(xb, offs[g])), k.load("bw", offs[g]))

                def rpart(g):
                    return k.add(k.load("rh", k.add(rb, offs[g])), k.load("br", offs[g]))
                if mode in (0, 1):
                    a = k.add(xpart(0), rpart(0))
                    h = k.select(k.cmpf("ogt", a, zero), a, zero) if mode == 0 else k.math("tanh", a)
                    acts = [h]
                elif mode == 2:
                    ig, fg, og = (sigmoid(k, k.add(xpart(g), rpart(g))) for g in (0, 1, 3))
                    gg = k.math("tanh", k.add(xpart(2), rpart(2)))
                    c = k.fma(fg, k.load("cp", i), k.mul(ig, gg))
                    cl = k.select(k.cmpf("olt", c, "lo"), "lo", c)
                    cl = k.select(k.cmpf("ogt", cl, "hi"), "hi", cl)
                    c = k.select(k.cmpi("ne", "clip_on", 0), cl, c)
                    k.store(c, "cn", i)
                    h = k.mul(og, k.math("tanh", c))
                    acts = [ig, fg, gg, og]
                else:
                    r, z = (sigmoid(k, k.add(xpart(g), rpart(g))) for g in (0, 1))
                    hr = rpart(2)
                    hh = k.math("tanh", k.fma(r, hr, xpart(2)))
                    hpv = k.load("hp", i)
                    h = k.fma(z, k.sub(hpv, hh), hh)
                    k.store(hr, "cn", i)
                    acts = [r, z, hh]
                for g, v in enumerate(acts):
                    k.store(v, "gates", k.add(rb, offs[g]))
                k.store(h, "hn", i)
                yrow = k.add("yr0", k.mul(b, "yrs"))
                k.store(h, "y", k.add(k.add(k.mul(yrow, "yw"), "yoff"), j))
                f.else_()
                k.store(k.load("hp", i), "hn", i)
                if mode == 2:
                    k.store(k.load("cp", i), "cn", i)
                elif mode == 3:
                    k.store(zero, "cn", i)
                with k.if_(k.cmpi("ne", "fill_on", 0)):
                    yrow = k.add("yr0", k.mul(b, "yrs"))
                    k.store("fill", "y", k.add(k.add(k.mul(yrow, "yw"), "yoff"), j))
            del one
    specialize(k, "mode", [2, 3, 1, 0], body)
    return k.text()


def rnn_bwd(t):
    """one time step of an RNN layer's direction backward, a thread a (b, j): dh (from the later step) + dy (row dr0
    + b drs of dyw elements, from dyoff) through the cell to the gates' gradients: dwg (row wr0 + b wrs, of the input
    side, for dW and dx) and drg (row b, of the recurrent side: GRU's h' gate has r in it), dhp = the direct part of
    dh(t - 1) (GRU: z dh; the caller adds R^T drg), LSTM dc (in place). hs h(t), hp h(t - 1), cs c(t) (GRU: rh_h +
    br_h), cp c(t - 1). Ended sequences pass dh and dc through, with zero gradients (dwg's row with wz)"""
    k = Kernel("rnn_bwd_" + t, [("n", "i32"), ("H", "i32"), ("mode", "i32"), ("dy", buf(t)), ("dr0", "i32"),
                                ("drs", "i32"), ("dyw", "i32"), ("dyoff", "i32"), ("dh", buf(t)), ("dc", buf(t)),
                                ("gates", buf(t)), ("hs", buf(t)), ("hp", buf(t)), ("cs", buf(t)), ("cp", buf(t)),
                                ("dwg", buf(t)), ("wr0", "i32"), ("wrs", "i32"), ("wz", "i32"), ("drg", buf(t)),
                                ("dhp", buf(t)), ("lens", buf("i32")), ("ts", "i32"), ("clip_on", "i32"), ("lo", t),
                                ("hi", t)])
    k.ids()

    def body(mode):
        if mode is None:
            return
        g_n = RNN_GATES[mode]
        one, zero = k.const(1.0, t), k.const(0.0, t)
        with k.grid_loop("n") as i:
            b = k.divu(i, "H")
            j = k.sub(i, k.mul(b, "H"))
            gh = k.mul("H", g_n)
            rb = k.mul(b, gh)
            wb = k.mul(k.add("wr0", k.mul(b, "wrs")), gh)
            offs = [k.add(k.mul("H", g), j) if g else j for g in range(g_n)]
            with k.if_(k.cmpi("slt", "ts", k.load("lens", b))) as f:
                drow = k.add("dr0", k.mul(b, "drs"))
                dhv = k.add(k.load("dh", i), k.load("dy", k.add(k.add(k.mul(drow, "dyw"), "dyoff"), j)))
                dhp = zero
                if mode in (0, 1):
                    h = k.load("hs", i)
                    if mode == 0:
                        da = k.select(k.cmpf("ogt", h, zero), dhv, zero)
                    else:
                        da = k.mul(dhv, k.sub(one, k.mul(h, h)))
                    wg = rg = [da]
                elif mode == 2:
                    ig, fg, gg, og = (k.load("gates", k.add(rb, offs[g])) for g in range(4))
                    c = k.load("cs", i)
                    tc = k.math("tanh", c)
                    dct = k.fma(k.mul(dhv, og), k.sub(one, k.mul(tc, tc)), k.load("dc", i))
                    # (a clipped cell passes no gradient back)
                    inside = k.band(k.cmpf("ogt", c, "lo"), k.cmpf("olt", c, "hi"), "i1")
                    dct = k.select(k.bor(k.cmpi("eq", "clip_on", 0), inside, "i1"), dct, zero)
                    do = k.mul(k.mul(dhv, tc), k.mul(og, k.sub(one, og)))
                    di = k.mul(k.mul(dct, gg), k.mul(ig, k.sub(one, ig)))
                    df = k.mul(k.mul(dct, k.load("cp", i)), k.mul(fg, k.sub(one, fg)))
                    dg = k.mul(k.mul(dct, ig), k.sub(one, k.mul(gg, gg)))
                    k.store(k.mul(dct, fg), "dc", i)
                    wg = rg = [di, df, dg, do]
                else:
                    r, z, hh = (k.load("gates", k.add(rb, offs[g])) for g in range(3))
                    hr = k.load("cs", i)
                    hpv = k.load("hp", i)
                    dah = k.mul(k.mul(dhv, k.sub(one, z)), k.sub(one, k.mul(hh, hh)))
                    dz = k.mul(k.mul(dhv, k.sub(hpv, hh)), k.mul(z, k.sub(one, z)))
                    dr = k.mul(k.mul(dah, hr), k.mul(r, k.sub(one, r)))
                    wg = [dr, dz, dah]
                    rg = [dr, dz, k.mul(dah, r)]
                    dhp = k.mul(dhv, z)
                for g in range(g_n):
                    k.store(wg[g], "dwg", k.add(wb, offs[g]))
                    k.store(rg[g], "drg", k.add(rb, offs[g]))
                k.store(dhp, "dhp", i)
                f.else_()
                k.store(k.load("dh", i), "dhp", i)
                for g in range(g_n):
                    k.store(zero, "drg", k.add(rb, offs[g]))
                with k.if_(k.cmpi("ne", "wz", 0)):
                    for g in range(g_n):
                        k.store(zero, "dwg", k.add(wb, offs[g]))
    specialize(k, "mode", [2, 3, 1, 0], body)
    return k.text()


def bn_bwd(t):
    """dx = alpha scale invstd (dy - s1 / M - (x - mean) invstd^2 s2 / M) + beta dx, s1 = sum dy, s2 = sum dy (x -
    mean) per parameter. Table: dims, x, dy, dx, parameter strides"""
    ct = ctype(t)
    k = Kernel("bn_bwd_" + t, [("n", "i32"), ("nd", "i32"), ("sh", buf("i32")), ("x", buf(t)), ("dy", buf(t)),
                               ("dx", buf(t)), ("scale", buf(ct)), ("mean", buf(ct)), ("invstd", buf(ct)),
                               ("s1", buf(ct)), ("s2", buf(ct)), ("M", ct), ("alpha", ct), ("beta", ct),
                               ("bnz", "i32")])
    nd = "nd"
    sas = [nd, k.mul(nd, 2), k.mul(nd, 3), k.mul(nd, 4)]
    outer = outer_strides(k, "sh", sas)
    with k.grid_loop("n") as i:
        ox, ody, odx, op = offsets(k, i, nd, "sh", 0, sas, outer, k.mul(nd, len(sas) + 1))
        iv = k.load("invstd", op)
        xc = k.sub(ld(k, "x", ox, t), k.load("mean", op))
        g = ld(k, "dy", ody, t)
        corr = k.add(k.divf(k.load("s1", op), "M"), k.mul(k.mul(xc, k.mul(iv, iv)), k.divf(k.load("s2", op), "M")))
        r = k.mul(k.mul(k.load("scale", op), iv), k.sub(g, corr))
        r = k.mul(r, "alpha")
        r = blend(k, r, "beta", "bnz", "dx", odx, t)
        st(k, r, "dx", odx, t)
    return k.text()


def bn_fin(ct):
    """per parameter: invstd = 1 / sqrt(var + eps) into sinv (and the mean into smean) when save; running mean and
    variance (unbiased: var L / (L - 1)) blended by factor when run"""
    k = Kernel("bn_fin_" + ct, [("n", "i32"), ("mean", buf(ct)), ("var", buf(ct)), ("save", "i32"),
                                ("smean", buf(ct)), ("sinv", buf(ct)), ("run", "i32"), ("rmean", buf(ct)),
                                ("rvar", buf(ct)), ("factor", ct), ("eps", ct), ("L", ct)])
    one = k.const(1.0, ct)
    with k.grid_loop("n") as i:
        m, v = k.load("mean", i), k.load("var", i)
        with k.if_(k.cmpi("ne", "save", 0)):
            k.store(m, "smean", i)
            k.store(k.divf(one, k.math("sqrt", k.add(v, "eps"))), "sinv", i)
            k.yield_()
        with k.if_(k.cmpi("ne", "run", 0)):
            f = "factor"
            keep = k.sub(one, f)
            k.store(k.fma(keep, k.load("rmean", i), k.mul(f, m)), "rmean", i)
            lm1 = k.sub("L", one)
            unb = k.mul(v, k.divf("L", k.select(k.cmpf("ogt", lm1, one), lm1, one)))
            k.store(k.fma(keep, k.load("rvar", i), k.mul(f, unb)), "rvar", i)
            k.yield_()
    return k.text()


def bn_dparam(ct):
    """dscale = alpha s2 invstd + beta dscale, dbias = alpha s1 + beta dbias"""
    k = Kernel("bn_dparam_" + ct, [("n", "i32"), ("s1", buf(ct)), ("s2", buf(ct)), ("invstd", buf(ct)),
                                   ("dscale", buf(ct)), ("dbias", buf(ct)), ("alpha", ct), ("beta", ct),
                                   ("bnz", "i32")])
    with k.grid_loop("n") as i:
        ds = k.mul("alpha", k.mul(k.load("s2", i), k.load("invstd", i)))
        db = k.mul("alpha", k.load("s1", i))
        ds = blend(k, ds, "beta", "bnz", "dscale", i, ct)
        db = blend(k, db, "beta", "bnz", "dbias", i, ct)
        k.store(ds, "dscale", i)
        k.store(db, "dbias", i)
    return k.text()


# --------------------------------------------------------------------------------------------------- dropout

def mix(k, x):
    """the 32-bit finalizer of MurmurHash3 (public domain)"""
    x = k.bxor(x, k.shru(x, 16))
    x = k.mul(x, k.const(0x85EBCA6B - (1 << 32), "i32"))
    x = k.bxor(x, k.shru(x, 13))
    x = k.mul(x, k.const(0xC2B2AE35 - (1 << 32), "i32"))
    return k.bxor(x, k.shru(x, 16))


def dropout(t):
    """fwd (bwd 0): keep[i] = hash(seed, call, i) >= p, y = keep x scale; bwd: dx = keep dy scale (keep from the
    reserve). Table: dims, x strides, y strides"""
    ct = ctype(t)
    k = Kernel("dropout_" + t, [("n", "i32"), ("nd", "i32"), ("sh", buf("i32")), ("bwd", "i32"), ("x", buf(t)),
                                ("y", buf(t)), ("keep", buf("i8")), ("seed_lo", "i32"), ("seed_hi", "i32"),
                                ("call", "i32"), ("thresh", "i32"), ("scale", ct)])
    nd = "nd"
    sas = [nd, k.mul(nd, 2)]
    outer = outer_strides(k, "sh", sas)
    with k.grid_loop("n") as i:
        ox, oy = offsets(k, i, nd, "sh", 0, sas, outer, k.mul(nd, len(sas) + 1))
        with k.if_(k.cmpi("ne", "bwd", 0), ["i1"]) as f:
            k.yield_(k.cmpi("ne", k.load("keep", i, "i8"), k.const(0, "i8")))
            f.else_()
            h = mix(k, k.bxor(k.mul(i, k.const(0x9E3779B1 - (1 << 32), "i32")), "seed_lo"))
            h = mix(k, k.bxor(k.add(h, "seed_hi"), k.mul("call", k.const(0x7FEB352D, "i32"))))
            kp = k.cmpi("uge", k.shru(h, 8), "thresh")
            k.store(k.cast("extui", kp, "i8"), "keep", i)
            k.yield_(kp)
        v = k.mul(ld(k, "x", ox, t), "scale")
        r = k.select(f.results[0], v, k.const(0.0, ct))
        st(k, r, "y", oy, t)
    return k.text()


def main():
    out = []
    for t in TYPES:
        out += [ew(t), ew(t, True), act_bwd(t), softmax(t), softmax_bwd(t), pool(t), pool_bwd(t), im2col(t), col2im(t),
                bn_apply(t), bn_bwd(t), norm_apply(t), norm_dx(t), dropout(t), lrn_fwd(t), lrn_bwd(t), sel(t)]
    for s in TYPES:
        out += [cvt(s, d) for d in TYPES if d != s]
    for t, o in (("f32", "f32"), ("f64", "f64"), ("f16", "f16"), ("f16", "f32")):
        out.append(reduce_k(t, o))
    for t in ("f32", "f64"):
        out += [rnn_fwd(t), rnn_bwd(t)]
    for ct in ("f32", "f64"):
        out += [bn_fin(ct), bn_dparam(ct)]
    print(module("zluda_dnn", out))


main()
