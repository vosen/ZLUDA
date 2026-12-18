#!/usr/bin/env python3
"""tinygrad's CUDA backend on ZLUDA: a set of tinygrad operations run on the CUDA device (ZLUDA as libcuda,
tinygrad's own PTX renderer: no NVRTC, no NVIDIA library) and on tinygrad's CPU device, compared.

  cd TINYGRAD_CHECKOUT && PYTHONPATH=$PWD CC=clang CUDA_PATH=.../libzluda_metal.so DEV=CUDA:PTX \
      [ZLUDA_METAL_BACKEND=sw] python3 .../ops_vs_cpu.py [CASE ...]

tinygrad (MIT) is not vendored; any recent checkout works. It needs cuMemHostRegister /
cuMemHostGetDevicePointer (CPU buffers mapped for the device) and cuStreamWaitValue32 / cuStreamWriteValue32.
"""
import random, math, sys
from tinygrad import Tensor, dtypes
rnd = random.Random(0)
def rt(*shape, lo=-1.0, hi=1.0):
    n = math.prod(shape); return [rnd.uniform(lo, hi) for _ in range(n)], shape
def mk(data, shape, dev): return Tensor(data, device=dev).reshape(shape)
def flat(x):
    out = []
    def f(v):
        if isinstance(v, list): [f(w) for w in v]
        else: out.append(float(v))
    f(x); return out
cases = {
  "matmul": (lambda T: T[0] @ T[1], [(32, 40), (40, 24)]),
  "conv2d": (lambda T: T[0].conv2d(T[1], padding=1), [(2, 3, 12, 12), (4, 3, 3, 3)]),
  "softmax": (lambda T: T[0].softmax(axis=-1), [(8, 37)]),
  "logsumexp": (lambda T: T[0].logsumexp(axis=1), [(6, 50)]),
  "layernorm": (lambda T: T[0].layernorm(), [(4, 64)]),
  "elementwise": (lambda T: (T[0].exp() * T[1].sin() + T[0].sqrt().abs() - T[1].tanh()).sigmoid(), [(17, 19), (17, 19)]),
  "reduce_max_argmax": (lambda T: T[0].max(axis=0) + T[0].argmax(axis=1).float().sum(), [(33, 21)]),
  "cumsum": (lambda T: T[0].cumsum(axis=1), [(5, 70)]),
  "attention": (lambda T: T[0].scaled_dot_product_attention(T[1], T[2]), [(2, 4, 16, 8), (2, 4, 16, 8), (2, 4, 16, 8)]),
  "maxpool": (lambda T: T[0].max_pool2d(kernel_size=(2, 2)), [(2, 3, 8, 8)]),
  "gather": (lambda T: T[0].gather(1, (T[1].abs() * 9).int()), [(6, 10), (6, 4)]),
  "half": (lambda T: (T[0].half() @ T[1].half()).float(), [(16, 32), (32, 8)]),
  "where_clip": (lambda T: (T[0] > 0).where(T[0], T[1]).clip(-0.5, 0.5), [(40,), (40,)]),
}
only = sys.argv[1:]
bad = 0
for name, (fn, shapes) in cases.items():
    if only and name not in only: continue
    datas = [rt(*s) for s in shapes]
    try:
        g = flat(fn([mk(d, s, "CUDA") for d, s in datas]).tolist())
        r = flat(fn([mk(d, s, "CPU") for d, s in datas]).tolist())
        err = max((abs(a - b) / max(1.0, abs(b)) for a, b in zip(g, r)), default=0.0)
        tol = 2e-2 if name == "half" else 1e-4
        ok = len(g) == len(r) and err <= tol
        bad += not ok
        print(f"{'ok  ' if ok else 'FAIL'} {name:20s} n={len(g):5d} max rel err {err:.2e}")
    except Exception as e:
        bad += 1
        print(f"ERR  {name:20s} {type(e).__name__}: {str(e)[:200]}")
print("failures", bad)
