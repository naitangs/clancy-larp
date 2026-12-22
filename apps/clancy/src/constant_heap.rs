//! How much room the title's heap of per-instance shader constants has left
//! (`clancy_game::hooks::ConstantHeap`), watched from a thread of its own.
//!
//! Every shader of a drawable takes its constant buffers from that heap as
//! the drawable streams in, and the title's allocator has no failure: with
//! no run of free units as long as a block asked for, it claims units it
//! does not own and hands out memory before the heap. So nothing in the
//! title says how near a session comes to that. Here the bitmap's free units
//! and its longest free run are counted four times a second: once a minute a
//! line says what they are now and the fewest of the minute, and warnings
//! say when the free units fall below a tenth of the heap, when none are
//! left, and when no free run is as long as the largest constant buffer,
//! each once for each fall.
//!
//! Nothing is written to the title and no code of it is changed: the
//! globals are read from the image, and the bitmap, which lies in the
//! title's general heap and is let go at its teardown, is copied through the
//! kernel, which fails without a fault where a page is gone. The count runs
//! on the copy, and is used only once the globals read the same after the
//! copy and at the next count, so a count of memory the teardown let go of
//! says nothing. `CLANCY_CONSTANT_HEAP_WATCH=0` turns it off.

use std::time::{Duration, Instant};

use clancy_game::hooks::ConstantHeap;

const SWITCH: &str = "CLANCY_CONSTANT_HEAP_WATCH";

/// How often the bitmap is counted, and how often a line says what the
/// counts were.
const SAMPLE_EVERY: Duration = Duration::from_millis(250);
const LINE_EVERY: Duration = Duration::from_secs(60);

/// The bytes a unit of the heap stands for.
const UNIT: u64 = 16;

/// Far more words than the title's heap has (about 36,900 for 18 MiB): a
/// count above it (4 MiB of bitmap, a heap of 512 MiB) is not the title's,
/// and no copy that large is made.
const MOST_WORDS: u32 = 1 << 20;

/// Below this many thousandths of the heap free, the heap is low; the
/// warnings of the free units are given again only once they have come
/// back above [`REARM_PERMILLE`].
const LOW_PERMILLE: u64 = 100;
const REARM_PERMILLE: u64 = 150;

/// The largest block a constant buffer needs: 4,096 constants of 16 bytes
/// (64 KiB), the most a constant buffer view reaches. With no free run that
/// long, a request of that size finds no room though units are free. The
/// warning is given again once the longest run is back to twice that.
const SHORT_RUN: u32 = 4096;
const REARM_RUN: u32 = 2 * SHORT_RUN;

/// Implausible globals for this many counts in a row (a second) before
/// they are said: a read torn by the teardown's zeroing lasts one.
const REFUSED_COUNTS: u32 = 4;

/// What one count of the bitmap found: the free units, and the longest run
/// of them (the largest block the allocator could still hand out).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tally {
    pub free: u32,
    pub longest: u32,
}

/// The longest run of set bits in `word`.
fn longest_in(mut word: u32) -> u32 {
    let mut n = 0;
    while word != 0 {
        word &= word << 1;
        n += 1;
    }
    n
}

/// Counts the free units of a bitmap of `units` units, unit `i` at bit
/// `i % 32` of word `i / 32` (bits past `units` are not counted).
pub(crate) fn tally(words: &[u32], units: u32) -> Tally {
    let whole = (units / 32) as usize;
    let rest = units % 32;
    let mut free = 0u32;
    let mut longest = 0u32;
    let mut run = 0u32;
    for (i, &word) in words.iter().enumerate().take(whole + usize::from(rest != 0)) {
        let word = if i == whole { word & ((1u32 << rest) - 1) } else { word };
        free += word.count_ones();
        match word {
            u32::MAX => run += 32,
            0 => {
                longest = longest.max(run);
                run = 0;
            }
            _ => {
                longest = longest.max(run + word.trailing_ones());
                // A run inside a word that is neither all free nor all used
                // is under 32: past that, only runs across words count.
                if longest < 31 {
                    longest = longest.max(longest_in(word));
                }
                run = word.leading_ones();
            }
        }
    }
    Tally { free, longest: longest.max(run) }
}

/// What the warnings say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    /// The free units fell below a tenth of the heap.
    Low,
    /// No unit is free.
    Empty,
    /// After [`Change::Low`] or [`Change::Empty`], the free units came back
    /// above [`REARM_PERMILLE`].
    Recovered,
    /// The longest free run fell below [`SHORT_RUN`].
    Short,
    /// After [`Change::Short`], the longest free run came back to
    /// [`REARM_RUN`].
    Long,
}

/// Which warnings may be given: each once a fall, again after the heap
/// came back.
#[derive(Debug)]
pub(crate) struct Alarm {
    low_armed: bool,
    empty_armed: bool,
    short_armed: bool,
}

impl Default for Alarm {
    fn default() -> Self {
        Self { low_armed: true, empty_armed: true, short_armed: true }
    }
}

impl Alarm {
    /// The changes a count of `units` makes: of the free units, then of the
    /// longest run.
    pub(crate) fn sample(&mut self, tally: Tally, units: u32) -> [Option<Change>; 2] {
        [self.free(tally.free, units), self.run(tally.longest)]
    }

    fn free(&mut self, free: u32, units: u32) -> Option<Change> {
        let (free_k, units) = (u64::from(free) * 1000, u64::from(units));
        if free == 0 && self.empty_armed {
            self.empty_armed = false;
            self.low_armed = false;
            return Some(Change::Empty);
        }
        if free_k < units * LOW_PERMILLE && self.low_armed {
            self.low_armed = false;
            return Some(Change::Low);
        }
        if free_k >= units * REARM_PERMILLE && !self.low_armed {
            self.low_armed = true;
            self.empty_armed = true;
            return Some(Change::Recovered);
        }
        None
    }

    fn run(&mut self, longest: u32) -> Option<Change> {
        if longest < SHORT_RUN && self.short_armed {
            self.short_armed = false;
            return Some(Change::Short);
        }
        if longest >= REARM_RUN && !self.short_armed {
            self.short_armed = true;
            return Some(Change::Long);
        }
        None
    }
}

/// Free units as a percentage of `units`.
fn percent(free: u32, units: u32) -> f64 {
    if units == 0 { 0.0 } else { f64::from(free) * 100.0 / f64::from(units) }
}

fn kib(units: u32) -> u64 {
    u64::from(units) * UNIT >> 10
}

/// Copies `out` from `addr` of our own process through the kernel: false,
/// with no fault, where the bytes are not all readable.
#[cfg(windows)]
fn copy(addr: usize, out: &mut [u32]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let len = size_of_val(out);
    if addr == 0 || len == 0 || addr.checked_add(len).is_none() {
        return false;
    }
    let mut done = 0;
    // SAFETY: the destination is `out`, `len` bytes; the kernel checks the source.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), addr as _, out.as_mut_ptr().cast(), len, &mut done) };
    ok != 0 && done == len
}

#[cfg(not(windows))]
fn copy(_addr: usize, _out: &mut [u32]) -> bool {
    false
}

/// The calling thread below normal priority: the watch waits for whatever
/// else wants the processor.
#[cfg(windows)]
fn lower_priority() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
    // SAFETY: the pseudo handle of the calling thread.
    if unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) } == 0 {
        tracing::debug!("constant heap: the watch's priority was not lowered");
    }
}

#[cfg(not(windows))]
fn lower_priority() {}

/// The title's globals for the heap, read as they are now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Globals {
    made: bool,
    heap_bytes: u64,
    words_at: usize,
    words: u32,
    units: u32,
}

/// # Safety
/// `base` is the mapped image of the build `table` is for.
unsafe fn read_globals(base: usize, table: &ConstantHeap) -> Globals {
    // SAFETY: globals of the title's image, aligned for their types; the
    // title stores them once at the heap's start and once at its teardown,
    // so a read gives either value.
    unsafe {
        Globals {
            made: ((base + table.made) as *const u8).read_volatile() != 0,
            heap_bytes: ((base + table.heap + 8) as *const u64).read_volatile(),
            words_at: ((base + table.bitmap) as *const usize).read_volatile(),
            words: ((base + table.bitmap + 8) as *const u32).read_volatile(),
            units: ((base + table.bitmap + 0xC) as *const u32).read_volatile(),
        }
    }
}

/// Whether the globals describe a bitmap as the heap's start makes it: one
/// bit for each 16 bytes of the heap at most, in as many words as those
/// bits need.
fn plausible(g: &Globals) -> bool {
    g.made
        && g.words_at != 0
        && g.words_at.is_multiple_of(4)
        && g.units != 0
        && u64::from(g.units) * UNIT <= g.heap_bytes
        && g.words == g.units.div_ceil(32)
        && g.words <= MOST_WORDS
}

/// Starts the watch on the image at `base` whose original BLAKE3 is
/// `blake3_hex`, unless `CLANCY_CONSTANT_HEAP_WATCH` turns it off or the
/// build is not one we have the heap's globals for. Call before the title
/// runs.
pub fn watch(blake3_hex: &str, base: usize) {
    if std::env::var_os(SWITCH).is_some() && !clancy_core::switch::on(SWITCH) {
        tracing::info!("constant heap: not watched ({SWITCH}=0)");
        return;
    }
    let Some(table) = clancy_game::hooks::hooks(blake3_hex).and_then(|h| h.constant_heap) else {
        tracing::debug!("constant heap: not watched, no globals for this build");
        return;
    };
    let f = &table.allocator;
    // SAFETY: inside the mapped image of the build the table is for; code
    // is readable.
    let found = unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) };
    if found != f.entry {
        tracing::warn!(
            "constant heap: not watched, the allocator at title+{:#x} is not as read ({found:02x?})",
            f.rva
        );
        return;
    }
    let spawned = std::thread::Builder::new().name("clancy-constant-heap".into()).spawn(move || {
        lower_priority();
        // SAFETY: the image stays mapped for the process's life.
        unsafe { run(base, table) }
    });
    if let Err(e) = spawned {
        tracing::warn!("constant heap: not watched, its thread did not start: {e}");
    }
}

/// Says what a change of the alarm is about.
fn say(change: Change, t: Tally, units: u32) {
    match change {
        Change::Empty => tracing::warn!(
            "constant heap: no unit is free (of {units} units): the title's allocator, with no room, hands out memory that is not the heap's"
        ),
        Change::Low => tracing::warn!(
            "constant heap: below a tenth free: {} of {units} units ({:.1}%, {} KiB), longest free run {} units",
            t.free,
            percent(t.free, units),
            kib(t.free),
            t.longest
        ),
        Change::Recovered => tracing::info!(
            "constant heap: free again: {} of {units} units ({:.1}%)",
            t.free,
            percent(t.free, units)
        ),
        Change::Short => tracing::warn!(
            "constant heap: no free run of {SHORT_RUN} units ({} KiB) left: the longest is {} units, with {} of {units} free ({:.1}%); a block that long gets memory that is not the heap's",
            kib(SHORT_RUN),
            t.longest,
            t.free,
            percent(t.free, units)
        ),
        Change::Long => tracing::info!(
            "constant heap: a free run of {} units again (the longest)",
            t.longest
        ),
    }
}

/// The watch's loop.
///
/// # Safety
/// `base` is the mapped image of the build `table` is for, mapped for the
/// process's life.
unsafe fn run(base: usize, table: ConstantHeap) {
    let mut words: Vec<u32> = Vec::new();
    let mut alarm = Alarm::default();
    let mut said_made: Option<(usize, u32)> = None;
    let mut since = Instant::now();
    let mut lowest: Option<(Tally, u32)> = None;
    let mut samples = 0u32;
    let mut slowest = Duration::ZERO;
    let mut refused_in_a_row = 0u32;
    let mut refused = false;
    // The last count, used once the next one finds the same globals.
    let mut held: Option<(Tally, Globals)> = None;
    loop {
        std::thread::sleep(SAMPLE_EVERY);
        // SAFETY: by the contract.
        let g = unsafe { read_globals(base, &table) };
        if !plausible(&g) {
            held = None;
            // Not made yet, or let go at the teardown: nothing to say. Made
            // and not as read for a second: said once, until they read well.
            if g.made && g.words_at != 0 {
                refused_in_a_row += 1;
                if refused_in_a_row >= REFUSED_COUNTS && !refused {
                    refused = true;
                    tracing::warn!(
                        "constant heap: the bitmap's globals are not as read (at {:#x}, {} words, {} units, a heap of {} bytes); not counted while they stay so",
                        g.words_at,
                        g.words,
                        g.units,
                        g.heap_bytes
                    );
                }
            } else {
                refused_in_a_row = 0;
            }
            continue;
        }
        refused_in_a_row = 0;
        if refused {
            refused = false;
            tracing::info!("constant heap: the bitmap's globals read as expected again");
        }
        let began = Instant::now();
        words.resize(g.words as usize, 0);
        if !copy(g.words_at, &mut words) {
            held = None;
            continue;
        }
        // SAFETY: by the contract.
        if unsafe { read_globals(base, &table) } != g {
            // Made again or let go of while copied.
            held = None;
            continue;
        }
        let now = tally(&words, g.units);
        slowest = slowest.max(began.elapsed());
        samples += 1;
        if said_made != Some((g.words_at, g.units)) {
            said_made = Some((g.words_at, g.units));
            tracing::info!(
                "constant heap: watched, {} units of {UNIT} bytes ({} KiB; the heap says {} KiB), a bitmap of {} words",
                g.units,
                kib(g.units),
                g.heap_bytes >> 10,
                g.words
            );
        }
        // The count before this one, now that this one finds its heap still
        // there.
        let Some((t, _)) = held.replace((now, g)).filter(|(_, then)| *then == g) else {
            continue;
        };
        if lowest.is_none_or(|(low, _)| t.free < low.free) {
            lowest = Some((t, g.units));
        }
        for change in alarm.sample(t, g.units).into_iter().flatten() {
            say(change, t, g.units);
        }
        if since.elapsed() >= LINE_EVERY {
            since = Instant::now();
            if let Some((low, units)) = lowest.take() {
                tracing::info!(
                    "constant heap: free {} of {units} units ({:.1}%, {} KiB), the fewest in the last minute {} ({:.1}%, longest run then {}); longest free run now {}; {samples} counts, the slowest {} us",
                    t.free,
                    percent(t.free, units),
                    kib(t.free),
                    low.free,
                    percent(low.free, units),
                    low.longest,
                    t.longest,
                    slowest.as_micros()
                );
            }
            samples = 0;
            slowest = Duration::ZERO;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_units_are_the_set_bits_below_the_unit_count() {
        assert_eq!(tally(&[u32::MAX, 0, 0x8000_0001], 96), Tally { free: 34, longest: 32 });
        // Bits past the count are not units: 70 units are 2 words and 6 bits.
        assert_eq!(tally(&[u32::MAX, u32::MAX, u32::MAX], 70), Tally { free: 70, longest: 70 });
        assert_eq!(tally(&[0, 0, 0xFFFF_FFC0], 70), Tally { free: 0, longest: 0 });
        assert_eq!(tally(&[], 0), Tally { free: 0, longest: 0 });
    }

    #[test]
    fn the_longest_run_crosses_words_and_is_found_inside_one() {
        // Units 28..=35: the top four of word 0 and the low four of word 1.
        assert_eq!(tally(&[0xF000_0000, 0x0000_000F], 64).longest, 8);
        // Inside one word, between used units.
        assert_eq!(tally(&[0b0111_1110_0110], 32).longest, 6);
        // A whole free word between two partial runs.
        assert_eq!(tally(&[0x8000_0000, u32::MAX, 0x1], 96).longest, 34);
        assert_eq!(longest_in(0), 0);
        assert_eq!(longest_in(u32::MAX), 32);
        assert_eq!(longest_in(0b1011_0111), 3);
    }

    /// The free units' warnings alone (a run long enough throughout).
    fn free(alarm: &mut Alarm, free: u32) -> Option<Change> {
        let [change, run] = alarm.sample(Tally { free, longest: REARM_RUN }, 1000);
        assert_eq!(run, None);
        change
    }

    #[test]
    fn each_fall_warns_once_and_only_a_recovery_rearms() {
        let mut alarm = Alarm::default();
        assert_eq!(free(&mut alarm, 500), None);
        assert_eq!(free(&mut alarm, 99), Some(Change::Low));
        assert_eq!(free(&mut alarm, 50), None, "still the same fall");
        assert_eq!(free(&mut alarm, 120), None, "between a tenth and the rearm");
        assert_eq!(free(&mut alarm, 80), None);
        assert_eq!(free(&mut alarm, 0), Some(Change::Empty));
        assert_eq!(free(&mut alarm, 0), None);
        assert_eq!(free(&mut alarm, 1), None);
        assert_eq!(free(&mut alarm, 0), None);
        assert_eq!(free(&mut alarm, 120), None, "above a tenth, not yet back");
        assert_eq!(free(&mut alarm, 0), None, "the same fall: no second warning");
        assert_eq!(free(&mut alarm, 150), Some(Change::Recovered));
        assert_eq!(free(&mut alarm, 99), Some(Change::Low), "a new fall");
        assert_eq!(free(&mut alarm, 0), Some(Change::Empty));
        // Straight to none: one warning, the empty one.
        let mut alarm = Alarm::default();
        assert_eq!(free(&mut alarm, 0), Some(Change::Empty));
        assert_eq!(free(&mut alarm, 120), None);
        assert_eq!(free(&mut alarm, 0), None);
        assert_eq!(free(&mut alarm, 150), Some(Change::Recovered));
        assert_eq!(free(&mut alarm, 0), Some(Change::Empty));
    }

    #[test]
    fn a_short_longest_run_warns_once_a_fall_with_units_still_free() {
        let mut alarm = Alarm::default();
        let units = 1_000_000;
        let at = |alarm: &mut Alarm, longest| alarm.sample(Tally { free: 500_000, longest }, units);
        assert_eq!(at(&mut alarm, SHORT_RUN), [None, None]);
        assert_eq!(at(&mut alarm, SHORT_RUN - 1), [None, Some(Change::Short)], "half the heap free");
        assert_eq!(at(&mut alarm, 10), [None, None]);
        assert_eq!(at(&mut alarm, REARM_RUN - 1), [None, None]);
        assert_eq!(at(&mut alarm, SHORT_RUN - 1), [None, None], "the same fall");
        assert_eq!(at(&mut alarm, REARM_RUN), [None, Some(Change::Long)]);
        assert_eq!(at(&mut alarm, 0), [None, Some(Change::Short)]);
        // Both at once, the free units' first.
        let mut alarm = Alarm::default();
        assert_eq!(alarm.sample(Tally { free: 0, longest: 0 }, units), [Some(Change::Empty), Some(Change::Short)]);
    }

    #[test]
    fn globals_that_are_not_a_made_bitmap_are_refused() {
        let good = Globals { made: true, heap_bytes: 18 << 20, words_at: 0x1000, words: 36_864, units: 1_179_648 };
        assert!(plausible(&good));
        for bad in [
            Globals { made: false, ..good },
            Globals { words_at: 0, ..good },
            Globals { words_at: 0x1002, ..good },
            Globals { units: 0, words: 0, ..good },
            Globals { words: 36_865, ..good },
            Globals { heap_bytes: (18 << 20) - 16, ..good },
            Globals { heap_bytes: 0, ..good },
            Globals { heap_bytes: 1 << 40, units: 1 << 31, words: 1 << 26, ..good },
        ] {
            assert!(!plausible(&bad), "{bad:?}");
        }
    }

    /// The cost of one count as the watch makes it: the copy through the
    /// kernel and the tally, for an 18 MiB heap (36,864 words, 144 KiB of
    /// bitmap) and, as a bound, for a bitmap of 18 MiB itself. Printed with
    /// `--nocapture`; the bounds only catch a count gone wrong by orders of
    /// magnitude, in a debug build.
    #[test]
    fn a_count_is_cheap() {
        for (what, units) in [("an 18 MiB heap", (18u32 << 20) / 16), ("an 18 MiB bitmap", 18u32 << 23)] {
            let words = units.div_ceil(32) as usize;
            // Words all free, all used and mixed, as a heap in use has them;
            // the mixed ones in runs of varied length.
            let source: Vec<u32> = (0..words as u32)
                .map(|i| {
                    let h = i.wrapping_mul(0x9E37_79B9);
                    match h >> 30 {
                        0 => u32::MAX,
                        1 => 0,
                        _ => h.rotate_left(i % 13) & 0xFFFF_0FF0,
                    }
                })
                .collect();
            let mut copied = vec![0u32; words];
            let passes = if words > 1 << 20 { 5 } else { 200 };
            let (mut copying, mut counting) = (Duration::ZERO, Duration::ZERO);
            let mut last = None;
            for _ in 0..passes {
                let began = Instant::now();
                if cfg!(windows) {
                    assert!(copy(source.as_ptr() as usize, &mut copied));
                } else {
                    copied.copy_from_slice(&source);
                }
                let copied_at = Instant::now();
                last = Some(tally(std::hint::black_box(&copied), units));
                counting += copied_at.elapsed();
                copying += copied_at - began;
            }
            let each = (copying + counting) / passes;
            let expect: u32 = source.iter().map(|w| w.count_ones()).sum();
            assert_eq!(last.map(|t| t.free), Some(expect));
            println!(
                "constant heap count, {what} ({words} words): {} us a count ({} us the copy, {} us the tally)",
                each.as_micros(),
                (copying / passes).as_micros(),
                (counting / passes).as_micros()
            );
            let bound = if words > 1 << 20 { Duration::from_secs(2) } else { Duration::from_millis(50) };
            assert!(each < bound, "{what}: {each:?} a count");
        }
    }
}
