/* Half precision types and intrinsics, from the CUDA Math API documentation. Our own code: clang's _Float16 does the
 * arithmetic (single PTX f16 instructions), math functions are computed in binary32.
 * Not provided: directed-rounding conversions from integers and the f16 forms of warp match. */
#ifndef ZL_CUDA_FP16_H
#define ZL_CUDA_FP16_H
#include "cuda_runtime.h"
#include <cmath>
#define ZL_H static inline __host__ __device__
struct __half_raw { unsigned short x; };
struct __align__(4) __half2_raw { unsigned int x; };

struct __align__(2) __half {
  _Float16 v;
  __half() = default;
  __host__ __device__ constexpr __half(_Float16 a, int) : v(a) {}
#define ZL_CTOR(T) __host__ __device__ constexpr __half(T a) : v((_Float16)a) {}
  ZL_CTOR(float) ZL_CTOR(double) ZL_CTOR(short) ZL_CTOR(unsigned short) ZL_CTOR(int) ZL_CTOR(unsigned)
  ZL_CTOR(long) ZL_CTOR(unsigned long) ZL_CTOR(long long) ZL_CTOR(unsigned long long)
#undef ZL_CTOR
  __host__ __device__ __half(__half_raw r) : v(__builtin_bit_cast(_Float16, r.x)) {}
  __host__ __device__ constexpr operator float() const { return (float)v; }
  __host__ __device__ __half operator-() const { return __half((_Float16)-v, 0); }
  __host__ __device__ __half operator+() const { return *this; }
};
typedef __half half;
struct __align__(4) __half2 {
  __half x, y;
  __half2() = default;
  __host__ __device__ constexpr __half2(__half a, __half b) : x(a), y(b) {}
  __host__ __device__ constexpr explicit __half2(__half a) : x(a), y(a) {}
  __host__ __device__ __half2 operator-() const { return __half2(-x, -y); }
};
typedef __half2 half2;

#define ZL_OP(o)                                                                                                 \
  ZL_H __half operator o(__half a, __half b) { return __half((_Float16)(a.v o b.v), 0); }                        \
  ZL_H __half &operator o##=(__half &a, __half b) { a = a o b; return a; }                                       \
  ZL_H __half2 operator o(__half2 a, __half2 b) { return __half2(a.x o b.x, a.y o b.y); }                        \
  ZL_H __half2 &operator o##=(__half2 &a, __half2 b) { a = a o b; return a; }
ZL_OP(+) ZL_OP(-) ZL_OP(*) ZL_OP(/)
#undef ZL_OP
#define ZL_CMP(o, n, ord)                                                                                        \
  ZL_H bool operator o(__half a, __half b) { return a.v o b.v; }                                                 \
  ZL_H bool __h##n(__half a, __half b) { return a.v o b.v; }                                                     \
  ZL_H bool __h##n##u(__half a, __half b) { return a.v != a.v || b.v != b.v || a.v o b.v; }                      \
  ZL_H __half2 __h##n##2(__half2 a, __half2 b) { return __half2(__half(a.x.v o b.x.v), __half(a.y.v o b.y.v)); } \
  ZL_H bool __hb##n##2(__half2 a, __half2 b) { return a.x.v o b.x.v && a.y.v o b.y.v; }
ZL_CMP(==, eq, 1) ZL_CMP(<, lt, 1) ZL_CMP(<=, le, 1) ZL_CMP(>, gt, 1) ZL_CMP(>=, ge, 1)
#undef ZL_CMP
ZL_H bool operator!=(__half a, __half b) { return a.v != b.v; }
ZL_H bool __hne(__half a, __half b) { return a.v == a.v && b.v == b.v && a.v != b.v; } /* ordered */
ZL_H bool __hneu(__half a, __half b) { return a.v != b.v; }
ZL_H bool __hisnan(__half a) { return a.v != a.v; }
ZL_H int __hisinf(__half a) {
  unsigned short b = __builtin_bit_cast(unsigned short, a.v);
  return b == 0x7c00 ? 1 : b == 0xfc00 ? -1 : 0;
}

/* conversions */
ZL_H __half __float2half(float f) { return __half(f); }
ZL_H __half __float2half_rn(float f) { return __half(f); }
ZL_H __half __double2half(double f) { return __half(f); }
ZL_H float __half2float(__half h) { return (float)h.v; }
ZL_H double __half2double(__half h) { return (double)h.v; }
ZL_H unsigned short __half_as_ushort(__half h) { return __builtin_bit_cast(unsigned short, h.v); }
ZL_H short __half_as_short(__half h) { return __builtin_bit_cast(short, h.v); }
ZL_H __half __ushort_as_half(unsigned short u) { return __half(__builtin_bit_cast(_Float16, u), 0); }
ZL_H __half __short_as_half(short u) { return __half(__builtin_bit_cast(_Float16, u), 0); }
/* directed rounding: step the nearest result by one unit where it is on the wrong side */
ZL_H __half __zl_hstep(__half h, int up) {
  unsigned short b = __half_as_ushort(h), s = b & 0x8000;
  if ((b & 0x7fff) == 0) return __ushort_as_half(up ? 0x0001 : 0x8001);
  return __ushort_as_half((unsigned short)(((s == 0) == (up != 0)) ? b + 1 : b - 1));
}
ZL_H __half __float2half_rd(float f) { __half h(f); return (float)h.v > f ? __zl_hstep(h, 0) : h; }
ZL_H __half __float2half_ru(float f) { __half h(f); return (float)h.v < f ? __zl_hstep(h, 1) : h; }
ZL_H __half __float2half_rz(float f) { return f < 0 ? __float2half_ru(f) : __float2half_rd(f); }
ZL_H __half2 make_half2(__half a, __half b) { return __half2(a, b); }
ZL_H __half2 __halves2half2(__half a, __half b) { return __half2(a, b); }
ZL_H __half2 __half2half2(__half a) { return __half2(a, a); }
ZL_H __half2 __float2half2_rn(float f) { return __half2(__half(f), __half(f)); }
ZL_H __half2 __floats2half2_rn(float a, float b) { return __half2(__half(a), __half(b)); }
ZL_H __half2 __float22half2_rn(float2 f) { return __half2(__half(f.x), __half(f.y)); }
ZL_H float2 __half22float2(__half2 h) { return make_float2((float)h.x.v, (float)h.y.v); }
ZL_H float __low2float(__half2 h) { return (float)h.x.v; }
ZL_H float __high2float(__half2 h) { return (float)h.y.v; }
ZL_H __half __low2half(__half2 h) { return h.x; }
ZL_H __half __high2half(__half2 h) { return h.y; }
ZL_H __half2 __lowhigh2highlow(__half2 h) { return __half2(h.y, h.x); }
ZL_H __half2 __low2half2(__half2 a, __half2 b) { return __half2(b.x, a.x); }
ZL_H __half2 __high2half2(__half2 a, __half2 b) { return __half2(b.y, a.y); }
#define ZL_I(T, n)                                                                                               \
  ZL_H __half __##n##2half_rn(T a) { return __half(a); }                                                         \
  ZL_H T __half2##n##_rz(__half h) { return (T)h.v; }                                                            \
  ZL_H T __half2##n##_rn(__half h) { return (T)__builtin_rintf((float)h.v); }                                    \
  ZL_H T __half2##n##_rd(__half h) { return (T)__builtin_floorf((float)h.v); }                                   \
  ZL_H T __half2##n##_ru(__half h) { return (T)__builtin_ceilf((float)h.v); }
ZL_I(int, int) ZL_I(unsigned, uint) ZL_I(long long, ll) ZL_I(unsigned long long, ull) ZL_I(short, short)
ZL_I(unsigned short, ushort)
#undef ZL_I

/* arithmetic */
ZL_H __half __zl_hsat(__half a) { return a.v > (_Float16)0 ? (a.v < (_Float16)1 ? a : __half(1.0f)) : __half(0.0f); }
#define ZL_B(n, o)                                                                                               \
  ZL_H __half __h##n(__half a, __half b) { return a o b; }                                                       \
  ZL_H __half2 __h##n##2(__half2 a, __half2 b) { return a o b; }
ZL_B(add, +) ZL_B(sub, -) ZL_B(mul, *) ZL_B(div, /)
#undef ZL_B
#define ZL_S(n)                                                                                                  \
  ZL_H __half __h##n##_sat(__half a, __half b) { return __zl_hsat(__h##n(a, b)); }                               \
  ZL_H __half2 __h##n##2_sat(__half2 a, __half2 b) {                                                             \
    return __half2(__h##n##_sat(a.x, b.x), __h##n##_sat(a.y, b.y));                                              \
  }
ZL_S(add) ZL_S(sub) ZL_S(mul)
#undef ZL_S
ZL_H __half __hfma(__half a, __half b, __half c) {
#ifdef __CUDA_ARCH__
  return __half(__builtin_fmaf16(a.v, b.v, c.v), 0);
#else /* binary64 holds a * b exactly, and a * b + c up to a sticky bit far below binary16 */
  return __half((double)a.v * (double)b.v + (double)c.v);
#endif
}
ZL_H __half2 __hfma2(__half2 a, __half2 b, __half2 c) { return __half2(__hfma(a.x, b.x, c.x), __hfma(a.y, b.y, c.y)); }
ZL_H __half __hfma_sat(__half a, __half b, __half c) { return __zl_hsat(__hfma(a, b, c)); }
ZL_H __half __hfma_relu(__half a, __half b, __half c) { __half r = __hfma(a, b, c); return r.v > (_Float16)0 ? r : __half(0.0f); }
ZL_H __half __hneg(__half a) { return -a; }
ZL_H __half2 __hneg2(__half2 a) { return -a; }
ZL_H __half __habs(__half a) { return __ushort_as_half(__half_as_ushort(a) & 0x7fff); }
ZL_H __half2 __habs2(__half2 a) { return __half2(__habs(a.x), __habs(a.y)); }
/* IEEE minNum / maxNum: the other operand when one is NaN; -0 < +0 */
ZL_H __half __hmin(__half a, __half b) { return __half(__builtin_fminf((float)a.v, (float)b.v)); }
ZL_H __half __hmax(__half a, __half b) { return __half(__builtin_fmaxf((float)a.v, (float)b.v)); }
ZL_H __half __hmin_nan(__half a, __half b) { return __hisnan(a) || __hisnan(b) ? __ushort_as_half(0x7fff) : __hmin(a, b); }
ZL_H __half __hmax_nan(__half a, __half b) { return __hisnan(a) || __hisnan(b) ? __ushort_as_half(0x7fff) : __hmax(a, b); }
#define ZL_M(n)                                                                                                  \
  ZL_H __half2 __h##n##2(__half2 a, __half2 b) { return __half2(__h##n(a.x, b.x), __h##n(a.y, b.y)); }
ZL_M(min) ZL_M(max)
#undef ZL_M
ZL_H __half fmin(__half a, __half b) { return __hmin(a, b); }
ZL_H __half fmax(__half a, __half b) { return __hmax(a, b); }
ZL_H __half fma(__half a, __half b, __half c) { return __hfma(a, b, c); }

/* math, through binary32 */
#define ZL_F(n, e)                                                                                               \
  ZL_H __half h##n(__half a) { float x = (float)a.v; return __half((float)(e)); }                                \
  ZL_H __half2 h2##n(__half2 a) { return __half2(h##n(a.x), h##n(a.y)); }
ZL_F(sqrt, ::sqrtf(x)) ZL_F(rsqrt, 1.0f / ::sqrtf(x)) ZL_F(rcp, 1.0f / x) ZL_F(exp, ::expf(x)) ZL_F(exp2, ::exp2f(x))
ZL_F(exp10, ::expf(x * 2.302585093f)) ZL_F(log, ::logf(x)) ZL_F(log2, ::log2f(x)) ZL_F(log10, ::log10f(x))
ZL_F(sin, ::sinf(x)) ZL_F(cos, ::cosf(x)) ZL_F(tanh, ::tanhf(x)) ZL_F(trunc, ::truncf(x)) ZL_F(ceil, ::ceilf(x))
ZL_F(floor, ::floorf(x)) ZL_F(rint, ::rintf(x))
#undef ZL_F
#ifdef __CUDA__
#define ZL_SH(n, T)                                                                                                 \
  static inline __device__ __half n(unsigned m, __half v, T l) {                                               \
    return __ushort_as_half((unsigned short)n(m, (unsigned)__half_as_ushort(v), l));                             \
  }                                                                                                              \
  static inline __device__ __half2 n(unsigned m, __half2 v, T l) {                                             \
    return __builtin_bit_cast(__half2, n(m, __builtin_bit_cast(unsigned, v), l));                                \
  }
ZL_SH(__shfl_sync, int) ZL_SH(__shfl_up_sync, unsigned) ZL_SH(__shfl_down_sync, unsigned)
ZL_SH(__shfl_xor_sync, int)
#undef ZL_SH
static inline __device__ __half2 atomicAdd(__half2 *p, __half2 v) {
  unsigned *w = (unsigned *)p, o = *w;
  for (;;) {
    unsigned n = __builtin_bit_cast(unsigned, __builtin_bit_cast(__half2, o) + v), r = atomicCAS(w, o, n);
    if (r == o) return __builtin_bit_cast(__half2, o);
    o = r;
  }
}
#endif
#undef ZL_H
#endif
