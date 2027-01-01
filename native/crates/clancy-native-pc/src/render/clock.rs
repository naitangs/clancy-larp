//! The card's time of our lists, by what they do (`CLANCY_NATIVE_RENDER_TIMES`: 1 by programs of dispatches and by targets of draws, 2 by programs of
//! draws too). `CLANCY_NATIVE_RENDER_TIMES_NAMED=<n>`: so many kinds are named.
//!
//! Without the variable a few frames in some minutes are looked at ([`EVERY`], [`LOOKED_AT`]), and the log has a line of each time: a player's frames that
//! take longer after an hour can be held against those before. A few are looked at as well once frames stay slow ([`SLOW`]): a PC with half a frame a
//! second never came to the next time. Between them there are no timestamps. (`CLANCY_NATIVE_RENDER_TIMES=0`: none at all.)
//!
//! A list takes a timestamp of the card's wherever the kind of its work changes, and one at its end. When the card is through with it
//! ([`super::submit`] knows), the time between two of them is added to what the work was. Nothing waits for a timestamp. Work of two kinds that
//! overlaps on the card counts for the later one, and a queue's time holds whatever the other queue's work took from it.
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;

use super::recorder::Open;
use crate::d3d::err;

/// Timestamps of a list at most: what comes behind the last but one counts for the kind before. (The longest lists change their kind of work 890 times.
/// With 512, the light and the reflections of such a list counted for whichever program was the 511th.)
const MARKS: usize = 2048;
/// Lists that have some, by their number.
const LISTS: usize = 2048;
/// Kinds a report names, on the graphics queue and on the compute queue.
const NAMED: [usize; 2] = [36, 14];

/// Without the variable: from so many frames so many are looked at, and the line comes so many later, when the card is through with them. (Lists are
/// recorded ahead of the frame that ends, so of the first and the last one only a part is: with more of them that matters less.)
const EVERY: u64 = 3600;
const LOOKED_AT: u64 = 8;
const LATER: u64 = 12;
/// So many frames in a row of at least this length are looked at too, and then none for that reason for so long. (One of a second or more counts for
/// four: nobody waits for twenty of those.)
const SLOW: Duration = Duration::from_millis(150);
const CRAWLS: Duration = Duration::from_secs(1);
const IN_A_ROW: u32 = 20;
const REST: Duration = Duration::from_secs(300);
/// The same three for that. (Room for the longest lists here too: 4 MiB with the lists' number.)
const MARKS_THEN: usize = 1024;
const LISTS_THEN: usize = 512;
const NAMED_THEN: [usize; 2] = [16, 6];

/// The end of a list: what goes back to its layout between lists.
pub(crate) const HOME: u64 = 1;
pub(crate) const COPIES: u64 = 2;
pub(crate) const CLEARS: u64 = 3;
pub(crate) const ASIDE: u64 = 4;
pub(crate) const STRUCTURES: u64 = 5;
pub(crate) const ROWS: u64 = 6;

pub(crate) struct Clock {
    heap: ID3D12QueryHeap,
    answers: ID3D12Resource,
    /// The answers, for the processor.
    seen: usize,
    /// As [`MARKS`], [`LISTS`] and [`NAMED`].
    marks: usize,
    lists: usize,
    named: [usize; 2],
    /// Ticks of a millisecond.
    rate: f64,
    sums: Mutex<Sums>,
    names: Mutex<HashMap<u64, String>>,
}

/// Since the last report.
#[derive(Default)]
struct Sums {
    frames: u64,
    queues: [Queue; 2],
    /// Ticks and stretches of a kind, by queue.
    kinds: HashMap<(usize, u64), (u64, u64)>,
    /// Lists beyond [`LISTS`].
    without: u64,
}

#[derive(Default, Clone, Copy)]
struct Queue {
    first: u64,
    last: u64,
    busy: u64,
    lists: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Clock {
    fn new(device: &ID3D12Device, (marks_of, lists, named): (usize, usize, [usize; 2])) -> Result<Clock, String> {
        let count = (marks_of * lists) as u32;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let desc = super::space::buffer_desc(u64::from(count) * 8, D3D12_RESOURCE_FLAG_NONE);
        // SAFETY: plain creations; the descriptions live for the calls. The buffer stays mapped as long as it lives.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).map_err(err("a queue to ask"))?;
            let rate = queue.GetTimestampFrequency().map_err(err("the card's clock"))? as f64 / 1000.0;
            let mut marks: Option<ID3D12QueryHeap> = None;
            let of = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: count, NodeMask: 0 };
            device.CreateQueryHeap(&of, &mut marks).map_err(err("timestamps"))?;
            let mut answers: Option<ID3D12Resource> = None;
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut answers)
                .map_err(err("room for timestamps"))?;
            let (heap, answers) = (marks.ok_or("no timestamps")?, answers.ok_or("no room for timestamps")?);
            let mut seen = std::ptr::null_mut();
            answers.Map(0, None, Some(&mut seen)).map_err(err("timestamps for the processor"))?;
            Ok(Clock { heap, answers, seen: seen as usize, marks: marks_of, lists, named, rate, sums: Mutex::default(), names: Mutex::default() })
        }
    }

    /// What is recorded from here on is work of this kind; `name` says what that is, the first time.
    pub(crate) fn mark(&self, open: &mut Open, kind: u64, name: impl FnOnce() -> String) {
        if open.number >= self.lists || open.marks.len() >= self.marks - 1 || open.marks.last() == Some(&kind) {
            return;
        }
        // SAFETY: a list that is open; a place of its own in the heap.
        unsafe { open.list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, (open.number * self.marks + open.marks.len()) as u32) };
        open.marks.push(kind);
        lock(&self.names).entry(kind).or_insert_with(name);
    }

    /// The list is closed next.
    pub(crate) fn close(&self, open: &mut Open) {
        if open.marks.is_empty() {
            return;
        }
        let first = (open.number * self.marks) as u32;
        let count = open.marks.len() as u32;
        // SAFETY: as above; the answers have a place for each.
        unsafe {
            open.list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, first + count);
            open.list.ResolveQueryData(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, first, count + 1, &self.answers, u64::from(first) * 8);
        }
    }

    /// The card is through with list `number`, which ran on `queue` behind those that were told of before.
    pub(crate) fn landed(&self, queue: usize, number: usize, marks: &[u64]) {
        let mut s = lock(&self.sums);
        if number >= self.lists || marks.is_empty() {
            s.without += 1;
            return;
        }
        // SAFETY: the answers of this list, which the card has written: its list is through, and is not used again before this call is.
        let at = unsafe { std::slice::from_raw_parts((self.seen as *const u64).add(number * self.marks), marks.len() + 1) };
        for (i, &kind) in marks.iter().enumerate() {
            let k = s.kinds.entry((queue, kind)).or_default();
            k.0 += at[i + 1].saturating_sub(at[i]);
            k.1 += 1;
        }
        let q = &mut s.queues[queue];
        let (from, to) = (at[0], at[marks.len()]);
        if q.lists == 0 {
            (q.first, q.last) = (from, from);
        }
        q.lists += 1;
        q.busy += to.saturating_sub(from.max(q.last));
        q.last = q.last.max(to);
    }

    fn frame(&self) {
        lock(&self.sums).frames += 1;
    }

    /// What was looked at is over and done with: neither its sums nor its names (textures get other numbers) are for the next time.
    fn brief(&self) -> String {
        super::crawl::took(self.worked());
        let line = self.line();
        lock(&self.names).clear();
        line
    }

    /// How many milliseconds of a frame the card worked on the graphics queue, since the last report.
    fn worked(&self) -> f64 {
        let s = lock(&self.sums);
        s.queues[0].busy as f64 / self.rate / s.frames.max(1) as f64
    }

    /// The time since the last report, per frame.
    pub(crate) fn line(&self) -> String {
        let s = std::mem::take(&mut *lock(&self.sums));
        let names = lock(&self.names);
        let frames = s.frames.max(1) as f64;
        let ms = |ticks: u64| ticks as f64 / self.rate / frames;
        let mut text = format!("the card's time per frame over {} frames ({} lists had no clock):", s.frames, s.without);
        for (n, q) in s.queues.iter().enumerate() {
            let mut kinds: Vec<(u64, u64, u64)> = s.kinds.iter().filter(|((of, _), _)| *of == n).map(|((_, k), (t, c))| (*t, *c, *k)).collect();
            kinds.sort_by_key(|k| std::cmp::Reverse(k.0));
            let shown = kinds.len().min(self.named[n]);
            text.push_str(&format!(
                " the {} queue worked {:.2} ms of {:.2} in {:.0} lists, {:.2} ms of it in {} kinds more than these:",
                ["graphics", "compute"][n],
                ms(q.busy),
                ms(q.last - q.first),
                q.lists as f64 / frames,
                ms(kinds[shown..].iter().map(|k| k.0).sum()),
                kinds.len() - shown,
            ));
            for (ticks, count, kind) in &kinds[..shown] {
                let name = names.get(kind).map_or("?", |n| n.as_str());
                text.push_str(&format!(" | {:.3} ms ({:.1}x) {name}", ms(*ticks), *count as f64 / frames));
            }
            text.push(';');
        }
        text
    }
}

// SAFETY: D3D12 objects are free-threaded; a list's place among the answers is its own.
unsafe impl Send for Clock {}
// SAFETY: as above.
unsafe impl Sync for Clock {}

static CLOCK: OnceLock<Option<Clock>> = OnceLock::new();
/// What is recorded now gets timestamps.
static ON: AtomicBool = AtomicBool::new(false);

thread_local! {
    static OWN: RefCell<Option<(&'static Clock, Open)>> = const { RefCell::new(None) };
}

/// Runs `f`, which records a list of our own into `open`: what it does counts by its parts ([`part`]).
pub(crate) fn parts(clock: Option<&'static Clock>, open: &mut Open, f: impl FnOnce()) {
    let Some(clock) = clock else { return f() };
    let lent = Open { list: open.list.clone(), number: open.number, name: open.name, marks: std::mem::take(&mut open.marks), crumbs: Vec::new(), stood: Default::default() };
    OWN.set(Some((clock, lent)));
    f();
    open.marks = OWN.take().map_or_else(Vec::new, |(_, lent)| lent.marks);
}

/// What this thread records from here on into a list of our own is this part of it. (Anywhere else it says nothing.)
pub(crate) fn part(name: &'static str) {
    OWN.with_borrow_mut(|own| {
        if let Some((clock, open)) = own {
            let kind = name.bytes().fold(0xcbf2_9ce4_8422_2325, |sum: u64, b| (sum ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
            clock.mark(open, kind, || format!("our own: {name}"));
        }
    });
}

fn variable() -> Option<u32> {
    static WANTED: OnceLock<Option<u32>> = OnceLock::new();
    *WANTED.get_or_init(|| std::env::var("CLANCY_NATIVE_RENDER_TIMES").ok().and_then(|v| v.trim().parse().ok()))
}

/// 0: no clock is wanted for all frames.
pub(crate) fn wanted() -> u32 {
    variable().unwrap_or(0)
}

/// Starts the clock, for all frames or for a few of them.
pub(crate) fn start(device: &ID3D12Device) {
    CLOCK.get_or_init(|| {
        let size = match variable() {
            None => (MARKS_THEN, LISTS_THEN, NAMED_THEN),
            Some(0) => return None,
            Some(_) => {
                let named = std::env::var("CLANCY_NATIVE_RENDER_TIMES_NAMED").ok().and_then(|n| n.trim().parse().ok());
                (MARKS, LISTS, named.map_or(NAMED, |n| [n; 2]))
            }
        };
        let clock = Clock::new(device, size).inspect_err(|why| tracing::warn!(why, "PC renderer: no clock of the card's")).ok()?;
        ON.store(wanted() > 0, Relaxed);
        Some(clock)
    });
}

/// The clock, if what is recorded now gets timestamps.
#[inline]
pub(crate) fn running() -> Option<&'static Clock> {
    if ON.load(Relaxed) { there() } else { None }
}

fn there() -> Option<&'static Clock> {
    CLOCK.get()?.as_ref()
}

/// The list is closed next. (The frames that are looked at may be over since it was begun.)
pub(crate) fn closes(open: &mut Open) {
    if !open.marks.is_empty()
        && let Some(clock) = there()
    {
        clock.close(open);
    }
}

/// See [`Clock::landed`].
#[inline]
pub(crate) fn landed(queue: usize, number: usize, marks: &[u64]) {
    if (!marks.is_empty() || wanted() > 0)
        && let Some(clock) = there()
    {
        clock.landed(queue, number, marks);
    }
}

/// What happens at the end of a frame when only a few are looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    Nothing,
    Begins,
    /// It was one of them; `true`: the last.
    Seen(bool),
    Says,
}

/// Which frames are looked at.
struct Looks {
    frame: u64,
    /// The frame the look that is under way began with.
    from: Option<u64>,
    /// Slow frames in a row up to now.
    slow: u32,
    /// None is begun for slow frames until this is over.
    rest: Duration,
}

impl Looks {
    const NEW: Looks = Looks { frame: 0, from: None, slow: 0, rest: Duration::ZERO };

    /// A frame is over that took so long.
    fn then(&mut self, took: Duration) -> Then {
        let frame = self.frame;
        self.frame += 1;
        self.rest = self.rest.saturating_sub(took);
        self.slow = if took >= SLOW { self.slow.saturating_add(if took >= CRAWLS { 4 } else { 1 }) } else { 0 };
        if let Some(from) = self.from {
            return match frame - from {
                n if n <= LOOKED_AT => Then::Seen(n == LOOKED_AT),
                n if n < LOOKED_AT + LATER => Then::Nothing,
                _ => {
                    self.from = None;
                    Then::Says
                }
            };
        }
        let slow = self.slow >= IN_A_ROW && self.rest.is_zero();
        if slow {
            self.rest = REST;
        }
        // (None of the others in the first minutes: the game loads.)
        if slow || frame >= EVERY && frame.is_multiple_of(EVERY) {
            self.from = Some(frame);
            return Then::Begins;
        }
        Then::Nothing
    }
}

/// A frame is over. A line for the log, if frames were looked at and the card is through with them.
pub(crate) fn frame() -> Option<String> {
    static LOOKS: Mutex<(Looks, Option<Instant>)> = Mutex::new((Looks::NEW, None));
    let clock = there()?;
    if wanted() > 0 {
        clock.frame();
        return None;
    }
    let then = {
        let (looks, before) = &mut *lock(&LOOKS);
        let now = Instant::now();
        looks.then(before.replace(now).map_or(Duration::ZERO, |before| now - before))
    };
    match then {
        Then::Nothing => {}
        Then::Begins => ON.store(true, Relaxed),
        Then::Seen(last) => {
            clock.frame();
            if last {
                ON.store(false, Relaxed);
            }
        }
        Then::Says => return Some(clock.brief()),
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::testgpu::Gpu;
    use super::*;
    use windows::core::Interface;

    /// Lists with work of two kinds: each has its time, the queue's is no more than from the first list's beginning to the last one's end, and a report
    /// begins anew.
    #[test]
    fn a_list_says_how_long_the_card_took_for_each_kind_of_work() {
        let Some(gpu) = Gpu::get() else { return };
        let clock = Clock::new(&gpu.device, (MARKS, LISTS, NAMED)).expect("a clock");
        let bytes = 32 << 20;
        let made = |n: u8| super::super::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, bytes, [D3D12_RESOURCE_FLAG_NONE; 2][usize::from(n)]);
        let (from, to) = (made(0), made(1));
        for number in [3usize, 7] {
            let mut marks = Vec::new();
            gpu.run(|list| {
                let mut open = Open { list: list.cast().unwrap(), number, name: 0, marks: Vec::new(), crumbs: Vec::new(), stood: Default::default() };
                clock.mark(&mut open, 11, || "a large copy".into());
                // SAFETY: buffers of this size; nobody else uses them.
                unsafe { open.list.CopyBufferRegion(&to, 0, &from, 0, bytes) };
                clock.mark(&mut open, 11, || unreachable!("it is the same kind"));
                clock.mark(&mut open, 12, || "a small one".into());
                // SAFETY: as above.
                unsafe { open.list.CopyBufferRegion(&to, 0, &from, 0, 256) };
                clock.close(&mut open);
                marks = open.marks;
            });
            assert_eq!(marks, [11, 12]);
            clock.landed(0, number, &marks);
        }
        clock.landed(1, LISTS, &[11]);
        (0..2).for_each(|_| clock.frame());
        {
            let s = lock(&clock.sums);
            let (large, small, q) = (s.kinds[&(0, 11)], s.kinds[&(0, 12)], s.queues[0]);
            assert_eq!((large.1, small.1, q.lists, s.without), (2, 2, 2, 1));
            assert!(large.0 > small.0, "{large:?} {small:?}");
            assert!(q.busy >= large.0 && q.busy <= q.last - q.first, "{} of {}", q.busy, q.last - q.first);
        }
        let line = clock.line();
        assert!(line.contains("over 2 frames") && line.contains("a large copy") && line.contains("a small one"), "{line}");
        assert!(clock.line().contains("over 0 frames") && lock(&clock.sums).kinds.is_empty());
        assert!(!lock(&clock.names).is_empty());
        clock.brief();
        assert!(lock(&clock.names).is_empty());
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    #[test]
    fn a_few_frames_are_looked_at_now_and_then_and_never_the_first() {
        let mut looks = Looks::NEW;
        let all: Vec<(u64, Then)> = (0..3 * EVERY).map(|n| (n, looks.then(Duration::from_millis(16)))).filter(|(_, t)| *t != Then::Nothing).collect();
        let one = |from: u64| {
            let seen = (1..=LOOKED_AT).map(move |n| (from + n, Then::Seen(n == LOOKED_AT)));
            std::iter::once((from, Then::Begins)).chain(seen).chain([(from + LOOKED_AT + LATER, Then::Says)])
        };
        assert_eq!(all, one(EVERY).chain(one(2 * EVERY)).collect::<Vec<_>>());
    }

    #[test]
    fn frames_that_stay_slow_are_looked_at_too_and_not_again_at_once() {
        let mut looks = Looks::NEW;
        let mut begun = |ms: &[u64]| ms.iter().map(|&ms| looks.then(Duration::from_millis(ms))).filter(|t| *t == Then::Begins).count();
        // A few long ones among others say nothing, however long.
        assert_eq!(begun(&[16, 900, 900, 16, 900, 16].repeat(50)), 0);
        assert_eq!(begun(&[900; 19]), 0);
        assert_eq!(begun(&[900; 1]), 1);
        assert_eq!(begun(&[1500; 199]), 0);
        assert_eq!(begun(&[1500; 1]), 1);
        // Five of a second and more are enough.
        let mut looks = Looks::NEW;
        assert_eq!((0..5).map(|_| looks.then(Duration::from_millis(1900))).position(|t| t == Then::Begins), Some(4));
    }

    #[test]
    fn a_look_at_slow_frames_ends_as_the_others_do() {
        let mut looks = Looks::NEW;
        let of: Vec<Then> = (0..60).map(|_| looks.then(SLOW)).filter(|t| *t != Then::Nothing).collect();
        assert_eq!(of.len() as u64, LOOKED_AT + 2);
        assert_eq!((of[0], of[LOOKED_AT as usize], of[LOOKED_AT as usize + 1]), (Then::Begins, Then::Seen(true), Then::Says));
    }

    /// A list that was not begun with a mark, one with more kinds than there is room for, and one of a number beyond the room, for a few frames alone.
    #[test]
    fn the_small_clock_keeps_to_its_room() {
        let Some(gpu) = Gpu::get() else { return };
        let clock = Clock::new(&gpu.device, (4, 8, [1, 1])).expect("a clock");
        let mut all = Vec::new();
        for (number, kinds) in [(0usize, 0u64), (7, 9), (8, 2)] {
            gpu.run(|list| {
                let mut open = Open { list: list.cast().unwrap(), number, name: 0, marks: Vec::new(), crumbs: Vec::new(), stood: Default::default() };
                (0..kinds).for_each(|kind| clock.mark(&mut open, kind, || format!("kind {kind}")));
                clock.close(&mut open);
                all.push((number, open.marks));
            });
        }
        assert_eq!(all, [(0, vec![]), (7, vec![0, 1, 2]), (8, vec![])]);
        all.iter().filter(|(_, marks)| !marks.is_empty()).for_each(|(number, marks)| clock.landed(0, *number, marks));
        clock.frame();
        let line = clock.brief();
        assert!(line.contains("in 2 kinds more than these") && line.contains("kind "), "{line}");
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    /// What the timestamps cost the card: 4000 small copies with one between any two, and without.
    #[test]
    #[ignore = "a measurement"]
    fn what_marks_cost() {
        let Some(gpu) = Gpu::get() else { return };
        let clock = Clock::new(&gpu.device, (8192, 4, NAMED)).expect("a clock");
        let made = || super::super::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 1 << 20, D3D12_RESOURCE_FLAG_NONE);
        let (from, to) = (made(), made());
        let mut took = [Vec::new(), Vec::new()];
        for round in 0..40 {
            let with = round % 2;
            let mut marks = Vec::new();
            gpu.run(|list| {
                let mut open = Open { list: list.cast().unwrap(), number: with, name: 0, marks: Vec::new(), crumbs: Vec::new(), stood: Default::default() };
                clock.mark(&mut open, 1000, String::new);
                for i in 0..4000u64 {
                    if with == 1 {
                        clock.mark(&mut open, i % 2, String::new);
                    }
                    // SAFETY: buffers of this size; nobody else uses them.
                    unsafe { open.list.CopyBufferRegion(&to, i % 1024 * 256, &from, i % 1024 * 256, 256) };
                }
                clock.close(&mut open);
                marks = open.marks;
            });
            clock.landed(with, with, &marks);
            let q = std::mem::take(&mut *lock(&clock.sums)).queues[with];
            took[with].push(q.busy as f64 / clock.rate);
        }
        took.iter_mut().for_each(|t| t.sort_by(f64::total_cmp));
        println!("4000 copies: {:.3} ms, with a timestamp before each {:.3} ms", took[0][10], took[1][10]);
    }

    #[test]
    fn a_list_as_long_as_the_longest_has_a_time_for_every_kind() {
        let Some(gpu) = Gpu::get() else { return };
        let clock = Clock::new(&gpu.device, (MARKS, 8, NAMED)).expect("a clock");
        let mut marks = Vec::new();
        gpu.run(|list| {
            let mut open = Open { list: list.cast().unwrap(), number: 1, name: 0, marks: Vec::new(), crumbs: Vec::new(), stood: Default::default() };
            (0..900).for_each(|kind| clock.mark(&mut open, kind, || "one of many".into()));
            clock.close(&mut open);
            marks = open.marks;
        });
        clock.landed(0, 1, &marks);
        assert_eq!((marks.len(), lock(&clock.sums).kinds.len()), (900, 900));
        assert!(gpu.complaints().is_empty(), "{:?}", gpu.complaints());
    }

    #[test]
    fn a_list_of_our_own_says_what_its_parts_are() {
        let Some(gpu) = Gpu::get() else { return };
        let clock: &'static Clock = Box::leak(Box::new(Clock::new(&gpu.device, (MARKS, 8, NAMED)).expect("a clock")));
        let mut marks = Vec::new();
        gpu.run(|list| {
            let mut open = Open { list: list.cast().unwrap(), number: 5, name: 0, marks: Vec::new(), crumbs: Vec::new(), stood: Default::default() };
            clock.mark(&mut open, ASIDE, || "lists of our own".into());
            parts(Some(clock), &mut open, || ["one", "another", "another"].into_iter().for_each(part));
            part("nobody's");
            parts(None, &mut open, || part("without a clock"));
            clock.close(&mut open);
            marks = open.marks;
        });
        let names = lock(&clock.names);
        assert_eq!(marks.iter().map(|m| names[m].as_str()).collect::<Vec<_>>(), ["lists of our own", "our own: one", "our own: another"]);
        assert_eq!(names.len(), 3);
        drop(names);
        assert!(gpu.complaints().is_empty(), "{:?}", gpu.complaints());
    }
}
