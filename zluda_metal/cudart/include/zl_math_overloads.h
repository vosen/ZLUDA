/* The C++ float overloads that clang's __clang_cuda_math_forward_declares.h declares and its __clang_cuda_cmath.h
 * does not define (the CUDA SDK's math header defines them): each calls the C function of the f suffix. Generated
 * from clang's declarations; our own code. */
#ifndef ZL_MATH_OVERLOADS_H
#define ZL_MATH_OVERLOADS_H
#ifdef __CUDA__
static __device__ __forceinline__ float acosh(float a0) { return ::acoshf(a0); }
static __device__ __forceinline__ float asinh(float a0) { return ::asinhf(a0); }
static __device__ __forceinline__ float atanh(float a0) { return ::atanhf(a0); }
static __device__ __forceinline__ float cbrt(float a0) { return ::cbrtf(a0); }
static __device__ __forceinline__ float copysign(float a0, float a1) { return ::copysignf(a0, a1); }
static __device__ __forceinline__ float erfc(float a0) { return ::erfcf(a0); }
static __device__ __forceinline__ float erf(float a0) { return ::erff(a0); }
static __device__ __forceinline__ float exp2(float a0) { return ::exp2f(a0); }
static __device__ __forceinline__ float expm1(float a0) { return ::expm1f(a0); }
static __device__ __forceinline__ float fdim(float a0, float a1) { return ::fdimf(a0, a1); }
static __device__ __forceinline__ float fma(float a0, float a1, float a2) { return ::fmaf(a0, a1, a2); }
static __device__ __forceinline__ float fmax(float a0, float a1) { return ::fmaxf(a0, a1); }
static __device__ __forceinline__ float fmin(float a0, float a1) { return ::fminf(a0, a1); }
static __device__ __forceinline__ float hypot(float a0, float a1) { return ::hypotf(a0, a1); }
static __device__ __forceinline__ int ilogb(float a0) { return ::ilogbf(a0); }
static __device__ __forceinline__ float lgamma(float a0) { return ::lgammaf(a0); }
static __device__ __forceinline__ long long llrint(float a0) { return ::llrintf(a0); }
static __device__ __forceinline__ float log1p(float a0) { return ::log1pf(a0); }
static __device__ __forceinline__ float log2(float a0) { return ::log2f(a0); }
static __device__ __forceinline__ float logb(float a0) { return ::logbf(a0); }
static __device__ __forceinline__ long lrint(float a0) { return ::lrintf(a0); }
static __device__ __forceinline__ long lround(float a0) { return ::lroundf(a0); }
static __device__ __forceinline__ long long llround(float a0) { return ::llroundf(a0); }
static __device__ __forceinline__ float nearbyint(float a0) { return ::nearbyintf(a0); }
static __device__ __forceinline__ float nextafter(float a0, float a1) { return ::nextafterf(a0, a1); }
static __device__ __forceinline__ float remainder(float a0, float a1) { return ::remainderf(a0, a1); }
static __device__ __forceinline__ float rint(float a0) { return ::rintf(a0); }
static __device__ __forceinline__ float round(float a0) { return ::roundf(a0); }
static __device__ __forceinline__ float scalbln(float a0, long a1) { return ::scalblnf(a0, a1); }
static __device__ __forceinline__ float scalbn(float a0, int a1) { return ::scalbnf(a0, a1); }
static __device__ __forceinline__ float tgamma(float a0) { return ::tgammaf(a0); }
static __device__ __forceinline__ float trunc(float a0) { return ::truncf(a0); }
#endif
#endif
