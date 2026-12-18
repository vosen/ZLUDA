"""Hand-written PTX programs for tests/airsuite/cases/hand (batch 17).
  - bar_red_rounds: bar.red.popc / .and / .or over the whole CTA, round after round in a loop (the one-barrier
    reductions of metal_impl/warp.inc alternate between two sets of slots), in CTAs whose last warp is partial; then a
    whole warp exits and the others go on reducing (the reduction counts the threads that have not exited).
The PTX is written by hand from the ISA text; Python computes the .expect lists."""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "cases", "hand")
NT, NC, R1, R2 = 100, 2, 6, 3
M = 0xFFFFFFFF
out = [0] * (NC * NT * 4)
for c in range(NC):
    v = [(t * 7 + 3 + c * 1000) & M for t in range(NT)]
    acc = [[0, 0, 0] for _ in range(NT)]
    for r in range(R1):
        v = [(x * 1103515245 + 12345) & M for x in v]
        cnt = sum(1 for x in v if (x >> 28) < 9)
        a = all((x >> 24) != 0 for x in v)
        o = any((x >> 26) == 0 for x in v)
        for t in range(NT):
            acc[t][0] = (acc[t][0] + cnt * (r + 1)) & M
            acc[t][1] = (acc[t][1] * 2 + a) & M
            acc[t][2] = (acc[t][2] * 2 + o) & M
    for t in range(NT):
        out[(c * NT + t) * 4: (c * NT + t) * 4 + 3] = acc[t]
    live = [t for t in range(NT) if (t >> 5) != 1]
    acc2 = 0
    for r in range(R2):
        v = [(x * 1103515245 + 12345) & M for x in v]
        cnt = sum(1 for t in live if (v[t] >> 27) & 1)
        acc2 = (acc2 * 256 + cnt) & M
    for t in live:
        out[(c * NT + t) * 4 + 3] = acc2
ptx = f'''.version 8.0
.target sm_80
.address_size 64

// bar.red.popc.u32 / .and.pred / .or.pred over the whole CTA, {R1} rounds in a loop, in CTAs of {NT} threads (the last
// warp has 4 threads); then warp 1 exits and the other warps do {R2} more bar.red.popc, which count the threads that
// have not exited.
// spec: PTX ISA 9.7.13.1 bar / barrier (bar.red: a reduction over the threads of the CTA; exited threads take no part)
.visible .entry brr(.param .u64 p_out)
{{
    .reg .u32 %t, %c, %v, %x, %n, %ca, %aa, %oa, %r, %r1, %b, %w, %a2;
    .reg .u64 %o, %off;
    .reg .pred %p, %q, %pr, %more, %w1;
    mov.u32 %t, %tid.x;
    mov.u32 %c, %ctaid.x;
    mad.lo.u32 %v, %t, 7, 3;
    mad.lo.u32 %v, %c, 1000, %v;
    mad.lo.u32 %x, %c, {NT}, %t;
    ld.param.u64 %o, [p_out];
    cvta.to.global.u64 %o, %o;
    mul.wide.u32 %off, %x, 16;
    add.u64 %o, %o, %off;
    mov.u32 %ca, 0;
    mov.u32 %aa, 0;
    mov.u32 %oa, 0;
    mov.u32 %r, 0;
LOOP:
    mad.lo.u32 %v, %v, 1103515245, 12345;
    shr.u32 %x, %v, 28;
    setp.lt.u32 %p, %x, 9;
    bar.red.popc.u32 %n, 0, %p;
    add.u32 %r1, %r, 1;
    mad.lo.u32 %ca, %n, %r1, %ca;
    shr.u32 %x, %v, 24;
    setp.ne.u32 %q, %x, 0;
    bar.red.and.pred %pr, 0, %q;
    selp.u32 %b, 1, 0, %pr;
    mad.lo.u32 %aa, %aa, 2, %b;
    shr.u32 %x, %v, 26;
    setp.eq.u32 %q, %x, 0;
    bar.red.or.pred %pr, 0, %q;
    selp.u32 %b, 1, 0, %pr;
    mad.lo.u32 %oa, %oa, 2, %b;
    mov.u32 %r, %r1;
    setp.lt.u32 %more, %r, {R1};
    @%more bra LOOP;
    st.global.u32 [%o], %ca;
    st.global.u32 [%o+4], %aa;
    st.global.u32 [%o+8], %oa;
    shr.u32 %w, %t, 5;
    setp.eq.u32 %w1, %w, 1;
    @%w1 exit;
    mov.u32 %a2, 0;
    mov.u32 %r, 0;
LOOP2:
    mad.lo.u32 %v, %v, 1103515245, 12345;
    bfe.u32 %x, %v, 27, 1;
    setp.ne.u32 %p, %x, 0;
    bar.red.popc.u32 %n, 0, %p;
    mad.lo.u32 %a2, %a2, 256, %n;
    add.u32 %r, %r, 1;
    setp.lt.u32 %more, %r, {R2};
    @%more bra LOOP2;
    st.global.u32 [%o+12], %a2;
    ret;
}}

.buffer OUT .u32 [{len(out)}];
.launch brr <<< {NC}, {NT} >>> (OUT);
.expect OUT .u32 = {{
'''
rows = [', '.join(str(x) for x in out[i:i + 8]) for i in range(0, len(out), 8)]
ptx += ',\n'.join('    ' + r for r in rows) + '\n};\n'
open(os.path.join(OUT, 'bar_red_rounds.ptx'), 'w').write(ptx)
