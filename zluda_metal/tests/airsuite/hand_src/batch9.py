"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 9: cache hints, exit, barrier, elect, the
per-thread stack, clusters (distributed shared memory, st.async, red.async), cp.async, bulk copies, mbarrier phases
and transaction counts, griddepcontrol / nanosleep / setmaxnreg / pmevent, trap and brkpt).
The PTX is written by hand; Python only computes the .expect lists."""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "cases", "hand")
M32 = 0xFFFFFFFF


def lst(vals, fmt="0x%X", per=8):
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


# ------------------------------------------------------------------------------------------------ cache_hints
IN = [(i * 2654435761 + 12345) & M32 for i in range(64 * 4)]
rows = []
for t in range(64):
    rows += IN[0:4]
    rows.append((IN[5] + t) & M32)
    rows.append(sum(IN[4 * t:4 * t + 4]) & M32)
    rows.append(IN[4 * t + 1])
    rows.append((t * 7 + 1) & M32)
write("cache_hints", hdr("sm_90", "8.0") + r"""
// cache and eviction hints, which do not change a program's results: prefetch / prefetchu, createpolicy and
// .L2::cache_hint loads and stores, applypriority, .L1::evict_* loads and ldu (a read-only load from an address
// common to the warp), and discard (the L2 line's data becomes undefined; it is written again afterwards).
// spec: PTX ISA 9.7.9.8 ld (eviction priorities, .L2::cache_hint), 9.7.9.9 ldu, 9.7.9.10 st, 9.7.9.15 prefetch /
// prefetchu, 9.7.9.16 applypriority, 9.7.9.17 discard, 9.7.9.18 createpolicy
.visible .entry hints(.param .u64 p_in, .param .u64 p_out, .param .u64 p_tmp)
{
    .reg .u32 %t, %x, %y, %z, %w, %s, %v, %k;
    .reg .u64 %in, %out, %tmp, %pa, %pol, %pol2, %off, %po, %pt;
    .reg .pred %p0;
    ld.param.u64 %in, [p_in];
    ld.param.u64 %out, [p_out];
    ld.param.u64 %tmp, [p_tmp];
    cvta.to.global.u64 %in, %in;
    cvta.to.global.u64 %out, %out;
    cvta.to.global.u64 %tmp, %tmp;
    mov.u32 %t, %tid.x;
    mul.wide.u32 %off, %t, 16;
    add.u64 %pa, %in, %off;
    prefetch.global.L1 [%pa];
    prefetch.global.L2 [%pa];
    prefetch.global.L2::evict_last [%pa];
    prefetch.global.L2::evict_normal [%pa];
    prefetchu.L1 [%pa];
    createpolicy.fractional.L2::evict_last.b64 %pol, 1.0;
    createpolicy.fractional.L2::evict_first.L2::evict_unchanged.b64 %pol2, 0.5;
    applypriority.global.L2::evict_normal [%in], 128;
    // ldu from addresses common to all threads
    ldu.global.v4.u32 {%x, %y, %z, %w}, [%in];
    mul.wide.u32 %po, %t, 32;
    add.u64 %po, %out, %po;
    st.global.v4.u32 [%po], {%x, %y, %z, %w};
    ldu.global.u32 %v, [%in+20];
    add.u32 %v, %v, %t;
    st.global.u32 [%po+16], %v;
    // a load with a cache policy
    ld.global.L2::cache_hint.v4.u32 {%x, %y, %z, %w}, [%pa], %pol;
    add.u32 %s, %x, %y;
    add.u32 %s, %s, %z;
    add.u32 %s, %s, %w;
    st.global.u32 [%po+20], %s;
    ld.global.L1::evict_first.u32 %v, [%pa+4];
    st.global.u32 [%po+24], %v;
    // discard the scratch line (thread 0), then every thread writes its word with a policy and reads it back
    setp.eq.u32 %p0, %t, 0;
    @%p0 discard.global.L2 [%tmp], 128;
    bar.sync 0;
    mul.wide.u32 %pt, %t, 4;
    add.u64 %pt, %tmp, %pt;
    mad.lo.u32 %k, %t, 7, 1;
    st.global.L2::cache_hint.u32 [%pt], %k, %pol2;
    ld.global.L1::no_allocate.u32 %v, [%pt];
    st.global.u32 [%po+28], %v;
    ret;
}

.buffer IN .u32 = @@;
.buffer OUT .u32 [512];
.buffer TMP .u32 [64];
.launch hints <<< 1, 64 >>> (IN, OUT, TMP);
.expect OUT .u32 = @@;
""", lst(IN), lst(rows))

# ------------------------------------------------------------------------------------------------ exit_threads
SENT = 0xDEADBEEF
rows = [t * 10 if t % 4 in (0, 2) else SENT for t in range(64)]
write("exit_threads", hdr("sm_80", "8.0") + r"""
// exit ends the executing thread: threads with t % 4 == 1 exit in the kernel, threads with t % 4 == 3 inside a
// .func; the others go on and write their result. The exited threads' words keep the buffer's initial value.
// spec: PTX ISA 9.7.12.5 exit
.func exit_if_three(.param .u32 x)
{
    .reg .u32 %x;
    .reg .pred %p;
    ld.param.u32 %x, [x];
    setp.eq.u32 %p, %x, 3;
    @%p exit;
    ret;
}

.visible .entry exits(.param .u64 p_out)
{
    .reg .u32 %t, %r, %v;
    .reg .u64 %o, %off;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    and.b32 %r, %t, 3;
    setp.eq.u32 %p, %r, 1;
    @%p exit;
    {
        .param .u32 a;
        st.param.u32 [a], %r;
        call exit_if_three, (a);
    }
    mul.lo.u32 %v, %t, 10;
    mul.wide.u32 %off, %t, 4;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
    ret;
}

.buffer OUT .u32 = @@;
.launch exits <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([SENT] * 64), lst(rows))

# ------------------------------------------------------------------------------------------------ barrier_forms
# shared rotate with barrier.sync (all threads), barrier.sync.aligned with a thread count, and a producer /
# consumer pair of barrier.arrive / barrier.sync on barrier 3 with 128 threads
rows = []
for t in range(128):
    a = ((t + 1) % 128) * 3
    b = ((t + 5) % 128) * 3 + 1
    c = t * 3 + 2 if t < 64 else 0
    rows += [a, b, c]
write("barrier_forms", hdr("sm_80", "8.0") + r"""
// the barrier spelling of bar: barrier.sync with no thread count (all threads), barrier.sync.aligned with a count,
// barrier.arrive (producers: threads 64-127) and barrier.sync (consumers: threads 0-63) on barrier 3 with a count of
// 128; each exchange goes through shared memory.
// spec: PTX ISA 9.7.13.1 bar, barrier
.visible .entry barriers(.param .u64 p_out)
{
    .shared .align 4 .u32 s[128];
    .shared .align 4 .u32 q[64];
    .reg .u32 %t, %v, %n, %a;
    .reg .u64 %o, %off;
    .reg .pred %prod;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mul.wide.u32 %off, %t, 12;
    add.u64 %o, %o, %off;
    mov.u32 %a, s;
    mad.lo.u32 %a, %t, 4, %a;
    mul.lo.u32 %v, %t, 3;
    st.shared.u32 [%a], %v;
    barrier.sync 0;
    add.u32 %n, %t, 1;
    and.b32 %n, %n, 127;
    mov.u32 %a, s;
    mad.lo.u32 %a, %n, 4, %a;
    ld.shared.u32 %v, [%a];
    st.global.u32 [%o], %v;
    barrier.sync.aligned 1, 128;
    mov.u32 %a, s;
    mad.lo.u32 %a, %t, 4, %a;
    mad.lo.u32 %v, %t, 3, 1;
    st.shared.u32 [%a], %v;
    barrier.sync.aligned 2, 128;
    add.u32 %n, %t, 5;
    and.b32 %n, %n, 127;
    mov.u32 %a, s;
    mad.lo.u32 %a, %n, 4, %a;
    ld.shared.u32 %v, [%a];
    st.global.u32 [%o+4], %v;
    setp.ge.u32 %prod, %t, 64;
    @!%prod bra CONSUMER;
    // producers: write q[t - 64], arrive
    sub.u32 %n, %t, 64;
    mov.u32 %a, q;
    mad.lo.u32 %a, %n, 4, %a;
    mad.lo.u32 %v, %n, 3, 2;
    st.shared.u32 [%a], %v;
    barrier.arrive 3, 128;
    mov.u32 %v, 0;
    st.global.u32 [%o+8], %v;
    bra DONE;
CONSUMER:
    barrier.sync 3, 128;
    mov.u32 %a, q;
    mad.lo.u32 %a, %t, 4, %a;
    ld.shared.u32 %v, [%a];
    st.global.u32 [%o+8], %v;
DONE:
    ret;
}

.buffer OUT .u32 [384];
.launch barriers <<< 1, 128 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(rows))

# ------------------------------------------------------------------------------------------------ elect_leader
# full warps, then the lanes with bit 2 clear (membermask 0x0F0F0F0F) in a divergent branch
rows = []
for t in range(64):
    rows += [1, 1 if (t % 32) & 4 == 0 else 7]
write("elect_leader", hdr("sm_90", "8.0") + r"""
// elect.sync d|p, membermask: one leader among the threads of membermask (which one the ISA does not say); d is
// the leader's lane in every thread, p is true in the leader alone. Each thread checks: the ballot of p is exactly
// the bit of lane d, and lane d is in membermask; once with all 32 lanes, once in a divergent branch with the lanes
// of membermask 0x0F0F0F0F (the other lanes write 7).
// spec: PTX ISA 9.7.13.10 elect.sync
.visible .entry elect(.param .u64 p_out)
{
    .reg .u32 %t, %lane, %d, %b, %bit, %ok, %v;
    .reg .u64 %o, %off;
    .reg .pred %p, %q, %in;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %lane, %laneid;
    mul.wide.u32 %off, %t, 8;
    add.u64 %o, %o, %off;
    elect.sync %d|%p, 0xffffffff;
    vote.sync.ballot.b32 %b, %p, 0xffffffff;
    shl.b32 %bit, 1, %d;
    setp.eq.u32 %q, %b, %bit;
    selp.u32 %ok, 1, 0, %q;
    st.global.u32 [%o], %ok;
    and.b32 %v, %lane, 4;
    setp.eq.u32 %in, %v, 0;
    mov.u32 %ok, 7;
    @!%in bra SKIP;
    elect.sync %d|%p, 0x0f0f0f0f;
    vote.sync.ballot.b32 %b, %p, 0x0f0f0f0f;
    shl.b32 %bit, 1, %d;
    setp.eq.u32 %q, %b, %bit;
    and.b32 %v, %bit, 0x0f0f0f0f;
    setp.ne.and.u32 %q, %v, 0, %q;
    selp.u32 %ok, 1, 0, %q;
SKIP:
    st.global.u32 [%o+4], %ok;
    ret;
}

.buffer OUT .u32 [128];
.launch elect <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(rows, "%d"))

# ------------------------------------------------------------------------------------------------ misc_hints
rows = []
for t in range(64):
    rows.append((t * t + 3) & M32)
write("misc_hints", hdr("sm_90a", "8.0") + r"""
// instructions without an effect on the program's results: griddepcontrol (no dependent launch here),
// nanosleep (an immediate and a register: a delay in [0, 2t]), setmaxnreg (.inc / .dec, with a count the kernel's
// .maxnreg allows) and pmevent; the computation around them is unchanged. %globaltimer does not go backwards across
// the nanosleep.
// spec: PTX ISA 9.7.13.13 griddepcontrol, 9.7.19.2 nanosleep, 9.7.19.5 setmaxnreg, 9.7.19.3 pmevent
.visible .entry hints(.param .u64 p_out, .param .u64 p_ok)
.maxnreg 128
{
    .reg .u32 %t, %v, %d;
    .reg .u64 %o, %off, %t0, %t1, %ok;
    .reg .pred %p;
    griddepcontrol.wait;
    ld.param.u64 %o, [p_out];
    ld.param.u64 %ok, [p_ok];
    cvta.to.global.u64 %o, %o;
    cvta.to.global.u64 %ok, %ok;
    mov.u32 %t, %tid.x;
    mov.u64 %t0, %globaltimer;
    nanosleep.u32 100;
    and.b32 %d, %t, 7;
    nanosleep.u32 %d;
    mov.u64 %t1, %globaltimer;
    setmaxnreg.inc.sync.aligned.u32 96;
    mul.lo.u32 %v, %t, %t;
    pmevent 3;
    pmevent.mask 0x10;
    add.u32 %v, %v, 3;
    setmaxnreg.dec.sync.aligned.u32 64;
    mul.wide.u32 %off, %t, 4;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
    setp.ge.u64 %p, %t1, %t0;
    selp.u32 %v, 1, 0, %p;
    add.u64 %ok, %ok, %off;
    st.global.u32 [%ok], %v;
    griddepcontrol.launch_dependents;
    ret;
}

.buffer OUT .u32 [64];
.buffer OK .u32 [64];
.launch hints <<< 1, 64 >>> (OUT, OK);
.expect OUT .u32 = @@;
.expect OK .u32 = @@;
""", lst(rows), lst([1] * 64, "%d"))

# ------------------------------------------------------------------------------------------------ stack_alloca
rows = []
for t in range(32):
    rows += [t, t + 1, t + 2, t + 3, 1, 1, 1, t * 5]
write("stack_alloca", hdr("sm_90", "8.0") + r"""
// alloca on the per-thread stack: 64 bytes aligned to 16 (an immediate size) and 32 bytes aligned to 8 (a
// register size) inside a stacksave / stackrestore region, then 16 more after the restore. Each block is written and
// read with ld.local / st.local through the returned address; the checks: the alignments, the first two blocks do not
// overlap, and the first block's data is intact after the inner region is released and reused.
// spec: PTX ISA 9.7.17.1 stacksave, 9.7.17.2 stackrestore, 9.7.17.3 alloca
.visible .entry stack(.param .u64 p_out)
{
    .reg .u32 %t, %v, %w, %x, %y, %z, %c1, %c2, %c3;
    .reg .u64 %o, %off, %s0, %s1, %p1, %p2, %p3, %e1, %e2, %r, %sz;
    .reg .pred %q, %q2;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mul.wide.u32 %off, %t, 32;
    add.u64 %o, %o, %off;
    stacksave.u64 %s0;
    alloca.u64 %p1, 64, 16;
    st.local.u32 [%p1], %t;
    add.u32 %v, %t, 1;
    st.local.u32 [%p1+4], %v;
    add.u32 %v, %t, 2;
    st.local.u32 [%p1+56], %v;
    add.u32 %v, %t, 3;
    st.local.u32 [%p1+60], %v;
    stacksave.u64 %s1;
    mov.u64 %sz, 32;
    alloca.u64 %p2, %sz, 8;
    mov.u32 %v, 0xFFFFFFFF;
    st.local.u32 [%p2], %v;
    st.local.u32 [%p2+28], %v;
    // alignment of both, and [p2, p2 + 32) outside [p1, p1 + 64)
    and.b64 %r, %p1, 15;
    setp.eq.u64 %q, %r, 0;
    and.b64 %r, %p2, 7;
    setp.eq.and.u64 %q, %r, 0, %q;
    selp.u32 %c1, 1, 0, %q;
    add.u64 %e1, %p1, 64;
    add.u64 %e2, %p2, 32;
    setp.le.u64 %q, %e2, %p1;
    setp.ge.u64 %q2, %p2, %e1;
    or.pred %q, %q, %q2;
    selp.u32 %c2, 1, 0, %q;
    stackrestore.u64 %s1;
    alloca.u64 %p3, 16, 8;
    mul.lo.u32 %v, %t, 5;
    st.local.u32 [%p3+8], %v;
    and.b64 %r, %p3, 7;
    setp.eq.u64 %q, %r, 0;
    selp.u32 %c3, 1, 0, %q;
    ld.local.u32 %w, [%p1];
    ld.local.u32 %x, [%p1+4];
    ld.local.u32 %y, [%p1+56];
    ld.local.u32 %z, [%p1+60];
    st.global.v4.u32 [%o], {%w, %x, %y, %z};
    ld.local.u32 %v, [%p3+8];
    st.global.v4.u32 [%o+16], {%c1, %c2, %c3, %v};
    stackrestore.u64 %s0;
    ret;
}

.buffer OUT .u32 [256];
.launch stack <<< 1, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(rows, "%d"))

# ------------------------------------------------------------------------------------------------ cluster_dsmem
rows = []
for cta in range(4):
    cl, r = cta // 2, cta % 2
    other = r ^ 1
    for t in range(64):
        v = other * 1000 + t + cl * 100000
        rows += [v, other, v, other, r, 2]
write("cluster_dsmem", hdr("sm_90", "8.0") + r"""
// distributed shared memory in clusters of 2 CTAs (4 CTAs: 2 clusters): each CTA fills its .shared array, the
// cluster synchronizes (barrier.cluster.arrive / wait), and each thread reads the other CTA's element through
// mapa (a .shared::cluster address, and a generic one) with ld.shared::cluster and a generic ld, and asks
// getctarank for the rank of both addresses. A last barrier.cluster keeps the arrays alive until all reads are done.
// spec: PTX ISA 9.7.9.19 mapa, 9.7.9.20 getctarank, 9.7.13.1 barrier.cluster, 5.1.4 Shared State Space (.shared::cluster),
// 10.15 cluster special registers
.visible .entry dsmem(.param .u64 p_out)
.reqnctapercluster 2, 1, 1
{
    .shared .align 4 .u32 buf[64];
    .reg .u32 %t, %r, %c, %v, %other, %la, %ra, %rk, %v2, %rk2, %nr, %cta, %idx;
    .reg .u64 %o, %off, %g, %gr;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %r, %cluster_ctarank;
    mov.u32 %c, %clusterid.x;
    mov.u32 %nr, %cluster_nctarank;
    mov.u32 %cta, %ctaid.x;
    mad.lo.u32 %v, %r, 1000, %t;
    mad.lo.u32 %v, %c, 100000, %v;
    mov.u32 %la, buf;
    mad.lo.u32 %la, %t, 4, %la;
    st.shared.u32 [%la], %v;
    barrier.cluster.arrive;
    barrier.cluster.wait;
    xor.b32 %other, %r, 1;
    mapa.shared::cluster.u32 %ra, %la, %other;
    ld.shared::cluster.u32 %v, [%ra];
    getctarank.shared::cluster.u32 %rk, %ra;
    cvta.shared.u64 %g, buf;
    mul.wide.u32 %off, %t, 4;
    add.u64 %g, %g, %off;
    mapa.u64 %gr, %g, %other;
    ld.u32 %v2, [%gr];
    getctarank.u64 %rk2, %gr;
    barrier.cluster.arrive.release;
    barrier.cluster.wait.acquire;
    mad.lo.u32 %idx, %cta, 64, %t;
    mul.wide.u32 %off, %idx, 24;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
    st.global.u32 [%o+4], %rk;
    st.global.u32 [%o+8], %v2;
    st.global.u32 [%o+12], %rk2;
    st.global.u32 [%o+16], %r;
    st.global.u32 [%o+20], %nr;
    ret;
}

.buffer OUT .u32 [1536];
.launch dsmem <<< 4, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(rows, "%d"))

# ------------------------------------------------------------------------------------------------ cluster_async
rows = []
for cta in range(2):
    other = cta ^ 1
    for t in range(64):
        rows += [other * 5000 + t * 3, 64, 1]
write("cluster_async", hdr("sm_90", "8.1") + r"""
// asynchronous writes into the other CTA of a cluster of 2, completed through its mbarrier: each CTA's mbarrier
// expects one arrival and 512 bytes (mbarrier.arrive.expect_tx by thread 0, after fence.mbarrier_init and a cluster
// barrier); every thread of the other CTA stores one word with st.async and adds 1 to a counter with red.async, each
// counting its 4 bytes with complete_tx. After the phase completes (try_wait.parity) each thread reads the word the
// other CTA's thread wrote, and the counter (64).
// spec: PTX ISA 9.7.9.12 st.async, 9.7.13.8 red.async, 9.7.13.15 mbarrier (expect_tx, complete_tx, tx-count),
// 9.7.13.4 fence.mbarrier_init
.visible .entry casync(.param .u64 p_out)
.reqnctapercluster 2, 1, 1
{
    .shared .align 8 .b64 mb;
    .shared .align 4 .u32 inbox[64];
    .shared .align 4 .u32 counter;
    .reg .u32 %t, %r, %other, %a, %ra, %m, %rm, %cnt, %rc, %v, %one, %ok;
    .reg .u64 %o, %off, %st;
    .reg .pred %p0, %done;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %r, %cluster_ctarank;
    xor.b32 %other, %r, 1;
    setp.eq.u32 %p0, %t, 0;
    mov.u32 %m, mb;
    mov.u32 %cnt, counter;
    @%p0 mbarrier.init.shared::cta.b64 [%m], 1;
    mov.u32 %v, 0;
    @%p0 st.shared.u32 [%cnt], %v;
    @%p0 fence.mbarrier_init.release.cluster;
    barrier.cluster.arrive.release;
    barrier.cluster.wait.acquire;
    @%p0 mbarrier.arrive.expect_tx.shared::cta.b64 %st, [%m], 512;
    barrier.cluster.arrive.release;
    barrier.cluster.wait.acquire;
    mov.u32 %a, inbox;
    mad.lo.u32 %a, %t, 4, %a;
    mapa.shared::cluster.u32 %ra, %a, %other;
    mapa.shared::cluster.u32 %rm, %m, %other;
    mapa.shared::cluster.u32 %rc, %cnt, %other;
    mad.lo.u32 %v, %r, 5000, 0;
    mad.lo.u32 %v, %t, 3, %v;
    st.async.shared::cluster.mbarrier::complete_tx::bytes.u32 [%ra], %v, [%rm];
    mov.u32 %one, 1;
    red.async.relaxed.cluster.shared::cluster.mbarrier::complete_tx::bytes.add.u32 [%rc], %one, [%rm];
WAIT:
    mbarrier.try_wait.parity.shared::cta.b64 %done, [%m], 0;
    @!%done bra WAIT;
    ld.shared.u32 %v, [%a];
    ld.shared.u32 %cnt, [%cnt];
    mov.u32 %ok, 1;
    mov.u32 %a, %ctaid.x;
    mad.lo.u32 %a, %a, 64, %t;
    mul.wide.u32 %off, %a, 12;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
    st.global.u32 [%o+4], %cnt;
    st.global.u32 [%o+8], %ok;
    barrier.cluster.arrive;
    barrier.cluster.wait;
    ret;
}

.buffer OUT .u32 [384];
.launch casync <<< 2, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(rows, "%d"))

# ------------------------------------------------------------------------------------------------ cp_async
SRC = [(i * 0x9E3779B1 + 7) & M32 for i in range(64 * 4 + 64)]
rows = []
for t in range(64):
    # chunk 1: 16 bytes of SRC[4t..4t+3]; threads 32-63 copy 8 of them (src-size 8, the rest zero)
    own = SRC[4 * t:4 * t + 4] if t < 32 else SRC[4 * t:4 * t + 2] + [0, 0]
    n = (t + 1) % 64
    nb = SRC[4 * n:4 * n + 4] if n < 32 else SRC[4 * n:4 * n + 2] + [0, 0]
    # chunk 2: 4 bytes (.ca, size 4) of SRC[256 + t], read by the neighbour after the mbarrier phase
    rows += own + nb + [SRC[256 + n], 0, 0, 0]
write("cp_async", hdr("sm_90", "8.0") + r"""
// cp.async from global to shared memory: 16-byte copies (.ca by threads 0-31, .cg with src-size 8 by threads 32-63:
// the other 8 bytes are zero-filled) in one group, 4-byte .ca copies in a second; wait_group 1 makes a thread's first
// group visible to it, wait_all both; after bar.sync each thread reads its neighbour's chunk. A second round on the
// same shared memory uses cp.async.mbarrier.arrive.noinc: the mbarrier (expected count 64) completes when every
// thread's copies have, and each thread then reads its neighbour's 4-byte copy.
// spec: PTX ISA 9.7.9.25.3 cp.async, cp.async.commit_group, cp.async.wait_group / wait_all, 9.7.13.15.12
// cp.async.mbarrier.arrive
.visible .entry cpa(.param .u64 p_src, .param .u64 p_out)
{
    .shared .align 16 .b8 sb[1024];
    .shared .align 16 .b8 sw[256];
    .shared .align 8 .b64 mb;
    .reg .u32 %t, %n, %a, %b, %x, %y, %z, %w, %m;
    .reg .u64 %src, %o, %off, %g, %g2;
    .reg .pred %lo, %p0, %done;
    ld.param.u64 %src, [p_src];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %src, %src;
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %m, mb;
    setp.eq.u32 %p0, %t, 0;
    @%p0 mbarrier.init.shared.b64 [%m], 64;
    mul.wide.u32 %off, %t, 16;
    add.u64 %g, %src, %off;
    mov.u32 %a, sb;
    mad.lo.u32 %a, %t, 16, %a;
    setp.lt.u32 %lo, %t, 32;
    @%lo cp.async.ca.shared.global [%a], [%g], 16;
    @!%lo cp.async.cg.shared.global [%a], [%g], 16, 8;
    cp.async.commit_group;
    mul.wide.u32 %off, %t, 4;
    add.u64 %g2, %src, %off;
    add.u64 %g2, %g2, 1024;
    mov.u32 %b, sw;
    mad.lo.u32 %b, %t, 4, %b;
    cp.async.ca.shared.global [%b], [%g2], 4;
    cp.async.commit_group;
    cp.async.wait_group 1;
    ld.shared.v4.u32 {%x, %y, %z, %w}, [%a];
    mul.wide.u32 %off, %t, 48;
    add.u64 %o, %o, %off;
    st.global.v4.u32 [%o], {%x, %y, %z, %w};
    cp.async.wait_all;
    bar.sync 0;
    add.u32 %n, %t, 1;
    and.b32 %n, %n, 63;
    mov.u32 %a, sb;
    mad.lo.u32 %a, %n, 16, %a;
    ld.shared.v4.u32 {%x, %y, %z, %w}, [%a];
    st.global.v4.u32 [%o+16], {%x, %y, %z, %w};
    bar.sync 0;
    // round 2: the same 4-byte copies again, completion through the mbarrier
    mov.u32 %x, 0;
    st.shared.u32 [%b], %x;
    bar.sync 0;
    cp.async.ca.shared.global [%b], [%g2], 4;
    cp.async.mbarrier.arrive.noinc.shared.b64 [%m];
WAIT:
    mbarrier.try_wait.parity.shared.b64 %done, [%m], 0;
    @!%done bra WAIT;
    mov.u32 %b, sw;
    mad.lo.u32 %b, %n, 4, %b;
    ld.shared.u32 %x, [%b];
    st.global.u32 [%o+32], %x;
    ret;
}

.buffer SRC .u32 = @@;
.buffer OUT .u32 [768];
.launch cpa <<< 1, 64 >>> (SRC, OUT);
.expect OUT .u32 = @@;
""", lst(SRC), lst(rows))

# ------------------------------------------------------------------------------------------------ bulk_copy
G = [(i * 0x01000193 + 0x811C9DC5) & M32 for i in range(64)]
ACC0 = [(i * 3 + 1) & M32 for i in range(64)]
rows = []
for t in range(64):
    rows.append(G[(t + 7) % 64])
write("bulk_copy", hdr("sm_90", "8.0") + r"""
// bulk copies (the asynchronous proxy): 256 bytes global -> shared completed on an mbarrier (one arrival with
// expect_tx 256), shared -> global in a bulk group (commit_group, wait_group 0), and cp.reduce.async.bulk adding the
// shared words to a global array; fence.proxy.async orders the threads' shared writes before the copies read them.
// Each thread reads a word of the copied shared data; the host checks the two global results.
// spec: PTX ISA 9.7.9.25.4.1 cp.async.bulk, 9.7.9.25.4.2 cp.reduce.async.bulk, 9.7.9.25.4.3 cp.async.bulk.prefetch,
// 9.7.9.25.5 cp.async.bulk.commit_group / wait_group, 9.7.13.4 fence.proxy.async
.visible .entry bulk(.param .u64 p_g, .param .u64 p_copy, .param .u64 p_acc, .param .u64 p_out)
{
    .shared .align 128 .b8 sb[256];
    .shared .align 8 .b64 mb;
    .reg .u32 %t, %n, %a, %m, %v;
    .reg .u64 %g, %copy, %acc, %o, %off, %st;
    .reg .pred %p0, %done;
    ld.param.u64 %g, [p_g];
    ld.param.u64 %copy, [p_copy];
    ld.param.u64 %acc, [p_acc];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %g, %g;
    cvta.to.global.u64 %copy, %copy;
    cvta.to.global.u64 %acc, %acc;
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %m, mb;
    mov.u32 %a, sb;
    setp.eq.u32 %p0, %t, 0;
    @%p0 cp.async.bulk.prefetch.L2.global [%g], 256;
    @%p0 mbarrier.init.shared::cta.b64 [%m], 1;
    @%p0 fence.mbarrier_init.release.cluster;
    bar.sync 0;
    @%p0 mbarrier.arrive.expect_tx.shared::cta.b64 %st, [%m], 256;
    @%p0 cp.async.bulk.shared::cluster.global.mbarrier::complete_tx::bytes [%a], [%g], 256, [%m];
WAIT:
    mbarrier.try_wait.parity.shared::cta.b64 %done, [%m], 0;
    @!%done bra WAIT;
    add.u32 %n, %t, 7;
    and.b32 %n, %n, 63;
    mad.lo.u32 %n, %n, 4, %a;
    ld.shared.u32 %v, [%n];
    mul.wide.u32 %off, %t, 4;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
    // shared -> global, and the reduction; the shared data is the copy (written by the async proxy)
    bar.sync 0;
    @%p0 cp.async.bulk.global.shared::cta.bulk_group [%copy], [%a], 256;
    @%p0 cp.reduce.async.bulk.global.shared::cta.bulk_group.add.u32 [%acc], [%a], 256;
    @%p0 cp.async.bulk.commit_group;
    @%p0 cp.async.bulk.wait_group 0;
    ret;
}

.buffer G .u32 = @@;
.buffer COPY .u32 [64];
.buffer ACC .u32 = @@;
.buffer OUT .u32 [64];
.launch bulk <<< 1, 64 >>> (G, COPY, ACC, OUT);
.expect OUT .u32 = @@;
.expect COPY .u32 = @@;
.expect ACC .u32 = @@;
""", lst(G), lst(ACC0), lst(rows), lst(G), lst([(a + g) & M32 for a, g in zip(ACC0, G)]))

# ------------------------------------------------------------------------------------------------ mbarrier_phases
# one thread: pending counts from the states of arrive / arrive_drop, test_wait before and after completion, the
# expected count lowered by arrive_drop for the next phase, inval and init again; tx-counts with expect_tx /
# complete_tx
rows = [10, 7, 5, 0, 4, 1, 9, 1, 1, 0, 0, 1, 1]
write("mbarrier_phases", hdr("sm_90", "8.0") + r"""
// the phase and count rules of mbarrier, in one thread (results in order):
//   init 10; arrive.noComplete 3 -> state s1: pending_count(s1) = 10 (the state before the arrive);
//   arrive.noComplete 2 -> 7; arrive_drop.noComplete 1 -> 5 (and the expected count of later phases is 9);
//   test_wait(s1) = 0 (phase 0 incomplete); arrive 4 -> 4, completes phase 0; test_wait(s1) = 1;
//   phase 1: arrive 9 (the dropped arrival is gone) -> 9, test_wait = 1, try_wait.parity 1 = 1;
//   inval, init 1: expect_tx 16 then arrive -> test_wait 0 (tx-count 16 pending); complete_tx 10 -> 0;
//   complete_tx 6 -> 1; try_wait.parity 0 = 1.
// spec: PTX ISA 9.7.13.15 mbarrier (init, inval, expect_tx, complete_tx, arrive{.noComplete}, arrive_drop,
// test_wait, try_wait.parity, pending_count; phase completion: pending arrivals and tx-count both zero)
.visible .entry phases(.param .u64 p_out)
{
    .shared .align 8 .b64 mb;
    .reg .u32 %m, %c, %v;
    .reg .u64 %o, %s1, %s2, %s3, %s4, %s5, %s6;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %m, mb;
    mbarrier.init.shared.b64 [%m], 10;
    mbarrier.arrive.noComplete.shared.b64 %s1, [%m], 3;
    mbarrier.pending_count.b64 %c, %s1;
    st.global.u32 [%o], %c;
    mbarrier.arrive.noComplete.shared.b64 %s2, [%m], 2;
    mbarrier.pending_count.b64 %c, %s2;
    st.global.u32 [%o+4], %c;
    mbarrier.arrive_drop.noComplete.shared.b64 %s3, [%m], 1;
    mbarrier.pending_count.b64 %c, %s3;
    st.global.u32 [%o+8], %c;
    mbarrier.test_wait.shared.b64 %p, [%m], %s1;
    selp.u32 %v, 1, 0, %p;
    st.global.u32 [%o+12], %v;
    mbarrier.arrive.shared.b64 %s4, [%m], 4;
    mbarrier.pending_count.b64 %c, %s4;
    st.global.u32 [%o+16], %c;
    mbarrier.test_wait.shared.b64 %p, [%m], %s1;
    selp.u32 %v, 1, 0, %p;
    st.global.u32 [%o+20], %v;
    mbarrier.arrive.shared.b64 %s5, [%m], 9;
    mbarrier.pending_count.b64 %c, %s5;
    st.global.u32 [%o+24], %c;
    mbarrier.test_wait.shared.b64 %p, [%m], %s5;
    selp.u32 %v, 1, 0, %p;
    st.global.u32 [%o+28], %v;
    mbarrier.try_wait.parity.shared.b64 %p, [%m], 1;
    selp.u32 %v, 1, 0, %p;
    st.global.u32 [%o+32], %v;
    mbarrier.inval.shared.b64 [%m];
    mbarrier.init.shared.b64 [%m], 1;
    mbarrier.expect_tx.relaxed.cta.shared::cta.b64 [%m], 16;
    mbarrier.arrive.shared.b64 %s6, [%m];
    mbarrier.test_wait.shared.b64 %p, [%m], %s6;
    selp.u32 %v, 1, 0, %p;
    st.global.u32 [%o+36], %v;
    mbarrier.complete_tx.relaxed.cta.shared::cta.b64 [%m], 10;
    mbarrier.test_wait.shared.b64 %p, [%m], %s6;
    selp.u32 %v, 1, 0, %p;
    st.global.u32 [%o+40], %v;
    mbarrier.complete_tx.relaxed.cta.shared::cta.b64 [%m], 6;
    mbarrier.test_wait.shared.b64 %p, [%m], %s6;
    selp.u32 %v, 1, 0, %p;
    st.global.u32 [%o+44], %v;
    mbarrier.try_wait.parity.shared.b64 %p, [%m], 0;
    selp.u32 %v, 1, 0, %p;
    st.global.u32 [%o+48], %v;
    ret;
}

.buffer OUT .u32 [13];
.launch phases <<< 1, 1 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(rows, "%d"))

# ------------------------------------------------------------------------------------------------ trap_reported
write("trap_reported", hdr("sm_80", "8.0") + r"""
// trap ends the kernel with an error that the launch reports; the first launch (no thread traps) completes and its
// results hold, the second (thread 5 traps, the others go on) fails.
// spec: PTX ISA 9.7.19.1 trap
// expect-launch-error: trap
.visible .entry maybe_trap(.param .u64 p_out, .param .u32 p_who)
{
    .reg .u32 %t, %who, %v;
    .reg .u64 %o, %off;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    ld.param.u32 %who, [p_who];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    setp.eq.u32 %p, %t, %who;
    @%p trap;
    add.u32 %v, %t, 100;
    mul.wide.u32 %off, %t, 4;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
    ret;
}

.buffer OUT .u32 [32];
.launch maybe_trap <<< 1, 32 >>> (OUT, 0xFFFFFFFF);
.expect OUT .u32 = @@;
.launch maybe_trap <<< 1, 32 >>> (OUT, 5);
""", lst([t + 100 for t in range(32)], "%d"))

write("brkpt_stops", hdr("sm_80", "8.0") + r"""
// brkpt suspends execution; with no debugger attached the launch ends with an error (as trap)
// spec: PTX ISA 9.7.19.4 brkpt
// expect-launch-error: trap
.visible .entry bp(.param .u64 p_out)
{
    .reg .u32 %t;
    .reg .u64 %o;
    .reg .pred %p;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    setp.eq.u32 %p, %t, 3;
    @%p brkpt;
    st.global.u32 [%o], %t;
    ret;
}

.buffer OUT .u32 [1];
.launch bp <<< 1, 32 >>> (OUT);
""")

if __name__ == "__main__":
    print("batch 9 written")
