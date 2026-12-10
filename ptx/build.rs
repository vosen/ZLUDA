use std::fs::File;
use std::io::Read;

fn main() {
    let bc_path = "lib/zluda_ptx_impl.bc";
    let bc_constrained_path = "lib/zluda_ptx_impl_constrained.bc";
    println!("cargo:rerun-if-changed={}", bc_path);
    println!("cargo:rerun-if-changed={}", bc_constrained_path);
    check_lfs_file(bc_path);
    check_lfs_file(bc_constrained_path);
}

fn check_lfs_file(bc_path: &str) {
    let mut magic = [0u8; 2];
    File::open(bc_path)
        .unwrap_or_else(|e| panic!("Failed to open {}: {}", bc_path, e))
        .read_exact(&mut magic)
        .unwrap_or_else(|e| panic!("Failed to read {}: {}", bc_path, e));
    // (a warning, not an error: the Metal route (zluda_metal) does not use these AMD bitcode files, and a checkout
    // without git-lfs builds it)
    if &magic != b"BC" {
        println!(
            "cargo:warning={} is a git lfs stub and not the actual file: run `git lfs pull` before using the AMD route",
            bc_path
        );
    }
}
