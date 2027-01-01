//! The engine's frames as the rest of the program counts them: which one it is at, how many a second the player wants at the most, whether the world
//! is drawn yet, and how fast they are shown.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::System::Threading::{WaitOnAddress, WakeByAddressAll};

use super::meanwhile::Meanwhile;
use super::slow::Slow;

/// Films, menus and the pictures while the game loads have a few hundred draws; the world has thousands.
const WORLD: u64 = 1000;
/// How often the log hears of the rate.
const SAID: Duration = Duration::from_secs(5);

/// Nought: as many as the engine likes.
static MOST: AtomicU32 = AtomicU32::new(0);
static BEGUN: AtomicU64 = AtomicU64::new(0);
static IN_THE_WORLD: AtomicBool = AtomicBool::new(false);

/// At most so many frames a second from here on, as the engine's settings have it; none: as many as the engine likes.
pub fn limit(most: Option<u32>) {
    MOST.store(most.unwrap_or(0), Relaxed);
}

/// Whether the menus go on at [`MENUS`] frames a second at the least (`menus_60`), and whether one is open.
static MENUS_FAST: AtomicBool = AtomicBool::new(false);
static MENU: AtomicBool = AtomicBool::new(false);
const MENUS: u32 = 60;

pub(crate) fn set_menus_fast(on: bool) {
    MENUS_FAST.store(on, Relaxed);
}

fn in_a_menu(limit: u32, menu: bool) -> u32 {
    if menu { limit.max(MENUS) } else { limit }
}

/// Once a frame, on the thread that looks after the engine's settings: while the pause menu or the map is open, and the player wants that, the limit is
/// no less than [`MENUS`]. The engine's time never goes on by less than one frame of the limit, so that step ([`step`], in seconds) has to follow, or its
/// menus would run twice as fast. Only the two are touched, not the setting: that one the engine may write into its file.
///
/// # Safety
/// `step` is the engine's number.
pub(crate) unsafe fn menus(open: impl FnOnce() -> bool, step: *mut f32) {
    let limit = MOST.load(Relaxed);
    let was = MENU.load(Relaxed);
    let now = MENUS_FAST.load(Relaxed) && limit > 0 && limit < MENUS && open();
    if !was && !now {
        return;
    }
    // SAFETY: by contract; an aligned number, which the engine only reads elsewhere.
    unsafe {
        let has = step.read_volatile();
        let [own, fast] = [limit, MENUS].map(|n| 1.0 / n.max(1) as f32);
        // (Another number is somebody else's.)
        if ![own, fast].iter().any(|n| (has - n).abs() < 1e-4) {
            MENU.store(false, Relaxed);
            return;
        }
        let wanted = if now { fast } else { own };
        if has != wanted {
            step.write_volatile(wanted);
        }
    }
    MENU.store(now, Relaxed);
}

pub(crate) fn most() -> Option<u32> {
    if super::idle::rests() {
        return Some(super::idle::RATE);
    }
    let asked = Some(MOST.load(Relaxed)).filter(|&n| n > 0).map(|n| in_a_menu(n, MENU.load(Relaxed)));
    [asked, for_screen(), super::behind::most()].into_iter().flatten().min()
}

/// How many pictures the window's screen shows a second; nought: not known.
static SCREEN: AtomicU32 = AtomicU32::new(0);
static UNDER_SCREEN: AtomicBool = AtomicBool::new(false);

/// The window is on a screen that shows so many a second. (Windows says 0 or 1 where it does not know.)
pub(crate) fn screen_shows(hertz: u32) {
    SCREEN.store(if hertz > 1 { hertz } else { 0 }, Relaxed);
}

/// Fewer frames where the finished ones, generated ones too, would be more than the screen shows (`stay_under_screen`).
pub(crate) fn keep_under_screen(on: bool) {
    UNDER_SCREEN.store(on, Relaxed);
}

/// The most of the engine's frames a second that a screen of `hertz` shows with `made` more to each: with a little to spare, for one that follows
/// the frames tears at its own rate (116 for 120 and 138 for 144, as `frame_rate` has them). Fewer than 30 nobody wants to play with.
fn under(hertz: u32, made: u32) -> u32 {
    const LEAST: u32 = 30;
    ((hertz - hertz.saturating_mul(hertz).div_ceil(3600).min(hertz)) / (made + 1)).max(LEAST)
}

/// That for this screen now, if the player wants it.
fn for_screen() -> Option<u32> {
    let hertz = Some(SCREEN.load(Relaxed)).filter(|&hertz| hertz > 0 && UNDER_SCREEN.load(Relaxed))?;
    Some(under(hertz, super::generate::to_a_frame()))
}

/// The screen's rate is what holds the frames back, and not the limit the player set.
pub(crate) fn screen_holds() -> bool {
    !super::idle::rests() && super::behind::most().is_none() && for_screen().is_some_and(|few| match MOST.load(Relaxed) {
        0 => true,
        asked => few < asked,
    })
}

/// For the menu's row.
pub(crate) fn screen_status() -> String {
    let (hertz, made) = (SCREEN.load(Relaxed), super::generate::to_a_frame());
    if hertz == 0 {
        return "Windows does not say how many pictures this screen shows a second, so nothing is held back".into();
    }
    let few = under(hertz, made);
    let all = few * (made + 1);
    let too_many = if all > hertz { ": still more than it shows, so choose a lower frame generation" } else { "" };
    match made {
        0 => format!("This screen shows {hertz} a second: at most {few} frames"),
        _ => format!("This screen shows {hertz} a second: at most {few} real frames, {all} with frame generation{too_many}"),
    }
}

/// All draws since the start, up to the frame that ended last.
pub(super) fn drawn() -> u64 {
    DRAWN.load(Relaxed)
}

/// The number of the frame the engine is at.
pub fn now() -> u64 {
    BEGUN.load(Relaxed)
}

/// The world has been drawn: the game is past its menus.
pub fn world_drawn() -> bool {
    IN_THE_WORLD.load(Relaxed)
}

/// A frame begins: its number.
pub(super) fn begins(_: Duration) -> u64 {
    BEGUN.fetch_add(1, Relaxed) + 1
}

/// All draws since the start.
static DRAWN: AtomicU64 = AtomicU64::new(0);

/// A frame is over; `draws`: all since the start.
pub(super) fn ends(draws: u64) {
    if draws.saturating_sub(DRAWN.swap(draws, Relaxed)) >= WORLD {
        IN_THE_WORLD.store(true, Relaxed);
    }
}

/// How many the window has shown.
pub(super) fn so_far() -> u64 {
    SHOWN.all.load(Relaxed)
}

/// Sleeps until it has shown more than `shown`, for `time` at the most; how many then (none: no more than that).
pub(super) fn next(shown: u64, time: Duration) -> Option<u64> {
    let until = Instant::now() + time;
    loop {
        let now = so_far();
        if now != shown {
            return Some(now);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        // (In whole milliseconds, and none would be no wait at all.)
        let left = (left.as_micros().div_ceil(1000)).min(1000) as u32;
        // SAFETY: the word, and what it was, for as long as the call takes. (It comes back at once if that is not what is there any more.)
        let _ = unsafe { WaitOnAddress(SHOWN.all.as_ptr().cast(), (&raw const shown).cast(), 8, Some(left)) };
    }
}

/// What the window was given in the last second, and whether it was generated.
static GIVEN: Mutex<Given> = Mutex::new(Given(VecDeque::new()));

struct Given(VecDeque<(Instant, bool)>);

impl Given {
    fn one(&mut self, now: Instant, generated: bool) {
        self.0.push_back((now, generated));
        self.old(now);
    }

    fn old(&mut self, now: Instant) {
        while self.0.front().is_some_and(|&(at, _)| now.saturating_duration_since(at) >= Duration::from_secs(1)) {
            self.0.pop_front();
        }
    }

    fn rate(&mut self, now: Instant) -> Option<u32> {
        self.old(now);
        self.0.iter().any(|&(_, generated)| generated).then_some(self.0.len() as u32)
    }
}

/// The window was given a picture: one of the engine's, or a generated one between two of them.
pub(super) fn given(generated: bool) {
    GIVEN.lock().unwrap_or_else(PoisonError::into_inner).one(Instant::now(), generated);
}

/// How many pictures it was given in the last second, the generated ones too (none: there were none of those).
pub fn with_generated() -> Option<u32> {
    GIVEN.lock().unwrap_or_else(PoisonError::into_inner).rate(Instant::now())
}

/// How long one takes lately (nought: nobody knows yet).
pub(super) fn usual() -> Duration {
    SHOWN.usual()
}

/// It shows another one.
pub(super) fn shown() {
    static RATE: Mutex<Option<Rate>> = Mutex::new(None);
    let (now, drawn) = (Instant::now(), DRAWN.load(Relaxed));
    #[cfg(feature = "bench-remote")]
    let gone;
    each(now, drawn);
    let (past, slow, felt) = {
        let mut rate = RATE.lock().unwrap_or_else(PoisonError::into_inner);
        let rate = rate.get_or_insert_with(|| Rate::from(now, Duration::ZERO, drawn));
        let (took, usual) = (now.saturating_duration_since(rate.last), SHOWN.usual());
        SHOWN.one(took);
        #[cfg(feature = "bench-remote")]
        {
            gone = took;
        }
        if world_drawn() {
            crate::engine::jobs::frame(took);
        }
        let since = rate.meanwhile.frame();
        // (What the engine's thread made is shown one or two frames later.)
        let felt = rate.slow.frame(so_far(), took, usual).filter(|_| world_drawn()).map(|line| {
            let parts = [super::tick::longest(took + 2 * usual), since.map(|s| s.to_string())];
            (line, parts.into_iter().flatten().map(|p| format!("; {p}")).collect::<String>())
        });
        let past = rate.one(now, drawn);
        let slow = if past.is_some() { rate.slow.told() } else { Vec::new() };
        (past, slow, felt)
    };
    #[cfg(feature = "bench-remote")]
    crate::bench_remote::shown(so_far(), gone, drawn, super::card::memory);
    if let Some((line, pc)) = felt {
        let memory = super::card::memory().map_or(String::new(), |memory| format!("; {}", super::card::memory_line(memory)));
        tracing::info!("{line}{memory}; the driver's own threads worked {:.1} ms a second lately{pc}", super::driver::lately());
    }
    if let Some(past) = past {
        let memory = super::card::memory();
        let all = with_generated().map_or(String::new(), |n| format!("; {n} fps with generated ones"));
        tracing::info!("{past}{all}{}", memory.map_or(String::new(), |memory| format!("; {}", super::card::memory_line(memory))));
        slow.iter().for_each(|long| tracing::info!("{long}"));
        let mut times: Vec<_> = SHOWN.back().take(past.frames as usize).map(ms).collect();
        crate::session::figures(&mut times, past.gone, past.draws, memory);
    }
}

/// `CLANCY_FRAME_TIMES=<file>`: a line for each picture the window shows: milliseconds since the first, how long it took, all draws so far, whether the
/// world is drawn and whether the player sits in a vehicle. For comparing two builds.
fn each(now: Instant, drawn: u64) {
    use std::io::Write;
    struct Lines {
        to: std::io::BufWriter<std::fs::File>,
        first: Instant,
        last: Instant,
        written: Instant,
    }
    static LINES: Mutex<Option<Option<Lines>>> = Mutex::new(None);
    let mut lines = LINES.lock().unwrap_or_else(PoisonError::into_inner);
    let lines = lines.get_or_insert_with(|| {
        let path = std::env::var_os("CLANCY_FRAME_TIMES").filter(|path| !path.is_empty())?;
        let file = std::fs::File::create(&path).inspect_err(|e| tracing::warn!("CLANCY_FRAME_TIMES: {}: {e}", path.display())).ok()?;
        let mut to = std::io::BufWriter::new(file);
        writeln!(to, "time_ms,frame_ms,draws,world,driving").ok()?;
        Some(Lines { to, first: now, last: now, written: now })
    });
    let Some(lines) = lines else { return };
    let since = |from: Instant| now.saturating_duration_since(from).as_secs_f64() * 1000.0;
    let world = world_drawn();
    let driving = world && clancy_native_input::player_in_vehicle();
    let _ = writeln!(lines.to, "{:.3},{:.3},{drawn},{},{}", since(lines.first), since(lines.last), u8::from(world), u8::from(driving));
    lines.last = now;
    if since(lines.written) >= 1000.0 {
        lines.written = now;
        let _ = lines.to.flush();
    }
}

fn ms(microseconds: u32) -> f32 {
    microseconds as f32 / 1000.0
}

/// The frames the window has shown: how many, and how long the last of them took (microseconds), each in the place its number leaves over.
struct Shown {
    all: AtomicU64,
    took: [AtomicU32; 1 << 14],
}

static SHOWN: Shown = Shown { all: AtomicU64::new(0), took: [const { AtomicU32::new(0) }; 1 << 14] };

impl Shown {
    /// One more. (One thread shows them.)
    fn one(&self, took: Duration) {
        let n = self.all.load(Relaxed);
        self.took[n as usize % self.took.len()].store(took.as_micros().try_into().unwrap_or(u32::MAX), Relaxed);
        self.all.store(n + 1, Relaxed);
        // SAFETY: only the address counts.
        unsafe { WakeByAddressAll(self.all.as_ptr().cast()) };
    }

    /// The one in the middle of the last ninety, by how long they took: a few long ones do not change that.
    fn usual(&self) -> Duration {
        let mut last = [0; 90];
        let n = self.back().zip(&mut last).map(|(took, to)| *to = took).count();
        if n < last.len() / 3 {
            return Duration::ZERO;
        }
        Duration::from_micros(u64::from(*last[..n].select_nth_unstable(n / 2).1))
    }

    /// How long they took, from the last one back. (The first is left out: nobody knows how long it took. So is the one whose place the next gets.)
    fn back(&self) -> impl Iterator<Item = u32> {
        let all = self.all.load(Relaxed);
        (all.saturating_sub(self.took.len() as u64 - 1).max(1)..all).rev().map(|n| self.took[n as usize % self.took.len()].load(Relaxed))
    }

    fn last_minute(&self) -> Vec<f32> {
        let mut gone = 0;
        let within = |&t: &u32| {
            let within = gone < 60_000_000u64;
            gone += u64::from(t);
            within
        };
        let mut times: Vec<_> = self.back().take_while(within).map(ms).collect();
        times.reverse();
        times
    }
}

/// How long the frames of the last minute took, in milliseconds, the oldest first. (Of very many the last.)
pub fn last_minute() -> Vec<f32> {
    SHOWN.last_minute()
}

/// How fast frames come.
struct Rate {
    since: Instant,
    last: Instant,
    /// The draws there had been when it began.
    drawn: u64,
    frames: u32,
    longest: Duration,
    /// How long one took in the time before (nought: nobody knows), and how many have taken more than twice that since: what a player feels.
    usual: Duration,
    long: u32,
    slow: Slow,
    meanwhile: Meanwhile,
}

/// Some seconds of frames.
struct Past {
    frames: u32,
    gone: Duration,
    longest: Duration,
    long: u32,
    draws: u64,
}

impl std::fmt::Display for Past {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (each, longest) = (self.gone.as_secs_f64() / f64::from(self.frames), self.longest.as_secs_f64());
        write!(f, "{:.1} fps, {:.1} ms a frame, the longest {:.1} ms", 1.0 / each, each * 1000.0, longest * 1000.0)?;
        if self.long > 0 { write!(f, ", {} long", self.long) } else { Ok(()) }
    }
}

impl Rate {
    fn from(now: Instant, usual: Duration, drawn: u64) -> Rate {
        Rate { since: now, last: now, drawn, frames: 0, longest: Duration::ZERO, usual, long: 0, slow: Slow::default(), meanwhile: Meanwhile::default() }
    }

    /// Another frame, with so many draws since the start; what the last seconds were like, if it is time to say so.
    fn one(&mut self, now: Instant, drawn: u64) -> Option<Past> {
        let took = now.saturating_duration_since(self.last);
        // (The one it begins with took no time that anybody knows of.)
        self.frames += u32::from(now != self.since);
        self.last = now;
        self.longest = self.longest.max(took);
        self.long += u32::from(!self.usual.is_zero() && took > 2 * self.usual);
        let gone = now.saturating_duration_since(self.since);
        if gone < SAID || self.frames == 0 {
            return None;
        }
        let past = Past { frames: self.frames, gone, longest: self.longest, long: self.long, draws: drawn.saturating_sub(self.drawn) };
        let (slow, meanwhile) = (std::mem::take(&mut self.slow), std::mem::take(&mut self.meanwhile));
        *self = Rate { slow, meanwhile, ..Rate::from(now, gone / past.frames, drawn) };
        Some(past)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_goes_on_faster_and_the_engines_step_with_it() {
        assert_eq!([(30, true), (30, false), (120, true)].map(|(n, menu)| in_a_menu(n, menu)), [60, 30, 120]);
        let before = MOST.swap(30, Relaxed);
        let mut step = 1.0 / 30.0;
        // SAFETY: a number of our own.
        let mut frame = |open: bool, step: &mut f32| unsafe { menus(|| open, step) };
        frame(true, &mut step);
        assert_eq!(step, 1.0 / 30.0, "off by itself");
        set_menus_fast(true);
        frame(true, &mut step);
        assert_eq!((step, MENU.load(Relaxed)), (1.0 / 60.0, true));
        // The engine takes over settings meanwhile.
        step = 1.0 / 30.0;
        frame(true, &mut step);
        assert_eq!(step, 1.0 / 60.0);
        frame(false, &mut step);
        assert_eq!((step, MENU.load(Relaxed)), (1.0 / 30.0, false));
        step = 0.5;
        frame(true, &mut step);
        assert_eq!((step, MENU.load(Relaxed)), (0.5, false), "that is not the number we know");
        set_menus_fast(false);
        MOST.store(before, Relaxed);
    }

    #[test]
    fn the_rate_is_said_every_few_seconds_with_the_longest_frame() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut rate = Rate::from(start, Duration::ZERO, 700);
        // (Each frame has five draws.)
        let mut drawn = 700;
        let mut one = |rate: &mut Rate, now| {
            drawn += 5;
            rate.one(now, drawn).map(|past| (past.to_string(), past.frames, past.draws))
        };
        assert_eq!(one(&mut rate, start), None);
        // Twenty a second, one of them late. (Nobody knows yet what is usual.)
        let said: Vec<_> = (1..=97).map(|i| i * 50).chain([4990, 5000, 5050]).filter_map(|ms| one(&mut rate, at(ms))).collect();
        assert_eq!(said, [("19.8 fps, 50.5 ms a frame, the longest 140.0 ms".to_owned(), 99, 500)]);
        // The next count begins where that one ended, and knows what is usual.
        assert_eq!((rate.since, rate.frames, rate.usual), (at(5000), 1, Duration::from_millis(5000) / 99));
        let said: Vec<_> = [5140, 5200, 5310].into_iter().chain((7..=100).map(|i| 5010 + i * 50)).filter_map(|ms| one(&mut rate, at(ms))).collect();
        assert_eq!(said, [("19.6 fps, 51.1 ms a frame, the longest 110.0 ms, 1 long".to_owned(), 98, 490)]);
        assert_eq!(one(&mut rate, at(17000)), Some(("0.1 fps, 6990.0 ms a frame, the longest 6990.0 ms, 1 long".to_owned(), 1, 5)));
    }

    #[test]
    fn generated_ones_are_counted_beside_the_engine_s() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut given = Given(VecDeque::new());
        (0..100).for_each(|i| given.one(at(i * 20), false));
        assert_eq!(given.rate(at(1980)), None, "none of them is generated");
        (0..200).for_each(|i| given.one(at(2000 + i * 10), i % 2 == 0));
        assert_eq!(given.rate(at(3990)), Some(100));
        assert_eq!(given.rate(at(9000)), None);
    }

    #[test]
    fn the_last_minute_is_kept_frame_by_frame() {
        let shown = Shown { all: AtomicU64::new(0), took: [const { AtomicU32::new(0) }; 1 << 14] };
        let one = |ms| shown.one(Duration::from_millis(ms));
        assert!(shown.last_minute().is_empty());
        one(9000);
        assert!(shown.last_minute().is_empty(), "nobody knows how long the first took");
        [16, 17, 300].into_iter().for_each(one);
        assert_eq!(shown.last_minute(), [16.0, 17.0, 300.0]);
        // Seconds long each: no more of them than a minute has.
        (0..100).for_each(|_| one(7000));
        assert_eq!(shown.last_minute(), [7000.0; 9]);
        // Very fast ones: the last there is room for.
        (0..40_000).for_each(|i| one(1 + i / 39_999));
        let fast = shown.last_minute();
        assert_eq!((fast.len(), fast[0], fast[fast.len() - 1]), ((1 << 14) - 1, 1.0, 2.0));
    }

    #[test]
    fn what_is_usual_a_few_long_ones_do_not_change() {
        let shown = Shown { all: AtomicU64::new(0), took: [const { AtomicU32::new(0) }; 1 << 14] };
        let some = |n, ms| (0..n).for_each(|_| shown.one(Duration::from_millis(ms)));
        some(30, 16);
        assert_eq!(shown.usual(), Duration::ZERO, "too few");
        some(1, 16);
        assert_eq!(shown.usual(), Duration::from_millis(16));
        some(20, 300);
        some(60, 17);
        assert_eq!(shown.usual(), Duration::from_millis(17));
        // It follows when they get longer for good.
        some(44, 40);
        assert_eq!(shown.usual(), Duration::from_millis(17));
        some(2, 40);
        assert_eq!(shown.usual(), Duration::from_millis(40));
    }

    #[test]
    fn who_waits_for_the_next_wakes_when_it_is_shown_or_late() {
        let shown = so_far();
        let began = Instant::now();
        assert_eq!(next(shown, Duration::from_millis(30)), None);
        assert!(began.elapsed() >= Duration::from_millis(30));
        let waits = std::thread::spawn(move || next(shown, Duration::from_secs(20)));
        std::thread::sleep(Duration::from_millis(20));
        SHOWN.one(Duration::from_millis(16));
        assert_eq!(waits.join().unwrap(), Some(shown + 1));
        assert_eq!(next(shown, Duration::ZERO), Some(shown + 1));
    }

    #[test]
    fn the_world_is_a_frame_of_many_draws() {
        for draws in [300, 900, 1899] {
            ends(draws);
            assert!(!world_drawn());
        }
        ends(2899);
        ends(2900);
        assert!(world_drawn());
        limit(Some(75));
        assert_eq!(most(), Some(75));
        limit(None);
        assert_eq!(most(), None);
        // A screen that shows fewer than that (no pictures are generated in tests).
        screen_shows(60);
        assert_eq!(most(), None);
        keep_under_screen(true);
        assert_eq!((most(), screen_holds()), (Some(59), true));
        limit(Some(40));
        assert_eq!((most(), screen_holds()), (Some(40), false));
        assert_eq!(screen_status(), "This screen shows 60 a second: at most 59 frames");
        // One nothing is known of.
        screen_shows(1);
        assert_eq!((most(), screen_holds()), (Some(40), false));
        keep_under_screen(false);
        limit(None);
    }

    #[test]
    fn the_finished_frames_stay_under_the_screens_rate() {
        assert_eq!([60, 120, 144, 165, 240].map(|hertz| under(hertz, 0)), [59, 116, 138, 157, 224]);
        assert_eq!([(144, 1), (144, 3), (240, 3), (165, 2)].map(|(hertz, made)| under(hertz, made)), [69, 34, 56, 52]);
        // Four to each of 30 are more than a screen of 60 shows: the game still gets its 30.
        assert_eq!((under(60, 3), under(24, 0), under(5000, 0)), (30, 30, 30));
    }
}
