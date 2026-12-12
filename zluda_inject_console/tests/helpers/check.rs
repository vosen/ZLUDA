

pub fn run(
    cu_init: unsafe extern "system" fn(u32) -> u32,
    cu_device_get_name: unsafe extern "system" fn(*mut i8, i32, i32) -> u32,
    cu_blas_create: Option<unsafe extern "system" fn(*mut *mut std::ffi::c_void) -> u32>,
    cu_blas_destroy: Option<unsafe extern "system" fn(*mut std::ffi::c_void) -> u32>,
) {
    if unsafe { cu_init(0) } != 0 {
        eprintln!("Failed to initialize CUDA");
        std::process::exit(1);
    }
    let mut name = [0i8; 256];
    if unsafe { cu_device_get_name(name.as_mut_ptr(), name.len() as i32, 0) } != 0 {
        eprintln!("Failed to get device name");
        std::process::exit(1);
    }
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    let name = name.to_str().unwrap();
    if !name.contains("[ZLUDA]") {
        eprintln!("Device name does not contain [ZLUDA]");
        std::process::exit(1);
    }
    if let (Some(cu_blas_create), Some(cu_blas_destroy)) = (cu_blas_create, cu_blas_destroy) {
        let mut handle = std::ptr::null_mut();
        if unsafe { cu_blas_create(&mut handle) } != 0 {
            eprintln!("Failed to create cuBLAS handle");
            std::process::exit(1);
        }
        if unsafe { cu_blas_destroy(handle) } != 0 {
            eprintln!("Failed to destroy cuBLAS handle");
            std::process::exit(1);
        }
    }
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let Some((next_exe, rest)) = args.split_first() else {
        return;
    };
    let child = std::process::Command::new(next_exe)
        .args(rest)
        .status()
        .unwrap();
    std::process::exit(child.code().unwrap_or(1));
}
