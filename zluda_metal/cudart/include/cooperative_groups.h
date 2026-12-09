/* Cooperative groups, from the CUDA Programming Guide's description of the API. Our own code.
 * Provided: thread_block / this_thread_block, grid_group / this_grid (grid sync is a generation-counting barrier in
 * global memory, valid under cudaLaunchCooperativeKernel, where every block is resident), thread_block_tile<N> from
 * tiled_partition<N> (N a power of two up to 32, shuffles and votes within the tile), coalesced_group for the
 * active mask, and cooperative_groups/reduce.h. */
#ifndef ZL_COOPERATIVE_GROUPS_H
#define ZL_COOPERATIVE_GROUPS_H
#include "cuda_runtime.h"
#ifdef __CUDA__
namespace cooperative_groups {
#define ZL_CG static __device__ __forceinline__
struct dim3_ { unsigned x, y, z; };

class thread_block {
 public:
  __device__ void sync() const { __syncthreads(); }
  __device__ unsigned long long size() const { return (unsigned long long)blockDim.x * blockDim.y * blockDim.z; }
  __device__ unsigned long long num_threads() const { return size(); }
  __device__ unsigned long long thread_rank() const {
    return ((unsigned long long)threadIdx.z * blockDim.y + threadIdx.y) * blockDim.x + threadIdx.x;
  }
  __device__ dim3 group_index() const { return dim3(blockIdx.x, blockIdx.y, blockIdx.z); }
  __device__ dim3 thread_index() const { return dim3(threadIdx.x, threadIdx.y, threadIdx.z); }
  __device__ dim3 group_dim() const { return dim3(blockDim.x, blockDim.y, blockDim.z); }
  __device__ dim3 dim_threads() const { return group_dim(); }
};
ZL_CG thread_block this_thread_block() { return thread_block(); }
ZL_CG void sync(const thread_block &g) { g.sync(); }

static __device__ unsigned int __zl_grid_barrier[2]; /* arrivals, generation */
class grid_group {
 public:
  __device__ bool is_valid() const { return true; }
  __device__ void sync() const {
    __syncthreads();
    if (threadIdx.x == 0 && threadIdx.y == 0 && threadIdx.z == 0) {
      unsigned blocks = gridDim.x * gridDim.y * gridDim.z;
      volatile unsigned *gen = &__zl_grid_barrier[1];
      unsigned g = *gen;
      __threadfence();
      if (atomicAdd(&__zl_grid_barrier[0], 1u) == blocks - 1) {
        atomicExch(&__zl_grid_barrier[0], 0u);
        __threadfence();
        atomicAdd(&__zl_grid_barrier[1], 1u);
      } else {
        while (*gen == g) __nanosleep(32);
      }
      __threadfence();
    }
    __syncthreads();
  }
  __device__ unsigned long long size() const {
    return (unsigned long long)gridDim.x * gridDim.y * gridDim.z * blockDim.x * blockDim.y * blockDim.z;
  }
  __device__ unsigned long long num_threads() const { return size(); }
  __device__ unsigned long long thread_rank() const {
    unsigned long long b = ((unsigned long long)blockIdx.z * gridDim.y + blockIdx.y) * gridDim.x + blockIdx.x;
    return b * blockDim.x * blockDim.y * blockDim.z + this_thread_block().thread_rank();
  }
  __device__ unsigned long long num_blocks() const { return (unsigned long long)gridDim.x * gridDim.y * gridDim.z; }
  __device__ unsigned long long block_rank() const {
    return ((unsigned long long)blockIdx.z * gridDim.y + blockIdx.y) * gridDim.x + blockIdx.x;
  }
  __device__ dim3 group_dim() const { return dim3(gridDim.x, gridDim.y, gridDim.z); }
  __device__ dim3 block_index() const { return dim3(blockIdx.x, blockIdx.y, blockIdx.z); }
};
ZL_CG grid_group this_grid() { return grid_group(); }
ZL_CG void sync(const grid_group &g) { g.sync(); }

template <unsigned N> class thread_block_tile {
  static_assert(N && N <= 32 && (N & (N - 1)) == 0, "tile size: a power of two up to 32");
  __device__ static unsigned lane() { return __lane_id_zl() & (N - 1); }
  __device__ static unsigned __lane_id_zl() { unsigned r; asm("mov.u32 %0, %%laneid;" : "=r"(r)); return r; }

 public:
  __device__ static unsigned mask() {
    return N == 32 ? 0xffffffffu : ((1u << N) - 1) << (__lane_id_zl() & ~(N - 1));
  }
  __device__ void sync() const { __syncwarp(mask()); }
  __device__ static constexpr unsigned long long size() { return N; }
  __device__ static constexpr unsigned long long num_threads() { return N; }
  __device__ unsigned long long thread_rank() const { return lane(); }
  __device__ unsigned long long meta_group_rank() const { return this_thread_block().thread_rank() / N; }
  __device__ unsigned long long meta_group_size() const { return (this_thread_block().size() + N - 1) / N; }
  template <class T> __device__ T shfl(T v, int src) const { return __shfl_sync(mask(), v, src, N); }
  template <class T> __device__ T shfl_up(T v, unsigned d) const { return __shfl_up_sync(mask(), v, d, N); }
  template <class T> __device__ T shfl_down(T v, unsigned d) const { return __shfl_down_sync(mask(), v, d, N); }
  template <class T> __device__ T shfl_xor(T v, unsigned m) const { return __shfl_xor_sync(mask(), v, m, N); }
  __device__ int any(int p) const { return (__ballot_sync(mask(), p) & mask()) != 0; }
  __device__ int all(int p) const { return (__ballot_sync(mask(), p) & mask()) == mask(); }
  __device__ unsigned ballot(int p) const {
    return (__ballot_sync(mask(), p) & mask()) >> (N == 32 ? 0 : (__lane_id_zl() & ~(N - 1)));
  }
};
template <unsigned N, class P> ZL_CG thread_block_tile<N> tiled_partition(const P &) { return thread_block_tile<N>(); }

class coalesced_group {
  unsigned m_;

 public:
  __device__ coalesced_group(unsigned m) : m_(m) {}
  __device__ void sync() const { __syncwarp(m_); }
  __device__ unsigned long long size() const { return __popc(m_); }
  __device__ unsigned long long num_threads() const { return size(); }
  __device__ unsigned long long thread_rank() const {
    unsigned l; asm("mov.u32 %0, %%laneid;" : "=r"(l));
    return __popc(m_ & ((1u << l) - 1));
  }
};
ZL_CG coalesced_group coalesced_threads() { return coalesced_group(__activemask()); }
#undef ZL_CG
} // namespace cooperative_groups
#endif
#endif
