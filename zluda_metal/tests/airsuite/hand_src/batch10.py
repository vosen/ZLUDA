"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 10: warp-level matrix instructions: mma.sync in its
f16, bf16, tf32, f64 and integer forms, wmma load / mma / store, ldmatrix, stmatrix, movmatrix).
The PTX is written by hand; Python computes the matrices, the ISA's fragment layouts and the .expect lists.

Fragment layouts (PTX ISA 9.7.14.5, "Matrix Fragments for mma.m16n8k*"): lane l has groupID g = l >> 2 and
threadID_in_group q = l % 4; element i of a fragment is at
  A (16-bit, m16n8k16): row g + 8 * ((i / 2) % 2), column 2q + i % 2 + 8 * (i / 4)
  A (16-bit, m16n8k8):  row g + 8 * (i / 2), column 2q + i % 2
  A (32-bit, m16n8k8):  row g + 8 * (i % 2), column q + 4 * (i / 2)
  A (8-bit, m16n8k16):  row g + 8 * (i / 4), column 4q + i % 4
  A (8-bit, m16n8k32):  row g + 8 * ((i / 4) % 2), column 4q + i % 4 + 16 * (i / 8)
  A (64-bit, m8n8k4):   row g, column q
  B (16-bit, k16, k32): row 2q + i % 2 + 8 * (i / 2), column g;   (16-bit, k8): row 2q + i, column g
  B (32-bit, k8):       row q + 4i, column g;   (8-bit, k16): row 4q + i, column g;
  B (8-bit, k32):       row 4q + i % 4 + 16 * (i / 4), column g;  (64-bit, m8n8k4): row q, column g
  C, D (m16n8):         row g + 8 * (i / 2), column 2q + i % 2;   (m8n8): row g, column 2q + i
Elements narrower than a register are packed from its least significant bits."""
import os
import random
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "cases", "hand")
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


def f16(x):
    return struct.unpack("<H", struct.pack("<e", x))[0]


def bf16(x):
    return struct.unpack("<I", struct.pack("<f", x))[0] >> 16


def f32(x):
    return struct.unpack("<I", struct.pack("<f", x))[0]


def f64(x):
    return struct.unpack("<Q", struct.pack("<d", x))[0]


def posA(s, bits, l, i):
    g, q = l >> 2, l % 4
    if bits == 16:
        if s == "m16n8k16":
            return g + 8 * ((i // 2) % 2), 2 * q + i % 2 + 8 * (i // 4)
        return g + 8 * (i // 2), 2 * q + i % 2
    if bits == 32:
        return g + 8 * (i % 2), q + 4 * (i // 2)
    if bits == 8:
        if s == "m16n8k16":
            return g + 8 * (i // 4), 4 * q + i % 4
        return g + 8 * ((i // 4) % 2), 4 * q + i % 4 + 16 * (i // 8)
    return g, q


def posB(s, bits, l, i):
    g, q = l >> 2, l % 4
    if bits == 16:
        if s in ("m16n8k16", "m16n8k32"):
            return 2 * q + i % 2 + 8 * (i // 2), g
        return 2 * q + i, g
    if bits == 32:
        return q + 4 * i, g
    if bits == 8:
        if s == "m16n8k16":
            return 4 * q + i, g
        return 4 * q + i % 4 + 16 * (i // 4), g
    return q, g


def posC(m, l, i):
    if m == 8:
        return l >> 2, 2 * (l % 4) + i
    return (l >> 2) + 8 * (i // 2), 2 * (l % 4) + i % 2


def pack(vals, bits, reg_bits=32):
    """elements (as bit patterns) into registers, least significant first"""
    per = reg_bits // bits
    regs = []
    for k in range(0, len(vals), per):
        r = 0
        for j, v in enumerate(vals[k:k + per]):
            r |= (v & ((1 << bits) - 1)) << (j * bits)
        regs.append(r)
    return regs


def mma_case(name, shape, dtype, atype, btype, ctype, enc, rng, lo, hi, extra=""):
    """one mma.sync program: per-lane fragments of A, B, C in buffers (in register order), D stored the same way"""
    m, n, k = int(shape[1:shape.index("n")]), int(shape[shape.index("n") + 1:shape.index("k")]), int(shape[shape.index("k") + 1:])
    ab = {"f16": 16, "bf16": 16, "tf32": 32, "f64": 64, "s8": 8, "u8": 8}[atype]
    cb = {"f16": 16, "f32": 32, "f64": 64, "s32": 32}
    A = [[rng.randint(lo, hi) for _ in range(k)] for _ in range(m)]
    B = [[rng.randint(lo, hi) for _ in range(n)] for _ in range(k)]
    C = [[rng.randint(-8, 8) for _ in range(n)] for _ in range(m)]
    if atype == "u8":
        A = [[abs(x) for x in r] for r in A]
        B = [[abs(x) for x in r] for r in B]
    D = [[sum(A[i][t] * B[t][j] for t in range(k)) + C[i][j] for j in range(n)] for i in range(m)]
    rb = 64 if ab == 64 else 32
    nA, nB, nC = m * k // 32, k * n // 32, m * n // 32
    af, bf, cf, df = [], [], [], []
    for l in range(32):
        af += pack([enc[atype](A[r][c]) for r, c in (posA(shape, ab, l, i) for i in range(nA))], ab, rb)
        bf += pack([enc[btype](B[r][c]) for r, c in (posB(shape, ab, l, i) for i in range(nB))], ab, rb)
        cf += pack([enc[ctype](C[r][c]) for r, c in (posC(m, l, i) for i in range(nC))], cb[ctype], 64 if cb[ctype] == 64 else 32)
        df += pack([enc[dtype](D[r][c]) for r, c in (posC(m, l, i) for i in range(nC))], cb[dtype], 64 if cb[dtype] == 64 else 32)
    ra, rbn, rc = len(af) // 32, len(bf) // 32, len(cf) // 32
    wt = "b64" if rb == 64 else "b32"
    ct = "b64" if cb[ctype] == 64 else "b32"
    dt = "b64" if cb[dtype] == 64 else "b32"
    regs = lambda p, c: "{" + ", ".join("%%%s%d" % (p, j) for j in range(c)) + "}"

    def loads(p, c, t, buf):
        out = []
        for j in range(c):
            out.append("    ld.global.%s %%%s%d, [%%p%s+%d];" % (t, p, j, buf, j * (8 if t == "b64" else 4)))
        return "\n".join(out)
    sz = lambda t: 8 if t == "b64" else 4
    instr = "mma.sync.aligned.%s.row.col%s.%s.%s.%s.%s" % (shape, extra, dtype, atype, btype, ctype)
    text = r"""
.version 8.0
.target sm_90
.address_size 64
// @@ on one warp: A (row-major), B (column-major), C held in each lane's registers as the ISA's fragment layouts
// place them (the buffers hold each lane's registers in order), D = A * B + C stored the same way. The values are
// small integers, so every sum is exact whatever the order of the additions.
// spec: PTX ISA 9.7.14.5.14 mma, 9.7.14.5 matrix fragments (the layouts in hand_src/batch10.py)
.visible .entry k(.param .u64 a, .param .u64 b, .param .u64 c, .param .u64 d)
{
    .reg .@@ %a<@@>;
    .reg .@@ %b<@@>;
    .reg .@@ %c<@@>;
    .reg .@@ %d<@@>;
    .reg .u32 %l;
    .reg .u64 %pa, %pb, %pc, %pd, %off;
    mov.u32 %l, %laneid;
    ld.param.u64 %pa, [a];
    ld.param.u64 %pb, [b];
    ld.param.u64 %pc, [c];
    ld.param.u64 %pd, [d];
    mul.wide.u32 %off, %l, @@;
    add.u64 %pa, %pa, %off;
    mul.wide.u32 %off, %l, @@;
    add.u64 %pb, %pb, %off;
    mul.wide.u32 %off, %l, @@;
    add.u64 %pc, %pc, %off;
    add.u64 %pd, %pd, %off;
@@
@@
@@
    @@ @@, @@, @@, @@;
@@
    ret;
}

.buffer A .@@ = @@;
.buffer B .@@ = @@;
.buffer C .@@ = @@;
.buffer D .@@ [@@];
.launch k <<< 1, 32 >>> (A, B, C, D);
.expect D .@@ = @@;
"""
    stores = "\n".join("    st.global.%s [%%pd+%d], %%d%d;" % (dt, j * sz(dt), j) for j in range(len(df) // 32))
    write(name, text, instr, wt, ra, wt, rbn, ct, rc, dt, len(df) // 32, ra * sz(wt), rbn * sz(wt), rc * sz(ct),
          loads("a", ra, wt, "a"), loads("b", rbn, wt, "b"), loads("c", rc, ct, "c"),
          instr, regs("d", len(df) // 32), regs("a", ra), regs("b", rbn), regs("c", rc), stores,
          "u64" if wt == "b64" else "u32", lst(af), "u64" if wt == "b64" else "u32", lst(bf),
          "u64" if ct == "b64" else "u32", lst(cf), "u64" if dt == "b64" else "u32", len(df),
          "u64" if dt == "b64" else "u32", lst(df))


rng = random.Random(20261215)
ENC = {"f16": lambda x: f16(x), "bf16": lambda x: bf16(x), "tf32": lambda x: f32(x), "f32": lambda x: f32(x),
       "f64": lambda x: f64(x), "s8": lambda x: x & 0xFF, "u8": lambda x: x & 0xFF, "s32": lambda x: x & M32}
mma_case("mma_m16n8k16_f32_f16", "m16n8k16", "f32", "f16", "f16", "f32", ENC, rng, -4, 4)
mma_case("mma_m16n8k16_f16_f16", "m16n8k16", "f16", "f16", "f16", "f16", ENC, rng, -3, 3)
mma_case("mma_m16n8k8_f32_f16", "m16n8k8", "f32", "f16", "f16", "f32", ENC, rng, -4, 4)
mma_case("mma_m16n8k16_f32_bf16", "m16n8k16", "f32", "bf16", "bf16", "f32", ENC, rng, -4, 4)
mma_case("mma_m16n8k8_f32_bf16", "m16n8k8", "f32", "bf16", "bf16", "f32", ENC, rng, -4, 4)
mma_case("mma_m16n8k8_f32_tf32", "m16n8k8", "f32", "tf32", "tf32", "f32", ENC, rng, -6, 6)
mma_case("mma_m8n8k4_f64", "m8n8k4", "f64", "f64", "f64", "f64", ENC, rng, -9, 9)
mma_case("mma_m16n8k32_s32_s8", "m16n8k32", "s32", "s8", "s8", "s32", ENC, rng, -128, 127)
mma_case("mma_m16n8k16_s32_s8", "m16n8k16", "s32", "s8", "s8", "s32", ENC, rng, -128, 127)
mma_case("mma_m16n8k32_s32_u8", "m16n8k32", "s32", "u8", "u8", "s32", ENC, rng, 0, 255)

# ------------------------------------------------------------------------------------------------ wmma_f16_f32
A = [[rng.randint(-4, 4) for _ in range(16)] for _ in range(16)]
B = [[rng.randint(-4, 4) for _ in range(16)] for _ in range(16)]
C = [[rng.randint(-8, 8) for _ in range(16)] for _ in range(16)]
D = [[sum(A[i][t] * B[t][j] for t in range(16)) + C[i][j] for j in range(16)] for i in range(16)]
# A row-major with a stride of 24 elements, B column-major (B[k][n] at n * 16 + k), C and D row-major
a_mem = []
for r in range(16):
    a_mem += [f16(x) for x in A[r]] + [f16(99.0)] * 8
b_mem = [f16(B[kk][nn]) for nn in range(16) for kk in range(16)]
c_mem = [f32(C[r][c]) for r in range(16) for c in range(16)]
d_row = [f32(D[r][c]) for r in range(16) for c in range(16)]
d_col = [f32(D[r][c]) for c in range(16) for r in range(16)]
write("wmma_f16_f32", r"""
.version 8.0
.target sm_80
.address_size 64
// wmma on one warp, m16n16k16: A row-major with a leading dimension of 24 elements (wmma.load's stride operand),
// B column-major, C (f32) row-major; D = A * B + C stored row-major and, from the same fragment, column-major. The
// fragments' layout is the implementation's (the ISA leaves it unspecified), only the matrices in memory are
// checked. Small integers: every sum is exact.
// spec: PTX ISA 9.7.14.4 wmma.load, wmma.mma, wmma.store
.visible .entry wk(.param .u64 a, .param .u64 b, .param .u64 c, .param .u64 d, .param .u64 dc)
{
    .reg .b32 %a<8>, %b<8>;
    .reg .f32 %c<8>, %d<8>;
    .reg .u64 %pa, %pb, %pc, %pd, %pdc;
    ld.param.u64 %pa, [a];
    ld.param.u64 %pb, [b];
    ld.param.u64 %pc, [c];
    ld.param.u64 %pd, [d];
    ld.param.u64 %pdc, [dc];
    wmma.load.a.sync.aligned.row.m16n16k16.global.f16 {%a0, %a1, %a2, %a3, %a4, %a5, %a6, %a7}, [%pa], 24;
    wmma.load.b.sync.aligned.col.m16n16k16.global.f16 {%b0, %b1, %b2, %b3, %b4, %b5, %b6, %b7}, [%pb];
    wmma.load.c.sync.aligned.row.m16n16k16.global.f32 {%c0, %c1, %c2, %c3, %c4, %c5, %c6, %c7}, [%pc];
    wmma.mma.sync.aligned.row.col.m16n16k16.f32.f32 {%d0, %d1, %d2, %d3, %d4, %d5, %d6, %d7},
        {%a0, %a1, %a2, %a3, %a4, %a5, %a6, %a7}, {%b0, %b1, %b2, %b3, %b4, %b5, %b6, %b7},
        {%c0, %c1, %c2, %c3, %c4, %c5, %c6, %c7};
    wmma.store.d.sync.aligned.row.m16n16k16.global.f32 [%pd], {%d0, %d1, %d2, %d3, %d4, %d5, %d6, %d7};
    wmma.store.d.sync.aligned.col.m16n16k16.global.f32 [%pdc], {%d0, %d1, %d2, %d3, %d4, %d5, %d6, %d7};
    ret;
}

.buffer A .u16 = @@;
.buffer B .u16 = @@;
.buffer C .u32 = @@;
.buffer D .u32 [256];
.buffer DC .u32 [256];
.launch wk <<< 1, 32 >>> (A, B, C, D, DC);
.expect D .u32 = @@;
.expect DC .u32 = @@;
""", lst(a_mem), lst(b_mem), lst(c_mem), lst(d_row), lst(d_col))

# wmma with f16 accumulators in shared memory, m32n8k16 (A 32x16 col-major, B 16x8 row-major)
A = [[rng.randint(-3, 3) for _ in range(16)] for _ in range(32)]
B = [[rng.randint(-3, 3) for _ in range(8)] for _ in range(16)]
C = [[rng.randint(-8, 8) for _ in range(8)] for _ in range(32)]
D = [[sum(A[i][t] * B[t][j] for t in range(16)) + C[i][j] for j in range(8)] for i in range(32)]
a_mem = [f16(A[r][c]) for c in range(16) for r in range(32)]
b_mem = [f16(B[r][c]) for r in range(16) for c in range(8)]
c_mem = [f16(C[r][c]) for r in range(32) for c in range(8)]
d_mem = [f16(D[r][c]) for r in range(32) for c in range(8)]
write("wmma_m32n8k16_f16_shared", r"""
.version 8.0
.target sm_80
.address_size 64
// wmma m32n8k16 with f16 accumulators, through shared memory: A column-major and B row-major are copied to shared
// memory, loaded from there (wmma.load .shared), C (f16) from global; D = A * B + C (f16, exact small integers) is
// stored to shared memory and copied out.
// spec: PTX ISA 9.7.14.4 wmma.load, wmma.mma, wmma.store (.m32n8k16, .shared)
.visible .entry wk(.param .u64 a, .param .u64 b, .param .u64 c, .param .u64 d)
{
    .shared .align 32 .b16 sa[512];
    .shared .align 32 .b16 sb[128];
    .shared .align 32 .b16 sd[256];
    .reg .b32 %a<8>, %b<8>, %c<4>, %d<4>, %l, %v, %i, %s;
    .reg .u64 %pa, %pb, %pc, %pd, %off, %g;
    .reg .pred %p;
    ld.param.u64 %pa, [a];
    ld.param.u64 %pb, [b];
    ld.param.u64 %pc, [c];
    ld.param.u64 %pd, [d];
    mov.u32 %l, %laneid;
    // copy A (512 halves) and B (128) word by word
    mov.u32 %i, %l;
CPA:
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %pa, %off;
    ld.global.b32 %v, [%g];
    mov.u32 %s, sa;
    mad.lo.u32 %s, %i, 4, %s;
    st.shared.b32 [%s], %v;
    add.u32 %i, %i, 32;
    setp.lt.u32 %p, %i, 256;
    @%p bra CPA;
    mov.u32 %i, %l;
CPB:
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %pb, %off;
    ld.global.b32 %v, [%g];
    mov.u32 %s, sb;
    mad.lo.u32 %s, %i, 4, %s;
    st.shared.b32 [%s], %v;
    add.u32 %i, %i, 32;
    setp.lt.u32 %p, %i, 64;
    @%p bra CPB;
    bar.warp.sync 0xffffffff;
    wmma.load.a.sync.aligned.col.m32n8k16.shared.f16 {%a0, %a1, %a2, %a3, %a4, %a5, %a6, %a7}, [sa];
    wmma.load.b.sync.aligned.row.m32n8k16.shared.f16 {%b0, %b1, %b2, %b3, %b4, %b5, %b6, %b7}, [sb];
    wmma.load.c.sync.aligned.row.m32n8k16.global.f16 {%c0, %c1, %c2, %c3}, [%pc];
    wmma.mma.sync.aligned.col.row.m32n8k16.f16.f16 {%d0, %d1, %d2, %d3},
        {%a0, %a1, %a2, %a3, %a4, %a5, %a6, %a7}, {%b0, %b1, %b2, %b3, %b4, %b5, %b6, %b7}, {%c0, %c1, %c2, %c3};
    wmma.store.d.sync.aligned.row.m32n8k16.shared.f16 [sd], {%d0, %d1, %d2, %d3};
    bar.warp.sync 0xffffffff;
    mov.u32 %i, %l;
CPD:
    mov.u32 %s, sd;
    mad.lo.u32 %s, %i, 4, %s;
    ld.shared.b32 %v, [%s];
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %pd, %off;
    st.global.b32 [%g], %v;
    add.u32 %i, %i, 32;
    setp.lt.u32 %p, %i, 128;
    @%p bra CPD;
    ret;
}

.buffer A .u16 = @@;
.buffer B .u16 = @@;
.buffer C .u16 = @@;
.buffer D .u16 [256];
.launch wk <<< 1, 32 >>> (A, B, C, D);
.expect D .u16 = @@;
""", lst(a_mem), lst(b_mem), lst(c_mem), lst(d_mem))

# ------------------------------------------------------------------------------------------------ ldmatrix etc.
# shared: 4 matrices of 8 x 8 b16, element (m, r, c) = m * 256 + r * 16 + c, rows of 16 bytes (each row address from
# lane 8m + r); ldmatrix .x4: lane l's register m holds row l / 4, columns 2 (l % 4), +1 of matrix m
EL = lambda m, r, c: (m * 256 + r * 16 + c) & 0xFFFF
rows = []
for l in range(32):
    rows += [EL(m, l // 4, 2 * (l % 4)) | (EL(m, l // 4, 2 * (l % 4) + 1) << 16) for m in range(4)]
    # .trans .x2 (matrices 0 and 1 transposed): register m holds elements (row 2(l%4), col l/4), (row 2(l%4)+1, ...)
    rows += [EL(m, 2 * (l % 4), l // 4) | (EL(m, 2 * (l % 4) + 1, l // 4) << 16) for m in range(2)]
    # movmatrix.trans of register 0 (matrix 0's fragment): the transposed matrix's fragment, the same as .trans
    rows.append(EL(0, 2 * (l % 4), l // 4) | (EL(0, 2 * (l % 4) + 1, l // 4) << 16))
    rows.append(0)
smem = [EL(m, r, c) for m in range(4) for r in range(8) for c in range(8)]
# stmatrix .x2 of the registers (lane l, register j) = l * 16 + j * 4 + {0, 1}: memory row r of matrix j holds the
# values of the lanes 4r .. 4r + 3; .trans stores the transposed matrices
st = []
for j in range(2):
    for r in range(8):
        for c in range(8):
            l, h = 4 * r + c // 2, c % 2
            st.append(l * 16 + j * 4 + h)
stt = []
for j in range(2):
    for r in range(8):
        for c in range(8):
            l, h = 4 * c + r // 2, r % 2
            stt.append(l * 16 + j * 4 + h)
write("ldmatrix_stmatrix", r"""
.version 8.0
.target sm_90
.address_size 64
// ldmatrix: 4 (and 2, transposed) 8x8 matrices of b16 from shared memory, lanes 8m .. 8m + 7 giving the addresses of
// the rows of matrix m; movmatrix.trans transposes a fragment in registers; stmatrix stores 2 matrices from the
// fragments of the lanes (plain and .trans), rows addressed by lanes 0-15. Lane l holds in each register row l / 4,
// columns 2 (l % 4) and 2 (l % 4) + 1 of its matrix (the lower half the first).
// spec: PTX ISA 9.7.14.5.15 ldmatrix, 9.7.14.5.16 stmatrix, 9.7.14.5.17 movmatrix
.visible .entry lm(.param .u64 p_src, .param .u64 p_out, .param .u64 p_st, .param .u64 p_stt)
{
    .shared .align 16 .b16 sm[256];
    .shared .align 16 .b16 so[128];
    .shared .align 16 .b16 sot[128];
    .reg .b32 %l, %r0, %r1, %r2, %r3, %t0, %t1, %mv, %a, %v, %i, %z, %s0, %s1;
    .reg .u64 %src, %o, %pst, %pstt, %off, %g;
    .reg .pred %p;
    ld.param.u64 %src, [p_src];
    ld.param.u64 %o, [p_out];
    ld.param.u64 %pst, [p_st];
    ld.param.u64 %pstt, [p_stt];
    mov.u32 %l, %laneid;
    mov.u32 %i, %l;
CP:
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %src, %off;
    ld.global.b32 %v, [%g];
    mov.u32 %a, sm;
    mad.lo.u32 %a, %i, 4, %a;
    st.shared.b32 [%a], %v;
    add.u32 %i, %i, 32;
    setp.lt.u32 %p, %i, 128;
    @%p bra CP;
    bar.warp.sync 0xffffffff;
    // row address of lane l: matrix l / 8, row l % 8 (16 bytes per row)
    mov.u32 %a, sm;
    mad.lo.u32 %a, %l, 16, %a;
    ldmatrix.sync.aligned.m8n8.x4.shared.b16 {%r0, %r1, %r2, %r3}, [%a];
    ldmatrix.sync.aligned.m8n8.x2.trans.shared.b16 {%t0, %t1}, [%a];
    movmatrix.sync.aligned.m8n8.trans.b16 %mv, %r0;
    mul.wide.u32 %off, %l, 32;
    add.u64 %o, %o, %off;
    st.global.v4.b32 [%o], {%r0, %r1, %r2, %r3};
    mov.u32 %z, 0;
    st.global.v4.b32 [%o+16], {%t0, %t1, %mv, %z};
    // stmatrix: register j of lane l = (l * 16 + j * 4) | (l * 16 + j * 4 + 1) << 16
    shl.b32 %v, %l, 4;
    add.u32 %i, %v, 1;
    shl.b32 %i, %i, 16;
    or.b32 %s0, %v, %i;
    add.u32 %s1, %s0, 0x00040004;
    mov.u32 %a, so;
    and.b32 %i, %l, 15;
    mad.lo.u32 %a, %i, 16, %a;
    stmatrix.sync.aligned.m8n8.x2.shared.b16 [%a], {%s0, %s1};
    mov.u32 %a, sot;
    mad.lo.u32 %a, %i, 16, %a;
    stmatrix.sync.aligned.m8n8.x2.trans.shared.b16 [%a], {%s0, %s1};
    bar.warp.sync 0xffffffff;
    mov.u32 %i, %l;
CPO:
    mov.u32 %a, so;
    mad.lo.u32 %a, %i, 4, %a;
    ld.shared.b32 %v, [%a];
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %pst, %off;
    st.global.b32 [%g], %v;
    mov.u32 %a, sot;
    mad.lo.u32 %a, %i, 4, %a;
    ld.shared.b32 %v, [%a];
    add.u64 %g, %pstt, %off;
    st.global.b32 [%g], %v;
    add.u32 %i, %i, 32;
    setp.lt.u32 %p, %i, 64;
    @%p bra CPO;
    ret;
}

.buffer SRC .u16 = @@;
.buffer OUT .u32 [256];
.buffer ST .u16 [128];
.buffer STT .u16 [128];
.launch lm <<< 1, 32 >>> (SRC, OUT, ST, STT);
.expect OUT .u32 = @@;
.expect ST .u16 = @@;
.expect STT .u16 = @@;
""", lst(smem), lst(rows), lst(st), lst(stt))


# ------------------------------------------------------------------------------------------------ mma.sp
# 2:4 sparse A (PTX ISA 9.7.14.6): each row's chunk of 4 columns holds 2 non-zero elements at the positions p0 < p1;
# the fragment holds the non-zero values, the metadata nibble p0 | p1 << 2 of (row, chunk) is in lane
# 4g + ln at bit b of the metadata register: (ln, b) = (sel, 16rh + 4c) when one thread of the four holds a row
# group's metadata (K / 4 = 4 chunks), (2 sel + c / 4, 16rh + 4 (c % 4)) for 16-bit and (2 sel + rh, 4c) for 8-bit
# elements with 8 chunks, (2 (c / 8) + rh, 4 (c % 8)) with 16. Element i of lane l: u = i / 2, row g + 8 rh with
# rh = u % 2 (16-bit) or (u / 2) % 2 (8-bit), chunk q + 4 (u / 2) (16-bit) or 2q + u % 2 + 8 (u / 4) (8-bit).
def sp_nib_at(bits, rh, c, nc, sel):
    if nc == 4:
        return sel, 16 * rh + 4 * c
    if nc == 8 and bits >= 16:
        return 2 * sel + c // 4, 16 * rh + 4 * (c % 4)
    if nc == 8:
        return 2 * sel + rh, 4 * c
    return 2 * (c // 8) + rh, 4 * (c % 8)


def mma_sp_case(name, shape, dtype, atype, ctype, sel, rng, lo, hi, ordered=False):
    m, n, k = 16, 8, int(shape[shape.index("k") + 1:])
    bits = 16 if atype in ("f16", "bf16") else 8
    nc = k // 4
    pat = [[sorted(rng.sample(range(4), 2)) for _ in range(nc)] for _ in range(m)]
    A = [[0] * k for _ in range(m)]
    for r in range(m):
        for c in range(nc):
            for p in pat[r][c]:
                v = 0
                while v == 0:
                    v = rng.randint(lo, hi)
                A[r][4 * c + p] = v
    B = [[rng.randint(lo, hi) for _ in range(n)] for _ in range(k)]
    C = [[rng.randint(-8, 8) for _ in range(n)] for _ in range(m)]
    D = [[sum(A[i][t] * B[t][j] for t in range(k)) + C[i][j] for j in range(n)] for i in range(m)]
    nel = m * k // 64
    sub = "m16n8k%d" % k
    meta = [rng.getrandbits(32) for _ in range(32)]     # lanes that hold no metadata: noise
    holders = set()
    for l in range(32):
        g, q = l >> 2, l % 4
        for i in range(nel):
            u = i // 2
            rh = u % 2 if bits == 16 else (u // 2) % 2
            c = q + 4 * (u // 2) if bits == 16 else 2 * q + u % 2 + 8 * (u // 4)
            ln, b = sp_nib_at(bits, rh, c, nc, sel)
            holders.add((4 * g + ln, b))
    for l in set(h[0] for h in holders):
        meta[l] = 0
    for r in range(m):
        g, rh = r % 8, r // 8
        for c in range(nc):
            ln, b = sp_nib_at(bits, rh, c, nc, sel)
            meta[4 * g + ln] |= (pat[r][c][0] | pat[r][c][1] << 2) << b
    af, bf, cf, df = [], [], [], []
    for l in range(32):
        g, q = l >> 2, l % 4
        vals = []
        for i in range(nel):
            u = i // 2
            rh = u % 2 if bits == 16 else (u // 2) % 2
            c = q + 4 * (u // 2) if bits == 16 else 2 * q + u % 2 + 8 * (u // 4)
            r = g + 8 * rh
            vals.append(ENC[atype](A[r][4 * c + pat[r][c][i % 2]]))
        af += pack(vals, bits)
        bf += pack([ENC[atype](B[r][c]) for r, c in (posB(sub, bits, l, i)
                                                       for i in range(k * n // 32))], bits)
        cf += pack([ENC[ctype](C[r][c]) for r, c in (posC(16, l, i) for i in range(4))], 32 if ctype != "f16" else 16)
        df += pack([ENC[dtype](D[r][c]) for r, c in (posC(16, l, i) for i in range(4))], 32 if dtype != "f16" else 16)
    ra, rb, rc, rd = len(af) // 32, len(bf) // 32, len(cf) // 32, len(df) // 32
    regs = lambda p, c: "{" + ", ".join("%%%s%d" % (p, j) for j in range(c)) + "}"
    lds = lambda p, c, buf: "\n".join("    ld.global.b32 %%%s%d, [%%p%s+%d];" % (p, j, buf, 4 * j) for j in range(c))
    sp = "sp::ordered_metadata" if ordered else "sp"
    instr = "mma.%s.sync.aligned.%s.row.col.%s.%s.%s.%s" % (sp, shape, dtype, atype, atype, ctype)
    write(name, r"""
.version 8.5
.target sm_90
.address_size 64
// @@ with sparsity selector @@: A 2:4-sparse (16 x @@, two non-zero elements in each
// chunk of four columns of a row, at the positions p0 < p1 its metadata nibble p0 | p1 << 2 gives), B column-major, C
// and D in the fragment layouts; the lanes the selector does not name hold noise in their metadata register.
// spec: PTX ISA 9.7.14.6 mma.sp (9.7.14.6.1 sparse matrix storage, the metadata layouts), 9.7.14.5 fragments
.visible .entry k(.param .u64 a, .param .u64 b, .param .u64 c, .param .u64 e, .param .u64 d)
{
    .reg .b32 %a<@@>, %b<@@>, %c<@@>, %d<@@>, %e, %l;
    .reg .u64 %pa, %pb, %pc, %pe, %pd, %off;
    mov.u32 %l, %laneid;
    ld.param.u64 %pa, [a];
    ld.param.u64 %pb, [b];
    ld.param.u64 %pc, [c];
    ld.param.u64 %pe, [e];
    ld.param.u64 %pd, [d];
    mul.wide.u32 %off, %l, @@;
    add.u64 %pa, %pa, %off;
    mul.wide.u32 %off, %l, @@;
    add.u64 %pb, %pb, %off;
    mul.wide.u32 %off, %l, @@;
    add.u64 %pc, %pc, %off;
    add.u64 %pd, %pd, %off;
    mul.wide.u32 %off, %l, 4;
    add.u64 %pe, %pe, %off;
@@
@@
@@
    ld.global.b32 %e, [%pe];
    @@ @@, @@, @@, @@, %e, @@;
@@
    ret;
}

.buffer A .u32 = @@;
.buffer B .u32 = @@;
.buffer C .u32 = @@;
.buffer E .u32 = @@;
.buffer D .u32 [@@];
.launch k <<< 1, 32 >>> (A, B, C, E, D);
.expect D .u32 = @@;
""", instr, sel, k, ra, rb, rc, rd, 4 * ra, 4 * rb, 4 * rc, lds("a", ra, "a"), lds("b", rb, "b"), lds("c", rc, "c"),
          instr, regs("d", rd), regs("a", ra), regs("b", rb), regs("c", rc), sel,
          "\n".join("    st.global.b32 [%%pd+%d], %%d%d;" % (4 * j, j) for j in range(rd)),
          lst(af), lst(bf), lst(cf), lst(meta), len(df), lst(df))


mma_sp_case("mma_sp_m16n8k16_f16_sel2", "m16n8k16", "f32", "f16", "f32", 2, rng, -4, 4)
mma_sp_case("mma_sp_m16n8k32_f16_sel1", "m16n8k32", "f32", "f16", "f32", 1, rng, -4, 4)
mma_sp_case("mma_sp_m16n8k32_bf16_sel0", "m16n8k32", "f32", "bf16", "f32", 0, rng, -4, 4)
mma_sp_case("mma_sp_m16n8k32_f16_f16", "m16n8k32", "f16", "f16", "f16", 0, rng, -3, 3)
mma_sp_case("mma_sp_ordered_m16n8k32_f16", "m16n8k32", "f32", "f16", "f32", 1, rng, -4, 4, ordered=True)
mma_sp_case("mma_sp_m16n8k32_s8_sel1", "m16n8k32", "s32", "s8", "s32", 1, rng, -128, 127)
mma_sp_case("mma_sp_m16n8k64_s8", "m16n8k64", "s32", "s8", "s32", 0, rng, -128, 127)

# ------------------------------------------------------------------------------------------------ wmma f64
A = [[rng.randint(-50, 50) for _ in range(4)] for _ in range(8)]
B = [[rng.randint(-50, 50) for _ in range(8)] for _ in range(4)]
C = [[rng.randint(-99, 99) for _ in range(8)] for _ in range(8)]
D = [[sum(A[i][t] * B[t][j] for t in range(4)) + C[i][j] for j in range(8)] for i in range(8)]
write("wmma_m8n8k4_f64", r"""
.version 8.0
.target sm_80
.address_size 64
// wmma m8n8k4 in double precision: A (8 x 4) column-major, B (4 x 8) row-major, C and D row-major with a leading
// dimension of 10; D = A * B + C (.rn; small integers, exact).
// spec: PTX ISA 9.7.14.4 wmma.load, wmma.mma (.f64), wmma.store
.visible .entry wk(.param .u64 a, .param .u64 b, .param .u64 c, .param .u64 d)
{
    .reg .f64 %a, %b, %c<2>, %d<2>;
    .reg .u64 %pa, %pb, %pc, %pd;
    ld.param.u64 %pa, [a];
    ld.param.u64 %pb, [b];
    ld.param.u64 %pc, [c];
    ld.param.u64 %pd, [d];
    wmma.load.a.sync.aligned.col.m8n8k4.global.f64 {%a}, [%pa];
    wmma.load.b.sync.aligned.row.m8n8k4.global.f64 {%b}, [%pb];
    wmma.load.c.sync.aligned.row.m8n8k4.global.f64 {%c0, %c1}, [%pc], 10;
    wmma.mma.sync.aligned.col.row.m8n8k4.rn.f64.f64.f64.f64 {%d0, %d1}, {%a}, {%b}, {%c0, %c1};
    wmma.store.d.sync.aligned.row.m8n8k4.global.f64 [%pd], {%d0, %d1}, 10;
    ret;
}

.buffer A .f64 = @@;
.buffer B .f64 = @@;
.buffer C .f64 = @@;
.buffer D .f64 = @@;
.launch wk <<< 1, 32 >>> (A, B, C, D);
.expect D .f64 = @@;
""", lst([A[r][c] for c in range(4) for r in range(8)], "%d.0"), lst([B[r][c] for r in range(4) for c in range(8)], "%d.0"),
      lst(sum([C[r] + [0, 0] for r in range(8)], []), "%d.0"), lst([0.5] * 80, "%r"),
      lst(sum([D[r] + [0.5, 0.5] for r in range(8)], []), "%r"))


# ------------------------------------------------------------------------------------------------ wgmma
# Shared-memory matrix descriptors (PTX ISA 9.7.16.5.1): start address >> 4 in bits 0-13, leading-dimension byte
# offset >> 4 in 16-29, stride-dimension byte offset >> 4 in 32-45, swizzle mode in 62-63 (0 none, 1 128-byte).
# K-major canonical layouts, t = elements per 16 bytes: without swizzling element (mn, k) is at element offset
# (mn % 8) t + (mn / 8) SBO + k % t + (k / t) LBO (core matrices of 8 rows of 16 bytes); with the 128-byte swizzle
# (mn % 8) 8t + (mn / 8) SBO + k % t + (k / t) t, and the byte address a then has its bits 4-6 XORed with bits 7-9.
# The accumulator: element e of thread u (warp w = u / 32, lane l) is at row 16w + l / 4 + 8 ((e % 4) / 2), column
# 8 (e / 4) + 2 (l % 4) + e % 2.
def wg_image(M, K, w, swz, get, enc):
    t = 128 // w
    if swz:
        sbo = 1024
        size = (M + 7) // 8 * 1024
    else:
        lbo, sbo = 128, 128 * ((K + t - 1) // t)
        size = (M + 7) // 8 * sbo
    mem = bytearray(size)
    for mn in range(M):
        for k in range(K):
            if swz:
                eo = (mn % 8) * 8 * t + (mn // 8) * (sbo * 8 // w) + k % t + (k // t) * t
            else:
                eo = (mn % 8) * t + (mn // 8) * (sbo * 8 // w) + k % t + (k // t) * (lbo * 8 // w)
            a = eo * w // 8
            if swz:
                a ^= ((a >> 7) & 7) << 4
            v = enc(get(mn, k))
            mem[a:a + w // 8] = v.to_bytes(w // 8, "little")
    desc = (sbo >> 4) << 32 | ((1 << 62) if swz else ((lbo >> 4) << 16))
    if swz:
        desc |= 1 << 16
    return [int.from_bytes(mem[i:i + 4], "little") for i in range(0, size, 4)], desc


def wgmma_case(name, N, K, dt, at, swz_a, swz_b, a_regs=False, neg_a=False, scale_d=True, lo=-4, hi=4, dyn=False):
    w = {"f16": 16, "bf16": 16, "tf32": 32, "s8": 8, "u8": 8}[at]
    integer = at in ("s8", "u8")
    A = [[rng.randint(lo, hi) for _ in range(K)] for _ in range(64)]
    B = [[rng.randint(lo, hi) for _ in range(N)] for _ in range(K)]
    C = [[rng.randint(-8, 8) for _ in range(N)] for _ in range(64)]
    sa = -1 if neg_a else 1
    D = [[sa * sum(A[i][t] * B[t][j] for t in range(K)) + (C[i][j] if scale_d else 0) for j in range(N)]
         for i in range(64)]
    a_img, a_desc = wg_image(64, K, w, swz_a, lambda mn, k: A[mn][k], ENC[at])
    b_img, b_desc = wg_image(N, K, w, swz_b, lambda mn, k: B[k][mn], ENC[at])
    cenc = ENC["s32" if integer else dt]
    nd = N // 4 if dt == "f16" else N // 2
    cf, df, af = [], [], []
    sub = "m16n8k%d" % (256 // w)
    for u in range(128):
        wp, l = u // 32, u % 32
        pos = [(16 * wp + l // 4 + 8 * ((e % 4) // 2), 8 * (e // 4) + 2 * (l % 4) + e % 2) for e in range(N // 2)]
        eb = 16 if dt == "f16" else 32
        cf += pack([cenc(C[r][c]) for r, c in pos], eb)
        df += pack([cenc(D[r][c]) for r, c in pos], eb)
        if a_regs:
            af += pack([ENC[at](A[16 * wp + r][c]) for r, c in (posA(sub, w, l, i) for i in range(16 * K // 32))], w)
    na = len(af) // 128
    shape = "m64n%dk%d" % (N, K)
    regs = lambda p, c: "{" + ", ".join("%%%s%d" % (p, j) for j in range(c)) + "}"
    if integer:
        tail = "%sd"
    elif a_regs:
        tail = "%%sd, %d, 1, 0" % sa
    else:
        tail = "%%sd, %d, 1, 0, 0" % sa
    a_op = regs("a", na) if a_regs else "%da"
    instr = "wgmma.mma_async.sync.aligned.%s.%s.%s.%s %s, %s, %%db, %s;" % (
        shape, "s32" if integer else dt, at, at, regs("d", nd), a_op, tail)
    loads = "\n".join("    ld.global.b32 %%d%d, [%%pc+%d];" % (j, 4 * j) for j in range(nd))
    loads += "".join("\n    ld.global.b32 %%a%d, [%%pa+%d];" % (j, 4 * j) for j in range(na))
    stores = "\n".join("    st.global.b32 [%%pd+%d], %%d%d;" % (4 * j, j) for j in range(nd))
    na_decl = max(na, 1)
    write(name, r"""
.version 8.0
.target sm_90a
.address_size 64
// @@ on one warpgroup (128 threads): A @@, B (N x K) from shared memory through
// matrix descriptors (@@), the accumulator in each thread's registers
// (@@); scale-a @@. The tiles are copied to shared memory by all threads and made
// visible to the async proxy with fence.proxy.async before wgmma.fence / mma_async / commit_group / wait_group.
// spec: PTX ISA 9.7.16.5 (matrix descriptors, canonical layouts), 9.7.16.6 register fragments, 9.7.16.7 wgmma.*
@@.visible .entry wg(.param .u64 p_a, .param .u64 p_b, .param .u64 p_c, .param .u64 p_ar, .param .u64 p_d)
{
@@
    .reg .b32 %d<@@>, %a<@@>, %t, %i, %v, %s, %sa, %sb;
    .reg .b64 %da, %db, %x;
    .reg .u64 %ga, %gb, %pc, %pa, %pd, %off, %g;
    .reg .pred %p, %sd;
    ld.param.u64 %ga, [p_a];
    ld.param.u64 %gb, [p_b];
    ld.param.u64 %pc, [p_c];
    ld.param.u64 %pa, [p_ar];
    ld.param.u64 %pd, [p_d];
    mov.u32 %t, %tid.x;
@@
    mov.u32 %i, %t;
CPA:
    setp.ge.u32 %p, %i, @@;
    @%p bra CPB0;
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %ga, %off;
    ld.global.b32 %v, [%g];
    mad.lo.u32 %s, %i, 4, %sa;
    st.shared.b32 [%s], %v;
    add.u32 %i, %i, 128;
    bra CPA;
CPB0:
    mov.u32 %i, %t;
CPB:
    setp.ge.u32 %p, %i, @@;
    @%p bra GO;
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %gb, %off;
    ld.global.b32 %v, [%g];
    mad.lo.u32 %s, %i, 4, %sb;
    st.shared.b32 [%s], %v;
    add.u32 %i, %i, 128;
    bra CPB;
GO:
    fence.proxy.async.shared::cta;
    bar.sync 0;
    // descriptors: start address >> 4 in bits 0-13
    cvt.u64.u32 %da, %sa;
    shr.u64 %da, %da, 4;
    and.b64 %da, %da, 0x3FFF;
    mov.b64 %x, @@;
    or.b64 %da, %da, %x;
    cvt.u64.u32 %db, %sb;
    shr.u64 %db, %db, 4;
    and.b64 %db, %db, 0x3FFF;
    mov.b64 %x, @@;
    or.b64 %db, %db, %x;
    mul.wide.u32 %off, %t, @@;
    add.u64 %pc, %pc, %off;
    add.u64 %pd, %pd, %off;
    mul.wide.u32 %off, %t, @@;
    add.u64 %pa, %pa, %off;
@@
    setp.ne.u32 %sd, @@, 0;
    wgmma.fence.sync.aligned;
    @@
    wgmma.commit_group.sync.aligned;
    wgmma.wait_group.sync.aligned 0;
@@
    ret;
}

.buffer A .u32 = @@;
.buffer B .u32 = @@;
.buffer C .u32 = @@;
.buffer AR .u32 = @@;
.buffer D .u32 [@@];
.launch wg <<< 1, 128@@ >>> (A, B, C, AR, D);
.expect D .u32 = @@;
""", shape + "." + ("s32" if integer else dt) + "." + at,
          "(64 x K) from registers in the m16n8k%d fragment layout per warp" % (256 // w) if a_regs else "(64 x K, K-major)",
          ", ".join("%s %s" % (n, "128-byte swizzle" if z else "no swizzle") for n, z in (("A", swz_a), ("B", swz_b))
                    if not (n == "A" and a_regs)),
          "scale-d %s" % ("true: D = A B + C" if scale_d else "false: D = A B"), sa,
          ".extern .shared .align 1024 .b8 dsm[];\n" if dyn else "",
          "    // (the tiles are in the dynamic shared memory)" if dyn else
          "    .shared .align 1024 .b8 sa[%d];\n    .shared .align 1024 .b8 sb[%d];" % (len(a_img) * 4, len(b_img) * 4),
          nd, na_decl,
          ("    mov.u32 %%sa, dsm;\n    add.u32 %%sb, %%sa, %d;" % (len(a_img) * 4) if dyn else
           "    mov.u32 %sa, sa;\n    mov.u32 %sb, sb;"), len(a_img), len(b_img), "0x%X" % a_desc, "0x%X" % b_desc,
          4 * nd, 4 * na_decl, loads, 1 if scale_d else 0, instr, stores,
          lst(a_img), lst(b_img), lst(cf), lst(af or [0] * 128), len(df),
          ", %d" % (4 * (len(a_img) + len(b_img))) if dyn else "", lst(df))


wgmma_case("wgmma_m64n16k16_f16_noswz", 16, 16, "f32", "f16", False, False)
wgmma_case("wgmma_m64n8k16_f16_swz128_neg", 8, 16, "f32", "f16", True, True, neg_a=True, scale_d=False)
wgmma_case("wgmma_m64n16k16_bf16_rs", 16, 16, "f32", "bf16", False, True, a_regs=True)
wgmma_case("wgmma_m64n8k16_f16_f16acc", 8, 16, "f16", "f16", False, False, lo=-3, hi=3)
wgmma_case("wgmma_m64n8k8_tf32", 8, 8, "f32", "tf32", False, False, lo=-6, hi=6)
wgmma_case("wgmma_m64n8k32_s8", 8, 32, "s32", "s8", False, True, lo=-128, hi=127)
# the tiles in dynamic (extern) shared memory, at the 1024-byte aligned start and after A
wgmma_case("wgmma_m64n16k16_f16_dynamic_shared", 16, 16, "f32", "f16", True, False, dyn=True)

# ------------------------------------------------------------------------------------------------ extern_shared_offsets
# dynamic shared memory addressed at constant offsets from the variable (dsm+64, a mov'd address plus a constant):
# OUT[t] = t * 3 written at dsm + 4t + 256, read back through a generic address and as (address of dsm) + 256 + 4t
rows = []
for t in range(64):
    rows += [t * 3, t * 3 + 7, 0x1234]
write("extern_shared_offsets", r"""
.version 8.0
.target sm_80
.address_size 64
// the dynamic (extern) shared memory reached at constant offsets from its name ([dsm+256], [dsm+512]), through the
// shared address taken with mov plus a constant, and through cvta.shared (the generic address): every form names the
// same bytes of the launch's dynamic shared memory.
// spec: PTX ISA 5.1.5 (.shared), 6.4.1 (addresses as operands: var+imm), 9.7.9.17 cvta, 5.2 .extern
.extern .shared .align 16 .b32 dsm[];
.visible .entry k(.param .u64 out)
{
    .reg .b32 %t, %v, %a, %b, %w;
    .reg .u64 %o, %g, %off;
    .reg .pred %p;
    ld.param.u64 %o, [out];
    mov.u32 %t, %tid.x;
    mul.lo.u32 %v, %t, 3;
    mov.u32 %a, dsm;
    mad.lo.u32 %a, %t, 4, %a;
    st.shared.u32 [%a+256], %v;
    setp.eq.u32 %p, %t, 0;
    @%p st.shared.u32 [dsm+512], 0x1234;
    bar.sync 0;
    ld.shared.u32 %b, [%a+256];
    cvta.shared.u64 %g, dsm;
    mul.wide.u32 %off, %t, 4;
    add.u64 %g, %g, %off;
    ld.u32 %w, [%g+256];
    add.u32 %w, %w, 7;
    mul.wide.u32 %off, %t, 12;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %b;
    st.global.u32 [%o+4], %w;
    ld.shared.u32 %w, [dsm+512];
    st.global.u32 [%o+8], %w;
    ret;
}

.buffer OUT .u32 [192];
.launch k <<< 1, 64, 1024 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(rows))

# ------------------------------------------------------------------------------------------------ tcgen05
# Tensor memory: a cell is (lane, column), the address lane << 16 | column. Register i of thread t (PTX ISA 9.7.17.2.3,
# Figures 183-187; warp w reaches lanes 32w .. 32w + 31), relative to the address (l, c) given:
#   .32x32b    lane l + t, column c + i            .16x64b   lane l + t/4 + 8 (t%2), column c + 2i + (t/2)%2
#   .16x128b   lane l + t/4 + 8 (i%2), column c + 4 (i/2) + t%4
#   .16x256b   lane l + t/4 + 8 ((i%4)/2), column c + 8 (i/4) + 2 (t%4) + i%2
#   .16x32bx2  lane l + t%16, column c + i + (t/16) h (h the immediate half split-off)
# .pack::16b: register i holds the low halves of the cells of elements 2i and 2i + 1.
def tc_cell(shape, t, i, h=0):
    g = t // 4
    if shape == "32x32b":
        return t, i
    if shape == "16x64b":
        return g + 8 * (t % 2), 2 * i + (t // 2) % 2
    if shape == "16x128b":
        return g + 8 * (i % 2), 4 * (i // 2) + t % 4
    if shape == "16x256b":
        return g + 8 * ((i % 4) // 2), 8 * (i // 4) + 2 * (t % 4) + i % 2
    return t % 16, i + (t // 16) * h


V = lambda lane, col: lane * 256 + col
rows = []
for u in range(128):
    w, t = u // 32, u % 32
    for shape, col, n, h in (("16x64b", 0, 2, 0), ("16x128b", 4, 4, 0), ("16x256b", 8, 4, 0), ("16x32bx2", 24, 2, 4)):
        for i in range(n):
            l, c = tc_cell(shape, t, i, h)
            rows.append(V(32 * w + l, col + c))
    for i in range(2):
        rows.append((V(32 * w + t, 16 + 2 * i) & 0xFFFF) | (V(32 * w + t, 16 + 2 * i + 1) & 0xFFFF) << 16)
write("tcgen05_ld_st_shapes", r"""
.version 8.7
.target sm_100a
.address_size 64
// tensor memory: warp 0 allocates 64 columns (tcgen05.alloc writes the address to shared memory) and gives up its
// allocation permit; every warp stores lane * 256 + column into columns 0-31 of its 32 lanes with .32x32b.x32, waits
// (wait::st), and loads them back with .16x64b.x2 (column 0), .16x128b.x2 (column 4), .16x256b.x1 (column 8),
// .16x32bx2.x2 with a half split-off of 4 (column 24) and .32x32b.x2.pack::16b (column 16); OUT holds each thread's 14
// registers. The layouts are those of hand_src/batch10.py (tc_cell). Warp 0 frees the columns at the end.
// spec: PTX ISA 9.7.17.2.3 (data movement shapes), 9.7.17.7.1 alloc / dealloc / relinquish_alloc_permit,
// 9.7.17.8.3 tcgen05.ld, 9.7.17.8.4 tcgen05.st, 9.7.17.8.5 tcgen05.wait, 9.7.17.6 tcgen05.fence
.visible .entry k(.param .u64 out)
{
    .shared .align 16 .b32 taddr;
    .reg .b32 %t, %w, %u, %ta, %b, %v<32>, %x<14>;
    .reg .u64 %o, %off;
    .reg .pred %p;
    ld.param.u64 %o, [out];
    mov.u32 %u, %tid.x;
    shr.u32 %w, %u, 5;
    and.b32 %t, %u, 31;
    setp.eq.u32 %p, %w, 0;
    @!%p bra ALLOCATED;
    tcgen05.alloc.cta_group::1.sync.aligned.shared::cta.b32 [taddr], 64;
    tcgen05.relinquish_alloc_permit.cta_group::1.sync.aligned;
ALLOCATED:
    tcgen05.fence::before_thread_sync;
    bar.sync 0;
    tcgen05.fence::after_thread_sync;
    ld.shared.b32 %ta, [taddr];
    // this warp's lanes: address + (32w << 16)
    shl.b32 %b, %w, 21;
    add.u32 %ta, %ta, %b;
    // values (32w + t) * 256 + i
    shl.b32 %b, %u, 8;
@@
    tcgen05.st.sync.aligned.32x32b.x32.b32 [%ta], {@@};
    tcgen05.wait::st.sync.aligned;
    tcgen05.ld.sync.aligned.16x64b.x2.b32 {%x0, %x1}, [%ta];
    tcgen05.ld.sync.aligned.16x128b.x2.b32 {%x2, %x3, %x4, %x5}, [%ta+4];
    tcgen05.ld.sync.aligned.16x256b.x1.b32 {%x6, %x7, %x8, %x9}, [%ta+8];
    tcgen05.ld.sync.aligned.16x32bx2.x2.b32 {%x10, %x11}, [%ta+24], 4;
    tcgen05.ld.sync.aligned.32x32b.x2.pack::16b.b32 {%x12, %x13}, [%ta+16];
    tcgen05.wait::ld.sync.aligned;
    mul.wide.u32 %off, %u, 56;
    add.u64 %o, %o, %off;
@@
    tcgen05.fence::before_thread_sync;
    bar.sync 0;
    tcgen05.fence::after_thread_sync;
    @!%p bra DONE;
    ld.shared.b32 %ta, [taddr];
    tcgen05.dealloc.cta_group::1.sync.aligned.b32 %ta, 64;
DONE:
    ret;
}

.buffer OUT .u32 [1792];
.launch k <<< 1, 128 >>> (OUT);
.expect OUT .u32 = @@;
""", "\n".join("    add.u32 %%v%d, %%b, %d;" % (i, i) for i in range(32)), ", ".join("%%v%d" % i for i in range(32)),
      "\n".join("    st.global.b32 [%%o+%d], %%x%d;" % (4 * i, i) for i in range(14)), lst(rows))


def tcgen05_mma_case(name, kind, at, N, K, swz_a, neg_a=False, enable_d=True, lo=-4, hi=4):
    """tcgen05.mma.cta_group::1, M = 128: D (lane r = row r, columns 0 .. N - 1 of the allocation) = A B (+ D)"""
    M = 128
    w = {"f16": 16, "bf16": 16, "tf32": 32}[at]
    A = [[rng.randint(lo, hi) for _ in range(K)] for _ in range(M)]
    B = [[rng.randint(lo, hi) for _ in range(N)] for _ in range(K)]
    C = [[rng.randint(-8, 8) for _ in range(N)] for _ in range(M)]
    sa = -1 if neg_a else 1
    D = [[sa * sum(A[i][t] * B[t][j] for t in range(K)) + (C[i][j] if enable_d else 0) for j in range(N)]
         for i in range(M)]
    a_img, a_desc = wg_image(M, K, w, swz_a, lambda mn, k: A[mn][k], ENC[at])
    b_img, b_desc = wg_image(N, K, w, False, lambda mn, k: B[k][mn], ENC[at])
    # tcgen05 descriptors: bits 46-48 the fixed 0b001, swizzle code in 61-63 (2: 128 bytes, 0: none)
    a_desc = (a_desc & ~(3 << 62)) | (1 << 46) | ((2 << 61) if swz_a else 0)
    b_desc = (b_desc & ~(3 << 62)) | (1 << 46)
    # instruction descriptor: dtype f32 (bits 4-5 = 1), atype / btype (7-9, 10-12: f16 0, bf16 1; tf32 2),
    # negate A (13), K-major A and B (15, 16 = 0), N >> 3 (17-22), M >> 4 (24-28)
    code = {"f16": 0, "bf16": 1, "tf32": 2}[at]
    idesc = (1 << 4) | (code << 7) | (code << 10) | ((1 << 13) if neg_a else 0) | ((N >> 3) << 17) | ((M >> 4) << 24)
    cw = [f32(C[r][c]) for r in range(M) for c in range(N)]
    dw = [f32(D[r][c]) for r in range(M) for c in range(N)]
    vs = ", ".join("%%v%d" % i for i in range(N))
    write(name, r"""
.version 8.7
.target sm_100a
.address_size 64
// tcgen05.mma.cta_group::1.kind::@@, M = 128, N = @@, K = @@: A (K-major, @@) and B (K-major, no swizzle)
// from shared memory through tcgen05 matrix descriptors, D in tensor memory (lane r holds row r, columns 0 .. N - 1 of
// the allocation); the instruction descriptor @@ (@@negate A @@), enable-input-d @@. Each warp
// stores C into its 32 lanes (.32x32b), thread 0 issues the mma and tcgen05.commit, which arrives on an mbarrier the
// CTA waits on; every warp then loads its rows of D (.32x32b) and stores them row-major.
// spec: PTX ISA 9.7.17.3 (shared memory descriptors), 9.7.17.4.2 (instruction descriptor), 9.7.17.10.9 tcgen05.mma,
// 9.7.17.10.11 tcgen05.commit, 9.7.17.4.3 (data path layout D: M = 128, lane = row)
.visible .entry k(.param .u64 p_a, .param .u64 p_b, .param .u64 p_c, .param .u64 p_d)
{
    .shared .align 1024 .b8 sa[@@];
    .shared .align 1024 .b8 sb[@@];
    .shared .align 8 .b64 mbar;
    .shared .align 16 .b32 taddr;
    .reg .b32 %u, %w, %i, %v<@@>, %s, %ta, %b, %idesc;
    .reg .b64 %da, %db, %x, %st;
    .reg .u64 %ga, %gb, %pc, %pd, %off, %g;
    .reg .pred %p, %w0, %t0, %en;
    ld.param.u64 %ga, [p_a];
    ld.param.u64 %gb, [p_b];
    ld.param.u64 %pc, [p_c];
    ld.param.u64 %pd, [p_d];
    mov.u32 %u, %tid.x;
    shr.u32 %w, %u, 5;
    setp.eq.u32 %w0, %w, 0;
    setp.eq.u32 %t0, %u, 0;
    @!%w0 bra CP0;
    tcgen05.alloc.cta_group::1.sync.aligned.shared::cta.b32 [taddr], 32;
    tcgen05.relinquish_alloc_permit.cta_group::1.sync.aligned;
CP0:
    @%t0 mbarrier.init.shared::cta.b64 [mbar], 1;
    mov.u32 %i, %u;
CPA:
    setp.ge.u32 %p, %i, @@;
    @%p bra CPB0;
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %ga, %off;
    ld.global.b32 %s, [%g];
    mov.u32 %b, sa;
    mad.lo.u32 %b, %i, 4, %b;
    st.shared.b32 [%b], %s;
    add.u32 %i, %i, 128;
    bra CPA;
CPB0:
    mov.u32 %i, %u;
CPB:
    setp.ge.u32 %p, %i, @@;
    @%p bra GO;
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %gb, %off;
    ld.global.b32 %s, [%g];
    mov.u32 %b, sb;
    mad.lo.u32 %b, %i, 4, %b;
    st.shared.b32 [%b], %s;
    add.u32 %i, %i, 128;
    bra CPB;
GO:
    fence.proxy.async.shared::cta;
    tcgen05.fence::before_thread_sync;
    bar.sync 0;
    tcgen05.fence::after_thread_sync;
    ld.shared.b32 %ta, [taddr];
    // C row u into lane u (this warp's lanes: + (32w << 16))
    mul.wide.u32 %off, %u, @@;
    add.u64 %pc, %pc, %off;
    add.u64 %pd, %pd, %off;
@@
    shl.b32 %b, %w, 21;
    add.u32 %b, %ta, %b;
    tcgen05.st.sync.aligned.32x32b.x@@.b32 [%b], {@@};
    tcgen05.wait::st.sync.aligned;
    tcgen05.fence::before_thread_sync;
    bar.sync 0;
    tcgen05.fence::after_thread_sync;
    @!%t0 bra WAIT;
    mov.u32 %s, sa;
    cvt.u64.u32 %da, %s;
    shr.u64 %da, %da, 4;
    and.b64 %da, %da, 0x3FFF;
    mov.b64 %x, @@;
    or.b64 %da, %da, %x;
    mov.u32 %s, sb;
    cvt.u64.u32 %db, %s;
    shr.u64 %db, %db, 4;
    and.b64 %db, %db, 0x3FFF;
    mov.b64 %x, @@;
    or.b64 %db, %db, %x;
    mov.u32 %idesc, @@;
    setp.ne.u32 %en, @@, 0;
    tcgen05.mma.cta_group::1.kind::@@ [%ta], %da, %db, %idesc, %en;
    tcgen05.commit.cta_group::1.mbarrier::arrive::one.shared::cluster.b64 [mbar];
WAIT:
    mbarrier.try_wait.parity.shared::cta.b64 %p, [mbar], 0;
    @!%p bra WAIT;
    tcgen05.fence::after_thread_sync;
    tcgen05.ld.sync.aligned.32x32b.x@@.b32 {@@}, [%b];
    tcgen05.wait::ld.sync.aligned;
@@
    tcgen05.fence::before_thread_sync;
    bar.sync 0;
    @!%w0 bra DONE;
    tcgen05.dealloc.cta_group::1.sync.aligned.b32 %ta, 32;
DONE:
    ret;
}

.buffer A .u32 = @@;
.buffer B .u32 = @@;
.buffer C .u32 = @@;
.buffer D .u32 [@@];
.launch k <<< 1, 128 >>> (A, B, C, D);
.expect D .u32 = @@;
""", kind, N, K, "128-byte swizzle" if swz_a else "no swizzle", "0x%X" % idesc, "" if neg_a else "no ",
          "" if neg_a else "", "true: D = A B + C" if enable_d else "false: D = A B",
          len(a_img) * 4, len(b_img) * 4, N, len(a_img), len(b_img), 4 * N,
          "\n".join("    ld.global.b32 %%v%d, [%%pc+%d];" % (i, 4 * i) for i in range(N)), N, vs,
          "0x%X" % a_desc, "0x%X" % b_desc, "0x%X" % idesc, 1 if enable_d else 0, kind, N, vs,
          "\n".join("    st.global.b32 [%%pd+%d], %%v%d;" % (4 * i, i) for i in range(N)),
          lst(a_img), lst(b_img), lst(cw), len(dw), lst(dw))


tcgen05_mma_case("tcgen05_mma_f16", "f16", "f16", 16, 16, False)
tcgen05_mma_case("tcgen05_mma_bf16_swz128_neg", "f16", "bf16", 8, 16, True, neg_a=True, enable_d=False)
tcgen05_mma_case("tcgen05_mma_tf32", "tf32", "tf32", 16, 8, False, lo=-6, hi=6)

# ------------------------------------------------------------------------------------------------ tcgen05_cp_shift
# tcgen05.cp: row i of the shared tile (32-bit elements, K-major canonical layout of the descriptor) into lane l + i,
# words into columns c, c + 1, ...: .128x256b 128 rows of 8 words, .4x256b 4 rows of 8, .32x128b.warpx4 32 rows of 4
# words each written to lanes i, i + 32, i + 64, i + 96. tcgen05.shift.down: in the 32 lanes from l, the 256 bits
# (8 columns) of lane l + r move to lane l + r + 1 (r = 30 .. 0); lane l keeps its own.
T1 = [[(0x1000 * (i + 1) + w) for w in range(8)] for i in range(128)]
T2 = [[(0xA0000 + 0x100 * i + w) for w in range(4)] for i in range(32)]
T3 = [[(0xB0000 + 0x100 * i + w) for w in range(8)] for i in range(4)]
img1, d1 = wg_image(128, 8, 32, False, lambda mn, k: T1[mn][k], lambda x: x)
img2, d2 = wg_image(32, 4, 32, False, lambda mn, k: T2[mn][k], lambda x: x)
img3, d3 = wg_image(4, 8, 32, False, lambda mn, k: T3[mn][k], lambda x: x)
d1 |= 1 << 46
d2 |= 1 << 46
d3 |= 1 << 46
TM = [[0] * 20 for _ in range(128)]
for i in range(128):
    TM[i][0:8] = T1[i]
for i in range(32):
    for q in range(4):
        TM[i + 32 * q][8:12] = T2[i]
for i in range(4):
    TM[i][12:20] = T3[i]
for r in range(30, -1, -1):
    TM[32 + r + 1][0:8] = TM[32 + r][0:8]
out = [TM[u][c] for u in range(128) for c in range(20)]
write("tcgen05_cp_shift", r"""
.version 8.7
.target sm_100a
.address_size 64
// tcgen05.cp from shared memory into tensor memory through matrix descriptors (32-bit elements, K-major, no swizzle):
// .128x256b into columns 0-7 of lanes 0-127, .32x128b.warpx4 (32 rows to all four lane quarters) into columns 8-11,
// .4x256b into columns 12-19 of lanes 0-3, after the warps zeroed columns 0-31; tcgen05.commit to an mbarrier, then
// tcgen05.shift.down of lanes 32-63 (columns 0-7) and a second commit (after a bar.sync, so that no thread still
// waits on phase 0 when phase 1 completes). OUT is lanes 0-127, columns 0-19.
// spec: PTX ISA 9.7.17.9.1 tcgen05.cp, 9.7.17.9.2 tcgen05.shift, 9.7.17.10.11 tcgen05.commit, 9.7.17.3 descriptors
.visible .entry k(.param .u64 p1, .param .u64 p2, .param .u64 p3, .param .u64 out)
{
    .shared .align 1024 .b32 s1[@@];
    .shared .align 1024 .b32 s2[@@];
    .shared .align 1024 .b32 s3[@@];
    .shared .align 8 .b64 mbar;
    .shared .align 16 .b32 taddr;
    .reg .b32 %u, %w, %i, %s, %b, %c, %ta, %z, %v<20>;
    .reg .b64 %d, %x;
    .reg .u64 %g1, %g2, %g3, %o, %off, %g;
    .reg .pred %p, %w0, %t0;
    ld.param.u64 %g1, [p1];
    ld.param.u64 %g2, [p2];
    ld.param.u64 %g3, [p3];
    ld.param.u64 %o, [out];
    mov.u32 %u, %tid.x;
    shr.u32 %w, %u, 5;
    setp.eq.u32 %w0, %w, 0;
    setp.eq.u32 %t0, %u, 0;
    @!%w0 bra A0;
    tcgen05.alloc.cta_group::1.sync.aligned.shared::cta.b32 [taddr], 32;
    tcgen05.relinquish_alloc_permit.cta_group::1.sync.aligned;
A0:
    @%t0 mbarrier.init.shared::cta.b64 [mbar], 1;
    // the tiles to shared memory: word i of each
    mov.u32 %i, %u;
C1:
    setp.ge.u32 %p, %i, @@;
    @%p bra C2s;
    mul.wide.u32 %off, %i, 4;
    add.u64 %g, %g1, %off;
    ld.global.b32 %s, [%g];
    mov.u32 %b, s1;
    mad.lo.u32 %b, %i, 4, %b;
    st.shared.b32 [%b], %s;
    add.u32 %i, %i, 128;
    bra C1;
C2s:
    setp.ge.u32 %p, %u, @@;
    @%p bra C3s;
    mul.wide.u32 %off, %u, 4;
    add.u64 %g, %g2, %off;
    ld.global.b32 %s, [%g];
    mov.u32 %b, s2;
    mad.lo.u32 %b, %u, 4, %b;
    st.shared.b32 [%b], %s;
C3s:
    setp.ge.u32 %p, %u, @@;
    @%p bra GO;
    mul.wide.u32 %off, %u, 4;
    add.u64 %g, %g3, %off;
    ld.global.b32 %s, [%g];
    mov.u32 %b, s3;
    mad.lo.u32 %b, %u, 4, %b;
    st.shared.b32 [%b], %s;
GO:
    fence.proxy.async.shared::cta;
    tcgen05.fence::before_thread_sync;
    bar.sync 0;
    tcgen05.fence::after_thread_sync;
    ld.shared.b32 %ta, [taddr];
    shl.b32 %b, %w, 21;
    add.u32 %b, %ta, %b;
    mov.u32 %z, 0;
    tcgen05.st.sync.aligned.32x32b.x32.b32 [%b], {@@};
    tcgen05.wait::st.sync.aligned;
    tcgen05.fence::before_thread_sync;
    bar.sync 0;
    tcgen05.fence::after_thread_sync;
    @!%t0 bra W1;
@@
    tcgen05.commit.cta_group::1.mbarrier::arrive::one.shared::cluster.b64 [mbar];
W1:
    mbarrier.try_wait.parity.shared::cta.b64 %p, [mbar], 0;
    @!%p bra W1;
    // every thread has seen phase 0 complete before phase 1 can (a parity wait tells only the last two phases apart)
    bar.sync 0;
    tcgen05.fence::after_thread_sync;
    @!%t0 bra W2;
    add.u32 %s, %ta, 0x200000;
    tcgen05.shift.cta_group::1.down [%s];
    tcgen05.commit.cta_group::1.mbarrier::arrive::one.shared::cluster.b64 [mbar];
W2:
    mbarrier.try_wait.parity.shared::cta.b64 %p, [mbar], 1;
    @!%p bra W2;
    tcgen05.fence::after_thread_sync;
    tcgen05.ld.sync.aligned.32x32b.x16.b32 {@@}, [%b];
    tcgen05.ld.sync.aligned.32x32b.x4.b32 {%v16, %v17, %v18, %v19}, [%b+16];
    tcgen05.wait::ld.sync.aligned;
    mul.wide.u32 %off, %u, 80;
    add.u64 %o, %o, %off;
@@
    tcgen05.fence::before_thread_sync;
    bar.sync 0;
    @!%w0 bra DONE;
    tcgen05.dealloc.cta_group::1.sync.aligned.b32 %ta, 32;
DONE:
    ret;
}

.buffer T1 .u32 = @@;
.buffer T2 .u32 = @@;
.buffer T3 .u32 = @@;
.buffer OUT .u32 [2560];
.launch k <<< 1, 128 >>> (T1, T2, T3, OUT);
.expect OUT .u32 = @@;
""", len(img1), len(img2), len(img3), len(img1), len(img2), len(img3), ", ".join(["%z"] * 32),
      "\n".join(["    mov.u32 %%s, s%d;\n    cvt.u64.u32 %%d, %%s;\n    shr.u64 %%d, %%d, 4;\n    and.b64 %%d, %%d, 0x3FFF;\n"
                 "    mov.b64 %%x, 0x%X;\n    or.b64 %%d, %%d, %%x;\n    %s" % (n, dd, ins)
                 for n, dd, ins in ((1, d1, "tcgen05.cp.cta_group::1.128x256b [%ta], %d;"),
                                    (2, d2, "add.u32 %c, %ta, 8;\n    tcgen05.cp.cta_group::1.32x128b.warpx4 [%c], %d;"),
                                    (3, d3, "add.u32 %c, %ta, 12;\n    tcgen05.cp.cta_group::1.4x256b [%c], %d;"))]),
      ", ".join("%%v%d" % i for i in range(16)),
      "\n".join("    st.global.b32 [%%o+%d], %%v%d;" % (4 * i, i) for i in range(20)),
      lst(img1), lst(img2), lst(img3), lst(out))

if __name__ == "__main__":
    print("batch 10 written")
