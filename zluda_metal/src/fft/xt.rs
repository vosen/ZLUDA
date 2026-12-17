//! The rest of cufftXt on one GPU: XtSetGPUs (device 0), the descriptor API (XtMalloc / XtFree / XtMemcpy and
//! XtExecDescriptor*: a descriptor holds one device buffer, sized for the plan's input, output or in-place data),
//! XtSetWorkArea / XtSetWorkAreaPolicy (recorded: execution allocates its own buffers), the int64 plan properties
//! (recorded, no effect), and the callbacks: XtClearCallback succeeds (none can be set), XtSetCallback,
//! XtSetCallbackSharedSize and XtSetJITCallback return CUFFT_NOT_SUPPORTED (a callback is device code of the
//! application's, or LTO-IR, which the transforms here cannot call), as does XtQueryPlan (multi-GPU factors).

use super::*;
use std::os::raw::c_char;

const CUFFT_INVALID_DEVICE: cufftResult = 11;
const MAX_GPUS: usize = 64;

#[repr(C)]
pub struct CudaXtDesc {
    version: c_int,
    n_gpus: c_int,
    gpus: [c_int; MAX_GPUS],
    data: [*mut c_void; MAX_GPUS],
    size: [usize; MAX_GPUS],
    state: *mut c_void,
}

#[repr(C)]
pub struct CudaLibXtDesc {
    version: c_int,
    descriptor: *mut CudaXtDesc,
    library: c_int,
    sub_format: c_int,
    lib_descriptor: *mut c_void,
}

/// The bytes of a plan's data for a descriptor format: CUFFT_XT_FORMAT_INPUT 0, OUTPUT 1, INPLACE 2, INPLACE_SHUFFLED
/// 3, 1D_INPUT_SHUFFLED 4, DISTRIBUTED_INPUT 5, DISTRIBUTED_OUTPUT 6
fn desc_bytes(plan: cufftHandle, format: c_int) -> Result<usize, cufftResult> {
    let (kind, half, dims, batch, inl, outl, elem) = with_plan(plan, |p| {
        (p.kind, p.half, p.dims, p.batch, p.inl.map(|l| (l.stride, l.dist, l.e1, l.e2)),
         p.outl.map(|l| (l.stride, l.dist, l.e1, l.e2)), p.elem())
    })?;
    let lay = |l: (i64, i64, i64, i64)| Layout { stride: l.0, dist: l.1, e1: l.2, e2: l.3 };
    // 0 complex, 1 real, 2 half-spectrum complex
    let (in_mode, out_mode) = match kind {
        CUFFT_R2C | CUFFT_D2Z => (1, 2),
        CUFFT_C2R | CUFFT_Z2D => (2, 1),
        _ => (0, 0),
    };
    let last = |mode: i32| if mode == 2 { dims[2] / 2 + 1 } else { dims[2] };
    let side = |l: Option<(i64, i64, i64, i64)>, mode: i32, in_place: bool| {
        let lo = l.map(lay).unwrap_or_else(|| default_layout(dims, mode == 2, mode == 1 && in_place));
        span(&lo, dims, last(mode), batch, mode != 1)
    };
    let scalars = match format {
        0 | 4 | 5 => side(inl, in_mode, false),
        1 | 6 => side(outl, out_mode, false),
        2 | 3 => side(inl, in_mode, true).max(side(outl, out_mode, true)),
        _ => return Err(CUFFT_INVALID_VALUE),
    };
    let es = if half != 0 { 2 } else { elem };
    Ok(scalars.max(0) as usize * es as usize)
}

/// A descriptor's buffer: (device address, bytes)
unsafe fn buffer(d: *const CudaLibXtDesc) -> Result<(u64, usize), cufftResult> {
    let d = d.as_ref().ok_or(CUFFT_INVALID_VALUE)?;
    let x = d.descriptor.as_ref().ok_or(CUFFT_INVALID_VALUE)?;
    if x.n_gpus != 1 {
        return Err(CUFFT_INVALID_VALUE);
    }
    Ok((x.data[0] as u64, x.size[0]))
}

/// The host address of `bytes` at device address `a`
unsafe fn host(a: u64, bytes: usize) -> Result<*mut u8, cufftResult> {
    let (p, n) = agx::host_pointer(a).ok_or(CUFFT_INVALID_VALUE)?;
    if (n as usize) < bytes {
        return Err(CUFFT_INVALID_VALUE);
    }
    Ok(p as *mut u8)
}

fn props() -> &'static Mutex<HashMap<(cufftHandle, c_int), i64>> {
    static P: OnceLock<Mutex<HashMap<(cufftHandle, c_int), i64>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

/// NVFFT_PLAN_PROPERTY_INT64_PATIENT_JIT 1, MAX_NUM_HOST_THREADS 2, BLUESTEIN_ONLY 3, DISABLE_FMA 4
fn prop_ok(plan: cufftHandle, prop: c_int) -> R {
    with_plan(plan, |_| ())?;
    if !(1..=4).contains(&prop) {
        return Err(CUFFT_INVALID_VALUE);
    }
    Ok(())
}

entry! {
    fn cufftXtSetGPUs(plan: cufftHandle, n: c_int, which: *mut c_int) {
        with_plan(plan, |_| ())?;
        if n < 1 || which.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        // one device: ordinal 0
        if n != 1 || *which != 0 {
            return Err(CUFFT_INVALID_DEVICE);
        }
        Ok(())
    }
    fn cufftXtMalloc(plan: cufftHandle, desc: *mut *mut CudaLibXtDesc, format: c_int) {
        if desc.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        let bytes = desc_bytes(plan, format)?;
        let a = agx::alloc(bytes.max(16) as u64).map_err(|_| CUFFT_ALLOC_FAILED)?;
        let mut x = Box::new(CudaXtDesc {
            version: 1,
            n_gpus: 1,
            gpus: [0; MAX_GPUS],
            data: [std::ptr::null_mut(); MAX_GPUS],
            size: [0; MAX_GPUS],
            state: std::ptr::null_mut(),
        });
        x.data[0] = a as *mut c_void;
        x.size[0] = bytes;
        *desc = Box::into_raw(Box::new(CudaLibXtDesc {
            version: 1,
            descriptor: Box::into_raw(x),
            library: 0,
            sub_format: format,
            lib_descriptor: std::ptr::null_mut(),
        }));
        Ok(())
    }
    fn cufftXtFree(desc: *mut CudaLibXtDesc) {
        if desc.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        let d = Box::from_raw(desc);
        if !d.descriptor.is_null() {
            let x = Box::from_raw(d.descriptor);
            for g in 0..(x.n_gpus.clamp(0, MAX_GPUS as c_int) as usize) {
                if !x.data[g].is_null() {
                    agx::free(x.data[g] as u64);
                }
            }
        }
        Ok(())
    }
    fn cufftXtMemcpy(plan: cufftHandle, dst: *mut c_void, src: *mut c_void, kind: c_int) {
        with_plan(plan, |_| ())?;
        if dst.is_null() || src.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        // CUFFT_COPY_HOST_TO_DEVICE 0, DEVICE_TO_HOST 1, DEVICE_TO_DEVICE 2
        match kind {
            0 => {
                let (a, n) = buffer(dst as *const CudaLibXtDesc)?;
                std::ptr::copy_nonoverlapping(src as *const u8, host(a, n)?, n);
            }
            1 => {
                let (a, n) = buffer(src as *const CudaLibXtDesc)?;
                std::ptr::copy_nonoverlapping(host(a, n)? as *const u8, dst as *mut u8, n);
            }
            2 => {
                let (s, ns) = buffer(src as *const CudaLibXtDesc)?;
                let (d, nd) = buffer(dst as *const CudaLibXtDesc)?;
                let n = ns.min(nd);
                std::ptr::copy(host(s, n)? as *const u8, host(d, n)?, n);
            }
            _ => return Err(CUFFT_INVALID_VALUE),
        }
        Ok(())
    }
    fn cufftXtExecDescriptor(plan: cufftHandle, input: *mut CudaLibXtDesc, output: *mut CudaLibXtDesc, dir: c_int) {
        let (i, o) = (buffer(input)?.0, buffer(output)?.0);
        ok(cufftXtExec(plan, i as _, o as _, dir))
    }
    fn cufftXtExecDescriptorC2C(plan: cufftHandle, input: *mut CudaLibXtDesc, output: *mut CudaLibXtDesc, dir: c_int) {
        ok(cufftExecC2C(plan, buffer(input)?.0 as _, buffer(output)?.0 as _, dir))
    }
    fn cufftXtExecDescriptorZ2Z(plan: cufftHandle, input: *mut CudaLibXtDesc, output: *mut CudaLibXtDesc, dir: c_int) {
        ok(cufftExecZ2Z(plan, buffer(input)?.0 as _, buffer(output)?.0 as _, dir))
    }
    fn cufftXtExecDescriptorR2C(plan: cufftHandle, input: *mut CudaLibXtDesc, output: *mut CudaLibXtDesc) {
        ok(cufftExecR2C(plan, buffer(input)?.0 as _, buffer(output)?.0 as _))
    }
    fn cufftXtExecDescriptorD2Z(plan: cufftHandle, input: *mut CudaLibXtDesc, output: *mut CudaLibXtDesc) {
        ok(cufftExecD2Z(plan, buffer(input)?.0 as _, buffer(output)?.0 as _))
    }
    fn cufftXtExecDescriptorC2R(plan: cufftHandle, input: *mut CudaLibXtDesc, output: *mut CudaLibXtDesc) {
        ok(cufftExecC2R(plan, buffer(input)?.0 as _, buffer(output)?.0 as _))
    }
    fn cufftXtExecDescriptorZ2D(plan: cufftHandle, input: *mut CudaLibXtDesc, output: *mut CudaLibXtDesc) {
        ok(cufftExecZ2D(plan, buffer(input)?.0 as _, buffer(output)?.0 as _))
    }
    fn cufftXtSetWorkArea(plan: cufftHandle, areas: *mut *mut c_void) {
        if areas.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        ok(cufftSetWorkArea(plan, *areas))
    }
    fn cufftXtSetWorkAreaPolicy(plan: cufftHandle, policy: c_int, size: *mut usize) {
        let _ = size;
        with_plan(plan, |_| ())?;
        // CUFFT_WORKAREA_MINIMAL 0, USER 1, PERFORMANCE 2
        if !(0..=2).contains(&policy) {
            return Err(CUFFT_INVALID_VALUE);
        }
        Ok(())
    }
    fn cufftXtQueryPlan(plan: cufftHandle, query: *mut c_void, kind: c_int) {
        let _ = (query, kind);
        with_plan(plan, |_| ())?;
        Err(CUFFT_NOT_SUPPORTED)
    }
    fn cufftGetPlanPropertyInt64(plan: cufftHandle, prop: c_int, v: *mut i64) {
        prop_ok(plan, prop)?;
        if v.is_null() {
            return Err(CUFFT_INVALID_VALUE);
        }
        *v = props().lock().unwrap().get(&(plan, prop)).copied().unwrap_or(0);
        Ok(())
    }
    fn cufftSetPlanPropertyInt64(plan: cufftHandle, prop: c_int, v: i64) {
        prop_ok(plan, prop)?;
        if v < 0 {
            return Err(CUFFT_INVALID_VALUE);
        }
        props().lock().unwrap().insert((plan, prop), v);
        Ok(())
    }
    fn cufftResetPlanProperty(plan: cufftHandle, prop: c_int) {
        prop_ok(plan, prop)?;
        props().lock().unwrap().remove(&(plan, prop));
        Ok(())
    }
    fn cufftXtSetCallback(plan: cufftHandle, routine: *mut *mut c_void, kind: c_int, info: *mut *mut c_void) {
        let _ = (routine, kind, info);
        with_plan(plan, |_| ())?;
        Err(CUFFT_NOT_SUPPORTED)
    }
    fn cufftXtClearCallback(plan: cufftHandle, kind: c_int) {
        let _ = kind;
        with_plan(plan, |_| ())?;
        Ok(())
    }
    fn cufftXtSetCallbackSharedSize(plan: cufftHandle, kind: c_int, bytes: usize) {
        let _ = (kind, bytes);
        with_plan(plan, |_| ())?;
        Err(CUFFT_NOT_SUPPORTED)
    }
    fn cufftXtSetJITCallback(plan: cufftHandle, name: *const c_char, fatbin: *const c_void, size: usize, kind: c_int,
                             info: *mut *mut c_void) {
        let _ = (name, fatbin, size, kind, info);
        with_plan(plan, |_| ())?;
        Err(CUFFT_NOT_SUPPORTED)
    }
}
