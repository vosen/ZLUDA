"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 5: binary64 in whole programs). The PTX is written
by hand; Python only computes the .expect lists, with refmodel.py (the ISA's rounding, evaluated exactly).

On the Metal path every binary64 operation becomes integer code (air_lower's softF64), so these programs put double
values through everything that has to carry them: loop phis, .const tables with initializers, .local and .shared
arrays, vector loads and stores, kernel and function parameters, mov.b64 packing, atomics and CAS loops, and
rounding modes that change from one instruction to the next, binary32 and binary64 mixed."""
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, ".."))
import refmodel as R  # noqa: E402

OUT = os.path.join(HERE, "..", "cases", "hand")
HDR = ".version 8.0\n.target sm_80\n.address_size 64\n"


def lst(vals, fmt="0x%X", per=4):
    vals = [fmt % v if not isinstance(v, str) else v for v in vals]
    return "{\n" + ",\n".join("    " + ", ".join(vals[i:i + per]) for i in range(0, len(vals), per)) + "\n}"


def write(name, text, *args):
    for a in args:
        assert "@@" in text, name
        text = text.replace("@@", str(a), 1)
    assert "@@" not in text, name
    with open(os.path.join(OUT, name + ".ptx"), "w") as f:
        f.write(text.lstrip("\n"))


def d(x):
    """bits of a Python float (binary64)"""
    return struct.unpack("<Q", struct.pack("<d", x))[0]


def f(x):
    return struct.unpack("<I", struct.pack("<f", x))[0]


def D(bits):
    return "0d%016X" % bits


def F32(bits):
    return "0f%08X" % bits


def ok(v):
    assert v is not None and v != R.NAN, v
    return v


# ------------------------------------------------------------------------------------------------ f64_horner
COEF = [1.5, -0.3125, 2.0 / 3.0, -1e-3, 7.25, -0.1]
SCALE = 1.0 / 3.0
xs = [(-1) ** i * (0.75 + i * 0.37) for i in range(64)]
xs[5] = 2.2250738585072014e-308  # the smallest normal: x * scale is subnormal
xs[9] = 0.0
outs = []
for x in xs:
    s = ok(R.fmul(d(x), d(SCALE), "f64"))
    acc = d(0.0)
    for c in COEF:
        acc = ok(R.ffma(acc, s, d(c), "f64"))
    outs.append(acc)
write("f64_horner", HDR + r"""
// binary64 Horner evaluation: a .const table of doubles with an initializer, read with a run-time address in a
// loop whose accumulator is a phi; a .f64 kernel parameter; mul.rn and fma.rn (one rounding).
// spec: PTX ISA 9.7.4.4 fma.f64 (a*b+c in infinite precision, rounded once), 9.7.4.3 mul.f64,
// 5.1.3 Constant State Space (initializers), 5.1.6.1 kernel parameters
.const .align 8 .f64 coef[6] = {@@};

.visible .entry horner(.param .u64 p_out, .param .u64 p_x, .param .f64 p_scale)
{
    .reg .u32 %t, %k;
    .reg .u64 %o, %px, %off, %c;
    .reg .f64 %x, %acc, %cf, %s;
    .reg .pred %p;
    mov.u32 %t, %tid.x;
    mul.wide.u32 %off, %t, 8;
    ld.param.u64 %px, [p_x];
    cvta.to.global.u64 %px, %px;
    add.u64 %px, %px, %off;
    ld.global.f64 %x, [%px];
    ld.param.f64 %s, [p_scale];
    mul.rn.f64 %x, %x, %s;
    mov.f64 %acc, 0d0000000000000000;
    mov.u32 %k, 0;
    mov.u64 %c, coef;
LOOP:
    ld.const.f64 %cf, [%c];
    fma.rn.f64 %acc, %acc, %x, %cf;
    add.u64 %c, %c, 8;
    add.u32 %k, %k, 1;
    setp.lt.u32 %p, %k, 6;
    @%p bra LOOP;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    add.u64 %o, %o, %off;
    st.global.f64 [%o], %acc;
    ret;
}

.buffer X .f64 = @@;
.buffer OUT .f64 [64];
.launch horner <<<1, 64>>> (OUT, X, @@);
.expect OUT .f64 = @@;
""", ", ".join(D(d(c)) for c in COEF), lst([D(d(x)) for x in xs]), D(d(SCALE)), lst([D(v) for v in outs]))

# ------------------------------------------------------------------------------------------ f64_local_shared
TENTH = d(0.1)
outs = []
sums = []
for t in range(128):
    buf = [ok(R.fmul(R.i2f(t * 8 + j, "u32", "f64", "rn"), TENTH, "f64")) for j in range(8)]
    s = d(0.0)
    for j in range(7, -1, -1):
        s = ok(R.fadd(s, buf[j], "f64"))
    sums.append(s)
sh = list(sums)
st = 64
while st:
    for t in range(st):
        sh[t] = ok(R.fadd(sh[t], sh[t + st], "f64"))
    st >>= 1
outs = sums + [sh[0]]
write("f64_local_shared", HDR + r"""
// doubles in .local and .shared memory: each thread fills a .local array of 8 doubles (cvt.rn.f64.u32, mul.rn by
// 0.1), sums it backwards, then the block adds the 128 sums in a .shared tree with bar.sync between levels.
// spec: PTX ISA 5.1.4 Local State Space, 5.1.5 Shared State Space, 9.7.9.8 ld / 9.7.9.9 st .f64,
// 9.7.4.1 add.f64, 9.7.9.21 cvt (integer to float, .rn), 9.7.13.4 bar.sync
.visible .entry lsum(.param .u64 p_out)
{
    .local .align 8 .f64 buf[8];
    .shared .align 8 .f64 sh[128];
    .reg .u32 %t, %j, %v, %s;
    .reg .u64 %b, %p, %off, %o, %sb, %sp, %sq;
    .reg .f64 %x, %sum, %y;
    .reg .pred %q, %act;
    mov.u32 %t, %tid.x;
    mov.u64 %b, buf;
    mov.u32 %j, 0;
FILL:
    mad.lo.u32 %v, %t, 8, %j;
    cvt.rn.f64.u32 %x, %v;
    mul.rn.f64 %x, %x, 0d3FB999999999999A;
    mul.wide.u32 %off, %j, 8;
    add.u64 %p, %b, %off;
    st.local.f64 [%p], %x;
    add.u32 %j, %j, 1;
    setp.lt.u32 %q, %j, 8;
    @%q bra FILL;
    mov.f64 %sum, 0d0000000000000000;
    mov.u32 %j, 8;
SUM:
    sub.u32 %j, %j, 1;
    mul.wide.u32 %off, %j, 8;
    add.u64 %p, %b, %off;
    ld.local.f64 %x, [%p];
    add.rn.f64 %sum, %sum, %x;
    setp.ne.u32 %q, %j, 0;
    @%q bra SUM;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 8;
    add.u64 %p, %o, %off;
    st.global.f64 [%p], %sum;
    mov.u64 %sb, sh;
    add.u64 %sp, %sb, %off;
    st.shared.f64 [%sp], %sum;
    bar.sync 0;
    mov.u32 %s, 64;
TREE:
    setp.lt.u32 %act, %t, %s;
    @!%act bra SKIP;
    mul.wide.u32 %off, %s, 8;
    add.u64 %sq, %sp, %off;
    ld.shared.f64 %x, [%sp];
    ld.shared.f64 %y, [%sq];
    add.rn.f64 %x, %x, %y;
    st.shared.f64 [%sp], %x;
SKIP:
    bar.sync 0;
    shr.u32 %s, %s, 1;
    setp.ne.u32 %q, %s, 0;
    @%q bra TREE;
    setp.ne.u32 %q, %t, 0;
    @%q bra DONE;
    ld.shared.f64 %x, [%sb];
    st.global.f64 [%o+1024], %x;
DONE:
    ret;
}

.buffer OUT .f64 [129];
.launch lsum <<<1, 128>>> (OUT);
.expect OUT .f64 = @@;
""", lst([D(v) for v in outs]))

# -------------------------------------------------------------------------------------------- f64_conv_bits
pairs = [(1.5, -2.5), (-0.1, 1e300), (3.0e-310, -7.75), (2.0 ** 70 + 2.0 ** 18, 123456789.5), (-0.0, 0.5),
         (float("inf"), -1.0e20), (1.0 / 3.0, -2147483648.6), (65504.25, 4.5e15 + 0.5)]
A = [d(a) for a, _ in pairs]
B = [d(b) for _, b in pairs]
rows = []
for a, b in zip(A, B):
    r = []
    r.append(R.f2f(a, "f64", "f32", "rn"))            # cvt.rn.f32.f64
    r.append(R.f2f(a, "f64", "f32", "rz"))            # cvt.rz.f32.f64
    r.append(R.f2i(b, "f64", "s32", "rzi"))           # cvt.rzi.s32.f64
    r.append(R.f2i(b, "f64", "u32", "rpi"))           # cvt.rpi.u32.f64 (saturating)
    rows.append(r)
rows64 = []
for a, b in zip(A, B):
    r = []
    f32 = R.f2f(a, "f64", "f32", "rn")
    r.append(R.f2f(f32, "f32", "f64"))                # cvt.f64.f32 (exact)
    l = R.f2i(b, "f64", "s64", "rni")                 # cvt.rni.s64.f64
    r.append(l)
    r.append(R.i2f(l, "s64", "f64", "rm"))            # cvt.rm.f64.s64
    r.append(R.f2f_int(a, "f64", "rmi"))              # cvt.rmi.f64.f64
    r.append(R.f2f_int(b, "f64", "rpi"))              # cvt.rpi.f64.f64
    r.append(a ^ (1 << 63))                           # mov.b64 split, flip the sign word, join
    r.append(R.fminmax(a, b, "f64", False))           # min.f64
    r.append(R.fminmax(a, b, "f64", True))            # max.f64
    r.append(a & ~(1 << 63))                          # abs.f64
    r.append(R.fneg(b, "f64"))                        # neg.f64
    fin = R.testp("finite", a, "f64")
    sub = R.testp("subnormal", a, "f64")
    r.append(d(1.0) if fin else d(-1.0))              # testp.finite + selp.f64
    r.append(1 if sub else 0)                         # testp.subnormal + selp.u64
    rows64.append(r)
for r in rows + rows64:
    for v in r:
        ok(v)
write("f64_conv_bits", HDR + r"""
// binary64 conversions and bit handling: ld/st.global.v2.f64, cvt to and from f32 / s32 / u32 / s64 in each
// rounding mode, cvt.rmi / rpi.f64.f64, mov.b64 {lo, hi} unpacking and packing, min / max / abs / neg,
// testp.finite / subnormal with selp.
// spec: PTX ISA 9.7.9.21 cvt (float to integer: saturating; integer to float; float to float), 9.7.9.10 mov
// (vector unpack / pack), 9.7.4.9 min / 9.7.4.10 max (-0.0 < +0.0), 9.7.4.6 abs, 9.7.4.7 neg, 9.7.4.2 testp
.visible .entry conv(.param .u64 p_out32, .param .u64 p_out64, .param .u64 p_in)
{
    .reg .u32 %t, %lo, %hi, %i, %u;
    .reg .u64 %o, %q, %p, %off, %l, %z;
    .reg .f32 %f, %g;
    .reg .f64 %a, %b, %c, %e, %n, %m, %x;
    .reg .pred %fin, %sub;
    mov.u32 %t, %tid.x;
    ld.param.u64 %p, [p_in];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 16;
    add.u64 %p, %p, %off;
    ld.global.v2.f64 {%a, %b}, [%p];
    ld.param.u64 %o, [p_out32];
    cvta.to.global.u64 %o, %o;
    add.u64 %o, %o, %off;
    cvt.rn.f32.f64 %f, %a;
    cvt.rz.f32.f64 %g, %a;
    cvt.rzi.s32.f64 %i, %b;
    cvt.rpi.u32.f64 %u, %b;
    st.global.v4.b32 [%o], {%f, %g, %i, %u};
    ld.param.u64 %q, [p_out64];
    cvta.to.global.u64 %q, %q;
    mul.wide.u32 %off, %t, 96;
    add.u64 %q, %q, %off;
    cvt.f64.f32 %c, %f;
    cvt.rni.s64.f64 %l, %b;
    st.global.v2.b64 [%q], {%c, %l};
    cvt.rm.f64.s64 %c, %l;
    cvt.rmi.f64.f64 %e, %a;
    st.global.v2.f64 [%q+16], {%c, %e};
    cvt.rpi.f64.f64 %e, %b;
    mov.b64 {%lo, %hi}, %a;
    xor.b32 %hi, %hi, 0x80000000;
    mov.b64 %n, {%lo, %hi};
    st.global.v2.f64 [%q+32], {%e, %n};
    min.f64 %m, %a, %b;
    max.f64 %x, %a, %b;
    st.global.v2.f64 [%q+48], {%m, %x};
    abs.f64 %m, %a;
    neg.f64 %x, %b;
    st.global.v2.f64 [%q+64], {%m, %x};
    testp.finite.f64 %fin, %a;
    testp.subnormal.f64 %sub, %a;
    selp.f64 %m, 0d3FF0000000000000, 0dBFF0000000000000, %fin;
    selp.u64 %z, 1, 0, %sub;
    st.global.v2.b64 [%q+80], {%m, %z};
    ret;
}

.buffer IN .f64 = @@;
.buffer O32 .b32 [32];
.buffer O64 .b64 [96];
.launch conv <<<1, 8>>> (O32, O64, IN);
.expect O32 .b32 = @@;
.expect O64 .b64 = @@;
""", lst([D(v) for ab in zip(A, B) for v in ab]), lst([v for r in rows for v in r], "0x%08X"),
      lst([v for r in rows64 for v in r], "0x%016X"))

# ------------------------------------------------------------------------------------------ f64_atomics
N = 256
write("f64_atomics", HDR + r"""
// binary64 atomics: 256 threads add 0.25 to one global double (every partial sum is exact, so the old values are
// 0, 0.25, ..., 63.75 in some order: each thread marks old * 4 in a bitmask with atom.or), red.shared.add.f64 of
// 1.0 per thread, and a CAS loop on the bits that doubles a value 64 times (exact: 2^64).
// spec: PTX ISA 9.7.13.5 atom (.add.f64; .cas.b64 compares and swaps the bits), 9.7.13.6 red (.shared .add.f64),
// 9.7.9.21 cvt.rzi.u32.f64
.visible .entry atomf(.param .u64 p_ctr, .param .u64 p_mask, .param .u64 p_out)
{
    .shared .align 8 .f64 acc;
    .reg .u32 %t, %k, %w, %bit, %one;
    .reg .u64 %c, %mk, %o, %off, %old, %new, %seen;
    .reg .f64 %v, %x, %y;
    .reg .pred %p, %q;
    mov.u32 %t, %tid.x;
    ld.param.u64 %c, [p_ctr];
    cvta.to.global.u64 %c, %c;
    ld.param.u64 %mk, [p_mask];
    cvta.to.global.u64 %mk, %mk;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    setp.ne.u32 %p, %t, 0;
    @%p bra INIT_DONE;
    mov.f64 %x, 0d0000000000000000;
    st.shared.f64 [acc], %x;
INIT_DONE:
    bar.sync 0;
    atom.global.add.f64 %v, [%c], 0d3FD0000000000000;
    mul.rn.f64 %v, %v, 0d4010000000000000;
    cvt.rzi.u32.f64 %k, %v;
    shr.u32 %w, %k, 5;
    and.b32 %bit, %k, 31;
    mov.u32 %one, 1;
    shl.b32 %bit, %one, %bit;
    mul.wide.u32 %off, %w, 4;
    add.u64 %off, %mk, %off;
    atom.global.or.b32 %w, [%off], %bit;
    red.shared.add.f64 [acc], 0d3FF0000000000000;
    // a CAS loop: x = old * 2.0, written only if the value is still old
    setp.ge.u32 %p, %t, 64;
    @%p bra CAS_DONE;
    ld.global.u64 %seen, [%c+8];
RETRY:
    mov.b64 %x, %seen;
    mul.rn.f64 %y, %x, 0d4000000000000000;
    mov.b64 %new, %y;
    atom.global.cas.b64 %old, [%c+8], %seen, %new;
    setp.ne.u64 %q, %old, %seen;
    mov.u64 %seen, %old;
    @%q bra RETRY;
CAS_DONE:
    bar.sync 0;
    @%p bra DONE;
    setp.ne.u32 %p, %t, 0;
    @%p bra DONE;
    ld.shared.f64 %x, [acc];
    st.global.f64 [%o], %x;
DONE:
    ret;
}

.buffer CTR .f64 = {0d0000000000000000, 0d3FF0000000000000};
.buffer MASK .b32 [8];
.buffer OUT .f64 [1];
.launch atomf <<<1, @@>>> (CTR, MASK, OUT);
.expect CTR .f64 = {@@, @@};
.expect MASK .b32 = {0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF};
.expect OUT .f64 = {@@};
""", N, D(d(N * 0.25)), D(d(2.0 ** 64)), D(d(float(N))))

# ------------------------------------------------------------------------------------------ f64_func_modes
ins = [(2.0, 3.0), (1.0e-300, 7.0), (-5.5, 0.1), (1.0 / 3.0, 3.0), (123.456, -0.001), (2.0 ** -1060, 1.5),
       (9.0, 2.0 ** 1000), (0.7, 0.7)]
rows = []
for a, b in ins:
    A_, B_ = d(a), d(b)
    q = R.fdiv(A_, B_, "f64", "rn")                    # div.rn.f64 in the function
    s = R.fsqrt(R.fabs(A_, "f64"), "f64", "rz")        # sqrt.rz.f64 of |a|
    r = R.frcp(B_, "f64", "rp")                        # rcp.rp.f64
    fz = R.ffma(A_, B_, q, "f64", "rz")                # fma.rz.f64 a, b, q
    af, bf = R.f2f(A_, "f64", "f32", "rn"), R.f2f(B_, "f64", "f32", "rn")
    g = R.fadd(af, bf, "f32", "rm")                    # add.rm.f32 between binary64 operations
    m = R.fmul(A_, B_, "f64", "rp")                    # mul.rp.f64
    h = R.fadd(af, bf, "f32", "rp")                    # add.rp.f32
    e = R.fadd(A_, B_, "f64", "rz")                    # sub.rz.f64 a, -b
    rows.append([q, s, r, fz, m, e, (h << 32) | g])
for r in rows:
    for v in r:
        ok(v)
write("f64_func_modes", HDR + r"""
// binary64 through a .func (parameters and return value .f64), and rounding modes that change from instruction to
// instruction with binary32 operations between the binary64 ones: div.rn, sqrt.rz, rcp.rp, fma.rz, mul.rp,
// sub.rz (f64) and add.rm / add.rp (f32). Each result is rounded in its own instruction's mode only.
// spec: PTX ISA 9.7.4.5 div.f64, 9.7.4.12 sqrt.f64, 9.7.4.11 rcp.f64, 9.7.4.4 fma, 9.7.4.3 mul, 9.7.4.1 add /
// 9.7.4.2 sub (rounding modifiers .rn .rz .rm .rp), 9.7.3.1 add.f32, 7.1 function parameters
.func (.param .f64 r_q) quot(.param .f64 a, .param .f64 b)
{
    .reg .f64 %a, %b, %q;
    ld.param.f64 %a, [a];
    ld.param.f64 %b, [b];
    div.rn.f64 %q, %a, %b;
    st.param.f64 [r_q], %q;
    ret;
}

.visible .entry modes(.param .u64 p_out, .param .u64 p_in)
{
    .reg .u32 %t;
    .reg .u64 %o, %p, %off, %pk;
    .reg .b32 %gb, %hb;
    .reg .f32 %af, %bf, %g, %h;
    .reg .f64 %a, %b, %q, %s, %r, %fz, %m, %e;
    mov.u32 %t, %tid.x;
    ld.param.u64 %p, [p_in];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 16;
    add.u64 %p, %p, %off;
    ld.global.f64 %a, [%p];
    ld.global.f64 %b, [%p+8];
    {
        .param .f64 pa;
        .param .f64 pb;
        .param .f64 pr;
        st.param.f64 [pa], %a;
        st.param.f64 [pb], %b;
        call (pr), quot, (pa, pb);
        ld.param.f64 %q, [pr];
    }
    abs.f64 %s, %a;
    sqrt.rz.f64 %s, %s;
    rcp.rp.f64 %r, %b;
    fma.rz.f64 %fz, %a, %b, %q;
    cvt.rn.f32.f64 %af, %a;
    cvt.rn.f32.f64 %bf, %b;
    add.rm.f32 %g, %af, %bf;
    mul.rp.f64 %m, %a, %b;
    add.rp.f32 %h, %af, %bf;
    neg.f64 %e, %b;
    sub.rz.f64 %e, %a, %e;
    mov.b32 %gb, %g;
    mov.b32 %hb, %h;
    mov.b64 %pk, {%gb, %hb};
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 56;
    add.u64 %o, %o, %off;
    st.global.f64 [%o], %q;
    st.global.f64 [%o+8], %s;
    st.global.f64 [%o+16], %r;
    st.global.f64 [%o+24], %fz;
    st.global.f64 [%o+32], %m;
    st.global.f64 [%o+40], %e;
    st.global.u64 [%o+48], %pk;
    ret;
}

.buffer IN .f64 = @@;
.buffer OUT .b64 [56];
.launch modes <<<1, 8>>> (OUT, IN);
.expect OUT .b64 = @@;
""", lst([D(d(v)) for ab in ins for v in ab]), lst([v for r in rows for v in r], "0x%016X"))
