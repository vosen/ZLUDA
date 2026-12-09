#!/usr/bin/env bash
# Builds zl_libdevice.bc: our own `__nv_*` device math library (see zl_libdevice.cpp), linked into CUDA device code
# with `-Xclang -mlink-builtin-bitcode -Xclang zl_libdevice.bc`. Only clang and LLVM libc's headers are used.
#   CLANG          clang++ with the NVPTX target (default: the Fedora clang extracted in /scratch/fedora-clang)
#   LLVM_LIBC_DIR  llvm-project/libc (header-only math: shared/math/*.h)
#   OUT            output bitcode (default /scratch/cudart-build/zl_libdevice.bc)
#   LIBC_MATH      LLVM libc math options; the default is LLVM libc's own GPU configuration
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
FEDORA=/scratch/fedora-clang
if [ -z "${CLANG:-}" ]; then
  CLANG="$FEDORA/usr/bin/clang++"
  export LD_LIBRARY_PATH="$FEDORA/usr/lib64${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
LLVM_LIBC_DIR="${LLVM_LIBC_DIR:-$(cd "$here/../../../../llvm-project/libc" && pwd)}"
OUT="${OUT:-/scratch/cudart-build/zl_libdevice.bc}"
LIBC_MATH="${LIBC_MATH:-(LIBC_MATH_SKIP_ACCURATE_PASS|LIBC_MATH_INTERMEDIATE_COMP_IN_FLOAT|LIBC_MATH_SMALL_TABLES|LIBC_MATH_NO_ERRNO|LIBC_MATH_NO_EXCEPT)}"
mkdir -p "$(dirname "$OUT")"
# no -ffreestanding: it marks every function "no-builtins", which LLVM will not inline into ordinary callers
"$CLANG" --target=nvptx64-nvidia-cuda -march=sm_70 -O3 -std=c++17 -nostdlibinc -DLIBC_FULL_BUILD \
  -fno-exceptions -fno-rtti -I"$LLVM_LIBC_DIR" -DLIBC_NAMESPACE=__llvm_libc_zl "-DLIBC_MATH=$LIBC_MATH" \
  -emit-llvm -c "$here/zl_libdevice.cpp" -o "$OUT"
echo "$OUT"
