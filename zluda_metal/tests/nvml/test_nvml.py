#!/usr/bin/env python3
"""ZLUDA's NVML device queries (src/nvml.rs) against the driver API's answers for the same device.

  test_nvml.py [--lib LIB]
"""
import argparse
import ctypes
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    a = ap.parse_args()
    os.environ.setdefault("ZLUDA_METAL_BACKEND", "agx")
    l = ctypes.CDLL(a.lib)
    l.nvmlErrorString.restype = ctypes.c_char_p
    dev = ctypes.c_void_p()
    buf = ctypes.create_string_buffer(96)
    u = ctypes.c_uint()

    assert l.nvmlDeviceGetCount_v2(ctypes.byref(u)) == 1, "uninitialized"
    assert l.nvmlInit_v2() == 0
    assert l.nvmlDeviceGetCount_v2(ctypes.byref(u)) == 0 and u.value == 1
    assert l.nvmlDeviceGetHandleByIndex_v2(1, ctypes.byref(dev)) == 2
    assert l.nvmlDeviceGetHandleByIndex_v2(0, ctypes.byref(dev)) == 0

    assert l.nvmlDeviceGetName(dev, buf, 96) == 0
    cuname = ctypes.create_string_buffer(96)
    assert l.cuDeviceGetName(cuname, 96, 0) == 0
    assert buf.value == cuname.value, (buf.value, cuname.value)
    assert l.nvmlDeviceGetName(dev, buf, 4) == 7  # insufficient size

    mem = (ctypes.c_uint64 * 3)()
    assert l.nvmlDeviceGetMemoryInfo(dev, mem) == 0
    total = ctypes.c_size_t()
    assert l.cuDeviceTotalMem_v2(ctypes.byref(total), 0) == 0
    assert mem[0] == total.value and mem[1] + mem[2] == mem[0]

    ma, mi = ctypes.c_int(), ctypes.c_int()
    assert l.nvmlDeviceGetCudaComputeCapability(dev, ctypes.byref(ma), ctypes.byref(mi)) == 0
    cma, cmi = ctypes.c_int(), ctypes.c_int()
    assert l.cuDeviceComputeCapability(ctypes.byref(cma), ctypes.byref(cmi), 0) == 0
    assert (ma.value, mi.value) == (cma.value, cmi.value)

    assert l.nvmlDeviceGetUUID(dev, buf, 96) == 0
    uuid = buf.value
    assert uuid.startswith(b"GPU-") and len(uuid) == 40, uuid
    other = ctypes.c_void_p()
    assert l.nvmlDeviceGetHandleByUUID(uuid, ctypes.byref(other)) == 0 and other.value == dev.value
    assert l.nvmlDeviceGetHandleByUUID(b"GPU-nope", ctypes.byref(other)) == 6

    assert l.nvmlDeviceGetClockInfo(dev, 1, ctypes.byref(u)) == 0 and u.value > 0
    assert l.nvmlDeviceGetComputeRunningProcesses_v3(dev, ctypes.byref(u), None) == 0 and u.value == 0
    assert l.nvmlDeviceGetTemperature(dev, 0, ctypes.byref(u)) == 3  # not supported
    assert l.nvmlErrorString(3) == b"Not Supported"
    v = ctypes.c_int()
    assert l.nvmlSystemGetCudaDriverVersion(ctypes.byref(v)) == 0 and v.value >= 12000
    assert l.nvmlSystemGetDriverVersion(buf, 96) == 0 and buf.value

    # the other device queries
    assert l.nvmlDeviceGetCount(ctypes.byref(u)) == 0 and u.value == 1
    other = ctypes.c_void_p()
    assert l.nvmlDeviceGetHandleByIndex(0, ctypes.byref(other)) == 0 and other.value == dev.value
    assert l.nvmlDeviceGetIndex(dev, ctypes.byref(u)) == 0 and u.value == 0
    assert l.nvmlDeviceGetMinorNumber(dev, ctypes.byref(u)) == 0
    assert l.nvmlDeviceGetIndex(None, ctypes.byref(u)) == 2

    class Mem2(ctypes.Structure):
        _fields_ = [("version", ctypes.c_uint), ("total", ctypes.c_uint64), ("reserved", ctypes.c_uint64),
                    ("free", ctypes.c_uint64), ("used", ctypes.c_uint64)]
    m2 = Mem2(version=(2 << 24) | ctypes.sizeof(Mem2))
    assert l.nvmlDeviceGetMemoryInfo_v2(dev, ctypes.byref(m2)) == 0
    assert m2.total == total.value and m2.free + m2.used + m2.reserved == m2.total
    assert m2.version == (2 << 24) | ctypes.sizeof(Mem2)

    class Pci(ctypes.Structure):
        _fields_ = [("legacy", ctypes.c_char * 16), ("domain", ctypes.c_uint), ("bus", ctypes.c_uint),
                    ("device", ctypes.c_uint), ("pciDeviceId", ctypes.c_uint), ("pciSubSystemId", ctypes.c_uint),
                    ("busId", ctypes.c_char * 32)]
    for f in ("nvmlDeviceGetPciInfo", "nvmlDeviceGetPciInfo_v2", "nvmlDeviceGetPciInfo_v3"):
        pci = Pci()
        assert getattr(l, f)(dev, ctypes.byref(pci)) == 0, f
        assert pci.busId and pci.legacy, f
        assert getattr(l, f)(dev, None) == 2, f
    bus = pci.busId
    for b in (bus, bus.lower(), bus.upper(), pci.legacy, bus.split(b":", 1)[1]):
        other = ctypes.c_void_p()
        assert l.nvmlDeviceGetHandleByPciBusId_v2(b, ctypes.byref(other)) == 0 and other.value == dev.value, b
    for b in (b"", b"0", b"00.0", b"0000:01:00.0", b"zz:00.0"):
        assert l.nvmlDeviceGetHandleByPciBusId_v2(b, ctypes.byref(other)) == 6, b

    for ty in (0, 1, 2, 3):
        assert l.nvmlDeviceGetClockInfo(dev, ty, ctypes.byref(u)) == 0 and u.value > 0
        cur = u.value
        assert l.nvmlDeviceGetMaxClockInfo(dev, ty, ctypes.byref(u)) == 0 and u.value >= cur
    assert l.nvmlDeviceGetClockInfo(dev, 9, ctypes.byref(u)) == 2
    clk = ctypes.c_int()
    assert l.cuDeviceGetAttribute(ctypes.byref(clk), 13, 0) == 0  # CU_DEVICE_ATTRIBUTE_CLOCK_RATE, kHz
    assert l.nvmlDeviceGetClockInfo(dev, 1, ctypes.byref(u)) == 0 and u.value == clk.value // 1000
    assert l.nvmlDeviceGetMemoryBusWidth(dev, ctypes.byref(u)) == 0 and u.value > 0
    sms = ctypes.c_int()
    assert l.cuDeviceGetAttribute(ctypes.byref(sms), 16, 0) == 0  # MULTIPROCESSOR_COUNT
    assert l.nvmlDeviceGetNumGpuCores(dev, ctypes.byref(u)) == 0 and u.value == 128 * sms.value
    for f in ("nvmlDeviceGetMultiGpuBoard", "nvmlDeviceGetComputeMode", "nvmlDeviceGetPersistenceMode",
              "nvmlDeviceGetDisplayMode"):
        u.value = 77
        assert getattr(l, f)(dev, ctypes.byref(u)) == 0 and u.value == 0, f
    for f in ("nvmlDeviceGetComputeRunningProcesses", "nvmlDeviceGetComputeRunningProcesses_v2",
              "nvmlDeviceGetGraphicsRunningProcesses_v3"):
        u.value = 5
        assert getattr(l, f)(dev, ctypes.byref(u), None) == 0 and u.value == 0, f
    e = ctypes.c_uint64()
    util = (ctypes.c_uint * 2)()
    for f, arg in (("nvmlDeviceGetSerial", None), ("nvmlDeviceGetPowerUsage", ctypes.byref(u)),
                   ("nvmlDeviceGetPowerManagementLimit", ctypes.byref(u)),
                   ("nvmlDeviceGetEnforcedPowerLimit", ctypes.byref(u)), ("nvmlDeviceGetFanSpeed", ctypes.byref(u)),
                   ("nvmlDeviceGetUtilizationRates", util), ("nvmlDeviceGetTotalEnergyConsumption", ctypes.byref(e))):
        r = getattr(l, f)(dev, buf, 96) if f == "nvmlDeviceGetSerial" else getattr(l, f)(dev, arg)
        assert r == 3, (f, r)
    st = ctypes.c_int()
    assert l.nvmlDeviceGetP2PStatus(dev, dev, 0, ctypes.byref(st)) == 0 and st.value == 4
    assert l.nvmlSystemGetCudaDriverVersion_v2(ctypes.byref(v)) == 0 and v.value >= 12000
    drv = ctypes.c_int()
    assert l.cuDriverGetVersion(ctypes.byref(drv)) == 0 and drv.value == v.value
    assert l.nvmlSystemGetNVMLVersion(buf, 96) == 0 and buf.value
    assert l.nvmlSystemGetNVMLVersion(buf, 1) == 7

    # nested init / shutdown: counted like the real library's
    assert l.nvmlInit() == 0
    assert l.nvmlInitWithFlags(0) == 0
    assert l.nvmlShutdown() == 0
    assert l.nvmlShutdown() == 0
    assert l.nvmlShutdown() == 0
    assert l.nvmlShutdown() == 1
    print("---- PASS 1, FAIL 0 of 1")


if __name__ == "__main__":
    try:
        main()
    except AssertionError as e:
        print("FAIL", e)
        print("---- PASS 0, FAIL 1 of 1")
        sys.exit(1)
