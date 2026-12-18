//! cuSPARSE's legacy helper routines on the host (the arrays are shared with the GPU on Apple silicon), s / d / c /
//! z, 32-bit indices, either index base (from the matrix descriptor):
//!
//! * sorting: Xcsrsort / Xcscsort (each row's / column's indices ascending, the permutation P carried along),
//!   Xcoosort ByRow / ByColumn (by (row, column) / (column, row)), CreateIdentityPermutation;
//! * nnz (the nonzeros per row or column of a dense matrix), nnz_compress and csr2csr_compress (the entries of
//!   magnitude above tol: tol = 0 drops the zeros);
//! * csrgeam2 (C = alpha A + beta B, C's pattern the union, Xcsrgeam2Nnz first), gemvi (y = alpha op(A) x + beta y,
//!   A dense, x sparse);
//! * the incomplete factorizations csrilu02 (ILU(0), A's pattern) and csric02 (IC(0): L of A ~ L L^H in A's lower
//!   triangle) with their info objects, numericBoost and zeroPivot (the first structural or numerical zero pivot,
//!   in the descriptor's index base);
//! * the getters of the legacy descriptor (GetMatType / FillMode / DiagType / IndexBase), SpVecGetIndexBase,
//!   CscGet, the Const* getters and the strided-batch calls (a batch of one).

use super::*;

// Same value as cusparseError_t::ZERO_PIVOT in this repository's cuda_types/src/cusparse.rs (and
// nvmath-python's Apache-2.0 bindings; see zluda_metal/PROVENANCE.md).
const STATUS_ZERO_PIVOT: cusparseStatus_t = 9;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Cx(f64, f64);

impl Cx {
    const ZERO: Cx = Cx(0.0, 0.0);
    fn add(self, o: Cx) -> Cx {
        Cx(self.0 + o.0, self.1 + o.1)
    }
    fn sub(self, o: Cx) -> Cx {
        Cx(self.0 - o.0, self.1 - o.1)
    }
    fn mul(self, o: Cx) -> Cx {
        Cx(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
    fn conj(self) -> Cx {
        Cx(self.0, -self.1)
    }
    fn abs(self) -> f64 {
        self.0.hypot(self.1)
    }
    fn div(self, o: Cx) -> Cx {
        if o.1 == 0.0 {
            return Cx(self.0 / o.0, self.1 / o.0);
        }
        if o.1.abs() <= o.0.abs() {
            let r = o.1 / o.0;
            let d = o.0 + o.1 * r;
            Cx((self.0 + self.1 * r) / d, (self.1 - self.0 * r) / d)
        } else {
            let r = o.0 / o.1;
            let d = o.0 * r + o.1;
            Cx((self.0 * r + self.1) / d, (self.1 * r - self.0) / d)
        }
    }
    fn is_zero(self) -> bool {
        self.0 == 0.0 && self.1 == 0.0
    }
}

/// n values of type vt at p
unsafe fn rv(vt: VT, p: u64, n: usize) -> Result<Vec<Cx>, cusparseStatus_t> {
    if n == 0 {
        return Ok(vec![]);
    }
    let w = vt.size() as usize;
    if !valid(p, (n * w) as u64) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let b = agx::host_pointer(p).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?.0 as *const u8;
    Ok((0..n)
        .map(|k| {
            let q = b.add(k * w);
            match vt {
                VT::S => Cx(std::ptr::read_unaligned(q as *const f32) as f64, 0.0),
                VT::D => Cx(std::ptr::read_unaligned(q as *const f64), 0.0),
                VT::C => Cx(std::ptr::read_unaligned(q as *const f32) as f64,
                            std::ptr::read_unaligned((q as *const f32).add(1)) as f64),
                VT::Z => Cx(std::ptr::read_unaligned(q as *const f64), std::ptr::read_unaligned((q as *const f64).add(1))),
            }
        })
        .collect())
}

unsafe fn wv(vt: VT, p: u64, v: &[Cx]) -> R {
    if v.is_empty() {
        return Ok(());
    }
    let w = vt.size() as usize;
    if !valid(p, (v.len() * w) as u64) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let b = agx::host_pointer(p).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?.0;
    for (k, x) in v.iter().enumerate() {
        let q = b.add(k * w);
        match vt {
            VT::S => std::ptr::write_unaligned(q as *mut f32, x.0 as f32),
            VT::D => std::ptr::write_unaligned(q as *mut f64, x.0),
            VT::C => {
                std::ptr::write_unaligned(q as *mut f32, x.0 as f32);
                std::ptr::write_unaligned((q as *mut f32).add(1), x.1 as f32);
            }
            VT::Z => {
                std::ptr::write_unaligned(q as *mut f64, x.0);
                std::ptr::write_unaligned((q as *mut f64).add(1), x.1);
            }
        }
    }
    Ok(())
}

unsafe fn ri(p: u64, n: usize) -> Result<Vec<i32>, cusparseStatus_t> {
    Ok(read_idx(p, n as i64, INDEX_32I)?.into_iter().map(|x| x as i32).collect())
}

unsafe fn wi(p: u64, v: &[i32]) -> R {
    if v.is_empty() {
        return Ok(());
    }
    write_i32(p, &v.iter().map(|&x| x as i64).collect::<Vec<_>>())
}

/// an int result in host or device memory by the handle's pointer mode
unsafe fn out_int(h: &Handle, p: *mut c_int, v: c_int) -> R {
    if p.is_null() {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    if h.pointer_mode == POINTER_MODE_DEVICE {
        write_dev(p as u64, &v.to_le_bytes())
    } else {
        *p = v;
        Ok(())
    }
}

unsafe fn base_of(d: *const MatDescr) -> Result<i32, cusparseStatus_t> {
    let d = d.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    Ok(d.base)
}

fn st(s: cusparseStatus_t) -> R {
    if s == CUSPARSE_STATUS_SUCCESS { Ok(()) } else { Err(s) }
}

/// the buffer size every routine here reports (none is used)
unsafe fn buf_size(h: cusparseHandle_t, p: *mut usize) -> R {
    handle(h)?;
    out(p, BUFFER)
}

unsafe fn buf_size_i(h: cusparseHandle_t, p: *mut c_int) -> R {
    handle(h)?;
    out(p, BUFFER as c_int)
}

/// a CSR / CSC structure on the host: (offsets without the base, indices without the base)
unsafe fn csr(rp: u64, ci: u64, m: i32, nnz: i32, base: i32) -> Result<(Vec<usize>, Vec<i32>), cusparseStatus_t> {
    if m < 0 || nnz < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let ptr: Vec<usize> = ri(rp, m as usize + 1)?
        .iter()
        .map(|&x| (x - base).max(0) as usize)
        .collect();
    if ptr.windows(2).any(|w| w[0] > w[1]) || ptr.last().copied().unwrap_or(0) > nnz as usize {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let ind: Vec<i32> = ri(ci, nnz as usize)?.iter().map(|&x| x - base).collect();
    Ok((ptr, ind))
}

// ------------------------------------------------------------------------------------------------ sorting

/// each segment's indices ascending (stable), P permuted alike
unsafe fn seg_sort(m: i32, nnz: i32, descr: *const MatDescr, ptr: u64, ind: u64, p: u64) -> R {
    let base = base_of(descr)?;
    let (off, _) = csr(ptr, ind, m, nnz, base)?;
    let mut ix = ri(ind, nnz as usize)?;
    let mut pv = if p != 0 { Some(ri(p, nnz as usize)?) } else { None };
    for w in off.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut order: Vec<usize> = (a..b).collect();
        order.sort_by_key(|&k| ix[k]);
        let si: Vec<i32> = order.iter().map(|&k| ix[k]).collect();
        ix[a..b].copy_from_slice(&si);
        if let Some(pv) = pv.as_mut() {
            let sp: Vec<i32> = order.iter().map(|&k| pv[k]).collect();
            pv[a..b].copy_from_slice(&sp);
        }
    }
    wi(ind, &ix)?;
    if let Some(pv) = pv {
        wi(p, &pv)?;
    }
    Ok(())
}

unsafe fn coo_sort(nnz: i32, rows: u64, cols: u64, p: u64, by_row: bool) -> R {
    if nnz < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (r, c) = (ri(rows, nnz as usize)?, ri(cols, nnz as usize)?);
    let mut order: Vec<usize> = (0..nnz as usize).collect();
    if by_row {
        order.sort_by_key(|&k| (r[k], c[k]));
    } else {
        order.sort_by_key(|&k| (c[k], r[k]));
    }
    wi(rows, &order.iter().map(|&k| r[k]).collect::<Vec<_>>())?;
    wi(cols, &order.iter().map(|&k| c[k]).collect::<Vec<_>>())?;
    if p != 0 {
        let pv = ri(p, nnz as usize)?;
        wi(p, &order.iter().map(|&k| pv[k]).collect::<Vec<_>>())?;
    }
    Ok(())
}

// --------------------------------------------------------------------------------------- nnz and compress

/// the nonzeros per row (dir 0) or column (1) of the dense m x n A (lda)
unsafe fn nnz_dense(h: cusparseHandle_t, vt: VT, dir: c_int, m: c_int, n: c_int, descr: *const MatDescr, a: u64,
                    lda: c_int, per: u64, total: *mut c_int) -> R {
    let hd = handle(h)?;
    base_of(descr)?;
    if !matches!(dir, 0 | 1) || m < 0 || n < 0 || lda < m.max(1) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (mu, nu) = (m as usize, n as usize);
    let mut cnt = vec![0i32; if dir == 0 { mu } else { nu }];
    for j in 0..nu {
        let col = rv(vt, a + (j * lda as usize) as u64 * vt.size(), mu)?;
        for (i, x) in col.iter().enumerate() {
            if !x.is_zero() {
                cnt[if dir == 0 { i } else { j }] += 1;
            }
        }
    }
    wi(per, &cnt)?;
    out_int(hd, total, cnt.iter().sum())
}

/// kept: |x| > |tol| (tol's real part for complex values)
fn keep(x: Cx, tol: f64) -> bool {
    x.abs() > tol.abs()
}

unsafe fn nnz_compress(h: cusparseHandle_t, vt: VT, m: c_int, descr: *const MatDescr, val: u64, rp: u64, per: u64,
                       nnz_c: *mut c_int, tol: f64) -> R {
    let hd = handle(h)?;
    let base = base_of(descr)?;
    if m < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let ptr: Vec<usize> = ri(rp, m as usize + 1)?.iter().map(|&x| (x - base).max(0) as usize).collect();
    let nnz = ptr.last().copied().unwrap_or(0);
    let v = rv(vt, val, nnz)?;
    let cnt: Vec<i32> = ptr.windows(2).map(|w| v[w[0]..w[1]].iter().filter(|&&x| keep(x, tol)).count() as i32).collect();
    wi(per, &cnt)?;
    out_int(hd, nnz_c, cnt.iter().sum())
}

unsafe fn csr_compress(h: cusparseHandle_t, vt: VT, m: c_int, _n: c_int, descr: *const MatDescr, val: u64, ci: u64,
                       rp: u64, nnz: c_int, _per: u64, val_c: u64, ci_c: u64, rp_c: u64, tol: f64) -> R {
    handle(h)?;
    let base = base_of(descr)?;
    let (ptr, ind) = csr(rp, ci, m, nnz, base)?;
    let v = rv(vt, val, nnz as usize)?;
    let (mut ov, mut oi, mut op) = (vec![], vec![], vec![base]);
    for w in ptr.windows(2) {
        for k in w[0]..w[1] {
            if keep(v[k], tol) {
                ov.push(v[k]);
                oi.push(ind[k] + base);
            }
        }
        op.push(oi.len() as i32 + base);
    }
    wv(vt, val_c, &ov)?;
    wi(ci_c, &oi)?;
    wi(rp_c, &op)
}

// ---------------------------------------------------------------------------------------- csrgeam2, gemvi

/// row i of alpha A + beta B as sorted (column, value), duplicates summed
fn geam_row(ai: &[i32], av: &[Cx], bi: &[i32], bv: &[Cx], alpha: Cx, beta: Cx) -> Vec<(i32, Cx)> {
    let mut e: Vec<(i32, Cx)> = ai.iter().zip(av).map(|(&c, &x)| (c, alpha.mul(x)))
        .chain(bi.iter().zip(bv).map(|(&c, &x)| (c, beta.mul(x))))
        .collect();
    e.sort_by_key(|x| x.0);
    let mut o: Vec<(i32, Cx)> = Vec::with_capacity(e.len());
    for (c, x) in e {
        match o.last_mut() {
            Some(l) if l.0 == c => l.1 = l.1.add(x),
            _ => o.push((c, x)),
        }
    }
    o
}

struct Geam<'a> {
    m: c_int,
    a: (*const MatDescr, c_int, u64, u64, u64),
    b: (*const MatDescr, c_int, u64, u64, u64),
    c: *const MatDescr,
    _p: std::marker::PhantomData<&'a ()>,
}

/// the rows of C (pattern only when vt is None: the values read as zeros)
unsafe fn geam_rows(g: &Geam, vt: Option<VT>, alpha: Cx, beta: Cx) -> Result<Vec<Vec<(i32, Cx)>>, cusparseStatus_t> {
    let (da, nza, va, rpa, cia) = g.a;
    let (db, nzb, vb, rpb, cib) = g.b;
    let (pa, ia) = csr(rpa, cia, g.m, nza, base_of(da)?)?;
    let (pb, ib) = csr(rpb, cib, g.m, nzb, base_of(db)?)?;
    let (xa, xb) = match vt {
        Some(vt) => (rv(vt, va, nza as usize)?, rv(vt, vb, nzb as usize)?),
        None => (vec![Cx::ZERO; nza as usize], vec![Cx::ZERO; nzb as usize]),
    };
    Ok((0..g.m as usize)
        .map(|i| {
            let (ra, rb) = (pa[i]..pa[i + 1], pb[i]..pb[i + 1]);
            geam_row(&ia[ra.clone()], &xa[ra], &ib[rb.clone()], &xb[rb], alpha, beta)
        })
        .collect())
}

unsafe fn geam_nnz(h: cusparseHandle_t, g: &Geam, rp_c: u64, total: *mut c_int) -> R {
    let hd = handle(h)?;
    if g.m < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let base = base_of(g.c)?;
    let rows = geam_rows(g, None, Cx::ZERO, Cx::ZERO)?;
    let mut ptr = vec![base];
    for r in &rows {
        ptr.push(ptr.last().unwrap() + r.len() as i32);
    }
    wi(rp_c, &ptr)?;
    out_int(hd, total, ptr.last().unwrap() - base)
}

unsafe fn geam(h: cusparseHandle_t, vt: VT, g: &Geam, alpha: *const c_void, beta: *const c_void, val_c: u64,
               rp_c: u64, ci_c: u64) -> R {
    let hd = handle(h)?;
    let (al, be) = (scalar_v(hd, alpha, vt)?, scalar_v(hd, beta, vt)?);
    let base = base_of(g.c)?;
    let rows = geam_rows(g, Some(vt), Cx(al.0, al.1), Cx(be.0, be.1))?;
    let nnz: usize = rows.iter().map(|r| r.len()).sum();
    // C's row pointer as Xcsrgeam2Nnz wrote it
    let have = ri(rp_c, g.m as usize + 1)?;
    if have.last().map(|&x| (x - base) as usize) != Some(nnz) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (mut ci, mut cv) = (Vec::with_capacity(nnz), Vec::with_capacity(nnz));
    for r in rows {
        for (c, x) in r {
            ci.push(c + base);
            cv.push(x);
        }
    }
    wi(ci_c, &ci)?;
    wv(vt, val_c, &cv)
}

unsafe fn gemvi(h: cusparseHandle_t, vt: VT, trans: c_int, m: c_int, n: c_int, alpha: *const c_void, a: u64,
                lda: c_int, nnz: c_int, xv: u64, xi: u64, beta: *const c_void, y: u64, base: c_int) -> R {
    let hd = handle(h)?;
    if !matches!(trans, 0..=2) || m < 0 || n < 0 || nnz < 0 || lda < m.max(1) || !matches!(base, 0 | 1) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar_v(hd, alpha, vt)?, scalar_v(hd, beta, vt)?);
    let (al, be) = (Cx(al.0, al.1), Cx(be.0, be.1));
    let (mu, nu) = (m as usize, n as usize);
    let (xlen, ylen) = if trans == OP_N { (nu, mu) } else { (mu, nu) };
    let x = rv(vt, xv, nnz as usize)?;
    let ix = ri(xi, nnz as usize)?;
    let mut acc = vec![Cx::ZERO; ylen];
    let col = |j: usize| rv(vt, a + (j * lda as usize) as u64 * vt.size(), mu);
    for (k, &i) in ix.iter().enumerate() {
        let i = (i - base) as usize;
        if i >= xlen {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if trans == OP_N {
            // column i of A times x(i)
            for (r, v) in col(i)?.iter().enumerate() {
                acc[r] = acc[r].add(v.mul(x[k]));
            }
        } else {
            // row i of A: y(j) += op(A(i, j)) x(i)
            for (j, s) in acc.iter_mut().enumerate() {
                let v = rv(vt, a + (i + j * lda as usize) as u64 * vt.size(), 1)?[0];
                let v = if trans == OP_C { v.conj() } else { v };
                *s = s.add(v.mul(x[k]));
            }
        }
    }
    let yv = if be.is_zero() { vec![Cx::ZERO; ylen] } else { rv(vt, y, ylen)? };
    let res: Vec<Cx> = acc.iter().zip(&yv).map(|(&s, &yy)| al.mul(s).add(be.mul(yy))).collect();
    wv(vt, y, &res)
}

// ------------------------------------------------------------------------------------- csrilu02 / csric02

/// csrilu02Info / csric02Info: the zero pivot found (-1: none) and the boost
pub struct FactInfo {
    pos: i32,
    boost: Option<(f64, Cx)>,
}
pub type FactInfo_t = *mut FactInfo;

unsafe fn info_create(p: *mut FactInfo_t) -> R {
    out(p, Box::into_raw(Box::new(FactInfo { pos: -1, boost: None })))
}

unsafe fn info_destroy(p: FactInfo_t) -> R {
    if !p.is_null() {
        drop(Box::from_raw(p));
    }
    Ok(())
}

/// analysis: the first row without its diagonal entry
unsafe fn fact_analysis(h: cusparseHandle_t, m: c_int, nnz: c_int, descr: *const MatDescr, rp: u64, ci: u64,
                        info: FactInfo_t) -> R {
    handle(h)?;
    let inf = info.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let base = base_of(descr)?;
    let (ptr, ind) = csr(rp, ci, m, nnz, base)?;
    inf.pos = -1;
    for i in 0..m as usize {
        if !ind[ptr[i]..ptr[i + 1]].contains(&(i as i32)) {
            inf.pos = i as i32 + base;
            break;
        }
    }
    Ok(())
}

unsafe fn zero_pivot(h: cusparseHandle_t, info: FactInfo_t, pos: *mut c_int) -> R {
    let hd = handle(h)?;
    let inf = info.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    out_int(hd, pos, inf.pos)?;
    if inf.pos >= 0 { Err(STATUS_ZERO_PIVOT) } else { Ok(()) }
}

unsafe fn boost(h: cusparseHandle_t, vt: VT, info: FactInfo_t, enable: c_int, tol: *const f64, val: *const c_void)
                -> R {
    let hd = handle(h)?;
    let inf = info.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    if enable == 0 {
        inf.boost = None;
        return Ok(());
    }
    if tol.is_null() {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let t = if hd.pointer_mode == POINTER_MODE_DEVICE { read_dev::<f64>(tol as u64)? } else { *tol };
    let v = scalar_v(hd, val, vt)?;
    inf.boost = Some((t, Cx(v.0, v.1)));
    Ok(())
}

/// ILU(0) in place (A's pattern, columns sorted within the rows)
unsafe fn ilu0(h: cusparseHandle_t, vt: VT, m: c_int, nnz: c_int, descr: *const MatDescr, val: u64, rp: u64, ci: u64,
               info: FactInfo_t) -> R {
    handle(h)?;
    let inf = info.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let base = base_of(descr)?;
    let (ptr, ind) = csr(rp, ci, m, nnz, base)?;
    let mut v = rv(vt, val, nnz as usize)?;
    inf.pos = ilu0_core(&ptr, &ind, &mut v, inf.boost).map_or(-1, |i| i as i32 + base);
    wv(vt, val, &v)
}

/// ILU(0) of the CSR matrix (offsets and indices without the base) in v; the first row with a zero (or missing)
/// pivot
fn ilu0_core(ptr: &[usize], ind: &[i32], v: &mut [Cx], boost: Option<(f64, Cx)>) -> Option<usize> {
    let mu = ptr.len() - 1;
    let mut diag = vec![usize::MAX; mu];
    for i in 0..mu {
        for k in ptr[i]..ptr[i + 1] {
            if ind[k] == i as i32 {
                diag[i] = k;
            }
        }
    }
    let mut pos = None;
    let mut at = vec![usize::MAX; mu.max(1)];
    for i in 0..mu {
        for k in ptr[i]..ptr[i + 1] {
            if (ind[k] as usize) < mu {
                at[ind[k] as usize] = k;
            }
        }
        for k in ptr[i]..ptr[i + 1] {
            let c = ind[k];
            if c < 0 || c as usize >= i {
                continue;
            }
            let c = c as usize;
            if diag[c] == usize::MAX {
                continue;
            }
            let l = v[k].div(v[diag[c]]);
            v[k] = l;
            for kk in ptr[c]..ptr[c + 1] {
                let j = ind[kk];
                if j as usize > c && (j as usize) < mu && at[j as usize] != usize::MAX {
                    let t = at[j as usize];
                    v[t] = v[t].sub(l.mul(v[kk]));
                }
            }
        }
        for k in ptr[i]..ptr[i + 1] {
            if (ind[k] as usize) < mu {
                at[ind[k] as usize] = usize::MAX;
            }
        }
        // the pivot U(i, i): boosted, or a zero pivot
        if diag[i] == usize::MAX {
            pos = pos.or(Some(i));
        } else {
            let d = v[diag[i]];
            match boost {
                Some((t, b)) if d.abs() <= t => v[diag[i]] = b,
                _ if d.is_zero() => pos = pos.or(Some(i)),
                _ => {}
            }
        }
    }
    pos
}

/// IC(0) in place: L (A ~ L L^H) over A's lower triangle and diagonal; the upper triangle is not changed
unsafe fn ic0(h: cusparseHandle_t, vt: VT, m: c_int, nnz: c_int, descr: *const MatDescr, val: u64, rp: u64, ci: u64,
              info: FactInfo_t) -> R {
    handle(h)?;
    let inf = info.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let base = base_of(descr)?;
    let (ptr, ind) = csr(rp, ci, m, nnz, base)?;
    let mut v = rv(vt, val, nnz as usize)?;
    inf.pos = ic0_core(&ptr, &ind, &mut v, inf.boost).map_or(-1, |i| i as i32 + base);
    wv(vt, val, &v)
}

/// IC(0) of the CSR matrix in v (its lower triangle); the first row whose pivot is not positive (or missing)
fn ic0_core(ptr: &[usize], ind: &[i32], v: &mut [Cx], boost: Option<(f64, Cx)>) -> Option<usize> {
    let mu = ptr.len() - 1;
    let mut pos = None;
    // row i's lower entries by column
    let mut w = vec![usize::MAX; mu.max(1)];
    let mut diag = vec![usize::MAX; mu];
    for i in 0..mu {
        for k in ptr[i]..ptr[i + 1] {
            let c = ind[k];
            if c >= 0 && (c as usize) <= i {
                w[c as usize] = k;
            }
            if c == i as i32 {
                diag[i] = k;
            }
        }
        // L(i, c) = (A(i, c) - sum_{j < c} L(i, j) conj(L(c, j))) / L(c, c), in column order
        let mut lower: Vec<usize> = (ptr[i]..ptr[i + 1]).filter(|&k| ind[k] >= 0 && (ind[k] as usize) < i).collect();
        lower.sort_by_key(|&k| ind[k]);
        for &k in &lower {
            let c = ind[k] as usize;
            let mut s = v[k];
            for kk in ptr[c]..ptr[c + 1] {
                let j = ind[kk];
                if j >= 0 && (j as usize) < c && w[j as usize] != usize::MAX {
                    s = s.sub(v[w[j as usize]].mul(v[kk].conj()));
                }
            }
            v[k] = if diag[c] == usize::MAX { s } else { s.div(v[diag[c]]) };
        }
        if diag[i] == usize::MAX {
            pos = pos.or(Some(i));
        } else {
            let mut d = v[diag[i]].0;
            for &k in &lower {
                d -= v[k].abs().powi(2);
            }
            match boost {
                Some((t, b)) if d.abs() <= t => d = b.0,
                _ => {}
            }
            if !(d > 0.0) {
                pos = pos.or(Some(i));
            }
            v[diag[i]] = Cx(d.sqrt(), 0.0);
        }
        for k in ptr[i]..ptr[i + 1] {
            let c = ind[k];
            if c >= 0 && (c as usize) <= i {
                w[c as usize] = usize::MAX;
            }
        }
    }
    pos
}

// ------------------------------------------------------------------------------------------------ entries

#[repr(C)]
#[derive(Clone, Copy)]
pub struct C32 {
    re: f32,
    im: f32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct C64 {
    re: f64,
    im: f64,
}

#[no_mangle]
pub unsafe extern "system" fn cusparseGetMatType(d: *const MatDescr) -> c_int {
    d.as_ref().map_or(0, |d| d.ty)
}
#[no_mangle]
pub unsafe extern "system" fn cusparseGetMatFillMode(d: *const MatDescr) -> c_int {
    d.as_ref().map_or(0, |d| d.fill)
}
#[no_mangle]
pub unsafe extern "system" fn cusparseGetMatDiagType(d: *const MatDescr) -> c_int {
    d.as_ref().map_or(0, |d| d.diag)
}
#[no_mangle]
pub unsafe extern "system" fn cusparseGetMatIndexBase(d: *const MatDescr) -> c_int {
    d.as_ref().map_or(0, |d| d.base)
}

/// the four value types' entries of one routine
macro_rules! sdcz_l {
    ($($s:ident $d:ident $c:ident $z:ident ($($a:ident: $t:ty),*) => $f:ident($($call:expr),*);)*) => {
        entry! {$(
            fn $s($($a: $t),*) { #[allow(unused)] const V: VT = VT::S; $f($($call),*) }
            fn $d($($a: $t),*) { #[allow(unused)] const V: VT = VT::D; $f($($call),*) }
            fn $c($($a: $t),*) { #[allow(unused)] const V: VT = VT::C; $f($($call),*) }
            fn $z($($a: $t),*) { #[allow(unused)] const V: VT = VT::Z; $f($($call),*) }
        )*}
    };
}

entry! {
    fn cusparseSpVecGetIndexBase(desc: cusparseSpVecDescr_t, base: *mut c_int) {
        out(base, d(desc)?.base)
    }
    fn cusparseCscGet(desc: cusparseSpMatDescr_t, rows: *mut i64, cols: *mut i64, nnz: *mut i64,
                      offsets: *mut *mut c_void, rowind: *mut *mut c_void, vals: *mut *mut c_void,
                      offsets_type: *mut c_int, rowind_type: *mut c_int, base: *mut c_int, vt: *mut c_int) {
        let m = d(desc)?;
        if m.format != Format::Csc {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        out(rows, m.rows)?;
        out(cols, m.cols)?;
        out(nnz, m.nnz)?;
        out(offsets, m.p0 as *mut c_void)?;
        out(rowind, m.p1 as *mut c_void)?;
        out(vals, m.vals as *mut c_void)?;
        out(offsets_type, m.p0_type)?;
        out(rowind_type, m.p1_type)?;
        out(base, m.base)?;
        out(vt, m.vtype)
    }
    fn cusparseConstCsrGet(desc: cusparseSpMatDescr_t, rows: *mut i64, cols: *mut i64, nnz: *mut i64,
                           offsets: *mut *mut c_void, colind: *mut *mut c_void, vals: *mut *mut c_void,
                           offsets_type: *mut c_int, colind_type: *mut c_int, base: *mut c_int, vt: *mut c_int) {
        st(super::cusparseCsrGet(desc, rows, cols, nnz, offsets, colind, vals, offsets_type, colind_type, base, vt))
    }
    fn cusparseConstCscGet(desc: cusparseSpMatDescr_t, rows: *mut i64, cols: *mut i64, nnz: *mut i64,
                           offsets: *mut *mut c_void, rowind: *mut *mut c_void, vals: *mut *mut c_void,
                           offsets_type: *mut c_int, rowind_type: *mut c_int, base: *mut c_int, vt: *mut c_int) {
        st(cusparseCscGet(desc, rows, cols, nnz, offsets, rowind, vals, offsets_type, rowind_type, base, vt))
    }
    fn cusparseConstCooGet(desc: cusparseSpMatDescr_t, rows: *mut i64, cols: *mut i64, nnz: *mut i64,
                           rowind: *mut *mut c_void, colind: *mut *mut c_void, vals: *mut *mut c_void, it: *mut c_int,
                           base: *mut c_int, vt: *mut c_int) {
        st(super::cusparseCooGet(desc, rows, cols, nnz, rowind, colind, vals, it, base, vt))
    }
    fn cusparseConstSpMatGetValues(desc: cusparseSpMatDescr_t, v: *mut *mut c_void) {
        st(crate::sparse::cusparseSpMatGetValues(desc, v))
    }
    fn cusparseConstDnVecGet(desc: cusparseDnVecDescr_t, size: *mut i64, vals: *mut *mut c_void, vt: *mut c_int) {
        st(super::cusparseDnVecGet(desc, size, vals, vt))
    }
    fn cusparseConstDnVecGetValues(desc: cusparseDnVecDescr_t, v: *mut *mut c_void) {
        st(crate::sparse::cusparseDnVecGetValues(desc, v))
    }
    fn cusparseConstDnMatGet(desc: cusparseDnMatDescr_t, rows: *mut i64, cols: *mut i64, ld: *mut i64,
                             vals: *mut *mut c_void, vt: *mut c_int, order: *mut c_int) {
        st(super::cusparseDnMatGet(desc, rows, cols, ld, vals, vt, order))
    }
    fn cusparseConstDnMatGetValues(desc: cusparseDnMatDescr_t, v: *mut *mut c_void) {
        st(crate::sparse::cusparseDnMatGetValues(desc, v))
    }
    fn cusparseConstSpVecGet(desc: cusparseSpVecDescr_t, size: *mut i64, nnz: *mut i64, ind: *mut *mut c_void,
                             vals: *mut *mut c_void, it: *mut c_int, base: *mut c_int, vt: *mut c_int) {
        st(super::cusparseSpVecGet(desc, size, nnz, ind, vals, it, base, vt))
    }
    fn cusparseConstSpVecGetValues(desc: cusparseSpVecDescr_t, v: *mut *mut c_void) {
        st(super::cusparseSpVecGetValues(desc, v))
    }
    // strided batches: one matrix (the operations take no batches)
    fn cusparseDnMatSetStridedBatch(desc: cusparseDnMatDescr_t, count: c_int, _stride: i64) {
        d(desc)?;
        if count == 1 { Ok(()) } else { Err(CUSPARSE_STATUS_NOT_SUPPORTED) }
    }
    fn cusparseDnMatGetStridedBatch(desc: cusparseDnMatDescr_t, count: *mut c_int, stride: *mut i64) {
        d(desc)?;
        out(count, 1)?;
        out(stride, 0)
    }
    fn cusparseCooSetStridedBatch(desc: cusparseSpMatDescr_t, count: c_int, _stride: i64) {
        d(desc)?;
        if count == 1 { Ok(()) } else { Err(CUSPARSE_STATUS_NOT_SUPPORTED) }
    }
    fn cusparseCsrSetStridedBatch(desc: cusparseSpMatDescr_t, count: c_int, _off: i64, _cv: i64) {
        d(desc)?;
        if count == 1 { Ok(()) } else { Err(CUSPARSE_STATUS_NOT_SUPPORTED) }
    }
    fn cusparseSpMatGetStridedBatch(desc: cusparseSpMatDescr_t, count: *mut c_int) {
        d(desc)?;
        out(count, 1)
    }

    fn cusparseCreateIdentityPermutation(h: cusparseHandle_t, n: c_int, p: *mut c_int) {
        handle(h)?;
        if n < 0 {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        wi(p as u64, &(0..n).collect::<Vec<_>>())
    }
    fn cusparseXcsrsort_bufferSizeExt(h: cusparseHandle_t, _m: c_int, _n: c_int, _nnz: c_int, _rp: *const c_int,
                                      _ci: *const c_int, size: *mut usize) {
        buf_size(h, size)
    }
    fn cusparseXcsrsort(h: cusparseHandle_t, m: c_int, _n: c_int, nnz: c_int, descr: *const MatDescr,
                        rp: *const c_int, ci: *mut c_int, p: *mut c_int, _buf: *mut c_void) {
        handle(h)?;
        seg_sort(m, nnz, descr, rp as u64, ci as u64, p as u64)
    }
    fn cusparseXcscsort_bufferSizeExt(h: cusparseHandle_t, _m: c_int, _n: c_int, _nnz: c_int, _cp: *const c_int,
                                      _ri: *const c_int, size: *mut usize) {
        buf_size(h, size)
    }
    fn cusparseXcscsort(h: cusparseHandle_t, _m: c_int, n: c_int, nnz: c_int, descr: *const MatDescr,
                        cp: *const c_int, ri_: *mut c_int, p: *mut c_int, _buf: *mut c_void) {
        handle(h)?;
        seg_sort(n, nnz, descr, cp as u64, ri_ as u64, p as u64)
    }
    fn cusparseXcoosort_bufferSizeExt(h: cusparseHandle_t, _m: c_int, _n: c_int, _nnz: c_int, _r: *const c_int,
                                      _c: *const c_int, size: *mut usize) {
        buf_size(h, size)
    }
    fn cusparseXcoosortByRow(h: cusparseHandle_t, _m: c_int, _n: c_int, nnz: c_int, r: *mut c_int, c: *mut c_int,
                             p: *mut c_int, _buf: *mut c_void) {
        handle(h)?;
        coo_sort(nnz, r as u64, c as u64, p as u64, true)
    }
    fn cusparseXcoosortByColumn(h: cusparseHandle_t, _m: c_int, _n: c_int, nnz: c_int, r: *mut c_int, c: *mut c_int,
                                p: *mut c_int, _buf: *mut c_void) {
        handle(h)?;
        coo_sort(nnz, r as u64, c as u64, p as u64, false)
    }

    fn cusparseXcsrgeam2Nnz(h: cusparseHandle_t, m: c_int, _n: c_int, da: *const MatDescr, nza: c_int,
                            rpa: *const c_int, cia: *const c_int, db: *const MatDescr, nzb: c_int, rpb: *const c_int,
                            cib: *const c_int, dc: *const MatDescr, rpc: *mut c_int, total: *mut c_int,
                            _work: *mut c_void) {
        let g = Geam { m, a: (da, nza, 0, rpa as u64, cia as u64), b: (db, nzb, 0, rpb as u64, cib as u64), c: dc,
                       _p: std::marker::PhantomData };
        geam_nnz(h, &g, rpc as u64, total)
    }

    fn cusparseCreateCsrilu02Info(p: *mut FactInfo_t) {
        info_create(p)
    }
    fn cusparseDestroyCsrilu02Info(p: FactInfo_t) {
        info_destroy(p)
    }
    fn cusparseCreateCsric02Info(p: *mut FactInfo_t) {
        info_create(p)
    }
    fn cusparseDestroyCsric02Info(p: FactInfo_t) {
        info_destroy(p)
    }
    fn cusparseXcsrilu02_zeroPivot(h: cusparseHandle_t, info: FactInfo_t, pos: *mut c_int) {
        zero_pivot(h, info, pos)
    }
    fn cusparseXcsric02_zeroPivot(h: cusparseHandle_t, info: FactInfo_t, pos: *mut c_int) {
        zero_pivot(h, info, pos)
    }
}

sdcz_l! {
    cusparseSnnz cusparseDnnz cusparseCnnz cusparseZnnz
        (h: cusparseHandle_t, dir: c_int, m: c_int, n: c_int, descr: *const MatDescr, a: *const c_void, lda: c_int,
         per: *mut c_int, total: *mut c_int) => nnz_dense(h, V, dir, m, n, descr, a as u64, lda, per as u64, total);
    cusparseSgemvi_bufferSize cusparseDgemvi_bufferSize cusparseCgemvi_bufferSize cusparseZgemvi_bufferSize
        (h: cusparseHandle_t, _t: c_int, _m: c_int, _n: c_int, _nnz: c_int, size: *mut c_int) => buf_size_i(h, size);
    cusparseSgemvi cusparseDgemvi cusparseCgemvi cusparseZgemvi
        (h: cusparseHandle_t, trans: c_int, m: c_int, n: c_int, alpha: *const c_void, a: *const c_void, lda: c_int,
         nnz: c_int, xv: *const c_void, xi: *const c_int, beta: *const c_void, y: *mut c_void, base: c_int,
         _buf: *mut c_void)
        => gemvi(h, V, trans, m, n, alpha, a as u64, lda, nnz, xv as u64, xi as u64, beta, y as u64, base);
    cusparseScsrgeam2_bufferSizeExt cusparseDcsrgeam2_bufferSizeExt cusparseCcsrgeam2_bufferSizeExt
    cusparseZcsrgeam2_bufferSizeExt
        (h: cusparseHandle_t, _m: c_int, _n: c_int, _al: *const c_void, _da: *const MatDescr, _nza: c_int,
         _va: *const c_void, _rpa: *const c_int, _cia: *const c_int, _be: *const c_void, _db: *const MatDescr,
         _nzb: c_int, _vb: *const c_void, _rpb: *const c_int, _cib: *const c_int, _dc: *const MatDescr,
         _vc: *const c_void, _rpc: *const c_int, _cic: *const c_int, size: *mut usize) => buf_size(h, size);
    cusparseScsrgeam2 cusparseDcsrgeam2 cusparseCcsrgeam2 cusparseZcsrgeam2
        (h: cusparseHandle_t, m: c_int, _n: c_int, al: *const c_void, da: *const MatDescr, nza: c_int,
         va: *const c_void, rpa: *const c_int, cia: *const c_int, be: *const c_void, db: *const MatDescr,
         nzb: c_int, vb: *const c_void, rpb: *const c_int, cib: *const c_int, dc: *const MatDescr,
         vc: *mut c_void, rpc: *const c_int, cic: *mut c_int, _buf: *mut c_void)
        => geam(h, V, &Geam { m, a: (da, nza, va as u64, rpa as u64, cia as u64),
                              b: (db, nzb, vb as u64, rpb as u64, cib as u64), c: dc,
                              _p: std::marker::PhantomData }, al, be, vc as u64, rpc as u64, cic as u64);
    cusparseScsrilu02_bufferSize cusparseDcsrilu02_bufferSize cusparseCcsrilu02_bufferSize
    cusparseZcsrilu02_bufferSize
        (h: cusparseHandle_t, _m: c_int, _nnz: c_int, _d: *const MatDescr, _v: *mut c_void, _rp: *const c_int,
         _ci: *const c_int, _info: FactInfo_t, size: *mut c_int) => buf_size_i(h, size);
    cusparseScsrilu02_bufferSizeExt cusparseDcsrilu02_bufferSizeExt cusparseCcsrilu02_bufferSizeExt
    cusparseZcsrilu02_bufferSizeExt
        (h: cusparseHandle_t, _m: c_int, _nnz: c_int, _d: *const MatDescr, _v: *mut c_void, _rp: *const c_int,
         _ci: *const c_int, _info: FactInfo_t, size: *mut usize) => buf_size(h, size);
    cusparseScsrilu02_analysis cusparseDcsrilu02_analysis cusparseCcsrilu02_analysis cusparseZcsrilu02_analysis
        (h: cusparseHandle_t, m: c_int, nnz: c_int, descr: *const MatDescr, _v: *const c_void, rp: *const c_int,
         ci: *const c_int, info: FactInfo_t, _policy: c_int, _buf: *mut c_void)
        => fact_analysis(h, m, nnz, descr, rp as u64, ci as u64, info);
    cusparseScsrilu02 cusparseDcsrilu02 cusparseCcsrilu02 cusparseZcsrilu02
        (h: cusparseHandle_t, m: c_int, nnz: c_int, descr: *const MatDescr, v: *mut c_void, rp: *const c_int,
         ci: *const c_int, info: FactInfo_t, _policy: c_int, _buf: *mut c_void)
        => ilu0(h, V, m, nnz, descr, v as u64, rp as u64, ci as u64, info);
    cusparseScsrilu02_numericBoost cusparseDcsrilu02_numericBoost cusparseCcsrilu02_numericBoost
    cusparseZcsrilu02_numericBoost
        (h: cusparseHandle_t, info: FactInfo_t, enable: c_int, tol: *const f64, val: *const c_void)
        => boost(h, V, info, enable, tol, val);
    cusparseScsric02_bufferSize cusparseDcsric02_bufferSize cusparseCcsric02_bufferSize cusparseZcsric02_bufferSize
        (h: cusparseHandle_t, _m: c_int, _nnz: c_int, _d: *const MatDescr, _v: *mut c_void, _rp: *const c_int,
         _ci: *const c_int, _info: FactInfo_t, size: *mut c_int) => buf_size_i(h, size);
    cusparseScsric02_bufferSizeExt cusparseDcsric02_bufferSizeExt cusparseCcsric02_bufferSizeExt
    cusparseZcsric02_bufferSizeExt
        (h: cusparseHandle_t, _m: c_int, _nnz: c_int, _d: *const MatDescr, _v: *mut c_void, _rp: *const c_int,
         _ci: *const c_int, _info: FactInfo_t, size: *mut usize) => buf_size(h, size);
    cusparseScsric02_analysis cusparseDcsric02_analysis cusparseCcsric02_analysis cusparseZcsric02_analysis
        (h: cusparseHandle_t, m: c_int, nnz: c_int, descr: *const MatDescr, _v: *const c_void, rp: *const c_int,
         ci: *const c_int, info: FactInfo_t, _policy: c_int, _buf: *mut c_void)
        => fact_analysis(h, m, nnz, descr, rp as u64, ci as u64, info);
    cusparseScsric02 cusparseDcsric02 cusparseCcsric02 cusparseZcsric02
        (h: cusparseHandle_t, m: c_int, nnz: c_int, descr: *const MatDescr, v: *mut c_void, rp: *const c_int,
         ci: *const c_int, info: FactInfo_t, _policy: c_int, _buf: *mut c_void)
        => ic0(h, V, m, nnz, descr, v as u64, rp as u64, ci as u64, info);
}

entry! {
    fn cusparseSnnz_compress(h: cusparseHandle_t, m: c_int, descr: *const MatDescr, v: *const c_void,
                             rp: *const c_int, per: *mut c_int, nnz_c: *mut c_int, tol: f32) {
        nnz_compress(h, VT::S, m, descr, v as u64, rp as u64, per as u64, nnz_c, tol as f64)
    }
    fn cusparseDnnz_compress(h: cusparseHandle_t, m: c_int, descr: *const MatDescr, v: *const c_void,
                             rp: *const c_int, per: *mut c_int, nnz_c: *mut c_int, tol: f64) {
        nnz_compress(h, VT::D, m, descr, v as u64, rp as u64, per as u64, nnz_c, tol)
    }
    fn cusparseCnnz_compress(h: cusparseHandle_t, m: c_int, descr: *const MatDescr, v: *const c_void,
                             rp: *const c_int, per: *mut c_int, nnz_c: *mut c_int, tol: C32) {
        nnz_compress(h, VT::C, m, descr, v as u64, rp as u64, per as u64, nnz_c, tol.re as f64)
    }
    fn cusparseZnnz_compress(h: cusparseHandle_t, m: c_int, descr: *const MatDescr, v: *const c_void,
                             rp: *const c_int, per: *mut c_int, nnz_c: *mut c_int, tol: C64) {
        nnz_compress(h, VT::Z, m, descr, v as u64, rp as u64, per as u64, nnz_c, tol.re)
    }
    fn cusparseScsr2csr_compress(h: cusparseHandle_t, m: c_int, n: c_int, descr: *const MatDescr, v: *const c_void,
                                 ci: *const c_int, rp: *const c_int, nnz: c_int, per: *const c_int, vc: *mut c_void,
                                 cic: *mut c_int, rpc: *mut c_int, tol: f32) {
        csr_compress(h, VT::S, m, n, descr, v as u64, ci as u64, rp as u64, nnz, per as u64, vc as u64, cic as u64,
                     rpc as u64, tol as f64)
    }
    fn cusparseDcsr2csr_compress(h: cusparseHandle_t, m: c_int, n: c_int, descr: *const MatDescr, v: *const c_void,
                                 ci: *const c_int, rp: *const c_int, nnz: c_int, per: *const c_int, vc: *mut c_void,
                                 cic: *mut c_int, rpc: *mut c_int, tol: f64) {
        csr_compress(h, VT::D, m, n, descr, v as u64, ci as u64, rp as u64, nnz, per as u64, vc as u64, cic as u64,
                     rpc as u64, tol)
    }
    fn cusparseCcsr2csr_compress(h: cusparseHandle_t, m: c_int, n: c_int, descr: *const MatDescr, v: *const c_void,
                                 ci: *const c_int, rp: *const c_int, nnz: c_int, per: *const c_int, vc: *mut c_void,
                                 cic: *mut c_int, rpc: *mut c_int, tol: C32) {
        csr_compress(h, VT::C, m, n, descr, v as u64, ci as u64, rp as u64, nnz, per as u64, vc as u64, cic as u64,
                     rpc as u64, tol.re as f64)
    }
    fn cusparseZcsr2csr_compress(h: cusparseHandle_t, m: c_int, n: c_int, descr: *const MatDescr, v: *const c_void,
                                 ci: *const c_int, rp: *const c_int, nnz: c_int, per: *const c_int, vc: *mut c_void,
                                 cic: *mut c_int, rpc: *mut c_int, tol: C64) {
        csr_compress(h, VT::Z, m, n, descr, v as u64, ci as u64, rp as u64, nnz, per as u64, vc as u64, cic as u64,
                     rpc as u64, tol.re)
    }
}

mod bsr;
mod more;
mod spgeam;
