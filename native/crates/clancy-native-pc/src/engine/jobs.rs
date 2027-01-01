//! The engine's workers look a moment longer for the next job before they go to sleep.
//!
//! The engine cuts the work of a frame into thousands of small jobs (5,500 in the city, of 20 microseconds each), which the thirteen workers of its
//! two pools take out of queues. A worker that finds none goes to sleep at once, at an event of the system's, and whoever has a job for a pool wakes
//! as many as its jobs can keep busy, less those that are awake. On the console sleeping and waking are cheap. On a PC both together cost as much as
//! such a job or more, and half of it is paid by the thread that has the job, which is often the one a frame waits for.
//!
//! So a worker looks on for a moment ([`Look`]) before it sleeps. It counts as awake meanwhile, so nobody wakes another one for what it will find.
//! What follows is the engine's own again: it says that it sleeps, looks once more, and sleeps.
//!
//! `CLANCY_NATIVE_JOB_LOOK=<microseconds>[x<workers>]` says for how long, and how many of them at the same time; `0` leaves it as the engine has it. Several
//! of these with commas between them take turns of [`TURN`] each, so that one run tells them apart. The log says what each of them did.
use std::arch::x86_64::{_mm_pause, _rdtsc};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// A call in the engine's code, and the function it is to.
struct Call {
    at: usize,
    is: [u8; 5],
    to: usize,
}

/// A worker asks its pool for a job.
const ASKS: Call = Call { at: 0x0221_C25C, is: [0xE8, 0x8F, 0x17, 0xB8, 0x02], to: 0x04D9_D9F0 };
/// It sleeps at its event.
const SLEEPS: Call = Call { at: 0x0221_C3BD, is: [0xE8, 0x0E, 0xC1, 0xF5, 0xFD], to: 0x0017_84D0 };
/// A pool wakes one of its workers.
const WAKES: Call = Call { at: 0x04DA_42B1, is: [0xE8, 0x7A, 0x16, 0x26, 0xFB], to: 0x0000_5930 };

/// The two pools that have more than one worker. They stand one behind the other, and each takes from the other when it has nothing itself.
const POOLS: usize = 0x071B_FD00;

/// The engine's functions behind those calls.
static TAKE: AtomicUsize = AtomicUsize::new(0);
static SLEEP: AtomicUsize = AtomicUsize::new(0);
static WAKE: AtomicUsize = AtomicUsize::new(0);

type Take = unsafe extern "system" fn(*const Pool) -> usize;

/// A pool of the engine's workers.
#[repr(C)]
struct Pool {
    workers: *const Worker,
    queues: *const Queue,
    _number: u32,
    count: u32,
    /// The last queue's number, which is also the one it takes from first.
    last: i32,
    /// What is not done yet, in sixteenths of what keeps a worker busy.
    _left: AtomicU32,
    /// Nought when the engine ends.
    runs: AtomicU32,
    _4: u32,
    /// Whose workers it wakes, too, when there is more than its own can do.
    _helped_by: *const Pool,
    /// Where its workers look when it has nothing.
    second: *const Pool,
    _8: usize,
}
const _: () = assert!(size_of::<Pool>() == 0x40);

/// One of its workers.
#[repr(C)]
struct Worker {
    _0: [u32; 4],
    /// Nought while it sleeps, or is about to.
    awake: AtomicU32,
    _1: [u32; 11],
}
const _: () = assert!(size_of::<Worker>() == 0x40);

/// One of its queues, a ring of 2,048 places.
#[repr(C)]
struct Queue {
    put: AtomicU32,
    taken: AtomicU32,
    _places: [AtomicU32; 0x1800],
}
const _: () = assert!(size_of::<Queue>() == 0x6008);

impl Pool {
    fn queues(&self) -> &[Queue] {
        if self.queues.is_null() || self.last < 0 {
            return &[];
        }
        // SAFETY: the engine makes them with the pool, and they stay.
        unsafe { std::slice::from_raw_parts(self.queues, self.last as usize + 1) }
    }

    fn workers(&self) -> &[Worker] {
        if self.workers.is_null() {
            return &[];
        }
        // SAFETY: as above.
        unsafe { std::slice::from_raw_parts(self.workers, self.count as usize) }
    }

    /// (Only a look: the lines are everybody's until somebody puts something in.)
    fn has_some(&self) -> bool {
        self.queues().iter().any(|q| q.put.load(Relaxed) != q.taken.load(Relaxed))
    }
}

/// How long a worker looks on, and how many may at the same time.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    micros: u32,
    at_once: u32,
}

const USUAL: Look = Look { micros: 30, at_once: ALL };
const ALL: u32 = 64;

/// When no explicit worker cap is configured (`at_once >= ALL`), all workers poll briefly before excess threads yield to sleep.
const QUIET_SPLIT_US: u32 = 8;
const MAX_QUIET_POLLERS: u32 = 2;

fn quiet_poll_split_ticks(look: Look, ticks_per_us: u64) -> Option<u64> {
    (look.at_once >= ALL && look.micros > QUIET_SPLIT_US).then_some(u64::from(QUIET_SPLIT_US) * ticks_per_us)
}

/// So many of them can take turns, and each has so long.
const MOST: usize = 4;
const TURN: Duration = Duration::from_secs(10);
/// Until the world is drawn, what is counted goes here.
const LOADING: usize = MOST;

/// As written in the variable.
fn looks(text: &str) -> Option<Vec<Look>> {
    let one = |text: &str| {
        let (micros, at_once) = text.trim().split_once('x').map_or((text.trim(), None), |(m, n)| (m, Some(n)));
        Some(Look { micros: micros.parse().ok().filter(|&m| m <= 1000)?, at_once: at_once.map_or(Some(ALL), |n| n.parse().ok())? })
    };
    text.split(',').map(one).collect::<Option<Vec<_>>>().filter(|all| all.len() <= MOST)
}

/// What a thread counts of its own.
#[derive(Clone, Copy)]
enum What {
    /// Jobs found while looking on, looks that found none, and how long both took (in ticks of the processor's clock, as all times here).
    Found,
    Nothing,
    Looked,
    /// Times asleep, and how long it took from the call that ended it until the worker was there.
    Slept,
    Late,
    /// Workers woken, and how long that held the caller up.
    Woke,
    Waking,
}
const WHATS: usize = What::Waking as usize + 1;

/// Every thread has one of these, by turn: a count they shared would cost them more than what it counts.
#[repr(align(128))]
#[derive(Default)]
struct Counts([[AtomicU64; WHATS]; MOST + 1]);

static COUNTS: Mutex<Vec<&'static Counts>> = Mutex::new(Vec::new());
thread_local! {
    static MINE: &'static Counts = {
        let mine: &'static Counts = Box::leak(Box::default());
        COUNTS.lock().unwrap_or_else(PoisonError::into_inner).push(mine);
        mine
    };
}

impl Counts {
    /// (Nobody else writes here.)
    fn add(&self, turn: usize, what: What, n: u64) {
        let count = &self.0[turn][what as usize];
        count.store(count.load(Relaxed) + n, Relaxed);
    }
}

/// How long the frames of a turn took: how many there were for each tenth of a millisecond.
struct Frames {
    took: [AtomicU32; 2048],
    micros: AtomicU64,
    jobs: AtomicU64,
}

impl Frames {
    const fn new() -> Frames {
        Frames { took: [const { AtomicU32::new(0) }; 2048], micros: AtomicU64::new(0), jobs: AtomicU64::new(0) }
    }

    fn one(&self, took: Duration) {
        let micros = took.as_micros() as u64;
        self.took[(micros / 100).min(2047) as usize].fetch_add(1, Relaxed);
        self.micros.fetch_add(micros, Relaxed);
    }

    fn count(&self) -> u64 {
        self.took.iter().map(|n| u64::from(n.load(Relaxed))).sum()
    }

    /// So many of a thousand frames took no longer (milliseconds).
    fn no_longer(&self, of_thousand: u64) -> f32 {
        let wanted = (self.count() * of_thousand).div_ceil(1000);
        let mut seen = 0;
        let at = self.took.iter().position(|n| {
            seen += u64::from(n.load(Relaxed));
            seen >= wanted
        });
        at.map_or(0.0, |at| at as f32 / 10.0)
    }
}

static FRAMES: [Frames; MOST + 1] = [const { Frames::new() }; MOST + 1];

struct State {
    looks: Vec<Look>,
    /// Of the processor's clock, in a microsecond.
    ticks: u64,
    base: usize,
    /// Whose turn it is.
    now: AtomicUsize,
    /// Since when, and what had been taken out of each queue then.
    since: Mutex<(Instant, Vec<u32>)>,
    /// How many look on just now, where somebody wants to know.
    looking: Alone,
    /// How many workers are allowed to continue polling past the brief quiet-pool split.
    quiet_pollers: Alone,
    told: bool,
}

/// (On a line of its own: all of the workers write it.)
#[repr(align(128))]
struct Alone(AtomicU32);

static STATE: OnceLock<State> = OnceLock::new();

fn ticks() -> u64 {
    // SAFETY: every processor of this kind has it.
    unsafe { _rdtsc() }
}

impl State {
    fn new(base: usize, looks: Vec<Look>) -> State {
        let (at, from) = (Instant::now(), ticks());
        while at.elapsed() < Duration::from_millis(2) {
            std::hint::spin_loop();
        }
        let ticks = (ticks() - from) as f64 / (at.elapsed().as_secs_f64() * 1e6);
        State {
            looks,
            ticks: ticks.max(1.0) as u64,
            base,
            now: AtomicUsize::new(LOADING),
            since: Mutex::new((at, Vec::new())),
            looking: Alone(AtomicU32::new(0)),
            quiet_pollers: Alone(AtomicU32::new(0)),
            told: super::waits::counted(),
        }
    }

    fn look(&self, turn: usize) -> Look {
        self.looks[if turn == LOADING { 0 } else { turn }]
    }

    /// What has been taken out of each queue of the two pools so far.
    fn taken(&self) -> Vec<u32> {
        if self.base == 0 {
            return Vec::new();
        }
        // SAFETY: the engine's own two pools (all noughts until it makes them).
        let pools = unsafe { std::slice::from_raw_parts((self.base + POOLS) as *const Pool, 2) };
        pools.iter().flat_map(|p| p.queues()).map(|q| q.taken.load(Relaxed)).collect()
    }

    /// Puts the jobs since the last time down to the turn that is on.
    fn settle(&self, since: &mut (Instant, Vec<u32>)) {
        let now = self.taken();
        if now.len() == since.1.len() {
            let jobs: u64 = now.iter().zip(&since.1).map(|(now, then)| u64::from(now.wrapping_sub(*then))).sum();
            FRAMES[self.now.load(Relaxed)].jobs.fetch_add(jobs, Relaxed);
        }
        since.1 = now;
    }

    /// A frame of the world's was shown.
    fn frame(&self, took: Duration) {
        let turn = self.now.load(Relaxed);
        if turn != LOADING {
            FRAMES[turn].one(took);
            if self.looks.len() == 1 {
                return;
            }
        }
        let mut since = self.since.lock().unwrap_or_else(PoisonError::into_inner);
        if turn == LOADING || since.0.elapsed() >= TURN {
            self.settle(&mut since);
            since.0 = Instant::now();
            self.now.store(if turn == LOADING { 0 } else { (turn + 1) % self.looks.len() }, Relaxed);
        }
    }

    fn line(&self, turn: usize, counts: &[&'static Counts]) -> Option<String> {
        let (look, f) = (self.look(turn), &FRAMES[turn]);
        let frames = f.count().max(u64::from(turn == LOADING));
        let of = |what: What| counts.iter().map(|c| c.0[turn][what as usize].load(Relaxed)).sum::<u64>();
        let each = |n: u64| n as f64 / frames as f64;
        let micros = |all: u64, n: u64| all as f64 / self.ticks as f64 / n.max(1) as f64;
        (frames > 0 && of(What::Slept) + of(What::Found) > 0).then(|| {
            format!(
                "jobs: {} look on for {} us: {}each with {:.0} jobs; {:.0} found so, {:.0} looks for nothing, {:.2} ms of looking; {:.0} times asleep, up {:.1} us after \
                 the call; {:.0} calls of {:.1} us, {:.2} ms",
                if look.at_once >= ALL { "all".to_string() } else { look.at_once.to_string() },
                look.micros,
                if turn == LOADING {
                    "until the world was there, all of it as one frame, ".to_string()
                } else {
                    let (half, most, nearly) = (f.no_longer(500), f.no_longer(990), f.no_longer(999));
                    format!("{frames} frames of {:.2} ms, half within {half:.1}, 99 of 100 within {most:.1}, 999 of 1000 within {nearly:.1}, ", f.micros.load(Relaxed) as f64 / 1000.0 / frames as f64)
                },
                each(f.jobs.load(Relaxed)),
                each(of(What::Found)),
                each(of(What::Nothing)),
                micros(of(What::Looked), 1000 * frames),
                each(of(What::Slept)),
                micros(of(What::Late), of(What::Slept)),
                each(of(What::Woke)),
                micros(of(What::Waking), of(What::Woke)),
                micros(of(What::Waking), 1000 * frames),
            )
        })
    }
}

/// A frame of the world's was shown, so long after the one before it.
pub(crate) fn frame(took: Duration) {
    if let Some(state) = STATE.get() {
        state.frame(took);
    }
}

/// What the workers of the two pools do at this moment ([`super::waits`]). `None`: there are none yet.
pub(super) fn workers() -> Option<super::waits::Workers> {
    let state = STATE.get()?;
    // SAFETY: the engine's own two pools (all noughts until it makes them).
    let pools = unsafe { std::slice::from_raw_parts((state.base + POOLS) as *const Pool, 2) };
    let all = pools.iter().map(|p| p.workers().len() as u32).sum();
    let awake = pools.iter().flat_map(|p| p.workers()).map(|w| w.awake.load(Relaxed).min(1)).sum();
    // (Two counts that go on between the reads: what cannot be is none.)
    let queued = pools.iter().flat_map(|p| p.queues()).map(|q| q.put.load(Relaxed).wrapping_sub(q.taken.load(Relaxed))).filter(|&n| n <= 2048).sum();
    (all != 0).then(|| super::waits::Workers { all, awake, looking: state.looking.0.load(Relaxed), queued })
}

/// What the workers did, for the log.
pub(crate) fn lines() -> Vec<String> {
    let Some(state) = STATE.get() else { return Vec::new() };
    state.settle(&mut state.since.lock().unwrap_or_else(PoisonError::into_inner));
    let counts = COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
    (0..state.looks.len()).chain([LOADING]).filter_map(|turn| state.line(turn, &counts)).collect()
}

/// In place of the engine's function where a worker asks its own pool.
unsafe extern "system" fn next(pool: *const Pool) -> usize {
    // SAFETY: the function this stands in for, and the pool it was called with.
    let (take, pool) = unsafe { (std::mem::transmute::<usize, Take>(TAKE.load(Relaxed)), &*pool) };
    // SAFETY: as above.
    let job = unsafe { take(pool) };
    match STATE.get() {
        // (A pool with one worker has work now and then: that one sleeps.)
        Some(state) if job == 0 && pool.count > 1 => {
            let turn = state.now.load(Relaxed);
            // SAFETY: as above.
            MINE.with(|mine| unsafe { look_on(state, state.look(turn), pool, take, |what, n| mine.add(turn, what, n)) })
        }
        _ => job,
    }
}

/// There was nothing in `pool`: looks there and in its second one until there is something or the time is over (nought).
///
/// # Safety
/// `take` takes a job out of a pool.
unsafe fn look_on(state: &State, look: Look, pool: &Pool, take: Take, count: impl Fn(What, u64)) -> usize {
    /// Between two looks: about a tenth of a microsecond, in which the processor is the neighbour's.
    const PAUSES: u32 = 8;
    if look.micros == 0 {
        return 0;
    }
    let mut found = 0;
    // (Only a limit and [`super::waits`] read how many look on. Without them the two locked writes to a line all workers share are left out.)
    let counted = look.at_once < ALL || state.told;
    let quiet_split = quiet_poll_split_ticks(look, state.ticks);
    let mut quiet_slot = false;
    if !counted || state.looking.0.fetch_add(1, Relaxed) < look.at_once {
        // SAFETY: the engine's own, or none.
        let second = unsafe { pool.second.as_ref() };
        let (begun, most) = (ticks(), u64::from(look.micros) * state.ticks);
        let gone = loop {
            for from in [Some(pool), second].into_iter().flatten() {
                if from.has_some() {
                    // SAFETY: by contract. (Somebody else may have been quicker.)
                    found = unsafe { take(from) };
                    if found != 0 {
                        break;
                    }
                }
            }
            let gone = ticks().saturating_sub(begun);
            if found != 0 || gone >= most || pool.runs.load(Relaxed) == 0 {
                break gone;
            }
            if !quiet_slot
                && let Some(split) = quiet_split
                && gone >= split
            {
                let prev = state.quiet_pollers.0.fetch_add(1, Relaxed);
                if prev >= MAX_QUIET_POLLERS {
                    state.quiet_pollers.0.fetch_sub(1, Relaxed);
                    break gone;
                }
                quiet_slot = true;
            }
            for _ in 0..PAUSES {
                _mm_pause();
            }
        };
        if quiet_slot {
            state.quiet_pollers.0.fetch_sub(1, Relaxed);
        }
        count(if found != 0 { What::Found } else { What::Nothing }, 1);
        count(What::Looked, gone);
    }
    if counted {
        state.looking.0.fetch_sub(1, Relaxed);
    }
    found
}

/// When the worker at an event was last woken. (Two events in the same place: a wrong time now and then in a log.)
static WOKEN: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];

fn woken(event: usize) -> &'static AtomicU64 {
    &WOKEN[(event >> 2) % WOKEN.len()]
}

fn count(all: impl IntoIterator<Item = (What, u64)>) {
    if let Some(state) = STATE.get() {
        let turn = state.now.load(Relaxed);
        MINE.with(|mine| all.into_iter().for_each(|(what, n)| mine.add(turn, what, n)));
    }
}

/// A worker sleeps at `event`, and what it took.
pub(super) fn slept<R>(event: usize, sleep: impl FnOnce() -> R) -> R {
    let answer = sleep();
    let (now, called) = (ticks(), woken(event).swap(0, Relaxed));
    count([(What::Slept, 1), (What::Late, if called == 0 { 0 } else { now.saturating_sub(called) })]);
    answer
}

/// The worker at `event` is woken, and what it took.
pub(super) fn woke<R>(event: usize, wake: impl FnOnce() -> R) -> R {
    let begun = ticks();
    woken(event).store(begun, Relaxed);
    let answer = wake();
    count([(What::Woke, 1), (What::Waking, ticks().saturating_sub(begun))]);
    answer
}

/// The engine's own.
unsafe extern "system" fn sleep(event: usize) -> u32 {
    // SAFETY: the function this stands in for, with its argument.
    slept(event, || unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> u32>(SLEEP.load(Relaxed))(event) })
}

/// The engine's own.
unsafe extern "system" fn wake(event: usize) -> i32 {
    // SAFETY: the function this stands in for, with its argument.
    woke(event, || unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> i32>(WAKE.load(Relaxed))(event) })
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    let asked = std::env::var("CLANCY_NATIVE_JOB_LOOK").ok();
    let looks = asked.as_deref().and_then(looks).unwrap_or_else(|| {
        if let Some(asked) = &asked {
            tracing::warn!("the engine: CLANCY_NATIVE_JOB_LOOK={asked} says nothing: microseconds[xworkers], up to {MOST} of them");
        }
        vec![USUAL]
    });
    tracing::info!("the engine: its workers look on before they sleep: {looks:?}");
    let _ = STATE.set(State::new(base, looks));
    // (Or they sleep at a word of ours, and are woken there: then these two calls are not theirs any more.)
    let at_a_word = super::futex::install(crate::title::BUILD, base);
    for (call, ours, engines) in [(&ASKS, next as *const () as usize, &TAKE), (&SLEEPS, sleep as *const () as usize, &SLEEP), (&WAKES, wake as *const () as usize, &WAKE)] {
        if at_a_word && call.at != ASKS.at {
            continue;
        }
        engines.store(base + call.to, Release);
        // SAFETY: by contract; the bytes are compared, and ours take and give what the engine's do.
        unsafe { clancy_native_loader::call_site(base + call.at, &call.is, ours) }.map_err(|e| format!("the engine: its workers at +{:#x}: {e}", call.at))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_go_where_it_says() {
        for call in [ASKS, SLEEPS, WAKES] {
            let away = i32::from_le_bytes(call.is[1..].try_into().unwrap());
            assert_eq!((call.is[0], (call.at + 5).wrapping_add_signed(away as isize)), (0xE8, call.to));
        }
    }

    #[test]
    fn how_long_and_how_many() {
        let look = |micros, at_once| Look { micros, at_once };
        assert_eq!(looks("30"), Some(vec![look(30, ALL)]));
        assert_eq!(looks("50x4, 0,20x13"), Some(vec![look(50, 4), look(0, ALL), look(20, 13)]));
        for not in ["", "x4", "30x", "a", "30,", "1001", "1,2,3,4,5"] {
            assert_eq!(looks(not), None, "{not}");
        }
    }

    /// Two pools as the engine has them, each the other's second.
    fn pools(counts: [u32; 2]) -> &'static [Pool; 2] {
        let queues = || -> &'static [Queue] { Vec::leak((0..7).map(|_| Queue { put: AtomicU32::new(0), taken: AtomicU32::new(0), _places: [const { AtomicU32::new(0) }; 0x1800] }).collect()) };
        let all: &'static mut [Pool; 2] = Box::leak(Box::new(counts.map(|count| Pool {
            workers: std::ptr::null(),
            queues: queues().as_ptr(),
            _number: 0,
            count,
            last: 6,
            _left: AtomicU32::new(0),
            runs: AtomicU32::new(1),
            _4: 0,
            _helped_by: std::ptr::null(),
            second: std::ptr::null(),
            _8: 0,
        })));
        let first = &raw const all[0];
        all[0].second = &raw const all[1];
        all[1].second = first;
        all
    }

    /// As the engine's, but a job is the number of its queue and how many there were before it.
    unsafe extern "system" fn take(pool: *const Pool) -> usize {
        for (number, q) in unsafe { &*pool }.queues().iter().enumerate().rev() {
            let one = q.taken.fetch_update(AcqRel, Acquire, |taken| (taken != q.put.load(Acquire)).then(|| taken + 1));
            if let Ok(before) = one {
                return (number + 1) * 1000 + before as usize;
            }
        }
        0
    }

    fn look_for(state: &State, look: Look, pool: &Pool) -> (usize, [u64; 3]) {
        let counted = [const { std::cell::Cell::new(0) }; 3];
        let job = unsafe { look_on(state, look, pool, take, |what, n| counted[what as usize].set(counted[what as usize].get() + n)) };
        (job, counted.map(|n| n.get()))
    }

    #[test]
    fn what_comes_while_it_looks_is_found_in_either_pool() {
        let state = State::new(0, vec![USUAL]);
        let long = Look { micros: 2_000_000, at_once: 1 };
        for from in [0, 1] {
            let pools = pools([8, 5]);
            let (job, counted) = std::thread::scope(|s| {
                let (state, at) = (&state, &raw const pools[0] as usize);
                let looks = s.spawn(move || look_for(state, long, unsafe { &*(at as *const Pool) }));
                while state.looking.0.load(Relaxed) == 0 {
                    std::thread::yield_now();
                }
                // One in the third queue and one in the fifth, which goes first.
                pools[from].queues()[4].put.fetch_add(1, Release);
                looks.join().unwrap()
            });
            assert_eq!((job, counted[What::Found as usize], counted[What::Nothing as usize]), (5000, 1, 0));
            assert!(counted[What::Looked as usize] < u64::from(long.micros) * state.ticks);
            assert_eq!(state.looking.0.load(Relaxed), 0);
        }
    }

    #[test]
    fn it_ends_when_its_time_is_over_or_the_engine_ends() {
        let (state, pools) = (State::new(0, vec![USUAL]), pools([8, 5]));
        let begun = Instant::now();
        let (job, counted) = look_for(&state, Look { micros: 3000, at_once: 1 }, &pools[1]);
        assert_eq!((job, counted[0], counted[1]), (0, 0, 1));
        assert!(begun.elapsed() >= Duration::from_micros(2900) && counted[2] >= 3000 * state.ticks);

        pools[1].runs.store(0, Relaxed);
        let begun = Instant::now();
        assert_eq!(look_for(&state, Look { micros: 60_000_000, at_once: 1 }, &pools[1]).0, 0);
        assert!(begun.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn only_so_many_look_on_at_the_same_time() {
        let (state, pools) = (State::new(0, vec![USUAL]), pools([8, 5]));
        pools[0].queues()[2].put.store(1, Relaxed);
        state.looking.0.store(4, Relaxed);
        assert_eq!(look_for(&state, Look { micros: 100, at_once: 4 }, &pools[0]), (0, [0; 3]));
        assert_eq!(look_for(&state, Look { micros: 0, at_once: ALL }, &pools[0]), (0, [0; 3]));
        assert_eq!(state.looking.0.load(Relaxed), 4);
        assert_eq!(look_for(&state, Look { micros: 100, at_once: 5 }, &pools[0]).0, 3000);
    }

    #[test]
    fn frames_are_told_apart_by_how_long_they_took() {
        let f = Frames::new();
        (0..980).for_each(|_| f.one(Duration::from_micros(16_640)));
        (0..15).for_each(|_| f.one(Duration::from_micros(25_000)));
        (0..5).for_each(|_| f.one(Duration::from_secs(1)));
        assert_eq!((f.count(), f.no_longer(500), f.no_longer(990), f.no_longer(999)), (1000, 16.6, 25.0, 204.7));
    }

    #[test]
    fn several_take_turns_once_the_world_is_there() {
        let state = State::new(0, vec![USUAL, Look { micros: 0, at_once: ALL }]);
        assert_eq!((state.now.load(Relaxed), state.look(LOADING)), (LOADING, USUAL));
        state.frame(Duration::from_millis(16));
        assert_eq!(state.now.load(Relaxed), 0);
        state.frame(Duration::from_millis(16));
        assert_eq!(state.now.load(Relaxed), 0);
        for turn in [1, 0, 1] {
            state.since.lock().unwrap().0 = Instant::now() - TURN;
            state.frame(Duration::from_millis(16));
            assert_eq!(state.now.load(Relaxed), turn);
        }
    }

    #[test]
    fn quiet_poll_split_applies_only_to_uncapped_long_looks() {
        assert_eq!(quiet_poll_split_ticks(USUAL, 3_600), Some(u64::from(QUIET_SPLIT_US) * 3_600));
        assert_eq!(quiet_poll_split_ticks(Look { micros: QUIET_SPLIT_US, at_once: ALL }, 3_600), None);
        assert_eq!(quiet_poll_split_ticks(Look { micros: 0, at_once: ALL }, 3_600), None);
        assert_eq!(quiet_poll_split_ticks(Look { micros: 30, at_once: 4 }, 3_600), None);
    }
}
