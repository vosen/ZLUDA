//! cuSPARSE's sparse vectors (Axpby, Gather, Scatter, SpVV), format conversions (Csr2cscEx2, SparseToDense,
//! DenseToSparse), descriptor getters and the legacy matrix descriptor, for s/d/c/z values (ported from the
//! dreamy-clarke line's sparse module onto our descriptors). Kernels: sparse/gen_extra.py.

use super::*;

const CUDA_C_32F: c_int = 4;
const CUDA_C_64F: c_int = 5;
const OP_C: c_int = 2;
const FORMAT_CSR: c_int = 1;
const FORMAT_CSC: c_int = 2;
const FORMAT_COO: c_int = 3;
/// the workspace the *_bufferSize calls ask for (the operations allocate their own)
const BUFFER: usize = 8;

fn launch_g(name: &str, grid: u32, block: u32, args: &[Arg]) -> R {
    if !crate::backend::use_agx() {
        return Err(fail("cuSPARSE needs ZLUDA_METAL_BACKEND=agx", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    if crate::cuda::current_sticky() != 0 {
        return Err(CUSPARSE_STATUS_EXECUTION_FAILED);
    }
    match crate::cuda::launch_result(kernel(name)?.launch_args([grid, 1, 1], [block, 1, 1], args, 0)) {
        0 => Ok(()),
        e => Err(fail(format!("{name}: launch failed ({e})"), CUSPARSE_STATUS_EXECUTION_FAILED)),
    }
}

fn n32(v: i64) -> Result<i32, cusparseStatus_t> {
    i32::try_from(v).map_err(|_| fail("dimension beyond 2^31", CUSPARSE_STATUS_NOT_SUPPORTED))
}

fn valid(addr: u64, bytes: u64) -> bool {
    agx::host_pointer(addr).is_some_and(|(_, n)| n >= bytes)
}

unsafe fn read_dev<T: Copy>(addr: u64) -> Result<T, cusparseStatus_t> {
    let (p, n) = agx::host_pointer(addr).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    if (n as usize) < std::mem::size_of::<T>() {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    Ok(std::ptr::read_unaligned(p as *const T))
}

unsafe fn write_dev(addr: u64, b: &[u8]) -> R {
    let (p, n) = agx::host_pointer(addr).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    if (n as usize) < b.len() {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
    Ok(())
}

fn ptr(a: u64) -> Arg<'static> {
    Arg::Addr(a)
}

// ------------------------------------------------------------------------------------------------- value types

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum VT {
    S,
    D,
    C,
    Z,
}

impl VT {
    fn of(t: c_int) -> Result<VT, cusparseStatus_t> {
        Ok(match t {
            CUDA_R_32F => VT::S,
            CUDA_R_64F => VT::D,
            CUDA_C_32F => VT::C,
            CUDA_C_64F => VT::Z,
            _ => return Err(fail(format!("cuSPARSE: value type {t}"), CUSPARSE_STATUS_NOT_SUPPORTED)),
        })
    }
    fn p(self) -> &'static str {
        match self {
            VT::S => "s",
            VT::D => "d",
            VT::C => "c",
            VT::Z => "z",
        }
    }
    fn size(self) -> u64 {
        match self {
            VT::S => 4,
            VT::D | VT::C => 8,
            VT::Z => 16,
        }
    }
    fn double(self) -> bool {
        matches!(self, VT::D | VT::Z)
    }
    fn complex(self) -> bool {
        matches!(self, VT::C | VT::Z)
    }
    /// a scalar's kernel arguments: (re[, im]) in the real type
    fn args(self, v: (f64, f64)) -> Vec<Arg<'static>> {
        let one = |x: f64| {
            Arg::Value(if self.double() { x.to_le_bytes().to_vec() } else { (x as f32).to_le_bytes().to_vec() })
        };
        if self.complex() {
            vec![one(v.0), one(v.1)]
        } else {
            vec![one(v.0)]
        }
    }
    /// reads a scalar at p (host or device memory)
    unsafe fn read(self, p: *const c_void, device: bool) -> Result<(f64, f64), cusparseStatus_t> {
        if p.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let rd = |off: usize, dbl: bool| -> Result<f64, cusparseStatus_t> {
            let a = (p as *const u8).add(off);
            Ok(match (device, dbl) {
                (true, true) => read_dev::<f64>(a as u64)?,
                (true, false) => read_dev::<f32>(a as u64)? as f64,
                (false, true) => std::ptr::read_unaligned(a as *const f64),
                (false, false) => std::ptr::read_unaligned(a as *const f32) as f64,
            })
        };
        let d = self.double();
        let w = if d { 8 } else { 4 };
        Ok((rd(0, d)?, if self.complex() { rd(w, d)? } else { 0.0 }))
    }
    unsafe fn write(self, p: *mut c_void, v: (f64, f64), device: bool) -> R {
        let mut b = vec![];
        if self.double() {
            b.extend(v.0.to_le_bytes());
            if self.complex() {
                b.extend(v.1.to_le_bytes());
            }
        } else {
            b.extend((v.0 as f32).to_le_bytes());
            if self.complex() {
                b.extend((v.1 as f32).to_le_bytes());
            }
        }
        if device {
            write_dev(p as u64, &b)
        } else {
            std::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len());
            Ok(())
        }
    }
}

fn it_of(t: c_int) -> Result<&'static str, cusparseStatus_t> {
    match t {
        INDEX_32I => Ok("i32"),
        INDEX_64I => Ok("i64"),
        _ => Err(fail(format!("cuSPARSE: index type {t}"), CUSPARSE_STATUS_NOT_SUPPORTED)),
    }
}

/// (row stride, column stride) of a dense matrix
fn dn_rc(m: &DnMat) -> Result<(i32, i32), cusparseStatus_t> {
    let ld = n32(m.ld)?;
    match m.order {
        ORDER_COL => Ok((1, ld)),
        ORDER_ROW => Ok((ld, 1)),
        _ => Err(CUSPARSE_STATUS_INVALID_VALUE),
    }
}

/// Y = beta Y on a strided matrix (beta = 0 writes zeros)
fn scale(vt: VT, rows: i32, cols: i32, rs: i32, cs: i32, beta: (f64, f64), y: u64) -> R {
    let mut args = vec![i32v(rows as i64), i32v(cols as i64), i32v(rs as i64), i32v(cs as i64)];
    args.extend(vt.args(beta));
    args.push(ptr(y));
    launch(&format!("scale_{}", vt.p()), rows as u64 * cols as u64, &args)
}

/// out[p] = a[p] + add for p < n (i32 or, with `wide`, i64 out)
fn shift_i32(n: i32, a: u64, add: i32, out: u64, wide: bool) -> R {
    if n == 0 {
        return Ok(());
    }
    if !valid(out, n as u64 * if wide { 8 } else { 4 }) {
        return Err(fail("output array is not device memory", CUSPARSE_STATUS_INVALID_VALUE));
    }
    if wide {
        launch("widen", n as u64, &[i32v(n as i64), ptr(a), i32v(add as i64), ptr(out)])
    } else {
        launch("toi32_i32", n as u64, &[i32v(n as i64), ptr(a), i32v(-add as i64), ptr(out)])
    }
}

/// Counting sort of the `nnz` entries of `nsrc` compressed rows (offsets `rp`, indices `ind` of type `it`, based at
/// `base`) by index into `nmajor` rows, each row's entries in source-row order: fills `optr` (nmajor + 1 offsets
/// from 0), `ominor` (source rows + obase) and, if copy, `ovals`. ptr[1 + key] counts the keys, the scan of the
/// first nmajor - 1 counts leaves ptr[1 + r] = the start of row r, and the fill's cursors there end at the start of
/// the next row: four launches, deterministic (integer atomics only, then each row sorted).
#[allow(clippy::too_many_arguments)]
unsafe fn sort_rows(nnz: i32, nmajor: i32, nsrc: i32, rp: u64, ind: u64, it: &str, base: i32, vals: u64, vt: VT,
                    copy: bool, optr: u64, ominor: u64, ovals: u64, obase: i32) -> R {
    if write_dev(optr, &vec![0u8; (nmajor as usize + 1) * 4]).is_err() {
        return Err(fail("offsets array is not device memory", CUSPARSE_STATUS_INVALID_VALUE));
    }
    if !valid(ominor, nnz as u64 * 4) || (copy && !valid(ovals, nnz as u64 * vt.size())) {
        return Err(fail("output array is not device memory", CUSPARSE_STATUS_INVALID_VALUE));
    }
    let cursor = optr + 4;
    let p = vt.p();
    let n = |v: i32| i32v(v as i64);
    launch(&format!("count_{it}"), nnz as u64, &[n(nnz), ptr(ind), n(base), ptr(cursor)])?;
    launch_g("scan", 1, 1024, &[n(nmajor - 1), ptr(cursor)])?;
    let steps = 32 - (nsrc as u32).leading_zeros();
    launch(&format!("tfill_{p}_{it}"), nnz as u64, &[
        n(nnz), n(nsrc), n(steps as i32), ptr(rp), ptr(ind), n(base), n(obase), ptr(vals), n(copy as i32),
        ptr(cursor), ptr(ominor), ptr(ovals),
    ])?;
    launch(&format!("sortseg_{p}"), nmajor as u64, &[n(nmajor), ptr(optr), ptr(ominor), ptr(ovals), n(copy as i32)])
}

// ------------------------------------------------------------------------------------------------- descriptors

pub struct SpVec {
    size: i64,
    nnz: i64,
    ind: u64,
    vals: u64,
    it: c_int,
    base: c_int,
    vt: c_int,
}
pub type cusparseSpVecDescr_t = *mut SpVec;

/// Legacy matrix descriptor (cusparseCreateMatDescr): type, fill mode, diagonal type, index base
pub struct MatDescr {
    ty: c_int,
    fill: c_int,
    diag: c_int,
    base: c_int,
}
pub type cusparseMatDescr_t = *mut MatDescr;

/// (matrix type, index base) of a legacy descriptor, for cusolverSp
pub(crate) unsafe fn legacy_descr(d: *const MatDescr) -> Option<(c_int, c_int)> {
    d.as_ref().map(|d| (d.ty, d.base))
}

unsafe fn d<'a, T>(p: *mut T) -> Result<&'a mut T, cusparseStatus_t> {
    p.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)
}

unsafe fn out<T>(p: *mut T, v: T) -> R {
    if p.is_null() {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    *p = v;
    Ok(())
}

fn format_code(f: Format) -> c_int {
    match f {
        Format::Csr => FORMAT_CSR,
        Format::Csc => FORMAT_CSC,
        Format::Coo => FORMAT_COO,
        Format::BlockedEll => 5,
        Format::Bsr => 6,
        Format::SlicedEll => 7,
    }
}

unsafe fn spvec_check(x: &SpVec, y: &DnVec) -> Result<(VT, &'static str), cusparseStatus_t> {
    let vt = VT::of(x.vt)?;
    if VT::of(y.vtype)? != vt || x.size != y.size {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    Ok((vt, it_of(x.it)?))
}

unsafe fn scalar_v(h: &Handle, p: *const c_void, vt: VT) -> Result<(f64, f64), cusparseStatus_t> {
    vt.read(p, h.pointer_mode == POINTER_MODE_DEVICE)
}

entry! {
    // legacy matrix descriptors
    fn cusparseCreateMatDescr(descr: *mut cusparseMatDescr_t) {
        out(descr, Box::into_raw(Box::new(MatDescr { ty: 0, fill: 0, diag: 0, base: 0 })))
    }
    fn cusparseDestroyMatDescr(descr: cusparseMatDescr_t) {
        if !descr.is_null() {
            drop(Box::from_raw(descr));
        }
        Ok(())
    }
    fn cusparseSetMatType(descr: cusparseMatDescr_t, ty: c_int) {
        if !(0..=3).contains(&ty) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        d(descr)?.ty = ty;
        Ok(())
    }
    fn cusparseSetMatFillMode(descr: cusparseMatDescr_t, fill: c_int) {
        if !matches!(fill, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        d(descr)?.fill = fill;
        Ok(())
    }
    fn cusparseSetMatDiagType(descr: cusparseMatDescr_t, diag: c_int) {
        if !matches!(diag, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        d(descr)?.diag = diag;
        Ok(())
    }
    fn cusparseSetMatIndexBase(descr: cusparseMatDescr_t, base: c_int) {
        if !matches!(base, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        d(descr)?.base = base;
        Ok(())
    }

    // sparse matrix getters
    fn cusparseSpMatGetFormat(desc: cusparseSpMatDescr_t, format: *mut c_int) {
        out(format, format_code(d(desc)?.format))
    }
    fn cusparseSpMatGetIndexBase(desc: cusparseSpMatDescr_t, base: *mut c_int) {
        out(base, d(desc)?.base)
    }
    fn cusparseSpMatSetAttribute(desc: cusparseSpMatDescr_t, attr: c_int, data: *mut c_void, size: usize) {
        let m = d(desc)?;
        if !matches!(attr, 0 | 1) || data.is_null() || size < 4 {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        m.attrs[attr as usize] = *(data as *const c_int);
        Ok(())
    }
    fn cusparseSpMatGetAttribute(desc: cusparseSpMatDescr_t, attr: c_int, data: *mut c_void, size: usize) {
        let m = d(desc)?;
        if !matches!(attr, 0 | 1) || data.is_null() || size < 4 {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *(data as *mut c_int) = m.attrs[attr as usize];
        Ok(())
    }
    fn cusparseCsrGet(desc: cusparseSpMatDescr_t, rows: *mut i64, cols: *mut i64, nnz: *mut i64,
                      offsets: *mut *mut c_void, colind: *mut *mut c_void, vals: *mut *mut c_void,
                      offsets_type: *mut c_int, colind_type: *mut c_int, base: *mut c_int, vt: *mut c_int) {
        let m = d(desc)?;
        out(rows, m.rows)?;
        out(cols, m.cols)?;
        out(nnz, m.nnz)?;
        out(offsets, m.p0 as *mut c_void)?;
        out(colind, m.p1 as *mut c_void)?;
        out(vals, m.vals as *mut c_void)?;
        out(offsets_type, m.p0_type)?;
        out(colind_type, m.p1_type)?;
        out(base, m.base)?;
        out(vt, m.vtype)
    }
    fn cusparseCooGet(desc: cusparseSpMatDescr_t, rows: *mut i64, cols: *mut i64, nnz: *mut i64,
                      rowind: *mut *mut c_void, colind: *mut *mut c_void, vals: *mut *mut c_void, it: *mut c_int,
                      base: *mut c_int, vt: *mut c_int) {
        let m = d(desc)?;
        out(rows, m.rows)?;
        out(cols, m.cols)?;
        out(nnz, m.nnz)?;
        out(rowind, m.p0 as *mut c_void)?;
        out(colind, m.p1 as *mut c_void)?;
        out(vals, m.vals as *mut c_void)?;
        out(it, m.p0_type)?;
        out(base, m.base)?;
        out(vt, m.vtype)
    }
    fn cusparseDnVecGet(desc: cusparseDnVecDescr_t, size: *mut i64, vals: *mut *mut c_void, vt: *mut c_int) {
        let v = d(desc)?;
        out(size, v.size)?;
        out(vals, v.values as *mut c_void)?;
        out(vt, v.vtype)
    }
    fn cusparseDnMatGet(desc: cusparseDnMatDescr_t, rows: *mut i64, cols: *mut i64, ld: *mut i64,
                        vals: *mut *mut c_void, vt: *mut c_int, order: *mut c_int) {
        let m = d(desc)?;
        out(rows, m.rows)?;
        out(cols, m.cols)?;
        out(ld, m.ld)?;
        out(vals, m.values as *mut c_void)?;
        out(vt, m.vtype)?;
        out(order, m.order)
    }

    // sparse vectors
    fn cusparseCreateSpVec(desc: *mut cusparseSpVecDescr_t, size: i64, nnz: i64, ind: *mut c_void, vals: *mut c_void,
                           it: c_int, base: c_int, vt: c_int) {
        if size < 0 || nnz < 0 || nnz > size || !matches!(base, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        out(desc, Box::into_raw(Box::new(SpVec { size, nnz, ind: ind as u64, vals: vals as u64, it, base, vt })))
    }
    fn cusparseCreateConstSpVec(desc: *mut cusparseSpVecDescr_t, size: i64, nnz: i64, ind: *const c_void,
                                vals: *const c_void, it: c_int, base: c_int, vt: c_int) {
        if size < 0 || nnz < 0 || nnz > size || !matches!(base, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        out(desc, Box::into_raw(Box::new(SpVec { size, nnz, ind: ind as u64, vals: vals as u64, it, base, vt })))
    }
    fn cusparseDestroySpVec(desc: cusparseSpVecDescr_t) {
        if !desc.is_null() {
            drop(Box::from_raw(desc));
        }
        Ok(())
    }
    fn cusparseSpVecGet(desc: cusparseSpVecDescr_t, size: *mut i64, nnz: *mut i64, ind: *mut *mut c_void,
                        vals: *mut *mut c_void, it: *mut c_int, base: *mut c_int, vt: *mut c_int) {
        let v = d(desc)?;
        out(size, v.size)?;
        out(nnz, v.nnz)?;
        out(ind, v.ind as *mut c_void)?;
        out(vals, v.vals as *mut c_void)?;
        out(it, v.it)?;
        out(base, v.base)?;
        out(vt, v.vt)
    }
    fn cusparseSpVecGetValues(desc: cusparseSpVecDescr_t, vals: *mut *mut c_void) {
        out(vals, d(desc)?.vals as *mut c_void)
    }
    fn cusparseSpVecSetValues(desc: cusparseSpVecDescr_t, vals: *mut c_void) {
        d(desc)?.vals = vals as u64;
        Ok(())
    }

    // sparse vector operations
    fn cusparseAxpby(h: cusparseHandle_t, alpha: *const c_void, x: cusparseSpVecDescr_t, beta: *const c_void,
                     y: cusparseDnVecDescr_t) {
        let hd = handle(h)?;
        let (x, y) = (d(x)?, d(y)?);
        let (vt, it) = spvec_check(x, y)?;
        let al = scalar_v(hd, alpha, vt)?;
        let be = scalar_v(hd, beta, vt)?;
        if y.size > 0 && be != (1.0, 0.0) {
            scale(vt, n32(y.size)?, 1, 1, 1, be, y.values)?;
        }
        if x.nnz > 0 {
            let mut args = vec![i32v(n32(x.nnz)? as i64), ptr(x.ind), i32v(x.base as i64)];
            args.extend(vt.args(al));
            args.extend([ptr(x.vals), ptr(y.values)]);
            launch(&format!("saxpy_{}_{it}", vt.p()), x.nnz as u64, &args)?;
        }
        Ok(())
    }
    fn cusparseGather(h: cusparseHandle_t, y: cusparseDnVecDescr_t, x: cusparseSpVecDescr_t) {
        handle(h)?;
        let (x, y) = (d(x)?, d(y)?);
        let (vt, it) = spvec_check(x, y)?;
        if x.nnz > 0 {
            launch(&format!("sgather_{}_{it}", vt.p()), x.nnz as u64, &[
                i32v(n32(x.nnz)? as i64), ptr(x.ind), i32v(x.base as i64), ptr(y.values), ptr(x.vals),
            ])?;
        }
        Ok(())
    }
    fn cusparseScatter(h: cusparseHandle_t, x: cusparseSpVecDescr_t, y: cusparseDnVecDescr_t) {
        handle(h)?;
        let (x, y) = (d(x)?, d(y)?);
        let (vt, it) = spvec_check(x, y)?;
        if x.nnz > 0 {
            launch(&format!("sscatter_{}_{it}", vt.p()), x.nnz as u64, &[
                i32v(n32(x.nnz)? as i64), ptr(x.ind), i32v(x.base as i64), ptr(x.vals), ptr(y.values),
            ])?;
        }
        Ok(())
    }
    fn cusparseSpVV_bufferSize(h: cusparseHandle_t, _op: c_int, x: cusparseSpVecDescr_t, y: cusparseDnVecDescr_t,
                               _result: *const c_void, _compute: c_int, size: *mut usize) {
        handle(h)?;
        d(x)?;
        d(y)?;
        out(size, BUFFER)
    }
    fn cusparseSpVV(h: cusparseHandle_t, op: c_int, x: cusparseSpVecDescr_t, y: cusparseDnVecDescr_t,
                    result: *mut c_void, compute: c_int, _buffer: *mut c_void) {
        let hd = handle(h)?;
        let (x, y) = (d(x)?, d(y)?);
        let (vt, it) = spvec_check(x, y)?;
        if VT::of(compute)? != vt {
            return Err(fail("SpVV: compute type differs from the value type", CUSPARSE_STATUS_NOT_SUPPORTED));
        }
        if !matches!(op, OP_N | OP_C) || result.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let mut sum = (0.0, 0.0);
        if x.nnz > 0 {
            // one partial sum per 256-thread block, added here in block order (deterministic)
            let g = (x.nnz as u64).div_ceil(256).clamp(1, 1 << 16) as u32;
            let part = Tmp::new(g as u64 * vt.size())?;
            launch_g(&format!("spvv_{}_{it}", vt.p()), g, 256, &[
                i32v(n32(x.nnz)? as i64), ptr(x.ind), i32v(x.base as i64), i32v((op == OP_C) as i64), ptr(x.vals),
                ptr(y.values), ptr(part.0),
            ])?;
            for b in 0..g as u64 {
                let v = vt.read((part.0 + b * vt.size()) as *const c_void, true)?;
                sum = (sum.0 + v.0, sum.1 + v.1);
            }
        }
        vt.write(result, sum, hd.pointer_mode == POINTER_MODE_DEVICE)
    }

    // conversions
    fn cusparseCsr2cscEx2_bufferSize(h: cusparseHandle_t, _m: c_int, _n: c_int, _nnz: c_int,
                                     _vals: *const c_void, _rowptr: *const c_int, _colind: *const c_int,
                                     _cscvals: *mut c_void, _colptr: *mut c_int, _rowind: *mut c_int, _vt: c_int,
                                     _action: c_int, _base: c_int, _alg: c_int, size: *mut usize) {
        handle(h)?;
        out(size, BUFFER)
    }
    fn cusparseCsr2cscEx2(h: cusparseHandle_t, m: c_int, n: c_int, nnz: c_int, vals: *const c_void,
                          rowptr: *const c_int, colind: *const c_int, cscvals: *mut c_void, colptr: *mut c_int,
                          rowind: *mut c_int, vt: c_int, action: c_int, base: c_int, _alg: c_int,
                          _buffer: *mut c_void) {
        handle(h)?;
        if m < 0 || n < 0 || nnz < 0 || !matches!(base, 0 | 1) || !matches!(action, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let vt = VT::of(vt)?;
        let copy = action == 1;
        if !valid(colptr as u64, (n as u64 + 1) * 4) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if nnz == 0 {
            return launch("set_i32", n as u64 + 1, &[i32v(n as i64 + 1), i32v(base as i64), ptr(colptr as u64)]);
        }
        if m == 0 || n == 0 {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        // the offsets are counted from 0: in place when the base is 0
        let cp = if base == 0 { None } else { Some(Tmp::new((n as u64 + 1) * 4)?) };
        let optr = cp.as_ref().map_or(colptr as u64, |t| t.0);
        sort_rows(nnz, n, m, rowptr as u64, colind as u64, "i32", base, vals as u64, vt, copy, optr, rowind as u64,
                  cscvals as u64, base)?;
        if let Some(cp) = cp {
            shift_i32(n + 1, cp.0, base, colptr as u64, false)?;
        }
        Ok(())
    }
    fn cusparseSparseToDense_bufferSize(h: cusparseHandle_t, a: cusparseSpMatDescr_t, b: cusparseDnMatDescr_t,
                                        _alg: c_int, size: *mut usize) {
        handle(h)?;
        d(a)?;
        d(b)?;
        out(size, BUFFER)
    }
    fn cusparseSparseToDense(h: cusparseHandle_t, a: cusparseSpMatDescr_t, b: cusparseDnMatDescr_t, _alg: c_int,
                             _buffer: *mut c_void) {
        handle(h)?;
        let (a, b) = (d(a)?, d(b)?);
        let vt = VT::of(a.vtype)?;
        if VT::of(b.vtype)? != vt || a.rows != b.rows || a.cols != b.cols {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if a.rows == 0 || a.cols == 0 {
            return Ok(());
        }
        let (rs, cs) = dn_rc(b)?;
        scale(vt, n32(a.rows)?, n32(a.cols)?, rs, cs, (0.0, 0.0), b.values)?;
        if a.format.blocked() {
            return super::blocked::to_dense(a, b.values, rs as i64, cs as i64);
        }
        if a.nnz == 0 {
            return Ok(());
        }
        let it = it_of(a.p0_type)?;
        if it_of(a.p1_type)? != it {
            return Err(fail("offsets and indices of different types", CUSPARSE_STATUS_NOT_SUPPORTED));
        }
        let (p, base) = (vt.p(), a.base as i64);
        match a.format {
            // CSC: the CSR of the transpose, written with the strides swapped
            Format::Csr | Format::Csc => {
                let (m, rs, cs) = if a.format == Format::Csr { (a.rows, rs, cs) } else { (a.cols, cs, rs) };
                launch(&format!("csr2dense_{p}_{it}"), m as u64, &[
                    i32v(n32(m)? as i64), ptr(a.p0), ptr(a.p1), ptr(a.vals), i32v(base), ptr(b.values),
                    i32v(rs as i64), i32v(cs as i64),
                ])
            }
            Format::Coo => launch(&format!("coo2dense_{p}_{it}"), a.nnz as u64, &[
                i32v(n32(a.nnz)? as i64), ptr(a.p0), ptr(a.p1), ptr(a.vals), i32v(base), ptr(b.values),
                i32v(rs as i64), i32v(cs as i64),
            ]),
            Format::Bsr | Format::BlockedEll | Format::SlicedEll => Err(CUSPARSE_STATUS_INTERNAL_ERROR),
        }
    }
    fn cusparseDenseToSparse_bufferSize(h: cusparseHandle_t, a: cusparseDnMatDescr_t, b: cusparseSpMatDescr_t,
                                        _alg: c_int, size: *mut usize) {
        handle(h)?;
        d(a)?;
        d(b)?;
        out(size, BUFFER)
    }
    fn cusparseDenseToSparse_analysis(h: cusparseHandle_t, a: cusparseDnMatDescr_t, b: cusparseSpMatDescr_t,
                                      _alg: c_int, _buffer: *mut c_void) {
        handle(h)?;
        let (a, b) = (d(a)?, d(b)?);
        let vt = VT::of(a.vtype)?;
        if VT::of(b.vtype)? != vt || a.rows != b.rows || a.cols != b.cols {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        // CSR, COO: the rows' counts and offsets (COO keeps only their total); CSC: the CSR of the transpose
        let (m, n, rs, cs) = dense_view(a, b.format)?;
        let counts = dense_offsets(vt, m, n, a.values, rs, cs)?;
        if b.format != Format::Coo {
            shift_i32(m + 1, counts.0, b.base, b.p0, it_of(b.p0_type)? == "i64")?;
        }
        b.nnz = read_dev::<i32>(counts.0 + m as u64 * 4)? as i64;
        Ok(())
    }
    fn cusparseDenseToSparse_convert(h: cusparseHandle_t, a: cusparseDnMatDescr_t, b: cusparseSpMatDescr_t,
                                     _alg: c_int, _buffer: *mut c_void) {
        handle(h)?;
        let (a, b) = (d(a)?, d(b)?);
        let vt = VT::of(a.vtype)?;
        let it = it_of(b.p0_type)?;
        if it_of(b.p1_type)? != it {
            return Err(CUSPARSE_STATUS_NOT_SUPPORTED);
        }
        let (m, n, rs, cs) = dense_view(a, b.format)?;
        if b.nnz > 0 && (!valid(b.p1, 1) || !valid(b.vals, 1) || (b.format == Format::Coo && !valid(b.p0, 1))) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let v = |x: i32| i32v(x as i64);
        if b.format == Format::Coo {
            // the rows' offsets again (from 0), then row and column indices in row order
            let counts = dense_offsets(vt, m, n, a.values, rs, cs)?;
            return launch(&format!("dense2coo_{}_{it}", vt.p()), m as u64, &[
                v(m), v(n), ptr(a.values), v(rs), v(cs), ptr(counts.0), v(b.base), ptr(b.p0), ptr(b.p1), ptr(b.vals),
            ]);
        }
        // CSR, and CSC as the CSR of the transpose (column offsets, row indices)
        launch(&format!("dense2csr_{}_{it}", vt.p()), m as u64, &[
            v(m), v(n), ptr(a.values), v(rs), v(cs), ptr(b.p0), v(b.base), ptr(b.p1), ptr(b.vals),
        ])
    }
}

/// DenseToSparse's view of the dense matrix: (rows, columns, row stride, column stride) of the matrix whose CSR is
/// written: the matrix itself for CSR / COO, its transpose for CSC
unsafe fn dense_view(a: &DnMat, f: Format) -> Result<(i32, i32, i32, i32), cusparseStatus_t> {
    if f.blocked() {
        return Err(fail("cuSPARSE DenseToSparse: blocked formats are not supported", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    let (m, n) = (n32(a.rows)?, n32(a.cols)?);
    let (rs, cs) = dn_rc(a)?;
    Ok(if f == Format::Csc { (n, m, cs, rs) } else { (m, n, rs, cs) })
}

/// The m + 1 offsets (from 0) of the rows' non-zeros of the m x n dense view: counts, then their scan
unsafe fn dense_offsets(vt: VT, m: i32, n: i32, values: u64, rs: i32, cs: i32) -> Result<Tmp, cusparseStatus_t> {
    let counts = Tmp::new((m as u64 + 1) * 4)?;
    let v = |x: i32| i32v(x as i64);
    launch(&format!("dense_count_{}", vt.p()), m as u64, &[v(m), v(n), ptr(values), v(rs), v(cs), ptr(counts.0)])?;
    launch_g("scan", 1, 1024, &[v(m), ptr(counts.0)])?;
    Ok(counts)
}

/// complex SpMV / SpMM: C = alpha op(A) op(B) + beta C on op(A)'s CSR view (SpMV: B and C one column)
#[allow(clippy::too_many_arguments)]
unsafe fn complex_mm(h: &Handle, opa: c_int, opb: c_int, alpha: *const c_void, a: &SpMat, beta: *const c_void,
                     vt: VT, b: (i64, i64, u64, i64, i64), c: (i64, i64, u64, i64, i64)) -> R {
    let v = view_any(a, opa)?;
    let (bk, bn, bv, brs, bcs) = b;
    let (cm, cn, cv, crs, ccs) = c;
    if bk != v.cols || cm != v.rows || cn != bn {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar_v(h, alpha, vt)?, scalar_v(h, beta, vt)?);
    if v.rows == 0 || cn == 0 {
        return Ok(());
    }
    let mut args = vec![i32v(v.rows), i32v(cn)];
    args.extend(vt.args(al));
    args.extend(vt.args(be));
    args.extend([
        ptr(v.rowptr), ptr(v.colind), ptr(a.vals), ptr(v.perm), i32v(v.usep as i64), i32v(v.base),
        i32v((opa == OP_C) as i64), i32v((opb == OP_C) as i64), ptr(bv), i32v(brs), i32v(bcs), ptr(cv), i32v(crs),
        i32v(ccs),
    ]);
    launch(&format!("{}csrmm", vt.p()), (v.rows * cn) as u64, &args)
}

pub(super) unsafe fn complex_spmv(h: &Handle, op: c_int, alpha: *const c_void, a: &SpMat, x: &DnVec,
                                  beta: *const c_void, y: &DnVec, compute: c_int) -> R {
    let vt = VT::of(a.vtype)?;
    if x.vtype != a.vtype || y.vtype != a.vtype || compute != a.vtype {
        return Err(fail("cuSPARSE SpMV: mixed data types are not supported", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    complex_mm(h, op, OP_N, alpha, a, beta, vt, (x.size, 1, x.values, 1, 0), (y.size, 1, y.values, 1, 0))
}

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn complex_spmm(h: &Handle, opa: c_int, opb: c_int, alpha: *const c_void, a: &SpMat, b: &DnMat,
                                  beta: *const c_void, c: &DnMat, compute: c_int) -> R {
    let vt = VT::of(a.vtype)?;
    if b.vtype != a.vtype || c.vtype != a.vtype || compute != a.vtype {
        return Err(fail("cuSPARSE SpMM: mixed data types are not supported", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    let (bk, bn, brs, bcs) = dn_strides(b, opb);
    let (cm, cn, crs, ccs) = dn_strides(c, OP_N);
    complex_mm(h, opa, opb, alpha, a, beta, vt, (bk, bn, b.values, brs, bcs), (cm, cn, c.values, crs, ccs))
}

mod legacy;
