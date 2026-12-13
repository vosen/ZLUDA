// Included inside extern "C" of zluda_ptx_metal_impl.cpp (after float.inc, texture.inc): multimem.ld_reduce / st / red
// (ptx_parser/src/helper_table/multimem.rs).  A multimem address lies in a window of the .multimem harness directive
// (zluda_metal/tests/ptxconf/ptxconf.py): the window's 4 KiB pages start with its description (magic, window address,
// size, buffer count, buffer addresses), and the address stands for the same offset in each buffer.  Sail: ptx_mm.sail.
    static const uint64_t MM_MAGIC = 0x4D4D57494E444F57ull;
    struct MmWin
    {
        uint64_t page, base, n;
    };
    static inline MmWin mm_win(uint64_t h)
    {
        uint64_t pg = h & ~0xFFFull;
        if (tdW(pg, 0) != MM_MAGIC)
            return MmWin{pg, 0, 0};
        return MmWin{pg, tdW(pg, 1), tdW(pg, 3)};
    }
    static inline uint64_t mm_dev(MmWin w, uint64_t i, uint64_t h) { return tdW(w.page, 4 + (int)i) + (h - w.base); }

    // a value of cvt.inc type t -> XF, and back (round to nearest even)
    static inline XF mm_dec(uint64_t v, uint32_t t) { return xdec_any(v, t, false); }
    static inline uint64_t mm_enc(XF x, uint32_t t)
    {
        if (t_mini(t))
            return mk_cvt(t, x, 127, RM_RN, false, false, false);
        return xfin(x, t, RM_RN, 0, 0, 0, false);
    }
    static inline bool mm_fp8(uint32_t t) { return t == T_E4M3 || t == T_E5M2; }
    // bin(op, a): op 0 add 1 min 2 max 3 and 4 or 5 xor, on integers (cvt.inc integer codes) or floats
    static inline uint64_t mm_bin(uint32_t op, uint32_t a, uint64_t x, uint64_t y)
    {
        if (t_int(a))
        {
            int w = t_iw(a);
            uint64_t m = w == 64 ? ~0ull : (1ull << w) - 1;
            bool sg = t_signed(a);
            int64_t sx = w == 64 ? (int64_t)x : (int64_t)(x << (64 - w)) >> (64 - w);
            int64_t sy = w == 64 ? (int64_t)y : (int64_t)(y << (64 - w)) >> (64 - w);
            switch (op)
            {
            case 0: return (x + y) & m;
            case 1: return sg ? (sx <= sy ? x : y) : ((x & m) <= (y & m) ? x : y);
            case 2: return sg ? (sx >= sy ? x : y) : ((x & m) >= (y & m) ? x : y);
            case 3: return x & y;
            case 4: return x | y;
            default: return x ^ y;
            }
        }
        switch (op)
        {
        case 0: return f_elem(x, y, 0, 0 | (a << 4));
        case 1: return f_elem(x, y, 0, 4 | (a << 4));
        case 2: return f_elem(x, y, 0, 5 | (a << 4));
        case 3: return x & y;
        case 4: return x | y;
        default: return x ^ y;
        }
    }
    // mmTo / mmComb / mmBack: a lane of type l in the accumulation type a
    static inline uint64_t mm_to(uint32_t l, uint32_t a, uint64_t v)
    {
        if (l == a)
            return v;
        if (mm_fp8(l))
        {
            uint64_t h = mm_enc(mm_dec(v, l), T_F16);
            return a == T_F16 ? h : mm_enc(mm_dec(h, T_F16), a);
        }
        return mm_enc(mm_dec(v, l), a);
    }
    static inline uint64_t mm_comb(uint32_t op, uint32_t a, uint64_t x, uint64_t y)
    {
        if (mm_fp8(a))
        {
            uint64_t hx = mm_enc(mm_dec(x, a), T_F16), hy = mm_enc(mm_dec(y, a), T_F16);
            return mm_enc(mm_dec(mm_bin(op, T_F16, hx, hy), T_F16), a);
        }
        return mm_bin(op, a, x, y);
    }
    static inline uint64_t mm_back(uint32_t l, uint32_t a, uint64_t v) { return l == a ? v : mm_enc(mm_dec(v, a), l); }

    // ctrl: 0-2 op, 3-7 lane type, 8-10 lanes, 11-15 accumulation type, 16-19 element bytes, 20-23 vector length, 24 red
    static inline uint64_t mm_red_elem(MmWin w, uint64_t h, uint32_t ctrl)
    {
        uint32_t op = ctrl & 7, l = (ctrl >> 3) & 31, lanes = (ctrl >> 8) & 7, a = (ctrl >> 11) & 31, eb = (ctrl >> 16) & 15;
        int lw = 8 * (int)eb / (int)lanes;
        uint64_t lm = lw == 64 ? ~0ull : (1ull << lw) - 1;
        uint64_t out = 0;
        for (uint32_t j = 0; j < lanes; j++)
        {
            uint64_t acc = 0;
            // (a loop over the few devices, not unrolled at run time)
            _Pragma("clang loop unroll(disable)") for (uint64_t i = 0; i < w.n; i++)
            {
                uint64_t v = (tx_rd(mm_dev(w, i, h), (int)eb) >> (lw * j)) & lm;
                uint64_t x = mm_to(l, a, v);
                acc = i == 0 ? x : mm_comb(op, a, acc, x);
            }
            out |= (mm_back(l, a, acc) & lm) << (lw * j);
        }
        return out;
    }
    static inline TxL4 mm_ld(uint64_t h, uint32_t ctrl)
    {
        MmWin w = mm_win(h);
        uint32_t eb = (ctrl >> 16) & 15, n = (ctrl >> 20) & 15;
        TxL4 r = {0, 0, 0, 0};
        for (uint32_t e = 0; e < n && e < 4; e++)
            r[e] = mm_red_elem(w, h + e * eb, ctrl);
        return r;
    }
    uint32_t FUNC(mm_ld1_32)(uint64_t h, uint32_t ctrl) { return (uint32_t)mm_ld(h, ctrl).x; }
    uint16_t FUNC(mm_ld1_16)(uint64_t h, uint32_t ctrl) { return (uint16_t)mm_ld(h, ctrl).x; }
    uint64_t FUNC(mm_ld1_64)(uint64_t h, uint32_t ctrl) { return mm_ld(h, ctrl).x; }
    TxU4 FUNC(mm_ld4_32)(uint64_t h, uint32_t ctrl)
    {
        TxL4 r = mm_ld(h, ctrl);
        return TxU4{(uint32_t)r.x, (uint32_t)r.y, (uint32_t)r.z, (uint32_t)r.w};
    }
    TxS4 FUNC(mm_ld4_16)(uint64_t h, uint32_t ctrl)
    {
        TxL4 r = mm_ld(h, ctrl);
        return TxS4{(uint16_t)r.x, (uint16_t)r.y, (uint16_t)r.z, (uint16_t)r.w};
    }
    TxL4 FUNC(mm_ld4_64)(uint64_t h, uint32_t ctrl) { return mm_ld(h, ctrl); }
    // .v8 (16-bit and 8-bit element types only: .f16 .bf16 .e5m2x2 .e4m3x2 .e5m2 .e4m3, 8-bit ones in 16-bit registers)
    typedef uint16_t MmS8 __attribute__((ext_vector_type(8)));
    MmS8 FUNC(mm_ld8_16)(uint64_t h, uint32_t ctrl)
    {
        uint32_t eb = (ctrl >> 16) & 15;
        TxL4 lo = mm_ld(h, ctrl), hi = mm_ld(h + 4 * eb, ctrl);
        return MmS8{(uint16_t)lo.x, (uint16_t)lo.y, (uint16_t)lo.z, (uint16_t)lo.w,
                    (uint16_t)hi.x, (uint16_t)hi.y, (uint16_t)hi.z, (uint16_t)hi.w};
    }

    // multimem.st / red: st / red on each buffer (red: a read-modify-write of each element, compare-and-swap loops)
    static inline void mm_rmw(uint64_t addr, uint32_t eb, uint32_t ctrl, uint64_t v)
    {
        uint32_t op = ctrl & 7, l = (ctrl >> 3) & 31, lanes = (ctrl >> 8) & 7;
        int lw = 8 * (int)eb / (int)lanes;
        uint64_t lm = lw == 64 ? ~0ull : (1ull << lw) - 1;
        if (eb == 8)
        {
            TX_GLOBAL uint64_t *p = (TX_GLOBAL uint64_t *)(uintptr_t)addr;
            uint64_t old = __atomic_load_n(p, __ATOMIC_RELAXED), nw;
            do
                nw = mm_bin(op, l, old, v);
            while (!__atomic_compare_exchange_n(p, &old, nw, false, __ATOMIC_RELAXED, __ATOMIC_RELAXED));
            return;
        }
        // 32-bit word holding the element (2-byte elements: the aligned word around it)
        uint64_t wa = addr & ~3ull;
        int sh = (int)(addr - wa) * 8;
        uint32_t em = eb >= 4 ? 0xFFFFFFFFu : ((1u << (8 * eb)) - 1) << sh;
        TX_GLOBAL uint32_t *p = (TX_GLOBAL uint32_t *)(uintptr_t)wa;
        uint32_t old = __atomic_load_n(p, __ATOMIC_RELAXED), nw;
        do
        {
            uint64_t cur = (old & em) >> sh, res = 0;
            for (uint32_t j = 0; j < lanes; j++)
                res |= (mm_bin(op, l, (cur >> (lw * j)) & lm, (v >> (lw * j)) & lm) & lm) << (lw * j);
            nw = (old & ~em) | (((uint32_t)res << sh) & em);
        } while (!__atomic_compare_exchange_n(p, &old, nw, false, __ATOMIC_RELAXED, __ATOMIC_RELAXED));
    }
    static inline void mm_st(uint64_t h, TxL4 v, uint32_t ctrl)
    {
        MmWin w = mm_win(h);
        uint32_t eb = (ctrl >> 16) & 15, n = (ctrl >> 20) & 15;
        bool red = (ctrl >> 24) & 1;
        for (uint64_t i = 0; i < w.n; i++)
            for (uint32_t e = 0; e < n && e < 4; e++)
            {
                uint64_t a = mm_dev(w, i, h + e * eb);
                if (red)
                    mm_rmw(a, eb, ctrl, v[e]);
                else
                    tx_wr(a, (int)eb, v[e]);
            }
    }
    void FUNC(mm_st_32)(uint64_t h, TxU4 v, uint32_t ctrl) { mm_st(h, TxL4{v.x, v.y, v.z, v.w}, ctrl); }
    void FUNC(mm_st_16)(uint64_t h, TxS4 v, uint32_t ctrl) { mm_st(h, TxL4{v.x, v.y, v.z, v.w}, ctrl); }
    void FUNC(mm_st_64)(uint64_t h, TxL4 v, uint32_t ctrl) { mm_st(h, v, ctrl); }
    void FUNC(mm_st8_16)(uint64_t h, MmS8 v, uint32_t ctrl)
    {
        uint32_t eb = (ctrl >> 16) & 15;
        mm_st(h, TxL4{v.s0, v.s1, v.s2, v.s3}, ctrl);
        mm_st(h + 4 * eb, TxL4{v.s4, v.s5, v.s6, v.s7}, ctrl);
    }

    // ---------------------------------------------------------------- fabric (ptx_mm.sail exec_fabric)
    // the logical endpoints of the .fabric harness directive: 16 entries of 8 words (id + 1, size, buffer count, up to 5
    // buffer addresses), written by the harness through the module variable
    TX_GLOBAL uint64_t __zluda_fabric_tab[128];
    struct FbEp
    {
        int e;
        uint64_t size, n;
    };
    static inline FbEp fb_find(uint64_t le)
    {
        // (a loop, not unrolled: as mb_find)
        _Pragma("clang loop unroll(disable)") for (int i = 0; i < 16; i++)
            if (((volatile TX_GLOBAL uint64_t *)__zluda_fabric_tab)[8 * i] == le + 1)
                return FbEp{i, ((volatile TX_GLOBAL uint64_t *)__zluda_fabric_tab)[8 * i + 1],
                            ((volatile TX_GLOBAL uint64_t *)__zluda_fabric_tab)[8 * i + 2]};
        return FbEp{-1, 0, 0};
    }
    static inline uint64_t fb_dev(FbEp e, uint64_t i) { return ((volatile TX_GLOBAL uint64_t *)__zluda_fabric_tab)[8 * e.e + 3 + (int)i]; }
    // the devices of [le, off .. off + n): all (multimem) or the first
    static inline uint64_t fb_count(FbEp e, uint64_t off, uint64_t n, bool all)
    {
        if (e.e < 0 || off + n > e.size)
            return 0;
        return all ? e.n : (e.n ? 1 : 0);
    }
    typedef uint64_t FbP __attribute__((ext_vector_type(2)));
    typedef uint32_t FbQ __attribute__((ext_vector_type(2)));
    // an operation on an endpoint the table does not hold, or outside its size, fails (9.7.11.4.1): the report
    // predicate is set and the complete-tx still performed, so that the phase completes
    static inline void fb_fail(SHARED_SPACE uint64_t *bar, uint32_t tx)
    {
        mb_report_on(bar);
        __zluda_ptx_impl_mbar_tx(bar, tx, 1);
    }
    void FUNC(fabric_get)(SHARED_SPACE uint8_t *d, uint32_t lid, uint64_t loff, uint32_t n, SHARED_SPACE uint64_t *bar)
    {
        FbP le = {lid, loff};
        FbEp e = fb_find(le.x);
        if (!fb_count(e, le.y, n, false))
            return fb_fail(bar, n);
        uint64_t a = fb_dev(e, 0) + le.y;
        for (uint32_t i = 0; i < n; i++)
            d[i] = (uint8_t)tx_rd(a + i, 1);
        __zluda_ptx_impl_mbar_tx(bar, n, 1);
    }
    // ctrl: 0-3 atom op, 4-8 type, 9-12 element bytes, 13 multimem, 14 mask, 15 counted, 16 red, 17 tx in 16B units
    void FUNC(fabric_put)(FbQ lm, FbP oc, SHARED_SPACE uint8_t *s, uint32_t n, SHARED_SPACE uint64_t *bar, uint32_t ctrl)
    {
        FbP le = {lm.x, oc.x}, mc = {lm.y, oc.y};
        FbEp e = fb_find(le.x);
        bool all = (ctrl >> 13) & 1;
        uint64_t k = fb_count(e, le.y, n, all);
        if (!k || (((ctrl >> 15) & 1) && !fb_count(e, mc.y, 8, all)))
            return fb_fail(bar, n / 16);
        uint32_t eb = (ctrl >> 9) & 15;
        bool red = (ctrl >> 16) & 1;
        uint32_t mctrl = (ctrl & 15) | (((ctrl >> 4) & 31) << 3) | (1u << 8);
        for (uint64_t i = 0; i < k; i++)
        {
            uint64_t a = fb_dev(e, i) + le.y;
            if (red)
            {
                for (uint32_t j = 0; j + eb <= n; j += eb)
                {
                    uint64_t v = 0;
                    for (uint32_t b = 0; b < eb; b++)
                        v |= (uint64_t)s[j + b] << (8 * b);
                    mm_rmw(a + j, eb, mctrl, v);
                }
            }
            else
                for (uint32_t j = 0; j < n; j++)
                    if (!((ctrl >> 14) & 1) || ((mc.x >> (j % 16)) & 1))
                        tx_wr(a + j, 1, s[j]);
        }
        if ((ctrl >> 15) & 1)
        {
            // counted completion (9.7.11.4.3): the counter at every destination device counts the bytes accessed
            for (uint64_t i = 0; i < k; i++)
                __atomic_fetch_add((TX_GLOBAL uint64_t *)(uintptr_t)(fb_dev(e, i) + mc.y), (uint64_t)n, __ATOMIC_RELAXED);
        }
        __zluda_ptx_impl_mbar_tx(bar, n / 16, 1);
    }
    // try_pullred: lane 0 reduces the elements of every device into shared memory (the operation is the warp's: size
    // is the bytes of all its lanes together), as multimem.ld_reduce's mm_red_elem: each value in the accumulation
    // type, the result back in the element type.  ctrl: 0-2 op, 3-7 element type, 11-15 accumulation type, 16-19 bytes
    void FUNC(fabric_pullred)(SHARED_SPACE uint8_t *d, uint32_t lid, uint64_t loff, uint32_t n, SHARED_SPACE uint64_t *bar, uint32_t ctrl)
    {
        FbP le = {lid, loff};
        if (__zluda_ptx_impl_sreg_laneid() != 0)
            return;
        FbEp e = fb_find(le.x);
        uint64_t k = fb_count(e, le.y, n, true);
        if (!k)
            return fb_fail(bar, n);
        uint32_t eb = (ctrl >> 16) & 15, op = ctrl & 7, l = (ctrl >> 3) & 31, ac = (ctrl >> 11) & 31;
        for (uint32_t j = 0; j + eb <= n; j += eb)
        {
            uint64_t acc = 0;
            for (uint64_t i = 0; i < k; i++)
            {
                uint64_t x = mm_to(l, ac, tx_rd(fb_dev(e, i) + le.y + j, (int)eb));
                acc = i == 0 ? x : mm_comb(op, ac, acc, x);
            }
            acc = mm_back(l, ac, acc);
            for (uint32_t b = 0; b < eb; b++)
                d[j + b] = (uint8_t)(acc >> (8 * b));
        }
        __zluda_ptx_impl_mbar_tx(bar, n, 1);
    }
    // the atomic operation of try_atom on one lane: op 0-5 as mm_bin, 6 exch, 7 cas (x: the swap value)
    static inline uint64_t fb_aop(uint32_t op, uint32_t t, uint64_t old, uint64_t v, uint64_t x)
    {
        return op == 6 ? v : op == 7 ? (old == v ? x : old) : mm_bin(op, t, old, v);
    }
    // try_atom [le, off], [dst], [src], [mbar]: the old value to dst, the input (and the cas swap value 16 bytes
    // further) from src, both at the offset of off within its 16-byte chunk.  ctrl: 0-3 op, 4-8 type, 9-13 element
    // bytes, 14-15 lanes (f16x2 / bf16x2: 2)
    void FUNC(fabric_atom)(uint32_t lid, uint64_t loff, SHARED_SPACE uint8_t *dd, SHARED_SPACE uint8_t *ss, SHARED_SPACE uint64_t *bar,
                           uint32_t ctrl)
    {
        FbP le = {lid, loff};
        uint32_t op = ctrl & 15, t = (ctrl >> 4) & 31, eb = (ctrl >> 9) & 31, lanes = (ctrl >> 14) & 3;
        FbEp e = fb_find(le.x);
        if (!fb_count(e, le.y, eb, false))
            return fb_fail(bar, 1);
        uint64_t so = le.y % 16;
        uint64_t a = fb_dev(e, 0) + le.y;
        if (eb == 16)
        {
            // .b128 (exch / cas): the two 64-bit halves, the whole operation one turn of the memory lock
            uint64_t v[2], x[2], o[2];
            for (int h = 0; h < 2; h++)
            {
                v[h] = x[h] = 0;
                for (uint32_t b = 0; b < 8; b++)
                {
                    v[h] |= (uint64_t)ss[8 * h + b] << (8 * b);
                    x[h] |= (uint64_t)ss[16 + 8 * h + b] << (8 * b);
                }
            }
            MEM_SERIAL({
                volatile TX_GLOBAL uint64_t *p = (volatile TX_GLOBAL uint64_t *)(uintptr_t)a;
                o[0] = p[0];
                o[1] = p[1];
                bool eq = o[0] == v[0] && o[1] == v[1];
                if (op == 6 || eq)
                {
                    p[0] = op == 6 ? v[0] : x[0];
                    p[1] = op == 6 ? v[1] : x[1];
                }
            })
            for (int h = 0; h < 2; h++)
                for (uint32_t b = 0; b < 8; b++)
                    dd[8 * h + b] = (uint8_t)(o[h] >> (8 * b));
            __zluda_ptx_impl_mbar_tx(bar, 1, 1);
            return;
        }
        uint64_t v = 0, x = 0;
        for (uint32_t b = 0; b < eb; b++)
        {
            v |= (uint64_t)ss[so + b] << (8 * b);
            x |= (uint64_t)ss[16 + so + b] << (8 * b);
        }
        uint64_t old;
        if (eb == 8)
        {
            TX_GLOBAL uint64_t *p = (TX_GLOBAL uint64_t *)(uintptr_t)a;
            old = __atomic_load_n(p, __ATOMIC_RELAXED);
            uint64_t nw;
            do
                nw = fb_aop(op, t, old, v, x);
            while (!__atomic_compare_exchange_n(p, &old, nw, false, __ATOMIC_RELAXED, __ATOMIC_RELAXED));
        }
        else
        {
            // 32-bit elements, f16x2 / bf16x2 lane by lane
            int lw = lanes == 2 ? 16 : 32;
            uint64_t lm = lanes == 2 ? 0xFFFFull : 0xFFFFFFFFull;
            TX_GLOBAL uint32_t *p = (TX_GLOBAL uint32_t *)(uintptr_t)a;
            uint32_t o = __atomic_load_n(p, __ATOMIC_RELAXED), nw;
            do
            {
                uint64_t r = 0;
                if (op >= 6)
                    r = fb_aop(op, t, o, v, x);
                else
                    for (uint32_t j = 0; j < (lanes == 2 ? 2u : 1u); j++)
                        r |= (mm_bin(op, t, ((uint64_t)o >> (lw * j)) & lm, (v >> (lw * j)) & lm) & lm) << (lw * j);
                nw = (uint32_t)r;
            } while (!__atomic_compare_exchange_n(p, &o, nw, false, __ATOMIC_RELAXED, __ATOMIC_RELAXED));
            old = o;
        }
        for (uint32_t b = 0; b < eb; b++)
            dd[so + b] = (uint8_t)(old >> (8 * b));
        __zluda_ptx_impl_mbar_tx(bar, 1, 1);
    }
    // fabric tensor forms (9.7.11.5.7-9): [tensorMap, le, off{, counterOff}{, attributeOverrideInfo}, tensorCoords];
    // .override::global_address with the endpoint's device address at off, the attributes as cp.async.bulk.tensor's
    // (memory.rs tensor_operands: a, b and ctrl in b[7]; here also 16 .multimem, 17 .counted::bytes)
    void FUNC(fabric_tget_x)(SHARED_SPACE uint8_t *dst, uint32_t lid, FbP ot, I32x8 a, I32x8 b, SHARED_SPACE uint64_t *mb)
    {
        uint64_t off = ot.x, tmap = ot.y;
        FbEp e = fb_find(lid);
        bool bad = e.e < 0 || off >= e.size || !e.n;
        uint64_t ga = bad ? 0 : fb_dev(e, 0) + off;
        MEM_SERIAL({
            uint32_t ctrl = (uint32_t)b[7];
            Tm t;
            tm_read(tmap, &t);
            I32x8 cs = a;
            tm_override(&t, ga, a, b, ctrl, &cs);
            if (bad)
            {
                // a failed get: the report, and the complete-tx of the box's bytes
                TmIt it;
                tm_it_init(&t, &it);
                mb_report_on(mb);
                __zluda_ptx_impl_mbar_tx(mb, (uint32_t)(tm_count(&t, false, &it) * tm_eb(&t)), 1);
            }
            else
            {
                I32x8 inf = {0, 0, 0, 0, 0, 0, 0, 0};
                tma_load_impl(dst, &t, cs, mb, inf, 0);
            }
        })
    }
    // try_put / try_red .tensor: the tensor store (reduction) on each destination device, the counters, then the
    // complete-tx of sizeBytes / 16; ln: le, sizeBytes; oct: off, counterOff, tensorMap
    typedef uint64_t FbP4 __attribute__((ext_vector_type(4)));
    void FUNC(fabric_tput_x)(FbQ ln, FbP4 oct, I32x8 a, I32x8 b, SHARED_SPACE uint8_t *src, SHARED_SPACE uint64_t *mb)
    {
        uint64_t tmap = oct.z;
        FbP oc = {oct.x, oct.y};
        uint32_t ctrl = (uint32_t)b[7], n = ln.y;
        FbEp e = fb_find(ln.x);
        bool all = (ctrl >> 16) & 1, counted = (ctrl >> 17) & 1;
        uint64_t k = (e.e < 0 || oc.x >= e.size) ? 0 : all ? e.n : (e.n ? 1 : 0);
        if (!k || (counted && !fb_count(e, oc.y, 8, all)))
            return fb_fail(mb, n / 16);
        for (uint64_t d = 0; d < k; d++)
        {
            uint64_t ga = fb_dev(e, d) + oc.x;
            MEM_SERIAL({
                Tm t;
                tm_read(tmap, &t);
                I32x8 cs = a;
                tm_override(&t, ga, a, b, ctrl, &cs);
                tma_store_impl(t, cs, src, ctrl & 15);
            })
        }
        if (counted)
            for (uint64_t d = 0; d < k; d++)
                __atomic_fetch_add((TX_GLOBAL uint64_t *)(uintptr_t)(fb_dev(e, d) + oc.y), (uint64_t)n, __ATOMIC_RELAXED);
        __zluda_ptx_impl_mbar_tx(mb, n / 16, 1);
    }

    // ---------------------------------------------------------------- spcompress / spdecompress (ptx_spc.sail)
    // the element of type t (sd bits 2-4) and size es as an XF value
    static inline XF spc_val(uint32_t t, uint32_t es, uint64_t b)
    {
        if (t == 0 && es == 16)
            return xdec_any(b, T_F16, false);
        if (t == 1 && es == 16)
            return xdec_any(b, T_BF16, false);
        if (t == 0 && es == 8)
            return xdec_int(b & 255, T_U8);
        if (t == 1 && es == 8)
            return xdec_int(b & 255, T_S8);
        if (t == 6)
            return xdec_any(b, T_F32, false);
        if (t == 2)
            return xdec_any(b & 255, T_E5M2, false);
        if (t == 3)
            return xdec_any(b & 255, T_E4M3, false);
        if (t == 4)
            return xdec_any(b & 63, T_E3M2, false);
        if (t == 5)
            return xdec_any(b & 63, T_E2M3, false);
        return xf_fin(false, 0, 0);
    }
    // spcBefore: element j is selected before element i
    static inline bool spc_before(uint32_t op, XF fj, XF fi, int j, int i)
    {
        if (op & 1)
        {
            fj = xf_abs(fj);
            fi = xf_abs(fi);
        }
        bool nj = fj.c == XF_NAN, ni = fi.c == XF_NAN;
        if (nj)
            return !ni || j < i;
        if (ni)
            return false;
        int c = xf_cmp(fj, fi);
        // "The operation treats -0.0 < +0.0" (MAX / MIN; the magnitudes of MAXABS / MINABS are both +0.0)
        if (c == 0 && xf_zero(fj) && xf_zero(fi) && fj.s != fi.s)
            c = fj.s ? -1 : 1;
        return (op < 2 ? c > 0 : c < 0) || (c == 0 && j < i);
    }
    // spcompress_N: ctrl 0-4 element bits, 5-7 index bits, 8-15 data words, 16-23 metadata words. The result: the
    // metadata words, then the compressed words. In each group of 4 the two chosen elements keep their order (the
    // lower index first, as in the ISA's Figure 43), metadata and elements packed from bit 0.
    // spdecompress_N: ctrl 0-4 element bits, 5-7 index bits, 8-15 destination words, 16-22 .num, 23-25 num_src,
    // 26-30 num_target. "data[mdata[N][S]] = cdata[N][S]" in order (a later element replaces an earlier one at the
    // same index); an index past num_target (implementation-specific) is not written.
#define SPC_DEF(N)                                                                                     \
    typedef uint32_t SpV##N __attribute__((ext_vector_type(N)));                                        \
    SpV##N FUNC(spcompress_##N)(SpV##N d, uint32_t sd, uint32_t ctrl)                                   \
    {                                                                                                  \
        uint32_t es = ctrl & 31, ib = (ctrl >> 5) & 7, nd = (ctrl >> 8) & 255, nm = (ctrl >> 16) & 255; \
        uint32_t op = sd & 3, t = (sd >> 2) & 7;                                                       \
        uint32_t ne = nd * 32 / es;                                                                    \
        uint64_t em = (1ull << es) - 1;                                                                \
        SpV##N r = 0;                                                                                  \
        uint32_t km = 0, kc = 0;                                                                       \
        for (uint32_t g = 0; g + 4 <= ne; g += 4)                                                      \
        {                                                                                              \
            uint64_t el[4];                                                                            \
            XF fv[4];                                                                                  \
            for (int i = 0; i < 4; i++)                                                                \
            {                                                                                          \
                uint32_t bit = (g + i) * es;                                                           \
                el[i] = (d[bit / 32] >> (bit % 32)) & em;                                              \
                fv[i] = spc_val(t, es, el[i]);                                                         \
            }                                                                                          \
            for (int i = 0; i < 4; i++)                                                                \
            {                                                                                          \
                int rk = 0;                                                                            \
                for (int j = 0; j < 4; j++)                                                            \
                    if (j != i && spc_before(op, fv[j], fv[i], j, i))                                  \
                        rk++;                                                                          \
                if (rk < 2)                                                                            \
                {                                                                                      \
                    uint32_t wc = nm + kc / 32, wm = km / 32;                                          \
                    if (wc < N)                                                                        \
                        r[wc] |= (uint32_t)(el[i] << (kc % 32));                                       \
                    kc += es;                                                                          \
                    if (wm < N)                                                                        \
                        r[wm] |= (uint32_t)i << (km % 32);                                             \
                    km += ib;                                                                          \
                }                                                                                      \
            }                                                                                          \
        }                                                                                              \
        return r;                                                                                      \
    }                                                                                                  \
    SpV##N FUNC(spdecompress_##N)(SpV##N mv, SpV##N cv, uint32_t ctrl)                                  \
    {                                                                                                  \
        uint32_t es = ctrl & 31, ib = (ctrl >> 5) & 7, num = (ctrl >> 16) & 127, ns = (ctrl >> 23) & 7, \
                 nt = (ctrl >> 26) & 31;                                                               \
        uint64_t em = (1ull << es) - 1, im = (1ull << ib) - 1;                                         \
        SpV##N r = 0;                                                                                  \
        for (uint32_t n = 0; n < num; n++)                                                             \
            for (uint32_t s = 0; s < ns; s++)                                                          \
            {                                                                                          \
                uint32_t k = n * ns + s;                                                               \
                uint32_t cb = k * es, mb = k * ib;                                                     \
                if (cb / 32 >= N || mb / 32 >= N)                                                      \
                    continue;                                                                          \
                uint32_t v = (uint32_t)((cv[cb / 32] >> (cb % 32)) & em);                              \
                uint32_t idx = (uint32_t)((mv[mb / 32] >> (mb % 32)) & im);                            \
                if (idx >= nt)                                                                         \
                    continue;                                                                          \
                uint32_t pos = (n * nt + idx) * es;                                                    \
                if (pos / 32 < N)                                                                      \
                    r[pos / 32] = (r[pos / 32] & ~(uint32_t)(em << (pos % 32))) | (v << (pos % 32));   \
            }                                                                                          \
        return r;                                                                                      \
    }
    SPC_DEF(8)
    SPC_DEF(16)
    SPC_DEF(32)
    SPC_DEF(64)
    SPC_DEF(128)
#undef SPC_DEF

    // multimem.cp.async.bulk / multimem.cp.reduce.async.bulk: the shared bytes copied into (or reduced with) the same
    // offset of every buffer of the window; ctrl as bulk_red's (memory.inc). An address outside a window is UB: it is
    // treated as a plain global address.
    void FUNC(mm_bulk)(uint64_t h, SHARED_SPACE uint8_t *s, uint32_t n, uint32_t mask, uint32_t ctrl)
    {
        MEM_SERIAL({
            MmWin w = mm_win(h);
            uint32_t mk = (ctrl >> 16) & 1 ? mask : 0xFFFFu;
            if (w.n == 0)
                bulk_red(nullptr, h, true, (volatile SHARED_SPACE uint8_t *)s, n, ctrl, mk);
            for (uint64_t i = 0; i < w.n; i++)
                bulk_red(nullptr, mm_dev(w, i, h), true, (volatile SHARED_SPACE uint8_t *)s, n, ctrl, mk);
        })
    }
