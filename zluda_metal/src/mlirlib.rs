//! The device code of the CUDA libraries implemented here (cuBLAS `src/blas.rs`, cuFFT `src/fft.rs`, cuRAND
//! `src/rand.rs`, cuSPARSE `src/sparse.rs`; cuSOLVER `src/solver.rs` is built on the BLAS kernels): each library's
//! kernels are written in MLIR's GPU dialect by a generator (`LIB/gen_kernels.py`, helpers in `mlir/mlirgen.py`)
//! and compiled by the LLVM fork's MLIR, GPU -> AIR (convert-gpu-to-air) -> AGX object (gpu-module-to-binary with
//! `#air.target<chip = "agx-g14c">`), see `mlir/build.sh` and build.rs. They run on the AGX backend
//! (`ZLUDA_METAL_BACKEND=agx`).
//!
//! An MLIR kernel takes each pointer and each scalar as one argument, in order ([`agx::Arg`]): a memref is a bare
//! device pointer (use-bare-ptr-memref-call-conv), a scalar its own bytes.
use crate::agx::{self, Arg};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// One library's AGX object, loaded when its first kernel is asked for
pub struct DevLib {
    pub name: &'static str,
    pub object: &'static [u8],
    lib: OnceLock<Result<agx::Library, String>>,
    kernels: OnceLock<Mutex<HashMap<String, agx::Kernel>>>,
}

impl DevLib {
    pub const fn new(name: &'static str, object: &'static [u8]) -> DevLib {
        DevLib { name, object, lib: OnceLock::new(), kernels: OnceLock::new() }
    }

    /// Loads the object (an error if the AGX backend is not in use)
    pub fn load(&self) -> Result<&agx::Library, String> {
        if !crate::backend::use_agx() {
            return Err(format!("{} needs ZLUDA_METAL_BACKEND=agx", self.name));
        }
        self.lib
            .get_or_init(|| agx::Library::from_object(self.object))
            .as_ref()
            .map_err(|e| format!("cannot load the {} kernels: {e}", self.name))
    }

    pub fn kernel(&self, name: &str) -> Result<agx::Kernel, String> {
        let c = self.kernels.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(k) = c.lock().unwrap().get(name) {
            return Ok(k.clone());
        }
        let k = self.load()?.kernel(name)?;
        c.lock().unwrap().insert(name.to_string(), k.clone());
        Ok(k)
    }

    /// Runs `name` to completion. A fault of the kernel is the context's sticky error (reported by the next CUDA
    /// call, as for an asynchronous launch) and `Err(Fault::Sticky)` from then on; `Err(Fault::Launch)` is an
    /// error of the launch itself.
    pub fn launch(&self, name: &str, grid: [u32; 3], block: [u32; 3], args: &[Arg]) -> Result<(), Fault> {
        if crate::cuda::current_sticky() != 0 {
            return Err(Fault::Sticky);
        }
        if grid.contains(&0) {
            return Ok(());
        }
        let k = self.kernel(name).map_err(Fault::Launch)?;
        let threads = block.iter().product::<u32>();
        if threads > max_block(&k) {
            // the device cannot hold the workgroup (its registers): not run, as Metal would refuse the pipeline
            return Err(Fault::Launch(format!("{}: {name}: {threads} threads exceed the kernel's limit {}", self.name,
                                             max_block(&k))));
        }
        match crate::cuda::launch_result(k.launch_args(grid, block, args, 0)) {
            0 => Ok(()),
            e => Err(Fault::Launch(format!("{}: {name}: launch failed ({e})", self.name))),
        }
    }
}

/// The largest workgroup (threads, a multiple of 32) the kernel's registers and threadgroup memory allow
pub fn max_block(k: &agx::Kernel) -> u32 {
    let mut t = 1024;
    while t > 32 && agx::occupancy(k, t, k.static_shared() as u32).0 == 0 {
        t -= 32;
    }
    t
}

impl DevLib {
    /// [`max_block`] of `name` (32 if it cannot be loaded: the launch reports that)
    pub fn max_block(&self, name: &str) -> u32 {
        self.kernel(name).map_or(32, |k| max_block(&k))
    }
}

#[derive(Debug)]
pub enum Fault {
    /// the context has a sticky error (a kernel faulted)
    Sticky,
    Launch(String),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Fault::Sticky => write!(f, "the context has a sticky error"),
            Fault::Launch(s) => write!(f, "{s}"),
        }
    }
}

/// `ZLUDA_LIB_TRACE` (or a library's own `ZLUDA_BLAS_TRACE`): print why a library call fails
pub fn trace(lib: &str, msg: impl std::fmt::Display) {
    if std::env::var_os("ZLUDA_LIB_TRACE").is_some() {
        eprintln!("[zluda {lib}] {msg}");
    }
}

// --------------------------------------------------------------------------------------------- kernel arguments

pub fn i32a(v: i32) -> Arg<'static> {
    Arg::Value(v.to_le_bytes().to_vec())
}
pub fn u32a(v: u32) -> Arg<'static> {
    Arg::Value(v.to_le_bytes().to_vec())
}
pub fn i64a(v: i64) -> Arg<'static> {
    Arg::Value(v.to_le_bytes().to_vec())
}
pub fn f32a(v: f32) -> Arg<'static> {
    Arg::Value(v.to_le_bytes().to_vec())
}
pub fn f64a(v: f64) -> Arg<'static> {
    Arg::Value(v.to_le_bytes().to_vec())
}
pub fn ptr(v: u64) -> Arg<'static> {
    Arg::Addr(v)
}

/// Blocks of `block` threads for `n` elements (kernels loop over the rest: grid-stride)
pub fn grid1(n: u64, block: u32) -> u32 {
    n.max(1).div_ceil(block as u64).clamp(1, 1024) as u32
}

// ------------------------------------------------------------------------------------------------ device memory

/// A device buffer, freed on drop
pub struct Tmp(pub u64);
impl Tmp {
    pub fn new(bytes: u64) -> Result<Tmp, String> {
        agx::alloc(bytes.max(16)).map(Tmp)
    }
    /// A buffer holding `data`
    pub fn with<T: Copy>(data: &[T]) -> Result<Tmp, String> {
        let t = Tmp::new(std::mem::size_of_val(data) as u64)?;
        unsafe { write_slice(t.0, data) }.ok_or("device buffer is not mapped")?;
        Ok(t)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        agx::free(self.0);
    }
}

/// Whether [addr, addr + bytes) is device memory (or host memory the device can access)
pub fn valid(addr: u64, bytes: u64) -> bool {
    if bytes == 0 {
        return true;
    }
    match agx::range(addr) {
        Some((b, n)) => addr - b + bytes <= n,
        None => false,
    }
}

pub unsafe fn read<T: Copy>(addr: u64) -> Option<T> {
    let (p, n) = agx::host_pointer(addr)?;
    ((n as usize) >= std::mem::size_of::<T>()).then(|| std::ptr::read_unaligned(p as *const T))
}

pub unsafe fn write<T: Copy>(addr: u64, v: T) -> Option<()> {
    let (p, n) = agx::host_pointer(addr)?;
    ((n as usize) >= std::mem::size_of::<T>()).then(|| std::ptr::write_unaligned(p as *mut T, v))
}

/// `n` elements of device memory
pub unsafe fn read_slice<T: Copy + Default>(addr: u64, n: usize) -> Option<Vec<T>> {
    if n == 0 {
        return Some(vec![]);
    }
    let (p, len) = agx::host_pointer(addr)?;
    if (len as usize) < n * std::mem::size_of::<T>() {
        return None;
    }
    let mut v = vec![T::default(); n];
    std::ptr::copy_nonoverlapping(p as *const u8, v.as_mut_ptr() as *mut u8, n * std::mem::size_of::<T>());
    Some(v)
}

pub unsafe fn write_slice<T: Copy>(addr: u64, data: &[T]) -> Option<()> {
    if data.is_empty() {
        return Some(());
    }
    let (p, len) = agx::host_pointer(addr)?;
    if (len as usize) < std::mem::size_of_val(data) {
        return None;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr() as *const u8, p, std::mem::size_of_val(data));
    Some(())
}
