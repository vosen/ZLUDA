use crate::args;
use crate::args::{Arguments, LibraryWithPath};
use rustc_hash::FxHashSet;
use std::error::Error;
use std::ffi::{CString, OsStr};
use std::path::PathBuf;
use std::{env, iter, mem, process};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::Threading::{
    self, CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject,
    CREATE_DEFAULT_ERROR_MODE, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, DETACHED_PROCESS,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
};
use zluda_windows::{LibraryDetourInfo, LibraryInfo};

macro_rules! os_call {
    ($($path:ident)::+ ($($args:expr),*)) => {
        {
            os_call!($($path)::+ ($($args),*), |x| x == 0)
        }
    };
    ($($path:ident)::+ ($($args:expr),*), $failure:expr) => {
        {
            let result = unsafe{ $($path)::+ ($($args),*) };
            if $failure(result) {
                let name = last_ident!($($path),+);
                let err_code = unsafe { ::windows::Win32::Foundation::GetLastError() };
                Err($crate::win::OsError{
                    function: name,
                    error_code: err_code.0,
                    message: $crate::win::error_string(err_code.0 as i32)
                })?;
            }
            result
        }
    };
}

// This is DetourCreateProcessWithDllsW, but modified to pass a different 32bit
// and 64bit injection dlls set
unsafe fn create_process_with_dlls_w(
    lp_application_name: Option<&PCWSTR>,
    lp_command_line: Option<PWSTR>,
    lp_process_attributes: Option<*const SECURITY_ATTRIBUTES>,
    lp_thread_attributes: Option<*const SECURITY_ATTRIBUTES>,
    b_inherit_handles: bool,
    dw_creation_flags: PROCESS_CREATION_FLAGS,
    lp_environment: Option<*const std::ffi::c_void>,
    lp_current_directory: Option<&PCWSTR>,
    lp_startup_info: *const STARTUPINFOW,
    lp_process_information: *mut PROCESS_INFORMATION,
    rlp_dlls_32: &[CString],
    rlp_dlls_64: &[CString],
) -> bool {
    let use_backup = lp_process_information.is_null();
    let mut backup: PROCESS_INFORMATION = mem::zeroed();
    let lp_process_information: &mut PROCESS_INFORMATION = if use_backup {
        &mut backup
    } else {
        &mut *lp_process_information
    };
    if CreateProcessW(
        lp_application_name,
        lp_command_line,
        lp_process_attributes,
        lp_thread_attributes,
        b_inherit_handles,
        dw_creation_flags | CREATE_SUSPENDED,
        lp_environment,
        lp_current_directory,
        lp_startup_info,
        lp_process_information,
    )
    .is_err()
    {
        return false;
    }
    let mut rlp_dlls_32: Vec<detours_sys::LPCSTR> =
        rlp_dlls_32.iter().map(|dll| dll.as_ptr()).collect();
    let mut rlp_dlls_64: Vec<detours_sys::LPCSTR> =
        rlp_dlls_64.iter().map(|dll| dll.as_ptr()).collect();
    if detours_sys::DetourUpdateProcessWithDll(
        lp_process_information.hProcess.0,
        rlp_dlls_64.as_mut_ptr(),
        rlp_dlls_64.len() as detours_sys::DWORD,
    ) == 0
        && detours_sys::DetourProcessViaHelperDllsW(
            lp_process_information.dwProcessId,
            rlp_dlls_32.len() as detours_sys::DWORD,
            rlp_dlls_32.as_mut_ptr(),
            Some(mem::transmute(
                windows_sys::Win32::System::Threading::CreateProcessW as *const (),
            )),
        ) == 0
    {
        let _ = TerminateProcess(HANDLE(lp_process_information.hProcess.0), !0u32);
        let _ = CloseHandle(HANDLE(lp_process_information.hProcess.0));
        let _ = CloseHandle(HANDLE(lp_process_information.hThread.0));
        return false;
    }
    if dw_creation_flags.0 & CREATE_SUSPENDED.0 == 0 {
        let _ = ResumeThread(HANDLE(lp_process_information.hThread.0));
    }
    if use_backup {
        let _ = CloseHandle(HANDLE(lp_process_information.hProcess.0));
        let _ = CloseHandle(HANDLE(lp_process_information.hThread.0));
    }
    true
}

pub fn main_impl(args: args::Arguments, detached: bool) -> Result<(), Box<dyn Error>> {
    let mut command_line = args.command_line_zero_terminated();
    let injection_env = InjectionConfig::new(args)?;
    let mut startup_info = STARTUPINFOW::default();
    let mut proc_info = PROCESS_INFORMATION::default();
    let mut env_vars_block = injection_env.get_env_variables_block()?;
    let (inject_paths32, inject_paths64) = injection_env.get_inject_paths()?;
    let inject_paths32 = inject_paths32
        .into_iter()
        .map(|path| CString::new(&*path.to_string_lossy()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Failed to convert path to CString: {}", e))?;
    let inject_paths64 = inject_paths64
        .into_iter()
        .map(|path| CString::new(&*path.to_string_lossy()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Failed to convert path to CString: {}", e))?;
    os_call! {
        create_process_with_dlls_w(
            None,
            Some(PWSTR(command_line.as_mut_ptr())),
            None,
            None,
            !detached,
            // Without DETACHED_PROCESS blender pops up a console window
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | CREATE_DEFAULT_ERROR_MODE | if detached { DETACHED_PROCESS } else { PROCESS_CREATION_FLAGS(0) },
            Some(env_vars_block.as_mut_ptr().cast()),
            None,
            &mut startup_info,
            &mut proc_info,
            &inject_paths32,
            &inject_paths64
        ),
        |x: bool| !x
    };
    zluda_windows::kill_child_on_process_exit(proc_info.hProcess)?;
    injection_env.copy_payloads_to_process(proc_info.hProcess)?;
    os_call! { ResumeThread(proc_info.hThread), |x| x == -1i32 as u32 };
    os_call! { WaitForSingleObject(proc_info.hProcess, Threading::INFINITE), |x| x == WAIT_FAILED };
    let mut child_exit_code: u32 = 0;
    unsafe { GetExitCodeProcess(proc_info.hProcess, &mut child_exit_code as *mut _) }?;
    process::exit(child_exit_code as i32)
}

#[derive(Debug)]
struct InjectionConfig {
    dll_paths32: Vec<Option<LibraryWithPath>>,
    dll_paths64: Vec<Option<LibraryWithPath>>,
    redirect_dlls: (PathBuf, PathBuf),
    env_vars: Vec<(&'static str, PathBuf)>,
}

impl InjectionConfig {
    fn new(args: Arguments) -> Result<Self, Box<dyn Error>> {
        match args.paths {
            args::ConfigSet::Custom {
                dll_paths32,
                dll_paths64,
            } => Self::custom(dll_paths32, dll_paths64),
            args::ConfigSet::Zluda => Self::zluda(),
            args::ConfigSet::ZludaTrace => Self::zluda_trace(),
            args::ConfigSet::NvidiaTrace => Self::nvidia_trace(),
        }
    }

    fn custom(
        dll_paths32: Vec<Option<LibraryWithPath>>,
        dll_paths64: Vec<Option<LibraryWithPath>>,
    ) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            dll_paths32,
            dll_paths64,
            redirect_dlls: Self::redirect_dlls()?,
            env_vars: Vec::new(),
        })
    }

    fn zluda() -> Result<Self, Box<dyn Error>> {
        let dir64 = Self::current_exe_dir()?;
        let dir32 = dir64.join("32");
        let dll_paths32 = Self::get_paths(&dir32, &zluda_windows::LIBRARIES32[..]);
        let dll_paths64 = Self::get_paths(&dir64, &zluda_windows::LIBRARIES64[..]);
        Ok(Self {
            dll_paths32,
            dll_paths64,
            redirect_dlls: Self::redirect_dlls()?,
            env_vars: Vec::new(),
        })
    }

    fn zluda_trace() -> Result<Self, Box<dyn Error>> {
        let current_exe_dir = Self::current_exe_dir()?;
        let trace_dir32 = current_exe_dir.join("32/trace");
        let trace_dir64 = current_exe_dir.join("trace");
        let libraries = zluda_windows::LIBRARIES32
            .iter()
            .map(|lib| (lib, true))
            .chain(zluda_windows::LIBRARIES64.iter().map(|lib| (lib, false)));
        let dll_paths32 = Self::get_paths(&trace_dir32, &zluda_windows::LIBRARIES32[..]);
        let dll_paths64 = Self::get_paths(&trace_dir64, &zluda_windows::LIBRARIES64[..]);
        let mut env_vars = libraries
            .filter_map(|(lib, is_32)| {
                let redirect = lib.detour.as_ref()?;
                let mut path = current_exe_dir.clone();
                if is_32 {
                    path.push("32");
                }
                path.push(redirect.redirect_name);
                Some((redirect.trace_env_var, path))
            })
            .collect::<Vec<_>>();
        let mut temp_dir = std::env::temp_dir();
        temp_dir.push("zluda");
        env_vars.push(("ZLUDA_LOG_DIR", temp_dir));
        Ok(Self {
            dll_paths32,
            dll_paths64,
            redirect_dlls: Self::redirect_dlls()?,
            env_vars,
        })
    }

    fn nvidia_trace() -> Result<Self, Box<dyn Error>> {
        let current_exe_dir = Self::current_exe_dir()?;
        let trace_dir32 = current_exe_dir.join("32/trace");
        let trace_dir64 = current_exe_dir.join("trace");
        let cuda_install_lib_path =
            std::env::var("CUDA_PATH")
                .ok()
                .map(PathBuf::from)
                .map(|mut path| {
                    path.push("bin");
                    path.push("x64");
                    path
                });
        let (dll_paths32, env_vars32) = Self::collect_nvidia_libraries(
            &zluda_windows::LIBRARIES32[..],
            &trace_dir32,
            &cuda_install_lib_path,
            true,
        )?;
        let (dll_paths64, env_vars64) = Self::collect_nvidia_libraries(
            &zluda_windows::LIBRARIES64[..],
            &trace_dir64,
            &cuda_install_lib_path,
            false,
        )?;
        let mut temp_dir = std::env::temp_dir();
        temp_dir.push("zluda");
        let mut env_vars = Vec::new();
        env_vars.extend(env_vars32);
        env_vars.extend(env_vars64);
        env_vars.push(("ZLUDA_LOG_DIR", temp_dir));
        Ok(Self {
            dll_paths32,
            dll_paths64,
            redirect_dlls: Self::redirect_dlls()?,
            env_vars,
        })
    }

    fn current_exe_dir() -> Result<PathBuf, Box<dyn Error>> {
        let mut current_exe_dir = env::current_exe()?;
        current_exe_dir.pop();
        Ok(current_exe_dir)
    }

    fn redirect_dlls() -> Result<(PathBuf, PathBuf), Box<dyn Error>> {
        let current_exe_dir = Self::current_exe_dir()?;
        let mut redirect32 = current_exe_dir.clone();
        redirect32.push("32/zluda_redirect.dll");
        let mut redirect64 = current_exe_dir;
        redirect64.push("zluda_redirect.dll");
        Ok((redirect32, redirect64))
    }

    fn get_paths(
        base_dir: &PathBuf,
        libraries: &'static [LibraryInfo],
    ) -> Vec<Option<LibraryWithPath>> {
        libraries
            .iter()
            .map(|lib| {
                let detour = lib.detour.as_ref()?;
                let redirect_path = base_dir.join(detour.redirect_name);
                let injections_paths = detour
                    .inject_name
                    .iter()
                    .map(|dll| base_dir.join(dll))
                    .collect::<Vec<_>>();
                Some(LibraryWithPath {
                    library: lib,
                    redirect_path,
                    injections_paths,
                })
            })
            .collect()
    }

    fn copy_payloads_to_process(self, h_process: HANDLE) -> Result<(), Box<dyn Error>> {
        let (inject32, inject64) = self.get_inject_paths()?;
        let mut detours_block = zluda_windows::detours::pack(
            self.dll_paths32
                .iter()
                .map(|library| Some(library.as_ref()?.redirect_path.as_os_str())),
            self.dll_paths64
                .iter()
                .map(|library| Some(library.as_ref()?.redirect_path.as_os_str())),
            inject32.collect::<Vec<_>>().into_iter(),
            inject64.collect::<Vec<_>>().into_iter(),
        );
        let detours_block = bytemuck::cast_slice_mut::<_, u8>(&mut detours_block[..]);
        os_call! {
            detours_sys::DetourCopyPayloadToProcess(
                h_process.0,
                &mem::transmute(zluda_windows::detours::GUID),
                detours_block.as_mut_ptr().cast(),
                detours_block.len() as u32
            )
        };
        Ok(())
    }

    fn get_inject_paths(
        &self,
    ) -> Result<
        (
            impl Iterator<Item = &PathBuf>,
            impl Iterator<Item = &PathBuf>,
        ),
        Box<dyn Error + 'static>,
    > {
        let inject32 = std::iter::once(&self.redirect_dlls.0).chain(
            self.dll_paths32
                .iter()
                .flat_map(|library| library.iter().flat_map(|path| path.injections_paths.iter())),
        );
        let inject64 = std::iter::once(&self.redirect_dlls.1).chain(
            self.dll_paths64
                .iter()
                .flat_map(|library| library.iter().flat_map(|path| path.injections_paths.iter())),
        );
        Ok((inject32, inject64))
    }

    fn get_env_variables_block(&self) -> Result<Vec<u16>, Box<dyn Error>> {
        use std::fmt::Write;
        let mut result = widestring::U16String::new();
        let mut known_vars = FxHashSet::default();
        for (var, value) in env::vars_os() {
            write!(&mut result, "{}={}\0", var.display(), value.display())?;
            known_vars.insert(var);
        }
        if !known_vars.contains(OsStr::new("TORCH_CUDNN_V8_API_DISABLED")) {
            write!(&mut result, "TORCH_CUDNN_V8_API_DISABLED=1\0")?;
        }
        for (key, value) in self.env_vars.iter() {
            let x: &OsStr = key.as_ref();
            if known_vars.contains(x) {
                continue;
            }
            write!(&mut result, "{}={}\0", key, value.display())?;
        }
        result.push_char('\0');
        result.push_char('\0');
        Ok(result.into_vec())
    }

    fn collect_nvidia_libraries(
        libraries: &'static [LibraryInfo],
        trace_dir: &PathBuf,
        cuda_install_lib_path: &Option<PathBuf>,
        is_32bit: bool,
    ) -> Result<
        (Vec<Option<LibraryWithPath>>, Vec<(&'static str, PathBuf)>),
        Box<dyn Error + 'static>,
    > {
        fn check_single_library(
            trace_dir: &PathBuf,
            cuda_install_lib_path: &Option<PathBuf>,
            lib: &'static LibraryInfo,
            is_32bit: bool,
        ) -> Result<Option<(LibraryWithPath, &'static str, PathBuf)>, Box<dyn Error>> {
            let Some(redirect) = lib.detour.as_ref() else {
                return Ok(None);
            };
            let (mut lib_candidates, mandatory) = InjectionConfig::nvidia_path_candidates(
                cuda_install_lib_path,
                redirect,
                lib,
                is_32bit,
            );
            let path = lib_candidates.find(|p| p.exists());
            let dll_path = match (path, mandatory) {
                (None, true) => {
                    return Err(format!("DLLs {:?} not found", redirect.inject_name).into());
                }
                (None, false) => return Ok(None),
                (Some(path), _) => path,
            };
            let mut trace_path = trace_dir.clone();
            trace_path.push(redirect.redirect_name);
            let injections_paths = redirect
                .inject_name
                .iter()
                .map(|dll| trace_dir.join(dll))
                .collect::<Vec<_>>();
            Ok(Some((
                LibraryWithPath {
                    library: lib,
                    redirect_path: trace_path,
                    injections_paths,
                },
                redirect.trace_env_var,
                dll_path,
            )))
        }
        libraries.iter().try_fold(
            (Vec::new(), Vec::new()),
            |(mut dll_paths, mut env_vars), lib| {
                Ok::<_, Box<dyn Error>>(
                    match check_single_library(&trace_dir, &cuda_install_lib_path, lib, is_32bit)? {
                        Some((dll_path, env_var, trace_path)) => (
                            {
                                dll_paths.push(Some(dll_path));
                                dll_paths
                            },
                            {
                                env_vars.push((env_var, trace_path));
                                env_vars
                            },
                        ),
                        None => {
                            dll_paths.push(None);
                            (dll_paths, env_vars)
                        }
                    },
                )
            },
        )
    }

    fn nvidia_path_candidates<'a>(
        cuda_install_lib_path: &'a Option<PathBuf>,
        detour: &'static LibraryDetourInfo,
        lib: &'static LibraryInfo,
        is_32bit: bool,
    ) -> (impl Iterator<Item = PathBuf> + use<'a>, bool) {
        if lib.in_system32 {
            (
                itertools::Either::Left(if is_32bit {
                    iter::once(PathBuf::from_iter([
                        "C:\\Windows",
                        "SysWOW64",
                        detour.inject_name[0],
                    ]))
                } else {
                    iter::once(PathBuf::from_iter([
                        "C:\\Windows",
                        "System32",
                        detour.inject_name[0],
                    ]))
                }),
                true,
            )
        } else {
            (
                itertools::Either::Right(
                    cuda_install_lib_path
                        .as_ref()
                        .into_iter()
                        .flat_map(|root| detour.inject_name.iter().map(|dll| root.join(dll))),
                ),
                false,
            )
        }
    }
}
