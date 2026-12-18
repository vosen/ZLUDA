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
  - Families: `int`, `bits`, `cmp`, `f32`, `f64`, `f16`, `bf16`, `approx`, `cvt` (also every conversion between
    `.bf16` and the integer types, `.f16` and `.f64` in each rounding, and `cvt.ftz.f32.bf16`), `mixed` (the mixed-precision
    `add`/`sub`/`fma.f32.f16`/`.bf16` forms in every rounding mode, with `.sat`), `video` (`vadd`, `vsub`,
    `vabsdiff`, `vmin`, `vmax`, `vshl`, `vshr`, `vmad`, `vset` and the SIMD forms `v*2`, `v*4`, `vavrg2/4`).
* More generators fill `cases/gen/` with whole programs per instruction form. They are called from `gen.build()`,
  and each one's docstring states its model of the ISA text and what it leaves out:
  - `gen_alu.py`, `gen_cvt.py`: qualifier combinations of the integer, floating-point and conversion sections
    (`alu_*`, `cvt_fmt`), with the extended-precision chains of 9.7.2 (`add.cc` / `addc`, `sub.cc` / `subc`, and
    every `mad{.hi,.lo}.cc` / `madc{.hi,.lo}{.cc}` form of each type, signed products for `.s32` / `.s64`).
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
  - `gen_atom.py`: `atom` and `red` in every combination of `.sem`, `.scope`, state space (also generic addresses of
    global and of shared memory), operation, type, vector length, `.noftz` and `.L2::cache_hint` that the syntax and
    the type / operation tables allow, each thread on its own location (old and new values checked); and the same
    forms under contention, 64 threads on one location, with `atom.cas` retry loops of every size (`atom`).
  - `gen_mbar.py`: `mbarrier` `init`, `inval`, `expect_tx`, `complete_tx`, `arrive`, `arrive_drop`, `test_wait`,
    `try_wait`, `pending_count` and `check_layout` in every combination of `.sem`, `.scope`, state space,
    `.noComplete`, `.expect_tx`, `.parity`, `.phase_type`, report destinations, time hints, `.layout` and
    `.multicast::cluster`, as one thread's sequences whose results the instruction text determines (`mbarrier`).
  - `gen_sync.py`: `bar` / `barrier` in every combination of `.cta`, `.aligned`, `.sync` / `.arrive` / `.red.popc` /
    `.red.and` / `.red.or`, immediate and register operands, with and without a thread count (groups of warps on
    their own barriers, producers and consumers, negated predicates); the deprecated `vote` (also with exited
    threads); `match.sync.b64`; `red.async` of every operation and type (in a cluster of two CTAs, completed on the
    other CTA's mbarrier, and the `.release` / `.mmio` global forms); `try_cancel` with `.multicast::cluster::all`
    (`sync`). `gen_mm.py` also covers `multimem.red.async`.
  - `gen_tf32.py`: `cvt.rna{.satfinite}.tf32.f32` and `cvt.{rn,rz}{.satfinite}{.relu}{.pzo}.tf32.f32`, observed through
    `mma.sync` `.tf32` with an identity matrix (the tf32 layout is implementation-defined): ties of both parities,
    values that round past the largest tf32, infinite inputs with `.satfinite` (`cvt_tf32`).
  - `gen_mma.py`: `mma.sync` in every shape, layout and type combination of its templates:
    `.f16` (`.m8n8k4` with each layout and its four computations), `.bf16`, `.tf32`, `.e4m3` / `.e5m2`,
    `.kind::f8f6f4` with every pair of 8-, 6- and 4-bit types, `.f64`, `.u8` / `.s8` / `.u4` / `.s4` with and without
    `.satfinite` (rows that overflow), `.b1` with `.xor` / `.and` `.popc`; fragments placed as the ISA's layouts say,
    values exact in every accumulation order; block scaling (`.kind::mxf8f6f4`, `.kind::mxf4`, `.kind::mxf4nvf4`
    with each scale vector size, scale type and byte / thread selector) with one scale per matrix, as the ISA does not
    give the scale-to-row mapping in text (`mma`).
  - `gen_mmasp.py`: `mma.sp` and `mma.sp::ordered_metadata` in every shape and type of their templates
    (`.f16`, `.bf16`, `.tf32`, `.e4m3` / `.e5m2`, `.kind::f8f6f4` with every pair of types, `.u8` / `.s8` / `.u4` /
    `.s4` with and without `.satfinite`, block scaling), with every sparsity selector a shape allows; per-chunk random
    metadata, random words in the lanes the selector does not name (`mma_sp`).
  - `gen_wgmma.py`: `wgmma.mma_async` in every shape of every template (`.f16` with both accumulators, `.bf16`,
    `.tf32` with random low 13 bits, `.e4m3` / `.e5m2` pairs, `.u8` / `.s8` pairs with and without `.satfinite`,
    `.b1 .and.popc`), A from a descriptor and from registers; shared-memory tiles in every canonical layout
    (K- / MN-major, no swizzle and 32B / 64B / 128B swizzle) with drawn LBO / SBO, `imm-trans`, `imm-scale` and
    `scale-d` in turn, random bytes around the tiles; `wgmma.mma_async.sp` likewise in every shape of every template,
    the packed A in shared memory or registers, per-chunk metadata and both selectors where there are two (`wgmma`).
  - `gen_wmma.py`: `wmma.load.{a,b,c}` / `wmma.mma` / `wmma.store.d` in every shape and type of their templates
    (`.f16` with each pair of accumulator types, `.bf16`, `.tf32`, `.f64` with each rounding, `.u8` / `.s8` / `.u4` /
    `.s4` with and without `.satfinite`, `.b1` `.xor` / `.and`), each layout of A and B, from every state space,
    with and without strides; checked through memory only (fragments are unspecified), padding left as it was
    (`wmma`).
  - `gen_ldmatrix.py`: `ldmatrix` in every shape, `.num`, `.trans`, state space and type / format (`.b16`, `.b8`,
    `.b8x16.b6x16_p32`, `.b8x16.b4x16_p64`, `.s8.s4`) and `stmatrix` in every shape, `.num`, `.trans` and state
    space, rows at scattered addresses (`ldmatrix`).
  - `gen_tcldst.py`: `tcgen05.ld` / `tcgen05.st` in every `.shape` and `.num` of Tables 59 / 61, with and without
    `.pack::16b` / `.unpack::16b` and the `.16x32bx2` split offset, `tcgen05.ld.red` (`.min` / `.max`; `.abs`,
    `.NaN` on `.f32`; `.u32`, `.s32`) and `tcgen05.ld{.red}.spcompress`; tensor memory filled with a hash of lane and
    column (an f32 Inf / NaN about once in 32), each warp in its own lanes; the fragment layouts are the formal
    model's (`tcgen05`).
  - `gen_tccp.py`: `tcgen05.cp` in every shape and multicast, with and without decompression (`.b8x16.b6x16_p32`,
    `.b8x16.b4x16_p64`), from a descriptor in every swizzle mode (none, 128B with 32B atomicity, 128B, 64B, 32B), and
    `tcgen05.shift.down`; `.cta_group::1` and `::2` (two CTAs of a cluster), `tcgen05.alloc` / `dealloc` `.exclusive`
    and not, with a `.shared::cta` or generic destination, and `tcgen05.commit` to a `.shared::cluster` or generic
    mbarrier, with and without `.multicast::cluster{::16b, ::32b}` (`tcgen05`).
  - `gen_tcmma.py`: `tcgen05.mma.cta_group::1` with M = 128 in each `.kind` without block scaling (`::f16` with
    `.f16` / `.f32` D and `.f16` / `.bf16` inputs, `::tf32`, `::f8f6f4` with `.e4m3` / `.e5m2` inputs, `.f16` / `.f32`
    D and Dense K = 32 / 64, `::i8` with every `.u8` / `.s8` pair, with and without saturate, `::ti16` with non-negative `.s1z4m11`); A from a descriptor or
    tensor memory; K-major and MN-major A and B in every swizzle mode Table 65 allows them; negate A / B,
    enable-input-d, scale-input-d, disable-output-lane, the collector usages (a `::fill` and then a `::use` /
    `::lastuse` instruction accumulating onto it); a guard column on each side of D. Also `.ws` with M = 32 / 64 /
    128 (Layouts G / E / D), `.collector::b0`-`b3` and the zero-column mask descriptor (checked against the text's
    examples), M = 64 without `.ws` (Layout F, lane alignment 0 and 16), `.ashift`, `.sp` (2:4 / 1:2 sparse A with
    the metadata layouts of Figures 287-292, both selectors) and every collector buffer usage of each syntax form
    (`::fill` / `::use` / `::lastuse` chains of up to three instructions on buffers a, b and b0-b3) (`tcgen05`). The data path layouts are read from the
    ISA's figures (the published images). Where the text leaves part of a form open, the operands are chosen so
    that the open part cannot change the result, and only what the text fixes is checked: `.cta_group::2` (Layouts
    A, B and C; every row of A and every column of B the same in both CTAs, as the text does not say how A and B are
    split between the pair) with collectors, `.ashift`, disable-output-lane (both halves of the 8-word vector the
    same), `.sp`, `::ti16`, `.decompress::lut::b` and `.block_scale`; `.decompress::lut::b` (every entry of a slice's
    lookup table one value, so the index bit order does not matter), also with `.block_scale`; `.ashift` with
    `::lastuse` of a buffer an instruction without `.ashift` filled (every row of A the same); the zero-column mask's
    Column Shift with Non-Zero Mask 0 (Example 4: B's columns shift .. shift + N - 1).
  - `gen_tcmmabs.py`: block-scaled `tcgen05.mma` (`.kind::mxf8f6f4` with every FP8 / FP6 / FP4 type pair, Dense K = 32
    and 64; `.kind::mxf4` and `::mxf4nvf4` with K = 64 / 96 / 128, every `.scale_vectorsize`, scale types UE8M0, UE4M3,
    UE5M3, every Scale Factor A / B ID, the 32- and 128-lane scale A layouts), FP4 / FP6 packing in shared and tensor
    memory as Figures 202-210 give it, values whose sums are exact in f32; `.kind::f8f6f4` with the FP6 / FP4 types
    (assuming `.kind::mxf8f6f4`'s containers, which the text gives only under that kind); `.sp` with
    `.kind::mxf8f6f4` FP8 and `.kind::mxf4*` SparsityVersion v0; SparsityVersion v1 (2:4, Sparse K = 128 and 192, one
    metadata index per row) and FP4 / FP6 A under `.kind::mxf8f6f4` / `::f8f6f4` `.sp` (2:4, a constant A whose bytes
    read the same under any packing) (`tcgen05`).
  - `gen_fabric.py`: the fabric instructions of 9.7.11 (`fabric`): `try_get`, `try_put` (`.multimem`, `.cp_mask`,
    `.counted::bytes`), `try_red` and `try_pullred` in every `.redOp` / type of their templates (`.acc::f16`,
    `.acc::f32`), `try_atom` (`.b128` `exch` / `cas`, `f16x2` / `bf16x2` lanes), `fabric.submit` (`.op_restrict::fetching`,
    `.commit_group`) with `fabric.wait.sync_restrict::read N` and the deprecated `::reads`, and the tensor forms of rank
    1 to 5 with `.override::global_address` alone or with `.override::global_dim` / `global_dim_stride`, `.multimem`
    and `.counted::bytes`. The host's logical endpoints are the harness directive `.fabric ID .size N { B0, ... }`
    (one buffer: unicast; several: the member devices of a multicast endpoint). Checked: the data, the complete-tx
    counts (bytes, or 16-byte units: one `arrive.expect_tx` of their sum, also for several kinds of operation on one
    mbarrier), the counters, and a report left unchanged by operations that succeed (predicate and value zero, the
    conditional phase advanced). The fabric-proxy fences of 9.7.15.4 (`fence.proxy.fabric::generic` /
    `generic::fabric` / `fabric::fabric` `.alias.acquire` / `.release.sys`) each sit between an access through the
    fabric proxy and one through the other proxy to the same bytes (the endpoint buffer's own address).
  - `gen_misc.py`: `brx.idx{.uni}` (guards, repeated targets, inside a called `.func`), `bra.uni` loops,
    `stacksave` / `stackrestore` / `alloca` in both types (`.u32` with `.address_size 32`), and `trace.mark` in
    every form with a `.metadata_section` (`ctl_brx`, `ctl_bra`, `stack`, `misc_trace`).
  - `gen_litmus.py`: memory-model litmus tests (`litmus`), from the tests of the PTX-formalization model
    (`tests/memmodel/*.litmus`, imported into `litmus.json` with `gen_litmus.py --import CHECKOUT`) and from
    `litmus/*.litmus` here. See "Memory ordering" below.

  A new generator is checked by corrupting its expected values: a copy of a case with one expected bit flipped must
  fail. Where it can, it is also checked against a broken implementation (for example `alloca` ignoring its
  alignment, `tensormap.replace` doing nothing, `tex` ignoring its offsets or LOD, `tld4` returning its footprint
  out of order, `mbarrier.arrive_drop` not lowering the expected count, a phase completing with transactions still
  pending, `match.sync.b64` comparing 32 bits, `bar.red` ignoring `!c`, `red.async` swapping its operands): the
  cases must then fail. When a broken implementation still passes, the generator is changed
  until the property is observable (for `tex`, offsets that keep the unoffset texel in range so clamping cannot hide
  them, and cube maps whose levels differ).
* `synqual.py` measures coverage against the ISA's syntax blocks (`isa_syntax.json`): every value of every
  qualifier set of every instruction template counts once (a template written with an opcode set, `vop`, counts once
  per opcode; a set standing for a chain of qualifiers, `.cp_qualifiers`, is written in place). Values that a
  Description forbids in their template are
  listed in its `EXCLUDED` table, with the reason, and are not counted. Forms whose effect the text does not give
  (`UNSPECIFIED`, empty now) would stay counted as not covered and be listed with the reason; where the text leaves
  part of a form open, the cases choose operands that make that part moot instead (the `.cta_group::2` split of A
  and B, the bit order of `.decompress::lut::b`'s indices, and the scale shape of `.block32` / `.block16` at K = 128,
  which Table 68 gives as M x 4 / M x 8 and the text calls an alias of `.scale_vec::2X` / `::4X`, M x 2 / M x 4: those
  cases give every factor of a row of scale_A, and of a column of scale_B, the same value). A set named by a chain of qualifiers (`.sem.sco =
  { .relaxed.sys }`) is one set; a value may itself be a chain (`.async.global` of fence's `.proxykind`), and a
  template need not have operands (`fence{.sem}.scope;`). Optional sub-qualifiers (`.shared{::cta}`) and optional
  alternatives (`madc{.hi,.lo}`) are sets of their own, three misprints of the syntax blocks are read as meant
  (`{.abs.}`, `.oob.{relu}`, `. vec_16_bit`), and a template line still not read is reported, never dropped
  silently. A set of
  sub-qualifiers (`.collector::buffer_a::op` with `::buffer_a = { ::a }`, `::op = { ::fill, ... }`) is expanded into
  each of its values. `python3 synqual.py --list` prints what no case uses. A set defined twice in one block (9.7.18.8.3's
  `.num`, for tcgen05.ld and again for `.spcompress`) is read in the group of templates it follows, bare templates
  (`brkpt;`, `exit;`, `trap;`) are read, footnote marks (`.64x128b**`) are not part of a value, and a value of a set
  some template uses that still cannot be read is reported.
  `python3 synqual.py --conform` checks the converse: every distinct instruction of every case (24034) is a form of
  some template, with no value its Description forbids there. `run.py` runs it after generating, with
  `featcov.py --targets`. It found dense `wgmma` with `.u8` / `.s8` at N = 240 and 256: the syntax block of 9.7.17.5.2
  ends that `.shape` set at `.m64n224k32`, while the table of 9.7.17.2 goes on to `.m64n256k32`. The cases now use only
  the shapes both give (sparse integer `wgmma`, where both go to N = 256, keeps them).
* `featcov.py` measures coverage against the rows of the ISA's "PTX ISA Notes" / "Target ISA Notes" (`isa94_forms.json`:
  each row an instruction form, a pattern over qualifiers, types and operands, with the PTX ISA version and targets
  that introduced it). Rows that are not forms of the syntax (a Note naming another form's qualifier, a set's name)
  are listed in `NOT_FORMS` with the reason and not counted; a pattern naming a qualifier set (`op_restrict`) matches
  its values, and ld's `[a].unified` counts as the `.unified` qualifier. All 799 current forms are covered.
  `python3 featcov.py --targets` checks every case's `.version` and `.target` against every row its instructions
  match, with the rules of 11.1.2: a plain `sm_N` feature is in every later target, an `a` feature on that target
  only, an `f` feature on the `f` and `a` targets of the same family (Table 70) from that target on, and the target
  string itself must exist at the module's version. The special registers (chapter 10), the directives (chapter 11)
  and the variable attributes (5.4.8) are checked the same way, from a table of their Notes (`OTHER_REQS`).
  `run.py` runs it after generating and stops if a case fails it.
  What it changed in the cases: the cvt forms with `.pzo`, `.scaled::n1::ue8m0`, `.ue5m3x2` or `.rz` to an FP8 / FP6 /
  FP4 pair, the mixed `.f16x2` / `.bf16x2` / `.f32x2` add / sub / mul / fma, set with packed integer types and
  `applypriority.async.bulk` are on sm_107f; `ldmatrix.m8n16.s8.s4` on sm_100f (the Notes give `.s8.s4` sm_90a, but
  `.m8n16` not); `tcgen05.shift` on an `a` target; mad.f32 without a rounding modifier, which "is required ... for
  sm_20 and higher targets", on `.target sm_13` (PTX ISA 2.3, no `cvta`: sm_1x has no generic addresses); the
  altfp NaN checks without `set.u8x4` (sm_107f's, where the altfp forms, sm_100a / sm_103a's, are not); the
  tcgen05.mma rcommit cases with `.kind::tf32` instead of `.kind::i8` (sm_100a / sm_110a only); and the block-scaled
  cases that need an sm_107 feature take the `.block16` / `.block32` alias of their `.scale_vec::NX` (which "requires
  sm_100a"), or are not made where Table 68 has none (K = 96, 128): no target allows both; `sreg_smem_sizes` (which
  reads `%aggr_smem_size`) is PTX ISA 8.1, sm_90.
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
  - the directives of chapter 11 (batch 12): `.func` without a parameter list, `.noreturn`, `.abi_preserve` /
    `.abi_preserve_control` (on functions and `.callprototype`), `.language`, `.alias`, `.weak` and `.common`
    variables, `.calltargets`, `.pragma "nounroll"`, debug sections and `.loc` with `inlined_at`,
    `.maxntid` / `.reqntid` / `.minnctapersm` / `.maxnctapersm` / `.minperctamemory`, and the cluster directives
    (`.reqnctapercluster`, `.explicitcluster`, `.maxclusterrank`, `.blocksareclusters`). Launches the directives
    forbid must fail (`// expect-launch-error:`): a block other than `.reqntid`'s, more threads than `.maxntid`, and
    an `.explicitcluster` kernel launched without cluster dimensions.
  - the special registers of chapter 10 (batch 13), each checked against what the ISA guarantees where it leaves the
    value to the implementation: `%lanemask_*`, `%warpid` / `%nwarpid`, `%smid` / `%nsmid`, `%gridid` (one value per
    launch, a 32-bit read its low half), `%is_explicit_cluster` and `%cluster_ctaid` / `%cluster_nctaid` in 1-D and
    2-D clusters, `%clock_hi`, `%pm*` and `%pm*_64`, `%envreg*`, `%globaltimer_lo` / `_hi`, the shared memory sizes
    and reserved offsets, `%current_graph_exec` and `%locality_domain_*`.
  - a module for the debug platform (batch 14, `dbg_build_shape`): `.target sm_80, debug`, `.file` / `.loc` with
    `function_name` and `inlined_at`, the DWARF `.section` forms, and an unoptimized build's shape (a `.local` stack
    frame, generic loads and stores through it, a `.func` called inside a `{ .param ... }` block), run and checked.
  - the forms of `membar` / `fence` (batch 15): one lane per bi-directional proxy fence (`fence.proxy.proxykind`,
    `.proxykind.sem.scope`, `membar.proxy.proxykind`) between a generic write and an access through the async proxy
    or an aliased address (`proxy_fence_forms`); and the patterns of the ISA's examples between two warps
    (`sync_restrict_fences`): `fence.release.sync_restrict::shared::cta` / `fence.acquire.sync_restrict::shared::cluster`
    with relaxed `.cluster` mbarrier arrives and waits, the same with `fence.proxy.async::generic` and a bulk copy,
    the read-only releases (`.sync_restrict::shared::cluster::read`, `fence.alias.sync_restrict::read`) before data is
    overwritten, message passing with the `.sem` / `.scope` fences and `membar.sys`, `barrier.cluster.arrive.relaxed`
    and `ret.uni`.
  - forms whose templates `synqual.py` had not been reading (batch 16): `cp.async` in all 32 qualifier combinations
    (src-size, ignore-src, `cp.async.mbarrier.arrive{.noinc}.shared::cta`); `redux.sync.min` / `max{.abs}{.NaN}.f32`
    (signed zeros, NaN inputs, partial masks); `fma.rn.oob{.relu}` in its four types on operands from a tensor load
    with OOB-NaN fill (the OOB NaN's encoding is not needed); `get_first_ctaid::x` / `::y` / `::z` in a 3-D
    work-stealing grid; the `.unified` / `.managed` attributes with `ld ... [a].unified`.

`coverage.py` lists the instructions of the PTX ISA chapter by chapter (9.7.1 to 9.7.21), the special registers of
chapter 10 and the directives of chapter 11, and reports which ones no case uses. At present every one is used,
except `@@DWARF`: PTX ISA 2.0 deprecated it, and it is kept only for legacy 1.x code.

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

The `litmus` cases test the ordering itself. Each one comes from a litmus test of chapter 8. The import step runs the
model's checker (`scripts/ptxmm.py` of PTX-formalization) and stores every outcome the model allows, and whether the
test's own condition holds, in `litmus.json`. The case runs the test 4096 times (64 groups of 64 threads, 32 runs
each, every run on its own locations). A third kernel checks that each run's registers are one of the allowed
outcomes. If a run is not, the case fails and names the run. A test that fits in one CTA (the `_cta1` variants put
all its threads in CTA 0) starts each run at a rendezvous: its threads spin until all of them have arrived, so they
race each other.

- Data races are undefined in PTX. Where the model finds a race in an execution, the values of that execution's
  weak loads, the final values of its weak stores, and the values computed from them may be anything (`*` in the
  case header). A test that forbids an outcome which those wildcards would then allow checks nothing, so it is
  skipped (`skipped` in `litmus.json`, with the reason). So are tests that need aliases, proxies, `bar.arrive` or
  conditional barriers. `litmus/race_free.litmus` holds race-free versions of the skipped store-buffering,
  2+2W and message-passing tests, so the fences in them are tested.
- Each case also requires its fences in its AIR: `air-require` counts `@air.atomic.fence` calls, at least one for
  each `fence`, release, acquire or acq_rel instruction.
- The tests detect real reorderings only where this device can show them. It runs the CTAs of a launch one after
  another, so the tests across CTAs see one interleaving only; the `_cta1` variants run the same threads within one
  CTA. On x86 the only reordering is a store moving after a later load (store buffering): the SB tests without
  `fence.sc` show r0 = r1 = 0 in about 2% of runs, and with `fence.sc` never. Deleting the `fence.sc` of
  `SB_relaxed_fence_sc_cta1` makes it fail (about 60 of 4096 runs) and fail its AIR requirement, and so does removing an outcome that the runs show
  from the expectations. Other missing fences (message passing, load buffering) do not show here, only through the
  AIR requirement. A Metal GPU can show them.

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
