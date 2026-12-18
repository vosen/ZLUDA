#!/usr/bin/env python3
"""Writes mma_strict.ptx: mma.sync m16n8k16 / m16n8k8 .row.col.f32 with f16 and bf16 elements, the expected results
the exact sums rounded once to binary32 (strict mode). The cases aim at matrix.inc's mx_mma_h_strict, which sums in
binary32 pairs hi + lo and checks that every addition into lo was exact, and at its fallback to the exact
accumulator:
  0, 1  narrow exponent ranges (the binary32 pair holds the exact sum: no fallback);
  2     cancellation: products that cancel exactly, sums of zeros with every mix of signs (the sign of a zero sum);
  3     round-to-nearest ties: C plus products worth exactly half an ulp of it, above and below, odd and even;
  4     one row whose sum spans more than 48 bits (the whole warp falls back), the other rows narrow;
  5     overflow: partial sums beyond binary32's range that come back, sums that round to infinity;
  6     infinities and NaNs (C, A, B; inf - inf and 0 * inf are the canonical NaN 0x7FFFFFFF);
  7, 8  m16n8k8 (f16, bf16), narrow and wide ranges;
  9, 10 m16n8k8 .tf32 (the generic mma), narrow and with elements below 2^-53;
  11, 12 wmma m16n16k16 (the generic mma): f16 narrow, bf16 wide;
  13-15 .f16 accumulators: narrow, binary16 ties hidden by binary32 (double rounding), subnormal and overflowing
        results (m16n8k8);
  16    wmma m16n16k16 .f16.f16: binary16 ties hidden by binary32, narrow random;
  17, 18 .f16 accumulators with cancellation beyond binary32's reach, mma.sync and wmma.
Fragment layout as in gen_mma_bf16.py (lane g = l / 4, t = l % 4)."""
import os, random
from fractions import Fraction

r = random.Random(20261214)
NAN = "nan"


def h_value(h, bf):
    """an f16 / bf16 bit pattern as a Fraction, or +-inf / NaN (floats)"""
    if bf:
        s, e, m, eb, mb = h >> 15, (h >> 7) & 255, h & 127, 255, 7
        bias = 127
    else:
        s, e, m, eb, mb = h >> 15, (h >> 10) & 31, h & 1023, 31, 10
        bias = 15
    if e == eb:
        return NAN if m else (float("-inf") if s else float("inf"))
    v = Fraction(m, 1 << mb) * Fraction(2) ** (1 - bias) if e == 0 else (1 + Fraction(m, 1 << mb)) * Fraction(2) ** (e - bias)
    return -v if s else v


def f32_value(u):
    s, e, m = u >> 31, (u >> 23) & 255, u & 0x7FFFFF
    if e == 255:
        return NAN if m else (float("-inf") if s else float("inf"))
    v = Fraction(m, 1 << 23) * Fraction(2) ** -126 if e == 0 else (1 + Fraction(m, 1 << 23)) * Fraction(2) ** (e - 127)
    return -v if s else v


def to_f32(v, neg_zero=False):
    """v rounded to nearest even binary32, as bits (beyond the range: infinity)"""
    if v == 0:
        return 1 << 31 if neg_zero else 0
    s = 1 << 31 if v < 0 else 0
    a = abs(v)
    e = a.numerator.bit_length() - a.denominator.bit_length()
    while Fraction(2) ** e > a:
        e -= 1
    while Fraction(2) ** (e + 1) <= a:
        e += 1
    q = max(e, -126) - 23
    n = a / Fraction(2) ** q
    i = n.numerator // n.denominator
    f = n - i
    if f > Fraction(1, 2) or (f == Fraction(1, 2) and i & 1):
        i += 1
    if i == 0:
        return s
    E = max(e, -126)
    if i >= 1 << 24:
        i >>= 1
        E += 1
    if i < 1 << 23:
        return s | i
    if E > 127:
        return s | 0x7F800000
    return s | (E + 127) << 23 | (i - (1 << 23))


class Z(Fraction):
    """a signed zero"""

    def __new__(cls, neg):
        o = super().__new__(cls, 0)
        o._neg = neg
        return o


def sgn(v):
    return v._neg if isinstance(v, Z) else v < 0


NANB = 0x7FFFFFFF


def dot(c, terms):
    """C + sum of products rounded once, with IEEE's special cases; a zero sum is -0 only when every term is a zero
    with a negative sign (as the exact accumulator, mxa_round)"""
    cv = f32_value(c)
    if cv is NAN:
        return NANB
    if not isinstance(cv, float) and cv == 0:
        cv = Z(bool(c >> 31))
    vals = [cv]
    for x, y in terms:
        if x is NAN or y is NAN:
            return NANB
        xi, yi = isinstance(x, float), isinstance(y, float)
        if xi or yi:
            if (not xi and x == 0) or (not yi and y == 0):
                return NANB
            vals.append(float("-inf") if sgn(x) != sgn(y) else float("inf"))
        else:
            p = Fraction(x) * Fraction(y)
            vals.append(Z(sgn(x) != sgn(y)) if p == 0 else p)
    infs = [v for v in vals if isinstance(v, float)]
    if infs:
        if any(v > 0 for v in infs) and any(v < 0 for v in infs):
            return NANB
        return 0xFF800000 if infs[0] < 0 else 0x7F800000
    total = sum((Fraction(v) for v in vals), Fraction(0))
    if total == 0:
        nonzero = any(not isinstance(v, Z) for v in vals)
        return to_f32(0, not nonzero and all(v._neg for v in vals))
    return to_f32(total)


def val(h, bf):
    v = h_value(h, bf)
    if not isinstance(v, float) and v is not NAN and v == 0:
        return Z(bool(h >> 15))
    return v


def rnd_h(lo, hi, bf):
    s = r.randrange(2)
    e = r.randrange(lo, hi + 1)
    if bf:
        return s << 15 | (e + 127) << 7 | r.randrange(128)
    return s << 15 | (e + 15) << 10 | r.randrange(1024)


def rnd_f32(lo, hi):
    return r.randrange(2) << 31 | (r.randrange(lo, hi + 1) + 127) << 23 | r.randrange(1 << 23)


def h_of(v, bf):
    """the f16 / bf16 bits of a value that is exactly representable"""
    if v == 0:
        return 0
    s = 1 << 15 if v < 0 else 0
    a = abs(Fraction(v))
    e = a.numerator.bit_length() - a.denominator.bit_length()
    while Fraction(2) ** e > a:
        e -= 1
    while Fraction(2) ** (e + 1) <= a:
        e += 1
    mb, bias = (7, 127) if bf else (10, 15)
    if e < 1 - bias:  # subnormal
        mi = a / Fraction(2) ** (1 - bias - mb)
        assert mi.denominator == 1, v
        return s | int(mi)
    m = a / Fraction(2) ** e - 1
    mi = m * (1 << mb)
    assert mi.denominator == 1, v
    return s | (e + bias) << mb | int(mi)


KERNELS = []


def kernel(name, bf, K):
    ty = "bf16" if bf else "f16"
    na, nb = (4, 2) if K == 16 else (2, 1)
    areg = ", ".join(f"%A{i}" for i in range(na))
    breg = ", ".join(f"%B{i}" for i in range(nb))
    ldA = "ld.global.v4.b32 {%A0, %A1, %A2, %A3}" if na == 4 else "ld.global.v2.b32 {%A0, %A1}"
    ldB = "ld.global.v2.b32 {%B0, %B1}" if nb == 2 else "ld.global.b32 %B0"
    return [f".visible .entry {name}(.param .u64 pa, .param .u64 pb, .param .u64 pc, .param .u64 po)", "{",
            "    .reg .b32 %r<4>; .reg .b32 %A<4>; .reg .b32 %B<2>; .reg .f32 %C<4>; .reg .f32 %D<4>; .reg .b64 %rd<2>;",
            "    mov.u32 %r0, %tid.x;",
            f"    ld.param.u64 %rd0, [pa]; mul.wide.u32 %rd1, %r0, {4 * na}; add.s64 %rd0, %rd0, %rd1;",
            f"    {ldA}, [%rd0];",
            f"    ld.param.u64 %rd0, [pb]; mul.wide.u32 %rd1, %r0, {4 * nb}; add.s64 %rd0, %rd0, %rd1;",
            f"    {ldB}, [%rd0];",
            "    ld.param.u64 %rd0, [pc]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
            "    ld.global.v4.f32 {%C0, %C1, %C2, %C3}, [%rd0];",
            f"    mma.sync.aligned.m16n8k{K}.row.col.f32.{ty}.{ty}.f32 {{%D0, %D1, %D2, %D3}}, {{{areg}}}, {{{breg}}}, {{%C0, %C1, %C2, %C3}};",
            "    ld.param.u64 %rd0, [po]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
            "    st.global.v4.f32 [%rd0], {%D0, %D1, %D2, %D3};", "    ret;", "}", ""]


def case(n, bf, K, A, B, C):
    """A: 16 x K, B: K x 8, C: 16 x 8 bit patterns"""
    a, b, c, o = [], [], [], []
    pk = lambda lo, hi: lo | hi << 16
    for l in range(32):
        g, t = l // 4, l % 4
        a += [pk(A[g][2 * t], A[g][2 * t + 1]), pk(A[g + 8][2 * t], A[g + 8][2 * t + 1])]
        if K == 16:
            a += [pk(A[g][8 + 2 * t], A[g][9 + 2 * t]), pk(A[g + 8][8 + 2 * t], A[g + 8][9 + 2 * t])]
        b += [pk(B[2 * t][g], B[2 * t + 1][g])]
        if K == 16:
            b += [pk(B[8 + 2 * t][g], B[9 + 2 * t][g])]
        for (row, col) in ((g, 2 * t), (g, 2 * t + 1), (g + 8, 2 * t), (g + 8, 2 * t + 1)):
            c.append(C[row][col])
            o.append(dot(C[row][col], [(val(A[row][kk], bf), val(B[kk][col], bf)) for kk in range(K)]))
    j = lambda v: "{ " + ", ".join(map(str, v)) + " }"
    name = f"k{n}"
    KERNELS.append(kernel(name, bf, K))
    return [f".buffer A{n} .u32 = {j(a)};", f".buffer B{n} .u32 = {j(b)};", f".buffer C{n} .u32 = {j(c)};",
            f".buffer O{n} .u32 [128];", f".launch {name} <<< 1, 32 >>> (A{n}, B{n}, C{n}, O{n});",
            f".expect O{n} .u32 = {j(o)};"]


tail = []
# 0, 1: narrow ranges (bf16, f16)
for n, bf in ((0, True), (1, False)):
    A = [[rnd_h(-3, 3, bf) for _ in range(16)] for _ in range(16)]
    B = [[rnd_h(-3, 3, bf) for _ in range(8)] for _ in range(16)]
    C = [[rnd_f32(-4, 6) if r.randrange(4) else 0 for _ in range(8)] for _ in range(16)]
    tail += case(n, bf, 16, A, B, C)

# 2: cancellation and zero signs (bf16)
bf = True
A = [[0] * 16 for _ in range(16)]
B = [[rnd_h(-2, 2, bf) for _ in range(8)] for _ in range(16)]
C = [[0] * 8 for _ in range(16)]
for i in range(16):
    kind = i % 4
    for k in range(0, 16, 2):
        x = rnd_h(-2, 2, bf)
        if kind == 0:  # x b_k - x b_k with b_k = b_{k+1}: an exact zero from nonzero products
            A[i][k], A[i][k + 1] = x, x ^ 0x8000
        elif kind == 1:  # zeros of one sign (row zero, the B signs decide)
            A[i][k], A[i][k + 1] = 0x8000, 0x8000
        elif kind == 2:  # zeros of mixed signs
            A[i][k], A[i][k + 1] = 0x8000 if r.randrange(2) else 0, 0
        else:  # products cancel, C nonzero
            A[i][k], A[i][k + 1] = x, x ^ 0x8000
for k in range(0, 16, 2):
    for col in range(8):
        B[k + 1][col] = B[k][col]
# columns 0-3: B all positive, 4-7 all negative (zero signs follow)
for k in range(16):
    for col in range(8):
        B[k][col] = (B[k][col] & 0x7FFF) | (0x8000 if col >= 4 else 0)
for i in range(16):
    for col in range(8):
        C[i][col] = rnd_f32(-3, 3) if i % 4 == 3 else (0x80000000 if (i + col) % 3 else 0)
tail += case(2, bf, 16, A, B, C)

# 3: ties (f16): C an f32 with exactly representable halves, products summing to +-1/2 ulp(C) (+ a tiny bit or not)
bf = False
A = [[0] * 16 for _ in range(16)]
B = [[0] * 8 for _ in range(16)]
C = [[0] * 8 for _ in range(16)]
for k in range(16):
    for col in range(8):
        B[k][col] = h_of(Fraction(1), bf)
for i in range(16):
    e = r.randrange(10, 15)
    for col in range(8):
        C[i][col] = (e + 127) << 23 | r.randrange(1 << 23) | (r.randrange(2) << 31)
    # half an ulp of the row's binade 2^e: 2^(e-24), split over 4 products of 2^(e-26) >= 2^-16 (the rest zero)
    half = Fraction(2) ** (e - 24)
    sg = -1 if i % 2 else 1
    for k in range(4):
        A[i][k] = h_of(sg * half / 4, bf)
    if i % 4 >= 2:  # a little more than half (2^-24 of an f16 subnormal) only in some rows: not a tie
        A[i][4] = 1
tail += case(3, bf, 16, A, B, C)

# 4: rows 0-14 narrow, row 15 spans more than 48 bits (bf16)
bf = True
A = [[rnd_h(-3, 3, bf) for _ in range(16)] for _ in range(16)]
B = [[rnd_h(-3, 3, bf) for _ in range(8)] for _ in range(16)]
C = [[rnd_f32(-3, 3) for _ in range(8)] for _ in range(16)]
A[15] = [rnd_h(-40, -30, bf) if k % 2 else rnd_h(10, 20, bf) for k in range(16)]
tail += case(4, bf, 16, A, B, C)

# 5: overflow (bf16): C near the top of the range, products pushing the partial sums over and back
bf = True
A = [[rnd_h(-2, 2, bf) for _ in range(16)] for _ in range(16)]
B = [[rnd_h(-2, 2, bf) for _ in range(8)] for _ in range(16)]
C = [[rnd_f32(-2, 2) for _ in range(8)] for _ in range(16)]
for i in range(16):
    if i % 2 == 0:
        A[i][0], A[i][1] = h_of(Fraction(2) ** 126, bf), h_of(-Fraction(2) ** 126, bf)
        for col in range(8):
            B[0][col] = h_of(Fraction(3), bf)
            B[1][col] = h_of(Fraction(3), bf)
        for col in range(8):
            C[i][col] = 0x7F000000 | r.randrange(1 << 23) | (r.randrange(2) << 31)
    elif i % 4 == 1:  # sums that round to infinity
        for col in range(8):
            C[i][col] = 0x7F7FFFFF
        A[i][2] = h_of(Fraction(2) ** 104, bf)
tail += case(5, bf, 16, A, B, C)

# 6: infinities and NaNs (f16)
bf = False
A = [[rnd_h(-3, 3, bf) for _ in range(16)] for _ in range(16)]
B = [[rnd_h(-3, 3, bf) for _ in range(8)] for _ in range(16)]
C = [[rnd_f32(-3, 3) for _ in range(8)] for _ in range(16)]
A[0][3] = 0x7C00  # +inf
A[1][5] = 0xFC00  # -inf
A[2][0], A[2][1] = 0x7C00, 0xFC00  # inf - inf where the B entries have one sign
A[3][7] = 0x7E00  # NaN
B[9][2] = 0x7C00
A[4][9] = 0  # 0 * inf
C[5][1] = 0x7F800000
C[6][6] = 0x7FC00001
C[7][4] = 0xFF800000
A[7][2] = 0x7C00
tail += case(6, bf, 16, A, B, C)

# 7, 8: m16n8k8 (f16 narrow, bf16 wide)
for n, bf, lo, hi in ((7, False, -3, 3), (8, True, -30, 30)):
    A = [[rnd_h(lo, hi, bf) for _ in range(8)] for _ in range(16)]
    B = [[rnd_h(lo, hi, bf) for _ in range(8)] for _ in range(8)]
    C = [[rnd_f32(lo, hi) for _ in range(8)] for _ in range(16)]
    tail += case(n, bf, 8, A, B, C)



def f32_masked(u):
    """a tf32 element: its 13 low fraction bits are ignored"""
    return f32_value(u & ~8191)


def tval(u):
    v = f32_masked(u)
    if not isinstance(v, float) and v is not NAN and v == 0:
        return Z(bool(u >> 31))
    return v


# 9, 10: mma m16n8k8 .tf32 (A rows g / g + 8, k t / t + 4; B k t / t + 4, column g), narrow (some low bits set)
# and with tiny elements (below 2^-53: the fallback)
def tf32_case(n, tiny):
    A = [[rnd_f32(-3, 3) for _ in range(8)] for _ in range(16)]
    B = [[rnd_f32(-3, 3) for _ in range(8)] for _ in range(8)]
    C = [[rnd_f32(-3, 5) for _ in range(8)] for _ in range(16)]
    if tiny:
        for i in range(0, 16, 3):
            A[i][i % 8] = rnd_f32(-70, -60)
    else:
        A = [[x & ~8191 if r.randrange(4) else x for x in row] for row in A]
    a, b, c, o = [], [], [], []
    for l in range(32):
        g, t = l // 4, l % 4
        a += [A[g][t], A[g + 8][t], A[g][t + 4], A[g + 8][t + 4]]
        b += [B[t][g], B[t + 4][g]]
        for (row, col) in ((g, 2 * t), (g, 2 * t + 1), (g + 8, 2 * t), (g + 8, 2 * t + 1)):
            c.append(C[row][col])
            o.append(dot(C[row][col], [(tval(A[row][kk]), tval(B[kk][col])) for kk in range(8)]))
    name = f"k{n}"
    KERNELS.append([f".visible .entry {name}(.param .u64 pa, .param .u64 pb, .param .u64 pc, .param .u64 po)", "{",
            "    .reg .b32 %r<4>; .reg .b32 %A<4>; .reg .b32 %B<2>; .reg .f32 %C<4>; .reg .f32 %D<4>; .reg .b64 %rd<2>;",
            "    mov.u32 %r0, %tid.x;",
            "    ld.param.u64 %rd0, [pa]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
            "    ld.global.v4.b32 {%A0, %A1, %A2, %A3}, [%rd0];",
            "    ld.param.u64 %rd0, [pb]; mul.wide.u32 %rd1, %r0, 8; add.s64 %rd0, %rd0, %rd1;",
            "    ld.global.v2.b32 {%B0, %B1}, [%rd0];",
            "    ld.param.u64 %rd0, [pc]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
            "    ld.global.v4.f32 {%C0, %C1, %C2, %C3}, [%rd0];",
            "    mma.sync.aligned.m16n8k8.row.col.f32.tf32.tf32.f32 {%D0, %D1, %D2, %D3}, {%A0, %A1, %A2, %A3}, {%B0, %B1}, {%C0, %C1, %C2, %C3};",
            "    ld.param.u64 %rd0, [po]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
            "    st.global.v4.f32 [%rd0], {%D0, %D1, %D2, %D3};", "    ret;", "}", ""])
    j = lambda v: "{ " + ", ".join(map(str, v)) + " }"
    return [f".buffer A{n} .u32 = {j(a)};", f".buffer B{n} .u32 = {j(b)};", f".buffer C{n} .u32 = {j(c)};",
            f".buffer O{n} .u32 [128];", f".launch {name} <<< 1, 32 >>> (A{n}, B{n}, C{n}, O{n});",
            f".expect O{n} .u32 = {j(o)};"]


tail += tf32_case(9, False)
tail += tf32_case(10, True)


# 11, 12: wmma m16n16k16 .f32 with f16 (narrow) and bf16 (wide: the fallback) elements, through wmma.load / store
# (A row-major, B column-major, C and D row-major; the fragments' layout is the implementation's)
def wmma_case(n, bf, lo, hi, data=None):
    ty = "bf16" if bf else "f16"
    nr = 4 if bf else 8
    if data:
        A, B, C = data
    else:
        A = [[rnd_h(lo, hi, bf) for _ in range(16)] for _ in range(16)]
        B = [[rnd_h(lo, hi, bf) for _ in range(16)] for _ in range(16)]
        C = [[rnd_f32(lo, hi) for _ in range(16)] for _ in range(16)]
    av = [A[i][k] for i in range(16) for k in range(16)]
    bv = [B[k][col] for col in range(16) for k in range(16)]
    cv = [C[i][col] for i in range(16) for col in range(16)]
    o = [dot(C[i][col], [(val(A[i][k], bf), val(B[k][col], bf)) for k in range(16)]) for i in range(16) for col in range(16)]
    ra = ", ".join(f"%a{i}" for i in range(nr))
    rb = ", ".join(f"%b{i}" for i in range(nr))
    rc = ", ".join(f"%c{i}" for i in range(8))
    rd = ", ".join(f"%d{i}" for i in range(8))
    mty = f"f32.{ty}.{ty}.f32" if bf else "f32.f32"
    name = f"k{n}"
    KERNELS.append([f".visible .entry {name}(.param .u64 pa, .param .u64 pb, .param .u64 pc, .param .u64 po)", "{",
            "    .reg .b32 %a<8>, %b<8>; .reg .f32 %c<8>, %d<8>; .reg .u64 %pa, %pb, %pc, %po;",
            "    ld.param.u64 %pa, [pa]; ld.param.u64 %pb, [pb]; ld.param.u64 %pc, [pc]; ld.param.u64 %po, [po];",
            f"    wmma.load.a.sync.aligned.row.m16n16k16.global.{ty} {{{ra}}}, [%pa];",
            f"    wmma.load.b.sync.aligned.col.m16n16k16.global.{ty} {{{rb}}}, [%pb];",
            f"    wmma.load.c.sync.aligned.row.m16n16k16.global.f32 {{{rc}}}, [%pc];",
            f"    wmma.mma.sync.aligned.row.col.m16n16k16.{mty} {{{rd}}}, {{{ra}}}, {{{rb}}}, {{{rc}}};",
            f"    wmma.store.d.sync.aligned.row.m16n16k16.global.f32 [%po], {{{rd}}};", "    ret;", "}", ""])
    j = lambda v: "{ " + ", ".join(map(str, v)) + " }"
    return [f".buffer A{n} .u16 = {j(av)};", f".buffer B{n} .u16 = {j(bv)};", f".buffer C{n} .u32 = {j(cv)};",
            f".buffer O{n} .u32 [256];", f".launch {name} <<< 1, 32 >>> (A{n}, B{n}, C{n}, O{n});",
            f".expect O{n} .u32 = {j(o)};"]


tail += wmma_case(11, False, -3, 3)
tail += wmma_case(12, True, -30, 30)



def to_f16(v, neg_zero=False):
    """v rounded to nearest even binary16, as bits (beyond the range: infinity)"""
    if v == 0:
        return 0x8000 if neg_zero else 0
    s = 0x8000 if v < 0 else 0
    a = abs(v)
    e = a.numerator.bit_length() - a.denominator.bit_length()
    while Fraction(2) ** e > a:
        e -= 1
    while Fraction(2) ** (e + 1) <= a:
        e += 1
    q = max(e, -14) - 10
    n = a / Fraction(2) ** q
    i = n.numerator // n.denominator
    f = n - i
    if f > Fraction(1, 2) or (f == Fraction(1, 2) and i & 1):
        i += 1
    E = max(e, -14)
    if i >= 1 << 11:
        i >>= 1
        E += 1
    if i < 1 << 10:
        return s | i
    if E > 15:
        return s | 0x7C00
    return s | (E + 15) << 10 | (i - (1 << 10))


def dot16(c, terms):
    """as dot, C an f16 and the result rounded to f16 (canonical NaN 0x7FFF)"""
    cv = val(c, False)
    vals = [cv]
    if cv is NAN:
        return 0x7FFF
    for x, y in terms:
        if x is NAN or y is NAN:
            return 0x7FFF
        xi, yi = isinstance(x, float), isinstance(y, float)
        if xi or yi:
            if (not xi and x == 0) or (not yi and y == 0):
                return 0x7FFF
            vals.append(float("-inf") if sgn(x) != sgn(y) else float("inf"))
        else:
            p = Fraction(x) * Fraction(y)
            vals.append(Z(sgn(x) != sgn(y)) if p == 0 else p)
    infs = [v for v in vals if isinstance(v, float)]
    if infs:
        if any(v > 0 for v in infs) and any(v < 0 for v in infs):
            return 0x7FFF
        return 0xFC00 if infs[0] < 0 else 0x7C00
    total = sum((Fraction(v) for v in vals), Fraction(0))
    if total == 0:
        nonzero = any(not isinstance(v, Z) for v in vals)
        return to_f16(0, not nonzero and all(v._neg for v in vals))
    return to_f16(total)


# 13-15: m16n8k16 / m16n8k8 .f16 accumulators (C / D: row g columns 2t, 2t + 1 in one register, row g + 8 in the
# other): narrow random; ties of binary16 hidden by binary32 (C + 2^-11-ish products land on an f16 midpoint in
# binary32 with a remainder of +-2^-30 deciding the direction); subnormal and overflowing results (k8)
def f16acc_case(n, K, A, B, C):
    a, b, c, o = [], [], [], []
    pk = lambda lo, hi: lo | hi << 16
    for l in range(32):
        g, t = l // 4, l % 4
        a += [pk(A[g][2 * t], A[g][2 * t + 1]), pk(A[g + 8][2 * t], A[g + 8][2 * t + 1])]
        if K == 16:
            a += [pk(A[g][8 + 2 * t], A[g][9 + 2 * t]), pk(A[g + 8][8 + 2 * t], A[g + 8][9 + 2 * t])]
        b += [pk(B[2 * t][g], B[2 * t + 1][g])]
        if K == 16:
            b += [pk(B[8 + 2 * t][g], B[9 + 2 * t][g])]
        c += [pk(C[g][2 * t], C[g][2 * t + 1]), pk(C[g + 8][2 * t], C[g + 8][2 * t + 1])]
        res = [dot16(C[row][col], [(val(A[row][kk], False), val(B[kk][col], False)) for kk in range(K)])
               for (row, col) in ((g, 2 * t), (g, 2 * t + 1), (g + 8, 2 * t), (g + 8, 2 * t + 1))]
        o += [pk(res[0], res[1]), pk(res[2], res[3])]
    na, nb = (4, 2) if K == 16 else (2, 1)
    areg = ", ".join(f"%A{i}" for i in range(na))
    breg = ", ".join(f"%B{i}" for i in range(nb))
    ldA = "ld.global.v4.b32 {%A0, %A1, %A2, %A3}" if na == 4 else "ld.global.v2.b32 {%A0, %A1}"
    ldB = "ld.global.v2.b32 {%B0, %B1}" if nb == 2 else "ld.global.b32 %B0"
    name = f"k{n}"
    KERNELS.append([f".visible .entry {name}(.param .u64 pa, .param .u64 pb, .param .u64 pc, .param .u64 po)", "{",
            "    .reg .b32 %r<4>; .reg .b32 %A<4>; .reg .b32 %B<2>; .reg .b32 %C<2>; .reg .b32 %D<2>; .reg .b64 %rd<2>;",
            "    mov.u32 %r0, %tid.x;",
            f"    ld.param.u64 %rd0, [pa]; mul.wide.u32 %rd1, %r0, {4 * na}; add.s64 %rd0, %rd0, %rd1;",
            f"    {ldA}, [%rd0];",
            f"    ld.param.u64 %rd0, [pb]; mul.wide.u32 %rd1, %r0, {4 * nb}; add.s64 %rd0, %rd0, %rd1;",
            f"    {ldB}, [%rd0];",
            "    ld.param.u64 %rd0, [pc]; mul.wide.u32 %rd1, %r0, 8; add.s64 %rd0, %rd0, %rd1;",
            "    ld.global.v2.b32 {%C0, %C1}, [%rd0];",
            f"    mma.sync.aligned.m16n8k{K}.row.col.f16.f16.f16.f16 {{%D0, %D1}}, {{{areg}}}, {{{breg}}}, {{%C0, %C1}};",
            "    ld.param.u64 %rd0, [po]; mul.wide.u32 %rd1, %r0, 8; add.s64 %rd0, %rd0, %rd1;",
            "    st.global.v2.b32 [%rd0], {%D0, %D1};", "    ret;", "}", ""])
    j = lambda v: "{ " + ", ".join(map(str, v)) + " }"
    return [f".buffer A{n} .u32 = {j(a)};", f".buffer B{n} .u32 = {j(b)};", f".buffer C{n} .u32 = {j(c)};",
            f".buffer O{n} .u32 [64];", f".launch {name} <<< 1, 32 >>> (A{n}, B{n}, C{n}, O{n});",
            f".expect O{n} .u32 = {j(o)};"]


A = [[rnd_h(-3, 3, False) for _ in range(16)] for _ in range(16)]
B = [[rnd_h(-3, 3, False) for _ in range(8)] for _ in range(16)]
C = [[rnd_h(-2, 4, False) if r.randrange(4) else 0 for _ in range(8)] for _ in range(16)]
tail += f16acc_case(13, 16, A, B, C)

A = [[0] * 16 for _ in range(16)]
B = [[h_of(Fraction(1), False)] * 8 for _ in range(16)]
C = [[0] * 8 for _ in range(16)]
for i in range(16):
    base = Fraction(1) + Fraction(i % 4, 1 << 10)  # even and odd last bits
    sg = -1 if i >= 8 else 1
    for col in range(8):
        C[i][col] = h_of(sg * base, False)
    A[i][0] = h_of(sg * Fraction(1, 1 << 11), False)  # to the midpoint
    d = [0, 1, -1, 1][(i // 2) % 4]  # the remainder: none, +, -, +
    if d:
        A[i][1] = h_of(Fraction(1, 1 << 15), False)
        A[i][2] = h_of(d * sg * Fraction(1, 1 << 15), False)
for col in range(8):  # B[2][col] scales the remainder: 2^-15 * 2^-15 = 2^-30
    B[2][col] = h_of(Fraction(1, 1 << 15), False)
    B[1][col] = 0  # (A[i][1] * 0: a zero product)
tail += f16acc_case(14, 16, A, B, C)

A = [[rnd_h(-14, -6, False) for _ in range(8)] for _ in range(16)]
B = [[rnd_h(-14, -6, False) for _ in range(8)] for _ in range(8)]
C = [[rnd_h(-14, -11, False) if r.randrange(2) else (r.randrange(1, 1024) | r.randrange(2) << 15) for _ in range(8)]
     for _ in range(16)]
for i in range(0, 16, 4):  # rows near the top: +-65504 plus products up to 2^12 (some overflow)
    A[i] = [rnd_h(10, 15, False) for _ in range(8)]
    C[i] = [0x7BFF | (0x8000 if r.randrange(4) == 0 else 0) for _ in range(8)]
tail += f16acc_case(15, 8, A, B, C)

# 16: wmma m16n16k16 .f16.f16 (the generic mma with binary16 C / D): rows 0-7 binary16 ties hidden by binary32 as in
# 14, rows 8-15 narrow random
def wmma_f16_case(n):
    return wmma_f16_emit(n, *wmma_f16_ties())


def wmma_f16_ties():
    one = h_of(Fraction(1), False)
    A = [[0] * 16 for _ in range(16)]
    B = [[r.choice([one, h_of(Fraction(-1), False)]) for _ in range(16)] for _ in range(16)]
    C = [[0] * 16 for _ in range(16)]
    for i in range(8):
        for col in range(16):
            b0 = val(B[0][col], False)
            C[i][col] = h_of(b0 * (Fraction(1) + Fraction((i + col) % 4, 1 << 10)), False)
        A[i][0] = h_of(Fraction(1, 1 << 11), False)
        A[i][1] = h_of(Fraction([0, 1, -1, 1, -1, 0, 1, -1][i], 1 << 12) / (1 << 12), False) if i % 5 else 0
    for i in range(8, 16):
        A[i] = [rnd_h(-3, 3, False) for _ in range(16)]
        C[i] = [rnd_h(-2, 4, False) for _ in range(16)]
    return A, B, C


def wmma_f16_emit(n, A, B, C):
    pk = lambda v: [v[2 * i] | v[2 * i + 1] << 16 for i in range(len(v) // 2)]
    av = pk([A[i][k] for i in range(16) for k in range(16)])
    bv = pk([B[k][col] for col in range(16) for k in range(16)])
    cv = pk([C[i][col] for i in range(16) for col in range(16)])
    o = pk([dot16(C[i][col], [(val(A[i][k], False), val(B[k][col], False)) for k in range(16)])
            for i in range(16) for col in range(16)])
    ra = ", ".join(f"%a{i}" for i in range(8))
    rb = ", ".join(f"%b{i}" for i in range(8))
    rc = ", ".join(f"%c{i}" for i in range(4))
    rd = ", ".join(f"%d{i}" for i in range(4))
    name = f"k{n}"
    KERNELS.append([f".visible .entry {name}(.param .u64 pa, .param .u64 pb, .param .u64 pc, .param .u64 po)", "{",
            "    .reg .b32 %a<8>, %b<8>, %c<4>, %d<4>; .reg .u64 %pa, %pb, %pc, %po;",
            "    ld.param.u64 %pa, [pa]; ld.param.u64 %pb, [pb]; ld.param.u64 %pc, [pc]; ld.param.u64 %po, [po];",
            f"    wmma.load.a.sync.aligned.row.m16n16k16.global.f16 {{{ra}}}, [%pa];",
            f"    wmma.load.b.sync.aligned.col.m16n16k16.global.f16 {{{rb}}}, [%pb];",
            f"    wmma.load.c.sync.aligned.row.m16n16k16.global.f16 {{{rc}}}, [%pc];",
            f"    wmma.mma.sync.aligned.row.col.m16n16k16.f16.f16 {{{rd}}}, {{{ra}}}, {{{rb}}}, {{{rc}}};",
            f"    wmma.store.d.sync.aligned.row.m16n16k16.global.f16 [%po], {{{rd}}};", "    ret;", "}", ""])
    j = lambda v: "{ " + ", ".join(map(str, v)) + " }"
    return [f".buffer A{n} .u32 = {j(av)};", f".buffer B{n} .u32 = {j(bv)};", f".buffer C{n} .u32 = {j(cv)};",
            f".buffer O{n} .u32 [128];", f".launch {name} <<< 1, 32 >>> (A{n}, B{n}, C{n}, O{n});",
            f".expect O{n} .u32 = {j(o)};"]


tail += wmma_f16_case(16)


# 17, 18: .f16 accumulators with cancellation, mma.sync m16n8k16 and wmma m16n16k16 .f16.f16: in rows 0-3,
# 1024 a + x - 1024 a with x a random f16 in [1, 2) (B: 1024, 1, 1024 in k 0-2), whose binary32 partial sum 2^20 + x
# loses x's low bits; the exact result is x (a plain binary32 sum would be off by up to 2^-4; strict mode's pairs and
# fast mode's compensated sums must get it exactly). Rows 4-15 narrow random.
def cancel_rows(nk, ncol):
    A = [[0] * nk for _ in range(16)]
    B = [[rnd_h(-3, 3, False) for _ in range(ncol)] for _ in range(nk)]
    C = [[0] * ncol for _ in range(16)]
    big = h_of(Fraction(1024), False)
    for col in range(ncol):
        B[0][col], B[1][col], B[2][col] = big, h_of(Fraction(1), False), big
    for i in range(16):
        if i < 4:
            sg = 0x8000 if i & 1 else 0
            A[i][0] = big | sg
            A[i][1] = rnd_h(0, 0, False)
            A[i][2] = big | (sg ^ 0x8000)
        else:
            A[i] = [rnd_h(-6, -3, False) for _ in range(nk)]
            C[i] = [rnd_h(-2, 2, False) for _ in range(ncol)]
    return A, B, C


tail += f16acc_case(17, 16, *cancel_rows(16, 8))
tail += wmma_f16_emit(18, *cancel_rows(16, 16))

# 19-21: lo itself rounded (strict mode sums the TwoSum errors in binary32 with a bound on that rounding, and checks
# the result's rounding against it): in each row, C in binade 2^e, seven pairs +X ... -X that cancel exactly but
# leave rounding errors of widely different sizes while they are in the partial sums (X from 2^(e - 30) to
# 2^(e + 5), B 1 in k 0-13), and the live part a product 2^(e - 24) (2^(e - 11) for .f16 accumulators) that puts
# the exact sum on a rounding midpoint, plus delta = +-2^-d of that (B[15][col] picks d per column, or 0).
# 19: d 4-8 (most warps pass the check), 20: d 14-22 or delta 0 (ties; most fall back), 21: .f16 accumulators.
def lo_rows(half, ds, ulp=None):
    mb, ulp = (10, ulp or 11) if half else (23, ulp or 24)
    A = [[0] * 16 for _ in range(16)]
    B = [[h_of(Fraction(1), False)] * 8 for _ in range(16)]
    C = [[0] * 8 for _ in range(16)]
    dcol = [r.choice(ds) for _ in range(8)]
    # delta = A[i][15] B[15][col] = 2^(e - ulp + 12 - S) +-2^-(12 + d - S): B[15][col] >= 2^-24 for d - S <= 12
    S = max(0, max(x for x in ds if x is not None) - 12)
    for col in range(8):
        B[14][col] = h_of(Fraction(1, 1 << 12), False)
        d = dcol[col]
        B[15][col] = 0 if d is None else h_of((-1) ** r.randrange(2) * Fraction(1, 1 << (12 + d - S)), False)
    for i in range(16):
        e = r.randrange(-3, 9) if half else r.randrange(0, 11)
        sg = -1 if i % 2 else 1
        for col in range(8):
            v = sg * Fraction(2) ** e * (1 + Fraction(r.randrange(1 << mb), 1 << mb))
            C[i][col] = h_of(v, False) if half else to_f32(v)
        A[i][14] = h_of(sg * Fraction(2) ** (e - ulp + 12), False)
        A[i][15] = h_of(sg * Fraction(2) ** (e - ulp + 12 - S), False)
        xs = []
        for _ in range(7):
            ex = max(-24 + 10, min(15, e + r.randrange(-30, 6)))
            xs.append(h_of((-1) ** r.randrange(2) * Fraction(2) ** ex * (1 + Fraction(r.randrange(1024), 1024)), False))
        order = [(x, 0) for x in xs] + [(x ^ 0x8000, 1) for x in xs]
        first, rest = order[:4], order[4:]
        r.shuffle(rest)
        A[i][:14] = [x for x, _ in first + rest]
    return A, B, C, dcol


A, B, C, _ = lo_rows(False, [4, 5, 6, 7, 8])
tail += case(19, False, 16, A, B, C)
A, B, C, _ = lo_rows(False, [14, 16, 18, 20, 22, None])
tail += case(20, False, 16, A, B, C)
A, B, C, _ = lo_rows(True, [3, 4, 5, 12, 14, None])
tail += f16acc_case(21, 16, A, B, C)

# 22: wmma m16n16k16 .f32 with lo_rows' rows (B's columns and C twice), d from both sets: strict mode's ties with
# lo exact up to a power of two (the granule test, from a row of A and the warp's B) pass; where lo rounded, the
# fallback. 23: wmma narrow random f16 with C zero (as a tile's first product): exact ties, which the granule
# test passes
A, B, C, _ = lo_rows(False, [4, 6, 8, 14, 18, 22, None])
tail += wmma_case(22, False, 0, 0, ([row[:] for row in A], [row + row for row in B], [row + row for row in C]))
A = [[rnd_h(-3, 3, False) for _ in range(16)] for _ in range(16)]
B = [[rnd_h(-3, 3, False) for _ in range(16)] for _ in range(16)]
tail += wmma_case(23, False, 0, 0, (A, B, [[0] * 16 for _ in range(16)]))

# 24: .f16 accumulators with lo_rows' binary32 midpoints (the live product 2^(e - 24)) and lo rounded: a binary32
# tie is far from binary16's rounding boundaries, so strict mode's check passes it whatever lo's error
A, B, C, _ = lo_rows(True, [3, 4, 5, 12, 14, None], 24)
tail += f16acc_case(24, 16, A, B, C)

# 25, 26: wmma m16n16k16 .f16.f16 near binary16 rounding boundaries (also for any cheaper first pass, such as a
# plain binary32 sum with a bound, that strict mode may try there: L16-E379 in llvm/utils/agx-bench/EXPERIMENTS.md).
# 25: lo_rows' binary16 rows (columns twice). 26, by row: an exact zero sum
# (+0) and a sum of -0s; a binary16 midpoint just below a power of two (2^3, 2^-10) with a residue of +-2^-d (B[14]
# per column) or none; 65504 + 16 (a tie to infinity) and its negative, +- residue; subnormal results around 2^-20
# and 2^-24; the default benchmark pattern 1 + i / 8 (exact sums on binary16 midpoints: the lowest-bit test);
# narrow random
A, B, C, _ = lo_rows(True, [3, 4, 5, 12, 14, None])
tail += wmma_f16_emit(25, [row[:] for row in A], [row + row for row in B], [row + row for row in C])


def plain_rows():
    one = h_of(Fraction(1), False)
    B = [[one] * 16 for _ in range(16)]
    for col in range(16):
        d = [None, 2, 6, 10, 12, 14, 16, 20][col % 8]
        B[14][col] = 0 if d is None else h_of((-1) ** (col // 8) * Fraction(1, 1 << d), False)
        B[15][col] = h_of(1 + Fraction(col % 7, 8), False)
    A = [[0] * 16 for _ in range(16)]
    C = [[0] * 16 for _ in range(16)]
    H = lambda v: h_of(Fraction(v), False)
    for k in range(0, 14, 2):
        x = rnd_h(-3, 3, False)
        A[0][k], A[0][k + 1] = x, x ^ 0x8000
    A[1] = [0x8000] * 14 + [0, 0]
    C[1] = [0x8000] * 16
    for i, e in ((2, 3), (3, -10)):
        C[i] = [H(Fraction(2) ** e)] * 16
        A[i][0] = H(-Fraction(2) ** (e - 12))
        A[i][14] = H(Fraction(2) ** (e - 12))
    C[4] = [H(65504)] * 16
    A[4][0], A[4][14] = H(16), H(Fraction(1, 2))
    C[5] = [H(-65504)] * 16
    A[5][0], A[5][1], A[5][14] = H(-8), H(-8), H(Fraction(1, 2))
    C[6] = [H(Fraction(1, 1 << 14))] * 16
    A[6][0], A[6][1], A[6][14] = H(-Fraction(1, 1 << 14)), H(Fraction(3, 1 << 21)), H(Fraction(1, 1 << 10))
    A[7][0], A[7][1], A[7][14] = H(Fraction(1, 1 << 24)), H(Fraction(1, 1 << 23)), H(Fraction(1, 1 << 4))
    for i in range(8, 12):
        A[i] = [H((-1) ** (k % 3 == 0) * (1 + Fraction((i * 16 + k) % 7, 8))) for k in range(16)]
        A[i][14] = 0
        C[i] = [H(16 + Fraction((i + col) % 7, 8)) for col in range(16)]
    for i in range(12, 16):
        A[i] = [rnd_h(-3, 3, False) for _ in range(16)]
        C[i] = [rnd_h(-2, 4, False) for _ in range(16)]
    return A, B, C


tail += wmma_f16_emit(26, *plain_rows())

# 27-30: full-precision data (every significand bit random), whose exact sums often sit on a binary32 tie (f16
# products have 22 bits; ~7% of wmma .f32 outputs): strict mode's first pass cannot settle those, its exact-lo
# second pass does (a granule test from the elements' actual lowest set bits would: L16-E380). 27: wmma .f32 .f16,
# rows 8-15 a binary32 midpoint (C in [1, 2) plus 2^-24) with a residue of
# +-2^-(24 + d) per column or none; 28 / 29: mma.sync m16n8k16 .f32 f16 / bf16; 30: .f16 accumulators
def full_rows(bf, ncol, wide=False):
    A = [[rnd_h(-8, 0, bf) for _ in range(16)] for _ in range(16)]
    B = [[rnd_h(-8, 0, bf) for _ in range(ncol)] for _ in range(16)]
    C = [[rnd_f32(-2, 2) for _ in range(ncol)] for _ in range(16)]
    return A, B, C


A, B, C = full_rows(False, 16)
one = h_of(Fraction(1), False)
for col in range(16):
    B[0][col] = one
    d = [None, 1, 2, 4, 6, 8, 10, 12][col % 8]
    B[1][col] = 0 if d is None else h_of((-1) ** (col // 8) * Fraction(1, 1 << (12 + d)), False)
for i in range(8, 16):
    A[i] = [h_of(Fraction(1, 1 << 24), False), h_of(Fraction(1, 1 << 12), False)] + [0] * 14
    C[i] = [0x3F800000 | r.randrange(1 << 23) for _ in range(16)]
tail += wmma_case(27, False, 0, 0, (A, B, C))
tail += case(28, False, 16, *full_rows(False, 8))
tail += case(29, True, 16, *full_rows(True, 8))
A, B, _ = full_rows(False, 8)
tail += f16acc_case(30, 16, A, B, [[rnd_h(-3, 2, False) for _ in range(8)] for _ in range(16)])

out = [".version 8.0", ".target sm_80", ".address_size 64", ""]
for k in KERNELS:
    out += k
head = ["// ZLUDA: f16 / bf16 mma.sync f32 accumulators, strict mode's binary32-pair sum and its fallback, and tf32 / wmma (generated by "
        "gen_mma_strict.py; expected: exact sums rounded once)"]
open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "mma_strict.ptx"), "w").write("\n".join(head + out + tail) + "\n")
