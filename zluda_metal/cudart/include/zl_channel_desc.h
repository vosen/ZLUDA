/* cudaCreateChannelDesc<T>(): the channel description of each vector type (our own; from the documented
   semantics: x/y/z/w are the channel widths in bits, f the kind) */
#pragma once
#define ZL_CHDESC(T, X, Y, Z, W, F)                                                                             \
  template <> inline struct cudaChannelFormatDesc cudaCreateChannelDesc<T>(void) {                            \
    return cudaCreateChannelDesc(X, Y, Z, W, F);                                                                \
  }
#define ZL_CHDESC4(T, B, F)                                                                                     \
  ZL_CHDESC(T, B, 0, 0, 0, F) ZL_CHDESC(T##1, B, 0, 0, 0, F) ZL_CHDESC(T##2, B, B, 0, 0, F)                 \
  ZL_CHDESC(T##4, B, B, B, B, F)
ZL_CHDESC(char, 8, 0, 0, 0, cudaChannelFormatKindSigned)
ZL_CHDESC(signed char, 8, 0, 0, 0, cudaChannelFormatKindSigned)
ZL_CHDESC(unsigned char, 8, 0, 0, 0, cudaChannelFormatKindUnsigned)
ZL_CHDESC(char1, 8, 0, 0, 0, cudaChannelFormatKindSigned)
ZL_CHDESC(char2, 8, 8, 0, 0, cudaChannelFormatKindSigned)
ZL_CHDESC(char4, 8, 8, 8, 8, cudaChannelFormatKindSigned)
ZL_CHDESC(uchar1, 8, 0, 0, 0, cudaChannelFormatKindUnsigned)
ZL_CHDESC(uchar2, 8, 8, 0, 0, cudaChannelFormatKindUnsigned)
ZL_CHDESC(uchar4, 8, 8, 8, 8, cudaChannelFormatKindUnsigned)
ZL_CHDESC4(short, 16, cudaChannelFormatKindSigned)
ZL_CHDESC(unsigned short, 16, 0, 0, 0, cudaChannelFormatKindUnsigned)
ZL_CHDESC(ushort1, 16, 0, 0, 0, cudaChannelFormatKindUnsigned)
ZL_CHDESC(ushort2, 16, 16, 0, 0, cudaChannelFormatKindUnsigned)
ZL_CHDESC(ushort4, 16, 16, 16, 16, cudaChannelFormatKindUnsigned)
ZL_CHDESC4(int, 32, cudaChannelFormatKindSigned)
ZL_CHDESC(unsigned int, 32, 0, 0, 0, cudaChannelFormatKindUnsigned)
ZL_CHDESC(uint1, 32, 0, 0, 0, cudaChannelFormatKindUnsigned)
ZL_CHDESC(uint2, 32, 32, 0, 0, cudaChannelFormatKindUnsigned)
ZL_CHDESC(uint4, 32, 32, 32, 32, cudaChannelFormatKindUnsigned)
ZL_CHDESC4(float, 32, cudaChannelFormatKindFloat)
#undef ZL_CHDESC4
#undef ZL_CHDESC
