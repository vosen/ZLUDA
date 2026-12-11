// Link to CUDA and cuBLAS directly

#![crate_type = "bin"]

#[link(name = "lib_check", kind = "raw-dylib")]
unsafe extern "C" {
    #[no_mangle]
    fn get_fn_ptr(library: *const i8, dll: *const i8) -> *mut std::ffi::c_void;
    #[no_mangle]
    fn run(
        cu_init: unsafe extern "system" fn(u32) -> u32,
        cu_device_get_name: unsafe extern "system" fn(*mut i8, i32, i32) -> u32,
        cublas_create_v2: Option<unsafe extern "system" fn(*mut *mut std::ffi::c_void) -> u32>,
        cublas_destroy_v2: Option<unsafe extern "system" fn(*mut std::ffi::c_void) -> u32>,
    );
}

fn main() {
    unsafe {
        let cu_init = get_fn_ptr(
            c"cuInit".as_ptr(),
            c"C:\\windows\\system32\\nvcuda.dll".as_ptr(),
        );
        let cu_device_get_name = get_fn_ptr(
            c"cuDeviceGetName".as_ptr(),
            c"C:\\windows\\system32\\nvcuda.dll".as_ptr(),
        );
        if cu_init.is_null() || cu_device_get_name.is_null() {
            eprintln!("Failed to get function pointer");
            std::process::exit(1);
        }
        let (cublas_create_v2, cublas_destroy_v2) = if cfg!(target_pointer_width = "64") {
            (
                Some(std::mem::transmute(get_fn_ptr(
                    c"cublasCreate_v2".as_ptr(),
                    c"cublas32_10.dll".as_ptr(),
                ))),
                Some(std::mem::transmute(get_fn_ptr(
                    c"cublasDestroy_v2".as_ptr(),
                    c"cublas32_10.dll".as_ptr(),
                ))),
            )
        } else {
            (None, None)
        };
        run(
            std::mem::transmute(cu_init),
            std::mem::transmute(cu_device_get_name),
            cublas_create_v2,
            cublas_destroy_v2,
        );
    }
}
