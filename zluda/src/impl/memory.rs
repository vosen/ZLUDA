use crate::r#impl::{
    context,
    driver::{self},
};
use cuda_types::cuda::{CUerror, CUresult, CUresultConsts};
use hip_runtime_sys::*;
use std::{mem, ptr};
use zluda_common::FromCuda;

struct DropGuard<F: FnMut()>(F);

impl<F: FnMut()> Drop for DropGuard<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

pub(crate) unsafe fn alloc_v2(dptr: &mut hipDeviceptr_t, bytesize: usize) -> CUresult {
    let cu_context = context::get_current_context()?;
    let context: &context::Context = FromCuda::<_, CUerror>::from_cuda(&cu_context)?;
    hipMalloc(ptr::from_mut(dptr).cast(), bytesize)?;
    fill_with_zero_and_register(cu_context, context, dptr, bytesize)?;
    Ok(())
}

unsafe fn fill_with_zero_and_register(
    cu_context: cuda_types::cuda::CUcontext,
    context: &context::Context,
    dptr: &mut hipDeviceptr_t,
    bytesize: usize,
) -> Result<(), CUerror> {
    let drop_guard = DropGuard(|| {
        unsafe { hipFree(dptr.0) }.ok();
    });
    let mut capturing_status = mem::zeroed();
    hipStreamIsCapturing(hipStream_t(ptr::null_mut()), &mut capturing_status)?;
    if capturing_status == hipStreamCaptureStatus::hipStreamCaptureStatusNone {
        hipMemsetD8Async(*dptr, 0, bytesize, context.alloc_stream)?;
        hipStreamSynchronize(context.alloc_stream)?;
    }
    add_allocation(dptr.0, bytesize, cu_context)?;
    mem::forget(drop_guard);
    Ok(())
}

pub(crate) unsafe fn free_v2(dptr: hipDeviceptr_t) -> CUresult {
    let hip_result = hipFree(dptr.0);
    remove_allocation(dptr.0)?;
    Ok(hip_result?)
}

pub(crate) fn copy_dto_h_v2(
    dst_host: *mut ::core::ffi::c_void,
    src_device: hipDeviceptr_t,
    byte_count: usize,
) -> hipError_t {
    unsafe { hipMemcpyDtoH(dst_host, src_device, byte_count) }
}

pub(crate) fn copy_hto_d_v2(
    dst_device: hipDeviceptr_t,
    src_host: *const ::core::ffi::c_void,
    byte_count: usize,
) -> hipError_t {
    unsafe { hipMemcpyHtoD(dst_device, src_host.cast_mut(), byte_count) }
}

pub(crate) fn copy_hto_d_v2_ptds(
    dst_device: hipDeviceptr_t,
    src_host: *const ::core::ffi::c_void,
    byte_count: usize,
) -> hipError_t {
    unsafe {
        hipMemcpy_spt(
            dst_device.0.cast(),
            src_host.cast_mut(),
            byte_count,
            hipMemcpyKind::hipMemcpyHostToDevice,
        )
    }
}

pub(crate) fn copy_dto_h_v2_ptds(
    dst_host: *mut ::core::ffi::c_void,
    src_device: hipDeviceptr_t,
    byte_count: usize,
) -> hipError_t {
    unsafe {
        hipMemcpy_spt(
            dst_host.cast(),
            src_device.0.cast(),
            byte_count,
            hipMemcpyKind::hipMemcpyDeviceToHost,
        )
    }
}

pub(crate) fn get_address_range_v2(
    pbase: *mut hipDeviceptr_t,
    psize: *mut usize,
    dptr: hipDeviceptr_t,
) -> hipError_t {
    unsafe { hipMemGetAddressRange(pbase, psize, dptr) }
}

pub(crate) fn set_d8_v2(dst: hipDeviceptr_t, value: ::core::ffi::c_uchar, n: usize) -> hipError_t {
    unsafe { hipMemsetD8(dst, value, n) }
}

pub(crate) fn set_d8_async(
    dst: hipDeviceptr_t,
    value: ::core::ffi::c_uchar,
    n: usize,
    stream: hipStream_t,
) -> hipError_t {
    unsafe { hipMemsetD8Async(dst, value, n, stream) }
}

pub(crate) fn set_d16_v2(
    dst: hipDeviceptr_t,
    value: ::core::ffi::c_ushort,
    n: usize,
) -> hipError_t {
    unsafe { hipMemsetD16(dst, value, n) }
}

pub(crate) fn set_d16_async(
    dst: hipDeviceptr_t,
    value: ::core::ffi::c_ushort,
    n: usize,
    stream: hipStream_t,
) -> hipError_t {
    unsafe { hipMemsetD16Async(dst, value, n, stream) }
}

pub(crate) fn set_d32_v2(dst: hipDeviceptr_t, value: ::core::ffi::c_uint, n: usize) -> hipError_t {
    unsafe { hipMemsetD32(dst, value as _, n) }
}

pub(crate) fn set_d32_async(
    dst: hipDeviceptr_t,
    value: ::core::ffi::c_uint,
    n: usize,
    stream: hipStream_t,
) -> hipError_t {
    unsafe { hipMemsetD32Async(dst, value as _, n, stream) }
}

pub(crate) fn get_info_v2(free: *mut usize, total: *mut usize) -> hipError_t {
    unsafe { hipMemGetInfo(free, total) }
}

pub(crate) unsafe fn free_host(ptr: *mut ::core::ffi::c_void) -> CUresult {
    let hip_result = hipFreeHost(ptr);
    remove_allocation(ptr)?;
    Ok(hip_result?)
}

pub(crate) unsafe fn host_alloc(
    pp: &mut *mut ::core::ffi::c_void,
    bytesize: usize,
    flags: ::std::os::raw::c_uint,
) -> CUresult {
    let context = context::get_current_context()?;
    hipHostMalloc(pp, bytesize, flags)?;
    add_allocation(*pp, bytesize, context)?;
    Ok(())
}

pub(crate) unsafe fn host_get_device_pointer_v2(
    pdptr: &mut hipDeviceptr_t,
    p: *mut ::core::ffi::c_void,
    flags: ::std::os::raw::c_uint,
) -> CUresult {
    if p.is_null() {
        return CUresult::ERROR_INVALID_VALUE;
    }

    // HIP equivalent of cuMemHostGetDevicePointer_v2
    hipHostGetDevicePointer(std::ptr::from_mut(pdptr).cast(), p, flags)?;
    Ok(())
}

pub(crate) unsafe fn host_register(
    p: *mut ::core::ffi::c_void,
    bytesize: usize,
    flags: ::core::ffi::c_uint,
) -> CUresult {
    host_register_v2(p, bytesize, flags)
}

pub(crate) unsafe fn host_register_v2(
    p: *mut ::core::ffi::c_void,
    bytesize: usize,
    flags: ::core::ffi::c_uint,
) -> CUresult {
    let context = context::get_current_context()?;
    hipHostRegister(p, bytesize, flags)?;
    add_allocation(p, bytesize, context)?;
    Ok(())
}

pub(crate) unsafe fn host_unregister(p: *mut ::core::ffi::c_void) -> CUresult {
    let hip_result = hipHostUnregister(p);
    remove_allocation(p)?;
    Ok(hip_result?)
}

fn add_allocation(
    dptr: *mut ::core::ffi::c_void,
    bytesize: usize,
    context: cuda_types::cuda::CUcontext,
) -> Result<(), CUerror> {
    let global_state = driver::global_state()?;
    let mut allocations = global_state
        .allocations
        .lock()
        .map_err(|_| CUerror::UNKNOWN)?;
    allocations.insert(dptr as usize, bytesize, context);
    Ok(())
}

fn remove_allocation(ptr: *mut std::ffi::c_void) -> Result<(), CUerror> {
    let global_state = driver::global_state()?;
    let mut allocations = global_state
        .allocations
        .lock()
        .map_err(|_| CUerror::UNKNOWN)?;
    allocations.remove(ptr as usize);
    Ok(())
}

pub(crate) unsafe fn retain_allocation_handle(
    _handle: *mut cuda_types::cuda::CUmemGenericAllocationHandle,
    _addr: *mut ::core::ffi::c_void,
) -> CUresult {
    CUresult::ERROR_NOT_SUPPORTED
}

pub(crate) unsafe fn copy_hto_d_async_v2(
    dst_device: hipDeviceptr_t,
    src_host: *const ::core::ffi::c_void,
    byte_count: usize,
    stream: hipStream_t,
) -> hipError_t {
    hipMemcpyHtoDAsync(dst_device, src_host.cast_mut(), byte_count, stream)
}

pub(crate) unsafe fn copy_dto_h_async_v2(
    dst_host: *mut ::core::ffi::c_void,
    src_device: hipDeviceptr_t,
    byte_count: usize,
    stream: hipStream_t,
) -> hipError_t {
    hipMemcpyDtoHAsync(dst_host, src_device, byte_count, stream)
}

pub(crate) unsafe fn copy_dto_d_async_v2(
    dst_device: hipDeviceptr_t,
    src_device: hipDeviceptr_t,
    byte_count: usize,
    stream: hipStream_t,
) -> hipError_t {
    hipMemcpyDtoDAsync(dst_device, src_device, byte_count, stream)
}

pub(crate) unsafe fn copy(
    dst: hipDeviceptr_t,
    src: hipDeviceptr_t,
    byte_count: usize,
) -> hipError_t {
    hipMemcpy(dst.0, src.0, byte_count, hipMemcpyKind::hipMemcpyDefault)
}

pub(crate) unsafe fn copy_async(
    dst: hipDeviceptr_t,
    src: hipDeviceptr_t,
    byte_count: usize,
    stream: hipStream_t,
) -> hipError_t {
    hipMemcpyAsync(
        dst.0,
        src.0,
        byte_count,
        hipMemcpyKind::hipMemcpyDefault,
        stream,
    )
}

pub(crate) fn get_allocation_granularity(
    _granularity: &mut usize,
    _property: &cuda_types::cuda::CUmemAllocationProp,
    _option: cuda_types::cuda::CUmemAllocationGranularity_flags,
) -> CUresult {
    CUresult::ERROR_NOT_SUPPORTED
}

pub(crate) unsafe fn alloc_pitch_v2(
    dptr: *mut hipDeviceptr_t,
    p_pitch: *mut usize,
    width_in_bytes: usize,
    height: usize,
    element_size_bytes: ::core::ffi::c_uint,
) -> CUresult {
    hipMemAllocPitch(
        dptr.cast(),
        p_pitch,
        width_in_bytes,
        height,
        element_size_bytes,
    )?;
    Ok(())
}

pub(crate) unsafe fn copy_2d_v2(memcpy: hip_Memcpy2D) -> CUresult {
    hipMemcpyParam2D(&memcpy)?;
    Ok(())
}

pub(crate) unsafe fn copy_2d_unaligned_v2(memcpy: hip_Memcpy2D) -> CUresult {
    hipDrvMemcpy2DUnaligned(&memcpy)?;
    Ok(())
}

pub(crate) unsafe fn set_d2d8_v2(
    dst_device: hipDeviceptr_t,
    dst_pitch: usize,
    value: ::core::ffi::c_uchar,
    width: usize,
    height: usize,
) -> hipError_t {
    set_2d(
        dst_device,
        dst_pitch,
        &value.to_ne_bytes(),
        width,
        height,
        None,
    )
}

pub(crate) unsafe fn set_d2d8_async(
    dst_device: hipDeviceptr_t,
    dst_pitch: usize,
    value: ::core::ffi::c_uchar,
    width: usize,
    height: usize,
    stream: hipStream_t,
) -> hipError_t {
    set_2d(
        dst_device,
        dst_pitch,
        &value.to_ne_bytes(),
        width,
        height,
        Some(stream),
    )
}

pub(crate) unsafe fn set_d2d16_v2(
    dst_device: hipDeviceptr_t,
    dst_pitch: usize,
    value: ::core::ffi::c_ushort,
    width: usize,
    height: usize,
) -> hipError_t {
    set_2d(
        dst_device,
        dst_pitch,
        &value.to_ne_bytes(),
        width,
        height,
        None,
    )
}

pub(crate) unsafe fn set_d2d16_async(
    dst_device: hipDeviceptr_t,
    dst_pitch: usize,
    value: ::core::ffi::c_ushort,
    width: usize,
    height: usize,
    stream: hipStream_t,
) -> hipError_t {
    set_2d(
        dst_device,
        dst_pitch,
        &value.to_ne_bytes(),
        width,
        height,
        Some(stream),
    )
}

pub(crate) unsafe fn set_d2d32_v2(
    dst_device: hipDeviceptr_t,
    dst_pitch: usize,
    value: ::core::ffi::c_uint,
    width: usize,
    height: usize,
) -> hipError_t {
    set_2d(
        dst_device,
        dst_pitch,
        &value.to_ne_bytes(),
        width,
        height,
        None,
    )
}

pub(crate) unsafe fn set_d2d32_async(
    dst_device: hipDeviceptr_t,
    dst_pitch: usize,
    value: ::core::ffi::c_uint,
    width: usize,
    height: usize,
    stream: hipStream_t,
) -> hipError_t {
    set_2d(
        dst_device,
        dst_pitch,
        &value.to_ne_bytes(),
        width,
        height,
        Some(stream),
    )
}

/// `value` holds the bytes of one element, `width` is in elements.
///
/// HIP 7 has hipMemsetD2D16 and hipMemsetD2D32, but HIP 6 does not.
unsafe fn set_2d(
    dst: hipDeviceptr_t,
    pitch: usize,
    value: &[u8],
    width: usize,
    height: usize,
    stream: Option<hipStream_t>,
) -> hipError_t {
    // hipMemset2D works in bytes: enough for 8 bits, and for values such as 0
    if value.iter().all(|byte| *byte == value[0]) {
        let (byte, row) = (value[0] as i32, width * value.len());
        return match stream {
            Some(stream) => hipMemset2DAsync(dst.0, pitch, byte, row, height, stream),
            None => hipMemset2D(dst.0, pitch, byte, row, height),
        };
    }
    for row in 0..height {
        let dst = hipDeviceptr_t(dst.0.byte_add(row * pitch));
        match (value, stream) {
            (&[a, b], Some(stream)) => {
                hipMemsetD16Async(dst, u16::from_ne_bytes([a, b]), width, stream)
            }
            (&[a, b], None) => hipMemsetD16(dst, u16::from_ne_bytes([a, b]), width),
            (&[a, b, c, d], Some(stream)) => {
                hipMemsetD32Async(dst, i32::from_ne_bytes([a, b, c, d]), width, stream)
            }
            (&[a, b, c, d], None) => hipMemsetD32(dst, i32::from_ne_bytes([a, b, c, d]), width),
            _ => hipError_t::ErrorInvalidValue,
        }?;
    }
    Ok(())
}

pub(crate) unsafe fn copy_hto_a_v2(
    dst_array: hipArray_t,
    dst_offset: usize,
    src_host: *const ::core::ffi::c_void,
    byte_count: usize,
) -> hipError_t {
    hipMemcpyHtoA(dst_array, dst_offset, src_host, byte_count)
}

pub(crate) unsafe fn copy_ato_h_v2(
    dst_host: *mut ::core::ffi::c_void,
    src_array: hipArray_t,
    src_offset: usize,
    byte_count: usize,
) -> hipError_t {
    hipMemcpyAtoH(dst_host, src_array, src_offset, byte_count)
}

pub(crate) unsafe fn copy_dto_d_v2(
    dst_device: hipDeviceptr_t,
    src_device: hipDeviceptr_t,
    byte_count: usize,
) -> hipError_t {
    hipMemcpyDtoD(dst_device, src_device, byte_count)
}

pub(crate) unsafe fn copy_3d_v2(memcpy: HIP_MEMCPY3D) -> hipError_t {
    hipDrvMemcpy3D(&memcpy)
}

pub(crate) unsafe fn alloc_host_v2(
    pp: *mut *mut ::core::ffi::c_void,
    bytesize: usize,
) -> hipError_t {
    hipHostMalloc(pp, bytesize, 0)
}

#[cfg(test)]
mod tests {
    use crate::tests::CudaApi;
    use cuda_macros::test_cuda;
    use cuda_types::cuda::*;
    use std::{mem, ptr};

    #[test_cuda]
    pub unsafe fn memcpy_unified_h2d_d2d_d2h(api: impl CudaApi) {
        api.cuInit(0);
        let mut ctx = mem::zeroed();
        api.cuCtxCreate_v2(&mut ctx, 0, 0);

        let src_host: Vec<u32> = (0..64u32).map(|i| i.wrapping_mul(2654435761)).collect();
        let mut dst_host: Vec<u32> = vec![0; src_host.len()];
        let byte_count = src_host.len() * mem::size_of::<u32>();

        let mut dev_a = mem::zeroed();
        let mut dev_b = mem::zeroed();
        api.cuMemAlloc_v2(&mut dev_a, byte_count);
        api.cuMemAlloc_v2(&mut dev_b, byte_count);

        api.cuMemcpy(dev_a, CUdeviceptr_v2(src_host.as_ptr() as _), byte_count);
        api.cuMemcpy(dev_b, dev_a, byte_count);
        api.cuMemcpy(
            CUdeviceptr_v2(dst_host.as_mut_ptr() as _),
            dev_b,
            byte_count,
        );

        assert_eq!(src_host, dst_host);

        api.cuMemFree_v2(dev_b);
        api.cuMemFree_v2(dev_a);
        api.cuCtxDestroy_v2(ctx);
    }

    #[test_cuda]
    pub unsafe fn host_register_and_unregister(api: impl CudaApi) {
        api.cuInit(0);
        let mut ctx = mem::zeroed();
        api.cuCtxCreate_v2(&mut ctx, 0, 0);

        let mut host_buf: Vec<u32> = vec![0xA5A5_5A5A; 1024];
        let byte_count = host_buf.len() * mem::size_of::<u32>();
        let host_ptr = host_buf.as_mut_ptr().cast();

        api.cuMemHostRegister_v2(host_ptr, byte_count, CU_MEMHOSTREGISTER_DEVICEMAP);

        let mut queried_ctx = mem::zeroed::<CUcontext>();
        api.cuPointerGetAttribute(
            ptr::from_mut(&mut queried_ctx).cast(),
            CUpointer_attribute::CU_POINTER_ATTRIBUTE_CONTEXT,
            CUdeviceptr_v2(host_ptr),
        );
        assert_eq!(queried_ctx, ctx);

        let mut dev_ptr = mem::zeroed();
        api.cuMemHostGetDevicePointer_v2(&mut dev_ptr, host_ptr, 0);
        assert!(!dev_ptr.0.is_null());

        api.cuMemHostUnregister(host_ptr);
        api.cuCtxDestroy_v2(ctx);
    }
}
