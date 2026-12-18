//! cusolverSp's low-level API: the staged factorizations with an info object, on the host like the rest of the
//! module (a dense workspace in f64 / complex f64).
//!
//! * csrqr (device and Host): XcsrqrAnalysis records the pattern; Setup stores B = A - mu I (m x n, m >= n); Factor
//!   computes B's Householder QR, and solves for b when b and x are both given; Solve: x = argmin |B x - b|;
//! * csrchol (device and Host): Factor computes the Cholesky factor L of A's lower triangle (A = L L^H); Solve; Diag
//!   (device) gives L's diagonal; a matrix that is not positive definite stops the factorization at the failing
//!   column, which ZeroPivot then reports (Solve leaves x as it is);
//! * csrlu (Host): Factor computes P A = L U with threshold partial pivoting (the diagonal is kept while
//!   |a(j, j)| >= pivot_threshold max |a(i, j)|), Q the identity; XcsrluNnz / csrluExtract give P, Q and L (unit
//!   diagonal stored), U as CSR in descrL's and descrU's bases with the exact zeros left out.
//!
//! Above `SPARSE_MIN` columns csrqr, csrchol and csrlu factor the sparse matrix itself (sp/direct.rs) in the
//! matrix's own column order, as the dense routine (a fill-reducing reordering is the caller's, with csrsymrcm /
//! csrsymamd / csrmetisnd and csrperm): csrqr by multifrontal Householder QR keeping its reflectors (Solve replays
//! them on b), csrlu's L and U are then the sparse factors.
//!
//! ZeroPivot gives the first j with |R(j, j)|, L(j, j) or |U(j, j)| <= tol, -1 if none. BufferInfo reports the
//! dense workspace as internal data and a token workspace, which is not used.

use super::direct::{self, SPARSE_MIN};
use super::more::{apply_qh, back_solve, check_size, dense_of, qr_factor};
use super::*;

/// A sparse factor of a matrix above SPARSE_MIN rows
enum Sp<N> {
    Chol(direct::Chol<N>),
    Lu(direct::Lu<N>),
    /// QR: A - mu I's rows until factored, then the multifrontal factor (in A's own column order)
    QrRows(Vec<Vec<(usize, N)>>),
    Qr(direct::MfQr<N>),
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Qr,
    Chol,
    Lu,
}

struct State<N> {
    kind: Kind,
    m: usize,
    n: usize,
    /// QR: B, then its factors; Cholesky: L in the lower triangle; LU: L \ U
    a: Vec<N>,
    factored: bool,
    taus: Vec<N>,
    /// LU: row k of P A is row order[k] of A
    order: Vec<usize>,
    /// Cholesky: the column where A was found not positive definite
    fail: Option<usize>,
    /// the sparse factor, `a` then empty
    sp: Option<Sp<N>>,
}

enum Fac {
    R(State<f64>),
    C(State<Z>),
}

/// The info object of every low-level API (csrqrInfo_t, csrqrInfoHost_t, csrcholInfo(Host)_t, csrluInfoHost_t) and of
/// the batched QR
pub struct Info {
    /// the analysed (m, n, nnz)
    pub(super) dims: Option<(c_int, c_int, c_int)>,
    fac: Option<Fac>,
}

impl Info {
    pub(super) fn new() -> Info {
        Info { dims: None, fac: None }
    }
    pub(super) fn analyse(&mut self, m: c_int, n: c_int, nnz: c_int) {
        self.dims = Some((m, n, nnz));
        self.fac = None;
    }
}

trait Held: Sc {
    fn hold(s: State<Self>) -> Fac;
    fn held(f: &mut Fac) -> Option<&mut State<Self>>;
}
impl Held for f64 {
    fn hold(s: State<f64>) -> Fac {
        Fac::R(s)
    }
    fn held(f: &mut Fac) -> Option<&mut State<f64>> {
        match f {
            Fac::R(s) => Some(s),
            _ => None,
        }
    }
}
impl Held for Z {
    fn hold(s: State<Z>) -> Fac {
        Fac::C(s)
    }
    fn held(f: &mut Fac) -> Option<&mut State<Z>> {
        match f {
            Fac::C(s) => Some(s),
            _ => None,
        }
    }
}

unsafe fn info_of<'a>(info: *mut Info) -> R<&'a mut Info> {
    info.as_mut().ok_or(CUSOLVER_STATUS_INVALID_VALUE)
}

/// The info's analysed dims, which must be (m, n, nnz)
unsafe fn dims(info: &Info, m: c_int, n: c_int, nnz: c_int) -> R {
    if info.dims != Some((m, n, nnz)) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    Ok(())
}

/// The factored state of type N and kind k
fn state<N: Held>(info: &mut Info, k: Kind) -> R<&mut State<N>> {
    match info.fac.as_mut().and_then(N::held) {
        Some(s) if s.kind == k && s.factored => Ok(s),
        _ => Err(CUSOLVER_STATUS_INVALID_VALUE),
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn analysis(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, rp: *const c_int,
                   ci: *const c_int, info: *mut Info, host: bool) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let info = info_of(info)?;
    if m < n {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    structure_mn(m, n, nnz, d, rp, ci, host)?;
    info.analyse(m, n, nnz);
    Ok(())
}

unsafe fn buffer_info<T: El>(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, info: *mut Info,
                             internal: *mut usize, work: *mut usize) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    dims(info_of(info)?, m, n, nnz)?;
    if internal.is_null() || work.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    *internal = m as usize * n as usize * std::mem::size_of::<T::N>();
    *work = 256;
    Ok(())
}

/// The dense m x n A of an analysed info
#[allow(clippy::too_many_arguments)]
unsafe fn load<T: El>(m: c_int, n: c_int, nnz: c_int, d: Descr, vals: *const T, rp: *const c_int, ci: *const c_int,
                      info: &Info, host: bool) -> R<Vec<T::N>> {
    dims(info, m, n, nnz)?;
    let (rpv, civ) = structure_mn(m, n, nnz, d, rp, ci, host)?;
    check_size(m as usize, n as usize, std::mem::size_of::<T::N>())?;
    let v = std::slice::from_raw_parts(at(vals, nnz as usize, host)?, nnz as usize);
    Ok(dense_of::<T>(m as usize, n as usize, &rpv, &civ, v))
}

fn fresh<N>(kind: Kind, m: usize, n: usize, a: Vec<N>) -> State<N> {
    State { kind, m, n, a, factored: false, taus: Vec::new(), order: Vec::new(), fail: None, sp: None }
}

/// The n x n A of an analysed info as a sparse matrix
#[allow(clippy::too_many_arguments)]
unsafe fn load_sparse<T: El>(n: c_int, nnz: c_int, d: Descr, vals: *const T, rp: *const c_int, ci: *const c_int,
                             info: &Info, host: bool) -> R<direct::Csr<T::N>> {
    dims(info, n, n, nnz)?;
    let (rp, ci) = structure_mn(n, n, nnz, d, rp, ci, host)?;
    let v = read_vec(vals, nnz as usize, host)?;
    Ok(direct::Csr { n: n as usize, rp, ci, v })
}

// ------------------------------------------------------------------------------------------------ QR

#[allow(clippy::too_many_arguments)]
unsafe fn qr_setup<T: El>(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, vals: *const T,
                          rp: *const c_int, ci: *const c_int, mu: T, info: *mut Info, host: bool) -> R
where
    T::N: Held,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let info = info_of(info)?;
    let (mu_, nu) = (m as usize, n as usize);
    let s = mu.get();
    if nu > SPARSE_MIN {
        // sparse: A - mu I's rows (the diagonal entries added where A has none)
        dims(info, m, n, nnz)?;
        let (rpv, civ) = structure_mn(m, n, nnz, d, rp, ci, host)?;
        let v = read_vec(vals, nnz as usize, host)?;
        let mut rows = direct::rows_of(mu_, &rpv, &civ, &v);
        for (j, r) in rows.iter_mut().enumerate().take(nu) {
            match r.binary_search_by_key(&j, |e| e.0) {
                Ok(k) => r[k].1 = r[k].1 - s,
                Err(k) => r.insert(k, (j, T::N::ZERO - s)),
            }
            r.retain(|e| e.1.abs() != 0.0);
        }
        let mut st = fresh(Kind::Qr, mu_, nu, Vec::new());
        st.sp = Some(Sp::QrRows(rows));
        info.fac = Some(T::N::hold(st));
        return Ok(());
    }
    let mut a = load::<T>(m, n, nnz, d, vals, rp, ci, info, host)?;
    for j in 0..nu {
        a[j + j * mu_] = a[j + j * mu_] - s;
    }
    info.fac = Some(T::N::hold(fresh(Kind::Qr, mu_, nu, a)));
    Ok(())
}

unsafe fn qr_solve_with<T: El>(s: &State<T::N>, b: *const T, x: *mut T, host: bool) -> R {
    let mut c = read_vec(b, s.m, host)?;
    match &s.sp {
        Some(Sp::Qr(f)) => return write_vec(x, &f.back(&f.qh(&c)), host),
        Some(Sp::QrRows(_)) => return Err(CUSOLVER_STATUS_INVALID_VALUE),
        _ => {}
    }
    apply_qh(s.m, &s.a, &s.taus, &mut c);
    let perm: Vec<usize> = (0..s.n).collect();
    write_vec(x, &back_solve(s.m, s.n, &s.a, &c, &perm, s.n), host)
}

#[allow(clippy::too_many_arguments)]
unsafe fn qr_fact<T: El>(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, b: *const T, x: *mut T,
                         info: *mut Info, host: bool) -> R
where
    T::N: Held,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let info = info_of(info)?;
    dims(info, m, n, nnz)?;
    let s = match info.fac.as_mut().and_then(T::N::held) {
        Some(s) if s.kind == Kind::Qr => s,
        _ => return Err(CUSOLVER_STATUS_INVALID_VALUE),
    };
    if !s.factored {
        if let Some(Sp::QrRows(rows)) = s.sp.take() {
            s.sp = Some(Sp::Qr(direct::mf_qr(rows, s.n, (0..s.n).collect(), false, None, true)));
        } else {
            let (_, _, taus) = qr_factor(s.m, s.n, &mut s.a, false, 0.0);
            s.taus = taus;
        }
        s.factored = true;
    }
    if !b.is_null() && !x.is_null() {
        qr_solve_with::<T>(s, b, x, host)?;
    }
    Ok(())
}

unsafe fn qr_solve<T: El>(h: cusolverSpHandle_t, m: c_int, n: c_int, b: *const T, x: *mut T, info: *mut Info,
                          host: bool) -> R
where
    T::N: Held,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let s = state::<T::N>(info_of(info)?, Kind::Qr)?;
    if (s.m, s.n) != (m as usize, n as usize) {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    qr_solve_with::<T>(s, b, x, host)
}

// ------------------------------------------------------------------------------------------------ Cholesky, LU

#[allow(clippy::too_many_arguments)]
unsafe fn chol_fact<T: El>(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, vals: *const T, rp: *const c_int,
                           ci: *const c_int, info: *mut Info, host: bool) -> R
where
    T::N: Held,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let info = info_of(info)?;
    let nu = n as usize;
    if nu > SPARSE_MIN {
        let (f, fail) = direct::chol_factor(&load_sparse::<T>(n, nnz, d, vals, rp, ci, info, host)?, false);
        let mut s = fresh(Kind::Chol, nu, nu, Vec::new());
        s.fail = fail;
        s.sp = Some(Sp::Chol(f));
        s.factored = true;
        info.fac = Some(T::N::hold(s));
        return Ok(());
    }
    let mut a = load::<T>(n, n, nnz, d, vals, rp, ci, info, host)?;
    let fail = chol(nu, &mut a, 0.0).err();
    let mut s = fresh(Kind::Chol, nu, nu, a);
    s.fail = fail;
    s.factored = true;
    info.fac = Some(T::N::hold(s));
    Ok(())
}

unsafe fn chol_solve_<T: El>(h: cusolverSpHandle_t, n: c_int, b: *const T, x: *mut T, info: *mut Info, host: bool)
    -> R
where
    T::N: Held,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let s = state::<T::N>(info_of(info)?, Kind::Chol)?;
    if s.n != n as usize {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    if s.fail.is_some() {
        return Ok(());
    }
    let mut v = read_vec(b, s.n, host)?;
    match &s.sp {
        Some(Sp::Chol(f)) => v = f.solve(&v),
        _ => chol_solve(s.n, &s.a, &mut v),
    }
    write_vec(x, &v, host)
}

/// L's diagonal, in the real type R
unsafe fn chol_diag<T: El, Rl: El<N = f64>>(h: cusolverSpHandle_t, info: *mut Info, diag: *mut Rl) -> R
where
    T::N: Held,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let s = state::<T::N>(info_of(info)?, Kind::Chol)?;
    let d: Vec<f64> = match &s.sp {
        Some(Sp::Chol(f)) => (0..s.n).map(|j| f.diag.get(j).copied().unwrap_or(0.0)).collect(),
        _ => (0..s.n).map(|j| s.a[j + j * s.n].real()).collect(),
    };
    write_vec(diag, &d, false)
}

/// P A = L U with threshold partial pivoting, in place; order[k] the row of A in row k
fn lu_threshold<N: Sc>(n: usize, a: &mut [N], thr: f64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..n).collect();
    for j in 0..n {
        let mut imax = j;
        for i in j + 1..n {
            if a[i + j * n].abs() > a[imax + j * n].abs() {
                imax = i;
            }
        }
        let amax = a[imax + j * n].abs();
        if amax == 0.0 {
            continue;
        }
        let p = if a[j + j * n].abs() >= thr * amax { j } else { imax };
        if p != j {
            for k in 0..n {
                a.swap(j + k * n, p + k * n);
            }
            order.swap(j, p);
        }
        let d = a[j + j * n];
        for i in j + 1..n {
            a[i + j * n] = a[i + j * n].div(d);
        }
        for k in j + 1..n {
            let u = a[j + k * n];
            if u.abs() == 0.0 {
                continue;
            }
            for i in j + 1..n {
                a[i + k * n] = a[i + k * n] - a[i + j * n] * u;
            }
        }
    }
    order
}

#[allow(clippy::too_many_arguments)]
unsafe fn lu_fact<T: El>(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, vals: *const T, rp: *const c_int,
                         ci: *const c_int, info: *mut Info, thr: f64) -> R
where
    T::N: Held,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let info = info_of(info)?;
    let nu = n as usize;
    let thr = if thr.is_nan() { 1.0 } else { thr.clamp(0.0, 1.0) };
    if nu > SPARSE_MIN {
        let a = load_sparse::<T>(n, nnz, d, vals, rp, ci, info, true)?;
        // a zero column keeps a zero pivot, as the dense routine
        let f = direct::lu_factor(&a, 0.0, Some(0.0), false, thr).map_err(|_| CUSOLVER_STATUS_INTERNAL_ERROR)?;
        let mut s = fresh(Kind::Lu, nu, nu, Vec::new());
        s.order = f.prow.clone();
        s.sp = Some(Sp::Lu(f));
        s.factored = true;
        info.fac = Some(T::N::hold(s));
        return Ok(());
    }
    let mut a = load::<T>(n, n, nnz, d, vals, rp, ci, info, true)?;
    let order = lu_threshold(nu, &mut a, thr);
    let mut s = fresh(Kind::Lu, nu, nu, a);
    s.order = order;
    s.factored = true;
    info.fac = Some(T::N::hold(s));
    Ok(())
}

unsafe fn lu_solve_<T: El>(h: cusolverSpHandle_t, n: c_int, b: *const T, x: *mut T, info: *mut Info) -> R
where
    T::N: Held,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let s = state::<T::N>(info_of(info)?, Kind::Lu)?;
    let n = n as usize;
    if s.n != n {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let b = read_vec(b, n, true)?;
    if let Some(Sp::Lu(f)) = &s.sp {
        return write_vec(x, &f.solve(&b), true);
    }
    let mut y: Vec<T::N> = s.order.iter().map(|&r| b[r]).collect();
    for j in 0..n {
        for i in j + 1..n {
            y[i] = y[i] - s.a[i + j * n] * y[j];
        }
    }
    for j in (0..n).rev() {
        y[j] = y[j].div(s.a[j + j * n]);
        for i in 0..j {
            y[i] = y[i] - s.a[i + j * n] * y[j];
        }
    }
    write_vec(x, &y, true)
}

/// L's and U's CSR (L with its unit diagonal; U with its whole diagonal; other exact zeros left out)
#[allow(clippy::type_complexity)]
fn lu_parts<N: Sc>(s: &State<N>) -> [(Vec<usize>, Vec<usize>, Vec<N>); 2] {
    if let Some(Sp::Lu(f)) = &s.sp {
        return f.csr();
    }
    let n = s.n;
    let mut out = [(vec![0], Vec::new(), Vec::new()), (vec![0], Vec::new(), Vec::new())];
    for i in 0..n {
        for j in 0..n {
            let v = s.a[i + j * n];
            if j < i && v.abs() != 0.0 {
                out[0].1.push(j);
                out[0].2.push(v);
            }
            if j == i {
                out[0].1.push(j);
                out[0].2.push(N::ONE);
            }
            if j >= i && (j == i || v.abs() != 0.0) {
                out[1].1.push(j);
                out[1].2.push(v);
            }
        }
        out[0].0.push(out[0].1.len());
        out[1].0.push(out[1].1.len());
    }
    out
}

unsafe fn lu_nnz<N: Held>(info: &mut Info, nl: *mut c_int, nu: *mut c_int) -> R {
    let s = state::<N>(info, Kind::Lu)?;
    let [l, u] = lu_parts(s);
    *nl = l.1.len() as c_int;
    *nu = u.1.len() as c_int;
    Ok(())
}

unsafe fn put_csr<T: El>(part: &(Vec<usize>, Vec<usize>, Vec<T::N>), d: Descr, v: *mut T, rp: *mut c_int,
                         ci: *mut c_int) -> R {
    let (_, base) = crate::sparse::legacy_descr(d as *const _).ok_or(CUSOLVER_STATUS_INVALID_VALUE)?;
    let n = part.0.len();
    let nnz = part.1.len();
    let rpo = std::slice::from_raw_parts_mut(at(rp as *const c_int, n, true)?, n);
    for (o, &x) in rpo.iter_mut().zip(&part.0) {
        *o = x as c_int + base;
    }
    let cio = std::slice::from_raw_parts_mut(at(ci as *const c_int, nnz, true)?, nnz);
    for (o, &x) in cio.iter_mut().zip(&part.1) {
        *o = x as c_int + base;
    }
    write_vec(v, &part.2, true)
}

#[allow(clippy::too_many_arguments)]
unsafe fn lu_extract<T: El>(h: cusolverSpHandle_t, p: *mut c_int, q: *mut c_int, dl: Descr, vl: *mut T,
                            rpl: *mut c_int, cil: *mut c_int, du: Descr, vu: *mut T, rpu: *mut c_int, ciu: *mut c_int,
                            info: *mut Info) -> R
where
    T::N: Held,
{
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    let s = state::<T::N>(info_of(info)?, Kind::Lu)?;
    let n = s.n;
    let po = std::slice::from_raw_parts_mut(at(p as *const c_int, n, true)?, n);
    let qo = std::slice::from_raw_parts_mut(at(q as *const c_int, n, true)?, n);
    for k in 0..n {
        po[k] = s.order[k] as c_int;
        qo[k] = match &s.sp {
            Some(Sp::Lu(f)) => f.q[k],
            _ => k,
        } as c_int;
    }
    let [l, u] = lu_parts(s);
    put_csr::<T>(&l, dl, vl, rpl, cil)?;
    put_csr::<T>(&u, du, vu, rpu, ciu)
}

/// The first j with |R(j, j)|, L(j, j) or |U(j, j)| <= tol (Cholesky: or where it stopped), -1 if none
unsafe fn zero_pivot<N: Held>(h: cusolverSpHandle_t, info: *mut Info, kind: Kind, tol: f64, pos: *mut c_int) -> R {
    if h.is_null() {
        return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
    }
    if pos.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    let s = state::<N>(info_of(info)?, kind)?;
    let end = s.fail.unwrap_or(s.n);
    let small = match &s.sp {
        Some(Sp::Chol(f)) => f.diag.iter().position(|&d| d <= tol),
        Some(Sp::Lu(f)) => f.udiag.iter().position(|d| d.abs() <= tol),
        Some(Sp::Qr(f)) => f.rdiag().iter().position(|d| d.abs() <= tol),
        Some(Sp::QrRows(_)) => return Err(CUSOLVER_STATUS_INVALID_VALUE),
        None => {
            let d = |j: usize| s.a[j + j * s.m];
            (0..end).find(|&j| if kind == Kind::Chol { d(j).real() <= tol } else { d(j).abs() <= tol })
        }
    };
    *pos = small.or(s.fail).map_or(-1, |j| j as c_int);
    Ok(())
}

// ------------------------------------------------------------------------------------------------ entries

macro_rules! low_entries {
    ($($t:ty, $r:ty:
        $qbuf:ident $qbufh:ident $qset:ident $qseth:ident $qfac:ident $qfach:ident $qzp:ident $qzph:ident $qsol:ident
        $qsolh:ident $cbuf:ident $cbufh:ident $cfac:ident $cfach:ident $czp:ident $czph:ident $csol:ident $csolh:ident
        $cdiag:ident $lbufh:ident $lfach:ident $lzph:ident $lsolh:ident $lext:ident;)*) => {$(
        entry! {
            fn $qbuf(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                     ci: *const c_int, info: *mut Info, internal: *mut usize, work: *mut usize) {
                let _ = (d, v, rp, ci);
                buffer_info::<$t>(h, m, n, nnz, info, internal, work)
            }
            fn $qbufh(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, v: *const $t,
                      rp: *const c_int, ci: *const c_int, info: *mut Info, internal: *mut usize, work: *mut usize) {
                let _ = (d, v, rp, ci);
                buffer_info::<$t>(h, m, n, nnz, info, internal, work)
            }
            fn $qset(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                     ci: *const c_int, mu: $t, info: *mut Info) {
                qr_setup(h, m, n, nnz, d, v, rp, ci, mu, info, false)
            }
            fn $qseth(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, v: *const $t,
                      rp: *const c_int, ci: *const c_int, mu: $t, info: *mut Info) {
                qr_setup(h, m, n, nnz, d, v, rp, ci, mu, info, true)
            }
            fn $qfac(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, b: *const $t, x: *mut $t,
                     info: *mut Info, buf: *mut c_void) {
                let _ = buf;
                qr_fact(h, m, n, nnz, b, x, info, false)
            }
            fn $qfach(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, b: *const $t, x: *mut $t,
                      info: *mut Info, buf: *mut c_void) {
                let _ = buf;
                qr_fact(h, m, n, nnz, b, x, info, true)
            }
            fn $qzp(h: cusolverSpHandle_t, info: *mut Info, tol: $r, pos: *mut c_int) {
                zero_pivot::<<$t as El>::N>(h, info, Kind::Qr, tol as f64, pos)
            }
            fn $qzph(h: cusolverSpHandle_t, info: *mut Info, tol: $r, pos: *mut c_int) {
                zero_pivot::<<$t as El>::N>(h, info, Kind::Qr, tol as f64, pos)
            }
            fn $qsol(h: cusolverSpHandle_t, m: c_int, n: c_int, b: *const $t, x: *mut $t, info: *mut Info,
                     buf: *mut c_void) {
                let _ = buf;
                qr_solve(h, m, n, b, x, info, false)
            }
            fn $qsolh(h: cusolverSpHandle_t, m: c_int, n: c_int, b: *const $t, x: *mut $t, info: *mut Info,
                      buf: *mut c_void) {
                let _ = buf;
                qr_solve(h, m, n, b, x, info, true)
            }
            fn $cbuf(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                     ci: *const c_int, info: *mut Info, internal: *mut usize, work: *mut usize) {
                let _ = (d, v, rp, ci);
                buffer_info::<$t>(h, n, n, nnz, info, internal, work)
            }
            fn $cbufh(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                      ci: *const c_int, info: *mut Info, internal: *mut usize, work: *mut usize) {
                let _ = (d, v, rp, ci);
                buffer_info::<$t>(h, n, n, nnz, info, internal, work)
            }
            fn $cfac(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                     ci: *const c_int, info: *mut Info, buf: *mut c_void) {
                let _ = buf;
                chol_fact(h, n, nnz, d, v, rp, ci, info, false)
            }
            fn $cfach(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                      ci: *const c_int, info: *mut Info, buf: *mut c_void) {
                let _ = buf;
                chol_fact(h, n, nnz, d, v, rp, ci, info, true)
            }
            fn $czp(h: cusolverSpHandle_t, info: *mut Info, tol: $r, pos: *mut c_int) {
                zero_pivot::<<$t as El>::N>(h, info, Kind::Chol, tol as f64, pos)
            }
            fn $czph(h: cusolverSpHandle_t, info: *mut Info, tol: $r, pos: *mut c_int) {
                zero_pivot::<<$t as El>::N>(h, info, Kind::Chol, tol as f64, pos)
            }
            fn $csol(h: cusolverSpHandle_t, n: c_int, b: *const $t, x: *mut $t, info: *mut Info, buf: *mut c_void) {
                let _ = buf;
                chol_solve_(h, n, b, x, info, false)
            }
            fn $csolh(h: cusolverSpHandle_t, n: c_int, b: *const $t, x: *mut $t, info: *mut Info,
                      buf: *mut c_void) {
                let _ = buf;
                chol_solve_(h, n, b, x, info, true)
            }
            fn $cdiag(h: cusolverSpHandle_t, info: *mut Info, diag: *mut $r) {
                chol_diag::<$t, $r>(h, info, diag)
            }
            fn $lbufh(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                      ci: *const c_int, info: *mut Info, internal: *mut usize, work: *mut usize) {
                let _ = (d, v, rp, ci);
                buffer_info::<$t>(h, n, n, nnz, info, internal, work)
            }
            fn $lfach(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, v: *const $t, rp: *const c_int,
                      ci: *const c_int, info: *mut Info, thr: $r, buf: *mut c_void) {
                let _ = buf;
                lu_fact(h, n, nnz, d, v, rp, ci, info, thr as f64)
            }
            fn $lzph(h: cusolverSpHandle_t, info: *mut Info, tol: $r, pos: *mut c_int) {
                zero_pivot::<<$t as El>::N>(h, info, Kind::Lu, tol as f64, pos)
            }
            fn $lsolh(h: cusolverSpHandle_t, n: c_int, b: *const $t, x: *mut $t, info: *mut Info, buf: *mut c_void) {
                let _ = buf;
                lu_solve_(h, n, b, x, info)
            }
            fn $lext(h: cusolverSpHandle_t, p: *mut c_int, q: *mut c_int, dl: Descr, vl: *mut $t, rpl: *mut c_int,
                     cil: *mut c_int, du: Descr, vu: *mut $t, rpu: *mut c_int, ciu: *mut c_int, info: *mut Info,
                     buf: *mut c_void) {
                let _ = buf;
                lu_extract(h, p, q, dl, vl, rpl, cil, du, vu, rpu, ciu, info)
            }
        }
    )*};
}

low_entries! {
    f32, f32: cusolverSpScsrqrBufferInfo cusolverSpScsrqrBufferInfoHost cusolverSpScsrqrSetup
        cusolverSpScsrqrSetupHost cusolverSpScsrqrFactor cusolverSpScsrqrFactorHost cusolverSpScsrqrZeroPivot
        cusolverSpScsrqrZeroPivotHost cusolverSpScsrqrSolve cusolverSpScsrqrSolveHost cusolverSpScsrcholBufferInfo
        cusolverSpScsrcholBufferInfoHost cusolverSpScsrcholFactor cusolverSpScsrcholFactorHost
        cusolverSpScsrcholZeroPivot cusolverSpScsrcholZeroPivotHost cusolverSpScsrcholSolve cusolverSpScsrcholSolveHost
        cusolverSpScsrcholDiag cusolverSpScsrluBufferInfoHost cusolverSpScsrluFactorHost cusolverSpScsrluZeroPivotHost
        cusolverSpScsrluSolveHost cusolverSpScsrluExtractHost;
    f64, f64: cusolverSpDcsrqrBufferInfo cusolverSpDcsrqrBufferInfoHost cusolverSpDcsrqrSetup
        cusolverSpDcsrqrSetupHost cusolverSpDcsrqrFactor cusolverSpDcsrqrFactorHost cusolverSpDcsrqrZeroPivot
        cusolverSpDcsrqrZeroPivotHost cusolverSpDcsrqrSolve cusolverSpDcsrqrSolveHost cusolverSpDcsrcholBufferInfo
        cusolverSpDcsrcholBufferInfoHost cusolverSpDcsrcholFactor cusolverSpDcsrcholFactorHost
        cusolverSpDcsrcholZeroPivot cusolverSpDcsrcholZeroPivotHost cusolverSpDcsrcholSolve cusolverSpDcsrcholSolveHost
        cusolverSpDcsrcholDiag cusolverSpDcsrluBufferInfoHost cusolverSpDcsrluFactorHost cusolverSpDcsrluZeroPivotHost
        cusolverSpDcsrluSolveHost cusolverSpDcsrluExtractHost;
    C32, f32: cusolverSpCcsrqrBufferInfo cusolverSpCcsrqrBufferInfoHost cusolverSpCcsrqrSetup
        cusolverSpCcsrqrSetupHost cusolverSpCcsrqrFactor cusolverSpCcsrqrFactorHost cusolverSpCcsrqrZeroPivot
        cusolverSpCcsrqrZeroPivotHost cusolverSpCcsrqrSolve cusolverSpCcsrqrSolveHost cusolverSpCcsrcholBufferInfo
        cusolverSpCcsrcholBufferInfoHost cusolverSpCcsrcholFactor cusolverSpCcsrcholFactorHost
        cusolverSpCcsrcholZeroPivot cusolverSpCcsrcholZeroPivotHost cusolverSpCcsrcholSolve cusolverSpCcsrcholSolveHost
        cusolverSpCcsrcholDiag cusolverSpCcsrluBufferInfoHost cusolverSpCcsrluFactorHost cusolverSpCcsrluZeroPivotHost
        cusolverSpCcsrluSolveHost cusolverSpCcsrluExtractHost;
    C64, f64: cusolverSpZcsrqrBufferInfo cusolverSpZcsrqrBufferInfoHost cusolverSpZcsrqrSetup
        cusolverSpZcsrqrSetupHost cusolverSpZcsrqrFactor cusolverSpZcsrqrFactorHost cusolverSpZcsrqrZeroPivot
        cusolverSpZcsrqrZeroPivotHost cusolverSpZcsrqrSolve cusolverSpZcsrqrSolveHost cusolverSpZcsrcholBufferInfo
        cusolverSpZcsrcholBufferInfoHost cusolverSpZcsrcholFactor cusolverSpZcsrcholFactorHost
        cusolverSpZcsrcholZeroPivot cusolverSpZcsrcholZeroPivotHost cusolverSpZcsrcholSolve cusolverSpZcsrcholSolveHost
        cusolverSpZcsrcholDiag cusolverSpZcsrluBufferInfoHost cusolverSpZcsrluFactorHost cusolverSpZcsrluZeroPivotHost
        cusolverSpZcsrluSolveHost cusolverSpZcsrluExtractHost;
}

unsafe fn create(info: *mut *mut Info) -> R {
    if info.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    *info = Box::into_raw(Box::new(Info::new()));
    Ok(())
}

unsafe fn destroy(info: *mut Info) -> R {
    if info.is_null() {
        return Err(CUSOLVER_STATUS_INVALID_VALUE);
    }
    drop(Box::from_raw(info));
    Ok(())
}

entry! {
    fn cusolverSpCreateCsrqrInfoHost(info: *mut *mut Info) {
        create(info)
    }
    fn cusolverSpDestroyCsrqrInfoHost(info: *mut Info) {
        destroy(info)
    }
    fn cusolverSpCreateCsrcholInfo(info: *mut *mut Info) {
        create(info)
    }
    fn cusolverSpDestroyCsrcholInfo(info: *mut Info) {
        destroy(info)
    }
    fn cusolverSpCreateCsrcholInfoHost(info: *mut *mut Info) {
        create(info)
    }
    fn cusolverSpDestroyCsrcholInfoHost(info: *mut Info) {
        destroy(info)
    }
    fn cusolverSpCreateCsrluInfoHost(info: *mut *mut Info) {
        create(info)
    }
    fn cusolverSpDestroyCsrluInfoHost(info: *mut Info) {
        destroy(info)
    }
    fn cusolverSpXcsrqrAnalysis(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr, rp: *const c_int,
                                ci: *const c_int, info: *mut Info) {
        analysis(h, m, n, nnz, d, rp, ci, info, false)
    }
    fn cusolverSpXcsrqrAnalysisHost(h: cusolverSpHandle_t, m: c_int, n: c_int, nnz: c_int, d: Descr,
                                    rp: *const c_int, ci: *const c_int, info: *mut Info) {
        analysis(h, m, n, nnz, d, rp, ci, info, true)
    }
    fn cusolverSpXcsrcholAnalysis(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, rp: *const c_int,
                                  ci: *const c_int, info: *mut Info) {
        analysis(h, n, n, nnz, d, rp, ci, info, false)
    }
    fn cusolverSpXcsrcholAnalysisHost(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, rp: *const c_int,
                                      ci: *const c_int, info: *mut Info) {
        analysis(h, n, n, nnz, d, rp, ci, info, true)
    }
    fn cusolverSpXcsrluAnalysisHost(h: cusolverSpHandle_t, n: c_int, nnz: c_int, d: Descr, rp: *const c_int,
                                    ci: *const c_int, info: *mut Info) {
        analysis(h, n, n, nnz, d, rp, ci, info, true)
    }
    fn cusolverSpXcsrluNnzHost(h: cusolverSpHandle_t, nl: *mut c_int, nu: *mut c_int, info: *mut Info) {
        if h.is_null() {
            return Err(CUSOLVER_STATUS_NOT_INITIALIZED);
        }
        if nl.is_null() || nu.is_null() {
            return Err(CUSOLVER_STATUS_INVALID_VALUE);
        }
        let info = info_of(info)?;
        if matches!(info.fac, Some(Fac::C(_))) {
            lu_nnz::<Z>(info, nl, nu)
        } else {
            lu_nnz::<f64>(info, nl, nu)
        }
    }
}
