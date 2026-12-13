#!/usr/bin/env python3
"""Generates the MLIR (GPU dialect) of ZLUDA's cuFFT for Apple GPUs (src/fft.rs launches the kernels; mlir/build.sh
compiles them). c = complex float, z = complex double (doubles are emulated by AIR's portable passes).

Complex data is interleaved (re, im) in a buffer of the real type; indices below count complex elements.

* {p}fft_r{R}: one radix-R pass of a Stockham autosort FFT (out of place: x -> y) over many transforms of length n.
  Transform t of the batch has its elements at base(t) + i * inner, base(t) = (t / inner) * n * inner + t % inner,
  so the same kernel transforms along any axis of a contiguous multidimensional array. For butterfly j of the pass
  (ns = the product of the earlier passes' radices, k = j % ns):
      v[r] = x[j + r n/R] * w_n^(r k n/(ns R))          (w_n = exp(-2 pi i / n), from the table tw: w_n^m = tw[m])
      y[(j / ns) ns R + k + s ns] = sum_r v[r] w_R^(r s)
  The inverse transform is conj(F(conj x)): sgn = -1 conjugates what the pass reads and writes.
* {p}fft_gather / {p}fft_scatter: between the user's data (cufftPlanMany's advanced layout: strides, distances,
  embeddings; real, complex or Hermitian half-spectrum data) and the contiguous complex work buffer.
* {p}blu_pre / {p}blu_mul / {p}blu_post: Bluestein's algorithm for lengths with a prime factor above 13 (a
  convolution with a chirp by power-of-two FFTs).
"""
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
from mlirgen import Kernel, buf, module, twiddle  # noqa: E402

TYPES = {"c": "f32", "z": "f64"}
RADICES = (2, 3, 4, 5, 7, 8, 11, 13, 16)


class Cx:
    """a complex SSA value (re, im); None stands for an exact 0"""

    def __init__(self, re, im):
        self.re, self.im = re, im


def cadd(k, a, b):
    return Cx(k.add(a.re, b.re), k.add(a.im, b.im))


def cmul(k, a, b):
    """a * b for SSA complex values"""
    re = k.sub(k.mul(a.re, b.re), k.mul(a.im, b.im))
    im = k.add(k.mul(a.re, b.im), k.mul(a.im, b.re))
    return Cx(re, im)


def lin(k, terms, t):
    """sum of coef * x over (coef, x) with constant coefficients; 0 and +-1 need no multiplication"""
    acc = None  # (value, negated)
    for f, x in terms:
        if f == 0.0:
            continue
        v = x if abs(f) == 1.0 else k.mul(x, k.const(abs(f), t))
        neg = f < 0
        if acc is None:
            acc = (v, neg)
        elif acc[1] == neg:
            acc = (k.add(acc[0], v), neg)
        elif acc[1]:
            acc = (k.sub(v, acc[0]), False)
        else:
            acc = (k.sub(acc[0], v), False)
    if acc is None:
        return k.const(0.0, t)
    return k.neg(acc[0]) if acc[1] else acc[0]


def cmul_const(k, a, w, t):
    """a * w for a constant w = (c, s)"""
    c, s = w
    return Cx(lin(k, [(c, a.re), (-s, a.im)], t), lin(k, [(s, a.re), (c, a.im)], t))


def dft_const(k, v, R, t):
    """out[s] = sum_r v[r] w_R^(r s), constant roots"""
    out = []
    for s in range(R):
        acc = None
        for r in range(R):
            term = v[r] if (r * s) % R == 0 else cmul_const(k, v[r], twiddle(r * s, R), t)
            acc = term if acc is None else cadd(k, acc, term)
        out.append(acc)
    return out


def dft(k, v, R, t):
    """a small DFT with the usual splittings for 4, 8, 16 (radix-2 steps) and the direct sum otherwise"""
    if R in (4, 8, 16):
        h = R // 2
        ev = dft(k, v[0::2], h, t)
        od = dft(k, v[1::2], h, t)
        out = [None] * R
        for s in range(h):
            o = od[s] if s == 0 else cmul_const(k, od[s], twiddle(s, R), t)
            out[s] = cadd(k, ev[s], o)
            out[s + h] = Cx(k.sub(ev[s].re, o.re), k.sub(ev[s].im, o.im))
        return out
    if R == 2:
        return [cadd(k, v[0], v[1]), Cx(k.sub(v[0].re, v[1].re), k.sub(v[0].im, v[1].im))]
    return dft_const(k, v, R, t)


def sg(k, v):
    """v * sgn for sgn = +-1 (the kernel's argument): a sign flip, not a multiplication (f64 is emulated)"""
    if not hasattr(k, "_flip"):
        t = k.types["sgn"]
        zero = k.const(0.0, t)
        k._flip = "flip"
        k.const_lines.append("      %%flip = arith.cmpf olt, %%sgn, %%%s : %s" % (zero, t))
        k.types["flip"] = "i1"
    return k.select(k._flip, k.neg(v), v)


def load_cx(k, mem, ci):
    """complex element ci (i32) of an interleaved buffer"""
    i2 = k.mul(ci, 2)
    return Cx(k.load(mem, i2), k.load(mem, k.add(i2, 1)))


def store_cx(k, v, mem, ci):
    i2 = k.mul(ci, 2)
    k.store(v.re, mem, i2)
    k.store(v.im, mem, k.add(i2, 1))


def radix_pass(p, t, R):
    k = Kernel("%sfft_r%d" % (p, R), [
        ("n", "i32"), ("inner", "i32"), ("ntr", "i32"), ("ns", "i32"), ("sgn", t),
        ("x", buf(t)), ("y", buf(t)), ("tw", buf(t))])
    nr = k.divu("n", R)
    total = k.mul("ntr", nr)
    # twiddle step: w_n^(r k n / (ns R))
    nsr = k.mul("ns", R)
    step = k.divu("n", nsr)
    with k.grid_loop(total) as w:
        tr = k.divu(w, nr)
        j = k.remu(w, nr)
        outer = k.divu(tr, "inner")
        q = k.remu(tr, "inner")
        base = k.add(k.mul(k.mul(outer, "n"), "inner"), q)
        kk = k.remu(j, "ns")
        v = []
        for r in range(R):
            idx = k.add(base, k.mul(k.add(j, k.mul(nr, r)) if r else j, "inner"))
            x = load_cx(k, "x", idx)
            x = Cx(x.re, sg(k, x.im))
            if r:
                m = k.mul(k.mul(kk, step), r)
                w_ = load_cx(k, "tw", m)
                x = cmul(k, x, w_)
            v.append(x)
        out = dft(k, v, R, t)
        dst0 = k.add(k.mul(k.divu(j, "ns"), nsr), kk)
        for s in range(R):
            o = out[s]
            idx = k.add(base, k.mul(k.add(dst0, k.mul("ns", s)) if s else dst0, "inner"))
            store_cx(k, Cx(o.re, sg(k, o.im)), "y", idx)
    return k.text()


def gather(p, t):
    """work[e] for e over batch x n0 x n1 x n2 (contiguous complex) from the user's input.
    mode 0: complex input, 1: real input (imaginary part 0), 2: Hermitian half spectrum (the last dimension holds
    n2 / 2 + 1 elements; the others are the conjugates of their mirror images, C2R), 3: real input packed in pairs
    (element i2 = x[2 i2] + i x[2 i2 + 1]; n2 is half the real length).
    The input element (b, i0, i1, i2) is at b * idist + ((i0 * e1 + i1) * e2 + i2) * stride (in elements of the
    input type: complex or real)."""
    k = Kernel("%sfft_gather" % p, [
        ("n0", "i32"), ("n1", "i32"), ("n2", "i32"), ("batch", "i32"), ("mode", "i32"),
        ("src", buf(t)), ("stride", "i32"), ("dist", "i32"), ("e1", "i32"), ("e2", "i32"), ("dst", buf(t))])
    n12 = k.mul("n1", "n2")
    vol = k.mul("n0", n12)
    total = k.mul(vol, "batch")
    half = k.divu("n2", 2)
    with k.grid_loop(total) as e:
        b = k.divu(e, vol)
        r0 = k.remu(e, vol)
        i0 = k.divu(r0, n12)
        r1 = k.remu(r0, n12)
        i1 = k.divu(r1, "n2")
        i2 = k.remu(r1, "n2")
        mirror = k.band(k.cmpi("eq", "mode", 2), k.cmpi("ugt", i2, half))
        # mirrored index (-i mod n) for the conjugate half of a C2R input
        m0 = k.remu(k.sub("n0", i0), "n0")
        m1 = k.remu(k.sub("n1", i1), "n1")
        m2 = k.sub("n2", i2)
        j0 = k.select(mirror, m0, i0)
        j1 = k.select(mirror, m1, i1)
        packed = k.cmpi("eq", "mode", 3)
        j2 = k.select(mirror, m2, k.select(packed, k.add(i2, i2), i2))
        off = k.add(k.mul(b, "dist"), k.mul(k.add(k.mul(k.add(k.mul(j0, "e1"), j1), "e2"), j2), "stride"))
        isreal = k.cmpi("eq", "mode", 1)
        with k.if_(k.bor(isreal, packed), [t, t]) as f:
            re = k.load("src", off)
            with k.if_(packed, [t]) as g:
                k.yield_(k.load("src", k.add(off, "stride")))
                g.else_()
                k.yield_(k.const(0.0, t))
            k.yield_(re, g.results[0])
            f.else_()
            c = load_cx(k, "src", off)
            ni = k.neg(c.im)
            im = k.select(mirror, ni, c.im)
            k.yield_(c.re, im)
        store_cx(k, Cx(f.results[0], f.results[1]), "dst", e)
    return k.text()


def scatter(p, t):
    """the user's output from work (contiguous complex batch x n0 x n1 x n2). mode 0: complex output, 1: the
    Hermitian half spectrum (the last dimension's first n2 / 2 + 1 elements, R2C), 2: real parts (C2R), 3: real
    pairs (element i2 to the reals 2 i2 and 2 i2 + 1; n2 is half the real length). Output
    element (b, i0, i1, i2) at b * odist + ((i0 * e1 + i1) * e2 + i2) * stride."""
    k = Kernel("%sfft_scatter" % p, [
        ("n0", "i32"), ("n1", "i32"), ("n2", "i32"), ("batch", "i32"), ("mode", "i32"),
        ("src", buf(t)), ("dst", buf(t)), ("stride", "i32"), ("dist", "i32"), ("e1", "i32"), ("e2", "i32")])
    m2h = k.add(k.divu("n2", 2), 1)
    m2 = k.select(k.cmpi("eq", "mode", 1), m2h, "n2")
    n1m = k.mul("n1", m2)
    vol = k.mul("n0", n1m)
    total = k.mul(vol, "batch")
    with k.grid_loop(total) as e:
        b = k.divu(e, vol)
        r0 = k.remu(e, vol)
        i0 = k.divu(r0, n1m)
        r1 = k.remu(r0, n1m)
        i1 = k.divu(r1, m2)
        i2 = k.remu(r1, m2)
        w = k.add(k.mul(k.add(k.mul(k.add(k.mul(b, "n0"), i0), "n1"), i1), "n2"), i2)
        c = load_cx(k, "src", w)
        packed = k.cmpi("eq", "mode", 3)
        o2 = k.select(packed, k.add(i2, i2), i2)
        off = k.add(k.mul(b, "dist"), k.mul(k.add(k.mul(k.add(k.mul(i0, "e1"), i1), "e2"), o2), "stride"))
        isreal = k.cmpi("eq", "mode", 2)
        with k.if_(k.bor(isreal, packed)) as f:
            k.store(c.re, "dst", off)
            with k.if_(packed):
                k.store(c.im, "dst", k.add(off, "stride"))
                k.yield_()
            f.else_()
            store_cx(k, c, "dst", off)
    return k.text()


def blu_pre(p, t):
    """a[t * m + i] = conj?(x[base(t) + i * inner]) * chirp[i] for i < n, 0 for n <= i < m (Bluestein)"""
    k = Kernel("%sblu_pre" % p, [
        ("n", "i32"), ("m", "i32"), ("inner", "i32"), ("ntr", "i32"), ("sgn", t),
        ("x", buf(t)), ("chirp", buf(t)), ("a", buf(t))])
    total = k.mul("ntr", "m")
    with k.grid_loop(total) as e:
        tr = k.divu(e, "m")
        i = k.remu(e, "m")
        inside = k.cmpi("ult", i, "n")
        with k.if_(inside, [t, t]) as f:
            base = k.add(k.mul(k.mul(k.divu(tr, "inner"), "n"), "inner"), k.remu(tr, "inner"))
            x = load_cx(k, "x", k.add(base, k.mul(i, "inner")))
            x = Cx(x.re, sg(k, x.im))
            c = load_cx(k, "chirp", i)
            r = cmul(k, x, c)
            k.yield_(r.re, r.im)
            f.else_()
            z = k.const(0.0, t)
            k.yield_(z, z)
        store_cx(k, Cx(f.results[0], f.results[1]), "a", e)
    return k.text()


def blu_mul(p, t):
    """a[e] *= b[e % m] (conj first: the inverse transform of the product, as conj(F(conj .)))"""
    k = Kernel("%sblu_mul" % p, [("m", "i32"), ("total", "i32"), ("a", buf(t)), ("b", buf(t))])
    with k.grid_loop("total") as e:
        x = load_cx(k, "a", e)
        y = load_cx(k, "b", k.remu(e, "m"))
        r = cmul(k, x, y)
        store_cx(k, Cx(r.re, k.neg(r.im)), "a", e)
    return k.text()


def blu_post(p, t):
    """x[base(t) + i * inner] = conj?(chirp[i] * conj(a[t * m + i]) / m) for i < n"""
    k = Kernel("%sblu_post" % p, [
        ("n", "i32"), ("m", "i32"), ("inner", "i32"), ("ntr", "i32"), ("sgn", t), ("scale", t),
        ("a", buf(t)), ("chirp", buf(t)), ("x", buf(t))])
    total = k.mul("ntr", "n")
    with k.grid_loop(total) as e:
        tr = k.divu(e, "n")
        i = k.remu(e, "n")
        av = load_cx(k, "a", k.add(k.mul(tr, "m"), i))
        av = Cx(k.mul(av.re, "scale"), k.mul(k.neg(av.im), "scale"))
        c = load_cx(k, "chirp", i)
        r = cmul(k, av, c)
        base = k.add(k.mul(k.mul(k.divu(tr, "inner"), "n"), "inner"), k.remu(tr, "inner"))
        store_cx(k, Cx(r.re, sg(k, r.im)), "x", k.add(base, k.mul(i, "inner")))
    return k.text()


SMEM_MAX = {"c": 2048, "z": 1024}
# the in-place kernel (twice the length in the same 32 KB): f64 only (for f32 the multi-pass path is faster)
SMEM_IP_MAX = {"z": 2048}


def smem(p, t):
    """{p}fft_smem: whole transforms of length n <= SMEM_MAX in threadgroup memory, one workgroup per transform
    (block t of the grid, then t + grid ...). The passes' radices are packed 5 bits each, pass q in
    rad[q / 6] >> 5 (q % 6); the passes are radix_pass's, between two halves of the workgroup buffer, with a barrier
    after each. x is read once (conjugated by sgn) and y written once."""
    nmax = SMEM_MAX[p]
    k = Kernel("%sfft_smem" % p, [
        ("n", "i32"), ("inner", "i32"), ("ntr", "i32"), ("sgn", t), ("npass", "i32"), ("rad0", "i32"),
        ("rad1", "i32"), ("x", buf(t)), ("y", buf(t)), ("tw", buf(t))],
        workgroup=[("sm", "memref<%dx%s, 3>" % (4 * nmax, t))])
    k.ids()
    tid = k.from_index(k.tid)
    bdim = k.from_index(k.bdim)
    bid = k.from_index(k.bid)
    gdim = k.from_index(k.gdim)
    half = 2 * nmax
    with k.for_(bid, "ntr", gdim) as tr:
        base = k.add(k.mul(k.mul(k.divu(tr, "inner"), "n"), "inner"), k.remu(tr, "inner"))
        with k.for_(tid, "n", bdim) as i:
            c = load_cx(k, "x", k.add(base, k.mul(i, "inner")))
            store_cx(k, Cx(c.re, sg(k, c.im)), "sm", i)
        k.barrier()
        zero = k.const(0, "i32")
        with k.for_(0, "npass", 1, [k.const(1, "i32"), zero, k.const(half, "i32")]) as (q, (ns, so, do)):
            word = k.select(k.cmpi("ult", q, 6), "rad0", "rad1")
            sh = k.mul(k.remu(q, 6), 5)
            R = k.band(k.shru(word, sh), 31)
            nr = k.divu("n", R)
            nsr = k.mul(ns, R)
            step = k.divu("n", nsr)
            with k.for_(tid, nr, bdim) as j:
                kk = k.remu(j, ns)
                dst0 = k.add(k.mul(k.divu(j, ns), nsr), kk)
                for Rc in RADICES:
                    with k.if_(k.cmpi("eq", R, Rc)):
                        v = []
                        for r in range(Rc):
                            src_i = k.add(j, k.mul(nr, r)) if r else j
                            x = Cx(k.load("sm", k.add(so, k.mul(src_i, 2))),
                                   k.load("sm", k.add(so, k.add(k.mul(src_i, 2), 1))))
                            if r:
                                w_ = load_cx(k, "tw", k.mul(k.mul(kk, step), r))
                                x = cmul(k, x, w_)
                            v.append(x)
                        out = dft(k, v, Rc, t)
                        for s_ in range(Rc):
                            di = k.add(dst0, k.mul(ns, s_)) if s_ else dst0
                            k.store(out[s_].re, "sm", k.add(do, k.mul(di, 2)))
                            k.store(out[s_].im, "sm", k.add(do, k.add(k.mul(di, 2), 1)))
                        k.yield_()
            k.barrier()
            k.yield_(nsr, do, so)
        fin = k._last_for.results[1]
        with k.for_(tid, "n", bdim) as i:
            re = k.load("sm", k.add(fin, k.mul(i, 2)))
            im = k.load("sm", k.add(fin, k.add(k.mul(i, 2), 1)))
            store_cx(k, Cx(re, sg(k, im)), "y", k.add(base, k.mul(i, "inner")))
        # the buffer is reused by the next transform of this workgroup
        k.barrier()
    return k.text()


def smem_grouped(p, t):
    """{p}fft_smemg: {p}fft_smem for strided axes, g = 2^lg neighbouring transforms per workgroup (g n <=
    SMEM_MAX; g divides inner), so that each row's g elements are read and written together: element or butterfly
    e of the workgroup belongs to transform e % g, whose buffer starts at its index times n; transforms t g .. t g +
    g - 1 for block t of the grid, then t + grid ... (A separate kernel: the extra indexing costs the contiguous
    case about 5%.)"""
    nmax = SMEM_MAX[p]
    k = Kernel("%sfft_smemg" % p, [
        ("n", "i32"), ("inner", "i32"), ("ntr", "i32"), ("lg", "i32"), ("sgn", t), ("npass", "i32"), ("rad0", "i32"),
        ("rad1", "i32"), ("x", buf(t)), ("y", buf(t)), ("tw", buf(t))],
        workgroup=[("sm", "memref<%dx%s, 3>" % (4 * nmax, t))])
    k.ids()
    tid = k.from_index(k.tid)
    bdim = k.from_index(k.bdim)
    bid = k.from_index(k.bid)
    gdim = k.from_index(k.gdim)
    half = 2 * nmax
    g = k.shl(k.const(1, "i32"), "lg")
    gmask = k.sub(g, 1)
    gn = k.shl("n", "lg")

    def where(tr0, e):
        """element e of the group's g transforms (gg = e % g fastest): its buffer index and its global index"""
        gg = k.band(e, gmask)
        i = k.shru(e, "lg")
        tr = k.add(tr0, gg)
        base = k.add(k.mul(k.mul(k.divu(tr, "inner"), "n"), "inner"), k.remu(tr, "inner"))
        return k.add(k.mul(gg, "n"), i), k.add(base, k.mul(i, "inner"))

    with k.for_(k.shl(bid, "lg"), "ntr", k.shl(gdim, "lg")) as tr0:
        with k.for_(tid, gn, bdim) as e:
            si, gi = where(tr0, e)
            c = load_cx(k, "x", gi)
            store_cx(k, Cx(c.re, sg(k, c.im)), "sm", si)
        k.barrier()
        zero = k.const(0, "i32")
        with k.for_(0, "npass", 1, [k.const(1, "i32"), zero, k.const(half, "i32")]) as (q, (ns, so, do)):
            word = k.select(k.cmpi("ult", q, 6), "rad0", "rad1")
            sh = k.mul(k.remu(q, 6), 5)
            R = k.band(k.shru(word, sh), 31)
            nr = k.divu("n", R)
            nsr = k.mul(ns, R)
            step = k.divu("n", nsr)
            with k.for_(tid, k.shl(nr, "lg"), bdim) as jg:
                j = k.shru(jg, "lg")
                off = k.mul(k.band(jg, gmask), "n")
                kk = k.remu(j, ns)
                dst0 = k.add(k.add(k.mul(k.divu(j, ns), nsr), kk), off)
                src0 = k.add(j, off)
                for Rc in RADICES:
                    with k.if_(k.cmpi("eq", R, Rc)):
                        v = []
                        for r in range(Rc):
                            src_i = k.add(src0, k.mul(nr, r)) if r else src0
                            x = Cx(k.load("sm", k.add(so, k.mul(src_i, 2))),
                                   k.load("sm", k.add(so, k.add(k.mul(src_i, 2), 1))))
                            if r:
                                w_ = load_cx(k, "tw", k.mul(k.mul(kk, step), r))
                                x = cmul(k, x, w_)
                            v.append(x)
                        out = dft(k, v, Rc, t)
                        for s_ in range(Rc):
                            di = k.add(dst0, k.mul(ns, s_)) if s_ else dst0
                            k.store(out[s_].re, "sm", k.add(do, k.mul(di, 2)))
                            k.store(out[s_].im, "sm", k.add(do, k.add(k.mul(di, 2), 1)))
                        k.yield_()
            k.barrier()
            k.yield_(nsr, do, so)
        fin = k._last_for.results[1]
        with k.for_(tid, gn, bdim) as e:
            si, gi = where(tr0, e)
            re = k.load("sm", k.add(fin, k.mul(si, 2)))
            im = k.load("sm", k.add(fin, k.add(k.mul(si, 2), 1)))
            store_cx(k, Cx(re, sg(k, im)), "y", gi)
        # the buffer is reused by the next transforms of this workgroup
        k.barrier()
    return k.text()


def smem_ip(p, t):
    """{p}fft_smem_ip: whole transforms of length n <= SMEM_IP_MAX in threadgroup memory (one buffer of n), one
    workgroup per transform (block t of the grid, then t + grid ...). In-place mixed-radix decimation in frequency
    (Gentleman-Sande): pass q of radix R on sub-transforms of length L (L = n / the radices before it, s = L / R)
    takes x[b L + j + s r], r < R, to x[b L + j + s o] = w_L^(j o) sum_r x[...] w_R^(r o): each butterfly writes
    where it read, so a pass needs no second buffer and only one barrier. The result is in digit-reversed order:
    frequency k = o_1 + R_1 (o_2 + R_2 (...)) is at o_1 n / R_1 + o_2 n / (R_1 R_2) + ..., which the final store
    undoes. The radices are packed 5 bits each, pass q in rad[q / 6] >> 5 (q % 6). x is read once (conjugated by
    sgn) and y written once. rev[k]: where frequency k ends."""
    nmax = SMEM_IP_MAX[p]
    k = Kernel("%sfft_smem_ip" % p, [
        ("n", "i32"), ("inner", "i32"), ("ntr", "i32"), ("sgn", t), ("npass", "i32"), ("rad0", "i32"),
        ("rad1", "i32"), ("x", buf(t)), ("y", buf(t)), ("tw", buf(t)), ("rev", buf("i32"))],
        workgroup=[("sm", "memref<%dx%s, 3>" % (2 * nmax, t))])
    k.ids()
    tid = k.from_index(k.tid)
    bdim = k.from_index(k.bdim)
    bid = k.from_index(k.bid)
    gdim = k.from_index(k.gdim)

    def radix(q):
        word = k.select(k.cmpi("ult", q, 6), "rad0", "rad1")
        return k.band(k.shru(word, k.mul(k.remu(q, 6), 5)), 31)

    with k.for_(bid, "ntr", gdim) as tr:
        base = k.add(k.mul(k.mul(k.divu(tr, "inner"), "n"), "inner"), k.remu(tr, "inner"))
        with k.for_(tid, "n", bdim) as i:
            c = load_cx(k, "x", k.add(base, k.mul(i, "inner")))
            store_cx(k, Cx(c.re, sg(k, c.im)), "sm", i)
        k.barrier()
        with k.for_(0, "npass", 1, [k.const(1, "i32"), "n"]) as (q, (tws, L)):
            # tws = n / L: w_L^e = tw[e tws]
            R = radix(q)
            sub = k.divu(L, R)
            with k.for_(tid, k.divu("n", R), bdim) as bt:
                j = k.remu(bt, sub)
                b0 = k.add(k.mul(k.divu(bt, sub), L), j)
                for Rc in RADICES:
                    with k.if_(k.cmpi("eq", R, Rc)):
                        idx = [k.add(b0, k.mul(sub, r)) if r else b0 for r in range(Rc)]
                        # the twiddles first (device loads: their latency under the butterfly)
                        jt = k.mul(j, tws)
                        w = [None] + [load_cx(k, "tw", k.mul(jt, o)) for o in range(1, Rc)]
                        v = [load_cx(k, "sm", ix) for ix in idx]
                        out = dft(k, v, Rc, t)
                        for o in range(Rc):
                            store_cx(k, out[o] if o == 0 else cmul(k, out[o], w[o]), "sm", idx[o])
                        k.yield_()
            k.barrier()
            k.yield_(k.mul(tws, R), sub)
        # frequency kq is at rev[kq], its digit reversal (a table from the host)
        with k.for_(tid, "n", bdim) as kq:
            c = load_cx(k, "sm", k.load("rev", kq))
            store_cx(k, Cx(c.re, sg(k, c.im)), "y", k.add(base, k.mul(kq, "inner")))
        # the buffer is reused by the next transform of this workgroup
        k.barrier()
    return k.text()


def rpost(p, t):
    """R2C by a half-length transform: Z (rows x h) is the FFT of z_j = x_2j + i x_2j+1; y (rows x (h + 1)) gets
    X_k = E_k + w^k O_k, E_k = (Z_k + conj Z_(h-k)) / 2, O_k = -i (Z_k - conj Z_(h-k)) / 2 (indices mod h),
    w^k = tw[k] = exp(-2 pi i k / 2h)"""
    k = Kernel("%sfft_rpost" % p, [("h", "i32"), ("rows", "i32"), ("x", buf(t)), ("y", buf(t)), ("tw", buf(t))])
    h1 = k.add("h", 1)
    half = k.const(0.5, t)
    with k.grid_loop(k.mul("rows", h1)) as e:
        r = k.divu(e, h1)
        kk = k.remu(e, h1)
        base = k.mul(r, "h")
        a = load_cx(k, "x", k.add(base, k.remu(kk, "h")))
        bm = load_cx(k, "x", k.add(base, k.remu(k.sub("h", kk), "h")))
        # E = (a + conj b) / 2, O = -i (a - conj b) / 2 = ((a.im + b.im), -(a.re - b.re)) / 2
        E = Cx(k.mul(k.add(a.re, bm.re), half), k.mul(k.sub(a.im, bm.im), half))
        O = Cx(k.mul(k.add(a.im, bm.im), half), k.mul(k.sub(bm.re, a.re), half))
        w = load_cx(k, "tw", kk)
        store_cx(k, cadd(k, E, cmul(k, w, O)), "y", e)
    return k.text()


def rpre(p, t):
    """C2R by a half-length transform: from X (rows x (h + 1), Hermitian halves after the other axes' inverse
    transforms) Z_k = (A + B) + i (A - B) conj(w^k) for k < h, A = X_k, B = conj X_(h-k) (k = 0: the real parts of
    X_0 and X_h), whose unnormalized inverse of length h is 2h (x_2j + i x_2j+1)"""
    k = Kernel("%sfft_rpre" % p, [("h", "i32"), ("rows", "i32"), ("x", buf(t)), ("y", buf(t)), ("tw", buf(t))])
    h1 = k.add("h", 1)
    zero = k.const(0.0, t)
    with k.grid_loop(k.mul("rows", "h")) as e:
        r = k.divu(e, "h")
        kk = k.remu(e, "h")
        base = k.mul(r, h1)
        a = load_cx(k, "x", k.add(base, kk))
        b = load_cx(k, "x", k.add(base, k.sub("h", kk)))
        k0 = k.cmpi("eq", kk, 0)
        A = Cx(a.re, k.select(k0, zero, a.im))
        B = Cx(b.re, k.select(k0, zero, k.neg(b.im)))
        E = cadd(k, A, B)
        D = Cx(k.sub(A.re, B.re), k.sub(A.im, B.im))
        w = load_cx(k, "tw", kk)
        O = cmul(k, D, Cx(w.re, k.neg(w.im)))
        # E + i O
        store_cx(k, Cx(k.sub(E.re, O.im), k.add(E.im, O.re)), "y", e)
    return k.text()


def twt(p, t):
    """{p}fft_twt: the middle step of a four-step transform of length n = n1 n2 (src/fft.rs Axis::Four). x holds
    the n1-point transforms along j1 of element j1 n2 + j2 at k1 n2 + j2; y gets them times w_n^(k1 j2) (conjugate
    for sgn < 0) at j2 n1 + k1, where the n2-point transforms along j2 (inner n1) leave frequency k1 + n1 k2 in
    natural order. Element i of a block of `inner` (the axis's stride) at index * inner + i; total elements."""
    k = Kernel("%sfft_twt" % p, [
        ("n1", "i32"), ("n2", "i32"), ("inner", "i32"), ("total", "i32"), ("sgn", t),
        ("x", buf(t)), ("y", buf(t)), ("tw", buf(t))])
    n = k.mul("n1", "n2")
    with k.grid_loop("total") as e:
        i = k.remu(e, "inner")
        q = k.divu(e, "inner")
        r = k.remu(q, n)
        b = k.divu(q, n)
        k1 = k.divu(r, "n2")
        j2 = k.remu(r, "n2")
        w = load_cx(k, "tw", k.mul(k1, j2))
        v = cmul(k, load_cx(k, "x", e), Cx(w.re, sg(k, w.im)))
        store_cx(k, v, "y", k.add(k.mul(k.add(k.mul(b, n), k.add(k.mul(j2, "n1"), k1)), "inner"), i))
    return k.text()


def main():
    funcs = []
    for p, t in TYPES.items():
        for R in RADICES:
            funcs.append(radix_pass(p, t, R))
        for f in (gather, scatter, blu_pre, blu_mul, blu_post, smem, smem_grouped, rpost, rpre, twt):
            funcs.append(f(p, t))
        if p in SMEM_IP_MAX:
            funcs.append(smem_ip(p, t))
    print(module("zluda_fft", funcs))


main()
