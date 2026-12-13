"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 8: aggregates passed by value, memory ordering).
The PTX is written by hand; Python only computes the .expect lists."""
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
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


# ------------------------------------------------------------------------------------------------ struct_params
# the kernel's struct (24 bytes, align 8): u32 a @0, f32 b @4, u64 c @8, u16 d @16, u8 e @18, s8 f @19, u32 g @20
A, B, C, D_, E, F, G = 0x01020304, 2.5, 0x1122334455667788, 0xBEEF, 0x7F, -5, 0xCAFEF00D
raw = struct.pack("<IfQHBbI", A, B, C, D_, E, F, G)
assert len(raw) == 24
sbytes = list(raw)
fbits = struct.unpack("<I", struct.pack("<f", B))[0]
rows = []
for t in range(8):
    # combine(s, k) returns {u32 x, u32 y, u32 z}: x = a + k * g, y = lo(c) ^ hi(c) ^ k, z = d + e + f (f sign-extended)
    x = (A + t * G) & M32
    y = ((C & M32) ^ (C >> 32) ^ t) & M32
    z = (D_ + E + F) & M32
    rows += [x, y, z, fbits, (A | (fbits << 32)) & M32, ((A | (fbits << 32)) >> 32) & M32]
write("struct_params", HDR + r"""
// aggregates by value: a kernel parameter that is a 24-byte struct (.param .align 8 .b8 s[24]) read with ld.param
// of each field's type at its offset (and as a .v2.u32), passed on to a .func by value, which returns a 12-byte
// struct (.param .b8 r[12]) that the caller reads field by field. The .s8 field is sign-extended.
// spec: PTX ISA 5.1.6.1 Kernel Function Parameters, 5.1.6.2 Device Function Parameters (aggregates as .b8 arrays
// with .align), 9.7.9.8 ld.param, 9.7.12.2 call
.func (.param .align 4 .b8 r[12]) combine(.param .align 8 .b8 s[24], .param .u32 k)
{
    .reg .u32 %a, %g, %k, %x, %lo, %hi, %d32, %e32, %z;
    .reg .u64 %c;
    .reg .u16 %d;
    .reg .u16 %e;
    .reg .s16 %f;
    .reg .s32 %f32;
    ld.param.u32 %a, [s];
    ld.param.u32 %g, [s+20];
    ld.param.u32 %k, [k];
    mad.lo.u32 %x, %k, %g, %a;
    ld.param.u64 %c, [s+8];
    mov.b64 {%lo, %hi}, %c;
    xor.b32 %lo, %lo, %hi;
    xor.b32 %lo, %lo, %k;
    ld.param.u16 %d, [s+16];
    ld.param.u8 %e, [s+18];
    ld.param.s8 %f, [s+19];
    cvt.u32.u16 %d32, %d;
    cvt.u32.u16 %e32, %e;
    cvt.s32.s16 %f32, %f;
    add.u32 %z, %d32, %e32;
    add.u32 %z, %z, %f32;
    st.param.u32 [r], %x;
    st.param.u32 [r+4], %lo;
    st.param.u32 [r+8], %z;
    ret;
}

.visible .entry structk(.param .u64 p_out, .param .align 8 .b8 s[24])
{
    .reg .u32 %t, %x, %y, %z, %v0, %v1;
    .reg .f32 %b;
    .reg .u64 %o, %off, %c;
    .reg .u16 %d;
    .reg .u16 %e;
    .reg .s16 %f;
    .reg .u32 %a, %g;
    mov.u32 %t, %tid.x;
    ld.param.u32 %a, [s];
    ld.param.u64 %c, [s+8];
    ld.param.u16 %d, [s+16];
    ld.param.u8 %e, [s+18];
    ld.param.s8 %f, [s+19];
    ld.param.u32 %g, [s+20];
    {
        .param .align 8 .b8 ps[24];
        .param .u32 pk;
        .param .align 4 .b8 pr[12];
        st.param.u32 [ps], %a;
        ld.param.f32 %b, [s+4];
        st.param.f32 [ps+4], %b;
        st.param.u64 [ps+8], %c;
        st.param.u16 [ps+16], %d;
        st.param.u8 [ps+18], %e;
        st.param.s8 [ps+19], %f;
        st.param.u32 [ps+20], %g;
        st.param.u32 [pk], %t;
        call (pr), combine, (ps, pk);
        ld.param.u32 %x, [pr];
        ld.param.u32 %y, [pr+4];
        ld.param.u32 %z, [pr+8];
    }
    ld.param.v2.u32 {%v0, %v1}, [s];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 24;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %x;
    st.global.u32 [%o+4], %y;
    st.global.u32 [%o+8], %z;
    st.global.f32 [%o+12], %b;
    st.global.v2.u32 [%o+16], {%v0, %v1};
    ret;
}

.buffer OUT .u32 [48];
.launch structk <<<1, 8>>> (OUT, @@);
.expect OUT .u32 = @@;
""", "{" + ", ".join("0x%02X" % b for b in sbytes) + "}", lst(rows, "0x%08X", 6))

# ------------------------------------------------------------------------------------------------ message_passing
# warp 0 writes data[l] = 7 l + 1 and then publishes flag[l] in one of four ways; warp 1 lane l waits for flag[l]
# and then reads data[l]
write("message_passing", HDR + r"""
// message passing between the two warps of a CTA, published four ways (by lane % 4): st.release.gpu / ld.acquire.gpu;
// fence.acq_rel.gpu + st.relaxed.gpu / ld.relaxed.gpu + fence.acq_rel.gpu; membar.cta + st.volatile /
// ld.volatile + membar.cta; atom.release.gpu.exch / atom.acquire.gpu.or (read-modify-write). In each, once the
// consumer observes the flag, the producer's earlier write of the data must be visible.
// spec: PTX ISA 8 Memory Consistency Model (8.7 release and acquire patterns, 8.8 morally strong operations),
// 9.7.13.1 membar / fence, 9.7.9.8 ld (.acquire .relaxed .volatile), 9.7.9.9 st (.release .relaxed .volatile),
// 9.7.13.5 atom (.release .acquire)
// Metal's atomics are relaxed: each of the eight release / acquire / fence points must be a fence in the AIR.
// air-require: call void @air\.atomic\.fence >= 8
.visible .entry mp(.param .u64 p_data, .param .u64 p_flag, .param .u64 p_out)
{
    .reg .u32 %t, %l, %w, %v, %f, %m, %one, %old;
    .reg .u64 %data, %flag, %out, %off, %pd, %pf, %po;
    .reg .pred %prod, %q, %k0, %k1, %k2;
    mov.u32 %t, %tid.x;
    and.b32 %l, %t, 31;
    shr.u32 %w, %t, 5;
    ld.param.u64 %data, [p_data];
    cvta.to.global.u64 %data, %data;
    ld.param.u64 %flag, [p_flag];
    cvta.to.global.u64 %flag, %flag;
    ld.param.u64 %out, [p_out];
    cvta.to.global.u64 %out, %out;
    mul.wide.u32 %off, %l, 4;
    add.u64 %pd, %data, %off;
    add.u64 %pf, %flag, %off;
    add.u64 %po, %out, %off;
    and.b32 %m, %l, 3;
    setp.eq.u32 %k0, %m, 0;
    setp.eq.u32 %k1, %m, 1;
    setp.eq.u32 %k2, %m, 2;
    mov.u32 %one, 1;
    setp.eq.u32 %prod, %w, 0;
    @!%prod bra CONSUMER;
    mad.lo.u32 %v, %l, 7, 1;
    st.global.u32 [%pd], %v;
    @%k0 bra P0;
    @%k1 bra P1;
    @%k2 bra P2;
    atom.release.gpu.global.exch.b32 %old, [%pf], %one;
    bra DONE;
P0:
    st.release.gpu.global.u32 [%pf], %one;
    bra DONE;
P1:
    fence.acq_rel.gpu;
    st.relaxed.gpu.global.u32 [%pf], %one;
    bra DONE;
P2:
    membar.cta;
    st.volatile.global.u32 [%pf], %one;
    bra DONE;
CONSUMER:
    @%k0 bra C0;
    @%k1 bra C1;
    @%k2 bra C2;
C3:
    atom.acquire.gpu.global.or.b32 %f, [%pf], 0;
    setp.eq.u32 %q, %f, 0;
    @%q bra C3;
    bra READ;
C0:
    ld.acquire.gpu.global.u32 %f, [%pf];
    setp.eq.u32 %q, %f, 0;
    @%q bra C0;
    bra READ;
C1:
    ld.relaxed.gpu.global.u32 %f, [%pf];
    setp.eq.u32 %q, %f, 0;
    @%q bra C1;
    fence.acq_rel.gpu;
    bra READ;
C2:
    ld.volatile.global.u32 %f, [%pf];
    setp.eq.u32 %q, %f, 0;
    @%q bra C2;
    membar.cta;
READ:
    ld.global.u32 %v, [%pd];
    st.global.u32 [%po], %v;
DONE:
    ret;
}

.buffer DATA .u32 [32];
.buffer FLAG .u32 [32];
.buffer OUT .u32 [32];
.launch mp <<<1, 64>>> (DATA, FLAG, OUT);
.expect OUT .u32 = @@;
.expect FLAG .u32 = @@;
""", lst([7 * l + 1 for l in range(32)], "%d"), lst([1] * 32, "%d"))
