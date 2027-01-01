//! The end of the game (docs/PC_SYSTEM.md, "The end").
//!
//! The player closes the window, the game ends itself or begins anew, or something in it breaks. In each case what it wants kept has to be on
//! disk and what the gamepads do has to stop; then the process goes at once, with all of its threads as they are: nothing of theirs is
//! taken down, for they run until the last moment.
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessId, TerminateProcess, WaitForSingleObject};

use super::imports::Ours;
use super::tasks::lock;
use super::{saves, text};

/// How long the engine may take to put itself aside, and how long the saves may. (They wait for others: [`super::patience`].)
const ASIDE: Duration = Duration::from_secs(1);
const SAVES: Duration = Duration::from_secs(8);

pub(super) fn imports() -> Vec<Ours> {
    const NOTICES: [&str; 2] = ["api-ms-win-core-psm-appnotify-l1-1-0.dll", "api-ms-win-core-psm-appnotify-l1-1-1.dll"];
    const RUNTIME: &str = "api-ms-win-crt-runtime-l1-1-0.dll";
    const DEBUG: &str = "api-ms-win-core-debug-l1-1-0.dll";
    vec![
        (NOTICES[0], "RegisterAppStateChangeNotification", when_put_aside as *const () as usize),
        (NOTICES[0], "UnregisterAppStateChangeNotification", no_longer as *const () as usize),
        (NOTICES[1], "RegisterAppConstrainedChangeNotification", never as *const () as usize),
        (NOTICES[1], "UnregisterAppConstrainedChangeNotification", no_longer as *const () as usize),
        (RUNTIME, "exit", leave as *const () as usize),
        (RUNTIME, "abort", given_up as *const () as usize),
        (RUNTIME, "terminate", given_up as *const () as usize),
        ("api-ms-win-core-processthreads-l1-1-0.dll", "TerminateProcess", terminate as *const () as usize),
        ("api-ms-win-core-errorhandling-l1-1-0.dll", "SetUnhandledExceptionFilter", filter as *const () as usize),
        (DEBUG, "OutputDebugStringA", said as *const () as usize),
    ]
}

/// Where the engine writes to address nought on purpose, to end itself: when it has made no progress for half a minute ([`super::window`]). The first
/// two are routines that the thread with the clock calls before it would do so itself, at the other two.
const STOOD_STILL: [usize; 4] = [0x23C_F683, 0x29E_0880, 0x221_5C35, 0x221_5DA9];

/// Where the engine stops the game itself (int3), and why, as far as that is known. The launcher says the same if it was at the start.
const KNOWN_ENDS: [(usize, &str); 4] = [
    (0x247_3E88, "the picture needs more room at one time than there is; a lower DLSS mode or lower quality options need less"),
    (0x3_1F50, "a frame's memory was full"),
    (0x1CE_6E13, "a file of the game is damaged, or not the original one"),
    (0x4DA_6315, "what a file of the game holds could not be unpacked; it may be damaged"),
];

/// Where the engine reads what is not there, and why (no stop of its own; `engine/entry_type.rs` has the rest).
const NO_TYPE: (usize, &str) = (0x56_EDAB, "a pack of the game holds a file of no known type; it is damaged, or not the original one");

/// What the log says of an end at `at`: why, if that is known, and where. (What was in the registers and who called is said after it.)
fn ends_here(at: usize, base: usize) -> String {
    let place = at.wrapping_sub(base);
    match KNOWN_ENDS.iter().find(|stop| stop.0 == place) {
        Some((_, why)) => format!("the game ends here: {why} (it stops itself at +{place:x})"),
        None if place == NO_TYPE.0 => format!("the game ends here: {} (a crash at {})", NO_TYPE.1, clancy_native_loader::locate(at)),
        None => format!("the game ends here: a crash at {}", clancy_native_loader::locate(at)),
    }
}

/// Ours has its say when the game ends without being asked.
pub(super) fn install() {
    #[cfg(clancy_profile_train)]
    super::training::begin();
    clancy_native_loader::before_a_crash_ends_it(crashed);
    clancy_native_loader::before_a_crash_is_written(waits_for_the_card);
}

/// The process is about to end, for the code at `at` crashed. What was handed in to be saved still goes to disk, and nothing goes on shaking.
fn crashed(at: usize) {
    within(Duration::from_secs(1), super::shortcuts::restore);
    // (The thread that ends the game only looks at the clock. What the others wait for is what one wants to know.)
    if STOOD_STILL.contains(&at.wrapping_sub(super::base())) {
        within(Duration::from_secs(4), stood_still);
    } else {
        within(Duration::from_secs(4), move || {
            tracing::error!("{}", ends_here(at, super::base()));
            // (No error: the launcher tells the player the last one of those.)
            if let Some(calls) = clancy_native_loader::calls_of_the_crash() {
                tracing::warn!("in the registers then: {calls}");
            }
        });
        if let Some(pipeline) = crate::render::being_set() {
            // SAFETY: this thread waits here, in its crash. (Should that take too long, the process is over soon after.)
            within(Duration::from_secs(4), move || tracing::error!("this thread was setting a pipeline in a list: {}", unsafe { pipeline.words() }));
        }
    }
    within(Duration::from_secs(4), clancy_native_core::logging::written);
    within(Duration::from_secs(4), last_things);
}

/// The card's device is gone, and somebody is finding out why.
static CARD_IS_GONE: AtomicBool = AtomicBool::new(false);

pub(crate) fn card_is_gone() {
    CARD_IS_GONE.store(true, Release);
}

/// Whether it is so by then. (In players' reports the card was found to be gone a tenth of a second after the game's half minute was over, and they
/// named the game's own way out for it.)
fn comes_within(time: Duration, what: &AtomicBool) -> bool {
    let began = std::time::Instant::now();
    while !what.load(Acquire) {
        if began.elapsed() >= time {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Before the crash at `at` is written down. The game ends itself after half a minute without a frame, which looks like a crash of its own. If it is the
/// card that is gone, whoever is finding out why gets the time for that, writes it down and ends the game ([`lost`]).
fn waits_for_the_card(at: usize) {
    const LONGEST: Duration = Duration::from_secs(60);
    if STOOD_STILL.contains(&at.wrapping_sub(super::base())) && comes_within(Duration::from_secs(4), &CARD_IS_GONE) {
        std::thread::sleep(LONGEST);
        lost("nothing that was sent to the card comes back; the card's device is gone, and Windows did not say why within a minute");
    }
}

/// Who waits for whom, and whether it is the card.
fn stood_still() {
    tracing::error!("the game has stood still for half a minute and ends itself; {}; this is where its threads are:", crate::render::how_far());
    clancy_native_loader::dump_stacks();
}

/// Has a thread of its own do it, and waits so long for that at the most: whoever crashed may hold what it needs. Whether it was done.
fn within(time: Duration, f: impl FnOnce() + Send + 'static) -> bool {
    let (done, ready) = mpsc::channel();
    let f = move || {
        f();
        let _ = done.send(());
    };
    std::thread::Builder::new().name("pc-end".into()).spawn(f).is_ok() && ready.recv_timeout(time).is_ok()
}

/// What else is to stop at the end: gamepads that shake.
static STOPS: OnceLock<fn()> = OnceLock::new();
pub(super) fn stops(stop: fn()) {
    let _ = STOPS.set(stop);
}

// ---- The engine's side -------------------------------------------------------------------------------------------------------------------

/// The engine's routine for the console's notice that a game is put aside (1) or goes on (0).
type Routine = extern "system" fn(aside: u8, context: usize);
static ROUTINES: Mutex<Vec<(u64, Routine, usize)>> = Mutex::new(Vec::new());
static NUMBER: AtomicU64 = AtomicU64::new(1);

extern "system" fn when_put_aside(routine: Option<Routine>, context: usize, out: *mut u64) -> u32 {
    const REFUSED: u32 = 87;
    let (Some(routine), false) = (routine, out.is_null()) else { return REFUSED };
    let number = NUMBER.fetch_add(1, Relaxed);
    lock(&ROUTINES).push((number, routine, context));
    // SAFETY: the engine's place for it.
    unsafe { out.write(number) };
    0
}

/// (A PC takes nothing away from a game that is not in front.)
extern "system" fn never(_: usize, _: usize, out: *mut u64) -> u32 {
    if !out.is_null() {
        // SAFETY: as above.
        unsafe { out.write(NUMBER.fetch_add(1, Relaxed)) };
    }
    0
}

extern "system" fn no_longer(number: u64) {
    lock(&ROUTINES).retain(|routine| routine.0 != number);
}

// ---- The end -----------------------------------------------------------------------------------------------------------------------------

/// Ends the game: it is told, its saves go to disk, and the process ends. Returns at once; a second wish changes nothing.
pub fn end(why: &str) {
    end_then(why, || {});
}

/// The same, and `then` right before the process is gone.
fn end_then(why: &str, then: impl FnOnce() + Send + 'static) {
    static ENDS: AtomicBool = AtomicBool::new(false);
    if ENDS.swap(true, AcqRel) {
        return;
    }
    tracing::info!("the game ends: {why}");
    crate::render::streamline::ended_in_good_order();
    // (Not on the thread that asks: the engine may wait for that one while it puts itself aside.)
    let end = move || {
        let routines = lock(&ROUTINES).clone();
        let (done, ready) = mpsc::channel();
        let told = move || {
            for (_, routine, context) in routines {
                routine(1, context);
            }
            let _ = done.send(());
        };
        if std::thread::Builder::new().name("pc-aside".into()).spawn(told).is_ok() && ready.recv_timeout(ASIDE).is_err() {
            tracing::info!("the engine did not put itself aside in time");
        }
        crate::render::beside::over();
        last_things();
        then();
        gone(0);
    };
    if std::thread::Builder::new().name("pc-end".into()).spawn(end).is_err() {
        gone(1);
    }
}

fn last_things() {
    crate::player::playtime::checkpoint();
    if !saves::settle(SAVES) {
        tracing::warn!("saves: not everything handed in is on disk yet, and the game ends");
    }
    #[cfg(clancy_profile_train)]
    super::training::write();
    if let Some(stop) = STOPS.get() {
        stop();
    }
}

/// The process ends at once. (In good order the drivers in it would clean up first: that takes seconds, is of no use to anybody, and may fail.)
pub(crate) fn gone(code: u32) -> ! {
    super::shortcuts::restore();
    clancy_native_core::logging::written();
    // SAFETY: this process; nothing runs on after it.
    unsafe { TerminateProcess(GetCurrentProcess(), code) };
    unreachable!("the process has ended")
}

/// The game ends itself.
extern "system" fn leave(code: i32) -> ! {
    tracing::info!("the game ends itself ({code}), asked at {}", from());
    crate::render::beside::over();
    last_things();
    gone(code as u32)
}

extern "system" fn terminate(process: HANDLE, code: u32) -> i32 {
    // SAFETY: plain questions about a handle of the game's.
    let own = unsafe { GetProcessId(process) } == std::process::id();
    if own {
        leave(code as i32);
    }
    // SAFETY: as the game wants it.
    unsafe { TerminateProcess(process, code) }
}

/// The game or a library of it cannot go on.
extern "system" fn given_up() -> ! {
    const ABORTED: u32 = 3;
    clancy_native_loader::log_crash(&format!("the game gave up, at {}", from()));
    last_things();
    gone(ABORTED)
}

/// The card stopped answering: what is known of that is written down, and the game ends.
pub(crate) fn lost(what: &str) -> ! {
    const REMOVED: u32 = 0x887A_0005;
    static ENDS: AtomicBool = AtomicBool::new(false);
    if ENDS.swap(true, AcqRel) {
        // (Somebody else is at it, and ends the process.)
        loop {
            std::thread::park();
        }
    }
    tracing::error!("{}: {what}", crate::session::LOST);
    clancy_native_loader::log_crash(&format!("clancy: host GPU failure: {what}"));
    last_things();
    gone(REMOVED)
}

/// Who called whoever calls this, in the log's words.
fn from() -> String {
    let mut up = [std::ptr::null_mut::<c_void>(); 4];
    // SAFETY: room for as many as asked for.
    let n = unsafe { windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace(2, 4, up.as_mut_ptr(), std::ptr::null_mut()) };
    up[..usize::from(n)].iter().map(|&at| clancy_native_loader::locate(at as usize)).collect::<Vec<_>>().join(" < ")
}

/// The game's own reporter of crashes would send them somewhere: it is kept, and never called. (Ours writes them down.)
extern "system" fn filter(theirs: usize) -> usize {
    static THEIRS: AtomicUsize = AtomicUsize::new(0);
    THEIRS.swap(theirs, AcqRel)
}

/// What the game tells a debugger is kept for the report of a crash.
extern "system" fn said(line: *const c_char) {
    if let Some(line) = text(line) {
        clancy_native_loader::note_title_output(&line);
    }
}

// ---- Anew --------------------------------------------------------------------------------------------------------------------------------

/// For the new process: a handle of the one before it, which has to be gone first.
const AFTER: &str = "CLANCY_NATIVE_AFTER";

/// The first name after this one's that no log has: `x.log`, `x-again2.log`, `x-again3.log`.
fn next_log(log: &std::path::Path) -> Option<std::path::PathBuf> {
    let stem = log.file_stem()?.to_str()?;
    let first = stem.rsplit_once("-again").filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(stem, |(first, _)| first);
    (2..1000).map(|n| log.with_file_name(format!("{first}-again{n}.log"))).find(|next| !next.exists())
}

/// A name no log has yet, for a process that works for this one beside it: `x-pipelines.log`, `x-pipelines2.log`. (Every process begins its log anew:
/// with this one's name it would take away what this one has said by then.)
pub(crate) fn log_beside(what: &str) -> Option<std::path::PathBuf> {
    free_name(std::path::Path::new(&std::env::var_os("CLANCY_LOG_FILE")?), what)
}

fn free_name(log: &std::path::Path, what: &str) -> Option<std::path::PathBuf> {
    let stem = log.file_stem()?.to_str()?;
    let name = |n: u32| if n == 1 { format!("{stem}-{what}.log") } else { format!("{stem}-{what}{n}.log") };
    (1..100).map(|n| log.with_file_name(name(n))).find(|free| !free.exists())
}

/// `new` begins once this process is gone: the two must not have the same files.
pub(crate) fn waits_for_us(new: &mut std::process::Command) {
    let mut this: HANDLE = std::ptr::null_mut();
    // SAFETY: a handle of this process that the new one inherits.
    let handed = unsafe {
        let own = GetCurrentProcess();
        DuplicateHandle(own, own, own, &mut this, 0, 1, DUPLICATE_SAME_ACCESS) != 0
    };
    // (Its log would be written over this one's, which may be the one that matters.)
    if let Some(log) = std::env::var_os("CLANCY_LOG_FILE").and_then(|log| next_log(std::path::Path::new(&log))) {
        new.env("CLANCY_LOG_FILE", log);
    }
    if handed {
        // (Clancy has another name for it, and would hand ours on to a process that has no such handle.)
        let own = std::env::current_exe().is_ok_and(|own| own == std::path::Path::new(new.get_program()));
        new.env_remove(AFTER).env(if own { AFTER } else { "CLANCY_RESTARTED_FROM" }, (this as usize).to_string());
    }
}

/// The game ends and begins anew with other arguments. (The program is the one that runs, whatever the console's name for it.)
pub(super) fn anew(_program: &str, arguments: &str) {
    use std::os::windows::process::CommandExt;
    let arguments = arguments.to_owned();
    begin_anew("it begins anew", move |new| {
        new.raw_arg(&arguments);
    });
}

/// The player wants the game to begin again, as it was started, but with these variables and without those.
pub(crate) fn again(with: Vec<(&'static str, String)>, without: Vec<String>) {
    begin_anew("the player has it begin again", move |new| {
        new.args(std::env::args_os().skip(1));
        without.iter().for_each(|name| {
            new.env_remove(name);
        });
        new.envs(with);
    });
}

fn begin_anew(why: &str, with: impl FnOnce(&mut std::process::Command) + Send + 'static) {
    end_then(why, move || {
        let begun = std::env::current_exe().and_then(|exe| {
            let mut new = std::process::Command::new(exe);
            // (What the menu's rows set is read from its file again; left there, it would count as the player's own.)
            crate::panels::set_by_rows().into_iter().for_each(|name| _ = new.env_remove(name));
            with(&mut new);
            waits_for_us(&mut new);
            new.spawn()
        });
        if let Err(e) = begun {
            tracing::error!("the game could not begin anew: {e}");
        }
    });
}

/// In a game begun anew: waits until the one before is gone, for the two must not have the same files.
pub fn after_the_one_before() {
    const AT_MOST: u32 = 30_000;
    let Some(before) = std::env::var(AFTER).ok().and_then(|handle| handle.parse::<usize>().ok()) else { return };
    // SAFETY: the process has one thread yet; the handle was inherited for this.
    unsafe {
        std::env::remove_var(AFTER);
        WaitForSingleObject(before as HANDLE, AT_MOST);
        CloseHandle(before as HANDLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_found_gone_a_little_late_still_counts() {
        static GONE: AtomicBool = AtomicBool::new(false);
        assert!(!comes_within(Duration::from_millis(50), &GONE));
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            GONE.store(true, Release);
        });
        assert!(comes_within(Duration::from_secs(10), &GONE));
    }

    /// What crashed may never let go of a lock.
    #[test]
    fn the_end_waits_for_a_while_only() {
        let held = std::sync::Arc::new(Mutex::new(false));
        let mine = held.lock().unwrap();
        let theirs = held.clone();
        let began = std::time::Instant::now();
        assert!(!within(Duration::from_millis(60), move || *theirs.lock().unwrap() = true));
        assert!(began.elapsed() < Duration::from_secs(5) && !*mine);
        drop(mine);
        assert!(within(Duration::from_secs(20), || ()));
    }

    /// A crash has the address of the code that wrote, not of who called that.
    #[test]
    #[ignore = "needs the game's program (CLANCY_NATIVE_TEST_PROGRAM)"]
    fn the_game_ends_itself_where_it_is_looked_for() {
        const WRITES_TO_NOUGHT: [u8; 7] = [0xC7, 0x04, 0x25, 0, 0, 0, 0];
        let file = std::fs::read(std::env::var("CLANCY_NATIVE_TEST_PROGRAM").unwrap()).unwrap();
        let info = clancy_native_pe::ImageInfo::parse(&file).unwrap();
        for place in STOOD_STILL {
            let at = info.rva_to_file_offset(place as u32).unwrap() as usize;
            assert_eq!(file[at..at + 7], WRITES_TO_NOUGHT, "+{place:#x}");
        }
        for (place, why) in KNOWN_ENDS {
            assert_eq!(file[info.rva_to_file_offset(place as u32).unwrap() as usize], 0xCC, "+{place:#x}: {why}");
        }
    }

    #[test]
    fn an_end_says_where_and_why() {
        assert!(ends_here(0x1_4247_3E88, 0x1_4000_0000).ends_with("lower quality options need less (it stops itself at +2473e88)"));
        assert!(ends_here(0x1_4056_EDAB, 0x1_4000_0000).contains("of no known type"));
        // Elsewhere, the library and the place in it.
        let ours = ends_here as *const () as usize;
        let said = ends_here(ours, 0x1_4000_0000);
        assert!(said.starts_with("the game ends here: a crash at ") && said.contains("+0x"), "{said}");
    }

    #[test]
    fn a_process_beside_this_one_has_a_log_of_its_own() {
        let folder = std::env::temp_dir().join(format!("clancy-log-beside-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let log = folder.join("play-native.log");
        let names: Vec<_> = (0..3)
            .map(|_| {
                let free = free_name(&log, "pipelines").unwrap();
                std::fs::write(&free, "said").unwrap();
                free.file_name().unwrap().to_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(names, ["play-native-pipelines.log", "play-native-pipelines2.log", "play-native-pipelines3.log"]);
        assert_eq!(free_name(std::path::Path::new(""), "pipelines"), None);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_engines_routines_are_kept_until_it_takes_them_back() {
        extern "system" fn routine(_: u8, _: usize) {}
        let mut number = 0;
        assert_eq!(when_put_aside(None, 0, &mut number), 87);
        assert_eq!(when_put_aside(Some(routine), 7, std::ptr::null_mut()), 87);
        assert_eq!(when_put_aside(Some(routine), 7, &mut number), 0);
        assert!(number != 0 && lock(&ROUTINES).iter().any(|r| r.0 == number && r.2 == 7));
        no_longer(number);
        assert!(!lock(&ROUTINES).iter().any(|r| r.0 == number));
        let mut other = 0;
        assert_eq!(never(1, 2, &mut other), 0);
        assert!(other > number);
    }

    #[test]
    fn the_games_reporter_is_kept_and_given_back() {
        assert_eq!(filter(5), 0);
        assert_eq!(filter(6), 5);
        assert_eq!(filter(0), 6);
    }

    #[test]
    fn who_asked_can_be_said() {
        assert!(!from().is_empty());
    }
}
