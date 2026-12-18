//! The RNN API of cuDNN 8 and 9 (the "v8" calls): RNN with ReLU or tanh, LSTM and GRU cells, one or two
//! directions, stacked layers, sequences of their own lengths in any of the three data layouts, inference and
//! training forward, backward data and backward weights. Each layer's input projection for all time steps is one
//! cuBLAS GEMM, each step one GEMM (the recurrent product) and one cell kernel (rnn_fwd / rnn_bwd); dW, dR and the
//! biases' gradients are a GEMM each over all steps.
//!
//! The weight space holds, per pseudo-layer (layer times directions, direction innermost), the gates' input
//! matrices W (gates x hidden rows of the layer's input size, gate after gate), their recurrent matrices R (hidden
//! columns), then the input-side and recurrent-side biases the bias mode has; cudnnGetRNNWeightParams gives each
//! gate's matrix and bias as a 3-dimensional [1, rows, cols] tensor. Gate order: LSTM input, forget, new memory,
//! output; GRU reset, update, new memory. The reserve space keeps, per pseudo-layer and step, the gates'
//! activations, h, c (GRU: the recurrent side of the new-memory gate), the layers' outputs, and the gates'
//! gradients that backward data leaves for backward weights.
//!
//! Not supported: projection (projSize below hiddenSize), skip input, half data, dropout between layers in
//! training.

use super::*;

const MODE_RELU: c_int = 0;
const MODE_TANH: c_int = 1;
const MODE_LSTM: c_int = 2;
const MODE_GRU: c_int = 3;
const BIAS_SINGLE_INP: c_int = 1;
const BIAS_DOUBLE: c_int = 2;
const BIAS_SINGLE_REC: c_int = 3;
const DIR_BI: c_int = 1;
const INPUT_LINEAR: c_int = 0;
const LAYOUT_SEQ_UNPACKED: c_int = 0;
const LAYOUT_SEQ_PACKED: c_int = 1;
const LAYOUT_BATCH_UNPACKED: c_int = 2;
const FWD_TRAINING: c_int = 1;
const WGRAD_ADD: c_int = 0;
const CLIP_MINMAX: c_int = 1;

pub struct Rnn {
    algo: c_int,
    mode: c_int,
    bias: c_int,
    dir: c_int,
    input_mode: c_int,
    dt: c_int,
    math_prec: c_int,
    math_type: c_int,
    input: i32,
    hidden: i32,
    proj: i32,
    layers: i32,
    dropout: cudnnDropoutDescriptor_t,
    aux: c_uint,
    clip: c_int,
    clip_nan: c_int,
    lclip: f64,
    rclip: f64,
}
pub type cudnnRNNDescriptor_t = *mut Rnn;

pub struct RnnData {
    dt: c_int,
    layout: c_int,
    max_t: i32,
    batch: i32,
    vec: i32,
    lens: Vec<i32>,
    fill: Option<f64>,
}
pub type cudnnRNNDataDescriptor_t = *mut RnnData;

/// Weight-space offsets of a pseudo-layer, in elements: W, R, input-side bias, recurrent-side bias (None: absent)
struct WOff {
    w: u64,
    r: u64,
    bw: Option<u64>,
    br: Option<u64>,
}

impl Rnn {
    fn gates(&self) -> i32 {
        match self.mode {
            MODE_LSTM => 4,
            MODE_GRU => 3,
            MODE_RELU | MODE_TANH => 1,
            _ => 1,
        }
    }
    fn dirs(&self) -> i32 {
        if self.dir == DIR_BI { 2 } else { 1 }
    }
    fn in_size(&self, l: i32) -> i32 {
        if l == 0 { self.input } else { self.hidden * self.dirs() }
    }
    fn ty(&self) -> Result<Ty, cudnnStatus_t> {
        if !(MODE_RELU..=MODE_GRU).contains(&self.mode) || !(0..=3).contains(&self.bias) || !(0..=1).contains(&self.dir) {
            return Err(fail("RNN: bad cell, bias or direction mode", CUDNN_STATUS_BAD_PARAM));
        }
        if self.input <= 0 || self.hidden <= 0 || self.layers <= 0 {
            return Err(fail("RNN: sizes must be positive", CUDNN_STATUS_BAD_PARAM));
        }
        if self.proj != self.hidden {
            return Err(fail("RNN: projection (projSize below hiddenSize) is not supported", CUDNN_STATUS_NOT_SUPPORTED));
        }
        if self.input_mode != INPUT_LINEAR {
            return Err(fail("RNN: skip input is not supported", CUDNN_STATUS_NOT_SUPPORTED));
        }
        let t = Ty::of(self.dt)?;
        if t == Ty::F16 || self.math_prec != self.dt {
            return Err(fail("RNN: float and double data (with the same math precision) are supported", CUDNN_STATUS_NOT_SUPPORTED));
        }
        Ok(t)
    }
    /// each pseudo-layer's offsets and the total, in elements
    fn wlayout(&self) -> (Vec<WOff>, u64) {
        let (gh, h) = ((self.gates() * self.hidden) as u64, self.hidden as u64);
        let mut v = Vec::new();
        let mut at = 0u64;
        for l in 0..self.layers {
            for _ in 0..self.dirs() {
                let w = at;
                at += gh * self.in_size(l) as u64;
                let r = at;
                at += gh * h;
                let bw = matches!(self.bias, BIAS_SINGLE_INP | BIAS_DOUBLE).then(|| { at += gh; at - gh });
                let br = matches!(self.bias, BIAS_DOUBLE | BIAS_SINGLE_REC).then(|| { at += gh; at - gh });
                v.push(WOff { w, r, bw, br });
            }
        }
        (v, at)
    }
}

/// Where a step's rows are in the user's x / y: (time t, batch b) is row r0(t) + b rs(t)
struct Rows {
    layout: c_int,
    t: i32,
    b: i32,
    offs: Vec<i32>,
    /// rows in all
    n: i32,
}

impl Rows {
    fn of(d: &RnnData) -> Result<Rows, cudnnStatus_t> {
        let (t, b) = (d.max_t, d.batch);
        let mut offs = vec![0; t as usize + 1];
        if d.layout == LAYOUT_SEQ_PACKED {
            if d.lens.windows(2).any(|w| w[0] < w[1]) {
                return Err(fail("RNN: a packed layout needs sequences sorted by decreasing length", CUDNN_STATUS_BAD_PARAM));
            }
            for s in 0..t as usize {
                offs[s + 1] = offs[s] + d.lens.iter().filter(|&&l| l > s as i32).count() as i32;
            }
        }
        let n = if d.layout == LAYOUT_SEQ_PACKED { offs[t as usize] } else { t * b };
        Ok(Rows { layout: d.layout, t, b, offs, n })
    }
    /// the rows of a step in the layers' own outputs (sequence major, unpacked)
    fn inner(t: i32, b: i32) -> Rows {
        Rows { layout: LAYOUT_SEQ_UNPACKED, t, b, offs: vec![], n: t * b }
    }
    fn at(&self, s: i32) -> (i32, i32) {
        match self.layout {
            LAYOUT_BATCH_UNPACKED => (s, self.t),
            LAYOUT_SEQ_PACKED => (self.offs[s as usize], 1),
            _ => (s * self.b, 1),
        }
    }
    /// whether every (t, b) has a row (ended sequences' rows written: zeros, padding)
    fn full(&self) -> bool {
        self.layout != LAYOUT_SEQ_PACKED
    }
}

/// The reserve space's parts, in elements: per pseudo-layer gates, h, c, the recurrent-side gate gradients, the
/// input-side ones; the layers' outputs but the last's
struct Res {
    p: Vec<[u64; 5]>,
    outs: Vec<u64>,
    total: u64,
}

fn res_layout(r: &Rnn, t: i32, b: i32, rows0: i32) -> Res {
    let (gh, h) = ((r.gates() * r.hidden) as u64, r.hidden as u64);
    let tb = t as u64 * b as u64;
    let mut at = 0u64;
    let mut p = Vec::new();
    let mut take = |n: u64| { at += n; at - n };
    for l in 0..r.layers {
        let rows = if l == 0 { rows0 as u64 } else { tb };
        for _ in 0..r.dirs() {
            p.push([take(tb * gh), take(tb * h), take(tb * h), take(tb * gh), take(rows * gh)]);
        }
    }
    let outs = (0..r.layers - 1).map(|_| take(tb * (r.dirs() as u64 * h))).collect();
    Res { p, outs, total: at }
}

unsafe fn rnn<'a>(d: cudnnRNNDescriptor_t) -> Result<&'a mut Rnn, cudnnStatus_t> {
    d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)
}

unsafe fn rdata<'a>(d: cudnnRNNDataDescriptor_t) -> Result<&'a RnnData, cudnnStatus_t> {
    d.as_ref().filter(|d| d.batch > 0).ok_or(CUDNN_STATUS_BAD_PARAM)
}

fn gemm(t: Ty, ta: c_int, tb: c_int, m: i32, n: i32, k: i32, a: u64, lda: i32, b: u64, ldb: i32, beta: f64, c: u64,
        ldc: i32) -> R {
    unsafe {
        blas(crate::blas::gemm_launch(t.gemm(), ta, tb, m, n, k, t.scal_bytes(1.0), a, lda, 0, b, ldb, 0,
                                      t.scal_bytes(beta), c, ldc, 0, 1))
    }
}

/// x's and y's descriptors against the RNN: (type, x rows, steps, batch)
unsafe fn check_io(r: &Rnn, xd: &RnnData, yd: &RnnData) -> Result<(Ty, Rows), cudnnStatus_t> {
    let t = r.ty()?;
    if xd.dt != r.dt || yd.dt != r.dt || xd.vec != r.input || yd.vec != r.hidden * r.dirs() || xd.batch != yd.batch
        || xd.max_t != yd.max_t || xd.layout != yd.layout || xd.lens != yd.lens
    {
        return Err(fail("RNN: x / y descriptors do not match the RNN or each other", CUDNN_STATUS_BAD_PARAM));
    }
    if xd.max_t <= 0 || xd.lens.iter().any(|&l| l < 0 || l > xd.max_t) {
        return Err(fail("RNN: sequence lengths outside [0, maxSeqLength]", CUDNN_STATUS_BAD_PARAM));
    }
    Ok((t, Rows::of(xd)?))
}

/// The h / c descriptor: [layers x directions, batch, hidden], packed
unsafe fn check_state(r: &Rnn, d: cudnnTensorDescriptor_t, b: i32, needed: bool) -> R {
    if !needed {
        return Ok(());
    }
    let s = tensor(d)?;
    if s.dims() != [r.layers * r.dirs(), b, r.hidden] || !s.packed() || s.dt != r.dt {
        return Err(fail(format!("RNN: h / c descriptor {:?} for [{}, {b}, {}]", s.dims(), r.layers * r.dirs(), r.hidden),
                        CUDNN_STATUS_BAD_PARAM));
    }
    Ok(())
}

/// a device buffer of zeros of n elements (no launch)
fn zeros_of(t: Ty, n: u64) -> Result<Tmp, cudnnStatus_t> {
    Tmp::with(&vec![0u8; (n * t.size()).max(16) as usize])
        .map_err(|e| fail(format!("cannot allocate: {e}"), CUDNN_STATUS_ALLOC_FAILED))
}

fn ones_of(t: Ty, n: u64) -> Result<Tmp, cudnnStatus_t> {
    let r = match t {
        Ty::F64 => Tmp::with(&vec![1.0f64; n.max(1) as usize]),
        _ => Tmp::with(&vec![1.0f32; n.max(1) as usize]),
    };
    r.map_err(|e| fail(format!("cannot allocate: {e}"), CUDNN_STATUS_ALLOC_FAILED))
}

fn lens_of(d: &RnnData) -> Result<Tmp, cudnnStatus_t> {
    Tmp::with(&d.lens).map_err(|e| fail(format!("cannot allocate: {e}"), CUDNN_STATUS_ALLOC_FAILED))
}

unsafe fn dcopy(t: Ty, n: u64, src: u64, dst: u64) -> R {
    copy(t, &[i32n(n)?], &[1], src, &[1], dst)
}

/// the reserve: the caller's (checked against the size), or a temporary (inference)
fn reserve_at(need: u64, given: u64, size: usize, keep: &mut Vec<Tmp>) -> Result<u64, cudnnStatus_t> {
    if given != 0 {
        if (size as u64) < need {
            return Err(fail(format!("RNN: reserve space of {size} bytes, {need} needed"), CUDNN_STATUS_BAD_PARAM));
        }
        return Ok(given);
    }
    let b = tmp(need.max(16))?;
    let q = b.0;
    keep.push(b);
    Ok(q)
}

#[allow(clippy::too_many_arguments)]
unsafe fn forward(r: &Rnn, train: bool, xd: &RnnData, x: u64, yd: &RnnData, y: u64, hx: u64, hy: u64, cx: u64, cy: u64,
                  w: u64, wsize: usize, reserve: u64, rsize: usize) -> R {
    let (t, xr) = check_io(r, xd, yd)?;
    if train && r.layers > 1 && r.dropout.as_ref().is_some_and(|d| d.p > 0.0) {
        return Err(fail("RNN: dropout between layers in training is not supported", CUDNN_STATUS_NOT_SUPPORTED));
    }
    let es = t.size();
    let (wl, wtotal) = r.wlayout();
    if (wsize as u64) < wtotal * es {
        return Err(fail("RNN: weight space too small", CUDNN_STATUS_BAD_PARAM));
    }
    let (tt, b, h, g) = (xr.t, xr.b, r.hidden, r.gates());
    let gh = g * h;
    let lstm = r.mode == MODE_LSTM;
    let res = res_layout(r, tt, b, xr.n);
    let mut keep = Vec::new();
    let rv = reserve_at(res.total * es, if train { reserve } else { 0 }, rsize, &mut keep)?;
    let at = |e: u64| rv + e * es;
    let zero = zeros_of(t, (b as u64 * h as u64).max(gh as u64))?;
    let lens = lens_of(xd)?;
    let xw = tmp((xr.n.max(tt * b) as u64 * gh as u64).max(1) * es)?;
    let rh = tmp((b as u64 * gh as u64).max(1) * es)?;
    let bh = b as u64 * h as u64;
    let inner = Rows::inner(tt, b);
    let (clip, lo, hi) = (lstm && r.clip == CLIP_MINMAX, r.lclip, r.rclip);
    for l in 0..r.layers {
        let (inp, iw, irows) = if l == 0 { (x, r.input, &xr) } else { (at(res.outs[l as usize - 1]), h * r.dirs(), &inner) };
        let last = l == r.layers - 1;
        let (out, orows, fill) = if last {
            (y, &xr, yd.fill.filter(|_| xr.full()))
        } else {
            (at(res.outs[l as usize]), &inner, Some(0.0))
        };
        for d in 0..r.dirs() {
            let p = (l * r.dirs() + d) as usize;
            let o = &wl[p];
            let [gates, hs, cs, _, _] = res.p[p];
            gemm(t, 1, 0, gh, irows.n, iw, w + o.w * es, iw, inp, iw, 0.0, xw.0, gh)?;
            let h0 = if hx != 0 { hx + p as u64 * bh * es } else { zero.0 };
            let c0 = if cx != 0 && lstm { cx + p as u64 * bh * es } else { zero.0 };
            let (mut hp, mut cp) = (h0, c0);
            let steps: Vec<i32> = if d == 0 { (0..tt).collect() } else { (0..tt).rev().collect() };
            for &s in &steps {
                gemm(t, 1, 0, gh, b, h, w + o.r * es, h, hp, h, 0.0, rh.0, gh)?;
                let (hn, cn) = (at(hs + s as u64 * bh), at(cs + s as u64 * bh));
                let (xr0, xrs) = irows.at(s);
                let (yr0, yrs) = orows.at(s);
                let n = i32n(bh)?;
                launch1(&format!("rnn_fwd_{}", t.sfx()), bh, &[
                    i32a(n), i32a(h), i32a(r.mode), ptr(xw.0), i32a(xr0), i32a(xrs), ptr(rh.0),
                    ptr(o.bw.map_or(zero.0, |v| w + v * es)), ptr(o.br.map_or(zero.0, |v| w + v * es)), ptr(hp), ptr(cp),
                    ptr(hn), ptr(cn), ptr(at(gates + s as u64 * b as u64 * gh as u64)), ptr(out), i32a(yr0), i32a(yrs),
                    i32a(h * r.dirs()), i32a(d * h), i32a(fill.is_some() as i32), t.arg(fill.unwrap_or(0.0)), ptr(lens.0),
                    i32a(s), i32a(clip as i32), t.arg(lo), t.arg(hi),
                ])?;
                (hp, cp) = (hn, cn);
            }
            if hy != 0 {
                dcopy(t, bh, hp, hy + p as u64 * bh * es)?;
            }
            if cy != 0 && lstm {
                dcopy(t, bh, cp, cy + p as u64 * bh * es)?;
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
unsafe fn backward_data(r: &Rnn, yd: &RnnData, dy: u64, xd: &RnnData, dx: u64, hx: u64, dhy: u64, dhx: u64, cx: u64,
                        dcy: u64, dcx: u64, w: u64, wsize: usize, reserve: u64, rsize: usize) -> R {
    let (t, xr) = check_io(r, xd, yd)?;
    let es = t.size();
    let (wl, wtotal) = r.wlayout();
    if (wsize as u64) < wtotal * es {
        return Err(fail("RNN: weight space too small", CUDNN_STATUS_BAD_PARAM));
    }
    let (tt, b, h, g) = (xr.t, xr.b, r.hidden, r.gates());
    let gh = g * h;
    let lstm = r.mode == MODE_LSTM;
    let res = res_layout(r, tt, b, xr.n);
    if reserve == 0 || (rsize as u64) < res.total * es {
        return Err(fail("RNN: backward needs the training forward's reserve space", CUDNN_STATUS_BAD_PARAM));
    }
    let at = |e: u64| reserve + e * es;
    let bh = b as u64 * h as u64;
    let zero = zeros_of(t, bh.max(gh as u64))?;
    let lens = lens_of(xd)?;
    let inner = Rows::inner(tt, b);
    let (dh0, dh1, dc) = (tmp(bh.max(1) * es)?, tmp(bh.max(1) * es)?, tmp(bh.max(1) * es)?);
    // the layers' input gradients (each read by the layer below)
    let mut held: Vec<Tmp> = Vec::new();
    let (clip, lo, hi) = (lstm && r.clip == CLIP_MINMAX, r.lclip, r.rclip);
    // the gradient coming into the layer's output: dy, then the layer above's dx
    let (mut cur, mut crows_inner) = (dy, false);
    for l in (0..r.layers).rev() {
        let (iw, wrows) = if l == 0 { (r.input, &xr) } else { (h * r.dirs(), &inner) };
        let crows = if crows_inner { &inner } else { &xr };
        for d in 0..r.dirs() {
            let p = (l * r.dirs() + d) as usize;
            let o = &wl[p];
            let [gates, hs, cs, drg, dwg] = res.p[p];
            let (mut dh, mut dhp) = (dh0.0, dh1.0);
            dcopy(t, bh, if dhy != 0 { dhy + p as u64 * bh * es } else { zero.0 }, dh)?;
            dcopy(t, bh, if dcy != 0 && lstm { dcy + p as u64 * bh * es } else { zero.0 }, dc.0)?;
            let h0 = if hx != 0 { hx + p as u64 * bh * es } else { zero.0 };
            let c0 = if cx != 0 && lstm { cx + p as u64 * bh * es } else { zero.0 };
            let steps: Vec<i32> = if d == 0 { (0..tt).rev().collect() } else { (0..tt).collect() };
            for &s in &steps {
                // the state before this step: the previous step's in the direction's order
                let prev = if d == 0 { s - 1 } else { s + 1 };
                let (hp, cp) = if prev < 0 || prev >= tt {
                    (h0, c0)
                } else {
                    (at(hs + prev as u64 * bh), at(cs + prev as u64 * bh))
                };
                let (dr0, drs) = crows.at(s);
                let (wr0, wrs) = wrows.at(s);
                let drg_s = at(drg + s as u64 * b as u64 * gh as u64);
                let n = i32n(bh)?;
                launch1(&format!("rnn_bwd_{}", t.sfx()), bh, &[
                    i32a(n), i32a(h), i32a(r.mode), ptr(cur), i32a(dr0), i32a(drs), i32a(h * r.dirs()), i32a(d * h),
                    ptr(dh), ptr(dc.0), ptr(at(gates + s as u64 * b as u64 * gh as u64)), ptr(at(hs + s as u64 * bh)),
                    ptr(hp), ptr(at(cs + s as u64 * bh)), ptr(cp), ptr(at(dwg)), i32a(wr0), i32a(wrs),
                    i32a(wrows.full() as i32), ptr(drg_s), ptr(dhp), ptr(lens.0), i32a(s), i32a(clip as i32), t.arg(lo),
                    t.arg(hi),
                ])?;
                gemm(t, 0, 0, h, b, gh, w + o.r * es, h, drg_s, gh, 1.0, dhp, h)?;
                std::mem::swap(&mut dh, &mut dhp);
            }
            if dhx != 0 {
                dcopy(t, bh, dh, dhx + p as u64 * bh * es)?;
            }
            if dcx != 0 && lstm {
                dcopy(t, bh, dc.0, dcx + p as u64 * bh * es)?;
            }
        }
        // the layer's dx: sum over the directions of dWg W
        let target = if l == 0 {
            dx
        } else {
            let b2 = tmp((inner.n as u64 * iw as u64).max(1) * es)?;
            let q = b2.0;
            held.push(b2);
            q
        };
        for d in 0..r.dirs() {
            let p = (l * r.dirs() + d) as usize;
            gemm(t, 0, 0, iw, wrows.n, gh, w + wl[p].w * es, iw, at(res.p[p][4]), gh, if d == 0 { 0.0 } else { 1.0 }, target, iw)?;
        }
        cur = target;
        crows_inner = true;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
unsafe fn backward_weights(r: &Rnn, add: bool, xd: &RnnData, x: u64, hx: u64, yd: &RnnData, dw: u64, wsize: usize,
                           reserve: u64, rsize: usize) -> R {
    let (t, xr) = check_io(r, xd, yd)?;
    let es = t.size();
    let (wl, wtotal) = r.wlayout();
    if (wsize as u64) < wtotal * es {
        return Err(fail("RNN: weight space too small", CUDNN_STATUS_BAD_PARAM));
    }
    let (tt, b, h, g) = (xr.t, xr.b, r.hidden, r.gates());
    let gh = g * h;
    let res = res_layout(r, tt, b, xr.n);
    if reserve == 0 || (rsize as u64) < res.total * es {
        return Err(fail("RNN: backward needs the training forward's reserve space", CUDNN_STATUS_BAD_PARAM));
    }
    let at = |e: u64| reserve + e * es;
    let bh = b as u64 * h as u64;
    let tb = tt * b;
    let ones = ones_of(t, xr.n.max(tb) as u64)?;
    let b0 = if add { 1.0 } else { 0.0 };
    for l in 0..r.layers {
        let (inp, iw, rows) = if l == 0 { (x, r.input, xr.n) } else { (at(res.outs[l as usize - 1]), h * r.dirs(), tb) };
        for d in 0..r.dirs() {
            let p = (l * r.dirs() + d) as usize;
            let o = &wl[p];
            let [_, hs, _, drg, dwg] = res.p[p];
            // dW += input^T dWg
            gemm(t, 0, 1, iw, gh, rows, inp, iw, at(dwg), gh, b0, dw + o.w * es, iw)?;
            // dR += h(t - 1)^T dRg over the steps, the first step's against hx
            let dr = dw + o.r * es;
            let mut first = true;
            let mut beta = || if std::mem::replace(&mut first, false) { b0 } else { 1.0 };
            let (rest_h, rest_g, first_g) = if d == 0 {
                (at(hs), at(drg + b as u64 * gh as u64), at(drg))
            } else {
                (at(hs + bh), at(drg), at(drg + (tt - 1) as u64 * b as u64 * gh as u64))
            };
            if tt > 1 {
                gemm(t, 0, 1, h, gh, (tt - 1) * b, rest_h, h, rest_g, gh, beta(), dr, h)?;
            }
            if hx != 0 {
                gemm(t, 0, 1, h, gh, b, hx + p as u64 * bh * es, h, first_g, gh, beta(), dr, h)?;
            }
            if first && !add {
                ew(t, &Ew::op(8, 0.0, 0.0, 0.0), &[gh * h], &[1], dr, &[1], dr, &[1], dr)?;
            }
            if let Some(bw) = o.bw {
                gemm(t, 0, 0, gh, 1, rows, at(dwg), gh, ones.0, rows, b0, dw + bw * es, gh)?;
            }
            if let Some(br) = o.br {
                gemm(t, 0, 0, gh, 1, tb, at(drg), gh, ones.0, tb, b0, dw + br * es, gh)?;
            }
        }
    }
    Ok(())
}

unsafe fn host_scalar(dt: c_int, p: *const c_void) -> Result<Option<f64>, cudnnStatus_t> {
    if p.is_null() {
        return Ok(None);
    }
    Ok(Some(match Ty::of(dt)? {
        Ty::F32 => *(p as *const f32) as f64,
        Ty::F64 => *(p as *const f64),
        Ty::F16 => half_to_f64(*(p as *const u16)),
    }))
}

entry! {
    fn cudnnCreateRNNDescriptor(d: *mut cudnnRNNDescriptor_t) {
        create(d, Rnn { algo: 0, mode: MODE_LSTM, bias: BIAS_DOUBLE, dir: 0, input_mode: INPUT_LINEAR, dt: DATA_FLOAT,
                        math_prec: DATA_FLOAT, math_type: 0, input: 0, hidden: 0, proj: 0, layers: 0,
                        dropout: std::ptr::null_mut(), aux: 0, clip: 0, clip_nan: 0, lclip: 0.0, rclip: 0.0 })
    }
    fn cudnnDestroyRNNDescriptor(d: cudnnRNNDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetRNNDescriptor_v8(d: cudnnRNNDescriptor_t, algo: c_int, mode: c_int, bias: c_int, dir: c_int, input_mode: c_int, dt: c_int, math_prec: c_int, math_type: c_int, input: i32, hidden: i32, proj: i32, layers: i32, dropout: cudnnDropoutDescriptor_t, aux: c_uint) {
        let r = rnn(d)?;
        if !(MODE_RELU..=MODE_GRU).contains(&mode) || !(0..=3).contains(&bias) || !(0..=1).contains(&dir)
            || !(0..=1).contains(&input_mode) || input <= 0 || hidden <= 0 || proj <= 0 || proj > hidden || layers <= 0
            || !(0..=3).contains(&algo)
        {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        Ty::of(dt)?;
        let (clip, clip_nan, lclip, rclip) = (r.clip, r.clip_nan, r.lclip, r.rclip);
        *r = Rnn { algo, mode, bias, dir, input_mode, dt, math_prec, math_type, input, hidden, proj, layers, dropout, aux,
                   clip, clip_nan, lclip, rclip };
        Ok(())
    }
    fn cudnnGetRNNDescriptor_v8(d: cudnnRNNDescriptor_t, algo: *mut c_int, mode: *mut c_int, bias: *mut c_int, dir: *mut c_int, input_mode: *mut c_int, dt: *mut c_int, math_prec: *mut c_int, math_type: *mut c_int, input: *mut i32, hidden: *mut i32, proj: *mut i32, layers: *mut i32, dropout: *mut cudnnDropoutDescriptor_t, aux: *mut c_uint) {
        let r = rnn(d)?;
        macro_rules! put { ($($p:ident = $v:expr),*) => {$( if !$p.is_null() { *$p = $v; } )*} }
        put!(algo = r.algo, mode = r.mode, bias = r.bias, dir = r.dir, input_mode = r.input_mode, dt = r.dt,
             math_prec = r.math_prec, math_type = r.math_type, input = r.input, hidden = r.hidden, proj = r.proj,
             layers = r.layers, dropout = r.dropout, aux = r.aux);
        Ok(())
    }
    fn cudnnRNNSetClip_v8(d: cudnnRNNDescriptor_t, mode: c_int, nan: c_int, lclip: c_double, rclip: c_double) {
        let r = rnn(d)?;
        if !(0..=1).contains(&mode) || (mode == CLIP_MINMAX && lclip > rclip) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        (r.clip, r.clip_nan, r.lclip, r.rclip) = (mode, nan, lclip, rclip);
        Ok(())
    }
    fn cudnnRNNSetClip_v9(d: cudnnRNNDescriptor_t, mode: c_int, lclip: c_double, rclip: c_double) {
        let r = rnn(d)?;
        if !(0..=1).contains(&mode) || (mode == CLIP_MINMAX && lclip > rclip) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        (r.clip, r.lclip, r.rclip) = (mode, lclip, rclip);
        Ok(())
    }
    fn cudnnRNNGetClip_v8(d: cudnnRNNDescriptor_t, mode: *mut c_int, nan: *mut c_int, lclip: *mut c_double, rclip: *mut c_double) {
        let r = rnn(d)?;
        out(mode, r.clip)?;
        out(nan, r.clip_nan)?;
        out(lclip, r.lclip)?;
        out(rclip, r.rclip)
    }
    fn cudnnRNNGetClip_v9(d: cudnnRNNDescriptor_t, mode: *mut c_int, lclip: *mut c_double, rclip: *mut c_double) {
        let r = rnn(d)?;
        out(mode, r.clip)?;
        out(lclip, r.lclip)?;
        out(rclip, r.rclip)
    }
    fn cudnnBuildRNNDynamic(h: *mut Handle, d: cudnnRNNDescriptor_t, _mini_batch: c_int) {
        handle(h)?;
        rnn(d)?;
        Ok(())
    }
    fn cudnnCreateRNNDataDescriptor(d: *mut cudnnRNNDataDescriptor_t) {
        create(d, RnnData { dt: DATA_FLOAT, layout: 0, max_t: 0, batch: 0, vec: 0, lens: vec![], fill: None })
    }
    fn cudnnDestroyRNNDataDescriptor(d: cudnnRNNDataDescriptor_t) {
        destroy(d)
    }
    fn cudnnSetRNNDataDescriptor(d: cudnnRNNDataDescriptor_t, dt: c_int, layout: c_int, max_t: c_int, batch: c_int, vec: c_int, lens: *const c_int, fill: *const c_void) {
        let dd = d.as_mut().ok_or(CUDNN_STATUS_BAD_PARAM)?;
        Ty::of(dt)?;
        if !(0..=2).contains(&layout) || max_t <= 0 || batch <= 0 || vec <= 0 || lens.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let l = std::slice::from_raw_parts(lens, batch as usize).to_vec();
        if l.iter().any(|&v| v < 0 || v > max_t) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        *dd = RnnData { dt, layout, max_t, batch, vec, lens: l, fill: host_scalar(dt, fill)? };
        Ok(())
    }
    fn cudnnGetRNNDataDescriptor(d: cudnnRNNDataDescriptor_t, dt: *mut c_int, layout: *mut c_int, max_t: *mut c_int, batch: *mut c_int, vec: *mut c_int, requested: c_int, lens: *mut c_int, fill: *mut c_void) {
        let dd = rdata(d)?;
        out(dt, dd.dt)?;
        out(layout, dd.layout)?;
        out(max_t, dd.max_t)?;
        out(batch, dd.batch)?;
        out(vec, dd.vec)?;
        if !lens.is_null() {
            for (j, &v) in dd.lens.iter().take(requested.max(0) as usize).enumerate() {
                *lens.add(j) = v;
            }
        }
        if !fill.is_null() {
            let v = dd.fill.unwrap_or(0.0);
            match Ty::of(dd.dt)? {
                Ty::F32 => *(fill as *mut f32) = v as f32,
                Ty::F64 => *(fill as *mut f64) = v,
                Ty::F16 => *(fill as *mut u16) = 0,
            }
        }
        Ok(())
    }
    fn cudnnGetRNNWeightSpaceSize(h: *mut Handle, d: cudnnRNNDescriptor_t, size: *mut usize) {
        handle(h)?;
        let r = rnn(d)?;
        let t = r.ty()?;
        out(size, (r.wlayout().1 * t.size()) as usize)
    }
    fn cudnnGetRNNTempSpaceSizes(h: *mut Handle, d: cudnnRNNDescriptor_t, mode: c_int, xd: cudnnRNNDataDescriptor_t, ws: *mut usize, rs: *mut usize) {
        handle(h)?;
        let r = rnn(d)?;
        let t = r.ty()?;
        let x = rdata(xd)?;
        let rows = Rows::of(x)?;
        let need = res_layout(r, rows.t, rows.b, rows.n).total * t.size();
        // (the work space is the library's own: none is asked for)
        out(ws, 16)?;
        if !rs.is_null() {
            *rs = if mode == FWD_TRAINING { need as usize } else { 0 };
        }
        Ok(())
    }
    fn cudnnGetRNNWeightParams(h: *mut Handle, d: cudnnRNNDescriptor_t, layer: i32, wsize: usize, w: *const c_void, lin: i32, md: cudnnTensorDescriptor_t, maddr: *mut *mut c_void, bd: cudnnTensorDescriptor_t, baddr: *mut *mut c_void) {
        handle(h)?;
        let r = rnn(d)?;
        let t = r.ty()?;
        let (wl, total) = r.wlayout();
        let g = r.gates();
        if layer < 0 || layer as usize >= wl.len() || lin < 0 || lin >= 2 * g || (!w.is_null() && (wsize as u64) < total * t.size()) {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        let o = &wl[layer as usize];
        let (rec, gi) = (lin >= g, (lin % g) as u64);
        let hh = r.hidden;
        let cols = if rec { hh } else { r.in_size(layer / r.dirs()) };
        let es = t.size();
        let base = w as u64;
        let m = (if rec { o.r } else { o.w }) + gi * hh as u64 * cols as u64;
        if !md.is_null() {
            *tensor(md)? = Tensor { dt: r.dt, nd: 3, dims: dims3(1, hh, cols), strides: dims3(hh * cols, cols, 1) };
        }
        if !maddr.is_null() {
            *maddr = (base + m * es) as *mut c_void;
        }
        let bo = if rec { o.br } else { o.bw };
        if !bd.is_null() {
            let bt = tensor(bd)?;
            *bt = match bo {
                Some(_) => Tensor { dt: r.dt, nd: 3, dims: dims3(1, hh, 1), strides: dims3(hh, 1, 1) },
                None => Tensor { dt: r.dt, nd: 0, dims: [1; DIM_MAX], strides: [1; DIM_MAX] },
            };
        }
        if !baddr.is_null() {
            *baddr = bo.map_or(std::ptr::null_mut(), |b| (base + (b + gi * hh as u64) * es) as *mut c_void);
        }
        Ok(())
    }
    fn cudnnRNNForward(h: *mut Handle, d: cudnnRNNDescriptor_t, mode: c_int, _dev_lens: *const i32, xd: cudnnRNNDataDescriptor_t, x: *const c_void, yd: cudnnRNNDataDescriptor_t, y: *mut c_void, hd: cudnnTensorDescriptor_t, hx: *const c_void, hy: *mut c_void, cd: cudnnTensorDescriptor_t, cx: *const c_void, cy: *mut c_void, wsize: usize, w: *const c_void, _wss: usize, _ws: *mut c_void, rsize: usize, reserve: *mut c_void) {
        handle(h)?;
        let r = rnn(d)?;
        let (xd, yd) = (rdata(xd)?, rdata(yd)?);
        check_state(r, hd, xd.batch, !hx.is_null() || !hy.is_null())?;
        check_state(r, cd, xd.batch, r.mode == MODE_LSTM && (!cx.is_null() || !cy.is_null()))?;
        forward(r, mode == FWD_TRAINING, xd, x as u64, yd, y as u64, hx as u64, hy as u64, cx as u64, cy as u64, w as u64,
                wsize, reserve as u64, rsize)
    }
    fn cudnnRNNBackwardData_v8(h: *mut Handle, d: cudnnRNNDescriptor_t, _dev_lens: *const i32, yd: cudnnRNNDataDescriptor_t, _y: *const c_void, dy: *const c_void, xd: cudnnRNNDataDescriptor_t, dx: *mut c_void, hd: cudnnTensorDescriptor_t, hx: *const c_void, dhy: *const c_void, dhx: *mut c_void, cd: cudnnTensorDescriptor_t, cx: *const c_void, dcy: *const c_void, dcx: *mut c_void, wsize: usize, w: *const c_void, _wss: usize, _ws: *mut c_void, rsize: usize, reserve: *mut c_void) {
        handle(h)?;
        let r = rnn(d)?;
        let (xd, yd) = (rdata(xd)?, rdata(yd)?);
        check_state(r, hd, xd.batch, !hx.is_null() || !dhy.is_null() || !dhx.is_null())?;
        check_state(r, cd, xd.batch, r.mode == MODE_LSTM && (!cx.is_null() || !dcy.is_null() || !dcx.is_null()))?;
        if dx.is_null() || dy.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        backward_data(r, yd, dy as u64, xd, dx as u64, hx as u64, dhy as u64, dhx as u64, cx as u64, dcy as u64, dcx as u64,
                      w as u64, wsize, reserve as u64, rsize)
    }
    fn cudnnRNNBackwardWeights_v8(h: *mut Handle, d: cudnnRNNDescriptor_t, add: c_int, _dev_lens: *const i32, xd: cudnnRNNDataDescriptor_t, x: *const c_void, hd: cudnnTensorDescriptor_t, hx: *const c_void, yd: cudnnRNNDataDescriptor_t, _y: *const c_void, wsize: usize, dw: *mut c_void, _wss: usize, _ws: *mut c_void, rsize: usize, reserve: *mut c_void) {
        handle(h)?;
        let r = rnn(d)?;
        let (xd, yd) = (rdata(xd)?, rdata(yd)?);
        check_state(r, hd, xd.batch, !hx.is_null())?;
        if dw.is_null() || x.is_null() {
            return Err(CUDNN_STATUS_BAD_PARAM);
        }
        backward_weights(r, add == WGRAD_ADD, xd, x as u64, hx as u64, yd, dw as u64, wsize, reserve as u64, rsize)
    }
}

fn dims3(a: i32, b: i32, c: i32) -> [i32; DIM_MAX] {
    let mut d = [1; DIM_MAX];
    d[..3].copy_from_slice(&[a, b, c]);
    d
}
