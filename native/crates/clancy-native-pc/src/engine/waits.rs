//! Where a frame waits: what the engine's main and render threads wait for, and what its workers do meanwhile; and a main thread that looks before it sleeps.
//!
//! The main thread begins one graph of jobs after another and waits for each at a fixed place. It sleeps there at an event of the system's, does no job
//! itself, and is up again some tens of microseconds after the last job is done. With the render thread it meets once a frame, each waiting for the other.
//!
//! `CLANCY_NATIVE_WAITS=1` (off) says where the time goes. The two threads only write down where they wait; a thread of ours looks some two thousand times
//! a second, at them and at the two pools of workers. A line for each place: how long a frame is there, how many workers have a job in hand, for how much
//! of that time it is two at the most, and for how much a job is queued while a worker sleeps, which is time a wake would have saved.
//!
//! `CLANCY_NATIVE_WAIT_LOOK=<microseconds>` (50 on a processor of nine to twelve threads, else `0`): the main
//! thread looks on for so long whether the graph is done before it goes to sleep as the engine has
//! it. If it is done by then the engine's function finds nothing to wait for, as it does when the jobs were quicker; nobody has to wake anybody. It costs a
//! processor for that time.
use std::arch::x86_64::_mm_pause;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

const COUNTS: &str = "CLANCY_NATIVE_WAITS";
const LOOKS: &str = "CLANCY_NATIVE_WAIT_LOOK";

/// A function's beginning: `push rsi; sub rsp, 20h`.
const ENTRY: [u8; 5] = [0x56, 0x48, 0x83, 0xEC, 0x20];
/// The wait for a graph (its count of open ends at [`OPEN`]), and that for one of the counts in a row (a table of which, the counts, the number).
const GRAPH: usize = 0x0509_8940;
const ONE_OF: usize = 0x005D_F600;
const OPEN: usize = 0x48;
/// Where the main thread's wait for the world's update returns to, once a frame: by that it is known.
const WORLD: usize = 0x0067_B779;

/// The calls by which the render thread waits for a frame's list and for the main thread, and the main thread for the render thread.
const LIST: (usize, [u8; 5], usize) = (0x023C_F4D7, [0xE8, 0x04, 0xE2, 0x3E, 0xFF], 0x017B_D6E0);
const MAIN: (usize, [u8; 5], usize) = (0x023C_F5B4, [0xE8, 0x27, 0xE1, 0x3E, 0xFF], 0x017B_D6E0);
const RENDER: (usize, [u8; 5], usize) = (0x023C_F730, [0xE8, 0x7B, 0xF7, 0xFF, 0xFF], 0x023C_EEB0);

static WAIT_GRAPH: AtomicUsize = AtomicUsize::new(0);
static WAIT_ONE_OF: AtomicUsize = AtomicUsize::new(0);

/// Between two looks of the thread that counts.
const BETWEEN: Duration = Duration::from_micros(500);

struct State {
    base: usize,
    end: usize,
    counts: bool,
    look: Duration,
    /// The main thread's number (nought: not known yet).
    main: AtomicU32,
    /// Where the two threads wait now (nought: they do not).
    main_at: Alone,
    render_at: Alone,
    frames: AtomicU64,
    /// Waits of the main thread's that had something to wait for, and of those that were looked at: which were done in time, and not.
    waits: AtomicU64,
    done: AtomicU64,
    slept: AtomicU64,
    seen: Mutex<Seen>,
}

/// (On a line of its own: another thread reads it all the time.)
#[repr(align(128))]
struct Alone(AtomicUsize);

static STATE: OnceLock<State> = OnceLock::new();

/// What was seen since the last line, by the place of the main thread and that of the render thread.
#[derive(Default)]
struct Seen {
    main: BTreeMap<usize, Place>,
    render: BTreeMap<usize, Place>,
}

/// So long somebody was at a place, and what the workers did (times and numbers of workers and jobs together, in seconds).
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Place {
    time: f64,
    busy: f64,
    queued: f64,
    /// Of `time`: with two workers at the most that have a job, and with a job queued beside a worker that sleeps.
    few: f64,
    left: f64,
}

/// The workers of the two pools at one moment.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Workers {
    pub all: u32,
    /// Those that are not asleep, and those of them that look for a job.
    pub awake: u32,
    pub looking: u32,
    pub queued: u32,
}

impl Place {
    fn add(&mut self, time: f64, w: Workers) {
        let busy = w.awake.saturating_sub(w.looking);
        self.time += time;
        self.busy += time * f64::from(busy);
        self.queued += time * f64::from(w.queued);
        self.few += if busy <= 2 { time } else { 0.0 };
        // (Whoever looks finds it.)
        self.left += if w.queued > w.looking && w.awake < w.all { time } else { 0.0 };
    }

    fn say(&self, frames: f64) -> String {
        let of = |part: f64| 100.0 * part / self.time.max(1e-9);
        format!(
            "{:.2} ms ({:.1} workers busy, two at the most for {:.0} %, {:.1} jobs queued, one beside a sleeper for {:.0} %)",
            1000.0 * self.time / frames,
            self.busy / self.time.max(1e-9),
            of(self.few),
            self.queued / self.time.max(1e-9),
            of(self.left)
        )
    }
}

impl State {
    /// A place of the engine's that called us: the first one on the way up.
    fn caller(&self) -> usize {
        let mut up = [std::ptr::null_mut(); 8];
        // SAFETY: room for as many as it is told.
        let n = unsafe { RtlCaptureStackBackTrace(1, up.len() as u32, up.as_mut_ptr(), std::ptr::null_mut()) };
        up[..usize::from(n)].iter().map(|&at| at as usize).find(|at| (self.base..self.end).contains(at)).map_or(0, |at| at - self.base)
    }

    fn is_main(&self) -> bool {
        // SAFETY: no requirement.
        self.main.load(Relaxed) == unsafe { GetCurrentThreadId() }
    }

    /// The calling thread is about to wait in `engines` until `open` is nought.
    fn waits(&self, open: Option<&AtomicU32>, engines: impl FnOnce()) {
        let known = self.main.load(Relaxed) != 0;
        // (Who called costs a microsecond or two: only until the main thread is known, and for the counts.)
        let at = if !known || self.counts && self.is_main() { self.caller() } else { 0 };
        if !known && at == WORLD {
            // SAFETY: no requirement.
            self.main.store(unsafe { GetCurrentThreadId() }, Relaxed);
        }
        if !self.is_main() {
            return engines();
        }
        if at == WORLD {
            self.frames.fetch_add(1, Relaxed);
        }
        let Some(open) = open.filter(|open| open.load(Acquire) != 0) else { return engines() };
        self.waits.fetch_add(1, Relaxed);
        if self.counts {
            self.main_at.0.store(at, Relaxed);
        }
        if !self.look.is_zero() {
            if look_on(open, self.look) { &self.done } else { &self.slept }.fetch_add(1, Relaxed);
        }
        engines();
        self.main_at.0.store(0, Relaxed);
    }

    /// One look at both threads and the workers, `time` after the one before.
    fn see(&self, time: Duration, w: Workers) {
        let time = time.as_secs_f64();
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.main.entry(self.main_at.0.load(Relaxed)).or_default().add(time, w);
        seen.render.entry(self.render_at.0.load(Relaxed)).or_default().add(time, w);
    }

    fn lines(&self) -> Vec<String> {
        let take = |n: &AtomicU64| n.swap(0, Relaxed);
        let (frames, waits, done, slept) = (take(&self.frames), take(&self.waits), take(&self.done), take(&self.slept));
        let seen = std::mem::take(&mut *self.seen.lock().unwrap_or_else(PoisonError::into_inner));
        if frames == 0 {
            return Vec::new();
        }
        let each = frames as f64;
        let mut lines = Vec::new();
        if !self.look.is_zero() {
            lines.push(format!(
                "waits: the main thread looks on for {} us: {frames} frames of {:.1} waits; {:.1} of them were over by then, {:.1} slept",
                self.look.as_micros(),
                waits as f64 / each,
                done as f64 / each,
                slept as f64 / each
            ));
        }
        if self.counts {
            for (who, places) in [("main", seen.main), ("render", seen.render)] {
                let mut places: Vec<_> = places.into_iter().collect();
                places.sort_by(|a, b| b.1.time.total_cmp(&a.1.time));
                let of = |at: usize| match at {
                    0 => "goes on".to_string(),
                    at if at == RENDER.0 + 5 => format!("waits for the render thread (+{at:#x})"),
                    at if at == LIST.0 + 5 => format!("waits for the frame's list (+{at:#x})"),
                    at if at == MAIN.0 + 5 => format!("waits for the main thread (+{at:#x})"),
                    at => format!("waits at +{at:#x}"),
                };
                let all: Vec<_> = places.iter().map(|(at, p)| format!("{} {}", of(*at), p.say(each))).collect();
                lines.push(format!("waits: the {who} thread, {frames} frames, each: {}", all.join("; ")));
            }
        }
        lines
    }
}

/// Looks until `open` is nought or the time is over. Whether it is nought.
fn look_on(open: &AtomicU32, most: Duration) -> bool {
    let began = Instant::now();
    loop {
        for _ in 0..8 {
            if open.load(Acquire) == 0 {
                return true;
            }
            _mm_pause();
        }
        if began.elapsed() >= most {
            return false;
        }
    }
}

/// In front of the engine's wait for a graph.
unsafe extern "system" fn graph(of: usize) {
    // SAFETY: the function this stands in front of, with its argument.
    let engines = || unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize)>(WAIT_GRAPH.load(Relaxed))(of) };
    match STATE.get() {
        // SAFETY: the graph's own count, which the threads that end its jobs change with locked instructions.
        Some(state) => state.waits(Some(unsafe { &*((of + OPEN) as *const AtomicU32) }), engines),
        None => engines(),
    }
}

/// The count number `n` of a table stands for among `counts`, if it has one: where the engine's function finds it.
///
/// # Safety
/// The arguments of [`ONE_OF`].
unsafe fn one(table: usize, counts: usize, n: u8) -> Option<&'static AtomicU32> {
    // SAFETY: by contract: rows of 20 bytes, and counts 16 apart.
    unsafe {
        let row = table + 20 * usize::from(n);
        let (there, which) = (((row + 8) as *const i32).read(), ((row + 0x10) as *const i8).read());
        (there >= 0 && which >= 0).then(|| &*((counts + 16 * which as usize) as *const AtomicU32))
    }
}

/// In front of its wait for one count of several.
unsafe extern "system" fn one_of(table: usize, counts: usize, n: u8) {
    // SAFETY: as above.
    let engines = || unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize, usize, u8)>(WAIT_ONE_OF.load(Relaxed))(table, counts, n) };
    match STATE.get() {
        // SAFETY: the engine's own arguments.
        Some(state) => state.waits(unsafe { one(table, counts, n) }, engines),
        None => engines(),
    }
}

/// `engines` waits; the place says so meanwhile.
fn at(place: impl Fn(&State) -> &Alone, call: usize, engines: impl FnOnce()) {
    if let Some(state) = STATE.get() {
        place(state).0.store(call + 5, Relaxed);
        engines();
        place(state).0.store(0, Relaxed);
    } else {
        engines();
    }
}

/// The engine's function a call of these is to.
///
/// # Safety
/// Of the program these stand in.
unsafe fn semaphore(call: &(usize, [u8; 5], usize), of: usize) {
    let base = STATE.get().map_or(0, |s| s.base);
    // SAFETY: by contract; what takes no argument leaves it alone.
    unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize)>(base + call.2)(of) }
}

unsafe extern "system" fn for_the_list(of: usize) {
    // SAFETY (all three): in place of the engine's call.
    at(|s| &s.render_at, LIST.0, || unsafe { semaphore(&LIST, of) });
}
unsafe extern "system" fn for_the_main_thread(of: usize) {
    at(|s| &s.render_at, MAIN.0, || unsafe { semaphore(&MAIN, of) });
}
unsafe extern "system" fn for_the_render_thread(of: usize) {
    at(|s| &s.main_at, RENDER.0, || unsafe { semaphore(&RENDER, of) });
}

/// What happened since the last time, for the log.
pub(crate) fn lines() -> Vec<String> {
    STATE.get().map_or(Vec::new(), State::lines)
}

/// Whether the workers have to say how many of them look for a job ([`super::jobs`]).
pub(super) fn counted() -> bool {
    clancy_native_core::switch::on(COUNTS)
}

/// What nothing said means on a processor of so many threads: 50 us, about what Windows takes to wake a thread, with nine to twelve of them. Measured in
/// the city on six cores with twelve threads, four runs of each: 52.3 to 55.3 pictures a second. With eight threads, and with twenty, it is as without.
fn usual(threads: usize) -> Duration {
    Duration::from_micros(if (9..=12).contains(&threads) { 50 } else { 0 })
}

/// So many microseconds, 20,000 at the most.
fn micros(value: Option<&str>, usual: Duration) -> Option<Duration> {
    match value.map(str::trim) {
        None | Some("") => Some(usual),
        Some(n) => n.parse().ok().filter(|&n| n <= 20_000).map(Duration::from_micros),
    }
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    let counts = counted();
    let asked = std::env::var(LOOKS).ok();
    let usual = usual(std::thread::available_parallelism().map_or(1, usize::from));
    let look = micros(asked.as_deref(), usual).unwrap_or_else(|| {
        tracing::warn!("the engine: {LOOKS}={} says nothing: microseconds, 20000 at the most", asked.unwrap_or_default());
        Duration::ZERO
    });
    if !counts && look.is_zero() {
        return Ok(());
    }
    if super::joinwake::wanted() {
        // (That stands at the beginning of the same two functions.)
        tracing::warn!("the engine: CLANCY_JOIN_WAKE is on: its waits are left alone");
        return Ok(());
    }
    let state = State {
        base,
        // SAFETY: the program mapped at `base`.
        end: base + unsafe { size(base) },
        counts,
        look,
        main: AtomicU32::new(0),
        main_at: Alone(AtomicUsize::new(0)),
        render_at: Alone(AtomicUsize::new(0)),
        frames: AtomicU64::new(0),
        waits: AtomicU64::new(0),
        done: AtomicU64::new(0),
        slept: AtomicU64::new(0),
        seen: Mutex::default(),
    };
    if STATE.set(state).is_err() {
        return Ok(());
    }
    for (rva, ours, engines) in [(GRAPH, graph as *const () as usize, &WAIT_GRAPH), (ONE_OF, one_of as *const () as usize, &WAIT_ONE_OF)] {
        // SAFETY: by contract; the bytes are compared, and ours take what the engine's do.
        unsafe { clancy_native_loader::detour(base + rva, &ENTRY, &[], ours, engines) }.map_err(|e| format!("the engine: a wait at +{rva:#x}: {e}"))?;
    }
    if counts {
        let calls = [(&LIST, for_the_list as *const () as usize), (&MAIN, for_the_main_thread as *const () as usize), (&RENDER, for_the_render_thread as *const () as usize)];
        for (call, ours) in calls {
            // SAFETY: as above.
            unsafe { clancy_native_loader::call_site(base + call.0, &call.1, ours) }.map_err(|e| format!("the engine: a wait at +{:#x}: {e}", call.0))?;
        }
        std::thread::Builder::new().name("pc-waits".into()).spawn(watch).map_err(|e| format!("the engine: its waits: {e}"))?;
    }
    tracing::info!("the engine: its waits are {}; the main thread looks on for {} us ({COUNTS}, {LOOKS})", if counts { "counted" } else { "not counted" }, look.as_micros());
    Ok(())
}

/// The thread that looks.
fn watch() {
    let mut last = Instant::now();
    loop {
        std::thread::sleep(BETWEEN);
        let Some(state) = STATE.get() else { return };
        let now = Instant::now();
        let time = now - std::mem::replace(&mut last, now);
        if state.main.load(Relaxed) != 0
            && let Some(workers) = super::jobs::workers()
        {
            state.see(time, workers);
        }
    }
}

/// How large the program is in memory, by its own header.
///
/// # Safety
/// A program is mapped at `base`.
unsafe fn size(base: usize) -> usize {
    // SAFETY: by contract.
    unsafe { ((base + ((base + 0x3C) as *const u32).read() as usize + 24 + 56) as *const u32).read() as usize }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(counts: bool, look: Duration) -> State {
        State {
            base: 0,
            end: 0,
            counts,
            look,
            main: AtomicU32::new(0),
            main_at: Alone(AtomicUsize::new(0)),
            render_at: Alone(AtomicUsize::new(0)),
            frames: AtomicU64::new(0),
            waits: AtomicU64::new(0),
            done: AtomicU64::new(0),
            slept: AtomicU64::new(0),
            seen: Mutex::default(),
        }
    }

    #[test]
    fn how_long_it_looks() {
        let us = Duration::from_micros;
        assert_eq!([4, 8, 12, 16, 20].map(usual), [us(0), us(0), us(50), us(0), us(0)]);
        assert_eq!((micros(None, us(50)), micros(Some("0"), us(50))), (Some(us(50)), Some(Duration::ZERO)));
        assert_eq!(micros(Some(" 3000 "), us(0)), Some(Duration::from_millis(3)));
        for not in ["-1", "20001", "a"] {
            assert_eq!(micros(Some(not), us(50)), None, "{not}");
        }
    }

    #[test]
    #[ignore = "needs the game's executable (CLANCY_TEST_GAME_EXE)"]
    fn the_program_has_these_places() {
        let base = crate::engine::title_exe::mapped();
        // SAFETY: inside the copy.
        let there = |at: usize, len: usize| Some(unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) });
        for at in [GRAPH, ONE_OF] {
            assert_eq!(there(at, 5), Some(&ENTRY[..]), "+{at:#x}");
        }
        for (at, is, to) in [LIST, MAIN, RENDER] {
            assert_eq!(there(at, 5), Some(&is[..]), "+{at:#x}");
            assert_eq!((at + 5).wrapping_add_signed(i32::from_le_bytes(is[1..].try_into().unwrap()) as isize), to);
        }
    }

    #[test]
    fn a_look_ends_with_the_last_job_or_its_time() {
        let open = AtomicU32::new(2);
        let began = Instant::now();
        assert!(!look_on(&open, Duration::from_millis(3)));
        assert!(began.elapsed() >= Duration::from_millis(3));
        std::thread::scope(|s| {
            let looks = s.spawn(|| look_on(&open, Duration::from_secs(60)));
            open.fetch_sub(1, AcqRel);
            open.fetch_sub(1, AcqRel);
            assert!(looks.join().unwrap());
        });
    }

    /// Only the main thread looks on, and the engine's function is called once whatever was seen.
    #[test]
    fn the_engines_wait_always_follows() {
        let s = state(false, Duration::from_millis(1));
        let (open, calls) = (AtomicU32::new(1), std::cell::Cell::new(0));
        let engines = || calls.set(calls.get() + 1);
        s.waits(Some(&open), engines);
        assert_eq!((calls.get(), s.waits.load(Relaxed)), (1, 0), "nobody knows the main thread yet");
        s.main.store(unsafe { GetCurrentThreadId() }, Relaxed);
        s.waits(Some(&open), engines);
        s.waits(None, engines);
        open.store(0, Relaxed);
        s.waits(Some(&open), engines);
        assert_eq!((calls.get(), s.waits.load(Relaxed), s.slept.load(Relaxed), s.done.load(Relaxed)), (4, 1, 1, 0));
        assert_eq!(s.main_at.0.load(Relaxed), 0);
        std::thread::scope(|t| _ = t.spawn(|| s.waits(Some(&AtomicU32::new(1)), || ())));
        assert_eq!(s.waits.load(Relaxed), 1);
    }

    #[test]
    fn one_count_of_several() {
        let counts = [AtomicU32::new(10), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(14)];
        // Rows of five words: the third says whether there is one, the byte at 16 which.
        let mut table = [0i32; 15];
        (table[4], table[9], table[7], table[14]) = (1, 0, -1, 0x80);
        let of = |n| unsafe { one(table.as_ptr() as usize, counts.as_ptr() as usize, n) }.map(|c| c.load(Relaxed));
        assert_eq!([of(0), of(1), of(2)], [Some(14), None, None]);
    }

    #[test]
    fn what_the_workers_did_is_weighed_by_time() {
        let s = state(true, Duration::ZERO);
        let ms = Duration::from_millis;
        s.frames.store(2, Relaxed);
        s.main_at.0.store(WORLD, Relaxed);
        s.see(ms(3), Workers { all: 13, awake: 3, looking: 1, queued: 4 });
        s.see(ms(1), Workers { all: 13, awake: 10, looking: 0, queued: 0 });
        s.main_at.0.store(0, Relaxed);
        s.see(ms(4), Workers { all: 13, awake: 13, looking: 0, queued: 9 });
        let lines = s.lines();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("waits at +0x67b779 2.00 ms (4.0 workers busy, two at the most for 75 %, 3.0 jobs queued, one beside a sleeper for 75 %)"), "{}", lines[0]);
        assert!(lines[0].contains("goes on 2.00 ms (13.0 workers busy, two at the most for 0 %, 9.0 jobs queued, one beside a sleeper for 0 %)"), "{}", lines[0]);
        assert!(s.lines().is_empty());
    }
}
