#![cfg(windows)]
use std::{env, path::PathBuf, process::Command, sync::OnceLock};

#[test]
fn direct() {
    run_process_and_check_for_zluda_trace(&[Helper::Direct64])
}

#[test]
fn library() {
    run_process_and_check_for_zluda_trace(&[Helper::Library64])
}

#[test]
#[ignore = "32-bit"]
fn direct32() {
    run_process_and_check_for_zluda_trace(&[Helper::Direct32])
}

#[test]
#[ignore = "32-bit"]
fn library32() {
    run_process_and_check_for_zluda_trace(&[Helper::Library32])
}

#[test]
#[ignore = "32-bit"]
fn direct_library_direct32_library32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct64,
        Helper::Library64,
        Helper::Direct32,
        Helper::Library32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct_library_library32_direct32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct64,
        Helper::Library64,
        Helper::Library32,
        Helper::Direct32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct_direct32_library_library32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct64,
        Helper::Direct32,
        Helper::Library64,
        Helper::Library32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct_direct32_library32_library() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct64,
        Helper::Direct32,
        Helper::Library32,
        Helper::Library64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct_library32_library_direct32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct64,
        Helper::Library32,
        Helper::Library64,
        Helper::Direct32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct_library32_direct32_library() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct64,
        Helper::Library32,
        Helper::Direct32,
        Helper::Library64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library_direct_direct32_library32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library64,
        Helper::Direct64,
        Helper::Direct32,
        Helper::Library32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library_direct_library32_direct32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library64,
        Helper::Direct64,
        Helper::Library32,
        Helper::Direct32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library_direct32_direct_library32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library64,
        Helper::Direct32,
        Helper::Direct64,
        Helper::Library32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library_direct32_library32_direct() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library64,
        Helper::Direct32,
        Helper::Library32,
        Helper::Direct64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library_library32_direct_direct32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library64,
        Helper::Library32,
        Helper::Direct64,
        Helper::Direct32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library_library32_direct32_direct() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library64,
        Helper::Library32,
        Helper::Direct32,
        Helper::Direct64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct32_direct_library_library32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct32,
        Helper::Direct64,
        Helper::Library64,
        Helper::Library32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct32_direct_library32_library() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct32,
        Helper::Direct64,
        Helper::Library32,
        Helper::Library64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct32_library_direct_library32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct32,
        Helper::Library64,
        Helper::Direct64,
        Helper::Library32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct32_library_library32_direct() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct32,
        Helper::Library64,
        Helper::Library32,
        Helper::Direct64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct32_library32_direct_library() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct32,
        Helper::Library32,
        Helper::Direct64,
        Helper::Library64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn direct32_library32_library_direct() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Direct32,
        Helper::Library32,
        Helper::Library64,
        Helper::Direct64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library32_direct_library_direct32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library32,
        Helper::Direct64,
        Helper::Library64,
        Helper::Direct32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library32_direct_direct32_library() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library32,
        Helper::Direct64,
        Helper::Direct32,
        Helper::Library64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library32_library_direct_direct32() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library32,
        Helper::Library64,
        Helper::Direct64,
        Helper::Direct32,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library32_library_direct32_direct() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library32,
        Helper::Library64,
        Helper::Direct32,
        Helper::Direct64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library32_direct32_direct_library() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library32,
        Helper::Direct32,
        Helper::Direct64,
        Helper::Library64,
    ])
}

#[test]
#[ignore = "32-bit"]
fn library32_direct32_library_direct() {
    run_process_and_check_for_zluda_trace(&[
        Helper::Library32,
        Helper::Direct32,
        Helper::Library64,
        Helper::Direct64,
    ])
}

#[derive(Clone, Copy)]
enum Helper {
    Direct64,
    Library64,
    Direct32,
    Library32,
}

impl Helper {
    fn exe_and_is_32bit(self) -> (&'static str, bool) {
        match self {
            Helper::Direct64 => ("exe_direct.exe", false),
            Helper::Library64 => ("exe_library.exe", false),
            Helper::Direct32 => ("exe_direct.exe", true),
            Helper::Library32 => ("exe_library.exe", true),
        }
    }
}

fn run_process_and_check_for_zluda_trace(helpers: &[Helper]) {
    let zluda_with_exe = PathBuf::from(env!("CARGO_BIN_EXE_zluda"));
    let entries = helpers
        .into_iter()
        .map(|helper| helper.exe_and_is_32bit())
        .collect::<Vec<_>>();
    if entries.iter().any(|(_, is_32bit)| *is_32bit) {
        setup_32bit_environment(zluda_with_exe.parent().unwrap());
    }
    let names = entries
        .into_iter()
        .map(|(name, is_32bit)| {
            let helpers_dir = if is_32bit {
                env!("HELPERS_OUT_DIR32")
            } else {
                env!("HELPERS_OUT_DIR")
            };
            format!("{}{}{}", helpers_dir, std::path::MAIN_SEPARATOR, name)
        })
        .collect::<Vec<_>>();
    let mut test_cmd = Command::new(&zluda_with_exe);
    let test_cmd = test_cmd.arg("--").args(&names[..]);
    let test_output = test_cmd.output().unwrap();
    assert!(test_output.status.success());
}

static SETUP_32BIT_TESTS: OnceLock<Result<(), Box<dyn std::error::Error + Sync + Send>>> =
    OnceLock::new();

fn setup_32bit_environment(
    zluda_bin_dir: &std::path::Path,
) -> &'static Result<(), Box<dyn std::error::Error + Sync + Send>> {
    SETUP_32BIT_TESTS.get_or_init(|| -> Result<(), Box<dyn std::error::Error + Sync + Send>> {
        let target_dir = zluda_bin_dir
            .parent()
            .ok_or_else(|| format!("Wrong path {}", zluda_bin_dir.display()))?;
        let zluda64_server = zluda_bin_dir.join("zluda64_server.exe");
        if !zluda64_server.try_exists()? {
            panic!(
                "Missing {}. 32-bit tests require 32-bit ZLUDA. Build with `cargo xtask --target=i686-pc-windows-msvc`",
                zluda64_server.display()
            );
        }
        let sources_dir = target_dir.join("i686-pc-windows-msvc").join("debug");
        let binaries_32_dir = zluda_bin_dir.join("32");
        std::fs::create_dir_all(&binaries_32_dir)?;
        let sources = ["nvcuda.dll", "zluda_redirect.dll", "nvapi.dll"];
        for dll in sources {
            let source_path = sources_dir.join(dll);
            if !source_path.try_exists()? {
                panic!(
                    "Missing {}. 32-bit tests require 32-bit ZLUDA. Build with `cargo xtask --target=i686-pc-windows-msvc`",
                    source_path.display()
                );
            }
            std::fs::copy(&source_path, binaries_32_dir.join(dll))?;
        }
        Ok(())
    })
}
