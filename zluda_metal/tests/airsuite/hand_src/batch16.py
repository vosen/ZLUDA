"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 16: forms the syntax-coverage count had missed while
synqual.py could not read their templates).
  - cp_async_forms: one lane per qualifier combination of cp.async (.ca / .cg, .shared / .shared::cta,
    .L2::cache_hint, .L2::64B / 128B / 256B), with cp-size 4 / 8 / 16, a src-size (the rest zero-filled), an
    ignore-src predicate (true: zeros) or neither; completion through cp.async.mbarrier.arrive.noinc.shared::cta (lanes
    0-15, the mbarrier expecting 16) and cp.async.mbarrier.arrive.shared::cta with mbarrier.arrive (lanes 16-31).
  - redux_f32: redux.sync.min / max{.abs}{.NaN}.f32 over full and partial member masks: +0.0 > -0.0, .abs of each
    input, NaN inputs left out (canonical NaN when all are NaN) or, with .NaN, a canonical NaN result.
  - fma_oob: fma.rn.oob{.relu}.{f16, f16x2, bf16, bf16x2} on operands loaded by cp.async.bulk.tensor from a box that
    crosses the tensor's end with OOB-NaN fill (5.5.3.3): a result is +0.0 when an operand of its lane is the OOB NaN,
    else a * b + c (.relu: 0 if negative); the encoding of the OOB NaN is not needed.
  - clc_steal_3d: clusterlaunchcontrol work stealing in a 3-D grid: get_first_ctaid::x, ::y and ::z agree with the
    .v4 form, and every block is processed once.
The PTX is written by hand from the ISA text; Python computes the .expect lists."""
import os
import random
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "cases", "hand")


def lst(vals, fmt="%d", per=8):
    vals = [fmt % v for v in vals]
    return "{\n" + ",\n".join("    " + ", ".join(vals[i:i + per]) for i in range(0, len(vals), per)) + "\n}"


def write(name, text, subs):
    for k, v in subs.items():
        assert "@@%s@@" % k in text, (name, k)
        text = text.replace("@@%s@@" % k, v)
    assert "@@" not in text, name
    with open(os.path.join(OUT, name + ".ptx"), "w") as f:
        f.write(text.lstrip("\n"))


def words(b):
    return [int.from_bytes(b[i:i + 4], "little") for i in range(0, len(b), 4)]


rng = random.Random(20261212)

# ------------------------------------------------------------------------------------------------ cp_async_forms
SRC = bytes(rng.getrandbits(8) for _ in range(512))
SENT = 0xEE
smem = bytearray([SENT] * 512)
lanes = []
k = 0
for cop in ("ca", "cg"):
    for sp in ("shared", "shared::cta"):
        for hint in (False, True):
            for pf in ("", "L2::64B", "L2::128B", "L2::256B"):
                l = k
                k += 1
                size = 16 if cop == "cg" else (4, 8, 16)[l % 3]
                kind = ("srcsize", "ignore", "plain")[(l // 2) % 3]
                q = "cp.async.%s.%s.global%s%s" % (cop, sp, ".L2::cache_hint" if hint else "", "." + pf if pf else "")
                ops = "[%%sd], [%%gs], %d" % size
                data = bytearray(SRC[16 * l:16 * l + size])
                if kind == "srcsize":
                    ss = rng.randrange(0, size)
                    ops += ", %d" % ss if l % 4 else ", %ss"
                    data[ss:] = bytes(size - ss)
                elif kind == "ignore":
                    ign = l % 4 < 2
                    ops += ", %ign"
                    if ign:
                        data = bytearray(size)
                else:
                    ss, ign = None, None
                if hint:
                    ops += ", %pol"
                smem[16 * l:16 * l + size] = data
                lanes.append((q, ops, kind, ss if kind == "srcsize" else None, ign if kind == "ignore" else None))

blocks, dispatch = [], []
for l, (q, ops, kind, ss, ign) in enumerate(lanes):
    dispatch.append("    setp.eq.u32 %%p, %%l, %d;\n    @%%p bra L%d;" % (l, l))
    b = ["L%d:" % l]
    if ss is not None:
        b.append("    mov.u32 %%ss, %d;" % ss)
    if ign is not None:
        b.append("    setp.eq.u32 %%ign, %%l, %d;" % (l if ign else 99))
    b += ["    %s %s;" % (q, ops), "    bra JOIN;"]
    blocks.append("\n".join(b))

write("cp_async_forms", r"""
// cp.async (PTX ISA 9.7.10.28.3.1) in every qualifier combination, one per lane: lane l copies cp-size bytes of
// SRC[16 l ..] to shared [16 l ..] (the rest of the 16 bytes keep 0xEE). A src-size below cp-size zero-fills the
// rest; an ignore-src predicate that is true copies zeros. Completion: lanes 0-15 through
// cp.async.mbarrier.arrive.noinc (the mbarrier counts their 16 arrivals), lanes 16-31 through cp.async.mbarrier.arrive
// (its own pending count, the thread's mbarrier.arrive completes the phase); then every lane reads shared memory back.
// Written by hand.
// spec: PTX ISA 9.7.10.28.3.1 cp.async; 9.7.15.16.18 cp.async.mbarrier.arrive; 9.7.10.21 createpolicy
.version 8.6
.target sm_90
.address_size 64

.visible .entry t(.param .u64 p_src, .param .u64 p_out)
{
    .shared .align 16 .b8 sm[512];
    .shared .align 8 .b64 mb0;
    .shared .align 8 .b64 mb1;
    .reg .pred %p, %ign, %lo, %done;
    .reg .u32 %l, %ss, %sd, %v, %k, %mb;
    .reg .u64 %src, %out, %gs, %go, %off, %pol;
    ld.param.u64 %src, [p_src];
    cvta.to.global.u64 %src, %src;
    ld.param.u64 %out, [p_out];
    cvta.to.global.u64 %out, %out;
    mov.u32 %l, %tid.x;
    mul.wide.u32 %off, %l, 16;
    add.u64 %gs, %src, %off;
    add.u64 %go, %out, %off;
    mov.u32 %sd, sm;
    mad.lo.u32 %sd, %l, 16, %sd;
    mov.u32 %v, 0xEEEEEEEE;
    st.shared.v4.u32 [%sd], {%v, %v, %v, %v};
    setp.lt.u32 %lo, %l, 16;
    setp.eq.u32 %p, %l, 0;
    @%p mbarrier.init.shared::cta.b64 [mb0], 16;
    @%p mbarrier.init.shared::cta.b64 [mb1], 16;
    createpolicy.fractional.L2::evict_last.b64 %pol, 1.0;
    bar.sync 0;
@@DISPATCH@@
@@BLOCKS@@
JOIN:
    @%lo cp.async.mbarrier.arrive.noinc.shared::cta.b64 [mb0];
    @!%lo cp.async.mbarrier.arrive.shared::cta.b64 [mb1];
    @!%lo mbarrier.arrive.shared::cta.b64 _, [mb1];
    mov.u32 %mb, mb0;
    @!%lo mov.u32 %mb, mb1;
WAIT:
    mbarrier.try_wait.parity.shared::cta.b64 %done, [%mb], 0;
    @!%done bra WAIT;
    bar.sync 0;
    ld.shared.v4.u32 {%v, %k, %ss, %sd}, [%sd];
    mov.u32 %sd, sm;
    mad.lo.u32 %sd, %l, 16, %sd;
    ld.shared.v4.u32 {%v, %k, %ss, %mb}, [%sd];
    st.global.v4.u32 [%go], {%v, %k, %ss, %mb};
    ret;
}

.buffer SRC .u32 = @@SRC@@;
.buffer OUT .u32 [128];
.launch t <<<1, 32>>> (SRC, OUT);
.expect OUT .u32 = @@OUT@@;
""", {"DISPATCH": "\n".join(dispatch), "BLOCKS": "\n".join(blocks), "SRC": lst(words(SRC), "0x%08X"),
      "OUT": lst(words(smem), "0x%08X")})

# ------------------------------------------------------------------------------------------------ redux_f32
CANON = 0x7FFFFFFF


def fbits(x):
    return struct.unpack("<I", struct.pack("<f", x))[0]


def isnan(b):
    return (b & 0x7F800000) == 0x7F800000 and (b & 0x7FFFFF) != 0


def key(b):
    """an order on non-NaN float bits with -0.0 < +0.0"""
    if b & 0x80000000:
        return -((b & 0x7FFFFFFF) + 1)
    return b


def redux(op, absq, nanq, vals):
    v = [(x & 0x7FFFFFFF) if absq else x for x in vals]
    if nanq and any(isnan(x) for x in v):
        return CANON
    v = [x for x in v if not isnan(x)]
    if not v:
        return CANON
    return (min if op == "min" else max)(v, key=key)


SETS = []
# 0: ordinary values, full mask
SETS.append(([fbits(rng.uniform(-100, 100)) for _ in range(32)], 0xFFFFFFFF))
# 1: signed zeros and small values (+0.0 > -0.0), full mask
SETS.append(([rng.choice([0x00000000, 0x80000000, fbits(-1e-30), fbits(1e-30), fbits(-2.5)]) for _ in range(32)],
             0xFFFFFFFF))
# 2: only zeros of both signs, partial mask
SETS.append(([rng.choice([0x00000000, 0x80000000]) for _ in range(32)], 0x0F0F0F0F))
# 3: NaNs (several payloads, both signs) among values and infinities, partial mask
v3 = [fbits(rng.uniform(-1e6, 1e6)) for _ in range(32)]
for i in (2, 9, 17, 30):
    v3[i] = rng.choice([0x7FC00000, 0xFFC00001, 0x7F800001, 0x7FFFFFFF])
v3[5], v3[12] = 0x7F800000, 0xFF800000
SETS.append((v3, 0xFFFF7FFE))
# 4: all participating lanes NaN (other lanes ordinary), partial mask
v4 = [fbits(rng.uniform(-5, 5)) for _ in range(32)]
m4 = 0x00F000F0
for i in range(32):
    if m4 >> i & 1:
        v4[i] = rng.choice([0x7FC00000, 0xFFC12345, 0x7F800001])
SETS.append((v4, m4))
# 5: one lane
SETS.append(([fbits(rng.uniform(-9, 9)) for _ in range(32)], 0x00000400))
# 6: the most negative and largest magnitudes, .abs flips the order, full mask
SETS.append(([fbits(rng.choice([-3e38, 3e38, -1.0, 1.0, -1e-40, 1e-40])) for _ in range(32)], 0xFFFFFFFF))

VARIANTS = [(op, a, n) for op in ("min", "max") for a in (False, True) for n in (False, True)]
IN, EXP = [], []
for vals, mask in SETS:
    IN += vals
    for op, a, n in VARIANTS:
        r = redux(op, a, n, [vals[i] for i in range(32) if mask >> i & 1])
        EXP += [r if mask >> i & 1 else 0xDEADBEEF for i in range(32)]
rx = []
# one block of reductions per set (unrolled: lanes outside a set's mask go on to the next set's reductions, which are
# other instructions, as a SIMT device needs)
for si, (vals, mask) in enumerate(SETS):
    rx += ["    // set %d, member mask 0x%08X" % (si, mask), "    ld.global.u32 %%x, [%%pi+%d];" % (128 * si),
           "    shr.u32 %%bit, %d, %%l;" % mask, "    and.b32 %bit, %bit, 1;", "    setp.eq.u32 %p, %bit, 0;",
           "    @%%p bra NEXT%d;" % si, "    add.u64 %po, %out, %off;", "    add.u64 %%po, %%po, %d;" % (1024 * si)]
    for op, a, n in VARIANTS:
        rx.append("    redux.sync.%s%s%s.f32 %%r, %%x, 0x%08X;" % (op, ".abs" if a else "", ".NaN" if n else "", mask))
        rx.append("    st.global.u32 [%po], %r;")
        rx.append("    add.u64 %po, %po, 128;")
    rx.append("NEXT%d:" % si)

write("redux_f32", r"""
// redux.sync.min / max{.abs}{.NaN}.f32 (PTX ISA 9.7.15.13) over %d sets of 32 inputs, each with a member mask: lanes
// outside the mask skip the reductions (their outputs keep 0xDEADBEEF). +0.0 > -0.0; .abs takes each input's absolute
// value; without .NaN, NaN inputs are left out and the result is the canonical NaN (0x7fffffff) only when all are
// NaN; with .NaN any NaN input gives the canonical NaN. Written by hand.
// spec: PTX ISA 9.7.15.13 redux.sync
.version 8.8
.target sm_100a
.address_size 64

.visible .entry t(.param .u64 p_in, .param .u64 p_out)
{
    .reg .pred %p;
    .reg .u32 %l, %x, %r, %bit;
    .reg .u64 %in, %out, %pi, %po, %off;
    ld.param.u64 %in, [p_in];
    cvta.to.global.u64 %in, %in;
    ld.param.u64 %out, [p_out];
    cvta.to.global.u64 %out, %out;
    mov.u32 %l, %laneid;
    mul.wide.u32 %off, %l, 4;
    add.u64 %pi, %in, %off;
@@REDUX@@
    ret;
}

.buffer IN .u32 = @@IN@@;
.buffer OUT .u32 = @@INIT@@;
.launch t <<<1, 32>>> (IN, OUT);
.expect OUT .u32 = @@EXP@@;
""".replace("%d sets", "%d sets" % len(SETS)),
      {"REDUX": "\n".join(rx), "IN": lst(IN, "0x%08X"),
       "INIT": lst([0xDEADBEEF] * len(EXP), "0x%08X"), "EXP": lst(EXP, "0x%08X")})

# ------------------------------------------------------------------------------------------------ fma_oob
NH, NB = 6, 9  # real elements of the f16 and bf16 tensors (the box holds 16: the rest are OOB-NaN fill)
HV = [rng.randrange(-8, 9) for _ in range(NH)]
BV = [rng.randrange(-8, 9) for _ in range(NB)]


def h16(x):
    return struct.unpack("<H", struct.pack("<e", float(x)))[0]


def b16(x):
    return fbits(float(x)) >> 16


IDX = []
for t in range(32):
    IDX += [rng.randrange(0, 16) if rng.random() < 0.35 else rng.randrange(0, 6) for _ in range(6)]


def one(vals, n, enc, ia, ib, ic, relu):
    if ia >= n or ib >= n or ic >= n:
        return 0
    v = vals[ia] * vals[ib] + vals[ic]
    if relu and v < 0:
        v = 0
    return enc(v)


EXPF = []
for t in range(32):
    ia, ib, ic, ja, jb, jc = IDX[6 * t:6 * t + 6]
    for vals, n, enc in ((HV, NH, h16), (BV, NB, b16)):
        for relu in (False, True):
            EXPF.append(one(vals, n, enc, ia, ib, ic, relu))
        for relu in (False, True):
            EXPF.append(one(vals, n, enc, ia, ib, ic, relu) | (one(vals, n, enc, ja, jb, jc, relu) << 16))
# outputs per thread: f16, f16.relu, f16x2, f16x2.relu, bf16, bf16.relu, bf16x2, bf16x2.relu
H_BUF = [h16(x) for x in HV] + [0x3C00] * (16 - NH)   # beyond the tensor's dims: never read through the map
B_BUF = [b16(x) for x in BV] + [0x3F80] * (16 - NB)


def pack16(v):
    return [v[i] | (v[i + 1] << 16) for i in range(0, len(v), 2)]


fops = []
for pre, sm in (("f16", "hf"), ("bf16", "bf")):
    fops += ["    mov.u32 %%base, %s;" % sm]
    for i, r in enumerate(("a", "b", "c", "a2", "b2", "c2")):
        fops += ["    mad.lo.u32 %%ad, %%i%d, 2, %%base;" % i, "    ld.shared.b16 %%%s, [%%ad];" % r]
    fops += ["    mov.b32 %xa, {%a, %a2};", "    mov.b32 %xb, {%b, %b2};", "    mov.b32 %xc, {%c, %c2};"]
    for relu in ("", ".relu"):
        fops += ["    fma.rn.oob%s.%s %%h, %%a, %%b, %%c;" % (relu, pre), "    cvt.u32.u16 %r, %h;",
                 "    st.global.u32 [%po], %r;", "    add.u64 %po, %po, 4;"]
    for relu in ("", ".relu"):
        fops += ["    fma.rn.oob%s.%sx2 %%r, %%xa, %%xb, %%xc;" % (relu, pre), "    st.global.u32 [%po], %r;",
                 "    add.u64 %po, %po, 4;"]

write("fma_oob", r"""
// fma.rn.oob{.relu}.{f16, f16x2, bf16, bf16x2} (PTX ISA 9.7.4.4): the operands come from shared memory filled by
// cp.async.bulk.tensor from 1-D tensors of @@NH@@ f16 and @@NB@@ bf16 elements (small integers) with a box of 16
// elements and OOB-NaN fill (5.5.3.3): elements @@NH@@.. / @@NB@@.. of the box are the OOB NaN. Each thread takes six
// element indices (IDX); a lane's result is +0.0 when one of its three operands is the OOB NaN, else a * b + c (exact:
// small integers), with .relu 0 if negative. The f16x2 / bf16x2 forms test their two halves independently.
// Written by hand.
// spec: PTX ISA 9.7.4.4 fma (half precision, .oob); 5.5.3.3 out of boundary access; 9.7.10.28.5.3 cp.async.bulk.tensor
.version 8.6
.target sm_90
.address_size 64

.visible .entry t(.param .u64 p_th, .param .u64 p_tb, .param .u64 p_idx, .param .u64 p_out)
{
    .shared .align 128 .b16 hf[16];
    .shared .align 128 .b16 bf[16];
    .shared .align 8 .b64 mbar;
    .reg .pred %p, %done;
    .reg .u32 %t, %i<6>, %ad, %base, %r, %xa, %xb, %xc;
    .reg .b16 %a, %b, %c, %a2, %b2, %c2, %h;
    .reg .u64 %th, %tb, %idx, %out, %pi, %po, %off, %st;
    ld.param.u64 %th, [p_th];
    ld.param.u64 %tb, [p_tb];
    ld.param.u64 %idx, [p_idx];
    cvta.to.global.u64 %idx, %idx;
    ld.param.u64 %out, [p_out];
    cvta.to.global.u64 %out, %out;
    mov.u32 %t, %tid.x;
    setp.eq.u32 %p, %t, 0;
    @%p mbarrier.init.shared::cta.b64 [mbar], 1;
    bar.sync 0;
    @%p mbarrier.arrive.expect_tx.shared::cta.b64 %st, [mbar], 64;
    @%p cp.async.bulk.tensor.1d.shared::cluster.global.tile.mbarrier::complete_tx::bytes [hf], [%th, {0}], [mbar];
    @%p cp.async.bulk.tensor.1d.shared::cluster.global.tile.mbarrier::complete_tx::bytes [bf], [%tb, {0}], [mbar];
WAIT:
    mbarrier.try_wait.parity.shared::cta.b64 %done, [mbar], 0;
    @!%done bra WAIT;
    mul.lo.u32 %r, %t, 24;
    cvt.u64.u32 %off, %r;
    add.u64 %pi, %idx, %off;
    ld.global.u32 %i0, [%pi];
    ld.global.u32 %i1, [%pi+4];
    ld.global.u32 %i2, [%pi+8];
    ld.global.u32 %i3, [%pi+12];
    ld.global.u32 %i4, [%pi+16];
    ld.global.u32 %i5, [%pi+20];
    mul.wide.u32 %off, %t, 32;
    add.u64 %po, %out, %off;
@@OPS@@
    ret;
}

.buffer H .u32 = @@H@@;
.buffer B .u32 = @@B@@;
.buffer IDX .u32 = @@IDX@@;
.tensormap TH .f16 H .dims { @@NH@@ } .strides { } .box { 16 } .swizzle 256;
.tensormap TB .bf16 B .dims { @@NB@@ } .strides { } .box { 16 } .swizzle 256;
.buffer OUT .u32 [256];
.launch t <<<1, 32>>> (TH, TB, IDX, OUT);
.expect OUT .u32 = @@EXP@@;
""", {"NH": str(NH), "NB": str(NB), "OPS": "\n".join(fops), "H": lst(pack16(H_BUF), "0x%08X"),
      "B": lst(pack16(B_BUF), "0x%08X"), "IDX": lst(IDX), "EXP": lst(EXPF, "0x%08X")})

# ------------------------------------------------------------------------------------------------ clc_steal_3d
GX, GY, GZ = 3, 4, 2
NBLK = GX * GY * GZ
write("clc_steal_3d", r"""
// clusterlaunchcontrol work stealing in a 3-D grid (@@GX@@ x @@GY@@ x @@GZ@@ CTAs, clusters of one CTA): each CTA processes
// its own block (x, y, z), then asks to cancel a CTA that has not started; while the response says canceled it
// processes the canceled CTA's block, read with get_first_ctaid::x, ::y and ::z, which must agree with the .v4 form
// (else trap), and asks again. Whatever the responses are, every block is processed once: OUT[i] counts the visits of
// block i = (z * @@GY@@ + y) * @@GX@@ + x (thread 0), OUT[@@NBLK@@ + i] sums the thread indices of its visits (496).
// Written by hand.
// spec: PTX ISA 9.7.15.18 clusterlaunchcontrol.try_cancel, 9.7.15.19 clusterlaunchcontrol.query_cancel, mbarrier
.version 8.7
.target sm_100a
.address_size 64

.visible .entry k(.param .u64 p_out)
{
    .shared .align 16 .b8 resp[16];
    .shared .align 8 .b64 mbar;
    .reg .b32 %t, %bx, %by, %bz, %ph, %x, %y, %z, %x2, %y2, %z2, %i;
    .reg .b64 %st, %off, %g, %o;
    .reg .b128 %rr;
    .reg .pred %p, %q, %t0, %c;
    ld.param.u64 %o, [p_out];
    mov.u32 %t, %tid.x;
    mov.u32 %bx, %ctaid.x;
    mov.u32 %by, %ctaid.y;
    mov.u32 %bz, %ctaid.z;
    setp.eq.u32 %t0, %t, 0;
    @%t0 mbarrier.init.shared::cta.b64 [mbar], 1;
    bar.sync 0;
    mov.u32 %ph, 0;
WORK:
    mad.lo.u32 %i, %bz, @@GY@@, %by;
    mad.lo.u32 %i, %i, @@GX@@, %bx;
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %o, %off;
    @%t0 red.global.add.u32 [%g], 1;
    red.global.add.u32 [%g+@@OFF@@], %t;
    @%t0 mbarrier.arrive.expect_tx.shared::cta.b64 %st, [mbar], 16;
    @%t0 clusterlaunchcontrol.try_cancel.async.shared::cta.mbarrier::complete_tx::bytes.b128 [resp], [mbar];
WAIT:
    mbarrier.try_wait.parity.shared::cta.b64 %p, [mbar], %ph;
    @!%p bra WAIT;
    xor.b32 %ph, %ph, 1;
    ld.shared.b128 %rr, [resp];
    clusterlaunchcontrol.query_cancel.is_canceled.pred.b128 %c, %rr;
    // every thread has read the response before thread 0 asks again
    bar.sync 0;
    @!%c bra DONE;
    clusterlaunchcontrol.query_cancel.get_first_ctaid.v4.b32.b128 {%x, %y, %z, _}, %rr;
    clusterlaunchcontrol.query_cancel.get_first_ctaid::x.b32.b128 %x2, %rr;
    clusterlaunchcontrol.query_cancel.get_first_ctaid::y.b32.b128 %y2, %rr;
    clusterlaunchcontrol.query_cancel.get_first_ctaid::z.b32.b128 %z2, %rr;
    setp.ne.u32 %p, %x, %x2;
    setp.ne.or.u32 %p, %y, %y2, %p;
    setp.ne.or.u32 %p, %z, %z2, %p;
    @%p trap;
    mov.u32 %bx, %x2;
    mov.u32 %by, %y2;
    mov.u32 %bz, %z2;
    bra WORK;
DONE:
    ret;
}

.buffer OUT .u32 [@@N2@@];
.launch k <<< (@@GX@@, @@GY@@, @@GZ@@), 32 >>> (OUT);
.expect OUT .u32 = @@EXP@@;
""", {"GX": str(GX), "GY": str(GY), "GZ": str(GZ), "NBLK": str(NBLK), "OFF": str(4 * NBLK), "N2": str(2 * NBLK),
      "EXP": lst([1] * NBLK + [496] * NBLK)})

# ------------------------------------------------------------------------------------------------ unified_attr
UF = [2.5, -0.75, 1e3, 3.0]
write("unified_attr", r"""
// the .attribute directive (PTX ISA 5.4.8): a .unified variable, read-only, loaded with the .unified qualifier on the
// address operand (9.7.10.8 ld: [a].unified, from the variable's name and from a generic address); a .managed
// variable written and read back; a function with .attribute(.unified(..)) called. out[t] = uf[t % 4] * 2 (the
// function) + mg (the .managed value 7, written by thread 0 before the barrier), out[32 + t] = uf[(t + 1) % 4]
// through the generic address. Written by hand.
// spec: PTX ISA 5.4.8 Variable and Function Attribute Directive: .attribute; 9.7.10.8 ld (.unified)
.version 8.0
.target sm_90
.address_size 64

.global .attribute(.unified(19,95)) .align 4 .f32 uf[4] = { @@UF@@ };
.global .attribute(.managed) .s32 mg;

.func .attribute(.unified(0xAB, 0xCD)) (.reg .f32 r) twice(.reg .f32 a)
{
    add.f32 r, a, a;
    ret;
}

.visible .entry t(.param .u64 p_out)
{
    .reg .pred %p;
    .reg .u32 %t, %k;
    .reg .s32 %m;
    .reg .f32 %f, %g, %h;
    .reg .u64 %o, %off, %a, %b;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    setp.eq.u32 %p, %t, 0;
    @%p st.global.s32 [mg], 7;
    bar.sync 0;
    ld.global.s32 %m, [mg];
    cvt.rn.f32.s32 %h, %m;
    and.b32 %k, %t, 3;
    mul.wide.u32 %off, %k, 4;
    mov.u64 %a, uf;
    add.u64 %a, %a, %off;
    ld.global.f32 %f, [%a].unified;
    call (%g), twice, (%f);
    add.f32 %g, %g, %h;
    mul.wide.u32 %off, %t, 4;
    add.u64 %b, %o, %off;
    st.global.f32 [%b], %g;
    // the generic address of uf[(t + 1) % 4]
    add.u32 %k, %t, 1;
    and.b32 %k, %k, 3;
    mul.wide.u32 %off, %k, 4;
    cvta.global.u64 %a, uf;
    add.u64 %a, %a, %off;
    ld.b32 %k, [%a].unified;
    st.global.u32 [%b+128], %k;
    // and the variable's name itself
    @%p ld.global.f32 %f, [uf+12].unified;
    @%p st.global.f32 [%o+256], %f;
    ret;
}

.buffer OUT .f32 [65];
.launch t <<<1, 32>>> (OUT);
.expect OUT .f32 = @@EXP@@;
""", {"UF": ", ".join(repr(x) for x in UF),
      "EXP": lst([UF[t % 4] * 2 + 7 for t in range(32)] + [UF[(t + 1) % 4] for t in range(32)] + [UF[3]], "%r")})
