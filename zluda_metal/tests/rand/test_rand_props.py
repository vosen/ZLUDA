#!/usr/bin/env python3
"""ZLUDA's cuRAND host API (src/rand.rs: MLIR kernels on the AGX backend): property checks, from the dreamy-clarke
line (test_rand.py has the bit-exact Philox checks).

The streams are our own (Philox4x32-10 for every pseudo-random type, Sobol with our own direction numbers), so the
checks are properties rather than reference values: ranges ((0, 1] for uniforms), moments against the
distribution's (within 6 standard errors), a chi-square test of uniformity, reproducibility for a seed, that an
offset continues the stream exactly (one call of 2n = two calls of n), that types and seeds give different streams,
the Sobol (0, m, 1)-net property of each dimension, host generators, and the documented argument errors.

  test_rand_props.py [--lib LIB] [-k SUBSTR] [-v]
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

c_void_p, c_size_t, c_uint64, c_float, c_double = (ctypes.c_void_p, ctypes.c_size_t, ctypes.c_uint64, ctypes.c_float,
                                                   ctypes.c_double)
PSEUDO = {"default": 100, "xorwow": 101, "mrg32k3a": 121, "mtgp32": 141, "mt19937": 142, "philox": 161}
SOBOL32, SCRAMBLED_SOBOL32, SOBOL64, SCRAMBLED_SOBOL64 = 201, 202, 203, 204
CASES = []


def case(f):
    CASES.append(f)
    return f


class Rand:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = l = self.cu.l
        for f, extra in (("curandGenerate", []), ("curandGenerateLongLong", []), ("curandGenerateUniform", []),
                         ("curandGenerateUniformDouble", []), ("curandGenerateNormal", [c_float, c_float]),
                         ("curandGenerateNormalDouble", [c_double, c_double]),
                         ("curandGenerateLogNormal", [c_float, c_float]),
                         ("curandGenerateLogNormalDouble", [c_double, c_double]),
                         ("curandGeneratePoisson", [c_double])):
            getattr(l, f).argtypes = [c_void_p, c_uint64, c_size_t] + extra
        l.curandGeneratePoissonMethod.argtypes = [c_void_p, c_uint64, c_size_t, c_double, ctypes.c_int]
        l.curandGenerateBinomial.argtypes = [c_void_p, c_uint64, c_size_t, ctypes.c_uint, c_double]
        l.curandGenerateBinomialMethod.argtypes = [c_void_p, c_uint64, c_size_t, ctypes.c_uint, c_double,
                                                   ctypes.c_int]
        l.curandSetPseudoRandomGeneratorSeed.argtypes = [c_void_p, c_uint64]
        l.curandSetGeneratorOffset.argtypes = [c_void_p, c_uint64]
        l.curandSetQuasiRandomGeneratorDimensions.argtypes = [c_void_p, ctypes.c_uint]
        l.curandDestroyGenerator.argtypes = [c_void_p]

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def gen(self, ty, seed=None, host=False):
        g = c_void_p()
        f = self.l.curandCreateGeneratorHost if host else self.l.curandCreateGenerator
        self.ok(f(ctypes.byref(g), ty), "curandCreateGenerator")
        if seed is not None:
            self.ok(self.l.curandSetPseudoRandomGeneratorSeed(g, seed), "seed")
        return g

    def run(self, g, fn, dtype, n, *extra):
        p = self.cu.alloc(bytes(n * np.dtype(dtype).itemsize))
        self.ok(getattr(self.l, fn)(g, p, n, *extra), fn)
        return np.frombuffer(self.cu.read(p, n * np.dtype(dtype).itemsize), dtype=dtype).copy()


def moments(x, mean, var, what, mu4=None):
    """mu4: the fourth central moment, when the tails are heavier than a normal's (3 var^2)"""
    n = len(x)
    m = float(np.mean(x))
    v = float(np.var(x))
    se = math.sqrt(var / n)
    assert abs(m - mean) < 6 * se + 1e-12, "%s: mean %g, expected %g (se %g)" % (what, m, mean, se)
    # the sample variance's standard error is sqrt((mu4 - var^2) / n)
    vse = math.sqrt(((3 * var * var) if mu4 is None else mu4) - var * var) / math.sqrt(n)
    assert abs(v - var) < 6 * vse + 1e-12, "%s: variance %g, expected %g (se %g)" % (what, v, var, vse)


def chi2_uniform(x, bins=64):
    h, _ = np.histogram(x, bins=bins, range=(0.0, 1.0))
    e = len(x) / bins
    chi = float(np.sum((h - e) ** 2 / e))
    # chi-square with 63 degrees of freedom: mean 63, sd ~11.2; 6 sd
    assert chi < bins - 1 + 6 * math.sqrt(2 * (bins - 1)), "chi-square %g" % chi


@case
def uniform(r):
    for name, ty in PSEUDO.items():
        g = r.gen(ty, 1234)
        x = r.run(g, "curandGenerateUniform", np.float32, 1 << 16)
        assert x.min() > 0.0 and x.max() <= 1.0, name
        moments(x, 0.5, 1 / 12, name)
        chi2_uniform(x)
        d = r.run(g, "curandGenerateUniformDouble", np.float64, 1 << 14)
        assert d.min() > 0.0 and d.max() <= 1.0
        moments(d, 0.5, 1 / 12, name + " double")
        r.l.curandDestroyGenerator(g)


@case
def raw_bits(r):
    g = r.gen(PSEUDO["philox"], 99)
    x = r.run(g, "curandGenerate", np.uint32, 1 << 16)
    # every bit is set about half the time
    for b in range(32):
        frac = float(np.mean((x >> b) & 1))
        assert abs(frac - 0.5) < 6 * math.sqrt(0.25 / len(x)), "bit %d: %g" % (b, frac)
    assert len(np.unique(x)) > len(x) - 4
    r.l.curandDestroyGenerator(g)


@case
def reproducible_and_offsets(r):
    g = r.gen(PSEUDO["default"], 42)
    a = r.run(g, "curandGenerate", np.uint32, 1000)
    g2 = r.gen(PSEUDO["default"], 42)
    b1 = r.run(g2, "curandGenerate", np.uint32, 400)
    b2 = r.run(g2, "curandGenerate", np.uint32, 600)
    assert np.array_equal(a, np.concatenate([b1, b2])), "the stream continues across calls"
    g3 = r.gen(PSEUDO["default"], 42)
    r.ok(r.l.curandSetGeneratorOffset(g3, 400), "offset")
    c = r.run(g3, "curandGenerate", np.uint32, 600)
    assert np.array_equal(c, a[400:]), "the offset skips words"
    g4 = r.gen(PSEUDO["default"], 43)
    assert not np.array_equal(r.run(g4, "curandGenerate", np.uint32, 1000), a), "seeds differ"
    g5 = r.gen(PSEUDO["mrg32k3a"], 42)
    assert not np.array_equal(r.run(g5, "curandGenerate", np.uint32, 1000), a), "types differ"
    # re-seeding restarts the stream
    r.ok(r.l.curandSetPseudoRandomGeneratorSeed(g, 42), "seed")
    assert np.array_equal(r.run(g, "curandGenerate", np.uint32, 1000), a)
    for x in (g, g2, g3, g4, g5):
        r.l.curandDestroyGenerator(x)


@case
def normal(r):
    g = r.gen(PSEUDO["philox"], 5)
    x = r.run(g, "curandGenerateNormal", np.float32, 1 << 16, c_float(2.0), c_float(3.0))
    moments(x, 2.0, 9.0, "normal")
    # tails: about 0.27% beyond 3 sigma
    frac = float(np.mean(np.abs(x - 2.0) > 9.0))
    assert abs(frac - 0.0027) < 0.0012, frac
    d = r.run(g, "curandGenerateNormalDouble", np.float64, 1 << 14, c_double(-1.0), c_double(0.5))
    moments(d, -1.0, 0.25, "normal double")
    ln = r.run(g, "curandGenerateLogNormal", np.float32, 1 << 16, c_float(0.0), c_float(0.5))
    moments(np.log(ln), 0.0, 0.25, "log-normal")
    assert ln.min() > 0
    lnd = r.run(g, "curandGenerateLogNormalDouble", np.float64, 1 << 12, c_double(1.0), c_double(0.25))
    moments(np.log(lnd), 1.0, 0.0625, "log-normal double")
    # odd counts are refused for pseudo-random normals
    p = r.cu.alloc(bytes(16))
    assert r.l.curandGenerateNormal(g, p, 3, c_float(0), c_float(1)) == 105
    r.l.curandDestroyGenerator(g)


@case
def poisson(r):
    g = r.gen(PSEUDO["xorwow"], 77)
    for lam in (0.3, 4.0, 11.5, 12.0, 30.0, 1000.0, 1e5):
        x = r.run(g, "curandGeneratePoisson", np.uint32, 1 << 14, c_double(lam)).astype(np.float64)
        moments(x, lam, lam, "poisson %g" % lam, mu4=lam * (1 + 3 * lam))
        if lam < 20:
            # the frequency of 0 against exp(-lambda)
            p0 = math.exp(-lam)
            f0 = float(np.mean(x == 0))
            assert abs(f0 - p0) < 6 * math.sqrt(p0 * (1 - p0) / len(x)) + 1e-4, (lam, f0, p0)
    p = r.cu.alloc(bytes(16))
    assert r.l.curandGeneratePoisson(g, p, 4, c_double(-1.0)) == 104
    r.l.curandDestroyGenerator(g)


@case
def host_generator(r):
    g = r.gen(PSEUDO["philox"], 7, host=True)
    buf = (ctypes.c_float * 4096)()
    r.ok(r.l.curandGenerateUniform(g, ctypes.addressof(buf), 4096), "host uniform")
    x = np.frombuffer(buf, dtype=np.float32)
    gd = r.gen(PSEUDO["philox"], 7)
    y = r.run(gd, "curandGenerateUniform", np.float32, 4096)
    assert np.array_equal(x, y), "host and device generators give the same stream"
    r.l.curandDestroyGenerator(g)
    r.l.curandDestroyGenerator(gd)


@case
def sobol(r):
    for ty in (SOBOL32, SCRAMBLED_SOBOL32):
        g = r.gen(ty)
        dims = 5
        r.ok(r.l.curandSetQuasiRandomGeneratorDimensions(g, dims), "dims")
        m = 8
        n = (1 << m) * dims
        x = r.run(g, "curandGenerateUniform", np.float32, n).reshape(dims, 1 << m)
        assert x.min() > 0 and x.max() < 1
        for d in range(dims):
            cells = np.floor(x[d] * (1 << m)).astype(int)
            assert len(np.unique(cells)) == 1 << m, "dimension %d is not a (0, m, 1)-net" % d
        # 2-D projections of dimensions 0 and 1: one point per 16 x 16 cell
        if ty == SOBOL32:
            c2 = np.floor(x[0] * 16).astype(int) * 16 + np.floor(x[1] * 16).astype(int)
            assert len(np.unique(c2)) == 256
        # a count that is not a multiple of the dimensions is refused
        p = r.cu.alloc(bytes(64))
        assert r.l.curandGenerateUniform(g, p, 7) == 105
        # normals: the quantiles of the uniforms
        y = r.run(g, "curandGenerateNormal", np.float32, 819 * dims, c_float(0.0), c_float(1.0))
        assert abs(float(np.mean(y))) < 0.05 and abs(float(np.std(y)) - 1.0) < 0.05
        r.l.curandDestroyGenerator(g)
    g = r.gen(SOBOL32)
    raw = r.run(g, "curandGenerate", np.uint32, 8)
    # dimension 0 is the van der Corput sequence in Gray code order
    assert list(raw[:4]) == [0, 1 << 31, 3 << 30, 1 << 30], list(raw[:4])
    r.l.curandDestroyGenerator(g)
    for ty in (SOBOL64, SCRAMBLED_SOBOL64):
        g = r.gen(ty)
        r.ok(r.l.curandSetQuasiRandomGeneratorDimensions(g, 3), "dims")
        x = r.run(g, "curandGenerateLongLong", np.uint64, 3 * 64).reshape(3, 64)
        for d in range(3):  # (every dimension of the unscrambled sequence starts at 0)
            assert len(np.unique(x[d])) == 64, "dimension %d repeats a point" % d
            assert len(np.unique(x[d] >> np.uint64(58))) == 64, "dimension %d is not a (0, 6, 1)-net" % d
        u = r.run(g, "curandGenerateUniformDouble", np.float64, 3 * 1024)
        assert u.min() > 0 and u.max() < 1
        p = r.cu.alloc(bytes(64))
        assert r.l.curandGenerate(g, p, 3) == 103  # 64-bit quasi needs GenerateLongLong
        r.l.curandDestroyGenerator(g)


@case
def errors(r):
    g = c_void_p()
    assert r.l.curandCreateGenerator(ctypes.byref(g), 999) == 103
    g = r.gen(SOBOL32)
    assert r.l.curandSetPseudoRandomGeneratorSeed(g, 1) == 103
    assert r.l.curandSetQuasiRandomGeneratorDimensions(g, 0) == 104
    assert r.l.curandSetQuasiRandomGeneratorDimensions(g, 20001) == 104
    r.l.curandDestroyGenerator(g)
    g = r.gen(100)
    p = r.cu.alloc(bytes(64))
    assert r.l.curandGenerateLongLong(g, p, 4) == 103
    v = ctypes.c_int()
    r.ok(r.l.curandGetVersion(ctypes.byref(v)), "version")
    assert v.value >= 10000
    r.l.curandDestroyGenerator(g)


@case
def generator_settings(r):
    """ordering, GenerateSeeds, streams and properties: accepted where cuRAND accepts them, and none changes the
    numbers of a seeded generator"""
    r.l.curandSetGeneratorOrdering.argtypes = [c_void_p, ctypes.c_int]
    r.l.curandSetStream.argtypes = [c_void_p, c_void_p]
    r.l.curandGenerateSeeds.argtypes = [c_void_p]
    want = r.run(r.gen(100, seed=1234), "curandGenerate", np.uint32, 1000)
    for order in (100, 101, 102, 103, 104):
        g = r.gen(100, seed=1234)
        r.ok(r.l.curandSetGeneratorOrdering(g, order), "ordering %d" % order)
        r.ok(r.l.curandGenerateSeeds(g), "GenerateSeeds")
        r.ok(r.l.curandSetStream(g, None), "SetStream")
        assert np.array_equal(r.run(g, "curandGenerate", np.uint32, 1000), want), order
        r.l.curandDestroyGenerator(g)
    g = r.gen(100)
    for bad in (99, 105, 201):
        assert r.l.curandSetGeneratorOrdering(g, bad) == 104, bad
    r.l.curandDestroyGenerator(g)
    g = r.gen(SOBOL32)
    r.ok(r.l.curandSetGeneratorOrdering(g, 201), "quasi ordering")
    assert r.l.curandSetGeneratorOrdering(g, 101) == 104
    r.ok(r.l.curandGenerateSeeds(g), "GenerateSeeds (quasi)")
    r.l.curandDestroyGenerator(g)
    assert r.l.curandGenerateSeeds(None) != 0
    v = ctypes.c_int()
    got = []
    for ty in (0, 1, 2):
        r.ok(r.l.curandGetProperty(ty, ctypes.byref(v)), "GetProperty")
        got.append(v.value)
    ver = ctypes.c_int()
    r.ok(r.l.curandGetVersion(ctypes.byref(ver)), "version")
    # the version number is major * 1000 + minor * 100 + patch
    assert ver.value == got[0] * 1000 + got[1] * 100 + got[2], (ver.value, got)
    assert r.l.curandGetProperty(3, ctypes.byref(v)) != 0


@case
def stream_continuation_all_kinds(r):
    """every distribution continues its stream across calls (one call of a + b = calls of a and b), including
    odd counts (normals come in Box-Muller pairs; cuRAND needs an even count for them) and 64-bit values"""
    cases = (("curandGenerateUniform", np.float32, ()), ("curandGenerateUniformDouble", np.float64, ()),
             ("curandGenerateNormal", np.float32, (c_float(0.0), c_float(1.0))),
             ("curandGenerateNormalDouble", np.float64, (c_double(1.0), c_double(2.0))),
             ("curandGenerateLogNormal", np.float32, (c_float(0.0), c_float(0.5))),
             ("curandGeneratePoisson", np.uint32, (c_double(30.0),)))
    for fn, dt, extra in cases:
        even = fn.startswith(("curandGenerateNormal", "curandGenerateLogNormal"))
        a, b = (300, 500) if even else (301, 499)
        g = r.gen(PSEUDO["philox"], 77)
        whole = r.run(g, fn, dt, a + b, *extra)
        g2 = r.gen(PSEUDO["philox"], 77)
        parts = np.concatenate([r.run(g2, fn, dt, a, *extra), r.run(g2, fn, dt, b, *extra)])
        assert np.array_equal(whole, parts), "%s does not continue its stream" % fn
        r.l.curandDestroyGenerator(g)
        r.l.curandDestroyGenerator(g2)


@case
def poisson_lambdas(r):
    """the mean and variance at both sides of the method switch (inversion below 12, PTRS above), tiny and large
    lambdas, and the probabilities of 0 and 1 for a small lambda"""
    g = r.gen(PSEUDO["philox"], 3)
    for lam in (1e-3, 0.5, 11.9, 12.0, 12.1, 250.0, 1e5):
        x = r.run(g, "curandGeneratePoisson", np.uint32, 1 << 15, c_double(lam)).astype(np.float64)
        moments(x, lam, lam, "poisson %g" % lam, mu4=lam * (1 + 3 * lam))
    x = r.run(g, "curandGeneratePoisson", np.uint32, 1 << 15, c_double(0.7))
    for kk in (0, 1, 2):
        want = math.exp(-0.7) * 0.7 ** kk / math.factorial(kk)
        got = float(np.mean(x == kk))
        assert abs(got - want) < 5 * math.sqrt(want * (1 - want) / len(x)), "P(%d) = %g, expected %g" % (kk, got, want)
    r.l.curandDestroyGenerator(g)


def binom_logpmf(k, n, p):
    """log of the binomial pmf (k an array), by log-gamma"""
    lg = np.vectorize(math.lgamma)
    k = np.asarray(k, dtype=np.float64)
    return lg(n + 1.0) - lg(k + 1.0) - lg(n - k + 1.0) + k * math.log(p) + (n - k) * math.log1p(-p)


def chi_square_binomial(x, n, p, what):
    """a chi-square test of the counts against the pmf, cells with fewer than 20 expected merged into the tails"""
    mean, sd = n * p, math.sqrt(n * p * (1 - p))
    lo, hi = max(0, int(mean - 8 * sd) - 2), min(n, int(mean + 8 * sd) + 2)
    ks = np.arange(lo, hi + 1)
    pm = np.exp(binom_logpmf(ks, n, p))
    exp_c = pm * len(x)
    got = np.array([np.count_nonzero(x == k) for k in ks], dtype=np.float64)
    assert np.all((x >= 0) & (x <= n)), "%s: a value outside [0, n]" % what
    # merge cells from both ends towards the middle until each expects 20
    cells_e, cells_g, ae, ag = [], [], 0.0, 0.0
    for e, g in zip(exp_c, got):
        ae += e
        ag += g
        if ae >= 20:
            cells_e.append(ae)
            cells_g.append(ag)
            ae = ag = 0.0
    cells_e[-1] += ae + len(x) * max(0.0, 1 - pm.sum())
    cells_g[-1] += ag + np.count_nonzero((x < lo) | (x > hi))
    e, g = np.array(cells_e), np.array(cells_g)
    chi2 = float(((g - e) ** 2 / e).sum())
    dof = len(e) - 1
    # a generous bound: dof + 6 sqrt(2 dof)
    assert chi2 < dof + 6 * math.sqrt(2 * dof) + 10, "%s: chi-square %g with %d cells" % (what, chi2, len(e))


@case
def binomial(r):
    """the distribution on both sides of the method switch (n p' = 10, the tabulated CDF below, BTRS above), with
    p above 1/2 (n - x of the mirror), large n, the degenerate cases, host = device, continuation, argument errors"""
    g = r.gen(PSEUDO["philox"], 11)
    N = 1 << 16
    for n, p in ((1, 0.5), (5, 0.3), (40, 0.2), (20, 0.499), (21, 0.5), (100, 0.1), (100, 0.11), (60, 0.9),
                 (1000, 0.37), (10 ** 5, 0.5), (10 ** 6, 0.001), (10 ** 6, 0.02), (4 * 10 ** 7, 0.3),
                 (300, 1e-4), (1 << 31, 1e-8), (3 * 10 ** 9, 0.75)):
        x = r.run(g, "curandGenerateBinomial", np.uint32, N, ctypes.c_uint(n), c_double(p)).astype(np.int64)
        mean, var = n * p, n * p * (1 - p)
        if n > 1:  # (a fair coin's sample variance has no first-order spread: the chi-square covers n = 1)
            moments(x.astype(np.float64), mean, var, "binomial(%d, %g)" % (n, p),
                    mu4=var * (1 + 3 * (n - 2) * p * (1 - p)))
        chi_square_binomial(x, n, p, "binomial(%d, %g)" % (n, p))
    for n, p, want in ((0, 0.3, 0), (17, 0.0, 0), (17, 1.0, 17), ((1 << 32) - 1, 1.0, (1 << 32) - 1)):
        x = r.run(g, "curandGenerateBinomial", np.uint32, 1000, ctypes.c_uint(n), c_double(p))
        assert np.all(x == want), "binomial(%d, %g): %s" % (n, p, np.unique(x))
    # the method is a hint: the same values; bad methods and probabilities are refused
    for n, p in ((30, 0.2), (5000, 0.4)):
        ga, gb = r.gen(PSEUDO["xorwow"], 5), r.gen(PSEUDO["xorwow"], 5)
        a = r.run(ga, "curandGenerateBinomial", np.uint32, 4097, ctypes.c_uint(n), c_double(p))
        b = r.run(gb, "curandGenerateBinomialMethod", np.uint32, 4097, ctypes.c_uint(n), c_double(p), 1)
        assert np.array_equal(a, b)
        # continuation: one call of 4097 + 999 = two calls
        a2 = r.run(ga, "curandGenerateBinomial", np.uint32, 999, ctypes.c_uint(n), c_double(p))
        gc = r.gen(PSEUDO["xorwow"], 5)
        whole = r.run(gc, "curandGenerateBinomial", np.uint32, 4097 + 999, ctypes.c_uint(n), c_double(p))
        assert np.array_equal(whole, np.concatenate([a, a2])), "binomial does not continue its stream"
        # a host generator gives the device's values
        h = r.gen(PSEUDO["xorwow"], 5, host=True)
        buf = (ctypes.c_uint32 * 4097)()
        r.ok(r.l.curandGenerateBinomial(h, ctypes.addressof(buf), 4097, ctypes.c_uint(n), c_double(p)), "host")
        assert np.array_equal(np.frombuffer(buf, dtype=np.uint32), a), "host binomial values differ"
        for q in (ga, gb, gc, h):
            r.l.curandDestroyGenerator(q)
    p = r.cu.alloc(bytes(16))
    assert r.l.curandGenerateBinomial(g, p, 4, ctypes.c_uint(10), c_double(1.5)) == 104
    assert r.l.curandGenerateBinomial(g, p, 4, ctypes.c_uint(10), c_double(-0.1)) == 104
    assert r.l.curandGenerateBinomialMethod(g, p, 4, ctypes.c_uint(10), c_double(0.5), 14) == 104
    assert r.l.curandGeneratePoissonMethod(g, p, 4, c_double(3.0), 99) == 104
    assert r.l.curandGeneratePoissonMethod(g, p, 4, c_double(3.0), 13) == 0
    q = r.gen(SOBOL32)
    assert r.l.curandGenerateBinomial(q, p, 4, ctypes.c_uint(10), c_double(0.5)) == 103
    r.l.curandDestroyGenerator(q)
    r.l.curandDestroyGenerator(g)


@case
def sobol_offset_and_dims(r):
    """a quasi-random offset skips points of every dimension; normals from Sobol points are the quantiles"""
    for ty in (SOBOL32, SCRAMBLED_SOBOL32):
        dims = 3
        g = r.gen(ty)
        r.ok(r.l.curandSetQuasiRandomGeneratorDimensions(g, dims), "dims")
        whole = r.run(g, "curandGenerateUniform", np.float32, 64 * dims).reshape(dims, 64)
        g2 = r.gen(ty)
        r.ok(r.l.curandSetQuasiRandomGeneratorDimensions(g2, dims), "dims")
        r.ok(r.l.curandSetGeneratorOffset(g2, 16), "offset")
        tail = r.run(g2, "curandGenerateUniform", np.float32, 48 * dims).reshape(dims, 48)
        assert np.array_equal(tail, whole[:, 16:]), "offset of %d" % ty
        r.l.curandDestroyGenerator(g)
        r.l.curandDestroyGenerator(g2)
    import scipy.stats
    g = r.gen(SOBOL32)
    u = r.run(g, "curandGenerateUniformDouble", np.float64, 256)
    g2 = r.gen(SOBOL32)
    z = r.run(g2, "curandGenerateNormalDouble", np.float64, 256, c_double(0.0), c_double(1.0))
    assert np.allclose(z, scipy.stats.norm.ppf(u), atol=1e-9), "normals are not the quantiles of the points"
    # f32: every region of the quantile's approximation (4096 points reach u = 2^-12 from either side)
    for ty in (SOBOL32, SCRAMBLED_SOBOL32):
        u = r.run(r.gen(ty), "curandGenerateUniform", np.float32, 4096)
        z = r.run(r.gen(ty), "curandGenerateNormal", np.float32, 4096, c_float(0.0), c_float(1.0))
        want = scipy.stats.norm.ppf(u.astype(np.float64))
        err = np.max(np.abs(z - want) / np.maximum(np.abs(want), 1.0))
        assert err < 2e-6, "f32 normals: quantile error %g" % err


@case
def sobol32_against_directions(r):
    """Sobol 32 points against the definition x(i) = XOR of v[b] over the set bits b of gray(i), with v[b] =
    x(2^(b+1) - 1) read from the generator. The device takes 32 consecutive points of one dimension by Gray-code
    steps and others (groups across dimensions, partial groups) bit by bit: counts per dimension that are not
    multiples of 32, unaligned offsets and calls of odd sizes cover both"""
    dims, nb = 3, 22

    def raw(offset, per):
        g = r.gen(SOBOL32)
        r.ok(r.l.curandSetQuasiRandomGeneratorDimensions(g, dims), "dims")
        if offset:
            r.ok(r.l.curandSetGeneratorOffset(g, offset), "offset")
        x = r.run(g, "curandGenerate", np.uint32, per * dims).reshape(dims, per)
        r.l.curandDestroyGenerator(g)
        return x

    v = np.array([raw((1 << (b + 1)) - 1, 1)[:, 0] for b in range(nb)], np.uint32).T  # v[d, b]

    def want(offset, per):
        i = np.arange(offset, offset + per, dtype=np.uint64)
        gray = i ^ (i >> np.uint64(1))
        out = np.zeros((dims, per), np.uint32)
        for b in range(nb):
            on = ((gray >> np.uint64(b)) & np.uint64(1)).astype(bool)
            out[:, on] ^= v[:, b:b + 1]
        return out

    for offset, per in ((0, 200), (0, 64), (1, 64), (31, 97), (33, 32), (1000, 45), ((1 << 20) + 5, 300),
                        ((1 << 21) - 40, 37)):
        got = raw(offset, per)
        assert np.array_equal(got, want(offset, per)), "offset %d, %d per dimension: %s" % (
            offset, per, np.argwhere(got != want(offset, per))[:4].tolist())
    # one call against two
    g = r.gen(SOBOL32)
    r.ok(r.l.curandSetQuasiRandomGeneratorDimensions(g, dims), "dims")
    a1 = r.run(g, "curandGenerate", np.uint32, 70 * dims).reshape(dims, 70)
    a2 = r.run(g, "curandGenerate", np.uint32, 90 * dims).reshape(dims, 90)
    r.l.curandDestroyGenerator(g)
    assert np.array_equal(np.concatenate([a1, a2], 1), want(0, 160)), "a call continues the sequence"


@case
def sobol_tables(r):
    """curandGetDirectionVectors32 / 64 and curandGetScrambleConstants32 / 64 are the generators' own tables:
    direction b of dimension d is point 2^(b+1) - 1 (Gray code 2^b), a scramble constant is a scrambled point 0"""
    dims, nb = 5, 12
    for bits, ty, sty, sets, fn, dt in ((32, SOBOL32, SCRAMBLED_SOBOL32, (101, 102), "curandGenerate", np.uint32),
                                        (64, SOBOL64, SCRAMBLED_SOBOL64, (103, 104), "curandGenerateLongLong",
                                         np.uint64)):
        word = ctypes.c_uint32 if bits == 32 else ctypes.c_uint64
        for st in sets:
            pv = ctypes.POINTER(word)()
            r.ok(getattr(r.l, "curandGetDirectionVectors%d" % bits)(ctypes.byref(pv), st), "directions")
            table = np.ctypeslib.as_array(pv, shape=(20000 * bits,)).reshape(20000, bits)
            for b in range(nb):
                g = r.gen(ty)
                r.ok(r.l.curandSetQuasiRandomGeneratorDimensions(g, dims), "dims")
                r.ok(r.l.curandSetGeneratorOffset(g, ctypes.c_uint64((1 << (b + 1)) - 1)), "offset")
                x = r.run(g, fn, dt, dims)
                r.l.curandDestroyGenerator(g)
                assert np.array_equal(x, table[:dims, b]), "%d-bit set %d direction %d: %s vs %s" % (
                    bits, st, b, x, table[:dims, b])
        bad = ctypes.POINTER(word)()
        assert getattr(r.l, "curandGetDirectionVectors%d" % bits)(ctypes.byref(bad), 999) != 0, "bad set accepted"
        pc = ctypes.POINTER(word)()
        r.ok(getattr(r.l, "curandGetScrambleConstants%d" % bits)(ctypes.byref(pc)), "scramble constants")
        sc = np.ctypeslib.as_array(pc, shape=(20000,))
        g = r.gen(sty)
        r.ok(r.l.curandSetQuasiRandomGeneratorDimensions(g, dims), "dims")
        x = r.run(g, fn, dt, dims)
        r.l.curandDestroyGenerator(g)
        assert np.array_equal(x, sc[:dims]), "%d-bit scramble constants: %s vs %s" % (bits, x, sc[:dims])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    r = Rand(a.lib)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            c(r)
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
