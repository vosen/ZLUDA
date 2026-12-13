#!/usr/bin/env python3
"""The libraries keep stream order: a call on a stream sees the work submitted to it before.

A host function that sleeps keeps a stream busy, so the copy submitted after it is queued, not run at once; the
library call that follows on the same stream (cublasSetStream, cufftSetStream, curandSetStream,
cusparseSetStream, cusolverDnSetStream) must see the copied data, and the copy back after it the call's result.

The libraries run their kernels at once rather than recording them, so a call that works on device data during
a stream capture (of this thread, or a global one) is refused with the library's NOT_SUPPORTED status and the
capture is invalidated; handle, plan and descriptor calls still work. Threads with their own handles and streams
call the libraries at once.

  test_stream_order.py [--lib LIB] [-k SUBSTR]
"""
import argparse
import ctypes
import os
import sys
import threading
import time
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_void_p, c_int, u64, c_size_t = ctypes.c_void_p, ctypes.c_int, ctypes.c_uint64, ctypes.c_size_t
HOSTFN = ctypes.CFUNCTYPE(None, c_void_p)


@HOSTFN
def _sleep(_):
    time.sleep(0.5)


CASES = []


def case(f):
    CASES.append(f)
    return f


class Env:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = l = self.cu.l
        l.cuMemcpyHtoDAsync_v2.argtypes = [u64, c_void_p, c_size_t, c_void_p]
        l.cuMemcpyDtoHAsync_v2.argtypes = [c_void_p, u64, c_size_t, c_void_p]
        l.cuLaunchHostFunc.argtypes = [c_void_p, HOSTFN, c_void_p]

    def stream(self):
        s = c_void_p()
        assert self.l.cuStreamCreate(ctypes.byref(s), 1) == 0  # CU_STREAM_NON_BLOCKING
        return s

    def busy_upload(self, s, a):
        """a device copy of a, uploaded on s behind a sleeping host function (the copy is queued)"""
        a = np.ascontiguousarray(a)
        p = self.cu.alloc(bytes(a.nbytes))
        assert self.l.cuLaunchHostFunc(s, _sleep, None) == 0
        assert self.l.cuMemcpyHtoDAsync_v2(p, a.ctypes.data, a.nbytes, s) == 0
        return p, a

    def download(self, s, p, like):
        out = np.zeros_like(like)
        assert self.l.cuMemcpyDtoHAsync_v2(out.ctypes.data, p, out.nbytes, s) == 0
        assert self.l.cuStreamSynchronize(s) == 0
        return out


@case
def cublas(e):
    s = e.stream()
    h = c_void_p()
    assert e.l.cublasCreate_v2(ctypes.byref(h)) == 0
    assert e.l.cublasSetStream_v2(h, s) == 0
    x = np.arange(1000, dtype=np.float32)
    px, x = e.busy_upload(s, x)
    a = ctypes.c_float(2.0)
    assert e.l.cublasSscal_v2(h, 1000, ctypes.byref(a), c_void_p(px), 1) == 0
    assert np.array_equal(e.download(s, px, x), 2 * x)
    # a result to the host (the call itself waits for the copy before it)
    px, x = e.busy_upload(s, x)
    r = ctypes.c_float()
    assert e.l.cublasSasum_v2(h, 1000, c_void_p(px), 1, ctypes.byref(r)) == 0
    assert r.value == float(np.sum(x)), r.value
    e.l.cublasDestroy_v2(h)


@case
def cufft(e):
    s = e.stream()
    plan = c_int()
    assert e.l.cufftPlan1d(ctypes.byref(plan), 64, 0x29, 1) == 0
    assert e.l.cufftSetStream(plan.value, s) == 0
    x = (np.arange(64) + 1j * np.arange(64)[::-1]).astype(np.complex64)
    px, x = e.busy_upload(s, x)
    e.l.cufftExecC2C.argtypes = [c_int, u64, u64, c_int]
    assert e.l.cufftExecC2C(plan.value, px, px, -1) == 0
    got = e.download(s, px, x)
    want = np.fft.fft(x.astype(np.complex128))
    assert np.max(np.abs(got - want)) < 1e-4 * np.max(np.abs(want))
    e.l.cufftDestroy(plan.value)


@case
def curand(e):
    s = e.stream()
    g = c_void_p()
    assert e.l.curandCreateGenerator(ctypes.byref(g), 161) == 0
    e.l.curandSetStream.argtypes = [c_void_p, c_void_p]
    assert e.l.curandSetStream(g, s) == 0
    e.l.curandGenerate.argtypes = [c_void_p, u64, c_size_t]
    # the generator's output overwrites what the queued copy writes first
    zeros = np.zeros(512, np.uint32)
    p, zeros = e.busy_upload(s, zeros)
    assert e.l.curandGenerate(g, p, 512) == 0
    got = e.download(s, p, zeros)
    assert np.count_nonzero(got) > 500
    e.l.curandDestroyGenerator(g)


@case
def cusparse(e):
    s = e.stream()
    h = c_void_p()
    assert e.l.cusparseCreate(ctypes.byref(h)) == 0
    e.l.cusparseSetStream.argtypes = [c_void_p, c_void_p]
    assert e.l.cusparseSetStream(h, s) == 0
    n = 50
    # the identity times 3, its values uploaded behind the host function
    rowptr = np.arange(n + 1, dtype=np.int32)
    col = np.arange(n, dtype=np.int32)
    vals = np.full(n, 3.0, np.float32)
    pp, pc = e.cu.alloc(rowptr.tobytes()), e.cu.alloc(col.tobytes())
    pv, vals = e.busy_upload(s, vals)
    A = c_void_p()
    e.l.cusparseCreateCsr.argtypes = [c_void_p, ctypes.c_int64, ctypes.c_int64, ctypes.c_int64, u64, u64, u64, c_int,
                                      c_int, c_int, c_int]
    assert e.l.cusparseCreateCsr(ctypes.byref(A), n, n, n, pp, pc, pv, 2, 2, 0, 0) == 0
    x = np.arange(n, dtype=np.float32)
    px, py = e.cu.alloc(x.tobytes()), e.cu.alloc(bytes(4 * n))
    dx, dy = c_void_p(), c_void_p()
    e.l.cusparseCreateDnVec.argtypes = [c_void_p, ctypes.c_int64, u64, c_int]
    assert e.l.cusparseCreateDnVec(ctypes.byref(dx), n, px, 0) == 0
    assert e.l.cusparseCreateDnVec(ctypes.byref(dy), n, py, 0) == 0
    al, be = ctypes.c_float(1.0), ctypes.c_float(0.0)
    e.l.cusparseSpMV.argtypes = [c_void_p, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, c_int, c_int,
                                 c_void_p]
    assert e.l.cusparseSpMV(h, 0, ctypes.byref(al), A, dx, ctypes.byref(be), dy, 0, 0, None) == 0
    assert np.array_equal(e.download(s, py, x), 3 * x)


@case
def cusolver(e):
    s = e.stream()
    h = c_void_p()
    assert e.l.cusolverDnCreate(ctypes.byref(h)) == 0
    e.l.cusolverDnSetStream.argtypes = [c_void_p, c_void_p]
    assert e.l.cusolverDnSetStream(h, s) == 0
    n = 16
    a = (np.eye(n) * 4.0 + 0.5).astype(np.float64)  # symmetric positive definite
    pa, a = e.busy_upload(s, np.asfortranarray(a).T.copy())
    info = e.cu.alloc(b"\xff" * 4)
    e.l.cusolverDnDpotrf.argtypes = [c_void_p, c_int, c_int, u64, c_int, c_void_p, c_int, u64]
    assert e.l.cusolverDnDpotrf(h, 0, n, pa, n, None, 0, info) == 0
    got = e.download(s, pa, a).T
    L = np.tril(got)
    assert np.max(np.abs(L @ L.T - a.T)) < 1e-10
    e.l.cusolverDnDestroy(h)


CAPTURE_INVALIDATED = 901


def begin_capture(e, s, mode):
    assert e.l.cuStreamBeginCapture_v2(s, mode) == 0


def end_capture(e, s):
    g = c_void_p()
    return e.l.cuStreamEndCapture(s, ctypes.byref(g))


@case
def capture_refused(e):
    s = e.stream()
    h = c_void_p()
    assert e.l.cublasCreate_v2(ctypes.byref(h)) == 0
    px = e.cu.alloc(np.ones(64, np.float32).tobytes())
    for mode in (0, 1, 2):  # global, thread local, relaxed: all captures of this thread
        begin_capture(e, s, mode)
        # handle management still works
        assert e.l.cublasSetStream_v2(h, s) == 0
        assert e.l.cublasSetPointerMode_v2(h, 0) == 0
        a = ctypes.c_float(2.0)
        assert e.l.cublasSscal_v2(h, 64, ctypes.byref(a), c_void_p(px), 1) == 15  # CUBLAS_STATUS_NOT_SUPPORTED
        assert end_capture(e, s) == CAPTURE_INVALIDATED
    # the refused call did not run
    out = np.zeros(64, np.float32)
    assert e.l.cuMemcpyDtoH_v2(out.ctypes.data, px, out.nbytes) == 0
    assert np.all(out == 1)
    # after the capture, calls run again
    assert e.l.cublasSscal_v2(h, 64, ctypes.byref(ctypes.c_float(3.0)), c_void_p(px), 1) == 0
    assert np.array_equal(e.download(s, px, out), np.full(64, 3, np.float32))
    e.l.cublasDestroy_v2(h)

    # the other libraries' statuses
    begin_capture(e, s, 0)
    plan = c_int()
    assert e.l.cufftPlan1d(ctypes.byref(plan), 64, 0x29, 1) == 0  # plans may be made during a capture
    e.l.cufftExecC2C.argtypes = [c_int, u64, u64, c_int]
    assert e.l.cufftExecC2C(plan.value, px, px, -1) == 16  # CUFFT_NOT_SUPPORTED
    g = c_void_p()
    assert e.l.curandCreateGenerator(ctypes.byref(g), 100) == 0
    e.l.curandGenerate.argtypes = [c_void_p, u64, c_size_t]
    assert e.l.curandGenerate(g, px, 64) == 201  # CURAND_STATUS_LAUNCH_FAILURE
    sh = c_void_p()
    assert e.l.cusparseCreate(ctypes.byref(sh)) == 0
    dh = c_void_p()
    assert e.l.cusolverDnCreate(ctypes.byref(dh)) == 0
    e.l.cusolverDnSpotrf.argtypes = [c_void_p, c_int, c_int, u64, c_int, c_void_p, c_int, u64]
    assert e.l.cusolverDnSpotrf(dh, 0, 8, px, 8, None, 0, px) == 9  # CUSOLVER_STATUS_NOT_SUPPORTED
    assert end_capture(e, s) == CAPTURE_INVALIDATED
    e.l.cufftDestroy(plan.value)
    e.l.curandDestroyGenerator(g)
    e.l.cusparseDestroy(sh)
    e.l.cusolverDnDestroy(dh)


@case
def capture_other_thread(e):
    """a thread-local capture of another thread does not refuse this thread's calls (on another stream)"""
    s, s2 = e.stream(), e.stream()
    ctx = c_void_p()
    assert e.l.cuCtxGetCurrent(ctypes.byref(ctx)) == 0
    began, done = threading.Event(), threading.Event()
    res = {}

    def capture():
        assert e.l.cuCtxSetCurrent(ctx) == 0
        begin_capture(e, s, 1)
        began.set()
        done.wait(30)
        res["end"] = end_capture(e, s)

    t = threading.Thread(target=capture)
    t.start()
    try:
        assert began.wait(30)
        h = c_void_p()
        assert e.l.cublasCreate_v2(ctypes.byref(h)) == 0
        assert e.l.cublasSetStream_v2(h, s2) == 0
        x = np.arange(64, dtype=np.float32)
        px = e.cu.alloc(x.tobytes())
        assert e.l.cublasSscal_v2(h, 64, ctypes.byref(ctypes.c_float(2.0)), c_void_p(px), 1) == 0
        assert np.array_equal(e.download(s2, px, x), 2 * x)
        e.l.cublasDestroy_v2(h)
    finally:
        done.set()
        t.join()
    assert res["end"] == 0, res


@case
def threads(e):
    """four threads, each with its own handle, stream and plan, call cuBLAS, cuFFT and cuRAND at once"""
    ctx = c_void_p()
    assert e.l.cuCtxGetCurrent(ctypes.byref(ctx)) == 0
    errs = []
    e.l.cublasSgemm_v2.argtypes = [c_void_p, c_int, c_int, c_int, c_int, c_int, c_void_p, u64, c_int, u64, c_int,
                                   c_void_p, u64, c_int]
    e.l.cufftExecC2C.argtypes = [c_int, u64, u64, c_int]
    e.l.curandGenerateUniform.argtypes = [c_void_p, u64, c_size_t]

    def work(i):
        try:
            assert e.l.cuCtxSetCurrent(ctx) == 0
            s = e.stream()
            rng = np.random.default_rng(i)
            h = c_void_p()
            assert e.l.cublasCreate_v2(ctypes.byref(h)) == 0
            assert e.l.cublasSetStream_v2(h, s) == 0
            plan = c_int()
            assert e.l.cufftPlan1d(ctypes.byref(plan), 128, 0x29, 4) == 0
            assert e.l.cufftSetStream(plan.value, s) == 0
            g = c_void_p()
            assert e.l.curandCreateGenerator(ctypes.byref(g), 100) == 0
            assert e.l.curandSetPseudoRandomGeneratorSeed(g, ctypes.c_uint64(i)) == 0
            e.l.curandSetStream.argtypes = [c_void_p, c_void_p]
            assert e.l.curandSetStream(g, s) == 0
            for it in range(3):
                n = 40 + 8 * i + it
                a = rng.standard_normal((n, n)).astype(np.float32)
                b = rng.standard_normal((n, n)).astype(np.float32)
                pa, pb = e.cu.alloc(a.T.tobytes()), e.cu.alloc(b.T.tobytes())
                pc = e.cu.alloc(bytes(4 * n * n))
                al, be = ctypes.c_float(1.0), ctypes.c_float(0.0)
                assert e.l.cublasSgemm_v2(h, 0, 0, n, n, n, ctypes.byref(al), pa, n, pb, n, ctypes.byref(be), pc,
                                          n) == 0
                c = e.download(s, pc, np.zeros((n, n), np.float32)).T
                assert np.max(np.abs(c - a @ b)) < 1e-3 * n, ("gemm", i, it)
                x = (rng.standard_normal(512) + 1j * rng.standard_normal(512)).astype(np.complex64)
                px = e.cu.alloc(x.tobytes())
                assert e.l.cufftExecC2C(plan.value, px, px, -1) == 0
                got = e.download(s, px, x)
                want = np.fft.fft(x.reshape(4, 128).astype(np.complex128), axis=1).ravel()
                assert np.max(np.abs(got - want)) < 1e-4 * np.max(np.abs(want)), ("fft", i, it)
                pu = e.cu.alloc(bytes(4 * 1000))
                assert e.l.curandGenerateUniform(g, pu, 1000) == 0
                u = e.download(s, pu, np.zeros(1000, np.float32))
                assert np.all((u > 0) & (u <= 1)) and abs(u.mean() - 0.5) < 0.05, ("rand", i, it)
                for p in (pa, pb, pc, px, pu):
                    e.l.cuMemFree_v2(u64(p))
            e.l.cublasDestroy_v2(h)
            e.l.cufftDestroy(plan.value)
            e.l.curandDestroyGenerator(g)
        except Exception as ex:  # noqa: BLE001
            errs.append((i, repr(ex), traceback.format_exc()))

    ts = [threading.Thread(target=work, args=(i,)) for i in range(4)]
    for t in ts:
        t.start()
    for t in ts:
        t.join()
    assert not errs, errs


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    a = ap.parse_args()
    e = Env(a.lib)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            c(e)
            npass += 1
        except Exception as ex:  # noqa: BLE001
            nfail += 1
            print("FAIL", c.__name__, repr(ex))
            traceback.print_exc()
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
