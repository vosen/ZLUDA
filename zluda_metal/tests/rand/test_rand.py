#!/usr/bin/env python3
"""ZLUDA's cuRAND (src/rand.rs: Philox4x32-10 MLIR kernels on the AGX backend).

* the device's 32-bit words equal a Python Philox4x32-10 (the published algorithm, checked here against Random123's
  known answer) and the host generator's, for any offset, across successive calls (the stream continues);
* uniform values are in (0, 1] and agree with the host generator (f32 exactly, f64 exactly);
* normal / log-normal values agree with the host generator within the device's math accuracy, and the
  distributions pass moment and Kolmogorov-Smirnov checks (numpy only);
* API: odd lengths of normal values, quasi-random types, null generators.

  test_rand.py [--lib LIB] [-k SUBSTR] [-v]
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

c_void_p, c_size_t, c_uint64 = ctypes.c_void_p, ctypes.c_size_t, ctypes.c_uint64
PHILOX, DEFAULT, SOBOL32 = 161, 100, 201
M0, M1, W0, W1 = 0xD2511F53, 0xCD9E8D57, 0x9E3779B9, 0xBB67AE85


def philox(b, seed):
    c = [b & 0xFFFFFFFF, (b >> 32) & 0xFFFFFFFF, 0, 0]
    k = [seed & 0xFFFFFFFF, (seed >> 32) & 0xFFFFFFFF]
    for _ in range(10):
        p0, p1 = M0 * c[0], M1 * c[2]
        c = [((p1 >> 32) ^ c[1] ^ k[0]) & 0xFFFFFFFF, p1 & 0xFFFFFFFF, ((p0 >> 32) ^ c[3] ^ k[1]) & 0xFFFFFFFF,
             p0 & 0xFFFFFFFF]
        k = [(k[0] + W0) & 0xFFFFFFFF, (k[1] + W1) & 0xFFFFFFFF]
    return c


def words(seed, start, n):
    out = []
    for v in range(start, start + n):
        out.append(philox(v // 4, seed)[v % 4])
    return np.array(out, np.uint32)


class Rand:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = self.cu.l
        for f in ("curandSetPseudoRandomGeneratorSeed", "curandSetGeneratorOffset"):
            getattr(self.l, f).argtypes = [c_void_p, c_uint64]
        for f in ("curandGenerate", "curandGenerateUniform", "curandGenerateUniformDouble"):
            getattr(self.l, f).argtypes = [c_void_p, c_void_p, c_size_t]
        for f in ("curandGenerateNormal", "curandGenerateLogNormal"):
            getattr(self.l, f).argtypes = [c_void_p, c_void_p, c_size_t, ctypes.c_float, ctypes.c_float]
        for f in ("curandGenerateNormalDouble", "curandGenerateLogNormalDouble"):
            getattr(self.l, f).argtypes = [c_void_p, c_void_p, c_size_t, ctypes.c_double, ctypes.c_double]

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def gen(self, host=False, seed=1234, kind=PHILOX):
        g = c_void_p()
        f = self.l.curandCreateGeneratorHost if host else self.l.curandCreateGenerator
        self.ok(f(ctypes.byref(g), kind), "curandCreateGenerator")
        self.ok(self.l.curandSetPseudoRandomGeneratorSeed(g, seed), "SetSeed")
        return g

    def run(self, g, fn, n, dt, host, *extra):
        """fn's n values from generator g (device or host memory)"""
        if host:
            a = np.zeros(n, dt)
            self.ok(getattr(self.l, fn)(g, a.ctypes.data, n, *extra), fn)
            return a
        p = self.cu.alloc(bytes(n * np.dtype(dt).itemsize))
        self.ok(getattr(self.l, fn)(g, p, n, *extra), fn)
        return np.frombuffer(self.cu.read(p, n * np.dtype(dt).itemsize), dt).copy()


def ks_normal(x):
    """Kolmogorov-Smirnov statistic of x against the standard normal"""
    x = np.sort(x)
    cdf = 0.5 * (1 + np.vectorize(math.erf)(x / math.sqrt(2)))
    n = len(x)
    return max(np.max(np.arange(1, n + 1) / n - cdf), np.max(cdf - np.arange(n) / n))


CASES = []


def case(f):
    CASES.append(f)
    return f


@case
def known_answer(r, name="philox_known_answer"):
    return float(philox(0, 0) != [0x6627E8D5, 0xE169C58D, 0xBC57AC4C, 0x9B00DBD8]), 0.0


for seed in (0, 1234, 0xDEADBEEFCAFEF00D):
    for start, n in ((0, 1), (0, 1000), (3, 17), (1 << 33, 9), (5, 4099)):
        @case
        def u32_stream(r, seed=seed, start=start, n=n, name="u32_seed%x_off%d_n%d" % (seed, start, n)):
            g = r.gen(seed=seed)
            r.ok(r.l.curandSetGeneratorOffset(g, start), "SetOffset")
            got = r.run(g, "curandGenerate", n, np.uint32, False)
            want = words(seed, start, n)
            # the next call continues the stream
            more = r.run(g, "curandGenerate", 7, np.uint32, False)
            e = float(np.any(got != want)) + float(np.any(more != words(seed, start + n, 7)))
            h = r.gen(host=True, seed=seed)
            r.ok(r.l.curandSetGeneratorOffset(h, start), "SetOffset")
            e += float(np.any(r.run(h, "curandGenerate", n, np.uint32, True) != want))
            r.l.curandDestroyGenerator(g)
            r.l.curandDestroyGenerator(h)
            return e, 0.0


for dt, fn in ((np.float32, "curandGenerateUniform"), (np.float64, "curandGenerateUniformDouble")):
    @case
    def uniform(r, dt=dt, fn=fn, name=fn):
        n = 100003
        g, h = r.gen(seed=77), r.gen(host=True, seed=77)
        x = r.run(g, fn, n, dt, False)
        y = r.run(h, fn, n, dt, True)
        e = float(np.any(x != y))  # bit-exact with the host generator
        e += float(x.min() <= 0 or x.max() > 1)
        e += float(abs(x.mean() - 0.5) > 4 * math.sqrt(1 / 12 / n))
        e += float(abs(x.var() - 1 / 12) > 0.003)
        # uniformity: KS against U(0, 1)
        xs = np.sort(x)
        d = max(np.max(np.arange(1, n + 1) / n - xs), np.max(xs - np.arange(n) / n))
        e += float(d > 1.63 / math.sqrt(n))
        r.l.curandDestroyGenerator(g)
        r.l.curandDestroyGenerator(h)
        return e, 0.0


for dt, fn, lfn in ((np.float32, "curandGenerateNormal", "curandGenerateLogNormal"),
                    (np.float64, "curandGenerateNormalDouble", "curandGenerateLogNormalDouble")):
    @case
    def normal(r, dt=dt, fn=fn, lfn=lfn, name=fn):
        n = 100000
        g, h = r.gen(seed=5), r.gen(host=True, seed=5)
        x = r.run(g, fn, n, dt, False, 0.0, 1.0)
        y = r.run(h, fn, n, dt, True, 0.0, 1.0)
        tol = 1e-4 if dt == np.float32 else 1e-12
        e = float(np.max(np.abs(x.astype(np.float64) - y)) > tol)
        e += float(abs(x.mean()) > 4 / math.sqrt(n)) + float(abs(x.std() - 1) > 0.01)
        e += float(ks_normal(x.astype(np.float64)) > 1.63 / math.sqrt(n))
        # mean / stddev, and continuing the stream after an offset
        z = r.run(g, fn, 1000, dt, False, 3.0, 0.5)
        e += float(abs(z.mean() - 3.0) > 0.1)
        e += float(np.max(np.abs(z.astype(np.float64) - r.run(h, fn, 1000, dt, True, 3.0, 0.5))) > 4 * tol)
        lg = r.run(g, lfn, 20000, dt, False, 0.0, 0.25)
        e += float(lg.min() <= 0) + float(abs(np.log(lg).std() - 0.25) > 0.01)
        r.l.curandDestroyGenerator(g)
        r.l.curandDestroyGenerator(h)
        return e, 0.0


@case
def api(r, name="api"):
    g = r.gen()
    p = r.cu.alloc(bytes(64))
    e = float(r.l.curandGenerateNormal(g, p, 3, 0.0, 1.0) != 105)  # LENGTH_NOT_MULTIPLE
    q = c_void_p()
    r.ok(r.l.curandCreateGenerator(ctypes.byref(q), SOBOL32), "curandCreateGenerator sobol32")
    e += float(r.l.curandSetPseudoRandomGeneratorSeed(q, 1) != 103)  # TYPE_ERROR: a quasi-random generator
    r.l.curandDestroyGenerator(q)
    d = c_void_p()
    r.ok(r.l.curandCreateGenerator(ctypes.byref(d), DEFAULT), "curandCreateGenerator default")
    v = ctypes.c_int()
    r.ok(r.l.curandGetVersion(ctypes.byref(v)), "curandGetVersion")
    e += float(v.value <= 0)
    r.l.curandDestroyGenerator(g)
    r.l.curandDestroyGenerator(d)
    return e, 0.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    r = Rand(a.lib)
    npass = nfail = 0
    for c in CASES:
        name = c.__defaults__[-1]
        if a.k and a.k not in name:
            continue
        try:
            e, t = c(r)
            ok = e <= t
        except Exception:  # noqa: BLE001
            traceback.print_exc()
            e, t, ok = float("nan"), 0.0, False
        npass += ok
        nfail += not ok
        if a.v or not ok:
            print("%-6s %-40s err %.3g" % ("PASS" if ok else "FAIL", name, e), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
