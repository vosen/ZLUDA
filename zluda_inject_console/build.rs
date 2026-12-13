use std::{
    env::{self, VarError},
    fs::{self, DirEntry},
    io,
    path::{self, PathBuf},
    process::Command,
};

const TARGET_32BIT: &str = "i686-pc-windows-msvc";

fn main() -> Result<(), VarError> {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return Ok(());
    }
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("PROFILE")? != "debug" {
        return Ok(());
    }
    let rustc_exe = env::var("RUSTC")?;
    let out_dir = env::var("OUT_DIR")?;
    let opt_level = env::var("OPT_LEVEL")?;
    let mut helpers_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    helpers_dir.push("tests");
    helpers_dir.push("helpers");
    let helpers_dir_as_string = helpers_dir.to_string_lossy();
    println!("cargo:rerun-if-changed={}", helpers_dir_as_string);
    let target = env::var("TARGET")?;
    compile_helpers(
        &rustc_exe,
        &target,
        &opt_level,
        &helpers_dir_as_string,
        &out_dir,
    );
    let out_dir_32 = PathBuf::from(&out_dir).join("32");
    let out_dir_32 = out_dir_32.to_string_lossy().to_string();
    compile_helpers(
        &rustc_exe,
        TARGET_32BIT,
        &opt_level,
        &helpers_dir_as_string,
        &out_dir_32,
    );
    println!("cargo:rustc-env=HELPERS_OUT_DIR={}", &out_dir);
    println!("cargo:rustc-env=HELPERS_OUT_DIR32={}", &out_dir_32);
    Ok(())
}

fn compile_helpers(
    rustc_exe: &str,
    target: &str,
    opt_level: &str,
    helpers_dir: &str,
    out_dir: &str,
) {
    for rust_file in fs::read_dir(helpers_dir)
        .unwrap()
        .filter_map(|entry| rust_file(entry))
    {
        let full_file_path = format!("{}{}{}", helpers_dir, path::MAIN_SEPARATOR, rust_file);
        let mut rustc_cmd = Command::new(rustc_exe);
        rustc_cmd
            .arg(format!("-Lnative={}", helpers_dir))
            .arg("-g")
            .arg("--edition")
            .arg("2021")
            .arg("-C")
            .arg(format!("opt-level={}", opt_level))
            .arg("-L")
            .arg(format!("{}", out_dir))
            .arg("--out-dir")
            .arg(format!("{}", out_dir))
            .arg("--target")
            .arg(format!("{}", target))
            .arg(full_file_path);
        if !rustc_cmd.status().unwrap().success() {
            if target == TARGET_32BIT {
                println!(
                    "cargo::warning=Failed to compile {} for {}. This will make some tests fail. Try: `rustup target add {}`",
                    rust_file, target, target
                );
            } else {
                panic!("Failed to compile {}", rust_file);
            }
        }
    }
}

fn rust_file(entry: io::Result<DirEntry>) -> Option<String> {
    entry.ok().and_then(|e| {
        let os_file_name = e.file_name();
        let file_name = os_file_name.to_string_lossy();
        let is_file = e.file_type().ok().map(|t| t.is_file()).unwrap_or(false);
        let is_exe = file_name.starts_with("exe_");
        let is_lib = file_name.starts_with("lib_");
        if is_file && (is_exe || is_lib) && file_name.ends_with(".rs") {
            Some(file_name.to_string())
        } else {
            None
        }
    })
}
