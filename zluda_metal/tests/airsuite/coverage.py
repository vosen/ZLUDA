#!/usr/bin/env python3
"""Instruction coverage of the AIR pipeline suite against the PTX ISA's instruction set, special registers
(chapter 10) and directives (chapter 11).

The list below is the ISA's instruction set by chapter (PTX ISA 9.7, "Instructions"), written from the ISA's table
of contents; SREGS and DIRECTIVES are the sections of chapters 10 and 11. For each instruction (and the variants that are separate instructions in the ISA, e.g. add.cc) it
counts the cases in cases/ whose module uses it, and lists those no case uses. An instruction marked with a
reason is outside what the Metal route can do; the report shows the reason.

    python3 coverage.py            # summary and the uncovered instructions
    python3 coverage.py -v         # every instruction with its case count
    python3 coverage.py --strict   # exit status 1 if an instruction without a reason is uncovered
"""
import argparse
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "ptxconf"))
import ptxconf  # noqa: E402

# (chapter, [instruction patterns]); a pattern is an opcode with optional required qualifiers, matched against
# each instruction's dotted name: "add.cc" needs both "add" and the ".cc" qualifier
ISA = [
    ("9.7.1 Integer Arithmetic", ["add", "sub", "mul", "mad", "clmad", "mul24", "mad24", "sad", "div", "rem", "abs",
                                  "neg", "min", "max", "popc", "clz", "bfind", "fns", "brev", "bfe", "bfi", "szext",
                                  "bmsk", "dp4a", "dp2a"]),
    ("9.7.2 Extended-Precision Integer Arithmetic", ["add.cc", "addc", "sub.cc", "subc", "mad.cc", "madc"]),
    ("9.7.3 Floating-Point", ["testp", "copysign", "add.f32", "sub.f32", "mul.f32", "fma.f32", "mad.f32",
                              "div.f32", "abs.f32", "neg.f32", "min.f32", "max.f32", "rcp.f32", "rcp.f64",
                              "rcp.approx.ftz.f64", "sqrt.f32", "sqrt.f64", "rsqrt.f32", "rsqrt.approx.ftz.f64",
                              "sin", "cos", "lg2", "ex2", "tanh", "add.f64", "sub.f64", "mul.f64", "fma.f64",
                              "div.f64"]),
    ("9.7.4 Half Precision Floating-Point", ["add.f16", "sub.f16", "mul.f16", "fma.f16", "neg.f16", "abs.f16",
                                             "min.f16", "max.f16", "add.f16x2", "fma.f16x2", "min.f16x2",
                                             "add.bf16", "fma.bf16", "min.bf16", "add.bf16x2", "fma.bf16x2",
                                             "tanh.f16", "ex2.f16"]),
    ("9.7.5 Mixed Precision Floating-Point", ["add.f32.f16", "sub.f32.f16", "fma.f32.f16",
                                              "mul.f32x2||mul.bf16x2.f16x2",
                                              "add.f32.bf16"]),
    # packed narrow floating point: .cdtype .e5m2x4 / .e4m3x4 (an alternative is written a|b)
    ("9.7.6 Alternate Floating-Point", ["add.e5m2x4|e4m3x4", "sub.e5m2x4|e4m3x4", "mul.e5m2x4|e4m3x4",
                                        "fma.e5m2x4|e4m3x4"]),
    ("9.7.7 Comparison and Selection", ["set", "setp", "selp", "slct"]),
    ("9.7.8 Half Precision Comparison", ["set.f16x2", "setp.f16x2", "setp.f16", "setp.bf16"]),
    ("9.7.9 Logic and Shift", ["and", "or", "xor", "not", "cnot", "lop3", "shf", "shl", "shr"]),
    ("9.7.10 Data Movement and Conversion", ["mov", "shfl", "shfl.sync", "prmt", "ld", "ld.global.nc", "ldu", "st",
                                              "st.async", "multimem.st.async", "st.bulk", "multimem.ld_reduce",
                                              "multimem.st", "multimem.red", "prefetch", "prefetchu", "applypriority",
                                              "applypriority.async.bulk", "applypriority.async.bulk.tensor",
                                              "discard", "createpolicy", "isspacep", "cvta", "cvt", "cvt.pack",
                                              "mapa", "getctarank", "cp.async", "cp.async.commit_group",
                                              "cp.async.wait_group", "cp.async.wait_all", "cp.async.bulk",
                                              "cp.reduce.async.bulk", "cp.async.bulk.prefetch",
                                              "multimem.cp.async.bulk", "multimem.cp.reduce.async.bulk",
                                              "cp.async.bulk.tensor", "cp.reduce.async.bulk.tensor",
                                              "cp.async.bulk.prefetch.tensor", "cp.async.bulk.commit_group",
                                              "cp.async.bulk.wait_group", "tensormap.replace", "tensormap.query",
                                              "spcompress", "spdecompress"]),
    ("9.7.11 Fabric", ["fabric.try_get", "fabric.try_put", "fabric.try_red", "fabric.try_pullred", "fabric.submit",
                       "fabric.wait", "fabric.try_get.tensor", "fabric.try_put.tensor", "fabric.try_red.tensor",
                       "fabric.try_atom"]),
    ("9.7.12 Texture", ["tex", "tld4", "txq", "istypep"]),
    ("9.7.13 Surface", ["suld", "sust", "sured", "suq"]),
    ("9.7.14 Control Flow", ["bra", "brx.idx", "call", "ret", "exit"]),
    ("9.7.15 Parallel Synchronization and Communication", [
        "bar.sync", "bar.arrive", "bar.red", "barrier.sync", "bar.warp.sync", "barrier.cluster", "membar", "fence",
        "atom", "red", "red.async", "multimem.red.async", "vote", "vote.sync", "match", "activemask", "redux",
        "griddepcontrol", "elect", "mbarrier.init", "mbarrier.inval", "mbarrier.expect_tx", "mbarrier.complete_tx",
        "mbarrier.arrive", "mbarrier.arrive_drop", "cp.async.mbarrier.arrive", "mbarrier.test_wait",
        "mbarrier.try_wait", "mbarrier.pending_count", "mbarrier.check_layout", "tensormap.cp_fenceproxy",
        "clusterlaunchcontrol.try_cancel", "clusterlaunchcontrol.query_cancel"]),
    ("9.7.16 Warp Level Matrix Multiply-Accumulate", ["wmma.load", "wmma.store", "wmma.mma", "mma", "ldmatrix",
                                                      "stmatrix", "movmatrix", "mma.sp", "mma.sp::ordered_metadata"]),
    ("9.7.17 Asynchronous Warpgroup Level Matrix", ["wgmma.mma_async", "wgmma.mma_async.sp", "wgmma.fence",
                                                    "wgmma.commit_group", "wgmma.wait_group"]),
    ("9.7.18 TensorCore 5th Generation", ["tcgen05.alloc", "tcgen05.dealloc", "tcgen05.relinquish_alloc_permit",
                                          "tcgen05.ld", "tcgen05.st", "tcgen05.wait", "tcgen05.cp", "tcgen05.shift",
                                          "tcgen05.mma", "tcgen05.mma.sp", "tcgen05.mma.ws", "tcgen05.mma.ws.sp",
                                          "tcgen05.fence", "tcgen05.commit"]),
    ("9.7.19 Stack Manipulation", ["stacksave", "stackrestore", "alloca"]),
    ("9.7.20 Video", ["vadd", "vsub", "vabsdiff", "vmin", "vmax", "vshl", "vshr", "vmad", "vset", "vadd2", "vsub2",
                      "vavrg2", "vabsdiff2", "vmin2", "vmax2", "vset2", "vadd4", "vsub4", "vavrg4", "vabsdiff4",
                      "vmin4", "vmax4", "vset4"]),
    ("9.7.21 Miscellaneous", ["brkpt", "nanosleep", "pmevent", "trap", "setmaxnreg", "trace.mark"]),
]
# instructions the Metal route cannot have (reason shown in the report)
OUTSIDE = {}

# chapter 10: (section, [register names]); a name ending in a digit range stands for each of them
SREGS = [
    ("10.1", ["%tid"]), ("10.2", ["%ntid"]), ("10.3", ["%laneid"]), ("10.4", ["%warpid"]), ("10.5", ["%nwarpid"]),
    ("10.6", ["%ctaid"]), ("10.7", ["%nctaid"]), ("10.8", ["%smid"]), ("10.9", ["%nsmid"]), ("10.10", ["%gridid"]),
    ("10.11", ["%is_explicit_cluster"]), ("10.12", ["%clusterid"]), ("10.13", ["%nclusterid"]),
    ("10.14", ["%cluster_ctaid"]), ("10.15", ["%cluster_nctaid"]), ("10.16", ["%cluster_ctarank"]),
    ("10.17", ["%cluster_nctarank"]), ("10.18", ["%lanemask_eq"]), ("10.19", ["%lanemask_le"]),
    ("10.20", ["%lanemask_lt"]), ("10.21", ["%lanemask_ge"]), ("10.22", ["%lanemask_gt"]),
    ("10.23", ["%clock", "%clock_hi"]), ("10.24", ["%clock64"]),
    ("10.25", ["%%pm%d" % i for i in range(8)]), ("10.26", ["%%pm%d_64" % i for i in range(8)]),
    ("10.27", ["%%envreg%d" % i for i in range(32)]),
    ("10.28", ["%globaltimer", "%globaltimer_lo", "%globaltimer_hi"]),
    ("10.29", ["%reserved_smem_offset_begin", "%reserved_smem_offset_end", "%reserved_smem_offset_cap",
               "%reserved_smem_offset_0", "%reserved_smem_offset_1"]),
    ("10.30", ["%total_smem_size"]), ("10.31", ["%aggr_smem_size"]), ("10.32", ["%dynamic_smem_size"]),
    ("10.33", ["%current_graph_exec"]), ("10.34", ["%perctamemoryoffset"]), ("10.35", ["%perctamemorysize"]),
    ("10.36", ["%locality_domain_id"]), ("10.37", ["%locality_domain_supplemental_sm"]),
]

# chapter 11: (section, directive)
DIRECTIVES = [
    ("11.1.1", ".version"), ("11.1.2", ".target"), ("11.1.3", ".address_size"), ("11.2.1", ".metadata_section"),
    ("11.3.1", ".entry"), ("11.3.2", ".func"), ("11.3.3", ".alias"), ("11.4.1", ".branchtargets"),
    ("11.4.2", ".calltargets"), ("11.4.3", ".callprototype"), ("11.5.1", ".maxnreg"), ("11.5.2", ".maxntid"),
    ("11.5.3", ".reqntid"), ("11.5.4", ".minnctapersm"), ("11.5.5", ".maxnctapersm"), ("11.5.6", ".noreturn"),
    ("11.5.7", ".pragma"), ("11.5.8", ".abi_preserve"), ("11.5.9", ".abi_preserve_control"),
    ("11.5.10", ".minperctamemory"), ("11.6.1", "@@DWARF"), ("11.6.2", ".section"), ("11.6.3", ".file"),
    ("11.6.4", ".loc"), ("11.6.5", ".loc_intermediate"), ("11.6.6", ".nv_intermediate_source_section"),
    ("11.7.1", ".extern"), ("11.7.2", ".visible"), ("11.7.3", ".weak"), ("11.7.4", ".common"),
    ("11.8.1", ".reqnctapercluster"), ("11.8.2", ".explicitcluster"), ("11.8.3", ".maxclusterrank"),
    ("11.9.1", ".blocksareclusters"), ("11.9.2", ".language"),
]

# directives no case can use, with the reason
DIRECTIVES_OUTSIDE = {
    "@@DWARF": "deprecated in PTX ISA 2.0 and kept for legacy PTX ISA version 1.x code (11.6): .section replaces it",
}


def word_used(word, text):
    """the register or directive as a whole word of the module text"""
    return re.search(r"(?<![\w.%@])" + re.escape(word) + r"(?![\w])", text) is not None

INSTR = re.compile(r"^\s*(?:\{\s*)?(?:@!?%?\w+\s+)?([a-z][a-z0-9_]*(?:\.[\w:]+)*)", re.M)


def names_in(module):
    """dotted instruction names of a module (directives and labels excluded)"""
    out = set()
    for line in module.split("\n"):
        s = line.strip()
        if not s or s.startswith(".") or s.startswith("//") or s.endswith(":") or s in ("{", "}"):
            continue
        for st in s.split(";"):
            m = INSTR.match(st)
            if m:
                out.add(m.group(1))
    return out


def matches(pattern, name):
    # alternatives: a || b (whole patterns), a|b (one qualifier)
    if "||" in pattern:
        return any(matches(x, name) for x in pattern.split("||"))
    p = pattern.split(".")
    n = name.split(".")
    if n[0] != p[0]:
        return False
    # a component with a qualifier counts as itself: wait::ld is wait (tcgen05.wait::ld)
    rest = set(n[1:]) | {x.split("::")[0] for x in n[1:]}
    return all(any(alt in rest for alt in q.split("|")) for q in p[1:])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-v", action="store_true")
    ap.add_argument("--strict", action="store_true")
    a = ap.parse_args()
    cases = []
    for root, _, files in os.walk(os.path.join(HERE, "cases")):
        for f in files:
            if f.endswith(".ptx"):
                p = os.path.join(root, f)
                module, _ = ptxconf.split_program(open(p, errors="replace").read())
                cases.append((os.path.relpath(p, os.path.join(HERE, "cases")), names_in(ptxconf.strip_comments(module))))
    total = covered = 0
    missing = []
    for chapter, instrs in ISA:
        rows = []
        for ins in instrs:
            n = sum(1 for _, names in cases if any(matches(ins, x) for x in names))
            total += 1
            if n or ins in OUTSIDE:
                covered += 1
            else:
                missing.append((chapter, ins))
            rows.append((ins, n))
        c = sum(1 for _, n in rows if n)
        print("%-52s %3d / %3d" % (chapter, c, len(rows)))
        if a.v:
            for ins, n in rows:
                print("    %-28s %5d%s" % (ins, n, ("  (" + OUTSIDE[ins] + ")") if ins in OUTSIDE else ""))
    print("instructions covered: %d / %d" % (covered, total))
    if missing:
        print("not covered:")
        for chapter, ins in missing:
            print("    %-52s %s" % (chapter, ins))
    # chapters 10 and 11, in the modules' text
    texts = []
    for root, _, files in os.walk(os.path.join(HERE, "cases")):
        for f in files:
            if f.endswith(".ptx"):
                module, _ = ptxconf.split_program(open(os.path.join(root, f), errors="replace").read())
                texts.append(ptxconf.strip_comments(module))
    for title, groups in (("special registers", [(sec, names) for sec, names in SREGS]),
                          ("directives", [(sec, [d]) for sec, d in DIRECTIVES])):
        n_all = n_cov = 0
        gaps = []
        for sec, names in groups:
            for nm in names:
                n = sum(1 for t in texts if word_used(nm, t))
                n_all += 1
                why = DIRECTIVES_OUTSIDE.get(nm)
                n_cov += n > 0 or why is not None
                if not n and why is None:
                    gaps.append((sec, nm))
                if a.v or (why and not n):
                    print("    %-8s %-36s %5d%s" % (sec, nm, n, "  (" + why + ")" if why else ""))
        print("%s covered: %d / %d" % (title, n_cov, n_all))
        for sec, nm in gaps:
            print("    not covered: %-8s %s" % (sec, nm))
        missing += gaps
    return 1 if a.strict and missing else 0


if __name__ == "__main__":
    sys.exit(main())
