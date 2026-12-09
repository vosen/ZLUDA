#!/usr/bin/env bash
# Builds and runs float_only_check.cpp on the host (see there).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
CXX="${CXX:-clang++}"
LLVM_LIBC_DIR="${LLVM_LIBC_DIR:-$(cd "$here/../../../../../llvm-project/libc" && pwd)}"
LIBC_MATH="${LIBC_MATH:-(LIBC_MATH_SKIP_ACCURATE_PASS|LIBC_MATH_INTERMEDIATE_COMP_IN_FLOAT|LIBC_MATH_SMALL_TABLES|LIBC_MATH_NO_ERRNO|LIBC_MATH_NO_EXCEPT)}"
out="${TMPDIR:-/tmp}/zl_float_only_check"
"$CXX" -std=c++17 -O2 -ffp-contract=off -I"$LLVM_LIBC_DIR" -DLIBC_NAMESPACE=__llvm_libc_zl "-DLIBC_MATH=$LIBC_MATH" \
  "$here/float_only_check.cpp" -o "$out"
"$out"
