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
    for r, q < T), accumulating in tacc."""
    def ld(mem, t, i):
        v = "memref.load %{m}[%{i}] : memref<?x{t}, 1>".format(m=mem, i=i, t=t)
        return v
    ext = lambda t: "" if t == tacc else ("arith.extf %{v} : " + t + " to " + tacc)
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
      %zero = arith.constant 0.0 : {acc}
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
      %cbase = arith.addi %co, %zsc : i32""".format(n=name, ta=ta, tb=tb, tc=tc, acc=tacc, T=T, big=BIG,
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
        w("        %%av%d = %s" % (r, ext(ta).format(v="av%d_" % r)) if ext(ta) else "        %%av%d = arith.addf %%av%d_, %%zero : %s" % (r, r, tacc))
        w("        %%bi%d = arith.addi %%bcol%d, %%lb : i32\n        %%bix%d = arith.index_cast %%bi%d : i32 to index" % (r, r, r, r))
        w("        %%bv%d_ = %s" % (r, ld("b", tb, "bix%d" % r)))
        w("        %%bv%d = %s" % (r, ext(tb).format(v="bv%d_" % r)) if ext(tb) else "        %%bv%d = arith.addf %%bv%d_, %%zero : %s" % (r, r, tacc))
    outs = []
    for r in range(T):
        for q in range(T):
            w("        %%n%d%d = math.fma %%av%d, %%bv%d, %%s%d%d : %s" % (r, q, r, q, r, q, tacc))
            outs.append("%%n%d%d" % (r, q))
    w("        scf.yield %s : %s\n      }" % (", ".join(outs), ", ".join([tacc] * (T * T))))
    w("      %bzero = arith.cmpf oeq, %beta, %zero : " + tacc)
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
          %bo{r}{q} = arith.mulf %beta, %oe{r}{q} : {acc}
          scf.yield %bo{r}{q} : {acc}
        }}
        %v{r}{q} = math.fma %alpha, %res#{j}, %old{r}{q} : {acc}
        {vtrunc}
        memref.store %vt{r}{q}, %c[%cix{r}{q}] : memref<?x{tc}, 1>
      }}""".format(r=r, q=q, j=j, acc=tacc, tc=tc,
                   oext=("%%oe%d%d = arith.extf %%o_%d%d : %s to %s" % (r, q, r, q, tc, tacc)) if tc != tacc
                   else ("%%oe%d%d = arith.addf %%o_%d%d, %%zero : %s" % (r, q, r, q, tacc)),
                   vtrunc=("%%vt%d%d = arith.truncf %%v%d%d : %s to %s" % (r, q, r, q, tacc, tc)) if tc != tacc
                   else ("%%vt%d%d = arith.addf %%v%d%d, %%zero : %s" % (r, q, r, q, tacc))))
    w("      gpu.return\n    }\n")
    return "\n".join(lines)


BIG = "1073741824"  # static size of the pointer arguments a reinterpret_cast reads (bare pointers: the size is not used)


def gemm_mma(name, ta, rb=2, qb=2, tc=None):
    """The SIMD-group matrix GEMM (air.simdgroup_matrix_*, AGX's 8 x 8 matrix multiply): C (f32) = alpha op(A)
    op(B) + beta C for m a multiple of 8 rb, n of 8 qb and k of 8 (src/blas.rs chooses it). One SIMD group (the
    threadgroup) computes an 8 rb x 8 qb tile of C as rb x qb 8 x 8 accumulators over k in steps of 8. Matrices
    cannot be scaled elementwise, so alpha and beta are products with alpha I and beta I (`diag`: a 16 x 8 f32
    buffer, rows 0-7 alpha I, rows 8-15 beta I); C is not read when beta is 0.

    With `tc` (the epilogue form), C has element type tc (f32, f16 or bf16) and op(A), op(B), C are m_r x k_r,
    k_r x n_r, m_r x n_r (%mr, %nr, %kr: any sizes from 8; %m, %n are the tiled sizes of the grid). Chunks of op(A)
    across or beyond row m_r are loaded from row m_r - 8 (of op(B), from column n_r - 8), so every load is inside
    the matrices; a partial last k step is a window at k_r - 8 times a 0 / 1 diagonal matrix (f32) or gathered with
    zeros beyond k_r (f16, bf16). An f32 C is stored by matrix stores at the chunks' shifted positions (overlapping
    chunks hold the same elements; C is read before the first store; but with beta != 0, a tile whose chunks shift
    into a neighbouring tile goes as a half C does); a half C goes through a threadgroup tile, and
    each lane adds beta C, converts and stores the elements of the tile that belong to C (rows / columns of the
    shifted chunks mapped back). No padded or f32 copies.
    """
    th_, tw_ = 8 * rb, 8 * qb
    ctype = tc or "f32"
    mt = "memref<?x?x{t}, strided<[?, ?], offset: ?>, 1>"
    am, cm = mt.format(t=ta), mt.format(t="f32")
    dm = "memref<16x8xf32, strided<[8, 1]>, 1>"
    v = "vector<64x%s>" % ta
    mmt = v + ", vector<64xf32>" if ta != "f32" else "vector<64xf32>"
    f = "vector<64xf32>"
    w = []
    w.append("""    gpu.func @{n}(%m: i32, %n: i32, %k: i32, %diag: memref<128xf32, 1>, %a_in: memref<{big}x{ta}, 1>, %ao: i32, %ars: i32, %acs: i32, %sa: i32, %b_in: memref<{big}x{ta}, 1>, %bo: i32, %brs: i32, %bcs: i32, %sb: i32, %bnz: i32, %c_in: memref<{big}x{ct}, 1>, %co: i32, %ldc: i32, %sc: i32, %pa: memref<?xi64, 1>, %pb: memref<?xi64, 1>, %pc: memref<?xi64, 1>, %parr: i32{extra}) {wg}kernel {{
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
{cdef}      %D = memref.reinterpret_cast %diag to offset: [0], sizes: [16, 8], strides: [8, 1] : memref<128xf32, 1> to {dm}
      %zf = arith.constant 0.0 : f32
      %z = air.simdgroup_matrix_fill %zf : {f}""".format(n=name, ta=ta, big=BIG, am=am, cm=cm, dm=dm, f=f, ct=ctype,
                                                         extra=", %mr: i32, %nr: i32, %kr: i32" if tc else "",
                                                         wg=("workgroup(%%tile: memref<%dxf32, 3>, %%scr: memref<%dx%s, 3>) " % (th_ * tw_, 64 if ta == "f32" else 64 * (rb + qb), ta) if tc else ""),
                                                         cdef="" if tc else "      %C = memref.reinterpret_cast %c to offset: [%cbi], sizes: [%mi, %ni], strides: [%c1, %ldci] : memref<{big}xf32, 1> to {cm}\n".format(big=BIG, cm=cm),
                                                         parr=parr([("a", "memref<%sx%s, 1>" % (BIG, ta)), ("b", "memref<%sx%s, 1>" % (BIG, ta)), ("c", "memref<%sx%s, 1>" % (BIG, ctype))]),
                                                         th=th_, tw=tw_))
    for r in range(rb):
        w.append("      %%ro%d = arith.constant %d : index\n      %%i%d = arith.addi %%i0, %%ro%d : index" % (r, 8 * r, r + 1, r) if r else "      %i1 = arith.addi %i0, %c0 : index")
    for q in range(qb):
        w.append("      %%qo%d = arith.constant %d : index\n      %%j%d = arith.addi %%j0, %%qo%d : index" % (q, 8 * q, q + 1, q) if q else "      %j1 = arith.addi %j0, %c0 : index")
    tiles = [(r, q) for r in range(rb) for q in range(qb)]
    ft = ", ".join([f] * len(tiles))

    def loop(res, hi, init, p, rows, cols):
        """res:N = the accumulators after the k steps 0, 8, ... < %<hi> from init (names prefixed p; chunk r of op(A)
        at row %<rows[r]>, chunk q of op(B) at column %<cols[q]>). The steps go `unroll` at a time, every chunk of
        them loaded before the first product (their memory waits overlap: AGXInsertWaits waits on the results
        needed first only; a loop's back edge waits for all), then one step at a time for the rest of k"""
        unroll = 2 if rb + qb <= 4 else 1

        def body(lv, carried, pre, steps):
            loaded = []
            for u in range(steps):
                if u:
                    w.append("        %%%sk%d = arith.addi %%%s, %%%sko%d : index" % (pre, u, lv, pre, u))
                at = lv if not u else "%sk%d" % (pre, u)
                ch = {}
                for r in range(rb):
                    ch["a", r] = "%sa%d_%d" % (pre, r, u)
                    w.append("        %%%s = air.simdgroup_matrix_load %%A[%%%s, %%%s] : %s -> %s" % (ch["a", r], rows[r], at, am, v))
                for q in range(qb):
                    ch["b", q] = "%sb%d_%d" % (pre, q, u)
                    w.append("        %%%s = air.simdgroup_matrix_load %%B[%%%s, %%%s] : %s -> %s" % (ch["b", q], at, cols[q], am, v))
                loaded.append(ch)
            acc = list(carried)
            for u in range(steps):
                ch = loaded[u]
                for i, (r, q) in enumerate(tiles):
                    o = "%sn%d_%d_%d" % (pre, r, q, u)
                    w.append("        %%%s = air.simdgroup_matrix_multiply_accumulate %%%s, %%%s, %%%s : %s" % (o, ch["a", r], ch["b", q], acc[i], mmt))
                    acc[i] = o
            return acc

        if unroll == 1:
            w.append("      %%%s:%d = scf.for %%%sl = %%c0 to %%%s step %%c8 iter_args(%s) -> (%s) {" % (
                res, len(tiles), p, hi, ", ".join("%%%ss%d_%d = %s" % ((p,) + t + (init(i),)) for i, t in enumerate(tiles)), ft))
            acc = body("%sl" % p, ["%ss%d_%d" % ((p,) + t) for t in tiles], p + "r", 1)
            w.append("        scf.yield %s : %s\n      }" % (", ".join("%" + x for x in acc), ft))
            return
        # the unrolled part: k steps [0, hu) with hu = hi rounded down to 8 unroll
        pu = p + "u"
        w.append("      %%%sstep = arith.constant %d : index" % (pu, 8 * unroll))
        for u in range(1, unroll):
            w.append("      %%%sko%d = arith.constant %d : index" % (pu, u, 8 * u))
        w.append("      %%%srem = arith.remui %%%s, %%%sstep : index\n      %%%shu = arith.subi %%%s, %%%srem : index" % (pu, hi, pu, pu, hi, pu))
        w.append("      %%%sacc:%d = scf.for %%%sl = %%c0 to %%%shu step %%%sstep iter_args(%s) -> (%s) {" % (
            pu, len(tiles), pu, pu, pu, ", ".join("%%%ss%d_%d = %s" % ((pu,) + t + (init(i),)) for i, t in enumerate(tiles)), ft))
        acc = body("%sl" % pu, ["%ss%d_%d" % ((pu,) + t) for t in tiles], pu, unroll)
        w.append("        scf.yield %s : %s\n      }" % (", ".join("%" + x for x in acc), ft))
        # the rest one step at a time
        w.append("      %%%s:%d = scf.for %%%sl = %%%shu to %%%s step %%c8 iter_args(%s) -> (%s) {" % (
            res, len(tiles), p, pu, hi, ", ".join("%%%ss%d_%d = %%%sacc#%d" % ((p,) + t + (pu, i)) for i, t in enumerate(tiles)), ft))
        acc = body("%sl" % p, ["%ss%d_%d" % ((p,) + t) for t in tiles], p + "r", 1)
        w.append("        scf.yield %s : %s\n      }" % (", ".join("%" + x for x in acc), ft))

    if not tc:
        loop("r", "ki", lambda i: "%z", "", ["i%d" % (r + 1) for r in range(rb)], ["j%d" % (q + 1) for q in range(qb)])
    else:
        # Chunks of op(A) across or beyond row m are loaded from row m - 8 instead (chunks of op(B) beyond column n
        # from n - 8): every load is inside the matrices, and the epilogue writes each element of C from where it
        # is in the tile. The k steps inside op(A) / op(B) run in the loop; a partial last one (k % 8) is a window
        # at k - 8 times a 0 / 1 diagonal matrix that keeps its new columns (f32), or (f16, bf16: no conversions
        # between matrix types) is gathered element by element with zeros beyond k.
        w.append("""      %lnx = gpu.thread_id x
      %mri_ = arith.index_cast %mr : i32 to index
      %nri_ = arith.index_cast %nr : i32 to index
      %kri_ = arith.index_cast %kr : i32 to index
      %m8 = arith.subi %mri_, %c8 : index
      %n8 = arith.subi %nri_, %c8 : index
      %k8 = arith.subi %kri_, %c8 : index
      %kf8 = arith.divui %kri_, %c8 : index
      %kf = arith.muli %kf8, %c8 : index
      %rem = arith.subi %kri_, %kf : index
      %hasrem = arith.cmpi ne, %rem, %c0 : index
      %c32x = arith.constant 32 : index""")
        for r in range(rb):
            w.append("      %%ia%d = arith.minui %%i%d, %%m8 : index" % (r, r + 1))
        for q in range(qb):
            w.append("      %%jb%d = arith.minui %%j%d, %%n8 : index" % (q, q + 1))
        rows, cols = ["ia%d" % r for r in range(rb)], ["jb%d" % q for q in range(qb)]
        loop("u", "kf", lambda i: "%z", "u", rows, cols)
        nsl = rb + qb
        sm = "memref<8x8x{ta}, strided<[1, 8], offset: {{o}}>, 3>".format(ta=ta)
        scr = "memref<%dx%s, 3>" % (64 if ta == "f32" else 64 * nsl, ta)
        w.append("      %%r:%d = scf.if %%hasrem -> (%s) {" % (len(tiles), ft))

        def lanes(body):
            """body(t) for the lane's two elements e = lane + 32 t of an 8 x 8 chunk (row %rr<t>, column %cc<t>)"""
            for t in range(2):
                w.append(body(t))
        w.append("        %c0x = arith.constant 0 : index\n        %c1x = arith.constant 32 : index")
        for t in range(2):
            w.append("""        %e{t} = arith.addi %lnx, %c{t}x : index
        %rr{t} = arith.remui %e{t}, %c8 : index
        %cc{t} = arith.divui %e{t}, %c8 : index""".replace("{t}", str(t)))
        if ta == "f32":
            w.append("""        %one_t = arith.constant 1.0 : f32
        %newc = arith.subi %c8, %rem : index""")
            lanes(lambda t: """        %dg{t} = arith.cmpi eq, %rr{t}, %cc{t} : index
        %nw{t} = arith.cmpi uge, %rr{t}, %newc : index
        %on{t} = arith.andi %dg{t}, %nw{t} : i1
        %mv{t} = arith.select %on{t}, %one_t, %zf : f32
        memref.store %mv{t}, %scr[%e{t}] : {scr}""".replace("{t}", str(t)).replace("{scr}", scr))
            w.append("""        gpu.barrier
        %MS = memref.reinterpret_cast %scr to offset: [0], sizes: [8, 8], strides: [1, 8] : {scr} to {sm0}
        %Mk = air.simdgroup_matrix_load %MS[%c0, %c0] : {sm0} -> {v}""".format(scr=scr, sm0=sm.format(o=0), v=v))
            for r in range(rb):
                w.append("        %%ta%d = air.simdgroup_matrix_load %%A[%%ia%d, %%k8] : %s -> %s" % (r, r, am, v))
                w.append("        %%tm%d = air.simdgroup_matrix_multiply_accumulate %%ta%d, %%Mk, %%z : %s" % (r, r, f))
            for q in range(qb):
                w.append("        %%tb%d = air.simdgroup_matrix_load %%B[%%k8, %%jb%d] : %s -> %s" % (q, q, am, v))
            for i, (r, q) in enumerate(tiles):
                w.append("        %%tn%d_%d = air.simdgroup_matrix_multiply_accumulate %%tm%d, %%tb%d, %%u#%d : %s" % (r, q, r, q, i, mmt))
        else:
            w.append("""        %zt = arith.constant 0.0 : {ta}
        %kri_m1 = arith.subi %kri_, %c1 : index""".format(ta=ta))
            for r in range(rb):
                w.append("        %%so%d = arith.constant %d : index" % (r, 64 * r))
                lanes(lambda t, r=r: """        %ga{r}r{t} = arith.addi %ia{r}, %rr{t} : index
        %ga{r}c{t} = arith.addi %kf, %cc{t} : index
        %ga{r}ok{t} = arith.cmpi ult, %ga{r}c{t}, %kri_ : index
        %ga{r}cc{t} = arith.minui %ga{r}c{t}, %kri_m1 : index
        %ga{r}x{t} = arith.muli %ga{r}r{t}, %arsi : index
        %ga{r}y{t} = arith.muli %ga{r}cc{t}, %acsi : index
        %ga{r}xy{t} = arith.addi %ga{r}x{t}, %ga{r}y{t} : index
        %ga{r}ix{t} = arith.addi %abi, %ga{r}xy{t} : index
        %ga{r}ld{t} = memref.load %a[%ga{r}ix{t}] : memref<{big}x{ta}, 1>
        %ga{r}v{t} = arith.select %ga{r}ok{t}, %ga{r}ld{t}, %zt : {ta}
        %ga{r}s{t} = arith.addi %e{t}, %so{r} : index
        memref.store %ga{r}v{t}, %scr[%ga{r}s{t}] : {scr}""".replace("{t}", str(t)).replace("{r}", str(r)).format(big=BIG, ta=ta, scr=scr))
            for q in range(qb):
                w.append("        %%sp%d = arith.constant %d : index" % (q, 64 * (rb + q)))
                lanes(lambda t, q=q: """        %gb{q}r{t} = arith.addi %kf, %rr{t} : index
        %gb{q}c{t} = arith.addi %jb{q}, %cc{t} : index
        %gb{q}ok{t} = arith.cmpi ult, %gb{q}r{t}, %kri_ : index
        %gb{q}rc{t} = arith.minui %gb{q}r{t}, %kri_m1 : index
        %gb{q}x{t} = arith.muli %gb{q}rc{t}, %brsi : index
        %gb{q}y{t} = arith.muli %gb{q}c{t}, %bcsi : index
        %gb{q}xy{t} = arith.addi %gb{q}x{t}, %gb{q}y{t} : index
        %gb{q}ix{t} = arith.addi %bbi, %gb{q}xy{t} : index
        %gb{q}ld{t} = memref.load %b[%gb{q}ix{t}] : memref<{big}x{ta}, 1>
        %gb{q}v{t} = arith.select %gb{q}ok{t}, %gb{q}ld{t}, %zt : {ta}
        %gb{q}s{t} = arith.addi %e{t}, %sp{q} : index
        memref.store %gb{q}v{t}, %scr[%gb{q}s{t}] : {scr}""".replace("{t}", str(t)).replace("{q}", str(q)).format(big=BIG, ta=ta, scr=scr))
            w.append("        gpu.barrier")
            for sl in range(nsl):
                w.append("        %%SV%d = memref.reinterpret_cast %%scr to offset: [%d], sizes: [8, 8], strides: [1, 8] : %s to %s" % (sl, 64 * sl, scr, sm.format(o=64 * sl)))
            for r in range(rb):
                w.append("        %%tm%d = air.simdgroup_matrix_load %%SV%d[%%c0, %%c0] : %s -> %s" % (r, r, sm.format(o=64 * r), v))
            for q in range(qb):
                w.append("        %%tb%d = air.simdgroup_matrix_load %%SV%d[%%c0, %%c0] : %s -> %s" % (q, rb + q, sm.format(o=64 * (rb + q)), v))
            for i, (r, q) in enumerate(tiles):
                w.append("        %%tn%d_%d = air.simdgroup_matrix_multiply_accumulate %%tm%d, %%tb%d, %%u#%d : %s" % (r, q, r, q, i, mmt))
        w.append("        scf.yield %s : %s\n      } else {\n        scf.yield %s : %s\n      }" % (
            ", ".join("%%tn%d_%d" % t for t in tiles), ft, ", ".join("%%u#%d" % i for i in range(len(tiles))), ft))
    if tc:
        tm = "memref<%dx%dxf32, strided<[1, %d]>, 3>" % (th_, tw_, th_)
        cm1 = "memref<%sx%s, 1>" % (BIG, tc)
        w.append("""      %da = air.simdgroup_matrix_load %D[%c0, %c0] : {dm} -> {f}
      %c0i = arith.constant 0 : i32
      %withc = arith.cmpi ne, %bnz, %c0i : i32
      %lane = gpu.thread_id x
      %tot = arith.constant {tot} : index
      %c32 = arith.constant 32 : index
      %c64 = arith.constant 64 : index
      %beta = memref.load %diag[%c64] : memref<128xf32, 1>
      %mri = arith.index_cast %mr : i32 to index
      %nri = arith.index_cast %nr : i32 to index
      %ie_t = arith.addi %i0, %th : index
      %je_t = arith.addi %j0, %tw : index
      %in_i = arith.cmpi ule, %ie_t, %mri : index
      %in_j = arith.cmpi ule, %je_t, %nri : index
      %inside = arith.andi %in_i, %in_j : i1""".format(dm=dm, f=f, tot=th_ * tw_))

        def scalar(sfx, mapped):
            """the tile (in threadgroup memory) to C, element by element: beta C added, converted; with `mapped`, the
            rows / columns of chunks loaded from m - 8 / n - 8 back where they belong, and only elements inside C"""
            g = ["""      %T{s} = memref.reinterpret_cast %tile to offset: [0], sizes: [{th}, {tw}], strides: [1, {th}] : memref<{tot}xf32, 3> to {tm}"""]
            for idx, (r, q) in enumerate(tiles):
                t = "%d_%d" % (r, q)
                g.append("      %%x%s%s = air.simdgroup_matrix_multiply_accumulate %%r#%d, %%da, %%z : %s" % (t, sfx, idx, f))
                g.append("      %%lr%s%s = arith.constant %d : index\n      %%lc%s%s = arith.constant %d : index" % (t, sfx, 8 * r, t, sfx, 8 * q))
                g.append("      air.simdgroup_matrix_store %%x%s%s, %%T%s[%%lr%s%s, %%lc%s%s] : %s -> %s" % (t, sfx, sfx, t, sfx, t, sfx, f, tm))
            g.append("""      gpu.barrier
      scf.for %e{s} = %lane to %tot step %c32 {{
        %er{s} = arith.remui %e{s}, %th : index
        %ec{s} = arith.divui %e{s}, %th : index""")
            if mapped:
                g.append("""        %er8{s} = arith.remui %er{s}, %c8 : index
        %ec8{s} = arith.remui %ec{s}, %c8 : index
        %erc{s} = arith.subi %er{s}, %er8{s} : index
        %ecc{s} = arith.subi %ec{s}, %ec8{s} : index
        %rch{s} = arith.addi %i0, %erc{s} : index
        %cch{s} = arith.addi %j0, %ecc{s} : index
        %rld{s} = arith.minui %rch{s}, %m8 : index
        %cld{s} = arith.minui %cch{s}, %n8 : index
        %gr{s} = arith.addi %rld{s}, %er8{s} : index
        %gc{s} = arith.addi %cld{s}, %ec8{s} : index
        %okr0{s} = arith.cmpi ult, %gr{s}, %mri : index
        %okc0{s} = arith.cmpi ult, %gc{s}, %nri : index
        %okr1{s} = arith.cmpi uge, %gr{s}, %rch{s} : index
        %okc1{s} = arith.cmpi uge, %gc{s}, %cch{s} : index
        %okr{s} = arith.andi %okr0{s}, %okr1{s} : i1
        %okc{s} = arith.andi %okc0{s}, %okc1{s} : i1
        %ok{s} = arith.andi %okr{s}, %okc{s} : i1""")
            else:
                g.append("""        %gr{s} = arith.addi %i0, %er{s} : index
        %gc{s} = arith.addi %j0, %ec{s} : index
        %ok{s} = arith.constant true""")
            g.append("""        scf.if %ok{s} {{
          %tv{s} = memref.load %tile[%e{s}] : memref<{tot}xf32, 3>
          %co1{s} = arith.muli %gc{s}, %ldci : index
          %co2{s} = arith.addi %cbi, %co1{s} : index
          %ci{s} = arith.addi %co2{s}, %gr{s} : index
          %vv{s} = scf.if %withc -> (f32) {{
            %o{s} = memref.load %c[%ci{s}] : {cm1}
            {oext}
            %bov{s} = math.fma %beta, %oe{s}, %tv{s} : f32
            scf.yield %bov{s} : f32
          }} else {{
            scf.yield %tv{s} : f32
          }}
          {vt}
          memref.store %vs{s}, %c[%ci{s}] : {cm1}
        }}
      }}""")
            return "\n".join(g).format(
                s=sfx, th=th_, tw=tw_, tot=th_ * tw_, tm=tm, cm1=cm1,
                oext=("%oe{s} = arith.extf %o{s} : {t} to f32" if tc != "f32" else "%oe{s} = arith.addf %o{s}, %zf : f32").format(s=sfx, t=tc),
                vt=("%vs{s} = arith.truncf %vv{s} : f32 to {t}" if tc != "f32" else "%vs{s} = arith.addf %vv{s}, %zf : f32").format(s=sfx, t=tc))

        if tc == "f32":
            # matrix stores at the chunks' (shifted) positions: chunks that overlap hold the same elements, so they
            # store the same values, and every read of C comes before the first store. A tile with fewer than 8 rows
            # or columns inside C shifts its chunks into the neighbouring tile's, which another SIMD group reads for
            # beta C: there (beta != 0) the elements go one by one, as for a half C.
            w.append("""      %cr_i = arith.cmpi ult, %m8, %i0 : index
      %cr_j = arith.cmpi ult, %n8, %j0 : index
      %cr = arith.ori %cr_i, %cr_j : i1
      %byelem = arith.andi %cr, %withc : i1
      scf.if %byelem {""")
            w.append(scalar("e", True))
            w.append("      } else {")
            w.append("      %%C = memref.reinterpret_cast %%c to offset: [%%cbi], sizes: [%%mi, %%ni], strides: [%%c1, %%ldci] : memref<%sxf32, 1> to %s" % (BIG, cm))
            w.append("      %db = air.simdgroup_matrix_load %D[%c8, %c0] : {dm} -> {f}".format(dm=dm, f=f))
            for withc in (True, False):
                w.append("      scf.if %withc {" if withc else "      } else {")
                for idx, (r, q) in enumerate(tiles):
                    t = "%d_%d" % (r, q)
                    sx = "c" if withc else "n"
                    w.append("        %%d%s%s = air.simdgroup_matrix_multiply_accumulate %%r#%d, %%da, %%z : %s" % (t, sx, idx, f))
                    if withc:
                        w.append("        %%o%s = air.simdgroup_matrix_load %%C[%%ia%d, %%jb%d] : %s -> %s" % (t, r, q, cm, f))
                if withc:
                    # (all of C read before the first store)
                    for idx, (r, q) in enumerate(tiles):
                        t = "%d_%d" % (r, q)
                        w.append("        %%y%s = air.simdgroup_matrix_multiply_accumulate %%o%s, %%db, %%d%sc : %s" % (t, t, t, f))
                for idx, (r, q) in enumerate(tiles):
                    t = "%d_%d" % (r, q)
                    if withc:
                        w.append("        air.simdgroup_matrix_store %%y%s, %%C[%%ia%d, %%jb%d] : %s -> %s" % (t, r, q, f, cm))
                    else:
                        w.append("        air.simdgroup_matrix_store %%d%sn, %%C[%%ia%d, %%jb%d] : %s -> %s" % (t, r, q, f, cm))
            w.append("      }\n      }\n      gpu.return\n    }\n")
            return "\n".join(w)
        w.append("      scf.if %inside {")
        w.append(scalar("i", False))
        w.append("      } else {")
        w.append(scalar("e", True))
        w.append("      }\n      gpu.return\n    }\n")
        return "\n".join(w)
    w.append("""      %da = air.simdgroup_matrix_load %D[%c0, %c0] : {dm} -> {f}
      %db = air.simdgroup_matrix_load %D[%c8, %c0] : {dm} -> {f}
      %c0i = arith.constant 0 : i32
      %withc = arith.cmpi ne, %bnz, %c0i : i32""".format(dm=dm, f=f))
    for withc in (True, False):
        w.append("      scf.if %withc {" if withc else "      } else {")
        for idx, (r, q) in enumerate(tiles):
            t = "%d_%d" % (r, q)
            sfx = "c" if withc else "n"
            w.append("        %%x%s%s = air.simdgroup_matrix_multiply_accumulate %%r#%d, %%da, %%z : %s" % (t, sfx, idx, f))
            if withc:
                w.append("        %%o%s = air.simdgroup_matrix_load %%C[%%i%d, %%j%d] : %s -> %s" % (t, r + 1, q + 1, cm, f))
                w.append("        %%y%s = air.simdgroup_matrix_multiply_accumulate %%o%s, %%db, %%x%sc : %s" % (t, t, t, f))
                w.append("        air.simdgroup_matrix_store %%y%s, %%C[%%i%d, %%j%d] : %s -> %s" % (t, r + 1, q + 1, f, cm))
            else:
                w.append("        air.simdgroup_matrix_store %%x%sn, %%C[%%i%d, %%j%d] : %s -> %s" % (t, r + 1, q + 1, f, cm))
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
    triangular, unit diagonal (unit != 0) or not; one SIMD group per vector (block x: vector x + vb * block, the
    columns or rows of trsm's B). Lane l owns the elements i = l mod 32: each step the owner of the next unknown
    solves it and broadcasts it (a shuffle), every lane updates its remaining elements: no memory is shared."""
    return """    gpu.func @{p}trsv(%n: i32, %a: memref<?x{t}, 1>, %ao: i32, %ars: i32, %acs: i32, %lower: i32, %unit: i32, %alpha: {t}, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %xb: i32) kernel {{
      %bid = gpu.block_id x
      %tid = gpu.thread_id x
      %bi = arith.index_cast %bid : index to i32
      %lane = arith.index_cast %tid : index to i32
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c31 = arith.constant 31 : i32
      %c32 = arith.constant 32 : i32
      %zero = arith.constant 0.0 : {t}
      %vb = arith.muli %bi, %xb : i32
      %base = arith.addi %xo, %vb : i32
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
            %d1 = arith.addi %ao, %d0 : i32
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
        %acol = arith.addi %ao, %jc : i32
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


def trsv32(p, t):
    """trsv for n <= 32 in registers: lane l holds unknown e(l) (e(l) = l lower, n - 1 - l upper, so the system is
    lower triangular in lane order) and row e(l) of the matrix, loaded at once (clamped addresses, no branches) and
    scaled by 1 / A(e(l), e(l)) (zero from the diagonal on), so that each of the 32 unrolled steps is a broadcast
    (a shuffle) and an fma: little code, which the launch fetches. Same arguments and grid as trsv."""
    import os
    import sys
    sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
    from mlirgen import Kernel, buf
    k = Kernel("%strsv32" % p, [("n", "i32"), ("a", buf(t)), ("ao", "i32"), ("ars", "i32"), ("acs", "i32"),
                                ("lower", "i32"), ("unit", "i32"), ("alpha", t), ("x", buf(t)), ("xo", "i32"),
                                ("xi", "i32"), ("xb", "i32")])
    k.ids()
    l = k.from_index(k.tid)
    bi = k.from_index(k.bid)
    base = k.add("xo", k.mul(bi, "xb"))
    lw = k.cmpi("ne", "lower", 0)
    nm1 = k.sub("n", 1)
    act = k.cmpi("slt", l, "n")
    zero, one = k.const(0.0, t), k.const(1.0, t)
    lc = k.mins(l, nm1)  # inactive lanes read row n - 1 (in range) and store nothing
    el = k.select(lw, lc, k.sub(nm1, lc))
    xa = k.add(base, k.mul(el, "xi"))
    row = k.add("ao", k.mul(el, "ars"))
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
    trsv; one launch for the whole triangle. f64 (emulated, each operation long) updates in a loop, not unrolled,
    and loads no rows ahead."""
    ahead = t != "f64"
    import os
    import sys
    sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
    from mlirgen import Kernel, buf
    k = Kernel("%strsvb" % p, [("n", "i32"), ("a", buf(t)), ("ao", "i32"), ("ars", "i32"), ("acs", "i32"),
                               ("lower", "i32"), ("unit", "i32"), ("alpha", t), ("x", buf(t)), ("xo", "i32"),
                               ("xi", "i32"), ("xb", "i32")],
               workgroup=[("xs", "memref<64x%s, 3>" % t)])
    k.ids()
    ti = k.from_index(k.tid)
    bd = k.from_index(k.bdim)
    bi = k.from_index(k.bid)
    base = k.add("xo", k.mul(bi, "xb"))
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
        row1 = k.add("ao", k.mul(e(q1), "ars"))

        def arow_of(row):
            return [k.load("a", k.add(row, k.mul(e(k.add(pb, k.const(s_, "i32"))), "acs"))) for s_ in range(32)]

        # the SIMD group owning the block solves it; the others load their rows meanwhile (either set of registers,
        # never both)
        solver = k.cmpi("eq", k.sub(ti, lane), k.remu(pb, bd))
        with k.if_(solver, [t] * 32) as fs:
            q = k.add(pb, lane)
            act = k.cmpi("slt", q, "n")
            qa = xa(q)
            row = k.add("ao", k.mul(e(q), "ars"))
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
                update(q, arow_of(k.add("ao", k.mul(e(q), "ars"))))
        else:
            with k.for_(q1, "n", bd) as q:
                qa = xa(q)
                row = k.add("ao", k.mul(e(q), "ars"))
                with k.for_(0, 32, 1, [k.load("x", qa)]) as (s_, (acc,)):
                    av = k.load("a", k.add(row, k.mul(e(k.add(pb, s_)), "acs")))
                    k.yield_(k.fma(k.neg(av), k.load("xs", k.add(sb, s_)), acc))
                k.store(k._last_for.results[0], "x", qa)
    return k.text()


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
             "%yi: i32, %sy: i32")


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
""".format(t=t)


def gemv_n(p, t):
    """y = alpha op(A) x + beta y, op(A) m x n (A(i, j) = a[ao + i ars + j acs]), for row-contiguous columns
    (ars 1): blocks of 32 x dy threads (dy <= 32), 32 rows (a SIMD group's lanes, coalesced) by dy SIMD groups that
    split the columns; their partial sums are added in threadgroup memory (in a fixed order). Batched over grid y."""
    return """    gpu.func @{p}gemv_n({args}) workgroup(%part: memref<1024x{t}, 3>) kernel {{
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
        %acc = scf.for %j = %tyi to %n step %c8 iter_args(%s = %zero) -> ({t}) : i32 {{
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
""".format(p=p, t=t, args=GEMV_ARGS.format(t=t), head=gemv_head(t), ybeta=gemv_ybeta(t, "          "))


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
        %acc = scf.for %j = %lane to %n step %c32 iter_args(%s = %zero) -> ({t}) : i32 {{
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
    """y = alpha op(A) x + beta y, op(A)(i, j) = A[ao + i ars + j acs], conjugated if conj; a thread per row"""
    return """    gpu.func @{p}gemv(%m: i32, %n: i32, %conj: i32, %ar: {t}, %ai: {t}, %a: memref<?x{t}, 1>, %ao: i32, %ars: i32, %acs: i32, %x: memref<?x{t}, 1>, %xo: i32, %xi: i32, %br: {t}, %bi: {t}, %y: memref<?x{t}, 1>, %yo: i32, %yi: i32) kernel {{
{gid}      %c1_ = arith.constant 1 : i32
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


def lt_epi(t):
    """cublasLtMatmul's matrix work around the GEMM, on D (column-major storage: %m rows (inner), %n columns, D(i, j)
    = d[i + j dld + z ds] for batch z = grid z): with mode bit 3, D = C first (C(i, j) = c[i + j cld + z cs]); bit 2
    adds the bias (bias[z bs + i], or + j with bit 4: a row-major D), then bit 0 ReLU, bit 1 GELU (the
    tanh form). Half types work in f32."""
    w = "f64" if t == "f64" else "f32"
    ext = (lambda v, o: "%{o} = arith.extf %{v} : {t} to f32".format(v=v, o=o, t=t)) if t in ("f16", "bf16") else \
        (lambda v, o: "%{o} = arith.addf %{v}, %zero : {w}".format(v=v, o=o, w=w))
    trunc = (lambda v, o: "%{o} = arith.truncf %{v} : f32 to {t}".format(v=v, o=o, t=t)) if t in ("f16", "bf16") else \
        (lambda v, o: "%{o} = arith.addf %{v}, %zero : {w}".format(v=v, o=o, w=w))
    return """    gpu.func @lt_epi_{t}(%m: i32, %n: i32, %mode: i32, %c: memref<?x{t}, 1>, %cld: i32, %cs: i32, %d: memref<?x{t}, 1>, %dld: i32, %ds: i32, %bias: memref<?x{t}, 1>, %bs: i32) kernel {{
{g2d}      %bz = gpu.block_id z
      %z = arith.index_cast %bz : index to i32
      %c0 = arith.constant 0 : i32
      %zero = arith.constant 0.0 : {w}
      %half = arith.constant 0.5 : {w}
      %one = arith.constant 1.0 : {w}
      %two = arith.constant 2.0 : {w}
      %k0 = arith.constant 0.7978845608028654 : {w}
      %k1 = arith.constant 0.044715 : {w}
      %m1 = arith.constant 1 : i32
      %m2 = arith.constant 2 : i32
      %m4 = arith.constant 4 : i32
      %m8 = arith.constant 8 : i32
      %m16 = arith.constant 16 : i32
      %b1 = arith.andi %mode, %m1 : i32
      %relu = arith.cmpi ne, %b1, %c0 : i32
      %b2 = arith.andi %mode, %m2 : i32
      %gelu = arith.cmpi ne, %b2, %c0 : i32
      %b4 = arith.andi %mode, %m4 : i32
      %hasb = arith.cmpi ne, %b4, %c0 : i32
      %b8 = arith.andi %mode, %m8 : i32
      %copy = arith.cmpi ne, %b8, %c0 : i32
      %b16 = arith.andi %mode, %m16 : i32
      %brow = arith.cmpi ne, %b16, %c0 : i32
      %zds = arith.muli %z, %ds : i32
      %zcs = arith.muli %z, %cs : i32
      %zbs = arith.muli %z, %bs : i32
      %inm = arith.cmpi slt, %i, %m : i32
      scf.if %inm {{
        scf.for %j = %j0 to %n step %js : i32 {{
          %dj = arith.muli %j, %dld : i32
          %dij = arith.addi %dj, %i : i32
          %dix = arith.addi %dij, %zds : i32
          %di = arith.index_cast %dix : i32 to index
          %src = scf.if %copy -> ({t}) {{
            %cjo = arith.muli %j, %cld : i32
            %cij = arith.addi %cjo, %i : i32
            %cix = arith.addi %cij, %zcs : i32
            %ci = arith.index_cast %cix : i32 to index
            %cv = memref.load %c[%ci] : memref<?x{t}, 1>
            scf.yield %cv : {t}
          }} else {{
            %dv = memref.load %d[%di] : memref<?x{t}, 1>
            scf.yield %dv : {t}
          }}
          {ext_src}
          %x1 = scf.if %hasb -> ({w}) {{
            %bk = arith.select %brow, %j, %i : i32
            %bkz = arith.addi %bk, %zbs : i32
            %bi = arith.index_cast %bkz : i32 to index
            %bv = memref.load %bias[%bi] : memref<?x{t}, 1>
            {ext_b}
            %xb = arith.addf %x0, %bw : {w}
            scf.yield %xb : {w}
          }} else {{
            scf.yield %x0 : {w}
          }}
          %x2 = arith.maximumf %x1, %zero : {w}
          %x3 = arith.select %relu, %x2, %x1 : {w}
          %x4 = scf.if %gelu -> ({w}) {{
            // 0.5 x (1 + tanh(sqrt(2 / pi) (x + 0.044715 x^3))), tanh(y) = 1 - 2 / (exp(2 y) + 1)
            %xx = arith.mulf %x3, %x3 : {w}
            %xxx = arith.mulf %xx, %x3 : {w}
            %in0 = math.fma %k1, %xxx, %x3 : {w}
            %y = arith.mulf %k0, %in0 : {w}
            %y2 = arith.mulf %two, %y : {w}
            %ex = math.exp %y2 : {w}
            %ex1 = arith.addf %ex, %one : {w}
            %q = arith.divf %two, %ex1 : {w}
            %th = arith.subf %one, %q : {w}
            %th1 = arith.addf %th, %one : {w}
            %hx = arith.mulf %half, %x3 : {w}
            %g = arith.mulf %hx, %th1 : {w}
            scf.yield %g : {w}
          }} else {{
            scf.yield %x3 : {w}
          }}
          {trunc_out}
          memref.store %out, %d[%di] : memref<?x{t}, 1>
        }}
      }}
      gpu.return
    }}
""".format(t=t, w=w, g2d=g2d(), ext_src=ext("src", "x0"), ext_b=ext("bv", "bw"), trunc_out=trunc("x4", "out"))


def ksum():
    """ksum_f32(mn, m, s, w, alpha, beta, bnz, c, co, ldc): the reduction of a GEMM split along k (s <= 16 parts):
    C(i, j) = alpha sum_b w[b mn + i + j m] + beta C(i, j) (C(i, j) = c[co + i + j ldc]; C not read when bnz is 0), a thread per
    element"""
    import os
    import sys
    sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mlir"))
    from mlirgen import Kernel, buf
    k = Kernel("ksum_f32", [("mn", "i32"), ("m", "i32"), ("s", "i32"), ("w", buf("f32")), ("alpha", "f32"),
                            ("beta", "f32"), ("bnz", "i32"), ("c", buf("f32")), ("co", "i32"), ("ldc", "i32")])
    with k.grid_loop("mn") as e:
        # all (up to 16) parts loaded at once (indices clamped, the ones beyond s zeroed): one memory wait
        last = k.sub("s", 1)
        parts = []
        for b in range(16):
            cb = k.const(b, "i32")
            x = k.load("w", k.add(k.mul(k.mins(cb, last), "mn"), e))
            parts.append(k.select(k.cmpi("slt", cb, "s"), x, k.const(0.0, "f32")))
        acc = parts[0]
        for x in parts[1:]:
            acc = k.add(acc, x)
        v = k.mul("alpha", acc)
        ci = k.add("co", k.add(k.remu(e, "m"), k.mul(k.divu(e, "m"), "ldc")))
        with k.if_(k.cmpi("ne", "bnz", 0), ["f32"]) as f:
            k.yield_(k.fma("beta", k.load("c", ci), v))
            f.else_()
            k.yield_(v)
        k.store(f.results[0], "c", ci)
    return k.text()


def main():
    out = [hdr()]
    for p, t in TYPES.items():
        for f in (axpy, scal, copy_swap, reduce1, amax1, rot, ger, geam, trsv, trsv32, trsvb, gemv_n, gemv_t):
            out.append(f(p, t))
        out.append(gemm(p + "gemm", t, t, t, t, 2 if t == "f64" else 4))
    for p, t, tile in (("c", "f32", 2), ("z", "f64", 1)):
        for f in (caxpy, creduce, cgemv, cgeam, ctrsv):
            out.append(f(p, t))
        out.append(cgemm(p, t, tile))
    # cublasGemmEx / Hgemm: half or bfloat inputs, float accumulation, the output in either
    for a in ("f16", "bf16"):
        for c in (a, "f32"):
            out.append(gemm("gemm_%s_%s" % (a, c), a, a, c, "f32"))
    for a in ("f32", "f16", "bf16"):
        out.append(gemm_mma("gemm_mma_%s" % a, a))
        out.append(gemm_mma("gemm_mma32_%s" % a, a, 4, 4))
        for c in sorted({a, "f32"}):
            out.append(gemm_mma("gemm_mmae_%s_%s" % (a, c), a, tc=c))
            out.append(gemm_mma("gemm_mmae32_%s_%s" % (a, c), a, 4, 4, tc=c))
    out.append(ksum())
    for t in ("f32", "f16", "bf16", "f64"):
        out.append(lt_epi(t))
    out.append(ftr())
    print("".join(out))


main()
