/* Open CUDA runtime header for clang (-x cuda -nocudainc), our own code.
 *
 * Declarations follow the public CUDA Runtime API documentation; no NVIDIA header, library or tool is used.
 * The device-side functions come from clang's own CUDA headers (__clang_cuda_*.h, Apache-2.0 WITH LLVM-exception),
 * included in the order clang's __clang_cuda_runtime_wrapper.h uses, with our declarations standing in for the SDK's.
 * The math functions they call (__nv_*) are in cudart/libdevice (zl_libdevice.bc, built from LLVM libc).
 * The runtime is libzcudart.so (cudart/src), on top of the driver API in libzluda_metal.so.
 *
 * zcc (cudart/zcc) force-includes this header, as nvcc does with its own. */
#ifndef ZL_CUDA_RUNTIME_H
#define ZL_CUDA_RUNTIME_H

#ifndef __cplusplus
#error "cuda_runtime.h: C++ only"
#endif

#ifndef CUDA_VERSION
#define CUDA_VERSION 12000
#endif
#define CUDART_VERSION CUDA_VERSION
#define __CUDART_API_VERSION CUDA_VERSION
#ifdef __CUDA__
#ifndef __CUDACC__
#define __CUDACC__ 1
#endif
#define __CUDACC_VER_MAJOR__ (CUDA_VERSION / 1000)
#define __CUDACC_VER_MINOR__ ((CUDA_VERSION % 1000) / 10)
#define __CUDACC_VER_BUILD__ 0
#endif

#ifdef __CUDA__
#include <__clang_cuda_math_forward_declares.h>
#endif
#include <cmath>
#include <cstdlib>
#include <cstddef>
#include <cstdint>
#include <climits>
#include <cfloat>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>

/* host_defines; plain C++ host files see the execution space qualifiers as nothing */
#ifdef __CUDA__
#define __host__ __attribute__((host))
#define __device__ __attribute__((device))
#define __global__ __attribute__((global))
#define __shared__ __attribute__((shared))
#define __constant__ __attribute__((constant))
#define __managed__ __attribute__((managed))
#define __launch_bounds__(...) __attribute__((launch_bounds(__VA_ARGS__)))
#else
#define __host__
#define __device__
#define __global__
#define __shared__
#define __constant__
#define __managed__
#define __launch_bounds__(...)
#define __grid_constant__
#endif
#ifdef __CUDA__
#define __grid_constant__ __attribute__((grid_constant))
#endif
#define __noinline__ __attribute__((noinline))
#define __forceinline__ __inline__ __attribute__((always_inline))
#define __inline_hint__ __attribute__((nv_inline_hint))
#define __align__(n) __attribute__((aligned(n)))
#define __builtin_align__(a) __align__(a)
#define __device_builtin__
#define __cudart_builtin__
#define __location__(a) __##a##__
#define CUDARTAPI
#define __CUDA_ALIGN__(n) __align__(n)

#include "zl_vector_types.h"
#include "zl_driver_types.h"

#ifdef __CUDA__
/* builtin variables (threadIdx, ...) and their conversions to dim3 / uint3 */
#include <__clang_cuda_builtin_vars.h>
__device__ inline __cuda_builtin_threadIdx_t::operator dim3() const { return dim3(x, y, z); }
__device__ inline __cuda_builtin_threadIdx_t::operator uint3() const { return {x, y, z}; }
__device__ inline __cuda_builtin_blockIdx_t::operator dim3() const { return dim3(x, y, z); }
__device__ inline __cuda_builtin_blockIdx_t::operator uint3() const { return {x, y, z}; }
__device__ inline __cuda_builtin_blockDim_t::operator dim3() const { return dim3(x, y, z); }
__device__ inline __cuda_builtin_blockDim_t::operator uint3() const { return {x, y, z}; }
__device__ inline __cuda_builtin_gridDim_t::operator dim3() const { return dim3(x, y, z); }
__device__ inline __cuda_builtin_gridDim_t::operator uint3() const { return {x, y, z}; }

#endif

#include "zl_runtime_api.h"
#include "zl_graph_api.h"

#ifdef __CUDA__

/* device functions: clang's wrappers over __nv_* (libdevice) and NVVM builtins */
#ifndef __USE_FAST_MATH__
#if defined(__CLANG_CUDA_APPROX_TRANSCENDENTALS__)
#define __USE_FAST_MATH__ 1
#else
#define __USE_FAST_MATH__ 0
#endif
#endif
#ifndef __CUDA_PREC_DIV
#define __CUDA_PREC_DIV 1
#endif
#ifndef __CUDA_PREC_SQRT
#define __CUDA_PREC_SQRT 1
#endif
/* clang's wrappers define the four float bit casts; nvcc's SDK only declares them, and some sources (Cycles)
 * define them. Ours are exposed unless ZL_USER_FLOAT_BITCASTS says the source defines its own. */
#define __float_as_int __zl_clang__float_as_int
#define __int_as_float __zl_clang__int_as_float
#define __float_as_uint __zl_clang__float_as_uint
#define __uint_as_float __zl_clang__uint_as_float
#include <__clang_cuda_libdevice_declares.h>
#include <__clang_cuda_device_functions.h>
#include <__clang_cuda_math.h>

extern "C" {
__device__ int vprintf(const char *, const char *);
__device__ void free(void *) __attribute((nothrow));
__device__ void *malloc(size_t) __attribute((nothrow)) __attribute__((malloc));
__device__ void __assertfail(const char *__message, const char *__file, unsigned __line, const char *__function,
                             size_t __charSize);
__device__ static inline void __assert_fail(const char *__message, const char *__file, unsigned __line,
                                            const char *__function) {
  __assertfail(__message, __file, __line, __function, sizeof(char));
}
__device__ int printf(const char *, ...);
}
namespace std {
__device__ static inline void free(void *__ptr) { ::free(__ptr); }
__device__ static inline void *malloc(size_t __size) { return ::malloc(__size); }
} // namespace std

typedef unsigned int cuuint32_t;
typedef unsigned long long cuuint64_t;
/* address space predicates and conversions (CUDA Programming Guide; sm_20 intrinsics in the SDK) */
static __device__ __forceinline__ unsigned int __isGlobal(const void *p) { return __nvvm_isspacep_global(p); }
static __device__ __forceinline__ unsigned int __isShared(const void *p) { return __nvvm_isspacep_shared(p); }
static __device__ __forceinline__ unsigned int __isConstant(const void *p) { return __nvvm_isspacep_const(p); }
static __device__ __forceinline__ unsigned int __isLocal(const void *p) { return __nvvm_isspacep_local(p); }
#define __cvta_generic_to_global(p) ((size_t)(p))
#define __cvta_generic_to_shared(p) __nv_cvta_generic_to_shared_impl(p)
#define __cvta_generic_to_constant(p) __nv_cvta_generic_to_constant_impl(p)
#define __cvta_generic_to_local(p) __nv_cvta_generic_to_local_impl(p)
#define __cvta_global_to_generic(a) ((void *)(a))
#define __cvta_shared_to_generic(a) __nv_cvta_shared_to_generic_impl(a)
#define __cvta_constant_to_generic(a) __nv_cvta_constant_to_generic_impl(a)
#define __cvta_local_to_generic(a) __nv_cvta_local_to_generic_impl(a)

#include <__clang_cuda_cmath.h>
#include <__clang_cuda_intrinsics.h>
#include <__clang_cuda_complex_builtins.h>

#undef __float_as_int
#undef __int_as_float
#undef __float_as_uint
#undef __uint_as_float
#ifndef ZL_USER_FLOAT_BITCASTS
static __device__ __forceinline__ int __float_as_int(float a) { return __zl_clang__float_as_int(a); }
static __device__ __forceinline__ float __int_as_float(int a) { return __zl_clang__int_as_float(a); }
static __device__ __forceinline__ unsigned __float_as_uint(float a) { return __zl_clang__float_as_uint(a); }
static __device__ __forceinline__ float __uint_as_float(unsigned a) { return __zl_clang__uint_as_float(a); }
#else
__device__ int __float_as_int(float);
__device__ float __int_as_float(int);
__device__ unsigned __float_as_uint(float);
__device__ float __uint_as_float(unsigned);
#endif
#include "zl_device_functions.h"
#include "zl_texture_functions.h"
#include "zl_math_overloads.h"

/* host overloads of min / max; clang's headers have the int device ones, so add the rest on both sides */
static inline __host__ int min(int a, int b) { return a < b ? a : b; }
static inline __host__ int max(int a, int b) { return a > b ? a : b; }
#define ZL_MM(T, A, B)                                                                                           \
  static inline __host__ __device__ T min(A a, B b) { return (T)a < (T)b ? (T)a : (T)b; }                        \
  static inline __host__ __device__ T max(A a, B b) { return (T)a > (T)b ? (T)a : (T)b; }
#define ZL_MM3(T, S, U) ZL_MM(T, U, U) ZL_MM(T, S, U) ZL_MM(T, U, S)
ZL_MM3(unsigned, int, unsigned)
ZL_MM(long, long, long)
ZL_MM3(unsigned long, long, unsigned long)
ZL_MM(long long, long long, long long)
ZL_MM3(unsigned long long, long long, unsigned long long)
#undef ZL_MM3
#undef ZL_MM
#define ZL_MF(T, A, B, S)                                                                                        \
  static inline __host__ __device__ T min(A a, B b) { return __builtin_fmin##S((T)a, (T)b); }                    \
  static inline __host__ __device__ T max(A a, B b) { return __builtin_fmax##S((T)a, (T)b); }
ZL_MF(float, float, float, f)
ZL_MF(double, double, double, )
ZL_MF(double, float, double, )
ZL_MF(double, double, float, )
#undef ZL_MF

/* zcc compiles the device and host sides in parallel: the host side registers a key ("ZLPTX:<id>") as its GPU
 * binary, and this constructor (which runs before clang's registration constructors) tells the runtime where the
 * PTX linked in under that id is. */
#if !defined(__CUDA_ARCH__) && defined(__ZL_PTX_SYM)
extern "C" const char __ZL_PTX_SYM[];
extern "C" void __zlRegisterPtx(const char *key, const char *ptx);
static void __attribute__((constructor(101), used)) __zl_register_ptx_ctor(void) {
  __zlRegisterPtx(__ZL_PTX_KEY, __ZL_PTX_SYM);
}
#endif

#endif /* __CUDA__ */
#endif
