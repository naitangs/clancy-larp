//! [`MEMFENCE`](super::MEMFENCE): memory fences (barriers that do not wait for
//! the group) that order nothing are left out, and two of them with no access
//! of the memory either orders between them are one.
//!
//! - A fence of shared memory in a program that writes none, and a fence of
//!   views in a program that reads and writes none, orders nothing: those bits
//!   go, and a fence left with none goes.
//! - Within a block, a fence after another fence with no access between them
//!   of the memory either orders becomes part of the first; one after a
//!   barrier that already fences its memory, with no access of it between,
//!   goes. Atomics, rasterizer ordered views, outputs and discards end the
//!   run. A barrier that waits for the group is never changed.

use super::{Const, Effect, Module, Op, V};

/// `dx.op.barrier` mode bits.
pub(super) const BARRIER_SYNC: u32 = 1;
pub(super) const BARRIER_UAV_GLOBAL: u32 = 2;
pub(super) const BARRIER_UAV_GROUP: u32 = 4;
pub(super) const BARRIER_TGSM: u32 = 8;

/// What memory an instruction touches.
#[derive(Default, Clone, Copy)]
pub(super) struct MemEffect {
    pub lds_read: bool,
    pub lds_write: bool,
    pub uav_read: bool,
    pub uav_write: bool,
    pub atomic: bool,
    pub rov: bool,
    pub other_write: bool,
}

impl Module {
    /// The name of function `f` without `dx.op.`.
    pub(super) fn dx_name(&self, f: u32) -> &str {
        let name = self.funcs.get(f as usize).map_or("", |func| func.name.as_str());
        name.strip_prefix("dx.op.").unwrap_or(name)
    }

    /// `(kind, components)` of the properties `dx.op.annotateHandle` gives
    /// handle `h`, if it is one.
    pub(super) fn handle_annotation(&self, h: V) -> Option<(i64, i64)> {
        let V::Inst(a) = h else { return None };
        let Op::Call(f, args) = &self.insts[a as usize].op else {
            return None;
        };
        if self.funcs[*f as usize].name != "dx.op.annotateHandle" {
            return None;
        }
        let V::Const(props) = *args.get(2)? else {
            return None;
        };
        let Const::Aggregate(fields) = &self.consts[props as usize].1 else {
            return None;
        };
        match (&self.consts[*fields.first()? as usize].1, &self.consts[*fields.get(1)? as usize].1) {
            (Const::Int(kind), Const::Int(components)) => Some((*kind, *components)),
            _ => None,
        }
    }

    /// Whether handle `h` may be a UAV (a handle without a known annotation may).
    pub(super) fn may_be_uav(&self, h: V) -> bool {
        self.handle_annotation(h).is_none_or(|(kind, _)| kind & 0x1000 != 0)
    }

    /// Whether handle `h` is a rasterizer ordered view.
    fn is_rov(&self, h: V) -> bool {
        self.handle_annotation(h).is_some_and(|(kind, _)| kind & 0x2000 != 0)
    }

    /// The global `ptr` is an element of, through element addresses.
    pub(super) fn base_global(&self, mut ptr: V) -> Option<u32> {
        for _ in 0..8 {
            match ptr {
                V::Global(g) => return Some(g),
                V::Inst(i) => match &self.insts[i as usize].op {
                    Op::Gep(_, base, _) => ptr = *base,
                    _ => return None,
                },
                _ => return None,
            }
        }
        None
    }

    /// Whether `ptr` points into group shared memory.
    pub(super) fn is_lds_ptr(&self, ptr: V) -> bool {
        self.base_global(ptr).is_some_and(|g| {
            let gl = &self.globals[g as usize];
            gl.space == 3 && gl.init.is_none()
        })
    }

    /// Whether `ptr` points into a constant table.
    fn is_const_global_ptr(&self, ptr: V) -> bool {
        self.base_global(ptr).is_some_and(|g| self.globals[g as usize].init.is_some())
    }

    /// Sets the mode of barrier `i`.
    pub(super) fn set_barrier_mode(&mut self, i: u32, mode: u32) {
        let k = self.i32(mode);
        if let Op::Call(_, args) = &mut self.insts[i as usize].op
            && args.len() == 2
        {
            args[1] = k;
        }
    }

    /// What memory instruction `i` touches. A call with an effect this does
    /// not know writes views and more.
    pub(super) fn mem_effect(&self, i: u32, effects: &[Effect]) -> MemEffect {
        let mut e = MemEffect::default();
        match &self.insts[i as usize].op {
            Op::Load(p) => {
                if self.is_lds_ptr(*p) {
                    e.lds_read = true;
                } else if !self.is_const_global_ptr(*p) {
                    e.uav_read = true;
                }
            }
            Op::Store(p, _) => {
                if self.is_lds_ptr(*p) {
                    e.lds_write = true;
                } else {
                    e.uav_write = true;
                }
            }
            Op::AtomicRmw(_, p, _) | Op::CmpXchg(p, _, _) => {
                e.atomic = true;
                if self.is_lds_ptr(*p) {
                    e.lds_read = true;
                    e.lds_write = true;
                } else {
                    e.uav_read = true;
                    e.uav_write = true;
                }
            }
            Op::Call(f, args) => {
                let name = self.dx_name(*f);
                if name == "barrier" {
                    return e;
                }
                let rov = args.get(1).is_some_and(|&h| self.is_rov(h));
                if name.starts_with("atomic") {
                    e.atomic = true;
                    e.uav_read = true;
                    e.uav_write = true;
                    e.rov = rov;
                    return e;
                }
                if name.starts_with("rawBufferStore")
                    || name.starts_with("bufferStore")
                    || name.starts_with("textureStore")
                {
                    e.uav_write = true;
                    e.rov = rov;
                    return e;
                }
                if name.starts_with("rawBufferLoad")
                    || name.starts_with("bufferLoad")
                    || name.starts_with("textureLoad")
                    || name.starts_with("sample")
                    || name.starts_with("textureGather")
                {
                    e.rov = rov;
                    e.uav_read = rov || args.get(1).is_none_or(|&h| self.may_be_uav(h));
                    return e;
                }
                if effects[*f as usize] == Effect::Writes {
                    // Outputs, discards, and any call with an effect not known here.
                    e.uav_write = true;
                    e.other_write = true;
                }
            }
            _ => {}
        }
        e
    }

    /// [`super::MEMFENCE`]; whether a fence changed.
    pub(super) fn coalesce_fences(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let effects = self.effects();
        let reached = self.reached();
        let (mut lds_write, mut uav_access, mut rovs) = (false, false, false);
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &i in &blk.body {
                let e = self.mem_effect(i, &effects);
                lds_write |= e.lds_write;
                uav_access |= e.uav_read || e.uav_write;
                rovs |= e.rov;
            }
        }
        let mut removed = vec![false; self.insts.len()];
        let mut changed = false;
        // Fences of memory the program does not touch so that order matters.
        if !rovs {
            for b in 0..self.blocks.len() {
                if !reached[b] {
                    continue;
                }
                for k in 0..self.blocks[b].body.len() {
                    let i = self.blocks[b].body[k];
                    let Some(mode) = self.barrier_mode(i) else { continue };
                    if mode & BARRIER_SYNC != 0 {
                        continue;
                    }
                    let mut left = mode;
                    if !lds_write {
                        left &= !BARRIER_TGSM;
                    }
                    if !uav_access {
                        left &= !(BARRIER_UAV_GLOBAL | BARRIER_UAV_GROUP);
                    }
                    if left == 0 {
                        removed[i as usize] = true;
                        changed = true;
                    } else if left != mode {
                        self.set_barrier_mode(i, left);
                        changed = true;
                    }
                }
            }
        }
        // Fences in a row within a block.
        for b in 0..self.blocks.len() {
            if !reached[b] {
                continue;
            }
            // The last barrier: (instruction, mode, a fence only).
            let mut prev: Option<(u32, u32, bool)> = None;
            // The memory touched since it, as fence bits.
            let mut dirty: u32 = 0;
            for k in 0..self.blocks[b].body.len() {
                let i = self.blocks[b].body[k];
                if removed[i as usize] {
                    continue;
                }
                if let Some(mode) = self.barrier_mode(i) {
                    let fence_only = mode & BARRIER_SYNC == 0;
                    if fence_only && let Some((prev_i, prev_mode, prev_fence_only)) = prev {
                        let prev_fence = prev_mode & !BARRIER_SYNC;
                        if prev_fence_only && mode & dirty == 0 && prev_fence & dirty == 0 {
                            // Neither one's memory touched between them: one fence, the first.
                            let both = prev_fence | mode;
                            if both != prev_fence {
                                self.set_barrier_mode(prev_i, both);
                            }
                            removed[i as usize] = true;
                            prev = Some((prev_i, both, true));
                            changed = true;
                            continue;
                        }
                        if mode & !prev_fence == 0 && mode & dirty == 0 {
                            // The last one fenced all of this one's memory, untouched since.
                            removed[i as usize] = true;
                            changed = true;
                            continue;
                        }
                    }
                    prev = Some((i, mode, fence_only));
                    dirty = 0;
                    continue;
                }
                let e = self.mem_effect(i, &effects);
                if e.atomic || e.rov || e.other_write {
                    prev = None;
                    dirty = 0;
                    continue;
                }
                if e.lds_read || e.lds_write {
                    dirty |= BARRIER_TGSM;
                }
                if e.uav_read || e.uav_write {
                    dirty |= BARRIER_UAV_GLOBAL | BARRIER_UAV_GROUP;
                }
            }
        }
        if changed {
            self.drop_marked(&removed);
        }
        changed
    }

    /// Takes out the instructions marked in `removed` (none of which any kept
    /// one reads).
    pub(super) fn drop_marked(&mut self, removed: &[bool]) {
        for blk in &mut self.blocks {
            blk.phis.retain(|&p| !removed[p as usize]);
            blk.body.retain(|&i| !removed[i as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    /// A program of one block: `steps` in order, `Some(mode)` a barrier,
    /// `None` a shared-memory store (`lds`) or view store. Returns the
    /// barriers' modes left.
    fn fences_left(steps: &[(Option<u32>, bool)], extra: u32) -> Vec<u32> {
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
        let arr = m.array(4, i32t);
        let lds = m.global("lds", arr, 3);
        let b = m.new_block();
        let (op80, zero) = (m.i32(80), m.i32(0));
        for &(step, to_lds) in steps {
            match step {
                Some(mode) => {
                    let mode = m.i32(mode);
                    m.call(b, barrier, vec![op80, mode]);
                }
                None if to_lds => {
                    let p = m.element(b, lds, zero);
                    m.store(b, p, zero);
                }
                None => {
                    m.call(b, store, vec![zero, zero]);
                }
            }
        }
        m.terminate(b, Term::Ret);
        m.optimise_extra(ALL, extra);
        m.write();
        m.blocks[b].body.iter().filter_map(|&i| m.barrier_mode(i)).collect()
    }

    const VIEWS: u32 = BARRIER_UAV_GLOBAL;
    const SHARED: u32 = BARRIER_TGSM;

    #[test]
    fn fences_of_memory_never_written_go() {
        // A program that touches no view and writes no shared memory: its fences order nothing.
        assert_eq!(fences_left(&[(Some(VIEWS), false), (Some(SHARED), false)], MEMFENCE), [] as [u32; 0]);
        // A wait stays, with its fences.
        assert_eq!(fences_left(&[(Some(BARRIER_SYNC | SHARED), false)], MEMFENCE), [BARRIER_SYNC | SHARED]);
        // Off: as before.
        assert_eq!(fences_left(&[(Some(VIEWS), false)], 0), [VIEWS]);
    }

    #[test]
    fn fences_in_a_row_are_one_unless_their_memory_is_touched_between() {
        // A view store first, so view fences order something; shared memory written too.
        let v = (None, false);
        let s = (None, true);
        // A view fence, a shared store, a shared fence: one fence of both, the first.
        assert_eq!(fences_left(&[v, s, (Some(VIEWS), false), (Some(SHARED), false)], MEMFENCE), [VIEWS | SHARED]);
        // A view store between two view fences: both stay.
        assert_eq!(fences_left(&[s, (Some(VIEWS), false), v, (Some(VIEWS), false)], MEMFENCE), [VIEWS, VIEWS]);
        // A shared store between a view fence and a shared fence: both stay.
        assert_eq!(fences_left(&[v, (Some(VIEWS), false), s, (Some(SHARED), false)], MEMFENCE), [VIEWS, SHARED]);
        // After a wait that fences shared memory, a shared fence with nothing between goes.
        assert_eq!(
            fences_left(&[v, s, (Some(BARRIER_SYNC | SHARED), false), (Some(SHARED), false)], MEMFENCE),
            [BARRIER_SYNC | SHARED]
        );
    }
}
