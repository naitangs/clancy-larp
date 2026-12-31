//! DLSS's generated pictures by way of NVIDIA's Streamline: it makes them and sees to their times at the window's present (`docs/PC_RENDER.md`,
//! "Frame generation through Streamline"). The other way is ours ([`super::dlssg`], `screen_generated.rs`); there is never more than one at once.
//!
//! Streamline has to be there before the card is opened, the queue for graphics comes from its device, and the window's buffers from its factory. So who
//! does it is settled once, at the start ([`before_device`], [`stays_out`]), and where it is ours nothing of Streamline is loaded. What fails on the way,
//! and what goes wrong for [`ENOUGH`] frames later ([`retire`]), leaves it to ours until the next start; the log and the menu's row say why.
//!
//! From Clancy's `clancy-gpu/src/slfg.rs` (GPL-3.0-or-later). What Streamline's functions and structures are like is that crate's `slfg/abi.rs` itself,
//! which needs nothing but the standard library.
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use super::driver_profile::NVIDIA;
use super::generate::{self, Copies, Inputs, Said, View, single};
use super::mfg::{self, Arch};
use super::nvidia_files;

#[path = "streamline_abi.rs"]
mod abi;

const INTERPOSER: &str = "sl.interposer.dll";
/// What it loads from its own folder for generated pictures.
const PLUGINS: [&str; 4] = ["sl.common.dll", "sl.dlss_g.dll", "sl.reflex.dll", "sl.pcl.dll"];
const MODEL: &str = "nvngx_dlssg.dll";
/// (The project's name for NGX, the same as Clancy's: an engine of nobody's.)
const PROJECT: &CStr = c"4e1b7a3c-52d9-4f60-8c2e-91a7d3b5f04c";
const ENGINE: &CStr = c"clancy 0.1";
/// The window's buffers while they are Streamline's.
pub(super) const BUFFERS: u32 = 4;
/// Our textures between lists: `D3D12_RESOURCE_STATE_COMMON`, which is what [`generate::Lie::Home`] is to somebody who knows states only.
const HOME: u32 = 0;
/// So many frames one after the other that should have had pictures and got none: it is left alone.
const ENOUGH: u32 = 60;
/// What was tagged stays for so many presents.
const KEPT: usize = 4;
/// Nobody wants its pictures any more: it stays off for so many presents before its memory goes.
const RESTS: u32 = 8;

fn held<T>(lock: &'static Mutex<T>) -> MutexGuard<'static, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- Who does it --------------------------------------------------------------------------------------------------------------------------

/// What the row "Frame generation pacing" says (`CLANCY_FG_BACKEND`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wish {
    Auto,
    Own,
    Streamline,
}

fn wish(said: Option<&str>) -> Wish {
    match said.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "ngx" | "clancy" => Wish::Own,
        "streamline" | "sl" => Wish::Streamline,
        _ => Wish::Auto,
    }
}

/// What is known before the card is opened.
#[derive(Clone, Copy, Debug)]
struct Start {
    wish: Wish,
    nvidia: bool,
    card: Arch,
    /// The player asks for more pictures than the card's maker allows, and has another maker's library for that (which needs Streamline).
    unlocker: bool,
    others: bool,
    wine: bool,
    /// Pictures of DLSS's are asked for, and of an upscaler that says what they are made of.
    generates: bool,
    upscaled: bool,
    warp: bool,
    /// The last starts with it did not come to their first pictures.
    unfinished: bool,
}

/// Why ours makes the pictures, before Streamline's files are looked at; none: they decide.
fn stays_out(s: &Start) -> Option<&'static str> {
    let auto = s.wish == Wish::Auto;
    let without = matches!(s.card, Arch::AmpereTuring) && !(s.unlocker && s.others);
    [
        (s.wish == Wish::Own, "it was chosen"),
        (!s.nvidia, "Streamline's frame generation is for NVIDIA's cards"),
        (!s.generates, "DLSS frame generation was off at the start, and Streamline has to be there from the start on"),
        (!s.upscaled, "the upscaler was off at the start, and Streamline has to be there from the start on"),
        (auto && s.wine, "Streamline is not tried by itself under Wine"),
        (auto && without, "DLSS frame generation needs an RTX 40 or 50"),
        (auto && s.card == Arch::Other, "this card is not known to have DLSS frame generation"),
        (auto && s.card == Arch::Ada && s.unlocker, "more than 2x on an RTX 40 does not work through Streamline"),
        (auto && s.warp, "Frame Warp is on, which goes with Streamline only where that is chosen by name"),
        // (By name too: it would end the next start at the same place.)
        (s.unfinished, "the last start with Streamline ended early. Pick Streamline again under Frame generation pacing to try it once more"),
    ]
    .into_iter()
    .find_map(|(is, why)| is.then_some(why))
}

/// Where its files are, all of them, and signed.
fn files(folders: &[PathBuf], signed: impl Fn(&Path) -> bool) -> Result<PathBuf, String> {
    let all = || std::iter::once(INTERPOSER).chain(PLUGINS);
    let Some(folder) = folders.iter().find(|f| f.join(INTERPOSER).is_file()) else { return Err(format!("{INTERPOSER} is not there (`clancy get-dlss` fetches it)")) };
    if let Some(file) = all().find(|file| !folder.join(file).is_file()) {
        return Err(format!("{file} is missing in {}", folder.display()));
    }
    if !folders.iter().any(|f| f.join(MODEL).is_file()) {
        return Err(format!("{MODEL} is not there"));
    }
    match all().find(|file| !signed(&folder.join(file))) {
        Some(file) => Err(format!("{file} in {} is not signed as it should be", folder.display())),
        None => Ok(folder.clone()),
    }
}

/// The folders Streamline may be in, and those with DLSS's libraries: the first is the one that counts.
fn folders() -> Vec<PathBuf> {
    let named = std::env::var_os("CLANCY_STREAMLINE_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    let beside = crate::mods::clancys_folder().map(|f| f.join("streamline"));
    let first = named.or(beside).filter(|f| f.is_dir());
    first.into_iter().chain(nvidia_files::folders()).collect()
}

// ---- Starts that ended early --------------------------------------------------------------------------------------------------------------

/// So many starts one after the other that did not come to [`ENOUGH`] presents, and the next one does without.
const EARLY: u32 = 2;
/// The same for its first generated pictures. (Once is enough: whoever comes to them has waited for the world to load, and would again.)
const EARLY_PICTURES: u32 = 1;

/// Counted on disk before a step and struck out after it went well, so that a step the process does not survive is known the next time.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Tries {
    /// From loading it to its first [`ENOUGH`] presents.
    starts: u32,
    /// From its first generated picture on, as many again.
    pictures: u32,
}

impl Tries {
    fn read(text: &str) -> Tries {
        let mut numbers = text.split_whitespace().map(|n| n.parse().unwrap_or(0));
        Tries { starts: numbers.next().unwrap_or(0), pictures: numbers.next().unwrap_or(0) }
    }

    fn too_many(self) -> bool {
        self.starts >= EARLY || self.pictures >= EARLY_PICTURES
    }
}

static TRIES: Mutex<Option<(PathBuf, Tries)>> = Mutex::new(None);

/// Where they are counted. (Without a place they are not.)
pub(crate) fn remembers_in(folder: &Path) {
    let file = folder.join("streamline-tries.txt");
    let tries = std::fs::read_to_string(&file).map(|text| Tries::read(&text)).unwrap_or_default();
    *held(&TRIES) = Some((file, tries));
}

/// The player ends the game: however soon that is, nothing went wrong.
pub(crate) fn ended_in_good_order() {
    ended(phase() != OUT);
}

/// `there`: Streamline was in this start. A start without it says nothing of its pictures, and that they ended one before stays known.
fn ended(there: bool) {
    tries(|t| *t = if there { Tries::default() } else { Tries { starts: 0, ..*t } });
}

/// The player picks it anew in the menu: it gets another try.
pub(crate) fn picked() {
    tries(|t| *t = Tries::default());
}

fn tries(change: impl FnOnce(&mut Tries)) {
    if let Some((file, tries)) = held(&TRIES).as_mut() {
        let before = *tries;
        change(tries);
        if before != *tries
            && let Err(e) = std::fs::write(&*file, format!("{} {}\n", tries.starts, tries.pictures))
        {
            tracing::warn!("Streamline: {}: {e}", file.display());
        }
    }
}

// ---- How far it is ------------------------------------------------------------------------------------------------------------------------

/// Nothing of it is there; its library is loaded; the queue is its own; the window's buffers too; it is left alone.
const OUT: u8 = 0;
const LOADED: u8 = 1;
const READY: u8 = 2;
const LIVE: u8 = 3;
const RETIRED: u8 = 4;
static PHASE: AtomicU8 = AtomicU8::new(OUT);
/// Why it is not Streamline that makes the pictures.
static WHY: Mutex<String> = Mutex::new(String::new());
/// The player chose it by name, for this start.
static NAMED: AtomicBool = AtomicBool::new(false);

fn phase() -> u8 {
    PHASE.load(Acquire)
}

/// The window's buffers are Streamline's, and it makes the pictures if any are wanted.
pub(crate) fn live() -> bool {
    phase() == LIVE
}

/// The most pictures to a frame it said it makes here; 0 before it said so.
static MOST: AtomicU32 = AtomicU32::new(0);

/// The same while it makes the pictures.
pub(super) fn most() -> Option<u32> {
    Some(MOST.load(Relaxed)).filter(|&n| n > 0 && live())
}

/// Reflex goes by way of it: what it generates needs that.
pub(super) fn has_reflex() -> bool {
    matches!(phase(), READY | LIVE)
}

/// So many pictures to each frame are wanted of it now.
pub(super) fn wants() -> u32 {
    if live() { generate::asked_of_streamline() } else { 0 }
}

/// Reflex may not be off now.
pub(super) fn needs_reflex() -> bool {
    has_reflex() && generate::asked_of_streamline() > 0
}

fn out(why: impl Into<String>) {
    let why = why.into();
    tracing::info!("frame generation: Clancy's own, not Streamline: {why}");
    *held(&WHY) = why;
}

/// It is left alone until the next start. (The window's buffers are made anew without it: `screen.rs`.)
pub(super) fn retire(why: impl Into<String>) {
    if !matches!(phase(), READY | LIVE) {
        return;
    }
    let why = why.into();
    tracing::warn!("Streamline: left alone until the next start, Clancy's own frame generation goes on: {why}");
    off();
    // (While it is still asked: the driver goes on with Reflex by itself.)
    reflex_set(abi::REFLEX_OFF);
    PHASE.store(RETIRED, Release);
    super::reflex::anew();
    // (The process is still there: that is no start that ended early.)
    tries(|t| *t = Tries::default());
    *held(&WHY) = why;
}

/// The window's buffers are its own, and nobody wants them so any more.
pub(super) fn is_over() -> bool {
    phase() == RETIRED
}

/// For the menu's row.
pub(crate) fn status() -> String {
    const AUTO: &str = "Auto takes Streamline on an RTX 40 or 50 if its files are complete and signed and frame generation and the upscaler are on at the start; else Clancy's own.";
    if live() {
        return AUTO.into();
    }
    let why = held(&WHY);
    if why.is_empty() { AUTO.into() } else { format!("Clancy's own, because: {why}. {AUTO}") }
}

/// Why it does nothing in this start, if the player chose it by name or can change that with a switch of Windows'.
pub(super) fn stood_aside() -> Option<String> {
    let why = held(&WHY);
    (!live() && worth_saying(NAMED.load(Relaxed), &why)).then(|| why.clone())
}

fn worth_saying(named: bool, why: &str) -> bool {
    !why.is_empty() && (named || why.contains(SWITCHED_OFF))
}

/// What it does now, for the row "Frame generation"; none: it is not the one who does it.
pub(super) fn does() -> Option<String> {
    live().then(|| {
        let state = held(&STATE);
        match () {
            () if state.on => match state.less() {
                Some([asked, shown]) => format!("Frame generation: {asked}x asked for, {shown}x shown by Streamline"),
                None => format!("Frame generation: {}x, by Streamline", state.generated + 1),
            },
            () if state.focus.held => "Frame generation (Streamline) rests while another window is in front".into(),
            () if state.calm.waits() => "Frame generation (Streamline) begins when the world has settled".into(),
            () => "Frame generation (Streamline) waits for a frame of the world".into(),
        }
    })
}

// ---- Its library --------------------------------------------------------------------------------------------------------------------------

struct Sl {
    init: abi::SlInit,
    shutdown: abi::SlShutdown,
    is_feature_supported: abi::SlIsFeatureSupported,
    set_tag_for_frame: abi::SlSetTagForFrame,
    get_feature_version: abi::SlGetFeatureVersion,
    upgrade_interface: abi::SlUpgradeInterface,
    set_constants: abi::SlSetConstants,
    get_native_interface: abi::SlGetNativeInterface,
    get_feature_function: abi::SlGetFeatureFunction,
    get_new_frame_token: abi::SlGetNewFrameToken,
    set_d3d_device: abi::SlSetD3DDevice,
}

/// What its parts have.
struct Functions {
    set_options: abi::SlDlssgSetOptions,
    get_state: abi::SlDlssgGetState,
    reflex_set_options: abi::SlReflexSetOptions,
    reflex_sleep: abi::SlReflexSleep,
    set_marker: abi::SlPclSetMarker,
}

/// Its device, and its queue in front of the one the engine's lists run on.
struct Fronts {
    _device: ID3D12Device,
    queue: ID3D12CommandQueue,
}

// SAFETY: D3D12's objects are free-threaded.
unsafe impl Send for Fronts {}
// SAFETY: as above.
unsafe impl Sync for Fronts {}

static SL: OnceLock<Sl> = OnceLock::new();
static FUNCTIONS: OnceLock<Functions> = OnceLock::new();
static FRONTS: OnceLock<Fronts> = OnceLock::new();
/// The card it was asked about.
static CHECKED: OnceLock<LUID> = OnceLock::new();

/// An answer of its functions, as an error if it is one.
fn well(code: i32, what: &str) -> Result<(), String> {
    if code == abi::RESULT_OK { Ok(()) } else { Err(format!("{what}: {} ({code})", abi::result_name(code))) }
}

/// Windows' own switch is in its way: what a player can do about it.
const SWITCHED_OFF: &str = "Hardware-accelerated GPU scheduling is off in Windows, and Streamline needs it. Turn it on in Windows' Settings > System > Display > Graphics and \
     restart the PC";

/// Its answer to whether it has `name` on this PC.
fn has(code: i32, name: &str) -> Result<(), String> {
    if code == abi::RESULT_OS_DISABLED_HWS { Err(SWITCHED_OFF.into()) } else { well(code, &format!("{name} is not to be had through it")) }
}

/// The most pictures to a frame, where it answers `code` and that it makes up to `said`. (With the card's memory full the answer is a warning, and right all
/// the same: taken for no answer it holds an 8 GB card at 2x for the whole run.)
fn most_of(code: i32, said: u32) -> u32 {
    if fine(code) { said.clamp(1, generate::MOST) } else { 1 }
}

/// It did what it was asked for. (That the card's memory is full is a warning, which comes with any answer that is right: Windows gives this program no
/// more than it has. The pictures are made all the same.)
fn fine(code: i32) -> bool {
    matches!(code, abi::RESULT_OK | abi::RESULT_WARN_OUT_OF_VRAM)
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// (It stays in the process: threads of its own may be in it.)
fn load(file: &Path) -> Result<Sl, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    let path = wide(&std::path::absolute(file).map_err(|e| e.to_string())?);
    // SAFETY: a whole path with an end; its own folder and Windows' only.
    let module = unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        return Err(format!("{INTERPOSER} does not load: {}", std::io::Error::last_os_error()));
    }
    macro_rules! get {
        ($name:literal, $kind:ty) => {
            // SAFETY: a loaded library; what has that name has that signature.
            unsafe {
                let f = GetProcAddress(module, $name.as_ptr().cast()).ok_or_else(|| format!("{INTERPOSER} has no {}", $name.to_string_lossy()))?;
                std::mem::transmute::<unsafe extern "system" fn() -> isize, $kind>(f)
            }
        };
    }
    Ok(Sl {
        init: get!(c"slInit", abi::SlInit),
        shutdown: get!(c"slShutdown", abi::SlShutdown),
        is_feature_supported: get!(c"slIsFeatureSupported", abi::SlIsFeatureSupported),
        set_tag_for_frame: get!(c"slSetTagForFrame", abi::SlSetTagForFrame),
        get_feature_version: get!(c"slGetFeatureVersion", abi::SlGetFeatureVersion),
        upgrade_interface: get!(c"slUpgradeInterface", abi::SlUpgradeInterface),
        set_constants: get!(c"slSetConstants", abi::SlSetConstants),
        get_native_interface: get!(c"slGetNativeInterface", abi::SlGetNativeInterface),
        get_feature_function: get!(c"slGetFeatureFunction", abi::SlGetFeatureFunction),
        get_new_frame_token: get!(c"slGetNewFrameToken", abi::SlGetNewFrameToken),
        set_d3d_device: get!(c"slSetD3DDevice", abi::SlSetD3DDevice),
    })
}

/// What it says goes into the log, so much of it.
/// What Streamline says when it has waited half a second for the card's work on its pictures and goes on without. The window stands still as long.
const GAVE_UP_WAITING: &str = "Wait on gpu fence timed out";

/// When it did, the last times.
static LATE: Mutex<Late> = Mutex::new(Late(VecDeque::new()));

#[derive(Default)]
struct Late(VecDeque<Instant>);

impl Late {
    /// So often in so long is no start of a world and no hitch: it goes on for the whole session.
    const OFTEN: usize = 5;
    const WITHIN: Duration = Duration::from_secs(60);
    /// It says it twice at a time, or a few times on end while a world is loaded.
    const APART: Duration = Duration::from_secs(1);

    fn again(&mut self, now: Instant) {
        if self.0.back().is_none_or(|last| now.saturating_duration_since(*last) >= Self::APART) {
            self.0.push_back(now);
        }
        while self.0.len() > Self::OFTEN {
            self.0.pop_front();
        }
    }

    fn too_often(&self) -> bool {
        self.0.len() >= Self::OFTEN && self.0.back().zip(self.0.front()).is_some_and(|(last, first)| last.saturating_duration_since(*first) <= Self::WITHIN)
    }
}

/// Whether it stands still so often that ours is better: not where the player chose it by name, nor where it alone makes more pictures.
fn stands_still() -> Option<String> {
    let kept = NAMED.load(Relaxed) || crate::mods::unlocker_loaded();
    let often = !kept && LATE.lock().unwrap_or_else(|e| e.into_inner()).too_often();
    often.then(|| format!("it stood still for half a second {} times in a minute, waiting for the card", Late::OFTEN))
}

unsafe extern "C" fn says(kind: u32, text: *const c_char) {
    if text.is_null() {
        return;
    }
    // SAFETY: a text with an end, there for the call.
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    let text = text.trim_end();
    // (So says every part in the folder nobody asked for.)
    if text.contains("since it is was not requested by the host") {
        return;
    }
    if text.contains(GAVE_UP_WAITING) {
        LATE.lock().unwrap_or_else(|e| e.into_inner()).again(Instant::now());
    }
    static SAID: AtomicU64 = AtomicU64::new(0);
    if !matches!(kind, abi::LOG_ERROR | abi::LOG_WARN) {
        tracing::debug!(target: "streamline", "{text}");
        return;
    }
    // (Unhappy, it says the same with every frame.)
    let n = SAID.fetch_add(1, Relaxed);
    if n < 200 || n.is_multiple_of(1000) {
        tracing::warn!(target: "streamline", "{text}");
    }
}

/// Loads it and asks whether it can on the card with this number.
fn begin(folder: &Path, folders: &[PathBuf], card: LUID) -> Result<(), String> {
    if SL.set(load(&folder.join(INTERPOSER))?).is_err() {
        return Err("it was loaded before".into());
    }
    let sl = SL.get().ok_or("it is not there")?;
    // (NGX looks for the libraries of all its features in what is said here first, ours for the upscaler as well: every folder has to be named.)
    let mut all: Vec<PathBuf> = Vec::new();
    for f in std::iter::once(folder).chain(folders.iter().map(PathBuf::as_path)) {
        let f = std::path::absolute(f).unwrap_or_else(|_| f.to_owned());
        if !all.contains(&f) {
            all.push(f);
        }
    }
    let all: Vec<_> = all.iter().map(|f| wide(f)).collect();
    let paths: Vec<_> = all.iter().map(|f| f.as_ptr()).collect();
    let log = std::env::var_os("CLANCY_STREAMLINE_LOG").filter(|v| !v.is_empty() && v != "0").map(|v| wide(Path::new(&v)));
    let features = [abi::FEATURE_DLSS_G, abi::FEATURE_REFLEX, abi::FEATURE_PCL];
    let preferences = abi::Preferences {
        base: abi::BaseStructure::new(abi::PREFERENCES, 1),
        show_console: false,
        log_level: if log.is_some() { abi::LOG_VERBOSE } else { abi::LOG_DEFAULT },
        paths_to_plugins: paths.as_ptr(),
        num_paths_to_plugins: paths.len() as u32,
        path_to_logs_and_data: log.as_ref().map_or(std::ptr::null(), |l| l.as_ptr()),
        allocate_callback: std::ptr::null(),
        release_callback: std::ptr::null(),
        log_message_callback: Some(says),
        // (It is not told to fetch anything: what is in the folder runs.)
        flags: abi::DISABLE_CL_STATE_TRACKING | abi::DISABLE_DEBUG_TEXT | abi::USE_MANUAL_HOOKING | abi::USE_DXGI_FACTORY_PROXY | abi::USE_FRAME_BASED_RESOURCE_TAGGING,
        features_to_load: features.as_ptr(),
        num_features_to_load: features.len() as u32,
        application_id: 0,
        engine: abi::ENGINE_CUSTOM,
        engine_version: ENGINE.as_ptr(),
        project_id: PROJECT.as_ptr(),
        render_api: abi::RENDER_API_D3D12,
    };
    // SAFETY: a description that lives for the call; it copies what it keeps.
    well(unsafe { (sl.init)(&preferences, abi::SDK_VERSION) }, "slInit")?;
    let info = abi::AdapterInfo {
        base: abi::BaseStructure::new(abi::ADAPTER_INFO, 1),
        device_luid: (&raw const card).cast(),
        device_luid_size: size_of::<LUID>() as u32,
        vk_physical_device: std::ptr::null_mut(),
    };
    for (feature, name) in [(abi::FEATURE_DLSS_G, "DLSS frame generation"), (abi::FEATURE_REFLEX, "Reflex")] {
        // SAFETY: as above.
        let can = has(unsafe { (sl.is_feature_supported)(feature, &info) }, name);
        if can.is_err() {
            shut_down(sl);
        }
        can?;
    }
    let _ = CHECKED.set(card);
    Ok(())
}

/// It goes again. Only before our own NGX is prepared ([`super::dlss::prepare`]): it would end that as well.
fn shut_down(sl: &Sl) {
    // SAFETY: nothing of it is in use any more.
    let code = unsafe { (sl.shutdown)() };
    tracing::info!("Streamline: shut down again: {}", abi::result_name(code));
}

/// Settles who makes the pictures, and loads Streamline if that does. Before the device of the card that is tried first; once.
pub(super) fn before_device(card: &DXGI_ADAPTER_DESC1, name: &str) {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if super::only_compiles().is_some() || ONCE.swap(true, Relaxed) {
        return;
    }
    let kind = if card.VendorId == NVIDIA { mfg::classify_adapter_description(name) } else { Arch::Other };
    let others = crate::mods::unlocker();
    let start = Start {
        wish: wish(std::env::var("CLANCY_FG_BACKEND").ok().as_deref()),
        nvidia: card.VendorId == NVIDIA,
        card: kind,
        unlocker: mfg::others_asked(),
        others: others.is_some(),
        wine: crate::panels::on_wine(),
        generates: generate::asked_of_streamline() > 0,
        upscaled: super::upscaler::may_be_ours() && !crate::settings::upscaler_kept(),
        warp: super::warp::meant(),
        unfinished: held(&TRIES).as_ref().is_some_and(|t| t.1.too_many()),
    };
    NAMED.store(start.wish == Wish::Streamline, Relaxed);
    if let Some(why) = stays_out(&start) {
        return out(why);
    }
    let folders = folders();
    let folder = match files(&folders, nvidia_files::signed) {
        Ok(folder) => folder,
        Err(why) => return out(format!("Streamline's files: {why}")),
    };
    tries(|t| t.starts += 1);
    // (Another maker's library for the RTX 20 and 30 changes what Streamline finds, so it comes before it.)
    if kind == Arch::AmpereTuring
        && start.unlocker
    {
        match others {
            Some(dll) => crate::mods::load_unlocker(&dll),
            None => crate::mods::no_unlocker(),
        }
    }
    match begin(&folder, &folders, card.AdapterLuid) {
        Ok(()) => {
            tracing::info!("Streamline: loaded from {} for {name}", folder.display());
            PHASE.store(LOADED, Release);
        }
        Err(why) => {
            tries(|t| t.starts = 0);
            out(format!("Streamline: {why}"));
        }
    }
}

/// The device is there: the queue for graphics behind Streamline's own; none: it is made as ever.
pub(super) fn device_made(device: &ID3D12Device) -> Option<ID3D12CommandQueue> {
    if phase() != LOADED {
        return None;
    }
    let sl = SL.get()?;
    match hands_over(sl, device) {
        Ok(queue) => {
            PHASE.store(READY, Release);
            Some(queue)
        }
        Err(why) => {
            shut_down(sl);
            PHASE.store(OUT, Release);
            tries(|t| t.starts = 0);
            out(format!("Streamline: {why}"));
            None
        }
    }
}

fn hands_over(sl: &Sl, device: &ID3D12Device) -> Result<ID3D12CommandQueue, String> {
    // SAFETY: a plain question.
    if CHECKED.get() != Some(&unsafe { device.GetAdapterLuid() }) {
        return Err("the game runs on another card than the one it was asked about".into());
    }
    // SAFETY: the renderer's device.
    well(unsafe { (sl.set_d3d_device)(device.as_raw()) }, "slSetD3DDevice")?;
    macro_rules! get {
        ($feature:expr, $name:literal, $kind:ty) => {{
            let mut f = std::ptr::null_mut();
            // SAFETY: a name with an end and a place for the answer; what has that name has that signature.
            unsafe {
                well((sl.get_feature_function)($feature, $name.as_ptr(), &mut f), &$name.to_string_lossy())?;
                if f.is_null() {
                    return Err(format!("no {}", $name.to_string_lossy()));
                }
                std::mem::transmute::<*mut c_void, $kind>(f)
            }
        }};
    }
    let functions = Functions {
        set_options: get!(abi::FEATURE_DLSS_G, c"slDLSSGSetOptions", abi::SlDlssgSetOptions),
        get_state: get!(abi::FEATURE_DLSS_G, c"slDLSSGGetState", abi::SlDlssgGetState),
        reflex_set_options: get!(abi::FEATURE_REFLEX, c"slReflexSetOptions", abi::SlReflexSetOptions),
        reflex_sleep: get!(abi::FEATURE_REFLEX, c"slReflexSleep", abi::SlReflexSleep),
        set_marker: get!(abi::FEATURE_PCL, c"slPCLSetMarker", abi::SlPclSetMarker),
    };
    let front: ID3D12Device = in_front(sl, device)?;
    // SAFETY: a plain creation; then the queue behind that one, which comes with a reference of its own.
    let (queue, native) = unsafe {
        let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() };
        let queue: ID3D12CommandQueue = front.CreateCommandQueue(&desc).map_err(|e| format!("its queue: {e}"))?;
        let mut native = std::ptr::null_mut();
        well((sl.get_native_interface)(queue.as_raw(), &mut native), "slGetNativeInterface")?;
        if native.is_null() {
            return Err("there is no queue behind its own".into());
        }
        (queue, ID3D12CommandQueue::from_raw(native))
    };
    let mut version = abi::FeatureVersion { base: abi::BaseStructure::new(abi::FEATURE_VERSION, 1), version_sl: Default::default(), version_ngx: Default::default() };
    // SAFETY: a structure to fill.
    if unsafe { (sl.get_feature_version)(abi::FEATURE_DLSS_G, &mut version) } == abi::RESULT_OK {
        tracing::info!("Streamline {}: DLSS frame generation {}", version.version_sl, version.version_ngx);
    }
    let _ = FUNCTIONS.set(functions);
    let _ = FRONTS.set(Fronts { _device: front, queue });
    Ok(native)
}

/// What Streamline puts in front of `of`.
fn in_front<T: Interface, F: Interface>(sl: &Sl, of: &T) -> Result<F, String> {
    let mut raw = of.as_raw();
    // SAFETY: a live object; what comes back is another one, with a reference of its own to it.
    well(unsafe { (sl.upgrade_interface)(&mut raw) }, "slUpgradeInterface")?;
    if raw.is_null() || raw == of.as_raw() {
        return Err("slUpgradeInterface gave back what it got".into());
    }
    // SAFETY: that reference, now ours; the interface is one the object behind it has.
    Ok(unsafe { F::from_raw(raw) })
}

/// The factory and the queue for a window's buffers that are Streamline's. `rests`: as buffers only, after it was left alone; else for its pictures.
pub(super) fn makes_buffers(factory: &IDXGIFactory5, rests: bool) -> Option<Result<(IDXGIFactory2, ID3D12CommandQueue), String>> {
    let its = if rests { phase() == RETIRED } else { has_reflex() };
    let (sl, fronts) = (SL.get()?, FRONTS.get().filter(|_| its)?);
    Some(in_front(sl, factory).map(|front| (front, fronts.queue.clone())))
}

pub(super) fn buffers_made() {
    tracing::info!("Streamline: the window's {BUFFERS} buffers are its own; it generates at their present");
    PHASE.store(LIVE, Release);
}

// ---- Reflex -------------------------------------------------------------------------------------------------------------------------------

/// The frame's number as Streamline has it: never nought.
fn token(frame: u64) -> Result<(&'static Sl, *mut abi::FrameToken), String> {
    let sl = SL.get().ok_or("it is not there")?;
    let (mut token, index) = (std::ptr::null_mut(), (frame as u32).max(1));
    // SAFETY: a place for the answer, and a number.
    well(unsafe { (sl.get_new_frame_token)(&mut token, &index) }, "slGetNewFrameToken")?;
    if token.is_null() { Err("a frame has no number".into()) } else { Ok((sl, token)) }
}

/// The low latency mode: 0 off, 1 on, 2 with boost. What these three give back is nought if all is well.
pub(super) fn reflex_set(mode: u32) -> i32 {
    let Some(f) = FUNCTIONS.get() else { return -1 };
    let options = abi::ReflexOptions { base: abi::BaseStructure::new(abi::REFLEX_OPTIONS, 1), mode, frame_limit_us: 0, use_markers_to_optimize: false, virtual_key: 0, id_thread: 0 };
    // SAFETY: a description that lives for the call.
    unsafe { (f.reflex_set_options)(&options) }
}

pub(super) fn reflex_sleep(frame: u64) -> i32 {
    let (Some(f), Ok((_, token))) = (FUNCTIONS.get(), token(frame)) else { return -1 };
    // SAFETY: a frame's number it gave.
    unsafe { (f.reflex_sleep)(token) }
}

/// `kind`: as the driver numbers them, which is how it does too.
pub(super) fn mark(frame: u64, kind: u32) -> i32 {
    let (Some(f), Ok((_, token))) = (FUNCTIONS.get(), token(frame)) else { return -1 };
    // SAFETY: as above.
    unsafe { (f.set_marker)(kind, token) }
}

// ---- The present --------------------------------------------------------------------------------------------------------------------------

/// None are made while another window is in front, and again from the second present on that finds ours there.
#[derive(Default)]
struct Focus {
    held: bool,
    returns: bool,
}

impl Focus {
    fn holds(&mut self, front: bool) -> bool {
        if !front {
            (self.held, self.returns) = (true, false);
        } else if self.held {
            self.held = !self.returns;
            self.returns = self.held;
        }
        self.held
    }
}

/// The world's first seconds are for what a load leaves to do: programs, textures, the upscaler's own start, with frames of up to a second between.
/// Streamline makes its things at its first picture, on a thread of its own, and a driver that breaks off there takes the game along; nobody misses
/// generated pictures then. So the first one comes when the world has stood for [`CALM`]. Once in a start: after that it is there.
#[derive(Default)]
struct Calm {
    /// The world's first frame, the last one, and the one since which there was no long one.
    first: Option<Instant>,
    last: Option<Instant>,
    since: Option<Instant>,
    over: bool,
}

const CALM: Duration = Duration::from_secs(3);
/// A frame that breaks the calm (or a menu, a film or another window between two of the world's).
const LONG: Duration = Duration::from_millis(250);
/// It begins then, calm or not: some PCs always have long frames.
const AT_LAST: Duration = Duration::from_secs(15);

impl Calm {
    /// For each frame of the world that could have pictures: whether they may begin.
    fn stands(&mut self, now: Instant) -> bool {
        if self.over {
            return true;
        }
        let first = *self.first.get_or_insert(now);
        if self.last.is_none_or(|last| now.duration_since(last) >= LONG) {
            self.since = Some(now);
        }
        self.last = Some(now);
        self.over = self.since.is_some_and(|since| now.duration_since(since) >= CALM) || now.duration_since(first) >= AT_LAST;
        self.over
    }

    fn waits(&self) -> bool {
        self.first.is_some() && !self.over
    }
}

/// (A test's window has no load before it.)
fn at_once() -> bool {
    #[cfg(test)]
    return tests::IN_FRONT.load(Relaxed);
    #[cfg(not(test))]
    false
}

fn in_foreground() -> bool {
    #[cfg(test)]
    if tests::IN_FRONT.load(Relaxed) {
        return true;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut whose = 0;
    // SAFETY: plain questions.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut whose) };
    whose == std::process::id()
}

/// What was tagged for a present.
type Tagged = (Arc<Copies>, Option<ID3D12Resource>, Option<super::warp::Field>);
/// The sizes of the drawn picture, of the movements and of the window's buffers.
type Sizes = [[u32; 2]; 3];

/// What there was of a frame beside depth and movements.
#[derive(Clone, Copy, Default)]
struct Had {
    /// The picture without the interface.
    plain: bool,
    /// The field of Frame Warp's turn, with its size.
    field: Option<[u32; 2]>,
    /// Black beside the picture in the window.
    bars: bool,
}

/// The most pictures to a frame it says it makes on this card, or took (nought: not asked yet), and what was wanted when that turned out to be less.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Most {
    number: u32,
    wanted: u32,
}

impl Most {
    /// Whether it is asked before `count` is wanted of it: the first time, and each time the player picks another number than the one it did not go to.
    /// (Its answer was once kept for the whole run. A mod that lifts the limit may be late, and then 2x stayed until the next start.)
    fn is_open(&mut self, count: u32) -> bool {
        if (1..=self.number).contains(&count) {
            self.wanted = 0;
        }
        let open = count > self.number && count != self.wanted;
        if open {
            self.wanted = count;
        }
        open
    }
}

/// How many it shows by its own count, where that is fewer than it was told and it says that all is well: something of another's holds it there, such
/// as the file that lifts its limit on older cards.
#[derive(Default)]
struct Fewer {
    told: u32,
    /// Presents one after the other with as few.
    row: u32,
    makes: u32,
}

impl Fewer {
    /// So many in a row are no hitch.
    const SURE: u32 = 120;

    /// It was told to make `told` to a frame, and `presented` came to the screen, the frame's own with them. How many it made.
    /// (On some cards its number stays 1 whatever it shows. What it was told is what counts, then.)
    fn came(&mut self, told: u32, presented: u32) -> u32 {
        let made = presented.saturating_sub(1);
        if made == 0 {
            return told;
        }
        if made >= told || self.told != told || self.makes != made {
            (self.told, self.row, self.makes) = (told, 0, made);
        }
        self.row = self.row.saturating_add((made < told).into());
        if self.row == Self::SURE {
            tracing::warn!("Streamline: it was told {}x and says that is fine, but shows {}x by its own count: the limit is the MFG Unlocker's or NVIDIA's", told + 1, made + 1);
        }
        made
    }

    /// It makes no more than this, as far as can be said.
    fn holds(&self) -> Option<u32> {
        (self.row >= Self::SURE).then_some(self.makes)
    }
}

struct State {
    focus: Focus,
    calm: Calm,
    on: bool,
    generated: u32,
    most: Most,
    /// It says that its pictures can wait for the screen's refresh.
    can_wait: bool,
    /// It has memory of the card's.
    retained: bool,
    /// So many presents it has been off and unwanted with that memory, and what the queue was given before the first of them.
    rests: u32,
    behind: u64,
    /// The frame before, if it was generated from.
    earlier: Option<(View, Sizes)>,
    /// The last frame that was tagged.
    had: Had,
    kept: Vec<Tagged>,
    /// Frames one after the other that should have had pictures.
    troubles: u32,
    presents: u64,
    with: u64,
    /// By its own count, and at so many presents of ours, since the last line in the log.
    shown: u64,
    over: u64,
    status: u32,
    /// It said that the card's memory is full, and the log has it.
    full: bool,
    fewer: Fewer,
    /// So many pictures to a frame are wanted, whatever the card or its driver allows.
    asked: u32,
}

static STATE: Mutex<State> = Mutex::new(State::NEW);

impl State {
    const NEW: State = State {
        focus: Focus { held: false, returns: false },
        calm: Calm { first: None, last: None, since: None, over: false },
        on: false,
        generated: 0,
        most: Most { number: 0, wanted: 0 },
        can_wait: false,
        retained: false,
        rests: 0,
        behind: 0,
        earlier: None,
        had: Had { plain: false, field: None, bars: false },
        kept: Vec::new(),
        troubles: 0,
        presents: 0,
        with: 0,
        shown: 0,
        over: 0,
        status: 0,
        full: false,
        fewer: Fewer { told: 0, row: 0, makes: 0 },
        asked: 0,
    };
}

/// A frame that is about to be shown.
pub(super) struct Shows<'a> {
    /// Its number for Reflex (0: that is not on).
    pub(super) frame: u64,
    pub(super) size: [u32; 2],
    pub(super) inputs: Option<&'a Inputs>,
    /// What the window's buffer has without the interface and the panels, if anything lies over it.
    pub(super) plain: Option<&'a ID3D12Resource>,
    /// How Frame Warp turned the picture, if it did.
    pub(super) field: Option<&'a super::warp::Field>,
    /// Where the picture lies in the buffer, and in `plain`.
    pub(super) canvas: super::canvas::Canvas,
}

/// What Streamline is told of a frame. `earlier`: the camera of the one before.
fn constants(said: &Said, view: &View, earlier: Option<&View>) -> abi::Constants {
    let or_one = |v: f32| if v == 0.0 { 1.0 } else { v };
    let before = earlier.unwrap_or(view);
    let [right, up, forward, at] = view.axes();
    abi::Constants {
        base: abi::BaseStructure::new(abi::CONSTANTS, 2),
        camera_view_to_clip: single(&view.to_clip),
        clip_to_camera_view: single(&view.from_clip),
        clip_to_lens_clip: std::array::from_fn(|i| std::array::from_fn(|j| f32::from(u8::from(i == j)))),
        clip_to_prev_clip: single(&view.to(before)),
        prev_clip_to_clip: single(&before.to(view)),
        // (In pixels as drawn, and the movements as parts of their picture: Streamline makes of both what `dlssg.rs` says to NGX itself.)
        jitter_offset: said.jitter,
        mvec_scale: [0, 1].map(|i| or_one(said.vectors_scale[i]) / said.vectors_size[i].max(1) as f32),
        camera_pinhole_offset: [0.0; 2],
        camera_pos: at,
        camera_up: up,
        camera_right: right,
        camera_fwd: forward,
        camera_near: view.near,
        camera_far: view.far,
        camera_fov: view.fov,
        camera_aspect_ratio: view.aspect,
        motion_vectors_invalid_value: 0.0,
        depth_inverted: abi::boolean(said.inverted),
        camera_motion_included: abi::TRUE,
        motion_vectors_3d: abi::FALSE,
        reset: abi::boolean(said.reset || earlier.is_none()),
        orthographic_projection: abi::FALSE,
        motion_vectors_dilated: abi::FALSE,
        motion_vectors_jittered: abi::boolean(said.vectors_jittered),
        min_relative_linear_depth_object_separation: 40.0,
    }
}

/// The tags of a frame: `resources` are its depth, its movements, the picture without the interface and the field of Frame Warp's turn. Of the last two
/// one there is none of `now` is named only if the frame `before` had one, so that that one does not stay. `shown`: where the picture lies in the window's
/// buffer and in the one without the interface. With black beside it the buffer has a tag too, which says so: pictures are generated of that part alone,
/// and what lies beside it is copied as it is. (Once more without the black, for the same reason: with all of the buffer.)
fn tags(resources: &mut [abi::Resource; 4], [render, vectors, _]: Sizes, shown: abi::Extent, now: Had, before: Had) -> Vec<abi::ResourceTag> {
    let tag = |resource: *mut abi::Resource, kind, part| abi::ResourceTag::new(resource, kind, abi::VALID_UNTIL_PRESENT, part);
    let [depth, movements, picture, field] = resources;
    let mut all = vec![tag(depth, abi::BUFFER_DEPTH, abi::Extent::sized(render)), tag(movements, abi::BUFFER_MOTION_VECTORS, abi::Extent::sized(vectors))];
    if now.plain || before.plain {
        all.push(tag(if now.plain { picture } else { std::ptr::null_mut() }, abi::BUFFER_HUDLESS_COLOR, shown));
    }
    if now.field.is_some() || before.field.is_some() {
        let field = if now.field.is_some() { field } else { std::ptr::null_mut() };
        all.push(tag(field, abi::BUFFER_BIDIRECTIONAL_DISTORTION_FIELD, now.field.map_or(shown, abi::Extent::sized)));
    }
    if now.bars || before.bars {
        all.push(tag(std::ptr::null_mut(), abi::BUFFER_BACKBUFFER, shown));
    }
    all
}

/// Why no pictures are made for a frame that has none, for the log.
fn off_for(wanted: u32, rests: bool, made_of: bool) -> &'static str {
    match () {
        () if wanted == 0 => "none are wanted now",
        () if rests => "another window is in front",
        () if !made_of => "the frame has nothing pictures are made of: a menu, a film or a load",
        () => "the frame's camera is not known",
    }
}

/// The window's next picture is drawn: what it is made of is said, and generating goes on or off as is wished. On the thread that presents.
pub(super) fn before_present(shows: &Shows) {
    if !live() {
        return;
    }
    let (Some(f), wanted) = (FUNCTIONS.get(), wants()) else { return };
    let mut state = held(&STATE);
    let s = &mut *state;
    s.presents += 1;
    if s.presents == u64::from(ENOUGH) {
        tries(|t| t.starts = 0);
    }
    let rests = wanted > 0 && s.focus.holds(in_foreground());
    let earlier = s.earlier.take();
    // (A menu, a film, a load: there is nothing to make pictures of, and nothing is wrong.)
    let of = shows.inputs.filter(|_| wanted > 0 && !rests).and_then(|i| i.view.map(|view| (i, view)));
    let Some((inputs, view)) = of else {
        let _ = s.switch(f, 0, shows.size, off_for(wanted, rests, shows.inputs.is_some()));
        return;
    };
    let waited = s.calm.waits();
    if !at_once() && !s.calm.stands(Instant::now()) {
        if !waited {
            tracing::info!("Streamline: the world is there; its first pictures come when that has stood for {} s without long frames", CALM.as_secs());
        }
        return;
    }
    let sizes = [inputs.said.render, inputs.said.vectors_size, shows.size];
    s.kept.push((inputs.copies.clone(), shows.plain.cloned(), shows.field.cloned()));
    let over = s.kept.len().saturating_sub(KEPT);
    s.kept.drain(..over);
    let said = (|| {
        if shows.frame == 0 {
            return Err("Reflex is not on, and it needs that".to_owned());
        }
        let now = Had { plain: shows.plain.is_some(), field: shows.field.map(|f| f.size), bars: !shows.canvas.is_filled() };
        // (Its field is for a picture that fills the window. Our own way turns this one too.)
        if now.bars && super::warp::wanted() {
            return Err("Frame Warp is on, and there is black beside the picture in the window".to_owned());
        }
        let (sl, token) = token(shows.frame)?;
        let viewport = abi::ViewportHandle::new(0);
        let before = earlier.filter(|e| e.1 == sizes).map(|e| e.0);
        let constants = constants(&inputs.said, &view, before.as_ref());
        // SAFETY: the frame's number, and a description that lives for the call.
        well(unsafe { (sl.set_constants)(&constants, token, &viewport) }, "slSetConstants")?;
        let picture = shows.plain.map_or(std::ptr::null_mut(), |p| p.as_raw());
        let turned = shows.field.map_or(std::ptr::null_mut(), |f| f.texture.as_raw());
        let mut resources = [inputs.copies.depth.as_raw(), inputs.copies.vectors.as_raw(), picture, turned].map(|r| abi::Resource::texture(r, HOME));
        let shown = abi::Extent::part(shows.canvas.at, shows.canvas.picture);
        let tags = tags(&mut resources, sizes, shown, now, s.had);
        // SAFETY: textures of ours, at home, kept for some presents; what writes them went to the card before.
        well(unsafe { (sl.set_tag_for_frame)(token, &viewport, tags.as_ptr(), tags.len() as u32, std::ptr::null_mut()) }, "slSetTagForFrame")?;
        s.had = now;
        if now.field.is_some() {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::info!("Streamline: the first picture Frame Warp turned is tagged"));
        }
        if s.with == 0 {
            tracing::info!(
                "Streamline: the first frame is tagged: drawn {:?}, movements {:?}, window {:?}, the picture {:?} at {:?} of it, interface {}; jitter {:?}, scale {:?}, near {}, far {}, angle {}, inverted {}",
                sizes[0], sizes[1], sizes[2], shows.canvas.picture, shows.canvas.at,
                if shows.plain.is_some() { "apart" } else { "none or in the picture" },
                constants.jitter_offset, constants.mvec_scale, constants.camera_near, constants.camera_far, constants.camera_fov, inputs.said.inverted
            );
        }
        s.with += 1;
        Ok(())
    })();
    let wanted = if said.is_ok() { wanted } else { 0 };
    let switched = s.switch(f, wanted, shows.size, said.as_ref().err().map_or("", String::as_str));
    if s.on {
        s.earlier = Some((view, sizes));
    }
    if let Err(why) = said.and(switched) {
        s.trouble(&why);
    }
    let tired = s.tired(ENOUGH).or_else(stands_still);
    drop(state);
    if let Some(why) = tired {
        retire(why);
    }
}

/// The last thing that went wrong.
static TROUBLE: Mutex<String> = Mutex::new(String::new());

impl State {
    fn trouble(&mut self, why: &str) {
        self.troubles += 1;
        let mut last = held(&TROUBLE);
        if *last != why {
            tracing::warn!("Streamline: a frame without generated pictures: {why}");
            *last = why.to_owned();
        }
    }

    fn tired(&self, enough: u32) -> Option<String> {
        (self.troubles >= enough).then(|| format!("{enough} frames one after the other without its pictures, the last: {}", held(&TROUBLE)))
    }

    fn set(&mut self, f: &Functions, count: u32, retain: bool, size: [u32; 2]) -> i32 {
        let mut options = abi::DlssgOptions::new(if count > 0 { abi::DLSSG_ON } else { abi::DLSSG_OFF });
        options.num_frames_to_generate = count.max(1);
        options.flags = if retain { abi::DLSSG_RETAIN_RESOURCES_WHEN_OFF } else { 0 };
        options.num_back_buffers = BUFFERS;
        (options.color_width, options.color_height) = (size[0], size[1]);
        options.on_error_callback = Some(present_failed);
        // SAFETY: a description that lives for the call, on the thread that presents.
        unsafe { (f.set_options)(&abi::ViewportHandle::new(0), &options) }
    }

    /// From the next present on it makes `count` to each frame. Off, it keeps its memory: the card may still be at its last pictures ([`State::rested`]).
    /// `why`: what the log says of its going off.
    fn switch(&mut self, f: &Functions, count: u32, size: [u32; 2], why: &str) -> Result<(), String> {
        let first = self.most.number == 0;
        if self.most.is_open(count) {
            let mut said = abi::DlssgState::default();
            // SAFETY: a structure to fill.
            let code = unsafe { (f.get_state)(&abi::ViewportHandle::new(0), &mut said, std::ptr::null()) };
            self.most.number = most_of(code, said.num_frames_to_generate_max);
            MOST.store(self.most.number, Relaxed);
            self.can_wait = fine(code) && said.is_vsync_support_available == abi::TRUE;
            tracing::info!("Streamline: it makes up to {} pictures to a frame here, which {} wait for the screen's refresh ({})", self.most.number, if self.can_wait { "can" } else { "cannot" }, abi::result_name(code));
            if first {
                tries(|t| t.pictures += 1);
            }
        }
        self.asked = count;
        let count = count.min(self.most.number);
        if count == self.generated {
            return Ok(());
        }
        let (mut made, mut code) = (count, self.set(f, count, true, size));
        if !fine(code) && count > 1 {
            tracing::warn!("Streamline: {}x is refused ({}), 2x is tried", count + 1, abi::result_name(code));
            (made, code) = (1, self.set(f, 1, true, size));
            if fine(code) {
                self.most = Most { number: 1, wanted: count };
            }
        }
        if !fine(code) {
            return well(code, "slDLSSGSetOptions");
        }
        tracing::info!("Streamline: frame generation {} ({})", if made > 0 { format!("on, {}x", made + 1) } else { format!("off, {why}") }, abi::result_name(code));
        (self.on, self.generated) = (made > 0, made);
        self.retained |= made > 0;
        Ok(())
    }

    /// At every present: nobody wants its pictures, so its memory goes, [`RESTS`] presents after it went off and once the card is through with what came
    /// before. (In one call with going off, the card could still be at its last pictures.) Nobody waits here, and wanted again it keeps it.
    /// `sent`, `done`: the last number our queue was given, and the one the card has come to.
    fn rested(&mut self, f: &Functions, wanted: bool, [sent, done]: [u64; 2]) {
        if self.on || wanted || !self.retained {
            self.rests = 0;
            return;
        }
        if self.rests == 0 {
            self.behind = sent;
        }
        self.rests = self.rests.saturating_add(1);
        // (A card that is gone says `u64::MAX`: nothing is asked of it any more.)
        if self.rests > RESTS && (self.behind..u64::MAX).contains(&done) {
            self.gives_back(f);
        }
    }

    /// The card is through with all it made.
    fn gives_back(&mut self, f: &Functions) {
        if self.on || !self.retained {
            return;
        }
        // (Asked once, whatever it says.)
        let code = self.set(f, 0, false, [0; 2]);
        tracing::info!("Streamline: frame generation gives its memory back ({})", abi::result_name(code));
        (self.retained, self.rests) = (false, 0);
        self.kept.clear();
    }
}

/// Of `asked` pictures to a frame it is told to make `told`, and by its own count makes `makes` (none: it does not say).
fn short(asked: u32, told: u32, makes: Option<u32>) -> Option<[u32; 2]> {
    let makes = makes.unwrap_or(told);
    (makes < asked).then_some([asked + 1, makes + 1])
}

impl State {
    /// [`less`].
    fn less(&self) -> Option<[u32; 2]> {
        if self.on { short(self.asked, self.generated, self.fewer.holds()) } else { None }
    }
}

unsafe extern "C" fn present_failed(error: *const i32) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: the number for the call.
    let code = unsafe { error.as_ref() }.copied().unwrap_or(0);
    ONCE.call_once(|| tracing::warn!("Streamline: a present of its own failed: {:#x}", code as u32));
}

/// How many pictures there are to a frame, the frame's own with them: those asked for, and those shown, if that is fewer.
pub(crate) fn less() -> Option<[u32; 2]> {
    if live() { held(&STATE).less() } else { None }
}

/// It generates at this present, and sees to the times.
pub(super) fn on() -> bool {
    live() && held(&STATE).on
}

/// It generates at this present, and its pictures can wait for the screen's refresh.
pub(super) fn can_wait() -> bool {
    let state = held(&STATE);
    live() && state.on && state.can_wait
}

/// How many it is to put between two frames now.
pub(super) fn generated() -> u32 {
    let state = held(&STATE);
    if state.on { state.generated } else { 0 }
}

/// After the present: so many pictures it put between this frame and the last.
pub(super) fn after_present() -> u32 {
    let Some(f) = FUNCTIONS.get().filter(|_| live()) else { return 0 };
    let mut state = held(&STATE);
    if !state.on {
        return 0;
    }
    let mut said = abi::DlssgState::default();
    // SAFETY: a structure to fill.
    let code = unsafe { (f.get_state)(&abi::ViewportHandle::new(0), &mut said, std::ptr::null()) };
    state.shown += u64::from(said.num_frames_actually_presented);
    state.over += 1;
    if code == abi::RESULT_WARN_OUT_OF_VRAM && !state.full {
        state.full = true;
        tracing::info!("Streamline: it says that the card's memory is full; it goes on");
    }
    let answered = if fine(code) { Ok(()) } else { well(code, "slDLSSGGetState") };
    let went = answered.and_then(|()| match said.status {
        0 => Ok(()),
        // `sl::DLSSGStatus`.
        n => Err(format!("DLSS frame generation says {n:#x} (1: the window is too small, 2: no Reflex, 4: the window's HDR format, 8: the frame's constants, 16: the buffers' order)")),
    });
    state.status = said.status;
    if let Err(why) = went {
        state.trouble(&why);
        return 0;
    }
    state.troubles = 0;
    if state.with >= u64::from(ENOUGH) {
        tries(|t| t.pictures = 0);
    }
    let told = state.generated;
    state.fewer.came(told, said.num_frames_actually_presented)
}

/// The window's buffers are about to be made anew or to go. (Its memory stays for now: [`rested`], [`gives_back`].)
pub(super) fn off() {
    if let Some(f) = FUNCTIONS.get().filter(|_| live()) {
        held(&STATE).goes_off(f);
    }
}

impl State {
    fn goes_off(&mut self, f: &Functions) {
        if self.on {
            let code = self.set(f, 0, true, [0; 2]);
            tracing::info!("Streamline: frame generation off, the window's buffers change ({})", abi::result_name(code));
        }
        (self.on, self.generated, self.rests, self.earlier) = (false, 0, 0, None);
        if !self.retained {
            self.kept.clear();
        }
    }
}

/// [`State::rested`], at every present of buffers of its own, left alone or not.
pub(super) fn rested(card: [u64; 2]) {
    if let Some(f) = FUNCTIONS.get() {
        let wanted = wants() > 0;
        held(&STATE).rested(f, wanted, card);
    }
}

/// Its buffers go for good, and the card is through with every present: so does its memory.
pub(super) fn gives_back() {
    if let Some(f) = FUNCTIONS.get() {
        held(&STATE).gives_back(f);
    }
}

/// For the log's figures.
pub(super) fn line() -> Option<String> {
    live().then(|| {
        let mut state = held(&STATE);
        let [presents, with, shown, over] = [state.presents, state.with, state.shown, state.over];
        (state.shown, state.over) = (0, 0);
        format!("Streamline: {presents} presents, {with} with what pictures are made of; {shown} shown by its own count since the last line, at {over} presents; now {}x, status {:#x}", state.generated + 1, state.status)
    })
}

#[cfg(test)]
#[path = "streamline_tests.rs"]
pub(super) mod tests;
