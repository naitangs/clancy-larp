//! Pattern recognizer collapsing the RDNA2 IEEE-754 `f32` division sequence
//! (`v_div_scale_f32` ... `v_div_fmas_f32` ... `v_div_fixup_f32`) into a single
//! native DXIL `fdiv` (`Bin::SDiv` on `f32`) when `CLANCY_HOST_FLOAT` enables
//! [`super::super::rdna::DIV`].
//!
//! Every intermediate instruction is skipped only when the full SSA dataflow
//! matches 100% within one basic block under a uniform execution guard and no
//! intermediate VGPR or scalar carry (including `VCC`) escapes outside the
//! matched chain. Otherwise the lowering falls back seamlessly to the full
//! instruction-by-instruction emulation.

use std::collections::{HashMap, HashSet};

use crate::gfx10::{Fields, Operand, Valu};
use crate::ir::{Inst, Program, Reg, VCC, Value};
use crate::resource::Site;
use crate::structure::{Atom, Structured};

/// Matched RDNA2 `f32` divide sites for one program.
#[derive(Default)]
pub(super) struct DivPlan {
    /// Intermediate instructions in matched divide chains to skip lowering.
    pub skip: HashSet<Site>,
    /// `v_div_fixup_f32` sites to lower as a single DXIL `fdiv(num, den)`.
    pub fdiv: HashSet<Site>,
}

/// Operand identity for pattern matching (an SSA register value or a 32-bit
/// constant bit pattern).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DivOp {
    Val(Value),
    Const(u32),
}

const ONE_F32_BITS: u32 = 1.0f32.to_bits();

fn inline_const_bits(code: u8) -> Option<u32> {
    match code {
        128..=192 => Some(u32::from(code - 128)),
        193..=208 => Some((-(i32::from(code) - 192)) as u32),
        240..=248 => Some(
            [
                0.5f32,
                -0.5,
                1.0,
                -1.0,
                2.0,
                -2.0,
                4.0,
                -4.0,
                1.0 / std::f32::consts::TAU,
            ][usize::from(code - 240)]
            .to_bits(),
        ),
        _ => None,
    }
}

fn op_key(inst: &Inst, op: &Operand) -> Option<DivOp> {
    match *op {
        Operand::Vector { reg, dwords: 1 } => inst.read(Reg::V(reg)).map(DivOp::Val),
        Operand::Scalar { code, dwords: 1 } => inst.read(Reg::S(code)).map(DivOp::Val),
        Operand::Literal(k) => Some(DivOp::Const(k)),
        Operand::Const(c) => inline_const_bits(c).map(DivOp::Const),
        _ => None,
    }
}

fn val_of(inst: &Inst, op: &Operand) -> Option<Value> {
    match op_key(inst, op)? {
        DivOp::Val(v) => Some(v),
        DivOp::Const(_) => None,
    }
}

fn plain_valu(v: &Valu) -> bool {
    v.abs == 0 && v.neg == 0 && !v.clamp && v.omod == 0 && v.dpp.is_none() && v.sdwa.is_none()
}

/// Decodes a `v_fma_f32` or `v_fmac_f32` instruction into
/// `((a, neg_a), (b, neg_b), (c, neg_c))` when it has no `abs`/`clamp`/`omod`/`dpp`/`sdwa`.
fn match_fma(inst: &Inst) -> Option<((DivOp, bool), (DivOp, bool), (DivOp, bool))> {
    let Fields::Valu(v) = &inst.fields else {
        return None;
    };
    if v.abs != 0 || v.clamp || v.omod != 0 || v.dpp.is_some() || v.sdwa.is_some() {
        return None;
    }
    match inst.name() {
        "v_fma_f32" if v.src.len() == 3 => Some((
            (op_key(inst, &v.src[0])?, (v.neg & 1) != 0),
            (op_key(inst, &v.src[1])?, (v.neg & 2) != 0),
            (op_key(inst, &v.src[2])?, (v.neg & 4) != 0),
        )),
        "v_fmac_f32" if v.src.len() == 2 => {
            let Some(Operand::Vector { reg, dwords: 1 }) = v.dst else {
                return None;
            };
            let acc = inst.read(Reg::V(reg))?;
            Some((
                (op_key(inst, &v.src[0])?, (v.neg & 1) != 0),
                (op_key(inst, &v.src[1])?, (v.neg & 2) != 0),
                (DivOp::Val(acc), (v.neg & 4) != 0),
            ))
        }
        _ => None,
    }
}

/// Matches a Newton-Raphson refined reciprocal `y ≈ 1 / d_s` (1 or 2 NR steps
/// starting from `v_rcp_f32 d_s` / `v_rcp_iflag_f32 d_s`), all in block `b`
/// with matching guard. Returns the matched instruction indices.
#[allow(clippy::too_many_arguments)]
fn match_rcp_nr(
    p: &Program,
    st: &Structured,
    defs: &HashMap<Value, Site>,
    b: usize,
    guard: Option<crate::structure::Bool>,
    y: Value,
    d_s: Value,
    depth: u8,
) -> Option<Vec<usize>> {
    let &(db, di) = defs.get(&y)?;
    if db != b || st.guards[b][di] != guard {
        return None;
    }
    let inst = &p.blocks[b].insts[di];
    if depth >= 1 && matches!(inst.name(), "v_rcp_f32" | "v_rcp_iflag_f32") {
        let Fields::Valu(v) = &inst.fields else {
            return None;
        };
        if plain_valu(v) && v.src.len() == 1 && val_of(inst, &v.src[0]) == Some(d_s) {
            return Some(vec![di]);
        }
        return None;
    }
    if depth >= 2 {
        return None;
    }
    // NR step: y_next = fma(err, y_prev, y_prev) where err = fma(-d_s, y_prev, 1.0).
    let ((a, neg_a), (bb, neg_b), (cc, neg_c)) = match_fma(inst)?;
    if neg_a || neg_b || neg_c {
        return None;
    }
    let DivOp::Val(y_prev) = cc else {
        return None;
    };
    let err_op = if a == DivOp::Val(y_prev) {
        bb
    } else if bb == DivOp::Val(y_prev) {
        a
    } else {
        return None;
    };
    let DivOp::Val(err) = err_op else {
        return None;
    };
    let &(eb, ei) = defs.get(&err)?;
    if eb != b || ei >= di || st.guards[b][ei] != guard {
        return None;
    }
    let ((ea, eneg_a), (eb_op, eneg_b), (ec, eneg_c)) = match_fma(&p.blocks[b].insts[ei])?;
    if eneg_c || ec != DivOp::Const(ONE_F32_BITS) {
        return None;
    }
    let ds_op = DivOp::Val(d_s);
    let yp_op = DivOp::Val(y_prev);
    let err_ok = (ea == ds_op && eneg_a && eb_op == yp_op && !eneg_b)
        || (eb_op == ds_op && eneg_b && ea == yp_op && !eneg_a);
    if !err_ok {
        return None;
    }
    let mut sub = match_rcp_nr(p, st, defs, b, guard, y_prev, d_s, depth + 1)?;
    if sub.iter().any(|&x| x >= ei) {
        return None;
    }
    sub.push(ei);
    sub.push(di);
    Some(sub)
}

/// Checks whether an instruction at `(jb, ji)` really reads a value `w` held in
/// `reg` (as opposed to an implicit old-VGPR preservation read on an unguarded
/// full-dword overwrite).
fn inst_really_reads(p: &Program, st: &Structured, jb: usize, ji: usize, reg: Reg) -> bool {
    // Only VGPR writes have an implicit old-value read for disabled EXEC lanes.
    let Reg::V(r) = reg else {
        return true;
    };
    let inst = &p.blocks[jb].insts[ji];
    if st.guards[jb][ji].is_some() {
        return true;
    }
    if inst.write(reg).is_none() {
        return true;
    }
    let name = inst.name();
    match &inst.fields {
        Fields::Valu(v) => {
            if v.sdwa.is_some() || v.dpp.is_some() {
                return true;
            }
            // Any explicit source naming `r` is a real read.
            if v.src.iter().any(|o| match *o {
                Operand::Vector { reg: s, dwords } => r >= s && r < s + dwords,
                _ => false,
            }) {
                return true;
            }
            // Must be a full-dword overwrite destination, not a partial/RMW op.
            let Some(Operand::Vector { reg: d, dwords }) = v.dst else {
                return true;
            };
            if r < d || r >= d + dwords {
                return true;
            }
            if name.contains("fmac")
                || name.contains("mac_")
                || name.contains("dot")
                || name.contains("mixlo")
                || name.contains("mixhi")
                || name.contains("writelane")
                || name.contains("permlane")
                || name.contains("swap")
                || name.contains("movrel")
                || name.contains("interp_p2")
                || ((name.ends_with("_f16")
                    || name.ends_with("_u16")
                    || name.ends_with("_i16")
                    || name.ends_with("_b16"))
                    && !name.starts_with("v_pk_")
                    && !name.contains("_f32_f16")
                    && !name.contains("_b32_f16"))
            {
                return true;
            }
            false
        }
        Fields::Buffer { addr, .. } => {
            if !name.contains("_load_") || name.contains("_d16") || name.contains("atomic") {
                return true;
            }
            matches!(*addr, Operand::Vector { reg: s, dwords } if r >= s && r < s + dwords)
        }
        Fields::Flat { addr, .. } => {
            if !name.contains("_load_") || name.contains("_d16") || name.contains("atomic") {
                return true;
            }
            addr.iter().any(|o| match *o {
                Operand::Vector { reg: s, dwords } => r >= s && r < s + dwords,
                _ => false,
            })
        }
        Fields::Image { addr, .. } => {
            if !(name.starts_with("image_load")
                || name.starts_with("image_sample")
                || name.starts_with("image_gather"))
                || name.contains("_d16")
                || name.contains("atomic")
            {
                return true;
            }
            addr.iter().any(|o| match *o {
                Operand::Vector { reg: s, dwords } => r >= s && r < s + dwords,
                _ => false,
            })
        }
        Fields::Ds { addr, data, .. } => {
            if !name.starts_with("ds_read") || name.contains("_d16") || name.contains("atomic") {
                return true;
            }
            addr.iter().chain(data.iter()).any(|o| match *o {
                Operand::Vector { reg: s, dwords } => r >= s && r < s + dwords,
                _ => false,
            })
        }
        _ => true,
    }
}

/// Finds all RDNA2 IEEE `f32` divide chains in `p` that can safely collapse to
/// a single DXIL `fdiv`.
pub(super) fn find_fdiv_chains(p: &Program, st: &Structured) -> DivPlan {
    let mut plan = DivPlan::default();
    let has_fixup = p
        .blocks
        .iter()
        .any(|blk| blk.insts.iter().any(|i| i.name() == "v_div_fixup_f32"));
    if !has_fixup {
        return plan;
    }

    // Map every SSA value written by an instruction to its defining site.
    let mut defs: HashMap<Value, Site> = HashMap::new();
    for (b, blk) in p.blocks.iter().enumerate() {
        for (i, inst) in blk.insts.iter().enumerate() {
            for &(_, w) in &inst.writes {
                defs.insert(w, (b, i));
            }
        }
    }

    // Collect all values referenced by structured guards/exits and phis.
    let mut phi_used: HashSet<Value> = HashSet::new();
    for blk in &p.blocks {
        for phi in &blk.phis {
            phi_used.extend(phi.args.iter().copied());
        }
    }
    let mut bool_atoms: HashSet<Value> = HashSet::new();
    for (b, exit) in st.exits.iter().enumerate() {
        if let crate::structure::LaneExit::Branch { when, .. } = *exit {
            for a in st.bools.support(when) {
                if let Atom::Lane(v) | Atom::Uniform(v) | Atom::Phi(v) = a {
                    bool_atoms.insert(v);
                }
            }
        }
        for &g in &st.guards[b] {
            if let Some(gb) = g {
                for a in st.bools.support(gb) {
                    if let Atom::Lane(v) | Atom::Uniform(v) | Atom::Phi(v) = a {
                        bool_atoms.insert(v);
                    }
                }
            }
        }
    }

    // Map every SSA value to all instruction sites that really read it.
    let mut real_uses: HashMap<Value, Vec<Site>> = HashMap::new();
    for (b, blk) in p.blocks.iter().enumerate() {
        for (i, inst) in blk.insts.iter().enumerate() {
            for &(reg, v) in &inst.reads {
                if inst_really_reads(p, st, b, i, reg) {
                    real_uses.entry(v).or_default().push((b, i));
                }
            }
        }
    }

    for (b, blk) in p.blocks.iter().enumerate() {
        for (fix_i, fix_inst) in blk.insts.iter().enumerate() {
            if fix_inst.name() != "v_div_fixup_f32" {
                continue;
            }
            let Fields::Valu(v_fix) = &fix_inst.fields else {
                continue;
            };
            if v_fix.dpp.is_some() || v_fix.sdwa.is_some() || v_fix.src.len() != 3 {
                continue;
            }
            let Some(q1) = val_of(fix_inst, &v_fix.src[0]) else {
                continue;
            };
            let (Some(den), Some(num)) = (
                op_key(fix_inst, &v_fix.src[1]),
                op_key(fix_inst, &v_fix.src[2]),
            ) else {
                continue;
            };
            let guard = st.guards[b][fix_i];

            let Some(&(fb, fmas_i)) = defs.get(&q1) else {
                continue;
            };
            if fb != b || fmas_i >= fix_i || st.guards[b][fmas_i] != guard {
                continue;
            }
            let fmas_inst = &blk.insts[fmas_i];
            if fmas_inst.name() != "v_div_fmas_f32" {
                continue;
            }
            let Fields::Valu(vf) = &fmas_inst.fields else {
                continue;
            };
            if !plain_valu(vf) || vf.src.len() != 3 {
                continue;
            }
            let Some(vcc_val) = fmas_inst.read(Reg::S(VCC)) else {
                continue;
            };
            let (Some(fa), Some(fb_val), Some(q0)) = (
                val_of(fmas_inst, &vf.src[0]),
                val_of(fmas_inst, &vf.src[1]),
                val_of(fmas_inst, &vf.src[2]),
            ) else {
                continue;
            };

            let matched = [(fa, fb_val), (fb_val, fa)].into_iter().find_map(|(r_val, y_val)| {
                // r = fma(-d_s, q0, n_s) or fma(q0, -d_s, n_s)
                let &(rb, r_i) = defs.get(&r_val)?;
                if rb != b || r_i >= fmas_i || st.guards[b][r_i] != guard {
                    return None;
                }
                let ((ra, rneg_a), (rb_op, rneg_b), (rc, rneg_c)) = match_fma(&blk.insts[r_i])?;
                if rneg_c {
                    return None;
                }
                let n_s = rc;
                let q0_op = DivOp::Val(q0);
                let d_s_op = if ra == q0_op && !rneg_a && rneg_b {
                    rb_op
                } else if rb_op == q0_op && !rneg_b && rneg_a {
                    ra
                } else {
                    return None;
                };
                let DivOp::Val(d_s) = d_s_op else {
                    return None;
                };

                // q0 = mul(n_s, y) (or q0 == y when num == 1.0)
                let mut chain: Vec<usize> = vec![fix_i, fmas_i, r_i];
                let unit_num = num == DivOp::Const(ONE_F32_BITS);
                if q0 == y_val && unit_num {
                    // Unit numerator without explicit v_mul_f32.
                } else {
                    let &(mb, mul_i) = defs.get(&q0)?;
                    if mb != b || mul_i >= r_i || st.guards[b][mul_i] != guard {
                        return None;
                    }
                    let mul_inst = &blk.insts[mul_i];
                    if mul_inst.name() != "v_mul_f32" {
                        return None;
                    }
                    let Fields::Valu(vm) = &mul_inst.fields else {
                        return None;
                    };
                    if !plain_valu(vm) || vm.src.len() != 2 {
                        return None;
                    }
                    let (ma, mb_op) = (
                        op_key(mul_inst, &vm.src[0])?,
                        op_key(mul_inst, &vm.src[1])?,
                    );
                    let y_op = DivOp::Val(y_val);
                    if !((ma == n_s && mb_op == y_op) || (mb_op == n_s && ma == y_op)) {
                        return None;
                    }
                    chain.push(mul_i);
                }

                // y = NR_1..2(v_rcp_f32(d_s))
                let nr_indices = match_rcp_nr(p, st, &defs, b, guard, y_val, d_s, 0)?;
                if nr_indices.iter().any(|&x| x >= fmas_i) {
                    return None;
                }
                chain.extend(nr_indices);

                // d_s = v_div_scale_f32(den, den, num), carry == vcc_val
                let &(dsb, ds_i) = defs.get(&d_s)?;
                if dsb != b || ds_i >= fmas_i || st.guards[b][ds_i] != guard {
                    return None;
                }
                let ds_inst = &blk.insts[ds_i];
                if ds_inst.name() != "v_div_scale_f32" {
                    return None;
                }
                let Fields::Valu(vds) = &ds_inst.fields else {
                    return None;
                };
                if !plain_valu(vds) || vds.src.len() != 3 {
                    return None;
                }
                if op_key(ds_inst, &vds.src[0]) != Some(den)
                    || op_key(ds_inst, &vds.src[1]) != Some(den)
                    || op_key(ds_inst, &vds.src[2]) != Some(num)
                {
                    return None;
                }
                let Some(Operand::Scalar { code, .. }) = vds.carry else {
                    return None;
                };
                if ds_inst.write(Reg::S(code)) != Some(vcc_val) {
                    return None;
                }
                chain.push(ds_i);

                // n_s = v_div_scale_f32(num, den, num) (or d_s if num == den, or 1.0 if unit_num)
                match n_s {
                    DivOp::Const(k) if unit_num && k == ONE_F32_BITS && q0 == y_val => {}
                    DivOp::Val(ns_val) if ns_val == d_s && num == den => {}
                    DivOp::Val(ns_val) => {
                        let &(nsb, ns_i) = defs.get(&ns_val)?;
                        if nsb != b || ns_i >= r_i || st.guards[b][ns_i] != guard {
                            return None;
                        }
                        let ns_inst = &blk.insts[ns_i];
                        if ns_inst.name() != "v_div_scale_f32" {
                            return None;
                        }
                        let Fields::Valu(vns) = &ns_inst.fields else {
                            return None;
                        };
                        if !plain_valu(vns) || vns.src.len() != 3 {
                            return None;
                        }
                        if op_key(ns_inst, &vns.src[0]) != Some(num)
                            || op_key(ns_inst, &vns.src[1]) != Some(den)
                            || op_key(ns_inst, &vns.src[2]) != Some(num)
                        {
                            return None;
                        }
                        chain.push(ns_i);
                    }
                    _ => return None,
                }

                Some(chain)
            });

            let Some(chain) = matched else {
                continue;
            };

            let chain_sites: HashSet<Site> = chain.iter().map(|&idx| (b, idx)).collect();
            // Reject overlap with an already-accepted chain.
            if chain_sites
                .iter()
                .any(|s| plan.skip.contains(s) || plan.fdiv.contains(s))
            {
                continue;
            }
            // Verify NO intermediate SSA value escapes outside `chain_sites`.
            let mut escaped = false;
            'check: for &idx in &chain {
                if idx == fix_i {
                    continue;
                }
                for &(_, w) in &blk.insts[idx].writes {
                    if phi_used.contains(&w) || bool_atoms.contains(&w) {
                        escaped = true;
                        break 'check;
                    }
                    if let Some(users) = real_uses.get(&w)
                        && users.iter().any(|u| !chain_sites.contains(u))
                    {
                        escaped = true;
                        break 'check;
                    }
                }
            }
            if escaped {
                continue;
            }

            plan.fdiv.insert((b, fix_i));
            for &idx in &chain {
                if idx != fix_i {
                    plan.skip.insert((b, idx));
                }
            }
        }
    }

    plan
}
