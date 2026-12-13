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


def main():
    out = [hdr()]
    for p, t in TYPES.items():
        out.append(csrmv(p, t))
        out.append(csrmm(p, t))
        out.append(dcopy(p, t))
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
