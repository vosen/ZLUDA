#![crate_type = "cdylib"]

#[link(name = "kernel32", kind = "raw-dylib")]
extern "system" {
    fn LoadLibraryA(lpFileName: *const i8) -> *mut std::ffi::c_void;
    fn GetProcAddress(
        hModule: *mut std::ffi::c_void,
        lpProcName: *const i8,
    ) -> *mut std::ffi::c_void;
}

#[no_mangle]
#[allow(non_snake_case)]
pub extern "C" fn get_fn_ptr(
    library: *const i8,
    dll: *const i8,
) -> *mut std::ffi::c_void {
    let lib = unsafe { LoadLibraryA(dll) };
    if lib.is_null() {
        return std::ptr::null_mut();
    }
    let fn_ptr = unsafe { GetProcAddress(lib, library) };
    if fn_ptr.is_null() {
        return std::ptr::null_mut();
    }
    fn_ptr
}

#[no_mangle]
#[allow(non_snake_case)]
pub extern "C" fn run(
    cu_init: unsafe extern "system" fn(u32) -> u32,
    cu_device_get_name: unsafe extern "system" fn(*mut i8, i32, i32) -> u32,
    cublas_create: Option<unsafe extern "system" fn(*mut *mut std::ffi::c_void) -> u32>,
    cublas_destroy: Option<unsafe extern "system" fn(*mut std::ffi::c_void) -> u32>,
) {
    check::run(cu_init, cu_device_get_name, cublas_create, cublas_destroy);
}

mod check {
    include!("check.rs");
}
