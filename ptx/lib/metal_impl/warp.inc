// Included inside extern "C" of zluda_ptx_metal_impl.cpp (after float.inc): warp collectives lowered by
// ptx_parser/src/helper_table/warp.rs.  Sail: ptx_coll.sail (collCompute).  The lanes taking part in an
// instance are the non-exited lanes of the membermask; on AGX a SIMD-group runs its 32 lanes in lockstep
// and exited (or diverged) lanes are inactive, so they are the active lanes of the mask.
    static inline uint32_t tg_volume_core()
    {
        return __zluda_ptx_impl_sreg_ntid(0) * __zluda_ptx_impl_sreg_ntid(1) * __zluda_ptx_impl_sreg_ntid(2);
    }
    static inline uint32_t coll_lanes(uint32_t mask) { return ballot32(true) & mask; }

    // kind: 0 all, 1 any, 2 uni, 3 ballot; bit 4: the source predicate is negated
    static inline uint32_t warp_vote(bool p, uint32_t mask, uint32_t kind)
    {
        bool v = (kind >> 4) & 1 ? !p : p;
        uint32_t part = coll_lanes(mask);
        uint32_t b = ballot32(v) & part;
        switch (kind & 15)
        {
        case 0: return b == part;
        case 1: return b != 0;
        case 2: return b == part || b == 0;
        default: return b;
        }
    }
    bool FUNC(warp_vote_pred)(bool p, uint32_t mask, uint32_t kind) { return warp_vote(p, mask, kind) != 0; }
    uint32_t FUNC(warp_vote_ballot)(bool p, uint32_t mask, uint32_t kind) { return warp_vote(p, mask, kind); }

    uint32_t FUNC(warp_match_any_32)(uint32_t a, uint32_t mask) { return same_lanes(a, coll_lanes(mask), false); }
    uint32_t FUNC(warp_match_any_64)(uint64_t a, uint32_t mask) { return same_lanes(a, coll_lanes(mask), true); }
    // match.all: "d is set to mask corresponding to non-exited threads in membermask" when all values agree (every
    // lane of the part equal to its lowest lane's value)
    static inline B32Pred match_all(uint64_t a, uint32_t mask, bool wide)
    {
        uint32_t part = coll_lanes(mask);
        const uint16_t ld = (uint16_t)(part ? __builtin_ctz(part) : 0);
        const uint32_t lo = air_simd_shuffle((uint32_t)a, ld);
        const uint32_t hi = wide ? air_simd_shuffle((uint32_t)(a >> 32), ld) : 0u;
        const bool eq = (wide ? (((uint64_t)hi << 32) | lo) : (uint64_t)lo) == (wide ? a : (uint64_t)(uint32_t)a);
        bool ok = (ballot32(eq) & part) == part;
        return B32Pred{ok ? part : 0u, (uint32_t)ok};
    }
    B32Pred FUNC(warp_match_all_32)(uint32_t a, uint32_t mask) { return match_all(a, mask, false); }
    B32Pred FUNC(warp_match_all_64)(uint64_t a, uint32_t mask) { return match_all(a, mask, true); }
    uint32_t FUNC(warp_match_all_d_32)(uint32_t a, uint32_t mask) { return match_all(a, mask, false).x; }
    uint32_t FUNC(warp_match_all_d_64)(uint64_t a, uint32_t mask) { return match_all(a, mask, true).x; }
    bool FUNC(warp_match_all_pred_32)(uint32_t a, uint32_t mask) { return match_all(a, mask, false).y != 0; }
    bool FUNC(warp_match_all_pred_64)(uint64_t a, uint32_t mask) { return match_all(a, mask, true).y != 0; }

    // elect.sync: the lowest lane of the membermask is the leader
    static inline uint32_t elect_leader(uint32_t mask)
    {
        uint32_t part = coll_lanes(mask);
        return part ? (uint32_t)__builtin_ctz(part) : 0u;
    }
    B32Pred FUNC(warp_elect)(uint32_t mask)
    {
        uint32_t l = elect_leader(mask);
        return B32Pred{l, (uint32_t)(l == __zluda_ptx_impl_sreg_laneid())};
    }
    bool FUNC(warp_elect_pred)(uint32_t mask) { return elect_leader(mask) == __zluda_ptx_impl_sreg_laneid(); }
    uint32_t FUNC(warp_elect_lane)(uint32_t mask) { return elect_leader(mask); }

    // redux.sync: ctrl op 0-3 (add min max and or xor), type 4-7 (u32 s32 b32 f32), .abs 8, .NaN 9, .ftz 10
    static inline uint32_t redux_step(uint32_t ctrl, uint32_t a, uint32_t b)
    {
        uint32_t op = ctrl & 15, ty = (ctrl >> 4) & 15;
        if (ty == 3 && (op == 1 || op == 2))
            return (uint32_t)fp_minmax((ctrl >> 10) & 1, (ctrl >> 9) & 1, false, T_F32, a, b, op == 1);
        switch (op)
        {
        case 0: return a + b;
        case 1: return ty == 1 ? ((int32_t)a <= (int32_t)b ? a : b) : (a <= b ? a : b);
        case 2: return ty == 1 ? ((int32_t)a >= (int32_t)b ? a : b) : (a >= b ? a : b);
        case 3: return a & b;
        case 4: return a | b;
        default: return a ^ b;
        }
    }
    uint32_t FUNC(warp_redux)(uint32_t a, uint32_t mask, uint32_t ctrl)
    {
        uint32_t part = coll_lanes(mask);
        const uint32_t op = ctrl & 15, ty = (ctrl >> 4) & 15;
        // integer operations over every active lane (the membermask holds them all): one hardware reduction
        if (ty != 3 && part == ballot32(true))
        {
            switch (op)
            {
            case 0: return air_simd_sum_u32(a);
            case 1: return ty == 1 ? air_simd_min_s32(a) : air_simd_min_u32(a);
            case 2: return ty == 1 ? air_simd_max_s32(a) : air_simd_max_u32(a);
            case 3: return air_simd_and_u32(a);
            case 4: return air_simd_or_u32(a);
            default: return air_simd_xor_u32(a);
            }
        }
        if (((ctrl >> 4) & 15) == 3 && ((ctrl >> 8) & 1))
            a &= 0x7FFFFFFFu;
        uint32_t acc = 0;
        bool first = true;
        for (uint16_t l = 0; l < 32; l++)
        {
            uint32_t o = air_simd_shuffle(a, l);
            if (!((part >> l) & 1))
                continue;
            acc = first ? o : redux_step(ctrl, acc, o);
            first = false;
        }
        return acc;
    }

    // coll_test (the formal model's rendezvous test): kind 0 sum of the lanes' values, 1 the value of the lowest lane
    uint32_t FUNC(warp_coll_test)(uint32_t a, uint32_t mask, uint32_t kind)
    {
        uint32_t part = coll_lanes(mask);
        if (kind == 1)
            return air_simd_shuffle(a, (uint16_t)(part ? __builtin_ctz(part) : 0));
        uint32_t s = 0;
        for (uint16_t l = 0; l < 32; l++)
        {
            uint32_t o = air_simd_shuffle(a, l);
            if ((part >> l) & 1)
                s += o;
        }
        return s;
    }

    // ---- named CTA barriers with thread counts and reductions (bar.red, bar.sync a, b) ----
    // Sail: ptx_sched.sail (barriers count whole warps: a warp arrives for its 32 threads once its non-exited threads
    // have arrived).  A barrier of the whole CTA uses the AGX threadgroup barrier; one of fewer threads a software barrier in threadgroup memory: per barrier id, the arrived thread count, a generation
    // and the reduction of the current and the next generation.  A warp's lowest active lane arrives for it; the warp
    // then waits (spins) until the generation changes.  Threadgroup memory starts zeroed in the AGX model.
    static SHARED_SPACE uint32_t nbar_state[16 * 4];
    static inline uint32_t nbar_need(uint32_t count)
    {
        uint32_t all = (tg_volume_core() + 31u) & ~31u;
        uint32_t n = count ? ((count + 31u) & ~31u) : all;
        return n > all ? all : n;
    }
    // The count of true predicates over the whole CTA (a reduction every thread of the CTA takes part in), at the AGX
    // threadgroup barrier.  __zluda_cta_epoch() points to a variable of the kernel counting the thread's CTA-wide
    // reductions so far (air_lower.cpp resolveCtaEpoch: registers once inlined), so it is the same k in every thread
    // of a reduction.  Reduction k > 0 takes one barrier: each SIMD group stores (k, its count) in slot
    // [k & 1][its group] before it, and every thread then sums the slots [k & 1][*] tagged k.
    // A slot of that parity is stored next by reduction k + 2, after reduction k + 1's barrier, which no thread
    // passes before every thread has read it here.  A SIMD group whose threads have all exited stores nothing: its
    // slots keep an older tag.  Reduction 0 takes two barriers (a count that only grows, read before the first and
    // after the second, the difference being the reduction's count whatever the memory held at the start), and
    // between them, where no slot is stored (reduction 1 stores after the second), every SIMD group tags all the
    // slots stale, so none left by an earlier threadgroup is read.  A null pointer (a reduction left outside a
    // kernel) and clusters (a threadgroup of several CTAs) take two barriers every time.
    uint32_t *__zluda_cta_epoch(void);
    static SHARED_SPACE uint32_t nbar_full;
    static SHARED_SPACE uint64_t cta_red_slot[64];
    static inline uint32_t cta_count(bool p)
    {
        const uint32_t act = ballot32(true), mine = __builtin_popcount(ballot32(p));
        const uint32_t lane = __zluda_ptx_impl_sreg_laneid();
        uint32_t *ep = __zluda_cta_epoch();
        const uint32_t k = ep ? *ep : 0;
        if (ep)
            *ep = k + 1;
        volatile SHARED_SPACE uint64_t *slot = cta_red_slot + (k & 1) * 32;
        const uint32_t sg = ((__zluda_metal_thread_position_in_threadgroup(0) +
                              __zluda_metal_threads_per_threadgroup(0) *
                                  (__zluda_metal_thread_position_in_threadgroup(1) +
                                   __zluda_metal_threads_per_threadgroup(1) *
                                       __zluda_metal_thread_position_in_threadgroup(2))) >>
                             5) &
                            31;
        if (__builtin_expect(k != 0 && act == ~0u && cluster_size() == 1, 1))
        {
            // (every lane stores the same value; the slots of groups the CTA does not have are tagged stale)
            slot[sg] = (uint64_t)k << 32 | mine;
            air_wg_barrier(3, 1);
            const uint64_t w = slot[lane];
            return air_simd_sum_u32((uint32_t)(w >> 32) == k ? (uint32_t)w : 0u);
        }
        const uint32_t nsg = (tg_volume_core() + 31u) >> 5;
        if (k == 0 || cluster_size() != 1)
        {
            const bool leader = __builtin_ctz(act) == lane;
            uint32_t v0 = *(volatile SHARED_SPACE uint32_t *)&nbar_full;
            air_wg_barrier(3, 1);
            if (leader && mine)
                __atomic_fetch_add(&nbar_full, mine, __ATOMIC_RELAXED);
            if (ep)
            {
                // (volatile: not a memset, which the backend writes byte by byte)
                volatile SHARED_SPACE uint64_t *all = cta_red_slot;
                all[lane] = all[lane + 32] = ~0ull;
                if (act != ~0u && leader)
                    for (uint32_t j = 0; j < 64; j++)
                        all[j] = ~0ull;
            }
            air_wg_barrier(3, 1);
            return *(volatile SHARED_SPACE uint32_t *)&nbar_full - v0;
        }
        // a SIMD group with inactive lanes: as above, each of its threads summing every slot
        slot[sg] = (uint64_t)k << 32 | mine;
        air_wg_barrier(3, 1);
        uint32_t n = 0;
        for (uint32_t j = 0; j < nsg; j++)
        {
            const uint64_t x = slot[j];
            n += (uint32_t)(x >> 32) == k ? (uint32_t)x : 0u;
        }
        return n;
    }
    // kind 0: popc of the predicates; 1 and; 2 or (the reduction counts the true predicates)
    static inline uint32_t nbar(uint32_t id, uint32_t count, bool p, bool wait = true)
    {
        volatile SHARED_SPACE uint32_t *s = &nbar_state[(id & 15) * 4];
        uint32_t act = ballot32(true);
        uint32_t mine = __builtin_popcount(ballot32(p) & act);
        bool leader = __builtin_ctz(act) == __zluda_ptx_impl_sreg_laneid();
        uint32_t need = nbar_need(count);
        if (!__zluda_bar_arrive() && need >= ((tg_volume_core() + 31u) & ~31u))
            return cta_count(p); // the whole CTA
        // (the generation is read before the SIMD-group barrier: the leader may complete the barrier and advance
        // it as soon as every lane has passed the barrier, and a lane reading it later would wait for the next one)
        uint32_t g = __atomic_load_n((SHARED_SPACE uint32_t *)&s[1], __ATOMIC_SEQ_CST);
        air_simdgroup_barrier(2, 1);
        if (leader)
        {
            __atomic_fetch_add((SHARED_SPACE uint32_t *)&s[2 + (g & 1)], mine, __ATOMIC_SEQ_CST);
            uint32_t old = __atomic_fetch_add((SHARED_SPACE uint32_t *)&s[0], 32u, __ATOMIC_SEQ_CST);
            if (old + 32u >= need)
            {
                s[0] = 0;
                s[2 + ((g + 1) & 1)] = 0;
                __atomic_store_n((SHARED_SPACE uint32_t *)&s[1], g + 1, __ATOMIC_SEQ_CST);
            }
        }
        if (!wait)
            return 0;
        while (__atomic_load_n((SHARED_SPACE uint32_t *)&s[1], __ATOMIC_SEQ_CST) == g)
        {
        }
        return s[2 + (g & 1)];
    }
    uint32_t FUNC(nbar_red_popc)(uint32_t id, uint32_t count, bool p, uint32_t kind)
    {
        bool v = (kind >> 4) & 1 ? !p : p;
        return nbar(id, count, v);
    }
    bool FUNC(nbar_red_pred)(uint32_t id, uint32_t count, bool p, uint32_t kind)
    {
        bool v = (kind >> 4) & 1 ? !p : p;
        uint32_t n = nbar(id, count, (kind & 15) == 1 ? !v : v);
        return (kind & 15) == 1 ? n == 0 : n != 0;
    }
    // bar.sync a, b (a thread count): the threadgroup barrier when b covers the CTA, else the software barrier
    void FUNC(bar_sync_count)(uint32_t id, uint32_t count)
    {
        if (!__zluda_bar_arrive() && nbar_need(count) >= ((tg_volume_core() + 31u) & ~31u))
            air_wg_barrier(3, 1);
        else
        {
            nbar(id, count, false);
            __atomic_thread_fence(__ATOMIC_SEQ_CST);
        }
    }
    // bar.arrive a, b: the warp arrives at the software barrier without waiting (its earlier memory accesses
    // performed before the arrival, PTX ISA 9.7.13.1)
    void FUNC(nbar_arrive)(uint32_t id, uint32_t count)
    {
        __atomic_thread_fence(__ATOMIC_SEQ_CST);
        nbar(id, count, false, false);
    }
