"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 6: memory access forms and module structure). The
PTX is written by hand; Python only computes the .expect lists."""
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "cases", "hand")
HDR = ".version 8.0\n.target sm_80\n.address_size 64\n"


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


# ------------------------------------------------------------------------------------------- bytes_unaligned
# input: 64 bytes; thread t (0..15) reads byte 4t+1 (ld.global.nc.s8, sign-extended), halfword at 4t+2
# (ld.global.nc.u16), and writes: byte at odd offset 3t+1 of OUT8, a halfword at 2-byte offset 2(2t+1) of OUT16,
# and a v4.u8 at 4t of OUTV
src = bytes((i * 37 + 11) & 0xFF for i in range(64))
out8 = bytearray(64)
out16 = bytearray(128)
outv = bytearray(64)
outw = []
for t in range(16):
    b = src[4 * t + 1]
    sb = b - 256 if b & 0x80 else b
    h = src[4 * t + 2] | (src[4 * t + 3] << 8)
    out8[3 * t + 1] = (sb + t) & 0xFF
    struct.pack_into("<H", out16, 2 * (2 * t + 1), (h ^ 0x5A5A) & 0xFFFF)
    outv[4 * t:4 * t + 4] = bytes([(sb & 0xFF), t, h & 0xFF, (h >> 8) & 0xFF])
    outw.append(sb & 0xFFFFFFFF)
write("bytes_unaligned", HDR + r"""
// sub-word accesses: ld.global.nc.s8 (sign-extended to 32 bits), ld.global.nc.u16 at a 2-byte aligned odd-word
// offset, st.global.u8 at odd byte offsets next to other threads' bytes, st.global.u16 at 2 (mod 4), and a
// st.global.v4.u8 vector; bytes no thread writes must keep their value.
// spec: PTX ISA 9.7.9.8 ld (.nc: read-only for the kernel's lifetime; .s8 sign-extends to the register width),
// 9.7.9.9 st (stores of the low bits of a wider register), 5.4.5 vectors (.v4 .u8)
.visible .entry bytes(.param .u64 p_src, .param .u64 p_o8, .param .u64 p_o16, .param .u64 p_ov, .param .u64 p_ow)
{
    .reg .u32 %t, %w, %x, %h;
    .reg .s32 %sb;
    .reg .u16 %b0, %b1, %b2, %b3;
    .reg .u64 %s, %o, %off;
    mov.u32 %t, %tid.x;
    ld.param.u64 %s, [p_src];
    cvta.to.global.u64 %s, %s;
    mul.wide.u32 %off, %t, 4;
    add.u64 %s, %s, %off;
    ld.global.nc.s8 %sb, [%s+1];
    ld.global.nc.u16 %b2, [%s+2];
    cvt.u32.u16 %h, %b2;
    // OUT8[3t + 1] = sb + t
    ld.param.u64 %o, [p_o8];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 3;
    add.u64 %o, %o, %off;
    add.s32 %x, %sb, %t;
    st.global.u8 [%o+1], %x;
    // OUT16[2t + 1] = h ^ 0x5A5A
    ld.param.u64 %o, [p_o16];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 4;
    add.u64 %o, %o, %off;
    xor.b32 %x, %h, 0x5A5A;
    st.global.u16 [%o+2], %x;
    // OUTV[4t..4t+3] = {sb, t, h lo, h hi}
    ld.param.u64 %o, [p_ov];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 4;
    add.u64 %o, %o, %off;
    cvt.u16.u32 %b0, %sb;
    cvt.u16.u32 %b1, %t;
    and.b32 %x, %h, 0xFF;
    cvt.u16.u32 %b2, %x;
    shr.u32 %x, %h, 8;
    cvt.u16.u32 %b3, %x;
    st.global.v4.u8 [%o], {%b0, %b1, %b2, %b3};
    // OUTW[t] = sign-extended byte
    ld.param.u64 %o, [p_ow];
    cvta.to.global.u64 %o, %o;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %sb;
    ret;
}

.buffer SRC .u8 = @@;
.buffer O8 .u8 [64];
.buffer O16 .u8 [128];
.buffer OV .u8 [64];
.buffer OW .u32 [16];
.launch bytes <<<1, 16>>> (SRC, O8, O16, OV, OW);
.expect O8 .u8 = @@;
.expect O16 .u8 = @@;
.expect OV .u8 = @@;
.expect OW .u32 = @@;
""", lst(src, "0x%02X", 16), lst(out8, "0x%02X", 16), lst(out16, "0x%02X", 16), lst(outv, "0x%02X", 16),
      lst(outw, "0x%08X"))

# ---------------------------------------------------------------------------------------- two_kernels_global
N = 96
table = [0] * N
for i in range(N):
    table[i] = (i * i + 7) & 0xFFFFFFFF
pref = []
acc = 0
for i in range(N):
    acc = (acc + table[i]) & 0xFFFFFFFF
    pref.append(acc)
out = [(pref[i] ^ (i << 8)) & 0xFFFFFFFF for i in range(N)]
write("two_kernels_global", HDR + r"""
// two kernels of one module share a .global array and a .global counter: the first fills the array and counts
// its threads with atom.add; the second, launched after it, reads both (a later launch sees an earlier one's writes)
// and computes prefix sums of the array from a .shared copy.
// spec: PTX ISA 5.1.2 Global State Space (module-scope variables keep their values across launches),
// 9.7.13.5 atom, 5.1.5 Shared State Space, 9.7.13.4 bar.sync
.global .align 4 .u32 tab[96];
.global .align 4 .u32 filled;

.visible .entry fill()
{
    .reg .u32 %t, %v, %old;
    .reg .u64 %p, %off;
    mov.u32 %t, %tid.x;
    mad.lo.u32 %v, %t, %t, 7;
    mov.u64 %p, tab;
    mul.wide.u32 %off, %t, 4;
    add.u64 %p, %p, %off;
    st.global.u32 [%p], %v;
    atom.global.add.u32 %old, [filled], 1;
    ret;
}

.visible .entry scan(.param .u64 p_out)
{
    .shared .align 4 .u32 sh[96];
    .reg .u32 %t, %v, %acc, %i, %n, %x;
    .reg .u64 %p, %off, %s, %o;
    .reg .pred %q;
    mov.u32 %t, %tid.x;
    mul.wide.u32 %off, %t, 4;
    mov.u64 %p, tab;
    add.u64 %p, %p, %off;
    ld.global.u32 %v, [%p];
    mov.u64 %s, sh;
    add.u64 %p, %s, %off;
    st.shared.u32 [%p], %v;
    bar.sync 0;
    mov.u32 %acc, 0;
    mov.u32 %i, 0;
LOOP:
    mul.wide.u32 %off, %i, 4;
    add.u64 %p, %s, %off;
    ld.shared.u32 %x, [%p];
    add.u32 %acc, %acc, %x;
    add.u32 %i, %i, 1;
    setp.le.u32 %q, %i, %t;
    @%q bra LOOP;
    shl.b32 %x, %t, 8;
    xor.b32 %acc, %acc, %x;
    ld.global.u32 %n, [filled];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 4;
    add.u64 %p, %o, %off;
    st.global.u32 [%p], %acc;
    setp.ne.u32 %q, %t, 0;
    @%q bra DONE;
    st.global.u32 [%o+384], %n;
DONE:
    ret;
}

.buffer OUT .u32 [97];
.launch fill <<<1, 96>>> ();
.launch scan <<<1, 96>>> (OUT);
.expect OUT .u32 = @@;
""", lst(out + [N], "0x%08X"))

# ------------------------------------------------------------------------------------------------ recursion
def fib(n):
    return n if n < 2 else fib(n - 1) + fib(n - 2)


REC_MODULE = r"""
// a recursive .func (each call has its own parameters and registers): fib(n) for n = tid.x.
// spec: PTX ISA 7.1 Function Declarations and Definitions, 9.7.12.2 call (a function may call itself; the ISA
// sets no depth limit), 9.7.12.4 ret
.func (.param .u32 r) fib(.param .u32 n)
{
    .reg .u32 %n, %a, %b, %m;
    .reg .pred %small;
    ld.param.u32 %n, [n];
    setp.lt.u32 %small, %n, 2;
    @%small bra BASE;
    sub.u32 %m, %n, 1;
    {
        .param .u32 pn;
        .param .u32 pr;
        st.param.u32 [pn], %m;
        call (pr), fib, (pn);
        ld.param.u32 %a, [pr];
    }
    sub.u32 %m, %n, 2;
    {
        .param .u32 pn;
        .param .u32 pr;
        st.param.u32 [pn], %m;
        call (pr), fib, (pn);
        ld.param.u32 %b, [pr];
    }
    add.u32 %n, %a, %b;
BASE:
    st.param.u32 [r], %n;
    ret;
}

.visible .entry fibk(.param .u64 p_out)
{
    .reg .u32 %t, %v;
    .reg .u64 %o, %off;
    mov.u32 %t, %tid.x;
    {
        .param .u32 pn;
        .param .u32 pr;
        st.param.u32 [pn], %t;
        call (pr), fib, (pn);
        ld.param.u32 %v, [pr];
    }
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 4;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
    ret;
}

"""
REC = "@@\n" + REC_MODULE + """
.buffer OUT .u32 [@@];
.launch fibk <<<1, @@>>> (OUT);
.expect OUT .u32 = @@;
"""
# fib(0) .. fib(9), and fib(0) .. fib(15) (recursion 15 levels deep)
write("recursion", HDR + REC, "// fib(0) .. fib(9)", 10, 10, lst([fib(n) for n in range(10)]))
write("recursion_deep", HDR + REC, "// fib(0) .. fib(15)", 16, 16, lst([fib(n) for n in range(16)]))
