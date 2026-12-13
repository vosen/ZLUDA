#!/usr/bin/env python3
"""Instruction-form coverage of the AIR pipeline suite against the PTX ISA 9.4.

coverage.py counts instructions; this counts their forms. isa94_forms.json holds the rows of the ISA's "PTX ISA
Notes" / "Target ISA Notes" of every 9.7 instruction section: each row is an instruction form (an opcode with a
pattern over its qualifiers, types and operands) that some PTX ISA version or target introduced, with its section.
The rows were generated from the text of the PTX ISA 9.4 specification by PTX-formalization's
sail/ptx/gen_isa_table.py (the user's own model; ptx_isa_table.sail); `--import` refreshes the JSON from a checkout.

A form is covered when some instruction of some case matches its pattern. Forms that the ISA has removed (valid
only below a version) are reported apart. The pattern terms are those of ptx_isa.sail (isaTerm):
    m=a/b   some qualifier or type is a or b ("x::y" also counts as "x")     !...  negation of any term
    p=a/b   the first qualifier is a or b      x=a+b  not all of a, b        t=a/b,c/d  types in this order
    q=a,b   qualifiers in this order           d=a/b  the first type         n=K  exactly K types
    s=::a   some qualifier ends with ::a       o=K / o>K  operand count
    dp  the destination is d|p    ir  a [ ] operand starts with a register    rr  some operand is a register
    sk  the first operand is _    m2  the second operand is a [ ] operand

    python3 featcov.py                 # summary by section and the uncovered forms
    python3 featcov.py -v              # also the covered forms with a case each
    python3 featcov.py --import ../../../../PTX-formalization/sail/ptx/ptx_isa_table.sail
    python3 featcov.py --targets       # every case's .version / .target against the Notes of its forms, special
                                       # registers, directives and attributes (11.1.2's target rules); status 1 if
                                       # one does not allow them
"""
import argparse
import collections
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
TABLE = os.path.join(HERE, "isa94_forms.json")
CASES = os.path.join(HERE, "cases")

TY = {"u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64", "b8", "b16", "b32", "b64", "b128", "f16", "f32", "f64",
      "pred", "bf16", "tf32", "f16x2", "bf16x2", "s16x2", "u16x2", "u8x4", "s8x4", "f32x2", "ue5m3x2", "s2f6x2",
      "e4m3", "e5m2", "e4m3x2", "e5m2x2", "e4m3x4", "e5m2x4", "e2m3x2", "e3m2x2", "e2m3x4", "e3m2x4", "e2m1x2",
      "e2m1x4", "ue8m0x2", "ue8m0x4", "e2m1p4x4", "ue5m3", "e3m2", "e2m3", "e2m1", "ue8m0", "ue4m3", "u4", "s4",
      "u2", "s2", "b1"}


def import_sail(path):
    s = open(path).read()
    rows = []
    for m in re.finditer(r'^\s*"([^"]+)" => \[\|(.*?)\|\]', s, re.M | re.S):
        for r in re.finditer(r'\("([^"]*)", "([^"]*)", "([^"]*)"\)', m.group(2)):
            rows.append([m.group(1)] + list(r.groups()))
    return rows


# ------------------------------------------------------------------------------------------------ PTX instructions
def strip_comments(t):
    t = re.sub(r"/\*.*?\*/", " ", t, flags=re.S)
    return re.sub(r"//[^\n]*", "", t)


def split_top(s, sep=","):
    out, depth, cur = [], 0, ""
    for ch in s:
        if ch in "[{(":
            depth += 1
        elif ch in "]})":
            depth -= 1
        if ch == sep and depth == 0:
            out.append(cur.strip())
            cur = ""
        else:
            cur += ch
    if cur.strip():
        out.append(cur.strip())
    return out


INSN = re.compile(r"^\s*(?:@!?%?\w+\s+)?([a-z][a-z0-9_]*(?:\.[A-Za-z0-9_:]+)*)\s*(.*)$", re.S)


def instructions(text, operand_quals=False):
    """(opcode, qualifiers, types, operands) of every instruction statement of a PTX module; operand_quals: ld's
    address operand [a].unified (9.7.10.8 syntax) counted as the qualifier .unified, which the table names so"""
    body = strip_comments(text)
    # .nv_intermediate_source_section: the source text of another language between .source_begin / .source_end
    body = re.sub(r"\.source_begin\b.*?\.source_end\b", "", body, flags=re.S)
    # harness directives after the module (.buffer, .launch, .expect ...) are not PTX
    for stmt in body.split(";"):
        stmt = stmt.strip()
        while True:  # labels
            m = re.match(r"^[A-Za-z_$][\w$]*:\s*", stmt)
            if not m or stmt.startswith(("http",)):
                break
            stmt = stmt[m.end():]
        stmt = re.sub(r"^.*\{\s*", "", stmt) if re.match(r"^\.(visible|entry|func|weak|extern)", stmt) else stmt
        stmt = stmt.lstrip("{} \n\t")
        if not stmt or stmt.startswith("."):
            continue
        m = INSN.match(stmt)
        if not m:
            continue
        parts = m.group(1).split(".")
        base, rest = parts[0], parts[1:]
        mods = [p for p in rest if p not in TY]
        tys = [p for p in rest if p in TY]
        ops = split_top(m.group(2).replace("\n", " "))
        if operand_quals:
            mods += [o.rsplit(".", 1)[1] for o in ops if re.search(r"\]\s*\.unified$", o)]
        yield base, mods, tys, ops


# ------------------------------------------------------------------------------------------------ row patterns
# a pattern term that names a qualifier set (the syntax's name of it) matches the set's values
SET_NAMES = {"op_restrict": ("mbarrier_init",)}  # 9.7.15.4: .op_restrict = { .mbarrier_init }


def pre(m, a):
    return m == a or m.startswith(a + "::") or m in SET_NAMES.get(a, ())


def seq(names, groups):
    gi = 0
    for n in names:
        if gi < len(groups) and n in groups[gi].split("/"):
            gi += 1
    return gi == len(groups)


def term(t, mods, tys, ops):
    neg = t.startswith("!")
    u = t[1:] if neg else t
    k, v = u[:2], u[2:]
    names = mods + tys
    if k == "m=":
        r = any(any(pre(n, a) for n in names) for a in v.split("/"))
    elif k == "p=":
        # the half of mad{.hi,.lo}.cc / madc is its mode, not its first qualifier, in the table's rows (p=cc)
        lead = mods[1:] if mods and mods[0] in ("hi", "lo") and len(mods) > 1 and mods[1] == "cc" else mods
        r = bool(lead) and any(pre(lead[0], a) for a in v.split("/"))
    elif k == "x=":
        r = not all(any(pre(n, a) for n in names) for a in v.split("+"))
    elif k == "t=":
        r = seq(tys, v.split(","))
    elif k == "q=":
        r = seq(mods, v.split(","))
    elif k == "d=":
        r = bool(tys) and tys[0] in v.split("/")
    elif k == "n=":
        r = len(tys) == int(v)
    elif k == "o=":
        r = len(ops) == int(v)
    elif k == "o>":
        r = len(ops) > int(v)
    elif k == "s=":
        r = any(any(n.endswith(a) and n != a for a in v.split("/")) for n in mods)
    elif u == "dp":
        r = bool(ops) and "|" in ops[0]
    elif u == "ir":
        r = any(o.startswith("[") and re.match(r"\[\s*%", o) for o in ops)
    elif u == "rr":
        r = any(re.match(r"^-?!?%\w", o) for o in ops)
    elif u == "sk":
        r = bool(ops) and ops[0] == "_"
    elif u == "m2":
        r = len(ops) > 1 and ops[1].startswith("[")
    else:
        r = False
    return not r if neg else r


def matches(pattern, ins):
    _, mods, tys, ops = ins
    return all(term(t, mods, tys, ops) for t in pattern.split() if t)


# Rows of the table that are not instruction forms of the ISA's syntax: the table was made from the Notes, and a Note
# that names a qualifier of one form, or a set's name, became a row on every form of its section. Reported apart, not
# counted. (section, opcode, pattern) -> why
_ACC = "the .acc_prec qualifiers are ld_reduce's only (9.7.10.15 syntax); the Note does not name the form"
_F8 = "multimem.red's .redtype has no .e5m2 / .e4m3 types (9.7.10.15 syntax); they are .type's, of ld_reduce and st"
_PFU = "prefetchu has the one form prefetchu.L1 [a]; the qualifiers are prefetch's (9.7.10.16 syntax)"
_SETNAME = "the pattern names a set (%s), not a qualifier: its values are covered"
_MEMBAR = "a Note of fence filed under membar: membar.level / membar.proxy.proxykind take no such qualifier"
NOT_FORMS = {
    ("9.7.10.15", "multimem", "p=st x=async m=acc::f32"): _ACC,
    ("9.7.10.15", "multimem", "p=red x=async m=acc::f32"): _ACC,
    ("9.7.10.15", "multimem", "p=st x=async m=acc::f16"): _ACC,
    ("9.7.10.15", "multimem", "p=red x=async m=acc::f16"): _ACC,
    ("9.7.10.15", "multimem", "p=red x=async t=e5m2"): _F8,
    ("9.7.10.15", "multimem", "p=red x=async t=e5m2x2"): _F8,
    ("9.7.10.15", "multimem", "p=red x=async t=e5m2x4"): _F8,
    ("9.7.10.15", "multimem", "p=red x=async t=e4m3"): _F8,
    ("9.7.10.15", "multimem", "p=red x=async t=e4m3x2"): _F8,
    ("9.7.10.15", "multimem", "p=red x=async t=e4m3x4"): _F8,
    ("9.7.10.16", "prefetchu", "m=L1::evict_normal/L1::evict_unchanged/L1::evict_first/L1::evict_last/L1::no_allocate"):
        _PFU,
    ("9.7.10.16", "prefetchu", "m=tensormap"): _PFU,
    ("9.7.10.16", "prefetchu", "m=valid_addr"): _PFU,
    ("9.7.10.16", "prefetchu", "m=L1::32B"): _PFU,
    ("9.7.10.28.4.1", "cp", "p=async m=bulk x=prefetch x=tensor x=prefetch+tensor x=commit_group x=wait_group "
                            "m=report_mechanism"): _SETNAME % ".report_mechanism",
    ("9.7.10.28.4.3", "cp", "p=async m=bulk m=prefetch x=tensor m=L1::evict_normal/L1::evict_unchanged/L1::evict_first/"
                            "L1::evict_last/L1::no_allocate"):
        "cp.async.bulk.prefetch has L2 qualifiers only (9.7.10.28.4.3 syntax)",
    ("9.7.10.28.5.5", "cp", "p=async m=bulk m=tensor x=prefetch m=override_attribute"): _SETNAME % ".override_attribute",
    ("9.7.10.28.5.5", "cp", "p=async m=bulk m=tensor x=prefetch m=report_mechanism"): _SETNAME % ".report_mechanism",
    ("9.7.10.28.5.6", "cp", "p=reduce m=async m=bulk m=tensor m=override_attribute"): _SETNAME % ".override_attribute",
    ("9.7.10.28.5.7", "cp", "p=async m=bulk m=prefetch m=tensor m=L1::evict_normal/L1::evict_unchanged/L1::evict_first/"
                            "L1::evict_last/L1::no_allocate"):
        "cp.async.bulk.prefetch.tensor has L2 qualifiers only (9.7.10.28.5.7 syntax)",
    ("9.7.10.28.5.7", "cp", "p=async m=bulk m=prefetch m=tensor m=override_attribute"): _SETNAME % ".override_attribute",
    ("9.7.15.4", "membar", "m=cluster"): _MEMBAR,
    ("9.7.15.4", "membar", "m=op_restrict"): _MEMBAR,
    ("9.7.15.4", "membar", "m=tensormap::generic"): _MEMBAR,
    ("9.7.15.4", "membar", "m=sync_restrict"): _MEMBAR,
    ("9.7.15.4", "membar", "m=generic::fabric/fabric::generic/fabric::fabric"): _MEMBAR,
    ("9.7.15.4", "membar", "m=sync_restrict::shared::cluster::read"): _MEMBAR,
    ("9.7.15.11", "match", "p=sync"): "match is match.any.sync / match.all.sync (9.7.15.11 syntax)",
    ("9.7.15.16.19", "mbarrier", "p=try_wait m=test_wait"): "an instruction is test_wait or try_wait, not both",
    ("9.7.15.16.19", "mbarrier", "p=test_wait m=try_wait"): "an instruction is test_wait or try_wait, not both",
    ("9.7.16.6.3", "mma", "p=sp m=e4m3/e5m2 m=m16n8k32"):
        "sparse mma with .e4m3 / .e5m2 is .m16n8k64 (9.7.16.6.3 syntax); .m16n8k32 is dense",
    ("9.7.16.6.3", "mma", "p=sp::ordered_metadata m=e4m3/e5m2 m=m16n8k32"):
        "sparse mma with .e4m3 / .e5m2 is .m16n8k64 (9.7.16.6.3 syntax); .m16n8k32 is dense",
    ("9.7.18.7.1", "tcgen05", "p=relinquish_alloc_permit m=exclusive"):
        "tcgen05.relinquish_alloc_permit has no .exclusive (9.7.18.7.1 syntax)",
}



# ------------------------------------------------------------------------------------------------ .version / .target
# 11.1.2: "Target string sm_N introduced in PTX ISA version V" (version x10); compute_N is a synonym of sm_N
TARGET_SINCE = {"10": 10, "11": 10, "12": 12, "13": 12, "20": 20, "30": 30, "35": 31, "32": 40, "50": 40, "37": 41,
                "52": 41, "53": 42, "60": 50, "61": 50, "62": 50, "70": 60, "72": 61, "75": 63, "80": 70, "86": 71,
                "87": 74, "88": 90, "89": 78, "90": 78, "90a": 80, "100": 86, "100f": 88, "100a": 86, "101": 86,
                "101f": 88, "101a": 86, "103": 88, "103f": 88, "103a": 88, "107": 94, "107f": 94, "107a": 94,
                "110": 90, "110f": 90, "110a": 90, "120": 87, "120f": 88, "120a": 87, "121": 88, "121f": 88,
                "121a": 88}
# Table 70: architecture families (sm_101 was renamed sm_110 and is of the sm_11x family)
FAMILY = {100: "10x", 103: "10x", 107: "10x", 110: "11x", 101: "11x", 120: "12x", 121: "12x"}


# Special registers (chapter 10), directives (chapter 11) and variable attributes (5.4.8) by their PTX ISA Notes and
# Target ISA Notes: (pattern over the module text, version x10, target, section). Those of PTX ISA 1.0 on every
# target are left out.
_D = r"(?:^|[\s{;])"
OTHER_REQS = [(r"%laneid\b", 13, "0", "10.3"), (r"%warpid\b", 13, "0", "10.4"), (r"%nwarpid\b", 20, "20", "10.5"),
              (r"%smid\b", 13, "0", "10.8"), (r"%nsmid\b", 20, "20", "10.9"),
              (r"%is_explicit_cluster\b", 78, "90", "10.11"),
              (r"%(?:n?clusterid|cluster_n?ctaid|cluster_n?ctarank)\b", 78, "90", "10.12-10.17"),
              (r"%lanemask_(?:eq|le|lt|ge|gt)\b", 20, "20", "10.18-10.22"), (r"%clock_hi\b", 50, "20", "10.23"),
              (r"%clock64\b", 20, "20", "10.24"), (r"%pm[0-3]\b", 13, "0", "10.25"), (r"%pm[4-7]\b", 30, "20", "10.25"),
              (r"%pm[0-7]_64\b", 40, "50", "10.26"), (r"%envreg\d", 21, "0", "10.27"),
              (r"%globaltimer(?:_lo|_hi)?\b", 31, "30", "10.28"), (r"%reserved_smem_offset_\w+", 76, "80", "10.29"),
              (r"%total_smem_size\b", 41, "20", "10.30"), (r"%aggr_smem_size\b", 81, "90", "10.31"),
              (r"%dynamic_smem_size\b", 41, "20", "10.32"), (r"%current_graph_exec\b", 80, "50", "10.33"),
              (r"%perctamemory(?:offset|size)\b", 94, "80", "10.34-10.35"),
              (r"%locality_domain_(?:id|supplemental_sm)\b", 95, "100", "10.36-10.37"),
              (_D + r"\.address_size\b", 23, "0", "11.1.3"), (_D + r"\.metadata_section\b", 95, "0", "11.2.1"),
              (_D + r"\.alias\b", 63, "30", "11.3.3"), (_D + r"\.branchtargets\b", 21, "20", "11.4.1"),
              (_D + r"\.calltargets\b", 21, "20", "11.4.2"), (_D + r"\.callprototype\b", 21, "20", "11.4.3"),
              (_D + r"\.maxnreg\b", 13, "0", "11.5.1"), (_D + r"\.maxntid\b", 13, "0", "11.5.2"),
              (_D + r"\.reqntid\b", 21, "0", "11.5.3"), (_D + r"\.minnctapersm\b", 20, "0", "11.5.4"),
              (_D + r"\.maxnctapersm\b", 13, "0", "11.5.5"), (_D + r"\.noreturn\b", 64, "30", "11.5.6"),
              (_D + r"\.pragma\b", 20, "0", "11.5.7"), (_D + r"\.abi_preserve(?:_control)?\b", 90, "80", "11.5.8-9"),
              (_D + r"\.minperctamemory\b", 94, "80", "11.5.10"), (_D + r"\.section\b", 20, "0", "11.6.2"),
              (_D + r"\.loc_intermediate\b", 94, "0", "11.6.5"),
              (_D + r"\.nv_intermediate_source_section\b", 94, "0", "11.6.6"), (_D + r"\.weak\b", 31, "0", "11.7.3"),
              (_D + r"\.common\b", 50, "20", "11.7.4"),
              (_D + r"\.(?:reqnctapercluster|explicitcluster|maxclusterrank)\b", 78, "90", "11.8"),
              (_D + r"\.blocksareclusters\b", 90, "90", "11.9.1"), (_D + r"\.language\b", 93, "0", "11.9.2"),
              (_D + r"\.attribute\s*\(", 40, "0", "5.4.8"), (r"\.attribute\s*\(\s*\.managed\b", 40, "30", "5.4.8"),
              (r"\.attribute\s*\(\s*\.unified\b", 40, "90", "5.4.8"),
              (r"\.func\s+\.attribute\b", 80, "90", "11.3.2 (function attributes)")]


def module_target(text):
    """(version x10, target number, suffix '' / 'a' / 'f', target string) of a module, or None"""
    t = strip_comments(text)
    v = re.search(r"^\s*\.version\s+(\d+)\.(\d+)", t, re.M)
    g = re.search(r"^\s*\.target\s+([^\n;]+)", t, re.M)
    if not v or not g:
        return None
    arch = next((x.strip() for x in g.group(1).split(",") if re.match(r"\s*(sm|compute)_\d", x)), None)
    m = re.match(r"(?:sm|compute)_(\d+)([af]?)$", arch or "")
    if not m:
        return None
    return int(v.group(1)) * 10 + int(v.group(2)), int(m.group(1)), m.group(2), arch


def target_meets(req, num, suf):
    """11.1.2: a plain sm_N feature is in every later target (onion model); an "a" feature is in sm_Na only; an
    "f" feature is in the f- and a-targets of sm_N and later devices of the same family"""
    if req.startswith("<"):  # a form of targets below sm_N only (mad.f32 without rounding, shfl / vote without .sync)
        return num < int(req[1:])
    m = re.match(r"(\d+)([af]?)$", req)
    n, rs = int(m.group(1)), m.group(2)
    if n == 0:
        return True
    if rs == "":
        return num >= n
    if rs == "a":
        return suf == "a" and num == n
    return suf in ("a", "f") and num >= n and FAMILY.get(num) is not None and FAMILY.get(num) == FAMILY.get(n)


def row_meets(alts, ver, num, suf):
    """a row's alternatives "V:T|V:T": some alternative holds; a "-V:" alternative is a form removed at V"""
    for alt in alts.split("|"):
        v, t = alt.split(":")
        if v.startswith("-"):
            if ver < int(v[1:]):
                return True
            continue
        if ver >= int(v or 0) and target_meets(t or "0", num, suf):
            return True
    return False


def check_targets(rows, verbose):
    """every instruction of every case against the rows it matches, and the module's target string against its
    .version; returns the number of violations"""
    by_op = collections.defaultdict(list)
    for op, pat, alts, sec in rows:
        if (sec, op, pat) not in NOT_FORMS:
            by_op[op].append((pat, alts, sec))
    bad, files, reasons = 0, 0, collections.Counter()
    for root, _, fs in os.walk(CASES):
        for fn in sorted(fs):
            if not fn.endswith(".ptx"):
                continue
            p = os.path.join(root, fn)
            text = open(p).read()
            mt = module_target(text)
            rel = os.path.relpath(p, CASES)
            files += 1
            if mt is None:
                print("%s: no .version / .target sm_N" % rel)
                bad += 1
                continue
            ver, num, suf, arch = mt
            key = arch.split("_", 1)[1]
            if TARGET_SINCE.get(key) is None or ver < TARGET_SINCE[key]:
                print("%s: .target %s needs PTX ISA %s (module is %d.%d)"
                      % (rel, arch, "?" if key not in TARGET_SINCE else "%d.%d" % divmod(TARGET_SINCE[key], 10),
                         ver // 10, ver % 10))
                bad += 1
            body = strip_comments(text)
            for pat, v, t, sec in OTHER_REQS:
                if re.search(pat, body, re.M) and not (ver >= v and target_meets(t, num, suf)):
                    bad += 1
                    reasons[(sec, pat, "", "%d:%s" % (v, t))] += 1
                    print("%s: %s (%s) needs %d:%s; module is %d.%d %s" % (rel, pat, sec, v, t, ver // 10, ver % 10,
                                                                         arch))
            seen = set()
            for ins in instructions(text, True):
                for pat, alts, sec in by_op.get(ins[0], []):
                    if (pat, alts, sec) in seen or not matches(pat, ins) or row_meets(alts, ver, num, suf):
                        continue
                    seen.add((pat, alts, sec))
                    bad += 1
                    reasons[(sec, ins[0], pat, alts)] += 1
                    if verbose or reasons[(sec, ins[0], pat, alts)] <= 3:
                        print("%s: %s.%s (%s %s %s) needs %s; module is %d.%d %s"
                              % (rel, ins[0], ".".join(ins[1] + ins[2]), sec, ins[0], pat, alts, ver // 10, ver % 10,
                                 arch))
    print("modules checked: %d, .version / .target violations: %d" % (files, bad))
    for (sec, op, pat, alts), n in reasons.most_common():
        print("    %5d  %-10s %-10s %-50s %s" % (n, sec, op, pat, alts))
    return bad


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-v", action="store_true")
    ap.add_argument("--import", dest="imp")
    ap.add_argument("--strict", action="store_true", help="exit status 1 if a current form is uncovered")
    ap.add_argument("--targets", action="store_true",
                    help="check each case's .version / .target against the PTX / Target ISA Notes of its forms")
    a = ap.parse_args()
    if a.imp:
        rows = import_sail(a.imp)
        with open(TABLE, "w") as f:
            json.dump({"source": "PTX ISA 9.4 (PTX-formalization sail/ptx/ptx_isa_table.sail)", "rows": rows}, f,
                      indent=0)
        print("%d rows written to %s" % (len(rows), TABLE))
        return 0
    rows = json.load(open(TABLE))["rows"]
    if a.targets:
        return 1 if check_targets(rows, a.v) else 0
    forms = collections.OrderedDict()
    for op, pat, alts, sec in rows:
        key = (op, pat, sec)
        removed = all(x.split(":")[0].startswith("-") for x in alts.split("|"))
        if key in forms:
            forms[key] = forms[key] and removed
        else:
            forms[key] = removed
    by_op = collections.defaultdict(list)
    for root, _, files in os.walk(CASES):
        for fn in sorted(files):
            if fn.endswith(".ptx"):
                p = os.path.join(root, fn)
                for ins in instructions(open(p).read(), True):
                    by_op[ins[0]].append((os.path.relpath(p, CASES), ins))
    stats = collections.OrderedDict()
    missing, removed_forms, not_forms = [], [], []
    for (op, pat, sec), removed in forms.items():
        hit = next((c for c, ins in by_op.get(op, []) if matches(pat, ins)), None)
        if (sec, op, pat) in NOT_FORMS:
            not_forms.append((sec, op, pat, NOT_FORMS[(sec, op, pat)]))
            continue
        if removed:
            removed_forms.append((sec, op, pat, hit))
            continue
        chap = ".".join(sec.split(".")[:3])
        s = stats.setdefault(chap, [0, 0])
        s[1] += 1
        if hit:
            s[0] += 1
            if a.v:
                print("  %-10s %-16s %-60s %s" % (sec, op, pat, hit))
        else:
            missing.append((sec, op, pat))
    tot = [sum(s[0] for s in stats.values()), sum(s[1] for s in stats.values())]
    for chap in sorted(stats, key=lambda c: [int(x) for x in c.split(".")]):
        print("%-8s %4d / %4d" % (chap, stats[chap][0], stats[chap][1]))
    print("instruction forms covered: %d / %d" % tuple(tot))
    if missing:
        print("not covered:")
        for sec, op, pat in sorted(missing, key=lambda x: [int(y) for y in x[0].split(".")]):
            print("    %-10s %-16s %s" % (sec, op, pat or "(any)"))
    print("rows that are not forms of the syntax (NOT_FORMS, not counted): %d" % len(not_forms))
    if a.v:
        for sec, op, pat, why in not_forms:
            print("    %-10s %-16s %s: %s" % (sec, op, pat, why))
    stale = set(NOT_FORMS) - {(s_, o, p) for s_, o, p, _ in not_forms}
    for k in sorted(stale):
        print("NOT_FORMS entry matches no row: %s" % (k,))
    print("forms removed from the ISA (valid only below a version): %d, of which the cases use %d"
          % (len(removed_forms), sum(1 for r in removed_forms if r[3])))
    return 1 if a.strict and missing else 0


if __name__ == "__main__":
    sys.exit(main())
