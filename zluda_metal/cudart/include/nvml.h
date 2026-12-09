/* NVML subset, from the public NVML API reference. Our own code. Declarations for code that dlopens the library;
 * brand enumerators are our own numbering of the documented names (callers compare names, not values). */
#ifndef ZL_NVML_H
#define ZL_NVML_H
#ifdef __cplusplus
extern "C" {
#endif
typedef enum { NVML_SUCCESS = 0, NVML_ERROR_UNINITIALIZED = 1, NVML_ERROR_INVALID_ARGUMENT = 2,
               NVML_ERROR_NOT_SUPPORTED = 3, NVML_ERROR_NOT_FOUND = 6, NVML_ERROR_UNKNOWN = 999 } nvmlReturn_t;
typedef enum { NVML_BRAND_UNKNOWN = 0, NVML_BRAND_QUADRO, NVML_BRAND_TESLA, NVML_BRAND_NVS, NVML_BRAND_GRID,
               NVML_BRAND_GEFORCE, NVML_BRAND_TITAN, NVML_BRAND_NVIDIA_VAPPS, NVML_BRAND_NVIDIA_VPC,
               NVML_BRAND_NVIDIA_VCS, NVML_BRAND_NVIDIA_VWS, NVML_BRAND_NVIDIA_CLOUD_GAMING, NVML_BRAND_QUADRO_RTX,
               NVML_BRAND_NVIDIA_RTX, NVML_BRAND_NVIDIA, NVML_BRAND_GEFORCE_RTX, NVML_BRAND_TITAN_RTX } nvmlBrandType_t;
typedef struct nvmlDevice_st *nvmlDevice_t;
typedef struct { unsigned long long total, free, used; } nvmlMemory_t;
nvmlReturn_t nvmlInit_v2(void);
nvmlReturn_t nvmlShutdown(void);
nvmlReturn_t nvmlDeviceGetCount_v2(unsigned int *count);
nvmlReturn_t nvmlDeviceGetHandleByIndex_v2(unsigned int index, nvmlDevice_t *device);
nvmlReturn_t nvmlDeviceGetHandleByPciBusId_v2(const char *pciBusId, nvmlDevice_t *device);
nvmlReturn_t nvmlDeviceGetBrand(nvmlDevice_t device, nvmlBrandType_t *type);
nvmlReturn_t nvmlDeviceGetName(nvmlDevice_t device, char *name, unsigned int length);
nvmlReturn_t nvmlDeviceGetMemoryInfo(nvmlDevice_t device, nvmlMemory_t *memory);
const char *nvmlErrorString(nvmlReturn_t result);
#define nvmlInit nvmlInit_v2
#define nvmlDeviceGetCount nvmlDeviceGetCount_v2
#define nvmlDeviceGetHandleByIndex nvmlDeviceGetHandleByIndex_v2
#define nvmlDeviceGetHandleByPciBusId nvmlDeviceGetHandleByPciBusId_v2
#ifdef __cplusplus
}
#endif
#endif
