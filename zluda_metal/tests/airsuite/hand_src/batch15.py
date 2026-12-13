"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 15: the forms of membar / fence, PTX ISA 9.7.15.4,
with barrier.cluster.arrive.relaxed and ret.uni).
  - proxy_fence_forms: one lane per form of the bi-directional proxy fences, fence.proxy.proxykind,
    fence.proxy.proxykind.sem.scope (each .proxykind with each .sem, the scopes rotated) and membar.proxy.proxykind.
    Each lane writes its 16 bytes through the generic proxy, fences, then accesses them through the other side:
    .async / .async.global: a cp.async.bulk from global into shared memory reads them;
    .async.shared::cta / ::cluster: a cp.async.bulk from shared memory to global reads them (st.shared::cluster
    writes them for ::cluster);
    .alias: written through the generic address of a shared location, read through its .shared address.
  - sync_restrict_fences: the patterns of the ISA's examples (9.7.15.4) between two warps, the producers' warp 0
    and the consumers' warp 1:
    mbarrier.init, fence.mbarrier_init.release.cluster, barrier.cluster.arrive.relaxed, barrier.cluster.wait;
    st.shared::cta, fence.release.sync_restrict::shared::cta.cluster, mbarrier.arrive.relaxed.cluster
      / mbarrier.try_wait.relaxed.cluster, fence.acquire.sync_restrict::shared::cluster.cluster, ld.shared::cluster;
    the same with fence.proxy.async::generic.{release.sync_restrict::shared::cta,
      acquire.sync_restrict::shared::cluster}.cluster and a cp.async.bulk reading the shared data;
    a read of shared memory, fence.proxy.async::generic.release.sync_restrict::shared::cluster::read.cluster
      (releases the read only), then a cp.async.bulk overwriting it: the read saw the old data;
    a read of global memory, fence.alias.sync_restrict::read.release.sys, st.relaxed.sys of a flag / ld.relaxed.sys,
      fence.acquire.sys, then the consumer overwrites it: the read saw the old data;
    message passing with fence.release.cta / fence.cta (no .sem: .acq_rel), fence.sc.cluster / fence.acquire.cluster,
      membar.sys / membar.sys;
    ret.uni in a .func called with call.uni and at the end of the kernel.
The PTX is written by hand from the ISA text; Python computes the .expect lists."""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "cases", "hand")


def lst(vals, fmt="%d", per=8):
    vals = [fmt % v for v in vals]
    return "{\n" + ",\n".join("    " + ", ".join(vals[i:i + per]) for i in range(0, len(vals), per)) + "\n}"


def write(name, text):
    with open(os.path.join(OUT, name + ".ptx"), "w") as f:
        f.write(text.lstrip("\n"))


# ------------------------------------------------------------------------------------------------ proxy_fence_forms
KINDS = ["alias", "async", "async.global", "async.shared::cta", "async.shared::cluster"]
SEMS = ["sc", "acq_rel", "acquire", "release"]
SCOPES = ["cta", "cluster", "gpu", "sys"]


def path(kind):
    return {"alias": "alias", "async": "g2s", "async.global": "g2s", "async.shared::cta": "s2g",
            "async.shared::cluster": "s2gc"}[kind]


V = [("fence.proxy.%s;" % k, path(k)) for k in KINDS]
V += [("membar.proxy.%s;" % k, path(k)) for k in KINDS]
V += [("fence.proxy.%s.%s.%s;" % (k, s, SCOPES[(a + b) % 4]), path(k))
      for a, k in enumerate(KINDS) for b, s in enumerate(SEMS)]
V += [("fence.proxy.async;", "s2g"), ("membar.proxy.alias;", "alias")]
assert len(V) == 32
K = 0x5A5A5A5A
GIN = [(0x9E3779B1 * (i + 1) + 0x7F4A7C15 * (i >> 2)) & 0xFFFFFFFF for i in range(128)]
GMID0 = [0xDEAD0000 + i for i in range(128)]
GOUT = [v ^ K for v in GIN]
GMID = list(GMID0)
for l, (_, p) in enumerate(V):
    if p == "g2s":
        GMID[4 * l:4 * l + 4] = GOUT[4 * l:4 * l + 4]

blocks = []
for l, (f, p) in enumerate(V):
    b = ["V%d:  // %s (%s)" % (l, f, p)]
    if p == "g2s":
        b += ["    st.global.v4.u32 [%gm], {%c1, %c2, %c3, %c4};", "    " + f,
              "    mbarrier.arrive.expect_tx.shared::cta.b64 %st, [%mb], 16;",
              "    cp.async.bulk.shared::cta.global.mbarrier::complete_tx::bytes [%sa], [%gm], 16, [%mb];",
              "    mov.u32 %kind, 1;"]
    elif p in ("s2g", "s2gc"):
        if p == "s2g":
            b.append("    st.shared.v4.u32 [%sa], {%c1, %c2, %c3, %c4};")
        else:
            b.append("    st.shared::cluster.v4.u32 [%sc], {%c1, %c2, %c3, %c4};")
        b += ["    " + f, "    cp.async.bulk.global.shared::cta.bulk_group [%go], [%sa], 16;",
              "    cp.async.bulk.commit_group;", "    cp.async.bulk.wait_group 0;",
              "    mbarrier.arrive.shared::cta.b64 %st, [%mb];"]
    else:
        b += ["    st.v4.u32 [%gen], {%c1, %c2, %c3, %c4};", "    " + f,
              "    ld.shared.v4.u32 {%c1, %c2, %c3, %c4}, [%sa];",
              "    st.global.v4.u32 [%go], {%c1, %c2, %c3, %c4};",
              "    mbarrier.arrive.shared::cta.b64 %st, [%mb];"]
    b.append("    bra JOIN;")
    blocks.append("\n".join(b))
dispatch = "\n".join("    setp.eq.u32 %%pv, %%l, %d;\n    @%%pv bra V%d;" % (l, l) for l in range(32))

write("proxy_fence_forms", r"""
// the bi-directional proxy fences of PTX ISA 9.7.15.4 (fence.proxy.proxykind, fence.proxy.proxykind.sem.scope,
// membar.proxy.proxykind), one form per lane: a write through the generic proxy, the fence, then an access to the
// same bytes through the async proxy (cp.async.bulk) or through an aliased address. Written by hand.
// spec: PTX ISA 9.7.15.4 membar / fence; 9.7.10.28.4.1 cp.async.bulk; 9.7.15.16 mbarrier
.version 9.5
.target sm_90
.address_size 64

.visible .entry t(.param .u64 p_in, .param .u64 p_mid, .param .u64 p_out)
{
    .shared .align 16 .b8 sm[512];
    .shared .align 8 .b64 mbar;
    .reg .pred %pv, %done, %isg;
    .reg .u32 %l, %sa, %sc, %mb, %rank, %kind, %c<5>;
    .reg .u64 %gin, %gmid, %gout, %gi, %gm, %go, %off, %st, %sa64, %gen;
    ld.param.u64 %gin, [p_in];
    cvta.to.global.u64 %gin, %gin;
    ld.param.u64 %gmid, [p_mid];
    cvta.to.global.u64 %gmid, %gmid;
    ld.param.u64 %gout, [p_out];
    cvta.to.global.u64 %gout, %gout;
    mov.u32 %l, %tid.x;
    mul.wide.u32 %off, %l, 16;
    add.u64 %gi, %gin, %off;
    add.u64 %gm, %gmid, %off;
    add.u64 %go, %gout, %off;
    mov.u32 %sa, sm;
    mad.lo.u32 %sa, %l, 16, %sa;
    cvt.u64.u32 %sa64, %sa;
    cvta.shared.u64 %gen, %sa64;
    mov.u32 %rank, %cluster_ctarank;
    mapa.shared::cluster.u32 %sc, %sa, %rank;
    mov.u32 %mb, mbar;
    setp.eq.u32 %pv, %l, 0;
    @%pv mbarrier.init.shared::cta.b64 [%mb], 32;
    bar.sync 0;
    ld.global.v4.u32 {%c1, %c2, %c3, %c4}, [%gi];
    xor.b32 %c1, %c1, 0x5A5A5A5A;
    xor.b32 %c2, %c2, 0x5A5A5A5A;
    xor.b32 %c3, %c3, 0x5A5A5A5A;
    xor.b32 %c4, %c4, 0x5A5A5A5A;
    mov.u32 %kind, 0;
@@DISPATCH@@
    bra JOIN;
@@BLOCKS@@
JOIN:
    mbarrier.try_wait.parity.shared::cta.b64 %done, [%mb], 0;
    @!%done bra JOIN;
    setp.eq.u32 %isg, %kind, 1;
    @%isg ld.shared.v4.u32 {%c1, %c2, %c3, %c4}, [%sa];
    @%isg st.global.v4.u32 [%go], {%c1, %c2, %c3, %c4};
    ret;
}

.buffer IN .u32 = @@IN@@;
.buffer MID .u32 = @@MID0@@;
.buffer OUT .u32 [128];
.launch t <<<1, 32>>> (IN, MID, OUT);
.expect OUT .u32 = @@OUT@@;
.expect MID .u32 = @@MID@@;
""".replace("@@DISPATCH@@", dispatch).replace("@@BLOCKS@@", "\n".join(blocks))
      .replace("@@IN@@", lst(GIN, "0x%08X")).replace("@@MID0@@", lst(GMID0, "0x%08X"))
      .replace("@@OUT@@", lst(GOUT, "0x%08X")).replace("@@MID@@", lst(GMID, "0x%08X")))

# ------------------------------------------------------------------------------------------------ sync_restrict_fences
G5 = [(0x6C078965 * (i + 3)) & 0xFFFFFFFF for i in range(32)]
GNEW = [(0x41C64E6D * (i + 11) + 12345) & 0xFFFFFFFF for i in range(32)]
OUT1 = [l * 5 + 1 for l in range(32)]
OUT2 = [l * 11 + 2 for l in range(32)]
OUT3 = [l * 3 + 7 for l in range(32)]
OUT6 = [l * 17 + 3 + 1000 * k for k in range(3) for l in range(32)]
OUT7 = [2 * t for t in range(64)]

write("sync_restrict_fences", r"""
// the restricted and uni-directional fences of PTX ISA 9.7.15.4 in the patterns of its examples, between the
// producers' warp 0 and the consumers' warp 1 (lane l of each: element l); written by hand.
// spec: PTX ISA 9.7.15.4 membar / fence; 9.7.15.3 barrier.cluster; 9.7.15.16 mbarrier; 9.7.10.28.4.1 cp.async.bulk;
// 9.7.14.5 call; 9.7.14.6 ret; 8 Memory Consistency Model (release and acquire patterns)
// Metal's atomics are relaxed: every fence here with a .sem (the acquire ones and the proxy fences with .release /
// .acquire included) must be a fence in the AIR, besides those of the mbarrier and bulk-copy helpers.
// air-require: call void @air\.atomic\.fence >= 69
.version 9.5
.target sm_90
.address_size 64

.func (.reg .u32 r) twice(.reg .u32 a)
{
    add.u32 r, a, a;
    ret.uni;
}

.visible .entry t(.param .u64 p_out1, .param .u64 p_out2, .param .u64 p_out3, .param .u64 p_out4,
                  .param .u64 p_g5, .param .u64 p_flag5, .param .u64 p_out5, .param .u64 p_gnew,
                  .param .u64 p_dd, .param .u64 p_fl, .param .u64 p_out6, .param .u64 p_out7)
{
    .shared .align 16 .u32 s1[32];
    .shared .align 16 .u32 s2[32];
    .shared .align 16 .u32 s3[32];
    .shared .align 8 .b64 b1;
    .shared .align 8 .b64 b2;
    .shared .align 8 .b64 b3;
    .shared .align 8 .b64 b4;
    .reg .pred %p0, %pw, %done, %q;
    .reg .u32 %t, %l, %w, %v, %f, %rank, %a, %ac, %r;
    .reg .u64 %o1, %o2, %o3, %o4, %g5, %f5, %o5, %gn, %dd, %fl, %o6, %o7, %off, %pa, %pb, %st;
    ld.param.u64 %o1, [p_out1];
    cvta.to.global.u64 %o1, %o1;
    ld.param.u64 %o2, [p_out2];
    cvta.to.global.u64 %o2, %o2;
    ld.param.u64 %o3, [p_out3];
    cvta.to.global.u64 %o3, %o3;
    ld.param.u64 %o4, [p_out4];
    cvta.to.global.u64 %o4, %o4;
    ld.param.u64 %g5, [p_g5];
    cvta.to.global.u64 %g5, %g5;
    ld.param.u64 %f5, [p_flag5];
    cvta.to.global.u64 %f5, %f5;
    ld.param.u64 %o5, [p_out5];
    cvta.to.global.u64 %o5, %o5;
    ld.param.u64 %gn, [p_gnew];
    cvta.to.global.u64 %gn, %gn;
    ld.param.u64 %dd, [p_dd];
    cvta.to.global.u64 %dd, %dd;
    ld.param.u64 %fl, [p_fl];
    cvta.to.global.u64 %fl, %fl;
    ld.param.u64 %o6, [p_out6];
    cvta.to.global.u64 %o6, %o6;
    ld.param.u64 %o7, [p_out7];
    cvta.to.global.u64 %o7, %o7;
    mov.u32 %t, %tid.x;
    and.b32 %l, %t, 31;
    shr.u32 %w, %t, 5;
    mov.u32 %rank, %cluster_ctarank;
    setp.eq.u32 %p0, %t, 0;
    setp.eq.u32 %pw, %w, 0;

    // ret.uni: out7[t] = twice(t)
    call.uni (%r), twice, (%t);
    mul.wide.u32 %off, %t, 4;
    add.u64 %pa, %o7, %off;
    st.global.u32 [%pa], %r;
    mul.wide.u32 %off, %l, 4;

    // the old data of s3, the barriers, then the example's initialization: fence.mbarrier_init.release.cluster and
    // barrier.cluster.arrive.relaxed / barrier.cluster.wait
    mad.lo.u32 %v, %l, 3, 7;
    mov.u32 %a, s3;
    mad.lo.u32 %a, %l, 4, %a;
    @%pw st.shared.u32 [%a], %v;
    mov.u32 %a, b1;
    @%p0 mbarrier.init.shared::cta.b64 [%a], 32;
    mov.u32 %a, b2;
    @%p0 mbarrier.init.shared::cta.b64 [%a], 32;
    mov.u32 %a, b3;
    @%p0 mbarrier.init.shared::cta.b64 [%a], 32;
    mov.u32 %a, b4;
    @%p0 mbarrier.init.shared::cta.b64 [%a], 1;
    @%p0 fence.mbarrier_init.release.cluster;
    barrier.cluster.arrive.relaxed;
    barrier.cluster.wait;
    bar.sync 0;
    @!%pw bra CONSUMER;

    // ---------------------------------------------------------------- warp 0
    // s1[l] through .shared::cta, released for .shared::cta only, then the relaxed arrive on b1
    mad.lo.u32 %v, %l, 5, 1;
    mov.u32 %a, s1;
    mad.lo.u32 %a, %l, 4, %a;
    st.shared::cta.u32 [%a], %v;
    fence.release.sync_restrict::shared::cta.cluster;
    mov.u32 %a, b1;
    mapa.shared::cluster.u32 %ac, %a, %rank;
    mbarrier.arrive.relaxed.cluster.shared::cluster.b64 _, [%ac];
    // s2[l], released from the generic to the async proxy
    mad.lo.u32 %v, %l, 11, 2;
    mov.u32 %a, s2;
    mad.lo.u32 %a, %l, 4, %a;
    st.shared::cta.u32 [%a], %v;
    fence.proxy.async::generic.release.sync_restrict::shared::cta.cluster;
    mov.u32 %a, b2;
    mapa.shared::cluster.u32 %ac, %a, %rank;
    mbarrier.arrive.relaxed.cluster.shared::cluster.b64 _, [%ac];
    // the old s3[l] read, the read released, then the arrive on b3 (warp 1 then overwrites s3 asynchronously)
    mov.u32 %a, s3;
    mad.lo.u32 %a, %l, 4, %a;
    mapa.shared::cluster.u32 %ac, %a, %rank;
    ld.shared::cluster.u32 %v, [%ac];
    add.u64 %pa, %o3, %off;
    st.global.u32 [%pa], %v;
    fence.proxy.async::generic.release.sync_restrict::shared::cluster::read.cluster;
    mov.u32 %a, b3;
    mapa.shared::cluster.u32 %ac, %a, %rank;
    mbarrier.arrive.relaxed.cluster.shared::cluster.b64 _, [%ac];
    // g5[l] read, the read released by the generic alias fence, then the flag (warp 1 then overwrites g5[l])
    add.u64 %pa, %g5, %off;
    ld.global.u32 %v, [%pa];
    add.u64 %pb, %o5, %off;
    st.global.u32 [%pb], %v;
    fence.alias.sync_restrict::read.release.sys;
    add.u64 %pa, %f5, %off;
    st.relaxed.sys.global.u32 [%pa], 1;
    // message passing: dd[k][l] then fl[k][l], k = 0: fence.release.cta, 1: fence.sc.cluster, 2: membar.sys
    mad.lo.u32 %v, %l, 17, 3;
    add.u64 %pa, %dd, %off;
    add.u64 %pb, %fl, %off;
    st.global.u32 [%pa], %v;
    fence.release.cta;
    st.relaxed.cta.global.u32 [%pb], 1;
    add.u32 %v, %v, 1000;
    st.global.u32 [%pa+128], %v;
    fence.sc.cluster;
    st.relaxed.cluster.global.u32 [%pb+128], 1;
    add.u32 %v, %v, 1000;
    st.global.u32 [%pa+256], %v;
    membar.sys;
    st.volatile.global.u32 [%pb+256], 1;
    bra DONE;

    // ---------------------------------------------------------------- warp 1
CONSUMER:
    mov.u32 %a, b1;
W1:
    mbarrier.try_wait.parity.relaxed.cluster.shared::cta.b64 %done, [%a], 0;
    @!%done bra W1;
    fence.acquire.sync_restrict::shared::cluster.cluster;
    mov.u32 %a, s1;
    mad.lo.u32 %a, %l, 4, %a;
    mapa.shared::cluster.u32 %ac, %a, %rank;
    ld.shared::cluster.u32 %v, [%ac];
    add.u64 %pa, %o1, %off;
    st.global.u32 [%pa], %v;
    // s2 to out2 by cp.async.bulk (async proxy), after the acquire from the generic proxy
    mov.u32 %a, b2;
W2:
    mbarrier.try_wait.parity.relaxed.cluster.shared::cta.b64 %done, [%a], 0;
    @!%done bra W2;
    fence.proxy.async::generic.acquire.sync_restrict::shared::cluster.cluster;
    setp.eq.u32 %q, %l, 0;
    mov.u32 %a, s2;
    @%q cp.async.bulk.global.shared::cta.bulk_group [%o2], [%a], 128;
    @%q cp.async.bulk.commit_group;
    @%q cp.async.bulk.wait_group 0;
    // once warp 0's reads of s3 are released: gnew over s3 by cp.async.bulk, then s3 to out4
    mov.u32 %a, b3;
W3:
    mbarrier.try_wait.parity.relaxed.cluster.shared::cta.b64 %done, [%a], 0;
    @!%done bra W3;
    fence.proxy.async::generic.acquire.sync_restrict::shared::cluster.cluster;
    mov.u32 %a, b4;
    mov.u32 %ac, s3;
    @%q mbarrier.arrive.expect_tx.shared::cta.b64 %st, [%a], 128;
    @%q cp.async.bulk.shared::cta.global.mbarrier::complete_tx::bytes [%ac], [%gn], 128, [%a];
W4:
    mbarrier.try_wait.parity.shared::cta.b64 %done, [%a], 0;
    @!%done bra W4;
    mad.lo.u32 %ac, %l, 4, %ac;
    ld.shared.u32 %v, [%ac];
    add.u64 %pa, %o4, %off;
    st.global.u32 [%pa], %v;
    // once warp 0's read of g5[l] is released: the new g5[l]
    add.u64 %pa, %f5, %off;
W5:
    ld.relaxed.sys.global.u32 %f, [%pa];
    setp.eq.u32 %done, %f, 0;
    @%done bra W5;
    fence.acquire.sys;
    mad.lo.u32 %v, %l, 13, 5;
    add.u64 %pa, %g5, %off;
    st.global.u32 [%pa], %v;
    // message passing: fence.cta (fence.acq_rel.cta), fence.acquire.cluster, membar.sys after the flag
    add.u64 %pa, %dd, %off;
    add.u64 %pb, %fl, %off;
W6:
    ld.relaxed.cta.global.u32 %f, [%pb];
    setp.eq.u32 %done, %f, 0;
    @%done bra W6;
    fence.cta;
    ld.global.u32 %v, [%pa];
    add.u64 %pa, %o6, %off;
    st.global.u32 [%pa], %v;
    add.u64 %pa, %dd, %off;
W7:
    ld.relaxed.cluster.global.u32 %f, [%pb+128];
    setp.eq.u32 %done, %f, 0;
    @%done bra W7;
    fence.acquire.cluster;
    ld.global.u32 %v, [%pa+128];
    add.u64 %pa, %o6, %off;
    st.global.u32 [%pa+128], %v;
    add.u64 %pa, %dd, %off;
W8:
    ld.volatile.global.u32 %f, [%pb+256];
    setp.eq.u32 %done, %f, 0;
    @%done bra W8;
    membar.sys;
    ld.global.u32 %v, [%pa+256];
    add.u64 %pa, %o6, %off;
    st.global.u32 [%pa+256], %v;
DONE:
    bar.sync 0;
    ret.uni;
}

.buffer OUT1 .u32 [32];
.buffer OUT2 .u32 [32];
.buffer OUT3 .u32 [32];
.buffer OUT4 .u32 [32];
.buffer G5 .u32 = @@G5@@;
.buffer FLAG5 .u32 [32];
.buffer OUT5 .u32 [32];
.buffer GNEW .u32 = @@GNEW@@;
.buffer DD .u32 [96];
.buffer FL .u32 [96];
.buffer OUT6 .u32 [96];
.buffer OUT7 .u32 [64];
.launch t <<<1, 64>>> (OUT1, OUT2, OUT3, OUT4, G5, FLAG5, OUT5, GNEW, DD, FL, OUT6, OUT7);
.expect OUT1 .u32 = @@OUT1@@;
.expect OUT2 .u32 = @@OUT2@@;
.expect OUT3 .u32 = @@OUT3@@;
.expect OUT4 .u32 = @@GNEW@@;
.expect OUT5 .u32 = @@G5@@;
.expect G5 .u32 = @@G5NEW@@;
.expect FLAG5 .u32 = @@ONES32@@;
.expect FL .u32 = @@ONES96@@;
.expect DD .u32 = @@OUT6@@;
.expect OUT6 .u32 = @@OUT6@@;
.expect OUT7 .u32 = @@OUT7@@;
""".replace("@@G5NEW@@", lst([l * 13 + 5 for l in range(32)])).replace("@@G5@@", lst(G5, "0x%08X"))
      .replace("@@GNEW@@", lst(GNEW, "0x%08X")).replace("@@OUT1@@", lst(OUT1)).replace("@@OUT2@@", lst(OUT2))
      .replace("@@OUT3@@", lst(OUT3)).replace("@@ONES32@@", lst([1] * 32)).replace("@@ONES96@@", lst([1] * 96))
      .replace("@@OUT6@@", lst(OUT6)).replace("@@OUT7@@", lst(OUT7)))
