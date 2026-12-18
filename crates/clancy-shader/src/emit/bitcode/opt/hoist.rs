//! [`HOIST`](super::HOIST): a heap handle made the same way in blocks of which
//! none runs above the others (the two sides of a branch) is made once, in the
//! block above them all (their nearest common dominator), and every one of them
//! takes it; with it the index arithmetic and the annotation it needs. Only a
//! handle whose index is the same in every lane of the group by how it is made
//! (constants, constant buffer reads, the group's id and arithmetic on those:
//! [`Module::group_uniform`]) and is bounded by a constant (`umin` with a
//! constant), so the handle made where it was not made before is the same
//! valid handle. At most 6 handles end in one block, each from at most two
//! levels down (what lives across many blocks costs registers).

use super::{Bin, Effect, Module, Op, Term, Ty, V, for_each_operand, map_operands, resolve};
use crate::emit::bitcode::{Const, FxHashMap};

/// A handle hoisted from deeper below its new block than this stays.
const MAX_DEPTH: usize = 2;
/// At most this many heap handles in a block that handles are hoisted to.
const MAX_HANDLES: usize = 6;

/// What makes two instructions the same value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Bin(u8, Ty, V, V),
    Cast(u8, Ty, V),
    Cmp(u8, V, V),
    Select(V, V, V),
    Extract(V, u32),
    Call(u32, Vec<V>),
}

impl Module {
    /// Whether `v` is the same in every lane of the group by how it is made:
    /// constants (not undefined), and pure arithmetic, constant buffer reads,
    /// sizes, handles and the group's id of such values. No join and no wave
    /// operation counts: a value made so is the same wherever it is computed.
    pub(super) fn group_uniform(&self, v: V, memo: &mut [Option<bool>], depth: u32) -> bool {
        match v {
            V::Const(c) => match &self.consts[c as usize].1 {
                Const::Undef => false,
                Const::Aggregate(fields) => fields.iter().all(|&f| self.group_uniform(V::Const(f), memo, depth)),
                _ => true,
            },
            V::Global(_) | V::Func(_) => true,
            V::Inst(i) if depth != 0 => {
                if let Some(known) = memo[i as usize] {
                    return known;
                }
                let mut same = |v| self.group_uniform(v, memo, depth - 1);
                let known = match &self.insts[i as usize].op {
                    Op::Bin(_, a, b) | Op::Cmp(_, a, b) => same(*a) && same(*b),
                    Op::Cast(_, v) | Op::Extract(v, _) => same(*v),
                    Op::Select(c, a, b) => same(*c) && same(*a) && same(*b),
                    Op::Call(f, args) => {
                        let short = self.dx_name(*f);
                        let source = matches!(
                            short,
                            "groupId.i32" | "createHandleFromBinding" | "createHandleFromHeap" | "annotateHandle"
                        ) || short.starts_with("cbufferLoadLegacy.")
                            || short.starts_with("getDimensions")
                            || self.is_speculatable_call(short, args)
                                && !short.starts_with("threadId")
                                && !short.starts_with("flattenedThreadId");
                        source && args.iter().all(|&a| same(a))
                    }
                    _ => false,
                };
                memo[i as usize] = Some(known);
                known
            }
            _ => false,
        }
    }

    /// Whether `v` is bounded by a constant: a constant, or `umin` with one.
    pub(super) fn bounded_index(&self, v: V) -> bool {
        if self.int_k(v).is_some() {
            return true;
        }
        let V::Inst(i) = v else { return false };
        match &self.insts[i as usize].op {
            Op::Call(f, args) => {
                self.dx_name(*f) == "binary.i32"
                    && args.first().is_some_and(|&op| self.int_k(op) == Some((32, 40)))
                    && args.get(2).is_some_and(|&k| self.int_k(k).is_some())
            }
            _ => false,
        }
    }

    fn hoist_key(&self, i: u32) -> Option<Key> {
        let inst = &self.insts[i as usize];
        Some(match &inst.op {
            Op::Bin(op, a, b) => Key::Bin(*op as u8, inst.ty, *a, *b),
            Op::Cast(op, v) => Key::Cast(*op as u8, inst.ty, *v),
            Op::Cmp(p, a, b) => Key::Cmp(*p, *a, *b),
            Op::Select(c, t, f) => Key::Select(*c, *t, *f),
            Op::Extract(v, k) => Key::Extract(*v, *k),
            Op::Call(f, args) => Key::Call(*f, args.clone()),
            _ => return None,
        })
    }

    /// [`super::HOIST`]; whether anything moved.
    pub(super) fn hoist_heap_handles(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let effects = self.effects();
        let mut memo = vec![None; self.insts.len()];
        let heap_fn = |m: &Module, i: u32| {
            matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.createHandleFromHeap")
        };
        // The handles that may move, and what they are made of.
        let mut needed = vec![false; self.insts.len()];
        let mut work = Vec::new();
        for b in 0..self.blocks.len() {
            for &i in &self.blocks[b].body {
                if let Op::Call(_, args) = &self.insts[i as usize].op
                    && heap_fn(self, i)
                    && args.get(1).is_some_and(|&x| self.bounded_index(x) && self.group_uniform(x, &mut memo, 16))
                {
                    needed[i as usize] = true;
                    work.push(i);
                }
            }
        }
        if work.is_empty() {
            return false;
        }
        while let Some(i) = work.pop() {
            let mut ops = Vec::new();
            for_each_operand(&self.insts[i as usize].op, |v| ops.push(v));
            for v in ops {
                if let V::Inst(o) = v
                    && !needed[o as usize]
                    && self.class(&effects, o) == Effect::Pure
                    && !matches!(self.insts[o as usize].op, Op::Load(_) | Op::Gep(..) | Op::Phi(_))
                    && !matches!(self.insts[o as usize].op, Op::Bin(Bin::UDiv | Bin::SDiv | Bin::URem, ..))
                    && self.group_uniform(v, &mut memo, 16)
                {
                    needed[o as usize] = true;
                    work.push(o);
                }
            }
        }
        for b in 0..self.blocks.len() {
            for &i in &self.blocks[b].body {
                if let Op::Call(f, args) = &self.insts[i as usize].op
                    && self.funcs[*f as usize].name == "dx.op.annotateHandle"
                    && let Some(&V::Inst(h)) = args.get(1)
                    && needed[h as usize]
                {
                    needed[i as usize] = true;
                }
            }
        }
        let mut changed = false;
        for _ in 0..8 {
            let tree = self.dominator_tree();
            if tree.order.len() < 3 {
                break;
            }
            let n = self.blocks.len();
            let mut depth = vec![0usize; n];
            for &b in tree.order.iter().skip(1) {
                depth[b] = depth[tree.idom[b]] + 1;
            }
            let lca = |mut a: usize, mut b: usize| -> usize {
                while depth[a] > depth[b] {
                    a = tree.idom[a];
                }
                while depth[b] > depth[a] {
                    b = tree.idom[b];
                }
                while a != b {
                    a = tree.idom[a];
                    b = tree.idom[b];
                }
                a
            };
            let mut def_block = vec![usize::MAX; self.insts.len()];
            for &b in &tree.order {
                for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    def_block[i as usize] = b;
                }
            }
            // The same instruction in several blocks, in the tree's order.
            let mut group_of: FxHashMap<Key, usize> = FxHashMap::default();
            let mut groups: Vec<Vec<(usize, u32)>> = Vec::new();
            for &b in tree.order.iter().skip(1) {
                for &i in &self.blocks[b].body {
                    if !needed[i as usize] {
                        continue;
                    }
                    let Some(key) = self.hoist_key(i) else { continue };
                    let g = *group_of.entry(key).or_insert_with(|| {
                        groups.push(Vec::new());
                        groups.len() - 1
                    });
                    groups[g].push((b, i));
                }
            }
            let mut handles_in = vec![0usize; n];
            for &b in &tree.order {
                handles_in[b] = self.blocks[b].body.iter().filter(|&&i| heap_fn(self, i)).count();
            }
            let mut moved = vec![false; self.insts.len()];
            let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
            let mut to: Vec<Vec<u32>> = vec![Vec::new(); n];
            let mut round = false;
            for occ in groups {
                if occ.len() < 2 || occ.iter().all(|&(b, _)| b == occ[0].0) {
                    continue;
                }
                let top = occ.iter().skip(1).fold(occ[0].0, |acc, &(b, _)| lca(acc, b));
                // One of them already runs above the others: merging does the rest.
                if occ.iter().any(|&(b, _)| b == top) {
                    continue;
                }
                if occ.iter().any(|&(b, _)| depth[b] - depth[top] > MAX_DEPTH) {
                    continue;
                }
                let rep = occ[0].1;
                let is_heap = heap_fn(self, rep);
                if is_heap && handles_in[top] >= MAX_HANDLES {
                    continue;
                }
                let mut ready = true;
                for_each_operand(&self.insts[rep as usize].op, |v| {
                    if let V::Inst(o) = v {
                        let d = def_block[o as usize];
                        if d == usize::MAX || !super::licm::dominates(&tree.idom, d, top) {
                            ready = false;
                        }
                    }
                });
                if !ready {
                    continue;
                }
                if is_heap {
                    handles_in[top] += 1;
                }
                moved[rep as usize] = true;
                to[top].push(rep);
                for &(_, other) in &occ[1..] {
                    repl[other as usize] = Some(V::Inst(rep));
                }
                round = true;
            }
            if !round {
                break;
            }
            changed = true;
            for &b in &tree.order {
                self.blocks[b].body.retain(|&i| !moved[i as usize] && repl[i as usize].is_none());
                let add = std::mem::take(&mut to[b]);
                self.blocks[b].body.extend(add);
            }
            for blk in &mut self.blocks {
                for &i in blk.phis.iter().chain(&blk.body) {
                    map_operands(&mut self.insts[i as usize].op, |v| resolve(&repl, v));
                }
                if let Some(Term::CondBr(c, t, f)) = blk.term {
                    blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// `entry` branches on a lane's input to `then` and `other`, which both
    /// make a heap handle of `index(cbuffer value)`, clamped by `umin` when
    /// `bounded`, and read through it; both join in `end`.
    fn two_sides(uniform: bool, bounded: bool, extra: u32) -> (Module, [usize; 3]) {
        let mut m = Module::default();
        let i32t = m.int(32);
        let i1 = m.int(1);
        let void = m.void();
        let h = m.named_struct("dx.types.Handle", vec![]);
        let props = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let in_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let heap_ty = m.func_ty(h, vec![i32t, i32t, i1, i1]);
        let ann_ty = m.func_ty(h, vec![i32t, h, props]);
        let bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        let ld_ty = m.func_ty(i32t, vec![i32t, h, i32t]);
        let st_ty = m.func_ty(void, vec![i32t, i32t]);
        let main_ty = m.func_ty(void, vec![]);
        for t in [in_ty, heap_ty, ann_ty, bin_ty, ld_ty, st_ty, main_ty] {
            m.ptr(t);
        }
        let input = m.function("dx.op.loadInput.i32", in_ty, Some(Attr::ReadNone), false);
        let cb = m.function("dx.op.cbufferLoadLegacy.i32", in_ty, Some(Attr::ReadOnly), false);
        let heap = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
        let annotate = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
        let binary = m.function("dx.op.binary.i32", bin_ty, Some(Attr::ReadNone), false);
        let load = m.function("dx.op.bufferLoad.i32", ld_ty, Some(Attr::ReadOnly), false);
        let store = m.function("dx.op.bufferStore.i32", st_ty, Some(Attr::NoUnwind), false);
        m.function("main", main_ty, None, true);
        let entry = m.new_block();
        let (then, other, end) = (m.new_block(), m.new_block(), m.new_block());
        let (zero, one, op40, op218, op216, limit) = (m.i32(0), m.i32(1), m.i32(40), m.i32(218), m.i32(216), m.i32(1000));
        let no = m.bool(false);
        let lane = m.call(entry, input, vec![zero, zero]);
        let row = m.call(entry, cb, vec![zero, zero]);
        let source = if uniform { row } else { lane };
        let c = m.cmp(entry, pred::EQ, lane, zero);
        m.terminate(entry, Term::CondBr(c, then, other));
        let kind = m.i32(11);
        let p = m.aggregate(props, &[kind, zero]);
        let mut got = Vec::new();
        for b in [then, other] {
            let index = m.bin(b, Bin::Add, source, one);
            let index = if bounded { m.call(b, binary, vec![op40, index, limit]) } else { index };
            let hh = m.call(b, heap, vec![op218, index, no, no]);
            let hh = m.call(b, annotate, vec![op216, hh, p]);
            got.push(m.call(b, load, vec![zero, hh, zero]));
            m.terminate(b, Term::Br(end));
        }
        let j = m.phi(end, i32t);
        m.set_phi(j, vec![(got[0], then), (got[1], other)]);
        m.call(end, store, vec![j, zero]);
        m.terminate(end, Term::Ret);
        m.optimise(ALL);
        m.optimise_extra(ALL, extra);
        m.write();
        (m, [entry, then, other])
    }

    fn handles_in(m: &Module, b: usize) -> usize {
        m.blocks[b]
            .body
            .iter()
            .filter(|&&i| matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.createHandleFromHeap"))
            .count()
    }

    #[test]
    fn a_uniform_bounded_handle_made_on_both_sides_is_made_once_above_them() {
        let count = |uniform, bounded, extra| {
            let (m, [entry, then, other]) = two_sides(uniform, bounded, extra);
            (handles_in(&m, entry), handles_in(&m, then), handles_in(&m, other))
        };
        assert_eq!(count(true, true, 0), (0, 1, 1), "off: as before");
        assert_eq!(count(true, true, HOIST), (1, 0, 0));
        assert_eq!(count(false, true, HOIST), (0, 1, 1), "an index of the lane's own");
        assert_eq!(count(true, false, HOIST), (0, 1, 1), "an index without a bound");
    }

    #[test]
    fn group_uniform_sees_through_arithmetic_and_not_through_lanes() {
        let (m, _) = two_sides(true, true, 0);
        let mut memo = vec![None; m.insts.len()];
        let mut uniform = 0;
        let mut lane = 0;
        for i in 0..m.insts.len() as u32 {
            if let Op::Call(f, args) = &m.insts[i as usize].op
                && m.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
            {
                assert!(m.group_uniform(args[1], &mut memo, 16));
                uniform += 1;
            }
            if let Op::Call(f, _) = &m.insts[i as usize].op
                && m.funcs[*f as usize].name == "dx.op.loadInput.i32"
            {
                assert!(!m.group_uniform(V::Inst(i), &mut memo, 16));
                lane += 1;
            }
        }
        assert!(uniform >= 1 && lane >= 1);
    }
}
