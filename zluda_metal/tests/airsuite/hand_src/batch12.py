"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 12: the directives of the ISA's chapter 11 that no other
case uses, and the special registers they enable):
  - .alias (11.3.3), .calltargets (11.4.2), .noreturn (11.5.6), .abi_preserve / .abi_preserve_control (11.5.8, 11.5.9,
    also on a .callprototype);
  - .maxntid / .reqntid (11.5.2, 11.5.3): a launch within the limits runs, one that exceeds them fails ("Exceeding the
    maximum number of threads results in a runtime error or kernel launch failure", "Specifying a different CTA
    dimension at launch will result in a runtime error or kernel launch failure"); .minnctapersm, .maxnctapersm and
    .pragma "nounroll" (module, entry and statement level) only tune the compilation: the results are unchanged;
  - .minperctamemory (11.5.10) with %perctamemoryoffset / %perctamemorysize (10.34, 10.35): the size is 0 (no per-CTA
    memory) or a multiple of 1024 that is at least the directive's, and each CTA's slice is its own;
  - the debugging directives (11.6): .target ..., debug, .file (with timestamp and size), .loc (with function_name and
    inlined_at), .section with every dwarf-line form, .loc_intermediate and .nv_intermediate_source_section: they carry
    debug information only;
  - the linking directives (11.7): a .weak function and variable, .common variables (one initialized);
  - .explicitcluster, .maxclusterrank (11.8.2, 11.8.3) and .blocksareclusters (11.9.1): a launch that gives no cluster
    dimension to an .explicitcluster kernel fails; with .blocksareclusters the grid counts clusters of
    .reqnctapercluster CTAs;
  - .language (11.9.2).
@@DWARF (11.6.1) is not used: it is "supported for legacy PTX ISA version 1.x code" only.
The PTX is written by hand from the ISA text; Python computes the .expect lists."""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "cases", "hand")


def lst(vals, fmt="0x%X", per=8):
    vals = [fmt % v for v in vals]
    return "{\n" + ",\n".join("    " + ", ".join(vals[i:i + per]) for i in range(0, len(vals), per)) + "\n}"


def hdr(target="sm_90", version="8.7"):
    return ".version %s\n.target %s\n.address_size 64\n" % (version, target)


def write(name, text, *args):
    for a in args:
        assert "@@" in text, name
        text = text.replace("@@", str(a), 1)
    assert "@@" not in text, name
    with open(os.path.join(OUT, name + ".ptx"), "w") as f:
        f.write(text.lstrip("\n"))


# out[t] = y: the common tail of a kernel (%t thread index, %y value, %o the output pointer)
STORE = """    mul.wide.u32 %a, %t, 4;
    add.u64 %a, %o, %a;
    st.global.u32 [%a], %y;
    ret;"""
PROLOGUE = """    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;"""

write("dir_alias", hdr("sm_80", "8.0") + r"""
// .alias bar, foo: "Program can use either fAlias or fAlisee identifiers to reference function defined with fAliasee"
// spec: PTX ISA 11.3.3 .alias
.visible .func (.param .u32 r) twice(.param .u32 p)
{
    .reg .u32 %v;
    ld.param.u32 %v, [p];
    mad.lo.u32 %v, %v, 2, 7;
    st.param.u32 [r], %v;
    ret;
}
.visible .func (.param .u32 r) twice_alias(.param .u32 p);
.alias twice_alias, twice;

.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %x, %y;
    .reg .u64 %o, %a;
""" + PROLOGUE + r"""
    {
        .param .u32 pa;
        .param .u32 ra;
        st.param.u32 [pa], %t;
        call (ra), twice, (pa);
        ld.param.u32 %x, [ra];
    }
    {
        .param .u32 pb;
        .param .u32 rb;
        st.param.u32 [pb], %x;
        call (rb), twice_alias, (pb);
        ld.param.u32 %y, [rb];
    }
""" + STORE + r"""
}

.buffer OUT .u32 [64];
.launch k <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([4 * t + 21 for t in range(64)], "%d"))

write("dir_calltargets", hdr("sm_80", "8.0") + r"""
// an indirect call with a .calltargets list naming its possible targets (t % 3 selects one)
// spec: PTX ISA 11.4.2 .calltargets, 9.7.12.4 call
.func (.param .u32 r) f_add(.param .u32 p)
{
    .reg .u32 %v;
    ld.param.u32 %v, [p];
    add.u32 %v, %v, 100;
    st.param.u32 [r], %v;
    ret;
}
.func (.param .u32 r) f_mul(.param .u32 p)
{
    .reg .u32 %v;
    ld.param.u32 %v, [p];
    mul.lo.u32 %v, %v, 3;
    st.param.u32 [r], %v;
    ret;
}
.func (.param .u32 r) f_xor(.param .u32 p)
{
    .reg .u32 %v;
    ld.param.u32 %v, [p];
    xor.b32 %v, %v, 0x55;
    st.param.u32 [r], %v;
    ret;
}

.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %s, %y;
    .reg .u64 %o, %a, %fp;
    .reg .pred %p1, %p2;
tgts: .calltargets f_add, f_mul, f_xor;
""" + PROLOGUE + r"""
    rem.u32 %s, %t, 3;
    setp.eq.u32 %p1, %s, 1;
    setp.eq.u32 %p2, %s, 2;
    mov.u64 %fp, f_add;
    @%p1 mov.u64 %fp, f_mul;
    @%p2 mov.u64 %fp, f_xor;
    {
        .param .u32 pa;
        .param .u32 ra;
        st.param.u32 [pa], %t;
        call (ra), %fp, (pa), tgts;
        ld.param.u32 %y, [ra];
    }
""" + STORE + r"""
}

.buffer OUT .u32 [96];
.launch k <<< 1, 96 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([(t + 100, t * 3, t ^ 0x55)[t % 3] for t in range(96)], "%d"))

write("dir_noreturn", hdr("sm_80", "8.0") + r"""
// a .noreturn function that ends the thread (exit): the calling threads never store
// spec: PTX ISA 11.5.6 .noreturn, 9.7.12.6 exit
.func stop .noreturn
{
    exit;
}

.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %y;
    .reg .u64 %o, %a;
    .reg .pred %p;
""" + PROLOGUE + r"""
    and.b32 %y, %t, 3;
    setp.eq.u32 %p, %y, 1;
    @%p call stop;
    add.u32 %y, %t, 1000;
""" + STORE + r"""
}

.buffer OUT .u32 [64];
.launch k <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([0 if t % 4 == 1 else t + 1000 for t in range(64)], "%d"))

write("dir_abi_preserve", hdr("sm_80", "9.0") + r"""
// .abi_preserve / .abi_preserve_control on a function (called directly) and on a .callprototype (an indirect call)
// spec: PTX ISA 11.5.8 .abi_preserve, 11.5.9 .abi_preserve_control, 11.4.3 .callprototype
.func (.param .b32 out[2]) pair(.param .b32 in[2]) .abi_preserve 8 .abi_preserve_control 4
{
    .reg .b32 %a, %b, %c;
    ld.param.b32 %a, [in];
    ld.param.b32 %b, [in+4];
    add.u32 %c, %a, %b;
    st.param.b32 [out], %c;
    sub.u32 %c, %a, %b;
    st.param.b32 [out+4], %c;
    ret;
}
.func (.param .b32 r) sq(.param .b32 p) .abi_preserve_control 2
{
    .reg .b32 %v;
    ld.param.b32 %v, [p];
    mul.lo.u32 %v, %v, %v;
    st.param.b32 [r], %v;
    ret;
}

.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %y, %u, %w;
    .reg .u64 %o, %a, %fp;
""" + PROLOGUE + r"""
    {
        .param .b32 i[2];
        .param .b32 r[2];
        add.u32 %u, %t, 50;
        st.param.b32 [i], %u;
        st.param.b32 [i+4], %t;
        call (r), pair, (i);
        ld.param.b32 %u, [r];
        ld.param.b32 %w, [r+4];
    }
    mov.u64 %fp, pair;
    {
        .param .b32 i2[2];
        .param .b32 r2[2];
        st.param.b32 [i2], %u;
        st.param.b32 [i2+4], %w;
proto: .callprototype (.param .b32 po[2]) _ (.param .b32 pi[2]) .abi_preserve 8 .abi_preserve_control 4;
        call (r2), %fp, (i2), proto;
        ld.param.b32 %u, [r2];
    }
    {
        .param .b32 p;
        .param .b32 q;
        st.param.b32 [p], %u;
        call (q), sq, (p);
        ld.param.b32 %y, [q];
    }
""" + STORE + r"""
}

.buffer OUT .u32 [64];
.launch k <<< 1, 64 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([((2 * t + 50) + 50) ** 2 & 0xFFFFFFFF for t in range(64)], "%d"))


def ntid_case(name, directive, block, note):
    bx, by, bz = block
    n = bx * by * bz
    write(name, hdr("sm_80", "8.0") + r"""
// @@
// spec: PTX ISA 11.5.2 .maxntid, 11.5.3 .reqntid, 11.5.4 .minnctapersm, 11.5.5 .maxnctapersm, 10.2 %ntid
.visible .entry k(.param .u64 p_out) @@
{
    .reg .u32 %t, %x, %y, %z, %v;
    .reg .u64 %o, %a;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    // the linear thread index, and ntid.x * 10000 + ntid.y * 100 + ntid.z + tid.x
    mov.u32 %x, %tid.x;
    mov.u32 %y, %tid.y;
    mov.u32 %z, %tid.z;
    mov.u32 %v, %ntid.y;
    mad.lo.u32 %t, %z, %v, %y;
    mov.u32 %v, %ntid.x;
    mad.lo.u32 %t, %t, %v, %x;
    mul.lo.u32 %v, %v, 10000;
    mov.u32 %y, %ntid.y;
    mad.lo.u32 %v, %y, 100, %v;
    mov.u32 %y, %ntid.z;
    add.u32 %v, %v, %y;
    add.u32 %y, %v, %x;
    mul.wide.u32 %a, %t, 4;
    add.u64 %a, %o, %a;
    st.global.u32 [%a], %y;
    ret;
}

.buffer OUT .u32 [@@];
.launch k <<< 1, (@@, @@, @@) >>> (OUT);
.expect OUT .u32 = @@;
""", note, directive, n, bx, by, bz,
          lst([bx * 10000 + by * 100 + bz + (i % bx) for i in range(n)], "%d"))


ntid_case("dir_reqntid_3d", ".reqntid 8, 4, 2", (8, 4, 2), ".reqntid 8, 4, 2 launched with that block")
ntid_case("dir_maxntid_3d", ".maxntid 16, 16, 4", (16, 8, 2), ".maxntid 16, 16, 4 (1024 threads) launched with 16 x 8 x 2")
ntid_case("dir_minnctapersm", ".maxntid 128 .minnctapersm 4", (64, 2, 1),
          ".maxntid 128 with .minnctapersm 4 (a hint: the results are unchanged)")
ntid_case("dir_maxnctapersm", ".maxntid 256 .maxnctapersm 2", (128, 1, 1),
          ".maxntid 256 with the deprecated .maxnctapersm 2 (a hint)")


def ntid_fail(name, directive, block, note):
    bx, by, bz = block
    write(name, hdr("sm_80", "8.0") + r"""
// @@: the launch must fail
// spec: PTX ISA 11.5.2 .maxntid, 11.5.3 .reqntid
// expect-launch-error: .
.visible .entry k(.param .u64 p_out) @@
{
    .reg .u64 %o;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    st.global.u32 [%o], 1;
    ret;
}

.buffer OUT .u32 [1];
.launch k <<< 1, (@@, @@, @@) >>> (OUT);
""", note, directive, bx, by, bz)


ntid_fail("dir_reqntid_mismatch", ".reqntid 64", (32, 1, 1), ".reqntid 64 launched with 32 threads")
ntid_fail("dir_reqntid_mismatch_dims", ".reqntid 16, 4", (4, 16, 1),
          ".reqntid 16, 4 launched with 4 x 16 (the same count, other dimensions)")
ntid_fail("dir_maxntid_exceeded", ".maxntid 64", (128, 1, 1), ".maxntid 64 launched with 128 threads")

write("dir_pragma_nounroll", hdr("sm_80", "8.0") + r"""
// .pragma "nounroll" at module, entry and statement level (in a loop header): no effect on the results
// spec: PTX ISA 11.5.7 .pragma, 12.1 "nounroll"
.pragma "nounroll";

.visible .entry k(.param .u64 p_out)
.pragma "nounroll";
{
    .reg .u32 %t, %i, %y, %v;
    .reg .u64 %o, %a;
    .reg .pred %p;
""" + PROLOGUE + r"""
    mov.u32 %i, 0;
    mov.u32 %y, 0;
LOOP:
    .pragma "nounroll";
    mad.lo.u32 %v, %i, %i, %t;
    add.u32 %y, %y, %v;
    add.u32 %i, %i, 1;
    setp.lt.u32 %p, %i, 10;
    @%p bra LOOP;
""" + STORE + r"""
}

.buffer OUT .u32 [32];
.launch k <<< 1, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([sum(i * i + t for i in range(10)) for t in range(32)], "%d"))

write("dir_minperctamemory", hdr("sm_80", "9.4") + r"""
// .minperctamemory 2048 with %perctamemoryoffset / %perctamemorysize: the size is 0 (no per-CTA global memory) or a
// multiple of 1024 that is at least 2048; then each CTA writes 2048 bytes of its slice (its CTA index and the word
// index) and reads them back after a barrier, and the slices of consecutive CTAs are the size apart (the "pitch").
// OUT[cta] is 1 when every check of that CTA holds; OUT[8 + cta] is 1 when the pitch holds (OFF holds the offsets).
// spec: PTX ISA 11.5.10 .minperctamemory, 10.34 %perctamemoryoffset, 10.35 %perctamemorysize
.visible .entry k(.param .u64 p_out, .param .u64 p_off) .minperctamemory 2048
{
    .reg .u32 %t, %c, %s, %v, %w, %i, %ok;
    .reg .u64 %o, %a, %b;
    .reg .pred %p, %q;
    .shared .u32 bad;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    setp.eq.u32 %q, %t, 0;
    @%q st.shared.u32 [bad], 0;
    bar.sync 0;
    mov.u32 %s, %perctamemorysize;
    setp.eq.u32 %p, %s, 0;
    @%p bra DONE;
    // a multiple of 1024, at least 2048
    and.b32 %v, %s, 1023;
    setp.ne.u32 %q, %v, 0;
    @%q st.shared.u32 [bad], 1;
    setp.lt.u32 %q, %s, 2048;
    @%q st.shared.u32 [bad], 2;
    mov.u64 %b, %perctamemoryoffset;
    // 512 words: thread t writes words t, t + 128, ...
    mov.u32 %i, %t;
W:
    mad.lo.u32 %v, %c, 65536, %i;
    mul.wide.u32 %a, %i, 4;
    add.u64 %a, %b, %a;
    st.global.u32 [%a], %v;
    add.u32 %i, %i, 128;
    setp.lt.u32 %q, %i, 512;
    @%q bra W;
    bar.sync 0;
    membar.gl;
    mov.u32 %i, %t;
R:
    mad.lo.u32 %v, %c, 65536, %i;
    mul.wide.u32 %a, %i, 4;
    add.u64 %a, %b, %a;
    ld.global.u32 %w, [%a];
    setp.ne.u32 %q, %w, %v;
    @%q st.shared.u32 [bad], 3;
    add.u32 %i, %i, 128;
    setp.lt.u32 %q, %i, 512;
    @%q bra R;
    // the pitch: offset(cta) - offset(0) = cta * size, published through OFF[cta]
    setp.eq.u32 %q, %t, 0;
    @!%q bra DONE;
    ld.param.u64 %a, [p_off];
    cvta.to.global.u64 %a, %a;
    mul.wide.u32 %b, %c, 8;
    add.u64 %a, %a, %b;
    mov.u64 %b, %perctamemoryoffset;
    st.global.u64 [%a], %b;
DONE:
    bar.sync 0;
    setp.eq.u32 %q, %t, 0;
    @!%q bra END;
    ld.shared.u32 %v, [bad];
    setp.eq.u32 %q, %v, 0;
    selp.u32 %ok, 1, 0, %q;
    mul.wide.u32 %a, %c, 4;
    add.u64 %a, %o, %a;
    st.global.u32 [%a], %ok;
END:
    ret;
}

// a second kernel checks the pitch: OFF[c] - OFF[0] = c * size for every CTA c (or every OFF 0 with size 0)
.visible .entry pitch(.param .u64 p_out, .param .u64 p_off) .minperctamemory 2048
{
    .reg .u32 %c, %s;
    .reg .u64 %o, %f, %a, %x, %y, %d, %e;
    .reg .pred %q;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    ld.param.u64 %f, [p_off];
    cvta.to.global.u64 %f, %f;
    mov.u32 %c, %tid.x;
    mov.u32 %s, %perctamemorysize;
    ld.global.u64 %x, [%f];
    mul.wide.u32 %a, %c, 8;
    add.u64 %a, %f, %a;
    ld.global.u64 %y, [%a];
    sub.u64 %d, %y, %x;
    mul.wide.u32 %e, %c, %s;
    setp.eq.u64 %q, %d, %e;
    mul.wide.u32 %a, %c, 4;
    add.u64 %a, %o, %a;
    @%q st.global.u32 [%a+32], 1;
    ret;
}

.buffer OUT .u32 [16];
.buffer OFF .u64 [8];
.launch k <<< 8, 128 >>> (OUT, OFF);
.launch pitch <<< 1, 8 >>> (OUT, OFF);
.expect OUT .u32 = @@;
""", lst([1] * 16, "%d"))

write("dir_debug_sections", hdr("sm_80, debug", "8.0") + r"""
// the debugging directives: .target debug, .file (with timestamp and size), .loc (with function_name / inlined_at
// and label + immediate), .section with labels, .b8 / .b16 / .b32 / .b64 lines, negative numbers, label, label + imm
// and label difference: debug information only, the results are those without it
// spec: PTX ISA 11.6 Debugging Directives (11.6.2 .section, 11.6.3 .file, 11.6.4 .loc), 11.1.2 .target (debug)
.file 1 "kernel.cu"
.file 2 "inline.h", 1339013327, 64118

.func (.param .u32 r) sq(.param .u32 p)
{
    .reg .u32 %v;
    .loc 2 9 3
    ld.param.u32 %v, [p];
    .loc 2 10 5
    mul.lo.u32 %v, %v, %v;
    st.param.u32 [r], %v;
    ret;
}

.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %x, %y;
    .reg .u64 %o, %a;
    .reg .pred %p;
    .loc 1 20 1
""" + PROLOGUE + r"""
    .loc 1 21 3
    .loc 2 9 3, function_name info_string0, inlined_at 1 21 3
    add.u32 %x, %t, 3;
    setp.lt.u32 %p, %x, 8;
    .loc 1 22 3
    .loc 2 10 5, function_name info_string1, inlined_at 1 22 3
    .loc 2 11 7, function_name .debug_str+8, inlined_at 2 10 5
L1:
    @%p add.u32 %x, %x, 100;
    {
        .param .u32 pa;
        .param .u32 ra;
        st.param.u32 [pa], %x;
        call (ra), sq, (pa);
        ld.param.u32 %y, [ra];
    }
    .loc 1 30 0
""" + STORE + r"""
}

.section .debug_str
{
info_string0:
    .b8 115, 113, 0, 0, 0, 0, 0, 0
info_string1:
    .b8 107, 0
}
.section .debug_abbrev
{
    .b8 1, 17, 1, 0, 0, 0
}
.section .debug_loc
{
    .b64 0, 0
}
.section .debug_info
{
    .b32 Linfo_end - Linfo_begin
Linfo_begin:
    .b8 2, 0
    .b32 .debug_abbrev
    .b8 8, 1, 108, 103, -11, 255, -128
    .b16 -5, 65535, 7
    .b32 3, 37, 176, -99
    .b32 info_string1
    .b32 .debug_loc+0x4
    .b32 info_string0+2
    .b64 -1, 0x123456789
    .b64 info_string1
    .b64 Linfo_end - Linfo_begin
Linfo_end:
}

.buffer OUT .u32 [32];
.launch k <<< 1, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([((t + 3 + 100) if t + 3 < 8 else (t + 3)) ** 2 for t in range(32)], "%d"))

write("dir_loc_intermediate", hdr("sm_80", "9.4") + r"""
// .loc_intermediate after .loc, and .nv_intermediate_source_section with two code blocks: debug information only
// spec: PTX ISA 11.6.5 .loc_intermediate, 11.6.6 .nv_intermediate_source_section
.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %y;
    .reg .u64 %o, %a;
    .loc 1 11 15
    .loc_intermediate 2 137 23
    ld.param.u64 %o, [p_out];
    .loc 1 12 15
    cvta.to.global.u64 %o, %o;
    .loc 1 13 3
    .loc_intermediate 3 24 0
    mov.u32 %t, %tid.x;
    .loc 1 14 3
    .loc_intermediate 2 140 9
    mad.lo.u32 %y, %t, 7, 3;
    .loc 1 15 3
""" + STORE + r"""
}
.file 1 "./kernel.cu"
.file 2 "./tile_a.ir"
.file 3 "./tile_b.ir"
.nv_intermediate_source_section {
    .code_block {
        .ir_name:        "TileIR"
        .sourceFileName: 2
        .source_begin
            func a(x) { return 7 * x + 3; }
            multi-line { text } with ; and . characters
        .source_end
    }
    .code_block {
        .ir_name:        "TileIR"
        .sourceFileName: 3
        .source_begin
            func b() {}
        .source_end
    }
}

.buffer OUT .u32 [32];
.launch k <<< 1, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([7 * t + 3 for t in range(32)], "%d"))

write("dir_weak_common", hdr("sm_80", "8.0") + r"""
// .weak function and variable (the module's own definitions: no other symbol of the name), .common variables (one
// initialized, one not: "Only one object file can initialize a common symbol")
// spec: PTX ISA 11.7.3 .weak, 11.7.4 .common, 5.4 (variable initializers)
.weak .global .u32 wvar = 77;
.common .global .u32 cinit = 1000;
.common .global .u32 ccount;

.weak .func (.param .u32 r) wf(.param .u32 p)
{
    .reg .u32 %v, %w;
    ld.param.u32 %v, [p];
    ld.global.u32 %w, [wvar];
    add.u32 %v, %v, %w;
    st.param.u32 [r], %v;
    ret;
}

.visible .entry k(.param .u64 p_out)
{
    .reg .u32 %t, %x, %y, %c;
    .reg .u64 %o, %a;
""" + PROLOGUE + r"""
    {
        .param .u32 pa;
        .param .u32 ra;
        st.param.u32 [pa], %t;
        call (ra), wf, (pa);
        ld.param.u32 %x, [ra];
    }
    ld.global.u32 %c, [cinit];
    add.u32 %y, %x, %c;
    atom.global.add.u32 %c, [ccount], 1;
""" + STORE + r"""
}

// ccount counts the threads: read back by a second launch
.visible .entry rd(.param .u64 p_out)
{
    .reg .u32 %c;
    .reg .u64 %o;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    ld.global.u32 %c, [ccount];
    st.global.u32 [%o+256], %c;
    ret;
}

.buffer OUT .u32 [65];
.launch k <<< 1, 64 >>> (OUT);
.launch rd <<< 1, 1 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([t + 77 + 1000 for t in range(64)] + [64], "%d"))

write("dir_explicitcluster", hdr("sm_90", "8.0") + r"""
// .explicitcluster with .reqnctapercluster 2: the cluster dimension comes from the directive; each CTA writes
// %cluster_nctarank * 100 + %cluster_ctarank * 10 + %nclusterid.x
// spec: PTX ISA 11.8.2 .explicitcluster, 11.8.1 .reqnctapercluster, 10.x %cluster_nctarank / %cluster_ctarank
.visible .entry k(.param .u64 p_out) .explicitcluster .reqnctapercluster 2
{
    .reg .u32 %c, %v, %w;
    .reg .u64 %o, %a;
    .reg .pred %q;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %v, %tid.x;
    setp.ne.u32 %q, %v, 0;
    @%q bra END;
    mov.u32 %c, %ctaid.x;
    mov.u32 %v, %cluster_nctarank;
    mul.lo.u32 %v, %v, 100;
    mov.u32 %w, %cluster_ctarank;
    mad.lo.u32 %v, %w, 10, %v;
    mov.u32 %w, %nclusterid.x;
    add.u32 %v, %v, %w;
    mul.wide.u32 %a, %c, 4;
    add.u64 %a, %o, %a;
    st.global.u32 [%a], %v;
END:
    ret;
}

.buffer OUT .u32 [6];
.launch k <<< 6, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([200 + 10 * (c % 2) + 3 for c in range(6)], "%d"))

write("dir_explicitcluster_missing", hdr("sm_90", "8.0") + r"""
// .explicitcluster without .reqnctapercluster, launched without a cluster dimension: "otherwise program will fail with
// runtime error or kernel launch failure"
// spec: PTX ISA 11.8.2 .explicitcluster
// expect-launch-error: .
.visible .entry k(.param .u64 p_out) .explicitcluster
{
    .reg .u64 %o;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    st.global.u32 [%o], 1;
    ret;
}

.buffer OUT .u32 [1];
.launch k <<< 2, 32 >>> (OUT);
""")

write("dir_maxclusterrank", hdr("sm_90", "8.0") + r"""
// .maxclusterrank 4, launched without a cluster dimension: clusters of one CTA (at most 4), so %cluster_nctarank 1,
// %cluster_ctarank 0 and %nclusterid.x the number of CTAs
// spec: PTX ISA 11.8.3 .maxclusterrank
.visible .entry k(.param .u64 p_out) .maxclusterrank 4
{
    .reg .u32 %c, %v, %w;
    .reg .u64 %o, %a;
    .reg .pred %q;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %v, %tid.x;
    setp.ne.u32 %q, %v, 0;
    @%q bra END;
    mov.u32 %c, %ctaid.x;
    mov.u32 %v, %cluster_nctarank;
    mul.lo.u32 %v, %v, 100;
    mov.u32 %w, %cluster_ctarank;
    mad.lo.u32 %v, %w, 10, %v;
    mov.u32 %w, %nclusterid.x;
    add.u32 %v, %v, %w;
    mul.wide.u32 %a, %c, 4;
    add.u64 %a, %o, %a;
    st.global.u32 [%a], %v;
END:
    ret;
}

.buffer OUT .u32 [3];
.launch k <<< 3, 32 >>> (OUT);
.expect OUT .u32 = { 103, 103, 103 };
""")

write("dir_blocksareclusters", hdr("sm_90", "9.0") + r"""
// .blocksareclusters with .reqntid 32 and .reqnctapercluster 2: the launch's grid (3) counts clusters, so there are
// 6 CTAs of 32 threads; each CTA writes %nctaid.x * 1000 + %nclusterid.x * 100 + %cluster_nctarank * 10 +
// %cluster_ctarank at OUT[%ctaid.x]
// spec: PTX ISA 11.9.1 .blocksareclusters
.visible .entry k(.param .u64 p_out) .reqntid 32 .reqnctapercluster 2 .blocksareclusters
{
    .reg .u32 %c, %v, %w;
    .reg .u64 %o, %a;
    .reg .pred %q;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mov.u32 %v, %tid.x;
    setp.ne.u32 %q, %v, 0;
    @%q bra END;
    mov.u32 %c, %ctaid.x;
    mov.u32 %v, %nctaid.x;
    mul.lo.u32 %v, %v, 1000;
    mov.u32 %w, %nclusterid.x;
    mad.lo.u32 %v, %w, 100, %v;
    mov.u32 %w, %cluster_nctarank;
    mad.lo.u32 %v, %w, 10, %v;
    mov.u32 %w, %cluster_ctarank;
    add.u32 %v, %v, %w;
    mul.wide.u32 %a, %c, 4;
    add.u64 %a, %o, %a;
    st.global.u32 [%a], %v;
END:
    ret;
}

.buffer OUT .u32 [6];
.launch k <<< 3, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([6000 + 300 + 20 + c % 2 for c in range(6)], "%d"))

write("dir_language", hdr("sm_80", "9.3") + r"""
// .language on an entry (names and an integer code) and on a function: no effect on the results
// spec: PTX ISA 11.9.2 .language
.func (.param .u32 r) inc(.param .u32 p) .language "nvvm", "PTX"
{
    .reg .u32 %v;
    ld.param.u32 %v, [p];
    add.u32 %v, %v, 9;
    st.param.u32 [r], %v;
    ret;
}

.visible .entry k(.param .u64 p_out) .language "ptx", "cuda c++", 0x7
{
    .reg .u32 %t, %y;
    .reg .u64 %o, %a;
""" + PROLOGUE + r"""
    {
        .param .u32 pa;
        .param .u32 ra;
        st.param.u32 [pa], %t;
        call (ra), inc, (pa);
        ld.param.u32 %y, [ra];
    }
""" + STORE + r"""
}

.buffer OUT .u32 [32];
.launch k <<< 1, 32 >>> (OUT);
.expect OUT .u32 = @@;
""", lst([t + 9 for t in range(32)], "%d"))

if __name__ == "__main__":
    print("batch 12 written")
