"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 7: recursion). The PTX is written by hand; Python
only computes the .expect lists.

PTX functions may call themselves, directly or through other functions, and the ISA sets no depth limit (the
implementation's stack size bounds it; CUDA traps on overflow). These programs recurse hundreds of levels deep,
with values that live across the recursive calls, mutual recursion, a .local array in each frame that the callee
writes through a generic pointer, and binary64 values."""
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, ".."))
import refmodel as R  # noqa: E402

OUT = os.path.join(HERE, "..", "cases", "hand")
HDR = ".version 8.0\n.target sm_80\n.address_size 64\n"
M32 = 0xFFFFFFFF


def lst(vals, fmt="0x%X", per=8):
    vals = [fmt % v for v in vals]
    return "{\n" + ",\n".join("    " + ", ".join(vals[i:i + per]) for i in range(0, len(vals), per)) + "\n}"


def write(name, text, *args):
    for a in args:
        assert "@@" in text, name
        text = text.replace("@@", str(a), 1)
    assert "@@" not in text, name
    with open(os.path.join(OUT, name + ".ptx"), "w") as f:
        f.write(text.lstrip("\n"))


# ------------------------------------------------------------------------------------------------ rec_linear
def lin(n):
    # lin(0) = 7; lin(n) = (3 n + lin(n - 1)) ^ n, with n read again after the call
    v = 7
    for k in range(1, n + 1):
        v = ((3 * k + v) & M32) ^ k
    return v


NS = [0, 1, 2, 3, 17, 64, 100, 129, 200, 255, 256, 300, 31, 5, 250, 199]
write("rec_linear", HDR + r"""
// linear recursion hundreds of levels deep (n = 0 .. 300, a different depth in each thread): each level keeps n and
// 3n across its recursive call.
// spec: PTX ISA 7.1 Function Declarations and Definitions, 9.7.12.2 call (a function may call itself; the depth is
// bounded by the implementation's stack only), 9.7.12.4 ret
.func (.param .u32 r) lin(.param .u32 n)
{
    .reg .u32 %n, %t, %v, %m;
    .reg .pred %z;
    ld.param.u32 %n, [n];
    setp.eq.u32 %z, %n, 0;
    mov.u32 %v, 7;
    @%z bra DONE;
    mul.lo.u32 %t, %n, 3;
    sub.u32 %m, %n, 1;
    {
        .param .u32 pn;
        .param .u32 pr;
        st.param.u32 [pn], %m;
        call (pr), lin, (pn);
        ld.param.u32 %v, [pr];
    }
    add.u32 %v, %v, %t;
    xor.b32 %v, %v, %n;
DONE:
    st.param.u32 [r], %v;
    ret;
}

.visible .entry link(.param .u64 p_n, .param .u64 p_out)
{
    .reg .u32 %t, %n, %v;
    .reg .u64 %p, %off;
    mov.u32 %t, %tid.x;
    mul.wide.u32 %off, %t, 4;
    ld.param.u64 %p, [p_n];
    cvta.to.global.u64 %p, %p;
    add.u64 %p, %p, %off;
    ld.global.u32 %n, [%p];
    {
        .param .u32 pn;
        .param .u32 pr;
        st.param.u32 [pn], %n;
        call (pr), lin, (pn);
        ld.param.u32 %v, [pr];
    }
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    add.u64 %p, %p, %off;
    st.global.u32 [%p], %v;
    ret;
}

.buffer N .u32 = @@;
.buffer OUT .u32 [16];
.launch link <<<1, 16>>> (N, OUT);
.expect OUT .u32 = @@;
""", lst(NS, "%d"), lst([lin(n) for n in NS], "0x%08X"))


# ------------------------------------------------------------------------------------------------ rec_mutual
def ev(n):
    return 1 if n == 0 else od(n - 1)


def od(n):
    return 0 if n == 0 else ev(n - 1)


def hh(n):  # h(n) = n < 2 ? n : g(n - 1) + 1; g(n) = n == 0 ? 0 : h(n / 2) * 2 + (n & 1)
    return n if n < 2 else gg(n - 1) + 1


def gg(n):
    return 0 if n == 0 else hh(n // 2) * 2 + (n & 1)


NM = [0, 1, 2, 3, 10, 57, 100, 127, 150, 199, 200, 33, 64, 65, 180, 7]
sys.setrecursionlimit(10000)
write("rec_mutual", HDR + r"""
// mutual recursion: even / odd calling each other n levels deep, and h / g, where g also calls h with n / 2.
// spec: PTX ISA 7.1 Function Declarations and Definitions (a function declared before its definition may be called
// from a function defined earlier), 9.7.12.2 call
.func (.param .u32 r) odd_(.param .u32 n);
.func (.param .u32 r) h_(.param .u32 n);

.func (.param .u32 r) even_(.param .u32 n)
{
    .reg .u32 %n, %v;
    .reg .pred %z;
    ld.param.u32 %n, [n];
    setp.eq.u32 %z, %n, 0;
    mov.u32 %v, 1;
    @%z bra DONE;
    sub.u32 %n, %n, 1;
    call (%v), odd_, (%n);
DONE:
    st.param.u32 [r], %v;
    ret;
}

.func (.param .u32 r) odd_(.param .u32 n)
{
    .reg .u32 %n, %v;
    .reg .pred %z;
    ld.param.u32 %n, [n];
    setp.eq.u32 %z, %n, 0;
    mov.u32 %v, 0;
    @%z bra DONE;
    sub.u32 %n, %n, 1;
    call (%v), even_, (%n);
DONE:
    st.param.u32 [r], %v;
    ret;
}

.func (.param .u32 r) g_(.param .u32 n)
{
    .reg .u32 %n, %v, %b;
    .reg .pred %z;
    ld.param.u32 %n, [n];
    setp.eq.u32 %z, %n, 0;
    mov.u32 %v, 0;
    @%z bra DONE;
    shr.u32 %v, %n, 1;
    call (%v), h_, (%v);
    and.b32 %b, %n, 1;
    mad.lo.u32 %v, %v, 2, %b;
DONE:
    st.param.u32 [r], %v;
    ret;
}

.func (.param .u32 r) h_(.param .u32 n)
{
    .reg .u32 %n, %v;
    .reg .pred %s;
    ld.param.u32 %n, [n];
    setp.lt.u32 %s, %n, 2;
    mov.u32 %v, %n;
    @%s bra DONE;
    sub.u32 %v, %n, 1;
    call (%v), g_, (%v);
    add.u32 %v, %v, 1;
DONE:
    st.param.u32 [r], %v;
    ret;
}

.visible .entry mutual(.param .u64 p_n, .param .u64 p_out)
{
    .reg .u32 %t, %n, %e, %h;
    .reg .u64 %p, %off;
    mov.u32 %t, %tid.x;
    mul.wide.u32 %off, %t, 4;
    ld.param.u64 %p, [p_n];
    cvta.to.global.u64 %p, %p;
    add.u64 %p, %p, %off;
    ld.global.u32 %n, [%p];
    call (%e), even_, (%n);
    call (%h), h_, (%n);
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 8;
    add.u64 %p, %p, %off;
    st.global.v2.u32 [%p], {%e, %h};
    ret;
}

.buffer N .u32 = @@;
.buffer OUT .u32 [32];
.launch mutual <<<1, 16>>> (N, OUT);
.expect OUT .u32 = @@;
""", lst(NM, "%d"), lst([v for n in NM for v in (ev(n), hh(n))], "%d"))


# ------------------------------------------------------------------------------------------------ rec_local_frame
def walk(n, parent):
    arr = [(n * 8 + i) & M32 for i in range(8)]
    v = walk(n - 1, arr) if n > 0 else 0
    if parent is not None:
        parent[n & 7] = (parent[n & 7] + n * 1000) & M32
    return (sum(arr) + v) & M32


NW = [0, 1, 2, 7, 8, 9, 40, 99]
write("rec_local_frame", HDR + r"""
// each frame of a recursive function has its own .local array: the function fills it, passes its generic address
// to the recursive call, the callee adds to one element of its caller's array through that pointer, and the caller
// then sums its array (so frames must not overlap, and a pointer into a caller's frame stays valid in the callee).
// spec: PTX ISA 5.1.4 Local State Space (per-thread, per-call storage), 6.4.1 Generic Addressing, 9.7.9.20 cvta,
// 9.7.12.2 call
.func (.param .u32 r) walk(.param .u32 n, .param .u64 parent)
{
    .local .align 4 .u32 arr[8];
    .reg .u32 %n, %i, %x, %v, %s, %m;
    .reg .u64 %pa, %ga, %par, %q, %off;
    .reg .pred %more, %z, %hasp;
    ld.param.u32 %n, [n];
    ld.param.u64 %par, [parent];
    mov.u64 %pa, arr;
    mov.u32 %i, 0;
FILL:
    mad.lo.u32 %x, %n, 8, %i;
    mul.wide.u32 %off, %i, 4;
    add.u64 %q, %pa, %off;
    st.local.u32 [%q], %x;
    add.u32 %i, %i, 1;
    setp.lt.u32 %more, %i, 8;
    @%more bra FILL;
    setp.eq.u32 %z, %n, 0;
    mov.u32 %v, 0;
    @%z bra LEAF;
    sub.u32 %m, %n, 1;
    cvta.local.u64 %ga, %pa;
    call (%v), walk, (%m, %ga);
LEAF:
    setp.ne.u64 %hasp, %par, 0;
    @!%hasp bra SUM;
    and.b32 %i, %n, 7;
    mul.wide.u32 %off, %i, 4;
    add.u64 %q, %par, %off;
    ld.u32 %x, [%q];
    mad.lo.u32 %x, %n, 1000, %x;
    st.u32 [%q], %x;
SUM:
    mov.u32 %s, %v;
    mov.u32 %i, 0;
ADD:
    mul.wide.u32 %off, %i, 4;
    add.u64 %q, %pa, %off;
    ld.local.u32 %x, [%q];
    add.u32 %s, %s, %x;
    add.u32 %i, %i, 1;
    setp.lt.u32 %more, %i, 8;
    @%more bra ADD;
    st.param.u32 [r], %s;
    ret;
}

.visible .entry walkk(.param .u64 p_n, .param .u64 p_out)
{
    .reg .u32 %t, %n, %v;
    .reg .u64 %p, %off, %zero;
    mov.u32 %t, %tid.x;
    mul.wide.u32 %off, %t, 4;
    ld.param.u64 %p, [p_n];
    cvta.to.global.u64 %p, %p;
    add.u64 %p, %p, %off;
    ld.global.u32 %n, [%p];
    mov.u64 %zero, 0;
    call (%v), walk, (%n, %zero);
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    add.u64 %p, %p, %off;
    st.global.u32 [%p], %v;
    ret;
}

.buffer N .u32 = @@;
.buffer OUT .u32 [8];
.launch walkk <<<1, 8>>> (N, OUT);
.expect OUT .u32 = @@;
""", lst(NW, "%d"), lst([walk(n, None) for n in NW], "0x%08X"))


# ------------------------------------------------------------------------------------------------ rec_f64_pow
def d(x):
    return struct.unpack("<Q", struct.pack("<d", x))[0]


def rpow(x, n):
    if n == 0:
        return d(1.0)
    if n & 1:
        return R.fmul(x, rpow(x, n - 1), "f64")
    h = rpow(x, n >> 1)
    return R.fmul(h, h, "f64")


PX = [(1.0000001, 1000), (0.999, 777), (-1.5, 33), (2.0, 1023), (1.1, 7), (3.0, 0), (-0.5, 1074), (1.0 + 2 ** -52, 4096)]
write("rec_f64_pow", HDR + r"""
// binary64 values in a recursive function: x^n by squaring, x * pow(x, n - 1) for odd n and pow(x, n / 2)^2 for
// even n, each product rounded (mul.rn.f64) in that order; the .f64 parameter and result pass through every frame.
// spec: PTX ISA 9.7.12.2 call (.param .f64 arguments and results), 9.7.4.3 mul.f64
.func (.param .f64 r) rpow(.param .f64 x, .param .u32 n)
{
    .reg .f64 %x, %v;
    .reg .u32 %n, %b, %m;
    .reg .pred %z, %odd;
    ld.param.f64 %x, [x];
    ld.param.u32 %n, [n];
    setp.eq.u32 %z, %n, 0;
    mov.f64 %v, 0d3FF0000000000000;
    @%z bra DONE;
    and.b32 %b, %n, 1;
    setp.ne.u32 %odd, %b, 0;
    @!%odd bra EVEN;
    sub.u32 %m, %n, 1;
    call (%v), rpow, (%x, %m);
    mul.rn.f64 %v, %x, %v;
    bra DONE;
EVEN:
    shr.u32 %m, %n, 1;
    call (%v), rpow, (%x, %m);
    mul.rn.f64 %v, %v, %v;
DONE:
    st.param.f64 [r], %v;
    ret;
}

.visible .entry powk(.param .u64 p_x, .param .u64 p_n, .param .u64 p_out)
{
    .reg .u32 %t, %n;
    .reg .f64 %x, %v;
    .reg .u64 %p, %off;
    mov.u32 %t, %tid.x;
    mul.wide.u32 %off, %t, 4;
    ld.param.u64 %p, [p_n];
    cvta.to.global.u64 %p, %p;
    add.u64 %p, %p, %off;
    ld.global.u32 %n, [%p];
    mul.wide.u32 %off, %t, 8;
    ld.param.u64 %p, [p_x];
    cvta.to.global.u64 %p, %p;
    add.u64 %p, %p, %off;
    ld.global.f64 %x, [%p];
    call (%v), rpow, (%x, %n);
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    add.u64 %p, %p, %off;
    st.global.f64 [%p], %v;
    ret;
}

.buffer X .f64 = @@;
.buffer N .u32 = @@;
.buffer OUT .f64 [8];
.launch powk <<<1, 8>>> (X, N, OUT);
.expect OUT .f64 = @@;
""", lst([d(x) for x, _ in PX], "0d%016X", 4), lst([n for _, n in PX], "%d"),
      lst([rpow(d(x), n) for x, n in PX], "0d%016X", 4))
