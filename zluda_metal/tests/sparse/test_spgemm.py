#!/usr/bin/env python3
"""ZLUDA's cuSPARSE SpGEMM (src/sparse/spgemm.rs) against scipy: C = alpha op(A) op(B) + beta C.

The documented call sequence (workEstimation and compute each queried for a buffer size and then run, SpMatGetSize,
CsrSetPointers, copy) on random matrices with empty rows and columns, A and B in CSR / CSC / COO with 32- and 64-bit
indices and base 0 / 1, op N and T, f32 and f64; C with 32- or 64-bit indices and base 0 / 1, empty (beta 0) or
holding entries of its own (beta nonzero: C's structure joins the product's); skewed rows; an empty product.
Checks C's structure (sorted, the exact union) and values (relative error within f32 1e-5, f64 1e-13) and
getNumProducts. The SpGEMMreuse sequence (structure once, values computed again for new A / B values and
with beta 1) on the same kinds of operands.

  test_spgemm.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np
import scipy.sparse as sp

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_sparse import Sp, make_mat, scal, I32, I64, R32F, R64F  # noqa: E402

c_int, c_void_p, c_size_t, c_int64 = ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int64
rng = np.random.default_rng(11)


def tol(dt):
    return 1e-5 if dt == np.float32 else 1e-13


def rand(m, n, density, dt, skew=False):
    a = sp.random(m, n, density=density, random_state=rng, format="lil", dtype=np.float64)
    if m > 3:
        a[2, :] = 0  # an empty row
    if n > 3:
        a[:, n - 2] = 0  # an empty column
    if skew and m > 5:
        a[5, :] = rng.standard_normal(n)  # a full row
    a = a.toarray()
    a[a != 0] = rng.standard_normal(int((a != 0).sum()))
    return a.astype(dt)


CASES = []


def case(dt, m, k, n, dens, fa="csr", fb="csr", opa=0, opb=0, itype=I32, base=0, cit=I32, cbase=0, beta=0.0,
         skew=False):
    name = "spgemm_%s_%dx%dx%d_%s%s_a%d_b%d_i%d_b%d_c%d_cb%d%s%s" % (
        np.dtype(dt).name, m, k, n, fa, fb, opa, opb, itype, base, cit, cbase, "_beta" if beta else "",
        "_skew" if skew else "")

    def run(s, name=name):
        vt = R32F if dt == np.float32 else R64F
        oa = rand(m, k, dens, dt, skew)
        ob = rand(k, n, dens, dt)
        a, b = (oa.T.copy() if opa else oa), (ob.T.copy() if opb else ob)
        da, ka = make_mat(s, a, fa, itype, base, shuffle=True)
        db, kb = make_mat(s, b, fb, itype, base, shuffle=True)
        it = np.int32 if cit == I32 else np.int64
        c0 = None
        dc = c_void_p()
        if beta:
            c0 = rand(m, n, dens / 2, dt)
            dc, kc = make_mat(s, c0, "csr", cit, cbase)
        else:
            s.ok(s.l.cusparseCreateCsr(ctypes.byref(dc), m, n, 0, None, None, None, cit, cit, cbase, vt), "CreateCsr")
        al, _k1 = scal(1.25, dt, s, False)
        be, _k2 = scal(beta, dt, s, False)
        sd = c_void_p()
        s.ok(s.l.cusparseSpGEMM_createDescr(ctypes.byref(sd)), "SpGEMM_createDescr")
        size1 = c_size_t()
        s.ok(s.l.cusparseSpGEMM_workEstimation(s.h, opa, opb, al, da, db, be, dc, vt, 0, sd, ctypes.byref(size1), None),
             "workEstimation size")
        buf1 = s.cu.alloc(bytes(max(size1.value, 1)))
        s.ok(s.l.cusparseSpGEMM_workEstimation(s.h, opa, opb, al, da, db, be, dc, vt, 0, sd, ctypes.byref(size1),
                                               c_void_p(buf1)), "workEstimation")
        nprod = c_int64()
        s.ok(s.l.cusparseSpGEMM_getNumProducts(sd, ctypes.byref(nprod)), "getNumProducts")
        want_prod = int(sum((ob[kk] != 0).sum() for kk in np.nonzero(oa)[1]))
        size2 = c_size_t()
        s.ok(s.l.cusparseSpGEMM_compute(s.h, opa, opb, al, da, db, be, dc, vt, 0, sd, ctypes.byref(size2), None),
             "compute size")
        buf2 = s.cu.alloc(bytes(max(size2.value, 1)))
        s.ok(s.l.cusparseSpGEMM_compute(s.h, opa, opb, al, da, db, be, dc, vt, 0, sd, ctypes.byref(size2),
                                        c_void_p(buf2)), "compute")
        r, c, nnz = c_int64(), c_int64(), c_int64()
        s.ok(s.l.cusparseSpMatGetSize(dc, ctypes.byref(r), ctypes.byref(c), ctypes.byref(nnz)), "SpMatGetSize")
        # the structure scipy gives (explicit zeros kept: the symbolic product)
        pa = sp.csr_matrix(oa != 0, dtype=np.float64)
        pb = sp.csr_matrix(ob != 0, dtype=np.float64)
        pat = (pa @ pb)
        if beta:
            pat = pat + sp.csr_matrix(c0 != 0, dtype=np.float64)
        pat = sp.csr_matrix(pat)
        pat.sort_indices()
        e = 0.0 if nnz.value == pat.nnz else 1.0
        e = max(e, 0.0 if nprod.value == want_prod else 1.0)
        prp, pci = s.dev(np.zeros(m + 1, it)), s.dev(np.zeros(max(nnz.value, 1), it))
        pcv = s.dev(np.zeros(max(nnz.value, 1), dt))
        s.ok(s.l.cusparseCsrSetPointers(dc, c_void_p(prp), c_void_p(pci), c_void_p(pcv)), "CsrSetPointers")
        s.ok(s.l.cusparseSpGEMM_copy(s.h, opa, opb, al, da, db, be, dc, vt, 0, sd), "copy")
        rp = s.get(prp, np.zeros(m + 1, it)) - cbase
        ci = s.get(pci, np.zeros(max(nnz.value, 1), it))[:nnz.value] - cbase
        cv = s.get(pcv, np.zeros(max(nnz.value, 1), dt))[:nnz.value]
        if not (np.array_equal(rp, pat.indptr) and np.array_equal(ci, pat.indices)):
            e = max(e, 1.0)
        else:
            want = 1.25 * (oa.astype(np.float64) @ ob.astype(np.float64))
            if beta:
                want += beta * c0.astype(np.float64)
            got = np.zeros((m, n))
            rows = np.repeat(np.arange(m), np.diff(rp))
            got[rows, ci] = cv
            den = max(np.max(np.abs(want)) if want.size else 0, 1e-30)
            e = max(e, float(np.max(np.abs(got - want)) / den) if want.size else 0.0)
        s.l.cusparseSpGEMM_destroyDescr(sd)
        for d in (da, db, dc):
            s.l.cusparseDestroySpMat(d)
        return e, tol(dt)

    CASES.append(run)


for dt in (np.float32, np.float64):
    for (m, k, n, dens) in ((1, 1, 1, 1.0), (7, 5, 9, 0.5), (60, 40, 50, 0.1), (300, 200, 250, 0.02)):
        case(dt, m, k, n, dens)
        case(dt, m, k, n, dens, beta=-0.5)
    case(dt, 300, 200, 250, 0.02, "csc", "coo", opa=1, itype=I64, base=1, cit=I64, cbase=1)
    case(dt, 300, 200, 250, 0.02, "coo", "csr", opb=1, cit=I32, cbase=1, beta=2.0)
    case(dt, 60, 40, 50, 0.1, "csr", "csc", opa=1, opb=1, itype=I32, base=1)
    case(dt, 2000, 1500, 1800, 0.003, skew=True)
    case(dt, 50, 30, 40, 0.0)  # an empty product


def reuse_case(dt, m, k, n, dens, fa="csr", fb="csr", opa=0, opb=0, itype=I32, base=0, cit=I32, cbase=0):
    name = "spgemmreuse_%s_%dx%dx%d_%s%s_a%d_b%d_i%d_b%d_c%d_cb%d" % (np.dtype(dt).name, m, k, n, fa, fb, opa, opb,
                                                                    itype, base, cit, cbase)

    def run(s, name=name):
        """SpGEMMreuse: workEstimation, nnz, CsrSetPointers, copy, then compute three times: beta 0, new values of A
        and B (same structure, written over their values arrays), beta 1 (C's own values added)"""
        vt = R32F if dt == np.float32 else R64F
        oa, ob = rand(m, k, dens, dt), rand(k, n, dens, dt)
        a, b = (oa.T.copy() if opa else oa), (ob.T.copy() if opb else ob)
        da, ka = make_mat(s, a, fa, itype, base)
        db, kb = make_mat(s, b, fb, itype, base)
        dc = c_void_p()
        s.ok(s.l.cusparseCreateCsr(ctypes.byref(dc), m, n, 0, None, None, None, cit, cit, cbase, vt), "CreateCsr")
        sd = c_void_p()
        s.ok(s.l.cusparseSpGEMM_createDescr(ctypes.byref(sd)), "SpGEMM_createDescr")
        sz = [c_size_t() for _ in range(5)]
        s.ok(s.l.cusparseSpGEMMreuse_workEstimation(s.h, opa, opb, da, db, dc, 0, sd, ctypes.byref(sz[0]), None),
             "workEstimation size")
        b1 = s.cu.alloc(bytes(max(sz[0].value, 1)))
        s.ok(s.l.cusparseSpGEMMreuse_workEstimation(s.h, opa, opb, da, db, dc, 0, sd, ctypes.byref(sz[0]), c_void_p(b1)),
             "workEstimation")
        s.ok(s.l.cusparseSpGEMMreuse_nnz(s.h, opa, opb, da, db, dc, 0, sd, ctypes.byref(sz[1]), None,
                                         ctypes.byref(sz[2]), None, ctypes.byref(sz[3]), None), "nnz sizes")
        bs = [c_void_p(s.cu.alloc(bytes(max(x.value, 1)))) for x in sz[1:4]]
        s.ok(s.l.cusparseSpGEMMreuse_nnz(s.h, opa, opb, da, db, dc, 0, sd, ctypes.byref(sz[1]), bs[0],
                                         ctypes.byref(sz[2]), bs[1], ctypes.byref(sz[3]), bs[2]), "nnz")
        r, c, nnz = c_int64(), c_int64(), c_int64()
        s.ok(s.l.cusparseSpMatGetSize(dc, ctypes.byref(r), ctypes.byref(c), ctypes.byref(nnz)), "SpMatGetSize")
        pat = sp.csr_matrix(sp.csr_matrix(oa != 0, dtype=np.float64) @ sp.csr_matrix(ob != 0, dtype=np.float64))
        pat.sort_indices()
        if nnz.value != pat.nnz:
            return 1.0, tol(dt)
        it = np.int32 if cit == I32 else np.int64
        prp, pci = s.dev(np.zeros(m + 1, it)), s.dev(np.zeros(max(nnz.value, 1), it))
        pcv = s.dev(np.full(max(nnz.value, 1), np.nan, dt))
        s.ok(s.l.cusparseCsrSetPointers(dc, c_void_p(prp), c_void_p(pci), c_void_p(pcv)), "CsrSetPointers")
        s.ok(s.l.cusparseSpGEMMreuse_copy(s.h, opa, opb, da, db, dc, 0, sd, ctypes.byref(sz[4]), None), "copy size")
        b5 = s.cu.alloc(bytes(max(sz[4].value, 1)))
        s.ok(s.l.cusparseSpGEMMreuse_copy(s.h, opa, opb, da, db, dc, 0, sd, ctypes.byref(sz[4]), c_void_p(b5)), "copy")
        rp = s.get(prp, np.zeros(m + 1, it)) - cbase
        ci = s.get(pci, np.zeros(max(nnz.value, 1), it))[:nnz.value] - cbase
        if not (np.array_equal(rp, pat.indptr) and np.array_equal(ci, pat.indices)):
            return 1.0, tol(dt)
        rows = np.repeat(np.arange(m), np.diff(rp))

        def values():
            got = np.zeros((m, n))
            got[rows, ci] = s.get(pcv, np.zeros(max(nnz.value, 1), dt))[:nnz.value]
            return got

        def err(got, want):
            den = max(np.max(np.abs(want)) if want.size else 0, 1e-30)
            return float(np.max(np.abs(got - want)) / den) if want.size else 0.0

        al, _k1 = scal(1.25, dt, s, False)
        zero, _k2 = scal(0.0, dt, s, False)
        one, _k3 = scal(1.0, dt, s, False)
        s.ok(s.l.cusparseSpGEMMreuse_compute(s.h, opa, opb, al, da, db, zero, dc, vt, 0, sd), "compute")
        e = err(values(), 1.25 * (oa.astype(np.float64) @ ob.astype(np.float64)))
        # new values, same structure: the values arrays rewritten in their stored order
        oa2, ob2 = oa * 2 - 0.5 * (oa != 0), ob * -1.5
        for o2, mat, fmt, keep, op in ((oa2, a, fa, ka, opa), (ob2, b, fb, kb, opb)):
            src = o2.T if op else o2
            rr, cc = (np.nonzero(mat.T)[::-1] if fmt == "csc" else np.nonzero(mat))
            new = np.ascontiguousarray(src[rr, cc].astype(dt))
            s.cu.check(s.cu.cuMemcpyHtoD_v2(keep[2], new.tobytes(), new.nbytes), "write values")
        s.ok(s.l.cusparseSpGEMMreuse_compute(s.h, opa, opb, al, da, db, zero, dc, vt, 0, sd), "compute 2")
        want2 = 1.25 * (oa2.astype(np.float64) @ ob2.astype(np.float64))
        e = max(e, err(values(), want2))
        s.ok(s.l.cusparseSpGEMMreuse_compute(s.h, opa, opb, al, da, db, one, dc, vt, 0, sd), "compute 3")
        e = max(e, err(values(), 2 * want2))
        s.l.cusparseSpGEMM_destroyDescr(sd)
        for d in (da, db, dc):
            s.l.cusparseDestroySpMat(d)
        return e, tol(dt) * 2

    CASES.append(run)


for dt in (np.float32, np.float64):
    reuse_case(dt, 7, 5, 9, 0.5)
    reuse_case(dt, 300, 200, 250, 0.02, "csc", "coo", opa=1, itype=I64, base=1, cit=I64, cbase=1)
    reuse_case(dt, 60, 40, 50, 0.1, "coo", "csc", opb=1, cit=I32, cbase=1)
reuse_case(np.float64, 50, 30, 40, 0.0)  # an empty product


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    s = Sp(a.lib)
    s.l.cusparseSpGEMM_createDescr.restype = c_int
    s.l.cusparseCreateCsr.argtypes = [c_void_p, c_int64, c_int64, c_int64, c_void_p, c_void_p, c_void_p, c_int, c_int,
                                      c_int, c_int]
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
