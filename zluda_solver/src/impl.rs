use cuda_types::cusolver::*;

#[cfg(debug_assertions)]
pub(crate) fn unimplemented() -> cusolverStatus_t {
    unimplemented!()
}

#[cfg(not(debug_assertions))]
pub(crate) fn unimplemented() -> cusolverStatus_t {
    cusolverStatus_t::ERROR_NOT_SUPPORTED
}
