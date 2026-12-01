// Link to CUDA and cuBLAS directly

#![crate_type = "bin"]

#[link(name = "nvcuda", kind = "raw-dylib")]
extern "system" {
    fn cuInit(flags: u32) -> u32;
    fn cuDeviceGetName(name: *mut i8, len: i32, dev: i32) -> u32;
}

#[link(name = "cublas64_10", kind = "raw-dylib")]
extern "system" {
    #[link_name = "cublasCreate_v2"]
    fn cublasCreate_v2(handle: *mut *mut std::ffi::c_void) -> u32;
}

include!("check.rs");

fn main() {
    run(cuInit, cuDeviceGetName, cublasCreate_v2);
}