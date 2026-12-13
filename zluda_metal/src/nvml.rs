//! NVML (the management library: device queries), exported from this library: a `libnvidia-ml.so.1` link to
//! libzluda_metal.so serves applications and frameworks that enumerate devices through it. Written from the
//! documented NVML API (every declaration here is our own).
//!
//! One device, index 0: the device the driver API reports (cuDeviceGetName, cuDeviceTotalMem, memory in use as
//! cuMemGetInfo counts it, compute capability, clocks, UUID). There are no sensors, so temperature, power, fans and
//! utilization answer NVML_ERROR_NOT_SUPPORTED, as NVML does on boards without them; no process uses the device in
//! NVML's sense (the process lists are empty).
#![allow(non_camel_case_types, clippy::missing_safety_doc)]

use std::ffi::CStr;
use std::os::raw::{c_char, c_int, c_uint};
use std::sync::atomic::{AtomicU32, Ordering};

pub type nvmlReturn_t = c_int;
pub const NVML_SUCCESS: nvmlReturn_t = 0;
pub const NVML_ERROR_UNINITIALIZED: nvmlReturn_t = 1;
pub const NVML_ERROR_INVALID_ARGUMENT: nvmlReturn_t = 2;
pub const NVML_ERROR_NOT_SUPPORTED: nvmlReturn_t = 3;
pub const NVML_ERROR_NOT_FOUND: nvmlReturn_t = 6;
pub const NVML_ERROR_INSUFFICIENT_SIZE: nvmlReturn_t = 7;
pub const NVML_ERROR_DRIVER_NOT_LOADED: nvmlReturn_t = 9;
pub const NVML_ERROR_UNKNOWN: nvmlReturn_t = 999;

/// The device (its address is the nvmlDevice_t)
pub struct Device {
    _index: u32,
}
static DEVICE: Device = Device { _index: 0 };
pub type nvmlDevice_t = *const Device;

static INIT: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
pub struct nvmlMemory_t {
    total: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
pub struct nvmlMemory_v2_t {
    version: c_uint,
    total: u64,
    reserved: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
pub struct nvmlPciInfo_t {
    bus_id_legacy: [c_char; 16],
    domain: c_uint,
    bus: c_uint,
    device: c_uint,
    pci_device_id: c_uint,
    pci_sub_system_id: c_uint,
    bus_id: [c_char; 32],
}

/// The driver branch that matches the CUDA version the driver API reports (12.8), for parsers of the version string
const DRIVER_VERSION: &str = "570.00";
const NVML_VERSION: &str = "12.570.00";
const BUS_ID: &str = "00000000:00:00.0";

type R<T = ()> = Result<T, nvmlReturn_t>;

fn ready() -> R {
    if INIT.load(Ordering::Acquire) == 0 {
        Err(NVML_ERROR_UNINITIALIZED)
    } else {
        Ok(())
    }
}

fn dev(d: nvmlDevice_t) -> R {
    ready()?;
    if std::ptr::eq(d, &DEVICE) {
        Ok(())
    } else {
        Err(NVML_ERROR_INVALID_ARGUMENT)
    }
}

fn summary() -> R<(String, u64, u64, (c_int, c_int), u32)> {
    crate::cuda::device_summary().map_err(|_| NVML_ERROR_DRIVER_NOT_LOADED)
}

/// a string into a caller's buffer of `len` bytes (NVML_ERROR_INSUFFICIENT_SIZE if it does not fit)
unsafe fn put_str(s: &str, buf: *mut c_char, len: c_uint) -> R {
    if buf.is_null() {
        return Err(NVML_ERROR_INVALID_ARGUMENT);
    }
    if s.len() + 1 > len as usize {
        return Err(NVML_ERROR_INSUFFICIENT_SIZE);
    }
    std::ptr::copy_nonoverlapping(s.as_ptr(), buf as *mut u8, s.len());
    *buf.add(s.len()) = 0;
    Ok(())
}

unsafe fn out<T>(p: *mut T, v: T) -> R {
    if p.is_null() {
        return Err(NVML_ERROR_INVALID_ARGUMENT);
    }
    *p = v;
    Ok(())
}

fn uuid() -> String {
    let b = crate::cuda::UUID;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("GPU-{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn init() -> R {
    summary()?;
    INIT.fetch_add(1, Ordering::AcqRel);
    Ok(())
}

macro_rules! entry {
    ($(fn $name:ident($($a:ident: $t:ty),*) $body:block)*) => {$(
        #[no_mangle]
        pub unsafe extern "C" fn $name($($a: $t),*) -> nvmlReturn_t {
            match (|| -> R { $body })() {
                Ok(()) => NVML_SUCCESS,
                Err(e) => e,
            }
        }
    )*};
}

entry! {
    fn nvmlInit_v2() { init() }
    fn nvmlInit() { init() }
    fn nvmlInitWithFlags(_flags: c_uint) { init() }
    fn nvmlShutdown() {
        INIT.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .map(|_| ())
            .map_err(|_| NVML_ERROR_UNINITIALIZED)
    }

    fn nvmlSystemGetDriverVersion(version: *mut c_char, len: c_uint) {
        ready()?;
        put_str(DRIVER_VERSION, version, len)
    }
    fn nvmlSystemGetNVMLVersion(version: *mut c_char, len: c_uint) {
        put_str(NVML_VERSION, version, len)
    }
    fn nvmlSystemGetCudaDriverVersion(version: *mut c_int) {
        let mut v = 0;
        crate::cuda::cuDriverGetVersion(&mut v);
        out(version, v)
    }
    fn nvmlSystemGetCudaDriverVersion_v2(version: *mut c_int) {
        nvmlSystemGetCudaDriverVersion(version).eq(&0).then_some(()).ok_or(NVML_ERROR_INVALID_ARGUMENT)
    }

    fn nvmlDeviceGetCount_v2(count: *mut c_uint) {
        ready()?;
        out(count, 1)
    }
    fn nvmlDeviceGetCount(count: *mut c_uint) {
        ready()?;
        out(count, 1)
    }
    fn nvmlDeviceGetHandleByIndex_v2(index: c_uint, device: *mut nvmlDevice_t) {
        ready()?;
        if index != 0 {
            return Err(NVML_ERROR_INVALID_ARGUMENT);
        }
        out(device, &DEVICE as nvmlDevice_t)
    }
    fn nvmlDeviceGetHandleByIndex(index: c_uint, device: *mut nvmlDevice_t) {
        ready()?;
        if index != 0 {
            return Err(NVML_ERROR_INVALID_ARGUMENT);
        }
        out(device, &DEVICE as nvmlDevice_t)
    }
    fn nvmlDeviceGetHandleByUUID(id: *const c_char, device: *mut nvmlDevice_t) {
        ready()?;
        if id.is_null() {
            return Err(NVML_ERROR_INVALID_ARGUMENT);
        }
        if CStr::from_ptr(id).to_bytes() != uuid().as_bytes() {
            return Err(NVML_ERROR_NOT_FOUND);
        }
        out(device, &DEVICE as nvmlDevice_t)
    }
    fn nvmlDeviceGetHandleByPciBusId_v2(bus: *const c_char, device: *mut nvmlDevice_t) {
        ready()?;
        if bus.is_null() {
            return Err(NVML_ERROR_INVALID_ARGUMENT);
        }
        if pci_fields(&CStr::from_ptr(bus).to_string_lossy()) != pci_fields(BUS_ID) {
            return Err(NVML_ERROR_NOT_FOUND);
        }
        out(device, &DEVICE as nvmlDevice_t)
    }
    fn nvmlDeviceGetIndex(device: nvmlDevice_t, index: *mut c_uint) {
        dev(device)?;
        out(index, 0)
    }
    fn nvmlDeviceGetMinorNumber(device: nvmlDevice_t, minor: *mut c_uint) {
        dev(device)?;
        out(minor, 0)
    }
    fn nvmlDeviceGetName(device: nvmlDevice_t, name: *mut c_char, len: c_uint) {
        dev(device)?;
        put_str(&summary()?.0, name, len)
    }
    fn nvmlDeviceGetUUID(device: nvmlDevice_t, id: *mut c_char, len: c_uint) {
        dev(device)?;
        put_str(&uuid(), id, len)
    }
    fn nvmlDeviceGetSerial(device: nvmlDevice_t, _serial: *mut c_char, _len: c_uint) {
        dev(device)?;
        Err(NVML_ERROR_NOT_SUPPORTED)
    }
    fn nvmlDeviceGetMemoryInfo(device: nvmlDevice_t, memory: *mut nvmlMemory_t) {
        dev(device)?;
        let (_, total, used, _, _) = summary()?;
        let used = used.min(total);
        out(memory, nvmlMemory_t { total, free: total - used, used })
    }
    fn nvmlDeviceGetMemoryInfo_v2(device: nvmlDevice_t, memory: *mut nvmlMemory_v2_t) {
        dev(device)?;
        if memory.is_null() {
            return Err(NVML_ERROR_INVALID_ARGUMENT);
        }
        let (_, total, used, _, _) = summary()?;
        let used = used.min(total);
        let version = (*memory).version;
        *memory = nvmlMemory_v2_t { version, total, reserved: 0, free: total - used, used };
        Ok(())
    }
    fn nvmlDeviceGetCudaComputeCapability(device: nvmlDevice_t, major: *mut c_int, minor: *mut c_int) {
        dev(device)?;
        let (_, _, _, (ma, mi), _) = summary()?;
        out(major, ma)?;
        out(minor, mi)
    }
    fn nvmlDeviceGetPciInfo_v3(device: nvmlDevice_t, pci: *mut nvmlPciInfo_t) {
        dev(device)?;
        if pci.is_null() {
            return Err(NVML_ERROR_INVALID_ARGUMENT);
        }
        let mut p: nvmlPciInfo_t = std::mem::zeroed();
        put_str("0000:00:00.0", p.bus_id_legacy.as_mut_ptr(), 16)?;
        put_str(BUS_ID, p.bus_id.as_mut_ptr(), 32)?;
        *pci = p;
        Ok(())
    }
    fn nvmlDeviceGetPciInfo_v2(device: nvmlDevice_t, pci: *mut nvmlPciInfo_t) {
        nvmlDeviceGetPciInfo_v3(device, pci).eq(&0).then_some(()).ok_or(NVML_ERROR_INVALID_ARGUMENT)
    }
    fn nvmlDeviceGetPciInfo(device: nvmlDevice_t, pci: *mut nvmlPciInfo_t) {
        nvmlDeviceGetPciInfo_v3(device, pci).eq(&0).then_some(()).ok_or(NVML_ERROR_INVALID_ARGUMENT)
    }
    fn nvmlDeviceGetClockInfo(device: nvmlDevice_t, ty: c_int, mhz: *mut c_uint) {
        dev(device)?;
        out(mhz, clock(ty)?)
    }
    fn nvmlDeviceGetMaxClockInfo(device: nvmlDevice_t, ty: c_int, mhz: *mut c_uint) {
        dev(device)?;
        out(mhz, clock(ty)?)
    }
    fn nvmlDeviceGetMemoryBusWidth(device: nvmlDevice_t, bits: *mut c_uint) {
        dev(device)?;
        out(bits, 512)
    }
    fn nvmlDeviceGetNumGpuCores(device: nvmlDevice_t, cores: *mut c_uint) {
        dev(device)?;
        // ALUs: 128 lanes per core
        out(cores, summary()?.4 * 128)
    }
    fn nvmlDeviceGetMultiGpuBoard(device: nvmlDevice_t, multi: *mut c_uint) {
        dev(device)?;
        out(multi, 0)
    }
    fn nvmlDeviceGetComputeMode(device: nvmlDevice_t, mode: *mut c_int) {
        dev(device)?;
        out(mode, 0) // NVML_COMPUTEMODE_DEFAULT
    }
    fn nvmlDeviceGetPersistenceMode(device: nvmlDevice_t, mode: *mut c_int) {
        dev(device)?;
        out(mode, 0) // NVML_FEATURE_DISABLED
    }
    fn nvmlDeviceGetDisplayMode(device: nvmlDevice_t, mode: *mut c_int) {
        dev(device)?;
        out(mode, 0)
    }
    fn nvmlDeviceGetComputeRunningProcesses_v3(device: nvmlDevice_t, count: *mut c_uint, _infos: *mut u8) {
        dev(device)?;
        out(count, 0)
    }
    fn nvmlDeviceGetComputeRunningProcesses_v2(device: nvmlDevice_t, count: *mut c_uint, _infos: *mut u8) {
        dev(device)?;
        out(count, 0)
    }
    fn nvmlDeviceGetComputeRunningProcesses(device: nvmlDevice_t, count: *mut c_uint, _infos: *mut u8) {
        dev(device)?;
        out(count, 0)
    }
    fn nvmlDeviceGetGraphicsRunningProcesses_v3(device: nvmlDevice_t, count: *mut c_uint, _infos: *mut u8) {
        dev(device)?;
        out(count, 0)
    }
    fn nvmlDeviceGetTemperature(device: nvmlDevice_t, _sensor: c_int, _temp: *mut c_uint) {
        dev(device)?;
        Err(NVML_ERROR_NOT_SUPPORTED)
    }
    fn nvmlDeviceGetPowerUsage(device: nvmlDevice_t, _mw: *mut c_uint) {
        dev(device)?;
        Err(NVML_ERROR_NOT_SUPPORTED)
    }
    fn nvmlDeviceGetPowerManagementLimit(device: nvmlDevice_t, _mw: *mut c_uint) {
        dev(device)?;
        Err(NVML_ERROR_NOT_SUPPORTED)
    }
    fn nvmlDeviceGetEnforcedPowerLimit(device: nvmlDevice_t, _mw: *mut c_uint) {
        dev(device)?;
        Err(NVML_ERROR_NOT_SUPPORTED)
    }
    fn nvmlDeviceGetFanSpeed(device: nvmlDevice_t, _speed: *mut c_uint) {
        dev(device)?;
        Err(NVML_ERROR_NOT_SUPPORTED)
    }
    fn nvmlDeviceGetUtilizationRates(device: nvmlDevice_t, _util: *mut [c_uint; 2]) {
        dev(device)?;
        Err(NVML_ERROR_NOT_SUPPORTED)
    }
    fn nvmlDeviceGetTotalEnergyConsumption(device: nvmlDevice_t, _mj: *mut u64) {
        dev(device)?;
        Err(NVML_ERROR_NOT_SUPPORTED)
    }
    fn nvmlDeviceGetP2PStatus(a: nvmlDevice_t, b: nvmlDevice_t, _index: c_int, status: *mut c_int) {
        dev(a)?;
        dev(b)?;
        out(status, 4) // NVML_P2P_STATUS_NOT_SUPPORTED
    }
}

/// (domain, bus, device, function) of a PCI bus id, "[domain:]bus:device.function" in hex, any zero padding
fn pci_fields(s: &str) -> Option<[u32; 4]> {
    let (head, func) = s.trim().rsplit_once('.')?;
    let parts: Vec<&str> = head.split(':').collect();
    let hex = |t: &str| (!t.is_empty() && t.len() <= 8).then(|| u32::from_str_radix(t, 16).ok()).flatten();
    let (d, b, v) = match parts[..] {
        [b, v] => (0, hex(b)?, hex(v)?),
        [d, b, v] => (hex(d)?, hex(b)?, hex(v)?),
        _ => return None,
    };
    Some([d, b, v, hex(func)?])
}

#[cfg(test)]
mod tests {
    use super::pci_fields;

    #[test]
    fn pci_bus_ids() {
        assert_eq!(pci_fields("00000000:00:00.0"), Some([0; 4]));
        assert_eq!(pci_fields("0000:00:00.0"), Some([0; 4]));
        assert_eq!(pci_fields("00:00.0"), Some([0; 4]));
        assert_eq!(pci_fields("0001:0A:1f.3"), Some([1, 10, 31, 3]));
        for bad in ["", "0", "00.0", ":00.0", "00:00", "x:00.0", "0:0:0:0.0"] {
            assert_eq!(pci_fields(bad), None, "{bad:?}");
        }
    }
}

/// a clock in MHz: graphics (0), SM (1), memory (2), video (3)
fn clock(ty: c_int) -> R<c_uint> {
    match ty {
        0 | 1 | 3 => Ok(crate::cuda::CLOCK_KHZ as c_uint / 1000),
        2 => Ok(crate::cuda::MEMORY_CLOCK_KHZ as c_uint / 1000),
        _ => Err(NVML_ERROR_INVALID_ARGUMENT),
    }
}

/// nvmlErrorString: a static description of a status
#[no_mangle]
pub extern "C" fn nvmlErrorString(r: nvmlReturn_t) -> *const c_char {
    let s: &'static [u8] = match r {
        0 => b"Success\0",
        1 => b"Uninitialized\0",
        2 => b"Invalid Argument\0",
        3 => b"Not Supported\0",
        4 => b"Insufficient Permissions\0",
        5 => b"Already Initialized\0",
        6 => b"Not Found\0",
        7 => b"Insufficient Size\0",
        9 => b"Driver Not Loaded\0",
        _ => b"Unknown Error\0",
    };
    s.as_ptr() as *const c_char
}

#[allow(dead_code)]
const _UNKNOWN: nvmlReturn_t = NVML_ERROR_UNKNOWN;
