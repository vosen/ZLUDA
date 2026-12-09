/* __match_any_sync / __match_all_sync overloads (CUDA Programming Guide, warp match functions). Our own code;
 * included by clang's __clang_cuda_intrinsics.h. */
#pragma once
inline __device__ unsigned int __match_any_sync(unsigned m, unsigned v) { return __match32_any_sync(m, v); }
inline __device__ unsigned int __match_any_sync(unsigned m, int v) { return __match32_any_sync(m, (unsigned)v); }
inline __device__ unsigned int __match_any_sync(unsigned m, unsigned long v) { return __match64_any_sync(m, v); }
inline __device__ unsigned int __match_any_sync(unsigned m, long v) { return __match64_any_sync(m, (unsigned long long)v); }
inline __device__ unsigned int __match_any_sync(unsigned m, unsigned long long v) { return __match64_any_sync(m, v); }
inline __device__ unsigned int __match_any_sync(unsigned m, long long v) { return __match64_any_sync(m, (unsigned long long)v); }
inline __device__ unsigned int __match_any_sync(unsigned m, float v) { return __match32_any_sync(m, __float_as_uint(v)); }
inline __device__ unsigned int __match_any_sync(unsigned m, double v) { return __match64_any_sync(m, (unsigned long long)__double_as_longlong(v)); }
inline __device__ unsigned int __match_all_sync(unsigned m, unsigned v, int *p) { return __match32_all_sync(m, v, p); }
inline __device__ unsigned int __match_all_sync(unsigned m, int v, int *p) { return __match32_all_sync(m, (unsigned)v, p); }
inline __device__ unsigned int __match_all_sync(unsigned m, unsigned long v, int *p) { return __match64_all_sync(m, v, p); }
inline __device__ unsigned int __match_all_sync(unsigned m, long v, int *p) { return __match64_all_sync(m, (unsigned long long)v, p); }
inline __device__ unsigned int __match_all_sync(unsigned m, unsigned long long v, int *p) { return __match64_all_sync(m, v, p); }
inline __device__ unsigned int __match_all_sync(unsigned m, long long v, int *p) { return __match64_all_sync(m, (unsigned long long)v, p); }
inline __device__ unsigned int __match_all_sync(unsigned m, float v, int *p) { return __match32_all_sync(m, __float_as_uint(v), p); }
inline __device__ unsigned int __match_all_sync(unsigned m, double v, int *p) { return __match64_all_sync(m, (unsigned long long)__double_as_longlong(v), p); }
