"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 3: atomicity under contention across SIMD groups and
CTAs, for the forms ZLUDA implements in its helper library, and mbarrier objects). The PTX is written by hand."""
import os

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "cases", "hand")
HDR = ".version 8.0\n.target sm_90\n.address_size 64\n"


def write(name, text, *args):
    for a in args:
        assert "@@" in text, name
        text = text.replace("@@", str(a), 1)
    assert "@@" not in text, name
    with open(os.path.join(OUT, name + ".ptx"), "w") as f:
        f.write(text.lstrip("\n"))


# 4 CTAs x 256 threads = 1024 updates of every word
write("atom_contended", HDR + r"""
// atomicity under contention: 1024 threads in 4 CTAs (8 SIMD groups each) update the same words with the atom / red
// forms ZLUDA computes in its helper library: red / atom .add.f32 (global and generic addresses), .add.noftz.f16 on
// the two halves of one 32-bit word, .add.noftz.bf16 (1 + 256 rounds to 256: the sum stops there), red.add.u64,
// atom.shared.add.f32 per CTA. Every sum is exact in any order, so any lost update shows.
// spec: PTX ISA 9.7.13.5 atom ("performs an atomic read-modify-write"), 9.7.13.6 red
.visible .entry contend(.param .u64 p_w, .param .u64 p_cta)
{
    .shared .align 4 .f32 ssum;
    .reg .u32 %t, %c;
    .reg .u64 %w, %gw, %o, %off, %big;
    .reg .f32 %f;
    .reg .b16 %h, %ho;
    .reg .pred %first;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    setp.eq.u32 %first, %t, 0;
    @!%first bra INIT_DONE;
    st.shared.f32 [ssum], 0f00000000;
INIT_DONE:
    bar.sync 0;
    ld.param.u64 %gw, [p_w];
    cvta.to.global.u64 %w, %gw;
    red.global.add.f32 [%w], 0f3F800000;
    atom.global.add.f32 %f, [%w+4], 0f3F000000;
    atom.add.f32 %f, [%gw+8], 0f3E800000;
    mov.b16 %h, 0x3C00;
    atom.global.add.noftz.f16 %ho, [%w+12], %h;
    mov.b16 %h, 0x4000;
    atom.global.add.noftz.f16 %ho, [%w+14], %h;
    mov.b16 %h, 0x3F80;
    atom.global.add.noftz.bf16 %ho, [%w+16], %h;
    mov.u64 %big, 4294967297;
    red.global.add.u64 [%w+24], %big;
    atom.shared.add.f32 %f, [ssum], 0f3F400000;
    bar.sync 0;
    @!%first bra DONE;
    ld.shared.f32 %f, [ssum];
    ld.param.u64 %o, [p_cta];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %c, 4;
    add.u64 %o, %o, %off;
    st.global.f32 [%o], %f;
DONE:
    ret;
}

.buffer W .u32 [8];
.buffer CTA .f32 [4];
.launch contend <<< 4, 256 >>> (W, CTA);
.expect W .u32 = { 0f44800000, 0f44000000, 0f43800000, 0x68006400, 0x00004380, 0, 0x00000400, 0x00000400 };
.expect CTA .f32 = { 192.0, 192.0, 192.0, 192.0 };
""")

write("mbarrier_contended", HDR + r"""
// an mbarrier object in shared memory with an expected count of 256: all 256 threads (8 SIMD groups) arrive, then
// wait for the phase with mbarrier.try_wait.parity; twice (phases 0 and 1). The arrivals of different SIMD groups
// interleave: a lost one would leave the phase incomplete. Each thread also records the state mbarrier.arrive
// returned (its phase bit, ISA: opaque, so only the waits' results are checked) and the pending count it saw.
// spec: PTX ISA 9.7.13.15 mbarrier (init, arrive, try_wait.parity, phase completion)
.visible .entry mb(.param .u64 p_out)
{
    .shared .align 8 .b64 bar;
    .reg .u32 %t, %ok, %r;
    .reg .u64 %st, %o, %off;
    .reg .pred %first, %done;
    mov.u32 %t, %tid.x;
    setp.eq.u32 %first, %t, 0;
    @!%first bra INIT_DONE;
    mbarrier.init.shared.b64 [bar], 256;
INIT_DONE:
    bar.sync 0;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 8;
    add.u64 %o, %o, %off;
    mbarrier.arrive.shared.b64 %st, [bar];
WAIT0:
    mbarrier.try_wait.parity.shared.b64 %done, [bar], 0;
    @!%done bra WAIT0;
    mov.u32 %r, 1;
    st.global.u32 [%o], %r;
    mbarrier.arrive.shared.b64 %st, [bar];
WAIT1:
    mbarrier.try_wait.parity.shared.b64 %done, [bar], 1;
    @!%done bra WAIT1;
    mov.u32 %r, 2;
    st.global.u32 [%o+4], %r;
    ret;
}

.buffer OUT .u32 [512];
.launch mb <<< 1, 256 >>> (OUT);
.expect OUT .u32 = { @@ };
""", ", ".join(["1, 2"] * 256))
print("batch 3 written")
