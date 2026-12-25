use cuda_types::cuda::{CUerror, CUgraphExecUpdateResult, CUresult, CUresultConsts};
use hip_runtime_sys::*;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use zluda_common::FromCuda;

const CUDA_GRAPH_INSTANTIATE_FLAG_AUTO_FREE_ON_LAUNCH: u64 = 1;

static AUTO_FREE_SYNC_EXECS: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

fn auto_free_sync_execs() -> &'static Mutex<HashSet<usize>> {
    AUTO_FREE_SYNC_EXECS.get_or_init(|| Mutex::new(HashSet::new()))
}

unsafe fn graph_has_unmatched_mem_alloc(graph: hipGraph_t) -> bool {
    let mut num_nodes: usize = 0;
    if hipGraphGetNodes(graph, std::ptr::null_mut(), &mut num_nodes).is_err() {
        return true;
    }
    if num_nodes == 0 {
        return false;
    }
    let mut nodes: Vec<hipGraphNode_t> = vec![std::mem::zeroed(); num_nodes];
    if hipGraphGetNodes(graph, nodes.as_mut_ptr(), &mut num_nodes).is_err() {
        return true;
    }
    nodes.truncate(num_nodes);
    let mut allocs: HashSet<usize> = HashSet::new();
    let mut frees: HashSet<usize> = HashSet::new();
    for node in nodes {
        let mut node_type: hipGraphNodeType = std::mem::zeroed();
        if hipGraphNodeGetType(node, &mut node_type).is_err() {
            return true;
        }
        if node_type == hipGraphNodeType::hipGraphNodeTypeGraph {
            return true;
        } else if node_type == hipGraphNodeType::hipGraphNodeTypeMemAlloc {
            let mut params: hipMemAllocNodeParams = std::mem::zeroed();
            if hipGraphMemAllocNodeGetParams(node, &mut params).is_ok() && !params.dptr.is_null() {
                allocs.insert(params.dptr as usize);
            } else {
                return true;
            }
        } else if node_type == hipGraphNodeType::hipGraphNodeTypeMemFree {
            let mut dptr: *mut ::core::ffi::c_void = std::ptr::null_mut();
            if hipGraphMemFreeNodeGetParams(node, std::ptr::from_mut(&mut dptr).cast()).is_ok()
                && !dptr.is_null()
            {
                frees.insert(dptr as usize);
            }
        }
    }
    allocs.iter().any(|ptr| !frees.contains(ptr))
}

pub(crate) unsafe fn destroy(graph: hipGraph_t) -> hipError_t {
    hipGraphDestroy(graph)
}

pub(crate) unsafe fn exec_destroy(graph_exec: hipGraphExec_t) -> hipError_t {
    if let Ok(mut set) = auto_free_sync_execs().lock() {
        set.remove(&(graph_exec as usize));
    }
    hipGraphExecDestroy(graph_exec)
}

pub(crate) fn exec_update_v2(
    h_graph_exec: hipGraphExec_t,
    h_graph: hipGraph_t,
    result_info: &mut cuda_types::cuda::CUgraphExecUpdateResultInfo,
) -> CUresult {
    let mut h_error_node: hipGraphNode_t = unsafe { std::mem::zeroed() };
    let mut update_result: hipGraphExecUpdateResult = hipGraphExecUpdateResult(0);
    unsafe { hipGraphExecUpdate(h_graph_exec, h_graph, &mut h_error_node, &mut update_result) }?;

    // We use FromCuda here instead of transmute in case our hipGraphNode_t representation changes
    // in the future.
    let error_node: *mut hipGraphNode_t =
        FromCuda::<_, CUerror>::from_cuda(&std::ptr::from_mut(&mut result_info.errorNode))?;
    let error_from_node: *mut hipGraphNode_t =
        FromCuda::<_, CUerror>::from_cuda(&std::ptr::from_mut(&mut result_info.errorFromNode))?;
    unsafe { *error_node = h_error_node };
    unsafe { *error_from_node = h_error_node };

    result_info.errorFromNode = result_info.errorNode;
    result_info.result = match update_result {
        hipGraphExecUpdateResult::hipGraphExecUpdateSuccess => {
            CUgraphExecUpdateResult::CU_GRAPH_EXEC_UPDATE_SUCCESS
        }
        hipGraphExecUpdateResult::hipGraphExecUpdateError => {
            CUgraphExecUpdateResult::CU_GRAPH_EXEC_UPDATE_ERROR
        }
        hipGraphExecUpdateResult::hipGraphExecUpdateErrorTopologyChanged => {
            CUgraphExecUpdateResult::CU_GRAPH_EXEC_UPDATE_ERROR_TOPOLOGY_CHANGED
        }
        hipGraphExecUpdateResult::hipGraphExecUpdateErrorNodeTypeChanged => {
            CUgraphExecUpdateResult::CU_GRAPH_EXEC_UPDATE_ERROR_NODE_TYPE_CHANGED
        }
        hipGraphExecUpdateResult::hipGraphExecUpdateErrorFunctionChanged => {
            CUgraphExecUpdateResult::CU_GRAPH_EXEC_UPDATE_ERROR_FUNCTION_CHANGED
        }
        hipGraphExecUpdateResult::hipGraphExecUpdateErrorParametersChanged => {
            CUgraphExecUpdateResult::CU_GRAPH_EXEC_UPDATE_ERROR_PARAMETERS_CHANGED
        }
        hipGraphExecUpdateResult::hipGraphExecUpdateErrorNotSupported => {
            CUgraphExecUpdateResult::CU_GRAPH_EXEC_UPDATE_ERROR_NOT_SUPPORTED
        }
        hipGraphExecUpdateResult::hipGraphExecUpdateErrorUnsupportedFunctionChange => {
            CUgraphExecUpdateResult::CU_GRAPH_EXEC_UPDATE_ERROR_UNSUPPORTED_FUNCTION_CHANGE
        }
        _ => return CUresult::ERROR_NOT_SUPPORTED,
    };

    Ok(())
}

pub(crate) unsafe fn get_nodes(
    graph: hipGraph_t,
    nodes: *mut hipGraphNode_t,
    num_nodes: *mut usize,
) -> hipError_t {
    hipGraphGetNodes(graph, nodes, num_nodes)
}

pub(crate) unsafe fn instantiate_with_flags(
    graph_exec: *mut hipGraphExec_t,
    graph: hipGraph_t,
    flags: u64,
) -> hipError_t {
    let mut effective_flags = flags;
    let mut needs_launch_sync = false;
    if (effective_flags & CUDA_GRAPH_INSTANTIATE_FLAG_AUTO_FREE_ON_LAUNCH) != 0 {
        if !graph_has_unmatched_mem_alloc(graph) {
            effective_flags &= !CUDA_GRAPH_INSTANTIATE_FLAG_AUTO_FREE_ON_LAUNCH;
        } else {
            needs_launch_sync = true;
        }
    }
    let res = hipGraphInstantiateWithFlags(graph_exec, graph, effective_flags);
    if res.is_ok() && needs_launch_sync && !graph_exec.is_null() {
        if let Ok(mut set) = auto_free_sync_execs().lock() {
            set.insert((*graph_exec) as usize);
        }
    }
    res
}

pub(crate) unsafe fn launch(graph_exec: hipGraphExec_t, stream: hipStream_t) -> hipError_t {
    if auto_free_sync_execs()
        .lock()
        .map(|set| set.contains(&(graph_exec as usize)))
        .unwrap_or(false)
    {
        let _ = hipStreamSynchronize(stream);
    }
    hipGraphLaunch(graph_exec, stream)
}

pub(crate) unsafe fn add_memory_alloc_node(
    graph_node: *mut hipGraphNode_t,
    graph: hipGraph_t,
    dependencies: *const hipGraphNode_t,
    num_dependencies: usize,
    node_params: &mut cuda_types::cuda::CUDA_MEM_ALLOC_NODE_PARAMS,
) -> CUresult {
    let mut hip_params: hipMemAllocNodeParams = std::mem::zeroed();
    hip_params.poolProps.allocType = hipMemAllocationType(node_params.poolProps.allocType.0);
    hip_params.poolProps.handleTypes =
        hipMemAllocationHandleType(node_params.poolProps.handleTypes.0);
    hip_params.poolProps.location = hipMemLocation {
        type_: hipMemLocationType(node_params.poolProps.location.type_.0),
        id: node_params.poolProps.location.id,
    };
    hip_params.poolProps.win32SecurityAttributes = node_params.poolProps.win32SecurityAttributes;
    hip_params.poolProps.maxSize = node_params.poolProps.maxSize;
    hip_params.accessDescs = node_params.accessDescs.cast();
    hip_params.accessDescCount = node_params.accessDescCount;
    hip_params.bytesize = node_params.bytesize;
    hip_params.dptr = node_params.dptr.0;
    hipGraphAddMemAllocNode(
        graph_node,
        graph,
        dependencies,
        num_dependencies,
        &mut hip_params,
    )?;
    node_params.dptr = cuda_types::cuda::CUdeviceptr_v2(hip_params.dptr);
    Ok(())
}

pub(crate) unsafe fn memory_alloc_node_get_params(
    node: hipGraphNode_t,
    params_out: &mut cuda_types::cuda::CUDA_MEM_ALLOC_NODE_PARAMS,
) -> CUresult {
    let mut hip_params: hipMemAllocNodeParams = std::mem::zeroed();
    hipGraphMemAllocNodeGetParams(node, &mut hip_params)?;
    params_out.poolProps = std::mem::zeroed();
    params_out.poolProps.allocType =
        cuda_types::cuda::CUmemAllocationType(hip_params.poolProps.allocType.0);
    params_out.poolProps.handleTypes =
        cuda_types::cuda::CUmemAllocationHandleType(hip_params.poolProps.handleTypes.0);
    params_out.poolProps.location = cuda_types::cuda::CUmemLocation {
        type_: cuda_types::cuda::CUmemLocationType(hip_params.poolProps.location.type_.0),
        id: hip_params.poolProps.location.id,
    };
    params_out.poolProps.win32SecurityAttributes = hip_params.poolProps.win32SecurityAttributes;
    params_out.poolProps.maxSize = hip_params.poolProps.maxSize;
    params_out.accessDescs = hip_params.accessDescs.cast();
    params_out.accessDescCount = hip_params.accessDescCount;
    params_out.bytesize = hip_params.bytesize;
    params_out.dptr = cuda_types::cuda::CUdeviceptr_v2(hip_params.dptr);
    Ok(())
}

pub(crate) unsafe fn add_memory_free_node(
    graph_node: *mut hipGraphNode_t,
    graph: hipGraph_t,
    dependencies: *const hipGraphNode_t,
    num_dependencies: usize,
    dptr: hipDeviceptr_t,
) -> hipError_t {
    hipGraphAddMemFreeNode(graph_node, graph, dependencies, num_dependencies, dptr.0)
}

pub(crate) unsafe fn memory_free_node_get_params(
    node: hipGraphNode_t,
    dptr_out: *mut hipDeviceptr_t,
) -> hipError_t {
    hipGraphMemFreeNodeGetParams(node, dptr_out.cast())
}

#[cfg(test)]
mod tests {
    use crate::tests::CudaApi;
    use cuda_macros::test_cuda;
    use cuda_types::cuda::*;
    use std::{mem, ptr};

    #[test_cuda]
    unsafe fn graph_mem_alloc_free_capture_deps_and_auto_free_replay(api: impl CudaApi) {
        api.cuInit(0);
        let mut ctx = mem::zeroed();
        api.cuCtxCreate_v2(&mut ctx, 0, 0);

        let mut stream = mem::zeroed();
        api.cuStreamCreate(&mut stream, 0);

        api.cuStreamBeginCapture_v2(
            stream,
            CUstreamCaptureMode::CU_STREAM_CAPTURE_MODE_THREAD_LOCAL,
        );

        let mut status = mem::zeroed();
        let mut capture_id = 0u64;
        let mut graph = mem::zeroed();
        let mut deps: *const CUgraphNode = ptr::null();
        let mut num_deps = 0usize;
        api.cuStreamGetCaptureInfo_v2(
            stream,
            &mut status,
            &mut capture_id,
            &mut graph,
            &mut deps,
            &mut num_deps,
        );
        assert_eq!(
            status,
            CUstreamCaptureStatus::CU_STREAM_CAPTURE_STATUS_ACTIVE
        );

        let mut alloc_params: CUDA_MEM_ALLOC_NODE_PARAMS = mem::zeroed();
        alloc_params.poolProps.allocType = CUmemAllocationType::CU_MEM_ALLOCATION_TYPE_PINNED;
        alloc_params.poolProps.handleTypes = CUmemAllocationHandleType::CU_MEM_HANDLE_TYPE_NONE;
        alloc_params.poolProps.location = CUmemLocation {
            type_: CUmemLocationType::CU_MEM_LOCATION_TYPE_DEVICE,
            id: 0,
        };
        alloc_params.bytesize = 4096;

        let mut alloc_node = mem::zeroed();
        api.cuGraphAddMemAllocNode(&mut alloc_node, graph, deps, num_deps, &mut alloc_params);
        assert!(!alloc_params.dptr.0.is_null());

        let mut queried_alloc: CUDA_MEM_ALLOC_NODE_PARAMS = mem::zeroed();
        api.cuGraphMemAllocNodeGetParams(alloc_node, &mut queried_alloc);
        assert_eq!(queried_alloc.bytesize, 4096);
        assert_eq!(queried_alloc.dptr.0, alloc_params.dptr.0);

        api.cuStreamUpdateCaptureDependencies(
            stream,
            &mut alloc_node,
            1,
            CUstreamUpdateCaptureDependencies_flags::CU_STREAM_SET_CAPTURE_DEPENDENCIES.0,
        );
        api.cuMemsetD8Async(alloc_params.dptr, 0x3C, 4096, stream);

        api.cuStreamGetCaptureInfo_v2(
            stream,
            &mut status,
            &mut capture_id,
            &mut graph,
            &mut deps,
            &mut num_deps,
        );
        let mut free_node = mem::zeroed();
        api.cuGraphAddMemFreeNode(&mut free_node, graph, deps, num_deps, alloc_params.dptr);

        let mut queried_free = mem::zeroed::<CUdeviceptr_v2>();
        api.cuGraphMemFreeNodeGetParams(free_node, &mut queried_free);
        assert_eq!(queried_free.0, alloc_params.dptr.0);

        api.cuStreamUpdateCaptureDependencies_v2(
            stream,
            &mut free_node,
            ptr::null(),
            1,
            CUstreamUpdateCaptureDependencies_flags::CU_STREAM_SET_CAPTURE_DEPENDENCIES.0,
        );

        let mut ended_graph = mem::zeroed();
        api.cuStreamEndCapture(stream, &mut ended_graph);

        let mut graph_exec = mem::zeroed();
        api.cuGraphInstantiateWithFlags(
            &mut graph_exec,
            ended_graph,
            super::CUDA_GRAPH_INSTANTIATE_FLAG_AUTO_FREE_ON_LAUNCH,
        );

        for _ in 0..16 {
            api.cuGraphLaunch(graph_exec, stream);
        }
        api.cuStreamSynchronize(stream);

        api.cuGraphExecDestroy(graph_exec);
        api.cuGraphDestroy(ended_graph);
        api.cuStreamDestroy_v2(stream);
        api.cuCtxDestroy_v2(ctx);
    }
}
