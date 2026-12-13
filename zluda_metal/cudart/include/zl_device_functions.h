/* Device functions the CUDA SDK headers provide on top of clang's (__clang_cuda_device_functions.h): the atomic
 * function overloads documented in the CUDA Programming Guide (B.14), scoped (_block / _system) forms, and a few
 * documented helpers. Our own code, built on clang's __*Atomic* wrappers and NVVM builtins. */
#ifndef ZL_DEVICE_FUNCTIONS_H
#define ZL_DEVICE_FUNCTIONS_H

#define ZL_D static __device__ __forceinline__

#define ZL_ATOMIC_SCOPES(X) X(, ) X(_block, _block) X(_system, _system)

#define ZL_ATOMICS(S, I)                                                                                          \
  ZL_D int atomicAdd##S(int *p, int v) { return __iAtomicAdd##I(p, v); }                                         \
  ZL_D unsigned atomicAdd##S(unsigned *p, unsigned v) { return __uAtomicAdd##I(p, v); }                           \
  ZL_D unsigned long long atomicAdd##S(unsigned long long *p, unsigned long long v) {                             \
    return __ullAtomicAdd##I(p, v);                                                                               \
  }                                                                                                               \
  ZL_D float atomicAdd##S(float *p, float v) { return __fAtomicAdd##I(p, v); }                                    \
  ZL_D double atomicAdd##S(double *p, double v) { return __dAtomicAdd##I(p, v); }                                 \
  ZL_D int atomicSub##S(int *p, int v) { return __iAtomicAdd##I(p, -v); }                                        \
  ZL_D unsigned atomicSub##S(unsigned *p, unsigned v) { return __uAtomicAdd##I(p, (unsigned)-v); }                \
  ZL_D int atomicExch##S(int *p, int v) { return __iAtomicExch##I(p, v); }                                       \
  ZL_D unsigned atomicExch##S(unsigned *p, unsigned v) { return __uAtomicExch##I(p, v); }                         \
  ZL_D unsigned long long atomicExch##S(unsigned long long *p, unsigned long long v) {                            \
    return __ullAtomicExch##I(p, v);                                                                              \
  }                                                                                                               \
  ZL_D float atomicExch##S(float *p, float v) { return __fAtomicExch##I(p, v); }                                  \
  ZL_D int atomicMin##S(int *p, int v) { return __iAtomicMin##I(p, v); }                                         \
  ZL_D unsigned atomicMin##S(unsigned *p, unsigned v) { return __uAtomicMin##I(p, v); }                           \
  ZL_D long long atomicMin##S(long long *p, long long v) { return __illAtomicMin##I(p, v); }                      \
  ZL_D unsigned long long atomicMin##S(unsigned long long *p, unsigned long long v) {                             \
    return __ullAtomicMin##I(p, v);                                                                               \
  }                                                                                                               \
  ZL_D int atomicMax##S(int *p, int v) { return __iAtomicMax##I(p, v); }                                         \
  ZL_D unsigned atomicMax##S(unsigned *p, unsigned v) { return __uAtomicMax##I(p, v); }                           \
  ZL_D long long atomicMax##S(long long *p, long long v) { return __illAtomicMax##I(p, v); }                      \
  ZL_D unsigned long long atomicMax##S(unsigned long long *p, unsigned long long v) {                             \
    return __ullAtomicMax##I(p, v);                                                                               \
  }                                                                                                               \
  ZL_D unsigned atomicInc##S(unsigned *p, unsigned v) { return __uAtomicInc##I(p, v); }                           \
  ZL_D unsigned atomicDec##S(unsigned *p, unsigned v) { return __uAtomicDec##I(p, v); }                           \
  ZL_D int atomicAnd##S(int *p, int v) { return __iAtomicAnd##I(p, v); }                                         \
  ZL_D unsigned atomicAnd##S(unsigned *p, unsigned v) { return __uAtomicAnd##I(p, v); }                           \
  ZL_D unsigned long long atomicAnd##S(unsigned long long *p, unsigned long long v) {                             \
    return __ullAtomicAnd##I(p, v);                                                                               \
  }                                                                                                               \
  ZL_D int atomicOr##S(int *p, int v) { return __iAtomicOr##I(p, v); }                                           \
  ZL_D unsigned atomicOr##S(unsigned *p, unsigned v) { return __uAtomicOr##I(p, v); }                             \
  ZL_D unsigned long long atomicOr##S(unsigned long long *p, unsigned long long v) {                              \
    return __ullAtomicOr##I(p, v);                                                                                \
  }                                                                                                               \
  ZL_D int atomicXor##S(int *p, int v) { return __iAtomicXor##I(p, v); }                                         \
  ZL_D unsigned atomicXor##S(unsigned *p, unsigned v) { return __uAtomicXor##I(p, v); }                           \
  ZL_D unsigned long long atomicXor##S(unsigned long long *p, unsigned long long v) {                             \
    return __ullAtomicXor##I(p, v);                                                                               \
  }                                                                                                               \
  ZL_D unsigned long long atomicCAS##S(unsigned long long *p, unsigned long long c, unsigned long long v) {      \
    return __ullAtomicCAS##I(p, c, v);                                                                            \
  }

ZL_ATOMICS(, )
ZL_ATOMICS(_block, _block)
ZL_ATOMICS(_system, _system)

ZL_D int atomicCAS(int *p, int c, int v) { return __iAtomicCAS(p, c, v); }
ZL_D unsigned atomicCAS(unsigned *p, unsigned c, unsigned v) { return __uAtomicCAS(p, c, v); }
ZL_D int atomicCAS_block(int *p, int c, int v) { return __iAtomicCAS_block(p, c, v); }
ZL_D unsigned atomicCAS_block(unsigned *p, unsigned c, unsigned v) {
  return (unsigned)__iAtomicCAS_block((int *)p, (int)c, (int)v);
}
ZL_D int atomicCAS_system(int *p, int c, int v) { return __iAtomicCAS_system(p, c, v); }
ZL_D unsigned atomicCAS_system(unsigned *p, unsigned c, unsigned v) {
  return (unsigned)__iAtomicCAS_system((int *)p, (int)c, (int)v);
}
ZL_D unsigned short atomicCAS(unsigned short *p, unsigned short c, unsigned short v) {
  return __nvvm_atom_cas_gen_us(p, c, v);
}
/* long / unsigned long are 64-bit on this platform */
ZL_D unsigned long atomicAdd(unsigned long *p, unsigned long v) {
  return (unsigned long)__ullAtomicAdd((unsigned long long *)p, v);
}
ZL_D long long atomicAdd(long long *p, long long v) {
  return (long long)__ullAtomicAdd((unsigned long long *)p, (unsigned long long)v);
}
ZL_D long long atomicCAS(long long *p, long long c, long long v) {
  return (long long)__ullAtomicCAS((unsigned long long *)p, (unsigned long long)c, (unsigned long long)v);
}
ZL_D long long atomicExch(long long *p, long long v) {
  return (long long)__ullAtomicExch((unsigned long long *)p, (unsigned long long)v);
}


/* integer dot products (sm_61, CUDA Math API "Integer Intrinsics"): PTX dp4a / dp2a */
ZL_D int __dp4a(int a, int b, int c) { int r; asm("dp4a.s32.s32 %0, %1, %2, %3;" : "=r"(r) : "r"(a), "r"(b), "r"(c)); return r; }
ZL_D unsigned __dp4a(unsigned a, unsigned b, unsigned c) { unsigned r; asm("dp4a.u32.u32 %0, %1, %2, %3;" : "=r"(r) : "r"(a), "r"(b), "r"(c)); return r; }
ZL_D int __dp4a(char4 a, char4 b, int c) { return __dp4a(__builtin_bit_cast(int, a), __builtin_bit_cast(int, b), c); }
ZL_D unsigned __dp4a(uchar4 a, uchar4 b, unsigned c) { return __dp4a(__builtin_bit_cast(unsigned, a), __builtin_bit_cast(unsigned, b), c); }
ZL_D int __dp2a_lo(int a, int b, int c) { int r; asm("dp2a.lo.s32.s32 %0, %1, %2, %3;" : "=r"(r) : "r"(a), "r"(b), "r"(c)); return r; }
ZL_D unsigned __dp2a_lo(unsigned a, unsigned b, unsigned c) { unsigned r; asm("dp2a.lo.u32.u32 %0, %1, %2, %3;" : "=r"(r) : "r"(a), "r"(b), "r"(c)); return r; }
ZL_D int __dp2a_hi(int a, int b, int c) { int r; asm("dp2a.hi.s32.s32 %0, %1, %2, %3;" : "=r"(r) : "r"(a), "r"(b), "r"(c)); return r; }
ZL_D unsigned __dp2a_hi(unsigned a, unsigned b, unsigned c) { unsigned r; asm("dp2a.hi.u32.u32 %0, %1, %2, %3;" : "=r"(r) : "r"(a), "r"(b), "r"(c)); return r; }

ZL_D void __nanosleep(unsigned ns) { asm volatile("nanosleep.u32 %0;" :: "r"(ns)); }

#undef ZL_ATOMICS
#undef ZL_ATOMIC_SCOPES
#undef ZL_D
#endif
