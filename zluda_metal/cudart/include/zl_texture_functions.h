/* Texture and surface object functions (CUDA Programming Guide, "Texture Object API" / "Surface Object API"). Our
 * own code: each forwards to clang's __nv_tex_surf_handler (__clang_cuda_texture_intrinsics.h), which emits the
 * PTX tex / suld / sust instruction. Only the object API is provided (no texture references). */
#ifndef ZL_TEXTURE_FUNCTIONS_H
#define ZL_TEXTURE_FUNCTIONS_H
#ifdef __CUDA__
#if CUDA_VERSION < 12000
/* clang's handler also has overloads for CUDA 11's texture references; they only need the template to exist */
template <class T, int dim = 1, enum cudaTextureReadMode mode = cudaReadModeElementType> struct texture {};
#endif
#include <__clang_cuda_texture_intrinsics.h>
#define ZL_T template <class T> static __device__ __forceinline__
#define ZL_TEX(name, op, P, A)                                                                                   \
  ZL_T void name(T *r, cudaTextureObject_t o, ZL_UNP P) { __nv_tex_surf_handler(op, r, o, ZL_UNP A); }            \
  ZL_T T name(cudaTextureObject_t o, ZL_UNP P) { T r; __nv_tex_surf_handler(op, &r, o, ZL_UNP A); return r; }
#define ZL_UNP(...) __VA_ARGS__
ZL_TEX(tex1Dfetch, "__tex1Dfetch_v2", (int x), (x))
ZL_TEX(tex1D, "__tex1D_v2", (float x), (x))
ZL_TEX(tex2D, "__tex2D_v2", (float x, float y), (x, y))
ZL_TEX(tex3D, "__tex3D_v2", (float x, float y, float z), (x, y, z))
ZL_TEX(tex1DLod, "__tex1DLod_v2", (float x, float level), (x, level))
ZL_TEX(tex2DLod, "__tex2DLod_v2", (float x, float y, float level), (x, y, level))
ZL_TEX(tex3DLod, "__tex3DLod_v2", (float x, float y, float z, float level), (x, y, z, level))
ZL_TEX(tex1DLayered, "__tex1DLayered_v2", (float x, int layer), (x, layer))
ZL_TEX(tex2DLayered, "__tex2DLayered_v2", (float x, float y, int layer), (x, y, layer))
ZL_TEX(tex2DLayeredLod, "__tex2DLayeredLod_v2", (float x, float y, int layer, float level), (x, y, layer, level))
ZL_TEX(texCubemap, "__texCubemap_v2", (float x, float y, float z), (x, y, z))
ZL_TEX(texCubemapLod, "__texCubemapLod_v2", (float x, float y, float z, float level), (x, y, z, level))
ZL_TEX(tex1DGrad, "__tex1DGrad_v2", (float x, float dx, float dy), (x, dx, dy))
ZL_TEX(tex2DGrad, "__tex2DGrad_v2", (float x, float y, float2 dx, float2 dy), (x, y, dx, dy))
ZL_TEX(tex3DGrad, "__tex3DGrad_v2", (float x, float y, float z, float4 dx, float4 dy), (x, y, z, dx, dy))
ZL_T T tex2Dgather(cudaTextureObject_t o, float x, float y, int comp = 0) {
  T r; __nv_tex_surf_handler("__tex2Dgather_v2", &r, o, x, y, comp); return r;
}
#undef ZL_TEX

#define ZL_SURF(dim, P, A)                                                                                       \
  ZL_T void surf##dim##write(T v, cudaSurfaceObject_t s, ZL_UNP P,                                               \
                             cudaSurfaceBoundaryMode m = cudaBoundaryModeTrap) {                                 \
    __nv_tex_surf_handler("__isurf" #dim "write_v2", &v, s, ZL_UNP A, m);                                        \
  }                                                                                                              \
  ZL_T void surf##dim##read(T *r, cudaSurfaceObject_t s, ZL_UNP P,                                               \
                            cudaSurfaceBoundaryMode m = cudaBoundaryModeTrap) {                                  \
    __nv_tex_surf_handler("__isurf" #dim "read", r, s, ZL_UNP A, m);                                             \
  }                                                                                                              \
  ZL_T T surf##dim##read(cudaSurfaceObject_t s, ZL_UNP P, cudaSurfaceBoundaryMode m = cudaBoundaryModeTrap) {    \
    T r; surf##dim##read(&r, s, ZL_UNP A, m); return r;                                                          \
  }
ZL_SURF(1D, (int x), (x))
ZL_SURF(2D, (int x, int y), (x, y))
ZL_SURF(3D, (int x, int y, int z), (x, y, z))
ZL_SURF(1DLayered, (int x, int layer), (x, layer))
ZL_SURF(2DLayered, (int x, int y, int layer), (x, y, layer))
#undef ZL_SURF
#undef ZL_UNP
#undef ZL_T
#endif
#endif
