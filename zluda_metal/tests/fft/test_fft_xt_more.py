#!/usr/bin/env python3
"""ZLUDA's cufftXt descriptor API and the remaining Xt entry points (src/fft/xt.rs) against numpy.fft.

Cases: XtMalloc / XtMemcpy (host to device, device to host, device to device) / XtExecDescriptor* / XtFree round
trips for C2C, Z2Z, R2C and C2R plans; XtSetGPUs with device 0 and with invalid devices; the int64 plan properties;
work area policy; the callback entry points' statuses.

  test_fft_xt_more.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_fft_api import Fft, rel, tol, crand, rrand, C2C, Z2Z, R2C, C2R, FWD, INV  # noqa: E402

c_int, c_void_p = ctypes.c_int, ctypes.c_void_p
H2D, D2H, D2D = 0, 1, 2
INPUT, OUTPUT, INPLACE = 0, 1, 2
CASES = []


def case(f):
    CASES.append(f)
    return f


class Desc(ctypes.Structure):
    _fields_ = [("version", c_int), ("n_gpus", c_int), ("gpus", c_int * 64), ("data", c_void_p * 64),
                ("size", ctypes.c_size_t * 64), ("state", c_void_p)]


class LibDesc(ctypes.Structure):
    _fields_ = [("version", c_int), ("descriptor", ctypes.POINTER(Desc)), ("library", c_int),
                ("sub_format", c_int), ("lib_descriptor", c_void_p)]


def setup(f):
    l = f.l
    l.cufftXtMalloc.argtypes = [c_int, ctypes.POINTER(ctypes.POINTER(LibDesc)), c_int]
    l.cufftXtFree.argtypes = [ctypes.POINTER(LibDesc)]
    l.cufftXtMemcpy.argtypes = [c_int, c_void_p, c_void_p, c_int]
    for n in ("C2C", "Z2Z", ""):
        getattr(l, "cufftXtExecDescriptor" + n).argtypes = [c_int, ctypes.POINTER(LibDesc), ctypes.POINTER(LibDesc), c_int]
    for n in ("R2C", "D2Z", "C2R", "Z2D"):
        getattr(l, "cufftXtExecDescriptor" + n).argtypes = [c_int, ctypes.POINTER(LibDesc), ctypes.POINTER(LibDesc)]
    l.cufftXtSetGPUs.argtypes = [c_int, c_int, ctypes.POINTER(c_int)]
    l.cufftGetPlanPropertyInt64.argtypes = [c_int, c_int, ctypes.POINTER(ctypes.c_int64)]
    l.cufftSetPlanPropertyInt64.argtypes = [c_int, c_int, ctypes.c_int64]
    l.cufftResetPlanProperty.argtypes = [c_int, c_int]
    l.cufftXtSetWorkAreaPolicy.argtypes = [c_int, c_int, c_void_p]
    l.cufftXtSetCallback.argtypes = [c_int, c_void_p, c_int, c_void_p]
    l.cufftXtClearCallback.argtypes = [c_int, c_int]
    l.cufftXtSetCallbackSharedSize.argtypes = [c_int, c_int, ctypes.c_size_t]
    l.cufftXtQueryPlan.argtypes = [c_int, c_void_p, c_int]


def malloc(f, h, fmt):
    d = ctypes.POINTER(LibDesc)()
    f.ok(f.l.cufftXtMalloc(h, ctypes.byref(d), fmt), "cufftXtMalloc")
    assert d.contents.descriptor.contents.n_gpus == 1
    return d


def put(f, h, d, a):
    a = np.ascontiguousarray(a)
    assert d.contents.descriptor.contents.size[0] >= a.nbytes, (d.contents.descriptor.contents.size[0], a.nbytes)
    buf = bytearray(d.contents.descriptor.contents.size[0])
    buf[:a.nbytes] = a.tobytes()
    cb = (ctypes.c_char * len(buf)).from_buffer(buf)
    f.ok(f.l.cufftXtMemcpy(h, d, cb, H2D), "XtMemcpy H2D")


def take(f, h, d, dtype, count):
    n = d.contents.descriptor.contents.size[0]
    cb = (ctypes.c_char * n)()
    f.ok(f.l.cufftXtMemcpy(h, cb, d, D2H), "XtMemcpy D2H")
    return np.frombuffer(bytes(cb)[:count * np.dtype(dtype).itemsize], dtype=dtype).copy()


@case
def c2c_descriptor(f):
    for double, n, batch in ((False, 256, 3), (True, 100, 2), (False, 97, 1)):
        ty = Z2Z if double else C2C
        h = f.plan([n], ty, batch)
        g = (c_int * 1)(0)
        f.ok(f.l.cufftXtSetGPUs(h, 1, g), "XtSetGPUs")
        x = crand((batch, n), double)
        di, do = malloc(f, h, INPUT), malloc(f, h, OUTPUT)
        put(f, h, di, x)
        ex = f.l.cufftXtExecDescriptorZ2Z if double else f.l.cufftXtExecDescriptorC2C
        f.ok(ex(h, di, do, FWD), "exec fwd")
        got = take(f, h, do, x.dtype, x.size).reshape(x.shape)
        want = np.fft.fft(x.astype(np.complex128), axis=1)
        e = rel(got, want)
        assert e < tol(double, n), "fwd %g" % e
        # inverse in place through the generic entry, after a device to device copy
        f.ok(f.l.cufftXtMemcpy(h, di, do, D2D), "XtMemcpy D2D")
        f.ok(f.l.cufftXtExecDescriptor(h, di, di, INV), "exec inv")
        back = take(f, h, di, x.dtype, x.size).reshape(x.shape) / n
        e = rel(back, x)
        assert e < 4 * tol(double, n), "round trip %g" % e
        for d in (di, do):
            f.ok(f.l.cufftXtFree(d), "XtFree")
        f.destroy(h)


@case
def real_descriptor(f):
    for double, n, batch in ((False, 128, 2), (True, 90, 3)):
        h = f.plan([n], (0x6a if double else R2C), batch)
        x = rrand((batch, n), double)
        di, do = malloc(f, h, INPUT), malloc(f, h, OUTPUT)
        put(f, h, di, x)
        ex = f.l.cufftXtExecDescriptorD2Z if double else f.l.cufftXtExecDescriptorR2C
        f.ok(ex(h, di, do), "r2c")
        cd = np.complex128 if double else np.complex64
        got = take(f, h, do, cd, batch * (n // 2 + 1)).reshape(batch, n // 2 + 1)
        want = np.fft.rfft(x.astype(np.float64), axis=1)
        e = rel(got, want)
        assert e < tol(double, n), "r2c %g" % e
        f.ok(f.l.cufftXtFree(di), "XtFree")
        f.ok(f.l.cufftXtFree(do), "XtFree")
        f.destroy(h)
        # C2R from the spectrum, in place
        h = f.plan([n], (0x6c if double else C2R), batch)
        d = malloc(f, h, INPLACE)
        put(f, h, d, want.astype(cd))
        ex = f.l.cufftXtExecDescriptorZ2D if double else f.l.cufftXtExecDescriptorC2R
        f.ok(ex(h, d, d), "c2r")
        rd = np.float64 if double else np.float32
        pad = 2 * (n // 2 + 1)
        got = take(f, h, d, rd, batch * pad).reshape(batch, pad)[:, :n] / n
        e = rel(got, x)
        assert e < 4 * tol(double, n), "c2r %g" % e
        f.ok(f.l.cufftXtFree(d), "XtFree")
        f.destroy(h)


@case
def descriptor_sizes(f):
    h = f.plan([64, 32], C2C)
    d = malloc(f, h, INPLACE)
    assert d.contents.descriptor.contents.size[0] == 64 * 32 * 8, d.contents.descriptor.contents.size[0]
    assert d.contents.sub_format == INPLACE
    f.ok(f.l.cufftXtFree(d), "XtFree")
    f.destroy(h)
    h = f.plan([50], R2C, 4)
    di, do = malloc(f, h, INPUT), malloc(f, h, OUTPUT)
    assert di.contents.descriptor.contents.size[0] == 50 * 4 * 4
    assert do.contents.descriptor.contents.size[0] == 26 * 4 * 8
    f.ok(f.l.cufftXtFree(di), "XtFree")
    f.ok(f.l.cufftXtFree(do), "XtFree")
    bad = ctypes.POINTER(LibDesc)()
    assert f.l.cufftXtMalloc(h, ctypes.byref(bad), 9) == 4
    f.destroy(h)


@case
def set_gpus(f):
    h = f.plan([16], C2C)
    assert f.l.cufftXtSetGPUs(h, 1, (c_int * 1)(0)) == 0
    assert f.l.cufftXtSetGPUs(h, 1, (c_int * 1)(1)) == 11
    assert f.l.cufftXtSetGPUs(h, 2, (c_int * 2)(0, 1)) == 11
    assert f.l.cufftXtSetGPUs(h, 0, (c_int * 1)(0)) == 4
    assert f.l.cufftXtSetGPUs(12345, 1, (c_int * 1)(0)) == 1
    f.destroy(h)


@case
def plan_properties(f):
    h = f.plan([16], C2C)
    v = ctypes.c_int64(-1)
    f.ok(f.l.cufftGetPlanPropertyInt64(h, 1, ctypes.byref(v)), "get")
    assert v.value == 0
    f.ok(f.l.cufftSetPlanPropertyInt64(h, 1, 1), "set")
    f.ok(f.l.cufftSetPlanPropertyInt64(h, 2, 8), "set")
    f.ok(f.l.cufftGetPlanPropertyInt64(h, 2, ctypes.byref(v)), "get")
    assert v.value == 8
    f.ok(f.l.cufftResetPlanProperty(h, 2), "reset")
    f.ok(f.l.cufftGetPlanPropertyInt64(h, 2, ctypes.byref(v)), "get")
    assert v.value == 0
    assert f.l.cufftSetPlanPropertyInt64(h, 7, 1) == 4
    f.destroy(h)


@case
def work_area_and_callbacks(f):
    h = f.plan([16], C2C)
    for p in (0, 1, 2):
        assert f.l.cufftXtSetWorkAreaPolicy(h, p, None) == 0
    assert f.l.cufftXtSetWorkAreaPolicy(h, 3, None) == 4
    assert f.l.cufftXtSetCallback(h, None, 0, None) == 16
    assert f.l.cufftXtSetCallbackSharedSize(h, 0, 0) == 16
    assert f.l.cufftXtClearCallback(h, 0) == 0
    assert f.l.cufftXtQueryPlan(h, None, 0) == 16
    f.destroy(h)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    f = Fft(a.lib)
    setup(f)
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
