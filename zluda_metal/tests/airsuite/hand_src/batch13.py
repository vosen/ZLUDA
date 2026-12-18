"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 13: the special registers of the ISA's chapter 10
that no other case reads). Where the ISA leaves a value to the implementation the case checks what the ISA does
guarantee:
  - %lanemask_eq / _le / _lt / _ge / _gt (10.18 - 10.22): the masks of the lane's own %laneid;
  - %warpid / %nwarpid (10.4, 10.5): "a unique warp number within a CTA", the same for the threads of a warp, below
    %nwarpid ("the maximum number of warp identifiers");
  - %smid / %nsmid (10.8, 10.9): "The SM identifier ranges from 0 to %nsmid-1";
  - %gridid (10.10): "the per-grid temporal grid identifier", one value for a grid, another for the next launch; "16-bit
    and 32-bit mov and cvt instructions may be used to read the lower 16-bits or 32-bits";
  - %is_explicit_cluster, %cluster_ctaid, %cluster_nctaid (10.11, 10.14, 10.15) in 1-D and 2-D clusters and in a
    kernel without one;
  - %clock / %clock_hi (10.23): %clock_hi is "the upper 32-bits of %clock64", %clock a counter that wraps silently;
  - %pm0 ... %pm7, %pm0_64 ... %pm7_64 (10.25, 10.26): "The lower 32bits of %pm0_64 ... %pm7_64 are identical to %pm0
    ... %pm7";
  - %envreg0 ... %envreg31 (10.27): set by the driver before the launch, "cta-wide or grid-wide values";
  - %globaltimer_lo / _hi (10.28): the halves of %globaltimer;
  - %reserved_smem_offset_begin / _end / _cap / _0 / _1, %total_smem_size, %aggr_smem_size, %dynamic_smem_size
    (10.29 - 10.32): the dynamic size of the launch, the total a multiple of the 128-byte allocation unit (sm_8x - sm_10x)
    holding the static and dynamic bytes, the aggregate the total plus the reserved region, the offsets in it;
  - %current_graph_exec (10.33): "0 if the executing kernel is not part of a CUDA device graph";
  - %locality_domain_id / %locality_domain_supplemental_sm (10.36, 10.37): the same for the threads of a cluster
    (of a CTA), 0 or 1.
The PTX is written by hand from the ISA text; Python computes the .expect lists."""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "cases", "hand")


def lst(vals, fmt="%d", per=8):
    vals = [fmt % v for v in vals]
    return "{\n" + ",\n".join("    " + ", ".join(vals[i:i + per]) for i in range(0, len(vals), per)) + "\n}"


def hdr(target="sm_90", version="8.7"):
    return ".version %s\n.target %s\n.address_size 64\n" % (version, target)


def write(name, text, *args):
    for a in args:
        assert "@@" in text, name
        text = text.replace("@@", str(a), 1)
    assert "@@" not in text, name
    with open(os.path.join(OUT, name + ".ptx"), "w") as f:
        f.write(text.lstrip("\n"))


def bit(n, pred="%p"):
    """%f |= (1 << n) when pred holds"""
    return "    selp.u32 %%b, %d, 0, %s;\n    or.b32 %%f, %%f, %%b;\n" % (1 << n, pred)


# out[t] = %f: the common tail (%t the thread's linear index, %o the output pointer)
STORE_F = """    mul.wide.u32 %a, %t, 4;
    add.u64 %a, %o, %a;
    st.global.u32 [%a], %f;
"""

# ------------------------------------------------------------------------------------------------ lane masks
write("sreg_lanemask", hdr("sm_80", "8.0") + r"""
// %lanemask_eq: "a 32-bit mask with a bit set in the position equal to the thread's lane number in the warp";
// _le / _lt: bits at positions <= / < the lane number; _ge / _gt: bits at positions >= / > it.
// spec: PTX ISA 10.18 - 10.22
.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %l, %e, %lt, %le, %ge, %gt, %v, %f, %b;
    .reg .u64 %o, %a;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %l, %laneid;
    shl.b32 %e, 1, %l;
    sub.u32 %lt, %e, 1;
    shl.b32 %le, %e, 1;
    sub.u32 %le, %le, 1;
    not.b32 %ge, %lt;
    not.b32 %gt, %le;
    mov.u32 %f, 0;
    mov.u32 %v, %lanemask_eq;
    setp.eq.u32 %p, %v, %e;
""" + bit(0) + r"""
    mov.u32 %v, %lanemask_le;
    setp.eq.u32 %p, %v, %le;
""" + bit(1) + r"""
    mov.u32 %v, %lanemask_lt;
    setp.eq.u32 %p, %v, %lt;
""" + bit(2) + r"""
    mov.u32 %v, %lanemask_ge;
    setp.eq.u32 %p, %v, %ge;
""" + bit(3) + r"""
    mov.u32 %v, %lanemask_gt;
    setp.eq.u32 %p, %v, %gt;
""" + bit(4) + r"""
    // the lanes' own masks inside a divergent branch (odd lanes only)
    and.b32 %v, %l, 1;
    setp.eq.u32 %p, %v, 0;
    @%p bra SKIP;
    mov.u32 %v, %lanemask_lt;
    setp.eq.u32 %p, %v, %lt;
""" + bit(5) + r"""
SKIP:
    and.b32 %v, %l, 1;
    setp.eq.u32 %p, %v, 0;
""" + bit(5) + STORE_F + r"""
    ret;
}

.buffer OUT .u32 [96];
.launch k <<< 1, 96 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([63] * 96))

# ------------------------------------------------------------------------------------------------ %warpid / %nwarpid
write("sreg_warpid", hdr("sm_80", "8.0") + r"""
// %warpid: "a unique warp number within a CTA ... the same for all threads within a single warp"; %nwarpid: "the
// maximum number of warp identifiers". Each thread checks warpid < nwarpid and that its warp's lane 0 has its
// warpid; lane 0 of each warp lists its warpid, and one thread checks the four are distinct.
// spec: PTX ISA 10.4, 10.5
.visible .entry k(.param .u64 p_out, .param .u64 p_scr)
{
    .reg .u32 %t, %x, %w, %nw, %w0, %v, %f, %b, %i;
    .reg .u64 %o, %s, %a;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    ld.param.u64 %s, [p_scr];
    cvta.to.global.u64 %s, %s;
    // linear thread index in the 3-D block (16, 4, 2)
    mov.u32 %t, %tid.z;
    mov.u32 %x, %tid.y;
    mad.lo.u32 %t, %t, 4, %x;
    mov.u32 %x, %tid.x;
    mad.lo.u32 %t, %t, 16, %x;
    mov.u32 %w, %warpid;
    mov.u32 %nw, %nwarpid;
    mov.u32 %f, 0;
    setp.lt.u32 %p, %w, %nw;
""" + bit(0) + r"""
    shfl.sync.idx.b32 %w0, %w, 0, 0x1f, 0xffffffff;
    setp.eq.u32 %p, %w, %w0;
""" + bit(1) + STORE_F + r"""
    mov.u32 %v, %laneid;
    setp.ne.u32 %p, %v, 0;
    @%p bra END;
    atom.global.add.u32 %i, [%s], 1;
    add.u32 %i, %i, 1;
    mul.wide.u32 %a, %i, 4;
    add.u64 %a, %s, %a;
    st.global.u32 [%a], %w;
END:
    ret;
}

// SCR[0] the number of warps, SCR[1..] their warpids: OUT[128] = 1 when there are 4, all distinct
.visible .entry check(.param .u64 p_out, .param .u64 p_scr)
{
    .reg .u32 %n, %i, %j, %u, %v, %ok;
    .reg .u64 %o, %s, %a;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    ld.param.u64 %s, [p_scr];
    cvta.to.global.u64 %s, %s;
    ld.global.u32 %n, [%s];
    setp.eq.u32 %p, %n, 4;
    selp.u32 %ok, 1, 0, %p;
    mov.u32 %i, 1;
LI:
    add.u32 %j, %i, 1;
LJ:
    setp.gt.u32 %p, %j, 4;
    @%p bra NI;
    mul.wide.u32 %a, %i, 4;
    add.u64 %a, %s, %a;
    ld.global.u32 %u, [%a];
    mul.wide.u32 %a, %j, 4;
    add.u64 %a, %s, %a;
    ld.global.u32 %v, [%a];
    setp.eq.u32 %p, %u, %v;
    @%p mov.u32 %ok, 0;
    add.u32 %j, %j, 1;
    bra LJ;
NI:
    add.u32 %i, %i, 1;
    setp.lt.u32 %p, %i, 4;
    @%p bra LI;
    st.global.u32 [%o+512], %ok;
    ret;
}

.buffer OUT .u32 [129];
.buffer SCR .u32 [8];
.launch k <<< 1, (16, 4, 2) >>> (OUT, SCR);
.launch check <<< 1, 1 >>> (OUT, SCR);
.expect OUT .u32 = @@;
""", lst([3] * 128 + [1]))

# ------------------------------------------------------------------------------------------------ %smid / %nsmid
write("sreg_smid", hdr("sm_80", "8.0") + r"""
// %smid: "The SM identifier ranges from 0 to %nsmid-1"; %nsmid is the same for every thread
// spec: PTX ISA 10.8, 10.9
.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %c, %sm, %n, %n0, %f, %b;
    .reg .u64 %o, %a;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    mad.lo.u32 %t, %c, 64, %t;
    mov.u32 %sm, %smid;
    mov.u32 %n, %nsmid;
    mov.u32 %f, 0;
    setp.lt.u32 %p, %sm, %n;
""" + bit(0) + r"""
    setp.ne.u32 %p, %n, 0;
""" + bit(1) + r"""
    shfl.sync.idx.b32 %n0, %n, 0, 0x1f, 0xffffffff;
    setp.eq.u32 %p, %n, %n0;
""" + bit(2) + STORE_F + r"""
    ret;
}

.buffer OUT .u32 [512];
.launch k <<< 8, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([7] * 512))

# ------------------------------------------------------------------------------------------------ %gridid
write("sreg_gridid", hdr("sm_80", "8.0") + r"""
// %gridid: "the per-grid temporal grid identifier ... used by debuggers to distinguish CTAs and clusters within
// concurrent (small) grids ... the temporal grid launch number for this context": every thread of a launch reads one
// value, the next launch another. "16-bit and 32-bit mov and cvt instructions may be used to read the lower 16-bits
// or 32-bits": a thread whose 32-bit read differs stores the complement, which the check sees.
// spec: PTX ISA 10.10
.visible .entry k(.param .u64 p_g)
{
    .reg .u32 %t, %c, %lo, %l2;
    .reg .u64 %g, %a, %v;
    .reg .pred %p;
    ld.param.u64 %g, [p_g];
    cvta.to.global.u64 %g, %g;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    mad.lo.u32 %t, %c, 32, %t;
    mov.u64 %v, %gridid;
    mov.u32 %lo, %gridid;
    cvt.u32.u64 %l2, %v;
    setp.ne.u32 %p, %lo, %l2;
    @%p not.b64 %v, %v;
    mul.wide.u32 %a, %t, 8;
    add.u64 %a, %g, %a;
    st.global.u64 [%a], %v;
    ret;
}

// OUT[0] = 1: G1's 128 values are one, G2's are one, and the two differ
.visible .entry check(.param .u64 p_g1, .param .u64 p_g2, .param .u64 p_out)
{
    .reg .u32 %i, %ok;
    .reg .u64 %g1, %g2, %o, %a, %x, %v, %v0, %w0;
    .reg .pred %p;
    ld.param.u64 %g1, [p_g1];
    cvta.to.global.u64 %g1, %g1;
    ld.param.u64 %g2, [p_g2];
    cvta.to.global.u64 %g2, %g2;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    ld.global.u64 %v0, [%g1];
    ld.global.u64 %w0, [%g2];
    mov.u32 %ok, 1;
    setp.eq.u64 %p, %v0, %w0;
    @%p mov.u32 %ok, 0;
    mov.u32 %i, 0;
L:
    mul.wide.u32 %a, %i, 8;
    add.u64 %x, %g1, %a;
    ld.global.u64 %v, [%x];
    setp.ne.u64 %p, %v, %v0;
    @%p mov.u32 %ok, 0;
    add.u64 %x, %g2, %a;
    ld.global.u64 %v, [%x];
    setp.ne.u64 %p, %v, %w0;
    @%p mov.u32 %ok, 0;
    add.u32 %i, %i, 1;
    setp.lt.u32 %p, %i, 128;
    @%p bra L;
    st.global.u32 [%o], %ok;
    ret;
}

.buffer G1 .u64 [128];
.buffer G2 .u64 [128];
.buffer OUT .u32 [1];
.launch k <<< 4, 32 >>> (G1);
.launch k <<< 4, 32 >>> (G2);
.launch check <<< 1, 1 >>> (G1, G2, OUT);
.expect OUT .u32 = { 1 };
""")

# ------------------------------------------------------------------------------------------------ clusters
CL_BODY = r"""
    .reg .u32 %c, %t, %v, %i;
    .reg .u64 %o, %a;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    setp.ne.u32 %p, %t, 0;
    @%p bra END;
    // the CTA's linear index in the grid (nctaid.x CTAs per row)
    mov.u32 %c, %ctaid.y;
    mov.u32 %v, %nctaid.x;
    mov.u32 %i, %ctaid.x;
    mad.lo.u32 %c, %c, %v, %i;
    mul.lo.u32 %c, %c, 8;
    mul.wide.u32 %a, %c, 4;
    add.u64 %a, %o, %a;
    mov.u32 %v, %cluster_ctaid.x;
    st.global.u32 [%a], %v;
    mov.u32 %v, %cluster_ctaid.y;
    st.global.u32 [%a+4], %v;
    mov.u32 %v, %cluster_ctaid.z;
    st.global.u32 [%a+8], %v;
    mov.u32 %v, %cluster_nctaid.x;
    st.global.u32 [%a+12], %v;
    mov.u32 %v, %cluster_nctaid.y;
    st.global.u32 [%a+16], %v;
    mov.u32 %v, %cluster_nctaid.z;
    st.global.u32 [%a+20], %v;
    mov.pred %p, %is_explicit_cluster;
    selp.u32 %v, 1, 0, %p;
    st.global.u32 [%a+24], %v;
    mov.u32 %v, %cluster_ctarank;
    st.global.u32 [%a+28], %v;
END:
    ret;
}
"""


def cluster_expect(gx, gy, cx, cy, expl):
    out = []
    for y in range(gy):
        for x in range(gx):
            out += [x % cx, y % cy, 0, cx, cy, 1, expl, (y % cy) * cx + x % cx]
    return out


write("sreg_cluster_ctaid", hdr("sm_90", "8.0") + r"""
// %cluster_ctaid / %cluster_nctaid: "the CTA identifier in a cluster in each dimension", 0 <= %cluster_ctaid.d <
// %cluster_nctaid.d, the cluster's shape; %cluster_ctarank the CTA's linear rank in it; %is_explicit_cluster
// "whether the cluster launch is explicitly specified by user": set for the kernels with .reqnctapercluster, clear
// for the kernel without (a cluster of one CTA)
// spec: PTX ISA 10.11, 10.14, 10.15, 10.16
.visible .entry c1(.param .u64 p_out) .reqnctapercluster 2, 1, 1
{""" + CL_BODY + r"""
.visible .entry c2(.param .u64 p_out) .reqnctapercluster 2, 2, 1
{""" + CL_BODY + r"""
.visible .entry c0(.param .u64 p_out)
{""" + CL_BODY + r"""
.buffer O1 .u32 [32];
.buffer O2 .u32 [64];
.buffer O0 .u32 [32];
.launch c1 <<< 4, 32 >>> (O1);
.launch c2 <<< (4, 2, 1), 32 >>> (O2);
.launch c0 <<< 4, 32 >>> (O0);
.expect O1 .u32 = @@;
.expect O2 .u32 = @@;
.expect O0 .u32 = @@;
""", lst(cluster_expect(4, 1, 2, 1, 1)), lst(cluster_expect(4, 2, 2, 2, 1)), lst(cluster_expect(4, 1, 1, 1, 0)))

# ------------------------------------------------------------------------------------------------ clocks and timers
write("sreg_clock_hi", hdr("sm_80", "8.0") + r"""
// %clock_hi: "The upper 32-bits of %clock64": between the upper halves of %clock64 read before and after it;
// %clock: a 32-bit cycle counter that wraps silently: a later read minus an earlier one (modulo 2^32) is small
// spec: PTX ISA 10.23, 10.24
.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %h, %h1, %h2, %c1, %c2, %f, %b;
    .reg .u64 %o, %a, %x, %y;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %f, 0;
    mov.u64 %x, %clock64;
    mov.u32 %h, %clock_hi;
    mov.u64 %y, %clock64;
    shr.u64 %x, %x, 32;
    cvt.u32.u64 %h1, %x;
    shr.u64 %y, %y, 32;
    cvt.u32.u64 %h2, %y;
    setp.le.u32 %p, %h1, %h;
""" + bit(0) + r"""
    setp.le.u32 %p, %h, %h2;
""" + bit(1) + r"""
    mov.u32 %c1, %clock;
    mov.u32 %c2, %clock;
    sub.u32 %c2, %c2, %c1;
    setp.lt.u32 %p, %c2, 0x80000000;
""" + bit(2) + STORE_F + r"""
    ret;
}

.buffer OUT .u32 [64];
.launch k <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([7] * 64))

write("sreg_globaltimer_parts", hdr("sm_80", "8.0") + r"""
// %globaltimer_lo / %globaltimer_hi: "The lower / upper 32-bits of %globaltimer", a 64-bit nanosecond timer: read
// between two reads of %globaltimer, _hi lies between their upper halves, and _lo between their lower halves when
// those upper halves are equal
// spec: PTX ISA 10.28
.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %lo, %hi, %l1, %l2, %h1, %h2, %f, %b;
    .reg .u64 %o, %a, %x, %y, %z;
    .reg .pred %p, %q;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %f, 0;
    mov.u64 %x, %globaltimer;
    mov.u32 %hi, %globaltimer_hi;
    mov.u32 %lo, %globaltimer_lo;
    mov.u64 %y, %globaltimer;
    setp.le.u64 %p, %x, %y;
""" + bit(0) + r"""
    cvt.u32.u64 %l1, %x;
    shr.u64 %z, %x, 32;
    cvt.u32.u64 %h1, %z;
    cvt.u32.u64 %l2, %y;
    shr.u64 %z, %y, 32;
    cvt.u32.u64 %h2, %z;
    setp.le.u32 %p, %h1, %hi;
    setp.le.and.u32 %p, %hi, %h2, %p;
""" + bit(1) + r"""
    // with equal upper halves: l1 <= lo <= l2
    setp.ne.u32 %q, %h1, %h2;
    setp.le.u32 %p, %l1, %lo;
    setp.le.and.u32 %p, %lo, %l2, %p;
    or.pred %p, %p, %q;
""" + bit(2) + STORE_F + r"""
    ret;
}

.buffer OUT .u32 [64];
.launch k <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([7] * 64))

# ------------------------------------------------------------------------------------------------ %pm, %envreg
PM = "".join(r"""
    mov.u32 %%v, %%pm%d;
    mov.u64 %%x, %%pm%d_64;
    cvt.u32.u64 %%w, %%x;
    setp.eq.u32 %%p, %%v, %%w;
""" % (i, i) + bit(i) for i in range(8))
write("sreg_pm", hdr("sm_80", "8.0") + r"""
// %pm0 ... %pm7 and %pm0_64 ... %pm7_64: performance monitor counters whose "behavior is currently undefined";
// "The lower 32bits of %pm0_64 ... %pm7_64 are identical to %pm0 ... %pm7"
// spec: PTX ISA 10.25, 10.26
.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %v, %w, %f, %b;
    .reg .u64 %o, %a, %x;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %f, 0;
""" + PM + STORE_F + r"""
    ret;
}

.buffer OUT .u32 [32];
.launch k <<< 1, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([255] * 32))

ENV_STORE = "".join("    mov.u32 %%v, %%envreg%d;\n    st.shared.u32 [env+%d], %%v;\n" % (i, 4 * i) for i in range(32))
ENV_CHECK = "".join(r"""
    mov.u32 %%v, %%envreg%d;
    ld.shared.u32 %%w, [env+%d];
    setp.eq.u32 %%p, %%v, %%w;
""" % (i, 4 * i) + bit(i) for i in range(32))
write("sreg_envreg", hdr("sm_80", "8.0") + r"""
// %envreg0 ... %envreg31: read-only registers "initialized by the driver prior to kernel launch" that "can contain
// cta-wide or grid-wide values": every thread of a CTA reads what thread 0 read (bit i of each word for %envreg<i>)
// spec: PTX ISA 10.27
.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %c, %v, %w, %f, %b;
    .reg .u64 %o, %a;
    .reg .pred %p, %q;
    .shared .align 4 .u32 env[32];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    setp.ne.u32 %q, %t, 0;
    @%q bra READ;
""" + ENV_STORE + r"""
READ:
    bar.sync 0;
    mov.u32 %c, %ctaid.x;
    mad.lo.u32 %t, %c, 64, %t;
    mov.u32 %f, 0;
""" + ENV_CHECK + STORE_F + r"""
    ret;
}

.buffer OUT .u32 [128];
.launch k <<< 2, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([0xFFFFFFFF] * 128, "0x%X"))

# ------------------------------------------------------------------------------------------------ shared memory sizes
# %aggr_smem_size: PTX ISA 8.1, sm_90 (10.31)
write("sreg_smem_sizes", hdr("sm_90", "8.1") + r"""
// %dynamic_smem_size: the launch's dynamic shared memory; %total_smem_size: the static and dynamic shared memory "in
// multiples of shared memory allocation unit size" (128 bytes for sm_8x, sm_9x, sm_10x); %aggr_smem_size: that and
// "the size of shared memory region which is reserved"; %reserved_smem_offset_begin / _end the region,
// %reserved_smem_offset_cap "Total size of the reserved shared memory region", %reserved_smem_offset_<2> "Offsets in
// the reserved shared memory region". OUT[0] = %dynamic_smem_size, OUT[1] the checks.
// spec: PTX ISA 10.29 - 10.32
.extern .shared .align 16 .b8 dyn[];
.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %d, %tot, %ag, %rb, %re, %rc, %r0, %r1, %v, %f, %b;
    .reg .u64 %o;
    .reg .pred %p, %s;
    .shared .align 4 .b8 stat[300];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    // the static array is used (a variable nothing reads may be left out of the allocation)
    st.shared.u32 [stat+296], %t;
    bar.sync 0;
    setp.ne.u32 %p, %t, 0;
    @%p bra END;
    ld.shared.u32 %v, [stat+296];
    setp.lt.u32 %s, %v, 64;
    mov.u32 %d, %dynamic_smem_size;
    mov.u32 %tot, %total_smem_size;
    mov.u32 %ag, %aggr_smem_size;
    mov.u32 %rb, %reserved_smem_offset_begin;
    mov.u32 %re, %reserved_smem_offset_end;
    mov.u32 %rc, %reserved_smem_offset_cap;
    mov.u32 %r0, %reserved_smem_offset_0;
    mov.u32 %r1, %reserved_smem_offset_1;
    st.global.u32 [%o], %d;
    mov.u32 %f, 0;
    // the total: a multiple of 128, at least the static 300 bytes and the dynamic ones
    and.b32 %v, %tot, 127;
    setp.eq.u32 %p, %v, 0;
""" + bit(0) + r"""
    add.u32 %v, %d, 300;
    setp.ge.u32 %p, %tot, %v;
""" + bit(1) + r"""
    // the reserved region: end - begin = cap, the aggregate the total and the region
    sub.u32 %v, %re, %rb;
    setp.eq.u32 %p, %v, %rc;
""" + bit(2) + r"""
    add.u32 %v, %tot, %rc;
    setp.eq.u32 %p, %ag, %v;
""" + bit(3) + r"""
    setp.ge.u32 %p, %r0, %rb;
    setp.lt.and.u32 %p, %r0, %re, %p;
""" + bit(4) + r"""
    setp.ge.u32 %p, %r1, %rb;
    setp.lt.and.u32 %p, %r1, %re, %p;
""" + bit(5) + r"""
    // the value read back from the static array is a thread index below 64
""" + bit(6, "%s") + r"""
    st.shared.u32 [dyn], %f;
    ld.shared.u32 %f, [dyn];
    st.global.u32 [%o+4], %f;
END:
    ret;
}

.buffer A .u32 [2];
.buffer B .u32 [2];
.launch k <<< 1, 64, 200 >>> (A);
.launch k <<< 1, 64, 4096 >>> (B);
.expect A .u32 = { 200, 127 };
.expect B .u32 = { 4096, 127 };
""")

write("sreg_current_graph_exec", hdr("sm_80", "8.0") + r"""
// %current_graph_exec: "This register is 0 if the executing kernel is not part of a CUDA device graph"
// spec: PTX ISA 10.33
.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t;
    .reg .u64 %o, %a, %g;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u64 %g, %current_graph_exec;
    mul.wide.u32 %a, %t, 8;
    add.u64 %a, %o, %a;
    st.global.u64 [%a], %g;
    ret;
}

.buffer OUT .u64 [32];
.launch k <<< 1, 32 >>> (OUT);
.expect OUT .u64 = @@;
""", lst([0] * 32))

# ------------------------------------------------------------------------------------------------ locality domains
write("sreg_locality_domain", hdr("sm_100", "9.5") + r"""
// %locality_domain_id: "For the lifetime of a cluster, all threads within that cluster always read the same value";
// %locality_domain_supplemental_sm: 0 or 1, the same for the threads of a CTA. Each CTA (clusters of 2) checks its
// threads against thread 0 and stores thread 0's domain; one thread then compares the CTAs of each cluster.
// spec: PTX ISA 10.36, 10.37
.visible .entry k(.param .u64 p_out, .param .u64 p_dom) .reqnctapercluster 2
{
    .reg .u32 %t, %c, %id, %sp, %v, %f, %b;
    .reg .u64 %o, %dm, %a;
    .reg .pred %p, %q;
    .shared .align 4 .u32 first[2];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    ld.param.u64 %dm, [p_dom];
    cvta.to.global.u64 %dm, %dm;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    mov.u32 %id, %locality_domain_id;
    mov.u32 %sp, %locality_domain_supplemental_sm;
    setp.ne.u32 %q, %t, 0;
    @%q bra WAIT;
    st.shared.u32 [first], %id;
    st.shared.u32 [first+4], %sp;
    mul.wide.u32 %a, %c, 4;
    add.u64 %a, %dm, %a;
    st.global.u32 [%a], %id;
WAIT:
    bar.sync 0;
    mov.u32 %f, 0;
    ld.shared.u32 %v, [first];
    setp.eq.u32 %p, %v, %id;
""" + bit(0) + r"""
    ld.shared.u32 %v, [first+4];
    setp.eq.u32 %p, %v, %sp;
""" + bit(1) + r"""
    setp.le.u32 %p, %sp, 1;
""" + bit(2) + r"""
    mad.lo.u32 %t, %c, 32, %t;
""" + STORE_F + r"""
    ret;
}

// OUT[128] = 1: the two CTAs of each of the 4 clusters read one domain
.visible .entry check(.param .u64 p_out, .param .u64 p_dom)
{
    .reg .u32 %i, %u, %v, %ok;
    .reg .u64 %o, %dm, %a;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    ld.param.u64 %dm, [p_dom];
    cvta.to.global.u64 %dm, %dm;
    mov.u32 %ok, 1;
    mov.u32 %i, 0;
L:
    mul.wide.u32 %a, %i, 8;
    add.u64 %a, %dm, %a;
    ld.global.u32 %u, [%a];
    ld.global.u32 %v, [%a+4];
    setp.ne.u32 %p, %u, %v;
    @%p mov.u32 %ok, 0;
    add.u32 %i, %i, 1;
    setp.lt.u32 %p, %i, 4;
    @%p bra L;
    st.global.u32 [%o+1024], %ok;
    ret;
}

.buffer OUT .u32 [257];
.buffer DOM .u32 [8];
.launch k <<< 8, 32 >>> (OUT, DOM);
.launch check <<< 1, 1 >>> (OUT, DOM);
.expect OUT .u32 = @@;
""", lst([7] * 256 + [1]))

if __name__ == "__main__":
    print("batch 13 written")
