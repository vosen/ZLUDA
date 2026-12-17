//! The rest of cuSPARSE's legacy helpers on the host: the prune family (dense or CSR to CSR, by a threshold or by a
//! percentage; S, D and H), csru2csr / csr2csru (sorting each row's columns and undoing it), csrcolor (a greedy
//! coloring of the rows), Rot (a Givens rotation of a sparse and a dense vector), and the logger (nothing logged).

use super::*;

// ------------------------------------------------------------------------------------------------ prune

/// the prune family's value types
#[derive(Clone, Copy, PartialEq)]
enum PT {
    H,
    S,
    D,
}

impl PT {
    fn size(self) -> usize {
        match self {
            PT::H => 2,
            PT::S => 4,
            PT::D => 8,
        }
    }
}

fn f16_to_f64(h: u16) -> f64 {
    let s = if h >> 15 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as f64;
    match e {
        0 => s * m * 2f64.powi(-24),
        31 => if m == 0.0 { s * f64::INFINITY } else { f64::NAN },
        _ => s * (1.0 + m / 1024.0) * 2f64.powi(e - 15),
    }
}

/// f64 to f16, rounding to nearest even (through f32's bits: exact for the values f16 represents)
fn f64_to_f16(x: f64) -> u16 {
    let f = (x as f32).to_bits();
    let sign = ((f >> 16) & 0x8000) as u16;
    let exp = ((f >> 23) & 0xff) as i32;
    let man = f & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 31 {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        // subnormal: the implicit bit in, shifted
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rem = m & ((1 << shift) - 1);
        let mut r = m >> shift;
        if rem > half || (rem == half && r & 1 != 0) {
            r += 1;
        }
        return sign | r as u16;
    }
    let rem = man & 0x1fff;
    let mut r = ((e as u32) << 10) | (man >> 13);
    if rem > 0x1000 || (rem == 0x1000 && r & 1 != 0) {
        r += 1;
    }
    sign | r as u16
}

unsafe fn rp(pt: PT, p: u64, n: usize) -> Result<Vec<f64>, cusparseStatus_t> {
    if n == 0 {
        return Ok(vec![]);
    }
    let w = pt.size();
    if !valid(p, (n * w) as u64) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let b = agx::host_pointer(p).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?.0 as *const u8;
    Ok((0..n)
        .map(|k| {
            let q = b.add(k * w);
            match pt {
                PT::H => f16_to_f64(std::ptr::read_unaligned(q as *const u16)),
                PT::S => std::ptr::read_unaligned(q as *const f32) as f64,
                PT::D => std::ptr::read_unaligned(q as *const f64),
            }
        })
        .collect())
}

unsafe fn wp(pt: PT, p: u64, v: &[f64]) -> R {
    if v.is_empty() {
        return Ok(());
    }
    let w = pt.size();
    if !valid(p, (v.len() * w) as u64) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let b = agx::host_pointer(p).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?.0;
    for (k, &x) in v.iter().enumerate() {
        let q = b.add(k * w);
        match pt {
            PT::H => std::ptr::write_unaligned(q as *mut u16, f64_to_f16(x)),
            PT::S => std::ptr::write_unaligned(q as *mut f32, x as f32),
            PT::D => std::ptr::write_unaligned(q as *mut f64, x),
        }
    }
    Ok(())
}

/// the threshold: host or device memory by the pointer mode, of the value type
unsafe fn threshold(h: &Handle, pt: PT, p: *const c_void) -> Result<f64, cusparseStatus_t> {
    if p.is_null() {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    if h.pointer_mode == POINTER_MODE_DEVICE {
        Ok(rp(pt, p as u64, 1)?[0])
    } else {
        Ok(match pt {
            PT::H => f16_to_f64(*(p as *const u16)),
            PT::S => *(p as *const f32) as f64,
            PT::D => *(p as *const f64),
        })
    }
}

/// the threshold of a percentage, as cuSPARSE documents it: the magnitudes ascending, the one at
/// ceil(count percentage / 100) - 1 (clamped to the range)
fn pct_threshold(mut mags: Vec<f64>, pct: f32) -> Result<f64, cusparseStatus_t> {
    if !(0.0..=100.0).contains(&pct) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    if mags.is_empty() {
        return Ok(0.0);
    }
    mags.sort_by(|a, b| a.total_cmp(b));
    let pos = ((mags.len() as f64 * pct as f64 / 100.0).ceil() as i64 - 1).clamp(0, mags.len() as i64 - 1);
    Ok(mags[pos as usize])
}

/// the source of a prune: a dense m x n matrix or a CSR matrix
enum Src {
    Dense { a: u64, lda: c_int },
    Csr { nnz: c_int, descr: *const MatDescr, val: u64, rp: u64, ci: u64 },
}

/// rows of (column, value) kept: |value| > t (t from the threshold, or from the percentage)
unsafe fn pruned(pt: PT, m: c_int, n: c_int, src: &Src, t: Option<f64>, pct: Option<f32>)
                 -> Result<Vec<Vec<(i32, f64)>>, cusparseStatus_t> {
    if m < 0 || n < 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (mu, nu) = (m as usize, n as usize);
    let rows: Vec<Vec<(i32, f64)>> = match *src {
        Src::Dense { a, lda } => {
            if lda < m.max(1) {
                return Err(CUSPARSE_STATUS_INVALID_VALUE);
            }
            let ld = lda as usize;
            let v = if mu * nu == 0 { vec![] } else { rp(pt, a, ld * (nu - 1) + mu)? };
            (0..mu).map(|i| (0..nu).map(|j| (j as i32, v[i + j * ld])).collect()).collect()
        }
        Src::Csr { nnz, descr, val, rp: rpa, ci } => {
            let base = base_of(descr)?;
            let (ptr, ind) = csr(rpa, ci, m, nnz, base)?;
            let v = rp(pt, val, nnz as usize)?;
            (0..mu).map(|i| (ptr[i]..ptr[i + 1]).map(|k| (ind[k], v[k])).collect()).collect()
        }
    };
    let t = match (t, pct) {
        (Some(t), _) => t,
        (None, Some(p)) => pct_threshold(rows.iter().flatten().map(|e| e.1.abs()).collect(), p)?,
        _ => return Err(CUSPARSE_STATUS_INVALID_VALUE),
    };
    Ok(rows.into_iter().map(|r| r.into_iter().filter(|e| e.1.abs() > t).collect()).collect())
}

/// the Nnz step (row offsets and total) or the whole prune (values and columns too)
unsafe fn prune(h: cusparseHandle_t, pt: PT, m: c_int, n: c_int, src: Src, thr: *const c_void, pct: Option<f32>,
                dc: *const MatDescr, vc: u64, rpc: u64, cic: u64, total: *mut c_int) -> R {
    let hd = handle(h)?;
    let t = if pct.is_none() { Some(threshold(hd, pt, thr)?) } else { None };
    let bc = base_of(dc)?;
    let rows = pruned(pt, m, n, &src, t, pct)?;
    let mut off = vec![bc];
    for r in &rows {
        off.push(off.last().unwrap() + r.len() as i32);
    }
    wi(rpc, &off)?;
    if total.is_null() && cic == 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    if !total.is_null() {
        return out_int(hd, total, off.last().unwrap() - bc);
    }
    let cols: Vec<i32> = rows.iter().flatten().map(|e| e.0 + bc).collect();
    let vals: Vec<f64> = rows.iter().flatten().map(|e| e.1).collect();
    wi(cic, &cols)?;
    wp(pt, vc, &vals)
}

/// pruneInfo_t (nothing kept)
pub struct PruneInfo;
pub type pruneInfo_t = *mut PruneInfo;

// -------------------------------------------------------------------------------------------- csru2csr

/// csru2csrInfo_t: the permutation of the last csru2csr (sorted position -> original position)
pub struct Csru2csrInfo {
    perm: Vec<usize>,
}
pub type csru2csrInfo_t = *mut Csru2csrInfo;

unsafe fn csru2csr(h: cusparseHandle_t, vt: VT, m: c_int, _n: c_int, nnz: c_int, descr: *const MatDescr, val: u64,
                   rpa: u64, ci: u64, info: csru2csrInfo_t) -> R {
    handle(h)?;
    let inf = info.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let base = base_of(descr)?;
    let (ptr, ind) = csr(rpa, ci, m, nnz, base)?;
    let v = rv(vt, val, nnz as usize)?;
    let mut perm: Vec<usize> = (0..nnz as usize).collect();
    for i in 0..m as usize {
        perm[ptr[i]..ptr[i + 1]].sort_by_key(|&k| ind[k]);
    }
    wi(ci, &perm.iter().map(|&k| ind[k] + base).collect::<Vec<_>>())?;
    wv(vt, val, &perm.iter().map(|&k| v[k]).collect::<Vec<_>>())?;
    inf.perm = perm;
    Ok(())
}

/// csr2csru: the columns and values back in the order csru2csr found them
unsafe fn csr2csru(h: cusparseHandle_t, vt: VT, m: c_int, _n: c_int, nnz: c_int, descr: *const MatDescr, val: u64,
                   rpa: u64, ci: u64, info: csru2csrInfo_t) -> R {
    handle(h)?;
    let inf = info.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let base = base_of(descr)?;
    let (_, ind) = csr(rpa, ci, m, nnz, base)?;
    if inf.perm.len() != nnz as usize {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let v = rv(vt, val, nnz as usize)?;
    let (mut oi, mut ov) = (vec![0i32; ind.len()], vec![Cx::ZERO; v.len()]);
    for (k, &p) in inf.perm.iter().enumerate() {
        oi[p] = ind[k] + base;
        ov[p] = v[k];
    }
    wi(ci, &oi)?;
    wv(vt, val, &ov)
}

// --------------------------------------------------------------------------------------------- csrcolor

/// cusparseColorInfo_t (nothing kept)
pub struct ColorInfo;
pub type cusparseColorInfo_t = *mut ColorInfo;

/// a greedy coloring of the rows (rows i and j adjacent when A(i, j) or A(j, i) is stored): every row colored,
/// colors from 0, rows in order; reordering (when given) the rows grouped by color, with the base
unsafe fn csrcolor(h: cusparseHandle_t, vt: VT, m: c_int, nnz: c_int, descr: *const MatDescr, rpa: u64, ci: u64,
                   frac: *const c_void, ncolors: *mut c_int, coloring: u64, reordering: u64) -> R {
    let hd = handle(h)?;
    let base = base_of(descr)?;
    if frac.is_null() || coloring == 0 {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let f = scalar_v(hd, frac, if vt.double() { VT::D } else { VT::S })?.0;
    if !(0.0..=1.0).contains(&f) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (ptr, ind) = csr(rpa, ci, m, nnz, base)?;
    let mu = m as usize;
    let mut adj: Vec<Vec<usize>> = vec![vec![]; mu];
    for i in 0..mu {
        for &j in &ind[ptr[i]..ptr[i + 1]] {
            let j = j as usize;
            if j < mu && j != i {
                adj[i].push(j);
                adj[j].push(i);
            }
        }
    }
    let mut color = vec![-1i32; mu];
    let mut used = vec![usize::MAX; mu + 1];
    let mut nc = 0;
    for i in 0..mu {
        for &j in &adj[i] {
            if color[j] >= 0 {
                used[color[j] as usize] = i;
            }
        }
        let c = (0..).find(|&c| used[c] != i).unwrap();
        color[i] = c as i32;
        nc = nc.max(c + 1);
    }
    wi(coloring, &color)?;
    if reordering != 0 {
        let mut order: Vec<usize> = (0..mu).collect();
        order.sort_by_key(|&i| color[i]);
        wi(reordering, &order.iter().map(|&i| i as i32 + base).collect::<Vec<_>>())?;
    }
    out_int(hd, ncolors, nc as c_int)
}

// -------------------------------------------------------------------------------------------------- Rot

/// x := c x + s y(ind), y(ind) := c y(ind) - s x (the old x)
unsafe fn rot(h: cusparseHandle_t, c: *const c_void, s: *const c_void, x: cusparseSpVecDescr_t,
              y: cusparseDnVecDescr_t) -> R {
    let hd = handle(h)?;
    let (x, y) = (d(x)?, d(y)?);
    let (vt, _) = spvec_check(x, y)?;
    let (cv, sv) = (scalar_v(hd, c, vt)?, scalar_v(hd, s, vt)?);
    let (cv, sv) = (Cx(cv.0, cv.1), Cx(sv.0, sv.1));
    if x.nnz <= 0 {
        return Ok(());
    }
    let ind = read_idx(x.ind, x.nnz, x.it)?;
    let mut xv = rv(vt, x.vals, x.nnz as usize)?;
    let mut yv = rv(vt, y.values, y.size as usize)?;
    for (k, &i) in ind.iter().enumerate() {
        let i = (i - x.base as i64) as usize;
        if i >= yv.len() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        let (xo, yo) = (xv[k], yv[i]);
        xv[k] = cv.mul(xo).add(sv.mul(yo));
        yv[i] = cv.mul(yo).sub(sv.mul(xo));
    }
    wv(vt, x.vals, &xv)?;
    wv(vt, y.values, &yv)
}

// ------------------------------------------------------------------------------------------------ entries

entry! {
    fn cusparseCreatePruneInfo(p: *mut pruneInfo_t) {
        out(p, Box::into_raw(Box::new(PruneInfo)))
    }
    fn cusparseDestroyPruneInfo(p: pruneInfo_t) {
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
        Ok(())
    }
    fn cusparseCreateCsru2csrInfo(p: *mut csru2csrInfo_t) {
        out(p, Box::into_raw(Box::new(Csru2csrInfo { perm: Vec::new() })))
    }
    fn cusparseDestroyCsru2csrInfo(p: csru2csrInfo_t) {
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
        Ok(())
    }
    fn cusparseCreateColorInfo(p: *mut cusparseColorInfo_t) {
        out(p, Box::into_raw(Box::new(ColorInfo)))
    }
    fn cusparseDestroyColorInfo(p: cusparseColorInfo_t) {
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
        Ok(())
    }
    fn cusparseRot(h: cusparseHandle_t, c: *const c_void, s: *const c_void, x: cusparseSpVecDescr_t,
                   y: cusparseDnVecDescr_t) {
        rot(h, c, s, x, y)
    }
}

/// the prune entries of one value type
macro_rules! prune_entries {
    ($pt:expr => $d2b:ident $d2nnz:ident $d2:ident $c2b:ident $c2nnz:ident $c2:ident
                 $pd2b:ident $pd2nnz:ident $pd2:ident $pc2b:ident $pc2nnz:ident $pc2:ident) => {
        entry! {
            fn $d2b(h: cusparseHandle_t, _m: c_int, _n: c_int, _a: *const c_void, _lda: c_int, _t: *const c_void,
                    _dc: *const MatDescr, _vc: *const c_void, _rpc: *const c_int, _cic: *const c_int,
                    size: *mut usize) {
                buf_size(h, size)
            }
            fn $d2nnz(h: cusparseHandle_t, m: c_int, n: c_int, a: *const c_void, lda: c_int, t: *const c_void,
                      dc: *const MatDescr, rpc: *mut c_int, total: *mut c_int, _buf: *mut c_void) {
                prune(h, $pt, m, n, Src::Dense { a: a as u64, lda }, t, None, dc, 0, rpc as u64, 0, total)
            }
            fn $d2(h: cusparseHandle_t, m: c_int, n: c_int, a: *const c_void, lda: c_int, t: *const c_void,
                   dc: *const MatDescr, vc: *mut c_void, rpc: *mut c_int, cic: *mut c_int, _buf: *mut c_void) {
                prune(h, $pt, m, n, Src::Dense { a: a as u64, lda }, t, None, dc, vc as u64, rpc as u64, cic as u64,
                      std::ptr::null_mut())
            }
            fn $c2b(h: cusparseHandle_t, _m: c_int, _n: c_int, _nnz: c_int, _da: *const MatDescr,
                    _va: *const c_void, _rpa: *const c_int, _cia: *const c_int, _t: *const c_void,
                    _dc: *const MatDescr, _vc: *const c_void, _rpc: *const c_int, _cic: *const c_int,
                    size: *mut usize) {
                buf_size(h, size)
            }
            fn $c2nnz(h: cusparseHandle_t, m: c_int, n: c_int, nnz: c_int, da: *const MatDescr, va: *const c_void,
                      rpa: *const c_int, cia: *const c_int, t: *const c_void, dc: *const MatDescr, rpc: *mut c_int,
                      total: *mut c_int, _buf: *mut c_void) {
                let src = Src::Csr { nnz, descr: da, val: va as u64, rp: rpa as u64, ci: cia as u64 };
                prune(h, $pt, m, n, src, t, None, dc, 0, rpc as u64, 0, total)
            }
            fn $c2(h: cusparseHandle_t, m: c_int, n: c_int, nnz: c_int, da: *const MatDescr, va: *const c_void,
                   rpa: *const c_int, cia: *const c_int, t: *const c_void, dc: *const MatDescr, vc: *mut c_void,
                   rpc: *mut c_int, cic: *mut c_int, _buf: *mut c_void) {
                let src = Src::Csr { nnz, descr: da, val: va as u64, rp: rpa as u64, ci: cia as u64 };
                prune(h, $pt, m, n, src, t, None, dc, vc as u64, rpc as u64, cic as u64, std::ptr::null_mut())
            }
            fn $pd2b(h: cusparseHandle_t, _m: c_int, _n: c_int, _a: *const c_void, _lda: c_int, _p: f32,
                     _dc: *const MatDescr, _vc: *const c_void, _rpc: *const c_int, _cic: *const c_int,
                     _info: pruneInfo_t, size: *mut usize) {
                buf_size(h, size)
            }
            fn $pd2nnz(h: cusparseHandle_t, m: c_int, n: c_int, a: *const c_void, lda: c_int, p: f32,
                       dc: *const MatDescr, rpc: *mut c_int, total: *mut c_int, _info: pruneInfo_t,
                       _buf: *mut c_void) {
                prune(h, $pt, m, n, Src::Dense { a: a as u64, lda }, std::ptr::null(), Some(p), dc, 0, rpc as u64, 0,
                      total)
            }
            fn $pd2(h: cusparseHandle_t, m: c_int, n: c_int, a: *const c_void, lda: c_int, p: f32,
                    dc: *const MatDescr, vc: *mut c_void, rpc: *mut c_int, cic: *mut c_int, _info: pruneInfo_t,
                    _buf: *mut c_void) {
                prune(h, $pt, m, n, Src::Dense { a: a as u64, lda }, std::ptr::null(), Some(p), dc, vc as u64,
                      rpc as u64, cic as u64, std::ptr::null_mut())
            }
            fn $pc2b(h: cusparseHandle_t, _m: c_int, _n: c_int, _nnz: c_int, _da: *const MatDescr,
                     _va: *const c_void, _rpa: *const c_int, _cia: *const c_int, _p: f32, _dc: *const MatDescr,
                     _vc: *const c_void, _rpc: *const c_int, _cic: *const c_int, _info: pruneInfo_t,
                     size: *mut usize) {
                buf_size(h, size)
            }
            fn $pc2nnz(h: cusparseHandle_t, m: c_int, n: c_int, nnz: c_int, da: *const MatDescr,
                       va: *const c_void, rpa: *const c_int, cia: *const c_int, p: f32, dc: *const MatDescr,
                       rpc: *mut c_int, total: *mut c_int, _info: pruneInfo_t, _buf: *mut c_void) {
                let src = Src::Csr { nnz, descr: da, val: va as u64, rp: rpa as u64, ci: cia as u64 };
                prune(h, $pt, m, n, src, std::ptr::null(), Some(p), dc, 0, rpc as u64, 0, total)
            }
            fn $pc2(h: cusparseHandle_t, m: c_int, n: c_int, nnz: c_int, da: *const MatDescr, va: *const c_void,
                    rpa: *const c_int, cia: *const c_int, p: f32, dc: *const MatDescr, vc: *mut c_void,
                    rpc: *mut c_int, cic: *mut c_int, _info: pruneInfo_t, _buf: *mut c_void) {
                let src = Src::Csr { nnz, descr: da, val: va as u64, rp: rpa as u64, ci: cia as u64 };
                prune(h, $pt, m, n, src, std::ptr::null(), Some(p), dc, vc as u64, rpc as u64, cic as u64,
                      std::ptr::null_mut())
            }
        }
    };
}

prune_entries!(PT::H => cusparseHpruneDense2csr_bufferSizeExt cusparseHpruneDense2csrNnz cusparseHpruneDense2csr
    cusparseHpruneCsr2csr_bufferSizeExt cusparseHpruneCsr2csrNnz cusparseHpruneCsr2csr
    cusparseHpruneDense2csrByPercentage_bufferSizeExt cusparseHpruneDense2csrNnzByPercentage
    cusparseHpruneDense2csrByPercentage cusparseHpruneCsr2csrByPercentage_bufferSizeExt
    cusparseHpruneCsr2csrNnzByPercentage cusparseHpruneCsr2csrByPercentage);
prune_entries!(PT::S => cusparseSpruneDense2csr_bufferSizeExt cusparseSpruneDense2csrNnz cusparseSpruneDense2csr
    cusparseSpruneCsr2csr_bufferSizeExt cusparseSpruneCsr2csrNnz cusparseSpruneCsr2csr
    cusparseSpruneDense2csrByPercentage_bufferSizeExt cusparseSpruneDense2csrNnzByPercentage
    cusparseSpruneDense2csrByPercentage cusparseSpruneCsr2csrByPercentage_bufferSizeExt
    cusparseSpruneCsr2csrNnzByPercentage cusparseSpruneCsr2csrByPercentage);
prune_entries!(PT::D => cusparseDpruneDense2csr_bufferSizeExt cusparseDpruneDense2csrNnz cusparseDpruneDense2csr
    cusparseDpruneCsr2csr_bufferSizeExt cusparseDpruneCsr2csrNnz cusparseDpruneCsr2csr
    cusparseDpruneDense2csrByPercentage_bufferSizeExt cusparseDpruneDense2csrNnzByPercentage
    cusparseDpruneDense2csrByPercentage cusparseDpruneCsr2csrByPercentage_bufferSizeExt
    cusparseDpruneCsr2csrNnzByPercentage cusparseDpruneCsr2csrByPercentage);

sdcz_l! {
    cusparseScsru2csr_bufferSizeExt cusparseDcsru2csr_bufferSizeExt cusparseCcsru2csr_bufferSizeExt
    cusparseZcsru2csr_bufferSizeExt
        (h: cusparseHandle_t, _m: c_int, _n: c_int, _nnz: c_int, _v: *const c_void, _rp: *const c_int,
         _ci: *const c_int, _info: csru2csrInfo_t, size: *mut usize) => buf_size(h, size);
    cusparseScsru2csr cusparseDcsru2csr cusparseCcsru2csr cusparseZcsru2csr
        (h: cusparseHandle_t, m: c_int, n: c_int, nnz: c_int, da: *const MatDescr, v: *mut c_void, rp: *const c_int,
         ci: *mut c_int, info: csru2csrInfo_t, _buf: *mut c_void)
        => csru2csr(h, V, m, n, nnz, da, v as u64, rp as u64, ci as u64, info);
    cusparseScsr2csru cusparseDcsr2csru cusparseCcsr2csru cusparseZcsr2csru
        (h: cusparseHandle_t, m: c_int, n: c_int, nnz: c_int, da: *const MatDescr, v: *mut c_void, rp: *const c_int,
         ci: *mut c_int, info: csru2csrInfo_t, _buf: *mut c_void)
        => csr2csru(h, V, m, n, nnz, da, v as u64, rp as u64, ci as u64, info);
    cusparseScsrcolor cusparseDcsrcolor cusparseCcsrcolor cusparseZcsrcolor
        (h: cusparseHandle_t, m: c_int, nnz: c_int, da: *const MatDescr, _v: *const c_void, rp: *const c_int,
         ci: *const c_int, frac: *const c_void, ncolors: *mut c_int, coloring: *mut c_int, reordering: *mut c_int,
         _info: cusparseColorInfo_t)
        => csrcolor(h, V, m, nnz, da, rp as u64, ci as u64, frac, ncolors, coloring as u64, reordering as u64);
}

/// the logger's functions: nothing is logged
macro_rules! logger {
    ($($name:ident($($t:ty),*);)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($(_: $t),*) -> cusparseStatus_t {
            CUSPARSE_STATUS_SUCCESS
        }
    )*};
}

logger! {
    cusparseLoggerSetCallback(*mut c_void);
    cusparseLoggerSetFile(*mut c_void);
    cusparseLoggerOpenFile(*const c_char);
    cusparseLoggerSetLevel(c_int);
    cusparseLoggerSetMask(c_int);
    cusparseLoggerForceDisable();
}
