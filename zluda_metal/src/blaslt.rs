//! cuBLASLt (the matmul API) on the AGX backend: the cublasLt* entry points, exported from this library (a
//! `libcublasLt.so.12` link to libzluda_metal.so serves applications linked with it). Written from the documented
//! cuBLASLt API (every declaration here is our own).
//!
//! cublasLtMatmul computes D = alpha op(A) op(B) + beta C with cuBLAS's GemmEx kernels (src/blas.rs): f32, f64,
//! f16 and bf16 (f16 / bf16 outputs, or f32 output from f16 / bf16 inputs), column- or row-major layouts in any
//! mix (a row-major matrix is the transpose of a column-major one, so every case is one column-major GEMM), strided
//! batches (a batch count of 1 with stride 0 broadcasts A or B), host or device alpha / beta. The epilogues
//! DEFAULT, RELU, BIAS, RELU_BIAS, GELU and GELU_BIAS (GELU's tanh form) run on D after the GEMM, on the host over
//! device memory (shared storage). The other epilogues (auxiliary outputs, gradients), the tiled int8 orders and
//! FP8 scaling answer CUBLAS_STATUS_NOT_SUPPORTED. Algorithms: one, reported by cublasLtMatmulAlgoGetHeuristic;
//! the workspace is not used.
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::blas::{self, half_to_f32};
use crate::mlirlib::{read_slice, trace, write_slice};
use std::collections::HashMap;
use std::os::raw::{c_char, c_int, c_void};

type St = c_int;
const SUCCESS: St = 0;
const NOT_INITIALIZED: St = 1;
const INVALID_VALUE: St = 7;
const NOT_SUPPORTED: St = 15;
type R<T = ()> = Result<T, St>;

const CUDA_R_32F: u32 = 0;
const CUDA_R_64F: u32 = 1;
const CUDA_R_16F: u32 = 2;
const CUDA_R_16BF: u32 = 14;

// cublasLtMatmulDescAttributes_t
const DESC_COMPUTE_TYPE: c_int = 0;
const DESC_SCALE_TYPE: c_int = 1;
const DESC_POINTER_MODE: c_int = 2;
const DESC_TRANSA: c_int = 3;
const DESC_TRANSB: c_int = 4;
const DESC_TRANSC: c_int = 5;
const DESC_EPILOGUE: c_int = 7;
const DESC_BIAS_POINTER: c_int = 8;
const DESC_BIAS_BATCH_STRIDE: c_int = 10;

// cublasLtMatrixLayoutAttribute_t
const LAYOUT_TYPE: c_int = 0;
const LAYOUT_ORDER: c_int = 1;
const LAYOUT_ROWS: c_int = 2;
const LAYOUT_COLS: c_int = 3;
const LAYOUT_LD: c_int = 4;
const LAYOUT_BATCH_COUNT: c_int = 5;
const LAYOUT_STRIDED_BATCH_OFFSET: c_int = 6;

const ORDER_COL: i32 = 0;
const ORDER_ROW: i32 = 1;

// cublasLtEpilogue_t
const EPI_DEFAULT: u32 = 1;
const EPI_RELU: u32 = 2;
const EPI_BIAS: u32 = 4;
const EPI_RELU_BIAS: u32 = 6;
const EPI_GELU: u32 = 32;
const EPI_GELU_BIAS: u32 = 36;

pub struct Handle {
    blas: Box<blas::Handle>,
}
pub type cublasLtHandle_t = *mut Handle;

/// A descriptor: its attributes as set (bytes), with the values cublasLtMatmul reads
#[derive(Default)]
pub struct Attrs(HashMap<c_int, Vec<u8>>);
pub type cublasLtMatmulDesc_t = *mut Attrs;
pub type cublasLtMatrixLayout_t = *mut Attrs;
pub type cublasLtMatmulPreference_t = *mut Attrs;

impl Attrs {
    fn get<T: Copy + Default>(&self, a: c_int) -> T {
        match self.0.get(&a) {
            Some(b) if b.len() >= std::mem::size_of::<T>() => unsafe { std::ptr::read_unaligned(b.as_ptr() as *const T) },
            Some(b) => {
                // a narrower value than T (e.g. an int32 where u64 is read): zero-extended
                let mut v = T::default();
                unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), &mut v as *mut T as *mut u8, b.len()) };
                v
            }
            None => T::default(),
        }
    }
    fn set<T: Copy>(&mut self, a: c_int, v: T) {
        let b = unsafe { std::slice::from_raw_parts(&v as *const T as *const u8, std::mem::size_of::<T>()) };
        self.0.insert(a, b.to_vec());
    }
}

#[repr(C)]
pub struct cublasLtMatmulAlgo_t {
    data: [u64; 8],
}

#[repr(C)]
pub struct cublasLtMatmulHeuristicResult_t {
    algo: cublasLtMatmulAlgo_t,
    workspace_size: usize,
    state: St,
    waves_count: f32,
    reserved: [c_int; 4],
}

unsafe fn obj<'a>(p: *mut Attrs) -> R<&'a mut Attrs> {
    p.as_mut().ok_or(INVALID_VALUE)
}

fn elem_size(t: u32) -> R<usize> {
    match t {
        CUDA_R_32F => Ok(4),
        CUDA_R_64F => Ok(8),
        CUDA_R_16F | CUDA_R_16BF => Ok(2),
        _ => Err(NOT_SUPPORTED),
    }
}

/// A matrix layout as cublasLtMatmul uses it
struct Mat {
    ty: u32,
    rows: i64,
    cols: i64,
    ld: i64,
    row: bool,
    batch: i32,
    stride: i64,
}

unsafe fn layout(p: cublasLtMatrixLayout_t) -> R<Mat> {
    let a = obj(p)?;
    let order: i32 = a.get(LAYOUT_ORDER);
    if order != ORDER_COL && order != ORDER_ROW {
        trace("cublasLt", format!("matrix order {order}"));
        return Err(NOT_SUPPORTED);
    }
    let m = Mat {
        ty: a.get(LAYOUT_TYPE),
        rows: a.get(LAYOUT_ROWS),
        cols: a.get(LAYOUT_COLS),
        ld: a.get(LAYOUT_LD),
        row: order == ORDER_ROW,
        batch: a.get::<i32>(LAYOUT_BATCH_COUNT).max(1),
        stride: a.get(LAYOUT_STRIDED_BATCH_OFFSET),
    };
    // the leading dimension spans a column (column-major) or a row (row-major)
    if m.rows < 0 || m.cols < 0 || m.ld < (if m.row { m.cols } else { m.rows }).max(1) {
        return Err(INVALID_VALUE);
    }
    Ok(m)
}

fn flip(op: c_int) -> c_int {
    if op == 0 {
        1
    } else {
        0
    }
}

/// (rows, cols) of op(X)
fn op_dims(m: &Mat, op: c_int) -> (i64, i64) {
    if op == 0 {
        (m.rows, m.cols)
    } else {
        (m.cols, m.rows)
    }
}

fn i32of(v: i64) -> R<c_int> {
    c_int::try_from(v).map_err(|_| NOT_SUPPORTED)
}

/// round to nearest even
fn f32_to_half(x: f32) -> u16 {
    let b = x.to_bits();
    let s = ((b >> 16) & 0x8000) as u16;
    let e = ((b >> 23) & 0xff) as i32;
    let m = b & 0x7f_ffff;
    if e == 0xff {
        return s | 0x7c00 | if m != 0 { 0x200 } else { 0 };
    }
    let e16 = e - 127 + 15;
    if e16 >= 31 {
        return s | 0x7c00;
    }
    if e16 <= 0 {
        if e16 < -10 {
            return s;
        }
        let mm = m | 0x80_0000;
        let shift = (14 - e16) as u32;
        let half = 1u32 << (shift - 1);
        let r = mm >> shift;
        let rem = mm & ((1 << shift) - 1);
        let r = if rem > half || (rem == half && r & 1 == 1) { r + 1 } else { r };
        return s | r as u16;
    }
    let r = (e16 as u32) << 10 | (m >> 13);
    let rem = m & 0x1fff;
    let r = if rem > 0x1000 || (rem == 0x1000 && r & 1 == 1) { r + 1 } else { r };
    s | r as u16
}

fn f32_to_bf16(x: f32) -> u16 {
    let b = x.to_bits();
    if x.is_nan() {
        return ((b >> 16) | 0x40) as u16;
    }
    ((b + 0x7fff + ((b >> 16) & 1)) >> 16) as u16
}

unsafe fn load(ty: u32, addr: u64, n: usize) -> R<Vec<f64>> {
    let bad = || INVALID_VALUE;
    Ok(match ty {
        CUDA_R_32F => read_slice::<f32>(addr, n).ok_or_else(bad)?.into_iter().map(|v| v as f64).collect(),
        CUDA_R_64F => read_slice::<f64>(addr, n).ok_or_else(bad)?,
        CUDA_R_16F => read_slice::<u16>(addr, n).ok_or_else(bad)?.into_iter().map(|v| half_to_f32(v) as f64).collect(),
        CUDA_R_16BF => {
            read_slice::<u16>(addr, n).ok_or_else(bad)?.into_iter().map(|v| f32::from_bits((v as u32) << 16) as f64).collect()
        }
        _ => return Err(NOT_SUPPORTED),
    })
}

unsafe fn store(ty: u32, addr: u64, v: &[f64]) -> R {
    match ty {
        CUDA_R_32F => write_slice(addr, &v.iter().map(|&x| x as f32).collect::<Vec<_>>()),
        CUDA_R_64F => write_slice(addr, v),
        CUDA_R_16F => write_slice(addr, &v.iter().map(|&x| f32_to_half(x as f32)).collect::<Vec<_>>()),
        CUDA_R_16BF => write_slice(addr, &v.iter().map(|&x| f32_to_bf16(x as f32)).collect::<Vec<_>>()),
        _ => return Err(NOT_SUPPORTED),
    }
    .ok_or(INVALID_VALUE)
}

fn gelu(x: f64) -> f64 {
    0.5 * x * (1.0 + ((2.0 / std::f64::consts::PI).sqrt() * (x + 0.044715 * x * x * x)).tanh())
}

unsafe fn matmul(h: cublasLtHandle_t, desc: cublasLtMatmulDesc_t, alpha: *const c_void, a: *const c_void,
                 ad: cublasLtMatrixLayout_t, b: *const c_void, bd: cublasLtMatrixLayout_t, beta: *const c_void,
                 c: *const c_void, cd: cublasLtMatrixLayout_t, d: *mut c_void, dd: cublasLtMatrixLayout_t) -> R {
    let h = h.as_mut().ok_or(NOT_INITIALIZED)?;
    let ds = obj(desc)?;
    let (am, bm, cm, dm) = (layout(ad)?, layout(bd)?, layout(cd)?, layout(dd)?);
    let (opa, opb): (c_int, c_int) = (ds.get(DESC_TRANSA), ds.get(DESC_TRANSB));
    let opc: c_int = ds.get(DESC_TRANSC);
    let epi: u32 = match ds.0.get(&DESC_EPILOGUE) {
        Some(_) => ds.get(DESC_EPILOGUE),
        None => EPI_DEFAULT,
    };
    if !matches!(epi, EPI_DEFAULT | EPI_RELU | EPI_BIAS | EPI_RELU_BIAS | EPI_GELU | EPI_GELU_BIAS) {
        trace("cublasLt", format!("epilogue {epi}"));
        return Err(NOT_SUPPORTED);
    }
    // conjugation is a transpose for real types
    let (opa, opb) = (if opa == 2 { 1 } else { opa }, if opb == 2 { 1 } else { opb });
    if !matches!(opa, 0 | 1) || !matches!(opb, 0 | 1) || opc != 0 {
        return Err(INVALID_VALUE);
    }
    let (m, k) = op_dims(&am, opa);
    let (kb, n) = op_dims(&bm, opb);
    if k != kb || (dm.rows, dm.cols) != (m, n) || (cm.rows, cm.cols) != (m, n) || cm.ty != dm.ty || cm.row != dm.row {
        return Err(INVALID_VALUE);
    }
    let batch = dm.batch;
    for x in [&am, &bm, &cm] {
        if x.batch != batch && x.batch != 1 {
            return Err(INVALID_VALUE);
        }
    }
    let stride = |x: &Mat| if x.batch == 1 && batch > 1 { 0 } else { x.stride };
    let esz = elem_size(dm.ty)?;
    // C into D first when they differ (the GEMM then accumulates in D)
    let pointer_mode: i32 = ds.get(DESC_POINTER_MODE);
    if pointer_mode > 1 {
        return Err(NOT_SUPPORTED);
    }
    let bh = &mut *h.blas as *mut blas::Handle;
    blas::cublasSetPointerMode_v2(bh, pointer_mode);
    if c as u64 != d as u64 && m > 0 && n > 0 {
        let (inner, outer) = if dm.row { (n, m) } else { (m, n) };
        for bi in 0..batch as i64 {
            for o in 0..outer {
                let src = c as u64 + ((bi * stride(&cm) + o * cm.ld) as u64) * esz as u64;
                let dst = d as u64 + ((bi * dm.stride + o * dm.ld) as u64) * esz as u64;
                let col = read_slice::<u8>(src, inner as usize * esz).ok_or(INVALID_VALUE)?;
                write_slice(dst, &col).ok_or(INVALID_VALUE)?;
            }
        }
    }
    let compute: c_int = ds.get(DESC_COMPUTE_TYPE);
    let ab_type = am.ty;
    if bm.ty != ab_type {
        return Err(NOT_SUPPORTED);
    }
    // one column-major GEMM: storage S = X (column-major) or X^T (row-major)
    let st = if dm.row {
        // S_D = D^T = op(B)^T op(A)^T
        let ob = if bm.row { opb } else { flip(opb) };
        let oa = if am.row { opa } else { flip(opa) };
        blas::cublasGemmStridedBatchedEx(bh, ob, oa, i32of(n)?, i32of(m)?, i32of(k)?, alpha, b, ab_type as c_int,
                                         i32of(bm.ld)?, stride(&bm), a, ab_type as c_int, i32of(am.ld)?, stride(&am),
                                         beta, d, dm.ty as c_int, i32of(dm.ld)?, dm.stride, batch, compute, -1)
    } else {
        let oa = if am.row { flip(opa) } else { opa };
        let ob = if bm.row { flip(opb) } else { opb };
        blas::cublasGemmStridedBatchedEx(bh, oa, ob, i32of(m)?, i32of(n)?, i32of(k)?, alpha, a, ab_type as c_int,
                                         i32of(am.ld)?, stride(&am), b, ab_type as c_int, i32of(bm.ld)?, stride(&bm),
                                         beta, d, dm.ty as c_int, i32of(dm.ld)?, dm.stride, batch, compute, -1)
    };
    if st != SUCCESS {
        return Err(st);
    }
    if epi == EPI_DEFAULT || m == 0 || n == 0 {
        return Ok(());
    }
    // the epilogue over D: bias (one value per row of D, the type of D), then the activation
    let bias = if matches!(epi, EPI_BIAS | EPI_RELU_BIAS | EPI_GELU_BIAS) {
        let p: u64 = ds.get(DESC_BIAS_POINTER);
        if p == 0 {
            return Err(INVALID_VALUE);
        }
        Some((p, ds.get::<i64>(DESC_BIAS_BATCH_STRIDE)))
    } else {
        None
    };
    let (inner, outer) = if dm.row { (n, m) } else { (m, n) };
    for bi in 0..batch as i64 {
        let bv = match bias {
            Some((p, s)) => Some(load(dm.ty, p + (bi * s) as u64 * esz as u64, m as usize)?),
            None => None,
        };
        for o in 0..outer {
            let addr = d as u64 + ((bi * dm.stride + o * dm.ld) as u64) * esz as u64;
            let mut v = load(dm.ty, addr, inner as usize)?;
            for (i, x) in v.iter_mut().enumerate() {
                if let Some(bv) = &bv {
                    // the row of D: i in a column (column-major), o (row-major)
                    *x += bv[if dm.row { o as usize } else { i }];
                }
                *x = match epi {
                    EPI_RELU | EPI_RELU_BIAS => x.max(0.0),
                    EPI_GELU | EPI_GELU_BIAS => gelu(*x),
                    _ => *x,
                };
            }
            store(dm.ty, addr, &v)?;
        }
    }
    Ok(())
}

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> St {
            if !crate::cuda::library_sync(stringify!($name)) {
                return NOT_SUPPORTED;
            }
            match (|| -> R { $body })() {
                Ok(()) => SUCCESS,
                Err(e) => e,
            }
        }
    )*};
}

unsafe fn create(p: *mut *mut Attrs, a: Attrs) -> R {
    if p.is_null() {
        return Err(INVALID_VALUE);
    }
    *p = Box::into_raw(Box::new(a));
    Ok(())
}

unsafe fn destroy(p: *mut Attrs) -> R {
    if !p.is_null() {
        drop(Box::from_raw(p));
    }
    Ok(())
}

unsafe fn set_attr(p: *mut Attrs, attr: c_int, buf: *const c_void, size: usize) -> R {
    let a = obj(p)?;
    if buf.is_null() || size == 0 || size > 64 {
        return Err(INVALID_VALUE);
    }
    a.0.insert(attr, std::slice::from_raw_parts(buf as *const u8, size).to_vec());
    Ok(())
}

unsafe fn get_attr(p: *mut Attrs, attr: c_int, buf: *mut c_void, size: usize, written: *mut usize) -> R {
    let a = obj(p)?;
    let v = a.0.get(&attr).cloned().unwrap_or_else(|| vec![0; 4]);
    if size == 0 {
        // the size the attribute needs
        if written.is_null() {
            return Err(INVALID_VALUE);
        }
        *written = v.len();
        return Ok(());
    }
    if buf.is_null() || size < v.len() {
        return Err(INVALID_VALUE);
    }
    std::ptr::copy_nonoverlapping(v.as_ptr(), buf as *mut u8, v.len());
    if !written.is_null() {
        *written = v.len();
    }
    Ok(())
}

entry! {
    fn cublasLtCreate(handle: *mut cublasLtHandle_t) {
        if handle.is_null() {
            return Err(INVALID_VALUE);
        }
        blas::LIB.load().map_err(|e| {
            trace("cublasLt", e);
            NOT_INITIALIZED
        })?;
        *handle = Box::into_raw(Box::new(Handle { blas: Box::new(blas::internal_handle()) }));
        Ok(())
    }
    fn cublasLtDestroy(handle: cublasLtHandle_t) {
        if handle.is_null() {
            return Err(NOT_INITIALIZED);
        }
        drop(Box::from_raw(handle));
        Ok(())
    }
    fn cublasLtMatmulDescCreate(desc: *mut cublasLtMatmulDesc_t, compute: c_int, scale: u32) {
        let mut a = Attrs::default();
        a.set(DESC_COMPUTE_TYPE, compute);
        a.set(DESC_SCALE_TYPE, scale);
        a.set(DESC_TRANSA, 0i32);
        a.set(DESC_TRANSB, 0i32);
        a.set(DESC_EPILOGUE, EPI_DEFAULT);
        create(desc, a)
    }
    fn cublasLtMatmulDescDestroy(desc: cublasLtMatmulDesc_t) { destroy(desc) }
    fn cublasLtMatmulDescSetAttribute(desc: cublasLtMatmulDesc_t, attr: c_int, buf: *const c_void, size: usize) {
        set_attr(desc, attr, buf, size)
    }
    fn cublasLtMatmulDescGetAttribute(desc: cublasLtMatmulDesc_t, attr: c_int, buf: *mut c_void, size: usize,
                                      written: *mut usize) {
        get_attr(desc, attr, buf, size, written)
    }
    fn cublasLtMatrixLayoutCreate(layout: *mut cublasLtMatrixLayout_t, ty: u32, rows: u64, cols: u64, ld: i64) {
        let mut a = Attrs::default();
        a.set(LAYOUT_TYPE, ty);
        a.set(LAYOUT_ORDER, ORDER_COL);
        a.set(LAYOUT_ROWS, rows);
        a.set(LAYOUT_COLS, cols);
        a.set(LAYOUT_LD, ld);
        a.set(LAYOUT_BATCH_COUNT, 1i32);
        a.set(LAYOUT_STRIDED_BATCH_OFFSET, 0i64);
        create(layout, a)
    }
    fn cublasLtMatrixLayoutDestroy(layout: cublasLtMatrixLayout_t) { destroy(layout) }
    fn cublasLtMatrixLayoutSetAttribute(layout: cublasLtMatrixLayout_t, attr: c_int, buf: *const c_void, size: usize) {
        set_attr(layout, attr, buf, size)
    }
    fn cublasLtMatrixLayoutGetAttribute(layout: cublasLtMatrixLayout_t, attr: c_int, buf: *mut c_void, size: usize,
                                        written: *mut usize) {
        get_attr(layout, attr, buf, size, written)
    }
    fn cublasLtMatmulPreferenceCreate(pref: *mut cublasLtMatmulPreference_t) { create(pref, Attrs::default()) }
    fn cublasLtMatmulPreferenceDestroy(pref: cublasLtMatmulPreference_t) { destroy(pref) }
    fn cublasLtMatmulPreferenceSetAttribute(pref: cublasLtMatmulPreference_t, attr: c_int, buf: *const c_void,
                                            size: usize) {
        set_attr(pref, attr, buf, size)
    }
    fn cublasLtMatmulPreferenceGetAttribute(pref: cublasLtMatmulPreference_t, attr: c_int, buf: *mut c_void,
                                            size: usize, written: *mut usize) {
        get_attr(pref, attr, buf, size, written)
    }
    fn cublasLtMatmulAlgoGetHeuristic(handle: cublasLtHandle_t, desc: cublasLtMatmulDesc_t, a: cublasLtMatrixLayout_t,
                                      b: cublasLtMatrixLayout_t, c: cublasLtMatrixLayout_t, d: cublasLtMatrixLayout_t,
                                      _pref: cublasLtMatmulPreference_t, requested: c_int,
                                      results: *mut cublasLtMatmulHeuristicResult_t, count: *mut c_int) {
        if handle.is_null() {
            return Err(NOT_INITIALIZED);
        }
        if requested <= 0 || results.is_null() || count.is_null() {
            return Err(INVALID_VALUE);
        }
        obj(desc)?;
        for l in [a, b, c, d] {
            layout(l)?;
        }
        *results = cublasLtMatmulHeuristicResult_t {
            algo: cublasLtMatmulAlgo_t { data: [0; 8] },
            workspace_size: 0,
            state: SUCCESS,
            waves_count: 1.0,
            reserved: [0; 4],
        };
        *count = 1;
        Ok(())
    }
    fn cublasLtMatmul(handle: cublasLtHandle_t, desc: cublasLtMatmulDesc_t, alpha: *const c_void, a: *const c_void,
                      ad: cublasLtMatrixLayout_t, b: *const c_void, bd: cublasLtMatrixLayout_t, beta: *const c_void,
                      c: *const c_void, cd: cublasLtMatrixLayout_t, d: *mut c_void, dd: cublasLtMatrixLayout_t,
                      _algo: *const cublasLtMatmulAlgo_t, _workspace: *mut c_void, _size: usize, _stream: *mut c_void) {
        matmul(handle, desc, alpha, a, ad, b, bd, beta, c, cd, d, dd)
    }
    fn cublasLtLoggerSetLevel(_level: c_int) { Ok(()) }
    fn cublasLtLoggerSetMask(_mask: c_int) { Ok(()) }
    fn cublasLtLoggerForceDisable() { Ok(()) }
    fn cublasLtLoggerSetCallback(_cb: *mut c_void) { Ok(()) }
    fn cublasLtLoggerSetFile(_file: *mut c_void) { Ok(()) }
    fn cublasLtLoggerOpenFile(_path: *const c_char) { Ok(()) }
}

/// cublasLtGetVersion: 12.4.0, as cublasGetVersion reports
#[no_mangle]
pub extern "system" fn cublasLtGetVersion() -> usize {
    120400
}

#[no_mangle]
pub extern "system" fn cublasLtGetCudartVersion() -> usize {
    12080
}

#[no_mangle]
pub unsafe extern "system" fn cublasLtGetStatusName(st: St) -> *const c_char {
    blas::cublasGetStatusName(st)
}

#[no_mangle]
pub unsafe extern "system" fn cublasLtGetStatusString(st: St) -> *const c_char {
    blas::cublasGetStatusString(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_round_trip() {
        for &x in &[0.0f32, 1.0, -2.5, 65504.0, 6.1e-5, 5.96e-8, 0.1, 1e6] {
            let h = f32_to_half(x);
            let y = half_to_f32(h);
            let rel = if x.abs() > 1e5 { 0.0 } else { (y - x).abs() / x.abs().max(6e-8) };
            assert!(x.abs() > 65504.0 && y.is_infinite() || rel < 1e-3, "{x} -> {h:#x} -> {y}");
        }
        assert_eq!(f32_to_half(1.0), 0x3c00);
        assert_eq!(f32_to_bf16(1.0), 0x3f80);
    }
}
