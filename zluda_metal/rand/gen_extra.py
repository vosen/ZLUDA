#!/usr/bin/env python3
"""cuRAND's Poisson and quasi-random (Sobol) kernels, MLIR on mlir/mlirgen.py (ported from the dreamy-clarke line's
rand/gen_kernels.py); rand/gen_kernels.py appends them to its module.

Poisson results draw from their own substreams of the generator's Philox4x32-10 (src/rand.rs's key and counter
layout: counter (o + e low, o + e high, draw + 1, 0x5049), so they never meet the stream's own words, whose third
counter word is 0): inversion of the CDF (the host's table, a binary search) for lambda < 12, otherwise the PTRS
transformed rejection (Hoermann, "The transformed rejection method for generating Poisson random variables", 1993).

Quasi-random: Sobol sequences, point i of dimension d is the xor of direction numbers v[d][k] over the set bits k of
i's Gray code (scrambled: xor a per-dimension constant); results ordered by dimension. Uniform: the point's top
bits plus half a unit (in (0, 1)); normal: the inverse normal CDF (Wichura's AS 241: PPND7 for f32, PPND16 for f64).
"""
import math
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
from mlirgen import Kernel, buf, module  # noqa: E402

M0, M1 = 0xD2511F53, 0xCD9E8D57
W0, W1 = 0x9E3779B9, 0xBB67AE85


def u32c(k, v):
    """an i32 constant of the unsigned value v"""
    v &= 0xFFFFFFFF
    return k.const(v - (1 << 32) if v >= 1 << 31 else v, "i32")


def philox(k, c, key):
    """the four output words of Philox4x32-10"""
    c0, c1, c2, c3 = c
    k0, k1 = key
    for r in range(10):
        lo0, hi0 = k.mului_ext(u32c(k, M0), c0)
        lo1, hi1 = k.mului_ext(u32c(k, M1), c2)
        c0, c1, c2, c3 = (k.bxor(k.bxor(hi1, c1), k0), lo1, k.bxor(k.bxor(hi0, c3), k1), lo0)
        if r < 9:
            k0 = k.add(k0, u32c(k, W0))
            k1 = k.add(k1, u32c(k, W1))
    return [c0, c1, c2, c3]


def split64(k, g):
    """(low, high) i32 words of an i64"""
    lo = k.cast("trunci", g, "i32")
    hi = k.cast("trunci", k.shru(g, k.const(32, "i64")), "i32")
    return lo, hi


def word(k, g):
    """the stream's word at the i64 position g"""
    b = k.shru(g, k.const(2, "i64"))
    lane = k.cast("trunci", k.band(g, k.const(3, "i64")), "i32")
    lo, hi = split64(k, b)
    z = k.const(0, "i32")
    w = philox(k, [lo, hi, z, z], ["k0", "k1"])
    r01 = k.select(k.cmpi("eq", lane, 0), w[0], w[1])
    r23 = k.select(k.cmpi("eq", lane, 2), w[2], w[3])
    return k.select(k.cmpi("ult", lane, 2), r01, r23)


def pos(k, e, mult=1, plus=0):
    """the i64 position off + e * mult + plus"""
    e64 = k.cast("extui", e, "i64")
    if mult != 1:
        e64 = k.mul(e64, k.const(mult, "i64"))
    if plus:
        e64 = k.add(e64, k.const(plus, "i64"))
    return k.add("off", e64)


def unif_f32(k, w):
    """(w >> 8) + 1 times 2^-24: (0, 1]"""
    m = k.add(k.shru(w, 8), 1)
    return k.mul(k.cast("uitofp", m, "f32"), k.const(2.0 ** -24, "f32"))


def unif_f64(k, w0, w1):
    """53 bits of (w0, w1), plus 1, times 2^-53: (0, 1]"""
    a = k.cast("extui", w0, "i64")
    b = k.cast("extui", w1, "i64")
    m = k.bor(k.shl(k.shru(a, k.const(11, "i64")), k.const(32, "i64")), b)
    m = k.add(m, k.const(1, "i64"))
    return k.mul(k.cast("uitofp", m, "f64"), k.const(2.0 ** -53, "f64"))


PRNG_ARGS = [("n", "i32"), ("k0", "i32"), ("k1", "i32"), ("off", "i64")]


def prng_u32():
    k = Kernel("prng_u32", PRNG_ARGS + [("out", buf("i32"))])
    with k.grid_loop("n") as e:
        k.store(word(k, pos(k, e)), "out", e)
    return k.text()


def prng_uniform(t):
    k = Kernel("prng_uniform_" + t, PRNG_ARGS + [("out", buf(t))])
    with k.grid_loop("n") as e:
        if t == "f32":
            v = unif_f32(k, word(k, pos(k, e)))
        else:
            v = unif_f64(k, word(k, pos(k, e, 2)), word(k, pos(k, e, 2, 1)))
        k.store(v, "out", e)
    return k.text()


def prng_normal(t):
    """element e is the cosine (even e) or sine (odd e) half of the Box-Muller pair e / 2; log != 0: exp of it"""
    k = Kernel("prng_normal_" + t, PRNG_ARGS + [("mean", t), ("std", t), ("lg", "i32"), ("out", buf(t))])
    with k.grid_loop("n") as e:
        j = k.shru(e, 1)
        if t == "f32":
            u1 = unif_f32(k, word(k, pos(k, j, 2)))
            u2 = unif_f32(k, word(k, pos(k, j, 2, 1)))
        else:
            u1 = unif_f64(k, word(k, pos(k, j, 4)), word(k, pos(k, j, 4, 1)))
            u2 = unif_f64(k, word(k, pos(k, j, 4, 2)), word(k, pos(k, j, 4, 3)))
        r = k.math("sqrt", k.mul(k.const(-2.0, t), k.math("log", u1)))
        a = k.mul(u2, k.const(2 * math.pi, t))
        odd = k.cmpi("ne", k.band(e, 1), 0)
        cs = k.select(odd, k.math("sin", a), k.math("cos", a))
        v = k.fma(k.mul(r, cs), "std", "mean")
        ex = k.math("exp", v)
        k.store(k.select(k.cmpi("ne", "lg", 0), ex, v), "out", e)
    return k.text()


def prng_poisson():
    """Poisson(lambda) per element, from the element's own substream of uniforms. All in f32: lambda is carried as
    a high and a low f32 word and the acceptance test of PTRS is written so that nothing large cancels (see
    log_pmf). The PTRS loop ends as soon as the element has its value."""
    # lambda < 12: cdf is F(0) .. F(63) (src/rand.rs, F(63) above 1)
    k = Kernel("prng_poisson", PRNG_ARGS + [("lam", "f64"), ("cdf", buf("f32")), ("out", buf("i32"))])
    small = k.cmpf("olt", "lam", k.const(12.0, "f64"))
    lam = k.cast("truncf", "lam", "f32")
    lam_lo = k.cast("truncf", k.sub("lam", k.cast("extf", lam, "f64")), "f32")
    # PTRS constants
    slam = k.math("sqrt", lam)
    loglam = k.math("log", lam)
    b = k.fma(slam, k.const(2.53, "f32"), k.const(0.931, "f32"))
    a = k.fma(b, k.const(0.02483, "f32"), k.const(-0.059, "f32"))
    invalpha = k.add(k.divf(k.const(1.1328, "f32"), k.sub(b, k.const(3.4, "f32"))), k.const(1.1239, "f32"))
    vr = k.sub(k.const(0.9277, "f32"), k.divf(k.const(3.6224, "f32"), k.sub(b, k.const(2.0, "f32"))))
    loginva = k.math("log", invalpha)
    with k.grid_loop("n") as e:
        g = pos(k, e)
        glo, ghi = split64(k, g)
        tag = k.const(0x5049, "i32")

        def draw(d):
            """the d-th (an i32 SSA value) uniform of the element: Philox of (g, d + 1, tag)"""
            w = philox(k, [glo, ghi, k.add(d, 1), tag], ["k0", "k1"])
            return unif_f32(k, w[0]), unif_f32(k, w[1])

        with k.if_(small, ["i32"]) as f:
            # inversion: the smallest k with F(k) >= u, the count of F(j) < u, by a branchless binary search of
            # the table (lambda < 12 reaches F = 1 - 2^-24 long before 63)
            u, _ = draw(k.const(0, "i32"))
            lo = k.const(0, "i32")
            for st in (32, 16, 8, 4, 2, 1):
                fv = k.load("cdf", k.add(lo, st - 1))
                lo = k.select(k.cmpf("olt", fv, u), k.add(lo, st), lo)
            k.yield_(lo)
            f.else_()
            # PTRS (Hormann 1993), at most 256 rounds
            with k.while_([k.const(0, "i32"), k.const(0, "i32"), k.const(0, "i32")]) as w:
                it, res, done = w.args
                w.do(k.band(k.cmpi("eq", done, 0), k.cmpi("slt", it, k.const(256, "i32"))))
                it, res, done = w.args
                u0, v = draw(it)
                uu = k.sub(u0, k.const(0.5, "f32"))
                us = k.sub(k.const(0.5, "f32"), k.math("absf", uu))
                kf = k.math("floor", k.add(k.mul(k.add(k.divf(k.mul(a, k.const(2.0, "f32")), us), b), uu),
                                           k.add(lam, k.const(0.43, "f32"))))
                ki = k.cast("fptosi", kf, "i32")
                quick = k.band(k.cmpf("oge", us, k.const(0.07, "f32")), k.cmpf("ole", v, vr))
                reject = k.bor(k.cmpf("olt", kf, k.const(0.0, "f32")),
                               k.band(k.cmpf("olt", us, k.const(0.013, "f32")), k.cmpf("ogt", v, us)))
                # log V + log(invalpha) - log(a / us^2 + b) <= -lambda + k log lambda - log k!
                lhs = k.add(k.add(k.math("log", v), loginva),
                            k.neg(k.math("log", k.add(k.divf(a, k.mul(us, us)), b))))
                rhs = log_pmf(k, kf, lam, lam_lo, loglam)
                accept = k.bor(quick, k.band(k.cmpi("eq", reject, 0, "i1"), k.cmpf("ole", lhs, rhs)))
                k.yield_(k.add(it, 1), ki, k.cast("extui", accept, "i32"))
            k.yield_(w.results[1])
        k.store(f.results[0], "out", e)
    return k.text()


def stirling_fc(k, x):
    """log x! - ((x + 1/2) log(x + 1) - (x + 1) + log(2 pi) / 2) for an integral x >= 0 in f32: a table below 10,
    otherwise the series 1 / (12 y) - 1 / (360 y^3) + 1 / (1260 y^5) in y = x + 1"""
    t = "f32"
    fc = [math.lgamma(i + 1.0) - ((i + 0.5) * math.log(i + 1.0) - (i + 1.0) + 0.5 * math.log(2 * math.pi))
          for i in range(10)]
    r = k.const(fc[9], t)
    for i in range(8, -1, -1):
        r = k.select(k.cmpf("oeq", x, k.const(float(i), t)), k.const(fc[i], t), r)
    iy = k.divf(k.const(1.0, t), k.add(x, k.const(1.0, t)))
    iy2 = k.mul(iy, iy)
    ser = k.mul(iy, k.add(k.const(1.0 / 12, t), k.mul(iy2, k.add(k.const(-1.0 / 360, t),
                                                                  k.mul(iy2, k.const(1.0 / 1260, t))))))
    return k.select(k.cmpf("olt", x, k.const(9.5, t)), r, ser)


def prng_binomial():
    """Binomial(n, p) per element from its own substream (tag 0x4249), for p' = min(p, 1 - p) (flip: the result
    is n - x). n p' < 10: inversion of the host's CDF table as for Poisson values; otherwise BTRS, the transformed
    rejection of Hoermann ("The generation of binomial random variates", 1993) about the mode m, with the
    acceptance test log f(k) / f(m) in terms that stay small (d = k - m):
    d L - (k + 1) l(d / A) - (n - k + 1) l(-d / B) - d^2 (1 / A + 1 / B) + (log1p(d / A) + log1p(-d / B)) / 2
    + fc(m) + fc(n - m) - fc(k) - fc(n - k), A = m + 1, B = n - m + 1, L = log(B p' / (A (1 - p'))),
    l(t) = log(1 + t) - t. prm: a, b, c - m, v_r, log alpha, L, fc(m) + fc(n - m), A, B (src/rand.rs)."""
    k = Kernel("prng_binomial", PRNG_ARGS + [("nb", "i64"), ("m", "i64"), ("big", "i32"), ("flip", "i32"),
                                             ("prm", buf("f32")), ("cdf", buf("f32")), ("out", buf("i32"))])
    f32 = "f32"
    a, b, cm, vr, logalpha, L, fcm, A, B = (k.load("prm", i) for i in range(9))
    with k.grid_loop("n") as e:
        g = pos(k, e)
        glo, ghi = split64(k, g)
        tag = k.const(0x4249, "i32")

        def draw(d):
            w = philox(k, [glo, ghi, k.add(d, 1), tag], ["k0", "k1"])
            return unif_f32(k, w[0]), unif_f32(k, w[1])

        with k.if_(k.cmpi("eq", "big", 0), ["i64"]) as f:
            u, _ = draw(k.const(0, "i32"))
            lo = k.const(0, "i32")
            for st in (32, 16, 8, 4, 2, 1):
                fv = k.load("cdf", k.add(lo, st - 1))
                lo = k.select(k.cmpf("olt", fv, u), k.add(lo, st), lo)
            k.yield_(k.cast("extui", lo, "i64"))
            f.else_()
            with k.while_([k.const(0, "i32"), k.const(0, "i64"), k.const(0, "i32")]) as w:
                it, res, done = w.args
                w.do(k.band(k.cmpi("eq", done, 0), k.cmpi("slt", it, k.const(256, "i32"))))
                it, res, done = w.args
                u0, v = draw(it)
                uu = k.sub(u0, k.const(0.5, f32))
                us = k.sub(k.const(0.5, f32), k.math("absf", uu))
                df = k.math("floor", k.add(k.mul(k.add(k.divf(k.mul(a, k.const(2.0, f32)), us), b), uu), cm))
                kk = k.add("m", k.cast("fptosi", df, "i64"))
                out = k.bor(k.cmpi("slt", kk, k.const(0, "i64")), k.cmpi("sgt", kk, "nb"))
                quick = k.band(k.cmpf("oge", us, k.const(0.07, f32)), k.cmpf("ole", v, vr))
                lhs = k.sub(k.add(k.math("log", v), logalpha), k.math("log", k.add(k.divf(a, k.mul(us, us)), b)))
                t1 = k.divf(df, A)
                t2 = k.neg(k.divf(df, B))
                lm1, lp1 = log1p_minus(k, t1)
                lm2, lp2 = log1p_minus(k, t2)
                kf = k.cast("sitofp", kk, f32)
                nkf = k.cast("sitofp", k.sub("nb", kk), f32)
                rhs = k.sub(k.mul(df, L), k.add(k.mul(k.add(A, df), lm1), k.mul(k.sub(B, df), lm2)))
                rhs = k.sub(rhs, k.mul(k.mul(df, df), k.add(k.divf(k.const(1.0, f32), A),
                                                           k.divf(k.const(1.0, f32), B))))
                rhs = k.fma(k.const(0.5, f32), k.add(lp1, lp2), rhs)
                rhs = k.sub(k.add(rhs, fcm), k.add(stirling_fc(k, kf), stirling_fc(k, nkf)))
                accept = k.band(k.cmpi("eq", out, 0, "i1"), k.bor(quick, k.cmpf("ole", lhs, rhs)))
                k.yield_(k.add(it, 1), kk, k.cast("extui", accept, "i32"))
            k.yield_(w.results[1])
        x = f.results[0]
        x = k.select(k.cmpi("ne", "flip", 0), k.sub("nb", x), x)
        k.store(k.cast("trunci", x, "i32"), "out", e)
    return k.text()


def log1p_minus(k, t):
    """log(1 + t) - t for t > -1, without cancellation near 0 (a series for |t| < 1/4)"""
    c = k.const(0.0, "f32")
    for n in range(12, 1, -1):
        c = k.fma(c, t, k.const((-1.0) ** (n + 1) / n, "f32"))
    ser = k.mul(k.mul(t, t), c)
    # log1p accurately: u = 1 + t, log(u) * t / (u - 1) (t itself when u rounds to 1)
    u = k.add(k.const(1.0, "f32"), t)
    one = k.const(1.0, "f32")
    lp = k.select(k.cmpf("oeq", u, one), t, k.mul(k.math("log", u), k.divf(t, k.sub(u, one))))
    direct = k.sub(lp, t)
    return k.select(k.cmpf("olt", k.math("absf", t), k.const(0.25, "f32")), ser, direct), lp


def log_pmf(k, x, lam, lam_lo, loglam):
    """log(lambda^x e^-lambda / x!) in f32 for an integral x >= 0, lambda = lam + lam_lo. Below 10 from a table of
    log x!; above with y = x + 1, t = (lambda - y) / y and Stirling's series, as
    y (log(1 + t) - t) - log(1 + t) - log(2 pi y) / 2 - 1 / (12 y) + 1 / (360 y^3) - 1 / (1260 y^5),
    in which every term is small when x is near lambda"""
    t = "f32"
    table = [math.lgamma(i + 1.0) for i in range(10)]
    r = k.const(table[9], t)
    for i in range(8, -1, -1):
        r = k.select(k.cmpf("oeq", x, k.const(float(i), t)), k.const(table[i], t), r)
    low = k.sub(k.sub(k.mul(x, loglam), k.add(lam, lam_lo)), r)
    y = k.add(x, k.const(1.0, t))
    d = k.add(k.sub(lam, y), lam_lo)
    tt = k.divf(d, y)
    f, lp = log1p_minus(k, tt)
    iy = k.divf(k.const(1.0, t), y)
    iy2 = k.mul(iy, iy)
    ser = k.mul(iy, k.add(k.const(1.0 / 12, t), k.mul(iy2, k.add(k.const(-1.0 / 360, t),
                                                                  k.mul(iy2, k.const(1.0 / 1260, t))))))
    high = k.sub(k.sub(k.sub(k.mul(y, f), lp), k.mul(k.const(0.5, t), k.math("log", y))),
                 k.add(ser, k.const(0.5 * math.log(2 * math.pi), t)))
    return k.select(k.cmpf("olt", x, k.const(9.5, t)), low, high)


# Wichura's PPND7 (Applied Statistics algorithm AS 241, 1988): rational approximations of the normal quantile to
# about 1e-7 relative, for |p - 1/2| <= 0.425 in r = 0.180625 - q^2, else in r = sqrt(-log min(p, 1 - p)) - 1.6
# (r <= 5) or - 5: numerator and denominator coefficients from the constant term up
PPND7 = [
    ([3.3871327179, 50.434271938, 159.29113202, 59.109374720], [1.0, 17.895169469, 78.757757664, 67.187563600]),
    ([1.4234372777, 2.7568153900, 1.3067284816, 0.17023821103], [1.0, 0.73700164250, 0.12021132975]),
    ([6.6579051150, 3.0812263860, 0.42868294337, 0.017337203997], [1.0, 0.24197894225, 0.012258202635]),
]


def inv_normal_f32(k, u):
    """the standard normal quantile of u in (0, 1), f32: PPND7, the three regions' polynomials all evaluated (no
    branches) and the right one selected"""
    t = "f32"

    def poly(cs, x):
        acc = k.const(cs[-1], t)
        for c in reversed(cs[:-1]):
            acc = k.fma(acc, x, k.const(c, t))
        return acc

    q = k.sub(u, k.const(0.5, t))
    central = k.band(k.cmpf("oge", q, k.const(-0.425, t)), k.cmpf("ole", q, k.const(0.425, t)))
    rc = k.sub(k.const(0.180625, t), k.mul(q, q))
    neg = k.cmpf("olt", q, k.const(0.0, t))
    pm = k.select(neg, u, k.sub(k.const(1.0, t), u))
    rt = k.math("sqrt", k.neg(k.math("log", pm)))
    near = k.cmpf("ole", rt, k.const(5.0, t))
    rr = k.sub(rt, k.select(near, k.const(1.6, t), k.const(5.0, t)))
    num_t = k.select(near, poly(PPND7[1][0], rr), poly(PPND7[2][0], rr))
    den_t = k.select(near, poly(PPND7[1][1], rr), poly(PPND7[2][1], rr))
    num = k.select(central, k.mul(q, poly(PPND7[0][0], rc)), num_t)
    den = k.select(central, poly(PPND7[0][1], rc), den_t)
    v = k.divf(num, den)
    return k.select(k.band(neg, k.bxor(central, k.const(1, "i1"))), k.neg(v), v)


# Wichura's PPND16 (the same algorithm AS 241): the normal quantile to about 1e-16 relative, in the regions and
# arguments of PPND7 (above); degree 7 over degree 7
PPND16 = [
    ([3.3871328727963666080e0, 1.3314166789178437745e+2, 1.9715909503065514427e+3, 1.3731693765509461125e+4,
      4.5921953931549871457e+4, 6.7265770927008700853e+4, 3.3430575583588128105e+4, 2.5090809287301226727e+3],
     [1.0, 4.2313330701600911252e+1, 6.8718700749205790830e+2, 5.3941960214247511077e+3, 2.1213794301586595867e+4,
      3.9307895800092710610e+4, 2.8729085735721942674e+4, 5.2264952788528545610e+3]),
    ([1.42343711074968357734e0, 4.63033784615654529590e0, 5.76949722146069140550e0, 3.64784832476320460504e0,
      1.27045825245236838258e0, 2.41780725177450611770e-1, 2.27238449892691845833e-2, 7.74545014278341407640e-4],
     [1.0, 2.05319162663775882187e0, 1.67638483018380384940e0, 6.89767334985100004550e-1, 1.48103976427480074590e-1,
      1.51986665636164571966e-2, 5.47593808499534494600e-4, 1.05075007164441684324e-9]),
    ([6.65790464350110377720e0, 5.46378491116411436990e0, 1.78482653991729133580e0, 2.96560571828504891230e-1,
      2.65321895265761230930e-2, 1.24266094738807843860e-3, 2.71155556874348757815e-5, 2.01033439929228813265e-7],
     [1.0, 5.99832206555887937690e-1, 1.36929880922735805310e-1, 1.48753612908506148525e-2, 7.86869131145613259100e-4,
      1.84631831751005468180e-5, 1.42151175831644588870e-7, 2.04426310338993978564e-15]),
]


def inv_normal_f64(k, u):
    """the standard normal quantile of u in (0, 1), f64: PPND16, each coefficient selected for u's region (one
    numerator and one denominator, as emulated f64 makes every fma costly) and one division"""
    t = "f64"
    q = k.sub(u, k.const(0.5, t))
    central = k.band(k.cmpf("oge", q, k.const(-0.425, t)), k.cmpf("ole", q, k.const(0.425, t)))
    rc = k.sub(k.const(0.180625, t), k.mul(q, q))
    neg = k.cmpf("olt", q, k.const(0.0, t))
    pm = k.select(neg, u, k.sub(k.const(1.0, t), u))
    rt = k.math("sqrt", k.neg(k.math("log", pm)))
    near = k.cmpf("ole", rt, k.const(5.0, t))
    x = k.select(central, rc, k.sub(rt, k.select(near, k.const(1.6, t), k.const(5.0, t))))

    def coef(part, i):
        return k.select(central, k.const(PPND16[0][part][i], t),
                        k.select(near, k.const(PPND16[1][part][i], t), k.const(PPND16[2][part][i], t)))

    def poly(part):
        acc = coef(part, 7)
        for i in range(6, -1, -1):
            acc = k.fma(acc, x, coef(part, i))
        return acc

    num = poly(0)
    v = k.divf(k.select(central, k.mul(q, num), num), poly(1))
    return k.select(k.band(neg, k.bxor(central, k.const(1, "i1"))), k.neg(v), v)


def inv_normal(k, u, t):
    """the standard normal quantile of u in (0, 1): Wichura's AS 241, PPND7 for f32 and PPND16 for f64. (f64 was
    Newton's method on 0.5 erfc(-x / sqrt 2), an erfc and an exp per step; with build.sh's -agx-uniform-constants
    the AGX backend computed that erfc to only about 1e-6.)"""
    return inv_normal_f32(k, u) if t == "f32" else inv_normal_f64(k, u)


def sobol(width, out):
    """out: "u" (raw), "f32" / "f64" uniform or (mode != 0) normal / log-normal. Point i (= off + j) of dimension d
    (out[d * per + j], per = n / dims)"""
    it = "i32" if width == 32 else "i64"
    ot = {"u": it, "f32": "f32", "f64": "f64"}[out]
    args = [("n", "i32"), ("dims", "i32"), ("off", "i64"), ("dirs", buf(it)), ("scr", buf(it))]
    if out != "u":
        args += [("mode", "i32"), ("mean", ot), ("std", ot)]
    k = Kernel("sobol%d_%s" % (width, out), args + [("out", buf(ot))])
    per = k.divu("n", "dims")
    gi, gn = k.ids()
    lane = k.remu(gi, 32)  # blocks of 256: the SIMD group's lanes are consecutive points
    zero = k.const(0, it)

    def by_bits(gray, base):
        """the XOR of the direction numbers of gray's set bits (bits from the width on have none), up to its top
        set bit (Sobol32 in 32-bit arithmetic)"""
        g0 = k.cast("trunci", gray, "i32") if width == 32 else gray
        with k.while_([g0, k.const(0, "i32"), zero]) as w:
            g, b, acc = w.args
            w.do(k.band(k.cmpi("ne", g, k.const(0, it)), k.cmpi("slt", b, k.const(width, "i32"))))
            g, b, acc = w.args
            x = k.bxor(acc, k.load("dirs", k.add(base, b)))
            odd = k.cmpi("ne", k.band(g, k.const(1, it)), k.const(0, it))
            k.yield_(k.shru(g, k.const(1, it)), k.add(b, 1), k.select(odd, x, acc))
        return w.results[2]

    # SIMD group by SIMD group (every lane runs the loop: the fast path's shuffles need them all)
    with k.for_(k.sub(gi, lane), "n", gn) as eb:
        e = k.add(eb, lane)
        valid = k.cmpi("slt", e, "n")
        ec = k.select(valid, e, k.sub("n", 1))
        d = k.divu(ec, per)
        j = k.remu(ec, per)
        i = k.add("off", k.cast("extui", j, "i64"))
        gray = k.bxor(i, k.shru(i, k.const(1, "i64")))
        base = k.mul(d, width)
        if width == 32:
            # 32 consecutive points of one dimension: point i_0's value from its bits (lane b: direction b), then
            # x(i) = x(i - 1) ^ dirs[ctz(i)] (the Gray code steps), an XOR scan over the lanes
            last = k.add(eb, k.const(31, "i32"))
            fast = k.band(k.cmpi("slt", last, "n"), k.cmpi("eq", k.divu(eb, per), k.divu(last, per)))
            with k.if_(fast, ["i32"]) as f:
                i0 = k.add("off", k.cast("extui", k.remu(eb, per), "i64"))
                g0 = k.cast("trunci", k.bxor(i0, k.shru(i0, k.const(1, "i64"))), "i32")
                mine = k.cmpi("ne", k.band(k.shru(g0, lane), k.const(1, "i32")), k.const(0, "i32"))
                c = k.select(mine, k.load("dirs", k.add(base, lane)), zero)
                x0 = k.op("gpu.subgroup_reduce xor %%%s : (i32) -> i32" % c, "i32")
                il = k.cast("trunci", i, "i32")
                low = k.band(il, k.sub(k.const(0, "i32"), il))
                ctz = k.sub(k.shru(k.cast("bitcast", k.cast("uitofp", low, "f32"), "i32"), k.const(23, "i32")),
                            k.const(127, "i32"))
                step = k.load("dirs", k.add(base, k.select(k.cmpi("ne", low, zero), ctz, k.const(0, "i32"))))
                t = k.select(k.cmpi("eq", lane, 0), x0, k.select(k.cmpi("ne", low, zero), step, zero))
                for off in (1, 2, 4, 8, 16):
                    r = k.fresh("sx")
                    k.emit("%%%s, %%%s_ok = gpu.shuffle up %%%s, %%%s, %%%s : i32" % (
                        r, r, t, k.const(off, "i32"), k.const(32, "i32")))
                    k.types[r] = "i32"
                    t = k.select(k.cmpi("uge", lane, k.const(off, "i32")), k.bxor(t, r), t)
                k.yield_(t)
                f.else_()
                k.yield_(by_bits(gray, base))
            xv = f.results[0]
        else:
            xv = by_bits(gray, base)
        with k.if_(valid):
            x = k.bxor(xv, k.load("scr", d))
            if out == "u":
                k.store(x, "out", e)
            else:
                # (x + 1/2) 2^-width in (0, 1), from the top bits of the type's precision
                if ot == "f32":
                    m = k.shru(x, 8) if width == 32 else k.cast("trunci", k.shru(x, k.const(40, "i64")), "i32")
                    u = k.mul(k.add(k.cast("uitofp", m, "f32"), k.const(0.5, "f32")), k.const(2.0 ** -24, "f32"))
                elif width == 32:
                    m = k.cast("extui", x, "i64")
                    u = k.mul(k.add(k.cast("uitofp", m, "f64"), k.const(0.5, "f64")), k.const(2.0 ** -32, "f64"))
                else:
                    m = k.shru(x, k.const(11, "i64"))
                    u = k.mul(k.add(k.cast("uitofp", m, "f64"), k.const(0.5, "f64")), k.const(2.0 ** -53, "f64"))
                # the normal transform only where asked (mode is uniform: a branch, not a select)
                with k.if_(k.cmpi("eq", "mode", 0), [ot]) as g:
                    k.yield_(u)
                    g.else_()
                    v = k.fma(inv_normal(k, u, ot), "std", "mean")
                    k.yield_(k.select(k.cmpi("eq", "mode", 2), k.math("exp", v), v))
                k.store(g.results[0], "out", e)
            k.yield_()
    return k.text()


def kernels():
    out = [prng_poisson(), prng_binomial()]
    for w in (32, 64):
        for o in ("u", "f32", "f64"):
            out.append(sobol(w, o))
    return out
