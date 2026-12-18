//! [`RANGES`](super::RANGES): the unsigned range of integer values, over the
//! dominator tree, from what makes them (thread and lane indices bounded by the
//! group's and the wave's size, constants, sums, products, masks, shifts,
//! clamps) and from the branches taken above them (`x < k` on the side where it
//! holds). A comparison the ranges decide is that constant, and an unsigned
//! minimum or maximum the ranges decide is that operand: the bounds checks and
//! clamps the lowering puts around a shared-memory index the group's size
//! already bounds. A join's range is that of its values where every one has
//! one; a loop's joins have none.

use super::{Bin, Cast, Module, Op, OptContext, Term, V, map_operands, mask, pred, resolve};
use crate::emit::bitcode::FxHashMap;

const DXOP_COUNTBITS: u64 = 31;
const DXOP_UMAX: u64 = 39;
const DXOP_UMIN: u64 = 40;
const DXOP_THREAD_ID_IN_GROUP: u64 = 95;
const DXOP_FLATTENED_TID: u64 = 96;
const DXOP_WAVE_LANE_INDEX: u64 = 111;

/// The values an integer of `bits` bits can take: `lo..=hi`, and the bits
/// known to be 0 and 1 in all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct URange {
    bits: u32,
    lo: u64,
    hi: u64,
    known_zeros: u64,
    known_ones: u64,
}

impl URange {
    fn full(bits: u32) -> Self {
        Self { bits, lo: 0, hi: mask(bits), known_zeros: 0, known_ones: 0 }
    }

    fn constant(bits: u32, k: u64) -> Self {
        let m = mask(bits);
        let k = k & m;
        Self { bits, lo: k, hi: k, known_zeros: m & !k, known_ones: k }
    }

    fn interval(bits: u32, lo: u64, hi: u64) -> Self {
        let m = mask(bits);
        let lo = lo.min(m);
        let hi = hi.min(m).max(lo);
        Self {
            bits,
            lo,
            hi,
            known_zeros: known_zeros_from_hi(bits, hi),
            known_ones: if lo == hi { lo } else { 0 },
        }
    }

    fn union(self, other: Self) -> Self {
        let lo = self.lo.min(other.lo);
        let hi = self.hi.max(other.hi);
        Self {
            bits: self.bits,
            lo,
            hi,
            known_zeros: (self.known_zeros & other.known_zeros) | known_zeros_from_hi(self.bits, hi),
            known_ones: self.known_ones & other.known_ones,
        }
    }

    fn intersect(self, other: Self) -> Option<Self> {
        let lo = self.lo.max(other.lo);
        let hi = self.hi.min(other.hi);
        if lo > hi {
            return None;
        }
        let m = mask(self.bits);
        Some(Self {
            bits: self.bits,
            lo,
            hi,
            known_zeros: (self.known_zeros | other.known_zeros | known_zeros_from_hi(self.bits, hi)) & m,
            known_ones: (self.known_ones | other.known_ones) & m,
        })
    }
}

/// The bits above the highest set bit of `hi`, which no value up to `hi` has.
fn known_zeros_from_hi(bits: u32, hi: u64) -> u64 {
    let m = mask(bits);
    if hi == 0 {
        return m;
    }
    m & !(u64::MAX >> hi.leading_zeros())
}

/// The unsigned comparison that holds exactly when `p` does not.
fn invert_ucmp(p: u8) -> u8 {
    match p {
        pred::EQ => pred::NE,
        pred::NE => pred::EQ,
        pred::IUGT => pred::IULE,
        pred::IULE => pred::IUGT,
        pred::IUGE => pred::IULT,
        pred::IULT => pred::IUGE,
        _ => p,
    }
}

/// `p` with its operands swapped.
fn swap_ucmp(p: u8) -> u8 {
    match p {
        pred::IUGT => pred::IULT,
        pred::IULT => pred::IUGT,
        pred::IUGE => pred::IULE,
        pred::IULE => pred::IUGE,
        _ => p,
    }
}

/// What unsigned comparison `p` of values in `a` and `b` gives, where the
/// ranges decide it.
fn eval_ucmp(p: u8, a: URange, b: URange) -> Option<bool> {
    let decide = |yes: bool, no: bool| match (yes, no) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    };
    match p {
        pred::IULT => decide(a.hi < b.lo, a.lo >= b.hi),
        pred::IULE => decide(a.hi <= b.lo, a.lo > b.hi),
        pred::IUGT => decide(a.lo > b.hi, a.hi <= b.lo),
        pred::IUGE => decide(a.lo >= b.hi, a.hi < b.lo),
        pred::EQ => decide(a.lo == a.hi && b.lo == b.hi && a.lo == b.lo, a.hi < b.lo || b.hi < a.lo),
        pred::NE => eval_ucmp(pred::EQ, a, b).map(|e| !e),
        _ => None,
    }
}

impl Module {
    /// Takes out the instructions replaced in `repl` and marked in `removed`,
    /// and has everything that read a replaced one read its replacement.
    pub(super) fn apply_rewrites(&mut self, repl: &[Option<V>], removed: &[bool]) {
        for blk in &mut self.blocks {
            blk.phis.retain(|&p| repl[p as usize].is_none() && !removed[p as usize]);
            blk.body.retain(|&i| repl[i as usize].is_none() && !removed[i as usize]);
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(repl, c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[i as usize].op, |v| resolve(repl, v));
            }
        }
    }

    fn range_of(&self, v: V, ranges: &FxHashMap<V, URange>) -> Option<URange> {
        if let Some((bits, k)) = self.int_k(v) {
            return Some(URange::constant(bits, k));
        }
        ranges.get(&v).copied()
    }

    /// Narrows the ranges with condition `cond` holding (or not, `holds`).
    fn refine_from_cond(
        &self,
        cond: V,
        holds: bool,
        ranges: &mut FxHashMap<V, URange>,
        undo: &mut Vec<(V, Option<URange>)>,
        depth: u32,
    ) {
        if depth == 0 {
            return;
        }
        let V::Inst(i) = cond else { return };
        match self.insts[i as usize].op {
            Op::Bin(Bin::And, a, b) if holds => {
                self.refine_from_cond(a, true, ranges, undo, depth - 1);
                self.refine_from_cond(b, true, ranges, undo, depth - 1);
            }
            Op::Bin(Bin::Or, a, b) if !holds => {
                self.refine_from_cond(a, false, ranges, undo, depth - 1);
                self.refine_from_cond(b, false, ranges, undo, depth - 1);
            }
            Op::Cmp(p, a, b) if (pred::EQ..=pred::IULE).contains(&p) => {
                let p = if holds { p } else { invert_ucmp(p) };
                let (var, bits, k, p) = match (self.int_k(a), self.int_k(b)) {
                    (None, Some((bits, k))) => (a, bits, k, p),
                    (Some((bits, k)), None) => (b, bits, k, swap_ucmp(p)),
                    _ => return,
                };
                let cur = self.range_of(var, ranges).unwrap_or_else(|| URange::full(bits));
                let refined = match p {
                    pred::IULT if k > 0 => cur.intersect(URange::interval(bits, 0, k - 1)),
                    pred::IULE => cur.intersect(URange::interval(bits, 0, k)),
                    pred::IUGE => cur.intersect(URange::interval(bits, k, mask(bits))),
                    pred::IUGT if k < mask(bits) => cur.intersect(URange::interval(bits, k + 1, mask(bits))),
                    pred::EQ => cur.intersect(URange::constant(bits, k)),
                    _ => None,
                };
                if let Some(r) = refined
                    && r != cur
                {
                    let prev = ranges.insert(var, r);
                    undo.push((var, prev));
                }
            }
            _ => {}
        }
    }

    /// The range of instruction `i`'s result, of `bits` bits.
    fn inst_range(
        &self,
        i: u32,
        bits: u32,
        repl: &[Option<V>],
        ranges: &FxHashMap<V, URange>,
        ctx: &OptContext,
    ) -> URange {
        let full = URange::full(bits);
        let get = |v: V| -> URange {
            let v = resolve(repl, v);
            self.range_of(v, ranges)
                .unwrap_or_else(|| URange::full(self.int_bits(self.type_of(v)).unwrap_or(bits)))
        };
        let m = mask(bits);
        match &self.insts[i as usize].op {
            Op::Bin(op, a, b) => {
                let (ra, rb) = (get(*a), get(*b));
                match op {
                    Bin::Add if u128::from(ra.hi) + u128::from(rb.hi) <= u128::from(m) => {
                        URange::interval(bits, ra.lo + rb.lo, ra.hi + rb.hi)
                    }
                    Bin::Sub if ra.lo >= rb.hi => URange::interval(bits, ra.lo - rb.hi, ra.hi - rb.lo),
                    Bin::Mul if u128::from(ra.hi) * u128::from(rb.hi) <= u128::from(m) => {
                        URange::interval(bits, ra.lo * rb.lo, ra.hi * rb.hi)
                    }
                    Bin::And => {
                        let kz = (ra.known_zeros | rb.known_zeros) & m;
                        let ko = ra.known_ones & rb.known_ones & m;
                        let hi = ra.hi.min(rb.hi).min(m & !kz);
                        URange {
                            bits,
                            lo: ko.min(hi),
                            hi,
                            known_zeros: kz | known_zeros_from_hi(bits, hi),
                            known_ones: ko,
                        }
                    }
                    Bin::Or => {
                        let kz = ra.known_zeros & rb.known_zeros & m;
                        let ko = (ra.known_ones | rb.known_ones) & m;
                        if (m & !ra.known_zeros) & (m & !rb.known_zeros) == 0 {
                            // No bit both can have: the sum.
                            URange { bits, lo: ra.lo + rb.lo, hi: (ra.hi + rb.hi).min(m), known_zeros: kz, known_ones: ko }
                        } else {
                            let hi = m & !kz;
                            URange { bits, lo: ra.lo.max(rb.lo).max(ko).min(hi), hi, known_zeros: kz, known_ones: ko }
                        }
                    }
                    Bin::Shl if rb.lo == rb.hi && rb.lo < u64::from(bits) => {
                        let s = rb.lo as u32;
                        let low_zeros = (1u64 << s) - 1;
                        if (u128::from(ra.hi) << s) <= u128::from(m) {
                            let hi = ra.hi << s;
                            URange {
                                bits,
                                lo: ra.lo << s,
                                hi,
                                known_zeros: ((ra.known_zeros << s) | low_zeros | known_zeros_from_hi(bits, hi)) & m,
                                known_ones: (ra.known_ones << s) & m,
                            }
                        } else {
                            URange {
                                bits,
                                lo: 0,
                                hi: m & !low_zeros,
                                known_zeros: ((ra.known_zeros << s) | low_zeros) & m,
                                known_ones: (ra.known_ones << s) & m,
                            }
                        }
                    }
                    Bin::LShr if rb.lo == rb.hi && rb.lo < u64::from(bits) => {
                        let s = rb.lo as u32;
                        let hi = ra.hi >> s;
                        URange {
                            bits,
                            lo: ra.lo >> s,
                            hi,
                            known_zeros: ((ra.known_zeros >> s) | (m & !(m >> s)) | known_zeros_from_hi(bits, hi)) & m,
                            known_ones: (ra.known_ones >> s) & m,
                        }
                    }
                    Bin::LShr => URange::interval(bits, 0, ra.hi),
                    Bin::UDiv if rb.lo >= 1 => URange::interval(bits, ra.lo / rb.hi, ra.hi / rb.lo),
                    Bin::URem if rb.lo >= 1 => URange::interval(bits, 0, ra.hi.min(rb.hi - 1)),
                    _ => full,
                }
            }
            Op::Cast(Cast::ZExt, x) => {
                let rx = get(*x);
                URange::interval(bits, rx.lo, rx.hi)
            }
            Op::Cast(Cast::Trunc, x) => {
                let rx = get(*x);
                if rx.hi <= m { URange::interval(bits, rx.lo, rx.hi) } else { full }
            }
            Op::Select(c, t, f) => {
                let (mut rt, mut rf) = (get(*t), get(*f));
                // A clamp: `select (x <u k), x, other` (or the other way round).
                let (c, t, f) = (resolve(repl, *c), resolve(repl, *t), resolve(repl, *f));
                if let V::Inst(ci) = c
                    && let Op::Cmp(p, x, k) = self.insts[ci as usize].op
                    && (pred::IUGT..=pred::IULE).contains(&p)
                    && let Some((_, k)) = self.int_k(k)
                {
                    let cap = |r: &mut URange, max: u64| {
                        r.hi = r.hi.min(max);
                        r.lo = r.lo.min(r.hi);
                    };
                    if x == t {
                        match p {
                            pred::IULT if k > 0 => cap(&mut rt, k - 1),
                            pred::IULE => cap(&mut rt, k),
                            _ => {}
                        }
                    }
                    if x == f {
                        match p {
                            pred::IUGE if k > 0 => cap(&mut rf, k - 1),
                            pred::IUGT => cap(&mut rf, k),
                            _ => {}
                        }
                    }
                    // `cap` moved bounds only: the bits known follow from them again.
                    rt = URange::interval(bits, rt.lo, rt.hi);
                    rf = URange::interval(bits, rf.lo, rf.hi);
                }
                rt.union(rf)
            }
            Op::Call(f, args) => {
                let name = self.dx_name(*f);
                let opcode = args.first().and_then(|&v| self.int_k(v)).map(|(_, k)| k);
                let upto = |n: u64| if n >= 1 { URange::interval(bits, 0, (n - 1).min(m)) } else { full };
                match (name, opcode) {
                    ("flattenedThreadIdInGroup.i32", Some(DXOP_FLATTENED_TID)) => match ctx.threads {
                        Some(t) => upto(t.iter().map(|&d| u64::from(d)).product()),
                        None => full,
                    },
                    ("threadIdInGroup.i32", Some(DXOP_THREAD_ID_IN_GROUP)) => {
                        match (ctx.threads, args.get(1).and_then(|&v| self.int_k(v))) {
                            (Some(t), Some((_, c))) if c < 3 => upto(u64::from(t[c as usize])),
                            _ => full,
                        }
                    }
                    ("waveGetLaneIndex", Some(DXOP_WAVE_LANE_INDEX)) => upto(u64::from(ctx.max_wave())),
                    ("binary.i32", Some(DXOP_UMIN)) if args.len() == 3 => {
                        let (ra, rb) = (get(args[1]), get(args[2]));
                        URange::interval(bits, ra.lo.min(rb.lo), ra.hi.min(rb.hi))
                    }
                    ("binary.i32", Some(DXOP_UMAX)) if args.len() == 3 => {
                        let (ra, rb) = (get(args[1]), get(args[2]));
                        URange::interval(bits, ra.lo.max(rb.lo), ra.hi.max(rb.hi))
                    }
                    ("unaryBits.i32", Some(DXOP_COUNTBITS)) if args.len() == 2 => URange::interval(bits, 0, 32),
                    _ => full,
                }
            }
            _ => full,
        }
    }

    /// [`super::RANGES`]; whether anything changed.
    pub(super) fn fold_by_ranges(&mut self, ctx: &OptContext) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;
        let mut ranges: FxHashMap<V, URange> = FxHashMap::default();
        let (yes, no) = (self.bool(true), self.bool(false));
        enum Step {
            Enter(usize),
            Leave(Vec<(V, Option<URange>)>),
        }
        let mut steps = vec![Step::Enter(0)];
        while let Some(step) = steps.pop() {
            let b = match step {
                Step::Enter(b) => b,
                Step::Leave(undo) => {
                    for (v, old) in undo.into_iter().rev() {
                        match old {
                            Some(r) => ranges.insert(v, r),
                            None => ranges.remove(&v),
                        };
                    }
                    continue;
                }
            };
            let mut undo: Vec<(V, Option<URange>)> = Vec::new();
            // Reached from one block alone, by one side of its branch.
            if let [p] = tree.preds[b][..]
                && let Some(Term::CondBr(c, t, f)) = self.blocks[p].term
                && t != f
            {
                self.refine_from_cond(resolve(&repl, c), b == t, &mut ranges, &mut undo, 4);
            }
            for k in 0..self.blocks[b].phis.len() {
                let p = self.blocks[b].phis[k];
                let Some(bits) = self.int_bits(self.insts[p as usize].ty) else {
                    continue;
                };
                let Op::Phi(incoming) = &self.insts[p as usize].op else {
                    continue;
                };
                let mut acc: Option<URange> = None;
                for &(v, _) in incoming {
                    match self.range_of(resolve(&repl, v), &ranges) {
                        Some(r) => acc = Some(acc.map_or(r, |a| a.union(r))),
                        None => {
                            acc = None;
                            break;
                        }
                    }
                }
                let r = acc.unwrap_or_else(|| URange::full(bits));
                undo.push((V::Inst(p), ranges.insert(V::Inst(p), r)));
            }
            for k in 0..self.blocks[b].body.len() {
                let i = self.blocks[b].body[k];
                match self.insts[i as usize].op.clone() {
                    Op::Cmp(p, x, y) if (pred::EQ..=pred::IULE).contains(&p) => {
                        let (x, y) = (resolve(&repl, x), resolve(&repl, y));
                        if let (Some(rx), Some(ry)) = (self.range_of(x, &ranges), self.range_of(y, &ranges))
                            && let Some(holds) = eval_ucmp(p, rx, ry)
                        {
                            repl[i as usize] = Some(if holds { yes } else { no });
                            changed = true;
                            continue;
                        }
                    }
                    Op::Call(f, args) if self.dx_name(f) == "binary.i32" && args.len() == 3 => {
                        let opcode = self.int_k(args[0]).map(|(_, k)| k);
                        let (x, y) = (resolve(&repl, args[1]), resolve(&repl, args[2]));
                        if let (Some(rx), Some(ry)) = (self.range_of(x, &ranges), self.range_of(y, &ranges)) {
                            let pick = match opcode {
                                Some(DXOP_UMIN) if rx.hi <= ry.lo => Some(x),
                                Some(DXOP_UMIN) if ry.hi <= rx.lo => Some(y),
                                Some(DXOP_UMAX) if rx.lo >= ry.hi => Some(x),
                                Some(DXOP_UMAX) if ry.lo >= rx.hi => Some(y),
                                _ => None,
                            };
                            if let Some(v) = pick {
                                repl[i as usize] = Some(v);
                                changed = true;
                                continue;
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(bits) = self.int_bits(self.insts[i as usize].ty) {
                    let r = self.inst_range(i, bits, &repl, &ranges, ctx);
                    undo.push((V::Inst(i), ranges.insert(V::Inst(i), r)));
                }
            }
            steps.push(Step::Leave(undo));
            for &c in tree.children[b].iter().rev() {
                steps.push(Step::Enter(c));
            }
        }
        if changed {
            self.apply_rewrites(&repl, &vec![false; self.insts.len()]);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    fn kit() -> (Module, usize, V, V) {
        let mut m = Module::default();
        let i32t = m.int(32);
        let void = m.void();
        let tid_ty = m.func_ty(i32t, vec![i32t]);
        let load_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let main_ty = m.func_ty(void, vec![]);
        for t in [tid_ty, load_ty, main_ty] {
            m.ptr(t);
        }
        let flat = m.function("dx.op.flattenedThreadIdInGroup.i32", tid_ty, Some(Attr::ReadNone), false);
        let load = m.function("dx.op.bufferLoad.i32", load_ty, Some(Attr::ReadOnly), false);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        (m, b, flat, load)
    }

    fn count(m: &Module, b: usize, f: impl Fn(&Op) -> bool) -> usize {
        m.blocks[b].body.iter().filter(|&&i| f(&m.insts[i as usize].op)).count()
    }

    /// A clamp of a shared-memory index the group's size bounds goes; a clamp
    /// of an index read from memory stays.
    fn clamps_left(extra: u32, threads: [u32; 3]) -> (usize, usize) {
        let (mut m, b, flat, load) = kit();
        let i32t = m.int(32);
        let arr = m.array(64, i32t);
        let lds = m.global("lds", arr, 3);
        let (op96, two, zero) = (m.i32(96), m.i32(2), m.i32(0));
        let tid = m.call(b, flat, vec![op96]);
        let bytes = m.bin(b, Bin::Shl, tid, two);
        let idx = m.bin(b, Bin::LShr, bytes, two);
        let (limit, last) = (m.i32(64), m.i32(63));
        let inside = m.cmp(b, pred::IULT, idx, limit);
        let clamped = m.select(b, inside, idx, last);
        let p = m.element(b, lds, clamped);
        let loaded = m.load(b, p);
        let read = m.select(b, inside, loaded, zero);
        let any = m.call(b, load, vec![zero, zero]);
        let any_in = m.cmp(b, pred::IULT, any, limit);
        let any_clamped = m.select(b, any_in, any, last);
        let p2 = m.element(b, lds, any_clamped);
        m.store(b, p2, read);
        m.terminate(b, Term::Ret);
        let ctx = OptContext { threads: Some(threads), wave_size: None };
        m.optimise(ALL);
        m.optimise_extra_with(ALL, extra, &ctx);
        m.write();
        (count(&m, b, |op| matches!(op, Op::Cmp(..))), count(&m, b, |op| matches!(op, Op::Select(..))))
    }

    #[test]
    fn a_check_the_group_size_decides_goes_and_one_it_does_not_stays() {
        assert_eq!(clamps_left(0, [64, 1, 1]), (2, 3), "off: as before");
        assert_eq!(clamps_left(RANGES, [64, 1, 1]), (1, 1));
        // A group of 65 threads: index 64 is out of range, so the check stays.
        assert_eq!(clamps_left(RANGES, [65, 1, 1]), (2, 3));
    }

    #[test]
    fn a_branch_taken_bounds_below_it_and_umin_of_bounded_values_folds() {
        let (mut m, entry, _, load) = kit();
        let i32t = m.int(32);
        let void = m.void();
        let st_ty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(st_ty);
        let store = m.function("dx.op.bufferStore.i32", st_ty, Some(Attr::NoUnwind), false);
        let bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        m.ptr(bin_ty);
        let binary = m.function("dx.op.binary.i32", bin_ty, Some(Attr::ReadNone), false);
        let (zero, ten, hundred, op40) = (m.i32(0), m.i32(10), m.i32(100), m.i32(40));
        let x = m.call(entry, load, vec![zero, zero]);
        let small = m.cmp(entry, pred::IULT, x, ten);
        let (then, other) = (m.new_block(), m.new_block());
        m.terminate(entry, Term::CondBr(small, then, other));
        // Below the branch x < 10: x <u 100 holds, and umin(x, 100) is x.
        let under = m.cmp(then, pred::IULT, x, hundred);
        let under = m.cast(then, Cast::ZExt, under, i32t);
        let low = m.call(then, binary, vec![op40, x, hundred]);
        m.call(then, store, vec![under, low]);
        m.terminate(then, Term::Ret);
        // The other side knows only x >= 10.
        let under2 = m.cmp(other, pred::IULT, x, hundred);
        let under2 = m.cast(other, Cast::ZExt, under2, i32t);
        m.call(other, store, vec![under2, zero]);
        m.terminate(other, Term::Ret);
        m.optimise(ALL);
        m.optimise_extra_with(ALL, RANGES, &OptContext::default());
        m.write();
        let stored = |m: &Module, b: usize| -> Vec<V> {
            m.blocks[b]
                .body
                .iter()
                .find_map(|&i| match &m.insts[i as usize].op {
                    Op::Call(f, a) if m.funcs[*f as usize].name.contains("Store") => Some(a.clone()),
                    _ => None,
                })
                .unwrap()
        };
        let one = m.i32(1);
        assert_eq!(stored(&m, then), [one, x]);
        assert_eq!(count(&m, other, |op| matches!(op, Op::Cmp(..))), 1);
    }

    #[test]
    fn ranges_hold_what_they_say() {
        // Every operation on every pair of small ranges: the result of each
        // pair of values in them lies in the range given.
        let ops = [Bin::Add, Bin::Sub, Bin::Mul, Bin::And, Bin::Or, Bin::Shl, Bin::LShr, Bin::UDiv, Bin::URem];
        let bits = 8;
        for op in ops {
            for (alo, ahi) in [(0u64, 3u64), (2, 9), (0, 255), (16, 31), (200, 255)] {
                for (blo, bhi) in [(0u64, 0u64), (1, 3), (0, 7), (4, 4), (100, 120)] {
                    let mut m = Module::default();
                    let i8t = m.int(bits);
                    let void = m.void();
                    let main_ty = m.func_ty(void, vec![]);
                    m.ptr(main_ty);
                    m.function("main", main_ty, None, true);
                    let b = m.new_block();
                    let (u, z) = (m.undef(i8t), m.int_const(i8t, 0));
                    let av = m.bin(b, Bin::Add, u, z);
                    let bv = m.bin(b, Bin::Xor, u, z);
                    let r = m.bin(b, op, av, bv);
                    let V::Inst(i) = r else { unreachable!() };
                    let mut ranges = FxHashMap::default();
                    ranges.insert(av, URange::interval(bits, alo, ahi));
                    ranges.insert(bv, URange::interval(bits, blo, bhi));
                    let got = m.inst_range(i, bits, &vec![None; m.insts.len()], &ranges, &OptContext::default());
                    for a in alo..=ahi {
                        for bb in blo..=bhi {
                            let want = match op {
                                Bin::Add => (a + bb) & 255,
                                Bin::Sub => a.wrapping_sub(bb) & 255,
                                Bin::Mul => (a * bb) & 255,
                                Bin::And => a & bb,
                                Bin::Or => a | bb,
                                Bin::Shl if bb < 8 => (a << bb) & 255,
                                Bin::LShr if bb < 8 => a >> bb,
                                Bin::UDiv if bb > 0 => a / bb,
                                Bin::URem if bb > 0 => a % bb,
                                _ => continue,
                            };
                            assert!(got.lo <= want && want <= got.hi, "{op:?} {a} {bb} = {want} not in {got:?}");
                            assert_eq!(want & got.known_zeros, 0, "{op:?} {a} {bb} = {want}: {got:?}");
                            assert_eq!(want & got.known_ones, got.known_ones, "{op:?} {a} {bb} = {want}: {got:?}");
                        }
                    }
                }
            }
        }
    }
}
