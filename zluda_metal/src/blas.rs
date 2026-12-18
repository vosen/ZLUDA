//! cuBLAS on the AGX backend (ZLUDA_METAL_BACKEND=agx): the cublas* entry points of libcublas, exported from this
//! library (a `libcublas.so.12` link to libzluda_metal.so serves applications linked with cuBLAS).
//!
//! The device code is MLIR (blas/gen_kernels.py, the GPU dialect) compiled by the LLVM fork's MLIR: GPU -> AIR
//! (convert-gpu-to-air) -> an AGX object (gpu-module-to-binary with `#air.target<chip = "agx-g14c">`), see build.rs.
//! Its kernels take each pointer and each scalar as one argument, in order ([`agx::Arg`]). Vectors are (pointer,
//! offset, increment) with BLAS's negative increments as an offset; matrices are column-major with explicit row
//! and column strides, so transposes are strides. Reductions are one launch (the last block combines the
//! blocks' partials). Launches are synchronous, after the work queued on the context's streams (`cuda::library_sync`).
//!
//! Implemented (README, cuBLAS): handle and modes, Set/GetVector / Matrix (and Async); S/D level 1 (with rot,
//! rotg, rotm, rotmg), gemv (batched), gbmv, symv, sbmv, spmv, ger, syr, syr2, trmv / trsv in full, band and
//! packed storage, gemm (strided-batched, batched with device pointer arrays), symm, syrk, syr2k, syrkx, trmm,
//! trsm, geam, dgmm; C/Z axpy, scal, copy, swap, dotu, dotc, nrm2, asum, rot, gemv, gemm; Hgemm, GemmEx and their
//! batched forms for f16, bf16, f32 and f64 data; the _64 entry points. Structured matrices are expanded to dense
//! copies (the geam kernel); float / half GEMMs run on the SIMD-group matrix kernel (zero-padded copies where its
//! tiles do not divide the shape). The mixed-precision gemv batches, rotation Ex forms, emulation settings and
//! logger callback are in blas/more.rs, cublasXt in blas/xt.rs.
#![allow(non_snake_case, dead_code, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::agx::{self, Arg};
use std::collections::HashMap;
use std::os::raw::{c_char, c_int, c_void};
use std::sync::{Mutex, OnceLock};

pub type cublasStatus_t = c_int;
pub const CUBLAS_STATUS_SUCCESS: cublasStatus_t = 0;
pub const CUBLAS_STATUS_NOT_INITIALIZED: cublasStatus_t = 1;
pub const CUBLAS_STATUS_ALLOC_FAILED: cublasStatus_t = 3;
pub const CUBLAS_STATUS_INVALID_VALUE: cublasStatus_t = 7;
pub const CUBLAS_STATUS_ARCH_MISMATCH: cublasStatus_t = 8;
pub const CUBLAS_STATUS_MAPPING_ERROR: cublasStatus_t = 11;
pub const CUBLAS_STATUS_EXECUTION_FAILED: cublasStatus_t = 13;
pub const CUBLAS_STATUS_INTERNAL_ERROR: cublasStatus_t = 14;
pub const CUBLAS_STATUS_NOT_SUPPORTED: cublasStatus_t = 15;

const OP_N: c_int = 0;
const OP_T: c_int = 1;
const OP_C: c_int = 2;
const POINTER_MODE_DEVICE: c_int = 1;

// cudaDataType_t
const CUDA_R_32F: c_int = 0;
const CUDA_R_64F: c_int = 1;
const CUDA_R_16F: c_int = 2;
const CUDA_R_16BF: c_int = 14;
const CUDA_R_8I: c_int = 3;
const CUDA_R_32I: c_int = 10;

/// A handle for the libraries built on cuBLAS (cuSOLVER): default stream, host pointer mode
pub(crate) fn internal_handle() -> Handle {
    Handle { stream: std::ptr::null_mut(), pointer_mode: 0, math_mode: 0, atomics_mode: 0, sm_count_target: 0, emu: [0; 6] }
}

pub struct Handle {
    stream: *mut c_void,
    pointer_mode: c_int,
    math_mode: c_int,
    atomics_mode: c_int,
    sm_count_target: c_int,
    /// the emulation settings (recorded only): strategy, special values, mantissa control, max mantissa bits,
    /// mantissa bit offset, mantissa bit count pointer
    emu: [i64; 6],
}
pub type cublasHandle_t = *mut Handle;

pub(crate) type R = Result<(), cublasStatus_t>;

fn status(r: R) -> cublasStatus_t {
    match r {
        Ok(()) => CUBLAS_STATUS_SUCCESS,
        Err(e) => e,
    }
}

pub(crate) fn fail(msg: impl std::fmt::Display, st: cublasStatus_t) -> cublasStatus_t {
    if std::env::var_os("ZLUDA_BLAS_TRACE").is_some() || st == CUBLAS_STATUS_EXECUTION_FAILED {
        eprintln!("[zluda blas] {msg}");
    }
    st
}

/// The kernels (blas/zluda_blas.agx.o), loaded once
pub(crate) fn library() -> Result<&'static agx::Library, cublasStatus_t> {
    static LIB: OnceLock<Result<agx::Library, String>> = OnceLock::new();
    LIB.get_or_init(|| agx::Library::from_object(include_bytes!(concat!(env!("OUT_DIR"), "/zluda_blas.agx.o"))))
        .as_ref()
        .map_err(|e| fail(format!("cannot load the BLAS kernels: {e}"), CUBLAS_STATUS_NOT_INITIALIZED))
}

fn kernel(name: &str) -> Result<agx::Kernel, cublasStatus_t> {
    static CACHE: OnceLock<Mutex<HashMap<String, agx::Kernel>>> = OnceLock::new();
    let c = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(k) = c.lock().unwrap().get(name) {
        return Ok(k.clone());
    }
    let k = library()?.kernel(name).map_err(|e| fail(e, CUBLAS_STATUS_INTERNAL_ERROR))?;
    c.lock().unwrap().insert(name.to_string(), k.clone());
    Ok(k)
}

pub(crate) fn launch(name: &str, grid: [u32; 3], block: [u32; 3], args: &[Arg]) -> R {
    if !crate::backend::use_agx() {
        return Err(fail("cuBLAS needs ZLUDA_METAL_BACKEND=agx", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    // a context a kernel faulted in (src/cuda.rs, sticky errors) runs nothing more
    if crate::cuda::current_sticky() != 0 {
        return Err(CUBLAS_STATUS_EXECUTION_FAILED);
    }
    // a fault of the kernel is the context's sticky error, reported by the next CUDA call (as an asynchronous
    // cuBLAS launch); an error of the launch itself fails this call
    match crate::cuda::launch_result(kernel(name)?.launch_args(grid, block, args, 0)) {
        0 => Ok(()),
        e => Err(fail(format!("{name}: launch failed ({e})"), CUBLAS_STATUS_EXECUTION_FAILED)),
    }
}

pub(crate) fn i32v(v: i32) -> Arg<'static> {
    Arg::Value(v.to_le_bytes().to_vec())
}

/// A device buffer for partial results, freed on drop
pub(crate) struct Tmp(pub(crate) u64);
impl Tmp {
    fn new(bytes: u64) -> Result<Tmp, cublasStatus_t> {
        agx::alloc(bytes.max(16)).map(Tmp).map_err(|_| CUBLAS_STATUS_ALLOC_FAILED)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        agx::free(self.0);
    }
}

unsafe fn dev_read<T: Copy>(addr: u64) -> Result<T, cublasStatus_t> {
    let (p, n) = agx::host_pointer(addr).ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
    if (n as usize) < std::mem::size_of::<T>() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    Ok(std::ptr::read_unaligned(p as *const T))
}

unsafe fn dev_write<T: Copy>(addr: u64, v: T) -> R {
    let (p, n) = agx::host_pointer(addr).ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
    if (n as usize) < std::mem::size_of::<T>() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    std::ptr::write_unaligned(p as *mut T, v);
    Ok(())
}

/// A scalar argument (alpha, beta) in the handle's pointer mode
unsafe fn scalar<T: Copy>(h: cublasHandle_t, p: *const T) -> Result<T, cublasStatus_t> {
    if p.is_null() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if (*h).pointer_mode == POINTER_MODE_DEVICE {
        dev_read(p as u64)
    } else {
        Ok(*p)
    }
}

/// A scalar result in the handle's pointer mode
unsafe fn result<T: Copy>(h: cublasHandle_t, p: *mut T, v: T) -> R {
    if p.is_null() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if (*h).pointer_mode == POINTER_MODE_DEVICE {
        dev_write(p as u64, v)
    } else {
        *p = v;
        Ok(())
    }
}

fn check(h: cublasHandle_t) -> R {
    if h.is_null() {
        Err(CUBLAS_STATUS_NOT_INITIALIZED)
    } else {
        Ok(())
    }
}

/// (offset, increment) of a BLAS vector of n elements
fn vec_of(n: i32, inc: i32) -> (i32, i32) {
    if inc < 0 {
        ((n - 1) * -inc, inc)
    } else {
        (0, inc)
    }
}

fn grid1(n: i32, block: u32) -> u32 {
    ((n.max(1) as u32).div_ceil(block)).clamp(1, 1024)
}

/// Element types of the S / D routines
/// Whether a scalar's bytes are zero (+0 or -0 in each `w`-byte component): alpha = 0 must not read A or B (the
/// reference BLAS), so NaN there stays out of the result
fn zero_scalar(v: &[u8], w: usize) -> bool {
    !v.is_empty() && v.chunks(w).all(|c| c[..c.len() - 1].iter().all(|&x| x == 0) && c[c.len() - 1] & 0x7f == 0)
}

pub(crate) trait Elem: Copy + Default + 'static {
    const P: &'static str;
    fn bytes(self) -> Vec<u8>;
    fn to_f64(self) -> f64;
    fn from_f64(v: f64) -> Self;
}
impl Elem for f32 {
    const P: &'static str = "s";
    fn bytes(self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }
    fn to_f64(self) -> f64 {
        self as f64
    }
    fn from_f64(v: f64) -> Self {
        v as f32
    }
}
impl Elem for f64 {
    const P: &'static str = "d";
    fn bytes(self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }
    fn to_f64(self) -> f64 {
        self
    }
    fn from_f64(v: f64) -> Self {
        v
    }
}

// ------------------------------------------------------------------------------------------------- level 1

unsafe fn axpy<T: Elem>(h: cublasHandle_t, n: c_int, alpha: *const T, x: *const T, incx: c_int, y: *mut T, incy: c_int) -> R {
    check(h)?;
    let a = scalar(h, alpha)?;
    if n <= 0 {
        return Ok(());
    }
    let (xo, xi) = vec_of(n, incx);
    let (yo, yi) = vec_of(n, incy);
    launch(&format!("{}axpy", T::P), [grid1(n, 256), 1, 1], [256, 1, 1], &[
        i32v(n), Arg::Value(a.bytes()), Arg::Addr(x as u64), i32v(xo), i32v(xi), Arg::Addr(y as u64), i32v(yo), i32v(yi),
    ])
}

pub(crate) unsafe fn scal<T: Elem>(h: cublasHandle_t, n: c_int, alpha: *const T, x: *mut T, incx: c_int) -> R {
    check(h)?;
    let a = scalar(h, alpha)?;
    if n <= 0 || incx <= 0 {
        return Ok(());
    }
    launch(&format!("{}scal", T::P), [grid1(n, 256), 1, 1], [256, 1, 1], &[
        i32v(n), Arg::Value(a.bytes()), Arg::Addr(x as u64), i32v(0), i32v(incx),
    ])
}

pub(crate) unsafe fn copy_swap<T: Elem>(h: cublasHandle_t, n: c_int, x: *mut T, incx: c_int, y: *mut T, incy: c_int, swap: bool) -> R {
    check(h)?;
    if n <= 0 {
        return Ok(());
    }
    let (xo, xi) = vec_of(n, incx);
    let (yo, yi) = vec_of(n, incy);
    launch(&format!("{}copy", T::P), [grid1(n, 256), 1, 1], [256, 1, 1], &[
        i32v(n), i32v(swap as i32), Arg::Addr(x as u64), i32v(xo), i32v(xi), Arg::Addr(y as u64), i32v(yo), i32v(yi),
    ])
}

/// op 0 dot, 1 sum of squares, 2 sum of |x|: the sum, in one launch (blocks of 256 threads; the last block to
/// finish adds the blocks' partial sums)
unsafe fn reduce<T: Elem>(n: c_int, op: i32, x: u64, incx: c_int, y: u64, incy: c_int) -> Result<T, cublasStatus_t> {
    let sz = std::mem::size_of::<T>() as u64;
    let g = ((n as u32).div_ceil(256)).clamp(1, reduce_blocks());
    let part = Tmp::new(g as u64 * sz)?;
    let res = Tmp::new(sz)?;
    let cnt = Tmp::new(16)?;
    dev_write::<u32>(cnt.0, 0)?;
    let (xo, xi) = vec_of(n, incx);
    let (yo, yi) = vec_of(n, incy);
    launch(&format!("{}sum", T::P), [g, 1, 1], [256, 1, 1], &[
        i32v(n), i32v(op), Arg::Addr(x), i32v(xo), i32v(xi), Arg::Addr(y), i32v(yo), i32v(yi), Arg::Addr(part.0),
        Arg::Addr(cnt.0), Arg::Addr(res.0),
    ])?;
    dev_read::<T>(res.0)
}

fn reduce_blocks() -> u32 {
    std::env::var("ZLUDA_BLAS_REDUCE_BLOCKS").ok().and_then(|s| s.parse().ok()).unwrap_or(128)
}

unsafe fn dot<T: Elem>(h: cublasHandle_t, n: c_int, x: *const T, incx: c_int, y: *const T, incy: c_int, r: *mut T) -> R {
    check(h)?;
    let v = if n <= 0 { T::default() } else { reduce::<T>(n, 0, x as u64, incx, y as u64, incy)? };
    result(h, r, v)
}

pub(crate) unsafe fn nrm2<T: Elem>(h: cublasHandle_t, n: c_int, x: *const T, incx: c_int, r: *mut T) -> R {
    check(h)?;
    let v = if n <= 0 || incx <= 0 {
        T::default()
    } else {
        T::from_f64(reduce::<T>(n, 1, x as u64, incx, x as u64, incx)?.to_f64().sqrt())
    };
    result(h, r, v)
}

unsafe fn asum<T: Elem>(h: cublasHandle_t, n: c_int, x: *const T, incx: c_int, r: *mut T) -> R {
    check(h)?;
    let v = if n <= 0 || incx <= 0 { T::default() } else { reduce::<T>(n, 2, x as u64, incx, x as u64, incx)? };
    result(h, r, v)
}

/// the 1-based index of the first element of largest (min false) / smallest |x|, in one launch
pub(crate) unsafe fn amax<T: Elem>(h: cublasHandle_t, n: c_int, x: *const T, incx: c_int, r: *mut c_int, min: bool) -> R {
    check(h)?;
    if n <= 0 || incx <= 0 {
        return result(h, r, 0);
    }
    let sz = std::mem::size_of::<T>() as u64;
    let g = ((n as u32).div_ceil(256)).clamp(1, reduce_blocks());
    let (pv, pi) = (Tmp::new(g as u64 * sz)?, Tmp::new(g as u64 * 4)?);
    let (cnt, ri) = (Tmp::new(16)?, Tmp::new(16)?);
    dev_write::<u32>(cnt.0, 0)?;
    launch(&format!("{}amax1", T::P), [g, 1, 1], [256, 1, 1], &[
        i32v(n), i32v(min as i32), Arg::Addr(x as u64), i32v(0), i32v(incx), Arg::Addr(pv.0), Arg::Addr(pi.0),
        Arg::Addr(cnt.0), Arg::Addr(ri.0),
    ])?;
    result(h, r, dev_read::<c_int>(ri.0)?)
}

// ------------------------------------------------------------------------------------------------- level 2 / 3

fn op_ok(op: c_int) -> bool {
    matches!(op, OP_N | OP_T | OP_C)
}

/// (row stride, column stride) of op(A) for a column-major A with leading dimension ld
fn strides(op: c_int, ld: c_int) -> (i32, i32) {
    if op == OP_N {
        (1, ld)
    } else {
        (ld, 1)
    }
}

pub(crate) unsafe fn gemv<T: Elem>(h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, alpha: *const T, a: *const T, lda: c_int,
                        x: *const T, incx: c_int, beta: *const T, y: *mut T, incy: c_int) -> R {
    gemv_sb(h, trans, m, n, alpha, a, lda, 0, x, incx, 0, beta, y, incy, 0, 1)
}

/// A GEMM (a batch of `batch` matrices `sa` / `sb` / `sc` elements apart): kernel `name`, alpha and beta as the
/// accumulation type's bytes. Float outputs run on the SIMD-group matrix kernel for the part of C that is a
/// multiple of its tile (and k of 8), the register-tiled kernel on the rest (the remaining k, the bottom rows and
/// the right columns); f16 / bf16 outputs through an f32 copy of C.
pub(crate) unsafe fn gemm_launch(name: &str, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: Vec<u8>, a: u64,
                      lda: c_int, sa: i64, b: u64, ldb: c_int, sb: i64, beta: Vec<u8>, c: u64, ldc: c_int, sc: i64,
                      batch: c_int) -> R {
    gemm_launch_p(name, ta, tb, m, n, k, alpha, a, lda, sa, b, ldb, sb, beta, c, ldc, sc, batch, None)
}

/// gemm_launch, or with `parr` (device arrays of the A, B and C pointers of each batch: cublas<t>gemmBatched) the
/// kernels read the batch's matrices from them: aligned shapes on the SIMD-group matrix kernel, small ones on the
/// register-tiled kernel, one launch either way (large unaligned ones as one GEMM per batch)
unsafe fn gemm_launch_p(name: &str, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: Vec<u8>, a: u64,
                        lda: c_int, sa: i64, b: u64, ldb: c_int, sb: i64, beta: Vec<u8>, c: u64, ldc: c_int, sc: i64,
                        batch: c_int, parr: Option<[u64; 3]>) -> R {
    if !op_ok(ta) || !op_ok(tb) || m < 0 || n < 0 || k < 0 || batch < 0 || ldc < m.max(1)
        || lda < (if ta == OP_N { m } else { k }).max(1) || ldb < (if tb == OP_N { k } else { n }).max(1)
    {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if m == 0 || n == 0 || batch == 0 {
        return Ok(());
    }
    // alpha = 0: C = beta C, A and B not read: a product with no k
    let k = if zero_scalar(&alpha, if alpha.len() == 2 { 2 } else if alpha.len() == 4 || name.starts_with('c') { 4 } else { 8 }) { 0 } else { k };
    let big = |v: i64| v > i32::MAX as i64 || v < i32::MIN as i64;
    // evenly spaced pointer arrays (C blocks not overlapping): the strided-batched paths, one launch
    // (ZLUDA_BLAS_UNIFORM=0 disables)
    // (only where the pointer-array paths lose: one GEMM per batch for unaligned matrix-kernel shapes with beta, or
    // gemm_tiny's shapes; aligned ones stay on the pointer-array matrix kernel: 48^3 x64 10.1 against 22.6 us)
    let beta_nz0 = beta.iter().any(|&x| x != 0) && !(beta.len() == 4 && f32::from_le_bytes(beta[..4].try_into().unwrap()) == 0.0);
    let mma_name = matches!(name, "sgemm" | "gemm_f16_f32" | "gemm_bf16_f32" | "gemm_f16_f16" | "gemm_bf16_bf16");
    let loops = mma_name && m >= 16 && n >= 16 && k >= 8 && (m % 16 != 0 || n % 16 != 0) && beta_nz0;
    let tiny = matches!(name, "sgemm" | "dgemm") && (m < 16 || n < 16) && m as i64 * n as i64 * k as i64 <= TINY_WORK;
    if let Some([pa, pb, pc]) = parr.filter(|_| batch > 1 && (loops || tiny) && std::env::var("ZLUDA_BLAS_UNIFORM").as_deref() != Ok("0")) {
        let (ab, cb): (u64, u64) = match name {
            "sgemm" => (4, 4),
            "dgemm" => (8, 8),
            "gemm_f16_f32" | "gemm_bf16_f32" => (2, 4),
            "gemm_i8_i32" => (1, 4),
            _ => (2, 2),
        };
        if let (Some((a0, ua)), Some((b0, ub)), Some((c0, uc))) = (uniform(pa as _, batch, ab, 0)?, uniform(pb as _, batch, ab, 0)?,
                                                                   uniform(pc as _, batch, cb, ldc as i64 * n as i64)?) {
            let fits = |v: i64| !big(v.saturating_mul(batch as i64)) && v.unsigned_abs() <= (i32::MAX / 2) as u64;
            if fits(ua) && fits(ub) && fits(uc) {
                return gemm_launch_p(name, ta, tb, m, n, k, alpha, a0, lda, ua, b0, ldb, ub, beta, c0, ldc, uc, batch, None);
            }
        }
    }
    if big(sa) || big(sb) || big(sc) || big(sc * batch as i64) || big(ldc as i64 * n as i64) {
        return Err(fail("matrices beyond 2^31 elements are not supported", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    // int8 operands into an f32 C: dense f16 copies of A and B (int8 is exact in f16), then the f16 -> f32 GEMM;
    // pointer arrays as one GEMM per batch
    if name == "gemm_i8_f32" {
        if let Some(arr) = parr {
            for i in 0..batch {
                let p = |q: u64| dev_read::<u64>(q + 8 * i as u64);
                gemm_launch_p(name, ta, tb, m, n, k, alpha.clone(), p(arr[0])?, lda, 0, p(arr[1])?, ldb, 0, beta.clone(),
                              p(arr[2])?, ldc, 0, 1, None)?;
            }
            return Ok(());
        }
        if k == 0 {
            return gemm_launch_p("gemm_f16_f32", ta, tb, m, n, 0, alpha, a, lda, 0, b, ldb, 0, beta, c, ldc, sc, batch, None);
        }
        let (ar, ac) = if ta == OP_N { (m, k) } else { (k, m) };
        let (br, bc) = if tb == OP_N { (k, n) } else { (n, k) };
        let (na, nb) = (elems(ar, ac)?, elems(br, bc)?);
        elems(na, batch)?;
        elems(nb, batch)?;
        let fa = Tmp::new(na as u64 * batch as u64 * 2)?;
        let fb = Tmp::new(nb as u64 * batch as u64 * 2)?;
        cvt_launch("cvt_i8_f16", ar, ac, a, lda, sa as i32, fa.0, ar, na, batch)?;
        cvt_launch("cvt_i8_f16", br, bc, b, ldb, sb as i32, fb.0, br, nb, batch)?;
        return gemm_launch_p("gemm_f16_f32", ta, tb, m, n, k, alpha, fa.0, ar, na as i64, fb.0, br, nb as i64, beta, c, ldc,
                             sc, batch, None);
    }
    let g = Gemm { ta, tb, a, lda, sa, b, ldb, sb, c, ldc, sc, batch, parr };
    // tiny products (m or n under 16, a workgroup each mostly idle): one thread per element of every batch's C
    // ({p}gemm_tiny; ZLUDA_BLAS_TINY=0 disables)
    // dgemm of at most 128^2 outputs and a short k (below split K's 128): the emulated f64 is compute bound, so one
    // thread per element beats the 32 x 32 register tiles' few workgroups (64^3 207.1 -> 100.5 us; ZLUDA_BLAS_DTINY=0
    // disables)
    let dtiny = name == "dgemm" && batch == 1 && m as i64 * n as i64 <= 16384 && k < 128
        && std::env::var("ZLUDA_BLAS_DTINY").as_deref() != Ok("0");
    if matches!(name, "sgemm" | "dgemm") && parr.is_none() && (((m < 16 || n < 16) && m as i64 * n as i64 * k as i64 <= TINY_WORK) || dtiny)
        && std::env::var("ZLUDA_BLAS_TINY").as_deref() != Ok("0")
    {
        let (ars, acs) = strides(ta, lda);
        let (brs, bcs) = strides(tb, ldb);
        let tot = m as i64 * n as i64 * batch as i64;
        if tot <= i32::MAX as i64 {
            return launch(&format!("{}gemm_tiny", &name[..1]), [grid1(tot as i32, 256), 1, 1], [256, 1, 1], &[
                i32v(m), i32v(n), i32v(k), Arg::Value(alpha.clone()), Arg::Addr(a), i32v(ars), i32v(acs), i32v(sa as i32),
                Arg::Addr(b), i32v(brs), i32v(bcs), i32v(sb as i32), Arg::Value(beta.clone()), Arg::Addr(c), i32v(ldc),
                i32v(sc as i32), i32v(batch),
            ]);
        }
    }
    // GEMMs for the matrix kernel (f32, f16, bf16 operands) with one side under 16 (f32 past gemm_tiny and from
    // m n k = 2^22, below that the batched GEMV after this; f16 / bf16 from 2^16): the narrow operand padded to 16
    // with zeros (pad_<type>), the matrix kernel into an f32 scratch P (m x 16 or 16 x n), then C = alpha P + beta C
    // (ksum_<C's type>). Simulated, against the batched GEMV (f32) or the register-tiled kernel (half): sgemm NN
    // 1024x8x1024 48.4 -> 27.0 us, 4096x15x4096 1584 -> 129, TN 4096x4x1024 91.1 -> 43.6 (but 256x8x1024 16.4 ->
    // 23.4, hence 2^22); GemmEx f16 -> f16 NN 256x8x1024 478.8 -> 22.9, TN 1024x8x256 79.6 -> 18.2, and as a GEMV
    // (the mixed-precision gemvBatched's form) NN 1x4096x1024 530.4 -> 46.1, TN 1024x1x4096 1147.8 -> 44.1
    // (ZLUDA_BLAS_NARROW_PAD=N sets f32's least m n k, 0 disables)
    let narrow_mma = match name {
        "sgemm" => Some(("gemm_mma_f32", "f32", None)),
        "gemm_f16_f32" => Some(("gemm_mma_f16", "f16", None)),
        "gemm_bf16_f32" => Some(("gemm_mma_bf16", "bf16", None)),
        "gemm_f16_f16" => Some(("gemm_mma_f16", "f16", Some("f16"))),
        "gemm_bf16_bf16" => Some(("gemm_mma_bf16", "bf16", Some("bf16"))),
        _ => None,
    };
    let pad_env = std::env::var("ZLUDA_BLAS_NARROW_PAD").ok().and_then(|v| v.parse::<i64>().ok());
    let pad_min = if name == "sgemm" { pad_env.unwrap_or(1 << 22) } else { 1 << 16 };
    if let Some((mk, at, half)) = narrow_mma.filter(|_| {
        parr.is_none() && batch == 1 && ((m < 16) != (n < 16)) && k >= 8 && pad_env != Some(0)
            && m as i64 * n as i64 * k as i64 >= pad_min && std::env::var_os("ZLUDA_BLAS_NO_MMA").is_none()
    }) {
        let esz: u64 = if at == "f32" { 4 } else { 2 };
        let one = 1f32.to_le_bytes().to_vec();
        let zero = 0f32.to_le_bytes().to_vec();
        let pn = format!("pad_{at}");
        // P (pm x pn, leading dimension pm)
        let (pm, pnc) = if n < 16 { (m, 16) } else { (16, n) };
        let p = Tmp::new(elems(pm, pnc)? as u64 * 4)?;
        let (_q, gp) = if n < 16 {
            // B16 (k x 16) = op(B) and zero columns
            let (brs, bcs) = strides(tb, ldb);
            let q = Tmp::new(elems(k, 16)? as u64 * esz)?;
            pad_launch(&pn, k, 16, k, n, b, brs, bcs, 0, q.0, k, 0, 1)?;
            let gp = Gemm { tb: OP_N, b: q.0, ldb: k, sb: 0, c: p.0, ldc: pm, sc: 0, ..g };
            (q, gp)
        } else {
            // A16 (16 x k) = op(A) and zero rows
            let (ars, acs) = strides(ta, lda);
            let q = Tmp::new(elems(16, k)? as u64 * esz)?;
            pad_launch(&pn, 16, k, m, k, a, ars, acs, 0, q.0, 16, 0, 1)?;
            let gp = Gemm { ta: OP_N, a: q.0, lda: 16, sa: 0, c: p.0, ldc: pm, sc: 0, ..g };
            (q, gp)
        };
        gemm_mma(mk, at, None, &gp, pm, pnc, k, &one, &zero)?;
        let be = f32::from_le_bytes(beta[..4].try_into().unwrap());
        let mn = elems(m, n)?;
        return launch(&format!("ksum_{}", half.unwrap_or("f32")), [(mn as u32).div_ceil(256).clamp(1, 1024), 1, 1], [256, 1, 1], &[
            i32v(m), i32v(n), i32v(1), Arg::Addr(p.0), i32v(pm), Arg::Value(alpha.clone()), Arg::Value(beta.clone()),
            i32v((be != 0.0) as i32), Arg::Addr(c), i32v(ldc),
        ]);
    }
    // other narrow products past gemm_tiny (m or n under 16): one batched GEMV, a column of C per batch (n narrow) or
    // a row (m narrow), not the register-tiled kernel (simulated: sgemm NN 256x8x1024 469.3 -> 16.4 us, dgemm NN
    // 256x8x1024 460.9 -> 92.0, TN 1024x8x256 447.9 -> 113.5, NN 2048x12x64 225.3 -> 67.6; ZLUDA_BLAS_NARROW_GEMV=0
    // disables)
    if matches!(name, "sgemm" | "dgemm") && parr.is_none() && batch == 1 && (m < 16 || n < 16) && k > 0
        && std::env::var("ZLUDA_BLAS_NARROW_GEMV").as_deref() != Ok("0")
    {
        let (ars, acs) = strides(ta, lda);
        let (brs, bcs) = strides(tb, ldb);
        // C(:, j) = alpha op(A) op(B)(:, j) + beta C(:, j); or C(i, :)^T = alpha op(B)^T op(A)(i, :)^T + beta ..
        let cols = n <= m;
        macro_rules! go { ($t:ty) => {{
            let al = <$t>::from_le_bytes(alpha[..std::mem::size_of::<$t>()].try_into().unwrap());
            let be = <$t>::from_le_bytes(beta[..std::mem::size_of::<$t>()].try_into().unwrap());
            if cols {
                gemv_launch(m, k, al, a, ars, acs, 0, b, brs, bcs as i64, be, c, 1, ldc as i64, n)
            } else {
                gemv_launch(n, k, al, b, bcs, brs, 0, a, acs, ars as i64, be, c, ldc, 1, m)
            }
        }}}
        return if name == "sgemm" { go!(f32) } else { go!(f64) };
    }
    // int8: exact on the f16 SIMD-group matrix kernel (gemm_i8_mma; ZLUDA_BLAS_I8_MMA=0 keeps the int32
    // register-tiled kernel); pointer arrays as one GEMM per batch
    if name == "gemm_i8_i32" && m >= 16 && n >= 16 && k >= 8 && std::env::var_os("ZLUDA_BLAS_NO_MMA").is_none()
        && std::env::var("ZLUDA_BLAS_I8_MMA").as_deref() != Ok("0")
    {
        if let Some(arr) = parr {
            for i in 0..batch {
                let p = |q: u64| dev_read::<u64>(q + 8 * i as u64);
                gemm_launch_p(name, ta, tb, m, n, k, alpha.clone(), p(arr[0])?, lda, 0, p(arr[1])?, ldb, 0, beta.clone(),
                              p(arr[2])?, ldc, 0, 1, None)?;
            }
            return Ok(());
        }
        return gemm_i8_mma(&g, m, n, k, &alpha, &beta);
    }
    // the SIMD-group matrix kernel: (kernel, operand type, f16 / bf16 C through f32)
    let mma = match name {
        "sgemm" => Some(("gemm_mma_f32", "f32", None)),
        "gemm_f16_f32" => Some(("gemm_mma_f16", "f16", None)),
        "gemm_bf16_f32" => Some(("gemm_mma_bf16", "bf16", None)),
        "gemm_f16_f16" => Some(("gemm_mma_f16", "f16", Some("f16"))),
        "gemm_bf16_bf16" => Some(("gemm_mma_bf16", "bf16", Some("bf16"))),
        _ => None,
    };
    // (with no copies, the matrix kernel beats the register-tiled one at every size it takes: 24^3 6.1 against
    // 14.8 us, 64^3 7.4 against 33.9)
    let use_mma = m >= 16 && n >= 16 && k >= 8 && std::env::var_os("ZLUDA_BLAS_NO_MMA").is_none();
    // pointer arrays where 16 x 16 tiles overlap and beta C is read: a copy of each batch's C, one GEMM per batch
    let beta_nz = beta.iter().any(|&x| x != 0) && !(beta.len() == 4 && f32::from_le_bytes(beta[..4].try_into().unwrap()) == 0.0);
    if let (Some(arr), Some(_)) = (parr, mma.filter(|_| use_mma && (m % 16 != 0 || n % 16 != 0) && beta_nz)) {
        for i in 0..batch {
            let p = |q: u64| dev_read::<u64>(q + 8 * i as u64);
            gemm_launch_p(name, ta, tb, m, n, k, alpha.clone(), p(arr[0])?, lda, 0, p(arr[1])?, ldb, 0, beta.clone(),
                          p(arr[2])?, ldc, 0, 1, None)?;
        }
        return Ok(());
    }
    if let Some((mk, at, half)) = mma.filter(|_| use_mma) {
        return gemm_mma(mk, at, half, &g, m, n, k, &alpha, &beta);
    }
    // split K for dgemm (the register-tiled kernel: 32 x 32 of C per 256 threads): few blocks of C and a long k run
    // as a batch of S k-slices into a scratch P (a last slice for the remaining k), then C = P ones + beta C as a
    // GEMV (C contiguous) or a GEMV into a vector and geam (ZLUDA_BLAS_SPLITK=0 disables)
    let blocks = ((m as u32).div_ceil(32) * (n as u32).div_ceil(32)) as i64;
    // (k 128..255: slices of 32, 128^3 390.8 -> 172.1 us with dksum; up to 127 blocks: 256^3 1154.7 -> 1049.7)
    if name == "dgemm" && batch == 1 && parr.is_none() && blocks < 128 && k >= 128
        && std::env::var("ZLUDA_BLAS_SPLITK").as_deref() != Ok("0")
    {
        let s = (256 / blocks as i32).clamp(2, k / if k >= 256 { 64 } else { 32 });
        let ks = k / s;
        let rem = k - s * ks;
        let ns = s + (rem > 0) as i32;
        let mn = elems(m, n)?;
        elems(mn, ns)?;
        let p = Tmp::new(mn as u64 * ns as u64 * 8)?;
        let (_, acs) = strides(ta, lda);
        let (brs, _) = strides(tb, ldb);
        let zero = 0f64.to_le_bytes().to_vec();
        let gs = Gemm { sa: ks as i64 * acs as i64, sb: ks as i64 * brs as i64, c: p.0, ldc: m, sc: mn as i64, batch: s, ..g };
        gemm_generic(name, &gs, m, n, ks, &alpha, &zero, 0, 0, 0)?;
        if rem > 0 {
            let off = s * ks;
            let gr = Gemm { c: p.0 + s as u64 * mn as u64 * 8, batch: 1, ..gs };
            gemm_generic(name, &gr, m, n, rem, &alpha, &zero, off * acs, off * brs, 0)?;
        }
        // the sum of the slices: plain f64 adds (ZLUDA_BLAS_DKSUM=0: the ones-vector GEMV)
        if std::env::var("ZLUDA_BLAS_DKSUM").as_deref() != Ok("0") {
            let be = f64::from_le_bytes(beta[..8].try_into().unwrap());
            return launch("dksum", [(mn as u32).div_ceil(256).clamp(1, 1024), 1, 1], [256, 1, 1], &[
                i32v(m), i32v(n), i32v(ns), Arg::Addr(p.0), Arg::Value(be.to_le_bytes().to_vec()), i32v((be != 0.0) as i32),
                Arg::Addr(c), i32v(ldc),
            ]);
        }
        let ones = Tmp::new(ns as u64 * 8)?;
        let (op, _) = agx::host_pointer(ones.0).ok_or(CUBLAS_STATUS_INTERNAL_ERROR)?;
        for i in 0..ns as usize {
            std::ptr::copy_nonoverlapping(1f64.to_le_bytes().as_ptr(), op.add(i * 8), 8);
        }
        let be = f64::from_le_bytes(beta[..8].try_into().unwrap());
        if ldc == m {
            return gemv_launch(mn, ns, 1f64, p.0, 1, mn, 0, ones.0, 1, 0, be, c, 1, 0, 1);
        }
        let y = Tmp::new(mn as u64 * 8)?;
        gemv_launch(mn, ns, 1f64, p.0, 1, mn, 0, ones.0, 1, 0, 0f64, y.0, 1, 0, 1)?;
        return geam_launch(m, n, 0, 1f64, y.0, 0, 1, m, 0, 0, be, c, 0, 1, ldc, c, 0, 1, ldc);
    }
    gemm_generic(name, &g, m, n, k, &alpha, &beta, 0, 0, 0)
}

/// The most m n k gemm_tiny takes per batch (simulated: 8x8x64 x512 33.9 -> 18.1 us, 4x100x32 x64 15.0 -> 10.1, but
/// 12x40x64 x128 27.5 -> 29.0)
const TINY_WORK: i64 = 16384;

/// The operands of a GEMM (pointers, leading dimensions, batch strides)
#[derive(Clone, Copy)]
struct Gemm {
    ta: c_int,
    tb: c_int,
    a: u64,
    lda: c_int,
    sa: i64,
    b: u64,
    ldb: c_int,
    sb: i64,
    c: u64,
    ldc: c_int,
    sc: i64,
    batch: c_int,
    parr: Option<[u64; 3]>,
}

impl Gemm {
    /// the kernels' pointer-array arguments
    fn parr_args(&self) -> [Arg<'static>; 4] {
        match self.parr {
            Some([a, b, c]) => [Arg::Addr(a), Arg::Addr(b), Arg::Addr(c), i32v(1)],
            None => [Arg::Addr(self.a), Arg::Addr(self.b), Arg::Addr(self.c), i32v(0)],
        }
    }
}

fn round_up(v: i32, t: i32) -> i32 {
    (v + t - 1) / t * t
}

/// The SIMD-group matrix kernel (air.simdgroup_matrix_*: one SIMD group per 16 x 16 or 32 x 32 tile of an f32 C,
/// k in steps of 8; alpha and beta as products with alpha I / beta I). Tiles past the matrix's edge are shifted
/// back inside it and a k that is not a multiple of 8 masks its first block (blas/gen_kernels.py gemm_mma), so
/// op(A), op(B) and C (in its own type, f16 / bf16 converted in the kernel) are used in place; beta C is read
/// from a separate copy where tiles overlap (m or n not a multiple of the tile).
unsafe fn gemm_mma(mk: &str, at: &str, half: Option<&str>, g: &Gemm, m: i32, n: i32, k: i32, alpha: &[u8], beta: &[u8]) -> R {
    let batch = g.batch;
    // split K: a GEMM (f32, f16 or bf16 operands; any C) of few 16 x 16 tiles and a long k runs as a batch of S k-slices (A and B at the slice's
    // offset, the partial products into a scratch buffer), then ksum_<C's type> adds them into C with alpha and beta: S
    // times the SIMD groups where the tiles alone leave the cores idle (ZLUDA_BLAS_SPLITK=0 disables). ksum costs
    // 4 to 8 us, more than a k under 768 saves (simulated, split / plain: 784x64x576 25.3 / 20.9 us, 512x128x512
    // 24.6 / 20.1; 256x128x768 19.9 / 26.0, 196x128x1152 26.9 / 38.2, 256x256x1024 34.1 / 38.8)
    let tiles = (round_up(m, 16) as i64 / 16) * (round_up(n, 16) as i64 / 16);
    if batch == 1 && g.parr.is_none() && tiles < 512 && k >= 768
        && std::env::var("ZLUDA_BLAS_SPLITK").as_deref() != Ok("0")
    {
        let s = [32, 16, 8, 4, 2].into_iter().find(|&s| k % (8 * s) == 0 && tiles * s as i64 <= 1024 && k / s >= 128);
        if let Some(s) = s {
            let ks = k / s;
            let mn = elems(m, n)?;
            elems(mn, s)?;
            let p = Tmp::new(mn as u64 * s as u64 * 4)?;
            let (_, acs) = strides(g.ta, g.lda);
            let (brs, _) = strides(g.tb, g.ldb);
            let gs = Gemm { a: g.a, sa: ks as i64 * acs as i64, b: g.b, sb: ks as i64 * brs as i64, c: p.0, ldc: m,
                            sc: mn as i64, batch: s, parr: None, ..*g };
            gemm_mma(mk, at, None, &gs, m, n, ks, &1f32.to_le_bytes(), &0f32.to_le_bytes())?;
            let (al, be) = (f32::from_le_bytes(alpha[..4].try_into().unwrap()), f32::from_le_bytes(beta[..4].try_into().unwrap()));
            return launch(&format!("ksum_{}", half.unwrap_or("f32")), [(mn as u32).div_ceil(256).clamp(1, 1024), 1, 1], [256, 1, 1], &[
                i32v(m), i32v(n), i32v(s), Arg::Addr(p.0), i32v(m), Arg::Value(al.to_le_bytes().to_vec()),
                Arg::Value(be.to_le_bytes().to_vec()), i32v((be != 0.0) as i32), Arg::Addr(g.c), i32v(g.ldc),
            ]);
        }
    }
    // 32 x 32 tiles (twice the reuse of each loaded block) where they still give at least 256 SIMD groups
    // (simulated M2 Max: 256^3 17.3 us with 16 x 16 tiles, 22.3 us with 32 x 32; 512^3 60.1 us / 46.4 us), else
    // 16 x 16; ZLUDA_BLAS_MMA_TILE=16 / 32 overrides
    let t32 = (round_up(m, 32) as i64 / 32) * (round_up(n, 32) as i64 / 32) * batch as i64 >= 256;
    let tile = match std::env::var("ZLUDA_BLAS_MMA_TILE").as_deref() {
        Ok("32") => 32,
        Ok(_) => 16,
        Err(_) if t32 => 32,
        Err(_) => 16,
    };
    // pointer arrays: tiles that do not overlap (C in place, no copies); a tile within the matrix (the kernel shifts
    // the last tiles back inside it)
    let tile = if (g.parr.is_some() && (m % tile != 0 || n % tile != 0)) || m < tile || n < tile { 16 } else { tile };
    let overlap = m % tile != 0 || n % tile != 0;
    // the edge kernels: tiles past the matrix shifted back inside it, and any k (its first block masked)
    let edge = overlap || k % 8 != 0;
    let esz = if at == "f32" { 4 } else { 2 };
    let (ars, acs) = strides(g.ta, g.lda);
    let (brs, bcs) = strides(g.tb, g.ldb);
    // op(A), op(B): read in place
    let (pa, pars, pacs, psa) = (g.a, ars, acs, g.sa);
    let (pb, pbrs, pbcs, psb) = (g.b, brs, bcs, g.sb);
    // the edge kernels' mask of the first k block: A's columns below k mod 8 (all 8 when it is 0), 1 in A's type
    let km = Tmp::new(64 * esz)?;
    {
        let kst = if k % 8 == 0 { 8 } else { k % 8 } as usize;
        let one: &[u8] = match at {
            "f32" => &[0, 0, 0x80, 0x3f],
            "f16" => &[0, 0x3c],
            _ => &[0x80, 0x3f],
        };
        let (p, _) = agx::host_pointer(km.0).ok_or(CUBLAS_STATUS_INTERNAL_ERROR)?;
        std::ptr::write_bytes(p, 0, 64 * esz as usize);
        for row in 0..8 {
            for col in 0..kst {
                std::ptr::copy_nonoverlapping(one.as_ptr(), p.add((row * 8 + col) * esz as usize), esz as usize);
            }
        }
    }
    let (al, be) = (f32::from_le_bytes(alpha[..4].try_into().unwrap()), f32::from_le_bytes(beta[..4].try_into().unwrap()));
    let per = elems(m, n)?;
    elems(per, batch)?;
    // C read and written in place, in its own type (an f16 / bf16 C converted in the kernel); where tiles overlap
    // and beta != 0, beta C is read from a copy that no tile writes
    let sep = be != 0.0 && overlap;
    let csz = if half.is_some() { 2 } else { 4 };
    let ci = if sep {
        let t = Tmp::new(per as u64 * batch as u64 * csz)?;
        // only the bands the kernel reads from the copy: the rows of the last two block rows (all columns) and the
        // columns of the last two block columns (all rows), at their places in the m x n copy (a full copy:
        // 1000^3 beta 0.5, pad 41 us of 284; ZLUDA_BLAS_PAD_BANDS=0 copies all of C)
        let pn = format!("pad_{}", half.unwrap_or("f32"));
        let bands = std::env::var("ZLUDA_BLAS_PAD_BANDS").as_deref() != Ok("0");
        let lo = |v: i32| if bands { ((v + tile - 1) / tile - 2).max(0) * tile } else { 0 };
        // (both bands even where one dimension is aligned: the kernel's test is on positions alone)
        let (r0, c0) = (lo(m), lo(n));
        let e = csz as u64;
        if r0 < m {
            pad_launch(&pn, m - r0, n, m - r0, n, g.c + e * r0 as u64, 1, g.ldc, g.sc as i32, t.0 + e * r0 as u64, m, per, batch)?;
        }
        if c0 < n {
            let (gc, tc) = (g.c + e * c0 as u64 * g.ldc as u64, t.0 + e * c0 as u64 * m as u64);
            pad_launch(&pn, r0.min(m), n - c0, r0.min(m), n - c0, gc, 1, g.ldc, g.sc as i32, tc, m, per, batch)?;
        }
        Some(t)
    } else {
        None
    };
    let (pc, pldc, psc) = (g.c, g.ldc, g.sc);
    let (pci, sepc) = match &ci {
        Some(t) => (t.0, 1),
        None => (pc, 0),
    };
    let mut diag = [0f32; 128];
    for i in 0..8 {
        diag[i * 9] = al;
        diag[64 + i * 9] = be;
    }
    let d = Tmp::new(512)?;
    let (p, _) = agx::host_pointer(d.0).ok_or(CUBLAS_STATUS_INTERNAL_ERROR)?;
    std::ptr::copy_nonoverlapping(diag.as_ptr() as *const u8, p, 512);
    let mk = if tile == 32 { mk.replace("gemm_mma_", "gemm_mma32_") } else { mk.to_string() };
    // (tiles past the edge: the kernels that shift them back; aligned shapes keep the plain ones, two GPRs fewer:
    // 1024^3 237.7 us against 246.9)
    let mk = match mk.strip_suffix(at) {
        Some(base) if edge => format!("{base}edge_{at}"),
        _ => mk,
    };
    let mk = match half {
        Some(h) => format!("{mk}_c{h}"),
        None => mk,
    };
    let [x0, x1, x2, x3] = g.parr_args();
    launch(&mk, [(round_up(m, tile) / tile) as u32, (round_up(n, tile) / tile) as u32, batch as u32], [32, 1, 1], &[
        i32v(m), i32v(n), i32v(k), Arg::Addr(d.0), Arg::Addr(pa), i32v(0), i32v(pars), i32v(pacs), i32v(psa as i32),
        Arg::Addr(pb), i32v(0), i32v(pbrs), i32v(pbcs), i32v(psb as i32), i32v((be != 0.0) as i32), Arg::Addr(pc),
        i32v(0), i32v(pldc), i32v(psc as i32), x0, x1, x2, x3, Arg::Addr(pci), i32v(0), i32v(if sep { m } else { pldc }),
        i32v(if sep { per } else { psc as i32 }), i32v(sepc), Arg::Addr(km.0),
    ])?;
    Ok(())
}

/// An int8 GEMM (int32 C, wrapping int32 arithmetic) on the f16 SIMD-group matrix kernel: int8 values are exact in
/// f16 and their products (|ab| <= 2^14) in f32, so with k-chunks of at most 1024 every partial sum the kernel forms
/// is an integer of at most 2^24, exact in f32. A and B are copied to f16 (cvt_i8_f16), each chunk's product goes
/// to an f32 scratch block (alpha 1, beta 0), and ksum_i32 adds the chunks as int32 with alpha and beta C
/// (simulated: 256^3 128.9 -> 28.1 us, 512^3 253.5 -> 73.8; the register-tiled int32 kernel stays for m or n
/// under 16 and k under 8)
unsafe fn gemm_i8_mma(g: &Gemm, m: i32, n: i32, k: i32, alpha: &[u8], beta: &[u8]) -> R {
    let batch = g.batch;
    let (ar, ac) = if g.ta == OP_N { (m, k) } else { (k, m) };
    let (br, bc) = if g.tb == OP_N { (k, n) } else { (n, k) };
    let (na, nb) = (elems(ar, ac)?, elems(br, bc)?);
    elems(na, batch)?;
    elems(nb, batch)?;
    let fa = Tmp::new(na as u64 * batch as u64 * 2)?;
    let fb = Tmp::new(nb as u64 * batch as u64 * 2)?;
    cvt_launch("cvt_i8_f16", ar, ac, g.a, g.lda, g.sa as i32, fa.0, ar, na, batch)?;
    cvt_launch("cvt_i8_f16", br, bc, g.b, g.ldb, g.sb as i32, fb.0, br, nb, batch)?;
    let nch = (k + 1023) / 1024;
    let kc = (k + nch - 1) / nch;
    let mn = elems(m, n)?;
    let tot = elems(mn, batch)?;
    elems(tot, nch)?;
    let p = Tmp::new(tot as u64 * nch as u64 * 4)?;
    for s in 0..nch {
        let k0 = s * kc;
        let kk = kc.min(k - k0);
        // the chunk's columns of op(A) and rows of op(B) in the dense f16 copies
        let aoff = if g.ta == OP_N { k0 as u64 * ar as u64 } else { k0 as u64 };
        let boff = if g.tb == OP_N { k0 as u64 } else { k0 as u64 * br as u64 };
        let gs = Gemm { ta: g.ta, tb: g.tb, a: fa.0 + 2 * aoff, lda: ar, sa: na as i64, b: fb.0 + 2 * boff, ldb: br,
                        sb: nb as i64, c: p.0 + 4 * s as u64 * tot as u64, ldc: m, sc: mn as i64, batch, parr: None };
        gemm_mma("gemm_mma_f16", "f16", None, &gs, m, n, kk, &1f32.to_le_bytes(), &0f32.to_le_bytes())?;
    }
    let bf = beta.iter().any(|&x| x != 0) as i32;
    launch("ksum_i32", [(mn as u32).div_ceil(256).clamp(1, 1024), 1, batch as u32], [256, 1, 1], &[
        i32v(m), i32v(n), i32v(nch), Arg::Addr(p.0), i32v(tot), Arg::Value(alpha.to_vec()), Arg::Value(beta.to_vec()),
        i32v(bf), Arg::Addr(g.c), i32v(g.ldc), i32v(g.sc as i32),
    ])
}

fn grid2(m: i32, n: i32, batch: i32) -> [u32; 3] {
    [(m as u32).div_ceil(64), ((n as u32).div_ceil(4)).clamp(1, 1024), batch as u32]
}

/// dst (mp x np, leading dimension dld) = src (m x n, strides srs / scs) and zeros beyond it, per batch
unsafe fn pad_launch(name: &str, mp: i32, np: i32, m: i32, n: i32, src: u64, srs: i32, scs: i32, ss: i32, dst: u64, dld: i32,
                     ds: i32, batch: i32) -> R {
    launch(name, grid2(mp, np, batch), [64, 4, 1], &[
        i32v(mp), i32v(np), i32v(m), i32v(n), Arg::Addr(src), i32v(0), i32v(srs), i32v(scs), i32v(ss), Arg::Addr(dst),
        i32v(0), i32v(dld), i32v(ds),
    ])
}

/// f16 / bf16 <-> f32 copy of an m x n matrix, per batch
pub(crate) unsafe fn cvt_launch(name: &str, m: i32, n: i32, src: u64, sld: i32, ss: i32, dst: u64, dld: i32, ds: i32, batch: i32) -> R {
    launch(name, grid2(m, n, batch), [64, 4, 1], &[
        i32v(m), i32v(n), Arg::Addr(src), i32v(0), i32v(sld), i32v(ss), Arg::Addr(dst), i32v(0), i32v(dld), i32v(ds),
    ])
}

/// The register-tiled kernel (4 x 4 elements per thread) on the m x n part of C at element offset co, A and B at
/// ao / bo; narrow parts get narrower blocks (more of them)
unsafe fn gemm_generic(name: &str, g: &Gemm, m: i32, n: i32, k: i32, alpha: &[u8], beta: &[u8], ao: i32, bo: i32, co: i32) -> R {
    let (ars, acs) = strides(g.ta, g.lda);
    let (brs, bcs) = strides(g.tb, g.ldb);
    let t = if name == "dgemm" { 2 } else { 4 };
    // threads along the rows: enough for m (powers of two, 2 to 16), the rest of 256 along the columns
    let bx = ((m as u32).div_ceil(t)).next_power_of_two().clamp(2, 16);
    let by = (if (m as u32) < 64 && (n as u32) < 64 { 64 } else { 256 }) / bx;
    let grid = [(m as u32).div_ceil(t * bx), (n as u32).div_ceil(t * by), g.batch as u32];
    let [x0, x1, x2, x3] = g.parr_args();
    launch(name, grid, [bx, by, 1], &[
        i32v(m), i32v(n), i32v(k), Arg::Value(alpha.to_vec()), Arg::Addr(g.a), i32v(ao), i32v(ars), i32v(acs),
        i32v(g.sa as i32), Arg::Addr(g.b), i32v(bo), i32v(brs), i32v(bcs), i32v(g.sb as i32), Arg::Value(beta.to_vec()),
        Arg::Addr(g.c), i32v(co), i32v(g.ldc), i32v(g.sc as i32), x0, x1, x2, x3,
    ])
}


pub(crate) unsafe fn gemm<T: Elem>(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const T,
                        a: *const T, lda: c_int, sa: i64, b: *const T, ldb: c_int, sb: i64, beta: *const T, c: *mut T,
                        ldc: c_int, sc: i64, batch: c_int) -> R {
    check(h)?;
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    // m or n of 1 is a matrix-vector product (on the register-tiled kernel almost every thread idles): one GEMV,
    // n = 1 C(:, 0) = alpha op(A) op(B)(:, 0) + beta C(:, 0), m = 1 C(0, :)^T = alpha op(B)^T op(A)(0, :)^T + beta
    // C(0, :)^T (sgemm 1 x 4096 x 4096 2040.7 -> 177.6 us, 4096 x 1 x 4096 2166.8 -> 232.0; ZLUDA_BLAS_GEMM_GEMV=0 disables)
    if (m == 1 || n == 1) && k > 0 && batch > 0 && op_ok(ta) && op_ok(tb) && ldc >= m.max(1)
        && lda >= (if ta == OP_N { m } else { k }).max(1) && ldb >= (if tb == OP_N { k } else { n }).max(1)
        && std::env::var("ZLUDA_BLAS_GEMM_GEMV").as_deref() != Ok("0")
    {
        let (ars, acs) = strides(ta, lda);
        let (brs, bcs) = strides(tb, ldb);
        return if n == 1 {
            gemv_launch(m, k, al, a as u64, ars, acs, sa, b as u64, brs, sb, be, c as u64, 1, sc, batch)
        } else {
            gemv_launch(n, k, al, b as u64, bcs, brs, sb, a as u64, acs, sa, be, c as u64, ldc, sc, batch)
        };
    }
    gemm_launch(&format!("{}gemm", T::P), ta, tb, m, n, k, al.bytes(), a as u64, lda, sa, b as u64, ldb, sb,
                be.bytes(), c as u64, ldc, sc, batch)
}

/// gemmBatched: the pointer arrays (device memory) read by the kernels
unsafe fn gemm_batched<T: Elem>(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const T,
                                a: u64, lda: c_int, b: u64, ldb: c_int, beta: *const T, c: u64, ldc: c_int, batch: c_int) -> R {
    check(h)?;
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    gemm_launch_p(&format!("{}gemm", T::P), ta, tb, m, n, k, al.bytes(), a, lda, 0, b, ldb, 0, be.bytes(), c, ldc, 0,
                  batch, Some([a, b, c]))
}

/// The pointer arrays of a batched routine (device memory)
unsafe fn ptrs(p: *const *const c_void, i: c_int) -> Result<u64, cublasStatus_t> {
    dev_read::<u64>(p as u64 + 8 * i as u64)
}

/// A pointer array's (first pointer, element stride) when its batch pointers are evenly spaced (a whole number of
/// esz-byte elements apart, at least `extent` elements for an output: no overlap): a pointer-array call as one
/// strided-batched call instead of a launch per batch
unsafe fn uniform(p: *const *const c_void, batch: c_int, esz: u64, extent: i64) -> Result<Option<(u64, i64)>, cublasStatus_t> {
    if batch < 2 {
        return Ok(None);
    }
    let p0 = ptrs(p, 0)?;
    let d = ptrs(p, 1)?.wrapping_sub(p0) as i64;
    if d % esz as i64 != 0 || (d / esz as i64).abs() < extent {
        return Ok(None);
    }
    for i in 2..batch {
        if ptrs(p, i)?.wrapping_sub(p0) as i64 != d * i as i64 {
            return Ok(None);
        }
    }
    Ok(Some((p0, d / esz as i64)))
}

// ------------------------------------------------------------------------------------------------- mixed precision

fn half_to_f32(h: u16) -> f32 {
    let s = ((h >> 15) as u32) << 31;
    let e = ((h >> 10) & 31) as i32;
    let m = (h & 1023) as u32;
    let bits = if e == 0 {
        if m == 0 {
            s
        } else {
            // subnormal: m * 2^-24
            return f32::from_bits(s) + (if s != 0 { -1.0 } else { 1.0 }) * m as f32 * 2f32.powi(-24);
        }
    } else if e == 31 {
        s | 0x7F80_0000 | (m << 13)
    } else {
        s | (((e - 15 + 127) as u32) << 23) | (m << 13)
    };
    f32::from_bits(bits)
}

/// A complex GemmEx: Some(CUDA_C_32F / CUDA_C_64F) when A, B and C are all that type and the compute type is
/// complex f32's (CUBLAS_COMPUTE_32F 68 / 69 and its fast forms 74..77, or the legacy CUDA_C_32F) or f64's
/// (CUBLAS_COMPUTE_64F 70 / 71, or CUDA_C_64F); None for real types
fn complex_ex(at: c_int, bt: c_int, ct: c_int, compute: c_int) -> Result<Option<c_int>, cublasStatus_t> {
    if !matches!(at, CUDA_C_32F | CUDA_C_64F) && !matches!(ct, CUDA_C_32F | CUDA_C_64F) {
        return Ok(None);
    }
    let ok = at == bt && at == ct && if at == CUDA_C_32F {
        matches!(compute, 68 | 69 | 74 | 75 | 76 | 77 | CUDA_C_32F)
    } else {
        matches!(compute, 70 | 71 | CUDA_C_64F)
    };
    if ok {
        Ok(Some(at))
    } else {
        Err(fail(format!("complex GemmEx: types A {at} B {bt} C {ct}, compute {compute}"), CUBLAS_STATUS_NOT_SUPPORTED))
    }
}

/// kernel of a GemmEx: (name, alpha / beta bytes) from the data types (A and B alike) and the compute type, and
/// alpha / beta (of the compute type: half for CUBLAS_COMPUTE_16F)
unsafe fn gemm_ex_kernel(h: cublasHandle_t, at: c_int, bt: c_int, ct: c_int, compute: c_int, alpha: *const c_void,
                         beta: *const c_void) -> Result<(String, Vec<u8>, Vec<u8>), cublasStatus_t> {
    if at != bt {
        return Err(fail(format!("GemmEx with A type {at} and B type {bt}"), CUBLAS_STATUS_NOT_SUPPORTED));
    }
    // cublasComputeType_t: 16F 64 / 65, 32F 68 / 69 and the fast 74 / 75 / 77, 64F 70 / 71; the legacy API passes
    // a cudaDataType_t
    let half_scalars = matches!(compute, 64 | 65) || (compute == CUDA_R_16F && at == CUDA_R_16F);
    let f32s = |p: *const c_void| -> Result<Vec<u8>, cublasStatus_t> {
        Ok(if half_scalars {
            half_to_f32(scalar(h, p as *const u16)?).to_le_bytes().to_vec()
        } else {
            scalar(h, p as *const f32)?.to_le_bytes().to_vec()
        })
    };
    let name = match (at, ct) {
        (CUDA_R_8I, CUDA_R_32I) => {
            // int8 operands, int32 C, int32 arithmetic and scalars: CUBLAS_COMPUTE_32I (72, pedantic 73), or the
            // legacy API's CUDA_R_32I
            if !matches!(compute, 72 | 73 | CUDA_R_32I) {
                return Err(fail(format!("int8 GemmEx with compute type {compute}"), CUBLAS_STATUS_NOT_SUPPORTED));
            }
            let (a, b) = (scalar(h, alpha as *const i32)?, scalar(h, beta as *const i32)?);
            return Ok(("gemm_i8_i32".into(), a.to_le_bytes().to_vec(), b.to_le_bytes().to_vec()));
        }
        // int8 operands, f32 C, scalars and accumulation (CUBLAS_COMPUTE_32F and its fast forms, or the legacy API's
        // CUDA_R_32F: GemmEx and SgemmEx)
        (CUDA_R_8I, CUDA_R_32F) if matches!(compute, 68 | 69 | 74 | 75 | 76 | 77 | CUDA_R_32F) => "gemm_i8_f32".into(),
        (CUDA_R_32F, CUDA_R_32F) => "sgemm".to_string(),
        (CUDA_R_64F, CUDA_R_64F) => {
            let (a, b) = (scalar(h, alpha as *const f64)?, scalar(h, beta as *const f64)?);
            return Ok(("dgemm".into(), a.to_le_bytes().to_vec(), b.to_le_bytes().to_vec()));
        }
        (CUDA_R_16F, CUDA_R_16F) => "gemm_f16_f16".into(),
        (CUDA_R_16F, CUDA_R_32F) => "gemm_f16_f32".into(),
        (CUDA_R_16BF, CUDA_R_16BF) => "gemm_bf16_bf16".into(),
        (CUDA_R_16BF, CUDA_R_32F) => "gemm_bf16_f32".into(),
        _ => return Err(fail(format!("GemmEx types A {at} C {ct}"), CUBLAS_STATUS_NOT_SUPPORTED)),
    };
    Ok((name, f32s(alpha)?, f32s(beta)?))
}

// ------------------------------------------------------------------------------------------------- structured

const FILL_LOWER: c_int = 0;
const FILL_UPPER: c_int = 1;
const DIAG_NON_UNIT: c_int = 0;
const DIAG_UNIT: c_int = 1;
const SIDE_LEFT: c_int = 0;
const SIDE_RIGHT: c_int = 1;

// geam kernel modes (blas/gen_kernels.py): A's storage, its structure, products, the triangle written
const G_FULL: i32 = 1;
const G_BAND: i32 = 2;
const G_PACKED: i32 = 3;
const G_SYM: i32 = 4;
const G_TRI: i32 = 8;
const G_UPPER: i32 = 16;
const G_UNIT: i32 = 32;
const G_PROD: i32 = 64;
const G_WRITE_UPPER: i32 = 128;
const G_WRITE_LOWER: i32 = 256;

fn uplo_ok(u: c_int) -> bool {
    matches!(u, FILL_LOWER | FILL_UPPER)
}
fn diag_ok(d: c_int) -> bool {
    matches!(d, DIAG_NON_UNIT | DIAG_UNIT)
}
fn side_ok(s: c_int) -> bool {
    matches!(s, SIDE_LEFT | SIDE_RIGHT)
}

/// The structure bits of a symmetric / triangular A
fn smode(sym: bool, uplo: c_int, diag: c_int) -> i32 {
    (if sym { G_SYM } else { G_TRI }) | if uplo == FILL_UPPER { G_UPPER } else { 0 } | if !sym && diag == DIAG_UNIT { G_UNIT } else { 0 }
}

/// One launch of the elementwise kernel (C(i, j) = c[co + i crs + j ccs] for m x n)
pub(crate) unsafe fn geam_launch<T: Elem>(m: i32, n: i32, mode: i32, alpha: T, a: u64, ao: i32, ars: i32, acs: i32, kl: i32, ku: i32,
                               beta: T, b: u64, bo: i32, brs: i32, bcs: i32, c: u64, co: i32, crs: i32, ccs: i32) -> R {
    if m <= 0 || n <= 0 {
        return Ok(());
    }
    let gy = ((n as u32).div_ceil(4)).clamp(1, 1024);
    launch(&format!("{}geam", T::P), [(m as u32).div_ceil(64), gy, 1], [64, 4, 1], &[
        i32v(m), i32v(n), i32v(mode), Arg::Value(alpha.bytes()), Arg::Addr(a), i32v(ao), i32v(ars), i32v(acs), i32v(kl),
        i32v(ku), Arg::Value(beta.bytes()), Arg::Addr(b), i32v(bo), i32v(brs), i32v(bcs), Arg::Addr(c), i32v(co),
        i32v(crs), i32v(ccs),
    ])
}

/// dst (rows x cols, leading dimension rows) = the unit lower trapezoid of A (zeros above the diagonal, ones on it)
pub(crate) unsafe fn unit_lower<T: Elem>(rows: i32, cols: i32, a: u64, lda: i32, dst: u64) -> R {
    let mode = G_FULL | smode(false, FILL_LOWER, DIAG_UNIT);
    geam_launch::<T>(rows, cols, mode, T::from_f64(1.0), a, 0, 1, lda, 0, 0, T::default(), a, 0, 0, 0, dst, 0, 1, rows)
}

fn elems(rows: i32, cols: i32) -> Result<i32, cublasStatus_t> {
    let v = rows as i64 * cols as i64;
    if v > i32::MAX as i64 {
        Err(fail("matrices beyond 2^31 elements are not supported", CUBLAS_STATUS_NOT_SUPPORTED))
    } else {
        Ok(v as i32)
    }
}

/// A rows x cols dense copy (leading dimension rows) of the structured / banded / packed matrix `a`
unsafe fn expand<T: Elem>(rows: i32, cols: i32, mode: i32, a: u64, lda: i32, kl: i32, ku: i32) -> Result<Tmp, cublasStatus_t> {
    let t = Tmp::new(elems(rows, cols)? as u64 * std::mem::size_of::<T>() as u64)?;
    // full storage: the dedicated kernel without geam's band / packed / general index work (ZLUDA_BLAS_EXPFULL=0
    // disables)
    // (packed too: spmv / tpmv 1024 66.4 / 67.5 us with geam's expansion; ZLUDA_BLAS_EXPPACKED=0 disables)
    let kind_ok = mode & 3 == G_FULL || (mode & 3 == G_PACKED && std::env::var("ZLUDA_BLAS_EXPPACKED").as_deref() != Ok("0"));
    if kind_ok && rows == cols && rows > 0 && std::env::var("ZLUDA_BLAS_EXPFULL").as_deref() != Ok("0") {
        let gy = ((rows as u32).div_ceil(4)).clamp(1, 1024);
        launch(&format!("{}expfull", T::P), [(rows as u32).div_ceil(64), gy, 1], [64, 4, 1], &[
            i32v(rows), i32v(mode), Arg::Addr(a), i32v(lda), Arg::Addr(t.0),
        ])?;
        return Ok(t);
    }
    geam_launch::<T>(rows, cols, mode, T::from_f64(1.0), a, 0, 1, lda, kl, ku, T::default(), a, 0, 0, 0, t.0, 0, 1, rows)?;
    Ok(t)
}

/// A contiguous copy of a vector
unsafe fn vec_copy<T: Elem>(n: i32, x: u64, incx: i32) -> Result<Tmp, cublasStatus_t> {
    let t = Tmp::new(n.max(1) as u64 * std::mem::size_of::<T>() as u64)?;
    let (xo, xi) = vec_of(n, incx);
    launch(&format!("{}copy", T::P), [grid1(n, 256), 1, 1], [256, 1, 1], &[
        i32v(n), i32v(0), Arg::Addr(x), i32v(xo), i32v(xi), Arg::Addr(t.0), i32v(0), i32v(1),
    ])?;
    Ok(t)
}

unsafe fn rot<T: Elem>(h: cublasHandle_t, n: c_int, x: *mut T, incx: c_int, y: *mut T, incy: c_int, hm: [T; 4]) -> R {
    if n <= 0 {
        return Ok(());
    }
    let (xo, xi) = vec_of(n, incx);
    let (yo, yi) = vec_of(n, incy);
    let _ = h;
    launch(&format!("{}rot", T::P), [grid1(n, 256), 1, 1], [256, 1, 1], &[
        i32v(n), Arg::Value(hm[0].bytes()), Arg::Value(hm[1].bytes()), Arg::Value(hm[2].bytes()), Arg::Value(hm[3].bytes()),
        Arg::Addr(x as u64), i32v(xo), i32v(xi), Arg::Addr(y as u64), i32v(yo), i32v(yi),
    ])
}

/// rotg's results (a, b, c, s) for (a, b) (reference BLAS)
fn rotg_f64(a: f64, b: f64) -> (f64, f64, f64, f64) {
    let roe = if a.abs() > b.abs() { a } else { b };
    let scale = a.abs() + b.abs();
    if scale == 0.0 {
        return (0.0, 0.0, 1.0, 0.0);
    }
    let r = scale * ((a / scale).powi(2) + (b / scale).powi(2)).sqrt();
    let r = if roe < 0.0 { -r } else { r };
    let (c, s) = (a / r, b / r);
    let mut z = 1.0;
    if a.abs() > b.abs() {
        z = s;
    }
    if b.abs() >= a.abs() && c != 0.0 {
        z = 1.0 / c;
    }
    (r, z, c, s)
}

/// rotmg (reference BLAS): (d1, d2, x1, param) for (d1, d2, x1, y1)
fn rotmg_f64(mut d1: f64, mut d2: f64, mut x1: f64, y1: f64) -> (f64, f64, f64, [f64; 5]) {
    let (gam, gamsq, rgamsq) = (4096.0f64, 16777216.0f64, 5.9604645e-8f64);
    let (mut h11, mut h12, mut h21, mut h22) = (0.0, 0.0, 0.0, 0.0);
    let flag: f64;
    if d1 < 0.0 {
        return (0.0, 0.0, 0.0, [-1.0, 0.0, 0.0, 0.0, 0.0]);
    }
    let p2 = d2 * y1;
    if p2 == 0.0 {
        return (d1, d2, x1, [-2.0, 0.0, 0.0, 0.0, 0.0]);
    }
    let p1 = d1 * x1;
    let q2 = p2 * y1;
    let q1 = p1 * x1;
    let mut fl;
    if q1.abs() > q2.abs() {
        h21 = -y1 / x1;
        h12 = p2 / p1;
        let u = 1.0 - h12 * h21;
        if u > 0.0 {
            fl = 0.0;
            d1 /= u;
            d2 /= u;
            x1 *= u;
        } else {
            return (0.0, 0.0, 0.0, [-1.0, 0.0, 0.0, 0.0, 0.0]);
        }
    } else if q2 < 0.0 {
        return (0.0, 0.0, 0.0, [-1.0, 0.0, 0.0, 0.0, 0.0]);
    } else {
        fl = 1.0;
        h11 = p1 / p2;
        h22 = x1 / y1;
        let u = 1.0 + h11 * h22;
        let t = d2 / u;
        d2 = d1 / u;
        d1 = t;
        x1 = y1 * u;
    }
    if d1 != 0.0 {
        while d1 <= rgamsq || d1 >= gamsq {
            if fl == 0.0 {
                h11 = 1.0;
                h22 = 1.0;
                fl = -1.0;
            } else {
                h21 = -1.0;
                h12 = 1.0;
                fl = -1.0;
            }
            if d1 <= rgamsq {
                d1 *= gam * gam;
                x1 /= gam;
                h11 /= gam;
                h12 /= gam;
            } else {
                d1 /= gam * gam;
                x1 *= gam;
                h11 *= gam;
                h12 *= gam;
            }
        }
    }
    if d2 != 0.0 {
        while d2.abs() <= rgamsq || d2.abs() >= gamsq {
            if fl == 0.0 {
                h11 = 1.0;
                h22 = 1.0;
                fl = -1.0;
            } else {
                h21 = -1.0;
                h12 = 1.0;
                fl = -1.0;
            }
            if d2.abs() <= rgamsq {
                d2 *= gam * gam;
                h21 /= gam;
                h22 /= gam;
            } else {
                d2 /= gam * gam;
                h21 *= gam;
                h22 *= gam;
            }
        }
    }
    flag = fl;
    let param = if flag < 0.0 {
        [flag, h11, h21, h12, h22]
    } else if flag == 0.0 {
        [flag, 0.0, h21, h12, 0.0]
    } else {
        [flag, h11, 0.0, 0.0, h22]
    };
    (d1, d2, x1, param)
}

/// A scalar argument that is also a result (rotg, rotmg), in the handle's pointer mode
unsafe fn sread<T: Copy>(h: cublasHandle_t, p: *const T) -> Result<T, cublasStatus_t> {
    scalar(h, p)
}

unsafe fn rotm<T: Elem>(h: cublasHandle_t, n: c_int, x: *mut T, incx: c_int, y: *mut T, incy: c_int, param: *const T) -> R {
    check(h)?;
    if param.is_null() {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let p: Vec<f64> = (0..5).map(|i| sread(h, param.add(i)).map(|v| v.to_f64())).collect::<Result<_, _>>()?;
    let f = T::from_f64;
    let hm = match p[0] {
        v if v == -2.0 => return Ok(()),
        v if v == -1.0 => [f(p[1]), f(p[2]), f(p[3]), f(p[4])],
        v if v == 0.0 => [f(1.0), f(p[2]), f(p[3]), f(1.0)],
        v if v == 1.0 => [f(p[1]), f(-1.0), f(1.0), f(p[4])],
        _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
    };
    rot(h, n, x, incx, y, incy, hm)
}

unsafe fn rotg<T: Elem>(h: cublasHandle_t, a: *mut T, b: *mut T, c: *mut T, s: *mut T) -> R {
    check(h)?;
    let (r, z, cv, sv) = rotg_f64(sread(h, a)?.to_f64(), sread(h, b)?.to_f64());
    result(h, a, T::from_f64(r))?;
    result(h, b, T::from_f64(z))?;
    result(h, c, T::from_f64(cv))?;
    result(h, s, T::from_f64(sv))
}

unsafe fn rotmg<T: Elem>(h: cublasHandle_t, d1: *mut T, d2: *mut T, x1: *mut T, y1: *const T, param: *mut T) -> R {
    check(h)?;
    let (a, b, c, p) = rotmg_f64(sread(h, d1)?.to_f64(), sread(h, d2)?.to_f64(), sread(h, x1)?.to_f64(), sread(h, y1)?.to_f64());
    result(h, d1, T::from_f64(a))?;
    result(h, d2, T::from_f64(b))?;
    result(h, x1, T::from_f64(c))?;
    for (i, v) in p.iter().enumerate() {
        result(h, param.add(i), T::from_f64(*v))?;
    }
    Ok(())
}

/// A += alpha x y^T, masked to a triangle (1 upper, 2 lower)
unsafe fn ger_launch<T: Elem>(m: i32, n: i32, mask: i32, alpha: T, x: u64, incx: i32, y: u64, incy: i32, a: u64, lda: i32) -> R {
    ger_launch_k("ger", m, n, mask, alpha, x, incx, y, incy, a, lda)
}

/// ger (A += alpha x y^T) or ger2 (A += alpha x y^T + alpha y x^T, m = n: syr2 in one pass)
#[allow(clippy::too_many_arguments)]
unsafe fn ger_launch_k<T: Elem>(k: &str, m: i32, n: i32, mask: i32, alpha: T, x: u64, incx: i32, y: u64, incy: i32, a: u64,
                                lda: i32) -> R {
    if m <= 0 || n <= 0 {
        return Ok(());
    }
    let (xo, xi) = vec_of(m, incx);
    let (yo, yi) = vec_of(n, incy);
    let gy = ((n as u32).div_ceil(4)).clamp(1, 1024);
    launch(&format!("{}{k}", T::P), [(m as u32).div_ceil(64), gy, 1], [64, 4, 1], &[
        i32v(m), i32v(n), i32v(mask), Arg::Value(alpha.bytes()), Arg::Addr(x), i32v(xo), i32v(xi), Arg::Addr(y), i32v(yo),
        i32v(yi), Arg::Addr(a), i32v(0), i32v(lda),
    ])
}

pub(crate) unsafe fn ger<T: Elem>(h: cublasHandle_t, m: c_int, n: c_int, alpha: *const T, x: *const T, incx: c_int, y: *const T,
                       incy: c_int, a: *mut T, lda: c_int) -> R {
    check(h)?;
    if m < 0 || n < 0 || incx == 0 || incy == 0 || lda < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha)?;
    elems(lda, n)?;
    ger_launch(m, n, 0, al, x as u64, incx, y as u64, incy, a as u64, lda)
}

pub(crate) unsafe fn syr<T: Elem>(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const T, x: *const T, incx: c_int, y: *const T,
                       incy: c_int, a: *mut T, lda: c_int, two: bool) -> R {
    check(h)?;
    if !uplo_ok(uplo) || n < 0 || incx == 0 || (two && incy == 0) || lda < n.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha)?;
    elems(lda, n)?;
    let mask = if uplo == FILL_UPPER { 1 } else { 2 };
    if two && std::env::var("ZLUDA_BLAS_GER2").as_deref() != Ok("0") {
        // both rank-one updates in one pass over A (ger2: the same fmas in the same order)
        ger_launch_k("ger2", n, n, mask, al, x as u64, incx, y as u64, incy, a as u64, lda)
    } else if two {
        ger_launch(n, n, mask, al, x as u64, incx, y as u64, incy, a as u64, lda)?;
        ger_launch(n, n, mask, al, y as u64, incy, x as u64, incx, a as u64, lda)
    } else {
        ger_launch(n, n, mask, al, x as u64, incx, x as u64, incx, a as u64, lda)
    }
}

/// y = alpha op(A) x + beta y for op(A) rows x cols with A(i, j) = a[i rs + j cs], batched (strides in elements)
unsafe fn gemv_launch<T: Elem>(rows: i32, cols: i32, al: T, a: u64, rs: i32, cs: i32, sa: i64, x: u64, incx: i32, sx: i64,
                               be: T, y: u64, incy: i32, sy: i64, batch: i32) -> R {
    gemv_launch_tri(rows, cols, al, a, rs, cs, sa, x, incx, sx, be, y, incy, sy, batch, 0)
}

/// gemv_launch reading only a triangle of op(A) (tri: 0 all, 1 j <= i, 2 j < i, 3 j >= i, 4 j > i)
#[allow(clippy::too_many_arguments)]
unsafe fn gemv_launch_tri<T: Elem>(rows: i32, cols: i32, al: T, a: u64, rs: i32, cs: i32, sa: i64, x: u64, incx: i32, sx: i64,
                                   be: T, y: u64, incy: i32, sy: i64, batch: i32, tri: i32) -> R {
    if rows <= 0 || batch <= 0 {
        return Ok(());
    }
    // alpha = 0: y = beta y, A and x not read
    let cols = if zero_scalar(&al.bytes(), std::mem::size_of::<T>()) { 0 } else { cols };
    let big = |v: i64| v > i32::MAX as i64 || v < i32::MIN as i64;
    if big(sa) || big(sx) || big(sy) || big(sa * batch as i64) {
        return Err(fail("matrices beyond 2^31 elements are not supported", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    // split the columns: few rows of a long dot product (a SIMD group per row leaves the cores idle) run as a
    // batch of S column chunks, their partial y the columns of a scratch matrix P (a last one for the remaining
    // columns), then y = P ones + beta y, itself a small GEMV (ZLUDA_BLAS_GEMV_SPLIT=0 disables)
    let esz = std::mem::size_of::<T>() as u64;
    // f64 (emulated, compute-bound) with fewer than 256 row blocks of 32 also splits long rows, into about 512 row
    // blocks in all: dgemv N 4096x4096 679.1 -> 620.3 us, 2048x8192 676.3 -> 622.4, 1024x8192 354.5 -> 322.1,
    // 512x16384 699.7 -> 322.5 (not 2048 columns: 2048x2048 175.2 -> 186.0, 8192x2048 607.6 -> 620.8); f32 (memory
    // bound) only under 512 rows: sgemv N 256x32768 135.2 -> 119.4, but 512x16384 101.1 -> 115.4, 4096x4096 207.1 -> 240.5
    let f32_rows = std::env::var("ZLUDA_BLAS_GEMV_SPLIT_F32_ROWS").ok().and_then(|v| v.parse::<i32>().ok()).unwrap_or(512);
    let wide_d = cs != 1 && rows >= 64 && cols >= 4096 && (esz == 8 && rows < 8192 || esz == 4 && rows < f32_rows);
    if tri == 0 && batch == 1 && incx > 0 && ((cs == 1 || rows < 64) && rows < 1024 && cols >= 8192 || wide_d)
        && std::env::var("ZLUDA_BLAS_GEMV_SPLIT").as_deref() != Ok("0")
    {
        let s = if wide_d {
            let t = std::env::var("ZLUDA_BLAS_GEMV_SPLIT_S").ok().and_then(|v| v.parse::<i32>().ok()).unwrap_or(512 * 32 / rows);
            t.clamp(2, cols / 1024)
        } else {
            (2048 / rows).clamp(2, (cols / 1024).min(256))
        };
        let chunk = cols / s;
        let rem = cols - s * chunk;
        let ncol = s + (rem > 0) as i32;
        let p = Tmp::new(rows as u64 * ncol as u64 * esz)?;
        gemv_launch(rows, chunk, al, a, rs, cs, chunk as i64 * cs as i64, x, incx, chunk as i64 * incx as i64, T::default(),
                    p.0, 1, rows as i64, s)?;
        if rem > 0 {
            let off = s as u64 * chunk as u64;
            gemv_launch(rows, rem, al, a + off * cs as u64 * esz, rs, cs, 0, x + off * incx as u64 * esz, incx, 0,
                        T::default(), p.0 + s as u64 * rows as u64 * esz, 1, 0, 1)?;
        }
        let ones = Tmp::new(ncol as u64 * esz)?;
        let (op, _) = agx::host_pointer(ones.0).ok_or(CUBLAS_STATUS_INTERNAL_ERROR)?;
        let one = T::from_f64(1.0).bytes();
        for i in 0..ncol as usize {
            std::ptr::copy_nonoverlapping(one.as_ptr(), op.add(i * one.len()), one.len());
        }
        return gemv_launch(rows, ncol, T::from_f64(1.0), p.0, 1, rows, 0, ones.0, 1, 0, be, y, incy, 0, 1);
    }
    let (xo, xi) = vec_of(cols, incx);
    let (yo, yi) = vec_of(rows, incy);
    // a SIMD group per row where rows are contiguous or few, else 32 rows (lanes) by 8 column groups per block
    // (few short rows go to gemv_t, unless short columns over many batches fill the GPU with gemv_n blocks:
    // 16 x 16 x 8192 89.6 -> 45.8 us, but 32 x 512 x 256 51.2 -> 68.6 stays)
    let small_n = cols < 128 && (rows as i64 + 31) / 32 * batch as i64 >= 64;
    // short contiguous rows (at most ZLUDA_BLAS_GEMV_SHORT columns) over many rows: lanes over rows (gemv_n), a SIMD
    // group per row would idle most of its lanes: sgemv T 16 x 65536 46.8 -> 18.0 us, 8 x 65536 46.2 -> 11.1, 32 x 65536
    // 46.9 -> 28.9, 4 x 262144 122.5 -> 24.4, 24 x 4096 6.1 -> 5.5; sgemm 1 x 65536 x 16 46.7 -> 17.9 (0 disables)
    let short = std::env::var("ZLUDA_BLAS_GEMV_SHORT").ok().and_then(|v| v.parse::<i32>().ok()).unwrap_or(32);
    let short_rows = cs == 1 && cols <= short && (rows as i64 + 31) / 32 * batch as i64 >= 64;
    let (name, grid, block) = if (cs == 1 && !short_rows) || (rows < 64 && !small_n) || std::env::var_os("ZLUDA_BLAS_GEMV_T").is_some() {
        ("gemv_t", [(rows as u32).div_ceil(8).min(8192), batch as u32, 1], [256, 1, 1])
    } else {
        (if tri == 0 { "gemv_n" } else { "gemv_ntri" }, [(rows as u32).div_ceil(32).min(4096), batch as u32, 1], [32, match gemv_groups() { 0 => gemv_dy::<T>(rows, cols, batch), g => g }, 1])
    };
    launch(&format!("{}{}", T::P, name), grid, block, &[
        i32v(rows), i32v(cols), Arg::Value(al.bytes()), Arg::Addr(a), i32v(0), i32v(rs), i32v(cs), i32v(sa as i32),
        Arg::Addr(x), i32v(xo), i32v(xi), i32v(sx as i32), Arg::Value(be.bytes()), Arg::Addr(y), i32v(yo), i32v(yi),
        i32v(sy as i32), i32v(tri),
    ])
}

unsafe fn gemv_sb<T: Elem>(h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, alpha: *const T, a: *const T, lda: c_int,
                           sa: i64, x: *const T, incx: c_int, sx: i64, beta: *const T, y: *mut T, incy: c_int, sy: i64,
                           batch: c_int) -> R {
    check(h)?;
    if !op_ok(trans) || m < 0 || n < 0 || lda < m.max(1) || incx == 0 || incy == 0 || batch < 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    let (rows, cols) = if trans == OP_N { (m, n) } else { (n, m) };
    elems(lda, n)?;
    let (rs, cs) = strides(trans, lda);
    gemv_launch(rows, cols, al, a as u64, rs, cs, sa, x as u64, incx, sx, be, y as u64, incy, sy, batch)
}

/// symv / sbmv / spmv: y = alpha A x + beta y for A n x n symmetric, expanded (mode: storage) to a dense copy
unsafe fn symv<T: Elem>(h: cublasHandle_t, kind: i32, uplo: c_int, n: c_int, k: c_int, alpha: *const T, a: *const T,
                        lda: c_int, x: *const T, incx: c_int, beta: *const T, y: *mut T, incy: c_int) -> R {
    check(h)?;
    let ldmin = match kind {
        G_FULL => n.max(1),
        G_BAND => (k + 1).max(1),
        _ => 0,
    };
    if !uplo_ok(uplo) || n < 0 || k < 0 || lda < ldmin || incx == 0 || incy == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    if n == 0 {
        return Ok(());
    }
    // full storage: the stored triangle and the transpose of its strict part, two triangle GEMVs (no dense copy:
    // 2048: 206.3 -> 99.7 us; ZLUDA_BLAS_SYMV_EXPAND=1 the dense copy)
    if kind == G_FULL && std::env::var("ZLUDA_BLAS_SYMV_EXPAND").as_deref() != Ok("1") {
        elems(lda, n)?;
        let (t1, t2) = if uplo == FILL_LOWER { (1, 4) } else { (3, 2) };
        gemv_launch_tri(n, n, al, a as u64, 1, lda, 0, x as u64, incx, 0, be, y as u64, incy, 0, 1, t1)?;
        return gemv_launch_tri(n, n, al, a as u64, lda, 1, 0, x as u64, incx, 0, T::from_f64(1.0), y as u64, incy, 0, 1, t2);
    }
    if kind == G_BAND && band_direct(2 * k + 1, n) {
        let up = uplo == FILL_UPPER;
        return bmv_launch(n, n, 1 | if up { 4 } else { 0 }, k, k, if up { k } else { 0 }, al, a as u64, lda, x as u64, incx, be,
                          y as u64, incy);
    }
    let t = expand::<T>(n, n, kind | smode(true, uplo, 0), a as u64, lda, k, k)?;
    gemv_launch(n, n, al, t.0, 1, n, 0, x as u64, incx, 0, be, y as u64, incy, 0, 1)
}

/// Banded y = alpha op(A) x + beta y on the band storage itself ({p}bmv: one thread per row over its band; mode bits
/// 1 symmetric, 2 triangular, 4 upper, 8 unit, 16 transposed; lo / hi the band of op(A) below / above the diagonal,
/// off the storage offset of A's diagonal)
#[allow(clippy::too_many_arguments)]
unsafe fn bmv_launch<T: Elem>(rows: i32, cols: i32, mode: i32, lo: i32, hi: i32, off: i32, al: T, a: u64, lda: i32, x: u64,
                              incx: i32, be: T, y: u64, incy: i32) -> R {
    if rows <= 0 {
        return Ok(());
    }
    let (xo, xi) = vec_of(cols, incx);
    let (yo, yi) = vec_of(rows, incy);
    let bf = (be.to_f64() != 0.0) as i32;
    launch(&format!("{}bmv", T::P), [grid1(rows, 256), 1, 1], [256, 1, 1], &[
        i32v(rows), i32v(cols), i32v(mode), i32v(lo), i32v(hi), i32v(off), Arg::Value(al.bytes()), Arg::Addr(a), i32v(lda),
        Arg::Addr(x), i32v(xo), i32v(xi), Arg::Value(be.bytes()), i32v(bf), Arg::Addr(y), i32v(yo), i32v(yi),
    ])
}

/// The band kernel where the band (w elements per row) is at most 1/8 of the row: wider ones loop too long per
/// thread, and the dense copy's GEMV wins (1024, kl = ku = 64: gbmv 62.5 dense vs 67.8 band; ZLUDA_BLAS_BAND_EXPAND=1
/// always the dense copy)
fn band_direct(w: i32, cols: i32) -> bool {
    w as i64 * 8 <= cols as i64 && std::env::var("ZLUDA_BLAS_BAND_EXPAND").as_deref() != Ok("1")
}

/// gbmv: y = alpha op(A) x + beta y for A m x n banded (kl, ku)
unsafe fn gbmv<T: Elem>(h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, kl: c_int, ku: c_int, alpha: *const T,
                        a: *const T, lda: c_int, x: *const T, incx: c_int, beta: *const T, y: *mut T, incy: c_int) -> R {
    check(h)?;
    if !op_ok(trans) || m < 0 || n < 0 || kl < 0 || ku < 0 || lda < kl + ku + 1 || incx == 0 || incy == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    if m == 0 || n == 0 {
        return Ok(());
    }
    let (rows, cols) = if trans == OP_N { (m, n) } else { (n, m) };
    // on the band storage (a dense copy and a GEMV otherwise; 4096, kl = ku = 16: 757.1 -> 20.0 us)
    if band_direct(kl + ku + 1, cols) {
        let (lo, hi, md) = if trans == OP_N { (kl, ku, 0) } else { (ku, kl, 16) };
        return bmv_launch(rows, cols, md, lo, hi, ku, al, a as u64, lda, x as u64, incx, be, y as u64, incy);
    }
    let t = expand::<T>(m, n, G_BAND, a as u64, lda, kl, ku)?;
    let (rs, cs) = strides(trans, m);
    gemv_launch(rows, cols, al, t.0, rs, cs, 0, x as u64, incx, 0, be, y as u64, incy, 0, 1)
}

/// trmv / tbmv / tpmv: x = op(A) x
unsafe fn trmv<T: Elem>(h: cublasHandle_t, kind: i32, uplo: c_int, trans: c_int, diag: c_int, n: c_int, k: c_int,
                        a: *const T, lda: c_int, x: *mut T, incx: c_int) -> R {
    check(h)?;
    let ldmin = match kind {
        G_FULL => n.max(1),
        G_BAND => (k + 1).max(1),
        _ => 0,
    };
    if !uplo_ok(uplo) || !op_ok(trans) || !diag_ok(diag) || n < 0 || k < 0 || lda < ldmin || incx == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    // full storage: a triangle GEMV on A itself (no dense copy); a unit diagonal as the strict triangle plus x
    // (beta 1: x is still the input there). ZLUDA_BLAS_SYMV_EXPAND=1 the dense copy
    if kind == G_FULL && std::env::var("ZLUDA_BLAS_SYMV_EXPAND").as_deref() != Ok("1") {
        elems(lda, n)?;
        let xc = vec_copy::<T>(n, x as u64, incx)?;
        let (rs, cs) = strides(trans, lda);
        let lower = (uplo == FILL_LOWER) != (trans != OP_N);
        let unit = diag == DIAG_UNIT;
        let tri = match (lower, unit) { (true, false) => 1, (true, true) => 2, (false, false) => 3, (false, true) => 4 };
        let be = if unit { T::from_f64(1.0) } else { T::default() };
        return gemv_launch_tri(n, n, T::from_f64(1.0), a as u64, rs, cs, 0, xc.0, 1, 0, be, x as u64, incx, 0, 1, tri);
    }
    if kind == G_BAND && band_direct(k + 1, n) {
        let up = uplo == FILL_UPPER;
        let md = 2 | if up { 4 } else { 0 } | if diag == DIAG_UNIT { 8 } else { 0 } | if trans != OP_N { 16 } else { 0 };
        let xc = vec_copy::<T>(n, x as u64, incx)?;
        return bmv_launch(n, n, md, k, k, if up { k } else { 0 }, T::from_f64(1.0), a as u64, lda, xc.0, 1, T::default(),
                          x as u64, incx);
    }
    let t = expand::<T>(n, n, kind | smode(false, uplo, diag), a as u64, lda, k, k)?;
    let xc = vec_copy::<T>(n, x as u64, incx)?;
    let (rs, cs) = strides(trans, n);
    gemv_launch(n, n, T::from_f64(1.0), t.0, rs, cs, 0, xc.0, 1, 0, T::default(), x as u64, incx, 0, 1)
}

/// Triangular solves M X = alpha X of nvec vectors (x + xo + v xb, increment xi) of n elements, M(i, j) =
/// a[i rs + j cs]. Long ones with the vectors' elements or the vectors contiguous are blocked: the kernel on each
/// NB diagonal block, then a GEMM update of the remaining elements (beta alpha the first time, applying alpha to
/// them once; ZLUDA_BLAS_TRSM_BLOCK=0 disables)
unsafe fn trsv_launch<T: Elem>(n: i32, a: u64, rs: i32, cs: i32, lower: bool, unit: bool, alpha: T, x: u64, xo: i32, xi: i32,
                               xb: i32, nvec: i32) -> R {
    const NB: i32 = 64;
    // (f64: the emulated dgemm updates cost more than they save on many vectors: 256 x 256 803 -> 1127 us, 512 x 64
    // 1933 -> 2025, but 512 x 4 2818 -> 2151)
    // f64: blocked with batched-GEMV steps (below) up to 16 vectors, or up to 128 while they are at most n / 4 (more
    // run the unblocked kernel: 512 x 32 3216.3 -> 725.9 us, 512 x 128 2472.3 -> 2074.3, but 256 x 128 616.9 -> 637.7)
    let d_gv = nvec <= 16 || (nvec <= 128 && nvec * 4 <= n);
    let blocked = n >= 2 * NB && nvec >= 1 && (T::P != "d" || d_gv) && (xi == 1 || xb == 1) && (rs == 1 || cs == 1)
        && std::env::var("ZLUDA_BLAS_TRSM_BLOCK").as_deref() != Ok("0");
    if !blocked {
        return trsv_kernel(n, a, rs, cs, lower, unit, alpha, x, xo, xi, xb, nvec, 1, 0, 0);
    }
    let esz = std::mem::size_of::<T>() as u64;
    let el = |base: u64, off: i64| base.wrapping_add((off * esz as i64) as u64);
    let name = format!("{}gemm", T::P);
    let nblk = (n + NB - 1) / NB;
    let x = el(x, xo as i64);
    // Many column vectors (f32, from 16: 512 x 16 528.1 -> 163.5 us): the diagonal blocks inverted up front by one
    // batched solve against identities, so each block step is a GEMM (Y_q = alpha_q inv(M_qq) X_q into a scratch, then the right-looking update) instead
    // of a sequential solve; Y copied back at the end (ZLUDA_BLAS_TRSM_INV=0 disables)
    // (row vectors, right-side solves, the same with X^T: Y^T_q = X^T_q inv(M_qq)^T)
    let colv = xi == 1;
    // (a few vectors, any layout: batched GEMVs; f32 below 16 vectors, where the GEMMs are slower, f64 as d_gv:
    // trsm 512 x 4 s 709.3 -> 154.7 us, d 1470.7 -> 350.7; ZLUDA_BLAS_TRSV_INV=0 disables)
    let one_v = (if T::P == "s" { nvec <= 15 } else { d_gv }) && std::env::var("ZLUDA_BLAS_TRSV_INV").as_deref() != Ok("0");
    if ((((colv || xb == 1) && nvec >= 16) && T::P == "s") || one_v) && std::env::var("ZLUDA_BLAS_TRSM_INV").as_deref() != Ok("0") {
        let (nfull, tail) = (n / NB, n % NB);
        let nslot = nfull + (tail > 0) as i32;
        let sw = NB as i64 * NB as i64;
        let w = Tmp::new(sw as u64 * nslot as u64 * esz)?;
        let (wp, _) = agx::host_pointer(w.0).ok_or(CUBLAS_STATUS_INTERNAL_ERROR)?;
        std::ptr::write_bytes(wp, 0, (sw as u64 * nslot as u64 * esz) as usize);
        let one = T::from_f64(1.0);
        let ob = one.bytes();
        for s in 0..nslot as i64 {
            for i in 0..NB as i64 {
                std::ptr::copy_nonoverlapping(ob.as_ptr(), wp.add(((s * sw + i * NB as i64 + i) as u64 * esz) as usize), esz as usize);
            }
        }
        let d = rs as i64 + cs as i64; // diagonal step
        let (foff, toff) = if lower { (0, nfull * NB) } else { (tail, 0) };
        trsv_kernel(NB, el(a, foff as i64 * d), rs, cs, lower, unit, one, w.0, 0, 1, NB, NB, nfull, NB as i64 * d, sw)?;
        if tail > 0 {
            trsv_kernel(tail, el(a, toff as i64 * d), rs, cs, lower, unit, one, el(w.0, nfull as i64 * sw), 0, 1, NB, tail, 1, 0, 0)?;
        }
        let y = Tmp::new(elems(n, nvec)? as u64 * esz)?;
        let (ta, lda) = if rs == 1 { (OP_N, cs) } else { (OP_T, rs) };
        for q in 0..nblk {
            let (b0, b1) = if lower { (q * NB, ((q + 1) * NB).min(n)) } else { ((n - (q + 1) * NB).max(0), n - q * NB) };
            let kb = b1 - b0;
            let slot = if q == nfull { nfull } else if lower { q } else { nfull - 1 - q };
            let al = if q == 0 { alpha } else { one };
            let wq = el(w.0, slot as i64 * sw);
            let (r0, r1) = if lower { (b1, n) } else { (0, b0) };
            let mblk = el(a, r0 as i64 * rs as i64 + b0 as i64 * cs as i64);
            let m1 = T::from_f64(-1.0).bytes();
            if one_v {
                // y_q = alpha_q inv(M_qq) x_q; x_r = alpha_q x_r - M(r, q) y_q
                // (a few vectors: batched GEMVs, vector v at x + v xb, Y n x nvec ld n)
                let yq = el(y.0, b0 as i64);
                gemv_launch(kb, kb, al, wq, 1, NB, 0, el(x, b0 as i64 * xi as i64), xi, xb as i64, T::default(), yq, 1, n as i64, nvec)?;
                if r1 > r0 {
                    gemv_launch(r1 - r0, kb, T::from_f64(-1.0), mblk, rs, cs, 0, yq, 1, n as i64, al, el(x, r0 as i64 * xi as i64), xi,
                                xb as i64, nvec)?;
                }
            } else if colv {
                // Y (n x nvec, ld n)
                let yq = el(y.0, b0 as i64);
                gemm_launch(&name, OP_N, OP_N, kb, nvec, kb, al.bytes(), wq, NB, 0, el(x, b0 as i64), xb, 0, T::default().bytes(),
                            yq, n, 0, 1)?;
                if r1 > r0 {
                    gemm_launch(&name, ta, OP_N, r1 - r0, nvec, kb, m1, mblk, lda, 0, yq, n, 0, al.bytes(), el(x, r0 as i64), xb, 0, 1)?;
                }
            } else {
                // Y^T (nvec x n, ld nvec); X^T(v, i) = x[v + i xi]
                let yq = el(y.0, b0 as i64 * nvec as i64);
                gemm_launch(&name, OP_N, OP_T, nvec, kb, kb, al.bytes(), el(x, b0 as i64 * xi as i64), xi, 0, wq, NB, 0,
                            T::default().bytes(), yq, nvec, 0, 1)?;
                if r1 > r0 {
                    let (tb, ldb) = if cs == 1 { (OP_N, rs) } else { (OP_T, cs) };
                    gemm_launch(&name, OP_N, tb, nvec, r1 - r0, kb, m1, yq, nvec, 0, mblk, ldb, 0, al.bytes(),
                                el(x, r0 as i64 * xi as i64), xi, 0, 1)?;
                }
            }
        }
        return if one_v {
            geam_launch::<T>(n, nvec, 0, one, y.0, 0, 1, n, 0, 0, T::default(), y.0, 0, 0, 0, x, 0, xi, xb)
        } else if colv {
            geam_launch::<T>(n, nvec, 0, one, y.0, 0, 1, n, 0, 0, T::default(), y.0, 0, 0, 0, x, 0, 1, xb)
        } else {
            geam_launch::<T>(nvec, n, 0, one, y.0, 0, 1, nvec, 0, 0, T::default(), y.0, 0, 0, 0, x, 0, 1, xi)
        };
    }
    for q in 0..nblk {
        // the q-th block solved: lower from the top, upper from the bottom
        let (b0, b1) = if lower { (q * NB, ((q + 1) * NB).min(n)) } else { ((n - (q + 1) * NB).max(0), n - q * NB) };
        let first = q == 0;
        let al = if first { alpha } else { T::from_f64(1.0) };
        let mrs = b0 as i64 * rs as i64 + b0 as i64 * cs as i64;
        trsv_kernel(b1 - b0, el(a, mrs), rs, cs, lower, unit, al, el(x, b0 as i64 * xi as i64), 0, xi, xb, nvec, 1, 0, 0)?;
        let (r0, r1) = if lower { (b1, n) } else { (0, b0) };
        if r1 <= r0 {
            continue;
        }
        let (rl, kl) = (r1 - r0, b1 - b0);
        let mblk = el(a, r0 as i64 * rs as i64 + b0 as i64 * cs as i64); // M(r0.., b0..)
        let (xr, xk) = (el(x, r0 as i64 * xi as i64), el(x, b0 as i64 * xi as i64));
        let (m1, be) = (T::from_f64(-1.0).bytes(), al.bytes());
        if xi == 1 {
            // X(r, v) -= M(r, j) X(j, v): C rl x nvec (ldc xb)
            let (ta, lda) = if rs == 1 { (OP_N, cs) } else { (OP_T, rs) };
            let ld = if nvec == 1 { n } else { xb }; // (one vector: any leading dimension)
            gemm_launch(&name, ta, OP_N, rl, nvec, kl, m1, mblk, lda, 0, xk, ld, 0, be, xr, ld, 0, 1)?;
        } else {
            // X^T(v, r) -= X^T(v, j) M(r, j)^T: C nvec x rl (ldc xi)
            let (tb, ldb) = if cs == 1 { (OP_N, rs) } else { (OP_T, cs) };
            gemm_launch(&name, OP_N, tb, nvec, rl, kl, m1, xk, xi, 0, mblk, ldb, 0, be, xr, xi, 0, 1)?;
        }
    }
    Ok(())
}

/// The triangular solve kernel: nvec vectors (x + xo + v xb, increment xi) of n elements, M(i, j) = a[i rs + j cs]
/// (batched over grid y: batch systems, A sa and x sx elements apart)
#[allow(clippy::too_many_arguments)]
unsafe fn trsv_kernel<T: Elem>(n: i32, a: u64, rs: i32, cs: i32, lower: bool, unit: bool, alpha: T, x: u64, xo: i32, xi: i32,
                               xb: i32, nvec: i32, batch: i32, sa: i64, sx: i64) -> R {
    if n <= 0 || nvec <= 0 || batch <= 0 {
        return Ok(());
    }
    // n <= 32: the system in registers, a broadcast and an fma a step (trsv32; ZLUDA_BLAS_NO_TRSV32=1 disables)
    let small = n <= 32 && std::env::var("ZLUDA_BLAS_NO_TRSV32").as_deref() != Ok("1");
    launch(&format!("{}trsv{}", T::P, if small { "32" } else { "" }), [nvec as u32, batch as u32, 1], [32, 1, 1], &[
        i32v(n), Arg::Addr(a), i32v(0), i32v(rs), i32v(cs), i32v(lower as i32), i32v(unit as i32), Arg::Value(alpha.bytes()),
        Arg::Addr(x), i32v(xo), i32v(xi), i32v(xb), i32v(sa as i32), i32v(sx as i32),
    ])
}

/// The workgroup triangular solve (trsvb: blocks of 32, a workgroup of up to 256 threads a vector; trsv32 for
/// n <= 32), the arguments of trsv_kernel, one system
#[allow(clippy::too_many_arguments)]
unsafe fn trsvb_kernel<T: Elem>(n: i32, a: u64, rs: i32, cs: i32, lower: bool, unit: bool, alpha: T, x: u64, xo: i32, xi: i32,
                                xb: i32, nvec: i32) -> R {
    if n <= 0 || nvec <= 0 {
        return Ok(());
    }
    let (name, threads) = if n <= 32 {
        (format!("{}trsv32", T::P), 32)
    } else {
        (format!("{}trsvb", T::P), ((n as u32 + 31) / 32 * 32).min(256))
    };
    launch(&name, [nvec as u32, 1, 1], [threads, 1, 1], &[
        i32v(n), Arg::Addr(a), i32v(0), i32v(rs), i32v(cs), i32v(lower as i32), i32v(unit as i32), Arg::Value(alpha.bytes()),
        Arg::Addr(x), i32v(xo), i32v(xi), i32v(xb), i32v(0), i32v(0),
    ])
}

/// trsm by diagonal blocks of nb, each solved by trsvb (a workgroup a vector), the rest of B updated by a GEMM
/// after each; the first block also scales by alpha and its update scales the rest of B (beta). k the order of A
#[allow(clippy::too_many_arguments)]
unsafe fn trsm_wg<T: Elem>(side: c_int, trans: c_int, lower: bool, unit: bool, m: c_int, n: c_int, al: T, a: u64, lda: c_int,
                           b: u64, ldb: c_int, nb: i32) -> R {
    let k = if side == SIDE_LEFT { m } else { n };
    let (rs, cs) = strides(trans, lda);
    let esz = std::mem::size_of::<T>() as u64;
    let nblk = (k + nb - 1) / nb;
    // left, lower op(A) / right, upper op(A): blocks forward
    let forward = (side == SIDE_LEFT) == lower;
    let gemm_name = format!("{}gemm", T::P);
    for step in 0..nblk {
        let blk = if forward { step } else { nblk - 1 - step };
        let p = blk * nb;
        let s = nb.min(k - p);
        let alq = if step == 0 { al } else { T::from_f64(1.0) };
        let ad = a + (p as i64 * (rs + cs) as i64) as u64 * esz;
        if side == SIDE_LEFT {
            trsvb_kernel(s, ad, rs, cs, lower, unit, alq, b + p as u64 * esz, 0, 1, ldb, n)?;
        } else {
            trsvb_kernel(s, ad, cs, rs, !lower, unit, alq, b + (p as i64 * ldb as i64) as u64 * esz, 0, ldb, 1, m)?;
        }
        let (r0, rn) = if forward { (p + s, k - p - s) } else { (0, p) };
        if rn == 0 {
            continue;
        }
        let neg = T::from_f64(-1.0).bytes();
        if side == SIDE_LEFT {
            // B[r0.., :] = beta B[r0.., :] - op(A)[r0.., p..p+s] X[p..p+s, :]
            let asub = a + (r0 as i64 * rs as i64 + p as i64 * cs as i64) as u64 * esz;
            gemm_launch(&gemm_name, trans, OP_N, rn, n, s, neg, asub, lda, 0, b + p as u64 * esz, ldb, 0, alq.bytes(),
                        b + r0 as u64 * esz, ldb, 0, 1)?;
        } else {
            // B[:, r0..] = beta B[:, r0..] - X[:, p..p+s] op(A)[p..p+s, r0..]
            let asub = a + (p as i64 * rs as i64 + r0 as i64 * cs as i64) as u64 * esz;
            gemm_launch(&gemm_name, OP_N, trans, m, rn, s, neg, b + (p as i64 * ldb as i64) as u64 * esz, ldb, 0, asub, lda,
                        0, alq.bytes(), b + (r0 as i64 * ldb as i64) as u64 * esz, ldb, 0, 1)?;
        }
    }
    Ok(())
}

/// trsmBatched: evenly spaced pointer arrays (no overlapping B) and short solves (the unblocked kernel) as one launch
/// batched over grid y, else trsm per batch (ZLUDA_BLAS_UNIFORM=0 disables)
#[allow(clippy::too_many_arguments)]
unsafe fn trsm_batched<T: Elem>(h: cublasHandle_t, side: c_int, uplo: c_int, trans: c_int, diag: c_int, m: c_int, n: c_int,
                                alpha: *const T, a: *const *const T, lda: c_int, b: *const *mut T, ldb: c_int, batch: c_int) -> R {
    if batch < 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let k = if side == SIDE_LEFT { m } else { n };
    let esz = std::mem::size_of::<T>() as u64;
    if batch > 1 && k < 128 && m > 0 && n > 0 && std::env::var("ZLUDA_BLAS_UNIFORM").as_deref() != Ok("0") {
        if let (Some((ap, sa)), Some((bp, sb))) = (uniform(a as _, batch, esz, 0)?, uniform(b as _, batch, esz, ldb as i64 * n as i64)?) {
            let big = |v: i64| v > i32::MAX as i64 / 2 || v < i32::MIN as i64 / 2;
            if !big(sa * batch as i64) && !big(sb * batch as i64) {
                check(h)?;
                if !side_ok(side) || !uplo_ok(uplo) || !op_ok(trans) || !diag_ok(diag) || lda < k.max(1) || ldb < m.max(1) {
                    return Err(CUBLAS_STATUS_INVALID_VALUE);
                }
                let al = scalar(h, alpha)?;
                let unit = diag == DIAG_UNIT;
                return if side == SIDE_LEFT {
                    let (rs, cs) = strides(trans, lda);
                    trsv_kernel(m, ap, rs, cs, (uplo == FILL_LOWER) != (trans != OP_N), unit, al, bp, 0, 1, ldb, n, batch, sa, sb)
                } else {
                    let (rs, cs) = strides(if trans == OP_N { OP_T } else { OP_N }, lda);
                    trsv_kernel(n, ap, rs, cs, (uplo == FILL_LOWER) != (trans == OP_N), unit, al, bp, 0, ldb, 1, m, batch, sa, sb)
                };
            }
        }
    }
    for i in 0..batch {
        trsm(h, side, uplo, trans, diag, m, n, alpha, ptrs(a as _, i)? as *const T, lda, ptrs(b as _, i)? as *mut T, ldb)?;
    }
    Ok(())
}

/// trsv / tbsv / tpsv: solves op(A) x = b
unsafe fn trsv<T: Elem>(h: cublasHandle_t, kind: i32, uplo: c_int, trans: c_int, diag: c_int, n: c_int, k: c_int,
                        a: *const T, lda: c_int, x: *mut T, incx: c_int) -> R {
    check(h)?;
    let ldmin = match kind {
        G_FULL => n.max(1),
        G_BAND => (k + 1).max(1),
        _ => 0,
    };
    if !uplo_ok(uplo) || !op_ok(trans) || !diag_ok(diag) || n < 0 || k < 0 || lda < ldmin || incx == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let (xo, xi) = vec_of(n, incx);
    let lower = (uplo == FILL_LOWER) != (trans != OP_N);
    if kind == G_FULL {
        elems(lda, n)?;
        let (rs, cs) = strides(trans, lda);
        if trsv_wg::<T>(n, trans) {
            return trsvb_kernel(n, a as u64, rs, cs, lower, diag == DIAG_UNIT, T::from_f64(1.0), x as u64, xo, xi, 0, 1);
        }
        return trsv_launch(n, a as u64, rs, cs, lower, diag == DIAG_UNIT, T::from_f64(1.0), x as u64, xo, xi, 0, 1);
    }
    let t = expand::<T>(n, n, kind | smode(false, uplo, diag), a as u64, lda, k, k)?;
    let (rs, cs) = strides(trans, n);
    if trsv_wg::<T>(n, trans) {
        return trsvb_kernel(n, t.0, rs, cs, lower, diag == DIAG_UNIT, T::from_f64(1.0), x as u64, xo, xi, 0, 1);
    }
    trsv_launch(n, t.0, rs, cs, lower, diag == DIAG_UNIT, T::from_f64(1.0), x as u64, xo, xi, 0, 1)
}

/// strsv of 33 to 384 unknowns (op N: A's rows read along the lanes) or to 300 (op T) as one strsvb launch, a
/// workgroup of 256 threads, instead of the SIMD-group kernel on blocks of 64 with GEMV updates (simulated LN 200
/// 92.5 -> 24.5 us, UT 200 81.6 -> 43.7, LN 384 125.2 -> 45.8, LT 300 107.6 -> 92.9; but UT 512 131.0 / 243.5, and
/// n = 1000 with GEMM updates of 256-blocks 295.7 / 479.3). ZLUDA_BLAS_TRSV_WG=0 disables
fn trsv_wg<T: Elem>(n: i32, trans: c_int) -> bool {
    T::P == "s" && n > 32 && n <= if trans == OP_N { 384 } else { 300 }
        && std::env::var("ZLUDA_BLAS_TRSV_WG").as_deref() != Ok("0")
}

/// The largest order of A trsm solves by trsm_wg: A read along trsvb's lanes; right side, op N
const TRSM_WG_K: i32 = 320;
const TRSM_WG_K_RIGHT_N: i32 = 160;

/// trsm: op(A) X = alpha B (left) or X op(A) = alpha B (right), X over B
pub(crate) unsafe fn trsm<T: Elem>(h: cublasHandle_t, side: c_int, uplo: c_int, trans: c_int, diag: c_int, m: c_int, n: c_int,
                        alpha: *const T, a: *const T, lda: c_int, b: *mut T, ldb: c_int) -> R {
    check(h)?;
    let k = if side == SIDE_LEFT { m } else { n };
    if !side_ok(side) || !uplo_ok(uplo) || !op_ok(trans) || !diag_ok(diag) || m < 0 || n < 0 || lda < k.max(1) || ldb < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha)?;
    if m == 0 || n == 0 {
        return Ok(());
    }
    elems(lda, k)?;
    elems(ldb, n)?;
    if zero_scalar(&al.bytes(), std::mem::size_of::<T>()) {
        // alpha = 0: X = 0, A and B not read
        return geam_launch::<T>(m, n, 0, T::default(), b as u64, 0, 1, ldb, 0, 0, T::default(), b as u64, 0, 1, ldb,
                                b as u64, 0, 1, ldb);
    }
    let unit = diag == DIAG_UNIT;
    let lower = (uplo == FILL_LOWER) != (trans != OP_N);
    // f32, short triangles: diagonal blocks by trsvb (a workgroup a vector) and GEMM updates (trsm_wg), where trsvb's
    // lanes read adjacent elements of A (left with op N, right with op T) up to k = 320, right with op N up to 160;
    // blocks of 256 for under 32 vectors, 128 up to k = 256, else 64. Simulated against the batched-inverse /
    // SIMD-group path below: LLN 128 x 128 60.7 -> 25.3 us, LUN 200 x 100 144.4 -> 39.3, RLT 100 x 256 122.4 -> 52.0,
    // LLN 256 x 256 91.9 -> 79.4, LLN 256 x 16 89.5 -> 28.3, RUT 500 x 300 183.2 -> 159.7, RUN 200 x 100 112.5 ->
    // 52.7, RLN 100 x 160 95.0 -> 83.5; but LLN 384 x 384 130.0 / 137.5, 512 x 512 183.4 / 204.5, LLT 128 x 128 53.5 /
    // 65.6, 192 x 192 70.0 / 111.2, RLN 300 x 500 265.7 / 435.3, and f64 (emulated) LLN 128 x 128 184.5 / 358.2.
    // ZLUDA_BLAS_TRSM_WG=0 disables, =NB forces it (f32) with blocks of NB
    let nvec = if side == SIDE_LEFT { n } else { m };
    let kmax = match (side == SIDE_LEFT, trans == OP_N) {
        (true, true) | (false, false) => TRSM_WG_K,
        (false, true) => TRSM_WG_K_RIGHT_N,
        (true, false) => 0,
    };
    let wg = match std::env::var("ZLUDA_BLAS_TRSM_WG").ok().and_then(|v| v.parse::<i32>().ok()) {
        Some(nb) if T::P == "s" => nb.max(0),
        Some(_) => 0,
        None if T::P == "s" && k <= kmax => {
            if nvec < 32 { 256 } else if k <= 256 { 128 } else { 64 }
        }
        None => 0,
    };
    if wg > 0 {
        return trsm_wg(side, trans, lower, unit, m, n, al, a as u64, lda, b as u64, ldb, wg);
    }
    if side == SIDE_LEFT {
        // each column of B: op(A) x = alpha b
        let (rs, cs) = strides(trans, lda);
        trsv_launch(m, a as u64, rs, cs, (uplo == FILL_LOWER) != (trans != OP_N), unit, al, b as u64, 0, 1, ldb, n)
    } else {
        // each row of B: op(A)^T x = alpha b
        let (rs, cs) = strides(if trans == OP_N { OP_T } else { OP_N }, lda);
        trsv_launch(n, a as u64, rs, cs, (uplo == FILL_LOWER) != (trans == OP_N), unit, al, b as u64, 0, ldb, 1, m)
    }
}

/// symm: C = alpha A B + beta C (left) or alpha B A + beta C (right), A symmetric: a dense copy and a GEMM
unsafe fn symm<T: Elem>(h: cublasHandle_t, side: c_int, uplo: c_int, m: c_int, n: c_int, alpha: *const T, a: *const T,
                        lda: c_int, b: *const T, ldb: c_int, beta: *const T, c: *mut T, ldc: c_int) -> R {
    check(h)?;
    let k = if side == SIDE_LEFT { m } else { n };
    if !side_ok(side) || !uplo_ok(uplo) || m < 0 || n < 0 || lda < k.max(1) || ldb < m.max(1) || ldc < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    if m == 0 || n == 0 {
        return Ok(());
    }
    let t = expand::<T>(k, k, G_FULL | smode(true, uplo, 0), a as u64, lda, 0, 0)?;
    let name = format!("{}gemm", T::P);
    if side == SIDE_LEFT {
        gemm_launch(&name, OP_N, OP_N, m, n, m, al.bytes(), t.0, k, 0, b as u64, ldb, 0, be.bytes(), c as u64, ldc, 0, 1)
    } else {
        gemm_launch(&name, OP_N, OP_N, m, n, n, al.bytes(), b as u64, ldb, 0, t.0, k, 0, be.bytes(), c as u64, ldc, 0, 1)
    }
}

/// syrk / syr2k / syrkx: the triangle uplo of C = alpha op(A) op(B)^T [+ alpha op(B) op(A)^T] + beta C, by GEMMs
/// into a scratch and one masked C = w + beta C over the triangle
pub(crate) unsafe fn syrk<T: Elem>(h: cublasHandle_t, uplo: c_int, trans: c_int, n: c_int, k: c_int, alpha: *const T, a: *const T,
                        lda: c_int, b: *const T, ldb: c_int, beta: *const T, c: *mut T, ldc: c_int, two: bool) -> R {
    check(h)?;
    let rows = if trans == OP_N { n } else { k };
    if !uplo_ok(uplo) || !op_ok(trans) || n < 0 || k < 0 || lda < rows.max(1) || ldb < rows.max(1) || ldc < n.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    if n == 0 {
        return Ok(());
    }
    elems(ldc, n)?;
    let w = Tmp::new(elems(n, n)? as u64 * std::mem::size_of::<T>() as u64)?;
    // w = alpha op(A) op(B)^T [+ ...] from scratch (beta 0: no copy of C in); beta C joins in the masked write back
    let (ta, tb) = if trans == OP_N { (OP_N, OP_T) } else { (OP_T, OP_N) };
    let name = format!("{}gemm", T::P);
    gemm_launch(&name, ta, tb, n, n, k, al.bytes(), a as u64, lda, 0, b as u64, ldb, 0, T::default().bytes(), w.0, n, 0, 1)?;
    if two {
        gemm_launch(&name, ta, tb, n, n, k, al.bytes(), b as u64, ldb, 0, a as u64, lda, 0, T::from_f64(1.0).bytes(), w.0, n, 0, 1)?;
    }
    let mask = if uplo == FILL_UPPER { G_WRITE_UPPER } else { G_WRITE_LOWER };
    geam_launch::<T>(n, n, mask, T::from_f64(1.0), w.0, 0, 1, n, 0, 0, be, c as u64, 0, 1, ldc, c as u64, 0, 1, ldc)
}

/// trmm: C = alpha op(A) B (left) or alpha B op(A) (right), A triangular
unsafe fn trmm<T: Elem>(h: cublasHandle_t, side: c_int, uplo: c_int, trans: c_int, diag: c_int, m: c_int, n: c_int,
                        alpha: *const T, a: *const T, lda: c_int, b: *const T, ldb: c_int, c: *mut T, ldc: c_int) -> R {
    check(h)?;
    let k = if side == SIDE_LEFT { m } else { n };
    if !side_ok(side) || !uplo_ok(uplo) || !op_ok(trans) || !diag_ok(diag) || m < 0 || n < 0 || lda < k.max(1)
        || ldb < m.max(1) || ldc < m.max(1)
    {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha)?;
    if m == 0 || n == 0 {
        return Ok(());
    }
    if zero_scalar(&al.bytes(), std::mem::size_of::<T>()) {
        // alpha = 0: C = 0, A and B not read
        return geam_launch::<T>(m, n, 0, T::default(), c as u64, 0, 1, ldc, 0, 0, T::default(), c as u64, 0, 1, ldc,
                                c as u64, 0, 1, ldc);
    }
    let t = expand::<T>(k, k, G_FULL | smode(false, uplo, diag), a as u64, lda, 0, 0)?;
    // in place (C = B): B through a copy
    let bc;
    let (bp, ldbp) = if b as u64 == c as u64 {
        bc = Tmp::new(elems(m, n)? as u64 * std::mem::size_of::<T>() as u64)?;
        geam_launch::<T>(m, n, 0, T::from_f64(1.0), b as u64, 0, 1, ldb, 0, 0, T::default(), b as u64, 0, 0, 0, bc.0, 0, 1, m)?;
        (bc.0, m)
    } else {
        (b as u64, ldb)
    };
    let name = format!("{}gemm", T::P);
    let zero = T::default().bytes();
    if side == SIDE_LEFT {
        gemm_launch(&name, trans, OP_N, m, n, m, al.bytes(), t.0, k, 0, bp, ldbp, 0, zero, c as u64, ldc, 0, 1)
    } else {
        gemm_launch(&name, OP_N, trans, m, n, n, al.bytes(), bp, ldbp, 0, t.0, k, 0, zero, c as u64, ldc, 0, 1)
    }
}

/// geam: C = alpha op(A) + beta op(B)
pub(crate) unsafe fn geam<T: Elem>(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, alpha: *const T, a: *const T, lda: c_int,
                        beta: *const T, b: *const T, ldb: c_int, c: *mut T, ldc: c_int) -> R {
    check(h)?;
    let need = |t: c_int| if t == OP_N { m } else { n };
    if !op_ok(ta) || !op_ok(tb) || m < 0 || n < 0 || lda < need(ta).max(1) || ldb < need(tb).max(1) || ldc < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    // in place only as the same matrix
    if (c as u64 == a as u64 && (ta != OP_N || lda != ldc)) || (c as u64 == b as u64 && (tb != OP_N || ldb != ldc)) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    elems(ldc, n)?;
    let (ars, acs) = strides(ta, lda);
    let (brs, bcs) = strides(tb, ldb);
    geam_launch(m, n, 0, al, a as u64, 0, ars, acs, 0, 0, be, b as u64, 0, brs, bcs, c as u64, 0, 1, ldc)
}

/// dgmm: C = A diag(x) (right) or diag(x) A (left)
pub(crate) unsafe fn dgmm<T: Elem>(h: cublasHandle_t, side: c_int, m: c_int, n: c_int, a: *const T, lda: c_int, x: *const T, incx: c_int,
                        c: *mut T, ldc: c_int) -> R {
    check(h)?;
    if !side_ok(side) || m < 0 || n < 0 || lda < m.max(1) || ldc < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    elems(ldc.max(lda), n)?;
    let (xo, xi) = vec_of(if side == SIDE_LEFT { m } else { n }, incx);
    let (brs, bcs) = if side == SIDE_LEFT { (xi, 0) } else { (0, xi) };
    geam_launch(m, n, G_PROD, T::from_f64(1.0), a as u64, 0, 1, lda, 0, 0, T::default(), x as u64, xo, brs, bcs, c as u64, 0, 1, ldc)
}

// ------------------------------------------------------------------------------------------------- complex

/// cuComplex / cuDoubleComplex: (re, im) of the real element type
pub(crate) type Cx<T> = [T; 2];

fn cp<T: Elem>() -> &'static str {
    if T::P == "s" { "c" } else { "z" }
}

fn cbytes<T: Elem>(v: Cx<T>) -> [Arg<'static>; 2] {
    [Arg::Value(v[0].bytes()), Arg::Value(v[1].bytes())]
}

unsafe fn caxpy<T: Elem>(h: cublasHandle_t, n: c_int, alpha: Cx<T>, x: u64, incx: c_int, y: u64, incy: c_int, scal: bool) -> R {
    check(h)?;
    if n <= 0 || (scal && incx <= 0) {
        return Ok(());
    }
    let (xo, xi) = if scal { (0, incx) } else { vec_of(n, incx) };
    let (yo, yi) = vec_of(n, incy);
    let [ar, ai] = cbytes(alpha);
    launch(&format!("{}axpy", cp::<T>()), [grid1(n, 256), 1, 1], [256, 1, 1], &[
        i32v(n), i32v(scal as i32), ar, ai, Arg::Addr(x), i32v(xo), i32v(xi), Arg::Addr(y), i32v(yo), i32v(yi),
    ])
}

/// copy / swap of complex vectors: the real kernel on the real and the imaginary parts
unsafe fn ccopy<T: Elem>(h: cublasHandle_t, n: c_int, x: u64, incx: c_int, y: u64, incy: c_int, swap: bool) -> R {
    check(h)?;
    if n <= 0 {
        return Ok(());
    }
    let (xo, xi) = vec_of(n, incx);
    let (yo, yi) = vec_of(n, incy);
    for part in 0..2 {
        launch(&format!("{}copy", T::P), [grid1(n, 256), 1, 1], [256, 1, 1], &[
            i32v(n), i32v(swap as i32), Arg::Addr(x), i32v(2 * xo + part), i32v(2 * xi), Arg::Addr(y), i32v(2 * yo + part),
            i32v(2 * yi),
        ])?;
    }
    Ok(())
}

unsafe fn cdot<T: Elem>(h: cublasHandle_t, n: c_int, x: u64, incx: c_int, y: u64, incy: c_int, r: *mut Cx<T>, conj: bool) -> R {
    check(h)?;
    let v = if n <= 0 {
        [T::default(); 2]
    } else {
        let sz = 2 * std::mem::size_of::<T>() as u64;
        // (512 one-SIMD-group blocks: cdotc 1M 68.4 -> 62.2 us; 1024 67.4, 2048 85.1)
        let g = ((n as u32).div_ceil(32)).clamp(1, 512);
        let part = Tmp::new(g as u64 * sz)?;
        let res = Tmp::new(sz)?;
        let (xo, xi) = vec_of(n, incx);
        let (yo, yi) = vec_of(n, incy);
        let k = format!("{}reduce", cp::<T>());
        launch(&k, [g, 1, 1], [32, 1, 1], &[
            i32v(n), i32v(conj as i32), Arg::Addr(x), i32v(xo), i32v(xi), Arg::Addr(y), i32v(yo), i32v(yi), Arg::Addr(part.0),
        ])?;
        launch(&k, [1, 1, 1], [32, 1, 1], &[
            i32v(g as i32), i32v(3), Arg::Addr(part.0), i32v(0), i32v(1), Arg::Addr(part.0), i32v(0), i32v(1), Arg::Addr(res.0),
        ])?;
        dev_read::<Cx<T>>(res.0)?
    };
    result(h, r, v)
}

/// nrm2 (op 1) / asum (op 2) of a complex vector: the real reductions of both parts
unsafe fn cnorm<T: Elem>(h: cublasHandle_t, n: c_int, x: u64, incx: c_int, r: *mut T, op: i32) -> R {
    check(h)?;
    let v = if n <= 0 || incx <= 0 {
        T::default()
    } else if incx == 1 {
        reduce::<T>(2 * n, op, x, 1, x, 1)?
    } else {
        let sz = std::mem::size_of::<T>() as u64;
        let s0 = reduce::<T>(n, op, x, 2 * incx, x, 2 * incx)?;
        let s1 = reduce::<T>(n, op, x + sz, 2 * incx, x + sz, 2 * incx)?;
        T::from_f64(s0.to_f64() + s1.to_f64())
    };
    result(h, r, if op == 1 { T::from_f64(v.to_f64().sqrt()) } else { v })
}

unsafe fn cgemv<T: Elem>(h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, alpha: *const Cx<T>, a: u64, lda: c_int,
                         x: u64, incx: c_int, beta: *const Cx<T>, y: u64, incy: c_int) -> R {
    check(h)?;
    if !op_ok(trans) || m < 0 || n < 0 || lda < m.max(1) || incx == 0 || incy == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    let (rows, cols) = if trans == OP_N { (m, n) } else { (n, m) };
    if rows == 0 {
        return Ok(());
    }
    elems(lda, n)?;
    let (rs, cs) = strides(trans, lda);
    let (xo, xi) = vec_of(cols, incx);
    let (yo, yi) = vec_of(rows, incy);
    // column-contiguous rows (op N) on few threadgroups: the columns in s chunks as one batched launch of partial
    // products into a scratch (rows x s), then their sum with a ones vector (ZLUDA_BLAS_CGEMV_SPLIT=0 disables)
    let groups = (rows as i64 + 63) / 64;
    if rs == 1 && incx > 0 && groups < 128 && cols >= 256 && std::env::var("ZLUDA_BLAS_CGEMV_SPLIT").as_deref() != Ok("0") {
        let s = ((256 / groups) as i32).clamp(2, cols / 64);
        let ks = cols / s;
        let rem = cols - s * ks;
        let ns = s + (rem > 0) as i32;
        let esz = std::mem::size_of::<Cx<T>>() as u64;
        let p = Tmp::new(elems(rows, ns)? as u64 * esz)?;
        let one: Cx<T> = [T::from_f64(1.0), T::from_f64(0.0)];
        let zero: Cx<T> = [T::from_f64(0.0), T::from_f64(0.0)];
        let conj = (trans == OP_C) as i32;
        cgemv_k(rows, ks, conj, al, a, 0, rs, cs, ks * cs, x, xo, xi, ks * xi, zero, p.0, 0, 1, rows, s)?;
        if rem > 0 {
            let off = s * ks;
            cgemv_k(rows, rem, conj, al, a, off * cs, rs, cs, 0, x, xo + off * xi, xi, 0, zero, p.0, s * rows, 1, 0, 1)?;
        }
        let ones = Tmp::new(ns as u64 * esz)?;
        let (op, _) = agx::host_pointer(ones.0).ok_or(CUBLAS_STATUS_INTERNAL_ERROR)?;
        for i in 0..ns as usize {
            std::ptr::copy_nonoverlapping(&one as *const Cx<T> as *const u8, op.add(i * esz as usize), esz as usize);
        }
        return cgemv_k(rows, ns, 0, one, p.0, 0, 1, rows, 0, ones.0, 0, 1, 0, be, y, yo, yi, 0, 1);
    }
    // few long rows: a split-K m x 1 x cols product (ZLUDA_BLAS_GEMV_SPLIT=0 disables)
    // (not for contiguous rows: the SIMD-group-per-row kernel is faster, T 8192 x 256 250.7 -> 108.5 us)
    let ct = cs == 1 && std::env::var("ZLUDA_BLAS_CGEMV_T").as_deref() != Ok("0");
    if !ct && incx > 0 && incy == 1 && rows < 1024 && cols >= 1024 && std::env::var("ZLUDA_BLAS_GEMV_SPLIT").as_deref() != Ok("0")
        && cgemm_splitk(rows, 1, cols, al, a, 0, rs, cs, (trans == OP_C) as i32, x, xo, xi, 0, 0, be, y, rows)? {
        return Ok(());
    }
    cgemv_k(rows, cols, (trans == OP_C) as i32, al, a, 0, rs, cs, 0, x, xo, xi, 0, be, y, yo, yi, 0, 1)
}

/// The complex GEMV kernel (a thread per row), batched over grid y: A, x, y sa, sx, sy elements apart
#[allow(clippy::too_many_arguments)]
unsafe fn cgemv_k<T: Elem>(rows: i32, cols: i32, conj: i32, al: Cx<T>, a: u64, ao: i32, rs: i32, cs: i32, sa: i32, x: u64, xo: i32,
                           xi: i32, sx: i32, be: Cx<T>, y: u64, yo: i32, yi: i32, sy: i32, batch: i32) -> R {
    let ([ar, ai], [br, bi]) = (cbytes(al), cbytes(be));
    // contiguous rows (op T / C): a SIMD group per row, coalesced (2048^2 306.6 -> 113.7 us; ZLUDA_BLAS_CGEMV_T=0
    // disables)
    let (name, grid, block) = if cs == 1 && std::env::var("ZLUDA_BLAS_CGEMV_T").as_deref() != Ok("0") {
        ("gemv_t", [(rows as u32).div_ceil(8).min(8192), batch as u32, 1], [256, 1, 1])
    } else {
        ("gemv", [grid1(rows, 64), batch as u32, 1], [64, 1, 1])
    };
    launch(&format!("{}{}", cp::<T>(), name), grid, block, &[
        i32v(rows), i32v(cols), i32v(conj), ar, ai, Arg::Addr(a), i32v(ao), i32v(rs), i32v(cs),
        Arg::Addr(x), i32v(xo), i32v(xi), br, bi, Arg::Addr(y), i32v(yo), i32v(yi), i32v(sa), i32v(sx), i32v(sy),
    ])
}

pub(crate) unsafe fn cgemm<T: Elem>(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<T>, a: u64,
                         lda: c_int, sa: i64, b: u64, ldb: c_int, sb: i64, beta: *const Cx<T>, c: u64, ldc: c_int, sc: i64,
                         batch: c_int) -> R {
    check(h)?;
    if !op_ok(ta) || !op_ok(tb) || m < 0 || n < 0 || k < 0 || batch < 0 || ldc < m.max(1)
        || lda < (if ta == OP_N { m } else { k }).max(1) || ldb < (if tb == OP_N { k } else { n }).max(1)
    {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    if m == 0 || n == 0 || batch == 0 {
        return Ok(());
    }
    let big = |v: i64| v > i32::MAX as i64 / 2 || v < i32::MIN as i64 / 2;
    if big(sa) || big(sb) || big(sc) || big(sc * batch as i64) || big(ldc as i64 * n as i64) {
        return Err(fail("matrices beyond 2^30 elements are not supported", CUBLAS_STATUS_NOT_SUPPORTED));
    }
    let (ars, acs) = strides(ta, lda);
    let (brs, bcs) = strides(tb, ldb);
    let (ca, cb) = ((ta == OP_C) as i32, (tb == OP_C) as i32);
    // one real GEMM (2m x n x 2k) on the interleaved real views of B (ld 2 ldb) and C
    // (ld 2 ldc), A expanded to the real 2m x 2k W of alpha op(A) ({p}cexpa), on the real GEMM's tiles / matrix
    // units (512^3 478.5 -> 157.2 us, 64^3 33.7 -> 14.3; ZLUDA_BLAS_CGEMM_REAL=0 disables)
    // (f32 only: zgemm through the emulated dgemm is slower, 128^3 402.0 -> 623.6 us)
    // (strided batches too, a W per batch: 64^3 x 16 36.6 -> 21.3 us)
    let w4 = 4 * m as i64 * k as i64;
    let cbeta = be[1].to_f64() != 0.0;
    if T::P == "s" && m >= 32 && n >= 32 && k >= 16
        && !big(w4 * batch as i64) && !big(2 * sb) && !big(2 * sc)
        && std::env::var("ZLUDA_BLAS_CGEMM_REAL").as_deref() != Ok("0")
    {
        let esz = std::mem::size_of::<T>() as u64;
        let w = Tmp::new(w4 as u64 * batch as u64 * esz)?;
        let ([ar, ai], _) = (cbytes(al), ());
        let gy = ((k as u32).div_ceil(4)).clamp(1, 1024);
        launch(&format!("{}cexpa", cp::<T>()), [(m as u32).div_ceil(64), gy, batch as u32], [64, 4, 1], &[
            i32v(m), i32v(k), ar, ai, Arg::Addr(a), i32v(0), i32v(ars), i32v(acs), i32v(ca), Arg::Addr(w.0), i32v(sa as i32),
        ])?;
        // op(B) = B^T / B^H: gathered first into a contiguous k x n copy ({p}cgath; 512^3 479.9 -> 170.2 us)
        let bt = if tb == OP_N { None } else {
            let g = Tmp::new(2 * k as u64 * n as u64 * batch as u64 * esz)?;
            let gy = ((n as u32).div_ceil(4)).clamp(1, 1024);
            launch(&format!("{}cgath", cp::<T>()), [(k as u32).div_ceil(64), gy, batch as u32], [64, 4, 1], &[
                i32v(k), i32v(n), Arg::Addr(b), i32v(0), i32v(brs), i32v(bcs), i32v(cb), i32v(sb as i32), Arg::Addr(g.0),
            ])?;
            Some(g)
        };
        // a complex beta: C = beta C first ({p}cmscal), then the real GEMM adds to it (256^3 124.7 -> 47.1 us)
        let rbeta = if cbeta {
            let ([br, bi], gy) = (cbytes(be), ((n as u32).div_ceil(4)).clamp(1, 1024));
            launch(&format!("{}cmscal", cp::<T>()), [(m as u32).div_ceil(64), gy, batch as u32], [64, 4, 1], &[
                i32v(m), i32v(n), br, bi, Arg::Addr(c), i32v(ldc), i32v(sc as i32),
            ])?;
            T::from_f64(1.0)
        } else {
            be[0]
        };
        let (bp, ldbb, sbb) = match &bt { None => (b, ldb, sb), Some(g) => (g.0, k, k as i64 * n as i64) };
        return gemm_launch(&format!("{}gemm", T::P), OP_N, OP_N, 2 * m, n, 2 * k, T::from_f64(1.0).bytes(), w.0, 2 * m, w4, bp,
                           2 * ldbb, 2 * sbb, rbeta.bytes(), c, 2 * ldc, 2 * sc, batch);
    }
    // split-K for long-k products with few output tiles: k-slices as a batch into scratch, then their sum
    // C = alpha sum_s P_s + beta C as a batch (over columns) of m x 1 x s products with a ones vector
    // (ZLUDA_BLAS_SPLITK=0 disables)
    if batch == 1 && std::env::var("ZLUDA_BLAS_SPLITK").as_deref() != Ok("0")
        && cgemm_splitk(m, n, k, al, a, 0, ars, acs, ca, b, 0, brs, bcs, cb, be, c, ldc)? {
        return Ok(());
    }
    cgemm_k(m, n, k, al, a, 0, ars, acs, sa, ca, b, 0, brs, bcs, sb, cb, be, c, 0, ldc, sc, batch)
}

/// Split-K complex GEMM (offsets / strides in complex elements) for long-k products with few output tiles: false
/// (nothing launched) when not worth it
#[allow(clippy::too_many_arguments)]
unsafe fn cgemm_splitk<T: Elem>(m: i32, n: i32, k: i32, al: Cx<T>, a: u64, ao: i32, ars: i32, acs: i32, ca: i32, b: u64,
                                bo: i32, brs: i32, bcs: i32, cb: i32, be: Cx<T>, c: u64, ldc: i32) -> Result<bool, cublasStatus_t> {
    let big = |v: i64| v > i32::MAX as i64 / 2 || v < i32::MIN as i64 / 2;
    let blocks = ((m as u32).div_ceil(32) * (n as u32).div_ceil(32)) as i64;
    if blocks >= 64 || k < 256 {
        return Ok(false);
    }
    let s = (256 / blocks as i32).clamp(2, k / 64);
    let ks = k / s;
    let rem = k - s * ks;
    let ns = s + (rem > 0) as i32;
    let mn = elems(m, n)?;
    if big(mn as i64 * ns as i64) || big(k as i64 * acs as i64) || big(k as i64 * brs as i64) {
        return Ok(false);
    }
    let esz = std::mem::size_of::<Cx<T>>() as u64;
    let p = Tmp::new(mn as u64 * ns as u64 * esz)?;
    let one: Cx<T> = [T::from_f64(1.0), T::from_f64(0.0)];
    let zero: Cx<T> = [T::from_f64(0.0), T::from_f64(0.0)];
    cgemm_k(m, n, ks, one, a, ao, ars, acs, ks as i64 * acs as i64, ca, b, bo, brs, bcs, ks as i64 * brs as i64, cb, zero,
            p.0, 0, m, mn as i64, s)?;
    if rem > 0 {
        let off = s * ks;
        cgemm_k(m, n, rem, one, a, ao + off * acs, ars, acs, 0, ca, b, bo + off * brs, brs, bcs, 0, cb, zero, p.0, s * mn, m, 0, 1)?;
    }
    let ones = Tmp::new(ns as u64 * esz)?;
    let (op, _) = agx::host_pointer(ones.0).ok_or(CUBLAS_STATUS_INTERNAL_ERROR)?;
    for i in 0..ns as usize {
        std::ptr::copy_nonoverlapping(&one as *const Cx<T> as *const u8, op.add(i * esz as usize), esz as usize);
    }
    cgemm_k(m, 1, ns, al, p.0, 0, 1, mn, m as i64, 0, ones.0, 0, 1, 0, 0, 0, be, c, 0, ldc, ldc as i64, n)?;
    Ok(true)
}

/// One launch of the complex GEMM kernel (offsets and strides in complex elements)
#[allow(clippy::too_many_arguments)]
unsafe fn cgemm_k<T: Elem>(m: i32, n: i32, k: i32, al: Cx<T>, a: u64, ao: i32, ars: i32, acs: i32, sa: i64, ca: i32, b: u64,
                           bo: i32, brs: i32, bcs: i32, sb: i64, cb: i32, be: Cx<T>, c: u64, co: i32, ldc: i32, sc: i64,
                           batch: i32) -> R {
    let tile = if T::P == "s" { 32 } else { 16 };
    let ([ar, ai], [br, bi]) = (cbytes(al), cbytes(be));
    launch(&format!("{}gemm", cp::<T>()), [(m as u32).div_ceil(tile), (n as u32).div_ceil(tile), batch as u32], [16, 16, 1], &[
        i32v(m), i32v(n), i32v(k), ar, ai, Arg::Addr(a), i32v(ao), i32v(ars), i32v(acs), i32v(sa as i32), i32v(ca),
        Arg::Addr(b), i32v(bo), i32v(brs), i32v(bcs), i32v(sb as i32), i32v(cb), br, bi, Arg::Addr(c), i32v(co),
        i32v(ldc), i32v(sc as i32),
    ])
}

/// Csrot / Zdrot: the real rotation of one part (0 real, 1 imaginary) of complex vectors
unsafe fn crot<T: Elem>(n: c_int, x: u64, incx: c_int, y: u64, incy: c_int, part: i32, hm: [T; 4]) -> R {
    if n <= 0 {
        return Ok(());
    }
    let (xo, xi) = vec_of(n, incx);
    let (yo, yi) = vec_of(n, incy);
    launch(&format!("{}rot", T::P), [grid1(n, 256), 1, 1], [256, 1, 1], &[
        i32v(n), Arg::Value(hm[0].bytes()), Arg::Value(hm[1].bytes()), Arg::Value(hm[2].bytes()), Arg::Value(hm[3].bytes()),
        Arg::Addr(x), i32v(2 * xo + part), i32v(2 * xi), Arg::Addr(y), i32v(2 * yo + part), i32v(2 * yi),
    ])
}

// ------------------------------------------------------------------------------------------------- complex level 2 / 3
// On the complex geam kernel (structured copies, triangle merges, conjugation, dgmm), the complex GEMM / GEMV and
// the complex triangular solve kernel, as the real routines are on theirs.

const G_HERM: i32 = 512;
const G_CONJA: i32 = 1024;
const G_CONJB: i32 = 2048;
const G_REALDIAG: i32 = 4096;

fn cone<T: Elem>() -> Cx<T> {
    [T::from_f64(1.0), T::default()]
}

fn czero<T: Elem>() -> Cx<T> {
    [T::default(); 2]
}

fn cneg<T: Elem>(v: Cx<T>) -> Cx<T> {
    [T::from_f64(-v[0].to_f64()), T::from_f64(-v[1].to_f64())]
}

fn cconj<T: Elem>(v: Cx<T>) -> Cx<T> {
    [v[0], T::from_f64(-v[1].to_f64())]
}

fn cis<T: Elem>(v: Cx<T>, re: f64) -> bool {
    v[0].to_f64() == re && v[1].to_f64() == 0.0
}

fn csz<T: Elem>() -> u64 {
    2 * std::mem::size_of::<T>() as u64
}

/// A complex matrix view: element (i, j) at p[o + i rs + j cs] (complex elements), conjugated if conj
#[derive(Clone, Copy)]
struct V {
    p: u64,
    o: i32,
    rs: i32,
    cs: i32,
    conj: bool,
}

impl V {
    fn new(p: u64, o: i32, rs: i32, cs: i32) -> V {
        V { p, o, rs, cs, conj: false }
    }
    fn t(self) -> V {
        V { rs: self.cs, cs: self.rs, ..self }
    }
    fn at(self, i: i32, j: i32) -> V {
        V { o: self.o + i * self.rs + j * self.cs, ..self }
    }
    fn cj(self, c: bool) -> V {
        V { conj: self.conj != c, ..self }
    }
    /// op(A) of a column-major matrix with leading dimension ld
    fn op(p: u64, op: c_int, ld: c_int) -> V {
        let (rs, cs) = strides(op, ld);
        V { p, o: 0, rs, cs, conj: op == OP_C }
    }
}

/// One launch of the complex elementwise kernel over m x n (see cgeam in blas/gen_kernels.py)
unsafe fn cgeam_launch<T: Elem>(m: i32, n: i32, mode: i32, al: Cx<T>, a: V, kl: i32, ku: i32, be: Cx<T>, b: V, c: V) -> R {
    if m <= 0 || n <= 0 {
        return Ok(());
    }
    let mode = mode | if a.conj { G_CONJA } else { 0 } | if b.conj { G_CONJB } else { 0 };
    let gy = ((n as u32).div_ceil(4)).clamp(1, 1024);
    let ([ar, ai], [br, bi]) = (cbytes(al), cbytes(be));
    launch(&format!("{}geam", cp::<T>()), [(m as u32).div_ceil(64), gy, 1], [64, 4, 1], &[
        i32v(m), i32v(n), i32v(mode), ar, ai, Arg::Addr(a.p), i32v(a.o), i32v(a.rs), i32v(a.cs), i32v(kl), i32v(ku), br, bi,
        Arg::Addr(b.p), i32v(b.o), i32v(b.rs), i32v(b.cs), Arg::Addr(c.p), i32v(c.o), i32v(c.rs), i32v(c.cs),
    ])
}

/// A rows x cols dense copy (leading dimension rows) of the structured / banded / packed complex matrix `a`
unsafe fn cexpand<T: Elem>(rows: i32, cols: i32, mode: i32, a: u64, lda: i32, kl: i32, ku: i32) -> Result<Tmp, cublasStatus_t> {
    let t = Tmp::new(elems(rows, cols)? as u64 * csz::<T>())?;
    cgeam_launch::<T>(rows, cols, mode, cone(), V::new(a, 0, 1, lda), kl, ku, czero(), V::new(a, 0, 0, 0), V::new(t.0, 0, 1, rows))?;
    Ok(t)
}

/// A contiguous copy of a complex vector
unsafe fn cvec_copy<T: Elem>(n: i32, x: u64, incx: i32) -> Result<Tmp, cublasStatus_t> {
    let t = Tmp::new(n.max(1) as u64 * csz::<T>())?;
    let (xo, xi) = vec_of(n, incx);
    cgeam_launch::<T>(n, 1, 0, cone(), V::new(x, xo, xi, 0), 0, 0, czero(), V::new(x, 0, 0, 0), V::new(t.0, 0, 1, n))?;
    Ok(t)
}

/// C = alpha A B + beta C, m x n, inner k, for views; C needs a unit row or column stride (not conjugated): with a
/// unit column stride the kernel computes C^T = B^T A^T
unsafe fn cgemm_v<T: Elem>(m: i32, n: i32, k: i32, al: Cx<T>, a: V, b: V, be: Cx<T>, c: V) -> R {
    if m <= 0 || n <= 0 {
        return Ok(());
    }
    if c.rs != 1 && m != 1 {
        if c.cs == 1 || n == 1 {
            return cgemm_v(n, m, k, al, b.t(), a.t(), be, c.t());
        }
        return Err(fail("complex GEMM into a matrix without a unit stride", CUBLAS_STATUS_INTERNAL_ERROR));
    }
    let tile = if T::P == "s" { 32 } else { 16 };
    let ([ar, ai], [br, bi]) = (cbytes(al), cbytes(be));
    launch(&format!("{}gemm", cp::<T>()), [(m as u32).div_ceil(tile), (n as u32).div_ceil(tile), 1], [16, 16, 1], &[
        i32v(m), i32v(n), i32v(k), ar, ai, Arg::Addr(a.p), i32v(a.o), i32v(a.rs), i32v(a.cs), i32v(0), i32v(a.conj as i32),
        Arg::Addr(b.p), i32v(b.o), i32v(b.rs), i32v(b.cs), i32v(0), i32v(b.conj as i32), br, bi, Arg::Addr(c.p), i32v(c.o),
        i32v(c.cs), i32v(0),
    ])
}

/// y = alpha A x + beta y for a rows x cols view A (x and y at offset / increment)
unsafe fn cgemv_v<T: Elem>(rows: i32, cols: i32, al: Cx<T>, a: V, x: u64, xo: i32, xi: i32, be: Cx<T>, y: u64, yo: i32, yi: i32) -> R {
    if rows <= 0 {
        return Ok(());
    }
    let ([ar, ai], [br, bi]) = (cbytes(al), cbytes(be));
    launch(&format!("{}gemv", cp::<T>()), [grid1(rows, 64), 1, 1], [64, 1, 1], &[
        i32v(rows), i32v(cols), i32v(a.conj as i32), ar, ai, Arg::Addr(a.p), i32v(a.o), i32v(a.rs), i32v(a.cs),
        Arg::Addr(x), i32v(xo), i32v(xi), br, bi, Arg::Addr(y), i32v(yo), i32v(yi), i32v(0), i32v(0), i32v(0),
    ])
}

/// The complex triangular solve kernel (n <= 32, a SIMD group per vector): nv vectors at x[o + i rs + v cs]
unsafe fn ctrsv_launch<T: Elem>(n: i32, m: V, lower: bool, unit: bool, al: Cx<T>, x: V, nv: i32) -> R {
    if n <= 0 || nv <= 0 {
        return Ok(());
    }
    let [ar, ai] = cbytes(al);
    launch(&format!("{}trsv", cp::<T>()), [nv as u32, 1, 1], [32, 1, 1], &[
        i32v(n), Arg::Addr(m.p), i32v(m.o), i32v(m.rs), i32v(m.cs), i32v(lower as i32), i32v(unit as i32), i32v(m.conj as i32),
        ar, ai, Arg::Addr(x.p), i32v(x.o), i32v(x.rs), i32v(x.cs),
    ])
}

/// Solves M X = alpha B in place (k x nv, X over B) for a triangular view M: diagonal blocks by the solve kernel,
/// the rest of B updated by a GEMM after each (the first also scales it by alpha)
unsafe fn ctrsm_v<T: Elem>(k: i32, m: V, lower: bool, unit: bool, al: Cx<T>, b: V, nv: i32) -> R {
    let nb = 32;
    let nblk = (k + nb - 1) / nb;
    for step in 0..nblk {
        let blk = if lower { step } else { nblk - 1 - step };
        let p = blk * nb;
        let s = nb.min(k - p);
        let a1 = if step == 0 { al } else { cone() };
        ctrsv_launch(s, m.at(p, p), lower, unit, a1, b.at(p, 0), nv)?;
        let (r0, rn) = if lower { (p + s, k - p - s) } else { (0, p) };
        if rn > 0 {
            if nv == 1 {
                cgemv_v(rn, s, cneg(cone::<T>()), m.at(r0, p), b.p, b.o + p * b.rs, b.rs, a1, b.p, b.o + r0 * b.rs, b.rs)?;
            } else {
                cgemm_v(rn, nv, s, cneg(cone::<T>()), m.at(r0, p), b.at(p, 0), a1, b.at(r0, 0))?;
            }
        }
    }
    Ok(())
}

fn ldmin(kind: i32, n: i32, k: i32) -> i32 {
    match kind {
        G_FULL => n.max(1),
        G_BAND => (k + 1).max(1),
        _ => 0,
    }
}

/// geru / gerc: A = alpha x y^T (y^H) + A
unsafe fn cger<T: Elem>(h: cublasHandle_t, m: c_int, n: c_int, alpha: *const Cx<T>, x: u64, incx: c_int, y: u64, incy: c_int,
                        a: u64, lda: c_int, conj: bool) -> R {
    check(h)?;
    if m < 0 || n < 0 || incx == 0 || incy == 0 || lda < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha)?;
    if m == 0 || n == 0 || cis(al, 0.0) {
        return Ok(());
    }
    elems(lda, n)?;
    let (xo, xi) = vec_of(m, incx);
    let (yo, yi) = vec_of(n, incy);
    cgemm_v(m, n, 1, al, V::new(x, xo, xi, 0), V::new(y, yo, 0, yi).cj(conj), cone(), V::new(a, 0, 1, lda))
}

/// hemv / hbmv / hpmv (herm) and symv: y = alpha A x + beta y
unsafe fn chemv<T: Elem>(h: cublasHandle_t, kind: i32, herm: bool, uplo: c_int, n: c_int, k: c_int, alpha: *const Cx<T>, a: u64,
                         lda: c_int, x: u64, incx: c_int, beta: *const Cx<T>, y: u64, incy: c_int) -> R {
    check(h)?;
    if !uplo_ok(uplo) || n < 0 || k < 0 || lda < ldmin(kind, n, k) || incx == 0 || incy == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    if n == 0 {
        return Ok(());
    }
    let t = cexpand::<T>(n, n, kind | smode(true, uplo, 0) | if herm { G_HERM } else { 0 }, a, lda, k, k)?;
    let (xo, xi) = vec_of(n, incx);
    let (yo, yi) = vec_of(n, incy);
    cgemv_v(n, n, al, V::new(t.0, 0, 1, n), x, xo, xi, be, y, yo, yi)
}

/// her / her2 (herm) and syr / syr2: the triangle of A = alpha x y^H + conj(alpha) y x^H + A (one term without y)
unsafe fn cher<T: Elem>(h: cublasHandle_t, herm: bool, uplo: c_int, n: c_int, al: Cx<T>, x: u64, incx: c_int, y: Option<(u64, c_int)>,
                        a: u64, lda: c_int) -> R {
    check(h)?;
    if !uplo_ok(uplo) || n < 0 || incx == 0 || y.map_or(false, |v| v.1 == 0) || lda < n.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if n == 0 || cis(al, 0.0) {
        return Ok(());
    }
    elems(lda, n)?;
    let w = Tmp::new(elems(n, n)? as u64 * csz::<T>())?;
    let (xo, xi) = vec_of(n, incx);
    let xc = V::new(x, xo, xi, 0);
    let (yc, yr) = match y {
        Some((y, incy)) => {
            let (yo, yi) = vec_of(n, incy);
            (V::new(y, yo, yi, 0), V::new(y, yo, 0, yi).cj(herm))
        }
        None => (xc, V::new(x, xo, 0, xi).cj(herm)),
    };
    let wv = V::new(w.0, 0, 1, n);
    cgemm_v(n, n, 1, al, xc, yr, czero(), wv)?;
    if y.is_some() {
        let a2 = if herm { cconj(al) } else { al };
        cgemm_v(n, n, 1, a2, yc, V::new(x, xo, 0, xi).cj(herm), cone(), wv)?;
    }
    let mask = if uplo == FILL_UPPER { G_WRITE_UPPER } else { G_WRITE_LOWER } | if herm { G_REALDIAG } else { 0 };
    let av = V::new(a, 0, 1, lda);
    cgeam_launch::<T>(n, n, mask, cone(), wv, 0, 0, cone(), av, av)
}

/// trmv / tbmv / tpmv: x = op(A) x
unsafe fn ctrmv<T: Elem>(h: cublasHandle_t, kind: i32, uplo: c_int, trans: c_int, diag: c_int, n: c_int, k: c_int, a: u64, lda: c_int,
                         x: u64, incx: c_int) -> R {
    check(h)?;
    if !uplo_ok(uplo) || !op_ok(trans) || !diag_ok(diag) || n < 0 || k < 0 || lda < ldmin(kind, n, k) || incx == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let t = cexpand::<T>(n, n, kind | smode(false, uplo, diag), a, lda, k, k)?;
    let xc = cvec_copy::<T>(n, x, incx)?;
    let (xo, xi) = vec_of(n, incx);
    cgemv_v(n, n, cone::<T>(), V::op(t.0, trans, n), xc.0, 0, 1, czero(), x, xo, xi)
}

/// trsv / tbsv / tpsv: op(A) x = b, x over b
unsafe fn ctrsv<T: Elem>(h: cublasHandle_t, kind: i32, uplo: c_int, trans: c_int, diag: c_int, n: c_int, k: c_int, a: u64, lda: c_int,
                         x: u64, incx: c_int) -> R {
    check(h)?;
    if !uplo_ok(uplo) || !op_ok(trans) || !diag_ok(diag) || n < 0 || k < 0 || lda < ldmin(kind, n, k) || incx == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let tmp;
    let m = if kind == G_FULL {
        elems(lda, n)?;
        V::op(a, trans, lda)
    } else {
        tmp = cexpand::<T>(n, n, kind | smode(false, uplo, diag), a, lda, k, k)?;
        V::op(tmp.0, trans, n)
    };
    let lower = (uplo == FILL_LOWER) != (trans != OP_N);
    let (xo, xi) = vec_of(n, incx);
    ctrsm_v(n, m, lower, diag == DIAG_UNIT, cone::<T>(), V::new(x, xo, xi, 0), 1)
}

/// gbmv: y = alpha op(A) x + beta y, A m x n banded
unsafe fn cgbmv<T: Elem>(h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, kl: c_int, ku: c_int, alpha: *const Cx<T>, a: u64,
                         lda: c_int, x: u64, incx: c_int, beta: *const Cx<T>, y: u64, incy: c_int) -> R {
    check(h)?;
    if !op_ok(trans) || m < 0 || n < 0 || kl < 0 || ku < 0 || lda < kl + ku + 1 || incx == 0 || incy == 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    if m == 0 || n == 0 {
        return Ok(());
    }
    let t = cexpand::<T>(m, n, G_BAND, a, lda, kl, ku)?;
    let (rows, cols) = if trans == OP_N { (m, n) } else { (n, m) };
    let (xo, xi) = vec_of(cols, incx);
    let (yo, yi) = vec_of(rows, incy);
    cgemv_v(rows, cols, al, V::op(t.0, trans, m), x, xo, xi, be, y, yo, yi)
}

/// gemv over a batch: strided (sa / sx / sy elements apart) or pointer arrays (ptr)
unsafe fn cgemv_batch<T: Elem>(h: cublasHandle_t, trans: c_int, m: c_int, n: c_int, alpha: *const Cx<T>, a: u64, lda: c_int, sa: i64,
                               x: u64, incx: c_int, sx: i64, beta: *const Cx<T>, y: u64, incy: c_int, sy: i64, batch: c_int,
                               ptr: bool) -> R {
    check(h)?;
    if batch < 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let sz = csz::<T>() as i64;
    for i in 0..batch {
        let (ap, xp, yp) = if ptr {
            (ptrs(a as _, i)?, ptrs(x as _, i)?, ptrs(y as _, i)?)
        } else {
            let o = |base: u64, s: i64| (base as i64 + i as i64 * s * sz) as u64;
            (o(a, sa), o(x, sx), o(y, sy))
        };
        cgemv::<T>(h, trans, m, n, alpha, ap, lda, xp, incx, beta, yp, incy)?;
    }
    Ok(())
}

/// hemm (herm) / symm: C = alpha A B + beta C (left) or alpha B A + beta C (right)
unsafe fn chemm<T: Elem>(h: cublasHandle_t, herm: bool, side: c_int, uplo: c_int, m: c_int, n: c_int, alpha: *const Cx<T>, a: u64,
                         lda: c_int, b: u64, ldb: c_int, beta: *const Cx<T>, c: u64, ldc: c_int) -> R {
    check(h)?;
    let k = if side == SIDE_LEFT { m } else { n };
    if !side_ok(side) || !uplo_ok(uplo) || m < 0 || n < 0 || lda < k.max(1) || ldb < m.max(1) || ldc < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    if m == 0 || n == 0 {
        return Ok(());
    }
    elems(ldc, n)?;
    let t = cexpand::<T>(k, k, G_FULL | smode(true, uplo, 0) | if herm { G_HERM } else { 0 }, a, lda, 0, 0)?;
    let (tv, bv, cv) = (V::new(t.0, 0, 1, k), V::new(b, 0, 1, ldb), V::new(c, 0, 1, ldc));
    if side == SIDE_LEFT {
        cgemm_v(m, n, m, al, tv, bv, be, cv)
    } else {
        cgemm_v(m, n, n, al, bv, tv, be, cv)
    }
}

/// herk / her2k / herkx (herm: op is N or C, the diagonal kept real) and syrk / syr2k / syrkx (op N or T): the
/// triangle uplo of C = alpha op(A) op(B)^H [+ conj(alpha) op(B) op(A)^H] + beta C (^T for the symmetric ones)
pub(crate) unsafe fn cherk<T: Elem>(h: cublasHandle_t, herm: bool, uplo: c_int, trans: c_int, n: c_int, k: c_int, al: Cx<T>, a: u64, lda: c_int,
                         b: u64, ldb: c_int, be: Cx<T>, c: u64, ldc: c_int, two: bool) -> R {
    check(h)?;
    let rows = if trans == OP_N { n } else { k };
    let trans_ok = trans == OP_N || trans == if herm { OP_C } else { OP_T };
    if !uplo_ok(uplo) || !trans_ok || n < 0 || k < 0 || lda < rows.max(1) || ldb < rows.max(1) || ldc < n.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if n == 0 || ((k == 0 || cis(al, 0.0)) && cis(be, 1.0)) {
        return Ok(());
    }
    elems(ldc, n)?;
    let mask = if uplo == FILL_UPPER { G_WRITE_UPPER } else { G_WRITE_LOWER } | if herm { G_REALDIAG } else { 0 };
    let cv = V::new(c, 0, 1, ldc);
    if k == 0 || cis(al, 0.0) {
        return cgeam_launch::<T>(n, n, mask, czero(), cv, 0, 0, be, cv, cv);
    }
    // op(X) (n x k) and op(X)^H / ^T (k x n)
    let opx = |x: u64, ld: c_int| if trans == OP_N { V::new(x, 0, 1, ld) } else { V::new(x, 0, ld, 1).cj(herm) };
    let opxh = |x: u64, ld: c_int| if trans == OP_N { V::new(x, 0, ld, 1).cj(herm) } else { V::new(x, 0, 1, ld) };
    let w = Tmp::new(elems(n, n)? as u64 * csz::<T>())?;
    let wv = V::new(w.0, 0, 1, n);
    cgemm_v(n, n, k, al, opx(a, lda), opxh(b, ldb), czero(), wv)?;
    if two {
        cgemm_v(n, n, k, if herm { cconj(al) } else { al }, opx(b, ldb), opxh(a, lda), cone(), wv)?;
    }
    // each element reads its own C before writing it: in place is safe
    cgeam_launch::<T>(n, n, mask, cone(), wv, 0, 0, be, cv, cv)
}

/// trmm: C = alpha op(A) B (left) or alpha B op(A) (right), A triangular
unsafe fn ctrmm<T: Elem>(h: cublasHandle_t, side: c_int, uplo: c_int, trans: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const Cx<T>,
                         a: u64, lda: c_int, b: u64, ldb: c_int, c: u64, ldc: c_int) -> R {
    check(h)?;
    let k = if side == SIDE_LEFT { m } else { n };
    if !side_ok(side) || !uplo_ok(uplo) || !op_ok(trans) || !diag_ok(diag) || m < 0 || n < 0 || lda < k.max(1)
        || ldb < m.max(1) || ldc < m.max(1)
    {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha)?;
    if m == 0 || n == 0 {
        return Ok(());
    }
    elems(ldc.max(ldb), n)?;
    let t = cexpand::<T>(k, k, G_FULL | smode(false, uplo, diag), a, lda, 0, 0)?;
    // in place (C = B): B through a copy
    let bc;
    let bv = if b == c {
        bc = Tmp::new(elems(m, n)? as u64 * csz::<T>())?;
        cgeam_launch::<T>(m, n, 0, cone(), V::new(b, 0, 1, ldb), 0, 0, czero(), V::new(b, 0, 0, 0), V::new(bc.0, 0, 1, m))?;
        V::new(bc.0, 0, 1, m)
    } else {
        V::new(b, 0, 1, ldb)
    };
    let tv = V::op(t.0, trans, k);
    let cv = V::new(c, 0, 1, ldc);
    if side == SIDE_LEFT {
        cgemm_v(m, n, m, al, tv, bv, czero(), cv)
    } else {
        cgemm_v(m, n, n, al, bv, tv, czero(), cv)
    }
}

/// trsm: op(A) X = alpha B (left) or X op(A) = alpha B (right), X over B
pub(crate) unsafe fn ctrsm<T: Elem>(h: cublasHandle_t, side: c_int, uplo: c_int, trans: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const Cx<T>,
                         a: u64, lda: c_int, b: u64, ldb: c_int) -> R {
    check(h)?;
    let k = if side == SIDE_LEFT { m } else { n };
    if !side_ok(side) || !uplo_ok(uplo) || !op_ok(trans) || !diag_ok(diag) || m < 0 || n < 0 || lda < k.max(1) || ldb < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha)?;
    if m == 0 || n == 0 {
        return Ok(());
    }
    elems(lda, k)?;
    elems(ldb, n)?;
    let bv = V::new(b, 0, 1, ldb);
    if cis(al, 0.0) {
        // alpha = 0: X = 0, A and B not read
        return cgeam_launch::<T>(m, n, 0, czero(), bv, 0, 0, czero(), bv, bv);
    }
    let lower = (uplo == FILL_LOWER) != (trans != OP_N);
    let ma = V::op(a, trans, lda);
    if side == SIDE_LEFT {
        ctrsm_v(m, ma, lower, diag == DIAG_UNIT, al, bv, n)
    } else {
        // X op(A) = B: op(A)^T X^T = B^T
        ctrsm_v(n, ma.t(), !lower, diag == DIAG_UNIT, al, bv.t(), m)
    }
}

/// geam: C = alpha op(A) + beta op(B)
unsafe fn cgeam<T: Elem>(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, alpha: *const Cx<T>, a: u64, lda: c_int,
                         beta: *const Cx<T>, b: u64, ldb: c_int, c: u64, ldc: c_int) -> R {
    check(h)?;
    let need = |t: c_int| if t == OP_N { m } else { n };
    if !op_ok(ta) || !op_ok(tb) || m < 0 || n < 0 || lda < need(ta).max(1) || ldb < need(tb).max(1) || ldc < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if (c == a && (ta != OP_N || lda != ldc)) || (c == b && (tb != OP_N || ldb != ldc)) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?);
    elems(ldc, n)?;
    cgeam_launch::<T>(m, n, 0, al, V::op(a, ta, lda), 0, 0, be, V::op(b, tb, ldb), V::new(c, 0, 1, ldc))
}

/// dgmm: C = A diag(x) (right) or diag(x) A (left)
unsafe fn cdgmm<T: Elem>(h: cublasHandle_t, side: c_int, m: c_int, n: c_int, a: u64, lda: c_int, x: u64, incx: c_int, c: u64,
                         ldc: c_int) -> R {
    check(h)?;
    if !side_ok(side) || m < 0 || n < 0 || lda < m.max(1) || ldc < m.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    elems(ldc.max(lda), n)?;
    let (xo, xi) = vec_of(if side == SIDE_LEFT { m } else { n }, incx);
    let xv = if side == SIDE_LEFT { V::new(x, xo, xi, 0) } else { V::new(x, xo, 0, xi) };
    cgeam_launch::<T>(m, n, G_PROD, cone(), V::new(a, 0, 1, lda), 0, 0, czero(), xv, V::new(c, 0, 1, ldc))
}

/// Icamax / Icamin: the real kernel on |re| + |im|
unsafe fn camax<T: Elem>(h: cublasHandle_t, n: c_int, x: u64, incx: c_int, r: *mut c_int, min: bool) -> R {
    check(h)?;
    if n <= 0 || incx <= 0 {
        return result(h, r, 0);
    }
    let sz = std::mem::size_of::<T>() as u64;
    let g = ((n as u32).div_ceil(256)).clamp(1, reduce_blocks());
    let (pv, pi) = (Tmp::new(g as u64 * sz)?, Tmp::new(g as u64 * 4)?);
    let (cnt, ri) = (Tmp::new(16)?, Tmp::new(16)?);
    dev_write::<u32>(cnt.0, 0)?;
    launch(&format!("{}amax1", T::P), [g, 1, 1], [256, 1, 1], &[
        i32v(n), i32v(min as i32 | 2), Arg::Addr(x), i32v(0), i32v(2 * incx), Arg::Addr(pv.0), Arg::Addr(pi.0),
        Arg::Addr(cnt.0), Arg::Addr(ri.0),
    ])?;
    result(h, r, dev_read::<c_int>(ri.0)?)
}

/// a real scalar (her / herk alpha and beta) as a complex one
unsafe fn rscalar<T: Elem>(h: cublasHandle_t, p: *const T) -> Result<Cx<T>, cublasStatus_t> {
    Ok([scalar(h, p)?, T::default()])
}

// ------------------------------------------------------------------------------------------------- packed rank updates, complex rot

/// geam bit 13: C written in packed storage (the triangle of G_UPPER)
const G_PACK_OUT: i32 = 8192;

/// spr / spr2: the packed triangle of AP = alpha x y^T [+ alpha y x^T] + AP, through a dense copy updated by the
/// masked ger kernel and packed back
unsafe fn spr<T: Elem>(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const T, x: u64, incx: c_int, y: u64, incy: c_int, ap: u64,
                       two: bool) -> R {
    check(h)?;
    if !uplo_ok(uplo) || n < 0 || incx == 0 || (two && incy == 0) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let al = scalar(h, alpha)?;
    if n == 0 || al.to_f64() == 0.0 {
        return Ok(());
    }
    let t = expand::<T>(n, n, G_PACKED | smode(true, uplo, 0), ap, n, 0, 0)?;
    let mask = if uplo == FILL_UPPER { 1 } else { 2 };
    if two {
        ger_launch(n, n, mask, al, x, incx, y, incy, t.0, n)?;
        ger_launch(n, n, mask, al, y, incy, x, incx, t.0, n)?;
    } else {
        ger_launch(n, n, mask, al, x, incx, x, incx, t.0, n)?;
    }
    let w = if uplo == FILL_UPPER { G_WRITE_UPPER | G_UPPER } else { G_WRITE_LOWER };
    geam_launch::<T>(n, n, G_PACK_OUT | w, T::from_f64(1.0), t.0, 0, 1, n, 0, 0, T::default(), t.0, 0, 0, 0, ap, 0, 0, 0)
}

/// hpr / hpr2: as spr on the Hermitian packed triangle (the diagonal kept real)
unsafe fn chpr<T: Elem>(h: cublasHandle_t, uplo: c_int, n: c_int, al: Cx<T>, x: u64, incx: c_int, y: Option<(u64, c_int)>, ap: u64) -> R {
    check(h)?;
    if !uplo_ok(uplo) || n < 0 || incx == 0 || y.map_or(false, |v| v.1 == 0) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if n == 0 || cis(al, 0.0) {
        return Ok(());
    }
    let t = cexpand::<T>(n, n, G_PACKED | smode(true, uplo, 0) | G_HERM, ap, n, 0, 0)?;
    cher::<T>(h, true, uplo, n, al, x, incx, y, t.0, n)?;
    let w = if uplo == FILL_UPPER { G_WRITE_UPPER | G_UPPER } else { G_WRITE_LOWER };
    cgeam_launch::<T>(n, n, G_PACK_OUT | w, cone(), V::new(t.0, 0, 1, n), 0, 0, czero(), V::new(t.0, 0, 0, 0), V::new(ap, 0, 0, 0))
}

/// Crot / Zrot with a complex sine: x = c x + s y, y = c y - conj(s) x
unsafe fn crot_cs<T: Elem>(h: cublasHandle_t, n: c_int, x: u64, incx: c_int, y: u64, incy: c_int, c: *const T, s: *const Cx<T>) -> R {
    check(h)?;
    let (cv, sv) = (scalar(h, c)?, scalar(h, s)?);
    if n <= 0 {
        return Ok(());
    }
    let (xo, xi) = vec_of(n, incx);
    let (yo, yi) = vec_of(n, incy);
    let x0 = cvec_copy::<T>(n, x, incx)?;
    let cc = [cv, T::default()];
    let (xv, yv) = (V::new(x, xo, xi, 0), V::new(y, yo, yi, 0));
    cgeam_launch::<T>(n, 1, 0, cc, xv, 0, 0, sv, yv, xv)?;
    cgeam_launch::<T>(n, 1, 0, cneg(cconj(sv)), V::new(x0.0, 0, 1, 0), 0, 0, cc, yv, yv)
}

/// Crotg / Zrotg (reference BLAS): c, s and r with [c s; -conj(s) c] (a, b) = (r, 0); r over a
unsafe fn crotg<T: Elem>(h: cublasHandle_t, a: *mut Cx<T>, b: *const Cx<T>, c: *mut T, s: *mut Cx<T>) -> R {
    check(h)?;
    let (av, bv) = (scalar(h, a as *const Cx<T>)?, scalar(h, b)?);
    let (ar, ai, br, bi) = (av[0].to_f64(), av[1].to_f64(), bv[0].to_f64(), bv[1].to_f64());
    let f = T::from_f64;
    let aa = ar.hypot(ai);
    let (cv, sv, rv) = if aa == 0.0 {
        (0.0, [1.0, 0.0], [br, bi])
    } else {
        let ab = br.hypot(bi);
        let scale = aa + ab;
        let norm = scale * ((aa / scale).powi(2) + (ab / scale).powi(2)).sqrt();
        let (pr, pi) = (ar / aa, ai / aa);
        // s = alpha conj(b) / norm, r = alpha norm
        (aa / norm, [(pr * br + pi * bi) / norm, (pi * br - pr * bi) / norm], [pr * norm, pi * norm])
    };
    result(h, a, [f(rv[0]), f(rv[1])])?;
    result(h, c, f(cv))?;
    result(h, s, [f(sv[0]), f(sv[1])])
}

// ================================================================================================= entry points

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> cublasStatus_t {
            // the work already queued on the context's streams comes first (stream order); refused during a capture
            if !crate::cuda::library_sync(stringify!($name)) {
                return CUBLAS_STATUS_NOT_SUPPORTED;
            }
            status((|| -> R { $body })())
        }
    )*};
}

entry! {
    fn cublasCreate_v2(handle: *mut cublasHandle_t) {
        if handle.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        if !crate::backend::use_agx() {
            return Err(fail("cuBLAS needs ZLUDA_METAL_BACKEND=agx", CUBLAS_STATUS_NOT_SUPPORTED));
        }
        library()?;
        *handle = Box::into_raw(Box::new(Handle { stream: std::ptr::null_mut(), pointer_mode: 0, math_mode: 0, atomics_mode: 0, sm_count_target: 0, emu: [0; 6] }));
        Ok(())
    }
    fn cublasDestroy_v2(handle: cublasHandle_t) {
        check(handle)?;
        drop(Box::from_raw(handle));
        Ok(())
    }
    fn cublasGetVersion_v2(handle: cublasHandle_t, version: *mut c_int) {
        check(handle)?;
        *version = 120400;
        Ok(())
    }
    fn cublasSetStream_v2(handle: cublasHandle_t, stream: *mut c_void) {
        check(handle)?;
        (*handle).stream = stream;
        Ok(())
    }
    fn cublasGetStream_v2(handle: cublasHandle_t, stream: *mut *mut c_void) {
        check(handle)?;
        *stream = (*handle).stream;
        Ok(())
    }
    fn cublasSetPointerMode_v2(handle: cublasHandle_t, mode: c_int) {
        check(handle)?;
        (*handle).pointer_mode = mode;
        Ok(())
    }
    fn cublasGetPointerMode_v2(handle: cublasHandle_t, mode: *mut c_int) {
        check(handle)?;
        *mode = (*handle).pointer_mode;
        Ok(())
    }
    fn cublasSetMathMode(handle: cublasHandle_t, mode: c_int) {
        check(handle)?;
        (*handle).math_mode = mode;
        Ok(())
    }
    fn cublasGetMathMode(handle: cublasHandle_t, mode: *mut c_int) {
        check(handle)?;
        *mode = (*handle).math_mode;
        Ok(())
    }
    fn cublasSetWorkspace_v2(handle: cublasHandle_t, _ws: *mut c_void, _bytes: usize) {
        check(handle)
    }
    fn cublasSetAtomicsMode(handle: cublasHandle_t, mode: c_int) {
        check(handle)?;
        if !matches!(mode, 0 | 1) {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        (*handle).atomics_mode = mode;
        Ok(())
    }
    fn cublasGetAtomicsMode(handle: cublasHandle_t, mode: *mut c_int) {
        check(handle)?;
        if mode.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *mode = (*handle).atomics_mode;
        Ok(())
    }
    fn cublasSetSmCountTarget(handle: cublasHandle_t, count: c_int) {
        check(handle)?;
        if count < 0 {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        (*handle).sm_count_target = count;
        Ok(())
    }
    fn cublasGetSmCountTarget(handle: cublasHandle_t, count: *mut c_int) {
        check(handle)?;
        if count.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *count = (*handle).sm_count_target;
        Ok(())
    }
    // libraryPropertyType: major, minor, patch of the version cublasGetVersion reports (12.4.0)
    fn cublasGetProperty(kind: c_int, value: *mut c_int) {
        if value.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *value = match kind {
            0 => 12,
            1 => 4,
            2 => 0,
            _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
        };
        Ok(())
    }
    fn cublasLoggerConfigure(_on: c_int, _stdout: c_int, _stderr: c_int, _file: *const c_char) {
        Ok(())
    }
    // the asynchronous copies are synchronous (as the launches)
    fn cublasSetVectorAsync(n: c_int, elem: c_int, x: *const c_void, incx: c_int, y: *mut c_void, incy: c_int, _s: *mut c_void) {
        strided_copy(n, 1, elem, x as *const u8, incx as i64, 0, false, y as *mut u8, incy as i64, 0, true)
    }
    fn cublasGetVectorAsync(n: c_int, elem: c_int, x: *const c_void, incx: c_int, y: *mut c_void, incy: c_int, _s: *mut c_void) {
        strided_copy(n, 1, elem, x as *const u8, incx as i64, 0, true, y as *mut u8, incy as i64, 0, false)
    }
    fn cublasSetMatrixAsync(rows: c_int, cols: c_int, elem: c_int, a: *const c_void, lda: c_int, b: *mut c_void, ldb: c_int, _s: *mut c_void) {
        strided_copy(rows, cols, elem, a as *const u8, 1, lda as i64, false, b as *mut u8, 1, ldb as i64, true)
    }
    fn cublasGetMatrixAsync(rows: c_int, cols: c_int, elem: c_int, a: *const c_void, lda: c_int, b: *mut c_void, ldb: c_int, _s: *mut c_void) {
        strided_copy(rows, cols, elem, a as *const u8, 1, lda as i64, true, b as *mut u8, 1, ldb as i64, false)
    }
    fn cublasSetVector(n: c_int, elem: c_int, x: *const c_void, incx: c_int, y: *mut c_void, incy: c_int) {
        strided_copy(n, 1, elem, x as *const u8, incx as i64, 0, false, y as *mut u8, incy as i64, 0, true)
    }
    fn cublasGetVector(n: c_int, elem: c_int, x: *const c_void, incx: c_int, y: *mut c_void, incy: c_int) {
        strided_copy(n, 1, elem, x as *const u8, incx as i64, 0, true, y as *mut u8, incy as i64, 0, false)
    }
    fn cublasSetMatrix(rows: c_int, cols: c_int, elem: c_int, a: *const c_void, lda: c_int, b: *mut c_void, ldb: c_int) {
        strided_copy(rows, cols, elem, a as *const u8, 1, lda as i64, false, b as *mut u8, 1, ldb as i64, true)
    }
    fn cublasGetMatrix(rows: c_int, cols: c_int, elem: c_int, a: *const c_void, lda: c_int, b: *mut c_void, ldb: c_int) {
        strided_copy(rows, cols, elem, a as *const u8, 1, lda as i64, true, b as *mut u8, 1, ldb as i64, false)
    }

    fn cublasSaxpy_v2(h: cublasHandle_t, n: c_int, alpha: *const f32, x: *const f32, incx: c_int, y: *mut f32, incy: c_int) { axpy(h, n, alpha, x, incx, y, incy) }
    fn cublasDaxpy_v2(h: cublasHandle_t, n: c_int, alpha: *const f64, x: *const f64, incx: c_int, y: *mut f64, incy: c_int) { axpy(h, n, alpha, x, incx, y, incy) }
    fn cublasSscal_v2(h: cublasHandle_t, n: c_int, alpha: *const f32, x: *mut f32, incx: c_int) { scal(h, n, alpha, x, incx) }
    fn cublasDscal_v2(h: cublasHandle_t, n: c_int, alpha: *const f64, x: *mut f64, incx: c_int) { scal(h, n, alpha, x, incx) }
    fn cublasScopy_v2(h: cublasHandle_t, n: c_int, x: *const f32, incx: c_int, y: *mut f32, incy: c_int) { copy_swap(h, n, x as *mut f32, incx, y, incy, false) }
    fn cublasDcopy_v2(h: cublasHandle_t, n: c_int, x: *const f64, incx: c_int, y: *mut f64, incy: c_int) { copy_swap(h, n, x as *mut f64, incx, y, incy, false) }
    fn cublasSswap_v2(h: cublasHandle_t, n: c_int, x: *mut f32, incx: c_int, y: *mut f32, incy: c_int) { copy_swap(h, n, x, incx, y, incy, true) }
    fn cublasDswap_v2(h: cublasHandle_t, n: c_int, x: *mut f64, incx: c_int, y: *mut f64, incy: c_int) { copy_swap(h, n, x, incx, y, incy, true) }
    fn cublasSdot_v2(h: cublasHandle_t, n: c_int, x: *const f32, incx: c_int, y: *const f32, incy: c_int, r: *mut f32) { dot(h, n, x, incx, y, incy, r) }
    fn cublasDdot_v2(h: cublasHandle_t, n: c_int, x: *const f64, incx: c_int, y: *const f64, incy: c_int, r: *mut f64) { dot(h, n, x, incx, y, incy, r) }
    fn cublasSnrm2_v2(h: cublasHandle_t, n: c_int, x: *const f32, incx: c_int, r: *mut f32) { nrm2(h, n, x, incx, r) }
    fn cublasDnrm2_v2(h: cublasHandle_t, n: c_int, x: *const f64, incx: c_int, r: *mut f64) { nrm2(h, n, x, incx, r) }
    fn cublasSasum_v2(h: cublasHandle_t, n: c_int, x: *const f32, incx: c_int, r: *mut f32) { asum(h, n, x, incx, r) }
    fn cublasDasum_v2(h: cublasHandle_t, n: c_int, x: *const f64, incx: c_int, r: *mut f64) { asum(h, n, x, incx, r) }
    fn cublasIsamax_v2(h: cublasHandle_t, n: c_int, x: *const f32, incx: c_int, r: *mut c_int) { amax(h, n, x, incx, r, false) }
    fn cublasIdamax_v2(h: cublasHandle_t, n: c_int, x: *const f64, incx: c_int, r: *mut c_int) { amax(h, n, x, incx, r, false) }
    fn cublasIsamin_v2(h: cublasHandle_t, n: c_int, x: *const f32, incx: c_int, r: *mut c_int) { amax(h, n, x, incx, r, true) }
    fn cublasIdamin_v2(h: cublasHandle_t, n: c_int, x: *const f64, incx: c_int, r: *mut c_int) { amax(h, n, x, incx, r, true) }

    fn cublasSgemv_v2(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const f32, lda: c_int, x: *const f32, incx: c_int, beta: *const f32, y: *mut f32, incy: c_int) {
        gemv(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy)
    }
    fn cublasDgemv_v2(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const f64, a: *const f64, lda: c_int, x: *const f64, incx: c_int, beta: *const f64, y: *mut f64, incy: c_int) {
        gemv(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy)
    }
    fn cublasSgemm_v2(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const f32, lda: c_int, b: *const f32, ldb: c_int, beta: *const f32, c: *mut f32, ldc: c_int) {
        gemm(h, ta, tb, m, n, k, alpha, a, lda, 0, b, ldb, 0, beta, c, ldc, 0, 1)
    }
    fn cublasDgemm_v2(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const f64, a: *const f64, lda: c_int, b: *const f64, ldb: c_int, beta: *const f64, c: *mut f64, ldc: c_int) {
        gemm(h, ta, tb, m, n, k, alpha, a, lda, 0, b, ldb, 0, beta, c, ldc, 0, 1)
    }
    fn cublasSgemmStridedBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const f32, lda: c_int, sa: i64, b: *const f32, ldb: c_int, sb: i64, beta: *const f32, c: *mut f32, ldc: c_int, sc: i64, batch: c_int) {
        gemm(h, ta, tb, m, n, k, alpha, a, lda, sa, b, ldb, sb, beta, c, ldc, sc, batch)
    }
    fn cublasDgemmStridedBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const f64, a: *const f64, lda: c_int, sa: i64, b: *const f64, ldb: c_int, sb: i64, beta: *const f64, c: *mut f64, ldc: c_int, sc: i64, batch: c_int) {
        gemm(h, ta, tb, m, n, k, alpha, a, lda, sa, b, ldb, sb, beta, c, ldc, sc, batch)
    }
    fn cublasSgemmBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const *const f32, lda: c_int, b: *const *const f32, ldb: c_int, beta: *const f32, c: *const *mut f32, ldc: c_int, batch: c_int) {
        gemm_batched(h, ta, tb, m, n, k, alpha, a as u64, lda, b as u64, ldb, beta, c as u64, ldc, batch)
    }
    fn cublasDgemmBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const f64, a: *const *const f64, lda: c_int, b: *const *const f64, ldb: c_int, beta: *const f64, c: *const *mut f64, ldc: c_int, batch: c_int) {
        gemm_batched(h, ta, tb, m, n, k, alpha, a as u64, lda, b as u64, ldb, beta, c as u64, ldc, batch)
    }
    fn cublasHgemm(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const u16, a: *const u16, lda: c_int, b: *const u16, ldb: c_int, beta: *const u16, c: *mut u16, ldc: c_int) {
        check(h)?;
        let (al, be) = (half_to_f32(scalar(h, alpha)?), half_to_f32(scalar(h, beta)?));
        gemm_launch("gemm_f16_f16", ta, tb, m, n, k, al.to_le_bytes().to_vec(), a as u64, lda, 0, b as u64, ldb, 0, be.to_le_bytes().to_vec(), c as u64, ldc, 0, 1)
    }
    fn cublasHgemmStridedBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const u16, a: *const u16, lda: c_int, sa: i64, b: *const u16, ldb: c_int, sb: i64, beta: *const u16, c: *mut u16, ldc: c_int, sc: i64, batch: c_int) {
        check(h)?;
        let (al, be) = (half_to_f32(scalar(h, alpha)?), half_to_f32(scalar(h, beta)?));
        gemm_launch("gemm_f16_f16", ta, tb, m, n, k, al.to_le_bytes().to_vec(), a as u64, lda, sa, b as u64, ldb, sb, be.to_le_bytes().to_vec(), c as u64, ldc, sc, batch)
    }
    fn cublasGemmEx(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const c_void, a: *const c_void, at: c_int, lda: c_int, b: *const c_void, bt: c_int, ldb: c_int, beta: *const c_void, c: *mut c_void, ct: c_int, ldc: c_int, compute: c_int, _algo: c_int) {
        check(h)?;
        match complex_ex(at, bt, ct, compute)? {
            Some(CUDA_C_32F) => return cgemm::<f32>(h, ta, tb, m, n, k, alpha as _, a as u64, lda, 0, b as u64, ldb, 0, beta as _, c as u64, ldc, 0, 1),
            Some(_) => return cgemm::<f64>(h, ta, tb, m, n, k, alpha as _, a as u64, lda, 0, b as u64, ldb, 0, beta as _, c as u64, ldc, 0, 1),
            None => {}
        }
        let (name, al, be) = gemm_ex_kernel(h, at, bt, ct, compute, alpha, beta)?;
        gemm_launch(&name, ta, tb, m, n, k, al, a as u64, lda, 0, b as u64, ldb, 0, be, c as u64, ldc, 0, 1)
    }
    fn cublasGemmStridedBatchedEx(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const c_void, a: *const c_void, at: c_int, lda: c_int, sa: i64, b: *const c_void, bt: c_int, ldb: c_int, sb: i64, beta: *const c_void, c: *mut c_void, ct: c_int, ldc: c_int, sc: i64, batch: c_int, compute: c_int, _algo: c_int) {
        check(h)?;
        match complex_ex(at, bt, ct, compute)? {
            Some(CUDA_C_32F) => return cgemm::<f32>(h, ta, tb, m, n, k, alpha as _, a as u64, lda, sa, b as u64, ldb, sb, beta as _, c as u64, ldc, sc, batch),
            Some(_) => return cgemm::<f64>(h, ta, tb, m, n, k, alpha as _, a as u64, lda, sa, b as u64, ldb, sb, beta as _, c as u64, ldc, sc, batch),
            None => {}
        }
        let (name, al, be) = gemm_ex_kernel(h, at, bt, ct, compute, alpha, beta)?;
        gemm_launch(&name, ta, tb, m, n, k, al, a as u64, lda, sa, b as u64, ldb, sb, be, c as u64, ldc, sc, batch)
    }
    fn cublasGemmBatchedEx(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const c_void, a: *const *const c_void, at: c_int, lda: c_int, b: *const *const c_void, bt: c_int, ldb: c_int, beta: *const c_void, c: *const *mut c_void, ct: c_int, ldc: c_int, batch: c_int, compute: c_int, _algo: c_int) {
        check(h)?;
        match complex_ex(at, bt, ct, compute)? {
            Some(CUDA_C_32F) => return ok(cublasCgemmBatched(h, ta, tb, m, n, k, alpha as _, a as _, lda, b as _, ldb, beta as _, c as _, ldc, batch)),
            Some(_) => return ok(cublasZgemmBatched(h, ta, tb, m, n, k, alpha as _, a as _, lda, b as _, ldb, beta as _, c as _, ldc, batch)),
            None => {}
        }
        let (name, al, be) = gemm_ex_kernel(h, at, bt, ct, compute, alpha, beta)?;
        gemm_launch_p(&name, ta, tb, m, n, k, al, a as u64, lda, 0, b as u64, ldb, 0, be, c as u64, ldc, 0, batch, Some([a as u64, b as u64, c as u64]))
    }
}

entry! {
    fn cublasSrot_v2(h: cublasHandle_t, n: c_int, x: *mut f32, incx: c_int, y: *mut f32, incy: c_int, c: *const f32, s: *const f32) { check(h)?; let (c, s) = (scalar(h, c)?, scalar(h, s)?); rot(h, n, x, incx, y, incy, [c, -s, s, c]) }
    fn cublasSrotg_v2(h: cublasHandle_t, a: *mut f32, b: *mut f32, c: *mut f32, s: *mut f32) { rotg(h, a, b, c, s) }
    fn cublasSrotm_v2(h: cublasHandle_t, n: c_int, x: *mut f32, incx: c_int, y: *mut f32, incy: c_int, param: *const f32) { rotm(h, n, x, incx, y, incy, param) }
    fn cublasSrotmg_v2(h: cublasHandle_t, d1: *mut f32, d2: *mut f32, x1: *mut f32, y1: *const f32, param: *mut f32) { rotmg(h, d1, d2, x1, y1, param) }
    fn cublasSger_v2(h: cublasHandle_t, m: c_int, n: c_int, alpha: *const f32, x: *const f32, incx: c_int, y: *const f32, incy: c_int, a: *mut f32, lda: c_int) { ger(h, m, n, alpha, x, incx, y, incy, a, lda) }
    fn cublasSsyr_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f32, x: *const f32, incx: c_int, a: *mut f32, lda: c_int) { syr(h, uplo, n, alpha, x, incx, x, incx, a, lda, false) }
    fn cublasSsyr2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f32, x: *const f32, incx: c_int, y: *const f32, incy: c_int, a: *mut f32, lda: c_int) { syr(h, uplo, n, alpha, x, incx, y, incy, a, lda, true) }
    fn cublasSgemvStridedBatched(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const f32, lda: c_int, sa: i64, x: *const f32, incx: c_int, sx: i64, beta: *const f32, y: *mut f32, incy: c_int, sy: i64, batch: c_int) { gemv_sb(h, t, m, n, alpha, a, lda, sa, x, incx, sx, beta, y, incy, sy, batch) }
    fn cublasSgemvBatched(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const *const f32, lda: c_int, x: *const *const f32, incx: c_int, beta: *const f32, y: *const *mut f32, incy: c_int, batch: c_int) { let ylen = (if t == 0 { m } else { n }) as i64 * (incy as i64).abs(); if batch > 1 && std::env::var("ZLUDA_BLAS_UNIFORM").as_deref() != Ok("0") { if let (Some((ap, sa)), Some((xp, sx)), Some((yp, sy))) = (uniform(a as _, batch, 4, 0)?, uniform(x as _, batch, 4, 0)?, uniform(y as _, batch, 4, ylen.max(1))?) { return gemv_sb(h, t, m, n, alpha, ap as *const f32, lda, sa, xp as *const f32, incx, sx, beta, yp as *mut f32, incy, sy, batch); } } for i in 0..batch.max(0) { gemv_sb(h, t, m, n, alpha, ptrs(a as _, i)? as *const f32, lda, 0, ptrs(x as _, i)? as *const f32, incx, 0, beta, ptrs(y as _, i)? as *mut f32, incy, 0, 1)?; } if batch < 0 { return Err(CUBLAS_STATUS_INVALID_VALUE); } Ok(()) }
    fn cublasSsymv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f32, a: *const f32, lda: c_int, x: *const f32, incx: c_int, beta: *const f32, y: *mut f32, incy: c_int) { symv(h, G_FULL, uplo, n, 0, alpha, a, lda, x, incx, beta, y, incy) }
    fn cublasSsbmv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const f32, lda: c_int, x: *const f32, incx: c_int, beta: *const f32, y: *mut f32, incy: c_int) { symv(h, G_BAND, uplo, n, k, alpha, a, lda, x, incx, beta, y, incy) }
    fn cublasSspmv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f32, ap: *const f32, x: *const f32, incx: c_int, beta: *const f32, y: *mut f32, incy: c_int) { symv(h, G_PACKED, uplo, n, 0, alpha, ap, 1, x, incx, beta, y, incy) }
    fn cublasSgbmv_v2(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, kl: c_int, ku: c_int, alpha: *const f32, a: *const f32, lda: c_int, x: *const f32, incx: c_int, beta: *const f32, y: *mut f32, incy: c_int) { gbmv(h, t, m, n, kl, ku, alpha, a, lda, x, incx, beta, y, incy) }
    fn cublasStrmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const f32, lda: c_int, x: *mut f32, incx: c_int) { trmv(h, G_FULL, uplo, t, diag, n, 0, a, lda, x, incx) }
    fn cublasStbmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, k: c_int, a: *const f32, lda: c_int, x: *mut f32, incx: c_int) { trmv(h, G_BAND, uplo, t, diag, n, k, a, lda, x, incx) }
    fn cublasStpmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, ap: *const f32, x: *mut f32, incx: c_int) { trmv(h, G_PACKED, uplo, t, diag, n, 0, ap, 1, x, incx) }
    fn cublasStrsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const f32, lda: c_int, x: *mut f32, incx: c_int) { trsv(h, G_FULL, uplo, t, diag, n, 0, a, lda, x, incx) }
    fn cublasStbsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, k: c_int, a: *const f32, lda: c_int, x: *mut f32, incx: c_int) { trsv(h, G_BAND, uplo, t, diag, n, k, a, lda, x, incx) }
    fn cublasStpsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, ap: *const f32, x: *mut f32, incx: c_int) { trsv(h, G_PACKED, uplo, t, diag, n, 0, ap, 1, x, incx) }
    fn cublasSsymm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const f32, lda: c_int, b: *const f32, ldb: c_int, beta: *const f32, c: *mut f32, ldc: c_int) { symm(h, side, uplo, m, n, alpha, a, lda, b, ldb, beta, c, ldc) }
    fn cublasSsyrk_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const f32, lda: c_int, beta: *const f32, c: *mut f32, ldc: c_int) { syrk(h, uplo, t, n, k, alpha, a, lda, a, lda, beta, c, ldc, false) }
    fn cublasSsyr2k_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const f32, lda: c_int, b: *const f32, ldb: c_int, beta: *const f32, c: *mut f32, ldc: c_int) { syrk(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc, true) }
    fn cublasSsyrkx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const f32, lda: c_int, b: *const f32, ldb: c_int, beta: *const f32, c: *mut f32, ldc: c_int) { syrk(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc, false) }
    fn cublasStrmm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const f32, lda: c_int, b: *const f32, ldb: c_int, c: *mut f32, ldc: c_int) { trmm(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, c, ldc) }
    fn cublasStrsm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const f32, lda: c_int, b: *mut f32, ldb: c_int) { trsm(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb) }
    fn cublasStrsmBatched(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const *const f32, lda: c_int, b: *const *mut f32, ldb: c_int, batch: c_int) { trsm_batched(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, batch) }
    fn cublasSgeam(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, alpha: *const f32, a: *const f32, lda: c_int, beta: *const f32, b: *const f32, ldb: c_int, c: *mut f32, ldc: c_int) { geam(h, ta, tb, m, n, alpha, a, lda, beta, b, ldb, c, ldc) }
    fn cublasSdgmm(h: cublasHandle_t, side: c_int, m: c_int, n: c_int, a: *const f32, lda: c_int, x: *const f32, incx: c_int, c: *mut f32, ldc: c_int) { dgmm(h, side, m, n, a, lda, x, incx, c, ldc) }
    fn cublasDrot_v2(h: cublasHandle_t, n: c_int, x: *mut f64, incx: c_int, y: *mut f64, incy: c_int, c: *const f64, s: *const f64) { check(h)?; let (c, s) = (scalar(h, c)?, scalar(h, s)?); rot(h, n, x, incx, y, incy, [c, -s, s, c]) }
    fn cublasDrotg_v2(h: cublasHandle_t, a: *mut f64, b: *mut f64, c: *mut f64, s: *mut f64) { rotg(h, a, b, c, s) }
    fn cublasDrotm_v2(h: cublasHandle_t, n: c_int, x: *mut f64, incx: c_int, y: *mut f64, incy: c_int, param: *const f64) { rotm(h, n, x, incx, y, incy, param) }
    fn cublasDrotmg_v2(h: cublasHandle_t, d1: *mut f64, d2: *mut f64, x1: *mut f64, y1: *const f64, param: *mut f64) { rotmg(h, d1, d2, x1, y1, param) }
    fn cublasDger_v2(h: cublasHandle_t, m: c_int, n: c_int, alpha: *const f64, x: *const f64, incx: c_int, y: *const f64, incy: c_int, a: *mut f64, lda: c_int) { ger(h, m, n, alpha, x, incx, y, incy, a, lda) }
    fn cublasDsyr_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f64, x: *const f64, incx: c_int, a: *mut f64, lda: c_int) { syr(h, uplo, n, alpha, x, incx, x, incx, a, lda, false) }
    fn cublasDsyr2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f64, x: *const f64, incx: c_int, y: *const f64, incy: c_int, a: *mut f64, lda: c_int) { syr(h, uplo, n, alpha, x, incx, y, incy, a, lda, true) }
    fn cublasDgemvStridedBatched(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const f64, a: *const f64, lda: c_int, sa: i64, x: *const f64, incx: c_int, sx: i64, beta: *const f64, y: *mut f64, incy: c_int, sy: i64, batch: c_int) { gemv_sb(h, t, m, n, alpha, a, lda, sa, x, incx, sx, beta, y, incy, sy, batch) }
    fn cublasDgemvBatched(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const f64, a: *const *const f64, lda: c_int, x: *const *const f64, incx: c_int, beta: *const f64, y: *const *mut f64, incy: c_int, batch: c_int) { let ylen = (if t == 0 { m } else { n }) as i64 * (incy as i64).abs(); if batch > 1 && std::env::var("ZLUDA_BLAS_UNIFORM").as_deref() != Ok("0") { if let (Some((ap, sa)), Some((xp, sx)), Some((yp, sy))) = (uniform(a as _, batch, 8, 0)?, uniform(x as _, batch, 8, 0)?, uniform(y as _, batch, 8, ylen.max(1))?) { return gemv_sb(h, t, m, n, alpha, ap as *const f64, lda, sa, xp as *const f64, incx, sx, beta, yp as *mut f64, incy, sy, batch); } } for i in 0..batch.max(0) { gemv_sb(h, t, m, n, alpha, ptrs(a as _, i)? as *const f64, lda, 0, ptrs(x as _, i)? as *const f64, incx, 0, beta, ptrs(y as _, i)? as *mut f64, incy, 0, 1)?; } if batch < 0 { return Err(CUBLAS_STATUS_INVALID_VALUE); } Ok(()) }
    fn cublasDsymv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f64, a: *const f64, lda: c_int, x: *const f64, incx: c_int, beta: *const f64, y: *mut f64, incy: c_int) { symv(h, G_FULL, uplo, n, 0, alpha, a, lda, x, incx, beta, y, incy) }
    fn cublasDsbmv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, k: c_int, alpha: *const f64, a: *const f64, lda: c_int, x: *const f64, incx: c_int, beta: *const f64, y: *mut f64, incy: c_int) { symv(h, G_BAND, uplo, n, k, alpha, a, lda, x, incx, beta, y, incy) }
    fn cublasDspmv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f64, ap: *const f64, x: *const f64, incx: c_int, beta: *const f64, y: *mut f64, incy: c_int) { symv(h, G_PACKED, uplo, n, 0, alpha, ap, 1, x, incx, beta, y, incy) }
    fn cublasDgbmv_v2(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, kl: c_int, ku: c_int, alpha: *const f64, a: *const f64, lda: c_int, x: *const f64, incx: c_int, beta: *const f64, y: *mut f64, incy: c_int) { gbmv(h, t, m, n, kl, ku, alpha, a, lda, x, incx, beta, y, incy) }
    fn cublasDtrmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const f64, lda: c_int, x: *mut f64, incx: c_int) { trmv(h, G_FULL, uplo, t, diag, n, 0, a, lda, x, incx) }
    fn cublasDtbmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, k: c_int, a: *const f64, lda: c_int, x: *mut f64, incx: c_int) { trmv(h, G_BAND, uplo, t, diag, n, k, a, lda, x, incx) }
    fn cublasDtpmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, ap: *const f64, x: *mut f64, incx: c_int) { trmv(h, G_PACKED, uplo, t, diag, n, 0, ap, 1, x, incx) }
    fn cublasDtrsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const f64, lda: c_int, x: *mut f64, incx: c_int) { trsv(h, G_FULL, uplo, t, diag, n, 0, a, lda, x, incx) }
    fn cublasDtbsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, k: c_int, a: *const f64, lda: c_int, x: *mut f64, incx: c_int) { trsv(h, G_BAND, uplo, t, diag, n, k, a, lda, x, incx) }
    fn cublasDtpsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, ap: *const f64, x: *mut f64, incx: c_int) { trsv(h, G_PACKED, uplo, t, diag, n, 0, ap, 1, x, incx) }
    fn cublasDsymm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, m: c_int, n: c_int, alpha: *const f64, a: *const f64, lda: c_int, b: *const f64, ldb: c_int, beta: *const f64, c: *mut f64, ldc: c_int) { symm(h, side, uplo, m, n, alpha, a, lda, b, ldb, beta, c, ldc) }
    fn cublasDsyrk_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f64, a: *const f64, lda: c_int, beta: *const f64, c: *mut f64, ldc: c_int) { syrk(h, uplo, t, n, k, alpha, a, lda, a, lda, beta, c, ldc, false) }
    fn cublasDsyr2k_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f64, a: *const f64, lda: c_int, b: *const f64, ldb: c_int, beta: *const f64, c: *mut f64, ldc: c_int) { syrk(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc, true) }
    fn cublasDsyrkx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f64, a: *const f64, lda: c_int, b: *const f64, ldb: c_int, beta: *const f64, c: *mut f64, ldc: c_int) { syrk(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc, false) }
    fn cublasDtrmm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const f64, a: *const f64, lda: c_int, b: *const f64, ldb: c_int, c: *mut f64, ldc: c_int) { trmm(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, c, ldc) }
    fn cublasDtrsm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const f64, a: *const f64, lda: c_int, b: *mut f64, ldb: c_int) { trsm(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb) }
    fn cublasDtrsmBatched(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const f64, a: *const *const f64, lda: c_int, b: *const *mut f64, ldb: c_int, batch: c_int) { trsm_batched(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, batch) }
    fn cublasDgeam(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, alpha: *const f64, a: *const f64, lda: c_int, beta: *const f64, b: *const f64, ldb: c_int, c: *mut f64, ldc: c_int) { geam(h, ta, tb, m, n, alpha, a, lda, beta, b, ldb, c, ldc) }
    fn cublasDdgmm(h: cublasHandle_t, side: c_int, m: c_int, n: c_int, a: *const f64, lda: c_int, x: *const f64, incx: c_int, c: *mut f64, ldc: c_int) { dgmm(h, side, m, n, a, lda, x, incx, c, ldc) }
}

entry! {
    fn cublasCaxpy_v2(h: cublasHandle_t, n: c_int, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: c_int, y: *mut Cx<f32>, incy: c_int) { check(h)?; caxpy::<f32>(h, n, scalar(h, alpha)?, x as u64, incx, y as u64, incy, false) }
    fn cublasCscal_v2(h: cublasHandle_t, n: c_int, alpha: *const Cx<f32>, x: *mut Cx<f32>, incx: c_int) { check(h)?; caxpy::<f32>(h, n, scalar(h, alpha)?, x as u64, incx, x as u64, incx, true) }
    fn cublasCsscal_v2(h: cublasHandle_t, n: c_int, alpha: *const f32, x: *mut Cx<f32>, incx: c_int) { check(h)?; caxpy::<f32>(h, n, [scalar(h, alpha)?, 0.0], x as u64, incx, x as u64, incx, true) }
    fn cublasCcopy_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f32>, incx: c_int, y: *mut Cx<f32>, incy: c_int) { ccopy::<f32>(h, n, x as u64, incx, y as u64, incy, false) }
    fn cublasCswap_v2(h: cublasHandle_t, n: c_int, x: *mut Cx<f32>, incx: c_int, y: *mut Cx<f32>, incy: c_int) { ccopy::<f32>(h, n, x as u64, incx, y as u64, incy, true) }
    fn cublasCdotu_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f32>, incx: c_int, y: *const Cx<f32>, incy: c_int, r: *mut Cx<f32>) { cdot::<f32>(h, n, x as u64, incx, y as u64, incy, r, false) }
    fn cublasCdotc_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f32>, incx: c_int, y: *const Cx<f32>, incy: c_int, r: *mut Cx<f32>) { cdot::<f32>(h, n, x as u64, incx, y as u64, incy, r, true) }
    fn cublasScnrm2_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f32>, incx: c_int, r: *mut f32) { cnorm::<f32>(h, n, x as u64, incx, r, 1) }
    fn cublasScasum_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f32>, incx: c_int, r: *mut f32) { cnorm::<f32>(h, n, x as u64, incx, r, 2) }
    fn cublasCsrot_v2(h: cublasHandle_t, n: c_int, x: *mut Cx<f32>, incx: c_int, y: *mut Cx<f32>, incy: c_int, c: *const f32, s: *const f32) { check(h)?; let (c, s) = (scalar(h, c)?, scalar(h, s)?); for part in 0..2 { crot::<f32>(n, x as u64, incx, y as u64, incy, part, [c, -s, s, c])?; } Ok(()) }
    fn cublasCgemv_v2(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, x: *const Cx<f32>, incx: c_int, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: c_int) { cgemv(h, t, m, n, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasCgemm_v2(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *const Cx<f32>, ldb: c_int, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: c_int) { cgemm(h, ta, tb, m, n, k, alpha, a as u64, lda, 0, b as u64, ldb, 0, beta, c as u64, ldc, 0, 1) }
    fn cublasCgemm3m(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *const Cx<f32>, ldb: c_int, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: c_int) { cgemm(h, ta, tb, m, n, k, alpha, a as u64, lda, 0, b as u64, ldb, 0, beta, c as u64, ldc, 0, 1) }
    fn cublasCgemmStridedBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, sa: i64, b: *const Cx<f32>, ldb: c_int, sb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: c_int, sc: i64, batch: c_int) { cgemm(h, ta, tb, m, n, k, alpha, a as u64, lda, sa, b as u64, ldb, sb, beta, c as u64, ldc, sc, batch) }
    fn cublasCgemmBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const *const Cx<f32>, lda: c_int, b: *const *const Cx<f32>, ldb: c_int, beta: *const Cx<f32>, c: *const *mut Cx<f32>, ldc: c_int, batch: c_int) { if batch < 0 { return Err(CUBLAS_STATUS_INVALID_VALUE); } if batch > 1 && std::env::var("ZLUDA_BLAS_UNIFORM").as_deref() != Ok("0") { if let (Some((ap, sa)), Some((bp, sb)), Some((cp_, sc))) = (uniform(a as _, batch, 8, 0)?, uniform(b as _, batch, 8, 0)?, uniform(c as _, batch, 8, (ldc as i64 * n as i64).max(1))?) { return cgemm(h, ta, tb, m, n, k, alpha, ap, lda, sa, bp, ldb, sb, beta, cp_, ldc, sc, batch); } } for i in 0..batch { cgemm(h, ta, tb, m, n, k, alpha, ptrs(a as _, i)?, lda, 0, ptrs(b as _, i)?, ldb, 0, beta, ptrs(c as _, i)?, ldc, 0, 1)?; } Ok(()) }
    fn cublasZaxpy_v2(h: cublasHandle_t, n: c_int, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: c_int, y: *mut Cx<f64>, incy: c_int) { check(h)?; caxpy::<f64>(h, n, scalar(h, alpha)?, x as u64, incx, y as u64, incy, false) }
    fn cublasZscal_v2(h: cublasHandle_t, n: c_int, alpha: *const Cx<f64>, x: *mut Cx<f64>, incx: c_int) { check(h)?; caxpy::<f64>(h, n, scalar(h, alpha)?, x as u64, incx, x as u64, incx, true) }
    fn cublasZdscal_v2(h: cublasHandle_t, n: c_int, alpha: *const f64, x: *mut Cx<f64>, incx: c_int) { check(h)?; caxpy::<f64>(h, n, [scalar(h, alpha)?, 0.0], x as u64, incx, x as u64, incx, true) }
    fn cublasZcopy_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f64>, incx: c_int, y: *mut Cx<f64>, incy: c_int) { ccopy::<f64>(h, n, x as u64, incx, y as u64, incy, false) }
    fn cublasZswap_v2(h: cublasHandle_t, n: c_int, x: *mut Cx<f64>, incx: c_int, y: *mut Cx<f64>, incy: c_int) { ccopy::<f64>(h, n, x as u64, incx, y as u64, incy, true) }
    fn cublasZdotu_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f64>, incx: c_int, y: *const Cx<f64>, incy: c_int, r: *mut Cx<f64>) { cdot::<f64>(h, n, x as u64, incx, y as u64, incy, r, false) }
    fn cublasZdotc_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f64>, incx: c_int, y: *const Cx<f64>, incy: c_int, r: *mut Cx<f64>) { cdot::<f64>(h, n, x as u64, incx, y as u64, incy, r, true) }
    fn cublasDznrm2_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f64>, incx: c_int, r: *mut f64) { cnorm::<f64>(h, n, x as u64, incx, r, 1) }
    fn cublasDzasum_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f64>, incx: c_int, r: *mut f64) { cnorm::<f64>(h, n, x as u64, incx, r, 2) }
    fn cublasZdrot_v2(h: cublasHandle_t, n: c_int, x: *mut Cx<f64>, incx: c_int, y: *mut Cx<f64>, incy: c_int, c: *const f64, s: *const f64) { check(h)?; let (c, s) = (scalar(h, c)?, scalar(h, s)?); for part in 0..2 { crot::<f64>(n, x as u64, incx, y as u64, incy, part, [c, -s, s, c])?; } Ok(()) }
    fn cublasZgemv_v2(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, x: *const Cx<f64>, incx: c_int, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: c_int) { cgemv(h, t, m, n, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasZgemm_v2(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *const Cx<f64>, ldb: c_int, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: c_int) { cgemm(h, ta, tb, m, n, k, alpha, a as u64, lda, 0, b as u64, ldb, 0, beta, c as u64, ldc, 0, 1) }
    fn cublasSspr_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f32, x: *const f32, incx: c_int, ap: *mut f32) { spr(h, uplo, n, alpha, x as u64, incx, x as u64, incx, ap as u64, false) }
    fn cublasSspr2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f32, x: *const f32, incx: c_int, y: *const f32, incy: c_int, ap: *mut f32) { spr(h, uplo, n, alpha, x as u64, incx, y as u64, incy, ap as u64, true) }
    fn cublasDspr_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f64, x: *const f64, incx: c_int, ap: *mut f64) { spr(h, uplo, n, alpha, x as u64, incx, x as u64, incx, ap as u64, false) }
    fn cublasDspr2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f64, x: *const f64, incx: c_int, y: *const f64, incy: c_int, ap: *mut f64) { spr(h, uplo, n, alpha, x as u64, incx, y as u64, incy, ap as u64, true) }
    fn cublasChpr_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f32, x: *const Cx<f32>, incx: c_int, ap: *mut Cx<f32>) { check(h)?; let al = rscalar(h, alpha)?; chpr::<f32>(h, uplo, n, al, x as u64, incx, None, ap as u64) }
    fn cublasChpr2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: c_int, y: *const Cx<f32>, incy: c_int, ap: *mut Cx<f32>) { check(h)?; let al = scalar(h, alpha)?; chpr::<f32>(h, uplo, n, al, x as u64, incx, Some((y as u64, incy)), ap as u64) }
    fn cublasCrot_v2(h: cublasHandle_t, n: c_int, x: *mut Cx<f32>, incx: c_int, y: *mut Cx<f32>, incy: c_int, c: *const f32, s: *const Cx<f32>) { crot_cs::<f32>(h, n, x as u64, incx, y as u64, incy, c, s) }
    fn cublasCrotg_v2(h: cublasHandle_t, a: *mut Cx<f32>, b: *const Cx<f32>, c: *mut f32, s: *mut Cx<f32>) { crotg::<f32>(h, a, b, c, s) }
    fn cublasZhpr_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f64, x: *const Cx<f64>, incx: c_int, ap: *mut Cx<f64>) { check(h)?; let al = rscalar(h, alpha)?; chpr::<f64>(h, uplo, n, al, x as u64, incx, None, ap as u64) }
    fn cublasZhpr2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: c_int, y: *const Cx<f64>, incy: c_int, ap: *mut Cx<f64>) { check(h)?; let al = scalar(h, alpha)?; chpr::<f64>(h, uplo, n, al, x as u64, incx, Some((y as u64, incy)), ap as u64) }
    fn cublasZrot_v2(h: cublasHandle_t, n: c_int, x: *mut Cx<f64>, incx: c_int, y: *mut Cx<f64>, incy: c_int, c: *const f64, s: *const Cx<f64>) { crot_cs::<f64>(h, n, x as u64, incx, y as u64, incy, c, s) }
    fn cublasZrotg_v2(h: cublasHandle_t, a: *mut Cx<f64>, b: *const Cx<f64>, c: *mut f64, s: *mut Cx<f64>) { crotg::<f64>(h, a, b, c, s) }
    fn cublasCgeru_v2(h: cublasHandle_t, m: c_int, n: c_int, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: c_int, y: *const Cx<f32>, incy: c_int, a: *mut Cx<f32>, lda: c_int) { cger::<f32>(h, m, n, alpha, x as u64, incx, y as u64, incy, a as u64, lda, false) }
    fn cublasCgerc_v2(h: cublasHandle_t, m: c_int, n: c_int, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: c_int, y: *const Cx<f32>, incy: c_int, a: *mut Cx<f32>, lda: c_int) { cger::<f32>(h, m, n, alpha, x as u64, incx, y as u64, incy, a as u64, lda, true) }
    fn cublasChemv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, x: *const Cx<f32>, incx: c_int, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: c_int) { chemv::<f32>(h, G_FULL, true, uplo, n, 0, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasCsymv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, x: *const Cx<f32>, incx: c_int, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: c_int) { chemv::<f32>(h, G_FULL, false, uplo, n, 0, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasChbmv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, x: *const Cx<f32>, incx: c_int, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: c_int) { chemv::<f32>(h, G_BAND, true, uplo, n, k, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasChpmv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, x: *const Cx<f32>, incx: c_int, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: c_int) { chemv::<f32>(h, G_PACKED, true, uplo, n, 0, alpha, a as u64, 0, x as u64, incx, beta, y as u64, incy) }
    fn cublasCher_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f32, x: *const Cx<f32>, incx: c_int, a: *mut Cx<f32>, lda: c_int) { check(h)?; let al = rscalar(h, alpha)?; cher::<f32>(h, true, uplo, n, al, x as u64, incx, None, a as u64, lda) }
    fn cublasCher2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: c_int, y: *const Cx<f32>, incy: c_int, a: *mut Cx<f32>, lda: c_int) { check(h)?; let al = scalar(h, alpha)?; cher::<f32>(h, true, uplo, n, al, x as u64, incx, Some((y as u64, incy)), a as u64, lda) }
    fn cublasCsyr_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: c_int, a: *mut Cx<f32>, lda: c_int) { check(h)?; let al = scalar(h, alpha)?; cher::<f32>(h, false, uplo, n, al, x as u64, incx, None, a as u64, lda) }
    fn cublasCsyr2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: c_int, y: *const Cx<f32>, incy: c_int, a: *mut Cx<f32>, lda: c_int) { check(h)?; let al = scalar(h, alpha)?; cher::<f32>(h, false, uplo, n, al, x as u64, incx, Some((y as u64, incy)), a as u64, lda) }
    fn cublasCtrmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const Cx<f32>, lda: c_int, x: *mut Cx<f32>, incx: c_int) { ctrmv::<f32>(h, G_FULL, uplo, t, diag, n, 0, a as u64, lda, x as u64, incx) }
    fn cublasCtbmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, k: c_int, a: *const Cx<f32>, lda: c_int, x: *mut Cx<f32>, incx: c_int) { ctrmv::<f32>(h, G_BAND, uplo, t, diag, n, k, a as u64, lda, x as u64, incx) }
    fn cublasCtpmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const Cx<f32>, x: *mut Cx<f32>, incx: c_int) { ctrmv::<f32>(h, G_PACKED, uplo, t, diag, n, 0, a as u64, 0, x as u64, incx) }
    fn cublasCtrsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const Cx<f32>, lda: c_int, x: *mut Cx<f32>, incx: c_int) { ctrsv::<f32>(h, G_FULL, uplo, t, diag, n, 0, a as u64, lda, x as u64, incx) }
    fn cublasCtbsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, k: c_int, a: *const Cx<f32>, lda: c_int, x: *mut Cx<f32>, incx: c_int) { ctrsv::<f32>(h, G_BAND, uplo, t, diag, n, k, a as u64, lda, x as u64, incx) }
    fn cublasCtpsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const Cx<f32>, x: *mut Cx<f32>, incx: c_int) { ctrsv::<f32>(h, G_PACKED, uplo, t, diag, n, 0, a as u64, 0, x as u64, incx) }
    fn cublasCgbmv_v2(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, kl: c_int, ku: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, x: *const Cx<f32>, incx: c_int, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: c_int) { cgbmv::<f32>(h, t, m, n, kl, ku, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasCgemvStridedBatched(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, sa: i64, x: *const Cx<f32>, incx: c_int, sx: i64, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: c_int, sy: i64, batch: c_int) { cgemv_batch::<f32>(h, t, m, n, alpha, a as u64, lda, sa, x as u64, incx, sx, beta, y as u64, incy, sy, batch, false) }
    fn cublasCgemvBatched(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const Cx<f32>, a: *const *const Cx<f32>, lda: c_int, x: *const *const Cx<f32>, incx: c_int, beta: *const Cx<f32>, y: *const *mut Cx<f32>, incy: c_int, batch: c_int) { cgemv_batch::<f32>(h, t, m, n, alpha, a as u64, lda, 0, x as u64, incx, 0, beta, y as u64, incy, 0, batch, true) }
    fn cublasChemm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, m: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *const Cx<f32>, ldb: c_int, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: c_int) { chemm::<f32>(h, true, side, uplo, m, n, alpha, a as u64, lda, b as u64, ldb, beta, c as u64, ldc) }
    fn cublasCsymm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, m: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *const Cx<f32>, ldb: c_int, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: c_int) { chemm::<f32>(h, false, side, uplo, m, n, alpha, a as u64, lda, b as u64, ldb, beta, c as u64, ldc) }
    fn cublasCherk_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const Cx<f32>, lda: c_int, beta: *const f32, c: *mut Cx<f32>, ldc: c_int) { check(h)?; let (al, be) = (rscalar(h, alpha)?, rscalar(h, beta)?); cherk::<f32>(h, true, uplo, t, n, k, al, a as u64, lda, a as u64, lda, be, c as u64, ldc, false) }
    fn cublasCsyrk_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?); cherk::<f32>(h, false, uplo, t, n, k, al, a as u64, lda, a as u64, lda, be, c as u64, ldc, false) }
    fn cublasCher2k_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *const Cx<f32>, ldb: c_int, beta: *const f32, c: *mut Cx<f32>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, rscalar(h, beta)?); cherk::<f32>(h, true, uplo, t, n, k, al, a as u64, lda, b as u64, ldb, be, c as u64, ldc, true) }
    fn cublasCsyr2k_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *const Cx<f32>, ldb: c_int, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?); cherk::<f32>(h, false, uplo, t, n, k, al, a as u64, lda, b as u64, ldb, be, c as u64, ldc, true) }
    fn cublasCherkx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *const Cx<f32>, ldb: c_int, beta: *const f32, c: *mut Cx<f32>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, rscalar(h, beta)?); cherk::<f32>(h, true, uplo, t, n, k, al, a as u64, lda, b as u64, ldb, be, c as u64, ldc, false) }
    fn cublasCsyrkx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *const Cx<f32>, ldb: c_int, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?); cherk::<f32>(h, false, uplo, t, n, k, al, a as u64, lda, b as u64, ldb, be, c as u64, ldc, false) }
    fn cublasCtrmm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *const Cx<f32>, ldb: c_int, c: *mut Cx<f32>, ldc: c_int) { ctrmm::<f32>(h, side, uplo, t, diag, m, n, alpha, a as u64, lda, b as u64, ldb, c as u64, ldc) }
    fn cublasCtrsm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, b: *mut Cx<f32>, ldb: c_int) { ctrsm::<f32>(h, side, uplo, t, diag, m, n, alpha, a as u64, lda, b as u64, ldb) }
    fn cublasCtrsmBatched(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const Cx<f32>, a: *const *const Cx<f32>, lda: c_int, b: *const *mut Cx<f32>, ldb: c_int, batch: c_int) { if batch < 0 { return Err(CUBLAS_STATUS_INVALID_VALUE); } for i in 0..batch { ctrsm::<f32>(h, side, uplo, t, diag, m, n, alpha, ptrs(a as _, i)?, lda, ptrs(b as _, i)?, ldb)?; } Ok(()) }
    fn cublasCgeam(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, beta: *const Cx<f32>, b: *const Cx<f32>, ldb: c_int, c: *mut Cx<f32>, ldc: c_int) { cgeam::<f32>(h, ta, tb, m, n, alpha, a as u64, lda, beta, b as u64, ldb, c as u64, ldc) }
    fn cublasCdgmm(h: cublasHandle_t, side: c_int, m: c_int, n: c_int, a: *const Cx<f32>, lda: c_int, x: *const Cx<f32>, incx: c_int, c: *mut Cx<f32>, ldc: c_int) { cdgmm::<f32>(h, side, m, n, a as u64, lda, x as u64, incx, c as u64, ldc) }
    fn cublasIcamax_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f32>, incx: c_int, r: *mut c_int) { camax::<f32>(h, n, x as u64, incx, r, false) }
    fn cublasIcamin_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f32>, incx: c_int, r: *mut c_int) { camax::<f32>(h, n, x as u64, incx, r, true) }
    fn cublasZgeru_v2(h: cublasHandle_t, m: c_int, n: c_int, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: c_int, y: *const Cx<f64>, incy: c_int, a: *mut Cx<f64>, lda: c_int) { cger::<f64>(h, m, n, alpha, x as u64, incx, y as u64, incy, a as u64, lda, false) }
    fn cublasZgerc_v2(h: cublasHandle_t, m: c_int, n: c_int, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: c_int, y: *const Cx<f64>, incy: c_int, a: *mut Cx<f64>, lda: c_int) { cger::<f64>(h, m, n, alpha, x as u64, incx, y as u64, incy, a as u64, lda, true) }
    fn cublasZhemv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, x: *const Cx<f64>, incx: c_int, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: c_int) { chemv::<f64>(h, G_FULL, true, uplo, n, 0, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasZsymv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, x: *const Cx<f64>, incx: c_int, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: c_int) { chemv::<f64>(h, G_FULL, false, uplo, n, 0, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasZhbmv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, x: *const Cx<f64>, incx: c_int, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: c_int) { chemv::<f64>(h, G_BAND, true, uplo, n, k, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasZhpmv_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, x: *const Cx<f64>, incx: c_int, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: c_int) { chemv::<f64>(h, G_PACKED, true, uplo, n, 0, alpha, a as u64, 0, x as u64, incx, beta, y as u64, incy) }
    fn cublasZher_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const f64, x: *const Cx<f64>, incx: c_int, a: *mut Cx<f64>, lda: c_int) { check(h)?; let al = rscalar(h, alpha)?; cher::<f64>(h, true, uplo, n, al, x as u64, incx, None, a as u64, lda) }
    fn cublasZher2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: c_int, y: *const Cx<f64>, incy: c_int, a: *mut Cx<f64>, lda: c_int) { check(h)?; let al = scalar(h, alpha)?; cher::<f64>(h, true, uplo, n, al, x as u64, incx, Some((y as u64, incy)), a as u64, lda) }
    fn cublasZsyr_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: c_int, a: *mut Cx<f64>, lda: c_int) { check(h)?; let al = scalar(h, alpha)?; cher::<f64>(h, false, uplo, n, al, x as u64, incx, None, a as u64, lda) }
    fn cublasZsyr2_v2(h: cublasHandle_t, uplo: c_int, n: c_int, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: c_int, y: *const Cx<f64>, incy: c_int, a: *mut Cx<f64>, lda: c_int) { check(h)?; let al = scalar(h, alpha)?; cher::<f64>(h, false, uplo, n, al, x as u64, incx, Some((y as u64, incy)), a as u64, lda) }
    fn cublasZtrmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const Cx<f64>, lda: c_int, x: *mut Cx<f64>, incx: c_int) { ctrmv::<f64>(h, G_FULL, uplo, t, diag, n, 0, a as u64, lda, x as u64, incx) }
    fn cublasZtbmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, k: c_int, a: *const Cx<f64>, lda: c_int, x: *mut Cx<f64>, incx: c_int) { ctrmv::<f64>(h, G_BAND, uplo, t, diag, n, k, a as u64, lda, x as u64, incx) }
    fn cublasZtpmv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const Cx<f64>, x: *mut Cx<f64>, incx: c_int) { ctrmv::<f64>(h, G_PACKED, uplo, t, diag, n, 0, a as u64, 0, x as u64, incx) }
    fn cublasZtrsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const Cx<f64>, lda: c_int, x: *mut Cx<f64>, incx: c_int) { ctrsv::<f64>(h, G_FULL, uplo, t, diag, n, 0, a as u64, lda, x as u64, incx) }
    fn cublasZtbsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, k: c_int, a: *const Cx<f64>, lda: c_int, x: *mut Cx<f64>, incx: c_int) { ctrsv::<f64>(h, G_BAND, uplo, t, diag, n, k, a as u64, lda, x as u64, incx) }
    fn cublasZtpsv_v2(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: c_int, a: *const Cx<f64>, x: *mut Cx<f64>, incx: c_int) { ctrsv::<f64>(h, G_PACKED, uplo, t, diag, n, 0, a as u64, 0, x as u64, incx) }
    fn cublasZgbmv_v2(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, kl: c_int, ku: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, x: *const Cx<f64>, incx: c_int, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: c_int) { cgbmv::<f64>(h, t, m, n, kl, ku, alpha, a as u64, lda, x as u64, incx, beta, y as u64, incy) }
    fn cublasZgemvStridedBatched(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, sa: i64, x: *const Cx<f64>, incx: c_int, sx: i64, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: c_int, sy: i64, batch: c_int) { cgemv_batch::<f64>(h, t, m, n, alpha, a as u64, lda, sa, x as u64, incx, sx, beta, y as u64, incy, sy, batch, false) }
    fn cublasZgemvBatched(h: cublasHandle_t, t: c_int, m: c_int, n: c_int, alpha: *const Cx<f64>, a: *const *const Cx<f64>, lda: c_int, x: *const *const Cx<f64>, incx: c_int, beta: *const Cx<f64>, y: *const *mut Cx<f64>, incy: c_int, batch: c_int) { cgemv_batch::<f64>(h, t, m, n, alpha, a as u64, lda, 0, x as u64, incx, 0, beta, y as u64, incy, 0, batch, true) }
    fn cublasZhemm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, m: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *const Cx<f64>, ldb: c_int, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: c_int) { chemm::<f64>(h, true, side, uplo, m, n, alpha, a as u64, lda, b as u64, ldb, beta, c as u64, ldc) }
    fn cublasZsymm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, m: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *const Cx<f64>, ldb: c_int, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: c_int) { chemm::<f64>(h, false, side, uplo, m, n, alpha, a as u64, lda, b as u64, ldb, beta, c as u64, ldc) }
    fn cublasZherk_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f64, a: *const Cx<f64>, lda: c_int, beta: *const f64, c: *mut Cx<f64>, ldc: c_int) { check(h)?; let (al, be) = (rscalar(h, alpha)?, rscalar(h, beta)?); cherk::<f64>(h, true, uplo, t, n, k, al, a as u64, lda, a as u64, lda, be, c as u64, ldc, false) }
    fn cublasZsyrk_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?); cherk::<f64>(h, false, uplo, t, n, k, al, a as u64, lda, a as u64, lda, be, c as u64, ldc, false) }
    fn cublasZher2k_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *const Cx<f64>, ldb: c_int, beta: *const f64, c: *mut Cx<f64>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, rscalar(h, beta)?); cherk::<f64>(h, true, uplo, t, n, k, al, a as u64, lda, b as u64, ldb, be, c as u64, ldc, true) }
    fn cublasZsyr2k_v2(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *const Cx<f64>, ldb: c_int, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?); cherk::<f64>(h, false, uplo, t, n, k, al, a as u64, lda, b as u64, ldb, be, c as u64, ldc, true) }
    fn cublasZherkx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *const Cx<f64>, ldb: c_int, beta: *const f64, c: *mut Cx<f64>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, rscalar(h, beta)?); cherk::<f64>(h, true, uplo, t, n, k, al, a as u64, lda, b as u64, ldb, be, c as u64, ldc, false) }
    fn cublasZsyrkx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *const Cx<f64>, ldb: c_int, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: c_int) { check(h)?; let (al, be) = (scalar(h, alpha)?, scalar(h, beta)?); cherk::<f64>(h, false, uplo, t, n, k, al, a as u64, lda, b as u64, ldb, be, c as u64, ldc, false) }
    fn cublasZtrmm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *const Cx<f64>, ldb: c_int, c: *mut Cx<f64>, ldc: c_int) { ctrmm::<f64>(h, side, uplo, t, diag, m, n, alpha, a as u64, lda, b as u64, ldb, c as u64, ldc) }
    fn cublasZtrsm_v2(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *mut Cx<f64>, ldb: c_int) { ctrsm::<f64>(h, side, uplo, t, diag, m, n, alpha, a as u64, lda, b as u64, ldb) }
    fn cublasZtrsmBatched(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: c_int, n: c_int, alpha: *const Cx<f64>, a: *const *const Cx<f64>, lda: c_int, b: *const *mut Cx<f64>, ldb: c_int, batch: c_int) { if batch < 0 { return Err(CUBLAS_STATUS_INVALID_VALUE); } for i in 0..batch { ctrsm::<f64>(h, side, uplo, t, diag, m, n, alpha, ptrs(a as _, i)?, lda, ptrs(b as _, i)?, ldb)?; } Ok(()) }
    fn cublasZgeam(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, beta: *const Cx<f64>, b: *const Cx<f64>, ldb: c_int, c: *mut Cx<f64>, ldc: c_int) { cgeam::<f64>(h, ta, tb, m, n, alpha, a as u64, lda, beta, b as u64, ldb, c as u64, ldc) }
    fn cublasZdgmm(h: cublasHandle_t, side: c_int, m: c_int, n: c_int, a: *const Cx<f64>, lda: c_int, x: *const Cx<f64>, incx: c_int, c: *mut Cx<f64>, ldc: c_int) { cdgmm::<f64>(h, side, m, n, a as u64, lda, x as u64, incx, c as u64, ldc) }
    fn cublasIzamax_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f64>, incx: c_int, r: *mut c_int) { camax::<f64>(h, n, x as u64, incx, r, false) }
    fn cublasIzamin_v2(h: cublasHandle_t, n: c_int, x: *const Cx<f64>, incx: c_int, r: *mut c_int) { camax::<f64>(h, n, x as u64, incx, r, true) }
    fn cublasZgemm3m(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, b: *const Cx<f64>, ldb: c_int, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: c_int) { cgemm(h, ta, tb, m, n, k, alpha, a as u64, lda, 0, b as u64, ldb, 0, beta, c as u64, ldc, 0, 1) }
    fn cublasZgemmStridedBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: c_int, sa: i64, b: *const Cx<f64>, ldb: c_int, sb: i64, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: c_int, sc: i64, batch: c_int) { cgemm(h, ta, tb, m, n, k, alpha, a as u64, lda, sa, b as u64, ldb, sb, beta, c as u64, ldc, sc, batch) }
    fn cublasZgemmBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f64>, a: *const *const Cx<f64>, lda: c_int, b: *const *const Cx<f64>, ldb: c_int, beta: *const Cx<f64>, c: *const *mut Cx<f64>, ldc: c_int, batch: c_int) { if batch < 0 { return Err(CUBLAS_STATUS_INVALID_VALUE); } if batch > 1 && std::env::var("ZLUDA_BLAS_UNIFORM").as_deref() != Ok("0") { if let (Some((ap, sa)), Some((bp, sb)), Some((cp_, sc))) = (uniform(a as _, batch, 16, 0)?, uniform(b as _, batch, 16, 0)?, uniform(c as _, batch, 16, (ldc as i64 * n as i64).max(1))?) { return cgemm(h, ta, tb, m, n, k, alpha, ap, lda, sa, bp, ldb, sb, beta, cp_, ldc, sc, batch); } } for i in 0..batch { cgemm(h, ta, tb, m, n, k, alpha, ptrs(a as _, i)?, lda, 0, ptrs(b as _, i)?, ldb, 0, beta, ptrs(c as _, i)?, ldc, 0, 1)?; } Ok(()) }
}

/// A dimension of a _64 entry point (beyond int32: not supported)
fn n32(v: i64) -> Result<c_int, cublasStatus_t> {
    c_int::try_from(v).map_err(|_| fail(format!("dimension {v} beyond 2^31"), CUBLAS_STATUS_NOT_SUPPORTED))
}

fn ok(st: cublasStatus_t) -> R {
    if st == CUBLAS_STATUS_SUCCESS { Ok(()) } else { Err(st) }
}

// the _64 entry points: the int32 routines for dimensions that fit (larger ones are not supported)
entry! {
    fn cublasSetVectorAsync_64(n: i64, elem: c_int, x: *const c_void, incx: i64, y: *mut c_void, incy: i64, _s: *mut c_void) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSetVectorAsync(n, elem, x, incx, y, incy, _s)) }
    fn cublasGetVectorAsync_64(n: i64, elem: c_int, x: *const c_void, incx: i64, y: *mut c_void, incy: i64, _s: *mut c_void) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasGetVectorAsync(n, elem, x, incx, y, incy, _s)) }
    fn cublasSetMatrixAsync_64(rows: i64, cols: i64, elem: c_int, a: *const c_void, lda: i64, b: *mut c_void, ldb: i64, _s: *mut c_void) { let rows = n32(rows)?; let cols = n32(cols)?; let lda = n32(lda)?; let ldb = n32(ldb)?; ok(cublasSetMatrixAsync(rows, cols, elem, a, lda, b, ldb, _s)) }
    fn cublasGetMatrixAsync_64(rows: i64, cols: i64, elem: c_int, a: *const c_void, lda: i64, b: *mut c_void, ldb: i64, _s: *mut c_void) { let rows = n32(rows)?; let cols = n32(cols)?; let lda = n32(lda)?; let ldb = n32(ldb)?; ok(cublasGetMatrixAsync(rows, cols, elem, a, lda, b, ldb, _s)) }
    fn cublasSetVector_64(n: i64, elem: c_int, x: *const c_void, incx: i64, y: *mut c_void, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSetVector(n, elem, x, incx, y, incy)) }
    fn cublasGetVector_64(n: i64, elem: c_int, x: *const c_void, incx: i64, y: *mut c_void, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasGetVector(n, elem, x, incx, y, incy)) }
    fn cublasSetMatrix_64(rows: i64, cols: i64, elem: c_int, a: *const c_void, lda: i64, b: *mut c_void, ldb: i64) { let rows = n32(rows)?; let cols = n32(cols)?; let lda = n32(lda)?; let ldb = n32(ldb)?; ok(cublasSetMatrix(rows, cols, elem, a, lda, b, ldb)) }
    fn cublasGetMatrix_64(rows: i64, cols: i64, elem: c_int, a: *const c_void, lda: i64, b: *mut c_void, ldb: i64) { let rows = n32(rows)?; let cols = n32(cols)?; let lda = n32(lda)?; let ldb = n32(ldb)?; ok(cublasGetMatrix(rows, cols, elem, a, lda, b, ldb)) }
    fn cublasSaxpy_v2_64(h: cublasHandle_t, n: i64, alpha: *const f32, x: *const f32, incx: i64, y: *mut f32, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSaxpy_v2(h, n, alpha, x, incx, y, incy)) }
    fn cublasDaxpy_v2_64(h: cublasHandle_t, n: i64, alpha: *const f64, x: *const f64, incx: i64, y: *mut f64, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDaxpy_v2(h, n, alpha, x, incx, y, incy)) }
    fn cublasSscal_v2_64(h: cublasHandle_t, n: i64, alpha: *const f32, x: *mut f32, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasSscal_v2(h, n, alpha, x, incx)) }
    fn cublasDscal_v2_64(h: cublasHandle_t, n: i64, alpha: *const f64, x: *mut f64, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasDscal_v2(h, n, alpha, x, incx)) }
    fn cublasScopy_v2_64(h: cublasHandle_t, n: i64, x: *const f32, incx: i64, y: *mut f32, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasScopy_v2(h, n, x, incx, y, incy)) }
    fn cublasDcopy_v2_64(h: cublasHandle_t, n: i64, x: *const f64, incx: i64, y: *mut f64, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDcopy_v2(h, n, x, incx, y, incy)) }
    fn cublasSswap_v2_64(h: cublasHandle_t, n: i64, x: *mut f32, incx: i64, y: *mut f32, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSswap_v2(h, n, x, incx, y, incy)) }
    fn cublasDswap_v2_64(h: cublasHandle_t, n: i64, x: *mut f64, incx: i64, y: *mut f64, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDswap_v2(h, n, x, incx, y, incy)) }
    fn cublasSdot_v2_64(h: cublasHandle_t, n: i64, x: *const f32, incx: i64, y: *const f32, incy: i64, r: *mut f32) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSdot_v2(h, n, x, incx, y, incy, r)) }
    fn cublasDdot_v2_64(h: cublasHandle_t, n: i64, x: *const f64, incx: i64, y: *const f64, incy: i64, r: *mut f64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDdot_v2(h, n, x, incx, y, incy, r)) }
    fn cublasSnrm2_v2_64(h: cublasHandle_t, n: i64, x: *const f32, incx: i64, r: *mut f32) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasSnrm2_v2(h, n, x, incx, r)) }
    fn cublasDnrm2_v2_64(h: cublasHandle_t, n: i64, x: *const f64, incx: i64, r: *mut f64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasDnrm2_v2(h, n, x, incx, r)) }
    fn cublasSasum_v2_64(h: cublasHandle_t, n: i64, x: *const f32, incx: i64, r: *mut f32) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasSasum_v2(h, n, x, incx, r)) }
    fn cublasDasum_v2_64(h: cublasHandle_t, n: i64, x: *const f64, incx: i64, r: *mut f64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasDasum_v2(h, n, x, incx, r)) }
    fn cublasIsamax_v2_64(h: cublasHandle_t, n: i64, x: *const f32, incx: i64, r: *mut i64) { let n = n32(n)?; let incx = n32(incx)?; check(h)?; let mode = (*h).pointer_mode; let mut r32: c_int = 0; (*h).pointer_mode = 0; let st = cublasIsamax_v2(h, n, x, incx, &mut r32 as *mut c_int); (*h).pointer_mode = mode; ok(st)?; result(h, r, r32 as i64) }
    fn cublasIdamax_v2_64(h: cublasHandle_t, n: i64, x: *const f64, incx: i64, r: *mut i64) { let n = n32(n)?; let incx = n32(incx)?; check(h)?; let mode = (*h).pointer_mode; let mut r32: c_int = 0; (*h).pointer_mode = 0; let st = cublasIdamax_v2(h, n, x, incx, &mut r32 as *mut c_int); (*h).pointer_mode = mode; ok(st)?; result(h, r, r32 as i64) }
    fn cublasIsamin_v2_64(h: cublasHandle_t, n: i64, x: *const f32, incx: i64, r: *mut i64) { let n = n32(n)?; let incx = n32(incx)?; check(h)?; let mode = (*h).pointer_mode; let mut r32: c_int = 0; (*h).pointer_mode = 0; let st = cublasIsamin_v2(h, n, x, incx, &mut r32 as *mut c_int); (*h).pointer_mode = mode; ok(st)?; result(h, r, r32 as i64) }
    fn cublasIdamin_v2_64(h: cublasHandle_t, n: i64, x: *const f64, incx: i64, r: *mut i64) { let n = n32(n)?; let incx = n32(incx)?; check(h)?; let mode = (*h).pointer_mode; let mut r32: c_int = 0; (*h).pointer_mode = 0; let st = cublasIdamin_v2(h, n, x, incx, &mut r32 as *mut c_int); (*h).pointer_mode = mode; ok(st)?; result(h, r, r32 as i64) }
    fn cublasSgemv_v2_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const f32, a: *const f32, lda: i64, x: *const f32, incx: i64, beta: *const f32, y: *mut f32, incy: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSgemv_v2(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasDgemv_v2_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const f64, a: *const f64, lda: i64, x: *const f64, incx: i64, beta: *const f64, y: *mut f64, incy: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDgemv_v2(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasSgemm_v2_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const f32, a: *const f32, lda: i64, b: *const f32, ldb: i64, beta: *const f32, c: *mut f32, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasSgemm_v2(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasDgemm_v2_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const f64, a: *const f64, lda: i64, b: *const f64, ldb: i64, beta: *const f64, c: *mut f64, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasDgemm_v2(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasSgemmStridedBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const f32, a: *const f32, lda: i64, sa: i64, b: *const f32, ldb: i64, sb: i64, beta: *const f32, c: *mut f32, ldc: i64, sc: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasSgemmStridedBatched(h, ta, tb, m, n, k, alpha, a, lda, sa, b, ldb, sb, beta, c, ldc, sc, batch)) }
    fn cublasDgemmStridedBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const f64, a: *const f64, lda: i64, sa: i64, b: *const f64, ldb: i64, sb: i64, beta: *const f64, c: *mut f64, ldc: i64, sc: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasDgemmStridedBatched(h, ta, tb, m, n, k, alpha, a, lda, sa, b, ldb, sb, beta, c, ldc, sc, batch)) }
    fn cublasSgemmBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const f32, a: *const *const f32, lda: i64, b: *const *const f32, ldb: i64, beta: *const f32, c: *const *mut f32, ldc: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasSgemmBatched(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc, batch)) }
    fn cublasDgemmBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const f64, a: *const *const f64, lda: i64, b: *const *const f64, ldb: i64, beta: *const f64, c: *const *mut f64, ldc: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasDgemmBatched(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc, batch)) }
    fn cublasHgemm_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const u16, a: *const u16, lda: i64, b: *const u16, ldb: i64, beta: *const u16, c: *mut u16, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasHgemm(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasHgemmStridedBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const u16, a: *const u16, lda: i64, sa: i64, b: *const u16, ldb: i64, sb: i64, beta: *const u16, c: *mut u16, ldc: i64, sc: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasHgemmStridedBatched(h, ta, tb, m, n, k, alpha, a, lda, sa, b, ldb, sb, beta, c, ldc, sc, batch)) }
    fn cublasGemmEx_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const c_void, a: *const c_void, at: c_int, lda: i64, b: *const c_void, bt: c_int, ldb: i64, beta: *const c_void, c: *mut c_void, ct: c_int, ldc: i64, compute: c_int, _algo: c_int) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasGemmEx(h, ta, tb, m, n, k, alpha, a, at, lda, b, bt, ldb, beta, c, ct, ldc, compute, _algo)) }
    fn cublasGemmStridedBatchedEx_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const c_void, a: *const c_void, at: c_int, lda: i64, sa: i64, b: *const c_void, bt: c_int, ldb: i64, sb: i64, beta: *const c_void, c: *mut c_void, ct: c_int, ldc: i64, sc: i64, batch: i64, compute: c_int, _algo: c_int) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasGemmStridedBatchedEx(h, ta, tb, m, n, k, alpha, a, at, lda, sa, b, bt, ldb, sb, beta, c, ct, ldc, sc, batch, compute, _algo)) }
    fn cublasGemmBatchedEx_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const c_void, a: *const *const c_void, at: c_int, lda: i64, b: *const *const c_void, bt: c_int, ldb: i64, beta: *const c_void, c: *const *mut c_void, ct: c_int, ldc: i64, batch: i64, compute: c_int, _algo: c_int) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasGemmBatchedEx(h, ta, tb, m, n, k, alpha, a, at, lda, b, bt, ldb, beta, c, ct, ldc, batch, compute, _algo)) }
    fn cublasSrot_v2_64(h: cublasHandle_t, n: i64, x: *mut f32, incx: i64, y: *mut f32, incy: i64, c: *const f32, s: *const f32) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSrot_v2(h, n, x, incx, y, incy, c, s)) }
    fn cublasSrotm_v2_64(h: cublasHandle_t, n: i64, x: *mut f32, incx: i64, y: *mut f32, incy: i64, param: *const f32) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSrotm_v2(h, n, x, incx, y, incy, param)) }
    fn cublasSger_v2_64(h: cublasHandle_t, m: i64, n: i64, alpha: *const f32, x: *const f32, incx: i64, y: *const f32, incy: i64, a: *mut f32, lda: i64) { let m = n32(m)?; let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasSger_v2(h, m, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasSsyr_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f32, x: *const f32, incx: i64, a: *mut f32, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let lda = n32(lda)?; ok(cublasSsyr_v2(h, uplo, n, alpha, x, incx, a, lda)) }
    fn cublasSsyr2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f32, x: *const f32, incx: i64, y: *const f32, incy: i64, a: *mut f32, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasSsyr2_v2(h, uplo, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasSgemvStridedBatched_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const f32, a: *const f32, lda: i64, sa: i64, x: *const f32, incx: i64, sx: i64, beta: *const f32, y: *mut f32, incy: i64, sy: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; let batch = n32(batch)?; ok(cublasSgemvStridedBatched(h, t, m, n, alpha, a, lda, sa, x, incx, sx, beta, y, incy, sy, batch)) }
    fn cublasSgemvBatched_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const f32, a: *const *const f32, lda: i64, x: *const *const f32, incx: i64, beta: *const f32, y: *const *mut f32, incy: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; let batch = n32(batch)?; ok(cublasSgemvBatched(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy, batch)) }
    fn cublasSsymv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f32, a: *const f32, lda: i64, x: *const f32, incx: i64, beta: *const f32, y: *mut f32, incy: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSsymv_v2(h, uplo, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasSsbmv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, k: i64, alpha: *const f32, a: *const f32, lda: i64, x: *const f32, incx: i64, beta: *const f32, y: *mut f32, incy: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSsbmv_v2(h, uplo, n, k, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasSspmv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f32, ap: *const f32, x: *const f32, incx: i64, beta: *const f32, y: *mut f32, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSspmv_v2(h, uplo, n, alpha, ap, x, incx, beta, y, incy)) }
    fn cublasSgbmv_v2_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, kl: i64, ku: i64, alpha: *const f32, a: *const f32, lda: i64, x: *const f32, incx: i64, beta: *const f32, y: *mut f32, incy: i64) { let m = n32(m)?; let n = n32(n)?; let kl = n32(kl)?; let ku = n32(ku)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSgbmv_v2(h, t, m, n, kl, ku, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasStrmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const f32, lda: i64, x: *mut f32, incx: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasStrmv_v2(h, uplo, t, diag, n, a, lda, x, incx)) }
    fn cublasStbmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, k: i64, a: *const f32, lda: i64, x: *mut f32, incx: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasStbmv_v2(h, uplo, t, diag, n, k, a, lda, x, incx)) }
    fn cublasStpmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, ap: *const f32, x: *mut f32, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasStpmv_v2(h, uplo, t, diag, n, ap, x, incx)) }
    fn cublasStrsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const f32, lda: i64, x: *mut f32, incx: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasStrsv_v2(h, uplo, t, diag, n, a, lda, x, incx)) }
    fn cublasStbsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, k: i64, a: *const f32, lda: i64, x: *mut f32, incx: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasStbsv_v2(h, uplo, t, diag, n, k, a, lda, x, incx)) }
    fn cublasStpsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, ap: *const f32, x: *mut f32, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasStpsv_v2(h, uplo, t, diag, n, ap, x, incx)) }
    fn cublasSsymm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, m: i64, n: i64, alpha: *const f32, a: *const f32, lda: i64, b: *const f32, ldb: i64, beta: *const f32, c: *mut f32, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasSsymm_v2(h, side, uplo, m, n, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasSsyrk_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f32, a: *const f32, lda: i64, beta: *const f32, c: *mut f32, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldc = n32(ldc)?; ok(cublasSsyrk_v2(h, uplo, t, n, k, alpha, a, lda, beta, c, ldc)) }
    fn cublasSsyr2k_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f32, a: *const f32, lda: i64, b: *const f32, ldb: i64, beta: *const f32, c: *mut f32, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasSsyr2k_v2(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasSsyrkx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f32, a: *const f32, lda: i64, b: *const f32, ldb: i64, beta: *const f32, c: *mut f32, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasSsyrkx(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasStrmm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const f32, a: *const f32, lda: i64, b: *const f32, ldb: i64, c: *mut f32, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasStrmm_v2(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, c, ldc)) }
    fn cublasStrsm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const f32, a: *const f32, lda: i64, b: *mut f32, ldb: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; ok(cublasStrsm_v2(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb)) }
    fn cublasStrsmBatched_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const f32, a: *const *const f32, lda: i64, b: *const *mut f32, ldb: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let batch = n32(batch)?; ok(cublasStrsmBatched(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, batch)) }
    fn cublasSgeam_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, alpha: *const f32, a: *const f32, lda: i64, beta: *const f32, b: *const f32, ldb: i64, c: *mut f32, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasSgeam(h, ta, tb, m, n, alpha, a, lda, beta, b, ldb, c, ldc)) }
    fn cublasSdgmm_64(h: cublasHandle_t, side: c_int, m: i64, n: i64, a: *const f32, lda: i64, x: *const f32, incx: i64, c: *mut f32, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let ldc = n32(ldc)?; ok(cublasSdgmm(h, side, m, n, a, lda, x, incx, c, ldc)) }
    fn cublasDrot_v2_64(h: cublasHandle_t, n: i64, x: *mut f64, incx: i64, y: *mut f64, incy: i64, c: *const f64, s: *const f64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDrot_v2(h, n, x, incx, y, incy, c, s)) }
    fn cublasDrotm_v2_64(h: cublasHandle_t, n: i64, x: *mut f64, incx: i64, y: *mut f64, incy: i64, param: *const f64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDrotm_v2(h, n, x, incx, y, incy, param)) }
    fn cublasDger_v2_64(h: cublasHandle_t, m: i64, n: i64, alpha: *const f64, x: *const f64, incx: i64, y: *const f64, incy: i64, a: *mut f64, lda: i64) { let m = n32(m)?; let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasDger_v2(h, m, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasDsyr_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f64, x: *const f64, incx: i64, a: *mut f64, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let lda = n32(lda)?; ok(cublasDsyr_v2(h, uplo, n, alpha, x, incx, a, lda)) }
    fn cublasDsyr2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f64, x: *const f64, incx: i64, y: *const f64, incy: i64, a: *mut f64, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasDsyr2_v2(h, uplo, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasDgemvStridedBatched_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const f64, a: *const f64, lda: i64, sa: i64, x: *const f64, incx: i64, sx: i64, beta: *const f64, y: *mut f64, incy: i64, sy: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; let batch = n32(batch)?; ok(cublasDgemvStridedBatched(h, t, m, n, alpha, a, lda, sa, x, incx, sx, beta, y, incy, sy, batch)) }
    fn cublasDgemvBatched_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const f64, a: *const *const f64, lda: i64, x: *const *const f64, incx: i64, beta: *const f64, y: *const *mut f64, incy: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; let batch = n32(batch)?; ok(cublasDgemvBatched(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy, batch)) }
    fn cublasDsymv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f64, a: *const f64, lda: i64, x: *const f64, incx: i64, beta: *const f64, y: *mut f64, incy: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDsymv_v2(h, uplo, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasDsbmv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, k: i64, alpha: *const f64, a: *const f64, lda: i64, x: *const f64, incx: i64, beta: *const f64, y: *mut f64, incy: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDsbmv_v2(h, uplo, n, k, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasDspmv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f64, ap: *const f64, x: *const f64, incx: i64, beta: *const f64, y: *mut f64, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDspmv_v2(h, uplo, n, alpha, ap, x, incx, beta, y, incy)) }
    fn cublasDgbmv_v2_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, kl: i64, ku: i64, alpha: *const f64, a: *const f64, lda: i64, x: *const f64, incx: i64, beta: *const f64, y: *mut f64, incy: i64) { let m = n32(m)?; let n = n32(n)?; let kl = n32(kl)?; let ku = n32(ku)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDgbmv_v2(h, t, m, n, kl, ku, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasDtrmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const f64, lda: i64, x: *mut f64, incx: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasDtrmv_v2(h, uplo, t, diag, n, a, lda, x, incx)) }
    fn cublasDtbmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, k: i64, a: *const f64, lda: i64, x: *mut f64, incx: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasDtbmv_v2(h, uplo, t, diag, n, k, a, lda, x, incx)) }
    fn cublasDtpmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, ap: *const f64, x: *mut f64, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasDtpmv_v2(h, uplo, t, diag, n, ap, x, incx)) }
    fn cublasDtrsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const f64, lda: i64, x: *mut f64, incx: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasDtrsv_v2(h, uplo, t, diag, n, a, lda, x, incx)) }
    fn cublasDtbsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, k: i64, a: *const f64, lda: i64, x: *mut f64, incx: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasDtbsv_v2(h, uplo, t, diag, n, k, a, lda, x, incx)) }
    fn cublasDtpsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, ap: *const f64, x: *mut f64, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasDtpsv_v2(h, uplo, t, diag, n, ap, x, incx)) }
    fn cublasDsymm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, m: i64, n: i64, alpha: *const f64, a: *const f64, lda: i64, b: *const f64, ldb: i64, beta: *const f64, c: *mut f64, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasDsymm_v2(h, side, uplo, m, n, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasDsyrk_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f64, a: *const f64, lda: i64, beta: *const f64, c: *mut f64, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldc = n32(ldc)?; ok(cublasDsyrk_v2(h, uplo, t, n, k, alpha, a, lda, beta, c, ldc)) }
    fn cublasDsyr2k_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f64, a: *const f64, lda: i64, b: *const f64, ldb: i64, beta: *const f64, c: *mut f64, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasDsyr2k_v2(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasDsyrkx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f64, a: *const f64, lda: i64, b: *const f64, ldb: i64, beta: *const f64, c: *mut f64, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasDsyrkx(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasDtrmm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const f64, a: *const f64, lda: i64, b: *const f64, ldb: i64, c: *mut f64, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasDtrmm_v2(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, c, ldc)) }
    fn cublasDtrsm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const f64, a: *const f64, lda: i64, b: *mut f64, ldb: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; ok(cublasDtrsm_v2(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb)) }
    fn cublasDtrsmBatched_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const f64, a: *const *const f64, lda: i64, b: *const *mut f64, ldb: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let batch = n32(batch)?; ok(cublasDtrsmBatched(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, batch)) }
    fn cublasDgeam_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, alpha: *const f64, a: *const f64, lda: i64, beta: *const f64, b: *const f64, ldb: i64, c: *mut f64, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasDgeam(h, ta, tb, m, n, alpha, a, lda, beta, b, ldb, c, ldc)) }
    fn cublasDdgmm_64(h: cublasHandle_t, side: c_int, m: i64, n: i64, a: *const f64, lda: i64, x: *const f64, incx: i64, c: *mut f64, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let ldc = n32(ldc)?; ok(cublasDdgmm(h, side, m, n, a, lda, x, incx, c, ldc)) }
    fn cublasCaxpy_v2_64(h: cublasHandle_t, n: i64, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: i64, y: *mut Cx<f32>, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCaxpy_v2(h, n, alpha, x, incx, y, incy)) }
    fn cublasCscal_v2_64(h: cublasHandle_t, n: i64, alpha: *const Cx<f32>, x: *mut Cx<f32>, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasCscal_v2(h, n, alpha, x, incx)) }
    fn cublasCsscal_v2_64(h: cublasHandle_t, n: i64, alpha: *const f32, x: *mut Cx<f32>, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasCsscal_v2(h, n, alpha, x, incx)) }
    fn cublasCcopy_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f32>, incx: i64, y: *mut Cx<f32>, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCcopy_v2(h, n, x, incx, y, incy)) }
    fn cublasCswap_v2_64(h: cublasHandle_t, n: i64, x: *mut Cx<f32>, incx: i64, y: *mut Cx<f32>, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCswap_v2(h, n, x, incx, y, incy)) }
    fn cublasCdotu_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f32>, incx: i64, y: *const Cx<f32>, incy: i64, r: *mut Cx<f32>) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCdotu_v2(h, n, x, incx, y, incy, r)) }
    fn cublasCdotc_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f32>, incx: i64, y: *const Cx<f32>, incy: i64, r: *mut Cx<f32>) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCdotc_v2(h, n, x, incx, y, incy, r)) }
    fn cublasScnrm2_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f32>, incx: i64, r: *mut f32) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasScnrm2_v2(h, n, x, incx, r)) }
    fn cublasScasum_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f32>, incx: i64, r: *mut f32) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasScasum_v2(h, n, x, incx, r)) }
    fn cublasCsrot_v2_64(h: cublasHandle_t, n: i64, x: *mut Cx<f32>, incx: i64, y: *mut Cx<f32>, incy: i64, c: *const f32, s: *const f32) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCsrot_v2(h, n, x, incx, y, incy, c, s)) }
    fn cublasCgemv_v2_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, x: *const Cx<f32>, incx: i64, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCgemv_v2(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasCgemm_v2_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *const Cx<f32>, ldb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasCgemm_v2(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasCgemm3m_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *const Cx<f32>, ldb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasCgemm3m(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasCgemmStridedBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, sa: i64, b: *const Cx<f32>, ldb: i64, sb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: i64, sc: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasCgemmStridedBatched(h, ta, tb, m, n, k, alpha, a, lda, sa, b, ldb, sb, beta, c, ldc, sc, batch)) }
    fn cublasCgemmBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f32>, a: *const *const Cx<f32>, lda: i64, b: *const *const Cx<f32>, ldb: i64, beta: *const Cx<f32>, c: *const *mut Cx<f32>, ldc: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasCgemmBatched(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc, batch)) }
    fn cublasZaxpy_v2_64(h: cublasHandle_t, n: i64, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: i64, y: *mut Cx<f64>, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZaxpy_v2(h, n, alpha, x, incx, y, incy)) }
    fn cublasZscal_v2_64(h: cublasHandle_t, n: i64, alpha: *const Cx<f64>, x: *mut Cx<f64>, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasZscal_v2(h, n, alpha, x, incx)) }
    fn cublasZdscal_v2_64(h: cublasHandle_t, n: i64, alpha: *const f64, x: *mut Cx<f64>, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasZdscal_v2(h, n, alpha, x, incx)) }
    fn cublasZcopy_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f64>, incx: i64, y: *mut Cx<f64>, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZcopy_v2(h, n, x, incx, y, incy)) }
    fn cublasZswap_v2_64(h: cublasHandle_t, n: i64, x: *mut Cx<f64>, incx: i64, y: *mut Cx<f64>, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZswap_v2(h, n, x, incx, y, incy)) }
    fn cublasZdotu_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f64>, incx: i64, y: *const Cx<f64>, incy: i64, r: *mut Cx<f64>) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZdotu_v2(h, n, x, incx, y, incy, r)) }
    fn cublasZdotc_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f64>, incx: i64, y: *const Cx<f64>, incy: i64, r: *mut Cx<f64>) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZdotc_v2(h, n, x, incx, y, incy, r)) }
    fn cublasDznrm2_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f64>, incx: i64, r: *mut f64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasDznrm2_v2(h, n, x, incx, r)) }
    fn cublasDzasum_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f64>, incx: i64, r: *mut f64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasDzasum_v2(h, n, x, incx, r)) }
    fn cublasZdrot_v2_64(h: cublasHandle_t, n: i64, x: *mut Cx<f64>, incx: i64, y: *mut Cx<f64>, incy: i64, c: *const f64, s: *const f64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZdrot_v2(h, n, x, incx, y, incy, c, s)) }
    fn cublasZgemv_v2_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, x: *const Cx<f64>, incx: i64, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZgemv_v2(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasZgemm_v2_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *const Cx<f64>, ldb: i64, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZgemm_v2(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasSspr_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f32, x: *const f32, incx: i64, ap: *mut f32) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasSspr_v2(h, uplo, n, alpha, x, incx, ap)) }
    fn cublasSspr2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f32, x: *const f32, incx: i64, y: *const f32, incy: i64, ap: *mut f32) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasSspr2_v2(h, uplo, n, alpha, x, incx, y, incy, ap)) }
    fn cublasDspr_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f64, x: *const f64, incx: i64, ap: *mut f64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasDspr_v2(h, uplo, n, alpha, x, incx, ap)) }
    fn cublasDspr2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f64, x: *const f64, incx: i64, y: *const f64, incy: i64, ap: *mut f64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasDspr2_v2(h, uplo, n, alpha, x, incx, y, incy, ap)) }
    fn cublasChpr_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f32, x: *const Cx<f32>, incx: i64, ap: *mut Cx<f32>) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasChpr_v2(h, uplo, n, alpha, x, incx, ap)) }
    fn cublasChpr2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: i64, y: *const Cx<f32>, incy: i64, ap: *mut Cx<f32>) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasChpr2_v2(h, uplo, n, alpha, x, incx, y, incy, ap)) }
    fn cublasCrot_v2_64(h: cublasHandle_t, n: i64, x: *mut Cx<f32>, incx: i64, y: *mut Cx<f32>, incy: i64, c: *const f32, s: *const Cx<f32>) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCrot_v2(h, n, x, incx, y, incy, c, s)) }
    fn cublasZhpr_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f64, x: *const Cx<f64>, incx: i64, ap: *mut Cx<f64>) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasZhpr_v2(h, uplo, n, alpha, x, incx, ap)) }
    fn cublasZhpr2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: i64, y: *const Cx<f64>, incy: i64, ap: *mut Cx<f64>) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZhpr2_v2(h, uplo, n, alpha, x, incx, y, incy, ap)) }
    fn cublasZrot_v2_64(h: cublasHandle_t, n: i64, x: *mut Cx<f64>, incx: i64, y: *mut Cx<f64>, incy: i64, c: *const f64, s: *const Cx<f64>) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZrot_v2(h, n, x, incx, y, incy, c, s)) }
    fn cublasCgeru_v2_64(h: cublasHandle_t, m: i64, n: i64, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: i64, y: *const Cx<f32>, incy: i64, a: *mut Cx<f32>, lda: i64) { let m = n32(m)?; let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasCgeru_v2(h, m, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasCgerc_v2_64(h: cublasHandle_t, m: i64, n: i64, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: i64, y: *const Cx<f32>, incy: i64, a: *mut Cx<f32>, lda: i64) { let m = n32(m)?; let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasCgerc_v2(h, m, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasChemv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, x: *const Cx<f32>, incx: i64, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasChemv_v2(h, uplo, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasCsymv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, x: *const Cx<f32>, incx: i64, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCsymv_v2(h, uplo, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasChbmv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, x: *const Cx<f32>, incx: i64, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasChbmv_v2(h, uplo, n, k, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasChpmv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, x: *const Cx<f32>, incx: i64, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasChpmv_v2(h, uplo, n, alpha, a, x, incx, beta, y, incy)) }
    fn cublasCher_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f32, x: *const Cx<f32>, incx: i64, a: *mut Cx<f32>, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let lda = n32(lda)?; ok(cublasCher_v2(h, uplo, n, alpha, x, incx, a, lda)) }
    fn cublasCher2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: i64, y: *const Cx<f32>, incy: i64, a: *mut Cx<f32>, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasCher2_v2(h, uplo, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasCsyr_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: i64, a: *mut Cx<f32>, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let lda = n32(lda)?; ok(cublasCsyr_v2(h, uplo, n, alpha, x, incx, a, lda)) }
    fn cublasCsyr2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f32>, x: *const Cx<f32>, incx: i64, y: *const Cx<f32>, incy: i64, a: *mut Cx<f32>, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasCsyr2_v2(h, uplo, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasCtrmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const Cx<f32>, lda: i64, x: *mut Cx<f32>, incx: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasCtrmv_v2(h, uplo, t, diag, n, a, lda, x, incx)) }
    fn cublasCtbmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, k: i64, a: *const Cx<f32>, lda: i64, x: *mut Cx<f32>, incx: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasCtbmv_v2(h, uplo, t, diag, n, k, a, lda, x, incx)) }
    fn cublasCtpmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const Cx<f32>, x: *mut Cx<f32>, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasCtpmv_v2(h, uplo, t, diag, n, a, x, incx)) }
    fn cublasCtrsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const Cx<f32>, lda: i64, x: *mut Cx<f32>, incx: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasCtrsv_v2(h, uplo, t, diag, n, a, lda, x, incx)) }
    fn cublasCtbsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, k: i64, a: *const Cx<f32>, lda: i64, x: *mut Cx<f32>, incx: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasCtbsv_v2(h, uplo, t, diag, n, k, a, lda, x, incx)) }
    fn cublasCtpsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const Cx<f32>, x: *mut Cx<f32>, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasCtpsv_v2(h, uplo, t, diag, n, a, x, incx)) }
    fn cublasCgbmv_v2_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, kl: i64, ku: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, x: *const Cx<f32>, incx: i64, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: i64) { let m = n32(m)?; let n = n32(n)?; let kl = n32(kl)?; let ku = n32(ku)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasCgbmv_v2(h, t, m, n, kl, ku, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasCgemvStridedBatched_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, sa: i64, x: *const Cx<f32>, incx: i64, sx: i64, beta: *const Cx<f32>, y: *mut Cx<f32>, incy: i64, sy: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; let batch = n32(batch)?; ok(cublasCgemvStridedBatched(h, t, m, n, alpha, a, lda, sa, x, incx, sx, beta, y, incy, sy, batch)) }
    fn cublasCgemvBatched_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const Cx<f32>, a: *const *const Cx<f32>, lda: i64, x: *const *const Cx<f32>, incx: i64, beta: *const Cx<f32>, y: *const *mut Cx<f32>, incy: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; let batch = n32(batch)?; ok(cublasCgemvBatched(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy, batch)) }
    fn cublasChemm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, m: i64, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *const Cx<f32>, ldb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasChemm_v2(h, side, uplo, m, n, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasCsymm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, m: i64, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *const Cx<f32>, ldb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasCsymm_v2(h, side, uplo, m, n, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasCherk_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f32, a: *const Cx<f32>, lda: i64, beta: *const f32, c: *mut Cx<f32>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldc = n32(ldc)?; ok(cublasCherk_v2(h, uplo, t, n, k, alpha, a, lda, beta, c, ldc)) }
    fn cublasCsyrk_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldc = n32(ldc)?; ok(cublasCsyrk_v2(h, uplo, t, n, k, alpha, a, lda, beta, c, ldc)) }
    fn cublasCher2k_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *const Cx<f32>, ldb: i64, beta: *const f32, c: *mut Cx<f32>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasCher2k_v2(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasCsyr2k_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *const Cx<f32>, ldb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasCsyr2k_v2(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasCherkx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *const Cx<f32>, ldb: i64, beta: *const f32, c: *mut Cx<f32>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasCherkx(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasCsyrkx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *const Cx<f32>, ldb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasCsyrkx(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasCtrmm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *const Cx<f32>, ldb: i64, c: *mut Cx<f32>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasCtrmm_v2(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, c, ldc)) }
    fn cublasCtrsm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, b: *mut Cx<f32>, ldb: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; ok(cublasCtrsm_v2(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb)) }
    fn cublasCtrsmBatched_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const Cx<f32>, a: *const *const Cx<f32>, lda: i64, b: *const *mut Cx<f32>, ldb: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let batch = n32(batch)?; ok(cublasCtrsmBatched(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, batch)) }
    fn cublasCgeam_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: i64, beta: *const Cx<f32>, b: *const Cx<f32>, ldb: i64, c: *mut Cx<f32>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasCgeam(h, ta, tb, m, n, alpha, a, lda, beta, b, ldb, c, ldc)) }
    fn cublasCdgmm_64(h: cublasHandle_t, side: c_int, m: i64, n: i64, a: *const Cx<f32>, lda: i64, x: *const Cx<f32>, incx: i64, c: *mut Cx<f32>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let ldc = n32(ldc)?; ok(cublasCdgmm(h, side, m, n, a, lda, x, incx, c, ldc)) }
    fn cublasIcamax_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f32>, incx: i64, r: *mut i64) { let n = n32(n)?; let incx = n32(incx)?; check(h)?; let mode = (*h).pointer_mode; let mut r32: c_int = 0; (*h).pointer_mode = 0; let st = cublasIcamax_v2(h, n, x, incx, &mut r32 as *mut c_int); (*h).pointer_mode = mode; ok(st)?; result(h, r, r32 as i64) }
    fn cublasIcamin_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f32>, incx: i64, r: *mut i64) { let n = n32(n)?; let incx = n32(incx)?; check(h)?; let mode = (*h).pointer_mode; let mut r32: c_int = 0; (*h).pointer_mode = 0; let st = cublasIcamin_v2(h, n, x, incx, &mut r32 as *mut c_int); (*h).pointer_mode = mode; ok(st)?; result(h, r, r32 as i64) }
    fn cublasZgeru_v2_64(h: cublasHandle_t, m: i64, n: i64, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: i64, y: *const Cx<f64>, incy: i64, a: *mut Cx<f64>, lda: i64) { let m = n32(m)?; let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasZgeru_v2(h, m, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasZgerc_v2_64(h: cublasHandle_t, m: i64, n: i64, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: i64, y: *const Cx<f64>, incy: i64, a: *mut Cx<f64>, lda: i64) { let m = n32(m)?; let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasZgerc_v2(h, m, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasZhemv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, x: *const Cx<f64>, incx: i64, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZhemv_v2(h, uplo, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasZsymv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, x: *const Cx<f64>, incx: i64, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZsymv_v2(h, uplo, n, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasZhbmv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, k: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, x: *const Cx<f64>, incx: i64, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZhbmv_v2(h, uplo, n, k, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasZhpmv_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, x: *const Cx<f64>, incx: i64, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZhpmv_v2(h, uplo, n, alpha, a, x, incx, beta, y, incy)) }
    fn cublasZher_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const f64, x: *const Cx<f64>, incx: i64, a: *mut Cx<f64>, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let lda = n32(lda)?; ok(cublasZher_v2(h, uplo, n, alpha, x, incx, a, lda)) }
    fn cublasZher2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: i64, y: *const Cx<f64>, incy: i64, a: *mut Cx<f64>, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasZher2_v2(h, uplo, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasZsyr_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: i64, a: *mut Cx<f64>, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let lda = n32(lda)?; ok(cublasZsyr_v2(h, uplo, n, alpha, x, incx, a, lda)) }
    fn cublasZsyr2_v2_64(h: cublasHandle_t, uplo: c_int, n: i64, alpha: *const Cx<f64>, x: *const Cx<f64>, incx: i64, y: *const Cx<f64>, incy: i64, a: *mut Cx<f64>, lda: i64) { let n = n32(n)?; let incx = n32(incx)?; let incy = n32(incy)?; let lda = n32(lda)?; ok(cublasZsyr2_v2(h, uplo, n, alpha, x, incx, y, incy, a, lda)) }
    fn cublasZtrmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const Cx<f64>, lda: i64, x: *mut Cx<f64>, incx: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasZtrmv_v2(h, uplo, t, diag, n, a, lda, x, incx)) }
    fn cublasZtbmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, k: i64, a: *const Cx<f64>, lda: i64, x: *mut Cx<f64>, incx: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasZtbmv_v2(h, uplo, t, diag, n, k, a, lda, x, incx)) }
    fn cublasZtpmv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const Cx<f64>, x: *mut Cx<f64>, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasZtpmv_v2(h, uplo, t, diag, n, a, x, incx)) }
    fn cublasZtrsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const Cx<f64>, lda: i64, x: *mut Cx<f64>, incx: i64) { let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasZtrsv_v2(h, uplo, t, diag, n, a, lda, x, incx)) }
    fn cublasZtbsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, k: i64, a: *const Cx<f64>, lda: i64, x: *mut Cx<f64>, incx: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let incx = n32(incx)?; ok(cublasZtbsv_v2(h, uplo, t, diag, n, k, a, lda, x, incx)) }
    fn cublasZtpsv_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, diag: c_int, n: i64, a: *const Cx<f64>, x: *mut Cx<f64>, incx: i64) { let n = n32(n)?; let incx = n32(incx)?; ok(cublasZtpsv_v2(h, uplo, t, diag, n, a, x, incx)) }
    fn cublasZgbmv_v2_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, kl: i64, ku: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, x: *const Cx<f64>, incx: i64, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: i64) { let m = n32(m)?; let n = n32(n)?; let kl = n32(kl)?; let ku = n32(ku)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; ok(cublasZgbmv_v2(h, t, m, n, kl, ku, alpha, a, lda, x, incx, beta, y, incy)) }
    fn cublasZgemvStridedBatched_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, sa: i64, x: *const Cx<f64>, incx: i64, sx: i64, beta: *const Cx<f64>, y: *mut Cx<f64>, incy: i64, sy: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; let batch = n32(batch)?; ok(cublasZgemvStridedBatched(h, t, m, n, alpha, a, lda, sa, x, incx, sx, beta, y, incy, sy, batch)) }
    fn cublasZgemvBatched_64(h: cublasHandle_t, t: c_int, m: i64, n: i64, alpha: *const Cx<f64>, a: *const *const Cx<f64>, lda: i64, x: *const *const Cx<f64>, incx: i64, beta: *const Cx<f64>, y: *const *mut Cx<f64>, incy: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let incy = n32(incy)?; let batch = n32(batch)?; ok(cublasZgemvBatched(h, t, m, n, alpha, a, lda, x, incx, beta, y, incy, batch)) }
    fn cublasZhemm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, m: i64, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *const Cx<f64>, ldb: i64, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZhemm_v2(h, side, uplo, m, n, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasZsymm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, m: i64, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *const Cx<f64>, ldb: i64, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZsymm_v2(h, side, uplo, m, n, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasZherk_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const f64, a: *const Cx<f64>, lda: i64, beta: *const f64, c: *mut Cx<f64>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldc = n32(ldc)?; ok(cublasZherk_v2(h, uplo, t, n, k, alpha, a, lda, beta, c, ldc)) }
    fn cublasZsyrk_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldc = n32(ldc)?; ok(cublasZsyrk_v2(h, uplo, t, n, k, alpha, a, lda, beta, c, ldc)) }
    fn cublasZher2k_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *const Cx<f64>, ldb: i64, beta: *const f64, c: *mut Cx<f64>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZher2k_v2(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasZsyr2k_v2_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *const Cx<f64>, ldb: i64, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZsyr2k_v2(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasZherkx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *const Cx<f64>, ldb: i64, beta: *const f64, c: *mut Cx<f64>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZherkx(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasZsyrkx_64(h: cublasHandle_t, uplo: c_int, t: c_int, n: i64, k: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *const Cx<f64>, ldb: i64, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: i64) { let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZsyrkx(h, uplo, t, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasZtrmm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *const Cx<f64>, ldb: i64, c: *mut Cx<f64>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZtrmm_v2(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, c, ldc)) }
    fn cublasZtrsm_v2_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *mut Cx<f64>, ldb: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; ok(cublasZtrsm_v2(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb)) }
    fn cublasZtrsmBatched_64(h: cublasHandle_t, side: c_int, uplo: c_int, t: c_int, diag: c_int, m: i64, n: i64, alpha: *const Cx<f64>, a: *const *const Cx<f64>, lda: i64, b: *const *mut Cx<f64>, ldb: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let batch = n32(batch)?; ok(cublasZtrsmBatched(h, side, uplo, t, diag, m, n, alpha, a, lda, b, ldb, batch)) }
    fn cublasZgeam_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, beta: *const Cx<f64>, b: *const Cx<f64>, ldb: i64, c: *mut Cx<f64>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZgeam(h, ta, tb, m, n, alpha, a, lda, beta, b, ldb, c, ldc)) }
    fn cublasZdgmm_64(h: cublasHandle_t, side: c_int, m: i64, n: i64, a: *const Cx<f64>, lda: i64, x: *const Cx<f64>, incx: i64, c: *mut Cx<f64>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let lda = n32(lda)?; let incx = n32(incx)?; let ldc = n32(ldc)?; ok(cublasZdgmm(h, side, m, n, a, lda, x, incx, c, ldc)) }
    fn cublasIzamax_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f64>, incx: i64, r: *mut i64) { let n = n32(n)?; let incx = n32(incx)?; check(h)?; let mode = (*h).pointer_mode; let mut r32: c_int = 0; (*h).pointer_mode = 0; let st = cublasIzamax_v2(h, n, x, incx, &mut r32 as *mut c_int); (*h).pointer_mode = mode; ok(st)?; result(h, r, r32 as i64) }
    fn cublasIzamin_v2_64(h: cublasHandle_t, n: i64, x: *const Cx<f64>, incx: i64, r: *mut i64) { let n = n32(n)?; let incx = n32(incx)?; check(h)?; let mode = (*h).pointer_mode; let mut r32: c_int = 0; (*h).pointer_mode = 0; let st = cublasIzamin_v2(h, n, x, incx, &mut r32 as *mut c_int); (*h).pointer_mode = mode; ok(st)?; result(h, r, r32 as i64) }
    fn cublasZgemm3m_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, b: *const Cx<f64>, ldb: i64, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; ok(cublasZgemm3m(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc)) }
    fn cublasZgemmStridedBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f64>, a: *const Cx<f64>, lda: i64, sa: i64, b: *const Cx<f64>, ldb: i64, sb: i64, beta: *const Cx<f64>, c: *mut Cx<f64>, ldc: i64, sc: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasZgemmStridedBatched(h, ta, tb, m, n, k, alpha, a, lda, sa, b, ldb, sb, beta, c, ldc, sc, batch)) }
    fn cublasZgemmBatched_64(h: cublasHandle_t, ta: c_int, tb: c_int, m: i64, n: i64, k: i64, alpha: *const Cx<f64>, a: *const *const Cx<f64>, lda: i64, b: *const *const Cx<f64>, ldb: i64, beta: *const Cx<f64>, c: *const *mut Cx<f64>, ldc: i64, batch: i64) { let m = n32(m)?; let n = n32(n)?; let k = n32(k)?; let lda = n32(lda)?; let ldb = n32(ldb)?; let ldc = n32(ldc)?; let batch = n32(batch)?; ok(cublasZgemmBatched(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc, batch)) }
}

/// rows x cols elements of `elem` bytes, element (i, j) at i * inc + j * ld (in elements) on both sides; the
/// device side (src_dev / dst_dev) through its host mapping
unsafe fn strided_copy(rows: c_int, cols: c_int, elem: c_int, src: *const u8, sinc: i64, sld: i64, src_dev: bool,
                       dst: *mut u8, dinc: i64, dld: i64, dst_dev: bool) -> R {
    if rows < 0 || cols < 0 || elem <= 0 || sinc <= 0 || dinc <= 0 || (cols > 1 && (sld < rows as i64 || dld < rows as i64)) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let e = elem as usize;
    let map = |p: *const u8, dev: bool| -> Result<*mut u8, cublasStatus_t> {
        if !dev {
            return Ok(p as *mut u8);
        }
        agx::host_pointer(p as u64).map(|(h, _)| h).ok_or(CUBLAS_STATUS_MAPPING_ERROR)
    };
    let (s, d) = (map(src, src_dev)?, map(dst, dst_dev)?);
    for j in 0..cols as i64 {
        for i in 0..rows as i64 {
            let so = ((i * sinc + j * sld) as usize) * e;
            let doff = ((i * dinc + j * dld) as usize) * e;
            std::ptr::copy_nonoverlapping(s.add(so), d.add(doff), e);
        }
    }
    Ok(())
}

#[no_mangle]
pub unsafe extern "system" fn cublasGetStatusName(s: cublasStatus_t) -> *const c_char {
    (match s {
        0 => "CUBLAS_STATUS_SUCCESS\0",
        1 => "CUBLAS_STATUS_NOT_INITIALIZED\0",
        3 => "CUBLAS_STATUS_ALLOC_FAILED\0",
        7 => "CUBLAS_STATUS_INVALID_VALUE\0",
        8 => "CUBLAS_STATUS_ARCH_MISMATCH\0",
        11 => "CUBLAS_STATUS_MAPPING_ERROR\0",
        13 => "CUBLAS_STATUS_EXECUTION_FAILED\0",
        14 => "CUBLAS_STATUS_INTERNAL_ERROR\0",
        15 => "CUBLAS_STATUS_NOT_SUPPORTED\0",
        _ => "CUBLAS_STATUS_UNKNOWN\0",
    })
    .as_ptr() as *const c_char
}

#[no_mangle]
pub unsafe extern "system" fn cublasGetCudartVersion() -> usize {
    12040
}

#[no_mangle]
pub unsafe extern "system" fn cublasGetStatusString(s: cublasStatus_t) -> *const c_char {
    cublasGetStatusName(s)
}

/// gemv_n's column groups per block: 32 (f32) / 16 (f64), fewer for short rows when the blocks alone fill the GPU
/// (many small batched GEMVs: 64 x 64 x 1024 169.6 -> 55.4 us; few blocks keep all of them: trsv's 64-column steps)
fn gemv_dy<T: Elem>(rows: i32, cols: i32, batch: i32) -> u32 {
    let full = if T::P == "s" { 32 } else { 16 };
    let blocks = (rows as i64 + 31) / 32 * batch as i64;
    if blocks >= 64 { (cols as u32 / 16).clamp(4, full) } else { full }
}

fn gemv_groups() -> u32 {
    std::env::var("ZLUDA_BLAS_GEMV_GROUPS").ok().and_then(|s| s.parse().ok()).unwrap_or(0)
}

// ------------------------------------------------------------------------------------------------- *Ex entry points

const CUDA_C_32F: c_int = 4;
const CUDA_C_64F: c_int = 5;

/// The one type an *Ex level-1 call runs in: every data type and the execution type alike (f32, f64, complex f32 /
/// f64; a scalar's type may be the real part's for scal / nrm2's result), else not supported
fn ex_type(name: &str, types: &[c_int]) -> Result<c_int, cublasStatus_t> {
    let t = types[0];
    if types.iter().all(|&x| x == t) && matches!(t, CUDA_R_32F | CUDA_R_64F | CUDA_C_32F | CUDA_C_64F) {
        Ok(t)
    } else {
        Err(fail(format!("{name}: types {types:?} (only f32, f64 and complex f32 / f64 throughout)"), CUBLAS_STATUS_NOT_SUPPORTED))
    }
}

/// the real type of a complex one
fn real_of(t: c_int) -> c_int {
    match t {
        CUDA_C_32F => CUDA_R_32F,
        CUDA_C_64F => CUDA_R_64F,
        x => x,
    }
}

entry! {
    fn cublasSgemmEx(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const c_void, at: c_int, lda: c_int, b: *const c_void, bt: c_int, ldb: c_int, beta: *const f32, c: *mut c_void, ct: c_int, ldc: c_int) {
        // f32 computation and scalars: GemmEx with CUBLAS_COMPUTE_32F
        check(h)?;
        let (name, al, be) = gemm_ex_kernel(h, at, bt, ct, 68, alpha as *const c_void, beta as *const c_void)?;
        gemm_launch(&name, ta, tb, m, n, k, al, a as u64, lda, 0, b as u64, ldb, 0, be, c as u64, ldc, 0, 1)
    }
    fn cublasCgemmEx(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const c_void, at: c_int, lda: c_int, b: *const c_void, bt: c_int, ldb: c_int, beta: *const Cx<f32>, c: *mut c_void, ct: c_int, ldc: c_int) {
        if at != CUDA_C_32F || bt != CUDA_C_32F || ct != CUDA_C_32F {
            return Err(fail(format!("cublasCgemmEx: types A {at} B {bt} C {ct} (only complex f32)"), CUBLAS_STATUS_NOT_SUPPORTED));
        }
        ok(cublasCgemm_v2(h, ta, tb, m, n, k, alpha, a as _, lda, b as _, ldb, beta, c as _, ldc))
    }
    fn cublasNrm2Ex(h: cublasHandle_t, n: c_int, x: *const c_void, xt: c_int, incx: c_int, r: *mut c_void, rt: c_int, et: c_int) {
        let t = ex_type("cublasNrm2Ex", &[xt, et])?;
        if rt != real_of(t) {
            return Err(fail(format!("cublasNrm2Ex: result type {rt} for data {t}"), CUBLAS_STATUS_NOT_SUPPORTED));
        }
        ok(match t {
            CUDA_R_32F => cublasSnrm2_v2(h, n, x as _, incx, r as _),
            CUDA_R_64F => cublasDnrm2_v2(h, n, x as _, incx, r as _),
            CUDA_C_32F => cublasScnrm2_v2(h, n, x as _, incx, r as _),
            _ => cublasDznrm2_v2(h, n, x as _, incx, r as _),
        })
    }
    fn cublasDotEx(h: cublasHandle_t, n: c_int, x: *const c_void, xt: c_int, incx: c_int, y: *const c_void, yt: c_int, incy: c_int, r: *mut c_void, rt: c_int, et: c_int) {
        ok(match ex_type("cublasDotEx", &[xt, yt, rt, et])? {
            CUDA_R_32F => cublasSdot_v2(h, n, x as _, incx, y as _, incy, r as _),
            CUDA_R_64F => cublasDdot_v2(h, n, x as _, incx, y as _, incy, r as _),
            CUDA_C_32F => cublasCdotu_v2(h, n, x as _, incx, y as _, incy, r as _),
            _ => cublasZdotu_v2(h, n, x as _, incx, y as _, incy, r as _),
        })
    }
    fn cublasDotcEx(h: cublasHandle_t, n: c_int, x: *const c_void, xt: c_int, incx: c_int, y: *const c_void, yt: c_int, incy: c_int, r: *mut c_void, rt: c_int, et: c_int) {
        ok(match ex_type("cublasDotcEx", &[xt, yt, rt, et])? {
            CUDA_R_32F => cublasSdot_v2(h, n, x as _, incx, y as _, incy, r as _),
            CUDA_R_64F => cublasDdot_v2(h, n, x as _, incx, y as _, incy, r as _),
            CUDA_C_32F => cublasCdotc_v2(h, n, x as _, incx, y as _, incy, r as _),
            _ => cublasZdotc_v2(h, n, x as _, incx, y as _, incy, r as _),
        })
    }
    fn cublasAxpyEx(h: cublasHandle_t, n: c_int, alpha: *const c_void, at: c_int, x: *const c_void, xt: c_int, incx: c_int, y: *mut c_void, yt: c_int, incy: c_int, et: c_int) {
        ok(match ex_type("cublasAxpyEx", &[at, xt, yt, et])? {
            CUDA_R_32F => cublasSaxpy_v2(h, n, alpha as _, x as _, incx, y as _, incy),
            CUDA_R_64F => cublasDaxpy_v2(h, n, alpha as _, x as _, incx, y as _, incy),
            CUDA_C_32F => cublasCaxpy_v2(h, n, alpha as _, x as _, incx, y as _, incy),
            _ => cublasZaxpy_v2(h, n, alpha as _, x as _, incx, y as _, incy),
        })
    }
    fn cublasScalEx(h: cublasHandle_t, n: c_int, alpha: *const c_void, at: c_int, x: *mut c_void, xt: c_int, incx: c_int, et: c_int) {
        let t = ex_type("cublasScalEx", &[xt, et])?;
        ok(match (t, at == t, at == real_of(t)) {
            (CUDA_R_32F, true, _) => cublasSscal_v2(h, n, alpha as _, x as _, incx),
            (CUDA_R_64F, true, _) => cublasDscal_v2(h, n, alpha as _, x as _, incx),
            (CUDA_C_32F, true, _) => cublasCscal_v2(h, n, alpha as _, x as _, incx),
            (CUDA_C_64F, true, _) => cublasZscal_v2(h, n, alpha as _, x as _, incx),
            (CUDA_C_32F, _, true) => cublasCsscal_v2(h, n, alpha as _, x as _, incx),
            (CUDA_C_64F, _, true) => cublasZdscal_v2(h, n, alpha as _, x as _, incx),
            _ => return Err(fail(format!("cublasScalEx: alpha type {at} for data {t}"), CUBLAS_STATUS_NOT_SUPPORTED)),
        })
    }
}

/// bytes of a GemmEx scalar (alpha, beta) for a compute type and C type
fn ex_scalar_bytes(compute: c_int, ct: c_int) -> usize {
    let cx = if matches!(ct, CUDA_C_32F | CUDA_C_64F) { 2 } else { 1 };
    match compute {
        64 | 65 => 2,
        70 | 71 => 8 * cx,
        72 | 73 => 4,
        _ => 4 * cx,
    }
}

/// The grouped-batched gemm: group g's group_size[g] problems take the next entries of the pointer arrays. The
/// per-group arrays (operations, sizes, leading dimensions, alpha and beta) are host memory.
unsafe fn grouped(h: cublasHandle_t, groups: c_int, sizes: *const c_int, mut each: impl FnMut(usize, c_int, u64) -> R)
                  -> R {
    check(h)?;
    if groups < 0 || (groups > 0 && sizes.is_null()) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    // alpha_array / beta_array are host arrays whatever the pointer mode
    let mode = (*h).pointer_mode;
    (*h).pointer_mode = 0;
    let mut off = 0u64;
    let mut out = Ok(());
    for g in 0..groups as usize {
        let n = *sizes.add(g);
        if n < 0 {
            out = Err(CUBLAS_STATUS_INVALID_VALUE);
            break;
        }
        if n > 0 {
            if let Err(e) = each(g, n, off) {
                out = Err(e);
                break;
            }
        }
        off += 8 * n as u64;
    }
    (*h).pointer_mode = mode;
    out
}

entry! {
    fn cublasCopyEx(h: cublasHandle_t, n: c_int, x: *const c_void, xt: c_int, incx: c_int, y: *mut c_void, yt: c_int, incy: c_int) {
        ok(match ex_type("cublasCopyEx", &[xt, yt])? {
            CUDA_R_32F => cublasScopy_v2(h, n, x as _, incx, y as _, incy),
            CUDA_R_64F => cublasDcopy_v2(h, n, x as _, incx, y as _, incy),
            CUDA_C_32F => cublasCcopy_v2(h, n, x as _, incx, y as _, incy),
            _ => cublasZcopy_v2(h, n, x as _, incx, y as _, incy),
        })
    }
    fn cublasSwapEx(h: cublasHandle_t, n: c_int, x: *mut c_void, xt: c_int, incx: c_int, y: *mut c_void, yt: c_int, incy: c_int) {
        ok(match ex_type("cublasSwapEx", &[xt, yt])? {
            CUDA_R_32F => cublasSswap_v2(h, n, x as _, incx, y as _, incy),
            CUDA_R_64F => cublasDswap_v2(h, n, x as _, incx, y as _, incy),
            CUDA_C_32F => cublasCswap_v2(h, n, x as _, incx, y as _, incy),
            _ => cublasZswap_v2(h, n, x as _, incx, y as _, incy),
        })
    }
    fn cublasIamaxEx(h: cublasHandle_t, n: c_int, x: *const c_void, xt: c_int, incx: c_int, r: *mut c_int) {
        ok(match ex_type("cublasIamaxEx", &[xt])? {
            CUDA_R_32F => cublasIsamax_v2(h, n, x as _, incx, r),
            CUDA_R_64F => cublasIdamax_v2(h, n, x as _, incx, r),
            CUDA_C_32F => cublasIcamax_v2(h, n, x as _, incx, r),
            _ => cublasIzamax_v2(h, n, x as _, incx, r),
        })
    }
    fn cublasIaminEx(h: cublasHandle_t, n: c_int, x: *const c_void, xt: c_int, incx: c_int, r: *mut c_int) {
        ok(match ex_type("cublasIaminEx", &[xt])? {
            CUDA_R_32F => cublasIsamin_v2(h, n, x as _, incx, r),
            CUDA_R_64F => cublasIdamin_v2(h, n, x as _, incx, r),
            CUDA_C_32F => cublasIcamin_v2(h, n, x as _, incx, r),
            _ => cublasIzamin_v2(h, n, x as _, incx, r),
        })
    }
    fn cublasAsumEx(h: cublasHandle_t, n: c_int, x: *const c_void, xt: c_int, incx: c_int, r: *mut c_void, rt: c_int, et: c_int) {
        let t = ex_type("cublasAsumEx", &[xt, et])?;
        if rt != real_of(t) {
            return Err(fail(format!("cublasAsumEx: result type {rt} for data {t}"), CUBLAS_STATUS_NOT_SUPPORTED));
        }
        ok(match t {
            CUDA_R_32F => cublasSasum_v2(h, n, x as _, incx, r as _),
            CUDA_R_64F => cublasDasum_v2(h, n, x as _, incx, r as _),
            CUDA_C_32F => cublasScasum_v2(h, n, x as _, incx, r as _),
            _ => cublasDzasum_v2(h, n, x as _, incx, r as _),
        })
    }
    fn cublasRotEx(h: cublasHandle_t, n: c_int, x: *mut c_void, xt: c_int, incx: c_int, y: *mut c_void, yt: c_int, incy: c_int, c: *const c_void, s: *const c_void, cst: c_int, et: c_int) {
        // c is real; s has the data's type (Crot) or is real (Csrot)
        let t = ex_type("cublasRotEx", &[xt, yt, et])?;
        ok(match (t, cst == t, cst == real_of(t)) {
            (CUDA_R_32F, true, _) => cublasSrot_v2(h, n, x as _, incx, y as _, incy, c as _, s as _),
            (CUDA_R_64F, true, _) => cublasDrot_v2(h, n, x as _, incx, y as _, incy, c as _, s as _),
            (CUDA_C_32F, true, _) => cublasCrot_v2(h, n, x as _, incx, y as _, incy, c as _, s as _),
            (CUDA_C_64F, true, _) => cublasZrot_v2(h, n, x as _, incx, y as _, incy, c as _, s as _),
            (CUDA_C_32F, _, true) => cublasCsrot_v2(h, n, x as _, incx, y as _, incy, c as _, s as _),
            (CUDA_C_64F, _, true) => cublasZdrot_v2(h, n, x as _, incx, y as _, incy, c as _, s as _),
            _ => return Err(fail(format!("cublasRotEx: c / s type {cst} for data {t}"), CUBLAS_STATUS_NOT_SUPPORTED)),
        })
    }
    fn cublasCsyrkEx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const c_void, at: c_int, lda: c_int, beta: *const Cx<f32>, c: *mut c_void, ct: c_int, ldc: c_int) {
        if at != CUDA_C_32F || ct != CUDA_C_32F {
            return Err(fail(format!("cublasCsyrkEx: types A {at} C {ct} (only complex f32)"), CUBLAS_STATUS_NOT_SUPPORTED));
        }
        ok(cublasCsyrk_v2(h, uplo, t, n, k, alpha, a as _, lda, beta, c as _, ldc))
    }
    fn cublasCsyrk3mEx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const c_void, at: c_int, lda: c_int, beta: *const Cx<f32>, c: *mut c_void, ct: c_int, ldc: c_int) {
        ok(cublasCsyrkEx(h, uplo, t, n, k, alpha, a, at, lda, beta, c, ct, ldc))
    }
    fn cublasCherkEx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const c_void, at: c_int, lda: c_int, beta: *const f32, c: *mut c_void, ct: c_int, ldc: c_int) {
        if at != CUDA_C_32F || ct != CUDA_C_32F {
            return Err(fail(format!("cublasCherkEx: types A {at} C {ct} (only complex f32)"), CUBLAS_STATUS_NOT_SUPPORTED));
        }
        ok(cublasCherk_v2(h, uplo, t, n, k, alpha, a as _, lda, beta, c as _, ldc))
    }
    fn cublasCherk3mEx(h: cublasHandle_t, uplo: c_int, t: c_int, n: c_int, k: c_int, alpha: *const f32, a: *const c_void, at: c_int, lda: c_int, beta: *const f32, c: *mut c_void, ct: c_int, ldc: c_int) {
        ok(cublasCherkEx(h, uplo, t, n, k, alpha, a, at, lda, beta, c, ct, ldc))
    }
    fn cublasCgemm3mStridedBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const Cx<f32>, lda: c_int, sa: i64, b: *const Cx<f32>, ldb: c_int, sb: i64, beta: *const Cx<f32>, c: *mut Cx<f32>, ldc: c_int, sc: i64, batch: c_int) {
        ok(cublasCgemmStridedBatched(h, ta, tb, m, n, k, alpha, a, lda, sa, b, ldb, sb, beta, c, ldc, sc, batch))
    }
    fn cublasCgemm3mBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const *const Cx<f32>, lda: c_int, b: *const *const Cx<f32>, ldb: c_int, beta: *const Cx<f32>, c: *const *mut Cx<f32>, ldc: c_int, batch: c_int) {
        ok(cublasCgemmBatched(h, ta, tb, m, n, k, alpha, a, lda, b, ldb, beta, c, ldc, batch))
    }
    fn cublasCgemm3mEx(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const Cx<f32>, a: *const c_void, at: c_int, lda: c_int, b: *const c_void, bt: c_int, ldb: c_int, beta: *const Cx<f32>, c: *mut c_void, ct: c_int, ldc: c_int) {
        ok(cublasCgemmEx(h, ta, tb, m, n, k, alpha, a, at, lda, b, bt, ldb, beta, c, ct, ldc))
    }
    fn cublasHgemmBatched(h: cublasHandle_t, ta: c_int, tb: c_int, m: c_int, n: c_int, k: c_int, alpha: *const u16, a: *const *const u16, lda: c_int, b: *const *const u16, ldb: c_int, beta: *const u16, c: *const *mut u16, ldc: c_int, batch: c_int) {
        check(h)?;
        if batch < 0 {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        let (al, be) = (half_to_f32(scalar(h, alpha)?), half_to_f32(scalar(h, beta)?));
        gemm_launch_p("gemm_f16_f16", ta, tb, m, n, k, al.to_le_bytes().to_vec(), a as u64, lda, 0, b as u64, ldb, 0, be.to_le_bytes().to_vec(), c as u64, ldc, 0, batch, Some([a as u64, b as u64, c as u64]))
    }
    fn cublasSgemmGroupedBatched(h: cublasHandle_t, ta: *const c_int, tb: *const c_int, m: *const c_int, n: *const c_int, k: *const c_int, alpha: *const f32, a: *const *const f32, lda: *const c_int, b: *const *const f32, ldb: *const c_int, beta: *const f32, c: *const *mut f32, ldc: *const c_int, groups: c_int, sizes: *const c_int) {
        grouped(h, groups, sizes, |g, cnt, off| ok(cublasSgemmBatched(h, *ta.add(g), *tb.add(g), *m.add(g), *n.add(g), *k.add(g), alpha.add(g), (a as u64 + off) as _, *lda.add(g), (b as u64 + off) as _, *ldb.add(g), beta.add(g), (c as u64 + off) as _, *ldc.add(g), cnt)))
    }
    fn cublasDgemmGroupedBatched(h: cublasHandle_t, ta: *const c_int, tb: *const c_int, m: *const c_int, n: *const c_int, k: *const c_int, alpha: *const f64, a: *const *const f64, lda: *const c_int, b: *const *const f64, ldb: *const c_int, beta: *const f64, c: *const *mut f64, ldc: *const c_int, groups: c_int, sizes: *const c_int) {
        grouped(h, groups, sizes, |g, cnt, off| ok(cublasDgemmBatched(h, *ta.add(g), *tb.add(g), *m.add(g), *n.add(g), *k.add(g), alpha.add(g), (a as u64 + off) as _, *lda.add(g), (b as u64 + off) as _, *ldb.add(g), beta.add(g), (c as u64 + off) as _, *ldc.add(g), cnt)))
    }
    fn cublasGemmGroupedBatchedEx(h: cublasHandle_t, ta: *const c_int, tb: *const c_int, m: *const c_int, n: *const c_int, k: *const c_int, alpha: *const c_void, a: *const *const c_void, at: c_int, lda: *const c_int, b: *const *const c_void, bt: c_int, ldb: *const c_int, beta: *const c_void, c: *const *mut c_void, ct: c_int, ldc: *const c_int, groups: c_int, sizes: *const c_int, compute: c_int) {
        let sb = ex_scalar_bytes(compute, ct);
        grouped(h, groups, sizes, |g, cnt, off| ok(cublasGemmBatchedEx(h, *ta.add(g), *tb.add(g), *m.add(g), *n.add(g), *k.add(g), (alpha as *const u8).add(g * sb) as _, (a as u64 + off) as _, at, *lda.add(g), (b as u64 + off) as _, bt, *ldb.add(g), (beta as *const u8).add(g * sb) as _, (c as u64 + off) as _, ct, *ldc.add(g), cnt, compute, -1)))
    }
}

// ------------------------------------------------------------------------------------------------- tpttr / trttp

/// Copy between a packed triangle (column-major: lower column j holds rows j..n-1, upper rows 0..j) and that triangle
/// of a full n x n matrix (leading dimension lda); the full matrix's other triangle is left as it is. A copy of
/// bytes (`es` per element) on the host, in the memory the GPU shares, after the queued work (the entry's sync).
unsafe fn packed_copy(uplo: c_int, n: c_int, ap: u64, a: u64, lda: c_int, es: usize, to_full: bool) -> R {
    if !uplo_ok(uplo) || n < 0 || lda < n.max(1) {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    if n == 0 {
        return Ok(());
    }
    let (n, lda) = (n as usize, lda as usize);
    let (pp, lp) = agx::host_pointer(ap).ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
    let (pa, la) = agx::host_pointer(a).ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
    if (lp as usize) < n * (n + 1) / 2 * es || (la as usize) < ((n - 1) * lda + n) * es {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    let mut k = 0usize;
    for j in 0..n {
        // the column's rows in the triangle: one contiguous run in both layouts
        let (r0, r1) = if uplo == FILL_LOWER { (j, n) } else { (0, j + 1) };
        let len = (r1 - r0) * es;
        let full = pa.add((r0 + j * lda) * es);
        let packed = pp.add(k * es);
        if to_full {
            std::ptr::copy(packed, full, len);
        } else {
            std::ptr::copy(full, packed, len);
        }
        k += r1 - r0;
    }
    Ok(())
}

entry! {
    fn cublasStpttr(h: cublasHandle_t, uplo: c_int, n: c_int, ap: *const f32, a: *mut f32, lda: c_int) { let _ = h; packed_copy(uplo, n, ap as u64, a as u64, lda, 4, true) }
    fn cublasDtpttr(h: cublasHandle_t, uplo: c_int, n: c_int, ap: *const f64, a: *mut f64, lda: c_int) { let _ = h; packed_copy(uplo, n, ap as u64, a as u64, lda, 8, true) }
    fn cublasCtpttr(h: cublasHandle_t, uplo: c_int, n: c_int, ap: *const Cx<f32>, a: *mut Cx<f32>, lda: c_int) { let _ = h; packed_copy(uplo, n, ap as u64, a as u64, lda, 8, true) }
    fn cublasZtpttr(h: cublasHandle_t, uplo: c_int, n: c_int, ap: *const Cx<f64>, a: *mut Cx<f64>, lda: c_int) { let _ = h; packed_copy(uplo, n, ap as u64, a as u64, lda, 16, true) }
    fn cublasStrttp(h: cublasHandle_t, uplo: c_int, n: c_int, a: *const f32, lda: c_int, ap: *mut f32) { let _ = h; packed_copy(uplo, n, ap as u64, a as u64, lda, 4, false) }
    fn cublasDtrttp(h: cublasHandle_t, uplo: c_int, n: c_int, a: *const f64, lda: c_int, ap: *mut f64) { let _ = h; packed_copy(uplo, n, ap as u64, a as u64, lda, 8, false) }
    fn cublasCtrttp(h: cublasHandle_t, uplo: c_int, n: c_int, a: *const Cx<f32>, lda: c_int, ap: *mut Cx<f32>) { let _ = h; packed_copy(uplo, n, ap as u64, a as u64, lda, 8, false) }
    fn cublasZtrttp(h: cublasHandle_t, uplo: c_int, n: c_int, a: *const Cx<f64>, lda: c_int, ap: *mut Cx<f64>) { let _ = h; packed_copy(uplo, n, ap as u64, a as u64, lda, 16, false) }
}

mod more;
mod xt;
