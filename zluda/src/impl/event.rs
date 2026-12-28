use hip_runtime_sys::*;
use std::ptr;

pub(crate) unsafe fn create(event: *mut hipEvent_t, flags: ::core::ffi::c_uint) -> hipError_t {
    // Flag values are compatible between CUDA and HIP for 0,1,2,4
    hipEventCreateWithFlags(event, flags)
}

pub(crate) unsafe fn elapsed_time(
    milliseconds: *mut ::core::ffi::c_float,
    start: hipEvent_t,
    end: hipEvent_t,
) -> hipError_t {
    // Flag values are compatible between CUDA and HIP for 0,1,2,4
    hipEventElapsedTime(milliseconds, start, end)
}

pub(crate) unsafe fn elapsed_time_v2(
    milliseconds: *mut ::core::ffi::c_float,
    start: hipEvent_t,
    end: hipEvent_t,
) -> hipError_t {
    elapsed_time(milliseconds, start, end)
}

pub(crate) unsafe fn query(event: hipEvent_t) -> hipError_t {
    hipEventQuery(event)
}

pub(crate) unsafe fn destroy_v2(event: hipEvent_t) -> hipError_t {
    hipEventDestroy(event)
}

pub(crate) unsafe fn record(event: hipEvent_t, stream: hipStream_t) -> hipError_t {
    hipEventRecord(event, stream)
}

// Emit explicit HIP Graph EventRecord / EventWait nodes during active capture.
// Works on ROCm 6.4.0+ without hipEventRecordWithFlags and avoids a ROCm CLR
// use-after-free when external event flags are combined with cross-stream
// fork/join capture.
pub(crate) unsafe fn add_external_graph_node(
    stream: hipStream_t,
    event: hipEvent_t,
    is_record: bool,
) -> hipError_t {
    let mut status = hipStreamCaptureStatus::hipStreamCaptureStatusNone;
    let mut graph: hipGraph_t = ptr::null_mut();
    let mut deps: *const hipGraphNode_t = ptr::null();
    let mut num_deps: usize = 0;
    let info_res = hipStreamGetCaptureInfo_v2(
        stream,
        &mut status,
        ptr::null_mut(),
        &mut graph,
        &mut deps,
        &mut num_deps,
    );
    if info_res.is_err() {
        return info_res;
    }
    if status == hipStreamCaptureStatus::hipStreamCaptureStatusInvalidated {
        return hipError_t::ErrorStreamCaptureInvalidated;
    }
    if status != hipStreamCaptureStatus::hipStreamCaptureStatusActive || graph.is_null() {
        return hipError_t::ErrorInvalidValue;
    }

    let mut node: hipGraphNode_t = ptr::null_mut();
    let add_res = if is_record {
        hipGraphAddEventRecordNode(&mut node, graph, deps, num_deps, event)
    } else {
        hipGraphAddEventWaitNode(&mut node, graph, deps, num_deps, event)
    };
    if add_res.is_err() {
        return add_res;
    }

    hipStreamUpdateCaptureDependencies(
        stream,
        &mut node,
        1,
        hipStreamUpdateCaptureDependenciesFlags::hipStreamSetCaptureDependencies.0,
    )
}

pub(crate) unsafe fn record_with_flags(
    event: hipEvent_t,
    stream: hipStream_t,
    flags: ::core::ffi::c_uint,
) -> hipError_t {
    // Flag values are compatible between CUDA and HIP for 0,1
    if flags == hipEventRecordDefault {
        hipEventRecord(event, stream)
    } else if flags == hipEventRecordExternal {
        add_external_graph_node(stream, event, true)
    } else {
        hipError_t::ErrorInvalidValue
    }
}

pub(crate) unsafe fn synchronize(event: hipEvent_t) -> hipError_t {
    hipEventSynchronize(event)
}

#[cfg(test)]
mod tests {
    use crate::tests::CudaApi;
    use cuda_macros::test_cuda;
    use cuda_types::cuda::*;
    use std::{mem, ptr};

    #[test_cuda]
    pub unsafe fn external_event_graph_capture_fork_join_and_replay(api: impl CudaApi) {
        api.cuInit(0);
        let mut ctx = mem::zeroed::<CUcontext>();
        api.cuCtxCreate_v2(&mut ctx, 0, 0);

        let mut s1 = mem::zeroed::<CUstream>();
        let mut s2 = mem::zeroed::<CUstream>();
        api.cuStreamCreate(&mut s1, 0);
        api.cuStreamCreate(&mut s2, 0);

        let mut ev_ext1 = mem::zeroed::<CUevent>();
        let mut ev_ext2 = mem::zeroed::<CUevent>();
        let mut ev_fork = mem::zeroed::<CUevent>();
        let mut ev_join = mem::zeroed::<CUevent>();
        let disable_timing = CUevent_flags::CU_EVENT_DISABLE_TIMING.0;
        api.cuEventCreate(&mut ev_ext1, disable_timing);
        api.cuEventCreate(&mut ev_ext2, disable_timing);
        api.cuEventCreate(&mut ev_fork, disable_timing);
        api.cuEventCreate(&mut ev_join, disable_timing);

        // Unknown flags and external flags outside capture must return ERROR_INVALID_VALUE.
        assert_eq!(
            CUresult::ERROR_INVALID_VALUE,
            api.cuEventRecordWithFlags_unchecked(ev_ext1, s1, 2)
        );
        assert_eq!(
            CUresult::ERROR_INVALID_VALUE,
            api.cuEventRecordWithFlags_unchecked(
                ev_ext1,
                s1,
                CUevent_record_flags::CU_EVENT_RECORD_EXTERNAL.0,
            )
        );
        assert_eq!(
            CUresult::ERROR_INVALID_VALUE,
            api.cuStreamWaitEvent_unchecked(
                s1,
                ev_ext1,
                CUevent_wait_flags::CU_EVENT_WAIT_EXTERNAL.0,
            )
        );

        api.cuEventRecord(ev_ext1, s1);
        api.cuEventRecord(ev_ext2, s1);
        api.cuStreamSynchronize(s1);

        // Cross-stream fork/join capture with repeated external wait/record nodes.
        api.cuStreamBeginCapture_v2(s1, CUstreamCaptureMode::CU_STREAM_CAPTURE_MODE_GLOBAL);
        for i in 0..8 {
            let ev_ext = if i % 2 == 0 { ev_ext1 } else { ev_ext2 };
            api.cuStreamWaitEvent(s1, ev_ext, CUevent_wait_flags::CU_EVENT_WAIT_EXTERNAL.0);
            api.cuEventRecord(ev_fork, s1);
            api.cuStreamWaitEvent(s2, ev_fork, 0);
            api.cuEventRecord(ev_join, s2);
            api.cuStreamWaitEvent(s1, ev_join, 0);
            api.cuEventRecordWithFlags(
                ev_ext,
                s1,
                CUevent_record_flags::CU_EVENT_RECORD_EXTERNAL.0,
            );
            let churn = vec![0xAAu8; 128];
            std::hint::black_box(&churn);
        }

        let mut graph = mem::zeroed::<CUgraph>();
        api.cuStreamEndCapture(s1, &mut graph);
        assert!(!graph.is_null());

        let mut num_nodes = 0usize;
        api.cuGraphGetNodes(graph, ptr::null_mut(), &mut num_nodes);
        assert_eq!(num_nodes, 16);

        let mut exec = mem::zeroed::<CUgraphExec>();
        api.cuGraphInstantiateWithFlags(&mut exec, graph, 0);
        for _ in 0..4 {
            api.cuGraphLaunch(exec, s1);
            api.cuStreamSynchronize(s1);
        }

        api.cuGraphExecDestroy(exec);
        api.cuGraphDestroy(graph);
        api.cuEventDestroy_v2(ev_join);
        api.cuEventDestroy_v2(ev_fork);
        api.cuEventDestroy_v2(ev_ext2);
        api.cuEventDestroy_v2(ev_ext1);
        api.cuStreamDestroy_v2(s2);
        api.cuStreamDestroy_v2(s1);
    }
}
