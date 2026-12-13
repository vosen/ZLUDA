"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 2: atomics, warp collectives, barriers, generic
addressing, brx.idx, mixed .ftz). The PTX is written by hand; Python computes the longer .expect lists."""
import os
import struct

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


# --------------------------------------------------------------------------------------------- atom_global_u32
N = 256
vals = [(i * 2654435761) & 0xFFFFFFFF for i in range(N)]
s32 = lambda x: x - (1 << 32) if x >> 31 else x
final = [
    N,                                             # add 1
    min(vals),                                     # min.u32 (initial 0xFFFFFFFF)
    max(vals),                                     # max.u32 (initial 0)
    0xFFFFFFFF & ~0,                               # and: initial all ones, and with (vals | 1<<i%32) -> computed
    0, 0,
    (max(s32(v) for v in vals)) & 0xFFFFFFFF,       # max.s32 (initial INT_MIN)
    (min(s32(v) for v in vals)) & 0xFFFFFFFF,       # min.s32 (initial INT_MAX)
]
a_and = 0xFFFFFFFF
o_or = 0
x_xor = 0
for i, v in enumerate(vals):
    a_and &= v | (1 << (i % 32))
    o_or |= v & (1 << (i % 32))
    x_xor ^= v
final[3], final[4], final[5] = a_and, o_or, x_xor
inc = N % 8  # atom.inc with bound 7 from 0: 0..7 cyclic
write("atom_global_u32", HDR + r"""
// atom.global on one word per operation, all 256 threads (two blocks) on the same addresses: add, min, max (u32
// and s32), and, or, xor (results independent of the order), inc with a bound (the old values are 0..7 cyclically:
// each appears 32 times), and add's old values (each of 0..255 once: flags).
// spec: PTX ISA 9.7.13.5 atom (.add .min .max .and .or .xor .inc), 8 Memory Consistency Model (atomicity)
.visible .entry atoms(.param .u64 p_words, .param .u64 p_vals, .param .u64 p_flags, .param .u64 p_counts)
{
    .reg .u32 %t, %c, %g, %v, %old, %bit, %x, %one;
    .reg .u64 %w, %p, %off, %f;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    mad.lo.u32 %g, %c, 128, %t;
    ld.param.u64 %w, [p_words];
    cvta.to.global.u64 %w, %w;
    ld.param.u64 %p, [p_vals];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %g, 4;
    add.u64 %p, %p, %off;
    ld.global.u32 %v, [%p];
    atom.global.add.u32 %old, [%w], 1;
    ld.param.u64 %f, [p_flags];
    cvta.to.global.u64 %f, %f;
    mul.wide.u32 %off, %old, 4;
    add.u64 %f, %f, %off;
    st.global.u32 [%f], 1;
    atom.global.min.u32 %old, [%w+4], %v;
    atom.global.max.u32 %old, [%w+8], %v;
    and.b32 %bit, %g, 31;
    shl.b32 %bit, 1, %bit;
    or.b32 %x, %v, %bit;
    atom.global.and.b32 %old, [%w+12], %x;
    and.b32 %x, %v, %bit;
    atom.global.or.b32 %old, [%w+16], %x;
    atom.global.xor.b32 %old, [%w+20], %v;
    atom.global.max.s32 %old, [%w+24], %v;
    atom.global.min.s32 %old, [%w+28], %v;
    atom.global.inc.u32 %old, [%w+32], 7;
    ld.param.u64 %f, [p_counts];
    cvta.to.global.u64 %f, %f;
    mul.wide.u32 %off, %old, 4;
    add.u64 %f, %f, %off;
    atom.global.add.u32 %one, [%f], 1;
    ret;
}

.buffer WORDS .u32 = { 0, 0xFFFFFFFF, 0, 0xFFFFFFFF, 0, 0, 0x80000000, 0x7FFFFFFF, 0 };
.buffer VALS .u32 = @@;
.buffer FLAGS .u32 [256];
.buffer COUNTS .u32 [8];
.launch atoms <<< 2, 128 >>> (WORDS, VALS, FLAGS, COUNTS);
.expect WORDS .u32 = @@;
.expect FLAGS .u32 = @@;
.expect COUNTS .u32 = { 32, 32, 32, 32, 32, 32, 32, 32 };
""", lst(vals), lst(final + [inc]), lst([1] * N, "%d"))

# --------------------------------------------------------------------------------------------- atom_cas_exch
N = 192
write("atom_cas_exch", HDR + r"""
// a CAS loop (atom.global.cas.b32) incrementing a counter: every thread succeeds once, the old values it
// succeeded with are 0..191 (flags); atom.exch.b32 by every thread then a second kernel: the returned old values
// and the final value are exactly {0, 1..192} (flags); atom.cas.b64 / atom.add.u64 on 64-bit words.
// spec: PTX ISA 9.7.13.5 atom (.cas .exch, .b32 .b64 .u64)
.visible .entry cas(.param .u64 p_w, .param .u64 p_flags, .param .u64 p_xflags)
{
    .reg .u32 %t, %c, %g, %cur, %new, %old, %e;
    .reg .u64 %w, %f, %off, %x, %cur64, %new64, %old64, %big;
    .reg .pred %miss;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    mad.lo.u32 %g, %c, 64, %t;
    ld.param.u64 %w, [p_w];
    cvta.to.global.u64 %w, %w;
    ld.global.volatile.u32 %cur, [%w];
RETRY:
    add.u32 %new, %cur, 1;
    atom.global.cas.b32 %old, [%w], %cur, %new;
    setp.ne.u32 %miss, %old, %cur;
    mov.u32 %cur, %old;
    @%miss bra RETRY;
    ld.param.u64 %f, [p_flags];
    cvta.to.global.u64 %f, %f;
    mul.wide.u32 %off, %old, 4;
    add.u64 %f, %f, %off;
    st.global.u32 [%f], 1;
    // exchange in this thread's id + 1
    add.u32 %e, %g, 1;
    atom.global.exch.b32 %old, [%w+4], %e;
    ld.param.u64 %x, [p_xflags];
    cvta.to.global.u64 %x, %x;
    mul.wide.u32 %off, %old, 4;
    add.u64 %x, %x, %off;
    st.global.u32 [%x], 1;
    // 64-bit: add 2^32 + id, and a CAS loop adding 3 * 2^40
    cvt.u64.u32 %big, %g;
    add.u64 %big, %big, 4294967296;
    atom.global.add.u64 %old64, [%w+8], %big;
    ld.global.volatile.u64 %cur64, [%w+16];
RETRY64:
    add.u64 %new64, %cur64, 3298534883328;
    atom.global.cas.b64 %old64, [%w+16], %cur64, %new64;
    setp.ne.u64 %miss, %old64, %cur64;
    mov.u64 %cur64, %old64;
    @%miss bra RETRY64;
    ret;
}

.visible .entry final(.param .u64 p_w, .param .u64 p_xflags)
{
    .reg .u32 %v;
    .reg .u64 %w, %x, %off;
    ld.param.u64 %w, [p_w];
    cvta.to.global.u64 %w, %w;
    ld.global.u32 %v, [%w+4];
    ld.param.u64 %x, [p_xflags];
    cvta.to.global.u64 %x, %x;
    mul.wide.u32 %off, %v, 4;
    add.u64 %x, %x, %off;
    st.global.u32 [%x], 1;
    ret;
}

.buffer W .u32 [6];
.buffer FLAGS .u32 [192];
.buffer XFLAGS .u32 [193];
.launch cas <<< 3, 64 >>> (W, FLAGS, XFLAGS);
.launch final <<< 1, 1 >>> (W, XFLAGS);
.expect W .u32 = { 192 };
.expect W .u64 @ 1 = { @@, @@ };
.expect FLAGS .u32 = @@;
.expect XFLAGS .u32 = @@;
""", (N << 32) + N * (N - 1) // 2, N * 3 * 2 ** 40, lst([1] * N, "%d"), lst([1] * (N + 1), "%d"))

# --------------------------------------------------------------------------------------------- atom_shared_float
N = 128
fv = [float((i * 7) % 23 - 11) * 0.5 for i in range(N)]
f2b = lambda x: struct.unpack("<I", struct.pack("<f", x))[0]
s_add = sum(fv)
write("atom_shared_float", HDR + r"""
// atom.shared on a shared word and atom.global.add.f32: the float sum of exactly representable halves is exact in
// any order; atom.shared.add.u32 / max.s32 / exch, then thread 0 copies the shared words out after bar.sync.
// spec: PTX ISA 9.7.13.5 atom (.shared, .add.f32), 9.7.13.6 red
.visible .entry sh(.param .u64 p_in, .param .u64 p_out, .param .u64 p_fsum)
{
    .shared .align 4 .u32 words[3];
    .reg .u32 %t, %old, %neg, %v;
    .reg .u64 %p, %off, %o;
    .reg .f32 %f, %fo;
    .reg .pred %zero;
    mov.u32 %t, %tid.x;
    setp.eq.u32 %zero, %t, 0;
    @!%zero bra INIT_DONE;
    st.shared.u32 [words], 5;
    st.shared.u32 [words+4], -1000;
    st.shared.u32 [words+8], 0;
INIT_DONE:
    bar.sync 0;
    atom.shared.add.u32 %old, [words], %t;
    sub.u32 %neg, 0, %t;
    mul.lo.u32 %neg, %neg, 3;
    add.u32 %neg, %neg, 200;
    atom.shared.max.s32 %old, [words+4], %neg;
    red.shared.or.b32 [words+8], %t;
    ld.param.u64 %p, [p_in];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 4;
    add.u64 %p, %p, %off;
    ld.global.f32 %f, [%p];
    ld.param.u64 %o, [p_fsum];
    cvta.to.global.u64 %o, %o;
    atom.global.add.f32 %fo, [%o], %f;
    red.global.add.f32 [%o+4], %f;
    bar.sync 0;
    @!%zero bra DONE;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    ld.shared.u32 %v, [words];
    st.global.u32 [%o], %v;
    ld.shared.u32 %v, [words+4];
    st.global.u32 [%o+4], %v;
    ld.shared.u32 %v, [words+8];
    st.global.u32 [%o+8], %v;
DONE:
    ret;
}

.buffer IN .f32 = @@;
.buffer OUT .u32 [3];
.buffer FSUM .f32 = { 0.25, 0.0 };
.launch sh <<< 1, 128 >>> (IN, OUT, FSUM);
.expect OUT .u32 = { @@, 200, 127 };
.expect FSUM .f32 = { @@, @@ };
""", lst([f2b(x) for x in fv], "0f%08X"), 5 + N * (N - 1) // 2, "0f%08X" % f2b(s_add + 0.25), "0f%08X" % f2b(s_add))


# --------------------------------------------------------------------------------------------- shfl_sync
def shfl(mode, vals, b, c):
    """PTX ISA shfl.sync pseudocode over one full warp: returns (d, p) per lane"""
    out = []
    for lane in range(32):
        bval, cval, mask = b(lane) & 31, c & 31, (c >> 8) & 31
        max_lane = (lane & mask) | (cval & ~mask & 31)
        min_lane = lane & mask
        if mode == "up":
            j = lane - bval
            p = j >= max_lane
        elif mode == "down":
            j = lane + bval
            p = j <= max_lane
        elif mode == "bfly":
            j = lane ^ bval
            p = j <= max_lane
        else:
            j = min_lane | (bval & ~mask & 31)
            p = j <= max_lane
        if not p:
            j = lane
        out.append((vals[j], int(p)))
    return out


vals = [(l * l * 37 + 11) & 0xFFFFFFFF for l in range(32)]
cases = [("idx", "3", lambda l: 3, 0x1F), ("idx", "%r", lambda l: (31 - l), 0x1F),
         ("up", "1", lambda l: 1, 0), ("up", "5", lambda l: 5, 0), ("down", "2", lambda l: 2, 0x1F),
         ("down", "%r", lambda l: l % 4, 0x1F), ("bfly", "16", lambda l: 16, 0x1F), ("bfly", "%r", lambda l: l % 8, 0x1F),
         ("idx", "%r", lambda l: l + 5, 0x181F), ("down", "3", lambda l: 3, 0x1807), ("up", "2", lambda l: 2, 0x1800),
         ("bfly", "4", lambda l: 4, 0x1C1F)]
instrs, exp_d, exp_p = [], [], []
for k, (mode, bop, bf, c) in enumerate(cases):
    r = shfl(mode, vals, bf, c)
    breg = {"%r": None}.get(bop, bop)
    if bop == "%r":
        expr = {0: "sub.u32 %b, 31, %l;", 1: "and.b32 %b, %l, 3;", 2: "and.b32 %b, %l, 7;",
                3: "add.u32 %b, %l, 5;"}[[1, 5, 7, 8].index(k)]
        instrs.append("    " + expr)
        breg = "%b"
    instrs.append("    shfl.sync.%s.b32 %%d|%%p, %%v, %s, 0x%X, 0xFFFFFFFF;" % (mode, breg, c))
    instrs.append("    st.global.u32 [%%o+%d], %%d;" % (4 * k))
    instrs.append("    selp.u32 %%q, 1, 0, %%p;")
    instrs.append("    st.global.u32 [%%x+%d], %%q;" % (4 * k))
    exp_d.append([d for d, _ in r])
    exp_p.append([p for _, p in r])
nc = len(cases)
flat_d = [exp_d[k][l] for l in range(32) for k in range(nc)]
flat_p = [exp_p[k][l] for l in range(32) for k in range(nc)]
write("shfl_sync", HDR + r"""
// shfl.sync in all four modes with immediate and per-lane source operands, full-warp clamps and segmented ones
// (c[12:8] segment mask), the predicate destination (source lane in range); one full warp.
// spec: PTX ISA 9.7.9.6 shfl.sync (pseudocode: maxLane, minLane, j, pval)
.visible .entry shfl(.param .u64 p_d, .param .u64 p_p)
{
    .reg .u32 %l, %v, %d, %q, %b;
    .reg .u64 %o, %x, %off;
    .reg .pred %p;
    mov.u32 %l, %laneid;
    mul.lo.u32 %v, %l, %l;
    mad.lo.u32 %v, %v, 37, 11;
    ld.param.u64 %o, [p_d];
    cvta.to.global.u64 %o, %o;
    ld.param.u64 %x, [p_p];
    cvta.to.global.u64 %x, %x;
    mul.wide.u32 %off, %l, @@;
    add.u64 %o, %o, %off;
    add.u64 %x, %x, %off;
@@
    ret;
}

.buffer D .u32 [@@];
.buffer P .u32 [@@];
.launch shfl <<< 1, 32 >>> (D, P);
.expect D .u32 = @@;
.expect P .u32 = @@;
""", 4 * nc, "\n".join(instrs).replace("%%", "%"), 32 * nc, 32 * nc, lst(flat_d), lst(flat_p, "%d"))

# --------------------------------------------------------------------------------------------- vote_redux_match
NT = 64
rows = []
for t in range(NT):
    w, l = t // 32, t % 32
    lanes = range(w * 32, w * 32 + 32)
    v = lambda u: (u * 5) % 7 if w == 0 else (u % 32) // 8
    pa = lambda u: v(u) != 3          # varies in warp 0, true in warp 1
    allp = all(pa(u) for u in lanes)
    anyp = any(pa(u) for u in lanes)
    unip = all(pa(u) == pa(lanes[0]) for u in lanes)
    ballot = sum(1 << (u % 32) for u in lanes if v(u) & 1)
    radd = sum(v(u) for u in lanes)
    rmin = min(v(u) - 3 for u in lanes) & 0xFFFFFFFF
    rmax = max(v(u) * 1000 for u in lanes)
    ror = 0
    rand = 0xFFFFFFFF
    rxor = 0
    for u in lanes:
        ror |= 1 << v(u)
        rand &= ~(1 << v(u)) & 0xFFFFFFFF
        rxor ^= u * 3
    many = sum(1 << (u % 32) for u in lanes if v(u) == v(t))
    alleq = all(v(u) == v(lanes[0]) for u in lanes)
    rows.append([int(allp), int(anyp), int(unip), ballot, radd, rmin, rmax, ror, rand, rxor, many,
                 (sum(1 << (u % 32) for u in lanes) if alleq else 0), int(alleq)])
flat = [x for r in rows for x in r]
write("vote_redux_match", HDR + r"""
// warp collectives over two full warps with different data: vote.sync .all .any .uni .ballot, redux.sync .add
// .min .max (.u32 / .s32) .and .or .xor, match.any.sync and match.all.sync (with its predicate).
// spec: PTX ISA 9.7.13.8 vote.sync, 9.7.13.11 redux.sync, 9.7.13.9 match.sync
.visible .entry coll(.param .u64 p_out)
{
    .reg .u32 %t, %w, %l, %v, %r, %u, %k, %m, %q, %ball, %bit, %x;
    .reg .s32 %sv, %sr;
    .reg .u64 %o, %off;
    .reg .pred %pa, %pr, %pv, %w0;
    mov.u32 %t, %tid.x;
    shr.u32 %w, %t, 5;
    and.b32 %l, %t, 31;
    setp.eq.u32 %w0, %w, 0;
    // v = warp 0: (t * 5) % 7, warp 1: (t % 32) / 8
    mul.lo.u32 %v, %t, 5;
    rem.u32 %v, %v, 7;
    @!%w0 shr.u32 %v, %l, 3;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 52;
    add.u64 %o, %o, %off;
    setp.ne.u32 %pa, %v, 3;
    vote.sync.all.pred %pr, %pa, 0xFFFFFFFF;
    selp.u32 %r, 1, 0, %pr;
    st.global.u32 [%o], %r;
    vote.sync.any.pred %pr, %pa, 0xFFFFFFFF;
    selp.u32 %r, 1, 0, %pr;
    st.global.u32 [%o+4], %r;
    vote.sync.uni.pred %pr, %pa, 0xFFFFFFFF;
    selp.u32 %r, 1, 0, %pr;
    st.global.u32 [%o+8], %r;
    and.b32 %bit, %v, 1;
    setp.ne.u32 %pv, %bit, 0;
    vote.sync.ballot.b32 %ball, %pv, 0xFFFFFFFF;
    st.global.u32 [%o+12], %ball;
    redux.sync.add.u32 %r, %v, 0xFFFFFFFF;
    st.global.u32 [%o+16], %r;
    sub.s32 %sv, %v, 3;
    redux.sync.min.s32 %sr, %sv, 0xFFFFFFFF;
    st.global.s32 [%o+20], %sr;
    mul.lo.u32 %u, %v, 1000;
    redux.sync.max.u32 %r, %u, 0xFFFFFFFF;
    st.global.u32 [%o+24], %r;
    shl.b32 %k, 1, %v;
    redux.sync.or.b32 %r, %k, 0xFFFFFFFF;
    st.global.u32 [%o+28], %r;
    not.b32 %k, %k;
    redux.sync.and.b32 %r, %k, 0xFFFFFFFF;
    st.global.u32 [%o+32], %r;
    mul.lo.u32 %x, %t, 3;
    redux.sync.xor.b32 %r, %x, 0xFFFFFFFF;
    st.global.u32 [%o+36], %r;
    match.any.sync.b32 %m, %v, 0xFFFFFFFF;
    st.global.u32 [%o+40], %m;
    match.all.sync.b32 %m|%pr, %v, 0xFFFFFFFF;
    st.global.u32 [%o+44], %m;
    selp.u32 %q, 1, 0, %pr;
    st.global.u32 [%o+48], %q;
    ret;
}

.buffer OUT .u32 [@@];
.launch coll <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", 13 * NT, lst(flat))

# --------------------------------------------------------------------------------------------- bar_red_named
rows = []
NT = 128
for t in range(NT):
    v = (t * 11) % 13
    popc = sum(1 for u in range(NT) if (u * 11) % 13 > 6)
    anda = all((u * 11) % 13 != 12 for u in range(NT))
    ora = any((u * 11) % 13 == 12 for u in range(NT))
    w = t // 32
    partner = (t + 32) % 64 if w < 2 else 64 + ((t - 64 + 32) % 64)
    rows.append([popc, int(anda), int(ora), partner * 10 + 1])
flat = [x for r in rows for x in r]
write("bar_red_named", HDR + r"""
// bar.red.popc.u32 / bar.red.and.pred / bar.red.or.pred over the block, and named barriers with a thread count:
// warps 0-1 exchange data through shared memory on barrier 1 (64 threads), warps 2-3 on barrier 2.
// spec: PTX ISA 9.7.13.1 bar / barrier (bar.red, bar.sync a{, b})
.visible .entry bars(.param .u64 p_out)
{
    .shared .align 4 .u32 xch[128];
    .reg .u32 %t, %v, %r, %w, %pt, %x;
    .reg .u64 %o, %off, %s;
    .reg .pred %big, %ne12, %eq12, %pr, %low;
    mov.u32 %t, %tid.x;
    mul.lo.u32 %v, %t, 11;
    rem.u32 %v, %v, 13;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 16;
    add.u64 %o, %o, %off;
    setp.gt.u32 %big, %v, 6;
    bar.red.popc.u32 %r, 0, %big;
    st.global.u32 [%o], %r;
    setp.ne.u32 %ne12, %v, 12;
    bar.red.and.pred %pr, 0, %ne12;
    selp.u32 %r, 1, 0, %pr;
    st.global.u32 [%o+4], %r;
    setp.eq.u32 %eq12, %v, 12;
    bar.red.or.pred %pr, 0, %eq12;
    selp.u32 %r, 1, 0, %pr;
    st.global.u32 [%o+8], %r;
    // named barriers: each thread publishes t * 10 + 1, then reads the one 32 threads away in its pair of warps
    mad.lo.u32 %x, %t, 10, 1;
    mov.u64 %s, xch;
    mul.wide.u32 %off, %t, 4;
    add.u64 %s, %s, %off;
    st.shared.u32 [%s], %x;
    shr.u32 %w, %t, 5;
    setp.lt.u32 %low, %w, 2;
    @%low bar.sync 1, 64;
    @!%low bar.sync 2, 64;
    // partner = t ^ 32 within the pair (t + 32 mod 64 inside each half)
    xor.b32 %pt, %t, 32;
    mov.u64 %s, xch;
    mul.wide.u32 %off, %pt, 4;
    add.u64 %s, %s, %off;
    ld.shared.u32 %x, [%s];
    st.global.u32 [%o+12], %x;
    ret;
}

.buffer OUT .u32 [512];
.launch bars <<< 1, 128 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(flat, "%d"))

# --------------------------------------------------------------------------------------------- bar_arrive_producer
write("bar_arrive_producer", HDR + r"""
// producer / consumer with bar.arrive: warp 0 writes shared memory and arrives at barrier 3 (64 threads) without
// waiting; warp 1 waits there with bar.sync 3, 64 and then reads what warp 0 wrote.
// spec: PTX ISA 9.7.13.1 bar.arrive ("does not cause any waiting by the executing threads"), bar.sync a, b
.visible .entry pc(.param .u64 p_out)
{
    .shared .align 4 .u32 buf[32];
    .reg .u32 %t, %l, %v;
    .reg .u64 %s, %off, %o;
    .reg .pred %prod;
    mov.u32 %t, %tid.x;
    and.b32 %l, %t, 31;
    mov.u64 %s, buf;
    mul.wide.u32 %off, %l, 4;
    add.u64 %s, %s, %off;
    setp.lt.u32 %prod, %t, 32;
    @!%prod bra CONSUMER;
    mul.lo.u32 %v, %l, %l;
    add.u32 %v, %v, 7;
    st.shared.u32 [%s], %v;
    bar.arrive 3, 64;
    bra DONE;
CONSUMER:
    bar.sync 3, 64;
    xor.b32 %l, %l, 31;
    mov.u64 %s, buf;
    mul.wide.u32 %off, %l, 4;
    add.u64 %s, %s, %off;
    ld.shared.u32 %v, [%s];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    and.b32 %l, %t, 31;
    mul.wide.u32 %off, %l, 4;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
DONE:
    ret;
}

.buffer OUT .u32 [32];
.launch pc <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([(31 - l) ** 2 + 7 for l in range(32)], "%d"))

# --------------------------------------------------------------------------------------------- generic_addressing
rows = []
for t in range(64):
    rows.append([t * 3 + 1000, 1, 0, 0, 0, 1, 0, 0, 0, 1, (t * t) & 0xFFFF])
flat = [x for r in rows for x in r]
write("generic_addressing", HDR + r"""
// generic addresses: cvta.shared / cvta.local / cvta.global to generic and cvta.to.shared back, ld / st without a
// state space through generic pointers into shared, local and global memory, isspacep.{shared,local,global} of
// each pointer.
// spec: PTX ISA 6.4.1 Generic Addressing, 9.7.9.17 cvta, 9.7.9.18 isspacep
.visible .entry gen(.param .u64 p_out)
{
    .shared .align 4 .u32 sh[64];
    .local .align 4 .u32 loc[4];
    .reg .u32 %t, %v, %r, %sq;
    .reg .u64 %gs, %gl, %gg, %o, %off, %s32;
    .reg .u32 %s32a;
    .reg .pred %p;
    mov.u32 %t, %tid.x;
    // a generic pointer to this thread's shared word, written generically, read back as .shared
    cvta.shared.u64 %gs, sh;
    mul.wide.u32 %off, %t, 4;
    add.u64 %gs, %gs, %off;
    mad.lo.u32 %v, %t, 3, 1000;
    st.u32 [%gs], %v;
    bar.sync 0;
    cvta.to.shared.u64 %s32, %gs;
    ld.shared.u32 %r, [%s32];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 44;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %r;
    isspacep.shared %p, %gs;
    selp.u32 %r, 1, 0, %p;
    st.global.u32 [%o+4], %r;
    isspacep.local %p, %gs;
    selp.u32 %r, 1, 0, %p;
    st.global.u32 [%o+8], %r;
    isspacep.global %p, %gs;
    selp.u32 %r, 1, 0, %p;
    st.global.u32 [%o+12], %r;
    // local
    cvta.local.u64 %gl, loc;
    mul.lo.u32 %sq, %t, %t;
    and.b32 %sq, %sq, 65535;
    st.u32 [%gl+8], %sq;
    isspacep.shared %p, %gl;
    selp.u32 %r, 1, 0, %p;
    st.global.u32 [%o+16], %r;
    isspacep.local %p, %gl;
    selp.u32 %r, 1, 0, %p;
    st.global.u32 [%o+20], %r;
    isspacep.global %p, %gl;
    selp.u32 %r, 1, 0, %p;
    st.global.u32 [%o+24], %r;
    // global (the kernel parameter is a generic address of global memory)
    ld.param.u64 %gg, [p_out];
    isspacep.shared %p, %gg;
    selp.u32 %r, 1, 0, %p;
    st.global.u32 [%o+28], %r;
    isspacep.local %p, %gg;
    selp.u32 %r, 1, 0, %p;
    st.global.u32 [%o+32], %r;
    isspacep.global %p, %gg;
    selp.u32 %r, 1, 0, %p;
    st.global.u32 [%o+36], %r;
    ld.local.u32 %r, [loc+8];
    st.global.u32 [%o+40], %r;
    ret;
}

.buffer OUT .u32 [704];
.launch gen <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(flat, "%d"))

# --------------------------------------------------------------------------------------------- brx_idx
out = []
for t in range(64):
    k = t % 5
    out.append([t + 1, t * 2, t * t, 1000 - t, 77][k])
write("brx_idx", HDR + r"""
// an indirect branch through a .branchtargets list (brx.idx), divergent within the warp.
// spec: PTX ISA 9.7.12.2 brx.idx, 5.4 .branchtargets
.visible .entry jump(.param .u64 p_out)
{
    .reg .u32 %t, %k, %v;
    .reg .u64 %o, %off;
    mov.u32 %t, %tid.x;
    rem.u32 %k, %t, 5;
    ts: .branchtargets L0, L1, L2, L3, L4;
    brx.idx %k, ts;
L0:
    add.u32 %v, %t, 1;
    bra DONE;
L1:
    shl.b32 %v, %t, 1;
    bra DONE;
L2:
    mul.lo.u32 %v, %t, %t;
    bra DONE;
L3:
    sub.u32 %v, 1000, %t;
    bra DONE;
L4:
    mov.u32 %v, 77;
DONE:
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 4;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
    ret;
}

.buffer OUT .u32 [64];
.launch jump <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(out, "%d"))

# --------------------------------------------------------------------------------------------- mixed_ftz
import sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import refmodel as R  # noqa: E402
ins = [(0x00000001, 0x00000002), (0x00400000, 0x00400000), (0x80000010, 0x00000003), (0x3F800000, 0x00000001),
       (0x00800000, 0x80000001), (0x007FFFFF, 0x00000001), (0x40000000, 0x3F800000), (0x80400000, 0x80000001)]
rows = []
for a, b in ins:
    rows += [R.fadd(a, b, "f32"), R.fadd(a, b, "f32", "rn", True), R.fmul(a, 0x3F000000, "f32"),
             R.fmul(a, 0x3F000000, "f32", "rn", True)]
write("mixed_ftz", HDR + r"""
// one kernel with both binary32 denormal behaviours: add.rn.f32 / mul.rn.f32 keep subnormals, add.rn.ftz.f32 /
// mul.rn.ftz.f32 flush subnormal operands and results to zeros of the same sign.
// spec: PTX ISA 9.7.3.1 add, 9.7.3.3 mul (.ftz; "By default, subnormal numbers are supported")
.visible .entry mix(.param .u64 p_in, .param .u64 p_out)
{
    .reg .u32 %t;
    .reg .u64 %p, %o, %off;
    .reg .f32 %a, %b, %r;
    mov.u32 %t, %tid.x;
    ld.param.u64 %p, [p_in];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 8;
    add.u64 %p, %p, %off;
    ld.global.f32 %a, [%p];
    ld.global.f32 %b, [%p+4];
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 16;
    add.u64 %o, %o, %off;
    add.rn.f32 %r, %a, %b;
    st.global.f32 [%o], %r;
    add.rn.ftz.f32 %r, %a, %b;
    st.global.f32 [%o+4], %r;
    mul.rn.f32 %r, %a, 0f3F000000;
    st.global.f32 [%o+8], %r;
    mul.rn.ftz.f32 %r, %a, 0f3F000000;
    st.global.f32 [%o+12], %r;
    ret;
}

.buffer IN .u32 = @@;
.buffer OUT .u32 [32];
.launch mix <<< 1, 8 >>> (IN, OUT);
.expect OUT .u32 = @@;
""", lst([x for ab in ins for x in ab]), lst(rows))

# --------------------------------------------------------------------------------------------- clock_timers
def lcg_1000():
    x = 1
    for _ in range(1000):
        x = (x * 1664525 + 1013904223) & 0xFFFFFFFF
    return x



write("clock_timers", HDR + r"""
// %clock64 and %globaltimer do not go backwards across a loop of dependent work, %clock is a 32-bit view (only its
// monotonicity over a short interval of the 64-bit counter is checked).
// spec: PTX ISA 10.12 %clock64, 10.16 %globaltimer
.visible .entry clk(.param .u64 p_out)
{
    .reg .u64 %c0, %c1, %g0, %g1, %o;
    .reg .u32 %i, %x, %r;
    .reg .pred %p, %ok1, %ok2;
    mov.u64 %c0, %clock64;
    mov.u64 %g0, %globaltimer;
    mov.u32 %x, 1;
    mov.u32 %i, 0;
L:
    mad.lo.u32 %x, %x, 1664525, 1013904223;
    add.u32 %i, %i, 1;
    setp.lt.u32 %p, %i, 1000;
    @%p bra L;
    mov.u64 %c1, %clock64;
    mov.u64 %g1, %globaltimer;
    setp.ge.u64 %ok1, %c1, %c0;
    setp.ge.u64 %ok2, %g1, %g0;
    and.pred %ok1, %ok1, %ok2;
    selp.u32 %r, 1, 0, %ok1;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    st.global.u32 [%o], %r;
    st.global.u32 [%o+4], %x;
    ret;
}

.buffer OUT .u32 [2];
.launch clk <<< 1, 1 >>> (OUT);
.expect OUT .u32 = { 1, @@ };
""", "0x%X" % lcg_1000())
print("batch 2 written")
