// Included inside extern "C" of zluda_ptx_metal_impl.cpp: helpers of ptx_parser/src/helper_table/matrix.rs.
//
// Warp-level matrix instructions (mma, mma.sp, block-scaled mma, wmma, ldmatrix, stmatrix,
// movmatrix), following PTX-formalization's Sail model (sail/ptx/ptx_mma.sail, ptx_ldm.sail).
// A warp is one AGX SIMD-group: every lane computes its own result elements, reading the
// elements of A and B it needs from the lanes that hold them (simd shuffles through the inverse
// of the fragment layouts). Float products and sums are exact (a fixed-point accumulator held in
// registers; for f16 / bf16 / tf32 with f32 accumulators first a sum in binary32 pairs checked exact, mx_mma)
// and rounded once into the accumulator format; .f64 is a chain of exactly rounded
// f64 fmas. Control words (see matrix.rs) are immediates and fold after inlining.
//
// No private arrays are indexed dynamically: llvm-air2agx cannot encode a stack-frame offset
// above 255 that it folds into an ALU immediate (see the matrix family report), so all loops over
// register arrays are fully unrolled and vector elements are picked with select chains.

#define MX_INL static inline __attribute__((always_inline))
#define MX_GLOBAL __attribute__((address_space(1)))
    // the floating point mode (ZLUDA_FP_MODE): true in the fast modes. Declared only: air_lower.cpp replaces its loads
    // by the module's constant after linking, so the optimizer keeps one path
    extern bool __zluda_fp_fast;
#define MX_UNROLL _Pragma("clang loop unroll(full)")
    typedef uint32_t mx_u32x8 __attribute__((ext_vector_type(8)));
    typedef uint32_t mx_u32x4 __attribute__((ext_vector_type(4)));
    typedef uint32_t mx_u32x2 __attribute__((ext_vector_type(2)));
    typedef uint32_t mx_u32x1 __attribute__((ext_vector_type(1)));
    typedef uint64_t mx_u64x8 __attribute__((ext_vector_type(8)));
    typedef uint64_t mx_u64x4 __attribute__((ext_vector_type(4)));
    typedef float mx_f32x4 __attribute__((ext_vector_type(4)));

    MX_INL int mx_lane() { return (int)(__zluda_metal_thread_index_in_simdgroup() & 31u); }
    MX_INL uint32_t mx_shfl(uint32_t v, int lane) { return air_simd_shuffle(v, (uint16_t)(lane & 31)); }
    MX_INL uint32_t mx_umin(uint32_t a, uint32_t b) { return a < b ? a : b; }
    MX_INL uint64_t mx_shfl64(uint64_t v, int lane)
    {
        uint32_t lo = air_simd_shuffle((uint32_t)v, (uint16_t)(lane & 31));
        uint32_t hi = air_simd_shuffle((uint32_t)(v >> 32), (uint16_t)(lane & 31));
        return ((uint64_t)hi << 32) | lo;
    }
    MX_INL uint32_t mx_pick8(mx_u32x8 v, int i)
    {
        uint32_t r = v[0];
        MX_UNROLL for (int j = 1; j < 8; j++) r = (i == j) ? v[j] : r;
        return r;
    }
    MX_INL mx_u32x8 mx_put8(mx_u32x8 v, int i, uint32_t x)
    {
        MX_UNROLL for (int j = 0; j < 8; j++) v[j] = (i == j) ? x : v[j];
        return v;
    }
    MX_INL uint32_t mx_pick4(mx_u32x4 v, int i)
    {
        uint32_t r = v[0];
        MX_UNROLL for (int j = 1; j < 4; j++) r = (i == j) ? v[j] : r;
        return r;
    }
    MX_INL uint64_t mx_pick8_64(mx_u64x8 v, int i)
    {
        uint64_t r = v[0];
        MX_UNROLL for (int j = 1; j < 8; j++) r = (i == j) ? v[j] : r;
        return r;
    }
    MX_INL uint64_t mx_pick4_64(mx_u64x4 v, int i)
    {
        uint64_t r = v[0];
        MX_UNROLL for (int j = 1; j < 4; j++) r = (i == j) ? v[j] : r;
        return r;
    }
    // register `reg` (per lane) of lane `lane`: every one of the first n registers is shuffled
    MX_INL uint32_t mx_fetch8(mx_u32x8 v, int n, int lane, int reg)
    {
        uint32_t r = 0;
        MX_UNROLL for (int j = 0; j < 8; j++)
        {
            if (j < n)
            {
                uint32_t x = mx_shfl(v[j], lane);
                r = (reg == j) ? x : r;
            }
        }
        return r;
    }
    MX_INL uint64_t mx_fetch8_64(mx_u64x8 v, int n, int lane, int reg)
    {
        uint64_t r = 0;
        MX_UNROLL for (int j = 0; j < 8; j++)
        {
            if (j < n)
            {
                uint64_t x = mx_shfl64(v[j], lane);
                r = (reg == j) ? x : r;
            }
        }
        return r;
    }
    MX_INL uint64_t mx_fetch4_64(mx_u64x4 v, int n, int lane, int reg)
    {
        uint64_t r = 0;
        MX_UNROLL for (int j = 0; j < 4; j++)
        {
            if (j < n)
            {
                uint64_t x = mx_shfl64(v[j], lane);
                r = (reg == j) ? x : r;
            }
        }
        return r;
    }

    // ---------------------------------------------------------------- configuration
    // element type codes (matrix.rs ab_code); accumulator codes: f16 0, f32 1, s32 2, f64 3
    enum
    {
        MX_F16 = 0, MX_BF16 = 1, MX_TF32 = 2, MX_E4M3 = 3, MX_E5M2 = 4, MX_E2M3 = 5, MX_E3M2 = 6,
        MX_E2M1 = 7, MX_E2M1P = 8, MX_S8 = 9, MX_U8 = 10, MX_S4 = 11, MX_U4 = 12, MX_B1 = 13, MX_F64 = 15
    };
    // kinds: 0 dense mma, 1 m8n8k4 .f16 (quad pairs), 2 wmma, 3 sparse, 4 block scaled, 5 sparse block scaled
    struct MxCfg
    {
        int K, M, N, at, bt, kind;
        int ct, dt, rnd, sat, bop, acol, bcol, nb, e43, bidA, tidA, bidB, tidB, sel;
        int na, nbr, nc, nd;
        bool pregran; // the pair sums' element tests already made (mx_mma)
    };
    MX_INL MxCfg mx_cfg(uint32_t c0, uint32_t c1, uint32_t c2)
    {
        MxCfg c;
        c.pregran = false;
        c.K = c0 & 511;
        c.M = (c0 >> 9) & 63;
        c.N = (c0 >> 15) & 63;
        c.at = (c0 >> 21) & 15;
        c.bt = (c0 >> 25) & 15;
        c.kind = (c0 >> 29) & 7;
        c.ct = c1 & 3;
        c.dt = (c1 >> 2) & 3;
        c.rnd = (c1 >> 4) & 3;
        c.sat = (c1 >> 6) & 1;
        c.bop = (c1 >> 7) & 3;
        c.acol = (c1 >> 9) & 1;
        c.bcol = (c1 >> 10) & 1;
        c.nb = (c1 >> 11) & 7;
        c.e43 = (c1 >> 14) & 1;
        c.bidA = (c1 >> 15) & 3;
        c.tidA = (c1 >> 17) & 3;
        c.bidB = (c1 >> 19) & 3;
        c.tidB = (c1 >> 21) & 3;
        c.sel = (c1 >> 23) & 3;
        c.na = c2 & 15;
        c.nbr = (c2 >> 4) & 15;
        c.nc = (c2 >> 8) & 15;
        c.nd = (c2 >> 12) & 15;
        return c;
    }
    MX_INL int mx_ew(int t)
    {
        switch (t)
        {
        case MX_F16:
        case MX_BF16: return 16;
        case MX_TF32: return 32;
        case MX_E2M1P:
        case MX_S4:
        case MX_U4: return 4;
        case MX_B1: return 1;
        case MX_F64: return 64;
        default: return 8;
        }
    }
    MX_INL bool mx_isint(int t) { return t >= MX_S8 && t <= MX_B1; }
    MX_INL int mx_cdew(int t) { return t == 0 ? 16 : t == 3 ? 64 : 32; }
    MX_INL uint32_t mx_mask(int ew) { return ew >= 32 ? 0xFFFFFFFFu : ((1u << ew) - 1u); }

    // ---------------------------------------------------------------- fragment layouts
    // The accumulator (posC of ptx_mma.sail)
    MX_INL void mx_posC(int M, int l, int i, int &r, int &c)
    {
        if (M == 8) { r = l >> 2; c = 2 * (l & 3) + i; }
        else { r = (l >> 2) + 8 * (i >> 1); c = 2 * (l & 3) + (i & 1); }
    }
    // m8n8k4 .f16 accumulator (Figures 50-52), in the 32x32 frame of the four quad-pair products
    MX_INL void mx_posC884(int ew, int l, int i, int &r, int &c)
    {
        int o = 8 * ((l & 15) >> 2), h = 4 * (l >> 4);
        if (ew == 16) { r = o + (l & 3) + h; c = o + i; }
        else { r = o + (l & 1) + (i & 2) + h; c = o + (i & 4) + (l & 2) + (i & 1); }
    }
    // the lane of m8n8k4 holding element (r, c) of C of element width ew, and its index
    MX_INL void mx_invC884(int ew, int r, int c, int &lane, int &i)
    {
        int Q = r >> 3, rr = r & 7, cc = c & 7;
        if (ew == 16) { lane = 16 * (rr >> 2) + 4 * Q + (rr & 3); i = cc; }
        else { lane = 16 * (rr >> 2) + 4 * Q + (cc & 2) + (rr & 1); i = (cc & 4) | (rr & 2) | (cc & 1); }
    }
    // wmma: element i of lane l holds element (l * nel + i) mod size, row-major
    MX_INL void mx_wmPos(int rows, int cols, int nel, int l, int i, int &r, int &c)
    {
        int x = (l * nel + i) % (rows * cols);
        r = x / cols;
        c = x % cols;
    }
    // the last lane (the one whose value the model keeps) holding wmma element x, and its index
    MX_INL void mx_wmInv(int size, int nel, int x, int &lane, int &i)
    {
        int p = size / nel; // lanes between two copies
        int l0 = (x / nel) % p;
        lane = l0 + p * ((31 - l0) / p);
        i = x % nel;
    }
    // Dense mma A / B: the 32-bit unit w of row r of A (column c of B) is register `reg` of `lane`
    // (checked against posA / posB of ptx_mma.sail for every shape and element width)
    MX_INL void mx_invA(int M, int r, int w, int &lane, int &reg)
    {
        lane = 4 * (r & 7) + (w & 3);
        reg = M == 16 ? 2 * (w >> 2) + (r >> 3) : (w >> 2);
    }
    MX_INL void mx_invB(int c, int w, int &lane, int &reg)
    {
        lane = 4 * c + (w & 3);
        reg = w >> 2;
    }

    // ---------------------------------------------------------------- exact float values
    struct MxF
    {
        int cls; // 0 finite, 1 infinity, 2 NaN
        bool s;
        uint32_t m;
        int e;
    };
    MX_INL MxF mx_fin(bool s, uint32_t m, int e) { MxF f; f.cls = 0; f.s = s; f.m = m; f.e = e; return f; }
    MX_INL MxF mx_nan() { MxF f; f.cls = 2; f.s = false; f.m = 0; f.e = 0; return f; }
    MX_INL MxF mx_inf(bool s) { MxF f; f.cls = 1; f.s = s; f.m = 0; f.e = 0; return f; }
    MX_INL MxF mx_decIEEE(uint32_t b, int p, int eb, int w)
    {
        bool s = (b >> (w - 1)) & 1;
        uint32_t E = (b >> (p - 1)) & ((1u << eb) - 1u);
        uint32_t f = b & ((1u << (p - 1)) - 1u);
        int bias = (1 << (eb - 1)) - 1;
        if (E == (1u << eb) - 1u)
            return f == 0 ? mx_inf(s) : mx_nan();
        if (E == 0)
            return mx_fin(s, f, 1 - bias - (p - 1));
        return mx_fin(s, f | (1u << (p - 1)), (int)E - bias - (p - 1));
    }
    MX_INL MxF mx_decMini(uint32_t c, bool s, int mb, int bias)
    {
        uint32_t hi = c >> mb, m = c & ((1u << mb) - 1u);
        if (hi == 0)
            return mx_fin(s, m, 1 - bias - mb);
        return mx_fin(s, m + (1u << mb), (int)hi - bias - mb);
    }
    // elemF of ptx_mma.sail (the mini formats decode exactly through f16)
    MX_INL MxF mx_elemF(int t, uint32_t b)
    {
        switch (t)
        {
        case MX_F16: return mx_decIEEE(b, 11, 5, 16);
        case MX_BF16: return mx_decIEEE(b, 8, 8, 16);
        case MX_TF32:
        {
            MxF f = mx_decIEEE(b & ~8191u, 24, 8, 32);
            if (f.cls == 0) { f.m >>= 13; f.e += 13; }
            return f;
        }
        case MX_E4M3:
            if ((b & 127) == 127) return mx_nan();
            return mx_decMini(b & 127, (b >> 7) & 1, 3, 7);
        case MX_E5M2:
            if ((b & 127) > 124) return mx_nan();
            if ((b & 127) == 124) return mx_inf((b >> 7) & 1);
            return mx_decMini(b & 127, (b >> 7) & 1, 2, 15);
        case MX_E2M3: return mx_decMini(b & 31, (b >> 5) & 1, 3, 1);
        case MX_E3M2: return mx_decMini(b & 31, (b >> 5) & 1, 2, 3);
        case MX_E2M1: { uint32_t x = (b >> 2) & 15; return mx_decMini(x & 7, x >> 3, 1, 1); }
        case MX_E2M1P: { uint32_t x = b & 15; return mx_decMini(x & 7, x >> 3, 1, 1); }
        default: return mx_fin(false, 0, 0);
        }
    }
    // an f16, bf16 or tf32 element as a binary32 (exact)
    MX_INL float mx_elemf32(int t, uint32_t b)
    {
        if (t == MX_F16) return (float)__builtin_bit_cast(_Float16, (uint16_t)b);
        if (t == MX_BF16) return __builtin_bit_cast(float, (b & 0xFFFFu) << 16);
        return __builtin_bit_cast(float, b & ~8191u);
    }
    MX_INL MxF mx_mul(MxF a, MxF b)
    {
        if (a.cls == 2 || b.cls == 2) return mx_nan();
        if (a.cls == 1 || b.cls == 1)
        {
            if ((a.cls == 0 && a.m == 0) || (b.cls == 0 && b.m == 0)) return mx_nan();
            return mx_inf(a.s != b.s);
        }
        return mx_fin(a.s != b.s, a.m * b.m, a.e + b.e);
    }
    // block scale factor: ue8m0 (0xFF is NaN) or ue4m3 (ISA 5.2)
    MX_INL MxF mx_scale(int e43, uint32_t x)
    {
        if (!e43) return x == 255 ? mx_nan() : mx_fin(false, 1, (int)x - 127);
        x &= 127;
        if (x == 127) return mx_nan();
        if ((x >> 3) == 0) return mx_fin(false, x & 7, -9);
        return mx_fin(false, (x & 7) + 8, (int)(x >> 3) - 10);
    }

extern "C++"
{
    // ---------------------------------------------------------------- the exact accumulator
    // W words of two's complement, value = w * 2^e0 (+ a fraction in (0, 1) when sticky). All
    // word loops are unrolled, so the words stay in registers.
    template <int W>
    struct MxAcc
    {
        uint32_t w[W];
        int e0;
        bool sticky, nan, pinf, ninf, nz, zset, zsign, zmix;
    };
    template <int W>
    MX_INL void mxa_init(MxAcc<W> &a, int e0)
    {
        MX_UNROLL for (int i = 0; i < W; i++) a.w[i] = 0;
        a.e0 = e0;
        a.sticky = a.nan = a.pinf = a.ninf = a.nz = a.zset = a.zsign = a.zmix = false;
    }
    template <int W>
    MX_INL void mxa_zero(MxAcc<W> &a, bool s)
    {
        if (!a.zset) { a.zset = true; a.zsign = s; }
        else if (a.zsign != s) a.zmix = true;
    }
    // add (-1)^s * m * 2^e exactly (e >= e0, m < 2^32)
    template <int W>
    MX_INL void mxa_add32(MxAcc<W> &a, bool s, uint32_t m, int e)
    {
        if (m == 0) { mxa_zero(a, s); return; }
        a.nz = true;
        int off = e - a.e0, wi = off >> 5, sh = off & 31;
        uint64_t v = (uint64_t)m << sh;
        uint32_t lo = (uint32_t)v, hi = (uint32_t)(v >> 32);
        uint32_t x = s ? 0xFFFFFFFFu : 0u; // the addend, sign-extended (two's complement of a negative)
        uint64_t c = s ? 1 : 0;
        MX_UNROLL for (int j = 0; j < W; j++)
        {
            uint32_t t = j == wi ? lo : j == wi + 1 ? hi : 0u;
            uint32_t addend = j < wi ? (s ? 0xFFFFFFFFu : 0u) : (t ^ x);
            uint64_t r = (uint64_t)a.w[j] + addend + c;
            a.w[j] = (uint32_t)r;
            c = r >> 32;
        }
    }
    template <int W>
    MX_INL void mxa_addF(MxAcc<W> &a, MxF f)
    {
        if (f.cls == 2) a.nan = true;
        else if (f.cls == 1) { if (f.s) a.ninf = true; else a.pinf = true; }
        else mxa_add32(a, f.s, f.m, f.e);
    }
    template <int N>
    MX_INL uint32_t mx_wordAt(const uint32_t (&m)[N], int i)
    {
        uint32_t r = 0;
        MX_UNROLL for (int j = 0; j < N; j++) r = (i == j) ? m[j] : r;
        return r;
    }
    // bits [pos, pos + 32) of the little-endian word array m; pos may be negative
    template <int N>
    MX_INL uint32_t mx_bits32(const uint32_t (&m)[N], int pos)
    {
        if (pos <= -32) return 0;
        if (pos < 0) return m[0] << (-pos);
        int wi = pos >> 5, sh = pos & 31;
        uint32_t lo = mx_wordAt(m, wi), hi = mx_wordAt(m, wi + 1);
        return sh ? (lo >> sh) | (hi << (32 - sh)) : lo;
    }
    template <int N>
    MX_INL bool mx_anybelow(const uint32_t (&m)[N], int n)
    {
        bool any = false;
        MX_UNROLL for (int j = 0; j < N; j++)
        {
            uint32_t w = m[j];
            if (j * 32 >= n) w = 0;
            else if (n < j * 32 + 32) w &= (1u << (n - j * 32)) - 1u;
            any |= w != 0;
        }
        return any;
    }
    // add (-1)^s * m * 2^e for a 4-word magnitude; bits below e0 are truncated (floor) into sticky
    template <int W>
    MX_INL void mxa_add128(MxAcc<W> &a, bool s, const uint32_t (&m)[4], int e)
    {
        if ((m[0] | m[1] | m[2] | m[3]) == 0) { mxa_zero(a, s); return; }
        a.nz = true;
        int off = e - a.e0;
        bool dropped = off < 0 && mx_anybelow(m, -off);
        uint32_t t[W];
        MX_UNROLL for (int j = 0; j < W; j++) t[j] = mx_bits32(m, j * 32 - off);
        if (dropped)
        {
            a.sticky = true;
            if (s) // the floor of a negative value: one more unit
            {
                uint64_t c = 1;
                MX_UNROLL for (int j = 0; j < W; j++)
                {
                    uint64_t r = (uint64_t)t[j] + c;
                    t[j] = (uint32_t)r;
                    c = r >> 32;
                }
            }
        }
        uint64_t c = s ? 1 : 0;
        MX_UNROLL for (int j = 0; j < W; j++)
        {
            uint64_t r = (uint64_t)a.w[j] + (s ? ~t[j] : t[j]) + c;
            a.w[j] = (uint32_t)r;
            c = r >> 32;
        }
    }
    MX_INL uint64_t mx_maxfinite(bool s, int p, int eb, int w)
    {
        uint64_t sb = s ? (1ull << (w - 1)) : 0;
        return sb | ((((1ull << eb) - 2) << (p - 1)) | ((1ull << (p - 1)) - 1));
    }
    // round to precision p / eb exponent bits / w container bits (fround + encExact of ieee.sail);
    // rnd: 0 rn, 1 rz, 2 rm, 3 rp; NaN results are the canonical mask(w - 1)
    template <int W>
    MX_INL uint64_t mxa_round(MxAcc<W> &a, int p, int eb, int w, int rnd, bool satfinite)
    {
        uint64_t sb = 1ull << (w - 1);
        uint64_t emask = (1ull << eb) - 1;
        if (a.nan || (a.pinf && a.ninf)) return sb - 1;
        if (a.pinf || a.ninf)
        {
            if (satfinite) return mx_maxfinite(a.ninf, p, eb, w);
            return (a.ninf ? sb : 0) | (emask << (p - 1));
        }
        bool neg = a.w[W - 1] >> 31;
        uint32_t mag[W];
        {
            uint64_t c = (neg && !a.sticky) ? 1 : 0;
            MX_UNROLL for (int j = 0; j < W; j++)
            {
                uint64_t r = (uint64_t)(neg ? ~a.w[j] : a.w[j]) + c;
                mag[j] = (uint32_t)r;
                c = r >> 32;
            }
        }
        int top = -1;
        uint32_t topw = 0;
        MX_UNROLL for (int j = 0; j < W; j++)
            if (mag[j]) { top = j; topw = mag[j]; }
        if (top < 0 && !a.sticky)
        {
            bool zs = (a.nz || a.zmix) ? (rnd == 2) : a.zsign;
            return zs ? sb : 0;
        }
        int lead = top < 0 ? -1 : top * 32 + 31 - __builtin_clz(topw);
        int bias = (1 << (eb - 1)) - 1, emin = 1 - bias, emax = bias;
        int leadE = lead + a.e0;
        int lsbE = (leadE < emin ? emin : leadE) - (p - 1);
        int sh = lsbE - a.e0;
        uint64_t q;
        bool half = false, below = a.sticky;
        if (sh >= 0)
        {
            q = ((uint64_t)mx_bits32(mag, sh + 32) << 32) | mx_bits32(mag, sh);
            q &= (1ull << p) - 1;
            if (sh >= 1)
            {
                half = (mx_bits32(mag, sh - 1) & 1) != 0;
                below = below || mx_anybelow(mag, sh - 1);
            }
        }
        else
            q = (uint64_t)mag[0] << (-sh);
        bool inexact = half || below;
        bool up = false;
        switch (rnd)
        {
        case 0: up = half && (below || (q & 1)); break;
        case 2: up = inexact && neg; break;
        case 3: up = inexact && !neg; break;
        default: break;
        }
        if (up) q++;
        if (q == (1ull << p)) { q = 1ull << (p - 1); lsbE++; }
        uint64_t sgn = neg ? sb : 0;
        if (q >= (1ull << (p - 1)) && lsbE + p - 1 > emax)
        {
            bool inf = rnd == 0 || (rnd == 3 && !neg) || (rnd == 2 && neg);
            if (inf && !satfinite) return sgn | (emask << (p - 1));
            return mx_maxfinite(neg, p, eb, w);
        }
        if (q < (1ull << (p - 1))) return sgn | q;
        return sgn | ((uint64_t)(lsbE + p - 1 + bias) << (p - 1)) | (q - (1ull << (p - 1)));
    }
}

    // ---------------------------------------------------------------- integer elements
    MX_INL int64_t mx_elemI(int t, uint32_t b)
    {
        switch (t)
        {
        case MX_S8: return (int64_t)(int8_t)(uint8_t)b;
        case MX_U8: return (int64_t)(b & 255);
        case MX_S4: return (int64_t)((int32_t)(b << 28) >> 28);
        case MX_U4: return (int64_t)(b & 15);
        default: return (int64_t)(b & 1);
        }
    }

    // ---------------------------------------------------------------- one result element
    // The exact sum is kept in a 128-bit window from 2^-48 (MxAcc<4>, about 4 times shorter to add into) where every
    // term fits it: products of f16 or the mini float formats (both factors of such a type: at least 2^-48 apart
    // from 0, below 2^32), no block scales, and the initial C zero, a NaN or infinity (flags), an f16, or an f32
    // whose lowest bit is at least 2^-48 and whose top bit is below 2^79 (|C| < 2^78: 16 products add below 2^37,
    // the two's complement sum stays below 2^127). The window's integer sum is the full accumulator's exactly, so
    // the rounding is the same.
    // In the fast modes (without .satfinite) a float dot product is summed in binary32: every product of two
    // elements (and block scales) is exact in binary32 (at most 11 + 11 significant bits, or 4 + 4 + 2 x 4 with
    // scales), the sum onto C in k order keeps each addition's rounding error (TwoSum) and adds it back at the end:
    // within a few ulp of the exact result, which strict mode computes (MxAcc, rounded once).
    struct MxDot
    {
        int64_t iacc;
        MxAcc<20> f;
        MxAcc<4> s;
        bool small, pair, bad, xl;
        float fs, fe, hi, lo, m;
    };
    MX_INL bool mxd_smallType(int t) { return t == MX_F16 || (t >= MX_E4M3 && t <= MX_E2M1P); }
    MX_INL bool mxd_fast(const MxCfg &cf) { return __zluda_fp_fast && !mx_isint(cf.at) && !cf.sat; }
    // 2^e as a binary32 for -252 <= e <= 254 (a product of two powers within the normal range)
    MX_INL float mx_pow2f(int e)
    {
        int e1 = e > 127 ? 127 : e < -126 ? -126 : e, e2 = e - e1;
        e2 = e2 > 127 ? 127 : e2 < -126 ? -126 : e2;
        return __builtin_bit_cast(float, (uint32_t)(e1 + 127) << 23) * __builtin_bit_cast(float, (uint32_t)(e2 + 127) << 23);
    }
    MX_INL float mx_tof(MxF f)
    {
        if (f.cls == 2) return __builtin_bit_cast(float, 0x7FFFFFFFu);
        if (f.cls == 1) return f.s ? -__builtin_inff() : __builtin_inff();
        float v = (float)f.m * mx_pow2f(f.e);
        return f.s ? -v : v;
    }
    // s += q with the rounding error into e (TwoSum)
    MX_INL void mx_fsum_add(float &s, float &e, float q)
    {
        float t = s + q, bp = t - s;
        e += (s - (t - bp)) + (q - bp);
        s = t;
    }
    // hi += p, the rounding error r into lo, which itself is summed in binary32 (not exactly), and |r| into m:
    // each lo is at most m in magnitude (to within n 2^-24) and rounded by at most 2^-24 of that, so after n steps lo
    // is within n 2^-24 m of the errors' exact sum: below 2^-18 m for n <= 64 (every mma shape sums at most 16
    // products an element; lo's values are multiples of the products' granule: normal, or exact). mx_xfin /
    // mx_pair16_ok check the final rounding against 2^-17 m; m zero (no addition rounded) means hi + lo exact.
    // (No compare here: strict mode's float compares cost several instructions.)
    MX_INL void mx_xaccm(float &hi, float &lo, float &m, float p)
    {
        const float t = __zluda_nd_fadd_f32(hi, p), bp = __zluda_nd_fsub_f32(t, hi);
        const float r = __zluda_nd_fadd_f32(__zluda_nd_fsub_f32(hi, __zluda_nd_fsub_f32(t, bp)), __zluda_nd_fsub_f32(p, bp));
        hi = t;
        lo = __zluda_nd_fadd_f32(lo, r);
        m = __zluda_nd_fadd_f32(m, __builtin_fabsf(r));
    }
    // mx_xaccm with lo's own additions' errors r2 (a second TwoSum): m = 2^17 sum |r2|, so that 2^-17 m bounds lo's
    // distance from the exact error sum as mx_xaccm's does, and is zero where lo is exact. The second pass of
    // the strict sums, for warps whose first failed its tests (ties)
    MX_INL void mx_xaccx(float &hi, float &lo, float &m, float p)
    {
        const float t = __zluda_nd_fadd_f32(hi, p), bp = __zluda_nd_fsub_f32(t, hi);
        const float r = __zluda_nd_fadd_f32(__zluda_nd_fsub_f32(hi, __zluda_nd_fsub_f32(t, bp)), __zluda_nd_fsub_f32(p, bp));
        hi = t;
        const float u = __zluda_nd_fadd_f32(lo, r), bq = __zluda_nd_fsub_f32(u, lo);
        const float r2 = __zluda_nd_fadd_f32(__zluda_nd_fsub_f32(lo, __zluda_nd_fsub_f32(u, bq)), __zluda_nd_fsub_f32(r, bq));
        lo = u;
        m = __zluda_nd_fadd_f32(m, __zluda_nd_fmul_f32(__builtin_fabsf(r2), 0x1p17f));
    }
    // RN(hi + lo) into hi, false unless it is the binary32 rounding of hi + lo' for every lo' within 2^-17 m of lo
    // (mx_xaccm's bound, with margin for the test's own rounding): m zero (hi + lo exact), or s = RN(hi + lo), t its
    // error (TwoSum), and |t| + 2^-17 m below half an ulp of s, inside s's rounding interval on both sides (a
    // quarter ulp for a power of two, below which the ulp halves). An infinity, NaN or tiny s fails
    MX_INL bool mx_xfin(float &hi, float lo, float m)
    {
        const float s = __zluda_nd_fadd_f32(hi, lo), bp = __zluda_nd_fsub_f32(s, hi);
        const float t = __zluda_nd_fadd_f32(__zluda_nd_fsub_f32(hi, __zluda_nd_fsub_f32(s, bp)), __zluda_nd_fsub_f32(lo, bp));
        const uint32_t sb = __builtin_bit_cast(uint32_t, s);
        const float q = __zluda_nd_fmul_f32(__builtin_bit_cast(float, sb & 0x7F800000u), (sb & 0x7FFFFFu) ? 0x1p-24f : 0x1p-25f);
        const bool ok = m == 0.0f || __zluda_nd_fadd_f32(__builtin_fabsf(t), __zluda_nd_fmul_f32(m, 0x1p-17f)) < q;
        hi = lo == 0.0f ? hi : s;
        return ok;
    }
    // binary32 bits u (finite and normal, or zero) rounded to nearest even binary16 (subnormals, overflow to infinity)
    MX_INL uint32_t mx_f32_f16_rn(uint32_t u)
    {
        const uint32_t sg = (u >> 16) & 0x8000u, a = u & 0x7FFFFFFFu;
        if (a >= 0x477FF000u) // 65520 and up: infinity
            return sg | 0x7C00u;
        if (a >= 0x38800000u) // normal: the exponent rebiased, 13 bits rounded off (a carry into the exponent is right)
        {
            const uint32_t r = a - (112u << 23);
            return sg | ((r + 0xFFFu + ((r >> 13) & 1u)) >> 13);
        }
        // subnormal: m 2^(e - 150) in units of 2^-24 is m >> (126 - e), rounded
        const int sh = 126 - (int)(a >> 23);
        if (a == 0 || sh > 25)
            return sg;
        const uint32_t m = (a & 0x7FFFFFu) | 0x800000u, q = m >> sh, rem = m & ((1u << sh) - 1u), half = 1u << (sh - 1);
        return sg | (q + ((rem > half || (rem == half && (q & 1u))) ? 1u : 0u));
    }
    // hi + lo (an exact sum of binary32s, not renormalized) rounded once to binary16: s = RN32(hi + lo) and
    // t = hi + lo - s (TwoSum); binary16's rounding boundaries are binary32 numbers and s is on the same side of
    // each as the sum, unless s is one (a midpoint) and t not zero: then s one binary32 ulp toward the sum. A
    // zero lo keeps hi (its zero's sign)
    MX_INL uint32_t mx_pair_f16(float hi, float lo)
    {
        if (lo == 0.0f)
            return mx_f32_f16_rn(__builtin_bit_cast(uint32_t, hi));
        const float s = __zluda_nd_fadd_f32(hi, lo), bp = __zluda_nd_fsub_f32(s, hi);
        const float t = __zluda_nd_fadd_f32(__zluda_nd_fsub_f32(hi, __zluda_nd_fsub_f32(s, bp)), __zluda_nd_fsub_f32(lo, bp));
        uint32_t u = __builtin_bit_cast(uint32_t, s);
        const uint32_t a = u & 0x7FFFFFFFu;
        bool mid;
        if (a >= 0x38800000u)
            mid = (a & 0x1FFFu) == 0x1000u;
        else
        {
            const int sh = 125 - (int)(a >> 23);
            const uint32_t m = (a & 0x7FFFFFu) | 0x800000u;
            mid = a != 0 && sh >= 0 && sh <= 23 && (m & ((2u << sh) - 1u)) == (1u << sh);
        }
        if (mid && t != 0.0f)
            u = ((t < 0.0f) == (s < 0.0f)) ? u + 1u : u - 1u;
        return mx_f32_f16_rn(u);
    }
    // mx_f32_f16_rn and mx_pair_f16 without branches (each case computed, one selected), for the wmma path's 8
    // results a lane, which then interleave (wmma f16 strict 118 -> 112 us); mma.sync's 4 (mx_mma_h_strict) are
    // faster with the branches, which skip the work of a zero lo and of the rarer cases (hgemm_mma_h 43.3 -> 44.6)
    MX_INL uint32_t mx_f32_f16_rn_sel(uint32_t u)
    {
        const uint32_t sg = (u >> 16) & 0x8000u, a = u & 0x7FFFFFFFu;
        // normal (a >= 2^-14): the exponent rebiased, 13 bits rounded off (a carry into the exponent is right)
        const uint32_t r = a - (112u << 23);
        const uint32_t nrm = sg | ((r + 0xFFFu + ((r >> 13) & 1u)) >> 13);
        // subnormal: m 2^(e - 150) in units of 2^-24 is m >> (126 - e), rounded (the shift clamped where unused)
        const int sh = 126 - (int)(a >> 23);
        const int sc = sh < 1 ? 1 : (sh > 25 ? 25 : sh);
        const uint32_t m = (a & 0x7FFFFFu) | 0x800000u, q = m >> sc, rem = m & ((1u << sc) - 1u), half = 1u << (sc - 1);
        const uint32_t sub = sg | (q + (uint32_t)((rem > half) | ((rem == half) & (q & 1u))));
        uint32_t v = ((a == 0) | (sh > 25)) ? sg : sub;
        v = a >= 0x38800000u ? nrm : v;
        return a >= 0x477FF000u ? (sg | 0x7C00u) : v; // 65520 and up: infinity
    }
    // (the sum's value is unused for a zero lo)
    MX_INL uint32_t mx_pair_f16_sel(float hi, float lo)
    {
        const float s = __zluda_nd_fadd_f32(hi, lo), bp = __zluda_nd_fsub_f32(s, hi);
        const float t = __zluda_nd_fadd_f32(__zluda_nd_fsub_f32(hi, __zluda_nd_fsub_f32(s, bp)), __zluda_nd_fsub_f32(lo, bp));
        const uint32_t u = __builtin_bit_cast(uint32_t, s), a = u & 0x7FFFFFFFu;
        // a midpoint: of normal binary16s (13 bits 0x1000), or of subnormal ones (spacing 2^-24: s's bits below
        // 2^(sh + 1) of its significand m equal to 2^sh)
        const int sh = 125 - (int)(a >> 23);
        const int sc = sh < 0 ? 0 : (sh > 23 ? 23 : sh);
        const uint32_t m = (a & 0x7FFFFFu) | 0x800000u;
        const bool midS = (a != 0) & (sh >= 0) & (sh <= 23) & ((m & ((2u << sc) - 1u)) == (1u << sc));
        const bool mid = a >= 0x38800000u ? (a & 0x1FFFu) == 0x1000u : midS;
        const uint32_t step = ((t < 0.0f) == (s < 0.0f)) ? u + 1u : u - 1u;
        const uint32_t v = (mid & (t != 0.0f)) ? step : u;
        return mx_f32_f16_rn_sel(lo == 0.0f ? __builtin_bit_cast(uint32_t, hi) : v);
    }
    // mx_pair_f16(_sel)'s rounding of hi + lo is that of hi + lo' for every lo' within 2^-17 m of lo (mx_xaccm): m
    // zero (exact), or the binary32 rounding is (mx_xfin's test) and s is not a binary16 midpoint (they are binary32
    // numbers: none other lies in s's rounding interval), or it is one and |t| exceeds the bound (the side is t's)
    MX_INL bool mx_pair16_ok(float hi, float lo, float m)
    {
        const float s = __zluda_nd_fadd_f32(hi, lo), bp = __zluda_nd_fsub_f32(s, hi);
        const float t = __zluda_nd_fadd_f32(__zluda_nd_fsub_f32(hi, __zluda_nd_fsub_f32(s, bp)), __zluda_nd_fsub_f32(lo, bp));
        const uint32_t u = __builtin_bit_cast(uint32_t, s), a = u & 0x7FFFFFFFu;
        const float q = __zluda_nd_fmul_f32(__builtin_bit_cast(float, u & 0x7F800000u), (u & 0x7FFFFFu) ? 0x1p-24f : 0x1p-25f);
        const float bnd = __zluda_nd_fmul_f32(m, 0x1p-17f), at = __builtin_fabsf(t);
        const int sh = 125 - (int)(a >> 23);
        const int sc = sh < 0 ? 0 : (sh > 23 ? 23 : sh);
        const uint32_t mm = (a & 0x7FFFFFu) | 0x800000u;
        const bool midS = (a != 0) & (sh >= 0) & (sh <= 23) & ((mm & ((2u << sc) - 1u)) == (1u << sc));
        const bool mid = a >= 0x38800000u ? (a & 0x1FFFu) == 0x1000u : midS;
        return m == 0.0f || ((__zluda_nd_fadd_f32(at, bnd) < q) & (!mid | (at > bnd)));
    }
    // the compensated sum s + e as binary32 or binary16 bits (canonical NaNs; an infinite or NaN sum leaves a NaN
    // error term: the sum itself is the result)
    MX_INL uint32_t mx_fsum_result(float s, float e, bool half)
    {
        float r = s + e;
        if (!(__builtin_fabsf(s) <= 3.4028235e38f)) r = s;
        if (r != r) r = __builtin_bit_cast(float, 0x7FFFFFFFu);
        if (half)
        {
            _Float16 h = (_Float16)r;
            return h != h ? 0x7FFFu : (uint32_t)__builtin_bit_cast(uint16_t, h);
        }
        return __builtin_bit_cast(uint32_t, r);
    }
    MX_INL bool mx_f32_gran(uint32_t w);
    MX_INL bool mx_bf2_gran(uint32_t w);
    // an f16, bf16 or tf32 element whose products with another are multiples of 2^-126 (f16: all; bf16 zero or at
    // least 2^-56; tf32 zero or at least 2^-53), infinities and NaNs included
    MX_INL bool mx_elem_gran(int t, uint32_t v)
    {
        if (t == MX_F16) return true;
        if (t == MX_BF16) return mx_bf2_gran(v & 0xFFFFu);
        return (v & 0x7FFFE000u) - 1u >= (74u << 23) - 1u;
    }
    MX_INL float mx_hlo(uint32_t v, bool bf);
    MX_INL void mxd_init(MxDot &d, const MxCfg &cf, uint32_t cv, int ewc, bool pair = false, bool xl = false)
    {
        d.iacc = (int64_t)(int32_t)cv;
        d.xl = xl;
        d.small = false;
        d.pair = pair;
        d.bad = false;
        if (pair)
        {
            // strict mode's binary32-pair sum (mx_mma): f32 or f16 C, f16 / bf16 / tf32 elements
            d.hi = ewc == 16 ? mx_hlo(cv, false) : __builtin_bit_cast(float, cv);
            d.lo = -0.0f;
            d.m = 0.0f;
            d.bad = ewc != 16 && !mx_f32_gran(cv);
            return;
        }
        if (mxd_fast(cf))
        {
            d.fs = ewc == 16 ? (float)__builtin_bit_cast(_Float16, (uint16_t)cv) : __builtin_bit_cast(float, cv);
            d.fe = 0;
            return;
        }
        if (mx_isint(cf.at))
            return;
        MxF c = ewc == 16 ? mx_decIEEE(cv, 11, 5, 16) : mx_decIEEE(cv, 24, 8, 32);
        if (mxd_smallType(cf.at) && mxd_smallType(cf.bt) && cf.kind != 4 && cf.kind != 5 &&
            (c.cls != 0 || c.m == 0 || (c.e >= -48 && c.e <= 54)))
        {
            d.small = true;
            mxa_init(d.s, -48);
            mxa_addF(d.s, c);
            return;
        }
        mxa_init(d.f, -320);
        mxa_addF(d.f, c);
    }
    // one product a * b (* scales)
    MX_INL void mxd_add(MxDot &d, const MxCfg &cf, uint32_t av, uint32_t bv, bool block, uint32_t sa, uint32_t sb)
    {
        if (mx_isint(cf.at))
        {
            if (cf.at == MX_B1) d.iacc += (cf.bop == 2) ? (av & bv & 1) : ((av ^ bv) & 1);
            else d.iacc += mx_elemI(cf.at, av) * mx_elemI(cf.bt, bv);
            return;
        }
        if (d.pair)
        {
            d.bad = d.bad || (!cf.pregran && (!mx_elem_gran(cf.at, av) || !mx_elem_gran(cf.bt, bv)));
            const float p = __zluda_nd_fmul_f32(mx_elemf32(cf.at, av), mx_elemf32(cf.bt, bv));
            if (d.xl)
                mx_xaccx(d.hi, d.lo, d.m, p);
            else
                mx_xaccm(d.hi, d.lo, d.m, p);
            return;
        }
        if (d.small && cf.at == MX_F16 && cf.bt == MX_F16)
        {
            // two finite f16: m 2^e with m = ma mb < 2^22 and e = ea' + eb' (ea' = max(E, 1) - 25 >= -24), added at
            // offset e + 48 >= 0 without branches; a zero product only records its sign (mxa_zero)
            const uint32_t ea = (av >> 10) & 31u, eb = (bv >> 10) & 31u;
            if (ea != 31u && eb != 31u)
            {
                const uint32_t m = ((av & 1023u) | (ea ? 1024u : 0u)) * ((bv & 1023u) | (eb ? 1024u : 0u));
                const int e = (int)(ea ? ea : 1u) + (int)(eb ? eb : 1u) - 50;
                const bool sg = ((av ^ bv) >> 15) & 1u;
                const bool z = m == 0;
                MxAcc<4> &a = d.s;
                a.zmix = a.zmix || (z && a.zset && a.zsign != sg);
                a.zsign = (z && !a.zset) ? sg : a.zsign;
                a.zset = a.zset || z;
                a.nz = a.nz || !z;
                const int off = e + 48, wi = off >> 5, sh = off & 31;
                const uint64_t v = (uint64_t)m << sh;
                const uint32_t lo = (uint32_t)v, hi = (uint32_t)(v >> 32), x = sg ? 0xFFFFFFFFu : 0u;
                uint64_t c = sg ? 1 : 0;
                MX_UNROLL for (int j = 0; j < 4; j++)
                {
                    const uint32_t t = j == wi ? lo : j == wi + 1 ? hi : 0u;
                    const uint32_t addend = j < wi ? x : (t ^ x);
                    const uint64_t r = (uint64_t)a.w[j] + addend + c;
                    a.w[j] = (uint32_t)r;
                    c = r >> 32;
                }
                return;
            }
        }
        if (mxd_fast(cf) && !block && cf.at <= MX_TF32 && cf.bt <= MX_TF32)
        {
            // f16, bf16 and tf32 convert to binary32 exactly and their products are exact in it (at most 11 + 11
            // significant bits) unless below 2^-149: the hardware product, rounded once like mx_tof
            mx_fsum_add(d.fs, d.fe, mx_elemf32(cf.at, av) * mx_elemf32(cf.bt, bv));
            return;
        }
        MxF p = mx_mul(mx_elemF(cf.at, av), mx_elemF(cf.bt, bv));
        if (block)
        {
            p = mx_mul(p, mx_scale(cf.e43, sa));
            p = mx_mul(p, mx_scale(cf.e43, sb));
        }
        if (mxd_fast(cf))
        {
            mx_fsum_add(d.fs, d.fe, mx_tof(p));
            return;
        }
        if (d.small)
            mxa_addF(d.s, p);
        else
            mxa_addF(d.f, p);
    }
    MX_INL uint32_t mxd_result(MxDot &d, const MxCfg &cf, bool block, int ewd)
    {
        if (mx_isint(cf.at))
        {
            int64_t acc = d.iacc;
            if (cf.sat && cf.at != MX_B1)
                acc = acc < -2147483648ll ? -2147483648ll : acc > 2147483647ll ? 2147483647ll : acc;
            return (uint32_t)acc;
        }
        if (d.pair && ewd == 16)
        {
            d.bad = d.bad || !mx_pair16_ok(d.hi, d.lo, d.m);
            return mx_pair_f16_sel(d.hi, d.lo);
        }
        if (d.pair)
        {
            d.bad = !mx_xfin(d.hi, d.lo, d.m) || d.bad;
            return __builtin_bit_cast(uint32_t, d.hi);
        }
        if (mxd_fast(cf))
            return mx_fsum_result(d.fs, d.fe, ewd == 16 && !block);
        if (d.small)
        {
            if (ewd == 16) return (uint32_t)mxa_round(d.s, 11, 5, 16, cf.rnd, cf.sat);
            return (uint32_t)mxa_round(d.s, 24, 8, 32, cf.rnd, cf.sat);
        }
        if (block) return (uint32_t)mxa_round(d.f, 24, 8, 32, 0, false);
        if (ewd == 16) return (uint32_t)mxa_round(d.f, 11, 5, 16, cf.rnd, cf.sat);
        return (uint32_t)mxa_round(d.f, 24, 8, 32, cf.rnd, cf.sat);
    }

    // ---------------------------------------------------------------- the generic mma
    // wmma with f16 / bf16 / tf32 elements in strict mode's binary32 pairs or in fast mode. In every wmma shape (M N
    // = 256) the 8 C elements of lane l are one row r, columns c0 .. c0 + 7 (mx_wmPos); with K a multiple of the
    // elements an A fragment holds, A[r][k] is a fixed register of the lane mx_wmInv names, so each A word of row r
    // is one shuffle, and each B word (k, c0 + w perb ..) one shuffle per register it can be in (c0 differs between
    // lanes), instead of mx_fetch8's shuffle of every register for every product. k is outermost with the 8 sums
    // live; each sum adds its products in mx_mma_t's order (k ascending), so the results are the same. Fast mode
    // takes it only where mx_wmma_gran holds in every lane (otherwise the loop of mx_mma_t, with its tests).
    MX_INL bool mx_wmma_flt_ok(const MxCfg &cf)
    {
        if (cf.kind != 2 || cf.at > MX_TF32 || cf.bt > MX_TF32 || cf.M * cf.N != 256 || cf.N % 8 != 0) return false;
        const int nelA = cf.na * (32 / mx_ew(cf.at));
        return nelA > 0 && cf.K % nelA == 0 && cf.K <= 16;
    }
    // fast mode: every element of the lane's fragments a multiple of 2^-126 apart from zero as in mx_mma_h_fast (bf16
    // zero or >= 2^-56, tf32 >= 2^-53, f16 always, an f32 C zero or >= 2^-103), so that no product, partial sum or
    // rounding error is subnormal and the sums need no tests (the same results); voted over the warp
    MX_INL bool mx_reg_gran(int t, uint32_t w)
    {
        if (t == MX_F16) return true;
        if (t == MX_BF16) return mx_bf2_gran(w);
        return mx_elem_gran(t, w);
    }
    MX_INL bool mx_wmma_gran(mx_u32x8 a, mx_u32x8 b, mx_u32x8 c, const MxCfg &cf)
    {
        bool ok = true;
        MX_UNROLL for (int j = 0; j < 8; j++)
        {
            if (j < cf.na) ok = ok & mx_reg_gran(cf.at, a[j]);
            if (j < cf.nbr) ok = ok & mx_reg_gran(cf.bt, b[j]);
            if (mx_cdew(cf.ct) == 32) ok = ok & mx_f32_gran(c[j]);
        }
        return ok;
    }
    // the smallest lowest set bit an f16 / bf16 (two a word) or tf32 element of w can have, as the exponent field
    // E, or E - 1 for a power of two ((v - 1) >> width), less mx_wlowb (bias and width); huge for zeros, which
    // add nothing (unsigned)
    MX_INL uint32_t mx_wlowe(int t, uint32_t w)
    {
        if (t == MX_TF32) return ((w & 0x7FFFFFFFu) - 1u) >> 23;
        const int sh = t == MX_BF16 ? 7 : 10;
        const uint32_t x = ((w & 0x7FFFu) - 1u) >> sh, y = (((w >> 16) & 0x7FFFu) - 1u) >> sh;
        return x < y ? x : y;
    }
    MX_INL int mx_wlowb(int t) { return t == MX_TF32 ? 137 : t == MX_BF16 ? 134 : 25; }
    MX_INL mx_u32x8 mx_wmma_flt(mx_u32x8 a, mx_u32x8 b, mx_u32x8 c, const MxCfg &cf, bool pair, bool nd, bool &bad,
                                bool xl = false)
    {
        const int l = mx_lane();
        const int M = cf.M, N = cf.N, K = cf.K;
        const int ewa = mx_ew(cf.at), ewb = mx_ew(cf.bt);
        const int pera = 32 / ewa, perb = 32 / ewb;
        const int ewc = mx_cdew(cf.ct), ewd = mx_cdew(cf.dt);
        const int perc = 32 / ewc, perd = 32 / ewd;
        const int nelA = cf.na * pera, nelB = cf.nbr * perb;
        const uint32_t ma = mx_mask(ewa), mb = mx_mask(ewb);
        int r, c0;
        mx_wmPos(M, N, 8, l, 0, r, c0);
        MxDot dot[8];
        MX_UNROLL for (int i = 0; i < 8; i++)
            mxd_init(dot[i], cf, (mx_pick8(c, i / perc) >> (ewc * (i % perc))) & mx_mask(ewc), ewc, pair, xl);
        // row r of A: word w holds k = w pera .. w pera + pera - 1
        uint32_t aw[16];
        MX_UNROLL for (int w = 0; w < 16; w++)
        {
            if (w * pera < K)
            {
                int la, ia;
                mx_wmInv(M * K, nelA, r * K + w * pera, la, ia);
                aw[w] = mx_shfl(mx_pick8(a, ((w * pera) % nelA) / pera), la);
            }
        }
        MX_UNROLL for (int k = 0; k < 16; k++)
        {
            if (k < K)
            {
                const uint32_t av = (aw[k / pera] >> (ewa * (k % pera))) & ma;
                MX_UNROLL for (int w = 0; w < 8; w++)
                {
                    if (w * perb < 8)
                    {
                        // B (k, c0 + w perb): lane lb, register ib / perb, which depends on c0
                        int lb, ib;
                        mx_wmInv(K * N, nelB, k * N + c0 + w * perb, lb, ib);
                        const int rb = ib / perb;
                        uint32_t bw = 0;
                        MX_UNROLL for (int j = 0; j < 8; j++)
                        {
                            bool need = false;
                            MX_UNROLL for (int cc = 0; cc < 64; cc += 8)
                                need = need || (cc < N && ((k * N + cc + w * perb) % nelB) / perb == j);
                            if (j < cf.nbr && need)
                            {
                                const uint32_t v = mx_shfl(mx_pick8(b, j), lb);
                                bw = rb == j ? v : bw;
                            }
                        }
                        MX_UNROLL for (int e = 0; e < perb; e++)
                        {
                            MxDot &dt = dot[w * perb + e];
                            const uint32_t bv = (bw >> (ewb * e)) & mb;
                            if (pair || !nd)
                                mxd_add(dt, cf, av, bv, false, 0, 0);
                            else
                            {
                                // mx_fsum_add without subnormal tests (mx_wmma_gran)
                                const float q = __zluda_nd_fmul_f32(mx_elemf32(cf.at, av), mx_elemf32(cf.bt, bv));
                                const float t = __zluda_nd_fadd_f32(dt.fs, q), bp = __zluda_nd_fsub_f32(t, dt.fs);
                                dt.fe = __zluda_nd_fadd_f32(dt.fe, __zluda_nd_fadd_f32(
                                    __zluda_nd_fsub_f32(dt.fs, __zluda_nd_fsub_f32(t, bp)), __zluda_nd_fsub_f32(q, bp)));
                                dt.fs = t;
                            }
                        }
                    }
                }
            }
        }
        mx_u32x8 d = {0, 0, 0, 0, 0, 0, 0, 0};
        const bool bad0 = bad;
        bool pre[8], post[8];
        MX_UNROLL for (int i = 0; i < 8; i++)
        {
            pre[i] = dot[i].bad;
            const uint32_t res = mxd_result(dot[i], cf, false, ewd);
            post[i] = dot[i].bad;
            bad = bad || dot[i].bad;
            d = mx_put8(d, i / perd, mx_pick8(d, i / perd) | ((res & mx_mask(ewd)) << (ewd * (i % perd))));
        }
        if (pair && !xl && (uint32_t)air_simd_ballot(bad) != 0u)
        {
            // a sum near a rounding boundary (an exact tie): lo is exact (mx_h_granule) where its bound is below a
            // power of two G of which C and every product of the dot is a multiple: from this lane's row of A (the
            // outputs' one; fetched again) and every B element of the warp (any lane's registers: a superset of the
            // columns'), and C. Not where C or an element failed its test (pre), or G would be below 2^-126
            uint32_t ra = 0xFFFFFFFFu, rb = 0xFFFFFFFFu;
            MX_UNROLL for (int w = 0; w < 16; w++)
            {
                if (w * pera < K)
                {
                    int la, ia;
                    mx_wmInv(M * K, nelA, r * K + w * pera, la, ia);
                    ra = mx_umin(ra, mx_wlowe(cf.at, mx_shfl(mx_pick8(a, ((w * pera) % nelA) / pera), la)));
                }
            }
            MX_UNROLL for (int j = 0; j < 8; j++)
                if (j < cf.nbr) rb = mx_umin(rb, mx_wlowe(cf.bt, mx_pick8(b, j)));
            rb = air_simd_min_u32(rb);
            const int64_t pe = (int64_t)ra + (int64_t)rb - mx_wlowb(cf.at) - mx_wlowb(cf.bt);
            bad = bad0;
            MX_UNROLL for (int i = 0; i < 8; i++)
            {
                const uint32_t cv = (mx_pick8(c, i / perc) >> (ewc * (i % perc))) & mx_mask(ewc);
                const int64_t ce = ewc == 16 ? (int64_t)(((cv & 0x7FFFu) - 1u) >> 10) - 25
                                             : (int64_t)(((cv & 0x7FFFFFFFu) - 1u) >> 23) - 150;
                int64_t ge = pe < ce ? pe : ce;
                ge = ge > 127 ? 127 : ge;
                const float gr = __builtin_bit_cast(float, (uint32_t)(ge < -126 ? 0 : ge + 127) << 23);
                const bool ok = !post[i] || (!pre[i] && __zluda_nd_fmul_f32(dot[i].m, 0x1p-17f) < gr);
                bad = bad || !ok;
            }
        }
        return d;
    }
    // pair: strict mode's binary32-pair sums (see mx_mma), bad set where one was not exact
    MX_INL mx_u32x8 mx_mma_t(mx_u32x8 a, mx_u32x8 b, mx_u32x8 c, mx_u32x4 x, uint32_t ctl0, uint32_t ctl1, bool pair,
                             bool &bad, bool pregran = false, bool xl = false)
    {
        MxCfg cf = mx_cfg(ctl0, ctl1, x[3]);
        cf.pregran = pregran;
        if (mx_wmma_flt_ok(cf))
        {
            if (pair)
                return mx_wmma_flt(a, b, c, cf, true, false, bad, xl);
            // f16 products are never subnormal: the sums with their tests cost little there, and the vote's fallback
            // loop would only add registers (wmma f16 tile loop 148 -> 174 us with it)
            if (mxd_fast(cf) && cf.at == MX_F16 && cf.bt == MX_F16)
                return mx_wmma_flt(a, b, c, cf, false, false, bad);
            if (mxd_fast(cf) && (uint32_t)air_simd_ballot(!mx_wmma_gran(a, b, c, cf)) == 0u)
                return mx_wmma_flt(a, b, c, cf, false, true, bad);
        }
        const int l = mx_lane();
        const int M = cf.M, N = cf.N, K = cf.K;
        const int ewa = mx_ew(cf.at), ewb = mx_ew(cf.bt);
        const int pera = 32 / ewa, perb = 32 / ewb;
        const bool m884 = cf.kind == 1, wm = cf.kind == 2;
        const bool sparse = cf.kind == 3 || cf.kind == 5, block = cf.kind == 4 || cf.kind == 5;
        const int ewc = mx_cdew(cf.ct), ewd = mx_cdew(cf.dt);
        const int perc = 32 / ewc, perd = 32 / ewd;
        const int nelC = m884 ? 8 : M * N / 32;
        const uint32_t ma = mx_mask(ewa), mb = mx_mask(ewb);
        // block scales: rows g, g + 8 and columns 2q, 2q + 1 of this lane (mmabs_core)
        uint32_t sar0 = 0, sar1 = 0, sbc0 = 0, sbc1 = 0;
        if (block)
        {
            int g = l >> 2, q = l & 3;
            sar0 = mx_shfl(x[1], g * 4 + 2 * cf.tidA);
            sar1 = mx_shfl(x[1], g * 4 + 2 * cf.tidA + 1);
            sbc0 = mx_shfl(x[2], 8 * q + cf.tidB);
            sbc1 = mx_shfl(x[2], 8 * q + 4 + cf.tidB);
        }
        const int blk = block ? K / (cf.nb ? cf.nb : 1) : 1;
        mx_u32x8 d = {0, 0, 0, 0, 0, 0, 0, 0};
        for (int i = 0; i < nelC; i++)
        {
            int r, cc;
            if (m884) mx_posC884(ewd, l, i, r, cc);
            else if (wm) mx_wmPos(M, N, nelC, l, i, r, cc);
            else mx_posC(M, l, i, r, cc);
            uint32_t cv;
            if (m884 && cf.ct != cf.dt)
            {
                int ln, ci;
                mx_invC884(ewc, r, cc, ln, ci);
                cv = (mx_fetch8(c, 8 / perc, ln, ci / perc) >> (ewc * (ci % perc))) & mx_mask(ewc);
            }
            else
                cv = (mx_pick8(c, i / perc) >> (ewc * (i % perc))) & mx_mask(ewc);
            MxDot dot;
            mxd_init(dot, cf, cv, ewc, pair, xl);
            const uint32_t sa = (r >= 8) ? sar1 : sar0, sb = (cc & 1) ? sbc1 : sbc0;
            if (m884)
            {
                int Q = r >> 3, rr = r & 7, Qb = cc >> 3, nn = cc & 7;
                for (int k = 0; k < 4; k++)
                {
                    int la, ia, lb, ib;
                    if (cf.acol) { la = 16 * (rr >> 2) + 4 * Q + k; ia = rr & 3; }
                    else { la = 16 * (rr >> 2) + 4 * Q + (rr & 3); ia = k; }
                    if (cf.bcol) { lb = 16 * (nn >> 2) + 4 * Qb + (nn & 3); ib = k; }
                    else { lb = 16 * (nn >> 2) + 4 * Qb + k; ib = nn & 3; }
                    uint32_t av = (mx_fetch8(a, 2, la, ia >> 1) >> (16 * (ia & 1))) & 0xFFFF;
                    uint32_t bv = (mx_fetch8(b, 2, lb, ib >> 1) >> (16 * (ib & 1))) & 0xFFFF;
                    mxd_add(dot, cf, av, bv, false, 0, 0);
                }
            }
            else if (wm)
            {
                const int nelA = cf.na * pera, nelB = cf.nbr * perb;
                for (int k = 0; k < K; k++)
                {
                    int la, ia, lb, ib;
                    mx_wmInv(M * K, nelA, r * K + k, la, ia);
                    mx_wmInv(K * N, nelB, k * N + cc, lb, ib);
                    uint32_t av = (mx_fetch8(a, cf.na, la, ia / pera) >> (ewa * (ia % pera))) & ma;
                    uint32_t bv = (mx_fetch8(b, cf.nbr, lb, ib / perb) >> (ewb * (ib % perb))) & mb;
                    mxd_add(dot, cf, av, bv, false, 0, 0);
                }
            }
            else if (sparse)
            {
                // A from its compressed values and metadata (spFillAll), B dense
                const int t = cf.at, ewt = ewa;
                const int nz = t == MX_TF32 ? 1 : ewt == 4 ? 4 : 2;
                const int cw = t == MX_TF32 ? 2 : ewt == 4 ? 8 : 4;
                const int nch = K / cw;
                const int g = l >> 2, rh = r >> 3;
                for (int ch = 0; ch < nch; ch++)
                {
                    int tg, u;
                    if (ewt >= 16) { tg = ch & 3; u = 2 * (ch >> 2) + rh; }
                    else { tg = (ch & 7) >> 1; u = (ch & 1) | (rh << 1) | ((ch >> 3) << 2); }
                    int ln, bo;
                    if (nch == 4) { ln = cf.sel; bo = 16 * rh + 4 * ch; }
                    else if (nch == 8 && ewt >= 16) { ln = 2 * cf.sel + (ch >> 2); bo = 16 * rh + 4 * (ch & 3); }
                    else if (nch == 8) { ln = 2 * cf.sel + rh; bo = 4 * ch; }
                    else { ln = 2 * (ch >> 3) + rh; bo = 4 * (ch & 7); }
                    uint32_t nib = (mx_shfl(x[0], 4 * g + ln) >> bo) & 15;
                    int i0 = u * nz;
                    uint32_t areg = mx_shfl(mx_pick8(a, i0 / pera), 4 * g + tg);
                    int sub0 = i0 % pera;
                    for (int p = 0; p < cw; p++)
                    {
                        uint32_t av = 0;
                        for (int j = 0; j < nz; j++)
                        {
                            int sp;
                            if (t == MX_TF32) sp = (int)((nib & 3) >> 1);
                            else if (ewt == 4) sp = 2 * (int)((nib >> (2 * (j >> 1))) & 3) + (j & 1);
                            else sp = (int)((nib >> (2 * j)) & 3);
                            if (sp == p) av = (areg >> (ewa * (sub0 + j))) & ma;
                        }
                        int k = cw * ch + p;
                        int wb = (k * ewb) >> 5, lb, rb;
                        mx_invB(cc, wb, lb, rb);
                        uint32_t bv = (mx_shfl(mx_pick8(b, rb), lb) >> ((k * ewb) & 31)) & mb;
                        int jb = k / blk;
                        mxd_add(dot, cf, av, bv, block, (sa >> (8 * (cf.bidA + jb))) & 255,
                                (sb >> (8 * (cf.bidB + jb))) & 255);
                    }
                }
            }
            else
            {
                // dense: 32-bit units of row r of A and column cc of B
                const int nw = (K * ewa) >> 5;
                for (int w = 0; w < nw; w++)
                {
                    int la, ra, lb, rb;
                    mx_invA(M, r, w, la, ra);
                    uint32_t aw = mx_shfl(mx_pick8(a, ra), la);
                    if (ewa == ewb)
                    {
                        mx_invB(cc, w, lb, rb);
                        uint32_t bw = mx_shfl(mx_pick8(b, rb), lb);
                        if (cf.at == MX_B1)
                        {
                            uint32_t v = (cf.bop == 2) ? (aw & bw) : (aw ^ bw);
                            dot.iacc += __builtin_popcount(v);
                            continue;
                        }
                        for (int j = 0; j < pera; j++)
                        {
                            int k = w * pera + j, jb = k / blk;
                            mxd_add(dot, cf, (aw >> (ewa * j)) & ma, (bw >> (ewb * j)) & mb, block,
                                    (sa >> (8 * (cf.bidA + jb))) & 255, (sb >> (8 * (cf.bidB + jb))) & 255);
                        }
                    }
                    else
                    {
                        for (int j = 0; j < pera; j++)
                        {
                            int k = w * pera + j, jb = k / blk;
                            int wb = (k * ewb) >> 5;
                            mx_invB(cc, wb, lb, rb);
                            uint32_t bv = (mx_shfl(mx_pick8(b, rb), lb) >> ((k * ewb) & 31)) & mb;
                            mxd_add(dot, cf, (aw >> (ewa * j)) & ma, bv, block,
                                    (sa >> (8 * (cf.bidA + jb))) & 255, (sb >> (8 * (cf.bidB + jb))) & 255);
                        }
                    }
                }
            }
            uint32_t res = mxd_result(dot, cf, block, ewd);
            bad = bad || dot.bad;
            int rg = i / perd;
            d = mx_put8(d, rg, mx_pick8(d, rg) | ((res & mx_mask(ewd)) << (ewd * (i % perd))));
        }
        return d;
    }
    // Strict mode, f16 / bf16 / tf32 elements with f32 accumulators (round to nearest, no .satfinite, no block
    // scales): first every result element as C plus its products summed in binary32 pairs (mx_xaccm, as
    // mx_mma_h_strict), exact where no lane's check failed (a ballot); otherwise the exact accumulators.
    MX_INL mx_u32x8 mx_mma(mx_u32x8 a, mx_u32x8 b, mx_u32x8 c, mx_u32x4 x, uint32_t ctl0, uint32_t ctl1)
    {
        const MxCfg cf = mx_cfg(ctl0, ctl1, x[3]);
        bool bad = false;
        if (!__zluda_fp_fast && cf.at <= MX_TF32 && cf.bt <= MX_TF32 && cf.ct <= 1 && cf.dt <= 1 && !cf.sat &&
            cf.rnd == 0 && cf.kind != 4 && cf.kind != 5)
        {
            // wmma with bf16 / tf32 elements: the pair sums' element tests once, on the lane's own A and B registers
            // rather than on each product's elements; every element is some lane's and is used by some product, so
            // the vote below is the same (wmma bf16 strict 183.6 -> 121.8 us). Not f16, which has none.
            const bool pre = mx_wmma_flt_ok(cf) && !(cf.at == MX_F16 && cf.bt == MX_F16);
            if (pre)
            {
                bool g = true;
                MX_UNROLL for (int j = 0; j < 8; j++)
                {
                    if (j < cf.na) g = g & mx_reg_gran(cf.at, a[j]);
                    if (j < cf.nbr) g = g & mx_reg_gran(cf.bt, b[j]);
                }
                bad = !g;
            }
            const bool bad0 = bad;
            const mx_u32x8 d = mx_mma_t(a, b, c, x, ctl0, ctl1, true, bad, pre);
            if ((uint32_t)air_simd_ballot(bad) == 0u)
                return d;
            // a tie in some lane: lo summed exactly (mx_xaccx), before the exact accumulators
            bad = bad0;
            const mx_u32x8 d2 = mx_mma_t(a, b, c, x, ctl0, ctl1, true, bad, pre, true);
            if ((uint32_t)air_simd_ballot(bad) == 0u)
                return d2;
        }
        return mx_mma_t(a, b, c, x, ctl0, ctl1, false, bad);
    }

    mx_u32x8 FUNC(mma_gen)(mx_u32x8 a, mx_u32x8 b, mx_u32x8 c, mx_u32x4 x, uint32_t ctl0, uint32_t ctl1)
    {
        return mx_mma(a, b, c, x, ctl0, ctl1);
    }

    // ---------------------------------------------------------------- .f64: chains of f64 fmas
    MX_INL void mx_dec64(uint64_t b, int &cls, bool &s, uint64_t &m, int &e)
    {
        s = b >> 63;
        uint32_t E = (b >> 52) & 2047;
        uint64_t f = b & ((1ull << 52) - 1);
        cls = 0;
        if (E == 2047) { cls = f ? 2 : 1; m = 0; e = 0; return; }
        if (E == 0) { m = f; e = -1074; return; }
        m = f | (1ull << 52);
        e = (int)E - 1075;
    }
    // fma(a, b, c) rounded once with the mode (fpFma of ieee.sail; NaN results are canonical)
    MX_INL uint64_t mx_fma64(uint64_t a, uint64_t b, uint64_t c, int rnd)
    {
        int ca, cb, cc, ea, eb, ec;
        bool sa, sb, sc;
        uint64_t ma, mb, mc;
        mx_dec64(a, ca, sa, ma, ea);
        mx_dec64(b, cb, sb, mb, eb);
        mx_dec64(c, cc, sc, mc, ec);
        const uint64_t NaN = 0x7FFFFFFFFFFFFFFFull;
        bool sp = sa != sb;
        if (ca == 2 || cb == 2 || cc == 2) return NaN;
        if (ca == 1 || cb == 1)
        {
            if ((ca == 0 && ma == 0) || (cb == 0 && mb == 0)) return NaN;
            if (cc == 1 && sc != sp) return NaN;
            return (sp ? (1ull << 63) : 0) | 0x7FF0000000000000ull;
        }
        if (cc == 1) return c;
        bool pz = ma == 0 || mb == 0;
        if (pz && mc == 0) return ((sp == sc) ? sp : (rnd == 2)) ? (1ull << 63) : 0;
        if (pz) return c;
        uint32_t pm[4];
        {
            uint64_t a0 = (uint32_t)ma, a1 = ma >> 32, b0 = (uint32_t)mb, b1 = mb >> 32;
            uint64_t p00 = a0 * b0, p01 = a0 * b1, p10 = a1 * b0, p11 = a1 * b1;
            uint64_t mid = (p00 >> 32) + (uint32_t)p01 + (uint32_t)p10;
            pm[0] = (uint32_t)p00;
            pm[1] = (uint32_t)mid;
            uint64_t hi = (mid >> 32) + (p01 >> 32) + (p10 >> 32) + p11;
            pm[2] = (uint32_t)hi;
            pm[3] = (uint32_t)(hi >> 32);
        }
        int ep = ea + eb;
        int topP = ep + 106, topC = ec + 53;
        int top = topP > topC ? topP : topC;
        MxAcc<10> acc;
        mxa_init(acc, top - 300);
        uint32_t cm[4] = {(uint32_t)mc, (uint32_t)(mc >> 32), 0, 0};
        if (mc != 0) mxa_add128(acc, sc, cm, ec);
        mxa_add128(acc, sp, pm, ep);
        return mxa_round(acc, 53, 11, 64, rnd, false);
    }

    mx_u64x4 FUNC(mma_f64)(mx_u64x8 a, mx_u64x4 b, mx_u64x4 c, uint32_t ctl0, uint32_t ctl1)
    {
        const MxCfg cf = mx_cfg(ctl0, ctl1, 0);
        const int l = mx_lane();
        const int M = cf.M, N = cf.N, K = cf.K;
        const bool wm = cf.kind == 2;
        const int nelA = M * K / 32, nelB = K * N / 32, nelC = M * N / 32;
        mx_u64x4 d = {0, 0, 0, 0};
        for (int i = 0; i < nelC; i++)
        {
            int r, cc;
            if (wm) mx_wmPos(M, N, nelC, l, i, r, cc);
            else mx_posC(M, l, i, r, cc);
            uint64_t acc = mx_pick4_64(c, i);
            for (int k = 0; k < K; k++)
            {
                uint64_t av, bv;
                if (wm)
                {
                    int la, ia, lb, ib;
                    mx_wmInv(M * K, nelA, r * K + k, la, ia);
                    mx_wmInv(K * N, nelB, k * N + cc, lb, ib);
                    av = mx_fetch8_64(a, nelA, la, ia);
                    bv = mx_fetch4_64(b, nelB, lb, ib);
                }
                else
                {
                    int la, ra, lb, rb;
                    mx_invA(M, r, k, la, ra);
                    mx_invB(cc, k, lb, rb);
                    av = mx_shfl64(mx_pick8_64(a, ra), la);
                    bv = mx_shfl64(mx_pick4_64(b, rb), lb);
                }
                acc = mx_fma64(av, bv, acc, cf.rnd);
            }
            MX_UNROLL for (int j = 0; j < 4; j++) d[j] = (i == j) ? acc : d[j];
        }
        return d;
    }

    // ---------------------------------------------------------------- the grammar's mma forms
    MX_INL mx_u32x8 mx_mma_m16n8(mx_u32x4 a4, mx_u32x2 b2, mx_u32x4 c4, uint32_t at, uint32_t k, uint32_t cd)
    {
        mx_u32x8 a = {a4[0], a4[1], a4[2], a4[3], 0, 0, 0, 0};
        mx_u32x8 b = {b2[0], b2[1], 0, 0, 0, 0, 0, 0};
        mx_u32x8 c = {c4[0], c4[1], c4[2], c4[3], 0, 0, 0, 0};
        mx_u32x4 x = {0, 0, 0, 4u | (2u << 4) | (4u << 8) | (4u << 12)};
        uint32_t ctl0 = k | (16u << 9) | (8u << 15) | (at << 21) | (at << 25);
        uint32_t ctl1 = cd | (cd << 2);
        return mx_mma(a, b, c, x, ctl0, ctl1);
    }
    MX_INL mx_u32x4 mx_mma_h_strict(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c, bool bf, int K, bool f32acc);
    mx_f32x4 FUNC(mma_sync_aligned_m16n8k16_row_col_f32_f16_f16_f32)(mx_u32x4 a, mx_u32x2 b, mx_f32x4 c)
    {
        return __builtin_bit_cast(mx_f32x4, mx_mma_h_strict(a, b, __builtin_bit_cast(mx_u32x4, c), false, 16, true));
    }
    mx_f32x4 FUNC(mma_sync_aligned_m16n8k16_row_col_f32_bf16_bf16_f32)(mx_u32x4 a, mx_u32x2 b, mx_f32x4 c)
    {
        return __builtin_bit_cast(mx_f32x4, mx_mma_h_strict(a, b, __builtin_bit_cast(mx_u32x4, c), true, 16, true));
    }
    // The plain f16 / bf16 forms, m16n8k8 / m16n8k16 .row.col with f32 or f16 accumulators (ptx_parser
    // helper_table/matrix.rs): mma_m16n8_h_k<K>_<a>_<cd>(A, B, C) on the fragments as 32-bit words (A padded to 4,
    // B to 2, C / D to 4). Strict mode computes them exactly (mx_mma); in the fast modes air_lower.cpp calls the
    // _fast twins: the products of f16 / bf16 values are exact in binary32, summed onto C in k order with each
    // addition's rounding error kept (TwoSum) and added back once at the end, so cancellation costs about an ulp
    // (the exact path rounds the whole sum once); f16 accumulators are rounded to f16 at the end.
    // Lane (g = lane / 4, t = lane % 4) holds D rows g and g + 8, columns 2t and 2t + 1; the A rows come from lanes
    // 4g + j, the B columns 2t and 2t + 1 from lanes 8t + j and 8t + 4 + j (j = 0..3), whose A registers hold
    // k = 2j, 2j + 1 (row g, row g + 8, then for K = 16 the same at k + 8) and B registers k = 2j, 2j + 1 (k + 8).
    MX_INL mx_u32x4 mx_mma_h_exact(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c, uint32_t at, uint32_t k, uint32_t cd)
    {
        const uint32_t na = k == 16 ? 4 : 2, nb = k == 16 ? 2 : 1, nc = cd == 1 ? 4 : 2;
        mx_u32x8 a8 = {a[0], a[1], a[2], a[3], 0, 0, 0, 0};
        mx_u32x8 b8 = {b[0], b[1], 0, 0, 0, 0, 0, 0};
        mx_u32x8 c8 = {c[0], c[1], c[2], c[3], 0, 0, 0, 0};
        mx_u32x4 x = {0, 0, 0, na | (nb << 4) | (nc << 8) | (nc << 12)};
        uint32_t ctl0 = k | (16u << 9) | (8u << 15) | (at << 21) | (at << 25);
        uint32_t ctl1 = cd | (cd << 2);
        bool bad = false;
        mx_u32x8 d = mx_mma_t(a8, b8, c8, x, ctl0, ctl1, false, bad);
        return (mx_u32x4){d[0], d[1], d[2], d[3]};
    }
    MX_INL float mx_hlo(uint32_t v, bool bf) { return bf ? __builtin_bit_cast(float, v << 16) : (float)__builtin_bit_cast(_Float16, (uint16_t)v); }
    MX_INL float mx_hhi(uint32_t v, bool bf) { return bf ? __builtin_bit_cast(float, v & 0xFFFF0000u) : (float)__builtin_bit_cast(_Float16, (uint16_t)(v >> 16)); }
    MX_INL uint32_t mx_hpack(float lo, float hi)
    {
        return (uint32_t)__builtin_bit_cast(uint16_t, (_Float16)lo) | ((uint32_t)__builtin_bit_cast(uint16_t, (_Float16)hi) << 16);
    }
    // binary32 operations, with nd those whose operands and results are never subnormal (__zluda_nd_*: no
    // keep-denormals tests)
    MX_INL float mx_fadd2(bool nd, float a, float b) { return nd ? __zluda_nd_fadd_f32(a, b) : a + b; }
    MX_INL float mx_fsub2(bool nd, float a, float b) { return nd ? __zluda_nd_fsub_f32(a, b) : a - b; }
    MX_INL float mx_fmul2(bool nd, float a, float b) { return nd ? __zluda_nd_fmul_f32(a, b) : a * b; }
    // s += p, the rounding error into e (TwoSum)
    MX_INL void mx_acc2(float &s, float &e, float p, bool nd)
    {
        float t = mx_fadd2(nd, s, p), bp = mx_fsub2(nd, t, s);
        float r = mx_fadd2(nd, mx_fsub2(nd, s, mx_fsub2(nd, t, bp)), mx_fsub2(nd, p, bp));
        s = t;
        e = mx_fadd2(nd, e, r);
    }
    // d[r] += A row (g, g + 8) . B column (2t, 2t + 1) over the 2 k of each A / B word pair
    MX_INL void mx_hstep(float *d, float *e, uint32_t ag, uint32_t ag8, uint32_t b0, uint32_t b1, bool bf, bool nd)
    {
        float x0 = mx_hlo(ag, bf), x1 = mx_hhi(ag, bf), y0 = mx_hlo(ag8, bf), y1 = mx_hhi(ag8, bf);
        float p0 = mx_hlo(b0, bf), p1 = mx_hhi(b0, bf), q0 = mx_hlo(b1, bf), q1 = mx_hhi(b1, bf);
        mx_acc2(d[0], e[0], mx_fmul2(nd, x0, p0), nd); mx_acc2(d[0], e[0], mx_fmul2(nd, x1, p1), nd);
        mx_acc2(d[1], e[1], mx_fmul2(nd, x0, q0), nd); mx_acc2(d[1], e[1], mx_fmul2(nd, x1, q1), nd);
        mx_acc2(d[2], e[2], mx_fmul2(nd, y0, p0), nd); mx_acc2(d[2], e[2], mx_fmul2(nd, y1, p1), nd);
        mx_acc2(d[3], e[3], mx_fmul2(nd, y0, q0), nd); mx_acc2(d[3], e[3], mx_fmul2(nd, y1, q1), nd);
    }
    // both bf16 halves of w zero or at least 2^-56 in magnitude (infinities and NaNs included): a multiple of 2^-63
    // (the tests without branches: x == 0 || x >= T is x - 1 >= T - 1 unsigned, and the keys' minimum checks
    // several values with one comparison)
    MX_INL uint32_t mx_bf2_key(uint32_t w) { return mx_umin((w & 0x7FFFu) - 1u, ((w >> 16) & 0x7FFFu) - 1u); }
    MX_INL bool mx_bf2_gran(uint32_t w) { return mx_bf2_key(w) >= (71u << 7) - 1u; }
    // a binary32 zero or at least 2^-103 in magnitude: a multiple of 2^-126
    MX_INL uint32_t mx_f32_key(uint32_t w) { return (w & 0x7FFFFFFFu) - 1u; }
    MX_INL bool mx_f32_gran(uint32_t w) { return mx_f32_key(w) >= (24u << 23) - 1u; }
    // (bf) every bf16 of A / B and (f32acc) every binary32 C of an m16n8k8 / m16n8k16 fragment granular
    MX_INL bool mx_h_gran(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c, int K, bool f32acc, bool bf = true)
    {
        uint32_t kb = 0xFFFFFFFFu;
        if (bf)
            kb = mx_umin(mx_umin(mx_bf2_key(a[0]), mx_bf2_key(a[1])), mx_bf2_key(b[0]));
        if (bf && K == 16)
            kb = mx_umin(kb, mx_umin(mx_umin(mx_bf2_key(a[2]), mx_bf2_key(a[3])), mx_bf2_key(b[1])));
        uint32_t kc = 0xFFFFFFFFu;
        if (f32acc)
            kc = mx_umin(mx_umin(mx_f32_key(c[0]), mx_f32_key(c[1])), mx_umin(mx_f32_key(c[2]), mx_f32_key(c[3])));
        return (kb >= (71u << 7) - 1u) & (kc >= (24u << 23) - 1u);
    }
    MX_INL mx_u32x4 mx_mma_h_sum(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c, bool bf, int K, bool f32acc, bool nd);
    // bf16: the products are exact in binary32 but may be subnormal, so every operation of the sum would test for
    // subnormals. Where every element of the warp's A and B is zero or at least 2^-56 and every C zero or at least
    // 2^-103 (a vote), all products, partial sums and rounding errors are multiples of 2^-126, never subnormal: the
    // sum without tests (f16 products are multiples of 2^-48 anyway). Otherwise (tiny values) the generic mma, its
    // compensated sum one product at a time with the tests (an unrolled sum with them was 4 times the code, the exact
    // sum twice the registers).
    MX_INL mx_u32x4 mx_mma_h_fast(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c, bool bf, int K, bool f32acc)
    {
        if (!bf)
            return mx_mma_h_sum(a, b, c, bf, K, f32acc, false);
        if ((uint32_t)air_simd_ballot(!mx_h_gran(a, b, c, K, f32acc)) != 0u)
            return mx_mma_h_exact(a, b, c, MX_BF16, (uint32_t)K, f32acc ? 1u : 0u);
        return mx_mma_h_sum(a, b, c, bf, K, f32acc, true);
    }
    MX_INL mx_u32x4 mx_mma_h_sum(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c, bool bf, int K, bool f32acc, bool nd)
    {
        const int l = mx_lane(), g = l >> 2, t = l & 3;
        float d[4], e[4] = {0, 0, 0, 0};
        if (f32acc)
        {
            // (the whole vector: clang 18 bit-casts an ext_vector element lvalue c[i] as element 0)
            const mx_f32x4 cf = __builtin_bit_cast(mx_f32x4, c);
            d[0] = cf[0]; d[1] = cf[1]; d[2] = cf[2]; d[3] = cf[3];
        }
        else
        {
            d[0] = mx_hlo(c[0], false); d[1] = mx_hhi(c[0], false);
            d[2] = mx_hlo(c[1], false); d[3] = mx_hhi(c[1], false);
        }
#define MX_HSTEPS(ND)                                                                                                  \
    {                                                                                                                  \
        const int la = 4 * g + j, lb0 = 8 * t + j, lb1 = 8 * t + 4 + j;                                               \
        mx_hstep(d, e, mx_shfl(a[0], la), mx_shfl(a[1], la), mx_shfl(b[0], lb0), mx_shfl(b[0], lb1), bf, ND);          \
        if (K == 16)                                                                                                   \
            mx_hstep(d, e, mx_shfl(a[2], la), mx_shfl(a[3], la), mx_shfl(b[1], lb0), mx_shfl(b[1], lb1), bf, ND);      \
    }
        if (nd)
            MX_UNROLL for (int j = 0; j < 4; j++) MX_HSTEPS(true)
        else
            MX_UNROLL for (int j = 0; j < 4; j++) MX_HSTEPS(false)
#undef MX_HSTEPS
        MX_UNROLL for (int i = 0; i < 4; i++) d[i] = nd ? __zluda_nd_fadd_f32(d[i], e[i]) : d[i] + e[i];
        if (f32acc)
            return __builtin_bit_cast(mx_u32x4, ((mx_f32x4){d[0], d[1], d[2], d[3]}));
        return (mx_u32x4){mx_hpack(d[0], d[1]), mx_hpack(d[2], d[3]), 0, 0};
    }
    // Strict mode: C and the products summed as an unevaluated pair hi + lo of binary32s, each addition's rounding
    // error (TwoSum) added into lo in binary32 with a bound on lo's own rounding (mx_xaccm), and the result's
    // rounding (to binary32 or binary16) checked to be the same for every value within that bound of hi + lo
    // (mx_xfin, mx_pair16_ok; a NaN, from an infinity or an overflow, fails). Where it is in every lane, that is the
    // exact sum's correctly rounded value; with lo zero, hi itself, whose zero has the exact path's sign (-0 only
    // for a sum of -0s). The vote of mx_mma_h_fast keeps every value a multiple of 2^-126 (no subnormals, no tests).
    // A sum near a rounding boundary (ties: common with full-precision data, as in a tile's first mma with C zero)
    // passes where lo is exact after all (mx_h_granule), or else in a second pass with lo summed exactly (mx_xaccx,
    // 12 additions a product instead of 8). Otherwise (tiny or non-finite values, an overflow, lo inexact) the
    // exact mma (bgemm 16 x 8 x 256 tiles: ~330000 -> ~20000 instructions per SIMD group). Strict, us, random
    // full-precision data (cuda_bench CUDA_BENCH_DATA=random) / its exact pattern: one pass with lo exact 73.4 / 38.6
    // (hgemm_mma), 98.1 / 45.3 (bgemm); bounded lo alone 310.4 / 30.1, 988.5 / 37.7; with the granule and the
    // second pass 50.4 / 31.2, 44.4 / 38.8
    MX_INL void mx_hacc(float &d, float &e, float &m, float p, bool xl)
    {
        if (xl)
            mx_xaccx(d, e, m, p);
        else
            mx_xaccm(d, e, m, p);
    }
    MX_INL void mx_hstepx(float *d, float *e, float *m, uint32_t ag, uint32_t ag8, uint32_t b0, uint32_t b1, bool bf,
                          bool xl)
    {
        const float x0 = mx_hlo(ag, bf), x1 = mx_hhi(ag, bf), y0 = mx_hlo(ag8, bf), y1 = mx_hhi(ag8, bf);
        const float p0 = mx_hlo(b0, bf), p1 = mx_hhi(b0, bf), q0 = mx_hlo(b1, bf), q1 = mx_hhi(b1, bf);
        mx_hacc(d[0], e[0], m[0], __zluda_nd_fmul_f32(x0, p0), xl); mx_hacc(d[0], e[0], m[0], __zluda_nd_fmul_f32(x1, p1), xl);
        mx_hacc(d[1], e[1], m[1], __zluda_nd_fmul_f32(x0, q0), xl); mx_hacc(d[1], e[1], m[1], __zluda_nd_fmul_f32(x1, q1), xl);
        mx_hacc(d[2], e[2], m[2], __zluda_nd_fmul_f32(y0, p0), xl); mx_hacc(d[2], e[2], m[2], __zluda_nd_fmul_f32(y1, p1), xl);
        mx_hacc(d[3], e[3], m[3], __zluda_nd_fmul_f32(y0, q0), xl); mx_hacc(d[3], e[3], m[3], __zluda_nd_fmul_f32(y1, q1), xl);
    }
    // per output of mx_mma_h_strict, a power of two G of which C and each product (hence hi, lo and every TwoSum
    // error) is a multiple: the minima of the rows' (quads of lanes) and columns' element exponents (a product's
    // lowest bit is at least the sum of its elements'), and C's; at least 2^-126 (mx_h_gran's vote). lo's distance
    // from the exact error sum is below 2^-17 m (mx_xaccm) and a multiple of G, so lo is exact where that is below G
    MX_INL void mx_h_granule(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c, bool bf, int K, bool f32acc, float *gr)
    {
        const int l = mx_lane(), t = l & 3;
        const int et = bf ? MX_BF16 : MX_F16;
        uint32_t r0 = mx_wlowe(et, a[0]), r1 = mx_wlowe(et, a[1]), cb = mx_wlowe(et, b[0]);
        if (K == 16)
        {
            r0 = mx_umin(r0, mx_wlowe(et, a[2]));
            r1 = mx_umin(r1, mx_wlowe(et, a[3]));
            cb = mx_umin(cb, mx_wlowe(et, b[1]));
        }
        MX_UNROLL for (int x = 1; x <= 2; x <<= 1)
        {
            r0 = mx_umin(r0, mx_shfl(r0, l ^ x));
            r1 = mx_umin(r1, mx_shfl(r1, l ^ x));
            cb = mx_umin(cb, mx_shfl(cb, l ^ x));
        }
        const uint32_t c0 = mx_shfl(cb, 8 * t), c1 = mx_shfl(cb, 8 * t + 4);
        const int bias = 2 * mx_wlowb(et);
        const uint32_t rr[4] = {r0, r0, r1, r1}, cc[4] = {c0, c1, c0, c1};
        MX_UNROLL for (int i = 0; i < 4; i++)
        {
            const uint32_t cv = f32acc ? c[i] : (c[i >> 1] >> (16 * (i & 1)));
            // C's lowest bit: binary32 E - 150, binary16 E - 25 (or one less; zero: none)
            const uint32_t ce = f32acc ? ((cv & 0x7FFFFFFFu) - 1u) >> 23 : ((cv & 0x7FFFu) - 1u) >> 10;
            int64_t ge = (int64_t)rr[i] + (int64_t)cc[i] - bias;
            const int64_t gc = (int64_t)ce - (f32acc ? 150 : 25);
            ge = ge < gc ? ge : gc;
            ge = ge < -126 ? -126 : ge > 127 ? 127 : ge;
            gr[i] = __builtin_bit_cast(float, (uint32_t)(ge + 127) << 23);
        }
    }
    // one pass of the pair sums (xl: lo summed exactly); ok (warp-uniform) where every lane's results are right
    MX_INL mx_u32x4 mx_mma_h_pair(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c, bool bf, int K, bool f32acc, bool xl, bool &ok)
    {
        const int l = mx_lane(), g = l >> 2, t = l & 3;
        const mx_f32x4 cf = __builtin_bit_cast(mx_f32x4, c);
        float d[4] = {cf[0], cf[1], cf[2], cf[3]}, e[4] = {-0.0f, -0.0f, -0.0f, -0.0f};
        if (!f32acc)
        {
            d[0] = mx_hlo(c[0], false); d[1] = mx_hhi(c[0], false);
            d[2] = mx_hlo(c[1], false); d[3] = mx_hhi(c[1], false);
        }
        float mm[4] = {0.0f, 0.0f, 0.0f, 0.0f};
        MX_UNROLL for (int j = 0; j < 4; j++)
        {
            const int la = 4 * g + j, lb0 = 8 * t + j, lb1 = 8 * t + 4 + j;
            mx_hstepx(d, e, mm, mx_shfl(a[0], la), mx_shfl(a[1], la), mx_shfl(b[0], lb0), mx_shfl(b[0], lb1), bf, xl);
            if (K == 16)
                mx_hstepx(d, e, mm, mx_shfl(a[2], la), mx_shfl(a[3], la), mx_shfl(b[1], lb0), mx_shfl(b[1], lb1), bf, xl);
        }
        bool oki[4];
        MX_UNROLL for (int i = 0; i < 4; i++)
            oki[i] = f32acc ? mx_xfin(d[i], e[i], mm[i]) : mx_pair16_ok(d[i], e[i], mm[i]);
        bool okl = oki[0] && oki[1] && oki[2] && oki[3];
        if (!xl && (uint32_t)air_simd_ballot(!okl) != 0u)
        {
            // a sum near a rounding boundary (an exact tie, from data of a narrow range): lo is exact where
            // its bound is below the granule (mx_h_granule), and hi + lo then rounds as the exact sum
            float gr[4];
            mx_h_granule(a, b, c, bf, K, f32acc, gr);
            okl = true;
            MX_UNROLL for (int i = 0; i < 4; i++)
                okl = (oki[i] || __zluda_nd_fmul_f32(mm[i], 0x1p-17f) < gr[i]) && okl;
        }
        ok = (uint32_t)air_simd_ballot(!okl) == 0u;
        if (f32acc)
            return __builtin_bit_cast(mx_u32x4, ((mx_f32x4){d[0], d[1], d[2], d[3]}));
        return (mx_u32x4){mx_pair_f16(d[0], e[0]) | (mx_pair_f16(d[1], e[1]) << 16),
                          mx_pair_f16(d[2], e[2]) | (mx_pair_f16(d[3], e[3]) << 16), 0, 0};
    }
    MX_INL mx_u32x4 mx_mma_h_strict(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c, bool bf, int K, bool f32acc)
    {
        // (f16 accumulators: multiples of 2^-24, as the f16 products are of 2^-48)
        if ((uint32_t)air_simd_ballot(!mx_h_gran(a, b, c, K, f32acc, bf)) == 0u)
        {
            bool ok;
            const mx_u32x4 r = mx_mma_h_pair(a, b, c, bf, K, f32acc, false, ok);
            if (ok)
                return r;
            // a tie the granule did not settle: lo summed exactly, before the exact accumulators
            const mx_u32x4 r2 = mx_mma_h_pair(a, b, c, bf, K, f32acc, true, ok);
            if (ok)
                return r2;
        }
        return mx_mma_h_exact(a, b, c, bf ? MX_BF16 : MX_F16, (uint32_t)K, f32acc ? 1u : 0u);
    }
#define MX_MMA_H(K, AT, ACODE, BF, CD, CCODE)                                                               \
    mx_u32x4 FUNC(mma_m16n8_h_k##K##_##AT##_##CD)(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c)                       \
    {                                                                                                       \
        return mx_mma_h_strict(a, b, c, BF, K, CCODE == 1);                                                 \
    }                                                                                                       \
    mx_u32x4 FUNC(mma_m16n8_h_k##K##_##AT##_##CD##_fast)(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c)                \
    {                                                                                                       \
        return mx_mma_h_fast(a, b, c, BF, K, CCODE == 1);                                                   \
    }
    // upstream ZLUDA's own mma lowering (ptx/src/pass/replace_instructions_with_functions.rs) calls these names
    mx_f32x4 FUNC(mma_sync_aligned_m16n8k16_row_col_f32_f16_f16_f32_fast)(mx_u32x4 a, mx_u32x2 b, mx_f32x4 c)
    {
        return __builtin_bit_cast(mx_f32x4, mx_mma_h_fast(a, b, __builtin_bit_cast(mx_u32x4, c), false, 16, true));
    }
    mx_f32x4 FUNC(mma_sync_aligned_m16n8k16_row_col_f32_bf16_bf16_f32_fast)(mx_u32x4 a, mx_u32x2 b, mx_f32x4 c)
    {
        return __builtin_bit_cast(mx_f32x4, mx_mma_h_fast(a, b, __builtin_bit_cast(mx_u32x4, c), true, 16, true));
    }
    MX_MMA_H(16, f16, MX_F16, false, f32, 1)
    MX_MMA_H(16, f16, MX_F16, false, f16, 0)
    MX_MMA_H(16, bf16, MX_BF16, true, f32, 1)
    MX_MMA_H(8, f16, MX_F16, false, f32, 1)
    MX_MMA_H(8, f16, MX_F16, false, f16, 0)
    MX_MMA_H(8, bf16, MX_BF16, true, f32, 1)
    // m16n8k32 with 8-bit integer operands and s32 accumulators straight from PTX's fragments, in every mode (integer
    // sums are exact; without .satfinite they wrap, as here): register j of A holds 4 bytes of k = 4t..4t + 3
    // (+ 16 for registers 2 and 3), rows g and g + 8 as for m16n8k16; B column g, k likewise.
    // Each lane first makes its own bytes exact f16s, two to a register (a signed byte biased to unsigned by the xor,
    // 1024 + v by an or into the mantissa, then 1024 or 1152 subtracted: bitwise and f16 operations, no shifts but
    // one per word), so that the shuffled registers feed binary32 fmas straight from their halves: the products
    // (|ab| <= 2^16) and each call's sums of 32 (|sum| < 2^21) are integers below 2^24, exact in binary32 however
    // the fmas round, and the integer-multiply / bit-field unit (shared by two schedulers; byte extraction took two
    // of its operations per byte, besides the imadd per product) stays free.
    MX_INL uint32_t mx_i8h(uint32_t x, bool s)
    {
        typedef _Float16 h2 __attribute__((ext_vector_type(2)));
        const _Float16 o = s ? (_Float16)1152 : (_Float16)1024;
        return __builtin_bit_cast(uint32_t, __builtin_bit_cast(h2, (x & 0x00FF00FFu) | 0x64006400u) - (h2){o, o});
    }
    MX_INL float mx_i8lo(uint32_t v) { return (float)__builtin_bit_cast(_Float16, (uint16_t)v); }
    MX_INL float mx_i8hi(uint32_t v) { return (float)__builtin_bit_cast(_Float16, (uint16_t)(v >> 16)); }
#define MX_MMA_M16N8K32_I8(NAME, SA, SB)                                                                     \
    mx_u32x4 FUNC(NAME)(mx_u32x4 a, mx_u32x2 b, mx_u32x4 c)                                                 \
    {                                                                                                       \
        const int l = mx_lane(), g = l >> 2, t = l & 3;                                                     \
        uint32_t ah[8], bh[4]; /* even bytes in [i], odd ones in [i + 4] ([i + 2] for B) */                 \
        MX_UNROLL for (int i = 0; i < 4; i++)                                                               \
        {                                                                                                   \
            const uint32_t x = SA ? a[i] ^ 0x80808080u : a[i];                                              \
            ah[i] = mx_i8h(x, SA), ah[i + 4] = mx_i8h(x >> 8, SA);                                          \
        }                                                                                                   \
        MX_UNROLL for (int i = 0; i < 2; i++)                                                               \
        {                                                                                                   \
            const uint32_t x = SB ? b[i] ^ 0x80808080u : b[i];                                              \
            bh[i] = mx_i8h(x, SB), bh[i + 2] = mx_i8h(x >> 8, SB);                                          \
        }                                                                                                   \
        float d0 = 0, d1 = 0, d2 = 0, d3 = 0;                                                               \
        MX_UNROLL for (int j = 0; j < 4; j++)                                                               \
            MX_UNROLL for (int h = 0; h < 4; h++) /* k = 4j + (h & 1) * 16 + byte, even / odd bytes by h >> 1 */ \
            {                                                                                               \
                const int ia = 2 * (h & 1) + 4 * (h >> 1), ib = (h & 1) + 2 * (h >> 1);                     \
                const uint32_t x0 = mx_shfl(ah[ia], 4 * g + j), x1 = mx_shfl(ah[ia + 1], 4 * g + j);        \
                const uint32_t y0 = mx_shfl(bh[ib], 8 * t + j), y1 = mx_shfl(bh[ib], 8 * t + 4 + j);        \
                d0 = __builtin_fmaf(mx_i8hi(x0), mx_i8hi(y0), __builtin_fmaf(mx_i8lo(x0), mx_i8lo(y0), d0)); \
                d1 = __builtin_fmaf(mx_i8hi(x0), mx_i8hi(y1), __builtin_fmaf(mx_i8lo(x0), mx_i8lo(y1), d1)); \
                d2 = __builtin_fmaf(mx_i8hi(x1), mx_i8hi(y0), __builtin_fmaf(mx_i8lo(x1), mx_i8lo(y0), d2)); \
                d3 = __builtin_fmaf(mx_i8hi(x1), mx_i8hi(y1), __builtin_fmaf(mx_i8lo(x1), mx_i8lo(y1), d3)); \
            }                                                                                               \
        return (mx_u32x4){c[0] + (uint32_t)(int32_t)d0, c[1] + (uint32_t)(int32_t)d1,                       \
                          c[2] + (uint32_t)(int32_t)d2, c[3] + (uint32_t)(int32_t)d3};                      \
    }
    MX_MMA_M16N8K32_I8(mma_sync_aligned_m16n8k32_row_col_s32_s8_s8_s32, true, true)
    MX_MMA_M16N8K32_I8(mma_sync_aligned_m16n8k32_row_col_s32_u8_u8_s32, false, false)
    MX_MMA_M16N8K32_I8(mma_sync_aligned_m16n8k32_row_col_s32_s8_u8_s32, true, false)
    MX_MMA_M16N8K32_I8(mma_sync_aligned_m16n8k32_row_col_s32_u8_s8_s32, false, true)

    // ---------------------------------------------------------------- wmma.load / wmma.store
    // ctl: mat (0 a, 1 b, 2 c) | col << 2 | M << 3 | N << 9 | K << 15 | ew << 24; nel elements per lane
    MX_INL void mx_wm_geom(uint32_t ctl, int &rows, int &cols, int &ew, bool &col)
    {
        int mat = ctl & 3, M = (ctl >> 3) & 63, N = (ctl >> 9) & 63, K = (ctl >> 15) & 511;
        col = (ctl >> 2) & 1;
        ew = (ctl >> 24) & 127;
        rows = mat == 1 ? K : M;
        cols = mat == 0 ? K : N;
    }
    // (byte offset, bit offset) of element i of this lane's fragment (wmLoc)
    MX_INL uint64_t mx_wm_bit(uint32_t stride, uint32_t ctl, uint32_t nel, int i, int &ew)
    {
        int rows, cols;
        bool col;
        mx_wm_geom(ctl, rows, cols, ew, col);
        int r, c;
        mx_wmPos(rows, cols, (int)nel, mx_lane(), i, r, c);
        uint64_t idx = col ? (uint64_t)c * stride + r : (uint64_t)r * stride + c;
        return idx * (uint64_t)ew;
    }
    // how a wmma fragment of ew-bit elements can be moved, given the OR of its address and row stride in bytes
    // (pa; a warp vote, so the choice is uniform): 2, whole 32-bit registers (a register's elements are adjacent in
    // a row-major matrix and every row 4-byte aligned); 1, one 16- / 32-bit access per element (each aligned);
    // 0, byte by byte
    MX_INL int mx_wm_words(int ew, int cols, int nel, bool col, uint32_t pa)
    {
        if (ew != 8 && ew != 16 && ew != 32) return 0;
        const int per = 32 / ew;
        if (!col && cols % per == 0 && nel % per == 0 && (uint32_t)air_simd_ballot((pa & 3u) != 0u) == 0u) return 2;
        if (ew >= 16 && (uint32_t)air_simd_ballot((pa & (uint32_t)(ew / 8 - 1)) != 0u) == 0u) return 1;
        return 0;
    }
#define MX_WMMA_LDST(SPACE, SNAME)                                                                        \
    MX_INL uint64_t mx_wm_rd_##SNAME(const uint8_t SPACE *p, uint32_t stride, uint32_t ctl, uint32_t nel, \
                                     int i)                                                               \
    {                                                                                                     \
        int ew;                                                                                           \
        uint64_t bit = mx_wm_bit(stride, ctl, nel, i, ew);                                                \
        const uint8_t SPACE *q = p + (bit >> 3);                                                          \
        if (ew < 8) return (q[0] >> (bit & 7)) & ((1u << ew) - 1u);                                       \
        uint64_t v = 0;                                                                                   \
        for (int j = 0; j < ew / 8; j++) v |= (uint64_t)q[j] << (8 * j);                                  \
        return v;                                                                                         \
    }                                                                                                     \
    MX_INL void mx_wm_wr_##SNAME(uint8_t SPACE *p, uint32_t stride, uint32_t ctl, uint32_t nel, int i,    \
                                 uint64_t v)                                                              \
    {                                                                                                     \
        int ew;                                                                                           \
        uint64_t bit = mx_wm_bit(stride, ctl, nel, i, ew);                                                \
        uint8_t SPACE *q = p + (bit >> 3);                                                                \
        if (ew < 8)                                                                                       \
        {                                                                                                 \
            uint8_t m = (uint8_t)(((1u << ew) - 1u) << (bit & 7));                                        \
            q[0] = (uint8_t)((q[0] & ~m) | ((v << (bit & 7)) & m));                                       \
            return;                                                                                       \
        }                                                                                                 \
        for (int j = 0; j < ew / 8; j++) q[j] = (uint8_t)(v >> (8 * j));                                  \
    }                                                                                                     \
    mx_u32x8 FUNC(wmma_load_##SNAME)(uint8_t SPACE * p, uint32_t stride, uint32_t ctl, uint32_t nel)      \
    {                                                                                                     \
        int ew = (ctl >> 24) & 127, per = 32 / ew;                                                        \
        mx_u32x8 d = {0, 0, 0, 0, 0, 0, 0, 0};                                                            \
        int rows, cols, ew2, sh;                                                                          \
        bool col;                                                                                         \
        mx_wm_geom(ctl, rows, cols, ew2, col);                                                            \
        const uint32_t sb = stride * (uint32_t)(ew / 8), pa = (uint32_t)(uintptr_t)p | sb;                \
        if ((sh = mx_wm_words(ew, cols, (int)nel, col, pa)) == 2)                                         \
        {                                                                                                 \
            /* whole 32-bit registers: per consecutive elements of one row, adjacent in memory (at most   */ \
            /* 8 registers; unrolled here, as nel is a constant only once inlined: a loop would insert    */ \
            /* each register by a runtime index)                                                          */ \
            MX_UNROLL for (int j = 0; j < 8; j++)                                                         \
            {                                                                                             \
                if (j >= (int)nel / per) continue;                                                        \
                int r, c;                                                                                 \
                mx_wmPos(rows, cols, (int)nel, mx_lane(), j * per, r, c);                                 \
                d = mx_put8(d, j, *(const uint32_t SPACE *)(p + ((uint64_t)r * sb + (uint32_t)(c * (ew / 8)))));                  \
            }                                                                                             \
            return d;                                                                                     \
        }                                                                                                 \
        if (sh == 1 && col && ew == 16 && nel % 4 == 0 && nel <= 16 && cols == (int)nel &&                 \
            (rows & 1) == 0 && (uint32_t)air_simd_ballot((pa & 3u) != 0u) == 0u)                         \
        {                                                                                                 \
            /* 16-bit elements, column-major, a lane holding a whole row r (nel == cols: f16 A / B of     */ \
            /* m16n16k16, A of m32n8k16 and m8n32k16): row r ^ 1 is lane l ^ 1, and column c's two halves */ \
            /* one aligned word. The even row's lane loads the words of the low half of the columns, the  */ \
            /* odd row's the high half; each keeps its own row's halves and passes the other row's to its */ \
            /* partner (one shuffle per two columns): nel / 2 loads in flight, not nel. (Two lanes a row, */ \
            /* bf16 m16n16k16 with partner l ^ 2, also works but pushed that kernel past 128 GPRs.)       */ \
            const int l = mx_lane(), hn = (int)nel / 2;                                                   \
            int r, c0;                                                                                    \
            mx_wmPos(rows, cols, (int)nel, l, 0, r, c0);                                                  \
            const bool odd = r & 1;                                                                       \
            const uint8_t SPACE *q0 = p + (uint64_t)(c0 + (odd ? hn : 0)) * sb + (uint32_t)((r & ~1) * 2); \
            uint32_t w[8];                                                                                \
            MX_UNROLL for (int j = 0; j < 8; j++)                                                         \
                if (j < hn) w[j] = *(const uint32_t SPACE *)(q0 + (uint64_t)j * sb);                      \
            MX_UNROLL for (int j = 0; j < 4; j++)                                                         \
            {                                                                                             \
                if (2 * j >= hn) continue;                                                                \
                const uint32_t lo = (w[2 * j] & 0xFFFFu) | (w[2 * j + 1] << 16);                          \
                const uint32_t hi = (w[2 * j] >> 16) | (w[2 * j + 1] & 0xFFFF0000u);                      \
                const uint32_t got = mx_shfl(odd ? lo : hi, l ^ (cols / (int)nel));                       \
                d = mx_put8(d, j, odd ? got : lo);                                                        \
                d = mx_put8(d, hn / 2 + j, odd ? hi : got);                                               \
            }                                                                                             \
            return d;                                                                                     \
        }                                                                                                 \
        if (sh == 1)                                                                                      \
        {                                                                                                 \
            /* one 16- or 32-bit access per element (at most 16). Unrolled where the words or the pair    */ \
            /* path above has the geometry (this then is their cold misaligned case); where it is the hot */ \
            /* path, the loop leaves a kernel more registers (bf16 m16n16k16 B: 128 GPRs, spills unrolled) */ \
            auto elt = [&](int i) {                                                                       \
                int r, c;                                                                                 \
                mx_wmPos(rows, cols, (int)nel, mx_lane(), i, r, c);                                       \
                const uint8_t SPACE *q = p + (col ? (uint64_t)c * sb + (uint32_t)(r * (ew / 8)) : (uint64_t)r * sb + (uint32_t)(c * (ew / 8)));       \
                uint32_t v = ew == 16 ? (uint32_t)*(const uint16_t SPACE *)q : *(const uint32_t SPACE *)q; \
                d = mx_put8(d, i / per, mx_pick8(d, i / per) | (v << (ew * (i % per))));                  \
            };                                                                                            \
            if ((!col && cols % per == 0 && (int)nel % per == 0) ||                                       \
                (col && ew == 16 && nel % 4 == 0 && nel <= 16 && cols == (int)nel && (rows & 1) == 0))    \
            {                                                                                             \
                MX_UNROLL for (int i = 0; i < 16; i++) if (i < (int)nel) elt(i);                          \
            }                                                                                             \
            else                                                                                          \
                for (int i = 0; i < (int)nel; i++) elt(i);                                                \
            return d;                                                                                     \
        }                                                                                                 \
        for (int i = 0; i < (int)nel; i++)                                                                \
        {                                                                                                 \
            uint32_t v = (uint32_t)mx_wm_rd_##SNAME(p, stride, ctl, nel, i) & mx_mask(ew);                \
            d = mx_put8(d, i / per, mx_pick8(d, i / per) | (v << (ew * (i % per))));                      \
        }                                                                                                 \
        return d;                                                                                         \
    }                                                                                                     \
    mx_u64x4 FUNC(wmma_load_f64_##SNAME)(uint8_t SPACE * p, uint32_t stride, uint32_t ctl, uint32_t nel)  \
    {                                                                                                     \
        mx_u64x4 d = {0, 0, 0, 0};                                                                        \
        MX_UNROLL for (int i = 0; i < 4; i++) if (i < (int)nel) d[i] = mx_wm_rd_##SNAME(p, stride, ctl, nel, i); \
        return d;                                                                                         \
    }                                                                                                     \
    void FUNC(wmma_store_##SNAME)(uint8_t SPACE * p, mx_u32x8 v, uint32_t stride, uint32_t ctl, uint32_t nel) \
    {                                                                                                     \
        int ew = (ctl >> 24) & 127, per = 32 / ew;                                                        \
        int rows, cols, ew2, sh;                                                                          \
        bool col;                                                                                         \
        mx_wm_geom(ctl, rows, cols, ew2, col);                                                            \
        const uint32_t sb = stride * (uint32_t)(ew / 8), pa = (uint32_t)(uintptr_t)p | sb;                \
        if ((sh = mx_wm_words(ew, cols, (int)nel, col, pa)) == 2)                                         \
        {                                                                                                 \
            MX_UNROLL for (int j = 0; j < 8; j++)                                                         \
            {                                                                                             \
                if (j >= (int)nel / per) continue;                                                        \
                int r, c;                                                                                 \
                mx_wmPos(rows, cols, (int)nel, mx_lane(), j * per, r, c);                                 \
                *(uint32_t SPACE *)(p + ((uint64_t)r * sb + (uint32_t)(c * (ew / 8)))) = mx_pick8(v, j);                          \
            }                                                                                             \
            return;                                                                                       \
        }                                                                                                 \
        if (sh == 1)                                                                                      \
        {                                                                                                 \
            MX_UNROLL for (int i = 0; i < 16; i++)                                                        \
            {                                                                                             \
                if (i >= (int)nel) continue;                                                              \
                int r, c;                                                                                 \
                mx_wmPos(rows, cols, (int)nel, mx_lane(), i, r, c);                                       \
                uint8_t SPACE *q = p + (col ? (uint64_t)c * sb + (uint32_t)(r * (ew / 8)) : (uint64_t)r * sb + (uint32_t)(c * (ew / 8)));             \
                uint32_t x = (mx_pick8(v, i / per) >> (ew * (i % per))) & mx_mask(ew);                    \
                if (ew == 16) *(uint16_t SPACE *)q = (uint16_t)x;                                         \
                else *(uint32_t SPACE *)q = x;                                                            \
            }                                                                                             \
            return;                                                                                       \
        }                                                                                                 \
        for (int i = 0; i < (int)nel; i++)                                                                \
            mx_wm_wr_##SNAME(p, stride, ctl, nel, i, (mx_pick8(v, i / per) >> (ew * (i % per))) & mx_mask(ew)); \
    }                                                                                                     \
    void FUNC(wmma_store_f64_##SNAME)(uint8_t SPACE * p, mx_u64x4 v, uint32_t stride, uint32_t ctl,       \
                                      uint32_t nel)                                                       \
    {                                                                                                     \
        MX_UNROLL for (int i = 0; i < 4; i++) if (i < (int)nel) mx_wm_wr_##SNAME(p, stride, ctl, nel, i, v[i]); \
    }
    MX_WMMA_LDST(MX_GLOBAL, global)
    MX_WMMA_LDST(SHARED_SPACE, shared)
    MX_WMMA_LDST(, generic)

    // ---------------------------------------------------------------- ldmatrix / stmatrix / movmatrix
    MX_INL uint32_t mx_half(uint32_t v, int h) { return (v >> (16 * h)) & 0xFFFF; }
    // ctl: num | trans << 4 | kind << 5 (0 m8n8 b16, 1 m8n16, 2 m16n16) | fmt << 8 (0 b8, 6 b6x16_p32, 4 b4x16_p64, 5 s4)
#define MX_LDM(SPACE, SNAME, PTRBITS)                                                                       \
    MX_INL uint32_t mx_ldmEl_##SNAME(const uint8_t SPACE *row, int f, int c)                                \
    {                                                                                                       \
        switch (f)                                                                                          \
        {                                                                                                   \
        case 6:                                                                                             \
        {                                                                                                   \
            int bit = 6 * c;                                                                                \
            uint32_t w = row[bit >> 3] | ((uint32_t)row[(bit >> 3) + 1] << 8);                              \
            return (w >> (bit & 7)) & 63;                                                                   \
        }                                                                                                   \
        case 4: return ((row[c >> 1] >> (4 * (c & 1))) & 15) << 2;                                          \
        case 5:                                                                                             \
        {                                                                                                   \
            uint32_t x = (row[c >> 1] >> (4 * (c & 1))) & 15;                                               \
            return (x & 8) ? (x | 240) : x;                                                                 \
        }                                                                                                   \
        default: return row[c];                                                                             \
        }                                                                                                   \
    }                                                                                                       \
    /* the lane's own pointer plus the distance to the other lane's address: the pointer keeps its     */ \
    /* provenance (a generic address of shared memory stays in the shared window for the AIR lowering) */ \
    MX_INL const uint8_t SPACE *mx_addr_##SNAME(const uint8_t SPACE *p, PTRBITS a, int lane)                \
    {                                                                                                       \
        if (sizeof(PTRBITS) == 8) return p + (int64_t)(mx_shfl64((uint64_t)a, lane) - (uint64_t)a);       \
        return p + (int32_t)(mx_shfl((uint32_t)a, lane) - (uint32_t)a);                                    \
    }                                                                                                       \
    MX_INL mx_u32x8 mx_ldmatrix_##SNAME(const uint8_t SPACE *p, uint32_t ctl)                               \
    {                                                                                                       \
        int n = ctl & 15, tr = (ctl >> 4) & 1, kind = (ctl >> 5) & 7, f = (ctl >> 8) & 15;                  \
        int l = mx_lane();                                                                                  \
        PTRBITS me = (PTRBITS)(uintptr_t)p;                                                                 \
        mx_u32x8 d = {0, 0, 0, 0, 0, 0, 0, 0};                                                              \
        /* m8n8 b16 with every used row address 4-byte aligned (PTX asks 16; a vote): a row's           */ \
        /* 32-bit word (or two 16-bit halves from two rows, transposed) in one load instead of bytes    */ \
        if (kind == 0 && (uint32_t)air_simd_ballot(l < 8 * n && ((uint32_t)me & 3u) != 0u) == 0u)            \
        {                                                                                                   \
            for (int i = 0; i < n; i++)                                                                     \
            {                                                                                               \
                uint32_t v;                                                                                 \
                if (!tr)                                                                                    \
                    v = *(const uint32_t SPACE *)(mx_addr_##SNAME(p, me, 8 * i + (l >> 2)) + 4 * (l & 3));   \
                else                                                                                        \
                {                                                                                           \
                    const int off = 2 * (l >> 2), r0 = 8 * i + 2 * (l & 3);                                 \
                    v = (uint32_t)*(const uint16_t SPACE *)(mx_addr_##SNAME(p, me, r0) + off) |              \
                        ((uint32_t)*(const uint16_t SPACE *)(mx_addr_##SNAME(p, me, r0 + 1) + off) << 16);   \
                }                                                                                           \
                d = mx_put8(d, i, v);                                                                       \
            }                                                                                               \
        }                                                                                                   \
        else if (kind == 0)                                                                                 \
        {                                                                                                   \
            for (int i = 0; i < n; i++)                                                                     \
            {                                                                                               \
                uint32_t v = 0;                                                                             \
                for (int h = 0; h < 2; h++)                                                                 \
                {                                                                                           \
                    int src = tr ? 8 * i + 2 * (l & 3) + h : 8 * i + (l >> 2);                              \
                    int off = tr ? 2 * (l >> 2) : 2 * (2 * (l & 3) + h);                                    \
                    const uint8_t SPACE *q = mx_addr_##SNAME(p, me, src) + off;                                \
                    v |= ((uint32_t)q[0] | ((uint32_t)q[1] << 8)) << (16 * h);                              \
                }                                                                                           \
                d = mx_put8(d, i, v);                                                                       \
            }                                                                                               \
        }                                                                                                   \
        else if (kind == 1)                                                                                 \
        {                                                                                                   \
            for (int i = 0; i < n; i++)                                                                     \
            {                                                                                               \
                const uint8_t SPACE *row = mx_addr_##SNAME(p, me, 8 * i + (l >> 2));                           \
                uint32_t v = 0;                                                                             \
                for (int j = 0; j < 4; j++) v |= mx_ldmEl_##SNAME(row, f, 4 * (l & 3) + j) << (8 * j);      \
                d = mx_put8(d, i, v);                                                                       \
            }                                                                                               \
        }                                                                                                   \
        else                                                                                                \
        {                                                                                                   \
            for (int i = 0; i < n; i++)                                                                     \
            {                                                                                               \
                uint32_t v0 = 0, v1 = 0;                                                                    \
                for (int j = 0; j < 4; j++)                                                                 \
                {                                                                                           \
                    const uint8_t SPACE *row = mx_addr_##SNAME(p, me, 16 * i + 4 * (l & 3) + j);               \
                    v0 |= mx_ldmEl_##SNAME(row, f, l >> 2) << (8 * j);                                      \
                    v1 |= mx_ldmEl_##SNAME(row, f, (l >> 2) + 8) << (8 * j);                                \
                }                                                                                           \
                d = mx_put8(d, 2 * i, v0);                                                                  \
                d = mx_put8(d, 2 * i + 1, v1);                                                              \
            }                                                                                               \
        }                                                                                                   \
        return d;                                                                                           \
    }                                                                                                       \
    mx_u32x8 FUNC(ldmatrix_gen_##SNAME)(uint8_t SPACE * p, uint32_t ctl) { return mx_ldmatrix_##SNAME(p, ctl); } \
    void FUNC(stmatrix_gen_##SNAME)(uint8_t SPACE * p, mx_u32x4 v, uint32_t ctl)                            \
    {                                                                                                       \
        int n = ctl & 15, tr = (ctl >> 4) & 1, kind = (ctl >> 5) & 7;                                      \
        int l = mx_lane();                                                                                  \
        int i = l >> 3, a = l & 7;                                                                          \
        bool st = l < 8 * n;                                                                                \
        /* m8n8 b16, every used row address 4-byte aligned (a vote): 32-bit stores, the untransposed   */  \
        /* form's words whole from one lane each                                                       */  \
        if (kind == 0 && (uint32_t)air_simd_ballot(st && ((uint32_t)(uintptr_t)p & 3u) != 0u) == 0u)          \
        {                                                                                                   \
            for (int w = 0; w < 4; w++)                                                                     \
            {                                                                                               \
                uint32_t x0 = 0, x1 = 0;                                                                    \
                MX_UNROLL for (int r = 0; r < 4; r++)                                                       \
                    if (r < n)                                                                              \
                    {                                                                                       \
                        if (!tr)                                                                            \
                        {                                                                                   \
                            uint32_t x = mx_shfl(v[r], a * 4 + w);                                          \
                            x0 = (r == i) ? x : x0;                                                         \
                        }                                                                                   \
                        else                                                                                \
                        {                                                                                   \
                            uint32_t x = mx_shfl(v[r], 2 * w * 4 + (a >> 1));                               \
                            uint32_t y = mx_shfl(v[r], (2 * w + 1) * 4 + (a >> 1));                         \
                            x0 = (r == i) ? x : x0;                                                         \
                            x1 = (r == i) ? y : x1;                                                         \
                        }                                                                                   \
                    }                                                                                       \
                const uint32_t word = tr ? (mx_half(x0, a & 1) | (mx_half(x1, a & 1) << 16)) : x0;          \
                if (st) *(uint32_t SPACE *)(p + 4 * w) = word;                                              \
            }                                                                                               \
        }                                                                                                   \
        else if (kind == 0)                                                                                 \
        {                                                                                                   \
            for (int c = 0; c < 8; c++)                                                                     \
            {                                                                                               \
                int src = tr ? c * 4 + (a >> 1) : a * 4 + (c >> 1);                                         \
                int h = tr ? (a & 1) : (c & 1);                                                             \
                uint32_t sel = 0;                                                                           \
                MX_UNROLL for (int r = 0; r < 4; r++)                                                       \
                    if (r < n)                                                                              \
                    {                                                                                       \
                        uint32_t x = mx_shfl(v[r], src);                                                    \
                        sel = (r == i) ? x : sel;                                                           \
                    }                                                                                       \
                uint32_t e = mx_half(sel, h);                                                               \
                if (st)                                                                                     \
                {                                                                                           \
                    p[2 * c] = (uint8_t)e;                                                                  \
                    p[2 * c + 1] = (uint8_t)(e >> 8);                                                       \
                }                                                                                           \
            }                                                                                               \
        }                                                                                                   \
        else                                                                                                \
        {                                                                                                   \
            for (int r = 0; r < 16; r++)                                                                    \
            {                                                                                               \
                int src = 4 * (r & 7) + (a >> 1);                                                           \
                uint32_t sel = 0;                                                                           \
                MX_UNROLL for (int rr = 0; rr < 4; rr++)                                                    \
                    if (rr < n)                                                                             \
                    {                                                                                       \
                        uint32_t x = mx_shfl(v[rr], src);                                                   \
                        sel = (rr == i) ? x : sel;                                                          \
                    }                                                                                       \
                if (st) p[r] = (uint8_t)(sel >> (8 * (2 * (r >> 3) + (a & 1))));                           \
            }                                                                                               \
        }                                                                                                   \
    }
    MX_LDM(SHARED_SPACE, shared, uint32_t)
    MX_LDM(, generic, uint64_t)

    uint32_t FUNC(movmatrix_m8n8_trans_b16)(uint32_t a)
    {
        int l = mx_lane();
        int c = l >> 2;
        uint32_t lo = mx_shfl(a, (2 * (l & 3)) * 4 + (c >> 1));
        uint32_t hi = mx_shfl(a, (2 * (l & 3) + 1) * 4 + (c >> 1));
        return mx_half(lo, c & 1) | (mx_half(hi, c & 1) << 16);
    }

    // the grammar's ldmatrix forms (ptx/src/pass/replace_instructions_with_functions.rs)
#define MX_LDM_NAMED(NAME, VT, CTL, NOUT)                                                \
    VT FUNC(NAME)(void SHARED_SPACE * p)                                                 \
    {                                                                                    \
        mx_u32x8 d = mx_ldmatrix_shared((const uint8_t SHARED_SPACE *)p, CTL);           \
        VT r;                                                                            \
        MX_UNROLL for (int i = 0; i < NOUT; i++) r[i] = d[i];                            \
        return r;                                                                        \
    }                                                                                    \
    VT FUNC(NAME##_generic)(void *p)                                                     \
    {                                                                                    \
        mx_u32x8 d = mx_ldmatrix_generic((const uint8_t *)p, CTL);                       \
        VT r;                                                                            \
        MX_UNROLL for (int i = 0; i < NOUT; i++) r[i] = d[i];                            \
        return r;                                                                        \
    }
    MX_LDM_NAMED(ldmatrix_m8n8_x1_b16, mx_u32x1, 1, 1)
    MX_LDM_NAMED(ldmatrix_m8n8_x2_b16, mx_u32x2, 2, 2)
    MX_LDM_NAMED(ldmatrix_m8n8_x4_b16, mx_u32x4, 4, 4)
    MX_LDM_NAMED(ldmatrix_m8n8_x1_trans_b16, mx_u32x1, 1 | 16, 1)
    MX_LDM_NAMED(ldmatrix_m8n8_x2_trans_b16, mx_u32x2, 2 | 16, 2)
    MX_LDM_NAMED(ldmatrix_m8n8_x4_trans_b16, mx_u32x4, 4 | 16, 4)
    MX_LDM_NAMED(ldmatrix_m16n16_x1_trans_b8, mx_u32x2, 1 | 16 | 64, 2)
    MX_LDM_NAMED(ldmatrix_m16n16_x2_trans_b8, mx_u32x4, 2 | 16 | 64, 4)
    MX_LDM_NAMED(ldmatrix_m16n16_x4_trans_b8, mx_u32x8, 4 | 16 | 64, 8)
