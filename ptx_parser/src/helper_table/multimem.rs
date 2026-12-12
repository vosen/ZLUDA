//! multimem.ld_reduce / st / red over the windows of the harness directive .multimem (an address of the window stands
//! for the same offset in each member buffer).  Sail: ptx_mm.sail (exec_mm, mmRed).  Helpers:
//! ptx/lib/metal_impl/multimem.inc.
use super::*;

/// cvt.inc type codes of a multimem type: (lane code, lanes per element, element bytes)
fn mm_type(t: &str) -> Option<(u64, u64, u64)> {
    Some(match t {
        "f64" => (0, 1, 8),
        "f32" => (1, 1, 4),
        "f16" => (2, 1, 2),
        "bf16" => (3, 1, 2),
        "f16x2" => (2, 2, 4),
        "bf16x2" => (3, 2, 4),
        "e4m3" => (5, 1, 1),
        "e5m2" => (6, 1, 1),
        "e4m3x2" => (5, 2, 2),
        "e5m2x2" => (6, 2, 2),
        "e4m3x4" => (5, 4, 4),
        "e5m2x4" => (6, 4, 4),
        "u32" | "b32" => (18, 1, 4),
        "u64" | "b64" => (19, 1, 8),
        "s32" => (22, 1, 4),
        "s64" => (23, 1, 8),
        // multimem.st / multimem.st.async only (ISA 9.7.10.13): no reduction, the lane code is not used
        "u16" | "b16" | "s16" => (18, 1, 2),
        "u8" | "b8" | "s8" => (18, 1, 1),
        _ => return None,
    })
}

fn bits_of(eb: u64) -> ScalarType {
    match eb {
        8 => ScalarType::B64,
        2 => ScalarType::B16,
        1 => ScalarType::B8,
        _ => ScalarType::B32,
    }
}

/// the address operand `[a]` of a shared-memory object, `[a+o]` included
fn shared_addr<'i>(h: &HOp<'i>) -> Option<Op<'i>> {
    if h.addr && h.items.is_empty() {
        Some(h.op.clone())
    } else {
        None
    }
}

fn pair<'i>(a: &Op<'i>, b: &Op<'i>) -> Option<Op<'i>> {
    Some(ast::ParsedOperand::VecPack(vec![vec_item(a)?, vec_item(b)?]))
}

/// fabric.try_get / try_put / try_red .async.tensor (9.7.11.5.7-9): the handle operand [tensorMap, le, off{,
/// counterOff}{, attributeOverrideInfo}, tensorCoords] is cp.async.bulk.tensor's with .override::global_address,
/// the endpoint's device address at off standing for gAddrToOverride (memory.rs tensor_operands)
fn fabric_tensor<'i>(m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    let get = m.contains(&"try_get");
    let counted = m.contains(&"counted::bytes");
    let t = if get { ops.get(1) } else { ops.first() };
    let Some(t) = t else { return err("fabric tensor operands") };
    let k = if counted { 3 } else { 2 };
    if t.items.len() <= k {
        return err("fabric tensor handle operand");
    }
    let (le, off) = (t.items[0].clone(), t.items[1].clone());
    let cn = if counted { t.items[2].clone() } else { imm(0) };
    let mut h = t.clone();
    h.items = std::iter::once(imm(0)).chain(t.items[k..].iter().cloned()).collect();
    let ctrl = if get {
        0
    } else {
        let op = if m.contains(&"try_red") {
            match memory::red_op(m) {
                Some(o) => o,
                None => return err("fabric.try_red.tensor operation"),
            }
        } else {
            0
        };
        op | (m.contains(&"multimem") as u64) << 16 | (counted as u64) << 17
    };
    let (_, a, b) = match memory::tensor_operands(m, &h, None, None, ctrl) {
        Ok(x) => x,
        Err(e) => return err(e),
    };
    if get {
        let [d, _, bar, ..] = ops else { return err("fabric.try_get.tensor operands") };
        let (Some(d), Some(bar)) = (shared_addr(d), shared_addr(bar)) else { return err("fabric.try_get.tensor operands") };
        return Call::new("fabric_tget_x")
            .src_space(d, ScalarType::B8, StateSpace::Shared)
            .src(le, ScalarType::U32)
            .src_vec(pair(&off, &t.op)?, 2, ScalarType::B64)
            .src_vec(a, 8, ScalarType::S32)
            .src_vec(b, 8, ScalarType::S32)
            .src_space(bar, ScalarType::B64, StateSpace::Shared)
            .build();
    }
    // [handle], [src], sizeBytes, [mbar]
    let [_, src, sz, bar, ..] = ops else { return err("fabric.try_put.tensor operands") };
    let (Some(s), Some(bar)) = (shared_addr(src), shared_addr(bar)) else { return err("fabric.try_put.tensor operands") };
    let Some(oct) = (|| Some(ast::ParsedOperand::VecPack(vec![vec_item(&off)?, vec_item(&cn)?, vec_item(&t.op)?, vec_item(&imm(0))?])))() else {
        return err("fabric tensor operands: registers or immediates");
    };
    Call::new("fabric_tput_x")
        .src_vec(pair(&le, &sz.op)?, 2, ScalarType::B32)
        .src_vec(oct, 4, ScalarType::B64)
        .src_vec(a, 8, ScalarType::S32)
        .src_vec(b, 8, ScalarType::S32)
        .src_space(s, ScalarType::B8, StateSpace::Shared)
        .src_space(bar, ScalarType::B64, StateSpace::Shared)
        .build()
}

fn vec_item<'i>(o: &Op<'i>) -> Option<Option<ast::RegOrImmediate<&'i str>>> {
    match o {
        ast::ParsedOperand::Reg(r) => Some(Some(ast::RegOrImmediate::Reg(*r))),
        ast::ParsedOperand::Imm(i) => Some(Some(ast::RegOrImmediate::Imm(*i))),
        _ => None,
    }
}

/// fabric.* on the logical endpoints of the harness directive .fabric (Sail: ptx_mm.sail exec_fabric)
fn fabric<'i>(m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    if m.contains(&"submit") || m.contains(&"wait") {
        return Call::new("mem_nop").build();
    }
    if m.contains(&"tensor") {
        return fabric_tensor(m, ops);
    }
    let u16b = m.iter().any(|x| x.ends_with("complete_tx::16B"));
    let mmc = m.contains(&"multimem");
    let sh = |h: &HOp<'i>| shared_addr(h);
    let t = m.iter().rev().copied().find(|x| mm_type(x).is_some() || *x == "b128").unwrap_or("b32");
    let (code, lanes, eb) = if t == "b128" { (18, 1, 16) } else { mm_type(t).unwrap_or((18, 1, 4)) };
    let aop = ["add", "min", "max", "and", "or", "xor", "exch", "cas", "inc", "dec"].iter().position(|x| m.contains(x)).unwrap_or(0) as u64;
    if m.contains(&"try_get") {
        let [d, le, n, bar, ..] = ops else { return err("fabric.try_get operands") };
        let (Some(d), Some(b), [off]) = (sh(d), sh(bar), &le.items[..]) else { return err("fabric.try_get addresses") };
        return Call::new("fabric_get")
            .src_space(d, ScalarType::B8, StateSpace::Shared)
            .src(le.op.clone(), ScalarType::U32)
            .src(off.clone(), ScalarType::B64)
            .src(n.op.clone(), ScalarType::U32)
            .src_space(b, ScalarType::B64, StateSpace::Shared)
            .build();
    }
    if m.contains(&"try_pullred") {
        let [d, le, n, bar, ..] = ops else { return err("fabric.try_pullred operands") };
        let (Some(d), Some(b), [off]) = (sh(d), sh(bar), &le.items[..]) else { return err("fabric.try_pullred addresses") };
        let op = ["add", "min", "max", "and", "or", "xor"].iter().position(|x| m.contains(x)).unwrap_or(0) as u64;
        // .add.acc::f32 / .add.acc::f16: the accumulation type (cvt.inc codes 1 f32, 2 f16)
        let acc = if m.contains(&"acc::f32") {
            1
        } else if m.contains(&"acc::f16") {
            2
        } else {
            code
        };
        let ctrl = op | code << 3 | 1 << 8 | acc << 11 | eb << 16 | 1 << 20;
        return Call::new("fabric_pullred")
            .src_space(d, ScalarType::B8, StateSpace::Shared)
            .src(le.op.clone(), ScalarType::U32)
            .src(off.clone(), ScalarType::B64)
            .src(n.op.clone(), ScalarType::U32)
            .src_space(b, ScalarType::B64, StateSpace::Shared)
            .imm(ctrl)
            .build();
    }
    if m.contains(&"try_put") || m.contains(&"try_red") {
        let [le, src, n, bar, rest @ ..] = ops else { return err("fabric.try_put operands") };
        let (Some(s), Some(b)) = (sh(src), sh(bar)) else { return err("fabric.try_put addresses") };
        let (off, cn) = match &le.items[..] {
            [off] => (off.clone(), None),
            [off, cn] => (off.clone(), Some(cn.clone())),
            _ => return err("fabric endpoint operand"),
        };
        let mask = if m.contains(&"cp_mask") { rest.first().map(|x| x.op.clone()) } else { None };
        // ctrl: 0-3 atom op, 4-8 type, 9-12 element bytes, 13 multimem, 14 mask, 15 counted, 16 red, 17 tx in 16B
        // (try_put's .b128 is no element type: eb only for try_red)
        let eb = if m.contains(&"try_red") { eb } else { 0 };
        let ctrl = aop | code << 4 | eb << 9 | (mmc as u64) << 13 | (mask.is_some() as u64) << 14 | (cn.is_some() as u64) << 15
            | (m.contains(&"try_red") as u64) << 16 | (u16b as u64) << 17;
        return Call::new("fabric_put")
            .src_vec(pair(&le.op, &mask.unwrap_or(imm(0)))?, 2, ScalarType::B32)
            .src_vec(pair(&off, &cn.unwrap_or(imm(0)))?, 2, ScalarType::B64)
            .src_space(s, ScalarType::B8, StateSpace::Shared)
            .src(n.op.clone(), ScalarType::U32)
            .src_space(b, ScalarType::B64, StateSpace::Shared)
            .imm(ctrl)
            .build();
    }
    if m.contains(&"try_atom") {
        let [le, dd, ss, bar, ..] = ops else { return err("fabric.try_atom operands") };
        let (Some(d), Some(s), Some(b), [off]) = (sh(dd), sh(ss), sh(bar), &le.items[..]) else { return err("fabric.try_atom addresses") };
        let ctrl = aop | code << 4 | eb << 9 | lanes << 14;
        return Call::new("fabric_atom")
            .src(le.op.clone(), ScalarType::U32)
            .src(off.clone(), ScalarType::B64)
            .src_space(d, ScalarType::B8, StateSpace::Shared)
            .src_space(s, ScalarType::B8, StateSpace::Shared)
            .src_space(b, ScalarType::B64, StateSpace::Shared)
            .imm(ctrl)
            .build();
    }
    None
}

/// multimem.cp.async.bulk / multimem.cp.reduce.async.bulk (9.7.10.28.4.4 / .5): [dstMem], [srcMem], size{, byteMask};
/// the shared bytes copied into (or reduced with) every buffer behind the multimem address
fn mm_bulk<'i>(m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    let [d, s, n, rest @ ..] = ops else { return err("multimem.cp.async.bulk operands") };
    let Some(s) = shared_addr(s) else { return err("multimem.cp.async.bulk source address") };
    let (rop, rty) = if m.contains(&"reduce") {
        let Some(o) = memory::red_op(m) else { return err("multimem.cp.reduce.async.bulk operation") };
        let Some(t) = m.iter().rev().find_map(|x| memory::red_type(x)) else {
            return err("multimem.cp.reduce.async.bulk type");
        };
        (o, t)
    } else {
        (0, (0, 1))
    };
    let mask = if m.contains(&"cp_mask") {
        let Some(b) = rest.first() else { return err("multimem.cp.async.bulk.cp_mask byteMask operand") };
        b.op.clone()
    } else {
        imm(0xFFFF)
    };
    // ctrl as cp.async.bulk's (memory.inc bulk_red): 0-3 op, 4-7 element type, 8-11 element bytes, 16 cp_mask
    let ctrl = rop | (rty.0 << 4) | (rty.1 << 8) | ((m.contains(&"cp_mask") as u64) << 16);
    Call::new("mm_bulk")
        .src(d.op.clone(), ScalarType::B64)
        .src_space(s, ScalarType::B8, StateSpace::Shared)
        .src(n.op.clone(), ScalarType::U32)
        .src(mask, ScalarType::U32)
        .imm(ctrl)
        .build()
}

pub(super) fn lower<'i>(_opcode: &str, base: &str, m: &[&str], ops: &[HOp<'i>]) -> R<'i> {
    if base == "fabric" {
        return fabric(m, ops);
    }
    if base == "multimem" && m.contains(&"cp") && m.contains(&"bulk") && !m.contains(&"tensor") {
        return mm_bulk(m, ops);
    }
    if base != "multimem" || m.contains(&"cp") {
        return None;
    }
    let t = *m.iter().rev().find(|x| mm_type(x).is_some())?;
    let (code, lanes, eb) = mm_type(t)?;
    let op = ["add", "min", "max", "and", "or", "xor"].iter().position(|x| m.contains(x)).unwrap_or(0) as u64;
    let acc = if m.contains(&"acc::f32") {
        1
    } else if m.contains(&"acc::f16") {
        2
    } else {
        code
    };
    let n: u64 = if m.contains(&"v8") {
        8
    } else if m.contains(&"v4") {
        4
    } else if m.contains(&"v2") {
        2
    } else {
        1
    };
    // .v8 only with 16-bit and 8-bit elements (helpers mm_ld8_16 / mm_st8_16 make two passes of four)
    if n > 4 && eb > 2 {
        return err("multimem .v8 with an element wider than 16 bits");
    }
    let n4 = n.min(4);
    // ctrl: 0-2 op, 3-7 lane type, 8-10 lanes, 11-15 accumulation type, 16-19 element bytes, 20-23 vector length
    let ctrl = op | code << 3 | lanes << 8 | acc << 11 | eb << 16 | n4 << 20;
    // element registers: 8-bit elements live in 16-bit registers or wider
    let et = bits_of(eb.max(2));
    let wide = eb == 8;
    if m.contains(&"ld_reduce") {
        let [d, a] = ops else { return err("multimem.ld_reduce operands") };
        let call = if n == 1 {
            let dop = match &d.op {
                ast::ParsedOperand::VecPack(v) if v.len() == 1 => match &v[0] {
                    Some(ast::RegOrImmediate::Reg(r)) => ast::ParsedOperand::Reg(*r),
                    _ => return err("multimem destination"),
                },
                o => o.clone(),
            };
            Call::new(format!("mm_ld1_{}", if wide { 64 } else if eb == 2 { 16 } else { 32 })).dst(dop, bits_of(eb.max(2)))
        } else {
            let w = if n == 8 { 8 } else { 4 };
            let mut o = d.op.clone();
            if let ast::ParsedOperand::VecPack(v) = &mut o {
                while v.len() < w {
                    v.push(None);
                }
            }
            if n == 8 {
                Call::new("mm_ld8_16").dst_vec(o, 8, et)
            } else {
                Call::new(format!("mm_ld4_{}", if wide { 64 } else if eb == 2 { 16 } else { 32 })).dst_vec(o, 4, et)
            }
        };
        return call.src(a.op.clone(), ScalarType::B64).imm(ctrl).build();
    }
    if m.contains(&"st") || m.contains(&"red") {
        let [a, v] = ops else { return err("multimem.st / red operands") };
        let vv = match &v.op {
            ast::ParsedOperand::VecPack(_) => v.op.clone(),
            ast::ParsedOperand::Reg(r) => ast::ParsedOperand::VecPack(vec![Some(ast::RegOrImmediate::Reg(*r))]),
            ast::ParsedOperand::Imm(i) => ast::ParsedOperand::VecPack(vec![Some(ast::RegOrImmediate::Imm(*i))]),
            o => o.clone(),
        };
        let red = m.contains(&"red") as u64;
        // 8-bit elements are held in 16-bit registers (et), as for mm_ld
        let name = if n == 8 { "mm_st8_16".to_string() } else { format!("mm_st_{}", if wide { 64 } else if eb <= 2 { 16 } else { 32 }) };
        return Call::new(name)
            .src(a.op.clone(), ScalarType::B64)
            .src_vec(vv, if n == 8 { 8 } else { 4 }, et)
            .imm(ctrl | red << 24)
            .build();
    }
    None
}

/// (no instruction follows a fabric or multimem one: the tensor forms' complete-tx is the helper's)
pub(super) fn extra<'i>(_base: &str, _m: &[&str], _ops: &[HOp<'i>]) -> Vec<ast::Instruction<ParsedOperandStr<'i>>> {
    Vec::new()
}
