//! AMD FSR in place of the title's FidelityFX upscaler: the second answer
//! of [`crate::dlss`], whose four entry points pass a context made for FSR
//! here. The title's descriptions are FidelityFX's public API, the same
//! structures AMD's PC runtime takes ([`crate::ffx`]), so FSR is the title's
//! own calls passed on with what names the console replaced by the host's:
//! the backend description, the command list and the resources.
//!
//! The runtime picks the newest upscaler the card has (FSR 4 on the AMD
//! cards that have it, else FSR 3.1); [`version`] says which.
//!
//! The third answer of [`crate::dlss`], DittoSR, is the same path on its
//! own runtime ([`ffx::Library::Ditto`]): a context remembers the runtime
//! that made it, and its queries and dispatches go to that one.
//!
//! AMD's documents ask that every input be readable by a compute shader
//! when the dispatch is recorded, and the output writable
//! (`super-resolution-upscaler.md`, "Input resources"). A title texture's
//! host texture is driven by enhanced barriers alone (`crate::barriers`),
//! and is in the layout the title's barriers leave it in: the state the
//! title states in the description. So each resource is stated as the
//! title states it where that holds the read or unordered access the
//! runtime needs; one stated without (the title's reactive and
//! transparency masks, left as its mask pass wrote them,
//! `gctx_ffx_dispatch_pass_q`) is moved for the
//! dispatch and back by a transition of the title's kind
//! ([`crate::barriers::title_transition`]). Not known, the SDK having no
//! backend source: whether the runtime records barriers of its own on what
//! it is handed.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::Interface;

use crate::ffx::{self, Header};
use crate::object::This;

/// `ffxCreateContextDescUpscale`.
#[repr(C)]
#[derive(Clone, Copy)]
struct CreateUpscale {
    header: Header,
    flags: u32,
    max_render: [u32; 2],
    max_upscale: [u32; 2],
    message: Option<Message>,
}

/// `ffxCreateContextDescUpscaleVersion`: the version of the headers the
/// descriptions' layout is from.
#[repr(C)]
struct UpscaleVersion {
    header: Header,
    version: u32,
}

/// `ffxApiMessage`.
type Message = unsafe extern "C" fn(kind: u32, text: *const u16);

/// `ffxDispatchDescUpscale` (its booleans as bytes, as the title writes
/// them).
#[repr(C)]
#[derive(Clone, Copy)]
struct DispatchUpscale {
    header: Header,
    command_list: *mut c_void,
    /// Colour, depth, motion vectors, exposure, reactive, transparency and
    /// composition, output.
    resources: [ffx::Resource; 7],
    jitter: [f32; 2],
    vectors_scale: [f32; 2],
    render: [u32; 2],
    upscale: [u32; 2],
    sharpen: u8,
    sharpness: f32,
    frame_ms: f32,
    pre_exposure: f32,
    reset: u8,
    planes: [f32; 2],
    fov: f32,
    meters: f32,
    flags: u32,
}

const _: () = {
    assert!(std::mem::size_of::<ffx::Resource>() == 0x30);
    assert!(std::mem::size_of::<CreateUpscale>() == 0x30);
    assert!(std::mem::offset_of!(DispatchUpscale, jitter) == 0x168);
    assert!(std::mem::offset_of!(DispatchUpscale, sharpness) == 0x18C);
    assert!(std::mem::offset_of!(DispatchUpscale, reset) == 0x198);
    assert!(std::mem::size_of::<DispatchUpscale>() == 0x1B0);
};

const OUTPUT: usize = 6;
/// The title's reactive mask and its transparency and composition mask.
const REACTIVE: usize = 4;
const TRANSPARENCY: usize = 5;
/// `FFX_API_RESOURCE_STATE_COMMON`.
const STATE_COMMON: u32 = 1 << 0;
/// The inputs the dispatch cannot do without: colour, depth, motion
/// vectors.
const REQUIRED: [usize; 3] = [0, 1, 2];

/// `FFX_UPSCALE_ENABLE_*` create flags the frame generation is told.
const DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const MV_JITTERED: u32 = 1 << 2;
const DEPTH_INVERTED: u32 = 1 << 3;
/// FSR's optional automatic exposure adjustment (`FFX_UPSCALE_ENABLE_AUTO_EXPOSURE`, 0x20).
const AUTO_EXPOSURE: u32 = 1 << 5;

static WITHOUT_AUTO_EXPOSURE: OnceLock<bool> = OnceLock::new();
static PRE_EXPOSURE: OnceLock<Option<f32>> = OnceLock::new();
static WITHOUT_MASKS: OnceLock<bool> = OnceLock::new();

/// Whether the title's reactive and transparency masks are given to the
/// runtime: not with `CLANCY_FSR_MASKS=0` (`off`, `false`, `no`), a test of
/// whether they are what spoils a picture (FSR and DittoSR, every card).
fn masks_given() -> bool {
    !*WITHOUT_MASKS.get_or_init(|| {
        let off = parse_without_auto_exposure(std::env::var("CLANCY_FSR_MASKS").ok().as_deref());
        if off {
            tracing::info!("upscaler (FidelityFX): the title's reactive and transparency masks are not given (CLANCY_FSR_MASKS=0)");
        }
        off
    })
}

/// Whether a switch's value turns it off: `0`, `off`, `false`, `no`.
fn parse_without_auto_exposure(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        )
    })
}

fn without_auto_exposure() -> bool {
    *WITHOUT_AUTO_EXPOSURE.get_or_init(|| {
        parse_without_auto_exposure(std::env::var("CLANCY_FSR_AUTO_EXPOSURE").ok().as_deref())
    })
}

fn parse_pre_exposure(value: Option<&str>) -> Option<f32> {
    value?
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn pre_exposure_override() -> Option<f32> {
    *PRE_EXPOSURE
        .get_or_init(|| parse_pre_exposure(std::env::var("CLANCY_FSR_PRE_EXPOSURE").ok().as_deref()))
}

/// Each runtime's answer ([`ffx::Library`]), at the first ask.
static PREPARED: [OnceLock<Result<String, String>>; 2] = [const { OnceLock::new() }; 2];

/// Makes a runtime ready ([`crate::ffx::prepare`]) and checks that it
/// offers an upscaler on the host device. Ok: the line to print; Err: why
/// it is not used.
pub fn prepare(library: ffx::Library) -> Result<String, String> {
    PREPARED[library as usize]
        .get_or_init(|| {
            let line = ffx::prepare(library)?;
            if ffx::versions(library, ffx::CREATE_UPSCALE).is_empty() {
                return Err(format!("the FidelityFX runtime offers no upscaler on this device ({line})"));
            }
            Ok(line)
        })
        .clone()
}

/// The runtime can answer: [`prepare`] found it and an upscaler.
pub fn ready(library: ffx::Library) -> bool {
    PREPARED[library as usize].get().is_some_and(Result::is_ok)
}

/// The version the last context made runs, as the runtime names it.
static RUNNING: [Mutex<Option<String>>; 2] = [const { Mutex::new(None) }; 2];

/// The version that answers: the one the last context made runs, else the
/// newest the runtime offers (the one it picks).
/// The version of the runtime running now, without asking the library (the
/// performance panel, four times a second): `None` before its first context.
pub(crate) fn running_version(library: ffx::Library) -> Option<String> {
    RUNNING[library as usize].lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn version(library: ffx::Library) -> Option<String> {
    let running = RUNNING[library as usize].lock().unwrap_or_else(|e| e.into_inner()).clone();
    running.or_else(|| {
        if ready(library) {
            ffx::versions(library, ffx::CREATE_UPSCALE).into_iter().next().map(|v| {
                if library == ffx::Library::Amd
                    && v.1.starts_with("4.")
                    && let Some(model) = crate::fsr4_model::active_override()
                {
                    format!("{} ({})", v.1, model.label())
                } else {
                    v.1
                }
            })
        } else {
            None
        }
    })
}

/// The upscaler version asked for when `CLANCY_FSR_VERSION` is not set (`amd`: AMD's runtime on
/// an AMD host): FSR 3 on an RDNA 1 card; FSR 4 on RDNA 2 and RDNA 3 (RX 6000, RX 7000), where the
/// runtime offers it but does not pick it by itself; else none (the newest the runtime offers,
/// FSR 4 on RX 9000). A version the runtime does not offer leaves its newest.
fn default_version(amd: bool, generation: Option<crate::amdgen::AmdGen>) -> Option<&'static str> {
    use crate::amdgen::AmdGen;
    if !amd {
        return None;
    }
    match generation {
        Some(AmdGen::Rdna1) => Some("3"),
        Some(AmdGen::Rdna2 | AmdGen::Rdna3) => Some("4"),
        _ => None,
    }
}

/// The runtime's context. Destroyed when the last share goes: the title's
/// context's, and each host list's that recorded a dispatch of it
/// ([`crate::host::HostList::hold`]), let go once it has run: the runtime
/// releases its resources at once.
struct Runtime {
    /// The runtime that made it.
    library: ffx::Library,
    /// One caller at a time (`crate::ffx::Api`).
    context: Mutex<ffx::Context>,
    /// A dispatch since the last one recorded did not reach the runtime.
    gap: Gap,
    /// The render and output sizes the context was made for.
    max_render: [u32; 2],
    max_upscale: [u32; 2],
}

/// The largest side of a 2D texture D3D12 makes
/// (`D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION`): no input or output of the
/// runtime's can be larger.
const MAX_SIDE: u32 = 16384;

/// Whether a context of these sizes, or a dispatch of them, can be given
/// to the runtime: no side is zero ([`crate::dlss::sizes_usable`]) and
/// none is past D3D12's limit. Else it is refused with the FidelityFX API's
/// answer to a bad parameter ([`ffx::PARAMETER`]), as the title handles.
fn sizes_fit(render: [u32; 2], upscale: [u32; 2]) -> bool {
    crate::dlss::sizes_usable(render, upscale) && render.iter().chain(&upscale).all(|&side| side <= MAX_SIDE)
}

/// Whether a dispatch's sizes are past those its context was made for.
/// Not refused: whether the runtime takes them is its own to say. Said.
fn past_maxima(render: [u32; 2], upscale: [u32; 2], max_render: [u32; 2], max_upscale: [u32; 2]) -> bool {
    (0..2).any(|i| render[i] > max_render[i] || upscale[i] > max_upscale[i])
}

/// Whether the context's history misses a frame: a dispatch of the title's
/// recorded nothing (no host list, resource or runtime) or the runtime
/// refused it. The next one the runtime records then restarts the history,
/// as DLSS does (`crate::dlss`'s `History`): what it holds is of a frame
/// that is not the one before, and FSR would carry it on (smears of bright,
/// moving lights). So does one more than a second after the last recorded
/// (a pause or a menu: `crate::dlss::LastRun`).
#[derive(Default)]
struct Gap {
    missed: AtomicBool,
    last: crate::dlss::LastRun,
    /// Made while the title runs in place of another upscaler's context
    /// (`crate::dlss`'s live change): its first dispatch restarts the
    /// history, which holds nothing yet, whatever the title asks.
    replaced: AtomicBool,
}

impl Gap {
    /// A dispatch did not reach the runtime.
    fn missed(&self) {
        self.missed.store(true, Relaxed);
    }

    /// Whether the history restarts at `now_us` only for being old (no
    /// dispatch missed since the last recorded).
    fn paused(&self, now_us: u64) -> bool {
        !self.missed.load(Relaxed) && self.last.stale(now_us)
    }

    /// `dispatch` at `now_us` ([`crate::host::now_us`]), told whether to
    /// restart the history: when the title asks, a frame was missed since
    /// the last dispatch recorded, or that one is over a second old. Called
    /// under the context's lock, which orders it with the other dispatches.
    fn record(&self, title_reset: bool, now_us: u64, dispatch: impl FnOnce(bool) -> u32) -> (u32, bool) {
        let replaced = self.replaced.swap(false, Relaxed);
        let reset = title_reset || replaced || self.missed.load(Relaxed) || self.last.stale(now_us);
        let result = dispatch(reset);
        self.missed.store(result != ffx::OK, Relaxed);
        self.last.ran(now_us);
        (result, reset)
    }
}

// SAFETY: the runtime's handle, used under its lock.
unsafe impl Send for Runtime {}
// SAFETY: as above.
unsafe impl Sync for Runtime {}

impl Drop for Runtime {
    fn drop(&mut self) {
        let Some(api) = ffx::api(self.library) else { return };
        let context = self.context.get_mut().unwrap_or_else(|e| e.into_inner());
        // SAFETY: a context the runtime made, used by nothing still to run.
        let result = unsafe { (api.destroy)(context, std::ptr::null()) };
        if result != ffx::OK {
            tracing::warn!(result, upscaler = self.library.name(), "upscaler: a FidelityFX context could not be destroyed");
        }
        DESTROYED.fetch_add(1, Relaxed);
    }
}

/// The FSR side of a context the title made: the runtime's, if it made one.
/// A copy shares the runtime's context (a dispatch takes one, so that a
/// change of upscaler while it runs cannot end the context under it).
#[derive(Clone)]
pub(crate) struct Context {
    runtime: Option<Arc<Runtime>>,
}

/// What a context is made from, as the title described it at its making:
/// its flags and maxima and the version of the headers it was built with.
/// Kept by `crate::dlss`'s context so that another upscaler's context can
/// be made from it while the title runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Made {
    pub flags: u32,
    pub max_render: [u32; 2],
    pub max_upscale: [u32; 2],
    pub version: Option<u32>,
}

/// What the title's `ffxCreateContextDescUpscale` asks.
pub(crate) fn made_of(desc: *const u8) -> Made {
    // SAFETY: the title's description of this type.
    let title = unsafe { desc.cast::<CreateUpscale>().read_unaligned() };
    Made { flags: title.flags, max_render: title.max_render, max_upscale: title.max_upscale, version: title_version(desc) }
}

/// Since the start: contexts made and destroyed, and refused.
static CREATED: AtomicU64 = AtomicU64::new(0);
static DESTROYED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
/// Since the last report: dispatches recorded, failed, and with nothing
/// recorded (no host list, resource or context).
static EVALUATED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);

/// The runtime's messages, the first 50.
unsafe extern "C" fn message(kind: u32, text: *const u16) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if text.is_null() || SAID.fetch_add(1, Relaxed) >= 50 {
        return;
    }
    let mut len = 0;
    // SAFETY: the runtime passes a terminated string, valid for the call.
    while unsafe { text.add(len).read() } != 0 {
        len += 1;
    }
    // SAFETY: `len` characters, read above.
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    let kind = if kind == 0 { "error" } else { "warning" };
    tracing::warn!(kind, "upscaler: the FidelityFX runtime says: {}", text.trim_end());
}

/// The version description in the chain of the title's creation, if it has
/// one.
fn title_version(desc: *const u8) -> Option<u32> {
    // SAFETY: the title's description, its header first.
    let mut next = unsafe { desc.cast::<Header>().read_unaligned() }.next;
    // (The title chains two: its console backend's and the version.)
    for _ in 0..8 {
        if next.is_null() {
            return None;
        }
        // SAFETY: a description of the title's chain.
        let header = unsafe { next.read_unaligned() };
        if header.kind == ffx::CREATE_UPSCALE_VERSION {
            // SAFETY: `ffxCreateContextDescUpscaleVersion`.
            return Some(unsafe { next.cast::<UpscaleVersion>().read_unaligned() }.version);
        }
        next = header.next;
    }
    None
}

/// The title's `ffxCreateContextDescUpscale` ([`made_of`]) made on the PC
/// runtime: its flags and sizes, its version description, the host device's
/// backend in place of its console's, and a message callback of ours (the
/// title gives none). `replaced`: made while the title runs, in place of
/// another upscaler's context; its first dispatch restarts the history.
/// Returns the context and the runtime's result; a refused context has no
/// runtime, and its dispatches record nothing.
pub(crate) fn create(library: ffx::Library, title: &Made, replaced: bool) -> (Context, u32) {
    let _zone = clancy_tracy::zone!("upscaler: FidelityFX context");
    let name = library.name();
    let refused = |why: &str, result: u32| {
        REFUSED.fetch_add(1, Relaxed);
        tracing::error!(
            result,
            "{name}: the title's upscaler context was not made: {why}; its dispatches record nothing and the output \
             keeps what it had"
        );
        (Context { runtime: None }, if result == ffx::OK { ffx::ERROR } else { result })
    };
    if !sizes_fit(title.max_render, title.max_upscale) {
        return refused(
            &format!(
                "its maxima, render {}x{} and output {}x{}, have a side of zero or past {MAX_SIDE}",
                title.max_render[0], title.max_render[1], title.max_upscale[0], title.max_upscale[1]
            ),
            ffx::PARAMETER,
        );
    }
    let Some(api) = ffx::api(library) else { return refused("no FidelityFX runtime", ffx::ERROR) };
    let Some(mut backend) = ffx::backend() else { return refused("no host device", ffx::ERROR) };
    let version = title.version;
    let mut version_desc = UpscaleVersion { header: Header::new(ffx::CREATE_UPSCALE_VERSION), version: version.unwrap_or(0) };
    let asked = std::env::var("CLANCY_FSR_VERSION").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let (asked, requested_model) = match asked {
        Some(raw) => {
            let (ver, model) = crate::fsr4_model::parse_version_arg(&raw);
            ((!ver.is_empty()).then_some(ver), model)
        }
        None => (None, None),
    };
    if library == ffx::Library::Amd && requested_model.is_some() {
        crate::fsr4_model::hook_loaded_driver_module();
    }
    // Not asked: on an RX 5000 card the newest FSR 3; on RX 6000 and RX 7000 cards FSR 4, asked
    // for by name (the runtime offers it there but picks it by itself only on RX 9000). On an
    // 8 GB card the launcher's FSR 3.1 (or CLANCY_FSR_VERSION=3) costs less card memory (#987).
    let by_default = asked.is_none();
    let asked = asked.or_else(|| {
        let default = default_version(
            library == ffx::Library::Amd && clancy_shader::emit::host_is_amd_now(),
            crate::amdgen::host(),
        )?;
        tracing::info!(
            version = default,
            "FSR: the version asked for this card by default (CLANCY_FSR_VERSION sets another)"
        );
        Some(default.to_owned())
    });
    let mut override_desc = asked
        .and_then(|want| {
            ffx::versions(library, ffx::CREATE_UPSCALE)
                .into_iter()
                .find(|(_, name)| name == &want || name.starts_with(&format!("{want}.")))
                .map(|(id, name)| {
                    tracing::info!(requested = %want, selected = %name, id = format_args!("{id:#x}"), "FSR: overriding upscaler version (CLANCY_FSR_VERSION)");
                    ffx::OverrideVersion {
                        header: Header::new(ffx::OVERRIDE_VERSION),
                        version_id: id,
                    }
                })
        });
    if version.is_some() {
        if let Some(ref mut ov) = override_desc {
            version_desc.header.next = &mut ov.header;
        }
        backend.header.next = &mut version_desc.header;
    } else if let Some(ref mut ov) = override_desc {
        backend.header.next = &mut ov.header;
    }
    let mut create = CreateUpscale {
        header: Header { kind: ffx::CREATE_UPSCALE, next: &mut backend.header },
        flags: if library == ffx::Library::Amd && without_auto_exposure() {
            title.flags & !AUTO_EXPOSURE
        } else {
            title.flags
        },
        max_render: title.max_render,
        max_upscale: title.max_upscale,
        message: Some(message as Message),
    };
    let mut context: ffx::Context = std::ptr::null_mut();
    // (What the context takes of the card is in no pool of the account:
    // the system's figures around its making say it.)
    let memory = |when| {
        if let Some(host) = crate::host::host() {
            host.log_video_memory(when);
        }
    };
    memory("right before the upscaler's FidelityFX context is made");
    // SAFETY: the runtime's call with a chain of our descriptions, alive
    // for the call.
    let mut result = unsafe { (api.create)(&mut context, &mut create.header, std::ptr::null()) };
    // A version asked for by default that the runtime will not make on this card: once more
    // with none asked, its own pick, before FSR is refused. A version the user asked for is not
    // second-guessed.
    if by_default && override_desc.is_some() && (result != ffx::OK || context.is_null()) {
        tracing::warn!(?result, "FSR: the runtime refused the version asked for by default; making its own pick");
        if !context.is_null() {
            // A context made in spite of the failure is the runtime's to take back.
            // SAFETY: a context the runtime made, used by nothing.
            let destroyed = unsafe { (api.destroy)(&mut context, std::ptr::null()) };
            if destroyed != ffx::OK {
                tracing::warn!(result = destroyed, "FSR: the refused context could not be destroyed");
            }
            context = std::ptr::null_mut();
        }
        // The chain made again without the override, every pointer in it taken afresh.
        if version.is_some() {
            version_desc.header.next = std::ptr::null_mut();
            backend.header.next = &mut version_desc.header;
        } else {
            backend.header.next = std::ptr::null_mut();
        }
        create.header.next = &mut backend.header;
        // SAFETY: as above, the same chain without the override.
        result = unsafe { (api.create)(&mut context, &mut create.header, std::ptr::null()) };
    }
    memory("right after the upscaler's FidelityFX context is made");
    if result != ffx::OK || context.is_null() {
        return refused("the runtime refused it", result);
    }
    CREATED.fetch_add(1, Relaxed);
    crate::sessionwatch::made(crate::sessionwatch::Made::Upscaler, 0);
    let running = ffx::provider(library, &mut context).map(|v| {
        if library == ffx::Library::Amd
            && v.starts_with("4.")
            && let Some(model) = crate::fsr4_model::active_override()
        {
            format!("{v} ({})", model.label())
        } else {
            v
        }
    });
    tracing::info!(
        flags = format_args!("{:#x}", create.flags),
        title_flags = format_args!("{:#x}", title.flags),
        auto_exposure = create.flags & AUTO_EXPOSURE != 0,
        pre_exposure = if library == ffx::Library::Amd {
            pre_exposure_override()
        } else {
            None
        },
        max_render = format_args!("{}x{}", title.max_render[0], title.max_render[1]),
        max_upscale = format_args!("{}x{}", title.max_upscale[0], title.max_upscale[1]),
        headers = version.map_or("none".to_owned(), |v| format!("{}.{}.{}", v >> 22, (v >> 12) & 0x3FF, v & 0xFFF)),
        runs = running.as_deref().unwrap_or("?"),
        model = requested_model.map(|m| m.label()),
        "{name}: the title's upscaler context made"
    );
    *RUNNING[library as usize].lock().unwrap_or_else(|e| e.into_inner()) = running;
    (Context { runtime: Some(Arc::new(Runtime {
            library,
            context: Mutex::new(context),
            gap: Gap { replaced: AtomicBool::new(replaced), ..Gap::default() },
            max_render: title.max_render,
            max_upscale: title.max_upscale,
        })) }, ffx::OK)
}

/// `ffxQuery` on an FSR context: the jitter phase count, jitter offset and
/// memory queries passed to the runtime on its context, with no chain (each
/// is a header, plain values and out pointers into the title's memory).
/// None: not passed (no runtime context, or another query), for
/// [`crate::dlss::query`] to answer.
pub(crate) fn query(ctx: &Context, desc: *mut u8) -> Option<u32> {
    let runtime = ctx.runtime.as_ref()?;
    let api = ffx::api(runtime.library)?;
    // SAFETY: the title's description, its header first.
    let kind = unsafe { desc.cast::<Header>().read_unaligned() }.kind;
    let size = match kind {
        ffx::QUERY_UPSCALE_JITTER_PHASE_COUNT => 0x20,
        ffx::QUERY_UPSCALE_JITTER_OFFSET => 0x28,
        ffx::QUERY_UPSCALE_GPU_MEMORY => 0x18,
        _ => return None,
    };
    let mut copy = [0u64; 5];
    // SAFETY: the title's description of `size` bytes, into ours of 40.
    unsafe { std::ptr::copy_nonoverlapping(desc.cast_const(), copy.as_mut_ptr().cast::<u8>(), size) };
    copy[1] = 0;
    let mut context = runtime.context.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the runtime's context and a description of the type it names.
    Some(unsafe { (api.query)(&mut *context, copy.as_mut_ptr().cast()) })
}

fn once_failed(what: &str, result: u32) {
    FAILED.fetch_add(1, Relaxed);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::error!(
            what,
            result,
            "upscaler (FidelityFX): a call failed; the title's upscaled picture is not written (said once; counted)"
        );
    }
}

/// What the card's time in a dispatch of `library`'s upscaler goes under
/// (`crate::cardzones`).
pub(crate) fn card_name(library: ffx::Library) -> &'static str {
    match library {
        ffx::Library::Amd => "layer: FSR upscaling",
        ffx::Library::Ditto => "layer: DittoSR upscaling",
    }
}

/// `ffxDispatch` on an FSR context: the title's description recorded by the
/// runtime into the title's host list where the dispatch stands, with the
/// host list and host resources in place of the title's (each described as
/// the host texture is, the runtime's views being made of it), and the
/// layer's sharpening ([`crate::sharpen`]; the title asks none).
pub(crate) fn dispatch(ctx: &Context, ctx_flags: u32, desc: *const u8, title_list: This) -> u32 {
    let _zone = clancy_tracy::zone!("upscaler: FSR dispatch");
    // SAFETY: the title's description of this type.
    let title = unsafe { desc.cast::<DispatchUpscale>().read_unaligned() };
    crate::overlay::perf::note_upscale(title.render, title.upscale);
    let Some(runtime) = ctx.runtime.clone() else {
        SKIPPED.fetch_add(1, Relaxed);
        return ffx::ERROR;
    };
    let Some(api) = ffx::api(runtime.library) else {
        runtime.gap.missed();
        return ffx::ERROR;
    };
    if !sizes_fit(title.render, title.upscale) {
        runtime.gap.missed();
        SKIPPED.fetch_add(1, Relaxed);
        crate::dlss::refuse_sizes(runtime.library.name(), title.render, title.upscale);
        return ffx::PARAMETER;
    }
    if past_maxima(title.render, title.upscale, runtime.max_render, runtime.max_upscale) {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                render = format_args!("{}x{}", title.render[0], title.render[1]),
                upscale = format_args!("{}x{}", title.upscale[0], title.upscale[1]),
                max_render = format_args!("{}x{}", runtime.max_render[0], runtime.max_render[1]),
                max_upscale = format_args!("{}x{}", runtime.max_upscale[0], runtime.max_upscale[1]),
                "upscaler (FidelityFX): a dispatch asks for more than its context was made for; given to the runtime as \
                 it is (said once)"
            );
        }
    }
    let mut code = ffx::ERROR;
    let mut ran = false;
    crate::list::with_state(title_list, |list, state| {
        ran = true;
        // Time the dispatch as its own zone in the `CLANCY_CARD_TIMES` sums.
        crate::cardzones::own(list, "layer: upscaler (FSR)");
        let mut named = title.resources.map(|r| r.resource as This);
        // `CLANCY_FSR_MASKS=0`: the reactive and transparency masks are
        // not given, as if the title named none.
        if !masks_given() {
            named[REACTIVE] = std::ptr::null_mut();
            named[TRANSPARENCY] = std::ptr::null_mut();
        }
        // The host resources first: finding an input may record the copy
        // that fills a view placed over another texture in another format
        // (`crate::texture::alias`), which has to stand before the
        // transitions below, not after them.
        let host: Vec<_> = (0..7)
            .map(|i| match i {
                OUTPUT => crate::dlss::output_resource(list, named[i]),
                _ => crate::dlss::input_resource(list, named[i]),
            })
            .collect();
        // Each resource stated as the title states it, where that holds
        // the runtime's use; else moved for the dispatch (module comment).
        // An alias's texture is not: it is one the title does not track,
        // left by its copy in the common layout, which the runtime's read
        // takes, and the title's stated layout does not describe it.
        let needs = |i: usize| if i == OUTPUT { ffx::STATE_UNORDERED_ACCESS } else { ffx::STATE_COMPUTE_READ };
        let moved: Vec<(usize, u32, u32)> = (0..7)
            .filter(|&i| host[i].is_some() && crate::resource::host_side(named[i]).is_some())
            .filter(|&i| crate::resource::alias_of(named[i]).is_none())
            .filter(|&i| title.resources[i].state & needs(i) == 0)
            .map(|i| (i, ffx::legacy_state(title.resources[i].state), ffx::legacy_state(needs(i))))
            .collect();
        for &(i, from, to) in &moved {
            crate::barriers::title_transition(list, named[i] as usize, u32::MAX, from, to);
        }
        let missing: Vec<usize> = REQUIRED.into_iter().chain([OUTPUT]).filter(|&i| host[i].is_none()).collect();
        let mut result = None;
        if missing.is_empty() {
            let mut d = title;
            d.header.next = std::ptr::null_mut();
            d.command_list = list.list.as_raw();
            for (i, resource) in d.resources.iter_mut().enumerate() {
                let stated = if moved.iter().any(|m| m.0 == i) {
                    needs(i)
                } else if i != OUTPUT && crate::resource::alias_of(named[i]).is_some() {
                    // Left by its copy in the common layout (above).
                    STATE_COMMON
                } else {
                    title.resources[i].state
                };
                *resource = match host[i] {
                    Some(h) => ffx::resource(h, stated),
                    None => ffx::Resource::NONE,
                };
            }
            crate::cardzones::own(list, card_name(runtime.library));
            let sharpness = crate::sharpen::strength();
            d.sharpen = u8::from(sharpness > 0.0);
            d.sharpness = sharpness;
            // As DLSS takes it: the runtime divides the colour by it.
            d.pre_exposure = crate::dlss::sanitize_pre_exposure(title.pre_exposure);
            if runtime.library == ffx::Library::Amd
                && let Some(pre_exposure) = pre_exposure_override() {
                    d.pre_exposure = pre_exposure;
                }
            let mut context = runtime.context.lock().unwrap_or_else(|e| e.into_inner());
            let now_us = crate::host::now_us();
            let paused = runtime.gap.paused(now_us);
            let replaced = runtime.gap.replaced.load(Relaxed);
            result = Some(runtime.gap.record(title.reset != 0, now_us, |reset| {
                if reset && title.reset == 0 {
                    // Said for the first few: a release build counts resets nowhere else.
                    static SAID: AtomicU64 = AtomicU64::new(0);
                    if SAID.fetch_add(1, Relaxed) < 3 {
                        if replaced {
                            tracing::info!(
                                "upscaler (FidelityFX): history started, the upscaler was changed while the title runs \
                                 (said 3 times at most)"
                            );
                        } else if paused {
                            tracing::info!(
                                "upscaler (FidelityFX): history restarted after more than a second unused (said 3 times \
                                 at most)"
                            );
                        } else {
                            tracing::info!(
                                "upscaler (FidelityFX): history restarted, the runtime did not get the dispatch before \
                                 this one (said 3 times at most)"
                            );
                        }
                    }
                }
                d.reset = u8::from(reset);
                // SAFETY: the runtime's context, an open host list and live
                // host resources.
                unsafe { (api.dispatch)(&mut *context, &d.header) }
            }));
        } else {
            runtime.gap.missed();
            SKIPPED.fetch_add(1, Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    missing = ?missing,
                    "upscaler (FidelityFX): a dispatch recorded nothing; a resource the title named (by its place: colour 0, depth 1, \
                     motion vectors 2, output 6) has no host copy, and the output keeps what it had (said once; counted)"
                );
            }
        }
        for &(i, from, to) in &moved {
            crate::barriers::title_transition(list, named[i] as usize, u32::MAX, to, from);
        }
        let Some((result, reset)) = result else { return };
        // The runtime left the list in a state of its own.
        state.after_foreign(list);
        // The list's run needs the context: destroyed only after it.
        list.hold(Box::new(runtime.clone()));
        if result != ffx::OK {
            once_failed("dispatching", result);
            crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
            return;
        }
        EVALUATED.fetch_add(1, Relaxed);
        code = ffx::OK;
        // The frame's depth, motion vectors and camera, for the frame
        // generated at its present.
        crate::dlssfg::dispatched(
            list,
            title_list,
            &crate::dlssfg::Dispatched {
                depth: named[1],
                vectors: named[2],
                render: title.render,
                upscale: title.upscale,
                vectors_scale: title.vectors_scale,
                jitter: title.jitter,
                reset,
                planes: title.planes,
                fov: title.fov,
                depth_inverted: ctx_flags & DEPTH_INVERTED != 0,
                vectors_jittered: ctx_flags & MV_JITTERED != 0,
                vectors_at_output: ctx_flags & DISPLAY_RESOLUTION_MV != 0,
            },
        );
        crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
    });
    if !ran {
        runtime.gap.missed();
        SKIPPED.fetch_add(1, Relaxed);
    }
    code
}

/// The FSR part of the upscaler's report line (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) -> String {
    let per = |v: &AtomicU64| v.swap(0, Relaxed) as f64 / frames;
    format!(
        "FidelityFX (FSR, DittoSR) {:.2} dispatched, {:.2} failed, {:.2} with nothing recorded (no host list, resource or context); since \
         the start {} contexts made, {} destroyed, {} refused",
        per(&EVALUATED),
        per(&FAILED),
        per(&SKIPPED),
        CREATED.load(Relaxed),
        DESTROYED.load(Relaxed),
        REFUSED.load(Relaxed),
    )
}


#[cfg(test)]
mod tests {
    use super::{Gap, default_version, past_maxima, sizes_fit, parse_pre_exposure, parse_without_auto_exposure};
    use crate::amdgen::AmdGen;
    use crate::ffx;

    #[test]
    fn a_missed_or_refused_dispatch_restarts_the_next_ones_history() {
        let gap = Gap::default();
        let reset = |gap: &Gap, title: bool, result: u32| gap.record(title, 0, |_| result).1;
        // The title's own reset passes through.
        assert!(!reset(&gap, false, ffx::OK));
        assert!(reset(&gap, true, ffx::OK));
        assert!(!reset(&gap, false, ffx::OK));
        // A dispatch that recorded nothing: the next recorded one restarts.
        gap.missed();
        assert!(reset(&gap, false, ffx::OK));
        assert!(!reset(&gap, false, ffx::OK));
        // Refused by the runtime: so does the next, until one is recorded.
        assert!(!reset(&gap, false, ffx::ERROR));
        assert!(reset(&gap, false, ffx::ERROR));
        assert!(reset(&gap, false, ffx::OK));
        assert!(!reset(&gap, false, ffx::OK));
        // The dispatch is told the reset it is recorded with.
        gap.missed();
        let mut told = None;
        gap.record(false, 0, |r| {
            told = Some(r);
            ffx::OK
        });
        assert_eq!(told, Some(true));
    }

    #[test]
    fn a_context_made_in_place_of_another_upscalers_restarts_at_its_first_dispatch() {
        let gap = Gap { replaced: std::sync::atomic::AtomicBool::new(true), ..Gap::default() };
        let reset = |gap: &Gap| gap.record(false, 0, |_| ffx::OK).1;
        // Its history holds nothing yet, whatever the title asks.
        assert!(reset(&gap));
        // From then on only as any other context.
        assert!(!reset(&gap));
        assert!(!reset(&gap));
        // A context the title made itself: the title's word alone.
        assert!(!reset(&Gap::default()));
    }

    #[test]
    fn a_dispatch_over_a_second_after_the_last_recorded_restarts_the_history() {
        let gap = Gap::default();
        let reset = |gap: &Gap, title: bool, now_us: u64| gap.record(title, now_us, |_| ffx::OK).1;
        // The first dispatch: nothing recorded before, no pause.
        assert!(!gap.paused(9_000_000));
        assert!(!reset(&gap, false, 9_000_000));
        assert!(!reset(&gap, false, 9_016_000));
        // Exactly a second later: kept.
        assert!(!reset(&gap, false, 10_016_000));
        // A pause: restarted once.
        assert!(gap.paused(11_016_001));
        assert!(reset(&gap, false, 11_016_001));
        assert!(!gap.paused(11_032_001));
        assert!(!reset(&gap, false, 11_032_001));
        // A missed dispatch during a pause is said as the miss.
        gap.missed();
        assert!(!gap.paused(20_000_000));
        assert!(reset(&gap, false, 20_000_000));
        // Recorded by another thread after this one read the clock: no pause.
        assert!(!reset(&gap, false, 19_000_000));
    }

    #[test]
    fn a_size_of_zero_or_past_d3d12s_limit_is_refused() {
        assert!(sizes_fit([1920, 1080], [3840, 2160]));
        assert!(sizes_fit([1, 1], [1, 1]));
        assert!(sizes_fit([16384, 16384], [16384, 16384]));
        assert!(!sizes_fit([0, 720], [2560, 1440]));
        assert!(!sizes_fit([1280, 0], [2560, 1440]));
        assert!(!sizes_fit([1280, 720], [0, 1440]));
        assert!(!sizes_fit([1280, 720], [2560, 0]));
        assert!(!sizes_fit([16385, 720], [2560, 1440]));
        assert!(!sizes_fit([1280, 720], [2560, 16385]));
        // Past the context's own maxima: said, not refused.
        let (max_render, max_upscale) = ([1920, 1080], [3840, 2160]);
        assert!(!past_maxima([1920, 1080], [3840, 2160], max_render, max_upscale));
        assert!(past_maxima([1921, 1080], [3840, 2160], max_render, max_upscale));
        assert!(past_maxima([1920, 1080], [3840, 2161], max_render, max_upscale));
        // DLSS refuses only a side of zero (its feature is made again larger).
        assert!(crate::dlss::sizes_usable([16385, 8640], [16385, 8640]));
        assert!(!crate::dlss::sizes_usable([0, 0], [3840, 2160]));
        assert!(!crate::dlss::sizes_usable([1280, 720], [3840, 0]));
    }

    #[test]
    fn an_unsound_pre_exposure_is_one() {
        use crate::dlss::sanitize_pre_exposure;
        assert_eq!(sanitize_pre_exposure(0.25), 0.25);
        assert_eq!(sanitize_pre_exposure(3.0), 3.0);
        assert_eq!(sanitize_pre_exposure(0.0), 1.0);
        assert_eq!(sanitize_pre_exposure(-0.5), 1.0);
        assert_eq!(sanitize_pre_exposure(f32::NAN), 1.0);
        assert_eq!(sanitize_pre_exposure(f32::INFINITY), 1.0);
        assert_eq!(sanitize_pre_exposure(f32::NEG_INFINITY), 1.0);
    }

    #[test]
    fn fsr_3_on_rdna_1_and_fsr_4_asked_for_on_rdna_2_and_3() {
        assert_eq!(default_version(true, Some(AmdGen::Rdna2)), Some("4"));
        assert_eq!(default_version(true, Some(AmdGen::Rdna1)), Some("3"));
        assert_eq!(default_version(true, Some(AmdGen::Rdna3)), Some("4"));
        assert_eq!(default_version(true, Some(AmdGen::Rdna4)), None);
        assert_eq!(default_version(true, None), None);
        // Not AMD's runtime on an AMD host (NVIDIA, Intel, DittoSR): untouched.
        assert_eq!(default_version(false, Some(AmdGen::Rdna2)), None);
    }

    #[test]
    fn auto_exposure_override_only_disables_explicitly() {
        assert!(!parse_without_auto_exposure(None));
        assert!(!parse_without_auto_exposure(Some("1")));
        assert!(!parse_without_auto_exposure(Some("on")));
        assert!(!parse_without_auto_exposure(Some(" true ")));
        assert!(parse_without_auto_exposure(Some("0")));
        assert!(parse_without_auto_exposure(Some(" off ")));
        assert!(parse_without_auto_exposure(Some("FALSE")));
        assert!(parse_without_auto_exposure(Some("no")));
    }

    #[test]
    fn pre_exposure_override_accepts_only_positive_finite_floats() {
        assert_eq!(parse_pre_exposure(None), None);
        assert_eq!(parse_pre_exposure(Some("0.25")), Some(0.25));
        assert_eq!(parse_pre_exposure(Some(" 1.0 ")), Some(1.0));
        assert_eq!(parse_pre_exposure(Some("0")), None);
        assert_eq!(parse_pre_exposure(Some("-0.25")), None);
        assert_eq!(parse_pre_exposure(Some("NaN")), None);
        assert_eq!(parse_pre_exposure(Some("inf")), None);
        assert_eq!(parse_pre_exposure(Some("invalid")), None);
    }
}
