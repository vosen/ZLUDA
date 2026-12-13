#!/bin/sh
# Device code of the CUDA libraries (cuBLAS, cuFFT, cuRAND, cuSPARSE): a generator script's MLIR (GPU dialect) ->
# AIR -> AGX object, by the LLVM fork's mlir-opt (MLIR_OPT).   build.sh GEN.py OUT.agx.o
set -e
here=$(dirname "$0")
gen=$1
out=$2
mlir_opt=${MLIR_OPT:-$here/../../../llvm-project/build/bin/mlir-opt}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
PYTHONPATH="$here${PYTHONPATH:+:$PYTHONPATH}" python3 "$gen" > "$tmp/kernels.mlir"
"$mlir_opt" "$tmp/kernels.mlir" --convert-scf-to-cf --convert-gpu-to-air=use-bare-ptr-memref-call-conv=1 \
    --convert-math-to-llvm --finalize-memref-to-llvm --convert-arith-to-llvm --convert-cf-to-llvm \
    --reconcile-unrealized-casts --gpu-module-to-binary -o "$tmp/binary.mlir"
python3 "$here/extract_binary.py" "$tmp/binary.mlir" "$out"
