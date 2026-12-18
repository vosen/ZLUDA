#!/bin/sh
# cuFFT device code: gen_kernels.py -> MLIR (GPU dialect) -> AIR -> AGX object, by the LLVM fork's mlir-opt
# (MLIR_OPT). Writes OUT (default fft/zluda_fft.agx.o, the checked-in copy build.rs uses without MLIR).
# AGX_FLAGS: the AGX backend options (default: wide constants and launch-computed divisors in uniforms, which the
# launcher fills from the .agx.kernels extensions 6 and 7; and runs of up to 8 double adds / multiplies sharing one
# branch to the general code, which cuts the software doubles' branches and operand checks: z2z 4096 -4%, 2048 x16
# -5%. Longer runs cost registers: a 2048-point kernel's 512 threads would no longer fit on a core)
set -e
here=$(dirname "$0")
out=${1:-$here/zluda_fft.agx.o}
mlir_opt=${MLIR_OPT:-$here/../../../llvm-project/build/bin/mlir-opt}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
python3 "$here/gen_kernels.py" > "$tmp/kernels.mlir"
"$mlir_opt" "$tmp/kernels.mlir" ${AGX_FLAGS--agx-uniform-constants -agx-launch-divisors -agx-soft-f64-slow-runs -agx-soft-f64-slow-runs-max=8} --convert-scf-to-cf --convert-gpu-to-air=use-bare-ptr-memref-call-conv=1 \
    --convert-math-to-llvm --finalize-memref-to-llvm --convert-arith-to-llvm --convert-cf-to-llvm \
    --reconcile-unrealized-casts --gpu-module-to-binary -o "$tmp/binary.mlir"
python3 "$here/../blas/extract_binary.py" "$tmp/binary.mlir" "$out"
