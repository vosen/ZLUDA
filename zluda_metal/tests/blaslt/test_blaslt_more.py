#!/usr/bin/env python3
"""The rest of ZLUDA's cuBLASLt helper API (src/blaslt/more.rs): descriptors built in the caller's opaque storage
(the *Init and *Init_internal functions) and used by Matmul / MatrixTransform, cublasLtGetProperty, the
heuristics cache capacity, the CPU instruction mask, cublasLtMatmulAlgoGetHeuristicForStream, the emulation
descriptor, and the refused grouped layouts.

  test_blaslt_more.py [--lib LIB] [-k SUBSTR] [-v]
"""
import ctypes
import os
import sys

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import test_blaslt_extra as tx  # noqa: E402

c_void_p, c_int, c_int64, c_uint64, c_size_t, c_uint32 = (ctypes.c_void_p, ctypes.c_int, ctypes.c_int64,
                                                          ctypes.c_uint64, ctypes.c_size_t, ctypes.c_uint32)
INVALID, NOT_SUPPORTED = 7, 15
R32F, R64F = tx.R32F, tx.R64F
OPAQUE = {"desc": 256, "layout": 112, "pref": 96, "transform": 64, "emulation": 64}
CASES = []


def case(f):
    CASES.append(f)
    return f


def storage(kind):
    """the caller's cublasLt*Opaque_t: 64-bit words"""
    return (ctypes.c_uint64 * (OPAQUE[kind] // 8))()


def setup(s):
    l = s.l
    l.cublasLtMatmulDescInit_internal.argtypes = [c_void_p, c_size_t, c_int, c_uint32]
    l.cublasLtMatmulDescInit.argtypes = [c_void_p, c_int, c_uint32]
    l.cublasLtMatrixLayoutInit_internal.argtypes = [c_void_p, c_size_t, c_uint32, c_uint64, c_uint64, c_int64]
    l.cublasLtMatrixLayoutInit.argtypes = [c_void_p, c_uint32, c_uint64, c_uint64, c_int64]
    l.cublasLtMatmulPreferenceInit_internal.argtypes = [c_void_p, c_size_t]
    l.cublasLtMatmulPreferenceInit.argtypes = [c_void_p]
    l.cublasLtMatrixTransformDescInit_internal.argtypes = [c_void_p, c_size_t, c_uint32]
    l.cublasLtMatrixTransformDescInit.argtypes = [c_void_p, c_uint32]
    l.cublasLtMatrixTransformDescSetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t]
    l.cublasLtMatrixTransform.argtypes = [c_void_p] * 11
    l.cublasLtMatmulPreferenceGetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t, c_void_p]
    l.cublasLtMatmulAlgoGetHeuristicForStream.argtypes = [c_void_p] * 7 + [c_int, c_void_p, c_void_p, c_void_p]
    l.cublasLtHeuristicsCacheSetCapacity.argtypes = [c_size_t]
    l.cublasLtDisableCpuInstructionsSetMask.argtypes = [c_uint32]
    l.cublasLtDisableCpuInstructionsSetMask.restype = c_uint32
    l.cublasLtEmulationDescInit_internal.argtypes = [c_void_p, c_size_t]
    l.cublasLtEmulationDescInit.argtypes = [c_void_p]
    l.cublasLtEmulationDescSetAttribute.argtypes = [c_void_p, c_uint32, c_void_p, c_size_t]
    l.cublasLtEmulationDescGetAttribute.argtypes = [c_void_p, c_uint32, c_void_p, c_size_t, c_void_p]
    l.cublasLtEmulationDescDestroy.argtypes = [c_void_p]
    l.cublasLtGroupedMatrixLayoutCreate.argtypes = [c_void_p, c_uint32, c_int, c_void_p, c_void_p, c_void_p]
    l.cublasLtGroupedMatrixLayoutInit_internal.argtypes = [c_void_p, c_size_t, c_uint32, c_int, c_void_p, c_void_p,
                                                           c_void_p]


@case
def globals_(s):
    l = s.l
    v = c_int()
    got = []
    for k in range(3):
        s.ok(l.cublasLtGetProperty(k, ctypes.byref(v)), "GetProperty")
        got.append(v.value)
    assert got[0] * 10000 + got[1] * 100 + got[2] == l.cublasLtGetVersion(), got
    assert l.cublasLtGetProperty(3, ctypes.byref(v)) == INVALID
    assert l.cublasLtGetProperty(0, None) == INVALID
    cap = c_size_t()
    s.ok(l.cublasLtHeuristicsCacheGetCapacity(ctypes.byref(cap)), "cache get")
    old = cap.value
    s.ok(l.cublasLtHeuristicsCacheSetCapacity(17), "cache set")
    s.ok(l.cublasLtHeuristicsCacheGetCapacity(ctypes.byref(cap)), "cache get")
    assert cap.value == 17
    s.ok(l.cublasLtHeuristicsCacheSetCapacity(old), "cache set")
    assert l.cublasLtHeuristicsCacheGetCapacity(None) == INVALID
    prev = l.cublasLtDisableCpuInstructionsSetMask(1)
    assert l.cublasLtDisableCpuInstructionsSetMask(prev) == 1


def init_layout(s, ty, rows, cols, ld, internal):
    st = storage("layout")
    if internal:
        s.ok(s.l.cublasLtMatrixLayoutInit_internal(st, OPAQUE["layout"], ty, rows, cols, ld), "layout init")
    else:
        s.ok(s.l.cublasLtMatrixLayoutInit(st, ty, rows, cols, ld), "layout init")
    return st


@case
def matmul_in_place(s):
    l, rng = s.l, s.rng
    for ty, dt, comp, tol, internal in ((R32F, np.float32, tx.COMPUTE_32F, 1e-4, True),
                                        (R64F, np.float64, tx.COMPUTE_64F, 1e-11, False)):
        m, n, k = 37, 21, 50
        A, B, C = (rng.standard_normal(sh).astype(dt) for sh in ((k, m), (k, n), (m, n)))
        # op(A) = A^T, column-major storage of each
        ap, bp, cp = (s.cu.alloc(np.asfortranarray(x).tobytes(order="F")) for x in (A, B, C))
        dp = s.cu.alloc(bytes(m * n * dt().itemsize))
        lay = [init_layout(s, ty, r, c, r, internal) for (r, c) in ((k, m), (k, n), (m, n), (m, n))]
        desc = storage("desc")
        if internal:
            s.ok(l.cublasLtMatmulDescInit_internal(desc, OPAQUE["desc"], comp, ty), "desc init")
        else:
            s.ok(l.cublasLtMatmulDescInit(desc, comp, ty), "desc init")
        s.attr("cublasLtMatmulDescSetAttribute", desc, tx.DESC_TRANSA, ctypes.c_int32(1))
        got = ctypes.c_int32()
        w = c_size_t()
        s.ok(l.cublasLtMatmulDescGetAttribute(desc, tx.DESC_TRANSA, ctypes.byref(got), 4, ctypes.byref(w)), "get")
        assert got.value == 1 and w.value == 4
        pref = storage("pref")
        if internal:
            s.ok(l.cublasLtMatmulPreferenceInit_internal(pref, OPAQUE["pref"]), "pref init")
        else:
            s.ok(l.cublasLtMatmulPreferenceInit(pref), "pref init")
        s.attr("cublasLtMatmulPreferenceSetAttribute", pref, 1, c_uint64(1 << 20))
        ws = c_uint64()
        s.ok(l.cublasLtMatmulPreferenceGetAttribute(pref, 1, ctypes.byref(ws), 8, None), "pref get")
        assert ws.value == 1 << 20
        mask = c_uint64(0xFF)
        s.attr("cublasLtMatmulPreferenceSetAttribute", pref, 12, mask)
        s.ok(l.cublasLtMatmulPreferenceGetAttribute(pref, 12, ctypes.byref(ws), 8, None), "pref get")
        assert ws.value == 0xFF
        res = (ctypes.c_uint8 * 96)()
        cnt = c_int()
        s.ok(l.cublasLtMatmulAlgoGetHeuristicForStream(s.h, desc, *lay, pref, 3, res, ctypes.byref(cnt), None),
             "heuristic for stream")
        assert cnt.value == 1
        al, be = np.array([1.25], dtype=dt), np.array([-0.5], dtype=dt)
        s.ok(l.cublasLtMatmul(s.h, desc, al.ctypes.data, ap, lay[0], bp, lay[1], be.ctypes.data, cp, lay[2], dp, lay[3],
                              res, None, 0, None), "matmul")
        D = np.frombuffer(s.cu.read(dp, m * n * dt().itemsize), dtype=dt).reshape(n, m).T
        ref = 1.25 * A.T.astype(np.float64) @ B + -0.5 * C
        err = np.max(np.abs(D - ref))
        assert err < tol * max(1, np.max(np.abs(ref))) * 8, err
    # refusals: storage too small, a null descriptor, a type Matmul does not know, a mismatched heuristic
    st = storage("desc")
    assert l.cublasLtMatmulDescInit_internal(st, 8, tx.COMPUTE_32F, R32F) == INVALID
    assert l.cublasLtMatmulDescInit_internal(None, 256, tx.COMPUTE_32F, R32F) == INVALID
    assert l.cublasLtMatrixLayoutInit_internal(storage("layout"), 112, 999, 2, 2, 2) == NOT_SUPPORTED
    assert l.cublasLtMatrixLayoutInit_internal(storage("layout"), 16, R32F, 2, 2, 2) == INVALID
    assert l.cublasLtMatmulPreferenceInit_internal(storage("pref"), 16) == INVALID
    desc = storage("desc")
    s.ok(l.cublasLtMatmulDescInit(desc, tx.COMPUTE_32F, R32F), "desc")
    lay = [init_layout(s, R32F, 4, 4, 4, True) for _ in range(3)] + [init_layout(s, R32F, 5, 4, 5, True)]
    cnt = c_int(9)
    res = (ctypes.c_uint8 * 96)()
    r = l.cublasLtMatmulAlgoGetHeuristicForStream(s.h, desc, *lay, None, 1, res, ctypes.byref(cnt), None)
    assert r != 0 and cnt.value == 0, (r, cnt.value)
    assert l.cublasLtMatmulAlgoGetHeuristicForStream(None, desc, *lay, None, 1, res, ctypes.byref(cnt), None) == 1


@case
def transform_in_place(s):
    l, rng = s.l, s.rng
    m, n = 19, 13
    A, B = rng.standard_normal((m, n)).astype(np.float32), rng.standard_normal((n, m)).astype(np.float32)
    ap, bp = (s.cu.alloc(np.asfortranarray(x).tobytes(order="F")) for x in (A, B))
    cp = s.cu.alloc(bytes(m * n * 4))
    al_, bl_, cl_ = (init_layout(s, R32F, r, c, r, False) for (r, c) in ((m, n), (n, m), (m, n)))
    d = storage("transform")
    s.ok(l.cublasLtMatrixTransformDescInit(d, R32F), "transform init")
    s.ok(l.cublasLtMatrixTransformDescSetAttribute(d, 3, ctypes.byref(ctypes.c_int32(1)), 4), "transb")
    al, be = np.array([2.0], dtype=np.float32), np.array([-1.0], dtype=np.float32)
    s.ok(l.cublasLtMatrixTransform(s.h, d, al.ctypes.data, ap, al_, be.ctypes.data, bp, bl_, cp, cl_, None),
         "transform")
    Cm = np.frombuffer(s.cu.read(cp, m * n * 4), dtype=np.float32).reshape(n, m).T
    assert np.allclose(Cm, 2 * A - B.T, atol=1e-5)
    d2 = storage("transform")
    s.ok(l.cublasLtMatrixTransformDescInit_internal(d2, OPAQUE["transform"], R32F), "transform init internal")
    assert l.cublasLtMatrixTransformDescInit_internal(d2, 4, R32F) == INVALID


@case
def emulation_desc(s):
    l = s.l
    p = c_void_p()
    s.ok(l.cublasLtEmulationDescCreate(ctypes.byref(p)), "create")
    for d in (p, storage("emulation")):
        if not isinstance(d, c_void_p):
            s.ok(l.cublasLtEmulationDescInit(d), "init")
        for attr, v in ((0, ctypes.c_int32(1)), (3, ctypes.c_int32(40)), (5, c_uint64(0x1000))):
            s.ok(l.cublasLtEmulationDescSetAttribute(d, attr, ctypes.byref(v), ctypes.sizeof(v)), "set")
            back = type(v)()
            w = c_size_t()
            s.ok(l.cublasLtEmulationDescGetAttribute(d, attr, ctypes.byref(back), ctypes.sizeof(back),
                                                     ctypes.byref(w)), "get")
            assert back.value == v.value and w.value == ctypes.sizeof(v)
        # the size alone
        w = c_size_t()
        s.ok(l.cublasLtEmulationDescGetAttribute(d, 5, None, 0, ctypes.byref(w)), "size query")
        assert w.value == 8
        x = ctypes.c_int32(1)
        assert l.cublasLtEmulationDescSetAttribute(d, 6, ctypes.byref(x), 4) == INVALID
        assert l.cublasLtEmulationDescSetAttribute(d, 0, ctypes.byref(x), 8) == INVALID
        assert l.cublasLtEmulationDescGetAttribute(d, 9, ctypes.byref(x), 4, None) == INVALID
    s.ok(l.cublasLtEmulationDescDestroy(p), "destroy")
    assert l.cublasLtEmulationDescInit_internal(storage("emulation"), 8) == INVALID
    s.ok(l.cublasLtEmulationDescInit_internal(storage("emulation"), 64), "init internal")
    # a matmul descriptor takes the emulation descriptor (no effect)
    desc = c_void_p()
    s.ok(l.cublasLtMatmulDescCreate(ctypes.byref(desc), tx.COMPUTE_32F, R32F), "desc")
    s.attr("cublasLtMatmulDescSetAttribute", desc, 38, c_uint64(0x1234))
    l.cublasLtMatmulDescDestroy(desc)


@case
def grouped_refused(s):
    l = s.l
    p = c_void_p()
    rows = (c_int64 * 2)(4, 8)
    assert l.cublasLtGroupedMatrixLayoutCreate(ctypes.byref(p), R32F, 2, rows, rows, rows) == NOT_SUPPORTED
    assert l.cublasLtGroupedMatrixLayoutInit_internal(storage("layout"), 112, R32F, 2, rows, rows,
                                                      rows) == NOT_SUPPORTED


def main():
    import argparse
    import traceback
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = tx.Lt(a.lib)
    setup(s)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            c(s)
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
