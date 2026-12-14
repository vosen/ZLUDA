#!/usr/bin/env python3
"""Generates kernels.mlir: the device code of ZLUDA's cuRAND for Apple GPUs, in MLIR's GPU dialect.

Compiled like cuBLAS's kernels (blas/build.sh): the LLVM fork's MLIR, GPU -> AIR -> an AGX object, see
rand/build.sh and build.rs.

Every pseudo-random generator is Philox4x32-10 (Salmon, Moraes, Dror, Shaw, "Parallel random numbers: as easy as
1, 2, 3", SC 2011): block b of the stream is the 10-round bijection of the counter (b lo, b hi, 0, 0) under the key
(seed lo, seed hi), four 32-bit words. Value v of the stream is word v % 4 of block v / 4 (u32 and f32 outputs) or
the pair of words 2 (v % 2), 2 (v % 2) + 1 of block v / 2 (f64 outputs: 53 bits). The generator's offset (cuRAND's
curandSetGeneratorOffset, advanced by each call) is the first value; one thread per block, writing the block's
values in [start, start + n).

* rand_u32: the words (curandGenerate)
* rand_f32_{u,n,ln} / rand_f64_{u,n,ln}: one kernel per mode (uniform pays for no transcendentals): uniform in (0, 1] (cuRAND's range), 1 normal (Box-Muller on the block's pairs of
  uniforms, mean + stddev z), 2 log-normal (exp of the normal)

  gen_kernels.py > kernels.mlir   (build.sh runs it)
"""

import math

M0, M1, W0, W1 = 0xD2511F53, 0xCD9E8D57, 0x9E3779B9, 0xBB67AE85


def s32(v):
    """an i32 literal of a 32-bit pattern"""
    return v - (1 << 32) if v >= 1 << 31 else v


def hdr():
    return "module attributes {gpu.container_module} {\n  gpu.module @zluda_rand [#air.target<chip = \"agx-g14c\">] {\n"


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


def philox(ind):
    """%x0..%x3 = Philox4x32-10 of counter (%blo, %bhi, 0, 0) and key (%k0, %k1)"""
    w = []
    w.append("{ind}%r0_c0 = arith.addi %blo, %c0 : i32".format(ind=ind))
    w.append("{ind}%r0_c1 = arith.addi %bhi, %c0 : i32".format(ind=ind))
    w.append("{ind}%r0_c2 = arith.addi %c0, %c0 : i32".format(ind=ind))
    w.append("{ind}%r0_c3 = arith.addi %c0, %c0 : i32".format(ind=ind))
    w.append("{ind}%r0_k0 = arith.addi %k0, %c0 : i32".format(ind=ind))
    w.append("{ind}%r0_k1 = arith.addi %k1, %c0 : i32".format(ind=ind))
    for r in range(10):
        a, b = "r%d" % r, "r%d" % (r + 1)
        w.append("{ind}%{b}_l0, %{b}_h0 = arith.mului_extended %{a}_c0, %cm0 : i32".format(ind=ind, a=a, b=b))
        w.append("{ind}%{b}_l1, %{b}_h1 = arith.mului_extended %{a}_c2, %cm1 : i32".format(ind=ind, a=a, b=b))
        w.append("{ind}%{b}_t0 = arith.xori %{b}_h1, %{a}_c1 : i32".format(ind=ind, a=a, b=b))
        w.append("{ind}%{b}_c0 = arith.xori %{b}_t0, %{a}_k0 : i32".format(ind=ind, a=a, b=b))
        w.append("{ind}%{b}_c1 = arith.addi %{b}_l1, %c0 : i32".format(ind=ind, b=b))
        w.append("{ind}%{b}_t2 = arith.xori %{b}_h0, %{a}_c3 : i32".format(ind=ind, a=a, b=b))
        w.append("{ind}%{b}_c2 = arith.xori %{b}_t2, %{a}_k1 : i32".format(ind=ind, a=a, b=b))
        w.append("{ind}%{b}_c3 = arith.addi %{b}_l0, %c0 : i32".format(ind=ind, b=b))
        w.append("{ind}%{b}_k0 = arith.addi %{a}_k0, %cw0 : i32".format(ind=ind, a=a, b=b))
        w.append("{ind}%{b}_k1 = arith.addi %{a}_k1, %cw1 : i32".format(ind=ind, a=a, b=b))
    for k in range(4):
        w.append("{ind}%x{k} = arith.addi %r10_c{k}, %c0 : i32".format(ind=ind, k=k))
    return "\n".join(w) + "\n"


def consts():
    return """      %c0 = arith.constant 0 : i32
      %c1 = arith.constant 1 : i32
      %c2 = arith.constant 2 : i32
      %c4 = arith.constant 4 : i32
      %cm0 = arith.constant {m0} : i32
      %cm1 = arith.constant {m1} : i32
      %cw0 = arith.constant {w0} : i32
      %cw1 = arith.constant {w1} : i32
""".format(m0=s32(M0), m1=s32(M1), w0=s32(W0), w1=s32(W1))


def block_loop(per, body):
    """one thread per Philox block covering values [start, start + n) (start = (shi, slo) as 64 bits), per values a block"""
    return """      %s64lo = arith.extui %slo : i32 to i64
      %s64hi0 = arith.extui %shi : i32 to i64
      %c32 = arith.constant 32 : i64
      %s64hi = arith.shli %s64hi0, %c32 : i64
      %s64 = arith.ori %s64hi, %s64lo : i64
      %per64 = arith.constant {per} : i64
      %n64 = arith.extui %n : i32 to i64
      %bfirst = arith.divui %s64, %per64 : i64
      %e64 = arith.addi %s64, %n64 : i64
      %e1 = arith.addi %e64, %per64 : i64
      %one64 = arith.constant 1 : i64
      %e2 = arith.subi %e1, %one64 : i64
      %bend = arith.divui %e2, %per64 : i64
      %nb64 = arith.subi %bend, %bfirst : i64
      %nb = arith.trunci %nb64 : i64 to i32
      scf.for %q = %i to %nb step %stride : i32 {{
        %q64 = arith.extui %q : i32 to i64
        %b64 = arith.addi %bfirst, %q64 : i64
        %blo = arith.trunci %b64 : i64 to i32
        %bhs = arith.shrui %b64, %c32 : i64
        %bhi = arith.trunci %bhs : i64 to i32
        %v0 = arith.muli %b64, %per64 : i64
{body}      }}
""".format(per=per, body=body)


def store(t, mem, vals, per, ind="        "):
    """stores vals[j] (j < per) at out[v0 + j - start] for v0 + j in [start, start + n)"""
    w = []
    for j, v in enumerate(vals):
        w.append("""{ind}%vj{j} = arith.addi %v0, %cj{j} : i64
{ind}%in{j}a = arith.cmpi uge, %vj{j}, %s64 : i64
{ind}%in{j}b = arith.cmpi ult, %vj{j}, %e64 : i64
{ind}%in{j} = arith.andi %in{j}a, %in{j}b : i1
{ind}scf.if %in{j} {{
{ind}  %o{j}64 = arith.subi %vj{j}, %s64 : i64
{ind}  %o{j} = arith.index_cast %o{j}64 : i64 to index
{ind}  memref.store {v}, %{mem}[%o{j}] : memref<?x{t}, 1>
{ind}}}""".format(ind=ind, j=j, v=v, mem=mem, t=t))
    cj = "".join("{ind}%cj{j} = arith.constant {j} : i64\n".format(ind=ind, j=j) for j in range(per))
    return cj + "\n".join(w) + "\n"


def rand_u32():
    body = philox("        ") + store("i32", "out", ["%x0", "%x1", "%x2", "%x3"], 4)
    return """    gpu.func @rand_u32(%n: i32, %slo: i32, %shi: i32, %k0: i32, %k1: i32, %out: memref<?xi32, 1>) kernel {{
{gid}{consts}{loop}      gpu.return
    }}
""".format(gid=gid(), consts=consts(), loop=block_loop(4, body))


def uniform32(x, name):
    """(x + 1) 2^-32 in (0, 1]: x's top 24 bits, so that the f32 is exact, + 2^-24"""
    return """        %{n}_s = arith.shrui %{x}, %c8 : i32
        %{n}_f = arith.uitofp %{n}_s : i32 to f32
        %{n}_m = arith.mulf %{n}_f, %p24 : f32
        %{n} = arith.addf %{n}_m, %p24 : f32
""".format(n=name, x=x)


def uniform64(hi, lo, name):
    """53 bits s of (hi, lo) as the double (s + 1) 2^-53 in (0, 1], exact: its bits from s + 1's leading zeros
    (integer operations instead of the soft-float i64 -> f64 conversion, multiply and add)"""
    return """        %{n}_h = arith.extui %{hi} : i32 to i64
        %{n}_l = arith.extui %{lo} : i32 to i64
        %{n}_hs = arith.shli %{n}_h, %c32 : i64
        %{n}_w = arith.ori %{n}_hs, %{n}_l : i64
        %{n}_s = arith.shrui %{n}_w, %c11 : i64
        %{n}_1 = arith.constant 1 : i64
        %{n}_mi = arith.addi %{n}_s, %{n}_1 : i64
        %{n}_lz = math.ctlz %{n}_mi : i64
        %{n}_63 = arith.constant 63 : i64
        %{n}_e = arith.subi %{n}_63, %{n}_lz : i64
        %{n}_52 = arith.constant 52 : i64
        %{n}_sh0 = arith.subi %{n}_52, %{n}_e : i64
        %{n}_z = arith.constant 0 : i64
        %{n}_neg = arith.cmpi slt, %{n}_sh0, %{n}_z : i64
        %{n}_sh = arith.select %{n}_neg, %{n}_z, %{n}_sh0 : i64
        %{n}_ms = arith.shli %{n}_mi, %{n}_sh : i64
        %{n}_mk = arith.constant 4503599627370495 : i64
        %{n}_mm = arith.andi %{n}_ms, %{n}_mk : i64
        %{n}_ma = arith.select %{n}_neg, %{n}_z, %{n}_mm : i64
        %{n}_970 = arith.constant 970 : i64
        %{n}_be = arith.addi %{n}_e, %{n}_970 : i64
        %{n}_bs = arith.shli %{n}_be, %{n}_52 : i64
        %{n}_bits = arith.ori %{n}_bs, %{n}_ma : i64
        %{n} = arith.bitcast %{n}_bits : i64 to f64
""".format(n=name, hi=hi, lo=lo)


def box_muller(t, u, v, a, b):
    """%a, %b = two normals of uniforms %u (in (0, 1]) and %v"""
    return """        %{a}_l = math.log %{u} : {t}
        %{a}_l2 = arith.mulf %{a}_l, %m2 : {t}
        %{a}_r = math.sqrt %{a}_l2 : {t}
        %{a}_t = arith.mulf %{v}, %tau : {t}
        %{a}_c = math.cos %{a}_t : {t}
        %{a}_s = math.sin %{a}_t : {t}
        %{a}_z = arith.mulf %{a}_r, %{a}_c : {t}
        %{b}_z = arith.mulf %{a}_r, %{a}_s : {t}
""".format(t=t, u=u, v=v, a=a, b=b)


def log64t(x, o):
    """%o = log(%x) for a normal positive f64 through the host's 16384-entry table %ltab (src/rand.rs log_table: 1 / c
    and -log(1 / c) at the centre c of each 2^-14 slice of z in [0.6875, 1.375)): x = 2^k z, r = z / c - 1
    (|r| < 2^-15), log x = k ln2 + log c + log1p(r) to r^3 (truncation < 3e-19): no division (math.log's general
    expansion was ~200 of the f64 normal's 747 us; 128 entries to r^6 -> 16384 to r^3: 446.4 -> 336.5 us; k ln2 from %ltab[65600 + k], k in [-64, 63], as
    the conversion and product rounded: 336.5 -> 317.5 us)"""
    w = ["""        %{o}_ix = arith.bitcast {x} : f64 to i64
        %{o}_off = arith.constant 4604367669032910848 : i64
        %{o}_tmp = arith.subi %{o}_ix, %{o}_off : i64
        %{o}_c45 = arith.constant 38 : i64
        %{o}_ti = arith.shrui %{o}_tmp, %{o}_c45 : i64
        %{o}_c127 = arith.constant 16383 : i64
        %{o}_i = arith.andi %{o}_ti, %{o}_c127 : i64
        %{o}_c52 = arith.constant 52 : i64
        %{o}_k = arith.shrsi %{o}_tmp, %{o}_c52 : i64
        %{o}_em = arith.constant -4503599627370496 : i64
        %{o}_te = arith.andi %{o}_tmp, %{o}_em : i64
        %{o}_iz = arith.subi %{o}_ix, %{o}_te : i64
        %{o}_z = arith.bitcast %{o}_iz : i64 to f64
        %{o}_c1 = arith.constant 1 : i64
        %{o}_i2 = arith.shli %{o}_i, %{o}_c1 : i64
        %{o}_i2b = arith.addi %{o}_i2, %{o}_c1 : i64
        %{o}_x0 = arith.index_cast %{o}_i2 : i64 to index
        %{o}_x1 = arith.index_cast %{o}_i2b : i64 to index
        %{o}_invc = memref.load %ltab[%{o}_x0] : memref<?xf64, 1>
        %{o}_logc = memref.load %ltab[%{o}_x1] : memref<?xf64, 1>
        %{o}_zc = arith.mulf %{o}_z, %{o}_invc : f64
        %{o}_one = arith.constant 1.0 : f64
        %{o}_r = arith.subf %{o}_zc, %{o}_one : f64
        %{o}_kb = arith.constant 65600 : i64
        %{o}_ki = arith.addi %{o}_k, %{o}_kb : i64
        %{o}_kx = arith.index_cast %{o}_ki : i64 to index
        %{o}_kl = memref.load %ltab[%{o}_kx] : memref<?xf64, 1>
        %{o}_hi = arith.addf %{o}_kl, %{o}_logc : f64
""".format(x=x, o=o)]
    coef = [1.0 / 3, -1.0 / 2]
    w.append("        %{o}_p0 = arith.constant {c:.20e} : f64\n".format(o=o, c=coef[0]))
    for k, cf in enumerate(coef[1:], 1):
        w.append("""        %{o}_pc{k} = arith.constant {c:.20e} : f64
        %{o}_pm{k} = arith.mulf %{o}_r, %{o}_p{k1} : f64
        %{o}_p{k} = arith.addf %{o}_pm{k}, %{o}_pc{k} : f64
""".format(o=o, k=k, k1=k - 1, c=cf))
    w.append("""        %{o}_r2 = arith.mulf %{o}_r, %{o}_r : f64
        %{o}_q = arith.mulf %{o}_r2, %{o}_p{last} : f64
        %{o}_lp = arith.addf %{o}_q, %{o}_r : f64
        %{o} = arith.addf %{o}_hi, %{o}_lp : f64
""".format(o=o, last=len(coef) - 1))
    return "".join(w)


def exp64t(x, o):
    """%o = exp(%x) for an f64 through the host's table %ltab[65664 + j] = 2^(j / 8192) (src/rand.rs log_table):
    n = round(x 8192 / ln2) (by adding 1.5 2^52), x = n ln2 / 8192 + r (ln2 / 8192 in two parts, the first of 29
    bits: n times it exact), |r| < 4.3e-5, exp x = 2^(n >> 13) T[n & 8191] (1 + r + r^2 / 2 + r^3 / 6) (truncation
    < 2e-19), the power of two added to the exponent field; |x| >= 700 (and NaN) math.exp's, in a branch of their own
    (math.exp's general expansion: lognormal_d 1047.9 -> 569.9 us)"""
    return """        %{o}_xb = arith.bitcast {x} : f64 to i64
        %{o}_am = arith.constant 9223372036854775807 : i64
        %{o}_ax = arith.andi %{o}_xb, %{o}_am : i64
        %{o}_lim = arith.constant 4649368480934526976 : i64
        %{o}_ok = arith.cmpi ult, %{o}_ax, %{o}_lim : i64
        %{o} = scf.if %{o}_ok -> (f64) {{
          %{o}_il = arith.constant 11818.557774962388 : f64
          %{o}_sh = arith.constant 6755399441055744.0 : f64
          %{o}_t0 = arith.mulf {x}, %{o}_il : f64
          %{o}_kd = arith.addf %{o}_t0, %{o}_sh : f64
          %{o}_kb = arith.bitcast %{o}_kd : f64 to i64
          %{o}_sb = arith.constant 4843621399236968448 : i64
          %{o}_ni = arith.subi %{o}_kb, %{o}_sb : i64
          %{o}_nd = arith.subf %{o}_kd, %{o}_sh : f64
          %{o}_l1 = arith.constant 8.461269271720084e-05 : f64
          %{o}_l2 = arith.constant 2.2224560528615066e-13 : f64
          %{o}_a1 = arith.mulf %{o}_nd, %{o}_l1 : f64
          %{o}_r0 = arith.subf {x}, %{o}_a1 : f64
          %{o}_a2 = arith.mulf %{o}_nd, %{o}_l2 : f64
          %{o}_r = arith.subf %{o}_r0, %{o}_a2 : f64
          %{o}_r2 = arith.mulf %{o}_r, %{o}_r : f64
          %{o}_c6 = arith.constant {c6!r} : f64
          %{o}_q0 = arith.mulf %{o}_r, %{o}_c6 : f64
          %{o}_q = arith.addf %{o}_q0, %halfd : f64
          %{o}_rq = arith.mulf %{o}_r2, %{o}_q : f64
          %{o}_t = arith.addf %{o}_rq, %{o}_r : f64
          %{o}_jm = arith.constant 8191 : i64
          %{o}_j = arith.andi %{o}_ni, %{o}_jm : i64
          %{o}_c13 = arith.constant 13 : i64
          %{o}_k = arith.shrsi %{o}_ni, %{o}_c13 : i64
          %{o}_tb = arith.constant 65664 : i64
          %{o}_ti = arith.addi %{o}_j, %{o}_tb : i64
          %{o}_tx = arith.index_cast %{o}_ti : i64 to index
          %{o}_T = memref.load %ltab[%{o}_tx] : memref<?xf64, 1>
          %{o}_Tt = arith.mulf %{o}_T, %{o}_t : f64
          %{o}_p = arith.addf %{o}_T, %{o}_Tt : f64
          %{o}_pb = arith.bitcast %{o}_p : f64 to i64
          %{o}_c52 = arith.constant 52 : i64
          %{o}_ks = arith.shli %{o}_k, %{o}_c52 : i64
          %{o}_rb = arith.addi %{o}_pb, %{o}_ks : i64
          %{o}_res = arith.bitcast %{o}_rb : i64 to f64
          scf.yield %{o}_res : f64
        }} else {{
          %{o}_e = math.exp {x} : f64
          scf.yield %{o}_e : f64
        }}
""".format(x=x, o=o, c6=1.0 / 6)


def box_muller64(u, vs, a, b):
    """%a, %b = two f64 normals of %u (in (0, 1]) and the uniform (vs + 1) 2^-53 (vs: its 53-bit integer m - 1): the
    angle 2 pi m 2^-53 split exactly in integers into the nearest of 16384 table angles 2 pi j / 16384 and a
    remainder b, |b| <= pi / 16384; sin / cos as sin(t_j + b) from the host's table (%ltab[32768 + 2 j]: cos, sin;
    src/rand.rs log_table) and b's short polynomials (sin b - b^3 / 6, cos 1 - b^2 / 2: < 6e-17). Was fdlibm's
    quadrant reduction and degree-13 kernels (579.3 -> 573.8 us); 256 entries with sin to b^5 and cos to b^4 ->
    2048 (518.1 -> 483.6 us) -> 16384 (446.4 us; a 256 KB table gathered at random: its cache behaviour is the
    simulator's, not measured on a machine)"""
    w = [log64t("%" + u, a + "_l"), """        %{a}_l2 = arith.mulf %{a}_l, %m2 : f64
        %{a}_r = math.sqrt %{a}_l2 : f64
        %{a}_m = arith.addi %{vs}, %one64 : i64
        %{a}_hh = arith.constant 274877906944 : i64
        %{a}_mh = arith.addi %{a}_m, %{a}_hh : i64
        %{a}_c42 = arith.constant 39 : i64
        %{a}_j = arith.shrui %{a}_mh, %{a}_c42 : i64
        %{a}_js = arith.shli %{a}_j, %{a}_c42 : i64
        %{a}_ri = arith.subi %{a}_m, %{a}_js : i64
        %{a}_c2047 = arith.constant 16383 : i64
        %{a}_jj = arith.andi %{a}_j, %{a}_c2047 : i64
        %{a}_j2 = arith.shli %{a}_jj, %one64 : i64
        %{a}_c256 = arith.constant 32768 : i64
        %{a}_tc = arith.addi %{a}_j2, %{a}_c256 : i64
        %{a}_ts = arith.addi %{a}_tc, %one64 : i64
        %{a}_tci = arith.index_cast %{a}_tc : i64 to index
        %{a}_tsi = arith.index_cast %{a}_ts : i64 to index
        %{a}_cj = memref.load %ltab[%{a}_tci] : memref<?xf64, 1>
        %{a}_sj = memref.load %ltab[%{a}_tsi] : memref<?xf64, 1>
        %{a}_rf = arith.sitofp %{a}_ri : i64 to f64
        %{a}_x = arith.mulf %{a}_rf, %pi52 : f64
        %{a}_x2 = arith.mulf %{a}_x, %{a}_x : f64
        %{a}_s3 = arith.constant {s3:.20e} : f64
        %{a}_xx2 = arith.mulf %{a}_x, %{a}_x2 : f64
        %{a}_sc = arith.mulf %{a}_xx2, %{a}_s3 : f64
        %{a}_sinb = arith.addf %{a}_sc, %{a}_x : f64
        %{a}_cc = arith.mulf %{a}_x2, %halfd : f64
        %{a}_cosb = arith.subf %oned, %{a}_cc : f64
        %{a}_p1 = arith.mulf %{a}_cj, %{a}_cosb : f64
        %{a}_p2 = arith.mulf %{a}_sj, %{a}_sinb : f64
        %{a}_c = arith.subf %{a}_p1, %{a}_p2 : f64
        %{a}_p3 = arith.mulf %{a}_sj, %{a}_cosb : f64
        %{a}_p4 = arith.mulf %{a}_cj, %{a}_sinb : f64
        %{a}_s = arith.addf %{a}_p3, %{a}_p4 : f64
        %{a}_z = arith.mulf %{a}_r, %{a}_c : f64
        %{b}_z = arith.mulf %{a}_r, %{a}_s : f64
""".format(a=a, b=b, u=u, vs=vs, s3=-1.0 / 6)]
    return "".join(w)


def dist(t, names, mode):
    """%name_o = mode 0: the uniform, 1: mean + std z, 2: exp of it (z: the normals %name_z)"""
    w = []
    for nm, un in names:
        if mode == 0:
            w.append("        %{n}_o = arith.addf %{u}, %zero : {t}\n".format(n=nm, u=un, t=t))
            continue
        if t == "f64" and mode == 1:
            # mul + add, as the host's mean + sd z (a soft-float fma with a variable addend: 573.8 -> 549.2 us); the
            # kernel's %mode 3 (src/rand.rs: mean +0, sd 1) a uniform branch to z itself, a -0 as +0 (z 1 + 0)
            w.append("""        %{n}_o = scf.if %stdn -> (f64) {{
          %{n}_zb = arith.bitcast %{n}_z : f64 to i64
          %{n}_z2 = arith.shli %{n}_zb, %one64 : i64
          %{n}_zz = arith.cmpi eq, %{n}_z2, %zero64 : i64
          %{n}_zc = arith.select %{n}_zz, %zero64, %{n}_zb : i64
          %{n}_zo = arith.bitcast %{n}_zc : i64 to f64
          scf.yield %{n}_zo : f64
        }} else {{
          %{n}_sm = arith.mulf %{n}_z, %sd : f64
          %{n}_sz = arith.addf %{n}_sm, %mean : f64
          scf.yield %{n}_sz : f64
        }}
""".format(n=nm))
            continue
        if t == "f64":
            # mul + add, as the host's mean + sd z (a soft-float fma with a variable addend)
            w.append("        %{n}_sm = arith.mulf %{n}_z, %sd : f64\n        %{n}_sz = arith.addf %{n}_sm, %mean : f64\n".format(n=nm))
        else:
            w.append("        %{n}_sz = math.fma %{n}_z, %sd, %mean : {t}\n".format(n=nm, t=t))
        if mode == 2 and t == "f64":
            w.append(exp64t("%" + nm + "_sz", nm + "_o"))
            continue
        w.append(("        %{n}_o = math.exp %{n}_sz : {t}\n" if mode == 2 else
                  "        %{n}_o = arith.addf %{n}_sz, %zero : {t}\n").format(n=nm, t=t))
    return "".join(w)


# one kernel per mode (uniform with no transcendentals): rand_{f32,f64}_{u,n,ln}
MODES = ((0, "u"), (1, "n"), (2, "ln"))


def rand_f32(mode, suf):
    body = philox("        ")
    body += "".join(uniform32("x%d" % k, "u%d" % k) for k in range(4))
    if mode:
        body += box_muller("f32", "u0", "u1", "a", "b") + box_muller("f32", "u2", "u3", "c", "d")
    body += dist("f32", [("a", "u0"), ("b", "u1"), ("c", "u2"), ("d", "u3")], mode)
    body += store("f32", "out", ["%a_o", "%b_o", "%c_o", "%d_o"], 4)
    return """    gpu.func @rand_f32_{suf}(%n: i32, %slo: i32, %shi: i32, %k0: i32, %k1: i32, %mode: i32, %mean: f32, %sd: f32, %out: memref<?xf32, 1>) kernel {{
{gid}{consts}      %c8 = arith.constant 8 : i32
      %p24 = arith.constant 5.9604644775390625e-08 : f32
      %m2 = arith.constant -2.0 : f32
      %tau = arith.constant 6.283185307179586 : f32
      %zero = arith.constant -0.0 : f32
{loop}      gpu.return
    }}
""".format(gid=gid(), consts=consts(), loop=block_loop(4, body), suf=suf)


def rand_f64(mode, suf):
    body = philox("        ")
    body += uniform64("x0", "x1", "u0") + uniform64("x2", "x3", "u1")
    if mode:
        body += box_muller64("u0", "u1_s", "a", "b")
    body += dist("f64", [("a", "u0"), ("b", "u1")], mode)
    body += store("f64", "out", ["%a_o", "%b_o"], 2)
    return """    gpu.func @rand_f64_{suf}(%n: i32, %slo: i32, %shi: i32, %k0: i32, %k1: i32, %mode: i32, %mean: f64, %sd: f64, %out: memref<?xf64, 1>, %ltab: memref<?xf64, 1>) kernel {{
{gid}{consts}      %c11 = arith.constant 11 : i64
      %p53 = arith.constant 1.1102230246251565e-16 : f64
      %m2 = arith.constant -2.0 : f64
      %tau = arith.constant 6.283185307179586 : f64
      %zero = arith.constant -0.0 : f64
      %c51 = arith.constant 51 : i64
      %mask51 = arith.constant 2251799813685247 : i64
      %half51 = arith.constant 1125899906842624 : i64
      %full51 = arith.constant 2251799813685248 : i64
      %zero64 = arith.constant 0 : i64
      %two64 = arith.constant 2 : i64
      %three64 = arith.constant 3 : i64
      %pi52 = arith.constant {pi52!r} : f64
      %halfd = arith.constant 0.5 : f64
      %oned = arith.constant 1.0 : f64
      %c3m = arith.constant 3 : i32
      %stdn = arith.cmpi eq, %mode, %c3m : i32
{loop}      gpu.return
    }}
""".format(gid=gid(), consts=consts(), loop=block_loop(2, body), suf=suf, pi52=math.pi * 2.0 ** -52)


def main():
    import os
    import sys
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import gen_extra  # Poisson and Sobol
    print(hdr() + rand_u32() + "".join(rand_f32(m, x) + rand_f64(m, x) for m, x in MODES) + "".join(gen_extra.kernels())
          + ftr())


main()
