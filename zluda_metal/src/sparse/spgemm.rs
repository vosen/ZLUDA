//! cuSPARSE's SpGEMM: C = alpha op(A) op(B) + beta C, f32 and f64, A and B in any format, index width and op
//! (through their CSR views), C CSR. The symbolic phase is on the host (whose memory the device's is): C's rows as
//! the sorted union of the columns of op(A)'s row times op(B) and, with beta nonzero, of C's own entries at the
//! time of compute. The numeric phase is the kernel {p}spgemm (sparse/gen_kernels.py), a thread per row of C, in a
//! fixed order (deterministic). cusparseSpGEMM_compute leaves C's nnz in its descriptor (SpMatGetSize) and the
//! result in the SpGEMM descriptor; cusparseSpGEMM_copy writes it into C's arrays with C's index types and base.
//! SpGEMMreuse keeps the symbolic phase: _nnz runs it (C's structure is op(A) op(B)'s), _copy writes C's structure,
//! and each _compute launches the same kernel on the current values (beta C from C's own values, entry for entry).

use super::*;

pub struct SpGEMM {
    products: i64,
    result: Option<Product>,
    reuse: Option<Reuse>,
}

/// SpGEMMreuse's plan (cusparseSpGEMMreuse_nnz): C's structure and its entries' products on the device, for any
/// number of computes with new values of A and B (and C)
struct Reuse {
    crp: Vec<i32>,
    cci: Vec<i32>,
    pptr: Tmp,
    pa: Tmp,
    pb: Tmp,
    ident: Tmp,
}
pub type cusparseSpGEMMDescr_t = *mut SpGEMM;

struct Product {
    rowptr: Vec<i32>,
    colind: Vec<i32>,
    vals: Tmp,
    e: u64,
}

/// the workspace the size queries ask for (the operations allocate their own)
const BUFFER: usize = 8;

/// A view's structure on the host, base 0, with each entry's index into the values array
unsafe fn host_csr(v: &View, nnz: i64) -> Result<(Vec<i32>, Vec<i32>, Vec<i32>), cusparseStatus_t> {
    let b = v.base;
    let rp: Vec<i32> = read_idx(v.rowptr, v.rows + 1, INDEX_32I)?.into_iter().map(|x| (x - b) as i32).collect();
    if rp[0] != 0 || rp.windows(2).any(|w| w[1] < w[0]) || *rp.last().unwrap() as i64 > nnz {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let n = *rp.last().unwrap() as i64;
    let ci: Vec<i32> = read_idx(v.colind, n, INDEX_32I)?.into_iter().map(|x| (x - b) as i32).collect();
    if ci.iter().any(|&c| c < 0 || c as i64 >= v.cols) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let vi = if v.usep { read_idx(v.perm, n, INDEX_32I)?.into_iter().map(|x| x as i32).collect() } else { (0..n as i32).collect() };
    Ok((rp, ci, vi))
}

unsafe fn write_idx(addr: u64, v: &[i32], base: i32, ty: c_int) -> R {
    if v.is_empty() {
        return Ok(());
    }
    let w = if ty == INDEX_64I { 8 } else { 4 };
    let (p, n) = agx::host_pointer(addr).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    if n < (v.len() * w) as u64 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    for (k, &x) in v.iter().enumerate() {
        if w == 8 {
            std::ptr::write_unaligned((p as *mut i64).add(k), (x + base) as i64);
        } else {
            std::ptr::write_unaligned((p as *mut i32).add(k), x + base);
        }
    }
    Ok(())
}

struct Operands<'a> {
    a: &'a SpMat,
    b: &'a SpMat,
    c: &'a mut SpMat,
    p: &'static str,
    e: u64,
}

unsafe fn operands<'a>(a: cusparseSpMatDescr_t, b: cusparseSpMatDescr_t, c: cusparseSpMatDescr_t, compute: c_int)
    -> Result<Operands<'a>, cusparseStatus_t> {
    let (a, b) = (a.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?, b.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?);
    let c = c.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let (p, e) = elem(a.vtype)?;
    if b.vtype != a.vtype || c.vtype != a.vtype || compute != a.vtype {
        return Err(fail("cuSPARSE SpGEMM: mixed data types are not supported", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    if c.format != Format::Csr {
        return Err(fail("cuSPARSE SpGEMM: C must be CSR", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    Ok(Operands { a, b, c, p, e })
}

/// op(A) and op(B)'s shapes against C's
fn shapes(o: &Operands, opa: c_int, opb: c_int) -> R {
    if !(0..=2).contains(&opa) || !(0..=2).contains(&opb) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (m, k) = if opa == OP_N { (o.a.rows, o.a.cols) } else { (o.a.cols, o.a.rows) };
    let (k2, n) = if opb == OP_N { (o.b.rows, o.b.cols) } else { (o.b.cols, o.b.rows) };
    if k != k2 || m != o.c.rows || n != o.c.cols {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    if [o.a.nnz, o.b.nnz, m, n, k].iter().any(|&x| x > i32::MAX as i64) {
        return Err(fail("cuSPARSE SpGEMM: dimension beyond 2^31", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    Ok(())
}

/// The products op(A) op(B) takes: the sum over A's entries (i, k) of B's row k's length
unsafe fn products(o: &Operands, opa: c_int, opb: c_int) -> Result<i64, cusparseStatus_t> {
    let va = view(o.a, opa)?;
    let vb = view(o.b, opb)?;
    let (_, aci, _) = host_csr(&va, o.a.nnz)?;
    let brp = read_idx(vb.rowptr, vb.rows + 1, INDEX_32I)?;
    Ok(aci.iter().map(|&k| brp[k as usize + 1] - brp[k as usize]).sum())
}

/// The symbolic phase: C's rows (columns sorted) and each entry's products (A's and B's value indices, in A's row
/// order) and C's own value index (-1: none), from op(A) and op(B)'s host CSR and, with `old`, C's own entries
#[allow(clippy::type_complexity)]
fn symbolic(m: i64, n: i64, a: &(Vec<i32>, Vec<i32>, Vec<i32>), b: &(Vec<i32>, Vec<i32>, Vec<i32>),
            old: &Option<(Vec<i32>, Vec<i32>, Vec<i32>)>) -> Result<Sym, cusparseStatus_t> {
    let (arp, aci, avi) = a;
    let (brp, bci, bvi) = b;
    // the symbolic phase: each row's columns, sorted, and each entry's products (A's and B's value indices, in A's
    // row order) and C's own value index
    let nu = n as usize;
    let mut pos = vec![-1i32; nu];
    let mut cnt = vec![0i32; nu];
    let mut crp = Vec::with_capacity(m as usize + 1);
    let mut cci: Vec<i32> = Vec::new();
    let mut pptr: Vec<i32> = vec![0];
    let (mut pa, mut pb): (Vec<i32>, Vec<i32>) = (Vec::new(), Vec::new());
    let mut oidx: Vec<i32> = Vec::new();
    crp.push(0i32);
    for i in 0..m as usize {
        let s = cci.len();
        // the columns and their product counts
        for ka in arp[i] as usize..arp[i + 1] as usize {
            let k = aci[ka] as usize;
            for kb in brp[k] as usize..brp[k + 1] as usize {
                let j = bci[kb] as usize;
                if cnt[j] == 0 {
                    cci.push(j as i32);
                }
                cnt[j] += 1;
            }
        }
        if let Some((orp, oci, _)) = &old {
            for ko in orp[i] as usize..orp[i + 1] as usize {
                let j = oci[ko] as usize;
                if cnt[j] == 0 && pos[j] != -2 {
                    cci.push(j as i32);
                }
                pos[j] = -2; // has an entry of C
            }
        }
        cci[s..].sort_unstable();
        if cci.len() > i32::MAX as usize || pa.len() > i32::MAX as usize {
            return Err(fail("cuSPARSE SpGEMM: C or its products beyond 2^31", CUSPARSE_STATUS_NOT_SUPPORTED));
        }
        // each entry's product range, then the products in order
        let p0 = pa.len();
        let mut at = p0 as i32;
        let mut next = Vec::with_capacity(cci.len() - s);
        for &j in &cci[s..] {
            next.push(at);
            at += cnt[j as usize];
            pptr.push(at);
            oidx.push(-1);
        }
        for (q, &j) in cci[s..].iter().enumerate() {
            pos[j as usize] = q as i32;
        }
        pa.resize(at as usize, 0);
        pb.resize(at as usize, 0);
        for ka in arp[i] as usize..arp[i + 1] as usize {
            let k = aci[ka] as usize;
            for kb in brp[k] as usize..brp[k + 1] as usize {
                let q = pos[bci[kb] as usize] as usize;
                let d = next[q] as usize;
                next[q] += 1;
                pa[d] = avi[ka];
                pb[d] = bvi[kb];
            }
        }
        if let Some((orp, oci, ovi)) = &old {
            for ko in orp[i] as usize..orp[i + 1] as usize {
                oidx[s + pos[oci[ko] as usize] as usize] = ovi[ko];
            }
        }
        for &j in &cci[s..] {
            cnt[j as usize] = 0;
            pos[j as usize] = -1;
        }
        crp.push(cci.len() as i32);
    }
    Ok(Sym { crp, cci, pptr, pa, pb, oidx })
}

struct Sym {
    crp: Vec<i32>,
    cci: Vec<i32>,
    pptr: Vec<i32>,
    pa: Vec<i32>,
    pb: Vec<i32>,
    oidx: Vec<i32>,
}

unsafe fn compute(h: &Handle, o: &mut Operands, opa: c_int, opb: c_int, alpha: *const c_void, beta: *const c_void)
    -> Result<Product, cusparseStatus_t> {
    let (al, be) = (scalar(h, alpha, o.e)?, scalar(h, beta, o.e)?);
    let va = view(o.a, opa)?;
    let vb = view(o.b, opb)?;
    let (m, n) = (va.rows, vb.cols);
    let (arp, aci, avi) = host_csr(&va, o.a.nnz)?;
    let (brp, bci, bvi) = host_csr(&vb, o.b.nnz)?;
    // C's own entries count with beta nonzero (its arrays as they are now)
    let beta_nonzero = if o.e == 4 {
        f32::from_le_bytes(be[..4].try_into().unwrap()) != 0.0
    } else {
        f64::from_le_bytes(be[..8].try_into().unwrap()) != 0.0
    };
    let old = if beta_nonzero && o.c.nnz > 0 && o.c.p0 != 0 {
        let vc = view(o.c, OP_N)?;
        Some(host_csr(&vc, o.c.nnz)?)
    } else {
        None
    };
    let Sym { crp, cci, pptr, pa, pb, oidx } = symbolic(m, n, &(arp, aci, avi), &(brp, bci, bvi), &old)?;
    let nnz = cci.len() as i64;
    let cv = Tmp::new(nnz as u64 * o.e)?;
    if nnz > 0 {
        let (d_pptr, d_pa, d_pb, d_oidx) = (Tmp::from_i32(&pptr)?, Tmp::from_i32(&pa)?, Tmp::from_i32(&pb)?, Tmp::from_i32(&oidx)?);
        let ov = if old.is_some() { o.c.vals } else { d_oidx.0 };
        launch(&format!("{}spgemm", o.p), nnz as u64, &[
            i32v(nnz), Arg::Value(al), Arg::Value(be), Arg::Addr(d_pptr.0), Arg::Addr(d_pa.0), Arg::Addr(d_pb.0),
            Arg::Addr(if o.a.nnz > 0 { o.a.vals } else { d_pa.0 }), Arg::Addr(if o.b.nnz > 0 { o.b.vals } else { d_pb.0 }),
            Arg::Addr(d_oidx.0), Arg::Addr(ov), i32v(old.is_some() as i64), Arg::Addr(cv.0),
        ])?;
    }
    Ok(Product { rowptr: crp, colind: cci, vals: cv, e: o.e })
}

unsafe fn desc<'a>(d: cusparseSpGEMMDescr_t) -> Result<&'a mut SpGEMM, cusparseStatus_t> {
    d.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)
}

entry! {
    fn cusparseSpGEMM_createDescr(d: *mut cusparseSpGEMMDescr_t) {
        if d.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *d = Box::into_raw(Box::new(SpGEMM { products: 0, result: None, reuse: None }));
        Ok(())
    }
    fn cusparseSpGEMM_destroyDescr(d: cusparseSpGEMMDescr_t) {
        if !d.is_null() {
            drop(Box::from_raw(d));
        }
        Ok(())
    }
    fn cusparseSpGEMM_workEstimation(h: cusparseHandle_t, opa: c_int, opb: c_int, _alpha: *const c_void,
                                     a: cusparseSpMatDescr_t, b: cusparseSpMatDescr_t, _beta: *const c_void,
                                     c: cusparseSpMatDescr_t, compute: c_int, _alg: c_int, d: cusparseSpGEMMDescr_t,
                                     size: *mut usize, buffer: *mut c_void) {
        handle(h)?;
        let d = desc(d)?;
        let o = operands(a, b, c, compute)?;
        shapes(&o, opa, opb)?;
        if size.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if buffer.is_null() {
            *size = BUFFER;
            return Ok(());
        }
        d.products = products(&o, opa, opb)?;
        Ok(())
    }
    fn cusparseSpGEMM_getNumProducts(d: cusparseSpGEMMDescr_t, num: *mut i64) {
        if num.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *num = desc(d)?.products;
        Ok(())
    }
    fn cusparseSpGEMM_estimateMemory(h: cusparseHandle_t, opa: c_int, opb: c_int, _alpha: *const c_void,
                                     a: cusparseSpMatDescr_t, b: cusparseSpMatDescr_t, _beta: *const c_void,
                                     c: cusparseSpMatDescr_t, compute: c_int, _alg: c_int, d: cusparseSpGEMMDescr_t,
                                     _chunk: f32, size3: *mut usize, _buffer3: *mut c_void, size2: *mut usize) {
        handle(h)?;
        desc(d)?;
        let o = operands(a, b, c, compute)?;
        shapes(&o, opa, opb)?;
        if size3.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *size3 = BUFFER;
        if !size2.is_null() {
            *size2 = BUFFER;
        }
        Ok(())
    }
    fn cusparseSpGEMM_compute(h: cusparseHandle_t, opa: c_int, opb: c_int, alpha: *const c_void,
                              a: cusparseSpMatDescr_t, b: cusparseSpMatDescr_t, beta: *const c_void,
                              c: cusparseSpMatDescr_t, compute_type: c_int, _alg: c_int, d: cusparseSpGEMMDescr_t,
                              size: *mut usize, buffer: *mut c_void) {
        let h = handle(h)?;
        let d = desc(d)?;
        let mut o = operands(a, b, c, compute_type)?;
        shapes(&o, opa, opb)?;
        if size.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if buffer.is_null() {
            *size = BUFFER;
            return Ok(());
        }
        let r = compute(h, &mut o, opa, opb, alpha, beta)?;
        o.c.nnz = r.colind.len() as i64;
        d.result = Some(r);
        Ok(())
    }
    fn cusparseSpGEMM_copy(h: cusparseHandle_t, opa: c_int, opb: c_int, _alpha: *const c_void,
                           a: cusparseSpMatDescr_t, b: cusparseSpMatDescr_t, _beta: *const c_void,
                           c: cusparseSpMatDescr_t, compute_type: c_int, _alg: c_int, d: cusparseSpGEMMDescr_t) {
        handle(h)?;
        let d = desc(d)?;
        let o = operands(a, b, c, compute_type)?;
        shapes(&o, opa, opb)?;
        let r = d.result.as_ref().ok_or_else(|| fail("cuSPARSE SpGEMM: copy before compute", CUSPARSE_STATUS_INVALID_VALUE))?;
        let c = o.c;
        if c.nnz != r.colind.len() as i64 || r.e != o.e {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        write_idx(c.p0, &r.rowptr, c.base, c.p0_type)?;
        write_idx(c.p1, &r.colind, c.base, c.p1_type)?;
        let bytes = r.colind.len() * r.e as usize;
        if bytes > 0 {
            let (src, _) = agx::host_pointer(r.vals.0).ok_or(CUSPARSE_STATUS_INTERNAL_ERROR)?;
            let (dst, n) = agx::host_pointer(c.vals).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
            if (n as usize) < bytes {
                return Err(CUSPARSE_STATUS_INVALID_VALUE);
            }
            std::ptr::copy_nonoverlapping(src, dst, bytes);
        }
        Ok(())
    }
    fn cusparseSpGEMMreuse_workEstimation(h: cusparseHandle_t, opa: c_int, opb: c_int, a: cusparseSpMatDescr_t,
                                          b: cusparseSpMatDescr_t, c: cusparseSpMatDescr_t, _alg: c_int,
                                          d: cusparseSpGEMMDescr_t, size1: *mut usize, buffer1: *mut c_void) {
        handle(h)?;
        let d = desc(d)?;
        let o = operands(a, b, c, a.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?.vtype)?;
        shapes(&o, opa, opb)?;
        if size1.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if buffer1.is_null() {
            *size1 = BUFFER;
            return Ok(());
        }
        d.products = products(&o, opa, opb)?;
        Ok(())
    }
    fn cusparseSpGEMMreuse_nnz(h: cusparseHandle_t, opa: c_int, opb: c_int, a: cusparseSpMatDescr_t,
                               b: cusparseSpMatDescr_t, c: cusparseSpMatDescr_t, _alg: c_int, d: cusparseSpGEMMDescr_t,
                               size2: *mut usize, buffer2: *mut c_void, size3: *mut usize, buffer3: *mut c_void,
                               size4: *mut usize, buffer4: *mut c_void) {
        handle(h)?;
        let d = desc(d)?;
        let o = operands(a, b, c, a.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?.vtype)?;
        shapes(&o, opa, opb)?;
        if size2.is_null() || size3.is_null() || size4.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if buffer2.is_null() || buffer3.is_null() || buffer4.is_null() {
            *size2 = BUFFER;
            *size3 = BUFFER;
            *size4 = BUFFER;
            return Ok(());
        }
        let va = view(o.a, opa)?;
        let vb = view(o.b, opb)?;
        let sym = symbolic(va.rows, vb.cols, &host_csr(&va, o.a.nnz)?, &host_csr(&vb, o.b.nnz)?, &None)?;
        let nnz = sym.cci.len();
        let ident: Vec<i32> = (0..nnz as i32).collect();
        d.reuse = Some(Reuse { pptr: Tmp::from_i32(&sym.pptr)?, pa: Tmp::from_i32(&sym.pa)?, pb: Tmp::from_i32(&sym.pb)?,
                               ident: Tmp::from_i32(&ident)?, crp: sym.crp, cci: sym.cci });
        o.c.nnz = nnz as i64;
        Ok(())
    }
    fn cusparseSpGEMMreuse_copy(h: cusparseHandle_t, opa: c_int, opb: c_int, a: cusparseSpMatDescr_t,
                                b: cusparseSpMatDescr_t, c: cusparseSpMatDescr_t, _alg: c_int, d: cusparseSpGEMMDescr_t,
                                size5: *mut usize, buffer5: *mut c_void) {
        handle(h)?;
        let d = desc(d)?;
        let o = operands(a, b, c, a.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?.vtype)?;
        shapes(&o, opa, opb)?;
        if size5.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if buffer5.is_null() {
            *size5 = BUFFER;
            return Ok(());
        }
        let r = d.reuse.as_ref().ok_or_else(|| fail("cuSPARSE SpGEMMreuse: copy before nnz", CUSPARSE_STATUS_INVALID_VALUE))?;
        let c = o.c;
        if c.nnz != r.cci.len() as i64 {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        write_idx(c.p0, &r.crp, c.base, c.p0_type)?;
        write_idx(c.p1, &r.cci, c.base, c.p1_type)
    }
    fn cusparseSpGEMMreuse_compute(h: cusparseHandle_t, opa: c_int, opb: c_int, alpha: *const c_void,
                                   a: cusparseSpMatDescr_t, b: cusparseSpMatDescr_t, beta: *const c_void,
                                   c: cusparseSpMatDescr_t, compute_type: c_int, _alg: c_int, d: cusparseSpGEMMDescr_t) {
        let h = handle(h)?;
        let d = desc(d)?;
        let o = operands(a, b, c, compute_type)?;
        shapes(&o, opa, opb)?;
        let r = d.reuse.as_ref().ok_or_else(|| fail("cuSPARSE SpGEMMreuse: compute before nnz", CUSPARSE_STATUS_INVALID_VALUE))?;
        let nnz = r.cci.len() as i64;
        if o.c.nnz != nnz {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if nnz == 0 {
            return Ok(());
        }
        if !agx::host_pointer(o.c.vals).is_some_and(|(_, n)| n >= nnz as u64 * o.e) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let (al, be) = (scalar(h, alpha, o.e)?, scalar(h, beta, o.e)?);
        let beta_nonzero = be.iter().any(|&x| x != 0)
            && !(o.e == 4 && f32::from_le_bytes(be[..4].try_into().unwrap()) == 0.0)
            && !(o.e == 8 && f64::from_le_bytes(be[..8].try_into().unwrap()) == 0.0);
        // C's entry q from its own value q (each thread reads its entry before writing it)
        launch(&format!("{}spgemm", o.p), nnz as u64, &[
            i32v(nnz), Arg::Value(al), Arg::Value(be), Arg::Addr(r.pptr.0), Arg::Addr(r.pa.0), Arg::Addr(r.pb.0),
            Arg::Addr(if o.a.nnz > 0 { o.a.vals } else { r.pa.0 }), Arg::Addr(if o.b.nnz > 0 { o.b.vals } else { r.pb.0 }),
            Arg::Addr(r.ident.0), Arg::Addr(o.c.vals), i32v(beta_nonzero as i64), Arg::Addr(o.c.vals),
        ])
    }
}
