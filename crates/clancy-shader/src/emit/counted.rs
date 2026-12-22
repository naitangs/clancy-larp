//! Loops that count to a literal: a loop whose one back edge is taken on a
//! compare of a counter with a constant, where the counter starts at a
//! constant and is stepped by a constant once a pass, ends after a number
//! of passes the code states. The lowering leaves the iteration limit
//! (`lower::LOOP_LIMIT`) off such a loop: the limit is for a loop whose end
//! depends on data, and it cut these short where the title counts past it
//! (three pixel programs that take 1,024 samples a pixel were left after
//! 128: a run's loop report).
//!
//! The shape, on the IR's values: the header has one back edge, from a
//! block that ends in `s_cbranch_scc0` or `s_cbranch_scc1`; SCC there is
//! made by `s_cmp_*` or `s_cmpk_*` (32 bits) of a value with a constant;
//! that value is one of the header's joins plus a constant (through
//! `s_add_*`, `s_sub_*`, `s_addk_i32` of constants and plain copies: a
//! loop the title's compiler unrolled steps its counter several times a
//! pass), and the join takes a constant from every entry and itself plus a
//! constant from the back edge. The values are SSA, so each is that
//! function of the join wherever its instruction stands in the loop; a
//! scalar instruction runs in every thread that reaches it
//! (`structure::Structured::guards`), so every thread makes the same
//! passes.

use super::bitcode::FxHashMap;

use crate::gfx10::{Fields, Operand};
use crate::ir::{Exit, Inst, Program, Reg, Value};

/// The most passes a count is followed for. A loop that counts further is
/// not told from one that does not end, and keeps the limit.
const FOLLOWED: u32 = 1 << 20;

#[derive(Clone, Copy)]
enum Rel {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

fn holds(rel: Rel, signed: bool, a: u32, b: u32) -> bool {
    let order = if signed { (a as i32).cmp(&(b as i32)) } else { a.cmp(&b) };
    match rel {
        Rel::Eq => order.is_eq(),
        Rel::Ne => order.is_ne(),
        Rel::Gt => order.is_gt(),
        Rel::Ge => order.is_ge(),
        Rel::Lt => order.is_lt(),
        Rel::Le => order.is_le(),
    }
}

fn immediate(op: Operand) -> Option<u32> {
    match op {
        // (the integers 0 to 64 and -1 to -16; not the floats and the flags)
        Operand::Const(c @ 128..=208) => crate::resource::inline(c),
        Operand::Literal(n) => Some(n),
        _ => None,
    }
}

/// The constant `op` gives half `half` (0 low, 1 high) of a 64-bit scalar operation: an inline
/// integer is sign-extended into the high half, a literal zero-extended.
fn immediate_half(op: Operand, half: u8) -> Option<u32> {
    match op {
        Operand::Const(c @ 128..=208) => {
            let v = crate::resource::inline(c)?;
            Some(if half == 0 { v } else { (v as i32 >> 31) as u32 })
        }
        Operand::Literal(n) => Some(if half == 0 { n } else { 0 }),
        _ => None,
    }
}

/// A 32-bit scalar compare of a register with a constant: the relation,
/// whether it is signed, the constant, and the register's value.
fn compare(inst: &Inst) -> Option<(Rel, bool, u32, Value)> {
    let name = inst.name();
    let (immediate_form, rest) = match name.strip_prefix("s_cmpk_") {
        Some(rest) => (true, rest),
        None => (false, name.strip_prefix("s_cmp_")?),
    };
    let (rel, ty) = rest.split_once('_')?;
    let signed = match ty {
        "i32" => true,
        "u32" => false,
        _ => return None,
    };
    let rel = match rel {
        "eq" => Rel::Eq,
        "lg" => Rel::Ne,
        "gt" => Rel::Gt,
        "ge" => Rel::Ge,
        "lt" => Rel::Lt,
        "le" => Rel::Le,
        _ => return None,
    };
    let Fields::Sop { src, imm, .. } = &inst.fields else { return None };
    let k = match (immediate_form, src.as_slice(), imm) {
        (true, [Operand::Scalar { dwords: 1, .. }], Some(k)) => {
            if signed {
                *k as i16 as i32 as u32
            } else {
                u32::from(*k)
            }
        }
        (false, [Operand::Scalar { dwords: 1, .. }, k], _) => immediate(*k)?,
        _ => return None,
    };
    let [(Reg::S(_), v)] = inst.reads.as_slice() else { return None };
    Some((rel, signed, k, *v))
}

/// A register stepped by a constant: the value stepped and the step.
fn stepped(inst: &Inst) -> Option<(Value, u32)> {
    let Fields::Sop { src, imm, .. } = &inst.fields else { return None };
    let [(Reg::S(_), from)] = inst.reads.as_slice() else { return None };
    let step = match (inst.name(), src.as_slice(), imm) {
        ("s_add_i32" | "s_add_u32", [Operand::Scalar { dwords: 1, .. }, k], _)
        | ("s_add_i32" | "s_add_u32", [k, Operand::Scalar { dwords: 1, .. }], _) => immediate(*k)?,
        ("s_sub_i32" | "s_sub_u32", [Operand::Scalar { dwords: 1, .. }, k], _) => immediate(*k)?.wrapping_neg(),
        ("s_addk_i32", [], Some(k)) => *k as i16 as i32 as u32,
        _ => return None,
    };
    (step != 0).then_some((*from, step))
}

/// A program's values by the instruction that makes each.
pub(super) struct Counted<'a> {
    p: &'a Program,
    made: FxHashMap<Value, (usize, usize)>,
}

impl<'a> Counted<'a> {
    pub(super) fn new(p: &'a Program) -> Self {
        let mut made = FxHashMap::default();
        for (b, block) in p.blocks.iter().enumerate() {
            for (i, inst) in block.insts.iter().enumerate() {
                for &(_, v) in &inst.writes {
                    made.insert(v, (b, i));
                }
            }
        }
        Self { p, made }
    }

    fn inst(&self, v: Value) -> Option<&'a Inst> {
        let &(b, i) = self.made.get(&v)?;
        Some(&self.p.blocks[b].insts[i])
    }

    /// `v`, or the value it is a plain copy of (`s_mov_b32` of a register).
    fn source(&self, mut v: Value) -> Value {
        for _ in 0..8 {
            let Some(inst) = self.inst(v) else { break };
            let Fields::Sop { src, .. } = &inst.fields else { break };
            let ("s_mov_b32", [Operand::Scalar { dwords: 1, .. }], [(Reg::S(_), from)]) =
                (inst.name(), src.as_slice(), inst.reads.as_slice())
            else {
                break;
            };
            v = *from;
        }
        v
    }

    /// `v` as a value plus a constant: the value under its constant steps
    /// and plain copies.
    fn plus(&self, v: Value) -> (Value, u32) {
        let (mut v, mut by) = (self.source(v), 0u32);
        for _ in 0..64 {
            let Some((from, step)) = self.inst(v).and_then(stepped) else { break };
            by = by.wrapping_add(step);
            v = self.source(from);
        }
        (v, by)
    }

    /// The constant `v` is, where one instruction says so.
    fn constant(&self, v: Value) -> Option<u32> {
        let inst = self.inst(self.source(v))?;
        let Fields::Sop { src, imm, .. } = &inst.fields else { return None };
        match (inst.name(), src.as_slice(), imm) {
            ("s_mov_b32", [k], _) => immediate(*k),
            ("s_movk_i32", [], Some(k)) => Some(*k as i16 as i32 as u32),
            _ => None,
        }
    }

    /// The counter `tested` of the loop at `header` (whose back edge is its predecessor `at`):
    /// its start, its step a pass, and what the test adds to the join.
    fn counter_bounds(&self, header: usize, at: usize, tested: Value) -> Option<(u32, u32, u32)> {
        let h = &self.p.blocks[header];
        // The join the test reads, and what the back edge gives it.
        let (join, ahead) = self.plus(tested);
        let join = h.phis.iter().find(|f| f.value == join)?;
        if join.args.len() != h.preds.len() {
            return None;
        }
        let (mut start, mut step) = (None, 0);
        for (i, &arg) in join.args.iter().enumerate() {
            if i == at {
                let (from, by) = self.plus(arg);
                if from != join.value || by == 0 {
                    return None;
                }
                step = by;
            } else {
                let c = self.constant(arg)?;
                if start.is_some_and(|s| s != c) {
                    return None;
                }
                start = Some(c);
            }
        }
        Some((start?, step, ahead))
    }

    /// The passes the loop at `header` makes each time it is entered, if it
    /// counts to a literal (the module's comment). `back` tells the
    /// header's predecessors that are back edges.
    pub(super) fn passes(&self, header: usize, back: impl Fn(usize) -> bool) -> Option<u32> {
        let h = &self.p.blocks[header];
        let mut latches = h.preds.iter().enumerate().filter(|&(_, &q)| back(q));
        let (at, &latch) = latches.next()?;
        if latches.next().is_some() {
            return None;
        }
        let l = &self.p.blocks[latch];
        let Exit::Branch { taken, not_taken } = l.exit else { return None };
        if (taken == header) == (not_taken == header) {
            return None;
        }
        let branch = l.insts.last()?;
        if let Some(on) = match branch.name() {
            "s_cbranch_scc1" => Some(true),
            "s_cbranch_scc0" => Some(false),
            _ => None,
        } && let Some(scc) = branch.reads.iter().find(|r| r.0 == Reg::Scc).map(|r| r.1)
            && let Some((rel, signed, k, tested)) = self.inst(scc).and_then(compare)
            && let Some((start, step, ahead)) = self.counter_bounds(header, at, tested)
        {
            // The back edge is taken while the compare gives this.
            let stays = on == (taken == header);
            let mut c = start;
            for n in 1..=FOLLOWED {
                if holds(rel, signed, c.wrapping_add(ahead), k) != stays {
                    return Some(n);
                }
                c = c.wrapping_add(step);
            }
            return None;
        }
        // (on AMD hosts only: elsewhere such a loop keeps the limit, as before)
        if !super::lower::host_is_amd() {
            return None;
        }
        self.mask_terminated_passes(header, at, branch, taken == header)
    }

    /// The passes of a loop whose back edge is taken on a lane mask (or a test of one) that a
    /// counted compare clears: at the pass where the compare gives the value that empties the
    /// mask of every lane (`s_cselect` of -1 or EXEC on it, then `s_andn2` of EXEC with that,
    /// through `s_or`/`s_and` with other masks), the loop ends whatever else holds. The
    /// title's ray marches end so on their 10,000th step.
    fn mask_terminated_passes(&self, header: usize, at: usize, branch: &Inst, taken_is_header: bool) -> Option<u32> {
        if !matches!(branch.name(), "s_cbranch_execnz" | "s_cbranch_execz" | "s_cbranch_scc0" | "s_cbranch_scc1") {
            return None;
        }
        let mut seen = Vec::new();
        let mut work: Vec<(Value, u8)> = branch.reads.iter().map(|&(_, v)| (v, 0)).collect();
        let mut compares = Vec::new();
        while let Some((v, depth)) = work.pop() {
            if depth >= 32 || seen.contains(&v) {
                continue;
            }
            seen.push(v);
            let Some(inst) = self.inst(v) else { continue };
            if compare(inst).is_some()
                && let Some(&(_, scc)) = inst.writes.iter().find(|w| w.0 == Reg::Scc)
            {
                compares.push((scc, inst));
            }
            for &(_, r) in &inst.reads {
                work.push((r, depth + 1));
            }
        }
        for (cmp_scc, cmp_inst) in compares {
            let Some((rel, signed, k, tested)) = compare(cmp_inst) else { continue };
            let Some((start, step, ahead)) = self.counter_bounds(header, at, tested) else {
                continue;
            };
            for stop_val in [true, false] {
                let eval = MaskEval { counted: self, cmp_scc, stop_val };
                if !eval.forces_exit(branch, taken_is_header) {
                    continue;
                }
                let mut c = start;
                for n in 1..=FOLLOWED {
                    if holds(rel, signed, c.wrapping_add(ahead), k) == stop_val {
                        return Some(n);
                    }
                    c = c.wrapping_add(step);
                }
                return None;
            }
        }
        None
    }
}

/// A 32-bit half of a lane mask as far as [`MaskEval`] can tell.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MaskWord {
    Zero,
    AllOnes,
    Exact(Value),
    Unknown,
}

/// SCC as far as [`MaskEval`] can tell.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SccVal {
    Bool(bool),
    Unknown,
}

/// The lane masks of a loop's back edge where the compare whose SCC is `cmp_scc` gives
/// `stop_val`.
struct MaskEval<'a> {
    counted: &'a Counted<'a>,
    cmp_scc: Value,
    stop_val: bool,
}

impl MaskEval<'_> {
    /// Whether the back edge `branch` is not taken then.
    fn forces_exit(&self, branch: &Inst, taken_is_header: bool) -> bool {
        match branch.name() {
            "s_cbranch_execnz" if taken_is_header => self.all_exec_zero(branch),
            "s_cbranch_execz" if !taken_is_header => self.all_exec_zero(branch),
            "s_cbranch_scc0" | "s_cbranch_scc1" => {
                let stays = (branch.name() == "s_cbranch_scc1") == taken_is_header;
                branch
                    .reads
                    .iter()
                    .find(|r| r.0 == Reg::Scc)
                    .is_some_and(|&(_, scc)| self.eval_scc(scc, 0) == SccVal::Bool(!stays))
            }
            _ => false,
        }
    }

    /// Whether EXEC as `branch` reads it is zero, both halves of a wave64 one.
    fn all_exec_zero(&self, branch: &Inst) -> bool {
        let (mut saw_lo, mut saw_hi) = (false, false);
        for &(reg, val) in &branch.reads {
            if reg == Reg::S(crate::ir::EXEC) {
                saw_lo = true;
                if self.eval_value(val, 0) != MaskWord::Zero {
                    return false;
                }
            } else if reg == Reg::S(crate::ir::EXEC + 1) {
                saw_hi = true;
                if self.eval_value(val, 0) != MaskWord::Zero {
                    return false;
                }
            }
        }
        saw_lo && (!self.counted.p.wave64 || saw_hi)
    }

    fn eval_scc(&self, v: Value, depth: u8) -> SccVal {
        if v == self.cmp_scc {
            return SccVal::Bool(self.stop_val);
        }
        if depth >= 32 {
            return SccVal::Unknown;
        }
        let Some(inst) = self.counted.inst(v) else {
            return SccVal::Unknown;
        };
        let Fields::Sop { src, .. } = &inst.fields else {
            return SccVal::Unknown;
        };
        // (SCC of a bit operation: whether its result is not zero)
        let zero = |halves: &[u8], f: &dyn Fn(u8) -> MaskWord| halves.iter().all(|&h| f(h) == MaskWord::Zero);
        match inst.name() {
            "s_andn2_b64" | "s_andn2_b32" if src.len() == 2 => {
                let halves: &[u8] = if inst.name().ends_with("64") { &[0, 1] } else { &[0] };
                if zero(halves, &|h| self.eval_andn2(inst, &src[0], &src[1], h, depth + 1)) {
                    SccVal::Bool(false)
                } else {
                    SccVal::Unknown
                }
            }
            "s_and_b64" | "s_and_b32" if src.len() == 2 => {
                let halves: &[u8] = if inst.name().ends_with("64") { &[0, 1] } else { &[0] };
                if zero(halves, &|h| self.eval_and(inst, &src[0], &src[1], h, depth + 1)) {
                    SccVal::Bool(false)
                } else {
                    SccVal::Unknown
                }
            }
            _ => SccVal::Unknown,
        }
    }

    /// The value of half `half` of the 32- or 64-bit operand `op` of `inst`.
    fn op_value(inst: &Inst, op: &Operand, half: u8) -> Option<Value> {
        match *op {
            Operand::Scalar { code, dwords } if half == 0 || dwords == 2 => inst.read(Reg::S(code + half)),
            _ => None,
        }
    }

    fn eval_op(&self, inst: &Inst, op: &Operand, half: u8, depth: u8) -> MaskWord {
        if let Some(c) = immediate_half(*op, half) {
            return match c {
                0 => MaskWord::Zero,
                u32::MAX => MaskWord::AllOnes,
                _ => MaskWord::Unknown,
            };
        }
        let Some(v) = Self::op_value(inst, op, half) else {
            return MaskWord::Unknown;
        };
        self.eval_value(v, depth)
    }

    fn eval_value(&self, v: Value, depth: u8) -> MaskWord {
        if depth >= 32 {
            return MaskWord::Exact(v);
        }
        let Some(inst) = self.counted.inst(v) else {
            return MaskWord::Exact(v);
        };
        let Some(half) = inst.writes.iter().position(|w| w.1 == v && matches!(w.0, Reg::S(_))).map(|pos| pos as u8)
        else {
            return MaskWord::Exact(v);
        };
        let Fields::Sop { src, .. } = &inst.fields else {
            return MaskWord::Exact(v);
        };
        let half = match inst.name() {
            "s_mov_b32" | "s_cselect_b32" | "s_or_b32" | "s_and_b32" | "s_andn2_b32" => 0,
            _ => half.min(1),
        };
        match inst.name() {
            "s_mov_b32" | "s_mov_b64" if src.len() == 1 => self.eval_op(inst, &src[0], half, depth + 1),
            "s_cselect_b32" | "s_cselect_b64" if src.len() == 2 => {
                let Some(scc) = inst.reads.iter().find(|r| r.0 == Reg::Scc).map(|r| r.1) else {
                    return MaskWord::Exact(v);
                };
                match self.eval_scc(scc, depth + 1) {
                    SccVal::Bool(true) => self.eval_op(inst, &src[0], half, depth + 1),
                    SccVal::Bool(false) => self.eval_op(inst, &src[1], half, depth + 1),
                    SccVal::Unknown => MaskWord::Exact(v),
                }
            }
            "s_or_b32" | "s_or_b64" if src.len() == 2 => {
                let a = self.eval_op(inst, &src[0], half, depth + 1);
                let b = self.eval_op(inst, &src[1], half, depth + 1);
                match (a, b) {
                    (MaskWord::AllOnes, _) | (_, MaskWord::AllOnes) => MaskWord::AllOnes,
                    (MaskWord::Zero, x) | (x, MaskWord::Zero) => x,
                    _ => MaskWord::Exact(v),
                }
            }
            "s_and_b32" | "s_and_b64" if src.len() == 2 => {
                let r = self.eval_and(inst, &src[0], &src[1], half, depth + 1);
                if r == MaskWord::Unknown { MaskWord::Exact(v) } else { r }
            }
            "s_andn2_b32" | "s_andn2_b64" if src.len() == 2 => {
                let r = self.eval_andn2(inst, &src[0], &src[1], half, depth + 1);
                if r == MaskWord::Unknown { MaskWord::Exact(v) } else { r }
            }
            _ => MaskWord::Exact(v),
        }
    }

    fn eval_and(&self, inst: &Inst, a: &Operand, b: &Operand, half: u8, depth: u8) -> MaskWord {
        match (self.eval_op(inst, a, half, depth), self.eval_op(inst, b, half, depth)) {
            (MaskWord::Zero, _) | (_, MaskWord::Zero) => MaskWord::Zero,
            (MaskWord::AllOnes, x) | (x, MaskWord::AllOnes) => x,
            _ => MaskWord::Unknown,
        }
    }

    /// `src0 & !src1`: zero where `src0` is, where `src1` is all ones, or where `src1` holds
    /// every bit `src0` has.
    fn eval_andn2(&self, inst: &Inst, src0: &Operand, src1: &Operand, half: u8, depth: u8) -> MaskWord {
        if self.eval_op(inst, src0, half, depth) == MaskWord::Zero
            || self.eval_op(inst, src1, half, depth) == MaskWord::AllOnes
        {
            return MaskWord::Zero;
        }
        if let Some(target) = Self::op_value(inst, src0, half)
            && self.covers_op(inst, src1, half, target, depth)
        {
            return MaskWord::Zero;
        }
        MaskWord::Unknown
    }

    /// Whether half `half` of operand `op` of `inst` holds every bit of `target`.
    fn covers_op(&self, inst: &Inst, op: &Operand, half: u8, target: Value, depth: u8) -> bool {
        if immediate_half(*op, half) == Some(u32::MAX) {
            return true;
        }
        let Some(v) = Self::op_value(inst, op, half) else {
            return false;
        };
        self.covers_val(v, target, depth)
    }

    fn covers_val(&self, expr: Value, target: Value, depth: u8) -> bool {
        if expr == target || self.eval_value(expr, depth) == MaskWord::AllOnes {
            return true;
        }
        if depth >= 32 {
            return false;
        }
        let Some(inst) = self.counted.inst(expr) else {
            return false;
        };
        let Some(half) =
            inst.writes.iter().position(|w| w.1 == expr && matches!(w.0, Reg::S(_))).map(|pos| pos as u8)
        else {
            return false;
        };
        let Fields::Sop { src, .. } = &inst.fields else {
            return false;
        };
        let half = match inst.name() {
            "s_mov_b32" | "s_cselect_b32" | "s_or_b32" | "s_and_b32" => 0,
            _ => half.min(1),
        };
        match inst.name() {
            "s_mov_b32" | "s_mov_b64" if src.len() == 1 => self.covers_op(inst, &src[0], half, target, depth + 1),
            "s_cselect_b32" | "s_cselect_b64" if src.len() == 2 => {
                let Some(scc) = inst.reads.iter().find(|r| r.0 == Reg::Scc).map(|r| r.1) else {
                    return false;
                };
                match self.eval_scc(scc, depth + 1) {
                    SccVal::Bool(true) => self.covers_op(inst, &src[0], half, target, depth + 1),
                    SccVal::Bool(false) => self.covers_op(inst, &src[1], half, target, depth + 1),
                    SccVal::Unknown => false,
                }
            }
            "s_or_b32" | "s_or_b64" if src.len() == 2 => {
                self.covers_op(inst, &src[0], half, target, depth + 1)
                    || self.covers_op(inst, &src[1], half, target, depth + 1)
            }
            "s_and_b32" | "s_and_b64" if src.len() == 2 => {
                self.covers_op(inst, &src[0], half, target, depth + 1)
                    && self.covers_op(inst, &src[1], half, target, depth + 1)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The passes of the first loop of the program `words` (a wave64 one with `wave64`), counted
    /// as on an AMD host (`amd`) or another.
    fn counted_passes_for(words: &[u32], wave64: bool, amd: bool) -> Option<u32> {
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let p = crate::ir::build(&bytes, wave64, 8).expect("a GFX10 test program");
        let c = Counted::new(&p);
        let rpo = crate::ir::reverse_postorder(&p.blocks);
        let mut pos = vec![usize::MAX; p.blocks.len()];
        for (i, &b) in rpo.iter().enumerate() {
            pos[b] = i;
        }
        let was = super::super::lower::TEST_HOST_AMD.replace(Some(amd));
        let mut found = None;
        for &b in &rpo {
            let back = |q: usize| pos[q] != usize::MAX && pos[b] <= pos[q];
            if p.blocks[b].preds.iter().any(|&q| back(q)) {
                found = Some(c.passes(b, back));
                break;
            }
        }
        super::super::lower::TEST_HOST_AMD.set(was);
        found.flatten()
    }

    #[test]
    fn a_wave64_march_ended_by_a_mask_at_its_10000th_pass_is_counted_on_amd() {
        // s_mov_b32 s10, 0
        // header:
        //   s_addk_i32 s10, 1
        //   s_cmpk_gt_i32 s10, 0x270f
        //   s_cselect_b64 s[14:15], -1, 0
        //   s_or_b64 s[14:15], s[14:15], s[12:13]
        //   s_andn2_b64 exec, exec, s[14:15]
        //   s_cbranch_execnz header
        // s_endpgm
        let program = [
            0xBE8A_0380, // s_mov_b32 s10, 0
            0xB78A_0001, // s_addk_i32 s10, 1
            0xB28A_270F, // s_cmpk_gt_i32 s10, 0x270f
            0x858E_80C1, // s_cselect_b64 s[14:15], -1, 0
            0x888E_0C0E, // s_or_b64 s[14:15], s[14:15], s[12:13]
            0x8AFE_0E7E, // s_andn2_b64 exec, exec, s[14:15]
            0xBF89_FFFA, // s_cbranch_execnz -6 (to the header)
            0xBF81_0000, // s_endpgm
        ];
        assert_eq!(counted_passes_for(&program, true, true), Some(10_000));
        // Elsewhere the loop keeps its limit, as before.
        assert_eq!(counted_passes_for(&program, true, false), None);
    }

    #[test]
    fn a_literal_all_ones_in_a_64_bit_mask_does_not_cover_the_high_half() {
        // Operand::Literal(u32::MAX) zero-extends to 0x0000_0000_FFFF_FFFF in a 64-bit scalar
        // operation: the high half of EXEC (s15 here) is not cleared.
        let program = [
            0xBE8A_0380, // s_mov_b32 s10, 0
            0xB78A_0001, // s_addk_i32 s10, 1
            0xB28A_270F, // s_cmpk_gt_i32 s10, 0x270f
            0x858E_80FF, // s_cselect_b64 s[14:15], literal, 0
            0xFFFF_FFFF, // literal = u32::MAX (high half 0)
            0x8AFE_0E7E, // s_andn2_b64 exec, exec, s[14:15]
            0xBF89_FFFA, // s_cbranch_execnz -6 (to the header)
            0xBF81_0000, // s_endpgm
        ];
        assert_eq!(counted_passes_for(&program, true, true), None);
    }

    #[test]
    fn an_early_exit_chained_through_exec_is_counted() {
        let program = [
            0xBE8A_0380, // s_mov_b32 s10, 0
            0xB78A_0001, // s_addk_i32 s10, 1
            0x8AFE_0C7E, // s_andn2_b64 exec, exec, s[12:13] (lanes that are done leave)
            0xB28A_270F, // s_cmpk_gt_i32 s10, 0x270f
            0x858E_807E, // s_cselect_b64 s[14:15], exec, 0
            0x8AFE_0E7E, // s_andn2_b64 exec, exec, s[14:15]
            0xBF89_FFFA, // s_cbranch_execnz -6 (to the header)
            0xBF81_0000, // s_endpgm
        ];
        assert_eq!(counted_passes_for(&program, true, true), Some(10_000));
    }

    #[test]
    fn operands_of_andn2_the_wrong_way_round_stay_uncounted() {
        // (exec | s[12:13]) & !exec is not zero.
        let program = [
            0xBE8A_0380, // s_mov_b32 s10, 0
            0xB78A_0001, // s_addk_i32 s10, 1
            0xB28A_270F, // s_cmpk_gt_i32 s10, 0x270f
            0x858E_807E, // s_cselect_b64 s[14:15], exec, 0
            0x888E_0C0E, // s_or_b64 s[14:15], s[14:15], s[12:13]
            0x8AFE_7E0E, // s_andn2_b64 exec, s[14:15], exec
            0xBF89_FFFA, // s_cbranch_execnz -6 (to the header)
            0xBF81_0000, // s_endpgm
        ];
        assert_eq!(counted_passes_for(&program, true, true), None);
    }

    #[test]
    fn clearing_only_the_low_half_of_a_wave64_exec_stays_uncounted() {
        let program = [
            0xBE8A_0380, // s_mov_b32 s10, 0
            0xB78A_0001, // s_addk_i32 s10, 1
            0xB28A_270F, // s_cmpk_gt_i32 s10, 0x270f
            0x850E_80C1, // s_cselect_b32 s14, -1, 0
            0x8A7E_0E7E, // s_andn2_b32 exec_lo, exec_lo, s14
            0xBF89_FFFB, // s_cbranch_execnz -5 (to the header)
            0xBF81_0000, // s_endpgm
        ];
        assert_eq!(counted_passes_for(&program, true, true), None);
    }
}
