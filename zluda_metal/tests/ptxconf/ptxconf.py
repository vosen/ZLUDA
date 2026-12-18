#!/usr/bin/env python3
"""PTX-formalization conformance through ZLUDA's Metal pipeline.

Runs the harness programs of PTX-formalization (`tests/*.ptx`: a PTX module
followed by `.buffer` / `.launch` / `.expect` directives) through ZLUDA's CUDA
driver API (`libzluda_metal.so`): PTX -> ZLUDA LLVM IR -> AIR -> .metallib, then
with ZLUDA_METAL_BACKEND=agx  .metallib -> llvm-air2agx -> AGX machine code run
on the AGX Performance Simulator. Every `.expect` is checked bit for bit
(floats are parsed at the buffer's type, as the formal model does).

  ptxconf.py [--lib target/release/libzluda_metal.so] [--backend agx|metal]
             [--json out.json] [-j N] [-k SUBSTR] [--fp-mode strict|fast] [--ulp N] FILE_OR_DIR...

--fp-mode (ZLUDA_FP_MODE, zluda_metal/src/compile.rs FpMode) is strict by default: the model's results bit for
bit. With fast (ZLUDA's default mode: the hardware's floating point, within a few ulp), a differing value of an
.expect at a float type passes as APPROX when it is within --ulp units in the last place (default 4) or both
values are at most the smallest normal (flushed denormals) or both are NaN; APPROX? is the same for the words
of an integer typed .expect that hold floats (the harness programs often write float bits as .u32), which
cannot be told from an integer error of a few units.

Each program runs in its own process (a crash or a hang is one result).
Results: PASS, FAIL (an .expect differs), COMPILE (the module did not load),
LAUNCH (a launch failed), MODEL (a FAIL listed in MODEL_DIFFS: the formal model
simplifies what the ISA specifies), UNSUPPORTED (a harness directive this runner does not
implement: textures, multimem, ...), HARNESS (could not parse),
TIMEOUT, CRASH.

No proprietary tool is involved: no nvcc / ptxas, no Apple Metal compiler.
"""
import argparse
import ctypes
import json
import math
import os
import re
import struct
import subprocess
import sys
import concurrent.futures as cf

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_LIB = os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so")

# Programs whose expected values come from a simplification of the formal model, where ZLUDA follows the PTX ISA's
# figures instead: a FAIL of one of these is reported as MODEL (the reason, then the differences)
_HALF_LANES = ("tcgen05 data-path layout: the model puts row r in lane r (ptx_tc.sail does not model the half-lane "
               "layouts); ZLUDA uses Layout F for M = 64 (rows 16w.. in lanes 32w..)")
_LAYOUT_B = ("tcgen05 data-path layout: Layout B (M = 128 .cta_group::2 dense) puts columns N/2.. in lanes 64-127, "
             "which the model does not model")
MODEL_DIFFS = {
    **{t + ".ptx": _HALF_LANES for t in ("tc-4", "tc-5", "tc-6", "tc-7", "tc-8", "tc-94-1", "tcsp-2", "tcsp-4",
                                         "tcx-4", "tcx-5")},
    "tcg2-0.ptx": _LAYOUT_B,
    "tcg2-2.ptx": _LAYOUT_B,
}

HARNESS = ("buffer", "launch", "print", "expect", "patch", "append", "copyglobal", "tensormap", "texture", "sampler", "surface",
           "multimem", "fabric", "memmodel", "ub", "occupancy", "cooplaunch", "convergence", "isacheck")
# .ub strict: the model's undefined-behaviour checking; the programs that enable it expect their normal results (an
# undefined behaviour the model would report is not detected here)
IGNORED = ("print", "memmodel", "isacheck", "convergence", "occupancy", "ub")
UNSUPPORTED = ()

SIZES = {"u8": 1, "s8": 1, "b8": 1, "u16": 2, "s16": 2, "b16": 2, "f16": 2, "bf16": 2, "u32": 4, "s32": 4,
         "b32": 4, "f32": 4, "u64": 8, "s64": 8, "b64": 8, "f64": 8, "pred": 1, "b128": 16}


class Unsupported(Exception):
    pass


def f_to_bits(x, ty):
    if ty == "f32":
        return struct.unpack("<I", struct.pack("<f", x))[0]
    if ty == "f64":
        return struct.unpack("<Q", struct.pack("<d", x))[0]
    if ty == "f16":
        return struct.unpack("<H", struct.pack("<e", x))[0]
    if ty == "bf16":
        b = struct.unpack("<I", struct.pack("<f", x))[0]
        return ((b + 0x7FFF + ((b >> 16) & 1)) >> 16) & 0xFFFF
    return int(x)


def parse_value(v, ty):
    v = v.strip()
    size = SIZES[ty]
    mask = (1 << (8 * size)) - 1
    m = re.fullmatch(r"([-+]?)0[fF]([0-9a-fA-F]{8})", v)
    if m:
        b = int(m.group(2), 16)
        if ty == "f64":
            return f_to_bits(struct.unpack("<f", struct.pack("<I", b))[0], ty) ^ ((1 << 63) if m.group(1) == "-" else 0)
        return (b ^ (0x80000000 if m.group(1) == "-" else 0)) & mask
    m = re.fullmatch(r"([-+]?)0[dD]([0-9a-fA-F]{16})", v)
    if m:
        b = int(m.group(2), 16)
        if ty == "f32":
            return f_to_bits(struct.unpack("<d", struct.pack("<Q", b))[0], ty)
        return (b ^ ((1 << 63) if m.group(1) == "-" else 0)) & mask
    m = re.fullmatch(r"([-+]?)0[xX]([0-9a-fA-F]+)[uU]?[lL]?", v)
    if m:
        n = int(m.group(2), 16)
        return (-n if m.group(1) == "-" else n) & mask
    if re.fullmatch(r"[-+]?\d+[uU]?", v) and not ty.startswith(("f", "bf")):
        return int(v.rstrip("uU")) & mask
    low = v.lower().lstrip("+")
    if low in ("inf", "-inf", "nan", "-nan", "infinity", "-infinity") or re.fullmatch(
            r"[-+]?(\d+\.?\d*|\.\d+)(e[-+]?\d+)?", low):
        x = float(low)
        if ty.startswith(("f", "bf")):
            return f_to_bits(x, ty) & mask
        return int(x) & mask
    # constant expressions (3*3, WARP_SZ/4): evaluate integer arithmetic only
    if re.fullmatch(r"[\d\s+\-*/()%<>&|^~]+", v):
        return int(eval(v.replace("/", "//"))) & mask
    raise Unsupported("value %r" % v)


def split_list(s):
    s = s.strip()
    if s.startswith("{"):
        s = s[1:]
    if s.endswith("}"):
        s = s[:-1]
    return [x.strip() for x in s.split(",") if x.strip()]


def strip_comments(text):
    text = re.sub(r"/\*.*?\*/", lambda m: "\n" * m.group(0).count("\n"), text, flags=re.S)
    return re.sub(r"//[^\n]*", "", text)


def split_program(text):
    """(module text, [(directive, body)]) in order."""
    clean = strip_comments(text)
    out_lines, dirs = [], []
    lines = clean.split("\n")
    i = 0
    while i < len(lines):
        s = lines[i].strip()
        m = re.match(r"\.(\w+)\b", s)
        if m and m.group(1) in HARNESS and not (m.group(1) in ("texture", "sampler", "surface") and
                                                re.match(r"\.(texture|sampler|surface)\s+\.\w+", s) is None and
                                                False):
            stmt = s
            while not stmt.rstrip().endswith(";") and i + 1 < len(lines):
                i += 1
                stmt += " " + lines[i].strip()
            dirs.append((m.group(1), stmt[len(m.group(0)):].strip().rstrip(";").strip()))
            out_lines.append("")
        else:
            out_lines.append(lines[i])
        i += 1
    return "\n".join(out_lines), dirs


def dim(s):
    nums = [int(x, 0) for x in re.findall(r"0x[0-9a-fA-F]+|\d+", s)]
    return tuple((nums + [1, 1, 1])[:3])


def parse_launch(body):
    m = re.match(r"(\S+)\s*<<<(.*)>>>\s*\((.*)\)\s*$", body, re.S)
    if not m:
        raise Unsupported("launch syntax")
    name, cfg, args = m.groups()
    parts, depth, cur = [], 0, ""
    for c in cfg:
        if c == "(":
            depth += 1
        elif c == ")":
            depth -= 1
        if c == "," and depth == 0:
            parts.append(cur)
            cur = ""
        else:
            cur += c
    parts.append(cur)
    grid, block = dim(parts[0]), dim(parts[1])
    shared = int(parts[2].strip(), 0) if len(parts) > 2 else 0
    # arguments: commas inside {...} (an array parameter's elements) do not separate them
    out, depth, cur = [], 0, ""
    for c in args:
        depth += c == "{"
        depth -= c == "}"
        if c == "," and depth == 0:
            out.append(cur.strip())
            cur = ""
        else:
            cur += c
    if cur.strip():
        out.append(cur.strip())
    return name, grid, block, shared, out


def kernel_params(module, name):
    """Declared .param types of an .entry, in order."""
    m = re.search(r"\.entry\s+" + re.escape(name) + r"\s*\((.*?)\)", module, re.S)
    if not m:
        return []
    out = []
    for p in m.group(1).split(","):
        t = re.search(r"\.param\s+(?:\.align\s+\d+\s+)?(?:\.ptr\s+(?:\.\w+\s+)?(?:\.align\s+\d+\s+)?)?\.(\w+)", p)
        arr = re.search(r"\[(\d+)\]", p)
        if t:
            out.append((t.group(1), int(arr.group(1)) if arr else None))
    return out


# --------------------------------------------------------------------------- CUDA driver API
class Cuda:
    def __init__(self, lib):
        self.l = ctypes.CDLL(lib)
        for f in ("cuInit", "cuDeviceGet", "cuCtxCreate_v2", "cuModuleLoadData", "cuModuleGetFunction",
                  "cuMemAlloc_v2", "cuMemcpyHtoD_v2", "cuMemcpyDtoH_v2", "cuLaunchKernel", "cuCtxSynchronize",
                  "cuModuleGetGlobal_v2", "cuMemsetD8_v2"):
            setattr(self, f, getattr(self.l, f))
        self.cuMemcpyHtoD_v2.argtypes = [ctypes.c_uint64, ctypes.c_void_p, ctypes.c_size_t]
        self.cuMemcpyDtoH_v2.argtypes = [ctypes.c_void_p, ctypes.c_uint64, ctypes.c_size_t]
        self.cuMemsetD8_v2.argtypes = [ctypes.c_uint64, ctypes.c_ubyte, ctypes.c_size_t]
        self.check(self.cuInit(0), "cuInit")
        dev = ctypes.c_int()
        self.check(self.cuDeviceGet(ctypes.byref(dev), 0), "cuDeviceGet")
        ctx = ctypes.c_void_p()
        self.check(self.cuCtxCreate_v2(ctypes.byref(ctx), 0, dev), "cuCtxCreate")

    def last_error(self):
        try:
            f = self.l.zludaMetalGetLastError
            f.restype = ctypes.c_size_t
            f.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
            buf = ctypes.create_string_buffer(1 << 16)
            f(buf, len(buf))
            return buf.value.decode(errors="replace")
        except AttributeError:
            return ""

    def check(self, r, what):
        if r != 0:
            raise RuntimeError("%s failed (%d): %s" % (what, r, self.last_error()))

    def alloc(self, data):
        p = ctypes.c_uint64()
        self.check(self.cuMemAlloc_v2(ctypes.byref(p), max(len(data), 1)), "cuMemAlloc")
        if data:
            self.check(self.cuMemcpyHtoD_v2(p.value, data, len(data)), "cuMemcpyHtoD")
        return p.value

    def read(self, p, n):
        b = ctypes.create_string_buffer(n)
        self.check(self.cuMemcpyDtoH_v2(b, p, n), "cuMemcpyDtoH")
        return b.raw


class Buffer:
    def __init__(self, name, ty, data):
        self.name, self.ty, self.data = name, ty, bytearray(data)
        self.ptr = None


# .tensormap NAME .type BUFFER .dims {..} .strides {..} .box {..} .swizzle Z [.im2col {lower} {upper}] [.estrides {..}]
#            [.rank N] [.interleave N];  (.rank: the rank field when it differs from the number of dims)
# builds the 128-byte tensor-map object in PTX-formalization's encoding (sail/ptx/ptx_tma.sail tmBlob / harness_tma):
# 16 little-endian u64 words: 0 magic, 1 element type (tensormap.replace.elemtype numbering) | im2col lower corners
# << 8, 2 rank | im2col upper corners << 8, 3 global address, 4-8 dims, 9-12 strides of dims 1-4, 13 box 0-3 (16 bits
# each), 14 box 4 | swizzle mode << 16 | fill mode << 24 | interleave << 32 | im2col flag << 40 | swizzle atomicity
# << 48 | allocation class << 56 (0 small, 1 large), 15 element strides (8 bits each).
TM_ETYPE = {"u8": 0, "u16": 1, "u32": 2, "s32": 3, "u64": 4, "s64": 5, "f16": 6, "f32": 7, "f64": 9, "bf16": 10,
            "tf32": 11}


def tensormap_words(ty, addr, ds, ss, bs, z, im2col=None, estrides=None, rank=None, interleave=None):
    nth = lambda l, i: l[i] if i < len(l) else 0
    zm = z & 255
    mode = 3 if 3 <= zm <= 6 else zm
    atom = zm - 3 if 4 <= zm <= 6 else 0
    w = [1414021456, TM_ETYPE.get(ty, 0), len(ds), addr] + [nth(ds, i) for i in range(5)] + \
        [nth(ss, i) for i in range(4)] + \
        [nth(bs, 0) | nth(bs, 1) << 16 | nth(bs, 2) << 32 | nth(bs, 3) << 48,
         nth(bs, 4) | mode << 16 | (z >> 8) << 24 | atom << 48, 0x0101010101010101]
    pack = lambda l, wd, off: sum((v + off) << (wd * i) for i, v in enumerate(l))
    if im2col is not None:
        ls, us = im2col
        w[1] |= pack(ls, 16, 32768) << 8
        w[2] |= pack(us, 16, 32768) << 8
        w[14] |= 1 << 40
    if estrides is not None:
        # unlisted dimensions: 1 (tile mode), 0 (im2col maps, as before)
        w[15] = pack(estrides + ([] if im2col is not None else [1] * (8 - len(estrides))), 8, 0)
    if rank is not None:
        w[2] = (w[2] & ~255) | rank
    if interleave is not None:
        w[14] |= interleave << 32
    return [x & (2 ** 64 - 1) for x in w]


def parse_tensormap(body):
    m = re.match(r"(\w+)\s+\.(\w+)\s+(\w+)\s+\.dims\s*\{([^}]*)\}\s*\.strides\s*\{([^}]*)\}\s*\.box\s*\{([^}]*)\}\s*"
                 r"\.swizzle\s+(\w+)\s*(.*)$", body, re.S)
    if not m:
        raise Unsupported("tensormap syntax")
    ints = lambda t: [int(x, 0) for x in split_list(t)]
    name, ty, buf, ds, ss, bs, z, rest = m.groups()
    opts = {"im2col": None, "estrides": None, "rank": None, "interleave": None}
    rest = rest.strip()
    while rest:
        mi = (re.match(r"\.(im2col)\s*\{([^}]*)\}\s*\{([^}]*)\}\s*", rest) or
              re.match(r"\.(estrides)\s*\{([^}]*)\}\s*", rest) or re.match(r"\.(rank|interleave)\s+(\w+)\s*", rest))
        if not mi:
            raise Unsupported("tensormap syntax")
        k = mi.group(1)
        if k == "im2col":
            opts[k] = (ints(mi.group(2)), ints(mi.group(3)))
        elif k == "estrides":
            opts[k] = ints(mi.group(2))
        else:
            opts[k] = int(mi.group(2), 0)
        rest = rest[mi.end():]
    return name, ty, buf, ints(ds), ints(ss), ints(bs), int(z, 0), opts


# .texture N .T BUF .dims { w, h, d } .attrs { ... };  .surface N .T BUF .dims { .. } .attrs { .. };
# .sampler N .attrs { .. };  the descriptor objects of PTX-formalization's harness (sail/ptx/ptx_tex.sail harness_tex):
# 16 little-endian u64 words in global memory, the handle is their address.
# texture: 0 magic, 1 base, 2 type code, 3 channels, 4 filter, 5 addrmode, 6 normalized, 7 readnorm, 8 layers, 9-11 dims,
#          12 levels, 13 flags, 14 samples, 15 mip filter;  sampler: 0 magic, 1 filter, 2 addrmode, 3 normalized,
#          4 mip filter, 5 min LOD, 6 max LOD (1/256 units);  surface: 0 magic, 1 base, 2 texel bytes, 3 layers, 4-6 dims,
#          7 format, 8 channels, 9 channel data type, 10 channel order, 11 memory layout, 12 array flag
TX_CODE = {"u8": 0, "b8": 0, "u16": 1, "b16": 1, "u32": 2, "b32": 2, "s32": 3, "u64": 4, "b64": 4, "s64": 5, "f16": 6,
           "f32": 7, "s8": 20, "s16": 21, "f64": 8, "bf16": 9, "tf32": 11}


def object_words(kind, ty, addr, ds, as_):
    nth = lambda l, i, d=0: l[i] if i < len(l) else d
    if kind == "texture":
        w = [1415075924, addr, TX_CODE.get(ty, 0), nth(as_, 0), nth(as_, 1), nth(as_, 2), nth(as_, 3), nth(as_, 4),
             nth(as_, 5), nth(ds, 0), nth(ds, 1), nth(ds, 2), nth(as_, 6, 1), nth(as_, 7), nth(as_, 9), nth(as_, 8)]
    elif kind == "surface":
        w = [1398035526, addr, SIZES.get(ty, 4), nth(as_, 0), nth(ds, 0), nth(ds, 1), nth(ds, 2), nth(as_, 1, 11),
             nth(as_, 2, 1), nth(as_, 3), nth(as_, 4), nth(as_, 5, 1), nth(as_, 6, int(nth(as_, 0) > 1)), 0, 0, 0]
    else:
        w = [1396920397, nth(as_, 0), nth(as_, 1), nth(as_, 2), nth(as_, 3), nth(as_, 4), nth(as_, 5, 1048576)] + [0] * 9
    return [x & (2 ** 64 - 1) for x in w]


# .multimem MM .size N { B0, B1, ... };  a window of N bytes whose addresses stand for the same offsets in each buffer
# (sail/ptx/ptx_mm.sail harness_mm).  Multimem addresses are only accessed by multimem.* (ptx/lib/metal_impl/
# multimem.inc), so the window holds its own description, at the start of every 4 KiB page (allocations are page
# aligned): u64 words 0 magic, 1 window address, 2 size, 3 buffer count, 4.. buffer addresses.
MM_MAGIC = 0x4D4D57494E444F57


def multimem_words(base, page, size, addrs):
    return [MM_MAGIC, base, size, len(addrs)] + list(addrs)


def pack_vals(vals, ty):
    size = SIZES[ty]
    return b"".join(v.to_bytes(size, "little") for v in vals)


FAST = os.environ.get("ZLUDA_FP_MODE", "strict") == "fast"
ULP = int(os.environ.get("ZLUDA_PTXCONF_ULP", "4"))
FLOAT_TYPES = ("f16", "bf16", "f32", "f64")
# (exponent bits, mantissa bits) by width; 16-bit words in an integer buffer read as half
FMT = {"f16": (5, 10), "bf16": (8, 7), "f32": (8, 23), "f64": (11, 52), 2: (5, 10), 4: (8, 23), 8: (11, 52)}


def close(g, w, ty):
    """fast mode: g within ULP of w, both flushed-denormal sized, or both NaN (bits at type ty)"""
    eb, mb = FMT.get(ty) or FMT.get(SIZES.get(ty, 0)) or (None, None)
    if eb is None:
        return False
    width = 1 + eb + mb
    sign, emask = 1 << (width - 1), ((1 << eb) - 1) << mb
    nan = lambda x: (x & emask) == emask and (x & ((1 << mb) - 1))
    if nan(g) or nan(w):
        return nan(g) and nan(w)
    return ulps(g, w, ty) <= ULP or abs(fval(g, ty) - fval(w, ty)) <= 2.0 ** (2 - (1 << (eb - 1)))


def fval(x, ty):
    """the value of bits x at float type ty (or of a 2/4/8-byte word)"""
    eb, mb = FMT.get(ty) or FMT[SIZES[ty]]
    e, m, s = (x >> mb) & ((1 << eb) - 1), x & ((1 << mb) - 1), -1.0 if x >> (eb + mb) & 1 else 1.0
    bias = (1 << (eb - 1)) - 1
    if e == 0:
        return s * m * 2.0 ** (1 - bias - mb)
    if e == (1 << eb) - 1:
        return s * float("inf")
    return s * (m + (1 << mb)) * 2.0 ** (e - bias - mb)


def ulps(g, w, ty):
    """units in the last place between finite bits g and w (huge for NaN)"""
    eb, mb = FMT.get(ty) or FMT.get(SIZES.get(ty, 0)) or (None, None)
    if eb is None:
        return 1 << 62
    sign, emask = 1 << (eb + mb), ((1 << eb) - 1) << mb
    if (g & emask) == emask and g & ((1 << mb) - 1) or (w & emask) == emask and w & ((1 << mb) - 1):
        return 1 << 62
    ordered = lambda x: -(x & ~sign) if x & sign else x
    return abs(ordered(g) - ordered(w))


def parse_expect_mods(mods):
    """modifiers of .expect: .anynan, .tol ULP REL ABS (an element within ULP units in the last place of the
    expected value, or within REL relative or ABS absolute error, matches)"""
    anynan, tol = False, None
    for mm in re.finditer(r"\.(anynan|tol)\b((?:\s+[\w+-][\w.+-]*){0,3})", mods or ""):
        if mm.group(1) == "anynan":
            anynan = True
        else:
            u, r, a = (float(x) for x in mm.group(2).split())
            tol = (u, r, a)
    return anynan, tol


def expect_ok(g, w, ty, anynan, tol):
    if g == w:
        return True
    eb, mb = FMT[ty]
    emask = ((1 << eb) - 1) << mb
    isnan = lambda x: (x & emask) == emask and x & ((1 << mb) - 1)
    if isnan(w):
        return anynan and bool(isnan(g))
    if tol is None or isnan(g):
        return False
    if (g & emask) == emask or (w & emask) == emask:  # infinities must match exactly
        return False
    u, r, a = tol
    gf, wf = fval(g, ty), fval(w, ty)
    bias = (1 << (eb - 1)) - 1
    e = max(math.frexp(abs(wf))[1] - 1, 1 - bias) if wf else 1 - bias
    ulp = 2.0 ** (e - mb)
    # the expected value is the correctly rounded result: allow half an ulp for its own rounding
    return abs(gf - wf) <= max(u * ulp, r * abs(wf), a) + 0.5 * ulp


def run_program(path, lib):
    approx, approx_int = [], False
    text = open(path, errors="replace").read()
    module, dirs = split_program(text)
    for d, _ in dirs:
        if d in UNSUPPORTED:
            return {"status": "UNSUPPORTED", "detail": "." + d}
    if not any(d in ("launch", "cooplaunch") for d, _ in dirs):
        return {"status": "UNSUPPORTED", "detail": "no .launch"}
    try:
        cuda = Cuda(lib)
    except Exception as e:
        return {"status": "CRASH", "detail": "init: %s" % e}
    mod = ctypes.c_void_p()
    src = module.encode() + b"\0"
    r = cuda.cuModuleLoadData(ctypes.byref(mod), src)
    if r != 0:
        return {"status": "COMPILE", "detail": cuda.last_error()[-1500:]}
    bufs, last, checks, nexp = {}, None, [], 0
    try:
        for d, body in dirs:
            if d == "buffer":
                m = re.match(r"(\w+)\s+\.(\w+)\s*(?:\[\s*(\w+)\s*\])?\s*(?:=\s*(\{.*\}))?\s*$", body, re.S)
                if not m:
                    raise Unsupported("buffer syntax")
                name, ty, n, init = m.groups()
                if ty not in SIZES:
                    raise Unsupported("buffer type " + ty)
                vals = [parse_value(v, ty) for v in split_list(init)] if init else []
                count = int(n, 0) if n else len(vals)
                data = pack_vals(vals, ty).ljust(count * SIZES[ty], b"\0")
                bufs[name] = last = Buffer(name, ty, data)
            elif d == "tensormap":
                name, ty, buf, ds, ss, bs, z, opts = parse_tensormap(body)
                b = bufs[buf]
                if b.ptr is None:
                    b.ptr = cuda.alloc(bytes(b.data))
                words = tensormap_words(ty, b.ptr, ds, ss, bs, z, **opts)
                bufs[name] = last = Buffer(name, "u64", pack_vals(words, "u64"))
            elif d in ("texture", "surface", "sampler"):
                if d == "sampler":
                    m = re.match(r"(\w+)\s+\.attrs\s*\{([^}]*)\}\s*$", body, re.S)
                    if not m:
                        raise Unsupported("sampler syntax")
                    name, ty, addr, ds, as_ = m.group(1), None, 0, [], [int(x, 0) for x in split_list(m.group(2))]
                else:
                    m = re.match(r"(\w+)\s+\.(\w+)\s+(\w+)\s+\.dims\s*\{([^}]*)\}\s*\.attrs\s*\{([^}]*)\}\s*$", body, re.S)
                    if not m:
                        raise Unsupported(d + " syntax")
                    name, ty, buf = m.group(1), m.group(2), m.group(3)
                    b = bufs[buf]
                    if b.ptr is None:
                        b.ptr = cuda.alloc(bytes(b.data))
                    addr = b.ptr
                    ds = [int(x, 0) for x in split_list(m.group(4))]
                    as_ = [int(x, 0) for x in split_list(m.group(5))]
                bufs[name] = last = Buffer(name, "u64", pack_vals(object_words(d, ty, addr, ds, as_), "u64"))
            elif d == "multimem":
                m = re.match(r"(\w+)\s+\.size\s+(\w+)\s*\{([^}]*)\}\s*$", body, re.S)
                if not m:
                    raise Unsupported("multimem syntax")
                name, size, members = m.group(1), int(m.group(2), 0), split_list(m.group(3))
                addrs = []
                for bn in members:
                    b = bufs[bn]
                    if b.ptr is None:
                        b.ptr = cuda.alloc(bytes(b.data))
                    addrs.append(b.ptr)
                total = max(4096, (size + 4095) // 4096 * 4096)
                w = Buffer(name, "u8", bytes(total))
                w.ptr = cuda.alloc(bytes(total))
                img = bytearray(total)
                for pg in range(0, total, 4096):
                    img[pg:pg + 8 * (4 + len(addrs))] = pack_vals(multimem_words(w.ptr, pg, size, addrs), "u64")
                cuda.check(cuda.cuMemcpyHtoD_v2(w.ptr, bytes(img), total), "multimem")
                bufs[name] = last = w
            elif d == "fabric":
                # .fabric ID .size N { B0, B1, ... };  the endpoint table of the helper library (multimem.inc):
                # 16 entries of 8 u64 words: id + 1, size, buffer count, buffer addresses
                m = re.match(r"(\w+)\s+\.size\s+(\w+)\s*\{([^}]*)\}\s*$", body, re.S)
                if not m:
                    raise Unsupported("fabric syntax")
                eid, size, members = int(m.group(1), 0), int(m.group(2), 0), split_list(m.group(3))
                addrs = []
                for bn in members:
                    b = bufs[bn]
                    if b.ptr is None:
                        b.ptr = cuda.alloc(bytes(b.data))
                    addrs.append(b.ptr)
                gp, gs = ctypes.c_uint64(), ctypes.c_size_t()
                if cuda.cuModuleGetGlobal_v2(ctypes.byref(gp), ctypes.byref(gs), mod, b"__zluda_fabric_tab") == 0:
                    tab = bytearray(cuda.read(gp.value, 8 * 128))
                    slot = None
                    for i in range(16):
                        w = int.from_bytes(tab[64 * i:64 * i + 8], "little")
                        if w == eid + 1 or (w == 0 and slot is None):
                            slot = i
                            if w == eid + 1:
                                break
                    words = ([eid + 1, size, len(addrs)] + addrs[:5] + [0] * 5)[:8]
                    tab[64 * slot:64 * slot + 64] = pack_vals(words, "u64")
                    cuda.check(cuda.cuMemcpyHtoD_v2(gp.value, bytes(tab), len(tab)), "fabric")
            elif d == "append":
                m = re.match(r"(\w+)\s+\.(\w+)\s*=\s*(\{.*\})\s*$", body, re.S)
                b = bufs[m.group(1)]
                b.data += pack_vals([parse_value(v, m.group(2)) for v in split_list(m.group(3))], m.group(2))
            elif d == "copyglobal":
                # .copyglobal SYMBOL = BUF;  the buffer's current bytes into a module variable (e.g. a .const one)
                m = re.match(r"(\w+)\s*=\s*(\w+)\s*$", body)
                if not m:
                    raise Unsupported("copyglobal syntax")
                gp, gs = ctypes.c_uint64(), ctypes.c_size_t()
                cuda.check(cuda.cuModuleGetGlobal_v2(ctypes.byref(gp), ctypes.byref(gs), mod, m.group(1).encode()),
                           "cuModuleGetGlobal " + m.group(1))
                b = bufs[m.group(2)]
                data = cuda.read(b.ptr, len(b.data)) if b.ptr is not None else bytes(b.data)
                data = data[:gs.value]
                cuda.check(cuda.cuMemcpyHtoD_v2(gp.value, data, len(data)), "copyglobal")
            elif d == "patch":
                m = re.match(r"(\w+)\s+\.(\w+)\s*@\s*(\w+)\s*=\s*(\{.*\})\s*$", body, re.S)
                name, ty, off, init = m.groups()
                b = bufs[name]
                data = pack_vals([parse_value(v, ty) for v in split_list(init)], ty)
                o = int(off, 0) * SIZES[ty]
                if b.ptr is None:
                    if len(b.data) < o + len(data):
                        b.data += bytes(o + len(data) - len(b.data))
                    b.data[o:o + len(data)] = data
                else:
                    cuda.check(cuda.cuMemcpyHtoD_v2(b.ptr + o, bytes(data), len(data)), "patch")
            elif d in ("launch", "cooplaunch"):
                name, grid, block, shared, args = parse_launch(body)
                fn = ctypes.c_void_p()
                cuda.check(cuda.cuModuleGetFunction(ctypes.byref(fn), mod, name.encode()), "cuModuleGetFunction " + name)
                ptys = kernel_params(module, name)
                holders = []
                for i, a in enumerate(args):
                    if a in bufs:
                        b = bufs[a]
                        if b.ptr is None:
                            b.ptr = cuda.alloc(bytes(b.data))
                        v = b.ptr.to_bytes(8, "little")
                    elif a.startswith("@") and a[1:] in bufs and i < len(ptys) and ptys[i][1] is not None:
                        # @BUF: an array parameter (a struct passed by value) holding the buffer's current bytes
                        b = bufs[a[1:]]
                        n = ptys[i][1] * SIZES.get(ptys[i][0], 1)
                        v = (cuda.read(b.ptr, len(b.data)) if b.ptr is not None else bytes(b.data))[:n].ljust(n, b"\0")
                    elif i < len(ptys) and ptys[i][1] is not None:
                        # an array parameter (a struct passed by value): {e0, e1, ...} of the element type, the
                        # rest zero
                        ty, n = ptys[i]
                        if ty not in SIZES:
                            raise Unsupported("array param " + a[:40])
                        # a single value: the first element (the rest zero)
                        els = split_list(a) if a.startswith("{") else [a]
                        if len(els) > n:
                            raise Unsupported("array param: %d elements for %d" % (len(els), n))
                        v = b"".join(parse_value(e, ty).to_bytes(SIZES[ty], "little") for e in els)
                        v = v.ljust(n * SIZES[ty], b"\0")
                    else:
                        ty = ptys[i][0] if i < len(ptys) else "u64"
                        if ty not in SIZES:
                            raise Unsupported("param type " + ty)
                        v = parse_value(a, ty).to_bytes(SIZES[ty], "little").ljust(16, b"\0")
                    holders.append(ctypes.create_string_buffer(bytes(v), max(len(v), 16)))
                arr = (ctypes.c_void_p * max(len(holders), 1))(*[ctypes.cast(h, ctypes.c_void_p) for h in holders])
                r = cuda.cuLaunchKernel(fn, grid[0], grid[1], grid[2], block[0], block[1], block[2], shared, None,
                                        arr, None)
                if r != 0 or cuda.cuCtxSynchronize() != 0:
                    if checks:  # an .expect before the failed launch differed
                        return {"status": "FAIL", "detail": "; ".join(checks)[-1500:]}
                    return {"status": "LAUNCH", "detail": "%s (CUresult %d): %s" % (name, r, cuda.last_error()[-1500:])}
            elif d == "expect":
                m = re.match(r"(\w+)\s+\.(\w+)\s*(?:@\s*(\w+))?\s*((?:\.(?:anynan|tol\s+[\w.+-]+\s+[\w.+-]+\s+[\w.+-]+)\s*)*)"
                             r"=\s*(\{.*\})\s*$", body, re.S)
                if not m:
                    raise Unsupported("expect syntax")
                name, ty, off, mods, init = m.groups()
                anynan, tol = parse_expect_mods(mods)
                want = [parse_value(v, ty) for v in split_list(init)]
                o = int(off, 0) * SIZES[ty] if off else 0
                n = len(want) * SIZES[ty]
                if name in bufs:
                    b = bufs[name]
                    got = cuda.read(b.ptr, n + o)[o:] if b.ptr is not None else bytes(b.data[o:o + n])
                else:
                    gp, gs = ctypes.c_uint64(), ctypes.c_size_t()
                    cuda.check(cuda.cuModuleGetGlobal_v2(ctypes.byref(gp), ctypes.byref(gs), mod, name.encode()),
                               "cuModuleGetGlobal " + name)
                    got = cuda.read(gp.value + o, n)
                gv = [int.from_bytes(got[i * SIZES[ty]:(i + 1) * SIZES[ty]], "little") for i in range(len(want))]
                nexp += 1
                if (anynan or tol) and ty in FLOAT_TYPES:
                    # .anynan: an expected NaN matches any NaN (the ISA leaves the payload unspecified);
                    # .tol: the ISA's error bound of an .approx instruction (see expect_ok)
                    gv = [w if expect_ok(g, w, ty, anynan, tol) else g for g, w in zip(gv, want)]
                if gv != want:
                    bad = [(i, hex(g), hex(w)) for i, (g, w) in enumerate(zip(gv, want)) if g != w]
                    if os.environ.get("PTXCONF_DUMP"):  # every differing element (index, got, expected) on stderr
                        sys.stderr.write("%s %s\n" % (name, bad))
                    if FAST and all(close(g, w, ty) for g, w in zip(gv, want) if g != w):
                        approx.append("%s: %d/%d within %d ulp, first %s" % (name, len(bad), len(want), ULP, bad[:2]))
                        if ty not in FLOAT_TYPES:
                            approx_int = True
                        continue
                    worst = ""
                    if FAST:
                        far = [(i, hex(g), hex(w)) for i, (g, w) in enumerate(zip(gv, want)) if g != w and not close(g, w, ty)]
                        mu = max(ulps(g, w, ty) for g, w in zip(gv, want) if g != w and not close(g, w, ty))
                        worst = " (%d beyond tolerance, max %s ulp, first %s)" % (
                            len(far), mu if mu < 1 << 62 else "NaN", far[:3])
                    checks.append("%s: %d/%d differ, first %s%s" % (name, len(bad), len(want), bad[:4], worst))
    except Unsupported as e:
        return {"status": "UNSUPPORTED", "detail": str(e)}
    except (KeyError, AttributeError, ValueError, RuntimeError) as e:
        return {"status": "HARNESS" if not isinstance(e, RuntimeError) else "LAUNCH", "detail": repr(e)[-800:]}
    if checks:
        return {"status": "FAIL", "detail": "; ".join(checks)[-1500:]}
    if approx:
        return {"status": "APPROX?" if approx_int else "APPROX", "detail": "; ".join(approx)[-1500:]}
    return {"status": "PASS", "detail": "%d expects" % nexp}


def child(path, lib, timeout, env):
    try:
        r = subprocess.run([sys.executable, os.path.abspath(__file__), "--one", path, "--lib", lib],
                           capture_output=True, text=True, timeout=timeout, env=env)
    except subprocess.TimeoutExpired:
        return {"status": "TIMEOUT", "detail": "> %ds" % timeout}
    for line in reversed(r.stdout.splitlines()):
        if line.startswith("{"):
            try:
                return json.loads(line)
            except ValueError:
                pass
    return {"status": "CRASH", "detail": (r.stdout + r.stderr)[-800:]}


def collect(paths, k):
    out = []
    for p in paths:
        if os.path.isdir(p):
            out += sorted(os.path.join(p, f) for f in os.listdir(p) if f.endswith(".ptx"))
        else:
            out.append(p)
    return [p for p in out if not k or any(s in p for s in k)]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="*")
    ap.add_argument("--lib", default=DEFAULT_LIB)
    ap.add_argument("--backend", default="agx")
    ap.add_argument("--one")
    ap.add_argument("--json")
    ap.add_argument("-j", type=int, default=os.cpu_count())
    ap.add_argument("-k", action="append")
    ap.add_argument("--timeout", type=int, default=300)
    ap.add_argument("-v", action="store_true")
    ap.add_argument("--fp-mode", choices=["strict", "fast"], default="strict")
    ap.add_argument("--ulp", type=int, default=4)
    a = ap.parse_args()
    sibling = os.path.normpath(os.path.join(HERE, "..", "..", "..", "..", "llvm-project", "build", "bin",
                                            "llvm-air2agx"))
    if a.one:
        # run directly (not as a child, whose environment already names the backend): --backend picks it
        os.environ.setdefault("ZLUDA_METAL_BACKEND", a.backend)
        os.environ.setdefault("ZLUDA_FP_MODE", a.fp_mode)
        global FAST
        FAST = os.environ["ZLUDA_FP_MODE"] == "fast"
        if "ZLUDA_AGX_AIR2AGX" not in os.environ and os.path.exists(sibling):
            os.environ["ZLUDA_AGX_AIR2AGX"] = sibling
        # the translator recurses deeply: run on a thread with a large stack
        import threading
        out = {}

        def body():
            try:
                out["r"] = run_program(a.one, a.lib)
            except Unsupported as e:
                out["r"] = {"status": "UNSUPPORTED", "detail": str(e)}
            except Exception as e:  # noqa: BLE001
                out["r"] = {"status": "HARNESS", "detail": repr(e)[-800:]}
        threading.stack_size(512 << 20)
        t = threading.Thread(target=body)
        t.start()
        t.join()
        print(json.dumps(out.get("r", {"status": "CRASH", "detail": "no result"})))
        sys.stdout.flush()
        os._exit(0)
    env = dict(os.environ, ZLUDA_METAL_BACKEND=a.backend, ZLUDA_FP_MODE=a.fp_mode, ZLUDA_PTXCONF_ULP=str(a.ulp))
    # a sibling llvm-project checkout's build (the AGX backend's fork)
    if "ZLUDA_AGX_AIR2AGX" not in env and os.path.exists(sibling):
        env["ZLUDA_AGX_AIR2AGX"] = sibling
    files = collect(a.paths, a.k)
    results = {}
    with cf.ThreadPoolExecutor(a.j) as ex:
        futs = {ex.submit(child, f, a.lib, a.timeout, env): f for f in files}
        for fu in cf.as_completed(futs):
            f = futs[fu]
            results[f] = fu.result()
            r = results[f]
            why = MODEL_DIFFS.get(os.path.basename(f))
            if why and r["status"] == "FAIL":
                r["status"] = "MODEL"
                r["detail"] = why + "; " + r["detail"]
            if a.v or r["status"] not in ("PASS",):
                print("%-11s %s  %s" % (r["status"], os.path.relpath(f), r["detail"].replace("\n", " ")[:300]),
                      flush=True)
    counts = {}
    for r in results.values():
        counts[r["status"]] = counts.get(r["status"], 0) + 1
    print("----", ", ".join("%s %d" % kv for kv in sorted(counts.items())), "of", len(results))
    if a.json:
        json.dump({os.path.relpath(k): v for k, v in sorted(results.items())}, open(a.json, "w"), indent=1)


if __name__ == "__main__":
    main()
