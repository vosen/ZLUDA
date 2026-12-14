/* cooperative_groups::reduce and its operators, from the CUDA Programming Guide. Our own code: a butterfly of
 * shfl_xor over the tile (every lane gets the result). */
#ifndef ZL_CG_REDUCE_H
#define ZL_CG_REDUCE_H
#include "../cooperative_groups.h"
#ifdef __CUDA__
namespace cooperative_groups {
template <class T> struct plus { __device__ T operator()(T a, T b) const { return a + b; } };
template <class T> struct less { __device__ T operator()(T a, T b) const { return a < b ? a : b; } };
template <class T> struct greater { __device__ T operator()(T a, T b) const { return a > b ? a : b; } };
template <class T> struct bit_and { __device__ T operator()(T a, T b) const { return a & b; } };
template <class T> struct bit_or { __device__ T operator()(T a, T b) const { return a | b; } };
template <class T> struct bit_xor { __device__ T operator()(T a, T b) const { return a ^ b; } };
template <unsigned N, class T, class Op> static __device__ T reduce(const thread_block_tile<N> &g, T v, Op op) {
#pragma unroll
  for (unsigned o = N / 2; o > 0; o /= 2) v = op(v, g.shfl_xor(v, o));
  return v;
}
} // namespace cooperative_groups
#endif
#endif
