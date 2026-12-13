// Exhaustive check of cvt.inc's float -> integer fast path (cvt_fast) against the exact soft conversion (xcvt), on
// the host: cvt.{rni,rzi,rmi,rpi}{.ftz}.{u8,u16,s8,s16,u32,s32}.{f32,f16} over every operand, the results compared
// in the destination's width (the 8- and 16-bit helpers return them in uint8_t / uint16_t).
//
//   clang++ -std=c++17 -O2 -pthread -I ../../../../ptx/lib/metal_impl cvtint.cpp -o cvtint && ./cvtint
//
// (about 17 minutes on 4 cores; prints "total mismatches 0")
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <thread>
#include <vector>
#include <atomic>
#define FUNC(N) cvtchk_##N
#include "fallback_core.inc"
#include "cvt.inc"
int main()
{
    const uint32_t dts[] = {T_U8, T_U16, T_S8, T_S16, T_U32, T_S32};
    std::atomic<uint64_t> bad{0};
    for (uint32_t st : {T_F32, T_F16})
        for (uint32_t dt : dts)
            for (uint32_t rm = 0; rm < 4; rm++)
                for (uint32_t ftz = 0; ftz < 2; ftz++)
                {
                    uint32_t ctrl = dt | st << 5 | C_IRND | rm << 10 | (ftz ? C_FTZ : 0);
                    uint64_t n = st == T_F32 ? 1ull << 32 : 1ull << 16;
                    uint64_t wm = (1ull << t_iw(dt)) - 1;
                    std::vector<std::thread> th;
                    std::atomic<uint64_t> b{0};
                    for (int t = 0; t < 4; t++)
                        th.emplace_back([&, t] {
                            for (uint64_t a = t; a < n; a += 4)
                            {
                                uint64_t fr;
                                if (!cvt_fast(a, ctrl, &fr)) { b++; continue; }
                                uint64_t xr = xcvt(a, ctrl, 127, 0, 0);
                                if ((fr & wm) != (xr & wm) && b++ < 4)
                                    fprintf(stderr, "st %u dt %u rm %u ftz %u a %llx fast %llx ref %llx\n", st, dt, rm, ftz,
                                            (unsigned long long)a, (unsigned long long)fr, (unsigned long long)xr);
                            }
                        });
                    for (auto &x : th) x.join();
                    if (b) printf("st %u dt %u rm %u ftz %u: %llu mismatches\n", st, dt, rm, ftz, (unsigned long long)b.load());
                    bad += b;
                }
    printf("total mismatches %llu\n", (unsigned long long)bad.load());
}
