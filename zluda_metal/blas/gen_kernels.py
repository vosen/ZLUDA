#!/usr/bin/env python3
"""Generates kernels.mlir: the device code of ZLUDA's cuBLAS for Apple GPUs, in MLIR's GPU dialect.

The kernels are compiled by the LLVM fork's MLIR (GPU -> AIR, convert-gpu-to-air, then gpu-module-to-binary with
#air.target<chip = "agx-g14c">: AIR's portable passes, which emulate doubles, and the AGX backend, giving an AGX
object), see build.sh and build.rs. One template per BLAS routine, instantiated per element type: s (f32),
d (f64: AIR has no double, llvm-air2agx emulates it), and for GEMM the mixed forms of cublasGemmEx (f16 / bf16
inputs, f32 accumulation).

Conventions (src/blas.rs launches them):
* every memref is a bare device pointer (use-bare-ptr-memref-call-conv), every scalar an i32 or the element type;
  each is one kernel argument, in order (the AGX record: a pointer's address or the scalar's bytes in uniforms);
* vectors are (pointer, offset, increment) in elements: element i is x[off + i * inc] (the host turns BLAS's
  negative increments into an offset);
* matrices are column-major (pointer, offset, row stride, column stride): A(i, j) = A[off + i * rs + j * cs], so
  op(A) = A^T is the same kernel with the strides swapped;
* reductions are two launches: blocks of one SIMD group (32 threads) write partial results, then one block reduces
  them (deterministic: the same order for a given n).

  gen_kernels.py > kernels.mlir   (build.sh runs it)
"""
import os
import re

TYPES = {"s": "f32", "d": "f64"}


def hdr():
    return "module attributes {gpu.container_module} {\n  gpu.module @zluda_blas [#air.target<chip = \"agx-g14c\">] {\n"


def ftr():
    return "  }\n}\n"


def gid():
    """global thread index (i32) and the grid's thread count"""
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


def idx(name, off, i, inc):
    """%name = index of off + i * inc"""
    return """      %{n}_m = arith.muli %{i}, %{inc} : i32
      %{n}_a = arith.addi %{off}, %{n}_m : i32
      %{n} = arith.index_cast %{n}_a : i32 to index
""".format(n=name, off=off, i=i, inc=inc)


def axpy(p, t):
    """y = alpha x + y"""
    return """    gpu.func @{p}axpy(%n: i32, %alpha: {t}, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32) kernel {{
{gid}      scf.for %k = %i to %n step %stride : i32 {{
{ix}{iy}        %xv = memref.load %x[%ix] : memref<?x{t}, 1>
        %yv = memref.load %y[%iy] : memref<?x{t}, 1>
        %r = math.fma %alpha, %xv, %yv : {t}
        memref.store %r, %y[%iy] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ix=idx("ix", "xo", "k", "xi"), iy=idx("iy", "yo", "k", "yi"))


def scal(p, t):
    """x = alpha x"""
    return """    gpu.func @{p}scal(%n: i32, %alpha: {t}, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32) kernel {{
{gid}      scf.for %k = %i to %n step %stride : i32 {{
{ix}        %xv = memref.load %x[%ix] : memref<?x{t}, 1>
        %r = arith.mulf %alpha, %xv : {t}
        memref.store %r, %x[%ix] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ix=idx("ix", "xo", "k", "xi"))


def copy_swap(p, t):
    """y = x (mode 0), or exchange x and y (mode 1)"""
    return """    gpu.func @{p}copy(%n: i32, %mode: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %sw = arith.cmpi ne, %mode, %c0 : i32
      scf.for %k = %i to %n step %stride : i32 {{
{ix}{iy}        %xv = memref.load %x[%ix] : memref<?x{t}, 1>
        scf.if %sw {{
          %yv = memref.load %y[%iy] : memref<?x{t}, 1>
          memref.store %yv, %x[%ix] : memref<?x{t}, 1>
        }}
        memref.store %xv, %y[%iy] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ix=idx("ix", "xo", "k", "xi"), iy=idx("iy", "yo", "k", "yi"))


def reduce(p, t):
    """partial sums of one SIMD group per block: op 0 dot (x . y), 1 sum of squares, 2 sum of |x|; out[block].
    The final pass is the same kernel on the partials (op 3: plain sum, increments 1)."""
    return """    gpu.func @{p}reduce(%n: i32, %op: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32, %out: memref<?x{t}, 1>) kernel {{
{gid}      %zero = arith.constant 0.0 : {t}
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %acc = scf.for %k = %i to %n step %stride iter_args(%a = %zero) -> ({t}) : i32 {{
{ix}        %xv = memref.load %x[%ix] : memref<?x{t}, 1>
        %isdot = arith.cmpi eq, %op, %c0 : i32
        %v = scf.if %isdot -> ({t}) {{
{iy}          %yv = memref.load %y[%iy] : memref<?x{t}, 1>
          %m = arith.mulf %xv, %yv : {t}
          scf.yield %m : {t}
        }} else {{
          %issq = arith.cmpi eq, %op, %c1 : i32
          %sq = arith.mulf %xv, %xv : {t}
          %isabs = arith.cmpi eq, %op, %c2 : i32
          %ab = math.absf %xv : {t}
          %w0 = arith.select %isabs, %ab, %xv : {t}
          %w = arith.select %issq, %sq, %w0 : {t}
          scf.yield %w : {t}
        }}
        %na = arith.addf %a, %v : {t}
        scf.yield %na : {t}
      }}
      %s = gpu.subgroup_reduce add %acc : ({t}) -> {t}
      %lane = gpu.lane_id
      %c0i = arith.constant 0 : index
      %first = arith.cmpi eq, %lane, %c0i : index
      scf.if %first {{
        memref.store %s, %out[%bid] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ix=idx("ix", "xo", "k", "xi"), iy=idx("iy", "yo", "k", "yi"))


def amax(p, t):
    """index of the first element of largest (op 0) / smallest (op 1) |x|, per block of one SIMD group: the
    partial value in out[block], its 1-based index in outi[block]. The final pass (op 2 / 3) reads the partials as
    (value, index) pairs: x = values, y = indices (as the element type: exact below 2^24 / 2^53)."""
    return """    gpu.func @{p}amax(%n: i32, %op: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %out: memref<?x{t}, 1>, %outi: memref<?x{t}, 1>) kernel {{
{gid}      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %opm = arith.remui %op, %c2 : i32
      %ismin = arith.cmpi eq, %opm, %c1 : i32
      %final = arith.cmpi uge, %op, %c2 : i32
      %inf = arith.constant 0x7F800000 : i32
      %pinf = arith.bitcast %inf : i32 to f32
      %pinft = {conv_inf}
      %neg1 = arith.constant -1.0 : {t}
      %start = arith.select %ismin, %pinft, %neg1 : {t}
      %big = arith.constant 2147483647 : i32
      %r:2 = scf.for %k = %i to %n step %stride iter_args(%bv = %start, %bi = %big) -> ({t}, i32) : i32 {{
{ix}        %xv = memref.load %x[%ix] : memref<?x{t}, 1>
        %av0 = math.absf %xv : {t}
        %av = arith.select %final, %xv, %av0 : {t}
        %ki = arith.index_cast %k : i32 to index
        %pi = scf.if %final -> (i32) {{
          %yv = memref.load %y[%ki] : memref<?x{t}, 1>
          %yi = arith.fptosi %yv : {t} to i32
          scf.yield %yi : i32
        }} else {{
          %k1 = arith.addi %k, %c1 : i32
          scf.yield %k1 : i32
        }}
        %gt = arith.cmpf ogt, %av, %bv : {t}
        %lt = arith.cmpf olt, %av, %bv : {t}
        %better = arith.select %ismin, %lt, %gt : i1
        %nv = arith.select %better, %av, %bv : {t}
        %ni = arith.select %better, %pi, %bi : i32
        scf.yield %nv, %ni : {t}, i32
      }}
      // the best value of the SIMD group, then the smallest index that has it
      %mx = gpu.subgroup_reduce maxnumf %r#0 : ({t}) -> {t}
      %mn = gpu.subgroup_reduce minnumf %r#0 : ({t}) -> {t}
      %bestv = arith.select %ismin, %mn, %mx : {t}
      %has = arith.cmpf oeq, %r#0, %bestv : {t}
      %cand = arith.select %has, %r#1, %big : i32
      %besti = gpu.subgroup_reduce minsi %cand : (i32) -> i32
      %lane = gpu.lane_id
      %c0i = arith.constant 0 : index
      %first = arith.cmpi eq, %lane, %c0i : index
      scf.if %first {{
        memref.store %bestv, %out[%bid] : memref<?x{t}, 1>
        %bif = arith.sitofp %besti : i32 to {t}
        memref.store %bif, %outi[%bid] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ix=idx("ix", "xo", "k", "xi"),
           conv_inf="arith.extf %pinf : f32 to f64" if t == "f64" else "arith.addf %pinf, %pinf : f32")


DESC = "!llvm.struct<(ptr<1>, ptr<1>, i64, array<1 x i64>, array<1 x i64>)>"


def parr(mems):
    """Pointer arrays (cublas<t>gemmBatched): with %parr != 0 the matrices of batch z are at %p<x>[z] (device
    addresses, i64) instead of %<x>_in + z s<x>. `mems` is (name, memref type) of each; the body uses %<x> and the
    batch strides %s<x>_e (0 with pointer arrays). A memref of an address is an LLVM memref descriptor (aligned
    pointer, offset 0, unit stride) cast to the memref type."""
    w = ["""      %pz = gpu.block_id z
      %c0_p = arith.constant 0 : i32
      %parr_b = arith.cmpi ne, %parr, %c0_p : i32
      %one_p = llvm.mlir.constant(1 : i64) : i64
      %zero_p = llvm.mlir.constant(0 : i64) : i64
      %big_p = llvm.mlir.constant({big} : i64) : i64
      %true_p = arith.constant true""".format(big=BIG)]
    for x, mt in mems:
        w.append("""      %s{x}_e = arith.select %parr_b, %c0_p, %s{x} : i32
      %{x}_ai = memref.extract_aligned_pointer_as_index %{x}_in : {st} -> index
      %{x}_a0 = arith.index_cast %{x}_ai : index to i64
      %{x}_addr = scf.if %parr_b -> (i64) {{
        %{x}_pv = memref.load %p{x}[%pz] : memref<?xi64, 1>
        scf.yield %{x}_pv : i64
      }} else {{
        scf.yield %{x}_a0 : i64
      }}
      %{x}_p = llvm.inttoptr %{x}_addr : i64 to !llvm.ptr<1>
      %{x}_u = llvm.mlir.undef : {d}
      %{x}_d1 = llvm.insertvalue %{x}_p, %{x}_u[0] : {d}
      %{x}_d2 = llvm.insertvalue %{x}_p, %{x}_d1[1] : {d}
      %{x}_d3 = llvm.insertvalue %zero_p, %{x}_d2[2] : {d}
      %{x}_d4 = llvm.insertvalue %big_p, %{x}_d3[3, 0] : {d}
      %{x}_d5 = llvm.insertvalue %one_p, %{x}_d4[4, 0] : {d}
      %{x}_s = builtin.unrealized_conversion_cast %{x}_d5 : {d} to {st}
      %{x} = {cast}""".format(x=x, mt=mt, d=DESC, st=mt.replace("?x", BIG + "x"),
                       cast=("memref.cast %{x}_s : {st} to {mt}" if "?" in mt else "arith.select %true_p, %{x}_s, %{x}_s : {mt}").format(x=x, st=mt.replace("?x", BIG + "x"), mt=mt)))
    return "\n".join(w)



def gemm(name, ta, tb, tc, tacc, T=4):
    """C = alpha op(A) op(B) + beta C, column-major, batched over grid z (strides in elements between matrices).
    op(A) is m x k: A(i, l) = A[ao + i ars + l acs]; op(B) k x n: B(l, j) = B[bo + l brs + j bcs];
    C(i, j) = C[co + i + j ldc]. 2D blocks; each thread computes a T x T tile of C (rows i0 + r dx, columns j0 + q dy
    for r, q < T), accumulating in tacc. An integer tacc (i32: int8 GEMMs) sign-extends the operands and multiplies
    and adds in integers, wrapping as two's complement."""
    integer = tacc.startswith("i")

    def ld(mem, t, i):
        v = "memref.load %{m}[%{i}] : memref<?x{t}, 1>".format(m=mem, i=i, t=t)
        return v
    ext = lambda t: "" if t == tacc else (("arith.extsi" if integer else "arith.extf") + " %{v} : " + t + " to " + tacc)
    addf, mulf = ("arith.addi", "arith.muli") if integer else ("arith.addf", "arith.mulf")

    def fma(o, x, y, z, ind):
        """o = x y + z in tacc"""
        if integer:
            return "%s%%%s_p = arith.muli %%%s, %%%s : %s\n%s%%%s = arith.addi %%%s_p, %%%s : %s" % (
                ind, o, x, y, tacc, ind, o, o, z, tacc)
        return "%s%%%s = math.fma %%%s, %%%s, %%%s : %s" % (ind, o, x, y, z, tacc)
    lines = []
    w = lines.append
    w("""    gpu.func @{n}(%m: i32, %n: i32, %k: i32, %alpha: {acc}, %a_in: memref<{big}x{ta}, 1>, %ao: i32, %ars: i32, %acs: i32, %sa: i32, %b_in: memref<{big}x{tb}, 1>, %bo: i32, %brs: i32, %bcs: i32, %sb: i32, %beta: {acc}, %c_in: memref<{big}x{tc}, 1>, %co: i32, %ldc: i32, %sc: i32, %pa: memref<?xi64, 1>, %pb: memref<?xi64, 1>, %pc: memref<?xi64, 1>, %parr: i32) kernel {{
{parr}
      %tx = gpu.thread_id x
      %ty = gpu.thread_id y
      %bx = gpu.block_id x
      %byi = gpu.block_id y
      %bz = gpu.block_id z
      %dx = gpu.block_dim x
      %dy = gpu.block_dim y
      %txi = arith.index_cast %tx : index to i32
      %tyi = arith.index_cast %ty : index to i32
      %bxi = arith.index_cast %bx : index to i32
      %byy = arith.index_cast %byi : index to i32
      %bzi = arith.index_cast %bz : index to i32
      %dxi = arith.index_cast %dx : index to i32
      %dyi = arith.index_cast %dy : index to i32
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c4 = arith.constant {T} : i32
      %zero = arith.constant {zlit} : {acc}
      // the block covers T dx rows and T dy columns; thread (tx, ty) rows i0 + r dx, columns j0 + q dy
      %rb = arith.muli %bxi, %dxi : i32
      %rb4 = arith.muli %rb, %c4 : i32
      %i0 = arith.addi %rb4, %txi : i32
      %cb = arith.muli %byy, %dyi : i32
      %cb4 = arith.muli %cb, %c4 : i32
      %j0 = arith.addi %cb4, %tyi : i32
      %zsa = arith.muli %bzi, %sa_e : i32
      %abase = arith.addi %ao, %zsa : i32
      %zsb = arith.muli %bzi, %sb_e : i32
      %bbase = arith.addi %bo, %zsb : i32
      %zsc = arith.muli %bzi, %sc_e : i32
      %cbase = arith.addi %co, %zsc : i32""".format(n=name, ta=ta, tb=tb, tc=tc, acc=tacc, T=T, big=BIG, zlit="0" if integer else "0.0",
                                                 parr=parr([("a", "memref<?x%s, 1>" % ta), ("b", "memref<?x%s, 1>" % tb), ("c", "memref<?x%s, 1>" % tc)])))
    # rows and columns, clamped for the loads (results stored only in range)
    w("      %mm1 = arith.subi %m, %c1 : i32\n      %nm1 = arith.subi %n, %c1 : i32")
    for r in range(T):
        w("""      %cr{r} = arith.constant {r} : i32
      %ro{r} = arith.muli %cr{r}, %dxi : i32
      %row{r} = arith.addi %i0, %ro{r} : i32
      %rowc{r} = arith.minsi %row{r}, %mm1 : i32
      %rofs{r} = arith.muli %rowc{r}, %ars : i32
      %arow{r} = arith.addi %abase, %rofs{r} : i32
      %co{r} = arith.muli %cr{r}, %dyi : i32
      %col{r} = arith.addi %j0, %co{r} : i32
      %colc{r} = arith.minsi %col{r}, %nm1 : i32
      %cofs{r} = arith.muli %colc{r}, %bcs : i32
      %bcol{r} = arith.addi %bbase, %cofs{r} : i32""".format(r=r))
    accs = ["%%acc%d%d" % (r, q) for r in range(T) for q in range(T)]
    w("      %%res:%d = scf.for %%l = %%c0 to %%k step %%c1 iter_args(%s) -> (%s) : i32 {" % (
        T * T, ", ".join("%s = %%zero" % a.replace("%acc", "%s") for a in accs), ", ".join([tacc] * (T * T))))
    w("        %la = arith.muli %l, %acs : i32\n        %lb = arith.muli %l, %brs : i32")
    for r in range(T):
        w("        %%ai%d = arith.addi %%arow%d, %%la : i32\n        %%aix%d = arith.index_cast %%ai%d : i32 to index" % (r, r, r, r))
        w("        %%av%d_ = %s" % (r, ld("a", ta, "aix%d" % r)))
        w("        %%av%d = %s" % (r, ext(ta).format(v="av%d_" % r)) if ext(ta) else "        %%av%d = %s %%av%d_, %%zero : %s" % (r, addf, r, tacc))
        w("        %%bi%d = arith.addi %%bcol%d, %%lb : i32\n        %%bix%d = arith.index_cast %%bi%d : i32 to index" % (r, r, r, r))
        w("        %%bv%d_ = %s" % (r, ld("b", tb, "bix%d" % r)))
        w("        %%bv%d = %s" % (r, ext(tb).format(v="bv%d_" % r)) if ext(tb) else "        %%bv%d = %s %%bv%d_, %%zero : %s" % (r, addf, r, tacc))
    outs = []
    for r in range(T):
        for q in range(T):
            w(fma("n%d%d" % (r, q), "av%d" % r, "bv%d" % q, "s%d%d" % (r, q), "        "))
            outs.append("%%n%d%d" % (r, q))
    w("        scf.yield %s : %s\n      }" % (", ".join(outs), ", ".join([tacc] * (T * T))))
    w(("      %bzero = arith.cmpi eq, %beta, %zero : " if integer else "      %bzero = arith.cmpf oeq, %beta, %zero : ") + tacc)
    for r in range(T):
        for q in range(T):
            j = r * T + q
            w("""      %inr{r}{q} = arith.cmpi slt, %row{r}, %m : i32
      %inc{r}{q} = arith.cmpi slt, %col{q}, %n : i32
      %in{r}{q} = arith.andi %inr{r}{q}, %inc{r}{q} : i1
      scf.if %in{r}{q} {{
        %cl{r}{q} = arith.muli %col{q}, %ldc : i32
        %cc{r}{q} = arith.addi %cbase, %cl{r}{q} : i32
        %ci{r}{q} = arith.addi %cc{r}{q}, %row{r} : i32
        %cix{r}{q} = arith.index_cast %ci{r}{q} : i32 to index
        %old{r}{q} = scf.if %bzero -> ({acc}) {{
          scf.yield %zero : {acc}
        }} else {{
          %o_{r}{q} = memref.load %c[%cix{r}{q}] : memref<?x{tc}, 1>
          {oext}
          %bo{r}{q} = {mulf} %beta, %oe{r}{q} : {acc}
          scf.yield %bo{r}{q} : {acc}
        }}
{vfma}
        {vtrunc}
        memref.store %vt{r}{q}, %c[%cix{r}{q}] : memref<?x{tc}, 1>
      }}""".format(r=r, q=q, j=j, acc=tacc, tc=tc, mulf=mulf,
                   vfma=fma("v%d%d" % (r, q), "alpha", "res#%d" % j, "old%d%d" % (r, q), "        "),
                   oext=("%%oe%d%d = %s %%o_%d%d : %s to %s" % (r, q, "arith.extsi" if integer else "arith.extf", r, q,
                                                              tc, tacc)) if tc != tacc
                   else ("%%oe%d%d = %s %%o_%d%d, %%zero : %s" % (r, q, addf, r, q, tacc)),
                   vtrunc=("%%vt%d%d = %s %%v%d%d : %s to %s" % (r, q, "arith.trunci" if integer else "arith.truncf", r,
                                                               q, tacc, tc)) if tc != tacc
                   else ("%%vt%d%d = %s %%v%d%d, %%zero : %s" % (r, q, addf, r, q, tacc))))
    w("      gpu.return\n    }\n")
    return "\n".join(lines)


BIG = "1073741824"  # static size of the pointer arguments a reinterpret_cast reads (bare pointers: the size is not used)


def gemm_mma(name, ta, rb=2, qb=2, edge=False, ct="f32"):
    """The SIMD-group matrix GEMM (air.simdgroup_matrix_*, AGX's 8 x 8 matrix multiply): C (f32) = alpha op(A)
    op(B) + beta C for m a multiple of 8 rb, n of 8 qb and k of 8 (src/blas.rs chooses it). One SIMD group (the
    threadgroup) computes an 8 rb x 8 qb tile of C as rb x qb 8 x 8 accumulators over k in steps of 8. Matrices
    cannot be scaled elementwise, so alpha and beta are products with alpha I and beta I (`diag`: a 16 x 8 f32
    buffer, rows 0-7 alpha I, rows 8-15 beta I); C is not read when beta is 0.
    Edge kernels (`edge`): m and n need only be at least the tile's: a tile past the matrix's edge starts at m - 8 rb / n - 8 qb instead
    (it computes again elements of another tile, the same values), so op(A) and op(B) are read in place. Tiles then
    overlap: with %sepc != 0 beta C is read from a separate C_in (%ci_in, %cio, %ldcin, %scin), which no block
    writes (src/blas.rs copies C there when beta != 0 and tiles overlap), by the tiles of the last two block rows
    and columns (the only ones that read elements another tile writes: i0 + 2 th > m or j0 + 2 tw > n); the others
    read C in place, so only those bands of C_in need be filled. k need not be a multiple of 8 either: the
    first k block is [0, 8) with its columns of A at or past k mod 8 (all 8 when it is 0) zeroed by a select on
    %kmask (an 8 x 8 row-major 0 / 1 matrix of A's type: its columns below k mod 8 are 1), then the loop runs from
    k mod 8 (8) in steps of 8, every column counted once."""
    mt = "memref<?x?x{t}, strided<[?, ?], offset: ?>, 1>"
    am, cm = mt.format(t=ta), mt.format(t=ct)
    cv = "vector<64x%s>" % ct
    dm = "memref<16x8xf32, strided<[8, 1]>, 1>"
    v = "vector<64x%s>" % ta
    mmt = v + ", vector<64xf32>" if ta != "f32" else "vector<64xf32>"
    f = "vector<64xf32>"
    w = []
    w.append("""    gpu.func @{n}(%m: i32, %n: i32, %k: i32, %diag: memref<128xf32, 1>, %a_in: memref<{big}x{ta}, 1>, %ao: i32, %ars: i32, %acs: i32, %sa: i32, %b_in: memref<{big}x{ta}, 1>, %bo: i32, %brs: i32, %bcs: i32, %sb: i32, %bnz: i32, %c_in: memref<{big}x{ct}, 1>, %co: i32, %ldc: i32, %sc: i32, %pa: memref<?xi64, 1>, %pb: memref<?xi64, 1>, %pc: memref<?xi64, 1>, %parr: i32, %ci_in: memref<{big}x{ct}, 1>, %cio: i32, %ldcin: i32, %scin: i32, %sepc: i32, %kmask: memref<64x{ta}, 1>) kernel {{
{parr}
      %bx = gpu.block_id x
      %by = gpu.block_id y
      %bz = gpu.block_id z
      %c8 = arith.constant 8 : index
      %c0 = arith.constant 0 : index
      %c1 = arith.constant 1 : index
      %th = arith.constant {th} : index
      %tw = arith.constant {tw} : index
      %i0 = arith.muli %bx, %th : index
      %j0 = arith.muli %by, %tw : index
      %bzi = arith.index_cast %bz : index to i32
      %mi = arith.index_cast %m : i32 to index
      %ni = arith.index_cast %n : i32 to index
      %ki = arith.index_cast %k : i32 to index
      %zsa = arith.muli %bzi, %sa_e : i32
      %ab = arith.addi %ao, %zsa : i32
      %zsb = arith.muli %bzi, %sb_e : i32
      %bb = arith.addi %bo, %zsb : i32
      %zsc = arith.muli %bzi, %sc_e : i32
      %cb = arith.addi %co, %zsc : i32
      %abi = arith.index_cast %ab : i32 to index
      %bbi = arith.index_cast %bb : i32 to index
      %cbi = arith.index_cast %cb : i32 to index
      %arsi = arith.index_cast %ars : i32 to index
      %acsi = arith.index_cast %acs : i32 to index
      %brsi = arith.index_cast %brs : i32 to index
      %bcsi = arith.index_cast %bcs : i32 to index
      %ldci = arith.index_cast %ldc : i32 to index
      %A = memref.reinterpret_cast %a to offset: [%abi], sizes: [%mi, %ki], strides: [%arsi, %acsi] : memref<{big}x{ta}, 1> to {am}
      %B = memref.reinterpret_cast %b to offset: [%bbi], sizes: [%ki, %ni], strides: [%brsi, %bcsi] : memref<{big}x{ta}, 1> to {am}
      %C = memref.reinterpret_cast %c to offset: [%cbi], sizes: [%mi, %ni], strides: [%c1, %ldci] : memref<{big}x{ct}, 1> to {cm}
      %mt = arith.subi %mi, %th : index
      %nt = arith.subi %ni, %tw : index
      %D = memref.reinterpret_cast %diag to offset: [0], sizes: [16, 8], strides: [8, 1] : memref<128xf32, 1> to {dm}
      %zf = arith.constant 0.0 : f32
      %z = air.simdgroup_matrix_fill %zf : {f}""".format(n=name, ta=ta, big=BIG, am=am, cm=cm, dm=dm, f=f,
                                                         parr=parr([("a", "memref<%sx%s, 1>" % (BIG, ta)), ("b", "memref<%sx%s, 1>" % (BIG, ta)), ("c", "memref<%sx%s, 1>" % (BIG, ct))]),
                                                         th=8 * rb, tw=8 * qb, ct=ct))
    for r in range(rb):
        w.append("      %%ro%d = arith.constant %d : index\n      %%i%d = arith.addi %%i1, %%ro%d : index" % (r, 8 * r, r + 1, r) if r else ("      %i1 = arith.minui %i0, %mt : index" if edge else "      %i1 = arith.addi %i0, %c0 : index"))
    for q in range(qb):
        w.append("      %%qo%d = arith.constant %d : index\n      %%j%d = arith.addi %%j1, %%qo%d : index" % (q, 8 * q, q + 1, q) if q else ("      %j1 = arith.minui %j0, %nt : index" if edge else "      %j1 = arith.addi %j0, %c0 : index"))
    tiles = [(r, q) for r in range(rb) for q in range(qb)]
    init, lo = "%z", "%c0"
    if edge:
        # the first k block, its columns past k mod 8 masked (exact: a select, no products with 0)
        w.append("""      %kr = arith.remui %ki, %c8 : index
      %kz = arith.cmpi eq, %kr, %c0 : index
      %kst = arith.select %kz, %c8, %kr : index
      %KM = memref.reinterpret_cast %kmask to offset: [0], sizes: [8, 8], strides: [8, 1] : memref<64x{ta}, 1> to memref<8x8x{ta}, strided<[8, 1]>, 1>
      %km = air.simdgroup_matrix_load %KM[%c0, %c0] : memref<8x8x{ta}, strided<[8, 1]>, 1> -> {v}
      %kzero = arith.constant dense<0.0> : {v}
      %kmb = arith.cmpf one, %km, %kzero : {v}""".format(ta=ta, v=v))
        for r in range(rb):
            w.append("      %%pa%d = air.simdgroup_matrix_load %%A[%%i%d, %%c0] : %s -> %s" % (r, r + 1, am, v))
            w.append("      %%pm%d = arith.select %%kmb, %%pa%d, %%kzero : vector<64xi1>, %s" % (r, r, v))
        for q in range(qb):
            w.append("      %%pb%d = air.simdgroup_matrix_load %%B[%%c0, %%j%d] : %s -> %s" % (q, q + 1, am, v))
        for r, q in tiles:
            w.append("      %%p%d_%d = air.simdgroup_matrix_multiply_accumulate %%pm%d, %%pb%d, %%z : %s" % (r, q, r, q, mmt))
        init, lo = None, "%kst"
    ft = ", ".join([f] * len(tiles))
    if rb + qb <= 4:
        # 16 x 16 tiles: k in steps of 16 first, both steps' chunks loaded before the first product (their memory
        # waits overlap; the loop's back edge waits for all), then the last step of 8 if one is left (sgemm 256^3
        # 17.6 -> 12.7 us)
        w.append("""      %u16 = arith.constant 16 : index
      %ulen = arith.subi %ki, {lo} : index
      %urem = arith.remui %ulen, %u16 : index
      %uhi = arith.subi %ki, %urem : index""".format(lo=lo))
        w.append("      %%u:%d = scf.for %%ul = %s to %%uhi step %%u16 iter_args(%s) -> (%s) {" % (
            len(tiles), lo, ", ".join("%%us%d_%d = %s" % (r, q, init or "%%p%d_%d" % (r, q)) for r, q in tiles), ft))
        w.append("        %ul8 = arith.addi %ul, %c8 : index")
        for h, at_ in enumerate(("%ul", "%ul8")):
            for r in range(rb):
                w.append("        %%ua%d_%d = air.simdgroup_matrix_load %%A[%%i%d, %s] : %s -> %s" % (r, h, r + 1, at_, am, v))
            for q in range(qb):
                w.append("        %%ub%d_%d = air.simdgroup_matrix_load %%B[%s, %%j%d] : %s -> %s" % (q, h, at_, q + 1, am, v))
        for h in range(2):
            for r, q in tiles:
                src = "%%us%d_%d" % (r, q) if h == 0 else "%%un%d_%d_0" % (r, q)
                w.append("        %%un%d_%d_%d = air.simdgroup_matrix_multiply_accumulate %%ua%d_%d, %%ub%d_%d, %s : %s" % (
                    r, q, h, r, h, q, h, src, mmt))
        w.append("        scf.yield %s : %s\n      }" % (", ".join("%%un%d_%d_1" % t for t in tiles), ft))
        init, lo = None, "%uhi"
        acc0 = lambda r, q: "%%u#%d" % tiles.index((r, q))
    else:
        acc0 = lambda r, q: init or "%%p%d_%d" % (r, q)
    w.append("      %%r:%d = scf.for %%l = %s to %%ki step %%c8 iter_args(%s) -> (%s) {" % (
        len(tiles), lo, ", ".join("%%s%d_%d = %s" % (r, q, acc0(r, q)) for r, q in tiles), ft))
    for r in range(rb):
        w.append("        %%a%d = air.simdgroup_matrix_load %%A[%%i%d, %%l] : %s -> %s" % (r, r + 1, am, v))
    for q in range(qb):
        w.append("        %%b%d = air.simdgroup_matrix_load %%B[%%l, %%j%d] : %s -> %s" % (q, q + 1, am, v))
    for r, q in tiles:
        w.append("        %%n%d_%d = air.simdgroup_matrix_multiply_accumulate %%a%d, %%b%d, %%s%d_%d : %s" % (r, q, r, q, r, q, mmt))
    w.append("        scf.yield %s : %s\n      }" % (", ".join("%%n%d_%d" % t for t in tiles), ", ".join([f] * len(tiles))))
    w.append("""      %da = air.simdgroup_matrix_load %D[%c0, %c0] : {dm} -> {f}
      %db = air.simdgroup_matrix_load %D[%c8, %c0] : {dm} -> {f}
      %c0i = arith.constant 0 : i32
      %withc = arith.cmpi ne, %bnz, %c0i : i32""".format(dm=dm, f=f))
    def store(v, r, q):
        """the f32 accumulator v stored at block (r, q) of C, rounded to C's type"""
        if ct == "f32":
            return "        air.simdgroup_matrix_store %s, %%C[%%i%d, %%j%d] : %s -> %s" % (v, r + 1, q + 1, f, cm)
        h = v.replace("%", "%h_")
        return ("        %s = arith.truncf %s : %s to %s\n" % (h, v, f, cv) +
                "        air.simdgroup_matrix_store %s, %%C[%%i%d, %%j%d] : %s -> %s" % (h, r + 1, q + 1, cv, cm))

    for withc in (True, False):
        w.append(("      scf.if %withc {" + ("\n" + """      %zsci = arith.muli %bzi, %scin : i32
      %cib = arith.addi %cio, %zsci : i32
      %cibi = arith.index_cast %cib : i32 to index
      %ldcini = arith.index_cast %ldcin : i32 to index
      %CI = memref.reinterpret_cast %ci_in to offset: [%cibi], sizes: [%mi, %ni], strides: [%c1, %ldcini] : memref<{big}x{ct}, 1> to {cm}
      %c0s = arith.constant 0 : i32
      %sepf = arith.cmpi ne, %sepc, %c0s : i32
      %i2b = arith.addi %i0, %th : index
      %i3b = arith.addi %i2b, %th : index
      %bandr = arith.cmpi ugt, %i3b, %mi : index
      %j2b = arith.addi %j0, %tw : index
      %j3b = arith.addi %j2b, %tw : index
      %bandc = arith.cmpi ugt, %j3b, %ni : index
      %band = arith.ori %bandr, %bandc : i1
      %sep = arith.andi %sepf, %band : i1
      %CL = scf.if %sep -> ({cm}) {{
        scf.yield %CI : {cm}
      }} else {{
        scf.yield %C : {cm}
      }}
""".format(big=BIG, cm=cm, ct=ct).replace("      ", "        ").rstrip("\n") if edge else "")) if withc else "      } else {")
        for idx, (r, q) in enumerate(tiles):
            t = "%d_%d" % (r, q)
            sfx = "c" if withc else "n"
            w.append("        %%x%s%s = air.simdgroup_matrix_multiply_accumulate %%r#%d, %%da, %%z : %s" % (t, sfx, idx, f))
            if withc:
                w.append("        %%o%s%s = air.simdgroup_matrix_load %%%s[%%i%d, %%j%d] : %s -> %s" % (t, "h" if ct != "f32" else "", "CL" if edge else "C", r + 1, q + 1, cm, cv))
                if ct != "f32":
                    w.append("        %%o%s = arith.extf %%o%sh : %s to %s" % (t, t, cv, f))
                w.append("        %%y%s = air.simdgroup_matrix_multiply_accumulate %%o%s, %%db, %%x%sc : %s" % (t, t, t, f))
                w.append(store("%%y%s" % t, r, q))
            else:
                w.append(store("%%x%sn" % t, r, q))
    w.append("      }\n      gpu.return\n    }\n")
    return "\n".join(w)


def g2d():
    """2D element loop setup: %i (rows, grid x, one per thread) and %j0 / %js (columns, grid y stride loop)"""
    return """      %tx = gpu.thread_id x
      %ty = gpu.thread_id y
      %bx = gpu.block_id x
      %by = gpu.block_id y
      %dx = gpu.block_dim x
      %dy = gpu.block_dim y
      %gy = gpu.grid_dim y
      %rx = arith.muli %bx, %dx : index
      %ri = arith.addi %rx, %tx : index
      %i = arith.index_cast %ri : index to i32
      %cy = arith.muli %by, %dy : index
      %cj = arith.addi %cy, %ty : index
      %j0 = arith.index_cast %cj : index to i32
      %gyd = arith.muli %gy, %dy : index
      %js = arith.index_cast %gyd : index to i32
"""


def rot(p, t):
    """the plane rotation / modified rotation as a 2 x 2 transform: x' = h11 x + h12 y, y' = h21 x + h22 y"""
    return """    gpu.func @{p}rot(%n: i32, %h11: {t}, %h21: {t}, %h12: {t}, %h22: {t}, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32) kernel {{
{gid}      scf.for %k = %i to %n step %stride : i32 {{
{ix}{iy}        %xv = memref.load %x[%ix] : memref<?x{t}, 1>
        %yv = memref.load %y[%iy] : memref<?x{t}, 1>
        %py = arith.mulf %h12, %yv : {t}
        %nx = math.fma %h11, %xv, %py : {t}
        %qy = arith.mulf %h22, %yv : {t}
        %ny = math.fma %h21, %xv, %qy : {t}
        memref.store %nx, %x[%ix] : memref<?x{t}, 1>
        memref.store %ny, %y[%iy] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ix=idx("ix", "xo", "k", "xi"), iy=idx("iy", "yo", "k", "yi"))


def ger(p, t):
    """A += alpha x y^T (A(i, j) = a[ao + i + j lda]); mask 1 updates only i <= j, 2 only i >= j (syr, syr2)"""
    return """    gpu.func @{p}ger(%m: i32, %n: i32, %mask: i32, %alpha: {t}, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32, %a: memref<?x{t}, 1>, %ao: i32, %lda: i32) kernel {{
{g2d}      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %mu = arith.cmpi eq, %mask, %c1 : i32
      %ml = arith.cmpi eq, %mask, %c2 : i32
      %inm = arith.cmpi slt, %i, %m : i32
      scf.if %inm {{
{ix}        %xv = memref.load %x[%ix] : memref<?x{t}, 1>
        scf.for %j = %j0 to %n step %js : i32 {{
          %le = arith.cmpi sle, %i, %j : i32
          %ge = arith.cmpi sge, %i, %j : i32
          %nle = arith.xori %le, %true : i1
          %nge = arith.xori %ge, %true : i1
          %s1 = arith.andi %mu, %nle : i1
          %s2 = arith.andi %ml, %nge : i1
          %skip = arith.ori %s1, %s2 : i1
          %go = arith.xori %skip, %true : i1
          scf.if %go {{
{iy}            %yv = memref.load %y[%iy] : memref<?x{t}, 1>
            %ay = arith.mulf %alpha, %yv : {t}
            %jl = arith.muli %j, %lda : i32
            %a0 = arith.addi %ao, %jl : i32
            %a1 = arith.addi %a0, %i : i32
            %ia = arith.index_cast %a1 : i32 to index
            %av = memref.load %a[%ia] : memref<?x{t}, 1>
            %r = math.fma %xv, %ay, %av : {t}
            memref.store %r, %a[%ia] : memref<?x{t}, 1>
          }}
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, g2d=g2d() + "      %true = arith.constant true\n",
           ix=idx("ix", "xo", "i", "xi").replace("      %", "        %"),
           iy=idx("iy", "yo", "j", "yi").replace("      %", "            %"))


def ger2(p, t):
    """syr2's two rank-one updates in one pass: A += alpha x y^T, then += alpha y x^T, the same two fmas in the same
    order as two ger launches (bit-identical), A read and written once; mask as ger's"""
    s = ger(p, t).replace("@{p}ger(".format(p=p), "@{p}ger2(".format(p=p))
    # x_i and y_i (the row's), x_j alongside y_j
    s = s.replace("        %xv = memref.load %x[%ix] : memref<?x{t}, 1>\n".format(t=t),
                  "        %xv = memref.load %x[%ix] : memref<?x{t}, 1>\n".format(t=t)
                  + idx("iy2", "yo", "i", "yi").replace("      %", "        %")
                  + "        %yv2 = memref.load %y[%iy2] : memref<?x{t}, 1>\n".format(t=t))
    s = s.replace("            %ay = arith.mulf %alpha, %yv : {t}\n".format(t=t),
                  "            %ay = arith.mulf %alpha, %yv : {t}\n".format(t=t)
                  + idx("ix2", "xo", "j", "xi").replace("      %", "            %")
                  + "            %xv2 = memref.load %x[%ix2] : memref<?x{t}, 1>\n".format(t=t)
                  + "            %ax = arith.mulf %alpha, %xv2 : {t}\n".format(t=t))
    s = s.replace("            %r = math.fma %xv, %ay, %av : {t}\n".format(t=t),
                  "            %r1 = math.fma %xv, %ay, %av : {t}\n            %r = math.fma %yv2, %ax, %r1 : {t}\n".format(t=t))
    assert s.count("%r1 =") == 1 and s.count("%yv2 =") == 1 and s.count("%xv2 =") == 1
    return s


def bmv(p, t):
    """banded y = alpha op(A) x + beta y without a dense copy: one thread per row i of op(A) (grid stride), the sum over
    its band j in [i - lo, i + hi] (clamped to the columns). A(r, c) (A's own coordinates: (i, j), or (j, i) with
    mode bit 16 transposed) is a[off + r - c + c lda] in LAPACK band storage: general (off = ku); bit 1 symmetric
    (r, c swapped into the stored triangle, bit 4 upper; off = k upper, 0 lower); bit 2 triangular (0 outside the
    stored triangle, 1 on the diagonal with bit 8 unit). y is not read when bf is 0"""
    return """    gpu.func @{p}bmv(%rows: i32, %cols: i32, %mode: i32, %lo: i32, %hi: i32, %off: i32, %alpha: {t}, %a: memref<?x{t}, 1>, %lda: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %beta: {t}, %bf: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %m1 = arith.constant 1 : i32
      %m2 = arith.constant 2 : i32
      %m4 = arith.constant 4 : i32
      %m8 = arith.constant 8 : i32
      %m16 = arith.constant 16 : i32
      %zero = arith.constant 0.0 : {t}
      %one = arith.constant 1.0 : {t}
      %true = arith.constant true
      %b1 = arith.andi %mode, %m1 : i32
      %sym = arith.cmpi ne, %b1, %c0 : i32
      %b2 = arith.andi %mode, %m2 : i32
      %tri = arith.cmpi ne, %b2, %c0 : i32
      %b4 = arith.andi %mode, %m4 : i32
      %up = arith.cmpi ne, %b4, %c0 : i32
      %b8 = arith.andi %mode, %m8 : i32
      %unit = arith.cmpi ne, %b8, %c0 : i32
      %b16 = arith.andi %mode, %m16 : i32
      %tr = arith.cmpi ne, %b16, %c0 : i32
      %rb = arith.cmpi ne, %bf, %c0 : i32
      %cm1 = arith.subi %cols, %c1 : i32
      scf.for %r0 = %i to %rows step %stride : i32 {{
        %jl0 = arith.subi %r0, %lo : i32
        %jlo = arith.maxsi %jl0, %c0 : i32
        %jh0 = arith.addi %r0, %hi : i32
        %jh1 = arith.minsi %jh0, %cm1 : i32
        %jend = arith.addi %jh1, %c1 : i32
        %acc = scf.for %j = %jlo to %jend step %c1 iter_args(%s = %zero) -> ({t}) : i32 {{
          %r = arith.select %tr, %j, %r0 : i32
          %c = arith.select %tr, %r0, %j : i32
          // symmetric: into the stored triangle
          %rgt = arith.cmpi sgt, %r, %c : i32
          %rlt = arith.cmpi slt, %r, %c : i32
          %wrong = arith.select %up, %rgt, %rlt : i1
          %sw = arith.andi %sym, %wrong : i1
          %rr = arith.select %sw, %c, %r : i32
          %cc = arith.select %sw, %r, %c : i32
          // triangular: outside the stored triangle 0, a unit diagonal 1
          %outt = arith.andi %tri, %wrong : i1
          %dg = arith.cmpi eq, %r, %c : i32
          %ud0 = arith.andi %tri, %unit : i1
          %ud = arith.andi %ud0, %dg : i1
          %noload0 = arith.ori %outt, %ud : i1
          %ld = arith.xori %noload0, %true : i1
          %v = scf.if %ld -> ({t}) {{
            %d0 = arith.subi %rr, %cc : i32
            %d1 = arith.addi %off, %d0 : i32
            %cl = arith.muli %cc, %lda : i32
            %ai = arith.addi %d1, %cl : i32
            %ax = arith.index_cast %ai : i32 to index
            %av = memref.load %a[%ax] : memref<?x{t}, 1>
            scf.yield %av : {t}
          }} else {{
            %cv = arith.select %ud, %one, %zero : {t}
            scf.yield %cv : {t}
          }}
{ixj}          %xv = memref.load %x[%ixj] : memref<?x{t}, 1>
          %s1 = math.fma %v, %xv, %s : {t}
          scf.yield %s1 : {t}
        }}
{iyr}        %as = arith.mulf %alpha, %acc : {t}
        %w = scf.if %rb -> ({t}) {{
          %yv = memref.load %y[%iyr] : memref<?x{t}, 1>
          %w1 = math.fma %beta, %yv, %as : {t}
          scf.yield %w1 : {t}
        }} else {{
          scf.yield %as : {t}
        }}
        memref.store %w, %y[%iyr] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ixj=idx("ixj", "xo", "j", "xi").replace("      %", "          %"),
           iyr=idx("iyr", "yo", "r0", "yi").replace("      %", "        %"))


def geam(p, t):
    """C = alpha A~ + beta op(B) elementwise (mode bit 6 clear) or C = alpha A~ * op(B) (bit 6, dgmm: B a vector
    with a zero stride), m x n; C(i, j) = c[co + i crs + j ccs]; with mode bit 7 only i <= j is written, bit 8 only
    i >= j. A~(i, j) is A in the storage of mode & 3: 0 general (a[ao + i ars + j acs]); otherwise (lda = acs) the
    structured matrix of bits 2 symmetric, 3 triangular, 4 upper (the stored triangle), 5 unit diagonal, as a
    dense matrix: 1 full storage, 2 banded (kl sub- / ku superdiagonals, LAPACK band storage; kl for symmetric /
    triangular), 3 packed. A is not read where alpha is 0 (except products), B where beta is 0. Bit 13 writes C
    packed (the triangle of bit 4, from co; with bit 7 / 8 masking the other)."""
    L = lambda s: s.format(t=t)
    return """    gpu.func @{p}geam(%m: i32, %n: i32, %mode: i32, %alpha: {t}, %a: memref<?x{t}, 1>, %ao: i32, %ars: i32, %acs: i32, %kl: i32, %ku: i32, %beta: {t}, %b: memref<?x{t}, 1>, %bo: i32, %brs: i32, %bcs: i32, %c: memref<?x{t}, 1>, %co: i32, %crs: i32, %ccs: i32) kernel {{
{g2d}      %true = arith.constant true
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %c3 = arith.constant 3 : i32
      %zero = arith.constant 0.0 : {t}
      %one = arith.constant 1.0 : {t}
      %bit = arith.constant 1 : i32
      %kind = arith.andi %mode, %c3 : i32
      %m4 = arith.constant 4 : i32
      %m8 = arith.constant 8 : i32
      %m16 = arith.constant 16 : i32
      %m32 = arith.constant 32 : i32
      %m64 = arith.constant 64 : i32
      %m128 = arith.constant 128 : i32
      %m256 = arith.constant 256 : i32
      %b4 = arith.andi %mode, %m4 : i32
      %sym = arith.cmpi ne, %b4, %c0 : i32
      %b8 = arith.andi %mode, %m8 : i32
      %tri = arith.cmpi ne, %b8, %c0 : i32
      %b16 = arith.andi %mode, %m16 : i32
      %up = arith.cmpi ne, %b16, %c0 : i32
      %b32 = arith.andi %mode, %m32 : i32
      %unit = arith.cmpi ne, %b32, %c0 : i32
      %b64 = arith.andi %mode, %m64 : i32
      %prod = arith.cmpi ne, %b64, %c0 : i32
      %b128 = arith.andi %mode, %m128 : i32
      %wu = arith.cmpi ne, %b128, %c0 : i32
      %b256 = arith.andi %mode, %m256 : i32
      %wl = arith.cmpi ne, %b256, %c0 : i32
      %isgen = arith.cmpi eq, %kind, %c0 : i32
      %isband = arith.cmpi eq, %kind, %c2 : i32
      %ispk = arith.cmpi eq, %kind, %c3 : i32
      %structd = arith.ori %sym, %tri : i1
      %az = arith.cmpf oeq, %alpha, %zero : {t}
      %naz = arith.xori %az, %true : i1
      %reada = arith.ori %naz, %prod : i1
      %bz = arith.cmpf oeq, %beta, %zero : {t}
      %nbz = arith.xori %bz, %true : i1
      %readb = arith.ori %nbz, %prod : i1
      %n2 = arith.addi %n, %n : i32
      %inm = arith.cmpi slt, %i, %m : i32
      scf.if %inm {{
        scf.for %j = %j0 to %n step %js : i32 {{
          %le = arith.cmpi sle, %i, %j : i32
          %ge = arith.cmpi sge, %i, %j : i32
          %nle = arith.xori %le, %true : i1
          %nge = arith.xori %ge, %true : i1
          %s1 = arith.andi %wu, %nle : i1
          %s2 = arith.andi %wl, %nge : i1
          %skip = arith.ori %s1, %s2 : i1
          %go = arith.xori %skip, %true : i1
          scf.if %go {{
            %av = scf.if %reada -> ({t}) {{
              %v = scf.if %isgen -> ({t}) {{
                %g0 = arith.muli %i, %ars : i32
                %g1 = arith.muli %j, %acs : i32
                %g2 = arith.addi %g0, %g1 : i32
                %g3 = arith.addi %ao, %g2 : i32
                %gi = arith.index_cast %g3 : i32 to index
                %gv = memref.load %a[%gi] : memref<?x{t}, 1>
                scf.yield %gv : {t}
              }} else {{
                %intri = arith.select %up, %le, %ge : i1
                %notin = arith.xori %intri, %true : i1
                %swap = arith.andi %sym, %notin : i1
                %si = arith.select %swap, %j, %i : i32
                %sj = arith.select %swap, %i, %j : i32
                %zo = arith.andi %tri, %notin : i1
                %dg = arith.cmpi eq, %i, %j : i32
                %u1 = arith.andi %tri, %unit : i1
                %isone = arith.andi %u1, %dg : i1
                // banded: the distance from the diagonal and the row in band storage
                %dup = arith.subi %sj, %si : i32
                %dlo = arith.subi %si, %sj : i32
                %d = arith.select %up, %dup, %dlo : i32
                %klsi = arith.addi %kl, %si : i32
                %rup = arith.subi %klsi, %sj : i32
                %rs = arith.select %up, %rup, %dlo : i32
                %imj = arith.subi %i, %j : i32
                %jmi = arith.subi %j, %i : i32
                %gb1 = arith.cmpi sle, %imj, %kl : i32
                %gb2 = arith.cmpi sle, %jmi, %ku : i32
                %gbv = arith.andi %gb1, %gb2 : i1
                %gbr = arith.addi %ku, %imj : i32
                %sbv = arith.cmpi sle, %d, %kl : i32
                %bv = arith.select %structd, %sbv, %gbv : i1
                %br = arith.select %structd, %rs, %gbr : i32
                %bc = arith.select %structd, %sj, %j : i32
                %bcl = arith.muli %bc, %acs : i32
                %bidx = arith.addi %br, %bcl : i32
                // packed
                %sj1 = arith.addi %sj, %c1 : i32
                %pu0 = arith.muli %sj, %sj1 : i32
                %pu1 = arith.divsi %pu0, %c2 : i32
                %pu = arith.addi %si, %pu1 : i32
                %nsj = arith.subi %n2, %sj : i32
                %nsj1 = arith.subi %nsj, %c1 : i32
                %pl0 = arith.muli %sj, %nsj1 : i32
                %pl1 = arith.divsi %pl0, %c2 : i32
                %pl = arith.addi %si, %pl1 : i32
                %pidx = arith.select %up, %pu, %pl : i32
                %fl = arith.muli %sj, %acs : i32
                %fidx = arith.addi %si, %fl : i32
                %x1 = arith.select %ispk, %pidx, %fidx : i32
                %x2 = arith.select %isband, %bidx, %x1 : i32
                %x3 = arith.addi %ao, %x2 : i32
                %nzo = arith.xori %zo, %true : i1
                %nb = arith.xori %isband, %true : i1
                %bok = arith.ori %nb, %bv : i1
                %valid = arith.andi %nzo, %bok : i1
                %sv = scf.if %valid -> ({t}) {{
                  %xi_ = arith.index_cast %x3 : i32 to index
                  %lv = memref.load %a[%xi_] : memref<?x{t}, 1>
                  scf.yield %lv : {t}
                }} else {{
                  scf.yield %zero : {t}
                }}
                %sv1 = arith.select %isone, %one, %sv : {t}
                scf.yield %sv1 : {t}
              }}
              scf.yield %v : {t}
            }} else {{
              scf.yield %zero : {t}
            }}
            %bval = scf.if %readb -> ({t}) {{
              %h0 = arith.muli %i, %brs : i32
              %h1 = arith.muli %j, %bcs : i32
              %h2 = arith.addi %h0, %h1 : i32
              %h3 = arith.addi %bo, %h2 : i32
              %hi = arith.index_cast %h3 : i32 to index
              %hv = memref.load %b[%hi] : memref<?x{t}, 1>
              scf.yield %hv : {t}
            }} else {{
              scf.yield %zero : {t}
            }}
            %pa = arith.mulf %alpha, %av : {t}
            %pr = arith.mulf %pa, %bval : {t}
            %sb = arith.mulf %beta, %bval : {t}
            %sm = math.fma %alpha, %av, %sb : {t}
            %sm1 = arith.select %bz, %pa, %sm : {t}
            %res = arith.select %prod, %pr, %sm1 : {t}
            %k0 = arith.muli %i, %crs : i32
            %k1 = arith.muli %j, %ccs : i32
            %k2 = arith.addi %k0, %k1 : i32
            %k3 = arith.addi %co, %k2 : i32
            // packed output (bit 13): column j of the triangle at j (j + 1) / 2 (upper) or j (2 n - j - 1) / 2
            %m8192 = arith.constant 8192 : i32
            %b8192 = arith.andi %mode, %m8192 : i32
            %pko = arith.cmpi ne, %b8192, %c0 : i32
            %oj1 = arith.addi %j, %c1 : i32
            %ou0 = arith.muli %j, %oj1 : i32
            %ou1 = arith.divsi %ou0, %c2 : i32
            %ou = arith.addi %i, %ou1 : i32
            %onj = arith.subi %n2, %j : i32
            %onj1 = arith.subi %onj, %c1 : i32
            %ol0 = arith.muli %j, %onj1 : i32
            %ol1 = arith.divsi %ol0, %c2 : i32
            %ol = arith.addi %i, %ol1 : i32
            %opk = arith.select %up, %ou, %ol : i32
            %opk2 = arith.addi %co, %opk : i32
            %k4 = arith.select %pko, %opk2, %k3 : i32
            %ki = arith.index_cast %k4 : i32 to index
            memref.store %res, %c[%ki] : memref<?x{t}, 1>
          }}
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, g2d=g2d())


def trsv(p, t):
    """solves M x = alpha b in place (x holds b), M(i, j) = a[ao + i ars + j acs] lower (lower != 0) or upper
    triangular, unit diagonal (unit != 0) or not, batched over block y (A sa, x sx elements apart); one SIMD group per vector (block x: vector x + vb * block, the
    columns or rows of trsm's B). Lane l owns the elements i = l mod 32: each step the owner of the next unknown
    solves it and broadcasts it (a shuffle), every lane updates its remaining elements: no memory is shared."""
    return """    gpu.func @{p}trsv(%n: i32, %a: memref<?x{t}, 1>, %ao: i32, %ars: i32, %acs: i32, %lower: i32, %unit: i32, %alpha: {t}, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %xb: i32, %sa: i32, %sx: i32) kernel {{
      %bid = gpu.block_id x
      %byd = gpu.block_id y
      %byi = arith.index_cast %byd : index to i32
      %bsa = arith.muli %byi, %sa : i32
      %aoz = arith.addi %ao, %bsa : i32
      %bsx = arith.muli %byi, %sx : i32
      %tid = gpu.thread_id x
      %bi = arith.index_cast %bid : index to i32
      %lane = arith.index_cast %tid : index to i32
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c31 = arith.constant 31 : i32
      %c32 = arith.constant 32 : i32
      %zero = arith.constant 0.0 : {t}
      %vb = arith.muli %bi, %xb : i32
      %base0 = arith.addi %xo, %vb : i32
      %base = arith.addi %base0, %bsx : i32
      %lw = arith.cmpi ne, %lower, %c0 : i32
      %un = arith.cmpi ne, %unit, %c0 : i32
      scf.for %r = %lane to %n step %c32 : i32 {{
        %q0 = arith.muli %r, %xi : i32
        %q1 = arith.addi %base, %q0 : i32
        %qi = arith.index_cast %q1 : i32 to index
        %qv = memref.load %x[%qi] : memref<?x{t}, 1>
        %qa = arith.mulf %alpha, %qv : {t}
        memref.store %qa, %x[%qi] : memref<?x{t}, 1>
      }}
      %nm1 = arith.subi %n, %c1 : i32
      scf.for %s = %c0 to %n step %c1 : i32 {{
        %back = arith.subi %nm1, %s : i32
        %j = arith.select %lw, %s, %back : i32
        %owner = arith.andi %j, %c31 : i32
        %own = arith.cmpi eq, %lane, %owner : i32
        %jr = arith.muli %j, %ars : i32
        %jc = arith.muli %j, %acs : i32
        %v = scf.if %own -> ({t}) {{
          %x0 = arith.muli %j, %xi : i32
          %x1 = arith.addi %base, %x0 : i32
          %xx = arith.index_cast %x1 : i32 to index
          %xv = memref.load %x[%xx] : memref<?x{t}, 1>
          %r = scf.if %un -> ({t}) {{
            scf.yield %xv : {t}
          }} else {{
            %d0 = arith.addi %jr, %jc : i32
            %d1 = arith.addi %aoz, %d0 : i32
            %dx = arith.index_cast %d1 : i32 to index
            %dv = memref.load %a[%dx] : memref<?x{t}, 1>
            %q = arith.divf %xv, %dv : {t}
            scf.yield %q : {t}
          }}
          memref.store %r, %x[%xx] : memref<?x{t}, 1>
          scf.yield %r : {t}
        }} else {{
          scf.yield %zero : {t}
        }}
        %xj, %ok = gpu.shuffle idx %v, %owner, %c32 : {t}
        %j1 = arith.addi %j, %c1 : i32
        %st = arith.select %lw, %j1, %c0 : i32
        %en = arith.select %lw, %n, %j : i32
        %ls = arith.subi %lane, %st : i32
        %lm = arith.andi %ls, %c31 : i32
        %i0 = arith.addi %st, %lm : i32
        %acol = arith.addi %aoz, %jc : i32
        scf.for %i = %i0 to %en step %c32 : i32 {{
          %y0 = arith.muli %i, %xi : i32
          %y1 = arith.addi %base, %y0 : i32
          %yx = arith.index_cast %y1 : i32 to index
          %yv = memref.load %x[%yx] : memref<?x{t}, 1>
          %e0 = arith.muli %i, %ars : i32
          %e1 = arith.addi %acol, %e0 : i32
          %ex = arith.index_cast %e1 : i32 to index
          %ev = memref.load %a[%ex] : memref<?x{t}, 1>
          %ne = arith.negf %ev : {t}
          %u = math.fma %ne, %xj, %yv : {t}
          memref.store %u, %x[%yx] : memref<?x{t}, 1>
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t)


def gemv_ybeta(t, ind):
    """y[%iy] = alpha %sum + beta y[%iy] (y not read where beta is 0)"""
    s = """%bz = arith.cmpf oeq, %beta, %zero : {t}
%yv = scf.if %bz -> ({t}) {{
  scf.yield %zero : {t}
}} else {{
  %y0 = memref.load %y[%iy] : memref<?x{t}, 1>
  %by = arith.mulf %beta, %y0 : {t}
  scf.yield %by : {t}
}}
%res = math.fma %alpha, %sum, %yv : {t}
memref.store %res, %y[%iy] : memref<?x{t}, 1>
""".format(t=t)
    return "".join(ind + l + "\n" for l in s.splitlines())


GEMV_ARGS = ("%m: i32, %n: i32, %alpha: {t}, %a: memref<?x{t}, 1>, %ao: i32, %ars: i32, %acs: i32, %sa: i32, "
             "%x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %sx: i32, %beta: {t}, %y: memref<?x{t}, 1>, %yo: i32, "
             "%yi: i32, %sy: i32, %tri: i32")


def gemv_head(t):
    return """      %bz_ = gpu.block_id y
      %bzi = arith.index_cast %bz_ : index to i32
      %zsa = arith.muli %bzi, %sa : i32
      %ab = arith.addi %ao, %zsa : i32
      %zsx = arith.muli %bzi, %sx : i32
      %xb = arith.addi %xo, %zsx : i32
      %zsy = arith.muli %bzi, %sy : i32
      %yb = arith.addi %yo, %zsy : i32
      %zero = arith.constant 0.0 : {t}
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %mm1 = arith.subi %m, %c1 : i32
      // the triangle read (column j of row i): 0 all, 1 j <= i, 2 j < i, 3 j >= i, 4 j > i
      %c2_ = arith.constant 2 : i32
      %c3_ = arith.constant 3 : i32
      %t_lo = arith.cmpi sge, %tri, %c3_ : i32
      %t_hi0 = arith.cmpi sge, %tri, %c1 : i32
      %t_hi1 = arith.cmpi sle, %tri, %c2_ : i32
      %t_hi = arith.andi %t_hi0, %t_hi1 : i1
      %t_strict0 = arith.cmpi eq, %tri, %c2_ : i32
      %c4_ = arith.constant 4 : i32
      %t_strict1 = arith.cmpi eq, %tri, %c4_ : i32
      %t_strict = arith.ori %t_strict0, %t_strict1 : i1
""".format(t=t)


GEMV_TRI_PRE = """        // (a triangle: the block's columns [rr, n) or [0, min(n, rr + 32)), each lane's own bound by a select)
        %jlo0 = arith.select %t_lo, %rr, %c0 : i32
        %jlo = arith.addi %jlo0, %tyi : i32
        %rr32 = arith.addi %rr, %c32 : i32
        %rrn = arith.minsi %rr32, %n : i32
        %jhi = arith.select %t_hi, %rrn, %n : i32
        %tany = arith.cmpi ne, %tri, %c0 : i32
"""
GEMV_TRI_MASK = """          %ns0 = math.fma %av, %xv, %s : {t}
          %jle = arith.cmpi sle, %j, %r : i32
          %jlt = arith.cmpi slt, %j, %r : i32
          %jge = arith.cmpi sge, %j, %r : i32
          %jgt = arith.cmpi sgt, %j, %r : i32
          %oklo = arith.select %t_strict, %jgt, %jge : i1
          %okhi = arith.select %t_strict, %jlt, %jle : i1
          %okt = arith.select %t_lo, %oklo, %okhi : i1
          %true_ = arith.constant true
          %ok = arith.select %tany, %okt, %true_ : i1
          %ns = arith.select %ok, %ns0, %s : {t}
"""
GEMV_PLAIN = """          %ns = math.fma %av, %xv, %s : {t}
"""


GEMV_N_LOOP = """        %acc = scf.for %j = {jlo} to {jhi} step %c8 iter_args(%s = %zero) -> ({t}) : i32 {{
"""
# (non-triangle f32; f64 was 3% slower, 679 -> 697 us at 4096x4096) four columns an iteration, their loads issued together, summed in the same order as one at a time;
# then the remaining columns one at a time
GEMV_N_UNROLL = """        %u_cnt0 = arith.subi {jhi}, {jlo} : i32
        %u_cnt1 = arith.maxsi %u_cnt0, %c0 : i32
        %u_dym1 = arith.subi %c8, %c1 : i32
        %u_cnt2 = arith.addi %u_cnt1, %u_dym1 : i32
        %u_T = arith.divui %u_cnt2, %c8 : i32
        %u_c2 = arith.constant 2 : i32
        %u_T4 = arith.shrui %u_T, %u_c2 : i32
        %u_dy4 = arith.shli %c8, %u_c2 : i32
        %u_dy2 = arith.addi %c8, %c8 : i32
        %u_dy3 = arith.addi %u_dy2, %c8 : i32
        %u_acc = scf.for %k = %c0 to %u_T4 step %c1 iter_args(%us = %zero) -> ({t}) : i32 {{
          %u_k4 = arith.muli %k, %u_dy4 : i32
          %u_j0 = arith.addi {jlo}, %u_k4 : i32
          %u_j1 = arith.addi %u_j0, %c8 : i32
          %u_j2 = arith.addi %u_j0, %u_dy2 : i32
          %u_j3 = arith.addi %u_j0, %u_dy3 : i32
{loads}          %u_s0 = math.fma %u_a0, %u_x0, %us : {t}
          %u_s1 = math.fma %u_a1, %u_x1, %u_s0 : {t}
          %u_s2 = math.fma %u_a2, %u_x2, %u_s1 : {t}
          %u_s3 = math.fma %u_a3, %u_x3, %u_s2 : {t}
          scf.yield %u_s3 : {t}
        }}
        %u_T4x4 = arith.shli %u_T4, %u_c2 : i32
        %u_jt0 = arith.muli %u_T4x4, %c8 : i32
        %u_jt = arith.addi {jlo}, %u_jt0 : i32
        %acc = scf.for %j = %u_jt to {jhi} step %c8 iter_args(%s = %u_acc) -> ({t}) : i32 {{
""".replace("{loads}", "".join("""          %u_ja{q} = arith.muli %u_j{q}, %acs : i32
          %u_ia{q}_ = arith.addi %abase, %u_ja{q} : i32
          %u_ia{q} = arith.index_cast %u_ia{q}_ : i32 to index
          %u_jx{q} = arith.muli %u_j{q}, %xi : i32
          %u_ix{q}_ = arith.addi %xb, %u_jx{q} : i32
          %u_ix{q} = arith.index_cast %u_ix{q}_ : i32 to index
          %u_a{q} = memref.load %a[%u_ia{q}] : memref<?x{t}, 1>
          %u_x{q} = memref.load %x[%u_ix{q}] : memref<?x{t}, 1>
""".replace("{q}", str(q)) for q in range(4)))


def gemv_n(p, t, tri=False):
    """y = alpha op(A) x + beta y, op(A) m x n (A(i, j) = a[ao + i ars + j acs]), for row-contiguous columns
    (ars 1): blocks of 32 x dy threads (dy <= 32), 32 rows (a SIMD group's lanes, coalesced) by dy SIMD groups that
    split the columns; their partial sums are added in threadgroup memory (in a fixed order). Batched over grid y."""
    return """    gpu.func @{p}gemv_n{suf}({args}) workgroup(%part: memref<1024x{t}, 3>) kernel {{
{head}      %tx = gpu.thread_id x
      %ty = gpu.thread_id y
      %bx = gpu.block_id x
      %gx = gpu.grid_dim x
      %txi = arith.index_cast %tx : index to i32
      %tyi = arith.index_cast %ty : index to i32
      %bxi = arith.index_cast %bx : index to i32
      %gxi = arith.index_cast %gx : index to i32
      %dy = gpu.block_dim y
      %c8 = arith.index_cast %dy : index to i32
      %c32 = arith.constant 32 : i32
      %r0b = arith.muli %bxi, %c32 : i32
      %r0 = arith.addi %r0b, %txi : i32
      %rstep = arith.muli %gxi, %c32 : i32
      %ty32 = arith.muli %tyi, %c32 : i32
      %slot0 = arith.addi %ty32, %txi : i32
      %slot = arith.index_cast %slot0 : i32 to index
      %is0 = arith.cmpi eq, %tyi, %c0 : i32
      // the rows of all blocks: every thread of a block runs the same number of iterations (barriers)
      scf.for %rr = %r0b to %m step %rstep : i32 {{
        %r = arith.addi %rr, %txi : i32
        %rc = arith.minsi %r, %mm1 : i32
        %rofs = arith.muli %rc, %ars : i32
        %abase = arith.addi %ab, %rofs : i32
{tpre}{loop}          %ja = arith.muli %j, %acs : i32
          %ia_ = arith.addi %abase, %ja : i32
          %ia = arith.index_cast %ia_ : i32 to index
          %jx = arith.muli %j, %xi : i32
          %ix_ = arith.addi %xb, %jx : i32
          %ix = arith.index_cast %ix_ : i32 to index
          %av = memref.load %a[%ia] : memref<?x{t}, 1>
          %xv = memref.load %x[%ix] : memref<?x{t}, 1>
{tmask}          scf.yield %ns : {t}
        }}
        memref.store %acc, %part[%slot] : memref<1024x{t}, 3>
        gpu.barrier
        %inm = arith.cmpi slt, %r, %m : i32
        %fin = arith.andi %is0, %inm : i1
        scf.if %fin {{
          %sum = scf.for %q = %c0 to %c8 step %c1 iter_args(%s2 = %zero) -> ({t}) : i32 {{
            %q32 = arith.muli %q, %c32 : i32
            %qs_ = arith.addi %q32, %txi : i32
            %qs = arith.index_cast %qs_ : i32 to index
            %pv = memref.load %part[%qs] : memref<1024x{t}, 3>
            %ns2 = arith.addf %s2, %pv : {t}
            scf.yield %ns2 : {t}
          }}
          %ry = arith.muli %r, %yi : i32
          %iy_ = arith.addi %yb, %ry : i32
          %iy = arith.index_cast %iy_ : i32 to index
{ybeta}        }}
        gpu.barrier
      }}
      gpu.return
    }}
""".format(p=p, t=t, args=GEMV_ARGS.format(t=t), head=gemv_head(t), ybeta=gemv_ybeta(t, "          "),
           suf="tri" if tri else "", jlo="%jlo" if tri else "%tyi", jhi="%jhi" if tri else "%n",
           tpre=GEMV_TRI_PRE if tri else "", tmask=(GEMV_TRI_MASK if tri else GEMV_PLAIN).format(t=t),
           loop=(GEMV_N_LOOP if tri or t == "f64" or os.environ.get("ZLUDA_GEN_GEMV_N_U1") else GEMV_N_UNROLL).format(t=t, jlo="%jlo" if tri else "%tyi", jhi="%jhi" if tri else "%n"))


def gemv_ntri(p, t):
    return gemv_n(p, t, True)


def gemv_t(p, t):
    """the same for column-contiguous rows (acs 1) or few rows: a SIMD group per row (lanes split the row,
    coalesced), 8 rows per block of 256 threads; the lanes' sums are reduced across the SIMD group."""
    return """    gpu.func @{p}gemv_t({args}) kernel {{
{head}      %tid = gpu.thread_id x
      %bx = gpu.block_id x
      %gx = gpu.grid_dim x
      %sg = gpu.subgroup_id : index
      %lanex = gpu.lane_id
      %lane = arith.index_cast %lanex : index to i32
      %sgi = arith.index_cast %sg : index to i32
      %bxi = arith.index_cast %bx : index to i32
      %gxi = arith.index_cast %gx : index to i32
      %c8 = arith.constant 8 : i32
      %c32 = arith.constant 32 : i32
      %r0b = arith.muli %bxi, %c8 : i32
      %r0 = arith.addi %r0b, %sgi : i32
      %rstep = arith.muli %gxi, %c8 : i32
      %is0 = arith.cmpi eq, %lane, %c0 : i32
      scf.for %r = %r0 to %m step %rstep : i32 {{
        %rofs = arith.muli %r, %ars : i32
        %abase = arith.addi %ab, %rofs : i32
        // (a triangle: the row's columns [r (+1), n) or [0, r (+1)))
        %r1 = arith.addi %r, %c1 : i32
        %rlo = arith.select %t_strict, %r1, %r : i32
        %rhi = arith.select %t_strict, %r, %r1 : i32
        %jlo0 = arith.select %t_lo, %rlo, %c0 : i32
        %jlo = arith.addi %jlo0, %lane : i32
        %rhin = arith.minsi %rhi, %n : i32
        %jhi = arith.select %t_hi, %rhin, %n : i32
        %acc = scf.for %j = %jlo to %jhi step %c32 iter_args(%s = %zero) -> ({t}) : i32 {{
          %ja = arith.muli %j, %acs : i32
          %ia_ = arith.addi %abase, %ja : i32
          %ia = arith.index_cast %ia_ : i32 to index
          %jx = arith.muli %j, %xi : i32
          %ix_ = arith.addi %xb, %jx : i32
          %ix = arith.index_cast %ix_ : i32 to index
          %av = memref.load %a[%ia] : memref<?x{t}, 1>
          %xv = memref.load %x[%ix] : memref<?x{t}, 1>
          %ns = math.fma %av, %xv, %s : {t}
          scf.yield %ns : {t}
        }}
        %sum = gpu.subgroup_reduce add %acc : ({t}) -> {t}
        scf.if %is0 {{
          %ry = arith.muli %r, %yi : i32
          %iy_ = arith.addi %yb, %ry : i32
          %iy = arith.index_cast %iy_ : i32 to index
{ybeta}        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, args=GEMV_ARGS.format(t=t), head=gemv_head(t), ybeta=gemv_ybeta(t, "          "))


# --------------------------------------------------------------------------------------------- complex (c, z)
# A complex vector or matrix is its real type's memref, interleaved: element k is (re, im) at 2 k, 2 k + 1; offsets,
# increments and strides are in complex elements.

def cidx(name, off, i, inc, ind="      "):
    """%name_r / %name_i: the real and imaginary indexes of element off + i * inc"""
    return ("""{ind}%{n}_m = arith.muli %{i}, %{inc} : i32
{ind}%{n}_a = arith.addi %{off}, %{n}_m : i32
{ind}%{n}_2 = arith.addi %{n}_a, %{n}_a : i32
{ind}%{n}_3 = arith.addi %{n}_2, %c1_ : i32
{ind}%{n}_r = arith.index_cast %{n}_2 : i32 to index
{ind}%{n}_i = arith.index_cast %{n}_3 : i32 to index
""").format(n=name, off=off, i=i, inc=inc, ind=ind)


def cld(v, mem, n, t, ind="      "):
    return ("{ind}%{v}r = memref.load %{m}[%{n}_r] : memref<?x{t}, 1>\n"
            "{ind}%{v}i = memref.load %{m}[%{n}_i] : memref<?x{t}, 1>\n").format(v=v, m=mem, n=n, t=t, ind=ind)


def cst(v, mem, n, t, ind="      "):
    return ("{ind}memref.store %{v}r, %{m}[%{n}_r] : memref<?x{t}, 1>\n"
            "{ind}memref.store %{v}i, %{m}[%{n}_i] : memref<?x{t}, 1>\n").format(v=v, m=mem, n=n, t=t, ind=ind)


def cfma(o, ar, ai, br, bi, cr, ci, t, ind="      "):
    """%o r/i = a * b + c (complex)"""
    return ("""{ind}%{o}_p = arith.mulf %{ai}, %{bi} : {t}
{ind}%{o}_q = arith.subf %{cr}, %{o}_p : {t}
{ind}%{o}r = math.fma %{ar}, %{br}, %{o}_q : {t}
{ind}%{o}_s = arith.mulf %{ai}, %{br} : {t}
{ind}%{o}_u = arith.addf %{ci}, %{o}_s : {t}
{ind}%{o}i = math.fma %{ar}, %{bi}, %{o}_u : {t}
""").format(o=o, ar=ar, ai=ai, br=br, bi=bi, cr=cr, ci=ci, t=t, ind=ind)


def caxpy(p, t):
    """y = alpha x + y (mode 0), x = alpha x (mode 1: scal, y unused)"""
    return """    gpu.func @{p}axpy(%n: i32, %mode: i32, %ar: {t}, %ai: {t}, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32) kernel {{
{gid}      %c1_ = arith.constant 1 : i32
      %c0_ = arith.constant 0 : i32
      %zero = arith.constant 0.0 : {t}
      %sc = arith.cmpi ne, %mode, %c0_ : i32
      scf.for %k = %i to %n step %stride : i32 {{
{ix}{lx}        scf.if %sc {{
{s}{sx}        }} else {{
{iy}{ly}{a}{sy}        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ix=cidx("ix", "xo", "k", "xi", "        "), lx=cld("X", "x", "ix", t, "        "),
           iy=cidx("iy", "yo", "k", "yi", "          "), ly=cld("Y", "y", "iy", t, "          "),
           a=cfma("R", "ar", "ai", "Xr", "Xi", "Yr", "Yi", t, "          "), sy=cst("R", "y", "iy", t, "          "),
           s=cfma("s", "ar", "ai", "Xr", "Xi", "zero", "zero", t, "          "), sx=cst("s", "x", "ix", t, "          "))


def creduce(p, t):
    """partial complex sums per block of one SIMD group: op 0 x . y, 1 conj(x) . y, 3 the sum of x (final pass)"""
    return """    gpu.func @{p}reduce(%n: i32, %op: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32, %out: memref<?x{t}, 1>) kernel {{
{gid}      %c1_ = arith.constant 1 : i32
      %c3 = arith.constant 3 : i32
      %zero = arith.constant 0.0 : {t}
      %one = arith.constant 1.0 : {t}
      %fin = arith.cmpi eq, %op, %c3 : i32
      %cj = arith.cmpi eq, %op, %c1_ : i32
      %r:2 = scf.for %k = %i to %n step %stride iter_args(%sr = %zero, %si = %zero) -> ({t}, {t}) : i32 {{
{ix}{lx}        %xin = arith.negf %Xi : {t}
        %xc = arith.select %cj, %xin, %Xi : {t}
        %v:2 = scf.if %fin -> ({t}, {t}) {{
          %a1 = arith.addf %sr, %Xr : {t}
          %a2 = arith.addf %si, %Xi : {t}
          scf.yield %a1, %a2 : {t}, {t}
        }} else {{
{iy}{ly}{f}          scf.yield %qr, %qi : {t}, {t}
        }}
        scf.yield %v#0, %v#1 : {t}, {t}
      }}
      %s0 = gpu.subgroup_reduce add %r#0 : ({t}) -> {t}
      %s1 = gpu.subgroup_reduce add %r#1 : ({t}) -> {t}
      %lane = gpu.lane_id
      %c0i = arith.constant 0 : index
      %first = arith.cmpi eq, %lane, %c0i : index
      scf.if %first {{
        %b2 = arith.addi %bid, %bid : index
        %b3 = arith.addi %b2, %c1i : index
        memref.store %s0, %out[%b2] : memref<?x{t}, 1>
        memref.store %s1, %out[%b3] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid() + "      %c1i = arith.constant 1 : index\n", ix=cidx("ix", "xo", "k", "xi", "        "),
           lx=cld("X", "x", "ix", t, "        "), iy=cidx("iy", "yo", "k", "yi", "          "),
           ly=cld("Y", "y", "iy", t, "          "), f=cfma("q", "Xr", "xc", "Yr", "Yi", "sr", "si", t, "          "))


def cgemv(p, t):
    """y = alpha op(A) x + beta y, op(A)(i, j) = A[ao + i ars + j acs], conjugated if conj; a thread per row.
    Batched over grid y (A, x, y sa, sx, sy complex elements apart)"""
    return """    gpu.func @{p}gemv(%m: i32, %n: i32, %conj: i32, %ar: {t}, %ai: {t}, %a: memref<?x{t}, 1>, %ao0: i32, %ars: i32, %acs: i32, %x: memref<?x{t}, 1>, %xo0: i32, %xi: i32, %br: {t}, %bi: {t}, %y: memref<?x{t}, 1>, %yo0: i32, %yi: i32, %sa: i32, %sx: i32, %sy: i32) kernel {{
{gid}      %c1_ = arith.constant 1 : i32
      %bty = gpu.block_id y
      %btyi = arith.index_cast %bty : index to i32
      %bsa = arith.muli %btyi, %sa : i32
      %ao = arith.addi %ao0, %bsa : i32
      %bsx = arith.muli %btyi, %sx : i32
      %xo = arith.addi %xo0, %bsx : i32
      %bsy = arith.muli %btyi, %sy : i32
      %yo = arith.addi %yo0, %bsy : i32
      %c0 = arith.constant 0 : i32
      %zero = arith.constant 0.0 : {t}
      %cj = arith.cmpi ne, %conj, %c0 : i32
      %bzr = arith.cmpf oeq, %br, %zero : {t}
      %bzi = arith.cmpf oeq, %bi, %zero : {t}
      %bz = arith.andi %bzr, %bzi : i1
      scf.for %r = %i to %m step %stride : i32 {{
        %rr = arith.muli %r, %ars : i32
        %rowbase = arith.addi %ao, %rr : i32
        %acc:2 = scf.for %j = %c0 to %n step %c1_ iter_args(%sr = %zero, %si = %zero) -> ({t}, {t}) : i32 {{
{ia}{la}          %ain = arith.negf %Ai : {t}
          %ac = arith.select %cj, %ain, %Ai : {t}
{ix}{lx}{f}          scf.yield %qr, %qi : {t}, {t}
        }}
{iy}        %old:2 = scf.if %bz -> ({t}, {t}) {{
          scf.yield %zero, %zero : {t}, {t}
        }} else {{
{ly}{g}          scf.yield %or, %oi : {t}, {t}
        }}
{h}{sy}      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ia=cidx("ia", "rowbase", "j", "acs", "          "),
           la=cld("A", "a", "ia", t, "          "),
           ix=cidx("ix", "xo", "j", "xi", "          "), lx=cld("X", "x", "ix", t, "          "),
           f=cfma("q", "Ar", "ac", "Xr", "Xi", "sr", "si", t, "          "),
           iy=cidx("iy", "yo", "r", "yi", "        "), ly=cld("Y", "y", "iy", t, "          "),
           g=cfma("o", "br", "bi", "Yr", "Yi", "zero", "zero", t, "          "),
           h=cfma("w", "ar", "ai", "acc#0", "acc#1", "old#0", "old#1", t, "        "), sy=cst("w", "y", "iy", t, "        "))


def cgemv_t(p, t):
    """the complex GEMV for column-contiguous rows (acs 1, op T / C): a SIMD group per row (lanes split the row,
    coalesced), 8 rows per block of 256 threads, the lanes' sums reduced across the SIMD group; batched over grid y
    like {p}gemv"""
    return """    gpu.func @{p}gemv_t(%m: i32, %n: i32, %conj: i32, %ar: {t}, %ai: {t}, %a: memref<?x{t}, 1>, %ao0: i32, %ars: i32, %acs: i32, %x: memref<?x{t}, 1>, %xo0: i32, %xi: i32, %br: {t}, %bi: {t}, %y: memref<?x{t}, 1>, %yo0: i32, %yi: i32, %sa: i32, %sx: i32, %sy: i32) kernel {{
      %c1_ = arith.constant 1 : i32
      %c0 = arith.constant 0 : i32
      %c8 = arith.constant 8 : i32
      %c32 = arith.constant 32 : i32
      %zero = arith.constant 0.0 : {t}
      %bx = gpu.block_id x
      %gx = gpu.grid_dim x
      %sg = gpu.subgroup_id : index
      %lanex = gpu.lane_id
      %lane = arith.index_cast %lanex : index to i32
      %sgi = arith.index_cast %sg : index to i32
      %bxi = arith.index_cast %bx : index to i32
      %gxi = arith.index_cast %gx : index to i32
      %bty = gpu.block_id y
      %btyi = arith.index_cast %bty : index to i32
      %bsa = arith.muli %btyi, %sa : i32
      %ao = arith.addi %ao0, %bsa : i32
      %bsx = arith.muli %btyi, %sx : i32
      %xo = arith.addi %xo0, %bsx : i32
      %bsy = arith.muli %btyi, %sy : i32
      %yo = arith.addi %yo0, %bsy : i32
      %cj = arith.cmpi ne, %conj, %c0 : i32
      %bzr = arith.cmpf oeq, %br, %zero : {t}
      %bzi = arith.cmpf oeq, %bi, %zero : {t}
      %bz = arith.andi %bzr, %bzi : i1
      %r0b = arith.muli %bxi, %c8 : i32
      %r0 = arith.addi %r0b, %sgi : i32
      %rstep = arith.muli %gxi, %c8 : i32
      %is0 = arith.cmpi eq, %lane, %c0 : i32
      scf.for %r = %r0 to %m step %rstep : i32 {{
        %rr = arith.muli %r, %ars : i32
        %rowbase = arith.addi %ao, %rr : i32
        %acc:2 = scf.for %j = %lane to %n step %c32 iter_args(%sr = %zero, %si = %zero) -> ({t}, {t}) : i32 {{
{ia}{la}          %ain = arith.negf %Ai : {t}
          %ac = arith.select %cj, %ain, %Ai : {t}
{ix}{lx}{f}          scf.yield %qr, %qi : {t}, {t}
        }}
        %tr = gpu.subgroup_reduce add %acc#0 : ({t}) -> {t}
        %ti = gpu.subgroup_reduce add %acc#1 : ({t}) -> {t}
        scf.if %is0 {{
{iy}          %old:2 = scf.if %bz -> ({t}, {t}) {{
            scf.yield %zero, %zero : {t}, {t}
          }} else {{
{ly}{g}            scf.yield %or, %oi : {t}, {t}
          }}
{h}{sy}        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, ia=cidx("ia", "rowbase", "j", "acs", "          "),
           la=cld("A", "a", "ia", t, "          "),
           ix=cidx("ix", "xo", "j", "xi", "          "), lx=cld("X", "x", "ix", t, "          "),
           f=cfma("q", "Ar", "ac", "Xr", "Xi", "sr", "si", t, "          "),
           iy=cidx("iy", "yo", "r", "yi", "          "), ly=cld("Y", "y", "iy", t, "            "),
           g=cfma("o", "br", "bi", "Yr", "Yi", "zero", "zero", t, "            "),
           h=cfma("w", "ar", "ai", "tr", "ti", "old#0", "old#1", t, "          "), sy=cst("w", "y", "iy", t, "          "))


def cexpa(p, t):
    """{p}cexpa: the real 2m x 2k matrix W (ld 2m) of alpha op(A) (op(A)(i, l) = A[ao + i ars + l acs], conjugated if
    conj) for complex GEMM as one real GEMM on the interleaved views of B and C: W(2i, 2l) = W(2i+1, 2l+1) = Re,
    W(2i+1, 2l) = Im, W(2i, 2l+1) = -Im, so (W B~)(2i + c, j) is the real / imaginary part of (alpha op(A) B)(i, j)
    where B~ is B's interleaved real view (2k x n); batched over grid z (A sa complex elements apart, W 4 m k reals)"""
    return """    gpu.func @{p}cexpa(%m: i32, %k: i32, %ar: {t}, %ai: {t}, %a: memref<?x{t}, 1>, %ao: i32, %ars: i32, %acs: i32, %conj: i32, %w: memref<?x{t}, 1>, %sa: i32) kernel {{
{g2d}      %c0 = arith.constant 0 : i32
      %c1_ = arith.constant 1 : i32
      %bzz = gpu.block_id z
      %bzi = arith.index_cast %bzz : index to i32
      %zsa = arith.muli %bzi, %sa : i32
      %aoz = arith.addi %ao, %zsa : i32
      %mk = arith.muli %m, %k : i32
      %c4w = arith.constant 4 : i32
      %mk4 = arith.muli %mk, %c4w : i32
      %wz = arith.muli %bzi, %mk4 : i32
      %cjg = arith.cmpi ne, %conj, %c0 : i32
      %m2 = arith.addi %m, %m : i32
      %inm = arith.cmpi slt, %i, %m : i32
      scf.if %inm {{
        %rix = arith.muli %i, %ars : i32
        %rb = arith.addi %aoz, %rix : i32
        %i2 = arith.addi %i, %i : i32
        scf.for %l = %j0 to %k step %js : i32 {{
{ia}{la}          %ain = arith.negf %Ai : {t}
          %ac = arith.select %cjg, %ain, %Ai : {t}
{f}          %vin = arith.negf %vi : {t}
          %l2 = arith.addi %l, %l : i32
          %c0o = arith.muli %l2, %m2 : i32
          %c0z = arith.addi %c0o, %wz : i32
          %o00 = arith.addi %c0z, %i2 : i32
          %o10 = arith.addi %o00, %c1_ : i32
          %o01 = arith.addi %o00, %m2 : i32
          %o11 = arith.addi %o01, %c1_ : i32
          %x00 = arith.index_cast %o00 : i32 to index
          %x10 = arith.index_cast %o10 : i32 to index
          %x01 = arith.index_cast %o01 : i32 to index
          %x11 = arith.index_cast %o11 : i32 to index
          memref.store %vr, %w[%x00] : memref<?x{t}, 1>
          memref.store %vi, %w[%x10] : memref<?x{t}, 1>
          memref.store %vin, %w[%x01] : memref<?x{t}, 1>
          memref.store %vr, %w[%x11] : memref<?x{t}, 1>
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, g2d=g2d(), ia=cidx("ia", "rb", "l", "acs", "          "), la=cld("A", "a", "ia", t, "          "),
           f=cmul("v", "ar", "ai", "Ar", "ac", t, "          "))


def cgath(p, t):
    """{p}cgath: the contiguous k x n complex copy (ld k) of op(B) (op(B)(l, j) = B[bo + l brs + j bcs], conjugated if
    conj), batched over grid z (B sb complex elements apart, the copy k n)"""
    return """    gpu.func @{p}cgath(%k: i32, %n: i32, %b: memref<?x{t}, 1>, %bo: i32, %brs: i32, %bcs: i32, %conj: i32, %sb: i32, %w: memref<?x{t}, 1>) kernel {{
{g2d}      %c0 = arith.constant 0 : i32
      %c1_ = arith.constant 1 : i32
      %bzz = gpu.block_id z
      %bzi = arith.index_cast %bzz : index to i32
      %zsb = arith.muli %bzi, %sb : i32
      %boz = arith.addi %bo, %zsb : i32
      %kn = arith.muli %k, %n : i32
      %wz = arith.muli %bzi, %kn : i32
      %cjg = arith.cmpi ne, %conj, %c0 : i32
      %ink = arith.cmpi slt, %i, %k : i32
      scf.if %ink {{
        %rix = arith.muli %i, %brs : i32
        %rb = arith.addi %boz, %rix : i32
        %wr = arith.addi %wz, %i : i32
        scf.for %j = %j0 to %n step %js : i32 {{
{ib}{lb}          %bin = arith.negf %Bi : {t}
          %bc = arith.select %cjg, %bin, %Bi : {t}
{iw}          memref.store %Br, %w[%iw_r] : memref<?x{t}, 1>
          memref.store %bc, %w[%iw_i] : memref<?x{t}, 1>
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, g2d=g2d(), ib=cidx("ib", "rb", "j", "bcs", "          "), lb=cld("B", "b", "ib", t, "          "),
           iw=cidx("iw", "wr", "j", "k", "          "))


def cmscal(p, t):
    """{p}cmscal: C = beta C for an m x n complex matrix (C(i, j) = C[i + j ldc]), batched over grid z (sc apart)"""
    return """    gpu.func @{p}cmscal(%m: i32, %n: i32, %br: {t}, %bi: {t}, %c: memref<?x{t}, 1>, %ldc: i32, %sc: i32) kernel {{
{g2d}      %c1_ = arith.constant 1 : i32
      %zero = arith.constant 0.0 : {t}
      %bzz = gpu.block_id z
      %bzi = arith.index_cast %bzz : index to i32
      %co = arith.muli %bzi, %sc : i32
      %inm = arith.cmpi slt, %i, %m : i32
      scf.if %inm {{
        %rb = arith.addi %co, %i : i32
        scf.for %j = %j0 to %n step %js : i32 {{
{ic}{lc}{f}{sc_}        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, g2d=g2d(), ic=cidx("ic", "rb", "j", "ldc", "          "), lc=cld("C", "c", "ic", t, "          "),
           f=cmul("v", "br", "bi", "Cr", "Ci", t, "          "), sc_=cst("v", "c", "ic", t, "          "))


def cmul(o, ar, ai, br, bi, t, ind="      "):
    """%o r/i = a * b (complex)"""
    return ("""{ind}%{o}_p = arith.mulf %{ai}, %{bi} : {t}
{ind}%{o}_n = arith.negf %{o}_p : {t}
{ind}%{o}r = math.fma %{ar}, %{br}, %{o}_n : {t}
{ind}%{o}_s = arith.mulf %{ai}, %{br} : {t}
{ind}%{o}i = math.fma %{ar}, %{bi}, %{o}_s : {t}
""").format(o=o, ar=ar, ai=ai, br=br, bi=bi, t=t, ind=ind)


def cgemm(p, t, tile):
    """C = alpha op(A) op(B) + beta C (complex), batched over grid z; op(A)(i, l) = A[ao + i ars + l acs] conjugated
    if conja (likewise B); C(i, j) = C[co + i + j ldc]. Blocks of 16 x 16 threads, each a tile x tile block of C
    (rows i0 + r 16, columns j0 + q 16)."""
    w = []
    w.append("""    gpu.func @{p}gemm(%m: i32, %n: i32, %k: i32, %ar: {t}, %ai: {t}, %a: memref<?x{t}, 1>, %ao: i32, %ars: i32, %acs: i32, %sa: i32, %conja: i32, %b: memref<?x{t}, 1>, %bo: i32, %brs: i32, %bcs: i32, %sb: i32, %conjb: i32, %br: {t}, %bi: {t}, %c: memref<?x{t}, 1>, %co: i32, %ldc: i32, %sc: i32) kernel {{
      %tx = gpu.thread_id x
      %ty = gpu.thread_id y
      %bx = gpu.block_id x
      %by = gpu.block_id y
      %bz = gpu.block_id z
      %txi = arith.index_cast %tx : index to i32
      %tyi = arith.index_cast %ty : index to i32
      %bxi = arith.index_cast %bx : index to i32
      %byi = arith.index_cast %by : index to i32
      %bzi = arith.index_cast %bz : index to i32
      %c0 = arith.constant 0 : i32
      %c1_ = arith.constant 1 : i32
      %c16 = arith.constant 16 : i32
      %cT = arith.constant {bt} : i32
      %zero = arith.constant 0.0 : {t}
      %ca = arith.cmpi ne, %conja, %c0 : i32
      %cb = arith.cmpi ne, %conjb, %c0 : i32
      %rb = arith.muli %bxi, %cT : i32
      %i0 = arith.addi %rb, %txi : i32
      %cbk = arith.muli %byi, %cT : i32
      %j0 = arith.addi %cbk, %tyi : i32
      %zsa = arith.muli %bzi, %sa : i32
      %abase = arith.addi %ao, %zsa : i32
      %zsb = arith.muli %bzi, %sb : i32
      %bbase = arith.addi %bo, %zsb : i32
      %zsc = arith.muli %bzi, %sc : i32
      %cbase = arith.addi %co, %zsc : i32
      %mm1 = arith.subi %m, %c1_ : i32
      %nm1 = arith.subi %n, %c1_ : i32""".format(p=p, t=t, bt=16 * tile))
    for r in range(tile):
        w.append("""      %cr{r} = arith.constant {o} : i32
      %row{r} = arith.addi %i0, %cr{r} : i32
      %rowc{r} = arith.minsi %row{r}, %mm1 : i32
      %rofs{r} = arith.muli %rowc{r}, %ars : i32
      %arow{r} = arith.addi %abase, %rofs{r} : i32
      %col{r} = arith.addi %j0, %cr{r} : i32
      %colc{r} = arith.minsi %col{r}, %nm1 : i32
      %cofs{r} = arith.muli %colc{r}, %bcs : i32
      %bcol{r} = arith.addi %bbase, %cofs{r} : i32""".format(r=r, o=16 * r))
    tiles = [(r, q) for r in range(tile) for q in range(tile)]
    nacc = 2 * len(tiles)
    w.append("      %%res:%d = scf.for %%l = %%c0 to %%k step %%c1_ iter_args(%s) -> (%s) : i32 {" % (
        nacc, ", ".join("%%s%d%dr = %%zero, %%s%d%di = %%zero" % (r, q, r, q) for r, q in tiles), ", ".join([t] * nacc)))
    for r in range(tile):
        w.append(cidx("ai%d" % r, "arow%d" % r, "l", "acs", "        ").rstrip("\n"))
        w.append(cld("a%d" % r, "a", "ai%d" % r, t, "        ").rstrip("\n"))
        w.append("        %%a%din = arith.negf %%a%di : %s\n        %%a%dc = arith.select %%ca, %%a%din, %%a%di : %s" % (r, r, t, r, r, r, t))
        w.append(cidx("bi%d" % r, "bcol%d" % r, "l", "brs", "        ").rstrip("\n"))
        w.append(cld("b%d" % r, "b", "bi%d" % r, t, "        ").rstrip("\n"))
        w.append("        %%b%din = arith.negf %%b%di : %s\n        %%b%dc = arith.select %%cb, %%b%din, %%b%di : %s" % (r, r, t, r, r, r, t))
    outs = []
    for r, q in tiles:
        w.append(cfma("n%d%d" % (r, q), "a%dr" % r, "a%dc" % r, "b%dr" % q, "b%dc" % q, "s%d%dr" % (r, q), "s%d%di" % (r, q), t, "        ").rstrip("\n"))
        outs += ["%%n%d%dr" % (r, q), "%%n%d%di" % (r, q)]
    w.append("        scf.yield %s : %s\n      }" % (", ".join(outs), ", ".join([t] * nacc)))
    w.append("""      %bzr = arith.cmpf oeq, %br, %zero : {t}
      %bzi_ = arith.cmpf oeq, %bi, %zero : {t}
      %bzero = arith.andi %bzr, %bzi_ : i1""".format(t=t))
    for idx_, (r, q) in enumerate(tiles):
        tq = "%d%d" % (r, q)
        w.append("""      %inr{tq} = arith.cmpi slt, %row{r}, %m : i32
      %inc{tq} = arith.cmpi slt, %col{q}, %n : i32
      %in{tq} = arith.andi %inr{tq}, %inc{tq} : i1
      scf.if %in{tq} {{
        %cl{tq} = arith.muli %col{q}, %ldc : i32
        %cc{tq} = arith.addi %cbase, %cl{tq} : i32
{ci}        %old{tq}:2 = scf.if %bzero -> ({t}, {t}) {{
          scf.yield %zero, %zero : {t}, {t}
        }} else {{
{lc}{bc}          scf.yield %e{tq}r, %e{tq}i : {t}, {t}
        }}
{fin}{st}      }}""".format(tq=tq, r=r, q=q, t=t, ci=cidx("x" + tq, "cc" + tq, "row%d" % r, "c1_", "        "),
                    lc=cld("o" + tq, "c", "x" + tq, t, "          "),
                    bc=cfma("e" + tq, "br", "bi", "o%sr" % tq, "o%si" % tq, "zero", "zero", t, "          "),
                    fin=cfma("v" + tq, "ar", "ai", "res#%d" % (2 * idx_), "res#%d" % (2 * idx_ + 1), "old%s#0" % tq, "old%s#1" % tq, t, "        "),
                    st=cst("v" + tq, "c", "x" + tq, t, "        ")))
    w.append("      gpu.return\n    }\n")
    return "\n".join(w)


def cvt(a, b):
    """dst (b) = src (a) for an m x n matrix: src(i, j) = src[so + i + j sld], likewise dst (f16 / bf16 <-> f32, i8 ->
    f16: exact), batched over grid z (ss / ds elements apart)"""
    conv = ("arith.sitofp %v : {a} to {b}" if a == "i8" else
            "arith.extf %v : {a} to {b}" if a != "f32" else "arith.truncf %v : {a} to {b}").format(a=a, b=b)
    return """    gpu.func @cvt_{a}_{b}(%m: i32, %n: i32, %s: memref<?x{a}, 1>, %so: i32, %sld: i32, %ss: i32, %d: memref<?x{b}, 1>, %do: i32, %dld: i32, %ds: i32) kernel {{
{g2d}{bz}      %inm = arith.cmpi slt, %i, %m : i32
      scf.if %inm {{
        %si = arith.addi %sb, %i : i32
        %di = arith.addi %db, %i : i32
        scf.for %j = %j0 to %n step %js : i32 {{
          %sj = arith.muli %j, %sld : i32
          %s1 = arith.addi %si, %sj : i32
          %sx = arith.index_cast %s1 : i32 to index
          %v = memref.load %s[%sx] : memref<?x{a}, 1>
          %r = {conv}
          %dj = arith.muli %j, %dld : i32
          %d1 = arith.addi %di, %dj : i32
          %dx_ = arith.index_cast %d1 : i32 to index
          memref.store %r, %d[%dx_] : memref<?x{b}, 1>
        }}
      }}
      gpu.return
    }}
""".format(a=a, b=b, g2d=g2d(), conv=conv, bz=BZ)


BZ = """      %bzx = gpu.block_id z
      %bzz = arith.index_cast %bzx : index to i32
      %zs = arith.muli %bzz, %ss : i32
      %sb = arith.addi %so, %zs : i32
      %zd = arith.muli %bzz, %ds : i32
      %db = arith.addi %do, %zd : i32
"""


def pad(t):
    """dst (mp x np, dst(i, j) = dst[do + i + j dld]) = the m x n src (src(i, j) = src[so + i srs + j scs]) and zeros
    beyond it: a GEMM operand padded to the SIMD-group matrix kernel's tiles; batched over grid z"""
    return """    gpu.func @pad_{t}(%mp: i32, %np: i32, %m: i32, %n: i32, %s: memref<?x{t}, 1>, %so: i32, %srs: i32, %scs: i32, %ss: i32, %d: memref<?x{t}, 1>, %do: i32, %dld: i32, %ds: i32) kernel {{
{g2d}{bz}      %zero = arith.constant 0.0 : {t}
      %inm = arith.cmpi slt, %i, %mp : i32
      %inr = arith.cmpi slt, %i, %m : i32
      scf.if %inm {{
        %ir = arith.muli %i, %srs : i32
        %si = arith.addi %sb, %ir : i32
        %di = arith.addi %db, %i : i32
        scf.for %j = %j0 to %np step %js : i32 {{
          %inc = arith.cmpi slt, %j, %n : i32
          %in = arith.andi %inr, %inc : i1
          %v = scf.if %in -> ({t}) {{
            %sj = arith.muli %j, %scs : i32
            %s1 = arith.addi %si, %sj : i32
            %sx = arith.index_cast %s1 : i32 to index
            %lv = memref.load %s[%sx] : memref<?x{t}, 1>
            scf.yield %lv : {t}
          }} else {{
            scf.yield %zero : {t}
          }}
          %dj = arith.muli %j, %dld : i32
          %d1 = arith.addi %di, %dj : i32
          %dx_ = arith.index_cast %d1 : i32 to index
          memref.store %v, %d[%dx_] : memref<?x{t}, 1>
        }}
      }}
      gpu.return
    }}
""".format(t=t, g2d=g2d(), bz=BZ)


def gemm_tiny(p, t):
    """{p}gemm_tiny: batched GEMMs too small for a workgroup each (m, n < 16): one thread per element of all the
    batches' C, grid-stride: C_b(i, j) = alpha sum_l A[b sa + i ars + l acs] B[b sb + l brs + j bcs] + beta C_b(i, j),
    C_b(i, j) = c[b sc + i + j ldc] (beta 0: C not read)"""
    return """    gpu.func @{p}gemm_tiny(%m: i32, %n: i32, %k: i32, %alpha: {t}, %a: memref<?x{t}, 1>, %ars: i32, %acs: i32, %sa: i32, %b: memref<?x{t}, 1>, %brs: i32, %bcs: i32, %sb: i32, %beta: {t}, %c: memref<?x{t}, 1>, %ldc: i32, %sc: i32, %batch: i32) kernel {{
{gid}      %zero = arith.constant 0.0 : {t}
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %mn = arith.muli %m, %n : i32
      %tot = arith.muli %mn, %batch : i32
      %bz = arith.cmpf oeq, %beta, %zero : {t}
      scf.for %g = %i to %tot step %stride : i32 {{
        %bb = arith.divui %g, %mn : i32
        %e = arith.remui %g, %mn : i32
        %r = arith.remui %e, %m : i32
        %q = arith.divui %e, %m : i32
        %ab0 = arith.muli %bb, %sa : i32
        %ar = arith.muli %r, %ars : i32
        %abase = arith.addi %ab0, %ar : i32
        %bb0 = arith.muli %bb, %sb : i32
        %bq = arith.muli %q, %bcs : i32
        %bbase = arith.addi %bb0, %bq : i32
        %acc = scf.for %l = %c0 to %k step %c1 iter_args(%s = %zero) -> ({t}) : i32 {{
          %al = arith.muli %l, %acs : i32
          %ai = arith.addi %abase, %al : i32
          %ax = arith.index_cast %ai : i32 to index
          %av = memref.load %a[%ax] : memref<?x{t}, 1>
          %bl = arith.muli %l, %brs : i32
          %bi = arith.addi %bbase, %bl : i32
          %bx = arith.index_cast %bi : i32 to index
          %bv = memref.load %b[%bx] : memref<?x{t}, 1>
          %s1 = math.fma %av, %bv, %s : {t}
          scf.yield %s1 : {t}
        }}
        %cb0 = arith.muli %bb, %sc : i32
        %cq = arith.muli %q, %ldc : i32
        %cb1 = arith.addi %cb0, %cq : i32
        %ci = arith.addi %cb1, %r : i32
        %cx = arith.index_cast %ci : i32 to index
        %v0 = arith.mulf %alpha, %acc : {t}
        %v = scf.if %bz -> ({t}) {{
          scf.yield %v0 : {t}
        }} else {{
          %cv = memref.load %c[%cx] : memref<?x{t}, 1>
          %v1 = math.fma %beta, %cv, %v0 : {t}
          scf.yield %v1 : {t}
        }}
        memref.store %v, %c[%cx] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(gid=gid(), p=p, t=t)


def dksum():
    """dgemm split-K's sum: C(i, j) = sum_s P[s mn + i + j m] + (bf ? beta C(i, j) : 0), C(i, j) = c[i + j ldc], P the S
    f64 partial products (alpha applied); plain adds instead of the ones-vector GEMV's emulated fmas (C not read when
    bf is 0)"""
    return """    gpu.func @dksum(%m: i32, %n: i32, %S: i32, %p: memref<?xf64, 1>, %beta: f64, %bf: i32, %c: memref<?xf64, 1>, %ldc: i32) kernel {{
{gid}      %mn = arith.muli %m, %n : i32
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %rb = arith.cmpi ne, %bf, %c0 : i32
      scf.for %g = %i to %mn step %stride : i32 {{
        %gx = arith.index_cast %g : i32 to index
        %p0 = memref.load %p[%gx] : memref<?xf64, 1>
        %acc = scf.for %s = %c1 to %S step %c1 iter_args(%a = %p0) -> (f64) : i32 {{
          %so = arith.muli %s, %mn : i32
          %pi = arith.addi %so, %g : i32
          %px = arith.index_cast %pi : i32 to index
          %pv = memref.load %p[%px] : memref<?xf64, 1>
          %a1 = arith.addf %a, %pv : f64
          scf.yield %a1 : f64
        }}
        %r = arith.remui %g, %m : i32
        %q = arith.divui %g, %m : i32
        %qo = arith.muli %q, %ldc : i32
        %ci = arith.addi %qo, %r : i32
        %cx = arith.index_cast %ci : i32 to index
        %v = scf.if %rb -> (f64) {{
          %cv = memref.load %c[%cx] : memref<?xf64, 1>
          %bv = arith.mulf %beta, %cv : f64
          %w = arith.addf %acc, %bv : f64
          scf.yield %w : f64
        }} else {{
          scf.yield %acc : f64
        }}
        memref.store %v, %c[%cx] : memref<?xf64, 1>
      }}
      gpu.return
    }}
""".format(gid=gid())


def ksum(t):
    """split-K GEMM's sum: C(i, j) = alpha sum_s P[s ldp n + i + j ldp] + (bf ? beta C(i, j) : 0), C(i, j) =
    c[i + j ldc] in t (f32, or f16 / bf16 converted from the f32 result, as the matrix kernel's _c variants), P the S
    f32 partial products (m x n, leading dimension ldp, ldp n apart); one thread per element, grid-stride (C is not
    read when bf is 0: beta 0 ignores it, NaNs included)"""
    cl = "" if t == "f32" else "          %cv = arith.extf %cv0 : {t} to f32\n".format(t=t)
    cs = "" if t == "f32" else "        %vt = arith.truncf %v : f32 to {t}\n".format(t=t)
    return """    gpu.func @ksum_{t}(%m: i32, %n: i32, %S: i32, %p: memref<?xf32, 1>, %ldp: i32, %alpha: f32, %beta: f32, %bf: i32, %c: memref<?x{t}, 1>, %ldc: i32) kernel {{
{gid}      %mn = arith.muli %m, %n : i32
      %pn = arith.muli %ldp, %n : i32
      %zero = arith.constant 0.0 : f32
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %rb = arith.cmpi ne, %bf, %c0 : i32
      scf.for %g = %i to %mn step %stride : i32 {{
        %r = arith.remui %g, %m : i32
        %q = arith.divui %g, %m : i32
        %qp = arith.muli %q, %ldp : i32
        %pg = arith.addi %qp, %r : i32
        %acc = scf.for %s = %c0 to %S step %c1 iter_args(%a = %zero) -> (f32) : i32 {{
          %so = arith.muli %s, %pn : i32
          %pi = arith.addi %so, %pg : i32
          %px = arith.index_cast %pi : i32 to index
          %pv = memref.load %p[%px] : memref<?xf32, 1>
          %a1 = arith.addf %a, %pv : f32
          scf.yield %a1 : f32
        }}
        %qo = arith.muli %q, %ldc : i32
        %ci = arith.addi %qo, %r : i32
        %cx = arith.index_cast %ci : i32 to index
        %av = arith.mulf %alpha, %acc : f32
        %v = scf.if %rb -> (f32) {{
          %{cv} = memref.load %c[%cx] : memref<?x{t}, 1>
{cl}          %bv = arith.mulf %beta, %cv : f32
          %w = arith.addf %av, %bv : f32
          scf.yield %w : f32
        }} else {{
          scf.yield %av : f32
        }}
{cs}        memref.store %{vs}, %c[%cx] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(gid=gid(), t=t, cl=cl, cs=cs, cv="cv" if t == "f32" else "cv0", vs="v" if t == "f32" else "vt")


def ksum_i32():
    """the int8 GEMM's sum (src/blas.rs gemm_i8_mma): C(i, j) = alpha sum_s int(P[s ss + z mn + i + j m]) +
    (bf ? beta C(i, j) : 0) in wrapping int32 arithmetic, C(i, j) = c[z sc + i + j ldc] for batch z (grid z); P the S
    f32 partial products of k-chunks whose sums are exact integers (|sum| <= 2^24); one thread per element,
    grid-stride"""
    return """    gpu.func @ksum_i32(%m: i32, %n: i32, %S: i32, %p: memref<?xf32, 1>, %ss: i32, %alpha: i32, %beta: i32, %bf: i32, %c: memref<?xi32, 1>, %ldc: i32, %sc: i32) kernel {{
{gid}      %bzx = gpu.block_id z
      %z = arith.index_cast %bzx : index to i32
      %mn = arith.muli %m, %n : i32
      %pz = arith.muli %z, %mn : i32
      %cz = arith.muli %z, %sc : i32
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %rb = arith.cmpi ne, %bf, %c0 : i32
      scf.for %g = %i to %mn step %stride : i32 {{
        %pg = arith.addi %pz, %g : i32
        %acc = scf.for %s = %c0 to %S step %c1 iter_args(%a = %c0) -> (i32) : i32 {{
          %so = arith.muli %s, %ss : i32
          %pi = arith.addi %so, %pg : i32
          %px = arith.index_cast %pi : i32 to index
          %pv = memref.load %p[%px] : memref<?xf32, 1>
          %pq = arith.fptosi %pv : f32 to i32
          %a1 = arith.addi %a, %pq : i32
          scf.yield %a1 : i32
        }}
        %r = arith.remui %g, %m : i32
        %q = arith.divui %g, %m : i32
        %qo = arith.muli %q, %ldc : i32
        %ci0 = arith.addi %qo, %r : i32
        %ci = arith.addi %ci0, %cz : i32
        %cx = arith.index_cast %ci : i32 to index
        %av = arith.muli %alpha, %acc : i32
        %v = scf.if %rb -> (i32) {{
          %cv = memref.load %c[%cx] : memref<?xi32, 1>
          %bv = arith.muli %beta, %cv : i32
          %w = arith.addi %av, %bv : i32
          scf.yield %w : i32
        }} else {{
          scf.yield %av : i32
        }}
        memref.store %v, %c[%cx] : memref<?xi32, 1>
      }}
      gpu.return
    }}
""".format(gid=gid())


def reduce1(p, t):
    """single-pass sums: op 0 x . y, 1 sum of squares (nrm2: its square root), 2 sum of |x| (nrm2 takes the square root); blocks of 256 threads
    (8 SIMD groups, their sums added in threadgroup memory) write a partial sum each; the last block to finish (an
    atomic count, cnt[0] starts at 0) adds the partials in block order (deterministic) into out[0]."""
    return """    gpu.func @{p}sum(%n: i32, %op: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32, %part: memref<?x{t}, 1>, %cnt: memref<?xi32, 1>, %out: memref<?x{t}, 1>) workgroup(%sg: memref<8x{t}, 3>, %last: memref<1xi32, 3>) kernel {{
{gid}      %zero = arith.constant 0.0 : {t}
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %isdot = arith.cmpi eq, %op, %c0 : i32
      %issq = arith.cmpi eq, %op, %c1 : i32
      %isabs = arith.cmpi eq, %op, %c2 : i32
      %acc = scf.for %k = %i to %n step %stride iter_args(%a = %zero) -> ({t}) : i32 {{
{ix}        %xv = memref.load %x[%ix] : memref<?x{t}, 1>
        %v = scf.if %isdot -> ({t}) {{
{iy}          %yv = memref.load %y[%iy] : memref<?x{t}, 1>
          %m = arith.mulf %xv, %yv : {t}
          scf.yield %m : {t}
        }} else {{
          %sq = arith.mulf %xv, %xv : {t}
          %ab = math.absf %xv : {t}
          %w0 = arith.select %isabs, %ab, %xv : {t}
          %w = arith.select %issq, %sq, %w0 : {t}
          scf.yield %w : {t}
        }}
        %na = arith.addf %a, %v : {t}
        scf.yield %na : {t}
      }}
      %s = gpu.subgroup_reduce add %acc : ({t}) -> {t}
      %lane = gpu.lane_id
      %sid = gpu.subgroup_id : index
      %c0i = arith.constant 0 : index
      %c8i = arith.constant 8 : index
      %c1i = arith.constant 1 : index
      %first = arith.cmpi eq, %lane, %c0i : index
      scf.if %first {{
        memref.store %s, %sg[%sid] : memref<8x{t}, 3>
      }}
      gpu.barrier
      %t0 = arith.cmpi eq, %tid, %c0i : index
      scf.if %t0 {{
        %bs = scf.for %q = %c0i to %c8i step %c1i iter_args(%b = %zero) -> ({t}) {{
          %pv = memref.load %sg[%q] : memref<8x{t}, 3>
          %nb = arith.addf %b, %pv : {t}
          scf.yield %nb : {t}
        }}
        memref.store %bs, %part[%bid] : memref<?x{t}, 1>
      }}
      // the partial is visible on the device before the count says so
      gpu.barrier
      scf.if %t0 {{
        %old = memref.atomic_rmw addi %c1, %cnt[%c0i] : (i32, memref<?xi32, 1>) -> i32
        memref.store %old, %last[%c0i] : memref<1xi32, 3>
      }}
      gpu.barrier
      %done = memref.load %last[%c0i] : memref<1xi32, 3>
      %gl = arith.index_cast %gdim : index to i32
      %gl1 = arith.subi %gl, %c1 : i32
      %islast = arith.cmpi eq, %done, %gl1 : i32
      %fin = arith.andi %islast, %t0 : i1
      scf.if %fin {{
        %tot = scf.for %q = %c0i to %gdim step %c1i iter_args(%b = %zero) -> ({t}) {{
          %pv = memref.load %part[%q] : memref<?x{t}, 1>
          %nb = arith.addf %b, %pv : {t}
          scf.yield %nb : {t}
        }}
        memref.store %tot, %out[%c0i] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ix=idx("ix", "xo", "k", "xi"), iy=idx("iy", "yo", "k", "yi").replace("      %", "          %"))


def amax1(p, t):
    """single-pass amax (op bit 0 clear) / amin (set): the 1-based index of the first element of largest / smallest
    |x|, or of |re x| + |im x| with op bit 1 (complex: xo / xi in real elements, x[i] the real part). Each
    thread's best (|x|, index), the SIMD group's best (then its smallest index), the block's from its 8 SIMD groups
    (threadgroup memory), per block in pv / pi; the last block to finish (cnt) combines them into outi[0]."""
    return """    gpu.func @{p}amax1(%n: i32, %op: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %pv: memref<?x{t}, 1>, %pi: memref<?xi32, 1>, %cnt: memref<?xi32, 1>, %outi: memref<?xi32, 1>) workgroup(%sv: memref<8x{t}, 3>, %si: memref<8xi32, 3>, %last: memref<1xi32, 3>) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %opmin = arith.andi %op, %c1 : i32
      %ismin = arith.cmpi ne, %opmin, %c0 : i32
      %c2_ = arith.constant 2 : i32
      %opc = arith.andi %op, %c2_ : i32
      %cplx = arith.cmpi ne, %opc, %c0 : i32
      %inf = arith.constant 0x7F800000 : i32
      %pinf = arith.bitcast %inf : i32 to f32
      %pinft = {conv_inf}
      %neg1 = arith.constant -1.0 : {t}
      %start = arith.select %ismin, %pinft, %neg1 : {t}
      %big = arith.constant 2147483647 : i32
      %r:2 = scf.for %k = %i to %n step %stride iter_args(%bv = %start, %bi = %big) -> ({t}, i32) : i32 {{
{ix}        %xv = memref.load %x[%ix] : memref<?x{t}, 1>
        %av0 = math.absf %xv : {t}
        %av = scf.if %cplx -> ({t}) {{
          %c1x = arith.constant 1 : index
          %ix1 = arith.addi %ix, %c1x : index
          %xv1 = memref.load %x[%ix1] : memref<?x{t}, 1>
          %av1 = math.absf %xv1 : {t}
          %avs = arith.addf %av0, %av1 : {t}
          scf.yield %avs : {t}
        }} else {{
          scf.yield %av0 : {t}
        }}
        %k1 = arith.addi %k, %c1 : i32
        %gt = arith.cmpf ogt, %av, %bv : {t}
        %lt = arith.cmpf olt, %av, %bv : {t}
        %better = arith.select %ismin, %lt, %gt : i1
        %nv = arith.select %better, %av, %bv : {t}
        %ni = arith.select %better, %k1, %bi : i32
        scf.yield %nv, %ni : {t}, i32
      }}
{sgbest}      %lane = gpu.lane_id
      %sid = gpu.subgroup_id : index
      %c0i = arith.constant 0 : index
      %c1i = arith.constant 1 : index
      %c8i = arith.constant 8 : index
      %first = arith.cmpi eq, %lane, %c0i : index
      scf.if %first {{
        memref.store %bestv, %sv[%sid] : memref<8x{t}, 3>
        memref.store %besti, %si[%sid] : memref<8xi32, 3>
      }}
      gpu.barrier
      %t0 = arith.cmpi eq, %tid, %c0i : index
      scf.if %t0 {{
{comb8}        memref.store %cb#0, %pv[%bid] : memref<?x{t}, 1>
        memref.store %cb#1, %pi[%bid] : memref<?xi32, 1>
      }}
      gpu.barrier
      scf.if %t0 {{
        %old = memref.atomic_rmw addi %c1, %cnt[%c0i] : (i32, memref<?xi32, 1>) -> i32
        memref.store %old, %last[%c0i] : memref<1xi32, 3>
      }}
      gpu.barrier
      %done = memref.load %last[%c0i] : memref<1xi32, 3>
      %gl = arith.index_cast %gdim : index to i32
      %gl1 = arith.subi %gl, %c1 : i32
      %islast = arith.cmpi eq, %done, %gl1 : i32
      %fin = arith.andi %islast, %t0 : i1
      scf.if %fin {{
{combg}        memref.store %cg#1, %outi[%c0i] : memref<?xi32, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), ix=idx("ix", "xo", "k", "xi"),
           conv_inf="arith.extf %pinf : f32 to f64" if t == "f64" else "arith.addf %pinf, %pinf : f32",
           sgbest="""      %mx = gpu.subgroup_reduce maxnumf %r#0 : ({t}) -> {t}
      %mn = gpu.subgroup_reduce minnumf %r#0 : ({t}) -> {t}
      %bestv = arith.select %ismin, %mn, %mx : {t}
      %has = arith.cmpf oeq, %r#0, %bestv : {t}
      %cand = arith.select %has, %r#1, %big : i32
      %besti = gpu.subgroup_reduce minsi %cand : (i32) -> i32
""".format(t=t), comb8=comb("cb", "%sv", "%si", "memref<8x{t}, 3>".format(t=t), "memref<8xi32, 3>", "%c8i", t),
           combg=comb("cg", "%pv", "%pi", "memref<?x{t}, 1>".format(t=t), "memref<?xi32, 1>", "%gdim", t))



def _mlirgen():
    import os
    import sys
    sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
    import mlirgen
    return mlirgen


def trsv32(p, t):
    """trsv for n <= 32 in registers (same arguments and grid as trsv, batch over grid y): lane l holds unknown e(l)
    (e(l) = l lower, n - 1 - l upper, so the system is lower triangular in lane order) and row e(l) of the matrix,
    loaded at once (clamped addresses, no branches) and scaled by 1 / A(e(l), e(l)) (zero from the diagonal on), so
    each of the 32 unrolled steps is a broadcast (a shuffle) and an fma. The simulator charges a launch each 64-byte
    line of code it runs, which the looped kernel's per-step branches and loads were bound by."""
    g = _mlirgen()
    k = g.Kernel("%strsv32" % p, [("n", "i32"), ("a", g.buf(t)), ("ao", "i32"), ("ars", "i32"), ("acs", "i32"),
                                  ("lower", "i32"), ("unit", "i32"), ("alpha", t), ("x", g.buf(t)), ("xo", "i32"),
                                  ("xi", "i32"), ("xb", "i32"), ("sa", "i32"), ("sx", "i32")])
    k.ids()
    l = k.from_index(k.tid)
    bi = k.from_index(k.bid)
    by = k.from_index(k.op("gpu.block_id y", "index"))
    base = k.add(k.add("xo", k.mul(bi, "xb")), k.mul(by, "sx"))
    ao = k.add("ao", k.mul(by, "sa"))
    lw = k.cmpi("ne", "lower", 0)
    nm1 = k.sub("n", 1)
    act = k.cmpi("slt", l, "n")
    zero, one = k.const(0.0, t), k.const(1.0, t)
    lc = k.mins(l, nm1)  # inactive lanes read row n - 1 (in range) and store nothing
    el = k.select(lw, lc, k.sub(nm1, lc))
    xa = k.add(base, k.mul(el, "xi"))
    row = k.add(ao, k.mul(el, "ars"))
    d = k.load("a", k.add(row, k.mul(el, "acs")))
    dinv = k.select(k.cmpi("ne", "unit", 0), one, k.divf(one, d))
    x = k.select(act, k.mul(k.mul("alpha", k.load("x", xa)), dinv), zero)  # inactive lanes: 0 throughout
    # column e(s) of row e(l): row + e(s) acs = c0 + s step (s clamped to l: the diagonal, in range)
    step = k.select(lw, "acs", k.sub(k.const(0, "i32"), "acs"))
    c0 = k.add(row, k.select(lw, k.const(0, "i32"), k.mul(nm1, "acs")))
    ndinv = k.neg(dinv)
    arow = []
    for s_ in range(32):
        cs = k.const(s_, "i32")
        v = k.load("a", k.add(c0, k.mul(k.mins(cs, lc), step)))
        arow.append(k.select(k.band(act, k.cmpi("slt", cs, l)), k.mul(v, ndinv), zero))
    c32 = k.const(32, "i32")
    for s_ in range(32):
        cs = k.const(s_, "i32")
        r = k.fresh("xs")
        k.emit("%%%s, %%%s_ok = gpu.shuffle idx %%%s, %%%s, %%%s : %s" % (r, r, x, cs, c32, t))
        k.types[r] = t
        x = k.fma(arow[s_], r, x)
    with k.if_(act):
        k.store(x, "x", xa)
        k.yield_()
    return k.text()


def trsvb(p, t):
    """blocked trsv, a workgroup (blockDim a multiple of 32, up to 256) per vector, any n: thread i owns the unknowns
    q = i mod blockDim (q in the order e(q) of trsv32, lower triangular). Blocks of 32: the SIMD group owning the
    block solves it in registers as trsv32 does and puts it in threadgroup memory (two buffers, so one barrier a
    block), then every thread takes its unknowns after the block, x(q) -= M(q, block) x(block). Same arguments as
    trsv (batched over grid y); one launch for the whole triangle. f64 (emulated, each operation long) updates in a loop, not unrolled,
    and loads no rows ahead."""
    ahead = t != "f64"
    g = _mlirgen()
    Kernel, buf = g.Kernel, g.buf
    k = Kernel("%strsvb" % p, [("n", "i32"), ("a", buf(t)), ("ao", "i32"), ("ars", "i32"), ("acs", "i32"),
                               ("lower", "i32"), ("unit", "i32"), ("alpha", t), ("x", buf(t)), ("xo", "i32"),
                               ("xi", "i32"), ("xb", "i32"), ("sa", "i32"), ("sx", "i32")],
               workgroup=[("xs", "memref<64x%s, 3>" % t)])
    k.ids()
    ti = k.from_index(k.tid)
    bd = k.from_index(k.bdim)
    bi = k.from_index(k.bid)
    by = k.from_index(k.op("gpu.block_id y", "index"))
    base = k.add(k.add("xo", k.mul(bi, "xb")), k.mul(by, "sx"))
    aoz = k.add("ao", k.mul(by, "sa"))
    lw = k.cmpi("ne", "lower", 0)
    nm1 = k.sub("n", 1)
    zero, one = k.const(0.0, t), k.const(1.0, t)
    c32 = k.const(32, "i32")

    def e(q):
        return k.select(lw, q, k.sub(nm1, q))

    def xa(q):
        return k.add(base, k.mul(e(q), "xi"))

    with k.for_(ti, "n", bd) as q:
        a_ = xa(q)
        k.store(k.mul("alpha", k.load("x", a_)), "x", a_)
    nblk = k.divu(k.add("n", 31), 32)
    lane = k.band(ti, 31)
    with k.for_(0, nblk, 1) as b:
        pb = k.mul(b, 32)
        sb = k.mul(k.band(b, 1), 32)
        # this thread's first unknown after the block: its row of the block loaded before the barrier (the loads
        # overlap the solve)
        p1 = k.add(pb, 32)
        r1 = k.remu(p1, bd)
        q1 = k.add(p1, k.remu(k.sub(k.add(ti, bd), r1), bd))
        has = k.cmpi("slt", q1, "n")
        row1 = k.add(aoz, k.mul(e(q1), "ars"))

        def arow_of(row):
            return [k.load("a", k.add(row, k.mul(e(k.add(pb, k.const(s_, "i32"))), "acs"))) for s_ in range(32)]

        # the SIMD group owning the block solves it; the others load their rows meanwhile (either set of registers,
        # never both)
        solver = k.cmpi("eq", k.sub(ti, lane), k.remu(pb, bd))
        with k.if_(solver, [t] * 32) as fs:
            q = k.add(pb, lane)
            act = k.cmpi("slt", q, "n")
            qa = xa(q)
            row = k.add(aoz, k.mul(e(q), "ars"))
            with k.if_(act, [t, t]) as f:
                xv = k.load("x", qa)
                d = k.load("a", k.add(row, k.mul(e(q), "acs")))
                k.yield_(xv, k.select(k.cmpi("ne", "unit", 0), one, k.divf(one, d)))
                f.else_()
                k.yield_(zero, one)
            x, dinv = f.results
            arow = []
            for s_ in range(32):
                cs = k.const(s_, "i32")
                with k.if_(k.band(act, k.cmpi("slt", cs, lane)), [t]) as f:
                    k.yield_(k.load("a", k.add(row, k.mul(e(k.add(pb, cs)), "acs"))))
                    f.else_()
                    k.yield_(zero)
                arow.append(f.results[0])
            for s_ in range(32):
                cs = k.const(s_, "i32")
                x = k.select(k.cmpi("eq", lane, cs), k.mul(x, dinv), x)
                r = k.fresh("xs")
                k.emit("%%%s, %%%s_ok = gpu.shuffle idx %%%s, %%%s, %%%s : %s" % (r, r, x, cs, c32, t))
                k.types[r] = t
                x = k.select(k.cmpi("sgt", lane, cs), k.sub(x, k.mul(arow[s_], r)), x)
            with k.if_(act):
                k.store(x, "x", qa)
                k.yield_()
            k.store(x, "xs", k.add(sb, lane))
            k.yield_(*([zero] * 32))
            fs.else_()
            if ahead:
                with k.if_(has, [t] * 32) as f:
                    k.yield_(*arow_of(row1))
                    f.else_()
                    k.yield_(*([zero] * 32))
                k.yield_(*f.results)
            else:
                k.yield_(*([zero] * 32))
        k.barrier()
        # this thread's unknowns after the block

        def update(q, arow):
            qa = xa(q)
            acc = k.load("x", qa)
            for s_ in range(32):
                acc = k.fma(k.neg(arow[s_]), k.load("xs", k.add(sb, k.const(s_, "i32"))), acc)
            k.store(acc, "x", qa)

        if ahead:
            with k.if_(has):
                with k.if_(solver, [t] * 32) as f:
                    k.yield_(*arow_of(row1))
                    f.else_()
                    k.yield_(*fs.results)
                update(q1, f.results)
                k.yield_()
            with k.for_(k.add(q1, bd), "n", bd) as q:
                update(q, arow_of(k.add(aoz, k.mul(e(q), "ars"))))
        else:
            with k.for_(q1, "n", bd) as q:
                qa = xa(q)
                row = k.add(aoz, k.mul(e(q), "ars"))
                with k.for_(0, 32, 1, [k.load("x", qa)]) as (s_, (acc,)):
                    av = k.load("a", k.add(row, k.mul(e(k.add(pb, s_)), "acs")))
                    k.yield_(k.fma(k.neg(av), k.load("xs", k.add(sb, s_)), acc))
                k.store(k._last_for.results[0], "x", qa)
    return k.text()


def cgeam(p, t):
    """complex geam: C = alpha A~ + beta op(B) (mode bit 6 clear) or C = alpha A~ * op(B) (bit 6, dgmm: B a vector
    with a zero stride), m x n, C(i, j) = c[co + i crs + j ccs]; A~ as in the real geam (bits 0-1 the storage:
    general, full, banded, packed; 2 symmetric, 3 triangular, 4 upper, 5 unit diagonal; bits 7 / 8 write only
    i <= j / i >= j). Bit 9 Hermitian (with bit 2: the mirrored triangle conjugated, the diagonal's imaginary part
    taken as 0), 10 conjugates A~, 11 op(B), 12 writes the diagonal's imaginary part as 0 (herk), 13 writes C
    packed (as the real geam). Offsets and
    strides in complex elements. A is not read where alpha is 0 (except products), B where beta is 0."""
    g = _mlirgen()
    k = g.Kernel("%sgeam" % p, [("m", "i32"), ("n", "i32"), ("mode", "i32"), ("ar", t), ("ai", t), ("a", g.buf(t)),
                                ("ao", "i32"), ("ars", "i32"), ("acs", "i32"), ("kl", "i32"), ("ku", "i32"),
                                ("br", t), ("bi", t), ("b", g.buf(t)), ("bo", "i32"), ("brs", "i32"), ("bcs", "i32"),
                                ("c", g.buf(t)), ("co", "i32"), ("crs", "i32"), ("ccs", "i32")])
    tx, ty = k.op("gpu.thread_id x", "index"), k.op("gpu.thread_id y", "index")
    bx, by = k.op("gpu.block_id x", "index"), k.op("gpu.block_id y", "index")
    dx, dy = k.op("gpu.block_dim x", "index"), k.op("gpu.block_dim y", "index")
    gy = k.op("gpu.grid_dim y", "index")
    ix = lambda a, b, c: k.op("arith.%s %%%s, %%%s : index" % (a, b, c), "index")
    i = k.from_index(ix("addi", ix("muli", bx, dx), tx))
    j0 = k.from_index(ix("addi", ix("muli", by, dy), ty))
    js = k.from_index(ix("muli", gy, dy))
    zero, one = k.const(0.0, t), k.const(1.0, t)
    true = k.op("arith.constant true", "i1")
    bit = lambda v: k.cmpi("ne", k.band("mode", v), 0)
    kind = k.band("mode", 3)
    sym, tri, up, unit, prod = bit(4), bit(8), bit(16), bit(32), bit(64)
    wu, wl, herm, conja, conjb, realdiag = bit(128), bit(256), bit(512), bit(1024), bit(2048), bit(4096)
    isgen, isband, ispk = k.cmpi("eq", kind, 0), k.cmpi("eq", kind, 2), k.cmpi("eq", kind, 3)
    structd = k.bor(sym, tri)
    not_ = lambda v: k.bxor(v, true)
    az = k.band(k.cmpf("oeq", "ar", zero), k.cmpf("oeq", "ai", zero))
    bz = k.band(k.cmpf("oeq", "br", zero), k.cmpf("oeq", "bi", zero))
    reada, readb = k.bor(not_(az), prod), k.bor(not_(bz), prod)
    n2 = k.add("n", "n")

    def cload(mem, e):
        e2 = k.add(e, e)
        return k.load(mem, e2), k.load(mem, k.add(e2, 1))

    with k.if_(k.cmpi("slt", i, "m")):
        with k.for_(j0, "n", js) as j:
            le, ge = k.cmpi("sle", i, j), k.cmpi("sge", i, j)
            skip = k.bor(k.band(wu, not_(le)), k.band(wl, not_(ge)))
            with k.if_(not_(skip)):
                with k.if_(reada, [t, t]) as fa:
                    with k.if_(isgen, [t, t]) as fg:
                        k.yield_(*cload("a", k.add("ao", k.add(k.mul(i, "ars"), k.mul(j, "acs")))))
                        fg.else_()
                        intri = k.select(up, le, ge)
                        notin = not_(intri)
                        swap = k.band(sym, notin)
                        si, sj = k.select(swap, j, i), k.select(swap, i, j)
                        zo = k.band(tri, notin)
                        dg = k.cmpi("eq", i, j)
                        isone = k.band(k.band(tri, unit), dg)
                        # banded: the distance from the diagonal and the row in band storage
                        dup, dlo = k.sub(sj, si), k.sub(si, sj)
                        d = k.select(up, dup, dlo)
                        rs = k.select(up, k.sub(k.add("kl", si), sj), dlo)
                        imj, jmi = k.sub(i, j), k.sub(j, i)
                        gbv = k.band(k.cmpi("sle", imj, "kl"), k.cmpi("sle", jmi, "ku"))
                        bv = k.select(structd, k.cmpi("sle", d, "kl"), gbv)
                        br_ = k.select(structd, rs, k.add("ku", imj))
                        bc = k.select(structd, sj, j)
                        bidx = k.add(br_, k.mul(bc, "acs"))
                        # packed
                        pu = k.add(si, k.divs(k.mul(sj, k.add(sj, 1)), 2))
                        pl = k.add(si, k.divs(k.mul(sj, k.sub(k.sub(n2, sj), 1)), 2))
                        pidx = k.select(up, pu, pl)
                        fidx = k.add(si, k.mul(sj, "acs"))
                        x3 = k.add("ao", k.select(isband, bidx, k.select(ispk, pidx, fidx)))
                        valid = k.band(not_(zo), k.bor(not_(isband), bv))
                        with k.if_(valid, [t, t]) as fv:
                            k.yield_(*cload("a", x3))
                            fv.else_()
                            k.yield_(zero, zero)
                        vr = k.select(isone, one, fv.results[0])
                        vi = k.select(isone, zero, fv.results[1])
                        # Hermitian: the mirrored element conjugated, the diagonal real
                        hs = k.band(k.band(herm, sym), swap)
                        vi = k.select(hs, k.neg(vi), vi)
                        vi = k.select(k.band(k.band(herm, sym), dg), zero, vi)
                        k.yield_(vr, vi)
                    k.yield_(*fg.results)
                    fa.else_()
                    k.yield_(zero, zero)
                avr, avi = fa.results
                avi = k.select(conja, k.neg(avi), avi)
                with k.if_(readb, [t, t]) as fb:
                    k.yield_(*cload("b", k.add("bo", k.add(k.mul(i, "brs"), k.mul(j, "bcs")))))
                    fb.else_()
                    k.yield_(zero, zero)
                bvr, bvi = fb.results
                bvi = k.select(conjb, k.neg(bvi), bvi)
                # alpha A~
                par = k.sub(k.mul("ar", avr), k.mul("ai", avi))
                pai = k.add(k.mul("ar", avi), k.mul("ai", avr))
                # products (dgmm): (alpha A~) B
                prr = k.sub(k.mul(par, bvr), k.mul(pai, bvi))
                pri = k.add(k.mul(par, bvi), k.mul(pai, bvr))
                # sums: alpha A~ + beta B (beta 0: B not read)
                sr = k.add(par, k.sub(k.mul("br", bvr), k.mul("bi", bvi)))
                si_ = k.add(pai, k.add(k.mul("br", bvi), k.mul("bi", bvr)))
                sr, si_ = k.select(bz, par, sr), k.select(bz, pai, si_)
                rr, ri = k.select(prod, prr, sr), k.select(prod, pri, si_)
                ri = k.select(k.band(realdiag, k.cmpi("eq", i, j)), zero, ri)
                ce = k.add("co", k.add(k.mul(i, "crs"), k.mul(j, "ccs")))
                # packed output (bit 13)
                pku = k.add(i, k.divs(k.mul(j, k.add(j, 1)), 2))
                pkl = k.add(i, k.divs(k.mul(j, k.sub(k.sub(n2, j), 1)), 2))
                ce = k.select(bit(8192), k.add("co", k.select(up, pku, pkl)), ce)
                ce2 = k.add(ce, ce)
                k.store(rr, "c", ce2)
                k.store(ri, "c", k.add(ce2, 1))
            k.yield_()
        k.yield_()
    return k.text()


def ctrsv(p, t):
    """complex triangular solves of n <= 32 unknowns, a SIMD group (one block of 32 threads) per vector (block x:
    vector x at x[xo + v xb + i xi]): M x = alpha b in place (x holds b), M(i, j) = a[ao + i ars + j acs]
    (conjugated if conj) lower (lower != 0) or upper triangular, unit diagonal (unit != 0) or not. As trsv32: lane l
    holds unknown e(l) and its row, loaded at once, then 32 unrolled steps, each solved unknown broadcast by a
    shuffle. The diagonal blocks of the blocked complex trsv / trsm."""
    g = _mlirgen()
    k = g.Kernel("%strsv" % p, [("n", "i32"), ("a", g.buf(t)), ("ao", "i32"), ("ars", "i32"), ("acs", "i32"),
                                ("lower", "i32"), ("unit", "i32"), ("conj", "i32"), ("ar", t), ("ai", t),
                                ("x", g.buf(t)), ("xo", "i32"), ("xi", "i32"), ("xb", "i32")])
    k.ids()
    l = k.from_index(k.tid)
    v = k.from_index(k.bid)
    base = k.add("xo", k.mul(v, "xb"))
    lw = k.cmpi("ne", "lower", 0)
    cj = k.cmpi("ne", "conj", 0)
    nm1 = k.sub("n", 1)
    act = k.cmpi("slt", l, "n")
    zero, one = k.const(0.0, t), k.const(1.0, t)
    c32 = k.const(32, "i32")

    def e(q):
        return k.select(lw, q, k.sub(nm1, q))

    def cload(e_):
        e2 = k.add(e_, e_)
        re, im = k.load("a", e2), k.load("a", k.add(e2, 1))
        return re, k.select(cj, k.neg(im), im)

    el = e(l)
    xa = k.add(base, k.mul(el, "xi"))
    xa2 = k.add(xa, xa)
    with k.if_(act, [t, t, t, t]) as f:
        br, bi = k.load("x", xa2), k.load("x", k.add(xa2, 1))
        dr, di = cload(k.add("ao", k.mul(el, k.add("ars", "acs"))))
        # 1 / d = conj(d) / |d|^2 (1 for a unit diagonal)
        un = k.cmpi("ne", "unit", 0)
        s_ = k.divf(one, k.fma(dr, dr, k.mul(di, di)))
        k.yield_(k.sub(k.mul("ar", br), k.mul("ai", bi)), k.add(k.mul("ar", bi), k.mul("ai", br)),
                 k.select(un, one, k.mul(dr, s_)), k.select(un, zero, k.neg(k.mul(di, s_))))
        f.else_()
        k.yield_(zero, zero, one, zero)
    xr, xi_, qr, qi = f.results
    row = k.add("ao", k.mul(el, "ars"))
    arow = []
    for s_ in range(32):
        cs = k.const(s_, "i32")
        with k.if_(k.band(act, k.cmpi("slt", cs, l)), [t, t]) as f:
            k.yield_(*cload(k.add(row, k.mul(e(cs), "acs"))))
            f.else_()
            k.yield_(zero, zero)
        arow.append(f.results)

    def shfl(val, cs):
        r = k.fresh("xs")
        k.emit("%%%s, %%%s_ok = gpu.shuffle idx %%%s, %%%s, %%%s : %s" % (r, r, val, cs, c32, t))
        k.types[r] = t
        return r

    for s_ in range(32):
        cs = k.const(s_, "i32")
        own = k.cmpi("eq", l, cs)
        xr, xi_ = (k.select(own, k.sub(k.mul(xr, qr), k.mul(xi_, qi)), xr),
                   k.select(own, k.add(k.mul(xr, qi), k.mul(xi_, qr)), xi_))
        sr, si = shfl(xr, cs), shfl(xi_, cs)
        mr, mi = arow[s_]
        after = k.cmpi("sgt", l, cs)
        xr = k.select(after, k.sub(xr, k.sub(k.mul(mr, sr), k.mul(mi, si))), xr)
        xi_ = k.select(after, k.sub(xi_, k.add(k.mul(mr, si), k.mul(mi, sr))), xi_)
    with k.if_(act):
        k.store(xr, "x", xa2)
        k.store(xi_, "x", k.add(xa2, 1))
        k.yield_()
    return k.text()

def comb(name, vm, im, vt, it, count, t):
    """%name:2 = the best (value, index) of count pairs (ties: the smaller index)"""
    return """        %{n}:2 = scf.for %{n}_q = %c0i to {cnt} step %c1i iter_args(%{n}_bv = %start, %{n}_bi = %big) -> ({t}, i32) {{
          %{n}_v = memref.load {vm}[%{n}_q] : {vt}
          %{n}_ix_ = memref.load {im}[%{n}_q] : {it}
          %{n}_gt = arith.cmpf ogt, %{n}_v, %{n}_bv : {t}
          %{n}_lt = arith.cmpf olt, %{n}_v, %{n}_bv : {t}
          %{n}_eq = arith.cmpf oeq, %{n}_v, %{n}_bv : {t}
          %{n}_sm = arith.cmpi slt, %{n}_ix_, %{n}_bi : i32
          %{n}_tie = arith.andi %{n}_eq, %{n}_sm : i1
          %{n}_b0 = arith.select %ismin, %{n}_lt, %{n}_gt : i1
          %{n}_better = arith.ori %{n}_b0, %{n}_tie : i1
          %{n}_nv = arith.select %{n}_better, %{n}_v, %{n}_bv : {t}
          %{n}_ni = arith.select %{n}_better, %{n}_ix_, %{n}_bi : i32
          scf.yield %{n}_nv, %{n}_ni : {t}, i32
        }}
""".format(n=name, vm=vm, im=im, vt=vt, it=it, cnt=count, t=t)



def lt_epilogue(t):
    """cublasLt's epilogue over a batch of m x n matrices, one thread per element (grid-stride): dst(i, j) =
    act(src(i, j) + bias) with src / dst at explicit row, column and batch strides (src = dst in place, or C -> D).
    mode: 1 ReLU, 2 bias (bias[b bs + i], or [b bs + j] with baxis 1), 4 GELU (tanh form); 0 a copy. f16 / bf16 are
    computed in f32."""
    ct = "f64" if t == "f64" else "f32"
    ld = "%v0" if t == ct else "%vx"
    ext = "" if t == ct else "        %vx = arith.extf %v0 : {t} to f32\n".format(t=t)
    bext = "" if t == ct else "            %bx = arith.extf %bv0 : {t} to f32\n".format(t=t)
    bld = "%bv0" if t == ct else "%bx"
    trunc = "%res" if t == ct else "%rt"
    tr = "" if t == ct else "        %rt = arith.truncf %res : f32 to {t}\n".format(t=t)
    return """    gpu.func @lt_epilogue_{t}(%total: i32, %m: i32, %n: i32, %s: memref<?x{t}, 1>, %srs: i32, %scs: i32, %ss: i32, %d: memref<?x{t}, 1>, %drs: i32, %dcs: i32, %ds: i32, %mode: i32, %bias: memref<?x{t}, 1>, %baxis: i32, %bs: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %c4 = arith.constant 4 : i32
      %zero = arith.constant 0.0 : {ct}
      %half = arith.constant 0.5 : {ct}
      %one = arith.constant 1.0 : {ct}
      %k0 = arith.constant 0.7978845608028654 : {ct}
      %k1 = arith.constant 0.044715 : {ct}
      %mn = arith.muli %m, %n : i32
      %mrelu = arith.andi %mode, %c1 : i32
      %relu = arith.cmpi ne, %mrelu, %c0 : i32
      %mbias = arith.andi %mode, %c2 : i32
      %hasb = arith.cmpi ne, %mbias, %c0 : i32
      %mgelu = arith.andi %mode, %c4 : i32
      %gelu = arith.cmpi ne, %mgelu, %c0 : i32
      %bcol = arith.cmpi ne, %baxis, %c0 : i32
      scf.for %g = %i to %total step %stride : i32 {{
        %b = arith.divui %g, %mn : i32
        %r = arith.remui %g, %mn : i32
        %ii = arith.remui %r, %m : i32
        %jj = arith.divui %r, %m : i32
        %sa0 = arith.muli %ii, %srs : i32
        %sa1 = arith.muli %jj, %scs : i32
        %sa2 = arith.muli %b, %ss : i32
        %sa3 = arith.addi %sa0, %sa1 : i32
        %sa = arith.addi %sa3, %sa2 : i32
        %sx = arith.index_cast %sa : i32 to index
        %v0 = memref.load %s[%sx] : memref<?x{t}, 1>
{ext}        %vb = scf.if %hasb -> ({ct}) {{
            %bi0 = arith.select %bcol, %jj, %ii : i32
            %bi1 = arith.muli %b, %bs : i32
            %bi = arith.addi %bi0, %bi1 : i32
            %bix = arith.index_cast %bi : i32 to index
            %bv0 = memref.load %bias[%bix] : memref<?x{t}, 1>
{bext}            %vs = arith.addf {ld}, {bld} : {ct}
            scf.yield %vs : {ct}
        }} else {{
            scf.yield {ld} : {ct}
        }}
        %pos = arith.cmpf ogt, %vb, %zero : {ct}
        %vr0 = arith.select %pos, %vb, %zero : {ct}
        %vr = arith.select %relu, %vr0, %vb : {ct}
        %x2 = arith.mulf %vr, %vr : {ct}
        %x3 = arith.mulf %x2, %vr : {ct}
        %in0 = math.fma %k1, %x3, %vr : {ct}
        %in = arith.mulf %k0, %in0 : {ct}
        %th = math.tanh %in : {ct}
        %th1 = arith.addf %th, %one : {ct}
        %hx = arith.mulf %half, %vr : {ct}
        %gv = arith.mulf %hx, %th1 : {ct}
        %res = arith.select %gelu, %gv, %vr : {ct}
{tr}        %da0 = arith.muli %ii, %drs : i32
        %da1 = arith.muli %jj, %dcs : i32
        %da2 = arith.muli %b, %ds : i32
        %da3 = arith.addi %da0, %da1 : i32
        %da = arith.addi %da3, %da2 : i32
        %dx = arith.index_cast %da : i32 to index
        memref.store {trunc}, %d[%dx] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(t=t, ct=ct, gid=gid(), ext=ext, ld=ld, bext=bext, bld=bld, tr=tr, trunc=trunc)


def expfull(p, t):
    """{p}expfull: the n x n dense copy (ld n) of a full-storage structured A (lda), mode bits as geam's: 4 symmetric
    (the other triangle mirrored), else triangular (the other triangle zero; 32 unit diagonal, not read); 16 upper.
    Kind 3 (mode & 3): packed storage instead (lda unused). The general geam's band / general index work left out
    (1024^2: 47-49 -> 27 us)"""
    return """    gpu.func @{p}expfull(%n: i32, %mode: i32, %a: memref<?x{t}, 1>, %lda: i32, %c: memref<?x{t}, 1>) kernel {{
{g2d}      %true = arith.constant true
      %c0 = arith.constant 0 : i32
      %zero = arith.constant 0.0 : {t}
      %one = arith.constant 1.0 : {t}
      %m4 = arith.constant 4 : i32
      %m16 = arith.constant 16 : i32
      %m32 = arith.constant 32 : i32
      %b4 = arith.andi %mode, %m4 : i32
      %sym = arith.cmpi ne, %b4, %c0 : i32
      %b16 = arith.andi %mode, %m16 : i32
      %up = arith.cmpi ne, %b16, %c0 : i32
      %b32 = arith.andi %mode, %m32 : i32
      %unit = arith.cmpi ne, %b32, %c0 : i32
      %one_i = arith.constant 1 : i32
      %m3 = arith.constant 3 : i32
      %kind = arith.andi %mode, %m3 : i32
      %pk = arith.cmpi eq, %kind, %m3 : i32
      %inm = arith.cmpi slt, %i, %n : i32
      scf.if %inm {{
        scf.for %j = %j0 to %n step %js : i32 {{
          %le = arith.cmpi sle, %i, %j : i32
          %ge = arith.cmpi sge, %i, %j : i32
          %intri = arith.select %up, %le, %ge : i1
          %rd = arith.ori %intri, %sym : i1
          %dg = arith.cmpi eq, %i, %j : i32
          %ud = arith.andi %unit, %dg : i1
          %nud = arith.xori %ud, %true : i1
          %go = arith.andi %rd, %nud : i1
          %v = scf.if %go -> ({t}) {{
            %si = arith.select %intri, %i, %j : i32
            %sj = arith.select %intri, %j, %i : i32
            %o0 = arith.muli %sj, %lda : i32
            %o1f = arith.addi %o0, %si : i32
            // packed: upper si + sj (sj + 1) / 2, lower si + sj (2 n - sj - 1) / 2
            %sj1 = arith.addi %sj, %one_i : i32
            %n2 = arith.addi %n, %n : i32
            %n2s = arith.subi %n2, %sj : i32
            %n2s1 = arith.subi %n2s, %one_i : i32
            %pf = arith.select %up, %sj1, %n2s1 : i32
            %pm = arith.muli %sj, %pf : i32
            %ph = arith.shrsi %pm, %one_i : i32
            %o1p = arith.addi %si, %ph : i32
            %o1 = arith.select %pk, %o1p, %o1f : i32
            %oi = arith.index_cast %o1 : i32 to index
            %lv = memref.load %a[%oi] : memref<?x{t}, 1>
            scf.yield %lv : {t}
          }} else {{
            %z = arith.select %ud, %one, %zero : {t}
            scf.yield %z : {t}
          }}
          %w0 = arith.muli %j, %n : i32
          %w1 = arith.addi %w0, %i : i32
          %wi = arith.index_cast %w1 : i32 to index
          memref.store %v, %c[%wi] : memref<?x{t}, 1>
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, g2d=g2d())


# f64: math.fma as mulf + addf (each a soft-float operation; the fma's 106-bit product and variable addend cost
# more than the two)
FMA64 = re.compile(r"^( *)(%[\w.]+) = math.fma (%[\w.#]+), (%[\w.#]+), (%[\w.#]+) : f64$", re.M)


def main():
    out = [hdr()]
    for p, t in TYPES.items():
        for f in (axpy, scal, copy_swap, reduce1, amax1, rot, ger, ger2, bmv, geam, expfull, trsv, trsv32, gemv_n, gemv_ntri, gemv_t):
            out.append(f(p, t))
        out.append(gemm(p + "gemm", t, t, t, t, 2 if t == "f64" else 4))
        if p == "s":  # (f64 keeps the batched-inverse trsm: src/blas.rs trsm)
            out.append(trsvb(p, t))
    for p, t, tile in (("c", "f32", 2), ("z", "f64", 1)):
        for f in (caxpy, creduce, cgemv, cgemv_t, cexpa, cgath, cmscal, cgeam, ctrsv):
            out.append(f(p, t))
        out.append(cgemm(p, t, tile))
    # cublasGemmEx / Hgemm: half or bfloat inputs, float accumulation, the output in either
    for a in ("f16", "bf16"):
        for c in (a, "f32"):
            out.append(gemm("gemm_%s_%s" % (a, c), a, a, c, "f32"))
    # int8 operands, int32 C and arithmetic (CUBLAS_COMPUTE_32I)
    out.append(gemm("gemm_i8_i32", "i8", "i8", "i32", "i32"))
    out.append(cvt("i8", "f16"))
    out.append(ksum_i32())
    for h in ("f16", "bf16"):
        out.append(cvt(h, "f32"))
        out.append(cvt("f32", h))
    for t in ("f32", "f16", "bf16"):
        out.append(pad(t))
    for t in ("f32", "f16", "bf16"):
        out.append(ksum(t))
    out.append(dksum())
    for p, t in (("s", "f32"), ("d", "f64")):
        out.append(gemm_tiny(p, t))
    for a in ("f32", "f16", "bf16"):
        out.append(gemm_mma("gemm_mma_%s" % a, a))
        out.append(gemm_mma("gemm_mma32_%s" % a, a, 4, 4))
        out.append(gemm_mma("gemm_mma_edge_%s" % a, a, edge=True))
        out.append(gemm_mma("gemm_mma32_edge_%s" % a, a, 4, 4, edge=True))
        if a != "f32":
            # C in the operands' type (f16 / bf16): converted in the kernel
            for e in ("", "edge_"):
                out.append(gemm_mma("gemm_mma_%s%s_c%s" % (e, a, a), a, edge=bool(e), ct=a))
                out.append(gemm_mma("gemm_mma32_%s%s_c%s" % (e, a, a), a, 4, 4, edge=bool(e), ct=a))
    for t in ("f32", "f64", "f16", "bf16"):
        out.append(lt_epilogue(t))
    out.append(ftr())
    src = "".join(out)
    if os.environ.get("ZLUDA_BLAS_GEN_F64_FMA") != "1":
        src = FMA64.sub(r"\1\2_fm = arith.mulf \3, \4 : f64\n\1\2 = arith.addf \2_fm, \5 : f64", src)
    print(src)


main()
