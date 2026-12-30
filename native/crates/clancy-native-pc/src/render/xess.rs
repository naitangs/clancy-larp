//! Intel's frame generation, the third generator of [`super::generate`]: `libxess_fg.dll` and `libxell.dll`, which the player has.
//!
//! Unlike the other two it is a swap chain: Intel's stands in place of the window's own ([`Proxy::new`]), makes the pictures at the present and sees to their
//! times itself. So nothing of `screen_generated.rs` is used, and the window's buffers are made anew when it is chosen or left. It cannot do without Intel's
//! own library for low latency beside it, whose marks carry each frame's number; NVIDIA's Reflex rests as long ([`super::reflex::rests`]), or both would wait.
//!
//! What a frame is made of is told on the list that draws it into the window's buffer ([`Proxy::tells`]): its depth and movements, the picture without the
//! interface and the panels, and its camera. The library copies them there and then. On cards that are not Intel's it makes one picture to a frame,
//! unless more are asked for as it is loaded ([`unlock`]); those are shown in even steps ([`pace`]).
//!
//! The structures are those of Intel's `xefg_swapchain.h`, `xefg_swapchain_d3d12.h` and `xell.h`, SDK 3.0.
use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::time::Instant;

use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
use windows::core::{GUID, HSTRING, Interface, PCSTR};

use super::canvas::Canvas;
use super::fsr::files;
use super::generate::{self, Generator, Inputs, single};

mod pace;
mod unlock;
pub(super) mod upscale;

pub(super) const PART: &str = "libxess_fg.dll";
pub(super) const LATENCY: &str = "libxell.dll";
/// The most to a frame that it makes on any card. (What it says of this one counts once its swap chain is there.)
pub(super) const MOST: u32 = 3;
/// So many frames one after the other that should have had pictures and got none: it is left alone.
const ENOUGH: u32 = 60;

type Handle = *mut c_void;

// What a swap chain is made for.
const DEPTH_INVERTED: u32 = 1 << 0;
const VECTORS_AT_OUTPUT: u32 = 1 << 2;
const VECTORS_JITTERED: u32 = 1 << 4;
/// The interface is what the window's buffer has and the picture without it does not.
const INTERFACE_IS_THE_DIFFERENCE: u32 = 4;
// What is told of a frame.
const WITHOUT_INTERFACE: u32 = 0;
const DEPTH: u32 = 1;
const VECTORS: u32 = 2;
/// The window's buffer itself: only where the picture lies in it is taken.
const BUFFER: u32 = 4;
/// It is good on this list, at this place, and not longer.
const ONLY_NOW: u32 = 1;
const WARNINGS: u32 = 2;
/// Our textures between lists: `D3D12_RESOURCE_STATE_COMMON` ([`generate::Lie::Home`]).
const HOME: i32 = 0;

#[repr(C)]
struct Init {
    swap_chain: *mut c_void,
    flags: u32,
    most: u32,
    nodes: [u32; 2],
    /// Memory of the caller's for its buffers and textures: none, it takes its own.
    buffers: *mut c_void,
    buffers_at: u64,
    textures: *mut c_void,
    textures_at: u64,
    pipelines: *mut c_void,
    interface: u32,
}

#[repr(C)]
struct Told {
    kind: u32,
    good_for: u32,
    at: [u32; 2],
    size: [u32; 2],
    resource: *mut c_void,
    state: i32,
}

#[repr(C)]
struct Constants {
    view: [[f32; 4]; 4],
    projection: [[f32; 4]; 4],
    jitter: [f32; 2],
    vectors_scale: [f32; 2],
    reset: u32,
    milliseconds: f32,
}

#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
struct Shown {
    pictures: u32,
    answer: i32,
    on: u32,
}

#[repr(C)]
#[derive(Default)]
struct Properties {
    descriptors: u32,
    buffers: u64,
    textures: u64,
    constants: u64,
    most: u32,
}

#[repr(C)]
#[derive(Default)]
struct Version([u16; 4]);

#[repr(C)]
struct SleepMode {
    least_us: u32,
    /// Bit 0: low latency.
    bits: u32,
}

const _: () = assert!(size_of::<Init>() == 72 && size_of::<Told>() == 40 && size_of::<Constants>() == 152 && size_of::<Properties>() == 40);

type Say = unsafe extern "C" fn(*const c_char, u32, *mut c_void);

struct Api {
    destroy: unsafe extern "C" fn(Handle) -> i32,
    create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    says: unsafe extern "C" fn(Handle, u32, Say, *mut c_void) -> i32,
    latency: unsafe extern "C" fn(Handle, Handle) -> i32,
    init: unsafe extern "C" fn(Handle, HWND, *const DXGI_SWAP_CHAIN_DESC1, *const c_void, *mut c_void, *mut c_void, *const Init) -> i32,
    swap_chain: unsafe extern "C" fn(Handle, *const GUID, *mut *mut c_void) -> i32,
    properties: unsafe extern "C" fn(Handle, *mut Properties) -> i32,
    set_count: unsafe extern "C" fn(Handle, u32) -> i32,
    set_enabled: unsafe extern "C" fn(Handle, u32) -> i32,
    tell: unsafe extern "C" fn(Handle, *mut c_void, u32, *const Told) -> i32,
    tell_constants: unsafe extern "C" fn(Handle, u32, *const Constants) -> i32,
    present_is: unsafe extern "C" fn(Handle, u32) -> i32,
    shown: unsafe extern "C" fn(Handle, *mut Shown) -> i32,
    xell_create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    xell_destroy: unsafe extern "C" fn(Handle) -> i32,
    xell_mode: unsafe extern "C" fn(Handle, *const SleepMode) -> i32,
    xell_sleep: unsafe extern "C" fn(Handle, u32) -> i32,
    xell_mark: unsafe extern "C" fn(Handle, u32, u32) -> i32,
}

static API: OnceLock<Result<Api, String>> = OnceLock::new();
/// The version that runs.
pub(super) static RUNS: super::fsr::Runs = super::fsr::Runs::none();

/// Where the player has the files, or where they were looked for.
fn folder() -> &'static Result<PathBuf, String> {
    static FOLDER: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let (folder, passed) = files::first(&files::places_of_intels(files::home().as_deref()))
            .map_err(|looked| format!("Intel's {PART} and {LATENCY} are not there (`clancy get-xess` fetches them); looked for in: {looked}"))?;
        if !passed.is_empty() {
            tracing::info!("frame generation: XeSS: passed by: {passed}");
        }
        Ok(folder)
    })
}

/// `clancy.exe`, which can fetch them: it leaves word where it is ("..|..", as for `rr/made.rs`), and else is in the folder above this program's.
pub(super) fn fetcher() -> Option<PathBuf> {
    let said = std::env::var("CLANCY_NATIVE_RAW_BY").ok().and_then(|by| Some(PathBuf::from(by.split('|').next()?)));
    let above = || Some(std::env::current_exe().ok()?.parent()?.parent()?.join("clancy.exe"));
    said.filter(|exe| exe.is_file()).or_else(|| above().filter(|exe| exe.is_file()))
}

/// Whether the player lacks Intel's files and they can be fetched for them from the menu.
pub(crate) fn to_fetch() -> bool {
    folder().is_err() && fetcher().is_some()
}

/// Has them fetched, which takes as long as the download does. The game knows of them from its next start on.
pub(crate) fn fetch() -> Result<(), String> {
    fetched_by(&fetcher().ok_or("clancy.exe was not found")?, "get-xess", PATIENCE)?;
    files::first(&files::places_of_intels(files::home().as_deref())).map(|_| ()).map_err(|looked| format!("they are not there: {looked}"))
}

/// How long a download may take.
pub(super) const PATIENCE: std::time::Duration = std::time::Duration::from_secs(900);

/// Has `exe` do `what`, its word for fetching somebody's files.
pub(super) fn fetched_by(exe: &Path, what: &str, patience: std::time::Duration) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let none = Stdio::null;
    let mut other = Command::new(exe);
    other.arg(what).stdin(none()).stdout(none()).stderr(none()).creation_flags(CREATE_NO_WINDOW);
    let mut other = other.spawn().map_err(|e| format!("starting {}: {e}", exe.display()))?;
    let since = std::time::Instant::now();
    loop {
        match other.try_wait().map_err(|e| e.to_string())? {
            Some(ended) if ended.success() => return Ok(()),
            Some(ended) => return Err(format!("`clancy {what}` ended with {ended}")),
            None if since.elapsed() >= patience => {
                let _ = other.kill();
                let _ = other.wait();
                return Err(format!("not done within {} s", patience.as_secs()));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
}

/// Says whether it can be had. Nothing of Intel's is loaded before it is chosen.
pub(super) fn install() {
    generate::offered(Generator::Xess, folder().clone().map(|_| MOST));
}

/// What its swap chain said that it makes to a frame here; [`MOST`] before that.
static HERE: AtomicU32 = AtomicU32::new(MOST);

pub(super) fn most() -> u32 {
    HERE.load(Relaxed)
}

/// How Intel's limit on a card that is not Intel's stands, where it had to be lifted: seen to once, before the library has a context.
static LIMIT: OnceLock<Result<unlock::Raised, String>> = OnceLock::new();

/// The most pictures to a frame where the limit is lifted.
fn lifted() -> Option<u32> {
    match LIMIT.get()? {
        Ok(unlock::Raised::Ours(_)) => Some(unlock::MOST),
        Ok(unlock::Raised::Others(n, _)) => Some((*n).min(unlock::MOST)),
        Err(_) => None,
    }
}

/// More than it makes in this run would be made from the next start on: the limit is lifted only as the library is loaded.
pub(super) fn more_next_start() -> bool {
    API.get().is_some() && LIMIT.get().is_none() && !BY_INTEL.load(Relaxed) && unlock::enabled()
}

/// The card is Intel's, or it is not known whose.
static BY_INTEL: AtomicBool = AtomicBool::new(true);

/// Whose card `device` is.
fn vendor(factory: &IDXGIFactory2, device: &ID3D12Device) -> Option<u32> {
    // SAFETY: live objects.
    unsafe { factory.cast::<IDXGIFactory4>().ok()?.EnumAdapterByLuid::<IDXGIAdapter1>(device.GetAdapterLuid()).ok()?.GetDesc1().ok() }.map(|said| said.VendorId)
}

const INTEL: u32 = 0x8086;

/// `more`: it is to make more pictures to a frame than Intel's limit has.
fn load(folder: &Path, more: bool) -> Result<Api, String> {
    let open = |name: &str| {
        let file = folder.join(name);
        // SAFETY: the player's own file; what it needs is looked for beside it.
        unsafe { LoadLibraryExW(&HSTRING::from(file.as_os_str()), None, LOAD_WITH_ALTERED_SEARCH_PATH) }.map_err(|e| format!("{}: {e}", file.display()))
    };
    // (The other one takes it by its name.)
    let (xell, fg) = (open(LATENCY)?, open(PART)?);
    if more {
        match LIMIT.get_or_init(|| unlock::apply(fg.0, xell.0, unlock::ring2())) {
            Ok(unlock::Raised::Ours(ring)) => tracing::info!(
                "frame generation: XeSS: Intel's limit of 2x on this card lifted in memory, up to {}x{} (Intel's library altered in this process only, its file untouched; CLANCY_XESS_FG_UNLOCK=0 leaves it as it is)",
                unlock::MOST + 1,
                if *ring { ", with a ring of two" } else { "" }
            ),
            Ok(unlock::Raised::Others(n, _)) => tracing::info!("frame generation: XeSS: another tool has lifted Intel's limit, up to {}x; nothing altered here", n + 1),
            Err(why) => tracing::warn!("frame generation: XeSS: Intel's limit of 2x on this card stays: {why}"),
        }
    }
    fn find(library: HMODULE, name: &CStr) -> Result<usize, String> {
        // SAFETY: a library that is there for good.
        unsafe { GetProcAddress(library, PCSTR(name.as_ptr().cast())) }.map(|f| f as usize).ok_or_else(|| format!("no {} in it", name.to_string_lossy()))
    }
    macro_rules! f {
        ($library:expr, $name:literal) => {
            // SAFETY: the function of this name, with the field's signature in Intel's headers.
            unsafe { std::mem::transmute::<usize, _>(find($library, $name)?) }
        };
    }
    let versions: [unsafe extern "C" fn(*mut Version) -> i32; 2] = [f!(fg, c"xefgSwapChainGetVersion"), f!(xell, c"xellGetVersion")];
    let [ours, latency] = versions.map(|ask| {
        let mut v = Version::default();
        // SAFETY: a place for the answer.
        unsafe { ask(&mut v) };
        format!("{}.{}.{}", v.0[0], v.0[1], v.0[2])
    });
    tracing::info!("frame generation: XeSS {ours}, with XeLL {latency}, from {}", folder.display());
    RUNS.is(Some(ours));
    Ok(Api {
        destroy: f!(fg, c"xefgSwapChainDestroy"),
        create: f!(fg, c"xefgSwapChainD3D12CreateContext"),
        says: f!(fg, c"xefgSwapChainSetLoggingCallback"),
        latency: f!(fg, c"xefgSwapChainSetLatencyReduction"),
        init: f!(fg, c"xefgSwapChainD3D12InitFromSwapChainDesc"),
        swap_chain: f!(fg, c"xefgSwapChainD3D12GetSwapChainPtr"),
        properties: f!(fg, c"xefgSwapChainGetProperties"),
        set_count: f!(fg, c"xefgSwapChainSetNumInterpolatedFrames"),
        set_enabled: f!(fg, c"xefgSwapChainSetEnabled"),
        tell: f!(fg, c"xefgSwapChainD3D12TagFrameResource"),
        tell_constants: f!(fg, c"xefgSwapChainTagFrameConstants"),
        present_is: f!(fg, c"xefgSwapChainSetPresentId"),
        shown: f!(fg, c"xefgSwapChainGetLastPresentStatus"),
        xell_create: f!(xell, c"xellD3D12CreateContext"),
        xell_destroy: f!(xell, c"xellDestroyContext"),
        xell_mode: f!(xell, c"xellSetSleepMode"),
        xell_sleep: f!(xell, c"xellSleep"),
        xell_mark: f!(xell, c"xellAddMarkerData"),
    })
}

unsafe extern "C" fn says(text: *const c_char, level: u32, _: *mut c_void) {
    /// (It may say the same at every frame.)
    static LINES: AtomicU32 = AtomicU32::new(0);
    if text.is_null() || LINES.fetch_add(1, Relaxed) >= 40 {
        return;
    }
    // SAFETY: a text that ends in nought, for the call.
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    if level > WARNINGS { tracing::warn!("XeSS says: {}", text.trim()) } else { tracing::info!("XeSS says: {}", text.trim()) }
}

fn well(what: &str, code: i32) -> Result<(), String> {
    // (Above nought are warnings.)
    if code >= 0 { Ok(()) } else { Err(format!("{what} ({code})")) }
}

/// Goes by itself: one of its two contexts.
struct Context(Handle, unsafe extern "C" fn(Handle) -> i32);

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: made by the library, and nobody else has it.
        let code = unsafe { (self.1)(self.0) };
        if code != 0 {
            tracing::warn!("frame generation: something of XeSS's does not go ({code})");
        }
    }
}

/// Its low latency (XeLL), which holds a tick of the game back and is told where a frame's parts begin and end: [`super::reflex`] sees to both, on the
/// threads that do them.
pub(super) struct Latency {
    api: &'static Api,
    of: Context,
}

// SAFETY: the library is made to be told of a frame by the thread each part runs on.
unsafe impl Send for Latency {}
// SAFETY: as above.
unsafe impl Sync for Latency {}

impl Latency {
    /// Before anything of `frame` begins: returns when it may.
    pub(super) fn sleep(&self, frame: u64) -> i32 {
        // SAFETY: a context of ours.
        unsafe { (self.api.xell_sleep)(self.of.0, frame as u32) }
    }

    /// `kind`: `xell_latency_marker_type_t`, whose first six are numbered as NVIDIA's.
    pub(super) fn mark(&self, frame: u64, kind: u32) -> i32 {
        // SAFETY: as above.
        unsafe { (self.api.xell_mark)(self.of.0, frame as u32, kind) }
    }
}

struct Now {
    /// The number of the present that comes, which its markers have too, and the highest there was.
    id: u32,
    last: u32,
    count: u32,
    on: bool,
    troubles: u32,
    trouble: String,
    first: bool,
    /// When the frame before was told of.
    told: Option<Instant>,
    /// Since the last line: presents, those told of, pictures it says it showed.
    figures: [u64; 3],
    /// Consecutive frames with inputs since the last pause.
    streak: u32,
    /// Median frame time in ms from [`pace::presents`] (`0.0`: unknown).
    frame_ms: f32,
    rhythm: pace::Rhythm,
}

/// After a pause, wait for two consecutive frames with inputs before resuming generation so a
/// single menu/load transition frame is not fed into XeSS FG.
fn resumes(on: bool, streak: u32) -> bool {
    on || streak >= 2
}

/// Value for `xefg_swapchain_frame_constant_data_t::frameRenderTime` (ms; `0.0` = unknown).
/// Passing raw wall-clock present intervals at 2x (`!paces`) feeds `Present()`/`xellSleep()`
/// waits back into Intel's pacer and locks the frame rate after any transient hitch.
fn frame_render_time_ms(paces: bool, each: u32, frame_ms: f32, reset: bool) -> f32 {
    if !paces || each == 0 || reset || !frame_ms.is_finite() || frame_ms <= 0.0 {
        return 0.0;
    }
    frame_ms.min(generate::HITCH_RESET_MS)
}

/// Its swap chain's keeper. Whoever has buffers of that lets them go first, and then this. Used under the window's lock.
pub(super) struct Proxy {
    api: &'static Api,
    flags: u32,
    /// What is shown is timed by [`pace`].
    paces: bool,
    now: RefCell<Now>,
    // (In this order: the one makes use of the other.)
    fg: Context,
    xell: Arc<Latency>,
}

// SAFETY: one thread at a time has the window's lock, and the library does not ask for a certain one.
unsafe impl Send for Proxy {}

/// What a frame is made of, for [`Proxy::tells`].
pub(super) struct Work<'a> {
    pub(super) inputs: &'a Inputs,
    /// What the window's buffer has without the interface and the panels, at home.
    pub(super) plain: &'a ID3D12Resource,
    /// Where the picture lies in both: what is beside it is shown as it is.
    pub(super) canvas: Canvas,
    pub(super) each: u32,
}

/// What of a frame's textures the swap chain has to be made for.
fn flags(said: &generate::Said) -> u32 {
    [(said.inverted, DEPTH_INVERTED), (said.vectors_jittered, VECTORS_JITTERED), (said.vectors_size != said.render, VECTORS_AT_OUTPUT)]
        .iter()
        .map(|&(is, mark)| if is { mark } else { 0 })
        .sum()
}

impl Proxy {
    /// Intel's swap chain on `window`, which has none, and what keeps it.
    pub(super) fn new(device: &ID3D12Device, factory: &IDXGIFactory2, queue: &ID3D12CommandQueue, window: HWND, desc: &DXGI_SWAP_CHAIN_DESC1) -> Result<(IDXGISwapChain1, Proxy), String> {
        let folder = folder().as_ref().map_err(String::clone)?;
        let vendor = vendor(factory, device);
        let intels = vendor.is_none_or(|v| v == INTEL);
        BY_INTEL.store(intels, Relaxed);
        let more = unlock::needed(generate::stands().0 + 1, intels, unlock::enabled());
        let api = API.get_or_init(|| load(folder, more)).as_ref().map_err(String::clone)?;
        let made = |what: &str, handle: Handle, code: i32| well(what, code).and_then(|()| if handle.is_null() { Err(format!("{what}: nothing")) } else { Ok(handle) });
        // (The engine's, for all its frames.)
        let flags = DEPTH_INVERTED;
        // SAFETY: live objects of Direct3D's, descriptions there for the call, places for the answers.
        unsafe {
            let mut handle = null_mut();
            let code = (api.xell_create)(device.as_raw(), &mut handle);
            let xell = Arc::new(Latency { api, of: Context(made("XeLL", handle, code)?, api.xell_destroy) });
            well("XeLL's mode", (api.xell_mode)(xell.of.0, &SleepMode { least_us: 0, bits: 1 }))?;
            let mut handle = null_mut();
            let code = (api.create)(device.as_raw(), &mut handle);
            let fg = Context(made("a context", handle, code)?, api.destroy);
            (api.says)(fg.0, WARNINGS, says, null_mut());
            well("XeLL with it", (api.latency)(fg.0, xell.of.0))?;
            let init = Init {
                swap_chain: null_mut(),
                flags,
                // (As many as the card has: a number above that is refused.)
                most: lifted().unwrap_or(u32::MAX),
                nodes: [0; 2],
                buffers: null_mut(),
                buffers_at: 0,
                textures: null_mut(),
                textures_at: 0,
                pipelines: null_mut(),
                interface: INTERFACE_IS_THE_DIFFERENCE,
            };
            // (A tool that lifts the limit sees to the times too.)
            let mode = pace::mode();
            let paces = mode == pace::Mode::On && !intels && lifted().is_some_and(|n| n > 1) && !matches!(LIMIT.get(), Some(Ok(unlock::Raised::Others(..))));
            let stand_in = (paces || mode == pace::Mode::Measure).then(|| pace::factory(factory, Some(queue))).flatten();
            let factory = stand_in.as_ref().unwrap_or(factory);
            well("a window's buffers", (api.init)(fg.0, window, desc, null(), queue.as_raw(), factory.as_raw(), &init))?;
            let mut swap = null_mut();
            let code = (api.swap_chain)(fg.0, &IDXGISwapChain4::IID, &mut swap);
            let swap = IDXGISwapChain4::from_raw(made("its swap chain", swap, code)?);
            let mut properties = Properties::default();
            well("what it can do", (api.properties)(fg.0, &mut properties))?;
            if properties.most == 0 {
                return Err("it makes no pictures on this card".into());
            }
            let most = properties.most.min(lifted().unwrap_or(u32::MAX));
            HERE.store(most.min(generate::MOST), Relaxed);
            let paces = paces && pace::in_place();
            tracing::info!("frame generation: the window's buffers are XeSS's, which makes up to {most} to a frame here and shows them {}", if paces { "at times of ours" } else { "itself" });
            let now = Now { id: 0, last: 0, count: 0, on: false, troubles: 0, trouble: String::new(), first: true, told: None, figures: Default::default(), streak: 0, frame_ms: 0.0, rhythm: pace::Rhythm::default() };
            Ok((swap.cast().map_err(crate::d3d::err("XeSS's swap chain"))?, Proxy { api, flags, paces, now: RefCell::new(now), fg, xell }))
        }
    }

    pub(super) fn latency(&self) -> &Arc<Latency> {
        &self.xell
    }

    fn switch(&self, now: &mut Now, on: bool) -> Result<(), String> {
        if now.on == on {
            return Ok(());
        }
        // SAFETY: a context of ours.
        well("being switched", unsafe { (self.api.set_enabled)(self.fg.0, on.into()) })?;
        now.on = on;
        Ok(())
    }

    fn pause(&self, now: &mut Now) -> Result<(), String> {
        now.streak = 0;
        now.told = None;
        now.frame_ms = 0.0;
        now.rhythm = pace::Rhythm::default();
        self.switch(now, false)
    }

    fn has_trouble(&self, now: &mut Now, why: String) {
        let _ = self.pause(now);
        now.troubles += 1;
        if now.trouble != why {
            tracing::warn!("frame generation: XeSS: a frame without generated pictures: {why}");
            now.trouble = why;
        }
        if now.troubles == ENOUGH {
            // (The window's buffers are made anew without it: `screen.rs`.)
            generate::give_up(Generator::Xess, format!("{ENOUGH} frames one after the other without its pictures, the last: {}", now.trouble));
        }
    }

    /// The next present shows the frame `work` says, whose number in the markers is `id`; none: one that nothing can be made of (a menu, a film, a load).
    ///
    /// # Safety
    /// `list` is open and draws the window's buffer; the textures are at home, and live until it has run.
    pub(super) unsafe fn tells(&self, list: &ID3D12GraphicsCommandList7, id: u64, work: Option<Work>) {
        let now = &mut *self.now.borrow_mut();
        now.id = id as u32;
        // (A picture no tick made may have come between two that one did, with a number above the second's: the library wants them to rise.)
        let work = work.filter(|_| now.id > now.last);
        now.last = now.last.max(now.id);
        let of = work.and_then(|work| work.inputs.view.filter(|_| work.each > 0).map(|view| (work, view)));
        let Some((work, view)) = of else {
            if let Err(why) = self.pause(now) {
                self.has_trouble(now, why);
            }
            return;
        };
        let said = &work.inputs.said;
        let at = Instant::now();
        let told = (|| {
            if flags(said) != self.flags {
                return Err(format!("its depth or movements are of another kind ({:#x}, not {:#x})", flags(said), self.flags));
            }
            now.streak = now.streak.saturating_add(1);
            if !resumes(now.on, now.streak) {
                return Ok(());
            }
            let was_on = now.on;
            let gap_ms = now.told.replace(at).filter(|_| was_on).map_or(0.0, |last| at.saturating_duration_since(last).as_secs_f32() * 1000.0);
            let reset = said.reset || !was_on || gap_ms >= generate::HITCH_RESET_MS;
            if reset {
                now.frame_ms = 0.0;
                now.rhythm = pace::Rhythm::default();
            }
            if now.count != work.each {
                if now.on {
                    self.switch(now, false)?;
                }
                // SAFETY: a context of ours.
                well("so many pictures", unsafe { (self.api.set_count)(self.fg.0, work.each) })?;
                now.count = work.each;
            }
            self.switch(now, true)?;
            let copies = &work.inputs.copies;
            let Canvas { at, picture, .. } = work.canvas;
            for (what, kind, resource, at, size) in [
                ("its depth", DEPTH, copies.depth.as_raw(), [0; 2], said.render),
                ("its movements", VECTORS, copies.vectors.as_raw(), [0; 2], said.vectors_size),
                ("its picture", WITHOUT_INTERFACE, work.plain.as_raw(), at, picture),
                ("the window's buffer", BUFFER, null_mut(), at, picture),
            ] {
                let told = Told { kind, good_for: ONLY_NOW, at, size, resource, state: HOME };
                // SAFETY: the caller's.
                well(what, unsafe { (self.api.tell)(self.fg.0, list.as_raw(), now.id, &told) })?;
            }
            let milliseconds = frame_render_time_ms(self.paces, work.each, now.frame_ms, reset);
            let constants = Constants {
                view: single(&view.from_world),
                projection: single(&view.to_clip),
                jitter: said.jitter,
                vectors_scale: said.vectors_scale.map(|v| if v == 0.0 { 1.0 } else { v }),
                // Reset history after a pause, discontinuity, or long frame stall.
                reset: reset.into(),
                milliseconds,
            };
            // SAFETY: a context of ours, a description that is there for the call.
            well("its camera", unsafe { (self.api.tell_constants)(self.fg.0, now.id, &constants) })?;
            now.figures[1] += 1;
            Ok(())
        })();
        if let Err(why) = told {
            self.has_trouble(now, why);
        }
    }

    /// Right before the window's present.
    pub(super) fn present_begins(&self) {
        let now = &mut *self.now.borrow_mut();
        // (Where the limit is lifted, one picture to a frame too: the library no longer sees to its time.)
        let each = if now.on { now.count + 1 } else { 1 };
        now.frame_ms = pace::presents(&mut now.rhythm, each, self.paces && each > 1);
        // SAFETY: a context of ours.
        unsafe { (self.api.present_is)(self.fg.0, now.id) };
    }

    /// Right after it: how many pictures there were besides the frame's own.
    pub(super) fn present_ends(&self) -> u32 {
        let now = &mut *self.now.borrow_mut();
        let mut shown = Shown::default();
        // SAFETY: a context of ours, a place for the answer.
        let code = unsafe { (self.api.shown)(self.fg.0, &mut shown) };
        now.figures[0] += 1;
        let made = if now.on { between(code, &shown) } else { Ok(0) };
        match made {
            Err(why) => self.has_trouble(now, why),
            Ok(n) => {
                if n > 0 {
                    now.troubles = 0;
                    if std::mem::take(&mut now.first) {
                        tracing::info!("frame generation: the first pictures by XeSS: {n} to a frame");
                    }
                }
                now.figures[2] += u64::from(n) + 1;
            }
        }
        made_or_none(code, &shown, now.on)
    }

    /// The window's buffers are about to change.
    pub(super) fn off(&self) {
        let mut now = self.now.borrow_mut();
        let _ = self.pause(&mut now);
    }

    /// For the log's figures.
    pub(super) fn line(&self) -> String {
        let now = &mut *self.now.borrow_mut();
        let [presents, told, shown] = std::mem::take(&mut now.figures);
        format!("XeSS: {presents} presents, {told} with what pictures are made of, {shown} pictures shown by its own count; {}{}", if now.on { "on" } else { "off" }, pace::line().map(|said| format!("; {said}")).unwrap_or_default())
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        tracing::info!("frame generation: XeSS's swap chain goes; {}", self.line());
        // (A tick may just be held back by it. The next one is made only after this one is gone.)
        super::reflex::by_intel(None);
        for _ in 0..100 {
            if Arc::strong_count(&self.xell) == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// How many pictures the last present put before the frame's own.
fn between(code: i32, shown: &Shown) -> Result<u32, String> {
    well("the last present", code)?;
    well("a picture", shown.answer)?;
    Ok(shown.pictures.saturating_sub(1))
}

fn made_or_none(code: i32, shown: &Shown, on: bool) -> u32 {
    if on { between(code, shown).unwrap_or(0) } else { 0 }
}

#[cfg(test)]
#[path = "xess_tests.rs"]
mod tests;
