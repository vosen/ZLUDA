#!/usr/bin/env bash
# Links test_link.c the way an application built against CUDA's libraries is linked (by their sonames, here links
# to libzluda_metal.so) and runs it on the AGX backend. Only clang is used.
#   run.sh [LIB]   (default: the workspace's target/release/libzluda_metal.so)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
lib="$(realpath "${1:-$here/../../../target/release/libzluda_metal.so}")"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
names="libcuda.so.1 libcublas.so.12 libcublasLt.so.12 libcufft.so.11 libcurand.so.10 libcusparse.so.12
       libcusolver.so.11 libcudnn.so.9 libnvidia-ml.so.1"
link=()
for n in $names; do
    ln -s "$lib" "$out/$n"
    link+=("-l:$n")
done
"${CC:-clang}" -std=c11 -D_DEFAULT_SOURCE -O1 -Wall -o "$out/test_link" "$here/test_link.c" -L"$out" "${link[@]}" -lm
# every soname is a separate DT_NEEDED entry; the dynamic linker loads the one file once
readelf -d "$out/test_link" | grep -c NEEDED | xargs echo "NEEDED entries:"
ZLUDA_METAL_BACKEND="${ZLUDA_METAL_BACKEND:-agx}" LD_LIBRARY_PATH="$out" "$out/test_link"
