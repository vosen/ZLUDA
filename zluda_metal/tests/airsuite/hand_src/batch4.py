"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 4: warp collectives in divergent code). The PTX is
written by hand; Python only computes the .expect lists from the ISA's definitions."""
import os

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "cases", "hand")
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


E, O = 0x55555555, 0xAAAAAAAA
rows = []
for t in range(64):
    l = t % 32
    v = lambda u: u * u + 3
    if l % 2 == 0:
        r = [1, 0x11111111, v(l ^ 2), sum(range(0, 32, 2)),
             0x5555 if l < 16 else 30]
    else:
        r = [1, 1, v(1), 0xAA << (8 * (l // 8)), 1]
    r.append(v(l + 1) if l < 31 else v(l))
    rows += r
write("divergent_sync", HDR + r"""
// warp collectives inside divergent branches with explicit member masks: even lanes and odd lanes take different
// paths and each side runs vote.sync / shfl.sync / redux.sync / match.any.sync over its own lanes (nested once more
// on the even side), then the warp reconverges with bar.warp.sync and shuffles over all 32 lanes. %activemask is
// only checked for what the ISA guarantees: the executing lane is in it, and no lane of the other side.
// spec: PTX ISA 9.7.13.8 vote.sync, 9.7.9.6 shfl.sync, 9.7.13.11 redux.sync, 9.7.13.9 match.sync,
// 9.7.13.10 activemask, 9.7.13.4 bar.warp.sync (membermask: the threads that execute the instruction together)
.visible .entry div(.param .u64 p_out)
{
    .reg .u32 %t, %l, %v, %am, %r, %k, %own, %other, %bit;
    .reg .u64 %o, %off;
    .reg .pred %even, %q, %ok, %low, %pv;
    mov.u32 %t, %tid.x;
    and.b32 %l, %t, 31;
    mad.lo.u32 %v, %l, %l, 3;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 24;
    add.u64 %o, %o, %off;
    and.b32 %bit, %l, 1;
    setp.eq.u32 %even, %bit, 0;
    shl.b32 %own, 1, %l;
    @!%even bra ODD;
    // ---- even lanes
    activemask.b32 %am;
    and.b32 %r, %am, %own;
    and.b32 %other, %am, 0xAAAAAAAA;
    setp.ne.u32 %ok, %r, 0;
    setp.eq.and.u32 %ok, %other, 0, %ok;
    selp.u32 %r, 1, 0, %ok;
    st.global.u32 [%o], %r;
    and.b32 %k, %l, 3;
    setp.eq.u32 %q, %k, 0;
    vote.sync.ballot.b32 %r, %q, 0x55555555;
    st.global.u32 [%o+4], %r;
    shfl.sync.bfly.b32 %r|%pv, %v, 2, 0x1F, 0x55555555;
    st.global.u32 [%o+8], %r;
    redux.sync.add.u32 %r, %l, 0x55555555;
    st.global.u32 [%o+12], %r;
    setp.lt.u32 %low, %l, 16;
    @!%low bra EVEN_HIGH;
    vote.sync.ballot.b32 %r, %low, 0x00005555;
    bra EVEN_DONE;
EVEN_HIGH:
    redux.sync.max.u32 %r, %l, 0x55550000;
EVEN_DONE:
    st.global.u32 [%o+16], %r;
    bra JOIN;
ODD:
    // ---- odd lanes
    activemask.b32 %am;
    and.b32 %r, %am, %own;
    and.b32 %other, %am, 0x55555555;
    setp.ne.u32 %ok, %r, 0;
    setp.eq.and.u32 %ok, %other, 0, %ok;
    selp.u32 %r, 1, 0, %ok;
    st.global.u32 [%o], %r;
    setp.eq.u32 %q, %l, 31;
    vote.sync.any.pred %q, %q, 0xAAAAAAAA;
    selp.u32 %r, 1, 0, %q;
    st.global.u32 [%o+4], %r;
    shfl.sync.idx.b32 %r|%pv, %v, 1, 0x1F, 0xAAAAAAAA;
    st.global.u32 [%o+8], %r;
    shr.u32 %k, %l, 3;
    match.any.sync.b32 %r, %k, 0xAAAAAAAA;
    st.global.u32 [%o+12], %r;
    setp.gt.u32 %q, %l, 100;
    vote.sync.uni.pred %q, %q, 0xAAAAAAAA;
    selp.u32 %r, 1, 0, %q;
    st.global.u32 [%o+16], %r;
JOIN:
    bar.warp.sync 0xFFFFFFFF;
    shfl.sync.down.b32 %r|%pv, %v, 1, 0x1F, 0xFFFFFFFF;
    st.global.u32 [%o+20], %r;
    ret;
}

.buffer OUT .u32 [384];
.launch div <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(rows))

# a loop whose trip count differs per lane, with a warp collective among the lanes still iterating
rows = []
for l in range(32):
    n = l % 5                        # this lane iterates n times
    acc = 0
    for j in range(n):
        members = [u for u in range(32) if u % 5 > j]
        acc += sum(members)
    rows.append(acc)
write("divergent_loop_redux", HDR + r"""
// lanes iterate lane % 5 times; in iteration j the lanes still iterating (lane % 5 > j: every one of them computes
// that member mask) sum their lane ids with redux.sync.add; each lane accumulates the sums it took part in.
// spec: PTX ISA 9.7.13.11 redux.sync (membermask: the threads that execute it together)
.visible .entry loop(.param .u64 p_out)
{
    .reg .u32 %l, %n, %j, %acc, %m, %r, %q5;
    .reg .u64 %o, %off;
    .reg .pred %more, %ge;
    mov.u32 %l, %laneid;
    rem.u32 %n, %l, 5;
    mov.u32 %acc, 0;
    mov.u32 %j, 0;
LOOP:
    setp.lt.u32 %more, %j, %n;
    @!%more bra DONE;
    // the member mask of iteration j: the lanes with lane % 5 > j
    mov.u32 %m, 0;
    mov.u32 %q5, 0;
MASK:
    rem.u32 %r, %q5, 5;
    setp.gt.u32 %ge, %r, %j;
    @%ge bfi.b32 %m, 1, %m, %q5, 1;
    add.u32 %q5, %q5, 1;
    setp.lt.u32 %ge, %q5, 32;
    @%ge bra MASK;
    redux.sync.add.u32 %r, %l, %m;
    add.u32 %acc, %acc, %r;
    add.u32 %j, %j, 1;
    bra LOOP;
DONE:
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %l, 4;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %acc;
    ret;
}

.buffer OUT .u32 [32];
.launch loop <<< 1, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(rows, "%d"))
print("batch 4 written")
