//! AMD FSR Ray Regeneration on the picture FSR upscales, before it does
//! (`CLANCY_FSR_RAY_REGEN=1`, or the `F1` row `fsr_ray_regen`; off by default, experimental).
//!
//! Ray Regeneration is AMD's machine-learning denoiser for ray-traced light (`ffx_denoiser.h`
//! of FidelityFX SDK 2.4.0, version 1.2.1), in `amd_fidelityfx_denoiser_dx12.dll` beside FSR's
//! loader. AMD's library runs it on RX 9000 cards (RDNA 4) only: on another card its context is
//! refused, and the row is dimmed with that reason on AMD cards and hidden on others.
//!
//! It uses the unpacked G-buffer guides and camera captured by [`super::rr`] (linear diffuse and
//! specular albedo, world normals + roughness, view and projection matrices), converts them into
//! the denoiser's expected layout via `rayregen_prep.dxil`, runs AMD's denoiser on the
//! demodulated light, and remodulates with the floored albedo via `rayregen_remod.dxil` before
//! handing the denoised picture to FSR. From Clancy's `clancy-gpu/src/rayregen.rs` (GPL-3.0-or-later).
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::clock;
use super::fsr::{self, BACKEND, Backend, Header, Library, NONE, Named, alone};
use super::passes::{Is, Pass, plain, texture, turn};
use super::rr::{self, View};
use super::textures::Tex;

/// AMD's library, beside FSR's loader.
pub const LIBRARY: &str = "amd_fidelityfx_denoiser_dx12.dll";

/// `FFX_DENOISER_VERSION` (1.2.1).
const VERSION: u32 = (1 << 22) | (2 << 12) | 1;
/// `FFX_DENOISER_SIGNAL_DIRECT_DIFFUSE`.
const SIGNAL_DIRECT_DIFFUSE: u32 = 1 << 1;
/// `FFX_DENOISER_DISPATCH_RESET`, `FFX_DENOISER_DISPATCH_NON_ENCODED_ALBEDO`.
const DISPATCH_RESET: u32 = 1 << 0;
const DISPATCH_NON_ENCODED_ALBEDO: u32 = 1 << 1;
/// `FFX_API_RESOURCE_STATE_COMMON`: every texture handed to the denoiser is in COMMON.
const STATE_COMMON: u32 = 1 << 0;

const CREATE_DENOISER: u64 = 0x0005_0001;
const DISPATCH_DENOISER: u64 = 0x0005_0041;
const DISPATCH_DENOISER_DIRECT_DIFFUSE: u64 = 0x0005_0044;
const QUERY_DENOISER_DEFAULT_KEYVALUE: u64 = 0x0005_0081;
const QUERY_DENOISER_GPU_MEMORY: u64 = 0x0005_0082;
const CONFIGURE_DENOISER_KEYVALUE: u64 = 0x0005_0021;

/// `ffxCreateContextDescDenoiser`.
#[repr(C)]
struct CreateDenoiser {
    header: Header,
    version: u32,
    max_render: [u32; 2],
    signal_flags: u32,
    checkerboard_flags: u32,
    flags: u32,
}

/// `ffxDispatchDescDenoiser`. Matrices row-major with row vectors (`v' = vM`).
#[repr(C)]
struct DispatchDenoiser {
    header: Header,
    command_list: *mut c_void,
    linear_depth: Named,
    motion_vectors: Named,
    normals: Named,
    specular_albedo: Named,
    diffuse_albedo: Named,
    motion_vector_scale: [f32; 3],
    jitter: [f32; 2],
    camera_delta: [f32; 3],
    view: [[f32; 4]; 4],
    projection: [[f32; 4]; 4],
    depth_bounds: [f32; 2],
    render: [u32; 2],
    frame_index: u32,
    flags: u32,
}

/// `FfxApiDenoiserSignal`.
#[repr(C)]
struct Signal {
    input: Named,
    output: Named,
    checkerboard_origin: u32,
}

/// `ffxDispatchDescDenoiserDirectDiffuse`.
#[repr(C)]
struct DispatchSignal {
    header: Header,
    signal: Signal,
}

/// `ffxQueryDescDenoiserGetDefaultKeyValue`.
#[repr(C)]
struct DefaultKeyValue {
    header: Header,
    key: u64,
    count: u64,
    data: *mut c_void,
}

/// `ffxConfigureDescDenoiserKeyValue`.
#[repr(C)]
struct ConfigureKeyValue {
    header: Header,
    key: u64,
    count: u64,
    data: *const c_void,
}

/// `ffxQueryDescDenoiserGetGPUMemoryUsage`.
#[repr(C)]
struct GpuMemory {
    header: Header,
    device: *mut c_void,
    max_render: [u32; 2],
    signal_flags: u32,
    checkerboard_flags: u32,
    flags: u32,
    usage: *mut [u64; 2],
}

const _: () = {
    assert!(std::mem::size_of::<CreateDenoiser>() == 40);
    assert!(std::mem::offset_of!(DispatchDenoiser, command_list) == 16);
    assert!(std::mem::offset_of!(DispatchDenoiser, linear_depth) == 24);
    assert!(std::mem::offset_of!(DispatchDenoiser, diffuse_albedo) == 216);
    assert!(std::mem::offset_of!(DispatchDenoiser, motion_vector_scale) == 264);
    assert!(std::mem::offset_of!(DispatchDenoiser, jitter) == 276);
    assert!(std::mem::offset_of!(DispatchDenoiser, camera_delta) == 284);
    assert!(std::mem::offset_of!(DispatchDenoiser, view) == 296);
    assert!(std::mem::offset_of!(DispatchDenoiser, projection) == 360);
    assert!(std::mem::offset_of!(DispatchDenoiser, depth_bounds) == 424);
    assert!(std::mem::offset_of!(DispatchDenoiser, render) == 432);
    assert!(std::mem::offset_of!(DispatchDenoiser, frame_index) == 440);
    assert!(std::mem::size_of::<DispatchDenoiser>() == 448);
    assert!(std::mem::offset_of!(Signal, checkerboard_origin) == 96);
    assert!(std::mem::size_of::<DispatchSignal>() == 120);
    assert!(std::mem::size_of::<DefaultKeyValue>() == 40);
    assert!(std::mem::size_of::<ConfigureKeyValue>() == 40);
    assert!(std::mem::offset_of!(GpuMemory, usage) == 48);
};

// --- Asked for, and why it does nothing -------------------------------------

const WANT_UNSET: u8 = 0;
const WANT_OFF: u8 = 1;
const WANT_ON: u8 = 2;

static WANTED: AtomicU8 = AtomicU8::new(WANT_UNSET);

fn env_requested() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let on = std::env::var("CLANCY_FSR_RAY_REGEN").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"));
        if on {
            tracing::info!("CLANCY_FSR_RAY_REGEN=1: AMD FSR Ray Regeneration asked for (experimental; RX 9000 under FSR)");
        }
        on
    })
}

fn wants(wanted: u8, env: impl FnOnce() -> bool) -> bool {
    match wanted {
        WANT_ON => true,
        WANT_OFF => false,
        _ => env(),
    }
}

/// Whether the player asked for it (the row, else the variable).
pub(crate) fn requested() -> bool {
    wants(WANTED.load(Relaxed), env_requested)
}

/// The settings' row, live: off lets go of the context and the textures once in-flight lists finish.
pub(crate) fn set(on: bool) {
    WANTED.store(if on { WANT_ON } else { WANT_OFF }, Relaxed);
    if !on {
        TRACKED.store(false, Relaxed);
        release();
    }
}

/// Lets go of the denoiser context and textures (kept until the card is through with them: `hooks::may_need`).
pub(crate) fn release() {
    let mut session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if session.denoiser.is_some() || session.textures.is_some() {
        tracing::info!("FSR Ray Regeneration: context and textures let go");
    }
    if let Some(old) = session.denoiser.take() {
        session.left_denoiser.push((Instant::now(), old));
    }
    if let Some(old) = session.textures.take() {
        session.left_textures.push((Instant::now(), old));
    }
    session.history = false;
    session.camera = None;
    session.jitter = None;
}

/// Whether the row is shown at all: on an AMD card only.
pub(crate) fn offered() -> bool {
    super::card::radeon().is_some()
}

/// Why it does nothing as things stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unused {
    Card,
    Upscaler,
    Library,
    Refused,
}

impl Unused {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Unused::Card => "status.fsr_ray_regen_card",
            Unused::Upscaler => "status.fsr_ray_regen_upscaler",
            Unused::Library => "status.fsr_ray_regen_library",
            Unused::Refused => "status.fsr_ray_regen_refused",
        }
    }
}

pub(crate) fn unused_why(rdna4: bool, fsr: bool, library: bool, refused: bool) -> Option<Unused> {
    if !rdna4 {
        Some(Unused::Card)
    } else if !fsr {
        Some(Unused::Upscaler)
    } else if !library {
        Some(Unused::Library)
    } else if refused {
        Some(Unused::Refused)
    } else {
        None
    }
}

fn library_present() -> bool {
    fsr::folder().is_some_and(|dir| dir.join(LIBRARY).is_file())
}

/// Why the row does nothing on this PC as things stand; `None` when active/ready.
pub(crate) fn unused() -> Option<Unused> {
    let rdna4 = super::card::rdna4();
    let fsr = super::upscaler::is_fsr();
    unused_why(rdna4, fsr, rdna4 && library_present(), REFUSED.get().is_some())
}

/// What [`settle`] found last.
static TRACKED: AtomicBool = AtomicBool::new(false);

/// Before each picture is upscaled: whether it has a part in it, which is said for every draw until the next. (To find out takes a look at the disk and
/// a lock: some microseconds, which thousands of draws on many threads must not pay.)
pub(super) fn settle(fsr: bool) -> bool {
    let on = fsr && requested() && offered() && unused().is_none();
    TRACKED.store(on, Relaxed);
    on
}

/// Whether the G-buffer passes are followed for it: asked at every draw.
#[inline]
pub(super) fn tracking() -> bool {
    TRACKED.load(Relaxed)
}

/// For the settings menu: why the row does nothing, or that it is waiting for an input.
pub(crate) fn status() -> String {
    match unused() {
        Some(why) => clancy_native_core::i18n::text(why.key()).to_owned(),
        None if requested() && SKIPPED_LAST.load(Relaxed) => clancy_native_core::i18n::text("status.fsr_ray_regen_waiting").to_owned(),
        None => String::new(),
    }
}

static REFUSED: OnceLock<String> = OnceLock::new();
static DENOISED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static SKIPPED_LAST: AtomicBool = AtomicBool::new(false);

fn skip(why: &'static str) {
    SKIPPED.fetch_add(1, Relaxed);
    SKIPPED_LAST.store(true, Relaxed);
    static SAID: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.contains(&why) {
        said.push(why);
        tracing::info!(why, "FSR Ray Regeneration: a frame given to FSR as the title made it (said once per reason)");
    }
}

// --- Pure math --------------------------------------------------------------

pub(crate) const ALBEDO_LEAST: f32 = 0.01;
const KEY_MAX_RADIANCE: u64 = 3;
const KEY_RADIANCE_CLIP_STD_K: u64 = 4;
pub(crate) const HALF_MOST: f32 = 65504.0;
const FAILURES_MOST: u32 = 30;

pub(crate) fn camera_position(view: &[[f32; 4]; 4]) -> [f32; 3] {
    let t = view[3];
    std::array::from_fn(|j| -(t[0] * view[j][0] + t[1] * view[j][1] + t[2] * view[j][2]))
}

pub(crate) fn depth_coefficients(projection: &[[f32; 4]; 4]) -> [f32; 4] {
    [projection[3][2], projection[3][3], projection[2][3], projection[2][2]]
}

pub(crate) fn depth_bounds(planes: [f32; 2]) -> [f32; 2] {
    let far = planes[0].abs().max(planes[1].abs());
    if far.is_finite() && far > 0.0 && far < 1.0e7 { [0.0, far * 0.999] } else { [0.0, 1.0e6] }
}

pub(crate) fn vectors_to_uv(vectors_scale: [f32; 2], extent: [u32; 2]) -> [f32; 2] {
    std::array::from_fn(|i| {
        let scale = if vectors_scale[i] == 0.0 || !vectors_scale[i].is_finite() { 1.0 } else { vectors_scale[i] };
        scale / extent[i].max(1) as f32
    })
}

pub(crate) fn jitter_uv(jittered: bool, last: Option<[f32; 2]>, now: [f32; 2], render: [u32; 2]) -> [f32; 2] {
    match (jittered, last) {
        (true, Some(last)) => std::array::from_fn(|i| (last[i] - now[i]) / render[i].max(1) as f32),
        _ => [0.0; 2],
    }
}

pub(crate) fn radiance_ceiling(default: Option<f32>) -> Option<f32> {
    match default {
        Some(d) if d.is_finite() && d < HALF_MOST => Some(HALF_MOST),
        _ => None,
    }
}

// --- Prepass & remodulation -------------------------------------------------

const PREP_DXIL: &[u8] = include_bytes!("../../shaders/rayregen_prep.dxil");
const REMOD_DXIL: &[u8] = include_bytes!("../../shaders/rayregen_remod.dxil");

struct Passes {
    prep: Pass,
    remod: Pass,
}

fn passes(device: &ID3D12Device) -> Option<&'static Mutex<Passes>> {
    static PASSES: OnceLock<Option<Mutex<Passes>>> = OnceLock::new();
    PASSES
        .get_or_init(|| {
            match (Pass::new(device, PREP_DXIL, 16, 7, 5), Pass::new(device, REMOD_DXIL, 4, 2, 1)) {
                (Ok(prep), Ok(remod)) => Some(Mutex::new(Passes { prep, remod })),
                (Err(e), _) | (_, Err(e)) => {
                    tracing::warn!(error = %e, "FSR Ray Regeneration: its passes could not be made; off for the run");
                    None
                }
            }
        })
        .as_ref()
}

// --- Denoiser context & textures --------------------------------------------

struct Denoiser {
    api: &'static Library,
    context: Mutex<*mut c_void>,
    max: [u32; 2],
}

// SAFETY: the context is used under its lock only.
unsafe impl Send for Denoiser {}
// SAFETY: as above.
unsafe impl Sync for Denoiser {}

impl Drop for Denoiser {
    fn drop(&mut self) {
        let ctx = self.context.get_mut().unwrap_or_else(|e| e.into_inner());
        if !ctx.is_null() {
            // SAFETY: a context the library made; no list that uses it is still running.
            unsafe { (self.api.destroy)(ctx, std::ptr::null()) };
        }
    }
}

impl Denoiser {
    fn make(api: &'static Library, device: &ID3D12Device, max: [u32; 2]) -> Result<Denoiser, String> {
        let mut backend = Backend { header: alone(BACKEND), device: device.as_raw() };
        let mut desc = CreateDenoiser {
            header: Header { kind: CREATE_DENOISER, next: &mut backend.header },
            version: VERSION,
            max_render: max,
            signal_flags: SIGNAL_DIRECT_DIFFUSE,
            checkerboard_flags: 0,
            flags: 0,
        };
        let mut context = std::ptr::null_mut();
        // SAFETY: the library's create with a chain of live descriptions.
        let code = unsafe { (api.create)(&mut context, &mut desc.header, std::ptr::null()) };
        if code != 0 || context.is_null() {
            return Err(format!("AMD's library refused the context (code {code})"));
        }
        let made = Denoiser { api, context: Mutex::new(context), max };
        made.settle(device);
        Ok(made)
    }

    fn default_of(&self, ctx: &mut *mut c_void, key: u64) -> Option<f32> {
        let mut value = 0f32;
        let mut q = DefaultKeyValue {
            header: alone(QUERY_DENOISER_DEFAULT_KEYVALUE),
            key,
            count: 1,
            data: (&raw mut value).cast(),
        };
        // SAFETY: the library's query on its context, writing one float.
        (unsafe { (self.api.query)(ctx, &mut q.header) } == 0).then_some(value)
    }

    fn settle(&self, device: &ID3D12Device) {
        let mut ctx = self.context.lock().unwrap_or_else(|e| e.into_inner());
        let mut usage = [0u64; 2];
        let mut q = GpuMemory {
            header: alone(QUERY_DENOISER_GPU_MEMORY),
            device: device.as_raw(),
            max_render: self.max,
            signal_flags: SIGNAL_DIRECT_DIFFUSE,
            checkerboard_flags: 0,
            flags: 0,
            usage: &mut usage,
        };
        // SAFETY: the library's query on its context, writing two numbers.
        let memory = (unsafe { (self.api.query)(&mut *ctx, &mut q.header) } == 0).then_some(usage);
        let max_radiance = self.default_of(&mut ctx, KEY_MAX_RADIANCE);
        let clip_k = self.default_of(&mut ctx, KEY_RADIANCE_CLIP_STD_K);
        let lifted = radiance_ceiling(max_radiance).filter(|&ceiling| {
            let c = ConfigureKeyValue {
                header: alone(CONFIGURE_DENOISER_KEYVALUE),
                key: KEY_MAX_RADIANCE,
                count: 1,
                data: (&raw const ceiling).cast(),
            };
            // SAFETY: the library's configure on its context, reading one float.
            unsafe { (self.api.configure)(&mut *ctx, &c.header) == 0 }
        });
        let versions = fsr::versions_of(device, CREATE_DENOISER);
        tracing::info!(
            size = format_args!("{}x{}", self.max[0], self.max[1]),
            versions = %versions.join(", "),
            context_mb = memory.map(|u| (u[0] >> 20) as i64).unwrap_or(-1),
            aliasable_mb = memory.map(|u| (u[1] >> 20) as i64).unwrap_or(-1),
            max_radiance = ?max_radiance,
            radiance_clip_std_k = ?clip_k,
            max_radiance_given = ?lifted,
            "FSR Ray Regeneration: context made (direct diffuse signal on the light without the albedo, before FSR upscales)"
        );
    }
}

#[derive(Clone)]
struct Textures {
    size: [u32; 2],
    depth: [ID3D12Resource; 2],
    motion: ID3D12Resource,
    normals: ID3D12Resource,
    albedo: ID3D12Resource,
    light: ID3D12Resource,
    output: ID3D12Resource,
    color: ID3D12Resource,
}

impl Textures {
    fn make(device: &ID3D12Device, size: [u32; 2]) -> Result<Textures, String> {
        let half = || texture(device, size, DXGI_FORMAT_R16G16B16A16_FLOAT);
        Ok(Textures {
            size,
            depth: [texture(device, size, DXGI_FORMAT_R32_FLOAT)?, texture(device, size, DXGI_FORMAT_R32_FLOAT)?],
            motion: half()?,
            normals: half()?,
            albedo: half()?,
            light: half()?,
            output: half()?,
            color: half()?,
        })
    }
}

struct Session {
    denoiser: Option<Arc<Denoiser>>,
    textures: Option<Textures>,
    left_denoiser: Vec<(Instant, Arc<Denoiser>)>,
    left_textures: Vec<(Instant, Textures)>,
    turn: usize,
    history: bool,
    frame_index: u32,
    camera: Option<[f32; 3]>,
    jitter: Option<[f32; 2]>,
    failures: u32,
}

static SESSION: Mutex<Session> = Mutex::new(Session {
    denoiser: None,
    textures: None,
    left_denoiser: Vec::new(),
    left_textures: Vec::new(),
    turn: 0,
    history: false,
    frame_index: 0,
    camera: None,
    jitter: None,
    failures: 0,
});

/// One FSR dispatch's inputs, all in [`Is::Home`] (`COMMON`) layout.
pub(super) struct Inputs<'a> {
    pub color: (&'a ID3D12Resource, DXGI_FORMAT),
    pub depth: &'a Arc<Tex>,
    pub vectors: (&'a ID3D12Resource, DXGI_FORMAT),
    pub surfaces: &'a [Arc<Tex>; 3],
    pub view: View,
    pub render: [u32; 2],
    pub upscale: [u32; 2],
    pub vectors_scale: [f32; 2],
    pub vectors_at_output: bool,
    pub vectors_jittered: bool,
    pub jitter: [f32; 2],
    pub planes: [f32; 2],
    pub reset: bool,
}

/// Runs G-buffer unpack, prepass, AMD's denoiser, and remodulation on `list` before FSR upscales.
/// Returns the denoised colour texture in [`Is::Home`] (`COMMON`), or `None` if skipped this frame.
pub(super) fn run(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, i: &Inputs<'_>) -> Option<ID3D12Resource> {
    if !requested() {
        return None;
    }
    if unused().is_some() {
        let busy = {
            let s = SESSION.lock().unwrap_or_else(|e| e.into_inner());
            s.denoiser.is_some() || s.textures.is_some()
        };
        if busy {
            release();
        }
        return None;
    }
    let Some(api) = fsr::loader() else {
        skip("AMD's runtime not loaded");
        return None;
    };
    let passes_lock = passes(device)?;

    let mut session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    session.left_denoiser.retain(|(since, _)| super::hooks::may_need(*since));
    session.left_textures.retain(|(since, _)| super::hooks::may_need(*since));

    let fits = session.denoiser.as_ref().is_some_and(|d| d.max[0] >= i.render[0] && d.max[1] >= i.render[1]);
    if !fits {
        if let Some(old) = session.denoiser.take() {
            session.left_denoiser.push((Instant::now(), old));
        }
        match Denoiser::make(api, device, i.render) {
            Ok(d) => {
                session.denoiser = Some(Arc::new(d));
                session.history = false;
            }
            Err(why) => {
                tracing::warn!(why, "FSR Ray Regeneration: off for the run; the picture goes to FSR as the title made it");
                let _ = REFUSED.set(why);
                return None;
            }
        }
    }
    if session.textures.as_ref().is_none_or(|t| t.size != i.render) {
        if let Some(old) = session.textures.take() {
            session.left_textures.push((Instant::now(), old));
        }
        match Textures::make(device, i.render) {
            Ok(t) => {
                session.textures = Some(t);
                session.history = false;
            }
            Err(why) => {
                tracing::warn!(why, "FSR Ray Regeneration: its textures could not be made");
                skip("its textures could not be made");
                return None;
            }
        }
    }
    let (Some(denoiser), Some(textures)) = (session.denoiser.clone(), session.textures.clone()) else {
        return None;
    };

    // Unpack G-buffer into [diffuse, specular, normals+roughness] in COMMON layout.
    let [diffuse, specular, normals] = match rr::unpack_surfaces(device, list, i.surfaces, i.depth, &i.view, i.render) {
        Ok(g) => g,
        Err(why) => {
            tracing::warn!(why, "FSR Ray Regeneration: G-buffer unpack failed");
            skip("the G-buffer unpack did not run");
            return None;
        }
    };
    let Some(depth_fmt) = i.depth.view_format(0, false, 0).map(|f| plain(DXGI_FORMAT(f as i32))) else {
        skip("depth cannot be read");
        return None;
    };

    let reset = i.reset || !session.history;
    let turn_idx = session.turn;
    let (now_depth, last_depth) = (&textures.depth[turn_idx], &textures.depth[1 - turn_idx]);
    let extent = if i.vectors_at_output { i.upscale } else { i.render };
    let mv_to_uv = vectors_to_uv(i.vectors_scale, extent);
    let depth_coef = depth_coefficients(&i.view.projection);
    let jit_uv = jitter_uv(i.vectors_jittered, session.jitter.filter(|_| !reset), i.jitter, i.render);
    let prep_words: [u32; 16] = [
        i.render[0],
        i.render[1],
        extent[0].max(1),
        extent[1].max(1),
        mv_to_uv[0].to_bits(),
        mv_to_uv[1].to_bits(),
        u32::from(!reset),
        ALBEDO_LEAST.to_bits(),
        depth_coef[0].to_bits(),
        depth_coef[1].to_bits(),
        depth_coef[2].to_bits(),
        depth_coef[3].to_bits(),
        jit_uv[0].to_bits(),
        jit_uv[1].to_bits(),
        0,
        0,
    ];

    clock::part("FSR Ray Regeneration");
    let written = [
        (now_depth, DXGI_FORMAT_R32_FLOAT),
        (&textures.motion, DXGI_FORMAT_R16G16B16A16_FLOAT),
        (&textures.normals, DXGI_FORMAT_R16G16B16A16_FLOAT),
        (&textures.albedo, DXGI_FORMAT_R16G16B16A16_FLOAT),
        (&textures.light, DXGI_FORMAT_R16G16B16A16_FLOAT),
    ];
    let reads = [
        Some((&i.depth.resource, depth_fmt)),
        Some(i.vectors),
        Some((&normals, DXGI_FORMAT_R16G16B16A16_FLOAT)),
        Some((&diffuse, DXGI_FORMAT_R16G16B16A16_FLOAT)),
        Some((&specular, DXGI_FORMAT_R16G16B16A16_FLOAT)),
        Some((last_depth, DXGI_FORMAT_R32_FLOAT)),
        Some(i.color),
    ];
    written.iter().for_each(|(t, _)| turn(list, t, Is::Home, Is::Written));
    [&i.depth.resource, i.vectors.0, &normals, &diffuse, &specular, last_depth, i.color.0]
        .iter()
        .for_each(|t| turn(list, t, Is::Home, Is::Read));
    {
        let mut p = passes_lock.lock().unwrap_or_else(|e| e.into_inner());
        p.prep.run(device, list, &prep_words, &reads, &written, i.render.map(|s| s.div_ceil(8)));
    }
    written.iter().for_each(|(t, _)| turn(list, t, Is::Written, Is::Home));
    [&i.depth.resource, i.vectors.0, &normals, &diffuse, &specular, last_depth, i.color.0]
        .iter()
        .for_each(|t| turn(list, t, Is::Read, Is::Home));

    let view = i.view.of_world();
    let position = camera_position(&view);
    let camera_delta = match (session.camera, reset) {
        (Some(last), false) => std::array::from_fn(|k| last[k] - position[k]),
        _ => [0.0; 3],
    };
    let mut signal = DispatchSignal {
        header: alone(DISPATCH_DENOISER_DIRECT_DIFFUSE),
        signal: Signal {
            input: fsr::resource(&textures.light, STATE_COMMON),
            output: fsr::resource(&textures.output, STATE_COMMON),
            checkerboard_origin: 0,
        },
    };
    let desc = DispatchDenoiser {
        header: Header { kind: DISPATCH_DENOISER, next: &mut signal.header },
        command_list: list.as_raw(),
        linear_depth: fsr::resource(now_depth, STATE_COMMON),
        motion_vectors: fsr::resource(&textures.motion, STATE_COMMON),
        normals: fsr::resource(&textures.normals, STATE_COMMON),
        specular_albedo: NONE,
        diffuse_albedo: fsr::resource(&textures.albedo, STATE_COMMON),
        motion_vector_scale: [1.0, 1.0, 1.0],
        jitter: i.jitter,
        camera_delta,
        view,
        projection: i.view.projection,
        depth_bounds: depth_bounds(i.planes),
        render: i.render,
        frame_index: session.frame_index,
        flags: DISPATCH_NON_ENCODED_ALBEDO | if reset { DISPATCH_RESET } else { 0 },
    };
    let code = {
        let mut context = denoiser.context.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the library's context, an open host list and live resources in COMMON layout.
        unsafe { (api.dispatch)(&mut *context, &desc.header) }
    };
    if code != 0 {
        session.history = false;
        session.failures += 1;
        SKIPPED.fetch_add(1, Relaxed);
        SKIPPED_LAST.store(true, Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(code, "FSR Ray Regeneration: AMD's library did not record the frame (said once); FSR gets the title's colour");
        }
        if session.failures >= FAILURES_MOST {
            let why = format!("AMD's library did not record {FAILURES_MOST} frames in a row (code {code})");
            tracing::warn!(why, "FSR Ray Regeneration: off for the run");
            let _ = REFUSED.set(why);
        }
        return None;
    }

    // Remodulate denoised light by floored albedo.
    let remod_words = [i.render[0], i.render[1], ALBEDO_LEAST.to_bits(), 0];
    turn(list, &textures.color, Is::Home, Is::Written);
    turn(list, &textures.output, Is::Home, Is::Read);
    turn(list, &textures.albedo, Is::Home, Is::Read);
    {
        let mut p = passes_lock.lock().unwrap_or_else(|e| e.into_inner());
        p.remod.run(
            device,
            list,
            &remod_words,
            &[Some((&textures.output, DXGI_FORMAT_R16G16B16A16_FLOAT)), Some((&textures.albedo, DXGI_FORMAT_R16G16B16A16_FLOAT))],
            &[(&textures.color, DXGI_FORMAT_R16G16B16A16_FLOAT)],
            i.render.map(|s| s.div_ceil(8)),
        );
    }
    turn(list, &textures.color, Is::Written, Is::Home);
    turn(list, &textures.output, Is::Read, Is::Home);
    turn(list, &textures.albedo, Is::Read, Is::Home);

    session.failures = 0;
    session.frame_index = session.frame_index.wrapping_add(1);
    session.turn = 1 - turn_idx;
    session.history = true;
    session.camera = Some(position);
    session.jitter = Some(i.jitter);
    SKIPPED_LAST.store(false, Relaxed);
    if DENOISED.fetch_add(1, Relaxed) == 0 {
        tracing::info!(size = format_args!("{}x{}", i.render[0], i.render[1]), "FSR Ray Regeneration: first frame denoised before FSR upscales it");
    }
    Some(textures.color.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_goes_first_then_the_upscaler_the_library_and_a_refusal() {
        assert_eq!(unused_why(false, true, true, false), Some(Unused::Card));
        assert_eq!(unused_why(false, false, false, true), Some(Unused::Card));
        assert_eq!(unused_why(true, false, true, false), Some(Unused::Upscaler));
        assert_eq!(unused_why(true, true, false, false), Some(Unused::Library));
        assert_eq!(unused_why(true, true, true, true), Some(Unused::Refused));
        assert_eq!(unused_why(true, true, true, false), None);
    }

    /// Every draw asks: the answer must be a word in memory, and never a look at the disk.
    #[test]
    fn what_every_draw_asks_is_settled_once_a_picture() {
        TRACKED.store(true, Relaxed);
        assert!(tracking());
        assert!(!settle(false) && !tracking());
    }

    #[test]
    fn the_camera_position_is_found_back_from_a_view_matrix() {
        let c = [10.0f32, -4.0, 3.0];
        let r = [[0.0f32, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut v = [[0.0f32; 4]; 4];
        for j in 0..3 {
            for k in 0..3 {
                v[j][k] = r[j][k];
            }
        }
        for k in 0..3 {
            v[3][k] = -(c[0] * r[0][k] + c[1] * r[1][k] + c[2] * r[2][k]);
        }
        v[3][3] = 1.0;
        let got = camera_position(&v);
        for k in 0..3 {
            assert!((got[k] - c[k]).abs() < 1e-5, "{got:?} != {c:?}");
        }
    }

    #[test]
    fn radiance_ceiling_lifts_below_half_max() {
        assert_eq!(radiance_ceiling(Some(100.0)), Some(HALF_MOST));
        assert_eq!(radiance_ceiling(Some(HALF_MOST)), None);
        assert_eq!(radiance_ceiling(None), None);
    }

    #[test]
    fn jitter_and_vectors_scale_match_uv_convention() {
        assert_eq!(vectors_to_uv([-1920.0, -1080.0], [1920, 1080]), [-1.0, -1.0]);
        assert_eq!(jitter_uv(false, Some([0.5, -0.5]), [0.0, 0.0], [100, 100]), [0.0, 0.0]);
        assert_eq!(jitter_uv(true, Some([0.5, -0.5]), [-0.5, 0.5], [100, 100]), [0.01, -0.01]);
        assert_eq!(depth_bounds([0.1, 10000.0]), [0.0, 9990.0]);
    }
}
