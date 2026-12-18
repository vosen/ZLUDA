//! cuSPARSE's sparse triangular solves: SpSV (op(A) y = alpha x) and SpSM (op(A) C = alpha op(B)), f32 and f64,
//! CSR / CSC / COO with either index width, every op(A) and op(B), the fill mode and diagonal type of
//! cusparseSpMatSetAttribute (the other triangle's entries are ignored; a missing diagonal divides by 0).
//!
//! The analysis (on the host, whose memory the device's is) groups op(A)'s rows into level sets: a row's level is one
//! past the deepest row it depends on, so each level's rows depend only on earlier levels. It numbers the rows in
//! level order (slots) and keeps each slot's strict triangle (columns, and the values' indices in the values array),
//! its first entry's column and its diagonal's value index. Each solve gathers the values (and, for the pipelined
//! kernel, x) into slot order on the host (O(nnz)), so new values of the same structure need no new analysis (as
//! cuSPARSE's) and the device reads everything a slot needs at the slot's own index.
//!
//! The solve (sparse/gen_kernels.py): a level of at least WIDE rows x columns is a launch of its own over the whole
//! grid ({p}sptrsv); a run of consecutive narrower levels is one workgroup walking them with a barrier in between
//! (device memory ordered), as wide as the run's widest level (at most MAXBLOCK threads): {p}sptrsv1 when that is an
//! item per thread, which loads its item of the next level before each barrier (ZLUDA_SPSV_PIPELINE=0 disables),
//! {p}sptrsv1s the same with SIMD-group barriers when the workgroup is one SIMD group (ZLUDA_SPSV_SG=0 disables),
//! else {p}sptrsv. A chain of at least CHAIN levels of one row each is a launch of its own, a thread per column
//! walking the rows without barriers ({p}sptrsvc; {p}sptrsvb when each row reads only the one before). Simulated, a
//! bidiagonal 4000 (a level per row) 3172.2 us with {p}sptrsv over the analysis' arrays in row order, 1605.5 with
//! {p}sptrsv1s, 483.2 now (sparse/gen_kernels.py's sptrsv1 and sptrsvc have the steps); random lower 4000 at 5 / row
//! 73.0 -> 37.2; a level per launch, 40000 rows in four levels: 21.5 us.

use super::*;

/// rows x columns from which a level gets a launch of its own (ZLUDA_SPSV_WIDE overrides)
const WIDE: i64 = 2048;
/// the fewest consecutive one-row levels that are a chain ({p}sptrsvc; ZLUDA_SPSV_CHAIN overrides, 0 disables)
const CHAIN: usize = 32;
/// chains are taken up to this many right-hand-side columns (a thread each)
const CHAIN_COLS: i64 = 1024;
/// the most threads of a single-workgroup run (ZLUDA_SPSV_MAXBLOCK overrides; the kernels take 34 registers): random
/// lower 4000 x 4000 at 5 / row (16 levels of 800 .. 4 rows), 54.4 us with 256, 42.7 with 512, 37.2 with 1024
/// (pipelined, an item per thread); SpSM of 16 columns 103.9, 94.8, 93.7
const MAXBLOCK: u32 = 1024;

pub struct SpSV {
    analysed: Option<Plan>,
    /// cusparseSpSV_updateMatrix's values, in place of matA's
    values: Option<u64>,
}
pub type cusparseSpSVDescr_t = *mut SpSV;
pub type cusparseSpSMDescr_t = *mut SpSV;

struct Plan {
    n: i64,
    op: c_int,
    vtype: c_int,
    unit: bool,
    /// the host's copy of levptr: the launches are planned from it
    lev: Vec<i32>,
    /// the values' indices of the slots' strict triangles and diagonals (-1: none), gathered at each solve
    vidx: Vec<i32>,
    diag: Vec<i32>,
    levptr: Tmp,
    /// slot -> row
    rows_h: Vec<i32>,
    rows: Tmp,
    /// the strict triangles in slot order, and each slot's first entry's column (0 for none)
    rowptr_h: Vec<i32>,
    rowptr: Tmp,
    colind: Tmp,
    f0col: Tmp,
    /// slots whose only strict entry is in the previous slot's row (a bidiagonal chain's rows)
    bidiag: Vec<bool>,
}

/// The level sets of op(A) (square) and its strict triangle in level order
unsafe fn analyse(a: &SpMat, op: c_int) -> Result<Plan, cusparseStatus_t> {
    if !(0..=2).contains(&op) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    elem(a.vtype)?;
    if a.rows != a.cols {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    if a.nnz > i32::MAX as i64 || a.rows > i32::MAX as i64 {
        return Err(fail("cuSPARSE SpSV: dimension beyond 2^31", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    let n = a.rows;
    let lower = (a.attrs[0] == 0) == (op == OP_N);
    let unit = a.attrs[1] == 1;
    let v = view(a, op)?;
    let ptr = read_idx(v.rowptr, n + 1, INDEX_32I)?;
    let ci = read_idx(v.colind, a.nnz, INDEX_32I)?;
    let perm = if v.usep { read_idx(v.perm, a.nnz, INDEX_32I)? } else { (0..a.nnz).collect() };
    let b = v.base;
    let nu = n as usize;
    let mut srp = vec![0i32; nu + 1];
    let mut sci = Vec::new();
    let mut svi = Vec::new();
    let mut diag = vec![-1i32; nu];
    for r in 0..nu {
        let (s, e) = (ptr[r] - b, ptr[r + 1] - b);
        if s < 0 || e < s || e > a.nnz {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        for k in s as usize..e as usize {
            let c = ci[k] - b;
            if c < 0 || c >= n {
                return Err(CUSPARSE_STATUS_INVALID_VALUE);
            }
            let c = c as usize;
            if c == r {
                diag[r] = perm[k] as i32;
            } else if (c < r) == lower {
                sci.push(c as i32);
                svi.push(perm[k] as i32);
            }
        }
        srp[r + 1] = sci.len() as i32;
    }
    // levels in dependency order (a row's columns come before it: lower ascending, upper descending)
    let mut level = vec![0i32; nu];
    let mut nlev = 0i32;
    let mut set = |r: usize| {
        let mut l = 0;
        for k in srp[r] as usize..srp[r + 1] as usize {
            l = l.max(level[sci[k] as usize] + 1);
        }
        level[r] = l;
        nlev = nlev.max(l + 1);
    };
    if lower {
        (0..nu).for_each(&mut set);
    } else {
        (0..nu).rev().for_each(&mut set);
    }
    let nlev = if nu == 0 { 0 } else { nlev as usize };
    let mut lev = vec![0i32; nlev + 1];
    for &l in &level {
        lev[l as usize + 1] += 1;
    }
    for l in 0..nlev {
        lev[l + 1] += lev[l];
    }
    let mut next = lev.clone();
    let mut rows = vec![0i32; nu];
    for r in 0..nu {
        let l = level[r] as usize;
        rows[next[l] as usize] = r as i32;
        next[l] += 1;
    }
    // the strict triangles and diagonals in slot order
    let mut qrp = Vec::with_capacity(nu + 1);
    let mut qci = Vec::with_capacity(sci.len());
    let mut qvi = Vec::with_capacity(sci.len());
    qrp.push(0i32);
    for &r in &rows {
        let (s, e) = (srp[r as usize] as usize, srp[r as usize + 1] as usize);
        qci.extend_from_slice(&sci[s..e]);
        qvi.extend_from_slice(&svi[s..e]);
        qrp.push(qci.len() as i32);
    }
    let qdg = rows.iter().map(|&r| diag[r as usize]).collect();
    let f0: Vec<i32> = (0..nu).map(|q| if qrp[q] < qrp[q + 1] { qci[qrp[q] as usize] } else { 0 }).collect();
    let bidiag = (0..nu).map(|q| q > 0 && qrp[q + 1] - qrp[q] == 1 && f0[q] == rows[q - 1]).collect();
    Ok(Plan {
        n,
        op,
        vtype: a.vtype,
        unit,
        levptr: Tmp::from_i32(&lev)?,
        lev,
        vidx: qvi,
        diag: qdg,
        rows: Tmp::from_i32(&rows)?,
        rows_h: rows,
        rowptr: Tmp::from_i32(&qrp)?,
        rowptr_h: qrp,
        colind: Tmp::from_i32(&qci)?,
        f0col: Tmp::from_i32(&f0)?,
        bidiag,
    })
}

fn launch_g(name: &str, grid: u32, block: u32, args: &[Arg]) -> R {
    if crate::cuda::current_sticky() != 0 {
        return Err(CUSPARSE_STATUS_EXECUTION_FAILED);
    }
    match crate::cuda::launch_result(kernel(name)?.launch_args([grid, 1, 1], [block, 1, 1], args, 0)) {
        0 => Ok(()),
        e => Err(fail(format!("{name}: launch failed ({e})"), CUSPARSE_STATUS_EXECUTION_FAILED)),
    }
}

/// The values in slot order: the strict triangles', the diagonals (1 with unit, 0 for a missing diagonal) and each
/// slot's first strict value (0 for none)
unsafe fn gather(pl: &Plan, vals: u64, nnz: i64, e: u64) -> Result<(Tmp, Tmp, Tmp), cusparseStatus_t> {
    let (sv, dv, fv) = (Tmp::new(pl.vidx.len() as u64 * e)?, Tmp::new(pl.diag.len() as u64 * e)?,
                        Tmp::new(pl.diag.len() as u64 * e)?);
    let (sp, _) = agx::host_pointer(sv.0).ok_or(CUSPARSE_STATUS_INTERNAL_ERROR)?;
    let (dp, _) = agx::host_pointer(dv.0).ok_or(CUSPARSE_STATUS_INTERNAL_ERROR)?;
    let (fp, _) = agx::host_pointer(fv.0).ok_or(CUSPARSE_STATUS_INTERNAL_ERROR)?;
    let first: Vec<i32> = pl.rowptr_h.windows(2)
        .map(|w| if w[0] < w[1] { pl.vidx[w[0] as usize] } else { -1 }).collect();
    let src = if nnz > 0 {
        let (p, n) = agx::host_pointer(vals).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
        if n < nnz as u64 * e {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        p as *const u8
    } else {
        std::ptr::null()
    };
    unsafe fn fill<T: Copy>(src: *const u8, idx: &[i32], dst: *mut u8, one: T, zero: T, unit: bool) {
        let (s, d) = (src as *const T, dst as *mut T);
        for (k, &i) in idx.iter().enumerate() {
            *d.add(k) = if unit { one } else if i < 0 { zero } else { *s.add(i as usize) };
        }
    }
    if e == 4 {
        fill(src, &pl.vidx, sp, 1f32, 0f32, false);
        fill(src, &pl.diag, dp, 1f32, 0f32, pl.unit);
        fill(src, &first, fp, 1f32, 0f32, false);
    } else {
        fill(src, &pl.vidx, sp, 1f64, 0f64, false);
        fill(src, &pl.diag, dp, 1f64, 0f64, pl.unit);
        fill(src, &first, fp, 1f64, 0f64, false);
    }
    Ok((sv, dv, fv))
}

/// X in slot order (xs[q ncol + c] = X(rows[q], c)), the pipelined kernels' right-hand sides
unsafe fn gather_x(pl: &Plan, ncol: i64, x: u64, xrs: i64, xcs: i64, e: u64) -> Result<Tmp, cusparseStatus_t> {
    let n = pl.n;
    let t = Tmp::new((n * ncol) as u64 * e)?;
    let (tp, _) = agx::host_pointer(t.0).ok_or(CUSPARSE_STATUS_INTERNAL_ERROR)?;
    let (xp, xn) = agx::host_pointer(x).ok_or(CUSPARSE_STATUS_INVALID_VALUE)?;
    let last = (n - 1) * xrs + (ncol - 1) * xcs;
    if xn < (last as u64 + 1) * e {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let mut k = 0;
    for &r in &pl.rows_h {
        for c in 0..ncol {
            let o = (r as i64 * xrs + c * xcs) as usize * e as usize;
            std::ptr::copy_nonoverlapping(xp.add(o), tp.add(k), e as usize);
            k += e as usize;
        }
    }
    Ok(t)
}

/// Y = op(A)^-1 alpha X for ncol columns (X(r, c) at x + (r xrs + c xcs) elements; X and Y may be the same)
unsafe fn solve(h: &Handle, d: &SpSV, a: &SpMat, op: c_int, alpha: *const c_void, ncol: i64, x: u64, xrs: i64,
                xcs: i64, y: u64, yrs: i64, ycs: i64) -> R {
    let pl = d.analysed.as_ref().ok_or_else(|| fail("cuSPARSE SpSV / SpSM: solve before analysis", CUSPARSE_STATUS_INVALID_VALUE))?;
    if pl.op != op || pl.vtype != a.vtype || pl.n != a.rows || a.rows != a.cols {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    let (p, e) = elem(a.vtype)?;
    let al = scalar(h, alpha, e)?;
    if pl.n == 0 || ncol == 0 {
        return Ok(());
    }
    if pl.n * ncol > i32::MAX as i64 {
        return Err(fail("cuSPARSE SpSV / SpSM: dimension beyond 2^31", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    let (svals, dvals, f0val) = gather(pl, d.values.unwrap_or(a.vals), a.nnz, e)?;
    let (name, name1, name1s) = (format!("{p}sptrsv"), format!("{p}sptrsv1"), format!("{p}sptrsv1s"));
    let (namec, nameb) = (format!("{p}sptrsvc"), format!("{p}sptrsvb"));
    let bidiag = std::env::var("ZLUDA_SPSV_BIDIAG").as_deref() != Ok("0");
    let pipelined = std::env::var("ZLUDA_SPSV_PIPELINE").as_deref() != Ok("0");
    let wide = std::env::var("ZLUDA_SPSV_WIDE").ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(WIDE);
    let base = |nlev: usize, l0: usize| vec![
        i32v(nlev as i64), Arg::Addr(pl.levptr.0 + 4 * l0 as u64), Arg::Addr(pl.rows.0), Arg::Addr(pl.rowptr.0),
        Arg::Addr(pl.colind.0), Arg::Addr(svals.0), Arg::Addr(dvals.0),
    ];
    // the runs: (first level, levels, wide, widest level's items); a chain of at least `chain` one-row levels is a
    // run of its own with no items (0), when pipelined (it uses the same gathered data)
    let nlev = pl.lev.len() - 1;
    let rows = |l: usize| pl.lev[l + 1] - pl.lev[l];
    let size = |l: usize| rows(l) as i64 * ncol;
    let chain = match std::env::var("ZLUDA_SPSV_CHAIN").ok().and_then(|v| v.parse::<usize>().ok()) {
        _ if !pipelined => 0,
        Some(c) => c,
        None if ncol <= CHAIN_COLS => CHAIN,
        None => 0,
    };
    let chain_at = |l: usize| {
        let mut e = l;
        while e < nlev && rows(e) == 1 && size(e) < wide {
            e += 1;
        }
        if chain > 0 && e - l >= chain { e - l } else { 0 }
    };
    let mut runs = Vec::new();
    let mut l = 0;
    while l < nlev {
        if size(l) >= wide {
            runs.push((l, 1, true, size(l)));
            l += 1;
            continue;
        }
        let c = chain_at(l);
        if c > 0 {
            runs.push((l, c, false, 0));
            l += c;
            continue;
        }
        let (l0, mut most) = (l, 0);
        while l < nlev && size(l) < wide && (rows(l) != 1 || chain_at(l) == 0) {
            most = most.max(size(l));
            l += 1;
        }
        runs.push((l0, l - l0, false, most));
    }
    let maxb = std::env::var("ZLUDA_SPSV_MAXBLOCK").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(MAXBLOCK);
    let piped = |&(_, _, w, most): &(usize, usize, bool, i64)| !w && pipelined && most <= maxb as i64;
    let xs = if runs.iter().any(piped) { Some(gather_x(pl, ncol, x, xrs, xcs, e)?) } else { None };
    for run in &runs {
        let &(l0, n, w, most) = run;
        if !w && most == 0 {
            let args = vec![
                i32v(n as i64), i32v(pl.lev[l0] as i64), Arg::Addr(pl.rows.0), Arg::Addr(pl.rowptr.0),
                Arg::Addr(pl.colind.0), Arg::Addr(svals.0), Arg::Addr(dvals.0), Arg::Addr(pl.f0col.0),
                Arg::Addr(f0val.0), Arg::Addr(xs.as_ref().map_or(0, |t| t.0)), Arg::Value(al.clone()), i32v(ncol),
                Arg::Addr(y), i32v(yrs), i32v(ycs),
            ];
            // a bidiagonal chain: every slot after the first reads only the one before
            let s0 = pl.lev[l0] as usize;
            let bi = bidiag && pl.bidiag[s0 + 1..s0 + n].iter().all(|&b| b);
            launch_g(if bi { &nameb } else { &namec }, (ncol as u64).div_ceil(32) as u32, 32, &args)?;
            continue;
        }
        if w {
            let mut args = base(1, l0);
            args.extend([Arg::Value(al.clone()), i32v(ncol), Arg::Addr(x), i32v(xrs), i32v(xcs), Arg::Addr(y), i32v(yrs),
                         i32v(ycs)]);
            launch_g(&name, (size(l0) as u64).div_ceil(BLOCK as u64).min(1 << 16) as u32, BLOCK, &args)?;
            continue;
        }
        // one workgroup as wide as the run's widest level (whole SIMD groups, at most maxb)
        let block = (most as u32).next_multiple_of(32).clamp(32, maxb);
        let mut args = base(n, l0);
        if piped(run) {
            args.extend([Arg::Addr(pl.f0col.0), Arg::Addr(f0val.0), Arg::Addr(xs.as_ref().map_or(0, |t| t.0)),
                         Arg::Value(al.clone()), i32v(ncol), Arg::Addr(y), i32v(yrs), i32v(ycs)]);
            // one SIMD group: SIMD-group barriers
            let sg = block == 32 && std::env::var("ZLUDA_SPSV_SG").as_deref() != Ok("0");
            launch_g(if sg { &name1s } else { &name1 }, 1, block, &args)?;
        } else {
            args.extend([Arg::Value(al.clone()), i32v(ncol), Arg::Addr(x), i32v(xrs), i32v(xcs), Arg::Addr(y), i32v(yrs),
                         i32v(ycs)]);
            launch_g(&name, 1, block, &args)?;
        }
    }
    Ok(())
}

unsafe fn desc<'a>(d: *mut SpSV) -> Result<&'a mut SpSV, cusparseStatus_t> {
    d.as_mut().ok_or(CUSPARSE_STATUS_INVALID_VALUE)
}

unsafe fn mat<'a>(a: cusparseSpMatDescr_t) -> Result<&'a SpMat, cusparseStatus_t> {
    a.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)
}

unsafe fn vec_check(a: &SpMat, x: cusparseDnVecDescr_t, y: cusparseDnVecDescr_t, compute: c_int)
    -> Result<(&DnVec, &DnVec), cusparseStatus_t> {
    let (x, y) = (x.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?, y.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?);
    elem(a.vtype)?;
    if x.vtype != a.vtype || y.vtype != a.vtype || compute != a.vtype {
        return Err(fail("cuSPARSE SpSV: mixed data types are not supported", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    if x.size != a.rows || y.size != a.rows || a.rows != a.cols {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    Ok((x, y))
}

/// op(B) and C's shapes and strides for SpSM: (columns, B's row and column strides, C's)
unsafe fn mat_check(a: &SpMat, opb: c_int, b: cusparseDnMatDescr_t, c: cusparseDnMatDescr_t, compute: c_int)
    -> Result<(i64, i64, i64, u64, i64, i64, u64), cusparseStatus_t> {
    let (b, c) = (b.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?, c.as_ref().ok_or(CUSPARSE_STATUS_INVALID_VALUE)?);
    if !(0..=2).contains(&opb) {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    elem(a.vtype)?;
    if b.vtype != a.vtype || c.vtype != a.vtype || compute != a.vtype {
        return Err(fail("cuSPARSE SpSM: mixed data types are not supported", CUSPARSE_STATUS_NOT_SUPPORTED));
    }
    let (bm, bn, brs, bcs) = dn_strides(b, opb);
    let (cm, cn, crs, ccs) = dn_strides(c, OP_N);
    if bm != a.rows || cm != a.rows || bn != cn || a.rows != a.cols {
        return Err(CUSPARSE_STATUS_INVALID_VALUE);
    }
    Ok((cn, brs, bcs, b.values, crs, ccs, c.values))
}

/// the workspace the *_bufferSize calls ask for (the analysis allocates its own)
const BUFFER: usize = 8;

entry! {
    fn cusparseSpSV_createDescr(d: *mut cusparseSpSVDescr_t) {
        if d.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *d = Box::into_raw(Box::new(SpSV { analysed: None, values: None }));
        Ok(())
    }
    fn cusparseSpSV_destroyDescr(d: cusparseSpSVDescr_t) {
        if !d.is_null() {
            drop(Box::from_raw(d));
        }
        Ok(())
    }
    fn cusparseSpSV_bufferSize(h: cusparseHandle_t, _op: c_int, _alpha: *const c_void, a: cusparseSpMatDescr_t,
                               x: cusparseDnVecDescr_t, y: cusparseDnVecDescr_t, compute: c_int, _alg: c_int,
                               d: cusparseSpSVDescr_t, size: *mut usize) {
        handle(h)?;
        desc(d)?;
        vec_check(mat(a)?, x, y, compute)?;
        if size.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *size = BUFFER;
        Ok(())
    }
    fn cusparseSpSV_analysis(h: cusparseHandle_t, op: c_int, _alpha: *const c_void, a: cusparseSpMatDescr_t,
                             x: cusparseDnVecDescr_t, y: cusparseDnVecDescr_t, compute: c_int, _alg: c_int,
                             d: cusparseSpSVDescr_t, _buffer: *mut c_void) {
        handle(h)?;
        let d = desc(d)?;
        let a = mat(a)?;
        vec_check(a, x, y, compute)?;
        d.analysed = Some(analyse(a, op)?);
        d.values = None;
        Ok(())
    }
    fn cusparseSpSV_solve(h: cusparseHandle_t, op: c_int, alpha: *const c_void, a: cusparseSpMatDescr_t,
                          x: cusparseDnVecDescr_t, y: cusparseDnVecDescr_t, compute: c_int, _alg: c_int,
                          d: cusparseSpSVDescr_t) {
        let h = handle(h)?;
        let a = mat(a)?;
        let (x, y) = vec_check(a, x, y, compute)?;
        solve(h, desc(d)?, a, op, alpha, 1, x.values, 1, 0, y.values, 1, 0)
    }
    fn cusparseSpSV_updateMatrix(h: cusparseHandle_t, d: cusparseSpSVDescr_t, values: *mut c_void, part: c_int) {
        handle(h)?;
        let d = desc(d)?;
        // CUSPARSE_SPSV_UPDATE_GENERAL (0) and _DIAGONAL (1): both are the whole values array
        if values.is_null() || !matches!(part, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        d.values = Some(values as u64);
        Ok(())
    }
    fn cusparseSpSM_createDescr(d: *mut cusparseSpSMDescr_t) {
        if d.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *d = Box::into_raw(Box::new(SpSV { analysed: None, values: None }));
        Ok(())
    }
    fn cusparseSpSM_destroyDescr(d: cusparseSpSMDescr_t) {
        if !d.is_null() {
            drop(Box::from_raw(d));
        }
        Ok(())
    }
    fn cusparseSpSM_bufferSize(h: cusparseHandle_t, _opa: c_int, opb: c_int, _alpha: *const c_void,
                               a: cusparseSpMatDescr_t, b: cusparseDnMatDescr_t, c: cusparseDnMatDescr_t,
                               compute: c_int, _alg: c_int, d: cusparseSpSMDescr_t, size: *mut usize) {
        handle(h)?;
        desc(d)?;
        mat_check(mat(a)?, opb, b, c, compute)?;
        if size.is_null() {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        *size = BUFFER;
        Ok(())
    }
    fn cusparseSpSM_analysis(h: cusparseHandle_t, opa: c_int, opb: c_int, _alpha: *const c_void,
                             a: cusparseSpMatDescr_t, b: cusparseDnMatDescr_t, c: cusparseDnMatDescr_t,
                             compute: c_int, _alg: c_int, d: cusparseSpSMDescr_t, _buffer: *mut c_void) {
        handle(h)?;
        let d = desc(d)?;
        let a = mat(a)?;
        mat_check(a, opb, b, c, compute)?;
        d.analysed = Some(analyse(a, opa)?);
        d.values = None;
        Ok(())
    }
    fn cusparseSpSM_solve(h: cusparseHandle_t, opa: c_int, opb: c_int, alpha: *const c_void, a: cusparseSpMatDescr_t,
                          b: cusparseDnMatDescr_t, c: cusparseDnMatDescr_t, compute: c_int, _alg: c_int,
                          d: cusparseSpSMDescr_t) {
        let h = handle(h)?;
        let a = mat(a)?;
        let (ncol, brs, bcs, bv, crs, ccs, cv) = mat_check(a, opb, b, c, compute)?;
        solve(h, desc(d)?, a, opa, alpha, ncol, bv, brs, bcs, cv, crs, ccs)
    }
    fn cusparseSpSM_updateMatrix(h: cusparseHandle_t, d: cusparseSpSMDescr_t, values: *mut c_void, part: c_int) {
        handle(h)?;
        let d = desc(d)?;
        if values.is_null() || !matches!(part, 0 | 1) {
            return Err(CUSPARSE_STATUS_INVALID_VALUE);
        }
        d.values = Some(values as u64);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn levels_of_a_lower_triangle() {
        // the level of each row from its strict lower entries: rows 0, 1 level 0; 2 (needs 0) 1; 3 (needs 2) 2
        let deps: [&[usize]; 4] = [&[], &[], &[0], &[2, 1]];
        let mut level = [0i32; 4];
        for r in 0..4 {
            level[r] = deps[r].iter().map(|&c| level[c] + 1).max().unwrap_or(0);
        }
        assert_eq!(level, [0, 0, 1, 2]);
    }
}
