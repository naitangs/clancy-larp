//! What our threads are waiting for when the title stops making frames.
//!
//! Each thread that waits at one of our locks or conditions notes what it
//! waits for in a slot of its own ([`doing`]: a word, an address or number,
//! and since when), and puts back what it noted before when the wait ends.
//! The noting is a few atomic stores, made only where a thread is about to
//! block (a lock found held, a condition waited on), so it costs nothing
//! on the paths that do not wait.
//!
//! A thread of ours ([`start`]) looks at the frame count once a second.
//! When no frame has begun for `CLANCY_STALL_S` seconds (20 by default; 0
//! turns it off) it says, once per stall, every slot that is not idle: the
//! thread (its id and name), what it waits for, where, and for how long;
//! and the state of the locks it can look at without waiting (the guards'
//! and the journal's: held or free, and the thread that last took each).
//! One run stopped for 4 min 30 s with nothing said; this says who waits for
//! whom.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// What a thread is doing, as noted in its slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub(crate) enum Doing {
    /// Nothing noted (running, or never waited).
    Nothing = 0,
    /// A kept thread with nothing to do (`crate::shadow`'s wide refresh).
    Idle,
    /// Waiting for the guards' lock (`crate::watch`).
    GuardsLock,
    /// Waiting for the write-watch journal's lock.
    JournalLock,
    /// Waiting to read title memory in place while the runtime changes its
    /// mapping (argument: the address).
    ReadingWait,
    /// The runtime waiting to change title memory's mapping until reads in
    /// place end (argument: the address).
    ChangeWait,
    /// Our handler of a write to a guarded block (argument: the address).
    Handler,
    /// Waiting for the card (a fence).
    CardWait,
    /// Waiting for the line of submissions sent ahead to move (a flight
    /// landed, joined, or the relay moved).
    LineWait,
    /// Waiting for the other threads' jobs of a wide refresh.
    WideWait,
    /// Waiting for a pipeline another thread makes.
    PipelineWait,
    /// Making a pipeline on this thread (a draw or dispatch waits for it).
    PipelineMake,
}

impl Doing {
    fn from(n: u32) -> Doing {
        const ALL: [Doing; 12] = [
            Doing::Nothing,
            Doing::Idle,
            Doing::GuardsLock,
            Doing::JournalLock,
            Doing::ReadingWait,
            Doing::ChangeWait,
            Doing::Handler,
            Doing::CardWait,
            Doing::LineWait,
            Doing::WideWait,
            Doing::PipelineWait,
            Doing::PipelineMake,
        ];
        ALL.get(n as usize).copied().unwrap_or(Doing::Nothing)
    }
}

/// Threads with a slot at most; later ones note nothing.
const SLOTS: usize = 256;

/// A cache line of its own: only its thread writes it, and a slot shared
/// a line with two others before (each store of one thread took the line
/// from the others).
#[repr(align(64))]
struct Slot {
    /// The thread's id (0: free).
    thread: AtomicU32,
    what: AtomicU32,
    arg: AtomicU64,
    /// Milliseconds since the process's clock began, as [`COARSE`] had it.
    since: AtomicU64,
    /// Notes made ([`doing`]) and locks taken ([`took`]) by the thread
    /// (diagnostics; only the thread itself counts, with a plain store).
    #[cfg(feature = "diagnostics")]
    counts: [AtomicU64; 2],
}

static SLOT: [Slot; SLOTS] = [const {
    Slot {
        thread: AtomicU32::new(0),
        what: AtomicU32::new(0),
        arg: AtomicU64::new(0),
        since: AtomicU64::new(0),
        #[cfg(feature = "diagnostics")]
        counts: [const { AtomicU64::new(0) }; 2],
    }
}; SLOTS];

/// The process's clock in milliseconds ([`now_ms`]) as the thread that
/// watches for stalls last read it (every 100 ms): what a note stores,
/// with no clock read of its own. One run: 8,346 notes and 26,239 locks
/// taken a frame, each with a read of the clock.
static COARSE: AtomicU64 = AtomicU64::new(0);

/// [`COARSE`], or the clock itself while nothing keeps it (the watching
/// thread not started, or `CLANCY_STALL_S=0`).
fn coarse() -> u64 {
    match COARSE.load(Relaxed) {
        0 => now_ms(),
        at => at,
    }
}
static TAKEN: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// This thread's slot (`u32::MAX`: none yet; `SLOTS`: none left).
    static MINE: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
}

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

fn slot() -> Option<&'static Slot> {
    let i = MINE.try_with(|m| {
        if m.get() == u32::MAX {
            let i = TAKEN.fetch_add(1, Relaxed).min(SLOTS as u32);
            if (i as usize) < SLOTS {
                SLOT[i as usize].thread.store(thread_id(), Relaxed);
            }
            m.set(i);
        }
        m.get()
    });
    i.ok().and_then(|i| SLOT.get(i as usize))
}

/// What [`doing`] returns: puts the slot back as it was when dropped.
pub(crate) struct Noted {
    before: Option<(u32, u64, u64)>,
    /// The profiler's zone of it (`clancy_tracy`).
    #[allow(dead_code)]
    zone: clancy_tracy::Zone,
}

/// The profiler's zone of `what`.
fn zone(what: Doing) -> clancy_tracy::Zone {
    use clancy_tracy::location as at;
    if !clancy_tracy::connected() {
        return clancy_tracy::Zone::off();
    }
    clancy_tracy::Zone::at(match what {
        Doing::Nothing => return clancy_tracy::Zone::off(),
        Doing::Idle => at!("idle"),
        Doing::GuardsLock => at!("wait: the guards' lock"),
        Doing::JournalLock => at!("wait: the write-watch journal's lock"),
        Doing::ReadingWait => at!("wait: reading in place while the mapping changes"),
        Doing::ChangeWait => at!("wait: a mapping change until reads in place end"),
        Doing::Handler => at!("guard fault: a write to a guarded block"),
        Doing::CardWait => at!("wait: the card (a fence)"),
        Doing::LineWait => at!("wait: the line of flights"),
        Doing::WideWait => at!("wait: the other threads' refresh jobs"),
        Doing::PipelineWait => at!("pipeline: wait for another thread's"),
        Doing::PipelineMake => at!("pipeline: make here"),
    })
}

impl Drop for Noted {
    fn drop(&mut self) {
        if let (Some((what, arg, since)), Some(s)) = (self.before, slot()) {
            s.what.store(what, Relaxed);
            s.arg.store(arg, Relaxed);
            s.since.store(since, Relaxed);
        }
    }
}

/// Notes in this thread's slot that it is doing `what` (at `arg`) until
/// what this returns is dropped: plain stores into the thread's own cache
/// line, the time from [`COARSE`].
pub(crate) fn doing(what: Doing, arg: u64) -> Noted {
    let zone = zone(what);
    let Some(s) = slot() else {
        return Noted { before: None, zone };
    };
    #[cfg(feature = "diagnostics")]
    s.counts[0].store(s.counts[0].load(Relaxed) + 1, Relaxed);
    let before = (s.what.load(Relaxed), s.arg.load(Relaxed), s.since.load(Relaxed));
    s.arg.store(arg, Relaxed);
    s.since.store(coarse(), Relaxed);
    s.what.store(what as u32, Relaxed);
    Noted { before: Some(before), zone }
}

/// Diagnostics: notes made ([`doing`]) and locks taken ([`took`]) since
/// the last call, all threads: summed from the slots.
#[cfg(feature = "diagnostics")]
pub(crate) fn notes() -> [u64; 2] {
    static LAST: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    let taken = (TAKEN.load(Relaxed) as usize).min(SLOTS);
    std::array::from_fn(|i| {
        let all: u64 = SLOT[..taken].iter().map(|s| s.counts[i].load(Relaxed)).sum();
        all.saturating_sub(LAST[i].swap(all, Relaxed))
    })
}

/// The thread that last took a lock of [`crate::watch`] (0 the guards', 1
/// the journal's), and when ([`COARSE`]).
pub(crate) static TAKER: [[AtomicU64; 2]; 2] = [const { [const { AtomicU64::new(0) }; 2] }; 2];

/// This thread took lock `which` of [`TAKER`]. Stored only where it
/// changes: a thread that takes the lock again and again within the same
/// tenth of a second reads the line and leaves it shared.
pub(crate) fn took(which: usize) {
    #[cfg(feature = "diagnostics")]
    if let Some(s) = slot() {
        s.counts[1].store(s.counts[1].load(Relaxed) + 1, Relaxed);
    }
    let (thread, at) = (u64::from(thread_id()), coarse());
    if TAKER[which][0].load(Relaxed) != thread {
        TAKER[which][0].store(thread, Relaxed);
    }
    if TAKER[which][1].load(Relaxed) != at {
        TAKER[which][1].store(at, Relaxed);
    }
}

/// The seconds without a new frame after which the stall is said
/// (`CLANCY_STALL_S`, 20 by default; 0: never).
fn after_s() -> u64 {
    static S: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *S.get_or_init(|| parse_stall_s(std::env::var("CLANCY_STALL_S").ok().as_deref()))
}

/// The stacks' reason at the `said`-th report of one stall: the first report
/// and the second, so a stall that ends before three times `CLANCY_STALL_S` -
/// a tester's 20.7 s gap on a 20 s threshold, whose submitting thread sat
/// between submissions while a DirectStorage thread held the guards' lock -
/// still dumps every thread's stack, which names the waiter behind the lock
/// and not only the victim. [`stacks`] keeps it once per run either way.
fn stack_reason(said: u32) -> Option<&'static str> {
    match said {
        1 => Some("no frame for a while"),
        2 => Some("still no frame"),
        _ => None,
    }
}

/// `CLANCY_STALL_S`'s value in seconds, 20 when unset or not a number.
/// Trimmed like the other env numbers: `set CLANCY_STALL_S=0 && ...` in
/// cmd keeps the space, and a padded `0` must still turn the watcher off.
fn parse_stall_s(value: Option<&str>) -> u64 {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(20)
}

/// How long the graphics queue's fence stands still, behind what was sent to
/// it, before the title's watchdog is fed for it ([`card_stall_feeds`]): past
/// the frame times of a card that is merely busy.
const CARD_STALL_AFTER_MS: u64 = 5_000;

/// How long after the fence last moved the title's watchdog is fed at most: a
/// card that has not gone on by then is not coming back, and the watchdog's
/// 30 s then end a run whose GPU timeout was raised far (or turned off).
const CARD_STALL_MOST_MS: u64 = 60_000;

/// How long a query of the device's removal reason holds its caller before it
/// counts as a removal under way (the query takes microseconds otherwise).
const REMOVAL_PENDING_MS: u64 = 1_000;

/// How often the card is looked at, and how long each look feeds for: a look
/// that never comes back (a call into the driver that holds the thread) stops
/// the feeding within the second look's time.
const CARD_LOOK_MS: u64 = 250;
const CARD_FEED_LEASE_MS: u64 = 1_500;

/// What one look at the card found ([`CardWatch::see`]).
#[derive(Clone, Copy, Debug)]
struct CardLook {
    /// What the graphics queue's fence has reached (`u64::MAX` once the device
    /// is removed).
    done: u64,
    /// The last value signalled on it.
    sent: u64,
    /// The device was found removed: a creation found it so, or a query of
    /// its removal reason said so. Whoever found it ends the run with the
    /// removal's own report.
    removed: bool,
    /// A query of the removal reason has held its caller for
    /// [`REMOVAL_PENDING_MS`] or more: the host is taking the device away.
    removal_pending: bool,
}

/// Whether the title's watchdog is fed for the card, given what a look found
/// and how long (`still_ms`) the fence has not moved: while the fence stands
/// behind what was sent to it, or a removal is under way, from
/// [`CARD_STALL_AFTER_MS`] to [`CARD_STALL_MOST_MS`], and never once the
/// device is known removed.
fn card_stall_feeds(look: CardLook, still_ms: u64) -> bool {
    if look.removed || !(CARD_STALL_AFTER_MS..CARD_STALL_MOST_MS).contains(&still_ms) {
        return false;
    }
    look.done < look.sent || look.removal_pending
}

/// How a stall the watchdog was fed for ended ([`card_stall_end`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StallEnd {
    /// The fence moved or caught up: the card went on.
    Recovered,
    /// The device was found removed; the removal's report ends the run.
    Removed,
    /// The fence reads as reached with no removal said (a removed device's
    /// fences read so).
    ReadsReached,
    /// [`CARD_STALL_MOST_MS`] passed with the fence still.
    TimeLimit,
}

/// Why [`card_stall_feeds`] no longer feeds, given the look that stopped it.
fn card_stall_end(look: CardLook, still_ms: u64) -> StallEnd {
    if look.removed {
        StallEnd::Removed
    } else if still_ms >= CARD_STALL_MOST_MS {
        StallEnd::TimeLimit
    } else if look.done == u64::MAX {
        StallEnd::ReadsReached
    } else {
        StallEnd::Recovered
    }
}

/// What [`CardWatch::see`] makes of a look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    /// No stall being fed.
    Quiet,
    /// Feed the watchdog.
    Feed,
    /// A stall that was fed has ended, `stood_ms` after the fence last moved.
    Ended { stood_ms: u64, end: StallEnd },
}

/// The card watch's memory between looks.
struct CardWatch {
    /// The fence's value at the last look, and when it last moved.
    last_done: u64,
    moved_at: u64,
    /// Removal queries ended at the last look, and since when one has stayed
    /// begun with none ending.
    last_ended: u64,
    pending_since: Option<u64>,
    /// While a stall is fed: when the fence last moved before it.
    fed_since: Option<u64>,
}

impl CardWatch {
    fn new(at: u64) -> CardWatch {
        CardWatch { last_done: 0, moved_at: at, last_ended: 0, pending_since: None, fed_since: None }
    }

    /// A look at `at` (ms): the fence's `done` and `sent`, whether the device
    /// is known `removed`, and the removal queries `(begun, ended)` so far.
    fn see(&mut self, at: u64, done: u64, sent: u64, removed: bool, (begun, ended): (u64, u64)) -> Seen {
        // A jump to `u64::MAX` is the device going, not the card going on.
        if done != self.last_done && done != u64::MAX {
            self.last_done = done;
            self.moved_at = at;
        }
        if begun > ended {
            if ended != self.last_ended || self.pending_since.is_none() {
                self.pending_since = Some(at);
            }
        } else {
            self.pending_since = None;
        }
        self.last_ended = ended;
        let removal_pending = self.pending_since.is_some_and(|since| at.saturating_sub(since) >= REMOVAL_PENDING_MS);
        let look = CardLook { done, sent, removed, removal_pending };
        let still = at.saturating_sub(self.moved_at);
        if card_stall_feeds(look, still) {
            self.fed_since.get_or_insert(self.moved_at);
            return Seen::Feed;
        }
        match self.fed_since.take() {
            Some(since) => Seen::Ended { stood_ms: at.saturating_sub(since), end: card_stall_end(look, still) },
            None => Seen::Quiet,
        }
    }
}

/// Whether the card watch runs (`CLANCY_STALL_FEEDS`, on unless `0` / `off`).
fn stall_feeds_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::perf_flags::flag_on(std::env::var_os("CLANCY_STALL_FEEDS").as_deref());
        tracing::info!(on, "stall: the title's watchdog is fed while the card stands still (CLANCY_STALL_FEEDS)");
        on
    })
}

/// Starts, once, the thread that feeds the title's watchdog while the card
/// stands still ([`card_stall_feeds`]).
///
/// The title's watchdog was fed only by a thread of ours waiting for the card
/// (`crate::host`'s `wait_card`). In two runs on an RX 7600 the card stood
/// 13.4 and 14.6 s and then went on; the relay then stood inside the D3D12
/// runtime (a query of the device's removal reason) with the title's thread
/// waiting for it, nothing fed the watchdog, and the watchdog ended the run 30 s
/// later. A third run of the same PC stood the same way and was told "device
/// removed" 17 s after. Fed through the stall, a card that goes on leaves a
/// pause, and one that does not ends with the removal's own report.
///
/// A thread of its own, not the stall reporter's: the fence's value is read
/// (no call that waits for the device), but should a look ever hold this
/// thread the reports still come out, and the feeding, renewed at each look
/// ([`crate::pipeline::card_stall_feeds_until`]), ends within
/// [`CARD_FEED_LEASE_MS`].
fn start_card_watch() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if !stall_feeds_on() {
            return;
        }
        let spawned = std::thread::Builder::new().name("clancy-card-watch".into()).spawn(|| {
            let mut watch = CardWatch::new(crate::host::now_ms());
            let mut fed = false;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(CARD_LOOK_MS));
                let Some((done, sent)) = crate::host::graphics_fence_look() else { continue };
                let at = crate::host::now_ms();
                let removed = crate::host::lost() || crate::host::removal_seen();
                match watch.see(at, done, sent, removed, crate::host::removal_queries()) {
                    Seen::Quiet => {}
                    Seen::Feed => fed = crate::pipeline::card_stall_feeds_until(at + CARD_FEED_LEASE_MS),
                    Seen::Ended { stood_ms, end } => {
                        let how = match end {
                            StallEnd::Recovered => "the card went on",
                            StallEnd::Removed => "the device was removed (its report follows)",
                            StallEnd::ReadsReached => "the fence reads as reached with no removal said",
                            StallEnd::TimeLimit => {
                                "the card did not go on within 60 s; the watchdog is no longer fed for it"
                            }
                        };
                        tracing::warn!(
                            stood_ms,
                            recovered = end == StallEnd::Recovered,
                            watchdog_fed = fed,
                            graphics_done = done,
                            graphics_signalled = sent,
                            "card stall: the title's watchdog was fed while the card stood still; {how}"
                        );
                        fed = false;
                        // The device is gone though the runtime has not said so: report it now.
                        if end == StallEnd::ReadsReached && sent != u64::MAX {
                            crate::host::fence_reads_removed(stood_ms, sent);
                        }
                    }
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "stall: no thread to watch the card");
        }
    });
}

/// Starts the thread that watches for stalls, once, and the one that feeds the
/// title's watchdog while the card stands still ([`start_card_watch`]).
pub(crate) fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    start_card_watch();
    if after_s() == 0 {
        return;
    }
    ONCE.call_once(|| {
        COARSE.store(now_ms(), Relaxed);
        let _ = std::thread::Builder::new().name("clancy-stall".into()).spawn(|| {
            let mut frame = crate::frame::current();
            let mut since = std::time::Instant::now();
            // Said at the time, and once more at three times it (what
            // moved between the two tells a slow wait from a stuck one).
            let mut said = 0u32;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(100));
                COARSE.store(now_ms(), Relaxed);
                crate::host::tick();
                let now = crate::frame::current();
                if now != frame {
                    (frame, since, said) = (now, std::time::Instant::now(), 0);
                    continue;
                }
                let s = since.elapsed().as_secs();
                if (said == 0 && s >= after_s()) || (said == 1 && s >= 3 * after_s()) {
                    said += 1;
                    say(&format!("no frame begun for {s} s (frame {frame})"));
                    if let Some(reason) = stack_reason(said) {
                        stacks(reason);
                    }
                }
            }
        });
    });
}

/// What prints every thread's stack (`clancy_loader::dump_stacks`,
/// [`stacks_with`]).
static STACKS: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Keeps `dump` for [`stacks`].
pub(crate) fn stacks_with(dump: fn()) {
    let _ = STACKS.set(dump);
}

/// Every thread's stack, once per run: where each thread waits during a
/// stall (at a lock of ours, the title's, or in the system). At the first
/// report of a stall, `CLANCY_STALL_S` without a frame, and again at the
/// second, three times it (the guard above makes the second a no-op): a
/// title that has stopped for good says nothing else, and no debugger
/// attaches from outside under Proton. `CLANCY_STACKS` (diagnostics
/// builds) prints them at set times instead.
fn stacks(why: &str) {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(dump) = STACKS.get() else { return };
    if DONE.swap(true, Relaxed) {
        return;
    }
    tracing::warn!("stall: {why}; every thread's stack follows (said once)");
    dump();
}

/// The name a thread was given (`SetThreadDescription`), if any.
fn name_of(thread: u32) -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    // SAFETY: a handle opened and closed here; the description is the
    // system's string, freed with `LocalFree`.
    unsafe {
        let handle = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, thread);
        if handle.is_null() {
            return String::new();
        }
        let mut text: *mut u16 = std::ptr::null_mut();
        let ok = GetThreadDescription(handle, &mut text) >= 0 && !text.is_null();
        let mut name = String::new();
        if ok {
            let mut n = 0;
            while *text.add(n) != 0 && n < 256 {
                n += 1;
            }
            name = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            windows_sys::Win32::Foundation::LocalFree(text.cast());
        }
        CloseHandle(handle);
        name
    }
}

/// Says what every thread with a slot is waiting for, and the locks'
/// state, under `why`.
pub(crate) fn say(why: &str) {
    let now = now_ms();
    let taken = (TAKEN.load(Relaxed) as usize).min(SLOTS);
    let mut lines = Vec::new();
    let mut idle = 0;
    for s in &SLOT[..taken] {
        let what = Doing::from(s.what.load(Relaxed));
        match what {
            Doing::Nothing => continue,
            Doing::Idle => {
                idle += 1;
                continue;
            }
            _ => {}
        }
        let thread = s.thread.load(Relaxed);
        let arg = s.arg.load(Relaxed);
        let at = format!("at {arg:#x}");
        lines.push(format!(
            "thread {thread} \"{}\": {what:?} {at} for {} ms",
            name_of(thread),
            now.saturating_sub(s.since.load(Relaxed))
        ));
    }
    // What waiting queues hold: a title thread may wait for a fence whose
    // signal a queue holds behind a wait (`crate::queue::held_report`).
    let queues = crate::queue::held_report();
    let locks = crate::watch::locks_state();
    let taker = |w: usize| {
        let (t, at) = (TAKER[w][0].load(Relaxed), TAKER[w][1].load(Relaxed));
        format!("last taken by thread {t} \"{}\" {} ms ago", name_of(t as u32), now.saturating_sub(at))
    };
    let head = format!(
        "stall: {why}; {}; {} threads of ours noted a wait ({idle} more idle); guards' lock {} ({}), journal's {} ({}); {}",
        crate::host::submitting_now(),
        lines.len(),
        if locks.0 { "held" } else { "free" },
        taker(0),
        if locks.1 { "held" } else { "free" },
        taker(1),
        locks.2
    );
    // Into a file of its own first (`stalls.log` in `CLANCY_DATA_DIR`):
    // if what stopped the title is the log itself (a writer that no
    // longer reads the output), the lines below never come out.
    if let Some(dir) = std::env::var_os("CLANCY_DATA_DIR") {
        use std::io::Write;
        if let Ok(mut file) =
            std::fs::OpenOptions::new().create(true).append(true).open(std::path::Path::new(&dir).join("stalls.log"))
        {
            let _ = writeln!(file, "{head}");
            for line in lines.iter().chain(&queues) {
                let _ = writeln!(file, "  {line}");
            }
        }
    }
    tracing::warn!("{head}");
    for line in lines.iter().chain(&queues) {
        tracing::warn!("  stall: {line}");
    }
}

#[cfg(test)]
mod card_watch_tests {
    use super::{
        CARD_STALL_AFTER_MS, CARD_STALL_MOST_MS, CardLook, CardWatch, Seen, StallEnd, card_stall_end, card_stall_feeds,
    };

    fn look(done: u64, sent: u64) -> CardLook {
        CardLook { done, sent, removed: false, removal_pending: false }
    }

    #[test]
    fn fed_only_while_the_fence_stands_behind_what_was_sent() {
        assert!(card_stall_feeds(look(10, 26), 6_000));
        assert!(!card_stall_feeds(look(26, 26), 6_000), "caught up: the card is idle, not stuck");
        assert!(!card_stall_feeds(look(0, 0), 6_000));
        assert!(!card_stall_feeds(look(u64::MAX, 26), 6_000), "a removed device's fence is not behind");
    }

    #[test]
    fn fed_from_five_seconds_and_never_past_sixty() {
        assert!(!card_stall_feeds(look(10, 26), 0));
        assert!(!card_stall_feeds(look(10, 26), CARD_STALL_AFTER_MS - 1), "a merely busy card");
        assert!(card_stall_feeds(look(10, 26), CARD_STALL_AFTER_MS));
        assert!(card_stall_feeds(look(10, 26), CARD_STALL_MOST_MS - 1));
        assert!(!card_stall_feeds(look(10, 26), CARD_STALL_MOST_MS));
        assert!(!card_stall_feeds(look(10, 26), 10 * CARD_STALL_MOST_MS));
        assert_eq!(card_stall_end(look(10, 26), CARD_STALL_MOST_MS), StallEnd::TimeLimit);
    }

    #[test]
    fn never_fed_once_the_device_is_known_removed() {
        let removed = CardLook { removed: true, ..look(10, 26) };
        assert!(!card_stall_feeds(removed, 6_000));
        assert!(!card_stall_feeds(CardLook { removal_pending: true, ..removed }, 6_000));
        assert_eq!(card_stall_end(removed, 6_000), StallEnd::Removed);
        assert_eq!(card_stall_end(removed, CARD_STALL_MOST_MS), StallEnd::Removed);
    }

    #[test]
    fn a_removal_under_way_is_fed_within_the_same_limit() {
        let pending = CardLook { removal_pending: true, ..look(u64::MAX, 26) };
        assert!(card_stall_feeds(pending, 20_000));
        assert!(!card_stall_feeds(pending, CARD_STALL_MOST_MS));
        let caught_up = CardLook { removal_pending: true, ..look(26, 26) };
        assert!(card_stall_feeds(caught_up, 20_000));
    }

    #[test]
    fn how_a_stall_ends() {
        assert_eq!(card_stall_end(look(26, 26), 0), StallEnd::Recovered);
        assert_eq!(card_stall_end(look(u64::MAX, 26), 20_000), StallEnd::ReadsReached);
    }

    /// A card that stands 13 s and goes on: fed from 5 s, one end, recovered,
    /// with the time it stood.
    #[test]
    fn a_stall_the_card_recovers_from_is_fed_and_ends_once() {
        let mut w = CardWatch::new(0);
        assert_eq!(w.see(100, 10, 12, false, (0, 0)), Seen::Quiet);
        assert_eq!(w.see(4_000, 10, 26, false, (0, 0)), Seen::Quiet);
        assert_eq!(w.see(5_100, 10, 26, false, (0, 0)), Seen::Feed);
        assert_eq!(w.see(13_000, 10, 26, false, (5, 5)), Seen::Feed);
        assert_eq!(
            w.see(13_500, 26, 26, false, (5, 5)),
            Seen::Ended { stood_ms: 13_400, end: StallEnd::Recovered }
        );
        assert_eq!(w.see(13_750, 26, 28, false, (5, 5)), Seen::Quiet);
    }

    /// A card that never goes on: fed until 60 s after the fence last moved,
    /// then no more, said once.
    #[test]
    fn a_stall_that_never_recovers_stops_being_fed_at_sixty_seconds() {
        let mut w = CardWatch::new(0);
        w.see(1_000, 10, 26, false, (0, 0));
        assert_eq!(w.see(30_000, 10, 26, false, (0, 0)), Seen::Feed);
        assert_eq!(w.see(60_999, 10, 26, false, (0, 0)), Seen::Feed);
        assert_eq!(
            w.see(61_000, 10, 26, false, (0, 0)),
            Seen::Ended { stood_ms: 60_000, end: StallEnd::TimeLimit }
        );
        assert_eq!(w.see(90_000, 10, 26, false, (0, 0)), Seen::Quiet);
    }

    /// The fence reads `u64::MAX` while a query of the removal reason holds
    /// its caller: fed (the jump is not the card going on), and no longer once
    /// the query says the device is removed.
    #[test]
    fn a_removal_under_way_is_fed_until_it_is_said() {
        let mut w = CardWatch::new(0);
        w.see(1_000, 10, 26, false, (3, 3));
        assert_eq!(w.see(8_000, 10, 26, false, (3, 3)), Seen::Feed);
        // The fence jumps; one query begins and does not end.
        assert_eq!(w.see(14_000, u64::MAX, 26, false, (4, 3)), Seen::Ended {
            stood_ms: 13_000,
            end: StallEnd::ReadsReached
        });
        assert_eq!(w.see(14_900, u64::MAX, 26, false, (4, 3)), Seen::Quiet, "held for less than a second");
        assert_eq!(w.see(15_000, u64::MAX, 26, false, (5, 3)), Seen::Feed);
        assert_eq!(w.see(31_000, u64::MAX, 26, false, (6, 3)), Seen::Feed);
        assert_eq!(w.see(32_000, u64::MAX, 26, true, (6, 5)), Seen::Ended { stood_ms: 31_000, end: StallEnd::Removed });
    }

    /// A query that ends restarts the count: queries that come and go are no
    /// removal under way.
    #[test]
    fn queries_that_end_are_no_removal_under_way() {
        let mut w = CardWatch::new(0);
        w.see(1_000, 26, 26, false, (1, 0));
        assert_eq!(w.see(6_000, 26, 26, false, (2, 1)), Seen::Quiet);
        assert_eq!(w.see(6_500, 26, 26, false, (3, 2)), Seen::Quiet);
        assert_eq!(w.see(7_000, 26, 26, false, (3, 3)), Seen::Quiet);
        assert_eq!(w.see(7_100, 26, 26, false, (4, 3)), Seen::Quiet);
        assert_eq!(w.see(8_100, 26, 26, false, (4, 3)), Seen::Feed);
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_stall_s, stack_reason};

    #[test]
    fn parse_stall_s_reads_a_padded_number_and_defaults_to_20() {
        assert_eq!(parse_stall_s(None), 20);
        assert_eq!(parse_stall_s(Some("30")), 30);
        assert_eq!(parse_stall_s(Some(" 30 ")), 30);
        assert_eq!(parse_stall_s(Some("0 ")), 0); // padded 0 still disables: start() checks == 0
        assert_eq!(parse_stall_s(Some("soon")), 20);
        assert_eq!(parse_stall_s(Some("-1")), 20);
    }

    /// The first report dumps the stacks as well as the second, so a stall
    /// that ends between `CLANCY_STALL_S` and three times it still names what
    /// the threads were waiting on; after the second there is nothing new to
    /// dump (`stacks` is once per run).
    #[test]
    fn both_stall_reports_dump_the_stacks_and_later_ones_do_not() {
        assert_eq!(stack_reason(1), Some("no frame for a while"));
        assert_eq!(stack_reason(2), Some("still no frame"));
        assert_eq!(stack_reason(3), None);
        assert_eq!(stack_reason(0), None);
    }
}
