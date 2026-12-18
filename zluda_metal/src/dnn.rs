//! cuDNN's legacy (descriptor) API on the AGX backend (ZLUDA_METAL_BACKEND=agx): the cudnn* entry points, exported
//! from this library (a `libcudnn.so.9` or `libcudnn.so.8` link to libzluda_metal.so serves applications linked with
//! cuDNN). The function signatures and enum values follow the MIT-licensed CUDA.jl bindings.
//!
//! The device code is MLIR (dnn/gen_kernels.py, GPU dialect -> AIR -> AGX object, like the other libraries'): strided
//! elementwise kernels driven by a shape table, workgroup reductions, pooling, im2col / col2im, batch normalization
//! and dropout, in f32, f64 and f16 (f16 computed in f32). Convolutions are im2col (or the input itself for a 1x1
//! filter) times the filter on cuBLAS's GEMM kernels (`crate::blas::gemm_launch`), one batched GEMM per group and
//! chunk of images; backward data is the filter's transpose times dy, then col2im; backward filter one GEMM per
//! group and chunk (the chunk's columns and dy laid out image-inner), accumulating into dw. Every algorithm a query lists runs this way, with no workspace (the library allocates
//! its own temporaries). Calls run synchronously after the work already queued on the context's streams.
//!
//! Implemented (README, cuDNN): handles, versions, errors; tensor, filter, convolution, activation, pooling, op-tensor,
//! reduce-tensor, dropout and LRN descriptors; ConvolutionForward / BackwardData / BackwardFilter / BackwardBias,
//! ConvolutionBiasActivationForward and the algorithm queries; ActivationForward / Backward; SoftmaxForward /
//! Backward; PoolingForward / Backward; AddTensor, OpTensor, SetTensor, ScaleTensor, TransformTensor, ReduceTensor;
//! batch normalization (inference, training, backward and their Ex forms with ops BN); DropoutForward / Backward;
//! LRNCrossChannelForward / Backward. The backend (graph) API is in `backend` (src/dnn/backend.rs), the RNN API in
//! `rnn` (src/dnn/rnn.rs).
#![allow(non_snake_case, non_camel_case_types, clippy::missing_safety_doc, clippy::too_many_arguments)]

use crate::agx::Arg;
use crate::mlirlib::{f32a, f64a, i32a, ptr, DevLib, Fault, Tmp};
use std::ffi::{c_char, c_double, c_float, c_int, c_uint, c_void};
use std::sync::Mutex;

pub type cudnnStatus_t = c_int;
pub const CUDNN_STATUS_SUCCESS: cudnnStatus_t = 0;
pub const CUDNN_STATUS_NOT_INITIALIZED: cudnnStatus_t = 1001;
pub const CUDNN_STATUS_BAD_PARAM: cudnnStatus_t = 2000;
pub const CUDNN_STATUS_BAD_PARAM_NULL_POINTER: cudnnStatus_t = 2002;
pub const CUDNN_STATUS_NOT_SUPPORTED: cudnnStatus_t = 3000;
pub const CUDNN_STATUS_INTERNAL_ERROR: cudnnStatus_t = 4000;
pub const CUDNN_STATUS_ALLOC_FAILED: cudnnStatus_t = 4003;
pub const CUDNN_STATUS_EXECUTION_FAILED: cudnnStatus_t = 5000;

// cudnnDataType_t
const DATA_FLOAT: c_int = 0;
const DATA_DOUBLE: c_int = 1;
const DATA_HALF: c_int = 2;
// cudnnTensorFormat_t
const NCHW: c_int = 0;
const NHWC: c_int = 1;
const DIM_MAX: usize = 8;

/// The version reported: 9.10.0 (cuDNN 9's numbering, major 10000 + minor 100 + patch), or ZLUDA_CUDNN_VERSION
fn version() -> usize {
    std::env::var("ZLUDA_CUDNN_VERSION").ok().and_then(|s| s.parse().ok()).unwrap_or(91000)
}

type R = Result<(), cudnnStatus_t>;

static LAST_ERROR: Mutex<String> = Mutex::new(String::new());

fn fail(msg: impl std::fmt::Display, st: cudnnStatus_t) -> cudnnStatus_t {
    let m = msg.to_string();
    if std::env::var_os("ZLUDA_DNN_TRACE").is_some() || std::env::var_os("ZLUDA_LIB_TRACE").is_some()
        || st == CUDNN_STATUS_EXECUTION_FAILED
    {
        eprintln!("[zluda dnn] {m}");
    }
    *LAST_ERROR.lock().unwrap() = m;
    st
}

static LIB: DevLib = DevLib::new("cuDNN", include_bytes!(concat!(env!("OUT_DIR"), "/zluda_dnn.agx.o")));

fn launch(name: &str, grid: [u32; 3], block: [u32; 3], args: &[Arg]) -> R {
    LIB.launch(name, grid, block, args).map_err(|e| match e {
        Fault::Sticky => CUDNN_STATUS_EXECUTION_FAILED,
        Fault::Launch(s) => fail(s, CUDNN_STATUS_EXECUTION_FAILED),
    })
}

/// A grid-stride launch over n elements
fn launch1(name: &str, n: u64, args: &[Arg]) -> R {
    if n == 0 {
        return Ok(());
    }
    launch(name, [crate::mlirlib::grid1(n, 256), 1, 1], [256, 1, 1], args)
}

fn tmp(bytes: u64) -> Result<Tmp, cudnnStatus_t> {
    Tmp::new(bytes).map_err(|e| fail(format!("cannot allocate {bytes} bytes: {e}"), CUDNN_STATUS_ALLOC_FAILED))
}

fn table(v: &[i32]) -> Result<Tmp, cudnnStatus_t> {
    // padded: a kernel may read the outermost stride of an operand with no dims, just past the end
    let mut v = v.to_vec();
    v.extend_from_slice(&[0; 4]);
    Tmp::with(&v).map_err(|e| fail(format!("cannot allocate a table: {e}"), CUDNN_STATUS_ALLOC_FAILED))
}

fn i32n(v: u64) -> Result<i32, cudnnStatus_t> {
    i32::try_from(v).map_err(|_| fail(format!("{v} elements: beyond 2^31 is not supported"), CUDNN_STATUS_NOT_SUPPORTED))
}

// ================================================================================================== data types

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    F32,
    F64,
    F16,
}

impl Ty {
    fn of(dt: c_int) -> Result<Ty, cudnnStatus_t> {
        match dt {
            DATA_FLOAT => Ok(Ty::F32),
            DATA_DOUBLE => Ok(Ty::F64),
            DATA_HALF => Ok(Ty::F16),
            _ => Err(fail(format!("data type {dt} is not supported (float, double and half are)"), CUDNN_STATUS_NOT_SUPPORTED)),
        }
    }
    fn size(self) -> u64 {
        match self {
            Ty::F32 => 4,
            Ty::F64 => 8,
            Ty::F16 => 2,
        }
    }
    fn sfx(self) -> &'static str {
        match self {
            Ty::F32 => "f32",
            Ty::F64 => "f64",
            Ty::F16 => "f16",
        }
    }
    /// the type of arithmetic, scaling factors and batch normalization's parameters: double for double, else float
    fn wide(self) -> bool {
        self == Ty::F64
    }
    /// a kernel argument of the compute type
    fn arg(self, v: f64) -> Arg<'static> {
        if self.wide() { f64a(v) } else { f32a(v as f32) }
    }
    /// The GEMM kernel of this type on cuBLAS and alpha / beta's bytes
    fn gemm(self) -> &'static str {
        match self {
            Ty::F32 => "sgemm",
            Ty::F64 => "dgemm",
            Ty::F16 => "gemm_f16_f16",
        }
    }
    fn scal_bytes(self, v: f64) -> Vec<u8> {
        if self.wide() { v.to_le_bytes().to_vec() } else { (v as f32).to_le_bytes().to_vec() }
    }
    /// batch normalization's parameter type
    fn param(self) -> Ty {
        if self == Ty::F16 { Ty::F32 } else { self }
    }
}

/// A host scaling factor (alpha, beta): double for double data, else float
unsafe fn scal(t: Ty, p: *const c_void) -> Result<f64, cudnnStatus_t> {
    if p.is_null() {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    Ok(if t.wide() { *(p as *const f64) } else { *(p as *const f32) as f64 })
}

fn half_to_f64(h: u16) -> f64 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1F) as i32;
    let m = (h & 0x3FF) as f64;
    s * match e {
        0 => m * 2f64.powi(-24),
        31 => if m == 0.0 { f64::INFINITY } else { f64::NAN },
        _ => (1.0 + m / 1024.0) * 2f64.powi(e - 15),
    }
}

// ================================================================================================= descriptors

pub struct Handle {
    stream: *mut c_void,
}

#[derive(Clone)]
pub struct Tensor {
    dt: c_int,
    nd: usize,
    dims: [i32; DIM_MAX],
    strides: [i32; DIM_MAX],
}

impl Tensor {
    fn dims(&self) -> &[i32] {
        &self.dims[..self.nd]
    }
    fn strides(&self) -> &[i32] {
        &self.strides[..self.nd]
    }
    fn ty(&self) -> Result<Ty, cudnnStatus_t> {
        if self.nd == 0 {
            return Err(fail("a tensor descriptor that was not set", CUDNN_STATUS_BAD_PARAM));
        }
        Ty::of(self.dt)
    }
    fn count(&self) -> u64 {
        self.dims().iter().map(|&d| d as u64).product()
    }
    /// bytes from the first to past the last element
    fn bytes(&self) -> u64 {
        if self.count() == 0 {
            return 0;
        }
        let last: u64 = self.dims().iter().zip(self.strides()).map(|(&d, &s)| (d as u64 - 1) * s as u64).sum();
        (last + 1) * Ty::of(self.dt).map_or(4, |t| t.size())
    }
    /// (n, c, d, h, w) dims and strides of a 3- to 5-dimensional tensor (1 and 0 for the dims it lacks)
    fn view5(&self) -> Result<([i32; 5], [i32; 5]), cudnnStatus_t> {
        let (d, s) = (self.dims(), self.strides());
        match self.nd {
            3 => Ok(([d[0], d[1], 1, 1, d[2]], [s[0], s[1], 0, 0, s[2]])),
            4 => Ok(([d[0], d[1], 1, d[2], d[3]], [s[0], s[1], 0, s[2], s[3]])),
            5 => Ok(([d[0], d[1], d[2], d[3], d[4]], [s[0], s[1], s[2], s[3], s[4]])),
            n => Err(fail(format!("{n}-dimensional tensors are not supported here (3 to 5 are)"), CUDNN_STATUS_NOT_SUPPORTED)),
        }
    }
    fn packed(&self) -> bool {
        let mut s = 1i64;
        for j in (0..self.nd).rev() {
            if self.dims[j] != 1 && self.strides[j] as i64 != s {
                return false;
            }
            s *= self.dims[j] as i64;
        }
        true
    }
}

pub type cudnnTensorDescriptor_t = *mut Tensor;

/// Packed strides of dims (outermost first); nhwc: the channel (dim 1) innermost
fn packed_strides(dims: &[i32], nhwc: bool) -> [i32; DIM_MAX] {
    let n = dims.len();
    let mut s = [0i32; DIM_MAX];
    if nhwc && n >= 3 {
        // order of storage, innermost first: c, then the spatial dims from the last, then n
        let mut acc = 1i64;
        s[1] = 1;
        acc *= dims[1] as i64;
        for j in (2..n).rev() {
            s[j] = acc as i32;
            acc *= dims[j] as i64;
        }
        s[0] = acc as i32;
    } else {
        let mut acc = 1i64;
        for j in (0..n).rev() {
            s[j] = acc as i32;
            acc *= dims[j] as i64;
        }
    }
    s
}

unsafe fn tensor<'a>(d: cudnnTensorDescriptor_t) -> Result<&'a mut Tensor, cudnnStatus_t> {
    d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)
}

unsafe fn set_tensor(d: cudnnTensorDescriptor_t, dt: c_int, dims: &[i32], strides: &[i32]) -> R {
    let t = tensor(d)?;
    if dims.is_empty() || dims.len() > DIM_MAX || dims.iter().any(|&x| x <= 0) || strides.iter().any(|&x| x <= 0) {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    if !(0..=23).contains(&dt) {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    t.dt = dt;
    t.nd = dims.len();
    t.dims = [1; DIM_MAX];
    t.strides = [1; DIM_MAX];
    t.dims[..dims.len()].copy_from_slice(dims);
    t.strides[..dims.len()].copy_from_slice(strides);
    Ok(())
}

pub struct Filter {
    dt: c_int,
    format: c_int,
    nd: usize,
    dims: [i32; DIM_MAX],
}

impl Filter {
    /// (K, C, T, R, S) of a 3- to 5-dimensional filter
    fn view5(&self) -> Result<[i32; 5], cudnnStatus_t> {
        let d = &self.dims;
        match self.nd {
            3 => Ok([d[0], d[1], 1, 1, d[2]]),
            4 => Ok([d[0], d[1], 1, d[2], d[3]]),
            5 => Ok([d[0], d[1], d[2], d[3], d[4]]),
            n => Err(fail(format!("{n}-dimensional filters are not supported"), CUDNN_STATUS_NOT_SUPPORTED)),
        }
    }
    /// strides in the filter's memory of its (K, C, spatial ...) dims
    fn strides(&self) -> [i32; DIM_MAX] {
        packed_strides(&self.dims[..self.nd], self.format == NHWC)
    }
    fn as_tensor(&self) -> Tensor {
        let mut dims = [1; DIM_MAX];
        dims[..self.nd].copy_from_slice(&self.dims[..self.nd]);
        Tensor { dt: self.dt, nd: self.nd, dims, strides: self.strides() }
    }
}

pub type cudnnFilterDescriptor_t = *mut Filter;

unsafe fn filter<'a>(d: cudnnFilterDescriptor_t) -> Result<&'a mut Filter, cudnnStatus_t> {
    d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)
}

pub struct Conv {
    nsp: usize,
    pad: [i32; 3],
    stride: [i32; 3],
    dil: [i32; 3],
    mode: c_int,
    dt: c_int,
    groups: i32,
    math: c_int,
    reorder: c_int,
}

pub type cudnnConvolutionDescriptor_t = *mut Conv;

unsafe fn conv<'a>(d: cudnnConvolutionDescriptor_t) -> Result<&'a mut Conv, cudnnStatus_t> {
    d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)
}

impl Conv {
    /// (pad, stride, dilation) for the (d, h, w) dims of a 5-dim view
    fn view3(&self) -> ([i32; 3], [i32; 3], [i32; 3]) {
        let off = 3 - self.nsp;
        let (mut p, mut s, mut d) = ([0; 3], [1; 3], [1; 3]);
        for j in 0..self.nsp {
            p[off + j] = self.pad[j];
            s[off + j] = self.stride[j];
            d[off + j] = self.dil[j];
        }
        (p, s, d)
    }
}

pub struct Activation {
    mode: c_int,
    nan: c_int,
    coef: f64,
    swish_beta: f64,
}
pub type cudnnActivationDescriptor_t = *mut Activation;

pub struct Pooling {
    mode: c_int,
    nan: c_int,
    nsp: usize,
    win: [i32; 3],
    pad: [i32; 3],
    stride: [i32; 3],
}
pub type cudnnPoolingDescriptor_t = *mut Pooling;

pub struct OpTensorD {
    op: c_int,
    dt: c_int,
    nan: c_int,
}
pub type cudnnOpTensorDescriptor_t = *mut OpTensorD;

pub struct ReduceD {
    op: c_int,
    dt: c_int,
    nan: c_int,
    indices: c_int,
    itype: c_int,
}
pub type cudnnReduceTensorDescriptor_t = *mut ReduceD;

pub struct Dropout {
    p: f32,
    states: *mut c_void,
    seed: u64,
    calls: u32,
}
pub type cudnnDropoutDescriptor_t = *mut Dropout;

pub struct Lrn {
    n: u32,
    alpha: f64,
    beta: f64,
    k: f64,
}
pub type cudnnLRNDescriptor_t = *mut Lrn;

// ===================================================================================== elementwise and reductions

/// Dims of size 1 left out and neighbours merged where every operand allows it (stride[j] = stride[j + 1] dim[j + 1])
fn simplify(dims: &[i32], strides: &[Vec<i32>]) -> (Vec<i32>, Vec<Vec<i32>>) {
    let mut d: Vec<i32> = Vec::new();
    let mut s: Vec<Vec<i32>> = vec![Vec::new(); strides.len()];
    for j in 0..dims.len() {
        if dims[j] == 1 {
            continue;
        }
        if !d.is_empty() {
            let k = d.len() - 1;
            if strides.iter().enumerate().all(|(o, st)| s[o][k] as i64 == st[j] as i64 * dims[j] as i64) {
                d[k] *= dims[j];
                for (o, st) in strides.iter().enumerate() {
                    s[o][k] = st[j];
                }
                continue;
            }
        }
        d.push(dims[j]);
        for (o, st) in strides.iter().enumerate() {
            s[o].push(st[j]);
        }
    }
    if d.is_empty() {
        d.push(1);
        for v in s.iter_mut() {
            v.push(0);
        }
    }
    (d, s)
}

/// The strides of `t` on the dims of `out` (same rank): its own where they match, 0 where `t` has 1 (broadcast)
fn bcast(t: &Tensor, out: &Tensor) -> Result<Vec<i32>, cudnnStatus_t> {
    if t.nd != out.nd {
        return Err(fail(format!("tensors of {} and {} dims", t.nd, out.nd), CUDNN_STATUS_BAD_PARAM));
    }
    (0..out.nd)
        .map(|j| {
            if t.dims[j] == out.dims[j] {
                Ok(if t.dims[j] == 1 { 0 } else { t.strides[j] })
            } else if t.dims[j] == 1 {
                Ok(0)
            } else {
                Err(fail(format!("dims {:?} and {:?} do not broadcast", t.dims(), out.dims()), CUDNN_STATUS_BAD_PARAM))
            }
        })
        .collect()
}

/// One launch of `ew`: y = post act(op(al1 a, al2 b)) + beta y over y's dims, with a's and b's strides (0:
/// broadcast)
struct Ew {
    op: i32,
    act: i32,
    coef: f64,
    coef2: f64,
    al1: f64,
    al2: f64,
    post: f64,
    beta: f64,
}

impl Ew {
    fn op(op: i32, al1: f64, al2: f64, beta: f64) -> Ew {
        Ew { op, act: -1, coef: 0.0, coef2: 1.0, al1, al2, post: 1.0, beta }
    }
}

unsafe fn ew(t: Ty, e: &Ew, dims: &[i32], sa: &[i32], a: u64, sb: &[i32], b: u64, sy: &[i32], y: u64) -> R {
    let (d, s) = simplify(dims, &[sa.to_vec(), sb.to_vec(), sy.to_vec()]);
    let n: u64 = d.iter().map(|&x| x as u64).product();
    if dims.iter().any(|&x| x == 0) {
        return Ok(());
    }
    let n = i32n(n)?;
    let tbl = table(&ew_table(&d, &s))?;
    // the backend API's further ops (9 ..) are in a kernel of their own
    launch1(&format!("{}_{}", if e.op >= 9 { "ew2" } else { "ew" }, t.sfx()), n as u64, &[
        i32a(n), i32a(d.len() as i32), ptr(tbl.0), i32a(e.op), i32a(e.act), t.arg(e.coef), t.arg(e.coef2), ptr(a),
        ptr(b), ptr(y), t.arg(e.al1), t.arg(e.al2), t.arg(e.post), t.arg(e.beta), i32a((e.beta != 0.0) as i32),
    ])
}

/// A copy dst = src of the same dims with any strides (dst's type: src's)
unsafe fn copy(t: Ty, dims: &[i32], ss: &[i32], src: u64, ds: &[i32], dst: u64) -> R {
    ew(t, &Ew::op(6, 1.0, 0.0, 0.0), dims, ss, src, &vec![0; dims.len()], src, ds, dst)
}

/// A reduction: for each element o of the kept dims, out[o] = alpha post(R_j pre(a, b, mean[o])) + beta out[o] over
/// the reduced dims. Strides: kept (a, b, out), reduced (a, b). `ot`: out's type (the compute type for f16 data
/// when it is batch normalization's parameters). idx: the index (over the reduced dims) of the min / max.
struct Red<'a> {
    kept: &'a [i32],
    ka: &'a [i32],
    kb: &'a [i32],
    ko: &'a [i32],
    red: &'a [i32],
    ra: &'a [i32],
    rb: &'a [i32],
    pre: i32,
    rop: i32,
    post: i32,
}

/// An elementwise kernel's shape table: dims, a stride array per operand, the dims' magic divisors (gen_kernels.py
/// offsets(..., magic_at = (operands + 1) nd))
fn ew_table(d: &[i32], s: &[Vec<i32>]) -> Vec<i32> {
    let mut tb = d.to_vec();
    s.iter().for_each(|v| tb.extend_from_slice(v));
    for &x in d {
        let (m, l) = magic(x);
        tb.extend_from_slice(&[m as i32, l]);
    }
    tb
}

/// A reduction's (or softmax's) shape table: kept dims and their 3 stride arrays, reduced dims and theirs, then the
/// reduced dims' magic divisors (gen_kernels.py red_table)
fn red_table(kd: &[i32], ks: &[Vec<i32>], rd: &[i32], rs: &[Vec<i32>]) -> Vec<i32> {
    let mut tb = kd.to_vec();
    ks.iter().for_each(|v| tb.extend_from_slice(v));
    tb.extend_from_slice(rd);
    rs.iter().for_each(|v| tb.extend_from_slice(v));
    for &d in rd {
        let (m, l) = magic(d);
        tb.extend_from_slice(&[m as i32, l]);
    }
    tb
}

unsafe fn reduce(t: Ty, ot: Ty, r: &Red, a: u64, b: u64, mean: u64, out: u64, idx: Option<u64>, alpha: f64,
                 beta: f64) -> R {
    let (kd, ks) = simplify(r.kept, &[r.ka.to_vec(), r.kb.to_vec(), r.ko.to_vec()]);
    let (rd, rs) = simplify(r.red, &[r.ra.to_vec(), r.rb.to_vec(), r.ra.to_vec()]);
    let m = i32n(kd.iter().map(|&x| x as u64).product())?;
    let l = i32n(rd.iter().map(|&x| x as u64).product())?;
    if m == 0 {
        return Ok(());
    }
    let tbl = table(&red_table(&kd, &ks, &rd, &rs))?;
    let block = (l.max(1) as u32).next_power_of_two().clamp(32, 256);
    let grid = (m as u32).min(4096);
    let dummy;
    let mean = if mean == 0 {
        dummy = tmp(m as u64 * 8)?;
        dummy.0
    } else {
        mean
    };
    launch(&format!("reduce_{}_{}", t.sfx(), ot.sfx()), [grid, 1, 1], [block, 1, 1], &[
        i32a(m), i32a(kd.len() as i32), i32a(rd.len() as i32), i32a(l), ptr(tbl.0), i32a(r.pre), i32a(r.rop),
        i32a(r.post), ptr(a), ptr(if b == 0 { a } else { b }), ptr(mean), ptr(out), ptr(idx.unwrap_or(out)),
        i32a(idx.is_some() as i32), t.arg(alpha), t.arg(beta), i32a((beta != 0.0) as i32),
    ])
}

/// c = alpha reduce(a) + beta c over the dims where c has 1 (cudnnReduceTensorOp_t op); idx: the min / max's
/// index (32-bit)
unsafe fn reduce_tensor(op: c_int, at: &Tensor, a: u64, ct: &Tensor, c: u64, idx: Option<u64>, alpha: f64, beta: f64) -> R {
    let t = ct.ty()?;
    if at.ty()? != t || at.nd != ct.nd {
        return Err(fail("ReduceTensor: A and C differ in type or rank", CUDNN_STATUS_BAD_PARAM));
    }
    let (mut kd, mut ka, mut ko, mut red, mut ra) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for j in 0..at.nd {
        if ct.dims[j] == at.dims[j] {
            kd.push(at.dims[j]);
            ka.push(at.strides[j]);
            ko.push(ct.strides[j]);
        } else if ct.dims[j] == 1 {
            red.push(at.dims[j]);
            ra.push(at.strides[j]);
        } else {
            return Err(fail("ReduceTensor: C's dims are neither A's nor 1", CUDNN_STATUS_BAD_PARAM));
        }
    }
    // (pre, op, post) of cudnnReduceTensorOp_t
    let (pre, rop, post) = match op {
        0 => (0, 0, 0),
        1 => (0, 1, 0),
        2 => (0, 2, 0),
        3 => (0, 3, 0),
        4 => (3, 3, 0),
        5 => (0, 0, 1),
        6 => (3, 0, 0),
        7 => (4, 0, 2),
        _ => (0, 4, 0),
    };
    let rb = vec![0; ra.len()];
    let red_ = Red { kept: &kd, ka: &ka, kb: &vec![0; kd.len()], ko: &ko, red: &red, ra: &ra, rb: &rb, pre, rop, post };
    reduce(t, t, &red_, a, 0, 0, c, idx, alpha, beta)
}

// ========================================================================================================= entries

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($a: $t),*) -> cudnnStatus_t {
            // the work already queued on the context's streams comes first (stream order); refused during a capture
            if !crate::cuda::library_sync(stringify!($name)) {
                return CUDNN_STATUS_NOT_SUPPORTED;
            }
            match (|| -> R { $body })() {
                Ok(()) => CUDNN_STATUS_SUCCESS,
                Err(e) => e,
            }
        }
    )*};
}

/// Writes v through p (BAD_PARAM for null)
unsafe fn out<T>(p: *mut T, v: T) -> R {
    if p.is_null() {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    *p = v;
    Ok(())
}

unsafe fn create<T>(p: *mut *mut T, v: T) -> R {
    if p.is_null() {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    *p = Box::into_raw(Box::new(v));
    Ok(())
}

unsafe fn destroy<T>(p: *mut T) -> R {
    if !p.is_null() {
        drop(Box::from_raw(p));
    }
    Ok(())
}

unsafe fn handle<'a>(h: *mut Handle) -> Result<&'a mut Handle, cudnnStatus_t> {
    h.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)
}

#[no_mangle]
pub extern "system" fn cudnnGetVersion() -> usize {
    version()
}

#[no_mangle]
pub extern "system" fn cudnnGetMaxDeviceVersion() -> usize {
    // the newest compute capability served: that of the device ZLUDA reports
    900
}

#[no_mangle]
pub extern "system" fn cudnnGetCudartVersion() -> usize {
    12080
}

#[no_mangle]
pub extern "system" fn cudnnGetErrorString(st: cudnnStatus_t) -> *const c_char {
    let s: &'static [u8] = match st {
        0 => b"CUDNN_STATUS_SUCCESS\0",
        1001 => b"CUDNN_STATUS_NOT_INITIALIZED\0",
        1002 => b"CUDNN_STATUS_SUBLIBRARY_VERSION_MISMATCH\0",
        2000 => b"CUDNN_STATUS_BAD_PARAM\0",
        2001 => b"CUDNN_STATUS_INVALID_VALUE\0",
        2002 => b"CUDNN_STATUS_BAD_PARAM_NULL_POINTER\0",
        3000 => b"CUDNN_STATUS_NOT_SUPPORTED\0",
        3007 => b"CUDNN_STATUS_ARCH_MISMATCH\0",
        4000 => b"CUDNN_STATUS_INTERNAL_ERROR\0",
        4003 => b"CUDNN_STATUS_ALLOC_FAILED\0",
        5000 => b"CUDNN_STATUS_EXECUTION_FAILED\0",
        _ => b"CUDNN_STATUS_UNKNOWN\0",
    };
    s.as_ptr() as *const c_char
}

#[no_mangle]
pub unsafe extern "system" fn cudnnGetLastErrorString(message: *mut c_char, max: usize) {
    if message.is_null() || max == 0 {
        return;
    }
    let mut m = LAST_ERROR.lock().unwrap();
    let b = m.as_bytes();
    let n = b.len().min(max - 1);
    std::ptr::copy_nonoverlapping(b.as_ptr(), message as *mut u8, n);
    *message.add(n) = 0;
    m.clear();
}

type Callback = Option<unsafe extern "system" fn(c_int, *mut c_void, *const c_void, *const c_char)>;
static CALLBACK: Mutex<(u32, usize, usize)> = Mutex::new((0, 0, 0));

macro_rules! version_checks {
    ($($n:ident)*) => {$(
        #[no_mangle]
        pub extern "system" fn $n() -> cudnnStatus_t {
            CUDNN_STATUS_SUCCESS
        }
    )*};
}
// the sub-library checks of cuDNN 9 and 8: one library here
version_checks!(cudnnOpsVersionCheck cudnnCnnVersionCheck cudnnAdvVersionCheck cudnnGraphVersionCheck
                cudnnSubquadraticOpsVersionCheck cudnnOpsInferVersionCheck cudnnOpsTrainVersionCheck
                cudnnCnnInferVersionCheck cudnnCnnTrainVersionCheck cudnnAdvInferVersionCheck cudnnAdvTrainVersionCheck);

entry! {
    fn cudnnGetProperty(ty: c_int, value: *mut c_int) {
        let v = version();
        out(value, match ty {
            0 => (v / 10000) as c_int,
            1 => (v / 100 % 100) as c_int,
            2 => (v % 100) as c_int,
            _ => return Err(CUDNN_STATUS_BAD_PARAM),
        })
    }
    fn cudnnCreate(h: *mut *mut Handle) {
        if h.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        LIB.load().map_err(|e| fail(e, CUDNN_STATUS_NOT_INITIALIZED))?;
        create(h, Handle { stream: std::ptr::null_mut() })
    }
    fn cudnnDestroy(h: *mut Handle) {
        destroy(h)
    }
    fn cudnnSetStream(h: *mut Handle, s: *mut c_void) {
        handle(h)?.stream = s;
        Ok(())
    }
    fn cudnnGetStream(h: *mut Handle, s: *mut *mut c_void) {
        out(s, handle(h)?.stream)
    }
    fn cudnnQueryRuntimeError(h: *mut Handle, rstatus: *mut cudnnStatus_t, _mode: c_int, _tag: *mut c_void) {
        handle(h)?;
        out(rstatus, CUDNN_STATUS_SUCCESS)
    }
    fn cudnnSetCallback(mask: c_uint, udata: *mut c_void, fptr: Callback) {
        *CALLBACK.lock().unwrap() = (mask, udata as usize, fptr.map_or(0, |f| f as usize));
        Ok(())
    }
    fn cudnnGetCallback(mask: *mut c_uint, udata: *mut *mut c_void, fptr: *mut usize) {
        let c = *CALLBACK.lock().unwrap();
        if !mask.is_null() {
            *mask = c.0;
        }
        if !udata.is_null() {
            *udata = c.1 as *mut c_void;
        }
        if !fptr.is_null() {
            *fptr = c.2;
        }
        Ok(())
    }

    // ------------------------------------------------------------------------------------------ tensor descriptors
    fn cudnnCreateTensorDescriptor(d: *mut cudnnTensorDescriptor_t) {
        create(d, Tensor { dt: DATA_FLOAT, nd: 0, dims: [1; DIM_MAX], strides: [1; DIM_MAX] })
    }
    fn cudnnDestroyTensorDescriptor(d: cudnnTensorDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetTensor4dDescriptor(d: cudnnTensorDescriptor_t, format: c_int, dt: c_int, n: c_int, c: c_int, h: c_int, w: c_int) {
        if format != NCHW && format != NHWC {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let dims = [n, c, h, w];
        let s = packed_strides(&dims, format == NHWC);
        set_tensor(d, dt, &dims, &s[..4])
    }
    fn cudnnSetTensor4dDescriptorEx(d: cudnnTensorDescriptor_t, dt: c_int, n: c_int, c: c_int, h: c_int, w: c_int, ns: c_int, cs: c_int, hs: c_int, ws: c_int) {
        set_tensor(d, dt, &[n, c, h, w], &[ns, cs, hs, ws])
    }
    fn cudnnSetTensorNdDescriptor(d: cudnnTensorDescriptor_t, dt: c_int, nd: c_int, dims: *const c_int, strides: *const c_int) {
        if nd <= 0 || nd as usize > DIM_MAX || dims.is_null() || strides.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        set_tensor(d, dt, std::slice::from_raw_parts(dims, nd as usize), std::slice::from_raw_parts(strides, nd as usize))
    }
    fn cudnnSetTensorNdDescriptorEx(d: cudnnTensorDescriptor_t, format: c_int, dt: c_int, nd: c_int, dims: *const c_int) {
        if nd < 3 || nd as usize > DIM_MAX || dims.is_null() || (format != NCHW && format != NHWC) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let dims = std::slice::from_raw_parts(dims, nd as usize);
        let s = packed_strides(dims, format == NHWC);
        set_tensor(d, dt, dims, &s[..nd as usize])
    }
    fn cudnnGetTensor4dDescriptor(d: cudnnTensorDescriptor_t, dt: *mut c_int, n: *mut c_int, c: *mut c_int, h: *mut c_int, w: *mut c_int, ns: *mut c_int, cs: *mut c_int, hs: *mut c_int, ws: *mut c_int) {
        let t = tensor(d)?;
        if t.nd != 4 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        out(dt, t.dt)?;
        for (p, v) in [(n, t.dims[0]), (c, t.dims[1]), (h, t.dims[2]), (w, t.dims[3]), (ns, t.strides[0]),
                       (cs, t.strides[1]), (hs, t.strides[2]), (ws, t.strides[3])] {
            out(p, v)?;
        }
        Ok(())
    }
    fn cudnnGetTensorNdDescriptor(d: cudnnTensorDescriptor_t, req: c_int, dt: *mut c_int, nd: *mut c_int, dims: *mut c_int, strides: *mut c_int) {
        let t = tensor(d)?;
        out(dt, t.dt)?;
        out(nd, t.nd as c_int)?;
        for j in 0..(req.max(0) as usize).min(t.nd) {
            if !dims.is_null() {
                *dims.add(j) = t.dims[j];
            }
            if !strides.is_null() {
                *strides.add(j) = t.strides[j];
            }
        }
        Ok(())
    }
    fn cudnnGetTensorSizeInBytes(d: cudnnTensorDescriptor_t, size: *mut usize) {
        let t = tensor(d)?;
        out(size, t.bytes() as usize)
    }

    // ------------------------------------------------------------------------------------------ filter descriptors
    fn cudnnCreateFilterDescriptor(d: *mut cudnnFilterDescriptor_t) {
        create(d, Filter { dt: DATA_FLOAT, format: NCHW, nd: 0, dims: [1; DIM_MAX] })
    }
    fn cudnnDestroyFilterDescriptor(d: cudnnFilterDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetFilter4dDescriptor(d: cudnnFilterDescriptor_t, dt: c_int, format: c_int, k: c_int, c: c_int, h: c_int, w: c_int) {
        let f = filter(d)?;
        if [k, c, h, w].iter().any(|&x| x <= 0) || (format != NCHW && format != NHWC) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        *f = Filter { dt, format, nd: 4, dims: [k, c, h, w, 1, 1, 1, 1] };
        Ok(())
    }
    fn cudnnSetFilterNdDescriptor(d: cudnnFilterDescriptor_t, dt: c_int, format: c_int, nd: c_int, dims: *const c_int) {
        let f = filter(d)?;
        if nd < 3 || nd as usize > DIM_MAX || dims.is_null() || (format != NCHW && format != NHWC) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let dims = std::slice::from_raw_parts(dims, nd as usize);
        if dims.iter().any(|&x| x <= 0) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let mut dd = [1; DIM_MAX];
        dd[..dims.len()].copy_from_slice(dims);
        *f = Filter { dt, format, nd: nd as usize, dims: dd };
        Ok(())
    }
    fn cudnnGetFilter4dDescriptor(d: cudnnFilterDescriptor_t, dt: *mut c_int, format: *mut c_int, k: *mut c_int, c: *mut c_int, h: *mut c_int, w: *mut c_int) {
        let f = filter(d)?;
        if f.nd != 4 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        out(dt, f.dt)?;
        out(format, f.format)?;
        for (p, v) in [(k, f.dims[0]), (c, f.dims[1]), (h, f.dims[2]), (w, f.dims[3])] {
            out(p, v)?;
        }
        Ok(())
    }
    fn cudnnGetFilterNdDescriptor(d: cudnnFilterDescriptor_t, req: c_int, dt: *mut c_int, format: *mut c_int, nd: *mut c_int, dims: *mut c_int) {
        let f = filter(d)?;
        out(dt, f.dt)?;
        out(format, f.format)?;
        out(nd, f.nd as c_int)?;
        for j in 0..(req.max(0) as usize).min(f.nd) {
            if !dims.is_null() {
                *dims.add(j) = f.dims[j];
            }
        }
        Ok(())
    }
    fn cudnnGetFilterSizeInBytes(d: cudnnFilterDescriptor_t, size: *mut usize) {
        let f = filter(d)?;
        let n: u64 = f.dims[..f.nd].iter().map(|&x| x as u64).product();
        out(size, (n * Ty::of(f.dt).map_or(4, |t| t.size())) as usize)
    }

    // ------------------------------------------------------------------------------------- convolution descriptors
    fn cudnnCreateConvolutionDescriptor(d: *mut cudnnConvolutionDescriptor_t) {
        create(d, Conv { nsp: 2, pad: [0; 3], stride: [1; 3], dil: [1; 3], mode: 1, dt: DATA_FLOAT, groups: 1, math: 0, reorder: 0 })
    }
    fn cudnnDestroyConvolutionDescriptor(d: cudnnConvolutionDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetConvolution2dDescriptor(d: cudnnConvolutionDescriptor_t, ph: c_int, pw: c_int, u: c_int, v: c_int, dh: c_int, dw: c_int, mode: c_int, dt: c_int) {
        let c = conv(d)?;
        if ph < 0 || pw < 0 || u <= 0 || v <= 0 || dh <= 0 || dw <= 0 || !(0..=1).contains(&mode) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        c.nsp = 2;
        c.pad = [ph, pw, 0];
        c.stride = [u, v, 1];
        c.dil = [dh, dw, 1];
        c.mode = mode;
        c.dt = dt;
        Ok(())
    }
    fn cudnnSetConvolutionNdDescriptor(d: cudnnConvolutionDescriptor_t, len: c_int, pad: *const c_int, stride: *const c_int, dil: *const c_int, mode: c_int, dt: c_int) {
        let c = conv(d)?;
        if !(1..=3).contains(&len) || pad.is_null() || stride.is_null() || dil.is_null() || !(0..=1).contains(&mode) {
            return Err(fail(format!("convolution of {len} spatial dims"), CUDNN_STATUS_BAD_PARAM));
        }
        let n = len as usize;
        let (p, s, dl) = (std::slice::from_raw_parts(pad, n), std::slice::from_raw_parts(stride, n), std::slice::from_raw_parts(dil, n));
        if p.iter().any(|&x| x < 0) || s.iter().any(|&x| x <= 0) || dl.iter().any(|&x| x <= 0) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        c.nsp = n;
        c.pad = [0; 3];
        c.stride = [1; 3];
        c.dil = [1; 3];
        c.pad[..n].copy_from_slice(p);
        c.stride[..n].copy_from_slice(s);
        c.dil[..n].copy_from_slice(dl);
        c.mode = mode;
        c.dt = dt;
        Ok(())
    }
    fn cudnnGetConvolution2dDescriptor(d: cudnnConvolutionDescriptor_t, ph: *mut c_int, pw: *mut c_int, u: *mut c_int, v: *mut c_int, dh: *mut c_int, dw: *mut c_int, mode: *mut c_int, dt: *mut c_int) {
        let c = conv(d)?;
        if c.nsp != 2 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        for (p, x) in [(ph, c.pad[0]), (pw, c.pad[1]), (u, c.stride[0]), (v, c.stride[1]), (dh, c.dil[0]), (dw, c.dil[1]),
                       (mode, c.mode), (dt, c.dt)] {
            out(p, x)?;
        }
        Ok(())
    }
    fn cudnnGetConvolutionNdDescriptor(d: cudnnConvolutionDescriptor_t, req: c_int, len: *mut c_int, pad: *mut c_int, stride: *mut c_int, dil: *mut c_int, mode: *mut c_int, dt: *mut c_int) {
        let c = conv(d)?;
        out(len, c.nsp as c_int)?;
        for j in 0..(req.max(0) as usize).min(c.nsp) {
            for (p, v) in [(pad, c.pad[j]), (stride, c.stride[j]), (dil, c.dil[j])] {
                if !p.is_null() {
                    *p.add(j) = v;
                }
            }
        }
        out(mode, c.mode)?;
        out(dt, c.dt)
    }
    fn cudnnSetConvolutionGroupCount(d: cudnnConvolutionDescriptor_t, g: c_int) {
        if g <= 0 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        conv(d)?.groups = g;
        Ok(())
    }
    fn cudnnGetConvolutionGroupCount(d: cudnnConvolutionDescriptor_t, g: *mut c_int) {
        out(g, conv(d)?.groups)
    }
    fn cudnnSetConvolutionMathType(d: cudnnConvolutionDescriptor_t, m: c_int) {
        conv(d)?.math = m;
        Ok(())
    }
    fn cudnnGetConvolutionMathType(d: cudnnConvolutionDescriptor_t, m: *mut c_int) {
        out(m, conv(d)?.math)
    }
    fn cudnnSetConvolutionReorderType(d: cudnnConvolutionDescriptor_t, r: c_int) {
        conv(d)?.reorder = r;
        Ok(())
    }
    fn cudnnGetConvolutionReorderType(d: cudnnConvolutionDescriptor_t, r: *mut c_int) {
        out(r, conv(d)?.reorder)
    }
    fn cudnnGetConvolution2dForwardOutputDim(cd: cudnnConvolutionDescriptor_t, xd: cudnnTensorDescriptor_t, wd: cudnnFilterDescriptor_t, n: *mut c_int, c: *mut c_int, h: *mut c_int, w: *mut c_int) {
        let o = out_dims(conv(cd)?, tensor(xd)?, filter(wd)?)?;
        if o.len() != 4 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        for (p, v) in [(n, o[0]), (c, o[1]), (h, o[2]), (w, o[3])] {
            out(p, v)?;
        }
        Ok(())
    }
    fn cudnnGetConvolutionNdForwardOutputDim(cd: cudnnConvolutionDescriptor_t, xd: cudnnTensorDescriptor_t, wd: cudnnFilterDescriptor_t, nd: c_int, o: *mut c_int) {
        let dims = out_dims(conv(cd)?, tensor(xd)?, filter(wd)?)?;
        if nd as usize != dims.len() || o.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        std::ptr::copy_nonoverlapping(dims.as_ptr(), o, dims.len());
        Ok(())
    }
}

/// The output dims of a convolution of x by w
fn out_dims(c: &Conv, x: &Tensor, w: &Filter) -> Result<Vec<i32>, cudnnStatus_t> {
    if x.nd != w.nd || x.nd != c.nsp + 2 {
        return Err(fail(format!("convolution of a {}-dim tensor by a {}-dim filter with {} spatial dims", x.nd, w.nd, c.nsp),
                        CUDNN_STATUS_BAD_PARAM));
    }
    if x.dims[1] != w.dims[1] * c.groups {
        return Err(fail(format!("{} input channels, filter of {} x {} groups", x.dims[1], w.dims[1], c.groups), CUDNN_STATUS_BAD_PARAM));
    }
    let mut o = vec![x.dims[0], w.dims[0]];
    for j in 0..c.nsp {
        let ext = (w.dims[2 + j] - 1) * c.dil[j] + 1;
        let v = (x.dims[2 + j] + 2 * c.pad[j] - ext) / c.stride[j] + 1;
        if v <= 0 {
            return Err(fail("the filter is larger than the padded input", CUDNN_STATUS_BAD_PARAM));
        }
        o.push(v);
    }
    Ok(o)
}

// ================================================================================================== convolutions

/// The geometry of a convolution (as 3 spatial dims)
struct Geo {
    t: Ty,
    n: i32,
    c: i32,
    k: i32,
    g: i32,
    cg: i32,
    kg: i32,
    dhw: [i32; 3],
    trs: [i32; 3],
    o: [i32; 3],
    pad: [i32; 3],
    stride: [i32; 3],
    dil: [i32; 3],
    flip: bool,
}

/// Outputs an im2col thread writes along a row (gen_kernels.py IM2COL_V)
const IM2COL_V: i32 = 4;

/// (m, l) with n / d = ((2 n m) >> 32) >> l for every 0 <= n < 2^31: l = ceil(log2 d), m = ceil(2^(31 + l) / d)
/// (Granlund and Montgomery's round-up method, m < 2^32)
fn magic(d: i32) -> (u32, i32) {
    let d = d.max(1) as u64;
    let l = 64 - (d - 1).leading_zeros() as i32;
    ((((1u64 << (31 + l)) + d - 1) / d) as u32, l)
}

impl Geo {
    fn crs(&self) -> u64 {
        self.cg as u64 * self.trs.iter().map(|&x| x as u64).product::<u64>()
    }
    fn pq(&self) -> u64 {
        self.o.iter().map(|&x| x as u64).product()
    }
    /// im2col's threads along a row of oW outputs (IM2COL_V each)
    fn owv(&self) -> i32 {
        (self.o[2] + IM2COL_V - 1) / IM2COL_V
    }
    /// im2col's thread count for nb images
    fn im2col_n(&self, nb: i32) -> u64 {
        nb as u64 * self.crs() * (self.o[0] * self.o[1] * self.owv()) as u64
    }
    fn pointwise(&self) -> bool {
        self.trs == [1, 1, 1] && self.pad == [0, 0, 0] && self.stride == [1, 1, 1]
    }
    /// The im2col / col2im table for images from n0, group channels from c0, x (or dx) strides xs
    /// cm: im2col writes [crs][b][pq] for nb images (backward filter), not [b][crs][pq]
    fn table(&self, xs: &[i32; 5], n0: i32, c0: i32, cm: bool, nb: i32) -> Vec<i32> {
        let mut v = vec![self.cg, self.dhw[0], self.dhw[1], self.dhw[2], self.trs[0], self.trs[1], self.trs[2],
                         self.o[0], self.o[1], self.o[2]];
        v.extend_from_slice(&self.pad);
        v.extend_from_slice(&self.stride);
        v.extend_from_slice(&self.dil);
        v.extend_from_slice(xs);
        v.extend_from_slice(&[self.flip as i32, n0, c0, cm as i32, nb]);
        // the kernels' magic divisors (gen_kernels.py CONV_DIVS): C D H W T R S oD oH oW and the strides
        let divs = [self.cg, self.dhw[0], self.dhw[1], self.dhw[2], self.trs[0], self.trs[1], self.trs[2], self.o[0],
                    self.o[1], self.o[2], self.stride[0], self.stride[1], self.stride[2], self.owv()];
        for d in divs {
            let (m, l) = magic(d);
            v.extend_from_slice(&[m as i32, l]);
        }
        v
    }
    /// Images a chunk holds: the columns of at most 256 MiB (ZLUDA_CUDNN_COL_BYTES: another cap, for tests)
    fn chunk(&self) -> i32 {
        let per = (self.crs() * self.pq() * self.t.size()).max(1);
        let cap = std::env::var("ZLUDA_CUDNN_COL_BYTES").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(256 << 20);
        (cap / per).clamp(1, self.n.max(1) as u64) as i32
    }
}

unsafe fn geometry(x: &Tensor, w: &Filter, c: &Conv, y: &Tensor) -> Result<Geo, cudnnStatus_t> {
    let t = x.ty()?;
    if Ty::of(w.dt)? != t || y.ty()? != t {
        return Err(fail("convolution: x, w and y of different types", CUDNN_STATUS_BAD_PARAM));
    }
    let od = out_dims(c, x, w)?;
    if od != y.dims() {
        return Err(fail(format!("convolution: y dims {:?}, expected {:?}", y.dims(), od), CUDNN_STATUS_BAD_PARAM));
    }
    let (xd, _) = x.view5()?;
    let wd = w.view5()?;
    let (yd, _) = y.view5()?;
    let (pad, stride, dil) = c.view3();
    if wd[0] % c.groups != 0 {
        return Err(fail("convolution: output channels not a multiple of the groups", CUDNN_STATUS_BAD_PARAM));
    }
    let geo = Geo {
        t, n: xd[0], c: xd[1], k: wd[0], g: c.groups, cg: wd[1], kg: wd[0] / c.groups, dhw: [xd[2], xd[3], xd[4]],
        trs: [wd[2], wd[3], wd[4]], o: [yd[2], yd[3], yd[4]], pad, stride, dil, flip: c.mode == 0,
    };
    i32n(geo.crs() * geo.pq() * geo.chunk() as u64)?;
    i32n(x.count().max(y.count()))?;
    Ok(geo)
}

fn blas(r: Result<(), c_int>) -> R {
    r.map_err(|e| fail(format!("GEMM failed (cuBLAS status {e})"), CUDNN_STATUS_EXECUTION_FAILED))
}

/// The filter as packed K x CRS (its own memory when it is NCHW, else a packed copy)
unsafe fn packed_filter(w: &Filter, wp: u64) -> Result<(u64, Option<Tmp>), cudnnStatus_t> {
    if w.format == NCHW {
        return Ok((wp, None));
    }
    let t = Ty::of(w.dt)?;
    let wt = w.as_tensor();
    let n = wt.count();
    let buf = tmp(n * t.size())?;
    let ps = packed_strides(wt.dims(), false);
    copy(t, wt.dims(), wt.strides(), wp, &ps[..wt.nd], buf.0)?;
    Ok((buf.0, Some(buf)))
}

/// y = alpha conv(x, w) + beta y
unsafe fn conv_forward(alpha: f64, x: &Tensor, xp: u64, w: &Filter, wp: u64, c: &Conv, beta: f64, y: &Tensor,
                       yp: u64) -> R {
    let geo = geometry(x, w, c, y)?;
    let t = geo.t;
    let es = t.size();
    let (wpk, _wkeep) = packed_filter(w, wp)?;
    // the GEMM writes packed NCHW: y itself when it is, else a temporary blended into y
    let direct = y.packed();
    let ytmp = if direct { None } else { Some(tmp(y.count() * es)?) };
    let (ydst, al, be) = match &ytmp {
        None => (yp, alpha, beta),
        Some(b) => (b.0, 1.0, 0.0),
    };
    let (_, xs) = x.view5()?;
    let (crs, pq) = (geo.crs() as i64, geo.pq() as i64);
    let kpq = geo.k as i64 * pq;
    let x_packed = x.packed();
    let chunk = geo.chunk();
    let col = if geo.pointwise() && x_packed { None } else { Some(tmp(crs as u64 * pq as u64 * chunk as u64 * es)?) };
    let mut n0 = 0;
    while n0 < geo.n {
        let nb = chunk.min(geo.n - n0);
        for g in 0..geo.g {
            let (a, sa) = match &col {
                None => (xp + ((n0 as i64 * geo.c as i64 + (g * geo.cg) as i64) * pq) as u64 * es, geo.c as i64 * pq),
                Some(cb) => {
                    let tb = table(&geo.table(&xs, n0, g * geo.cg, false, 0))?;
                    launch1(&format!("im2col_{}", t.sfx()), geo.im2col_n(nb),
                            &[i32a(i32n(geo.im2col_n(nb))?), ptr(tb.0), ptr(xp), ptr(cb.0)])?;
                    (cb.0, crs * pq)
                }
            };
            let wg = wpk + (g as i64 * geo.kg as i64 * crs) as u64 * es;
            let yg = ydst + ((n0 as i64 * kpq) + (g * geo.kg) as i64 * pq) as u64 * es;
            blas(crate::blas::gemm_launch(t.gemm(), 0, 0, pq as c_int, geo.kg, crs as c_int, t.scal_bytes(al), a,
                                          pq as c_int, sa, wg, crs as c_int, 0, t.scal_bytes(be), yg, pq as c_int,
                                          kpq, nb))?;
        }
        n0 += nb;
    }
    if let Some(b) = &ytmp {
        let ps = packed_strides(y.dims(), false);
        ew(t, &Ew::op(6, alpha, 0.0, beta), y.dims(), &ps[..y.nd], b.0, &vec![0; y.nd], b.0, y.strides(), yp)?;
    }
    Ok(())
}

/// dx = alpha conv_bwd_data(w, dy) + beta dx
unsafe fn conv_backward_data(alpha: f64, w: &Filter, wp: u64, dy: &Tensor, dyp: u64, c: &Conv, beta: f64,
                             dx: &Tensor, dxp: u64) -> R {
    let geo = geometry(dx, w, c, dy)?;
    let t = geo.t;
    let es = t.size();
    let (wpk, _wkeep) = packed_filter(w, wp)?;
    // dy packed NCHW (a copy if not)
    let dykeep;
    let dyk = if dy.packed() {
        dyp
    } else {
        dykeep = tmp(dy.count() * es)?;
        let ps = packed_strides(dy.dims(), false);
        copy(t, dy.dims(), dy.strides(), dyp, &ps[..dy.nd], dykeep.0)?;
        dykeep.0
    };
    let (_, xs) = dx.view5()?;
    let (crs, pq) = (geo.crs() as i64, geo.pq() as i64);
    let kpq = geo.k as i64 * pq;
    let chunk = geo.chunk();
    let col = tmp(crs as u64 * pq as u64 * chunk as u64 * es)?;
    let one = t.scal_bytes(1.0);
    let zero = t.scal_bytes(0.0);
    let mut n0 = 0;
    while n0 < geo.n {
        let nb = chunk.min(geo.n - n0);
        for g in 0..geo.g {
            let wg = wpk + (g as i64 * geo.kg as i64 * crs) as u64 * es;
            let dyg = dyk + ((n0 as i64 * kpq) + (g * geo.kg) as i64 * pq) as u64 * es;
            // dcol (PQ x CRS per image) = dy_g (PQ x Kg) w_g^T (Kg x CRS)
            blas(crate::blas::gemm_launch(t.gemm(), 0, 1, pq as c_int, crs as c_int, geo.kg, one.clone(), dyg,
                                          pq as c_int, kpq, wg, crs as c_int, 0, zero.clone(), col.0, pq as c_int,
                                          crs * pq, nb))?;
            let tb = table(&geo.table(&xs, n0, g * geo.cg, false, 0))?;
            let n = nb as u64 * geo.cg as u64 * geo.dhw.iter().map(|&v| v as u64).product::<u64>();
            launch1(&format!("col2im_{}", t.sfx()), n, &[
                i32a(i32n(n)?), ptr(tb.0), ptr(col.0), ptr(dxp), t.arg(alpha), t.arg(beta), i32a((beta != 0.0) as i32),
            ])?;
        }
        n0 += nb;
    }
    Ok(())
}

/// dw = alpha conv_bwd_filter(x, dy) + beta dw
unsafe fn conv_backward_filter(alpha: f64, x: &Tensor, xp: u64, dy: &Tensor, dyp: u64, c: &Conv, beta: f64,
                               dw: &Filter, dwp: u64) -> R {
    let geo = geometry(x, dw, c, dy)?;
    let t = geo.t;
    let es = t.size();
    let dykeep;
    let dyk = if dy.packed() {
        dyp
    } else {
        dykeep = tmp(dy.count() * es)?;
        let ps = packed_strides(dy.dims(), false);
        copy(t, dy.dims(), dy.strides(), dyp, &ps[..dy.nd], dykeep.0)?;
        dykeep.0
    };
    // dw packed KCRS: itself (NCHW) or a temporary blended in at the end
    let wt = dw.as_tensor();
    let dwtmp = if dw.format == NCHW { None } else { Some(tmp(wt.count() * es)?) };
    let (dst, al, be) = match &dwtmp {
        None => (dwp, alpha, beta),
        Some(b) => (b.0, 1.0, 0.0),
    };
    let (_, xs) = x.view5()?;
    let (crs, pq) = (geo.crs() as i64, geo.pq() as i64);
    let kpq = geo.k as i64 * pq;
    let chunk = geo.chunk();
    // one image: a pointwise convolution's columns are the image itself; several: im2col writes the chunk's
    // columns [crs][b][pq] and dy is copied [k][b][pq], one GEMM a group over all of them
    let pointwise = geo.pointwise() && x.packed() && chunk == 1;
    let col = if pointwise { None } else { Some(tmp(crs as u64 * pq as u64 * chunk as u64 * es)?) };
    let dyt = if chunk > 1 { Some(tmp(kpq as u64 * chunk as u64 * es)?) } else { None };
    let mut first = true;
    let mut n0 = 0;
    while n0 < geo.n {
        let nb = chunk.min(geo.n - n0);
        let bpq = nb as i64 * pq;
        if let (Some(d), true) = (&dyt, nb > 1) {
            copy(t, &[nb, geo.k, pq as i32], &[kpq as i32, pq as i32, 1], dyk + (n0 as i64 * kpq) as u64 * es,
                 &[pq as i32, bpq as i32, 1], d.0)?;
        }
        for g in 0..geo.g {
            let a = match &col {
                Some(cb) => {
                    let tb = table(&geo.table(&xs, n0, g * geo.cg, nb > 1, nb))?;
                    launch1(&format!("im2col_{}", t.sfx()), geo.im2col_n(nb),
                            &[i32a(i32n(geo.im2col_n(nb))?), ptr(tb.0), ptr(xp), ptr(cb.0)])?;
                    cb.0
                }
                None => xp + ((n0 as i64 * geo.c as i64 + (g * geo.cg) as i64) * pq) as u64 * es,
            };
            let dyg = match &dyt {
                Some(d) if nb > 1 => d.0 + ((g * geo.kg) as i64 * bpq) as u64 * es,
                _ => dyk + ((n0 as i64 * kpq) + (g * geo.kg) as i64 * pq) as u64 * es,
            };
            let dwg = dst + (g as i64 * geo.kg as i64 * crs) as u64 * es;
            // dw_g^T (CRS x Kg) = col (CRS x nb PQ) dy_g^T (nb PQ x Kg); the caller's beta for the first chunk
            let beta_c = if first { be } else { 1.0 };
            blas(crate::blas::gemm_launch(t.gemm(), 1, 0, crs as c_int, geo.kg, bpq as c_int, t.scal_bytes(al), a,
                                          bpq as c_int, 0, dyg, bpq as c_int, 0, t.scal_bytes(beta_c), dwg,
                                          crs as c_int, 0, 1))?;
        }
        first = false;
        n0 += nb;
    }
    if geo.n == 0 {
        // no images: dw = beta dw
        let tb = wt.strides().to_vec();
        return ew(t, &Ew::op(6, 0.0, 0.0, beta), wt.dims(), &tb, dwp, &vec![0; wt.nd], dwp, &tb, dwp);
    }
    if let Some(b) = &dwtmp {
        let ps = packed_strides(wt.dims(), false);
        ew(t, &Ew::op(6, alpha, 0.0, beta), wt.dims(), &ps[..wt.nd], b.0, &vec![0; wt.nd], b.0, wt.strides(), dwp)?;
    }
    Ok(())
}

/// db = alpha sum over n and the spatial dims of dy + beta db
unsafe fn conv_backward_bias(alpha: f64, dy: &Tensor, dyp: u64, beta: f64, db: &Tensor, dbp: u64) -> R {
    let t = dy.ty()?;
    if db.ty()? != t || db.nd != dy.nd || db.dims[1] != dy.dims[1] || (0..db.nd).any(|j| j != 1 && db.dims[j] != 1) {
        return Err(fail("BackwardBias: db is not 1 x C x 1 ...", CUDNN_STATUS_BAD_PARAM));
    }
    let mut red = vec![dy.dims[0]];
    let mut ra = vec![dy.strides[0]];
    for j in 2..dy.nd {
        red.push(dy.dims[j]);
        ra.push(dy.strides[j]);
    }
    let r = Red { kept: &[dy.dims[1]], ka: &[dy.strides[1]], kb: &[0], ko: &[db.strides[1]], red: &red, ra: &ra,
                  rb: &vec![0; ra.len()], pre: 0, rop: 0, post: 0 };
    reduce(t, t, &r, dyp, 0, 0, dbp, None, alpha, beta)
}

const PERF_BYTES: usize = 48;

/// cudnnConvolution*AlgoPerf_t results: every algorithm runs (the same way), no workspace, deterministic
unsafe fn perf(count: c_int, req: c_int, ret: *mut c_int, res: *mut c_void, math: c_int) -> R {
    if req <= 0 || res.is_null() {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    let n = count.min(req);
    for j in 0..n {
        let p = (res as *mut u8).add(j as usize * PERF_BYTES);
        std::ptr::write_bytes(p, 0, PERF_BYTES);
        *(p as *mut c_int) = j;
        *(p.add(4) as *mut c_int) = CUDNN_STATUS_SUCCESS;
        *(p.add(8) as *mut c_float) = 0.01 * (j + 1) as f32;
        *(p.add(16) as *mut usize) = 0;
        *(p.add(24) as *mut c_int) = 1;
        *(p.add(28) as *mut c_int) = math;
    }
    out(ret, n)
}

// the algorithm counts (cudnnConvolution{Fwd,BwdData,BwdFilter}Algo_t's COUNT)
const FWD_ALGOS: c_int = 8;
const BWD_DATA_ALGOS: c_int = 6;
const BWD_FILTER_ALGOS: c_int = 7;

entry! {
    fn cudnnGetConvolutionForwardAlgorithmMaxCount(h: *mut Handle, count: *mut c_int) {
        handle(h)?;
        out(count, FWD_ALGOS)
    }
    fn cudnnGetConvolutionBackwardDataAlgorithmMaxCount(h: *mut Handle, count: *mut c_int) {
        handle(h)?;
        out(count, BWD_DATA_ALGOS)
    }
    fn cudnnGetConvolutionBackwardFilterAlgorithmMaxCount(h: *mut Handle, count: *mut c_int) {
        handle(h)?;
        out(count, BWD_FILTER_ALGOS)
    }
    fn cudnnGetConvolutionForwardAlgorithm_v7(h: *mut Handle, xd: cudnnTensorDescriptor_t, wd: cudnnFilterDescriptor_t, cd: cudnnConvolutionDescriptor_t, yd: cudnnTensorDescriptor_t, req: c_int, ret: *mut c_int, res: *mut c_void) {
        handle(h)?;
        geometry(tensor(xd)?, filter(wd)?, conv(cd)?, tensor(yd)?)?;
        perf(FWD_ALGOS, req, ret, res, conv(cd)?.math)
    }
    fn cudnnFindConvolutionForwardAlgorithm(h: *mut Handle, xd: cudnnTensorDescriptor_t, wd: cudnnFilterDescriptor_t, cd: cudnnConvolutionDescriptor_t, yd: cudnnTensorDescriptor_t, req: c_int, ret: *mut c_int, res: *mut c_void) {
        handle(h)?;
        geometry(tensor(xd)?, filter(wd)?, conv(cd)?, tensor(yd)?)?;
        perf(FWD_ALGOS, req, ret, res, conv(cd)?.math)
    }
    fn cudnnFindConvolutionForwardAlgorithmEx(h: *mut Handle, xd: cudnnTensorDescriptor_t, _x: *const c_void, wd: cudnnFilterDescriptor_t, _w: *const c_void, cd: cudnnConvolutionDescriptor_t, yd: cudnnTensorDescriptor_t, _y: *mut c_void, req: c_int, ret: *mut c_int, res: *mut c_void, _ws: *mut c_void, _wss: usize) {
        handle(h)?;
        geometry(tensor(xd)?, filter(wd)?, conv(cd)?, tensor(yd)?)?;
        perf(FWD_ALGOS, req, ret, res, conv(cd)?.math)
    }
    fn cudnnGetConvolutionBackwardDataAlgorithm_v7(h: *mut Handle, wd: cudnnFilterDescriptor_t, dyd: cudnnTensorDescriptor_t, cd: cudnnConvolutionDescriptor_t, dxd: cudnnTensorDescriptor_t, req: c_int, ret: *mut c_int, res: *mut c_void) {
        handle(h)?;
        geometry(tensor(dxd)?, filter(wd)?, conv(cd)?, tensor(dyd)?)?;
        perf(BWD_DATA_ALGOS, req, ret, res, conv(cd)?.math)
    }
    fn cudnnFindConvolutionBackwardDataAlgorithm(h: *mut Handle, wd: cudnnFilterDescriptor_t, dyd: cudnnTensorDescriptor_t, cd: cudnnConvolutionDescriptor_t, dxd: cudnnTensorDescriptor_t, req: c_int, ret: *mut c_int, res: *mut c_void) {
        handle(h)?;
        geometry(tensor(dxd)?, filter(wd)?, conv(cd)?, tensor(dyd)?)?;
        perf(BWD_DATA_ALGOS, req, ret, res, conv(cd)?.math)
    }
    fn cudnnFindConvolutionBackwardDataAlgorithmEx(h: *mut Handle, wd: cudnnFilterDescriptor_t, _w: *const c_void, dyd: cudnnTensorDescriptor_t, _dy: *const c_void, cd: cudnnConvolutionDescriptor_t, dxd: cudnnTensorDescriptor_t, _dx: *mut c_void, req: c_int, ret: *mut c_int, res: *mut c_void, _ws: *mut c_void, _wss: usize) {
        handle(h)?;
        geometry(tensor(dxd)?, filter(wd)?, conv(cd)?, tensor(dyd)?)?;
        perf(BWD_DATA_ALGOS, req, ret, res, conv(cd)?.math)
    }
    fn cudnnGetConvolutionBackwardFilterAlgorithm_v7(h: *mut Handle, xd: cudnnTensorDescriptor_t, dyd: cudnnTensorDescriptor_t, cd: cudnnConvolutionDescriptor_t, dwd: cudnnFilterDescriptor_t, req: c_int, ret: *mut c_int, res: *mut c_void) {
        handle(h)?;
        geometry(tensor(xd)?, filter(dwd)?, conv(cd)?, tensor(dyd)?)?;
        perf(BWD_FILTER_ALGOS, req, ret, res, conv(cd)?.math)
    }
    fn cudnnFindConvolutionBackwardFilterAlgorithm(h: *mut Handle, xd: cudnnTensorDescriptor_t, dyd: cudnnTensorDescriptor_t, cd: cudnnConvolutionDescriptor_t, dwd: cudnnFilterDescriptor_t, req: c_int, ret: *mut c_int, res: *mut c_void) {
        handle(h)?;
        geometry(tensor(xd)?, filter(dwd)?, conv(cd)?, tensor(dyd)?)?;
        perf(BWD_FILTER_ALGOS, req, ret, res, conv(cd)?.math)
    }
    fn cudnnFindConvolutionBackwardFilterAlgorithmEx(h: *mut Handle, xd: cudnnTensorDescriptor_t, _x: *const c_void, dyd: cudnnTensorDescriptor_t, _y: *const c_void, cd: cudnnConvolutionDescriptor_t, dwd: cudnnFilterDescriptor_t, _dw: *mut c_void, req: c_int, ret: *mut c_int, res: *mut c_void, _ws: *mut c_void, _wss: usize) {
        handle(h)?;
        geometry(tensor(xd)?, filter(dwd)?, conv(cd)?, tensor(dyd)?)?;
        perf(BWD_FILTER_ALGOS, req, ret, res, conv(cd)?.math)
    }
    fn cudnnGetConvolutionForwardWorkspaceSize(h: *mut Handle, xd: cudnnTensorDescriptor_t, wd: cudnnFilterDescriptor_t, cd: cudnnConvolutionDescriptor_t, yd: cudnnTensorDescriptor_t, _algo: c_int, size: *mut usize) {
        handle(h)?;
        geometry(tensor(xd)?, filter(wd)?, conv(cd)?, tensor(yd)?)?;
        out(size, 0)
    }
    fn cudnnGetConvolutionBackwardDataWorkspaceSize(h: *mut Handle, wd: cudnnFilterDescriptor_t, dyd: cudnnTensorDescriptor_t, cd: cudnnConvolutionDescriptor_t, dxd: cudnnTensorDescriptor_t, _algo: c_int, size: *mut usize) {
        handle(h)?;
        geometry(tensor(dxd)?, filter(wd)?, conv(cd)?, tensor(dyd)?)?;
        out(size, 0)
    }
    fn cudnnGetConvolutionBackwardFilterWorkspaceSize(h: *mut Handle, xd: cudnnTensorDescriptor_t, dyd: cudnnTensorDescriptor_t, cd: cudnnConvolutionDescriptor_t, dwd: cudnnFilterDescriptor_t, _algo: c_int, size: *mut usize) {
        handle(h)?;
        geometry(tensor(xd)?, filter(dwd)?, conv(cd)?, tensor(dyd)?)?;
        out(size, 0)
    }
    fn cudnnConvolutionForward(h: *mut Handle, alpha: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, wd: cudnnFilterDescriptor_t, w: *const c_void, cd: cudnnConvolutionDescriptor_t, algo: c_int, _ws: *mut c_void, _wss: usize, beta: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void) {
        handle(h)?;
        if !(0..FWD_ALGOS).contains(&algo) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let xt = tensor(xd)?;
        let t = xt.ty()?;
        conv_forward(scal(t, alpha)?, xt, x as u64, filter(wd)?, w as u64, conv(cd)?, scal(t, beta)?, tensor(yd)?, y as u64)
    }
    fn cudnnConvolutionBackwardData(h: *mut Handle, alpha: *const c_void, wd: cudnnFilterDescriptor_t, w: *const c_void, dyd: cudnnTensorDescriptor_t, dy: *const c_void, cd: cudnnConvolutionDescriptor_t, algo: c_int, _ws: *mut c_void, _wss: usize, beta: *const c_void, dxd: cudnnTensorDescriptor_t, dx: *mut c_void) {
        handle(h)?;
        if !(0..BWD_DATA_ALGOS).contains(&algo) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let dyt = tensor(dyd)?;
        let t = dyt.ty()?;
        conv_backward_data(scal(t, alpha)?, filter(wd)?, w as u64, dyt, dy as u64, conv(cd)?, scal(t, beta)?, tensor(dxd)?, dx as u64)
    }
    fn cudnnConvolutionBackwardFilter(h: *mut Handle, alpha: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, dyd: cudnnTensorDescriptor_t, dy: *const c_void, cd: cudnnConvolutionDescriptor_t, algo: c_int, _ws: *mut c_void, _wss: usize, beta: *const c_void, dwd: cudnnFilterDescriptor_t, dw: *mut c_void) {
        handle(h)?;
        if !(0..BWD_FILTER_ALGOS).contains(&algo) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let xt = tensor(xd)?;
        let t = xt.ty()?;
        conv_backward_filter(scal(t, alpha)?, xt, x as u64, tensor(dyd)?, dy as u64, conv(cd)?, scal(t, beta)?, filter(dwd)?, dw as u64)
    }
    fn cudnnConvolutionBackwardBias(h: *mut Handle, alpha: *const c_void, dyd: cudnnTensorDescriptor_t, dy: *const c_void, beta: *const c_void, dbd: cudnnTensorDescriptor_t, db: *mut c_void) {
        handle(h)?;
        let dyt = tensor(dyd)?;
        let t = dyt.ty()?;
        conv_backward_bias(scal(t, alpha)?, dyt, dy as u64, scal(t, beta)?, tensor(dbd)?, db as u64)
    }
    fn cudnnConvolutionBiasActivationForward(h: *mut Handle, alpha1: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, wd: cudnnFilterDescriptor_t, w: *const c_void, cd: cudnnConvolutionDescriptor_t, algo: c_int, _ws: *mut c_void, _wss: usize, alpha2: *const c_void, zd: cudnnTensorDescriptor_t, z: *const c_void, bd: cudnnTensorDescriptor_t, bias: *const c_void, ad: cudnnActivationDescriptor_t, yd: cudnnTensorDescriptor_t, y: *mut c_void) {
        handle(h)?;
        if !(0..FWD_ALGOS).contains(&algo) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let (xt, yt, zt, bt) = (tensor(xd)?, tensor(yd)?, tensor(zd)?, tensor(bd)?);
        let act = ad.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        let t = xt.ty()?;
        let (a1, a2) = (scal(t, alpha1)?, scal(t, alpha2)?);
        // conv into packed temporary, then y = act(tmp + alpha2 z + bias)
        let ct = tmp(yt.count() * t.size())?;
        let ps = packed_strides(yt.dims(), false);
        let mut pt = yt.clone();
        pt.strides[..pt.nd].copy_from_slice(&ps[..pt.nd]);
        conv_forward(a1, xt, x as u64, filter(wd)?, w as u64, conv(cd)?, 0.0, &pt, ct.0)?;
        if a2 != 0.0 {
            ew(t, &Ew::op(0, 1.0, a2, 0.0), yt.dims(), &ps[..yt.nd], ct.0, &bcast(zt, yt)?, z as u64, &ps[..yt.nd], ct.0)?;
        }
        let e = Ew { op: 0, act: act.mode, coef: act.coef, coef2: act.swish_beta, al1: 1.0, al2: 1.0, post: 1.0, beta: 0.0 };
        ew(t, &e, yt.dims(), &ps[..yt.nd], ct.0, &bcast(bt, yt)?, bias as u64, yt.strides(), y as u64)
    }
}

// ===================================================================================== elementwise entry points

/// cudnnOpTensorOp_t codes are the ew kernel's (0 add .. 5 not)
unsafe fn op_tensor(op: c_int, a1: f64, a: &Tensor, ap: u64, a2: f64, b: &Tensor, bp: u64, beta: f64, c: &Tensor,
                    cp: u64) -> R {
    let t = c.ty()?;
    if a.ty()? != t || b.ty()? != t {
        return Err(fail("OpTensor: tensors of different types", CUDNN_STATUS_NOT_SUPPORTED));
    }
    if !(0..=5).contains(&op) {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    let sa = bcast(a, c)?;
    let sb = if op >= 4 { vec![0; c.nd] } else { bcast(b, c)? };
    ew(t, &Ew::op(op, a1, a2, beta), c.dims(), &sa, ap, &sb, if op >= 4 { ap } else { bp }, c.strides(), cp)
}

unsafe fn activation(h: *mut Handle, ad: cudnnActivationDescriptor_t) -> Result<&'static Activation, cudnnStatus_t> {
    handle(h)?;
    let a = ad.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
    if !(0..=6).contains(&a.mode) {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    Ok(a)
}

fn same_dims(a: &Tensor, b: &Tensor) -> R {
    if a.dims() != b.dims() {
        return Err(fail(format!("tensor dims {:?} and {:?} differ", a.dims(), b.dims()), CUDNN_STATUS_BAD_PARAM));
    }
    Ok(())
}

entry! {
    fn cudnnCreateOpTensorDescriptor(d: *mut cudnnOpTensorDescriptor_t) {
        create(d, OpTensorD { op: 0, dt: DATA_FLOAT, nan: 0 })
    }
    fn cudnnDestroyOpTensorDescriptor(d: cudnnOpTensorDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetOpTensorDescriptor(d: cudnnOpTensorDescriptor_t, op: c_int, dt: c_int, nan: c_int) {
        let o = d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        if !(0..=5).contains(&op) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        *o = OpTensorD { op, dt, nan };
        Ok(())
    }
    fn cudnnGetOpTensorDescriptor(d: cudnnOpTensorDescriptor_t, op: *mut c_int, dt: *mut c_int, nan: *mut c_int) {
        let o = d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        out(op, o.op)?;
        out(dt, o.dt)?;
        out(nan, o.nan)
    }
    fn cudnnOpTensor(h: *mut Handle, od: cudnnOpTensorDescriptor_t, alpha1: *const c_void, ad: cudnnTensorDescriptor_t, a: *const c_void, alpha2: *const c_void, bd: cudnnTensorDescriptor_t, b: *const c_void, beta: *const c_void, cd: cudnnTensorDescriptor_t, c: *mut c_void) {
        handle(h)?;
        let o = od.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        let ct = tensor(cd)?;
        let t = ct.ty()?;
        let at = tensor(ad)?;
        let bt = if o.op >= 4 { at.clone() } else { tensor(bd)?.clone() };
        op_tensor(o.op, scal(t, alpha1)?, at, a as u64, if o.op >= 4 { 0.0 } else { scal(t, alpha2)? }, &bt, b as u64, scal(t, beta)?, ct, c as u64)
    }
    fn cudnnAddTensor(h: *mut Handle, alpha: *const c_void, ad: cudnnTensorDescriptor_t, a: *const c_void, beta: *const c_void, cd: cudnnTensorDescriptor_t, c: *mut c_void) {
        handle(h)?;
        let (at, ct) = (tensor(ad)?, tensor(cd)?);
        let t = ct.ty()?;
        if at.ty()? != t {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let sa = bcast(at, ct)?;
        ew(t, &Ew::op(6, scal(t, alpha)?, 0.0, scal(t, beta)?), ct.dims(), &sa, a as u64, &vec![0; ct.nd], a as u64, ct.strides(), c as u64)
    }
    fn cudnnTransformTensor(h: *mut Handle, alpha: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, beta: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void) {
        handle(h)?;
        let (xt, yt) = (tensor(xd)?, tensor(yd)?);
        let t = yt.ty()?;
        if xt.ty()? != t {
            return Err(fail("TransformTensor between data types", CUDNN_STATUS_NOT_SUPPORTED));
        }
        same_dims(xt, yt)?;
        ew(t, &Ew::op(6, scal(t, alpha)?, 0.0, scal(t, beta)?), yt.dims(), xt.strides(), x as u64, &vec![0; yt.nd], x as u64, yt.strides(), y as u64)
    }
    fn cudnnSetTensor(h: *mut Handle, yd: cudnnTensorDescriptor_t, y: *mut c_void, value: *const c_void) {
        handle(h)?;
        let yt = tensor(yd)?;
        let t = yt.ty()?;
        if value.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let v = match t {
            Ty::F32 => *(value as *const f32) as f64,
            Ty::F64 => *(value as *const f64),
            Ty::F16 => half_to_f64(*(value as *const u16)),
        };
        let z = vec![0; yt.nd];
        ew(t, &Ew::op(8, v, 0.0, 0.0), yt.dims(), &z, y as u64, &z, y as u64, yt.strides(), y as u64)
    }
    fn cudnnScaleTensor(h: *mut Handle, yd: cudnnTensorDescriptor_t, y: *mut c_void, alpha: *const c_void) {
        handle(h)?;
        let yt = tensor(yd)?;
        let t = yt.ty()?;
        ew(t, &Ew::op(6, scal(t, alpha)?, 0.0, 0.0), yt.dims(), yt.strides(), y as u64, &vec![0; yt.nd], y as u64, yt.strides(), y as u64)
    }

    // -------------------------------------------------------------------------------------------------- activation
    fn cudnnCreateActivationDescriptor(d: *mut cudnnActivationDescriptor_t) {
        create(d, Activation { mode: 1, nan: 0, coef: 0.0, swish_beta: 1.0 })
    }
    fn cudnnDestroyActivationDescriptor(d: cudnnActivationDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetActivationDescriptor(d: cudnnActivationDescriptor_t, mode: c_int, nan: c_int, coef: c_double) {
        let a = d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        if !(0..=6).contains(&mode) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        a.mode = mode;
        a.nan = nan;
        a.coef = coef;
        Ok(())
    }
    fn cudnnGetActivationDescriptor(d: cudnnActivationDescriptor_t, mode: *mut c_int, nan: *mut c_int, coef: *mut c_double) {
        let a = d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        out(mode, a.mode)?;
        out(nan, a.nan)?;
        out(coef, a.coef)
    }
    fn cudnnSetActivationDescriptorSwishBeta(d: cudnnActivationDescriptor_t, b: c_double) {
        d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)?.swish_beta = b;
        Ok(())
    }
    fn cudnnGetActivationDescriptorSwishBeta(d: cudnnActivationDescriptor_t, b: *mut c_double) {
        out(b, d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?.swish_beta)
    }
    fn cudnnActivationForward(h: *mut Handle, ad: cudnnActivationDescriptor_t, alpha: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, beta: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void) {
        let a = activation(h, ad)?;
        let (xt, yt) = (tensor(xd)?, tensor(yd)?);
        let t = yt.ty()?;
        same_dims(xt, yt)?;
        let e = Ew { op: 6, act: a.mode, coef: a.coef, coef2: a.swish_beta, al1: 1.0, al2: 0.0, post: scal(t, alpha)?, beta: scal(t, beta)? };
        ew(t, &e, yt.dims(), xt.strides(), x as u64, &vec![0; yt.nd], x as u64, yt.strides(), y as u64)
    }
    fn cudnnActivationBackward(h: *mut Handle, ad: cudnnActivationDescriptor_t, alpha: *const c_void, yd: cudnnTensorDescriptor_t, y: *const c_void, dyd: cudnnTensorDescriptor_t, dy: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, beta: *const c_void, dxd: cudnnTensorDescriptor_t, dx: *mut c_void) {
        let a = activation(h, ad)?;
        let (yt, dyt, dxt) = (tensor(yd)?, tensor(dyd)?, tensor(dxd)?);
        let t = dxt.ty()?;
        same_dims(yt, dxt)?;
        same_dims(dyt, dxt)?;
        // x may be null for the modes computed from y (sigmoid, tanh): y stands in
        let (xs, xp) = if x.is_null() { (yt.strides().to_vec(), y as u64) } else {
            let xt = tensor(xd)?;
            same_dims(xt, dxt)?;
            (xt.strides().to_vec(), x as u64)
        };
        let (d, s) = simplify(dxt.dims(), &[yt.strides().to_vec(), dyt.strides().to_vec(), xs, dxt.strides().to_vec()]);
        let n = i32n(d.iter().map(|&v| v as u64).product())?;
        let tbl = table(&ew_table(&d, &s))?;
        let be = scal(t, beta)?;
        launch1(&format!("act_bwd_{}", t.sfx()), n as u64, &[
            i32a(n), i32a(d.len() as i32), ptr(tbl.0), i32a(a.mode), t.arg(a.coef), t.arg(a.swish_beta), ptr(y as u64),
            ptr(dy as u64), ptr(xp), ptr(dx as u64), t.arg(scal(t, alpha)?), t.arg(be), i32a((be != 0.0) as i32),
        ])
    }

    // ----------------------------------------------------------------------------------------------------- softmax
    fn cudnnSoftmaxForward(h: *mut Handle, algo: c_int, mode: c_int, alpha: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, beta: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void) {
        handle(h)?;
        let (xt, yt) = (tensor(xd)?, tensor(yd)?);
        let t = yt.ty()?;
        same_dims(xt, yt)?;
        if !(0..=2).contains(&algo) || !(0..=1).contains(&mode) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        softmax_launch(&format!("softmax_{}", t.sfx()), t, mode, algo, &[xt, yt], &[x as u64, y as u64], scal(t, alpha)?, scal(t, beta)?)
    }
    fn cudnnSoftmaxBackward(h: *mut Handle, algo: c_int, mode: c_int, alpha: *const c_void, yd: cudnnTensorDescriptor_t, y: *const c_void, dyd: cudnnTensorDescriptor_t, dy: *const c_void, beta: *const c_void, dxd: cudnnTensorDescriptor_t, dx: *mut c_void) {
        handle(h)?;
        let (yt, dyt, dxt) = (tensor(yd)?, tensor(dyd)?, tensor(dxd)?);
        let t = dxt.ty()?;
        same_dims(yt, dxt)?;
        same_dims(dyt, dxt)?;
        if !(0..=2).contains(&algo) || !(0..=1).contains(&mode) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        softmax_launch(&format!("softmax_bwd_{}", t.sfx()), t, mode, algo, &[yt, dyt, dxt], &[y as u64, dy as u64, dx as u64], scal(t, alpha)?, scal(t, beta)?)
    }
}

/// A softmax kernel over rows: instance mode (0) the dims after n, channel mode (1) dim 1 (c) for each n and
/// spatial position
unsafe fn softmax_launch(name: &str, t: Ty, mode: c_int, algo: c_int, ts: &[&Tensor], ps: &[u64], alpha: f64,
                         beta: f64) -> R {
    let last = ts[ts.len() - 1];
    let nd = last.nd;
    let is_red = |j: usize| if mode == 0 { j >= 1 } else { j == 1 };
    let (mut kd, mut rd) = (Vec::new(), Vec::new());
    let mut ks: Vec<Vec<i32>> = vec![Vec::new(); 3];
    let mut rs: Vec<Vec<i32>> = vec![Vec::new(); 3];
    for j in 0..nd {
        let (d, s) = if is_red(j) { (&mut rd, &mut rs) } else { (&mut kd, &mut ks) };
        d.push(last.dims[j]);
        for o in 0..3 {
            s[o].push(ts.get(o).map_or(0, |x| x.strides[j]));
        }
    }
    let (kd, ks) = simplify(&kd, &ks);
    let (rd, rs) = simplify(&rd, &rs);
    let m = i32n(kd.iter().map(|&v| v as u64).product())?;
    let l = i32n(rd.iter().map(|&v| v as u64).product())?;
    let tbl = table(&red_table(&kd, &ks, &rd, &rs))?;
    let block = (l.max(1) as u32).next_power_of_two().clamp(32, 256);
    let mut args = vec![i32a(m), i32a(kd.len() as i32), i32a(rd.len() as i32), i32a(l), ptr(tbl.0), i32a(algo)];
    args.extend(ps.iter().map(|&p| ptr(p)));
    args.extend([t.arg(alpha), t.arg(beta), i32a((beta != 0.0) as i32)]);
    launch(name, [(m as u32).min(4096), 1, 1], [block, 1, 1], &args)
}

// ===================================================================================================== pooling

unsafe fn pooling<'a>(d: cudnnPoolingDescriptor_t) -> Result<&'a mut Pooling, cudnnStatus_t> {
    d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)
}

fn pool_out(p: &Pooling, x: &Tensor) -> Result<Vec<i32>, cudnnStatus_t> {
    if x.nd != p.nsp + 2 {
        return Err(fail(format!("pooling of {} spatial dims on a {}-dim tensor", p.nsp, x.nd), CUDNN_STATUS_BAD_PARAM));
    }
    let mut o = vec![x.dims[0], x.dims[1]];
    for j in 0..p.nsp {
        o.push(1 + (x.dims[2 + j] + 2 * p.pad[j] - p.win[j]) / p.stride[j]);
    }
    Ok(o)
}

/// The pooling table (dnn/gen_kernels.py pool_params) for x and y (and dy, dx)
fn pool_table(p: &Pooling, x: &Tensor, y: &Tensor, dy: Option<&Tensor>, dx: Option<&Tensor>) -> Result<Vec<i32>, cudnnStatus_t> {
    let (xd, xs) = x.view5()?;
    let (yd, ys) = y.view5()?;
    let off = 3 - p.nsp;
    let (mut win, mut pad, mut st) = ([1; 3], [0; 3], [1; 3]);
    for j in 0..p.nsp {
        win[off + j] = p.win[j];
        pad[off + j] = p.pad[j];
        st[off + j] = p.stride[j];
    }
    let mut v = xd.to_vec();
    v.extend_from_slice(&yd[2..]);
    v.extend_from_slice(&xs);
    v.extend_from_slice(&ys);
    v.extend_from_slice(&win);
    v.extend_from_slice(&pad);
    v.extend_from_slice(&st);
    v.extend_from_slice(&dy.map_or(Ok(ys), |t| t.view5().map(|v| v.1))?);
    v.extend_from_slice(&dx.map_or(Ok(xs), |t| t.view5().map(|v| v.1))?);
    // magic divisors (gen_kernels.py POOL_DIVS): C D H W, oD oH oW, the strides
    for d in [xd[1], xd[2], xd[3], xd[4], yd[2], yd[3], yd[4], st[0], st[1], st[2]] {
        let (m, l) = magic(d);
        v.extend_from_slice(&[m as i32, l]);
    }
    Ok(v)
}

entry! {
    fn cudnnCreatePoolingDescriptor(d: *mut cudnnPoolingDescriptor_t) {
        create(d, Pooling { mode: 0, nan: 0, nsp: 2, win: [1; 3], pad: [0; 3], stride: [1; 3] })
    }
    fn cudnnDestroyPoolingDescriptor(d: cudnnPoolingDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetPooling2dDescriptor(d: cudnnPoolingDescriptor_t, mode: c_int, nan: c_int, wh: c_int, ww: c_int, ph: c_int, pw: c_int, sh: c_int, sw: c_int) {
        let p = pooling(d)?;
        if !(0..=3).contains(&mode) || wh <= 0 || ww <= 0 || ph < 0 || pw < 0 || sh <= 0 || sw <= 0 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        *p = Pooling { mode, nan, nsp: 2, win: [wh, ww, 1], pad: [ph, pw, 0], stride: [sh, sw, 1] };
        Ok(())
    }
    fn cudnnSetPoolingNdDescriptor(d: cudnnPoolingDescriptor_t, mode: c_int, nan: c_int, nd: c_int, win: *const c_int, pad: *const c_int, stride: *const c_int) {
        let p = pooling(d)?;
        if !(0..=3).contains(&mode) || !(1..=3).contains(&nd) || win.is_null() || pad.is_null() || stride.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let n = nd as usize;
        let (w, pd, s) = (std::slice::from_raw_parts(win, n), std::slice::from_raw_parts(pad, n), std::slice::from_raw_parts(stride, n));
        if w.iter().any(|&v| v <= 0) || pd.iter().any(|&v| v < 0) || s.iter().any(|&v| v <= 0) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        *p = Pooling { mode, nan, nsp: n, win: [1; 3], pad: [0; 3], stride: [1; 3] };
        p.win[..n].copy_from_slice(w);
        p.pad[..n].copy_from_slice(pd);
        p.stride[..n].copy_from_slice(s);
        Ok(())
    }
    fn cudnnGetPooling2dDescriptor(d: cudnnPoolingDescriptor_t, mode: *mut c_int, nan: *mut c_int, wh: *mut c_int, ww: *mut c_int, ph: *mut c_int, pw: *mut c_int, sh: *mut c_int, sw: *mut c_int) {
        let p = pooling(d)?;
        for (o, v) in [(mode, p.mode), (nan, p.nan), (wh, p.win[0]), (ww, p.win[1]), (ph, p.pad[0]), (pw, p.pad[1]),
                       (sh, p.stride[0]), (sw, p.stride[1])] {
            out(o, v)?;
        }
        Ok(())
    }
    fn cudnnGetPoolingNdDescriptor(d: cudnnPoolingDescriptor_t, req: c_int, mode: *mut c_int, nan: *mut c_int, nd: *mut c_int, win: *mut c_int, pad: *mut c_int, stride: *mut c_int) {
        let p = pooling(d)?;
        out(mode, p.mode)?;
        out(nan, p.nan)?;
        out(nd, p.nsp as c_int)?;
        for j in 0..(req.max(0) as usize).min(p.nsp) {
            for (o, v) in [(win, p.win[j]), (pad, p.pad[j]), (stride, p.stride[j])] {
                if !o.is_null() {
                    *o.add(j) = v;
                }
            }
        }
        Ok(())
    }
    fn cudnnGetPooling2dForwardOutputDim(d: cudnnPoolingDescriptor_t, xd: cudnnTensorDescriptor_t, n: *mut c_int, c: *mut c_int, h: *mut c_int, w: *mut c_int) {
        let o = pool_out(pooling(d)?, tensor(xd)?)?;
        if o.len() != 4 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        for (p, v) in [(n, o[0]), (c, o[1]), (h, o[2]), (w, o[3])] {
            out(p, v)?;
        }
        Ok(())
    }
    fn cudnnGetPoolingNdForwardOutputDim(d: cudnnPoolingDescriptor_t, xd: cudnnTensorDescriptor_t, nd: c_int, o: *mut c_int) {
        let dims = pool_out(pooling(d)?, tensor(xd)?)?;
        if nd as usize != dims.len() || o.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        std::ptr::copy_nonoverlapping(dims.as_ptr(), o, dims.len());
        Ok(())
    }
    fn cudnnPoolingForward(h: *mut Handle, pd: cudnnPoolingDescriptor_t, alpha: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, beta: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void) {
        handle(h)?;
        let p = pooling(pd)?;
        let (xt, yt) = (tensor(xd)?, tensor(yd)?);
        let t = yt.ty()?;
        if xt.ty()? != t || pool_out(p, xt)? != yt.dims() {
            return Err(fail(format!("PoolingForward: y dims {:?}, expected {:?}", yt.dims(), pool_out(p, xt)?), CUDNN_STATUS_BAD_PARAM));
        }
        let tb = table(&pool_table(p, xt, yt, None, None)?)?;
        let n = i32n(yt.count())?;
        let be = scal(t, beta)?;
        launch1(&format!("pool_{}", t.sfx()), n as u64, &[
            i32a(n), ptr(tb.0), i32a(p.mode), ptr(x as u64), ptr(y as u64), t.arg(scal(t, alpha)?), t.arg(be), i32a((be != 0.0) as i32),
        ])
    }
    fn cudnnPoolingBackward(h: *mut Handle, pd: cudnnPoolingDescriptor_t, alpha: *const c_void, yd: cudnnTensorDescriptor_t, _y: *const c_void, dyd: cudnnTensorDescriptor_t, dy: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, beta: *const c_void, dxd: cudnnTensorDescriptor_t, dx: *mut c_void) {
        handle(h)?;
        let p = pooling(pd)?;
        let (yt, dyt, xt, dxt) = (tensor(yd)?, tensor(dyd)?, tensor(xd)?, tensor(dxd)?);
        let t = dxt.ty()?;
        same_dims(xt, dxt)?;
        same_dims(yt, dyt)?;
        if pool_out(p, xt)? != yt.dims() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let tb = table(&pool_table(p, xt, yt, Some(dyt), Some(dxt))?)?;
        let n = i32n(dxt.count())?;
        let be = scal(t, beta)?;
        launch1(&format!("pool_bwd_{}", t.sfx()), n as u64, &[
            i32a(n), ptr(tb.0), i32a(p.mode), ptr(x as u64), ptr(dy as u64), ptr(dx as u64), t.arg(scal(t, alpha)?), t.arg(be), i32a((be != 0.0) as i32),
        ])
    }
}

// ================================================================================================== reductions

entry! {
    fn cudnnCreateReduceTensorDescriptor(d: *mut cudnnReduceTensorDescriptor_t) {
        create(d, ReduceD { op: 0, dt: DATA_FLOAT, nan: 0, indices: 0, itype: 0 })
    }
    fn cudnnDestroyReduceTensorDescriptor(d: cudnnReduceTensorDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetReduceTensorDescriptor(d: cudnnReduceTensorDescriptor_t, op: c_int, dt: c_int, nan: c_int, indices: c_int, itype: c_int) {
        let r = d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        if !(0..=8).contains(&op) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        *r = ReduceD { op, dt, nan, indices, itype };
        Ok(())
    }
    fn cudnnGetReduceTensorDescriptor(d: cudnnReduceTensorDescriptor_t, op: *mut c_int, dt: *mut c_int, nan: *mut c_int, indices: *mut c_int, itype: *mut c_int) {
        let r = d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        for (p, v) in [(op, r.op), (dt, r.dt), (nan, r.nan), (indices, r.indices), (itype, r.itype)] {
            out(p, v)?;
        }
        Ok(())
    }
    fn cudnnGetReductionIndicesSize(h: *mut Handle, rd: cudnnReduceTensorDescriptor_t, _ad: cudnnTensorDescriptor_t, cd: cudnnTensorDescriptor_t, size: *mut usize) {
        handle(h)?;
        let r = rd.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        let n = if r.indices != 0 && matches!(r.op, 2..=4) { tensor(cd)?.count() * 4 } else { 0 };
        out(size, n as usize)
    }
    fn cudnnGetReductionWorkspaceSize(h: *mut Handle, rd: cudnnReduceTensorDescriptor_t, _ad: cudnnTensorDescriptor_t, _cd: cudnnTensorDescriptor_t, size: *mut usize) {
        handle(h)?;
        rd.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        out(size, 0)
    }
    fn cudnnReduceTensor(h: *mut Handle, rd: cudnnReduceTensorDescriptor_t, indices: *mut c_void, isize: usize, _ws: *mut c_void, _wss: usize, alpha: *const c_void, ad: cudnnTensorDescriptor_t, a: *const c_void, beta: *const c_void, cd: cudnnTensorDescriptor_t, c: *mut c_void) {
        handle(h)?;
        let r = rd.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        let (at, ct) = (tensor(ad)?, tensor(cd)?);
        let t = ct.ty()?;
        if at.ty()? != t || at.nd != ct.nd {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let want = r.indices != 0 && matches!(r.op, 2..=4);
        if want {
            if r.itype != 0 {
                return Err(fail("ReduceTensor: only 32-bit indices", CUDNN_STATUS_NOT_SUPPORTED));
            }
            if indices.is_null() || (isize as u64) < ct.count() * 4 {
                return Err(CUDNN_STATUS_BAD_PARAM);
            }
        }
        reduce_tensor(r.op, at, a as u64, ct, c as u64, if want { Some(indices as u64) } else { None }, scal(t, alpha)?, scal(t, beta)?)
    }
}

// ========================================================================================= batch normalization

/// (kept dims with x's strides and the parameters' (packed) strides, reduced dims with x's strides) of a batch
/// normalization: spatial (mode 1, 2) one parameter a channel, per activation (0) one an element of an image
fn bn_split(mode: c_int, x: &Tensor) -> Result<(Vec<i32>, Vec<i32>, Vec<i32>, Vec<i32>, Vec<i32>), cudnnStatus_t> {
    if !(0..=2).contains(&mode) || x.nd < 3 {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    let (mut kd, mut ks, mut rd, mut rs) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for j in 0..x.nd {
        let kept = if mode == 0 { j >= 1 } else { j == 1 };
        if kept {
            kd.push(x.dims[j]);
            ks.push(x.strides[j]);
        } else {
            rd.push(x.dims[j]);
            rs.push(x.strides[j]);
        }
    }
    let pk = packed_strides(&kd, false)[..kd.len()].to_vec();
    Ok((kd, ks, pk, rd, rs))
}

/// parameter strides over all of x's dims (0 on the reduced ones)
fn bn_pstrides(mode: c_int, x: &Tensor, pk: &[i32]) -> Vec<i32> {
    let mut v = Vec::new();
    let mut k = 0;
    for j in 0..x.nd {
        let kept = if mode == 0 { j >= 1 } else { j == 1 };
        if kept {
            v.push(pk[k]);
            k += 1;
        } else {
            v.push(0);
        }
    }
    v
}

/// y = alpha (scale (x - mean) inv + bias) + beta y; var_is_inv: `var` holds 1 / sqrt(var + eps) already
unsafe fn bn_apply(t: Ty, mode: c_int, x: &Tensor, xp: u64, y: &Tensor, yp: u64, scale: u64, bias: u64, mean: u64,
                   var: u64, var_is_inv: bool, eps: f64, alpha: f64, beta: f64) -> R {
    let (_, _, pk, _, _) = bn_split(mode, x)?;
    let ps = bn_pstrides(mode, x, &pk);
    let (d, s) = simplify(x.dims(), &[x.strides().to_vec(), y.strides().to_vec(), ps]);
    let n = i32n(d.iter().map(|&v| v as u64).product())?;
    let tbl = table(&ew_table(&d, &s))?;
    launch1(&format!("bn_apply_{}", t.sfx()), n as u64, &[
        i32a(n), i32a(d.len() as i32), ptr(tbl.0), ptr(xp), ptr(yp), ptr(scale), ptr(bias), ptr(mean), ptr(var),
        i32a(var_is_inv as i32), t.arg(eps), t.arg(alpha), t.arg(beta), i32a((beta != 0.0) as i32),
    ])
}

/// mean and (biased) variance per parameter into the compute-type buffers
unsafe fn bn_stats(t: Ty, mode: c_int, x: &Tensor, xp: u64, mean: u64, var: u64) -> Result<u64, cudnnStatus_t> {
    let (kd, ks, pk, rd, rs) = bn_split(mode, x)?;
    let pt = t.param();
    let zk = vec![0; kd.len()];
    let zr = vec![0; rd.len()];
    let r = Red { kept: &kd, ka: &ks, kb: &zk, ko: &pk, red: &rd, ra: &rs, rb: &zr, pre: 0, rop: 0, post: 1 };
    reduce(t, pt, &r, xp, 0, 0, mean, None, 1.0, 0.0)?;
    let r = Red { pre: 1, ..r };
    reduce(t, pt, &r, xp, 0, mean, var, None, 1.0, 0.0)?;
    Ok(rd.iter().map(|&v| v as u64).product())
}

fn param_count(mode: c_int, x: &Tensor) -> Result<u64, cudnnStatus_t> {
    Ok(bn_split(mode, x)?.0.iter().map(|&v| v as u64).product())
}

unsafe fn bn_forward_training(mode: c_int, alpha: f64, beta: f64, x: &Tensor, xp: u64, y: &Tensor, yp: u64,
                              scale: u64, bias: u64, factor: f64, rmean: u64, rvar: u64, eps: f64, smean: u64,
                              sinv: u64) -> R {
    let t = x.ty()?;
    same_dims(x, y)?;
    let pt = t.param();
    let p = param_count(mode, x)?;
    let mean = tmp(p * pt.size())?;
    let var = tmp(p * pt.size())?;
    let inv = tmp(p * pt.size())?;
    let l = bn_stats(t, mode, x, xp, mean.0, var.0)?;
    let run = rmean != 0 && rvar != 0;
    let pn = i32n(p)?;
    // the mean and inverse deviation go to the caller's saved buffers when given (bn_apply reads them there)
    let (sm, si) = if smean != 0 && sinv != 0 { (smean, sinv) } else { (mean.0, inv.0) };
    launch1(&format!("bn_fin_{}", pt.sfx()), p, &[
        i32a(pn), ptr(mean.0), ptr(var.0), i32a(1), ptr(sm), ptr(si), i32a(run as i32),
        ptr(if run { rmean } else { mean.0 }), ptr(if run { rvar } else { var.0 }), pt.arg(factor), pt.arg(eps),
        pt.arg(l as f64),
    ])?;
    bn_apply(t, mode, x, xp, y, yp, scale, bias, sm, si, true, eps, alpha, beta)
}

unsafe fn bn_backward(mode: c_int, ad: f64, bd: f64, ap: f64, bp: f64, x: &Tensor, xp: u64, dy: &Tensor, dyp: u64,
                      dx: &Tensor, dxp: u64, scale: u64, dscale: u64, dbias: u64, eps: f64, smean: u64, sinv: u64) -> R {
    let t = x.ty()?;
    same_dims(x, dy)?;
    same_dims(x, dx)?;
    let pt = t.param();
    let p = param_count(mode, x)?;
    let pn = i32n(p)?;
    let (kd, ks, pk, rd, rs) = bn_split(mode, x)?;
    let (_, dks, _, _, drs) = bn_split(mode, dy)?;
    let l: u64 = rd.iter().map(|&v| v as u64).product();
    // the saved mean and inverse deviation, or computed again
    let mkeep;
    let ikeep;
    let (mean, inv) = if smean != 0 && sinv != 0 {
        (smean, sinv)
    } else {
        mkeep = tmp(p * pt.size())?;
        ikeep = tmp(p * pt.size())?;
        let var = tmp(p * pt.size())?;
        bn_stats(t, mode, x, xp, mkeep.0, var.0)?;
        launch1(&format!("bn_fin_{}", pt.sfx()), p, &[
            i32a(pn), ptr(mkeep.0), ptr(var.0), i32a(1), ptr(mkeep.0), ptr(ikeep.0), i32a(0), ptr(mkeep.0), ptr(var.0),
            pt.arg(0.0), pt.arg(eps), pt.arg(l as f64),
        ])?;
        (mkeep.0, ikeep.0)
    };
    let s1 = tmp(p * pt.size())?;
    let s2 = tmp(p * pt.size())?;
    let r = Red { kept: &kd, ka: &dks, kb: &ks, ko: &pk, red: &rd, ra: &drs, rb: &rs, pre: 0, rop: 0, post: 0 };
    reduce(t, pt, &r, dyp, xp, 0, s1.0, None, 1.0, 0.0)?;
    let r = Red { pre: 2, ..r };
    reduce(t, pt, &r, dyp, xp, mean, s2.0, None, 1.0, 0.0)?;
    let ps = bn_pstrides(mode, x, &pk);
    let (d, s) = simplify(x.dims(), &[x.strides().to_vec(), dy.strides().to_vec(), dx.strides().to_vec(), ps]);
    let n = i32n(d.iter().map(|&v| v as u64).product())?;
    let tbl = table(&ew_table(&d, &s))?;
    launch1(&format!("bn_bwd_{}", t.sfx()), n as u64, &[
        i32a(n), i32a(d.len() as i32), ptr(tbl.0), ptr(xp), ptr(dyp), ptr(dxp), ptr(scale), ptr(mean), ptr(inv),
        ptr(s1.0), ptr(s2.0), t.arg(l as f64), t.arg(ad), t.arg(bd), i32a((bd != 0.0) as i32),
    ])?;
    launch1(&format!("bn_dparam_{}", pt.sfx()), p, &[
        i32a(pn), ptr(s1.0), ptr(s2.0), ptr(inv), ptr(dscale), ptr(dbias), pt.arg(ap), pt.arg(bp), i32a((bp != 0.0) as i32),
    ])
}

entry! {
    fn cudnnDeriveBNTensorDescriptor(dd: cudnnTensorDescriptor_t, xd: cudnnTensorDescriptor_t, mode: c_int) {
        let x = tensor(xd)?.clone();
        let (kd, _, _, _, _) = bn_split(mode, &x)?;
        let mut dims = vec![1; x.nd];
        if mode == 0 {
            dims[1..].copy_from_slice(&kd);
        } else {
            dims[1] = kd[0];
        }
        let s = packed_strides(&dims, false);
        let dt = if x.dt == DATA_HALF { DATA_FLOAT } else { x.dt };
        set_tensor(dd, dt, &dims, &s[..x.nd])
    }
    fn cudnnBatchNormalizationForwardInference(h: *mut Handle, mode: c_int, alpha: *const c_void, beta: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void, _bnd: cudnnTensorDescriptor_t, scale: *const c_void, bias: *const c_void, mean: *const c_void, var: *const c_void, eps: c_double) {
        handle(h)?;
        let (xt, yt) = (tensor(xd)?, tensor(yd)?);
        let t = xt.ty()?;
        same_dims(xt, yt)?;
        bn_apply(t, mode, xt, x as u64, yt, y as u64, scale as u64, bias as u64, mean as u64, var as u64, false, eps, scal(t, alpha)?, scal(t, beta)?)
    }
    fn cudnnBatchNormalizationForwardTraining(h: *mut Handle, mode: c_int, alpha: *const c_void, beta: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void, _bnd: cudnnTensorDescriptor_t, scale: *const c_void, bias: *const c_void, factor: c_double, rmean: *mut c_void, rvar: *mut c_void, eps: c_double, smean: *mut c_void, sinv: *mut c_void) {
        handle(h)?;
        let xt = tensor(xd)?;
        let t = xt.ty()?;
        bn_forward_training(mode, scal(t, alpha)?, scal(t, beta)?, xt, x as u64, tensor(yd)?, y as u64, scale as u64, bias as u64, factor, rmean as u64, rvar as u64, eps, smean as u64, sinv as u64)
    }
    fn cudnnBatchNormalizationBackward(h: *mut Handle, mode: c_int, ad: *const c_void, bd: *const c_void, ap: *const c_void, bp: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, dyd: cudnnTensorDescriptor_t, dy: *const c_void, dxd: cudnnTensorDescriptor_t, dx: *mut c_void, _bnd: cudnnTensorDescriptor_t, scale: *const c_void, dscale: *mut c_void, dbias: *mut c_void, eps: c_double, smean: *const c_void, sinv: *const c_void) {
        handle(h)?;
        let xt = tensor(xd)?;
        let t = xt.ty()?;
        bn_backward(mode, scal(t, ad)?, scal(t, bd)?, scal(t, ap)?, scal(t, bp)?, xt, x as u64, tensor(dyd)?, dy as u64, tensor(dxd)?, dx as u64, scale as u64, dscale as u64, dbias as u64, eps, smean as u64, sinv as u64)
    }
    fn cudnnGetBatchNormalizationForwardTrainingExWorkspaceSize(h: *mut Handle, _mode: c_int, _ops: c_int, _xd: cudnnTensorDescriptor_t, _zd: cudnnTensorDescriptor_t, _yd: cudnnTensorDescriptor_t, _bnd: cudnnTensorDescriptor_t, _ad: cudnnActivationDescriptor_t, size: *mut usize) {
        handle(h)?;
        out(size, 0)
    }
    fn cudnnGetBatchNormalizationBackwardExWorkspaceSize(h: *mut Handle, _mode: c_int, _ops: c_int, _xd: cudnnTensorDescriptor_t, _yd: cudnnTensorDescriptor_t, _dyd: cudnnTensorDescriptor_t, _dzd: cudnnTensorDescriptor_t, _dxd: cudnnTensorDescriptor_t, _bnd: cudnnTensorDescriptor_t, _ad: cudnnActivationDescriptor_t, size: *mut usize) {
        handle(h)?;
        out(size, 0)
    }
    fn cudnnGetBatchNormalizationTrainingExReserveSpaceSize(h: *mut Handle, _mode: c_int, _ops: c_int, _ad: cudnnActivationDescriptor_t, _xd: cudnnTensorDescriptor_t, size: *mut usize) {
        handle(h)?;
        out(size, 0)
    }
    fn cudnnBatchNormalizationForwardTrainingEx(h: *mut Handle, mode: c_int, ops: c_int, alpha: *const c_void, beta: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, _zd: cudnnTensorDescriptor_t, _z: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void, _bnd: cudnnTensorDescriptor_t, scale: *const c_void, bias: *const c_void, factor: c_double, rmean: *mut c_void, rvar: *mut c_void, eps: c_double, smean: *mut c_void, sinv: *mut c_void, _ad: cudnnActivationDescriptor_t, _ws: *mut c_void, _wss: usize, _rs: *mut c_void, _rss: usize) {
        handle(h)?;
        if ops != 0 {
            return Err(fail("BatchNormalizationForwardTrainingEx: only CUDNN_BATCHNORM_OPS_BN", CUDNN_STATUS_NOT_SUPPORTED));
        }
        let xt = tensor(xd)?;
        let t = xt.ty()?;
        bn_forward_training(mode, scal(t, alpha)?, scal(t, beta)?, xt, x as u64, tensor(yd)?, y as u64, scale as u64, bias as u64, factor, rmean as u64, rvar as u64, eps, smean as u64, sinv as u64)
    }
    fn cudnnBatchNormalizationBackwardEx(h: *mut Handle, mode: c_int, ops: c_int, ad: *const c_void, bd: *const c_void, ap: *const c_void, bp: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, _yd: cudnnTensorDescriptor_t, _y: *const c_void, dyd: cudnnTensorDescriptor_t, dy: *const c_void, _dzd: cudnnTensorDescriptor_t, _dz: *mut c_void, dxd: cudnnTensorDescriptor_t, dx: *mut c_void, _bnd: cudnnTensorDescriptor_t, scale: *const c_void, _bias: *const c_void, dscale: *mut c_void, dbias: *mut c_void, eps: c_double, smean: *const c_void, sinv: *const c_void, _act: cudnnActivationDescriptor_t, _ws: *mut c_void, _wss: usize, _rs: *mut c_void, _rss: usize) {
        handle(h)?;
        if ops != 0 {
            return Err(fail("BatchNormalizationBackwardEx: only CUDNN_BATCHNORM_OPS_BN", CUDNN_STATUS_NOT_SUPPORTED));
        }
        let xt = tensor(xd)?;
        let t = xt.ty()?;
        bn_backward(mode, scal(t, ad)?, scal(t, bd)?, scal(t, ap)?, scal(t, bp)?, xt, x as u64, tensor(dyd)?, dy as u64, tensor(dxd)?, dx as u64, scale as u64, dscale as u64, dbias as u64, eps, smean as u64, sinv as u64)
    }
}

// ===================================================================================================== dropout

const DROPOUT_STATES: usize = 64;

unsafe fn dropout_launch(d: &Dropout, bwd: bool, x: &Tensor, xp: u64, y: &Tensor, yp: u64, reserve: u64, rsize: usize,
                         call: u32) -> R {
    let t = x.ty()?;
    same_dims(x, y)?;
    let n = x.count();
    if reserve == 0 || (rsize as u64) < n {
        return Err(fail(format!("dropout: reserve space of {rsize} bytes for {n} elements"), CUDNN_STATUS_BAD_PARAM));
    }
    // the reserve's index is the element's linear index over x's dims, which merging dims keeps
    let (dd, s) = simplify(x.dims(), &[x.strides().to_vec(), y.strides().to_vec()]);
    let tbl = table(&ew_table(&dd, &s))?;
    let p = d.p.clamp(0.0, 1.0) as f64;
    let scale = if p < 1.0 { 1.0 / (1.0 - p) } else { 0.0 };
    let thresh = (p * (1u64 << 24) as f64).round() as u32;
    let ni = i32n(n)?;
    launch1(&format!("dropout_{}", t.sfx()), n, &[
        i32a(ni), i32a(dd.len() as i32), ptr(tbl.0), i32a(bwd as i32), ptr(xp), ptr(yp), ptr(reserve),
        i32a(d.seed as u32 as i32), i32a((d.seed >> 32) as u32 as i32), i32a(call as i32), i32a(thresh as i32), t.arg(scale),
    ])
}

entry! {
    fn cudnnCreateDropoutDescriptor(d: *mut cudnnDropoutDescriptor_t) {
        create(d, Dropout { p: 0.0, states: std::ptr::null_mut(), seed: 0, calls: 0 })
    }
    fn cudnnDestroyDropoutDescriptor(d: cudnnDropoutDescriptor_t) {
        destroy(d)
    }
    fn cudnnDropoutGetStatesSize(h: *mut Handle, size: *mut usize) {
        handle(h)?;
        out(size, DROPOUT_STATES)
    }
    fn cudnnDropoutGetReserveSpaceSize(xd: cudnnTensorDescriptor_t, size: *mut usize) {
        out(size, (tensor(xd)?.count() as usize).max(1).next_multiple_of(16))
    }
    fn cudnnSetDropoutDescriptor(d: cudnnDropoutDescriptor_t, h: *mut Handle, p: c_float, states: *mut c_void, ssize: usize, seed: u64) {
        handle(h)?;
        let dd = d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        if !(0.0..=1.0).contains(&p) || (!states.is_null() && ssize < DROPOUT_STATES) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        *dd = Dropout { p, states, seed, calls: 0 };
        Ok(())
    }
    fn cudnnRestoreDropoutDescriptor(d: cudnnDropoutDescriptor_t, h: *mut Handle, p: c_float, states: *mut c_void, _ssize: usize, seed: u64) {
        handle(h)?;
        let dd = d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        *dd = Dropout { p, states, seed, calls: dd.calls };
        Ok(())
    }
    fn cudnnGetDropoutDescriptor(d: cudnnDropoutDescriptor_t, h: *mut Handle, p: *mut c_float, states: *mut *mut c_void, seed: *mut u64) {
        handle(h)?;
        let dd = d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        out(p, dd.p)?;
        if !states.is_null() {
            *states = dd.states;
        }
        out(seed, dd.seed)
    }
    fn cudnnDropoutForward(h: *mut Handle, d: cudnnDropoutDescriptor_t, xd: cudnnTensorDescriptor_t, x: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void, reserve: *mut c_void, rsize: usize) {
        handle(h)?;
        let dd = d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        let call = dd.calls;
        dd.calls = dd.calls.wrapping_add(1);
        dropout_launch(dd, false, tensor(xd)?, x as u64, tensor(yd)?, y as u64, reserve as u64, rsize, call)
    }
    fn cudnnDropoutBackward(h: *mut Handle, d: cudnnDropoutDescriptor_t, dyd: cudnnTensorDescriptor_t, dy: *const c_void, dxd: cudnnTensorDescriptor_t, dx: *mut c_void, reserve: *mut c_void, rsize: usize) {
        handle(h)?;
        let dd = d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        dropout_launch(dd, true, tensor(dyd)?, dy as u64, tensor(dxd)?, dx as u64, reserve as u64, rsize, 0)
    }
}

// ========================================================================================================= LRN

/// LRN's table (gen_kernels.py LRN_NAMES): N C D H W, x y dy dx strides, magic divisors of C D H W
fn lrn_table(x: &Tensor, y: &Tensor, dy: &Tensor, dx: &Tensor) -> Result<Vec<i32>, cudnnStatus_t> {
    let (d, _) = x.view5()?;
    let mut v = d.to_vec();
    for t in [x, y, dy, dx] {
        v.extend_from_slice(&t.view5()?.1);
    }
    for j in 1..5 {
        let (m, l) = magic(d[j]);
        v.extend_from_slice(&[m as i32, l]);
    }
    Ok(v)
}

/// (width, look-behind, alpha / width, beta, k): the window of channel c is [c - lb, c - lb + width)
fn lrn_args(l: &Lrn, t: Ty) -> [Arg<'static>; 5] {
    let w = l.n as i32;
    [i32a(w), i32a((w - 1) / 2), t.arg(l.alpha / w as f64), t.arg(l.beta), t.arg(l.k)]
}

entry! {
    fn cudnnLRNCrossChannelForward(h: *mut Handle, d: cudnnLRNDescriptor_t, mode: c_int, alpha: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, beta: *const c_void, yd: cudnnTensorDescriptor_t, y: *mut c_void) {
        handle(h)?;
        let l = d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        let (xt, yt) = (tensor(xd)?, tensor(yd)?);
        let t = xt.ty()?;
        if mode != 0 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        if yt.ty()? != t || xt.nd < 4 {
            return Err(fail("LRNCrossChannelForward: x and y of one type, 4 or 5 dims", CUDNN_STATUS_BAD_PARAM));
        }
        same_dims(xt, yt)?;
        let tb = table(&lrn_table(xt, yt, yt, xt)?)?;
        let n = i32n(xt.count())?;
        let be = scal(t, beta)?;
        let [a0, a1, a2, a3, a4] = lrn_args(l, t);
        launch1(&format!("lrn_fwd_{}", t.sfx()), n as u64, &[
            i32a(n), ptr(tb.0), a0, a1, a2, a3, a4, ptr(x as u64), ptr(y as u64), t.arg(scal(t, alpha)?), t.arg(be),
            i32a((be != 0.0) as i32),
        ])
    }
    fn cudnnLRNCrossChannelBackward(h: *mut Handle, d: cudnnLRNDescriptor_t, mode: c_int, alpha: *const c_void, yd: cudnnTensorDescriptor_t, y: *const c_void, dyd: cudnnTensorDescriptor_t, dy: *const c_void, xd: cudnnTensorDescriptor_t, x: *const c_void, beta: *const c_void, dxd: cudnnTensorDescriptor_t, dx: *mut c_void) {
        handle(h)?;
        let l = d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        let (yt, dyt, xt, dxt) = (tensor(yd)?, tensor(dyd)?, tensor(xd)?, tensor(dxd)?);
        let t = xt.ty()?;
        if mode != 0 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        if [&*yt, &*dyt, &*dxt].iter().any(|v| v.ty().ok() != Some(t)) || xt.nd < 4 {
            return Err(fail("LRNCrossChannelBackward: tensors of one type, 4 or 5 dims", CUDNN_STATUS_BAD_PARAM));
        }
        same_dims(xt, yt)?;
        same_dims(xt, dyt)?;
        same_dims(xt, dxt)?;
        let tb = table(&lrn_table(xt, yt, dyt, dxt)?)?;
        let n = i32n(xt.count())?;
        let be = scal(t, beta)?;
        let [a0, a1, a2, a3, a4] = lrn_args(l, t);
        launch1(&format!("lrn_bwd_{}", t.sfx()), n as u64, &[
            i32a(n), ptr(tb.0), a0, a1, a2, a3, a4, ptr(x as u64), ptr(y as u64), ptr(dy as u64), ptr(dx as u64),
            t.arg(scal(t, alpha)?), t.arg(be), i32a((be != 0.0) as i32),
        ])
    }

    fn cudnnCreateLRNDescriptor(d: *mut cudnnLRNDescriptor_t) {
        create(d, Lrn { n: 5, alpha: 1e-4, beta: 0.75, k: 2.0 })
    }
    fn cudnnDestroyLRNDescriptor(d: cudnnLRNDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetLRNDescriptor(d: cudnnLRNDescriptor_t, n: c_uint, alpha: c_double, beta: c_double, k: c_double) {
        let l = d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        if !(1..=16).contains(&n) || k < 1e-5 || beta < 0.01 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        *l = Lrn { n, alpha, beta, k };
        Ok(())
    }
    fn cudnnGetLRNDescriptor(d: cudnnLRNDescriptor_t, n: *mut c_uint, alpha: *mut c_double, beta: *mut c_double, k: *mut c_double) {
        let l = d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        out(n, l.n)?;
        out(alpha, l.alpha)?;
        out(beta, l.beta)?;
        out(k, l.k)
    }
}

mod backend;
mod rnn;
