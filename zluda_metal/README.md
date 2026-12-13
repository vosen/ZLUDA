# ZLUDA on Metal

`zluda_metal` runs unmodified CUDA programs (driver API, PTX kernels) on
Metal. It reuses ZLUDA's PTX front end and replaces the ROCm/HIP back end with
an open **PTX → LLVM → `.air` → `.metallib` → metal-cpp** pipeline:

```
PTX ──ptx_parser + ptx::to_llvm_module──▶ ZLUDA LLVM IR (AMDGPU address spaces)
    ──cpp/air_lower.cpp────────────────▶ .air  (one AIR bitcode module per kernel)
    ──cpp/metallib.cpp─────────────────▶ .metallib
    ──cpp/metal_backend.cpp (metal-cpp)▶ MTLLibrary / MTLComputePipelineState / dispatch
```

No proprietary component is used anywhere in the pipeline: no Apple compiler
(`metal`, `metallib`, `air-lld`), no Metal Shader Converter, no NVIDIA tool
or header. AIR is produced with upstream LLVM, the metallib container is
written by our own code, and the runtime only uses Apple's open-source
(Apache-2.0) [metal-cpp](https://developer.apple.com/metal/cpp/) headers.
Everything is built and tested with clang.

## Layout

| Path | What |
| --- | --- |
| `src/compile.rs`, `src/bin/ptx2metallib.rs` | PTX → metallib driver, `ptx2metallib` CLI |
| `cpp/air_lower.cpp` | ZLUDA IR → AIR lowering (LLVM C++ API) |
| `cpp/metallib.cpp`, `cpp/sha256.h` | open `.metallib` writer and reader |
| `../ptx/lib/zluda_ptx_metal_impl.cpp` | Metal versions of the `__zluda_ptx_impl_*` helpers (sregs, shuffles, votes, bit ops, ...) compiled to bitcode by clang at build time |
| `cpp/metal_backend.cpp` | metal-cpp runtime: buffers, libraries, pipelines, dispatch |
| `src/cuda.rs`, `src/cuda/*.rs` | CUDA driver API exported from `libzluda_metal.so`/`.dylib` (use it as `libcuda.so.1`); see [The CUDA driver API](#the-cuda-driver-api) |
| `src/blas.rs`, `src/blaslt.rs`, `src/fft.rs`, `src/rand.rs`, `src/sparse.rs`, `src/solver.rs`, `src/nvml.rs` | cuBLAS, cuBLASLt, cuFFT, cuRAND, cuSPARSE, cuSOLVER and NVML; see [cuBLAS](#cublas-srcblasrs) and [The other CUDA libraries](#the-other-cuda-libraries) |
| `mlir/`, `{blas,fft,rand,sparse,solver}/gen_kernels.py` | the libraries' device code: MLIR GPU dialect generators and the MLIR -> AIR -> AGX build |
| `linux_shim/` | Linux test harness: an objc-compatible runtime + Foundation subset and a software `MTLDevice` that JIT-executes AIR, so the real metal-cpp code path runs on Linux |
| `tests/` | cargo tests and the clang-only end-to-end suite |

## The CUDA driver API

`src/cuda.rs` (modules, functions, launches) and `src/cuda/` implement the driver API from the documented
semantics of the CUDA Driver API reference (every declaration is our own). `tests/driver/test_driver.py` checks
each behavior below (about 500 checks, each group in its own process, AGX backend), with the documented behavior it
asserts next to each check.

| Area | Supported |
| --- | --- |
| Initialization (`cuda.rs`, `errors.rs`) | `cuInit` (flags must be 0), `CUDA_ERROR_NOT_INITIALIZED` before it from every call but `cuDriverGetVersion` / `cuGetErrorName` / `cuGetErrorString` / `cuGetProcAddress`, `CUDA_ERROR_DEINITIALIZED` from calls made after the driver's exit handler; every `CUresult` has its name and a description |
| Devices (`device.rs`) | one device; `cuDeviceGetAttribute` answers every `CUdevice_attribute` (limits of the simulated M2 Max: 38 multiprocessors, 3072 threads / 64 KiB shared memory / 53248 registers each, 48 KiB shared per block, 64 KiB opt-in; `CUDA_ERROR_INVALID_VALUE` for values outside the enumeration), name, UUID, PCI bus id (and back), properties, peer queries (no peer) |
| Contexts (`context.rs`) | a real per-thread context stack (`cuCtxCreate` v2 / v3 / v4, `Push` / `Pop` / `SetCurrent` / `GetCurrent`, `cuCtxDestroy` pops it if current, other threads then get `CUDA_ERROR_CONTEXT_IS_DESTROYED`); no implicit context (`CUDA_ERROR_INVALID_CONTEXT`); flags, id, API version, limits (`cuCtxSetLimit` / `GetLimit` for every `CUlimit`: the device runtime's, `src/device_rt.rs`), cache and shared memory configuration, stream priority range (0 .. -5); the primary context is reference counted (`Retain` / `Release` / `GetState` / `SetFlags`; released to 0 or `cuDevicePrimaryCtxReset` it frees its resources, a reset one stays retained); peer access returns the documented errors for a single device |
| Resources | allocations, modules, streams and events belong to their context: destroying it (or releasing / resetting the primary context) frees them; handles are validated (`CUDA_ERROR_INVALID_HANDLE` for stale or bogus ones) |
| Memory (`memory.rs`) | `cuMemAlloc` (0 bytes: `CUDA_ERROR_INVALID_VALUE`), `cuMemGetInfo` tracks what is allocated, `cuMemAllocPitch` (512-byte pitch), 1D / 2D / 3D copies and their async forms (`cuMemcpy2D`, `cuMemcpy3D`, unified `cuMemcpy`, peer copies), `cuMemsetD8/16/32`, `cuMemsetD2D8/16/32` and async forms, bounds checked; pinned (`cuMemAllocHost`, `cuMemHostAlloc`), registered (`cuMemHostRegister`, with the documented overlap errors) and managed (`cuMemAllocManaged`, `cuMemPrefetchAsync`, `cuMemAdvise`) memory is mapped for the device at its host address (zero copy: a kernel writes the host's buffer); `cuMemHostGetDevicePointer`, `cuMemHostGetFlags`; `cuPointerGetAttribute(s)` (every attribute; unknown pointers per the documented `cuPointerGetAttributes` defaults), `cuPointerSetAttribute` (SYNC_MEMOPS); the stream ordered allocator (`cuMemAllocAsync`, `cuMemFreeAsync` in stream order, the default memory pool and its attributes) |
| Streams and events (`stream.rs`) | streams run their work in order: in the calling thread when idle, otherwise on the stream's worker thread, so `cuLaunchHostFunc` / `cuStreamAddCallback` run asynchronously and `cuStreamQuery` / `cuEventQuery` return `CUDA_ERROR_NOT_READY` while work waits behind them; the legacy default stream synchronizes with blocking streams, non-blocking ones are independent; `cuStreamWaitEvent` orders streams; priorities (clamped), flags, ids, context; `cuEventElapsedTime` measures the simulated GPU time (the AGX Performance Simulator's prediction of each kernel; kernels are timed once a timing event exists; `ZLUDA_EVENT_TIMING=wall` for host time) and returns the documented `INVALID_HANDLE` / `NOT_READY` errors |
| Modules and functions (`cuda.rs`) | `cuModuleLoad(Data(Ex))`, `cuModuleGetFunctionCount`, `cuModuleEnumerateFunctions`, `cuModuleGetLoadingMode`; `cuFuncGetAttribute` for every attribute (registers and stack from the AGX code, PTX target version), `cuFuncSetAttribute` (dynamic shared memory opt-in, carveout, cluster hints; read-only ones rejected), `cuFuncGetName` / `GetModule` / `GetParamInfo` / `IsLoaded` |
| Launches | grid, block and shared memory limits checked as CUDA does (the dynamic shared memory against the function's `MAX_DYNAMIC_SHARED_SIZE_BYTES`, registers against the core); the kernel's launch directives enforced (a block other than `.reqntid`'s or above `.maxntid`'s product fails, an `.explicitcluster` kernel needs cluster dimensions, a `.blocksareclusters` grid counts clusters); `cuLaunchCooperativeKernel` and `cuLaunchKernelEx`'s cooperative attribute (the grid must be co-resident by the occupancy model, and one block while the functional model runs blocks one after another, see the device runtime below: `CUDA_ERROR_COOPERATIVE_LAUNCH_TOO_LARGE`), `cuLaunchKernelEx` with launch attributes |
| Occupancy (`occupancy.rs`) | `cuOccupancyMaxActiveBlocksPerMultiprocessor(WithFlags)`, `cuOccupancyMaxPotentialBlockSize(WithFlags)` (with the block-size-to-shared-memory callback), `cuOccupancyAvailableDynamicSMemPerBlock`, from the simulator's occupancy model (registers, threads, shared memory) |
| Library API (`library.rs`) | CUDA 12's context-independent `cuLibraryLoadData` / `LoadFromFile` / `Unload` / `GetKernel` / `GetModule` / `GetGlobal` / `GetKernelCount` / `EnumerateKernels`, `cuKernelGetFunction` / `GetAttribute` / `SetAttribute` / `GetName` / `GetLibrary` / `GetParamInfo`; a `CUkernel` launches directly; `cuLink*` with one PTX input |
| Graphs (`graph.rs`) | explicit graphs (kernel, memcpy, memset, host, empty, event record / wait nodes, dependencies, node and edge queries, clone), stream capture (`cuStreamBeginCapture` in the three modes, fork / join through events, `cuStreamIsCapturing`, `cuStreamGetCaptureInfo` v1-v3, the documented invalidation errors: synchronizing a capturing stream, unsafe calls in global mode, implicit legacy-stream dependencies, unjoined forks, isolation), `cuGraphInstantiate*`, `cuGraphLaunch` (nodes in a topological order on the stream) |
| Entry points (`proc_address.rs`) | `cuGetProcAddress(_v2)` finds every exported `cu*` function, choosing among `_v2` / `_v3` / ... by the requested CUDA version, with the documented symbol status |

Not implemented: CUDA arrays, textures and surfaces (`CU_MEMORYTYPE_ARRAY` copies return `CUDA_ERROR_NOT_SUPPORTED`),
the virtual memory management API (`cuMemCreate`, `cuMemMap`, ...), IPC, external memory / semaphores, graphics
interop, stream memory operations (`cuStreamWaitValue*`), launch-time thread block clusters, grid-wide
synchronization inside a cooperative kernel (the functional model runs blocks one after another), graph updates
(`cuGraphExec*SetParams`, `cuGraphExecUpdate`) and child graph nodes, linking several PTX inputs, and the CUDA
runtime's private export tables (`cuGetExportTable`). Managed and mapped host memory need the AGX backend.

## The AIR lowering

ZLUDA's emitter produces IR for AMDGPU. `air_lower.cpp`:

1. links the Metal helper library and inlines everything into the kernels
   (Metal has no calls; helpers become `alwaysinline`). A recursive PTX
   function first becomes a loop over a per-thread stack of frames
   (`ZLUDA_METAL_STACK_SIZE` bytes per thread and function, 16 KiB by
   default; an overflow traps);
2. runs SROA/InstCombine and `InferAddressSpaces` on the flat address space,
   then recovers pointer provenance from PTX's integer pointer arithmetic
   (`ptrtoint`/`add`/`inttoptr`, also through loop phis and compares) so that
   threadgroup and thread pointers never go through integers;
3. remaps address spaces to AIR (private 5 → thread 0, global/flat → device 1,
   constant/param 4 → constant 2, shared 3 → threadgroup 3);
4. builds the Metal entry points: CUDA parameters are packed in one constant
   buffer (`[[buffer(0)]]`, CUDA layout and alignment), thread/block indices
   come from `thread_position_in_threadgroup`, `threadgroup_position_in_grid`,
   `threads_per_threadgroup`, `threadgroups_per_grid`,
   `thread_index_in_simdgroup`; `extern .shared` becomes a `[[threadgroup(0)]]`
   argument; the `!air.kernel` argument metadata describes all of it;
5. lowers atomics (`air.atomic.{global,local}.*`, CAS loops for the rest),
   fences, barriers (`air.wg.barrier`), SIMD-group operations
   (`air.simd_shuffle`, `air.simd_ballot`) and math to `air.*` intrinsics;
6. adds `!air.version`, `!air.language_version`, `!air.compile_options` and the
   AIR module flags, and splits the module into one module per kernel.

Writable module-scope `__device__` variables have no Metal equivalent; they
are packed into a per-module device buffer whose address is appended to the
parameter buffer of the kernels that use them, and `cuModuleGetGlobal` returns
addresses inside that buffer. `__constant__` data becomes AIR constant memory.

Device pointers are the GPU addresses of shared-storage `MTLBuffer`s
(`gpuAddress`, Metal 3), made resident with `useResources`, so CUDA pointer
arithmetic and pointers stored in memory work unchanged.

## Building and testing (Linux, clang only)

Requirements: Rust, clang/LLVM 18 with development files (`llvm-18-dev`), and a
metal-cpp checkout (`METAL_CPP_DIR`, defaults to `../ext/metal-cpp` or a
sibling `../../metal-cpp`). `.cargo/config.toml` points
`ZLUDA_SYSTEM_LLVM_CONFIG` at `llvm-config-18`, which makes `llvm_zluda` link
the installed LLVM instead of building the ROCm LLVM submodule. This crate is a
separate cargo workspace so that the main ZLUDA workspace is unaffected.

```bash
cd zluda_metal
CC=clang CXX=clang++ cargo test
```

```bash
CC=clang CXX=clang++ tests/e2e/run.sh
```

The `ptx` crate's own tests are in the main workspace and link the HIP / ROCm
libraries. Without ROCm they build against the system LLVM and stand-in
libraries: one whose HIP calls all return `hipErrorNoDevice`, and empty ones for
the rest.

```bash
mkdir -p /tmp/hipstub && cd /tmp/hipstub
printf '#define F(n) int n() { return 100; }\nF(hipInit) F(hipMalloc) F(hipFree) F(hipMemcpyAsync) F(hipMemcpyWithStream) F(hipMemset) F(hipModuleLoadData) F(hipModuleUnload) F(hipModuleGetFunction) F(hipModuleLaunchKernel) F(hipStreamCreate) F(hipStreamSynchronize) F(hipGetDevicePropertiesR0600)\n' > stub.c
clang -shared -fPIC -o libamdhip64.so stub.c
for l in rocm_smi64 rocsparse hipfft MIOpen hipblaslt rocblas; do echo > e.c; clang -shared -fPIC -o lib$l.so e.c; done
```

```bash
ZLUDA_SYSTEM_LLVM_CONFIG=llvm-config-18 LIBRARY_PATH=/tmp/hipstub LD_LIBRARY_PATH=/tmp/hipstub CC=clang CXX=clang++ cargo test -p ptx
```

The parser and pass tests then pass. The `_cuda` and `_amdgpu` tests need a
GPU. The `_llvm` tests compare with LLVM IR printed by the ROCm LLVM on Windows
(attribute syntax, and an `llvm.amdgcn.s.dcache.inv` call ZLUDA emits on Windows
only), so they cannot match a Linux build. Of their 193 files, 148 match once
numbering, attribute lines and that call are left out. The other 45 differ
where this branch lowers an instruction differently: the exact helpers of
`ptx_parser/src/helper_table` (half and directed-rounding arithmetic, `cvt`,
the approximate functions, `bar.red`, video instructions, `bmsk`), `rem` by zero
and of `INT_MIN` by -1, the `sub.cc` borrow, and `ld.global.nc` as an
invariant load. Upstream's whole-module tests used three NVIDIA-compiled
vectorAdd modules; `CLAUDE.md` rules such PTX out, so `vector_add_hand.ptx` and
`debug_module_hand.ptx` (a `.target sm_80, debug` module with a local stack
frame, a `.param` call block, `.file` / `.loc` with `inlined_at` and the DWARF
`.section` forms of ISA 11.6.2) take their place, written by hand.

`run.sh` compiles `tests/e2e/kernels.cu` to PTX with
`clang -x cuda --cuda-device-only -nocudainc -nocudalib` (the tiny
`clang_cuda.h` prelude replaces the CUDA headers), builds the C host program
`test_main.c` with clang against `libcuda.so.1 → libzluda_metal.so`, and runs
it. On Linux the kernels run on the software Metal device in `linux_shim/`:
metal-cpp is compiled unmodified, its `objc_msgSend` calls go through the
shim's dispatcher, and the device JIT-compiles the AIR found in the metallib
with LLVM ORC. That executor interprets the `!air.kernel` metadata and the
`air.*` intrinsics independently of the producer, with threadgroup barriers
and 32-wide SIMD groups backed by real threads, so it checks the generated AIR
rather than just echoing it.

The suite covers element-wise kernels, grid-stride loops, static and dynamic
shared memory with barriers, warp shuffles/ballots, 2D/3D grids and blocks,
global atomics (including CAS loops and float add), `.func` calls with private
arrays, by-value struct parameters, integer/float math, pointer loops over
shared memory, device globals and constant tables, plus driver API basics
(memset, DtoD, address ranges, streams, events). `tests/driver/test_driver.py` is the driver API conformance
suite (see [The CUDA driver API](#the-cuda-driver-api)).

Useful tools:

```bash
target/debug/ptx2metallib kernels.ptx -o kernels.metallib --emit-air air/ --emit-ll ll/
```

* `ZLUDA_METAL_DUMP_DIR=dir` dumps every loaded module's PTX, AIR and metallib.
* `ZLUDA_METAL_LOG=1` prints detailed errors (also available through the
  `zludaMetalGetLastError` export).

On macOS, `build.rs` compiles the same `metal_backend.cpp` against Metal.framework
(no shim) — set `ZLUDA_SYSTEM_LLVM_CONFIG` to an LLVM 18 `llvm-config`.

## The AGX backend (Apple GPU machine code, simulated)

`ZLUDA_METAL_BACKEND=agx` runs every kernel as AGX machine code instead of on the
software Metal device:

```
PTX ──ZLUDA──▶ portable AIR (.metallib) ──llvm-air2agx──▶ AGX code + .agx.kernels ──▶ AGX Performance Simulator
```

* `src/agx.rs` compiles each module's `.metallib` with the LLVM fork's `llvm-air2agx`
  (`ZLUDA_AGX_AIR2AGX`, `-mcpu=agx-g14c`, `ZLUDA_AGX_FLAGS`, default `-agx-uniform-constants`, plus `-mattr=+canonical-nan` in the strict floating point mode), fills
  the launch's uniforms from the `.agx.kernels` record (buffer table, threadgroups per grid, global
  data buffer, extensions 4 / 6 / 7 / 8 / 9, clusters) and runs it on the AGX Performance
  Simulator's functional model (`agx_sim`, linked in). Device memory is below 4 GiB, so
  `.address_size 32` modules work too. With `ZLUDA_AGX_CACHE` set to a directory, compiled
  objects are kept there and reused for an identical metallib, CPU, flags and `llvm-air2agx`
  binary (its path, size and modification time). An entry holds the metallib and key in full and
  is compared on every hit. Repeated test runs skip recompiling: tex-mip and fabric went from 85 s
  to 4 s.
* Portable AIR (`air_lower.cpp`, `portable_air`): doubles and directed-rounding constrained
  intrinsics are kept for the fork's `air-emulate-f64`; a dataflow over ZLUDA's mode-register writes
  gives each operation its PTX rounding and denormal mode (`!agx.keep-denormals` for IEEE binary32
  operations, which the AGX ALU otherwise flushes). Helpers can request IEEE binary32 operations with
  `__zluda_ieee_*_f32`.
* Metal AIR (non-portable) has no `double`: `air_lower.cpp` (softF64) rewrites a kernel's binary64
  operations, after inlining, into integer helpers on the bit patterns (`ptx/lib/metal_impl/softf64.inc`
  and `fop_64`), correctly rounded in each operation's mode (the same mode-register dataflow).
* Instructions outside ZLUDA's grammar are lowered by `ptx_parser/src/helpers.rs` and
  `helper_table/` (one module per family: video, misc, cvt, float, matrix, tensor, memory) to calls of
  helpers in `ptx/lib/metal_impl/*.inc`, written from PTX-formalization's Sail model.
* `ZLUDA_COMPILE_TIMES=1` prints the time of each compilation phase (PTX parse, translation, each step of
  `air_lower.cpp`). The helper library is read lazily and only the helpers a module calls are linked.
* `ZLUDA_AGX_STATS=FILE` appends each launch's dynamic instructions and the simulator's predicted time
  (dispatch model, M2 Max, CUDA-runtime launch profile) as JSON lines.

### cuBLAS (`src/blas.rs`)

The library also exports cuBLAS's entry points (an application linked with cuBLAS uses it through a
`libcublas.so.12` link to `libzluda_metal.so`), on the AGX backend. Its device code is written in MLIR's GPU
dialect (`blas/gen_kernels.py`) and compiled by the LLVM fork's MLIR, GPU -> AIR -> AGX object
(`mlir/build.sh`, shared by every library: `convert-gpu-to-air`, `gpu-module-to-binary` with
`#air.target<chip = "agx-g14c">`); build.rs runs it when `mlir-opt` exists (`ZLUDA_MLIR_OPT`, or
`../../llvm-project/build/bin/mlir-opt`, a build with `-DLLVM_ENABLE_PROJECTS=mlir`) and otherwise uses the
checked-in `blas/zluda_blas.agx.o`.

* handle, stream, pointer mode (host and device scalars), math mode, atomics mode, SM count target, workspace,
  `GetProperty`, `GetCudartVersion`; `Set/GetVector`, `Set/GetMatrix` and their `Async` forms (synchronous)
* level 1: S / D `axpy scal copy swap dot nrm2 asum amax amin rot rotg rotm rotmg`; C / Z `axpy scal
  (Cs/Zd)scal copy swap dotu dotc (Sc/Dz)nrm2 (Sc/Dz)asum (Cs/Zd)rot`, C / Z `rot rotg` (complex sine), `I(c/z)amax I(c/z)amin` (|re| + |im|)
* level 2: S / D `gemv gemvStridedBatched gemvBatched gbmv symv sbmv spmv ger syr syr2 spr spr2 trmv tbmv tpmv trsv tbsv
  tpsv`; C / Z `gemv gemvStridedBatched gemvBatched gbmv hemv symv hbmv hpmv geru gerc her her2 hpr hpr2 syr syr2 trmv tbmv
  tpmv trsv tbsv tpsv`
* level 3: S / D `gemm gemmStridedBatched gemmBatched symm syrk syr2k syrkx trmm trsm trsmBatched geam dgmm`; C / Z
  `gemm gemm3m gemmStridedBatched gemmBatched hemm symm herk syrk her2k syr2k herkx syrkx trmm trsm trsmBatched
  geam dgmm`; `Hgemm`, `HgemmStridedBatched`, `GemmEx`, `GemmStridedBatchedEx`,
  `GemmBatchedEx` for f16 / bf16 data (float accumulation, output in the data type or f32), f32 and f64
* the `_64` entry points of all of these (dimensions beyond int32: `CUBLAS_STATUS_NOT_SUPPORTED`)
* S / D `getrfBatched getrsBatched getriBatched matinvBatched geqrfBatched` (on cuSOLVER's code, `src/solver.rs`)
* not implemented (not exported): `gelsBatched` and the complex batched LU / QR;
  matrices beyond 2^31 elements

Argument checks follow cuBLAS's documented rules (`CUBLAS_STATUS_INVALID_VALUE` for bad enums, negative
dimensions, short leading dimensions, zero increments, in-place geam other than C = A / B). How the routines map
onto the kernels:

* GEMMs with a float or half C (`Sgemm`, `Hgemm`, f16 / bf16 `GemmEx`) run on AGX's SIMD-group matrix multiply
  (`air.simdgroup_matrix_*`: one SIMD group per 16 x 16 or, when that still gives 256 of them, 32 x 32 tile of an
  f32 C, k in steps of 8, two at a time for 16 x 16 tiles: both steps' chunks are loaded before the first product,
  so their memory waits overlap; alpha and beta as products with alpha I / beta I). Shapes the tiles do not divide
  and an f16 / bf16 C run on the kernel's epilogue form, in one launch without copies: 8 x 8 chunks of op(A) and
  op(B) across the matrices' edges are gathered with bounds checks (zeros beyond), and the tile goes through
  threadgroup memory to C (bounds checked, beta C added and converted there). Every shape from 16 x 16 x 8 up uses
  the matrix hardware; smaller ones and doubles use a register-tiled kernel (4 x 4, f64 2 x 2 per thread).
  `ZLUDA_BLAS_NO_MMA=1` forces it, `ZLUDA_BLAS_MMA_TILE=16 / 32` the tile.
  A GEMM of few tiles (under 64 of 16 x 16) with a long k (a multiple of 8, 24 steps or more) and an f32 C is
  split along k: up to 16 parts in one batched launch into scratch, then their sum (`ksum_f32`); each tile's steps
  wait on memory one after another, so few tiles leave the GPU idle (simulated, 16 x 16 x 1024: 55 us in one
  launch, 11 us split). `ZLUDA_BLAS_SPLIT_K=0` turns it off.
* `gemmBatched` / `GemmBatchedEx` read the device arrays of matrix addresses in the kernels (one launch).
* gemv: 32 rows (a SIMD group's lanes) x 32 (f64: 16) column groups per block with the partial sums added in
  threadgroup memory, or, for row-contiguous op(A) / few rows, a SIMD group per row; batched over grid y.
* dot / nrm2 / asum / amax / amin are single launches: blocks of 256 threads write partials and the last block to
  finish (an atomic count) combines them in block order (deterministic).
* symmetric / triangular / banded / packed matrices are expanded by one elementwise kernel (`geam`, which also
  serves geam, dgmm and triangle-masked copies) to dense copies for gemv / gemm: symv, sbmv, spmv, gbmv, trmv,
  tbmv, tpmv, symm, trmm; packed rank updates (spr, spr2, hpr, hpr2) update a dense copy and write the triangle
  back packed (the kernel's packed output); syrk / syr2k / syrkx are GEMMs into a workspace W, then the triangle of W + beta C written in place.
* trsv / tbsv / tpsv / trsm: systems of at most 32 unknowns (the blocked factorizations' trsm) are solved in
  registers, a SIMD group per right-hand side (trsm: B's columns, or rows on the right): lane l loads its unknown
  and its row of the triangle at once, then 32 unrolled steps, each solved unknown broadcast by a shuffle. Longer
  systems take a workgroup per right-hand side (`trsvb`): blocks of 32 solved that way by the SIMD group owning
  them, into threadgroup memory, while the other threads load their rows of the block; then each thread updates
  its unknowns after the block (one barrier a block). Both are blocked on the host: diagonal blocks by `trsvb`, the
  rest updated by a gemv (trsv) or GEMM (trsm) after each, so the triangle is read by every core, not one
  workgroup's (blocks of 256; trsm with 32 or more right-hand sides 128 up to 256 unknowns, else 64). Simulated:
  strsv 1000 138 us (was 6130 us, a SIMD group stepping through every unknown), strsm 256 x 256 80 us (was 108,
  blocks of 32), 512 x 512 205 us (was 261).
* complex data is the real type's memory interleaved; products are real fmas with per-operand conjugation. The
  complex level 2 / 3 routines are built as the real ones on a complex form of the elementwise kernel (`cgeam`:
  also Hermitian expansion, the mirrored triangle conjugated and the diagonal taken as real, and herk's real
  diagonal), the complex GEMM / GEMV and, for trsv / trsm, a solve kernel for diagonal blocks of 32 (`ctrsv`: as
  trsv32, a SIMD group per right-hand side, rows in registers, unknowns broadcast by shuffles) with GEMM / GEMV
  updates of the rest. Hermitian rank updates write the diagonal's
  imaginary part as 0 (reference BLAS).

Predicted times (`ZLUDA_AGX_STATS`, `tests/blas/bench_blas.py`, the simulated M2 Max):

| Call | before | now |
| --- | --- | --- |
| Sgemm 256^3 / 512^3 / 1024^3 | 17.3 / 46.2 / 238.9 us | 17.3 / 46.1 / 238.3 us |
| Sgemm 250^3 / 500^3 / 1000^3 | 118.4 / 226.0 / (not simulated) us | 32.5 / 76.1 / 319.9 us |
| Sgemm 255 x 257 x 129 | 62.6 us | 25.1 us |
| Hgemm 256^3 / 512^3 | 122.8 / 241.2 us | 21.9 / 53.1 us |
| Dgemm 128^3 | 2197.9 us | 410.2 us |
| Sgemv 1000 x 1000 (N / T) | 321.6 / 101.6 us | 16.2 / 13.6 us |
| Dgemv 1000 x 1000 | 1198.6 us | 75.6 us |
| Sdot / Snrm2 / Isamax 1e6 | 89.1 / 52.5 / 56.1 us | 27.3 / 15.6 / 16.5 us |

Double precision is emulated (AIR's portable passes). `tests/blas/test_blas.py` checks every routine against
numpy (transposes, leading dimensions, negative increments, batches, both pointer modes, structured storage,
argument errors). The kernels' object is 376 KB (49 kernels; the f64 ones are most of it: emulated doubles); it
loads in 0.3 ms (kernels' code is copied out when first used).

### The other CUDA libraries

Like cuBLAS, these are exported from `libzluda_metal.so` and serve applications linked with NVIDIA's libraries
through links named after them: `libcublasLt.so.12`, `libcufft.so.11`, `libcurand.so.10`, `libcusparse.so.12`,
`libcusolver.so.11`, `libnvidia-ml.so.1`. They are written from the libraries' documented APIs and published
algorithms (no NVIDIA header or binary is used), and run on the AGX backend (`ZLUDA_METAL_BACKEND=agx`). Device
code is MLIR GPU dialect written by each library's `gen_kernels.py` (on `mlir/mlirgen.py`, a small SSA emitter)
and built like cuBLAS's (`mlir/build.sh`; checked-in objects `{fft,rand,sparse,solver}/zluda_*.agx.o` when there
is no `mlir-opt`; `build.rs` compiles a library again only when its generated MLIR or `mlir-opt` changed). Calls
are synchronous: each first waits for the work already submitted to the context's streams (a busy stream queues
copies and kernels), so it sees them in stream order (`tests/libs/test_stream_order.py`); streams are recorded.
Calls are not captured into graphs: one that works on device data during a stream capture of the calling thread
(or a global one) returns the library's `NOT_SUPPORTED` status (cuRAND: `LAUNCH_FAILURE`) and invalidates the
capture; handle, plan and descriptor calls still work.
`ZLUDA_LIB_TRACE=1` prints why a call failed.

* **cuBLASLt** (`src/blaslt.rs`): `cublasLtMatmul` with its descriptors, layouts, preferences and
  `MatmulAlgoGetHeuristic` (one algorithm), on cuBLAS's GemmEx kernels: f32, f64, f16 and bf16 (f16 / bf16 or f32
  output), column- and row-major layouts in any mix (each case is one column-major GEMM), strided batches with
  broadcast operands, host or device scalars, and the `DEFAULT`, `RELU`, `BIAS`, `RELU_BIAS`, `GELU`, `GELU_BIAS`
  epilogues (one kernel over D after the GEMM, `lt_epi_*`; C is copied into D by the same kernel). Not supported: auxiliary-output and gradient epilogues,
  the tiled int8 orders, FP8.
* **cuFFT** (`src/fft.rs`, `fft/gen_kernels.py`): plans `Plan1d/2d/3d/Many`, `MakePlan*` (and `Many64`),
  `Estimate*`, `GetSize*`, work areas; `ExecC2C/Z2Z/R2C/D2Z/C2R/Z2D` in place or out of place, batched, advanced
  layouts (`inembed` / `onembed`, strides, distances). Each axis is a chain of Stockham autosort passes of radix 16,
  8, 4, 2, 3, 5, 7, 11 or 13 (a thread per butterfly, twiddles from a table computed in f64 on the host, exact at
  quarter turns; power-of-two radices up to 16 for f32 passes over the whole GPU, 8 in threadgroup memory, 2 for
  f64, whose emulated butterflies cost more than the passes they save; `ZLUDA_FFT_MAX_RADIX` overrides); other
  prime factors use Bluestein's algorithm (a chirp-z convolution by a power-of-two FFT).
  A contiguous axis of at most 2048 points (f64: 1024) runs all its passes in one launch, a workgroup per
  transform in threadgroup memory (`ZLUDA_FFT_NO_SMEM=1`: pass by pass); so does a strided one of up to 128
  transforms, or of more as 2 to 16 neighbouring transforms per workgroup (each row read and written as one run,
  at least 32 workgroups; `ZLUDA_FFT_SMEM_G` caps the count); f64 up to 2048 points in place there
  (decimation in frequency, one buffer, the digit reversal undone by a host table as the result is stored).
  For f32 beyond 2048 the in-place kernel lost to the passes over the whole GPU, so they stay. Longer axes (n = n1
  n2, both within threadgroup memory) of plans of at most 16384 elements run as four steps: the n1-point transforms
  with stride n2, a twiddle-and-transpose kernel, the n2-point transforms with stride n1, which leaves the result in
  natural order (z2z 4096: 134 us in twelve radix-2 passes, 93 us in three launches; c2c 4096 32.5 -> 25.3 us,
  16384 42.9 -> 28.1 us; z2z 4096 x 4, at the limit, 136.2 -> 115.6 us). With more transforms the passes fill the GPU and win (c2c 4096 x 16: 31.5 against 42.6
  us). `ZLUDA_FFT_FOUR=0` / `1` turns it off / on for every length that splits. Contiguous C2C data is read and written
  in place by the first and last pass (no copies); other layouts gather into and scatter out of a work buffer.
  The inverse is conj(F(conj x)) and is unnormalized, as in cuFFT. Real transforms of an even last length n
  transform the reals in pairs as n / 2 complex values and split the result into the n / 2 + 1 outputs (C2R: the
  reverse; imaginary parts of the DC and Nyquist bins are ignored), reading and writing contiguous user data
  directly (`ZLUDA_FFT_NO_HALF=1`: as below); odd lengths gather to complex, transform and scatter the half.
* **cuRAND** host API (`src/rand.rs`, `rand/gen_kernels.py`): generators (device and host), seeds, offsets,
  orderings, `Generate`, `GenerateLongLong`, uniform, normal, log-normal (f32 / f64) and Poisson. Every
  pseudo-random type is our own Philox4x32-10 stream (counter-based, so offsets skip exactly; the streams are
  not NVIDIA's, so values differ from cuRAND's); normals by Box-Muller, Poisson by inversion (lambda < 12: a
  binary search of the CDF, tabulated on the host) or PTRS, in f32 (lambda as two f32 words; the acceptance test
  in a form without cancellation), each element's loop ending when it has its value. Quasi-random: Sobol 32 / 64 and their scrambled forms, up to 20000 dimensions, with direction numbers
  from our own primitive polynomials and initial values; normals from Sobol points by the inverse normal CDF
  (f32: Wichura's AS 241 PPND7 rational approximations; f64: Newton's method on erfc).
  Sobol 32 points come a SIMD group at a time: the group's first point from its Gray code's bits (one direction
  number per lane, an XOR reduction), the others by the Gray code's one-bit steps (an XOR scan over the lanes).
* **cuSPARSE** generic API (`src/sparse.rs`, `sparse/gen_kernels.py`): `SpMV`, `SpMM`, `Axpby`, `Gather`,
  `Scatter`, `SpVV`, `SparseToDense`, `DenseToSparse` (CSR), `Xcoo2csr`, `Xcsr2coo`, `Csr2cscEx2`, and the
  descriptors (CSR, CSC, COO; 32 / 64-bit indices; zero- or one-based; s / d / c / z values; const forms).
  Products run on CSR (a SIMD group per row for SpMV); other formats and transposes are converted on the device
  by a counting sort in four launches: atomic counts straight from the source indices, a scan by SIMD-group
  shuffles that leaves each row's start where the fill's cursor for it lies (so the cursors end as the offsets),
  a fill (a thread per entry; compressed sources find the entry's row by binary search) and a per-row sort, which
  keeps every result the same bits from call to call.
* **cuSOLVER** dense (`src/solver.rs`): S / D `getrf getrs potrf potrs potrfBatched potrsBatched geqrf orgqr ormqr
  syevd gesvd`, the 64-bit `cusolverDnX` forms of getrf, getrs, potrf, potrs, geqrf and syevd, and their
  `bufferSize` queries, and cuBLAS's `getrfBatched getrsBatched getriBatched matinvBatched geqrfBatched` on
  them. LU, Cholesky and QR are blocked right-looking factorizations (32-column panels): each panel is one launch
  of our own kernels (`solver/gen_kernels.py`): LU with partial pivoting and QR with a thread per row of the panel
  holding the row in registers (as many rows as the kernel's registers allow a workgroup; taller LU panels in
  device memory, taller QR panels column by column), Cholesky's 32 x 32 diagonal block by one SIMD group; then the row swaps outside the panel (by
  the LU panel kernel itself up to n = 1024: each moved row gathers its new contents, 32 columns at a time) and
  cuBLAS's trsm and gemm / syrk on the trailing matrix. The register kernels keep column j at register 0 (the
  row's registers rotate each column), and the QR kernel sums its 32 column products with one transposing
  reduction (31 shuffles) and builds T as it goes (f32). The LU kernel never moves a row: each thread keeps its
  row and its position after the swaps and stores the row there at the end; a panel of one SIMD group takes the
  pivot row by shuffles, a taller one with one barrier per column (each group's candidate row into threadgroup
  memory) (getrf 64: 96 -> 70 us, 192: 342 -> 285 us). The Cholesky block kernel has no branch and no masks
  per column: rows above the diagonal and a failed column broadcast 0, so the update is an fma per entry (a 32 x 32
  block 18.1 -> 14.7 us). QR applies its panel blocked, as LAPACK's dlarft / dlarfb
  (V and T from the panel kernel, three gemms). `ZLUDA_SOLVER_HOST_PANELS=1`: the panels column by column on
  cuBLAS's level-1/2 kernels instead.
  orgqr / ormqr apply the reflectors 32 at a time in compact WY form (dorgqr / dormqr; orgqr applies them to the
  identity). Eight blocks are prepared together: their V in one launch, every VᵀV in one batched gemm (T on the
  host from it), Y = V op(T) in another; then two gemms per block (C -= Y (Vᵀ C)). syevd and gesvd (m >= n) run one-sided Jacobi
  on the device: sweeps of round-robin rounds of rotations on disjoint column pairs until a sweep rotates nothing.
  A small matrix (B and V within 31 KiB) does every sweep in one launch from threadgroup memory; larger ones take
  round-robin rounds of 8-column blocks (16 beyond 256 columns), a workgroup per block pair (`ZLUDA_SOLVER_JB` sets
  the block width); a matrix of 4096 rows or more, a workgroup per column pair. A SIMD group keeps both columns of a
  rotation in registers when they fit 4 rows per lane, or 8 for columns of 129 to 256 rows (`jblock8`; syevd 160: a
  sweep 908 -> 593 us); in threadgroup memory 1 row per lane, or 2 for 33 to 64 rows (`jsmall2`; syevd 40: 536 ->
  452 us). The wider variants are used where their registers still allow a SIMD group per pair
  (`ZLUDA_SOLVER_JRU=0` turns them off); they have no path for longer columns, which keeps jsmall2 at 62 registers
  and a SIMD group for each of 24 pairs (syevd 48: 604 -> 468 us). Tried and dropped: 4 rows per lane for 65 to 128
  rows (gesvd 48's 96 rows: 88 registers, 576 threads, 890 us against jsmall's 685); the column norms kept in
  threadgroup memory and updated by the rotations (LAPACK gesvj's a - t g, b + t g; a reduction a pair instead of
  three, the same sweeps), whose loads, stores and registers cost more than the reductions (syevd 40: 326 -> 390 us).
  In f32 a rotation's divisions and square roots are the hardware's reciprocal and rsqrt (arcp / afn), and the round-robin slots a compare instead of a remainder (jsmall2 at
  syevd 40: 404 -> 329 us; eigenvalue, residual and orthogonality errors no larger at n = 40 to 100); the
  initialization and the column dot products take a SIMD group a column (jinit 19.7 -> 5.1 us). syevd
  works on A + sI, s the largest column sum of |A| (positive semidefinite, so ±λ do not mix), and takes the
  eigenvalues as the Rayleigh quotients vᵀAv; gesvd's U is the normalized columns, completed to an orthonormal basis
  on the host for job A or (numerically) zero singular values. A gesvd of m >= 2n (except U over A, job O)
  factors A = QR first, rotates R's n-row columns and takes U = Q U_R by ormqr (gesvd 48, 96 x 48: 702 -> 599 us,
  residual and orthogonality errors a little lower; `ZLUDA_SOLVER_GESVD_QR=0` turns it off). Not
  implemented: complex types, `sytrf`, `gesvdj`, `syevj`, the 64-bit `Xgesvd`.
* **NVML** (`src/nvml.rs`): init / shutdown, device count and handles (by index, UUID, PCI bus id), name, UUID,
  memory (total and in use, as `cuMemGetInfo` counts it), compute capability, clocks, PCI info, process lists
  (empty); temperature, power, fans and utilization answer `NVML_ERROR_NOT_SUPPORTED`.

Tests (numpy / scipy references, on the AGX backend): `tests/{blaslt,fft,rand,sparse,solver,nvml}/test_*.py
--lib target/debug/libzluda_metal.so`. `tests/libs/bench_libs.py --lib target/release/libzluda_metal.so [-k
NAME]` adds up the simulator's predicted time of every launch of a call (`ZLUDA_AGX_STATS`) and names the
slowest kernels; each case runs in its own process. What the simulator charges a small launch (`AGX_DEBUG_TIME=1`
prints it): ~3 us fixed (2.3 us launch, 0.7 us when it stores), about 104 ns per distinct 64-byte line of code
executed, and the core time; compute is max(core, fetch) + 0.3 min(core, fetch), so unrolled straight-line code
costs where the cores are idle (trsv32 had core 2.1 us, fetch 4.1 us; with its row scaled at load time, branch-free
loads and a shuffle and an fma a step, a launch went 7.7 -> 5.9 us). `AGX_ISSUE_PROFILE=1
AGX_ISSUE_PROFILE_SKIP=1` lists one SIMD group's issue time by instruction. A panel of one SIMD group runs its own
kernels (`getf2r1`, `geqr2r1`: no threadgroup memory, no barriers; geqrf 32 39.4 -> 27.4 us, getrf 32 21.3 -> 20.0
us): the same path as a branch on the group count inside the shared kernel, a branch yielding 32 or more values
in a loop that already carries 64, made the QR panel slower (39 -> 74 us). Tried and dropped: Cholesky's trsm in the diagonal block's launch (every workgroup
factoring the block, 8 rows solved at once: 25.5 us against 14.7 + 7.7 for the two launches).

### Device runtime (`src/device_rt.rs`, `ptx/lib/metal_impl/devrt.inc`)

What CUDA's device runtime provides to kernels, with its host-side semantics. The device side keeps its state in
buffers the host owns, found through module variables (`__zluda_devrt_printf`, `__zluda_devrt_heap`,
`__zluda_devrt_clock`) that the launch fills; state is per context.

* **printf** (`vprintf`, as clang lowers device `printf`): the device parses the format, copies the arguments (one
  8-byte slot each; `%s` strings by value, at most 4096 bytes) into a circular FIFO, and the host formats each record
  with the C library's `snprintf`, spec by spec, so `%d %i %u %x %X %o %c %s %p %f %e %g %a`, flags, width,
  precision, `*`, `h hh l ll z j t` and `%%` behave as C's (at most 32 arguments, as CUDA). Output goes to the
  process's C `stdout` at CUDA's flush points: the start of the next launch, `cuCtxSynchronize` /
  `cuStreamSynchronize` / `cuEventSynchronize`, the blocking `cuMemcpy*`, `cuModuleLoad*` / `cuModuleUnload`,
  `cuCtxDestroy` / `cuDevicePrimaryCtxReset`. Records print in the order the threads wrote them. The FIFO is
  `CU_LIMIT_PRINTF_FIFO_SIZE` bytes (1 MiB by default; changing it prints the pending output and replaces the FIFO);
  a launch that prints more loses its oldest output (16 bytes per record plus 8 per argument). `printf` returns the
  number of arguments, -1 for a null format, -2 when the record does not fit.
* **malloc / free** (PTX `call malloc` / `call free`): a lock-free size-class allocator in a heap of
  `CU_LIMIT_MALLOC_HEAP_SIZE` bytes (8 MiB by default), allocated at the first launch of a kernel that uses it and kept
  for the context's life, so blocks stay valid across launches until freed. Pointers are 16-byte aligned; freed blocks
  are reused by allocations of the same class (four classes per power of two, at most 25% padding); blocks are not
  split or coalesced. An exhausted heap returns NULL. The size cannot change once the heap exists
  (`CUDA_ERROR_INVALID_VALUE`).
* **Clocks**: one cycle counter per launch: each SIMD group's read advances it by 25 cycles (the lanes of a group read
  one value), `nanosleep.u32 t` by `t` ns at the reported 1.398 GHz (capped at 1 ms, PTX's bound), and between
  launches it moves on by the simulator's instruction count of each launch spread over the 8 reported
  multiprocessors. So `%clock` / `%clock64` are monotonic within and across launches and `%globaltimer` is
  nanoseconds since the Unix epoch (the launch's start, then the counter's cycles at the clock rate), monotonic too.
  Values model time only that coarsely: the functional model has no time of its own.
* **Special registers**: `%laneid`, `%lanemask_*`, `%warpid` (< `%nwarpid`, the CTA's warps), `%smid` (the CTA's
  linear index modulo `%nsmid` = 8), `%warpsize` as PTX defines them. Dynamic shared memory is 16-byte aligned.
* **Limits** (`cuCtxSetLimit` / `cuCtxGetLimit`): the printf FIFO and heap as above; `CU_LIMIT_STACK_SIZE` (1 KiB),
  the device-runtime sync depth / pending launches and the L2 limits are recorded and reported but change nothing
  (a kernel whose local memory overflows its stack faults with `CUDA_ERROR_HARDWARE_STACK_ERROR`); other limits are
  `CUDA_ERROR_UNSUPPORTED_LIMIT`.
* **Cooperative launches** (`cuLaunchCooperativeKernel`): the AGX functional model runs a dispatch's workgroups one
  after the other, each to its end, and a threadgroup's SIMD groups each to its next barrier: a grid-wide barrier
  (every block waiting for every other) can only complete when the grid is one block, so larger cooperative grids
  fail with `CUDA_ERROR_COOPERATIVE_LAUNCH_TOO_LARGE` (720), as CUDA fails a grid that cannot be co-resident.
  The same scheduling makes cross-block message passing work when the producer block has the lower index (blocks run
  in order) and hang (`CUDA_ERROR_LAUNCH_TIMEOUT`, sticky) the other way round, and any spin-wait on another SIMD group
  of the same block that is not separated by a barrier hang too; CUDA (independent thread scheduling) completes both
  when the blocks are co-resident. Supporting them needs a preemptive scheduler in the functional model (run every
  workgroup of a cooperative launch, switching groups after a step budget).
* Memory ordering: `membar` / `fence` / `__threadfence` and atomics are sequentially consistent in the functional
  model (one SIMD group runs at a time).
* Not reproduced: out-of-bounds shared memory accesses are dropped (loads read 0) by the functional model, as by the
  hardware it models, so the kernel completes where CUDA reports `CUDA_ERROR_ILLEGAL_ADDRESS`.

`tests/device/test_device.py` checks all of it (`kernels.cu`, compiled by clang alone to `kernels.ptx`; `--regen`).

### Floating point modes (`ZLUDA_FP_MODE`)

| Mode | Behavior |
| --- | --- |
| `fast` (default) | Results within a few ulp of PTX's. The `.approx` transcendentals (`sin`, `cos`, `ex2`, `rsqrt` and the half forms of `ex2` / `tanh`) are the hardware's approximations, `tanh.approx` a short float evaluation (about 2 ulp of the true tanh), NaN results keep the hardware's bit patterns. Denormals are IEEE (as CUDA's default `-ftz=false`); `div`, `sqrt` (correctly rounded), directed roundings and double precision (software) are exact. |
| `fast-ftz` | `fast` with binary32 denormal operands and results flushed to zero, as `-ftz=true` / `--use_fast_math`: the hardware's own arithmetic. |
| `strict` | Bit for bit the formal model: IEEE binary32 with denormals (`!agx.keep-denormals`), the model's transcendentals (`sin`, `cos`, `ex2`, `lg2`, `tanh` correctly rounded, `rsqrt` as two roundings, `sqrt.approx` correctly rounded), canonical NaN (`-mattr=+canonical-nan`). |

In strict mode the binary32 `tanh`, `sin` / `cos` (|x| < 200), `ex2` and `lg2` are evaluated in float-float
arithmetic (`float.inc` `f_exp_pm`, `f_sincos_fast`, `f_exp2_all`, `f_lg2_fast`). `sin` / `cos` / `lg2` return it when
both ends of the result's error interval round alike, otherwise take the exact path; `tanh` and `ex2` always round it,
with a 64-slot table of the 23 operands each where that rounding differs from the model (found exhaustively); their operations never see a subnormal and are
emitted without `!agx.keep-denormals` (`__zluda_nd_*`). `tests/stress/exhaustive/fastpath.cpp` checks each fast path
against the exact path, and `ex2` / `lg2` / `rsqrt` against binary128 references of the model, for all 2^32 operands.
`air_lower.cpp` also leaves `!agx.keep-denormals` off binary32 operations that provably cannot meet a subnormal
(`FRangeAnalysis`: magnitude bounds and granularity from constants and integer or half conversions;
`ZLUDA_AGX_NO_FRANGE=1` tags them all).

Division and square root are not relaxed in any mode: a reciprocal-based division is wrong by far more
than a few ulp for divisors beyond 2^126 (as CUDA's `__fdividef`). Note that the model's own `.approx`
definitions are not the exact functions (its `tanh.approx` is 13 ulp from tanh near 0.013), so `fast`
results can be closer to the true function than `strict` ones. `ptxconf.py --fp-mode fast` checks with
a ulp tolerance (`--ulp`, flushed denormals and NaN bit patterns accepted): `APPROX` for float typed
expects, `APPROX?` for float bits in integer typed ones; differences of the `.approx` instructions
beyond the tolerance are expected there (PTX only bounds their error, e.g. 2^-11 relative for tanh).

Tests and tools (no NVIDIA or Apple tool anywhere: PTX is hand written or from clang's NVPTX target):

| Tool | What |
| --- | --- |
| `tests/airsuite/run.py` | the AIR pipeline suite on the Metal backend: ~750 hand-written and generated PTX programs (`gen.py`: every instruction variant against `refmodel.py`, the ISA's semantics in Python), each run on the software Metal device and its AIR verified and checked structurally; see `tests/airsuite/README.md` |
| `tests/device/test_device.py` | device runtime: printf, malloc / free, clocks, limits, special registers, cooperative launches |
| `tests/ptxconf/ptxconf.py` | PTX-formalization's harness programs (`.buffer`/`.launch`/`.expect`, `.tensormap`), every `.expect` checked bit for bit; `triage.py` ranks blockers |
| `tests/stress/gen.sh OUT` | a large generated suite (the formalization's ISA generators with new seeds, 512 cases per launch, ~880 programs, with `stress/gen/gen_sincos.py` and `gen_transc.py`: `sin` / `cos` / `ex2` / `lg2` / `rsqrt` / `sqrt` / `rcp` `.approx` against the model, where the hardware's approximations differ); `stress/gen/gen_tanh.py` adds exact `tanh.approx` cases |
| `tests/stress/exhaustive/fastpath.cpp` | the helper library's binary32 fast paths against its exact paths and the model, for every operand, on the host |
| `tests/alive/opt_check.py` | alive2 (`alive-tv --fp-uf`, the fork in `../../alive2`) proves that each kernel's AGX IR at -O3 refines -O0; `--per-pass` checks every pass that changes a kernel on its own (run one file per process, since a run over all 597 conformance files takes about 11 hours on 4 cores). The last per-pass run checked 15710 pass applications and found 0 incorrect: 10491 correct, 243 correct-bounded (loops unrolled), 1717 unknown (60 s solver timeout), 3259 error (alive2 cannot translate the IR, mostly passes it sees no change in). 62 files hit a 30-minute per-file cap and `tex-mip` a pipeline timeout. The three incorrect results it found were gaps in the fork's GPU model, now fixed: stores to a write-only, kernel-private threadgroup variable (`dynshared`), and the alignment of dynamic threadgroup memory (`extern_shared`, `extern_shared_call`) |
| `tests/bench/bench.py`, `cuda_bench.py` | predicted time of the conformance corpus, and of the LLVM fork's agx-bench CUDA kernels at realistic sizes (outputs hashed against `bench_ref.json`) |

```bash
ZLUDA_AGX_AIR2AGX=../../llvm-project/build/bin/llvm-air2agx \
    python3 tests/ptxconf/ptxconf.py --backend agx ../../PTX-formalization/tests ../../PTX-formalization/tests/zluda
```

## Limitations / status

* **Not yet validated on Apple hardware.** Everything above is tested on Linux
  through the shim. The AIR follows the conventions observable in Metal
  bitcode, but Apple's AIR reader may require an older bitcode flavour (Metal
  toolchains historically consumed typed-pointer, LLVM-5-era bitcode, as the
  open-source Metal.jl project handles with a bitcode downgrader), and the
  `.metallib` header/tag values come from public reverse-engineering notes.
  Expect that loading on a real device needs adjustments in `metallib.cpp`
  and possibly a downgrade step after `air_lower.cpp`.
* No fp64 (Metal has none): such kernels are rejected with a clear error.
* Textures/surfaces, cooperative groups beyond warps and one-block grids, tensor core
  (`mma`, `ldmatrix`) instructions and cubin/fatbin images are not supported;
  modules must be loaded as PTX text.
* Kernels of different streams do not run concurrently (the device executes one kernel at a time).
* AGX pipeline, texture code size: texture fetches are the helper library's software sampler
  (`ptx/lib/metal_impl/texture.inc`, the formalization's filtering computed in emulated binary64), inlined at
  every call because AGX calls are still experimental (`-agx-experimental-leaf-calls`). PTX-formalization's
  `tex-mip.ptx`, 35 fetches in one kernel, becomes 7.4 MB of AGX IR and takes 10 s at -O3 (8.3 MB and 21 s before each fetch read its descriptor words once and each sample its level's first texel once, 10.8 MB and 24 s before its descriptor and texel reads stopped being volatile; 3.3 MB and 2.5 s in fast mode, whose sampler computes in binary32) (too large for
  `opt_check.py --per-pass`, which prints the module after every pass). Ways out: outlined sampler calls once
  leaf calls are validated on hardware, or a binary32 / hardware-sampler path for fast mode.
* On the software device, warp-level operations inside divergent code where
  only part of a SIMD group participates can deadlock.
