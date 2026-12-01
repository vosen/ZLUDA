#![cfg(windows)]
use std::{env, path::PathBuf, process::Command};

#[test]
fn direct() {
    run_process_and_check_for_zluda_trace(&["exe_direct.exe"])
}

#[test]
fn library() {
    run_process_and_check_for_zluda_trace(&["exe_library.exe"])
}

#[test]
fn direct_library() {
    run_process_and_check_for_zluda_trace(&["exe_direct.exe", "exe_library.exe"])
}
#[test]
fn library_direct() {
    run_process_and_check_for_zluda_trace(&["exe_library.exe", "exe_direct.exe"])
}

fn run_process_and_check_for_zluda_trace(names: &[&'static str]) {
    let zluda_with_exe = PathBuf::from(env!("CARGO_BIN_EXE_zluda"));
    let helpers_dir = env!("HELPERS_OUT_DIR");
    let names = names
        .into_iter()
        .map(|name| format!("{}{}{}", helpers_dir, std::path::MAIN_SEPARATOR, name))
        .collect::<Vec<_>>();
    let mut test_cmd = Command::new(&zluda_with_exe);
    let test_cmd = test_cmd.arg("--").args(&names[..]);
    let test_output = test_cmd.output().unwrap();
    assert!(test_output.status.success());
}
