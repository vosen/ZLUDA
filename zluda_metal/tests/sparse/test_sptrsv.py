#!/usr/bin/env python3
"""ZLUDA's cuSPARSE triangular solves (src/sparse/trsv.rs): SpSV and SpSM against numpy's dense solves.

Random sparse matrices with entries in both triangles (the other triangle must be ignored), diagonally dominant
(stable solves), CSR / CSC / COO (COO unsorted), 32- and 64-bit indices, base 0 and 1, f32 and f64; op(A) N and T,
fill lower and upper, unit (diagonal absent or ignored) and non-unit; deep structures (bidiagonal and banded: a
level per row, the chain kernels; a chain, then wider levels) and wide ones (few levels of thousands of rows: a
launch per level). SpSV in place (x = y), with a device alpha, and after cusparseSpSV_updateMatrix (new values, no
new analysis); SpSM with op(B) N / T and both dense orders.
Relative error max |got - want| / max |want| within f32 1e-4, f64 1e-11.

  test_sptrsv.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_sparse import Sp, make_mat, scal, I32, I64, ROW, COL, R32F, R64F  # noqa: E402

c_int, c_void_p, c_size_t = ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t
rng = np.random.default_rng(7)
LOWER, UPPER, NON_UNIT, UNIT = 0, 1, 0, 1


def tol(dt):
    return 1e-4 if dt == np.float32 else 1e-11


def rel(got, want):
    got, want = np.asarray(got, np.float64), np.asarray(want, np.float64)
    den = max(np.max(np.abs(want)) if want.size else 0, 1e-30)
    return float(np.max(np.abs(got - want)) / den) if want.size else 0.0


def matrix(n, kind, dt, unit):
    """(stored A, the triangle-free part's mask): entries in both triangles; diagonal |d| > sum |row| (dominant).
    kind: rand (about 6 per row), deep (bidiagonal both ways: a level per row), band (offsets 1, 3 and 7 both ways:
    a level per row, not bidiagonal), mixed (deep in the first half, then rand: a chain, then wider levels), wide
    (row r depends on r -+ n / 4: four levels)"""
    a = np.zeros((n, n))
    if kind == "rand":
        mask = rng.random((n, n)) < min(1.0, 6.0 / n)
    elif kind == "deep":
        mask = np.eye(n, k=-1, dtype=bool) | np.eye(n, k=1, dtype=bool)
    elif kind == "band":
        mask = np.zeros((n, n), dtype=bool)
        for k in (1, 3, 7):
            mask |= np.eye(n, k=-k, dtype=bool) | np.eye(n, k=k, dtype=bool)
    elif kind == "mixed":
        mask = rng.random((n, n)) < min(1.0, 6.0 / n)
        h = n // 2
        mask[:h, :h] = np.eye(h, k=-1, dtype=bool) | np.eye(h, k=1, dtype=bool)
    else:
        q = max(n // 4, 1)
        mask = np.eye(n, k=-q, dtype=bool) | np.eye(n, k=q, dtype=bool)
    np.fill_diagonal(mask, False)
    a[mask] = rng.uniform(-1, 1, mask.sum())
    rs = np.abs(a).sum(axis=1) + np.abs(a).sum(axis=0)
    d = (1.0 + rs) * rng.choice([-1.0, 1.0], n)
    if unit:
        # some diagonals stored (to be ignored), the rest absent; unit dominance by scaling the off-diagonals
        a /= (1.0 + rs)[:, None] * 2
        keep = rng.random(n) < 0.5
        a[np.arange(n)[keep], np.arange(n)[keep]] = 1e3
    else:
        a[np.arange(n), np.arange(n)] = d
    return a.astype(dt)


def tri(a, op, fill, unit):
    """the dense triangle op(A) the solve uses (float64)"""
    t = np.tril(a.astype(np.float64)) if fill == LOWER else np.triu(a.astype(np.float64))
    if unit:
        np.fill_diagonal(t, 1.0)
    return t.T if op else t


def set_attrs(s, d, fill, unit):
    for attr, v in ((0, fill), (1, unit)):
        x = c_int(v)
        s.ok(s.l.cusparseSpMatSetAttribute(d, attr, ctypes.byref(x), 4), "SpMatSetAttribute")


CASES = []


def case(f):
    CASES.append(f)
    return f


def spsv_case(dt, n, kind, fmt, op, fill, unit, itype=I32, base=0, inplace=False, device=False, update=False):
    vt = R32F if dt == np.float32 else R64F
    name = "spsv_%s_%s_%s%d_op%d_%s_%s_i%d_b%d%s%s%s" % (
        np.dtype(dt).name, fmt, kind, n, op, "L" if fill == LOWER else "U", "unit" if unit else "nonunit", itype, base,
        "_inplace" if inplace else "", "_devalpha" if device else "", "_update" if update else "")

    def run(s, name=name):
        a = matrix(n, kind, dt, unit)
        d, keep = make_mat(s, a, fmt, itype, base, shuffle=True)
        set_attrs(s, d, fill, unit)
        x = rng.standard_normal(n).astype(dt)
        y0 = np.full(n, np.nan, dt)
        px = s.dev(x)
        py = px if inplace else s.dev(y0)
        vx, vy = c_void_p(), c_void_p()
        s.ok(s.l.cusparseCreateDnVec(ctypes.byref(vx), n, px, vt), "CreateDnVec")
        s.ok(s.l.cusparseCreateDnVec(ctypes.byref(vy), n, py, vt), "CreateDnVec")
        s.ok(s.l.cusparseSetPointerMode(s.h, 1 if device else 0), "SetPointerMode")
        alpha = 1.5
        al, _k = scal(alpha, dt, s, device)
        sd = c_void_p()
        s.ok(s.l.cusparseSpSV_createDescr(ctypes.byref(sd)), "SpSV_createDescr")
        size = c_size_t()
        s.ok(s.l.cusparseSpSV_bufferSize(s.h, op, al, d, vx, vy, vt, 0, sd, ctypes.byref(size)), "SpSV_bufferSize")
        buf = s.cu.alloc(bytes(max(size.value, 1)))
        s.ok(s.l.cusparseSpSV_analysis(s.h, op, al, d, vx, vy, vt, 0, sd, c_void_p(buf)), "SpSV_analysis")
        s.ok(s.l.cusparseSpSV_solve(s.h, op, al, d, vx, vy, vt, 0, sd), "SpSV_solve")
        got = s.get(py, x)
        want = np.linalg.solve(tri(a, op, fill, unit), alpha * x.astype(np.float64))
        e = rel(got, want)
        if update:
            # new values of the same structure: stored in make_mat's order, so rebuild the descriptor's values
            a2 = a.copy()
            nz = a2 != 0
            a2[nz] *= rng.uniform(0.5, 1.0, nz.sum()).astype(dt)
            d2, keep2 = make_mat(s, a2, fmt, itype, base, shuffle=False) if fmt != "coo" else (None, None)
            if fmt == "coo":
                # the COO order is shuffled: scale the stored values in place on the host copy
                r = s.get(keep[0], np.zeros(int(nz.sum()), np.int32 if itype == I32 else np.int64)) - base
                c = s.get(keep[1], np.zeros(int(nz.sum()), np.int32 if itype == I32 else np.int64)) - base
                vals = a2[r, c]
                newv = s.dev(vals)
            else:
                newv = keep2[2]
                s.l.cusparseDestroySpMat(d2)
            s.ok(s.l.cusparseSpSV_updateMatrix(s.h, sd, c_void_p(newv), 0), "SpSV_updateMatrix")
            px2 = s.dev(x)
            py2 = px2 if inplace else s.dev(y0)
            s.ok(s.l.cusparseDnVecSetValues(vx, c_void_p(px2)), "DnVecSetValues")
            s.ok(s.l.cusparseDnVecSetValues(vy, c_void_p(py2)), "DnVecSetValues")
            s.ok(s.l.cusparseSpSV_solve(s.h, op, al, d, vx, vy, vt, 0, sd), "SpSV_solve")
            want2 = np.linalg.solve(tri(a2, op, fill, unit), alpha * x.astype(np.float64))
            e = max(e, rel(s.get(py2, x), want2))
        s.ok(s.l.cusparseSetPointerMode(s.h, 0), "SetPointerMode")
        s.l.cusparseSpSV_destroyDescr(sd)
        s.l.cusparseDestroyDnVec(vx)
        s.l.cusparseDestroyDnVec(vy)
        s.l.cusparseDestroySpMat(d)
        return e, tol(dt)

    case(run)


def spsm_case(dt, n, kind, fmt, opa, opb, order, fill, unit, cols=5):
    vt = R32F if dt == np.float32 else R64F
    name = "spsm_%s_%s_%s%d_a%d_b%d_%s_%s_%s_c%d" % (
        np.dtype(dt).name, fmt, kind, n, opa, opb, "row" if order == ROW else "col", "L" if fill == LOWER else "U",
        "unit" if unit else "nonunit", cols)

    def run(s, name=name):
        a = matrix(n, kind, dt, unit)
        d, keep = make_mat(s, a, fmt, I32, 0, shuffle=True)
        set_attrs(s, d, fill, unit)
        ob = rng.standard_normal((n, cols)).astype(dt)
        bst = ob.T if opb else ob

        def store(x, ld_extra=3):
            r, c = x.shape
            if order == COL:
                ld = r + ld_extra
                buf = np.zeros((c, ld), dt)
                buf[:, :r] = x.T
            else:
                ld = c + ld_extra
                buf = np.zeros((r, ld), dt)
                buf[:, :c] = x
            return buf, ld

        def load(buf, shape):
            r, c = shape
            return buf[:, :r].T if order == COL else buf[:, :c]

        bb, bld = store(bst)
        cb, cld = store(np.full((n, cols), np.nan, dt))
        pb, pc = s.dev(bb), s.dev(cb)
        mb, mc = c_void_p(), c_void_p()
        s.ok(s.l.cusparseCreateDnMat(ctypes.byref(mb), bst.shape[0], bst.shape[1], bld, pb, vt, order), "CreateDnMat")
        s.ok(s.l.cusparseCreateDnMat(ctypes.byref(mc), n, cols, cld, pc, vt, order), "CreateDnMat")
        al, _k = scal(-0.75, dt, s, False)
        sd = c_void_p()
        s.ok(s.l.cusparseSpSM_createDescr(ctypes.byref(sd)), "SpSM_createDescr")
        size = c_size_t()
        s.ok(s.l.cusparseSpSM_bufferSize(s.h, opa, opb, al, d, mb, mc, vt, 0, sd, ctypes.byref(size)),
             "SpSM_bufferSize")
        buf = s.cu.alloc(bytes(max(size.value, 1)))
        s.ok(s.l.cusparseSpSM_analysis(s.h, opa, opb, al, d, mb, mc, vt, 0, sd, c_void_p(buf)), "SpSM_analysis")
        s.ok(s.l.cusparseSpSM_solve(s.h, opa, opb, al, d, mb, mc, vt, 0, sd), "SpSM_solve")
        got = load(s.get(pc, cb), (n, cols))
        want = np.linalg.solve(tri(a, opa, fill, unit), -0.75 * ob.astype(np.float64))
        s.l.cusparseSpSM_destroyDescr(sd)
        s.l.cusparseDestroyDnMat(mb)
        s.l.cusparseDestroyDnMat(mc)
        s.l.cusparseDestroySpMat(d)
        return rel(got, want), tol(dt)

    case(run)


for dt in (np.float32, np.float64):
    # every format, op, fill and diagonal type on small matrices
    for n in (1, 7, 64):
        for fmt in ("csr", "csc", "coo"):
            for op in (0, 1):
                for fill in (LOWER, UPPER):
                    for unit in (NON_UNIT, UNIT):
                        spsv_case(dt, n, "rand", fmt, op, fill, unit)
    spsv_case(dt, 64, "rand", "csr", 0, LOWER, NON_UNIT, I64, 1)
    spsv_case(dt, 64, "rand", "coo", 1, UPPER, UNIT, I64, 1)
    spsv_case(dt, 64, "rand", "csc", 0, UPPER, NON_UNIT, I32, 1)
    # larger: random, deep and wide structures
    for n, kind in ((300, "rand"), (2000, "rand"), (400, "deep"), (300, "band"), (600, "mixed"), (12000, "wide")):
        for fmt, op, fill, unit in (("csr", 0, LOWER, NON_UNIT), ("csr", 1, UPPER, UNIT), ("coo", 1, LOWER, NON_UNIT),
                                    ("csc", 0, UPPER, NON_UNIT)):
            spsv_case(dt, n, kind, fmt, op, fill, unit)
    spsv_case(dt, 300, "rand", "csr", 0, LOWER, NON_UNIT, inplace=True)
    spsv_case(dt, 300, "rand", "csc", 1, LOWER, NON_UNIT, device=True)
    spsv_case(dt, 300, "rand", "csr", 0, UPPER, NON_UNIT, update=True)
    spsv_case(dt, 300, "rand", "coo", 1, LOWER, UNIT, update=True, inplace=True)
    for n in (64, 300):
        for opb in (0, 1):
            for order in (COL, ROW):
                spsm_case(dt, n, "rand", "csr" if opb == 0 else "coo", opb, opb, order, LOWER if order == COL else UPPER,
                          NON_UNIT if n == 64 else UNIT)
    spsm_case(dt, 1000, "wide", "csr", 0, 0, COL, LOWER, NON_UNIT, cols=8)
    spsm_case(dt, 200, "deep", "csc", 1, 1, ROW, UPPER, NON_UNIT, cols=3)
    spsm_case(dt, 200, "band", "csr", 0, 0, COL, LOWER, UNIT, cols=3)
    spsm_case(dt, 300, "mixed", "coo", 1, 0, ROW, LOWER, NON_UNIT, cols=40)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Sp(a.lib)
    for f in ("cusparseSpSV_createDescr", "cusparseSpSM_createDescr"):
        getattr(s.l, f).restype = c_int
    s.l.cusparseSpSV_updateMatrix.argtypes = [c_void_p, c_void_p, c_void_p, c_int]
    s.l.cusparseSpMatSetAttribute.argtypes = [c_void_p, c_int, c_void_p, c_size_t]
    npass = nfail = 0
    for c in CASES:
        name = c.__defaults__[-1]
        if a.k and a.k not in name:
            continue
        try:
            e, t = c(s)
            ok = e <= t
        except Exception:  # noqa: BLE001
            traceback.print_exc()
            e, t, ok = float("nan"), 0.0, False
        npass += ok
        nfail += not ok
        if a.v or not ok:
            print("%-6s %-60s err %.3g (tol %.3g)" % ("PASS" if ok else "FAIL", name, e, t), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
