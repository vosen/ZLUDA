#!/usr/bin/env python3
"""ZLUDA's cuFFT (src/fft.rs: MLIR kernels on the AGX backend) against numpy.fft references.

Each case makes a plan through the cufft* entry points of libzluda_metal.so (ctypes), runs it on random data and
compares with numpy's float64 transform: relative error max |got - want| / max |want| within a tolerance per
precision (f32 2e-6 * log2(n) + 1e-6, f64 1e-13 * log2(n)). Cases cover C2C / Z2Z both directions, R2C / D2Z,
C2R / Z2D, 1D / 2D / 3D, power-of-two, mixed-radix and prime lengths, batches, in-place transforms (cuFFT's
padded layout for real data) and cufftPlanMany's advanced layouts (stride, distance, embed).

  test_fft.py [--lib LIB] [-k SUBSTR] [-v]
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

c_int, c_void_p = ctypes.c_int, ctypes.c_void_p
R2C, C2R, C2C, D2Z, Z2D, Z2Z = 0x2A, 0x2C, 0x29, 0x6A, 0x6C, 0x69
FWD, INV = -1, 1
rng = np.random.default_rng(4321)


class Fft:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = self.cu.l

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def dev(self, a):
        return self.cu.alloc(np.ascontiguousarray(a).tobytes())

    def get(self, p, count, dt):
        return np.frombuffer(self.cu.read(p, count * np.dtype(dt).itemsize), dtype=dt).copy()

    def plan_many(self, dims, kind, batch, inembed=None, istride=1, idist=0, onembed=None, ostride=1, odist=0):
        h = c_int()
        n = (c_int * len(dims))(*dims)
        ie = (c_int * len(dims))(*inembed) if inembed else None
        oe = (c_int * len(dims))(*onembed) if onembed else None
        self.ok(self.l.cufftPlanMany(ctypes.byref(h), len(dims), n, ie, istride, idist, oe, ostride, odist, kind,
                                     batch), "cufftPlanMany")
        return h.value

    def destroy(self, h):
        self.ok(self.l.cufftDestroy(h), "cufftDestroy")

    def exec(self, h, kind, i, o, direction=FWD):
        name = {C2C: "C2C", Z2Z: "Z2Z", R2C: "R2C", D2Z: "D2Z", C2R: "C2R", Z2D: "Z2D"}[kind]
        f = getattr(self.l, "cufftExec" + name)
        if kind in (C2C, Z2Z):
            self.ok(f(h, c_void_p(i), c_void_p(o), direction), "cufftExec" + name)
        else:
            self.ok(f(h, c_void_p(i), c_void_p(o)), "cufftExec" + name)


def rel(got, want):
    got, want = np.asarray(got, np.complex128), np.asarray(want, np.complex128)
    den = max(np.max(np.abs(want)), 1e-30)
    return float(np.max(np.abs(got - want)) / den)


def tol(double, n):
    lg = max(1.0, math.log2(max(n, 2)))
    return 1e-13 * lg if double else 2e-6 * lg + 1e-6


CASES = []


def case(f):
    CASES.append(f)
    return f


def cplx(shape, double):
    a = rng.standard_normal(shape) + 1j * rng.standard_normal(shape)
    return a.astype(np.complex128 if double else np.complex64)


def real(shape, double):
    return rng.standard_normal(shape).astype(np.float64 if double else np.float32)


SIZES_1D = (1, 2, 3, 5, 6, 7, 8, 12, 16, 60, 64, 97, 128, 210, 256, 360, 600, 768, 1000, 1024, 1031, 2048, 3000, 4096, 6561, 16384)
SHAPES = ((4, 4), (16, 12), (64, 64), (5, 7), (128, 30), (2, 3, 4), (8, 16, 32), (9, 10, 11), (16, 200), (3, 8, 128), (16, 32, 8), (6, 100), (8, 16, 16))

for double in (False, True):
    ck, rk, ik = (Z2Z, D2Z, Z2D) if double else (C2C, R2C, C2R)
    tag = "z" if double else "c"
    for n in SIZES_1D:
        # (128 transforms of 600 / 768 / 1000 points: {s,d}fft_smix two per workgroup)
        for batch in ((1, 3) if n <= 1024 else (1,)) + ((128,) if n in (600, 768, 1000) else ()):
            @case
            def c2c_1d(f, n=n, batch=batch, double=double, ck=ck, name="%s2%s_1d_n%d_b%d" % (tag, tag, n, batch)):
                x = cplx((batch, n), double)
                h = f.plan_many([n], ck, batch)
                pi = f.dev(x)
                po = f.dev(np.zeros_like(x))
                f.exec(h, ck, pi, po, FWD)
                e = rel(f.get(po, x.size * 2, x.real.dtype).view(x.dtype).reshape(x.shape), np.fft.fft(x, axis=-1))
                f.exec(h, ck, po, pi, INV)
                e = max(e, rel(f.get(pi, x.size * 2, x.real.dtype).view(x.dtype).reshape(x.shape), x * n))
                f.destroy(h)
                return e, tol(double, n)

            @case
            def r2c_c2r_1d(f, n=n, batch=batch, double=double, rk=rk, ik=ik,
                           name="%s_r2c_c2r_1d_n%d_b%d" % (tag, n, batch)):
                x = real((batch, n), double)
                hf = f.plan_many([n], rk, batch)
                hi = f.plan_many([n], ik, batch)
                h = n // 2 + 1
                cdt = np.complex128 if double else np.complex64
                pi = f.dev(x)
                po = f.dev(np.zeros((batch, h), cdt))
                f.exec(hf, rk, pi, po)
                X = f.get(po, batch * h * 2, x.dtype).view(cdt).reshape(batch, h)
                e = rel(X, np.fft.rfft(x, axis=-1))
                pr = f.dev(np.zeros_like(x))
                f.exec(hi, ik, po, pr)
                e = max(e, rel(f.get(pr, x.size, x.dtype).reshape(x.shape), x * n))
                f.destroy(hf)
                f.destroy(hi)
                return e, tol(double, n)

    for n in (8, 60, 97, 1024):
        @case
        def c2c_in_place(f, n=n, double=double, ck=ck, name="%s2%s_in_place_n%d" % (tag, tag, n)):
            x = cplx((2, n), double)
            h = f.plan_many([n], ck, 2)
            p = f.dev(x)
            f.exec(h, ck, p, p, FWD)
            e = rel(f.get(p, x.size * 2, x.real.dtype).view(x.dtype).reshape(x.shape), np.fft.fft(x, axis=-1))
            f.destroy(h)
            return e, tol(double, n)

        @case
        def r2c_in_place(f, n=n, double=double, rk=rk, ik=ik, name="%s_r2c_c2r_in_place_n%d" % (tag, n)):
            # cuFFT's padded layout: 2 (n / 2 + 1) reals per row
            h = n // 2 + 1
            x = real((3, n), double)
            pad = np.zeros((3, 2 * h), x.dtype)
            pad[:, :n] = x
            cdt = np.complex128 if double else np.complex64
            hf = f.plan_many([n], rk, 3)
            hi = f.plan_many([n], ik, 3)
            p = f.dev(pad)
            f.exec(hf, rk, p, p)
            X = f.get(p, 3 * h * 2, x.dtype).view(cdt).reshape(3, h)
            e = rel(X, np.fft.rfft(x, axis=-1))
            f.exec(hi, ik, p, p)
            back = f.get(p, 3 * 2 * h, x.dtype).reshape(3, 2 * h)[:, :n]
            e = max(e, rel(back, x * n))
            f.destroy(hf)
            f.destroy(hi)
            return e, tol(double, n)

    for shape in SHAPES:
        @case
        def c2c_nd(f, shape=shape, double=double, ck=ck, name="%s2%s_%s" % (tag, tag, "x".join(map(str, shape)))):
            x = cplx((2,) + shape, double)
            h = f.plan_many(list(shape), ck, 2)
            pi = f.dev(x)
            po = f.dev(np.zeros_like(x))
            f.exec(h, ck, pi, po, FWD)
            axes = tuple(range(1, len(shape) + 1))
            e = rel(f.get(po, x.size * 2, x.real.dtype).view(x.dtype).reshape(x.shape), np.fft.fftn(x, axes=axes))
            f.exec(h, ck, po, po, INV)
            e = max(e, rel(f.get(po, x.size * 2, x.real.dtype).view(x.dtype).reshape(x.shape), x * np.prod(shape)))
            f.destroy(h)
            return e, tol(double, np.prod(shape))

        @case
        def r2c_nd(f, shape=shape, double=double, rk=rk, ik=ik,
                   name="%s_r2c_c2r_%s" % (tag, "x".join(map(str, shape)))):
            x = real(shape, double)
            cdt = np.complex128 if double else np.complex64
            hshape = shape[:-1] + (shape[-1] // 2 + 1,)
            hf = f.plan_many(list(shape), rk, 1)
            hi = f.plan_many(list(shape), ik, 1)
            pi = f.dev(x)
            po = f.dev(np.zeros(hshape, cdt))
            f.exec(hf, rk, pi, po)
            X = f.get(po, int(np.prod(hshape)) * 2, x.dtype).view(cdt).reshape(hshape)
            e = rel(X, np.fft.rfftn(x))
            pr = f.dev(np.zeros_like(x))
            f.exec(hi, ik, po, pr)
            e = max(e, rel(f.get(pr, x.size, x.dtype).reshape(x.shape), x * np.prod(shape)))
            f.destroy(hf)
            f.destroy(hi)
            return e, tol(double, np.prod(shape))

    @case
    def advanced_1d(f, double=double, ck=ck, name="%s2%s_advanced_stride_dist" % (tag, tag)):
        # 5 transforms of 48, interleaved: element j of transform b at j * 5 + b (stride 5, dist 1); out to
        # stride 1, dist 50
        n, b = 48, 5
        x = cplx((n, b), double)
        h = f.plan_many([n], ck, b, [n], b, 1, [50], 1, 50)
        pi = f.dev(x)
        po = f.dev(np.zeros(b * 50, x.dtype))
        f.exec(h, ck, pi, po, FWD)
        got = f.get(po, b * 50 * 2, x.real.dtype).view(x.dtype).reshape(b, 50)[:, :n]
        e = rel(got, np.fft.fft(x.T, axis=-1))
        f.destroy(h)
        return e, tol(double, n)

    for shape in ((16, 64), (5, 6, 32)):
        @case
        def r2c_in_place_nd(f, shape=shape, double=double, rk=rk, ik=ik,
                            name="%s_r2c_c2r_in_place_%s" % (tag, "x".join(map(str, shape)))):
            # cuFFT's padded layout in every row of the last axis, 2 batches
            n = shape[-1]
            h = n // 2 + 1
            x = real((2,) + shape, double)
            pad = np.zeros((2,) + shape[:-1] + (2 * h,), x.dtype)
            pad[..., :n] = x
            cdt = np.complex128 if double else np.complex64
            hf = f.plan_many(list(shape), rk, 2)
            hi = f.plan_many(list(shape), ik, 2)
            p = f.dev(pad)
            f.exec(hf, rk, p, p)
            X = f.get(p, pad.size, x.dtype).view(cdt).reshape((2,) + shape[:-1] + (h,))
            e = rel(X, np.fft.rfftn(x, axes=tuple(range(1, len(shape) + 1))))
            f.exec(hi, ik, p, p)
            back = f.get(p, pad.size, x.dtype).reshape(pad.shape)[..., :n]
            e = max(e, rel(back, x * np.prod(shape)))
            f.destroy(hf)
            f.destroy(hi)
            return e, tol(double, np.prod(shape))

    @case
    def advanced_r2c(f, double=double, rk=rk, name="%s_advanced_r2c_stride_dist" % tag):
        # 4 real transforms of 64, interleaved (stride 4, dist 1); the half spectra to stride 2, dist 70
        n, b = 64, 4
        x = real((n, b), double)
        cdt = np.complex128 if double else np.complex64
        h = f.plan_many([n], rk, b, [n], b, 1, [70], 2, 70)
        pi = f.dev(x)
        po = f.dev(np.zeros(b * 70, cdt))
        f.exec(h, rk, pi, po)
        got = f.get(po, b * 70 * 2, x.dtype).view(cdt).reshape(b, 70)[:, 0:2 * (n // 2 + 1):2]
        e = rel(got, np.fft.rfft(x.T, axis=-1))
        f.destroy(h)
        return e, tol(double, n)

    for dims, rd, re_, hd, hs, he in (((60,), 70, 70, 33, 1, 33), ((6, 20), 6 * 22 + 4, 22, 6 * 11 * 2, 2, 11),
                                         ((6, 15), 6 * 16 + 2, 16, 6 * 8 * 2, 2, 8)):
        @case
        def advanced_r2c_c2r_pad(f, dims=dims, rd=rd, re_=re_, hd=hd, hs=hs, he=he, double=double, rk=rk, ik=ik,
                                 name="%s_advanced_r2c_c2r_pad_%s" % (tag, "x".join(map(str, dims)))):
            # 3 transforms: the reals in padded rows (embed re_, dist rd), the half spectra at stride hs in rows of
            # he (dist hd); C2R back with the same layouts
            b, n = 3, dims[-1]
            h = n // 2 + 1
            rows = int(np.prod(dims[:-1]))
            cdt = np.complex128 if double else np.complex64
            x = real((b, rd), double)
            ie = list(dims[:-1]) + [re_]
            oe = list(dims[:-1]) + [he]
            hf = f.plan_many(list(dims), rk, b, ie, 1, rd, oe, hs, hd)
            hi = f.plan_many(list(dims), ik, b, oe, hs, hd, ie, 1, rd)
            xs = x[:, :rows * re_].reshape((b, rows, re_))[:, :, :n].reshape((b,) + dims)
            pi = f.dev(x)
            po = f.dev(np.zeros(b * hd, cdt))
            f.exec(hf, rk, pi, po)
            X = f.get(po, b * hd * 2, x.dtype).view(cdt).reshape(b, hd)[:, :rows * he * hs:hs]
            X = X.reshape((b, rows, he))[:, :, :h].reshape((b,) + dims[:-1] + (h,))
            e = rel(X, np.fft.rfftn(xs, axes=tuple(range(1, len(dims) + 1))))
            pr = f.dev(np.zeros_like(x))
            f.exec(hi, ik, po, pr)
            got = f.get(pr, x.size, x.dtype).reshape(x.shape)[:, :rows * re_].reshape((b, rows, re_))[:, :, :n]
            e = max(e, rel(got.reshape((b,) + dims), xs * np.prod(dims)))
            f.destroy(hf)
            f.destroy(hi)
            return e, tol(double, np.prod(dims))

    @case
    def advanced_2d_embed(f, double=double, ck=ck, name="%s2%s_advanced_2d_embed" % (tag, tag)):
        # 12 x 10 transforms inside 14 x 16 arrays, 2 of them, dist 14 * 16 + 3
        shape, emb, dist = (12, 10), (14, 16), 14 * 16 + 3
        x = cplx((2, dist), double)
        h = f.plan_many(list(shape), ck, 2, list(emb), 1, dist, list(emb), 1, dist)
        pi = f.dev(x)
        po = f.dev(np.zeros_like(x))
        f.exec(h, ck, pi, po, FWD)
        got = f.get(po, x.size * 2, x.real.dtype).view(x.dtype).reshape(2, dist)
        e = 0.0
        for b in range(2):
            a = x[b, :14 * 16].reshape(emb)[:12, :10]
            g = got[b, :14 * 16].reshape(emb)[:12, :10]
            e = max(e, rel(g, np.fft.fft2(a)))
        f.destroy(h)
        return e, tol(double, 120)


@case
def api(f, name="api"):
    # cufftCreate + MakePlan1d + GetSize + SetStream, plan errors
    h = c_int()
    f.ok(f.l.cufftCreate(ctypes.byref(h)), "cufftCreate")
    ws = ctypes.c_size_t()
    f.ok(f.l.cufftMakePlan1d(h, 256, C2C, 4, ctypes.byref(ws)), "cufftMakePlan1d")
    f.ok(f.l.cufftSetStream(h, None), "cufftSetStream")
    x = cplx((4, 256), False)
    pi = f.dev(x)
    po = f.dev(np.zeros_like(x))
    f.exec(h.value, C2C, pi, po, FWD)
    e = rel(f.get(po, x.size * 2, np.float32).view(np.complex64).reshape(x.shape), np.fft.fft(x, axis=-1))
    bad = f.l.cufftExecR2C(h, c_void_p(pi), c_void_p(po))
    f.destroy(h.value)
    gone = f.l.cufftExecC2C(h, c_void_p(pi), c_void_p(po), FWD)
    v = c_int()
    f.ok(f.l.cufftGetVersion(ctypes.byref(v)), "cufftGetVersion")
    if bad != 3 or gone != 1 or ws.value == 0 or v.value <= 0:
        return 1.0, 0.0
    return e, tol(False, 256)



for double in (False, True):
    for dims in ((96,), (16, 12)):
        @case
        def xt(f, double=double, dims=dims, name="xt_%s_%s" % ("d" if double else "s", "x".join(map(str, dims)))):
            """cufftXtMakePlanMany (64-bit sizes, embeds and cudaDataType_t types, as PyTorch plans) and cufftXtExec for
            C2C both ways, R2C and C2R; mixed precisions and real in with real out invalid"""
            ll = ctypes.c_longlong
            batch, rank = 3, len(dims)
            R, C = (1, 5) if double else (0, 4)
            cdt = np.complex128 if double else np.complex64
            hn = dims[:-1] + (dims[-1] // 2 + 1,)
            n_c = int(np.prod(dims))
            n_h = int(np.prod(hn))

            def plan(it, ot, et, ie, oe):
                h = c_int()
                f.ok(f.l.cufftCreate(ctypes.byref(h)), "cufftCreate")
                ws = ctypes.c_size_t()
                n = (ll * rank)(*dims)
                r = f.l.cufftXtMakePlanMany(h, rank, n, (ll * rank)(*ie), ll(1), ll(int(np.prod(ie))), it,
                                            (ll * rank)(*oe), ll(1), ll(int(np.prod(oe))), ot, ll(batch),
                                            ctypes.byref(ws), et)
                return h, r

            def xexec(h, i, o, d):
                f.ok(f.l.cufftXtExec(h, c_void_p(i), c_void_p(o), d), "cufftXtExec")

            e = 0.0
            x = cplx((batch,) + dims, double)
            h, r = plan(C, C, C, dims, dims)
            f.ok(r, "cufftXtMakePlanMany C2C")
            pi, po = f.dev(x), f.dev(np.zeros_like(x))
            xexec(h, pi, po, FWD)
            axes = tuple(range(1, rank + 1))
            e = max(e, rel(f.get(po, x.size * 2, x.real.dtype).view(cdt).reshape(x.shape), np.fft.fftn(x, axes=axes)))
            xexec(h, po, pi, INV)
            e = max(e, rel(f.get(pi, x.size * 2, x.real.dtype).view(cdt).reshape(x.shape), x * n_c))
            f.destroy(h.value)
            xr = real((batch,) + dims, double)
            h, r = plan(R, C, C, dims, hn)
            f.ok(r, "cufftXtMakePlanMany R2C")
            pr, ph = f.dev(xr), f.dev(np.zeros((batch, n_h), cdt))
            xexec(h, pr, ph, INV)  # the direction of a real transform is implied
            X = f.get(ph, batch * n_h * 2, xr.dtype).view(cdt).reshape((batch,) + hn)
            e = max(e, rel(X, np.fft.rfftn(xr, axes=axes)))
            f.destroy(h.value)
            h, r = plan(C, R, C, hn, dims)
            f.ok(r, "cufftXtMakePlanMany C2R")
            xexec(h, ph, pr, FWD)
            e = max(e, rel(f.get(pr, xr.size, xr.dtype).reshape(xr.shape), xr * n_c))
            f.destroy(h.value)
            # refusals: f16 data with a complex64 execution type, and real in with real out
            h, r16 = plan(6, 6, 4, dims, dims)
            f.destroy(h.value)
            h, rbad = plan(R, R, R, dims, dims)
            f.destroy(h.value)
            if r16 != 3 or rbad != 3:
                return 1.0, 0.0
            return e, tol(double, n_c)


def to_half(x, bf):
    """float32 values as f16 (numpy) or bf16 (uint16 bits, round to nearest even)"""
    x = np.asarray(x, np.float32)
    if not bf:
        return x.astype(np.float16)
    b = x.view(np.uint32).astype(np.uint64)
    return ((b + 0x7FFF + ((b >> 16) & 1)) >> 16).astype(np.uint16)


def from_half(h, bf):
    if not bf:
        return np.asarray(h, np.float16).astype(np.float32)
    return (np.asarray(h, np.uint16).astype(np.uint32) << 16).view(np.float32)


for bf in (False, True):
    for dims in ((64,), (16, 8)):
        @case
        def xt_half(f, bf=bf, dims=dims, name="xt_%s_%s" % ("bf16" if bf else "f16", "x".join(map(str, dims)))):
            """half-precision data (CUDA_R_16F / CUDA_C_16F, or the bf16 types) through cufftXtMakePlanMany /
            cufftXtExec: C2C out of place (gaps between transforms kept) and in place, R2C and C2R"""
            ll = ctypes.c_longlong
            batch, rank = 3, len(dims)
            R, C = (14, 15) if bf else (2, 6)
            hn = dims[:-1] + (dims[-1] // 2 + 1,)
            n_c, n_h = int(np.prod(dims)), int(np.prod(hn))
            axes = tuple(range(1, rank + 1))

            def plan(it, ot, ie, oe, idist, odist):
                h = c_int()
                f.ok(f.l.cufftCreate(ctypes.byref(h)), "cufftCreate")
                ws = ctypes.c_size_t()
                r = f.l.cufftXtMakePlanMany(h, rank, (ll * rank)(*dims), (ll * rank)(*ie), ll(1), ll(idist), it,
                                            (ll * rank)(*oe), ll(1), ll(odist), ot, ll(batch), ctypes.byref(ws), C)
                f.ok(r, "cufftXtMakePlanMany")
                return h

            def xexec(h, i, o, d):
                f.ok(f.l.cufftXtExec(h, c_void_p(i), c_void_p(o), d), "cufftXtExec")

            def halfc(z):
                """complex values as interleaved half scalars, and the values they hold"""
                il = np.stack([z.real, z.imag], -1).astype(np.float32)
                hb = to_half(il, bf)
                v = from_half(hb, bf)
                return hb, v[..., 0] + 1j * v[..., 1]

            def readc(p, count):
                v = from_half(f.get(p, 2 * count, np.uint16 if bf else np.float16), bf)
                return v[0::2] + 1j * v[1::2]

            e = 0.0
            # C2C out of place, the output's transforms 5 elements apart beyond their own: the gaps must be kept
            hb, x = halfc(cplx((batch,) + dims, False))
            gap = n_c + 5
            h = plan(C, C, dims, dims, n_c, gap)
            pi = f.dev(hb)
            fill = to_half(np.full(2 * batch * gap, 3.0, np.float32), bf)
            po = f.dev(fill)
            xexec(h, pi, po, FWD)
            got = readc(po, batch * gap).reshape(batch, gap)
            want = np.fft.fftn(x, axes=axes).reshape(batch, n_c)
            e = max(e, rel(got[:, :n_c], want))
            if not np.all(got[:, n_c:] == 3 + 3j):
                return 1.0, 0.0
            f.destroy(h.value)
            # C2C in place, inverse
            h = plan(C, C, dims, dims, n_c, n_c)
            pio = f.dev(hb)
            xexec(h, pio, pio, INV)
            e = max(e, rel(readc(pio, batch * n_c).reshape((batch,) + dims), np.fft.ifftn(x, axes=axes) * n_c))
            f.destroy(h.value)
            # R2C, then C2R of the result
            xr = from_half(to_half(real((batch,) + dims, False), bf), bf)
            h = plan(R, C, dims, hn, n_c, n_h)
            pr, ph = f.dev(to_half(xr, bf)), f.dev(to_half(np.zeros(2 * batch * n_h, np.float32), bf))
            xexec(h, pr, ph, FWD)
            X = readc(ph, batch * n_h).reshape((batch,) + hn)
            e = max(e, rel(X, np.fft.rfftn(xr, axes=axes)))
            f.destroy(h.value)
            h = plan(C, R, hn, dims, n_h, n_c)
            xexec(h, ph, pr, INV)
            back = from_half(f.get(pr, batch * n_c, np.uint16 if bf else np.float16), bf).reshape(xr.shape)
            e = max(e, rel(back, np.fft.irfftn(X, s=dims, axes=axes) * n_c))
            f.destroy(h.value)
            # the halves' rounding of the outputs (8 bits of mantissa for bf16, 11 for f16), and of f32 inside
            return e, (2 ** -7 if bf else 2 ** -10) * 2


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    f = Fft(a.lib)
    npass = nfail = 0
    for c in CASES:
        name = c.__defaults__[-1] if c.__defaults__ and isinstance(c.__defaults__[-1], str) else c.__name__
        if a.k and a.k not in name:
            continue
        try:
            e, t = c(f)
            ok = e <= t
        except Exception:  # noqa: BLE001
            traceback.print_exc()
            e, t, ok = float("nan"), 0.0, False
        if ok:
            npass += 1
        else:
            nfail += 1
        if a.v or not ok:
            print("%-6s %-36s err %.3g (tol %.3g)" % ("PASS" if ok else "FAIL", name, e, t), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
