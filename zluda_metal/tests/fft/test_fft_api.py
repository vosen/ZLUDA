#!/usr/bin/env python3
"""ZLUDA's cuFFT (src/fft.rs: MLIR kernels on the AGX backend) against numpy.fft.

Each case calls the cufft* entry points of libzluda_metal.so through ctypes with random data and compares the
result with numpy's (float64): max |got - want| / max |want| within 1e-5 * log2(n) (single) or 1e-12 (double).
Cases: C2C / Z2Z forward and inverse, R2C / C2R / D2Z / Z2D, 1D / 2D / 3D, batches, Stockham lengths (radices 2
to 16) and Bluestein lengths (large prime factors), in-place transforms, cufftPlanMany's advanced layout, the
cufftCreate / cufftMakePlan* path, work size queries and argument errors.

  test_fft_api.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import math
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_int, c_void_p, c_size_t = ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t
R2C, C2R, C2C, D2Z, Z2D, Z2Z = 0x2a, 0x2c, 0x29, 0x6a, 0x6c, 0x69
FWD, INV = -1, 1
rng = np.random.default_rng(7)
CASES = []


def case(f):
    CASES.append(f)
    return f


class Fft:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = self.cu.l
        for f in ("cufftExecC2C", "cufftExecZ2Z", "cufftExecR2C", "cufftExecD2Z", "cufftExecC2R", "cufftExecZ2D"):
            dirn = [c_int] if f.endswith(("C2C", "Z2Z")) else []
            getattr(self.l, f).argtypes = [c_int, ctypes.c_uint64, ctypes.c_uint64] + dirn

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def dev(self, a, extra=0):
        b = np.ascontiguousarray(a).tobytes() + bytes(extra)
        return self.cu.alloc(b)

    def get(self, p, dtype, n):
        return np.frombuffer(self.cu.read(p, n * np.dtype(dtype).itemsize), dtype=dtype).copy()

    def plan(self, dims, ty, batch=1):
        h = c_int()
        if len(dims) == 1:
            r = self.l.cufftPlan1d(ctypes.byref(h), dims[0], ty, batch)
        elif len(dims) == 2 and batch == 1:
            r = self.l.cufftPlan2d(ctypes.byref(h), dims[0], dims[1], ty)
        elif len(dims) == 3 and batch == 1:
            r = self.l.cufftPlan3d(ctypes.byref(h), dims[0], dims[1], dims[2], ty)
        else:
            n = (c_int * len(dims))(*dims)
            r = self.l.cufftPlanMany(ctypes.byref(h), len(dims), n, None, 1, 0, None, 1, 0, ty, batch)
        self.ok(r, "cufftPlan")
        return h.value

    def destroy(self, h):
        self.ok(self.l.cufftDestroy(h), "cufftDestroy")


def rel(got, want):
    got, want = np.asarray(got), np.asarray(want)
    den = max(float(np.max(np.abs(want))), 1e-30)
    return float(np.max(np.abs(got - want)) / den)


def tol(double, n):
    return 1e-12 if double else 2e-6 * max(1.0, math.log2(max(n, 2)))


def crand(shape, double):
    a = rng.standard_normal(shape) + 1j * rng.standard_normal(shape)
    return a.astype(np.complex128 if double else np.complex64)


def rrand(shape, double):
    return rng.standard_normal(shape).astype(np.float64 if double else np.float32)


def c2c(f, dims, batch, double, direction, in_place=False):
    ty = Z2Z if double else C2C
    x = crand((batch,) + tuple(dims), double)
    h = f.plan(list(dims), ty, batch)
    pi = f.dev(x)
    po = pi if in_place else f.dev(np.zeros_like(x))
    ex = f.l.cufftExecZ2Z if double else f.l.cufftExecC2C
    f.ok(ex(h, pi, po, direction), "exec")
    got = f.get(po, x.dtype, x.size).reshape(x.shape)
    axes = tuple(range(1, len(dims) + 1))
    want = np.fft.fftn(x.astype(np.complex128), axes=axes)
    if direction == INV:
        want = np.fft.ifftn(x.astype(np.complex128), axes=axes) * np.prod(dims)
    f.destroy(h)
    e = rel(got, want)
    assert e < tol(double, int(np.prod(dims))), "relative error %g" % e


def r2c(f, dims, batch, double, in_place=False):
    ty = D2Z if double else R2C
    x = rrand((batch,) + tuple(dims), double)
    h = f.plan(list(dims), ty, batch)
    half = dims[-1] // 2 + 1
    cdt = np.complex128 if double else np.complex64
    oshape = (batch,) + tuple(dims[:-1]) + (half,)
    if in_place:
        # the real input padded to 2 (n / 2 + 1) in the last dimension
        pad = np.zeros((batch,) + tuple(dims[:-1]) + (2 * half,), dtype=x.dtype)
        pad[..., :dims[-1]] = x
        pi = po = f.dev(pad)
    else:
        pi = f.dev(x)
        po = f.dev(np.zeros(oshape, cdt))
    ex = f.l.cufftExecD2Z if double else f.l.cufftExecR2C
    f.ok(ex(h, pi, po), "exec")
    got = f.get(po, cdt, int(np.prod(oshape))).reshape(oshape)
    want = np.fft.rfftn(x.astype(np.float64), axes=tuple(range(1, len(dims) + 1)))
    f.destroy(h)
    e = rel(got, want)
    assert e < tol(double, int(np.prod(dims))), "relative error %g" % e


def c2r(f, dims, batch, double, in_place=False, junk_imag=False):
    ty = Z2D if double else C2R
    rdt = np.float64 if double else np.float32
    axes = tuple(range(1, len(dims) + 1))
    # a Hermitian spectrum: the transform of real data
    spec = np.fft.rfftn(rng.standard_normal((batch,) + tuple(dims)), axes=axes)
    cdt = np.complex128 if double else np.complex64
    if junk_imag:
        # imaginary parts on the DC and Nyquist bins are ignored (as by numpy's irfft)
        spec[..., 0] += 3j
        if dims[-1] % 2 == 0:
            spec[..., -1] -= 5j
    spec = spec.astype(cdt)
    h = f.plan(list(dims), ty, batch)
    half = dims[-1] // 2 + 1
    if in_place:
        pi = po = f.dev(spec)
        oshape = (batch,) + tuple(dims[:-1]) + (2 * half,)
    else:
        pi = f.dev(spec)
        oshape = (batch,) + tuple(dims)
        po = f.dev(np.zeros(oshape, rdt))
    ex = f.l.cufftExecZ2D if double else f.l.cufftExecC2R
    f.ok(ex(h, pi, po), "exec")
    got = f.get(po, rdt, int(np.prod(oshape))).reshape(oshape)[..., :dims[-1]]
    want = np.fft.irfftn(spec.astype(np.complex128), s=dims, axes=axes) * np.prod(dims)
    f.destroy(h)
    e = rel(got, want)
    assert e < tol(double, int(np.prod(dims))), "relative error %g" % e


# --------------------------------------------------------------------------------------------------- cases

LENGTHS = [1, 2, 3, 4, 5, 7, 8, 11, 13, 16, 17, 30, 60, 64, 97, 100, 128, 210, 256, 243, 1000, 1024, 4096, 2 * 31]


@case
def c2c_1d_lengths(f):
    for n in LENGTHS:
        c2c(f, [n], 2, False, FWD)


@case
def c2c_1d_inverse(f):
    for n in (8, 12, 97, 1000):
        c2c(f, [n], 3, False, INV)


@case
def c2c_1d_in_place(f):
    for n in (64, 60, 37):
        c2c(f, [n], 2, False, FWD, in_place=True)


@case
def z2z_1d(f):
    for n in (1, 16, 30, 97, 512):
        c2c(f, [n], 2, True, FWD)
        c2c(f, [n], 1, True, INV)


@case
def c2c_2d_3d(f):
    c2c(f, [8, 16], 1, False, FWD)
    c2c(f, [12, 10], 1, False, INV)
    c2c(f, [17, 8], 2, False, FWD)
    c2c(f, [4, 6, 8], 1, False, FWD)
    c2c(f, [5, 3, 19], 2, False, INV)
    c2c(f, [16, 16], 1, True, FWD)


@case
def r2c_1d(f):
    for n in (2, 8, 9, 15, 64, 97, 100, 1000):
        r2c(f, [n], 3, False)
    r2c(f, [64], 2, True)
    r2c(f, [30], 1, True)


@case
def r2c_in_place(f):
    r2c(f, [64], 2, False, in_place=True)
    r2c(f, [8, 10], 1, False, in_place=True)


@case
def c2r_1d(f):
    for n in (2, 8, 9, 15, 64, 97, 100, 1000):
        c2r(f, [n], 3, False)
    c2r(f, [64], 2, True)
    c2r(f, [31], 1, True)


@case
def c2r_in_place(f):
    c2r(f, [64], 2, False, in_place=True)


@case
def real_2d_3d(f):
    r2c(f, [8, 16], 1, False)
    r2c(f, [6, 9], 2, False)
    r2c(f, [4, 5, 6], 1, False)
    c2r(f, [8, 16], 1, False)
    c2r(f, [7, 9], 2, False)
    c2r(f, [4, 6, 5], 1, False)
    r2c(f, [8, 8], 1, True)
    c2r(f, [8, 8], 1, True)


@case
def real_half_length(f):
    """even last lengths run as complex transforms of half the length: the half a Bluestein length (34, 2018), one
    (2), at the threadgroup-memory limit (4096) and past it (8192), with another axis, in place, in double, and
    C2R input with imaginary parts on the DC and Nyquist bins"""
    for dims, batch, double in (([34], 2, False), ([2018], 1, False), ([2], 5, False), ([4096], 1, False),
                                ([8192], 1, True), ([6, 34], 2, False), ([5, 3, 8], 1, True), ([2048], 2, True)):
        r2c(f, dims, batch, double)
        c2r(f, dims, batch, double)
        c2r(f, dims, batch, double, junk_imag=True)
    r2c(f, [34], 2, False, in_place=True)
    c2r(f, [34], 2, False, in_place=True)
    r2c(f, [6, 10], 1, True, in_place=True)
    c2r(f, [6, 10], 1, True, in_place=True, junk_imag=True)
    c2r(f, [9], 2, False, junk_imag=True)
    # strided real data (stride 3, distance 50) both ways, the spectrum with stride 2, distance 20
    n, batch = 16, 3
    x = rrand((batch, 50), False)
    nn, ie, oe = (c_int * 1)(n), (c_int * 1)(50), (c_int * 1)(20)
    hf, hb = c_int(), c_int()
    f.ok(f.l.cufftPlanMany(ctypes.byref(hf), 1, nn, ie, 3, 50, oe, 2, 20, R2C, batch), "plan R2C")
    f.ok(f.l.cufftPlanMany(ctypes.byref(hb), 1, nn, oe, 2, 20, ie, 3, 50, C2R, batch), "plan C2R")
    pi, ps = f.dev(x), f.dev(np.zeros(20 * batch, np.complex64))
    f.ok(f.l.cufftExecR2C(hf.value, pi, ps), "R2C")
    spec = f.get(ps, np.complex64, 20 * batch).reshape(batch, 20)[:, 0:2 * (n // 2 + 1):2]
    want = np.fft.rfft(x[:, 0:3 * n:3].astype(np.float64), axis=1)
    assert rel(spec, want) < 1e-5, rel(spec, want)
    po = f.dev(np.zeros((batch, 50), np.float32))
    f.ok(f.l.cufftExecC2R(hb.value, ps, po), "C2R")
    back = f.get(po, np.float32, 50 * batch).reshape(batch, 50)[:, 0:3 * n:3]
    assert rel(back, n * x[:, 0:3 * n:3]) < 1e-5, rel(back, n * x[:, 0:3 * n:3])
    f.destroy(hf.value)
    f.destroy(hb.value)


@case
def plan_many_advanced(f):
    # 1D transforms of length 16 over the columns of a 16 x 5 row-major array (stride 5, distance 1), into a
    # padded output (stride 2, distance 40)
    n, batch = 16, 5
    x = crand((n, batch), False)
    h = c_int()
    nn = (c_int * 1)(n)
    ie = (c_int * 1)(n)
    oe = (c_int * 1)(20)
    f.ok(f.l.cufftPlanMany(ctypes.byref(h), 1, nn, ie, batch, 1, oe, 2, 40, C2C, batch), "cufftPlanMany")
    pi = f.dev(x)
    po = f.dev(np.zeros(40 * batch, np.complex64))
    f.ok(f.l.cufftExecC2C(h.value, pi, po, FWD), "exec")
    got = f.get(po, np.complex64, 40 * batch).reshape(batch, 40)[:, 0:2 * n:2]
    want = np.fft.fft(x.astype(np.complex128), axis=0).T
    f.destroy(h.value)
    assert rel(got, want) < 1e-5, rel(got, want)


@case
def plan_many_2d_embed(f):
    # 2D R2C of 6 x 8 inside a 6 x 10 real embedding, batch 2, distance 70
    dims, batch = (6, 8), 2
    x = rrand((batch, 7, 10), False)
    h = c_int()
    nn = (c_int * 2)(*dims)
    ie = (c_int * 2)(7, 10)
    oe = (c_int * 2)(6, 5)
    f.ok(f.l.cufftPlanMany(ctypes.byref(h), 2, nn, ie, 1, 70, oe, 1, 30, R2C, batch), "cufftPlanMany")
    pi = f.dev(x)
    po = f.dev(np.zeros(30 * batch, np.complex64))
    f.ok(f.l.cufftExecR2C(h.value, pi, po), "exec")
    got = f.get(po, np.complex64, 30 * batch).reshape(batch, 6, 5)
    want = np.fft.rfftn(x[:, :6, :8].astype(np.float64), axes=(1, 2))
    f.destroy(h.value)
    assert rel(got, want) < 1e-5, rel(got, want)


@case
def create_make_plan(f):
    h = c_int()
    f.ok(f.l.cufftCreate(ctypes.byref(h)), "cufftCreate")
    ws = c_size_t()
    f.ok(f.l.cufftMakePlan1d(h.value, 100, C2C, 4, ctypes.byref(ws)), "cufftMakePlan1d")
    assert ws.value > 0
    ws2 = c_size_t()
    f.ok(f.l.cufftGetSize(h.value, ctypes.byref(ws2)), "cufftGetSize")
    assert ws2.value == ws.value
    est = c_size_t()
    f.ok(f.l.cufftEstimate1d(100, C2C, 4, ctypes.byref(est)), "cufftEstimate1d")
    assert est.value == ws.value
    x = crand((4, 100), False)
    pi = f.dev(x)
    f.ok(f.l.cufftExecC2C(h.value, pi, pi, FWD), "exec")
    got = f.get(pi, np.complex64, 400).reshape(4, 100)
    assert rel(got, np.fft.fft(x.astype(np.complex128), axis=1)) < 1e-5
    # a second plan for the same handle is refused
    assert f.l.cufftMakePlan1d(h.value, 100, C2C, 4, ctypes.byref(ws)) != 0
    f.ok(f.l.cufftSetStream(h.value, None), "cufftSetStream")
    f.destroy(h.value)


@case
def make_plan_forms(f):
    """cufftCreate + MakePlan2d / 3d / Many / Many64 (work sizes against GetSize, Estimate*, GetSize*), a caller's
    work area with auto allocation off"""
    P = ctypes.POINTER(c_size_t)
    ll = ctypes.c_longlong
    forms = [
        ("2d", (12, 20), C2C, 1),
        ("3d", (4, 6, 10), Z2Z, 1),
        ("many", (16, 9), R2C, 3),
        ("many64", (30,), D2Z, 5),
        ("many", (8, 8, 8), C2C, 2),
    ]
    for form, dims, ty, batch in forms:
        h = c_int()
        f.ok(f.l.cufftCreate(ctypes.byref(h)), "cufftCreate")
        f.ok(f.l.cufftSetAutoAllocation(h.value, 0), "cufftSetAutoAllocation")
        ws, est, gs = c_size_t(), c_size_t(), c_size_t()
        rank = len(dims)
        n = (c_int * rank)(*dims)
        n64 = (ll * rank)(*dims)
        if form == "2d":
            f.ok(f.l.cufftGetSize2d(h.value, dims[0], dims[1], ty, ctypes.byref(gs)), "GetSize2d")
            f.ok(f.l.cufftMakePlan2d(h.value, dims[0], dims[1], ty, ctypes.byref(ws)), "MakePlan2d")
            f.ok(f.l.cufftEstimate2d(dims[0], dims[1], ty, ctypes.byref(est)), "Estimate2d")
        elif form == "3d":
            f.ok(f.l.cufftGetSize3d(h.value, *dims, ty, ctypes.byref(gs)), "GetSize3d")
            f.ok(f.l.cufftMakePlan3d(h.value, *dims, ty, ctypes.byref(ws)), "MakePlan3d")
            f.ok(f.l.cufftEstimate3d(*dims, ty, ctypes.byref(est)), "Estimate3d")
        elif form == "many":
            f.ok(f.l.cufftGetSizeMany(h.value, rank, n, None, 1, 0, None, 1, 0, ty, batch, ctypes.byref(gs)),
                 "GetSizeMany")
            f.ok(f.l.cufftMakePlanMany(h.value, rank, n, None, 1, 0, None, 1, 0, ty, batch, ctypes.byref(ws)),
                 "MakePlanMany")
            f.ok(f.l.cufftEstimateMany(rank, n, None, 1, 0, None, 1, 0, ty, batch, ctypes.byref(est)), "EstimateMany")
        else:
            f.l.cufftGetSizeMany64.argtypes = [c_int, c_int, ctypes.c_void_p, c_void_p, ll, ll, c_void_p, ll, ll, c_int,
                                               ll, P]
            f.l.cufftMakePlanMany64.argtypes = f.l.cufftGetSizeMany64.argtypes
            f.ok(f.l.cufftGetSizeMany64(h.value, rank, n64, None, 1, 0, None, 1, 0, ty, batch, ctypes.byref(gs)),
                 "GetSizeMany64")
            f.ok(f.l.cufftMakePlanMany64(h.value, rank, n64, None, 1, 0, None, 1, 0, ty, batch, ctypes.byref(ws)),
                 "MakePlanMany64")
            f.ok(f.l.cufftEstimateMany(rank, n, None, 1, 0, None, 1, 0, ty, batch, ctypes.byref(est)), "EstimateMany")
        g2 = c_size_t()
        f.ok(f.l.cufftGetSize(h.value, ctypes.byref(g2)), "GetSize")
        assert g2.value == ws.value > 0, (form, g2.value, ws.value)
        # estimates bound the plan's size from above
        assert est.value >= ws.value and gs.value >= ws.value, (form, est.value, gs.value, ws.value)
        area = f.dev(np.zeros(ws.value, np.uint8))
        f.ok(f.l.cufftSetWorkArea(h.value, c_void_p(area)), "SetWorkArea")
        double = ty in (Z2Z, D2Z)
        x = (crand if ty in (C2C, Z2Z) else rrand)((batch,) + dims, double)
        axes = tuple(range(1, rank + 1))
        pi = f.dev(x)
        if ty in (C2C, Z2Z):
            po = f.dev(np.zeros_like(x))
            f.ok((f.l.cufftExecZ2Z if double else f.l.cufftExecC2C)(h.value, pi, po, FWD), "exec")
            want = np.fft.fftn(x.astype(np.complex128), axes=axes)
            cdt = x.dtype
        else:
            cdt = np.complex128 if double else np.complex64
            want = np.fft.rfftn(x.astype(np.float64), axes=axes)
            po = f.dev(np.zeros(want.shape, cdt))
            f.ok((f.l.cufftExecD2Z if double else f.l.cufftExecR2C)(h.value, pi, po), "exec")
        got = f.get(po, cdt, want.size).reshape(want.shape)
        f.destroy(h.value)
        e = rel(got, want)
        assert e < tol(double, int(np.prod(dims))), "%s: relative error %g" % (form, e)
    # sizes of bad requests
    ws = c_size_t()
    assert f.l.cufftEstimate2d(0, 4, C2C, ctypes.byref(ws)) == 8
    assert f.l.cufftEstimate1d(4, 0x77, 1, ctypes.byref(ws)) == 3
    assert f.l.cufftGetSize2d(987654, 4, 4, C2C, ctypes.byref(ws)) == 1
    v = c_int()
    for ty in (0, 1, 2):
        f.ok(f.l.cufftGetProperty(ty, ctypes.byref(v)), "GetProperty")
    assert f.l.cufftGetProperty(5, ctypes.byref(v)) != 0


@case
def errors(f):
    h = c_int()
    assert f.l.cufftPlan1d(ctypes.byref(h), 0, C2C, 1) == 8  # CUFFT_INVALID_SIZE
    assert f.l.cufftPlan1d(ctypes.byref(h), 16, 0x77, 1) == 3  # CUFFT_INVALID_TYPE
    assert f.l.cufftDestroy(123456) == 1  # CUFFT_INVALID_PLAN
    hp = f.plan([16], C2C, 1)
    p = f.dev(np.zeros(16, np.complex64))
    assert f.l.cufftExecR2C(hp, p, p) == 3  # wrong type for the plan
    assert f.l.cufftExecC2C(hp, p, p, 0) == 4  # bad direction
    f.destroy(hp)
    v = c_int()
    f.ok(f.l.cufftGetVersion(ctypes.byref(v)), "cufftGetVersion")
    assert v.value >= 10000


@case
def smem_limits(f):
    """lengths around the one-launch (threadgroup memory) limits: 2048 (single), 1024 (double; in place up to 2048);
    radix orders and a radix-2 pass (the most butterflies)"""
    for n in (512, 2048, 2187, 2400, 3000, 3072, 4096, 4097, 4374, 8192):
        c2c(f, [n], 2, False, FWD)
    for n in (2 * 3 * 5 * 7 * 11, 13 * 16 * 4, 2 * 1024):
        c2c(f, [n], 3, False, INV)
    for n in (1024, 1025, 1100, 2000, 2048, 2049, 4096):
        c2c(f, [n], 1, True, INV)
    c2c(f, [2310], 2, True, FWD, in_place=True)
    # Bluestein whose power-of-two convolution fits (m = 2048 for n = 1009) and one whose does not
    c2c(f, [1009], 1, False, FWD)
    c2c(f, [1031], 1, True, FWD)


@case
def four_step(f):
    """f64 lengths beyond threadgroup memory as four steps (n1 x n2 in threadgroup memory around a twiddle and
    transpose): powers of two, mixed radices, uneven splits (8192 = 64 x 128), forward and inverse, in place, a
    batch, as a non-last axis (inner > 1) and the last of a 2-D one, real transforms of the half length, and f32
    forced through it (ZLUDA_FFT_FOUR=1)"""
    for n in (2304, 3072, 4096, 6000, 8192, 3 * 5 * 7 * 32):
        c2c(f, [n], 1, True, FWD)
    c2c(f, [4096], 3, True, INV)
    c2c(f, [16384], 1, True, INV, in_place=True)
    c2c(f, [4096, 3], 1, True, FWD)
    c2c(f, [2, 4608], 2, True, INV)
    r2c(f, [8192], 2, True)
    c2r(f, [10000], 1, True)
    os.environ["ZLUDA_FFT_FOUR"] = "1"
    try:
        for n in (64, 1000, 4096, 16384):
            c2c(f, [n], 2, False, FWD)
        c2c(f, [3000, 5], 1, False, INV)
    finally:
        del os.environ["ZLUDA_FFT_FOUR"]


@case
def in_place_stage_counts(f):
    # one pass (16), one launch in threadgroup memory (256), several passes (8192), Bluestein (17), 2-D (16 x 256)
    for dims in ([16], [256], [8192], [17], [16, 256]):
        c2c(f, dims, 2, False, FWD, in_place=True)


@case
def input_preserved(f):
    """an out-of-place C2C / Z2Z transform leaves its input as it was"""
    for n, double in ((256, False), (8192, False), (97, False), (64, True)):
        x = crand((3, n), double)
        h = f.plan([n], Z2Z if double else C2C, 3)
        pi, po = f.dev(x), f.dev(np.zeros_like(x))
        ex = f.l.cufftExecZ2Z if double else f.l.cufftExecC2C
        f.ok(ex(h, pi, po, FWD), "exec")
        assert np.array_equal(f.get(pi, x.dtype, x.size).reshape(x.shape), x), "input of length %d changed" % n
        f.destroy(h)


@case
def round_trip(f):
    """inverse(forward(x)) = n x, in place, single and double"""
    for n, double in ((1000, False), (2048, False), (17 * 19, False), (512, True)):
        x = crand((2, n), double)
        h = f.plan([n], Z2Z if double else C2C, 2)
        p = f.dev(x)
        ex = f.l.cufftExecZ2Z if double else f.l.cufftExecC2C
        f.ok(ex(h, p, p, FWD), "forward")
        f.ok(ex(h, p, p, INV), "inverse")
        e = rel(f.get(p, x.dtype, x.size).reshape(x.shape) / n, x)
        assert e < tol(double, n) * 2, "length %d: relative error %g" % (n, e)
        f.destroy(h)


@case
def multi_axis_smem(f):
    """non-last axes in threadgroup memory (inner > 1): up to 128 transforms one per workgroup (129 take the
    passes), more as g neighbours per workgroup (2 to 8, across the batch's and the outer axes' blocks, f64, in
    place)"""
    c2c(f, [64, 512], 1, False, FWD)
    c2c(f, [128, 64, 4], 2, False, INV)
    c2c(f, [32, 256], 1, True, FWD)
    c2c(f, [64, 128], 1, False, INV, in_place=True)
    c2c(f, [64, 48], 1, False, FWD)
    c2c(f, [96, 128], 1, False, FWD)
    c2c(f, [40, 129], 1, False, INV)
    c2c(f, [16, 32, 8], 2, False, INV)
    c2c(f, [32, 32], 1, True, FWD)
    r2c(f, [48, 64], 1, False)
    c2r(f, [64, 30], 1, False)


@case
def random_sweep(f):
    """random lengths (1 to 3000), batches, directions, precisions and placements (seeded)"""
    r = np.random.default_rng(11)
    for _ in range(24):
        n = int(r.integers(1, 3000))
        double = bool(r.integers(0, 4) == 0)
        c2c(f, [n], int(r.integers(1, 4)), double, FWD if r.integers(0, 2) else INV, in_place=bool(r.integers(0, 2)))
    for _ in range(8):
        dims = [int(r.integers(1, 40)) for _ in range(int(r.integers(2, 4)))]
        c2c(f, dims, 1, False, FWD)
        r2c(f, dims, 1, False)
        c2r(f, dims, 1, False)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    f = Fft(a.lib)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            c(f)
            npass += 1
            if a.v:
                print("PASS", c.__name__)
        except Exception as e:  # noqa: BLE001
            nfail += 1
            print("FAIL", c.__name__, e)
            if a.v:
                traceback.print_exc()
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
