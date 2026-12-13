//! cuSPARSE on the AGX backend (ZLUDA_METAL_BACKEND=agx): the cusparse* entry points of libcusparse, exported from
//! this library (a `libcusparse.so.12` link to libzluda_metal.so serves applications linked with cuSPARSE). Written
//! from the documented cuSPARSE API (every declaration here is our own).
//!
//! The generic API: CSR, CSC and COO matrix descriptors (32- or 64-bit indices, 0- or 1-based), dense vectors and
//! matrices (column- or row-major), sparse vectors; SpMV, SpMM, SpVV, Axpby, Gather, Scatter, SparseToDense,
//! DenseToSparse (to CSR); the conversions Xcoo2csr, Xcsr2coo, Csr2cscEx2; legacy matrix descriptors. Values are
//! f32, f64, complex f32 and complex f64, with the compute type equal to the value type.
//!
//! The device code is MLIR (sparse/gen_kernels.py). Products run on CSR with op(A) = A: CSC is used as the CSR of
//! A^T, and other combinations (a transposed CSR, a CSC without transpose, COO) are converted first by a counting
//! sort on the device (32-bit atomic counts, a prefix sum, placement, each row sorted by column), so results are
//! deterministic. Calls are synchronous; the stream of a handle is recorded only.
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::agx::Arg;
use crate::mlirlib::{f32a, f64a, grid1, i32a, ptr, read, trace, valid, write_slice, DevLib, Fault, Tmp};
use std::os::raw::{c_char, c_int, c_void};

pub type cusparseStatus_t = c_int;
pub const CUSPARSE_STATUS_SUCCESS: cusparseStatus_t = 0;
pub const CUSPARSE_STATUS_NOT_INITIALIZED: cusparseStatus_t = 1;
pub const CUSPARSE_STATUS_ALLOC_FAILED: cusparseStatus_t = 2;
pub const CUSPARSE_STATUS_INVALID_VALUE: cusparseStatus_t = 3;
pub const CUSPARSE_STATUS_EXECUTION_FAILED: cusparseStatus_t = 6;
pub const CUSPARSE_STATUS_INTERNAL_ERROR: cusparseStatus_t = 7;
pub const CUSPARSE_STATUS_NOT_SUPPORTED: cusparseStatus_t = 10;

// cudaDataType
const CUDA_R_32F: c_int = 0;
const CUDA_R_64F: c_int = 1;
const CUDA_C_32F: c_int = 4;
const CUDA_C_64F: c_int = 5;
// cusparseIndexType_t
const INDEX_32I: c_int = 2;
const INDEX_64I: c_int = 3;
// cusparseFormat_t
const FORMAT_CSR: c_int = 1;
const FORMAT_CSC: c_int = 2;
const FORMAT_COO: c_int = 3;
// cusparseOperation_t
const OP_N: c_int = 0;
const OP_T: c_int = 1;
const OP_C: c_int = 2;
// cusparseOrder_t
const ORDER_COL: c_int = 1;
const ORDER_ROW: c_int = 2;
const POINTER_MODE_DEVICE: c_int = 1;

static LIB: DevLib = DevLib::new("cuSPARSE", include_bytes!(concat!(env!("OUT_DIR"), "/zluda_sparse.agx.o")));

type R<T = ()> = Result<T, cusparseStatus_t>;

fn fail(msg: impl std::fmt::Display, st: cusparseStatus_t) -> cusparseStatus_t {
    trace("sparse", msg);
    st
}

fn launch_g(name: &str, grid: u32, block: u32, args: &[Arg]) -> R {
    match LIB.launch(name, [grid, 1, 1], [block, 1, 1], args) {
        Ok(()) => Ok(()),
        Err(Fault::Sticky) => Err(CUSPARSE_STATUS_EXECUTION_FAILED),
        Err(Fault::Launch(e)) => Err(fail(e, CUSPARSE_STATUS_EXECUTION_FAILED)),
    }
}

fn launch(name: &str, n: u64, args: &[Arg]) -> R {
    launch_g(name, grid1(n, 256), 256, args)
}

fn tmp(bytes: u64) -> R<Tmp> {
    Tmp::new(bytes).map_err(|e| fail(e, CUSPARSE_STATUS_ALLOC_FAILED))
}

/// out[0..n) = v (i32)
fn set_i32(n: i32, v: i32, out: u64) -> R {
    launch("set_i32", n as u64, &[i32a(n), i32a(v), ptr(out)])
}

/// out[p] = a[p] + add for p < n (i32 or, with `wide`, i64 out); a copy of n words when add = 0
fn shift_i32(n: i32, a: u64, add: i32, out: u64, wide: bool) -> R {
    if n == 0 {
        return Ok(());
    }
    if !valid(out, n as u64 * if wide { 8 } else { 4 }) {
        return Err(fail("output array is not device memory", CUSPARSE_STATUS_INVALID_VALUE));
    }
    if wide {
        launch("widen", n as u64, &[i32a(n), ptr(a), i32a(add), ptr(out)])
    } else {
        launch("toi32_i32", n as u64, &[i32a(n), ptr(a), i32a(-add), ptr(out)])
    }
}

fn n32(v: i64) -> R<i32> {
    i32::try_from(v).map_err(|_| fail("dimension beyond 2^31", CUSPARSE_STATUS_NOT_SUPPORTED))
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
    fn of(t: c_int) -> R<VT> {
        Ok(match t {
            CUDA_R_32F => VT::S,
            CUDA_R_64F => VT::D,
            CUDA_C_32F => VT::C,
            CUDA_C_64F => VT::Z,
            _ => return Err(fail(format!("value type {t}"), CUSPARSE_STATUS_NOT_SUPPORTED)),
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
        let one = |x: f64| if self.double() { f64a(x) } else { f32a(x as f32) };
        if self.complex() {
            vec![one(v.0), one(v.1)]
        } else {
            vec![one(v.0)]
        }
    }
    /// reads a scalar at p (host or device memory)
    unsafe fn read(self, p: *const c_void, device: bool) -> R<(f64, f64)> {
        if p.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let rd = |off: usize, dbl: bool| -> R<f64> {
            let a = (p as *const u8).add(off);
            Ok(if device {
                if dbl {
                    read::<f64>(a as u64).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?
                } else {
                    read::<f32>(a as u64).ok_or(CUSPARSE_STATUS_INVALID_VALUE)? as f64
                }
            } else if dbl {
                std::ptr::read_unaligned(a as *const f64)
            } else {
                std::ptr::read_unaligned(a as *const f32) as f64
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
            write_slice(p as u64, &b).ok_or(CUSPARSE_STATUS_INVALID_VALUE)
        } else {
            std::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len());
            Ok(())
        }
    }
}

fn it_of(t: c_int) -> R<&'static str> {
    match t {
        INDEX_32I => Ok("i32"),
        INDEX_64I => Ok("i64"),
        _ => Err(fail(format!("index type {t}"), CUSPARSE_STATUS_NOT_SUPPORTED)),
    }
}

// ------------------------------------------------------------------------------------------------- descriptors

pub struct Handle {
    stream: *mut c_void,
    pointer_mode: c_int,
}
pub type cusparseHandle_t = *mut Handle;

pub struct SpMat {
    format: c_int,
    rows: i64,
    cols: i64,
    nnz: i64,
    /// CSR: row offsets, CSC: column offsets, COO: row indices
    a: *mut c_void,
    /// CSR: column indices, CSC: row indices, COO: column indices
    b: *mut c_void,
    vals: *mut c_void,
    a_type: c_int,
    b_type: c_int,
    base: c_int,
    vt: c_int,
    attrs: [c_int; 2],
}
pub type cusparseSpMatDescr_t = *mut SpMat;

pub struct DnVec {
    size: i64,
    vals: *mut c_void,
    vt: c_int,
}
pub type cusparseDnVecDescr_t = *mut DnVec;

pub struct SpVec {
    size: i64,
    nnz: i64,
    ind: *mut c_void,
    vals: *mut c_void,
    it: c_int,
    base: c_int,
    vt: c_int,
}
pub type cusparseSpVecDescr_t = *mut SpVec;

pub struct DnMat {
    rows: i64,
    cols: i64,
    ld: i64,
    vals: *mut c_void,
    vt: c_int,
    order: c_int,
}
pub type cusparseDnMatDescr_t = *mut DnMat;

/// Legacy matrix descriptor (cusparseCreateMatDescr): type, fill mode, diagonal type, index base
pub struct MatDescr {
    ty: c_int,
    fill: c_int,
    diag: c_int,
    base: c_int,
}
pub type cusparseMatDescr_t = *mut MatDescr;

unsafe fn d<'a, T>(p: *mut T) -> R<&'a mut T> {
    if p.is_null() {
        Err(CUSPARSE_STATUS_INVALID_VALUE)
    } else {
        Ok(&mut *p)
    }
}

unsafe fn h<'a>(p: cusparseHandle_t) -> R<&'a mut Handle> {
    if p.is_null() {
        Err(CUSPARSE_STATUS_NOT_INITIALIZED)
    } else {
        Ok(&mut *p)
    }
}

/// (row stride, column stride) of op(M) for a dense matrix
fn dn_strides(m: &DnMat, op: c_int) -> R<(i32, i32)> {
    let ld = n32(m.ld)?;
    let s = match m.order {
        ORDER_COL => (1, ld),
        ORDER_ROW => (ld, 1),
        _ => return Err(CUSPARSE_STATUS_INVALID_VALUE),
    };
    Ok(if op == OP_N { s } else { (s.1, s.0) })
}

fn op_ok(op: c_int) -> R {
    if matches!(op, OP_N | OP_T | OP_C) {
        Ok(())
    } else {
        Err(CUSPARSE_STATUS_INVALID_VALUE)
    }
}

// --------------------------------------------------------------------------------------------- CSR conversions

/// A CSR view of op(A) without conjugation: m x n, row offsets, column indices, values
struct Csr {
    m: i32,
    n: i32,
    rowptr: u64,
    colind: u64,
    vals: u64,
    it: &'static str,
    base: i32,
    _temps: Vec<Tmp>,
}

/// 0-based i32 copy of an index array
/// Where the entries of a counting sort come from
#[derive(Clone, Copy)]
enum Src {
    /// coordinate arrays: the key and the other index of entry p
    Coo { major: u64, minor: u64 },
    /// `nsrc` compressed rows (offsets `ptr`, indices `ind`): the key is the index, the other index the row
    Rows { nsrc: i32, ptr: u64, ind: u64 },
}

/// The sorted entries' offsets, other indices and values
struct Sorted {
    ptr: u64,
    minor: u64,
    vals: u64,
}

/// Counting sort of `nnz` entries (indices of type `it`, based at `base`) by key into `nmajor` rows, each row sorted
/// by the other index: fills `ptr` (nmajor + 1 offsets from 0, zeroed here), `minor` (+ obase) and, if copy, `vals_out`.
/// ptr[1 + key] counts the keys, the scan of the first nmajor - 1 counts leaves ptr[1 + r] = the start of row r, and
/// the fill's cursors there end at the start of the next row: four launches.
unsafe fn sort_into(nnz: i32, nmajor: i32, src: Src, it: &str, base: i32, vals: u64, vt: VT, copy: bool, out: &Sorted,
                    obase: i32) -> R {
    if !write_slice(out.ptr, &vec![0i32; nmajor as usize + 1]).is_some() {
        return Err(fail("offsets array is not device memory", CUSPARSE_STATUS_INVALID_VALUE));
    }
    if !valid(out.minor, nnz as u64 * 4) || (copy && !valid(out.vals, nnz as u64 * vt.size())) {
        return Err(fail("output array is not device memory", CUSPARSE_STATUS_INVALID_VALUE));
    }
    let cursor = out.ptr + 4;
    let p = vt.p();
    match src {
        Src::Coo { major, minor } => {
            launch(&format!("count_{it}"), nnz as u64, &[i32a(nnz), ptr(major), i32a(base), ptr(cursor)])?;
            launch_g("scan", 1, 1024, &[i32a(nmajor - 1), ptr(cursor)])?;
            if obase != 0 {
                return Err(fail("coordinate sort with an output base", CUSPARSE_STATUS_INTERNAL_ERROR));
            }
            launch(&format!("fill_{p}_{it}"), nnz as u64, &[
                i32a(nnz), ptr(major), ptr(minor), i32a(base), ptr(vals), i32a(copy as i32), ptr(cursor), ptr(out.minor),
                ptr(out.vals),
            ])?;
        }
        Src::Rows { nsrc, ptr: rp, ind } => {
            launch(&format!("count_{it}"), nnz as u64, &[i32a(nnz), ptr(ind), i32a(base), ptr(cursor)])?;
            launch_g("scan", 1, 1024, &[i32a(nmajor - 1), ptr(cursor)])?;
            let steps = 32 - (nsrc as u32).leading_zeros();
            launch(&format!("tfill_{p}_{it}"), nnz as u64, &[
                i32a(nnz), i32a(nsrc), i32a(steps as i32), ptr(rp), ptr(ind), i32a(base), i32a(obase), ptr(vals),
                i32a(copy as i32), ptr(cursor), ptr(out.minor), ptr(out.vals),
            ])?;
        }
    }
    launch(&format!("sortseg_{p}"), nmajor as u64, &[i32a(nmajor), ptr(out.ptr), ptr(out.minor), ptr(out.vals),
                                                     i32a(copy as i32)])
}

unsafe fn as_csr(a: &SpMat, transpose: bool) -> R<Csr> {
    let vt = VT::of(a.vt)?;
    let (rows, cols, nnz) = (n32(a.rows)?, n32(a.cols)?, n32(a.nnz)?);
    let base = a.base;
    let direct = |m, n, it_a: c_int, it_b: c_int| -> R<Csr> {
        let it = it_of(it_a)?;
        if it_of(it_b)? != it {
            return Err(fail("offsets and indices of different types", CUSPARSE_STATUS_NOT_SUPPORTED));
        }
        Ok(Csr { m, n, rowptr: a.a as u64, colind: a.b as u64, vals: a.vals as u64, it, base, _temps: vec![] })
    };
    let (src, it, m, n) = match (a.format, transpose) {
        (FORMAT_CSR, false) => return direct(rows, cols, a.a_type, a.b_type),
        (FORMAT_CSC, true) => return direct(cols, rows, a.a_type, a.b_type),
        (FORMAT_CSR, true) | (FORMAT_CSC, false) => {
            // the compressed form's rows hold the entries of the result's columns
            let (nsrc, m, n) = if a.format == FORMAT_CSR { (rows, cols, rows) } else { (cols, rows, cols) };
            let it = it_of(a.a_type)?;
            if it_of(a.b_type)? != it {
                return Err(fail("offsets and indices of different types", CUSPARSE_STATUS_NOT_SUPPORTED));
            }
            (Src::Rows { nsrc, ptr: a.a as u64, ind: a.b as u64 }, it, m, n)
        }
        (FORMAT_COO, t) => {
            let it = it_of(a.a_type)?;
            let (r, c) = (a.a as u64, a.b as u64);
            if t {
                (Src::Coo { major: c, minor: r }, it, cols, rows)
            } else {
                (Src::Coo { major: r, minor: c }, it, rows, cols)
            }
        }
        _ => return Err(fail(format!("format {}", a.format), CUSPARSE_STATUS_NOT_SUPPORTED)),
    };
    let (rp, ci, v) = (tmp((m as u64 + 1) * 4)?, tmp(nnz as u64 * 4)?, tmp(nnz as u64 * vt.size())?);
    if nnz == 0 || m == 0 {
        set_i32(m + 1, 0, rp.0)?;
    } else {
        sort_into(nnz, m, src, it, base, a.vals as u64, vt, true, &Sorted { ptr: rp.0, minor: ci.0, vals: v.0 }, 0)?;
    }
    let (rowptr, colind, vals) = (rp.0, ci.0, v.0);
    let t = vec![rp, ci, v];
    Ok(Csr { m, n, rowptr, colind, vals, it: "i32", base: 0, _temps: t })
}

// ---------------------------------------------------------------------------------------------- the operations

unsafe fn scalar(h: &Handle, p: *const c_void, vt: VT) -> R<(f64, f64)> {
    vt.read(p, h.pointer_mode == POINTER_MODE_DEVICE)
}

fn compute_ok(vt: VT, compute: c_int) -> R {
    if VT::of(compute)? != vt {
        return Err(fail("compute type differs from the value type", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    Ok(())
}

unsafe fn spmv(h: &Handle, op: c_int, alpha: *const c_void, a: &SpMat, x: &DnVec, beta: *const c_void, y: &DnVec,
               compute: c_int) -> R {
    op_ok(op)?;
    let vt = VT::of(a.vt)?;
    if VT::of(x.vt)? != vt || VT::of(y.vt)? != vt {
        return Err(CUSPARSE_STATUS_NOT_SUPPORTED);
    }
    compute_ok(vt, compute)?;
    let (m, n) = if op == OP_N { (a.rows, a.cols) } else { (a.cols, a.rows) };
    if x.size != n || y.size != m {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha, vt)?;
    let be = scalar(h, beta, vt)?;
    if m == 0 {
        return Ok(());
    }
    let c = as_csr(a, op != OP_N)?;
    let mut args = vec![i32a(c.m), ptr(c.rowptr), ptr(c.colind), ptr(c.vals), i32a(c.base), i32a((op == OP_C) as i32)];
    args.extend(vt.args(al));
    args.push(ptr(x.vals as u64));
    args.extend(vt.args(be));
    args.push(ptr(y.vals as u64));
    launch(&format!("csrmv_{}_{}", vt.p(), c.it), c.m as u64 * 32, &args)
}

unsafe fn spmm(h: &Handle, opa: c_int, opb: c_int, alpha: *const c_void, a: &SpMat, b: &DnMat, beta: *const c_void,
               c: &DnMat, compute: c_int) -> R {
    op_ok(opa)?;
    op_ok(opb)?;
    let vt = VT::of(a.vt)?;
    if VT::of(b.vt)? != vt || VT::of(c.vt)? != vt {
        return Err(CUSPARSE_STATUS_NOT_SUPPORTED);
    }
    compute_ok(vt, compute)?;
    let (m, k) = if opa == OP_N { (a.rows, a.cols) } else { (a.cols, a.rows) };
    let (bk, n) = if opb == OP_N { (b.rows, b.cols) } else { (b.cols, b.rows) };
    if bk != k || c.rows != m || c.cols != n {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha, vt)?;
    let be = scalar(h, beta, vt)?;
    if m == 0 || n == 0 {
        return Ok(());
    }
    let (brs, bcs) = dn_strides(b, opb)?;
    let (crs, ccs) = dn_strides(c, OP_N)?;
    let v = as_csr(a, opa != OP_N)?;
    let mut args = vec![
        i32a(v.m), i32a(n32(n)?), ptr(v.rowptr), ptr(v.colind), ptr(v.vals), i32a(v.base), i32a((opa == OP_C) as i32),
        i32a((opb == OP_C) as i32),
    ];
    args.extend(vt.args(al));
    args.extend([ptr(b.vals as u64), i32a(brs), i32a(bcs)]);
    args.extend(vt.args(be));
    args.extend([ptr(c.vals as u64), i32a(crs), i32a(ccs)]);
    launch(&format!("csrmm_{}_{}", vt.p(), v.it), m as u64 * n as u64, &args)
}

/// Y = beta Y on a strided rows x cols matrix
fn scale(vt: VT, rows: i32, cols: i32, rs: i32, cs: i32, beta: (f64, f64), y: u64) -> R {
    let mut args = vec![i32a(rows), i32a(cols), i32a(rs), i32a(cs)];
    args.extend(vt.args(beta));
    args.push(ptr(y));
    launch(&format!("scale_{}", vt.p()), rows as u64 * cols as u64, &args)
}

unsafe fn spvec_check(x: &SpVec, y: &DnVec) -> R<(VT, &'static str)> {
    let vt = VT::of(x.vt)?;
    if VT::of(y.vt)? != vt || x.size != y.size {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    Ok((vt, it_of(x.it)?))
}

// ------------------------------------------------------------------------------------------------ entry points

fn status(r: R) -> cusparseStatus_t {
    match r {
        Ok(()) => CUSPARSE_STATUS_SUCCESS,
        Err(e) => e,
    }
}

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> cusparseStatus_t {
            if !crate::cuda::library_sync(stringify!($name)) {
                return CUSPARSE_STATUS_NOT_SUPPORTED;
            }
            status((|| -> R { $body })())
        }
    )*};
}

unsafe fn out<T>(p: *mut T, v: T) -> R {
    if p.is_null() {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    *p = v;
    Ok(())
}

unsafe fn new_spmat(desc: *mut cusparseSpMatDescr_t, m: SpMat) -> R {
    if desc.is_null() || m.rows < 0 || m.cols < 0 || m.nnz < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    if !matches!(m.base, 0 | 1) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    *desc = Box::into_raw(Box::new(m));
    Ok(())
}

fn spmat(format: c_int, rows: i64, cols: i64, nnz: i64, a: *mut c_void, b: *mut c_void, vals: *mut c_void,
         a_type: c_int, b_type: c_int, base: c_int, vt: c_int) -> SpMat {
    SpMat { format, rows, cols, nnz, a, b, vals, a_type, b_type, base, vt, attrs: [0, 0] }
}

const BUFFER: usize = 8;

entry! {
    fn cusparseCreate(handle: *mut cusparseHandle_t) {
        if handle.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if !crate::backend::use_agx() {
            return Err(fail("cuSPARSE needs ZLUDA_METAL_BACKEND=agx", CUSPARSE_STATUS_NOT_INITIALIZED));
        }
        LIB.load().map_err(|e| fail(e, CUSPARSE_STATUS_NOT_INITIALIZED))?;
        *handle = Box::into_raw(Box::new(Handle { stream: std::ptr::null_mut(), pointer_mode: 0 }));
        Ok(())
    }
    fn cusparseDestroy(handle: cusparseHandle_t) {
        h(handle)?;
        drop(Box::from_raw(handle));
        Ok(())
    }
    fn cusparseGetVersion(handle: cusparseHandle_t, version: *mut c_int) {
        h(handle)?;
        out(version, 12300)
    }
    fn cusparseGetProperty(ty: c_int, value: *mut c_int) {
        out(value, match ty {
            0 => 12,
            1 => 3,
            2 => 0,
            _ => return Err(CUSPARSE_STATUS_INVALID_VALUE),
        })
    }
    fn cusparseSetStream(handle: cusparseHandle_t, stream: *mut c_void) {
        h(handle)?.stream = stream;
        Ok(())
    }
    fn cusparseGetStream(handle: cusparseHandle_t, stream: *mut *mut c_void) {
        let hd = h(handle)?;
        out(stream, hd.stream)
    }
    fn cusparseSetPointerMode(handle: cusparseHandle_t, mode: c_int) {
        if !matches!(mode, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        h(handle)?.pointer_mode = mode;
        Ok(())
    }
    fn cusparseGetPointerMode(handle: cusparseHandle_t, mode: *mut c_int) {
        let hd = h(handle)?;
        out(mode, hd.pointer_mode)
    }

    // legacy matrix descriptors
    fn cusparseCreateMatDescr(descr: *mut cusparseMatDescr_t) {
        out(descr, Box::into_raw(Box::new(MatDescr { ty: 0, fill: 0, diag: 0, base: 0 })))
    }
    fn cusparseDestroyMatDescr(descr: cusparseMatDescr_t) {
        d(descr)?;
        drop(Box::from_raw(descr));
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

    // sparse matrices
    fn cusparseCreateCsr(desc: *mut cusparseSpMatDescr_t, rows: i64, cols: i64, nnz: i64, offsets: *mut c_void,
                         colind: *mut c_void, vals: *mut c_void, offsets_type: c_int, colind_type: c_int, base: c_int,
                         vt: c_int) {
        new_spmat(desc, spmat(FORMAT_CSR, rows, cols, nnz, offsets, colind, vals, offsets_type, colind_type, base, vt))
    }
    fn cusparseCreateConstCsr(desc: *mut cusparseSpMatDescr_t, rows: i64, cols: i64, nnz: i64, offsets: *mut c_void,
                              colind: *mut c_void, vals: *mut c_void, offsets_type: c_int, colind_type: c_int,
                              base: c_int, vt: c_int) {
        new_spmat(desc, spmat(FORMAT_CSR, rows, cols, nnz, offsets, colind, vals, offsets_type, colind_type, base, vt))
    }
    fn cusparseCreateCsc(desc: *mut cusparseSpMatDescr_t, rows: i64, cols: i64, nnz: i64, offsets: *mut c_void,
                         rowind: *mut c_void, vals: *mut c_void, offsets_type: c_int, rowind_type: c_int, base: c_int,
                         vt: c_int) {
        new_spmat(desc, spmat(FORMAT_CSC, rows, cols, nnz, offsets, rowind, vals, offsets_type, rowind_type, base, vt))
    }
    fn cusparseCreateConstCsc(desc: *mut cusparseSpMatDescr_t, rows: i64, cols: i64, nnz: i64, offsets: *mut c_void,
                              rowind: *mut c_void, vals: *mut c_void, offsets_type: c_int, rowind_type: c_int,
                              base: c_int, vt: c_int) {
        new_spmat(desc, spmat(FORMAT_CSC, rows, cols, nnz, offsets, rowind, vals, offsets_type, rowind_type, base, vt))
    }
    fn cusparseCreateCoo(desc: *mut cusparseSpMatDescr_t, rows: i64, cols: i64, nnz: i64, rowind: *mut c_void,
                         colind: *mut c_void, vals: *mut c_void, it: c_int, base: c_int, vt: c_int) {
        new_spmat(desc, spmat(FORMAT_COO, rows, cols, nnz, rowind, colind, vals, it, it, base, vt))
    }
    fn cusparseCreateConstCoo(desc: *mut cusparseSpMatDescr_t, rows: i64, cols: i64, nnz: i64, rowind: *mut c_void,
                              colind: *mut c_void, vals: *mut c_void, it: c_int, base: c_int, vt: c_int) {
        new_spmat(desc, spmat(FORMAT_COO, rows, cols, nnz, rowind, colind, vals, it, it, base, vt))
    }
    fn cusparseDestroySpMat(desc: cusparseSpMatDescr_t) {
        if !desc.is_null() {
            drop(Box::from_raw(desc));
        }
        Ok(())
    }
    fn cusparseSpMatGetSize(desc: cusparseSpMatDescr_t, rows: *mut i64, cols: *mut i64, nnz: *mut i64) {
        let m = d(desc)?;
        out(rows, m.rows)?;
        out(cols, m.cols)?;
        out(nnz, m.nnz)
    }
    fn cusparseSpMatGetFormat(desc: cusparseSpMatDescr_t, format: *mut c_int) {
        let m = d(desc)?;
        out(format, m.format)
    }
    fn cusparseSpMatGetIndexBase(desc: cusparseSpMatDescr_t, base: *mut c_int) {
        let m = d(desc)?;
        out(base, m.base)
    }
    fn cusparseSpMatGetValues(desc: cusparseSpMatDescr_t, vals: *mut *mut c_void) {
        let m = d(desc)?;
        out(vals, m.vals)
    }
    fn cusparseSpMatSetValues(desc: cusparseSpMatDescr_t, vals: *mut c_void) {
        d(desc)?.vals = vals;
        Ok(())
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
        out(offsets, m.a)?;
        out(colind, m.b)?;
        out(vals, m.vals)?;
        out(offsets_type, m.a_type)?;
        out(colind_type, m.b_type)?;
        out(base, m.base)?;
        out(vt, m.vt)
    }
    fn cusparseCooGet(desc: cusparseSpMatDescr_t, rows: *mut i64, cols: *mut i64, nnz: *mut i64,
                      rowind: *mut *mut c_void, colind: *mut *mut c_void, vals: *mut *mut c_void, it: *mut c_int,
                      base: *mut c_int, vt: *mut c_int) {
        let m = d(desc)?;
        out(rows, m.rows)?;
        out(cols, m.cols)?;
        out(nnz, m.nnz)?;
        out(rowind, m.a)?;
        out(colind, m.b)?;
        out(vals, m.vals)?;
        out(it, m.a_type)?;
        out(base, m.base)?;
        out(vt, m.vt)
    }
    fn cusparseCsrSetPointers(desc: cusparseSpMatDescr_t, offsets: *mut c_void, colind: *mut c_void, vals: *mut c_void) {
        let m = d(desc)?;
        if m.format != FORMAT_CSR {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        (m.a, m.b, m.vals) = (offsets, colind, vals);
        Ok(())
    }
    fn cusparseCscSetPointers(desc: cusparseSpMatDescr_t, offsets: *mut c_void, rowind: *mut c_void, vals: *mut c_void) {
        let m = d(desc)?;
        if m.format != FORMAT_CSC {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        (m.a, m.b, m.vals) = (offsets, rowind, vals);
        Ok(())
    }
    fn cusparseCooSetPointers(desc: cusparseSpMatDescr_t, rowind: *mut c_void, colind: *mut c_void, vals: *mut c_void) {
        let m = d(desc)?;
        if m.format != FORMAT_COO {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        (m.a, m.b, m.vals) = (rowind, colind, vals);
        Ok(())
    }

    // dense vectors
    fn cusparseCreateDnVec(desc: *mut cusparseDnVecDescr_t, size: i64, vals: *mut c_void, vt: c_int) {
        if size < 0 {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        out(desc, Box::into_raw(Box::new(DnVec { size, vals, vt })))
    }
    fn cusparseCreateConstDnVec(desc: *mut cusparseDnVecDescr_t, size: i64, vals: *mut c_void, vt: c_int) {
        if size < 0 {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        out(desc, Box::into_raw(Box::new(DnVec { size, vals, vt })))
    }
    fn cusparseDestroyDnVec(desc: cusparseDnVecDescr_t) {
        if !desc.is_null() {
            drop(Box::from_raw(desc));
        }
        Ok(())
    }
    fn cusparseDnVecGet(desc: cusparseDnVecDescr_t, size: *mut i64, vals: *mut *mut c_void, vt: *mut c_int) {
        let v = d(desc)?;
        out(size, v.size)?;
        out(vals, v.vals)?;
        out(vt, v.vt)
    }
    fn cusparseDnVecGetValues(desc: cusparseDnVecDescr_t, vals: *mut *mut c_void) {
        let v = d(desc)?;
        out(vals, v.vals)
    }
    fn cusparseDnVecSetValues(desc: cusparseDnVecDescr_t, vals: *mut c_void) {
        d(desc)?.vals = vals;
        Ok(())
    }

    // sparse vectors
    fn cusparseCreateSpVec(desc: *mut cusparseSpVecDescr_t, size: i64, nnz: i64, ind: *mut c_void, vals: *mut c_void,
                           it: c_int, base: c_int, vt: c_int) {
        if size < 0 || nnz < 0 || nnz > size || !matches!(base, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        out(desc, Box::into_raw(Box::new(SpVec { size, nnz, ind, vals, it, base, vt })))
    }
    fn cusparseCreateConstSpVec(desc: *mut cusparseSpVecDescr_t, size: i64, nnz: i64, ind: *mut c_void,
                                vals: *mut c_void, it: c_int, base: c_int, vt: c_int) {
        if size < 0 || nnz < 0 || nnz > size || !matches!(base, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        out(desc, Box::into_raw(Box::new(SpVec { size, nnz, ind, vals, it, base, vt })))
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
        out(ind, v.ind)?;
        out(vals, v.vals)?;
        out(it, v.it)?;
        out(base, v.base)?;
        out(vt, v.vt)
    }
    fn cusparseSpVecGetValues(desc: cusparseSpVecDescr_t, vals: *mut *mut c_void) {
        let v = d(desc)?;
        out(vals, v.vals)
    }
    fn cusparseSpVecSetValues(desc: cusparseSpVecDescr_t, vals: *mut c_void) {
        d(desc)?.vals = vals;
        Ok(())
    }

    // dense matrices
    fn cusparseCreateDnMat(desc: *mut cusparseDnMatDescr_t, rows: i64, cols: i64, ld: i64, vals: *mut c_void,
                           vt: c_int, order: c_int) {
        let need = if order == ORDER_COL { rows } else { cols };
        if rows < 0 || cols < 0 || ld < need.max(1) || !matches!(order, ORDER_COL | ORDER_ROW) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        out(desc, Box::into_raw(Box::new(DnMat { rows, cols, ld, vals, vt, order })))
    }
    fn cusparseCreateConstDnMat(desc: *mut cusparseDnMatDescr_t, rows: i64, cols: i64, ld: i64, vals: *mut c_void,
                                vt: c_int, order: c_int) {
        let need = if order == ORDER_COL { rows } else { cols };
        if rows < 0 || cols < 0 || ld < need.max(1) || !matches!(order, ORDER_COL | ORDER_ROW) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        out(desc, Box::into_raw(Box::new(DnMat { rows, cols, ld, vals, vt, order })))
    }
    fn cusparseDestroyDnMat(desc: cusparseDnMatDescr_t) {
        if !desc.is_null() {
            drop(Box::from_raw(desc));
        }
        Ok(())
    }
    fn cusparseDnMatGet(desc: cusparseDnMatDescr_t, rows: *mut i64, cols: *mut i64, ld: *mut i64,
                        vals: *mut *mut c_void, vt: *mut c_int, order: *mut c_int) {
        let m = d(desc)?;
        out(rows, m.rows)?;
        out(cols, m.cols)?;
        out(ld, m.ld)?;
        out(vals, m.vals)?;
        out(vt, m.vt)?;
        out(order, m.order)
    }
    fn cusparseDnMatGetValues(desc: cusparseDnMatDescr_t, vals: *mut *mut c_void) {
        let m = d(desc)?;
        out(vals, m.vals)
    }
    fn cusparseDnMatSetValues(desc: cusparseDnMatDescr_t, vals: *mut c_void) {
        d(desc)?.vals = vals;
        Ok(())
    }

    // SpMV / SpMM
    fn cusparseSpMV_bufferSize(handle: cusparseHandle_t, _op: c_int, _alpha: *const c_void, a: cusparseSpMatDescr_t,
                               x: cusparseDnVecDescr_t, _beta: *const c_void, y: cusparseDnVecDescr_t, _compute: c_int,
                               _alg: c_int, size: *mut usize) {
        h(handle)?;
        d(a)?;
        d(x)?;
        d(y)?;
        out(size, BUFFER)
    }
    fn cusparseSpMV_preprocess(handle: cusparseHandle_t, _op: c_int, _alpha: *const c_void, a: cusparseSpMatDescr_t,
                               x: cusparseDnVecDescr_t, _beta: *const c_void, y: cusparseDnVecDescr_t, _compute: c_int,
                               _alg: c_int, _buffer: *mut c_void) {
        h(handle)?;
        d(a)?;
        d(x)?;
        d(y)?;
        Ok(())
    }
    fn cusparseSpMV(handle: cusparseHandle_t, op: c_int, alpha: *const c_void, a: cusparseSpMatDescr_t,
                    x: cusparseDnVecDescr_t, beta: *const c_void, y: cusparseDnVecDescr_t, compute: c_int, _alg: c_int,
                    _buffer: *mut c_void) {
        spmv(h(handle)?, op, alpha, d(a)?, d(x)?, beta, d(y)?, compute)
    }
    fn cusparseSpMM_bufferSize(handle: cusparseHandle_t, _opa: c_int, _opb: c_int, _alpha: *const c_void,
                               a: cusparseSpMatDescr_t, b: cusparseDnMatDescr_t, _beta: *const c_void,
                               c: cusparseDnMatDescr_t, _compute: c_int, _alg: c_int, size: *mut usize) {
        h(handle)?;
        d(a)?;
        d(b)?;
        d(c)?;
        out(size, BUFFER)
    }
    fn cusparseSpMM_preprocess(handle: cusparseHandle_t, _opa: c_int, _opb: c_int, _alpha: *const c_void,
                               a: cusparseSpMatDescr_t, b: cusparseDnMatDescr_t, _beta: *const c_void,
                               c: cusparseDnMatDescr_t, _compute: c_int, _alg: c_int, _buffer: *mut c_void) {
        h(handle)?;
        d(a)?;
        d(b)?;
        d(c)?;
        Ok(())
    }
    fn cusparseSpMM(handle: cusparseHandle_t, opa: c_int, opb: c_int, alpha: *const c_void, a: cusparseSpMatDescr_t,
                    b: cusparseDnMatDescr_t, beta: *const c_void, c: cusparseDnMatDescr_t, compute: c_int, _alg: c_int,
                    _buffer: *mut c_void) {
        spmm(h(handle)?, opa, opb, alpha, d(a)?, d(b)?, beta, d(c)?, compute)
    }

    // sparse vector operations
    fn cusparseAxpby(handle: cusparseHandle_t, alpha: *const c_void, x: cusparseSpVecDescr_t, beta: *const c_void,
                     y: cusparseDnVecDescr_t) {
        let hd = h(handle)?;
        let (x, y) = (d(x)?, d(y)?);
        let (vt, it) = spvec_check(x, y)?;
        let al = scalar(hd, alpha, vt)?;
        let be = scalar(hd, beta, vt)?;
        if y.size > 0 {
            scale(vt, n32(y.size)?, 1, 1, 1, be, y.vals as u64)?;
        }
        if x.nnz > 0 {
            let mut args = vec![i32a(n32(x.nnz)?), ptr(x.ind as u64), i32a(x.base)];
            args.extend(vt.args(al));
            args.extend([ptr(x.vals as u64), ptr(y.vals as u64)]);
            launch(&format!("saxpy_{}_{it}", vt.p()), x.nnz as u64, &args)?;
        }
        Ok(())
    }
    fn cusparseGather(handle: cusparseHandle_t, y: cusparseDnVecDescr_t, x: cusparseSpVecDescr_t) {
        h(handle)?;
        let (x, y) = (d(x)?, d(y)?);
        let (vt, it) = spvec_check(x, y)?;
        if x.nnz > 0 {
            launch(&format!("sgather_{}_{it}", vt.p()), x.nnz as u64, &[
                i32a(n32(x.nnz)?), ptr(x.ind as u64), i32a(x.base), ptr(y.vals as u64), ptr(x.vals as u64),
            ])?;
        }
        Ok(())
    }
    fn cusparseScatter(handle: cusparseHandle_t, x: cusparseSpVecDescr_t, y: cusparseDnVecDescr_t) {
        h(handle)?;
        let (x, y) = (d(x)?, d(y)?);
        let (vt, it) = spvec_check(x, y)?;
        if x.nnz > 0 {
            launch(&format!("sscatter_{}_{it}", vt.p()), x.nnz as u64, &[
                i32a(n32(x.nnz)?), ptr(x.ind as u64), i32a(x.base), ptr(x.vals as u64), ptr(y.vals as u64),
            ])?;
        }
        Ok(())
    }
    fn cusparseSpVV_bufferSize(handle: cusparseHandle_t, _op: c_int, x: cusparseSpVecDescr_t, y: cusparseDnVecDescr_t,
                               _result: *const c_void, _compute: c_int, size: *mut usize) {
        h(handle)?;
        d(x)?;
        d(y)?;
        out(size, BUFFER)
    }
    fn cusparseSpVV(handle: cusparseHandle_t, op: c_int, x: cusparseSpVecDescr_t, y: cusparseDnVecDescr_t,
                    result: *mut c_void, compute: c_int, _buffer: *mut c_void) {
        let hd = h(handle)?;
        let (x, y) = (d(x)?, d(y)?);
        let (vt, it) = spvec_check(x, y)?;
        compute_ok(vt, compute)?;
        if !matches!(op, OP_N | OP_C) || result.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let mut sum = (0.0, 0.0);
        if x.nnz > 0 {
            let g = grid1(x.nnz as u64, 256);
            let part = tmp(g as u64 * vt.size())?;
            launch_g(&format!("spvv_{}_{it}", vt.p()), g, 256, &[
                i32a(n32(x.nnz)?), ptr(x.ind as u64), i32a(x.base), i32a((op == OP_C) as i32), ptr(x.vals as u64),
                ptr(y.vals as u64), ptr(part.0),
            ])?;
            for b in 0..g as u64 {
                let v = vt.read((part.0 + b * vt.size()) as *const c_void, true)?;
                sum = (sum.0 + v.0, sum.1 + v.1);
            }
        }
        vt.write(result, sum, hd.pointer_mode == POINTER_MODE_DEVICE)
    }

    // conversions
    fn cusparseXcoo2csr(handle: cusparseHandle_t, rows: *const c_int, nnz: c_int, m: c_int, rowptr: *mut c_int,
                        base: c_int) {
        h(handle)?;
        if nnz < 0 || m < 0 || !matches!(base, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        launch("rowptr_i32", m as u64 + 1, &[i32a(m), i32a(nnz), ptr(rows as u64), i32a(base), ptr(rowptr as u64)])
    }
    fn cusparseXcsr2coo(handle: cusparseHandle_t, rowptr: *const c_int, nnz: c_int, m: c_int, rows: *mut c_int,
                        base: c_int) {
        h(handle)?;
        if nnz < 0 || m < 0 || !matches!(base, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if nnz == 0 {
            return Ok(());
        }
        launch("expand_i32", m as u64, &[i32a(m), ptr(rowptr as u64), i32a(base), i32a(base), ptr(rows as u64)])
    }
    fn cusparseCsr2cscEx2_bufferSize(handle: cusparseHandle_t, _m: c_int, _n: c_int, _nnz: c_int,
                                     _vals: *const c_void, _rowptr: *const c_int, _colind: *const c_int,
                                     _cscvals: *mut c_void, _colptr: *mut c_int, _rowind: *mut c_int, _vt: c_int,
                                     _action: c_int, _base: c_int, _alg: c_int, size: *mut usize) {
        h(handle)?;
        out(size, BUFFER)
    }
    fn cusparseCsr2cscEx2(handle: cusparseHandle_t, m: c_int, n: c_int, nnz: c_int, vals: *const c_void,
                          rowptr: *const c_int, colind: *const c_int, cscvals: *mut c_void, colptr: *mut c_int,
                          rowind: *mut c_int, vt: c_int, action: c_int, base: c_int, _alg: c_int,
                          _buffer: *mut c_void) {
        h(handle)?;
        if m < 0 || n < 0 || nnz < 0 || !matches!(base, 0 | 1) || !matches!(action, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let vt = VT::of(vt)?;
        let copy = action == 1;
        if !valid(colptr as u64, (n as u64 + 1) * 4) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if nnz == 0 {
            return set_i32(n + 1, base, colptr as u64);
        }
        if m == 0 || n == 0 {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        // the offsets are counted from 0 in place when the base is 0
        let cp = if base == 0 { None } else { Some(tmp((n as u64 + 1) * 4)?) };
        let out = Sorted { ptr: cp.as_ref().map_or(colptr as u64, |t| t.0), minor: rowind as u64, vals: cscvals as u64 };
        let src = Src::Rows { nsrc: m, ptr: rowptr as u64, ind: colind as u64 };
        sort_into(nnz, n, src, "i32", base, vals as u64, vt, copy, &out, base)?;
        if let Some(cp) = cp {
            shift_i32(n + 1, cp.0, base, colptr as u64, false)?;
        }
        Ok(())
    }
    fn cusparseSparseToDense_bufferSize(handle: cusparseHandle_t, a: cusparseSpMatDescr_t, b: cusparseDnMatDescr_t,
                                        _alg: c_int, size: *mut usize) {
        h(handle)?;
        d(a)?;
        d(b)?;
        out(size, BUFFER)
    }
    fn cusparseSparseToDense(handle: cusparseHandle_t, a: cusparseSpMatDescr_t, b: cusparseDnMatDescr_t, _alg: c_int,
                             _buffer: *mut c_void) {
        h(handle)?;
        let (a, b) = (d(a)?, d(b)?);
        let vt = VT::of(a.vt)?;
        if VT::of(b.vt)? != vt || a.rows != b.rows || a.cols != b.cols {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        if a.rows == 0 || a.cols == 0 {
            return Ok(());
        }
        let (rs, cs) = dn_strides(b, OP_N)?;
        scale(vt, n32(a.rows)?, n32(a.cols)?, rs, cs, (0.0, 0.0), b.vals as u64)?;
        if a.nnz == 0 {
            return Ok(());
        }
        let c = as_csr(a, false)?;
        launch(&format!("csr2dense_{}_{}", vt.p(), c.it), c.m as u64, &[
            i32a(c.m), ptr(c.rowptr), ptr(c.colind), ptr(c.vals), i32a(c.base), ptr(b.vals as u64), i32a(rs), i32a(cs),
        ])
    }
    fn cusparseDenseToSparse_bufferSize(handle: cusparseHandle_t, a: cusparseDnMatDescr_t, b: cusparseSpMatDescr_t,
                                        _alg: c_int, size: *mut usize) {
        h(handle)?;
        d(a)?;
        d(b)?;
        out(size, BUFFER)
    }
    fn cusparseDenseToSparse_analysis(handle: cusparseHandle_t, a: cusparseDnMatDescr_t, b: cusparseSpMatDescr_t,
                                      _alg: c_int, _buffer: *mut c_void) {
        h(handle)?;
        let (a, b) = (d(a)?, d(b)?);
        let vt = VT::of(a.vt)?;
        if b.format != FORMAT_CSR {
            return Err(fail("DenseToSparse to a format other than CSR", CUSPARSE_STATUS_NOT_SUPPORTED));
        }
        if VT::of(b.vt)? != vt || a.rows != b.rows || a.cols != b.cols {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let (m, n) = (n32(a.rows)?, n32(a.cols)?);
        let (rs, cs) = dn_strides(a, OP_N)?;
        let counts = tmp((m as u64 + 1) * 4)?;
        launch(&format!("dense_count_{}", vt.p()), m as u64, &[
            i32a(m), i32a(n), ptr(a.vals as u64), i32a(rs), i32a(cs), ptr(counts.0),
        ])?;
        launch_g("scan", 1, 1024, &[i32a(m), ptr(counts.0)])?;
        shift_i32(m + 1, counts.0, b.base, b.a as u64, it_of(b.a_type)? == "i64")?;
        b.nnz = read::<i32>(counts.0 + m as u64 * 4).ok_or(CUSPARSE_STATUS_INTERNAL_ERROR)? as i64;
        Ok(())
    }
    fn cusparseDenseToSparse_convert(handle: cusparseHandle_t, a: cusparseDnMatDescr_t, b: cusparseSpMatDescr_t,
                                     _alg: c_int, _buffer: *mut c_void) {
        h(handle)?;
        let (a, b) = (d(a)?, d(b)?);
        let vt = VT::of(a.vt)?;
        if b.format != FORMAT_CSR {
            return Err(CUSPARSE_STATUS_NOT_SUPPORTED);
        }
        let it = it_of(b.a_type)?;
        if it_of(b.b_type)? != it {
            return Err(CUSPARSE_STATUS_NOT_SUPPORTED);
        }
        let (m, n) = (n32(a.rows)?, n32(a.cols)?);
        let (rs, cs) = dn_strides(a, OP_N)?;
        if b.nnz > 0 && (!valid(b.b as u64, 1) || !valid(b.vals as u64, 1)) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        launch(&format!("dense2csr_{}_{it}", vt.p()), m as u64, &[
            i32a(m), i32a(n), ptr(a.vals as u64), i32a(rs), i32a(cs), ptr(b.a as u64), i32a(b.base), ptr(b.b as u64),
            ptr(b.vals as u64),
        ])
    }
}

#[no_mangle]
pub unsafe extern "system" fn cusparseGetErrorName(s: cusparseStatus_t) -> *const c_char {
    let n: &[u8] = match s {
        0 => b"CUSPARSE_STATUS_SUCCESS\0",
        1 => b"CUSPARSE_STATUS_NOT_INITIALIZED\0",
        2 => b"CUSPARSE_STATUS_ALLOC_FAILED\0",
        3 => b"CUSPARSE_STATUS_INVALID_VALUE\0",
        4 => b"CUSPARSE_STATUS_ARCH_MISMATCH\0",
        5 => b"CUSPARSE_STATUS_MAPPING_ERROR\0",
        6 => b"CUSPARSE_STATUS_EXECUTION_FAILED\0",
        7 => b"CUSPARSE_STATUS_INTERNAL_ERROR\0",
        8 => b"CUSPARSE_STATUS_MATRIX_TYPE_NOT_SUPPORTED\0",
        9 => b"CUSPARSE_STATUS_ZERO_PIVOT\0",
        10 => b"CUSPARSE_STATUS_NOT_SUPPORTED\0",
        11 => b"CUSPARSE_STATUS_INSUFFICIENT_RESOURCES\0",
        _ => b"CUSPARSE_STATUS_UNKNOWN\0",
    };
    n.as_ptr() as *const c_char
}

#[no_mangle]
pub unsafe extern "system" fn cusparseGetErrorString(s: cusparseStatus_t) -> *const c_char {
    let n: &[u8] = match s {
        0 => b"success\0",
        1 => b"initialization error\0",
        2 => b"out of memory\0",
        3 => b"invalid value\0",
        6 => b"execution failed\0",
        7 => b"internal operation failed\0",
        10 => b"operation not supported\0",
        _ => b"unknown error\0",
    };
    n.as_ptr() as *const c_char
}
