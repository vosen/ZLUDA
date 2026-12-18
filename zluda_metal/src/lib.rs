//! ZLUDA on Metal: a PTX -> AIR -> metallib compiler and a CUDA driver API
//! implementation on top of metal-cpp.
//!
//! Build with `ZLUDA_SYSTEM_LLVM_CONFIG=llvm-config-18 cargo build -p zluda_metal`;
//! the resulting `libzluda_metal.so` (or `.dylib`) exports the CUDA driver API
//! and can be used as `libcuda.so.1`.
pub mod agx;
pub mod blas;
pub mod fft;
pub mod sparse;
pub mod rand;
pub mod dnn;
pub mod blaslt;
pub mod nvml;
pub mod mlirlib;
pub mod solver;
mod backend;
mod remote;
pub mod compile;
pub mod cuda;
pub mod device_rt;
mod ffi;
