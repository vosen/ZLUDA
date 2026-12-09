/* CUDA built-in vector types (char1 .. double4, dim3) and make_* functions, from the CUDA Programming Guide's
 * description of their sizes and alignments. Our own code. */
#ifndef ZL_VECTOR_TYPES_H
#define ZL_VECTOR_TYPES_H

#define ZL_VEC1(T, N) struct N##1 { T x; };
#define ZL_VEC2(T, N, A) struct __attribute__((aligned(A))) N##2 { T x, y; };
#define ZL_VEC3(T, N) struct N##3 { T x, y, z; };
#define ZL_VEC4(T, N, A) struct __attribute__((aligned(A))) N##4 { T x, y, z, w; };
#define ZL_VEC(T, N, A2, A4) ZL_VEC1(T, N) ZL_VEC2(T, N, A2) ZL_VEC3(T, N) ZL_VEC4(T, N, A4) \
  typedef struct N##1 N##1; typedef struct N##2 N##2; typedef struct N##3 N##3; typedef struct N##4 N##4;

ZL_VEC(signed char, char, 2, 4)
ZL_VEC(unsigned char, uchar, 2, 4)
ZL_VEC(short, short, 4, 8)
ZL_VEC(unsigned short, ushort, 4, 8)
ZL_VEC(int, int, 8, 16)
ZL_VEC(unsigned int, uint, 8, 16)
ZL_VEC(long, long, 2 * sizeof(long), 16)
ZL_VEC(unsigned long, ulong, 2 * sizeof(long), 16)
ZL_VEC(long long, longlong, 16, 16)
ZL_VEC(unsigned long long, ulonglong, 16, 16)
ZL_VEC(float, float, 8, 16)
ZL_VEC(double, double, 16, 16)

#undef ZL_VEC
#undef ZL_VEC1
#undef ZL_VEC2
#undef ZL_VEC3
#undef ZL_VEC4

struct dim3 {
  unsigned int x, y, z;
  __host__ __device__ constexpr dim3(unsigned int vx = 1, unsigned int vy = 1, unsigned int vz = 1)
      : x(vx), y(vy), z(vz) {}
  __host__ __device__ constexpr dim3(uint3 v) : x(v.x), y(v.y), z(v.z) {}
  __host__ __device__ constexpr operator uint3() const { return uint3{x, y, z}; }
};
typedef struct dim3 dim3;

#define ZL_MAKE1(N, T) static inline __host__ __device__ N##1 make_##N##1(T x) { N##1 r; r.x = x; return r; }
#define ZL_MAKE2(N, T) static inline __host__ __device__ N##2 make_##N##2(T x, T y) { N##2 r; r.x = x; r.y = y; return r; }
#define ZL_MAKE3(N, T) static inline __host__ __device__ N##3 make_##N##3(T x, T y, T z) { N##3 r; r.x = x; r.y = y; r.z = z; return r; }
#define ZL_MAKE4(N, T) static inline __host__ __device__ N##4 make_##N##4(T x, T y, T z, T w) { N##4 r; r.x = x; r.y = y; r.z = z; r.w = w; return r; }
#define ZL_MAKE(N, T) ZL_MAKE1(N, T) ZL_MAKE2(N, T) ZL_MAKE3(N, T) ZL_MAKE4(N, T)
ZL_MAKE(char, signed char)
ZL_MAKE(uchar, unsigned char)
ZL_MAKE(short, short)
ZL_MAKE(ushort, unsigned short)
ZL_MAKE(int, int)
ZL_MAKE(uint, unsigned int)
ZL_MAKE(long, long)
ZL_MAKE(ulong, unsigned long)
ZL_MAKE(longlong, long long)
ZL_MAKE(ulonglong, unsigned long long)
ZL_MAKE(float, float)
ZL_MAKE(double, double)
#undef ZL_MAKE
#undef ZL_MAKE1
#undef ZL_MAKE2
#undef ZL_MAKE3
#undef ZL_MAKE4

#endif
