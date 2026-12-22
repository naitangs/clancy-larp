//! Jump threading for uniform diamonds. One arm can set a flag that fixes
//! the join's next branch. Registers recycled on that arm then never reach
//! the other successor, even if an ordinary SSA phi joins their values.
use crate::gfx10::{Fields, Operand, Valu};
use crate::ir::{Exit, Program, Reg, Value};
use crate::structure::{Atom, Bool, Bools, LaneExit, Structured};
use std::collections::HashMap;

fn plain(v: &Valu) -> bool {
    v.abs == 0
        && v.neg == 0
        && v.opsel == 0
        && !v.clamp
        && v.omod == 0
        && v.sdwa.is_none()
        && v.dpp.is_none()
}

fn immediate(op: Operand) -> Option<u32> {
    match op {
        Operand::Const(c) => crate::resource::inline(c),
        Operand::Literal(n) => Some(n),
        _ => None,
    }
}

pub(super) fn constant_edges(p: &Program, st: &Structured) -> Vec<(usize, usize, usize)> {
    let mut constants = HashMap::new();
    for (b, block) in p.blocks.iter().enumerate() {
        for (i, inst) in block.insts.iter().enumerate() {
            if inst.name() == "v_mov_b32"
                && st.guards[b][i].is_none()
                && let Fields::Valu(v) = &inst.fields
                && plain(v)
                && let [src] = v.src.as_slice()
                && let Some(word) = immediate(*src)
                && let [(_, dst)] = inst.writes.as_slice()
            {
                constants.insert(*dst, word);
            }
        }
    }
    let mut edges = Vec::new();
    for (join, block) in p.blocks.iter().enumerate() {
        let LaneExit::Branch {
            when,
            taken,
            not_taken,
        } = st.exits[join]
        else {
            continue;
        };
        if when == Bool::TRUE || when == Bool::FALSE {
            continue;
        }
        // Keep memory accesses and wave operations at their original
        // reconvergence point. Only duplicate scalar ALU and comparisons.
        if !block.insts.iter().all(|i| match &i.fields {
            Fields::Sop { .. } => true,
            Fields::Sopp { .. } => i.name().starts_with("s_cbranch_"),
            Fields::Valu(_) => i.name().starts_with("v_cmp_"),
            _ => false,
        }) {
            continue;
        }
        let [a, b] = block.preds.as_slice() else {
            continue;
        };
        // A triangle has a direct edge from the fork to the join. A full
        // diamond has an unconditional jump at the end of each arm.
        let arm_from = |arm: usize| match p.blocks[arm].preds.as_slice() {
            &[fork] if p.blocks[arm].exit == Exit::Jump(join) => Some(fork),
            _ => None,
        };
        let fork = match (arm_from(*a), arm_from(*b)) {
            (Some(f), Some(g)) if f == g => f,
            (_, Some(f)) if f == *a => f,
            (Some(f), _) if f == *b => f,
            _ => continue,
        };
        if fork == join || a == b {
            continue;
        }
        let LaneExit::Branch { when: entry, .. } = st.exits[fork] else {
            continue;
        };
        if !st
            .bools
            .support(entry)
            .iter()
            .all(|a| matches!(a, Atom::Uniform(_)))
        {
            continue;
        }
        for (edge, &pred) in block.preds.iter().enumerate() {
            let value = |v: Value| {
                let input = block
                    .phis
                    .iter()
                    .find(|p| p.value == v)
                    .map_or(v, |p| p.args[edge]);
                constants.get(&input).copied()
            };
            let known = |id: Value| {
                let inst = block
                    .insts
                    .iter()
                    .find(|i| i.writes.iter().any(|&(_, v)| v == id))?;
                let Fields::Valu(v) = &inst.fields else { return None };
                let [left, right] = v.src.as_slice() else { return None };
                let operand = |op| match op {
                    Operand::Vector { reg, dwords: 1 } => value(inst.read(Reg::V(reg))?),
                    _ => immediate(op),
                };
                let (x, y) = (operand(*left)?, operand(*right)?);
                if !plain(v) {
                    return None;
                }
                match inst.name() {
                    "v_cmp_eq_u32" | "v_cmp_eq_i32" => Some(x == y),
                    "v_cmp_ne_u32" | "v_cmp_ne_i32" => Some(x != y),
                    _ => None,
                }
            };
            // Keep the original join for the other arm, which may still go either way.
            if let Some(yes) = decided(&st.bools, when, known) {
                edges.push((pred, join, if yes { taken } else { not_taken }));
                break;
            }
        }
    }
    edges
}

/// What `when` comes to with the comparisons that `known` tells (by the mask each writes),
/// tested the earliest first whatever the order of the table. The first test it does not
/// tell stops the proof, as does a copy of the table grown past its room (its results are
/// wrong from then on). The table is copied, without its memo, only once a test is told.
fn decided(bools: &Bools, when: Bool, known: impl Fn(Value) -> Option<bool>) -> Option<bool> {
    let (mut own, mut cond) = (None::<Bools>, when);
    while let Some(first @ Atom::Lane(id)) = own.as_ref().unwrap_or(bools).support(cond).first().copied() {
        let yes = known(id)?;
        let b = own.get_or_insert_with(|| bools.same_nodes());
        cond = b.with(cond, first, yes);
        if b.overflowed() {
            return None;
        }
    }
    match cond {
        Bool::TRUE => Some(true),
        Bool::FALSE => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The structurisation's table has either order, and a branch is decided alike in both:
    /// a test not known stops the proof although a later one would settle it.
    #[test]
    fn a_branch_is_decided_alike_in_either_order() {
        for mut b in Bools::in_both_orders() {
            let [x, y] = [0, 1].map(|n| b.atom(Atom::Lane(Value(n)), n as usize));
            let both = b.and(x, y);
            let only = |n: u32, yes: bool| move |v: Value| (v == Value(n)).then_some(yes);
            assert_eq!(decided(&b, both, only(0, false)), Some(false));
            assert_eq!(decided(&b, both, only(1, false)), None);
            assert_eq!(decided(&b, both, only(0, true)), None);
            assert_eq!(decided(&b, both, |_| Some(true)), Some(true));
        }
    }

    /// A copy of the table with no room for the node a test needs proves nothing: the node it
    /// could not make reads as false, which would send every lane the other way.
    #[test]
    fn a_full_table_decides_no_branch() {
        // `x and y or z` where `x` holds: in the first order (the earliest atom at the root) a
        // node already there, in the second (the latest) a new one, `y or z`.
        for (mut b, when_full) in Bools::in_both_orders().into_iter().zip([Some(true), None]) {
            let [x, y, z] = [0, 1, 2].map(|n| b.atom(Atom::Lane(Value(n)), n as usize));
            let both = b.and(x, y);
            let when = b.or(both, z);
            let only_x = |v: Value| (v == Value(0)).then_some(true);
            let all = |_: Value| Some(true);
            assert_eq!(decided(&b, when, only_x), None);
            assert_eq!(decided(&b, when, all), Some(true));
            b.fill_up();
            assert_eq!(decided(&b, when, only_x), None);
            assert_eq!(decided(&b, when, all), when_full);
        }
    }
}
