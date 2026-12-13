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


def instructions(text):
    """(opcode, qualifiers, types, operands) of every instruction statement of a PTX module"""
    body = strip_comments(text)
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
        yield base, mods, tys, ops


# ------------------------------------------------------------------------------------------------ row patterns
def pre(m, a):
    return m == a or m.startswith(a + "::")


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
    ("9.7.15.4", "fence", "m=op_restrict"): _SETNAME % ".op_restrict",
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


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-v", action="store_true")
    ap.add_argument("--import", dest="imp")
    ap.add_argument("--strict", action="store_true", help="exit status 1 if a current form is uncovered")
    a = ap.parse_args()
    if a.imp:
        rows = import_sail(a.imp)
        with open(TABLE, "w") as f:
            json.dump({"source": "PTX ISA 9.4 (PTX-formalization sail/ptx/ptx_isa_table.sail)", "rows": rows}, f,
                      indent=0)
        print("%d rows written to %s" % (len(rows), TABLE))
        return 0
    rows = json.load(open(TABLE))["rows"]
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
                for ins in instructions(open(p).read()):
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
