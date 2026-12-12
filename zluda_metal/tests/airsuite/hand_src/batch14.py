"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 14: a module for the debug platform, PTX ISA 11.6).
  - dbg_build_shape: `.target sm_80, debug` with .file (with and without timestamp / size), .loc (function_name,
    inlined_at), DWARF sections (labels, label sums and differences, negative and .b16 / .b64 values) and the shape of
    an unoptimized build: every value through a stack frame in a .local depot (%SP / %SPL, cvta.local, generic loads
    and stores), a .func called inside a { .param ... } block. c[i] = a[i] + scale(b[i], 2.0) for i < n, with n not a
    multiple of the block (the guard), values whose results are exact.
The PTX is written by hand from the ISA text (the same module as ptx/src/test/debug_module_hand.ptx); Python computes
the .expect lists."""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "cases", "hand")


def lst(vals, fmt="%d", per=8):
    vals = [fmt % v for v in vals]
    return "{\n" + ",\n".join("    " + ", ".join(vals[i:i + per]) for i in range(0, len(vals), per)) + "\n}"


def write(name, text, *args):
    for a in args:
        assert "@@" in text, name
        text = text.replace("@@", str(a), 1)
    assert "@@" not in text, name
    with open(os.path.join(OUT, name + ".ptx"), "w") as f:
        f.write(text.lstrip("\n"))


N, TOTAL = 200, 256
A = [float((i * 7) % 61 - 30) for i in range(TOTAL)]
B = [float((i * 5) % 37 - 18) / 4 for i in range(TOTAL)]
C = [A[i] + B[i] * 2.0 if i < N else -1.0 for i in range(TOTAL)]

write("dbg_build_shape", r"""// a module for the debug platform (PTX ISA 11.6) in the shape of an unoptimized build; written by hand
.version 7.5
.target sm_80, debug
.address_size 64

.file 1 "vector.c"
.file 2 "helpers.h", 1700000000, 2048

.func (.param .b32 scale_ret) scale(
    .param .b32 scale_x,
    .param .b32 scale_k
)
{
    .local .align 4 .b8 __local_depot0[8];
    .reg .b64 %SP;
    .reg .b64 %SPL;
    .reg .f32 %f<5>;
    .reg .b64 %rd<3>;

func_begin0:
    .loc 2 3 0
    mov.u64 %SPL, __local_depot0;
    cvta.local.u64 %SP, %SPL;
    ld.param.f32 %f1, [scale_x];
    ld.param.f32 %f2, [scale_k];
    add.u64 %rd1, %SP, 0;
    add.u64 %rd2, %SPL, 0;
    st.local.f32 [%rd2], %f1;
    st.local.f32 [%rd2+4], %f2;
    .loc 2 4 12
    ld.local.f32 %f3, [%rd2];
    ld.local.f32 %f4, [%rd2+4];
    mul.rn.f32 %f3, %f3, %f4;
    st.param.f32 [scale_ret], %f3;
    .loc 2 5 1
    ret;
func_end0:
}

.visible .entry vector_scale_add(
    .param .u64 vector_scale_add_param_0,
    .param .u64 vector_scale_add_param_1,
    .param .u64 vector_scale_add_param_2,
    .param .u32 vector_scale_add_param_3
)
{
    .local .align 8 .b8 __local_depot1[40];
    .reg .b64 %SP;
    .reg .b64 %SPL;
    .reg .pred %p<2>;
    .reg .f32 %f<6>;
    .reg .b32 %r<8>;
    .reg .b64 %rd<20>;

func_begin1:
    .loc 1 10 0
    mov.u64 %SPL, __local_depot1;
    cvta.local.u64 %SP, %SPL;
    ld.param.u64 %rd1, [vector_scale_add_param_0];
    ld.param.u64 %rd2, [vector_scale_add_param_1];
    ld.param.u64 %rd3, [vector_scale_add_param_2];
    ld.param.u32 %r1, [vector_scale_add_param_3];
    cvta.to.global.u64 %rd4, %rd3;
    cvta.global.u64 %rd5, %rd4;
    cvta.to.global.u64 %rd6, %rd2;
    cvta.global.u64 %rd7, %rd6;
    cvta.to.global.u64 %rd8, %rd1;
    cvta.global.u64 %rd9, %rd8;
    add.u64 %rd10, %SP, 0;
    st.u64 [%rd10], %rd9;
    st.u64 [%rd10+8], %rd7;
    st.u64 [%rd10+16], %rd5;
    st.u32 [%rd10+24], %r1;
    .loc 1 12 13
    mov.u32 %r2, %ctaid.x;
    mov.u32 %r3, %ntid.x;
    mul.lo.s32 %r4, %r2, %r3;
    mov.u32 %r5, %tid.x;
    add.s32 %r6, %r4, %r5;
    st.u32 [%rd10+28], %r6;
    .loc 1 13 9
    ld.u32 %r7, [%rd10+24];
    setp.ge.s32 %p1, %r6, %r7;
    @%p1 bra BB1_2;
    bra.uni BB1_1;

BB1_1:
    .loc 1 14 21
    ld.u64 %rd11, [%rd10];
    ld.s32 %rd12, [%rd10+28];
    shl.b64 %rd13, %rd12, 2;
    add.s64 %rd14, %rd11, %rd13;
    ld.f32 %f1, [%rd14];
    ld.u64 %rd15, [%rd10+8];
    add.s64 %rd16, %rd15, %rd13;
    ld.f32 %f2, [%rd16];
    .loc 1 14 14
    .loc 2 4 12, function_name info_string0, inlined_at 1 14 14
    mov.f32 %f3, 0f40000000;
    {
    .reg .b32 temp_param_reg;
    .param .b32 param0;
    st.param.f32 [param0], %f2;
    .param .b32 param1;
    st.param.f32 [param1], %f3;
    .param .b32 retval0;
    call.uni (retval0), scale, (param0, param1);
    ld.param.f32 %f4, [retval0];
    }
    .loc 1 14 10
    add.rn.f32 %f5, %f1, %f4;
    ld.u64 %rd17, [%rd10+16];
    add.s64 %rd18, %rd17, %rd13;
    st.f32 [%rd18], %f5;
    .loc 1 15 3
    bra.uni BB1_2;

BB1_2:
    .loc 1 16 1
    ret;
func_end1:
}

.section .debug_abbrev
{
    .b8 1, 17, 1, 37, 8, 19, 5, 3, 8, 0, 0
    .b8 2, 46, 0, 3, 8, 0, 0
    .b8 0
}
.section .debug_info
{
    .b32 info_end-info_begin
info_begin:
    .b16 2
    .b32 .debug_abbrev
    .b8 8
    .b8 1
    .b8 104, 97, 110, 100, 0
    .b16 12
    .b8 118, 101, 99, 116, 111, 114, 46, 99, 0
    .b8 2
    .b32 info_string0
    .b32 .debug_str+6
    .b64 func_begin1
    .b64 func_end1
    .b32 -1, 3, -99
    .b8 -11, 0
    .b16 -5, 65535
    .b64 -1
info_end:
}
.section .debug_str
{
info_string0:
    .b8 115, 99, 97, 108, 101, 0
    .b8 118, 101, 99, 116, 111, 114, 95, 115, 99, 97, 108, 101, 95, 97, 100, 100, 0
}
.section .debug_loc
{
    .b64 func_begin0
    .b64 func_end0
    .b16 1
    .b8 80
    .b64 0, 0
}

.buffer A .f32 = @@;
.buffer B .f32 = @@;
.buffer C .f32 = @@;
.launch vector_scale_add <<< 4, 64 >>> (A, B, C, @@);
.expect C .f32 = @@;
""", lst(A, "%r"), lst(B, "%r"), lst([-1.0] * TOTAL, "%r"), N, lst(C, "%r"))

if __name__ == "__main__":
    print("batch 14 written")
