"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 1: memory, control flow, calls, sregs).
The PTX below is written by hand; Python only computes the longer .expect lists from the PTX semantics."""
import os
import struct

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "cases", "hand")
HDR = ".version 8.0\n.target sm_80\n.address_size 64\n"


def lst(vals, fmt="0x%X", per=8):
    vals = [fmt % v for v in vals]
    return "{\n" + ",\n".join("    " + ", ".join(vals[i:i + per]) for i in range(0, len(vals), per)) + "\n}"


def f32(x):
    return struct.unpack("<I", struct.pack("<f", x))[0]


def write(name, text, *args):
    for a in args:
        assert "@@" in text, name
        text = text.replace("@@", str(a), 1)
    assert "@@" not in text, name
    with open(os.path.join(OUT, name + ".ptx"), "w") as f:
        f.write(text.lstrip("\n"))


# --------------------------------------------------------------------------------------------- sreg_grid3d
grid, block = (2, 3, 2), (4, 2, 3)
vals = []
for cz in range(grid[2]):
    for cy in range(grid[1]):
        for cx in range(grid[0]):
            for tz in range(block[2]):
                for ty in range(block[1]):
                    for tx in range(block[0]):
                        vals.append((cx, cy, cz, tx, ty, tz))
n = len(vals)
out = [0] * n
for (cx, cy, cz, tx, ty, tz) in vals:
    blk = (cz * grid[1] + cy) * grid[0] + cx
    t = (tz * block[1] + ty) * block[0] + tx
    idx = blk * 24 + t
    out[idx] = cx | cy << 4 | cz << 8 | tx << 12 | ty << 16 | tz << 20 | (t % 32) << 24
dims = [block[0], block[1], block[2], grid[0], grid[1], grid[2]]
write("sreg_grid3d", HDR + r"""
// %tid, %ntid, %ctaid, %nctaid in three dimensions and %laneid: every thread stores its coordinates at its linear
// index (block-major); thread 0 of block 0 also stores the six dimensions.
// spec: PTX ISA 10 Special Registers (%tid, %ntid, %ctaid, %nctaid, %laneid)
.visible .entry grid3d(.param .u64 p_out, .param .u64 p_dims)
{
    .reg .u32 %tx, %ty, %tz, %nx, %ny, %nz, %cx, %cy, %cz, %gx, %gy, %gz, %lane, %t, %b, %v, %w;
    .reg .u64 %p, %q;
    .reg .pred %first;
    mov.u32 %tx, %tid.x;
    mov.u32 %ty, %tid.y;
    mov.u32 %tz, %tid.z;
    mov.u32 %nx, %ntid.x;
    mov.u32 %ny, %ntid.y;
    mov.u32 %nz, %ntid.z;
    mov.u32 %cx, %ctaid.x;
    mov.u32 %cy, %ctaid.y;
    mov.u32 %cz, %ctaid.z;
    mov.u32 %gx, %nctaid.x;
    mov.u32 %gy, %nctaid.y;
    mov.u32 %gz, %nctaid.z;
    mov.u32 %lane, %laneid;
    // t = (tz * ny + ty) * nx + tx;  b = (cz * gy + cy) * gx + cx
    mad.lo.u32 %t, %tz, %ny, %ty;
    mad.lo.u32 %t, %t, %nx, %tx;
    mad.lo.u32 %b, %cz, %gy, %cy;
    mad.lo.u32 %b, %b, %gx, %cx;
    mul.lo.u32 %w, %nx, %ny;
    mul.lo.u32 %w, %w, %nz;
    mad.lo.u32 %b, %b, %w, %t;
    // v = cx | cy << 4 | cz << 8 | tx << 12 | ty << 16 | tz << 20 | lane << 24
    shl.b32 %v, %cy, 4;
    or.b32 %v, %v, %cx;
    shl.b32 %w, %cz, 8;
    or.b32 %v, %v, %w;
    shl.b32 %w, %tx, 12;
    or.b32 %v, %v, %w;
    shl.b32 %w, %ty, 16;
    or.b32 %v, %v, %w;
    shl.b32 %w, %tz, 20;
    or.b32 %v, %v, %w;
    shl.b32 %w, %lane, 24;
    or.b32 %v, %v, %w;
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %q, %b, 4;
    add.u64 %p, %p, %q;
    st.global.u32 [%p], %v;
    or.b32 %w, %t, %b;
    setp.eq.u32 %first, %w, 0;
    @!%first bra DONE;
    ld.param.u64 %p, [p_dims];
    cvta.to.global.u64 %p, %p;
    st.global.v4.u32 [%p], {%nx, %ny, %nz, %gx};
    st.global.v2.u32 [%p+16], {%gy, %gz};
DONE:
    ret;
}

.buffer OUT .u32 [@@];
.buffer DIMS .u32 [6];
.launch grid3d <<< (2, 3, 2), (4, 2, 3) >>> (OUT, DIMS);
.expect DIMS .u32 = @@;
.expect OUT .u32 = @@;
""", n, lst(dims, "%d"), lst(out))

# --------------------------------------------------------------------------------------------- global_vector
a = [(i * 2654435761) & 0xFFFFFFFF for i in range(64)]
out = []
for t in range(16):
    v = a[4 * t:4 * t + 4]
    out += [v[3], v[2], v[1], v[0]]
lo64 = []
for t in range(16):
    x = a[4 * t] | (a[4 * t + 1] << 32)
    y = a[4 * t + 2] | (a[4 * t + 3] << 32)
    lo64 += [(x + y) & (2 ** 64 - 1), (x ^ y)]
write("global_vector", HDR + r"""
// ld.global.v4.u32 / st.global.v4.u32 (reversed lanes), ld.global.v2.u64 / st.global.v2.u64 with an immediate offset.
// spec: PTX ISA 9.7.9.8 ld, 9.7.9.9 st (vector forms, [reg+imm] addresses), 6.4.2 Vectors
.visible .entry vec(.param .u64 p_a, .param .u64 p_out, .param .u64 p_out64)
{
    .reg .u32 %t, %x, %y, %z, %w;
    .reg .u64 %a, %o, %o64, %off, %p, %u, %v, %s, %e;
    mov.u32 %t, %tid.x;
    ld.param.u64 %a, [p_a];
    ld.param.u64 %o, [p_out];
    ld.param.u64 %o64, [p_out64];
    cvta.to.global.u64 %a, %a;
    cvta.to.global.u64 %o, %o;
    cvta.to.global.u64 %o64, %o64;
    mul.wide.u32 %off, %t, 16;
    add.u64 %p, %a, %off;
    ld.global.v4.u32 {%x, %y, %z, %w}, [%p];
    add.u64 %p, %o, %off;
    st.global.v4.u32 [%p], {%w, %z, %y, %x};
    add.u64 %p, %a, %off;
    ld.global.v2.u64 {%u, %v}, [%p+0];
    add.u64 %s, %u, %v;
    xor.b64 %e, %u, %v;
    add.u64 %p, %o64, %off;
    st.global.v2.u64 [%p+0], {%s, %e};
    ret;
}

.buffer A .u32 = @@;
.buffer OUT .u32 [64];
.buffer OUT64 .u64 [32];
.launch vec <<< 1, 16 >>> (A, OUT, OUT64);
.expect OUT .u32 = @@;
.expect OUT64 .u64 = @@;
""", lst(a), lst(out), lst(lo64))

# --------------------------------------------------------------------------------------------- shared_reverse
n = 256
a = [(i * 7 + 3) & 0xFFFF for i in range(n * 2)]
out = []
for b in range(2):
    blk = a[b * n:(b + 1) * n]
    out += blk[::-1]
write("shared_reverse", HDR + r"""
// a static .shared array: each thread stores its element, bar.sync, then reads the mirrored one (two blocks, each
// with its own copy of the shared array).
// spec: PTX ISA 5.1.5 Shared State Space, 9.7.13.1 bar.sync
.visible .entry rev(.param .u64 p_in, .param .u64 p_out)
{
    .shared .align 4 .u32 buf[256];
    .reg .u32 %t, %c, %g, %v, %m;
    .reg .u64 %p, %off, %s;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    mad.lo.u32 %g, %c, 256, %t;
    ld.param.u64 %p, [p_in];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %g, 4;
    add.u64 %p, %p, %off;
    ld.global.u32 %v, [%p];
    mov.u64 %s, buf;
    mul.wide.u32 %off, %t, 4;
    add.u64 %s, %s, %off;
    st.shared.u32 [%s], %v;
    bar.sync 0;
    sub.u32 %m, 255, %t;
    mov.u64 %s, buf;
    mul.wide.u32 %off, %m, 4;
    add.u64 %s, %s, %off;
    ld.shared.u32 %v, [%s];
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %g, 4;
    add.u64 %p, %p, %off;
    st.global.u32 [%p], %v;
    ret;
}

.buffer IN .u32 = @@;
.buffer OUT .u32 [512];
.launch rev <<< 2, 256 >>> (IN, OUT);
.expect OUT .u32 = @@;
""", lst(a), lst(out))

# --------------------------------------------------------------------------------------------- shared_dynamic_reduce
n = 128
blocks = 4
a = [((i * 37) % 1001) for i in range(n * blocks)]
sums = [sum(a[b * n:(b + 1) * n]) for b in range(blocks)]
write("shared_dynamic_reduce", HDR + r"""
// extern (dynamic) .shared memory sized at launch (128 words), a tree reduction with bar.sync per step and a loop
// whose trip count halves: one sum per block.
// spec: PTX ISA 5.1.5 Shared State Space (extern .shared arrays), 9.7.13.1 bar.sync
.extern .shared .align 16 .b8 dyn[];

.visible .entry reduce(.param .u64 p_in, .param .u64 p_out)
{
    .reg .u32 %t, %c, %g, %v, %w, %s;
    .reg .u64 %p, %off, %a, %b;
    .reg .pred %live, %more, %zero;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    mov.u32 %s, %ntid.x;
    mad.lo.u32 %g, %c, %s, %t;
    ld.param.u64 %p, [p_in];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %g, 4;
    add.u64 %p, %p, %off;
    ld.global.u32 %v, [%p];
    mov.u64 %a, dyn;
    mul.wide.u32 %off, %t, 4;
    add.u64 %a, %a, %off;
    st.shared.u32 [%a], %v;
    bar.sync 0;
    shr.u32 %s, %s, 1;
LOOP:
    setp.lt.u32 %live, %t, %s;
    @!%live bra SKIP;
    mul.wide.u32 %off, %s, 4;
    add.u64 %b, %a, %off;
    ld.shared.u32 %v, [%a];
    ld.shared.u32 %w, [%b];
    add.u32 %v, %v, %w;
    st.shared.u32 [%a], %v;
SKIP:
    bar.sync 0;
    shr.u32 %s, %s, 1;
    setp.ne.u32 %more, %s, 0;
    @%more bra LOOP;
    setp.eq.u32 %zero, %t, 0;
    @!%zero bra DONE;
    ld.shared.u32 %v, [dyn];
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %c, 4;
    add.u64 %p, %p, %off;
    st.global.u32 [%p], %v;
DONE:
    ret;
}

.buffer IN .u32 = @@;
.buffer OUT .u32 [4];
.launch reduce <<< 4, 128, 512 >>> (IN, OUT);
.expect OUT .u32 = @@;
""", lst(a, "%d"), lst(sums, "%d"))

# --------------------------------------------------------------------------------------------- local_array
out = []
for t in range(64):
    arr = [(t * 3 + i * i) & 0xFF for i in range(16)]
    # bubble passes: sort ascending
    arr.sort()
    k = t % 16
    out.append(arr[k] | (arr[15 - k] << 8) | (sum(arr) << 16))
write("local_array", HDR + r"""
// a .local array indexed with run-time values: each thread fills 16 words, sorts them with a nested loop
// (insertion sort), then reads two elements at thread-dependent positions.
// spec: PTX ISA 5.1.4 Local State Space, 9.7.9.8 ld / 9.7.9.9 st .local
.visible .entry localsort(.param .u64 p_out)
{
    .local .align 4 .u32 arr[16];
    .reg .u32 %t, %i, %j, %x, %y, %k, %r, %sum, %v;
    .reg .u64 %base, %pi, %pj, %off, %o;
    .reg .pred %p, %q, %r1;
    mov.u32 %t, %tid.x;
    mov.u64 %base, arr;
    mov.u32 %i, 0;
    mov.u32 %sum, 0;
FILL:
    mul.lo.u32 %x, %i, %i;
    mad.lo.u32 %x, %t, 3, %x;
    and.b32 %x, %x, 255;
    add.u32 %sum, %sum, %x;
    mul.wide.u32 %off, %i, 4;
    add.u64 %pi, %base, %off;
    st.local.u32 [%pi], %x;
    add.u32 %i, %i, 1;
    setp.lt.u32 %p, %i, 16;
    @%p bra FILL;
    // insertion sort: for i in 1..16: j = i; while j > 0 && a[j-1] > a[j]: swap, j--
    mov.u32 %i, 1;
OUTER:
    mov.u32 %j, %i;
INNER:
    setp.eq.u32 %q, %j, 0;
    @%q bra NEXT;
    mul.wide.u32 %off, %j, 4;
    add.u64 %pj, %base, %off;
    ld.local.u32 %y, [%pj];
    ld.local.u32 %x, [%pj+-4];
    setp.le.u32 %r1, %x, %y;
    @%r1 bra NEXT;
    st.local.u32 [%pj], %x;
    st.local.u32 [%pj+-4], %y;
    sub.u32 %j, %j, 1;
    bra INNER;
NEXT:
    add.u32 %i, %i, 1;
    setp.lt.u32 %p, %i, 16;
    @%p bra OUTER;
    rem.u32 %k, %t, 16;
    mul.wide.u32 %off, %k, 4;
    add.u64 %pi, %base, %off;
    ld.local.u32 %v, [%pi];
    sub.u32 %r, 15, %k;
    mul.wide.u32 %off, %r, 4;
    add.u64 %pi, %base, %off;
    ld.local.u32 %x, [%pi];
    shl.b32 %x, %x, 8;
    or.b32 %v, %v, %x;
    shl.b32 %x, %sum, 16;
    or.b32 %v, %v, %x;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %t, 4;
    add.u64 %o, %o, %off;
    st.global.u32 [%o], %v;
    ret;
}

.buffer OUT .u32 [64];
.launch localsort <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(out))

# --------------------------------------------------------------------------------------------- const_table
tab = [(i * 0x9E3779B9) & 0xFFFFFFFF for i in range(32)]
idx = [(i * 13 + 5) % 32 for i in range(96)]
out = [tab[i] ^ tab[(i + 1) % 32] for i in idx]
write("const_table", HDR + r"""
// a module-scope .const array with an initializer, read with run-time indices (ld.const), and a .global scalar
// with an initializer read with ld.global.
// spec: PTX ISA 5.1.3 Constant State Space, 5.4 Variables (initializers)
.const .align 4 .u32 tab[32] = @@;
.global .align 4 .u32 mask32 = 31;

.visible .entry lookup(.param .u64 p_idx, .param .u64 p_out)
{
    .reg .u32 %t, %i, %j, %m, %a, %b;
    .reg .u64 %p, %off, %c;
    mov.u32 %t, %tid.x;
    ld.param.u64 %p, [p_idx];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 4;
    add.u64 %p, %p, %off;
    ld.global.u32 %i, [%p];
    ld.global.u32 %m, [mask32];
    add.u32 %j, %i, 1;
    and.b32 %j, %j, %m;
    mov.u64 %c, tab;
    mul.wide.u32 %off, %i, 4;
    add.u64 %p, %c, %off;
    ld.const.u32 %a, [%p];
    mul.wide.u32 %off, %j, 4;
    add.u64 %p, %c, %off;
    ld.const.u32 %b, [%p];
    xor.b32 %a, %a, %b;
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 4;
    add.u64 %p, %p, %off;
    st.global.u32 [%p], %a;
    ret;
}

.buffer IDX .u32 = @@;
.buffer OUT .u32 [96];
.launch lookup <<< 1, 96 >>> (IDX, OUT);
.expect OUT .u32 = @@;
""", lst(tab).replace("\n", " "), lst(idx, "%d"), lst(out))

# --------------------------------------------------------------------------------------------- global_vars
write("global_vars", HDR + r"""
// module-scope .global variables with initializers, written by one kernel and read by the next (two launches of
// two kernels of one module); the host reads them back by name (cuModuleGetGlobal).
// spec: PTX ISA 5.1.1 Global State Space, 5.4 Variables
.global .align 8 .u64 counter = 1000;
.global .align 4 .u32 table[4] = {10, 20, 30, 40};
.global .align 4 .f32 scale = 0f40000000;

.visible .entry bump()
{
    .reg .u64 %c;
    .reg .u32 %t, %v;
    .reg .u64 %p, %off;
    .reg .f32 %f;
    .reg .pred %first;
    mov.u32 %t, %tid.x;
    setp.eq.u32 %first, %t, 0;
    @!%first bra TAB;
    ld.global.u64 %c, [counter];
    add.u64 %c, %c, 234;
    st.global.u64 [counter], %c;
    ld.global.f32 %f, [scale];
    mul.rn.f32 %f, %f, 0f3FC00000;
    st.global.f32 [scale], %f;
TAB:
    mov.u64 %p, table;
    mul.wide.u32 %off, %t, 4;
    add.u64 %p, %p, %off;
    ld.global.u32 %v, [%p];
    mad.lo.u32 %v, %v, 3, %t;
    st.global.u32 [%p], %v;
    ret;
}

.visible .entry gather(.param .u64 p_out)
{
    .reg .u64 %c, %p;
    .reg .u32 %a, %b;
    .reg .f32 %f;
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    ld.global.u64 %c, [counter];
    st.global.u64 [%p], %c;
    ld.global.u32 %a, [table];
    ld.global.u32 %b, [table+12];
    add.u32 %a, %a, %b;
    st.global.u32 [%p+8], %a;
    ld.global.f32 %f, [scale];
    st.global.f32 [%p+12], %f;
    ret;
}

.buffer OUT .u32 [4];
.launch bump <<< 1, 4 >>> ();
.launch gather <<< 1, 1 >>> (OUT);
.expect OUT .u32 = { 1234, 0, 153, 0f40400000 };
.expect counter .u64 = { 1234 };
.expect table .u32 = { 30, 61, 92, 123 };
.expect scale .f32 = { 3.0 };
""")

# --------------------------------------------------------------------------------------------- func_calls
out = []
for t in range(64):
    a, b = t * 3 + 1, 100 - t
    s = a + b
    d = (a - b) & 0xFFFFFFFF
    # helper: returns (s * d) & 0xffff, and writes s ^ d to the out param
    m = (s * d) & 0xFFFF
    x = s ^ d
    # recursive-free chain: fact-like loop in a function
    f = 1
    for k in range(1, (t % 8) + 1):
        f *= k
    out += [m, x, f, (a * 2 + b * 2) & 0xFFFFFFFF]
write("func_calls", HDR + r"""
// .func calls: two return values through .param, an array argument (.param .align 8 .b8 [16]) read and written
// by the callee, a function calling a function, and a loop in a callee.
// spec: PTX ISA 7.1 Function declarations and definitions, 9.7.12.3 call, 5.1.6 Parameter State Space
.func (.param .u32 r_mul, .param .u32 r_xor) combine(.param .u32 x, .param .u32 y)
{
    .reg .u32 %x, %y, %s, %d, %m, %e;
    ld.param.u32 %x, [x];
    ld.param.u32 %y, [y];
    add.u32 %s, %x, %y;
    sub.u32 %d, %x, %y;
    mul.lo.u32 %m, %s, %d;
    and.b32 %m, %m, 65535;
    xor.b32 %e, %s, %d;
    st.param.u32 [r_mul], %m;
    st.param.u32 [r_xor], %e;
    ret;
}

.func (.param .u32 r) fact(.param .u32 n)
{
    .reg .u32 %n, %k, %f;
    .reg .pred %p;
    ld.param.u32 %n, [n];
    mov.u32 %f, 1;
    mov.u32 %k, 1;
L:
    setp.gt.u32 %p, %k, %n;
    @%p bra E;
    mul.lo.u32 %f, %f, %k;
    add.u32 %k, %k, 1;
    bra L;
E:
    st.param.u32 [r], %f;
    ret;
}

.func (.param .u32 r) twice_sum(.param .align 8 .b8 pair[16])
{
    .reg .u32 %a, %b, %s;
    .reg .u64 %w;
    ld.param.u32 %a, [pair];
    ld.param.u32 %b, [pair+8];
    add.u32 %s, %a, %b;
    {
        .param .u32 arg;
        .param .u32 res;
        st.param.u32 [arg], %s;
        call (res), fact, (arg);
        ld.param.u32 %a, [res];
    }
    shl.b32 %s, %s, 1;
    st.param.u32 [r], %s;
    ret;
}

.visible .entry calls(.param .u64 p_out)
{
    .reg .u32 %t, %a, %b, %m, %x, %f, %s, %k;
    .reg .u64 %p, %off, %w;
    mov.u32 %t, %tid.x;
    mad.lo.u32 %a, %t, 3, 1;
    sub.u32 %b, 100, %t;
    {
        .param .u32 pa;
        .param .u32 pb;
        .param .u32 rm;
        .param .u32 rx;
        st.param.u32 [pa], %a;
        st.param.u32 [pb], %b;
        call (rm, rx), combine, (pa, pb);
        ld.param.u32 %m, [rm];
        ld.param.u32 %x, [rx];
    }
    and.b32 %k, %t, 7;
    {
        .param .u32 pn;
        .param .u32 rf;
        st.param.u32 [pn], %k;
        call (rf), fact, (pn);
        ld.param.u32 %f, [rf];
    }
    {
        .param .align 8 .b8 pair[16];
        .param .u32 rs;
        cvt.u64.u32 %w, %a;
        st.param.u64 [pair], %w;
        cvt.u64.u32 %w, %b;
        st.param.u64 [pair+8], %w;
        call (rs), twice_sum, (pair);
        ld.param.u32 %s, [rs];
    }
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 16;
    add.u64 %p, %p, %off;
    st.global.v4.u32 [%p], {%m, %x, %f, %s};
    ret;
}

.buffer OUT .u32 [256];
.launch calls <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(out))

# --------------------------------------------------------------------------------------------- collatz_divergent
def collatz(n):
    s = 0
    while n != 1:
        n = n // 2 if n % 2 == 0 else 3 * n + 1
        s += 1
    return s


out = [collatz(i + 1) for i in range(256)]
write("collatz_divergent", HDR + r"""
// a data-dependent loop with divergent trip counts and a divergent if / else inside (Collatz step counts of
// 1..256, one per thread, eight warps).
// spec: PTX ISA 9.7.12.1 bra, 9.7.1 integer instructions; 10 Special Registers
.visible .entry collatz(.param .u64 p_out)
{
    .reg .u32 %t, %n, %s, %b;
    .reg .u64 %p, %off;
    .reg .pred %one, %odd;
    mov.u32 %t, %tid.x;
    add.u32 %n, %t, 1;
    mov.u32 %s, 0;
LOOP:
    setp.eq.u32 %one, %n, 1;
    @%one bra DONE;
    and.b32 %b, %n, 1;
    setp.ne.u32 %odd, %b, 0;
    @%odd bra ODD;
    shr.u32 %n, %n, 1;
    bra NEXT;
ODD:
    mad.lo.u32 %n, %n, 3, 1;
NEXT:
    add.u32 %s, %s, 1;
    bra LOOP;
DONE:
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 4;
    add.u64 %p, %p, %off;
    st.global.u32 [%p], %s;
    ret;
}

.buffer OUT .u32 [256];
.launch collatz <<< 1, 256 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(out, "%d"))

# --------------------------------------------------------------------------------------------- predication
out = []
for t in range(64):
    a = t * 5 % 17
    b = t % 7
    r = 0
    if a > b:
        r += 100
    if not (a > b):
        r += 1000
    if a == b or t % 2 == 0:
        r += 7
    r2 = a if (a & 1) else b
    q = (a < b) != (t > 31)
    out += [r, r2, 1 if q else 0]
write("predication", HDR + r"""
// guarded instructions (@p, @!p), predicate logic (or.pred, xor.pred, not.pred), setp with two destinations
// p|q, selp on a predicate, and a predicate stored through selp.
// spec: PTX ISA 9.3 Predicated Execution, 9.7.7.2 setp, 9.7.7.3 selp, 9.7.9.1 and / or / xor / not on .pred
.visible .entry pred(.param .u64 p_out)
{
    .reg .u32 %t, %a, %b, %r, %r2, %m, %e, %qv;
    .reg .u64 %p, %off;
    .reg .pred %gt, %le, %eq, %even, %any, %odd, %lt, %hi, %q;
    mov.u32 %t, %tid.x;
    mul.lo.u32 %a, %t, 5;
    rem.u32 %a, %a, 17;
    rem.u32 %b, %t, 7;
    mov.u32 %r, 0;
    setp.gt.u32 %gt|%le, %a, %b;
    @%gt add.u32 %r, %r, 100;
    @%le add.u32 %r, %r, 1000;
    setp.eq.u32 %eq, %a, %b;
    and.b32 %e, %t, 1;
    setp.eq.u32 %even, %e, 0;
    or.pred %any, %eq, %even;
    @%any add.u32 %r, %r, 7;
    and.b32 %m, %a, 1;
    setp.ne.u32 %odd, %m, 0;
    selp.u32 %r2, %a, %b, %odd;
    setp.lt.u32 %lt, %a, %b;
    setp.gt.u32 %hi, %t, 31;
    xor.pred %q, %lt, %hi;
    not.pred %q, %q;
    not.pred %q, %q;
    selp.u32 %qv, 1, 0, %q;
    ld.param.u64 %p, [p_out];
    cvta.to.global.u64 %p, %p;
    mul.wide.u32 %off, %t, 12;
    add.u64 %p, %p, %off;
    st.global.u32 [%p], %r;
    st.global.u32 [%p+4], %r2;
    st.global.u32 [%p+8], %qv;
    ret;
}

.buffer OUT .u32 [192];
.launch pred <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst(out, "%d"))
print("batch 1 written")
