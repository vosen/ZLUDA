#!/usr/bin/env python3
"""Generates kernels.mlir: the device code of ZLUDA's cuSPARSE for Apple GPUs, in MLIR's GPU dialect.

Compiled like cuBLAS's kernels (blas/build.sh): the LLVM fork's MLIR, GPU -> AIR -> an AGX object, see
sparse/build.sh and build.rs. Instantiated for f32 (prefix s) and f64 (prefix d, emulated by llvm-air2agx).

Every sparse operand is a CSR view (row offsets, column indices, values) with 32-bit indices: CSR as given, CSC
and the transposes as the CSR of the transpose, COO through a CSR structure, the views src/sparse.rs builds. A view
may reach its values through a permutation (perm[k] is the value of entry k; usep = 0: the identity).

* {p}csrmv: y = alpha A x + beta y, one thread per row, the row's entries in order (deterministic). beta = 0 does
  not read y. Vectors are (pointer, offset, increment).
* {p}csrmv_l{2,4,8,16,32}: the same with a cluster of lanes per row (the host picks the size from the average
  row length), the cluster's partial sums reduced in a fixed order.
* {p}csrmm: C = alpha A B + beta C, one thread per element of C (adjacent threads along a row of C when cf, the
  host's default: the row of A shared; else along a column); B and C are dense with explicit row and column
  strides (either order, op(B) as swapped strides).
* {p}sptrsv, {p}sptrsv1, {p}sptrsv1s, {p}sptrsvc: levels of a sparse triangular solve (SpSV, SpSM), the level
  sets src/sparse/trsv.rs's analysis builds (sptrsv1 pipelined, for levels of at most a workgroup's items; sptrsv1s
  with SIMD-group barriers; sptrsvc a chain of one-row levels, a thread per column without barriers).
* {p}spgemm: SpGEMM's numeric phase (src/sparse/spgemm.rs), a thread per entry of C.
* {p}sddmm, {p}sddmm_l{4,8,16,32}: SDDMM (src/sparse/sddmm.rs), a thread or a cluster of lanes per entry of C.
* gen_extra.py: sparse vector operations (Axpby, Gather, Scatter, SpVV) and format conversions (Csr2cscEx2,
  SparseToDense, DenseToSparse), for s/d/c/z values and 32/64-bit indices.

  gen_kernels.py > kernels.mlir   (build.sh runs it)
"""
import os
import re
import sys

TYPES = {"s": "f32", "d": "f64"}


def hdr():
    return "module attributes {gpu.container_module} {\n  gpu.module @zluda_sparse [#air.target<chip = \"agx-g14c\">] {\n"


def ftr():
    return "  }\n}\n"


def gid():
    return """      %bid = gpu.block_id x
      %bdim = gpu.block_dim x
      %tid = gpu.thread_id x
      %gdim = gpu.grid_dim x
      %b0 = arith.muli %bid, %bdim : index
      %gi = arith.addi %b0, %tid : index
      %gn = arith.muli %gdim, %bdim : index
      %i = arith.index_cast %gi : index to i32
      %stride = arith.index_cast %gn : index to i32
"""


def ld(name, mem, idx, t, ind="        "):
    return "{ind}%{n}_x = arith.index_cast {idx} : i32 to index\n{ind}%{n} = memref.load %{m}[%{n}_x] : memref<?x{t}, 1>\n".format(
        ind=ind, n=name, idx=idx, m=mem, t=t)


def row_sum(t, xexpr):
    """%acc = sum over the entries of row %r of value * operand(column); xexpr(col_var) -> lines loading %xv"""
    return """        %r1 = arith.addi %r, %c1 : i32
{p0}{p1}        %k0 = arith.subi %rp0, %base : i32
        %k1 = arith.subi %rp1, %base : i32
        %acc = scf.for %k = %k0 to %k1 step %c1 iter_args(%a = %zero) -> ({t}) : i32 {{
{ci}          %col = arith.subi %ci0, %base : i32
          %vk = scf.if %usep -> (i32) {{
{pk}            scf.yield %pk : i32
          }} else {{
            scf.yield %k : i32
          }}
{av}{xv}          %a2 = math.fma %av, %xv, %a : {t}
          scf.yield %a2 : {t}
        }}
""".format(t=t, p0=ld("rp0", "rowptr", "%r", "i32"), p1=ld("rp1", "rowptr", "%r1", "i32"),
           ci=ld("ci0", "colind", "%k", "i32", "          "), pk=ld("pk", "perm", "%k", "i32", "            "),
           av=ld("av", "vals", "%vk", t, "          "), xv=xexpr)


def csrmv(p, t):
    xv = """          %xm = arith.muli %col, %xi : i32
          %xa = arith.addi %xo, %xm : i32
""" + ld("xv", "x", "%xa", t, "          ")
    return """    gpu.func @{p}csrmv(%rows: i32, %alpha: {t}, %beta: {t}, %rowptr: memref<?xi32, 1>, %colind: memref<?xi32, 1>, %vals: memref<?x{t}, 1>, %perm: memref<?xi32, 1>, %usepi: i32, %base: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %zero = arith.constant 0.0 : {t}
      %usep = arith.cmpi ne, %usepi, %c0 : i32
      %bz = arith.cmpf oeq, %beta, %zero : {t}
      scf.for %r = %i to %rows step %stride : i32 {{
{sum}        %ym = arith.muli %r, %yi : i32
        %ya = arith.addi %yo, %ym : i32
        %yx = arith.index_cast %ya : i32 to index
        %ax = arith.mulf %alpha, %acc : {t}
        %res = scf.if %bz -> ({t}) {{
          scf.yield %ax : {t}
        }} else {{
          %yv = memref.load %y[%yx] : memref<?x{t}, 1>
          %by = math.fma %beta, %yv, %ax : {t}
          scf.yield %by : {t}
        }}
        memref.store %res, %y[%yx] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), sum=row_sum(t, xv))


def csrmm(p, t):
    xv = """          %bm0 = arith.muli %col, %brs : i32
          %bm1 = arith.muli %c, %bcs : i32
          %bm2 = arith.addi %bm0, %bm1 : i32
""" + ld("xv", "b", "%bm2", t, "          ")
    return """    gpu.func @{p}csrmm(%rows: i32, %n: i32, %alpha: {t}, %beta: {t}, %rowptr: memref<?xi32, 1>, %colind: memref<?xi32, 1>, %vals: memref<?x{t}, 1>, %perm: memref<?xi32, 1>, %usepi: i32, %base: i32, %b: memref<?x{t}, 1>, %brs: i32, %bcs: i32, %cm: memref<?x{t}, 1>, %crs: i32, %ccs: i32, %cfi: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %zero = arith.constant 0.0 : {t}
      %usep = arith.cmpi ne, %usepi, %c0 : i32
      %bz = arith.cmpf oeq, %beta, %zero : {t}
      %total = arith.muli %rows, %n : i32
      %cf = arith.cmpi ne, %cfi, %c0 : i32
      scf.for %g = %i to %total step %stride : i32 {{
        %r, %c = scf.if %cf -> (i32, i32) {{
          %rr = arith.divui %g, %n : i32
          %cc = arith.remui %g, %n : i32
          scf.yield %rr, %cc : i32, i32
        }} else {{
          %rr = arith.remui %g, %rows : i32
          %cc = arith.divui %g, %rows : i32
          scf.yield %rr, %cc : i32, i32
        }}
{sum}        %cm0 = arith.muli %r, %crs : i32
        %cm1 = arith.muli %c, %ccs : i32
        %ca = arith.addi %cm0, %cm1 : i32
        %cx = arith.index_cast %ca : i32 to index
        %ax = arith.mulf %alpha, %acc : {t}
        %res = scf.if %bz -> ({t}) {{
          scf.yield %ax : {t}
        }} else {{
          %cv = memref.load %cm[%cx] : memref<?x{t}, 1>
          %bc = math.fma %beta, %cv, %ax : {t}
          scf.yield %bc : {t}
        }}
        memref.store %res, %cm[%cx] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), sum=row_sum(t, xv))


def dcopy(p, t):
    """y[r, c] = x[r, c] over a rows x cols dense matrix with arbitrary strides; thread g -> (g % rows, g / rows),
    so the column-major side is the coalesced one (SpMM layout changes)"""
    return """    gpu.func @{p}dcopy(%rows: i32, %cols: i32, %x: memref<?x{t}, 1>, %xrs: i32, %xcs: i32, %y: memref<?x{t}, 1>, %yrs: i32, %ycs: i32) kernel {{
{gid}      %total = arith.muli %rows, %cols : i32
      scf.for %g = %i to %total step %stride : i32 {{
        %r = arith.remui %g, %rows : i32
        %c = arith.divui %g, %rows : i32
        %x0 = arith.muli %r, %xrs : i32
        %x1 = arith.muli %c, %xcs : i32
        %xa = arith.addi %x0, %x1 : i32
        %y0 = arith.muli %r, %yrs : i32
        %y1 = arith.muli %c, %ycs : i32
        %ya = arith.addi %y0, %y1 : i32
{xv}        %yx = arith.index_cast %ya : i32 to index
        memref.store %xv, %y[%yx] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), xv=ld("xv", "x", "%xa", t))


def csrmv_vec(p, t, L):
    """{p}csrmv_l{L}: csrmv with a cluster of L lanes (a power of two, 2 .. 32) per row: lane q takes the row's
    entries q, q + L, ... (adjacent lanes, adjacent entries), the partial sums reduced over the cluster (a fixed
    order: deterministic), the first lane storing. Every lane of a cluster runs the same rows."""
    lg = L.bit_length() - 1
    return """    gpu.func @{p}csrmv_l{L}(%rows: i32, %alpha: {t}, %beta: {t}, %rowptr: memref<?xi32, 1>, %colind: memref<?xi32, 1>, %vals: memref<?x{t}, 1>, %perm: memref<?xi32, 1>, %usepi: i32, %base: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %cL = arith.constant {L} : i32
      %clg = arith.constant {lg} : i32
      %cm = arith.constant {Lm} : i32
      %zero = arith.constant 0.0 : {t}
      %usep = arith.cmpi ne, %usepi, %c0 : i32
      %bz = arith.cmpf oeq, %beta, %zero : {t}
      %lane = arith.andi %i, %cm : i32
      %r0 = arith.shrui %i, %clg : i32
      %rstep = arith.shrui %stride, %clg : i32
      %first = arith.cmpi eq, %lane, %c0 : i32
      scf.for %r = %r0 to %rows step %rstep : i32 {{
        %r1 = arith.addi %r, %c1 : i32
{p0}{p1}        %k00 = arith.subi %rp0, %base : i32
        %k0 = arith.addi %k00, %lane : i32
        %k1 = arith.subi %rp1, %base : i32
        %part = scf.for %k = %k0 to %k1 step %cL iter_args(%a = %zero) -> ({t}) : i32 {{
{ci}          %col = arith.subi %ci0, %base : i32
          %vk = scf.if %usep -> (i32) {{
{pk}            scf.yield %pk : i32
          }} else {{
            scf.yield %k : i32
          }}
{av}          %xm = arith.muli %col, %xi : i32
          %xa = arith.addi %xo, %xm : i32
{xv}          %a2 = math.fma %av, %xv, %a : {t}
          scf.yield %a2 : {t}
        }}
        %acc = gpu.subgroup_reduce add %part cluster(size = {L}) : ({t}) -> {t}
        scf.if %first {{
          %ym = arith.muli %r, %yi : i32
          %ya = arith.addi %yo, %ym : i32
          %yx = arith.index_cast %ya : i32 to index
          %ax = arith.mulf %alpha, %acc : {t}
          %res = scf.if %bz -> ({t}) {{
            scf.yield %ax : {t}
          }} else {{
            %yv = memref.load %y[%yx] : memref<?x{t}, 1>
            %by = math.fma %beta, %yv, %ax : {t}
            scf.yield %by : {t}
          }}
          memref.store %res, %y[%yx] : memref<?x{t}, 1>
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, L=L, lg=lg, Lm=L - 1, gid=gid(), p0=ld("rp0", "rowptr", "%r", "i32"),
           p1=ld("rp1", "rowptr", "%r1", "i32"), ci=ld("ci0", "colind", "%k", "i32", "          "),
           pk=ld("pk", "perm", "%k", "i32", "            "), av=ld("av", "vals", "%vk", t, "          "),
           xv=ld("xv", "x", "%xa", t, "          "))


# f64: math.fma as mulf + addf (each a soft-float operation; the fma's 106-bit product and variable addend cost
# more than the two)
FMA64 = re.compile(r"^( *)(%[\w.]+) = math.fma (%[\w.#]+), (%[\w.#]+), (%[\w.#]+) : f64$", re.M)


def sptrsv(p, t):
    """{p}sptrsv: levels l0 .. l0 + nlev of a sparse triangular solve (SpSV / SpSM). The rows are numbered in level
    order (slots): level l is slots levptr[l] .. levptr[l + 1], each depending only on earlier levels; slot q is row
    rows[q], its strict triangle colind / svals[rowptr[q] .. rowptr[q + 1]] and its diagonal dvals[q] (1 with unit,
    0 when missing), all gathered by the host in slot order, so a level's critical path is slot -> rowptr ->
    colind -> y (a row's own row index, x and diagonal load beside it). For every slot of a level and column c:
    y(r, c) = (alpha x(r, c) - sum_k svals[k] y(colind[k], c)) / dvals[q]. One thread per (slot, column); a barrier
    (device memory ordered) between levels, so a launch of several levels is one workgroup."""
    return """    gpu.func @{p}sptrsv(%nlev: i32, %levptr: memref<?xi32, 1>, %rows: memref<?xi32, 1>, %rowptr: memref<?xi32, 1>, %colind: memref<?xi32, 1>, %svals: memref<?x{t}, 1>, %dvals: memref<?x{t}, 1>, %alpha: {t}, %ncol: i32, %x: memref<?x{t}, 1>, %xrs: i32, %xcs: i32, %y: memref<?x{t}, 1>, %yrs: i32, %ycs: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      scf.for %l = %c0 to %nlev step %c1 : i32 {{
        %l1 = arith.addi %l, %c1 : i32
{lo}{hi}        %nr = arith.subi %hi, %lo : i32
        %cnt = arith.muli %nr, %ncol : i32
        scf.for %g = %i to %cnt step %stride : i32 {{
          %q0 = arith.divui %g, %ncol : i32
          %c = arith.remui %g, %ncol : i32
          %q = arith.addi %lo, %q0 : i32
          %q1 = arith.addi %q, %c1 : i32
{k0}{k1}{r}{dv}          %xr = arith.muli %r, %xrs : i32
          %xc = arith.muli %c, %xcs : i32
          %xa = arith.addi %xr, %xc : i32
{xv}          %s0 = arith.mulf %alpha, %xv : {t}
          %yc = arith.muli %c, %ycs : i32
          %acc = scf.for %k = %k0 to %k1 step %c1 iter_args(%a = %s0) -> ({t}) : i32 {{
{col}{av}            %yr = arith.muli %col, %yrs : i32
            %ya0 = arith.addi %yr, %yc : i32
{yv}            %nav = arith.negf %av : {t}
            %a2 = math.fma %nav, %yv, %a : {t}
            scf.yield %a2 : {t}
          }}
          %res = arith.divf %acc, %dv : {t}
          %yr0 = arith.muli %r, %yrs : i32
          %yo = arith.addi %yr0, %yc : i32
          %yox = arith.index_cast %yo : i32 to index
          memref.store %res, %y[%yox] : memref<?x{t}, 1>
        }}
        gpu.barrier
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), lo=ld("lo", "levptr", "%l", "i32"), hi=ld("hi", "levptr", "%l1", "i32"),
           k0=ld("k0", "rowptr", "%q", "i32", "          "), k1=ld("k1", "rowptr", "%q1", "i32", "          "),
           r=ld("r", "rows", "%q", "i32", "          "), dv=ld("dv", "dvals", "%q", t, "          "),
           xv=ld("xv", "x", "%xa", t, "          "), col=ld("col", "colind", "%k", "i32", "            "),
           av=ld("av", "svals", "%k", t, "            "), yv=ld("yv", "y", "%ya0", t, "            "))


def sptrsv1(p, t, sg=False):
    """{p}sptrsv1: {p}sptrsv for runs of levels of at most a workgroup's items each (one per thread, one workgroup),
    software-pipelined on per-slot data the host flattened (slot q: rows[q], rowptr[q .. q + 1], its first strict
    entry's column f0col[q] and value f0val[q], the diagonal dvals[q], and x gathered as xs[q ncol + c]): before each
    level's barrier a thread loads its item of the next level in one hop (and the level bounds one level further
    ahead), since the barrier waits for every load in flight; after the barrier the critical path is y(f0col) -> the
    rest of the row -> the store. Bidiagonal 4000 (a level per row): 3092.5 us unpipelined, 2492.5 pipelined over
    the analysis' arrays (four dependent loads a level), 1653.3 on these (y in threadgroup memory as well, its
    barriers fencing threadgroup memory only: 1711.5), 1605.5 with SIMD-group barriers (sg).
    sg: {p}sptrsv1s, for a workgroup of one SIMD group (levels of at most 32 items): SIMD-group barriers."""
    T = "i32, i32, i32, i32, {t}, {t}, i32, {t}, i32".format(t=t)

    def pre(n, lo, hi, ind):
        """lines loading the item of the level of slots [lo, hi) into %{n}_v (row, column, k0, k1, diagonal, x, first
        column, first value, valid)"""
        return """{ind}%{n}_nr = arith.subi {hi}, {lo} : i32
{ind}%{n}_cnt = arith.muli %{n}_nr, %ncol : i32
{ind}%{n}_ok = arith.cmpi slt, %i, %{n}_cnt : i32
{ind}%{n}_v:9 = scf.if %{n}_ok -> ({T}) {{
{ind}  %{n}_q0 = arith.divui %i, %ncol : i32
{ind}  %{n}_c = arith.remui %i, %ncol : i32
{ind}  %{n}_q = arith.addi {lo}, %{n}_q0 : i32
{ind}  %{n}_q1 = arith.addi %{n}_q, %c1 : i32
{ind}  %{n}_qn = arith.muli %{n}_q, %ncol : i32
{ind}  %{n}_xa = arith.addi %{n}_qn, %{n}_c : i32
{k0}{k1}{r}{dv}{xv}{fc}{fv}{ind}  scf.yield %{n}_r, %{n}_c, %{n}_k0, %{n}_k1, %{n}_dv, %{n}_xv, %{n}_fc, %{n}_fv, %c1 : {T}
{ind}}} else {{
{ind}  scf.yield %c0, %c0, %c0, %c0, %one, %zero, %c0, %zero, %c0 : {T}
{ind}}}
""".format(n=n, lo=lo, hi=hi, ind=ind, T=T,
           k0=ld(n + "_k0", "rowptr", "%" + n + "_q", "i32", ind + "  "),
           k1=ld(n + "_k1", "rowptr", "%" + n + "_q1", "i32", ind + "  "),
           r=ld(n + "_r", "rows", "%" + n + "_q", "i32", ind + "  "),
           dv=ld(n + "_dv", "dvals", "%" + n + "_q", t, ind + "  "),
           xv=ld(n + "_xv", "xs", "%" + n + "_xa", t, ind + "  "),
           fc=ld(n + "_fc", "f0col", "%" + n + "_q", "i32", ind + "  "),
           fv=ld(n + "_fv", "f0val", "%" + n + "_q", t, ind + "  "))

    args = ("%nlev: i32, %levptr: memref<?xi32, 1>, %rows: memref<?xi32, 1>, %rowptr: memref<?xi32, 1>, "
            "%colind: memref<?xi32, 1>, %svals: memref<?x{t}, 1>, %dvals: memref<?x{t}, 1>, %f0col: memref<?xi32, 1>, "
            "%f0val: memref<?x{t}, 1>, %xs: memref<?x{t}, 1>, %alpha: {t}, %ncol: i32, %y: memref<?x{t}, 1>, "
            "%yrs: i32, %ycs: i32").format(t=t)
    common = """      %tidx = gpu.thread_id x
      %i = arith.index_cast %tidx : index to i32
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %c3 = arith.constant 3 : i32
      %zero = arith.constant 0.0 : {t}
      %one = arith.constant 1.0 : {t}
""".format(t=t)
    head = """    gpu.func @{p}sptrsv1{sfx}({args}) kernel {{
{common}""".format(p=p, sfx="s" if sg else "", args=args, common=common)

    def yload(name, colv, ind):
        return """{ind}%{n}_r = arith.muli {col}, %yrs : i32
{ind}%{n}_a = arith.addi %{n}_r, %yc : i32
{ind}%{n}_x = arith.index_cast %{n}_a : i32 to index
{ind}%{n} = memref.load %y[%{n}_x] : memref<?x{t}, 1>
""".format(ind=ind, n=name, col=colv, t=t)
    bar = "gpu.barrier scope <subgroup>" if sg else "gpu.barrier"
    return head + """      %lo0_x = arith.index_cast %c0 : i32 to index
      %lo0 = memref.load %levptr[%lo0_x] : memref<?xi32, 1>
      %hi0_x = arith.index_cast %c1 : i32 to index
      %hi0 = memref.load %levptr[%hi0_x] : memref<?xi32, 1>
      %two = arith.cmpi sgt, %nlev, %c1 : i32
      %hi1i = scf.if %two -> (i32) {{
        %h_x = arith.index_cast %c2 : i32 to index
        %h = memref.load %levptr[%h_x] : memref<?xi32, 1>
        scf.yield %h : i32
      }} else {{
        scf.yield %hi0 : i32
      }}
{pre0}      %fin:11 = scf.for %l = %c0 to %nlev step %c1 iter_args(%r = %a_v#0, %c = %a_v#1, %k0 = %a_v#2, %k1 = %a_v#3, %dv = %a_v#4, %xv = %a_v#5, %col0 = %a_v#6, %av0 = %a_v#7, %ok = %a_v#8, %lo1 = %hi0, %hi1 = %hi1i) -> ({T}, i32, i32) : i32 {{
        %valid = arith.cmpi ne, %ok, %c0 : i32
        scf.if %valid {{
          %yc = arith.muli %c, %ycs : i32
          %s0 = arith.mulf %alpha, %xv : {t}
          %has = arith.cmpi slt, %k0, %k1 : i32
          %s1 = scf.if %has -> ({t}) {{
{y0}            %nav0 = arith.negf %av0 : {t}
            %f0 = math.fma %nav0, %y0, %s0 : {t}
            scf.yield %f0 : {t}
          }} else {{
            scf.yield %s0 : {t}
          }}
          %k0n = arith.addi %k0, %c1 : i32
          %acc = scf.for %k = %k0n to %k1 step %c1 iter_args(%a = %s1) -> ({t}) : i32 {{
{col}{av}{yv}            %nav = arith.negf %av : {t}
            %a2 = math.fma %nav, %yv, %a : {t}
            scf.yield %a2 : {t}
          }}
          %res = arith.divf %acc, %dv : {t}
          %yr0 = arith.muli %r, %yrs : i32
          %yo = arith.addi %yr0, %yc : i32
          %yox = arith.index_cast %yo : i32 to index
          memref.store %res, %y[%yox] : memref<?x{t}, 1>
        }}
        %ln = arith.addi %l, %c1 : i32
        %more = arith.cmpi slt, %ln, %nlev : i32
        %nx:9 = scf.if %more -> ({T}) {{
{pren}          scf.yield %b_v#0, %b_v#1, %b_v#2, %b_v#3, %b_v#4, %b_v#5, %b_v#6, %b_v#7, %b_v#8 : {T}
        }} else {{
          scf.yield %c0, %c0, %c0, %c0, %one, %zero, %c0, %zero, %c0 : {T}
        }}
        %l2 = arith.addi %l, %c2 : i32
        %more2 = arith.cmpi slt, %l2, %nlev : i32
        %hi2 = scf.if %more2 -> (i32) {{
          %l3 = arith.addi %l, %c3 : i32
          %h2_x = arith.index_cast %l3 : i32 to index
          %h2 = memref.load %levptr[%h2_x] : memref<?xi32, 1>
          scf.yield %h2 : i32
        }} else {{
          scf.yield %hi1 : i32
        }}
        {bar}
        scf.yield %nx#0, %nx#1, %nx#2, %nx#3, %nx#4, %nx#5, %nx#6, %nx#7, %nx#8, %hi1, %hi2 : {T}, i32, i32
      }}
      gpu.return
    }}
""".format(t=t, T=T, pre0=pre("a", "%lo0", "%hi0", "      "), pren=pre("b", "%lo1", "%hi1", "          "),
           col=ld("col", "colind", "%k", "i32", "            "), av=ld("av", "svals", "%k", t, "            "),
           y0=yload("y0", "%col0", "            "), yv=yload("yv", "%col", "            "), bar=bar)


def sptrsvc(p, t, B=8, bi=False):
    """{p}sptrsvc: a chain of levels of one row each (slots q0 .. q0 + n, a level per slot), a thread per column of
    the right-hand side walking the slots in order: a row depends only on earlier rows of its own column, which the
    same thread stored, so no barrier is needed, and the previous row's result stays in a register (a bidiagonal or
    tridiagonal factor reads nothing else). The slots go B at a time: their data (same per-slot arrays as
    {p}sptrsv1) is loaded together, one memory latency for B rows, then the B rows are solved in turn; the last
    n mod B one at a time. Bidiagonal 4000: 1605.5 us with {p}sptrsv1s, 1011.7 a row at a time (the next row's data
    loaded ahead), 850.4 / 752.1 / 744.3 / 998.2 with B = 4 / 6 / 8 / 16 (each row guarded), 687.3 unguarded, 483.2
    with bi.
    bi: {p}sptrsvb, for a chain whose rows after the first have one strict entry each, in the previous row's
    column: no branches, only that entry's value read."""
    def yget(name, colv, ind, pr, py):
        return """{ind}%{n}_p = arith.cmpi eq, {col}, {pr} : i32
{ind}%{n} = scf.if %{n}_p -> ({t}) {{
{ind}  scf.yield {py} : {t}
{ind}}} else {{
{ind}  %{n}_r = arith.muli {col}, %yrs : i32
{ind}  %{n}_a = arith.addi %{n}_r, %yc : i32
{ind}  %{n}_x = arith.index_cast %{n}_a : i32 to index
{ind}  %{n}_v = memref.load %y[%{n}_x] : memref<?x{t}, 1>
{ind}  scf.yield %{n}_v : {t}
{ind}}}
""".format(ind=ind, n=name, col=colv, t=t, pr=pr, py=py)

    def block(pfx, nb, qv, pr, py, ind):
        """loads of slots qv .. qv + nb, then their rows in turn; returns (lines, last row, last result)"""
        out = []
        for j in range(nb):
            n = "%s%d" % (pfx, j)
            q = qv if j == 0 else "%" + n + "_q"
            if j:
                out.append("{ind}%{n}_q = arith.addi {qv}, %c{j} : i32\n".format(ind=ind, n=n, qv=qv, j=j))
            out.append("""{ind}%{n}_q1 = arith.addi {q}, %c1 : i32
{ind}%{n}_qn = arith.muli {q}, %ncol : i32
{ind}%{n}_xa = arith.addi %{n}_qn, %i : i32
{r}{k0}{k1}{dv}{xv}{fc}{fv}""".format(
                ind=ind, n=n, q=q,
                r=ld(n + "_r", "rows", q, "i32", ind), k0=ld(n + "_k0", "rowptr", q, "i32", ind),
                k1=ld(n + "_k1", "rowptr", "%" + n + "_q1", "i32", ind), dv=ld(n + "_dv", "dvals", q, t, ind),
                xv=ld(n + "_xv", "xs", "%" + n + "_xa", t, ind), fc=ld(n + "_fc", "f0col", q, "i32", ind),
                fv=ld(n + "_fv", "f0val", q, t, ind)))
        i2 = ind + "  "
        for j in range(nb):
            n = "%s%d" % (pfx, j)
            out.append("""{ind}%{n}_s0 = arith.mulf %alpha, %{n}_xv : {t}
{ind}%{n}_has = arith.cmpi slt, %{n}_k0, %{n}_k1 : i32
{ind}%{n}_s1 = scf.if %{n}_has -> ({t}) {{
{y0}{i2}%{n}_nfv = arith.negf %{n}_fv : {t}
{i2}%{n}_f0 = math.fma %{n}_nfv, %{n}_y0, %{n}_s0 : {t}
{i2}scf.yield %{n}_f0 : {t}
{ind}}} else {{
{ind}  scf.yield %{n}_s0 : {t}
{ind}}}
{ind}%{n}_k0n = arith.addi %{n}_k0, %c1 : i32
{ind}%{n}_acc = scf.for %{n}_k = %{n}_k0n to %{n}_k1 step %c1 iter_args(%{n}_a = %{n}_s1) -> ({t}) : i32 {{
{col}{av}{yv}{i2}%{n}_nav = arith.negf %{n}_av : {t}
{i2}%{n}_a2 = math.fma %{n}_nav, %{n}_yv, %{n}_a : {t}
{i2}scf.yield %{n}_a2 : {t}
{ind}}}
{ind}%{n}_res = arith.divf %{n}_acc, %{n}_dv : {t}
{ind}%{n}_yr0 = arith.muli %{n}_r, %yrs : i32
{ind}%{n}_yo = arith.addi %{n}_yr0, %yc : i32
{ind}%{n}_yox = arith.index_cast %{n}_yo : i32 to index
memref.store %{n}_res, %y[%{n}_yox] : memref<?x{t}, 1>
""".replace("\nmemref.store", "\n{ind}memref.store").format(
                ind=ind, i2=i2, n=n, t=t,
                y0=yget(n + "_y0", "%" + n + "_fc", i2, pr, py),
                col=ld(n + "_col", "colind", "%" + n + "_k", "i32", i2), av=ld(n + "_av", "svals", "%" + n + "_k", t, i2),
                yv=yget(n + "_yv", "%" + n + "_col", i2, pr, py)))
            pr, py = "%" + n + "_r", "%" + n + "_res"
        return "".join(out), pr, py

    def bblock(pfx, nb, qv, py, ind):
        """block() for the rows of a bidiagonal chain"""
        out = []
        for j in range(nb):
            n = "%s%d" % (pfx, j)
            q = qv if j == 0 else "%" + n + "_q"
            if j:
                out.append("{ind}%{n}_q = arith.addi {qv}, %c{j} : i32\n".format(ind=ind, n=n, qv=qv, j=j))
            out.append("""{ind}%{n}_qn = arith.muli {q}, %ncol : i32
{ind}%{n}_xa = arith.addi %{n}_qn, %i : i32
{r}{dv}{xv}{fv}""".format(ind=ind, n=n, q=q, r=ld(n + "_r", "rows", q, "i32", ind),
                          dv=ld(n + "_dv", "dvals", q, t, ind), xv=ld(n + "_xv", "xs", "%" + n + "_xa", t, ind),
                          fv=ld(n + "_fv", "f0val", q, t, ind)))
        for j in range(nb):
            n = "%s%d" % (pfx, j)
            out.append("""{ind}%{n}_s0 = arith.mulf %alpha, %{n}_xv : {t}
{ind}%{n}_nfv = arith.negf %{n}_fv : {t}
{ind}%{n}_s1 = math.fma %{n}_nfv, {py}, %{n}_s0 : {t}
{ind}%{n}_res = arith.divf %{n}_s1, %{n}_dv : {t}
{ind}%{n}_yr0 = arith.muli %{n}_r, %yrs : i32
{ind}%{n}_yo = arith.addi %{n}_yr0, %yc : i32
{ind}%{n}_yox = arith.index_cast %{n}_yo : i32 to index
{ind}memref.store %{n}_res, %y[%{n}_yox] : memref<?x{t}, 1>
""".format(ind=ind, n=n, t=t, py=py))
            py = "%" + n + "_res"
        return "".join(out), py

    consts = "".join("      %%c%d = arith.constant %d : i32\n" % (j, j) for j in range(2, B + 1))
    if bi:
        first, _, fy0 = block("u", 1, "%q0", "%cm1", "%zero", "        ")
        full, fy = bblock("s", B, "%q", "%py", "          ")
        one, oy = bblock("t", 1, "%q", "%py2", "          ")
        fr = orr = "%c0"
        start = "%q1"
        pre = first + "        %q1 = arith.addi %q0, %c1 : i32\n        %nb = arith.subi %n, %c1 : i32\n"
        init = "%c0, %py = " + fy0
    else:
        full, fr, fy = block("s", B, "%q", "%pr", "%py", "          ")
        one, orr, oy = block("t", 1, "%q", "%pr2", "%py2", "          ")
        start = "%q0"
        pre = "        %nb = arith.addi %n, %c0 : i32\n"
        init = "%cm1, %py = %zero"
    return """    gpu.func @{p}sptrsv{sfx}(%n: i32, %q0: i32, %rows: memref<?xi32, 1>, %rowptr: memref<?xi32, 1>, %colind: memref<?xi32, 1>, %svals: memref<?x{t}, 1>, %dvals: memref<?x{t}, 1>, %f0col: memref<?xi32, 1>, %f0val: memref<?x{t}, 1>, %xs: memref<?x{t}, 1>, %alpha: {t}, %ncol: i32, %y: memref<?x{t}, 1>, %yrs: i32, %ycs: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
{consts}      %cm1 = arith.constant -1 : i32
      %zero = arith.constant 0.0 : {t}
      %ok = arith.cmpi slt, %i, %ncol : i32
      scf.if %ok {{
        %yc = arith.muli %i, %ycs : i32
        %end = arith.addi %q0, %n : i32
{pre}        %nfull = arith.divui %nb, %c{B} : i32
        %nf = arith.muli %nfull, %c{B} : i32
        %fend = arith.addi {start}, %nf : i32
        %f:2 = scf.for %q = {start} to %fend step %c{B} iter_args(%pr = {init}) -> (i32, {t}) : i32 {{
{full}          scf.yield {fr}, {fy} : i32, {t}
        }}
        %g:2 = scf.for %q = %fend to %end step %c1 iter_args(%pr2 = %f#0, %py2 = %f#1) -> (i32, {t}) : i32 {{
{one}          scf.yield {orr}, {oy} : i32, {t}
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, B=B, gid=gid(), consts=consts, full=full, fr=fr, fy=fy, one=one, orr=orr, oy=oy,
           sfx="b" if bi else "c", pre=pre, start=start, init=init)


def spgemm(p, t):
    """{p}spgemm: the numeric phase of SpGEMM, C = alpha A B + beta C0, a thread per entry of C (the host's symbolic
    phase listed each entry's products in A's row order: pa / pb[pptr[e] .. pptr[e + 1]] index A's and B's values
    arrays; oidx[e] C0's value, or -1): c(e) = alpha sum a b (+ beta c0 with useold), summed in registers in that
    fixed order (deterministic). Simulated, A A for 2000 x 2000 at 8 / row: 327.6 us with a thread per row of C
    binary-searching its row for each product (and adding into device memory), 8.1 this way; 4000 x 4000 at 4 / row
    92.6 -> 6.0; with three full rows beyond the simulator's step limit -> 9.0."""
    return """    gpu.func @{p}spgemm(%nnz: i32, %alpha: {t}, %beta: {t}, %pptr: memref<?xi32, 1>, %pa: memref<?xi32, 1>, %pb: memref<?xi32, 1>, %av: memref<?x{t}, 1>, %bv: memref<?x{t}, 1>, %oidx: memref<?xi32, 1>, %ov: memref<?x{t}, 1>, %useold: i32, %cv: memref<?x{t}, 1>) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %zero = arith.constant 0.0 : {t}
      %old = arith.cmpi ne, %useold, %c0 : i32
      scf.for %e = %i to %nnz step %stride : i32 {{
        %e1 = arith.addi %e, %c1 : i32
{k0}{k1}        %acc = scf.for %k = %k0 to %k1 step %c1 iter_args(%a = %zero) -> ({t}) : i32 {{
{ia}{ib}{va}{vb}          %a2 = math.fma %va, %vb, %a : {t}
          scf.yield %a2 : {t}
        }}
        %s = arith.mulf %alpha, %acc : {t}
        %res = scf.if %old -> ({t}) {{
{oi}          %has = arith.cmpi sge, %oi, %c0 : i32
          %r2 = scf.if %has -> ({t}) {{
{ovv}            %f = math.fma %beta, %ovv, %s : {t}
            scf.yield %f : {t}
          }} else {{
            scf.yield %s : {t}
          }}
          scf.yield %r2 : {t}
        }} else {{
          scf.yield %s : {t}
        }}
        %ex = arith.index_cast %e : i32 to index
        memref.store %res, %cv[%ex] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), k0=ld("k0", "pptr", "%e", "i32"), k1=ld("k1", "pptr", "%e1", "i32"),
           ia=ld("ia", "pa", "%k", "i32", "          "), ib=ld("ib", "pb", "%k", "i32", "          "),
           va=ld("va", "av", "%ia", t, "          "), vb=ld("vb", "bv", "%ib", t, "          "),
           oi=ld("oi", "oidx", "%e", "i32", "          "), ovv=ld("ovv", "ov", "%oi", t, "            "))


def sddmm(p, t, L=1):
    """{p}sddmm (L = 1), {p}sddmm_l{L}: SDDMM (src/sparse/sddmm.rs), c(e) = alpha sum_l A(r, l) B(l, c) + beta c(e)
    for C's entries e at (rows[e], cols[e]); A and B dense with explicit row and column strides (op(A), op(B) as
    swapped strides). A thread per entry, or a cluster of L lanes (a power of two) per entry: lane q takes
    l = q, q + L, ... (adjacent lanes along A's row and B's column: contiguous reads when those are contiguous), the
    partial sums reduced over the cluster in a fixed order (deterministic), the first lane storing. beta = 0
    (readc = 0) does not read C."""
    lg = L.bit_length() - 1
    name = "%ssddmm" % p if L == 1 else "%ssddmm_l%d" % (p, L)
    return """    gpu.func @{name}(%nnz: i32, %k: i32, %alpha: {t}, %beta: {t}, %rows: memref<?xi32, 1>, %cols: memref<?xi32, 1>, %a: memref<?x{t}, 1>, %ars: i32, %acs: i32, %b: memref<?x{t}, 1>, %brs: i32, %bcs: i32, %cv: memref<?x{t}, 1>, %readc: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %cL = arith.constant {L} : i32
      %clg = arith.constant {lg} : i32
      %cm = arith.constant {Lm} : i32
      %zero = arith.constant 0.0 : {t}
      %old = arith.cmpi ne, %readc, %c0 : i32
      %lane = arith.andi %i, %cm : i32
      %e0 = arith.shrui %i, %clg : i32
      %estep = arith.shrui %stride, %clg : i32
      %first = arith.cmpi eq, %lane, %c0 : i32
      %astep = arith.muli %acs, %cL : i32
      %bstep = arith.muli %brs, %cL : i32
      %la = arith.muli %lane, %acs : i32
      %lb = arith.muli %lane, %brs : i32
      scf.for %e = %e0 to %nnz step %estep : i32 {{
{r}{c}        %sa0r = arith.muli %r, %ars : i32
        %sa0 = arith.addi %sa0r, %la : i32
        %sb0c = arith.muli %c, %bcs : i32
        %sb0 = arith.addi %sb0c, %lb : i32
        %acc:3 = scf.for %l = %lane to %k step %cL iter_args(%s = %zero, %ai = %sa0, %bi = %sb0) -> ({t}, i32, i32) : i32 {{
{va}{vb}          %s2 = math.fma %va, %vb, %s : {t}
          %ai2 = arith.addi %ai, %astep : i32
          %bi2 = arith.addi %bi, %bstep : i32
          scf.yield %s2, %ai2, %bi2 : {t}, i32, i32
        }}
{red}        scf.if %first {{
          %sa = arith.mulf %alpha, %tot : {t}
          %ex = arith.index_cast %e : i32 to index
          %res = scf.if %old -> ({t}) {{
            %ov = memref.load %cv[%ex] : memref<?x{t}, 1>
            %f = math.fma %beta, %ov, %sa : {t}
            scf.yield %f : {t}
          }} else {{
            scf.yield %sa : {t}
          }}
          memref.store %res, %cv[%ex] : memref<?x{t}, 1>
        }}
      }}
      gpu.return
    }}
""".format(name=name, t=t, L=L, lg=lg, Lm=L - 1, gid=gid(), r=ld("r", "rows", "%e", "i32"), c=ld("c", "cols", "%e", "i32"),
           va=ld("va", "a", "%ai", t, "          "), vb=ld("vb", "b", "%bi", t, "          "),
           red=("        %%tot = gpu.subgroup_reduce add %%acc#0 cluster(size = %d) : (%s) -> %s\n" % (L, t, t)) if L > 1
           else "        %tot = arith.addf %acc#0, %zero : {t}\n".format(t=t))


def main():
    out = [hdr()]
    for p, t in TYPES.items():
        out.append(csrmv(p, t))
        out.append(csrmm(p, t))
        out.append(dcopy(p, t))
        out.append(sptrsv(p, t))
        out.append(sptrsv1(p, t))
        out.append(sptrsv1(p, t, sg=True))
        out.append(sptrsvc(p, t))
        out.append(sptrsvc(p, t, bi=True))
        out.append(spgemm(p, t))
        for L in (1, 4, 8, 16, 32):
            out.append(sddmm(p, t, L))
        for L in (2, 4, 8, 16, 32):
            out.append(csrmv_vec(p, t, L))
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import gen_extra  # sparse vectors, conversions
    out += gen_extra.kernels()
    out.append(ftr())
    src = "".join(out)
    if os.environ.get("ZLUDA_SPARSE_GEN_F64_FMA") != "1":
        src = FMA64.sub(r"\1\2_fm = arith.mulf \3, \4 : f64\n\1\2 = arith.addf \2_fm, \5 : f64", src)
    print(src)


main()
