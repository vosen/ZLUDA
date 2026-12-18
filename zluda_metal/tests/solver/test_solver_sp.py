#!/usr/bin/env python3
"""ZLUDA's cusolverSp (src/solver/sp.rs) against numpy, for S / D / C / Z and index bases 0 / 1: csrlsvqr and
csrlsvchol (device and Host forms) and csrlsvluHost on random sparse systems (x against numpy's solve, singularity
-1), the sparse factorizations on 2D grid systems (2500, 22500 and 90000 rows) and irregular ones (1500 rows: the
residual), their singularity reports (the first failing pivot of a matrix singular at a known column, at 12, 60 and
1500 rows), csreigvsi (24 and 2500 rows; device and Host) for an eigenvalue of a Hermitian matrix with known
spectrum, and XcsrissymHost.

  test_solver_sp.py [--lib LIB] [-k SUBSTR] [-v]
"""
import argparse
import ctypes
import os
import sys
import traceback

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_void_p, c_int, c_float, c_double = ctypes.c_void_p, ctypes.c_int, ctypes.c_float, ctypes.c_double
TYPES = (("S", np.float32, c_float, 1e-4), ("D", np.float64, c_double, 1e-11), ("C", np.complex64, c_float, 1e-4),
         ("Z", np.complex128, c_double, 1e-11))
CASES = []


class C32(ctypes.Structure):
    _fields_ = [("re", c_float), ("im", c_float)]


class C64(ctypes.Structure):
    _fields_ = [("re", c_double), ("im", c_double)]


def case(f):
    CASES.append(f)
    return f


class Sp:
    def __init__(self, lib):
        os.environ["ZLUDA_METAL_BACKEND"] = "agx"
        self.cu = ptxconf.Cuda(lib)
        self.l = self.cu.l
        self.h = c_void_p()
        self.ok(self.l.cusolverSpCreate(ctypes.byref(self.h)), "cusolverSpCreate")
        self.rng = np.random.default_rng(77)

    def ok(self, r, what):
        if r != 0:
            raise RuntimeError("%s returned %d" % (what, r))

    def descr(self, base):
        d = c_void_p()
        self.ok(self.l.cusparseCreateMatDescr(ctypes.byref(d)), "CreateMatDescr")
        self.ok(self.l.cusparseSetMatIndexBase(d, base), "SetMatIndexBase")
        return d

    def dev(self, a):
        return c_void_p(self.cu.alloc(np.ascontiguousarray(a).tobytes()))

    def get(self, p, dt, n):
        return np.frombuffer(self.cu.read(p.value, n * np.dtype(dt).itemsize), dt).copy()


def csr(a, base):
    r, c = np.nonzero(a)
    ptr = np.concatenate([[0], np.cumsum(np.bincount(r, minlength=a.shape[0]))]).astype(np.int32) + base
    return a[r, c], ptr, (c + base).astype(np.int32)


def rnd(s, m, dt, density=0.15):
    a = s.rng.standard_normal((m, m)) * (s.rng.random((m, m)) < density)
    if np.issubdtype(dt, np.complexfloating):
        a = a + 1j * s.rng.standard_normal((m, m)) * (a != 0)
    return a


def operands(s, a, dt, host, base):
    """(vals, rowptr, colind) as device pointers or host arrays (kept alive by the caller)"""
    v, p, c = csr(a, base)
    v = v.astype(dt)
    if host:
        return v, p, c, [x.ctypes.data_as(c_void_p) for x in (v, p, c)]
    ptrs = [s.dev(x) for x in (v, p, c)]
    return v, p, c, ptrs


def vec(s, x, host):
    x = np.ascontiguousarray(x)
    return (x, x.ctypes.data_as(c_void_p)) if host else (x, s.dev(x))


def read(s, x, ptr, host, dt, n):
    return x.copy() if host else s.get(ptr, dt, n)


def lsv(s, fn, a, b, dt, rt, host, base, tol=1e-12):
    m = a.shape[0]
    keep = operands(s, a, dt, host, base)
    bv, bp = vec(s, b.astype(dt), host)
    xv, xp = vec(s, np.zeros(m, dt), host)
    sing = c_int(-7)
    d = s.descr(base)
    f = getattr(s.l, fn)
    f.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, rt, c_int, c_void_p,
                  c_void_p]
    s.ok(f(s.h, m, len(keep[0]), d, *keep[3], bp, tol, 0, xp, ctypes.byref(sing)), fn)
    s.l.cusparseDestroyMatDescr(d)
    return read(s, xv, xp, host, dt, m), sing.value


@case
def lsv_solve(s):
    """csrlsvqr / csrlsvchol (device and Host) and csrlsvluHost against numpy"""
    e = 0.0
    for p, dt, rt, tol in TYPES:
        for base in (0, 1):
            m = 37
            a = rnd(s, m, dt) + np.eye(m) * 4
            spd = a @ a.conj().T + np.eye(m)  # (dense: Cholesky reads the lower triangle)
            b = s.rng.standard_normal(m) + (1j * s.rng.standard_normal(m) if np.issubdtype(dt, np.complexfloating) else 0)
            for name, mat in (("csrlsvqr", a), ("csrlsvqrHost", a), ("csrlsvluHost", a), ("csrlsvchol", spd),
                              ("csrlsvcholHost", spd)):
                x, sing = lsv(s, "cusolverSp%s%s" % (p, name), mat, b, dt, rt, name.endswith("Host"), base)
                want = np.linalg.solve(mat.astype(dt).astype(np.complex128), b.astype(dt))
                err = np.max(np.abs(x - want)) / np.max(np.abs(want))
                if sing != -1 or not err < tol * 10:
                    print("  %s%s base %d: singularity %d, error %.3g" % (p, name, base, sing, err))
                    e = max(e, 1.0)
    return e, 0.5


@case
def lsv_singular(s):
    """the singularity index: LU / Cholesky at the first bad pivot, QR at a zero column's index"""
    e = 0.0
    for p, dt, rt, tol in TYPES:
        m = 12
        diag = np.diag(np.arange(1.0, m + 1))
        a = diag.copy()
        a[5, 5] = 0.0  # LU: pivot 5 is 0; QR: R(5, 5) = 0
        b = np.ones(m)
        for name, want in (("csrlsvqr", 5), ("csrlsvqrHost", 5), ("csrlsvluHost", 5)):
            _, sing = lsv(s, "cusolverSp%s%s" % (p, name), a, b, dt, rt,
                          name.endswith("Host"), 0)
            if sing != want:
                print("  %s%s: singularity %d, want %d" % (p, name, sing, want))
                e = 1.0
        c = diag.copy()
        c[7, 7] = -2.0  # not positive definite at 7
        for name in ("csrlsvchol", "csrlsvcholHost"):
            _, sing = lsv(s, "cusolverSp%s%s" % (p, name), c, b, dt, rt, name.endswith("Host"), 1)
            if sing != 7:
                print("  %s%s: singularity %d, want 7" % (p, name, sing))
                e = 1.0
        # tol: a pivot of 1e-3 is singular at tol 1e-2
        d = diag.copy()
        d[3, 3] = 1e-3
        _, sing = lsv(s, "cusolverSp%scsrlsvqr" % p, d, b, dt, rt, False, 0, tol=1e-2)
        if sing != 3:
            print("  %scsrlsvqr tol: singularity %d, want 3" % (p, sing))
            e = 1.0
    return e, 0.5


@case
def eigvsi(s):
    """csreigvsi (device and Host): the eigenvalue of a Hermitian matrix nearest mu0, and its vector"""
    e = 0.0
    for p, dt, rt, tol in TYPES:
        cplx = np.issubdtype(dt, np.complexfloating)
        m = 24
        q, _ = np.linalg.qr(s.rng.standard_normal((m, m)) + (1j * s.rng.standard_normal((m, m)) if cplx else 0))
        lam = np.arange(1, m + 1) * 1.5
        a = (q * lam) @ q.conj().T
        a = a.astype(dt)
        for host in (False, True):
            keep = operands(s, a, dt, host, 1)
            x0v, x0p = vec(s, np.ones(m, dt), host)
            xv, xp = vec(s, np.zeros(m, dt), host)
            muv, mup = vec(s, np.zeros(1, dt), host)
            d = s.descr(1)
            fn = "cusolverSp%scsreigvsi%s" % (p, "Host" if host else "")
            f = getattr(s.l, fn)
            st = {"S": c_float, "D": c_double, "C": C32, "Z": C64}[p]
            f.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, st, c_void_p, c_int, rt,
                          c_void_p, c_void_p]
            mu0 = 10.2  # nearest 10.5 = lam[6]
            mu0v = st(mu0, 0.0) if cplx else st(mu0)
            s.ok(f(s.h, m, len(keep[0]), d, *keep[3], mu0v, x0p, 100, 1e-12 if p in "DZ" else 1e-6, mup, xp), fn)
            s.l.cusparseDestroyMatDescr(d)
            mu = read(s, muv, mup, host, dt, 1)[0]
            x = read(s, xv, xp, host, dt, m).astype(np.complex128)
            res = np.linalg.norm(a.astype(np.complex128) @ x - mu * x) / np.linalg.norm(x)
            # (the iteration stops when mu settles, |mu_k - mu_k-1| <= eps |mu_k|: mu's error is about the square of
            # the vector's, so the vector is accurate to about sqrt(eps))
            eps = 1e-12 if p in "DZ" else 1e-6
            if abs(mu - 10.5) > tol * 100 or res > 30 * np.sqrt(eps * 10.5):
                print("  %s: mu %s, residual %.3g" % (fn, mu, res))
                e = 1.0
    return e, 0.5


@case
def eigvsi_sparse(s):
    """csreigvsi above 32 rows (a sparse LU of A - mu0 I): the 5-point Laplacian of a 50 x 50 grid, whose smallest
    eigenvalue is 4 - 4 cos(pi / 51), from mu0 = 0, device and Host"""
    e = 0.0
    k = 50
    a64 = grid(k)
    want = 4 - 4 * np.cos(np.pi / (k + 1))
    for p, dt, rt, tol in TYPES:
        cplx = np.issubdtype(dt, np.complexfloating)
        m = a64.shape[0]
        for host in (False, True):
            v, ip, ix = a64.data.astype(dt), a64.indptr.astype(np.int32), a64.indices.astype(np.int32)
            ptrs = [x.ctypes.data_as(c_void_p) for x in (v, ip, ix)] if host else [s.dev(x) for x in (v, ip, ix)]
            x0v, x0p = vec(s, np.ones(m, dt), host)
            xv, xp = vec(s, np.zeros(m, dt), host)
            muv, mup = vec(s, np.zeros(1, dt), host)
            d = s.descr(0)
            fn = "cusolverSp%scsreigvsi%s" % (p, "Host" if host else "")
            f = getattr(s.l, fn)
            st = {"S": c_float, "D": c_double, "C": C32, "Z": C64}[p]
            f.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, st, c_void_p, c_int, rt,
                          c_void_p, c_void_p]
            eps = 1e-12 if p in "DZ" else 1e-6
            s.ok(f(s.h, m, a64.nnz, d, *ptrs, st(0.0, 0.0) if cplx else st(0.0), x0p, 200, eps, mup, xp), fn)
            s.l.cusparseDestroyMatDescr(d)
            mu = read(s, muv, mup, host, dt, 1)[0]
            x = read(s, xv, xp, host, dt, m).astype(np.complex128)
            res = np.linalg.norm(a64 @ x - mu * x) / np.linalg.norm(x)
            if abs(mu - want) > want * (1e-8 if p in "DZ" else 1e-3) or res > 30 * np.sqrt(eps * 8):
                print("  %s: mu %s (want %.12g), residual %.3g" % (fn, mu, want, res))
                e = 1.0
    return e, 0.5


@case
def issym(s):
    """XcsrissymHost: symmetric and non-symmetric patterns (row offsets and ends given apart)"""
    e = 0.0
    f = s.l.cusolverSpXcsrissymHost
    f.argtypes = [c_void_p, c_int, c_int, c_void_p] + [c_void_p] * 4
    for sym, base in ((True, 0), (False, 0), (True, 1), (False, 1)):
        m = 15
        a = s.rng.random((m, m)) < 0.2
        if sym:
            a = a | a.T
        else:
            a[0, m - 1], a[m - 1, 0] = True, False
        _, ptr, col = csr(a.astype(float), base)
        start, end = ptr[:-1].copy(), ptr[1:].copy()
        d = s.descr(base)
        out = c_int(-1)
        s.ok(f(s.h, m, len(col), d, start.ctypes.data_as(c_void_p), end.ctypes.data_as(c_void_p),
               col.ctypes.data_as(c_void_p), ctypes.byref(out)), "XcsrissymHost")
        s.l.cusparseDestroyMatDescr(d)
        e += float(out.value != int(sym))
    return e, 0.5


def grid(k, skew=0.0, shift=0.0, herm=0.0):
    """the 5-point Laplacian on a k x k grid (scipy CSR): `skew` makes it nonsymmetric, `herm` adds i herm to the
    off-diagonal entries below the diagonal and -i herm above (Hermitian), `shift` to the diagonal"""
    import scipy.sparse as sp
    d = sp.diags([-1 - skew + 1j * herm, 2 + shift / 2, -1 + skew - 1j * herm], [-1, 0, 1], shape=(k, k))
    i = sp.identity(k)
    a = (sp.kron(i, d) + sp.kron(d, i)).tocsr()
    a.sort_indices()
    return a if herm else a.real.tocsr()


def lsv_csr(s, fn, a, b, dt, rt, host, base, tol=1e-12):
    """lsv for a scipy CSR matrix"""
    m = a.shape[0]
    v, p, c = a.data.astype(dt), (a.indptr + base).astype(np.int32), (a.indices + base).astype(np.int32)
    ptrs = [x.ctypes.data_as(c_void_p) for x in (v, p, c)] if host else [s.dev(x) for x in (v, p, c)]
    bv, bp = vec(s, b.astype(dt), host)
    xv, xp = vec(s, np.zeros(m, dt), host)
    sing = c_int(-7)
    d = s.descr(base)
    f = getattr(s.l, fn)
    f.argtypes = [c_void_p, c_int, c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p, rt, c_int, c_void_p,
                  c_void_p]
    s.ok(f(s.h, m, a.nnz, d, *ptrs, bp, tol, 0, xp, ctypes.byref(sing)), fn)
    s.l.cusparseDestroyMatDescr(d)
    return read(s, xv, xp, host, dt, m), sing.value


@case
def lsv_sparse_grid(s):
    """the sparse factorizations (above 32 rows): 2D grid systems of 2500 rows for every type, method and form, the
    relative residual |A x - b| / |b|; and 22500 rows in double (Givens QR's leading entries then underflow when
    squared)"""
    e = 0.0
    for p, dt, rt, tol in TYPES:
        cx = np.issubdtype(dt, np.complexfloating)
        spd = grid(50, shift=0.2, herm=0.3 if cx else 0.0)
        gen = grid(50, skew=0.4, herm=0.2 if cx else 0.0)
        b = s.rng.standard_normal(spd.shape[0]) + (1j * s.rng.standard_normal(spd.shape[0]) if cx else 0)
        for name, mat in (("csrlsvqr", gen), ("csrlsvqrHost", gen), ("csrlsvluHost", gen), ("csrlsvchol", spd),
                          ("csrlsvcholHost", spd)):
            x, sing = lsv_csr(s, "cusolverSp%s%s" % (p, name), mat, b, dt, rt, name.endswith("Host"), 1)
            m64 = mat.astype(np.complex128 if cx else np.float64)
            r = np.max(np.abs(m64 @ x.astype(np.complex128) - b.astype(dt))) / np.max(np.abs(b))
            if sing != -1 or not r < tol * 10:
                print("  %s%s: singularity %d, residual %.3g" % (p, name, sing, r))
                e = 1.0
    big = grid(150, skew=0.3)
    b = s.rng.standard_normal(big.shape[0])
    for name in ("csrlsvqrHost", "csrlsvluHost"):
        x, sing = lsv_csr(s, "cusolverSpD" + name, big, b, np.float64, c_double, True, 0)
        r = np.max(np.abs(big @ x - b)) / np.max(np.abs(b))
        if sing != -1 or not r < 1e-10:
            print("  D%s 22500: singularity %d, residual %.3g" % (name, sing, r))
            e = 1.0
    # 90000 rows: QR's dense tail meets a subnormal leading entry (rounding residue), whose reciprocal overflows
    import scipy.sparse as sp
    t = sp.diags([-1.4, 2.2, -0.6], [-1, 0, 1], shape=(300, 300))
    big = (sp.kron(sp.eye(300), t) + sp.kron(t, sp.eye(300))).tocsr()
    big.sort_indices()
    b = s.rng.standard_normal(big.shape[0])
    x, sing = lsv_csr(s, "cusolverSpDcsrlsvqrHost", big, b, np.float64, c_double, True, 0)
    r = np.max(np.abs(big @ x - b)) / np.max(np.abs(b))
    if sing != -1 or not r < 1e-10:
        print("  DcsrlsvqrHost 90000: singularity %d, residual %.3g" % (sing, r))
        e = 1.0
    return e, 0.5


@case
def lsv_sparse_singular(s):
    """above 32 rows, a singular matrix's index is still the dense routine's (in A's own order)"""
    import scipy.sparse as sp
    e = 0.0
    m = 60
    for p, dt, rt, tol in TYPES:
        a = sp.diags([np.full(m - 1, 0.5), np.arange(1.0, m + 1), np.full(m - 1, 0.25)], [-1, 0, 1]).tolil()
        # column 40 zero: LU's pivot and QR's R(40, 40) vanish there
        a[:, 40] = 0.0
        a = a.tocsr()
        a.eliminate_zeros()
        b = np.ones(m)
        for name in ("csrlsvqr", "csrlsvqrHost", "csrlsvluHost"):
            _, sing = lsv_csr(s, "cusolverSp%s%s" % (p, name), a, b, dt, rt, name.endswith("Host"), 0)
            if sing != 40:
                print("  %s%s: singularity %d, want 40" % (p, name, sing))
                e = 1.0
        c = sp.diags([np.arange(1.0, m + 1)], [0]).tolil()
        c[45, 45] = -3.0
        for name in ("csrlsvchol", "csrlsvcholHost"):
            _, sing = lsv_csr(s, "cusolverSp%s%s" % (p, name), c.tocsr(), b, dt, rt, name.endswith("Host"), 0)
            if sing != 45:
                print("  %s%s: singularity %d, want 45" % (p, name, sing))
                e = 1.0
    return e, 0.5


@case
def lsv_sparse_random(s):
    """irregular matrices (random 1500 x 1500 at 5 per row): minimum degree ordering, and LU's dense tail; the
    relative residual for every type, LU and QR, and a singular one (a zero column) still reported; Cholesky
    (relaxed supernodes) of A A^H + I"""
    import scipy.sparse as sp
    e = 0.0
    m = 1500
    for p, dt, rt, tol in TYPES:
        cx = np.issubdtype(dt, np.complexfloating)
        a = sp.random(m, m, density=4.0 / m, random_state=s.rng, data_rvs=s.rng.standard_normal)
        if cx:
            a = a + 1j * sp.random(m, m, density=2.0 / m, random_state=s.rng, data_rvs=s.rng.standard_normal)
        a = (a + sp.diags(s.rng.standard_normal(m) * 2)).tocsr()
        a.sort_indices()
        b = s.rng.standard_normal(m) + (1j * s.rng.standard_normal(m) if cx else 0)
        ca = np.linalg.cond(a.toarray())
        for name in ("csrlsvluHost", "csrlsvqr"):
            x, sing = lsv_csr(s, "cusolverSp%s%s" % (p, name), a, b, dt, rt, name.endswith("Host"), 0)
            r = np.linalg.norm(a @ x - b) / np.linalg.norm(b)
            e = max(e, r / tol / ca if sing == -1 else 1e9)
        spd = (a @ a.conj().T + sp.eye(m)).tocsr()
        spd.sort_indices()
        ev = np.linalg.eigvalsh(spd.toarray())
        for name in ("csrlsvcholHost", "csrlsvchol"):
            x, sing = lsv_csr(s, "cusolverSp%s%s" % (p, name), spd, b, dt, rt, name.endswith("Host"), 0)
            r = np.linalg.norm(spd @ x - b) / np.linalg.norm(b)
            e = max(e, r / tol / (ev[-1] / ev[0]) if sing == -1 else 1e9)
        z = a.tolil()
        z[:, 700] = 0
        z = z.tocsr()
        z.eliminate_zeros()
        _, sing = lsv_csr(s, "cusolverSp%scsrlsvluHost" % p, z, b, dt, rt, True, 0)
        if sing != 700:
            print("  %scsrlsvluHost: singularity %d, want 700" % (p, sing))
            e = 1e9
    return e, 10.0



@case
def lsv_sparse_kkt(s):
    """a saddle-point matrix [[L, B], [0.7 B^T, 0]] (L a skewed 60 x 60 grid, B 3 entries per column, 4500 rows):
    the symmetric pattern is factored multifrontally, its zero diagonal block by pivots delayed to the fronts that
    hold their rows; the relative residual of csrlsvluHost for every type"""
    import scipy.sparse as sp
    e = 0.0
    k, nb = 60, 900
    t = sp.diags([-1.3, 2.2, -0.7], [-1, 0, 1], shape=(k, k))
    lap = sp.kron(sp.eye(k), t) + sp.kron(t, sp.eye(k))
    ri = np.concatenate([s.rng.choice(k * k, 3, replace=False) for _ in range(nb)])
    for p, dt, rt, tol in TYPES:
        cx = np.issubdtype(dt, np.complexfloating)
        vals = s.rng.standard_normal(3 * nb) + (1j * s.rng.standard_normal(3 * nb) if cx else 0)
        bm = sp.csr_matrix((vals, (ri, np.repeat(np.arange(nb), 3))), shape=(k * k, nb))
        a = sp.bmat([[lap, bm], [bm.T * 0.7, None]]).tocsr()
        a.sort_indices()
        b = s.rng.standard_normal(a.shape[0]) + (1j * s.rng.standard_normal(a.shape[0]) if cx else 0)
        x, sing = lsv_csr(s, "cusolverSp%scsrlsvluHost" % p, a, b, dt, rt, True, 0)
        r = np.linalg.norm(a @ x - b) / np.linalg.norm(b)
        if sing != -1 or not r < tol * 10:
            print("  %scsrlsvluHost: singularity %d, residual %.3g" % (p, sing, r))
            e = 1.0
    return e, 0.5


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
            e, t = c(s)
            ok = e <= t
        except Exception:  # noqa: BLE001
            traceback.print_exc()
            e, t, ok = float("nan"), 0.0, False
        npass += ok
        nfail += not ok
        if a.v or not ok:
            print("%-6s %-30s err %.3g (tol %.3g)" % ("PASS" if ok else "FAIL", c.__name__, e, t), flush=True)
    print("---- PASS %d, FAIL %d of %d" % (npass, nfail, npass + nfail))
    sys.exit(1 if nfail else 0)


if __name__ == "__main__":
    main()
