//! [`LICM`](super::LICM): an instruction in a loop whose operands all come
//! from outside it computes the same value on every pass, and is computed
//! once, before the loop, in the block that enters it (a block of its own
//! where the way in is one side of a branch).
//!
//! What moves is only what computing early cannot change or break:
//! arithmetic, comparisons, selects and element addresses from anywhere in
//! the loop, except a division by a value that may be 0, and the
//! arithmetic calls of [`SPECULATABLE`], and heap handles whose index is
//! bounded by a constant and the same in every lane of the group by how it is
//! made (as [`super::HOIST`] takes them). Everything else that has no effect
//! and does not depend on which lanes run it (a heap handle, a constant
//! buffer read, a constant table read, a division) moves only from the
//! loop's header: every lane that enters the loop runs the header on its
//! first pass, so that one runs it no more and no less often than before
//! for anything it computes with what holds at the entry. Reads of memory,
//! wave and quad operations, derivatives, and calls with an effect never
//! move.

use super::{Bin, Effect, Module, Op, Term, V, for_each_operand, signed, successors};

/// The calls that compute from their operands alone and cannot fail or read
/// out of bounds, by the start of their name past `dx.op.`.
const SPECULATABLE: &[&str] = &[
    "unary.",
    "binary.",
    "tertiary.",
    "quaternary.",
    "unaryBits.",
    "dot2.",
    "dot3.",
    "dot4.",
    "makeDouble.",
    "splitDouble.",
    "legacyF32ToF16",
    "legacyF16ToF32",
    "isSpecialFloat.",
    "threadId.",
    "groupId.",
    "threadIdInGroup.",
    "flattenedThreadIdInGroup.",
];

/// At most this many instructions move out of one loop in one pass over it
/// (what lives across the loop costs registers).
const MAX_PER_LOOP: usize = 64;

/// Whether block `a` dominates block `b` (`idom` of the tree; a block not
/// reached is dominated by none).
pub(super) fn dominates(idom: &[usize], a: usize, mut b: usize) -> bool {
    loop {
        if a == b {
            return true;
        }
        match idom.get(b) {
            Some(&d) if d != b && d != usize::MAX => b = d,
            _ => return false,
        }
    }
}

impl Module {
    /// Whether the call of `short` (its name past `dx.op.`) with `args` is a
    /// derivative: `unary` opcodes 83 to 86, which read the quad's other lanes.
    pub(super) fn is_derivative(&self, short: &str, args: &[V]) -> bool {
        short.starts_with("unary.")
            && args.first().and_then(|&op| self.int_k(op)).is_some_and(|(_, code)| (83..=86).contains(&code))
    }

    /// Whether the call of `short` with `args` computes from its operands
    /// alone and cannot fail ([`SPECULATABLE`], not a derivative).
    pub(super) fn is_speculatable_call(&self, short: &str, args: &[V]) -> bool {
        SPECULATABLE.iter().any(|p| short.starts_with(p)) && !self.is_derivative(short, args)
    }

    /// Whether instruction `i` may be computed before its loop (`in_header`:
    /// it is in the loop's header), its operands aside.
    fn may_hoist(&self, effects: &[Effect], i: u32, in_header: bool, memo: &mut [Option<bool>]) -> bool {
        if self.class(effects, i) != Effect::Pure {
            return false;
        }
        match &self.insts[i as usize].op {
            Op::Bin(Bin::UDiv | Bin::URem, _, d) => in_header || self.int_k(*d).is_some_and(|(_, k)| k != 0),
            Op::Bin(Bin::SDiv, _, d) => {
                in_header || self.int_k(*d).is_some_and(|(bits, k)| k != 0 && signed(bits, k) != -1)
            }
            Op::Bin(..) | Op::Cast(..) | Op::Cmp(..) | Op::Select(..) | Op::Extract(..) | Op::Gep(..) => true,
            // A constant table: the index may be out of range where the read did not run.
            Op::Load(_) => in_header,
            Op::Call(f, args) => {
                let short = self.dx_name(*f);
                if short.starts_with("deriv") || short.starts_with("wave") || short.starts_with("quad") || self.is_derivative(short, args) {
                    return false;
                }
                if in_header || self.is_speculatable_call(short, args) {
                    return true;
                }
                // A heap handle of an index bounded by a constant and the same in every lane of
                // the group by how it is made is the same valid handle wherever it is made, and
                // its annotation is only that handle's.
                match short {
                    "createHandleFromHeap" => args
                        .get(1)
                        .is_some_and(|&x| self.bounded_index(x) && self.group_uniform(x, memo, 16)),
                    "annotateHandle" => true,
                    _ => false,
                }
            }
            Op::Phi(_) | Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => false,
        }
    }

    /// [`super::LICM`]; whether anything moved.
    pub(super) fn licm(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let effects = self.effects();
        let mut changed = false;
        // One loop at a time, innermost first, each with the tree as it is
        // then (a new block before a loop changes it).
        let mut done = vec![false; self.blocks.len()];
        for _ in 0..256 {
            let tree = self.dominator_tree();
            let mut latches: Vec<Vec<usize>> = vec![Vec::new(); self.blocks.len()];
            for &b in &tree.order {
                for &s in successors(self.blocks[b].term).iter() {
                    if dominates(&tree.idom, s, b) {
                        latches[s].push(b);
                    }
                }
            }
            let mut loops: Vec<(usize, Vec<bool>)> = Vec::new();
            for (header, l) in latches.iter().enumerate() {
                if l.is_empty() || header == 0 || done.get(header).copied().unwrap_or(false) {
                    continue;
                }
                let mut in_loop = vec![false; self.blocks.len()];
                in_loop[header] = true;
                let mut work: Vec<usize> = l.iter().copied().filter(|&b| b != header).collect();
                for &b in &work {
                    in_loop[b] = true;
                }
                while let Some(b) = work.pop() {
                    for &p in &tree.preds[b] {
                        if !in_loop[p] {
                            in_loop[p] = true;
                            work.push(p);
                        }
                    }
                }
                loops.push((header, in_loop));
            }
            // Innermost first: the fewest blocks.
            let Some((header, in_loop)) =
                loops.into_iter().min_by_key(|(h, l)| (l.iter().filter(|&&x| x).count(), *h))
            else {
                break;
            };
            done[header] = true;
            changed |= self.hoist_out_of(&tree, &effects, header, &in_loop);
            if done.len() < self.blocks.len() {
                done.resize(self.blocks.len(), false);
            }
        }
        changed
    }

    /// Moves what may move out of the loop of `header` (blocks `in_loop`);
    /// whether anything moved.
    fn hoist_out_of(&mut self, tree: &super::Tree, effects: &[Effect], header: usize, in_loop: &[bool]) -> bool {
        // The one way in from outside.
        let outside: Vec<usize> = tree.preds[header].iter().copied().filter(|&p| !in_loop[p]).collect();
        let [entering] = outside[..] else {
            return false;
        };
        let mut def_block = vec![usize::MAX; self.insts.len()];
        for &b in &tree.order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                def_block[i as usize] = b;
            }
        }
        let mut moves = vec![false; self.insts.len()];
        let mut order = Vec::new();
        let mut memo = vec![None; self.insts.len()];
        for &b in &tree.order {
            if !in_loop[b] {
                continue;
            }
            for &i in &self.blocks[b].body {
                if order.len() >= MAX_PER_LOOP {
                    break;
                }
                if !self.may_hoist(effects, i, b == header, &mut memo) {
                    continue;
                }
                let mut invariant = true;
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(o) = v {
                        let d = def_block[o as usize];
                        if d == usize::MAX || (in_loop[d] && !moves[o as usize]) {
                            invariant = false;
                        }
                    }
                });
                if invariant {
                    moves[i as usize] = true;
                    order.push(i);
                }
            }
        }
        if order.is_empty() {
            return false;
        }
        let target = match self.blocks[entering].term {
            Some(Term::Br(_)) => entering,
            Some(Term::CondBr(c, t, f)) if t != f => {
                // A block of its own on the way in.
                let ph = self.new_block();
                self.blocks[ph].term = Some(Term::Br(header));
                let (t, f) = (if t == header { ph } else { t }, if f == header { ph } else { f });
                self.blocks[entering].term = Some(Term::CondBr(c, t, f));
                for k in 0..self.blocks[header].phis.len() {
                    let p = self.blocks[header].phis[k];
                    if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                        for (_, from) in incoming {
                            if *from == entering {
                                *from = ph;
                            }
                        }
                    }
                }
                ph
            }
            _ => return false,
        };
        for b in 0..self.blocks.len() {
            if b < in_loop.len() && in_loop[b] {
                self.blocks[b].body.retain(|&i| !moves[i as usize]);
            }
        }
        self.blocks[target].body.extend(order);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    struct Loop {
        m: Module,
        pre: usize,
        head: usize,
        body: usize,
        /// The instructions made in the loop, by name.
        made: Vec<(&'static str, V)>,
    }

    /// `pre` (a branch into the loop or past it when `branch_in`), `head`
    /// (a counter), `body` (back to `head`), `exit`.
    fn a_loop(branch_in: bool) -> Loop {
        let mut m = Module::default();
        let i32t = m.int(32);
        let void = m.void();
        let h = m.named_struct("dx.types.Handle", vec![]);
        let i1 = m.int(1);
        let in_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let st_ty = m.func_ty(void, vec![i32t, i32t]);
        let heap_ty = m.func_ty(h, vec![i32t, i32t, i1, i1]);
        let un_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let main_ty = m.func_ty(void, vec![]);
        for t in [in_ty, st_ty, heap_ty, un_ty, main_ty] {
            m.ptr(t);
        }
        let input = m.function("dx.op.loadInput.i32", in_ty, Some(Attr::ReadNone), false);
        let store = m.function("dx.op.bufferStore.i32", st_ty, Some(Attr::NoUnwind), false);
        let heap = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
        let unary = m.function("dx.op.unaryBits.i32", un_ty, Some(Attr::ReadNone), false);
        let wave = m.function("dx.op.waveReadLaneFirst.i32", un_ty, Some(Attr::NoUnwind), false);
        let cb = m.function("dx.op.cbufferLoadLegacy.i32", in_ty, Some(Attr::ReadOnly), false);
        let bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        m.ptr(bin_ty);
        let binary = m.function("dx.op.binary.i32", bin_ty, Some(Attr::ReadNone), false);
        m.function("main", main_ty, None, true);
        let pre = m.new_block();
        let (head, body, exit) = (m.new_block(), m.new_block(), m.new_block());
        let (zero, one, ten) = (m.i32(0), m.i32(1), m.i32(10));
        let no = m.bool(false);
        let a = m.call(pre, input, vec![zero, zero]);
        let d = m.call(pre, input, vec![one, one]);
        let row = m.call(pre, cb, vec![zero, zero]);
        if branch_in {
            let go = m.cmp(pre, pred::NE, a, zero);
            m.terminate(pre, Term::CondBr(go, head, exit));
        } else {
            m.terminate(pre, Term::Br(head));
        }
        let iv = m.phi(head, i32t);
        let head_div = m.bin(head, Bin::UDiv, a, d);
        let head_handle = m.call(head, heap, vec![zero, a, no, no]);
        let next = m.bin(head, Bin::Add, iv, one);
        let more = m.cmp(head, pred::IULT, next, ten);
        m.terminate(head, Term::CondBr(more, body, exit));
        m.set_phi(iv, vec![(zero, pre), (next, body)]);
        let sum = m.bin(body, Bin::Add, a, d);
        let bits = m.call(body, unary, vec![one, sum]);
        let body_div = m.bin(body, Bin::UDiv, a, d);
        let body_handle = m.call(body, heap, vec![zero, d, no, no]);
        let (op40, cap) = (m.i32(40), m.i32(1000));
        let bounded = m.call(body, binary, vec![op40, row, cap]);
        let uniform_handle = m.call(body, heap, vec![zero, bounded, no, no]);
        let first = m.call(body, wave, vec![one, a]);
        let uses_iv = m.bin(body, Bin::Add, iv, a);
        let all = [head_div, bits, body_div, first, uses_iv];
        let mut acc = zero;
        for v in all {
            acc = m.bin(body, Bin::Xor, acc, v);
        }
        m.call(body, store, vec![acc, zero]);
        m.terminate(body, Term::Br(head));
        let _ = (head_handle, body_handle);
        m.call(exit, store, vec![zero, zero]);
        m.terminate(exit, Term::Ret);
        let made = vec![
            ("head_div", head_div),
            ("head_handle", head_handle),
            ("sum", sum),
            ("bits", bits),
            ("body_div", body_div),
            ("body_handle", body_handle),
            ("uniform_handle", uniform_handle),
            ("first", first),
            ("uses_iv", uses_iv),
        ];
        Loop { m, pre, head, body, made }
    }

    fn block_of(m: &Module, v: V) -> Option<usize> {
        let V::Inst(i) = v else { return None };
        (0..m.blocks.len()).find(|&b| m.blocks[b].body.contains(&i))
    }

    #[test]
    fn what_cannot_change_moves_before_the_loop_and_the_rest_stays() {
        for branch_in in [false, true] {
            let mut l = a_loop(branch_in);
            assert!(l.m.licm());
            l.m.write();
            let before = if branch_in {
                // A block of its own on the way in, ending in the header.
                let ph = l.m.blocks.len() - 1;
                assert!(matches!(l.m.blocks[ph].term, Some(Term::Br(h)) if h == l.head));
                assert!(matches!(l.m.blocks[l.pre].term, Some(Term::CondBr(_, t, _)) if t == ph));
                ph
            } else {
                l.pre
            };
            let at = |name: &str| block_of(&l.m, l.made.iter().find(|(n, _)| *n == name).unwrap().1);
            // From the header: a division by a value that may be 0, a heap handle.
            assert_eq!(at("head_div"), Some(before));
            assert_eq!(at("head_handle"), Some(before));
            // From the body: arithmetic and an arithmetic call.
            assert_eq!(at("sum"), Some(before));
            assert_eq!(at("bits"), Some(before));
            // Not from the body: a division by a value that may be 0, a heap
            // handle, a wave operation, a value of the counter.
            assert_eq!(at("body_div"), Some(l.body));
            assert_eq!(at("body_handle"), Some(l.body));
            // From the body: a heap handle of a bounded group-uniform index.
            assert_eq!(at("uniform_handle"), Some(before));
            assert_eq!(at("first"), Some(l.body));
            assert_eq!(at("uses_iv"), Some(l.body));
        }
    }

    #[test]
    fn with_the_pass_off_nothing_moves() {
        let mut l = a_loop(true);
        l.m.optimise(ALL);
        let before = l.m.write();
        l.m.optimise_extra(ALL, 0);
        assert_eq!(l.m.write(), before);
        l.m.optimise_extra(ALL, LICM);
        assert_ne!(l.m.write(), before);
    }
}
