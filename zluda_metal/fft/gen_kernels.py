#!/usr/bin/env python3
"""Generates kernels.mlir: the device code of ZLUDA's cuFFT for Apple GPUs, in MLIR's GPU dialect.

Compiled like cuBLAS's kernels (blas/build.sh): the LLVM fork's MLIR, GPU -> AIR (convert-gpu-to-air) -> an AGX
object (gpu-module-to-binary with #air.target<chip = "agx-g14c">), see fft/build.sh and build.rs. Each kernel is
instantiated for f32 (prefix s: cufftComplex) and f64 (prefix d: cufftDoubleComplex, emulated by llvm-air2agx).

Complex data is interleaved (re, im) in an array of the real type; every kernel works on a contiguous, row-major
buffer of `total` complex elements (a batch of transforms) except the layout kernels, which move data between
that and the user's layout. src/fft.rs launches them.

* {p}fft_stage: one pass of a mixed-radix Stockham FFT (autosort: no bit reversal) along one axis. For an axis of
  length n, element stride s (the product of the later axes), radix r and Ns (the product of the radices of the
  earlier passes): output o = (blk * Ns * r) + t * Ns + k of each transform is
      sum_{q < r} x[j + q * n / r] * w[(q * (k + t * Ns) * n / (Ns * r)) mod n],   j = blk * Ns + k
  with w[e] = exp(-2 pi i e / n) (the host's table, conjugated by sgn = -1 for the inverse transform): the twiddle
  of input q and the radix-r DFT in one factor. One thread per output; r is a runtime value (any radix), r = 1 with
  Ns = n is a copy.
* {p}fft_bfly{2,3,4,5,7,8,16}: the same pass for those radices, one thread per butterfly (each input loaded once, the
  radix-r DFT in registers).
* {p}fft_small: a whole power-of-two transform up to 2048 (f32) / 1024 (f64) points per workgroup, every pass in
  threadgroup memory (one launch per axis).
* {p}fft_gather: the user's layout (cufftPlanMany's embed / stride / dist, up to three dimensions) -> contiguous
  complex. mode 0 complex input, 1 real input (imaginary 0), 2 a half spectrum (C2R input: the last axis holds
  n / 2 + 1 elements, the others are the conjugates of their mirror elements).
* {p}fft_scatter: contiguous complex -> the user's layout. mode 0 complex, 1 the real part (C2R output), 2 the half
  spectrum (R2C output: last-axis indices up to n / 2).
* {p}fft_rpost / {p}fft_rpre: an even-length real transform as a half-length complex one over the pairs of reals:
  the half-length spectrum to the half spectrum (R2C) and back (C2R).

  gen_kernels.py > kernels.mlir   (build.sh runs it)
"""
import math
import os
import re


TYPES = {"s": "f32", "d": "f64"}


def hdr():
    return "module attributes {gpu.container_module} {\n  gpu.module @zluda_fft [#air.target<chip = \"agx-g14c\">] {\n"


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


def stage(p, t):
    return """    gpu.func @{p}fft_stage(%total: i32, %n: i32, %r: i32, %ns: i32, %s: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %w: memref<?x{t}, 1>, %sgn: {t}) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %zero = arith.constant 0.0 : {t}
      %nsr = arith.muli %ns, %r : i32
      %np = arith.divui %n, %r : i32
      %m = arith.divui %n, %nsr : i32
      %nsv = arith.muli %n, %s : i32
      scf.for %g = %i to %total step %stride : i32 {{
        %bi = arith.remui %g, %s : i32
        %gs = arith.divui %g, %s : i32
        %o = arith.remui %gs, %n : i32
        %bo = arith.divui %gs, %n : i32
        %base0 = arith.muli %bo, %nsv : i32
        %base = arith.addi %base0, %bi : i32
        %blk = arith.divui %o, %nsr : i32
        %rem = arith.remui %o, %nsr : i32
        %tt = arith.divui %rem, %ns : i32
        %k = arith.remui %rem, %ns : i32
        %j0 = arith.muli %blk, %ns : i32
        %j = arith.addi %j0, %k : i32
        %tns = arith.muli %tt, %ns : i32
        %tk = arith.addi %tns, %k : i32
        %step = arith.muli %tk, %m : i32
        %acc:4 = scf.for %q = %c0 to %r step %c1 iter_args(%re = %zero, %im = %zero, %e = %c0, %ix = %j) -> ({t}, {t}, i32, i32) : i32 {{
          %ps = arith.muli %ix, %s : i32
          %pos = arith.addi %base, %ps : i32
          %a0 = arith.addi %pos, %pos : i32
          %a1 = arith.addi %a0, %c1 : i32
          %a0x = arith.index_cast %a0 : i32 to index
          %a1x = arith.index_cast %a1 : i32 to index
          %xr = memref.load %x[%a0x] : memref<?x{t}, 1>
          %xi = memref.load %x[%a1x] : memref<?x{t}, 1>
          %e0 = arith.addi %e, %e : i32
          %e1 = arith.addi %e0, %c1 : i32
          %e0x = arith.index_cast %e0 : i32 to index
          %e1x = arith.index_cast %e1 : i32 to index
          %wr = memref.load %w[%e0x] : memref<?x{t}, 1>
          %wi0 = memref.load %w[%e1x] : memref<?x{t}, 1>
          %wi = arith.mulf %wi0, %sgn : {t}
          %rr = math.fma %xr, %wr, %re : {t}
          %xiwi = arith.mulf %xi, %wi : {t}
          %re2 = arith.subf %rr, %xiwi : {t}
          %ri = math.fma %xr, %wi, %im : {t}
          %im2 = math.fma %xi, %wr, %ri : {t}
          %en = arith.addi %e, %step : i32
          %wrap = arith.cmpi uge, %en, %n : i32
          %enw = arith.subi %en, %n : i32
          %e2 = arith.select %wrap, %enw, %en : i32
          %ix2 = arith.addi %ix, %np : i32
          scf.yield %re2, %im2, %e2, %ix2 : {t}, {t}, i32, i32
        }}
        %os = arith.muli %o, %s : i32
        %opos = arith.addi %base, %os : i32
        %o0 = arith.addi %opos, %opos : i32
        %o1 = arith.addi %o0, %c1 : i32
        %o0x = arith.index_cast %o0 : i32 to index
        %o1x = arith.index_cast %o1 : i32 to index
        memref.store %acc#0, %y[%o0x] : memref<?x{t}, 1>
        memref.store %acc#1, %y[%o1x] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid())


def dftp(p, t):
    """{p}fft_dftp: a pass of {p}fft_stage with Ns = 1 and an odd radix r (a prime length's whole DFT): outputs t
    and r - t take conjugate twiddles, so one thread (t <= (r - 1) / 2) accumulates sum a c, b d, a d, b c of
    inputs a + i b and twiddles c + i d and stores both, X[t] = (P - Q) + i (R + S), X[r - t] = (P + Q) + i (S - R):
    half the loads and multiply-adds of one thread per output. Thread g: column g % s, then t, then the block."""
    return """    gpu.func @{p}fft_dftp(%total: i32, %n: i32, %r: i32, %ns: i32, %s: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %w: memref<?x{t}, 1>, %sgn: {t}) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %zero = arith.constant 0.0 : {t}
      %np = arith.divui %n, %r : i32
      %h0 = arith.addi %r, %c1 : i32
      %h = arith.shrui %h0, %c1 : i32
      %nsv = arith.muli %n, %s : i32
      %nt0 = arith.divui %total, %r : i32
      %nth = arith.muli %nt0, %h : i32
      scf.for %g = %i to %nth step %stride : i32 {{
        %bi = arith.remui %g, %s : i32
        %gs = arith.divui %g, %s : i32
        %tt = arith.remui %gs, %h : i32
        %rest = arith.divui %gs, %h : i32
        %blk = arith.remui %rest, %np : i32
        %bo = arith.divui %rest, %np : i32
        %base0 = arith.muli %bo, %nsv : i32
        %base = arith.addi %base0, %bi : i32
        %step = arith.muli %tt, %np : i32
        %acc:6 = scf.for %q = %c0 to %r step %c1 iter_args(%P = %zero, %Q = %zero, %R = %zero, %S = %zero, %e = %c0, %ix = %blk) -> ({t}, {t}, {t}, {t}, i32, i32) : i32 {{
          %ps = arith.muli %ix, %s : i32
          %pos = arith.addi %base, %ps : i32
          %a0 = arith.addi %pos, %pos : i32
          %a1 = arith.addi %a0, %c1 : i32
          %a0x = arith.index_cast %a0 : i32 to index
          %a1x = arith.index_cast %a1 : i32 to index
          %xa = memref.load %x[%a0x] : memref<?x{t}, 1>
          %xb = memref.load %x[%a1x] : memref<?x{t}, 1>
          %e0 = arith.addi %e, %e : i32
          %e1 = arith.addi %e0, %c1 : i32
          %e0x = arith.index_cast %e0 : i32 to index
          %e1x = arith.index_cast %e1 : i32 to index
          %wc = memref.load %w[%e0x] : memref<?x{t}, 1>
          %wd = memref.load %w[%e1x] : memref<?x{t}, 1>
          %P2 = math.fma %xa, %wc, %P : {t}
          %Q2 = math.fma %xb, %wd, %Q : {t}
          %R2 = math.fma %xa, %wd, %R : {t}
          %S2 = math.fma %xb, %wc, %S : {t}
          %en = arith.addi %e, %step : i32
          %wrap = arith.cmpi uge, %en, %n : i32
          %enw = arith.subi %en, %n : i32
          %e2 = arith.select %wrap, %enw, %en : i32
          %ix2 = arith.addi %ix, %np : i32
          scf.yield %P2, %Q2, %R2, %S2, %e2, %ix2 : {t}, {t}, {t}, {t}, i32, i32
        }}
        %Rs = arith.mulf %acc#2, %sgn : {t}
        %Qs = arith.mulf %acc#1, %sgn : {t}
        %yr0 = arith.subf %acc#0, %Qs : {t}
        %yi0 = arith.addf %Rs, %acc#3 : {t}
        %yr1 = arith.addf %acc#0, %Qs : {t}
        %yi1 = arith.subf %acc#3, %Rs : {t}
        %ob = arith.muli %blk, %r : i32
        %o = arith.addi %ob, %tt : i32
        %os = arith.muli %o, %s : i32
        %opos = arith.addi %base, %os : i32
        %o0 = arith.addi %opos, %opos : i32
        %o1 = arith.addi %o0, %c1 : i32
        %o0x = arith.index_cast %o0 : i32 to index
        %o1x = arith.index_cast %o1 : i32 to index
        memref.store %yr0, %y[%o0x] : memref<?x{t}, 1>
        memref.store %yi0, %y[%o1x] : memref<?x{t}, 1>
        %nz = arith.cmpi ne, %tt, %c0 : i32
        scf.if %nz {{
          %rt = arith.subi %r, %tt : i32
          %ob2 = arith.addi %ob, %rt : i32
          %os2 = arith.muli %ob2, %s : i32
          %opos2 = arith.addi %base, %os2 : i32
          %p0 = arith.addi %opos2, %opos2 : i32
          %p1 = arith.addi %p0, %c1 : i32
          %p0x = arith.index_cast %p0 : i32 to index
          %p1x = arith.index_cast %p1 : i32 to index
          memref.store %yr1, %y[%p0x] : memref<?x{t}, 1>
          memref.store %yi1, %y[%p1x] : memref<?x{t}, 1>
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid())


BFLY = (2, 3, 4, 5, 7, 8, 16)


def bfly(p, t, r, tag=None, shared=False, sshift=None):
    """{p}fft_bfly{r}: the pass of {p}fft_stage for radix r = 2, 4 or 8, one thread per butterfly: the r inputs
    x[j + q n / r] (j = blk Ns + k) loaded once, twiddled by w[q k n / (Ns r)] (below n: no reduction), a radix-r DFT
    in registers (roots exp(-i sgn 2 pi / r): +-1, +-i, (+-1 +-i) / sqrt 2) and the r outputs stored at
    blk Ns r + t Ns + k. `total` counts elements (total / r butterflies). Thread g takes the column g % s first
    (adjacent threads, adjacent addresses on a strided axis), then j and the outer index."""
    w = []
    cnt = [0]
    sfx = "" if tag is None else "_" + tag

    def v(prefix="v"):
        cnt[0] += 1
        return "%%%s%d%s" % (prefix, cnt[0], sfx)

    def N(name):
        return name + sfx

    def op(o, a, b):
        x = v()
        w.append("        %s = arith.%s %s, %s : %s" % (x, o, a, b, t))
        return x

    def cadd(a, b):
        return (op("addf", a[0], b[0]), op("addf", a[1], b[1]))

    def csub(a, b):
        return (op("subf", a[0], b[0]), op("subf", a[1], b[1]))

    def cmul(a, b):
        # (ar br - ai bi, ar bi + ai br)
        p0 = op("mulf", a[1], b[1])
        n0 = v("n")
        w.append("        %s = arith.negf %s : %s" % (n0, p0, t))
        re = v()
        w.append("        %s = math.fma %s, %s, %s : %s" % (re, a[0], b[0], n0, t))
        p1 = op("mulf", a[1], b[0])
        im = v()
        w.append("        %s = math.fma %s, %s, %s : %s" % (im, a[0], b[1], p1, t))
        return (re, im)

    def mul_mi(a):
        """a (-i sgn): (sgn a_im, -sgn a_re)"""
        re = op("mulf", "%sgn", a[1])
        im = op("mulf", "%nsgn", a[0])
        return (re, im)

    def mul_w8(a, third):
        """a exp(-i sgn pi / 4) = c (a_re + sgn a_im, a_im - sgn a_re); the cube: c (sgn a_im - a_re, -(a_im + sgn a_re))"""
        si = op("mulf", "%sgn", a[1])
        sr = op("mulf", "%sgn", a[0])
        if not third:
            return (op("mulf", "%rt", op("addf", a[0], si)), op("mulf", "%rt", op("subf", a[1], sr)))
        return (op("mulf", "%rt", op("subf", si, a[0])), op("mulf", "%nrt", op("addf", a[1], sr)))

    def const(x):
        c = v("k")
        w.append("        %s = arith.constant %s : %s" % (c, repr(float(x)), t))
        return c

    def fma(a, b, c):
        x = v()
        w.append("        %s = math.fma %s, %s, %s : %s" % (x, a, b, c, t))
        return x

    def dft_odd(ys):
        """odd r: pairs q, r - q, A = y_q + y_(r-q), B = sgn (y_q - y_(r-q)); o_t = y_0 + sum cos(2 pi t q / r) A
        + sin(2 pi t q / r) (B_im, -B_re)"""
        r_ = len(ys)
        h = (r_ - 1) // 2
        A = [cadd(ys[q], ys[r_ - q]) for q in range(1, h + 1)]
        B = [csub(ys[q], ys[r_ - q]) for q in range(1, h + 1)]
        SBi = [op("mulf", "%sgn", b[1]) for b in B]
        NSBr = [op("mulf", "%nsgn", b[0]) for b in B]
        outs = []
        sr, si = ys[0]
        for a in A:
            sr, si = op("addf", sr, a[0]), op("addf", si, a[1])
        outs.append((sr, si))
        for tt in range(1, r_):
            re, im = ys[0]
            for q in range(1, h + 1):
                ang = 2 * math.pi * ((tt * q) % r_) / r_
                c, sn = const(math.cos(ang)), const(math.sin(ang))
                re = fma(c, A[q - 1][0], re)
                re = fma(sn, SBi[q - 1], re)
                im = fma(c, A[q - 1][1], im)
                im = fma(sn, NSBr[q - 1], im)
            outs.append((re, im))
        return outs

    def dft(ys):
        if len(ys) == 1:
            return ys
        if len(ys) == 2:
            return [cadd(ys[0], ys[1]), csub(ys[0], ys[1])]
        if len(ys) == 4:
            a, b = cadd(ys[0], ys[2]), csub(ys[0], ys[2])
            c, d = cadd(ys[1], ys[3]), mul_mi(csub(ys[1], ys[3]))
            return [cadd(a, c), cadd(b, d), csub(a, c), csub(b, d)]
        if len(ys) % 2:
            return dft_odd(ys)
        e = dft(ys[0::2])
        o = dft(ys[1::2])
        h = len(ys) // 2
        tw = [mul_root(o[q], q, len(ys)) for q in range(h)]
        return [cadd(e[q], tw[q]) for q in range(h)] + [csub(e[q], tw[q]) for q in range(h)]

    def mul_root(z, q, nn):
        """z exp(-i sgn 2 pi q / nn), q < nn / 2"""
        if q == 0:
            return z
        if 4 * q == nn:
            return mul_mi(z)
        if 8 * q == nn:
            return mul_w8(z, False)
        if 8 * q == 3 * nn:
            return mul_w8(z, True)
        ang = 2 * math.pi * q / nn
        c, sn = const(math.cos(ang)), const(math.sin(ang))
        si = op("mulf", "%sgn", z[1])
        nsr = op("mulf", "%nsgn", z[0])
        # (c zr + s sgn zi, c zi - s sgn zr)
        return (fma(c, z[0], op("mulf", sn, si)), fma(c, z[1], op("mulf", sn, nsr)))

    def sidx(pos):
        x0 = v("ix")
        w.append("        %s = arith.index_cast %s : i32 to index" % (x0, pos))
        return x0

    def cload(mem, pos):
        if shared and mem == "x":
            x0 = sidx(pos)
            re, im = v(), v()
            w.append("        %s = memref.load %%sre[%s] : memref<SHNx%s, 3>\n        %s = memref.load %%sim[%s] : memref<SHNx%s, 3>" % (re, x0, t, im, x0, t))
            return (re, im)
        a0 = v("a")
        w.append("        %s = arith.addi %s, %s : i32" % (a0, pos, pos))
        a1 = v("a")
        w.append("        %s = arith.addi %s, %%c1 : i32" % (a1, a0))
        x0, x1 = v("ix"), v("ix")
        w.append("        %s = arith.index_cast %s : i32 to index\n        %s = arith.index_cast %s : i32 to index" % (x0, a0, x1, a1))
        re, im = v(), v()
        w.append("        %s = memref.load %%%s[%s] : memref<?x%s, 1>\n        %s = memref.load %%%s[%s] : memref<?x%s, 1>" % (re, mem, x0, t, im, mem, x1, t))
        return (re, im)

    def cstore(val, pos):
        if shared:
            x0 = sidx(pos)
            w.append("        memref.store %s, %%sre[%s] : memref<SHNx%s, 3>\n        memref.store %s, %%sim[%s] : memref<SHNx%s, 3>" % (val[0], x0, t, val[1], x0, t))
            return
        a0 = v("a")
        w.append("        %s = arith.addi %s, %s : i32" % (a0, pos, pos))
        a1 = v("a")
        w.append("        %s = arith.addi %s, %%c1 : i32" % (a1, a0))
        x0, x1 = v("ix"), v("ix")
        w.append("        %s = arith.index_cast %s : i32 to index\n        %s = arith.index_cast %s : i32 to index" % (x0, a0, x1, a1))
        w.append("        memref.store %s, %%y[%s] : memref<?x%s, 1>\n        memref.store %s, %%y[%s] : memref<?x%s, 1>" % (val[0], x0, t, val[1], x1, t))

    # inputs
    xs = []
    for q in range(r):
        if q == 0:
            idx = N("%j")
        else:
            idx = v("i")
            w.append("        %s = arith.addi %s, %s : i32" % (idx, N("%j"), N("%%np%d" % q)))
        if shared:
            if sshift:  # (a column phase: point idx at idx << sshift from the transform's offset)
                sh_ = v("p")
                w.append("        %s = arith.shli %s, %s : i32" % (sh_, idx, sshift))
                idx = sh_
            pos = v("p")
            w.append("        %s = arith.addi %s, %s : i32" % (pos, idx, N("%off")))
        else:
            ps = v("p")
            w.append("        %s = arith.muli %s, %%s : i32" % (ps, idx))
            pos = v("p")
            w.append("        %s = arith.addi %%base, %s : i32" % (pos, ps))
        xs.append(cload("x", pos))
    ys = [xs[0]]
    for q in range(1, r):
        e = v("e")
        w.append("        %s = arith.muli %s, %%c%d : i32" % (e, N("%km"), q))
        wr, wi0 = cload("w", e)
        wi = op("mulf", wi0, "%sgn")
        ys.append(cmul(xs[q], (wr, wi)))
    outs = dft(ys)
    compute = w[:]
    del w[:]
    for tt in range(r):
        o = v("o")
        w.append("        %s = arith.addi %s, %s : i32" % (o, N("%ob1"), N("%%nso%d" % tt) if tt else "%c0"))
        if shared:
            if sshift:
                sh_ = v("p")
                w.append("        %s = arith.shli %s, %s : i32" % (sh_, o, sshift))
                o = sh_
            pos = v("p")
            w.append("        %s = arith.addi %s, %s : i32" % (pos, o, N("%offo")))
        else:
            os_ = v("p")
            w.append("        %s = arith.muli %s, %%s : i32" % (os_, o))
            pos = v("p")
            w.append("        %s = arith.addi %%base, %s : i32" % (pos, os_))
        cstore(outs[tt], pos)
    if shared:
        return compute, w[:]
    w[:0] = compute
    consts = "".join("      %%c%d = arith.constant %d : i32\n" % (q, q) for q in range(2, r + 1) if q != 1)
    npq = "".join("      %%np%d = arith.muli %%np, %%c%d : i32\n" % (q, q) for q in range(1, r) if q > 1) + "      %np1 = arith.addi %np, %c0 : i32\n"
    nso = "".join("      %%nso%d = arith.muli %%ns, %%c%d : i32\n" % (q, q) for q in range(2, r)) + "      %nso1 = arith.addi %ns, %c0 : i32\n"
    return """    gpu.func @{p}fft_bfly{r}(%total: i32, %n: i32, %rr: i32, %ns: i32, %s: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %w: memref<?x{t}, 1>, %sgn: {t}) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
{consts}      %nsgn = arith.negf %sgn : {t}
      %rt = arith.constant 0.70710678118654752440 : {t}
      %nrt = arith.constant -0.70710678118654752440 : {t}
      %np = arith.divui %n, %c{r} : i32
{npq}{nso}      %nsr = arith.muli %ns, %c{r} : i32
      %m = arith.divui %n, %nsr : i32
      %nsv = arith.muli %n, %s : i32
      %nb = arith.divui %total, %c{r} : i32
      scf.for %g = %i to %nb step %stride : i32 {{
        %bi = arith.remui %g, %s : i32
        %gs = arith.divui %g, %s : i32
        %j = arith.remui %gs, %np : i32
        %bo = arith.divui %gs, %np : i32
        %base0 = arith.muli %bo, %nsv : i32
        %base = arith.addi %base0, %bi : i32
        %k = arith.remui %j, %ns : i32
        %blk = arith.divui %j, %ns : i32
        %km = arith.muli %k, %m : i32
        %ob = arith.muli %blk, %nsr : i32
        %ob1 = arith.addi %ob, %k : i32
{body}
      }}
      gpu.return
    }}
""".format(p=p, t=t, r=r, gid=gid(), consts=consts, npq=npq, nso=nso, body="\n".join(w))


SMALL = {"f32": 4096, "f64": 2048}
# the "_m" copies of {p}fft_small*: threadgroup buffers of MED points, for tiles that fit (src/fft.rs small_med): a
# core's 64 KB holds 7 of their f32 workgroups (8 KB) instead of 2 (32 KB)
MED = 1024


def small(p, t, var="", K=1, one=False, gs=False, sh=None):
    """{p}fft_small: C power-of-two transforms of n points (16 <= C n <= SMALL[t]) per workgroup of C n / 4 threads, in
    threadgroup memory: loaded once, np4 radix-4 Stockham passes (then one radix-2 pass if `odd`) in place (every
    thread's inputs read before a barrier, outputs written after it), stored once. One launch for the axis instead
    of one per pass.

    Transform b (of total / n, tile b / C) is read at (b / S) D + (b % S) T1 + e E1 and written at
    (b / S) D + (b % S) T2 + e E2 (contiguous: S = 1, D = n, E1 = E2 = 1); with twf, input e is first multiplied by
    tw[e (b % S)] (the four-step split of a long axis: n2-point transforms at stride n1, then the twiddles and
    n1-point transforms written transposed). cfi / cfo: the tile's loads / stores go across its transforms first
    (adjacent in memory when T = 1) instead of along them."""
    assert not gs or var == "_c"
    sh = sh or SMALL[t]
    # K radix-4 butterflies per thread (then 2 K radix-2): thread tid's k-th is u = tid + k block_dim
    b4 = [bfly(p, t, 4, tag="r4_%d" % k, shared=True) for k in range(K)]
    b2 = [bfly(p, t, 2, tag="r2_%d" % k, shared=True) for k in range(2 * K)]

    def j(body):
        return "\n".join(body).replace("SHN", str(sh))

    def setup(tag, r, k, ns, lns):
        """butterfly u = tid + k block_dim of radix r at Ns = ns = 2^lns (powers of two: shifts and masks)"""
        npt, lnpt, lr = ("%q4", "%lq4", "%c2") if r == 4 else ("%h2", "%lh2", "%c1")
        if one:  # a single transform per workgroup: u < n / r, no offset
            head = """        %j_{g} = arith.addi %tid0, %kb{k} : i32
        %off_{g} = arith.addi %c0, %c0 : i32
        %offo_{g} = arith.addi %c0, %c0 : i32
"""
        else:
            head = """        %u_{g} = arith.addi %tid0, %kb{k} : i32
        %tc_{g} = arith.shrui %u_{g}, {lnpt} : i32
        %nm_{g} = arith.subi {npt}, %c1 : i32
        %j_{g} = arith.andi %u_{g}, %nm_{g} : i32
        %off_{g} = arith.shli %tc_{g}, %lg : i32
        %offo_{g} = arith.addi %off_{g}, %c0 : i32
"""
        return (head + """        %nsm_{g} = arith.subi {ns}, %c1 : i32
        %k_{g} = arith.andi %j_{g}, %nsm_{g} : i32
        %blk_{g} = arith.shrui %j_{g}, {lns} : i32
        %lnsr_{g} = arith.addi {lns}, {lr} : i32
        %nsr_{g} = arith.shli {ns}, {lr} : i32
        %lm_{g} = arith.subi %lg, %lnsr_{g} : i32
        %km_{g} = arith.shli %k_{g}, %lm_{g} : i32
        %ob_{g} = arith.shli %blk_{g}, %lnsr_{g} : i32
        %ob1_{g} = arith.addi %ob_{g}, %k_{g} : i32
""").format(g=tag, k=k, ns=ns, lns=lns, npt=npt, lnpt=lnpt, lr=lr) + "".join("        %%nso%d_%s = arith.muli %s, %%c%d : i32\n" % (q, tag, ns, q) for q in range(1, r)) + "".join("        %%np%d_%s = arith.muli %s, %%c%d : i32\n" % (q, tag, npt, q) for q in range(1, r))

    # variants: "" contiguous transforms; "_c" loads and stores across the tile (the strided half of a split axis);
    # "_t" the twiddles, loads along and stores across (the other half)
    # "_r": a real-to-complex transform: real input at (b / S) D + e E1 (imaginary 0), the half spectrum e <= n / 2
    # stored at b T2 + e E2 (S = 1)
    # Bluestein variants: (base variant, fused load, fused store)
    base, bload, bstore = {"_bf": ("", "pre", "mul"), "_bi": ("", None, "post"), "_cbf": ("_c", "pre", None),
                           "_tbm": ("_t", None, "mul"), "_tbi": ("_t", None, "post")}.get(var, (var, None, None))
    cfi, cfo, twf = {"": (False, False, False), "_c": (True, True, False), "_t": (False, True, True),
                     "_r": (False, False, False), "_i": (False, False, False)}[base]
    # Bluestein's algorithm (src/fft.rs run_blue) over rows of %nb points padded to M (D = M; row bo, the point
    # j = bi T + e E of the row): "pre" loads x[bo nb + j] c[j] (0 for j >= nb: fft_bs_pre); "mul" stores
    # X B[j] (fft_bs_mul); "post" stores y[bo nb + j] = X c[j] for j < nb (fft_bs_post); the chirp's imaginary
    # part times %sgc. "_bf" / "_bi": M in one pass; "_cbf", "_tbm", "_tbi": the two passes of a split M
    blue = bload is not None or bstore is not None
    real = var == "_r"
    # "_i": complex-to-real: the half spectrum at (b / S) D + e E1 (e > n / 2: the conjugate of n - e), the real
    # parts stored at b T2 + e E2
    inv = var == "_i"

    def elem(cf):
        """the tile's element l: transform c, point e, b, and its (b / S) D + (b % S) T term"""
        across = cfi if cf == "cfi" else cfo
        return ("""          %c_{cf} = arith.andi %l, %Cm : i32
          %e_{cf} = arith.shrui %l, %lC : i32
""" if across else """          %c_{cf} = arith.shrui %l, %lg : i32
          %e_{cf} = arith.andi %l, %nm : i32
""").format(cf=cf) + """          %b_{cf} = arith.addi %tb0, %c_{cf} : i32
""".format(cf=cf) + ("""          %bv_{cf} = arith.cmpi ult, %b_{cf}, %ntr : i32
          %bs_{cf} = arith.addi %bi0, %c_{cf} : i32
          %bw_{cf} = arith.cmpi uge, %bs_{cf}, %S : i32
          %bsS_{cf} = arith.subi %bs_{cf}, %S : i32
          %bi1_{cf} = arith.select %bw_{cf}, %bsS_{cf}, %bs_{cf} : i32
          %bwi_{cf} = arith.extui %bw_{cf} : i1 to i32
          %bo1_{cf} = arith.addi %bo0, %bwi_{cf} : i32
          %bi_{cf} = arith.select %bv_{cf}, %bi1_{cf}, %c0 : i32
          %bo_{cf} = arith.select %bv_{cf}, %bo1_{cf}, %c0 : i32
""" if gs else """          %bo_{cf} = arith.shrui %b_{cf}, %lS : i32
          %bi_{cf} = arith.andi %b_{cf}, %Sm : i32
""").format(cf=cf) + """          %bod_{cf} = arith.muli %bo_{cf}, %D : i32
          %se_{cf} = arith.shli %c_{cf}, %lg : i32
          %ss_{cf} = arith.addi %se_{cf}, %e_{cf} : i32
          %ie = arith.index_cast %ss_{cf} : i32 to index
""".format(cf=cf)

    # W_n^k, k = e bi < n = n1 n2, as W_n1^(k >> lg n2) (the n1-point table w) times W_n^(k & n2 - 1) (the first n2
    # entries of the n-point table tw): two small cached tables instead of a gather over all n (2^20: 235.6 -> 219.4 us, 65536 25.4 -> 24.5).
    # f64: the gather of W_n^k from tw itself; the complex product of the two is six emulated operations (~270
    # instructions), more than the gather costs (z2z 4096 110.8 -> 106.1 us)
    tw_in = """            %te = arith.muli %e_cfi, %bi_cfi : i32
            %t0 = arith.addi %te, %te : i32
            %t1 = arith.addi %t0, %c1 : i32
            %ti0 = arith.index_cast %t0 : i32 to index
            %ti1 = arith.index_cast %t1 : i32 to index
            %wr = memref.load %tw[%ti0] : memref<?x{t}, 1>
            %wi0 = memref.load %tw[%ti1] : memref<?x{t}, 1>
            %wi = arith.mulf %wi0, %sgn : {t}
            %q0 = arith.mulf %xi0, %wi : {t}
            %nq0 = arith.negf %q0 : {t}
            %xr = math.fma %xr0, %wr, %nq0 : {t}
            %q1 = arith.mulf %xi0, %wr : {t}
            %xi = math.fma %xr0, %wi, %q1 : {t}
""".format(t=t) if twf and t == "f64" else """            %te = arith.muli %e_cfi, %bi_cfi : i32
            %tlo = arith.andi %te, %Sm : i32
            %thi = arith.shrui %te, %lS : i32
            %t0 = arith.addi %tlo, %tlo : i32
            %t1 = arith.addi %t0, %c1 : i32
            %ti0 = arith.index_cast %t0 : i32 to index
            %ti1 = arith.index_cast %t1 : i32 to index
            %ar = memref.load %tw[%ti0] : memref<?x{t}, 1>
            %ai = memref.load %tw[%ti1] : memref<?x{t}, 1>
            %h0 = arith.addi %thi, %thi : i32
            %h1 = arith.addi %h0, %c1 : i32
            %hi0 = arith.index_cast %h0 : i32 to index
            %hi1 = arith.index_cast %h1 : i32 to index
            %br = memref.load %w[%hi0] : memref<?x{t}, 1>
            %bim = memref.load %w[%hi1] : memref<?x{t}, 1>
            %pq = arith.mulf %ai, %bim : {t}
            %npq = arith.negf %pq : {t}
            %wr = math.fma %ar, %br, %npq : {t}
            %pr = arith.mulf %ai, %br : {t}
            %wi0 = math.fma %ar, %bim, %pr : {t}
            %wi = arith.mulf %wi0, %sgn : {t}
            %q0 = arith.mulf %xi0, %wi : {t}
            %nq0 = arith.negf %q0 : {t}
            %xr = math.fma %xr0, %wr, %nq0 : {t}
            %q1 = arith.mulf %xi0, %wr : {t}
            %xi = math.fma %xr0, %wi, %q1 : {t}
""".format(t=t) if twf else """            %xr = arith.addf %xr0, %zf : {t}
            %xi = arith.addf %xi0, %zf : {t}
""".format(t=t)
    def bcmul(a, b, c, d, o, ind):
        return "".join(ind + q + "\n" for q in """%{o}q0 = arith.mulf {b}, {d} : {t}
%{o}n0 = arith.negf %{o}q0 : {t}
%{o}re = math.fma {a}, {c}, %{o}n0 : {t}
%{o}q1 = arith.mulf {b}, {c} : {t}
%{o}im = math.fma {a}, {d}, %{o}q1 : {t}""".format(a=a, b=b, c=c, d=d, o=o, t=t).splitlines())

    def bld(mem, pos, o, ind):
        return "".join(ind + q + "\n" for q in """%{o}a0 = arith.addi {pos}, {pos} : i32
%{o}a1 = arith.addi %{o}a0, %c1 : i32
%{o}i0 = arith.index_cast %{o}a0 : i32 to index
%{o}i1 = arith.index_cast %{o}a1 : i32 to index
%{o}r = memref.load %{mem}[%{o}i0] : memref<?x{t}, 1>
%{o}i = memref.load %{mem}[%{o}i1] : memref<?x{t}, 1>""".format(mem=mem, pos=pos, o=o, t=t).splitlines())

    def bst(re, im, pos, o, ind):
        return "".join(ind + q + "\n" for q in """%{o}a0 = arith.addi {pos}, {pos} : i32
%{o}a1 = arith.addi %{o}a0, %c1 : i32
%{o}i0 = arith.index_cast %{o}a0 : i32 to index
%{o}i1 = arith.index_cast %{o}a1 : i32 to index
memref.store {re}, %y[%{o}i0] : memref<?x{t}, 1>
memref.store {im}, %y[%{o}i1] : memref<?x{t}, 1>""".format(re=re, im=im, pos=pos, o=o, t=t).splitlines())

    I1, I2 = " " * 10, " " * 12
    if real:
        ld = """          %ir = arith.index_cast %pe : i32 to index
          %xr0 = memref.load %x[%ir] : memref<?x{t}, 1>
          %xi0 = arith.constant 0.0 : {t}
""".format(t=t)
        st = """          %bo2 = arith.muli %bo_cfo, %T2 : i32
          %pe2 = arith.addi %bo2, %pe0 : i32
          %hv = arith.cmpi ule, %e_cfo, %h2 : i32
          scf.if %hv {{
            %a0 = arith.addi %pe2, %pe2 : i32
            %a1 = arith.addi %a0, %c1 : i32
            %i0 = arith.index_cast %a0 : i32 to index
            %i1 = arith.index_cast %a1 : i32 to index
            %xr = memref.load %sre[%ie] : memref<{sh}x{t}, 3>
            %xi = memref.load %sim[%ie] : memref<{sh}x{t}, 3>
            memref.store %xr, %y[%i0] : memref<?x{t}, 1>
            memref.store %xi, %y[%i1] : memref<?x{t}, 1>
          }}
""".format(t=t, sh=sh)
    elif inv:
        ld = """          %mir = arith.cmpi ugt, %e_cfi, %h2 : i32
          %ne = arith.subi %n, %e_cfi : i32
          %em = arith.select %mir, %ne, %e_cfi : i32
          %pm0 = arith.muli %em, %E1 : i32
          %pm = arith.addi %base, %pm0 : i32
          %a0 = arith.addi %pm, %pm : i32
          %a1 = arith.addi %a0, %c1 : i32
          %i0 = arith.index_cast %a0 : i32 to index
          %i1 = arith.index_cast %a1 : i32 to index
          %xr0 = memref.load %x[%i0] : memref<?x{t}, 1>
          %xv = memref.load %x[%i1] : memref<?x{t}, 1>
          %xvn = arith.negf %xv : {t}
          %xi0 = arith.select %mir, %xvn, %xv : {t}
""".format(t=t)
        st = """          %bo2 = arith.muli %bo_cfo, %T2 : i32
          %pe2 = arith.addi %bo2, %pe0 : i32
          %i0 = arith.index_cast %pe2 : i32 to index
          %xr = memref.load %sre[%ie] : memref<{sh}x{t}, 3>
          memref.store %xr, %y[%i0] : memref<?x{t}, 1>
""".format(t=t, sh=sh)
    else:
        ld = """          %a0 = arith.addi %pe, %pe : i32
          %a1 = arith.addi %a0, %c1 : i32
          %i0 = arith.index_cast %a0 : i32 to index
          %i1 = arith.index_cast %a1 : i32 to index
          %xr0 = memref.load %x[%i0] : memref<?x{t}, 1>
          %xi0 = memref.load %x[%i1] : memref<?x{t}, 1>
""".format(t=t)
        st = """          %a0 = arith.addi %pe, %pe : i32
          %a1 = arith.addi %a0, %c1 : i32
          %i0 = arith.index_cast %a0 : i32 to index
          %i1 = arith.index_cast %a1 : i32 to index
          %xr = memref.load %sre[%ie] : memref<{sh}x{t}, 3>
          %xi = memref.load %sim[%ie] : memref<{sh}x{t}, 3>
          memref.store %xr, %y[%i0] : memref<?x{t}, 1>
          memref.store %xi, %y[%i1] : memref<?x{t}, 1>
""".format(t=t, sh=sh)
    if bload == "pre":
        ld = (("""          %blj = arith.addi %e_cfi, %c0 : i32
""" if base == "" else """          %blj = arith.addi %bi1, %pe0 : i32
""") + """          %blb = arith.muli %bo_cfi, %nb : i32
          %blp = arith.addi %blb, %blj : i32
          %blin = arith.cmpi ult, %blj, %nb : i32
          %xr0, %xi0 = scf.if %blin -> ({t}, {t}) {{
""".format(t=t) + bld("x", "%blp", "blx", I2) + bld("cc", "%blj", "blc", I2)
              + I2 + "%blcs = arith.mulf %blci, %sgc : {t}\n".format(t=t)
              + bcmul("%blxr", "%blxi", "%blcr", "%blcs", "blv", I2) + """            scf.yield %blvre, %blvim : {t}, {t}
          }} else {{
            scf.yield %zf, %zf : {t}, {t}
          }}
""".format(t=t))
    # (one pass, S = 1: j = e)
    bj = "          %bsj = arith.addi {} : i32\n".format("%e_cfo, %c0" if base == "" else "%bi2, %pe0")
    if bstore == "mul":
        st = (bj + """          %bsxr = memref.load %sre[%ie] : memref<{sh}x{t}, 3>
          %bsxi = memref.load %sim[%ie] : memref<{sh}x{t}, 3>
""".format(t=t, sh=sh) + bld("Bs", "%bsj", "bsw", I1) + bcmul("%bsxr", "%bsxi", "%bswr", "%bswi", "bsv", I1)
              + bst("%bsvre", "%bsvim", "%pe", "bso", I1))
    elif bstore == "post":
        st = (bj + """          %bsin = arith.cmpi ult, %bsj, %nb : i32
          scf.if %bsin {{
            %bsb = arith.muli %bo_cfo, %nb : i32
            %bsp = arith.addi %bsb, %bsj : i32
            %bsxr = memref.load %sre[%ie] : memref<{sh}x{t}, 3>
            %bsxi = memref.load %sim[%ie] : memref<{sh}x{t}, 3>
""".format(t=t, sh=sh) + bld("cc", "%bsj", "bsc", I2) + I2 + "%bscs = arith.mulf %bsci, %sgc : {t}\n".format(t=t)
              + bcmul("%bsxr", "%bsxi", "%bscr", "%bscs", "bsv", I2) + bst("%bsvre", "%bsvim", "%bsp", "bso", I2)
              + "          }\n")
    if gs:  # the partial last tile: no stores past the last transform
        st = "          scf.if %bv_cfo {\n" + "".join("  " + q + "\n" for q in st.splitlines()) + "          }\n"
    return """    gpu.func @{p}fft_small{var}{kk}(%total: i32, %n: i32, %np4: i32, %odd: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %w: memref<?x{t}, 1>, %sgn: {t}, %S: i32, %D: i32, %T1: i32, %E1: i32, %T2: i32, %E2: i32, %tw: memref<?x{t}, 1>, %C: i32, %lg: i32, %lC: i32, %lS: i32{extra}) workgroup(%sre: memref<{sh}x{t}, 3>, %sim: memref<{sh}x{t}, 3>) kernel {{
      %bidx = gpu.block_id x
      %gdx = gpu.grid_dim x
      %tidx = gpu.thread_id x
      %bdx = gpu.block_dim x
      %bid = arith.index_cast %bidx : index to i32
      %gd = arith.index_cast %gdx : index to i32
      %tid0 = arith.index_cast %tidx : index to i32
      %bd = arith.index_cast %bdx : index to i32
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %c3 = arith.constant 3 : i32
      %c4 = arith.constant 4 : i32
      %nsgn = arith.negf %sgn : {t}
      %rt = arith.constant 0.70710678118654752440 : {t}
      %nrt = arith.constant -0.70710678118654752440 : {t}
      %cn = arith.shli %C, %lg : i32
      %q4 = arith.shrui %n, %c2 : i32
      %h2 = arith.shrui %n, %c1 : i32
      %lq4 = arith.subi %lg, %c2 : i32
      %lh2 = arith.subi %lg, %c1 : i32
      %Cm = arith.subi %C, %c1 : i32
{ntc}      %Sm = arith.subi %S, %c1 : i32
      %nm = arith.subi %n, %c1 : i32
{kbs}      %isodd = arith.cmpi ne, %odd, %c0 : i32
      %zf = arith.constant -0.0 : {t}
      scf.for %tile = %bid to %nt step %gd : i32 {{
        %tb0 = arith.muli %tile, %C : i32
{tile0}        scf.for %l = %tid0 to %cn step %bd : i32 {{
{ein}          %bi1 = arith.muli %bi_cfi, %T1 : i32
          %base = arith.addi %bod_cfi, %bi1 : i32
          %pe0 = arith.muli %e_cfi, %E1 : i32
          %pe = arith.addi %base, %pe0 : i32
{ld}{twin}          memref.store %xr, %sre[%ie] : memref<{sh}x{t}, 3>
          memref.store %xi, %sim[%ie] : memref<{sh}x{t}, 3>
        }}
        gpu.barrier
        %nsf, %lnsf = scf.for %ps = %c0 to %np4 step %c1 iter_args(%ns = %c1, %lns = %c0) -> (i32, i32) : i32 {{
{p4c}
          gpu.barrier
{p4s}
          gpu.barrier
          scf.yield %nsr_r4_0, %lnsr_r4_0 : i32, i32
        }}
        scf.if %isodd {{
{p2c}
          gpu.barrier
{p2s}
          gpu.barrier
        }}
        scf.for %l = %tid0 to %cn step %bd : i32 {{
{eout}          %bi2 = arith.muli %bi_cfo, %T2 : i32
          %base2 = arith.addi %bod_cfo, %bi2 : i32
          %pe0 = arith.muli %e_cfo, %E2 : i32
          %pe = arith.addi %base2, %pe0 : i32
{st}
        }}
        gpu.barrier
      }}
      gpu.return
    }}
""".format(p=p, t=t, sh=sh,
           p4c="".join(setup("r4_%d" % k, 4, k, "%ns", "%lns") + j(b4[k][0]) + "\n" for k in range(K)),
           p4s="\n".join(j(b4[k][1]) for k in range(K)),
           p2c="".join(setup("r2_%d" % k, 2, k, "%nsf", "%lnsf") + j(b2[k][0]) + "\n" for k in range(2 * K)),
           p2s="\n".join(j(b2[k][1]) for k in range(2 * K)),
           kbs="".join("      %%kb%d = arith.muli %%bd, %%c%d : i32\n" % (k, k) for k in range(2 * K)), ein=elem("cfi"), eout=elem("cfo"), ld=ld, st=st, var=var,
           extra=(", %%nb: i32, %%cc: memref<?x%s, 1>, %%sgc: %s, %%Bs: memref<?x%s, 1>" % (t, t, t)) if blue else "", kk=("g" if gs else "") + ("_k2" if K == 2 else "") + ("_1" if one else "") + ("_m" if sh != SMALL[t] else ""),
           ntc="""      %ntr = arith.shrui %total, %lg : i32
      %ntr1 = arith.addi %ntr, %Cm : i32
      %nt = arith.shrui %ntr1, %lC : i32
""" if gs else """      %lcn = arith.addi %lg, %lC : i32
      %nt = arith.shrui %total, %lcn : i32
""", tile0="""        %bo0 = arith.divui %tb0, %S : i32
        %bi0 = arith.remui %tb0, %S : i32
""" if gs else "", twin=tw_in.replace("            ", "          "))


def small2(p, t, K=1, sh=None):
    """{p}fft_small2: C planes of nB rows of nA contiguous points (two trailing power-of-two axes, C nA nB <= SMALL[t])
    per workgroup of C nA nB / 4 / K threads, in threadgroup memory: loaded once (contiguous), the nA-point row
    transforms (radix-4 Stockham passes, then one radix-2 pass for an odd log), then the nB-point column transforms
    in place at stride nA (the same butterflies, point q at q << lgA from the column's offset), stored once. One
    launch for both axes instead of one per axis (each a full read and write of the data)."""
    sh = sh or SMALL[t]

    def j(body, X):
        return "\n".join(body).replace("SHN", str(sh)).replace("%w[", "%w" + X + "[")

    def setup(tag, r, k, ns, lns, X, z):
        npt, lnpt, lr = ("%q4" + X, "%lq4" + X, "%c2") if r == 4 else ("%h2" + X, "%lh2" + X, "%c1")
        # (+ z, a zero the compiler cannot see: the loop's index >> 31, so the setup stays in its loop instead of
        # both phases' being hoisted and kept live across the kernel)
        head = """        %u0_{g} = arith.addi %tid0, %kb{k} : i32
        %u_{g} = arith.addi %u0_{g}, {z} : i32
        %tc_{g} = arith.shrui %u_{g}, {lnpt} : i32
        %nm_{g} = arith.subi {npt}, %c1 : i32
        %j_{g} = arith.andi %u_{g}, %nm_{g} : i32
"""
        if X == "A":
            head += """        %off_{g} = arith.shli %tc_{g}, %lgA : i32
"""
        else:  # column tc = plane nA + c of the tile: at plane nA nB + c
            head += """        %pl_{g} = arith.shrui %tc_{g}, %lgA : i32
        %plo_{g} = arith.shli %pl_{g}, %lgP : i32
        %cl_{g} = arith.andi %tc_{g}, %mA : i32
        %off_{g} = arith.addi %plo_{g}, %cl_{g} : i32
"""
        head += """        %offo_{g} = arith.addi %off_{g}, %c0 : i32
        %nsm_{g} = arith.subi {ns}, %c1 : i32
        %k_{g} = arith.andi %j_{g}, %nsm_{g} : i32
        %blk_{g} = arith.shrui %j_{g}, {lns} : i32
        %lnsr_{g} = arith.addi {lns}, {lr} : i32
        %nsr_{g} = arith.shli {ns}, {lr} : i32
        %lm_{g} = arith.subi %lg{X}, %lnsr_{g} : i32
        %km_{g} = arith.shli %k_{g}, %lm_{g} : i32
        %ob_{g} = arith.shli %blk_{g}, %lnsr_{g} : i32
        %ob1_{g} = arith.addi %ob_{g}, %k_{g} : i32
"""
        return head.format(g=tag, k=k, ns=ns, lns=lns, npt=npt, lnpt=lnpt, lr=lr, X=X, z=z) + "".join(
            "        %%nso%d_%s = arith.muli %s, %%c%d : i32\n" % (q, tag, ns, q) for q in range(1, r)) + "".join(
            "        %%np%d_%s = arith.muli %s, %%c%d : i32\n" % (q, tag, npt, q) for q in range(1, r))

    def phase(X):
        x = X.lower()
        ss = None if X == "A" else "%lgA"
        b4 = [bfly(p, t, 4, tag="%s4_%d" % (x, k), shared=True, sshift=ss) for k in range(K)]
        b2 = [bfly(p, t, 2, tag="%s2_%d" % (x, k), shared=True, sshift=ss) for k in range(2 * K)]
        return """        %nsf{X}, %lnsf{X} = scf.for %ps = %c0 to %np4{X} step %c1 iter_args(%ns = %c1, %lns = %c0) -> (i32, i32) : i32 {{
          %pz = arith.shrui %ps, %c31 : i32
{p4c}
          gpu.barrier
{p4s}
          gpu.barrier
          scf.yield %nsr_{x}4_0, %lnsr_{x}4_0 : i32, i32
        }}
        scf.if %isodd{X} {{
{p2c}
          gpu.barrier
{p2s}
          gpu.barrier
        }}
""".format(X=X, x=x,
           p4c="".join(setup("%s4_%d" % (x, k), 4, k, "%ns", "%lns", X, "%pz") + j(b4[k][0], X) + "\n" for k in range(K)),
           p4s="\n".join(j(b4[k][1], X) for k in range(K)),
           p2c="".join(setup("%s2_%d" % (x, k), 2, k, "%nsf" + X, "%lnsf" + X, X, "%tz") + j(b2[k][0], X) + "\n" for k in range(2 * K)),
           p2s="\n".join(j(b2[k][1], X) for k in range(2 * K)))

    axis = "".join("""      %n{X} = arith.shli %c1, %lg{X} : i32
      %q4{X} = arith.shrui %n{X}, %c2 : i32
      %h2{X} = arith.shrui %n{X}, %c1 : i32
      %lq4{X} = arith.subi %lg{X}, %c2 : i32
      %lh2{X} = arith.subi %lg{X}, %c1 : i32
      %np4{X} = arith.shrui %lg{X}, %c1 : i32
      %odd{X} = arith.andi %lg{X}, %c1 : i32
      %isodd{X} = arith.cmpi ne, %odd{X}, %c0 : i32
""".format(X=X) for X in "AB")
    return """    gpu.func @{p}fft_small2{kk}(%total: i32, %lgA: i32, %lgB: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %wA: memref<?x{t}, 1>, %wB: memref<?x{t}, 1>, %sgn: {t}, %C: i32, %lC: i32) workgroup(%sre: memref<{sh}x{t}, 3>, %sim: memref<{sh}x{t}, 3>) kernel{attrs} {{
      %bidx = gpu.block_id x
      %gdx = gpu.grid_dim x
      %tidx = gpu.thread_id x
      %bdx = gpu.block_dim x
      %bid = arith.index_cast %bidx : index to i32
      %gd = arith.index_cast %gdx : index to i32
      %tid0 = arith.index_cast %tidx : index to i32
      %bd = arith.index_cast %bdx : index to i32
      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %c3 = arith.constant 3 : i32
      %c4 = arith.constant 4 : i32
      %c31 = arith.constant 31 : i32
      %nsgn = arith.negf %sgn : {t}
      %rt = arith.constant 0.70710678118654752440 : {t}
      %nrt = arith.constant -0.70710678118654752440 : {t}
      %lgP = arith.addi %lgA, %lgB : i32
{axis}      %mA = arith.subi %nA, %c1 : i32
      %lcp = arith.addi %lgP, %lC : i32
      %cn = arith.shli %C, %lgP : i32
      %nt = arith.shrui %total, %lcp : i32
{kbs}      scf.for %tile = %bid to %nt step %gd : i32 {{
        %tb = arith.shli %tile, %lcp : i32
        %tz = arith.shrui %tile, %c31 : i32
        scf.for %l = %tid0 to %cn step %bd : i32 {{
          %g = arith.addi %tb, %l : i32
          %a0 = arith.addi %g, %g : i32
          %a1 = arith.addi %a0, %c1 : i32
          %i0 = arith.index_cast %a0 : i32 to index
          %i1 = arith.index_cast %a1 : i32 to index
          %xr = memref.load %x[%i0] : memref<?x{t}, 1>
          %xi = memref.load %x[%i1] : memref<?x{t}, 1>
          %ie = arith.index_cast %l : i32 to index
          memref.store %xr, %sre[%ie] : memref<{sh}x{t}, 3>
          memref.store %xi, %sim[%ie] : memref<{sh}x{t}, 3>
        }}
        gpu.barrier
{pa}{pb}        scf.for %l = %tid0 to %cn step %bd : i32 {{
          %g = arith.addi %tb, %l : i32
          %a0 = arith.addi %g, %g : i32
          %a1 = arith.addi %a0, %c1 : i32
          %i0 = arith.index_cast %a0 : i32 to index
          %i1 = arith.index_cast %a1 : i32 to index
          %ie = arith.index_cast %l : i32 to index
          %xr = memref.load %sre[%ie] : memref<{sh}x{t}, 3>
          %xi = memref.load %sim[%ie] : memref<{sh}x{t}, 3>
          memref.store %xr, %y[%i0] : memref<?x{t}, 1>
          memref.store %xi, %y[%i1] : memref<?x{t}, 1>
        }}
        gpu.barrier
      }}
      gpu.return
    }}
""".format(p=p, t=t, sh=sh, axis=axis, pa=phase("A"), pb=phase("B"),
           kbs="".join("      %%kb%d = arith.muli %%bd, %%c%d : i32\n" % (k, k) for k in range(2 * K)),
           kk=("_k2" if K == 2 else "") + ("_m" if sh != SMALL[t] else ""),
           # (a full-size tile is always 2048 or 4096 points: 512 threads, which lets the backend keep the
           # registers within 16 SIMD groups' share)
           attrs="" if sh != SMALL[t] else " attributes {known_block_size = array<i32: 512, 1, 1>}")


MIX = (2, 3, 4, 5, 7, 8)


def smix(p, t, mix=MIX, suf="", mode=""):
    """{p}fft_smix: C transforms (contiguous: S = 1; strided: C = 1, or mode _s C adjacent columns) of any length n whose radices are all in MIX (the host's radices(), at most 6, packed
    5 bits each in `rad`, first pass lowest), C n <= SMALL[t] / 2, per workgroup: loaded into one of two
    threadgroup buffers, each Stockham pass reading one and writing the other (threads loop over the C n / r
    butterflies; one barrier per pass), stored from the last."""
    sh = SMALL[t] // 2
    cases = []
    for r in mix:
        g = "x%d" % r
        comp, store = bfly(p, t, r, tag=g, shared=True)
        setup = """              %j_{g} = arith.addi %uu, %c0 : i32
              %off_{g} = arith.addi %soff, %cofs : i32
              %offo_{g} = arith.addi %doff, %cofs : i32
              %km_{g} = arith.muli %k, %m : i32
              %ob1_{g} = arith.addi %ob, %k : i32
""".format(g=g) + "".join("              %%nso%d_%s = arith.muli %%ns, %%c%d : i32\n" % (q, g, q) for q in range(1, r)) + "".join("              %%np%d_%s = arith.muli %%npt, %%c%d : i32\n" % (q, g, q) for q in range(1, r))
        body = "\n".join(comp + store).replace("SHN", str(2 * sh))
        cases.append("""            case {r} {{
{setup}{body}
              scf.yield
            }}""".format(r=r, setup=setup, body=body))
    sh2 = 2 * sh
    w2arg = ", %%w2: memref<?x%s, 1>" % t if mode in ("_c", "_rp", "_rq") else ""
    # "_rp" / "_rq": an even real transform of 2 n points as an n-point complex one over the pairs (fft_rpost /
    # fft_rpre fused): "_rp" stores the half spectrum (rows of n + 1) from the tile, "_rq" loads the tile from the
    # half spectrum; %w2 the 2 n-point table
    rpk = mode in ("_rp", "_rq")
    bs = mode == "_bs"
    if bs:
        w2arg = ", %%nb: i32, %%chp: memref<?x%s, 1>, %%sgc: %s, %%Bs: memref<?x%s, 1>" % (t, t, t)
    # element (cc, l) of the tile's C transforms, the column index fastest: transform b = tile C + cc at
    # (b / S) D + b % S + l S
    def tl(body):
        return ("""        scf.for %e = %tid0 to %cn step %bd : i32 {
          %cc = arith.remui %e, %C : i32
          %l = arith.divui %e, %C : i32
          %b = arith.addi %tbC, %cc : i32
          %bo2 = arith.divui %b, %S : i32
          %bi2 = arith.remui %b, %S : i32
          %bod2 = arith.muli %bo2, %D : i32
          %lS = arith.muli %l, %S : i32
          %pb = arith.addi %bod2, %bi2 : i32
          %pe = arith.addi %pb, %lS : i32
          %a0 = arith.addi %pe, %pe : i32
          %a1 = arith.addi %a0, %c1 : i32
          %i0 = arith.index_cast %a0 : i32 to index
          %i1 = arith.index_cast %a1 : i32 to index
          %ccn = arith.muli %cc, %n : i32
          %sl = arith.addi %ccn, %l : i32
""" + body + """        }
""").replace("SH2", str(sh2)).replace("TT", t)
    def bcm(a, b, c, d, o):
        return """%{o}q0 = arith.mulf {b}, {d} : {t}
%{o}n0 = arith.negf %{o}q0 : {t}
%{o}re = math.fma {a}, {c}, %{o}n0 : {t}
%{o}q1 = arith.mulf {b}, {c} : {t}
%{o}im = math.fma {a}, {d}, %{o}q1 : {t}
""".format(a=a, b=b, c=c, d=d, o=o, t=t)

    def bld(mem, pos, o):
        return """%{o}a0 = arith.addi {pos}, {pos} : i32
%{o}a1 = arith.addi %{o}a0, %c1 : i32
%{o}i0 = arith.index_cast %{o}a0 : i32 to index
%{o}i1 = arith.index_cast %{o}a1 : i32 to index
%{o}r = memref.load %{mem}[%{o}i0] : memref<?x{t}, 1>
%{o}i = memref.load %{mem}[%{o}i1] : memref<?x{t}, 1>
""".format(mem=mem, pos=pos, o=o, t=t)

    def ind(txt, k):
        return "".join(" " * k + q + "\n" for q in txt.splitlines())

    # Bluestein's whole convolution (src/fft.rs run_blue) of rows of %nb points padded to M = n: the chirp
    # products on the load (0 for j >= nb), the kernel's spectrum between the forward and the inverse passes (in
    # threadgroup memory), the chirp on the store of the first nb points; the chirp's imaginary part times %sgc
    bpos = """          %qc = arith.divui %l, %n : i32
          %qn = arith.muli %qc, %n : i32
          %j = arith.subi %l, %qn : i32
"""
    bmul = ("""        scf.for %l = %tid0 to %cn step %bd : i32 {
""" + bpos + """          %ls = arith.addi %l, %soff_f : i32
          %ie = arith.index_cast %ls : i32 to index
          %vr0 = memref.load %sre[%ie] : memref<SH2xTT, 3>
          %vi0 = memref.load %sim[%ie] : memref<SH2xTT, 3>
""" + ind(bld("Bs", "%j", "w") + bcm("%vr0", "%vi0", "%wr", "%wi", "v"), 10) + """          memref.store %vre, %sre[%ie] : memref<SH2xTT, 3>
          memref.store %vim, %sim[%ie] : memref<SH2xTT, 3>
        }
        gpu.barrier
""").replace("SH2", str(sh2)).replace("TT", t)
    if bs:
        tbase = ""
        load = ("""        scf.for %l = %tid0 to %cn step %bd : i32 {
""" + bpos + """          %in = arith.cmpi ult, %j, %nb : i32
          %vr, %vi = scf.if %in -> (TT, TT) {
            %row = arith.addi %tbC, %qc : i32
            %rn = arith.muli %row, %nb : i32
            %px = arith.addi %rn, %j : i32
""" + ind(bld("x", "%px", "x") + bld("chp", "%j", "c") + "%cs = arith.mulf %ci, %sgc : TT\n" + bcm("%xr", "%xi", "%cr", "%cs", "v"), 12) + """            scf.yield %vre, %vim : TT, TT
          } else {
            %zf = arith.constant 0.0 : TT
            scf.yield %zf, %zf : TT, TT
          }
          %ie = arith.index_cast %l : i32 to index
          memref.store %vr, %sre[%ie] : memref<SH2xTT, 3>
          memref.store %vi, %sim[%ie] : memref<SH2xTT, 3>
        }
""").replace("SH2", str(sh2)).replace("TT", t)
        store = ("""        scf.for %l = %tid0 to %cn step %bd : i32 {
""" + bpos + """          %in = arith.cmpi ult, %j, %nb : i32
          scf.if %in {
            %ls = arith.addi %l, %soff_f2 : i32
            %ie = arith.index_cast %ls : i32 to index
            %vr0 = memref.load %sre[%ie] : memref<SH2xTT, 3>
            %vi0 = memref.load %sim[%ie] : memref<SH2xTT, 3>
""" + ind(bld("chp", "%j", "c") + "%cs = arith.mulf %ci, %sgc : TT\n" + bcm("%vr0", "%vi0", "%cr", "%cs", "v"), 12) + """            %row = arith.addi %tbC, %qc : i32
            %rn = arith.muli %row, %nb : i32
            %px = arith.addi %rn, %j : i32
            %sa0 = arith.addi %px, %px : i32
            %sa1 = arith.addi %sa0, %c1 : i32
            %si0 = arith.index_cast %sa0 : i32 to index
            %si1 = arith.index_cast %sa1 : i32 to index
            memref.store %vre, %y[%si0] : memref<?xTT, 1>
            memref.store %vim, %y[%si1] : memref<?xTT, 1>
          }
        }
""").replace("SH2", str(sh2)).replace("TT", t)
    elif mode in ("_c", "_s"):
        tbase = ""
        load = tl("""          %ie = arith.index_cast %sl : i32 to index
          %xr = memref.load %x[%i0] : memref<?xTT, 1>
          %xi = memref.load %x[%i1] : memref<?xTT, 1>
          memref.store %xr, %sre[%ie] : memref<SH2xTT, 3>
          memref.store %xi, %sim[%ie] : memref<SH2xTT, 3>
""")
    else:
        tbase = ('        %bo = arith.divui %tbC, %S : i32\n        %bi = arith.remui %tbC, %S : i32\n        %bod = arith.muli %bo, %D : i32\n        %tb0 = arith.addi %bod, %bi : i32\n' if mode == "" else """        %tb0 = arith.muli %tbC, %n : i32
""")
        load = '        scf.for %l = %tid0 to %cn step %bd : i32 {{\n          %pl = arith.muli %l, %S : i32\n          %pe = arith.addi %tb0, %pl : i32\n          %a0 = arith.addi %pe, %pe : i32\n          %a1 = arith.addi %a0, %c1 : i32\n          %i0 = arith.index_cast %a0 : i32 to index\n          %i1 = arith.index_cast %a1 : i32 to index\n          %ie = arith.index_cast %l : i32 to index\n          %xr = memref.load %x[%i0] : memref<?x{t}, 1>\n          %xi = memref.load %x[%i1] : memref<?x{t}, 1>\n          memref.store %xr, %sre[%ie] : memref<{sh2}x{t}, 3>\n          memref.store %xi, %sim[%ie] : memref<{sh2}x{t}, 3>\n        }}\n' if mode == "" else '        scf.for %l = %tid0 to %cn step %bd : i32 {{\n          %pl = arith.muli %l, %S : i32\n          %pe = arith.addi %tb0, %pl : i32\n          %a0 = arith.addi %pe, %pe : i32\n          %a1 = arith.addi %a0, %c1 : i32\n          %i0 = arith.index_cast %a0 : i32 to index\n          %i1 = arith.index_cast %a1 : i32 to index\n          %ie = arith.index_cast %l : i32 to index\n          %xr = memref.load %x[%i0] : memref<?x{t}, 1>\n          %xi = memref.load %x[%i1] : memref<?x{t}, 1>\n          memref.store %xr, %sre[%ie] : memref<{sh2}x{t}, 3>\n          memref.store %xi, %sim[%ie] : memref<{sh2}x{t}, 3>\n        }}\n'.replace("%pl = arith.muli %l, %S : i32", "%pl = arith.addi %l, %c0 : i32")
        load = load.replace("{{", "{").replace("}}", "}").replace("{t}", t).replace("{sh2}", str(sh2))
    if bs:
        pass
    elif mode:
        sb = """          %ls = arith.addi %sl, %soff_f : i32
          %ie = arith.index_cast %ls : i32 to index
          %vr = memref.load %sre[%ie] : memref<SH2xTT, 3>
          %vi = memref.load %sim[%ie] : memref<SH2xTT, 3>
"""
        if mode == "_c":
            sb += """          %te = arith.muli %bi2, %l : i32
          %t0 = arith.addi %te, %te : i32
          %t1 = arith.addi %t0, %c1 : i32
          %ti0 = arith.index_cast %t0 : i32 to index
          %ti1 = arith.index_cast %t1 : i32 to index
          %wr = memref.load %w2[%ti0] : memref<?xTT, 1>
          %wi0 = memref.load %w2[%ti1] : memref<?xTT, 1>
          %wi = arith.mulf %wi0, %sgn : TT
          %p0 = arith.mulf %vi, %wi : TT
          %n0 = arith.negf %p0 : TT
          %xr = math.fma %vr, %wr, %n0 : TT
          %p1 = arith.mulf %vi, %wr : TT
          %xi = math.fma %vr, %wi, %p1 : TT
          memref.store %xr, %y[%i0] : memref<?xTT, 1>
          memref.store %xi, %y[%i1] : memref<?xTT, 1>
"""
        else:
            sb += """          memref.store %vr, %y[%i0] : memref<?xTT, 1>
          memref.store %vi, %y[%i1] : memref<?xTT, 1>
"""
        store = tl(sb)
    else:
        store = '        scf.for %l = %tid0 to %cn step %bd : i32 {{\n          %pl = arith.muli %l, %S : i32\n          %pe = arith.addi %tb0, %pl : i32\n          %a0 = arith.addi %pe, %pe : i32\n          %a1 = arith.addi %a0, %c1 : i32\n          %i0 = arith.index_cast %a0 : i32 to index\n          %i1 = arith.index_cast %a1 : i32 to index\n          %ls = arith.addi %l, %soff_f : i32\n          %ie = arith.index_cast %ls : i32 to index\n          %xr = memref.load %sre[%ie] : memref<{sh2}x{t}, 3>\n          %xi = memref.load %sim[%ie] : memref<{sh2}x{t}, 3>\n          memref.store %xr, %y[%i0] : memref<?x{t}, 1>\n          memref.store %xi, %y[%i1] : memref<?x{t}, 1>\n        }}\n'.replace("{{", "{").replace("}}", "}").replace("{t}", t).replace("{sh2}", str(sh2))
    if rpk:
        def ldv(mem, pos, v, space):
            if space:
                return """          %{v}x = arith.index_cast {pos} : i32 to index
          %{v}r = memref.load %sre[%{v}x] : memref<SH2xTT, 3>
          %{v}i0 = memref.load %sim[%{v}x] : memref<SH2xTT, 3>
""".format(v=v, pos=pos)
            return """          %{v}p2 = arith.addi {pos}, {pos} : i32
          %{v}p3 = arith.addi %{v}p2, %c1 : i32
          %{v}p2x = arith.index_cast %{v}p2 : i32 to index
          %{v}p3x = arith.index_cast %{v}p3 : i32 to index
          %{v}r = memref.load %{mem}[%{v}p2x] : memref<?xTT, 1>
          %{v}i0 = memref.load %{mem}[%{v}p3x] : memref<?xTT, 1>
""".format(v=v, pos=pos, mem=mem)
        tbase = """        %hh = arith.addi %n, %c1 : i32
"""
        if mode == "_rp":
            store = ("""        %ch = arith.muli %C, %hh : i32
        scf.for %e = %tid0 to %ch step %bd : i32 {
          %qc = arith.divui %e, %hh : i32
          %qh = arith.muli %qc, %hh : i32
          %k = arith.subi %e, %qh : i32
          %km = arith.cmpi eq, %k, %n : i32
          %ka = arith.select %km, %c0, %k : i32
          %k0 = arith.cmpi eq, %k, %c0 : i32
          %mk = arith.subi %n, %k : i32
          %kb = arith.select %k0, %c0, %mk : i32
          %qn = arith.muli %qc, %n : i32
          %qs = arith.addi %qn, %soff_f : i32
          %sa = arith.addi %qs, %ka : i32
          %sb = arith.addi %qs, %kb : i32
""" + ldv("", "%sa", "a", True) + ldv("", "%sb", "b", True) + ldv("w2", "%k", "w", False) + """          %half = arith.constant 0.5 : TT
          %sr = arith.addf %ar, %br : TT
          %si = arith.subf %ai0, %bi0 : TT
          %dr = arith.subf %br, %ar : TT
          %di = arith.addf %ai0, %bi0 : TT
          %er = arith.mulf %sr, %half : TT
          %ei = arith.mulf %si, %half : TT
          %or = arith.mulf %di, %half : TT
          %oi = arith.mulf %dr, %half : TT
          %t0 = arith.mulf %wr, %or : TT
          %t1 = arith.mulf %wi0, %oi : TT
          %t2 = arith.subf %t0, %t1 : TT
          %xr = arith.addf %er, %t2 : TT
          %t3 = arith.mulf %wr, %oi : TT
          %t4 = arith.mulf %wi0, %or : TT
          %t5 = arith.addf %t3, %t4 : TT
          %xi = arith.addf %ei, %t5 : TT
          %row = arith.addi %tbC, %qc : i32
          %rh = arith.muli %row, %hh : i32
          %g = arith.addi %rh, %k : i32
          %d0 = arith.addi %g, %g : i32
          %d1 = arith.addi %d0, %c1 : i32
          %d0x = arith.index_cast %d0 : i32 to index
          %d1x = arith.index_cast %d1 : i32 to index
          memref.store %xr, %y[%d0x] : memref<?xTT, 1>
          memref.store %xi, %y[%d1x] : memref<?xTT, 1>
        }
""").replace("SH2", str(sh2)).replace("TT", t)
            tbase += """        %tb0 = arith.muli %tbC, %n : i32
"""
        else:
            load = ("""        scf.for %l = %tid0 to %cn step %bd : i32 {
          %qc = arith.divui %l, %n : i32
          %qn = arith.muli %qc, %n : i32
          %k = arith.subi %l, %qn : i32
          %k0 = arith.cmpi eq, %k, %c0 : i32
          %mk = arith.subi %n, %k : i32
          %row = arith.addi %tbC, %qc : i32
          %base = arith.muli %row, %hh : i32
          %ao = arith.addi %base, %k : i32
          %bo = arith.addi %base, %mk : i32
""" + ldv("x", "%ao", "a", False) + ldv("x", "%bo", "b", False) + ldv("w2", "%k", "w", False) + """          %zero = arith.constant 0.0 : TT
          %ai = arith.select %k0, %zero, %ai0 : TT
          %bi = arith.select %k0, %zero, %bi0 : TT
          %pr = arith.addf %ar, %br : TT
          %pi = arith.subf %ai, %bi : TT
          %dr = arith.subf %ar, %br : TT
          %di = arith.addf %ai, %bi : TT
          %t0 = arith.mulf %dr, %wr : TT
          %t1 = arith.mulf %di, %wi0 : TT
          %qr = arith.addf %t0, %t1 : TT
          %t2 = arith.mulf %di, %wr : TT
          %t3 = arith.mulf %dr, %wi0 : TT
          %qi = arith.subf %t2, %t3 : TT
          %zr = arith.subf %pr, %qi : TT
          %zi = arith.addf %pi, %qr : TT
          %ie = arith.index_cast %l : i32 to index
          memref.store %zr, %sre[%ie] : memref<SH2xTT, 3>
          memref.store %zi, %sim[%ie] : memref<SH2xTT, 3>
        }
""").replace("SH2", str(sh2)).replace("TT", t)
    k = """    gpu.func @{p}fft_smix{suf}{mode}(%total: i32, %n: i32, %npass: i32, %rad: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %w: memref<?x{t}, 1>, %sgn: {t}, %C: i32, %S: i32, %D: i32{w2arg}) workgroup(%sre: memref<{sh2}x{t}, 3>, %sim: memref<{sh2}x{t}, 3>) kernel {{
      %bidx = gpu.block_id x
      %gdx = gpu.grid_dim x
      %tidx = gpu.thread_id x
      %bdx = gpu.block_dim x
      %bid = arith.index_cast %bidx : index to i32
      %gd = arith.index_cast %gdx : index to i32
      %tid0 = arith.index_cast %tidx : index to i32
      %bd = arith.index_cast %bdx : index to i32
{consts}      %c31 = arith.constant 31 : i32
      %csh = arith.constant {sh} : i32
      %nsgn = arith.negf %sgn : {t}
      %rt = arith.constant 0.70710678118654752440 : {t}
      %nrt = arith.constant -0.70710678118654752440 : {t}
      %cn = arith.muli %C, %n : i32
      %nt0 = arith.divui %total, %n : i32
      %nt = arith.divui %nt0, %C : i32
      scf.for %tile = %bid to %nt step %gd : i32 {{
        %tbC = arith.muli %tile, %C : i32
{tbase}{load}        gpu.barrier
        %nsf, %soff_f = scf.for %ps = %c0 to %npass step %c1 iter_args(%ns = %c1, %soff = %c0) -> (i32, i32) : i32 {{
          %sh5 = arith.muli %ps, %c5 : i32
          %rs = arith.shrui %rad, %sh5 : i32
          %r = arith.andi %rs, %c31 : i32
          %doff = arith.subi %csh, %soff : i32
          %npt = arith.divui %n, %r : i32
          %nsr0 = arith.muli %ns, %r : i32
          %m = arith.divui %n, %nsr0 : i32
          %ri = arith.index_cast %r : i32 to index
          %cnpt = arith.muli %npt, %C : i32
          scf.for %u = %tid0 to %cnpt step %bd : i32 {{
            %cc = arith.divui %u, %npt : i32
            %ccn = arith.muli %cc, %npt : i32
            %uu = arith.subi %u, %ccn : i32
            %cofs = arith.muli %cc, %n : i32
            %k = arith.remui %uu, %ns : i32
            %blk = arith.divui %uu, %ns : i32
            %ob = arith.muli %blk, %nsr0 : i32
            scf.index_switch %ri
{cases}
            default {{
              scf.yield
            }}
          }}
          gpu.barrier
          %nsr = arith.muli %ns, %r : i32
          scf.yield %nsr, %doff : i32, i32
        }}
{store}        gpu.barrier
      }}
      gpu.return
    }}
""".format(p=p, t=t, sh=sh, sh2=2 * sh, suf=suf, mode=mode, w2arg=w2arg, tbase=tbase, load=load, store=store, cases="\n".join(cases),
           consts="".join("      %%c%d = arith.constant %d : i32\n" % (q, q) for q in range(0, 9)))
    if bs:
        # the inverse passes: the forward pass loop again from where it ended, the signs swapped
        a = k.index("        %nsf, %soff_f = scf.for")
        tail = "          scf.yield %nsr, %doff : i32, i32\n        }\n"
        e = k.index(tail, a) + len(tail)
        inv = k[a:e].replace("%nsf, %soff_f = ", "%nsf2, %soff_f2 = ").replace(
            "iter_args(%ns = %c1, %soff = %c0)", "iter_args(%ns = %c1, %soff = %soff_f)")
        inv = inv.replace("%nsgn", "%@N").replace("%sgn", "%nsgn").replace("%@N", "%sgn")
        k = k[:e] + bmul + inv + k[e:]
    return k


def bluestein(p, t):
    """Bluestein's algorithm for a contiguous axis of length n (src/fft.rs), with c[j] = exp(-i pi j^2 / n) (its
    conjugate when sgn = -1) and a power-of-two M >= 2 n - 1:
    * {p}fft_bs_pre: y[b M + j] = x[b n + j] c[j] for j < n, 0 up to M (total = rows M);
    * {p}fft_bs_mul: y[g] *= B[g % M] (the kernel's spectrum, divided by M);
    * {p}fft_bs_post: y[b n + k] = x[b M + k] c[k] (total = rows n)."""
    def cmul(a, b, c, d, o):
        # (a + i b)(c + i d) -> o_re, o_im
        return """          %{o}q0 = arith.mulf {b}, {d} : {t}
          %{o}n0 = arith.negf %{o}q0 : {t}
          %{o}re = math.fma {a}, {c}, %{o}n0 : {t}
          %{o}q1 = arith.mulf {b}, {c} : {t}
          %{o}im = math.fma {a}, {d}, %{o}q1 : {t}
""".format(a=a, b=b, c=c, d=d, o=o, t=t)

    def ld(mem, pos, o):
        return """          %{o}a0 = arith.addi {pos}, {pos} : i32
          %{o}a1 = arith.addi %{o}a0, %c1 : i32
          %{o}i0 = arith.index_cast %{o}a0 : i32 to index
          %{o}i1 = arith.index_cast %{o}a1 : i32 to index
          %{o}r = memref.load %{mem}[%{o}i0] : memref<?x{t}, 1>
          %{o}i = memref.load %{mem}[%{o}i1] : memref<?x{t}, 1>
""".format(mem=mem, pos=pos, o=o, t=t)

    def chirp(pos):
        return ld("c", pos, "c") + """          %cs = arith.mulf %ci, %sgn : {t}
""".format(t=t)

    def st(re, im, pos):
        return """          %sa0 = arith.addi {pos}, {pos} : i32
          %sa1 = arith.addi %sa0, %c1 : i32
          %si0 = arith.index_cast %sa0 : i32 to index
          %si1 = arith.index_cast %sa1 : i32 to index
          memref.store {re}, %y[%si0] : memref<?x{t}, 1>
          memref.store {im}, %y[%si1] : memref<?x{t}, 1>
""".format(re=re, im=im, pos=pos, t=t)

    head = gid() + """      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %zf = arith.constant 0.0 : {t}
""".format(t=t)
    pre = """    gpu.func @{p}fft_bs_pre(%total: i32, %n: i32, %M: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %c: memref<?x{t}, 1>, %sgn: {t}) kernel {{
{head}      scf.for %g = %i to %total step %stride : i32 {{
        %b = arith.divui %g, %M : i32
        %j = arith.remui %g, %M : i32
        %in = arith.cmpi ult, %j, %n : i32
        %vr, %vi = scf.if %in -> ({t}, {t}) {{
          %bn = arith.muli %b, %n : i32
          %px = arith.addi %bn, %j : i32
{lx}{lc}{mul}          scf.yield %vre, %vim : {t}, {t}
        }} else {{
          scf.yield %zf, %zf : {t}, {t}
        }}
{st}      }}
      gpu.return
    }}
""".format(p=p, t=t, head=head, lx=ld("x", "%px", "x"), lc=chirp("%j"), mul=cmul("%xr", "%xi", "%cr", "%cs", "v"),
           st=st("%vr", "%vi", "%g").replace("          ", "        "))
    mul = """    gpu.func @{p}fft_bs_mul(%total: i32, %M: i32, %y: memref<?x{t}, 1>, %B: memref<?x{t}, 1>) kernel {{
{head}      scf.for %g = %i to %total step %stride : i32 {{
        %j = arith.remui %g, %M : i32
{ly}{lb}{mul}{st}      }}
      gpu.return
    }}
""".format(p=p, t=t, head=head, ly=ld("y", "%g", "y"), lb=ld("B", "%j", "w"), mul=cmul("%yr", "%yi", "%wr", "%wi", "v"),
           st=st("%vre", "%vim", "%g"))
    post = """    gpu.func @{p}fft_bs_post(%total: i32, %n: i32, %M: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %c: memref<?x{t}, 1>, %sgn: {t}) kernel {{
{head}      scf.for %g = %i to %total step %stride : i32 {{
        %b = arith.divui %g, %n : i32
        %k = arith.remui %g, %n : i32
        %bm = arith.muli %b, %M : i32
        %px = arith.addi %bm, %k : i32
{lx}{lc}{mul}{st}      }}
      gpu.return
    }}
""".format(p=p, t=t, head=head, lx=ld("x", "%px", "x"), lc=chirp("%k"), mul=cmul("%xr", "%xi", "%cr", "%cs", "v"),
           st=st("%vre", "%vim", "%g"))
    return pre + mul + post


def coords():
    """(b, i0, i1, i2) of contiguous element g of a batch of n0 x n1 x n2 arrays"""
    return """        %b = arith.divui %g, %vol : i32
        %rr = arith.remui %g, %vol : i32
        %i2 = arith.remui %rr, %n2 : i32
        %r12 = arith.divui %rr, %n2 : i32
        %i1 = arith.remui %r12, %n1 : i32
        %i0 = arith.divui %r12, %n1 : i32
"""


def offset(name, i0, i1, i2):
    """%name = b * dist + ((i0 * e1 + i1) * e2 + i2) * str (in elements)"""
    return """        %{n}_a = arith.muli {i0}, %e1 : i32
        %{n}_b = arith.addi %{n}_a, {i1} : i32
        %{n}_c = arith.muli %{n}_b, %e2 : i32
        %{n}_d = arith.addi %{n}_c, {i2} : i32
        %{n}_e = arith.muli %{n}_d, %str : i32
        %{n}_f = arith.muli %b, %dist : i32
        %{n} = arith.addi %{n}_e, %{n}_f : i32
""".format(n=name, i0=i0, i1=i1, i2=i2)


def gather(p, t):
    return """    gpu.func @{p}fft_gather(%total: i32, %n0: i32, %n1: i32, %n2: i32, %x: memref<?x{t}, 1>, %str: i32, %dist: i32, %e1: i32, %e2: i32, %mode: i32, %y: memref<?x{t}, 1>) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %zero = arith.constant 0.0 : {t}
      %n12 = arith.muli %n1, %n2 : i32
      %vol = arith.muli %n0, %n12 : i32
      %isreal = arith.cmpi eq, %mode, %c1 : i32
      %ishalf = arith.cmpi eq, %mode, %c2 : i32
      %h0 = arith.divui %n2, %c2 : i32
      %h = arith.addi %h0, %c1 : i32
      scf.for %g = %i to %total step %stride : i32 {{
{coords}        %hi = arith.cmpi uge, %i2, %h : i32
        %mirror = arith.andi %ishalf, %hi : i1
        %m0a = arith.subi %n0, %i0 : i32
        %m0 = arith.remui %m0a, %n0 : i32
        %m1a = arith.subi %n1, %i1 : i32
        %m1 = arith.remui %m1a, %n1 : i32
        %m2 = arith.subi %n2, %i2 : i32
        %j0 = arith.select %mirror, %m0, %i0 : i32
        %j1 = arith.select %mirror, %m1, %i1 : i32
        %j2 = arith.select %mirror, %m2, %i2 : i32
{off}        %v:2 = scf.if %isreal -> ({t}, {t}) {{
          %ox = arith.index_cast %src : i32 to index
          %vr = memref.load %x[%ox] : memref<?x{t}, 1>
          scf.yield %vr, %zero : {t}, {t}
        }} else {{
          %s0 = arith.addi %src, %src : i32
          %s1 = arith.addi %s0, %c1 : i32
          %s0x = arith.index_cast %s0 : i32 to index
          %s1x = arith.index_cast %s1 : i32 to index
          %vr = memref.load %x[%s0x] : memref<?x{t}, 1>
          %vi0 = memref.load %x[%s1x] : memref<?x{t}, 1>
          %vin = arith.negf %vi0 : {t}
          %vi = arith.select %mirror, %vin, %vi0 : {t}
          scf.yield %vr, %vi : {t}, {t}
        }}
        %d0 = arith.addi %g, %g : i32
        %d1 = arith.addi %d0, %c1 : i32
        %d0x = arith.index_cast %d0 : i32 to index
        %d1x = arith.index_cast %d1 : i32 to index
        memref.store %v#0, %y[%d0x] : memref<?x{t}, 1>
        memref.store %v#1, %y[%d1x] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), coords=coords(), off=offset("src", "%j0", "%j1", "%j2"))


def scatter(p, t):
    return """    gpu.func @{p}fft_scatter(%total: i32, %n0: i32, %n1: i32, %n2: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %str: i32, %dist: i32, %e1: i32, %e2: i32, %mode: i32) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %n12 = arith.muli %n1, %n2 : i32
      %vol = arith.muli %n0, %n12 : i32
      %isreal = arith.cmpi eq, %mode, %c1 : i32
      %ishalf = arith.cmpi eq, %mode, %c2 : i32
      %h0 = arith.divui %n2, %c2 : i32
      %h = arith.addi %h0, %c1 : i32
      scf.for %g = %i to %total step %stride : i32 {{
{coords}        %hi = arith.cmpi uge, %i2, %h : i32
        %skip = arith.andi %ishalf, %hi : i1
        %keep = arith.xori %skip, %true : i1
        scf.if %keep {{
{off}          %s0 = arith.addi %g, %g : i32
          %s1 = arith.addi %s0, %c1 : i32
          %s0x = arith.index_cast %s0 : i32 to index
          %s1x = arith.index_cast %s1 : i32 to index
          %vr = memref.load %x[%s0x] : memref<?x{t}, 1>
          scf.if %isreal {{
            %ox = arith.index_cast %dst : i32 to index
            memref.store %vr, %y[%ox] : memref<?x{t}, 1>
          }} else {{
            %vi = memref.load %x[%s1x] : memref<?x{t}, 1>
            %d0 = arith.addi %dst, %dst : i32
            %d1 = arith.addi %d0, %c1 : i32
            %d0x = arith.index_cast %d0 : i32 to index
            %d1x = arith.index_cast %d1 : i32 to index
            memref.store %vr, %y[%d0x] : memref<?x{t}, 1>
            memref.store %vi, %y[%d1x] : memref<?x{t}, 1>
          }}
        }}
      }}
      gpu.return
    }}
""".format(p=p, t=t, gid=gid(), coords=coords(), off=offset("dst", "%i0", "%i1", "%i2").replace("        %", "          %")).replace(
        "      %c2 = arith.constant 2 : i32\n", "      %c2 = arith.constant 2 : i32\n      %true = arith.constant true\n", 1)


def rpack(p, t):
    """{p}fft_rpost / {p}fft_rpre: an even n = 2 m point real transform as an m-point complex one over the pairs
    z[j] = x[2 j] + i x[2 j + 1]. rpost (R2C): rows of Z (m points, contiguous) -> rows of the half spectrum (m + 1),
    X[k] = E + w^k O with E = (Z[k] + conj Z[m - k]) / 2, O = (Z[k] - conj Z[m - k]) / 2i, w = exp(-2 pi i / n) (the
    n-point table). rpre (C2R): rows of the half spectrum -> rows of Z for the inverse m-point transform,
    Z[k] = (X[k] + conj X[m - k]) + i (X[k] - conj X[m - k]) conj(w^k), the imaginary parts of X[0] and X[m]
    ignored. total = rows (m + 1) for rpost, rows m for rpre."""
    ld = """        %{v}2 = arith.addi %{v}o, %{v}o : i32
        %{v}3 = arith.addi %{v}2, %c1 : i32
        %{v}2x = arith.index_cast %{v}2 : i32 to index
        %{v}3x = arith.index_cast %{v}3 : i32 to index
        %{v}r = memref.load %{src}[%{v}2x] : memref<?x{t}, 1>
        %{v}i0 = memref.load %{src}[%{v}3x] : memref<?x{t}, 1>
"""
    head = """    gpu.func @{p}fft_{name}(%total: i32, %m: i32, %x: memref<?x{t}, 1>, %y: memref<?x{t}, 1>, %w: memref<?x{t}, 1>) kernel {{
{gid}      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %half = arith.constant 0.5 : {t}
      %zero = arith.constant 0.0 : {t}
      %h = arith.addi %m, %c1 : i32
      scf.for %g = %i to %total step %stride : i32 {{
"""
    post = head.format(p=p, t=t, name="rpost", gid=gid()) + """        %row = arith.divui %g, %h : i32
        %rh = arith.muli %row, %h : i32
        %k = arith.subi %g, %rh : i32
        %base = arith.muli %row, %m : i32
        %km = arith.cmpi eq, %k, %m : i32
        %ka = arith.select %km, %c0, %k : i32
        %k0 = arith.cmpi eq, %k, %c0 : i32
        %mk = arith.subi %m, %k : i32
        %kb = arith.select %k0, %c0, %mk : i32
        %ao = arith.addi %base, %ka : i32
        %bo = arith.addi %base, %kb : i32
""" + ld.format(v="a", src="x", t=t) + ld.format(v="b", src="x", t=t) + ld.format(v="w", src="w", t=t).replace("%wo, %wo", "%k, %k") + """        %sr = arith.addf %ar, %br : {t}
        %si = arith.subf %ai0, %bi0 : {t}
        %dr = arith.subf %br, %ar : {t}
        %di = arith.addf %ai0, %bi0 : {t}
        %er = arith.mulf %sr, %half : {t}
        %ei = arith.mulf %si, %half : {t}
        %or = arith.mulf %di, %half : {t}
        %oi = arith.mulf %dr, %half : {t}
        %t0 = arith.mulf %wr, %or : {t}
        %t1 = arith.mulf %wi0, %oi : {t}
        %t2 = arith.subf %t0, %t1 : {t}
        %xr = arith.addf %er, %t2 : {t}
        %t3 = arith.mulf %wr, %oi : {t}
        %t4 = arith.mulf %wi0, %or : {t}
        %t5 = arith.addf %t3, %t4 : {t}
        %xi = arith.addf %ei, %t5 : {t}
        %d0 = arith.addi %g, %g : i32
        %d1 = arith.addi %d0, %c1 : i32
        %d0x = arith.index_cast %d0 : i32 to index
        %d1x = arith.index_cast %d1 : i32 to index
        memref.store %xr, %y[%d0x] : memref<?x{t}, 1>
        memref.store %xi, %y[%d1x] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(t=t)
    pre = head.format(p=p, t=t, name="rpre", gid=gid()) + """        %row = arith.divui %g, %m : i32
        %rm = arith.muli %row, %m : i32
        %k = arith.subi %g, %rm : i32
        %base = arith.muli %row, %h : i32
        %k0 = arith.cmpi eq, %k, %c0 : i32
        %mk = arith.subi %m, %k : i32
        %ao = arith.addi %base, %k : i32
        %bo = arith.addi %base, %mk : i32
""" + ld.format(v="a", src="x", t=t) + ld.format(v="b", src="x", t=t) + ld.format(v="w", src="w", t=t).replace("%wo, %wo", "%k, %k") + """        %ai = arith.select %k0, %zero, %ai0 : {t}
        %bi = arith.select %k0, %zero, %bi0 : {t}
        %pr = arith.addf %ar, %br : {t}
        %pi = arith.subf %ai, %bi : {t}
        %dr = arith.subf %ar, %br : {t}
        %di = arith.addf %ai, %bi : {t}
        %t0 = arith.mulf %dr, %wr : {t}
        %t1 = arith.mulf %di, %wi0 : {t}
        %qr = arith.addf %t0, %t1 : {t}
        %t2 = arith.mulf %di, %wr : {t}
        %t3 = arith.mulf %dr, %wi0 : {t}
        %qi = arith.subf %t2, %t3 : {t}
        %zr = arith.subf %pr, %qi : {t}
        %zi = arith.addf %pi, %qr : {t}
        %d0 = arith.addi %g, %g : i32
        %d1 = arith.addi %d0, %c1 : i32
        %d0x = arith.index_cast %d0 : i32 to index
        %d1x = arith.index_cast %d1 : i32 to index
        memref.store %zr, %y[%d0x] : memref<?x{t}, 1>
        memref.store %zi, %y[%d1x] : memref<?x{t}, 1>
      }}
      gpu.return
    }}
""".format(t=t)
    return post + pre


# f64: math.fma as mulf + addf (each a soft-float operation; the fma's 106-bit product and variable addend cost
# more than the two)
FMA64 = re.compile(r"^( *)(%[\w.]+) = math.fma (%[\w.#]+), (%[\w.#]+), (%[\w.#]+) : f64$", re.M)



# f64 products with the direction %sgn = +-1 (or %nsgn = -%sgn): the operand's sign bit XORed with %sgn's, exact,
# instead of a soft-float multiply
SGN64 = re.compile(r"^( *)(%[\w.]+) = arith.mulf (?:(%n?sgn), (%[\w.#]+)|(%[\w.#]+), (%n?sgn)) : f64$", re.M)


def sgn_xor(f):
    if "%sgn: f64" not in f.split("\n", 1)[0] or not SGN64.search(f):
        return f
    head, body = f.split("\n", 1)

    def rep(m):
        ind, x = m.group(1), m.group(2)
        s, y = (m.group(3), m.group(4)) if m.group(3) else (m.group(6), m.group(5))
        return ("{i}{x}_b = arith.bitcast {y} : f64 to i64\n{i}{x}_s = arith.xori {x}_b, {s}m : i64\n"
                "{i}{x} = arith.bitcast {x}_s : i64 to f64").format(i=ind, x=x, y=y, s=s)
    return head + """
      %sgnb = arith.bitcast %sgn : f64 to i64
      %sgnmin = arith.constant -9223372036854775808 : i64
      %sgnm = arith.andi %sgnb, %sgnmin : i64
      %nsgnm = arith.xori %sgnm, %sgnmin : i64
""" + SGN64.sub(rep, body)


def main():
    out = [hdr()]
    for p, t in TYPES.items():
        for f in (stage, dftp, gather, scatter, rpack):
            out.append(f(p, t))
        for r in BFLY:
            out.append(bfly(p, t, r))
        for sh in (SMALL[t], MED):
            for var in ("", "_c", "_t", "_r", "_i"):
                for K in (1, 2):
                    out.append(small(p, t, var, K, sh=sh))
            for K in (1, 2):
                out.append(small(p, t, "_c", K, gs=True, sh=sh))
            out.append(small(p, t, "", 1, True, sh=sh))
            out.append(small2(p, t, sh=sh))
            out.append(small(p, t, "_r", 1, True, sh=sh))
            out.append(small(p, t, "_i", 1, True, sh=sh))
            for var in ("_bf", "_bi", "_cbf", "_tbm", "_tbi"):
                for K in (1, 2):
                    out.append(small(p, t, var, K, sh=sh))
                if var in ("_bf", "_bi"):
                    out.append(small(p, t, var, 1, True, sh=sh))
        out.append(smix(p, t))
        # radices up to 5 only: fewer registers (the radix-7 / 8 cases set the full kernel's)
        out.append(smix(p, t, (2, 3, 4, 5), "5"))
        # C adjacent columns of a strided axis a workgroup (tile load and store of mode _c / _t, no twiddle)
        out.append(smix(p, t, mode="_s"))
        out.append(smix(p, t, (2, 3, 4, 5), "5", "_s"))
        # real transforms over the pairs with fft_rpost / fft_rpre fused
        for mode in ("_rp", "_rq"):
            out.append(smix(p, t, mode=mode))
            out.append(smix(p, t, (2, 3, 4, 5), "5", mode))
        # Bluestein's convolution in one launch (M within the buffer)
        out.append(smix(p, t, mode="_bs"))
        out.append(smix(p, t, (2, 3, 4, 5), "5", "_bs"))
        # the halves of a long mixed-radix axis (single precision only: src/fft.rs make_axis)
        for mode in ("_c", "_t") if p == "s" else ():
            out.append(smix(p, t, mode=mode))
            out.append(smix(p, t, (2, 3, 4, 5), "5", mode))
        out.append(bluestein(p, t))
    out.append(ftr())
    src = "".join(out)
    if os.environ.get("ZLUDA_FFT_GEN_F64_FMA") != "1":
        src = FMA64.sub(r"\1\2_fm = arith.mulf \3, \4 : f64\n\1\2 = arith.addf \2_fm, \5 : f64", src)
    if os.environ.get("ZLUDA_FFT_GEN_F64_SGN_MUL") != "1":
        src = "    gpu.func @".join(sgn_xor(f) for f in src.split("    gpu.func @"))
    print(src)


main()
