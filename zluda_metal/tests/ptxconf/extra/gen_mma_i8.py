#!/usr/bin/env python3
"""Writes mma_i8.ptx: dense mma.sync.m16n8k32.row.col.s32 with s8 / u8 operands in every combination, with and
without .satfinite (no overflow, so both give the same result), on random fragments; the expected results computed
here from PTX's documented fragment layout (lane g = lane / 4, t = lane % 4; A registers: row g k 4t.., row g + 8
k 4t.., row g k 16 + 4t.., row g + 8 k 16 + 4t..; B registers: column g k 4t.. and k 16 + 4t..; C / D: row g
columns 2t, 2t + 1, row g + 8 likewise)."""
import os, random
r = random.Random(1234)
out = [".version 8.0", ".target sm_80", ".address_size 64", ""]
tail = []
n = 0
for sat in ("", ".satfinite"):
    for at in ("s8", "u8"):
        for bt in ("s8", "u8"):
            k = f"k{n}"
            out += [f".visible .entry {k}(.param .u64 pa, .param .u64 pb, .param .u64 pc, .param .u64 po)", "{",
                    "    .reg .b32 %r<4>; .reg .b32 %A<4>; .reg .b32 %B<2>; .reg .b32 %C<4>; .reg .b32 %D<4>; .reg .b64 %rd<2>;",
                    "    mov.u32 %r0, %tid.x;",
                    "    ld.param.u64 %rd0, [pa]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
                    "    ld.global.v4.b32 {%A0, %A1, %A2, %A3}, [%rd0];",
                    "    ld.param.u64 %rd0, [pb]; mul.wide.u32 %rd1, %r0, 8; add.s64 %rd0, %rd0, %rd1;",
                    "    ld.global.v2.b32 {%B0, %B1}, [%rd0];",
                    "    ld.param.u64 %rd0, [pc]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
                    "    ld.global.v4.b32 {%C0, %C1, %C2, %C3}, [%rd0];",
                    f"    mma.sync.aligned.m16n8k32.row.col{sat}.s32.{at}.{bt}.s32 {{%D0, %D1, %D2, %D3}}, {{%A0, %A1, %A2, %A3}}, {{%B0, %B1}}, {{%C0, %C1, %C2, %C3}};",
                    "    ld.param.u64 %rd0, [po]; mul.wide.u32 %rd1, %r0, 16; add.s64 %rd0, %rd0, %rd1;",
                    "    st.global.v4.b32 [%rd0], {%D0, %D1, %D2, %D3};", "    ret;", "}", ""]
            A = [[r.randrange(256) for _ in range(32)] for _ in range(16)]
            B = [[r.randrange(256) for _ in range(8)] for _ in range(32)]
            C = [[r.randrange(-2**20, 2**20) for _ in range(8)] for _ in range(16)]
            val = lambda x, t: x - 256 if t == "s8" and x >= 128 else x
            pk = lambda xs: xs[0] | xs[1] << 8 | xs[2] << 16 | xs[3] << 24
            a, b, c, o = [], [], [], []
            for l in range(32):
                g, t = l // 4, l % 4
                a += [pk(A[g][4*t:4*t+4]), pk(A[g+8][4*t:4*t+4]), pk(A[g][16+4*t:20+4*t]), pk(A[g+8][16+4*t:20+4*t])]
                b += [pk([B[4*t+i][g] for i in range(4)]), pk([B[16+4*t+i][g] for i in range(4)])]
                for (row, col) in ((g, 2*t), (g, 2*t+1), (g+8, 2*t), (g+8, 2*t+1)):
                    c.append(C[row][col] & 0xFFFFFFFF)
                    d = C[row][col] + sum(val(A[row][kk], at) * val(B[kk][col], bt) for kk in range(32))
                    o.append(d & 0xFFFFFFFF)
            j = lambda v: "{ " + ", ".join(map(str, v)) + " }"
            tail += [f".buffer A{n} .u32 = {j(a)};", f".buffer B{n} .u32 = {j(b)};", f".buffer C{n} .u32 = {j(c)};",
                     f".buffer O{n} .u32 [128];", f".launch {k} <<< 1, 32 >>> (A{n}, B{n}, C{n}, O{n});",
                     f".expect O{n} .u32 = {j(o)};"]
            n += 1
open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "mma_i8.ptx"), "w").write("\n".join(out + tail) + "\n")
