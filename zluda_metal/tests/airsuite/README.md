# AIR pipeline test suite

A mass test suite for the Metal route: PTX → ZLUDA (`ptx`, `cpp/air_lower.cpp`) → AIR → `.metallib` → the
software Metal device of `linux_shim` (`ZLUDA_METAL_BACKEND=metal`). Every expected value comes from the PTX ISA:
none comes from running ZLUDA.

    CC=clang CXX=clang++ cargo build --release      # libzluda_metal.so and ptx2metallib
    python3 tests/airsuite/run.py -j 16              # everything (texture and tensor kernels compile slowly)
    python3 tests/airsuite/run.py -k cvt_rzi         # cases whose path contains a string
    python3 tests/airsuite/run.py tests/airsuite/cases/hand
    python3 tests/airsuite/coverage.py               # which PTX instructions the cases reach

`run.py` regenerates `cases/gen` first, then checks each case in 2 ways:

1. **Execution.** The program runs through `libzluda_metal.so`'s driver API (`tests/ptxconf/ptxconf.py`), and
   every `.expect` must hold bit for bit. There are 2 exceptions:
   - `.anynan`: any NaN matches an expected NaN, where the ISA leaves the NaN unspecified.
   - `.tol ULP REL ABS`: for `.approx` instructions, the result may be off by up to the ISA's error bound.

   A case whose launch must fail (`trap`, `brkpt`, a surface access out of bounds with `.trap`) says so with a
   comment line `// expect-launch-error: REGEX`, which the launch error must match. A case that compiles slowly
   asks for a longer limit with `// timeout: SECONDS`. `PTXCONF_DUMP=1` prints every element that differs to
   stderr.
2. **AIR.** `ptx2metallib --emit-air` compiles the module. Each kernel must pass LLVM's verifier (`llvm-dis` |
   `llvm-as`) and `check_air`, which requires:
   - the air64 triple and the `!air.*` metadata
   - AIR address spaces only, and no `addrspacecast`
   - no AMDGPU intrinsics, and no unresolved `__zluda_*` helpers
   - no `double`
   - exactly one denormal mode
   - barriers and SIMD-group operations declared `convergent`
   - no declarations other than `air.*` and a list of LLVM intrinsics

Results are compared with `expected.json`. It lists the cases that are expected not to pass, each with its reason;
any other result fails the run. `--update-expected` records the current results.

## The cases

* `cases/gen/` is written by `gen.py` and not checked in.
  - Each case is one instruction variant (instruction × type × rounding × `.ftz`/`.sat`/... modifiers). It runs a few
    hundred input vectors, one per thread: special values, boundaries, subnormals, and random values from a fixed
    seed.
  - `refmodel.py` holds the ISA semantics in Python. Integers use exact arithmetic. Floats use `Fraction` with
    correct rounding in every mode, subnormal flushing, the ISA's NaN rules, saturation and the `cvt` rules.
  - Vectors the ISA leaves unspecified are left out: integer division by zero, `abs`/`neg` of the most negative
    value, the sign of NaN results, and so on.
  - Families: `int`, `bits`, `cmp`, `f32`, `f64`, `f16`, `bf16`, `approx`, `cvt`, `mixed` (the mixed-precision
    `add`/`sub`/`fma.f32.f16`/`.bf16` forms in every rounding mode, with `.sat`), `video` (`vadd`, `vsub`,
    `vabsdiff`, `vmin`, `vmax`, `vshl`, `vshr`, `vmad`, `vset` and the SIMD forms `v*2`, `v*4`, `vavrg2/4`).
* More generators fill `cases/gen/` with whole programs per instruction form. They are called from `gen.build()`,
  and each one's docstring states its model of the ISA text and what it leaves out:
  - `gen_alu.py`, `gen_cvt.py`: qualifier combinations of the integer, floating-point and conversion sections
    (`alu_*`, `cvt_fmt`).
  - `gen_mem.py`: `ld` / `st` / `ldu` / `mov` in every state space, with every `.sem` / `.scope` / cache / eviction
    qualifier; `cvta` and `isspacep` in every space, also with 32-bit generic addresses (`.address_size 32`);
    `mapa` / `getctarank`; `prefetch`, `createpolicy`, `discard`, `applypriority` (`mem_*`).
  - `gen_bulk.py`: `cp.async.bulk`, `cp.reduce.async.bulk` and their `.shared::cluster` / multicast /
    report-mechanism forms (`mem_bulk`).
  - `gen_mm.py`: `multimem.ld_reduce` / `st` / `red` (`mem_mm`).
  - `gen_tensor.py`: `cp.async.bulk.tensor` loads, stores and reductions in tile, gather4 / scatter4 and im2col
    modes, every swizzle mode, OOB fill, multicast, `.cta_group::2`, the `.override*` forms, prefetch and
    `applypriority` (`mem_tensor`).
  - `gen_tmrep.py`: `tensormap.replace` of every field and ordinal, in `.global`, `.shared::cta` and generic
    addressing, with `fence.proxy.tensormap` and `tensormap.cp_fenceproxy`, and the allocation class with
    `tensormap.query.alloc_class_large` in every state space (`mem_tmrep`). The map holds one wrong field; the
    replace must restore it before a tile load through the map.
  - `gen_sp.py`: `spcompress` and `spdecompress` with every operand size (`.x1` to `.x64`), element type, selection
    operation and `.spfactor` (`sparse`).
  - `gen_surf.py`: `suld` / `sust.b` in every geometry, element size and vector length, with `.trap` in bounds and
    `.clamp` / `.zero` in and out of bounds; `sust.p` into every surface format (UNORM, SNORM, UINT, SINT, FLOAT of
    8 to 32 bits); `sured.b` / `sured.p` with every operation and type; `suq` of every query (`surface`).
  - `gen_tex.py`: `tex` in every geometry (with arrays, cube maps and multisample), mip mode (`.base`, `.level`,
    `.grad`), destination type (`.u32`, `.s32`, `.f16`, `.f32`, `.f16x2`) and coordinate type, with explicit samplers,
    offsets and the destination predicate; `tld4` of every component and geometry; `txq` of every query (`tex`).
  - `gen_misc.py`: `brx.idx{.uni}` (guards, repeated targets, inside a called `.func`), `bra.uni` loops,
    `stacksave` / `stackrestore` / `alloca` in both types (`.u32` with `.address_size 32`), and `trace.mark` in
    every form with a `.metadata_section` (`ctl_brx`, `ctl_bra`, `stack`, `misc_trace`).

  A new generator is checked by corrupting its expected values: a copy of a case with one expected bit flipped must
  fail. Where it can, it is also checked against a broken implementation (for example `alloca` ignoring its
  alignment, `tensormap.replace` doing nothing, `tex` ignoring its offsets or LOD, `tld4` returning its footprint
  out of order): the cases must then fail. When a broken implementation still passes, the generator is changed
  until the property is observable (for `tex`, offsets that keep the unoffset texel in range so clamping cannot hide
  them, and cube maps whose levels differ).
* `synqual.py` measures coverage against the ISA's syntax blocks (`isa_syntax.json`): every value of every
  qualifier set of every instruction template counts once. Values that a Description forbids in their template are
  listed in its `EXCLUDED` table, with the reason, and are not counted. `python3 synqual.py --list` prints what no
  case uses.
* `cases/hand/` holds whole programs, written by hand. Their sources are in `hand_src/batch*.py`, where Python
  only computes the longer `.expect` lists. They cover:
  - special registers in 3-D grids and vector memory access
  - static and dynamic shared memory, local arrays, the constant bank and module globals
  - `.func` calls, divergent loops and predication
  - atomics and reductions on global and shared memory: integer, f32, 64-bit, CAS loops and `exch`
  - `shfl.sync` (all modes, segmented), `vote.sync`, `redux.sync` and `match.sync`, also inside divergent branches
    and loops with partial member masks
  - `bar.red`, named barriers with thread counts, and `bar.arrive` producer/consumer
  - generic addressing (`cvta`, `isspacep`)
  - `brx.idx`
  - kernels mixing `.ftz` and IEEE operations
  - `%clock64` and `%globaltimer`
  - binary64 through every path that carries values (batch 5) and recursion (batch 7)
  - aggregates passed by value and memory ordering (batch 8)
  - cache hints, `exit`, `elect`, clusters (distributed shared memory, `st.async`, `red.async`, `barrier.cluster`),
    `cp.async`, bulk copies, `mbarrier` phases and transaction counts, `trap` and `brkpt` (batch 9)
  - matrix instructions (batch 10): `mma` (f16, bf16, tf32, f64, s8/u8), sparse `mma.sp` with metadata selectors,
    `wmma`, `ldmatrix` / `stmatrix` / `movmatrix`, `wgmma` with shared-memory descriptors (no swizzle and 128B
    swizzle, register A, dynamic shared memory), `tcgen05` (`alloc`, `ld`/`st` shapes, `mma` from descriptors, `cp`,
    `shift`). The fragment layouts come from the ISA's figures.
  - textures and samplers (`tex` in every address and filter mode, `tld4`, `txq`, `istypep`), surfaces (`suld`,
    `sust`, `sured`, `suq`, out-of-bounds modes), tensor copies through tensor maps (`cp.async.bulk.tensor` loads,
    stores and reductions, `tensormap.replace`, `tensormap.cp_fenceproxy`), `multimem.ld_reduce` / `st` / `red`
    (every type class, `.v8`, `.acc::f32` and `.acc::f16`) and `clusterlaunchcontrol` work stealing (batch 11)

`coverage.py` lists the instructions of the PTX ISA chapter by chapter (9.7.1 to 9.7.19) and reports which ones no
case uses; at present every one is used.

The Linux device runs a threadgroup's threads as OS threads, and SIMD-group operations follow the SIMT model. An
operation runs with the lanes that reach it together, and the waiting operation earliest in the code goes first
(min-PC reconvergence). So collectives in divergent code behave as on a GPU, and lanes that reach a join early wait
there for the others.

No proprietary tool takes part. The PTX is written by hand or by `gen.py`: none comes from nvcc, and none is taken
from other projects' corpora (some of those are nvcc output). No Apple compiler or Metal toolchain is used.

## Memory ordering

Metal's atomics are relaxed. `air_lower` puts a fence of the operation's scope before every release (or stronger)
atomic and after every acquire (or stronger) one. `fence.sc` / `fence.acq_rel` / `membar` are fences of their scope.
The Linux device runs on x86, whose ordering hides a missing fence, so `hand/message_passing` also states the
fences its AIR must contain. A case can require things of its AIR with a comment line
`// air-require: REGEX >= N`: the AIR of all its kernels must match REGEX at least N times.

## binary64 on the Metal path

Metal has no `double`. `air_lower` (softF64) rewrites every binary64 operation of a kernel into integer helpers
(`ptx/lib/metal_impl/softf64.inc`, `fop_64` of `float.inc`) on the bit patterns, correctly rounded in the mode the
instruction or the kernel's rounding region gives it. The AIR check rejects any `double` left in the AIR. The `f64`
cases test that exactly, subnormals and directed roundings included.

## Known limits (`expected.json`)

A case that is expected not to pass goes into `expected.json` with its reason.

None at present.

## Notes on the Metal path

* Shared-memory addresses in matrix descriptors (`wgmma`, `tcgen05`) are 18-bit offsets. On the Linux device a
  threadgroup pointer is a 64-bit host pointer, so the helpers rebuild it from anchors: the dynamic shared region
  when the offset falls inside it, else the kernel's first static `.shared` variable
  (`__zluda_metal_shared_anchor`, resolved by `air_lower`).
* Kernels that need per-CTA global memory get a buffer of (CTAs × bytes) bound at launch on the Metal path too.
  Only kernels launched in clusters still need the AGX backend for it.
* `tcgen05.st` ends with a SIMD-group barrier: it is warp-collective, and the next `tcgen05.ld` of another lane must
  see it.
* `clusterlaunchcontrol.try_cancel` always gets the failure response. The ISA allows that, and a work-stealing
  loop then processes each CTA's own index.
* `brkpt` with no debugger attached stops the kernel as `trap` does.

## Recursion

AIR has no recursive calls. `air_lower` (eliminateRecursion) turns a recursive function into a loop over a
per-thread stack of frames, so the depth is bounded by memory only: 16 KiB per thread and function by default,
`ZLUDA_METAL_STACK_SIZE` bytes if set. A call beyond that traps, and the launch reports it, as CUDA reports a stack
overflow. Mutual recursion is inlined into one function of the cycle first. `hand/rec_*` and `hand/recursion*`
cover deep, mutual and divergent recursion, frames with `.local` arrays reached through pointers, and doubles.
