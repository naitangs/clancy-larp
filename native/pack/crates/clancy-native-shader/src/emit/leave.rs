//! Loops that leave by their own end at the iteration limit (`lower::LOOP_LIMIT`).
//!
//! The title's compiler ends most loops with a branch out of them and a block
//! behind it that only jumps back. Counted in that block, a lane at the limit
//! had to leave the program from there: a second way out of the loop, from the
//! middle of all loops around it. AMD's compiler kept the values of the whole
//! program through its loops for it, twice over: the lights in the air
//! (`6697dff15287e544`) had 256 registers and 3,168 bytes a lane in memory,
//! where the title's own code for the console has 112 registers.
//!
//! So the count and its limit go into the branch before that block
//! ([`Loop::latch`]), and a lane at the limit takes the loop's own way out, as
//! it does where the branch itself goes back.
//!
//! With the program's end the lane also left all loops around that
//! one, and without it loops in loops would have the product of their limits,
//! hours of work for the card. So a loop left at its limit puts the count of
//! the loop around it at the limit too ([`Loop::around`]).

use std::collections::BTreeMap;

use crate::structure::LaneExit;

/// Where a loop is counted that a lane at the limit leaves by its own end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Latch {
    /// The block whose branch leads to `block`, or out of the loop.
    pub(super) from: usize,
    /// The block that jumps back.
    pub(super) block: usize,
}

/// A loop with a limit, by its header.
#[derive(Clone, Debug)]
pub(super) struct Loop {
    /// Per block: whether it is in the loop.
    pub(super) inside: Vec<bool>,
    pub(super) latch: Option<Latch>,
    /// The header of the innermost loop with a limit around this one.
    pub(super) around: Option<usize>,
    /// Its count may be put at the limit, or reach it, and a lane then leaves by the loop's end: it has a latch, or a loop inside it has.
    pub(super) stops: bool,
}

impl Loop {
    /// Whether the edge leads out of the loop.
    pub(super) fn left_by(&self, from: usize, to: usize) -> bool {
        self.inside[from] && !self.inside[to]
    }
}

/// The loops of `headers`. `preds` are the blocks before each that are reached, `rpo` the blocks' places in reverse postorder; the control flow is
/// reducible, as everywhere in the lowering.
pub(super) fn loops(headers: &[usize], preds: &[Vec<usize>], exits: &[LaneExit], rpo: &[usize]) -> BTreeMap<usize, Loop> {
    let mut found = BTreeMap::new();
    for &h in headers {
        let back: Vec<usize> = preds[h].iter().copied().filter(|&q| rpo[h] <= rpo[q]).collect();
        let mut inside = vec![false; preds.len()];
        inside[h] = true;
        let mut work = back.clone();
        while let Some(b) = work.pop() {
            if !std::mem::replace(&mut inside[b], true) {
                work.extend(&preds[b]);
            }
        }
        let latch = match back[..] {
            [block] => latch(h, block, &inside, preds, exits),
            _ => None,
        };
        found.insert(h, Loop { inside, latch, around: None, stops: false });
    }
    for &h in headers {
        let size = |o: usize| found[&o].inside.iter().filter(|&&b| b).count();
        let around = headers.iter().copied().filter(|&o| o != h && found[&o].inside[h]).min_by_key(|&o| size(o));
        found.get_mut(&h).expect("found above").around = around;
    }
    for &h in headers {
        let mut next = found[&h].latch.map(|_| h);
        while let Some(l) = next.and_then(|o| found.get_mut(&o)) {
            l.stops = true;
            next = l.around;
        }
    }
    found
}

/// The latch of the loop at `header` that `block` jumps back to, if one branch alone leads there and its other side out of the loop.
fn latch(header: usize, block: usize, inside: &[bool], preds: &[Vec<usize>], exits: &[LaneExit]) -> Option<Latch> {
    let (LaneExit::Jump(_), [from]) = (exits[block], &preds[block][..]) else { return None };
    let LaneExit::Branch { taken, not_taken, .. } = exits[*from] else { return None };
    let other = if taken == block { not_taken } else { taken };
    (block != header && !inside[other]).then_some(Latch { from: *from, block })
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: a lane at the limit returns from the program, as before.
    pub(crate) static AS_BEFORE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::Bool;

    /// The loops with a limit at `headers` in blocks (in reverse postorder) that go on to these.
    fn of(headers: &[usize], next: &[&[usize]]) -> BTreeMap<usize, Loop> {
        let mut preds = vec![Vec::new(); next.len()];
        for (b, to) in next.iter().enumerate() {
            to.iter().for_each(|&t| preds[t].push(b));
        }
        let exits: Vec<LaneExit> = next
            .iter()
            .map(|to| match to[..] {
                [] => LaneExit::End,
                [t] => LaneExit::Jump(t),
                [taken, not_taken] => LaneExit::Branch { when: Bool::TRUE, taken, not_taken },
                _ => unreachable!(),
            })
            .collect();
        loops(headers, &preds, &exits, &(0..next.len()).collect::<Vec<_>>())
    }

    #[test]
    fn a_block_that_only_jumps_back_is_counted_in_the_branch_before_it() {
        // 1 { 2 { 3 } 4, 5 } 6, and the way out of each on either side of its branch
        let two = of(&[1, 2], &[&[1], &[2], &[4, 3], &[2], &[5, 6], &[1], &[]]);
        assert_eq!(two[&2].latch, Some(Latch { from: 2, block: 3 }));
        assert_eq!(two[&1].latch, Some(Latch { from: 4, block: 5 }));
        assert_eq!((two[&2].around, two[&1].around), (Some(1), None));
        assert!(two[&2].left_by(2, 4) && !two[&1].left_by(2, 4) && two[&1].left_by(4, 6) && !two[&2].left_by(3, 2));
        assert_eq!(two[&1].inside, [false, true, true, true, true, true, false]);
    }

    #[test]
    fn a_loop_stops_with_one_inside_it_whatever_its_own_shape() {
        // 1 { 2 { 3 { 4 } 5: goes back to 2 itself } 6, 7 } 8, and 9 { } behind them
        let of = of(&[1, 2, 3, 9], &[&[1], &[2], &[3], &[5, 4], &[3], &[2, 6], &[8, 7], &[1], &[9], &[9, 10], &[]]);
        assert_eq!([1, 2, 3, 9].map(|h| of[&h].latch.is_some()), [true, false, true, false]);
        assert_eq!([1, 2, 3, 9].map(|h| of[&h].stops), [true, true, true, false]);
        assert_eq!([1, 2, 3, 9].map(|h| of[&h].around), [None, Some(1), Some(2), None]);
    }

    #[test]
    fn a_loop_of_another_shape_keeps_its_own_count() {
        // the branch itself goes back
        assert_eq!(of(&[1], &[&[1], &[1, 2], &[]])[&1].latch, None);
        // two ways lead to the block that jumps back
        assert_eq!(of(&[1], &[&[1], &[2, 3], &[3, 4], &[1], &[]])[&1].latch, None);
        // the branch before it stays in the loop on both sides (it is left from its head)
        assert_eq!(of(&[1], &[&[1], &[2, 5], &[3, 4], &[1], &[1], &[]])[&1].latch, None);
        // no way out at all
        assert_eq!(of(&[1], &[&[1], &[2], &[1]])[&1].latch, None);
    }
}
