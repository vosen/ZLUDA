#!/usr/bin/env bash
# Every __nv_* of clang's libdevice declarations resolves inside zl_libdevice.bc: the PTX has no external calls.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
FEDORA=/scratch/fedora-clang
if [ -z "${CLANG:-}" ]; then CLANG="$FEDORA/usr/bin/clang++"; export LD_LIBRARY_PATH="$FEDORA/usr/lib64"; fi
BC="${BC:-/scratch/cudart-build/zl_libdevice.bc}"
W="${WORK:-/scratch/cudart-build/coverage}"; mkdir -p "$W"
RES="$("$CLANG" -print-resource-dir)"
python3 "$here/gen_coverage.py" "$RES/include/__clang_cuda_libdevice_declares.h" "$W/coverage.cu"
"$CLANG" -x cuda --cuda-device-only -nocudainc -nocudalib --cuda-gpu-arch=sm_70 -O3 -S -I"$here" \
  -Xclang -mlink-builtin-bitcode -Xclang "$BC" -o "$W/coverage.ptx" "$W/coverage.cu"
kernels=$(grep -c "^\.visible \.entry" "$W/coverage.ptx")
ext=$(grep -cE "^\.extern \.func|^\.(extern|weak) " "$W/coverage.ptx" || true)
calls=$(grep -E "^\s+call" "$W/coverage.ptx" | grep -v "__llvm_libc\|zlm" | wc -l || true)
f64=$(grep -c "\.f64" "$W/coverage.ptx" || true)
echo "kernels: $kernels, extern declarations: $ext, calls: $calls"
grep -E "^\.extern \.func" "$W/coverage.ptx" | head || true
[ "$ext" -eq 0 ]
