// Included by texture.inc twice: the texture sampler (tex, tld4) with TXR its real type and TXF(name) the name of an
// entry point. Strict mode: TXR double, the formalization's filtering exactly (texture.inc's comment). Fast mode
// (ZLUDA_FP_MODE fast, air_lower.cpp renames the module's tex entry points to their _fast forms): TXR float, inside
// namespace tx_fast, with float forms of the bit-level helpers: results within a few ulp, as a hardware sampler's.
    // ---------------------------------------------------------------- texture fields
    // the texture's descriptor words hw and the fields the sampler (when there is one) overrides, read once by a fetch
    // (txD): a fetch uses most of them many times, on paths no load of one dominates the others' on
    struct TxD
    {
        uint64_t h, s; // texture and sampler handles (s == 0: none)
        uint64_t hw[16];
        int64_t mip, minLod, maxLod, filter, addr, norm;
        // the texel format, decoded once a fetch (a fetch reads up to 32 channels): bytes a channel, channels read
        // (0-4), how a channel converts (0 f16, 1 f32, 2 the integer, 3 the integer normalized), signed, the
        // shift sign-extending it, and the normalizing divisor
        int eb, chn, kind;
        bool sgn;
        uint32_t sx;
        TXR cmax;
    };
    static inline TxD txD(uint64_t h, uint64_t s)
    {
        TxD t;
        t.h = h;
        t.s = s;
        _Pragma("clang loop unroll(full)") for (int i = 0; i < 16; i++) t.hw[i] = tdW(h, i);
        if (s)
        {
            t.mip = (int64_t)tdW(s, 4);
            t.minLod = (int64_t)tdW(s, 5);
            t.maxLod = (int64_t)tdW(s, 6);
            t.filter = (int64_t)tdW(s, 1);
            t.addr = (int64_t)tdW(s, 2);
            t.norm = tdW(s, 3) == 0 ? 0 : (int64_t)t.hw[6];
        }
        else
        {
            t.mip = (int64_t)t.hw[15];
            t.minLod = 0;
            t.maxLod = 1048576;
            t.filter = (int64_t)t.hw[4];
            t.addr = (int64_t)t.hw[5];
            t.norm = (int64_t)t.hw[6];
        }
        // (a code past 32 bits is none of the known ones, as before)
        uint32_t code = t.hw[2] > 0xFFFFFFFFull ? 0xFFFFFFFFu : (uint32_t)t.hw[2];
        int bits = (code == 0 || code == 20) ? 8 : (code == 1 || code == 21) ? 16 : 32;
        t.eb = (code == 0 || code == 20) ? 1 : (code == 1 || code == 21 || code == 6) ? 2 : 4;
        int64_t ch = (int64_t)t.hw[3];
        t.chn = ch < 0 ? 0 : ch > 4 ? 4 : (int)ch;
        t.kind = code == 6 ? 0 : code == 7 ? 1 : t.hw[7] == 0 ? 2 : 3;
        t.sgn = code == 20 || code == 21 || code == 3 || code == 5;
        t.sx = (uint32_t)(32 - bits);
        bool umax = code == 0 || code == 1 || code == 2 || code == 4;
        t.cmax = (TXR)(umax ? (int64_t)((1ull << bits) - 1) : (int64_t)((1ull << (bits - 1)) - 1));
        return t;
    }
    static inline int64_t txCh(TxD t) { return (int64_t)t.hw[3]; }
    static inline int64_t txLayers(TxD t) { return tx_max64(1, (int64_t)t.hw[8]); }
    static inline int64_t txDim(TxD t, int i) { return tx_max64(1, (int64_t)t.hw[9 + i]); }
    static inline int64_t txLevels(TxD t) { return tx_max64(1, (int64_t)t.hw[12]); }
    static inline int64_t lvD(TxD t, int64_t lv, int i) { return tx_max64(1, txDim(t, i) >> lv); }
    static inline int64_t lvTexels(TxD t, int64_t lv) { return txLayers(t) * lvD(t, lv, 0) * lvD(t, lv, 1) * lvD(t, lv, 2); }
    static inline int64_t txSamples(TxD t) { return (int64_t)t.hw[14]; }
    static inline int64_t lvOff(TxD t, int64_t lv)
    {
        int64_t o = 0;
        for (int64_t l = 0; l < lv && l < 16; l++)
            o += lvTexels(t, l);
        return o;
    }
    static inline int64_t effMip(TxD t) { return t.mip; }
    static inline int64_t minLodW(TxD t) { return t.minLod; }
    static inline int64_t maxLodW(TxD t) { return t.maxLod; }
    static inline int txEbOf(uint64_t c) { return (c == 0 || c == 20) ? 1 : (c == 1 || c == 21 || c == 6) ? 2 : 4; }
    static inline int64_t effFilter(TxD t) { return t.filter; }
    static inline int64_t effAddr(TxD t) { return t.addr; }
    static inline int64_t effNorm(TxD t) { return t.norm; }

    // i mod n in [0, n) (n > 0): an index already in range as it is, 32-bit operands with a 32-bit remainder (the
    // 64-bit one is a long software division), anything else in 64 bits
    static inline int64_t tx_mod(int64_t i, int64_t n)
    {
        if ((uint64_t)i < (uint64_t)n)
            return i;
        if (n <= 0x7FFFFFFF && i >= -0x7FFFFFFF && i <= 0x7FFFFFFF)
        {
            int32_t r = (int32_t)i % (int32_t)n;
            return r < 0 ? r + n : r;
        }
        return ((i % n) + n) % n;
    }
    static inline int64_t adIdx(int64_t md, int64_t i, int64_t n)
    {
        switch (md)
        {
        case 0: return tx_mod(i, n);
        case 3:
        {
            int64_t m = tx_mod(i, 2 * n);
            return m < n ? m : 2 * n - m - 1;
        }
        case 2: return (i >= 0 && i < n) ? i : -1;
        default: return tx_min64(tx_max64(i, 0), n - 1);
        }
    }
    static inline int64_t amEff(int64_t am, int64_t nm) { return (nm != 1 && (am == 0 || am == 3)) ? 1 : am; }
    // a channel's bits v (eb bytes) as a value: f16, f32, the integer (sign-extended from its width when signed)
    // or that over the format's largest value, at least -1
    static inline TXR convF(TxD t, uint32_t v)
    {
        if (t.kind == 0)
            return tx_dec(v, 11, 5);
        if (t.kind == 1)
            return f32d(v);
        TXR x = t.sgn ? (TXR)((int32_t)(v << t.sx) >> t.sx) : (TXR)v;
        if (t.kind == 2)
            return x;
        TXR r = x / t.cmax;
        return r >= -TXR(1.0) ? r : -TXR(1.0);
    }
    struct V4
    {
        TXR v[4];
    };
    // the texel at a: its four channels (convF of each), with one branch on the channel width and one on the format
    // for the four (both the same for every texel of a fetch); a missing channel reads the last one's bytes again
    // (a texel's own) and gives way to its default
    static inline V4 texelAt(TxD t, uint64_t a)
    {
        uint32_t v[4] = {0, 0, 0, 0};
        int last = t.chn - 1;
        if (t.chn > 0)
        {
            if (t.eb == 1)
                for (int c = 0; c < 4; c++)
                    v[c] = (uint32_t)tx_rd124(a + (uint64_t)(c < last ? c : last), 1);
            else if (t.eb == 2)
                for (int c = 0; c < 4; c++)
                    v[c] = (uint32_t)tx_rd124(a + 2 * (uint64_t)(c < last ? c : last), 2);
            else
                for (int c = 0; c < 4; c++)
                    v[c] = (uint32_t)tx_rd124(a + 4 * (uint64_t)(c < last ? c : last), 4);
        }
        V4 r;
        if (t.kind == 0)
            for (int c = 0; c < 4; c++)
                r.v[c] = tx_dec(v[c], 11, 5);
        else if (t.kind == 1)
            for (int c = 0; c < 4; c++)
                r.v[c] = f32d(v[c]);
        else
            for (int c = 0; c < 4; c++)
            {
                TXR x = t.sgn ? (TXR)((int32_t)(v[c] << t.sx) >> t.sx) : (TXR)v[c];
                if (t.kind == 3)
                {
                    x = x / t.cmax;
                    x = x >= -TXR(1.0) ? x : -TXR(1.0);
                }
                r.v[c] = x;
            }
        for (int c = 0; c < 4; c++)
            if (c >= t.chn)
                r.v[c] = c == 3 ? TXR(1.0) : TXR(0.0);
        return r;
    }
    // Q: level, offsets x y z, depth compare, reference bits, sample, and the level's first texel lvOff(lv) (set by
    // sample, once for its texels: a loop over the levels)
    struct TxQ
    {
        int64_t lv, o[3];
        bool dc;
        uint32_t ref;
        int64_t smp, off;
    };
    static inline V4 texel(TxD t, TxQ q, int64_t i, int64_t j, int64_t k, int64_t l)
    {
        V4 r = {{0, 0, 0, 0}};
        if (!(i < 0 || j < 0 || k < 0))
        {
            int64_t ti = q.off + ((l * lvD(t, q.lv, 2) + k) * lvD(t, q.lv, 1) + j) * lvD(t, q.lv, 0) + i;
            int eb = t.eb;
            uint64_t a = t.hw[1] + (uint64_t)((ti * tx_max64(1, txSamples(t)) + q.smp) * txCh(t) * eb);
            // pitched linear memory (cuTexObjectCreate, CU_RESOURCE_TYPE_PITCH2D): row pitch in bytes in the high
            // half of word 13, one level, one layer, one sample
            if (int64_t pitch = (int64_t)(t.hw[13] >> 32))
                a = t.hw[1] + (uint64_t)((k * lvD(t, q.lv, 1) + j) * pitch + i * txCh(t) * eb);
            r = texelAt(t, a);
        }
        if (!q.dc)
            return r;
        TXR ref = f32d(q.ref);
        V4 d = {{(ref <= r.v[0]) ? TXR(1.0) : TXR(0.0), 0, 0, TXR(1.0)}};
        return d;
    }
    static inline TXR lerpF(TXR a, TXR b, TXR w) { return (TXR(1.0) - w) * a + w * b; }
    static inline V4 lerp4(V4 a, V4 b, TXR w)
    {
        V4 r;
        for (int c = 0; c < 4; c++)
            r.v[c] = lerpF(a.v[c], b.v[c], w);
        return r;
    }
    static inline TXR posF(TXR x, int64_t n, int64_t nm) { return nm == 1 ? x * (TXR)n : x; }
    static inline int64_t tIdx(TxD t, TxQ q, int64_t am, int64_t nm, TXR x, int64_t d, int dim, int lin)
    {
        TXR p = posF(x, lvD(t, q.lv, dim), nm);
        return adIdx(amEff(am, nm), tx_flo(lin ? p - TXR(0.5) : p) + d + q.o[dim], lvD(t, q.lv, dim));
    }
    static inline TXR tW(TxD t, TxQ q, int64_t nm, TXR x, int dim) { return tx_qw(posF(x, lvD(t, q.lv, dim), nm) - TXR(0.5)); }
    static inline V4 sample(TxD t, TxQ q, int64_t f, int64_t am, int64_t nm, TXR x, TXR y, TXR z, int64_t l, int r)
    {
        q.off = lvOff(t, q.lv);
        if (f == 1)
        {
            int64_t ix0 = tIdx(t, q, am, nm, x, 0, 0, 1), ix1 = tIdx(t, q, am, nm, x, 1, 0, 1);
            int64_t jy0 = r >= 2 ? tIdx(t, q, am, nm, y, 0, 1, 1) : 0, jy1 = r >= 2 ? tIdx(t, q, am, nm, y, 1, 1, 1) : 0;
            int64_t kz0 = r >= 3 ? tIdx(t, q, am, nm, z, 0, 2, 1) : 0, kz1 = r >= 3 ? tIdx(t, q, am, nm, z, 1, 2, 1) : 0;
            TXR wx = tW(t, q, nm, x, 0), wy = r >= 2 ? tW(t, q, nm, y, 1) : TXR(0.0), wz = r >= 3 ? tW(t, q, nm, z, 2) : TXR(0.0);
            V4 a = lerp4(lerp4(texel(t, q, ix0, jy0, kz0, l), texel(t, q, ix1, jy0, kz0, l), wx),
                         lerp4(texel(t, q, ix0, jy1, kz0, l), texel(t, q, ix1, jy1, kz0, l), wx), wy);
            if (r < 3)
                return lerp4(a, a, TXR(0.0));
            V4 b = lerp4(lerp4(texel(t, q, ix0, jy0, kz1, l), texel(t, q, ix1, jy0, kz1, l), wx),
                         lerp4(texel(t, q, ix0, jy1, kz1, l), texel(t, q, ix1, jy1, kz1, l), wx), wy);
            return lerp4(a, b, wz);
        }
        return texel(t, q, tIdx(t, q, am, nm, x, 0, 0, 0), r >= 2 ? tIdx(t, q, am, nm, y, 0, 1, 0) : 0,
                     r >= 3 ? tIdx(t, q, am, nm, z, 0, 2, 0) : 0, l);
    }
    static inline TXR tx_minF(TXR a, TXR b) { return a <= b ? a : b; }
    static inline TXR tx_maxF(TXR a, TXR b) { return a >= b ? a : b; }
    static inline TXR lamClamp(TxD t, TXR lam)
    {
        return tx_minF(tx_maxF(tx_maxF(lam, (TXR)minLodW(t) / TXR(256.0)), TXR(0.0)),
                       tx_minF((TXR)maxLodW(t) / TXR(256.0), (TXR)(txLevels(t) - 1)));
    }
    static inline V4 mipSample(TxD t, bool uselod, TXR lam, TxQ q, int64_t f, int64_t am, int64_t nm, TXR x, TXR y,
                               TXR z, int64_t l, int r)
    {
        if (!uselod)
            return sample(t, q, f, am, nm, x, y, z, l, r);
        TXR lc = lamClamp(t, lam);
        if (effMip(t) == 1)
        {
            TxQ q0 = q, q1 = q;
            q0.lv = tx_flo(lc);
            q1.lv = tx_min64(tx_flo(lc) + 1, txLevels(t) - 1);
            return lerp4(sample(t, q0, f, am, nm, x, y, z, l, r), sample(t, q1, f, am, nm, x, y, z, l, r), tx_qw(lc));
        }
        TxQ q0 = q;
        q0.lv = tx_min64(tx_flo(lc + TXR(0.5)), txLevels(t) - 1);
        return sample(t, q0, f, am, nm, x, y, z, l, r);
    }
    static inline TXR lamLog(TXR s) { return s > 0 ? tx_log2(s) / TXR(2.0) : -TXR(1000.0); }
    static inline TXR gradLam(TxD t, int64_t nm, int r, const TXR *dx, const TXR *dy, TXR sd)
    {
        TXR lx = 0, ly = 0;
        for (int i = r - 1; i >= 0; i--)
        {
            TXR sc = nm == 1 ? (TXR)txDim(t, i) / sd : TXR(1.0) / sd;
            TXR tx = dx[i] * sc, ty = dy[i] * sc;
            lx = tx * tx + lx;
            ly = ty * ty + ly;
        }
        return lamLog(tx_maxF(lx, ly));
    }
    static inline int cubeFace(TXR x, TXR y, TXR z)
    {
        TXR ax = tx_abs(x), ay = tx_abs(y), az = tx_abs(z);
        if (ax >= ay && ax >= az)
            return x >= 0 ? 0 : 1;
        if (ax < ay && ay >= az)
            return y >= 0 ? 2 : 3;
        return z >= 0 ? 4 : 5;
    }
    static inline TXR cubeMa(TXR x, TXR y, TXR z)
    {
        int f = cubeFace(x, y, z);
        return f < 2 ? tx_abs(x) : f < 4 ? tx_abs(y) : tx_abs(z);
    }
    static inline TXR cubeSC(TXR x, TXR y, TXR z)
    {
        switch (cubeFace(x, y, z))
        {
        case 0: return -z;
        case 1: return z;
        case 5: return -x;
        default: return x;
        }
    }
    static inline TXR cubeTC(TXR x, TXR y, TXR z)
    {
        switch (cubeFace(x, y, z))
        {
        case 2: return z;
        case 3: return -z;
        default: return -y;
        }
    }
    static inline TXR cubeNorm(TXR s, TXR ma) { return ma > 0 ? (s / ma + TXR(1.0)) * TXR(0.5) : TXR(0.5); }

    // ctrl: 0-3 geometry (1 1d, 2 2d, 3 3d, 4 a1d, 5 a2d, 6 cube, 7 acube, 8 2dms, 9 a2dms), 4-5 lod (1 level, 2 grad),
    // 6 .ctype .f32, 8 offsets, 9 depth compare, 10-12 result (0 f32, 1 s32, 2 u32, 3 f16, 4 f16x2), 13-14 tld4
    // component, 15 tld4
    static inline TXR coordF(uint32_t v, bool f32) { return f32 ? f32d(v) : (TXR)(int32_t)v; }
    static inline V4 tex_core(TxH2 ts, TxU4 c, TxU4 A, TxU4 B, TxU4 C, uint32_t ctrl)
    {
        TxD t = txD(ts.x, ts.y);
        uint32_t geom = ctrl & 15, nl = (ctrl >> 4) & 3;
        bool cf32 = (ctrl >> 6) & 1;
        TxQ q = {0, {0, 0, 0}, false, 0, 0, 0};
        if ((ctrl >> 8) & 1)
        {
            q.o[0] = (int32_t)C.x;
            q.o[1] = (int32_t)C.y;
            q.o[2] = (int32_t)C.z;
        }
        if ((ctrl >> 9) & 1)
        {
            q.dc = true;
            q.ref = C.w;
        }
        V4 z4 = {{0, 0, 0, 0}};
        bool arr = geom == 4 || geom == 5 || geom == 7;
        int rank = (geom == 1 || geom == 4) ? 1 : geom == 3 ? 3 : 2;
        if ((ctrl >> 15) & 1)
        {
            // tld4: the four texels of the bilinear footprint, one component
            TXR x, y;
            int64_t l, nm;
            if (geom == 6 || geom == 7)
            {
                int o = geom == 7 ? 1 : 0;
                TXR cx = f32d(c[o]), cy = f32d(c[o + 1]), cz = f32d(c[o + 2]);
                TXR ma = cubeMa(cx, cy, cz);
                x = cubeNorm(cubeSC(cx, cy, cz), ma);
                y = cubeNorm(cubeTC(cx, cy, cz), ma);
                l = 6 * tx_min64(geom == 7 ? (int64_t)c.x : 0, tx_max64(txLayers(t) / 6 - 1, 0)) + cubeFace(cx, cy, cz);
                nm = 1;
            }
            else
            {
                int o = arr ? 1 : 0;
                x = f32d(c[o]);
                y = f32d(c[o + 1]);
                l = arr ? tx_min64((int64_t)c.x, txLayers(t) - 1) : 0;
                nm = effNorm(t);
            }
            int64_t am = effAddr(t);
            int cc = (ctrl >> 13) & 3;
            int64_t i0 = tIdx(t, q, am, nm, x, 0, 0, 1), i1 = tIdx(t, q, am, nm, x, 1, 0, 1);
            int64_t j0 = tIdx(t, q, am, nm, y, 0, 1, 1), j1 = tIdx(t, q, am, nm, y, 1, 1, 1);
            V4 r = {{texel(t, q, i0, j1, 0, l).v[cc], texel(t, q, i1, j1, 0, l).v[cc], texel(t, q, i1, j0, 0, l).v[cc],
                     texel(t, q, i0, j0, 0, l).v[cc]}};
            return r;
        }
        if (geom == 8 || geom == 9)
        {
            bool ar = geom == 9;
            int o = ar ? 1 : 0;
            int64_t smp = (int64_t)c[o];
            if (cf32 || nl || q.dc || txSamples(t) <= 0 || smp >= txSamples(t))
                return z4;
            TxQ q2 = {0, {q.o[0], q.o[1], q.o[2]}, false, 0, smp, 0};
            return sample(t, q2, 0, effAddr(t), effNorm(t), coordF(c[o + 1], false), coordF(c[o + 2], false), TXR(0.0),
                          ar ? tx_min64((int64_t)c.x, txLayers(t) - 1) : 0, 2);
        }
        TXR dx[4] = {f32d(A.x), f32d(A.y), f32d(A.z), f32d(A.w)};
        TXR dy[4] = {f32d(B.x), f32d(B.y), f32d(B.z), f32d(B.w)};
        if (geom == 6 || geom == 7)
        {
            int o = geom == 7 ? 1 : 0;
            TXR x = f32d(c[o]), y = f32d(c[o + 1]), z = f32d(c[o + 2]);
            TXR ma = cubeMa(x, y, z);
            TXR lam = nl == 0 ? TXR(0.0) : nl == 1 ? coordF(A.x, cf32) : gradLam(t, 1, 3, dx, dy, ma * TXR(2.0));
            return mipSample(t, nl > 0, lam, q, effFilter(t), 1, 1, cubeNorm(cubeSC(x, y, z), ma), cubeNorm(cubeTC(x, y, z), ma),
                             TXR(0.0), 6 * tx_min64(geom == 7 ? (int64_t)c.x : 0, tx_max64(txLayers(t) / 6 - 1, 0)) + cubeFace(x, y, z), 2);
        }
        int o = arr ? 1 : 0;
        TXR lam = nl == 0 ? TXR(0.0) : nl == 1 ? coordF(A.x, cf32) : gradLam(t, effNorm(t), rank, dx, dy, TXR(1.0));
        return mipSample(t, nl > 0, lam, q, cf32 ? effFilter(t) : 0, effAddr(t), effNorm(t), coordF(c[o], cf32),
                         o + 1 < 4 ? coordF(c[o + 1], cf32) : TXR(0.0), o + 2 < 4 ? coordF(c[o + 2], cf32) : TXR(0.0),
                         arr ? tx_min64((int64_t)c.x, txLayers(t) - 1) : 0, rank);
    }
    static inline uint32_t tx_out(TXR f, uint32_t kind)
    {
        switch (kind)
        {
        case 1:
        case 2: return (uint32_t)(int64_t)f;
        case 3:
        case 4: return (uint32_t)tx_enc(f, 11, 5);
        default: return (uint32_t)tx_enc(f, 24, 8);
        }
    }
    TxU4 TXF(tex_v4_32)(TxH2 ts, TxU4 c, TxU4 A, TxU4 B, TxU4 C, uint32_t ctrl)
    {
        V4 r = tex_core(ts, c, A, B, C, ctrl);
        uint32_t k = (ctrl >> 10) & 7;
        return TxU4{tx_out(r.v[0], k), tx_out(r.v[1], k), tx_out(r.v[2], k), tx_out(r.v[3], k)};
    }
    TxS4 TXF(tex_v4_16)(TxH2 ts, TxU4 c, TxU4 A, TxU4 B, TxU4 C, uint32_t ctrl)
    {
        V4 r = tex_core(ts, c, A, B, C, ctrl);
        return TxS4{(uint16_t)tx_out(r.v[0], 3), (uint16_t)tx_out(r.v[1], 3), (uint16_t)tx_out(r.v[2], 3), (uint16_t)tx_out(r.v[3], 3)};
    }
    TxU2 TXF(tex_v2_f16x2)(TxH2 ts, TxU4 c, TxU4 A, TxU4 B, TxU4 C, uint32_t ctrl)
    {
        V4 r = tex_core(ts, c, A, B, C, ctrl);
        return TxU2{tx_out(r.v[0], 3) | (tx_out(r.v[1], 3) << 16), tx_out(r.v[2], 3) | (tx_out(r.v[3], 3) << 16)};
    }

