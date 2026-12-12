// Included inside extern "C" of zluda_ptx_metal_impl.cpp: textures, samplers and surfaces in software (tex, tld4, txq,
// suld, sust, sured, suq, istypep), lowered by ptx_parser/src/helper_table/texture.rs.  A handle is the global
// address of a descriptor object in PTX-formalization's harness encoding (16 little-endian u64 words, built by the
// .texture / .sampler / .surface directives of zluda_metal/tests/ptxconf/ptxconf.py); the texels are read from the
// texture's buffer and filtered exactly as sail/ptx/ptx_tex.sail computes (in double precision here: the model's
// 4400-bit working values are exact for the usual inputs; the result is rounded to the destination format once).
#define TX_GLOBAL __attribute__((address_space(1)))
    enum
    {
        TX_MAGIC = 1415075924u,
        SM_MAGIC = 1396920397u,
        SF_MAGIC = 1398035526u
    };
    static inline uint64_t tdW(uint64_t h, int i) { return ((const TX_GLOBAL uint64_t *)(uintptr_t)h)[i]; }
    // n bytes, n in {1, 2, 4, 8} (anything else is taken as 8): one access of the width at byte alignment (the AGX
    // lowering splits it where the address is not aligned), not a byte loop
    typedef uint16_t tx_u16a1 __attribute__((aligned(1)));
    typedef uint32_t tx_u32a1 __attribute__((aligned(1)));
    typedef uint64_t tx_u64a1 __attribute__((aligned(1)));
    static inline uint64_t tx_rd(uint64_t a, int n)
    {
        return n == 1   ? *(const TX_GLOBAL uint8_t *)(uintptr_t)a
               : n == 2 ? *(const TX_GLOBAL tx_u16a1 *)(uintptr_t)a
               : n == 4 ? *(const TX_GLOBAL tx_u32a1 *)(uintptr_t)a
                        : *(const TX_GLOBAL tx_u64a1 *)(uintptr_t)a;
    }
    // a texel channel: n in {1, 2, 4} (txEbOf)
    static inline uint64_t tx_rd124(uint64_t a, int n)
    {
        return n == 1   ? *(const TX_GLOBAL uint8_t *)(uintptr_t)a
               : n == 2 ? *(const TX_GLOBAL tx_u16a1 *)(uintptr_t)a
                        : *(const TX_GLOBAL tx_u32a1 *)(uintptr_t)a;
    }
    static inline void tx_wr(uint64_t a, int n, uint64_t v)
    {
        volatile TX_GLOBAL uint8_t *p = (volatile TX_GLOBAL uint8_t *)(uintptr_t)a;
        for (int i = 0; i < n; i++)
            p[i] = (uint8_t)(v >> (8 * i));
    }
    static inline int64_t tx_max64(int64_t a, int64_t b) { return a > b ? a : b; }
    static inline int64_t tx_min64(int64_t a, int64_t b) { return a < b ? a : b; }

    // ---------------------------------------------------------------- doubles from / to bit patterns
    static inline double dbits(uint64_t b) { return __builtin_bit_cast(double, b); }
    static inline uint64_t bitsd(double d) { return __builtin_bit_cast(uint64_t, d); }
    // a binary format of precision p and e exponent bits (f32: 24, 8; f16: 11, 5) -> double (exact)
    static inline double tx_dec(uint64_t b, int p, int eb)
    {
        int w = p + eb;
        uint64_t s = (b >> (w - 1)) & 1, e = (b >> (p - 1)) & ((1u << eb) - 1), f = b & ((1ull << (p - 1)) - 1);
        int bias = (1 << (eb - 1)) - 1;
        if (e == (uint64_t)((1 << eb) - 1))
            return dbits((s << 63) | (0x7FFull << 52) | (f ? (1ull << 51) | (f << (53 - p)) : 0));
        if (e == 0)
        {
            if (f == 0)
                return dbits(s << 63);
            int k = __builtin_clzll(f) - (64 - p); // (the shift putting the leading one at bit p - 1)
            f <<= k;
            e = 1 - k;
            f &= (1ull << (p - 1)) - 1;
            return dbits((s << 63) | ((uint64_t)((int64_t)e - bias + 1023) << 52) | (f << (53 - p)));
        }
        return dbits((s << 63) | ((uint64_t)((int64_t)e - bias + 1023) << 52) | (f << (53 - p)));
    }
    static inline double f32d(uint32_t b) { return tx_dec(b, 24, 8); }
    // double -> the bits of a binary format (round to nearest even, subnormals, overflow to infinity)
    static inline uint64_t tx_enc(double x, int p, int eb)
    {
        uint64_t b = bitsd(x);
        int w = p + eb;
        uint64_t s = b >> 63;
        int de = (int)((b >> 52) & 0x7FF);
        uint64_t df = b & ((1ull << 52) - 1);
        uint64_t emax = (1u << eb) - 1;
        int bias = (1 << (eb - 1)) - 1;
        if (de == 0x7FF)
            return (s << (w - 1)) | (emax << (p - 1)) | (df ? (1ull << (p - 2)) | (df >> (53 - p)) : 0);
        if (de == 0)
            return s << (w - 1); // double subnormals are far below any target's range
        int e = de - 1023;
        uint64_t m = (1ull << 52) | df; // 53 bits
        int sh;
        if (e >= 1 - bias)
            sh = 53 - p;
        else
            sh = 53 - p + (1 - bias - e);
        uint64_t q, rem, half;
        if (sh >= 64)
        {
            q = 0;
            rem = m;
            half = ~0ull;
            if (sh == 64)
                half = 1ull << 63;
        }
        else
        {
            q = m >> sh;
            rem = m & ((1ull << sh) - 1);
            half = 1ull << (sh - 1);
        }
        if (rem > half || (rem == half && (q & 1)))
            q++;
        uint64_t r;
        if (e >= 1 - bias)
        {
            // q has p bits (or p + 1 after the carry)
            int64_t be = e + bias;
            if (q >> p)
            {
                q >>= 1;
                be++;
            }
            if (be >= (int64_t)emax)
                return (s << (w - 1)) | (emax << (p - 1));
            r = ((uint64_t)be << (p - 1)) | (q & ((1ull << (p - 1)) - 1));
        }
        else
            r = q; // subnormal (a carry into the exponent field is the smallest normal)
        return (s << (w - 1)) | r;
    }
    static inline double tx_floor(double x)
    {
        uint64_t b = bitsd(x);
        int e = (int)((b >> 52) & 0x7FF) - 1023;
        if (e >= 52)
            return x;
        if (e < 0)
            return (b >> 63) && (b << 1) ? -1.0 : ((b >> 63) ? -0.0 : 0.0);
        uint64_t mask = (1ull << (52 - e)) - 1;
        if (!(b & mask))
            return x;
        double t = dbits(b & ~mask);
        return (b >> 63) ? t - 1.0 : t;
    }
    static inline int64_t tx_flo(double x) { return (int64_t)tx_floor(x); }
    static inline int64_t tx_trunc(double x) { return (int64_t)x; }
    static inline double tx_qw(double xb) { return (double)tx_flo((xb - tx_floor(xb)) * 256.0 + 0.5) / 256.0; }
    static inline double tx_abs(double x) { return x < 0 ? -x : x; }
    // log2 of a positive finite double (exact for powers of two)
    static inline double tx_log2(double x)
    {
        uint64_t b = bitsd(x);
        int k = (int)((b >> 52) & 0x7FF) - 1023;
        double m = dbits((b & ((1ull << 52) - 1)) | (1023ull << 52));
        if (m > 1.4142135623730951)
        {
            m = m * 0.5;
            k++;
        }
        double t = (m - 1.0) / (m + 1.0), t2 = t * t, s = 0, p = t;
        for (int i = 1; i <= 25; i += 2)
        {
            s += p / (double)i;
            p *= t2;
        }
        return (double)k + 2.0 * s * 1.4426950408889634;
    }

    // ---------------------------------------------------------------- the sampler, strict and fast
    typedef uint32_t TxU4 __attribute__((ext_vector_type(4)));
    typedef uint64_t TxH2 __attribute__((ext_vector_type(2)));
    typedef uint16_t TxS4 __attribute__((ext_vector_type(4)));
    typedef uint32_t TxU2 __attribute__((ext_vector_type(2)));
    typedef uint64_t TxL4 __attribute__((ext_vector_type(4)));
    typedef uint64_t TxL2 __attribute__((ext_vector_type(2)));
#define TXR double
#define TXF(N) FUNC(N)
#include "texture_sampler.inc"
#undef TXR
#undef TXF
    namespace tx_fast
    {
    // float forms of the bit-level helpers (texture formats are f32, f16 or integers: exact in float)
    static inline float fbits(uint32_t b) { return __builtin_bit_cast(float, b); }
    static inline uint32_t bitsf(float f) { return __builtin_bit_cast(uint32_t, f); }
    // f32 (p 24, eb 8) or f16 (p 11, eb 5) bits -> float
    static inline float tx_dec(uint64_t b, int p, int eb)
    {
        if (p == 24)
            return fbits((uint32_t)b);
        uint32_t s = (uint32_t)(b >> 15) & 1, e = (uint32_t)(b >> 10) & 31, f = (uint32_t)b & 1023;
        if (e == 31)
            return fbits((s << 31) | (255u << 23) | (f ? (1u << 22) | (f << 13) : 0));
        if (e == 0)
        {
            float m = (float)f * 0x1p-24f;
            return s ? -m : m;
        }
        return fbits((s << 31) | ((e - 15 + 127) << 23) | (f << 13));
    }
    static inline float f32d(uint32_t b) { return fbits(b); }
    // float -> f32 bits (identity) or f16 bits (nearest even, subnormals, overflow to infinity)
    static inline uint64_t tx_enc(float x, int p, int eb)
    {
        uint32_t b = bitsf(x);
        if (p == 24)
            return b;
        uint32_t s = (b >> 31) << 15;
        int de = (int)((b >> 23) & 255);
        uint32_t df = b & ((1u << 23) - 1);
        if (de == 255)
            return s | (31u << 10) | (df ? (1u << 9) | (df >> 13) : 0);
        if (de == 0)
            return s;
        int e = de - 127;
        uint32_t m = (1u << 23) | df;
        int sh = e >= -14 ? 13 : 13 + (-14 - e);
        if (sh > 25)
            return s;
        uint32_t q = m >> sh, rem = m & ((1u << sh) - 1), half = 1u << (sh - 1);
        if (rem > half || (rem == half && (q & 1)))
            q++;
        if (e >= -14)
        {
            int be = e + 15;
            if (q >> 11)
            {
                q >>= 1;
                be++;
            }
            if (be >= 31)
                return s | (31u << 10);
            return s | ((uint32_t)be << 10) | (q & 1023);
        }
        return s | q;
    }
    static inline float tx_floor(float x) { return __builtin_floorf(x); }
    static inline int64_t tx_flo(float x) { return (int64_t)tx_floor(x); }
    static inline int64_t tx_trunc(float x) { return (int64_t)x; }
    static inline float tx_qw(float xb) { return (float)tx_flo((xb - tx_floor(xb)) * 256.0f + 0.5f) / 256.0f; }
    static inline float tx_abs(float x) { return x < 0 ? -x : x; }
    // log2 of a positive finite float (exact for powers of two)
    static inline float tx_log2(float x)
    {
        int sub = 0;
        if (x < 0x1p-126f)
        {
            x *= 0x1p23f; // a subnormal, scaled exactly into the normal range
            sub = 23;
        }
        uint32_t b = bitsf(x);
        int k = (int)((b >> 23) & 255) - 127 - sub;
        float m = fbits((b & ((1u << 23) - 1)) | (127u << 23));
        if (m > 1.41421356f)
        {
            m = m * 0.5f;
            k++;
        }
        float t = (m - 1.0f) / (m + 1.0f), t2 = t * t, sum = 0, pw = t;
        for (int i = 1; i <= 11; i += 2)
        {
            sum += pw / (float)i;
            pw *= t2;
        }
        return (float)k + 2.0f * sum * 1.44269504f;
    }
#define TXR float
#define TXF(N) FUNC(N##_fast)
#include "texture_sampler.inc"
#undef TXR
#undef TXF
    } // namespace tx_fast
    // ---------------------------------------------------------------- txq
    static inline uint32_t amEnum(uint64_t c) { return c == 0 ? 0 : c == 1 ? 3 : c == 2 ? 4 : c == 3 ? 1 : (uint32_t)c; }
    // attr: 0 width 1 height 2 depth 3 array_size 4 normalized_coords 5 filter_mode 6 addr_mode 7 num_mipmap_levels
    // 8 num_samples 9 force_unnormalized_coords 10 channel_data_type 11 channel_order 12 memory_layout
    uint32_t FUNC(txq)(uint64_t h, uint32_t lod, uint32_t attr)
    {
        TxD t = txD(h, 0);
        if (tdW(h, 0) == SM_MAGIC)
        {
            if (attr == 5)
                return (uint32_t)tdW(h, 1);
            if (attr == 6)
                return amEnum(tdW(h, 2));
            if (attr == 9)
                return tdW(h, 3) == 0;
            return 0;
        }
        int64_t lv = lod;
        switch (attr)
        {
        case 0: return (uint32_t)lvD(t, lv, 0);
        case 1: return (uint32_t)lvD(t, lv, 1);
        case 2: return (uint32_t)lvD(t, lv, 2);
        case 3:
        {
            uint64_t n = (tdW(h, 13) & 2) ? tdW(h, 8) / 6 : tdW(h, 8);
            return n > 1 ? (uint32_t)n : 0;
        }
        case 4: return (uint32_t)tdW(h, 6);
        case 5: return (uint32_t)tdW(h, 4);
        case 6: return amEnum(tdW(h, 5));
        case 7: return tdW(h, 12) > 1 ? (uint32_t)tdW(h, 12) : 0;
        case 8: return (uint32_t)txSamples(t);
        default: return 0;
        }
    }

    // ---------------------------------------------------------------- surfaces
    static inline int64_t sfTb(uint64_t b) { return tx_max64(1, (int64_t)tdW(b, 2)); }
    static inline int64_t sfLayers(uint64_t b) { return tx_max64(1, (int64_t)tdW(b, 3)); }
    static inline int64_t sfDim(uint64_t b, int i) { return tx_max64(1, (int64_t)tdW(b, 4 + i)); }
    static inline int64_t sfAddr(uint64_t b, int64_t x, int64_t y, int64_t z, int64_t l, int64_t n)
    {
        if (x < 0 || x + n > sfDim(b, 0) * sfTb(b) || y < 0 || y >= sfDim(b, 1) || z < 0 || z >= sfDim(b, 2) || l < 0 || l >= sfLayers(b))
            return -1;
        return (int64_t)tdW(b, 1) + (((l * sfDim(b, 2) + z) * sfDim(b, 1) + y) * sfDim(b, 0)) * sfTb(b) + x;
    }
    // ctrl: 0-3 geometry, 4-7 vector length, 8-11 element bytes, 12-13 mode (0 trap 1 clamp 2 zero), 14 .p, 16-19 op
    // (sured: 0 add 1 min 2 max 3 and 4 or 5 inc 6 dec 7 exch 8 xor), 20 signed type
    struct SfX
    {
        int64_t x, y, z, l;
    };
    static inline SfX sfCoords(uint32_t geom, TxU4 c)
    {
        bool arr = geom == 4 || geom == 5;
        int rank = (geom == 1 || geom == 4) ? 1 : geom == 3 ? 3 : 2;
        if (arr)
            return SfX{(int32_t)c.y, rank >= 2 ? (int64_t)(int32_t)c.z : 0, 0, (int64_t)c.x};
        return SfX{(int32_t)c.x, rank >= 2 ? (int64_t)(int32_t)c.y : 0, rank >= 3 ? (int64_t)(int32_t)c.z : 0, 0};
    }
    static inline int64_t sfAN(uint64_t b, uint32_t mode, int64_t n, SfX xs)
    {
        if (mode == 1)
            return sfAddr(b, tx_min64(tx_max64(xs.x, 0), tx_max64(sfDim(b, 0) * sfTb(b) - n, 0)), tx_min64(tx_max64(xs.y, 0), sfDim(b, 1) - 1),
                          tx_min64(tx_max64(xs.z, 0), sfDim(b, 2) - 1), tx_min64(tx_max64(xs.l, 0), sfLayers(b) - 1), n);
        int64_t a = sfAddr(b, xs.x, xs.y, xs.z, xs.l, n);
        // .trap: "causes an execution trap on out-of-bounds addresses" (a launch failure); .zero: loads read 0,
        // stores are dropped
        if (a < 0 && mode == 0)
            __builtin_trap();
        return a;
    }
    TxL4 FUNC(suld)(uint64_t b, TxU4 c, uint32_t ctrl)
    {
        int n = (ctrl >> 4) & 15, eb = (ctrl >> 8) & 15;
        uint32_t mode = (ctrl >> 12) & 3;
        int64_t a = sfAN(b, mode, (int64_t)n * eb, sfCoords(ctrl & 15, c));
        TxL4 r = {0, 0, 0, 0};
        if (a >= 0)
            for (int i = 0; i < n && i < 4; i++)
                r[i] = tx_rd((uint64_t)a + (uint64_t)i * eb, eb);
        return r;
    }
    TxU4 FUNC(suld_v_32)(uint64_t b, TxU4 c, uint32_t ctrl)
    {
        TxL4 r = __zluda_ptx_impl_suld(b, c, ctrl);
        return TxU4{(uint32_t)r.x, (uint32_t)r.y, (uint32_t)r.z, (uint32_t)r.w};
    }
    TxU2 FUNC(suld_v2_32)(uint64_t b, TxU4 c, uint32_t ctrl)
    {
        TxL4 r = __zluda_ptx_impl_suld(b, c, ctrl);
        return TxU2{(uint32_t)r.x, (uint32_t)r.y};
    }
    uint32_t FUNC(suld_v1_32)(uint64_t b, TxU4 c, uint32_t ctrl) { return (uint32_t)__zluda_ptx_impl_suld(b, c, ctrl).x; }
    uint64_t FUNC(suld_v1_64)(uint64_t b, TxU4 c, uint32_t ctrl) { return __zluda_ptx_impl_suld(b, c, ctrl).x; }
    TxL2 FUNC(suld_v2_64)(uint64_t b, TxU4 c, uint32_t ctrl)
    {
        TxL4 r = __zluda_ptx_impl_suld(b, c, ctrl);
        return TxL2{r.x, r.y};
    }
    TxL4 FUNC(suld_v4_64)(uint64_t b, TxU4 c, uint32_t ctrl) { return __zluda_ptx_impl_suld(b, c, ctrl); }
    // .b8 / .b16 destinations: 8- and 16-bit registers (5.1.1), the data transfer the size of d
    typedef uint8_t SfB2 __attribute__((ext_vector_type(2)));
    typedef uint8_t SfB4 __attribute__((ext_vector_type(4)));
    typedef uint16_t SfH2 __attribute__((ext_vector_type(2)));
    typedef uint16_t SfH4 __attribute__((ext_vector_type(4)));
    uint8_t FUNC(suld_v1_8)(uint64_t b, TxU4 c, uint32_t ctrl) { return (uint8_t)__zluda_ptx_impl_suld(b, c, ctrl).x; }
    SfB2 FUNC(suld_v2_8)(uint64_t b, TxU4 c, uint32_t ctrl)
    {
        TxL4 r = __zluda_ptx_impl_suld(b, c, ctrl);
        return SfB2{(uint8_t)r.x, (uint8_t)r.y};
    }
    SfB4 FUNC(suld_v4_8)(uint64_t b, TxU4 c, uint32_t ctrl)
    {
        TxL4 r = __zluda_ptx_impl_suld(b, c, ctrl);
        return SfB4{(uint8_t)r.x, (uint8_t)r.y, (uint8_t)r.z, (uint8_t)r.w};
    }
    uint16_t FUNC(suld_v1_16)(uint64_t b, TxU4 c, uint32_t ctrl) { return (uint16_t)__zluda_ptx_impl_suld(b, c, ctrl).x; }
    SfH2 FUNC(suld_v2_16)(uint64_t b, TxU4 c, uint32_t ctrl)
    {
        TxL4 r = __zluda_ptx_impl_suld(b, c, ctrl);
        return SfH2{(uint16_t)r.x, (uint16_t)r.y};
    }
    SfH4 FUNC(suld_v4_16)(uint64_t b, TxU4 c, uint32_t ctrl)
    {
        TxL4 r = __zluda_ptx_impl_suld(b, c, ctrl);
        return SfH4{(uint16_t)r.x, (uint16_t)r.y, (uint16_t)r.z, (uint16_t)r.w};
    }

    static inline int chBytesOf(uint64_t f) { return f <= 3 ? 1 : f <= 8 ? 2 : 4; }
    static inline int64_t maskPow(uint64_t f) { return (int64_t)((1ull << (8 * chBytesOf(f) - ((f == 1 || f == 5) ? 1 : 0))) - 1); }
    static inline double sfClamp(double x, double lo, double hi)
    {
        if (x != x)
            return 0;
        return x < lo ? lo : hi < x ? hi : x;
    }
    static inline int64_t rneI(double x)
    {
        double fl = tx_floor(x), fr = x - fl;
        int64_t i = (int64_t)fl;
        return (fr > 0.5 || (fr == 0.5 && (i & 1))) ? i + 1 : i;
    }
    static inline uint64_t fmtConv(uint64_t f, uint32_t v)
    {
        int cb = 8 * chBytesOf(f);
        uint64_t m = cb >= 64 ? ~0ull : (1ull << cb) - 1;
        if (f == 0 || f == 4)
            return (uint64_t)rneI(sfClamp(f32d(v), 0.0, 1.0) * (double)maskPow(f));
        if (f == 1 || f == 5)
            return (uint64_t)rneI(sfClamp(f32d(v), -1.0, 1.0) * (double)maskPow(f)) & m;
        if (f == 2 || f == 6 || f == 9)
            return v < m ? v : m;
        if (f == 3 || f == 7 || f == 10)
        {
            int64_t lo = -(int64_t)(1ull << (cb - 1)), hi = (int64_t)(1ull << (cb - 1)) - 1;
            int64_t s = (int32_t)v;
            return (uint64_t)(s < lo ? lo : s > hi ? hi : s) & m;
        }
        if (f == 8)
            return tx_enc(f32d(v), 11, 5);
        return v;
    }
    static inline void sust_core(uint64_t b, TxU4 c, TxL4 v, uint32_t ctrl)
    {
        int n = (ctrl >> 4) & 15, eb = (ctrl >> 8) & 15;
        uint32_t mode = (ctrl >> 12) & 3;
        SfX xs = sfCoords(ctrl & 15, c);
        if ((ctrl >> 14) & 1)
        {
            // formatted: the channels of the surface format
            int64_t ch = tx_max64(1, (int64_t)tdW(b, 8));
            uint64_t f = tdW(b, 7);
            int64_t k = n < ch ? n : ch;
            int cbb = chBytesOf(f);
            xs.x *= sfTb(b);
            int64_t a = sfAN(b, mode, k * cbb, xs);
            if (a >= 0)
                for (int i = 0; i < k && i < 4; i++)
                    tx_wr((uint64_t)a + (uint64_t)i * cbb, cbb, fmtConv(f, (uint32_t)v[i]));
            return;
        }
        int64_t a = sfAN(b, mode, (int64_t)n * eb, xs);
        if (a >= 0)
            for (int i = 0; i < n && i < 4; i++)
                tx_wr((uint64_t)a + (uint64_t)i * eb, eb, v[i]);
    }
    void FUNC(sust_64)(uint64_t b, TxU4 c, TxL4 v, uint32_t ctrl) { sust_core(b, c, v, ctrl); }
    void FUNC(sust_32)(uint64_t b, TxU4 c, TxU4 v, uint32_t ctrl) { sust_core(b, c, TxL4{v.x, v.y, v.z, v.w}, ctrl); }
    static inline void sured_core(uint64_t b, TxU4 c, uint64_t v, uint32_t ctrl)
    {
        int eb = (ctrl >> 8) & 15;
        uint32_t mode = (ctrl >> 12) & 3, op = (ctrl >> 16) & 15;
        bool sg = (ctrl >> 20) & 1;
        SfX xs = sfCoords(ctrl & 15, c);
        if ((ctrl >> 14) & 1)
        {
            xs.x *= eb;
            uint64_t f = tdW(b, 7);
            sg = f == 3 || f == 7 || f == 10;
        }
        int64_t a = sfAN(b, mode, eb, xs);
        if (a < 0)
            return;
        if (eb == 8)
        {
            TX_GLOBAL uint64_t *p = (TX_GLOBAL uint64_t *)(uintptr_t)a;
            switch (op)
            {
            case 0: __atomic_fetch_add(p, v, __ATOMIC_RELAXED); break;
            case 1: if (sg) __atomic_fetch_min((TX_GLOBAL int64_t *)p, (int64_t)v, __ATOMIC_RELAXED); else __atomic_fetch_min(p, v, __ATOMIC_RELAXED); break;
            case 2: if (sg) __atomic_fetch_max((TX_GLOBAL int64_t *)p, (int64_t)v, __ATOMIC_RELAXED); else __atomic_fetch_max(p, v, __ATOMIC_RELAXED); break;
            case 3: __atomic_fetch_and(p, v, __ATOMIC_RELAXED); break;
            case 4: __atomic_fetch_or(p, v, __ATOMIC_RELAXED); break;
            case 8: __atomic_fetch_xor(p, v, __ATOMIC_RELAXED); break;
            default: __atomic_exchange_n(p, v, __ATOMIC_RELAXED); break;
            }
            return;
        }
        TX_GLOBAL uint32_t *p = (TX_GLOBAL uint32_t *)(uintptr_t)a;
        uint32_t w = (uint32_t)v;
        switch (op)
        {
        case 0: __atomic_fetch_add(p, w, __ATOMIC_RELAXED); break;
        case 1: if (sg) __atomic_fetch_min((TX_GLOBAL int32_t *)p, (int32_t)w, __ATOMIC_RELAXED); else __atomic_fetch_min(p, w, __ATOMIC_RELAXED); break;
        case 2: if (sg) __atomic_fetch_max((TX_GLOBAL int32_t *)p, (int32_t)w, __ATOMIC_RELAXED); else __atomic_fetch_max(p, w, __ATOMIC_RELAXED); break;
        case 3: __atomic_fetch_and(p, w, __ATOMIC_RELAXED); break;
        case 4: __atomic_fetch_or(p, w, __ATOMIC_RELAXED); break;
        case 8: __atomic_fetch_xor(p, w, __ATOMIC_RELAXED); break;
        default: __atomic_exchange_n(p, w, __ATOMIC_RELAXED); break;
        }
    }
    void FUNC(sured_64)(uint64_t b, TxU4 c, uint64_t v, uint32_t ctrl) { sured_core(b, c, v, ctrl); }
    void FUNC(sured_32)(uint64_t b, TxU4 c, uint32_t v, uint32_t ctrl) { sured_core(b, c, v, ctrl); }
    uint32_t FUNC(suq)(uint64_t b, uint32_t attr)
    {
        switch (attr)
        {
        case 0: return (uint32_t)sfDim(b, 0);
        case 1: return (uint32_t)sfDim(b, 1);
        case 2: return (uint32_t)sfDim(b, 2);
        case 3: return tdW(b, 12) != 0 ? (uint32_t)tdW(b, 3) : 0;
        case 10: return (uint32_t)tdW(b, 9);
        case 11: return (uint32_t)tdW(b, 10);
        case 12: return (uint32_t)tdW(b, 11);
        default: return 0;
        }
    }
    // istypep: kind 0 texref 1 samplerref 2 surfref
    bool FUNC(istypep)(uint64_t h, uint32_t kind)
    {
        if (h < 4096)
            return false;
        uint64_t m = kind == 0 ? TX_MAGIC : kind == 1 ? SM_MAGIC : SF_MAGIC;
        return tdW(h, 0) == m;
    }
    bool FUNC(tx_true)() { return true; }
