// Link to CUDA and cuBLAS directly

#![crate_type = "bin"]

// i686 raw-dylib imports would use stdcall-decorated names (_cuInit@4),
// which do not match the plain names exported by 32-bit nvcuda.dll, so
// 32-bit helpers resolve the functions at runtime instead
#[cfg(target_pointer_width = "64")]
#[link(name = "nvcuda", kind = "raw-dylib")]
extern "system" {
    fn cuInit(flags: u32) -> u32;
    fn cuDeviceGetName(name: *mut i8, len: i32, dev: i32) -> u32;
}

#[cfg(target_pointer_width = "64")]
#[link(name = "cublas64_10", kind = "raw-dylib")]
extern "system" {
    fn cublasCreate_v2(handle: *mut *mut std::ffi::c_void) -> u32;
    fn cublasDestroy_v2(handle: *mut std::ffi::c_void) -> u32;
}

#[cfg(target_pointer_width = "32")]
extern "system" {
    fn LoadLibraryA(lpFileName: *const i8) -> *mut std::ffi::c_void;
    fn GetProcAddress(
        hModule: *mut std::ffi::c_void,
        lpProcName: *const i8,
    ) -> *mut std::ffi::c_void;
}

include!("check.rs");

#[cfg(target_pointer_width = "64")]
fn main() {
    run(
        cuInit,
        cuDeviceGetName,
        Some(cublasCreate_v2),
        Some(cublasDestroy_v2),
    );
}

#[cfg(target_pointer_width = "32")]
fn main() {
    unsafe {
        let nvcuda = LoadLibraryA(c"C:\\windows\\system32\\nvcuda.dll".as_ptr());
        assert!(!nvcuda.is_null(), "failed to load nvcuda.dll");
        let cu_init = GetProcAddress(nvcuda, c"cuInit".as_ptr());
        let cu_device_get_name = GetProcAddress(nvcuda, c"cuDeviceGetName".as_ptr());
        if cu_init.is_null() || cu_device_get_name.is_null() {
            eprintln!("Failed to get function pointer");
            std::process::exit(1);
        }
        run(
            std::mem::transmute(cu_init),
            std::mem::transmute(cu_device_get_name),
            // 32-bit ZLUDA does not redirect cuBLAS
            None,
            None,
        );
    }
}
