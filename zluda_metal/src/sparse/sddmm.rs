//! cuSPARSE's SDDMM: C = alpha (op(A) op(B)) o spy(C) + beta C, the product of two dense matrices sampled at the
//! entries of the sparse C, f32 and f64, C in CSR, CSC or COO with either index width. The host lists the entries'
//! (row, column) from C's structure; the kernels {p}sddmm / {p}sddmm_l{L} (sparse/gen_kernels.py) take a thread
//! or a cluster of L lanes per entry and read A and B by explicit strides (either order, the transposes as swapped
//! strides). beta = 0 does not read C.

use super::*;

/// the workspace the size query asks for (the operations need none)
const BUFFER: usize = 8;

struct Operands<'a> {
    a: &'a DnMat,
    b: &'a DnMat,
    c: &'a SpMat,
    p: &'static str,
    e: u64,
}

unsafe fn operands<'a>(opa: c_int, opb: c_int, a: *const DnMat, b: *const DnMat, c: *const SpMat, compute: c_int)
    -> Result<Operands<'a>, cusparseStatus_t> {
    let (a, b, c) = (a.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?, b.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?,
                     c.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?);
    if !(0..=2).contains(&opa) || !(0..=2).contains(&opb) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (p, e) = elem(c.vtype)?;
    if a.vtype != c.vtype || b.vtype != c.vtype || compute != c.vtype {
        return Err(fail("cuSPARSE SDDMM: mixed data types are not supported", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    let (m, k, _, _) = dn_strides(a, opa);
    let (k2, n, _, _) = dn_strides(b, opb);
    if k != k2 || m != c.rows || n != c.cols {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    Ok(Operands { a, b, c, p, e })
}

/// Each stored entry's (row, column), base 0, in storage order
unsafe fn entries(c: &SpMat) -> Result<(Vec<i32>, Vec<i32>), cusparseStatus_t> {
    let base = c.base as i64;
    let (outer, inner) = match c.format {
        Format::Csr | Format::Csc => {
            let n = if c.format == Format::Csr { c.rows } else { c.cols };
            let ptr = read_idx(c.p0, n + 1, c.p0_type)?;
            let count = ptr[n as usize] - base;
            if ptr[0] != base || count > c.nnz || ptr.windows(2).any(|w| w[1] < w[0]) {
                return Err(CUSPARSE_STATUS_INVALID_VALUE);
            }
            let mut outer = Vec::with_capacity(count as usize);
            for r in 0..n as usize {
                outer.extend(std::iter::repeat(r as i32).take((ptr[r + 1] - ptr[r]) as usize));
            }
            let inner: Vec<i32> = read_idx(c.p1, count, c.p1_type)?.into_iter().map(|x| (x - base) as i32).collect();
            (outer, inner)
        }
        Format::Coo => {
            let r = read_idx(c.p0, c.nnz, c.p0_type)?.into_iter().map(|x| (x - base) as i32).collect();
            let q = read_idx(c.p1, c.nnz, c.p1_type)?.into_iter().map(|x| (x - base) as i32).collect();
            (r, q)
        }
        Format::Bsr | Format::BlockedEll | Format::SlicedEll => return Err(CUSPARSE_STATUS_NOT_SUPPORTED),
    };
    let (rows, cols) = if c.format == Format::Csc { (inner, outer) } else { (outer, inner) };
    if rows.iter().any(|&r| r < 0 || r as i64 >= c.rows) || cols.iter().any(|&q| q < 0 || q as i64 >= c.cols) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    Ok((rows, cols))
}

unsafe fn sddmm(h: cusparseHandle_t, opa: c_int, opb: c_int, alpha: *const c_void, a: *const DnMat, b: *const DnMat,
                beta: *const c_void, c: *const SpMat, compute: c_int) -> R {
    let h = handle(h)?;
    let o = operands(opa, opb, a, b, c, compute)?;
    let (al, be) = (scalar(h, alpha, o.e)?, scalar(h, beta, o.e)?);
    let (rows, cols) = entries(o.c)?;
    let nnz = rows.len() as i64;
    if nnz == 0 {
        return Ok(());
    }
    let readc = if o.e == 4 {
        f32::from_le_bytes(be[..4].try_into().unwrap()) != 0.0
    } else {
        f64::from_le_bytes(be[..8].try_into().unwrap()) != 0.0
    };
    let (_, k, ars, acs) = dn_strides(o.a, opa);
    let (_, _, brs, bcs) = dn_strides(o.b, opb);
    let (dr, dc) = (Tmp::from_i32(&rows)?, Tmp::from_i32(&cols)?);
    // with k = 0 the dense operands may be empty: any buffer stands in for them
    let (av, bv) = if k == 0 { (dr.0, dr.0) } else { (o.a.values, o.b.values) };
    // a cluster of lanes per entry along k (contiguous reads when A's rows and B's columns are): simulated, f32,
    // 512 x 512 x 64 at 10% (Q K^T, row-major) 43.7 us a thread per entry, 13.3 / 10.3 / 13.7 / 20.2 with 4 / 8 /
    // 16 / 32 lanes; column-major op N 49.0 -> 12.6 (8 lanes); 4000 x 4000 x 32 at 0.1% 20.8 -> 8.4
    let l = std::env::var("ZLUDA_SDDMM_L").ok().and_then(|v| v.parse::<i64>().ok()).filter(|v| [1, 4, 8, 16, 32].contains(v))
        .unwrap_or(if k >= 16 { 8 } else if k >= 4 { 4 } else { 1 });
    let name = if l == 1 { format!("{}sddmm", o.p) } else { format!("{}sddmm_l{l}", o.p) };
    launch(&name, (nnz * l) as u64, &[
        i32v(nnz), i32v(k), Arg::Value(al), Arg::Value(be), Arg::Addr(dr.0), Arg::Addr(dc.0), Arg::Addr(av), i32v(ars),
        i32v(acs), Arg::Addr(bv), i32v(brs), i32v(bcs), Arg::Addr(o.c.vals), i32v(readc as i64),
    ])
}

entry! {
    fn cusparseSDDMM_bufferSize(h: cusparseHandle_t, opa: c_int, opb: c_int, _alpha: *const c_void,
                                a: cusparseDnMatDescr_t, b: cusparseDnMatDescr_t, _beta: *const c_void,
                                c: cusparseSpMatDescr_t, compute: c_int, _alg: c_int, size: *mut usize) {
        handle(h)?;
        operands(opa, opb, a, b, c, compute)?;
        if size.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *size = BUFFER;
        Ok(())
    }
    fn cusparseSDDMM_preprocess(h: cusparseHandle_t, opa: c_int, opb: c_int, _alpha: *const c_void,
                                a: cusparseDnMatDescr_t, b: cusparseDnMatDescr_t, _beta: *const c_void,
                                c: cusparseSpMatDescr_t, compute: c_int, _alg: c_int, _buffer: *mut c_void) {
        handle(h)?;
        operands(opa, opb, a, b, c, compute)?;
        Ok(())
    }
    fn cusparseSDDMM(h: cusparseHandle_t, opa: c_int, opb: c_int, alpha: *const c_void, a: cusparseDnMatDescr_t,
                     b: cusparseDnMatDescr_t, beta: *const c_void, c: cusparseSpMatDescr_t, compute: c_int,
                     _alg: c_int, _buffer: *mut c_void) {
        sddmm(h, opa, opb, alpha, a, b, beta, c, compute)
    }
}
