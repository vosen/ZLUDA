"""A small emitter of MLIR's GPU dialect for the libraries' kernel generators (fft/, rand/, sparse/ gen_kernels.py).

A Kernel collects SSA lines; each operation method returns the name of its result. Integer index arithmetic is
i32 (index_cast at memory accesses); memrefs are 1-D device buffers (`memref<?xT, 1>`), one kernel argument each,
scalars one argument each (see src/mlirlib.rs). Control flow: `for_` / `if_` context managers (scf), values carried
by loops and ifs through `scf.yield`.

    k = Kernel("saxpy", [("n", "i32"), ("a", "f32"), ("x", buf("f32")), ("y", buf("f32"))])
    with k.grid_loop("n") as i:
        xv = k.load("x", i, "f32") ...
    print(module("zluda_x", [k.text()]))
"""
import math
import struct


def buf(t):
    return "memref<?x%s, 1>" % t


def module(name, funcs):
    return ("module attributes {gpu.container_module} {\n  gpu.module @%s [#air.target<chip = \"agx-g14c\">] {\n"
            % name) + "".join(funcs) + "  }\n}\n"


def fconst(v, t):
    """an MLIR float literal of v (exact: hexadecimal bits)"""
    if t == "f32":
        return "0x%08X" % struct.unpack("<I", struct.pack("<f", v))[0]
    return "0x%016X" % struct.unpack("<Q", struct.pack("<d", v))[0]


class Kernel:
    def __init__(self, name, args, workgroup=None):
        self.name = name
        self.args = args
        self.types = {a: t for a, t in args}
        self.workgroup = workgroup or []
        for a, t in self.workgroup:
            self.types[a] = t
        self.lines = []
        self.ind = 3
        self.n = 0
        self.consts = {}
        self.const_lines = []

    # ------------------------------------------------------------------ basics
    def fresh(self, base="v"):
        self.n += 1
        return "%s%d" % (base, self.n)

    def emit(self, line):
        self.lines.append("  " * self.ind + line)

    def op(self, text, ty=None, base="v"):
        """%r = text; returns r"""
        r = self.fresh(base)
        self.emit("%%%s = %s" % (r, text))
        if ty:
            self.types[r] = ty
        return r

    def ty(self, v):
        return self.types[v]

    def const(self, v, t):
        """a constant, emitted once at the top of the kernel"""
        if t in ("f32", "f64"):
            lit = fconst(float(v), t)
        else:
            lit = str(int(v))
        key = (lit, t)
        if key not in self.consts:
            r = "c%d" % len(self.consts)
            self.consts[key] = r
            self.const_lines.append("      %%%s = arith.constant %s : %s" % (r, lit, t))
            self.types[r] = t
        return self.consts[key]

    def i32(self, v):
        return v if isinstance(v, str) else self.const(v, "i32")

    def val(self, v, t):
        return v if isinstance(v, str) else self.const(v, t)

    # ------------------------------------------------------------------ arithmetic
    def bin(self, opname, a, b, t=None):
        t = t or (self.ty(a) if isinstance(a, str) else self.ty(b))
        a, b = self.val(a, t), self.val(b, t)
        return self.op("arith.%s %%%s, %%%s : %s" % (opname, a, b, t), t)

    def add(self, a, b, t=None):
        t = t or self._t(a, b)
        return self.bin("addf" if t.startswith("f") or t == "bf16" else "addi", a, b, t)

    def sub(self, a, b, t=None):
        t = t or self._t(a, b)
        return self.bin("subf" if t.startswith("f") else "subi", a, b, t)

    def mul(self, a, b, t=None):
        t = t or self._t(a, b)
        return self.bin("mulf" if t.startswith("f") else "muli", a, b, t)

    def divu(self, a, b):
        return self.bin("divui", a, b, self._t(a, b))

    def remu(self, a, b):
        return self.bin("remui", a, b, self._t(a, b))

    def divs(self, a, b):
        return self.bin("divsi", a, b, self._t(a, b))

    def divf(self, a, b, fast=False):
        """a / b; fast: the hardware's reciprocal times a (arcp, afn), within a few ulps, not correctly rounded"""
        if not fast:
            return self.bin("divf", a, b, self._t(a, b))
        t = self._t(a, b)
        a, b = self.val(a, t), self.val(b, t)
        return self.op("arith.divf %%%s, %%%s fastmath<arcp,afn> : %s" % (a, b, t), t)

    def band(self, a, b, t=None):
        return self.bin("andi", a, b, t or self._t(a, b))

    def bor(self, a, b, t=None):
        return self.bin("ori", a, b, t or self._t(a, b))

    def bxor(self, a, b, t=None):
        return self.bin("xori", a, b, t or self._t(a, b))

    def shl(self, a, b, t=None):
        return self.bin("shli", a, b, t or self._t(a, b))

    def shru(self, a, b, t=None):
        return self.bin("shrui", a, b, t or self._t(a, b))

    def minu(self, a, b, t=None):
        return self.bin("minui", a, b, t or self._t(a, b))

    def mins(self, a, b, t=None):
        return self.bin("minsi", a, b, t or self._t(a, b))

    def maxs(self, a, b, t=None):
        return self.bin("maxsi", a, b, t or self._t(a, b))

    def mului_ext(self, a, b):
        """(low, high) words of the unsigned product"""
        t = self._t(a, b)
        a, b = self.val(a, t), self.val(b, t)
        r = self.fresh("m")
        self.emit("%%%s:2 = arith.mului_extended %%%s, %%%s : %s" % (r, a, b, t))
        lo, hi = r + "#0", r + "#1"
        self.types[lo] = self.types[hi] = t
        return lo, hi

    def fma(self, a, b, c):
        t = self._t(a, b, c)
        a, b, c = self.val(a, t), self.val(b, t), self.val(c, t)
        return self.op("math.fma %%%s, %%%s, %%%s : %s" % (a, b, c, t), t)

    def neg(self, a):
        return self.op("arith.negf %%%s : %s" % (a, self.ty(a)), self.ty(a))

    def math(self, fn, a, fast=False):
        """math.fn(a); fast: the hardware's approximation (afn), e.g. sqrt as x rsqrt(x)"""
        fm = " fastmath<arcp,afn>" if fast else ""
        return self.op("math.%s %%%s%s : %s" % (fn, a, fm, self.ty(a)), self.ty(a))

    def _t(self, *vs):
        for v in vs:
            if isinstance(v, str):
                return self.ty(v)
        raise ValueError("no typed operand")

    def cmpi(self, pred, a, b, t=None):
        t = t or self._t(a, b)
        a, b = self.val(a, t), self.val(b, t)
        return self.op("arith.cmpi %s, %%%s, %%%s : %s" % (pred, a, b, t), "i1")

    def cmpf(self, pred, a, b, t=None):
        t = t or self._t(a, b)
        a, b = self.val(a, t), self.val(b, t)
        return self.op("arith.cmpf %s, %%%s, %%%s : %s" % (pred, a, b, t), "i1")

    def select(self, c, a, b, t=None):
        t = t or self._t(a, b)
        a, b = self.val(a, t), self.val(b, t)
        return self.op("arith.select %%%s, %%%s, %%%s : %s" % (c, a, b, t), t)

    def cast(self, opname, a, t):
        return self.op("arith.%s %%%s : %s to %s" % (opname, a, self.ty(a), t), t)

    def to_index(self, a):
        return self.op("arith.index_cast %%%s : %s to index" % (a, self.ty(a)), "index")

    def from_index(self, a, t="i32"):
        return self.op("arith.index_cast %%%s : index to %s" % (a, t), t)

    # ------------------------------------------------------------------ memory
    def load(self, mem, i, t=None):
        """mem[i], i an i32 / i64 / index value"""
        t = t or self.types[mem].split("x", 1)[1].split(",")[0].rstrip(">").strip()
        ix = i if self.types.get(i) == "index" else self.to_index(self.i32(i))
        return self.op("memref.load %%%s[%%%s] : %s" % (mem, ix, self.types[mem]), t)

    def store(self, v, mem, i):
        ix = i if self.types.get(i) == "index" else self.to_index(self.i32(i))
        self.emit("memref.store %%%s, %%%s[%%%s] : %s" % (v, mem, ix, self.types[mem]))

    def atomic(self, kind, v, mem, i):
        ix = i if self.types.get(i) == "index" else self.to_index(self.i32(i))
        return self.op("memref.atomic_rmw %s %%%s, %%%s[%%%s] : (%s, %s) -> %s"
                       % (kind, v, mem, ix, self.ty(v), self.types[mem], self.ty(v)), self.ty(v))

    def barrier(self):
        self.emit("gpu.barrier")

    # ------------------------------------------------------------------ ids
    def ids(self):
        """(global thread index, total threads) as i32"""
        if not hasattr(self, "_ids"):
            bid = self.op("gpu.block_id x", "index")
            bdim = self.op("gpu.block_dim x", "index")
            tid = self.op("gpu.thread_id x", "index")
            gdim = self.op("gpu.grid_dim x", "index")
            b0 = self.op("arith.muli %%%s, %%%s : index" % (bid, bdim), "index")
            gi = self.op("arith.addi %%%s, %%%s : index" % (b0, tid), "index")
            gn = self.op("arith.muli %%%s, %%%s : index" % (gdim, bdim), "index")
            self._ids = (self.from_index(gi), self.from_index(gn))
            self.bid, self.tid, self.bdim, self.gdim = bid, tid, bdim, gdim
        return self._ids

    def lane(self):
        return self.op("gpu.lane_id", "index")

    # ------------------------------------------------------------------ control flow
    def for_(self, lo, hi, step, carried=(), t="i32"):
        return _For(self, lo, hi, step, carried, t)

    def grid_loop(self, n, carried=()):
        """for i in [global id, n) step total threads"""
        gi, gn = self.ids()
        return self.for_(gi, n, gn, carried)

    def if_(self, cond, results=()):
        return _If(self, cond, results)

    def while_(self, carried):
        """with k.while_([v0, ...]) as w: (w.args: the values at the test) c = ...; w.do(c) (w.args: the values
        in the body) ...; k.yield_(new values); afterwards w.results are the values when c was false"""
        return _While(self, carried)

    def yield_(self, *vs):
        if vs:
            self.emit("scf.yield %s : %s" % (", ".join("%" + v for v in vs), ", ".join(self.ty(v) for v in vs)))
        else:
            self.emit("scf.yield")

    # ------------------------------------------------------------------ output
    def text(self):
        args = ", ".join("%%%s: %s" % (a, t) for a, t in self.args)
        wg = ""
        if self.workgroup:
            wg = " workgroup(%s)" % ", ".join("%%%s: %s" % (a, t) for a, t in self.workgroup)
        return ("    gpu.func @%s(%s)%s kernel {\n" % (self.name, args, wg) + "\n".join(self.const_lines) +
                ("\n" if self.const_lines else "") + "\n".join(self.lines) + "\n      gpu.return\n    }\n")


class _For:
    """with k.for_(lo, hi, step, carried=[v0, ...]) as (i, [a0, ...]): ...; k.yield_(new values); afterwards
    loop.results are the final values"""

    def __init__(self, k, lo, hi, step, carried, t):
        self.k, self.lo, self.hi, self.step, self.carried, self.t = k, lo, hi, step, list(carried), t

    def __enter__(self):
        k = self.k
        lo, hi, step = (k.val(v, self.t) for v in (self.lo, self.hi, self.step))
        self.iv = k.fresh("i")
        k.types[self.iv] = self.t
        self.iter = [k.fresh("a") for _ in self.carried]
        for a, c in zip(self.iter, self.carried):
            k.types[a] = k.ty(c)
        base = k.fresh("r")
        self.results = ["%s#%d" % (base, j) for j in range(len(self.carried))]
        for r, c in zip(self.results, self.carried):
            k.types[r] = k.ty(c)
        res = ""
        if self.carried:
            res = "%%%s:%d = " % (base, len(self.carried))
        ia = ""
        if self.carried:
            ia = " iter_args(%s) -> (%s)" % (", ".join("%%%s = %%%s" % (a, c) for a, c in zip(self.iter, self.carried)),
                                             ", ".join(k.ty(c) for c in self.carried))
        tt = "" if self.t == "index" else " : %s" % self.t
        k.emit("%sscf.for %%%s = %%%s to %%%s step %%%s%s%s {" % (res, self.iv, lo, hi, step, ia, tt))
        k.ind += 1
        if self.carried:
            return self.iv, self.iter
        return self.iv

    def __exit__(self, *exc):
        if exc[0]:
            return False
        k = self.k
        k.ind -= 1
        k.emit("}")
        k._last_for = self
        return False


class _While:
    def __init__(self, k, carried):
        self.k, self.carried = k, list(carried)

    def _fresh_args(self, base):
        k = self.k
        args = [k.fresh(base) for _ in self.carried]
        for a, c in zip(args, self.carried):
            k.types[a] = k.ty(c)
        return args

    def __enter__(self):
        k = self.k
        tys = ", ".join(k.ty(c) for c in self.carried)
        base = k.fresh("w")
        self.results = ["%s#%d" % (base, j) for j in range(len(self.carried))]
        for r, c in zip(self.results, self.carried):
            k.types[r] = k.ty(c)
        self.args = self._fresh_args("wa")
        k.emit("%%%s:%d = scf.while (%s) : (%s) -> (%s) {" % (
            base, len(self.carried), ", ".join("%%%s = %%%s" % (a, c) for a, c in zip(self.args, self.carried)),
            tys, tys))
        k.ind += 1
        return self

    def do(self, cond):
        k = self.k
        tys = ", ".join(k.ty(c) for c in self.carried)
        k.emit("scf.condition(%%%s) %s : %s" % (cond, ", ".join("%" + a for a in self.args), tys))
        k.ind -= 1
        self.args = self._fresh_args("wb")
        k.emit("} do {")
        k.emit("^bb0(%s):" % ", ".join("%%%s: %s" % (a, k.ty(c)) for a, c in zip(self.args, self.carried)))
        k.ind += 1
        return self.args

    def __exit__(self, *exc):
        if exc[0]:
            return False
        k = self.k
        k.ind -= 1
        k.emit("}")
        return False


class _If:
    def __init__(self, k, cond, results):
        self.k, self.cond, self.rtypes = k, cond, list(results)
        self.results = []

    def __enter__(self):
        k = self.k
        base = k.fresh("f")
        self.results = ["%s#%d" % (base, j) for j in range(len(self.rtypes))]
        for r, t in zip(self.results, self.rtypes):
            k.types[r] = t
        if self.rtypes:
            res = "%%%s:%d = " % (base, len(self.rtypes))
            k.emit("%sscf.if %%%s -> (%s) {" % (res, self.cond, ", ".join(self.rtypes)))
        else:
            k.emit("scf.if %%%s {" % self.cond)
        k.ind += 1
        return self

    def else_(self):
        k = self.k
        k.ind -= 1
        k.emit("} else {")
        k.ind += 1

    def __exit__(self, *exc):
        if exc[0]:
            return False
        k = self.k
        k.ind -= 1
        k.emit("}")
        return False


def twiddle(e, r):
    """exp(-2 pi i e / r) computed so that multiples of a quarter turn are exact"""
    e %= r
    # reduce by symmetry to the first octant for accuracy
    if (4 * e) % r == 0:
        q = (4 * e) // r
        return [(1.0, 0.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 1.0)][q]
    a = -2.0 * math.pi * e / r
    return (math.cos(a), math.sin(a))
