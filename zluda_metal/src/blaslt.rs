//! cuBLASLt on the AGX backend (ZLUDA_METAL_BACKEND=agx): the cublasLt* entry points of libcublasLt, exported from
//! this library (a `libcublasLt.so.12` link to libzluda_metal.so serves applications linked with cuBLASLt).
//!
//! cublasLtMatmul runs on cuBLAS's GEMM kernels (src/blas.rs: blas/gen_kernels.py's MLIR, GPU -> AIR -> AGX): D =
//! epilogue(alpha op(A) op(B) + beta C). Row-major layouts are the column-major transposes (a row-major D computes
//! D^T = op(B)^T op(A)^T), C is copied to D first when they differ, and the epilogue (bias, ReLU, GELU) is one more
//! kernel over D (blas/gen_kernels.py's lt_epilogue_*). Heuristics return one algorithm with no workspace.
//!
//! Implemented (README, cuBLASLt): handle, version; matmul descriptors (compute and scale type, pointer mode,
//! transposes, epilogues DEFAULT / RELU / BIAS / RELU_BIAS / GELU / GELU_BIAS with the bias pointer and batch
//! stride), matrix layouts (type, order COL / ROW, rows, columns, leading dimension, batch count and stride),
//! preferences, AlgoGetHeuristic, Matmul for f32, f64, and f16 / bf16 data with f32 accumulation (C / D in the data
//! type or f32). src/blaslt/more.rs: the *Init functions (descriptors in the caller's storage), GetProperty, the
//! heuristics cache and CPU mask settings, AlgoGetHeuristicForStream, the emulation descriptor.
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::agx::{self, Arg};
use crate::blas::{fail, gemm_launch, i32v, launch, R};
use crate::blas::{cublasStatus_t, CUBLAS_STATUS_INVALID_VALUE, CUBLAS_STATUS_NOT_SUPPORTED, CUBLAS_STATUS_SUCCESS};
use std::os::raw::{c_char, c_int, c_void};

const CUBLAS_STATUS_NOT_INITIALIZED: cublasStatus_t = 1;

// cudaDataType_t
const R_32F: u32 = 0;
const R_64F: u32 = 1;
const R_16F: u32 = 2;
const R_16BF: u32 = 14;
const R_8I: u32 = 3;
const R_32I: u32 = 10;

// cublasLtOrder_t
const ORDER_COL: i32 = 0;
const ORDER_ROW: i32 = 1;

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

// cublasLtEpilogue_t
const EPI_DEFAULT: u32 = 1;
const EPI_RELU: u32 = 2;
const EPI_BIAS: u32 = 4;
const EPI_RELU_BIAS: u32 = 6;
const EPI_GELU: u32 = 32;
const EPI_GELU_BIAS: u32 = 36;

const OP_N: i32 = 0;

type Status = cublasStatus_t;

fn status(r: R) -> Status {
    match r {
        Ok(()) => CUBLAS_STATUS_SUCCESS,
        Err(e) => e,
    }
}

pub struct Handle;
pub type cublasLtHandle_t = *mut Handle;

#[derive(Clone)]
pub struct MatmulDesc {
    compute: i32,
    scale: u32,
    pointer_mode: i32,
    ta: i32,
    tb: i32,
    epilogue: u32,
    bias: u64,
    bias_stride: i64,
}
pub type cublasLtMatmulDesc_t = *mut MatmulDesc;

#[derive(Clone, Copy)]
pub struct Layout {
    ty: u32,
    order: i32,
    rows: u64,
    cols: u64,
    ld: i64,
    batch: i32,
    stride: i64,
}
pub type cublasLtMatrixLayout_t = *mut Layout;

/// Fits cublasLtMatmulPreferenceOpaque_t (96 bytes), which cublasLtMatmulPreferenceInit fills in place
pub struct Preference {
    /// every attribute as set (cublasLtMatmulPreferenceGetAttribute reads them back), in pref_width's slots
    attrs: [i64; 12],
}
pub type cublasLtMatmulPreference_t = *mut Preference;

/// cublasLtMatmulHeuristicResult_t
#[repr(C)]
pub struct HeuristicResult {
    algo: [u64; 8],
    workspace_size: usize,
    state: Status,
    waves_count: f32,
    reserved: [c_int; 4],
}

/// Reads an attribute value of up to 8 bytes (integers of their size, little-endian)
unsafe fn read_attr(buf: *const c_void, size: usize) -> Result<i64, Status> {
    if buf.is_null() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    Ok(match size {
        1 => *(buf as *const i8) as i64,
        2 => *(buf as *const i16) as i64,
        4 => std::ptr::read_unaligned(buf as *const i32) as i64,
        8 => std::ptr::read_unaligned(buf as *const i64),
        _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
    })
}

unsafe fn write_attr(buf: *mut c_void, size: usize, written: *mut usize, v: i64, width: usize) -> R {
    if !written.is_null() {
        *written = width;
    }
    if size == 0 && buf.is_null() {
        return Ok(());
    }
    if buf.is_null() || size < width {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    match width {
        4 => std::ptr::write_unaligned(buf as *mut i32, v as i32),
        _ => std::ptr::write_unaligned(buf as *mut i64, v),
    }
    Ok(())
}

fn flip(op: i32) -> i32 {
    if op == OP_N {
        1
    } else {
        OP_N
    }
}

/// The operation on the stored (column-major) matrix: a row-major matrix is stored as its transpose
fn stored_op(op: i32, order: i32) -> i32 {
    if order == ORDER_ROW {
        flip(op)
    } else {
        op
    }
}

fn type_name(t: u32) -> Option<&'static str> {
    match t {
        R_32F => Some("f32"),
        R_64F => Some("f64"),
        R_16F => Some("f16"),
        R_16BF => Some("bf16"),
        R_8I => Some("i8"),
        R_32I => Some("i32"),
        _ => None,
    }
}

fn elem_size(t: u32) -> u64 {
    match t {
        R_64F => 8,
        R_32F | R_32I => 4,
        R_8I => 1,
        _ => 2,
    }
}

unsafe fn half_to_f32(h: u16) -> f32 {
    let s = ((h >> 15) as u32) << 31;
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as u32;
    let bits = if e == 0 {
        if m == 0 {
            s
        } else {
            return f32::from_bits(s) + (if s != 0 { -1.0 } else { 1.0 }) * (m as f32) * 2f32.powi(-24);
        }
    } else if e == 31 {
        s | 0x7f80_0000 | (m << 13)
    } else {
        s | (((e - 15 + 127) as u32) << 23) | (m << 13)
    };
    f32::from_bits(bits)
}

/// alpha / beta as the GEMM kernels take them: f64 for f64 data, i32 for the int8 GEMM (scale type R_32I only),
/// else f32
unsafe fn scale_bytes(desc: &MatmulDesc, p: *const c_void, f64_gemm: bool, int_gemm: bool) -> Result<Vec<u8>, Status> {
    if p.is_null() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let size = elem_size(desc.scale) as usize;
    let mut raw = vec![0u8; size];
    if desc.pointer_mode == 1 {
        let (hp, n) = agx::host_pointer(p as u64).ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        if (n as usize) < size {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        std::ptr::copy_nonoverlapping(hp, raw.as_mut_ptr(), size);
    } else {
        std::ptr::copy_nonoverlapping(p as *const u8, raw.as_mut_ptr(), size);
    }
    if int_gemm {
        return if desc.scale == R_32I { Ok(raw) } else { Err(CUBLAS_STATUS_NOT_SUPPORTED) };
    }
    let v: f64 = match desc.scale {
        R_64F => f64::from_le_bytes(raw[..8].try_into().unwrap()),
        R_32F => f32::from_le_bytes(raw[..4].try_into().unwrap()) as f64,
        R_16F => half_to_f32(u16::from_le_bytes([raw[0], raw[1]])) as f64,
        R_16BF => f32::from_bits((u16::from_le_bytes([raw[0], raw[1]]) as u32) << 16) as f64,
        _ => return Err(CUBLAS_STATUS_NOT_SUPPORTED),
    };
    Ok(if f64_gemm { v.to_le_bytes().to_vec() } else { (v as f32).to_le_bytes().to_vec() })
}

fn batch_stride(l: &Layout) -> i64 {
    if l.batch <= 1 {
        0
    } else {
        l.stride
    }
}

/// The epilogue kernel over D's stored m x n matrices (or the copy src -> D, mode 0)
unsafe fn epilogue(t: &str, m: i64, n: i64, batch: i32, src: (u64, i64, i64, i64), dst: (u64, i64, i64, i64),
                   mode: i32, bias: u64, baxis: i32, bstride: i64) -> R {
    let total = m * n * batch as i64;
    if total == 0 {
        return Ok(());
    }
    if total > i32::MAX as i64 {
        return Err(fail("cublasLt: matrices beyond 2^31 elements are not supported", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    let grid = (total as u64).div_ceil(256).clamp(1, 1 << 16) as u32;
    let bias = if bias == 0 { dst.0 } else { bias };
    launch(&format!("lt_epilogue_{t}"), [grid, 1, 1], [256, 1, 1], &[
        i32v(total as i32), i32v(m as i32), i32v(n as i32), Arg::Addr(src.0), i32v(src.1 as i32), i32v(src.2 as i32),
        i32v(src.3 as i32), Arg::Addr(dst.0), i32v(dst.1 as i32), i32v(dst.2 as i32), i32v(dst.3 as i32), i32v(mode),
        Arg::Addr(bias), i32v(baxis), i32v(bstride as i32),
    ])
}

/// The GEMM kernel of the data types of A, B, C and D (None: not supported)
fn gemm_name(a: u32, b: u32, c: u32, d: u32) -> Option<&'static str> {
    Some(match (a, b, c, d) {
        (R_32F, R_32F, R_32F, R_32F) => "sgemm",
        (R_64F, R_64F, R_64F, R_64F) => "dgemm",
        (R_16F, R_16F, R_16F, R_16F) => "gemm_f16_f16",
        (R_16F, R_16F, R_32F, R_32F) => "gemm_f16_f32",
        (R_16BF, R_16BF, R_16BF, R_16BF) => "gemm_bf16_bf16",
        (R_16BF, R_16BF, R_32F, R_32F) => "gemm_bf16_f32",
        // int8 operands, int32 C / D and arithmetic (CUBLAS_COMPUTE_32I; torch._int_mm's matmul)
        (R_8I, R_8I, R_32I, R_32I) => "gemm_i8_i32",
        // int8 operands, f32 C / D (CUBLAS_COMPUTE_32F, f32 scale; any epilogue)
        (R_8I, R_8I, R_32F, R_32F) => "gemm_i8_f32",
        _ => return None,
    })
}

/// What cublasLtMatmul would refuse before running: the data types, D's and C's shapes against op(A) op(B), the
/// batch counts, the orders and the epilogue (none on int32 results)
fn check(desc: &MatmulDesc, al: &Layout, bl: &Layout, cl: &Layout, dl: &Layout) -> R {
    let name = gemm_name(al.ty, bl.ty, cl.ty, dl.ty).ok_or(CUBLAS_STATUS_NOT_SUPPORTED)?;
    if cl.order != dl.order || cl.rows != dl.rows || cl.cols != dl.cols {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (m, n) = (dl.rows as i64, dl.cols as i64);
    let k = if desc.ta == OP_N { al.cols as i64 } else { al.rows as i64 };
    let a_ok = if desc.ta == OP_N { al.rows as i64 == m } else { al.cols as i64 == m };
    let b_ok = if desc.tb == OP_N { bl.rows as i64 == k && bl.cols as i64 == n } else { bl.cols as i64 == k && bl.rows as i64 == n };
    if !a_ok || !b_ok {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let batch = dl.batch.max(1);
    if [al, bl, cl].iter().any(|l| l.batch > 1 && l.batch != batch) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if [al, bl, cl, dl].iter().any(|l| l.order != ORDER_COL && l.order != ORDER_ROW) {
        return Err(CUBLAS_STATUS_NOT_SUPPORTED);
    }
    match desc.epilogue {
        EPI_DEFAULT => Ok(()),
        EPI_RELU | EPI_BIAS | EPI_RELU_BIAS | EPI_GELU | EPI_GELU_BIAS if name != "gemm_i8_i32" => Ok(()),
        _ => Err(CUBLAS_STATUS_NOT_SUPPORTED),
    }
}

/// The one algorithm (id 0): cublasLtMatmulAlgo_t's 8 words hold the configuration attributes set on it (word k:
/// attribute k; the inner and cluster shape ids share word 7), which Matmul does not use
const ALGO_WORDS: usize = 8;

unsafe fn matmul(desc: &MatmulDesc, alpha: *const c_void, a: u64, al: &Layout, b: u64, bl: &Layout, beta: *const c_void,
                 c: u64, cl: &Layout, d: u64, dl: &Layout) -> R {
    if !crate::backend::use_agx() {
        return Err(fail("cuBLASLt needs ZLUDA_METAL_BACKEND=agx", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    let name = gemm_name(al.ty, bl.ty, cl.ty, dl.ty).ok_or_else(|| {
        fail(format!("cublasLtMatmul: data types A {} B {} C {} D {} are not supported", al.ty, bl.ty, cl.ty, dl.ty),
             CUBLAS_STATUS_NOT_SUPPORTED)
    })?;
    let int_gemm = name == "gemm_i8_i32";
    let dt = type_name(dl.ty).ok_or(CUBLAS_STATUS_NOT_SUPPORTED)?;
    if cl.order != dl.order || cl.rows != dl.rows || cl.cols != dl.cols {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (m, n) = (dl.rows as i64, dl.cols as i64);
    let k = if desc.ta == OP_N { al.cols as i64 } else { al.rows as i64 };
    let a_ok = if desc.ta == OP_N { al.rows as i64 == m } else { al.cols as i64 == m };
    let b_ok = if desc.tb == OP_N { bl.rows as i64 == k && bl.cols as i64 == n } else { bl.cols as i64 == k && bl.rows as i64 == n };
    if !a_ok || !b_ok {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let batch = dl.batch.max(1);
    for l in [al, bl, cl] {
        if l.batch > 1 && l.batch != batch {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
    }
    let (mode, has_bias) = match desc.epilogue {
        EPI_DEFAULT => (0, false),
        EPI_RELU => (1, false),
        EPI_BIAS => (2, true),
        EPI_RELU_BIAS => (3, true),
        EPI_GELU => (4, false),
        EPI_GELU_BIAS => (6, true),
        e => return Err(fail(format!("cublasLtMatmul: epilogue {e} is not supported"), CUBLAS_STATUS_NOT_SUPPORTED)),
    };
    if has_bias && desc.bias == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if int_gemm && mode != 0 {
        return Err(fail("cublasLtMatmul: epilogues on int32 results are not supported", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    let f64g = name == "dgemm";
    let (alb, beb) = (scale_bytes(desc, alpha, f64g, int_gemm)?, scale_bytes(desc, beta, f64g, int_gemm)?);
    let beta_zero = beb.iter().all(|&x| x == 0)
        || (!f64g && !int_gemm && f32::from_le_bytes(beb[..4].try_into().unwrap()) == 0.0);
    // D's stored (column-major) shape, and the operands of the column-major GEMM
    let row = dl.order == ORDER_ROW;
    let (gm, gn) = if row { (n, m) } else { (m, n) };
    let (p0, l0, op0, p1, l1, op1) = if row {
        (b, bl, stored_op(flip(desc.tb), bl.order), a, al, stored_op(flip(desc.ta), al.order))
    } else {
        (a, al, stored_op(desc.ta, al.order), b, bl, stored_op(desc.tb, bl.order))
    };
    if [l0.order, l1.order, dl.order].iter().any(|o| *o != ORDER_COL && *o != ORDER_ROW) {
        return Err(fail("cublasLtMatmul: only the COL and ROW orders are supported", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    let big = |v: i64| v > i32::MAX as i64;
    if [gm, gn, k, l0.ld, l1.ld, dl.ld, cl.ld].iter().any(|v| big(*v)) {
        return Err(fail("cublasLt: dimensions beyond 2^31 are not supported", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    // C -> D when beta reads it from another matrix
    if !beta_zero && c != d {
        if int_gemm {
            // (the epilogue kernel computes in floats: int32 columns copied as bytes, in memory the CPU shares)
            let es = elem_size(dl.ty);
            for bi in 0..batch as i64 {
                for j in 0..gn {
                    let at = |p: u64, l: &Layout| p + ((bi * batch_stride(l) + j * l.ld) as u64) * es;
                    let (sp, _) = agx::host_pointer(at(c, cl)).ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
                    let (dp, _) = agx::host_pointer(at(d, dl)).ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
                    std::ptr::copy(sp, dp, gm as usize * es as usize);
                }
            }
        } else {
            epilogue(dt, gm, gn, batch, (c, 1, cl.ld, batch_stride(cl)), (d, 1, dl.ld, batch_stride(dl)), 0, 0, 0, 0)?;
        }
    }
    if k == 0 {
        // alpha op(A) op(B) is empty: D = beta C (with beta 1 the copy above; other betas are not supported)
        let one = if int_gemm { 1i32.to_le_bytes().to_vec() } else if f64g { 1f64.to_le_bytes().to_vec() } else { 1f32.to_le_bytes().to_vec() };
        if !beta_zero && beb != one {
            return Err(fail("cublasLtMatmul: k = 0 with beta other than 0 and 1", CUBLAS_STATUS_NOT_SUPPORTED));
        }
        if beta_zero {
            let z = vec![0u8; (gm * gn) as usize * elem_size(dl.ty) as usize];
            for bi in 0..batch as i64 {
                for j in 0..gn {
                    let (hp, _) = agx::host_pointer(d + ((bi * batch_stride(dl) + j * dl.ld) as u64) * elem_size(dl.ty))
                        .ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
                    std::ptr::copy_nonoverlapping(z.as_ptr(), hp, gm as usize * elem_size(dl.ty) as usize);
                }
            }
        }
    } else {
        gemm_launch(name, op0, op1, gm as c_int, gn as c_int, k as c_int, alb, p0, l0.ld as c_int, batch_stride(l0),
                    p1, l1.ld as c_int, batch_stride(l1), beb, d, dl.ld as c_int, batch_stride(dl), batch)?;
    }
    if mode != 0 {
        // the bias is per row of D: a column index of the stored transpose of a row-major D
        epilogue(dt, gm, gn, batch, (d, 1, dl.ld, batch_stride(dl)), (d, 1, dl.ld, batch_stride(dl)), mode, desc.bias,
                 row as i32, desc.bias_stride)?;
    }
    Ok(())
}

/// The word, bit offset and size of a configuration attribute in cublasLtMatmulAlgo_t: ID (int32), TILE_ID,
/// SPLITK_NUM, REDUCTION_SCHEME, CTA_SWIZZLING, CUSTOM_OPTION, STAGES_ID (uint32), INNER_SHAPE_ID and
/// CLUSTER_SHAPE_ID (uint16, word 7)
fn config_slot(attr: u32) -> Result<(usize, u32, usize), Status> {
    Ok(match attr {
        0..=6 => (attr as usize, 0, 4),
        7 => (7, 0, 2),
        8 => (7, 16, 2),
        _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
    })
}

/// An attribute value of `sz` bytes into buf (with buf null and size 0: only its size into written)
unsafe fn attr_out(v: u64, sz: usize, buf: *mut c_void, size: usize, written: *mut usize) -> R {
    if !written.is_null() {
        *written = sz;
    }
    if buf.is_null() && size == 0 {
        return if written.is_null() { Err(CUBLAS_STATUS_INVALID_VALUE) } else { Ok(()) };
    }
    if buf.is_null() || size < sz {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    std::ptr::copy_nonoverlapping(v.to_le_bytes().as_ptr(), buf as *mut u8, sz);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
unsafe fn algo_check(h: cublasLtHandle_t, desc: cublasLtMatmulDesc_t, a: cublasLtMatrixLayout_t, b: cublasLtMatrixLayout_t,
                     c: cublasLtMatrixLayout_t, d: cublasLtMatrixLayout_t, algo: *const [u64; ALGO_WORDS],
                     result: *mut HeuristicResult) -> R {
    if h.is_null() {
        return Err(CUBLAS_STATUS_NOT_INITIALIZED);
    }
    if desc.is_null() || a.is_null() || b.is_null() || c.is_null() || d.is_null() || algo.is_null() || result.is_null()
        || (*algo)[0] as u32 != 0
    {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    check(&*desc, &*a, &*b, &*c, &*d)?;
    *result = HeuristicResult { algo: *algo, workspace_size: 0, state: CUBLAS_STATUS_SUCCESS, waves_count: 1.0,
                                reserved: [0; 4] };
    Ok(())
}

/// cublasLtMatrixTransformDesc: the scale type, pointer mode and the operations on A and B
pub struct TransformDesc {
    scale: u32,
    pointer_mode: i32,
    ta: i32,
    tb: i32,
}
pub type cublasLtMatrixTransformDesc_t = *mut TransformDesc;

/// A scale factor (of the transform's scale type) in its pointer mode, as f64
unsafe fn transform_scalar(d: &TransformDesc, p: *const c_void) -> Result<f64, Status> {
    if p.is_null() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let size = elem_size(d.scale) as usize;
    let mut raw = [0u8; 8];
    if d.pointer_mode == 1 {
        let (hp, n) = agx::host_pointer(p as u64).ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        if (n as usize) < size {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        std::ptr::copy_nonoverlapping(hp, raw.as_mut_ptr(), size);
    } else {
        std::ptr::copy_nonoverlapping(p as *const u8, raw.as_mut_ptr(), size);
    }
    Ok(match d.scale {
        R_64F => f64::from_le_bytes(raw),
        R_32F => f32::from_le_bytes(raw[..4].try_into().unwrap()) as f64,
        _ => return Err(CUBLAS_STATUS_NOT_SUPPORTED),
    })
}

/// (row stride, column stride) of op(X)(i, j) in X's layout
fn layout_strides(l: &Layout, op: i32) -> (i64, i64) {
    let (rs, cs) = if l.order == ORDER_ROW { (l.ld, 1) } else { (1, l.ld) };
    if op == OP_N {
        (rs, cs)
    } else {
        (cs, rs)
    }
}

/// C = alpha op(A) + beta op(B) for f32 / f64 matrices of any of the COL / ROW orders (an order conversion when
/// B is absent), batched as the layouts' strides say: cuBLAS's geam kernel, a launch per batch
#[allow(clippy::too_many_arguments)]
unsafe fn transform(d: &TransformDesc, alpha: *const c_void, a: u64, al: &Layout, beta: *const c_void, b: u64,
                    bl: Option<&Layout>, c: u64, cl: &Layout) -> R {
    if !crate::backend::use_agx() {
        return Err(fail("cuBLASLt needs ZLUDA_METAL_BACKEND=agx", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    let (m, n) = (cl.rows as i64, cl.cols as i64);
    let shape_ok = |l: &Layout, op: i32| if op == OP_N { l.rows as i64 == m && l.cols as i64 == n } else { l.cols as i64 == m && l.rows as i64 == n };
    if ![d.ta, d.tb].iter().all(|&o| matches!(o, 0..=2)) || !shape_ok(al, d.ta) || bl.is_some_and(|l| !shape_ok(l, d.tb)) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let ls: Vec<&Layout> = [Some(al), bl, Some(cl)].into_iter().flatten().collect();
    if ls.iter().any(|l| l.order != ORDER_COL && l.order != ORDER_ROW) {
        return Err(fail("cublasLtMatrixTransform: only the COL and ROW orders are supported", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    if ls.iter().any(|l| l.ty != cl.ty) || !matches!((cl.ty, d.scale), (R_32F, R_32F) | (R_64F, R_64F)) {
        return Err(fail(format!("cublasLtMatrixTransform: data type {} with scale type {}", cl.ty, d.scale),
                        CUBLAS_STATUS_NOT_SUPPORTED));
    }
    let batch = cl.batch.max(1);
    if ls.iter().any(|l| l.batch > 1 && l.batch != batch) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let al_v = transform_scalar(d, alpha)?;
    let be_v = if bl.is_some() { transform_scalar(d, beta)? } else { 0.0 };
    if m == 0 || n == 0 {
        return Ok(());
    }
    let (ars, acs) = layout_strides(al, d.ta);
    let (brs, bcs) = bl.map_or((0, 0), |l| layout_strides(l, d.tb));
    let (crs, ccs) = layout_strides(cl, OP_N);
    let big = |v: i64| v > i32::MAX as i64;
    if [m, n, ars, acs, brs, bcs, crs, ccs].iter().any(|v| big(*v)) {
        return Err(fail("cuBLASLt: dimensions beyond 2^31 are not supported", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    // (B not read where beta is 0: A's address stands in for an absent B)
    let (b, bl) = match bl {
        Some(l) if b != 0 => (b, l),
        _ => (a, al),
    };
    let es = elem_size(cl.ty);
    for q in 0..batch as i64 {
        let at = |p: u64, l: &Layout| p + (q * batch_stride(l) * es as i64) as u64;
        let (pa, pb, pc) = (at(a, al), at(b, bl), at(c, cl));
        let (m, n) = (m as i32, n as i32);
        let (ars, acs, brs, bcs, crs, ccs) = (ars as i32, acs as i32, brs as i32, bcs as i32, crs as i32, ccs as i32);
        if cl.ty == R_64F {
            crate::blas::geam_launch::<f64>(m, n, 0, al_v, pa, 0, ars, acs, 0, 0, be_v, pb, 0, brs, bcs, pc, 0, crs, ccs)?;
        } else {
            crate::blas::geam_launch::<f32>(m, n, 0, al_v as f32, pa, 0, ars, acs, 0, 0, be_v as f32, pb, 0, brs, bcs, pc,
                                            0, crs, ccs)?;
        }
    }
    Ok(())
}

/// cublasLtMatmulAlgoGetHeuristic(ForStream): one algorithm for what Matmul runs, none (NOT_SUPPORTED) for what
/// it refuses
unsafe fn heuristic(h: cublasLtHandle_t, desc: cublasLtMatmulDesc_t, l: [cublasLtMatrixLayout_t; 4], requested: c_int,
                    results: *mut HeuristicResult, count: *mut c_int) -> R {
    if h.is_null() {
        return Err(CUBLAS_STATUS_NOT_INITIALIZED);
    }
    if desc.is_null() || l.iter().any(|p| p.is_null()) || requested < 1 || results.is_null() || count.is_null() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if let Err(e) = check(&*desc, &*l[0], &*l[1], &*l[2], &*l[3]) {
        *count = 0;
        return Err(e);
    }
    *results = HeuristicResult { algo: [0; ALGO_WORDS], workspace_size: 0, state: CUBLAS_STATUS_SUCCESS,
                                 waves_count: 1.0, reserved: [0; 4] };
    *count = 1;
    Ok(())
}

// ================================================================================================= entry points

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> Status {
            // the work already queued on the context's streams comes first (stream order); refused during a capture
            if !crate::cuda::library_sync(stringify!($name)) {
                return crate::blas::CUBLAS_STATUS_NOT_SUPPORTED;
            }
            status((|| -> R { $body })())
        }
    )*};
}

entry! {
    fn cublasLtCreate(h: *mut cublasLtHandle_t) {
        if h.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        if !crate::backend::use_agx() {
            return Err(fail("cuBLASLt needs ZLUDA_METAL_BACKEND=agx", CUBLAS_STATUS_NOT_SUPPORTED));
        }
        crate::blas::library()?;
        *h = Box::into_raw(Box::new(Handle));
        Ok(())
    }
    fn cublasLtDestroy(h: cublasLtHandle_t) {
        if h.is_null() {
            return Err(CUBLAS_STATUS_NOT_INITIALIZED);
        }
        drop(Box::from_raw(h));
        Ok(())
    }
    fn cublasLtMatmulDescCreate(d: *mut cublasLtMatmulDesc_t, compute: c_int, scale: u32) {
        if d.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *d = Box::into_raw(Box::new(MatmulDesc { compute, scale, pointer_mode: 0, ta: OP_N, tb: OP_N,
                                                  epilogue: EPI_DEFAULT, bias: 0, bias_stride: 0 }));
        Ok(())
    }
    fn cublasLtMatmulDescDestroy(d: cublasLtMatmulDesc_t) {
        if !d.is_null() {
            drop(Box::from_raw(d));
        }
        Ok(())
    }
    fn cublasLtMatmulDescSetAttribute(d: cublasLtMatmulDesc_t, attr: c_int, buf: *const c_void, size: usize) {
        let d = d.as_mut().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let v = read_attr(buf, size)?;
        match attr {
            DESC_COMPUTE_TYPE => d.compute = v as i32,
            DESC_SCALE_TYPE => d.scale = v as u32,
            DESC_POINTER_MODE => d.pointer_mode = v as i32,
            DESC_TRANSA => d.ta = v as i32,
            DESC_TRANSB => d.tb = v as i32,
            DESC_TRANSC => {
                if v != OP_N as i64 {
                    return Err(CUBLAS_STATUS_NOT_SUPPORTED);
                }
            }
            DESC_EPILOGUE => d.epilogue = v as u32,
            DESC_BIAS_POINTER => d.bias = v as u64,
            DESC_BIAS_BATCH_STRIDE => d.bias_stride = v,
            // other attributes (fill mode, scale pointers of fp8, ...): accepted, without effect
            _ => {}
        }
        Ok(())
    }
    fn cublasLtMatmulDescGetAttribute(d: cublasLtMatmulDesc_t, attr: c_int, buf: *mut c_void, size: usize,
                                      written: *mut usize) {
        let d = d.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let (v, w) = match attr {
            DESC_COMPUTE_TYPE => (d.compute as i64, 4),
            DESC_SCALE_TYPE => (d.scale as i64, 4),
            DESC_POINTER_MODE => (d.pointer_mode as i64, 4),
            DESC_TRANSA => (d.ta as i64, 4),
            DESC_TRANSB => (d.tb as i64, 4),
            DESC_TRANSC => (0, 4),
            DESC_EPILOGUE => (d.epilogue as i64, 4),
            DESC_BIAS_POINTER => (d.bias as i64, 8),
            DESC_BIAS_BATCH_STRIDE => (d.bias_stride, 8),
            _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
        };
        write_attr(buf, size, written, v, w)
    }
    fn cublasLtMatrixLayoutCreate(l: *mut cublasLtMatrixLayout_t, ty: u32, rows: u64, cols: u64, ld: i64) {
        if l.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        if type_name(ty).is_none() {
            return Err(CUBLAS_STATUS_NOT_SUPPORTED);
        }
        *l = Box::into_raw(Box::new(Layout { ty, order: ORDER_COL, rows, cols, ld, batch: 1, stride: 0 }));
        Ok(())
    }
    fn cublasLtMatrixLayoutDestroy(l: cublasLtMatrixLayout_t) {
        if !l.is_null() {
            drop(Box::from_raw(l));
        }
        Ok(())
    }
    fn cublasLtMatrixLayoutSetAttribute(l: cublasLtMatrixLayout_t, attr: c_int, buf: *const c_void, size: usize) {
        let l = l.as_mut().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let v = read_attr(buf, size)?;
        match attr {
            LAYOUT_TYPE => l.ty = v as u32,
            LAYOUT_ORDER => l.order = v as i32,
            LAYOUT_ROWS => l.rows = v as u64,
            LAYOUT_COLS => l.cols = v as u64,
            LAYOUT_LD => l.ld = v,
            LAYOUT_BATCH_COUNT => l.batch = v as i32,
            LAYOUT_STRIDED_BATCH_OFFSET => l.stride = v,
            _ => return Err(CUBLAS_STATUS_NOT_SUPPORTED),
        }
        Ok(())
    }
    fn cublasLtMatrixLayoutGetAttribute(l: cublasLtMatrixLayout_t, attr: c_int, buf: *mut c_void, size: usize,
                                        written: *mut usize) {
        let l = l.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let (v, w) = match attr {
            LAYOUT_TYPE => (l.ty as i64, 4),
            LAYOUT_ORDER => (l.order as i64, 4),
            LAYOUT_ROWS => (l.rows as i64, 8),
            LAYOUT_COLS => (l.cols as i64, 8),
            LAYOUT_LD => (l.ld, 8),
            LAYOUT_BATCH_COUNT => (l.batch as i64, 4),
            LAYOUT_STRIDED_BATCH_OFFSET => (l.stride, 8),
            _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
        };
        write_attr(buf, size, written, v, w)
    }
    fn cublasLtMatmulPreferenceCreate(p: *mut cublasLtMatmulPreference_t) {
        if p.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *p = Box::into_raw(Box::new(Preference { attrs: [0; 12] }));
        Ok(())
    }
    fn cublasLtMatmulPreferenceDestroy(p: cublasLtMatmulPreference_t) {
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
        Ok(())
    }
    fn cublasLtMatmulPreferenceSetAttribute(p: cublasLtMatmulPreference_t, attr: c_int, buf: *const c_void,
                                            size: usize) {
        let p = p.as_mut().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let v = read_attr(buf, size)?;
        // kept for GetAttribute; none has an effect (heuristics return one algorithm with no workspace)
        p.attrs[pref_width(attr)?.0] = v;
        Ok(())
    }
    fn cublasLtMatmulPreferenceGetAttribute(p: cublasLtMatmulPreference_t, attr: c_int, buf: *mut c_void, size: usize,
                                            written: *mut usize) {
        let p = p.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        write_attr(buf, size, written, p.attrs[pref_width(attr)?.0], pref_width(attr)?.1)
    }
    fn cublasLtMatmulAlgoGetHeuristic(h: cublasLtHandle_t, desc: cublasLtMatmulDesc_t, a: cublasLtMatrixLayout_t,
                                      b: cublasLtMatrixLayout_t, c: cublasLtMatrixLayout_t, d: cublasLtMatrixLayout_t,
                                      _pref: cublasLtMatmulPreference_t, requested: c_int,
                                      results: *mut HeuristicResult, count: *mut c_int) {
        heuristic(h, desc, [a, b, c, d], requested, results, count)
    }
    fn cublasLtMatmulAlgoGetIds(h: cublasLtHandle_t, _compute: c_int, _scale: u32, at: u32, bt: u32, ct: u32, dt: u32,
                                requested: c_int, ids: *mut c_int, count: *mut c_int) {
        if h.is_null() {
            return Err(CUBLAS_STATUS_NOT_INITIALIZED);
        }
        if requested < 0 || count.is_null() || (requested > 0 && ids.is_null()) {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *count = 0;
        if requested > 0 && gemm_name(at, bt, ct, dt).is_some() {
            *ids = 0;
            *count = 1;
        }
        Ok(())
    }
    fn cublasLtMatmulAlgoInit(h: cublasLtHandle_t, _compute: c_int, _scale: u32, at: u32, bt: u32, ct: u32, dt: u32,
                              id: c_int, algo: *mut [u64; ALGO_WORDS]) {
        if h.is_null() {
            return Err(CUBLAS_STATUS_NOT_INITIALIZED);
        }
        if algo.is_null() || id != 0 {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        gemm_name(at, bt, ct, dt).ok_or(CUBLAS_STATUS_NOT_SUPPORTED)?;
        *algo = [0; ALGO_WORDS];
        Ok(())
    }
    fn cublasLtMatmulAlgoCheck(h: cublasLtHandle_t, desc: cublasLtMatmulDesc_t, a: cublasLtMatrixLayout_t,
                               b: cublasLtMatrixLayout_t, c: cublasLtMatrixLayout_t, d: cublasLtMatrixLayout_t,
                               algo: *const [u64; ALGO_WORDS], result: *mut HeuristicResult) {
        algo_check(h, desc, a, b, c, d, algo, result)
    }
    fn cublasLtMatmulAlgoCheckForStream(h: cublasLtHandle_t, desc: cublasLtMatmulDesc_t, a: cublasLtMatrixLayout_t,
                                        b: cublasLtMatrixLayout_t, c: cublasLtMatrixLayout_t, d: cublasLtMatrixLayout_t,
                                        algo: *const [u64; ALGO_WORDS], result: *mut HeuristicResult, _stream: *mut c_void) {
        algo_check(h, desc, a, b, c, d, algo, result)
    }
    fn cublasLtMatmulAlgoCapGetAttribute(algo: *const [u64; ALGO_WORDS], attr: u32, buf: *mut c_void, size: usize,
                                         written: *mut usize) {
        if algo.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        // the one algorithm's capabilities: (value, its size in bytes)
        let (v, sz): (u64, usize) = match attr {
            0 => (0, 4),                         // SPLITK_SUPPORT
            1 => (0, 4),                         // REDUCTION_SCHEME_MASK: none
            2 => (0, 4),                         // CTA_SWIZZLING_SUPPORT
            3 => (1, 4),                         // STRIDED_BATCH_SUPPORT
            4 => (1, 4),                         // OUT_OF_PLACE_RESULT_SUPPORT
            5 => (0, 4),                         // UPLO_SUPPORT
            6 | 13 => (0, 4),                    // TILE_IDS, STAGES_IDS: [UNDEFINED]
            7 => (0, 4),                         // CUSTOM_OPTION_MAX
            10 => (0, 4),                        // CUSTOM_MEMORY_ORDER
            11 => (1 | 2, 4),                    // POINTER_MODE_MASK: host, device
            12 => ((EPI_DEFAULT | EPI_RELU | EPI_BIAS | EPI_GELU) as u64, 4), // EPILOGUE_MASK
            14 => (0, 4),                        // LD_NEGATIVE
            15 => (0, 8),                        // NUMERICAL_IMPL_FLAGS
            16..=19 => (1, 4),                   // MIN_ALIGNMENT_{A,B,C,D}_BYTES
            21..=23 => (0, 4),                   // pointer-array batches, emulation, grouped
            _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
        };
        attr_out(v, sz, buf, size, written)
    }
    fn cublasLtMatmulAlgoConfigSetAttribute(algo: *mut [u64; ALGO_WORDS], attr: u32, buf: *const c_void, size: usize) {
        if algo.is_null() || buf.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        let (word, shift, sz) = config_slot(attr)?;
        if size != sz {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        let mut raw = [0u8; 8];
        std::ptr::copy_nonoverlapping(buf as *const u8, raw.as_mut_ptr(), sz);
        let v = u64::from_le_bytes(raw);
        // the algorithm id: only 0
        if attr == 0 && v != 0 {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        let mask = if sz == 8 { u64::MAX } else { ((1u64 << (8 * sz)) - 1) << shift };
        let w = &mut (*algo)[word];
        *w = (*w & !mask) | ((v << shift) & mask);
        Ok(())
    }
    fn cublasLtMatmulAlgoConfigGetAttribute(algo: *const [u64; ALGO_WORDS], attr: u32, buf: *mut c_void, size: usize,
                                            written: *mut usize) {
        if algo.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        let (word, shift, sz) = config_slot(attr)?;
        let v = ((*algo)[word] >> shift) & if sz == 8 { u64::MAX } else { (1u64 << (8 * sz)) - 1 };
        attr_out(v, sz, buf, size, written)
    }
    // logging: nothing is logged, so the logger's settings are accepted and have no effect
    fn cublasLtLoggerSetLevel(_level: c_int) { Ok(()) }
    fn cublasLtLoggerSetMask(_mask: c_int) { Ok(()) }
    fn cublasLtLoggerForceDisable() { Ok(()) }
    fn cublasLtLoggerSetCallback(_cb: *mut c_void) { Ok(()) }
    fn cublasLtLoggerSetFile(_file: *mut c_void) { Ok(()) }
    fn cublasLtLoggerOpenFile(_path: *const c_char) { Ok(()) }
    fn cublasLtMatmul(h: cublasLtHandle_t, desc: cublasLtMatmulDesc_t, alpha: *const c_void, a: *const c_void,
                      al: cublasLtMatrixLayout_t, b: *const c_void, bl: cublasLtMatrixLayout_t, beta: *const c_void,
                      c: *const c_void, cl: cublasLtMatrixLayout_t, d: *mut c_void, dl: cublasLtMatrixLayout_t,
                      _algo: *const c_void, _workspace: *mut c_void, _ws: usize, _stream: *mut c_void) {
        if h.is_null() {
            return Err(CUBLAS_STATUS_NOT_INITIALIZED);
        }
        let desc = desc.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let (al, bl, cl, dl) = (al.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?, bl.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?,
                                cl.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?, dl.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?);
        matmul(desc, alpha, a as u64, al, b as u64, bl, beta, c as u64, cl, d as u64, dl)
    }
    fn cublasLtMatrixTransformDescCreate(d: *mut cublasLtMatrixTransformDesc_t, scale: u32) {
        if d.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *d = Box::into_raw(Box::new(TransformDesc { scale, pointer_mode: 0, ta: OP_N, tb: OP_N }));
        Ok(())
    }
    fn cublasLtMatrixTransformDescInit_internal(d: cublasLtMatrixTransformDesc_t, size: usize, scale: u32) {
        // the caller's storage (cublasLtMatrixTransformDescOpaque_t, 64 bytes)
        if d.is_null() || size < std::mem::size_of::<TransformDesc>() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        std::ptr::write(d, TransformDesc { scale, pointer_mode: 0, ta: OP_N, tb: OP_N });
        Ok(())
    }
    fn cublasLtMatrixTransformDescDestroy(d: cublasLtMatrixTransformDesc_t) {
        if !d.is_null() {
            drop(Box::from_raw(d));
        }
        Ok(())
    }
    fn cublasLtMatrixTransformDescSetAttribute(d: cublasLtMatrixTransformDesc_t, attr: c_int, buf: *const c_void,
                                               size: usize) {
        let d = d.as_mut().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let v = read_attr(buf, size)?;
        match attr {
            0 => d.scale = v as u32,
            1 => d.pointer_mode = v as i32,
            2 => d.ta = v as i32,
            3 => d.tb = v as i32,
            _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
        }
        Ok(())
    }
    fn cublasLtMatrixTransformDescGetAttribute(d: cublasLtMatrixTransformDesc_t, attr: c_int, buf: *mut c_void,
                                               size: usize, written: *mut usize) {
        let d = d.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let v = match attr {
            0 => d.scale as i64,
            1 => d.pointer_mode as i64,
            2 => d.ta as i64,
            3 => d.tb as i64,
            _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
        };
        write_attr(buf, size, written, v, 4)
    }
    fn cublasLtMatrixTransform(h: cublasLtHandle_t, d: cublasLtMatrixTransformDesc_t, alpha: *const c_void,
                               a: *const c_void, al: cublasLtMatrixLayout_t, beta: *const c_void, b: *const c_void,
                               bl: cublasLtMatrixLayout_t, c: *mut c_void, cl: cublasLtMatrixLayout_t,
                               _stream: *mut c_void) {
        if h.is_null() {
            return Err(CUBLAS_STATUS_NOT_INITIALIZED);
        }
        let d = d.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let (al, cl) = (al.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?, cl.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?);
        // B absent (a null layout or pointer): C = alpha op(A)
        let bl = if b.is_null() { None } else { bl.as_ref() };
        transform(d, alpha, a as u64, al, beta, b as u64, bl, c as u64, cl)
    }
}

#[no_mangle]
pub unsafe extern "system" fn cublasLtGetVersion() -> usize {
    120400
}

#[no_mangle]
pub unsafe extern "system" fn cublasLtGetCudartVersion() -> usize {
    12040
}

#[no_mangle]
pub unsafe extern "system" fn cublasLtGetStatusName(st: cublasStatus_t) -> *const c_char {
    crate::blas::cublasGetStatusName(st)
}

#[no_mangle]
pub unsafe extern "system" fn cublasLtGetStatusString(st: cublasStatus_t) -> *const c_char {
    crate::blas::cublasGetStatusString(st)
}

/// A matmul preference attribute's index and width in bytes (the cuBLASLt documentation's types): search mode,
/// reduction scheme mask, the four minimum alignments (uint32), the maximum workspace, the implementation mask
/// (uint64), the maximum waves count (float, kept as its bits)
fn pref_width(attr: c_int) -> Result<(usize, usize), cublasStatus_t> {
    match attr {
        0 | 3 | 5 | 6 | 7 | 8 | 9 => Ok((attr as usize, 4)),
        1 => Ok((1, 8)),
        12 => Ok((2, 8)), // slot 2: attribute 2 is not defined
        _ => Err(CUBLAS_STATUS_INVALID_VALUE),
    }
}

mod more;
