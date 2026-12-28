use cuda_types::cuda::{CUerror, CUgraphExecUpdateResult, CUresult, CUresultConsts};
use hip_runtime_sys::*;
use zluda_common::FromCuda;

pub(crate) unsafe fn destroy(graph: hipGraph_t) -> hipError_t {
    hipGraphDestroy(graph)
}

pub(crate) unsafe fn exec_destroy(graph_exec: hipGraphExec_t) -> hipError_t {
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

pub(crate) unsafe fn get_root_nodes(
    graph: hipGraph_t,
    root_nodes: *mut hipGraphNode_t,
    num_root_nodes: *mut usize,
) -> hipError_t {
    hipGraphGetRootNodes(graph, root_nodes, num_root_nodes)
}

pub(crate) unsafe fn get_edges(
    graph: hipGraph_t,
    from: *mut hipGraphNode_t,
    to: *mut hipGraphNode_t,
    num_edges: *mut usize,
) -> hipError_t {
    hipGraphGetEdges(graph, from, to, num_edges)
}

pub(crate) unsafe fn get_edges_v2(
    graph: hipGraph_t,
    from: *mut hipGraphNode_t,
    to: *mut hipGraphNode_t,
    edge_data: Option<&mut cuda_types::cuda::CUgraphEdgeData>,
    num_edges: *mut usize,
) -> hipError_t {
    if edge_data.is_some() {
        return hipError_t::ErrorNotSupported;
    }
    hipGraphGetEdges(graph, from, to, num_edges)
}

pub(crate) unsafe fn node_get_dependencies(
    node: hipGraphNode_t,
    dependencies: *mut hipGraphNode_t,
    num_dependencies: *mut usize,
) -> hipError_t {
    hipGraphNodeGetDependencies(node, dependencies, num_dependencies)
}

pub(crate) unsafe fn node_get_dependencies_v2(
    node: hipGraphNode_t,
    dependencies: *mut hipGraphNode_t,
    edge_data: Option<&mut cuda_types::cuda::CUgraphEdgeData>,
    num_dependencies: *mut usize,
) -> hipError_t {
    if edge_data.is_some() {
        return hipError_t::ErrorNotSupported;
    }
    hipGraphNodeGetDependencies(node, dependencies, num_dependencies)
}

pub(crate) unsafe fn node_get_dependent_nodes(
    node: hipGraphNode_t,
    dependent_nodes: *mut hipGraphNode_t,
    num_dependent_nodes: *mut usize,
) -> hipError_t {
    hipGraphNodeGetDependentNodes(node, dependent_nodes, num_dependent_nodes)
}

pub(crate) unsafe fn node_get_dependent_nodes_v2(
    node: hipGraphNode_t,
    dependent_nodes: *mut hipGraphNode_t,
    edge_data: Option<&mut cuda_types::cuda::CUgraphEdgeData>,
    num_dependent_nodes: *mut usize,
) -> hipError_t {
    if edge_data.is_some() {
        return hipError_t::ErrorNotSupported;
    }
    hipGraphNodeGetDependentNodes(node, dependent_nodes, num_dependent_nodes)
}

pub(crate) unsafe fn node_get_type(
    node: hipGraphNode_t,
    node_type: &mut cuda_types::cuda::CUgraphNodeType,
) -> CUresult {
    let mut hip_type = hipGraphNodeType(0);
    hipGraphNodeGetType(node, &mut hip_type)?;
    *node_type = match hip_type {
        hipGraphNodeType::hipGraphNodeTypeKernel => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_KERNEL
        }
        hipGraphNodeType::hipGraphNodeTypeMemcpy
        | hipGraphNodeType::hipGraphNodeTypeMemcpyFromSymbol
        | hipGraphNodeType::hipGraphNodeTypeMemcpyToSymbol => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_MEMCPY
        }
        hipGraphNodeType::hipGraphNodeTypeMemset => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_MEMSET
        }
        hipGraphNodeType::hipGraphNodeTypeHost => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_HOST
        }
        hipGraphNodeType::hipGraphNodeTypeGraph => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_GRAPH
        }
        hipGraphNodeType::hipGraphNodeTypeEmpty => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_EMPTY
        }
        hipGraphNodeType::hipGraphNodeTypeWaitEvent => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_WAIT_EVENT
        }
        hipGraphNodeType::hipGraphNodeTypeEventRecord => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_EVENT_RECORD
        }
        hipGraphNodeType::hipGraphNodeTypeExtSemaphoreSignal => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_EXT_SEMAS_SIGNAL
        }
        hipGraphNodeType::hipGraphNodeTypeExtSemaphoreWait => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_EXT_SEMAS_WAIT
        }
        hipGraphNodeType::hipGraphNodeTypeMemAlloc => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_MEM_ALLOC
        }
        hipGraphNodeType::hipGraphNodeTypeMemFree => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_MEM_FREE
        }
        hipGraphNodeType::hipGraphNodeTypeBatchMemOp => {
            cuda_types::cuda::CUgraphNodeType::CU_GRAPH_NODE_TYPE_BATCH_MEM_OP
        }
        _ => return CUresult::ERROR_NOT_SUPPORTED,
    };
    Ok(())
}

pub(crate) unsafe fn instantiate(
    graph_exec: *mut hipGraphExec_t,
    graph: hipGraph_t,
    error_node: *mut hipGraphNode_t,
    log_buffer: *mut ::core::ffi::c_char,
    buffer_size: usize,
) -> hipError_t {
    hipGraphInstantiate(graph_exec, graph, error_node, log_buffer, buffer_size)
}

pub(crate) unsafe fn instantiate_v2(
    graph_exec: *mut hipGraphExec_t,
    graph: hipGraph_t,
    error_node: *mut hipGraphNode_t,
    log_buffer: *mut ::core::ffi::c_char,
    buffer_size: usize,
) -> hipError_t {
    hipGraphInstantiate(graph_exec, graph, error_node, log_buffer, buffer_size)
}

pub(crate) unsafe fn instantiate_with_flags(
    graph_exec: *mut hipGraphExec_t,
    graph: hipGraph_t,
    flags: u64,
) -> hipError_t {
    hipGraphInstantiateWithFlags(graph_exec, graph, flags)
}

pub(crate) unsafe fn instantiate_with_params(
    graph_exec: *mut hipGraphExec_t,
    graph: hipGraph_t,
    params: Option<&mut cuda_types::cuda::CUDA_GRAPH_INSTANTIATE_PARAMS>,
) -> CUresult {
    let Some(cu_params) = params else {
        hipGraphInstantiateWithFlags(graph_exec, graph, 0)?;
        return Ok(());
    };
    let upload_stream: hipStream_t = FromCuda::<_, CUerror>::from_cuda(&cu_params.hUploadStream)?;
    let mut hip_params = hipGraphInstantiateParams {
        errNode_out: std::mem::zeroed(),
        flags: cu_params.flags,
        result_out: hipGraphInstantiateResult::hipGraphInstantiateSuccess,
        uploadStream: upload_stream,
    };
    let result = hipGraphInstantiateWithParams(graph_exec, graph, &mut hip_params);
    let err_ptr: *mut hipGraphNode_t =
        FromCuda::<_, CUerror>::from_cuda(&std::ptr::from_mut(&mut cu_params.hErrNode_out))?;
    *err_ptr = hip_params.errNode_out;
    cu_params.result_out = match hip_params.result_out {
        hipGraphInstantiateResult::hipGraphInstantiateSuccess => {
            cuda_types::cuda::CUgraphInstantiateResult::CUDA_GRAPH_INSTANTIATE_SUCCESS
        }
        hipGraphInstantiateResult::hipGraphInstantiateError => {
            cuda_types::cuda::CUgraphInstantiateResult::CUDA_GRAPH_INSTANTIATE_ERROR
        }
        hipGraphInstantiateResult::hipGraphInstantiateInvalidStructure => {
            cuda_types::cuda::CUgraphInstantiateResult::CUDA_GRAPH_INSTANTIATE_INVALID_STRUCTURE
        }
        hipGraphInstantiateResult::hipGraphInstantiateNodeOperationNotSupported => {
            cuda_types::cuda::CUgraphInstantiateResult::CUDA_GRAPH_INSTANTIATE_NODE_OPERATION_NOT_SUPPORTED
        }
        hipGraphInstantiateResult::hipGraphInstantiateMultipleDevicesNotSupported => {
            cuda_types::cuda::CUgraphInstantiateResult::CUDA_GRAPH_INSTANTIATE_MULTIPLE_CTXS_NOT_SUPPORTED
        }
        _ => cuda_types::cuda::CUgraphInstantiateResult::CUDA_GRAPH_INSTANTIATE_ERROR,
    };
    result?;
    Ok(())
}

pub(crate) unsafe fn instantiate_with_params_ptsz(
    graph_exec: *mut hipGraphExec_t,
    graph: hipGraph_t,
    params: Option<&mut cuda_types::cuda::CUDA_GRAPH_INSTANTIATE_PARAMS>,
) -> CUresult {
    instantiate_with_params(graph_exec, graph, params)
}

pub(crate) unsafe fn upload(graph_exec: hipGraphExec_t, stream: hipStream_t) -> hipError_t {
    hipGraphUpload(graph_exec, stream)
}

pub(crate) unsafe fn upload_ptsz(graph_exec: hipGraphExec_t, stream: hipStream_t) -> hipError_t {
    hipGraphUpload(graph_exec, stream)
}

pub(crate) unsafe fn launch(graph_exec: hipGraphExec_t, stream: hipStream_t) -> hipError_t {
    hipGraphLaunch(graph_exec, stream)
}

pub(crate) unsafe fn launch_ptsz(graph_exec: hipGraphExec_t, stream: hipStream_t) -> hipError_t {
    hipGraphLaunch(graph_exec, stream)
}

#[cfg(test)]
mod tests {
    use crate::tests::CudaApi;
    use cuda_macros::test_cuda;
    use cuda_types::cuda::*;
    use std::{mem, ptr};

    #[test_cuda]
    pub unsafe fn graph_capture_inspect_upload_and_launch(api: impl CudaApi) {
        api.cuInit(0);
        let mut ctx = mem::zeroed();
        api.cuCtxCreate_v2(&mut ctx, 0, 0);

        let mut stream = mem::zeroed();
        api.cuStreamCreate(&mut stream, 0);

        let len = 64usize;
        let mut dev_buf = mem::zeroed();
        api.cuMemAlloc_v2(&mut dev_buf, len);

        api.cuStreamBeginCapture_v2(
            stream,
            CUstreamCaptureMode::CU_STREAM_CAPTURE_MODE_THREAD_LOCAL,
        );
        api.cuMemsetD8Async(dev_buf, 0x5A, len, stream);
        let mut graph = mem::zeroed();
        api.cuStreamEndCapture(stream, &mut graph);

        let mut num_roots = 0usize;
        api.cuGraphGetRootNodes(graph, ptr::null_mut(), &mut num_roots);
        assert_eq!(num_roots, 1);

        let mut roots = [mem::zeroed::<CUgraphNode>()];
        api.cuGraphGetRootNodes(graph, roots.as_mut_ptr(), &mut num_roots);
        assert_eq!(num_roots, 1);

        let mut node_type = mem::zeroed::<CUgraphNodeType>();
        api.cuGraphNodeGetType(roots[0], &mut node_type);
        assert_eq!(node_type, CUgraphNodeType::CU_GRAPH_NODE_TYPE_MEMSET);

        let mut num_edges = 1usize;
        api.cuGraphGetEdges(graph, ptr::null_mut(), ptr::null_mut(), &mut num_edges);
        assert_eq!(num_edges, 0);

        let mut num_deps = 1usize;
        api.cuGraphNodeGetDependencies(roots[0], ptr::null_mut(), &mut num_deps);
        assert_eq!(num_deps, 0);

        let mut num_dependents = 1usize;
        api.cuGraphNodeGetDependentNodes(roots[0], ptr::null_mut(), &mut num_dependents);
        assert_eq!(num_dependents, 0);

        let mut graph_exec = mem::zeroed();
        let mut params = CUDA_GRAPH_INSTANTIATE_PARAMS {
            flags: 0,
            hUploadStream: mem::zeroed(),
            hErrNode_out: mem::zeroed(),
            result_out: CUgraphInstantiateResult::CUDA_GRAPH_INSTANTIATE_ERROR,
        };
        api.cuGraphInstantiateWithParams(&mut graph_exec, graph, &mut params);
        assert_eq!(
            params.result_out,
            CUgraphInstantiateResult::CUDA_GRAPH_INSTANTIATE_SUCCESS
        );
        api.cuGraphUpload(graph_exec, stream);
        api.cuGraphLaunch(graph_exec, stream);
        api.cuStreamSynchronize(stream);

        let mut host = vec![0u8; len];
        api.cuMemcpyDtoH_v2(host.as_mut_ptr().cast(), dev_buf, len);
        assert!(host.iter().all(|&b| b == 0x5A));

        api.cuGraphExecDestroy(graph_exec);
        api.cuGraphDestroy(graph);
        api.cuMemFree_v2(dev_buf);
        api.cuStreamDestroy_v2(stream);
        api.cuCtxDestroy_v2(ctx);
    }
}
