use super::context;
use cuda_types::cuda::{CUcontext, CUerror, CUresult};
use hip_runtime_sys::*;
use rustc_hash::FxHashMap;
use std::sync::{LazyLock, Mutex};

struct StreamMeta {
    id: u64,
    context: Option<CUcontext>,
}

struct StreamRegistry {
    next_id: u64,
    streams: FxHashMap<usize, StreamMeta>,
}

static STREAM_REGISTRY: LazyLock<Mutex<StreamRegistry>> = LazyLock::new(|| {
    Mutex::new(StreamRegistry {
        next_id: 3,
        streams: FxHashMap::default(),
    })
});

fn is_special_stream(stream: hipStream_t) -> bool {
    (stream.0 as usize) <= 2
}

fn register_stream(stream: hipStream_t, ctx: Option<CUcontext>) {
    if is_special_stream(stream) {
        return;
    }
    if let Ok(mut reg) = STREAM_REGISTRY.lock() {
        let id = reg.next_id;
        reg.next_id = reg.next_id.wrapping_add(1).max(3);
        reg.streams
            .insert(stream.0 as usize, StreamMeta { id, context: ctx });
    }
}

fn lookup_or_assign_stream_id(stream: hipStream_t) -> u64 {
    let key = stream.0 as usize;
    if key <= 2 {
        return key as u64;
    }
    if let Ok(mut reg) = STREAM_REGISTRY.lock() {
        if let Some(meta) = reg.streams.get(&key) {
            return meta.id;
        }
        let id = reg.next_id;
        reg.next_id = reg.next_id.wrapping_add(1).max(3);
        reg.streams.insert(
            key,
            StreamMeta {
                id,
                context: context::get_current_context().ok(),
            },
        );
        return id;
    }
    key as u64
}

pub(crate) fn synchronize(stream: hipStream_t) -> hipError_t {
    unsafe { hipStreamSynchronize(stream) }
}

pub(crate) fn create(stream: *mut hipStream_t, flags: ::core::ffi::c_uint) -> hipError_t {
    let ctx = context::get_current_context().ok();
    let result = unsafe { hipStreamCreateWithFlags(stream, flags) };
    if result.is_ok() && !stream.is_null() {
        register_stream(unsafe { *stream }, ctx);
    }
    result
}

pub(crate) fn create_with_priority(
    stream: *mut hipStream_t,
    flags: ::core::ffi::c_uint,
    priority: ::core::ffi::c_int,
) -> hipError_t {
    let ctx = context::get_current_context().ok();
    let result = unsafe { hipStreamCreateWithPriority(stream, flags, priority) };
    if result.is_ok() && !stream.is_null() {
        register_stream(unsafe { *stream }, ctx);
    }
    result
}

pub(crate) fn destroy_v2(stream: hipStream_t) -> hipError_t {
    if !is_special_stream(stream) {
        if let Ok(mut reg) = STREAM_REGISTRY.lock() {
            reg.streams.remove(&(stream.0 as usize));
        }
    }
    unsafe { hipStreamDestroy(stream) }
}

pub(crate) fn begin_capture_v2(stream: hipStream_t, mode: hipStreamCaptureMode) -> hipError_t {
    unsafe { hipStreamBeginCapture(stream, mode) }
}

pub(crate) fn end_capture(stream: hipStream_t, graph: *mut hipGraph_t) -> hipError_t {
    unsafe { hipStreamEndCapture(stream, graph) }
}

pub(crate) fn is_capturing(
    stream: hipStream_t,
    capture_status: *mut hipStreamCaptureStatus,
) -> hipError_t {
    unsafe { hipStreamIsCapturing(stream, capture_status) }
}

pub(crate) fn get_capture_info_v2(
    stream: hipStream_t,
    capture_status: *mut hipStreamCaptureStatus,
    id: *mut ::core::ffi::c_ulonglong,
    graph_out: *mut hipGraph_t,
    dependencies_out: *mut *const hipGraphNode_t,
    num_dependencies_out: *mut usize,
) -> hipError_t {
    unsafe {
        hipStreamGetCaptureInfo_v2(
            stream,
            capture_status,
            id,
            graph_out,
            dependencies_out,
            num_dependencies_out,
        )
    }
}

pub(crate) fn get_capture_info_v3(
    stream: hipStream_t,
    capture_status_out: *mut hipStreamCaptureStatus,
    id_out: *mut ::core::ffi::c_ulonglong,
    graph_out: *mut hipGraph_t,
    dependencies_out: *mut *const hipGraphNode_t,
    edge_data_out: *mut *const cuda_types::cuda::CUgraphEdgeData,
    num_dependencies_out: *mut usize,
) -> hipError_t {
    if !edge_data_out.is_null() {
        return hipError_t::ErrorNotSupported;
    }
    unsafe {
        hipStreamGetCaptureInfo_v2(
            stream,
            capture_status_out,
            id_out,
            graph_out,
            dependencies_out,
            num_dependencies_out,
        )
    }
}

pub(crate) fn wait_event(
    stream: hipStream_t,
    event: hipEvent_t,
    flags: ::core::ffi::c_uint,
) -> hipError_t {
    unsafe { hipStreamWaitEvent(stream, event, flags) }
}

pub(crate) fn query(stream: hipStream_t) -> hipError_t {
    unsafe { hipStreamQuery(stream) }
}

pub(crate) fn query_ptsz(stream: hipStream_t) -> hipError_t {
    unsafe { hipStreamQuery(stream) }
}

pub(crate) fn get_flags(stream: hipStream_t, flags: &mut ::core::ffi::c_uint) -> hipError_t {
    unsafe { hipStreamGetFlags(stream, flags) }
}

pub(crate) fn get_flags_ptsz(stream: hipStream_t, flags: &mut ::core::ffi::c_uint) -> hipError_t {
    unsafe { hipStreamGetFlags(stream, flags) }
}

pub(crate) fn get_priority(stream: hipStream_t, priority: &mut ::core::ffi::c_int) -> hipError_t {
    unsafe { hipStreamGetPriority(stream, priority) }
}

pub(crate) fn get_priority_ptsz(
    stream: hipStream_t,
    priority: &mut ::core::ffi::c_int,
) -> hipError_t {
    unsafe { hipStreamGetPriority(stream, priority) }
}

pub(crate) fn get_device(stream: hipStream_t, device: &mut hipDevice_t) -> hipError_t {
    unsafe { hipStreamGetDevice(stream, device) }
}

pub(crate) fn get_device_ptsz(stream: hipStream_t, device: &mut hipDevice_t) -> hipError_t {
    unsafe { hipStreamGetDevice(stream, device) }
}

pub(crate) fn get_id(stream: hipStream_t, stream_id: &mut ::core::ffi::c_ulonglong) -> CUresult {
    *stream_id = lookup_or_assign_stream_id(stream) as ::core::ffi::c_ulonglong;
    Ok(())
}

pub(crate) fn get_id_ptsz(
    stream: hipStream_t,
    stream_id: &mut ::core::ffi::c_ulonglong,
) -> CUresult {
    get_id(stream, stream_id)
}

pub(crate) fn get_context(stream: hipStream_t, pctx: &mut CUcontext) -> CUresult {
    if !is_special_stream(stream) {
        let reg = STREAM_REGISTRY.lock().map_err(|_| CUerror::UNKNOWN)?;
        if let Some(ctx) = reg
            .streams
            .get(&(stream.0 as usize))
            .and_then(|m| m.context)
        {
            *pctx = ctx;
            return Ok(());
        }
    }
    *pctx = context::get_current_context()?;
    Ok(())
}

pub(crate) fn get_ctx_ptsz(stream: hipStream_t, pctx: &mut CUcontext) -> CUresult {
    get_context(stream, pctx)
}

#[cfg(test)]
mod tests {
    use crate::tests::CudaApi;
    use cuda_macros::test_cuda;
    use cuda_types::cuda::*;
    use std::{mem, ptr};

    #[test_cuda]
    pub unsafe fn stream_info_and_query(api: impl CudaApi) {
        api.cuInit(0);
        let mut ctx1 = mem::zeroed();
        api.cuCtxCreate_v2(&mut ctx1, 0, 0);

        let mut stream1 = mem::zeroed();
        api.cuStreamCreate(&mut stream1, CUstream_flags::CU_STREAM_NON_BLOCKING.0);
        let mut stream2 = mem::zeroed();
        api.cuStreamCreateWithPriority(&mut stream2, CUstream_flags::CU_STREAM_DEFAULT.0, 0);

        let mut flags1 = 0u32;
        api.cuStreamGetFlags(stream1, &mut flags1);
        assert_eq!(flags1, CUstream_flags::CU_STREAM_NON_BLOCKING.0);

        let mut flags2 = 1u32;
        api.cuStreamGetFlags_ptsz(stream2, &mut flags2);
        assert_eq!(flags2, CUstream_flags::CU_STREAM_DEFAULT.0);

        let mut prio = -1i32;
        api.cuStreamGetPriority(stream2, &mut prio);
        assert_eq!(prio, 0);

        let mut dev1 = -1;
        api.cuStreamGetDevice(stream1, &mut dev1);
        assert_eq!(dev1, 0);

        let mut id1 = 0u64;
        let mut id1_repeat = 0u64;
        let mut id2 = 0u64;
        api.cuStreamGetId(stream1, &mut id1);
        api.cuStreamGetId_ptsz(stream1, &mut id1_repeat);
        api.cuStreamGetId(stream2, &mut id2);
        assert_eq!(id1, id1_repeat);
        assert_ne!(id1, id2);

        api.cuStreamQuery(stream1);
        api.cuStreamQuery_ptsz(stream2);

        let mut ctx2 = mem::zeroed();
        api.cuCtxCreate_v2(&mut ctx2, 0, 0);

        let mut stream1_ctx = mem::zeroed();
        api.cuStreamGetCtx(stream1, &mut stream1_ctx);
        assert_eq!(stream1_ctx, ctx1);

        let mut default_ctx = mem::zeroed();
        api.cuStreamGetCtx_ptsz(CUstream(ptr::null_mut()), &mut default_ctx);
        assert_eq!(default_ctx, ctx2);

        api.cuStreamDestroy_v2(stream2);
        api.cuStreamDestroy_v2(stream1);
        api.cuCtxDestroy_v2(ctx2);
        api.cuCtxDestroy_v2(ctx1);
    }
}
