//! What a pipeline of ours wants set before a draw or dispatch.
//!
//! The finished programs name their inputs by registers; the root signature gives each a root parameter; the plan says for every
//! root parameter where its value comes from in the engine's terms: a **slot** is a root parameter of the title's root signature (a table,
//! the root constants or a root view), an **entry** the number of a 32-byte record in that table.
use super::desc::Stage;

/// The registers t252 to t255 in space 1, in one descriptor table of four that every stage shares: the tables of view numbers, the byte
/// shifts of raw views, one unused and the strides. The four descriptors are written once, so the parameter is set once per root signature.
pub const SYSTEM_VIEWS: u32 = 4;

/// Where one word of a program's `b0, space0` comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// Word `dword` of the title's root constants (root parameter `slot`).
    Constant { slot: u8, dword: u32 },
    /// The word that names the table at the title's root parameter `slot`: its place in t252 in bytes, times eight. `packed`: the program
    /// takes a raw view's byte shift from bits 28 and 29 of the table's word (its binding data's flag bit 0) and not from t253; a program
    /// without the flag needs the word without them, so the two read copies of the table of their own when a view has a shift.
    Table { slot: u8, packed: bool },
    Zero,
    /// The quad mask of the draw as the program wants it.
    QuadMask,
    /// Two bits for each promoted raw view: its byte shift behind a multiple of 16, divided by four.
    RawShifts,
    /// The first group in x of the dispatch.
    FirstGroupX,
    Frames,
    /// How wide strands of hair are to be ([`super::hair::strands`]).
    Strands,
    /// Half of the address of the structure for rays at entry `entry` of the table at the title's root parameter `slot`, bits 32 and up
    /// where `high`. The programs tell by it which structure a hit is in; they read nothing there.
    Address { slot: u8, entry: u32, high: bool },
    /// A word none of the finished programs asked for when this was written (its number, for the log).
    Other(u32),
}

/// Where a stage's words are set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordsAt {
    /// Root constants of parameter `param`.
    Constants { param: u32 },
    /// A root constant view of parameter `param` (the pipelines whose constants do not fit the 64 words of a root signature): the
    /// recorder puts the words into upload memory.
    View { param: u32 },
}

/// `count` words of `b0, space0`; `from[i]` makes word `from[i].0` (words nobody makes are zero).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words {
    pub at: WordsAt,
    pub count: u32,
    pub from: Vec<(u32, Source)>,
}

/// A root view of the title's own (root parameter `slot`), as a root descriptor of ours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootView {
    pub slot: u8,
    pub param: u32,
}

/// The constant view at an entry of a table, as a root constant view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableCbv {
    pub slot: u8,
    pub entry: u32,
    /// See [`super::bindings::Constants`].
    pub end: u32,
    pub param: u32,
}

/// The raw buffer at an entry of a table, as a root shader view: the address on 16 bytes, the rest as two bits of the word
/// [`Source::RawShifts`] at `2 * shift_index`. A view of more than `max_bytes` (0: any) must not be read past them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableRawSrv {
    pub shift_index: u8,
    pub slot: u8,
    pub entry: u32,
    pub max_bytes: u32,
    pub param: u32,
}

/// The structure for rays at an entry of a table, as a root shader view; and, for a program that looks up the triangles it hits, where in the
/// pool each instance's are, as a root unordered view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableStructure {
    pub slot: u8,
    pub entry: u32,
    pub param: u32,
    pub places: Option<u32>,
}

/// The view at an entry of a table, as a descriptor of a root descriptor table. `shape` as the binding data has it (low six bits: 10 a
/// typed buffer, 11 a raw one, else a texture: 1 of one dimension, 2 of two, 4 of three, 5 a cube, 7 an array of two; the finished
/// programs have no structured views); for a raw one `shift_index` as in [`TableRawSrv`], else 0xff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableView {
    pub shift_index: u8,
    pub slot: u8,
    pub entry: u32,
    pub shape: u8,
}

/// `count` descriptors in one run of the view heap from parameter `param`; `views` are the ones a program reads, by their place in the run
/// (a place nobody names wants a null view). `is_half[i]` is whether `views[i]` is in the stage's [`StagePlan::halves`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub param: u32,
    pub count: u32,
    pub views: Vec<(u32, TableView)>,
    pub is_half: Vec<bool>,
}

/// `count` samplers from entry `first` of a table, in one run of the sampler heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Samplers {
    pub slot: u8,
    pub first: u32,
    pub count: u32,
    pub param: u32,
}

/// One program's part of the plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagePlan {
    pub stage: Stage,
    pub words: Option<Words>,
    pub root_srvs: Vec<RootView>,
    pub root_uavs: Vec<RootView>,
    pub root_cbvs: Vec<RootView>,
    pub cbvs: Vec<TableCbv>,
    pub raw_srvs: Vec<TableRawSrv>,
    pub structures: Vec<TableStructure>,
    /// The pool of the structures' triangles, when one of them wants places in it.
    pub pool: Option<u32>,
    /// Single views (a run of one) and the bundle.
    pub srvs: Vec<Run>,
    pub uavs: Vec<Run>,
    pub samplers: Vec<Samplers>,
    /// Entries (slot, entry) whose 16-bit float or signed buffer views are shown as the unsigned format of the same layout.
    pub halves: Vec<(u8, u32)>,
    /// For each slot in `halves`, its range `(slot, first, end)` there.
    pub half_ranges: Vec<(u8, u32, u32)>,
}

impl StagePlan {
    /// The entries of `halves` for the table at the title's `slot`.
    #[inline]
    pub fn halves_of(&self, slot: u8) -> &[(u8, u32)] {
        let (from, to) = range(&self.half_ranges, slot);
        &self.halves[from..to]
    }
}

/// The plan of a pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Entries (slot, entry) of tables whose word some stage takes as a place in the view heap and nothing else (`slot_views` of the
    /// binding data, all stages together, sorted, each once): the recorder gives these a descriptor and never the short form that names
    /// bytes of the constants' ring.
    pub slot_entries: Vec<(u8, u32)>,
    /// For each slot in `slot_entries`, its range `(slot, first, end)` there.
    pub slot_ranges: Vec<(u8, u32, u32)>,
    /// The parameter of the table of [`SYSTEM_VIEWS`], when a program reads one of them.
    pub system: Option<u32>,
    pub stages: Vec<StagePlan>,
    /// The words of the root signature all this takes (at most 64).
    pub dwords: u32,
    /// Its vertex program reads vertex buffers.
    pub inputs: bool,
}

impl Plan {
    /// The entries of `slot_entries` for the table at the title's `slot`.
    #[inline]
    pub fn entries_of(&self, slot: u8) -> &[(u8, u32)] {
        let (from, to) = range(&self.slot_ranges, slot);
        &self.slot_entries[from..to]
    }
}

/// For each slot of sorted `entries`, its range `(slot, first, end)`.
pub fn ranges(entries: &[(u8, u32)]) -> Vec<(u8, u32, u32)> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < entries.len() {
        let slot = entries[from].0;
        let mut to = from + 1;
        while to < entries.len() && entries[to].0 == slot {
            to += 1;
        }
        out.push((slot, from as u32, to as u32));
        from = to;
    }
    out
}

/// The range of `slot` in sorted `ranges`, empty where it has none.
#[inline]
fn range(ranges: &[(u8, u32, u32)], slot: u8) -> (usize, usize) {
    match ranges.binary_search_by_key(&slot, |&(s, _, _)| s) {
        Ok(i) => {
            let (_, from, to) = ranges[i];
            (from as usize, to as usize)
        }
        Err(_) => (0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slots_entries_are_found_by_its_range() {
        let entries = [(1, 9), (2, 1), (2, 4)];
        let plan = Plan { slot_entries: entries.to_vec(), slot_ranges: ranges(&entries), system: None, stages: Vec::new(), dwords: 0, inputs: false };
        assert!(plan.entries_of(0).is_empty());
        assert_eq!(plan.entries_of(1), &[(1, 9)][..]);
        assert_eq!(plan.entries_of(2), &[(2, 1), (2, 4)][..]);
        assert!(plan.entries_of(3).is_empty());
    }
}
