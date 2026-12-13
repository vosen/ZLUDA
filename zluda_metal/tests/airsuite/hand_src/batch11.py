"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 11: textures, samplers and surfaces (tex, tld4, txq,
istypep, suld, sust, sured, suq), tensor copies through tensor maps (cp.async.bulk.tensor, tensormap.replace,
tensormap.cp_fenceproxy), multimem and clusterlaunchcontrol).
The PTX is written by hand; Python computes the .expect lists, following the ISA's definitions as PTX-formalization's
model reads them where the ISA leaves a detail to the texture unit (texel filtering weights in 1/256 steps, the
border colour 0):
  - unnormalized coordinates address texel floor(x) (nearest) or the texels floor(x - 0.5), + 1 with the weight
    frac(x - 0.5) rounded to a multiple of 1/256 (linear); normalized coordinates are multiplied by the size first;
  - address modes: wrap (i mod n), clamp (to [0, n - 1]), border (outside: all channels 0), mirror; wrap and mirror
    with unnormalized coordinates clamp;
  - a texture's missing channels read 0, except the fourth (alpha), 1; read-normalized integers are v / max.
Descriptors are the harness's: .texture NAME .TYPE BUF .dims { w, h, d } .attrs { channels, filter (0 nearest,
1 linear), address mode (0 wrap, 1 clamp, 2 border, 3 mirror), normalized coordinates, read normalized };
.sampler NAME .attrs { filter, address mode, normalized (0: force unnormalized) }; .surface NAME .TYPE BUF .dims {..}
.attrs { layers, format, channels, ... }."""
import os
import struct
from fractions import Fraction as F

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


def f32(x):
    return struct.unpack("<I", struct.pack("<f", x))[0]


def f32r(q):
    """the binary32 bits of the rational q, rounded to nearest even (normal range)"""
    q = F(q)
    if q == 0:
        return 0
    s = 0x80000000 if q < 0 else 0
    q = abs(q)
    e = q.numerator.bit_length() - q.denominator.bit_length()
    if F(2) ** e > q:
        e -= 1
    m = q / F(2) ** e * (1 << 23)
    n = m.numerator // m.denominator
    r = m - n
    if r > F(1, 2) or (r == F(1, 2) and n & 1):
        n += 1
    if n == 1 << 24:
        n, e = 1 << 23, e + 1
    return s | ((e + 127) << 23) | (n - (1 << 23))


# ------------------------------------------------------------------------------------------------ the texture model
def floor(q):
    return q.numerator // q.denominator


def adidx(am, i, n):
    if am == 0:
        return i % n
    if am == 3:
        m = i % (2 * n)
        return m if m < n else 2 * n - m - 1
    if am == 2:
        return i if 0 <= i < n else -1
    return min(max(i, 0), n - 1)


def sample(tex, x, y, filt, am, norm):
    """tex: dict(w, h, ch, get(i, j) -> list of channel values); the four channels as rationals"""
    w, h = tex["w"], tex["h"]
    if not norm and am in (0, 3):
        am = 1
    px = x * w if norm else x
    py = y * h if norm else y

    def texel(i, j):
        if i < 0 or j < 0:
            return [F(0)] * 4
        c = tex["get"](i, j)
        return [F(c[k]) if k < len(c) else F(1 if k == 3 else 0) for k in range(4)]
    if filt == 0:
        return texel(adidx(am, floor(px), w), adidx(am, floor(py), h))
    bx, by = px - F(1, 2), py - F(1, 2)
    i0, j0 = floor(bx), floor(by)
    wx = F(floor((bx - i0) * 256 + F(1, 2)), 256)
    wy = F(floor((by - j0) * 256 + F(1, 2)), 256)
    I0, I1, J0, J1 = adidx(am, i0, w), adidx(am, i0 + 1, w), adidx(am, j0, h), adidx(am, j0 + 1, h)
    lerp = lambda a, b, t: [(1 - t) * p + t * q for p, q in zip(a, b)]
    return lerp(lerp(texel(I0, J0), texel(I1, J0), wx), lerp(texel(I0, J1), texel(I1, J1), wx), wy)


# ------------------------------------------------------------------------------------------------ tex_2d_modes
G = [[i + 10 * j for i in range(4)] for j in range(4)]     # texel (i, j) = i + 10 j, one f32 channel
T = dict(w=4, h=4, get=lambda i, j: [G[j][i]])
COORDS = [(F(0), F(0)), (F(1, 2), F(1, 2)), (F(5, 4), F(9, 4)), (F(3, 1), F(3, 2)), (F(-3, 2), F(5, 1)),
          (F(4, 1), F(-1, 4)), (F(15, 8), F(23, 8)), (F(7, 2), F(7, 2)), (F(33, 16), F(1, 1)), (F(-1, 8), F(17, 4)),
          (F(1, 3), F(2, 3)), (F(11, 4), F(0)), (F(2), F(2)), (F(9, 2), F(1, 2)), (F(-9, 4), F(-9, 4)),
          (F(5, 2), F(13, 4))]
# normalized coordinates: x / 4 (same texels as the unnormalized ones for nearest / linear clamp)
MODES = [("TN", 0, 1, 0), ("TL", 1, 1, 0), ("TB", 0, 2, 0), ("TBL", 1, 2, 0), ("TW", 0, 0, 1), ("TWL", 1, 0, 1),
         ("TM", 0, 3, 1), ("TML", 1, 3, 1)]
rows = []
for x, y in COORDS:
    xf, yf = (F(struct.unpack("<f", struct.pack("<f", float(v)))[0]) for v in (x, y))
    for name, filt, am, norm in MODES:
        cx, cy = (xf / 4, yf / 4) if norm else (xf, yf)
        rows += [f32r(v) for v in sample(T, cx, cy, filt, am, norm)]
    # the sampler SL (linear, clamp, force unnormalized) over the wrap / nearest / normalized texture TW
    rows += [f32r(v) for v in sample(T, xf, yf, 1, 1, 0)]
coords = []
for x, y in COORDS:
    coords += [f32(float(x)), f32(float(y))]
texdirs = "\n".join(".texture %s .f32 IMG .dims { 4, 4, 1 } .attrs { 1, %d, %d, %d, 0 };" % (n, f, a, nm)
                    for n, f, a, nm in MODES)
tex_calls = []
for k, (n, f, a, nm) in enumerate(MODES):
    tex_calls.append("    ld.param.u64 %%h, [t%d];\n    tex.2d.v4.f32.f32 {%%r0, %%r1, %%r2, %%r3}, [%%h, {%%%s, %%%s}];\n"
                     "    st.global.v4.f32 [%%o+%d], {%%r0, %%r1, %%r2, %%r3};" % (k, "nx" if nm else "x", "ny" if nm else "y",
                                                                                   16 * k))
write("tex_2d_modes", r"""
.version 8.0
.target sm_80
.address_size 64
// tex.2d.v4.f32.f32 on a 4 x 4 one-channel f32 texture (texel (i, j) = i + 10 j) through eight texture objects over the
// same texels: nearest / linear filtering with the clamp, border (unnormalized coordinates), wrap and mirror (normalized
// coordinates: x / 4) address modes, and in independent mode with a sampler (linear, clamp, unnormalized) over the
// nearest / wrap / normalized texture: the sampler's filter, address mode and coordinate normalization apply. Sixteen
// coordinates per launch, inside, on texel centres and edges, and outside the texture. Missing channels read 0 and alpha
// 1; outside a border texture every channel is 0.
// spec: PTX ISA 9.7.10.3 tex (unified and independent modes), 5.3 texture sampler and surface types (filter modes,
// address modes, normalized coordinates)
.visible .entry k(.param .u64 t0, .param .u64 t1, .param .u64 t2, .param .u64 t3, .param .u64 t4, .param .u64 t5,
                  .param .u64 t6, .param .u64 t7, .param .u64 smp, .param .u64 coords, .param .u64 out)
{
    .reg .f32 %x, %y, %nx, %ny, %r<4>;
    .reg .b32 %t;
    .reg .u64 %h, %s, %c, %o, %off;
    mov.u32 %t, %tid.x;
    ld.param.u64 %c, [coords];
    ld.param.u64 %o, [out];
    mul.wide.u32 %off, %t, 8;
    add.u64 %c, %c, %off;
    ld.global.v2.f32 {%x, %y}, [%c];
    mul.f32 %nx, %x, 0f3E800000;
    mul.f32 %ny, %y, 0f3E800000;
    mul.wide.u32 %off, %t, 144;
    add.u64 %o, %o, %off;
@@
    ld.param.u64 %h, [t4];
    ld.param.u64 %s, [smp];
    tex.2d.v4.f32.f32 {%r0, %r1, %r2, %r3}, [%h, %s, {%x, %y}];
    st.global.v4.f32 [%o+128], {%r0, %r1, %r2, %r3};
    ret;
}

.buffer IMG .f32 = @@;
@@
.sampler SL .attrs { 1, 1, 0 };
.buffer COORDS .u32 = @@;
.buffer OUT .u32 [@@];
.launch k <<< 1, 16 >>> (TN, TL, TB, TBL, TW, TWL, TM, TML, SL, COORDS, OUT);
.expect OUT .u32 = @@;
""", "\n".join(tex_calls), lst([v for r in G for v in r], "%d.0"), texdirs, lst(coords), len(rows), lst(rows))

# ------------------------------------------------------------------------------------------------ tex_formats_gather
# RGBA u8 texture, 4 x 2, read normalized (v / 255), normalized coordinates, wrap, nearest; tld4 gathers channel r or a
# of the four texels of the bilinear footprint in the order (i0, j1), (i1, j1), (i1, j0), (i0, j0); an s32 1-D texture
# read with integer coordinates (tex.1d.v4.s32.s32: a texel fetch, clamped).
U8 = [[[(i * 37 + j * 91 + c * 53 + 11) & 0xFF for c in range(4)] for i in range(4)] for j in range(2)]
TU = dict(w=4, h=2, get=lambda i, j: [F(v, 255) for v in U8[j][i]])
S32 = [(-1) ** i * (i * 1000003 + 7) for i in range(6)]
XY = [(F(1, 8), F(1, 4)), (F(5, 8), F(3, 4)), (F(-1, 8), F(1, 2)), (F(9, 8), F(5, 4)), (F(3, 8), F(0)), (F(7, 8), F(7, 8)),
      (F(1, 2), F(1, 2)), (F(-5, 8), F(-1, 4))]
IX = [0, 3, 5, -4, 9, 2, 1, 6]
rows = []
for (x, y), ix in zip(XY, IX):
    rows += [f32r(v) for v in sample(TU, x, y, 0, 0, 1)]
    px, py = x * 4 - F(1, 2), y * 2 - F(1, 2)
    i0, j0 = floor(px), floor(py)
    I0, I1, J0, J1 = i0 % 4, (i0 + 1) % 4, j0 % 2, (j0 + 1) % 2
    for c in (0, 3):
        rows += [f32r(F(U8[jj][ii][c], 255)) for ii, jj in ((I0, J1), (I1, J1), (I1, J0), (I0, J0))]
    v = S32[min(max(ix, 0), 5)]
    rows += [v & M32, 0, 0, 1]
xy = []
for x, y in XY:
    xy += [f32(float(x)), f32(float(y))]
write("tex_formats_gather", r"""
.version 8.0
.target sm_80
.address_size 64
// texture formats and gathers: an RGBA u8 texture (4 x 2, read normalized: channel values v / 255, normalized
// coordinates, wrap, nearest) read with tex.2d.v4.f32.f32; tld4.r and tld4.a (the r / a channel of the four texels of
// the bilinear footprint, in the order (i0, j1), (i1, j1), (i1, j0), (i0, j0)); an s32 one-channel 1-D texture of 6
// texels read with integer coordinates (tex.1d.v4.s32.s32, a texel fetch, clamp: missing channels 0, alpha 1).
// spec: PTX ISA 9.7.10.3 tex, 9.7.10.4 tld4, 5.3 (channel formats, normalized reads, address modes)
.visible .entry k(.param .u64 tu, .param .u64 ts, .param .u64 coords, .param .u64 ix, .param .u64 out)
{
    .reg .f32 %x, %y, %r<16>;
    .reg .b32 %t, %i, %s<4>;
    .reg .u64 %h, %c, %o, %off, %p;
    mov.u32 %t, %tid.x;
    ld.param.u64 %c, [coords];
    ld.param.u64 %p, [ix];
    ld.param.u64 %o, [out];
    mul.wide.u32 %off, %t, 8;
    add.u64 %c, %c, %off;
    ld.global.v2.f32 {%x, %y}, [%c];
    mul.wide.u32 %off, %t, 4;
    add.u64 %p, %p, %off;
    ld.global.s32 %i, [%p];
    mul.wide.u32 %off, %t, 64;
    add.u64 %o, %o, %off;
    ld.param.u64 %h, [tu];
    tex.2d.v4.f32.f32 {%r0, %r1, %r2, %r3}, [%h, {%x, %y}];
    tld4.r.2d.v4.f32.f32 {%r4, %r5, %r6, %r7}, [%h, {%x, %y}];
    tld4.a.2d.v4.f32.f32 {%r8, %r9, %r10, %r11}, [%h, {%x, %y}];
    ld.param.u64 %h, [ts];
    tex.1d.v4.s32.s32 {%s0, %s1, %s2, %s3}, [%h, {%i}];
    st.global.v4.f32 [%o], {%r0, %r1, %r2, %r3};
    st.global.v4.f32 [%o+16], {%r4, %r5, %r6, %r7};
    st.global.v4.f32 [%o+32], {%r8, %r9, %r10, %r11};
    st.global.v4.b32 [%o+48], {%s0, %s1, %s2, %s3};
    ret;
}

.buffer IMG .u8 = @@;
.buffer IMS .s32 = @@;
.texture TU .u8 IMG .dims { 4, 2, 1 } .attrs { 4, 0, 0, 1, 1 };
.texture TS .s32 IMS .dims { 6, 1, 1 } .attrs { 1, 0, 1, 0, 0 };
.buffer COORDS .u32 = @@;
.buffer IX .s32 = @@;
.buffer OUT .u32 [@@];
.launch k <<< 1, 8 >>> (TU, TS, COORDS, IX, OUT);
.expect OUT .u32 = @@;
""", lst([U8[j][i][c] for j in range(2) for i in range(4) for c in range(4)], "%d"), lst(S32, "%d"), lst(xy),
      lst(IX, "%d"), len(rows), lst(rows))

# ------------------------------------------------------------------------------------------------ txq_istypep
# txq of textures (width, height, depth, normalized_coords, filter_mode, addr_mode_0: wrap 0, mirror 1, clamp_ogl 2,
# clamp_to_edge 3, clamp_to_border 4; array_size 0 for a texture that is not an array, num_mipmap_levels 0 for one
# without mipmaps) and samplers (filter_mode, addr_mode_0, force_unnormalized_coords); suq of a surface (width,
# height, depth); istypep of each handle as .texref / .samplerref / .surfref.
AM = {0: 0, 1: 3, 2: 4, 3: 1}
TQ = [("TA", (5, 3, 1), (1, 1, 2, 1, 0)), ("TB", (7, 2, 4), (2, 0, 3, 0, 0))]
want = []
for n, ds, at in TQ:
    want += [ds[0], ds[1], ds[2], at[3], at[1], AM[at[2]], 0, 0]
want += [1, AM[0], 1]               # sampler SM .attrs { 1 (linear), 0 (wrap), 0 (force unnormalized) }
want += [6, 3, 2]                   # suq of SF
for h in range(4):                  # TA, SM, SF, a plain global address
    want += [int(h == 0), int(h == 1), int(h == 2)]
write("txq_istypep", r"""
.version 8.0
.target sm_80
.address_size 64
// txq on two textures (width, height, depth, normalized_coords, filter_mode, addr_mode_0 as the enum { wrap, mirror,
// clamp_ogl, clamp_to_edge, clamp_to_border }, array_size and num_mipmap_levels: 0, neither is an array or mipmapped)
// and on a sampler (filter_mode, addr_mode_0, force_unnormalized_coords); suq on a surface (width, height, depth);
// istypep .texref / .samplerref / .surfref of a texture, a sampler, a surface and an ordinary global address.
// spec: PTX ISA 9.7.10.5 txq, 9.7.11.4 suq, 9.7.10.6 istypep
.visible .entry k(.param .u64 ta, .param .u64 tb, .param .u64 sm, .param .u64 sf, .param .u64 out)
{
    .reg .b32 %v;
    .reg .u64 %h, %o;
    .reg .pred %p;
    ld.param.u64 %o, [out];
@@
    ret;
}

.buffer IA .f32 [15];
.buffer IB .u8 [224];
.buffer IS .u32 [36];
.texture TA .f32 IA .dims { 5, 3, 1 } .attrs { 1, 1, 2, 1, 0 };
.texture TB .u16 IB .dims { 7, 2, 4 } .attrs { 2, 0, 3, 0, 0 };
.sampler SM .attrs { 1, 0, 0 };
.surface SF .u32 IS .dims { 6, 3, 2 } .attrs { 1 };
.buffer OUT .u32 [@@];
.launch k <<< 1, 1 >>> (TA, TB, SM, SF, OUT);
.expect OUT .u32 = @@;
""", "\n".join(
    ["    ld.param.u64 %%h, [%s];\n" % p + "\n".join("    txq.%s.b32 %%v, [%%h];\n    st.global.u32 [%%o+%d], %%v;" % (q, 4 * (8 * k + j))
                                                     for j, q in enumerate(("width", "height", "depth", "normalized_coords",
                                                                            "filter_mode", "addr_mode_0", "array_size",
                                                                            "num_mipmap_levels")))
     for k, p in enumerate(("ta", "tb"))] +
    ["    ld.param.u64 %h, [sm];\n" + "\n".join("    txq.%s.b32 %%v, [%%h];\n    st.global.u32 [%%o+%d], %%v;" % (q, 4 * (16 + j))
                                                for j, q in enumerate(("filter_mode", "addr_mode_0", "force_unnormalized_coords")))] +
    ["    ld.param.u64 %h, [sf];\n" + "\n".join("    suq.%s.b32 %%v, [%%h];\n    st.global.u32 [%%o+%d], %%v;" % (q, 4 * (19 + j))
                                                for j, q in enumerate(("width", "height", "depth")))] +
    ["    %s\n" % ("ld.param.u64 %%h, [%s];" % p if p else "mov.u64 %h, %o;") +
     "\n".join("    istypep.%s %%p, %%h;\n    selp.u32 %%v, 1, 0, %%p;\n    st.global.u32 [%%o+%d], %%v;" % (q, 4 * (22 + 3 * k + j))
               for j, q in enumerate(("texref", "samplerref", "surfref")))
     for k, p in enumerate(("ta", "sm", "sf", None))]), len(want), lst(want, "%d"))

# ------------------------------------------------------------------------------------------------ surfaces
# .b accesses take x in bytes; out of range, .clamp clamps the coordinates (x to [0, width * texel bytes - access
# bytes]), .zero reads 0 and drops stores, .trap traps. sust.p converts to the surface's format (here RGBA unorm8:
# round(clamp(x, 0, 1) * 255), to nearest even) and takes x in texels.
W, H = 8, 4
S1 = [[0] * W for _ in range(H)]
for t in range(16):
    S1[t // 4][2 * (t % 4)] = t * 3
    S1[t // 4][2 * (t % 4) + 1] = t * 5 + 1
S2 = [100, 200, 300, 400]
S3 = [5, -3]
SP = [0] * 64
rows = []
for t in range(64):
    tp = (t + 5) % 16
    rows += [tp * 3, tp * 5 + 1]
    xb, y = t * 4 - 40, t % 7 - 2
    rows.append(S1[min(max(y, 0), H - 1)][min(max(xb, 0), 4 * W - 4) // 4])
    rows.append(S1[1][xb // 4] if 0 <= xb <= 4 * W - 4 else 0)
    S2[t % 4] += t
    S3[t % 2] = min(S3[t % 2], (t * 7) % 23 - 11)


def unorm8(bits):
    v = F(struct.unpack("<f", struct.pack("<I", bits))[0])
    v = min(max(v, F(0)), F(1)) * 255
    n = floor(v)
    r = v - n
    return n + (1 if r > F(1, 2) or (r == F(1, 2) and n & 1) else 0)


for t in range(16):
    vals = [f32(t / 15.0), f32(-0.5), f32(1.5), f32(0.25 + t / 64.0)]
    SP[4 * t:4 * t + 4] = [unorm8(b) for b in vals]
write("surface_ops", r"""
.version 8.0
.target sm_80
.address_size 64
// surfaces: sust.b.2d.v2.b32 fills an 8 x 4 u32 surface (thread t < 16: texels 2 (t % 4), + 1 of row t / 4, x in
// bytes), suld.b.2d.v2.b32 reads pairs back after bar.sync; suld.b .clamp at coordinates outside the surface (clamped
// to its edge), suld.b .zero there (0) and sust.b .zero there (dropped); sured.b.add.u32 and sured.b.min.s32 from every
// thread into a few texels; sust.p.2d.v4.b32 of f32 values into an RGBA unorm8 surface (x in texels; the values
// clamped to [0, 1], scaled by 255 and rounded to nearest even).
// spec: PTX ISA 9.7.11.1 suld, 9.7.11.2 sust, 9.7.11.3 sured, 5.3 surfaces (formats, out-of-range modes)
.visible .entry k(.param .u64 s1, .param .u64 s2, .param .u64 s3, .param .u64 sp, .param .u64 out)
{
    .reg .b32 %t, %q, %x, %y, %a, %b, %v;
    .reg .f32 %f<4>, %ft;
    .reg .u64 %h, %o, %off;
    .reg .pred %lo;
    mov.u32 %t, %tid.x;
    ld.param.u64 %o, [out];
    mul.wide.u32 %off, %t, 16;
    add.u64 %o, %o, %off;
    ld.param.u64 %h, [s1];
    setp.lt.u32 %lo, %t, 16;
    and.b32 %q, %t, 3;
    shl.b32 %x, %q, 3;
    shr.u32 %y, %t, 2;
    mul.lo.u32 %a, %t, 3;
    mad.lo.u32 %b, %t, 5, 1;
    @%lo sust.b.2d.v2.b32.trap [%h, {%x, %y}], {%a, %b};
    bar.sync 0;
    add.u32 %q, %t, 5;
    and.b32 %q, %q, 15;
    and.b32 %x, %q, 3;
    shl.b32 %x, %x, 3;
    shr.u32 %y, %q, 2;
    suld.b.2d.v2.b32.trap {%a, %b}, [%h, {%x, %y}];
    st.global.v2.u32 [%o], {%a, %b};
    // outside: x = 4t - 40 bytes, y = t % 7 - 2
    mad.lo.u32 %x, %t, 4, -40;
    rem.u32 %y, %t, 7;
    sub.s32 %y, %y, 2;
    suld.b.2d.b32.clamp {%v}, [%h, {%x, %y}];
    st.global.u32 [%o+8], %v;
    mov.u32 %y, 1;
    suld.b.2d.b32.zero {%v}, [%h, {%x, %y}];
    st.global.u32 [%o+12], %v;
    mov.u32 %x, 100;
    mov.u32 %v, 999;
    bar.sync 0;
    sust.b.2d.b32.zero [%h, {%x, %y}], {%v};
    // reductions: texel t % 4 of S2 += t, texel t % 2 of S3 = min(., (7t) % 23 - 11)
    ld.param.u64 %h, [s2];
    and.b32 %x, %t, 3;
    shl.b32 %x, %x, 2;
    mov.u32 %y, 0;
    sured.b.add.2d.u32.trap [%h, {%x, %y}], %t;
    ld.param.u64 %h, [s3];
    and.b32 %x, %t, 1;
    shl.b32 %x, %x, 2;
    mul.lo.u32 %v, %t, 7;
    rem.u32 %v, %v, 23;
    sub.s32 %v, %v, 11;
    sured.b.min.2d.s32.trap [%h, {%x, %y}], %v;
    // formatted store: texel (t % 4, t / 4) of SP = (t / 15, -0.5, 1.5, 0.25 + t / 64)
    @!%lo bra DONE;
    ld.param.u64 %h, [sp];
    cvt.rn.f32.u32 %ft, %t;
    div.rn.f32 %f0, %ft, 0f41700000;
    mov.f32 %f1, 0fBF000000;
    mov.f32 %f2, 0f3FC00000;
    fma.rn.f32 %f3, %ft, 0f3C800000, 0f3E800000;
    mov.b32 %a, %f0;
    mov.b32 %b, %f1;
    mov.b32 %v, %f2;
    mov.b32 %q, %f3;
    and.b32 %x, %t, 3;
    shr.u32 %y, %t, 2;
    sust.p.2d.v4.b32.trap [%h, {%x, %y}], {%a, %b, %v, %q};
DONE:
    ret;
}

.buffer IMG1 .u32 [32];
.buffer IMG2 .u32 = { 100, 200, 300, 400 };
.buffer IMG3 .s32 = { 5, -3 };
.buffer IMGP .u8 [64];
.surface S1 .u32 IMG1 .dims { 8, 4, 1 } .attrs { 1 };
.surface S2 .u32 IMG2 .dims { 4, 1, 1 } .attrs { 1 };
.surface S3 .s32 IMG3 .dims { 2, 1, 1 } .attrs { 1 };
.surface SP .u32 IMGP .dims { 4, 4, 1 } .attrs { 1, 0, 4 };
.buffer OUT .u32 [256];
.launch k <<< 1, 64 >>> (S1, S2, S3, SP, OUT);
.expect OUT .u32 = @@;
.expect IMG1 .u32 = @@;
.expect IMG2 .u32 = @@;
.expect IMG3 .s32 = @@;
.expect IMGP .u8 = @@;
""", lst(rows), lst([v for r in S1 for v in r]), lst(S2, "%d"), lst(S3, "%d"), lst(SP, "%d"))

# ------------------------------------------------------------------------------------------------ tensor_tile_copies
# Tile mode (PTX ISA 5.5 tensors, 9.7.9.25.5.2 cp.async.bulk.tensor): the box of box[0] x box[1] elements at the
# coordinates (x, y) is copied to shared memory row-major (x fastest); elements outside the tensor read 0 (fill mode
# none) and are not written by stores; the transaction count of a load is the box's bytes, out-of-bound elements
# included.
GX, GY = 10, 7
Gv = [[1000 * y + x for x in range(GX)] for y in range(GY)]
GB = [[2000 + 3 * x + 50 * y for x in range(GX)] for y in range(GY)]    # the buffer the replaced address names


def box(src, x0, y0, bw, bh):
    return [src[y][x] if 0 <= x < GX and 0 <= y < GY else 0 for y in range(y0, y0 + bh) for x in range(x0, x0 + bw)]


B1, B2, B3 = box(Gv, 0, 0, 4, 3), box(Gv, 8, 5, 4, 3), box(Gv, -2, -1, 4, 3)
B4 = box(GB, 5, 3, 2, 3)               # through the map with global_address -> GB and box_dim[0] -> 2
B5 = box(Gv, 6, 0, 4, 3)               # through the copy made by tensormap.cp_fenceproxy
Dv = [[-1] * GX for _ in range(GY)]
for r in range(3):
    for c in range(4):
        Dv[2 + r][3 + c] = B1[4 * r + c]
for r in range(3):
    for c in range(4):
        if 8 + c < GX and 6 + r < GY:
            Dv[6 + r][8 + c] = B2[4 * r + c]
Rv = [[y * 10 + x for x in range(GX)] for y in range(GY)]
for r in range(3):
    for c in range(4):
        Rv[1 + r][1 + c] += 1 + 4 * r + c
ld = lambda dst, tm, x, y: ("    cp.async.bulk.tensor.2d.shared::cluster.global.tile.mbarrier::complete_tx::bytes [%s], [%s, {%d, %d}], [mbar];"
                            % (dst, tm, x, y))
write("tensor_tile_copies", r"""
.version 8.6
.target sm_90a
.address_size 64
// tensor copies through tensor maps (2-D f32 tensor 10 x 7, row pitch 40 bytes, box 4 x 3, no swizzle): three tile
// loads to shared memory completing on an mbarrier (expect_tx 144 bytes: at (0, 0), and at (8, 5) and (-2, -1), partly
// outside the tensor, whose outside elements read 0); a tile store of the first box at (3, 2) and of the second at
// (8, 6) (only its elements inside the tensor are written); a reduce-add of 1 .. 12 into a u32 tensor at (1, 1);
// tensormap.replace of a map's global address and box_dim[0] (2) in global memory, made visible to the tensor proxy
// with fence.proxy.tensormap::generic, then a load through it; and a map copied from shared memory to global memory
// with tensormap.cp_fenceproxy (all 32 threads), then a load through the copy. The second group of loads completes the
// mbarrier's phase 1 (after a bar.sync: every thread has seen phase 0 complete).
// spec: PTX ISA 5.5 (tensors, tile mode, bounding box, out-of-bound access), 9.7.9.25.5.2 cp.async.bulk.tensor,
// 9.7.9.25.5.3 cp.reduce.async.bulk.tensor, 9.7.9.26 tensormap.replace, 9.7.13.15.x tensormap.cp_fenceproxy,
// 9.7.13.4 fence.proxy.tensormap::generic, 9.7.13.15 mbarrier (expect_tx, complete_tx)
.visible .entry k(.param .u64 p_tg, .param .u64 p_td, .param .u64 p_tr, .param .u64 p_t4, .param .u64 p_gt,
                  .param .u64 p_gb, .param .u64 p_out)
{
    .shared .align 128 .b8 b1[48];
    .shared .align 128 .b8 b2[48];
    .shared .align 128 .b8 b3[48];
    .shared .align 128 .b8 b4[24];
    .shared .align 128 .b8 b5[48];
    .shared .align 128 .b8 bu[48];
    .shared .align 128 .b8 tms[128];
    .shared .align 8 .b64 mbar;
    .reg .b32 %t, %v, %a, %q, %w;
    .reg .b64 %x, %st;
    .reg .u64 %tg, %td, %tr, %t4, %gt, %gb, %o, %off, %g;
    .reg .pred %p, %t0;
    ld.param.u64 %tg, [p_tg];
    ld.param.u64 %td, [p_td];
    ld.param.u64 %tr, [p_tr];
    ld.param.u64 %t4, [p_t4];
    ld.param.u64 %gt, [p_gt];
    ld.param.u64 %gb, [p_gb];
    ld.param.u64 %o, [p_out];
    mov.u32 %t, %tid.x;
    setp.eq.u32 %t0, %t, 0;
    // u32 values 1 .. 12 for the reduction; the tensor map of TG into shared memory (16 threads, 8 bytes each)
    setp.lt.u32 %p, %t, 12;
    add.u32 %v, %t, 1;
    mov.u32 %a, bu;
    mad.lo.u32 %a, %t, 4, %a;
    @%p st.shared.u32 [%a], %v;
    setp.lt.u32 %p, %t, 16;
    mul.wide.u32 %off, %t, 8;
    add.u64 %g, %tg, %off;
    @%p ld.global.b64 %x, [%g];
    mov.u32 %a, tms;
    mad.lo.u32 %a, %t, 8, %a;
    @%p st.shared.b64 [%a], %x;
    @%t0 mbarrier.init.shared::cta.b64 [mbar], 1;
    fence.proxy.async.shared::cta;
    bar.sync 0;
    @!%t0 bra W0;
    mbarrier.arrive.expect_tx.shared::cta.b64 %st, [mbar], 144;
@@
@@
@@
W0:
    mbarrier.try_wait.parity.shared::cta.b64 %p, [mbar], 0;
    @!%p bra W0;
    bar.sync 0;
    // the map copied to global memory by the whole warp
    tensormap.cp_fenceproxy.global.shared::cta.tensormap::generic.release.gpu.sync.aligned [%gt], [tms], 128;
    @!%t0 bra W1;
    cp.async.bulk.tensor.2d.global.shared::cta.tile.bulk_group [%td, {3, 2}], [b1];
    cp.async.bulk.tensor.2d.global.shared::cta.tile.bulk_group [%td, {8, 6}], [b2];
    cp.reduce.async.bulk.tensor.2d.global.shared::cta.add.tile.bulk_group [%tr, {1, 1}], [bu];
    cp.async.bulk.commit_group;
    cp.async.bulk.wait_group 0;
    tensormap.replace.tile.global_address.global.b1024.b64 [%t4], %gb;
    tensormap.replace.tile.box_dim.global.b1024.b32 [%t4], 0, 2;
    fence.proxy.tensormap::generic.release.gpu;
    fence.proxy.tensormap::generic.acquire.gpu [%t4], 128;
    fence.proxy.tensormap::generic.acquire.gpu [%gt], 128;
    mbarrier.arrive.expect_tx.shared::cta.b64 %st, [mbar], 72;
@@
@@
W1:
    mbarrier.try_wait.parity.shared::cta.b64 %p, [mbar], 1;
    @!%p bra W1;
    // the shared boxes to OUT: 54 words (b1, b2, b3: 12 each, b4: 6, b5: 12); thread t copies words t and t + 32
    mov.u32 %v, %t;
CP:
    setp.ge.u32 %p, %v, 54;
    @%p bra DONE;
    setp.lt.u32 %p, %v, 36;
    @%p bra FIRST3;
    setp.lt.u32 %p, %v, 42;
    @%p bra B4W;
    sub.u32 %a, %v, 42;
    mov.u32 %t, b5;
    bra RD;
B4W:
    sub.u32 %a, %v, 36;
    mov.u32 %t, b4;
    bra RD;
FIRST3:
    rem.u32 %a, %v, 12;
    div.u32 %q, %v, 12;
    mov.u32 %t, b1;
    mov.u32 %w, b2;
    setp.eq.u32 %p, %q, 1;
    selp.u32 %t, %w, %t, %p;
    mov.u32 %w, b3;
    setp.eq.u32 %p, %q, 2;
    selp.u32 %t, %w, %t, %p;
RD:
    mad.lo.u32 %a, %a, 4, %t;
    ld.shared.b32 %a, [%a];
    mul.wide.u32 %off, %v, 4;
    add.u64 %g, %o, %off;
    st.global.b32 [%g], %a;
    add.u32 %v, %v, 32;
    mov.u32 %t, %tid.x;
    bra CP;
DONE:
    ret;
}

.buffer G .f32 = @@;
.buffer GB .f32 = @@;
.buffer D .f32 = @@;
.buffer R .u32 = @@;
.buffer GT .u64 [16];
.tensormap TG .f32 G .dims { 10, 7 } .strides { 40 } .box { 4, 3 } .swizzle 0;
.tensormap TD .f32 D .dims { 10, 7 } .strides { 40 } .box { 4, 3 } .swizzle 0;
.tensormap TR .u32 R .dims { 10, 7 } .strides { 40 } .box { 4, 3 } .swizzle 0;
.tensormap T4 .f32 G .dims { 10, 7 } .strides { 40 } .box { 4, 3 } .swizzle 0;
.buffer OUT .f32 [54];
.launch k <<< 1, 32 >>> (TG, TD, TR, T4, GT, GB, OUT);
.expect OUT .f32 = @@;
.expect D .f32 = @@;
.expect R .u32 = @@;
""", ld("b1", "%tg", 0, 0), ld("b2", "%tg", 8, 5), ld("b3", "%tg", -2, -1), ld("b4", "%t4", 5, 3), ld("b5", "%gt", 6, 0),
      lst([v for r in Gv for v in r], "%d.0"), lst([v for r in GB for v in r], "%d.0"),
      lst([-1] * (GX * GY), "%d.0"), lst([y * 10 + x for y in range(GY) for x in range(GX)], "%d"),
      lst(B1 + B2 + B3 + B4 + B5, "%d.0"), lst([v for r in Dv for v in r], "%d.0"), lst([v for r in Rv for v in r], "%d"))


# ------------------------------------------------------------------------------------------------ multimem
def f16b(x):
    return struct.unpack("<H", struct.pack("<e", x))[0]


def bf16b(x):
    b = f32(x)
    assert b & 0xFFFF == 0, x
    return b >> 16


def fp8b(x, eb, mb):
    """an exactly representable value in the 8-bit format with eb exponent / mb mantissa bits (normal range)"""
    if x == 0:
        return 0
    sg = 0x80 if x < 0 else 0
    q = F(abs(x))
    e = 0
    while q >= 2:
        q, e = q / 2, e + 1
    while q < 1:
        q, e = q * 2, e - 1
    m = (q - 1) * (1 << mb)
    assert m.denominator == 1, x
    return sg | ((e + (1 << (eb - 1)) - 1) << mb) | int(m)


def e4m3(x):
    return fp8b(x, 4, 3)


def e5m2(x):
    return fp8b(x, 5, 2)


MMB = [bytearray(256) for _ in range(3)]


def put(off, fmt, vals):
    for i in range(3):
        struct.pack_into(fmt, MMB[i], off, *vals[i])


S32 = lambda v: v & M32
put(0, "<I", [(0xFFFFFFF0,), (0x20,), (5,)])
put(4, "<I", [(S32(-5),), (3,), (7,)])
put(8, "<I", [(S32(-5),), (S32(-9),), (S32(-1),)])
put(12, "<I", [(0xF0F0FF00,), (0x0FF0F0F0,), (0xFFFF0000,)])
U64 = [0xFFFFFFFF00000000, 0x0000000100000007, 0x123456789]
put(16, "<Q", [(v,) for v in U64])
S64 = [-(1 << 40), 5, -3]
put(24, "<q", [(v,) for v in S64])
F4 = [[1.5, 2.25, -0.75, 100.0], [0.25, -4.0, 0.5, 0.125], [8.0, 1.0, 0.0625, -50.0]]
put(32, "<4f", F4)
H2 = [[1.0, 3.0], [-2.5, 4.0], [0.5, -1.0]]
put(48, "<2e", H2)
B2 = [[1.5, -2.0], [2.5, 0.5], [3.0, 0.25]]
put(52, "<2H", [[bf16b(x) for x in r] for r in B2])
H8 = [[1, 2, 3, 4, 0.5, -1, 1024, -8], [0.25, 2, -3, 4, 0.5, 6, 2, 0.125], [1, 0.5, 0.75, -16, 0.25, -5, 2, 8]]
put(64, "<8e", H8)
BM8 = [[1, -2, 3, -4, 0.5, -1, 1024, -8], [0.25, -3, -3, 4, 0.5, 6, 2, -0.125], [-1, 0.5, 0.75, -16, 0.25, -5, 2, -8]]
put(80, "<8H", [[bf16b(x) for x in r] for r in BM8])
D3 = [2.5, 0.25, 1.0]
put(96, "<d", [(v,) for v in D3])
Q4 = [[1.0, 0.5, -1.0, 4.0], [2.0, 0.25, 2.0, 4.0], [0.5, 0.25, 0.5, 8.0]]
put(104, "<4B", [[e4m3(x) for x in r] for r in Q4])
P4 = [[1.0, 0.5, 3.0, 8.0], [1.0, 0.5, -1.0, 4.0], [2.0, 0.5, -0.5, 4.0]]
put(108, "<4B", [[e5m2(x) for x in r] for r in P4])
put(112, "<f", [(1.25,), (-0.5,), (32.0,)])
# st / red targets: start values
put(176, "<I", [(100,), (200,), (300,)])
put(180, "<f", [(1.0,), (2.0,), (-3.0,)])
put(184, "<4e", [[1, 2, 3, 4], [0.5, 0.5, 0.5, 0.5], [-1, -2, -3, -4]])
put(192, "<I", [(S32(-3),), (9,), (S32(-20),)])
put(196, "<I", [(0xFFFF0000,), (0x12345678,), (0,)])
put(200, "<Q", [(0xFFFFFFFFFFFFFFFE,), (5,), (1 << 40,)])
put(208, "<8H", [[bf16b(x) for x in [1, 2, 3, 4, 5, 6, 7, 8]]] * 3)
MM_IN = [bytes(b) for b in MMB]
words = lambda b: list(struct.unpack("<64I", b))
col = lambda off, fmt: [struct.unpack_from(fmt, MM_IN[i], off) for i in range(3)]
o = [0] * 34
o[0] = sum(v[0] for v in col(0, "<I")) & M32
o[1] = S32(min(v[0] for v in col(4, "<i")))
o[2] = S32(max(v[0] for v in col(8, "<i")))
a, b, c = (v[0] for v in col(12, "<I"))
o[3], o[4], o[5] = a & b & c, a | b | c, a ^ b ^ c
t = sum(U64) & (2 ** 64 - 1)
o[6], o[7] = t & M32, t >> 32
t = min(S64) & (2 ** 64 - 1)
o[8], o[9] = t & M32, t >> 32
t = max(S64) & (2 ** 64 - 1)
o[10], o[11] = t & M32, t >> 32
for j in range(4):
    o[12 + j] = f32(sum(r[j] for r in F4))
pk = lambda lo, hi: lo | hi << 16
o[16] = pk(f16b(sum(r[0] for r in H2)), f16b(sum(r[1] for r in H2)))
o[17] = pk(f16b(min(r[0] for r in H2)), f16b(min(r[1] for r in H2)))
o[18] = pk(f16b(max(r[0] for r in H2)), f16b(max(r[1] for r in H2)))
o[19] = pk(bf16b(sum(r[0] for r in B2)), bf16b(sum(r[1] for r in B2)))
h = [f16b(sum(r[j] for r in H8)) for j in range(8)]
for j in range(4):
    o[20 + j] = pk(h[2 * j], h[2 * j + 1])
h = [bf16b(max(r[j] for r in BM8)) for j in range(8)]
for j in range(4):
    o[24 + j] = pk(h[2 * j], h[2 * j + 1])
t = struct.unpack("<Q", struct.pack("<d", sum(D3)))[0]
o[28], o[29] = t & M32, t >> 32
o[30] = sum(e4m3(sum(r[j] for r in Q4)) << (8 * j) for j in range(4))
o[31] = sum(e5m2(sum(r[j] for r in P4)) << (8 * j) for j in range(4))
o[32] = f32(1.25 - 0.5 + 32.0)
o[33] = o[0]
# after st / red
for i in range(3):
    b = MMB[i]
    struct.pack_into("<I", b, 128, 0xC0FFEE)
    struct.pack_into("<4f", b, 144, 1.0, -2.0, 3.5, 0.125)
    struct.pack_into("<8e", b, 160, 1, 2, 3, 4, -1, -2, -3, -4)
    struct.pack_into("<I", b, 176, struct.unpack_from("<I", b, 176)[0] + 32)
    struct.pack_into("<f", b, 180, struct.unpack_from("<f", b, 180)[0] + 1.5)
    struct.pack_into("<4e", b, 184, *[x + y for x, y in zip(struct.unpack_from("<4e", b, 184), [0.5, 0.25, -1, 2])])
    struct.pack_into("<i", b, 192, min(struct.unpack_from("<i", b, 192)[0], 7))
    struct.pack_into("<I", b, 196, struct.unpack_from("<I", b, 196)[0] ^ 0x0F0F0F0F)
    struct.pack_into("<Q", b, 200, (struct.unpack_from("<Q", b, 200)[0] + 3) & (2 ** 64 - 1))
    struct.pack_into("<8H", b, 208, *[bf16b(x) for x in [2, 2.5, 3, 3, 5, 7, 7, 16]])
mmld = lambda ty, d, off, extra="": "    multimem.ld_reduce.relaxed.sys.global.%s %s, [%%mm+%d];%s" % (ty, d, off, extra)
write("multimem_ops", r"""
.version 8.6
.target sm_100a
.address_size 64
// multimem.ld_reduce / st / red on a window over three buffers (the harness directive .multimem: an address of the
// window stands for the same offset in each buffer).  ld_reduce: integer add (wrapping), min / max (signed), and / or
// / xor, u64 / s64; f32 .v4, f16x2 add / min / max, bf16x2 add with .acc::f32, f16 .v8 add, bf16 .v8 max, f64 add,
// e4m3x4 add with .acc::f16, e5m2x2 .v2 add, .weak and .acquire forms.  st: u32, .v4.f32, .v8.f16 (every buffer
// gets the value).  red: u32 add from all 32 threads, f32 add, f16x2 .v2 add, s32 min, b32 xor, u64 add, bf16 .v8 add
// (each buffer's element combined with the operand).  The values make every result exact, so the unspecified order
// of the reduction across the buffers does not matter.
// spec: PTX ISA 9.7.9.15 multimem.ld_reduce, multimem.st, multimem.red
.visible .entry k(.param .u64 p_mm, .param .u64 p_out)
{
    .reg .b32 %r<8>, %t;
    .reg .b64 %d<2>;
    .reg .f32 %f<4>;
    .reg .b16 %h<8>;
    .reg .u64 %mm, %o;
    .reg .pred %p;
    ld.param.u64 %mm, [p_mm];
    ld.param.u64 %o, [p_out];
    mov.u32 %t, %tid.x;
    // every thread: red.add.u32 1 into word 176
    multimem.red.relaxed.gpu.global.add.u32 [%mm+176], 1;
    setp.ne.u32 %p, %t, 0;
    @%p bra END;
@@
@@
@@
@@
@@
@@
@@
@@
    st.global.v4.b32 [%o], {%r0, %r1, %r2, %r3};
    st.global.v2.b32 [%o+16], {%r4, %r5};
@@
    st.global.b64 [%o+24], %d0;
    st.global.b64 [%o+32], %d1;
@@
    st.global.b64 [%o+40], %d0;
@@
    st.global.v4.f32 [%o+48], {%f0, %f1, %f2, %f3};
@@
    st.global.b32 [%o+64], %r0;
@@
    st.global.b32 [%o+68], %r0;
@@
    st.global.b32 [%o+72], %r0;
@@
    st.global.b32 [%o+76], %r0;
@@
    mov.b32 %r0, {%h0, %h1};
    mov.b32 %r1, {%h2, %h3};
    mov.b32 %r2, {%h4, %h5};
    mov.b32 %r3, {%h6, %h7};
    st.global.v4.b32 [%o+80], {%r0, %r1, %r2, %r3};
@@
    mov.b32 %r0, {%h0, %h1};
    mov.b32 %r1, {%h2, %h3};
    mov.b32 %r2, {%h4, %h5};
    mov.b32 %r3, {%h6, %h7};
    st.global.v4.b32 [%o+96], {%r0, %r1, %r2, %r3};
@@
    st.global.b64 [%o+112], %d0;
@@
    st.global.b32 [%o+120], %r0;
@@
    mov.b32 %r0, {%h0, %h1};
    st.global.b32 [%o+124], %r0;
@@
    st.global.f32 [%o+128], %f0;
    multimem.ld_reduce.weak.global.add.u32 %r0, [%mm];
    multimem.ld_reduce.acquire.sys.global.add.u32 %r1, [%mm];
    xor.b32 %r1, %r1, %r0;
    xor.b32 %r0, %r0, %r1;
    st.global.b32 [%o+132], %r0;
    // st and red
    multimem.st.relaxed.sys.global.u32 [%mm+128], 0xC0FFEE;
    mov.f32 %f0, 0f3F800000;
    mov.f32 %f1, 0fC0000000;
    mov.f32 %f2, 0f40600000;
    mov.f32 %f3, 0f3E000000;
    multimem.st.release.gpu.global.v4.f32 [%mm+144], {%f0, %f1, %f2, %f3};
    mov.b16 %h0, 0x3C00;
    mov.b16 %h1, 0x4000;
    mov.b16 %h2, 0x4200;
    mov.b16 %h3, 0x4400;
    mov.b16 %h4, 0xBC00;
    mov.b16 %h5, 0xC000;
    mov.b16 %h6, 0xC200;
    mov.b16 %h7, 0xC400;
    multimem.st.weak.global.v8.f16 [%mm+160], {%h0, %h1, %h2, %h3, %h4, %h5, %h6, %h7};
    multimem.red.relaxed.sys.global.add.f32 [%mm+180], 0f3FC00000;
    // f16x2 pairs (0.5, 0.25) and (-1, 2)
    mov.b32 %r0, 0x34003800;
    mov.b32 %r1, 0x4000BC00;
    multimem.red.relaxed.sys.global.add.v2.f16x2 [%mm+184], {%r0, %r1};
    multimem.red.relaxed.sys.global.min.s32 [%mm+192], 7;
    multimem.red.release.sys.global.xor.b32 [%mm+196], 0x0F0F0F0F;
    mov.b64 %d0, 3;
    multimem.red.relaxed.sys.global.add.u64 [%mm+200], %d0;
    // bf16 addends 1, 0.5, 0, -1, 0, 1, 0, 8
    mov.b16 %h0, 0x3F80;
    mov.b16 %h1, 0x3F00;
    mov.b16 %h2, 0x0000;
    mov.b16 %h3, 0xBF80;
    mov.b16 %h4, 0x0000;
    mov.b16 %h5, 0x3F80;
    mov.b16 %h6, 0x0000;
    mov.b16 %h7, 0x4100;
    multimem.red.relaxed.sys.global.add.v8.bf16 [%mm+208], {%h0, %h1, %h2, %h3, %h4, %h5, %h6, %h7};
END:
    ret;
}

.buffer A0 .u32 = @@;
.buffer A1 .u32 = @@;
.buffer A2 .u32 = @@;
.multimem MM .size 256 { A0, A1, A2 };
.buffer OUT .u32 [34];
.launch k <<< 1, 32 >>> (MM, OUT);
.expect OUT .u32 = @@;
.expect A0 .u32 = @@;
.expect A1 .u32 = @@;
.expect A2 .u32 = @@;
""",
      mmld("add.u32", "%r0", 0), mmld("min.s32", "%r1", 4), mmld("max.s32", "%r2", 8), mmld("and.b32", "%r3", 12),
      mmld("or.b32", "%r4", 12), mmld("xor.b32", "%r5", 12), "", "",
      mmld("add.u64", "%d0", 16) + "\n" + mmld("min.s64", "%d1", 24), mmld("max.s64", "%d0", 24),
      mmld("add.v4.f32", "{%f0, %f1, %f2, %f3}", 32),
      mmld("add.f16x2", "%r0", 48), mmld("min.f16x2", "%r0", 48), mmld("max.f16x2", "%r0", 48),
      mmld("add.acc::f32.bf16x2", "%r0", 52),
      mmld("add.v8.f16", "{%h0, %h1, %h2, %h3, %h4, %h5, %h6, %h7}", 64),
      mmld("max.v8.bf16", "{%h0, %h1, %h2, %h3, %h4, %h5, %h6, %h7}", 80),
      mmld("add.f64", "%d0", 96), mmld("add.acc::f16.e4m3x4", "%r0", 104), mmld("add.v2.e5m2x2", "{%h0, %h1}", 108),
      mmld("add.f32", "%f0", 112),
      lst(words(MM_IN[0])), lst(words(MM_IN[1])), lst(words(MM_IN[2])), lst(o),
      lst(words(bytes(MMB[0]))), lst(words(bytes(MMB[1]))), lst(words(bytes(MMB[2]))))


# ------------------------------------------------------------------------------------------------ clusterlaunchcontrol
NB = 48
write("clc_work_stealing", r"""
.version 8.7
.target sm_100a
.address_size 64
// clusterlaunchcontrol: the work-stealing loop.  Each CTA processes its own block index, then asks to cancel a CTA
// that has not started (try_cancel into a shared response, completed through an mbarrier's transaction count); while
// the response says canceled, it processes the canceled CTA's index (get_first_ctaid, the vector and the ::x forms)
// and asks again.  Whether a request succeeds is up to the implementation, and a canceled CTA never runs, so every
// block index is processed exactly once whatever the responses are: OUT[i] counts the visits of index i (thread 0),
// OUT[48 + i] sums the thread indices of its visits (496 = 0 + .. + 31).
// spec: PTX ISA 9.7.13.x clusterlaunchcontrol.try_cancel, clusterlaunchcontrol.query_cancel, 9.7.13.15 mbarrier
.visible .entry k(.param .u64 p_out)
{
    .shared .align 16 .b8 resp[16];
    .shared .align 8 .b64 mbar;
    .reg .b32 %t, %bx, %ph, %x, %y, %z, %x2;
    .reg .b64 %st, %off, %g, %o;
    .reg .b128 %rr;
    .reg .pred %p, %t0, %c;
    ld.param.u64 %o, [p_out];
    mov.u32 %t, %tid.x;
    mov.u32 %bx, %ctaid.x;
    setp.eq.u32 %t0, %t, 0;
    @%t0 mbarrier.init.shared::cta.b64 [mbar], 1;
    fence.mbarrier_init.release.cluster;
    bar.sync 0;
    mov.u32 %ph, 0;
WORK:
    mul.wide.u32 %off, %bx, 4;
    add.u64 %g, %o, %off;
    @%t0 red.global.add.u32 [%g], 1;
    red.global.add.u32 [%g+@@], %t;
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
    // (the two forms agree; y and z are 0 in a 1-D grid)
    setp.ne.u32 %p, %x, %x2;
    @%p trap;
    mov.u32 %bx, %x;
    bra WORK;
DONE:
    ret;
}

.buffer OUT .u32 [@@];
.launch k <<< @@, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", 4 * NB, 2 * NB, NB, lst([1] * NB + [496] * NB, "%d"))

write("surface_trap_oob", r"""
.version 8.0
.target sm_80
.address_size 64
// surfaces: an access outside the surface with the .trap mode (the default) is a fault, reported as a launch error;
// the in-range suld.b before it is fine.  x is in bytes for suld.b: x = 16 of a 4-texel u32 row is outside.
// spec: PTX ISA 9.7.11.1 suld (.clamp, .zero, .trap: "causes an execution trap on out-of-bounds addresses")
// expect-launch-error: trap|fault|launch
.visible .entry k(.param .u64 s, .param .u64 out)
{
    .reg .b32 %v, %x;
    .reg .u64 %h, %o;
    ld.param.u64 %h, [s];
    ld.param.u64 %o, [out];
    mov.u32 %x, 12;
    suld.b.1d.b32.trap {%v}, [%h, {%x}];
    st.global.b32 [%o], %v;
    mov.u32 %x, 16;
    suld.b.1d.b32.trap {%v}, [%h, {%x}];
    st.global.b32 [%o+4], %v;
    ret;
}

.buffer IMG .u32 = { 1, 2, 3, 4 };
.surface S .u32 IMG .dims { 4, 1, 1 } .attrs { 1 };
.buffer OUT .u32 [2];
.launch k <<< 1, 1 >>> (S, OUT);
""")

if __name__ == "__main__":
    print("batch 11 written")
