use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let clang = env::var("ZLUDA_METAL_CLANG").unwrap_or_else(|_| "clang++".to_string());
    let llvm_config =
        env::var("ZLUDA_SYSTEM_LLVM_CONFIG").unwrap_or_else(|_| "llvm-config".to_string());
    println!("cargo:rerun-if-env-changed=ZLUDA_METAL_CLANG");
    println!("cargo:rerun-if-env-changed=ZLUDA_SYSTEM_LLVM_CONFIG");

    // 1. The Metal flavour of the PTX helper library, compiled with upstream clang
    let impl_src = "../ptx/lib/zluda_ptx_metal_impl.cpp";
    println!("cargo:rerun-if-changed={impl_src}");
    println!("cargo:rerun-if-changed=../ptx/lib/metal_impl");
    let impl_bc = out.join("zluda_ptx_metal_impl.bc");
    let status = Command::new(&clang)
        .args([
            "-std=c++17",
            "--target=amdgcn-amd-amdhsa",
            "-nogpulib",
            "-O2",
            "-ffreestanding",
            "-fno-exceptions",
            "-fno-rtti",
            // PTX memory is untyped: no type-based alias metadata from the helpers' C++ types
            "-fno-strict-aliasing",
            "-emit-llvm",
            "-c",
            impl_src,
            "-o",
        ])
        .arg(&impl_bc)
        .status()
        .expect("failed to run clang to build zluda_ptx_metal_impl.bc");
    assert!(status.success(), "clang failed on {impl_src}");

    // 2. AIR lowering + metallib container (C++, LLVM)
    let cxxflags = Command::new(&llvm_config)
        .arg("--cxxflags")
        .output()
        .expect("llvm-config --cxxflags failed");
    let cxxflags = String::from_utf8(cxxflags.stdout).unwrap();
    let mut cc = cc::Build::new();
    cc.cpp(true).compiler(&clang);
    for flag in cxxflags.split_whitespace() {
        if !flag.starts_with("-std=") && flag != "-fno-exceptions" {
            cc.flag(flag);
        }
    }
    cc.flag("-std=c++17")
        .flag("-fexceptions")
        .flag("-Wno-unused-parameter");
    for f in ["cpp/air_lower.cpp", "cpp/metallib.cpp"] {
        cc.file(f);
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rerun-if-changed=cpp/air_lower.h");
    println!("cargo:rerun-if-changed=cpp/metallib.h");
    println!("cargo:rerun-if-changed=cpp/sha256.h");
    cc.compile("zluda_metal_compiler");

    // 3. metal-cpp runtime backend (+ the Linux test shim when not on Apple)
    let metal_cpp = find_metal_cpp();
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let apple = target_os == "macos" || target_os == "ios";
    let mut backend = cc::Build::new();
    backend
        .cpp(true)
        .compiler(&clang)
        .flag("-std=c++17")
        .flag("-fblocks");
    backend
        .flag("-Wno-unused-parameter")
        .flag("-Wno-ignored-attributes");
    if !apple {
        backend.include("linux_shim/include");
    }
    backend.include(&metal_cpp).file("cpp/metal_backend.cpp");
    println!("cargo:rerun-if-changed=cpp/metal_backend.cpp");
    println!("cargo:rerun-if-changed=cpp/metal_backend.h");
    if !apple {
        for f in [
            "linux_shim/objc_runtime.cpp",
            "linux_shim/foundation.cpp",
            "linux_shim/swmetal.cpp",
        ] {
            backend.file(f);
            println!("cargo:rerun-if-changed={f}");
        }
        println!("cargo:rerun-if-changed=linux_shim");
    }
    backend.compile("zluda_metal_backend");
    if apple {
        println!("cargo:rustc-link-lib=framework=Metal");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=objc");
    } else {
        // software device executor (uses LLVM's ORC JIT)
        let mut exec = cc::Build::new();
        exec.cpp(true).compiler(&clang);
        for flag in cxxflags.split_whitespace() {
            if !flag.starts_with("-std=") && flag != "-fno-exceptions" {
                exec.flag(flag);
            }
        }
        exec.flag("-std=c++17")
            .flag("-fexceptions")
            .flag("-Wno-unused-parameter");
        exec.include("linux_shim/include")
            .file("linux_shim/sw_exec.cpp");
        exec.compile("zluda_metal_swexec");
    }

    // 3. cuBLAS's device code (src/blas.rs): blas/gen_kernels.py's MLIR, compiled by the LLVM fork's MLIR (GPU ->
    //    AIR -> AGX object). Without mlir-opt (ZLUDA_MLIR_OPT, or a sibling llvm-project build) the checked-in
    //    object blas/zluda_blas.agx.o (blas/build.sh writes it) is used.
    build_blas(&out);
    // 4. cuFFT's device code (src/fft.rs): fft/gen_kernels.py's MLIR, the same way (fft/zluda_fft.agx.o without MLIR)
    build_mlir_kernels(&out, "fft", "zluda_fft.agx.o");
    // 5. cuSPARSE's (src/sparse.rs)
    build_mlir_kernels(&out, "sparse", "zluda_sparse.agx.o");
    // 6. cuRAND's (src/rand.rs)
    build_mlir_kernels(&out, "rand", "zluda_rand.agx.o");
    // 7. cuSOLVER's (src/solver.rs; it also runs the cuBLAS kernels)
    build_mlir_kernels(&out, "solver", "zluda_solver.agx.o");
    // 8. cuDNN's (src/dnn.rs)
    build_mlir_kernels(&out, "dnn", "zluda_dnn.agx.o");
}

fn build_mlir_kernels(out: &std::path::Path, dir: &str, obj: &str) {
    println!("cargo:rerun-if-changed={dir}/gen_kernels.py");
    println!("cargo:rerun-if-changed={dir}/gen_extra.py");
    println!("cargo:rerun-if-changed={dir}/build.sh");
    println!("cargo:rerun-if-changed={dir}/{obj}");
    let dst = out.join(obj);
    let mlir_opt = env::var("ZLUDA_MLIR_OPT").ok().map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from("../../llvm-project/build/bin/mlir-opt")
    });
    if mlir_opt.exists() {
        let status = Command::new("sh")
            .arg(format!("{dir}/build.sh"))
            .arg(&dst)
            .env("MLIR_OPT", &mlir_opt)
            .status()
            .unwrap_or_else(|_| panic!("failed to run {dir}/build.sh"));
        if status.success() {
            return;
        }
        println!("cargo:warning={dir}/build.sh failed: using the checked-in {dir}/{obj}");
    }
    std::fs::copy(format!("{dir}/{obj}"), &dst).unwrap_or_else(|_| panic!("{dir}/{obj}"));
}

fn build_blas(out: &std::path::Path) {
    println!("cargo:rerun-if-env-changed=ZLUDA_MLIR_OPT");
    println!("cargo:rerun-if-changed=blas/gen_kernels.py");
    println!("cargo:rerun-if-changed=blas/build.sh");
    println!("cargo:rerun-if-changed=blas/zluda_blas.agx.o");
    let dst = out.join("zluda_blas.agx.o");
    let mlir_opt = env::var("ZLUDA_MLIR_OPT").ok().map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from("../../llvm-project/build/bin/mlir-opt")
    });
    if mlir_opt.exists() {
        let status = Command::new("sh")
            .arg("blas/build.sh")
            .arg(&dst)
            .env("MLIR_OPT", &mlir_opt)
            .status()
            .expect("failed to run blas/build.sh");
        if status.success() {
            return;
        }
        println!("cargo:warning=blas/build.sh failed: using the checked-in blas/zluda_blas.agx.o");
    }
    std::fs::copy("blas/zluda_blas.agx.o", &dst).expect("blas/zluda_blas.agx.o");
}

fn find_metal_cpp() -> PathBuf {
    println!("cargo:rerun-if-env-changed=METAL_CPP_DIR");
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let candidates = [
        env::var("METAL_CPP_DIR").ok().map(PathBuf::from),
        Some(manifest.join("../ext/metal-cpp")),
        Some(manifest.join("../../metal-cpp")),
    ];
    for c in candidates.into_iter().flatten() {
        if c.join("Metal/Metal.hpp").exists() {
            return c;
        }
    }
    panic!(
        "metal-cpp not found: set METAL_CPP_DIR to a checkout of metal-cpp \
         (https://developer.apple.com/metal/cpp/)"
    );
}
