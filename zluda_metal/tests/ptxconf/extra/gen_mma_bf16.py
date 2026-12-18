#!/usr/bin/env python3
"""Writes mma_bf16.ptx: mma.sync.m16n8k16.row.col.f32.bf16.bf16.f32 on random fragments in three ranges, the
expected results the exact sums rounded once to binary32 (what strict mode computes; the fast modes are within a few
ulp). Case 0: every value at least 2^-12 in magnitude (the fast modes' sum without subnormal tests, matrix.inc
mx_mma_h_fast). Case 1: tiny and subnormal bf16 elements, some rows and columns all tiny (subnormal products and
results: the fallback with the tests). Case 2: C values near the bottom of the normal range and subnormal, A rows of
zeros. Fragment layout as in gen_mma_i8.py (A registers: row g k 2t, 2t + 1; row g + 8; row g k 8 + 2t..; row g + 8
k 8 + 2t..; B registers: column g k 2t, 2t + 1 and k 8 + 2t..; C / D: row g columns 2t, 2t + 1, row g + 8 likewise).
The kernels have no other floating point instruction, so the mma's own mode (keep subnormals, instruction_mode_to_global
_mode) is the kernel's. The software Metal device's fast mode flushes binary32 subnormals as Apple's GPU does, so case
1 is for the AGX backend and strict mode there."""
import os, random
from fractions import Fraction

r = random.Random(4321)


def bf16_value(h):
    s, e, m = h >> 15, (h >> 7) & 255, h & 127
    v = Fraction(m, 128) * Fraction(2) ** -126 if e == 0 else (1 + Fraction(m, 128)) * Fraction(2) ** (e - 127)
    return -v if s else v


def f32_value(u):
    s, e, m = u >> 31, (u >> 23) & 255, u & 0x7FFFFF
    v = Fraction(m, 1 << 23) * Fraction(2) ** -126 if e == 0 else (1 + Fraction(m, 1 << 23)) * Fraction(2) ** (e - 127)
    return -v if s else v


def to_f32(v):
    """v rounded to nearest even binary32 (finite here), as bits"""
    if v == 0:
        return 0
    s = 1 << 31 if v < 0 else 0
    a = abs(v)
    e = a.numerator.bit_length() - a.denominator.bit_length()
    while Fraction(2) ** e > a:
        e -= 1
    while Fraction(2) ** (e + 1) <= a:
        e += 1
    q = max(e, -126) - 23  # the spacing 2^q at a's binade (subnormals: 2^-149)
    n = a / Fraction(2) ** q
    i = n.numerator // n.denominator
    f = n - i
    if f > Fraction(1, 2) or (f == Fraction(1, 2) and i & 1):
        i += 1
    if i == 0:
        return s
    # re-encode the multiple i 2^q
    E = max(e, -126)
    if i >= 1 << 24:
        i >>= 1
        E += 1
    if i < 1 << 23:
        return s | i  # subnormal
    assert E <= 127
    return s | (E + 127) << 23 | (i - (1 << 23))


def rnd_bf16(lo, hi):
    s = r.randrange(2)
    e = r.randrange(lo, hi + 1)
    m = r.randrange(128)
    return s << 15 | (e + 127) << 7 | m


def tiny_bf16():
    s = r.randrange(2)
    if r.randrange(2):
        return s << 15 | r.randrange(1, 128)  # subnormal
    return s << 15 | r.randrange(1, 40) << 7 | r.randrange(128)  # 2^-126 .. 2^-88


def rnd_f32(lo, hi):
    return r.randrange(2) << 31 | (r.randrange(lo, hi + 1) + 127) << 23 | r.randrange(1 << 23)


out = [".version 8.0", ".target sm_80", ".address_size 64", ""]
tail = []
for n in range(3):
    k = f"k{n}"
    out += [f".visible .entry {k}(.param .u64 pa, .param .u64 pb, .param .u64 pc, .param .u64 po)", "{",
            "    .reg .b32 %r<4>; .reg .b32 %A<4>; .reg .b32 %B<2>; .reg .f32 %C<4>; .reg .f32 %D<4>; .reg .b64 %rd<2>;",
            "    mov.u32 %r0, %tid.x;",
            "    ld.param.u64 %rd0, [pa]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
            "    ld.global.v4.b32 {%A0, %A1, %A2, %A3}, [%rd0];",
            "    ld.param.u64 %rd0, [pb]; mul.wide.u32 %rd1, %r0, 8; add.s64 %rd0, %rd0, %rd1;",
            "    ld.global.v2.b32 {%B0, %B1}, [%rd0];",
            "    ld.param.u64 %rd0, [pc]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
            "    ld.global.v4.f32 {%C0, %C1, %C2, %C3}, [%rd0];",
            "    mma.sync.aligned.m16n8k16.row.col.f32.bf16.bf16.f32 {%D0, %D1, %D2, %D3}, {%A0, %A1, %A2, %A3}, {%B0, %B1}, {%C0, %C1, %C2, %C3};",
            "    ld.param.u64 %rd0, [po]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
            "    st.global.v4.f32 [%rd0], {%D0, %D1, %D2, %D3};", "    ret;", "}", ""]
    if n == 0:
        A = [[rnd_bf16(-12, 12) for _ in range(16)] for _ in range(16)]
        B = [[rnd_bf16(-12, 12) for _ in range(8)] for _ in range(16)]
        C = [[rnd_f32(-12, 12) for _ in range(8)] for _ in range(16)]
    elif n == 1:
        # rows 0-3 and columns 0-1 all tiny (products below 2^-176: subnormal or zero sums), the rest mixed
        A = [[tiny_bf16() if i < 4 or r.randrange(3) == 0 else rnd_bf16(-20, 4) for _ in range(16)] for i in range(16)]
        B = [[tiny_bf16() if j < 2 or r.randrange(3) == 0 else rnd_bf16(-20, 4) for j in range(8)] for _ in range(16)]
        # products of a tiny A and an ordinary B land around 2^-140 .. 2^-84: C small too, so they count
        C = [[rnd_f32(-125, -100) if r.randrange(2) else 0 for _ in range(8)] for _ in range(16)]
    else:
        A = [[0 if i % 2 == 0 else rnd_bf16(-70, -60) for _ in range(16)] for i in range(16)]
        B = [[rnd_bf16(-70, -60) for _ in range(8)] for _ in range(16)]
        C = [[rnd_f32(-126, -110) for _ in range(8)] for _ in range(16)]
        C = [[(x & 0x807FFFFF) if r.randrange(3) == 0 else x for x in row] for row in C]  # some subnormal C
    a, b, c, o = [], [], [], []
    pk = lambda lo, hi: lo | hi << 16
    for l in range(32):
        g, t = l // 4, l % 4
        a += [pk(A[g][2*t], A[g][2*t+1]), pk(A[g+8][2*t], A[g+8][2*t+1]),
              pk(A[g][8+2*t], A[g][9+2*t]), pk(A[g+8][8+2*t], A[g+8][9+2*t])]
        b += [pk(B[2*t][g], B[2*t+1][g]), pk(B[8+2*t][g], B[9+2*t][g])]
        for (row, col) in ((g, 2*t), (g, 2*t+1), (g+8, 2*t), (g+8, 2*t+1)):
            c.append(C[row][col])
            d = f32_value(C[row][col]) + sum(bf16_value(A[row][kk]) * bf16_value(B[kk][col]) for kk in range(16))
            o.append(to_f32(d))
    j = lambda v: "{ " + ", ".join(map(str, v)) + " }"
    tail += [f".buffer A{n} .u32 = {j(a)};", f".buffer B{n} .u32 = {j(b)};", f".buffer C{n} .u32 = {j(c)};",
             f".buffer O{n} .u32 [128];", f".launch {k} <<< 1, 32 >>> (A{n}, B{n}, C{n}, O{n});",
             f".expect O{n} .u32 = {j(o)};"]
head = ["// ZLUDA: bf16 mma.sync m16n8k16 in three ranges (generated by gen_mma_bf16.py; expected: exact sums rounded once)"]
open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "mma_bf16.ptx"), "w").write("\n".join(head + out + tail) + "\n")
