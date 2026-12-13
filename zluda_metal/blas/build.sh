#!/bin/sh
# cuBLAS device code: gen_kernels.py -> MLIR (GPU dialect) -> AIR -> AGX object (../mlir/build.sh). Writes OUT
# (default blas/zluda_blas.agx.o, the checked-in copy build.rs uses without MLIR).
here=$(dirname "$0")
exec sh "$here/../mlir/build.sh" "$here/gen_kernels.py" "${1:-$here/zluda_blas.agx.o}"
