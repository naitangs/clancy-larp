//! [`BOUNDED_LOOPS`](super::BOUNDED_LOOPS): the iteration limit's test of a
//! loop whose own counter already ends it before the limit is left out.
//!
//! The lowering counts the passes of every loop (a header join `c`, 0 on the
//! way in, `c + 1` on every way back) and goes back only while `c + 1 <u L`
//! (`and(title's condition, c + 1 <u L)`, or `or(title's exit, c + 1 >=u L)`
//! where the way back is the false side). Where the title's own condition on
//! every way back is `i + s <u N` for a header join `i` that is the constant
//! `i0` on every way in and that very `i + s` on every way back (`s`, `N`
//! constants, `s > 0`), the k-th way back has `i0 + k·s <u N` (no wrap: every
//! value on the way is below `N`), so k is at most `(N - 1 - i0) / s`; where
//! that is below `L`, the limit's test holds wherever the title's does and is
//! dropped from the `and` (from the `or`: it is false wherever the title's exit
//! is). Only where every way back of the loop tests the same title counter.
//! (Where the title's own test is the one implied, by the limit's or by
//! another counter's, it is that one that goes: either way the loop runs as
//! before.)
//! The counter is then read by nothing and goes with the clean-up.

use super::licm::dominates;
use super::{Bin, Module, Op, Term, V, pred};

/// A loop's condition on one way back: the block deciding it, and whether the
/// way back is its condition's true side.
struct WayBack {
    decider: usize,
    true_side: bool,
}

impl Module {
    /// The instruction `v` is, if it is one.
    fn inst_op(&self, v: V) -> Option<&Op> {
        match v {
            V::Inst(i) => Some(&self.insts[i as usize].op),
            _ => None,
        }
    }

    /// Whether `v` is `p + k` for the constant `k`; `k` if so.
    fn plus_const(&self, v: V, p: V) -> Option<u64> {
        match self.inst_op(v)? {
            Op::Bin(Bin::Add, a, b) if *a == p => self.int_k(*b).map(|(_, k)| k),
            Op::Bin(Bin::Add, a, b) if *b == p => self.int_k(*a).map(|(_, k)| k),
            _ => None,
        }
    }

    /// [`super::BOUNDED_LOOPS`]; whether a limit's test was dropped.
    pub(super) fn drop_bounded_loop_limits(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let (yes, no) = (self.bool(true), self.bool(false));
        let mut edits: Vec<(u32, V, V)> = Vec::new();
        for &h in &tree.order {
            let latches: Vec<usize> = tree.preds[h].iter().copied().filter(|&p| dominates(&tree.idom, h, p)).collect();
            if latches.is_empty() {
                continue;
            }
            // The deciding branch of every way back.
            let mut ways = Vec::new();
            for &l in &latches {
                let way = match self.blocks[l].term {
                    Some(Term::CondBr(_, t, f)) if t != f && (t == h || f == h) => WayBack { decider: l, true_side: t == h },
                    // A latch of its own behind a branch (one way in).
                    Some(Term::Br(_)) => match tree.preds[l][..] {
                        [p] => match self.blocks[p].term {
                            Some(Term::CondBr(_, t, f)) if t != f && (t == l || f == l) => {
                                WayBack { decider: p, true_side: t == l }
                            }
                            _ => break,
                        },
                        _ => break,
                    },
                    _ => break,
                };
                ways.push(way);
            }
            if ways.len() != latches.len() {
                continue;
            }
            let incoming_from = |p: u32, from: usize| -> Option<V> {
                let Op::Phi(inc) = &self.insts[p as usize].op else { return None };
                let mut found = None;
                for &(v, b) in inc {
                    if b == from {
                        if found.is_some_and(|f| f != v) {
                            return None;
                        }
                        found = Some(v);
                    }
                }
                found
            };
            let entries: Vec<usize> = tree.preds[h].iter().copied().filter(|p| !latches.contains(p)).collect();
            // A header join that is a constant on every way in and `itself + k` on every way back.
            let counter = |p: u32| -> Option<(u64, u64, V)> {
                let mut start = None;
                for &e in &entries {
                    let (_, k) = self.int_k(incoming_from(p, e)?)?;
                    if start.is_some_and(|s| s != k) {
                        return None;
                    }
                    start = Some(k);
                }
                let mut step_value = None;
                for &l in &latches {
                    let v = incoming_from(p, l)?;
                    if step_value.is_some_and(|s| s != v) {
                        return None;
                    }
                    step_value = Some(v);
                }
                let next = step_value?;
                let step = self.plus_const(next, V::Inst(p))?;
                Some((start?, step, next))
            };
            // (edit, the title's counter) per way back.
            let mut found: Vec<((u32, V, V), u32)> = Vec::new();
            for way in &ways {
                let Some(Term::CondBr(c, _, _)) = self.blocks[way.decider].term else { continue };
                let Some(&Op::Bin(op, x, y)) = self.inst_op(c) else { continue };
                // Stay: `and(title, limit <u)`; exit side: `or(title's exit, limit >=u)`.
                let (want_op, limit_pred, title_pred) =
                    if way.true_side { (Bin::And, pred::IULT, pred::IULT) } else { (Bin::Or, pred::IUGE, pred::IUGE) };
                if op != want_op {
                    continue;
                }
                for (limit_test, title) in [(y, x), (x, y)] {
                    // The limit's test: `c + 1` against a constant, `c` the lowering's counter.
                    let Some(&Op::Cmp(lp, next_c, lim)) = self.inst_op(limit_test) else { continue };
                    let Some((_, lim)) = self.int_k(lim) else { continue };
                    if lp != limit_pred {
                        continue;
                    }
                    let Some(&Op::Bin(Bin::Add, cphi, one)) = self.inst_op(next_c) else { continue };
                    let V::Inst(cp) = cphi else { continue };
                    if self.int_k(one) != Some((32, 1)) || !self.blocks[h].phis.contains(&cp) {
                        continue;
                    }
                    if counter(cp).is_none_or(|(start, step, next)| start != 0 || step != 1 || next != next_c) {
                        continue;
                    }
                    // The title's test: `i + s` against a constant, `i` a counter of its own.
                    let Some(&Op::Cmp(tp, next_i, n)) = self.inst_op(title) else { continue };
                    let Some((_, n)) = self.int_k(n) else { continue };
                    if tp != title_pred {
                        continue;
                    }
                    let Some(ip) = self.blocks[h].phis.iter().copied().find(|&p| {
                        p != cp && counter(p).is_some_and(|(_, step, next)| step > 0 && next == next_i)
                    }) else {
                        continue;
                    };
                    let Some((i0, step, _)) = counter(ip) else { continue };
                    if self.int_bits(self.insts[ip as usize].ty) != Some(32) {
                        continue;
                    }
                    let most = if n > i0 { (n - 1 - i0) / step } else { 0 };
                    if most < lim {
                        let V::Inst(ci) = c else { continue };
                        let keep = if way.true_side { yes } else { no };
                        found.push(((ci, limit_test, keep), ip));
                        break;
                    }
                }
            }
            // Only where every way back tests the same title counter: a way back
            // that does not could take it round past 2^32 and below `N` again.
            if found.len() == ways.len() && found.iter().all(|&(_, ip)| ip == found[0].1) {
                edits.extend(found.into_iter().map(|(e, _)| e));
            }
        }
        let changed = !edits.is_empty();
        for (i, from, to) in edits {
            if let Op::Bin(_, a, b) = &mut self.insts[i as usize].op {
                if *a == from {
                    *a = to;
                } else if *b == from {
                    *b = to;
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// A loop as the lowering makes it: the title's counter `i` from `i0` by
    /// `step` while `i + step <u n` (`n` None: a value read from memory), and
    /// the limit's counter against `limit`; `exit_side`: the way back is the
    /// branch's false side. Returns the constants the loop's compares are
    /// against, in order (`u32::MAX` for one against a value).
    fn compares_left(i0: u32, step: u32, n: Option<u32>, limit: u32, exit_side: bool, extra: u32) -> Vec<u32> {
        let mut m = Module::default();
        let i32t = m.int(32);
        let void = m.void();
        let st_ty = m.func_ty(void, vec![i32t, i32t]);
        let ld_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let main_ty = m.func_ty(void, vec![]);
        for t in [st_ty, ld_ty, main_ty] {
            m.ptr(t);
        }
        let store = m.function("dx.op.bufferStore.i32", st_ty, Some(Attr::NoUnwind), false);
        let load = m.function("dx.op.bufferLoad.i32", ld_ty, Some(Attr::ReadOnly), false);
        m.function("main", main_ty, None, true);
        let entry = m.new_block();
        let (head, exit) = (m.new_block(), m.new_block());
        let (zero, one) = (m.i32(0), m.i32(1));
        let (k0, ks, kl) = (m.i32(i0), m.i32(step), m.i32(limit));
        let kn = match n {
            Some(n) => m.i32(n),
            None => m.call(entry, load, vec![zero, zero]),
        };
        m.terminate(entry, Term::Br(head));
        let i = m.phi(head, i32t);
        let c = m.phi(head, i32t);
        m.call(head, store, vec![i, zero]);
        let next_i = m.bin(head, Bin::Add, i, ks);
        let next_c = m.bin(head, Bin::Add, c, one);
        if exit_side {
            let out = m.cmp(head, pred::IUGE, next_i, kn);
            let stop = m.cmp(head, pred::IUGE, next_c, kl);
            let either = m.bin(head, Bin::Or, out, stop);
            m.terminate(head, Term::CondBr(either, exit, head));
        } else {
            let stay = m.cmp(head, pred::IULT, next_i, kn);
            let ok = m.cmp(head, pred::IULT, next_c, kl);
            let both = m.bin(head, Bin::And, stay, ok);
            m.terminate(head, Term::CondBr(both, head, exit));
        }
        m.set_phi(i, vec![(k0, entry), (next_i, head)]);
        m.set_phi(c, vec![(zero, entry), (next_c, head)]);
        m.terminate(exit, Term::Ret);
        m.optimise(ALL);
        m.optimise_extra(ALL, extra);
        m.write();
        m.blocks[head]
            .body
            .iter()
            .filter_map(|&x| match m.insts[x as usize].op {
                Op::Cmp(_, _, k) => Some(m.int_k(k).map_or(u32::MAX, |(_, k)| k as u32)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_test_another_one_implies_is_left_out() {
        for exit_side in [false, true] {
            let left = |i0, step, n, limit, extra| compares_left(i0, step, n, limit, exit_side, extra);
            assert_eq!(left(0, 1, Some(16), 128, 0), [16, 128], "off: as before");
            // The title's counter ends the loop first: the limit is not tested.
            assert_eq!(left(0, 1, Some(16), 128, BOUNDED_LOOPS), [16]);
            // 128 passes back at most: not below 128; the limit's test implies the title's.
            assert_eq!(left(0, 1, Some(129), 128, BOUNDED_LOOPS), [128]);
            // By 4 from 8 below 1000: 247 passes back at most.
            assert_eq!(left(8, 4, Some(1000), 248, BOUNDED_LOOPS), [1000]);
            assert_eq!(left(8, 4, Some(1000), 247, BOUNDED_LOOPS), [1000, 247]);
            // A count read from memory bounds nothing.
            assert_eq!(left(0, 1, None, 128, BOUNDED_LOOPS), [u32::MAX, 128]);
        }
    }
}
