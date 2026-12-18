//! cuDNN's backend (graph) API: cudnnBackendCreateDescriptor / SetAttribute / GetAttribute / Finalize and
//! cudnnBackendExecute. Enum values follow the MIT-licensed CUDA.jl bindings.
//!
//! A descriptor is a set of attributes (name -> typed elements); descriptors set as attributes of another are
//! copied into it (as cuDNN does), so they may be destroyed afterwards. There is one engine (global index 0),
//! with no knobs and no workspace: heuristics return it for every operation graph it can run, and none for the
//! others. Execution runs the graph's operations one by one in dependency order on the legacy API's code:
//! convolution forward / backward data / backward filter (im2col and cuBLAS GEMM), pointwise operations (the
//! elementwise kernel), matmul (cuBLAS GEMM, batched) and reductions; virtual tensors become temporaries of the
//! graph's data type, by-value tensors a one-element temporary.
#![allow(dead_code)]
use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

// cudnnBackendDescriptorType_t
const D_POINTWISE: c_int = 0;
const D_CONVOLUTION: c_int = 1;
const D_ENGINE: c_int = 2;
const D_ENGINECFG: c_int = 3;
const D_ENGINEHEUR: c_int = 4;
const D_EXECUTION_PLAN: c_int = 5;
const D_OP_CONV_FWD: c_int = 10;
const D_OP_CONV_BWD_FILTER: c_int = 11;
const D_OP_CONV_BWD_DATA: c_int = 12;
const D_OP_POINTWISE: c_int = 13;
const D_OPERATIONGRAPH: c_int = 15;
const D_VARIANT_PACK: c_int = 16;
const D_TENSOR: c_int = 17;
const D_MATMUL: c_int = 18;
const D_OP_MATMUL: c_int = 19;
const D_REDUCTION: c_int = 21;
const D_OP_REDUCTION: c_int = 22;
const D_OP_NORM_FWD: c_int = 29;
const D_OP_NORM_BWD: c_int = 30;
const D_LAST: c_int = 50;

// cudnnBackendAttributeType_t
const T_HANDLE: c_int = 0;
const T_BOOLEAN: c_int = 2;
const T_INT64: c_int = 3;
const T_FLOAT: c_int = 4;
const T_DOUBLE: c_int = 5;
const T_VOID_PTR: c_int = 6;
const T_BACKEND_DESCRIPTOR: c_int = 15;
const T_CHAR: c_int = 24;
const T_FRACTION: c_int = 26;
const T_LAST: c_int = 33;

// cudnnBackendAttributeName_t
const A_POINTWISE_MODE: c_int = 0;
const A_POINTWISE_RELU_LOWER_CLIP: c_int = 3;
const A_POINTWISE_RELU_UPPER_CLIP: c_int = 4;
const A_POINTWISE_RELU_LOWER_CLIP_SLOPE: c_int = 5;
const A_POINTWISE_ELU_ALPHA: c_int = 6;
const A_POINTWISE_SOFTPLUS_BETA: c_int = 7;
const A_POINTWISE_SWISH_BETA: c_int = 8;
const A_POINTWISE_AXIS: c_int = 9;
const A_CONVOLUTION_COMP_TYPE: c_int = 100;
const A_CONVOLUTION_CONV_MODE: c_int = 101;
const A_CONVOLUTION_DILATIONS: c_int = 102;
const A_CONVOLUTION_FILTER_STRIDES: c_int = 103;
const A_CONVOLUTION_POST_PADDINGS: c_int = 104;
const A_CONVOLUTION_PRE_PADDINGS: c_int = 105;
const A_CONVOLUTION_SPATIAL_DIMS: c_int = 106;
const A_ENGINEHEUR_MODE: c_int = 200;
const A_ENGINEHEUR_OPERATION_GRAPH: c_int = 201;
const A_ENGINEHEUR_RESULTS: c_int = 202;
const A_ENGINECFG_ENGINE: c_int = 300;
const A_ENGINECFG_INTERMEDIATE_INFO: c_int = 301;
const A_ENGINECFG_KNOB_CHOICES: c_int = 302;
const A_ENGINECFG_WORKSPACE_SIZE: c_int = 303;
const A_ENGINECFG_SHARED_MEMORY_USED: c_int = 304;
const A_EXECUTION_PLAN_HANDLE: c_int = 400;
const A_EXECUTION_PLAN_ENGINE_CONFIG: c_int = 401;
const A_EXECUTION_PLAN_WORKSPACE_SIZE: c_int = 402;
const A_EXECUTION_PLAN_COMPUTED_INTERMEDIATE_UIDS: c_int = 403;
const A_EXECUTION_PLAN_RUN_ONLY_INTERMEDIATE_UIDS: c_int = 404;
const A_EXECUTION_PLAN_JSON_REPRESENTATION: c_int = 405;
const A_CONV_FWD_ALPHA: c_int = 700; // .. 705: alpha, beta, conv, w, x, y
const A_CONV_BWD_DATA_ALPHA: c_int = 706; // .. 711: alpha, beta, conv, w, dx, dy
const A_CONV_BWD_FILTER_ALPHA: c_int = 712; // .. 717: alpha, beta, conv, dw, x, dy
const A_OP_POINTWISE_PW_DESCRIPTOR: c_int = 750;
const A_OP_POINTWISE_XDESC: c_int = 751;
const A_OP_POINTWISE_BDESC: c_int = 752;
const A_OP_POINTWISE_YDESC: c_int = 753;
const A_OP_POINTWISE_ALPHA1: c_int = 754;
const A_OP_POINTWISE_ALPHA2: c_int = 755;
const A_OP_POINTWISE_DXDESC: c_int = 756;
const A_OP_POINTWISE_DYDESC: c_int = 757;
const A_OP_POINTWISE_TDESC: c_int = 758;
const A_OPERATIONGRAPH_HANDLE: c_int = 800;
const A_OPERATIONGRAPH_OPS: c_int = 801;
const A_OPERATIONGRAPH_ENGINE_GLOBAL_COUNT: c_int = 802;
const A_TENSOR_DATA_TYPE: c_int = 901;
const A_TENSOR_DIMENSIONS: c_int = 902;
const A_TENSOR_STRIDES: c_int = 903;
const A_TENSOR_VECTOR_COUNT: c_int = 904;
const A_TENSOR_UNIQUE_ID: c_int = 906;
const A_TENSOR_IS_VIRTUAL: c_int = 907;
const A_TENSOR_IS_BY_VALUE: c_int = 908;
const A_VARIANT_PACK_UNIQUE_IDS: c_int = 1000;
const A_VARIANT_PACK_DATA_POINTERS: c_int = 1001;
const A_VARIANT_PACK_WORKSPACE: c_int = 1003;
const A_ENGINE_OPERATION_GRAPH: c_int = 1300;
const A_ENGINE_GLOBAL_INDEX: c_int = 1301;
const A_ENGINE_KNOB_INFO: c_int = 1302;
const A_ENGINE_NUMERICAL_NOTE: c_int = 1303;
const A_ENGINE_LAYOUT_INFO: c_int = 1304;
const A_ENGINE_BEHAVIOR_NOTE: c_int = 1305;
const A_OP_MATMUL_ADESC: c_int = 1520;
const A_OP_MATMUL_BDESC: c_int = 1521;
const A_OP_MATMUL_CDESC: c_int = 1522;
const A_OP_MATMUL_DESC: c_int = 1523;
const A_REDUCTION_OPERATOR: c_int = 1600;
// OPERATION_NORM_FWD_* (2000 ..) and OPERATION_NORM_BWD_* (2100 ..)
const A_NORM_FWD_MODE: c_int = 2000;
const A_NORM_FWD_PHASE: c_int = 2001;
const A_NORM_FWD_X: c_int = 2002;
const A_NORM_FWD_MEAN: c_int = 2003;
const A_NORM_FWD_INV_VARIANCE: c_int = 2004;
const A_NORM_FWD_SCALE: c_int = 2005;
const A_NORM_FWD_BIAS: c_int = 2006;
const A_NORM_FWD_EPSILON: c_int = 2007;
const A_NORM_FWD_EXP_AVG_FACTOR: c_int = 2008;
const A_NORM_FWD_IN_RUNNING_MEAN: c_int = 2009;
const A_NORM_FWD_IN_RUNNING_VAR: c_int = 2010;
const A_NORM_FWD_OUT_RUNNING_MEAN: c_int = 2011;
const A_NORM_FWD_OUT_RUNNING_VAR: c_int = 2012;
const A_NORM_FWD_Y: c_int = 2013;
const A_NORM_FWD_PEER_STATS: c_int = 2014;
const A_NORM_BWD_MODE: c_int = 2100;
const A_NORM_BWD_X: c_int = 2101;
const A_NORM_BWD_MEAN: c_int = 2102;
const A_NORM_BWD_INV_VARIANCE: c_int = 2103;
const A_NORM_BWD_DY: c_int = 2104;
const A_NORM_BWD_SCALE: c_int = 2105;
const A_NORM_BWD_EPSILON: c_int = 2106;
const A_NORM_BWD_DSCALE: c_int = 2107;
const A_NORM_BWD_DBIAS: c_int = 2108;
const A_NORM_BWD_DX: c_int = 2109;
const A_NORM_BWD_PEER_STATS: c_int = 2110;
// cudnnBackendNormMode_t
const NORM_LAYER: c_int = 0;
const NORM_INSTANCE: c_int = 1;
const NORM_BATCH: c_int = 2;
const NORM_RMS: c_int = 4;
const A_OP_REDUCTION_XDESC: c_int = 1610;
const A_OP_REDUCTION_YDESC: c_int = 1611;
const A_OP_REDUCTION_DESC: c_int = 1612;

/// The bytes of one element of an attribute type (None: not a type)
fn elem_size(ty: c_int) -> Option<usize> {
    match ty {
        T_HANDLE | T_INT64 | T_DOUBLE | T_VOID_PTR | T_BACKEND_DESCRIPTOR => Some(8),
        T_BOOLEAN | T_CHAR => Some(1),
        T_FRACTION => Some(16),
        // the enums, INT32 and FLOAT
        0..=T_LAST => Some(4),
        _ => None,
    }
}

#[derive(Clone)]
enum Attr {
    Raw { ty: c_int, n: usize, data: Vec<u8> },
    Descs(Vec<Arc<Desc>>),
}

#[derive(Clone)]
pub struct Desc {
    kind: c_int,
    done: bool,
    attrs: BTreeMap<c_int, Attr>,
}
pub type cudnnBackendDescriptor_t = *mut Desc;

fn missing(d: &Desc, a: c_int) -> cudnnStatus_t {
    fail(format!("backend descriptor (type {}): attribute {a} is not set", d.kind), CUDNN_STATUS_BAD_PARAM)
}

impl Desc {
    fn new(kind: c_int) -> Desc {
        Desc { kind, done: false, attrs: BTreeMap::new() }
    }
    fn raw(&self, a: c_int) -> Option<(c_int, usize, &[u8])> {
        match self.attrs.get(&a) {
            Some(Attr::Raw { ty, n, data }) => Some((*ty, *n, data)),
            _ => None,
        }
    }
    fn has(&self, a: c_int) -> bool {
        self.attrs.contains_key(&a)
    }
    fn i64s(&self, a: c_int) -> Result<Vec<i64>, cudnnStatus_t> {
        match self.raw(a) {
            Some((T_INT64, n, d)) => Ok((0..n).map(|j| i64::from_le_bytes(d[8 * j..8 * j + 8].try_into().unwrap())).collect()),
            Some(_) => Err(fail(format!("attribute {a}: INT64 elements expected"), CUDNN_STATUS_BAD_PARAM)),
            None => Err(missing(self, a)),
        }
    }
    fn i64(&self, a: c_int) -> Result<i64, cudnnStatus_t> {
        self.i64s(a)?.first().copied().ok_or_else(|| missing(self, a))
    }
    /// an enum (4 bytes)
    fn e(&self, a: c_int) -> Result<c_int, cudnnStatus_t> {
        match self.raw(a) {
            Some((ty, n, d)) if n >= 1 && elem_size(ty) == Some(4) && ty != T_FLOAT => {
                Ok(c_int::from_le_bytes(d[..4].try_into().unwrap()))
            }
            Some(_) => Err(fail(format!("attribute {a}: an enum expected"), CUDNN_STATUS_BAD_PARAM)),
            None => Err(missing(self, a)),
        }
    }
    /// a FLOAT or DOUBLE scalar, or `def` when not set
    fn f(&self, a: c_int, def: f64) -> Result<f64, cudnnStatus_t> {
        match self.raw(a) {
            Some((T_FLOAT, 1.., d)) => Ok(f32::from_le_bytes(d[..4].try_into().unwrap()) as f64),
            Some((T_DOUBLE, 1.., d)) => Ok(f64::from_le_bytes(d[..8].try_into().unwrap())),
            Some(_) => Err(fail(format!("attribute {a}: FLOAT or DOUBLE expected"), CUDNN_STATUS_BAD_PARAM)),
            None => Ok(def),
        }
    }
    fn boolean(&self, a: c_int) -> bool {
        matches!(self.raw(a), Some((T_BOOLEAN, 1.., d)) if d[0] != 0)
    }
    fn ptrs(&self, a: c_int) -> Result<Vec<u64>, cudnnStatus_t> {
        match self.raw(a) {
            Some((T_VOID_PTR, n, d)) => Ok((0..n).map(|j| u64::from_le_bytes(d[8 * j..8 * j + 8].try_into().unwrap())).collect()),
            Some(_) => Err(fail(format!("attribute {a}: VOID_PTR elements expected"), CUDNN_STATUS_BAD_PARAM)),
            None => Err(missing(self, a)),
        }
    }
    fn descs(&self, a: c_int) -> Result<&[Arc<Desc>], cudnnStatus_t> {
        match self.attrs.get(&a) {
            Some(Attr::Descs(v)) => Ok(v),
            Some(_) => Err(fail(format!("attribute {a}: BACKEND_DESCRIPTOR expected"), CUDNN_STATUS_BAD_PARAM)),
            None => Err(missing(self, a)),
        }
    }
    /// the one descriptor of attribute a, of type `kind`
    fn desc(&self, a: c_int, kind: c_int) -> Result<&Desc, cudnnStatus_t> {
        match self.descs(a)? {
            [d] if d.kind == kind => Ok(d),
            _ => Err(fail(format!("attribute {a}: one descriptor of type {kind} expected"), CUDNN_STATUS_BAD_PARAM)),
        }
    }
    fn opt_desc(&self, a: c_int, kind: c_int) -> Result<Option<&Desc>, cudnnStatus_t> {
        if self.has(a) { self.desc(a, kind).map(Some) } else { Ok(None) }
    }
}

unsafe fn desc<'a>(d: cudnnBackendDescriptor_t) -> Result<&'a mut Desc, cudnnStatus_t> {
    d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM_NULL_POINTER)
}

// ============================================================================================= the operation graph

/// A tensor of the graph: its legacy descriptor (dims and strides as set), unique id and kind
#[derive(Clone)]
struct GTensor {
    t: Tensor,
    uid: i64,
    virt: bool,
    by_value: bool,
}

fn g_tensor(d: &Desc) -> Result<GTensor, cudnnStatus_t> {
    if d.kind != D_TENSOR {
        return Err(fail("a tensor descriptor expected", CUDNN_STATUS_BAD_PARAM));
    }
    let dims = d.i64s(A_TENSOR_DIMENSIONS)?;
    let strides = d.i64s(A_TENSOR_STRIDES)?;
    let nd = dims.len();
    if nd == 0 || nd > DIM_MAX || strides.len() != nd {
        return Err(fail(format!("tensor of {nd} dims and {} strides", strides.len()), CUDNN_STATUS_BAD_PARAM));
    }
    if d.has(A_TENSOR_VECTOR_COUNT) && d.i64(A_TENSOR_VECTOR_COUNT)? != 1 {
        return Err(fail("vectorized tensors are not supported", CUDNN_STATUS_NOT_SUPPORTED));
    }
    let i32_ = |v: i64| i32::try_from(v).map_err(|_| fail("tensor dims beyond 32 bits", CUDNN_STATUS_NOT_SUPPORTED));
    let mut t = Tensor { dt: d.e(A_TENSOR_DATA_TYPE)?, nd, dims: [1; DIM_MAX], strides: [0; DIM_MAX] };
    for j in 0..nd {
        if dims[j] <= 0 || strides[j] < 0 {
            return Err(fail(format!("tensor dims {dims:?} strides {strides:?}"), CUDNN_STATUS_BAD_PARAM));
        }
        t.dims[j] = i32_(dims[j])?;
        t.strides[j] = i32_(strides[j])?;
    }
    Ok(GTensor { t, uid: d.i64(A_TENSOR_UNIQUE_ID)?, virt: d.boolean(A_TENSOR_IS_VIRTUAL), by_value: d.boolean(A_TENSOR_IS_BY_VALUE) })
}

/// A pointwise operation on the elementwise kernel: y = post act(op(al1 a, al2 b)), or a gradient
struct Pw {
    e: Ew,
    a: GTensor,
    b: Option<GTensor>,
    y: GTensor,
}

enum Op {
    ConvFwd { x: GTensor, w: GTensor, y: GTensor, c: Conv, alpha: f64, beta: f64 },
    ConvBwdData { w: GTensor, dy: GTensor, dx: GTensor, c: Conv, alpha: f64, beta: f64 },
    ConvBwdFilter { x: GTensor, dy: GTensor, dw: GTensor, c: Conv, alpha: f64, beta: f64 },
    Pointwise(Pw),
    /// y = the coordinate along `axis`
    GenIndex { axis: usize, y: GTensor },
    /// y = c != 0 ? x : b
    Select { x: GTensor, b: GTensor, c: GTensor, y: GTensor },
    Matmul { a: GTensor, b: GTensor, c: GTensor },
    Reduce { op: c_int, x: GTensor, y: GTensor },
    NormFwd(NormFwd),
    NormBwd(NormBwd),
}

/// A normalization forward: y = (x - mean) inv scale + bias over the dims the statistics have as 1 (layer,
/// instance, batch or RMS norm: RMS without the mean). Training writes mean and inv when given, and batch
/// norm's running averages; batch norm's inference reads mean and inv.
struct NormFwd {
    mode: c_int,
    train: bool,
    x: GTensor,
    y: GTensor,
    mean: Option<GTensor>,
    inv: Option<GTensor>,
    scale: GTensor,
    bias: Option<GTensor>,
    eps: Option<GTensor>,
    factor: Option<GTensor>,
    in_rm: Option<GTensor>,
    in_rv: Option<GTensor>,
    out_rm: Option<GTensor>,
    out_rv: Option<GTensor>,
}

impl NormFwd {
    /// whether mean and inv are inputs (batch norm inference) rather than outputs
    fn stats_in(&self) -> bool {
        !self.train && self.mode == NORM_BATCH
    }
}

/// A normalization backward from the saved mean (none for RMS norm) and inverse deviation
struct NormBwd {
    mode: c_int,
    x: GTensor,
    dy: GTensor,
    mean: Option<GTensor>,
    inv: GTensor,
    scale: GTensor,
    dx: GTensor,
    dscale: Option<GTensor>,
    dbias: Option<GTensor>,
}

impl Op {
    fn inputs(&self) -> Vec<&GTensor> {
        match self {
            Op::ConvFwd { x, w, .. } => vec![x, w],
            Op::ConvBwdData { w, dy, .. } => vec![w, dy],
            Op::ConvBwdFilter { x, dy, .. } => vec![x, dy],
            Op::Pointwise(p) => std::iter::once(&p.a).chain(p.b.as_ref()).collect(),
            Op::GenIndex { .. } => vec![],
            Op::Select { x, b, c, .. } => vec![x, b, c],
            Op::Matmul { a, b, .. } => vec![a, b],
            Op::Reduce { x, .. } => vec![x],
            Op::NormFwd(n) => {
                let mut v = vec![&n.x, &n.scale];
                v.extend(n.bias.iter().chain(&n.eps).chain(&n.factor).chain(&n.in_rm).chain(&n.in_rv));
                if n.stats_in() {
                    v.extend(n.mean.iter().chain(&n.inv));
                }
                v
            }
            Op::NormBwd(n) => std::iter::once(&n.x).chain([&n.dy, &n.inv, &n.scale]).chain(&n.mean).collect(),
        }
    }
    /// every tensor the operation writes (output() first)
    fn outputs(&self) -> Vec<&GTensor> {
        match self {
            Op::NormFwd(n) => {
                let mut v = vec![&n.y];
                if !n.stats_in() {
                    v.extend(n.mean.iter().chain(&n.inv));
                }
                v.extend(n.out_rm.iter().chain(&n.out_rv));
                v
            }
            Op::NormBwd(n) => std::iter::once(&n.dx).chain(&n.dscale).chain(&n.dbias).collect(),
            _ => vec![self.output()],
        }
    }
    fn output(&self) -> &GTensor {
        match self {
            Op::ConvFwd { y, .. } => y,
            Op::ConvBwdData { dx, .. } => dx,
            Op::ConvBwdFilter { dw, .. } => dw,
            Op::Pointwise(p) => &p.y,
            Op::GenIndex { y, .. } | Op::Select { y, .. } => y,
            Op::Matmul { c, .. } => c,
            Op::Reduce { y, .. } => y,
            Op::NormFwd(n) => &n.y,
            Op::NormBwd(n) => &n.dx,
        }
    }
    /// the tensors the operation reads and writes in their own type (not converted to the compute type): a
    /// normalization's parameters and statistics, which it keeps in float for half data
    fn native(&self) -> Vec<&GTensor> {
        match self {
            Op::NormFwd(n) => std::iter::once(&n.scale)
                .chain(n.bias.iter().chain(&n.mean).chain(&n.inv).chain(&n.in_rm).chain(&n.in_rv))
                .chain(n.eps.iter().chain(&n.factor))
                .chain(n.out_rm.iter().chain(&n.out_rv)).collect(),
            Op::NormBwd(n) => std::iter::once(&n.scale)
                .chain(n.mean.iter().chain([&n.inv]).chain(&n.dscale).chain(&n.dbias)).collect(),
            _ => vec![],
        }
    }
    /// whether the output is blended (beta != 0: read before written)
    fn reads_output(&self) -> bool {
        matches!(self, Op::ConvFwd { beta, .. } | Op::ConvBwdData { beta, .. } | Op::ConvBwdFilter { beta, .. } if *beta != 0.0)
    }
}

fn g_conv(d: &Desc, x_nd: usize) -> Result<Conv, cudnnStatus_t> {
    let pre = d.i64s(A_CONVOLUTION_PRE_PADDINGS)?;
    let post = if d.has(A_CONVOLUTION_POST_PADDINGS) { d.i64s(A_CONVOLUTION_POST_PADDINGS)? } else { pre.clone() };
    let stride = d.i64s(A_CONVOLUTION_FILTER_STRIDES)?;
    let dil = d.i64s(A_CONVOLUTION_DILATIONS)?;
    let nsp = if d.has(A_CONVOLUTION_SPATIAL_DIMS) { d.i64(A_CONVOLUTION_SPATIAL_DIMS)? as usize } else { pre.len() };
    if !(1..=3).contains(&nsp) || nsp + 2 != x_nd || [pre.len(), post.len(), stride.len(), dil.len()].iter().any(|&l| l < nsp) {
        return Err(fail(format!("convolution of {nsp} spatial dims on {x_nd}-dimensional tensors"), CUDNN_STATUS_BAD_PARAM));
    }
    if pre[..nsp] != post[..nsp] {
        return Err(fail("convolution: pre and post paddings that differ", CUDNN_STATUS_NOT_SUPPORTED));
    }
    let mut c = Conv { nsp, pad: [0; 3], stride: [1; 3], dil: [1; 3], mode: d.e(A_CONVOLUTION_CONV_MODE)?,
                       dt: d.e(A_CONVOLUTION_COMP_TYPE)?, groups: 1, math: 0, reorder: 0 };
    for j in 0..nsp {
        if pre[j] < 0 || stride[j] <= 0 || dil[j] <= 0 {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        c.pad[j] = pre[j] as i32;
        c.stride[j] = stride[j] as i32;
        c.dil[j] = dil[j] as i32;
    }
    if !(0..=1).contains(&c.mode) {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    Ok(c)
}

/// The groups of a convolution of x's channels with w's (w's dim 1: channels per group)
fn groups(xc: i32, wc: i32) -> Result<i32, cudnnStatus_t> {
    if wc <= 0 || xc % wc != 0 {
        return Err(fail(format!("convolution: {xc} channels and a filter of {wc}"), CUDNN_STATUS_BAD_PARAM));
    }
    Ok(xc / wc)
}

fn norm_mode(mode: c_int) -> R {
    match mode {
        NORM_LAYER | NORM_INSTANCE | NORM_BATCH | NORM_RMS => Ok(()),
        m => Err(fail(format!("normalization mode {m} is not supported (layer, instance, batch and RMS are)"), CUDNN_STATUS_NOT_SUPPORTED)),
    }
}

fn op_of(d: &Desc) -> Result<Op, cudnnStatus_t> {
    let t = |a| d.descs(a).and_then(|v| match v {
        [x] => g_tensor(x),
        _ => Err(fail(format!("attribute {a}: one tensor expected"), CUDNN_STATUS_BAD_PARAM)),
    });
    let opt = |a| if d.has(a) && !d.descs(a)?.is_empty() { t(a).map(Some) } else { Ok(None) };
    Ok(match d.kind {
        D_OP_CONV_FWD => {
            let a0 = A_CONV_FWD_ALPHA;
            let (x, w, y) = (t(a0 + 4)?, t(a0 + 3)?, t(a0 + 5)?);
            let mut c = g_conv(d.desc(a0 + 2, D_CONVOLUTION)?, x.t.nd)?;
            c.groups = groups(x.t.dims[1], w.t.dims[1])?;
            Op::ConvFwd { alpha: d.f(a0, 1.0)?, beta: d.f(a0 + 1, 0.0)?, x, w, y, c }
        }
        D_OP_CONV_BWD_DATA => {
            let a0 = A_CONV_BWD_DATA_ALPHA;
            let (w, dx, dy) = (t(a0 + 3)?, t(a0 + 4)?, t(a0 + 5)?);
            let mut c = g_conv(d.desc(a0 + 2, D_CONVOLUTION)?, dx.t.nd)?;
            c.groups = groups(dx.t.dims[1], w.t.dims[1])?;
            Op::ConvBwdData { alpha: d.f(a0, 1.0)?, beta: d.f(a0 + 1, 0.0)?, w, dy, dx, c }
        }
        D_OP_CONV_BWD_FILTER => {
            let a0 = A_CONV_BWD_FILTER_ALPHA;
            let (dw, x, dy) = (t(a0 + 3)?, t(a0 + 4)?, t(a0 + 5)?);
            let mut c = g_conv(d.desc(a0 + 2, D_CONVOLUTION)?, x.t.nd)?;
            c.groups = groups(x.t.dims[1], dw.t.dims[1])?;
            Op::ConvBwdFilter { alpha: d.f(a0, 1.0)?, beta: d.f(a0 + 1, 0.0)?, x, dy, dw, c }
        }
        D_OP_POINTWISE => pointwise(d, &t)?,
        D_OP_MATMUL => {
            d.desc(A_OP_MATMUL_DESC, D_MATMUL)?;
            Op::Matmul { a: t(A_OP_MATMUL_ADESC)?, b: t(A_OP_MATMUL_BDESC)?, c: t(A_OP_MATMUL_CDESC)? }
        }
        D_OP_REDUCTION => {
            let r = d.desc(A_OP_REDUCTION_DESC, D_REDUCTION)?;
            let op = r.e(A_REDUCTION_OPERATOR)?;
            if !(0..=8).contains(&op) {
                return Err(CUDNN_STATUS_BAD_PARAM);
            }
            Op::Reduce { op, x: t(A_OP_REDUCTION_XDESC)?, y: t(A_OP_REDUCTION_YDESC)? }
        }
        D_OP_NORM_FWD => {
            let mode = d.e(A_NORM_FWD_MODE)?;
            norm_mode(mode)?;
            if d.has(A_NORM_FWD_PEER_STATS) && !d.descs(A_NORM_FWD_PEER_STATS)?.is_empty() {
                return Err(fail("normalization with peer statistics", CUDNN_STATUS_NOT_SUPPORTED));
            }
            let n = NormFwd {
                mode, train: d.e(A_NORM_FWD_PHASE)? == 1, x: t(A_NORM_FWD_X)?, y: t(A_NORM_FWD_Y)?,
                mean: opt(A_NORM_FWD_MEAN)?, inv: opt(A_NORM_FWD_INV_VARIANCE)?, scale: t(A_NORM_FWD_SCALE)?,
                bias: opt(A_NORM_FWD_BIAS)?, eps: opt(A_NORM_FWD_EPSILON)?, factor: opt(A_NORM_FWD_EXP_AVG_FACTOR)?,
                in_rm: opt(A_NORM_FWD_IN_RUNNING_MEAN)?, in_rv: opt(A_NORM_FWD_IN_RUNNING_VAR)?,
                out_rm: opt(A_NORM_FWD_OUT_RUNNING_MEAN)?, out_rv: opt(A_NORM_FWD_OUT_RUNNING_VAR)?,
            };
            if n.stats_in() && (n.mean.is_none() || n.inv.is_none()) {
                return Err(fail("batch norm inference without the mean and inverse variance", CUDNN_STATUS_BAD_PARAM));
            }
            if mode == NORM_RMS && n.stats_in() {
                return Err(CUDNN_STATUS_BAD_PARAM);
            }
            Op::NormFwd(n)
        }
        D_OP_NORM_BWD => {
            let mode = d.e(A_NORM_BWD_MODE)?;
            norm_mode(mode)?;
            if d.has(A_NORM_BWD_PEER_STATS) && !d.descs(A_NORM_BWD_PEER_STATS)?.is_empty() {
                return Err(fail("normalization with peer statistics", CUDNN_STATUS_NOT_SUPPORTED));
            }
            let _ = A_NORM_BWD_EPSILON;
            let mean = opt(A_NORM_BWD_MEAN)?;
            if mean.is_none() && mode != NORM_RMS {
                return Err(fail("normalization backward without the saved mean", CUDNN_STATUS_NOT_SUPPORTED));
            }
            Op::NormBwd(NormBwd {
                mode, x: t(A_NORM_BWD_X)?, dy: t(A_NORM_BWD_DY)?, mean, inv: t(A_NORM_BWD_INV_VARIANCE)?,
                scale: t(A_NORM_BWD_SCALE)?, dx: t(A_NORM_BWD_DX)?, dscale: opt(A_NORM_BWD_DSCALE)?,
                dbias: opt(A_NORM_BWD_DBIAS)?,
            })
        }
        k => return Err(fail(format!("operations of backend descriptor type {k} are not supported"), CUDNN_STATUS_NOT_SUPPORTED)),
    })
}

/// cudnnPointwiseMode_t on the elementwise kernel's ops (dnn/gen_kernels.py, ew and EW_MORE)
fn pointwise(d: &Desc, t: &dyn Fn(c_int) -> Result<GTensor, cudnnStatus_t>) -> Result<Op, cudnnStatus_t> {
    let p = d.desc(A_OP_POINTWISE_PW_DESCRIPTOR, D_POINTWISE)?;
    let mode = p.e(A_POINTWISE_MODE)?;
    let (al1, al2) = (d.f(A_OP_POINTWISE_ALPHA1, 1.0)?, d.f(A_OP_POINTWISE_ALPHA2, 1.0)?);
    match mode {
        // binary select: y = t ? x : b
        601 => {
            return Ok(Op::Select { x: t(A_OP_POINTWISE_XDESC)?, b: t(A_OP_POINTWISE_BDESC)?, c: t(A_OP_POINTWISE_TDESC)?,
                                   y: t(A_OP_POINTWISE_YDESC)? });
        }
        // generated index: y = the coordinate along the axis
        501 => {
            let y = t(A_OP_POINTWISE_YDESC)?;
            let axis = p.i64(A_POINTWISE_AXIS)?;
            if axis < 0 || axis as usize >= y.t.nd {
                return Err(fail(format!("GEN_INDEX: axis {axis} of a {}-dimensional tensor", y.t.nd), CUDNN_STATUS_BAD_PARAM));
            }
            return Ok(Op::GenIndex { axis: axis as usize, y });
        }
        _ => {}
    }
    if d.has(A_OP_POINTWISE_TDESC) {
        return Err(fail("pointwise operations with a third input are not supported", CUDNN_STATUS_NOT_SUPPORTED));
    }
    let lo = p.f(A_POINTWISE_RELU_LOWER_CLIP, 0.0)?;
    let hi = p.f(A_POINTWISE_RELU_UPPER_CLIP, f64::MAX)?;
    let slope = p.f(A_POINTWISE_RELU_LOWER_CLIP_SLOPE, 0.0)?;
    let elu = p.f(A_POINTWISE_ELU_ALPHA, 1.0)?;
    let softplus = p.f(A_POINTWISE_SOFTPLUS_BETA, 1.0)?;
    let swish = p.f(A_POINTWISE_SWISH_BETA, 1.0)?;
    let ew = |op, act, coef, coef2, al2| Ew { op, act, coef, coef2, al1, al2, post: 1.0, beta: 0.0 };
    if (200..=207).contains(&mode) {
        // gradients: dx = f'(x) dy
        let (op, coef, coef2, s) = match mode {
            200 => (40, lo, hi, slope),
            203 => (43, elu, 0.0, 0.0),
            205 => (45, 0.0, softplus, 0.0),
            206 => (46, 0.0, swish, 0.0),
            m => (m - 200 + 40, 0.0, 0.0, 0.0),
        };
        let e = Ew { op, act: -1, coef, coef2, al1: 1.0, al2: s, post: 1.0, beta: 0.0 };
        return Ok(Op::Pointwise(Pw { e, a: t(A_OP_POINTWISE_XDESC)?, b: Some(t(A_OP_POINTWISE_DYDESC)?), y: t(A_OP_POINTWISE_DXDESC)? }));
    }
    // (ew op, activation, coef, coef2, al2, binary)
    let (op, act, coef, coef2, a2, binary) = match mode {
        0 => (0, -1, 0.0, 1.0, al2, true),
        9 => (0, -1, 0.0, 1.0, -al2, true),
        1 => (1, -1, 0.0, 1.0, al2, true),
        2 => (2, -1, 0.0, 1.0, al2, true),
        3 => (3, -1, 0.0, 1.0, al2, true),
        4 => (4, -1, 0.0, 1.0, 0.0, false),
        5 => (9, -1, 0.0, 1.0, al2, true),
        6 => (10, -1, 0.0, 1.0, al2, true),
        8 => (23, -1, 0.0, 1.0, al2, true),
        10 => (13, -1, 0.0, 1.0, 0.0, false),
        11 => (26, -1, 0.0, 1.0, 0.0, false),
        12 => (21, -1, 0.0, 1.0, 0.0, false),
        13 => (11, -1, 0.0, 1.0, 0.0, false),
        14 => (25, -1, 0.0, 1.0, 0.0, false),
        15 => (12, -1, 0.0, 1.0, 0.0, false),
        16 => (14, -1, 0.0, 1.0, 0.0, false),
        17 => (16, -1, 0.0, 1.0, 0.0, false),
        18 => (20, -1, 0.0, 1.0, 0.0, false),
        19 => (22, -1, 0.0, 1.0, 0.0, false),
        20 => (24, -1, 0.0, 1.0, 0.0, false),
        21 => (6, -1, 0.0, 1.0, 0.0, false),
        22 => (15, -1, 0.0, 1.0, 0.0, false),
        100 if lo == 0.0 && slope == 0.0 && hi == f64::MAX => (6, 1, 0.0, 1.0, 0.0, false),
        100 => (27, -1, lo, hi, slope, false),
        101 => (6, 2, 0.0, 1.0, 0.0, false),
        102 => (6, 0, 0.0, 1.0, 0.0, false),
        103 => (6, 4, elu, 1.0, 0.0, false),
        104 => (17, -1, 0.0, 1.0, 0.0, false),
        105 => (19, -1, 0.0, softplus, 0.0, false),
        106 => (6, 6, 0.0, swish, 0.0, false),
        107 => (18, -1, 0.0, 1.0, 0.0, false),
        // comparisons and logic: 1 or 0
        300..=305 => (mode - 300 + 28, -1, 0.0, 1.0, al2, true),
        400 | 401 => (mode - 400 + 34, -1, 0.0, 1.0, al2, true),
        402 => (36, -1, 0.0, 1.0, 0.0, false),
        m => return Err(fail(format!("pointwise mode {m} is not supported"), CUDNN_STATUS_NOT_SUPPORTED)),
    };
    let b = if binary { Some(t(A_OP_POINTWISE_BDESC)?) } else { None };
    Ok(Op::Pointwise(Pw { e: ew(op, act, coef, coef2, a2), a: t(A_OP_POINTWISE_XDESC)?, b, y: t(A_OP_POINTWISE_YDESC)? }))
}

/// A graph checked for execution: its operations in dependency order and the data type of its tensors
struct Plan {
    ops: Vec<Op>,
    t: Ty,
    dt: c_int,
    /// in-memory tensors only operations that take them in their own type use (Op::native)
    native: HashSet<i64>,
}

fn plan(graph: &Desc) -> Result<Plan, cudnnStatus_t> {
    if graph.kind != D_OPERATIONGRAPH {
        return Err(CUDNN_STATUS_BAD_PARAM);
    }
    let ops = graph.descs(A_OPERATIONGRAPH_OPS)?.iter().map(|d| op_of(d)).collect::<Result<Vec<_>, _>>()?;
    if ops.is_empty() {
        return Err(fail("an operation graph without operations", CUDNN_STATUS_BAD_PARAM));
    }
    // tensors left in their own type: native to every operation using them
    let mut native: HashSet<i64> = ops.iter().flat_map(|o| o.native()).filter(|g| !g.virt)
        .map(|g| g.uid).collect();
    for op in &ops {
        let nat: Vec<i64> = op.native().iter().map(|g| g.uid).collect();
        for g in op.inputs().into_iter().chain(op.outputs()) {
            if !nat.contains(&g.uid) {
                native.remove(&g.uid);
            }
        }
    }
    // the compute type: the in-memory tensors' when they share one, else float (double when one of them is);
    // virtual tensors are stored in it, the others converted to and from it, by-value scalars converted on the host
    let mut tys = Vec::new();
    for op in &ops {
        for g in op.inputs().into_iter().chain(op.outputs()) {
            if !g.virt && !g.by_value && !native.contains(&g.uid) {
                let ty = Ty::of(g.t.dt)?;
                if !tys.contains(&ty) {
                    tys.push(ty);
                }
            }
        }
    }
    let t = match tys[..] {
        [] => Ty::F32,
        [one] => one,
        _ if tys.contains(&Ty::F64) => Ty::F64,
        _ => Ty::F32,
    };
    let dt = match t {
        Ty::F32 => DATA_FLOAT,
        Ty::F64 => DATA_DOUBLE,
        Ty::F16 => DATA_HALF,
    };
    for op in &ops {
        let y = op.output();
        if matches!(op, Op::Pointwise(_) | Op::Select { .. }) && op.inputs().iter().any(|g| g.t.nd != y.t.nd) {
            return Err(fail("pointwise operands of different ranks", CUDNN_STATUS_NOT_SUPPORTED));
        }
    }
    // dependency order: an operation after those writing its inputs (Kahn)
    let mut producer: HashMap<i64, usize> = HashMap::new();
    for (j, op) in ops.iter().enumerate() {
        for o in op.outputs() {
            if producer.insert(o.uid, j).is_some() {
                return Err(fail(format!("tensor {} written by two operations", o.uid), CUDNN_STATUS_BAD_PARAM));
            }
        }
    }
    let mut order = Vec::new();
    let mut placed = vec![false; ops.len()];
    while order.len() < ops.len() {
        let next = (0..ops.len()).find(|&j| {
            !placed[j] && ops[j].inputs().iter().all(|g| producer.get(&g.uid).map_or(true, |&p| placed[p] && p != j))
        });
        let Some(j) = next else {
            return Err(fail("the operation graph has a cycle", CUDNN_STATUS_BAD_PARAM));
        };
        placed[j] = true;
        order.push(j);
    }
    for op in &ops {
        for g in op.inputs() {
            if g.virt && !producer.contains_key(&g.uid) {
                return Err(fail(format!("virtual tensor {} is read but never written", g.uid), CUDNN_STATUS_BAD_PARAM));
            }
        }
    }
    let mut slots: Vec<Option<Op>> = ops.into_iter().map(Some).collect();
    let ops = order.into_iter().map(|j| slots[j].take().unwrap()).collect();
    Ok(Plan { ops, t, dt, native })
}

fn engine_graph(cfg: &Desc) -> Result<&Desc, cudnnStatus_t> {
    cfg.desc(A_ENGINECFG_ENGINE, D_ENGINE)?.desc(A_ENGINE_OPERATION_GRAPH, D_OPERATIONGRAPH)
}

// ===================================================================================================== execution

/// A 2-dim operand of a GEMM as op(M)[rows][cols] of a column-major M: (transposed, ld)
fn gemm_operand(rows: i32, rs: i32, cols: i32, cs: i32) -> Option<(c_int, c_int)> {
    if rs == 1 || rows == 1 {
        let ld = if cols == 1 { rows } else { cs };
        if ld >= rows.max(1) {
            return Some((0, ld));
        }
    }
    if cs == 1 || cols == 1 {
        let ld = if rows == 1 { cols } else { rs };
        if ld >= cols.max(1) {
            return Some((1, ld));
        }
    }
    None
}

/// c = a b over the last two dims, batched over the others (each of a's and b's equal to c's or 1)
unsafe fn matmul(t: Ty, a: &Tensor, ap: u64, b: &Tensor, bp: u64, c: &Tensor, cp: u64) -> R {
    let nd = c.nd;
    if nd < 2 || a.nd != nd || b.nd != nd {
        return Err(fail("matmul: tensors of different ranks (or under 2)", CUDNN_STATUS_BAD_PARAM));
    }
    let (m, n, k) = (c.dims[nd - 2], c.dims[nd - 1], a.dims[nd - 1]);
    if a.dims[nd - 2] != m || b.dims[nd - 2] != k || b.dims[nd - 1] != n {
        return Err(fail(format!("matmul: dims {:?} x {:?} -> {:?}", a.dims(), b.dims(), c.dims()), CUDNN_STATUS_BAD_PARAM));
    }
    // batch dims: strides of a and b on c's (0 where broadcast), merged where all three allow it
    let mut sa = Vec::new();
    let mut sb = Vec::new();
    for j in 0..nd - 2 {
        let s = |x: &Tensor| if x.dims[j] == c.dims[j] { Ok(if x.dims[j] == 1 { 0 } else { x.strides[j] }) }
                             else if x.dims[j] == 1 { Ok(0) }
                             else { Err(fail("matmul: batch dims that do not broadcast", CUDNN_STATUS_BAD_PARAM)) };
        sa.push(s(a)?);
        sb.push(s(b)?);
    }
    let sc = c.strides[..nd - 2].to_vec();
    let (bd, bs) = simplify(&c.dims[..nd - 2], &[sa, sb, sc]);
    // packed copies of operands a GEMM cannot read as they are
    let mut keep = Vec::new();
    let mut operand = |x: &Tensor, p: u64, rows: usize, cols: usize| -> Result<(Tensor, u64), cudnnStatus_t> {
        if gemm_operand(x.dims[rows], x.strides[rows], x.dims[cols], x.strides[cols]).is_some() {
            return Ok((x.clone(), p));
        }
        let mut y = x.clone();
        let ps = packed_strides(x.dims(), false);
        y.strides[..nd].copy_from_slice(&ps[..nd]);
        let buf = tmp(y.count() * t.size())?;
        copy(t, x.dims(), x.strides(), p, y.strides(), buf.0)?;
        let q = buf.0;
        keep.push(buf);
        Ok((y, q))
    };
    // row-major c[m][n] = sum a[m][k] b[k][n]; column-major, c^T (n x m) = b^T a^T when c's n stride is 1, else
    // c (m x n) = a b with c's m stride 1
    let (a, ap) = operand(a, ap, nd - 2, nd - 1)?;
    let (b, bp) = operand(b, bp, nd - 2, nd - 1)?;
    let (cm, cn) = (c.strides[nd - 2], c.strides[nd - 1]);
    let (am, ak) = (a.strides[nd - 2], a.strides[nd - 1]);
    let (bk, bn) = (b.strides[nd - 2], b.strides[nd - 1]);
    let res = if let Some((0, ldc)) = gemm_operand(n, cn, m, cm) {
        gemm_operand(n, bn, k, bk).zip(gemm_operand(k, ak, m, am))
            .map(|((tb, ldb), (ta, lda))| (n, m, tb, ldb, bp, 1usize, ta, lda, ap, 0usize, ldc))
    } else if let Some((0, ldc)) = gemm_operand(m, cm, n, cn) {
        gemm_operand(m, am, k, ak).zip(gemm_operand(k, bk, n, bn))
            .map(|((ta, lda), (tb, ldb))| (m, n, ta, lda, ap, 0, tb, ldb, bp, 1, ldc))
    } else {
        None
    };
    let Some((gm, gn, t1, ld1, p1, o1, t2, ld2, p2, o2, ldc)) = res else {
        return Err(fail("matmul: an output with neither of its last two strides 1", CUDNN_STATUS_NOT_SUPPORTED));
    };
    // one batched GEMM over the innermost batch dim, a loop over the others
    let inner = bd.len() - 1;
    let outer: i64 = bd[..inner].iter().map(|&d| d as i64).product();
    let es = t.size() as i64;
    for o in 0..outer {
        let (mut rem, mut off) = (o, [0i64; 3]);
        for j in (0..inner).rev() {
            let cj = rem % bd[j] as i64;
            rem /= bd[j] as i64;
            for (q, s) in off.iter_mut().zip(&bs) {
                *q += cj * s[j] as i64;
            }
        }
        let pa = p1 + (off[o1] * es) as u64;
        let pb = p2 + (off[o2] * es) as u64;
        blas(crate::blas::gemm_launch(t.gemm(), t1, t2, gm, gn, k, t.scal_bytes(1.0), pa, ld1, bs[o1][inner] as i64, pb,
                                      ld2, bs[o2][inner] as i64, t.scal_bytes(0.0), cp + (off[2] * es) as u64, ldc,
                                      bs[2][inner] as i64, bd[inner]))?;
    }
    Ok(())
}

/// A filter descriptor for w, and w's data packed as it says (a copy when w is neither packed NCHW nor NHWC)
unsafe fn as_filter(t: Ty, w: &Tensor, wp: u64) -> Result<(Filter, u64, Option<Tmp>), cudnnStatus_t> {
    let mut f = Filter { dt: w.dt, format: NCHW, nd: w.nd, dims: w.dims };
    if w.packed() {
        return Ok((f, wp, None));
    }
    f.format = NHWC;
    if f.strides()[..w.nd].iter().zip(w.strides()).zip(w.dims()).all(|((a, b), &d)| a == b || d == 1) {
        return Ok((f, wp, None));
    }
    f.format = NCHW;
    let buf = tmp(w.count() * t.size())?;
    copy(t, w.dims(), w.strides(), wp, &f.strides()[..w.nd], buf.0)?;
    Ok((f, buf.0, Some(buf)))
}

/// dst (type d) = src (type s), any strides
unsafe fn convert(s: Ty, d: Ty, dims: &[i32], ss: &[i32], src: u64, ds: &[i32], dst: u64) -> R {
    if s == d {
        return copy(s, dims, ss, src, ds, dst);
    }
    let (dd, st) = simplify(dims, &[ss.to_vec(), ds.to_vec()]);
    let n: u64 = dd.iter().map(|&x| x as u64).product();
    if dims.iter().any(|&x| x == 0) {
        return Ok(());
    }
    let n = i32n(n)?;
    let tbl = table(&ew_table(&dd, &st))?;
    launch1(&format!("cvt_{}_{}", s.sfx(), d.sfx()), n as u64, &[i32a(n), i32a(dd.len() as i32), ptr(tbl.0), ptr(src), ptr(dst)])
}

/// y = c != 0 ? x : b over y's dims (x, b, c broadcast)
unsafe fn select(t: Ty, y: &Tensor, yp: u64, x: &Tensor, xp: u64, b: &Tensor, bp: u64, c: &Tensor, cp: u64) -> R {
    let (d, st) = simplify(y.dims(), &[bcast(x, y)?, bcast(b, y)?, bcast(c, y)?, y.strides().to_vec()]);
    let n: u64 = d.iter().map(|&v| v as u64).product();
    let n = i32n(n)?;
    let tbl = table(&ew_table(&d, &st))?;
    launch1(&format!("sel_{}", t.sfx()), n as u64, &[i32a(n), i32a(d.len() as i32), ptr(tbl.0), ptr(xp), ptr(bp), ptr(cp), ptr(yp)])
}

/// y = its coordinate along `axis`
unsafe fn gen_index(t: Ty, y: &Tensor, yp: u64, axis: usize) -> R {
    let len = y.dims[axis] as usize;
    let alloc = |e: String| fail(e, CUDNN_STATUS_ALLOC_FAILED);
    let iota = match t {
        Ty::F64 => Tmp::with(&(0..len).map(|i| i as f64).collect::<Vec<_>>()).map_err(alloc)?,
        _ => Tmp::with(&(0..len).map(|i| i as f32).collect::<Vec<_>>()).map_err(alloc)?,
    };
    let half;
    let src = if t == Ty::F16 {
        half = tmp(len as u64 * 2)?;
        convert(Ty::F32, Ty::F16, &[len as i32], &[1], iota.0, &[1], half.0)?;
        half.0
    } else {
        iota.0
    };
    let mut sa = vec![0; y.nd];
    sa[axis] = 1;
    ew(t, &Ew::op(6, 1.0, 0.0, 0.0), y.dims(), &sa, src, &vec![0; y.nd], src, y.strides(), yp)
}

/// f64 to IEEE half, rounding to nearest even (through float)
fn f64_to_half(v: f64) -> u16 {
    let f = v as f32;
    let b = f.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let a = f.abs();
    if a.is_nan() {
        return sign | 0x7E00;
    }
    if a >= 65520.0 {
        return sign | 0x7C00;
    }
    if a < 6.103515625e-05 {
        // subnormal (2^-24 units; 1024 rounds up to the smallest normal's encoding)
        return sign | (a as f64 * 16777216.0).round_ties_even() as u16;
    }
    let e = ((b >> 23) & 0xFF) as i32 - 127;
    let m = b & 0x7F_FFFF;
    let mut h = (((e + 15) as u32) << 10) | (m >> 13);
    let (round, sticky) = ((m >> 12) & 1, m & 0xFFF);
    if round == 1 && (sticky != 0 || h & 1 == 1) {
        h += 1;
    }
    sign | h as u16
}

/// A tensor's address and view (compute type) during execution
type Locate<'a> = &'a dyn Fn(&GTensor) -> (u64, Tensor);

/// The value of a one-element tensor (a by-value scalar, in device memory in the compute type)
unsafe fn scalar(t: Ty, a: u64) -> Result<f64, cudnnStatus_t> {
    let bad = || fail("a scalar tensor that cannot be read", CUDNN_STATUS_BAD_PARAM);
    Ok(match t {
        Ty::F32 => crate::mlirlib::read::<f32>(a).ok_or_else(bad)? as f64,
        Ty::F64 => crate::mlirlib::read::<f64>(a).ok_or_else(bad)?,
        Ty::F16 => half_to_f64(crate::mlirlib::read::<u16>(a).ok_or_else(bad)?),
    })
}

/// x's dims with those a normalization reduces set to 1: the statistics' shape (from the mean / inv tensor when
/// there is one, else by mode)
fn stat_dims(mode: c_int, x: &Tensor, stats: Option<&Tensor>) -> Result<Vec<i32>, cudnnStatus_t> {
    if let Some(s) = stats {
        if s.nd != x.nd || (0..x.nd).any(|j| s.dims[j] != x.dims[j] && s.dims[j] != 1) {
            return Err(fail(format!("normalization statistics {:?} for x {:?}", s.dims(), x.dims()), CUDNN_STATUS_BAD_PARAM));
        }
        return Ok(s.dims().to_vec());
    }
    Ok((0..x.nd).map(|j| {
        let kept = match mode {
            NORM_BATCH => j == 1,
            NORM_INSTANCE => j <= 1,
            _ => j == 0,
        };
        if kept { x.dims[j] } else { 1 }
    }).collect())
}

/// A packed tensor of dims in type t
fn packed(t: Ty, dims: &[i32]) -> Tensor {
    let mut d = [1; DIM_MAX];
    d[..dims.len()].copy_from_slice(dims);
    let dt = match t {
        Ty::F32 => DATA_FLOAT,
        Ty::F64 => DATA_DOUBLE,
        Ty::F16 => DATA_HALF,
    };
    Tensor { dt, nd: dims.len(), dims: d, strides: packed_strides(dims, false) }
}

/// A tensor (of the compute type t) in the statistics' type pt: itself, or a packed converted copy
unsafe fn in_param(t: Ty, (a, v): (u64, Tensor), keep: &mut Vec<Tmp>) -> Result<(u64, Tensor), cudnnStatus_t> {
    let pt = t.param();
    let vt = v.ty()?;
    if pt == vt {
        return Ok((a, v));
    }
    let p = packed(pt, v.dims());
    let b = tmp(p.count().max(1) * pt.size())?;
    convert(vt, pt, v.dims(), v.strides(), a, p.strides(), b.0)?;
    let q = b.0;
    keep.push(b);
    Ok((q, p))
}

/// dst (compute type t, its own strides) = src (packed, the statistics' type)
unsafe fn out_param(t: Ty, src: u64, (a, v): (u64, Tensor)) -> R {
    if src == a {
        return Ok(()); // (computed in place)
    }
    let p = packed(t.param(), v.dims());
    convert(t.param(), v.ty()?, v.dims(), p.strides(), src, v.strides(), a)
}

/// where to compute a packed statistics-type result for the tensor (a, v): itself when it is one, else a temporary
fn out_at(t: Ty, (a, v): (u64, &Tensor), keep: &mut Vec<Tmp>) -> Result<u64, cudnnStatus_t> {
    let pt = t.param();
    if v.ty()? == pt && is_packed(v, v.dims()) {
        return Ok(a);
    }
    let b = tmp(v.count().max(1) * pt.size())?;
    let q = b.0;
    keep.push(b);
    Ok(q)
}

/// out (packed, od's dims, type ot) = post(the sum over the dims od has as 1 of pre(a, b, mean[o])), a and b of
/// dims with strides sa / sb (Red's pre and post codes; post 3 takes alpha as the epsilon)
unsafe fn red_to(t: Ty, ot: Ty, dims: &[i32], sa: &[i32], sb: &[i32], od: &[i32], pre: i32, post: i32, a: u64, b: u64,
                 mean: u64, out: u64, alpha: f64) -> R {
    let (mut kd, mut ka, mut kb, mut red, mut ra, mut rb) = (vec![], vec![], vec![], vec![], vec![], vec![]);
    for j in 0..dims.len() {
        if od[j] == dims[j] {
            kd.push(dims[j]);
            ka.push(sa[j]);
            kb.push(sb[j]);
        } else {
            red.push(dims[j]);
            ra.push(sa[j]);
            rb.push(sb[j]);
        }
    }
    let ko = packed_strides(&kd, false)[..kd.len()].to_vec();
    let r = Red { kept: &kd, ka: &ka, kb: &kb, ko: &ko, red: &red, ra: &ra, rb: &rb, pre, rop: 0, post };
    reduce(t, ot, &r, a, b, mean, out, None, alpha, 0.0)
}

/// a zero-filled device buffer (no launch)
fn zeros(bytes: u64) -> Result<Tmp, cudnnStatus_t> {
    Tmp::with(&vec![0u8; bytes.max(8) as usize]).map_err(|e| fail(format!("cannot allocate: {e}"), CUDNN_STATUS_ALLOC_FAILED))
}

/// whether a tensor of the statistics' dims sd is laid out as packed ones (strides of dims over 1 match)
fn is_packed(v: &Tensor, sd: &[i32]) -> bool {
    let p = packed_strides(sd, false);
    (0..sd.len()).all(|j| sd[j] == 1 || v.strides[j] == p[j])
}

/// y = (x - mean) inv scale + bias, statistics and parameters broadcast on y's dims (scale / bias 0: none)
unsafe fn apply_norm(t: Ty, x: &Tensor, xp: u64, y: &Tensor, yp: u64, s: &Tensor, mean: u64, inv: u64,
                     prm: Option<&Tensor>, scale: u64, bias: u64) -> R {
    let ss = bcast(s, y)?;
    let ps = match prm { Some(p) => bcast(p, y)?, None => vec![0; y.nd] };
    let (d, st) = simplify(y.dims(), &[x.strides().to_vec(), y.strides().to_vec(), ss, ps]);
    let n = i32n(d.iter().map(|&v| v as u64).product())?;
    let tbl = table(&ew_table(&d, &st))?;
    launch1(&format!("norm_apply_{}", t.sfx()), n as u64, &[
        i32a(n), i32a(d.len() as i32), ptr(tbl.0), ptr(xp), ptr(yp), ptr(if mean != 0 { mean } else { inv }), ptr(inv),
        // (a left-out operand's load still happens: the scale stands in for the bias, read at its offsets)
        ptr(if scale != 0 { scale } else { inv }), ptr(if bias != 0 { bias } else if scale != 0 { scale } else { inv }),
        i32a((mean != 0) as i32),
        i32a((scale != 0) as i32), i32a((bias != 0) as i32),
    ])
}

unsafe fn norm_fwd(t: Ty, n: &NormFwd, at: Locate) -> R {
    let pt = t.param();
    let (xp, x) = at(&n.x);
    let (yp, y) = at(&n.y);
    let rms = n.mode == NORM_RMS;
    let sd = stat_dims(n.mode, &x, n.mean.as_ref().or(n.inv.as_ref()).map(|g| at(g).1).as_ref())?;
    let st = packed(pt, &sd);
    let cnt = st.count();
    let mut keep = Vec::new();
    let buf = |keep: &mut Vec<Tmp>| -> Result<u64, cudnnStatus_t> {
        let b = tmp(cnt.max(1) * pt.size())?;
        let q = b.0;
        keep.push(b);
        Ok(q)
    };
    let (mean, inv) = if n.stats_in() {
        // packed copies in the statistics' type (the kernel reads both with one set of strides)
        let pk = |g: &GTensor, keep: &mut Vec<Tmp>| -> Result<u64, cudnnStatus_t> {
            let (a, v) = at(g);
            if v.ty()? == pt && is_packed(&v, &sd) {
                return Ok(a);
            }
            let c = buf(keep)?;
            convert(v.ty()?, pt, &sd, v.strides(), a, st.strides(), c)?;
            Ok(c)
        };
        (pk(n.mean.as_ref().unwrap(), &mut keep)?, pk(n.inv.as_ref().unwrap(), &mut keep)?)
    } else {
        let eps = match &n.eps { Some(g) => { let (a, v) = at(g); scalar(v.ty()?, a)? } None => 1e-5 };
        // the statistics straight into the outputs where they are packed in the statistics' type
        let direct = |g: &Option<GTensor>| match g {
            Some(g) if n.train && at(g).1.ty().ok() == Some(pt) && is_packed(&at(g).1, &sd) => Some(at(g).0),
            _ => None,
        };
        let (dm, di) = (if rms { None } else { direct(&n.mean) }, direct(&n.inv));
        let mb = if rms { 0 } else { match dm { Some(a) => a, None => buf(&mut keep)? } };
        let ib = match di { Some(a) => a, None => buf(&mut keep)? };
        let xs = x.strides().to_vec();
        if !rms {
            red_to(t, pt, x.dims(), &xs, &xs, &sd, 0, 1, xp, 0, 0, mb, 1.0)?;
        }
        // inv = 1 / sqrt(var + eps) in the variance's reduction (RMS: of the mean square)
        red_to(t, pt, x.dims(), &xs, &xs, &sd, if rms { 4 } else { 1 }, 3, xp, 0, mb, ib, eps)?;
        if n.train {
            if let (Some(g), None) = (n.mean.as_ref().filter(|_| !rms), dm) {
                out_param(t, mb, at(g))?;
            }
            if let (Some(g), None) = (&n.inv, di) {
                out_param(t, ib, at(g))?;
            }
            // batch norm's running averages: (1 - f) old + f new, the variance unbiased
            if let (Some(f), Some(orm), Some(orv)) = (&n.factor, &n.out_rm, &n.out_rv) {
                let f = { let (a, v) = at(f); scalar(v.ty()?, a)? };
                let vb = buf(&mut keep)?;
                red_to(t, pt, x.dims(), &xs, &xs, &sd, 1, 1, xp, 0, mb, vb, 1.0)?;
                let l = (x.count() / cnt.max(1)) as f64;
                for (old, out, new, k) in [(&n.in_rm, orm, mb, 1.0), (&n.in_rv, orv, vb, l / (l - 1.0).max(1.0))] {
                    let (op, ov) = at(out);
                    let res = out_at(t, (op, &ov), &mut keep)?;
                    let (ip, iv) = match old { Some(g) => in_param(t, at(g), &mut keep)?, None => (new, st.clone()) };
                    let a1 = if old.is_some() { 1.0 - f } else { 0.0 };
                    ew(pt, &Ew::op(0, a1, f * k, 0.0), &sd, &bcast(&iv, &st)?, ip, st.strides(), new, st.strides(), res)?;
                    out_param(t, res, (op, ov))?;
                }
            }
        }
        (mb, ib)
    };
    let (sp, sv) = in_param(t, at(&n.scale), &mut keep)?;
    let bp = match &n.bias {
        Some(g) => {
            let (b, bv) = in_param(t, at(g), &mut keep)?;
            if bv.dims() != sv.dims() || bv.strides() != sv.strides() {
                // (the kernel reads both with the scale's strides)
                let c = tmp(sv.count().max(1) * pt.size())?;
                copy(pt, bv.dims(), &bcast(&bv, &sv)?, b, sv.strides(), c.0)?;
                let q = c.0;
                keep.push(c);
                q
            } else {
                b
            }
        }
        None => 0,
    };
    apply_norm(t, &x, xp, &y, yp, &st, if rms { 0 } else { mean }, inv, Some(&sv), sp, bp)
}

/// The backward: s1 = sum G, s2 = sum G (x - mean) over the normalized dims, G = dy where the scale is constant over
/// them (else g = dy scale), then dx in one pass (norm_dx); dbias and dscale from s1 and s2 when the parameters have
/// the statistics' shape (batch norm), else by reducing dy and the dy xhat norm_dx writes
unsafe fn norm_bwd(t: Ty, n: &NormBwd, at: Locate) -> R {
    let pt = t.param();
    let mut keep = Vec::new();
    let (xp, x) = at(&n.x);
    let (dyp, dy) = at(&n.dy);
    let (_, iv0) = at(&n.inv);
    let sd = stat_dims(n.mode, &x, Some(&iv0))?;
    let st = packed(pt, &sd);
    let cnt = st.count();
    let buf = |keep: &mut Vec<Tmp>, c: u64| -> Result<u64, cudnnStatus_t> {
        let b = tmp(c.max(1) * pt.size())?;
        let q = b.0;
        keep.push(b);
        Ok(q)
    };
    let pk = |g: &GTensor, keep: &mut Vec<Tmp>| -> Result<u64, cudnnStatus_t> {
        let (a, v) = at(g);
        if v.ty()? == pt && is_packed(&v, &sd) {
            return Ok(a);
        }
        let c = buf(keep, cnt)?;
        convert(v.ty()?, pt, &sd, v.strides(), a, st.strides(), c)?;
        Ok(c)
    };
    let inv = pk(&n.inv, &mut keep)?;
    let mean = match &n.mean {
        Some(g) => pk(g, &mut keep)?,
        None => {
            let z = zeros(cnt * pt.size())?;
            let q = z.0;
            keep.push(z);
            q
        }
    };
    let (sp, sv) = in_param(t, at(&n.scale), &mut keep)?;
    let dims = x.dims().to_vec();
    let nd = dims.len();
    let xs = x.strides().to_vec();
    // the scale constant over the normalized dims: G = dy
    let gs = (0..nd).all(|j| sd[j] != 1 || dims[j] == 1 || sv.dims[j] == 1);
    let (gp, gst) = if gs {
        (dyp, dy.strides().to_vec())
    } else {
        // g = dy scale, packed, in the data type (the scale converted to it)
        let sc = if t == pt { sp } else {
            let c = tmp(sv.count().max(1) * t.size())?;
            convert(pt, t, sv.dims(), sv.strides(), sp, sv.strides(), c.0)?;
            let q = c.0;
            keep.push(c);
            q
        };
        let gb = tmp(x.count().max(1) * t.size())?;
        let fs = packed_strides(&dims, false)[..nd].to_vec();
        ew(t, &Ew::op(1, 1.0, 1.0, 0.0), &dims, dy.strides(), dyp, &bcast(&sv, &x)?, sc, &fs, gb.0)?;
        let q = gb.0;
        keep.push(gb);
        (q, fs)
    };
    // batch norm's shape: dbias = s1, dscale = inv s2 (G = dy)
    let same = gs && sv.dims() == &sd[..];
    let s1 = match (&n.dbias, same) {
        (Some(g), true) => { let (a, v) = at(g); out_at(t, (a, &v), &mut keep)? }
        _ => buf(&mut keep, cnt)?,
    };
    let s2 = buf(&mut keep, cnt)?;
    red_to(t, pt, &dims, &gst, &gst, &sd, 0, 0, gp, 0, 0, s1, 1.0)?;
    red_to(t, pt, &dims, &gst, &xs, &sd, 2, 0, gp, xp, mean, s2, 1.0)?;
    let want_p = n.dscale.is_some() && !same;
    let fs = packed_strides(&dims, false)[..nd].to_vec();
    let pb = if want_p { buf(&mut keep, x.count())? } else { inv };
    let (dxp, dxv) = at(&n.dx);
    let l = (x.count() / cnt.max(1)) as f64;
    let ss = bcast(&st, &x)?;
    let ps = bcast(&sv, &x)?;
    let (d, strides) = simplify(&dims, &[xs.clone(), dy.strides().to_vec(), dxv.strides().to_vec(), ss, ps,
                                         if want_p { fs.clone() } else { vec![0; nd] }]);
    let cntx = i32n(d.iter().map(|&v| v as u64).product())?;
    let tbl = table(&ew_table(&d, &strides))?;
    launch1(&format!("norm_dx_{}", t.sfx()), cntx as u64, &[
        i32a(cntx), i32a(d.len() as i32), ptr(tbl.0), ptr(xp), ptr(dyp), ptr(dxp), ptr(mean), ptr(inv), ptr(s1),
        ptr(s2), ptr(sp), ptr(pb), pt.arg(1.0 / l.max(1.0)), i32a(n.mean.is_some() as i32), i32a(gs as i32),
        i32a(want_p as i32),
    ])?;
    if let Some(g) = &n.dbias {
        let (op, ov) = at(g);
        if same {
            out_param(t, s1, (op, ov))?;
        } else {
            let r = out_at(t, (op, &ov), &mut keep)?;
            red_to(t, pt, &dims, dy.strides(), dy.strides(), ov.dims(), 0, 0, dyp, 0, 0, r, 1.0)?;
            out_param(t, r, (op, ov))?;
        }
    }
    if let Some(g) = &n.dscale {
        let (op, ov) = at(g);
        let r = out_at(t, (op, &ov), &mut keep)?;
        if same {
            ew(pt, &Ew::op(1, 1.0, 1.0, 0.0), &sd, st.strides(), s2, st.strides(), inv, st.strides(), r)?;
        } else {
            red_to(pt, pt, &dims, &fs, &fs, ov.dims(), 0, 0, pb, 0, 0, r, 1.0)?;
        }
        out_param(t, r, (op, ov))?;
    }
    Ok(())
}

unsafe fn execute(p: &Plan, vp: &Desc) -> R {
    let uids = vp.i64s(A_VARIANT_PACK_UNIQUE_IDS)?;
    let ptrs = vp.ptrs(A_VARIANT_PACK_DATA_POINTERS)?;
    if uids.len() != ptrs.len() {
        return Err(fail("variant pack: unique ids and data pointers of different counts", CUDNN_STATUS_BAD_PARAM));
    }
    let given: HashMap<i64, u64> = uids.into_iter().zip(ptrs).collect();
    let t = p.t;
    let mut temps: Vec<Tmp> = Vec::new();
    // each tensor's address and strides as the kernels use it (in the compute type)
    let mut loc: HashMap<i64, (u64, [i32; DIM_MAX])> = HashMap::new();
    // tensors written in a temporary of the compute type and converted to theirs at the end
    let mut back: Vec<(&GTensor, u64, u64, [i32; DIM_MAX])> = Vec::new();
    let read: HashSet<i64> = p.ops.iter().flat_map(|o| {
        o.inputs().into_iter().map(|g| g.uid).chain(o.reads_output().then(|| o.output().uid))
    }).collect();
    for op in &p.ops {
        for g in op.inputs().into_iter().chain(op.outputs()) {
            if loc.contains_key(&g.uid) {
                continue;
            }
            let placed = if g.virt {
                let b = tmp(g.t.bytes().max(1) / Ty::of(g.t.dt).map_or(4, |x| x.size()) * t.size())?;
                let a = b.0;
                temps.push(b);
                (a, g.t.strides)
            } else {
                let a = *given.get(&g.uid).filter(|&&a| a != 0)
                    .ok_or_else(|| fail(format!("variant pack: no data pointer for tensor {}", g.uid), CUDNN_STATUS_BAD_PARAM))?;
                let gt = Ty::of(g.t.dt)?;
                if g.by_value {
                    // a host scalar of the tensor's type, as a one-element tensor of the compute type, broadcast
                    // (written from the host: no launch)
                    let v = match gt {
                        Ty::F32 => *(a as *const f32) as f64,
                        Ty::F64 => *(a as *const f64),
                        Ty::F16 => half_to_f64(*(a as *const u16)),
                    };
                    let bytes: Vec<u8> = match if p.native.contains(&g.uid) { gt } else { t } {
                        Ty::F32 => (v as f32).to_le_bytes().to_vec(),
                        Ty::F64 => v.to_le_bytes().to_vec(),
                        Ty::F16 => f64_to_half(v).to_le_bytes().to_vec(),
                    };
                    let b = Tmp::with(&bytes).map_err(|e| fail(format!("cannot allocate: {e}"), CUDNN_STATUS_ALLOC_FAILED))?;
                    let q = b.0;
                    temps.push(b);
                    (q, [0; DIM_MAX])
                } else if gt != t && !p.native.contains(&g.uid) {
                    // another type: a packed temporary of the compute type
                    let b = tmp(g.t.count().max(1) * t.size())?;
                    let ps = packed_strides(g.t.dims(), false);
                    if read.contains(&g.uid) {
                        convert(gt, t, g.t.dims(), g.t.strides(), a, &ps[..g.t.nd], b.0)?;
                    }
                    if op.outputs().iter().any(|o| o.uid == g.uid) {
                        back.push((g, a, b.0, ps));
                    }
                    let q = b.0;
                    temps.push(b);
                    (q, ps)
                } else {
                    (a, g.t.strides)
                }
            };
            loc.insert(g.uid, placed);
        }
    }
    // tensors as the kernels see them: the compute type, their strides there
    let view = |g: &GTensor| {
        let mut x = g.t.clone();
        if !p.native.contains(&g.uid) {
            x.dt = p.dt;
        }
        x.strides = loc[&g.uid].1;
        x
    };
    for op in &p.ops {
        let ins: Vec<u64> = op.inputs().iter().map(|g| loc[&g.uid].0).collect();
        let yp = loc[&op.output().uid].0;
        let y = view(op.output());
        if op.reads_output() && op.output().virt {
            // a blend into a temporary: start it at zero
            ew(t, &Ew::op(8, 0.0, 0.0, 0.0), y.dims(), &vec![0; y.nd], yp, &vec![0; y.nd], yp, y.strides(), yp)?;
        }
        match op {
            Op::ConvFwd { x, w, c, alpha, beta, .. } => {
                let (f, wp, _k) = as_filter(t, &view(w), ins[1])?;
                conv_forward(*alpha, &view(x), ins[0], &f, wp, c, *beta, &y, yp)?;
            }
            Op::ConvBwdData { w, dy, c, alpha, beta, .. } => {
                let (f, wp, _k) = as_filter(t, &view(w), ins[0])?;
                conv_backward_data(*alpha, &f, wp, &view(dy), ins[1], c, *beta, &y, yp)?;
            }
            Op::ConvBwdFilter { x, dy, c, alpha, beta, .. } => {
                // into a packed filter (dw itself when it is one)
                let (f, fp, keep) = as_filter(t, &y, yp)?;
                if keep.is_some() {
                    conv_backward_filter(*alpha, &view(x), ins[0], &view(dy), ins[1], c, 0.0, &f, fp)?;
                    let fs = f.strides();
                    ew(t, &Ew::op(6, 1.0, 0.0, *beta), y.dims(), &fs[..y.nd], fp, &vec![0; y.nd], fp, y.strides(), yp)?;
                } else {
                    conv_backward_filter(*alpha, &view(x), ins[0], &view(dy), ins[1], c, *beta, &f, fp)?;
                }
            }
            Op::Pointwise(pw) => {
                let a = view(&pw.a);
                let sa = bcast(&a, &y)?;
                let (sb, bp) = match &pw.b {
                    Some(b) => (bcast(&view(b), &y)?, ins[1]),
                    None => (vec![0; y.nd], ins[0]),
                };
                ew(t, &pw.e, y.dims(), &sa, ins[0], &sb, bp, y.strides(), yp)?;
            }
            Op::GenIndex { axis, .. } => gen_index(t, &y, yp, *axis)?,
            Op::Select { x, b, c, .. } => select(t, &y, yp, &view(x), ins[0], &view(b), ins[1], &view(c), ins[2])?,
            Op::Matmul { a, b, .. } => matmul(t, &view(a), ins[0], &view(b), ins[1], &y, yp)?,
            Op::Reduce { op: rop, x, .. } => reduce_tensor(*rop, &view(x), ins[0], &y, yp, None, 1.0, 0.0)?,
            Op::NormFwd(n) => norm_fwd(t, n, &|g| (loc[&g.uid].0, view(g)))?,
            Op::NormBwd(n) => norm_bwd(t, n, &|g| (loc[&g.uid].0, view(g)))?,
        }
    }
    for (g, user, tp, ps) in back {
        convert(t, Ty::of(g.t.dt)?, g.t.dims(), &ps[..g.t.nd], tp, g.t.strides(), user)?;
    }
    drop(temps);
    Ok(())
}

// ======================================================================================================= entries

/// The descriptors a BACKEND_DESCRIPTOR attribute's elements point to, copied
unsafe fn copy_descs(n: usize, p: *const c_void) -> Result<Vec<Arc<Desc>>, cudnnStatus_t> {
    if n == 0 {
        return Ok(Vec::new());
    }
    let ps = std::slice::from_raw_parts(p as *const cudnnBackendDescriptor_t, n);
    ps.iter().map(|&d| {
        let d = d.as_ref().ok_or(CUDNN_STATUS_BAD_PARAM_NULL_POINTER)?;
        if !d.done {
            return Err(fail(format!("a backend descriptor (type {}) set before it was finalized", d.kind), CUDNN_STATUS_BAD_PARAM));
        }
        Ok(Arc::new(d.clone()))
    }).collect()
}

/// Writes an attribute's elements for GetAttribute: count, then up to `req` of them
unsafe fn give(a: &Attr, ty: c_int, req: i64, count: *mut i64, elems: *mut c_void) -> R {
    match a {
        Attr::Raw { ty: t, n, data } => {
            if *t != ty {
                return Err(fail(format!("attribute of type {t} read as type {ty}"), CUDNN_STATUS_BAD_PARAM));
            }
            if !count.is_null() {
                *count = *n as i64;
            }
            let k = (req.max(0) as usize).min(*n);
            if k > 0 {
                if elems.is_null() {
                    return Err(CUDNN_STATUS_BAD_PARAM_NULL_POINTER);
                }
                let es = elem_size(*t).unwrap();
                std::ptr::copy_nonoverlapping(data.as_ptr(), elems as *mut u8, k * es);
            }
        }
        Attr::Descs(v) => {
            if ty != T_BACKEND_DESCRIPTOR {
                return Err(fail(format!("a descriptor attribute read as type {ty}"), CUDNN_STATUS_BAD_PARAM));
            }
            if !count.is_null() {
                *count = v.len() as i64;
            }
            let k = (req.max(0) as usize).min(v.len());
            if k > 0 {
                if elems.is_null() {
                    return Err(CUDNN_STATUS_BAD_PARAM_NULL_POINTER);
                }
                let out = std::slice::from_raw_parts(elems as *const cudnnBackendDescriptor_t, k);
                for (o, d) in out.iter().zip(v) {
                    let o = o.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM_NULL_POINTER)?;
                    if o.kind != d.kind {
                        return Err(fail(format!("a descriptor of type {} given for one of type {}", o.kind, d.kind), CUDNN_STATUS_BAD_PARAM));
                    }
                    *o = Desc::clone(d);
                }
            }
        }
    }
    Ok(())
}

fn int64(v: &[i64]) -> Attr {
    Attr::Raw { ty: T_INT64, n: v.len(), data: v.iter().flat_map(|x| x.to_le_bytes()).collect() }
}

fn none(ty: c_int) -> Attr {
    Attr::Raw { ty, n: 0, data: Vec::new() }
}

/// Attributes a descriptor reports without their being set: the engine's, its configuration's and the plan's
fn derived(d: &Desc, name: c_int, ty: c_int) -> Option<Attr> {
    Some(match (d.kind, name) {
        (D_OPERATIONGRAPH, A_OPERATIONGRAPH_ENGINE_GLOBAL_COUNT) => int64(&[1]),
        (D_ENGINEHEUR, A_ENGINEHEUR_RESULTS) => {
            // the engine, when it runs the graph
            let g = d.desc(A_ENGINEHEUR_OPERATION_GRAPH, D_OPERATIONGRAPH).ok()?;
            if let Err(e) = plan(g) {
                crate::mlirlib::trace("cuDNN", format!("heuristics: no engine for the graph (status {e})"));
                return Some(Attr::Descs(Vec::new()));
            }
            let mut eng = Desc::new(D_ENGINE);
            eng.attrs.insert(A_ENGINE_OPERATION_GRAPH, Attr::Descs(vec![Arc::new(g.clone())]));
            eng.attrs.insert(A_ENGINE_GLOBAL_INDEX, int64(&[0]));
            eng.done = true;
            let mut cfg = Desc::new(D_ENGINECFG);
            cfg.attrs.insert(A_ENGINECFG_ENGINE, Attr::Descs(vec![Arc::new(eng)]));
            cfg.done = true;
            Attr::Descs(vec![Arc::new(cfg)])
        }
        (D_ENGINECFG, A_ENGINECFG_WORKSPACE_SIZE) | (D_EXECUTION_PLAN, A_EXECUTION_PLAN_WORKSPACE_SIZE) => int64(&[0]),
        (D_ENGINECFG, A_ENGINECFG_SHARED_MEMORY_USED) => int64(&[0]),
        (D_ENGINECFG, A_ENGINECFG_KNOB_CHOICES | A_ENGINECFG_INTERMEDIATE_INFO) => none(T_BACKEND_DESCRIPTOR),
        (D_ENGINE, A_ENGINE_KNOB_INFO | A_ENGINE_LAYOUT_INFO) => none(T_BACKEND_DESCRIPTOR),
        (D_ENGINE, A_ENGINE_NUMERICAL_NOTE | A_ENGINE_BEHAVIOR_NOTE) => none(ty),
        (D_EXECUTION_PLAN, A_EXECUTION_PLAN_COMPUTED_INTERMEDIATE_UIDS | A_EXECUTION_PLAN_RUN_ONLY_INTERMEDIATE_UIDS) => none(T_INT64),
        (D_EXECUTION_PLAN, A_EXECUTION_PLAN_JSON_REPRESENTATION) => {
            let s = b"{\"engine\":\"zluda\",\"global_index\":0}\0";
            Attr::Raw { ty: T_CHAR, n: s.len(), data: s.to_vec() }
        }
        _ => return None,
    })
}

/// Finalize's checks: the attributes each kind needs, and for a plan that its graph runs
fn finalize(d: &Desc) -> R {
    let need = |names: &[c_int]| -> R {
        match names.iter().find(|&&a| !d.has(a)) {
            Some(&a) => Err(missing(d, a)),
            None => Ok(()),
        }
    };
    match d.kind {
        D_TENSOR => {
            g_tensor(d)?;
        }
        D_POINTWISE => need(&[A_POINTWISE_MODE])?,
        D_CONVOLUTION => {
            need(&[A_CONVOLUTION_COMP_TYPE, A_CONVOLUTION_CONV_MODE, A_CONVOLUTION_DILATIONS,
                   A_CONVOLUTION_FILTER_STRIDES, A_CONVOLUTION_PRE_PADDINGS])?;
            let n = d.i64s(A_CONVOLUTION_PRE_PADDINGS)?.len();
            g_conv(d, n + 2)?;
        }
        D_REDUCTION => need(&[A_REDUCTION_OPERATOR])?,
        D_OP_CONV_FWD | D_OP_CONV_BWD_DATA | D_OP_CONV_BWD_FILTER | D_OP_POINTWISE | D_OP_MATMUL | D_OP_REDUCTION
        | D_OP_NORM_FWD | D_OP_NORM_BWD => {
            // an operation the engine cannot run is still a valid one: heuristics then return no engine for its graph
            match op_of(d) {
                Err(CUDNN_STATUS_NOT_SUPPORTED) | Ok(_) => {}
                Err(e) => return Err(e),
            }
        }
        D_OPERATIONGRAPH => {
            need(&[A_OPERATIONGRAPH_HANDLE])?;
            if d.descs(A_OPERATIONGRAPH_OPS)?.is_empty() {
                return Err(fail("an operation graph without operations", CUDNN_STATUS_BAD_PARAM));
            }
        }
        D_ENGINEHEUR => {
            need(&[A_ENGINEHEUR_MODE])?;
            d.desc(A_ENGINEHEUR_OPERATION_GRAPH, D_OPERATIONGRAPH)?;
        }
        D_ENGINE => {
            d.desc(A_ENGINE_OPERATION_GRAPH, D_OPERATIONGRAPH)?;
            let ix = d.i64(A_ENGINE_GLOBAL_INDEX)?;
            if ix != 0 {
                return Err(fail(format!("engine {ix}: there is one engine (0)"), CUDNN_STATUS_NOT_SUPPORTED));
            }
        }
        D_ENGINECFG => {
            engine_graph(d)?;
        }
        D_EXECUTION_PLAN => {
            need(&[A_EXECUTION_PLAN_HANDLE])?;
            plan(engine_graph(d.desc(A_EXECUTION_PLAN_ENGINE_CONFIG, D_ENGINECFG)?)?)?;
        }
        D_VARIANT_PACK => {
            if d.i64s(A_VARIANT_PACK_UNIQUE_IDS)?.len() != d.ptrs(A_VARIANT_PACK_DATA_POINTERS)?.len() {
                return Err(fail("variant pack: unique ids and data pointers of different counts", CUDNN_STATUS_BAD_PARAM));
            }
            if d.has(A_VARIANT_PACK_WORKSPACE) {
                d.ptrs(A_VARIANT_PACK_WORKSPACE)?;
            }
        }
        _ => {}
    }
    Ok(())
}

unsafe fn exec_plan(h: *mut Handle, plan_d: cudnnBackendDescriptor_t, vp: cudnnBackendDescriptor_t) -> Result<(Plan, &'static Desc), cudnnStatus_t> {
    handle(h)?;
    let (pd, vd) = (desc(plan_d)?, desc(vp)?);
    if pd.kind != D_EXECUTION_PLAN || vd.kind != D_VARIANT_PACK || !pd.done || !vd.done {
        return Err(fail("Execute: a finalized execution plan and variant pack expected", CUDNN_STATUS_BAD_PARAM));
    }
    Ok((plan(engine_graph(pd.desc(A_EXECUTION_PLAN_ENGINE_CONFIG, D_ENGINECFG)?)?)?, vd))
}

entry! {
    fn cudnnBackendCreateDescriptor(kind: c_int, d: *mut cudnnBackendDescriptor_t) {
        if !(0..=D_LAST).contains(&kind) {
            return Err(fail(format!("backend descriptor type {kind}"), CUDNN_STATUS_BAD_PARAM));
        }
        create(d, Desc::new(kind))
    }
    fn cudnnBackendDestroyDescriptor(d: cudnnBackendDescriptor_t) {
        destroy(d)
    }
    fn cudnnBackendInitialize(d: cudnnBackendDescriptor_t) {
        let d = desc(d)?;
        *d = Desc::new(d.kind);
        Ok(())
    }
    fn cudnnBackendFinalize(d: cudnnBackendDescriptor_t) {
        let d = desc(d)?;
        if d.done {
            return Err(fail("a backend descriptor finalized twice", CUDNN_STATUS_BAD_PARAM));
        }
        finalize(d)?;
        d.done = true;
        Ok(())
    }
    fn cudnnBackendSetAttribute(d: cudnnBackendDescriptor_t, name: c_int, ty: c_int, count: i64, elems: *const c_void) {
        let d = desc(d)?;
        if d.done {
            return Err(fail("SetAttribute on a finalized backend descriptor", CUDNN_STATUS_BAD_PARAM));
        }
        let es = elem_size(ty).ok_or_else(|| fail(format!("attribute type {ty}"), CUDNN_STATUS_BAD_PARAM))?;
        if count < 0 || (count > 0 && elems.is_null()) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let n = count as usize;
        let a = if ty == T_BACKEND_DESCRIPTOR {
            Attr::Descs(copy_descs(n, elems)?)
        } else {
            let data = if n == 0 { Vec::new() } else { std::slice::from_raw_parts(elems as *const u8, n * es).to_vec() };
            Attr::Raw { ty, n, data }
        };
        d.attrs.insert(name, a);
        Ok(())
    }
    fn cudnnBackendGetAttribute(d: cudnnBackendDescriptor_t, name: c_int, ty: c_int, req: i64, count: *mut i64, elems: *mut c_void) {
        let d = desc(d)?;
        if count.is_null() && elems.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM_NULL_POINTER);
        }
        if let Some(a) = d.attrs.get(&name) {
            return give(a, ty, req, count, elems);
        }
        match derived(d, name, ty) {
            Some(a) => give(&a, ty, req, count, elems),
            None => {
                // an attribute that was not set: no elements
                if !count.is_null() {
                    *count = 0;
                }
                Ok(())
            }
        }
    }
    fn cudnnGetExecutionPlanWorkspaceSize(h: *mut Handle, plan_d: cudnnBackendDescriptor_t, _vp: cudnnBackendDescriptor_t, size: *mut usize) {
        handle(h)?;
        let p = desc(plan_d)?;
        if p.kind != D_EXECUTION_PLAN {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        out(size, 0)
    }
    fn cudnnBackendExecute(h: *mut Handle, plan_d: cudnnBackendDescriptor_t, vp: cudnnBackendDescriptor_t) {
        let (p, vd) = exec_plan(h, plan_d, vp)?;
        execute(&p, vd)
    }
    fn cudnnBackendPopulateCudaGraph(h: *mut Handle, plan_d: cudnnBackendDescriptor_t, vp: cudnnBackendDescriptor_t, _graph: *mut c_void) {
        exec_plan(h, plan_d, vp)?;
        Err(fail("cudnnBackendPopulateCudaGraph: library calls are not captured into graphs", CUDNN_STATUS_NOT_SUPPORTED))
    }
    fn cudnnBackendUpdateCudaGraph(h: *mut Handle, plan_d: cudnnBackendDescriptor_t, vp: cudnnBackendDescriptor_t, _graph: *mut c_void) {
        exec_plan(h, plan_d, vp)?;
        Err(fail("cudnnBackendUpdateCudaGraph: library calls are not captured into graphs", CUDNN_STATUS_NOT_SUPPORTED))
    }
}
