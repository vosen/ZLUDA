//! memory, asynchronous copies and barriers (mbarrier, cp.async, cp.async.bulk, isspacep, alloca, ...).
//! Helpers: ptx/lib/metal_impl/memory.inc. Semantics: PTX-formalization sail/ptx/ptx_async.sail, ptx_tma.sail.
use super::*;

fn has(m: &[&str], s: &str) -> bool {
    m.contains(&s)
}

/// The state space of an address operand from the opcode's modifiers: `.shared{::cta, ::cluster}` (a CTA is one
/// threadgroup: the executing CTA's window of `.shared::cluster` is its own shared memory) or generic.
fn shared_or_generic(m: &[&str]) -> StateSpace {
    if m.iter().any(|x| *x == "shared" || *x == "shared::cta" || *x == "shared::cluster") {
        StateSpace::Shared
    } else {
        StateSpace::Generic
    }
}

fn suffix(sp: StateSpace) -> &'static str {
    if sp == StateSpace::Shared {
        ""
    } else {
        "_g"
    }
}

fn addr<'i>(h: &HOp<'i>) -> Option<Op<'i>> {
    if h.addr {
        Some(h.op.clone())
    } else {
        None
    }
}

fn mbarrier<'i>(m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    let sp = shared_or_generic(m);
    let sfx = suffix(sp);
    if m.iter().any(|x| x.starts_with("multicast")) {
        // the operation on the object at the same offset in each CTA of ctaMask (the last operand)
        let w32 = has(m, "multicast::cluster::32b");
        let mask_of = |o: &HOp<'i>| o.op.clone();
        let _ = w32;
        if has(m, "arrive") || has(m, "arrive_drop") {
            if ops.len() < 3 {
                return err("mbarrier multicast operands");
            }
            let Some(a) = addr(&ops[1]) else { return err("mbarrier multicast address") };
            let mask = mask_of(ops.last().unwrap());
            let args = &ops[2..ops.len() - 1];
            let (count, tx) = if has(m, "expect_tx") {
                (imm(1), args.first().map(|x| x.op.clone()).unwrap_or(imm(0)))
            } else {
                (args.first().map(|x| x.op.clone()).unwrap_or(imm(1)), imm(0))
            };
            return Call::new("mbar_arrive_mc")
                .src_space(a, ScalarType::B64, StateSpace::Shared)
                .src(count, ScalarType::U32)
                .src(tx, ScalarType::U32)
                .src(mask, ScalarType::B32)
                .imm(has(m, "arrive_drop") as u64)
                .build();
        }
        if has(m, "expect_tx") || has(m, "complete_tx") {
            let [a, n, mk] = ops else { return err("mbarrier multicast tx operands") };
            let Some(a) = addr(a) else { return err("mbarrier multicast address") };
            return Call::new("mbar_tx_mc")
                .src_space(a, ScalarType::B64, StateSpace::Shared)
                .src(n.op.clone(), ScalarType::U32)
                .src(mk.op.clone(), ScalarType::B32)
                .imm(has(m, "complete_tx") as u64)
                .build();
        }
        return err("mbarrier multicast form");
    }
    if has(m, "init") {
        let [a, n] = ops else { return err("mbarrier.init operands") };
        let Some(a) = addr(a) else { return err("mbarrier.init address") };
        return Call::new(format!("mbar_init{sfx}"))
            .src_space(a, ScalarType::B64, sp)
            .src(n.op.clone(), ScalarType::U32)
            .imm(has(m, "layout::v1") as u64)
            .build();
    }
    if has(m, "inval") {
        let [a] = ops else { return err("mbarrier.inval operands") };
        let Some(a) = addr(a) else { return err("mbarrier.inval address") };
        return Call::new(format!("mbar_inval{sfx}")).src_space(a, ScalarType::B64, sp).build();
    }
    if has(m, "pending_count") {
        let [d, s] = ops else { return err("mbarrier.pending_count operands") };
        return Call::new("mbar_pending_count")
            .dst(d.op.clone(), ScalarType::U32)
            .src(s.op.clone(), ScalarType::B64)
            .build();
    }
    if has(m, "check_layout") {
        let [d, a] = ops else { return err("mbarrier.check_layout operands") };
        let Some(a) = addr(a) else { return err("mbarrier.check_layout address") };
        return Call::new(format!("mbar_check_layout{sfx}"))
            .dst(d.op.clone(), ScalarType::Pred)
            .src_space(a, ScalarType::B64, sp)
            .imm(has(m, "layout::v1") as u64)
            .build();
    }
    if has(m, "arrive") || has(m, "arrive_drop") {
        if ops.len() < 2 {
            return err("mbarrier.arrive operands");
        }
        let Some(a) = addr(&ops[1]) else { return err("mbarrier.arrive address") };
        let rest = &ops[2..];
        let (count, tx) = if has(m, "expect_tx") {
            let Some(t) = rest.first() else { return err("mbarrier.arrive.expect_tx txCount") };
            (imm(1), t.op.clone())
        } else {
            (rest.first().map(|x| x.op.clone()).unwrap_or(imm(1)), imm(0))
        };
        let drop = has(m, "arrive_drop") as u64;
        let c = if ops[0].sink {
            Call::new(format!("mbar_arrive_nd{sfx}"))
        } else {
            Call::new(format!("mbar_arrive{sfx}")).dst(ops[0].op.clone(), ScalarType::B64)
        };
        return c
            .src_space(a, ScalarType::B64, sp)
            .src(count, ScalarType::U32)
            .src(tx, ScalarType::U32)
            .imm(drop)
            .build();
    }
    if has(m, "expect_tx") || has(m, "complete_tx") {
        let [a, n] = ops else { return err("mbarrier.expect_tx operands") };
        let Some(a) = addr(a) else { return err("mbarrier.expect_tx address") };
        return Call::new(format!("mbar_tx{sfx}"))
            .src_space(a, ScalarType::B64, sp)
            .src(n.op.clone(), ScalarType::U32)
            .imm(has(m, "complete_tx") as u64)
            .build();
    }
    if has(m, "test_wait") || has(m, "try_wait") {
        let ctrl = has(m, "parity") as u64
            | ((has(m, "try_wait") as u64) << 1)
            | ((has(m, "phase_type::conditional") as u64) << 2);
        let (st_ty, p) = if has(m, "parity") { (ScalarType::B32, "p") } else { (ScalarType::B64, "") };
        // d, [a], state{, suspendTimeHint}  or  d, reportPredicate, [a], state{, hint} (.phase_type::primary)
        let ai = ops.iter().position(|o| o.addr);
        // reportValue (the operand before the address in the 4-operand form) is always 0 in the model; it is
        // not written here (one helper call has at most two destinations)
        let Some(ai) = ai else { return err("mbarrier wait operands") };
        if ai != 1 && ai != 2 {
            return err("mbarrier wait operands");
        }
        let s = ops.get(ai + 1)?;
        let Some(a) = addr(&ops[ai]) else { return err("mbarrier wait address") };
        return match &ops[0].pair {
            None => Call::new(format!("mbar_wait{p}{sfx}"))
                .dst(ops[0].op.clone(), ScalarType::Pred)
                .src_space(a, ScalarType::B64, sp)
                .src(s.op.clone(), st_ty)
                .imm(ctrl)
                .build(),
            Some(rp) => {
                let c = if ops[0].sink { Call::new(format!("mbar_wait2{p}{sfx}")) } else {
                    Call::new(format!("mbar_wait2{p}{sfx}")).dst(ops[0].op.clone(), ScalarType::Pred)
                };
                c.dst2(rp.clone(), ScalarType::Pred)
                    .src_space(a, ScalarType::B64, sp)
                    .src(s.op.clone(), st_ty)
                    .imm(ctrl)
                    .build()
            }
        };
    }
    err("mbarrier form")
}

/// cp.async.{ca,cg}.shared{::cta}.global [dst], [src], cp-size{, src-size | ignore-src}{, cache-policy} (from the
/// grammar rule of lib.rs). With .L2::cache_hint a single optional operand is the cache policy.
pub(crate) fn cp_async<'i>(
    dst: Op<'i>,
    src: Op<'i>,
    cp_size: Op<'i>,
    src_size: Option<Op<'i>>,
    hint: bool,
    cache_policy: Option<Op<'i>>,
    pred: bool,
) -> Result<ast::Instruction<ParsedOperandStr<'i>>, String> {
    let n = match &cp_size {
        ast::ParsedOperand::Imm(i) => i.as_u64().filter(|n| [4, 8, 16].contains(n)),
        _ => None,
    }
    .ok_or_else(|| "cp.async cp-size".to_string())?;
    let src_size = if hint && cache_policy.is_none() { None } else { src_size };
    let c = match src_size {
        Some(ss) if pred => Call::new("cp_async_ig")
            .src_space(dst, ScalarType::B8, StateSpace::Shared)
            .src_space(src, ScalarType::B8, StateSpace::Global)
            .imm(n)
            .src(ss, ScalarType::Pred),
        Some(ss) => Call::new("cp_async")
            .src_space(dst, ScalarType::B8, StateSpace::Shared)
            .src_space(src, ScalarType::B8, StateSpace::Global)
            .imm(n)
            .src(ss, ScalarType::U32),
        None => Call::new("cp_async")
            .src_space(dst, ScalarType::B8, StateSpace::Shared)
            .src_space(src, ScalarType::B8, StateSpace::Global)
            .imm(n)
            .imm(n),
    };
    c.build().unwrap()
}

fn cp<'i>(m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    if !has(m, "async") {
        return None;
    }
    // cp.async.mbarrier.arrive{.noinc}{.shared{::cta}}.b64 [addr]: without .noinc the pending count is
    // incremented, then the arrive-on of the (already complete) copies decrements it: no change
    if has(m, "mbarrier") && has(m, "arrive") {
        let [a] = ops else { return err("cp.async.mbarrier.arrive operands") };
        let Some(a) = addr(a) else { return err("cp.async.mbarrier.arrive address") };
        if !has(m, "noinc") {
            return Call::new("mem_nop").build();
        }
        let sp = shared_or_generic(m);
        return Call::new(format!("mbar_arrive_nd{}", suffix(sp)))
            .src_space(a, ScalarType::B64, sp)
            .imm(1)
            .imm(0)
            .imm(0)
            .build();
    }
    if has(m, "tensor") {
        return tensor(m, ops);
    }
    if has(m, "bulk") {
        return bulk(m, ops);
    }
    None
}

/// 0 or the report pattern code of .mbarrier::report::validity::* (memory.inc rep_chunk)
fn report_code(m: &[&str]) -> u64 {
    for x in m {
        if let Some(p) = x.strip_prefix("mbarrier::report::validity::") {
            return match p {
                "per_element::ff" => 1,
                "per_16bytes::80000000" => 2,
                "per_16bytes::8000" => 3,
                "per_16bytes::80" => 4,
                "per_16bytes::8" => 5,
                _ => 0,
            };
        }
    }
    0
}

pub(super) fn red_op(m: &[&str]) -> Option<u64> {
    ["add", "min", "max", "inc", "dec", "and", "or", "xor"]
        .iter()
        .position(|o| m.contains(o))
        .map(|i| i as u64 + 1)
}

/// the destination comes first: `.shared::cluster.global` is a load, `.global.shared::cta` a store
fn to_shared(m: &[&str]) -> bool {
    let g = m.iter().position(|x| *x == "global");
    let s = m.iter().position(|x| x.starts_with("shared"));
    match (g, s) {
        (Some(g), Some(s)) => s < g,
        (None, Some(_)) => true,
        _ => false,
    }
}

/// the elements of a vector operand `{a, b}` (a scalar: one element)
fn vec_items<'i>(o: &Op<'i>) -> Vec<Option<ast::RegOrImmediate<&'i str>>> {
    match o {
        ast::ParsedOperand::VecPack(v) => v.clone(),
        ast::ParsedOperand::Reg(r) => vec![Some(ast::RegOrImmediate::Reg(*r))],
        ast::ParsedOperand::Imm(v) => vec![Some(ast::RegOrImmediate::Imm(*v))],
        _ => Vec::new(),
    }
}

fn tensor_rank(m: &[&str]) -> Option<u64> {
    ["1d", "2d", "3d", "4d", "5d"].iter().position(|d| has(m, d)).map(|i| i as u64 + 1)
}

/// `[tensorMap{, gAddrToOverride}{, attributeOverrideInfo}, tensorCoords]` (9.7.10.28.5.2) as the operands of the
/// tma helpers: the base address override (0: none), vector A (the coordinates, then the im2colInfo values; with
/// .override_attribute the lower strides), vector B (the sizes, the upper strides, the ctaMask, then ctrl)
pub(super) fn tensor_operands<'i>(
    m: &[&str],
    h: &HOp<'i>,
    info: Option<&Op<'i>>,
    mask: Option<&Op<'i>>,
    ctrl: u64,
) -> Result<(Op<'i>, Op<'i>, Op<'i>), String> {
    let n = tensor_rank(m).ok_or("tensor dimension")?;
    let ga = has(m, "override::global_address");
    let attr = has(m, "override::global_dim") || has(m, "override::global_dim_stride");
    let it = &h.items[..];
    let (g, rest) = if ga {
        let [g, rest @ ..] = it else { return Err("override::global_address operands".into()) };
        (g.clone(), rest)
    } else {
        (imm(0), it)
    };
    let zero = || Some(ast::RegOrImmediate::Imm(ast::ImmediateValue::U64(0)));
    let (mut a, mut b) = (Vec::new(), Vec::new());
    // .override::global_dim without the strides: [{dims}, {coords}] at every rank, the coordinates as given (the
    // formal model's tmOperand; the ISA leaves non-zero coordinates undefined here, so both readings agree)
    let dims_only = attr && !has(m, "override::global_dim_stride") && rest.len() == 2;
    if dims_only {
        let [ds, cs] = rest else { return Err("override::global_dim operands".into()) };
        a = vec_items(cs);
        b = vec_items(ds);
        if b.len() > 5 {
            return Err("override::global_dim operands".into());
        }
        b.resize(6, zero());
    } else if attr {
        // the coordinates are zero (otherwise undefined): A carries the lower strides
        let (ds, ls, up) = match rest {
            [ds, _cs] if n == 1 => (ds, None, None),
            [ds, ls, up, _cs] => (ds, Some(ls), Some(up)),
            _ => return Err("override_attribute operands".into()),
        };
        b = vec_items(ds);
        if let Some(ls) = ls {
            a = vec_items(ls);
        }
        b.resize(5, zero());
        b.push(up.map(|u| vec_items(u).remove(0)).unwrap_or_else(zero));
    } else {
        let [cs] = rest else { return Err("tensor coordinates".into()) };
        a = vec_items(cs);
        if let Some(info) = info {
            a.resize(5, zero());
            a.extend(vec_items(info));
        }
        b.resize(6, zero());
    }
    if a.len() > 8 {
        return Err("tensor operands".into());
    }
    a.resize(8, zero());
    b.push(mask.map(|x| vec_items(x).remove(0)).unwrap_or_else(zero));
    let ctrl = ctrl | ((ga as u64) << 11) | ((attr as u64) << 10) | (n << 12) | ((dims_only as u64) << 15);
    b.push(Some(ast::RegOrImmediate::Imm(ast::ImmediateValue::U64(ctrl))));
    Ok((g, ast::ParsedOperand::VecPack(a), ast::ParsedOperand::VecPack(b)))
}

/// cp.async.bulk.tensor / cp.reduce.async.bulk.tensor / cp.async.bulk.prefetch.tensor
fn tensor<'i>(m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    if has(m, "prefetch") {
        return Call::new("mem_nop").build();
    }
    let hint = has(m, "L2::cache_hint");
    if to_shared(m) {
        // [dst], [tmap, ...], [mbar]{, im2colInfo}{, ctaMask}{, cache-policy}
        if ops.len() < 3 || !ops[0].addr || !ops[1].addr || !ops[2].addr {
            return err("cp.async.bulk.tensor operands");
        }
        let (mode, imd) = if has(m, "tile::gather4") {
            (1, 0)
        } else if has(m, "im2col::w") {
            (2, 1)
        } else if has(m, "im2col::w::128") {
            (2, 2)
        } else if has(m, "im2col_no_offs::w") {
            (2, 3)
        } else if has(m, "im2col") {
            (2, 0)
        } else {
            (0, 0)
        };
        let mc = m.iter().any(|x| x.starts_with("multicast"));
        let mut rest = &ops[3..];
        if hint && !rest.is_empty() {
            rest = &rest[..rest.len() - 1];
        }
        let info = if mode == 2 && !rest.is_empty() && matches!(rest[0].op, ast::ParsedOperand::VecPack(_)) {
            let i = &rest[0].op;
            rest = &rest[1..];
            Some(i)
        } else {
            None
        };
        let mask = if mc {
            let Some(x) = rest.first() else { return err("cp.async.bulk.tensor ctaMask") };
            Some(&x.op)
        } else {
            None
        };
        let ctrl = mode
            | (imd << 2)
            | (report_code(m) << 4)
            | ((has(m, "cta_group::2") as u64) << 8)
            | ((mc as u64) << 9);
        let (g, a, b) = match tensor_operands(m, &ops[1], info, mask, ctrl) {
            Ok(x) => x,
            Err(e) => return err(e),
        };
        return Call::new("tma_load_x")
            .src_space(ops[0].op.clone(), ScalarType::B8, StateSpace::Shared)
            .src(ops[1].op.clone(), ScalarType::U64)
            .src(g, ScalarType::U64)
            .src_vec(a, 8, ScalarType::S32)
            .src_vec(b, 8, ScalarType::S32)
            .src_space(ops[2].op.clone(), ScalarType::B64, StateSpace::Shared)
            .build();
    }
    // [tmap, ...], [src]{, cache-policy}
    if ops.len() < 2 || !ops[0].addr || !ops[1].addr {
        return err("cp.async.bulk.tensor store operands");
    }
    let op = if has(m, "reduce") {
        let Some(o) = red_op(m) else { return err("cp.reduce.async.bulk.tensor operation") };
        o
    } else {
        0
    };
    let mode = if has(m, "tile::scatter4") {
        1
    } else if has(m, "im2col_no_offs::w") {
        3
    } else if has(m, "im2col_no_offs") {
        2
    } else {
        0
    };
    let (g, a, b) = match tensor_operands(m, &ops[0], None, None, op | (mode << 4)) {
        Ok(x) => x,
        Err(e) => return err(e),
    };
    Call::new("tma_store_x")
        .src(ops[0].op.clone(), ScalarType::U64)
        .src(g, ScalarType::U64)
        .src_vec(a, 8, ScalarType::S32)
        .src_vec(b, 8, ScalarType::S32)
        .src_space(ops[1].op.clone(), ScalarType::B8, StateSpace::Shared)
        .build()
}

/// element type code of a bulk reduction (memory.inc red_elem) and its size
pub(super) fn red_type(t: &str) -> Option<(u64, u64)> {
    Some(match t {
        "u32" | "b32" => (2, 4),
        "s32" => (3, 4),
        "u64" | "b64" => (4, 8),
        "s64" => (5, 8),
        "f16" => (6, 2),
        "f32" => (7, 4),
        "f64" => (9, 8),
        "bf16" => (10, 2),
        _ => return None,
    })
}

/// cp.async.bulk / cp.reduce.async.bulk (non-tensor), prefetch, commit_group / wait_group
fn bulk<'i>(m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    if has(m, "prefetch") || has(m, "commit_group") || has(m, "wait_group") || has(m, "wait_group.read") {
        return Call::new("mem_nop").build();
    }
    if m.iter().any(|x| x.starts_with("multicast")) {
        // [dst], [src], size, [mbar], ctaMask
        if ops.len() < 5 || !ops[0].addr || !ops[1].addr || !ops[3].addr {
            return err("cp.async.bulk multicast operands");
        }
        return Call::new("bulk_g2s_mc")
            .src_space(ops[0].op.clone(), ScalarType::B8, StateSpace::Shared)
            .src_space(ops[1].op.clone(), ScalarType::B8, StateSpace::Global)
            .src(ops[2].op.clone(), ScalarType::U32)
            .src_space(ops[3].op.clone(), ScalarType::B64, StateSpace::Shared)
            .src(ops[4].op.clone(), if has(m, "multicast::cluster::32b") { ScalarType::B32 } else { ScalarType::B16 })
            .imm(report_code(m) << 12)
            .build();
    }
    if ops.len() < 3 || !ops[0].addr || !ops[1].addr {
        return err("cp.async.bulk operands");
    }
    let src_global = has(m, "global") && to_shared(m);
    let (rop, rty) = if has(m, "reduce") {
        let Some(o) = red_op(m) else { return err("cp.reduce.async.bulk operation") };
        let Some(t) = m.iter().rev().find_map(|x| red_type(x)) else { return err("cp.reduce.async.bulk type") };
        (o, t)
    } else {
        (0, (0, 1))
    };
    let ctrl = rop | (rty.0 << 4) | (rty.1 << 8) | (report_code(m) << 12) | ((has(m, "cp_mask") as u64) << 16);
    if has(m, "ignore_oob") {
        // [dst], [src], size, ignoreBytesLeft, ignoreBytesRight, [mbar]{, cache_policy} (global -> shared::cta only)
        let (Some(l), Some(r), Some(mb)) = (ops.get(3), ops.get(4), ops.get(5).filter(|o| o.addr)) else {
            return err("cp.async.bulk.ignore_oob operands");
        };
        return Call::new("bulk_g2s_oob")
            .src_space(ops[0].op.clone(), ScalarType::B8, StateSpace::Shared)
            .src_space(ops[1].op.clone(), ScalarType::B8, StateSpace::Global)
            .src(ops[2].op.clone(), ScalarType::U32)
            .src(l.op.clone(), ScalarType::U32)
            .src(r.op.clone(), ScalarType::U32)
            .src_space(mb.op.clone(), ScalarType::B64, StateSpace::Shared)
            .build();
    }
    if to_shared(m) {
        // [dst], [src], size, [mbar]: from global (or from the CTA's own shared memory)
        let Some(mb) = ops.get(3).filter(|o| o.addr) else { return err("cp.async.bulk mbarrier operand") };
        let c = Call::new(if src_global { "bulk_g2s" } else { "bulk_s2s" })
            .src_space(ops[0].op.clone(), ScalarType::B8, StateSpace::Shared);
        let c = if src_global {
            c.src_space(ops[1].op.clone(), ScalarType::B8, StateSpace::Global)
        } else {
            c.src_space(ops[1].op.clone(), ScalarType::B8, StateSpace::Shared)
        };
        return c
            .src(ops[2].op.clone(), ScalarType::U32)
            .src_space(mb.op.clone(), ScalarType::B64, StateSpace::Shared)
            .imm(ctrl)
            .build();
    }
    // global <- shared::cta: [dst], [src], size{, cache_policy}{, byteMask}
    let mi = if has(m, "L2::cache_hint") { 4 } else { 3 };
    let mask = if has(m, "cp_mask") {
        let Some(o) = ops.get(mi) else { return err("cp.async.bulk.cp_mask byteMask operand") };
        o.op.clone()
    } else {
        imm(0xFFFF)
    };
    Call::new("bulk_s2g")
        .src_space(ops[0].op.clone(), ScalarType::B8, StateSpace::Global)
        .src_space(ops[1].op.clone(), ScalarType::B8, StateSpace::Shared)
        .src(ops[2].op.clone(), ScalarType::U32)
        .src(mask, ScalarType::U32)
        .imm(ctrl)
        .build()
}

fn tensormap<'i>(m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    if has(m, "cp_fenceproxy") {
        // tensormap.cp_fenceproxy.global.shared::cta.tensormap::generic.release.scope.sync.aligned [dst], [src], 128
        let [d, s, _] = ops else { return err("tensormap.cp_fenceproxy operands") };
        return Call::new("tensormap_cp")
            .src(d.op.clone(), ScalarType::U64)
            .src_space(s.op.clone(), ScalarType::B8, StateSpace::Shared)
            .build();
    }
    // the address operand: .shared::cta, .global, .const, .param{::entry} pointers, generic otherwise; the helper's
    // name gets the space's suffix
    let space = if has(m, "shared::cta") || has(m, "shared") {
        (StateSpace::Shared, "_s")
    } else if has(m, "global") {
        (StateSpace::Global, "")
    } else if has(m, "const") {
        (StateSpace::Const, "_c")
    } else if has(m, "param") || has(m, "param::entry") {
        (StateSpace::ParamEntry, "_p")
    } else {
        (StateSpace::Generic, "_g")
    };
    if has(m, "query") {
        // tensormap.query.alloc_class_large{.ss}.b1024 p, [addr]
        let [p, a] = ops else { return err("tensormap.query operands") };
        if !has(m, "alloc_class_large") {
            return err("tensormap.query");
        }
        return Call::new(format!("tensormap_qlarge{}", space.1))
            .dst(p.op.clone(), ScalarType::Pred)
            .src_space(a.op.clone(), ScalarType::B8, space.0)
            .build();
    }
    if !has(m, "replace") || matches!(space.0, StateSpace::Const | StateSpace::ParamEntry) {
        return None;
    }
    // field codes of memory.inc tm_replace; 11: the allocation class alone
    let fields = [
        "global_address", "rank", "box_dim", "global_dim", "global_stride", "element_stride", "elemtype",
        "interleave_layout", "swizzle_mode", "swizzle_atomicity", "fill_mode",
    ];
    // allocation class: 0 small, 1 large, 2 unchanged (.alloc_same); .global_address without one sets small
    let class = if has(m, "alloc_large") {
        1
    } else if has(m, "alloc_same") {
        2
    } else {
        0
    };
    let call = Call::new(format!("tensormap_rep{}", space.1));
    let Some(f) = fields.iter().position(|x| m.contains(x)) else {
        // tensormap.replace.mode.alloc_class{.ss}.b1024 [addr]
        if !(has(m, "alloc_small") || has(m, "alloc_large")) {
            return err("tensormap.replace field");
        }
        let [a] = ops else { return err("tensormap.replace operands") };
        return call
            .src_space(a.op.clone(), ScalarType::B8, space.0)
            .imm(11)
            .imm(0)
            .src(imm(class), ScalarType::B64)
            .build();
    };
    let (a, ord, v) = match ops {
        [a, o, v] => (a, o.op.clone(), v),
        [a, v] => (a, imm(if f == 0 { class } else { 0 }), v),
        _ => return err("tensormap.replace operands"),
    };
    // the new value goes in as 64 bits (a .b32 register is zero-extended: insert_implicit_conversions widens
    // helper sources)
    call.src_space(a.op.clone(), ScalarType::B8, space.0)
        .imm(f as u64)
        .src(ord, ScalarType::U32)
        .src(v.op.clone(), ScalarType::B64)
        .build()
}

/// mbarrier.{test,try}_wait.phase_type::primary waitComplete|reportPredicate, reportValue, [a], state: the model
/// writes reportValue 0 ("only ever OR'ed with 0")
pub(super) fn extra<'i>(base: &str, m: &[&str], ops: &[HOp<'i>]) -> Vec<ast::Instruction<ParsedOperandStr<'i>>> {
    if base == "mbarrier" && (has(m, "test_wait") || has(m, "try_wait")) && ops.len() >= 3 && ops[2].addr && !ops[1].addr {
        return vec![ast::Instruction::Mov {
            // "Operand reportValue must be of type .b8" (9.7.15.16.19)
            data: ast::MovDetails { typ: ast::Type::Scalar(ScalarType::B8) },
            arguments: ast::MovArgs { dst: ops[1].op.clone(), src: imm(0) },
        }];
    }
    Vec::new()
}

/// element type code (memory.inc rmw_elem) and size of an atom / red type
fn atom_type(t: &str) -> Option<(u64, u64)> {
    Some(match t {
        "u16" | "b16" => (1, 2),
        "u32" | "b32" => (2, 4),
        "s32" => (3, 4),
        "u64" | "b64" => (4, 8),
        "s64" => (5, 8),
        "f16" => (6, 2),
        "f32" => (7, 4),
        "f64" => (9, 8),
        "bf16" => (10, 2),
        "f16x2" => (13, 4),
        "bf16x2" => (14, 4),
        _ => return None,
    })
}

/// atom / red forms outside the grammar: atom{.sem}{.scope}{.space}{.vec}.op{.noftz}{.hint}.type d, [a], b{, c}{, pol};
/// red ... [a], b{, pol}. Lane-serialised read-modify-write (memory.inc atom_*): a SIMD group runs until a barrier.
fn atom_red<'i>(base: &str, m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    let red = base == "red";
    // red.async{.mmio}.release.scope{.global}.add.type [a], b (9.7.15.7): "a strong memory operation with .release
    // semantics" whose completion "synchronizes with the end of the CTA": the red below (.mmio: a single access)
    if red && has(m, "async") && ops.len() == 3 {
        // red.async{.sem}{.scope}{.ss}.completion.op.type [a], b, [mbar]
        let ops_ = ["add", "min", "max", "inc", "dec", "and", "or", "xor"];
        let op = ops_.iter().position(|o| m.contains(o))? as u64 + 1;
        let (code, size) = m.iter().rev().find_map(|x| atom_type(x))?;
        let [a, b, mb] = ops else { return err("red.async operands") };
        let (Some(a), Some(mb)) = (addr(a), addr(mb)) else { return err("red.async address") };
        let sp = shared_or_generic(m);
        let bits = if size == 8 { ScalarType::B64 } else { ScalarType::B32 };
        return Call::new(format!("red_async{}{}", size * 8, suffix(sp)))
            .src_space(a, bits, sp)
            .src(b.op.clone(), bits)
            .src_space(mb, ScalarType::B64, sp)
            .imm(op | (code << 4))
            .build();
    }
    let ops_ = ["add", "min", "max", "inc", "dec", "and", "or", "xor", "exch", "cas"];
    let op = ops_.iter().position(|o| m.contains(o))? as u64 + 1;
    let (code, size) = m.iter().rev().find_map(|x| atom_type(x))?;
    let vec = m.iter().find_map(|x| match *x {
        "v2" => Some(2u8),
        "v4" => Some(4),
        "v8" => Some(8),
        _ => None,
    });
    let space = if m.iter().any(|x| x.starts_with("shared")) {
        StateSpace::Shared
    } else if has(m, "global") {
        StateSpace::Global
    } else {
        StateSpace::Generic
    };
    let ftz = op == 1 && code == 7 && !has(m, "noftz") && space != StateSpace::Shared;
    let ctrl = op | (code << 4) | ((ftz as u64) << 8);
    let sfx = match space {
        StateSpace::Shared => "s",
        StateSpace::Global => "g",
        _ => "f",
    };
    let (d, rest) = if red { (None, ops) } else { (Some(&ops[0]), &ops[1..]) };
    let [a, b, more @ ..] = rest else { return err("atom operands") };
    let Some(a) = addr(a) else { return err("atom address") };
    let bits = match size {
        2 => ScalarType::B16,
        8 => ScalarType::B64,
        _ => ScalarType::B32,
    };
    if let Some(n) = vec {
        // 32-bit elements (.f32, .f16x2, .bf16x2) or 16-bit ones (.f16, .bf16)
        let (h, et) = if size == 2 { ("h", ScalarType::B16) } else { ("", ScalarType::B32) };
        let c = Call::new(format!("atom_v{n}{h}_{sfx}"));
        let c = match d {
            Some(d) if !d.sink => c.dst_vec(d.op.clone(), n, et),
            _ => c,
        };
        return c
            .src_space(a, et, space)
            .src_vec(b.op.clone(), n, et)
            .imm(ctrl)
            .build();
    }
    let cv = if op == 10 { more.first().map(|x| x.op.clone()) } else { None };
    let c = Call::new(format!("atom{}_{sfx}", size * 8));
    let c = match d {
        Some(d) if !d.sink => c.dst(d.op.clone(), bits),
        _ => c,
    };
    c.src_space(a, bits, space)
        .src(b.op.clone(), bits)
        .src(cv.unwrap_or(imm(0)), bits)
        .imm(ctrl)
        .build()
}

#[allow(unused_variables)]
pub(super) fn lower<'i>(opcode: &str, base: &str, m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    match base {
        "mbarrier" => mbarrier(m, ops),
        "cp" => cp(m, ops),
        "tensormap" => tensormap(m, ops),
        "atom" | "red" => atom_red(base, m, ops),
        // cache control: no effect on the results (discard "behaves like a weak write of an unstable indeterminate
        // value": the model leaves memory as it is)
        "prefetch" | "prefetchu" | "discard" | "applypriority" => Call::new("mem_nop").build(),
        // createpolicy: the model's cache policy is 0
        "createpolicy" => {
            let Some(d) = ops.first() else { return err("createpolicy operands") };
            Call::new("mem_zero64").dst(d.op.clone(), ScalarType::B64).build()
        }
        // ldu: ld (the model executes it as ld)
        // mov.b128 q, {lo, hi};  mov.b128 {lo, hi}, q;
        "mov" if m == ["b128"] => {
            let [d, a] = ops else { return err("mov.b128 operands") };
            let pair = |o: &Op<'i>| match o {
                ast::ParsedOperand::VecPack(v) if v.len() == 2 => match (&v[0], &v[1]) {
                    (Some(ast::RegOrImmediate::Reg(x)), Some(ast::RegOrImmediate::Reg(y))) => {
                        Some((ast::ParsedOperand::Reg(*x), ast::ParsedOperand::Reg(*y)))
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some((lo, hi)) = pair(&a.op) {
                return Call::new("mov_b128_pack")
                    .dst(d.op.clone(), ScalarType::B128)
                    .src(lo, ScalarType::B64)
                    .src(hi, ScalarType::B64)
                    .build();
            }
            if let Some((lo, hi)) = pair(&d.op) {
                return Call::new("mov_b128_unpack")
                    .dst(lo, ScalarType::B64)
                    .dst2(hi, ScalarType::B64)
                    .src(a.op.clone(), ScalarType::B128)
                    .build();
            }
            // mov.b128 d, a: register to register
            Call::new("mov_b128_copy").dst(d.op.clone(), ScalarType::B128).src(a.op.clone(), ScalarType::B128).build()
        }
        // alloca.type ptr, size{, immAlign}; stacksave.type ptr; stackrestore.type ptr; .type = .u32 / .u64
        "alloca" | "stacksave" | "stackrestore" if m == ["u64"] || m == ["u32"] => {
            let t = if m == ["u64"] { ScalarType::U64 } else { ScalarType::U32 };
            let name = format!("{base}_{}", m[0]);
            match (base, ops) {
                ("alloca", [d, n]) | ("alloca", [d, n, _]) => {
                    let al = match ops {
                        [_, _, a] => {
                            // a 32-bit integer constant, a power of 2 not above 2^23
                            match a.op {
                                ast::ParsedOperand::Imm(ast::ImmediateValue::U64(v))
                                    if v.is_power_of_two() && v <= 1 << 23 => {}
                                ast::ParsedOperand::Imm(ast::ImmediateValue::S64(v))
                                    if v > 0 && (v as u64).is_power_of_two() && v <= 1 << 23 => {}
                                _ => return err("alloca alignment"),
                            }
                            a.op.clone()
                        }
                        _ => imm(8),
                    };
                    Call::new(&name).dst(d.op.clone(), t).src(n.op.clone(), t).src(al, ScalarType::U32).build()
                }
                ("stacksave", [d]) => Call::new(&name).dst(d.op.clone(), t).build(),
                ("stackrestore", [a]) => Call::new(&name).src(a.op.clone(), t).build(),
                _ => err("stack instruction operands"),
            }
        }
        // mapa{.shared::cluster}.type d, a, rank;  getctarank{.shared::cluster}.type d, a
        "mapa" => {
            let [d, a, r] = ops else { return err("mapa operands") };
            let (name, t) = match (has(m, "shared::cluster"), has(m, "u64")) {
                (true, false) => ("mapa_c32", ScalarType::U32),
                (true, true) => ("mapa_c64", ScalarType::U64),
                (false, true) => ("mapa_g64", ScalarType::U64),
                // a 32-bit generic address (.address_size 32)
                (false, false) => ("mapa_g32", ScalarType::U32),
            };
            Call::new(name).dst(d.op.clone(), t).src(a.op.clone(), t).src(r.op.clone(), ScalarType::U32).build()
        }
        "getctarank" => {
            let [d, a] = ops else { return err("getctarank operands") };
            let (name, t) = match (has(m, "shared::cluster"), has(m, "u64")) {
                (true, false) => ("getctarank_c32", ScalarType::U32),
                (true, true) => ("getctarank_c64", ScalarType::U64),
                (false, true) => ("getctarank_g64", ScalarType::U64),
                (false, false) => ("getctarank_g32", ScalarType::U32),
            };
            Call::new(name).dst(d.op.clone(), ScalarType::U32).src(a.op.clone(), t).build()
        }
        // barrier.cluster.arrive / .wait{.acquire}{.aligned}
        "barrier" if m.first() == Some(&"cluster") && ops.is_empty() => {
            if has(m, "wait") {
                Call::new("barrier_cluster_wait").build()
            } else {
                Call::new("mem_nop").build()
            }
        }
        // st.async{.sem}{.scope}{.ss}.completion{.vec}.type [a], b, [mbar]
        // st.async{.mmio}.release.scope{.global}.type [a], b (ISA 9.7.10.12): a release store at the scope (its
        // completion is not observable otherwise)
        "st" if has(m, "async") && ops.len() == 2 => {
            let [a, b] = ops else { return err("st.async operands") };
            let Some(a) = addr(a) else { return err("st.async address") };
            let t = m.iter().rev().find_map(|x| scalar(x))?;
            let scope = if has(m, "sys") { crate::MemScope::Sys } else { crate::MemScope::Gpu };
            Some(Ok(ast::Instruction::St {
                data: ast::StData {
                    qualifier: ast::LdStQualifier::Release(scope),
                    state_space: if has(m, "global") { StateSpace::Global } else { StateSpace::Generic },
                    caching: ast::StCacheOperator::Writeback,
                    typ: ast::Type::Scalar(t),
                },
                arguments: ast::StArgs { src1: a, src2: b.op.clone() },
            }))
        }
        "st" if has(m, "async") => {
            let [a, b, mb] = ops else { return err("st.async operands") };
            let (Some(a), Some(mb)) = (addr(a), addr(mb)) else { return err("st.async address") };
            let n = m.iter().find_map(|x| match *x {
                "v2" => Some(2u8),
                "v4" => Some(4),
                _ => None,
            });
            let size = if has(m, "b128") { 16 } else { m.iter().rev().find_map(|x| atom_type(x)).map(|x| x.1).unwrap_or(4) };
            let sp = shared_or_generic(m);
            let bits = match size {
                16 => ScalarType::B128,
                8 => ScalarType::B64,
                _ => ScalarType::B32,
            };
            if let Some(n) = n {
                // .v2 / .v4 of 32- or 64-bit elements
                if size == 16 {
                    return err("st.async vector of b128");
                }
                return Call::new(format!("st_async{}x{}{}", size * 8, n, suffix(sp)))
                    .src_space(a, bits, sp)
                    .src_vec(b.op.clone(), n, bits)
                    .src_space(mb, ScalarType::B64, sp)
                    .build();
            }
            Call::new(format!("st_async{}{}", size * 8, suffix(sp)))
                .src_space(a, bits, sp)
                .src(b.op.clone(), bits)
                .src_space(mb, ScalarType::B64, sp)
                .build()
        }
        // st.bulk{.weak}{.shared::cta} [a], size, initval
        "st" if has(m, "bulk") => {
            let [a, n, ..] = ops else { return err("st.bulk operands") };
            let Some(a) = addr(a) else { return err("st.bulk address") };
            let sp = shared_or_generic(m);
            // size: a 32- or 64-bit operand (ISA 9.7.10.14) of at most 2^24: a 32-bit slot takes both (a 64-bit
            // register is truncated, PTX's relaxed source rule)
            Call::new(format!("st_bulk{}", suffix(sp))).src_space(a, ScalarType::B8, sp).src(n.op.clone(), ScalarType::U32).build()
        }
        "clusterlaunchcontrol" => {
            if has(m, "try_cancel") {
                let [a, mb] = ops else { return err("clusterlaunchcontrol.try_cancel operands") };
                let (Some(a), Some(mb)) = (addr(a), addr(mb)) else { return err("clusterlaunchcontrol address") };
                let sp = shared_or_generic(m);
                return Call::new(format!("clc_try_cancel{}", suffix(sp)))
                    .src_space(a, ScalarType::B8, sp)
                    .src_space(mb, ScalarType::B64, sp)
                    .imm(has(m, "multicast::cluster::all") as u64)
                    .build();
            }
            // query_cancel: the response is always the failure response (0)
            let Some(d) = ops.first() else { return err("clusterlaunchcontrol.query_cancel operands") };
            let t = if has(m, "pred") { ScalarType::Pred } else { ScalarType::B32 };
            // get_first_ctaid.v4.b32.b128 {x, y, z, _}: the vector form (the ctaid of the failure response is undefined: 0)
            if let ast::ParsedOperand::VecPack(v) = &d.op {
                if v.len() != 4 {
                    return err("clusterlaunchcontrol.query_cancel vector");
                }
                return Call::new("mem_zero32x4").dst_vec(d.op.clone(), 4, ScalarType::B32).build();
            }
            Call::new(if t == ScalarType::Pred { "mem_false" } else { "mem_zero32" }).dst(d.op.clone(), t).build()
        }
        // pmevent{.mask} a: a performance monitor event (no observable effect on the program)
        "griddepcontrol" | "setmaxnreg" | "pmevent" => Call::new("mem_nop").build(),
        // brkpt: "suspends execution"; with no debugger attached the kernel stops as trap does
        "brkpt" if ops.is_empty() => Some(Ok(ast::Instruction::Trap {})),
        "ldu" => {
            let [d, a] = ops else { return err("ldu operands") };
            let Some(a) = addr(a) else { return err("ldu address") };
            let t = m.iter().rev().find_map(|x| if *x == "b128" { Some(ScalarType::B128) } else { scalar(x) })?;
            let vec = m.iter().find_map(|x| match *x {
                "v2" => Some(2u8),
                "v4" => Some(4),
                _ => None,
            });
            let space = if has(m, "global") { StateSpace::Global } else { StateSpace::Generic };
            Some(Ok(ast::Instruction::Ld {
                data: ast::LdDetails {
                    qualifier: ast::LdStQualifier::Weak,
                    state_space: space,
                    caching: ast::LdCacheOperator::Cached,
                    typ: match vec {
                        Some(n) => ast::Type::Vector(n, t),
                        None => ast::Type::Scalar(t),
                    },
                    non_coherent: false,
                },
                arguments: ast::LdArgs { dst: d.op.clone(), src: a },
            }))
        }
        // a fence with a .sem (9.7.15.4): fence.sc / acq_rel / acquire / release.scope, fence.mbarrier_init.release,
        // the .sync_restrict forms, and the proxy fences with a .sem (fence.proxy.proxykind.sem.scope, the
        // uni-directional .tensormap::generic / .async::generic / fabric forms, fence.alias.sync_restrict::read): each
        // takes part in release / acquire patterns between threads, so it is a memory fence of its scope (a cluster
        // is ordered at the device's); SIMD groups run concurrently and memory is weakly ordered on Metal
        // (fence.scope without a .sem is fence.acq_rel.scope)
        "fence" if ops.len() <= 2
            && (!has(m, "proxy") || ["sc", "acq_rel", "acquire", "release"].iter().any(|s| has(m, s))) => {
            let data = if has(m, "cta") {
                crate::MemScope::Cta
            } else if has(m, "sys") {
                crate::MemScope::Sys
            } else {
                crate::MemScope::Gpu
            };
            Some(Ok(ast::Instruction::Membar { data }))
        }
        // the bi-directional proxy fences without a .sem, fence.proxy.proxykind and its synonym membar.proxy.proxykind:
        // they order one thread's accesses between proxies, and the asynchronous proxies' operations complete at issue
        // here (aliased addresses are one location), so they are ordered already
        "fence" if ops.is_empty() && has(m, "proxy") => Call::new("mem_fence").build(),
        "membar" if ops.is_empty() && m.first() == Some(&"proxy") => Call::new("mem_fence").build(),
        "isspacep" => {
            // isspacep.space p, a;  a is a generic address (decided statically, air_lower.cpp resolveIsSpacep)
            let [p, a] = ops else { return err("isspacep operands") };
            let kind = match m {
                ["global"] => 0,
                ["shared"] | ["shared::cta"] => 1,
                ["local"] => 2,
                ["const"] => 3,
                ["param"] | ["param::entry"] => 4,
                ["shared::cluster"] => 5,
                _ => return err("isspacep space"),
            };
            Call::new("isspacep")
                .dst(p.op.clone(), ScalarType::Pred)
                .src(a.op.clone(), ScalarType::B64)
                .imm(kind)
                .build()
        }
        _ => None,
    }
}
