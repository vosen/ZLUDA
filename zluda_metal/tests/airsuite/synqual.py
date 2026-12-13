#!/usr/bin/env python3
"""Qualifier coverage of the AIR pipeline suite against the syntax of the PTX ISA (9.5).

isa_syntax.json holds the "Syntax" blocks of the ISA's instruction sections (9.7.*), as printed in the PTX ISA
document: instruction templates such as `add{.sat}.type2  d, a, b;` and the qualifier sets they use
(`.type2 = { .u32, .u16x2, ... };`). `--import ISA.html` rebuilds it from the HTML edition of the ISA document.

Each template is read as a chain of elements: the opcode, then literal qualifiers, optional ones (`{.sat}`) and
qualifier sets (`.type2`, `{.rnd}`; a set may name other sets). A case instruction uses a template when its qualifiers
can be assigned to the template's elements one to one (in any order: the ISA does not fix the order everywhere) with
every required element used. The unit of coverage is a value of an element of a template: `.u16x2` of `.type2` of the
second `add` template of 9.7.1.1. A value is covered when some instruction of some case uses that template with it.

    python3 synqual.py                 # summary by section group, then the uncovered values by section
    python3 synqual.py -s 9.7.1.1      # one section: every template, element and value, covered or not
    python3 synqual.py --import isa.html
"""
import argparse
import collections
import html
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
SYNTAX = os.path.join(HERE, "isa_syntax.json")
CASES = os.path.join(HERE, "cases")
sys.path.insert(0, HERE)
from featcov import instructions  # noqa: E402


def import_html(path):
    s = open(path, encoding="utf8").read()
    secs = [(m.start(), m.group(1), re.sub("<[^>]+>", "", m.group(2))) for m in re.finditer(
        r'<h[2-6]>\s*<span class="section-number">(9\.7\.[0-9.]+?)\.? </span><a[^>]*>(.*?)</a>', s, re.S)]
    ver = re.search(r"<title>.*?PTX ISA ([0-9.]+)", s)
    out = []
    for i, (pos, num, title) in enumerate(secs):
        body = s[pos:secs[i + 1][0] if i + 1 < len(secs) else len(s)]
        j = body.find('<p class="rubric">Syntax</p>')
        if j < 0:
            continue
        k = body.find('<p class="rubric">', j + 10)
        blk = body[j:k if k > 0 else len(body)]
        pres = [html.unescape(re.sub("<[^>]+>", "", p)) for p in re.findall(r"<pre>(.*?)</pre>", blk, re.S)]
        out.append({"sec": num, "title": html.unescape(title), "syntax": "\n".join(pres)})
    return {"source": "PTX ISA %s, the Syntax blocks of section 9.7" % (ver.group(1) if ver else "?"),
            "sections": out}


# Values a template's syntax admits but the instruction's Description forbids in that template: left out of the
# count (and listed apart with --list). (section, template index) -> [(element, values, the Description's rule)]
PARAMS = ["param", "param::entry", "param::func"]
SHARED = ["shared", "shared::cta", "shared::cluster"]
# sets a template takes from a definition the nearest-definition rule of parse_block does not pick: sured defines
# .ctype twice, "// for sured.b" and "// for sured.p" (the comments name the template)
SET_FOR = {("9.7.13.3", 1, ".ctype"): ["b32", "b64"],
           # fma.rnd.oob{.relu}.type: .type is not defined in the block; the Description and Target ISA Notes give
           # fma.oob.{f16, f16x2, bf16, bf16x2}
           ("9.7.4.4", 6, ".type"): ["f16", "f16x2", "bf16", "bf16x2"]}

EXCLUDED = {
    ("9.7.10.8", 2): [(".ss", ["const"] + PARAMS, ".volatile: .global, .shared and .local only")],
    ("9.7.10.8", 3): [(".ss", ["const", "local"] + PARAMS, ".relaxed / .acquire: .global and .shared only")],
    ("9.7.10.8", 4): [(".ss", ["const", "local"] + PARAMS, ".relaxed / .acquire: .global and .shared only")],
    ("9.7.10.8", 6): [(".ss", ["const", "local"] + PARAMS + SHARED,
                       ".proxy::readonly: .global, or a generic address of .global / .const, only")],
    ("9.7.10.9", 1): [(".type", ["b128"], "vectors of at most 128 bits (5.4.2)")],
    ("9.7.10.9", 2): [(".level2::eviction_priority", ["L2::evict_normal", "L2::evict_first", "L2::evict_last"],
                       ".level2::eviction_priority: .v8 of 32-bit or .v4 of 64-bit elements only")],
    ("9.7.10.9", 3): [(".type", ["b128"], "vectors of at most 128 bits (5.4.2)")],
    ("9.7.10.10", 1): [(".type", ["b128"], "vectors of at most 128 bits (5.4.2)")],
    ("9.7.10.11", 2): [(".ss", ["param", "param::func"], ".volatile: .global, .shared and .local only")],
    ("9.7.10.11", 3): [(".ss", ["local", "param", "param::func"], ".relaxed / .release: .global and .shared only")],
    ("9.7.10.11", 4): [(".ss", ["local", "param", "param::func"], ".relaxed / .release: .global and .shared only")],
    ("9.7.10.28.4.2", 0): [(".type", ["b64"], "the table of .redOp / element types has no .b64 for .shared::cluster")],
    ("9.7.10.29", 0): [(".type", ["b64"], ".type must be .b32 except for .global_address / .global_stride")],
    ("9.7.10.29", 2): [(".type", ["b64"], ".type must be .b32 except for .global_address / .global_stride")],
    ("9.7.10.29", 3): [(".type", ["b32"], ".global_address takes a .b64 new_val")],
    ("9.7.10.29", 4): [(".alloc_class", ["alloc_same"], "without a field only .alloc_small / .alloc_large")],
    ("9.7.16.5.15", 2): [(".num", ["x4"], "with .shape .m16n16 only .x1 and .x2 are valid")],
    ("9.7.15.19", 2): [(".sub1", ["get_first_ctaid"],
                        "get_first_ctaid without ::x / ::y / ::z returns the .v4 vector (the template before)")],
}
# tcgen05.mma{.sp}: "It is illegal to specify either of .collector::a::use or .collector::a::fill along with .ashift"
# (the templates where .ashift is required)
ASHIFT_REQUIRED = {"9.7.18.10.10.1": (6, 14, 17), "9.7.18.10.10.2": (5, 14, 17)}
for _sec, _tis in ASHIFT_REQUIRED.items():
    for _ti in _tis:
        EXCLUDED[(_sec, _ti)] = [(".collector_a_usage", ["collector::a::fill", "collector::a::use"],
                                  ".collector::a::fill / ::use are illegal with .ashift")]
# tcgen05.ld.red (templates 2-5): "When .red qualifier is specified, .num modifier must be at least .x2"
for _ti in (2, 3, 4, 5):
    EXCLUDED[("9.7.18.8.3", _ti)] = [(".num", ["x1"], ".red: .num at least .x2")]
# tex .level / .grad (templates 5, 6, 8, 9): "Geometries .2dms and .a2dms are not supported in this mode"
for _ti in (5, 6, 8, 9):
    EXCLUDED[("9.7.12.3", _ti)] = [(".geom", ["2dms", "a2dms"], ".level / .grad: no .2dms / .a2dms")]


# Values a template admits whose effect the ISA text does not give, so that no case can state an expected result:
# still counted (as not covered), and listed apart with their reason: (section prefix, template index or None,
# value or None, reason). Empty: the fabric operations (9.7.11) were here until the harness directive .fabric
# stood for the host's logical endpoints.
UNSPECIFIED = []
# Covered with operands that make the open part moot (gen_tcmma.case_cg2, build_lut, build_ashlast): .cta_group::2
# tcgen05.mma (how A and B are split between the CTA pair is not given), .decompress::lut::b (the bit order of the
# 3-bit indices), ::lastuse with .ashift (whether the shift applies to the buffered A)


def unspecified(sec, ti, v):
    for pre, t, val, why in UNSPECIFIED:
        if sec.startswith(pre) and (t is None or t == ti) and (val is None or val == v):
            return why
    return None


def excluded(sec, ti, name, v):
    for el, vals, why in EXCLUDED.get((sec, ti), []):
        if el == name and v in vals:
            return why
    return None


# ------------------------------------------------------------------------------------------------ syntax blocks
def parse_block(text):
    """templates as lists of (element name, optional, values); a set name takes the values of its nearest definition
    after the template (the ISA defines a section's sets after the templates that use them, and redefines .dtype and
    the like per group of templates), else the nearest one before it"""
    text = re.sub(r"//[^\n]*", "", text)
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    # prose about defaults under a set (`    defaults to .b3210` in vadd4 / vset4), not a template
    text = re.sub(r"\n[ \t]+(\.\w+[ \t]+)?defaults to[^\n]*", "", text)
    # a template continued on an indented line that starts with a qualifier or an optional one
    # (applypriority.async.bulk.tensor, fabric.try_get.async.tensor)
    text = re.sub(r"\n[ \t]+(?=\{?\.[\w:]+[{}.\s])", "", text)
    # misprints of the ISA's syntax blocks: a dot too many (`{.abs.}` of redux.sync, `.oob.{relu}` of fma) or a
    # space after one (`. vec_16_bit` of red)
    text = text.replace("{.abs.}", "{.abs}").replace(".oob.{relu}", ".oob{.relu}").replace(". vec_16_bit", ".vec_16_bit")
    # in a template: optional sub-qualifiers, `.shared{::cta}` (a set: shared, shared::cta; `{::dimension}` names a
    # set of sub-qualifiers), and optional alternatives, `madc{.hi,.lo}` (an optional set: hi, lo)
    subs = []

    def sub_set(m):
        vals = [m.group(1)] + [m.group(1) + v.strip() for v in m.group(2).split(",")]
        subs.append(".sub%d = { %s };" % (len(subs) + 1, ", ".join(vals)))
        return ".sub%d" % len(subs)

    def alt_set(m):
        subs.append(".sub%d = { %s };" % (len(subs) + 1, m.group(1).strip()))
        return "{.sub%d}" % len(subs)
    lines = []
    for line in text.split("\n"):
        if re.match(r"^\s*[a-z]", line):
            line = re.sub(r"(\.[\w:]+)\{(\s*::\w+(?:\s*,\s*::\w+)*\s*)\}", sub_set, line)
            line = re.sub(r"(?<=[\w}])\{(\s*\.\w+\s*(?:,\s*\.\w+\s*)+)\}", alt_set, line)
        lines.append(line)
    text = "\n".join(lines) + "\n" + "\n".join(subs) + "\n"
    # a set named by a chain of qualifiers, `.sem.sco = { .relaxed.sys }` (fabric.try_atom): one set name
    for m in re.finditer(r"^[ \t]*((?:\.\w+){2,})[ \t]*=", text, re.M):
        text = text.replace(m.group(1), "." + m.group(1).lstrip(".").replace(".", "_"))
    # a set written in place, `sust.b.{1d,2d,3d}{.cop}...`: a set of its own, defined after every template
    inline = []

    def name_set(m):
        inline.append("%s = { %s };" % (".geom%d" % (len(inline) + 1),
                                        ", ".join("." + v.strip() for v in m.group(1).split(","))))
        return ".geom%d" % len(inline)
    text = re.sub(r"\.\{(\s*\w+\s*(?:,\s*\w+\s*)+)\}", name_set, text)
    text += "\n" + "\n".join(inline) + "\n"
    defs = []  # (position, name, values)
    unread = []  # (set, text) of values that are not qualifiers
    nested = {}  # set name -> optional sets nested in its values (`.a{.b}`: .b may follow .a)
    chains = {}  # set name -> the chain of qualifiers it stands for
    for m in re.finditer(r"((?:\.[\w:]+\s*=\s*)+)\{((?:[^{}]|\{[^{}]*\})*)\}", text, re.S):
        body = m.group(2)
        inner = re.findall(r"\{\s*(\.[\w:]+)\s*\}", body)
        body = re.sub(r"\{\s*\.[\w:]+\s*\}", "", body)
        # a value with sub-qualifiers, `.shared{::cta, ::cluster}`: shared, shared::cta and shared::cluster
        # (`.async.shared::{cta, cluster}`: async.shared::cta and async.shared::cluster, the bare `::` is no value)
        body = re.sub(r"(\.?[\w:]+(?:\.[\w:]+)*)\{([^{}]*)\}", lambda g: ", ".join(
            ([] if g.group(1).endswith("::") else [g.group(1)]) +
            [g.group(1) + x.strip() for x in g.group(2).split(",")]), body)
        # footnote marks (`.64x128b**` in 9.7.18.9.2) are not part of the value
        vals = [v.strip().rstrip("*").strip().lstrip(".") for v in body.replace("\n", " ").split(",")]
        for v in vals:
            if v and not re.match(r"^[\w:]+(\.[\w:]+)*$", v):
                unread += [(name, v) for name in re.findall(r"\.[\w:]+", m.group(1))]
        # a set whose one value is a chain of qualifiers and sets (`.cp_qualifiers = { .global.shared::cta }`):
        # written in place in the templates that use it
        if len(vals) == 1 and "." in vals[0] and not inner:
            for name in re.findall(r"\.[\w:]+", m.group(1)):
                chains[name] = "." + vals[0]
        for name in re.findall(r"\.[\w:]+", m.group(1)):
            # a value may be a chain (`.async.global` of fence's .proxykind): one element takes its parts
            defs.append((m.start(), name, [v for v in vals if re.match(r"^[\w:]+(\.[\w:]+)*$", v)]))
            if inner:
                nested[(m.start(), name)] = inner
    # a sub-qualifier set, `::op = { ::fill, ::use, ::lastuse, ::discard* }`: the part ::op of a value
    # (.collector::buffer_a::op) stands for each of its values (a `*` marks a footnote)
    for m in re.finditer(r"^\s*(::\w+)\s*=\s*\{([^}]*)\}", text, re.M):
        defs.append((m.start(), m.group(1), re.findall(r"::\w+", m.group(2))))
    # an opcode set, `vop = { vadd, vsub, ... };`: the templates written with vop stand for each of its opcodes
    opsets = {m.group(1): re.findall(r"[a-z]\w*", m.group(2))
              for m in re.finditer(r"^\s*([a-z]\w*)\s*=\s*\{([^}]*)\}", text, re.M)}
    templates = []
    pos = 0
    for line in text.split("\n"):
        lpos = pos
        pos += len(line) + 1
        if re.match(r"^\s*\.[\w:]+\s*=", line):
            continue
        for _ in range(4):
            line = re.sub(r"\.[\w:]+", lambda g: chains.get(g.group(0), g.group(0)), line)
        m = re.match(r"^\s*([a-z][a-z0-9_]*((?:\{?\.[\w:]+\}?)*))[\s;]", line + " ")
        whole = re.match(r"^\s*([a-z][a-z0-9_]*[.{][^\s;]*)", line)
        if whole and (not m or m.group(1) != whole.group(1)) and not line.strip().startswith("cache_policy{"):
            # a template this reading cannot take apart: said, not dropped without a word
            print("synqual: template not read: %s" % line.strip(), file=sys.stderr)
        if not m or m.group(1) in ("where", "if", "for", "else", "and", "or"):
            continue
        chain = m.group(1)
        if "." not in chain and "{" not in chain:
            # a bare opcode: with operands, or alone (`brkpt;`, `exit;`, `trap;`)
            if not re.match(r"^\s*[a-z][a-z0-9_]*(\s+[\[{%a-z_]|\s*;\s*(//.*)?$)", line):
                continue
        op = re.match(r"[a-z][a-z0-9_]*", chain).group(0)
        elems = [("op", False, [op])]
        # {.a.b}: a group of optional qualifiers (each counted optional)
        for em in re.finditer(r"\{((?:\.[\w:]+)+)\}|(\.[\w:]+)", chain[len(op):]):
            if em.group(1):
                for q in re.findall(r"\.[\w:]+", em.group(1)):
                    elems.append((q, True, None, lpos))
            else:
                elems.append((em.group(2), False, None, lpos))
        for opc in opsets.get(op, [op]):
            templates.append([("op", False, [opc])] + elems[1:])
        defs.append((lpos, None, None))
    # a value of a set some template uses that is not read: said (sets of operand selectors, `a{.asel}`, are not
    # template elements)
    used = {e[0] for t in templates for e in t[1:]}
    for name, v in unread:
        if name in used:
            print("synqual: value not read: %s = { ... %s ... }" % (name, v), file=sys.stderr)
    # the nested optional sets: after the element whose set holds them
    for t in templates:
        k = 1
        while k < len(t):
            name, at = t[k][0], t[k][3]
            d = lookup_def(name, at, defs)
            for inn in (nested.get((d[0], name), []) if d else []):
                t.insert(k + 1, (inn, True, None, at))
            k += 1
    return templates, defs


def lookup_def(name, at, defs):
    """the definition of set name for a template at position at: the first one after it, unless that one belongs to
    a later group of templates (a template line lies between them after some definition, as in 9.7.18.8.3, where
    .num is defined for tcgen05.ld and again for .spcompress), else the last one before it. defs also holds the
    template lines, with the name None"""
    after = [d for d in defs if d[1] == name and d[0] > at]
    if after:
        first = min((d[0] for d in defs if d[1] is not None and at < d[0] < after[0][0]), default=after[0][0])
        if not any(d[1] is None and first < d[0] < after[0][0] for d in defs):
            return after[0]
    before = [d for d in defs if d[1] == name and d[0] < at]
    return before[-1] if before else (after[0] if after else None)


def lookup(name, at, defs):
    d = lookup_def(name, at, defs)
    return d[2] if d else None


# sets a syntax block uses without defining them, with the values other blocks and the Description give them
UNDEFINED = {".level::cache_hint": ["L2::cache_hint"]}


def expand(name, at, defs, seen=()):
    vals = lookup(name, at, defs)
    if vals is None and name in UNDEFINED:
        return UNDEFINED[name]
    if vals is None or name in seen:
        return [name.lstrip(".")]
    out = []
    for v in vals:
        out += expand("." + v, at, defs, seen + (name,)) if lookup("." + v, at, defs) is not None else [v]
    # sub-qualifier sets in the values
    res = []
    for v in out:
        alts = [""]
        for tok in re.split(r"(::\w+)", v):
            sub = lookup(tok, at, defs) if tok.startswith("::") else None
            alts = [a + x for a in alts for x in (sub if sub else [tok])]
        res += alts
    return res


def resolve(templates, defs):
    res = []
    for t in templates:
        r = [t[0]]
        for name, opt, _, at in t[1:]:
            r.append((name, opt, expand(name, at, defs)))
        res.append(r)
    return res


# ------------------------------------------------------------------------------------------------ matching
def assign(parts, elems):
    """an assignment of the qualifier parts to element indices (each element at most once), every required element
    used; parts may be split at a dot when a value spans two (".L2::cache_hint" is one part, ".b1024.b64" two), and
    an element whose value is a chain (`async.global`) takes that many consecutive parts"""
    n = len(elems)
    best = None

    def rec(i, used, acc):
        nonlocal best
        if best is not None:
            return
        if i == len(parts):
            # a set with the value `none` (`.vec = { none, .v2, .v4 }`) may be left out: that is its value none
            if all(used[k] or elems[k][1] or "none" in elems[k][2] for k in range(n)):
                best = list(acc)
            return
        for j in range(i + 1, min(i + 4, len(parts) + 1)):
            p = ".".join(parts[i:j])
            for k in range(n):
                if not used[k] and p in elems[k][2]:
                    used[k] = True
                    acc.append((k, p))
                    rec(j, used, acc)
                    acc.pop()
                    used[k] = False
                    if best is not None:
                        return

    rec(0, [False] * n, [])
    return best


def conform(secs, by_op):
    """every distinct instruction (opcode and qualifiers) of the cases must be accepted by some template of its
    opcode without a value that the Description forbids in that template (EXCLUDED)"""
    tpl_by_op = collections.defaultdict(list)
    for sec, title, tpls in secs:
        for ti, t in enumerate(tpls):
            for op in t[0][2]:
                tpl_by_op[op].append((sec, ti, t))
    forms = collections.OrderedDict()
    for op, uses in by_op.items():
        for case, parts in uses:
            forms.setdefault((op, tuple(parts)), case)
    bad = []
    for (op, parts), case in forms.items():
        ok = False
        for sec, ti, t in tpl_by_op.get(op, []):
            asg = assign(list(parts), t[1:])
            if asg is not None and not any(excluded(sec, ti, t[k + 1][0], v) for k, v in asg):
                ok = True
                break
        if not ok:
            bad.append((op, parts, case))
    for op, parts, case in sorted(bad):
        print("not a form of any template: %s   (%s)" % (".".join((op,) + parts), case))
    print("distinct instruction forms in the cases: %d, not forms of the syntax: %d" % (len(forms), len(bad)))
    return 1 if bad else 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--import", dest="imp")
    ap.add_argument("-s", dest="sec")
    ap.add_argument("--list", action="store_true", help="print every uncovered value")
    ap.add_argument("--also", action="append", default=[], help="another directory of cases to count")
    ap.add_argument("--conform", action="store_true",
                    help="the converse: every instruction of every case is a form of some template (status 1 if not)")
    a = ap.parse_args()
    if a.imp:
        d = import_html(a.imp)
        json.dump(d, open(SYNTAX, "w"), indent=1)
        print("%d sections written to %s (%s)" % (len(d["sections"]), SYNTAX, d["source"]))
        return 0
    data = json.load(open(SYNTAX))
    secs = []
    for sec in data["sections"]:
        tpl, defs = parse_block(sec["syntax"])
        tpls = resolve(tpl, defs)
        for ti, t in enumerate(tpls):
            for ei, el in enumerate(t):
                if (sec["sec"], ti, el[0]) in SET_FOR:
                    t[ei] = (el[0], el[1], SET_FOR[(sec["sec"], ti, el[0])])
        secs.append((sec["sec"], sec["title"], tpls))
    by_op = collections.defaultdict(list)
    for top in [CASES] + a.also:
      for root, _, files in os.walk(top):
        for fn in sorted(files):
            if fn.endswith(".ptx"):
                p = os.path.relpath(os.path.join(root, fn), top)
                for base, mods, tys, ops in instructions(open(os.path.join(root, fn)).read()):
                    by_op[base].append((p, mods + tys))
    if a.conform:
        return conform(secs, by_op)
    # covered[(sec, ti, ei)] = set of values
    covered = collections.defaultdict(set)
    tused = set()
    for sec, title, tpls in secs:
        for ti, t in enumerate(tpls):
            op = t[0][2][0]
            for case, parts in by_op.get(op, []):
                asg = assign(parts, t[1:])
                if asg is None:
                    continue
                tused.add((sec, ti))
                for k, v in asg:
                    covered[(sec, ti, k + 1)].add(v)
                for k in set(range(len(t) - 1)) - {k for k, _ in asg}:
                    if "none" in t[k + 1][2]:
                        covered[(sec, ti, k + 1)].add("none")
    groups = collections.OrderedDict()
    missing, skipped = [], []
    for sec, title, tpls in secs:
        g = ".".join(sec.split(".")[:3])
        st = groups.setdefault(g, [0, 0, 0, 0])
        for ti, t in enumerate(tpls):
            st[3] += 1
            st[2] += (sec, ti) in tused
            for ei, (name, opt, vals) in enumerate(t):
                if ei == 0:
                    continue
                for v in dict.fromkeys(vals):
                    why = excluded(sec, ti, name, v)
                    if why and v not in covered[(sec, ti, ei)]:
                        skipped.append((sec, ti, name, v, why))
                        continue
                    st[1] += 1
                    if v in covered[(sec, ti, ei)]:
                        st[0] += 1
                    else:
                        missing.append((sec, title, ti, name, v))
                    if a.sec == sec:
                        print("  %s #%d %-24s %-28s %s" % (sec, ti, name, v,
                                                        "ok" if v in covered[(sec, ti, ei)] else "-"))
    tot = [sum(x[i] for x in groups.values()) for i in range(4)]
    print("%-8s %12s %12s" % ("section", "values", "templates"))
    for g in sorted(groups, key=lambda x: [int(y) for y in x.split(".")]):
        v = groups[g]
        print("%-8s %5d / %5d  %4d / %4d" % (g, v[0], v[1], v[2], v[3]))
    print("qualifier values covered: %d / %d; templates used: %d / %d" % tuple(tot))
    print("(%d values the Descriptions forbid in their template are not counted)" % len(skipped))
    unsp = [m for m in missing if unspecified(m[0], m[2], m[4])]
    print("of the %d values not covered, %d are forms whose effect the text does not give (--list: the reasons)"
          % (len(missing), len(unsp)))
    if a.list:
        cur = None
        for sec, title, ti, name, v in missing:
            if sec != cur:
                print("%s %s" % (sec, title))
                cur = sec
            why = unspecified(sec, ti, v)
            print("    #%d %-24s %s%s" % (ti, name, v, "" if not why else "   [not specified: %s]" % why[:60]))
        print("the forms the text does not specify:")
        for why in dict.fromkeys(u[3] for u in UNSPECIFIED):
            print("    %s: %s" % (", ".join("%s%s %s" % (pre, "" if t is None else " #%d" % t, val or "(all)")
                                         for pre, t, val, w in UNSPECIFIED if w == why), why))
        print("not counted (forbidden by the Description):")
        for sec, ti, name, v, why in skipped:
            print("    %s #%d %-24s %-18s %s" % (sec, ti, name, v, why))
    return 0


if __name__ == "__main__":
    sys.exit(main())
