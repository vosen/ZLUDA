#!/usr/bin/env python3
"""Generates coverage.cu: one kernel per __nv_* function declared in clang's __clang_cuda_libdevice_declares.h.
Compiled with zl_libdevice.bc linked in, the PTX must not call or declare any external function (check_coverage.sh).
"""
import re, sys
decl = open(sys.argv[1]).read()
decl = re.sub(r"\s+", " ", decl)
out = ['#include "prelude.h"', "#define __CUDA__ 1", "#define CUDA_VERSION 9000", "#include <__clang_cuda_libdevice_declares.h>"]
n = 0
for m in re.finditer(r"__DEVICE__ ([\w ]+?\*?) (__nv_\w+)\(([^)]*)\);", decl):
    ret, name, args = m.group(1).strip(), m.group(2), m.group(3)
    params = [a.strip() for a in args.split(",") if a.strip()]
    vals = []
    for i, p in enumerate(params):
        t = re.sub(r"\b__\w+$", "", p).strip()
        if t.endswith("*"):
            vals.append(f"({t})(buf + 64)")
        else:
            vals.append(f"*({t} *)(buf + {8 * i})")
    call = f"{name}({', '.join(vals)})"
    body = call + ";" if ret == "void" else f"*({ret} *)(buf + 128) = {call};"
    out.append(f"__global__ void t_{name}(char *buf) {{ {body} }}")
    n += 1
open(sys.argv[2], "w").write("\n".join(out) + "\n")
print(n, "functions")
