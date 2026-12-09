/* bfloat16 types and intrinsics, from the CUDA Math API documentation. Our own code: clang's __bf16 does the
 * arithmetic (LLVM lowers it to correctly rounded PTX bf16 instructions, fma.rn.bf16 on sm_80), conversions round to
 * nearest even, math functions are computed in binary32. Layout: __nv_bfloat16 is 2 bytes, __nv_bfloat162 4. */
#ifndef ZL_CUDA_BF16_H
#define ZL_CUDA_BF16_H
#include "cuda_runtime.h"
#include "cuda_fp16.h"
#define ZL_B static inline __host__ __device__
struct __nv_bfloat16_raw { unsigned short x; };
struct __align__(4) __nv_bfloat162_raw { unsigned short x, y; };

struct __align__(2) __nv_bfloat16 {
  __bf16 v;
  __nv_bfloat16() = default;
  __host__ __device__ constexpr __nv_bfloat16(__bf16 a, int) : v(a) {}
#define ZL_CTOR(T) __host__ __device__ constexpr __nv_bfloat16(T a) : v((__bf16)(float)a) {}
  ZL_CTOR(float) ZL_CTOR(short) ZL_CTOR(unsigned short) ZL_CTOR(int) ZL_CTOR(unsigned) ZL_CTOR(long)
  ZL_CTOR(unsigned long) ZL_CTOR(long long) ZL_CTOR(unsigned long long)
#undef ZL_CTOR
  __host__ __device__ constexpr __nv_bfloat16(double a) : v((__bf16)a) {}
  __host__ __device__ __nv_bfloat16(__half h) : v((__bf16)(float)h) {}
  __host__ __device__ __nv_bfloat16(__nv_bfloat16_raw r) : v(__builtin_bit_cast(__bf16, r.x)) {}
  __host__ __device__ operator __nv_bfloat16_raw() const { return {__builtin_bit_cast(unsigned short, v)}; }
  __host__ __device__ constexpr operator float() const { return (float)v; }
  __host__ __device__ __nv_bfloat16 operator-() const { return __nv_bfloat16((__bf16)-v, 0); }
  __host__ __device__ __nv_bfloat16 operator+() const { return *this; }
};
typedef __nv_bfloat16 nv_bfloat16;
struct __align__(4) __nv_bfloat162 {
  __nv_bfloat16 x, y;
  __nv_bfloat162() = default;
  __host__ __device__ constexpr __nv_bfloat162(__nv_bfloat16 a, __nv_bfloat16 b) : x(a), y(b) {}
  __host__ __device__ __nv_bfloat162(__nv_bfloat162_raw r)
      : x(__nv_bfloat16_raw{r.x}), y(__nv_bfloat16_raw{r.y}) {}
  __host__ __device__ operator __nv_bfloat162_raw() const {
    return {__builtin_bit_cast(unsigned short, x.v), __builtin_bit_cast(unsigned short, y.v)};
  }
  __host__ __device__ __nv_bfloat162 operator-() const { return __nv_bfloat162(-x, -y); }
};
typedef __nv_bfloat162 nv_bfloat162;

#define ZL_OP(o)                                                                                                 \
  ZL_B __nv_bfloat16 operator o(__nv_bfloat16 a, __nv_bfloat16 b) { return __nv_bfloat16((__bf16)(a.v o b.v), 0); } \
  ZL_B __nv_bfloat16 &operator o##=(__nv_bfloat16 &a, __nv_bfloat16 b) { a = a o b; return a; }                 \
  ZL_B __nv_bfloat162 operator o(__nv_bfloat162 a, __nv_bfloat162 b) { return __nv_bfloat162(a.x o b.x, a.y o b.y); } \
  ZL_B __nv_bfloat162 &operator o##=(__nv_bfloat162 &a, __nv_bfloat162 b) { a = a o b; return a; }
ZL_OP(+) ZL_OP(-) ZL_OP(*) ZL_OP(/)
#undef ZL_OP
#define ZL_CMP(o, n)                                                                                             \
  ZL_B bool operator o(__nv_bfloat16 a, __nv_bfloat16 b) { return a.v o b.v; }                                   \
  ZL_B bool __h##n(__nv_bfloat16 a, __nv_bfloat16 b) { return a.v o b.v; }                                       \
  ZL_B bool __h##n##u(__nv_bfloat16 a, __nv_bfloat16 b) { return a.v != a.v || b.v != b.v || a.v o b.v; }        \
  ZL_B __nv_bfloat162 __h##n##2(__nv_bfloat162 a, __nv_bfloat162 b) {                                            \
    return __nv_bfloat162(__nv_bfloat16(a.x.v o b.x.v ? 1.0f : 0.0f), __nv_bfloat16(a.y.v o b.y.v ? 1.0f : 0.0f)); \
  }                                                                                                              \
  ZL_B bool __hb##n##2(__nv_bfloat162 a, __nv_bfloat162 b) { return a.x.v o b.x.v && a.y.v o b.y.v; }
ZL_CMP(==, eq) ZL_CMP(<, lt) ZL_CMP(<=, le) ZL_CMP(>, gt) ZL_CMP(>=, ge)
#undef ZL_CMP
ZL_B bool operator!=(__nv_bfloat16 a, __nv_bfloat16 b) { return a.v != b.v; }
ZL_B bool __hne(__nv_bfloat16 a, __nv_bfloat16 b) { return a.v == a.v && b.v == b.v && a.v != b.v; }
ZL_B bool __hneu(__nv_bfloat16 a, __nv_bfloat16 b) { return a.v != b.v; }
ZL_B bool __hisnan(__nv_bfloat16 a) { return a.v != a.v; }
ZL_B int __hisinf(__nv_bfloat16 a) {
  unsigned short b = __builtin_bit_cast(unsigned short, a.v);
  return b == 0x7f80 ? 1 : b == 0xff80 ? -1 : 0;
}

/* conversions */
ZL_B __nv_bfloat16 __float2bfloat16(float f) { return __nv_bfloat16(f); }
ZL_B __nv_bfloat16 __float2bfloat16_rn(float f) { return __nv_bfloat16(f); }
ZL_B __nv_bfloat16 __float2bfloat16_rz(float f) {
  unsigned u = __builtin_bit_cast(unsigned, f);
  if ((u & 0x7fffffff) > 0x7f800000) return __nv_bfloat16_raw{(unsigned short)((u >> 16) | 0x40)};
  return __nv_bfloat16_raw{(unsigned short)(u >> 16)};
}
ZL_B __nv_bfloat16 __zl_bstep(__nv_bfloat16 h, int up) {
  unsigned short b = __builtin_bit_cast(unsigned short, h.v), s = b & 0x8000;
  if ((b & 0x7fff) == 0) return __nv_bfloat16_raw{(unsigned short)(up ? 0x0001 : 0x8001)};
  return __nv_bfloat16_raw{(unsigned short)(((s == 0) == (up != 0)) ? b + 1 : b - 1)};
}
ZL_B __nv_bfloat16 __float2bfloat16_rd(float f) { __nv_bfloat16 h(f); return (float)h.v > f ? __zl_bstep(h, 0) : h; }
ZL_B __nv_bfloat16 __float2bfloat16_ru(float f) { __nv_bfloat16 h(f); return (float)h.v < f ? __zl_bstep(h, 1) : h; }
ZL_B __nv_bfloat16 __double2bfloat16(double d) { return __nv_bfloat16(d); }
ZL_B float __bfloat162float(__nv_bfloat16 h) { return (float)h.v; }
ZL_B unsigned short __bfloat16_as_ushort(__nv_bfloat16 h) { return __builtin_bit_cast(unsigned short, h.v); }
ZL_B short __bfloat16_as_short(__nv_bfloat16 h) { return __builtin_bit_cast(short, h.v); }
ZL_B __nv_bfloat16 __ushort_as_bfloat16(unsigned short u) { return __nv_bfloat16(__builtin_bit_cast(__bf16, u), 0); }
ZL_B __nv_bfloat16 __short_as_bfloat16(short u) { return __nv_bfloat16(__builtin_bit_cast(__bf16, u), 0); }
ZL_B __nv_bfloat162 make_bfloat162(__nv_bfloat16 a, __nv_bfloat16 b) { return __nv_bfloat162(a, b); }
ZL_B __nv_bfloat162 __halves2bfloat162(__nv_bfloat16 a, __nv_bfloat16 b) { return __nv_bfloat162(a, b); }
ZL_B __nv_bfloat162 __bfloat162bfloat162(__nv_bfloat16 a) { return __nv_bfloat162(a, a); }
ZL_B __nv_bfloat162 __float2bfloat162_rn(float f) { return __nv_bfloat162(__nv_bfloat16(f), __nv_bfloat16(f)); }
ZL_B __nv_bfloat162 __floats2bfloat162_rn(float a, float b) { return __nv_bfloat162(__nv_bfloat16(a), __nv_bfloat16(b)); }
ZL_B __nv_bfloat162 __float22bfloat162_rn(float2 f) { return __nv_bfloat162(__nv_bfloat16(f.x), __nv_bfloat16(f.y)); }
ZL_B float2 __bfloat1622float2(__nv_bfloat162 h) { return make_float2((float)h.x.v, (float)h.y.v); }
ZL_B float __low2float(__nv_bfloat162 h) { return (float)h.x.v; }
ZL_B float __high2float(__nv_bfloat162 h) { return (float)h.y.v; }
ZL_B __nv_bfloat16 __low2bfloat16(__nv_bfloat162 h) { return h.x; }
ZL_B __nv_bfloat16 __high2bfloat16(__nv_bfloat162 h) { return h.y; }
ZL_B __nv_bfloat162 __lowhigh2highlow(__nv_bfloat162 h) { return __nv_bfloat162(h.y, h.x); }
ZL_B __nv_bfloat162 __low2bfloat162(__nv_bfloat162 h) { return __nv_bfloat162(h.x, h.x); }
ZL_B __nv_bfloat162 __high2bfloat162(__nv_bfloat162 h) { return __nv_bfloat162(h.y, h.y); }
ZL_B __nv_bfloat162 __lows2bfloat162(__nv_bfloat162 a, __nv_bfloat162 b) { return __nv_bfloat162(a.x, b.x); }
ZL_B __nv_bfloat162 __highs2bfloat162(__nv_bfloat162 a, __nv_bfloat162 b) { return __nv_bfloat162(a.y, b.y); }
#define ZL_I(T, n)                                                                                               \
  ZL_B __nv_bfloat16 __##n##2bfloat16_rn(T a) { return __nv_bfloat16((float)a); }                               \
  ZL_B T __bfloat162##n##_rz(__nv_bfloat16 h) { return (T)(float)h.v; }                                          \
  ZL_B T __bfloat162##n##_rn(__nv_bfloat16 h) { return (T)__builtin_rintf((float)h.v); }                         \
  ZL_B T __bfloat162##n##_rd(__nv_bfloat16 h) { return (T)__builtin_floorf((float)h.v); }                        \
  ZL_B T __bfloat162##n##_ru(__nv_bfloat16 h) { return (T)__builtin_ceilf((float)h.v); }
ZL_I(int, int) ZL_I(unsigned, uint) ZL_I(long long, ll) ZL_I(unsigned long long, ull) ZL_I(short, short)
ZL_I(unsigned short, ushort)
#undef ZL_I

/* arithmetic */
ZL_B __nv_bfloat16 __zl_bsat(__nv_bfloat16 a) {
  return (float)a.v > 0.0f ? ((float)a.v < 1.0f ? a : __nv_bfloat16(1.0f)) : __nv_bfloat16(0.0f);
}
#define ZL_BIN(n, o)                                                                                             \
  ZL_B __nv_bfloat16 __h##n(__nv_bfloat16 a, __nv_bfloat16 b) { return a o b; }                                  \
  ZL_B __nv_bfloat162 __h##n##2(__nv_bfloat162 a, __nv_bfloat162 b) { return a o b; }
ZL_BIN(add, +) ZL_BIN(sub, -) ZL_BIN(mul, *) ZL_BIN(div, /)
#undef ZL_BIN
ZL_B __nv_bfloat16 __hfma(__nv_bfloat16 a, __nv_bfloat16 b, __nv_bfloat16 c) {
  /* binary64 holds a * b exactly and a * b + c to far beyond bfloat16's precision; on the device __bf16 fma */
#ifdef __CUDA_ARCH__
  return __nv_bfloat16((__bf16)__builtin_fmaf((float)a.v, (float)b.v, (float)c.v), 0);
#else
  return __nv_bfloat16((double)(float)a.v * (double)(float)b.v + (double)(float)c.v);
#endif
}
ZL_B __nv_bfloat162 __hfma2(__nv_bfloat162 a, __nv_bfloat162 b, __nv_bfloat162 c) {
  return __nv_bfloat162(__hfma(a.x, b.x, c.x), __hfma(a.y, b.y, c.y));
}
ZL_B __nv_bfloat16 __hneg(__nv_bfloat16 a) { return -a; }
ZL_B __nv_bfloat162 __hneg2(__nv_bfloat162 a) { return -a; }
ZL_B __nv_bfloat16 __habs(__nv_bfloat16 a) { return __ushort_as_bfloat16(__bfloat16_as_ushort(a) & 0x7fff); }
ZL_B __nv_bfloat162 __habs2(__nv_bfloat162 a) { return __nv_bfloat162(__habs(a.x), __habs(a.y)); }
ZL_B __nv_bfloat16 __hmin(__nv_bfloat16 a, __nv_bfloat16 b) { return __nv_bfloat16(__builtin_fminf((float)a.v, (float)b.v)); }
ZL_B __nv_bfloat16 __hmax(__nv_bfloat16 a, __nv_bfloat16 b) { return __nv_bfloat16(__builtin_fmaxf((float)a.v, (float)b.v)); }
ZL_B __nv_bfloat162 __hmin2(__nv_bfloat162 a, __nv_bfloat162 b) { return __nv_bfloat162(__hmin(a.x, b.x), __hmin(a.y, b.y)); }
ZL_B __nv_bfloat162 __hmax2(__nv_bfloat162 a, __nv_bfloat162 b) { return __nv_bfloat162(__hmax(a.x, b.x), __hmax(a.y, b.y)); }

/* math, through binary32 (one rounding from the binary32 result) */
#define ZL_F(n, e)                                                                                               \
  ZL_B __nv_bfloat16 h##n(__nv_bfloat16 a) { float x = (float)a.v; return __nv_bfloat16((float)(e)); }           \
  ZL_B __nv_bfloat162 h2##n(__nv_bfloat162 a) { return __nv_bfloat162(h##n(a.x), h##n(a.y)); }
ZL_F(sqrt, ::sqrtf(x)) ZL_F(rsqrt, 1.0f / ::sqrtf(x)) ZL_F(rcp, 1.0f / x) ZL_F(exp, ::expf(x)) ZL_F(exp2, ::exp2f(x))
ZL_F(exp10, ::expf(x * 2.302585093f)) ZL_F(log, ::logf(x)) ZL_F(log2, ::log2f(x)) ZL_F(log10, ::log10f(x))
ZL_F(sin, ::sinf(x)) ZL_F(cos, ::cosf(x)) ZL_F(tanh, ::tanhf(x)) ZL_F(trunc, ::truncf(x)) ZL_F(ceil, ::ceilf(x))
ZL_F(floor, ::floorf(x)) ZL_F(rint, ::rintf(x))
#undef ZL_F

#ifdef __CUDA__
#define ZL_SH(n, T)                                                                                              \
  static inline __device__ __nv_bfloat16 n(unsigned m, __nv_bfloat16 v, T l, int w = 32) {                      \
    return __ushort_as_bfloat16((unsigned short)n(m, (unsigned)__bfloat16_as_ushort(v), l, w));                  \
  }                                                                                                              \
  static inline __device__ __nv_bfloat162 n(unsigned m, __nv_bfloat162 v, T l, int w = 32) {                    \
    return __builtin_bit_cast(__nv_bfloat162, n(m, __builtin_bit_cast(unsigned, v), l, w));                      \
  }
ZL_SH(__shfl_sync, int) ZL_SH(__shfl_up_sync, unsigned) ZL_SH(__shfl_down_sync, unsigned)
ZL_SH(__shfl_xor_sync, int)
#undef ZL_SH
static inline __device__ __nv_bfloat16 __ldg(const __nv_bfloat16 *p) {
  return __ushort_as_bfloat16(__ldg((const unsigned short *)p));
}
static inline __device__ __nv_bfloat162 atomicAdd(__nv_bfloat162 *p, __nv_bfloat162 v) {
  unsigned *w = (unsigned *)p, o = *w;
  for (;;) {
    unsigned n = __builtin_bit_cast(unsigned, __builtin_bit_cast(__nv_bfloat162, o) + v), r = atomicCAS(w, o, n);
    if (r == o) return __builtin_bit_cast(__nv_bfloat162, o);
    o = r;
  }
}
#endif
#undef ZL_B
#endif
