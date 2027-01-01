//! Everything compiled before play (`docs/PC_RENDER.md`, "Pipelines before play").
//!
//! What the driver makes of a pipeline is of use to that driver alone. So in a first start, with a new driver or with new programs, the game would
//! stand still at every first sight of something, for hours of play. As other games of the PC do, the start then has everything compiled that the
//! engine is known to create, and shows how far that is ([`waiting`]). Whoever does not want to wait goes on at once, and the next start goes on where
//! this one stopped.
//!
//! A process of its own does it ([`compile_everything`]), so that what the compiler takes and leaves behind is not the game's. It is this program once
//! more, from the same place: half of what is compiled Windows keeps for the program's path alone ([`driver`]), and says nowhere for what, so that is written
//! down here ([`Finished`]). The two processes share a [`Sheet`].
//!
//! Where there is no list of what the engine creates, what a program alone makes is compiled ([`alone`]): that is known from the pack.
//!
//! Whether something is missing takes two seconds to find out. So once nothing is, that is written down with all it depends on ([`Ready`]).
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Deref;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, OpenProcess, PROCESS_CREATION_FLAGS, PROCESS_SYNCHRONIZE, WaitForSingleObject};

use super::ahead::{Wanted, in_order};
use super::beside::Beside;
use super::broken::{self, InHand};
use super::compiled::{self, NAMELESS, Name};
use super::desc::{Pipeline, Stage};
use super::driver::Place;
use super::filling::{self, Memory};
use super::finished::Finished;
use super::pack::Pack;
use super::pipelines::{Missing, Pipelines};
use super::start::{Places, broken as known_broken, folder, kept, known};
use super::{card, created, driver, trial};
use crate::panels::waiting::{self, Wish};
use crate::system::{gone, log_beside, roomy};

/// So many threads do it (1: all of the processor's but two), and then the process ends.
const COMPILES: &str = "CLANCY_NATIVE_RENDER_COMPILE";
/// `0`: the start does not look whether something is missing. `later: <why>`: nor does it, for clancy.exe did just before; the starts after it that
/// the menu makes have that too, but for one that is to look ([`begins_again`]).
const LOOKS: &str = "CLANCY_NATIVE_RENDER_PREPARE";
/// For the process that compiles: handles of the sheet and of the game's process.
const SHARED: &str = "CLANCY_NATIVE_SHARED";

/// With less to do than this there is no window: it would be gone before anybody had read it. (See [`Far::work`]; here that is four seconds.)
const SEEN: u32 = 60_000;
/// Nor when it takes no longer than this. (On a slow drive it may take longer only to find out what is missing.)
const LONG: Duration = Duration::from_secs(6);
/// Until it says how much there is to do, the other process gives a sign of life within this time, or it is taken for one that hangs.
const SILENT: Duration = Duration::from_secs(120);
/// What a pipeline costs whose programs the driver has just had, as [`Pipelines::work`] counts.
const AGAIN: u32 = 3;
/// And one of which the first half is kept: so many times less than the whole.
const REST: u32 = 6;
/// How often each process looks at what the other says, and how often the log says how far it is.
const LOOK: Duration = Duration::from_millis(50);
const SAID: Duration = Duration::from_secs(10);
/// How long the other process has to end what it has begun when nobody wants to wait any more. (A few pipelines take the driver seconds.)
const PATIENCE: Duration = Duration::from_secs(12);
/// How long the driver's own threads are waited for at the end.
const BETTERED: Duration = Duration::from_secs(30);
/// The same behind a pipeline that is made alone because it may be the one the driver crashes on.
const CALM: Duration = Duration::from_secs(5);
/// When so many could not be written, there is no room on the disk, and the rest would be compiled for nothing.
const LOST: u64 = 64;

// ---- Whether there is anything to do -----------------------------------------------------------------------------------------------------

/// What says that nothing is missing: for which card, driver and Direct3D, programs and lists that was so.
pub(super) struct Ready {
    folder: PathBuf,
    /// One for each path the program is started from ([`Place`]).
    file: PathBuf,
    of: Name,
}

impl Ready {
    /// (2 did not know which pipelines fade in a first start, 4 not all of them: [`super::ahead::in_order`]. 3 was also said where Windows kept nothing: [`super::finished`].)
    const TAG: &[u8; 8] = b"HPCDONE5";

    /// `head`: names the card and what belongs to it ([`compiled::card`]). `files`: a file that is another one has another length or time.
    fn new(folder: &Path, program: &Path, head: &[u8], files: &[PathBuf]) -> Ready {
        let program = compiled::name(NAMELESS, program.to_string_lossy().to_lowercase().as_bytes());
        let of = files.iter().fold(compiled::name(NAMELESS, head), |of, file| {
            let is = std::fs::metadata(file).ok();
            let time = is.as_ref().and_then(|m| m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |t| t.as_nanos());
            compiled::name(compiled::name(of, &is.map_or(u64::MAX, |m| m.len()).to_le_bytes()), &time.to_le_bytes())
        });
        Ready { folder: folder.to_owned(), file: folder.join(format!("ready-{:016x}.bin", program as u64)), of }
    }

    /// How long the list of what is kept is now.
    fn kept(&self) -> u64 {
        std::fs::metadata(self.folder.join(compiled::LIST)).map_or(0, |m| m.len())
    }

    /// (Somebody may have deleted what is kept: then the list is shorter than it was, or Windows' file is another one.)
    fn is(&self) -> bool {
        let have = std::fs::read(&self.file).unwrap_or_default();
        let have = have.strip_prefix(Self::TAG).and_then(|have| have.strip_prefix(&self.of.to_le_bytes()));
        let Some(([len, made, bytes], name)) = have.and_then(|have| have.split_first_chunk::<24>()).map(|(numbers, name)| {
            let [len, made, bytes] = [0, 8, 16].map(|at| u64::from_le_bytes(numbers[at..at + 8].try_into().expect("eight bytes")));
            ([len, made, bytes], String::from_utf8_lossy(name).into_owned())
        }) else {
            return false;
        };
        len > 0 && self.kept() >= len && (name.is_empty() || Place { name, made, bytes }.is_there())
    }

    /// `place`: where Windows keeps its half, if that is known.
    pub(super) fn say(&self, place: Option<&Place>) -> std::io::Result<()> {
        let (name, made, bytes) = place.map_or(("", 0, 0), |p| (&*p.name, p.made, p.bytes));
        let numbers = [self.kept(), made, bytes].map(u64::to_le_bytes).concat();
        std::fs::write(&self.file, [&Self::TAG[..], &self.of.to_le_bytes(), &numbers, name.as_bytes()].concat())
    }

    pub(super) fn no_longer(&self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// For a start the player asked for in the menu: `look`: whether everything is there is looked at again; `clear`: and nothing of what was compiled
/// for this card stays.
pub(crate) const ANEW: &str = "CLANCY_NATIVE_RENDER_AGAIN";

/// Does what [`ANEW`] says, once: the starts after this one have it no more. Nobody else is at the files yet.
pub(crate) fn begins_again(places: &Places) {
    let Ok(what) = std::env::var(ANEW) else { return };
    // SAFETY: the start's thread; nobody of ours reads the environment beside it yet.
    unsafe { std::env::remove_var(ANEW) };
    let (Some(folder), what @ ("look" | "clear")) = (folder(places), what.trim()) else { return };
    if std::env::var(LOOKS).is_ok_and(|v| not_now(&v).is_some()) {
        // SAFETY: as above.
        unsafe { std::env::remove_var(LOOKS) };
    }
    // (What clancy.exe wrote down of it beside this program: if the player waits for nothing now, its next start has to look, too.)
    if let Some(note) = std::env::current_exe().ok().and_then(|own| Some(own.parent()?.join(DONE))) {
        let _ = std::fs::remove_file(note);
    }
    match gone_from(&folder, what == "clear") {
        Ok(n) => tracing::info!("PC renderer: the player wants the pipelines looked at again ({what}): {n} files are gone from {}", folder.display()),
        Err(why) => tracing::warn!("PC renderer: {}: {why}; what is kept stays", folder.display()),
    }
}

/// `apps/clancy`'s note that everything is made (its `native/prepare.rs` has the same name).
const DONE: &str = "prepared.txt";

/// Why clancy.exe, which has just looked, wants no other look in this start.
fn not_now(asked: &str) -> Option<&str> {
    asked.trim().strip_prefix("later:").map(str::trim)
}

/// Removes what says that nothing is missing, and with `all` what was compiled, the names of what is finished and of what the driver crashes on or is left out. The lists
/// of what to compile stay.
fn gone_from(folder: &Path, all: bool) -> std::io::Result<usize> {
    let ours = |name: &str| {
        let numbered = |of: &str| name.starts_with(of) && name.ends_with(".bin");
        numbered("ready-") || all && (numbered("finished-") || [compiled::CODE, compiled::LIST, broken::FILE, super::beside::FILE].contains(&name))
    };
    let mut n = 0;
    for file in std::fs::read_dir(folder)?.flatten().filter(|file| file.file_name().to_str().is_some_and(ours)) {
        std::fs::remove_file(file.path())?;
        n += 1;
    }
    Ok(n)
}

/// How many threads compile before play; nought: all but two.
static THREADS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn set_threads(n: u32) {
    THREADS.store(n, Relaxed);
}

// ---- What the two processes tell each other ----------------------------------------------------------------------------------------------

/// How far it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Far {
    /// So many of those the engine creates have been looked at, to find out what is missing.
    pub(super) looked: u32,
    /// So many pipelines have to be compiled, and so many of them are.
    pub(super) missing: u32,
    pub(super) made: u32,
    /// The same by what they cost ([`Pipelines::work`]): half of them take the driver a few seconds, and one alone may take it fifteen.
    pub(super) work: u32,
    pub(super) done: u32,
}

/// (Noughts at first.)
#[repr(C)]
struct Sheet {
    /// [`Far`], in its order.
    far: [AtomicU32; 5],
    /// The game wants to begin now.
    stop: AtomicU32,
    /// Everything is kept that can be.
    whole: AtomicU32,
    /// The files the driver and Windows keep something of it in: so many bytes, a line for each.
    len: AtomicU32,
    text: [AtomicU8; 16 << 10],
    /// So many pipelines were found that the driver's compiler crashes on, by all processes that had this sheet.
    listed: AtomicU32,
    /// What each thread compiles. It is read by the next process when this one crashed.
    hand: InHand,
}
/// (`apps/clancy` has the same number.)
const _: () = assert!(size_of::<Sheet>() == 31_784);

impl Sheet {
    fn is(&self, far: Far) {
        let Far { looked, missing, made, work, done } = far;
        self.far.iter().zip([looked, missing, made, work, done]).for_each(|(to, n)| to.store(n, Release));
    }

    fn far(&self) -> Far {
        let [looked, missing, made, work, done] = std::array::from_fn(|i| self.far[i].load(Acquire));
        Far { looked, missing, made, work, done }
    }

    /// (As many of them as there is room for.)
    fn write(&self, names: &[String]) {
        let mut len = 0;
        for name in names.iter().map(|n| format!("{n}\n")) {
            let Some(room) = self.text.get(len..len + name.len()) else { break };
            room.iter().zip(name.bytes()).for_each(|(to, byte)| to.store(byte, Relaxed));
            len += name.len();
        }
        self.len.store(len as u32, Release);
    }

    fn names(&self) -> Vec<String> {
        let len = (self.len.load(Acquire) as usize).min(self.text.len());
        let text: Vec<u8> = self.text[..len].iter().map(|b| b.load(Relaxed)).collect();
        String::from_utf8_lossy(&text).lines().map(str::to_owned).collect()
    }
}

/// A handle that goes with its owner.
struct Owned(HANDLE);
// SAFETY: a number for something of Windows' that any thread may use.
unsafe impl Send for Owned {}
// SAFETY: as above.
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: ours, once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Owned {
    /// Its number, for a process that inherits it.
    fn number(&self) -> usize {
        self.0.0 as usize
    }
}

/// The sheet in this process, for as long as this lives.
struct Shared {
    memory: Owned,
    at: *const Sheet,
}
// SAFETY: a view of memory that is all atomics.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

impl Shared {
    /// A new one. A process started from here on can have it, too.
    fn new() -> Result<Shared, String> {
        let inherited = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, bInheritHandle: true.into(), ..Default::default() };
        // SAFETY: a plain creation: memory without a file or a name.
        let memory = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, Some(&inherited), PAGE_READWRITE, 0, size_of::<Sheet>() as u32, None) };
        Self::of(Owned(memory.map_err(|e| format!("memory for two processes: {e}"))?))
    }

    fn of(memory: Owned) -> Result<Shared, String> {
        // SAFETY: a view of all of it.
        let at = unsafe { MapViewOfFile(memory.0, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, size_of::<Sheet>()) }.Value;
        if at.is_null() {
            return Err(format!("memory of two processes: {}", windows::core::Error::from_thread()));
        }
        Ok(Shared { memory, at: at.cast() })
    }
}

impl Deref for Shared {
    type Target = Sheet;

    fn deref(&self) -> &Sheet {
        // SAFETY: a view as large as a sheet, there as long as this; whatever its bytes are, they are one.
        unsafe { &*self.at }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: the view made in `of`, once.
        let _ = unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.at.cast_mut().cast() }) };
    }
}

// ---- The game's side ---------------------------------------------------------------------------------------------------------------------

/// Whether it is to be looked at what is missing for this card, its driver and these programs, and there is room for it.
pub(super) fn to_do(device: &ID3D12Device, places: &Places) -> Option<Ready> {
    let folder = folder(places)?;
    // (Why there is no card to name is said where what is kept is opened.)
    let head = compiled::card(device).ok()?;
    let asked = std::env::var(LOOKS).unwrap_or_default();
    if asked.trim() == "0" {
        tracing::info!("PC renderer: whether pipelines are missing is not looked at before play ({LOOKS}=0)");
        return None;
    }
    if let Some(why) = not_now(&asked) {
        tracing::info!("PC renderer: pipelines that are missing are not made before play: {why}");
        return None;
    }
    let program = std::env::current_exe().ok()?;
    // (Programs and lists of this program's own, which the files say nothing of: a new version with others would take the last one's preparation for whole.)
    let head = [&head[..], &super::renewed::named().to_le_bytes(), &super::rectangles::named().to_le_bytes(), super::pipelines::QUAD_MASK_SHADER, super::usual::NAMES].concat();
    let ready = Ready::new(&folder, &program, &head, &depends(places));
    if ready.is() {
        return None;
    }
    if !roomy(&folder) {
        tracing::warn!("PC renderer: whether pipelines are missing is not looked at: there is too little room for them in {}", folder.display());
        return None;
    }
    Some(ready)
}

/// Whether the player wants all of it done before the game begins, behind a window ([`before_play`]), and not at its menu ([`super::beside`]):
/// `CLANCY_NATIVE_RENDER_PREPARE=before`.
pub(super) fn first() -> bool {
    std::env::var(LOOKS).is_ok_and(|v| v.trim() == "before")
}

/// Before the game begins: has everything compiled that is missing for this card, its driver and these programs. Whatever comes of it, the game can
/// begin behind this; what is not kept is compiled when it is first drawn with.
pub(super) fn before_play(device: &ID3D12Device, places: &Places) {
    let (Some(ready), Some(folder), Ok(program)) = (to_do(device, places), folder(places), std::env::current_exe()) else { return };
    ready.no_longer();
    let (began, mut speed) = (Instant::now(), Speed::default());
    let (mut tried, mut shown, mut said, mut last) = (false, false, false, Far::default());
    let mut look = |far: Far| {
        last = far;
        if !tried && (far.work >= SEEN || began.elapsed() >= LONG) {
            tried = true;
            shown = waiting::open();
        }
        if !said && far.missing > 0 {
            said = true;
            let n = far.missing;
            tracing::info!("PC renderer: {n} of the engine's pipelines are not finished for this driver, these programs and this place: that is done before play");
        }
        if !shown {
            return true;
        }
        waiting::at(far.done as f32 / far.work.max(1) as f32, speed.left(Instant::now(), far));
        let wish = waiting::wish();
        // (What the other process has begun may take some more seconds.)
        match wish {
            Wish::Wait => {}
            Wish::GoOn => waiting::begins(),
            Wish::End => waiting::over(),
        }
        wish == Wish::Wait
    };
    let mut other = Command::new(&program);
    let threads = told_threads(Some(&THREADS.load(Relaxed).to_string()));
    other.env(COMPILES, threads).envs(card::chosen().map(|which| (card::CHOSEN_BY, which)));
    let came = by_another(other, BELOW_NORMAL_PRIORITY_CLASS, &mut look);
    let (Far { looked, missing, made, work, done }, minutes) = (last, began.elapsed().as_secs_f64() / 60.0);
    match came {
        Ok((true, names)) => {
            tracing::info!("PC renderer: everything is compiled before play: {missing} pipelines, {minutes:.1} minutes");
            if let Err(why) = ready.say(Place::among(&names).as_ref()) {
                tracing::warn!("PC renderer: {}: {why}; the next start looks again", folder.display());
            }
        }
        Ok(_) if missing == 0 => {
            tracing::info!("PC renderer: {looked} pipelines were looked at in {minutes:.1} minutes, and nobody waited for the rest; the next start looks again");
        }
        Ok(_) => {
            let part = f64::from(done) / f64::from(work.max(1)) * 100.0;
            tracing::info!(
                "PC renderer: {made} of {missing} pipelines ({part:.0} % of the work) are compiled before play, {minutes:.1} minutes; the next start goes \
                 on there"
            );
        }
        Err(why) => tracing::warn!(why, "PC renderer: pipelines are not compiled before play"),
    }
    if shown && waiting::wish() == Wish::End {
        tracing::info!("the player closed the window before the game had begun");
        gone(0);
    }
    // (It goes when the game's own window is there.)
    waiting::begins();
}

/// On how many threads (`CLANCY_PRELOAD_JOBS`), as the other process is told: `1` is what that calls all but two.
fn told_threads(jobs: Option<&str>) -> String {
    match jobs.and_then(|jobs| jobs.trim().parse::<u32>().ok()).filter(|&n| n <= 64) {
        None | Some(0) => "1".to_owned(),
        Some(1) => "one".to_owned(),
        Some(n) => n.to_string(),
    }
}

/// The same with no game waiting: `program` (the game's, at the path it is played from) compiles all that is missing for this card and driver, in the
/// environment of this process. `behind`: only with what the PC has to spare. `look` hears how much is made of how much, in pipelines but by what they
/// cost, so that it goes on evenly (nothing yet while it finds out), and says whether to go on. Whether nothing is missing now.
pub fn compile_for(program: &Path, behind: bool, look: &mut dyn FnMut(Option<(u64, u64)>) -> bool) -> Result<bool, String> {
    let mut other = Command::new(program);
    other.env(COMPILES, told_threads(std::env::var("CLANCY_PRELOAD_JOBS").ok().as_deref())).current_dir(program.parent().unwrap_or(Path::new(".")));
    let priority = if behind { IDLE_PRIORITY_CLASS } else { BELOW_NORMAL_PRIORITY_CLASS };
    by_another(other, priority, &mut |far| look(even(far))).map(|(whole, _)| whole)
}

fn even(Far { missing, work, done, .. }: Far) -> Option<(u64, u64)> {
    let [missing, work, done] = [missing, work, done].map(u64::from);
    (missing > 0).then(|| (missing * done.min(work) / work.max(1), missing))
}

/// What the names of kept pipelines come from: the programs, and the lists that do not grow while the game runs. (This PC's own is looked at beside
/// the game: [`Programs::keep`](super::programs::Programs::keep).)
fn depends(places: &Places) -> Vec<PathBuf> {
    let own = own_list(places);
    // (Named only where it is: nobody without mods looks through everything again for it.)
    let more = Some(places.more()).filter(|more| more.is_file());
    std::iter::once(places.programs.clone()).chain(more).chain(known(places).into_iter().filter(|list| *list != own)).collect()
}

/// This PC's own list ([`super::met`]).
pub(super) fn own_list(places: &Places) -> PathBuf {
    places.pipelines.join("pc").join(super::met::PIPELINES)
}

/// The processes that compile, one after another: when one crashes, the next goes on, and how far they are counts for all of them together.
#[derive(Default)]
struct Runs {
    crashes: u32,
    /// So many of them one after another that made nothing and found nothing out.
    idle: u32,
    listed: u32,
    /// What those that crashed had made, and the same by what it costs.
    made: u32,
    done: u32,
    shown: Far,
}

impl Runs {
    /// With more crashes than this it is the driver or the PC, and not some pipelines.
    const MOST: u32 = 30;
    const IDLE: u32 = 3;

    /// How far all of them are, when this one is so far. `over`: it has ended, and not because somebody wanted that.
    fn far(&mut self, now: Far, over: bool) -> Far {
        let Far { looked, missing, made, work, done } = now;
        // (While another one looks for what is missing, it stays as it was.)
        if self.crashes == 0 || missing > 0 || over && looked > 0 {
            self.shown = Far { looked, missing: self.made + missing, made: self.made + made, work: self.done + work, done: self.done + done };
        }
        self.shown
    }

    /// One crashed that was so far; `listed` pipelines were found to be the cause by now. Whether to start another.
    fn again(&mut self, now: Far, listed: u32) -> bool {
        self.crashes += 1;
        self.idle = if now.made > 0 || listed > self.listed { 0 } else { self.idle + 1 };
        (self.listed, self.made, self.done) = (listed, self.made + now.made, self.done + now.done);
        self.crashes < Self::MOST && self.idle < Self::IDLE
    }
}

/// Whether a process that ended so crashed: Windows ended it for an error (0xc...). One that was ended from outside, or ended itself, has another code;
/// a console that was closed and a session that ends have these three.
fn crashed(ended: ExitStatus) -> bool {
    const FROM_OUTSIDE: [u32; 3] = [0xc000_013a, 0xc000_0142, 0xc000_026b];
    ended.code().is_some_and(|code| code as u32 >> 30 == 3 && !FROM_OUTSIDE.contains(&(code as u32)))
}

/// Has another process compile ([`compile_everything`]), and one more when that crashes ([`Runs`]). `look` gets how far it is, again and again, and says
/// whether to go on. Then whether everything is finished that can be, and the files the driver and Windows have of it.
fn by_another(mut other: Command, priority: PROCESS_CREATION_FLAGS, look: &mut dyn FnMut(Far) -> bool) -> Result<(bool, Vec<String>), String> {
    let sheet = Shared::new()?;
    // SAFETY: a handle of this process that says no more than whether it still runs; one started from here on can have it.
    let own = Owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, true, std::process::id()) }.map_err(|e| format!("a handle of this process: {e}"))?);
    other.env(SHARED, format!("{},{}", sheet.memory.number(), own.number())).creation_flags(priority.0);
    let mut start = move || {
        match log_beside("pipelines") {
            Some(log) => other.env("CLANCY_LOG_FILE", log),
            None => other.env_remove("CLANCY_LOG_FILE"),
        };
        other.spawn().map_err(|e| format!("another process: {e}"))
    };
    let mut other = start()?;
    let ((mut heard, mut last), mut stopped, mut runs, mut hung) = ((Instant::now(), Far::default()), None::<Instant>, Runs::default(), false);
    let ended = loop {
        match other.try_wait() {
            Ok(None) => {}
            Ok(Some(ended)) if stopped.is_none() && !hung && crashed(ended) => {
                let far = sheet.far();
                if !runs.again(far, sheet.listed.load(Acquire)) {
                    tracing::warn!("PC renderer: the process that compiles crashed {} times, now with {ended}; it is not started again", runs.crashes);
                    break ended;
                }
                tracing::warn!("PC renderer: the process that compiles crashed ({ended}) when it had made {} of {}; another one goes on", far.made, far.missing);
                sheet.is(Far::default());
                (heard, last) = (Instant::now(), Far::default());
                other = start()?;
            }
            Ok(Some(ended)) => break ended,
            Err(e) => {
                let _ = other.kill();
                return Err(format!("the process that compiles: {e}"));
            }
        }
        let far = sheet.far();
        if far != last {
            (heard, last) = (Instant::now(), far);
        }
        if !look(runs.far(far, false)) && stopped.is_none() {
            sheet.stop.store(1, Release);
            stopped = Some(Instant::now());
        }
        // (Later on one pipeline alone may take a slow processor longer than that, and there is a window to say so.)
        hung |= far.missing == 0 && heard.elapsed() > SILENT;
        if hung || stopped.is_some_and(|since| since.elapsed() > PATIENCE) {
            let _ = other.kill();
        }
        std::thread::sleep(LOOK);
    };
    look(runs.far(sheet.far(), stopped.is_none()));
    let names = sheet.names();
    let freed = driver::forget(&names);
    if freed > 0 {
        tracing::info!("PC renderer: {} MiB that the driver had kept of the same are deleted", freed >> 20);
    }
    match (sheet.whole.load(Acquire) != 0, ended.success() || stopped.is_some()) {
        (whole, true) => Ok((whole, names)),
        (_, false) => Err(format!("the process that compiles ended with {ended}")),
    }
}

/// How fast it goes, by the last half minute.
#[derive(Default)]
pub(super) struct Speed(VecDeque<(Instant, u32)>);

impl Speed {
    /// How long the rest takes; nothing: that is not known yet.
    pub(super) fn left(&mut self, now: Instant, Far { done, work, .. }: Far) -> Option<Duration> {
        const BACK: Duration = Duration::from_secs(30);
        const FIRST: Duration = Duration::from_secs(5);
        if self.0.back().is_none_or(|(then, _)| now - *then >= Duration::from_secs(1)) {
            self.0.push_back((now, done));
        }
        while self.0.get(1).is_some_and(|(then, _)| now - *then >= BACK) {
            self.0.pop_front();
        }
        let &(then, was) = self.0.front()?;
        let (time, made) = (now - then, done.saturating_sub(was));
        (time >= FIRST && made > 0).then(|| time.mul_f64(f64::from(work.saturating_sub(done)) / f64::from(made)))
    }
}

// ---- The other process -------------------------------------------------------------------------------------------------------------------

/// Whether this process only compiles, and on how many threads.
pub fn only_compiles() -> Option<usize> {
    let threads = std::env::var(COMPILES).ok()?;
    if threads.trim() == "one" {
        return Some(1);
    }
    match threads.trim().parse().ok()? {
        0 => None,
        1 => Some(std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(2)).max(1)),
        n => Some(n),
    }
}

/// The game that started this process.
struct ByGame {
    sheet: Shared,
    process: Owned,
}

impl ByGame {
    /// (Without one somebody started the step by hand.)
    fn handed() -> Option<ByGame> {
        let of = std::env::var(SHARED).ok()?;
        let (sheet, process) = of.split_once(',')?;
        let [sheet, process] = [sheet, process].map(|n| n.parse::<usize>().ok().map(|n| Owned(HANDLE(n as *mut _))));
        Some(ByGame { sheet: Shared::of(sheet?).inspect_err(|why| tracing::warn!(why, "nobody hears how far it is")).ok()?, process: process? })
    }

    /// Tells it how far it is. Whether it wants more. (If it is gone, so is this process.)
    fn goes_on(&self, far: Far) -> bool {
        self.sheet.is(far);
        // SAFETY: a handle that is ours.
        if unsafe { WaitForSingleObject(self.process.0, 0) } != WAIT_TIMEOUT {
            tracing::info!("the game that wanted this is gone");
            gone(0);
        }
        self.sheet.stop.load(Acquire) == 0
    }
}

/// Compiles everything that is missing. This is all such a process does; behind [`super::card`].
pub fn compile_everything(places: &Places, threads: usize) -> Result<(), String> {
    filling::watch(Memory::is_too_much);
    let card::Card { device, graphics, .. } = card::get().ok_or("PC renderer: there is no device")?;
    let (compiled, _, drawn) = kept(device, graphics, folder(places).as_deref());
    let compiled = compiled.ok_or("PC renderer: pipelines cannot be kept")?;
    let finished = finished(device, folder(places).as_deref());
    let pack = Pack::open(&places.programs)?.with_others(std::env::var_os("CLANCY_NATIVE_RENDER_SWAP").map(Into::into)).with_more(&places.more());
    pack.read_ahead();
    let pack = Arc::new(pack);
    let broken = known_broken(device, folder(places).as_deref());
    let pipelines = Pipelines::with(device, pack.clone(), 0, Some(compiled))?.finishing(finished).without(broken);
    if let Some(over) = trial::asked(&pipelines, &drawn, &known(places), threads) {
        return over;
    }
    work(pipelines, &pack, &known(places), drawn, threads, ByGame::handed())
}

/// What Windows has finished of what is kept in `folder`, for this program.
pub(super) fn finished(device: &ID3D12Device, folder: Option<&Path>) -> Option<Finished> {
    let folder = folder?;
    // (It is opened when something is compiled.)
    driver::wake(device).inspect_err(|why| tracing::warn!(why, "PC renderer: the driver's compiler")).ok()?;
    let Some(place) = Place::among(&driver::files()) else {
        tracing::info!("PC renderer: Windows keeps nothing for this driver");
        return None;
    };
    let opened = compiled::card(device).and_then(|head| Finished::open(folder, &head, &place).map_err(|e| e.to_string()));
    opened.inspect_err(|why| tracing::warn!(why, "PC renderer: what is finished cannot be written down")).ok()
}

fn work(pipelines: Pipelines, pack: &Pack, lists: &[PathBuf], drawn: Vec<Wanted>, threads: usize, game: Option<ByGame>) -> Result<(), String> {
    let hand = game.as_ref().map(|g| &g.sheet.hand);
    let suspects = game.as_ref().map_or_else(HashMap::new, |g| after_a_crash(&pipelines, &g.sheet));
    let (said, whole) = all(&pipelines, pack, lists, drawn, threads, hand, &suspects, None, &|far| game.as_ref().is_none_or(|g| g.goes_on(far)))?;
    // (While they are open.)
    let files = driver::files();
    let sure = pipelines.sure();
    // Behind this all of it is on disk, but for what the driver writes when this process ends.
    drop(pipelines);
    if let Some(Err(why)) = sure.map(|sure| sure.and_then(super::finished::Sure::say)) {
        tracing::warn!("PC renderer: what is finished cannot be written down: {why}; the next start looks at it again");
    }
    if let Some(game) = &game {
        game.sheet.write(&files);
        game.sheet.whole.store(whole.into(), Release);
    }
    tracing::info!("PC renderer: the driver and Windows have something of it in: {}", files.join("; "));
    let end = if whole { "every pipeline is compiled and there is nothing else to do" } else { "not every pipeline is compiled" };
    tracing::info!("PC renderer: {end}: {said}");
    Ok(())
}

/// What the process before this one left when it crashed: the pipeline it crashed on alone goes on the list, those it had in hand are to be made alone.
fn after_a_crash(pipelines: &Pipelines, sheet: &Sheet) -> HashMap<Name, usize> {
    let suspects = sheet.hand.left(&mut |name, of| {
        tracing::warn!("PC renderer: the driver's compiler crashed on this pipeline again, or took too much memory, when it was made alone, so it is left out from now on: {name:032x} {of}");
        if let Some(broken) = pipelines.broken() {
            broken.add(name, of);
        }
        sheet.listed.fetch_add(1, Release);
    });
    if !suspects.is_empty() {
        tracing::warn!("PC renderer: the process that compiled before crashed; {} pipelines that were in hand then are made first, one at a time:", suspects.len());
        suspects.iter().for_each(|(name, &at)| tracing::warn!("PC renderer: was in hand: {name:032x} {}", sheet.hand.called(at)));
    }
    suspects
}

/// Compiles every pipeline the engine is known to create (`lists`: [`created`]; one that is not there is passed over) that is not kept on disk yet.
/// It can be broken off at any time: what is written stays. `look` gets how far it is, again and again, and says whether to go on. What came of it, in
/// words, and whether nothing is missing now. (Without a list nobody knows that: [`alone`].) `hand`: where it says what each thread compiles; `suspects`: what
/// goes first, one at a time, with its places there ([`after_a_crash`]).
#[allow(clippy::too_many_arguments)]
///
/// `beside`: the game runs, and nobody goes on after a crash.
#[allow(clippy::too_many_arguments)]
pub(super) fn all(
    pipelines: &Pipelines,
    pack: &Pack,
    lists: &[PathBuf],
    drawn: Vec<Wanted>,
    threads: usize,
    hand: Option<&InHand>,
    suspects: &HashMap<Name, usize>,
    beside: Option<&Beside>,
    look: &dyn Fn(Far) -> bool,
) -> Result<(String, bool), String> {
    let mut listed = Vec::new();
    for list in lists.iter().filter(|l| l.exists()) {
        match created::pipelines(list) {
            Ok(some) => listed.extend(some),
            Err(why) => tracing::warn!(why, "PC renderer: a list of pipelines is passed over"),
        }
    }
    // (A first start with nobody's list: the engine shows them while it runs, and [`super::met`] writes them down.)
    let has_list = !listed.is_empty();
    if !has_list {
        listed = alone(pack);
        tracing::info!("PC renderer: no list of the engine's pipelines is there yet: the {} of compute programs are compiled, which need none", listed.len());
    }
    let seen: HashSet<u64> = drawn.iter().flat_map(|(of, _)| programs(of)).collect();
    let mut wanted = in_order(listed, drawn);
    let every = wanted.len();
    if beside.is_some_and(|b| b.is_the_rest()) {
        wanted.retain(|(kind, (of, _))| of.compute.is_some() && !is_for_play(*kind, of, &seen));
    } else if beside.is_some() {
        wanted.retain(|(kind, (of, _))| is_for_play(*kind, of, &seen));
        tracing::info!("PC renderer: {} of the {every} pipelines the engine may draw with are looked at, those this PC most likely will", wanted.len());
    }
    let (failed, missing) = (Mutex::new(Vec::<String>::new()), Mutex::new(Vec::<(usize, Missing)>::new()));
    let (first, never) = (Mutex::new(HashMap::<usize, usize>::new()), AtomicUsize::new(0));
    let mut looks = |n: usize| look(Far { looked: n as u32, ..Far::default() });
    let may = |i: usize| beside.is_none_or(|b| b.may(i));
    let looked = each_while(wanted.len(), threads, &may, &mut looks, &|i| match pipelines.missing(&wanted[i].1.0, wanted[i].1.1) {
        Ok((Missing::Nothing, _)) => {}
        Ok((Missing::Never, _)) => drop(never.fetch_add(1, Relaxed)),
        Ok((_, name)) if beside.is_some_and(|b| b.left.is_out(name)) => drop(never.fetch_add(1, Relaxed)),
        Ok((what, name)) => {
            lock(&missing).push((i, what));
            if let Some(&at) = suspects.get(&name) {
                lock(&first).insert(i, at);
            }
        }
        Err(why) => lock(&failed).push(why),
    });
    let mut missing = missing.into_inner().unwrap_or_else(PoisonError::into_inner);
    missing.sort_unstable_by_key(|(i, _)| *i);
    let never = never.into_inner();
    let there = wanted.len() - missing.len() - lock(&failed).len() - never;
    let mut turn = in_turn(&wanted, &missing, &|of| pipelines.work(of));
    let first = first.into_inner().unwrap_or_else(PoisonError::into_inner);
    turn.sort_by_key(|(i, _)| !first.contains_key(i));
    if let Some(hand) = hand.filter(|_| looked) {
        // (Made after all, before the crash, or not wanted any more.)
        suspects.values().filter(|at| !first.values().any(|a| a == *at)).for_each(|&at| hand.ends(at));
    }
    let work: u32 = turn.iter().map(|(_, work)| work).sum();
    let (done, took, began) = (AtomicU32::new(0), AtomicU32::new(0), Instant::now());
    let said = |made: usize| {
        let (done, took, minutes, failed) = (done.load(Relaxed), took.load(Relaxed), began.elapsed().as_secs_f64() / 60.0, lock(&failed));
        format!(
            "{made} of {} compiled in {minutes:.1} minutes, {:.0} % of the work ({done} ms expected, {took} on {threads} threads), {there} of {} were \
             there, {} cannot be{}; {}{}",
            turn.len(),
            f64::from(done) / f64::from(work.max(1)) * 100.0,
            wanted.len(),
            failed.len(),
            if never > 0 { format!(", {never} the driver's compiler crashes on") } else { String::new() },
            pipelines.kept(),
            failed.first().map_or(String::new(), |f| format!("; the first that cannot be: {f}"))
        )
    };
    let (mut last, mut at) = (Instant::now(), 0);
    let mut looks = |made: usize| {
        at = made;
        if last.elapsed() >= SAID {
            last = Instant::now();
            tracing::info!("PC renderer: compiling before play: {}", said(made));
        }
        let far = Far { looked: wanted.len() as u32, missing: turn.len() as u32, made: made as u32, work, done: done.load(Relaxed) };
        look(far) && pipelines.not_kept() < LOST
    };
    let make = |k: usize| {
        let (i, work) = turn[k];
        let (_, (of, quad)) = &wanted[i];
        let (began, suspect) = (Instant::now(), first.get(&i).copied());
        let (mut place, mut slot) = (suspect, None);
        let mut begins = |name, of: &dyn std::fmt::Display| {
            slot = beside.and_then(|b| b.left.begins(name));
            if let Some(hand) = hand {
                match suspect {
                    Some(at) => hand.alone(at),
                    None => place = hand.begins(name, of),
                }
            }
        };
        if let Err(why) = pipelines.keep_told(of, *quad, &mut begins) {
            lock(&failed).push(why);
        }
        if let Some((b, slot)) = beside.zip(slot) {
            b.left.ends(slot);
        }
        took.fetch_add(began.elapsed().as_millis() as u32, Relaxed);
        if suspect.is_some() {
            // (The driver's own threads may be the ones that crash on it.)
            let since = Instant::now();
            driver::quiet(&mut |_| since.elapsed() < CALM);
        }
        if let Some((hand, at)) = hand.zip(place) {
            hand.ends(at);
        }
        done.fetch_add(work, Relaxed);
    };
    let alone = turn.iter().filter(|(i, _)| first.contains_key(i)).count();
    let whole = looked
        && (alone == 0 || each(alone, 1, &mut looks, &make))
        && each_while(turn.len() - alone, threads, &may, &mut |made| looks(alone + made), &|k| make(alone + k));
    if whole && !turn.is_empty() {
        // (What it gives Windows it betters behind everybody's back.)
        let since = Instant::now();
        driver::quiet(&mut |_| since.elapsed() < BETTERED && looks(turn.len()));
    }
    if pipelines.not_kept() >= LOST {
        tracing::warn!("PC renderer: what is compiled cannot be written: is the disk full?");
    }
    Ok((said(at), whole && has_list && wanted.len() == every))
}

fn programs(of: &Pipeline) -> impl Iterator<Item = u64> {
    [of.compute, of.mesh, of.vertex, of.pixel].into_iter().flatten()
}

/// Whether one of a `kind` ([`in_order`]) is worth the player's time at the menu: what was drawn with, and what shares programs with that (`seen`). Of
/// 94,384 those were 11,000 after a few rounds through the city, with a fifth of all the work. The rest is for when nobody plays.
fn is_for_play(kind: u8, of: &Pipeline, seen: &HashSet<u64>) -> bool {
    kind <= 2 || kind == 4 && programs(of).all(|program| seen.contains(&program))
}

/// The pipelines that are a program of the pack and nothing else: those of compute. (What draws has a state besides, which only the engine says.) The
/// engine creates one of each, and of what a first session has compiled they are most of the work (`docs/PC_RENDER.md`).
fn alone(pack: &Pack) -> Vec<Pipeline> {
    let of = |hash| Pipeline { compute: Some(hash), mesh: None, vertex: None, pixel: None, graphics: None };
    pack.programs().filter(|(_, stage)| *stage == Stage::Compute).map(|(hash, _)| of(hash)).collect()
}

/// The order to compile `missing` in (places in `wanted`: [`in_order`]), each with what it costs.
///
/// When the driver has just had the programs of a pipeline it is through with it in no time; but two threads with the same programs at the same time do
/// all of it twice. So of what is wanted alike, one with each pair of programs goes first, and of these the largest: the game would stand still for
/// longest because of them, and at the end the last of them would keep everybody waiting for one thread.
fn in_turn(wanted: &[(u8, Wanted)], missing: &[(usize, Missing)], work: &dyn Fn(&Pipeline) -> u32) -> Vec<(usize, u32)> {
    let mut known = HashSet::new();
    let costs = |&(i, what): &(usize, Missing)| {
        let (of, quad) = &wanted[i].1;
        let new = known.insert(([of.compute, of.mesh, of.vertex, of.pixel], *quad));
        let whole = if new { work(of).max(AGAIN) } else { AGAIN };
        (i, if what == Missing::Rest { whole.div_ceil(REST) } else { whole })
    };
    let mut turn: Vec<_> = missing.iter().map(costs).collect();
    turn.sort_by_key(|&(i, work)| (wanted[i].0, Reverse(work)));
    turn
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Does something for every number below `n`, on so many threads. Meanwhile `look` gets how many are done and says whether to go on; if not, what
/// is begun is brought to its end. Whether all were done.
fn each(n: usize, threads: usize, look: &mut dyn FnMut(usize) -> bool, does: &(dyn Fn(usize) + Sync)) -> bool {
    each_while(n, threads, &|_| true, look, does)
}

/// [`each`], where a thread begins another one only while it `may`.
fn each_while(n: usize, threads: usize, may: &(dyn Fn(usize) -> bool + Sync), look: &mut dyn FnMut(usize) -> bool, does: &(dyn Fn(usize) + Sync)) -> bool {
    let (next, done, goes_on) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(true));
    std::thread::scope(|s| {
        let (next, done, goes_on) = (&next, &done, &goes_on);
        let work = move |thread: usize| {
            while goes_on.load(Relaxed) && next.load(Relaxed) < n {
                if !may(thread) {
                    std::thread::sleep(LOOK);
                    continue;
                }
                let i = next.fetch_add(1, Relaxed);
                if i >= n {
                    break;
                }
                does(i);
                done.fetch_add(1, Relaxed);
            }
        };
        let all: Vec<_> = (0..threads.max(1)).map(|thread| driver::pipeline_worker_builder().spawn_scoped(s, move || work(thread)).expect("a thread for pipelines")).collect();
        while all.iter().any(|t| !t.is_finished()) {
            if !look(done.load(Relaxed)) {
                goes_on.store(false, Relaxed);
            }
            std::thread::sleep(LOOK);
        }
    });
    look(done.load(Relaxed));
    done.load(Relaxed) == n
}

#[cfg(test)]
#[path = "prepare_tests.rs"]
pub(super) mod tests;
