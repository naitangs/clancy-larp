//! [`BARRIERS`](super::BARRIERS): within a block, a barrier whose wait and
//! fences another barrier before or after it already gives, with no memory
//! access, wave operation or other call with an effect between the two, is
//! left out. Two waits with nothing between them are one wait; a fence after a
//! fence of the same memory with nothing to order between them orders nothing
//! more.

use super::{Effect, Module, Op};

impl Module {
    /// The mode (wait and fence bits) of `dx.op.barrier` instruction `i`, when
    /// it is a constant.
    pub(super) fn barrier_mode(&self, i: u32) -> Option<u32> {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        if self.funcs[*f as usize].name != "dx.op.barrier" {
            return None;
        }
        let (_, bits) = self.int_k(*args.get(1)?)?;
        Some(bits as u32)
    }

    /// Drops the barriers another one covers ([`super::BARRIERS`]); whether
    /// any was dropped.
    pub(super) fn dedup_barriers(&mut self) -> bool {
        let effects = self.effects();
        let mut any = false;
        for b in 0..self.blocks.len() {
            if self.blocks[b].body.len() < 2 {
                continue;
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut keep = vec![true; body.len()];
            // The last barrier since the last access, by position and mode.
            let mut last: Option<(usize, u32)> = None;
            for (pos, &i) in body.iter().enumerate() {
                if let Some(mode) = self.barrier_mode(i) {
                    match last {
                        // The earlier one waits and fences for this one too.
                        Some((_, prev)) if prev & mode == mode => {
                            keep[pos] = false;
                            any = true;
                        }
                        // This one waits and fences for the earlier one too.
                        Some((prev_pos, prev)) if prev & mode == prev => {
                            keep[prev_pos] = false;
                            any = true;
                            last = Some((pos, mode));
                        }
                        _ => last = Some((pos, mode)),
                    }
                    continue;
                }
                let breaks = match &self.insts[i as usize].op {
                    Op::Load(..) | Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
                    Op::Call(..) => self.class(&effects, i) != Effect::Pure,
                    _ => false,
                };
                if breaks {
                    last = None;
                }
            }
            let mut pos = 0;
            let mut body = body;
            body.retain(|_| {
                pos += 1;
                keep[pos - 1]
            });
            self.blocks[b].body = body;
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn barriers_left(modes: &[Option<u32>]) -> Vec<u32> {
        let mut m = Module::default();
        let i32t = m.int(32);
        let void = m.void();
        let fty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(fty);
        let barrier = m.function("dx.op.barrier", fty, Some(Attr::NoDuplicate), false);
        let store = m.function("dx.op.bufferStore.i32", fty, Some(Attr::NoUnwind), false);
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        let op80 = m.i32(80);
        let zero = m.i32(0);
        for mode in modes {
            match *mode {
                Some(mode) => {
                    let mode = m.i32(mode);
                    m.call(b, barrier, vec![op80, mode]);
                }
                None => {
                    m.call(b, store, vec![zero, zero]);
                }
            }
        }
        m.terminate(b, Term::Ret);
        m.optimise_extra(0, BARRIERS);
        m.write();
        m.blocks[b].body.iter().filter_map(|&i| m.barrier_mode(i)).collect()
    }

    #[test]
    fn a_barrier_another_covers_is_dropped_unless_memory_is_touched_between() {
        // A wait, then a wait with a group fence: the second covers the first.
        // Then the same again: covered. A store between: both stay.
        assert_eq!(barriers_left(&[Some(1), Some(9), Some(9), None, Some(9)]), [9, 9]);
        // Neither covers the other: a device fence and a group wait with a shared fence.
        assert_eq!(barriers_left(&[Some(2), Some(9)]), [2, 9]);
        // A wider one first covers a narrower one after.
        assert_eq!(barriers_left(&[Some(11), Some(1), Some(8)]), [11]);
        // A store between: nothing goes.
        assert_eq!(barriers_left(&[Some(9), None, Some(9)]), [9, 9]);
    }

    #[test]
    fn with_the_pass_off_nothing_changes() {
        let mut m = Module::default();
        let i32t = m.int(32);
        let void = m.void();
        let fty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(fty);
        let barrier = m.function("dx.op.barrier", fty, Some(Attr::NoDuplicate), false);
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        let (op80, nine) = (m.i32(80), m.i32(9));
        m.call(b, barrier, vec![op80, nine]);
        m.call(b, barrier, vec![op80, nine]);
        m.terminate(b, Term::Ret);
        let before = m.write();
        m.optimise_extra(ALL, 0);
        assert_eq!(m.write(), before);
    }
}
