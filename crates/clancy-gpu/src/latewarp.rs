//! NVIDIA Reflex 2 Frame Warp (Latewarp) via direct NGX (`NVSDK_NGX_Feature_Latewarp = 15`).
//!
//! Opt-in local prototype (`CLANCY_REFLEX_WARP=1`). Uses Clancy's existing NGX
//! session (`crate::dlss::ngx`) and a user-supplied local `nvngx_latewarp.dll`
//! placed in `<exe>\dlss` or `<exe>\streamline` — no third-party DLL is ever
//! bundled or tracked in this repository.
//!
//! Uses rotation-only reprojection (`cur_pos == prev_pos`, matching NVIDIA's
//! Reflex 2 look-rotation warp without 3rd-person foreground parallax tearing)
//! and a monotonic forward-orientation latch to eliminate frame-to-frame
//! snap-back when the title's double-buffered viewport slot (`v.index[0]`)
//! races with the render thread (`v.index[1]`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATE_COPY_DEST,
    D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    D3D12_RESOURCE_TRANSITION_BARRIER, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::core::Interface;

use crate::dlssfg::{Camera, LatewarpInputs};
use crate::host::{Host, HostList};

/// `NVSDK_NGX_Feature_Latewarp` (verified from `nvngx_latewarp.dll`
/// `GetFeatureRequirementsCommon`: `cmp dword ptr [r9 + 4], 0xf`).
pub const NGX_FEATURE_LATEWARP: i32 = 15;

/// Default maximum single-frame rotational warp angle (degrees). Deltas larger
/// than this (up to the 45° camera-cut threshold) are smoothly slerp-clamped
/// rather than dropped, preventing both border over-warp and snap-back.
const DEFAULT_MAX_WARP_DEG: f32 = 6.0;
/// Stationary deadband (degrees): below this angle (~1.2 px at 3440x1440), keep
/// the native unwarped framebuffer so idle breathing/micro-sway never shimmers.
const MIN_WARP_ENTER_DEG: f32 = 0.08;
/// Hysteresis floor (degrees) while actively warping so pans stay continuous.
const MIN_WARP_KEEP_DEG: f32 = 0.03;

static WAS_WARPING: AtomicBool = AtomicBool::new(false);

/// User preference states for `WANTED`.
const WANT_UNSET: u8 = 0;
const WANT_OFF: u8 = 1;
const WANT_ON: u8 = 2;

/// Capability probe states for `CAPABLE`.
const CAP_UNCHECKED: u8 = 0;
const CAP_READY: u8 = 1;
const CAP_UNAVAILABLE: u8 = 2;

/// User preference (`WANT_UNSET` falls back to `CLANCY_REFLEX_WARP` env var).
static WANTED: AtomicU8 = AtomicU8::new(WANT_UNSET);
/// Cached NGX Latewarp probe status.
static CAPABLE: AtomicU8 = AtomicU8::new(CAP_UNCHECKED);
static UNAVAILABLE_REASON: Mutex<Option<String>> = Mutex::new(None);
/// True when Reflex 2 Frame Warp is wanted AND NGX Latewarp probed ready.
static ACTIVE: AtomicBool = AtomicBool::new(false);
static FRAME_ID: AtomicU32 = AtomicU32::new(1);

/// Optional sub-frame input look-delta source (`(dHeading_rad, dPitch_rad, kind)`),
/// registered by `clancy` (`clancy_hle::mousehook::subframe_look_delta`).
static SUBFRAME_INPUT_SOURCE: OnceLock<fn() -> Option<(f32, f32, u8)>> = OnceLock::new();

/// Registers the sub-frame mouse/stick look-delta source used to predict the
/// final look angle between the last simulation tick (`v.index[0]`) and GPU
/// scanout.
pub fn set_subframe_input_source(source: fn() -> Option<(f32, f32, u8)>) {
    let _ = SUBFRAME_INPUT_SOURCE.set(source);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubframeKind {
    None = 0,
    Mouse = 1,
    Stick = 2,
}

impl SubframeKind {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Mouse,
            2 => Self::Stick,
            _ => Self::None,
        }
    }
}

/// Live snapshot for the F9 performance overlay (`overlay::perf`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PanelStatus {
    pub active: bool,
    pub paused_fg: bool,
    pub angle_deg: f32,
    pub subframe_deg: f32,
    pub subframe_kind: SubframeKind,
}

// Periodic telemetry counters (logged every 10s when active).
static STAT_WARPED: AtomicU64 = AtomicU64::new(0);
static STAT_SUBFRAME: AtomicU64 = AtomicU64::new(0);
static STAT_LATCHED: AtomicU64 = AtomicU64::new(0);
static STAT_STALE_REJECTED: AtomicU64 = AtomicU64::new(0);
static STAT_SAME_CAM: AtomicU64 = AtomicU64::new(0);
static STAT_NO_INPUTS: AtomicU64 = AtomicU64::new(0);
static STAT_SKIPPED_CUT: AtomicU64 = AtomicU64::new(0);
static STAT_WITH_HUDLESS: AtomicU64 = AtomicU64::new(0);
static STAT_FAILED: AtomicU64 = AtomicU64::new(0);
static STAT_MAX_ANGLE_MDEG: AtomicU32 = AtomicU32::new(0);
static LAST_REPORT: Mutex<Option<Instant>> = Mutex::new(None);

// Live F9 overlay telemetry (decays to 0° when stationary for >400 ms).
static CLOCK_START: LazyLock<Instant> = LazyLock::new(Instant::now);
static LIVE_ANGLE_MDEG: AtomicU32 = AtomicU32::new(0);
static LIVE_SUBFRAME_MDEG: AtomicU32 = AtomicU32::new(0);
static LIVE_SUBFRAME_KIND: AtomicU8 = AtomicU8::new(0);
static LIVE_AT_MS: AtomicU64 = AtomicU64::new(0);

/// Orthonormal left-handed camera basis (`[right, up, fwd]`).
type Basis = [[f64; 3]; 3];

#[derive(Clone, Copy)]
struct CameraHistory {
    last_rendered_basis: Basis,
    last_displayed_basis: Basis,
    last_rendered_pos: [f64; 3],
    last_rendered_fov: f64,
}

static CAM_HISTORY: Mutex<Option<CameraHistory>> = Mutex::new(None);

/// Whether `CLANCY_REFLEX_WARP=1` was set in the process environment.
fn env_requested() -> bool {
    static REQ: OnceLock<bool> = OnceLock::new();
    *REQ.get_or_init(|| parse_bool_env(std::env::var("CLANCY_REFLEX_WARP").ok().as_deref()))
}

/// Whether the user currently wants Reflex 2 Frame Warp enabled (F10 menu or env).
pub(crate) fn requested() -> bool {
    match WANTED.load(Ordering::Acquire) {
        WANT_ON => true,
        WANT_OFF => false,
        _ => env_requested(),
    }
}

/// Whether sub-frame mouse/stick look prediction is enabled
/// (`CLANCY_REFLEX_WARP_SUBFRAME`, default `true`).
fn subframe_enabled() -> bool {
    static SUB: OnceLock<bool> = OnceLock::new();
    *SUB.get_or_init(|| parse_subframe_env(std::env::var("CLANCY_REFLEX_WARP_SUBFRAME").ok().as_deref()))
}

fn parse_subframe_env(value: Option<&str>) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()) {
        None => true,
        Some(v) if v.is_empty() => true,
        Some(v) => !matches!(v.as_str(), "0" | "off" | "false" | "no"),
    }
}

/// Optional diagnostic yaw delta in degrees (`CLANCY_REFLEX_WARP_TEST_YAW=<deg>`),
/// applied on top of the latest camera so visible warping can be confirmed even
/// while stationary. `0.0` by default (uses real simulation-vs-render camera delta).
fn test_yaw_deg() -> f32 {
    static YAW: OnceLock<f32> = OnceLock::new();
    *YAW.get_or_init(|| parse_test_yaw(std::env::var("CLANCY_REFLEX_WARP_TEST_YAW").ok().as_deref()))
}

/// Maximum single-frame warp angle in degrees (`CLANCY_REFLEX_WARP_MAX_DEG`, default `6.0`).
fn max_warp_deg() -> f64 {
    static MAX: OnceLock<f64> = OnceLock::new();
    *MAX.get_or_init(|| parse_max_warp_deg(std::env::var("CLANCY_REFLEX_WARP_MAX_DEG").ok().as_deref()))
}

/// Opt-in experimental camera translation reprojection (`CLANCY_REFLEX_WARP_TRANSLATION=1`).
/// Off by default: rotation-only warp avoids foreground character parallax tearing in 3rd-person.
fn include_translation() -> bool {
    static TRANS: OnceLock<bool> = OnceLock::new();
    *TRANS.get_or_init(|| parse_bool_env(std::env::var("CLANCY_REFLEX_WARP_TRANSLATION").ok().as_deref()))
}

fn parse_bool_env(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes")
    })
}

fn parse_test_yaw(value: Option<&str>) -> f32 {
    value
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(0.0, |v| v.clamp(-30.0, 30.0))
}

fn parse_max_warp_deg(value: Option<&str>) -> f64 {
    value
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(f64::from(DEFAULT_MAX_WARP_DEG), |v| v.clamp(0.5, 30.0))
}

/// True when Reflex 2 Frame Warp is opted in and initialized.
#[inline]
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Live toggle from the F10 settings menu (or settings file / `CLANCY_REFLEX_WARP`).
/// Probes NGX Latewarp lazily on the first live enable if NGX is already ready.
pub fn set(on: bool) {
    WANTED.store(if on { WANT_ON } else { WANT_OFF }, Ordering::Release);
    if !on {
        ACTIVE.store(false, Ordering::Release);
        WAS_WARPING.store(false, Ordering::Relaxed);
        if let Ok(mut hist) = CAM_HISTORY.lock() {
            *hist = None;
        }
        LIVE_ANGLE_MDEG.store(0, Ordering::Relaxed);
        LIVE_SUBFRAME_MDEG.store(0, Ordering::Relaxed);
        LIVE_SUBFRAME_KIND.store(0, Ordering::Relaxed);
        return;
    }
    match CAPABLE.load(Ordering::Acquire) {
        CAP_READY => {
            ACTIVE.store(true, Ordering::Release);
        }
        CAP_UNAVAILABLE => {
            ACTIVE.store(false, Ordering::Release);
        }
        _ => {
            // If NGX is already initialized (live toggle in-game), probe right now.
            if crate::dlss::ngx().is_some() {
                let _ = ensure_probed();
            }
        }
    }
}

/// True when any frame-generation backend is actively generating frames.
/// `slfg::live()` remains true whenever `CLANCY_FG_BACKEND=streamline` is
/// loaded even with frame generation off, so check `asked_count() != 0`.
pub(crate) fn fg_active() -> bool {
    crate::dlssfg::generated_each() != 0
        || (crate::slfg::live() && crate::dlssfg::asked_count() != 0)
        || crate::xefg::presents()
}

/// Human-readable live status for the F10 settings menu.
pub fn status() -> String {
    if !requested() {
        return String::new();
    }
    match CAPABLE.load(Ordering::Acquire) {
        CAP_READY => {
            if fg_active() {
                "paused (frame generation is on)".to_owned()
            } else if subframe_enabled() && SUBFRAME_INPUT_SOURCE.get().is_some() {
                "on (direct NGX + sub-frame input)".to_owned()
            } else {
                "on (direct NGX)".to_owned()
            }
        }
        CAP_UNAVAILABLE => {
            let why = UNAVAILABLE_REASON
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_else(|| "needs local nvngx_latewarp.dll".to_owned());
            format!("unavailable: {why}")
        }
        _ => "pending NGX init".to_owned(),
    }
}

/// Live snapshot for the F9 performance overlay.
/// Returns `None` when Latewarp is off and was never probed ready (keeps AMD /
/// non-Latewarp panels uncluttered).
pub(crate) fn panel_status() -> Option<PanelStatus> {
    let want = requested();
    let cap = CAPABLE.load(Ordering::Acquire);
    if !want && cap != CAP_READY {
        return None;
    }
    let active = ACTIVE.load(Ordering::Relaxed);
    let paused_fg = active && fg_active();
    let now_ms = CLOCK_START.elapsed().as_millis() as u64;
    let fresh = now_ms.saturating_sub(LIVE_AT_MS.load(Ordering::Relaxed)) <= 450;
    let angle_deg = if active && !paused_fg && fresh {
        LIVE_ANGLE_MDEG.load(Ordering::Relaxed) as f32 / 1000.0
    } else {
        0.0
    };
    let subframe_deg = if active && !paused_fg && fresh {
        LIVE_SUBFRAME_MDEG.load(Ordering::Relaxed) as f32 / 1000.0
    } else {
        0.0
    };
    let subframe_kind = if subframe_deg > 0.01 {
        SubframeKind::from_u8(LIVE_SUBFRAME_KIND.load(Ordering::Relaxed))
    } else {
        SubframeKind::None
    };
    Some(PanelStatus {
        active,
        paused_fg,
        angle_deg,
        subframe_deg,
        subframe_kind,
    })
}

fn ensure_probed() -> Result<String, String> {
    match probe_and_enable() {
        Ok(msg) => {
            CAPABLE.store(CAP_READY, Ordering::Release);
            if let Ok(mut reason) = UNAVAILABLE_REASON.lock() {
                *reason = None;
            }
            ACTIVE.store(requested(), Ordering::Release);
            tracing::info!("reflex 2 frame warp: {msg}");
            Ok(msg)
        }
        Err(why) => {
            CAPABLE.store(CAP_UNAVAILABLE, Ordering::Release);
            if let Ok(mut reason) = UNAVAILABLE_REASON.lock() {
                *reason = Some(why.clone());
            }
            ACTIVE.store(false, Ordering::Release);
            tracing::warn!("reflex 2 frame warp unavailable: {why}");
            Err(why)
        }
    }
}

/// Probes NGX Latewarp capability when `CLANCY_REFLEX_WARP=1` (or settings) is on.
/// Returns `None` when the user did not opt in (zero overhead / no log noise).
pub(crate) fn prepare() -> Option<String> {
    if !requested() {
        return None;
    }
    match ensure_probed() {
        Ok(msg) => Some(format!("reflex 2 frame warp (latewarp): {msg}")),
        Err(why) => Some(format!("reflex 2 frame warp (latewarp) off: {why}")),
    }
}

fn probe_and_enable() -> Result<String, String> {
    let ngx = crate::dlss::ngx().ok_or("NGX is not ready (requires DLSS/NGX initialized)")?;
    if !crate::dlssfg::has_camera_source() {
        return Err("the title's viewport camera hook is not available for this build".to_owned());
    }
    let _guard = crate::dlss::lock();
    let mut caps = std::ptr::null_mut();
    // SAFETY: NGX export writes capability parameter map pointer.
    let rc = unsafe { (ngx.capability)(&mut caps) };
    if rc != 1 || caps.is_null() {
        return Err(format!("NGX GetCapabilityParameters failed ({rc:#x})"));
    }
    let map = crate::dlss::Map { params: caps, layout: ngx.layout };
    let avail = map.get_i32(c"Latewarp.Available");
    let old_driver = map.get_i32(c"Latewarp.NeedsUpdatedDriver");
    let min_maj = map.get_u32(c"Latewarp.MinDriverVersionMajor");
    let min_min = map.get_u32(c"Latewarp.MinDriverVersionMinor");
    let init_rc = map.get_i32(c"Latewarp.FeatureInitResult");
    // SAFETY: destroys the capability parameter map allocated above.
    unsafe { (ngx.destroy)(caps) };

    if old_driver.is_some_and(|v| v != 0) {
        return Err(format!(
            "NVIDIA driver update required (minimum {}.{})",
            min_maj.unwrap_or(0),
            min_min.unwrap_or(0)
        ));
    }
    if avail != Some(1) {
        return Err(format!(
            "nvngx_latewarp.dll not loaded or unsupported (Latewarp.Available={avail:?}, InitResult={init_rc:#x?}; \
             place local nvngx_latewarp.dll in bin\\dlss\\ or bin\\streamline\\)"
        ));
    }
    let yaw = test_yaw_deg();
    let yaw_note = if yaw != 0.0 { format!(", test_yaw={yaw:.2}deg") } else { String::new() };
    let mode = if include_translation() { "pose+rot" } else { "rotation-only" };
    let sub_note = if subframe_enabled() { "+subframe" } else { "" };
    Ok(format!(
        "ready via direct NGX ({mode}{sub_note}, max {:.1}deg, min driver {}.{}, runs when FG is off{yaw_note})",
        max_warp_deg(),
        min_maj.unwrap_or(0),
        min_min.unwrap_or(0)
    ))
}

/// Owned NGX Latewarp feature handle and parameter map. Held via `Arc` on
/// in-flight command lists so it is never released before the GPU finishes.
struct LatewarpFeature {
    handle: usize,
    params: usize,
}

impl Drop for LatewarpFeature {
    fn drop(&mut self) {
        let Some(ngx) = crate::dlss::ngx() else { return };
        let _guard = crate::dlss::lock();
        // SAFETY: handles created by `ngx.create` / `ngx.allocate`.
        unsafe {
            if self.handle != 0 {
                let _ = (ngx.release)(self.handle as *mut c_void);
            }
            if self.params != 0 {
                let _ = (ngx.destroy)(self.params as *mut _);
            }
        }
    }
}

struct State {
    size: [u32; 2],
    format: DXGI_FORMAT,
    feature: Arc<LatewarpFeature>,
    outputs: [ID3D12Resource; 4],
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Releases cached Latewarp GPU resources before swap chain resize/destruction
/// (called after the host queue has drained via `settle_now`).
pub(crate) fn before_resize() {
    WAS_WARPING.store(false, Ordering::Relaxed);
    if let Ok(mut guard) = STATE.lock() {
        *guard = None;
    }
    if let Ok(mut hist) = CAM_HISTORY.lock() {
        *hist = None;
    }
}

/// Validated per-frame data ready to record on the present command list.
pub(crate) struct PreparedWarp {
    inputs: LatewarpInputs,
    hudless: Option<ID3D12Resource>,
    size: [u32; 2],
    format: DXGI_FORMAT,
    prev_view: [[f32; 4]; 4],
    prev_proj: [[f32; 4]; 4],
    cur_view: [[f32; 4]; 4],
    cur_proj: [[f32; 4]; 4],
    frame_id: u32,
}

struct ParsedCamera {
    basis: Basis,
    pos: [f64; 3],
    fov: f64,
    proj: [[f32; 4]; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetSource {
    Fresh,
    Latched,
    Rendered,
}

/// Resolves the monotonic target orientation for the current frame from:
/// - `history`: previous frame's rendered & displayed orientations
/// - `rendered`: current frame's rendered camera (`v.index[1]`)
/// - `raw_latest`: current `v.index[0]` live camera (if valid & not a cut)
/// - `max_warp_rad`: smooth clamp ceiling for single-frame warp angle
///
/// Prevents two artifacts observed in double-buffered RAGE viewports:
/// 1. **Stale-slot warp:** When `v.index[0]` just swapped and still holds frame
///    `N-1`'s camera, rejects it instead of warping backwards into the past.
/// 2. **Drop-out snap-back:** When `v.index[0]` has not yet advanced past
///    `rendered`, holds `last_displayed_basis` if `rendered` is still behind it
///    along the active pan direction, avoiding a sudden backwards jump.
fn resolve_target_basis(
    history: &mut Option<CameraHistory>,
    rendered_basis: Basis,
    rendered_pos: [f64; 3],
    rendered_fov: f64,
    raw_latest: Option<(Basis, [f64; 3], f64)>,
    subframe: Option<(f64, f64)>,
    max_warp_rad: f64,
) -> (Basis, TargetSource, bool, bool) {
    // Reset history across camera cuts in the rendered stream itself.
    if let Some(h) = *history
        && is_camera_cut(h.last_rendered_pos, rendered_pos, h.last_rendered_basis[2], rendered_basis[2], h.last_rendered_fov, rendered_fov)
    {
        *history = None;
    }

    let mut stale_rejected = false;
    let mut latest_was_cut = false;
    let mut fresh_candidate: Option<Basis> = None;

    if let Some((latest_basis, latest_pos, latest_fov)) = raw_latest {
        if is_camera_cut(rendered_pos, latest_pos, rendered_basis[2], latest_basis[2], rendered_fov, latest_fov) {
            latest_was_cut = true;
        } else {
            let diff_from_rendered = basis_angle(rendered_basis, latest_basis);
            if diff_from_rendered > 1e-4 {
                // Check if `v.index[0]` is actually holding frame N-1's stale camera!
                let is_stale_prev = history.is_some_and(|h| {
                    let render_step = basis_angle(h.last_rendered_basis, rendered_basis);
                    let dist_to_prev_render = basis_angle(h.last_rendered_basis, latest_basis);
                    render_step > 1e-3 && dist_to_prev_render < 0.2 * render_step
                });
                if is_stale_prev {
                    stale_rejected = true;
                } else {
                    fresh_candidate = Some(latest_basis);
                }
            }
        }
    }

    // Apply sub-frame async mouse/stick look delta on top of the latest valid
    // orientation (or onto `rendered_basis` when `v.index[0]` equals it, e.g.
    // GPU-bound 1-frame queue with Reflex 1 ON). Never apply onto a stale N-1
    // slot or across a camera cut.
    let mut subframe_applied = false;
    if let Some((dh, dp)) = subframe
        && (dh.abs() > 1e-5 || dp.abs() > 1e-5)
        && !stale_rejected
        && !latest_was_cut
    {
        let base = fresh_candidate.unwrap_or(rendered_basis);
        fresh_candidate = Some(apply_heading_pitch(base, dh, dp));
        subframe_applied = true;
    }

    let (mut target, source) = if let Some(fresh) = fresh_candidate {
        (fresh, TargetSource::Fresh)
    } else if let Some(h) = *history {
        // `v.index[0]` gave no fresh advance this frame. If the previous frame was
        // already warped ahead to `h.last_displayed_basis` and `rendered_basis` is
        // still trailing behind it along the same pan direction, hold
        // `h.last_displayed_basis` instead of snapping backwards to `rendered_basis`.
        let prev_lead = basis_angle(rendered_basis, h.last_displayed_basis);
        if prev_lead > 1e-4 && prev_lead <= max_warp_rad * 1.5 && is_between_or_behind(h.last_rendered_basis[2], rendered_basis[2], h.last_displayed_basis[2]) {
            (h.last_displayed_basis, TargetSource::Latched)
        } else {
            (rendered_basis, TargetSource::Rendered)
        }
    } else {
        (rendered_basis, TargetSource::Rendered)
    };

    // Smoothly slerp-clamp the single-frame warp angle so fast pans never over-warp
    // or suddenly drop to 0° (which would also cause a snap-back).
    let warp_angle = basis_angle(rendered_basis, target);
    if warp_angle > max_warp_rad {
        target = slerp_basis(rendered_basis, target, max_warp_rad / warp_angle);
    }

    // Even when `fresh` arrived, prevent regressing backwards behind `last_displayed_basis`
    // along the active pan direction if `v.index[0]` jittered slightly behind the previous lead.
    let mut final_source = source;
    if let Some(h) = *history
        && matches!(source, TargetSource::Fresh)
        && is_strictly_behind_on_pan(h.last_rendered_basis[2], rendered_basis[2], target[2], h.last_displayed_basis[2])
        && basis_angle(rendered_basis, h.last_displayed_basis) <= max_warp_rad
    {
        target = h.last_displayed_basis;
        final_source = TargetSource::Latched;
    }

    *history = Some(CameraHistory {
        last_rendered_basis: rendered_basis,
        last_displayed_basis: target,
        last_rendered_pos: rendered_pos,
        last_rendered_fov: rendered_fov,
    });
    (target, final_source, stale_rejected, subframe_applied)
}

/// Consumes the frame's upscaler inputs and computes a smooth, monotonic,
/// rotation-only Latewarp camera transform.
pub(crate) fn prepare_frame(
    hudless: Option<ID3D12Resource>,
    own_size: [u32; 2],
    format: DXGI_FORMAT,
) -> Option<PreparedWarp> {
    if !active() {
        return None;
    }
    maybe_report_stats();

    let inputs = match crate::dlssfg::take_for_latewarp() {
        Some(i) => i,
        None => {
            STAT_NO_INPUTS.fetch_add(1, Ordering::Relaxed);
            return None;
        }
    };
    if inputs.reset || own_size.contains(&0) {
        if let Ok(mut hist) = CAM_HISTORY.lock() {
            *hist = None;
        }
        STAT_SKIPPED_CUT.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let Some(rendered_cam) = inputs.camera else {
        STAT_SKIPPED_CUT.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let Some(rendered) = parse_camera(&rendered_cam, Some((inputs.planes, inputs.fov)), inputs.depth_inverted) else {
        STAT_SKIPPED_CUT.fetch_add(1, Ordering::Relaxed);
        return None;
    };

    let raw_latest = crate::dlssfg::latest_camera()
        .and_then(|c| parse_camera(&c, None, inputs.depth_inverted));
    let raw_latest_tuple = raw_latest.as_ref().map(|c| (c.basis, c.pos, c.fov));

    let subframe_raw = if subframe_enabled() {
        SUBFRAME_INPUT_SOURCE.get().and_then(|f| f())
    } else {
        None
    };
    let subframe_rad = subframe_raw.map(|(dh, dp, _)| (f64::from(dh), f64::from(dp)));
    let subframe_kind = subframe_raw.map_or(0u8, |(_, _, k)| k);
    let subframe_deg = subframe_rad.map_or(0.0f32, |(dh, dp)| dh.hypot(dp).to_degrees() as f32);

    let max_rad = max_warp_deg().to_radians();
    let (target_basis, source, stale_rejected, subframe_applied) = {
        let mut hist = CAM_HISTORY.lock().unwrap_or_else(|e| e.into_inner());
        resolve_target_basis(
            &mut hist,
            rendered.basis,
            rendered.pos,
            rendered.fov,
            raw_latest_tuple,
            subframe_rad,
            max_rad,
        )
    };
    if stale_rejected {
        STAT_STALE_REJECTED.fetch_add(1, Ordering::Relaxed);
    }

    let prev_view = build_lh_view(rendered.basis, rendered.pos);
    let target_pos = if include_translation() && matches!(source, TargetSource::Fresh) {
        raw_latest.as_ref().map_or(rendered.pos, |c| c.pos)
    } else {
        // Rotation-only warp: zero camera translation so close foreground characters
        // (Lucia/Jason, vehicles) rotate rigidly with the background with zero parallax tear.
        rendered.pos
    };
    let mut cur_view = build_lh_view(target_basis, target_pos);

    let yaw = test_yaw_deg();
    if yaw != 0.0 {
        cur_view = apply_yaw_lh(&cur_view, yaw.to_radians());
    }

    if matrices_close(&prev_view, &cur_view) {
        WAS_WARPING.store(false, Ordering::Relaxed);
        STAT_SAME_CAM.fetch_add(1, Ordering::Relaxed);
        return None;
    }

    // Track peak & live angular delta (in millidegrees) for telemetry and F9 overlay.
    let angle_deg = basis_angle(rendered.basis, target_basis).to_degrees() as f32 + yaw.abs();
    let min_deg = if WAS_WARPING.load(Ordering::Relaxed) { MIN_WARP_KEEP_DEG } else { MIN_WARP_ENTER_DEG };
    if yaw == 0.0 && angle_deg < min_deg {
        WAS_WARPING.store(false, Ordering::Relaxed);
        STAT_SAME_CAM.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    WAS_WARPING.store(true, Ordering::Relaxed);

    if matches!(source, TargetSource::Latched) {
        STAT_LATCHED.fetch_add(1, Ordering::Relaxed);
    }
    if subframe_applied {
        STAT_SUBFRAME.fetch_add(1, Ordering::Relaxed);
    }
    let mdeg = (angle_deg * 1000.0).min(u32::MAX as f32) as u32;
    STAT_MAX_ANGLE_MDEG.fetch_max(mdeg, Ordering::Relaxed);
    LIVE_ANGLE_MDEG.store(mdeg, Ordering::Relaxed);
    LIVE_SUBFRAME_MDEG.store(
        if subframe_applied { (subframe_deg * 1000.0).min(u32::MAX as f32) as u32 } else { 0 },
        Ordering::Relaxed,
    );
    LIVE_SUBFRAME_KIND.store(if subframe_applied { subframe_kind } else { 0 }, Ordering::Relaxed);
    LIVE_AT_MS.store(CLOCK_START.elapsed().as_millis() as u64, Ordering::Relaxed);

    // Ensure hudless matches `own_size` and `format` before passing it alongside `Backbuffer`.
    let hudless = hudless.filter(|h| {
        // SAFETY: live D3D12 resource.
        let desc = unsafe { h.GetDesc() };
        desc.Width == u64::from(own_size[0]) && desc.Height == own_size[1] && desc.Format == format
    });

    let frame_id = FRAME_ID.fetch_add(1, Ordering::Relaxed);
    Some(PreparedWarp {
        inputs,
        hudless,
        size: own_size,
        format,
        prev_view,
        prev_proj: rendered.proj,
        cur_view,
        cur_proj: rendered.proj,
        frame_id,
    })
}

/// Records Direct NGX Latewarp evaluation on `list`.
///
/// Expects `shown` to already be in `SHADER_RESOURCE` (`NON_PIXEL_SHADER_RESOURCE`),
/// `inputs.depth` in `NON_PIXEL_SHADER_RESOURCE`, and `hudless` (if present) in `COPY_DEST`.
///
/// On success, returns `(warped_output, target_state)` where `warped_output` is
/// transitioned to `COPY_SOURCE` (when `whole`) or `PIXEL_SHADER_RESOURCE` (when
/// `!whole`). The caller MUST call [`finish_output`] after copying/drawing it to
/// return the texture to `UNORDERED_ACCESS`.
pub(crate) fn record(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    copy: &HostList,
    shown: &ID3D12Resource,
    prepared: PreparedWarp,
    whole: bool,
) -> Option<(ID3D12Resource, D3D12_RESOURCE_STATES)> {
    let ngx = crate::dlss::ngx()?;
    let [w, h] = prepared.size;
    let format = prepared.format;

    let (feature, output) = {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let needs_new = guard
            .as_ref()
            .is_none_or(|s| s.size != [w, h] || s.format != format);
        if needs_new {
            *guard = None;
            let state = create_state(host, list, ngx, [w, h], format)?;
            *guard = Some(state);
        }
        let s = guard.as_ref()?;
        let out = s.outputs[prepared.frame_id as usize % s.outputs.len()].clone();
        (s.feature.clone(), out)
    };

    let has_hudless = prepared.hudless.is_some();
    let hudless_res = prepared.hudless.as_ref().unwrap_or(shown);

    // SAFETY: open command list, live resources in known states.
    unsafe {
        if let Some(hud) = &prepared.hudless {
            list.ResourceBarrier(&[transition(
                hud,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            )]);
        }
    }

    let eval_rc = {
        let _guard = crate::dlss::lock();
        let map = crate::dlss::Map { params: feature.params as *mut _, layout: ngx.layout };
        map.set_resource(c"Output", output.as_raw());
        map.set_resource(c"Latewarp.HudlessColor", hudless_res.as_raw());
        // Pass Backbuffer (with baked UI) when separate HudlessColor is available so
        // Latewarp extracts the UI diff and composites it unwarped on top of the warped scene.
        map.set_resource(
            c"Latewarp.Backbuffer",
            if has_hudless { shown.as_raw() } else { std::ptr::null_mut() },
        );
        map.set_resource(c"Depth", prepared.inputs.depth.as_raw());
        // Omit GTA VI's pixel-space MotionVectors (nvngx_latewarp has no MvecScale parameter
        // and treats MotionVectors as optional), avoiding dynamic-object scale distortion.
        map.set_resource(c"MotionVectors", std::ptr::null_mut());

        map.set_u32(c"Latewarp.Output.Subrect.Base.X", 0);
        map.set_u32(c"Latewarp.Output.Subrect.Base.Y", 0);
        map.set_u32(c"Latewarp.Output.Subrect.Width", w);
        map.set_u32(c"Latewarp.Output.Subrect.Height", h);

        map.set_u32(c"Latewarp.HudlessColor.Subrect.Base.X", 0);
        map.set_u32(c"Latewarp.HudlessColor.Subrect.Base.Y", 0);
        map.set_u32(c"Latewarp.HudlessColor.Subrect.Width", w);
        map.set_u32(c"Latewarp.HudlessColor.Subrect.Height", h);

        map.set_u32(c"Latewarp.Backbuffer.Subrect.Base.X", 0);
        map.set_u32(c"Latewarp.Backbuffer.Subrect.Base.Y", 0);
        map.set_u32(c"Latewarp.Backbuffer.Subrect.Width", w);
        map.set_u32(c"Latewarp.Backbuffer.Subrect.Height", h);

        map.set_u32(c"Latewarp.Depth.Subrect.Base.X", 0);
        map.set_u32(c"Latewarp.Depth.Subrect.Base.Y", 0);
        map.set_u32(c"Latewarp.Depth.Subrect.Width", prepared.inputs.render[0]);
        map.set_u32(c"Latewarp.Depth.Subrect.Height", prepared.inputs.render[1]);

        map.set_i32(c"Latewarp.DepthInverted", i32::from(prepared.inputs.depth_inverted));
        map.set_i32(c"Latewarp.IsRenderedFrame", 0);
        map.set_u32(c"Latewarp.FrameID", prepared.frame_id);
        map.set_u32(c"Latewarp.UsePremultiplyUIAlpha", 0);
        map.set_f32(c"Jitter.Offset.X", prepared.inputs.jitter[0]);
        map.set_f32(c"Jitter.Offset.Y", prepared.inputs.jitter[1]);

        // Matrix pointers are copied immediately during EvaluateFeature (`memcpy` inside
        // `NGXLatewarp::EvaluateFeature`), so stack references remain valid for the call.
        map.set_pointer(c"Latewarp.WorldToViewMatrix", (&raw const prepared.cur_view).cast::<c_void>());
        map.set_pointer(c"Latewarp.ViewToClipMatrix", (&raw const prepared.cur_proj).cast::<c_void>());
        map.set_pointer(
            c"Latewarp.PrevRenderedWorldToViewMatrix",
            (&raw const prepared.prev_view).cast::<c_void>(),
        );
        map.set_pointer(
            c"Latewarp.PrevRenderedViewToClipMatrix",
            (&raw const prepared.prev_proj).cast::<c_void>(),
        );

        // SAFETY: live command list, valid NGX Latewarp handle and parameter map.
        unsafe { (ngx.evaluate)(list.as_raw(), feature.handle as *mut c_void, feature.params as *const _, std::ptr::null()) }
    };

    // Always restore `hudless` to its rest state (`COPY_DEST`).
    // SAFETY: open command list, live resource.
    unsafe {
        if let Some(hud) = &prepared.hudless {
            list.ResourceBarrier(&[transition(
                hud,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
        }
    }

    // Keep all referenced GPU resources and the NGX feature alive until the list finishes.
    copy.hold(Box::new((feature, output.clone(), prepared.inputs.keep, prepared.hudless)));

    if eval_rc != 1 {
        STAT_FAILED.fetch_add(1, Ordering::Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                result = format_args!("{eval_rc:#x}"),
                width = w,
                height = h,
                format = format.0,
                "reflex 2 frame warp: NGX EvaluateFeature failed; falling back to unwarped frame (said once)"
            );
        }
        return None;
    }

    let next_state = if whole {
        D3D12_RESOURCE_STATE_COPY_SOURCE
    } else {
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE
    };
    // SAFETY: output was written as UAV by NGX Latewarp and is now read for present.
    unsafe {
        list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, next_state)]);
    }

    STAT_WARPED.fetch_add(1, Ordering::Relaxed);
    if has_hudless {
        STAT_WITH_HUDLESS.fetch_add(1, Ordering::Relaxed);
    }
    static FIRST_WARP: AtomicBool = AtomicBool::new(false);
    if !FIRST_WARP.swap(true, Ordering::Relaxed) {
        tracing::info!(
            width = w,
            height = h,
            format = format.0,
            depth_size = ?prepared.inputs.render,
            has_hudless,
            rotation_only = !include_translation(),
            "reflex 2 frame warp: first frame warped via direct NGX Latewarp"
        );
    }
    Some((output, next_state))
}

/// Restores a warped output texture back to `UNORDERED_ACCESS` after it has been
/// copied or drawn into the swap chain back buffer.
pub(crate) fn finish_output(
    list: &ID3D12GraphicsCommandList,
    output: &ID3D12Resource,
    state: D3D12_RESOURCE_STATES,
) {
    // SAFETY: open command list, live output texture in `state`.
    unsafe {
        list.ResourceBarrier(&[transition(output, state, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
    }
}

fn create_state(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    ngx: &crate::dlss::Ngx,
    size: [u32; 2],
    format: DXGI_FORMAT,
) -> Option<State> {
    let [w, h] = size;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(w),
        Height: h,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut outs = Vec::with_capacity(4);
    for _ in 0..4 {
        let mut res: Option<ID3D12Resource> = None;
        // SAFETY: valid device and texture desc.
        if let Err(e) = unsafe {
            host.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                None,
                &mut res,
            )
        } {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    error = %e,
                    width = w,
                    height = h,
                    format = format.0,
                    "reflex 2 frame warp: failed to create UAV output texture (said once)"
                );
            }
            return None;
        }
        outs.push(res?);
    }
    let outputs: [ID3D12Resource; 4] = outs.try_into().ok()?;

    let _guard = crate::dlss::lock();
    let mut params = std::ptr::null_mut();
    // SAFETY: NGX parameter allocation.
    let rc = unsafe { (ngx.allocate)(&mut params) };
    if rc != 1 || params.is_null() {
        tracing::warn!(result = format_args!("{rc:#x}"), "reflex 2 frame warp: NGX AllocateParameters failed");
        return None;
    }
    let map = crate::dlss::Map { params, layout: ngx.layout };
    map.set_u32(c"Latewarp.Output.Width", w);
    map.set_u32(c"Latewarp.Output.Height", h);

    let mut handle = std::ptr::null_mut();
    // SAFETY: open command list, valid parameter map.
    let rc = unsafe { (ngx.create)(list.as_raw(), NGX_FEATURE_LATEWARP, params, &mut handle) };
    if rc != 1 || handle.is_null() {
        // SAFETY: clean up allocated parameter map on failure.
        unsafe { (ngx.destroy)(params) };
        tracing::warn!(
            result = format_args!("{rc:#x}"),
            width = w,
            height = h,
            format = format.0,
            "reflex 2 frame warp: NGX CreateFeature(Latewarp) failed"
        );
        return None;
    }
    tracing::info!(
        width = w,
        height = h,
        format = format.0,
        "reflex 2 frame warp: created NGX Latewarp feature"
    );
    Some(State {
        size,
        format,
        feature: Arc::new(LatewarpFeature { handle: handle as usize, params: params as usize }),
        outputs,
    })
}

fn maybe_report_stats() {
    let mut last = LAST_REPORT.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if last.is_some_and(|t| now.duration_since(t) < Duration::from_secs(10)) {
        return;
    }
    let first = last.is_none();
    *last = Some(now);
    drop(last);
    if first {
        return;
    }
    let warped = STAT_WARPED.swap(0, Ordering::Relaxed);
    let subframe = STAT_SUBFRAME.swap(0, Ordering::Relaxed);
    let latched = STAT_LATCHED.swap(0, Ordering::Relaxed);
    let stale_rejected = STAT_STALE_REJECTED.swap(0, Ordering::Relaxed);
    let same_cam = STAT_SAME_CAM.swap(0, Ordering::Relaxed);
    let no_inputs = STAT_NO_INPUTS.swap(0, Ordering::Relaxed);
    let skipped_cut = STAT_SKIPPED_CUT.swap(0, Ordering::Relaxed);
    let with_hudless = STAT_WITH_HUDLESS.swap(0, Ordering::Relaxed);
    let failed = STAT_FAILED.swap(0, Ordering::Relaxed);
    let max_angle_deg = STAT_MAX_ANGLE_MDEG.swap(0, Ordering::Relaxed) as f32 / 1000.0;
    tracing::info!(
        warped,
        subframe,
        latched,
        stale_rejected,
        same_cam,
        no_inputs,
        skipped_cut,
        with_hudless,
        failed,
        max_angle_deg = format_args!("{max_angle_deg:.3}"),
        "reflex 2 frame warp: last 10s"
    );
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(test)]
#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let len = dot3(v, v).sqrt();
    if len > 1e-12 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Validates and parses a Clancy right-handed title `Camera` (`[right, up, back, at]`,
/// looking down `-Z`) into a left-handed orthonormal basis `[right, up, fwd]`,
/// position, vertical FOV (radians), and LH `viewToClip` matrix.
fn parse_camera(
    cam: &Camera,
    dispatch_check: Option<([f32; 2], f32)>,
    depth_inverted: bool,
) -> Option<ParsedCamera> {
    let m = cam.matrix;
    let axis = |i: usize| [f64::from(m[i][0]), f64::from(m[i][1]), f64::from(m[i][2])];
    let (right, up, back, at) = (axis(0), axis(1), axis(2), axis(3));
    if ![right, up, back, at].iter().flatten().all(|v| v.is_finite()) {
        return None;
    }
    let unit = |a: [f64; 3]| (dot3(a, a) - 1.0).abs() < 0.02;
    let ortho = |a: [f64; 3], b: [f64; 3]| dot3(a, b).abs() < 0.02;
    if !(unit(right) && unit(up) && unit(back) && ortho(right, up) && ortho(up, back) && ortho(back, right)) {
        return None;
    }

    const FAR_LIMIT: f64 = 1e30;
    let near = f64::from(cam.near.min(cam.far));
    let far = f64::from(cam.near.max(cam.far));
    let fov = f64::from(cam.fov_degrees).to_radians();
    let aspect = f64::from(cam.aspect);
    if !(near > 0.0 && far > near && fov > 0.01 && fov < 3.1 && aspect > 0.1 && aspect < 10.0) {
        return None;
    }
    if let Some((planes, dispatch_fov)) = dispatch_check {
        let least = f64::from(planes[0].min(planes[1]));
        let most = f64::from(planes[0].max(planes[1]));
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-3 * a.abs().max(b.abs());
        if !(close(near, least) && close(far, most) && close(fov, f64::from(dispatch_fov))) {
            return None;
        }
    }

    let fwd = [-back[0], -back[1], -back[2]];
    let sy = 1.0 / (fov * 0.5).tan();
    let sx = sy / aspect;
    let (a, b) = match (far >= FAR_LIMIT || !far.is_finite(), depth_inverted) {
        (false, false) => (far / (far - near), -near * far / (far - near)),
        (false, true) => (-near / (far - near), near * far / (far - near)),
        (true, false) => (1.0, -near),
        (true, true) => (0.0, near),
    };
    let proj = [
        [sx as f32, 0.0, 0.0, 0.0],
        [0.0, sy as f32, 0.0, 0.0],
        [0.0, 0.0, a as f32, 1.0],
        [0.0, 0.0, b as f32, 0.0],
    ];
    if !proj.iter().flatten().all(|v| v.is_finite()) {
        return None;
    }
    Some(ParsedCamera { basis: [right, up, fwd], pos: at, fov, proj })
}

/// Builds a left-handed row-vector `worldToView` matrix (`+X` right, `+Y` up, `+Z` forward).
fn build_lh_view(basis: Basis, pos: [f64; 3]) -> [[f32; 4]; 4] {
    let [right, up, fwd] = basis;
    [
        [right[0] as f32, up[0] as f32, fwd[0] as f32, 0.0],
        [right[1] as f32, up[1] as f32, fwd[1] as f32, 0.0],
        [right[2] as f32, up[2] as f32, fwd[2] as f32, 0.0],
        [-dot3(pos, right) as f32, -dot3(pos, up) as f32, -dot3(pos, fwd) as f32, 1.0],
    ]
}

/// Geodesic rotation angle (radians) between two orthonormal 3x3 bases `A` and `B`.
fn basis_angle(a: Basis, b: Basis) -> f64 {
    // trace(A * B^T) = sum_i dot(a[i], b[i]) = 1 + 2 cos(theta)
    let trace = dot3(a[0], b[0]) + dot3(a[1], b[1]) + dot3(a[2], b[2]);
    let cos_theta = ((trace - 1.0) * 0.5).clamp(-1.0, 1.0);
    cos_theta.acos()
}

/// Linearly blends and Gram-Schmidt orthonormalizes two close orthonormal bases
/// (`t` in `0..=1`), preserving exact handedness for both RAGE's Z-up (`det = -1`)
/// and standard LH (`det = +1`) bases.
fn slerp_basis(a: Basis, b: Basis, t: f64) -> Basis {
    let lerp = |u: [f64; 3], v: [f64; 3]| [
        u[0] + (v[0] - u[0]) * t,
        u[1] + (v[1] - u[1]) * t,
        u[2] + (v[2] - u[2]) * t,
    ];
    let fwd = normalize3(lerp(a[2], b[2]));
    let r_raw = lerp(a[0], b[0]);
    let rf = dot3(r_raw, fwd);
    let right = normalize3([r_raw[0] - fwd[0] * rf, r_raw[1] - fwd[1] * rf, r_raw[2] - fwd[2] * rf]);
    let u_raw = lerp(a[1], b[1]);
    let uf = dot3(u_raw, fwd);
    let ur = dot3(u_raw, right);
    let up = normalize3([
        u_raw[0] - fwd[0] * uf - right[0] * ur,
        u_raw[1] - fwd[1] * uf - right[1] * ur,
        u_raw[2] - fwd[2] * uf - right[2] * ur,
    ]);
    [right, up, fwd]
}

/// Applies RAGE's `(dHeading, dPitch)` look delta (radians) to a camera basis
/// `[right, up, fwd]`:
/// - `d_heading`: right-handed rotation around world `+Z` when upright (`up[2] > 0.5`),
///   matching RAGE's Z-up spherical look camera (`d_heading < 0` turns right, zero horizon roll).
///   Falls back to local `up` yaw when inverted/steeply rolled.
/// - `d_pitch`: local pitch around `right` (`d_pitch > 0` tilts `fwd` toward `up`),
///   clamped to keep `|fwd[2]| <= 0.985` (~80°) so zenith/nadir never flips.
fn apply_heading_pitch(basis: Basis, d_heading: f64, d_pitch: f64) -> Basis {
    let [mut right, mut up, mut fwd] = basis;

    // 1. Heading (yaw)
    if d_heading.abs() > 1e-9 {
        if up[2] > 0.5 {
            // World +Z rotation (zero horizon roll).
            let (s, c) = d_heading.sin_cos();
            let rot_z = |v: [f64; 3]| [v[0] * c - v[1] * s, v[0] * s + v[1] * c, v[2]];
            right = rot_z(right);
            up = rot_z(up);
            fwd = rot_z(fwd);
        } else {
            // Local up yaw: negative d_heading turns fwd toward +right.
            let yaw_right = -d_heading;
            let (s, c) = yaw_right.sin_cos();
            let new_fwd = [
                fwd[0] * c + right[0] * s,
                fwd[1] * c + right[1] * s,
                fwd[2] * c + right[2] * s,
            ];
            let new_right = [
                right[0] * c - fwd[0] * s,
                right[1] * c - fwd[1] * s,
                right[2] * c - fwd[2] * s,
            ];
            fwd = normalize3(new_fwd);
            right = normalize3(new_right);
        }
    }

    // 2. Pitch around local `right` (`d_pitch > 0` tilts `fwd` toward `+up`).
    if d_pitch.abs() > 1e-9 {
        let (s, c) = d_pitch.sin_cos();
        let cand_fwd = [
            fwd[0] * c + up[0] * s,
            fwd[1] * c + up[1] * s,
            fwd[2] * c + up[2] * s,
        ];
        // Avoid flipping over the vertical pole when upright.
        if up[2] <= 0.5 || cand_fwd[2].abs() <= 0.985 || cand_fwd[2].abs() < fwd[2].abs() {
            let cand_up = [
                up[0] * c - fwd[0] * s,
                up[1] * c - fwd[1] * s,
                up[2] * c - fwd[2] * s,
            ];
            fwd = normalize3(cand_fwd);
            up = normalize3(cand_up);
        }
    }

    [right, up, fwd]
}

/// True if `cur` lies along or slightly behind `prev_disp` relative to `prev_render`,
/// meaning displaying `cur` would regress backwards compared to `prev_disp`.
fn is_between_or_behind(prev_render_fwd: [f64; 3], cur_fwd: [f64; 3], prev_disp_fwd: [f64; 3]) -> bool {
    let pan = [
        prev_disp_fwd[0] - prev_render_fwd[0],
        prev_disp_fwd[1] - prev_render_fwd[1],
        prev_disp_fwd[2] - prev_render_fwd[2],
    ];
    let pan_sq = dot3(pan, pan);
    if pan_sq < 1e-10 {
        return false;
    }
    let cur_delta = [
        cur_fwd[0] - prev_render_fwd[0],
        cur_fwd[1] - prev_render_fwd[1],
        cur_fwd[2] - prev_render_fwd[2],
    ];
    let progress = dot3(cur_delta, pan) / pan_sq;
    // `progress < 0.99` means `cur` has not yet reached `prev_disp`; `progress > -0.25`
    // ensures we don't latch if the camera actually reversed far past `prev_render`.
    (-0.25..0.99).contains(&progress)
}

/// True if `target` moved forward from `prev_render` along the active pan direction
/// yet still sits strictly behind `prev_disp` (e.g. due to minor viewport timing jitter).
fn is_strictly_behind_on_pan(
    prev_render_fwd: [f64; 3],
    cur_render_fwd: [f64; 3],
    target_fwd: [f64; 3],
    prev_disp_fwd: [f64; 3],
) -> bool {
    let pan = [
        prev_disp_fwd[0] - prev_render_fwd[0],
        prev_disp_fwd[1] - prev_render_fwd[1],
        prev_disp_fwd[2] - prev_render_fwd[2],
    ];
    let pan_sq = dot3(pan, pan);
    if pan_sq < 1e-10 {
        return false;
    }
    let render_prog = dot3(
        [
            cur_render_fwd[0] - prev_render_fwd[0],
            cur_render_fwd[1] - prev_render_fwd[1],
            cur_render_fwd[2] - prev_render_fwd[2],
        ],
        pan,
    ) / pan_sq;
    let target_prog = dot3(
        [
            target_fwd[0] - prev_render_fwd[0],
            target_fwd[1] - prev_render_fwd[1],
            target_fwd[2] - prev_render_fwd[2],
        ],
        pan,
    ) / pan_sq;
    // Only clamp if the rendered stream itself is still advancing in the same direction
    // (`render_prog > 0.05`) and `target` falls strictly between `cur_render` and `prev_disp`.
    render_prog > 0.05 && target_prog >= render_prog - 0.05 && target_prog < 0.98
}

/// Detects discontinuous camera cuts (teleports, huge rotation jumps, or abrupt FOV changes).
fn is_camera_cut(
    prev_pos: [f64; 3],
    cur_pos: [f64; 3],
    prev_fwd: [f64; 3],
    cur_fwd: [f64; 3],
    prev_fov: f64,
    cur_fov: f64,
) -> bool {
    let dx = cur_pos[0] - prev_pos[0];
    let dy = cur_pos[1] - prev_pos[1];
    let dz = cur_pos[2] - prev_pos[2];
    if dx * dx + dy * dy + dz * dz > 25.0 * 25.0 {
        return true;
    }
    let cos_angle = dot3(prev_fwd, cur_fwd);
    if cos_angle < 0.707 {
        return true;
    }
    (cur_fov - prev_fov).abs() > 0.25 * prev_fov
}

/// Applies an extra yaw rotation in LH view space (`view * rot_y(radians)`),
/// used only when `CLANCY_REFLEX_WARP_TEST_YAW` is set for diagnostics.
fn apply_yaw_lh(view: &[[f32; 4]; 4], radians: f32) -> [[f32; 4]; 4] {
    let (s, c) = radians.sin_cos();
    let rot: [[f32; 4]; 4] = [
        [c, 0.0, s, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [-s, 0.0, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let mut out = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = (0..4).map(|k| view[i][k] * rot[k][j]).sum();
        }
    }
    out
}

fn matrices_close(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> bool {
    a.iter()
        .flatten()
        .zip(b.iter().flatten())
        .all(|(x, y)| (x - y).abs() <= 1e-6 * x.abs().max(y.abs()).max(1.0))
}

fn transition(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: caller executes ResourceBarrier immediately while `resource` is alive.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    fn yaw_basis_lh(deg: f64) -> Basis {
        let (s, c) = deg.to_radians().sin_cos();
        // Yaw right by `deg` around +Y in LH (+Z forward): right=(c,0,-s), up=(0,1,0), fwd=(s,0,c)
        [[c, 0.0, -s], [0.0, 1.0, 0.0], [s, 0.0, c]]
    }

    #[test]
    fn env_parsing_defaults_off_and_clamps_yaw_and_max_deg() {
        assert!(!parse_bool_env(None));
        assert!(!parse_bool_env(Some("")));
        assert!(!parse_bool_env(Some("0")));
        assert!(!parse_bool_env(Some("false")));
        assert!(parse_bool_env(Some("1")));
        assert!(parse_bool_env(Some("TRUE")));
        assert!(parse_bool_env(Some("on")));

        assert_eq!(parse_test_yaw(None), 0.0);
        assert_eq!(parse_test_yaw(Some("bad")), 0.0);
        assert_eq!(parse_test_yaw(Some("5.5")), 5.5);
        assert_eq!(parse_test_yaw(Some("99.0")), 30.0);
        assert_eq!(parse_test_yaw(Some("-99.0")), -30.0);

        assert_eq!(parse_max_warp_deg(None), f64::from(DEFAULT_MAX_WARP_DEG));
        assert_eq!(parse_max_warp_deg(Some("10")), 10.0);
        assert_eq!(parse_max_warp_deg(Some("0.1")), 0.5);
        assert_eq!(parse_max_warp_deg(Some("90")), 30.0);

        assert!(parse_subframe_env(None));
        assert!(parse_subframe_env(Some("")));
        assert!(parse_subframe_env(Some("1")));
        assert!(!parse_subframe_env(Some("0")));
        assert!(!parse_subframe_env(Some("off")));
    }

    #[test]
    fn lh_camera_converts_right_handed_basis_and_depth_correctly() {
        // Camera at (10, 2, 5) looking down -Z (standard RH identity orientation: back = +Z).
        let cam = Camera {
            matrix: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [10.0, 2.0, 5.0, 1.0],
            ],
            near: 0.2,
            far: 1000.0,
            fov_degrees: 60.0,
            aspect: 16.0 / 9.0,
        };
        let parsed = parse_camera(&cam, Some(([1000.0, 0.2], 60.0_f32.to_radians())), true).unwrap();
        let view = build_lh_view(parsed.basis, parsed.pos);
        assert_eq!(parsed.basis[2], [0.0, 0.0, -1.0]);
        assert_eq!(parsed.pos, [10.0, 2.0, 5.0]);
        // World point 10 units in front of camera is (10, 2, -5) -> LH view space (0, 0, +10).
        let p = [10.0f32, 2.0, -5.0, 1.0];
        let mut v = [0.0f32; 4];
        for j in 0..4 {
            v[j] = (0..4).map(|i| p[i] * view[i][j]).sum();
        }
        assert!(v[0].abs() < 1e-5 && v[1].abs() < 1e-5 && (v[2] - 10.0).abs() < 1e-5);
        // Inverted depth at near=0.2 -> 1.0, at far=1000.0 -> 0.0.
        let z_near = parsed.proj[2][2] + parsed.proj[3][2] / 0.2;
        let z_far = parsed.proj[2][2] + parsed.proj[3][2] / 1000.0;
        assert!((z_near - 1.0).abs() < 1e-5);
        assert!(z_far.abs() < 1e-5);
        assert_eq!(parsed.proj[2][3], 1.0);
    }

    #[test]
    fn camera_cut_detector_catches_teleports_and_large_rotations() {
        assert!(!is_camera_cut([0.0; 3], [0.5, 0.0, 0.0], [0.0, 0.0, 1.0], [0.1, 0.0, 0.995], 1.0, 1.0));
        assert!(is_camera_cut([0.0; 3], [50.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 1.0, 1.0));
        assert!(is_camera_cut([0.0; 3], [0.0; 3], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0], 1.0, 1.0));
        assert!(is_camera_cut([0.0; 3], [0.0; 3], [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 1.0, 1.5));
    }

    #[test]
    fn monotonic_latch_prevents_snap_back_and_rejects_stale_slot() {
        let mut hist = None;
        let max_rad = 6.0_f64.to_radians();

        // Frame 1: rendered=0°, latest=3° -> warps to 3°.
        let (t1, s1, stale1, sub1) = resolve_target_basis(
            &mut hist,
            yaw_basis_lh(0.0),
            [0.0; 3],
            1.0,
            Some((yaw_basis_lh(3.0), [0.0; 3], 1.0)),
            None,
            max_rad,
        );
        assert_eq!(s1, TargetSource::Fresh);
        assert!(!stale1);
        assert!(!sub1);
        assert!((basis_angle(yaw_basis_lh(0.0), t1).to_degrees() - 3.0).abs() < 1e-3);

        // Frame 2: rendered=2°, latest=2° (update thread hasn't ticked yet!)
        // Must latch at 3° instead of snapping backwards to 2°!
        let (t2, s2, stale2, _) = resolve_target_basis(
            &mut hist,
            yaw_basis_lh(2.0),
            [0.0; 3],
            1.0,
            Some((yaw_basis_lh(2.0), [0.0; 3], 1.0)),
            None,
            max_rad,
        );
        assert_eq!(s2, TargetSource::Latched);
        assert!(!stale2);
        assert!(basis_angle(yaw_basis_lh(3.0), t2).to_degrees() < 1e-3);

        // Frame 3: rendered=3°, latest=2° (stale swapped slot holding frame 2's rendered cam!)
        // Must reject stale slot and NOT warp backwards to 2°!
        let (t3, s3, stale3, _) = resolve_target_basis(
            &mut hist,
            yaw_basis_lh(3.0),
            [0.0; 3],
            1.0,
            Some((yaw_basis_lh(2.0), [0.0; 3], 1.0)),
            None,
            max_rad,
        );
        assert!(stale3);
        assert_eq!(s3, TargetSource::Rendered);
        assert!(basis_angle(yaw_basis_lh(3.0), t3).to_degrees() < 1e-3);

        // Frame 4: user actually reverses direction (rendered=3°, latest=1°) -> immediately tracks!
        let (t4, s4, stale4, _) = resolve_target_basis(
            &mut hist,
            yaw_basis_lh(3.0),
            [0.0; 3],
            1.0,
            Some((yaw_basis_lh(1.0), [0.0; 3], 1.0)),
            None,
            max_rad,
        );
        assert!(!stale4);
        assert_eq!(s4, TargetSource::Fresh);
        assert!(basis_angle(yaw_basis_lh(1.0), t4).to_degrees() < 1e-3);

        // Frame 5: huge 15° jump -> smoothly slerp-clamped to 6°!
        let (t5, s5, _, _) = resolve_target_basis(
            &mut hist,
            yaw_basis_lh(1.0),
            [0.0; 3],
            1.0,
            Some((yaw_basis_lh(16.0), [0.0; 3], 1.0)),
            None,
            max_rad,
        );
        assert_eq!(s5, TargetSource::Fresh);
        assert!((basis_angle(yaw_basis_lh(1.0), t5).to_degrees() - 6.0).abs() < 0.05);
    }

    #[test]
    fn heading_pitch_and_slerp_preserve_rage_z_up_handedness() {
        // RAGE Z-up camera facing North (+Y): right=+X, up=+Z, fwd=+Y (det = -1).
        let north: Basis = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]];
        let det = |b: Basis| dot3(b[0], cross3(b[1], b[2]));
        assert!((det(north) - (-1.0)).abs() < 1e-9);

        // Mouse right (+dx) -> negative dHeading -> fwd turns toward East (+X), zero roll (up stays +Z).
        let right_5 = apply_heading_pitch(north, (-5.0_f64).to_radians(), 0.0);
        assert!(right_5[2][0] > 0.08 && right_5[2][1] > 0.99 && right_5[2][2].abs() < 1e-9);
        assert!((right_5[1][2] - 1.0).abs() < 1e-9);
        assert!((det(right_5) - (-1.0)).abs() < 1e-6);
        assert!((basis_angle(north, right_5).to_degrees() - 5.0).abs() < 1e-4);

        // Mouse up (-dy) -> positive dPitch -> fwd tilts toward +Z (up), right stays East.
        let up_4 = apply_heading_pitch(north, 0.0, 4.0_f64.to_radians());
        assert!(up_4[2][2] > 0.06 && up_4[2][1] > 0.99);
        assert!((up_4[0][0] - 1.0).abs() < 1e-9);
        assert!((det(up_4) - (-1.0)).abs() < 1e-6);

        // Slerp-clamp on RAGE Z-up basis (det = -1) must preserve det = -1 and right direction!
        let right_12 = apply_heading_pitch(north, (-12.0_f64).to_radians(), 0.0);
        let half = slerp_basis(north, right_12, 0.5);
        assert!((det(half) - (-1.0)).abs() < 1e-6, "slerp flipped Z-up handedness: det={}", det(half));
        assert!(half[0][0] > 0.9, "slerp flipped right axis: {:?}", half[0]);
        assert!((basis_angle(north, half).to_degrees() - 6.0).abs() < 0.05);

        // Sub-frame input still warps when `v.index[0]` matches `rendered` (Reflex 1 GPU-bound).
        let mut hist = None;
        let (target, src, stale, sub) = resolve_target_basis(
            &mut hist,
            north,
            [0.0; 3],
            1.0,
            Some((north, [0.0; 3], 1.0)),
            Some(((-1.5_f64).to_radians(), 0.0)),
            6.0_f64.to_radians(),
        );
        assert_eq!(src, TargetSource::Fresh);
        assert!(!stale);
        assert!(sub);
        assert!(target[2][0] > 0.02);
        assert!((basis_angle(north, target).to_degrees() - 1.5).abs() < 1e-3);
    }

    #[test]
    #[ignore = "hardware smoke test: requires CLANCY_LATEWARP_SMOKE_DIR with local nvngx_latewarp.dll"]
    fn ngx_latewarp_hardware_smoke_test() {
        let dir = std::env::var("CLANCY_LATEWARP_SMOKE_DIR").expect("set CLANCY_LATEWARP_SMOKE_DIR");
        let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.unwrap();
        let adapter: IDXGIAdapter1 =
            unsafe { factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) }.unwrap();
        let desc = unsafe { adapter.GetDesc1() }.unwrap();
        let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_owned();
        eprintln!("Adapter: {name}");

        let mut dev: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut dev) }.unwrap();
        let device = dev.unwrap();

        let ngx = crate::dlss::init_ngx_for_test(&device, &dir).expect("NGX init");
        let mut caps = std::ptr::null_mut();
        let rc = unsafe { (ngx.capability)(&mut caps) };
        assert_eq!(rc, 1, "GetCapabilityParameters failed: {rc:#x}");
        let cap_map = crate::dlss::Map { params: caps, layout: ngx.layout };
        let avail = cap_map.get_i32(c"Latewarp.Available");
        let old_drv = cap_map.get_i32(c"Latewarp.NeedsUpdatedDriver");
        let min_maj = cap_map.get_u32(c"Latewarp.MinDriverVersionMajor");
        let min_min = cap_map.get_u32(c"Latewarp.MinDriverVersionMinor");
        let init_rc = cap_map.get_i32(c"Latewarp.FeatureInitResult");
        unsafe { (ngx.destroy)(caps) };
        eprintln!(
            "NGX Latewarp caps: Available={avail:?} NeedsUpdatedDriver={old_drv:?} MinDriver={min_maj:?}.{min_min:?} FeatureInitResult={init_rc:?}"
        );
        assert_eq!(old_drv, Some(0), "Driver update required!");
        assert_eq!(avail, Some(1), "Latewarp.Available != 1");

        // Test all three Clancy swap-chain formats (SDR RGBA8, 10-bit R10G10B10A2, HDR RGBA16F),
        // with MotionVectors = null (rotation-only!), render-resolution Depth (340x170 -> 512x256),
        // TWO depths (near foreground stripe at d=0.5 like Lucia AND far background stripe at d=0.05)
        // confirming both shift identically with zero foreground tearing, plus baked UI preservation.
        let (w, h) = (512u32, 256u32);
        let (rw, rh) = (340u32, 170u32);
        let qdesc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() };
        let queue: ID3D12CommandQueue = unsafe { device.CreateCommandQueue(&qdesc) }.unwrap();
        let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
        let event = unsafe { CreateEventW(None, false, false, None) }.unwrap();
        let mut fence_val = 0u64;

        let make_tex = |tw: u32, th: u32, fmt: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS, init: D3D12_RESOURCE_STATES| -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let rdesc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(tw),
                Height: th,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: fmt,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: flags,
                ..Default::default()
            };
            let mut res: Option<ID3D12Resource> = None;
            unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &rdesc, init, None, &mut res) }.unwrap();
            res.unwrap()
        };
        let make_buf = |size: u64, heap_type: D3D12_HEAP_TYPE, init: D3D12_RESOURCE_STATES| -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
            let rdesc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let mut res: Option<ID3D12Resource> = None;
            unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &rdesc, init, None, &mut res) }.unwrap();
            res.unwrap()
        };

        let formats = [
            ("R8G8B8A8_UNORM", DXGI_FORMAT_R8G8B8A8_UNORM, 4usize),
            ("R10G10B10A2_UNORM", DXGI_FORMAT_R10G10B10A2_UNORM, 4usize),
            ("R16G16B16A16_FLOAT", DXGI_FORMAT_R16G16B16A16_FLOAT, 8usize),
        ];

        for (label, fmt, bpp) in formats {
            let alloc: ID3D12CommandAllocator = unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.unwrap();
            let list: ID3D12GraphicsCommandList =
                unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None) }.unwrap();

            let output = make_tex(w, h, fmt, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            let hudless = make_tex(w, h, fmt, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
            let backbuf = make_tex(w, h, fmt, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
            let depth = make_tex(rw, rh, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);

            let color_pitch = ((w as usize * bpp + 255) & !255) as usize;
            let depth_pitch = ((rw as usize * 4 + 255) & !255) as usize;
            let up_hud = make_buf((color_pitch * h as usize) as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
            let up_bb = make_buf((color_pitch * h as usize) as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
            let up_depth = make_buf((depth_pitch * rh as usize) as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
            let readback = make_buf((color_pitch * h as usize) as u64, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);

            let write_pixel = |buf: &mut [u8], o: usize, white: bool| {
                if fmt == DXGI_FORMAT_R8G8B8A8_UNORM {
                    buf[o..o + 4].copy_from_slice(if white { &[255, 255, 255, 255] } else { &[255, 0, 0, 255] });
                } else if fmt == DXGI_FORMAT_R10G10B10A2_UNORM {
                    let v: u32 = if white { 0xFFFF_FFFF } else { 0xC000_03FF };
                    buf[o..o + 4].copy_from_slice(&v.to_le_bytes());
                } else {
                    let px: [u16; 4] = if white { [0x3C00, 0x3C00, 0x3C00, 0x3C00] } else { [0x3C00, 0, 0, 0x3C00] };
                    for (k, c) in px.iter().enumerate() {
                        buf[o + k * 2..o + k * 2 + 2].copy_from_slice(&c.to_le_bytes());
                    }
                }
            };
            unsafe {
                let mut p = std::ptr::null_mut();
                up_hud.Map(0, None, Some(&mut p)).unwrap();
                let s_hud = std::slice::from_raw_parts_mut(p as *mut u8, color_pitch * h as usize);
                s_hud.fill(0);
                // White vertical stripe across both top half (far depth 0.05) and bottom half (near depth 0.5)
                for y in 0..h as usize {
                    for x in (w as usize / 2 - 4)..(w as usize / 2 + 4) {
                        write_pixel(s_hud, y * color_pitch + x * bpp, true);
                    }
                }
                let mut p2 = std::ptr::null_mut();
                up_bb.Map(0, None, Some(&mut p2)).unwrap();
                let s_bb = std::slice::from_raw_parts_mut(p2 as *mut u8, color_pitch * h as usize);
                s_bb.copy_from_slice(s_hud);
                for y in 120..136usize {
                    for x in 60..76usize {
                        write_pixel(s_bb, y * color_pitch + x * bpp, false);
                    }
                }
                up_hud.Unmap(0, None);
                up_bb.Unmap(0, None);

                let mut dp = std::ptr::null_mut();
                up_depth.Map(0, None, Some(&mut dp)).unwrap();
                let dslice = std::slice::from_raw_parts_mut(dp as *mut u8, depth_pitch * rh as usize);
                let d_far = 0.05_f32.to_le_bytes();
                let d_near = 0.5_f32.to_le_bytes();
                for y in 0..rh as usize {
                    let dval = if y < rh as usize / 2 { d_far } else { d_near };
                    for x in 0..rw as usize {
                        dslice[y * depth_pitch + x * 4..y * depth_pitch + x * 4 + 4].copy_from_slice(&dval);
                    }
                }
                up_depth.Unmap(0, None);
            }

            let copy_tex = |dst: &ID3D12Resource, src: &ID3D12Resource, tw: u32, th: u32, tfmt: DXGI_FORMAT, pitch: usize| {
                let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: unsafe { std::mem::transmute_copy(dst) },
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: unsafe { std::mem::transmute_copy(src) },
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: tfmt, Width: tw, Height: th, Depth: 1, RowPitch: pitch as u32 },
                        },
                    },
                };
                unsafe { list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None) };
                std::mem::forget(dst_loc);
                std::mem::forget(src_loc);
            };

            copy_tex(&hudless, &up_hud, w, h, fmt, color_pitch);
            copy_tex(&backbuf, &up_bb, w, h, fmt, color_pitch);
            copy_tex(&depth, &up_depth, rw, rh, DXGI_FORMAT_R32_FLOAT, depth_pitch);
            unsafe {
                list.ResourceBarrier(&[
                    transition(&hudless, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                    transition(&backbuf, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                    transition(&depth, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                ]);
            }

            let mut params = std::ptr::null_mut();
            assert_eq!(unsafe { (ngx.allocate)(&mut params) }, 1);
            let map = crate::dlss::Map { params, layout: ngx.layout };
            map.set_u32(c"Latewarp.Output.Width", w);
            map.set_u32(c"Latewarp.Output.Height", h);

            let mut handle = std::ptr::null_mut();
            let rc = unsafe { (ngx.create)(list.as_raw(), NGX_FEATURE_LATEWARP, params, &mut handle) };
            assert_eq!(rc, 1, "{label}: CreateFeature(Latewarp) failed: {rc:#x}");

            let aspect = w as f32 / h as f32;
            let fy = 1.0 / (0.5_f32).tan();
            let fx = fy / aspect;
            let proj: [[f32; 4]; 4] = [[fx, 0.0, 0.0, 0.0], [0.0, fy, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.1, 0.0]];
            let id: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
            let rot = apply_yaw_lh(&id, 5.0_f32.to_radians());

            map.set_resource(c"Output", output.as_raw());
            map.set_resource(c"Latewarp.HudlessColor", hudless.as_raw());
            map.set_resource(c"Latewarp.Backbuffer", backbuf.as_raw());
            map.set_resource(c"Depth", depth.as_raw());
            map.set_resource(c"MotionVectors", std::ptr::null_mut());
            map.set_u32(c"Latewarp.Output.Subrect.Width", w);
            map.set_u32(c"Latewarp.Output.Subrect.Height", h);
            map.set_u32(c"Latewarp.HudlessColor.Subrect.Width", w);
            map.set_u32(c"Latewarp.HudlessColor.Subrect.Height", h);
            map.set_u32(c"Latewarp.Backbuffer.Subrect.Width", w);
            map.set_u32(c"Latewarp.Backbuffer.Subrect.Height", h);
            map.set_u32(c"Latewarp.Depth.Subrect.Width", rw);
            map.set_u32(c"Latewarp.Depth.Subrect.Height", rh);
            map.set_i32(c"Latewarp.DepthInverted", 1);
            map.set_i32(c"Latewarp.IsRenderedFrame", 0);
            map.set_u32(c"Latewarp.FrameID", 1);
            map.set_u32(c"Latewarp.UsePremultiplyUIAlpha", 0);
            map.set_f32(c"Jitter.Offset.X", 0.0);
            map.set_f32(c"Jitter.Offset.Y", 0.0);
            map.set_pointer(c"Latewarp.WorldToViewMatrix", (&raw const rot).cast::<c_void>());
            map.set_pointer(c"Latewarp.ViewToClipMatrix", (&raw const proj).cast::<c_void>());
            map.set_pointer(c"Latewarp.PrevRenderedWorldToViewMatrix", (&raw const id).cast::<c_void>());
            map.set_pointer(c"Latewarp.PrevRenderedViewToClipMatrix", (&raw const proj).cast::<c_void>());

            let rc = unsafe { (ngx.evaluate)(list.as_raw(), handle, params, std::ptr::null()) };
            assert_eq!(rc, 1, "{label}: EvaluateFeature(Latewarp) failed: {rc:#x}");

            unsafe {
                list.ResourceBarrier(&[transition(
                    &output,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
            }
            let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: unsafe { std::mem::transmute_copy(&output) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: unsafe { std::mem::transmute_copy(&readback) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: fmt, Width: w, Height: h, Depth: 1, RowPitch: color_pitch as u32 },
                    },
                },
            };
            unsafe { list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None) };
            std::mem::forget(src_loc);
            std::mem::forget(dst_loc);
            unsafe { list.Close() }.unwrap();

            fence_val += 1;
            crate::residency::gate(&queue);
            unsafe { queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]) };
            unsafe { queue.Signal(&fence, fence_val) }.unwrap();
            unsafe { fence.SetEventOnCompletion(fence_val, event) }.unwrap();
            unsafe { WaitForSingleObject(event, INFINITE) };
            unsafe { device.GetDeviceRemovedReason() }.expect("GPU device removed");

            let read_rg = |buf: &[u8], o: usize| -> (f32, f32) {
                if fmt == DXGI_FORMAT_R8G8B8A8_UNORM {
                    (buf[o] as f32 / 255.0, buf[o + 1] as f32 / 255.0)
                } else if fmt == DXGI_FORMAT_R10G10B10A2_UNORM {
                    let v = u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
                    ((v & 0x3FF) as f32 / 1023.0, ((v >> 10) & 0x3FF) as f32 / 1023.0)
                } else {
                    let r = u16::from_le_bytes(buf[o..o + 2].try_into().unwrap());
                    let g = u16::from_le_bytes(buf[o + 2..o + 4].try_into().unwrap());
                    (if r >= 0x3800 { 1.0 } else { 0.0 }, if g >= 0x3800 { 1.0 } else { 0.0 })
                }
            };
            let mut far_xs = Vec::new();
            let mut near_xs = Vec::new();
            let mut ui_red_xs = Vec::new();
            unsafe {
                let mut p = std::ptr::null_mut();
                readback.Map(0, None, Some(&mut p)).unwrap();
                let slice = std::slice::from_raw_parts(p as *const u8, color_pitch * h as usize);
                for x in 0..w as usize {
                    let (r_far, g_far) = read_rg(slice, 64 * color_pitch + x * bpp);
                    if r_far > 0.5 && g_far > 0.5 {
                        far_xs.push(x);
                    }
                    let (r_near, g_near) = read_rg(slice, 192 * color_pitch + x * bpp);
                    if r_near > 0.5 && g_near > 0.5 {
                        near_xs.push(x);
                    }
                    let (r_ui, g_ui) = read_rg(slice, 128 * color_pitch + x * bpp);
                    if r_ui > 0.5 && g_ui < 0.2 {
                        ui_red_xs.push(x);
                    }
                }
                readback.Unmap(0, None);
            }
            let far_center = far_xs.iter().sum::<usize>() / far_xs.len().max(1);
            let near_center = near_xs.iter().sum::<usize>() / near_xs.len().max(1);
            let ui_center = ui_red_xs.iter().sum::<usize>() / ui_red_xs.len().max(1);
            eprintln!(
                "[{label}] far(d=0.05) 256 -> {far_center}, near(d=0.5) 256 -> {near_center}, baked UI 68 -> {ui_center}"
            );
            assert!(!far_xs.is_empty() && !near_xs.is_empty());
            assert_eq!(far_center, near_center, "{label}: near and far depths tore apart!");
            assert_ne!(far_center, w as usize / 2);
            assert!((ui_center as isize - 68).abs() <= 2);

            unsafe { (ngx.release)(handle) };
            unsafe { (ngx.destroy)(params) };
        }
        eprintln!("=== ROTATION-ONLY + NULL MV + MULTI-DEPTH RIGIDITY + BAKED UI PASSED ===");
    }
}
