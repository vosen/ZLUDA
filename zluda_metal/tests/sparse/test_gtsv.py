#!/usr/bin/env python3
"""ZLUDA's cuSPARSE tridiagonal and pentadiagonal solvers (src/sparse/band.rs) against numpy, s / d / c / z:
gtsv2 (partial pivoting: matrices that need it, zero diagonals included) and gtsv2_nopivot with several right-hand
sides and ldb past m, gtsv2StridedBatch (batch stride past m), gtsvInterleavedBatch (algorithms 0, 1 and 2) and
gpsvInterleavedBatch; the band entries cuSPARSE does not reference (dl[0], du[m - 1], ...) hold garbage, and the
bands are not modified.

  test_gtsv.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_sparse import Sp  # noqa: E402

c_int, c_void_p, c_size_t = ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t
rng = np.random.default_rng(31)
TYPES = (("S", np.float32, 2e-4), ("D", np.float64, 1e-11), ("C", np.complex64, 2e-4), ("Z", np.complex128, 1e-11))
CASES = []


def case(f):
    CASES.append(f)
    return f


def rnd(shape, dt):
    a = rng.standard_normal(shape)
    if np.issubdtype(dt, np.complexfloating):
        a = a + 1j * rng.standard_normal(shape)
    return a.astype(dt)


def bands(m, kl, dt, dominant):
    """the 2 kl + 1 band arrays of length m (garbage where not referenced) and the dense matrix"""
    bs = [rnd(m, dt) for _ in range(2 * kl + 1)]
    if dominant:
        bs[kl] = bs[kl] + (4 * kl + 2) * np.sign(bs[kl].real + 0.1)
    a = np.zeros((m, m), np.complex128)
    for j, b in enumerate(bs):
        off = j - kl  # column = row + off
        for r in range(m):
            c = r + off
            if 0 <= c < m:
                a[r, c] = b[r]
            else:
                b[r] = 1e4  # not referenced
    return bs, a


def check(got, a, rhs, tol, what, cond=None):
    res = a @ got - rhs
    err = float(np.max(np.abs(res))) / max(1.0, float(np.max(np.abs(rhs))))
    # (an SVD: callers checking several right-hand sides of one matrix pass it)
    cond = np.linalg.cond(a) if cond is None else cond
    assert err <= tol * max(1.0, min(cond, 1e4)) * 20, "%s: residual %g (cond %.1f)" % (what, err, cond)


def run_gtsv2(s, p, dt, tol, m, n, ldb, pivot, dominant):
    bs, a = bands(m, 1, dt, dominant)
    rhs = rnd((n, ldb), dt)
    pd = [s.dev(b) for b in bs]
    px = s.dev(rhs)
    name = "cusparse%sgtsv2%s" % (p, "" if pivot else "_nopivot")
    sz = c_size_t()
    s.ok(getattr(s.l, name + "_bufferSizeExt")(s.h, m, n, *[c_void_p(x) for x in pd], c_void_p(px), ldb,
                                                 ctypes.byref(sz)), "bufferSize")
    w = s.cu.alloc(bytes(sz.value))
    s.ok(getattr(s.l, name)(s.h, m, n, *[c_void_p(x) for x in pd], c_void_p(px), ldb, c_void_p(w)), name)
    got = s.get(px, rhs)
    what = "%s m %d n %d ldb %d" % (name, m, n, ldb)
    cond = np.linalg.cond(a)
    for j in range(n):
        check(got[j, :m].astype(np.complex128), a, rhs[j, :m].astype(np.complex128), tol, what, cond)
        assert np.array_equal(got[j, m:], rhs[j, m:]), what + ": rows past m changed"
    for b, q in zip(bs, pd):
        assert np.array_equal(s.get(q, b), b), what + ": bands changed"


@case
def gtsv2(s):
    for p, dt, tol in TYPES:
        for m, n, ldb in ((1, 1, 1), (2, 1, 3), (3, 2, 3), (40, 3, 45), (517, 2, 520)):
            run_gtsv2(s, p, dt, tol, m, n, ldb, True, False)
            run_gtsv2(s, p, dt, tol, m, n, ldb, False, True)
        # a zero diagonal: only pivoting solves it
        m = 6
        bs, a = bands(m, 1, dt, False)
        bs[1][:] = 0
        a[np.diag_indices(m)] = 0
        rhs = rnd((1, m), dt)
        pd, px = [s.dev(b) for b in bs], s.dev(rhs)
        w = s.cu.alloc(bytes(1 << 12))
        s.ok(getattr(s.l, "cusparse%sgtsv2" % p)(s.h, m, 1, *[c_void_p(x) for x in pd], c_void_p(px), m, c_void_p(w)),
             "gtsv2 zero diagonal")
        check(s.get(px, rhs)[0].astype(np.complex128), a, rhs[0].astype(np.complex128), tol, "%sgtsv2 zero diag" % p)


@case
def gtsv2_partitioned(s):
    """the partitioned solve (ZLUDA_GTSV_P partitions; 0 forces the sequential kernel), and its fallback when a
    partition's diagonal block is singular although the system is not"""
    old = os.environ.get("ZLUDA_GTSV_P")
    try:
        for p, dt, tol in TYPES:
            for parts, m, n, ldb in ((2, 5, 1, 5), (3, 64, 2, 70), (7, 1000, 1, 1000), (0, 1000, 1, 1000),
                                     (40, 4000, 3, 4001)):
                os.environ["ZLUDA_GTSV_P"] = str(parts)
                run_gtsv2(s, p, dt, tol, m, n, ldb, True, False)
                run_gtsv2(s, p, dt, tol, m, n, ldb, False, True)
            # zero diagonal, ones beside it: even sizes are invertible, the partitions of 3 rows are not
            os.environ["ZLUDA_GTSV_P"] = "2"
            m = 6
            bs, a = bands(m, 1, dt, False)
            bs[0][1:] = 1
            bs[1][:] = 0
            bs[2][:-1] = 1
            a = np.diag(np.ones(m - 1), -1) + np.diag(np.ones(m - 1), 1)
            rhs = rnd((1, m), dt)
            pd, px = [s.dev(b) for b in bs], s.dev(rhs)
            sz = c_size_t()
            s.ok(getattr(s.l, "cusparse%sgtsv2_bufferSizeExt" % p)(s.h, m, 1, *[c_void_p(x) for x in pd],
                                                                   c_void_p(px), m, ctypes.byref(sz)), "bufferSize")
            w = s.cu.alloc(bytes(sz.value))
            s.ok(getattr(s.l, "cusparse%sgtsv2" % p)(s.h, m, 1, *[c_void_p(x) for x in pd], c_void_p(px), m,
                                                     c_void_p(w)), "gtsv2 singular partitions")
            check(s.get(px, rhs)[0].astype(np.complex128), a, rhs[0].astype(np.complex128), tol,
                  "%sgtsv2 singular partitions" % p)
    finally:
        if old is None:
            os.environ.pop("ZLUDA_GTSV_P", None)
        else:
            os.environ["ZLUDA_GTSV_P"] = old


@case
def strided_batch(s):
    for p, dt, tol in TYPES:
        for m, batch, stride in ((4, 1, 4), (33, 5, 40), (300, 17, 301), (512, 3, 515)):
            sysd = [bands(m, 1, dt, True) for _ in range(batch)]
            arrs = []
            for j in range(3):
                full = rnd(batch * stride, dt)
                for g in range(batch):
                    full[g * stride:g * stride + m] = sysd[g][0][j]
                arrs.append(full)
            x = rnd(batch * stride, dt)
            pd, px = [s.dev(b) for b in arrs], s.dev(x)
            sz = c_size_t()
            s.ok(getattr(s.l, "cusparse%sgtsv2StridedBatch_bufferSizeExt" % p)(
                s.h, m, *[c_void_p(q) for q in pd], c_void_p(px), batch, stride, ctypes.byref(sz)), "bufferSize")
            w = s.cu.alloc(bytes(sz.value))
            s.ok(getattr(s.l, "cusparse%sgtsv2StridedBatch" % p)(s.h, m, *[c_void_p(q) for q in pd], c_void_p(px), batch,
                                                                  stride, c_void_p(w)), "gtsv2StridedBatch")
            got = s.get(px, x)
            for g in range(batch):
                sl = slice(g * stride, g * stride + m)
                check(got[sl].astype(np.complex128), sysd[g][1], x[sl].astype(np.complex128), tol,
                      "%sgtsv2StridedBatch m %d system %d" % (p, m, g))
                assert np.array_equal(got[g * stride + m:(g + 1) * stride], x[g * stride + m:(g + 1) * stride])


def run_interleaved(s, p, dt, tol, kl, algo, m, batch, dominant):
    sysd = [bands(m, kl, dt, dominant) for _ in range(batch)]
    arrs = [np.stack([sysd[g][0][j] for g in range(batch)], axis=1).reshape(-1) for j in range(2 * kl + 1)]
    x = rnd(m * batch, dt)
    pd, px = [s.dev(b) for b in arrs], s.dev(x)
    name = "cusparse%s%sInterleavedBatch" % (p, "gtsv" if kl == 1 else "gpsv")
    sz = c_size_t()
    s.ok(getattr(s.l, name + "_bufferSizeExt")(s.h, algo, m, *[c_void_p(q) for q in pd], c_void_p(px), batch,
                                                 ctypes.byref(sz)), "bufferSize")
    w = s.cu.alloc(bytes(sz.value))
    s.ok(getattr(s.l, name)(s.h, algo, m, *[c_void_p(q) for q in pd], c_void_p(px), batch, c_void_p(w)), name)
    got = s.get(px, x).reshape(m, batch)
    xx = x.reshape(m, batch)
    for g in range(batch):
        check(got[:, g].astype(np.complex128), sysd[g][1], xx[:, g].astype(np.complex128), tol,
              "%s algo %d m %d system %d" % (name, algo, m, g))


@case
def gtsv_interleaved(s):
    for p, dt, tol in TYPES:
        for m, batch in ((1, 3), (5, 7), (64, 100)):
            run_interleaved(s, p, dt, tol, 1, 0, m, batch, True)
            run_interleaved(s, p, dt, tol, 1, 1, m, batch, False)
            run_interleaved(s, p, dt, tol, 1, 2, m, batch, False)
        assert getattr(s.l, "cusparse%sgtsvInterleavedBatch" % p)(s.h, 3, 4, None, None, None, None, 1, None) == 3


@case
def gpsv_interleaved(s):
    for p, dt, tol in TYPES:
        for m, batch in ((1, 2), (2, 3), (5, 4), (70, 50)):
            run_interleaved(s, p, dt, tol, 2, 0, m, batch, False)
            run_interleaved(s, p, dt, tol, 2, 0, m, batch, True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Sp(a.lib)
    npass = nfail = 0
    for c in CASES:
        if a.k and a.k not in c.__name__:
            continue
        try:
            c(s)
            ok, msg = True, ""
        except Exception as e:  # noqa: BLE001
            if a.v:
                traceback.print_exc()
            ok, msg = False, str(e)
        npass += ok
        nfail += not ok
        if a.v or not ok:
            print("%-6s %-30s %s" % ("PASS" if ok else "FAIL", c.__name__, msg), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
