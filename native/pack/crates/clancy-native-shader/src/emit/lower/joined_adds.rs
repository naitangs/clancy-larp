//! Additions to a buffer that the lanes of a wave make together (`super::super::joins_additions`). (Origin: NOTICE.md.)

use super::{Attr, Term, V, flags, pred};

/// DXIL's number of an addition among `atomicBinOp`'s.
pub(super) const ADD: u32 = 0;

/// Adds `value` to the dword at `coords` through `h`, in the lanes that run block `from`: those of a wave that aim at one dword do it once between them,
/// with their sum. The dword ends as it does when each adds for itself; what it held before is nobody's to ask. Gives the block it ends in.
///
/// Every operation of the wave stands in the loop's first block, where all lanes are that are left. In a block a lane leaves the loop by it would not do:
/// a compiler may take such a block for one behind the loop, where the lanes of all rounds meet, and the sum is then of what aims at other places too (the
/// software adapter did so).
pub(super) fn add_together(s: &mut crate::emit::shader::Shader, from: usize, h: V, coords: [V; 3], value: V) -> usize {
    s.flags |= flags::WAVE_OPS;
    let (i1, i32t) = (s.t.i1, s.t.i32);
    let [round, one, rest, done] = [(); 4].map(|()| s.m.new_block());
    s.m.terminate(from, Term::Br(round));
    // The first lane left says a place. It aims there itself, so it is the one to add.
    let first = s.op(round, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[coords[0]]);
    let same = s.m.cmp(round, pred::EQ, coords[0], first);
    let (nought, sum, whole) = (s.m.i32(0), s.m.i8(0), s.m.i8(1));
    let share = s.m.select(round, same, value, nought);
    let sum = s.op(round, "waveActiveOp.i32", Attr::NoUnwind, i32t, 119, &[share, sum, whole]);
    let adds = s.op(round, "waveIsFirstLane", Attr::NoUnwind, i1, 110, &[]);
    s.m.terminate(round, Term::CondBr(adds, one, rest));
    let mut args = vec![h, s.m.i32(ADD)];
    args.extend(coords);
    args.push(sum);
    s.op(one, "atomicBinOp.i32", Attr::NoUnwind, i32t, 78, &args);
    s.m.terminate(one, Term::Br(rest));
    // Who aimed at that place is through; who aims at another goes round again.
    s.m.terminate(rest, Term::CondBr(same, done, round));
    done
}
