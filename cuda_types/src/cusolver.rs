// Generated automatically by zluda_bindgen
// DO NOT EDIT MANUALLY
#![allow(warnings)]
pub type __half = u16;
pub type __nv_bfloat16 = u16;
pub use super::cuda::cuComplex;
pub use super::cuda::cuDoubleComplex;
pub use super::cuda::cudaDataType;
pub use super::cuda::cudaDataType_t;
pub type cudaStream_t = super::cuda::CUstream;
pub use super::cuda::libraryPropertyType;
pub type cudaGraphExecUpdateResultInfo_st = super::cuda::CUgraphExecUpdateResultInfo_st;
pub type cudaAsyncNotificationType = super::cuda::CUasyncNotificationType_enum;
pub type cudaGraph_t = super::cuda::CUgraph;
pub const CUSOLVER_VER_MAJOR: u32 = 12;
pub const CUSOLVER_VER_MINOR: u32 = 0;
pub const CUSOLVER_VER_PATCH: u32 = 9;
pub const CUSOLVER_VER_BUILD: u32 = 81;
pub const CUSOLVER_VERSION: u32 = 12009;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct cusolverDnContext {
    _unused: [u8; 0],
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverDnHandle_t(pub *mut cusolverDnContext);
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct syevjInfo {
    _unused: [u8; 0],
}
pub type syevjInfo_t = *mut syevjInfo;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct gesvdjInfo {
    _unused: [u8; 0],
}
pub type gesvdjInfo_t = *mut gesvdjInfo;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct cusolverDnIRSParams {
    _unused: [u8; 0],
}
pub type cusolverDnIRSParams_t = *mut cusolverDnIRSParams;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct cusolverDnIRSInfos {
    _unused: [u8; 0],
}
pub type cusolverDnIRSInfos_t = *mut cusolverDnIRSInfos;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct cusolverDnParams {
    _unused: [u8; 0],
}
pub type cusolverDnParams_t = *mut cusolverDnParams;
impl cusolverDnFunction_t {
    pub const CUSOLVERDN_GETRF: cusolverDnFunction_t = cusolverDnFunction_t(0);
}
impl cusolverDnFunction_t {
    pub const CUSOLVERDN_POTRF: cusolverDnFunction_t = cusolverDnFunction_t(1);
}
impl cusolverDnFunction_t {
    pub const CUSOLVERDN_SYEVBATCHED: cusolverDnFunction_t = cusolverDnFunction_t(2);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverDnFunction_t(pub ::core::ffi::c_uint);
pub type cusolver_int_t = ::core::ffi::c_int;
impl cusolverEigType_t {
    pub const CUSOLVER_EIG_TYPE_1: cusolverEigType_t = cusolverEigType_t(1);
}
impl cusolverEigType_t {
    pub const CUSOLVER_EIG_TYPE_2: cusolverEigType_t = cusolverEigType_t(2);
}
impl cusolverEigType_t {
    pub const CUSOLVER_EIG_TYPE_3: cusolverEigType_t = cusolverEigType_t(3);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverEigType_t(pub ::core::ffi::c_uint);
impl cusolverEigMode_t {
    pub const CUSOLVER_EIG_MODE_NOVECTOR: cusolverEigMode_t = cusolverEigMode_t(0);
}
impl cusolverEigMode_t {
    pub const CUSOLVER_EIG_MODE_VECTOR: cusolverEigMode_t = cusolverEigMode_t(1);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverEigMode_t(pub ::core::ffi::c_uint);
impl cusolverEigRange_t {
    pub const CUSOLVER_EIG_RANGE_ALL: cusolverEigRange_t = cusolverEigRange_t(1001);
}
impl cusolverEigRange_t {
    pub const CUSOLVER_EIG_RANGE_I: cusolverEigRange_t = cusolverEigRange_t(1002);
}
impl cusolverEigRange_t {
    pub const CUSOLVER_EIG_RANGE_V: cusolverEigRange_t = cusolverEigRange_t(1003);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverEigRange_t(pub ::core::ffi::c_uint);
impl cusolverNorm_t {
    pub const CUSOLVER_INF_NORM: cusolverNorm_t = cusolverNorm_t(104);
}
impl cusolverNorm_t {
    pub const CUSOLVER_MAX_NORM: cusolverNorm_t = cusolverNorm_t(105);
}
impl cusolverNorm_t {
    pub const CUSOLVER_ONE_NORM: cusolverNorm_t = cusolverNorm_t(106);
}
impl cusolverNorm_t {
    pub const CUSOLVER_FRO_NORM: cusolverNorm_t = cusolverNorm_t(107);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverNorm_t(pub ::core::ffi::c_uint);
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_IRS_REFINE_NOT_SET: cusolverIRSRefinement_t = cusolverIRSRefinement_t(
        1100,
    );
}
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_IRS_REFINE_NONE: cusolverIRSRefinement_t = cusolverIRSRefinement_t(
        1101,
    );
}
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_IRS_REFINE_CLASSICAL: cusolverIRSRefinement_t = cusolverIRSRefinement_t(
        1102,
    );
}
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_IRS_REFINE_CLASSICAL_GMRES: cusolverIRSRefinement_t = cusolverIRSRefinement_t(
        1103,
    );
}
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_IRS_REFINE_GMRES: cusolverIRSRefinement_t = cusolverIRSRefinement_t(
        1104,
    );
}
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_IRS_REFINE_GMRES_GMRES: cusolverIRSRefinement_t = cusolverIRSRefinement_t(
        1105,
    );
}
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_IRS_REFINE_GMRES_NOPCOND: cusolverIRSRefinement_t = cusolverIRSRefinement_t(
        1106,
    );
}
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_PREC_DD: cusolverIRSRefinement_t = cusolverIRSRefinement_t(1150);
}
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_PREC_SS: cusolverIRSRefinement_t = cusolverIRSRefinement_t(1151);
}
impl cusolverIRSRefinement_t {
    pub const CUSOLVER_PREC_SHT: cusolverIRSRefinement_t = cusolverIRSRefinement_t(1152);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverIRSRefinement_t(pub ::core::ffi::c_uint);
impl cusolverPrecType_t {
    pub const CUSOLVER_R_8I: cusolverPrecType_t = cusolverPrecType_t(1201);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_R_8U: cusolverPrecType_t = cusolverPrecType_t(1202);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_R_64F: cusolverPrecType_t = cusolverPrecType_t(1203);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_R_32F: cusolverPrecType_t = cusolverPrecType_t(1204);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_R_16F: cusolverPrecType_t = cusolverPrecType_t(1205);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_R_16BF: cusolverPrecType_t = cusolverPrecType_t(1206);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_R_TF32: cusolverPrecType_t = cusolverPrecType_t(1207);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_R_AP: cusolverPrecType_t = cusolverPrecType_t(1208);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_C_8I: cusolverPrecType_t = cusolverPrecType_t(1211);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_C_8U: cusolverPrecType_t = cusolverPrecType_t(1212);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_C_64F: cusolverPrecType_t = cusolverPrecType_t(1213);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_C_32F: cusolverPrecType_t = cusolverPrecType_t(1214);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_C_16F: cusolverPrecType_t = cusolverPrecType_t(1215);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_C_16BF: cusolverPrecType_t = cusolverPrecType_t(1216);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_C_TF32: cusolverPrecType_t = cusolverPrecType_t(1217);
}
impl cusolverPrecType_t {
    pub const CUSOLVER_C_AP: cusolverPrecType_t = cusolverPrecType_t(1218);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverPrecType_t(pub ::core::ffi::c_uint);
impl cusolverAlgMode_t {
    pub const CUSOLVER_ALG_0: cusolverAlgMode_t = cusolverAlgMode_t(0);
}
impl cusolverAlgMode_t {
    pub const CUSOLVER_ALG_1: cusolverAlgMode_t = cusolverAlgMode_t(1);
}
impl cusolverAlgMode_t {
    pub const CUSOLVER_ALG_2: cusolverAlgMode_t = cusolverAlgMode_t(2);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverAlgMode_t(pub ::core::ffi::c_uint);
impl cusolverStorevMode_t {
    pub const CUBLAS_STOREV_COLUMNWISE: cusolverStorevMode_t = cusolverStorevMode_t(0);
}
impl cusolverStorevMode_t {
    pub const CUBLAS_STOREV_ROWWISE: cusolverStorevMode_t = cusolverStorevMode_t(1);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverStorevMode_t(pub ::core::ffi::c_uint);
impl cusolverDirectMode_t {
    pub const CUBLAS_DIRECT_FORWARD: cusolverDirectMode_t = cusolverDirectMode_t(0);
}
impl cusolverDirectMode_t {
    pub const CUBLAS_DIRECT_BACKWARD: cusolverDirectMode_t = cusolverDirectMode_t(1);
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverDirectMode_t(pub ::core::ffi::c_uint);
impl cusolverDeterministicMode_t {
    pub const CUSOLVER_DETERMINISTIC_RESULTS: cusolverDeterministicMode_t = cusolverDeterministicMode_t(
        1,
    );
}
impl cusolverDeterministicMode_t {
    pub const CUSOLVER_ALLOW_NON_DETERMINISTIC_RESULTS: cusolverDeterministicMode_t = cusolverDeterministicMode_t(
        2,
    );
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverDeterministicMode_t(pub ::core::ffi::c_uint);
impl cusolverMathMode_t {
    pub const CUSOLVER_DEFAULT_MATH: cusolverMathMode_t = cusolverMathMode_t(1);
}
impl cusolverMathMode_t {
    pub const CUSOLVER_FP32_EMULATED_BF16X9_MATH: cusolverMathMode_t = cusolverMathMode_t(
        2,
    );
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverMathMode_t(pub ::core::ffi::c_uint);
pub type cusolverDnLoggerCallback_t = ::core::option::Option<
    unsafe extern "C" fn(
        logLevel: ::core::ffi::c_int,
        functionName: *const ::core::ffi::c_char,
        message: *const ::core::ffi::c_char,
    ),
>;
impl cusolverRfResetValuesFastMode_t {
    pub const CUSOLVERRF_RESET_VALUES_FAST_MODE_OFF: cusolverRfResetValuesFastMode_t = cusolverRfResetValuesFastMode_t(
        0,
    );
}
impl cusolverRfResetValuesFastMode_t {
    pub const CUSOLVERRF_RESET_VALUES_FAST_MODE_ON: cusolverRfResetValuesFastMode_t = cusolverRfResetValuesFastMode_t(
        1,
    );
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverRfResetValuesFastMode_t(pub ::core::ffi::c_uint);
impl cusolverRfMatrixFormat_t {
    pub const CUSOLVERRF_MATRIX_FORMAT_CSR: cusolverRfMatrixFormat_t = cusolverRfMatrixFormat_t(
        0,
    );
}
impl cusolverRfMatrixFormat_t {
    pub const CUSOLVERRF_MATRIX_FORMAT_CSC: cusolverRfMatrixFormat_t = cusolverRfMatrixFormat_t(
        1,
    );
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverRfMatrixFormat_t(pub ::core::ffi::c_uint);
impl cusolverRfUnitDiagonal_t {
    pub const CUSOLVERRF_UNIT_DIAGONAL_STORED_L: cusolverRfUnitDiagonal_t = cusolverRfUnitDiagonal_t(
        0,
    );
}
impl cusolverRfUnitDiagonal_t {
    pub const CUSOLVERRF_UNIT_DIAGONAL_STORED_U: cusolverRfUnitDiagonal_t = cusolverRfUnitDiagonal_t(
        1,
    );
}
impl cusolverRfUnitDiagonal_t {
    pub const CUSOLVERRF_UNIT_DIAGONAL_ASSUMED_L: cusolverRfUnitDiagonal_t = cusolverRfUnitDiagonal_t(
        2,
    );
}
impl cusolverRfUnitDiagonal_t {
    pub const CUSOLVERRF_UNIT_DIAGONAL_ASSUMED_U: cusolverRfUnitDiagonal_t = cusolverRfUnitDiagonal_t(
        3,
    );
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverRfUnitDiagonal_t(pub ::core::ffi::c_uint);
impl cusolverRfFactorization_t {
    pub const CUSOLVERRF_FACTORIZATION_ALG0: cusolverRfFactorization_t = cusolverRfFactorization_t(
        0,
    );
}
impl cusolverRfFactorization_t {
    pub const CUSOLVERRF_FACTORIZATION_ALG1: cusolverRfFactorization_t = cusolverRfFactorization_t(
        1,
    );
}
impl cusolverRfFactorization_t {
    pub const CUSOLVERRF_FACTORIZATION_ALG2: cusolverRfFactorization_t = cusolverRfFactorization_t(
        2,
    );
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverRfFactorization_t(pub ::core::ffi::c_uint);
impl cusolverRfTriangularSolve_t {
    pub const CUSOLVERRF_TRIANGULAR_SOLVE_ALG1: cusolverRfTriangularSolve_t = cusolverRfTriangularSolve_t(
        1,
    );
}
impl cusolverRfTriangularSolve_t {
    pub const CUSOLVERRF_TRIANGULAR_SOLVE_ALG2: cusolverRfTriangularSolve_t = cusolverRfTriangularSolve_t(
        2,
    );
}
impl cusolverRfTriangularSolve_t {
    pub const CUSOLVERRF_TRIANGULAR_SOLVE_ALG3: cusolverRfTriangularSolve_t = cusolverRfTriangularSolve_t(
        3,
    );
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverRfTriangularSolve_t(pub ::core::ffi::c_uint);
impl cusolverRfNumericBoostReport_t {
    pub const CUSOLVERRF_NUMERIC_BOOST_NOT_USED: cusolverRfNumericBoostReport_t = cusolverRfNumericBoostReport_t(
        0,
    );
}
impl cusolverRfNumericBoostReport_t {
    pub const CUSOLVERRF_NUMERIC_BOOST_USED: cusolverRfNumericBoostReport_t = cusolverRfNumericBoostReport_t(
        1,
    );
}
#[repr(transparent)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct cusolverRfNumericBoostReport_t(pub ::core::ffi::c_uint);
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct cusolverRfCommon {
    _unused: [u8; 0],
}
pub type cusolverRfHandle_t = *mut cusolverRfCommon;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct csric02Info {
    _unused: [u8; 0],
}
pub type csric02Info_t = *mut csric02Info;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct csrilu02Info {
    _unused: [u8; 0],
}
pub type csrilu02Info_t = *mut csrilu02Info;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct csru2csrInfo {
    _unused: [u8; 0],
}
pub type csru2csrInfo_t = *mut csru2csrInfo;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct cusolverSpContext {
    _unused: [u8; 0],
}
pub type cusolverSpHandle_t = *mut cusolverSpContext;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct csrqrInfo {
    _unused: [u8; 0],
}
pub type csrqrInfo_t = *mut csrqrInfo;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct csrluInfoHost {
    _unused: [u8; 0],
}
pub type csrluInfoHost_t = *mut csrluInfoHost;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct csrqrInfoHost {
    _unused: [u8; 0],
}
pub type csrqrInfoHost_t = *mut csrqrInfoHost;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct csrcholInfoHost {
    _unused: [u8; 0],
}
pub type csrcholInfoHost_t = *mut csrcholInfoHost;
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct csrcholInfo {
    _unused: [u8; 0],
}
pub type csrcholInfo_t = *mut csrcholInfo;
impl cusolverError_t {
    pub const r#NOT_INITIALIZED: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(1)
    });
    pub const r#ALLOC_FAILED: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(2)
    });
    pub const r#INVALID_VALUE: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(3)
    });
    pub const r#ARCH_MISMATCH: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(4)
    });
    pub const r#MAPPING_ERROR: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(5)
    });
    pub const r#EXECUTION_FAILED: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(6)
    });
    pub const r#INTERNAL_ERROR: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(7)
    });
    pub const r#MATRIX_TYPE_NOT_SUPPORTED: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(8)
    });
    pub const r#NOT_SUPPORTED: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(9)
    });
    pub const r#ZERO_PIVOT: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(10)
    });
    pub const r#INVALID_LICENSE: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(11)
    });
    pub const r#IRS_PARAMS_NOT_INITIALIZED: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(12)
    });
    pub const r#IRS_PARAMS_INVALID: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(13)
    });
    pub const r#IRS_PARAMS_INVALID_PREC: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(14)
    });
    pub const r#IRS_PARAMS_INVALID_REFINE: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(15)
    });
    pub const r#IRS_PARAMS_INVALID_MAXITER: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(16)
    });
    pub const r#IRS_INTERNAL_ERROR: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(20)
    });
    pub const r#IRS_NOT_SUPPORTED: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(21)
    });
    pub const r#IRS_OUT_OF_RANGE: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(22)
    });
    pub const r#IRS_NRHS_NOT_SUPPORTED_FOR_REFINE_GMRES: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(23)
    });
    pub const r#IRS_INFOS_NOT_INITIALIZED: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(25)
    });
    pub const r#IRS_INFOS_NOT_DESTROYED: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(26)
    });
    pub const r#IRS_MATRIX_SINGULAR: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(30)
    });
    pub const r#INVALID_WORKSPACE: cusolverError_t = cusolverError_t(unsafe {
        ::core::num::NonZeroU32::new_unchecked(31)
    });
}
#[repr(transparent)]
#[derive(Debug, Hash, Copy, Clone, PartialEq, Eq)]
pub struct cusolverError_t(pub ::core::num::NonZeroU32);
pub trait cusolverStatus_tConsts {
    const SUCCESS: cusolverStatus_t = cusolverStatus_t::Ok(());
    const ERROR_NOT_INITIALIZED: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#NOT_INITIALIZED,
    );
    const ERROR_ALLOC_FAILED: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#ALLOC_FAILED,
    );
    const ERROR_INVALID_VALUE: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#INVALID_VALUE,
    );
    const ERROR_ARCH_MISMATCH: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#ARCH_MISMATCH,
    );
    const ERROR_MAPPING_ERROR: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#MAPPING_ERROR,
    );
    const ERROR_EXECUTION_FAILED: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#EXECUTION_FAILED,
    );
    const ERROR_INTERNAL_ERROR: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#INTERNAL_ERROR,
    );
    const ERROR_MATRIX_TYPE_NOT_SUPPORTED: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#MATRIX_TYPE_NOT_SUPPORTED,
    );
    const ERROR_NOT_SUPPORTED: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#NOT_SUPPORTED,
    );
    const ERROR_ZERO_PIVOT: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#ZERO_PIVOT,
    );
    const ERROR_INVALID_LICENSE: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#INVALID_LICENSE,
    );
    const ERROR_IRS_PARAMS_NOT_INITIALIZED: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_PARAMS_NOT_INITIALIZED,
    );
    const ERROR_IRS_PARAMS_INVALID: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_PARAMS_INVALID,
    );
    const ERROR_IRS_PARAMS_INVALID_PREC: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_PARAMS_INVALID_PREC,
    );
    const ERROR_IRS_PARAMS_INVALID_REFINE: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_PARAMS_INVALID_REFINE,
    );
    const ERROR_IRS_PARAMS_INVALID_MAXITER: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_PARAMS_INVALID_MAXITER,
    );
    const ERROR_IRS_INTERNAL_ERROR: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_INTERNAL_ERROR,
    );
    const ERROR_IRS_NOT_SUPPORTED: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_NOT_SUPPORTED,
    );
    const ERROR_IRS_OUT_OF_RANGE: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_OUT_OF_RANGE,
    );
    const ERROR_IRS_NRHS_NOT_SUPPORTED_FOR_REFINE_GMRES: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_NRHS_NOT_SUPPORTED_FOR_REFINE_GMRES,
    );
    const ERROR_IRS_INFOS_NOT_INITIALIZED: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_INFOS_NOT_INITIALIZED,
    );
    const ERROR_IRS_INFOS_NOT_DESTROYED: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_INFOS_NOT_DESTROYED,
    );
    const ERROR_IRS_MATRIX_SINGULAR: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#IRS_MATRIX_SINGULAR,
    );
    const ERROR_INVALID_WORKSPACE: cusolverStatus_t = cusolverStatus_t::Err(
        cusolverError_t::r#INVALID_WORKSPACE,
    );
}
impl cusolverStatus_tConsts for cusolverStatus_t {}
#[must_use]
pub type cusolverStatus_t = ::core::result::Result<(), cusolverError_t>;
const _: fn() = || {
    let _ = std::mem::transmute::<cusolverStatus_t, u32>;
};

        pub use super::cuda::cudaEmulationStrategy_t;
        pub use super::cublas::cublasFillMode_t;
        pub use super::cublas::cublasDiagType_t;
        pub use super::cublas::cublasOperation_t;
        pub use super::cublas::cublasSideMode_t;
        pub use super::cusparse::cusparseMatDescr_t;
    