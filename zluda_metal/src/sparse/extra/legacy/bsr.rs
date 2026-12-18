//! cuSPARSE's block sparse row (BSR / general BSR) routines on the host: the conversions (csr2bsr / csr2gebsr and
//! their Nnz steps, bsr2csr / gebsr2csr, gebsr2gebsc, gebsr2gebsr), bsrmv / bsrxmv / bsrmm, the triangular solves
//! bsrsv2 / bsrsm2 and the incomplete factorizations bsrilu02 / bsric02.
//!
//! A BSR matrix is mb x nb blocks of rbd x cbd values, each block row's blocks in rowptr / colind (block columns
//! ascending), the values of block k at k rbd cbd, row-major within the block for CUSPARSE_DIRECTION_ROW (0) and
//! column-major for COLUMN (1). Every routine works on the element-level CSR view of the blocks (every value of a
//! stored block is an entry, zeros included): the products and solves as for CSR, the factorizations as ILU(0) /
//! IC(0) on that pattern, which is block ILU(0) / IC(0) with the diagonal blocks factored unpivoted. Zero pivots are
//! reported as the block row's index (with the base), as cuSPARSE reports them.

use super::*;

const DIR_ROW: c_int = 0;
const DIR_COL: c_int = 1;
const FILL_LOWER: c_int = 0;
const DIAG_UNIT: c_int = 1;

/// a BSR structure on the host (indices without the base)
struct Bsr {
    mb: usize,
    nb: usize,
    rbd: usize,
    cbd: usize,
    ptr: Vec<usize>,
    ind: Vec<i32>,
    row_major: bool,
}

impl Bsr {
    /// value index of element (i, j) of block k
    fn at(&self, k: usize, i: usize, j: usize) -> usize {
        k * self.rbd * self.cbd + if self.row_major { i * self.cbd + j } else { i + j * self.rbd }
    }

    fn nnzb(&self) -> usize {
        self.ptr[self.mb]
    }

    /// the element-level CSR view: (offsets, columns, the value index of each entry)
    fn elems(&self) -> (Vec<usize>, Vec<i32>, Vec<usize>) {
        let rows = self.mb * self.rbd;
        let mut ptr = Vec::with_capacity(rows + 1);
        let mut ind = Vec::with_capacity(self.nnzb() * self.rbd * self.cbd);
        let mut map = Vec::with_capacity(ind.capacity());
        ptr.push(0);
        for bi in 0..self.mb {
            for i in 0..self.rbd {
                for k in self.ptr[bi]..self.ptr[bi + 1] {
                    let bj = self.ind[k] as usize;
                    for j in 0..self.cbd {
                        ind.push((bj * self.cbd + j) as i32);
                        map.push(self.at(k, i, j));
                    }
                }
                ptr.push(ind.len());
            }
        }
        (ptr, ind, map)
    }
}

fn dir_ok(dir: c_int) -> R {
    if matches!(dir, DIR_ROW | DIR_COL) { Ok(()) } else { Err(CUSPARSE_STATUS_INVALID_VALUE) }
}

/// a BSR structure from device memory (block rows mb, block columns checked against nb)
unsafe fn bsr(dir: c_int, mb: c_int, nb: c_int, rp: u64, ci: u64, rbd: c_int, cbd: c_int, base: i32)
              -> Result<Bsr, cusparseStatus_t> {
    dir_ok(dir)?;
    if mb < 0 || nb < 0 || rbd < 1 || cbd < 1 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let nnzb = if mb == 0 { 0 } else { ri(rp + 4 * mb as u64, 1)?[0] - base };
    let (ptr, ind) = csr(rp, ci, mb, nnzb.max(0), base)?;
    if ind.iter().any(|&j| j < 0 || j >= nb) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    Ok(Bsr { mb: mb as usize, nb: nb as usize, rbd: rbd as usize, cbd: cbd as usize, ptr, ind, row_major: dir == DIR_ROW })
}

/// the BSR structure (rbd x cbd blocks, block rows ceil(m / rbd)) of an element pattern: a block wherever an entry
/// falls (block columns ascending)
fn blocks_of(m: usize, eptr: &[usize], eind: &[i32], rbd: usize, cbd: usize) -> (Vec<usize>, Vec<i32>) {
    let mb = m.div_ceil(rbd);
    let mut ptr = vec![0usize];
    let mut ind = Vec::new();
    for bi in 0..mb {
        let mut cols: Vec<i32> = (bi * rbd..((bi + 1) * rbd).min(m))
            .flat_map(|r| eind[eptr[r]..eptr[r + 1]].iter().map(|&c| c / cbd as i32))
            .collect();
        cols.sort_unstable();
        cols.dedup();
        ind.extend(cols);
        ptr.push(ind.len());
    }
    (ptr, ind)
}

/// the values of the BSR structure (ptr, ind) from an element matrix (entries outside it dropped, block positions
/// without an entry zero)
fn fill_blocks(b: &Bsr, m: usize, eptr: &[usize], eind: &[i32], ev: &[Cx]) -> Vec<Cx> {
    let mut v = vec![Cx::ZERO; b.nnzb() * b.rbd * b.cbd];
    for r in 0..m {
        let (bi, i) = (r / b.rbd, r % b.rbd);
        let row = &b.ind[b.ptr[bi]..b.ptr[bi + 1]];
        for e in eptr[r]..eptr[r + 1] {
            let c = eind[e] as usize;
            if let Ok(p) = row.binary_search(&((c / b.cbd) as i32)) {
                v[b.at(b.ptr[bi] + p, i, c % b.cbd)] = ev[e];
            }
        }
    }
    v
}

fn with_base(v: &[usize], base: i32) -> Vec<i32> {
    v.iter().map(|&x| x as i32 + base).collect()
}

// ------------------------------------------------------------------------------------------------ conversions

/// csr2gebsr's Nnz step: the block row offsets and the total
unsafe fn csr2gebsr_nnz(h: cusparseHandle_t, dir: c_int, m: c_int, n: c_int, da: *const MatDescr, rpa: u64, cia: u64,
                        dc: *const MatDescr, rpc: u64, rbd: c_int, cbd: c_int, total: *mut c_int) -> R {
    let hd = handle(h)?;
    dir_ok(dir)?;
    if m < 0 || n < 0 || rbd < 1 || cbd < 1 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (ba, bc) = (base_of(da)?, base_of(dc)?);
    let nnz = if m == 0 { 0 } else { ri(rpa + 4 * m as u64, 1)?[0] - ba };
    let (ep, ei) = csr(rpa, cia, m, nnz.max(0), ba)?;
    let (ptr, _) = blocks_of(m as usize, &ep, &ei, rbd as usize, cbd as usize);
    wi(rpc, &with_base(&ptr, bc))?;
    out_int(hd, total, *ptr.last().unwrap() as c_int)
}

unsafe fn csr2gebsr(h: cusparseHandle_t, vt: VT, dir: c_int, m: c_int, n: c_int, da: *const MatDescr, va: u64, rpa: u64,
                    cia: u64, dc: *const MatDescr, vc: u64, rpc: u64, cic: u64, rbd: c_int, cbd: c_int) -> R {
    handle(h)?;
    dir_ok(dir)?;
    if m < 0 || n < 0 || rbd < 1 || cbd < 1 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (ba, bc) = (base_of(da)?, base_of(dc)?);
    let nnz = if m == 0 { 0 } else { ri(rpa + 4 * m as u64, 1)?[0] - ba };
    let (ep, ei) = csr(rpa, cia, m, nnz.max(0), ba)?;
    let ev = rv(vt, va, nnz.max(0) as usize)?;
    let (ptr, ind) = blocks_of(m as usize, &ep, &ei, rbd as usize, cbd as usize);
    let b = Bsr { mb: ptr.len() - 1, nb: (n as usize).div_ceil(cbd as usize), rbd: rbd as usize, cbd: cbd as usize,
                  ptr, ind, row_major: dir == DIR_ROW };
    let v = fill_blocks(&b, m as usize, &ep, &ei, &ev);
    wi(rpc, &with_base(&b.ptr, bc))?;
    wi(cic, &b.ind.iter().map(|&j| j + bc).collect::<Vec<_>>())?;
    wv(vt, vc, &v)
}

/// gebsr2csr: every value of every block an entry; values only when vt is given
unsafe fn gebsr2csr(h: cusparseHandle_t, vt: Option<VT>, dir: c_int, mb: c_int, nb: c_int, da: *const MatDescr,
                    va: u64, rpa: u64, cia: u64, rbd: c_int, cbd: c_int, dc: *const MatDescr, vc: u64, rpc: u64,
                    cic: u64) -> R {
    handle(h)?;
    let (ba, bc) = (base_of(da)?, base_of(dc)?);
    let b = bsr(dir, mb, nb, rpa, cia, rbd, cbd, ba)?;
    let (ep, ei, map) = b.elems();
    wi(rpc, &with_base(&ep, bc))?;
    wi(cic, &ei.iter().map(|&j| j + bc).collect::<Vec<_>>())?;
    if let Some(vt) = vt {
        let v = rv(vt, va, b.nnzb() * b.rbd * b.cbd)?;
        wv(vt, vc, &map.iter().map(|&p| v[p]).collect::<Vec<_>>())?;
    }
    Ok(())
}

/// gebsr2gebsc: the block structure by block columns (the blocks themselves copied unchanged)
unsafe fn gebsr2gebsc(h: cusparseHandle_t, vt: VT, mb: c_int, nb: c_int, nnzb: c_int, va: u64, rpa: u64, cia: u64,
                      rbd: c_int, cbd: c_int, vc: u64, rowc: u64, ptrc: u64, copy: c_int, base: c_int) -> R {
    handle(h)?;
    if !matches!(copy, 0 | 1) || !matches!(base, 0 | 1) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let b = bsr(DIR_ROW, mb, nb, rpa, cia, rbd, cbd, base)?;
    if b.nnzb() != nnzb as usize {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let mut cnt = vec![0usize; b.nb + 1];
    for &j in &b.ind {
        cnt[j as usize + 1] += 1;
    }
    for j in 0..b.nb {
        cnt[j + 1] += cnt[j];
    }
    let mut next = cnt.clone();
    let mut rows = vec![0i32; b.nnzb()];
    let mut src = vec![0usize; b.nnzb()];
    for bi in 0..b.mb {
        for k in b.ptr[bi]..b.ptr[bi + 1] {
            let j = b.ind[k] as usize;
            rows[next[j]] = bi as i32 + base;
            src[next[j]] = k;
            next[j] += 1;
        }
    }
    wi(ptrc, &with_base(&cnt, base))?;
    wi(rowc, &rows)?;
    if copy == 1 {
        let bs = b.rbd * b.cbd;
        let v = rv(vt, va, b.nnzb() * bs)?;
        let out: Vec<Cx> = src.iter().flat_map(|&k| v[k * bs..(k + 1) * bs].iter().copied()).collect();
        wv(vt, vc, &out)?;
    }
    Ok(())
}

/// gebsr2gebsr's Nnz step: C's block structure covers every block of A's (as element patterns)
unsafe fn gebsr2gebsr_nnz(h: cusparseHandle_t, dir: c_int, mb: c_int, nb: c_int, nnzb: c_int, da: *const MatDescr,
                          rpa: u64, cia: u64, rbda: c_int, cbda: c_int, dc: *const MatDescr, rpc: u64, rbdc: c_int,
                          cbdc: c_int, total: *mut c_int) -> R {
    let hd = handle(h)?;
    let (ba, bc) = (base_of(da)?, base_of(dc)?);
    let a = bsr(dir, mb, nb, rpa, cia, rbda, cbda, ba)?;
    if a.nnzb() != nnzb as usize || rbdc < 1 || cbdc < 1 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (ep, ei, _) = a.elems();
    let (ptr, _) = blocks_of(a.mb * a.rbd, &ep, &ei, rbdc as usize, cbdc as usize);
    wi(rpc, &with_base(&ptr, bc))?;
    out_int(hd, total, *ptr.last().unwrap() as c_int)
}

unsafe fn gebsr2gebsr(h: cusparseHandle_t, vt: VT, dir: c_int, mb: c_int, nb: c_int, nnzb: c_int, da: *const MatDescr,
                      va: u64, rpa: u64, cia: u64, rbda: c_int, cbda: c_int, dc: *const MatDescr, vc: u64, rpc: u64,
                      cic: u64, rbdc: c_int, cbdc: c_int) -> R {
    handle(h)?;
    let (ba, bc) = (base_of(da)?, base_of(dc)?);
    let a = bsr(dir, mb, nb, rpa, cia, rbda, cbda, ba)?;
    if a.nnzb() != nnzb as usize || rbdc < 1 || cbdc < 1 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (ep, ei, map) = a.elems();
    let v = rv(vt, va, a.nnzb() * a.rbd * a.cbd)?;
    let ev: Vec<Cx> = map.iter().map(|&p| v[p]).collect();
    let m = a.mb * a.rbd;
    let (ptr, ind) = blocks_of(m, &ep, &ei, rbdc as usize, cbdc as usize);
    let c = Bsr { mb: ptr.len() - 1, nb: (a.nb * a.cbd).div_ceil(cbdc as usize), rbd: rbdc as usize,
                  cbd: cbdc as usize, ptr, ind, row_major: dir == DIR_ROW };
    let cv = fill_blocks(&c, m, &ep, &ei, &ev);
    wi(rpc, &with_base(&c.ptr, bc))?;
    wi(cic, &c.ind.iter().map(|&j| j + bc).collect::<Vec<_>>())?;
    wv(vt, vc, &cv)
}

// --------------------------------------------------------------------------------------------- products

/// y := alpha op(A) x + beta y over the element view, for the block rows in `rows` (all when None); op(A)'s
/// result rows are A's rows (N) or columns (T, C)
fn mv(b: &Bsr, v: &[Cx], op: c_int, rows: Option<&[(usize, usize, usize)]>, alpha: Cx, x: &[Cx], beta: Cx,
      y: &mut [Cx]) {
    let scaled = |y: &mut [Cx]| {
        for t in y.iter_mut() {
            *t = if beta.is_zero() { Cx::ZERO } else { beta.mul(*t) };
        }
    };
    let all: Vec<(usize, usize, usize)>;
    let rows = match rows {
        Some(r) => r,
        None => {
            all = (0..b.mb).map(|i| (i, b.ptr[i], b.ptr[i + 1])).collect();
            &all
        }
    };
    if op == OP_N {
        for &(bi, s, e) in rows {
            let yb = &mut y[bi * b.rbd..(bi + 1) * b.rbd];
            scaled(yb);
            for (i, yi) in yb.iter_mut().enumerate() {
                let mut acc = Cx::ZERO;
                for k in s..e {
                    let bj = b.ind[k] as usize * b.cbd;
                    for j in 0..b.cbd {
                        acc = acc.add(v[b.at(k, i, j)].mul(x[bj + j]));
                    }
                }
                *yi = yi.add(alpha.mul(acc));
            }
        }
    } else {
        scaled(y);
        for &(bi, s, e) in rows {
            for k in s..e {
                let bj = b.ind[k] as usize * b.cbd;
                for i in 0..b.rbd {
                    let xi = alpha.mul(x[bi * b.rbd + i]);
                    for j in 0..b.cbd {
                        let a = v[b.at(k, i, j)];
                        let a = if op == OP_C { a.conj() } else { a };
                        y[bj + j] = y[bj + j].add(a.mul(xi));
                    }
                }
            }
        }
    }
}

unsafe fn bsrmv(h: cusparseHandle_t, vt: VT, dir: c_int, op: c_int, mb: c_int, nb: c_int, nnzb: c_int,
                alpha: *const c_void, da: *const MatDescr, va: u64, rp: u64, ci: u64, bd: c_int, x: u64,
                beta: *const c_void, y: u64) -> R {
    let hd = handle(h)?;
    if !matches!(op, 0..=2) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let b = bsr(dir, mb, nb, rp, ci, bd, bd, base_of(da)?)?;
    if b.nnzb() != nnzb as usize {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar_v(hd, alpha, vt)?, scalar_v(hd, beta, vt)?);
    let (al, be) = (Cx(al.0, al.1), Cx(be.0, be.1));
    let v = rv(vt, va, b.nnzb() * b.rbd * b.cbd)?;
    let (xl, yl) = if op == OP_N { (b.nb * b.cbd, b.mb * b.rbd) } else { (b.mb * b.rbd, b.nb * b.cbd) };
    let xv = rv(vt, x, xl)?;
    let mut yv = if be.is_zero() { vec![Cx::ZERO; yl] } else { rv(vt, y, yl)? };
    mv(&b, &v, op, None, al, &xv, be, &mut yv);
    wv(vt, y, &yv)
}

/// bsrxmv: bsrmv over the masked block rows only (block row i's blocks from rowptr(i) to endptr(i)); the other
/// rows of y are kept
unsafe fn bsrxmv(h: cusparseHandle_t, vt: VT, dir: c_int, op: c_int, nmask: c_int, mb: c_int, nb: c_int, nnzb: c_int,
                 alpha: *const c_void, da: *const MatDescr, va: u64, mask: u64, rp: u64, ep: u64, ci: u64, bd: c_int,
                 x: u64, beta: *const c_void, y: u64) -> R {
    let hd = handle(h)?;
    dir_ok(dir)?;
    if op != OP_N || nmask < 0 || nmask > mb || mb < 0 || nb < 0 || nnzb < 0 || bd < 1 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let base = base_of(da)?;
    let ms = ri(mask, nmask as usize)?;
    let (st_, en) = (ri(rp, mb as usize)?, ri(ep, mb as usize)?);
    let ind: Vec<i32> = ri(ci, nnzb as usize)?.iter().map(|&j| j - base).collect();
    if ind.iter().any(|&j| j < 0 || j >= nb) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let mut rows = Vec::with_capacity(ms.len());
    for &i in &ms {
        let i = (i - base) as usize;
        if i >= mb as usize {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let (s, e) = ((st_[i] - base) as usize, (en[i] - base) as usize);
        if s > e || e > nnzb as usize {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        rows.push((i, s, e));
    }
    let b = Bsr { mb: mb as usize, nb: nb as usize, rbd: bd as usize, cbd: bd as usize, ptr: vec![0; mb as usize + 1],
                  ind, row_major: dir == DIR_ROW };
    let (al, be) = (scalar_v(hd, alpha, vt)?, scalar_v(hd, beta, vt)?);
    let (al, be) = (Cx(al.0, al.1), Cx(be.0, be.1));
    let v = rv(vt, va, nnzb as usize * b.rbd * b.cbd)?;
    let xv = rv(vt, x, b.nb * b.cbd)?;
    let mut yv = rv(vt, y, b.mb * b.rbd)?;
    mv(&b, &v, op, Some(&rows), al, &xv, be, &mut yv);
    wv(vt, y, &yv)
}

/// bsrmm: C := alpha op(A) op(B) + beta C, A mb x kb blocks, C (rows of op(A)) x n, B (or B^T) (columns of op(A)) x n
unsafe fn bsrmm(h: cusparseHandle_t, vt: VT, dir: c_int, ta: c_int, tb: c_int, mb: c_int, n: c_int, kb: c_int,
                nnzb: c_int, alpha: *const c_void, da: *const MatDescr, va: u64, rp: u64, ci: u64, bs: c_int, bm: u64,
                ldb: c_int, beta: *const c_void, cm: u64, ldc: c_int) -> R {
    let hd = handle(h)?;
    if !matches!(ta, 0..=2) || !matches!(tb, 0..=2) || n < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let b = bsr(dir, mb, kb, rp, ci, bs, bs, base_of(da)?)?;
    if b.nnzb() != nnzb as usize {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (rows, inner) = if ta == OP_N { (b.mb * b.rbd, b.nb * b.cbd) } else { (b.nb * b.cbd, b.mb * b.rbd) };
    let (nu, ldb, ldc) = (n as usize, ldb as usize, ldc as usize);
    if ldc < rows.max(1) || (tb == OP_N && ldb < inner.max(1)) || (tb != OP_N && ldb < nu.max(1)) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar_v(hd, alpha, vt)?, scalar_v(hd, beta, vt)?);
    let (al, be) = (Cx(al.0, al.1), Cx(be.0, be.1));
    if rows == 0 || nu == 0 {
        return Ok(());
    }
    let v = rv(vt, va, b.nnzb() * b.rbd * b.cbd)?;
    let bcols = if tb == OP_N { nu } else { inner };
    let bv = rv(vt, bm, ldb * (bcols - 1) + if tb == OP_N { inner } else { nu })?;
    let clen = ldc * (nu - 1) + rows;
    let mut cv = if be.is_zero() { vec![Cx::ZERO; clen] } else { rv(vt, cm, clen)? };
    // op(B) row-major (inner x n), so that each value of A updates a contiguous row of the product
    let mut bt = vec![Cx::ZERO; inner * nu];
    for j in 0..nu {
        for t in 0..inner {
            bt[t * nu + j] = if tb == OP_N {
                bv[t + j * ldb]
            } else {
                let e = bv[j + t * ldb];
                if tb == OP_C { e.conj() } else { e }
            };
        }
    }
    let real = matches!(vt, VT::S | VT::D);
    let mut acc = vec![Cx::ZERO; rows * nu];
    if real {
        // the real types: f64 rows (vectorizable)
        let btr: Vec<f64> = bt.iter().map(|x| x.0).collect();
        let mut accr = vec![0f64; rows * nu];
        for bi in 0..b.mb {
            for k in b.ptr[bi]..b.ptr[bi + 1] {
                let bj = b.ind[k] as usize;
                for i in 0..b.rbd {
                    for j in 0..b.cbd {
                        let a = v[b.at(k, i, j)].0;
                        let (r, c) = if ta == OP_N { (bi * b.rbd + i, bj * b.cbd + j) } else { (bj * b.cbd + j, bi * b.rbd + i) };
                        let dst = &mut accr[r * nu..(r + 1) * nu];
                        for (d, &x) in dst.iter_mut().zip(&btr[c * nu..(c + 1) * nu]) {
                            *d += a * x;
                        }
                    }
                }
            }
        }
        for (a, r) in acc.iter_mut().zip(accr) {
            *a = Cx(r, 0.0);
        }
    } else {
        for bi in 0..b.mb {
            for k in b.ptr[bi]..b.ptr[bi + 1] {
                let bj = b.ind[k] as usize;
                for i in 0..b.rbd {
                    for j in 0..b.cbd {
                        let a = v[b.at(k, i, j)];
                        let a = if ta == OP_C { a.conj() } else { a };
                        let (r, c) = if ta == OP_N { (bi * b.rbd + i, bj * b.cbd + j) } else { (bj * b.cbd + j, bi * b.rbd + i) };
                        let dst = &mut acc[r * nu..(r + 1) * nu];
                        for (d, x) in dst.iter_mut().zip(&bt[c * nu..(c + 1) * nu]) {
                            *d = d.add(a.mul(*x));
                        }
                    }
                }
            }
        }
    }
    for j in 0..nu {
        for r in 0..rows {
            let c = &mut cv[r + j * ldc];
            let t = al.mul(acc[r * nu + j]);
            *c = if be.is_zero() { t } else { t.add(be.mul(*c)) };
        }
    }
    wv(vt, cm, &cv)
}

// ------------------------------------------------------------------------------------------ triangular solves

/// x := op(T)^-1 x for the element CSR matrix's lower or upper triangle (unit: diagonal taken as 1); the first row
/// whose diagonal is zero or missing (non-unit), that row then left undivided
fn trsv(ptr: &[usize], ind: &[i32], v: &[Cx], lower: bool, unit: bool, op: c_int, x: &mut [Cx]) -> Option<usize> {
    let n = ptr.len() - 1;
    let mut bad = None;
    let mut diag = vec![None; n];
    for i in 0..n {
        for k in ptr[i]..ptr[i + 1] {
            if ind[k] as usize == i {
                diag[i] = Some(if op == OP_C { v[k].conj() } else { v[k] });
            }
        }
    }
    let mut div = |i: usize, s: Cx| -> Cx {
        if unit {
            return s;
        }
        match diag[i] {
            Some(d) if !d.is_zero() => s.div(d),
            _ => {
                bad = bad.or(Some(i));
                s
            }
        }
    };
    let opv = |k: usize| if op == OP_C { v[k].conj() } else { v[k] };
    let part = |c: usize, i: usize| if lower { c < i } else { c > i };
    if op == OP_N {
        let order: Box<dyn Iterator<Item = usize>> = if lower { Box::new(0..n) } else { Box::new((0..n).rev()) };
        for i in order {
            let mut s = x[i];
            for k in ptr[i]..ptr[i + 1] {
                let c = ind[k] as usize;
                if part(c, i) {
                    s = s.sub(v[k].mul(x[c]));
                }
            }
            x[i] = div(i, s);
        }
    } else {
        // op(T) = T^T or T^H: row i of T is column i of op(T)
        let order: Box<dyn Iterator<Item = usize>> = if lower { Box::new((0..n).rev()) } else { Box::new(0..n) };
        for i in order {
            let xi = div(i, x[i]);
            x[i] = xi;
            for k in ptr[i]..ptr[i + 1] {
                let c = ind[k] as usize;
                if part(c, i) {
                    x[c] = x[c].sub(opv(k).mul(xi));
                }
            }
        }
    }
    bad
}

/// analysis of bsrsv2 / bsrsm2 / bsrilu02 / bsric02: the first block row without its diagonal block
unsafe fn bsr_analysis(h: cusparseHandle_t, dir: c_int, mb: c_int, nnzb: c_int, da: *const MatDescr, rp: u64, ci: u64,
                       bd: c_int, info: FactInfo_t) -> R {
    handle(h)?;
    let inf = info.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let base = base_of(da)?;
    let b = bsr(dir, mb, mb, rp, ci, bd, bd, base)?;
    if b.nnzb() != nnzb as usize {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    inf.pos = (0..b.mb)
        .find(|&i| !b.ind[b.ptr[i]..b.ptr[i + 1]].contains(&(i as i32)))
        .map_or(-1, |i| i as i32 + base);
    Ok(())
}

/// X := alpha op(A)^-1 B for nrhs columns (B, X n x nrhs with ld, or their transposes with txy)
unsafe fn bsrsm(h: cusparseHandle_t, vt: VT, dir: c_int, ta: c_int, txy: c_int, mb: c_int, nrhs: c_int, nnzb: c_int,
                alpha: *const c_void, da: *const MatDescr, va: u64, rp: u64, ci: u64, bd: c_int, info: FactInfo_t,
                bm: u64, ldb: c_int, xm: u64, ldx: c_int) -> R {
    let hd = handle(h)?;
    let inf = info.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let dsc = da.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    if !matches!(ta, 0..=2) || !matches!(txy, 0..=2) || nrhs < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let b = bsr(dir, mb, mb, rp, ci, bd, bd, dsc.base)?;
    if b.nnzb() != nnzb as usize {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let n = b.mb * b.rbd;
    let (k, ldb, ldx) = (nrhs as usize, ldb as usize, ldx as usize);
    let (rows_ld, cols) = if txy == OP_N { (n, k) } else { (k, n) };
    if ldb < rows_ld.max(1) || ldx < rows_ld.max(1) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let al = scalar_v(hd, alpha, vt)?;
    let al = Cx(al.0, al.1);
    let (ep, ei, map) = b.elems();
    let v = rv(vt, va, b.nnzb() * b.rbd * b.cbd)?;
    let ev: Vec<Cx> = map.iter().map(|&p| v[p]).collect();
    if n == 0 || k == 0 {
        return Ok(());
    }
    let bv = rv(vt, bm, ldb * (cols - 1) + rows_ld)?;
    let mut xv = rv(vt, xm, ldx * (cols - 1) + rows_ld)?;
    let (lower, unit) = (dsc.fill == FILL_LOWER, dsc.diag == DIAG_UNIT);
    let mut bad: Option<usize> = None;
    let mut col = vec![Cx::ZERO; n];
    for j in 0..k {
        for (t, c) in col.iter_mut().enumerate() {
            *c = al.mul(if txy == OP_N { bv[t + j * ldb] } else {
                let e = bv[j + t * ldb];
                if txy == OP_C { e.conj() } else { e }
            });
        }
        if let Some(r) = trsv(&ep, &ei, &ev, lower, unit, ta, &mut col) {
            bad = Some(bad.map_or(r, |b| b.min(r)));
        }
        for (t, c) in col.iter().enumerate() {
            if txy == OP_N {
                xv[t + j * ldx] = *c;
            } else {
                xv[j + t * ldx] = if txy == OP_C { c.conj() } else { *c };
            }
        }
    }
    // (a missing diagonal block is a zero pivot of the solve too, unless the diagonal is unit)
    inf.pos = bad.map_or(-1, |r| (r / b.rbd) as i32 + dsc.base);
    wv(vt, xm, &xv)
}

unsafe fn bsrsv(h: cusparseHandle_t, vt: VT, dir: c_int, ta: c_int, mb: c_int, nnzb: c_int, alpha: *const c_void,
                da: *const MatDescr, va: u64, rp: u64, ci: u64, bd: c_int, info: FactInfo_t, f: u64, x: u64) -> R {
    let n = mb.max(0) * bd.max(1);
    bsrsm(h, vt, dir, ta, OP_N, mb, 1, nnzb, alpha, da, va, rp, ci, bd, info, f, n.max(1), x, n.max(1))
}

// ----------------------------------------------------------------------------------- incomplete factorizations

/// bsrilu02 (ic: bsric02) in place over the element view; the zero pivot's block row
unsafe fn bsr_fact(h: cusparseHandle_t, vt: VT, dir: c_int, mb: c_int, nnzb: c_int, da: *const MatDescr, va: u64,
                   rp: u64, ci: u64, bd: c_int, info: FactInfo_t, ic: bool) -> R {
    handle(h)?;
    let inf = info.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let base = base_of(da)?;
    let b = bsr(dir, mb, mb, rp, ci, bd, bd, base)?;
    if b.nnzb() != nnzb as usize {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (ep, ei, map) = b.elems();
    let mut v = rv(vt, va, b.nnzb() * b.rbd * b.cbd)?;
    let mut ev: Vec<Cx> = map.iter().map(|&p| v[p]).collect();
    let r = if ic { ic0_core(&ep, &ei, &mut ev, inf.boost) } else { ilu0_core(&ep, &ei, &mut ev, inf.boost) };
    inf.pos = r.map_or(-1, |r| (r / b.rbd) as i32 + base);
    for (e, &p) in map.iter().enumerate() {
        v[p] = ev[e];
    }
    wv(vt, va, &v)
}

// ------------------------------------------------------------------------------------------------ entries

entry! {
    fn cusparseXcsr2bsrNnz(h: cusparseHandle_t, dir: c_int, m: c_int, n: c_int, da: *const MatDescr, rpa: *const c_int,
                           cia: *const c_int, bd: c_int, dc: *const MatDescr, rpc: *mut c_int, total: *mut c_int) {
        csr2gebsr_nnz(h, dir, m, n, da, rpa as u64, cia as u64, dc, rpc as u64, bd, bd, total)
    }
    fn cusparseXcsr2gebsrNnz(h: cusparseHandle_t, dir: c_int, m: c_int, n: c_int, da: *const MatDescr,
                             rpa: *const c_int, cia: *const c_int, dc: *const MatDescr, rpc: *mut c_int, rbd: c_int,
                             cbd: c_int, total: *mut c_int, _buf: *mut c_void) {
        csr2gebsr_nnz(h, dir, m, n, da, rpa as u64, cia as u64, dc, rpc as u64, rbd, cbd, total)
    }
    fn cusparseXgebsr2csr(h: cusparseHandle_t, dir: c_int, mb: c_int, nb: c_int, da: *const MatDescr,
                          rpa: *const c_int, cia: *const c_int, rbd: c_int, cbd: c_int, dc: *const MatDescr,
                          rpc: *mut c_int, cic: *mut c_int) {
        gebsr2csr(h, None, dir, mb, nb, da, 0, rpa as u64, cia as u64, rbd, cbd, dc, 0, rpc as u64, cic as u64)
    }
    fn cusparseXgebsr2gebsrNnz(h: cusparseHandle_t, dir: c_int, mb: c_int, nb: c_int, nnzb: c_int, da: *const MatDescr,
                               rpa: *const c_int, cia: *const c_int, rbda: c_int, cbda: c_int, dc: *const MatDescr,
                               rpc: *mut c_int, rbdc: c_int, cbdc: c_int, total: *mut c_int, _buf: *mut c_void) {
        gebsr2gebsr_nnz(h, dir, mb, nb, nnzb, da, rpa as u64, cia as u64, rbda, cbda, dc, rpc as u64, rbdc, cbdc,
                        total)
    }
    fn cusparseCreateBsrsv2Info(p: *mut FactInfo_t) {
        info_create(p)
    }
    fn cusparseDestroyBsrsv2Info(p: FactInfo_t) {
        info_destroy(p)
    }
    fn cusparseCreateBsrsm2Info(p: *mut FactInfo_t) {
        info_create(p)
    }
    fn cusparseDestroyBsrsm2Info(p: FactInfo_t) {
        info_destroy(p)
    }
    fn cusparseCreateBsrilu02Info(p: *mut FactInfo_t) {
        info_create(p)
    }
    fn cusparseDestroyBsrilu02Info(p: FactInfo_t) {
        info_destroy(p)
    }
    fn cusparseCreateBsric02Info(p: *mut FactInfo_t) {
        info_create(p)
    }
    fn cusparseDestroyBsric02Info(p: FactInfo_t) {
        info_destroy(p)
    }
    fn cusparseXbsrsv2_zeroPivot(h: cusparseHandle_t, info: FactInfo_t, pos: *mut c_int) {
        zero_pivot(h, info, pos)
    }
    fn cusparseXbsrsm2_zeroPivot(h: cusparseHandle_t, info: FactInfo_t, pos: *mut c_int) {
        zero_pivot(h, info, pos)
    }
    fn cusparseXbsrilu02_zeroPivot(h: cusparseHandle_t, info: FactInfo_t, pos: *mut c_int) {
        zero_pivot(h, info, pos)
    }
    fn cusparseXbsric02_zeroPivot(h: cusparseHandle_t, info: FactInfo_t, pos: *mut c_int) {
        zero_pivot(h, info, pos)
    }
}

sdcz_l! {
    cusparseScsr2bsr cusparseDcsr2bsr cusparseCcsr2bsr cusparseZcsr2bsr
        (h: cusparseHandle_t, dir: c_int, m: c_int, n: c_int, da: *const MatDescr, va: *const c_void,
         rpa: *const c_int, cia: *const c_int, bd: c_int, dc: *const MatDescr, vc: *mut c_void, rpc: *mut c_int,
         cic: *mut c_int)
        => csr2gebsr(h, V, dir, m, n, da, va as u64, rpa as u64, cia as u64, dc, vc as u64, rpc as u64, cic as u64,
                     bd, bd);
    cusparseScsr2gebsr_bufferSize cusparseDcsr2gebsr_bufferSize cusparseCcsr2gebsr_bufferSize
    cusparseZcsr2gebsr_bufferSize
        (h: cusparseHandle_t, _dir: c_int, _m: c_int, _n: c_int, _da: *const MatDescr, _va: *const c_void,
         _rpa: *const c_int, _cia: *const c_int, _rbd: c_int, _cbd: c_int, size: *mut c_int) => buf_size_i(h, size);
    cusparseScsr2gebsr_bufferSizeExt cusparseDcsr2gebsr_bufferSizeExt cusparseCcsr2gebsr_bufferSizeExt
    cusparseZcsr2gebsr_bufferSizeExt
        (h: cusparseHandle_t, _dir: c_int, _m: c_int, _n: c_int, _da: *const MatDescr, _va: *const c_void,
         _rpa: *const c_int, _cia: *const c_int, _rbd: c_int, _cbd: c_int, size: *mut usize) => buf_size(h, size);
    cusparseScsr2gebsr cusparseDcsr2gebsr cusparseCcsr2gebsr cusparseZcsr2gebsr
        (h: cusparseHandle_t, dir: c_int, m: c_int, n: c_int, da: *const MatDescr, va: *const c_void,
         rpa: *const c_int, cia: *const c_int, dc: *const MatDescr, vc: *mut c_void, rpc: *mut c_int, cic: *mut c_int,
         rbd: c_int, cbd: c_int, _buf: *mut c_void)
        => csr2gebsr(h, V, dir, m, n, da, va as u64, rpa as u64, cia as u64, dc, vc as u64, rpc as u64, cic as u64,
                     rbd, cbd);
    cusparseSbsr2csr cusparseDbsr2csr cusparseCbsr2csr cusparseZbsr2csr
        (h: cusparseHandle_t, dir: c_int, mb: c_int, nb: c_int, da: *const MatDescr, va: *const c_void,
         rpa: *const c_int, cia: *const c_int, bd: c_int, dc: *const MatDescr, vc: *mut c_void, rpc: *mut c_int,
         cic: *mut c_int)
        => gebsr2csr(h, Some(V), dir, mb, nb, da, va as u64, rpa as u64, cia as u64, bd, bd, dc, vc as u64,
                     rpc as u64, cic as u64);
    cusparseSgebsr2csr cusparseDgebsr2csr cusparseCgebsr2csr cusparseZgebsr2csr
        (h: cusparseHandle_t, dir: c_int, mb: c_int, nb: c_int, da: *const MatDescr, va: *const c_void,
         rpa: *const c_int, cia: *const c_int, rbd: c_int, cbd: c_int, dc: *const MatDescr, vc: *mut c_void,
         rpc: *mut c_int, cic: *mut c_int)
        => gebsr2csr(h, Some(V), dir, mb, nb, da, va as u64, rpa as u64, cia as u64, rbd, cbd, dc, vc as u64,
                     rpc as u64, cic as u64);
    cusparseSgebsr2gebsc_bufferSize cusparseDgebsr2gebsc_bufferSize cusparseCgebsr2gebsc_bufferSize
    cusparseZgebsr2gebsc_bufferSize
        (h: cusparseHandle_t, _mb: c_int, _nb: c_int, _nnzb: c_int, _va: *const c_void, _rpa: *const c_int,
         _cia: *const c_int, _rbd: c_int, _cbd: c_int, size: *mut c_int) => buf_size_i(h, size);
    cusparseSgebsr2gebsc_bufferSizeExt cusparseDgebsr2gebsc_bufferSizeExt cusparseCgebsr2gebsc_bufferSizeExt
    cusparseZgebsr2gebsc_bufferSizeExt
        (h: cusparseHandle_t, _mb: c_int, _nb: c_int, _nnzb: c_int, _va: *const c_void, _rpa: *const c_int,
         _cia: *const c_int, _rbd: c_int, _cbd: c_int, size: *mut usize) => buf_size(h, size);
    cusparseSgebsr2gebsc cusparseDgebsr2gebsc cusparseCgebsr2gebsc cusparseZgebsr2gebsc
        (h: cusparseHandle_t, mb: c_int, nb: c_int, nnzb: c_int, va: *const c_void, rpa: *const c_int,
         cia: *const c_int, rbd: c_int, cbd: c_int, vc: *mut c_void, rowc: *mut c_int, ptrc: *mut c_int, copy: c_int,
         base: c_int, _buf: *mut c_void)
        => gebsr2gebsc(h, V, mb, nb, nnzb, va as u64, rpa as u64, cia as u64, rbd, cbd, vc as u64, rowc as u64,
                       ptrc as u64, copy, base);
    cusparseSgebsr2gebsr_bufferSize cusparseDgebsr2gebsr_bufferSize cusparseCgebsr2gebsr_bufferSize
    cusparseZgebsr2gebsr_bufferSize
        (h: cusparseHandle_t, _dir: c_int, _mb: c_int, _nb: c_int, _nnzb: c_int, _da: *const MatDescr,
         _va: *const c_void, _rpa: *const c_int, _cia: *const c_int, _rbda: c_int, _cbda: c_int, _rbdc: c_int,
         _cbdc: c_int, size: *mut c_int) => buf_size_i(h, size);
    cusparseSgebsr2gebsr_bufferSizeExt cusparseDgebsr2gebsr_bufferSizeExt cusparseCgebsr2gebsr_bufferSizeExt
    cusparseZgebsr2gebsr_bufferSizeExt
        (h: cusparseHandle_t, _dir: c_int, _mb: c_int, _nb: c_int, _nnzb: c_int, _da: *const MatDescr,
         _va: *const c_void, _rpa: *const c_int, _cia: *const c_int, _rbda: c_int, _cbda: c_int, _rbdc: c_int,
         _cbdc: c_int, size: *mut usize) => buf_size(h, size);
    cusparseSgebsr2gebsr cusparseDgebsr2gebsr cusparseCgebsr2gebsr cusparseZgebsr2gebsr
        (h: cusparseHandle_t, dir: c_int, mb: c_int, nb: c_int, nnzb: c_int, da: *const MatDescr, va: *const c_void,
         rpa: *const c_int, cia: *const c_int, rbda: c_int, cbda: c_int, dc: *const MatDescr, vc: *mut c_void,
         rpc: *mut c_int, cic: *mut c_int, rbdc: c_int, cbdc: c_int, _buf: *mut c_void)
        => gebsr2gebsr(h, V, dir, mb, nb, nnzb, da, va as u64, rpa as u64, cia as u64, rbda, cbda, dc, vc as u64,
                       rpc as u64, cic as u64, rbdc, cbdc);
    cusparseSbsrmv cusparseDbsrmv cusparseCbsrmv cusparseZbsrmv
        (h: cusparseHandle_t, dir: c_int, op: c_int, mb: c_int, nb: c_int, nnzb: c_int, alpha: *const c_void,
         da: *const MatDescr, va: *const c_void, rp: *const c_int, ci: *const c_int, bd: c_int, x: *const c_void,
         beta: *const c_void, y: *mut c_void)
        => bsrmv(h, V, dir, op, mb, nb, nnzb, alpha, da, va as u64, rp as u64, ci as u64, bd, x as u64, beta,
                 y as u64);
    cusparseSbsrxmv cusparseDbsrxmv cusparseCbsrxmv cusparseZbsrxmv
        (h: cusparseHandle_t, dir: c_int, op: c_int, nmask: c_int, mb: c_int, nb: c_int, nnzb: c_int,
         alpha: *const c_void, da: *const MatDescr, va: *const c_void, mask: *const c_int, rp: *const c_int,
         ep: *const c_int, ci: *const c_int, bd: c_int, x: *const c_void, beta: *const c_void, y: *mut c_void)
        => bsrxmv(h, V, dir, op, nmask, mb, nb, nnzb, alpha, da, va as u64, mask as u64, rp as u64, ep as u64,
                  ci as u64, bd, x as u64, beta, y as u64);
    cusparseSbsrmm cusparseDbsrmm cusparseCbsrmm cusparseZbsrmm
        (h: cusparseHandle_t, dir: c_int, ta: c_int, tb: c_int, mb: c_int, n: c_int, kb: c_int, nnzb: c_int,
         alpha: *const c_void, da: *const MatDescr, va: *const c_void, rp: *const c_int, ci: *const c_int, bs: c_int,
         b: *const c_void, ldb: c_int, beta: *const c_void, c: *mut c_void, ldc: c_int)
        => bsrmm(h, V, dir, ta, tb, mb, n, kb, nnzb, alpha, da, va as u64, rp as u64, ci as u64, bs, b as u64, ldb,
                 beta, c as u64, ldc);
    cusparseSbsrsv2_bufferSize cusparseDbsrsv2_bufferSize cusparseCbsrsv2_bufferSize cusparseZbsrsv2_bufferSize
        (h: cusparseHandle_t, _dir: c_int, _op: c_int, _mb: c_int, _nnzb: c_int, _da: *const MatDescr,
         _va: *const c_void, _rp: *const c_int, _ci: *const c_int, _bd: c_int, _info: FactInfo_t, size: *mut c_int)
        => buf_size_i(h, size);
    cusparseSbsrsv2_bufferSizeExt cusparseDbsrsv2_bufferSizeExt cusparseCbsrsv2_bufferSizeExt
    cusparseZbsrsv2_bufferSizeExt
        (h: cusparseHandle_t, _dir: c_int, _op: c_int, _mb: c_int, _nnzb: c_int, _da: *const MatDescr,
         _va: *const c_void, _rp: *const c_int, _ci: *const c_int, _bd: c_int, _info: FactInfo_t, size: *mut usize)
        => buf_size(h, size);
    cusparseSbsrsv2_analysis cusparseDbsrsv2_analysis cusparseCbsrsv2_analysis cusparseZbsrsv2_analysis
        (h: cusparseHandle_t, dir: c_int, _op: c_int, mb: c_int, nnzb: c_int, da: *const MatDescr,
         _va: *const c_void, rp: *const c_int, ci: *const c_int, bd: c_int, info: FactInfo_t, _policy: c_int,
         _buf: *mut c_void)
        => bsr_analysis(h, dir, mb, nnzb, da, rp as u64, ci as u64, bd, info);
    cusparseSbsrsv2_solve cusparseDbsrsv2_solve cusparseCbsrsv2_solve cusparseZbsrsv2_solve
        (h: cusparseHandle_t, dir: c_int, op: c_int, mb: c_int, nnzb: c_int, alpha: *const c_void,
         da: *const MatDescr, va: *const c_void, rp: *const c_int, ci: *const c_int, bd: c_int, info: FactInfo_t,
         f: *const c_void, x: *mut c_void, _policy: c_int, _buf: *mut c_void)
        => bsrsv(h, V, dir, op, mb, nnzb, alpha, da, va as u64, rp as u64, ci as u64, bd, info, f as u64, x as u64);
    cusparseSbsrsm2_bufferSize cusparseDbsrsm2_bufferSize cusparseCbsrsm2_bufferSize cusparseZbsrsm2_bufferSize
        (h: cusparseHandle_t, _dir: c_int, _ta: c_int, _txy: c_int, _mb: c_int, _n: c_int, _nnzb: c_int,
         _da: *const MatDescr, _va: *const c_void, _rp: *const c_int, _ci: *const c_int, _bs: c_int,
         _info: FactInfo_t, size: *mut c_int) => buf_size_i(h, size);
    cusparseSbsrsm2_bufferSizeExt cusparseDbsrsm2_bufferSizeExt cusparseCbsrsm2_bufferSizeExt
    cusparseZbsrsm2_bufferSizeExt
        (h: cusparseHandle_t, _dir: c_int, _ta: c_int, _txy: c_int, _mb: c_int, _n: c_int, _nnzb: c_int,
         _da: *const MatDescr, _va: *const c_void, _rp: *const c_int, _ci: *const c_int, _bs: c_int,
         _info: FactInfo_t, size: *mut usize) => buf_size(h, size);
    cusparseSbsrsm2_analysis cusparseDbsrsm2_analysis cusparseCbsrsm2_analysis cusparseZbsrsm2_analysis
        (h: cusparseHandle_t, dir: c_int, _ta: c_int, _txy: c_int, mb: c_int, _n: c_int, nnzb: c_int,
         da: *const MatDescr, _va: *const c_void, rp: *const c_int, ci: *const c_int, bs: c_int, info: FactInfo_t,
         _policy: c_int, _buf: *mut c_void)
        => bsr_analysis(h, dir, mb, nnzb, da, rp as u64, ci as u64, bs, info);
    cusparseSbsrsm2_solve cusparseDbsrsm2_solve cusparseCbsrsm2_solve cusparseZbsrsm2_solve
        (h: cusparseHandle_t, dir: c_int, ta: c_int, txy: c_int, mb: c_int, n: c_int, nnzb: c_int,
         alpha: *const c_void, da: *const MatDescr, va: *const c_void, rp: *const c_int, ci: *const c_int, bs: c_int,
         info: FactInfo_t, b: *const c_void, ldb: c_int, x: *mut c_void, ldx: c_int, _policy: c_int,
         _buf: *mut c_void)
        => bsrsm(h, V, dir, ta, txy, mb, n, nnzb, alpha, da, va as u64, rp as u64, ci as u64, bs, info, b as u64,
                 ldb, x as u64, ldx);
    cusparseSbsrilu02_numericBoost cusparseDbsrilu02_numericBoost cusparseCbsrilu02_numericBoost
    cusparseZbsrilu02_numericBoost
        (h: cusparseHandle_t, info: FactInfo_t, enable: c_int, tol: *const f64, val: *const c_void)
        => boost(h, V, info, enable, tol, val);
    cusparseSbsrilu02_bufferSize cusparseDbsrilu02_bufferSize cusparseCbsrilu02_bufferSize
    cusparseZbsrilu02_bufferSize
        (h: cusparseHandle_t, _dir: c_int, _mb: c_int, _nnzb: c_int, _da: *const MatDescr, _va: *const c_void,
         _rp: *const c_int, _ci: *const c_int, _bd: c_int, _info: FactInfo_t, size: *mut c_int) => buf_size_i(h, size);
    cusparseSbsrilu02_bufferSizeExt cusparseDbsrilu02_bufferSizeExt cusparseCbsrilu02_bufferSizeExt
    cusparseZbsrilu02_bufferSizeExt
        (h: cusparseHandle_t, _dir: c_int, _mb: c_int, _nnzb: c_int, _da: *const MatDescr, _va: *const c_void,
         _rp: *const c_int, _ci: *const c_int, _bd: c_int, _info: FactInfo_t, size: *mut usize) => buf_size(h, size);
    cusparseSbsrilu02_analysis cusparseDbsrilu02_analysis cusparseCbsrilu02_analysis cusparseZbsrilu02_analysis
        (h: cusparseHandle_t, dir: c_int, mb: c_int, nnzb: c_int, da: *const MatDescr, _va: *const c_void,
         rp: *const c_int, ci: *const c_int, bd: c_int, info: FactInfo_t, _policy: c_int, _buf: *mut c_void)
        => bsr_analysis(h, dir, mb, nnzb, da, rp as u64, ci as u64, bd, info);
    cusparseSbsrilu02 cusparseDbsrilu02 cusparseCbsrilu02 cusparseZbsrilu02
        (h: cusparseHandle_t, dir: c_int, mb: c_int, nnzb: c_int, da: *const MatDescr, va: *mut c_void,
         rp: *const c_int, ci: *const c_int, bd: c_int, info: FactInfo_t, _policy: c_int, _buf: *mut c_void)
        => bsr_fact(h, V, dir, mb, nnzb, da, va as u64, rp as u64, ci as u64, bd, info, false);
    cusparseSbsric02_bufferSize cusparseDbsric02_bufferSize cusparseCbsric02_bufferSize cusparseZbsric02_bufferSize
        (h: cusparseHandle_t, _dir: c_int, _mb: c_int, _nnzb: c_int, _da: *const MatDescr, _va: *const c_void,
         _rp: *const c_int, _ci: *const c_int, _bd: c_int, _info: FactInfo_t, size: *mut c_int) => buf_size_i(h, size);
    cusparseSbsric02_bufferSizeExt cusparseDbsric02_bufferSizeExt cusparseCbsric02_bufferSizeExt
    cusparseZbsric02_bufferSizeExt
        (h: cusparseHandle_t, _dir: c_int, _mb: c_int, _nnzb: c_int, _da: *const MatDescr, _va: *const c_void,
         _rp: *const c_int, _ci: *const c_int, _bd: c_int, _info: FactInfo_t, size: *mut usize) => buf_size(h, size);
    cusparseSbsric02_analysis cusparseDbsric02_analysis cusparseCbsric02_analysis cusparseZbsric02_analysis
        (h: cusparseHandle_t, dir: c_int, mb: c_int, nnzb: c_int, da: *const MatDescr, _va: *const c_void,
         rp: *const c_int, ci: *const c_int, bd: c_int, info: FactInfo_t, _policy: c_int, _buf: *mut c_void)
        => bsr_analysis(h, dir, mb, nnzb, da, rp as u64, ci as u64, bd, info);
    cusparseSbsric02 cusparseDbsric02 cusparseCbsric02 cusparseZbsric02
        (h: cusparseHandle_t, dir: c_int, mb: c_int, nnzb: c_int, da: *const MatDescr, va: *mut c_void,
         rp: *const c_int, ci: *const c_int, bd: c_int, info: FactInfo_t, _policy: c_int, _buf: *mut c_void)
        => bsr_fact(h, V, dir, mb, nnzb, da, va as u64, rp as u64, ci as u64, bd, info, true);
}
