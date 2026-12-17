//! The generic API's SpGEAM: C = alpha op(A) + beta op(B) for sparse A, B and a CSR C whose pattern is the union of
//! op(A)'s and op(B)'s (entries summed where both have one), on the host like csrgeam2 (whose row merge it shares),
//! s / d / c / z, any input format (sparse.rs's views), either index width and base for C.
//!
//! The steps, as SpGEMM's: SpGEAM_bufferSize; SpGEAM_nnz computes the pattern, keeps it in the descriptor, sets C's
//! nnz (cusparseSpMatGetSize reads it) and writes C's row offsets if C has them; the caller then sets C's arrays
//! (cusparseCsrSetPointers) and SpGEAM writes the row offsets, column indices (ascending in each row) and values.
//! A pattern that changed since SpGEAM_nnz answers INVALID_VALUE.

use super::*;

/// cusparseSpGEAMDescr: C's pattern from SpGEAM_nnz (row offsets and column indices from 0)
pub struct SpGeamDescr {
    pat: Option<(Vec<i64>, Vec<i32>)>,
}
pub type cusparseSpGEAMDescr_t = *mut SpGeamDescr;

/// The workspace the size query asks for (the operation needs none)
const BUFFER: usize = 8;

/// op(M)'s rows as (column, value) runs (values zero when `vt` is None)
unsafe fn op_rows(m: &SpMat, op: c_int, vt: Option<VT>) -> Result<(i64, i64, Vec<Vec<(i32, Cx)>>), cusparseStatus_t> {
    let v = view_any(m, op)?;
    let b = v.base;
    let rp = read_idx(v.rowptr, v.rows + 1, INDEX_32I)?;
    let n = rp[v.rows as usize] - b;
    if rp[0] != b || n != v.nnz || rp.windows(2).any(|w| w[1] < w[0]) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let ci = read_idx(v.colind, n, INDEX_32I)?;
    let vi: Vec<i64> = if v.usep { read_idx(v.perm, n, INDEX_32I)? } else { (0..n).collect() };
    let vals = match vt {
        Some(vt) => rv(vt, m.vals, v.nvals as usize)?,
        None => vec![],
    };
    let conj = op == OP_C;
    let mut rows = Vec::with_capacity(v.rows as usize);
    for r in 0..v.rows as usize {
        let mut row = Vec::with_capacity((rp[r + 1] - rp[r]) as usize);
        for k in (rp[r] - b) as usize..(rp[r + 1] - b) as usize {
            let c = ci[k] - b;
            if c < 0 || c >= v.cols {
                return Err(CUSPARSE_STATUS_INVALID_VALUE);
            }
            let x = match vt {
                Some(_) => {
                    let q = vi[k] as usize;
                    let x = *vals.get(q).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
                    if conj { x.conj() } else { x }
                }
                None => Cx::ZERO,
            };
            row.push((c as i32, x));
        }
        rows.push(row);
    }
    Ok((v.rows, v.cols, rows))
}

struct Args<'a> {
    a: &'a SpMat,
    b: &'a SpMat,
    c: &'a mut SpMat,
    vt: VT,
}

unsafe fn args<'a>(opa: c_int, opb: c_int, a: *const SpMat, b: *const SpMat, c: *mut SpMat, compute: c_int)
    -> Result<Args<'a>, cusparseStatus_t> {
    let (a, b, c) = (a.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?, b.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?,
                     c.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?);
    if !(0..=2).contains(&opa) || !(0..=2).contains(&opb) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let vt = VT::of(a.vtype)?;
    if b.vtype != a.vtype || c.vtype != a.vtype || compute != a.vtype {
        return Err(fail("cuSPARSE SpGEAM: mixed data types are not supported", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    if c.format != Format::Csr {
        return Err(fail("cuSPARSE SpGEAM: C must be CSR", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    let (am, an) = if opa == OP_N { (a.rows, a.cols) } else { (a.cols, a.rows) };
    let (bm, bn) = if opb == OP_N { (b.rows, b.cols) } else { (b.cols, b.rows) };
    if (am, an) != (bm, bn) || (am, an) != (c.rows, c.cols) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    Ok(Args { a, b, c, vt })
}

/// The rows of alpha op(A) + beta op(B) (the pattern alone when `values` is false)
unsafe fn sum_rows(x: &Args, opa: c_int, opb: c_int, values: bool, alpha: Cx, beta: Cx)
    -> Result<Vec<Vec<(i32, Cx)>>, cusparseStatus_t> {
    let vt = if values { Some(x.vt) } else { None };
    let (_, _, ra) = op_rows(x.a, opa, vt)?;
    let (_, _, rb) = op_rows(x.b, opb, vt)?;
    Ok(ra.iter().zip(rb.iter()).map(|(p, q)| {
        let (pi, pv): (Vec<i32>, Vec<Cx>) = p.iter().cloned().unzip();
        let (qi, qv): (Vec<i32>, Vec<Cx>) = q.iter().cloned().unzip();
        geam_row(&pi, &pv, &qi, &qv, alpha, beta)
    }).collect())
}

/// Indices of width `ty` (with `base` added) at addr
unsafe fn write_ix(addr: u64, v: impl ExactSizeIterator<Item = i64>, base: i64, ty: c_int) -> R {
    let n = v.len();
    if n == 0 {
        return Ok(());
    }
    let w = if ty == INDEX_64I { 8 } else { 4 };
    let (p, len) = agx::host_pointer(addr).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    if (len as usize) < n * w {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    for (k, x) in v.enumerate() {
        let x = x + base;
        if w == 8 {
            std::ptr::write_unaligned((p as *mut i64).add(k), x);
        } else {
            if x > i32::MAX as i64 {
                return Err(CUSPARSE_STATUS_NOT_SUPPORTED);
            }
            std::ptr::write_unaligned((p as *mut i32).add(k), x as i32);
        }
    }
    Ok(())
}

fn offsets(rows: &[Vec<(i32, Cx)>]) -> Vec<i64> {
    let mut p = Vec::with_capacity(rows.len() + 1);
    p.push(0i64);
    for r in rows {
        p.push(p.last().unwrap() + r.len() as i64);
    }
    p
}

entry! {
    fn cusparseSpGEAM_createDescr(d: *mut cusparseSpGEAMDescr_t) {
        if d.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *d = Box::into_raw(Box::new(SpGeamDescr { pat: None }));
        Ok(())
    }
    fn cusparseSpGEAM_destroyDescr(d: cusparseSpGEAMDescr_t) {
        if !d.is_null() {
            drop(Box::from_raw(d));
        }
        Ok(())
    }
    fn cusparseSpGEAM_bufferSize(h: cusparseHandle_t, opa: c_int, opb: c_int, _alpha: *const c_void,
                                 a: cusparseSpMatDescr_t, _beta: *const c_void, b: cusparseSpMatDescr_t,
                                 c: cusparseSpMatDescr_t, compute: c_int, _alg: c_int, d: cusparseSpGEAMDescr_t,
                                 size: *mut usize) {
        handle(h)?;
        d.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
        args(opa, opb, a, b, c, compute)?;
        if size.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *size = BUFFER;
        Ok(())
    }
    fn cusparseSpGEAM_nnz(h: cusparseHandle_t, opa: c_int, opb: c_int, _alpha: *const c_void,
                          a: cusparseSpMatDescr_t, _beta: *const c_void, b: cusparseSpMatDescr_t,
                          c: cusparseSpMatDescr_t, compute: c_int, _alg: c_int, d: cusparseSpGEAMDescr_t,
                          _buffer: *mut c_void) {
        handle(h)?;
        let d = d.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
        let x = args(opa, opb, a, b, c, compute)?;
        let rows = sum_rows(&x, opa, opb, false, Cx::ZERO, Cx::ZERO)?;
        let rp = offsets(&rows);
        let ci: Vec<i32> = rows.iter().flat_map(|r| r.iter().map(|e| e.0)).collect();
        if x.c.p0 != 0 {
            write_ix(x.c.p0, rp.iter().copied(), x.c.base as i64, x.c.p0_type)?;
        }
        x.c.nnz = ci.len() as i64;
        d.pat = Some((rp, ci));
        Ok(())
    }
    fn cusparseSpGEAM(h: cusparseHandle_t, opa: c_int, opb: c_int, alpha: *const c_void, a: cusparseSpMatDescr_t,
                      beta: *const c_void, b: cusparseSpMatDescr_t, c: cusparseSpMatDescr_t, compute: c_int,
                      _alg: c_int, d: cusparseSpGEAMDescr_t, _buffer: *mut c_void) {
        let hd = handle(h)?;
        let d = d.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
        let x = args(opa, opb, a, b, c, compute)?;
        let (prp, pci) = d.pat.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
        let (al, be) = (scalar_v(hd, alpha, x.vt)?, scalar_v(hd, beta, x.vt)?);
        let rows = sum_rows(&x, opa, opb, true, Cx(al.0, al.1), Cx(be.0, be.1))?;
        let rp = offsets(&rows);
        if &rp != prp || rows.iter().flat_map(|r| r.iter().map(|e| e.0)).ne(pci.iter().copied()) {
            return Err(fail("cuSPARSE SpGEAM: the pattern changed since SpGEAM_nnz", CUSPARSE_STATUS_INVALID_VALUE));
        }
        let nnz = pci.len();
        if x.c.nnz != nnz as i64 || x.c.p0 == 0 || (nnz > 0 && (x.c.p1 == 0 || x.c.vals == 0)) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let base = x.c.base as i64;
        write_ix(x.c.p0, rp.iter().copied(), base, x.c.p0_type)?;
        write_ix(x.c.p1, pci.iter().map(|&c| c as i64), base, x.c.p1_type)?;
        let vals: Vec<Cx> = rows.into_iter().flat_map(|r| r.into_iter().map(|e| e.1)).collect();
        wv(x.vt, x.c.vals, &vals)
    }
}
