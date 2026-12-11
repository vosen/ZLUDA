#!/usr/bin/env python3
"""Predicted times of representative cuFFT transforms (src/fft.rs) on the AGX Performance Simulator.

Each case makes a plan, runs it once with ZLUDA_AGX_STATS set and sums the predicted time (time_us) of the
launches the execution made (one JSON line per launch; plan creation is not counted). Results are not checked
here (tests/fft/test_fft.py does that).

  bench_fft.py [--lib LIB] [-k SUBSTR] [-x SUBSTR] [--json OUT]
"""
import argparse
import ctypes
import json
import os
import sys
import tempfile

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

c_int, c_void_p = ctypes.c_int, ctypes.c_void_p
STATS = os.path.join(tempfile.mkdtemp(prefix="zluda-fft-bench-"), "stats.jsonl")
os.environ["ZLUDA_AGX_STATS"] = STATS
R2C, C2R, C2C, D2Z, Z2D, Z2Z = 0x2A, 0x2C, 0x29, 0x6A, 0x6C, 0x69
FWD = -1
rng = np.random.default_rng(11)

# (name, dims, kind, batch)
CASES = [
    ("c2c 256 x1024", [256], C2C, 1024),
    ("c2c 1024 x256", [1024], C2C, 256),
    ("c2c 4096 x64", [4096], C2C, 64),
    ("c2c 65536 x4", [65536], C2C, 4),
    ("c2c 1000 x256", [1000], C2C, 256),
    ("c2c 997 x64", [997], C2C, 64),
    ("r2c 1024 x256", [1024], R2C, 256),
    ("c2r 1024 x256", [1024], C2R, 256),
    ("c2c 256x256", [256, 256], C2C, 1),
    ("r2c 512x512", [512, 512], R2C, 1),
    ("c2c 64x64x64", [64, 64, 64], C2C, 1),
    ("z2z 1024 x64", [1024], Z2Z, 64),
]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=os.path.join(HERE, "..", "..", "target", "release", "libzluda_metal.so"))
    ap.add_argument("-k", action="append", help="only the cases containing one of these")
    ap.add_argument("-x", action="append", help="not the cases containing one of these")
    ap.add_argument("--json")
    a = ap.parse_args()
    os.environ["ZLUDA_METAL_BACKEND"] = "agx"
    cu = ptxconf.Cuda(a.lib)
    lib = cu.l
    res = {}
    for name, dims, kind, batch in CASES:
        if (a.k and not any(k in name for k in a.k)) or (a.x and any(x in name for x in a.x)):
            continue
        n = int(np.prod(dims))
        last = dims[-1]
        if kind in (R2C, D2Z):
            ni, no = n, n // last * (last // 2 + 1)
        elif kind in (C2R, Z2D):
            ni, no = n // last * (last // 2 + 1), n
        else:
            ni = no = n
        dbl = kind in (D2Z, Z2D, Z2Z)
        real_t, cplx_t = (np.float64, np.complex128) if dbl else (np.float32, np.complex64)
        in_t = real_t if kind in (R2C, D2Z) else cplx_t
        out_t = real_t if kind in (C2R, Z2D) else cplx_t
        x = rng.standard_normal(ni * batch)
        if np.dtype(in_t).kind == "c":
            x = x + 1j * rng.standard_normal(ni * batch)
        pi = cu.alloc(np.ascontiguousarray(x.astype(in_t)).tobytes())
        po = cu.alloc(bytes(no * batch * np.dtype(out_t).itemsize))
        h = c_int()
        nd = (c_int * len(dims))(*dims)
        st = lib.cufftPlanMany(ctypes.byref(h), len(dims), nd, None, 1, 0, None, 1, 0, kind, batch)
        if st != 0:
            print("%-20s plan status %d" % (name, st), flush=True)
            continue
        open(STATS, "w").close()
        ex = {C2C: "C2C", Z2Z: "Z2Z", R2C: "R2C", D2Z: "D2Z", C2R: "C2R", Z2D: "Z2D"}[kind]
        f = getattr(lib, "cufftExec" + ex)
        if kind in (C2C, Z2Z):
            st = f(h.value, c_void_p(pi), c_void_p(po), FWD)
        else:
            st = f(h.value, c_void_p(pi), c_void_p(po))
        cu.l.cuCtxSynchronize()
        lines = [json.loads(s) for s in open(STATS)]
        t = sum(s["time_us"] or 0 for s in lines)
        res[name] = t
        print("%-20s %10.1f us  (%d launches: %s)%s" % (name, t, len(lines), ", ".join(sorted({s["kernel"] for s in lines})),
                                                       "" if st == 0 else "  status %d" % st), flush=True)
        lib.cufftDestroy(h.value)
    if a.json:
        json.dump(res, open(a.json, "w"), indent=1)


main()
