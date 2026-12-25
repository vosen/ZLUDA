// Generated automatically by zluda_bindgen
// DO NOT EDIT MANUALLY
#![allow(warnings)]
extern "system" {
    #[must_use]
    fn cusolverGetProperty(
        type_: cuda_types::cusolver::libraryPropertyType,
        value: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverGetVersion(
        version: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCreate(
        handle: *mut cuda_types::cusolver::cusolverDnHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDestroy(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSetStream(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        streamId: cuda_types::cusolver::cudaStream_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnGetStream(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        streamId: *mut cuda_types::cusolver::cudaStream_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSetDeterministicMode(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        mode: cuda_types::cusolver::cusolverDeterministicMode_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnGetDeterministicMode(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        mode: *mut cuda_types::cusolver::cusolverDeterministicMode_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSetMathMode(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        mode: cuda_types::cusolver::cusolverMathMode_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnGetMathMode(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        mode: *mut cuda_types::cusolver::cusolverMathMode_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSetEmulationStrategy(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        strategy: cuda_types::cusolver::cudaEmulationStrategy_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnGetEmulationStrategy(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        strategy: *mut cuda_types::cusolver::cudaEmulationStrategy_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsCreate(
        params_ptr: *mut cuda_types::cusolver::cusolverDnIRSParams_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsDestroy(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsSetRefinementSolver(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        refinement_solver: cuda_types::cusolver::cusolverIRSRefinement_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsSetSolverMainPrecision(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        solver_main_precision: cuda_types::cusolver::cusolverPrecType_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsSetSolverLowestPrecision(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        solver_lowest_precision: cuda_types::cusolver::cusolverPrecType_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsSetSolverPrecisions(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        solver_main_precision: cuda_types::cusolver::cusolverPrecType_t,
        solver_lowest_precision: cuda_types::cusolver::cusolverPrecType_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsSetTol(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        val: f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsSetTolInner(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        val: f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsSetMaxIters(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        maxiters: cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsSetMaxItersInner(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        maxiters_inner: cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsGetMaxIters(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        maxiters: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsEnableFallback(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSParamsDisableFallback(
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSInfosDestroy(
        infos: cuda_types::cusolver::cusolverDnIRSInfos_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSInfosCreate(
        infos_ptr: *mut cuda_types::cusolver::cusolverDnIRSInfos_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSInfosGetNiters(
        infos: cuda_types::cusolver::cusolverDnIRSInfos_t,
        niters: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSInfosGetOuterNiters(
        infos: cuda_types::cusolver::cusolverDnIRSInfos_t,
        outer_niters: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSInfosRequestResidual(
        infos: cuda_types::cusolver::cusolverDnIRSInfos_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSInfosGetResidualHistory(
        infos: cuda_types::cusolver::cusolverDnIRSInfos_t,
        residual_history: *mut *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSInfosGetMaxIters(
        infos: cuda_types::cusolver::cusolverDnIRSInfos_t,
        maxiters: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZZgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZCgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZKgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZEgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZYgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCCgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCEgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCKgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCYgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDDgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDSgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDHgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDBgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDXgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSSgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSHgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSBgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSXgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZZgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZCgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZKgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZEgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZYgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCCgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCKgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCEgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCYgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDDgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDSgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDHgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDBgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDXgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSSgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSHgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSBgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSXgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dipiv: *mut cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZZgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZCgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZKgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZEgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZYgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCCgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCKgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCEgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCYgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDDgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDSgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDHgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDBgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDXgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSSgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSHgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSBgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSXgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        iter: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZZgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZCgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZKgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZEgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZYgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuDoubleComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuDoubleComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuDoubleComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCCgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCKgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCEgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCYgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut cuda_types::cusolver::cuComplex,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut cuda_types::cusolver::cuComplex,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut cuda_types::cusolver::cuComplex,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDDgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDSgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDHgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDBgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDXgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f64,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f64,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f64,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSSgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSHgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSBgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSXgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut f32,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut f32,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut f32,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSXgesv(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        gesv_irs_params: cuda_types::cusolver::cusolverDnIRSParams_t,
        gesv_irs_infos: cuda_types::cusolver::cusolverDnIRSInfos_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut ::core::ffi::c_void,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut ::core::ffi::c_void,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut ::core::ffi::c_void,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        niters: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSXgesv_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSXgels(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        gels_irs_params: cuda_types::cusolver::cusolverDnIRSParams_t,
        gels_irs_infos: cuda_types::cusolver::cusolverDnIRSInfos_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        dA: *mut ::core::ffi::c_void,
        ldda: cuda_types::cusolver::cusolver_int_t,
        dB: *mut ::core::ffi::c_void,
        lddb: cuda_types::cusolver::cusolver_int_t,
        dX: *mut ::core::ffi::c_void,
        lddx: cuda_types::cusolver::cusolver_int_t,
        dWorkspace: *mut ::core::ffi::c_void,
        lwork_bytes: usize,
        niters: *mut cuda_types::cusolver::cusolver_int_t,
        d_info: *mut cuda_types::cusolver::cusolver_int_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnIRSXgels_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnIRSParams_t,
        m: cuda_types::cusolver::cusolver_int_t,
        n: cuda_types::cusolver::cusolver_int_t,
        nrhs: cuda_types::cusolver::cusolver_int_t,
        lwork_bytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSpotrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDpotrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCpotrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZpotrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSpotrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        Workspace: *mut f32,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDpotrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        Workspace: *mut f64,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCpotrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        Workspace: *mut cuda_types::cusolver::cuComplex,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZpotrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        Workspace: *mut cuda_types::cusolver::cuDoubleComplex,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSpotrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        B: *mut f32,
        ldb: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDpotrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        B: *mut f64,
        ldb: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCpotrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuComplex,
        ldb: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZpotrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuDoubleComplex,
        ldb: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSpotrfBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        Aarray: *mut *mut f32,
        lda: ::core::ffi::c_int,
        infoArray: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDpotrfBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        Aarray: *mut *mut f64,
        lda: ::core::ffi::c_int,
        infoArray: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCpotrfBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        Aarray: *mut *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        infoArray: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZpotrfBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        Aarray: *mut *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        infoArray: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSpotrsBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *mut *mut f32,
        lda: ::core::ffi::c_int,
        B: *mut *mut f32,
        ldb: ::core::ffi::c_int,
        d_info: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDpotrsBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *mut *mut f64,
        lda: ::core::ffi::c_int,
        B: *mut *mut f64,
        ldb: ::core::ffi::c_int,
        d_info: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCpotrsBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *mut *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        B: *mut *mut cuda_types::cusolver::cuComplex,
        ldb: ::core::ffi::c_int,
        d_info: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZpotrsBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *mut *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        B: *mut *mut cuda_types::cusolver::cuDoubleComplex,
        ldb: ::core::ffi::c_int,
        d_info: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSpotri_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDpotri_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCpotri_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZpotri_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSpotri(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDpotri(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCpotri(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZpotri(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXtrtri_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        diag: cuda_types::cusolver::cublasDiagType_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXtrtri(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        diag: cuda_types::cusolver::cublasDiagType_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSlauum_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDlauum_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnClauum_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZlauum_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSlauum(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDlauum(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnClauum(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZlauum(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgetrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgetrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgetrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgetrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgetrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        Workspace: *mut f32,
        devIpiv: *mut ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgetrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        Workspace: *mut f64,
        devIpiv: *mut ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgetrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        Workspace: *mut cuda_types::cusolver::cuComplex,
        devIpiv: *mut ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgetrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        Workspace: *mut cuda_types::cusolver::cuDoubleComplex,
        devIpiv: *mut ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSlaswp(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        k1: ::core::ffi::c_int,
        k2: ::core::ffi::c_int,
        devIpiv: *const ::core::ffi::c_int,
        incx: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDlaswp(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        k1: ::core::ffi::c_int,
        k2: ::core::ffi::c_int,
        devIpiv: *const ::core::ffi::c_int,
        incx: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnClaswp(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        k1: ::core::ffi::c_int,
        k2: ::core::ffi::c_int,
        devIpiv: *const ::core::ffi::c_int,
        incx: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZlaswp(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        k1: ::core::ffi::c_int,
        k2: ::core::ffi::c_int,
        devIpiv: *const ::core::ffi::c_int,
        incx: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgetrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        devIpiv: *const ::core::ffi::c_int,
        B: *mut f32,
        ldb: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgetrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        devIpiv: *const ::core::ffi::c_int,
        B: *mut f64,
        ldb: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgetrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        devIpiv: *const ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuComplex,
        ldb: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgetrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        n: ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        devIpiv: *const ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuDoubleComplex,
        ldb: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgeqrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgeqrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgeqrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgeqrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgeqrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        TAU: *mut f32,
        Workspace: *mut f32,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgeqrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        TAU: *mut f64,
        Workspace: *mut f64,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgeqrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        TAU: *mut cuda_types::cusolver::cuComplex,
        Workspace: *mut cuda_types::cusolver::cuComplex,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgeqrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        TAU: *mut cuda_types::cusolver::cuDoubleComplex,
        Workspace: *mut cuda_types::cusolver::cuDoubleComplex,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSorgqr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        tau: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDorgqr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        tau: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCungqr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuComplex,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZungqr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSorgqr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        tau: *const f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDorgqr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        tau: *const f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCungqr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuComplex,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZungqr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSormqr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        tau: *const f32,
        C: *const f32,
        ldc: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDormqr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        tau: *const f64,
        C: *const f64,
        ldc: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCunmqr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuComplex,
        C: *const cuda_types::cusolver::cuComplex,
        ldc: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZunmqr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        C: *const cuda_types::cusolver::cuDoubleComplex,
        ldc: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSormqr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        tau: *const f32,
        C: *mut f32,
        ldc: ::core::ffi::c_int,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDormqr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        tau: *const f64,
        C: *mut f64,
        ldc: ::core::ffi::c_int,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCunmqr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuComplex,
        C: *mut cuda_types::cusolver::cuComplex,
        ldc: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZunmqr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        C: *mut cuda_types::cusolver::cuDoubleComplex,
        ldc: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsytrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsytrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCsytrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZsytrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsytrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        ipiv: *mut ::core::ffi::c_int,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsytrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        ipiv: *mut ::core::ffi::c_int,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCsytrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        ipiv: *mut ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZsytrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        ipiv: *mut ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsytrs_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        nrhs: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        ipiv: *const i64,
        dataTypeB: cuda_types::cusolver::cudaDataType,
        B: *mut ::core::ffi::c_void,
        ldb: i64,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsytrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        nrhs: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        ipiv: *const i64,
        dataTypeB: cuda_types::cusolver::cudaDataType,
        B: *mut ::core::ffi::c_void,
        ldb: i64,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsytri_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        ipiv: *const ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsytri_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        ipiv: *const ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCsytri_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        ipiv: *const ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZsytri_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        ipiv: *const ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsytri(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        ipiv: *const ::core::ffi::c_int,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsytri(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        ipiv: *const ::core::ffi::c_int,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCsytri(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        ipiv: *const ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZsytri(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        ipiv: *const ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgebrd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgebrd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgebrd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgebrd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        Lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgebrd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        D: *mut f32,
        E: *mut f32,
        TAUQ: *mut f32,
        TAUP: *mut f32,
        Work: *mut f32,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgebrd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        D: *mut f64,
        E: *mut f64,
        TAUQ: *mut f64,
        TAUP: *mut f64,
        Work: *mut f64,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgebrd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        D: *mut f32,
        E: *mut f32,
        TAUQ: *mut cuda_types::cusolver::cuComplex,
        TAUP: *mut cuda_types::cusolver::cuComplex,
        Work: *mut cuda_types::cusolver::cuComplex,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgebrd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        D: *mut f64,
        E: *mut f64,
        TAUQ: *mut cuda_types::cusolver::cuDoubleComplex,
        TAUP: *mut cuda_types::cusolver::cuDoubleComplex,
        Work: *mut cuda_types::cusolver::cuDoubleComplex,
        Lwork: ::core::ffi::c_int,
        devInfo: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSorgbr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        tau: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDorgbr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        tau: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCungbr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuComplex,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZungbr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSorgbr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        tau: *const f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDorgbr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        tau: *const f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCungbr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuComplex,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZungbr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        k: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsytrd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        d: *const f32,
        e: *const f32,
        tau: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsytrd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        d: *const f64,
        e: *const f64,
        tau: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnChetrd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        d: *const f32,
        e: *const f32,
        tau: *const cuda_types::cusolver::cuComplex,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZhetrd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        d: *const f64,
        e: *const f64,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsytrd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        d: *mut f32,
        e: *mut f32,
        tau: *mut f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsytrd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        d: *mut f64,
        e: *mut f64,
        tau: *mut f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnChetrd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        d: *mut f32,
        e: *mut f32,
        tau: *mut cuda_types::cusolver::cuComplex,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZhetrd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        d: *mut f64,
        e: *mut f64,
        tau: *mut cuda_types::cusolver::cuDoubleComplex,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSorgtr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        tau: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDorgtr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        tau: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCungtr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuComplex,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZungtr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSorgtr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        tau: *const f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDorgtr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        tau: *const f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCungtr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuComplex,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZungtr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSormtr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        tau: *const f32,
        C: *const f32,
        ldc: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDormtr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        tau: *const f64,
        C: *const f64,
        ldc: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCunmtr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuComplex,
        C: *const cuda_types::cusolver::cuComplex,
        ldc: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZunmtr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *const cuda_types::cusolver::cuDoubleComplex,
        C: *const cuda_types::cusolver::cuDoubleComplex,
        ldc: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSormtr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        tau: *mut f32,
        C: *mut f32,
        ldc: ::core::ffi::c_int,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDormtr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        tau: *mut f64,
        C: *mut f64,
        ldc: ::core::ffi::c_int,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCunmtr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        tau: *mut cuda_types::cusolver::cuComplex,
        C: *mut cuda_types::cusolver::cuComplex,
        ldc: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZunmtr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        side: cuda_types::cusolver::cublasSideMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        tau: *mut cuda_types::cusolver::cuDoubleComplex,
        C: *mut cuda_types::cusolver::cuDoubleComplex,
        ldc: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgesvd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgesvd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgesvd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgesvd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgesvd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobu: ::core::ffi::c_schar,
        jobvt: ::core::ffi::c_schar,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        S: *mut f32,
        U: *mut f32,
        ldu: ::core::ffi::c_int,
        VT: *mut f32,
        ldvt: ::core::ffi::c_int,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        rwork: *mut f32,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgesvd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobu: ::core::ffi::c_schar,
        jobvt: ::core::ffi::c_schar,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        S: *mut f64,
        U: *mut f64,
        ldu: ::core::ffi::c_int,
        VT: *mut f64,
        ldvt: ::core::ffi::c_int,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        rwork: *mut f64,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgesvd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobu: ::core::ffi::c_schar,
        jobvt: ::core::ffi::c_schar,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        S: *mut f32,
        U: *mut cuda_types::cusolver::cuComplex,
        ldu: ::core::ffi::c_int,
        VT: *mut cuda_types::cusolver::cuComplex,
        ldvt: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        rwork: *mut f32,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgesvd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobu: ::core::ffi::c_schar,
        jobvt: ::core::ffi::c_schar,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        S: *mut f64,
        U: *mut cuda_types::cusolver::cuDoubleComplex,
        ldu: ::core::ffi::c_int,
        VT: *mut cuda_types::cusolver::cuDoubleComplex,
        ldvt: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        rwork: *mut f64,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsyevd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsyevd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCheevd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZheevd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsyevd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsyevd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCheevd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZheevd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsyevdx_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        vl: f32,
        vu: f32,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsyevdx_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        vl: f64,
        vu: f64,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCheevdx_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        vl: f32,
        vu: f32,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZheevdx_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        vl: f64,
        vu: f64,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsyevdx(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        vl: f32,
        vu: f32,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *mut f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsyevdx(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        vl: f64,
        vu: f64,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *mut f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCheevdx(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        vl: f32,
        vu: f32,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *mut f32,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZheevdx(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        vl: f64,
        vu: f64,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *mut f64,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsygvdx_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        B: *const f32,
        ldb: ::core::ffi::c_int,
        vl: f32,
        vu: f32,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsygvdx_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        B: *const f64,
        ldb: ::core::ffi::c_int,
        vl: f64,
        vu: f64,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnChegvdx_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        B: *const cuda_types::cusolver::cuComplex,
        ldb: ::core::ffi::c_int,
        vl: f32,
        vu: f32,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZhegvdx_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        B: *const cuda_types::cusolver::cuDoubleComplex,
        ldb: ::core::ffi::c_int,
        vl: f64,
        vu: f64,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsygvdx(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        B: *mut f32,
        ldb: ::core::ffi::c_int,
        vl: f32,
        vu: f32,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *mut f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsygvdx(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        B: *mut f64,
        ldb: ::core::ffi::c_int,
        vl: f64,
        vu: f64,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *mut f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnChegvdx(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuComplex,
        ldb: ::core::ffi::c_int,
        vl: f32,
        vu: f32,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *mut f32,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZhegvdx(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuDoubleComplex,
        ldb: ::core::ffi::c_int,
        vl: f64,
        vu: f64,
        il: ::core::ffi::c_int,
        iu: ::core::ffi::c_int,
        meig: *mut ::core::ffi::c_int,
        W: *mut f64,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsygvd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        B: *const f32,
        ldb: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsygvd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        B: *const f64,
        ldb: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnChegvd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        B: *const cuda_types::cusolver::cuComplex,
        ldb: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZhegvd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        B: *const cuda_types::cusolver::cuDoubleComplex,
        ldb: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsygvd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        B: *mut f32,
        ldb: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsygvd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        B: *mut f64,
        ldb: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnChegvd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuComplex,
        ldb: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZhegvd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuDoubleComplex,
        ldb: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCreateSyevjInfo(
        info: *mut cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDestroySyevjInfo(
        info: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevjSetTolerance(
        info: cuda_types::cusolver::syevjInfo_t,
        tolerance: f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevjSetMaxSweeps(
        info: cuda_types::cusolver::syevjInfo_t,
        max_sweeps: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevjSetSortEig(
        info: cuda_types::cusolver::syevjInfo_t,
        sort_eig: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevjGetResidual(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        info: cuda_types::cusolver::syevjInfo_t,
        residual: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevjGetSweeps(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        info: cuda_types::cusolver::syevjInfo_t,
        executed_sweeps: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsyevjBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsyevjBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCheevjBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZheevjBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsyevjBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsyevjBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCheevjBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZheevjBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsyevj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsyevj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCheevj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZheevj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsyevj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsyevj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCheevj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZheevj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsygvj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        B: *const f32,
        ldb: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsygvj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        B: *const f64,
        ldb: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnChegvj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        B: *const cuda_types::cusolver::cuComplex,
        ldb: ::core::ffi::c_int,
        W: *const f32,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZhegvj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        B: *const cuda_types::cusolver::cuDoubleComplex,
        ldb: ::core::ffi::c_int,
        W: *const f64,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSsygvj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        B: *mut f32,
        ldb: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDsygvj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        B: *mut f64,
        ldb: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnChegvj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuComplex,
        ldb: ::core::ffi::c_int,
        W: *mut f32,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZhegvj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        itype: cuda_types::cusolver::cusolverEigType_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        B: *mut cuda_types::cusolver::cuDoubleComplex,
        ldb: ::core::ffi::c_int,
        W: *mut f64,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::syevjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCreateGesvdjInfo(
        info: *mut cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDestroyGesvdjInfo(
        info: cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvdjSetTolerance(
        info: cuda_types::cusolver::gesvdjInfo_t,
        tolerance: f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvdjSetMaxSweeps(
        info: cuda_types::cusolver::gesvdjInfo_t,
        max_sweeps: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvdjSetSortEig(
        info: cuda_types::cusolver::gesvdjInfo_t,
        sort_svd: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvdjGetResidual(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        info: cuda_types::cusolver::gesvdjInfo_t,
        residual: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvdjGetSweeps(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        info: cuda_types::cusolver::gesvdjInfo_t,
        executed_sweeps: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgesvdjBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        S: *const f32,
        U: *const f32,
        ldu: ::core::ffi::c_int,
        V: *const f32,
        ldv: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgesvdjBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        S: *const f64,
        U: *const f64,
        ldu: ::core::ffi::c_int,
        V: *const f64,
        ldv: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgesvdjBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        S: *const f32,
        U: *const cuda_types::cusolver::cuComplex,
        ldu: ::core::ffi::c_int,
        V: *const cuda_types::cusolver::cuComplex,
        ldv: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgesvdjBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        S: *const f64,
        U: *const cuda_types::cusolver::cuDoubleComplex,
        ldu: ::core::ffi::c_int,
        V: *const cuda_types::cusolver::cuDoubleComplex,
        ldv: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgesvdjBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        S: *mut f32,
        U: *mut f32,
        ldu: ::core::ffi::c_int,
        V: *mut f32,
        ldv: ::core::ffi::c_int,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgesvdjBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        S: *mut f64,
        U: *mut f64,
        ldu: ::core::ffi::c_int,
        V: *mut f64,
        ldv: ::core::ffi::c_int,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgesvdjBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        S: *mut f32,
        U: *mut cuda_types::cusolver::cuComplex,
        ldu: ::core::ffi::c_int,
        V: *mut cuda_types::cusolver::cuComplex,
        ldv: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgesvdjBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        S: *mut f64,
        U: *mut cuda_types::cusolver::cuDoubleComplex,
        ldu: ::core::ffi::c_int,
        V: *mut cuda_types::cusolver::cuDoubleComplex,
        ldv: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgesvdj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const f32,
        lda: ::core::ffi::c_int,
        S: *const f32,
        U: *const f32,
        ldu: ::core::ffi::c_int,
        V: *const f32,
        ldv: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgesvdj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const f64,
        lda: ::core::ffi::c_int,
        S: *const f64,
        U: *const f64,
        ldu: ::core::ffi::c_int,
        V: *const f64,
        ldv: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgesvdj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        S: *const f32,
        U: *const cuda_types::cusolver::cuComplex,
        ldu: ::core::ffi::c_int,
        V: *const cuda_types::cusolver::cuComplex,
        ldv: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgesvdj_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        S: *const f64,
        U: *const cuda_types::cusolver::cuDoubleComplex,
        ldu: ::core::ffi::c_int,
        V: *const cuda_types::cusolver::cuDoubleComplex,
        ldv: ::core::ffi::c_int,
        lwork: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgesvdj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f32,
        lda: ::core::ffi::c_int,
        S: *mut f32,
        U: *mut f32,
        ldu: ::core::ffi::c_int,
        V: *mut f32,
        ldv: ::core::ffi::c_int,
        work: *mut f32,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgesvdj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut f64,
        lda: ::core::ffi::c_int,
        S: *mut f64,
        U: *mut f64,
        ldu: ::core::ffi::c_int,
        V: *mut f64,
        ldv: ::core::ffi::c_int,
        work: *mut f64,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgesvdj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        S: *mut f32,
        U: *mut cuda_types::cusolver::cuComplex,
        ldu: ::core::ffi::c_int,
        V: *mut cuda_types::cusolver::cuComplex,
        ldv: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgesvdj(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        A: *mut cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        S: *mut f64,
        U: *mut cuda_types::cusolver::cuDoubleComplex,
        ldu: ::core::ffi::c_int,
        V: *mut cuda_types::cusolver::cuDoubleComplex,
        ldv: ::core::ffi::c_int,
        work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        info: *mut ::core::ffi::c_int,
        params: cuda_types::cusolver::gesvdjInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgesvdaStridedBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        rank: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        d_A: *const f32,
        lda: ::core::ffi::c_int,
        strideA: ::core::ffi::c_longlong,
        d_S: *const f32,
        strideS: ::core::ffi::c_longlong,
        d_U: *const f32,
        ldu: ::core::ffi::c_int,
        strideU: ::core::ffi::c_longlong,
        d_V: *const f32,
        ldv: ::core::ffi::c_int,
        strideV: ::core::ffi::c_longlong,
        lwork: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgesvdaStridedBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        rank: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        d_A: *const f64,
        lda: ::core::ffi::c_int,
        strideA: ::core::ffi::c_longlong,
        d_S: *const f64,
        strideS: ::core::ffi::c_longlong,
        d_U: *const f64,
        ldu: ::core::ffi::c_int,
        strideU: ::core::ffi::c_longlong,
        d_V: *const f64,
        ldv: ::core::ffi::c_int,
        strideV: ::core::ffi::c_longlong,
        lwork: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgesvdaStridedBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        rank: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        d_A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        strideA: ::core::ffi::c_longlong,
        d_S: *const f32,
        strideS: ::core::ffi::c_longlong,
        d_U: *const cuda_types::cusolver::cuComplex,
        ldu: ::core::ffi::c_int,
        strideU: ::core::ffi::c_longlong,
        d_V: *const cuda_types::cusolver::cuComplex,
        ldv: ::core::ffi::c_int,
        strideV: ::core::ffi::c_longlong,
        lwork: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgesvdaStridedBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        rank: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        d_A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        strideA: ::core::ffi::c_longlong,
        d_S: *const f64,
        strideS: ::core::ffi::c_longlong,
        d_U: *const cuda_types::cusolver::cuDoubleComplex,
        ldu: ::core::ffi::c_int,
        strideU: ::core::ffi::c_longlong,
        d_V: *const cuda_types::cusolver::cuDoubleComplex,
        ldv: ::core::ffi::c_int,
        strideV: ::core::ffi::c_longlong,
        lwork: *mut ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSgesvdaStridedBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        rank: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        d_A: *const f32,
        lda: ::core::ffi::c_int,
        strideA: ::core::ffi::c_longlong,
        d_S: *mut f32,
        strideS: ::core::ffi::c_longlong,
        d_U: *mut f32,
        ldu: ::core::ffi::c_int,
        strideU: ::core::ffi::c_longlong,
        d_V: *mut f32,
        ldv: ::core::ffi::c_int,
        strideV: ::core::ffi::c_longlong,
        d_work: *mut f32,
        lwork: ::core::ffi::c_int,
        d_info: *mut ::core::ffi::c_int,
        h_R_nrmF: *mut f64,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDgesvdaStridedBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        rank: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        d_A: *const f64,
        lda: ::core::ffi::c_int,
        strideA: ::core::ffi::c_longlong,
        d_S: *mut f64,
        strideS: ::core::ffi::c_longlong,
        d_U: *mut f64,
        ldu: ::core::ffi::c_int,
        strideU: ::core::ffi::c_longlong,
        d_V: *mut f64,
        ldv: ::core::ffi::c_int,
        strideV: ::core::ffi::c_longlong,
        d_work: *mut f64,
        lwork: ::core::ffi::c_int,
        d_info: *mut ::core::ffi::c_int,
        h_R_nrmF: *mut f64,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCgesvdaStridedBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        rank: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        d_A: *const cuda_types::cusolver::cuComplex,
        lda: ::core::ffi::c_int,
        strideA: ::core::ffi::c_longlong,
        d_S: *mut f32,
        strideS: ::core::ffi::c_longlong,
        d_U: *mut cuda_types::cusolver::cuComplex,
        ldu: ::core::ffi::c_int,
        strideU: ::core::ffi::c_longlong,
        d_V: *mut cuda_types::cusolver::cuComplex,
        ldv: ::core::ffi::c_int,
        strideV: ::core::ffi::c_longlong,
        d_work: *mut cuda_types::cusolver::cuComplex,
        lwork: ::core::ffi::c_int,
        d_info: *mut ::core::ffi::c_int,
        h_R_nrmF: *mut f64,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnZgesvdaStridedBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        rank: ::core::ffi::c_int,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        d_A: *const cuda_types::cusolver::cuDoubleComplex,
        lda: ::core::ffi::c_int,
        strideA: ::core::ffi::c_longlong,
        d_S: *mut f64,
        strideS: ::core::ffi::c_longlong,
        d_U: *mut cuda_types::cusolver::cuDoubleComplex,
        ldu: ::core::ffi::c_int,
        strideU: ::core::ffi::c_longlong,
        d_V: *mut cuda_types::cusolver::cuDoubleComplex,
        ldv: ::core::ffi::c_int,
        strideV: ::core::ffi::c_longlong,
        d_work: *mut cuda_types::cusolver::cuDoubleComplex,
        lwork: ::core::ffi::c_int,
        d_info: *mut ::core::ffi::c_int,
        h_R_nrmF: *mut f64,
        batchSize: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnCreateParams(
        params: *mut cuda_types::cusolver::cusolverDnParams_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnDestroyParams(
        params: cuda_types::cusolver::cusolverDnParams_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnSetAdvOptions(
        params: cuda_types::cusolver::cusolverDnParams_t,
        function: cuda_types::cusolver::cusolverDnFunction_t,
        algo: cuda_types::cusolver::cusolverAlgMode_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXpotrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXpotrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXpotrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        nrhs: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        dataTypeB: cuda_types::cusolver::cudaDataType,
        B: *mut ::core::ffi::c_void,
        ldb: i64,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgeqrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        m: i64,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        dataTypeTau: cuda_types::cusolver::cudaDataType,
        tau: *const ::core::ffi::c_void,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgeqrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        m: i64,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        dataTypeTau: cuda_types::cusolver::cudaDataType,
        tau: *mut ::core::ffi::c_void,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgetrf_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        m: i64,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgetrf(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        m: i64,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        ipiv: *mut i64,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgetrs(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        trans: cuda_types::cusolver::cublasOperation_t,
        n: i64,
        nrhs: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        ipiv: *const i64,
        dataTypeB: cuda_types::cusolver::cudaDataType,
        B: *mut ::core::ffi::c_void,
        ldb: i64,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        dataTypeW: cuda_types::cusolver::cudaDataType,
        W: *const ::core::ffi::c_void,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        dataTypeW: cuda_types::cusolver::cudaDataType,
        W: *mut ::core::ffi::c_void,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevBatched_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        dataTypeW: cuda_types::cusolver::cudaDataType,
        W: *const ::core::ffi::c_void,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
        batchSize: i64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevBatched(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        dataTypeW: cuda_types::cusolver::cudaDataType,
        W: *mut ::core::ffi::c_void,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        info: *mut ::core::ffi::c_int,
        batchSize: i64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevdx_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        vl: *mut ::core::ffi::c_void,
        vu: *mut ::core::ffi::c_void,
        il: i64,
        iu: i64,
        h_meig: *mut i64,
        dataTypeW: cuda_types::cusolver::cudaDataType,
        W: *const ::core::ffi::c_void,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXsyevdx(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        range: cuda_types::cusolver::cusolverEigRange_t,
        uplo: cuda_types::cusolver::cublasFillMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        vl: *mut ::core::ffi::c_void,
        vu: *mut ::core::ffi::c_void,
        il: i64,
        iu: i64,
        meig64: *mut i64,
        dataTypeW: cuda_types::cusolver::cudaDataType,
        W: *mut ::core::ffi::c_void,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgeev_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobvl: cuda_types::cusolver::cusolverEigMode_t,
        jobvr: cuda_types::cusolver::cusolverEigMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        dataTypeW: cuda_types::cusolver::cudaDataType,
        W: *const ::core::ffi::c_void,
        dataTypeVL: cuda_types::cusolver::cudaDataType,
        VL: *const ::core::ffi::c_void,
        ldvl: i64,
        dataTypeVR: cuda_types::cusolver::cudaDataType,
        VR: *const ::core::ffi::c_void,
        ldvr: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgeev(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobvl: cuda_types::cusolver::cusolverEigMode_t,
        jobvr: cuda_types::cusolver::cusolverEigMode_t,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        dataTypeW: cuda_types::cusolver::cudaDataType,
        W: *mut ::core::ffi::c_void,
        dataTypeVL: cuda_types::cusolver::cudaDataType,
        VL: *mut ::core::ffi::c_void,
        ldvl: i64,
        dataTypeVR: cuda_types::cusolver::cudaDataType,
        VR: *mut ::core::ffi::c_void,
        ldvr: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvd_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobu: ::core::ffi::c_schar,
        jobvt: ::core::ffi::c_schar,
        m: i64,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        dataTypeS: cuda_types::cusolver::cudaDataType,
        S: *const ::core::ffi::c_void,
        dataTypeU: cuda_types::cusolver::cudaDataType,
        U: *const ::core::ffi::c_void,
        ldu: i64,
        dataTypeVT: cuda_types::cusolver::cudaDataType,
        VT: *const ::core::ffi::c_void,
        ldvt: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvd(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobu: ::core::ffi::c_schar,
        jobvt: ::core::ffi::c_schar,
        m: i64,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        dataTypeS: cuda_types::cusolver::cudaDataType,
        S: *mut ::core::ffi::c_void,
        dataTypeU: cuda_types::cusolver::cudaDataType,
        U: *mut ::core::ffi::c_void,
        ldu: i64,
        dataTypeVT: cuda_types::cusolver::cudaDataType,
        VT: *mut ::core::ffi::c_void,
        ldvt: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvdp_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: i64,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        dataTypeS: cuda_types::cusolver::cudaDataType,
        S: *const ::core::ffi::c_void,
        dataTypeU: cuda_types::cusolver::cudaDataType,
        U: *const ::core::ffi::c_void,
        ldu: i64,
        dataTypeV: cuda_types::cusolver::cudaDataType,
        V: *const ::core::ffi::c_void,
        ldv: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvdp(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobz: cuda_types::cusolver::cusolverEigMode_t,
        econ: ::core::ffi::c_int,
        m: i64,
        n: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        dataTypeS: cuda_types::cusolver::cudaDataType,
        S: *mut ::core::ffi::c_void,
        dataTypeU: cuda_types::cusolver::cudaDataType,
        U: *mut ::core::ffi::c_void,
        ldu: i64,
        dataTypeV: cuda_types::cusolver::cudaDataType,
        V: *mut ::core::ffi::c_void,
        ldv: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        d_info: *mut ::core::ffi::c_int,
        h_err_sigma: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvdr_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobu: ::core::ffi::c_schar,
        jobv: ::core::ffi::c_schar,
        m: i64,
        n: i64,
        k: i64,
        p: i64,
        niters: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *const ::core::ffi::c_void,
        lda: i64,
        dataTypeSrand: cuda_types::cusolver::cudaDataType,
        Srand: *const ::core::ffi::c_void,
        dataTypeUrand: cuda_types::cusolver::cudaDataType,
        Urand: *const ::core::ffi::c_void,
        ldUrand: i64,
        dataTypeVrand: cuda_types::cusolver::cudaDataType,
        Vrand: *const ::core::ffi::c_void,
        ldVrand: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXgesvdr(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        jobu: ::core::ffi::c_schar,
        jobv: ::core::ffi::c_schar,
        m: i64,
        n: i64,
        k: i64,
        p: i64,
        niters: i64,
        dataTypeA: cuda_types::cusolver::cudaDataType,
        A: *mut ::core::ffi::c_void,
        lda: i64,
        dataTypeSrand: cuda_types::cusolver::cudaDataType,
        Srand: *mut ::core::ffi::c_void,
        dataTypeUrand: cuda_types::cusolver::cudaDataType,
        Urand: *mut ::core::ffi::c_void,
        ldUrand: i64,
        dataTypeVrand: cuda_types::cusolver::cudaDataType,
        Vrand: *mut ::core::ffi::c_void,
        ldVrand: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
        d_info: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXlarft_bufferSize(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        direct: cuda_types::cusolver::cusolverDirectMode_t,
        storev: cuda_types::cusolver::cusolverStorevMode_t,
        n: i64,
        k: i64,
        dataTypeV: cuda_types::cusolver::cudaDataType,
        V: *const ::core::ffi::c_void,
        ldv: i64,
        dataTypeTau: cuda_types::cusolver::cudaDataType,
        tau: *const ::core::ffi::c_void,
        dataTypeT: cuda_types::cusolver::cudaDataType,
        T: *mut ::core::ffi::c_void,
        ldt: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        workspaceInBytesOnDevice: *mut usize,
        workspaceInBytesOnHost: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnXlarft(
        handle: cuda_types::cusolver::cusolverDnHandle_t,
        params: cuda_types::cusolver::cusolverDnParams_t,
        direct: cuda_types::cusolver::cusolverDirectMode_t,
        storev: cuda_types::cusolver::cusolverStorevMode_t,
        n: i64,
        k: i64,
        dataTypeV: cuda_types::cusolver::cudaDataType,
        V: *const ::core::ffi::c_void,
        ldv: i64,
        dataTypeTau: cuda_types::cusolver::cudaDataType,
        tau: *const ::core::ffi::c_void,
        dataTypeT: cuda_types::cusolver::cudaDataType,
        T: *mut ::core::ffi::c_void,
        ldt: i64,
        computeType: cuda_types::cusolver::cudaDataType,
        bufferOnDevice: *mut ::core::ffi::c_void,
        workspaceInBytesOnDevice: usize,
        bufferOnHost: *mut ::core::ffi::c_void,
        workspaceInBytesOnHost: usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnLoggerSetCallback(
        callback: cuda_types::cusolver::cusolverDnLoggerCallback_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnLoggerSetFile(
        file: *mut cuda_types::FILE,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnLoggerOpenFile(
        logFile: *const ::core::ffi::c_char,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnLoggerSetLevel(
        level: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnLoggerSetMask(
        mask: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverDnLoggerForceDisable() -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfCreate(
        handle: *mut cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfDestroy(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfGetMatrixFormat(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        format: *mut cuda_types::cusolver::cusolverRfMatrixFormat_t,
        diag: *mut cuda_types::cusolver::cusolverRfUnitDiagonal_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfSetMatrixFormat(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        format: cuda_types::cusolver::cusolverRfMatrixFormat_t,
        diag: cuda_types::cusolver::cusolverRfUnitDiagonal_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfSetNumericProperties(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        zero: f64,
        boost: f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfGetNumericProperties(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        zero: *mut f64,
        boost: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfGetNumericBoostReport(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        report: *mut cuda_types::cusolver::cusolverRfNumericBoostReport_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfSetAlgs(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        factAlg: cuda_types::cusolver::cusolverRfFactorization_t,
        solveAlg: cuda_types::cusolver::cusolverRfTriangularSolve_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfGetAlgs(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        factAlg: *mut cuda_types::cusolver::cusolverRfFactorization_t,
        solveAlg: *mut cuda_types::cusolver::cusolverRfTriangularSolve_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfGetResetValuesFastMode(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        fastMode: *mut cuda_types::cusolver::cusolverRfResetValuesFastMode_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfSetResetValuesFastMode(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        fastMode: cuda_types::cusolver::cusolverRfResetValuesFastMode_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    /// Non-Batched Routines
    fn cusolverRfSetupHost(
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        h_csrRowPtrA: *mut ::core::ffi::c_int,
        h_csrColIndA: *mut ::core::ffi::c_int,
        h_csrValA: *mut f64,
        nnzL: ::core::ffi::c_int,
        h_csrRowPtrL: *mut ::core::ffi::c_int,
        h_csrColIndL: *mut ::core::ffi::c_int,
        h_csrValL: *mut f64,
        nnzU: ::core::ffi::c_int,
        h_csrRowPtrU: *mut ::core::ffi::c_int,
        h_csrColIndU: *mut ::core::ffi::c_int,
        h_csrValU: *mut f64,
        h_P: *mut ::core::ffi::c_int,
        h_Q: *mut ::core::ffi::c_int,
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfSetupDevice(
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        csrRowPtrA: *mut ::core::ffi::c_int,
        csrColIndA: *mut ::core::ffi::c_int,
        csrValA: *mut f64,
        nnzL: ::core::ffi::c_int,
        csrRowPtrL: *mut ::core::ffi::c_int,
        csrColIndL: *mut ::core::ffi::c_int,
        csrValL: *mut f64,
        nnzU: ::core::ffi::c_int,
        csrRowPtrU: *mut ::core::ffi::c_int,
        csrColIndU: *mut ::core::ffi::c_int,
        csrValU: *mut f64,
        P: *mut ::core::ffi::c_int,
        Q: *mut ::core::ffi::c_int,
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfResetValues(
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        csrRowPtrA: *mut ::core::ffi::c_int,
        csrColIndA: *mut ::core::ffi::c_int,
        csrValA: *mut f64,
        P: *mut ::core::ffi::c_int,
        Q: *mut ::core::ffi::c_int,
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfAnalyze(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfRefactor(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfAccessBundledFactorsDevice(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        nnzM: *mut ::core::ffi::c_int,
        Mp: *mut *mut ::core::ffi::c_int,
        Mi: *mut *mut ::core::ffi::c_int,
        Mx: *mut *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfExtractBundledFactorsHost(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        h_nnzM: *mut ::core::ffi::c_int,
        h_Mp: *mut *mut ::core::ffi::c_int,
        h_Mi: *mut *mut ::core::ffi::c_int,
        h_Mx: *mut *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfExtractSplitFactorsHost(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        h_nnzL: *mut ::core::ffi::c_int,
        h_csrRowPtrL: *mut *mut ::core::ffi::c_int,
        h_csrColIndL: *mut *mut ::core::ffi::c_int,
        h_csrValL: *mut *mut f64,
        h_nnzU: *mut ::core::ffi::c_int,
        h_csrRowPtrU: *mut *mut ::core::ffi::c_int,
        h_csrColIndU: *mut *mut ::core::ffi::c_int,
        h_csrValU: *mut *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfSolve(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        P: *mut ::core::ffi::c_int,
        Q: *mut ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        Temp: *mut f64,
        ldt: ::core::ffi::c_int,
        XF: *mut f64,
        ldxf: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    /// Batched Routines
    fn cusolverRfBatchSetupHost(
        batchSize: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        h_csrRowPtrA: *mut ::core::ffi::c_int,
        h_csrColIndA: *mut ::core::ffi::c_int,
        h_csrValA_array: *mut *mut f64,
        nnzL: ::core::ffi::c_int,
        h_csrRowPtrL: *mut ::core::ffi::c_int,
        h_csrColIndL: *mut ::core::ffi::c_int,
        h_csrValL: *mut f64,
        nnzU: ::core::ffi::c_int,
        h_csrRowPtrU: *mut ::core::ffi::c_int,
        h_csrColIndU: *mut ::core::ffi::c_int,
        h_csrValU: *mut f64,
        h_P: *mut ::core::ffi::c_int,
        h_Q: *mut ::core::ffi::c_int,
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfBatchResetValues(
        batchSize: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        csrRowPtrA: *mut ::core::ffi::c_int,
        csrColIndA: *mut ::core::ffi::c_int,
        csrValA_array: *mut *mut f64,
        P: *mut ::core::ffi::c_int,
        Q: *mut ::core::ffi::c_int,
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfBatchAnalyze(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfBatchRefactor(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfBatchSolve(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        P: *mut ::core::ffi::c_int,
        Q: *mut ::core::ffi::c_int,
        nrhs: ::core::ffi::c_int,
        Temp: *mut f64,
        ldt: ::core::ffi::c_int,
        XF_array: *mut *mut f64,
        ldxf: ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverRfBatchZeroPivot(
        handle: cuda_types::cusolver::cusolverRfHandle_t,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCreate(
        handle: *mut cuda_types::cusolver::cusolverSpHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDestroy(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpSetStream(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        streamId: cuda_types::cusolver::cudaStream_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpGetStream(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        streamId: *mut cuda_types::cusolver::cudaStream_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrissymHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrEndPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        issym: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrlsvluHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const f32,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut f32,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrlsvluHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const f64,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut f64,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrlsvluHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrlsvluHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrlsvqr(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const f32,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const f32,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut f32,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrlsvqr(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const f64,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const f64,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut f64,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrlsvqr(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const cuda_types::cusolver::cuComplex,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrlsvqr(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrlsvqrHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const f32,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut f32,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrlsvqrHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const f64,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut f64,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrlsvqrHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrlsvqrHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrlsvcholHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const f32,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const f32,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut f32,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrlsvcholHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const f64,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const f64,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut f64,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrlsvcholHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const cuda_types::cusolver::cuComplex,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrlsvcholHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrlsvchol(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const f32,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const f32,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut f32,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrlsvchol(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const f64,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const f64,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut f64,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrlsvchol(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const cuda_types::cusolver::cuComplex,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        tol: f32,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrlsvchol(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        tol: f64,
        reorder: ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        singularity: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrlsqvqrHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const f32,
        tol: f32,
        rankA: *mut ::core::ffi::c_int,
        x: *mut f32,
        p: *mut ::core::ffi::c_int,
        min_norm: *mut f32,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrlsqvqrHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const f64,
        tol: f64,
        rankA: *mut ::core::ffi::c_int,
        x: *mut f64,
        p: *mut ::core::ffi::c_int,
        min_norm: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrlsqvqrHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        tol: f32,
        rankA: *mut ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuComplex,
        p: *mut ::core::ffi::c_int,
        min_norm: *mut f32,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrlsqvqrHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        tol: f64,
        rankA: *mut ::core::ffi::c_int,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        p: *mut ::core::ffi::c_int,
        min_norm: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsreigvsiHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu0: f32,
        x0: *const f32,
        maxite: ::core::ffi::c_int,
        tol: f32,
        mu: *mut f32,
        x: *mut f32,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsreigvsiHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu0: f64,
        x0: *const f64,
        maxite: ::core::ffi::c_int,
        tol: f64,
        mu: *mut f64,
        x: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsreigvsiHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu0: cuda_types::cusolver::cuComplex,
        x0: *const cuda_types::cusolver::cuComplex,
        maxite: ::core::ffi::c_int,
        tol: f32,
        mu: *mut cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsreigvsiHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu0: cuda_types::cusolver::cuDoubleComplex,
        x0: *const cuda_types::cusolver::cuDoubleComplex,
        maxite: ::core::ffi::c_int,
        tol: f64,
        mu: *mut cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsreigvsi(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu0: f32,
        x0: *const f32,
        maxite: ::core::ffi::c_int,
        eps: f32,
        mu: *mut f32,
        x: *mut f32,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsreigvsi(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu0: f64,
        x0: *const f64,
        maxite: ::core::ffi::c_int,
        eps: f64,
        mu: *mut f64,
        x: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsreigvsi(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu0: cuda_types::cusolver::cuComplex,
        x0: *const cuda_types::cusolver::cuComplex,
        maxite: ::core::ffi::c_int,
        eps: f32,
        mu: *mut cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsreigvsi(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu0: cuda_types::cusolver::cuDoubleComplex,
        x0: *const cuda_types::cusolver::cuDoubleComplex,
        maxite: ::core::ffi::c_int,
        eps: f64,
        mu: *mut cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsreigsHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        left_bottom_corner: cuda_types::cusolver::cuComplex,
        right_upper_corner: cuda_types::cusolver::cuComplex,
        num_eigs: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsreigsHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        left_bottom_corner: cuda_types::cusolver::cuDoubleComplex,
        right_upper_corner: cuda_types::cusolver::cuDoubleComplex,
        num_eigs: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsreigsHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        left_bottom_corner: cuda_types::cusolver::cuComplex,
        right_upper_corner: cuda_types::cusolver::cuComplex,
        num_eigs: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsreigsHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        left_bottom_corner: cuda_types::cusolver::cuDoubleComplex,
        right_upper_corner: cuda_types::cusolver::cuDoubleComplex,
        num_eigs: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrsymrcmHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        p: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrsymmdqHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        p: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrsymamdHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        p: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrmetisndHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        options: *const i64,
        p: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrzfdHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        P: *mut ::core::ffi::c_int,
        numnz: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrzfdHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        P: *mut ::core::ffi::c_int,
        numnz: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrzfdHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        P: *mut ::core::ffi::c_int,
        numnz: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrzfdHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        P: *mut ::core::ffi::c_int,
        numnz: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrperm_bufferSizeHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        p: *const ::core::ffi::c_int,
        q: *const ::core::ffi::c_int,
        bufferSizeInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrpermHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *mut ::core::ffi::c_int,
        csrColIndA: *mut ::core::ffi::c_int,
        p: *const ::core::ffi::c_int,
        q: *const ::core::ffi::c_int,
        map: *mut ::core::ffi::c_int,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCreateCsrqrInfo(
        info: *mut cuda_types::cusolver::csrqrInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDestroyCsrqrInfo(
        info: cuda_types::cusolver::csrqrInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrqrAnalysisBatched(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrBufferInfoBatched(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const f32,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrBufferInfoBatched(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const f64,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrBufferInfoBatched(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const cuda_types::cusolver::cuComplex,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrBufferInfoBatched(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrVal: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtr: *const ::core::ffi::c_int,
        csrColInd: *const ::core::ffi::c_int,
        batchSize: ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrsvBatched(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const f32,
        x: *mut f32,
        batchSize: ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrsvBatched(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const f64,
        x: *mut f64,
        batchSize: ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrsvBatched(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
        batchSize: ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrsvBatched(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnz: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        batchSize: ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCreateCsrluInfoHost(
        info: *mut cuda_types::cusolver::csrluInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDestroyCsrluInfoHost(
        info: cuda_types::cusolver::csrluInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrluAnalysisHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrluBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrluBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrluBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrluBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrluFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pivot_threshold: f32,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrluFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pivot_threshold: f64,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrluFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pivot_threshold: f32,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrluFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pivot_threshold: f64,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrluZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrluInfoHost_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrluZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrluInfoHost_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrluZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrluInfoHost_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrluZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrluInfoHost_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrluSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const f32,
        x: *mut f32,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrluSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const f64,
        x: *mut f64,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrluSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrluSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrluNnzHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        nnzLRef: *mut ::core::ffi::c_int,
        nnzURef: *mut ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrluExtractHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        P: *mut ::core::ffi::c_int,
        Q: *mut ::core::ffi::c_int,
        descrL: cuda_types::cusolver::cusparseMatDescr_t,
        csrValL: *mut f32,
        csrRowPtrL: *mut ::core::ffi::c_int,
        csrColIndL: *mut ::core::ffi::c_int,
        descrU: cuda_types::cusolver::cusparseMatDescr_t,
        csrValU: *mut f32,
        csrRowPtrU: *mut ::core::ffi::c_int,
        csrColIndU: *mut ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrluExtractHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        P: *mut ::core::ffi::c_int,
        Q: *mut ::core::ffi::c_int,
        descrL: cuda_types::cusolver::cusparseMatDescr_t,
        csrValL: *mut f64,
        csrRowPtrL: *mut ::core::ffi::c_int,
        csrColIndL: *mut ::core::ffi::c_int,
        descrU: cuda_types::cusolver::cusparseMatDescr_t,
        csrValU: *mut f64,
        csrRowPtrU: *mut ::core::ffi::c_int,
        csrColIndU: *mut ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrluExtractHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        P: *mut ::core::ffi::c_int,
        Q: *mut ::core::ffi::c_int,
        descrL: cuda_types::cusolver::cusparseMatDescr_t,
        csrValL: *mut cuda_types::cusolver::cuComplex,
        csrRowPtrL: *mut ::core::ffi::c_int,
        csrColIndL: *mut ::core::ffi::c_int,
        descrU: cuda_types::cusolver::cusparseMatDescr_t,
        csrValU: *mut cuda_types::cusolver::cuComplex,
        csrRowPtrU: *mut ::core::ffi::c_int,
        csrColIndU: *mut ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrluExtractHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        P: *mut ::core::ffi::c_int,
        Q: *mut ::core::ffi::c_int,
        descrL: cuda_types::cusolver::cusparseMatDescr_t,
        csrValL: *mut cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrL: *mut ::core::ffi::c_int,
        csrColIndL: *mut ::core::ffi::c_int,
        descrU: cuda_types::cusolver::cusparseMatDescr_t,
        csrValU: *mut cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrU: *mut ::core::ffi::c_int,
        csrColIndU: *mut ::core::ffi::c_int,
        info: cuda_types::cusolver::csrluInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCreateCsrqrInfoHost(
        info: *mut cuda_types::cusolver::csrqrInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDestroyCsrqrInfoHost(
        info: cuda_types::cusolver::csrqrInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrqrAnalysisHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrSetupHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu: f32,
        info: cuda_types::cusolver::csrqrInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrSetupHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu: f64,
        info: cuda_types::cusolver::csrqrInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrSetupHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu: cuda_types::cusolver::cuComplex,
        info: cuda_types::cusolver::csrqrInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrSetupHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu: cuda_types::cusolver::cuDoubleComplex,
        info: cuda_types::cusolver::csrqrInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        b: *mut f32,
        x: *mut f32,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        b: *mut f64,
        x: *mut f64,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        b: *mut cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        b: *mut cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        b: *mut f32,
        x: *mut f32,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        b: *mut f64,
        x: *mut f64,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        b: *mut cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        b: *mut cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        info: cuda_types::cusolver::csrqrInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrqrAnalysis(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrBufferInfo(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrBufferInfo(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrBufferInfo(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrBufferInfo(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrqrInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrSetup(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu: f32,
        info: cuda_types::cusolver::csrqrInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrSetup(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu: f64,
        info: cuda_types::cusolver::csrqrInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrSetup(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu: cuda_types::cusolver::cuComplex,
        info: cuda_types::cusolver::csrqrInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrSetup(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        mu: cuda_types::cusolver::cuDoubleComplex,
        info: cuda_types::cusolver::csrqrInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrFactor(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        b: *mut f32,
        x: *mut f32,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrFactor(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        b: *mut f64,
        x: *mut f64,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrFactor(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        b: *mut cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrFactor(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        b: *mut cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrZeroPivot(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrqrInfo_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrZeroPivot(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrqrInfo_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrZeroPivot(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrqrInfo_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrZeroPivot(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrqrInfo_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrqrSolve(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        b: *mut f32,
        x: *mut f32,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrqrSolve(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        b: *mut f64,
        x: *mut f64,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrqrSolve(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        b: *mut cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrqrSolve(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        m: ::core::ffi::c_int,
        n: ::core::ffi::c_int,
        b: *mut cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        info: cuda_types::cusolver::csrqrInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCreateCsrcholInfoHost(
        info: *mut cuda_types::cusolver::csrcholInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDestroyCsrcholInfoHost(
        info: cuda_types::cusolver::csrcholInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrcholAnalysisHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfoHost_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrcholBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrcholBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrcholBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrcholBufferInfoHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrcholFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrcholFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrcholFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrcholFactorHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrcholZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrcholZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrcholZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrcholZeroPivotHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrcholSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const f32,
        x: *mut f32,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrcholSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const f64,
        x: *mut f64,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrcholSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrcholSolveHost(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        info: cuda_types::cusolver::csrcholInfoHost_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCreateCsrcholInfo(
        info: *mut cuda_types::cusolver::csrcholInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDestroyCsrcholInfo(
        info: cuda_types::cusolver::csrcholInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpXcsrcholAnalysis(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfo_t,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrcholBufferInfo(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrcholBufferInfo(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrcholBufferInfo(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrcholBufferInfo(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfo_t,
        internalDataInBytes: *mut usize,
        workspaceInBytes: *mut usize,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrcholFactor(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f32,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrcholFactor(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const f64,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrcholFactor(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrcholFactor(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        nnzA: ::core::ffi::c_int,
        descrA: cuda_types::cusolver::cusparseMatDescr_t,
        csrValA: *const cuda_types::cusolver::cuDoubleComplex,
        csrRowPtrA: *const ::core::ffi::c_int,
        csrColIndA: *const ::core::ffi::c_int,
        info: cuda_types::cusolver::csrcholInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrcholZeroPivot(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfo_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrcholZeroPivot(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfo_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrcholZeroPivot(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfo_t,
        tol: f32,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrcholZeroPivot(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfo_t,
        tol: f64,
        position: *mut ::core::ffi::c_int,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrcholSolve(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const f32,
        x: *mut f32,
        info: cuda_types::cusolver::csrcholInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrcholSolve(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const f64,
        x: *mut f64,
        info: cuda_types::cusolver::csrcholInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrcholSolve(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuComplex,
        x: *mut cuda_types::cusolver::cuComplex,
        info: cuda_types::cusolver::csrcholInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrcholSolve(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        n: ::core::ffi::c_int,
        b: *const cuda_types::cusolver::cuDoubleComplex,
        x: *mut cuda_types::cusolver::cuDoubleComplex,
        info: cuda_types::cusolver::csrcholInfo_t,
        pBuffer: *mut ::core::ffi::c_void,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpScsrcholDiag(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfo_t,
        diag: *mut f32,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpDcsrcholDiag(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfo_t,
        diag: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpCcsrcholDiag(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfo_t,
        diag: *mut f32,
    ) -> cuda_types::cusolver::cusolverStatus_t;
    #[must_use]
    fn cusolverSpZcsrcholDiag(
        handle: cuda_types::cusolver::cusolverSpHandle_t,
        info: cuda_types::cusolver::csrcholInfo_t,
        diag: *mut f64,
    ) -> cuda_types::cusolver::cusolverStatus_t;
}
