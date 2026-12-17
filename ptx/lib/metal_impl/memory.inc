// Included inside extern "C" of zluda_ptx_metal_impl.cpp: helpers of ptx_parser/src/helper_table/memory.rs.
//
// Memory family: mbarrier objects, cp.async / cp.async.bulk / TMA (completed at issue: a legal schedule of the
// asynchronous proxy), isspacep, st.bulk, ... Semantics: PTX-formalization sail/ptx/ptx_async.sail, ptx_tma.sail.
//
// Execution model: a CTA is one threadgroup; its SIMD groups run concurrently (the AGX simulator in time
// slices). Read-modify-write sequences on
// the helpers' shared tables take a threadgroup lock (MEM_SERIAL). Blocking waits (mbarrier.try_wait) poll
// (with a memory fence) until the phase completes, and time out (return False, as the model does when no
// thread can make progress) after MB_TIMEOUT_ROUNDS rounds without any mbarrier state change.

    // ---------------------------------------------------------------- lane serialisation
// One lane at a time over the helpers' shared tables, across all the SIMD-groups of the CTA (they run
// concurrently on a GPU): a threadgroup lock holding the owner's thread index + 1, taken by the lanes of a SIMD-group one
// after another, so that no lane spins on a lock held by its own (lockstep) SIMD-group. Reentrant: helpers that hold it call others that take it (bulk copies
// complete_tx their mbarrier). Named __zluda_cluster_*: one lock for the cluster, like the mbarrier table it guards.
    static SHARED_SPACE uint32_t __zluda_cluster_mem_lock;
    static inline uint32_t mem_owner_id()
    {
        return 1u + __zluda_metal_thread_position_in_threadgroup(0) +
               __zluda_metal_threads_per_threadgroup(0) *
                   (__zluda_metal_thread_position_in_threadgroup(1) +
                    __zluda_metal_threads_per_threadgroup(1) * __zluda_metal_thread_position_in_threadgroup(2));
    }
#define MEM_SERIAL(...)                                                                                          \
    {                                                                                                            \
        uint32_t mem_me_ = mem_owner_id();                                                                       \
        bool mem_own_ = __atomic_load_n((SHARED_SPACE uint32_t *)&__zluda_cluster_mem_lock, __ATOMIC_RELAXED) == mem_me_; \
        /* the SIMD-group's lanes one after another (a loop uniform across the group, with no cross-lane        \
           operation: callers may be divergent): only one of its lanes ever waits for the lock, which another   \
           SIMD-group holds, so no code motion of the compiler can make a lane spin on a lock its own (lockstep) \
           SIMD-group holds */                                                                                   \
        for (uint32_t mem_lane_ = 0; mem_lane_ < 32; mem_lane_++)                                               \
        {                                                                                                        \
            if (mem_lane_ == __zluda_ptx_impl_sreg_laneid())                                                     \
            {                                                                                                    \
                if (!mem_own_)                                                                                   \
                    for (uint32_t mem_free_ = 0;                                                                 \
                         !__atomic_compare_exchange_n((SHARED_SPACE uint32_t *)&__zluda_cluster_mem_lock, &mem_free_, \
                                                      mem_me_, false, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED);      \
                         mem_free_ = 0)                                                                          \
                        ;                                                                                        \
                __VA_ARGS__                                                                                      \
                if (!mem_own_)                                                                                   \
                    __atomic_store_n((SHARED_SPACE uint32_t *)&__zluda_cluster_mem_lock, 0u, __ATOMIC_RELEASE);  \
            }                                                                                                    \
        }                                                                                                        \
    }

    // ---------------------------------------------------------------- mbarrier objects
    // The model keeps mbarrier objects outside memory (mb(phase, pending, expected, tx, layout) plus the
    // conditional phase and the payload reports of .layout::v1): mbarrier.init does not write the 8 bytes. The
    // helpers keep them in a table in threadgroup memory keyed by the object's threadgroup address (+1, 0 = free),
    // assumed zero at launch.
#define MB_SLOTS 32
#define MB_TIMEOUT_ROUNDS 4096 // rounds without progress before try_wait gives up (each round re-reads the table: bounded, never a hang)
#define MB_POLL_IDLE (1u << 22) // polls without a state change before try_wait gives up (SIMD groups run concurrently)
    struct MbSlot
    {
        uint32_t key;
        uint32_t phase;
        int32_t pending;
        int32_t expected;
        int32_t tx;
        uint32_t layout;
        uint32_t cphase; // the conditional phase
        uint32_t report; // bit 0: report of the current primary phase, bit 1: of the last completed one
    };
    static SHARED_SPACE uint32_t __zluda_cluster_mb_words[MB_SLOTS * 8];
    static SHARED_SPACE uint32_t __zluda_cluster_mb_epoch; // counts mbarrier state changes (progress, for try_wait's time limit)

    static inline uint32_t mb_key(SHARED_SPACE uint64_t *a) { return (uint32_t)(uintptr_t)a + 1u; }
    static inline volatile SHARED_SPACE MbSlot *mb_find(uint32_t key)
    {
        // (a loop, not unrolled: every mbarrier operation scans the table, and 32 copies of the scan made most of the
        // code of a kernel with a few of them)
        _Pragma("clang loop unroll(disable)") for (int i = 0; i < MB_SLOTS; i++)
            if (((volatile SHARED_SPACE MbSlot *)&__zluda_cluster_mb_words[8 * i])->key == key)
                return (volatile SHARED_SPACE MbSlot *)&__zluda_cluster_mb_words[8 * i];
        return nullptr;
    }
    static inline void mb_bump() { __atomic_fetch_add(&__zluda_cluster_mb_epoch, 1u, __ATOMIC_RELEASE); }
    // mbCheck: the phase completes when the pending count and the tx-count are both zero
    static inline void mb_check(volatile SHARED_SPACE MbSlot *s)
    {
        if (s->pending == 0 && s->tx == 0)
        {
            s->phase = s->phase + 1u;
            s->pending = s->expected;
            uint32_t r = s->report;
            if ((r & 1u) == 0)
                s->cphase = s->cphase + 1u;
            s->report = (r & 1u) << 1;
        }
    }

    void FUNC(mbar_init)(SHARED_SPACE uint64_t *a, uint32_t count, uint32_t layout)
    {
        MEM_SERIAL({
            uint32_t key = mb_key(a);
            volatile SHARED_SPACE MbSlot *s = mb_find(key);
            if (!s)
                s = mb_find(0);
            if (s)
            {
                s->key = key;
                s->phase = 0;
                s->pending = (int32_t)count;
                s->expected = (int32_t)count;
                s->tx = 0;
                s->layout = layout;
                s->cphase = 0;
                s->report = 0;
            }
            mb_bump();
        })
    }
    void FUNC(mbar_inval)(SHARED_SPACE uint64_t *a)
    {
        MEM_SERIAL({
            volatile SHARED_SPACE MbSlot *s = mb_find(mb_key(a));
            if (s)
                s->key = 0;
            mb_bump();
        })
    }
    // arrive / arrive_drop with an arrival count and a tx-count increment (expect_tx): returns the state before
    // the operation, phase | pending << 32 (mbState)
    uint64_t FUNC(mbar_arrive)(SHARED_SPACE uint64_t *a, uint32_t count, uint32_t tx, uint32_t drop)
    {
        uint64_t st = 0;
        MEM_SERIAL({
            volatile SHARED_SPACE MbSlot *s = mb_find(mb_key(a));
            if (s)
            {
                st = (uint64_t)s->phase | ((uint64_t)(uint32_t)s->pending << 32);
                s->tx = s->tx + (int32_t)tx;
                s->pending = s->pending - (int32_t)count;
                if (drop)
                    s->expected = s->expected - (int32_t)count;
                mb_check(s);
            }
            mb_bump();
        })
        return st;
    }
    void FUNC(mbar_arrive_nd)(SHARED_SPACE uint64_t *a, uint32_t count, uint32_t tx, uint32_t drop)
    {
        (void)__zluda_ptx_impl_mbar_arrive(a, count, tx, drop);
    }
    // expect_tx (+n) / complete_tx (-n) without an arrive
    void FUNC(mbar_tx)(SHARED_SPACE uint64_t *a, uint32_t n, uint32_t complete)
    {
        int32_t delta = complete ? -(int32_t)n : (int32_t)n;
        MEM_SERIAL({
            volatile SHARED_SPACE MbSlot *s = mb_find(mb_key(a));
            if (s)
            {
                s->tx = s->tx + delta;
                mb_check(s);
            }
            mb_bump();
        })
    }
    // a report-on (.layout::v1 objects only)
    static inline void mb_report_on(SHARED_SPACE uint64_t *a)
    {
        MEM_SERIAL({
            volatile SHARED_SPACE MbSlot *s = mb_find(mb_key(a));
            if (s && s->layout == 1)
                s->report = s->report | 1u;
        })
    }

    // ctrl: bit 0 .parity, bit 1 try_wait (potentially blocking), bit 2 .phase_type::conditional
    static inline bool mb_done(SHARED_SPACE uint64_t *a, uint64_t v, uint32_t ctrl, uint32_t *rp)
    {
        volatile SHARED_SPACE MbSlot *s = mb_find(mb_key(a));
        *rp = 0;
        if (!s)
            return false;
        bool d;
        if (ctrl & 4)
            d = (s->cphase & 1u) != (uint32_t)(v & 1);
        else if (ctrl & 1)
            d = (s->phase & 1u) != (uint32_t)(v & 1);
        else
            d = (int32_t)(s->phase - (uint32_t)v) > 0;
        if (d)
            *rp = (s->report >> 1) & 1u;
        return d;
    }
    typedef uint32_t MbWait __attribute__((ext_vector_type(2)));
    // waitComplete and reportPredicate
    MbWait FUNC(mbar_wait2)(SHARED_SPACE uint64_t *a, uint64_t v, uint32_t ctrl)
    {
        uint32_t rp = 0;
        bool done = mb_done(a, v, ctrl, &rp);
        uint32_t rounds = 0;
        uint32_t epoch = *(volatile SHARED_SPACE uint32_t *)&__zluda_cluster_mb_epoch;
        if (__zluda_simd_concurrent())
        {
            // the other SIMD groups make progress meanwhile: test_wait observes once, try_wait polls until the phase
            // completes or (its time limit, PTX ISA 9.7.13.15.16) no mbarrier changed state for MB_POLL_IDLE polls
            // Every 256 polls the waiting lanes meet at a SIMD-group operation: lanes of the same SIMD group that are
            // behind them in the program (a predicated arrive or copy before the wait loop: on a GPU the divergent
            // branch is run before the lanes reconverge at the loop) get their turn at their own SIMD-group operations
            // (mem_serial's ballot) there; without it the polling lanes would never stop for them.
            uint32_t idle = 0, polls = 0;
            while (!done && (ctrl & 2) && idle < MB_POLL_IDLE)
            {
                if ((++polls & 255u) == 0 && (uint32_t)air_simd_ballot(true) == 0u)
                    break;
                done = mb_done(a, v, ctrl, &rp);
                uint32_t e = __atomic_load_n(&__zluda_cluster_mb_epoch, __ATOMIC_ACQUIRE);
                if (e != epoch)
                    idle = 0, epoch = e;
                else
                    idle++;
            }
            __atomic_thread_fence(__ATOMIC_ACQUIRE);
            return MbWait{(uint32_t)done, done ? rp : 0u};
        }
        // test_wait yields once (a later observation is a legal schedule); try_wait until the time limit
        uint32_t limit = (ctrl & 2) ? MB_TIMEOUT_ROUNDS : 1;
        while ((uint32_t)air_simd_ballot(!done) != 0 && rounds < limit)
        {
            // (a memory fence, not a barrier: the waiting threads alone run this loop, often one lane of a
            // SIMD-group, and a barrier the other lanes never reach deadlocks)
            __atomic_thread_fence(__ATOMIC_SEQ_CST);
            if (!done)
                done = mb_done(a, v, ctrl, &rp);
            uint32_t e = *(volatile SHARED_SPACE uint32_t *)&__zluda_cluster_mb_epoch;
            if (e != epoch && (ctrl & 2))
                rounds = 0, epoch = e;
            else
                rounds++;
        }
        return MbWait{(uint32_t)done, done ? rp : 0u};
    }
    bool FUNC(mbar_wait)(SHARED_SPACE uint64_t *a, uint64_t v, uint32_t ctrl)
    {
        return __zluda_ptx_impl_mbar_wait2(a, v, ctrl).x != 0;
    }
    MbWait FUNC(mbar_wait2p)(SHARED_SPACE uint64_t *a, uint32_t v, uint32_t ctrl) { return __zluda_ptx_impl_mbar_wait2(a, v, ctrl); }
    bool FUNC(mbar_waitp)(SHARED_SPACE uint64_t *a, uint32_t v, uint32_t ctrl) { return __zluda_ptx_impl_mbar_wait(a, v, ctrl); }
    uint32_t FUNC(mbar_pending_count)(uint64_t st) { return (uint32_t)(st >> 32) & 0xFFFFFu; }
    bool FUNC(mbar_check_layout)(SHARED_SPACE uint64_t *a, uint32_t layout)
    {
        volatile SHARED_SPACE MbSlot *s = mb_find(mb_key(a));
        return s && s->layout == layout;
    }

    // generic-address forms: the address must be in the .shared window (resolved statically by the AIR lowering)
#define MB_G(p) ((SHARED_SPACE uint64_t *)(p))
    void FUNC(mbar_init_g)(uint64_t *a, uint32_t c, uint32_t l) { __zluda_ptx_impl_mbar_init(MB_G(a), c, l); }
    void FUNC(mbar_inval_g)(uint64_t *a) { __zluda_ptx_impl_mbar_inval(MB_G(a)); }
    uint64_t FUNC(mbar_arrive_g)(uint64_t *a, uint32_t c, uint32_t t, uint32_t d) { return __zluda_ptx_impl_mbar_arrive(MB_G(a), c, t, d); }
    void FUNC(mbar_arrive_nd_g)(uint64_t *a, uint32_t c, uint32_t t, uint32_t d) { __zluda_ptx_impl_mbar_arrive_nd(MB_G(a), c, t, d); }
    void FUNC(mbar_tx_g)(uint64_t *a, uint32_t n, uint32_t c) { __zluda_ptx_impl_mbar_tx(MB_G(a), n, c); }
    bool FUNC(mbar_wait_g)(uint64_t *a, uint64_t v, uint32_t c) { return __zluda_ptx_impl_mbar_wait(MB_G(a), v, c); }
    bool FUNC(mbar_waitp_g)(uint64_t *a, uint32_t v, uint32_t c) { return __zluda_ptx_impl_mbar_wait(MB_G(a), v, c); }
    MbWait FUNC(mbar_wait2_g)(uint64_t *a, uint64_t v, uint32_t c) { return __zluda_ptx_impl_mbar_wait2(MB_G(a), v, c); }
    MbWait FUNC(mbar_wait2p_g)(uint64_t *a, uint32_t v, uint32_t c) { return __zluda_ptx_impl_mbar_wait2(MB_G(a), v, c); }
    bool FUNC(mbar_check_layout_g)(uint64_t *a, uint32_t l) { return __zluda_ptx_impl_mbar_check_layout(MB_G(a), l); }

    void FUNC(mem_nop)() {}

    // ---------------------------------------------------------------- cp.async (completed at issue)
    // cp-size bytes at dst: the first src-size bytes from src, then zeros (cpSrcN: min(src-size, cp-size))
    // Whole copies (src-size = cp-size) of 4, 8 or 16 bytes: one access of that width instead of a byte loop. PTX
    // requires both addresses aligned to cp-size (undefined otherwise), so there is no alignment test: with one, every
    // copy was a branch of its own, and a warp's copies waited for their loads one after another. Partial copies
    // (zero fill) bytewise.
    typedef uint32_t cpa_u32x4 __attribute__((ext_vector_type(4)));
    void FUNC(cp_async)(SHARED_SPACE uint8_t *d, __attribute__((address_space(1))) uint8_t *s, uint32_t n, uint32_t k)
    {
        if (k > n)
            k = n;
        if (k == n && n == 16u)
        {
            *(SHARED_SPACE cpa_u32x4 *)d = *(__attribute__((address_space(1))) const cpa_u32x4 *)s;
            return;
        }
        if (k == n && n == 8u)
        {
            *(SHARED_SPACE uint64_t *)d = *(__attribute__((address_space(1))) const uint64_t *)s;
            return;
        }
        if (k == n && n == 4u)
        {
            *(SHARED_SPACE uint32_t *)d = *(__attribute__((address_space(1))) const uint32_t *)s;
            return;
        }
        for (uint32_t i = 0; i < n; i++)
            d[i] = i < k ? s[i] : 0;
    }
    void FUNC(cp_async_ig)(SHARED_SPACE uint8_t *d, __attribute__((address_space(1))) uint8_t *s, uint32_t n, bool ig)
    {
        __zluda_ptx_impl_cp_async(d, s, n, ig ? 0u : n);
    }

    // ---------------------------------------------------------------- isspacep
    // decided from the pointer's provenance by the AIR lowering (resolveIsSpacep)
    bool __zluda_metal_isspacep(void *p, uint32_t kind);
    bool FUNC(isspacep)(uint64_t a, uint32_t kind) { return __zluda_metal_isspacep((void *)a, kind); }

    // ---------------------------------------------------------------- global byte access, element arithmetic
#define GLOBAL_SPACE __attribute__((address_space(1)))
    // n-byte little-endian accesses, n in {1, 2, 4, 8} (anything else is taken as 8): one access of the width at
    // byte alignment (the AGX lowering splits it where the address is not aligned), not a byte loop
    typedef uint16_t mem_u16a1 __attribute__((aligned(1)));
    typedef uint32_t mem_u32a1 __attribute__((aligned(1)));
    typedef uint64_t mem_u64a1 __attribute__((aligned(1)));
#define MEM_RD(P, SPACE)                                         \
    (n == 1   ? (uint64_t) * (volatile SPACE uint8_t *)(P)       \
     : n == 2 ? (uint64_t) * (volatile SPACE mem_u16a1 *)(P)     \
     : n == 4 ? (uint64_t) * (volatile SPACE mem_u32a1 *)(P)     \
              : (uint64_t) * (volatile SPACE mem_u64a1 *)(P))
#define MEM_WR(P, SPACE)                                         \
    {                                                            \
        if (n == 1)                                              \
            *(volatile SPACE uint8_t *)(P) = (uint8_t)v;         \
        else if (n == 2)                                         \
            *(volatile SPACE mem_u16a1 *)(P) = (uint16_t)v;      \
        else if (n == 4)                                         \
            *(volatile SPACE mem_u32a1 *)(P) = (uint32_t)v;      \
        else                                                     \
            *(volatile SPACE mem_u64a1 *)(P) = v;                \
    }
    static inline uint64_t g_rd(uint64_t a, uint32_t n) { return MEM_RD(a, GLOBAL_SPACE); }
    // a tensor copy's read of an element (n bytes at an n-aligned address: the tensor map's base is 16-byte aligned,
    // its strides multiples of 16): an ordinary load, not a volatile one (which the backend makes a device-scope
    // atomic), so that the copy's loads overlap; the copy writes no global memory meanwhile
    static inline uint64_t g_rd_el(uint64_t a, uint32_t n)
    {
        return n == 1   ? (uint64_t) * (const GLOBAL_SPACE uint8_t *)(a)
             : n == 2 ? (uint64_t) * (const GLOBAL_SPACE uint16_t *)(a)
             : n == 4 ? (uint64_t) * (const GLOBAL_SPACE uint32_t *)(a)
                      : *(const GLOBAL_SPACE uint64_t *)(a);
    }
    static inline void g_wr(uint64_t a, uint32_t n, uint64_t v) MEM_WR(a, GLOBAL_SPACE)
    static inline uint64_t s_rd(volatile SHARED_SPACE uint8_t *p, uint32_t n) { return MEM_RD(p, SHARED_SPACE); }
    static inline void s_wr(volatile SHARED_SPACE uint8_t *p, uint32_t n, uint64_t v) MEM_WR(p, SHARED_SPACE)

    // float formats: 0 f32, 1 f16, 2 bf16 (exponent bits, mantissa bits)
    static inline uint32_t ff_e(int f) { return f == 1 ? 5 : 8; }
    static inline uint32_t ff_m(int f) { return f == 0 ? 23 : f == 1 ? 10 : 7; }
    static inline bool ff_nan(uint64_t b, int f)
    {
        uint32_t e = ff_e(f), m = ff_m(f);
        return ((b >> m) & ((1u << e) - 1)) == ((1u << e) - 1) && (b & ((1ull << m) - 1)) != 0;
    }
    // exact conversion to double (integer arithmetic: no flushing)
    static inline double ff_to_d(uint64_t b, int f)
    {
        uint32_t e = ff_e(f), m = ff_m(f);
        int bias = (1 << (e - 1)) - 1;
        bool s = (b >> (e + m)) & 1;
        int32_t ex = (int32_t)((b >> m) & ((1u << e) - 1));
        uint64_t mant = b & ((1ull << m) - 1);
        uint64_t r;
        if (ex == (1 << e) - 1)
            r = 0x7FF0000000000000ull | (mant << (52 - m));
        else if (ex == 0)
        {
            if (mant == 0)
                r = 0;
            else
            {
                int sh = __builtin_clzll(mant) - (63 - (int)m); // (the shift putting the leading one at bit m)
                mant = (mant << sh) & ((1ull << m) - 1);
                r = ((uint64_t)(1 - bias - sh + 1023) << 52) | (mant << (52 - m));
            }
        }
        else
            r = ((uint64_t)(ex - bias + 1023) << 52) | (mant << (52 - m));
        return __builtin_bit_cast(double, r | ((uint64_t)s << 63));
    }
    // round-to-nearest-even conversion from double (integer arithmetic), NaN -> canonical NaN
    static inline uint64_t d_to_ff(double d, int f)
    {
        uint32_t e = ff_e(f), m = ff_m(f);
        int bias = (1 << (e - 1)) - 1;
        uint64_t u = __builtin_bit_cast(uint64_t, d);
        uint64_t s = (u >> 63) << (e + m);
        int32_t ex = (int32_t)((u >> 52) & 0x7FF);
        uint64_t mant = u & ((1ull << 52) - 1);
        uint64_t emax = (1ull << e) - 1;
        if (ex == 0x7FF)
            return mant ? ((1ull << (e + m)) - 1) : (s | (emax << m));
        if (ex == 0 && mant == 0)
            return s;
        int32_t E = ex - 1023 + bias; // biased target exponent
        uint64_t sig = mant | (1ull << 52); // 53 bits
        int shift = 52 - (int)m;          // bits to drop
        if (E <= 0)
        {
            shift += 1 - E;
            E = 0;
        }
        uint64_t q, rem, half;
        if (shift >= 64)
            q = 0, rem = sig, half = (shift == 64) ? (1ull << 63) : ~0ull;
        else
        {
            q = sig >> shift;
            rem = sig & ((1ull << shift) - 1);
            half = 1ull << (shift - 1);
        }
        if (shift < 64 && (rem > half || (rem == half && (q & 1))))
            q++;
        // q holds the significand with the implicit bit at position m (normal) or the subnormal value
        uint64_t r;
        if (E == 0)
            r = q; // a carry into bit m gives the smallest normal number, as encoded
        else
        {
            if (q >> (m + 1))
            {
                q >>= 1;
                E++;
            }
            if ((uint64_t)E >= emax)
                return s | (emax << m);
            r = ((uint64_t)E << m) | (q & ((1ull << m) - 1));
        }
        return s | r;
    }
    static inline uint64_t ff_canon(int f) { return (1ull << (ff_e(f) + ff_m(f))) - 1; }
    static inline uint64_t ff_add(uint64_t a, uint64_t b, int f)
    {
        if (ff_nan(a, f) || ff_nan(b, f))
            return ff_canon(f);
        // (Metal has no binary64: the exact integer addition, rounded to nearest even)
        if (__zluda_no_f64())
            return f_elem(a, b, 0, (uint32_t)(f == 0 ? T_F32 : f == 1 ? T_F16 : T_BF16) << 4);
        return d_to_ff(ff_to_d(a, f) + ff_to_d(b, f), f);
    }
    // PTX min / max: one NaN gives the other operand, two give the canonical NaN; -0 < +0
    static inline uint64_t ff_minmax(uint64_t a, uint64_t b, int f, bool isMin)
    {
        bool na = ff_nan(a, f), nb = ff_nan(b, f);
        if (na && nb)
            return ff_canon(f);
        if (na)
            return b;
        if (nb)
            return a;
        // (not NaN: the order of the values is that of the sign-magnitude integers, -0 equal to +0)
        uint32_t w = ff_e(f) + ff_m(f);
        int64_t x = (int64_t)(a & ((1ull << w) - 1)), y = (int64_t)(b & ((1ull << w) - 1));
        if ((a >> w) & 1)
            x = -x;
        if ((b >> w) & 1)
            y = -y;
        if (x < y)
            return isMin ? a : b;
        if (y < x)
            return isMin ? b : a;
        return isMin ? (a | b) : (a & b);
    }
    // atomNew of the reductions on an element of type code c (tensormap.replace.elemtype numbering:
    // 0 u8, 1 u16, 2 u32, 3 s32, 4 u64, 5 s64, 6 f16, 7 f32, 8 f32.ftz, 9 f64, 10 bf16, 11 tf32, 12 tf32.ftz);
    // op: 1 add, 2 min, 3 max, 4 inc, 5 dec, 6 and, 7 or, 8 xor
    static inline uint64_t red_elem(uint32_t op, uint32_t c, uint64_t o, uint64_t b, uint32_t eb)
    {
        uint64_t msk = eb >= 8 ? ~0ull : ((1ull << (8 * eb)) - 1);
        int f = (c == 6) ? 1 : (c == 10) ? 2 : (c == 7 || c == 8 || c == 11 || c == 12) ? 0 : -1;
        bool sgn = c == 3 || c == 5;
        if (op == 6)
            return o & b;
        if (op == 7)
            return o | b;
        if (op == 8)
            return (o ^ b) & msk;
        if (c == 9 && __zluda_no_f64())
        {
            // (Metal has no binary64: integer arithmetic)
            if (op == 1)
                return f_elem(o, b, 0, (uint32_t)T_F64 << 4);
            if (op == 2 || op == 3)
            {
                bool nx = (o & ~(1ull << 63)) > 0x7FF0000000000000ull, ny = (b & ~(1ull << 63)) > 0x7FF0000000000000ull;
                if (nx && ny)
                    return o | b | (1ull << 51);
                if (nx)
                    return b;
                if (ny)
                    return o;
                int64_t x = (int64_t)(o & ~(1ull << 63)), y = (int64_t)(b & ~(1ull << 63));
                if (o >> 63)
                    x = -x;
                if (b >> 63)
                    y = -y;
                if (x < y)
                    return op == 2 ? o : b;
                if (y < x)
                    return op == 2 ? b : o;
                return op == 2 ? (o | b) : (o & b);
            }
            return o;
        }
        if (c == 9)
        {
            double x = __builtin_bit_cast(double, o), y = __builtin_bit_cast(double, b);
            if (op == 1)
                return __builtin_bit_cast(uint64_t, x + y);
            if (op == 2 || op == 3)
            {
                bool nx = x != x, ny = y != y;
                if (nx && ny)
                    return o | b | (1ull << 51);
                if (nx)
                    return b;
                if (ny)
                    return o;
                if (x < y)
                    return op == 2 ? o : b;
                if (y < x)
                    return op == 2 ? b : o;
                return op == 2 ? (o | b) : (o & b);
            }
            return o;
        }
        if (f >= 0)
        {
            if (op == 1)
                return ff_add(o, b, f);
            if (op == 2 || op == 3)
                return ff_minmax(o, b, f, op == 2);
            return o;
        }
        int64_t so = (int64_t)(o << (64 - 8 * eb)) >> (64 - 8 * eb);
        int64_t sb = (int64_t)(b << (64 - 8 * eb)) >> (64 - 8 * eb);
        switch (op)
        {
        case 1: return (o + b) & msk;
        case 2: return sgn ? (so <= sb ? o : b) : (o <= b ? o : b);
        case 3: return sgn ? (so >= sb ? o : b) : (o >= b ? o : b);
        case 4: return o >= b ? 0 : ((o + 1) & msk);
        case 5: return (o == 0 || o > b) ? b : ((o - 1) & msk);
        default: return o;
        }
    }

    // ---------------------------------------------------------------- tensor maps (sail/ptx/ptx_tma.sail)
    typedef int32_t I32x8 __attribute__((ext_vector_type(8)));
    struct Tm
    {
        uint64_t w[16];
    };
    static inline void tm_read(uint64_t a, Tm *t)
    {
        // (a tensor map is 64-byte aligned and does not change during a kernel: plain loads)
        for (int i = 0; i < 16; i++)
            t->w[i] = ((const GLOBAL_SPACE uint64_t *)(uintptr_t)a)[i];
    }
    static inline uint32_t tm_rank(const Tm *t) { return (uint32_t)(t->w[2] & 255); }
    // (selects rather than dynamically indexed stack accesses)
    static inline int64_t tm_dim(const Tm *t, int i)
    {
        return (int64_t)(i == 0 ? t->w[4] : i == 1 ? t->w[5] : i == 2 ? t->w[6] : i == 3 ? t->w[7] : t->w[8]);
    }
    static inline int64_t tm_stride(const Tm *t, int i)
    {
        return (int64_t)(i <= 1 ? t->w[9] : i == 2 ? t->w[10] : i == 3 ? t->w[11] : t->w[12]);
    }
    static inline int64_t tm_box(const Tm *t, int i) { return i < 4 ? (int64_t)((t->w[13] >> (16 * i)) & 65535) : (int64_t)(t->w[14] & 65535); }
    static inline int64_t tm_est(const Tm *t, int i) { return (int64_t)((t->w[15] >> (8 * i)) & 255); }
    static inline uint32_t tm_swz(const Tm *t) { return (uint32_t)((t->w[14] >> 16) & 255); }
    static inline uint32_t tm_atom(const Tm *t) { return (uint32_t)((t->w[14] >> 48) & 255); }
    static inline uint32_t tm_fillmode(const Tm *t) { return (uint32_t)((t->w[14] >> 24) & 255); }
    static inline uint32_t tm_etc(const Tm *t) { return (uint32_t)(t->w[1] & 255); }
    static inline uint32_t tm_eb(const Tm *t)
    {
        switch (tm_etc(t))
        {
        case 0: return 1;
        case 1: case 6: case 10: return 2;
        case 2: case 3: case 7: case 8: case 11: case 12: return 4;
        case 4: case 5: case 9: return 8;
        default: return 1;
        }
    }
    static inline uint32_t tm_effmode(const Tm *t)
    {
        uint32_t s = tm_swz(t);
        if (s == 1 || s == 4)
            return 3;
        if (s == 2)
            return 2;
        if (s == 3)
        {
            switch (tm_atom(t))
            {
            case 0: return 1;
            case 1: return 4;
            case 2: return 5;
            case 3: return 6;
            default: return 0;
            }
        }
        return 0;
    }
    static inline uint64_t tm_fill(const Tm *t)
    {
        if (tm_fillmode(t) == 0)
            return 0;
        if (tm_eb(t) == 4)
            return 0x7FC00000u;
        if (tm_etc(t) == 6)
            return 0x7E00u;
        if (tm_etc(t) == 10)
            return 0x7FC0u;
        if (tm_etc(t) == 9)
            return 0x7FF8000000000000ull;
        return 0;
    }
    // swizzleB(z, a, 0) of ptx_wg.sail
    static inline uint32_t tm_swizzle(uint32_t z, uint32_t a)
    {
        switch (z)
        {
        case 1: return a ^ ((a & (7u << 7)) >> 3);
        case 2: return a ^ ((a & (3u << 7)) >> 3);
        case 3: return a ^ ((a & (1u << 7)) >> 3);
        case 4: return a ^ (((a >> 7) & 3u) << 5);
        case 5: return a ^ (((a >> 7) & 3u) << 5) ^ (((a >> 7) & 1u) << 3);
        case 6: return a ^ (((a >> 7) & 1u) << 6);
        default: return a;
        }
    }
    static inline int64_t tdiv(int64_t a, int64_t b) { return b == 0 ? 0 : a / b; }
    static inline int64_t tmod(int64_t a, int64_t b) { return b == 0 ? a : a % b; }
    static inline int64_t fdiv(int64_t a, int64_t b)
    {
        if (b == 0)
            return 0;
        int64_t q = a / b;
        if ((a % b != 0) && ((a < 0) != (b < 0)))
            q--;
        return q;
    }
    static inline int64_t tm_n(const Tm *t, int i)
    {
        int64_t e = tm_est(t, i);
        if (e < 1)
            e = 1;
        return tdiv(tm_box(t, i) + e - 1, e);
    }
    // the global address of element e of the box at coordinates cs, -1 when out of bounds. The elements are visited in
    // order: an iterator keeps e's digits in the mixed radix of the box's per-dimension counts tm_n (the top digit
    // wrapping, as e mod the count), so no element divides
    struct TmIt
    {
        int64_t c[5], n[5];
    };
    static inline void tm_it_init(const Tm *t, TmIt *it)
    {
        _Pragma("clang loop unroll(full)") for (uint32_t i = 0; i < 5; i++)
        {
            it->c[i] = 0;
            it->n[i] = tm_n(t, i);
        }
    }
    // the elements of the box (gather4 / scatter4: four rows), from the iterator's counts
    static inline int64_t tm_count(const Tm *t, bool g, const TmIt *it)
    {
        if (g)
            return 4 * tm_box(t, 0);
        int64_t a = 1;
        _Pragma("clang loop unroll(full)") for (uint32_t i = 0; i < 5; i++)
            if (i < tm_rank(t))
                a *= it->n[i];
        return a;
    }
    static inline void tm_it_next(const Tm *t, TmIt *it)
    {
        _Pragma("clang loop unroll(full)") for (uint32_t i = 0; i < 5; i++)
        {
            if (i >= tm_rank(t))
                break;
            if (++it->c[i] < it->n[i])
                break;
            it->c[i] = 0;
        }
    }
    static inline int64_t tm_addr_t(const Tm *t, I32x8 cs, const TmIt *it)
    {
        int64_t acc = 0;
        _Pragma("clang loop unroll(full)") for (uint32_t i = 0; i < 5; i++)
        {
            if (i >= tm_rank(t))
                break;
            int64_t g = (int64_t)cs[i] + it->c[i] * tm_est(t, i);
            if (g < 0 || g >= tm_dim(t, i))
                return -1;
            acc += i == 0 ? g * tm_eb(t) : g * tm_stride(t, i);
        }
        return (int64_t)t->w[3] + acc;
    }
    // tm_addr_t in two parts: the offset of the outer coordinates (dimensions 1 on, -1 outside the tensor), the same
    // for a row of the box, and the element's in the row
    static inline int64_t tm_row_t(const Tm *t, I32x8 cs, const TmIt *it)
    {
        int64_t acc = 0;
        _Pragma("clang loop unroll(full)") for (uint32_t i = 1; i < 5; i++)
        {
            if (i >= tm_rank(t))
                break;
            int64_t g = (int64_t)cs[i] + it->c[i] * tm_est(t, i);
            if (g < 0 || g >= tm_dim(t, i))
                return -1;
            acc += g * tm_stride(t, i);
        }
        return acc;
    }
    static inline int64_t tm_addr_row(const Tm *t, I32x8 cs, const TmIt *it, int64_t row)
    {
        int64_t g = (int64_t)cs[0] + it->c[0] * tm_est(t, 0);
        if (row < 0 || g < 0 || g >= tm_dim(t, 0))
            return -1;
        return (int64_t)t->w[3] + row + g * tm_eb(t);
    }
    static inline int64_t tm_addr_g(const Tm *t, I32x8 cs, int64_t e)
    {
        int64_t b0 = tm_box(t, 0);
        int64_t c = (int64_t)cs[0] + tmod(e, b0);
        int64_t q = tdiv(e, b0);
        int64_t r = q == 0 ? cs[1] : q == 1 ? cs[2] : q == 2 ? cs[3] : cs[4];
        if (c < 0 || c >= tm_dim(t, 0) || r < 0 || r >= tm_dim(t, 1))
            return -1;
        return (int64_t)t->w[3] + c * tm_eb(t) + r * tm_stride(t, 1);
    }
    // im2col
    static inline int64_t tm_lo(const Tm *t, int k) { return (int64_t)((t->w[1] >> (8 + 16 * k)) & 65535) - 32768; }
    static inline int64_t tm_up(const Tm *t, int k) { return (int64_t)((t->w[2] >> (8 + 16 * k)) & 65535) - 32768; }
    static inline int64_t tm_nk(const Tm *t, int k)
    {
        int64_t v = tdiv(tm_dim(t, k) - 1 + tm_up(t, k - 1) - tm_lo(t, k - 1), tm_est(t, k)) + 1;
        return v < 1 ? 1 : v;
    }
    static inline int64_t tm_start(const Tm *t, I32x8 cs)
    {
        int64_t mu = 1, acc = 0;
        int r = (int)tm_rank(t);
        _Pragma("clang loop unroll(full)") for (int k = 1; k <= 3; k++)
        {
            if (k > r - 2)
                break;
            acc += fdiv((int64_t)cs[k] - tm_lo(t, k - 1), tm_est(t, k)) * mu;
            mu *= tm_nk(t, k);
        }
        return acc + (int64_t)cs[r - 1] * mu;
    }
    static inline int64_t tm_pix(const Tm *t, I32x8 inf, int md)
    {
        if (md == 1)
            return tm_box(t, 1) + inf[0];
        if (md == 2)
            return 128 + 4 * (int64_t)inf[0];
        return tm_box(t, 1);
    }
    static inline int64_t tm_addr_w(const Tm *t, I32x8 cs, int64_t sh, int64_t acc)
    {
        int r = (int)tm_rank(t);
        _Pragma("clang loop unroll(full)") for (int k = 1; k <= 3; k++)
        {
            if (k > r - 2)
                break;
            int64_t v = (int64_t)cs[k] + (k == 1 ? sh : 0);
            if (v < 0 || v >= tm_dim(t, k))
                return -1;
            acc += v * tm_stride(t, k);
        }
        int64_t n = cs[r - 1];
        if (n < 0 || n >= tm_dim(t, r - 1))
            return -1;
        return acc + n * tm_stride(t, r - 1);
    }
    static inline int64_t tm_addr_i(const Tm *t, I32x8 cs, I32x8 inf, int md, int64_t e)
    {
        int64_t c0 = (int64_t)cs[0] + tmod(e, tm_box(t, 0)) * tm_est(t, 0);
        if (c0 < 0 || c0 >= tm_dim(t, 0))
            return -1;
        int64_t p = tdiv(e, tm_box(t, 0));
        int64_t acc0 = (int64_t)t->w[3] + c0 * tm_eb(t);
        if (md != 0)
        {
            int64_t halo = inf[0];
            int64_t q = md == 2 ? 32 * tdiv(p, 32 + halo) + tmod(p, 32 + halo) : p;
            int64_t woff = md == 3 ? 0 : inf[1];
            return tm_addr_w(t, cs, q * tm_est(t, 1) + woff, acc0);
        }
        int64_t idx = tm_start(t, cs) + p;
        int64_t acc = acc0;
        int r = (int)tm_rank(t);
        _Pragma("clang loop unroll(full)") for (int k = 1; k <= 3; k++)
        {
            if (k > r - 2)
                break;
            int64_t pos = tm_lo(t, k - 1) + tmod(idx, tm_nk(t, k)) * tm_est(t, k) + inf[k - 1];
            if (pos < 0 || pos >= tm_dim(t, k))
                return -1;
            acc += pos * tm_stride(t, k);
            idx = tdiv(idx, tm_nk(t, k));
        }
        if (idx < 0 || idx >= tm_dim(t, r - 1))
            return -1;
        return acc + idx * tm_stride(t, r - 1);
    }

    // report-on patterns (.mbarrier::report::validity::*): 1 per_element::ff, 2 per_16bytes::80000000, 3 ::8000,
    // 4 ::80, 5 ::8
    static inline bool rep_chunk(uint32_t rep, uint64_t a)
    {
        uint64_t c = a - (a % 16);
        switch (rep)
        {
        case 2: return (g_rd(c, 4) & 0xFFFFFFFFull) == 0x80000000ull;
        case 3: return (g_rd(c, 2) & 0xFFFF) == 0x8000;
        case 4: return (g_rd(c, 1) & 0xFF) == 0x80;
        case 5: return (g_rd(c, 1) & 0xF) == 0x8;
        default: return false;
        }
    }

    // cp.async.bulk.tensor loads, completed at issue. ctrl: bits 0-1 mode (0 tile, 1 gather4, 2 im2col), 2-3 im2col
    // variant (0 im2col, 1 ::w, 2 ::w::128, 3 _no_offs::w), 4-7 report pattern
    static inline void tma_load_impl(SHARED_SPACE uint8_t *dst, Tm *t, I32x8 cs, SHARED_SPACE uint64_t *mb, I32x8 inf,
                                     uint32_t ctrl)
    {
        uint32_t mode = ctrl & 3, imd = (ctrl >> 2) & 3, rep = (ctrl >> 4) & 15;
        bool g = mode == 1, i2c = mode == 2;
        uint32_t eb = tm_eb(t);
        uint32_t md = tm_effmode(t);
        uint64_t fill = tm_fill(t);
        uint32_t A = (uint32_t)(uintptr_t)dst;
        if (tm_etc(t) >= 13 && !i2c)
        {
            // packed sub-byte types: groups of 16 elements, GB global bytes into SB shared bytes (zero padding)
            uint32_t etc = tm_etc(t);
            int64_t gb = etc == 15 ? 12 : 8, sb = etc == 13 ? 8 : 16, nb = etc == 15 ? 6 : 4;
            int64_t gpr = tm_box(t, 0) / 16, vol = 1;
            _Pragma("clang loop unroll(full)") for (uint32_t i = 1; i < 5; i++) if (i < tm_rank(t)) vol *= tm_n(t, i);
            int64_t groups = gpr * vol;
            for (int64_t k = 0; k * 16 < groups * sb; k++)
            {
                uint32_t a = A + 16 * (uint32_t)k;
                uint32_t a2 = md == 5 ? tm_swizzle(4, a) : tm_swizzle(md, a);
                uint32_t flip = (md == 5 && ((a >> 7) & 1)) ? 8 : 0;
                for (int64_t h = 0; h < 16 / sb; h++)
                {
                    int64_t q0 = sb == 16 ? k : 2 * k + h;
                    int64_t ga = -1;
                    if (q0 < groups && gpr > 0)
                    {
                        int64_t c0 = (int64_t)cs[0] + (q0 % gpr) * 16;
                        if (c0 >= 0 && c0 < tm_dim(t, 0))
                        {
                            int64_t q = q0 / gpr, acc = (int64_t)t->w[3] + c0 * nb / 8;
                            bool bad = false;
                            _Pragma("clang loop unroll(full)") for (uint32_t i = 1; i < 5; i++)
                            {
                                if (i >= tm_rank(t) || bad)
                                    continue;
                                int64_t v = (int64_t)cs[i] + tmod(q, tm_n(t, i)) * tm_est(t, i);
                                if (v < 0 || v >= tm_dim(t, i))
                                    bad = true;
                                else
                                {
                                    acc += v * tm_stride(t, i);
                                    q = tdiv(q, tm_n(t, i));
                                }
                            }
                            if (!bad)
                                ga = acc;
                        }
                    }
                    for (int64_t j = 0; j < sb; j++)
                    {
                        uint8_t v = (ga >= 0 && j < gb) ? ((volatile GLOBAL_SPACE uint8_t *)ga)[j] : 0;
                        uint32_t within = ((uint32_t)(h * 8 + j)) ^ flip;
                        ((volatile SHARED_SPACE uint8_t *)(dst + (int32_t)(a2 - A)))[within] = v;
                    }
                }
            }
            __zluda_ptx_impl_mbar_tx(mb, (uint32_t)(groups * sb), 1);
            return;
        }
        TmIt it;
        tm_it_init(t, &it);
        int64_t cnt = i2c ? tm_pix(t, inf, (int)imd) * tm_box(t, 0) : tm_count(t, g, &it);
        int64_t per = 16 / eb;
        bool hit = false;
        int64_t row = -1;
        for (int64_t k = 0; k * 16 < cnt * (int64_t)eb; k++)
        {
            uint32_t a = A + 16 * (uint32_t)k;
            uint32_t a2 = md == 5 ? tm_swizzle(4, a) : tm_swizzle(md, a);
            uint32_t flip = (md == 5 && ((a >> 7) & 1)) ? 8 : 0;
            for (int64_t j = 0; j < per; j++)
            {
                int64_t e = k * per + j;
                if (!i2c && !g && (e == 0 || it.c[0] == 0))
                    row = tm_row_t(t, cs, &it);
                int64_t ga = i2c ? tm_addr_i(t, cs, inf, (int)imd, e) : g ? tm_addr_g(t, cs, e) : tm_addr_row(t, cs, &it, row);
                if (!i2c && !g)
                    tm_it_next(t, &it);
                uint64_t v = ga < 0 ? fill : g_rd_el((uint64_t)ga, eb);
                if (ga >= 0 && e < cnt && rep && !hit)
                {
                    if (rep == 1)
                    {
                        for (uint32_t q = 0; q < eb; q++)
                            if (((v >> (8 * q)) & 255) == 255)
                                hit = true;
                    }
                    else
                        hit = rep_chunk(rep, (uint64_t)ga);
                }
                uint32_t within = ((uint32_t)j * eb) ^ flip;
                s_wr((volatile SHARED_SPACE uint8_t *)(dst + (int32_t)(a2 - A) + within), eb, v);
            }
        }
        uint32_t n = (uint32_t)(cnt * eb);
        if (hit)
            mb_report_on(mb);
        __zluda_ptx_impl_mbar_tx(mb, n, 1);
    }

    // cp.async.bulk.tensor stores / cp.reduce.async.bulk.tensor (global <- shared::cta). ctrl: bits 0-3 op (0 store,
    // 1 add, 2 min, 3 max, 4 inc, 5 dec, 6 and, 7 or, 8 xor), bits 4-5 mode (0 tile, 1 scatter4, 2 im2col_no_offs,
    // 3 im2col_no_offs::w)
    static inline void tma_store_impl(Tm t, I32x8 cs, SHARED_SPACE uint8_t *src, uint32_t ctrl)
    {
        {
            uint32_t op = ctrl & 15, mode = (ctrl >> 4) & 3;
            uint32_t eb = tm_eb(&t), c = tm_etc(&t), md = tm_effmode(&t);
            uint32_t base = (uint32_t)(uintptr_t)src;
            I32x8 z = {0, 0, 0, 0, 0, 0, 0, 0};
            int64_t cnt, bad = 0;
            bool i2c = mode >= 2;
            TmIt it;
            tm_it_init(&t, &it);
            if (i2c)
            {
                bool w = mode == 3;
                int64_t b1 = tm_box(&t, 1);
                bad = b1;
                if (w)
                {
                    int64_t q = 0;
                    while (q < b1 && (int64_t)cs[1] + q * tm_est(&t, 1) >= 0 && (int64_t)cs[1] + q * tm_est(&t, 1) < tm_dim(&t, 1))
                        q++;
                    bad = q;
                }
                cnt = b1 * tm_box(&t, 0);
            }
            else
                cnt = tm_count(&t, mode == 1, &it);
            for (int64_t e = 0; e < cnt; e++)
            {
                int64_t ga;
                if (i2c)
                {
                    if (tdiv(e, tm_box(&t, 0)) >= bad)
                        continue;
                    ga = tm_addr_i(&t, cs, z, mode == 3 ? 3 : 0, e);
                }
                else
                {
                    ga = mode == 1 ? tm_addr_g(&t, cs, e) : tm_addr_t(&t, cs, &it);
                    if (mode != 1)
                        tm_it_next(&t, &it);
                }
                if (ga < 0)
                    continue;
                uint32_t sa = tm_swizzle(md, base + (uint32_t)e * eb);
                uint64_t v = s_rd((volatile SHARED_SPACE uint8_t *)(src + (int32_t)(sa - base)), eb);
                // (a plain store: ordinary, element-aligned stores; the reductions keep volatile accesses, read after
                // another lane's write in this serialized loop)
                if (op == 0)
                {
                    if (eb == 1) *(GLOBAL_SPACE uint8_t *)ga = (uint8_t)v;
                    else if (eb == 2) *(GLOBAL_SPACE uint16_t *)ga = (uint16_t)v;
                    else if (eb == 4) *(GLOBAL_SPACE uint32_t *)ga = (uint32_t)v;
                    else *(GLOBAL_SPACE uint64_t *)ga = v;
                    continue;
                }
                v = red_elem(op, c, g_rd((uint64_t)ga, eb), v, eb);
                g_wr((uint64_t)ga, eb, v);
            }
        }
    }

    // tensormap.replace.tile.field [addr], {ord,} value (tmReplace of ptx_tma.sail); field codes: 0 global_address,
    // 1 rank, 2 box_dim, 3 global_dim, 4 global_stride, 5 element_stride, 6 elemtype, 7 interleave_layout,
    // 8 swizzle_mode, 9 swizzle_atomicity, 10 fill_mode
    static inline void tm_replace(uint64_t *w, uint32_t f, uint32_t o, uint64_t v)
    {
        switch (f)
        {
        case 0: w[3] = v; break;
        case 1: w[2] = (w[2] & ~255ull) | ((v + 1) & 255); break;
        case 2:
            if (o < 4)
                w[13] = (w[13] & ~(65535ull << (16 * o))) | ((v & 65535) << (16 * o));
            else
                w[14] = (w[14] & ~65535ull) | (v & 65535);
            break;
        case 3: w[4 + (o & 7)] = v; break;
        case 4: w[9 + (o & 3)] = v; break;
        case 5: w[15] = (w[15] & ~(255ull << (8 * o))) | ((v & 255) << (8 * o)); break;
        case 6: w[1] = (w[1] & ~255ull) | (v & 255); break;
        case 7: w[14] = (w[14] & ~(255ull << 32)) | ((v & 255) << 32); break;
        case 8: w[14] = (w[14] & ~(255ull << 16)) | ((v & 255) << 16); break;
        case 9: w[14] = (w[14] & ~(255ull << 48)) | ((v & 255) << 48); break;
        case 10: w[14] = (w[14] & ~(255ull << 24)) | ((v & 255) << 24); break;
        default: break;
        }
    }
    // the allocation class (tensormap.replace .alloc_class, tensormap.query.alloc_class_large): w[14] bits 56-63,
    // 0 small, 1 large. Field 11: the class alone (v); .global_address sets it from o (0 small, 1 large, 2 unchanged)
    static inline void tm_replace_all(uint64_t *w, uint32_t f, uint32_t o, uint64_t v)
    {
        uint64_t cls = f == 11 ? v : f == 0 ? o : 2;
        if (f != 11)
            tm_replace(w, f, o, v);
        if (cls < 2)
            w[14] = (w[14] & ~(255ull << 56)) | (cls << 56);
    }
    // tensormap.replace: "a weak memory operation, on the entire 1024-bit opaque tensor-map object"
    void FUNC(tensormap_rep)(GLOBAL_SPACE uint8_t *a, uint32_t f, uint32_t o, uint64_t v)
    {
        GLOBAL_SPACE uint64_t *p = (GLOBAL_SPACE uint64_t *)a;
        MEM_SERIAL({
            uint64_t w[16];
            for (int i = 0; i < 16; i++)
                w[i] = ((volatile GLOBAL_SPACE uint64_t *)p)[i];
            tm_replace_all(w, f, o, v);
            for (int i = 0; i < 16; i++)
                ((volatile GLOBAL_SPACE uint64_t *)p)[i] = w[i];
        })
    }
    void FUNC(tensormap_rep_s)(SHARED_SPACE uint8_t *a, uint32_t f, uint32_t o, uint64_t v)
    {
        SHARED_SPACE uint64_t *p = (SHARED_SPACE uint64_t *)a;
        MEM_SERIAL({
            uint64_t w[16];
            for (int i = 0; i < 16; i++)
                w[i] = ((volatile SHARED_SPACE uint64_t *)p)[i];
            tm_replace_all(w, f, o, v);
            for (int i = 0; i < 16; i++)
                ((volatile SHARED_SPACE uint64_t *)p)[i] = w[i];
        })
    }
    // generic: the .global or .shared::cta window (resolved by the AIR lowering)
    void FUNC(tensormap_rep_g)(uint8_t *a, uint32_t f, uint32_t o, uint64_t v)
    {
        uint64_t *p = (uint64_t *)a;
        MEM_SERIAL({
            uint64_t w[16];
            for (int i = 0; i < 16; i++)
                w[i] = ((volatile uint64_t *)p)[i];
            tm_replace_all(w, f, o, v);
            for (int i = 0; i < 16; i++)
                ((volatile uint64_t *)p)[i] = w[i];
        })
    }
    bool FUNC(tensormap_qlarge)(GLOBAL_SPACE uint8_t *a) { return ((((volatile GLOBAL_SPACE uint64_t *)a)[14] >> 56) & 255) == 1; }
    bool FUNC(tensormap_qlarge_s)(SHARED_SPACE uint8_t *a) { return ((((volatile SHARED_SPACE uint64_t *)a)[14] >> 56) & 255) == 1; }
    bool FUNC(tensormap_qlarge_g)(uint8_t *a) { return ((((volatile uint64_t *)a)[14] >> 56) & 255) == 1; }
    bool FUNC(tensormap_qlarge_c)(const __attribute__((address_space(4))) uint8_t *a)
    {
        return ((((const __attribute__((address_space(4))) uint64_t *)a)[14] >> 56) & 255) == 1;
    }
    bool FUNC(tensormap_qlarge_p)(const __attribute__((address_space(4))) uint8_t *a)
    {
        return ((((const __attribute__((address_space(4))) uint64_t *)a)[14] >> 56) & 255) == 1;
    }
    // tensormap.cp_fenceproxy: 128 bytes shared -> global
    void FUNC(tensormap_cp)(uint64_t d, SHARED_SPACE uint8_t *s)
    {
        MEM_SERIAL({
            for (int i = 0; i < 16; i++)
                g_wr(d + 8 * i, 8, s_rd((volatile SHARED_SPACE uint8_t *)(s + 8 * i), 8));
        })
    }

    // ---------------------------------------------------------------- cp.async.bulk / cp.reduce.async.bulk
    // ctrl: bits 0-3 reduction op (red_elem), 4-7 element type code, 8-11 element bytes, 12-15 report pattern, 16 cp_mask
    void FUNC(bulk_g2s)(SHARED_SPACE uint8_t *d, GLOBAL_SPACE uint8_t *s, uint32_t n, SHARED_SPACE uint64_t *mb, uint32_t ctrl)
    {
        MEM_SERIAL({
            uint32_t rep = (ctrl >> 12) & 15;
            bool hit = false;
            uint64_t sa = (uint64_t)(uintptr_t)s;
            if (((sa | (uint32_t)(uintptr_t)d | n) & 3) == 0)
            {
                // (aligned, as the instruction requires: words, read with ordinary loads (a volatile load is a device
                // atomic), so that they overlap; the copy writes no global memory)
                for (uint32_t i = 0; i < n; i += 4)
                {
                    uint32_t v = *(const GLOBAL_SPACE uint32_t *)(s + i);
                    *(volatile SHARED_SPACE uint32_t *)(d + i) = v;
                    if (rep == 1 && ((v & 0xFFu) == 0xFFu || (v & 0xFF00u) == 0xFF00u || (v & 0xFF0000u) == 0xFF0000u ||
                                     (v >> 24) == 0xFFu))
                        hit = true;
                }
            }
            else
                for (uint32_t i = 0; i < n; i++)
                {
                    uint8_t v = ((volatile GLOBAL_SPACE uint8_t *)s)[i];
                    ((volatile SHARED_SPACE uint8_t *)d)[i] = v;
                    if (rep == 1 && v == 0xFF)
                        hit = true;
                }
            if (rep >= 2)
                for (uint32_t c = 0; c + 16 <= n; c += 16)
                    if (rep_chunk(rep, sa + c))
                        hit = true;
            if (hit)
                mb_report_on(mb);
            __zluda_ptx_impl_mbar_tx(mb, n, 1);
        })
    }
    // .ignore_oob: the first l and last r bytes "may be out-of-bounds" of the source allocation and their destination
    // bytes are indeterminate: they are not read (nor written); the complete-tx still counts all n bytes
    void FUNC(bulk_g2s_oob)(SHARED_SPACE uint8_t *d, GLOBAL_SPACE uint8_t *s, uint32_t n, uint32_t l, uint32_t r,
                            SHARED_SPACE uint64_t *mb)
    {
        MEM_SERIAL({
            l &= 15;
            r &= 15;
            _Pragma("clang loop unroll(disable)") for (uint32_t i = l; i + r < n; i++)
                ((volatile SHARED_SPACE uint8_t *)d)[i] = ((volatile GLOBAL_SPACE uint8_t *)s)[i];
            __zluda_ptx_impl_mbar_tx(mb, n, 1);
        })
    }
    static inline void bulk_red(volatile SHARED_SPACE uint8_t *dsh, uint64_t dg, bool glob, volatile SHARED_SPACE uint8_t *s,
                                uint32_t n, uint32_t ctrl, uint32_t mask)
    {
        uint32_t op = ctrl & 15, c = (ctrl >> 4) & 15, eb = (ctrl >> 8) & 15;
        if (op == 0)
        {
            if (glob && (mask & 0xFFFFu) == 0xFFFFu && ((dg | (uint32_t)(uintptr_t)s | n) & 3) == 0)
            {
                // (an aligned copy to global memory: words, ordinary stores)
                for (uint32_t i = 0; i < n; i += 4)
                    *(GLOBAL_SPACE uint32_t *)(dg + i) = *(volatile SHARED_SPACE uint32_t *)(s + i);
                return;
            }
            for (uint32_t i = 0; i < n; i++)
            {
                if (!((mask >> (i % 16)) & 1))
                    continue;
                if (glob)
                    ((volatile GLOBAL_SPACE uint8_t *)dg)[i] = s[i];
                else
                    dsh[i] = s[i];
            }
            return;
        }
        for (uint32_t i = 0; i + eb <= n; i += eb)
        {
            uint64_t v = s_rd(s + i, eb);
            uint64_t o = glob ? g_rd(dg + i, eb) : s_rd(dsh + i, eb);
            uint64_t r = red_elem(op, c, o, v, eb);
            if (glob)
                g_wr(dg + i, eb, r);
            else
                s_wr(dsh + i, eb, r);
        }
    }
    void FUNC(bulk_s2s)(SHARED_SPACE uint8_t *d, SHARED_SPACE uint8_t *s, uint32_t n, SHARED_SPACE uint64_t *mb, uint32_t ctrl)
    {
        MEM_SERIAL({
            bulk_red((volatile SHARED_SPACE uint8_t *)d, 0, false, (volatile SHARED_SPACE uint8_t *)s, n, ctrl, 0xFFFF);
            __zluda_ptx_impl_mbar_tx(mb, n, 1);
        })
    }
    void FUNC(bulk_s2g)(GLOBAL_SPACE uint8_t *d, SHARED_SPACE uint8_t *s, uint32_t n, uint32_t mask, uint32_t ctrl)
    {
        MEM_SERIAL({
            bulk_red(nullptr, (uint64_t)(uintptr_t)d, true, (volatile SHARED_SPACE uint8_t *)s, n, ctrl,
                     (ctrl >> 16) & 1 ? mask : 0xFFFFu);
        })
    }
    void FUNC(mem_fence)() {}


    // ---------------------------------------------------------------- atom / red outside the grammar
    // ctrl: bits 0-3 op (1 add, 2 min, 3 max, 4 inc, 5 dec, 6 and, 7 or, 8 xor, 9 exch, 10 cas), 4-7 type code
    // (red_elem codes, 13 f16x2, 14 bf16x2), 8 add.f32 flushing subnormal inputs and results (atom.global.add.f32)
    static inline uint64_t f32_ftz(uint64_t b) { return ((b >> 23) & 255) == 0 ? (b & 0x80000000u) : b; }
    static inline uint64_t rmw_elem(uint32_t ctrl, uint64_t o, uint64_t b, uint64_t c, uint32_t eb)
    {
        uint32_t op = ctrl & 15, code = (ctrl >> 4) & 15;
        if (op == 9)
            return b;
        if (op == 10)
            return o == b ? c : o;
        if (code == 13 || code == 14)
        {
            uint64_t lo = red_elem(op, code == 13 ? 6 : 10, o & 0xFFFF, b & 0xFFFF, 2);
            uint64_t hi = red_elem(op, code == 13 ? 6 : 10, (o >> 16) & 0xFFFF, (b >> 16) & 0xFFFF, 2);
            return (lo & 0xFFFF) | ((hi & 0xFFFF) << 16);
        }
        if ((ctrl >> 8) & 1)
            return f32_ftz(red_elem(1, 7, f32_ftz(o), f32_ftz(b), 4));
        return red_elem(op, code, o, b, eb);
    }
    // (atomic: a compare-exchange loop on the element, whichever threads, SIMD groups or CTAs use it; PTX ISA
    // 9.7.13.5 atom, 9.7.13.6 red). add.f32 without .noftz flushes "on global memory but ... doesn't flush them to
    // zero on shared memory": through a generic address the memory decides
#define ATOM_CTRL_g(a, c) (c)
#define ATOM_CTRL_s(a, c) (c)
#define ATOM_CTRL_f(a, c) ((((c) >> 8) & 1) && __zluda_metal_isspacep((void *)(a), 5) ? ((c) & ~0x100u) : (c))
#define ATOM_IMPL(BITS, T, SFX, SPACE)                                                                     \
    T FUNC(atom##BITS##_##SFX)(SPACE T * a, T b, T c, uint32_t ctrl)                                    \
    {                                                                                                     \
        ctrl = ATOM_CTRL_##SFX(a, ctrl);                                                                  \
        T r = __atomic_load_n(a, __ATOMIC_RELAXED);                                                       \
        while (!__atomic_compare_exchange_n(a, &r, (T)rmw_elem(ctrl, r, b, c, BITS / 8), true,             \
                                            __ATOMIC_RELAXED, __ATOMIC_RELAXED))                          \
        {                                                                                                 \
        }                                                                                                 \
        return r;                                                                                         \
    }
    ATOM_IMPL(16, uint16_t, g, GLOBAL_SPACE)
    ATOM_IMPL(32, uint32_t, g, GLOBAL_SPACE)
    ATOM_IMPL(64, uint64_t, g, GLOBAL_SPACE)
    ATOM_IMPL(16, uint16_t, s, SHARED_SPACE)
    ATOM_IMPL(32, uint32_t, s, SHARED_SPACE)
    ATOM_IMPL(64, uint64_t, s, SHARED_SPACE)
    ATOM_IMPL(16, uint16_t, f, )
    ATOM_IMPL(32, uint32_t, f, )
    ATOM_IMPL(64, uint64_t, f, )
    // vector forms: element-wise on 32-bit elements
#define ATOMV_IMPL(N, SFX, SPACE)                                                                           \
    typedef uint32_t U32x##N##_##SFX __attribute__((ext_vector_type(N)));                                 \
    U32x##N##_##SFX FUNC(atom_v##N##_##SFX)(SPACE uint32_t * a, U32x##N##_##SFX b, uint32_t ctrl)         \
    {                                                                                                       \
        ctrl = ATOM_CTRL_##SFX(a, ctrl);                                                                    \
        U32x##N##_##SFX r;                                                                                  \
        _Pragma("clang loop unroll(full)") for (int i = 0; i < N; i++)                                      \
        {                                                                                                   \
            uint32_t o = __atomic_load_n(a + i, __ATOMIC_RELAXED);                                          \
            while (!__atomic_compare_exchange_n(a + i, &o, (uint32_t)rmw_elem(ctrl, o, b[i], 0, 4), true,  \
                                                __ATOMIC_RELAXED, __ATOMIC_RELAXED))                        \
            {                                                                                               \
            }                                                                                               \
            r[i] = o;                                                                                       \
        }                                                                                                   \
        return r;                                                                                           \
    }
    ATOMV_IMPL(2, g, GLOBAL_SPACE)
    ATOMV_IMPL(4, g, GLOBAL_SPACE)
    ATOMV_IMPL(8, g, GLOBAL_SPACE)
    ATOMV_IMPL(2, s, SHARED_SPACE)
    ATOMV_IMPL(4, s, SHARED_SPACE)
    ATOMV_IMPL(8, s, SHARED_SPACE)
    ATOMV_IMPL(2, f, )
    ATOMV_IMPL(4, f, )
    ATOMV_IMPL(8, f, )
    // .v2 / .v4 / .v8 of .f16 / .bf16: 16-bit elements, each updated atomically on its own
#define ATOMVH_IMPL(N, SFX, SPACE)                                                                          \
    typedef uint16_t U16x##N##_##SFX __attribute__((ext_vector_type(N)));                                 \
    U16x##N##_##SFX FUNC(atom_v##N##h_##SFX)(SPACE uint16_t * a, U16x##N##_##SFX b, uint32_t ctrl)        \
    {                                                                                                       \
        U16x##N##_##SFX r;                                                                                  \
        _Pragma("clang loop unroll(full)") for (int i = 0; i < N; i++)                                      \
        {                                                                                                   \
            uint16_t o = __atomic_load_n(a + i, __ATOMIC_RELAXED);                                          \
            while (!__atomic_compare_exchange_n(a + i, &o, (uint16_t)rmw_elem(ctrl, o, b[i], 0, 2), true,  \
                                                __ATOMIC_RELAXED, __ATOMIC_RELAXED))                        \
            {                                                                                               \
            }                                                                                               \
            r[i] = o;                                                                                       \
        }                                                                                                   \
        return r;                                                                                           \
    }
    ATOMVH_IMPL(2, g, GLOBAL_SPACE)
    ATOMVH_IMPL(4, g, GLOBAL_SPACE)
    ATOMVH_IMPL(8, g, GLOBAL_SPACE)
    ATOMVH_IMPL(2, f, )
    ATOMVH_IMPL(4, f, )
    ATOMVH_IMPL(8, f, )
    uint64_t FUNC(mem_zero64)() { return 0; }
    unsigned __int128 FUNC(mov_b128_copy)(unsigned __int128 q) { return q; }
    unsigned __int128 FUNC(mov_b128_pack)(uint64_t lo, uint64_t hi) { return ((unsigned __int128)hi << 64) | lo; }
    typedef uint64_t U64x2 __attribute__((ext_vector_type(2)));
    U64x2 FUNC(mov_b128_unpack)(unsigned __int128 q) { return U64x2{(uint64_t)q, (uint64_t)(q >> 64)}; }

    // ---------------------------------------------------------------- alloca / stacksave / stackrestore
    // the per-thread stack and its offset are placeholders resolved by the AIR lowering (resolveLocalStack)
#define LOCAL_SPACE __attribute__((address_space(5)))
    LOCAL_SPACE uint8_t *__zluda_metal_local_stack();
    LOCAL_SPACE uint32_t *__zluda_metal_local_sp();
    // alloca: the stack grows down; the block is aligned to max(8, align) (ptx_int.sail exec_misc)
    uint64_t FUNC(alloca_u64)(uint64_t size, uint32_t align)
    {
        LOCAL_SPACE uint32_t *sp = __zluda_metal_local_sp();
        uint32_t al = align < 8 ? 8 : align;
        uint32_t off = (uint32_t)(((int64_t)*sp - (int64_t)size) & ~(int64_t)(al - 1));
        *sp = off;
        return (uint64_t)(uintptr_t)(__zluda_metal_local_stack() + off);
    }
    uint64_t FUNC(stacksave_u64)() { return (uint64_t)(uintptr_t)(__zluda_metal_local_stack() + *__zluda_metal_local_sp()); }
    void FUNC(stackrestore_u64)(uint64_t a)
    {
        *__zluda_metal_local_sp() = (uint32_t)(a - (uint64_t)(uintptr_t)__zluda_metal_local_stack());
    }
    // the .u32 forms (.address_size 32): a .local address is 32 bits (the truncation is the identity on it)
    uint32_t FUNC(alloca_u32)(uint32_t size, uint32_t align) { return (uint32_t)__zluda_ptx_impl_alloca_u64(size, align); }
    uint32_t FUNC(stacksave_u32)() { return (uint32_t)__zluda_ptx_impl_stacksave_u64(); }
    void FUNC(stackrestore_u32)(uint32_t a)
    {
        *__zluda_metal_local_sp() = a - (uint32_t)(uintptr_t)__zluda_metal_local_stack();
    }

    // ---------------------------------------------------------------- thread-block clusters
    // the per-CTA copies of the .shared variables (air_lower.cpp resolveCluster): rank r's copy at base + r * stride;
    // stride 0 without clusters. A .shared::cluster address is the threadgroup address of the target CTA's copy.
    uint32_t __zluda_metal_cluster_stride();
    SHARED_SPACE uint8_t *__zluda_metal_cluster_base();
    uint32_t __zluda_ptx_impl_sreg_cluster_ctarank();
    uint32_t __zluda_ptx_impl_sreg_cluster_nctarank();
    static inline uint32_t cl_rank_of(uint32_t a)
    {
        uint32_t st = __zluda_metal_cluster_stride();
        if (!st)
            return 0;
        return (a - (uint32_t)(uintptr_t)__zluda_metal_cluster_base()) / st;
    }
    // the same offset in CTA r's copy
    static inline int32_t cl_delta(uint32_t a, uint32_t r)
    {
        uint32_t st = __zluda_metal_cluster_stride();
        if (!st)
            return 0;
        return ((int32_t)r - (int32_t)cl_rank_of(a)) * (int32_t)st;
    }
    static inline SHARED_SPACE uint8_t *cl_map(SHARED_SPACE uint8_t *p, uint32_t r)
    {
        return p + cl_delta((uint32_t)(uintptr_t)p, r);
    }
    // mapa: .shared::cluster addresses (32 / 64-bit integers) and generic ones
    uint32_t FUNC(mapa_c32)(uint32_t a, uint32_t r) { return a + (uint32_t)cl_delta(a, r); }
    uint64_t FUNC(mapa_c64)(uint64_t a, uint32_t r) { return a + (uint64_t)(int64_t)cl_delta((uint32_t)a, r); }
    uint64_t FUNC(mapa_g64)(uint64_t a, uint32_t r)
    {
        SHARED_SPACE uint8_t *p = (SHARED_SPACE uint8_t *)(uint8_t *)a;
        return (uint64_t)(uintptr_t)(uint8_t *)cl_map(p, r);
    }
    // .u32 generic addresses (.address_size 32): the generic window offsets fit in 32 bits
    uint32_t FUNC(mapa_g32)(uint32_t a, uint32_t r) { return (uint32_t)__zluda_ptx_impl_mapa_g64((uint64_t)a, r); }
    uint32_t FUNC(getctarank_c32)(uint32_t a) { return cl_rank_of(a); }
    uint32_t FUNC(getctarank_c64)(uint64_t a) { return cl_rank_of((uint32_t)a); }
    uint32_t FUNC(getctarank_g64)(uint64_t a)
    {
        SHARED_SPACE uint8_t *p = (SHARED_SPACE uint8_t *)(uint8_t *)a;
        return cl_rank_of((uint32_t)(uintptr_t)p);
    }
    uint32_t FUNC(getctarank_g32)(uint32_t a) { return __zluda_ptx_impl_getctarank_g64((uint64_t)a); }
    // barrier.cluster: the cluster is one threadgroup; arrive is part of wait
    void FUNC(barrier_cluster_wait)() { air_wg_barrier(3, 1); }

    // the ranks of a ctaMask
    static inline uint32_t cl_mask(uint32_t mk)
    {
        uint32_t n = __zluda_ptx_impl_sreg_cluster_nctarank();
        return n >= 32 ? mk : mk & ((1u << n) - 1);
    }
    // mbarrier .multicast::cluster: the operation on the object at the same offset in each CTA of the mask
    void FUNC(mbar_arrive_mc)(SHARED_SPACE uint64_t *a, uint32_t count, uint32_t tx, uint32_t mask, uint32_t drop)
    {
        for (uint32_t m = cl_mask(mask); m; m &= m - 1)
            __zluda_ptx_impl_mbar_arrive_nd((SHARED_SPACE uint64_t *)cl_map((SHARED_SPACE uint8_t *)a, __builtin_ctz(m)), count, tx, drop);
    }
    void FUNC(mbar_arrive_mc_g)(uint64_t *a, uint32_t count, uint32_t tx, uint32_t mask, uint32_t drop)
    {
        __zluda_ptx_impl_mbar_arrive_mc(MB_G(a), count, tx, mask, drop);
    }
    void FUNC(mbar_tx_mc)(SHARED_SPACE uint64_t *a, uint32_t n, uint32_t mask, uint32_t complete)
    {
        for (uint32_t m = cl_mask(mask); m; m &= m - 1)
            __zluda_ptx_impl_mbar_tx((SHARED_SPACE uint64_t *)cl_map((SHARED_SPACE uint8_t *)a, __builtin_ctz(m)), n, complete);
    }
    // cp.async.bulk.shared::cluster.global.multicast::cluster: the copy and the complete-tx in each CTA of the mask
    void FUNC(bulk_g2s_mc)(SHARED_SPACE uint8_t *d, GLOBAL_SPACE uint8_t *s, uint32_t n, SHARED_SPACE uint64_t *mb, uint32_t mask,
                           uint32_t ctrl)
    {
        for (uint32_t m = cl_mask(mask); m; m &= m - 1)
        {
            uint32_t r = __builtin_ctz(m);
            __zluda_ptx_impl_bulk_g2s(cl_map(d, r), s, n, (SHARED_SPACE uint64_t *)cl_map((SHARED_SPACE uint8_t *)mb, r), ctrl);
        }
    }
    // the tma helpers of every form (memory.rs tensor_operands): a holds the coordinates, then the im2colInfo values
    // (with .override_attribute: the lower strides); b the sizes, the upper strides, the ctaMask, ctrl. ctrl: bits
    // 0-7 as tma_load / tma_store, 8 .cta_group::2, 9 .multicast, 10 .override_attribute, 11
    // .override::global_address, 12-14 the rank, 15 .override::global_dim without strides
    static inline void tm_override(Tm *t, uint64_t ga, I32x8 a, I32x8 b, uint32_t ctrl, I32x8 *cs)
    {
        if ((ctrl >> 11) & 1)
            t->w[3] = ga;
        if ((ctrl >> 10) & 1)
        {
            // 9.7.10.28.5.2.2: 8-bit sizes (in the low half of a .b16 register); global_stride[i] =
            // (lower[i] + (upper[i] << 32)) << 4, the 4-bit upper values packed in one .b16
            uint32_t n = (ctrl >> 12) & 7, up = (uint32_t)b[5];
            _Pragma("clang loop unroll(full)") for (uint32_t i = 0; i < 5; i++) if (i < n)
                t->w[4 + i] = (uint32_t)b[i] & 255u;
            // bit 15, .override::global_dim alone: the sizes only; the strides and coordinates stay
            if ((ctrl >> 15) & 1)
                return;
            _Pragma("clang loop unroll(full)") for (uint32_t i = 0; i < 4; i++) if (i + 1 < n)
                t->w[9 + i] = ((uint64_t)(uint32_t)a[i] + ((uint64_t)((up >> (4 * i)) & 15u) << 32)) << 4;
            I32x8 z = {0, 0, 0, 0, 0, 0, 0, 0};
            *cs = z;
        }
    }
    void FUNC(tma_load_x)(SHARED_SPACE uint8_t *dst, uint64_t tmap, uint64_t ga, I32x8 a, I32x8 b, SHARED_SPACE uint64_t *mb)
    {
        MEM_SERIAL({
            uint32_t ctrl = (uint32_t)b[7];
            Tm t;
            tm_read(tmap, &t);
            I32x8 cs = a;
            tm_override(&t, ga, a, b, ctrl, &cs);
            I32x8 inf = {a[5], a[6], a[7], 0, 0, 0, 0, 0};
            uint32_t lc = ctrl & 255;
            if ((ctrl >> 9) & 1)
            {
                // multicast: the same offset in each CTA of the mask; .cta_group::2 signals the mbarrier of the CTA
                // pair's member with the parity of the CTA holding mbar (tmBarLocs of ptx_tma.sail)
                uint32_t par = cl_rank_of((uint32_t)(uintptr_t)mb) % 2;
                for (uint32_t m = cl_mask((uint32_t)b[6]); m; m &= m - 1)
                {
                    uint32_t r = __builtin_ctz(m);
                    uint32_t rb = (ctrl >> 8) & 1 ? r - r % 2 + par : r;
                    Tm t2 = t;
                    tma_load_impl(cl_map(dst, r), &t2, cs, (SHARED_SPACE uint64_t *)cl_map((SHARED_SPACE uint8_t *)mb, rb), inf, lc);
                }
            }
            else
                tma_load_impl(dst, &t, cs, mb, inf, lc);
        })
    }
    void FUNC(tma_store_x)(uint64_t tmap, uint64_t ga, I32x8 a, I32x8 b, SHARED_SPACE uint8_t *src)
    {
        MEM_SERIAL({
            uint32_t ctrl = (uint32_t)b[7];
            Tm t;
            tm_read(tmap, &t);
            I32x8 cs = a;
            tm_override(&t, ga, a, b, ctrl, &cs);
            tma_store_impl(t, cs, src, ctrl & 255);
        })
    }
    // st.async / red.async: the store (or reduction) into the shared memory of a CTA of the cluster, then a
    // complete-tx of its bytes on the mbarrier object
    void FUNC(st_async32)(SHARED_SPACE uint32_t *a, uint32_t v, SHARED_SPACE uint64_t *mb)
    {
        MEM_SERIAL({ *(volatile SHARED_SPACE uint32_t *)a = v; })
        __zluda_ptx_impl_mbar_tx(mb, 4, 1);
    }
    void FUNC(st_async64)(SHARED_SPACE uint64_t *a, uint64_t v, SHARED_SPACE uint64_t *mb)
    {
        MEM_SERIAL({ *(volatile SHARED_SPACE uint64_t *)a = v; })
        __zluda_ptx_impl_mbar_tx(mb, 8, 1);
    }
    void FUNC(st_async128)(SHARED_SPACE unsigned __int128 *a, unsigned __int128 v, SHARED_SPACE uint64_t *mb)
    {
        MEM_SERIAL({
            ((volatile SHARED_SPACE uint64_t *)a)[0] = (uint64_t)v;
            ((volatile SHARED_SPACE uint64_t *)a)[1] = (uint64_t)(v >> 64);
        })
        __zluda_ptx_impl_mbar_tx(mb, 16, 1);
    }
    void FUNC(st_async128_g)(unsigned __int128 *a, unsigned __int128 v, uint64_t *mb) { __zluda_ptx_impl_st_async128((SHARED_SPACE unsigned __int128 *)a, v, (SHARED_SPACE uint64_t *)mb); }
    // st.async.v2 / .v4: the elements in order, then one complete-tx of all their bytes
    typedef uint32_t SaU32x2 __attribute__((ext_vector_type(2)));
    typedef uint32_t SaU32x4 __attribute__((ext_vector_type(4)));
    typedef uint64_t SaU64x2 __attribute__((ext_vector_type(2)));
    typedef uint64_t SaU64x4 __attribute__((ext_vector_type(4)));
#define ST_ASYNC_V(W, N, ET, VT) \
    void FUNC(st_async##W##x##N)(SHARED_SPACE ET *a, VT v, SHARED_SPACE uint64_t *mb) \
    { \
        MEM_SERIAL({ for (int i = 0; i < N; i++) ((volatile SHARED_SPACE ET *)a)[i] = v[i]; }) \
        __zluda_ptx_impl_mbar_tx(mb, N * sizeof(ET), 1); \
    } \
    void FUNC(st_async##W##x##N##_g)(ET *a, VT v, uint64_t *mb) { __zluda_ptx_impl_st_async##W##x##N((SHARED_SPACE ET *)a, v, (SHARED_SPACE uint64_t *)mb); }
    ST_ASYNC_V(32, 2, uint32_t, SaU32x2)
    ST_ASYNC_V(32, 4, uint32_t, SaU32x4)
    ST_ASYNC_V(64, 2, uint64_t, SaU64x2)
    ST_ASYNC_V(64, 4, uint64_t, SaU64x4)
    void FUNC(st_async32_g)(uint32_t *a, uint32_t v, uint64_t *mb) { __zluda_ptx_impl_st_async32((SHARED_SPACE uint32_t *)a, v, (SHARED_SPACE uint64_t *)mb); }
    void FUNC(st_async64_g)(uint64_t *a, uint64_t v, uint64_t *mb) { __zluda_ptx_impl_st_async64((SHARED_SPACE uint64_t *)a, v, (SHARED_SPACE uint64_t *)mb); }
    void FUNC(red_async32)(SHARED_SPACE uint32_t *a, uint32_t v, SHARED_SPACE uint64_t *mb, uint32_t ctrl)
    {
        MEM_SERIAL({
            volatile SHARED_SPACE uint32_t *p = (volatile SHARED_SPACE uint32_t *)a;
            *p = (uint32_t)rmw_elem(ctrl, *p, v, 0, 4);
        })
        __zluda_ptx_impl_mbar_tx(mb, 4, 1);
    }
    void FUNC(red_async64)(SHARED_SPACE uint64_t *a, uint64_t v, SHARED_SPACE uint64_t *mb, uint32_t ctrl)
    {
        MEM_SERIAL({
            volatile SHARED_SPACE uint64_t *p = (volatile SHARED_SPACE uint64_t *)a;
            *p = rmw_elem(ctrl, *p, v, 0, 8);
        })
        __zluda_ptx_impl_mbar_tx(mb, 8, 1);
    }
    void FUNC(red_async32_g)(uint32_t *a, uint32_t v, uint64_t *mb, uint32_t c) { __zluda_ptx_impl_red_async32((SHARED_SPACE uint32_t *)a, v, (SHARED_SPACE uint64_t *)mb, c); }
    void FUNC(red_async64_g)(uint64_t *a, uint64_t v, uint64_t *mb, uint32_t c) { __zluda_ptx_impl_red_async64((SHARED_SPACE uint64_t *)a, v, (SHARED_SPACE uint64_t *)mb, c); }
    // st.bulk [a], size, 0: zeros (size: a 32- or 64-bit operand of at most 16777216)
    void FUNC(st_bulk)(SHARED_SPACE uint8_t *a, uint32_t n)
    {
        MEM_SERIAL({
            for (uint32_t i = 0; i < n; i++)
                ((volatile SHARED_SPACE uint8_t *)a)[i] = 0;
        })
    }
    void FUNC(st_bulk_g)(uint8_t *a, uint32_t n) { __zluda_ptx_impl_st_bulk((SHARED_SPACE uint8_t *)a, n); }
    // clusterlaunchcontrol.try_cancel: the failure response (16 zero bytes) and a complete-tx of 16 bytes, in each CTA
    // with .multicast::cluster::all
    void FUNC(clc_try_cancel)(SHARED_SPACE uint8_t *a, SHARED_SPACE uint64_t *mb, uint32_t all)
    {
        uint32_t mask = all ? 0xFFFFFFFFu : (1u << __zluda_ptx_impl_sreg_cluster_ctarank());
        for (uint32_t m = cl_mask(mask); m; m &= m - 1)
        {
            uint32_t r = __builtin_ctz(m);
            SHARED_SPACE uint8_t *p = cl_map(a, r);
            MEM_SERIAL({
                for (int i = 0; i < 16; i++)
                    ((volatile SHARED_SPACE uint8_t *)p)[i] = 0;
            })
            __zluda_ptx_impl_mbar_tx((SHARED_SPACE uint64_t *)cl_map((SHARED_SPACE uint8_t *)mb, r), 16, 1);
        }
    }
    void FUNC(clc_try_cancel_g)(uint8_t *a, uint64_t *mb, uint32_t all) { __zluda_ptx_impl_clc_try_cancel((SHARED_SPACE uint8_t *)a, (SHARED_SPACE uint64_t *)mb, all); }
    bool FUNC(mem_false)() { return false; }
    uint32_t FUNC(mem_zero32)() { return 0; }
    typedef uint32_t MemU4 __attribute__((ext_vector_type(4)));
    MemU4 FUNC(mem_zero32x4)() { return MemU4{0, 0, 0, 0}; }
