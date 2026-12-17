//! The rest of cuBLASLt's helper API: descriptors built in the caller's opaque storage (the *Init functions),
//! the library-wide settings, cublasLtMatmulAlgoGetHeuristicForStream, and the emulation descriptor.
//!
//! The *Init functions write our descriptor into the caller's cublasLt*Opaque_t (sizes from CUDA.jl's bindings:
//! MatmulDesc 256 bytes, MatrixLayout 112, MatmulPreference 96, MatrixTransformDesc 64, EmulationDesc 64); our
//! structures hold no allocations, so such a descriptor needs no Destroy (and must not be passed to one).

use super::*;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// cublasLtEmulationDesc: the attributes as set. Matmul computes in the compute type itself and never emulates, so
/// none has an effect.
pub struct EmulationDesc {
    attrs: [i64; 6],
}
pub type cublasLtEmulationDesc_t = *mut EmulationDesc;

/// An emulation descriptor attribute's width in bytes: strategy, special values mask, mantissa control, the two
/// bit counts and the offset (32-bit), the device pointer for the bit count used (64-bit)
fn emulation_width(attr: u32) -> Result<usize, cublasStatus_t> {
    match attr {
        0..=4 => Ok(4),
        5 => Ok(8),
        _ => Err(CUBLAS_STATUS_INVALID_VALUE),
    }
}

/// Writes `v` into the caller's storage of `size` bytes, if it fits
unsafe fn init_in_place<T>(p: *mut T, size: usize, v: T) -> R {
    if p.is_null() || size < std::mem::size_of::<T>() || (p as usize) % std::mem::align_of::<T>() != 0 {
        return Err(CUBLAS_STATUS_INVALID_VALUE);
    }
    std::ptr::write(p, v);
    Ok(())
}

fn new_matmul_desc(compute: c_int, scale: u32) -> MatmulDesc {
    MatmulDesc { compute, scale, pointer_mode: 0, ta: OP_N, tb: OP_N, epilogue: EPI_DEFAULT, bias: 0, bias_stride: 0 }
}

fn new_layout(ty: u32, rows: u64, cols: u64, ld: i64) -> Result<Layout, cublasStatus_t> {
    type_name(ty).ok_or(CUBLAS_STATUS_NOT_SUPPORTED)?;
    Ok(Layout { ty, order: ORDER_COL, rows, cols, ld, batch: 1, stride: 0 })
}

/// The heuristics cache's capacity as set (nothing is cached: there is one algorithm)
static CACHE_CAPACITY: AtomicUsize = AtomicUsize::new(8192);
/// The CPU instruction mask as set (the host code has no instruction-set dispatch)
static CPU_MASK: AtomicU32 = AtomicU32::new(0);

// the opaque descriptor sizes (bytes), as in CUDA.jl's open-source bindings (MIT,
// lib/cublas/src/libcublasLt.jl; the matmul descriptor's 256 also in this repository's cuda_types); see
// zluda_metal/PROVENANCE.md
const MATMUL_DESC_OPAQUE: usize = 256;
const LAYOUT_OPAQUE: usize = 112;
const PREFERENCE_OPAQUE: usize = 96;
const TRANSFORM_OPAQUE: usize = 64;
const EMULATION_OPAQUE: usize = 64;

// the descriptors fit the storage the *Init functions are given
const _: () = assert!(std::mem::size_of::<MatmulDesc>() <= MATMUL_DESC_OPAQUE);
const _: () = assert!(std::mem::size_of::<Layout>() <= LAYOUT_OPAQUE);
const _: () = assert!(std::mem::size_of::<Preference>() <= PREFERENCE_OPAQUE);
const _: () = assert!(std::mem::size_of::<TransformDesc>() <= TRANSFORM_OPAQUE);
const _: () = assert!(std::mem::size_of::<EmulationDesc>() <= EMULATION_OPAQUE);

entry! {
    // libraryPropertyType: major, minor, patch of the version cublasLtGetVersion reports (12.4.0)
    fn cublasLtGetProperty(kind: c_int, value: *mut c_int) {
        if value.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *value = match kind {
            0 => 12,
            1 => 4,
            2 => 0,
            _ => return Err(CUBLAS_STATUS_INVALID_VALUE),
        };
        Ok(())
    }
    fn cublasLtHeuristicsCacheGetCapacity(capacity: *mut usize) {
        if capacity.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *capacity = CACHE_CAPACITY.load(Ordering::Relaxed);
        Ok(())
    }
    fn cublasLtHeuristicsCacheSetCapacity(capacity: usize) {
        CACHE_CAPACITY.store(capacity, Ordering::Relaxed);
        Ok(())
    }
    fn cublasLtMatmulAlgoGetHeuristicForStream(h: cublasLtHandle_t, desc: cublasLtMatmulDesc_t,
                                               a: cublasLtMatrixLayout_t, b: cublasLtMatrixLayout_t,
                                               c: cublasLtMatrixLayout_t, d: cublasLtMatrixLayout_t,
                                               _pref: cublasLtMatmulPreference_t, requested: c_int,
                                               results: *mut HeuristicResult, count: *mut c_int, _stream: *mut c_void) {
        heuristic(h, desc, [a, b, c, d], requested, results, count)
    }

    fn cublasLtMatmulDescInit_internal(d: cublasLtMatmulDesc_t, size: usize, compute: c_int, scale: u32) {
        init_in_place(d, size, new_matmul_desc(compute, scale))
    }
    fn cublasLtMatmulDescInit(d: cublasLtMatmulDesc_t, compute: c_int, scale: u32) {
        init_in_place(d, MATMUL_DESC_OPAQUE, new_matmul_desc(compute, scale))
    }
    fn cublasLtMatrixLayoutInit_internal(l: cublasLtMatrixLayout_t, size: usize, ty: u32, rows: u64, cols: u64,
                                         ld: i64) {
        init_in_place(l, size, new_layout(ty, rows, cols, ld)?)
    }
    fn cublasLtMatrixLayoutInit(l: cublasLtMatrixLayout_t, ty: u32, rows: u64, cols: u64, ld: i64) {
        init_in_place(l, LAYOUT_OPAQUE, new_layout(ty, rows, cols, ld)?)
    }
    fn cublasLtMatmulPreferenceInit_internal(p: cublasLtMatmulPreference_t, size: usize) {
        init_in_place(p, size, Preference { attrs: [0; 12] })
    }
    fn cublasLtMatmulPreferenceInit(p: cublasLtMatmulPreference_t) {
        init_in_place(p, PREFERENCE_OPAQUE, Preference { attrs: [0; 12] })
    }
    fn cublasLtMatrixTransformDescInit(d: cublasLtMatrixTransformDesc_t, scale: u32) {
        init_in_place(d, TRANSFORM_OPAQUE, TransformDesc { scale, pointer_mode: 0, ta: OP_N, tb: OP_N })
    }

    // grouped layouts (a different shape per group) are not supported by Matmul
    fn cublasLtGroupedMatrixLayoutCreate(_l: *mut cublasLtMatrixLayout_t, _ty: u32, _groups: c_int,
                                         _rows: *const c_void, _cols: *const c_void, _ld: *const c_void) {
        Err(CUBLAS_STATUS_NOT_SUPPORTED)
    }
    fn cublasLtGroupedMatrixLayoutInit_internal(_l: cublasLtMatrixLayout_t, _size: usize, _ty: u32, _groups: c_int,
                                                _rows: *const c_void, _cols: *const c_void, _ld: *const c_void) {
        Err(CUBLAS_STATUS_NOT_SUPPORTED)
    }
    fn cublasLtGroupedMatrixLayoutInit(_l: cublasLtMatrixLayout_t, _ty: u32, _groups: c_int, _rows: *const c_void,
                                       _cols: *const c_void, _ld: *const c_void) {
        Err(CUBLAS_STATUS_NOT_SUPPORTED)
    }

    fn cublasLtEmulationDescCreate(d: *mut cublasLtEmulationDesc_t) {
        if d.is_null() {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        *d = Box::into_raw(Box::new(EmulationDesc { attrs: [0; 6] }));
        Ok(())
    }
    fn cublasLtEmulationDescInit_internal(d: cublasLtEmulationDesc_t, size: usize) {
        init_in_place(d, size, EmulationDesc { attrs: [0; 6] })
    }
    fn cublasLtEmulationDescInit(d: cublasLtEmulationDesc_t) {
        init_in_place(d, EMULATION_OPAQUE, EmulationDesc { attrs: [0; 6] })
    }
    fn cublasLtEmulationDescDestroy(d: cublasLtEmulationDesc_t) {
        if !d.is_null() {
            drop(Box::from_raw(d));
        }
        Ok(())
    }
    fn cublasLtEmulationDescSetAttribute(d: cublasLtEmulationDesc_t, attr: u32, buf: *const c_void, size: usize) {
        let d = d.as_mut().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let w = emulation_width(attr)?;
        if size != w {
            return Err(CUBLAS_STATUS_INVALID_VALUE);
        }
        d.attrs[attr as usize] = read_attr(buf, size)?;
        Ok(())
    }
    fn cublasLtEmulationDescGetAttribute(d: cublasLtEmulationDesc_t, attr: u32, buf: *mut c_void, size: usize,
                                         written: *mut usize) {
        let d = d.as_ref().ok_or(CUBLAS_STATUS_INVALID_VALUE)?;
        let w = emulation_width(attr)?;
        write_attr(buf, size, written, d.attrs[attr as usize], w)
    }
}

/// Sets the instruction sets the host code must not use and returns the previous mask (the host code uses none
/// selectively, so the mask has no effect)
#[no_mangle]
pub unsafe extern "system" fn cublasLtDisableCpuInstructionsSetMask(mask: u32) -> u32 {
    CPU_MASK.swap(mask, Ordering::Relaxed)
}
