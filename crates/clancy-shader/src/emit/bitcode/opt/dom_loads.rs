//! [`DOM_LOADS`](super::DOM_LOADS): [`LOADS`](super::LOADS) over the blocks
//! below a read in the dominator tree, for reads of a raw buffer through a
//! read-only view: a read of the same place as one in a block above gives
//! that one's result while no path between the two holds a store, atomic,
//! barrier or other call with an effect. [`Module::merge`] walks with the
//! memory regions made here.

use super::{Const, Effect, Module, Op, Tree, V};

impl Module {
    /// Per block: the memory region it begins in. Every block of one region is
    /// reached from where the region began without a write on the way: a block
    /// takes its predecessors' region where they all end in the same one,
    /// else (a join after a write, or a loop's header, whose back edge comes
    /// later in `tree.order`) begins its own. A write begins a region of its
    /// own after it (numbered past the blocks', by instruction), so that
    /// [`Module::merge`], which moves to it at the write, numbers regions
    /// as here.
    pub(super) fn memory_regions(&self, tree: &Tree, effects: &[Effect]) -> Vec<usize> {
        let n = self.blocks.len();
        let mut entry: Vec<usize> = (0..n).collect();
        let mut exit = vec![None; n];
        for &b in &tree.order {
            if let Some((&p, rest)) = tree.preds[b].split_first()
                && let Some(region) = exit[p]
                && rest.iter().all(|&p| exit[p] == Some(region))
            {
                entry[b] = region;
            }
            exit[b] = Some(
                self.blocks[b]
                    .body
                    .iter()
                    .rev()
                    .find(|&&i| self.class(effects, i) == Effect::Writes)
                    .map_or(entry[b], |&i| n + i as usize),
            );
        }
        entry
    }

    /// Whether `i` is a `dx.op.rawBufferLoad` through a handle annotated as a
    /// raw buffer SRV (kind 11, none of the UAV, coherent or ordered bits).
    pub(super) fn raw_srv_load(&self, i: u32) -> bool {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return false;
        };
        if !self.funcs[*f as usize].name.starts_with("dx.op.rawBufferLoad.") {
            return false;
        }
        let Some(&V::Inst(handle)) = args.get(1) else {
            return false;
        };
        let Op::Call(annotate, a) = &self.insts[handle as usize].op else {
            return false;
        };
        if self.funcs[*annotate as usize].name != "dx.op.annotateHandle" {
            return false;
        }
        let Some(&V::Const(props)) = a.get(2) else {
            return false;
        };
        let Const::Aggregate(words) = &self.consts[props as usize].1 else {
            return false;
        };
        words.first().is_some_and(|&w| self.int_k(V::Const(w)) == Some((32, 11)))
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// A raw SRV read in the entry, then a branch; the same read in the join
    /// below it, with a store on one side when `store_between`, and a read of
    /// another place there. Returns how many reads are left.
    fn reads_left(passes: u32, store_between: bool, through_loop: bool) -> usize {
        let mut m = Module::default();
        let i32t = m.int(32);
        let i1 = m.int(1);
        let void = m.void();
        let res_ret = m.named_struct("dx.types.ResRet.i32", vec![i32t, i32t, i32t, i32t, i32t]);
        let handle = m.named_struct("dx.types.Handle", vec![]);
        let props = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let bind_ty = m.func_ty(handle, vec![i32t, i32t, i32t, i1]);
        let annotate_ty = m.func_ty(handle, vec![i32t, handle, props]);
        let load_ty = m.func_ty(res_ret, vec![i32t, handle, i32t, i32t, i32t]);
        let store_ty = m.func_ty(void, vec![i32t, i32t]);
        let input_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let main_ty = m.func_ty(void, vec![]);
        for t in [bind_ty, annotate_ty, load_ty, store_ty, input_ty, main_ty] {
            m.ptr(t);
        }
        let make = m.function("dx.op.createHandle", bind_ty, Some(Attr::ReadOnly), false);
        let annotate = m.function("dx.op.annotateHandle", annotate_ty, Some(Attr::ReadNone), false);
        let load = m.function("dx.op.rawBufferLoad.i32", load_ty, Some(Attr::ReadOnly), false);
        let store = m.function("dx.op.bufferStore.i32", store_ty, Some(Attr::NoUnwind), false);
        let reads = m.function("dx.op.loadInput.i32", input_ty, Some(Attr::ReadNone), false);
        m.function("main", main_ty, None, true);
        let entry = m.new_block();
        let (zero, one, four) = (m.i32(0), m.i32(1), m.i32(4));
        let no = m.bool(false);
        let h = m.call(entry, make, vec![zero, zero, zero, no]);
        let kind = m.i32(11);
        let p = m.aggregate(props, &[kind, zero]);
        let h = m.call(entry, annotate, vec![zero, h, p]);
        let op139 = m.i32(139);
        let undef = m.undef(i32t);
        let first = m.call(entry, load, vec![op139, h, four, undef, one]);
        let x = m.extract(entry, first, 0);
        let c = m.call(entry, reads, vec![zero, zero]);
        let c = m.cmp(entry, pred::EQ, c, zero);
        let (side, join) = (m.new_block(), m.new_block());
        m.terminate(entry, Term::CondBr(c, side, join));
        if store_between {
            m.call(side, store, vec![zero, zero]);
        }
        // A read of another place on the side, so the side is not left out.
        let eight = m.i32(8);
        let other = m.call(side, load, vec![op139, h, eight, undef, one]);
        let other = m.extract(side, other, 0);
        if through_loop {
            let head = m.new_block();
            m.terminate(side, Term::Br(head));
            let again = m.call(head, reads, vec![one, one]);
            let again = m.cmp(head, pred::EQ, again, zero);
            m.terminate(head, Term::CondBr(again, head, join));
        } else {
            m.terminate(side, Term::Br(join));
        }
        let second = m.call(join, load, vec![op139, h, four, undef, one]);
        let y = m.extract(join, second, 0);
        let from_side = m.phi(join, i32t);
        m.set_phi(from_side, vec![(zero, entry), (other, if through_loop { side + 2 } else { side })]);
        let sum = m.bin(join, Bin::Add, x, y);
        let sum = m.bin(join, Bin::Add, sum, from_side);
        m.call(join, store, vec![sum, zero]);
        m.terminate(join, Term::Ret);
        m.optimise(passes & ALL);
        m.optimise_extra(passes & ALL, passes & EXTRA);
        m.write();
        (0..m.blocks.len())
            .flat_map(|b| m.blocks[b].body.clone())
            .filter(|&i| m.raw_srv_load(i))
            .count()
    }

    #[test]
    fn a_raw_read_below_one_of_the_same_place_reuses_it_unless_a_write_may_fall_between() {
        assert_eq!(reads_left(ALL, false, false), 3, "off: as before");
        assert_eq!(reads_left(ALL | DOM_LOADS, false, false), 2);
        assert_eq!(reads_left(ALL | DOM_LOADS, true, false), 3, "a store on one way in");
        // A loop's header begins a region of its own: its back edge is not
        // walked yet where it is.
        assert_eq!(reads_left(ALL | DOM_LOADS, false, true), 3, "a loop between");
        assert_eq!(reads_left(ALL | DOM_LOADS, true, true), 3, "a store before a loop");
    }
}
