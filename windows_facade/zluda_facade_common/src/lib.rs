#![cfg(target_os = "windows")]

#[macro_export]
macro_rules! forward {
    ($($abi:literal fn $fn_name:ident( $($arg_id:ident : $arg_type:ty),* ) -> $ret_type:ty;)*) => {
        static FACADE: once_cell::sync::OnceCell<std::sync::Mutex<Facade>> = once_cell::sync::OnceCell::new();

        pub struct Facade {
            library: libloading::os::windows::Library,
            $(
                $fn_name: Option<unsafe extern $abi fn ( $($arg_type),* ) -> $ret_type>,
            )*
        }

        impl Facade {
            pub fn new() -> Result<Self, libloading::Error> {
                let mut self_path = zluda_common::os::self_path().ok_or(libloading::Error::GetModuleHandleExWUnknown)?;
                self_path.set_file_name(crate::DLL_NAME);
                let library = unsafe { libloading::os::windows::Library::new(self_path) }?;
                Ok(Self {
                    library: library,
                    $(
                        $fn_name: None,
                    )*
                })
            }
        }

        $(
            #[no_mangle]
            #[allow(improper_ctypes)]
            #[allow(improper_ctypes_definitions)]
            #[allow(unused_variables)]
            pub unsafe extern "system-unwind" fn $fn_name ( $( $arg_id : $arg_type),* ) -> $ret_type {
                let mut error_code = windows_sys::Win32::Foundation::ERROR_MOD_NOT_FOUND;
                let mut fn_ptr = None;
                {
                    if let Ok(mutex) = FACADE.get_or_try_init(|| Ok::<_, libloading::Error>(std::sync::Mutex::new(Facade::new()?))) {
                        if let Ok(mut facade) = mutex.lock() {
                            match facade.$fn_name {
                                Some(fnptr) => {
                                    fn_ptr = Some(*fnptr);
                                },
                                None => {
                                    if let Ok(fnptr) = facade.library.get::<unsafe extern $abi fn ( $($arg_type),* ) -> $ret_type>(
                                        concat!(stringify!($fn_name), "\0").as_bytes()
                                    ) {
                                        facade.$fn_name = Some(*fnptr);
                                        fn_ptr = Some(*fnptr);
                                    } else {
                                        error_code = windows_sys::Win32::Foundation::ERROR_PROC_NOT_FOUND;
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(fn_ptr) = fn_ptr {
                    return fn_ptr($($arg_id),*);
                }
                let exception_code = vcpp_exception(windows_sys::Win32::System::SystemServices::ERROR_SEVERITY_ERROR, error_code);
                windows_sys::Win32::System::Diagnostics::Debug::RaiseException(
                    exception_code,
                    0,
                    0,
                    std::ptr::null_mut(),
                );
                std::hint::unreachable_unchecked()
            }
        )*

        fn vcpp_exception(severity: u32, err: u32) -> u32 {
            severity | (windows_sys::Win32::System::Diagnostics::Debug::FACILITY_VISUALCPP << 16) | err
        }
    };
}
