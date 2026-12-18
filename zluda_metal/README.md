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
| Launches | grid, block and shared memory limits checked as CUDA does (the dynamic shared memory against the function's `MAX_DYNAMIC_SHARED_SIZE_BYTES`, registers against the core); the kernel's launch directives enforced (a block other than `.reqntid`'s or above `.maxntid`'s product fails, an `.explicitcluster` kernel needs cluster dimensions, a `.blocksareclusters` grid counts clusters); `cuLaunchCooperativeKernel` and `cuLaunchKernelEx`'s cooperative attribute (the grid must be co-resident by the occupancy model, and one block while the functional model runs blocks one after another, see the device runtime below: `CUDA_ERROR_COOPERATIVE_LAUNCH_TOO_LARGE`), `cuLaunchKernelEx` with launch attributes; a launch whose shared memory (static and dynamic) exceeds the GPU's threadgroup memory (32 KiB on Apple GPUs, 64 KiB in the AGX model) runs the kernel recompiled with its shared memory in per-CTA device memory (barriers then order device memory; slower, cached per dynamic size; `ZLUDA_NO_SHARED_SPILL=1` reports `CUDA_ERROR_LAUNCH_OUT_OF_RESOURCES` instead) |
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
(`blas/build.sh`: `convert-gpu-to-air`, `gpu-module-to-binary` with `#air.target<chip = "agx-g14c">`); build.rs
runs it when `mlir-opt` exists (`ZLUDA_MLIR_OPT`, or `../../llvm-project/build/bin/mlir-opt`, a build with
`-DLLVM_ENABLE_PROJECTS=mlir`) and otherwise uses the checked-in `blas/zluda_blas.agx.o`. Each library's `build.sh`
passes `-agx-uniform-constants -agx-launch-divisors` (wide constants and launch-computed divisors in uniform
registers). Constants may sit anywhere in u0-u255: the simulator once dropped bit 8 of a compare-and-select's
uniform source (u128 and up read u0-u127; cuRAND's Sobol f64 normals were off by up to 6%), fixed in
AGX-Performance-Simulator together with lifting the fork's interim u0-u127 cap.

* handle, stream, pointer mode (host and device scalars), math mode, atomics mode, SM count target, workspace,
  `GetProperty`, `GetCudartVersion`; `Set/GetVector`, `Set/GetMatrix` and their `Async` forms (synchronous)
* level 1: S / D `axpy scal copy swap dot nrm2 asum amax amin rot rotg rotm rotmg`; C / Z `axpy scal
  (Cs/Zd)scal copy swap dotu dotc (Sc/Dz)nrm2 (Sc/Dz)asum (Cs/Zd)rot`, C / Z `rot rotg` (complex sine), `I(c/z)amax I(c/z)amin` (|re| + |im|)
* level 2: S / D `gemv gemvStridedBatched gemvBatched gbmv symv sbmv spmv ger syr syr2 spr spr2 trmv tbmv tpmv trsv tbsv
  tpsv`; C / Z `gemv gemvStridedBatched gemvBatched gbmv hemv symv hbmv hpmv geru gerc her her2 hpr hpr2 syr syr2 trmv tbmv
  tpmv trsv tbsv tpsv`
* level 3: S / D `gemm gemmStridedBatched gemmBatched symm syrk syr2k syrkx trmm trsm trsmBatched geam dgmm`; C / Z
  `gemm gemm3m gemmStridedBatched gemmBatched hemm symm herk syrk her2k syr2k herkx syrkx trmm trsm trsmBatched
  geam dgmm`; `Hgemm`, `HgemmStridedBatched`, `HgemmBatched`, `GemmEx`, `GemmStridedBatchedEx`,
  `GemmBatchedEx` for f16 / bf16 data (float accumulation, output in the data type or f32), f32 and f64, and
  complex f32 / f64 (A, B and C of one type with its compute type, `CUBLAS_COMPUTE_32F` / `_64F` or the legacy
  data type: the C / Z gemm kernels);
  `SgemmEx` (f32 scalars and accumulation; A / B f32, f16 or bf16, C that type or f32), `CgemmEx` (complex f32);
  `GemmEx`, `GemmStridedBatchedEx`, `GemmBatchedEx` for int8 A / B into an int32 C (`CUBLAS_COMPUTE_32I` or
  `_32I_PEDANTIC`, int32 alpha / beta; exact integer arithmetic, wrapping on overflow): A and B copied to f16 for
  the SIMD-group matrix kernel in k-chunks of at most 1024 (each partial sum an integer of at most 2^24, exact in
  f32), the chunks added as int32 (simulated 256^3 28.1 us, 512^3 73.8 us; 128.9 / 253.5 on the int32 kernel); int8 A / B into an
  f32 C (`GemmEx` forms with `CUBLAS_COMPUTE_32F`, `SgemmEx`): f16 copies of A and B and the f16 -> f32 GEMM
* S / D `gemmGroupedBatched` and `GemmGroupedBatchedEx` (the types of `GemmBatchedEx`): a `gemmBatched` per
  group on its stretch of the pointer arrays; the per-group arrays, alpha and beta included, are host memory
* `Nrm2Ex DotEx DotcEx AxpyEx ScalEx CopyEx SwapEx IamaxEx IaminEx AsumEx RotEx` with every type f32, f64, complex
  f32 or complex f64 (`ScalEx` also a real alpha for complex data, `RotEx` a real or complex sine);
  `CsyrkEx Csyrk3mEx CherkEx Cherk3mEx Cgemm3mEx` and `Cgemm3mBatched Cgemm3mStridedBatched` (as `Cgemm`) for
  complex f32 data; other type combinations return
  `CUBLAS_STATUS_NOT_SUPPORTED`
* the `_64` entry points of these (dimensions beyond int32: `CUBLAS_STATUS_NOT_SUPPORTED`)
* `src/blas/more.rs` (`tests/blas/test_blas_more.py`): the mixed-precision gemv batches `HSH HSS TST TSS` x
  `gemvBatched gemvStridedBatched` (and `_64`): f16 / bf16 A and x, f32 scalars and accumulation, y in the data type
  or f32, as the GemmEx y^T = x^T op(A)^T (positive increments); `RotgEx RotmEx RotmgEx`; the emulation settings
  (`Set/GetEmulationStrategy`, `...SpecialValuesSupport`, `Set/GetFixedPointEmulation...`: recorded on the handle,
  nothing is emulated); `Set/GetLoggerCallback` (recorded, never called); `cublasXerbla` (the reference message)
* cublasXt (`src/blas/xt.rs`): `Create Destroy DeviceSelect` (device 0) `GetNumBoards MaxBoards Set/GetBlockDim
  Set/GetPinningMemMode SetCpuRoutine SetCpuRatio` (recorded) and S / D / C / Z `gemm symm syrk syr2k syrkx trsm trmm
  spmm`, C / Z `hemm herk her2k herkx`: the 64-bit cuBLAS routine on the one device, host operands copied to scratch
  device buffers (the output copied back), operands in device memory used in place; spmm unpacks the packed matrix
* S / D `getrfBatched getrsBatched getriBatched matinvBatched geqrfBatched` (on cuSOLVER's code, `src/solver.rs`),
  the complex batched LU (`getrf getrs getri matinvBatched`, `src/solver/complex.rs`), S / D / C / Z `gelsBatched`
  and C / Z `geqrfBatched` (`src/solver/extra.rs`)
* S / D / C / Z `tpttr trttp` (packed triangle <-> full matrix: a host copy in the shared memory)
* not implemented: matrices beyond 2^31 elements, int8 `CsyrkEx`, `Uint8gemmBias`

### cuFFT (`src/fft.rs`)

cuFFT's entry points (through a `libcufft.so.11` link), the same way: MLIR device code (`fft/gen_kernels.py`,
`fft/build.sh`, checked-in `fft/zluda_fft.agx.o`). A transform is a chain of mixed-radix Stockham passes, one
launch per radix of each axis (any length: radix 4 and 2 for the powers of two, every other prime factor as one
pass), over contiguous complex buffers; layout kernels move the user's data (cufftPlanMany's embed / stride /
distance, real input or output, the half spectrum) to and from them, and are skipped for contiguous complex data.
Twiddles are computed in f64 on the host, once per plan. `tests/fft/test_fft.py` checks it against numpy.fft
(205 cases); `tests/fft/test_fft_api.py`, from the dreamy-clarke line, the plan API's argument and handle rules
(a handle is made once: a second `cufftMakePlan*` answers `CUFFT_INVALID_PLAN`, and a `cufftSetAutoAllocation`
or `cufftSetStream` made before the plan is kept). `tests/fft/test_fft_xt_more.py` checks the Xt descriptor API (round trips against numpy.fft) and the
other Xt entry points' statuses.

* `cufftCreate Destroy Plan1d Plan2d Plan3d PlanMany MakePlan1d MakePlan2d MakePlan3d MakePlanMany MakePlanMany64
  Estimate* GetSize* SetWorkArea SetAutoAllocation SetStream GetVersion GetProperty`
* `ExecC2C ExecZ2Z ExecR2C ExecD2Z ExecC2R ExecZ2D`, in place (real data in cuFFT's padded layout) and out of place,
  ranks 1 to 3, batches
* the single-GPU Xt API that PyTorch plans with: `cufftXtMakePlanMany` and `cufftXtGetSizeMany` (cudaDataType_t
  input / output / execution types: f32 and f64 real and complex, and f16 / bf16 data, which is transformed in f32
  (cuBLAS's conversion kernels on the input's and output's spans around the f32 transform)) and `cufftXtExec` (the
  plan's transform; a real transform's direction is implied)
* the rest of cufftXt on the one device (`src/fft/xt.rs`): `cufftXtSetGPUs` (device 0; others return
  `CUFFT_INVALID_DEVICE`), the descriptor API `cufftXtMalloc / XtFree / XtMemcpy` (host to device, device to host,
  device to device) and `cufftXtExecDescriptor` / `ExecDescriptorC2C Z2Z R2C D2Z C2R Z2D` (a descriptor holds one
  device buffer sized for the plan's input, output or in-place data), `cufftXtSetWorkArea`, `XtSetWorkAreaPolicy`
  and `cufftGet / Set / ResetPlanProperty(Int64)` (recorded); `cufftXtClearCallback` succeeds
* contiguous axes with a large prime factor use Bluestein's algorithm (a power-of-two convolution of M >= 2n - 1
  points); where M fits one `{s,d}fft_smix` workgroup (f32 M = 2048) the whole convolution is one launch
  (`fft_smix_bs`: the chirp on the load, both transforms and the kernel's spectrum in threadgroup memory, the chirp
  on the store; c2c 1009 x1 46.8 -> 32.4 us, five launches to one). `ZLUDA_FFT_NO_BLUE_SMIX=1` turns it off,
  `ZLUDA_FFT_BLUE_SMIX_MIN=M` uses it for every M from M up to the workgroup's buffer
* real transforms of even length n = 2m whose m-point transform is one `smix` launch fold the half-spectrum
  post-pass into its store (`fft_smix_rp`, R2C) and the inverse's pre-pass into its load (`fft_smix_rq`, C2R): one
  launch instead of two. `ZLUDA_FFT_NO_RPACK_FUSE=1` turns it off
* not implemented: callbacks (`cufftXtSetCallback`, `XtSetCallbackSharedSize`, `XtSetJITCallback` return
  `CUFFT_NOT_SUPPORTED`: they are the application's device code or LTO-IR) and `cufftXtQueryPlan` (multi-GPU)

### cuSPARSE (`src/sparse.rs`)

cuSPARSE's generic API (through a `libcusparse.so.12` link): MLIR device code (`sparse/gen_kernels.py`,
`sparse/build.sh`, checked-in `sparse/zluda_sparse.agx.o`). SpMV and SpMM run on a CSR view of op(A): the user's
arrays for CSR with 32-bit indices and op N, otherwise a CSR structure of op(A) built from the index arrays (a
counting sort; the values are reached through its permutation). Each row is summed in order: deterministic
results. `tests/sparse/test_sparse.py` checks it against numpy (410 cases), `tests/sparse/test_sparse_api.py` (18
cases, from the dreamy-clarke line) the complex types, sparse vectors and conversions against scipy.

* handle, stream, pointer mode, version, `GetProperty`, error names; the legacy matrix descriptor (`Create/
  DestroyMatDescr`, `SetMatType/FillMode/DiagType/IndexBase`)
* `CreateCsr CreateCsc CreateCoo` (and `Const` forms; 32- and 64-bit indices, base 0 and 1), `DestroySpMat
  SpMatGetSize SpMatGetFormat SpMatGetIndexBase SpMatGet/SetValues SpMatGet/SetAttribute CsrGet CooGet
  Csr/Csc/CooSetPointers`, dense vectors and matrices (row and column order, `DnVecGet DnMatGet`), sparse vectors
  (`Create(Const)SpVec DestroySpVec SpVecGet SpVecGet/SetValues`)
* `SpMV SpMM` with `_bufferSize` and `_preprocess`: f32 and f64 (the tuned kernels above), complex f32 and f64 (one
  thread per element of the result, `sparse/gen_extra.py`'s `{c,z}csrmm`; SpMV as one column); every op(A) and op(B)
* sparse vectors (`sparse/gen_extra.py`, all four value types): `Axpby Gather Scatter SpVV` (one partial sum per
  workgroup, added on the host in order)
* conversions: `Xcoo2csr Xcsr2coo`; `Csr2cscEx2` as a counting sort (count, a one-workgroup scan, a fill and a
  per-column sort: four launches, integer atomics only, so deterministic; 4000 x 4000 at 1e-3 23.6 us);
  `SparseToDense` (CSR and CSC rows, COO entries written straight into the zeroed matrix: no sort),
  `DenseToSparse` to CSR (a count per row, the scan, then each row written in order), CSC (the CSR of the
  transpose) and COO (the same row offsets in scratch, rows in order)
* `SpSV` and `SpSM` (`_createDescr _destroyDescr _bufferSize _analysis _solve _updateMatrix`; `src/sparse/trsv.rs`):
  f32 and f64, every format and op(A), op(B) N / T and both dense orders, the fill mode and diagonal type set by
  `SpMatSetAttribute` (the other triangle's entries ignored). The analysis groups op(A)'s rows into level sets on the
  host (a row's level is one past the deepest row it reads) and numbers them in level order; each solve gathers the
  values into that order on the host, so new values (`_updateMatrix`'s, or the matrix's own) need no new analysis. A
  level of at least 2048 rows x columns gets a launch over the whole grid (`ZLUDA_SPSV_WIDE`); a run of narrower
  levels is one workgroup of up to 1024 threads with a barrier between levels, pipelined (each thread's item of the
  next level loaded before the barrier) when every level fits one item per thread. A chain of 32 or more one-row
  levels (`ZLUDA_SPSV_CHAIN`) is a launch of a thread per column that walks the rows without barriers, loading eight
  rows' data at a time and keeping the previous row's result in a register (branch-free when each row reads only
  the one before, `ZLUDA_SPSV_BIDIAG`). Simulated: random lower 4000 at 5 per row 37.2 us, a bidiagonal 4000 (a
  level per row) 483.2 (1605.5 with barriers), 40000 rows in four levels 21.5, SpSM 4000 x 16 columns 93.7.
  `tests/sparse/test_sptrsv.py` checks it against numpy's dense solves (230 cases, banded and mixed chains among them)
* `SpGEMM` (`_createDescr _destroyDescr _workEstimation _getNumProducts _estimateMemory _compute _copy`;
  `src/sparse/spgemm.rs`): C = alpha op(A) op(B) + beta C, f32 and f64, A and B in any format and op, C CSR with
  either index width and base. The symbolic phase is on the host (each row's columns sorted; with beta nonzero C's
  own entries join them) and lists each entry's products in A's row order; the device sums each entry's products in
  registers, a thread per entry (deterministic). Simulated compute, A A: 4000 x 4000 at 4 per row 6.0 us, 2000 x 2000
  at 8 per row 8.1. `SpGEMMreuse` (`_workEstimation _nnz _copy _compute`) keeps the symbolic phase (C's structure is
  op(A) op(B)'s) and runs the same kernel at each compute on the current values (beta C entry for entry).
  `tests/sparse/test_spgemm.py` checks both against scipy (33 cases)
* `SDDMM` (`_bufferSize _preprocess`; `src/sparse/sddmm.rs`): C = alpha (op(A) op(B)) o spy(C) + beta C, f32 and
  f64, A and B dense in either order and op, C in CSR, CSC or COO with either index width and base; beta 0 does not
  read C. The host lists C's entries; the device takes a cluster of lanes per entry along k (8 from k = 16, 4 from
  k = 4, else a thread; `ZLUDA_SDDMM_L`), reduced in a fixed order. Simulated, f32: 512 x 512 x 64 at 10% (Q K^T)
  10.3 us (43.7 with a thread per entry), column-major 12.6, 4000 x 4000 x 32 at 0.1% 8.4.
  `tests/sparse/test_sddmm.py` checks it against numpy (60 cases)
* banded solvers (`src/sparse/band.rs`, `sparse/gen_extra.py`'s `{v}band{kl}`, S/D/C/Z): `gtsv2 gtsv2_nopivot
  gtsv2StridedBatch gtsvInterleavedBatch gpsvInterleavedBatch` with their `_bufferSizeExt`. One thread per system
  keeps a window of the band in registers (kl + 1 rows), eliminates with partial pivoting (none for `_nopivot` and
  algo 0 of `gtsvInterleavedBatch`), stores U to the buffer, then substitutes back; the next row's loads are issued
  one step ahead. One large `gtsv2` system (m >= 512, up to 8 right-hand sides) is partitioned (SPIKE): about
  sqrt(m / 2) partitions solve their block for the right-hand sides and the two coupling spikes in parallel, the
  partitions' end unknowns form a pentadiagonal system of 2 P rows, and a last kernel combines; a partition block
  with a pivot under sqrt(eps) of the largest entry sends the system to the sequential kernel instead
  (`ZLUDA_GTSV_P`: the partition count, 0 never). Unpivoted tridiagonal batches (`gtsv2_nopivot`,
  `gtsv2StridedBatch`, `gtsvInterleavedBatch` algo 0) of 32 to 1024 rows (512 for Z) with systems x ceil(log2 m) <=
  3072 use parallel cyclic reduction instead (`{v}pcr1`: a workgroup per system, the bands in threadgroup memory,
  log2 m steps; `ZLUDA_GTSV_PCR` 0 never, 1 always); larger batches keep a thread per system, which then fills the
  GPU. Simulated, f32: one system of 4096 111.4 us (1447.4 sequential); 256 strided systems of 256 23.3 (105.3 a
  thread per system), interleaved 24.2 (143.1), 16 of 1024 17.4 (375.3); 8192 of 32 52.5 (PCR 270.9).
  `tests/sparse/test_gtsv.py` checks it against numpy (5 cases)
* legacy helpers on the host (`src/sparse/extra/legacy.rs`, S/D/C/Z, 32-bit indices, either base):
  `Xcsrsort Xcscsort XcoosortByRow XcoosortByColumn` (+ `_bufferSizeExt`; the permutation P carried along),
  `CreateIdentityPermutation`, `nnz` (per row or column of a dense matrix), `nnz_compress csr2csr_compress`
  (|value| > tol), `Xcsrgeam2Nnz csrgeam2` (C = alpha A + beta B over the union pattern), `gemvi` (dense A, sparse
  x, N / T / C), the incomplete factorizations `csrilu02` (ILU(0)) and `csric02` (IC(0), L in the lower triangle)
  with `_bufferSize(Ext) _analysis _numericBoost` and `Xcsrilu02_zeroPivot / Xcsric02_zeroPivot` (the first missing
  or zero pivot, status 9), `GetMatType / FillMode / DiagType / IndexBase`, `SpVecGetIndexBase`, `CscGet`, the
  `Const*Get*` getters, and the strided-batch calls for a batch of one. `tests/sparse/test_sparse_legacy.py` checks
  them against numpy / scipy (ILU(0) and IC(0) by L U = A and L L^H = A on the pattern, exact for tridiagonal A)
* BSR on the host (`src/sparse/extra/legacy/bsr.rs`, S/D/C/Z, either block direction and base): `Xcsr2bsrNnz
  csr2bsr bsr2csr`, `Xcsr2gebsrNnz csr2gebsr Xgebsr2csr gebsr2csr gebsr2gebsc Xgebsr2gebsrNnz gebsr2gebsr` (+
  `_bufferSize(Ext)`; a block wherever an entry falls, padded to whole blocks), `bsrmv` (N / T / C), `bsrxmv` (masked
  block rows), `bsrmm` (op(A), op(B) N / T / C; 4096 x 4096, 16 x 16 blocks, 5 % of them, times 4096 x 256 in f32:
  0.11 s), `bsrsv2 / bsrsm2` (lower / upper, unit / non-unit, N / T / C, transXY), `bsrilu02 / bsric02` with their
  infos, `_analysis`, `_numericBoost` and `X*_zeroPivot` (the block row). Each works on the element-level CSR view of
  the blocks (every value of a stored block an entry), the factorizations as ILU(0) / IC(0) on that pattern, which is
  block ILU(0) / IC(0) with unpivoted diagonal blocks. `tests/sparse/test_sparse_bsr.py` checks them against
  scipy.sparse's bsr_matrix and numpy (4 cases)
* the rest of the legacy helpers on the host (`src/sparse/extra/legacy/more.rs`): the prune family for H / S / D
  (`prune{Dense2csr, Csr2csr}{, ByPercentage}` with their `Nnz` and `_bufferSizeExt`, `Create/DestroyPruneInfo`;
  kept: |value| > threshold, the threshold of a percentage as cuSPARSE documents it, the sorted magnitudes' entry
  ceil(count percentage / 100) - 1), `csru2csr / csr2csru` (+ `_bufferSizeExt`, the info keeping the permutation),
  `csrcolor` (a greedy coloring of every row, colors from 0, the reordering grouped by color), `Rot`, and the logger
  (nothing logged). `tests/sparse/test_sparse_more.py` (5 cases, every f16 bit pattern through the H path)
* the generic API's blocked formats (`src/sparse/blocked.rs`): `CreateBsr / CreateConstBsr` (either block order,
  rectangular blocks; `BsrSetStridedBatch` of one matrix), `CreateBlockedEll / CreateConstBlockedEll /
  BlockedEllGet / ConstBlockedEllGet` (-1 padding blocks), `CreateSlicedEll / CreateConstSlicedEll`, with
  `SpMatGetFormat` 6 / 5 / 7. SpMV, SpMM (real and complex, every op) and SparseToDense take them: the host walks
  the stored elements row by row into the same CSR view a COO matrix gets (a permutation into the user's values;
  stored zeros of a block kept, padding left out), so the kernels are CSR's; SpGEAM takes them as A or B. Other
  routines answer NOT_SUPPORTED.
  `tests/sparse/test_sparse_blocked.py` (6 cases)
* the generic `SpGEAM` (`src/sparse/extra/legacy/spgeam.rs`: `SpGEAM_createDescr / destroyDescr / bufferSize /
  nnz`, `SpGEAM`): C = alpha op(A) + beta op(B) on the host with csrgeam2's row merge, A and B in any format (the
  views SpMV takes), every op, C in CSR (either index width and base) with the union of the stored patterns, columns
  ascending; the nnz step sets C's nnz and writes its row offsets if it has them.
  `tests/sparse/test_sparse_spgeam.py` (5 cases)
* not implemented: mixed-precision data, batches, the blocked formats outside SpMV / SpMM / SparseToDense / SpGEAM;
  SpMMOp (its operators are LTO-IR device code made by NVIDIA's compiler, which this library cannot take)

### cuBLASLt (`src/blaslt.rs`)

cuBLASLt's matmul API (through a `libcublasLt.so.12` link) on cuBLAS's MLIR GEMM kernels: D = epilogue(alpha op(A)
op(B) + beta C). Row-major layouts are computed as the column-major transposes, C is copied to D first when they
differ, and the epilogue is one more MLIR kernel over D (`blas/gen_kernels.py`'s `lt_epilogue_*`: bias, ReLU, GELU
in its tanh form; f16 / bf16 computed in f32). The heuristic returns one algorithm with no workspace.
`tests/blaslt/test_blaslt.py` checks it against numpy (311 cases), `tests/blaslt/test_blaslt_extra.py` (10 cases, from
the dreamy-clarke line) types, transposes and orders again, `tests/blaslt/test_blaslt_more.py` (5 cases) the helper
API of `src/blaslt/more.rs`.

* `cublasLtCreate Destroy GetVersion GetCudartVersion`, `MatmulDescCreate/Destroy/Set/GetAttribute` (compute and
  scale type, pointer mode, transposes, epilogue, bias pointer and batch stride), `MatrixLayoutCreate/Destroy/Set/
  GetAttribute` (type, order COL / ROW, rows, columns, leading dimension, batch count and stride),
  `MatmulPreferenceCreate/Destroy/SetAttribute`, `MatmulAlgoGetHeuristic` (NOT_SUPPORTED for what `Matmul` refuses),
  `Matmul`; the algorithm API for its one algorithm (id 0): `MatmulAlgoGetIds Init Check CheckForStream
  CapGetAttribute ConfigSet/GetAttribute` (configuration attributes kept in the algorithm, not used);
  `MatrixTransformDescCreate/Init/Destroy/Set/GetAttribute`, `MatrixTransform` (C = alpha op(A) + beta op(B), f32 / f64,
  COL / ROW orders: an order conversion with B absent; batched; cuBLAS's geam kernel)
* descriptors in the caller's opaque storage, used like created ones (no Destroy): `MatmulDescInit(_internal)`,
  `MatrixLayoutInit(_internal)`, `MatmulPreferenceInit(_internal)`, `MatrixTransformDescInit(_internal)`;
  `MatmulAlgoGetHeuristicForStream`, `GetProperty`, `HeuristicsCacheGet/SetCapacity` (kept; nothing is cached),
  `DisableCpuInstructionsSetMask` (kept, no effect), `EmulationDescCreate/Init(_internal)/Destroy/Set/GetAttribute`
  (attributes kept; Matmul computes in the compute type and never emulates); `GroupedMatrixLayoutCreate/Init`
  answer NOT_SUPPORTED
* data: f32, f64, f16 and bf16 with f32 accumulation (C / D in the input type or f32); epilogues DEFAULT, RELU, BIAS,
  RELU_BIAS, GELU, GELU_BIAS; int8 A / B into an int32 C / D (`CUBLAS_COMPUTE_32I`, int32 scale type, no epilogue)
  or an f32 C / D (`CUBLAS_COMPUTE_32F`, f32 scale type, any of the epilogues)
* not implemented: fp8 / complex data, int8 outputs, the other orders (COL32, ...), TRANSC, the gradient and aux epilogues,
  `MatrixTransform` of f16 / bf16 / int8 data

### cuRAND (`src/rand.rs`)

cuRAND's host API (through a `libcurand.so.10` link): MLIR device code (`rand/gen_kernels.py`, `rand/build.sh`,
checked-in `rand/zluda_rand.agx.o`). Every pseudo-random generator type is Philox4x32-10, the published
counter-based generator (Salmon et al., SC 2011; checked against Random123's known answer): value v of a stream is
a word of block v / 4 (v / 2 for doubles) under the key, so any offset is reached directly, and each call
continues the stream as cuRAND's. The key is the seed for PHILOX4_32_10 and the seed with a constant of the type
mixed in for the others (DEFAULT is XORWOW, as in cuRAND), so the types give different streams. The sequences are
this library's own (cuRAND's API and distributions, not NVIDIA's bit patterns). Host generators run the same
algorithm on the CPU with the same results. Poisson values (`rand/gen_extra.py`) draw from their own substreams of
the key (counter words 2 and 3 nonzero): inversion of a host-tabulated CDF (a binary search) for lambda < 12,
otherwise PTRS (Hoermann 1993), in f32, each value's loop ending when it has its value. Binomial values likewise,
for p' = min(p, 1 - p): the tabulated CDF when n p' < 10, otherwise BTRS (Hoermann 1993) with an acceptance test
whose terms stay small (no log-gamma differences of large numbers). Quasi-random: Sobol 32 / 64
and their scrambled forms, up to 20000 dimensions, with direction numbers from our own primitive polynomials and
initial values; normals from Sobol points by the inverse normal CDF (Wichura's AS 241: PPND7 for f32, PPND16 for
f64, each coefficient selected for the point's region and one division; f64 was Newton's method on erfc, 65536
values 2906 -> 186 us); 32-bit points a SIMD group at a time (the group's first point from its Gray code's bits by an XOR
reduction, the others by an XOR scan of the one-bit steps). Poisson and Sobol host generators run the device
kernels and copy the results. The Poisson and Sobol kernels and `tests/rand/test_rand_props.py` come from the
dreamy-clarke line. `tests/rand/test_rand.py`: device words bit-exact against a Python Philox, uniform values
bit-exact against the host generator, moment and Kolmogorov-Smirnov checks (21 cases); `test_rand_props.py`:
moments, chi-square, stream continuation, Poisson over lambdas, binomial values (chi-square on both sides of the
method switch, n up to 3e9, the degenerate cases), Sobol nets and offsets, the Sobol tables (15 cases).

* `curandCreateGenerator CreateGeneratorHost DestroyGenerator SetPseudoRandomGeneratorSeed SetGeneratorOffset
  SetGeneratorOrdering SetQuasiRandomGeneratorDimensions SetStream GenerateSeeds GetVersion GetProperty`
* `Generate GenerateLongLong GenerateUniform GenerateUniformDouble GenerateNormal GenerateNormalDouble
  GenerateLogNormal GenerateLogNormalDouble GeneratePoisson GeneratePoissonMethod GenerateBinomial
  GenerateBinomialMethod` (uniform values in (0, 1]; normal values in pairs, Box-Muller; every curandMethod_t gives
  the same values, the method is a hint)
* `GetDirectionVectors32 GetDirectionVectors64 GetScrambleConstants32 GetScrambleConstants64` (host tables for the
  device API's Sobol states): this library's own direction numbers and scramble constants, those of its Sobol
  generators, not Joe and Kuo's
* not implemented: the device API itself (curand_kernel.h is compiled into the application's kernels), the
  discrete-distribution objects (`CreatePoissonDistribution`: device code reads their layout, the header's)

Argument checks follow cuBLAS's documented rules (`CUBLAS_STATUS_INVALID_VALUE` for bad enums, negative
dimensions, short leading dimensions, zero increments, in-place geam other than C = A / B). How the routines map
onto the kernels:

* GEMMs with a float or half C (`Sgemm`, `Hgemm`, f16 / bf16 `GemmEx`) run on AGX's SIMD-group matrix multiply
  (`air.simdgroup_matrix_*`: one SIMD group per 16 x 16 or, when that still gives 256 of them, 32 x 32 tile of an
  f32 C, k in steps of 8; alpha and beta as products with alpha I / beta I). Shapes the tiles do not divide run on
  the edge kernels (`gemm_mma*_edge_*`), in place: a tile past the matrix's edge is shifted back inside it, a k
  that is not a multiple of 8 masks its first block, and beta C is read from a copy of the bands that overlapping
  tiles write. The 16 x 16 kernels take k two steps at a time, both steps' blocks loaded before the first product
  (their memory waits overlap; sgemm 256^3 17.6 -> 12.7 us, hgemm 256^3 17.5 -> 13.0 us). Smaller shapes and
  doubles use a register-tiled kernel (4 x 4, f64 2 x 2 per thread). `ZLUDA_BLAS_NO_MMA=1` forces it,
  `ZLUDA_BLAS_MMA_TILE=16 / 32` the tile. A GEMM of under 512 16 x 16 tiles and a k of at least 768 splits k into
  a batch of slices and sums them (`ksum`; `ZLUDA_BLAS_SPLITK=0` disables): 128x128x4096 117 -> 33 us, while for a
  k of 576 or less the sum's 4 to 8 us costs more than the split saves.
* GEMMs with m or n under 16: sgemm / dgemm up to m n k = 16384 one thread per element of C (`gemm_tiny`), past
  that a batched GEMV (a column of C per batch, or a row when m is the narrow side); sgemm from m n k = 2^22 and
  f16 / bf16 GEMMs (`Hgemm`, `GemmEx`, cuBLASLt, the mixed-precision `gemvBatched` at batch 1) from 2^16 pad the
  narrow operand to 16 with zeros, run the matrix kernel into an f32 scratch and add it into C with alpha and
  beta (`ksum`). Simulated, against the register-tiled kernel: sgemm 256x8x1024 469 -> 16.4 us, 1024x8x1024 469
  -> 27.0, TN 4096x4x1024 450 -> 43.6, dgemm 256x8x1024 461 -> 92.0, f16 GemmEx 256x8x1024 479 -> 22.9, as a
  GEMV 1x4096x1024 530 -> 46.1 (`ZLUDA_BLAS_NARROW_GEMV=0`, `ZLUDA_BLAS_NARROW_PAD=0` disable, `=N` sets
  sgemm's least m n k).
* `gemmBatched` / `GemmBatchedEx` read the device arrays of matrix addresses in the kernels (one launch).
* gemv: 32 rows (a SIMD group's lanes) x 32 (f64: 16) column groups per block with the partial sums added in
  threadgroup memory, or, for row-contiguous op(A) / few rows, a SIMD group per row; batched over grid y.
* dot / nrm2 / asum / amax / amin are single launches: blocks of 256 threads write partials and the last block to
  finish (an atomic count) combines them in block order (deterministic).
* symmetric / triangular / banded / packed matrices are expanded by one elementwise kernel (`geam`, which also
  serves geam, dgmm and triangle-masked copies) to dense copies for gemv / gemm: symv, sbmv, spmv, gbmv, trmv,
  tbmv, tpmv, symm, trmm; packed rank updates (spr, spr2, hpr, hpr2) update a dense copy and write the triangle
  back packed (the kernel's packed output); syrk / syr2k / syrkx are GEMMs into a copy of C whose triangle is copied back.
* trsv / tbsv / tpsv / trsm: one SIMD group per right-hand side (trsm: B's columns, or rows on the right); lane l
  owns the elements i = l mod 32, the solved unknown is broadcast by a shuffle (no shared memory).
  Systems of at most 32 unknowns (the factorizations' trsm) run `trsv32`: each lane's row loaded once, branch-free,
  and scaled by its diagonal's inverse, so a step is one shuffle and one fma; the simulator charges a launch each
  line of code it runs (getrf 64 80.5 -> 68.4 us, potrf 64 64.8 -> 45.2; `ZLUDA_BLAS_NO_TRSV32=1` turns it off).
* strsm on short triangles (order k up to 320 where A's rows are read along the lanes: left with op N, right
  with op T; right with op N up to 160) runs diagonal blocks by `strsvb`, a workgroup of up to 256 threads per
  right-hand side (blocks of 32 solved in registers by one SIMD group and shared through threadgroup memory, the
  other threads updating their unknowns), and a GEMM update after each block; blocks of 256 under 32 right-hand
  sides, 128 up to k = 256, else 64. Simulated against the batched-inverse path: LLN 128 x 128 60.7 -> 25.3 us,
  LUN 200 x 100 144.4 -> 39.3, RLT 100 x 256 122.4 -> 52.0, LLN 256 x 16 89.5 -> 28.3, 256 x 256 91.9 -> 79.4,
  RUT 500 x 300 183.2 -> 159.7 (`ZLUDA_BLAS_TRSM_WG=0` turns it off, `=NB` forces it with blocks of NB). Larger
  or other triangles and f64 (2x slower that way, emulated) keep the batched-inverse path.
  strsv / stbsv / stpsv of 33 to 384 unknowns (op N; op T to 300) are one `strsvb` launch: LN 200 92.5 -> 24.5 us,
  UT 200 81.6 -> 43.7, LN 384 125.2 -> 45.8 (`ZLUDA_BLAS_TRSV_WG=0` turns it off).
* complex data is the real type's memory interleaved; products are real fmas with per-operand conjugation. The
  complex level 2 / 3 routines are built as the real ones on a complex form of the elementwise kernel (`cgeam`:
  also Hermitian expansion, the mirrored triangle conjugated and the diagonal taken as real, and herk's real
  diagonal), the complex GEMM / GEMV and, for trsv / trsm, a solve kernel for diagonal blocks of 32 (`ctrsv`: a
  SIMD group per right-hand side, rows in registers, unknowns broadcast by shuffles) with GEMM / GEMV updates of
  the rest. Hermitian rank updates write the diagonal's imaginary part as 0 (reference BLAS).

Predicted times (`ZLUDA_AGX_STATS`, `tests/blas/bench_blas.py`, the simulated M2 Max):

| Call | before | now |
| --- | --- | --- |
| Sgemm 256^3 / 512^3 / 1024^3 | 17.3 / 46.2 / 238.9 us | 12.7 / 46.1 / 238.4 us |
| Sgemm 250^3 / 500^3 / 1000^3 | 118.4 / 226.0 / (not simulated) us | 14.2 / 46.8 / 243.5 us |
| Sgemm 255 x 257 x 129 | 62.6 us | 10.2 us |
| Hgemm 256^3 / 512^3 | 122.8 / 241.2 us | 13.0 / 44.2 us |
| Dgemm 128^3 | 2197.9 us | 410.2 us |
| Sgemv 1000 x 1000 (N / T) | 321.6 / 101.6 us | 11.9 / 13.5 us |
| Dgemv 1000 x 1000 | 1198.6 us | 50.5 us |
| Strsm LLN 256^2 / 512^2, RUT 500 x 300 | 91.9 / 183.4 / 183.2 us | 79.9 / 182.7 / 160.5 us |
| Strsv LN / UT 200 | 92.5 / 81.6 us | 24.5 / 43.7 us |
| Sdot / Snrm2 / Isamax 1e6 | 89.1 / 52.5 / 56.1 us | 27.3 / 15.6 / 16.5 us |

Double precision is emulated (AIR's portable passes). `tests/blas/test_blas.py` checks every routine against
numpy (transposes, leading dimensions, negative increments, batches, both pointer modes, structured storage,
argument errors). The kernels' object is 376 KB (49 kernels; the f64 ones are most of it: emulated doubles); it
loads in 0.3 ms (kernels' code is copied out when first used). `tests/blas/test_blas_extra.py` (827 cases, from the dreamy-clarke line) adds small and blocked
trsv / trsm, syrk's edge scalars and pointer-array batches.

### cuSOLVER (`src/solver.rs`)

cuSOLVER's dense API (through a `libcusolver.so.11` link), on cuBLAS's kernels and its own panel kernels (MLIR, `solver/gen_kernels.py` on `mlir/mlirgen.py`, `solver/build.sh`, checked-in `solver/zluda_solver.agx.o`): S / D `getrf getrs potrf potrs potrfBatched potrsBatched geqrf orgqr ormqr
syevd gesvd syevj syevjBatched gesvdj gesvdjBatched` (with their `syevjInfo` / `gesvdjInfo` objects: tolerance,
max sweeps, and the residual and sweeps of the last call), the 64-bit `cusolverDnX` forms of getrf, getrs, potrf,
potrs, geqrf, syevd and gesvd, and their `bufferSize` queries, and cuBLAS's `getrfBatched getrsBatched getriBatched matinvBatched geqrfBatched` on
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
cuBLAS's level-1/2 kernels instead. A panel of one SIMD group runs its own kernels (`getf2r1`, `geqr2r1`: no
threadgroup memory, no barriers, the norm and alpha by a subgroup sum and a shuffle); a branch on the group count
inside the shared kernel ran much slower in the simulator (`ZLUDA_SOLVER_LU1=0` / `ZLUDA_SOLVER_QR1=0` use the
shared kernels).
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
residual and orthogonality errors a little lower; `ZLUDA_SOLVER_GESVD_QR=0` turns it off). syevj and gesvdj
are the same Jacobi code with the info object's tolerance (the rotation threshold is the larger of it and the dot
products' rounding noise) and sweep limit; gesvdj takes any m x n (m < n as the SVD of Aᵀ) and returns V, and its
residual |A - U S Vᵀ|_F is computed from a copy of A (syevj's |A V - V diag(λ)|_F from the GEMM it already does);
the batched forms loop over the matrices. Complex (`src/solver/complex.rs`): C / Z `getrf getrs potrf potrs
potrfBatched potrsBatched geqrf ungqr unmqr` with their `bufferSize` queries and the `cusolverDnX` getrf, getrs,
potrf, potrs and geqrf for
CUDA_C_32F / CUDA_C_64F (and cuBLAS's C / Z `getrfBatched getrsBatched getriBatched matinvBatched`), blocked the same way on cuBLAS's complex trsm, gemm and herk, with complex panel kernels
(`solver/gen_extra.py`): LU pivoting on the largest |re| + |im| (LAPACK's icamax) with the rows in registers,
Hermitian Cholesky blocks by one SIMD group (simulated, complex f32: getrf 64 282.8 us, 192 947.6; potrf 64 82.3,
192 320.8). QR as LAPACK's zgeqrf (the same reflectors and taus): panels by `{q}geqr2r` (a thread per row, the
rows in registers; `{q}geqr2` in device memory past the workgroup), the trailing matrix, ungqr and unmqr by blocks I - V T V^H (T from V^H V on the host,
zlarft) in three complex gemms (cgeqrf 64: 334.9 us, 192: 1227.4). The Hermitian
eigenproblem (`heevd`, `heevj`, `heevjBatched`, complex `Xsyevd`) and the SVD (`gesvd`, `gesvdj`, `gesvdjBatched`,
complex `Xgesvd`) by a complex one-sided Jacobi in one workgroup when B and V fit its threadgroup memory
(`{p}cjsmall`: 2 (m + n) n values, n <= 44 for a square C matrix, 31 for Z): each pair's y is turned by the phase of
x^H y, then rotated as in the real case; register-only variants for columns of up to 32 / 64 rows (cheevd 24:
435.5 -> 142.9 us, 40: 1187.6 -> 458.2; cgesvd 24: 467.7 -> 142.5). Larger ones by column blocks in device memory
(`{p}cjblock`, as the real `jblock`, with register-only variants for 64 and 128 rows; cheevd 48: 545.9 us, where
the embedding's did not finish in 50 minutes of simulation; a sweep at n = 96: 282.8 us, 8 sweeps to converge,
`cheevj1 96` in `bench_libs.py`). `ZLUDA_SOLVER_CJ=0`: the real Jacobi routines on the real embedding
[[Re, -Im], [Im, Re]] instead, whose values come in pairs: of each group of equal values the complex vectors are
picked by pivoted Gram-Schmidt on the host (`src/solver/complex/eig.rs`).
`tests/solver/test_solver_complex.py`.

For all four types (`src/solver/extra.rs`, `tests/solver/test_solver_extra.py`): the generalized eigenproblem
`sygvd` / `hegvd` and `sygvj` / `hegvj` (types 1 to 3, as LAPACK's sygv: B's Cholesky factor, the standard problem,
the vectors transformed back), `potri`, the iterative-refinement API `cusolverDn<t1><t2>gesv` / `gels` (every
precision pair, solved directly at t1's precision: the answer refinement converges to, 0 iterations reported), and
cuBLAS's `gelsBatched` and complex `geqrfBatched`; the eigenvalue-range solvers `syevdx` / `heevdx`, `sygvdx` /
`hegvdx` and `Xsyevdx` (every eigenpair, then the range: all, il..iu, or (vl, vu]), `Xtrtri` and `lauum` (triangular
solves and products), `gesvdaStridedBatched`, `Xgesvdp` and `Xgesvdr` (the exact SVD by gesvdj, cut to the rank
asked for; gesvda's residual is the norm of the singular values left out, gesvdp's error estimate 0) and
`XsyevBatched` (the batched Jacobi eigensolver); the symmetric indefinite `sytrf` / `sytri` and `Xsytrf` / `Xsytrs`
(real and complex symmetric): Bunch-Kaufman as LAPACK's unblocked ?sytf2 / ?sytrs, the same pivots (LAPACK's ipiv
convention) and factors, on the host in f64 (each step's pivot search needs the previous step's update; the memory
is the GPU's, shared on Apple silicon; S n = 256 1.1 ms, 512 7.4, 1024 82.5), sytri as sytrs against the identity.
The Householder reductions (`src/solver/hh.rs`, `tests/solver/test_solver_hh.py`), S / D / C / Z with their
`_bufferSize`: `sytrd` / `hetrd`, `orgtr` / `ungtr`, `ormtr` / `unmtr`, `gebrd`, `orgbr` / `ungbr` (side LEFT: Q,
RIGHT: P^H). LAPACK's unblocked ?sytd2 / ?hetd2 / ?gebd2 on the host in f64 / complex f64, the same reflectors
(ZLARFG's) in the same places as LAPACK leaves them (sytrd / hetrd match it to rounding); Q, P^H and op(Q) C by
applying the reflectors. n = 800: sytrd 0.35 s, gebrd 0.24 s (D), 0.61 s / 0.76 s (Z).

The rest of the generic and helper API (`src/solver/extra/more.rs`, `tests/solver/test_solver_more.py`):
`cusolverDnXsygvd`, `Xsygvdx` and `XsygvStridedBatched` (+ `_bufferSize`; A, B and the compute type of one type, W
its real type; one info per problem in the batch) on sygvd's route; the IRS objects (`IRSParamsCreate / Destroy`,
`Set{RefinementSolver, SolverMainPrecision, SolverLowestPrecision, SolverPrecisions, Tol, TolInner, MaxIters,
MaxItersInner}`, `GetMaxIters`, `Enable / DisableFallback`, `IRSInfosCreate / Destroy / GetNiters / GetOuterNiters /
GetMaxIters / RequestResidual / GetResidualHistory`) and `IRSXgesv` / `IRSXgels` (+ `_bufferSize`): the main
precision picks the data type (unset precision or refinement solver: IRS_PARAMS_NOT_INITIALIZED, as cuSOLVER),
solved directly like `<t1><t2>gesv` (0 iterations; a requested residual history has no entries); `{S,D,C,Z}laswp`
(LAPACK's row interchanges, current LAPACK's ipiv indexing for incx < 0); `Set/GetDeterministicMode` and
`Set/GetMathMode` (kept on the handle; results are deterministic and in the data's precision whatever the mode); the
logger's functions (nothing is logged); the emulation settings (recorded on the handle, nothing is emulated).
Not implemented: `Xpolar`.

LAPACK-shaped routines on the host (`src/solver/extra/lapack.rs`, `tests/solver/test_solver_lapack.py`):
`cusolverDnXhetrf` / `Xhetrs` (+ `_bufferSize`; Hermitian Bunch-Kaufman as LAPACK's ?hetf2 / ?hetrs: the same
pivots and factors, 64-bit ipiv; real data as `Xsytrf`), `Xlarft` (+ `_bufferSize`; the triangular factor of k
reflectors, FORWARD / BACKWARD, COLUMNWISE / ROWWISE, as ?larft), `Xstedc` (+ `_bufferSize`; a symmetric
tridiagonal eigenproblem with ?stedc's interface: COMPZ N / I / V, Z real or complex; computed by implicit QL with
Wilkinson shifts, eigenvalues ascending).

`cusolverDnXgeev` (+ `_bufferSize`; `src/solver/geev.rs`, `tests/solver/test_solver_geev.py`), the nonsymmetric
eigenproblem as CuPy's `linalg.eig` calls it: A real or complex (32F / 64F), W complex, VL / VR and the compute type
A's type; right and left eigenvectors. On the host in f64 / complex f64: balancing (scaling), Hessenberg reduction,
the Francis double-shift QR algorithm (real) or the single-shift complex QR algorithm, eigenvectors by back
substitution in the Schur form (left ones from the same Schur form). LAPACK's output conventions: conjugate pairs
together (positive imaginary part first), real A's vectors in LAPACK's real format, unit norm with the largest
component real (the vectors match numpy's to rounding, up to sign). A is not changed. n = 400 real: 0.17 s for the
eigenvalues, 0.67 s with the vectors.

The sparse API cusolverSp (`src/solver/sp.rs`, `tests/solver/test_solver_sp.py`), S / D / C / Z, CSR with 32-bit
indices and either base: `cusolverSpCreate Destroy Set/GetStream`, `csrlsvqr` and `csrlsvchol` (device and `Host`),
`csrlsvluHost`, `csreigvsi` (device and `Host`: inverse iteration with the shift mu0, until the Rayleigh quotient
changes by at most eps relative) and `XcsrissymHost`. On the host in f64 / complex f64. Above 32 rows the three
linear solvers factor sparsely (`src/solver/sp/direct.rs`): nested dissection or approximate minimum degree,
whichever gives the cheaper symbolic Cholesky factor (nested dissection for grids, minimum degree for irregular
matrices), then supernodal Cholesky (from the lower triangle; dense blocks of columns sharing their rows below,
relaxed by a few explicit zeros), multifrontal LU for mostly symmetric patterns (the same supernodes as fronts,
threshold partial pivoting within each front, pivots delayed to the parent where none is acceptable, one step of
iterative refinement) and otherwise left-looking LU with partial pivoting (Gilbert-Peierls, finished by a blocked
dense LU where the factors turn dense), or multifrontal Householder QR (fronts the supernodes of R's structure, from
A^T A's elimination tree without forming it; Q never formed, b carried along), so cost and memory follow the fill;
dense updates run on up to 8 threads. 5-point 2D Laplacians of 90000 rows: Cholesky 0.4 s, LU 0.5 s, QR 1.1 s;
7-point 3D, 27000 rows: 0.4 s (1.7 s up-looking), 0.6 s (5.9 s left-looking) and 2.4 s (13.9 s by Givens rotations)
(scipy's SuperLU: 3.4 s for the LU); a 12000-row saddle-point matrix (zero diagonal block): LU 3.2 s (135 s
left-looking); a random 8000 x 8000 at 5 per row: LU 1.3 s, QR 6.2 s (80 s and 89 s with nested dissection alone,
no dense tail and Givens QR; SuperLU 5.2 s), on four cores. `csreigvsi` factors A - mu0 I by the same LUs (any nonzero pivot taken; the
left-looking one replaces a vanishing pivot by a tiny one). Smaller matrices and a solve meeting a
pivot at or below tol use the dense routines: the CSR matrix into a dense workspace (at most 1 GiB: m up to 11585 real, 8192 complex), Householder QR,
Cholesky of the lower triangle, or LU with partial pivoting; `singularity` the first pivot at or below tol in A's
own column order (-1: none; past the dense workspace's size, the sparse factorization's step), `reorder` without
effect (the sparse path always orders).
`src/solver/sp/more.rs` (`tests/solver/test_solver_sp_more.py`) adds `csrqrsvBatched` with `Create/DestroyCsrqrInfo`,
`XcsrqrAnalysisBatched` and `csrqrBufferInfoBatched` (one pattern, per-matrix least squares by Householder QR, m >= n),
`csrlsqvqrHost` (QR with column pivoting: rank from tol, the basic solution, `p` with A(:, p) = QR, `min_norm`
= |Ax - b|), `csreigsHost` (eigenvalues by the dense QR algorithm counted in the closed box), the reorderings
`XcsrsymrcmHost` (reverse Cuthill-McKee), `XcsrsymmdqHost` / `XcsrsymamdHost` (approximate minimum degree on the
quotient graph: 0.13 s for a random 8000 x 8000, where explicit minimum degree took 205 s), `XcsrmetisndHost`
(nested dissection, options ignored), `Xcsrperm(_bufferSize)Host` (B = A(p, q), map carried) and `csrzfdHost`
(maximum matching: A(P, :) zero-free, `numnz` the structural rank). Permutations are 0-based and valid, not
NVIDIA's exact ones. The low-level info API (`src/solver/sp/low.rs`): `csrqr` (device and `Host`: `XcsrqrAnalysis`,
`BufferInfo`, `Setup` with the shift mu, `Factor`, `ZeroPivot`, `Solve`), `csrchol` (device and `Host`, and `Diag`)
and `csrluHost` (threshold partial pivoting; `XcsrluNnzHost`, `csrluExtractHost` with Q the identity and L's unit
diagonal stored). `csrqr`, `csrchol` and `csrlu` are dense host factorizations up to 32 columns, and above that
factor the sparse matrix in its own column order (multifrontal QR, its reflectors kept for later Solves;
supernodal Cholesky; left-looking LU whose threshold keeps the column's diagonal row), so memory follows the
factors' fill: reorder first with the reorderings above and `Xcsrperm`, as with NVIDIA's.
`tests/solver/test_solver.py` (numpy / scipy references).

### NVML (`src/nvml.rs`)

Exported from this library for a `libnvidia-ml.so.1` link, written from the documented NVML API: init / shutdown, device count and handles (by index, UUID, PCI bus id), name, UUID,
memory (total and in use, as `cuMemGetInfo` counts it), compute capability, clocks, PCI info, process lists
(empty); temperature, power, fans and utilization answer `NVML_ERROR_NOT_SUPPORTED`. `tests/nvml/test_nvml.py`.

### cuDNN (`src/dnn.rs`)

cuDNN's legacy descriptor API (through a `libcudnn.so.9` link; signatures and enum values from CUDA.jl's MIT
bindings), on cuBLAS's GEMMs and its own kernels (MLIR, `dnn/gen_kernels.py` on `mlir/mlirgen.py`, `dnn/build.sh`,
checked-in `dnn/zluda_dnn.agx.o`). Float, double and half tensors (half computed in float), any strides (up to 8
dimensions for the pointwise ops and reductions), broadcasting where cuDNN allows it, and `alpha` / `beta` blending throughout (the output is not read
when `beta` is 0):

* Convolution forward, backward data, backward filter and backward bias, 1 to 3 spatial dimensions, with padding, strides,
  dilation, groups, convolution or cross-correlation, NCHW / NHWC or any strides: im2col into column chunks of at
  most 256 MiB (`ZLUDA_CUDNN_COL_BYTES` sets another cap, for tests) and a batched GEMM per group (a pointwise
  convolution on packed tensors skips im2col), col2im for backward data; backward filter lays a chunk's columns
  out `[crs][image][pq]` and `dy` `[k][image][pq]`, one GEMM a group over the whole chunk. `ConvolutionBiasActivationForward`. The `Get` / `Find` / `FindEx` algorithm queries answer every
  algorithm with the same implementation and zero workspace; `GetConvolution*OutputDim`.
* `OpTensor` (add, mul, min, max, sqrt, not), `AddTensor`, `TransformTensor`, `SetTensor`, `ScaleTensor`.
* Activation forward / backward: sigmoid, ReLU, tanh, clipped ReLU, ELU, identity, swish.
* Softmax forward / backward (fast, accurate, log; instance or channel mode).
* Pooling forward / backward, 1 to 3 spatial dimensions: max, max deterministic, average including or excluding padding.
* `ReduceTensor`: add, mul, min, max, amax, avg, norm1, norm2, mul without zeros, with 32-bit indices for min / max / amax.
* Batch normalization (per-activation and spatial): `DeriveBNTensorDescriptor`, forward inference, forward
  training (running averages, saved mean and inverse variance), backward, and the `Ex` forms with op BN.
* LRN cross-channel forward / backward (the backward pass recomputes each window's sum from x).
* Dropout: the states hold a seed and a call counter; the mask is a counter-based hash, kept in the reserve space
  for the backward pass.
* RNNs (`src/dnn/rnn.rs`), the v8 API of cuDNN 8 and 9: `SetRNNDescriptor_v8` and its getter, clip, RNN data
  descriptors, `GetRNNWeightSpaceSize`, `GetRNNTempSpaceSizes`, `GetRNNWeightParams`, `RNNForward` (inference and
  training), `RNNBackwardData_v8`, `RNNBackwardWeights_v8` (set or add). Cells: ReLU, tanh, LSTM (with cell
  clipping), GRU; one or two directions, stacked layers, every bias mode, sequences of their own lengths in the
  sequence-major (unpacked and packed) and batch-major layouts, padding filled, absent initial states. A layer's
  input projection over all steps is one GEMM, each step a GEMM and one cell kernel; dW, dR and the biases' gradients
  one GEMM each over all steps. Not supported: projection (`projSize` below `hiddenSize`), skip input, half data,
  dropout between layers in training.
* Handles, streams, versions, error strings, callbacks.
* The backend (graph) API (`src/dnn/backend.rs`) that cuDNN 9 frontends build on: `cudnnBackendCreateDescriptor`,
  `SetAttribute`, `GetAttribute`, `Finalize`, `Execute`, `cudnnGetExecutionPlanWorkspaceSize`. Descriptors are
  attribute sets; one set into another is copied. One engine (global index 0, no knobs, no workspace): heuristics
  return it for every graph it can run and none for the others, so a frontend falls back cleanly. Operations:
  convolution forward / backward data / backward filter, pointwise (add, sub, mul, min, max, div, add-square, pow,
  sqrt, abs, ceil, floor, exp, log, neg, rsqrt, reciprocal, sin, cos, tan, erf, identity; ReLU with clips and a
  lower slope, tanh, sigmoid, ELU, GELU, GELU tanh approximation, softplus, swish, and the gradients of all of
  these), comparisons, logical and / or / not, binary select and generated indices (so attention written as
  primitive operations, with a causal mask, runs), matmul (batched, broadcast batches, transposed operands),
  reductions, and normalization forward and backward: layer, instance, batch and RMS norm (training with the mean and
  inverse deviation out and batch norm's running averages, batch norm inference from given statistics; the
  backward from the saved statistics to dx, dscale and dbias). Forward is two reductions (the mean; the variance
  reduced straight to `1 / sqrt(var + eps)`) and one fused `(x - mean) inv scale + bias` kernel; backward two
  reductions and one fused dx kernel (which also writes `dy xhat` for dscale where the parameters' shape is not the
  statistics'). Parameters and statistics stay in their own type (float for half data), not the graph's. A graph runs its operations in dependency order on the legacy API's code, its virtual tensors as
  temporaries; by-value tensors are host scalars. The compute type is the in-memory tensors' when they share one,
  else float (double when one of them is double): the others are converted to it and back.

Performance (AGX simulator): Apple GPUs have no integer divide, so the kernels' shape tables carry Granlund and
Montgomery round-up magic pairs for their dims (an index split is a multiply-high and a shift); the elementwise,
activation-backward and reduction kernels choose their op outside the element loop (one branch-free loop per op and
activation pair the host uses); im2col writes four outputs a thread; workgroup reductions combine within a SIMD group
by shuffles; pooling windows load a clamped element and select. 3x3 64->64 convolution of a 28x28 image 55 -> 32.5 us (cuBLAS splits the k of a GEMM only from 768 on: its sum costs more than a shorter k saves),
its backward filter for 8 images 365 -> 152 us, ReLU over 8x64x56x56 floats 74 -> 41 us, batch normalization
training over 8x64x28x28 107 -> 57 us (`tests/libs/bench_libs.py -k dnn`). Backend normalization: layer norm over
512x768 floats forward 84 -> 46 us (9 launches -> 3), backward 226 -> 110 us; batch norm over 8x64x28x28 backward
240 -> 64 us. Tried and dropped: splitting a reduction
of few outputs across several workgroups (a second launch costs more than the parallelism gains), branch-free col2im
taps and a unit-stride col2im (no change).

Not implemented (`CUDNN_STATUS_NOT_SUPPORTED`, or not exported): the backend API's other operations (group and
adaptive layer norm, normalization with peer statistics, fused attention operation, resampling, RNG, ...), boolean / integer / bfloat16 tensors in memory, CUDA graph
population; divisive normalization, CTC loss, attention, the fused BN ops other than BN, int8 / int32 tensors.
`tests/dnn/test_dnn.py` (numpy references, including the convolution's three passes over ten geometries),
`tests/dnn/test_dnn_backend.py` (graphs built through the raw backend calls), `tests/dnn/test_dnn_rnn.py` (the
cells' equations in numpy; the gradients against central differences).

### Stream order of the libraries

The library calls run their kernels at once on the calling thread. Each call that works on device data first waits for the work already submitted to the current context's streams, so it sees it in stream order. During a stream capture by the calling thread (or a global one) such a call is refused with the library's NOT_SUPPORTED status (cuRAND: LAUNCH_FAILURE) and the capture is invalidated; handle, plan and descriptor calls still work (`tests/libs/test_stream_order.py`).

### Testing and profiling the libraries

Tests (numpy / scipy references, on the AGX backend): `tests/{blaslt,fft,rand,sparse,solver,dnn,nvml}/test_*.py
--lib target/debug/libzluda_metal.so`. `tests/libs/link/run.sh [LIB]` links a C program (built by clang, prototypes
declared in it, no NVIDIA headers) the way an application built against the libraries is linked, by their sonames
(`libcuda.so.1 libcublas.so.12 libcublasLt.so.12 libcufft.so.11 libcurand.so.10 libcusparse.so.12
libcusolver.so.11 libcudnn.so.9 libnvidia-ml.so.1`, links to libzluda_metal.so), and checks that one buffer from
`cuMemAlloc` serves cuBLAS, cuFFT, cuRAND, cuSPARSE, cuSOLVER and cuDNN calls against host references. `tests/libs/bench_libs.py --lib target/release/libzluda_metal.so [-k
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

### tinygrad

tinygrad's CUDA backend runs on ZLUDA with its own PTX renderer (`DEV=CUDA:PTX`: no NVRTC, no NVIDIA library):
`tests/tinygrad/ops_vs_cpu.py` compares matmul, conv2d, softmax, layernorm, attention, half matmul, reductions,
cumsum, pooling, gather and elementwise math with tinygrad's CPU device. It maps CPU buffers for the device
(`cuMemHostRegister`, on Metal a no-copy buffer at its own GPU address, which `cuMemHostGetDevicePointer` returns)
and orders streams with `cuStreamWaitValue32` / `cuStreamWriteValue32`.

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

* **Apple hardware.** `ZLUDA_METAL_BACKEND=air` runs kernels on a real Apple GPU (tested on an M2 Max)
  through an AIR execution service (`src/remote.rs`). Metal's AIR reader needs the bitcode flavour of the AIR
  writer in our LLVM fork (`llc -march=air -air-output=air -air-prelowered`, found as `llc-air` on `PATH` or
  through `ZLUDA_METAL_AIR_WRITER`), which also legalizes what Metal's compiler does not take: `switch`,
  `fneg`, `freeze`, bfloat arithmetic (computed in float) and doubles. The end-to-end suite (`tests/e2e`)
  passes on the GPU and on the Linux shim; the PTX conformance corpus has not yet been rerun in full on the GPU.
* **Doubles** are emulated in software on Apple GPUs (the writer's soft-f64, bit-exact, `.rn/.rz/.rm/.rp`
  included): correct but slow. The CUDA math library's single-precision functions do not use doubles
  (`cudart/libdevice`, checked by `tests/float_only_check.sh`), except the Bessel, gamma, `erfinv`/`erfcinv`,
  `erfcx` and `normcdf` families.
* **64-bit atomics** (Metal's are 32-bit) take a lock from a 1024-entry table hashed by address: correct, not
  lock-free, and not atomic with respect to 32-bit atomics on the same word.
* **Threadgroup memory** is undefined at launch on Metal, as `.shared` is in CUDA. The helper library's own
  state in it (mbarrier table, named barriers) is zeroed at kernel entry. `ZLUDA_SW_POISON_TG=1` makes the shim
  fill threadgroup memory with garbage, to catch kernels that rely on zeroed shared memory before they reach a GPU.
* **mbarrier** `try_wait` gives up (returns false, which PTX allows) after 4096 polls without any mbarrier
  progress, so a kernel waiting on a phase that never completes ends instead of hanging the GPU.
* **Matrix instructions** (`mma`, `ldmatrix`, `wgmma`, `tcgen05`) are emulated by the helper library with exact
  arithmetic, not mapped to Apple's SIMD-group matrix hardware yet: correct but slow. Two common forms take
  direct paths: `mma.sync.m16n8k32.row.col.s32` with `s8` / `u8` operands (integer dot products, exact, in every
  mode) and, in the fast modes, `mma.sync.m16n8k8` / `m16n8k16` `.row.col` with `f16` / `bf16` operands and `f32`
  (or for `f16`, `f16`) accumulators (binary32 sums with compensated rounding, within a few ulp; about 34x faster
  than the exact path in the AGX simulator on `agx-bench/cuda/hgemm_mma.cu`). In the fast modes every other float
  `mma` / `wgmma` / `tcgen05.mma` form (without `.satfinite`) sums its exact products in binary32 the same way
  instead of the exact multi-word accumulator (`matrix.inc` `mxd_fast`; the helper library reads the mode from
  `__zluda_fp_fast`, which `air_lower.cpp` replaces by a constant after linking). `tests/ptxconf/extra/gen_mma_i8.py` checks the integer path. `wgmma`/`tcgen05` use
  per-CTA global memory allocated by the launch (3.7 MB per CTA for tensor memory).
* Textures and surfaces work through both the driver and the runtime API (sampled in software); cubin/fatbin
  images are not supported: modules must be loaded as PTX text.
* Kernels of different streams do not run concurrently (the device executes one kernel at a time).
* AGX pipeline, texture code size: texture fetches are the helper library's software sampler
  (`ptx/lib/metal_impl/texture.inc`, the formalization's filtering computed in emulated binary64), inlined at
  every call because AGX calls are still experimental (`-agx-experimental-leaf-calls`). PTX-formalization's
  `tex-mip.ptx`, 35 fetches in one kernel, becomes 7.4 MB of AGX IR and takes 10 s at -O3 (8.3 MB and 21 s before each fetch read its descriptor words once and each sample its level's first texel once, 10.8 MB and 24 s before its descriptor and texel reads stopped being volatile; 3.3 MB and 2.5 s in fast mode, whose sampler computes in binary32) (too large for
  `opt_check.py --per-pass`, which prints the module after every pass). Ways out: outlined sampler calls once
  leaf calls are validated on hardware, or a binary32 / hardware-sampler path for fast mode.
* The software device runs every thread on its own host thread: a SIMD-group operation completes once no lane
  of the group is running, with the lanes waiting at the same call site (`linux_shim/sw_exec.cpp`).
