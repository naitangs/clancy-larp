//! HDR calibration (F10, the HDR section's "Calibrate HDR"): test patterns drawn in HDR10 over the
//! whole output, and a card at its foot with what to do, the value in nits and the keys.
//!
//! The patterns are drawn by a pixel program of their own straight into the swap chain's ten-bit
//! buffer as PQ ([`record`]), before the overlay's pictures. They are in absolute nits: what the
//! display shows of them depends on the display alone, not on the title's tone mapping nor on the
//! paper white. The card over them is an overlay picture as the menu's card is, blended at the
//! paper white (`overlay::blend`), which is what the paper white step judges.
//!
//! - Peak: a window of a tenth of the output's area at 10,000 nits (the top of PQ) on black, and
//!   a mark inside it at the value tried. A display shows everything above its own peak as its
//!   peak: the mark is seen while the value is under that and is lost once it reaches it.
//! - Paper white: a scene of middling brightness (a sky, a sun at the peak chosen, buildings with
//!   lit windows, a dark ground), the card over it as the game's interface is.
//! - Black: squares just above black ([`BLACK_STEPS`]) on black.
//!
//! What it shows is given as a [`Screen`] (texts and numbers: the menu decides, this file paints).
//! The card is painted on a thread of its own, as the menu's card is; the patterns change with it,
//! when it is handed to the overlay, so that the two never show apart (the menu's card over the
//! patterns, or this card over the game). [`retire`] keeps any card painted before from being
//! shown; the patterns stay under the last card until the middle of the output shows something
//! else ([`middle_taken`]).
//!
//! The patterns are laid out as the screen shows them: a window that stretches the swap chain's
//! buffer to another shape (`planes::aspect_viewport`) leaves their squares square.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use std::sync::mpsc::{Receiver, Sender};

use super::canvas::{Align, Canvas, Face, Type, measure};
use super::medium::{ACCENT, AMBER, LABEL, LINE, QUIET, SOFT, WHITE, ty};

/// The steps, in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Peak,
    PaperWhite,
    Black,
}

impl Step {
    pub const ALL: [Step; 3] = [Step::Peak, Step::PaperWhite, Step::Black];

    pub fn index(self) -> usize {
        match self {
            Step::Peak => 0,
            Step::PaperWhite => 1,
            Step::Black => 2,
        }
    }
}

/// The black step's squares, left to right, in nits.
pub const BLACK_STEPS: [f32; 8] = [0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0];

/// The peak step's window: the top of PQ.
pub const TOP_NITS: f32 = 10_000.0;

/// The card's words in the language shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Words {
    pub title: String,
    /// The steps' names.
    pub steps: [String; 3],
    /// What to do in this step.
    pub text: String,
    /// The value tried ("1000 nits"), or for the black step the squares' values.
    pub value: String,
    /// Lines at the right of the value: what Windows says of the display, what is kept now.
    pub facts: Vec<String>,
    /// A line over the keys (fixed by a variable, takes effect at the next start).
    pub note: Option<String>,
    /// The keys at the foot, as words and the pad's button for each: `L` (the value down and up),
    /// `X` (back to the value the step started at), `Y` (the step before), `A` (the next step, or
    /// done), `B` (cancel). A key with no word is left out.
    pub buttons: [(String, char); 5],
}

/// What the calibration shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub step: Step,
    /// The value tried, in nits: the peak, or the paper white (none in the black step).
    pub nits: f32,
    /// The peak chosen: the sun of the paper white step's scene.
    pub peak: f32,
    /// Whether the value can go down, and up.
    pub lower: bool,
    pub raise: bool,
    /// The last input came from a pad: its buttons are shown at the foot.
    pub pad: bool,
    pub words: Words,
}

/// What the mouse is over, or clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// The cross at the top right: cancels.
    Close,
    /// A step's tag, by its index.
    Step(usize),
    /// The arrow that lowers the value, and the one that raises it.
    Lower,
    Raise,
    /// A key at the foot, by its index in [`Words::buttons`].
    Button(usize),
    /// The card, on nothing of the above.
    Card,
}

// ---------------------------------------------------------------- the patterns

/// The patterns the present draws: the step, the value tried and the peak chosen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pattern {
    pub step: Step,
    pub nits: f32,
    pub peak: f32,
}

impl Pattern {
    fn of(s: &Screen) -> Pattern {
        Pattern { step: s.step, nits: s.nits, peak: s.peak }
    }
}

static PATTERN: Mutex<Option<Pattern>> = Mutex::new(None);
/// Whether [`PATTERN`] is set: read at each present while any panel shows, with no lock.
static ON: AtomicBool = AtomicBool::new(false);
/// Since when the calibration is taken off while its patterns still show (under its last card,
/// until the menu's card takes the middle).
static LEAVING: Mutex<Option<Instant>> = Mutex::new(None);
/// The longest the patterns stay after the calibration is taken off, if nothing takes the middle.
const LEAVE_AT_MOST: Duration = Duration::from_millis(500);

fn pattern() -> Option<Pattern> {
    *PATTERN.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_pattern(p: Option<Pattern>) {
    *LEAVING.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *PATTERN.lock().unwrap_or_else(|e| e.into_inner()) = p;
    ON.store(p.is_some(), Ordering::Release);
}

/// Whether the patterns are drawn: the other panels (F9, warnings) are left out meanwhile.
pub(crate) fn pattern_on() -> bool {
    if !ON.load(Ordering::Acquire) {
        return false;
    }
    let over = LEAVING.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() > LEAVE_AT_MOST);
    if over {
        set_pattern(None);
    }
    !over
}

/// The middle of the output shows something else than the calibration's card (the menu's card,
/// the classic panel), or nothing: the patterns go with the calibration's card.
pub(crate) fn middle_taken() {
    if ON.load(Ordering::Acquire) {
        set_pattern(None);
    }
}

/// The least paper white the card is drawn at in the peak and black steps, in nits: a low paper
/// white (80) left its words at 26 nits beside a window at the display's peak.
pub const CARD_LEAST_NITS: f32 = 150.0;

/// The paper white the card is drawn at in `step`, the game's being `paper_white`: that one in the
/// paper white step, where the card is what is judged; no less than [`CARD_LEAST_NITS`] in the
/// others.
pub fn card_white_of(step: Step, paper_white: f32) -> f32 {
    match step {
        Step::PaperWhite => paper_white,
        Step::Peak | Step::Black => paper_white.max(CARD_LEAST_NITS),
    }
}

/// [`card_white_of`] for the step shown (the game's `paper_white` with no calibration shown).
pub(crate) fn card_white(paper_white: f32) -> f32 {
    match pattern() {
        Some(p) if ON.load(Ordering::Acquire) => card_white_of(p.step, paper_white),
        _ => paper_white,
    }
}

const PQ_M1: f32 = 0.159_301_76;
const PQ_M2: f32 = 78.843_75;
const PQ_C1: f32 = 0.835_937_5;
const PQ_C2: f32 = 18.851_563;
const PQ_C3: f32 = 18.6875;

/// `nits` as PQ's signal, 0 to 1 (SMPTE ST 2084).
pub fn pq(nits: f32) -> f32 {
    let y = (nits / 10_000.0).clamp(0.0, 1.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y)).powf(PQ_M2)
}

/// PQ's signal `code` (0 to 1) in nits.
pub fn pq_nits(code: f32) -> f32 {
    let e = code.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    let y = ((e - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * e)).powf(1.0 / PQ_M1);
    y * 10_000.0
}

/// A number from 0 to 1 for `n`, the same on the card and here (a PCG hash).
fn rnd(n: u32) -> f32 {
    let h = n.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let h = ((h >> ((h >> 28) + 4)) ^ h).wrapping_mul(277_803_737);
    let h = (h >> 22) ^ h;
    h as f32 / 4_294_967_295.0
}

/// Where the patterns go on an output, and their values: what the pixel program is given
/// ([`Geometry::words`]), and what [`Geometry::nits_at`] works out on the processor the same way.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Geometry {
    /// 1 peak, 2 the scene, 3 black.
    mode: u32,
    nits: f32,
    top: f32,
    sun: f32,
    /// The room over the card: left, top, right, bottom, in the screen's pixels (below).
    area: [f32; 4],
    /// The peak's window, or the black step's row of squares.
    frame: [f32; 4],
    steps: [f32; 8],
    /// The output as the screen shows it: its pixels over `squeeze`.
    size: [f32; 2],
    /// How much narrower (or lower) the buffer's pixels are drawn than the screen shows them:
    /// `planes::aspect_viewport`'s width and height over the output's, 1 where the window has
    /// the buffer's shape. A buffer pixel at `p` is at `p / squeeze` on the screen.
    squeeze: [f32; 2],
}

impl Geometry {
    fn of(p: Pattern, (w, h): (u32, u32), squeeze: [f32; 2]) -> Geometry {
        let squeeze = squeeze.map(|v| if v.is_finite() && v > 0.0 { v } else { 1.0 });
        let (wf, hf) = (w as f32 / squeeze[0], h as f32 / squeeze[1]);
        // (The card is squeezed as the buffer is and stretched back by the window: its painted
        // size is its size on the screen; the margin is in the buffer's pixels.)
        let margin = super::super::card_margin(h) as f32 / squeeze[1];
        let card = (TALL * scale((w, h))).ceil();
        let bottom = (hf - card - 2.0 * margin).max(hf * 0.3);
        let area = [0.0, 0.0, wf, bottom];
        let (cx, cy) = (wf / 2.0, bottom / 2.0);
        let frame = match p.step {
            Step::Peak => {
                // A tenth of the output's area (as a display's peak is given for a window of 10%).
                let side = (0.1 * wf * hf).sqrt().min(0.9 * bottom).floor();
                let (x0, y0) = ((cx - side / 2.0).floor(), (cy - side / 2.0).floor());
                [x0, y0, x0 + side, y0 + side]
            }
            Step::Black => {
                let row = (0.8 * wf).min(1.4 * bottom).floor();
                let side = (row / 8.0 * 0.8).floor();
                let (x0, y0) = ((cx - row / 2.0).floor(), (cy - side / 2.0).floor());
                [x0, y0, x0 + row, y0 + side]
            }
            Step::PaperWhite => [0.0; 4],
        };
        Geometry {
            mode: match p.step {
                Step::Peak => 1,
                Step::PaperWhite => 2,
                Step::Black => 3,
            },
            nits: p.nits.clamp(0.0, TOP_NITS),
            top: TOP_NITS,
            sun: p.peak.clamp(80.0, TOP_NITS),
            area,
            frame,
            steps: BLACK_STEPS,
            size: [wf, hf],
            squeeze,
        }
    }

    /// The pixel program's constants, as its `Set` lays them out.
    fn words(&self) -> [u32; 24] {
        let mut w = [0u32; 24];
        w[0] = self.mode;
        w[1] = self.nits.to_bits();
        w[2] = self.top.to_bits();
        w[3] = self.sun.to_bits();
        for i in 0..4 {
            w[4 + i] = self.area[i].to_bits();
            w[8 + i] = self.frame[i].to_bits();
        }
        for i in 0..8 {
            w[12 + i] = self.steps[i].to_bits();
        }
        w[20] = self.size[0].to_bits();
        w[21] = self.size[1].to_bits();
        w[22] = self.squeeze[0].to_bits();
        w[23] = self.squeeze[1].to_bits();
        w
    }

    /// The nits (BT.709 primaries) at the screen's point `(x, y)` (a buffer pixel's middle over
    /// [`Geometry::squeeze`]), as the pixel program works them out.
    fn nits_at(&self, x: f32, y: f32) -> [f32; 3] {
        let f = self.frame;
        let inside = x >= f[0] && x < f[2] && y >= f[1] && y < f[3];
        match self.mode {
            1 if inside => {
                let s = f[2] - f[0];
                let (dx, dy) = (x - (f[0] + f[2]) / 2.0, y - (f[1] + f[3]) / 2.0);
                let r = dx.hypot(dy);
                // A "C" and a dot in its middle.
                let ring = (r - 0.28 * s).abs() < 0.055 * s && !(dx > 0.0 && dy.abs() < 0.11 * s);
                let dot = r < 0.06 * s;
                [if ring || dot { self.nits } else { self.top }; 3]
            }
            2 => self.scene(x, y),
            3 if inside => {
                let cell = (f[2] - f[0]) / 8.0;
                let at = (x - f[0]) / cell;
                let i = (at as usize).min(7);
                let fx = at - i as f32;
                if (0.1..0.9).contains(&fx) { [self.steps[i]; 3] } else { [0.0; 3] }
            }
            _ => [0.0; 3],
        }
    }

    /// The paper white step's scene at `(x, y)`, in nits.
    fn scene(&self, x: f32, y: f32) -> [f32; 3] {
        let (u, v) = (x / self.size[0], y / self.size[1]);
        let horizon = 0.64;
        if v >= horizon {
            let t = (v - horizon) / (1.0 - horizon);
            return lerp3([26.0, 24.0, 20.0], [7.0, 7.0, 6.5], t);
        }
        let col = (u * 28.0) as u32;
        let tall = 0.10 + 0.24 * rnd(col);
        if v > horizon - tall {
            let lit = rnd(col.wrapping_mul(7).wrapping_add(3));
            let fx = fract(u * 112.0);
            let fyv = v * 60.0;
            let fy = fract(fyv);
            let cell = col.wrapping_mul(977).wrapping_add(((u * 112.0) as u32).wrapping_mul(131)).wrapping_add((fyv as u32).wrapping_mul(7919));
            if fx > 0.25 && fx < 0.75 && fy > 0.3 && fy < 0.7 && rnd(cell) > 0.62 {
                return [70.0, 56.0, 38.0];
            }
            let k = 0.6 + 0.8 * lit;
            return [8.0 * k, 9.0 * k, 11.0 * k];
        }
        let t = v / horizon;
        let mut sky = lerp3([40.0, 56.0, 90.0], [240.0, 215.0, 180.0], t * t);
        let aspect = self.size[0] / self.size[1];
        let r = ((u - 0.74) * aspect).hypot(v - 0.30);
        if r < 0.035 {
            return [self.sun; 3];
        }
        let glow = self.sun.min(2000.0) * 0.25 * (-r * 14.0).exp();
        for (c, tint) in sky.iter_mut().zip([1.0, 0.85, 0.6]) {
            *c += tint * glow;
        }
        sky
    }
}

fn fract(v: f32) -> f32 {
    v - v.floor()
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// Whether the patterns are drawn into a back buffer of `format`: only a ten-bit one the swap
/// chain presents as HDR10 (`hdr_active`).
fn draws_into(format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT, hdr_active: bool) -> bool {
    format == windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R10G10B10A2_UNORM && hdr_active
}

/// [`Geometry::squeeze`] from the window's viewport for the buffer (none: the window has its shape).
fn squeeze_of(viewport: Option<(f32, f32)>, (w, h): (u32, u32)) -> [f32; 2] {
    match viewport {
        Some((vw, vh)) if w > 0 && h > 0 => [vw / w as f32, vh / h as f32],
        _ => [1.0, 1.0],
    }
}

/// Draws the patterns over `back` (in the copy-destination state, left so), `size` large, while
/// the calibration shows: only into a ten-bit buffer the swap chain presents as HDR10, and only
/// once their pipeline is made ([`prepare`]: never here). False if nothing was drawn.
pub(crate) fn record(
    host: &crate::host::Host,
    list: &windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,
    back: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    size: (u32, u32),
) -> bool {
    if !draws_into(format, crate::hdr::hdr_active()) {
        return false;
    }
    let Some(p) = pattern() else { return false };
    let viewport = crate::planes::aspect_viewport([size.0, size.1]).map(|vp| (vp.Width, vp.Height));
    pass::draw(host, list, back, size, &Geometry::of(p, size, squeeze_of(viewport, size)).words())
}

/// Makes the patterns' pipeline on a thread of its own, if HDR10 is presented and it is not made
/// yet (the settings menu opens, the calibration opens): the present never makes it.
pub fn prepare() {
    if crate::hdr::hdr_active() {
        pass::prepare();
    }
}

/// The patterns' pixel program, compiled on a thread of its own ([`prepare`]) by the system's
/// compiler, as the overlay's blend is: no title pipeline and no shader cache are touched.
mod pass {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::core::s;

    use crate::host::{Host, transition};

    const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=24, b0)"
cbuffer Set : register(b0) {
    uint mode; float nits; float top; float sun;
    float4 area; float4 frame; float4 steps[2];
    float2 size; float2 squeeze;
};
static const float PQ_M1 = 0.1593017578125, PQ_M2 = 78.84375;
static const float PQ_C1 = 0.8359375, PQ_C2 = 18.8515625, PQ_C3 = 18.6875;
static const float3x3 BT709_TO_BT2020 = {
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953,
};
float rnd(uint n) {
    uint h = n * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    h = (h >> 22u) ^ h;
    return float(h) / 4294967295.0;
}
float3 scene(float2 p) {
    float2 uv = p / size;
    float horizon = 0.64;
    if (uv.y >= horizon) {
        float t = (uv.y - horizon) / (1.0 - horizon);
        return lerp(float3(26.0, 24.0, 20.0), float3(7.0, 7.0, 6.5), t);
    }
    uint col = (uint)(uv.x * 28.0);
    float tall = 0.10 + 0.24 * rnd(col);
    if (uv.y > horizon - tall) {
        float lit = rnd(col * 7u + 3u);
        float fx = frac(uv.x * 112.0);
        float fyv = uv.y * 60.0;
        float fy = frac(fyv);
        uint cell = col * 977u + (uint)(uv.x * 112.0) * 131u + (uint)fyv * 7919u;
        if (fx > 0.25 && fx < 0.75 && fy > 0.3 && fy < 0.7 && rnd(cell) > 0.62) {
            return float3(70.0, 56.0, 38.0);
        }
        float k = 0.6 + 0.8 * lit;
        return float3(8.0, 9.0, 11.0) * k;
    }
    float t = uv.y / horizon;
    float3 sky = lerp(float3(40.0, 56.0, 90.0), float3(240.0, 215.0, 180.0), t * t);
    float r = length(float2((uv.x - 0.74) * (size.x / size.y), uv.y - 0.30));
    if (r < 0.035) {
        return float3(sun, sun, sun);
    }
    return sky + float3(1.0, 0.85, 0.6) * (min(sun, 2000.0) * 0.25 * exp(-r * 14.0));
}
float3 pattern(float2 p) {
    bool inside = p.x >= frame.x && p.x < frame.z && p.y >= frame.y && p.y < frame.w;
    if (mode == 1 && inside) {
        float s = frame.z - frame.x;
        float2 d = p - (frame.xy + frame.zw) * 0.5;
        float r = length(d);
        bool ring = abs(r - 0.28 * s) < 0.055 * s && !(d.x > 0.0 && abs(d.y) < 0.11 * s);
        bool spot = r < 0.06 * s;
        float v = (ring || spot) ? nits : top;
        return float3(v, v, v);
    }
    if (mode == 2) {
        return scene(p);
    }
    if (mode == 3 && inside) {
        float cell = (frame.z - frame.x) / 8.0;
        float at = (p.x - frame.x) / cell;
        uint i = min((uint)at, 7u);
        float fx = at - float(i);
        float v = steps[i >> 2u][i & 3u];
        return (fx >= 0.1 && fx < 0.9) ? float3(v, v, v) : float3(0.0, 0.0, 0.0);
    }
    return float3(0.0, 0.0, 0.0);
}
[RootSignature(RS)]
float4 corner(uint i : SV_VertexID) : SV_Position {
    return float4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0);
}
[RootSignature(RS)]
float4 shade(float4 at : SV_Position) : SV_Target {
    float3 c = mul(BT709_TO_BT2020, pattern(at.xy / squeeze)) / 10000.0;
    float3 q = pow(saturate(c), PQ_M1);
    return float4(pow((PQ_C1 + PQ_C2 * q) / (1.0 + PQ_C3 * q), PQ_M2), 1.0);
}
"#;

    pub(super) struct Pass {
        root: ID3D12RootSignature,
        pipeline: ID3D12PipelineState,
    }
    // SAFETY: D3D12 objects are free-threaded.
    unsafe impl Send for Pass {}
    // SAFETY: as above.
    unsafe impl Sync for Pass {}

    /// The pipeline once made (none inside: it could not be).
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    /// A thread making it was started.
    static STARTED: AtomicBool = AtomicBool::new(false);

    /// Starts making the pipeline on a thread of its own, once.
    pub(super) fn prepare() {
        if PASS.get().is_some() || STARTED.swap(true, Ordering::AcqRel) {
            return;
        }
        let spawned = std::thread::Builder::new().name("clancy-hdr-calibration-pipeline".into()).spawn(|| {
            let Some(host) = crate::host::host_if_initialized() else {
                STARTED.store(false, Ordering::Release);
                return;
            };
            let began = std::time::Instant::now();
            let pass = PASS.get_or_init(|| made(&host.device).inspect_err(|e| tracing::warn!(error = %e, "overlay: no HDR calibration patterns")).ok());
            if pass.is_some() {
                tracing::info!(ms = began.elapsed().as_millis() as u64, "overlay: HDR calibration patterns' pipeline made");
            }
        });
        if spawned.is_err() {
            STARTED.store(false, Ordering::Release);
        }
    }

    /// Whether making the pipeline has ended (made, or not to be).
    pub(super) fn settled() -> bool {
        PASS.get().is_some()
    }

    /// The pipeline, compiled and made on `device`.
    pub(super) fn made(device: &ID3D12Device) -> windows::core::Result<Pass> {
        let vs = crate::host::compile(SOURCE, s!("corner"), s!("vs_5_1"))?;
        let ps = crate::host::compile(SOURCE, s!("shade"), s!("ps_5_1"))?;
        // SAFETY: the root signature is inside the pixel shader.
        let root: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, &ps[..])? };
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0].RenderTargetWriteMask = 0xF;
        let mut formats = [DXGI_FORMAT(0); 8];
        formats[0] = DXGI_FORMAT_R10G10B10A2_UNORM;
        // SAFETY: the description points at live data and never releases its pointer.
        let pipeline = unsafe {
            let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                VS: code(&vs[..]),
                PS: code(&ps[..]),
                BlendState: blend,
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                RTVFormats: formats,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc)?
        };
        Ok(Pass { root, pipeline })
    }

    /// Records the patterns over all of `back` (a copy destination, left so), if the pipeline is
    /// made.
    pub(super) fn draw(host: &Host, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource, size: (u32, u32), words: &[u32; 24]) -> bool {
        let Some(pass) = PASS.get().and_then(Option::as_ref) else { return false };
        let rtv = host.rtv(0, Some(back), None);
        // SAFETY: an open list; live resources; the pass lives as long as the process.
        unsafe {
            list.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            encode(list, pass, rtv, size, words);
            list.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_DEST)]);
        }
        true
    }

    /// Records the draw of the patterns into the target `rtv` (a render target) `size` large.
    ///
    /// # Safety
    /// `list` is open; `rtv` is a live view of a ten-bit target at least `size` large.
    unsafe fn encode(list: &ID3D12GraphicsCommandList, pass: &Pass, rtv: D3D12_CPU_DESCRIPTOR_HANDLE, (width, height): (u32, u32), words: &[u32; 24]) {
        // SAFETY: as the caller promises.
        unsafe {
            list.SetGraphicsRootSignature(&pass.root);
            list.SetPipelineState(&pass.pipeline);
            list.SetGraphicsRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]);
            list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 }]);
            list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4));
            list.DrawInstanced(3, 1, 0, 0);
        }
    }

    #[cfg(test)]
    mod tests {
        /// The program compiles with the system's compiler, as the game compiles it (no card needed).
        #[test]
        fn the_patterns_program_compiles() {
            for (entry, target) in [(windows::core::s!("corner"), windows::core::s!("vs_5_1")), (windows::core::s!("shade"), windows::core::s!("ps_5_1"))] {
                let code = crate::host::compile(super::SOURCE, entry, target);
                assert!(code.as_ref().is_ok_and(|c| !c.is_empty()), "{:?}", code.err());
            }
        }

        /// The program as drawn: on WARP, into a ten-bit target, each pixel read back and set
        /// against the processor's [`Geometry::nits_at`](super::super::Geometry) in BT.2020 and PQ.
        /// Peak and black come out to the code; the scene to one code (the edges of its `frac`).
        /// Also with the window's squeeze (a 16:9 buffer on a 21:9 window).
        #[test]
        #[ignore = "creates a D3D12 device (WARP): cargo test --release -p clancy-gpu patterns_drawn_on_warp -- --ignored"]
        fn the_patterns_drawn_on_warp_are_the_processors() {
            use super::super::{Geometry, Pattern, Step, pq};
            use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
            use windows::Win32::Graphics::Direct3D12::*;
            use windows::Win32::Graphics::Dxgi::Common::*;
            use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
            use windows::core::Interface;

            const BT709_TO_BT2020: [[f32; 3]; 3] =
                [[0.627_403_9, 0.329_283, 0.043_313_1], [0.069_097_3, 0.919_540_4, 0.011_362_3], [0.016_391_4, 0.088_013_3, 0.895_595_3]];
            // SAFETY: plain factory, adapter and device creation.
            let device = unsafe {
                let adapter: IDXGIAdapter = CreateDXGIFactory1::<IDXGIFactory4>().and_then(|f| f.EnumWarpAdapter()).expect("WARP adapter");
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).expect("WARP device");
                device.expect("D3D12 device")
            };
            let pass = super::made(&device).expect("the patterns' pipeline");
            let heap_of = |kind| D3D12_HEAP_PROPERTIES { Type: kind, CreationNodeMask: 1, VisibleNodeMask: 1, ..Default::default() };
            let cases = [
                ((1280u32, 720u32), [1.0f32, 1.0]),
                ((960, 540), [1.0, 1.0]),
                ((1280, 720), [1280.0 / 1720.0, 1.0]),
            ];
            for (size, squeeze) in cases {
                for (step, nits, peak) in [(Step::Peak, 800.0, 800.0), (Step::PaperWhite, 203.0, 1000.0), (Step::Black, 0.0, 1000.0)] {
                    let g = Geometry::of(Pattern { step, nits, peak }, size, squeeze);
                    let pitch = (size.0 * 4).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
                    // SAFETY: plain resource, list and queue creation; the list is recorded with live
                    // resources, run, and waited for before the read-back buffer is mapped.
                    let data: Vec<u32> = unsafe {
                        let desc = D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                            Width: u64::from(size.0),
                            Height: size.1,
                            DepthOrArraySize: 1,
                            MipLevels: 1,
                            Format: DXGI_FORMAT_R10G10B10A2_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                            ..Default::default()
                        };
                        let mut target: Option<ID3D12Resource> = None;
                        device
                            .CreateCommittedResource(&heap_of(D3D12_HEAP_TYPE_DEFAULT), D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_RENDER_TARGET, None, &mut target)
                            .expect("target");
                        let target = target.expect("target");
                        let bytes = u64::from(pitch) * u64::from(size.1);
                        let desc = D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                            Width: bytes,
                            Height: 1,
                            DepthOrArraySize: 1,
                            MipLevels: 1,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                            ..Default::default()
                        };
                        let mut back: Option<ID3D12Resource> = None;
                        device
                            .CreateCommittedResource(&heap_of(D3D12_HEAP_TYPE_READBACK), D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
                            .expect("read-back buffer");
                        let back = back.expect("read-back buffer");
                        let heap: ID3D12DescriptorHeap = device
                            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() })
                            .expect("view heap");
                        let rtv = heap.GetCPUDescriptorHandleForHeapStart();
                        device.CreateRenderTargetView(&target, None, rtv);
                        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).expect("queue");
                        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("allocator");
                        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).expect("list");
                        super::encode(&list, &pass, rtv, size, &g.words());
                        list.ResourceBarrier(&[super::transition(&target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                        let to = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&back),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                    Offset: 0,
                                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                        Format: DXGI_FORMAT_R10G10B10A2_UNORM,
                                        Width: size.0,
                                        Height: size.1,
                                        Depth: 1,
                                        RowPitch: pitch,
                                    },
                                },
                            },
                        };
                        let from = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&target),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                        };
                        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                        list.Close().expect("close");
                        queue.ExecuteCommandLists(&[Some(list.cast().expect("list"))]);
                        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
                        queue.Signal(&fence, 1).expect("signal");
                        // (No event: the call waits until the fence is reached.)
                        fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default()).expect("wait");
                        let mut mapped = std::ptr::null_mut();
                        back.Map(0, None, Some(&mut mapped)).expect("map");
                        let words = std::slice::from_raw_parts(mapped.cast::<u32>(), (bytes / 4) as usize).to_vec();
                        back.Unmap(0, None);
                        words
                    };
                    let (mut worst, mut off_by_more, mut alpha_wrong) = (0i32, 0u32, 0u32);
                    for y in 0..size.1 {
                        for x in 0..size.0 {
                            let v = data[(y * pitch / 4 + x) as usize];
                            let got = [(v & 1023) as i32, (v >> 10 & 1023) as i32, (v >> 20 & 1023) as i32];
                            alpha_wrong += u32::from(v >> 30 != 3);
                            let n = g.nits_at((x as f32 + 0.5) / g.squeeze[0], (y as f32 + 0.5) / g.squeeze[1]);
                            let want: [i32; 3] = std::array::from_fn(|i| {
                                let m = BT709_TO_BT2020[i];
                                (pq(m[0] * n[0] + m[1] * n[1] + m[2] * n[2]) * 1023.0).round() as i32
                            });
                            let d = (0..3).map(|i| (got[i] - want[i]).abs()).max().unwrap_or(0);
                            worst = worst.max(d);
                            off_by_more += u32::from(d > 1);
                        }
                    }
                    let what = format!("{size:?} squeeze {squeeze:?} {step:?}: worst {worst} codes, {off_by_more} pixels off by more than 1");
                    assert_eq!(alpha_wrong, 0, "{what}: alpha");
                    // (A pixel on a shape's very edge may fall the other way after the division by the squeeze.)
                    let edge = if squeeze == [1.0, 1.0] { 0 } else { size.0 + size.1 };
                    assert!(off_by_more <= edge, "{what}");
                    if step != Step::PaperWhite && squeeze == [1.0, 1.0] {
                        assert_eq!(worst, 0, "{what}");
                    }
                }
            }
            // The debug layer is not asked for: a device error would have failed a call above.
        }
    }
}

// ---------------------------------------------------------------- the card

// The layout, in reference units (pixels of a screen 941 high, as the menu's card).
const REF_H: f32 = 941.0;
const WIDTH: f32 = 600.0;
const TALL: f32 = 236.0;
const PAD: f32 = 18.0;
const RADIUS: f32 = 10.0;
/// The least scale: on a low screen the letters stay readable.
const LEAST_SCALE: f32 = 0.8;
/// The share of the output's width the card may take at most.
const MOST_OF_WIDTH: f32 = 0.96;
/// The value's column (its arrows and figure) and where the facts start.
const VALUE_W: f32 = 270.0;

const BRAND: Type = ty(Face::Names, 11.5, 400, 0.12, false);
const TITLE: Type = ty(Face::Large, 17.0, 600, 0.0, false);
const STEP_T: Type = ty(Face::Names, 12.0, 400, 0.06, false);
const BODY: Type = ty(Face::Ui, 12.5, 400, 0.0, false);
const VALUE: Type = ty(Face::Large, 26.0, 600, 0.0, true);
const FACT: Type = ty(Face::Ui, 11.5, 400, 0.0, false);
const CAP: Type = ty(Face::Names, 10.0, 400, 0.04, false);
const FOOT: Type = ty(Face::Ui, 11.5, 400, 0.0, false);

/// A rectangle `(x, y, w, h)` in reference units.
type Rect = (f32, f32, f32, f32);

/// The card's scale on an output: the menu's (the height over 941, no less than
/// [`LEAST_SCALE`]), no wider than [`MOST_OF_WIDTH`] of the output.
fn scale((width, height): (u32, u32)) -> f32 {
    let mut k = (height as f32 / REF_H).max(LEAST_SCALE);
    let widest = width as f32 * MOST_OF_WIDTH;
    if WIDTH * k > widest && widest > 0.0 {
        k = widest / WIDTH;
    }
    k.max(0.25)
}

/// The key shown for a foot button: the pad's, or the keyboard's.
fn key_name(key: char, pad: bool) -> String {
    match (key, pad) {
        ('L', true) => "LB / RB".to_owned(),
        ('L', false) => "\u{2190} / \u{2192}".to_owned(),
        (k, true) => k.to_string(),
        ('A', false) => "ENTER".to_owned(),
        ('X', false) => "SPACE".to_owned(),
        ('Y', false) => "F".to_owned(),
        _ => "ESC".to_owned(),
    }
}

/// What the overlay shows of the card: its scale and size in pixels, and what the mouse can click
/// (reference units, the last painted over the others).
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    k: f32,
    size: (u32, u32),
    hits: Vec<(Rect, Hit)>,
}

/// Paints in reference units and notes what the mouse can click.
struct Pen<'a> {
    c: &'a mut Canvas,
    k: f32,
    /// The black step: everything a third as bright, so the card does not light the squares.
    dim: bool,
    hits: Vec<(Rect, Hit)>,
}

impl Pen<'_> {
    fn ink(&self, colour: [u8; 3]) -> [u8; 3] {
        if self.dim { colour.map(|c| (u16::from(c) * 3 / 10) as u8) } else { colour }
    }

    fn wide(&self, t: Type, text: &str) -> f32 {
        measure(t.at(self.k), text) / self.k
    }

    fn write(&mut self, x: f32, baseline: f32, t: Type, colour: [u8; 3], align: Align, text: &str) {
        let (k, colour) = (self.k, self.ink(colour));
        self.c.write(x * k, baseline * k, t.at(k), colour, 1.0, align, text);
    }

    fn rect(&mut self, (x, y, w, h): Rect, r: f32, colour: [u8; 3], alpha: f32) {
        let (k, colour) = (self.k, self.ink(colour));
        self.c.round_rect((x * k, y * k, w * k, h * k), r * k, colour, alpha);
    }

    fn ring(&mut self, (x, y, w, h): Rect, r: f32, colour: [u8; 3], alpha: f32) {
        let (k, colour) = (self.k, self.ink(colour));
        self.c.round_ring((x * k, y * k, w * k, h * k), r * k, (0.9 * k).max(1.0), colour, alpha);
    }

    fn chevron(&mut self, x: f32, y: f32, h: f32, right: bool, colour: [u8; 3]) {
        let (k, colour) = (self.k, self.ink(colour));
        let w = h * 0.5 * if right { 1.0 } else { -1.0 };
        let points = [((x - w / 2.0) * k, (y - h / 2.0) * k), ((x + w / 2.0) * k, y * k), ((x - w / 2.0) * k, (y + h / 2.0) * k)];
        self.c.polyline(&points, &[colour, colour], 2.0 * k, 1.0);
    }

    fn hit(&mut self, rect: Rect, hit: Hit) {
        self.hits.push((rect, hit));
    }

    /// `text` cut with "…" to fit `room`.
    fn fit(&self, t: Type, text: &str, room: f32) -> String {
        if self.wide(t, text) <= room {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        let cut = |n: usize| chars[..n].iter().collect::<String>().trim_end().to_owned() + "\u{2026}";
        let (mut lo, mut hi) = (0, chars.len());
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if self.wide(t, &cut(mid)) <= room {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        cut(lo)
    }

    /// `text` broken into lines no wider than `room` (between words, or between the letters of a
    /// text in Chinese).
    fn wrap(&self, t: Type, text: &str, room: f32) -> Vec<String> {
        let cjk = text.chars().any(|c| clancy_core::i18n::char_width(c) > 1);
        let pieces: Vec<String> =
            if cjk { text.chars().map(String::from).collect() } else { text.split_whitespace().map(|w| format!("{w} ")).collect() };
        let mut lines = Vec::new();
        let mut line = String::new();
        for p in pieces {
            let next = format!("{line}{p}");
            if !line.trim().is_empty() && self.wide(t, next.trim_end()) > room {
                lines.push(line.trim_end().to_owned());
                line = p;
            } else {
                line = next;
            }
        }
        if !line.trim().is_empty() {
            lines.push(line.trim_end().to_owned());
        }
        lines
    }
}

/// The card for `s` on an output, as a premultiplied picture, and what it shows.
fn paint(s: &Screen, output: (u32, u32)) -> (Canvas, Shown) {
    let k = scale(output);
    let (w, h) = ((WIDTH * k).ceil() as u32, (TALL * k).ceil() as u32);
    let mut c = Canvas::new(w, h);
    let dim = s.step == Step::Black;
    // The ground first: the menu's dark, black in the black step.
    let ground: Rect = (0.0, 0.0, WIDTH, TALL);
    c.round_rect((0.0, 0.0, w as f32, h as f32), RADIUS * k, if dim { [0, 0, 0] } else { [18, 19, 23] }, if dim { 0.95 } else { 0.88 });
    let mut pen = Pen { c: &mut c, k, dim, hits: Vec::new() };
    pen.hit(ground, Hit::Card);
    let (left, right) = (PAD, WIDTH - PAD);
    let inner = right - left;
    let words = &s.words;

    // The build in Clancy's red, the title, and the cross that cancels.
    let brand = pen.wide(BRAND, "CLANCY N.");
    pen.write(left, 28.0, BRAND, ACCENT, Align::Left, "CLANCY N.");
    let title = pen.fit(TITLE, &words.title, inner - brand - 40.0);
    pen.write(left + brand + 8.0, 29.0, TITLE, WHITE, Align::Left, &title);
    let close = (right - 16.0, 12.0, 18.0, 18.0);
    let (cx, cy) = (close.0 + 9.0, close.1 + 9.0);
    let cross = pen.ink(LABEL);
    for (a, b) in [((-3.6, -3.6), (3.6, 3.6)), ((-3.6, 3.6), (3.6, -3.6))] {
        pen.c.polyline(&[((cx + a.0) * k, (cy + a.1) * k), ((cx + b.0) * k, (cy + b.1) * k)], &[cross], 1.5 * k, 1.0);
    }
    pen.hit(close, Hit::Close);

    // The steps, as tags: the one shown in red, those done lighter than those to come.
    let mut x = left;
    let (tag_y, tag_h) = (40.0, 22.0);
    let each = (inner - 2.0 * 6.0) / 3.0;
    for (i, name) in words.steps.iter().enumerate() {
        let label = pen.fit(STEP_T, &format!("{}  {name}", i + 1), each - 18.0);
        let tw = (pen.wide(STEP_T, &label) + 18.0).min(each);
        let rect = (x, tag_y, tw, tag_h);
        let now = s.step.index();
        let ink = if i == now {
            pen.rect(rect, 5.0, ACCENT, 0.92);
            WHITE
        } else if i < now {
            pen.rect(rect, 5.0, LINE, 0.10);
            SOFT
        } else {
            pen.rect(rect, 5.0, LINE, 0.05);
            QUIET
        };
        pen.write(x + 9.0, tag_y + 15.0, STEP_T, ink, Align::Left, &label);
        pen.hit(rect, Hit::Step(i));
        x += tw + 6.0;
    }

    // What to do: three lines at most.
    let lines = pen.wrap(BODY, &words.text, inner);
    for (n, l) in lines.iter().take(3).enumerate() {
        let l = if n == 2 && lines.len() > 3 { pen.fit(BODY, &format!("{l} {}", lines[3..].join(" ")), inner) } else { l.clone() };
        pen.write(left, 84.0 + n as f32 * 16.0, BODY, SOFT, Align::Left, &l);
    }

    // The value between its arrows, or the black step's squares' values.
    let top = 128.0;
    if s.step == Step::Black {
        for (n, l) in pen.wrap(FACT, &words.value, VALUE_W).iter().take(3).enumerate() {
            pen.write(left, 142.0 + n as f32 * 16.0, FACT, SOFT, Align::Left, l);
        }
    } else {
        let mid = top + 22.0;
        let (down, up) = (if s.lower { LABEL } else { QUIET }, if s.raise { LABEL } else { QUIET });
        pen.chevron(left + 9.0, mid, 14.0, false, down);
        pen.chevron(left + VALUE_W - 9.0, mid, 14.0, true, up);
        if s.lower {
            pen.hit((left - 6.0, top, 30.0, 44.0), Hit::Lower);
        }
        if s.raise {
            pen.hit((left + VALUE_W - 24.0, top, 30.0, 44.0), Hit::Raise);
        }
        let room = VALUE_W - 48.0;
        let value = pen.fit(VALUE, &words.value, room);
        let vw = pen.wide(VALUE, &value);
        let colour = if s.lower || s.raise { WHITE } else { LABEL };
        pen.write(left + VALUE_W / 2.0 - vw / 2.0, mid + 9.0, VALUE, colour, Align::Left, &value);
    }
    let facts_x = left + VALUE_W + 20.0;
    // (A long one goes on under itself: its number is at its end.)
    let facts: Vec<String> = words.facts.iter().flat_map(|f| pen.wrap(FACT, f, right - facts_x)).collect();
    for (n, f) in facts.iter().take(3).enumerate() {
        pen.write(facts_x, 142.0 + n as f32 * 16.0, FACT, LABEL, Align::Left, f);
    }
    if let Some(note) = &words.note {
        let note = pen.fit(FACT, note, inner);
        pen.write(left, 195.0, FACT, AMBER, Align::Left, &note);
    }

    // The keys, in one row: the adjusting key's words left out if they do not fit, then each
    // word cut to its share.
    let mid = 214.0;
    let mut keys: Vec<(usize, String, String)> = words
        .buttons
        .iter()
        .enumerate()
        .filter(|(_, (word, _))| !word.is_empty())
        .map(|(i, (word, key))| (i, key_name(*key, s.pad), word.clone()))
        .collect();
    let long = |pen: &Pen, keys: &[(usize, String, String)]| {
        keys.iter().map(|(_, key, word)| pen.wide(CAP, key) + 15.0 + pen.wide(FOOT, word) + 14.0).sum::<f32>() - 14.0
    };
    if long(&pen, &keys) > inner && keys.len() > 1 && keys[0].0 == 0 {
        keys.remove(0);
    }
    if long(&pen, &keys) > inner {
        let share = inner / keys.len() as f32;
        for (_, key, word) in &mut keys {
            *word = pen.fit(FOOT, word, (share - pen.wide(CAP, key) - 29.0).max(8.0));
        }
    }
    let mut x = left;
    for (i, key, word) in keys {
        let word = &word;
        let cap = pen.wide(CAP, &key) + 10.0;
        let total = cap + 5.0 + pen.wide(FOOT, word);
        pen.ring((x, mid - 8.0, cap, 16.0), 4.0, LINE, 0.45);
        let key_w = pen.wide(CAP, &key);
        pen.write(x + (cap - key_w) / 2.0, mid + 3.6, CAP, WHITE, Align::Left, &key);
        pen.write(x + cap + 5.0, mid + 4.0, FOOT, LABEL, Align::Left, word);
        // (The adjusting key's words say what the arrows do: no button of their own.)
        if i > 0 {
            pen.hit((x - 3.0, mid - 10.0, total + 6.0, 20.0), Hit::Button(i));
        }
        x += total + 14.0;
    }

    let Pen { hits, .. } = pen;
    c.round_ring((0.0, 0.0, w as f32, h as f32), RADIUS * k, (0.9 * k).max(1.0), LINE, if dim { 0.03 } else { 0.10 });
    (c, Shown { k, size: (w, h), hits })
}

fn hit_in(s: &Shown, (x, y): (f32, f32)) -> Option<Hit> {
    let (w, h) = (s.size.0 as f32 / s.k, s.size.1 as f32 / s.k);
    if x < 0.0 || y < 0.0 || x >= w || y >= h {
        return None;
    }
    s.hits
        .iter()
        .rev()
        .find(|((rx, ry, rw, rh), _)| x >= *rx && y >= *ry && x < rx + rw && y < ry + rh)
        .map(|&(_, hit)| hit)
        .or(Some(Hit::Card))
}

/// The light over `hit` under the pointer at `at`: the part's own shape, faint white.
fn light_of(s: &Shown, hit: Hit, (x, y): (f32, f32)) -> Option<super::super::Light> {
    let (radius, alpha) = match hit {
        Hit::Card => return None,
        Hit::Close => (9.0, 0.14),
        Hit::Step(_) | Hit::Button(_) => (5.0, 0.12),
        Hit::Lower | Hit::Raise => (8.0, 0.12),
    };
    let &((rx, ry, rw, rh), _) =
        s.hits.iter().rev().find(|((rx, ry, rw, rh), h)| *h == hit && x >= *rx && y >= *ry && x < rx + rw && y < ry + rh)?;
    let k = s.k;
    Some(super::super::Light { rect: (rx * k, ry * k, rw * k, rh * k), radius: radius * k, alpha })
}

// ---------------------------------------------------------------- showing

static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);
/// Where the pointer is over the card (reference units), as last told by [`hover`].
static POINTER: Mutex<Option<(f32, f32)>> = Mutex::new(None);

enum Job {
    Paint(Box<Screen>, u64),
    /// Paint the last again (the output changed).
    Again,
}

static TO: Mutex<Option<Sender<Job>>> = Mutex::new(None);
/// One more each time the calibration is taken off: a card painted before is not shown.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Held while a picture is handed to the overlay, and while the calibration is taken off.
static SHOWING: Mutex<()> = Mutex::new(());

/// Shows the calibration for `s` from a present soon: its card is painted on the card's thread,
/// and the card and its patterns are handed to the present together. It takes the middle of the
/// output from the menu's card, which shows until then.
pub fn show(s: Screen) {
    let generation = GENERATION.load(Ordering::Acquire);
    send(Job::Paint(Box::new(s), generation));
}

/// Keeps any card of the calibration painted before from being shown; its light goes. The last
/// card and its patterns stay until the middle of the output shows something else (the menu shows
/// its own card again, or hides it: [`middle_taken`]), or [`LEAVE_AT_MOST`] has passed, so that
/// the card is never seen over the game without them.
pub fn retire() {
    let _showing = SHOWING.lock().unwrap_or_else(|e| e.into_inner());
    GENERATION.fetch_add(1, Ordering::AcqRel);
    if ON.load(Ordering::Acquire) {
        *LEAVING.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
    *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *POINTER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    super::super::light(None);
}

/// The longest the card waits for the patterns' pipeline before it shows without them.
const PIPELINE_WAIT: Duration = Duration::from_secs(1);

fn send(job: Job) {
    let mut to = TO.lock().unwrap_or_else(|e| e.into_inner());
    let sender = to.get_or_insert_with(|| {
        let (to, from) = std::sync::mpsc::channel::<Job>();
        let _ = std::thread::Builder::new().name("clancy-hdr-calibration".into()).spawn(move || paint_loop(from));
        to
    });
    if let Err(std::sync::mpsc::SendError(job)) = sender.send(job) {
        // The thread is gone (it panicked): one more.
        *to = None;
        drop(to);
        if !matches!(job, Job::Again) {
            send(job);
        }
    }
}

/// The card's thread: never joined; it waits for the next screen and ends with the process.
fn paint_loop(from: Receiver<Job>) {
    let mut last: Option<(Box<Screen>, u64)> = None;
    while let Ok(job) = from.recv() {
        let mut jobs = vec![job];
        while let Ok(newer) = from.try_recv() {
            jobs.push(newer);
        }
        for job in jobs {
            if let Job::Paint(s, g) = job {
                last = Some((s, g));
            }
        }
        let Some((s, generation)) = &last else { continue };
        if *generation != GENERATION.load(Ordering::Acquire) {
            continue;
        }
        let output = super::super::output().unwrap_or((1920, 1080));
        // The patterns' pipeline is made on a thread of its own (when the menu opened): the card
        // waits for it, so that the menu's card shows until both can.
        if crate::hdr::hdr_active() {
            prepare();
            let until = Instant::now() + PIPELINE_WAIT;
            while !pass::settled() && Instant::now() < until && *generation == GENERATION.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(4));
            }
        }
        let (c, shown) = paint(s, output);
        let again: Box<dyn Fn() + Send + Sync> = Box::new(|| {
            if let Some(to) = TO.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                let _ = to.send(Job::Again);
            }
        });
        let ready = super::super::ready(c.w, c.h, super::straight(&c.px), output, Some(again));
        let _showing = SHOWING.lock().unwrap_or_else(|e| e.into_inner());
        if *generation == GENERATION.load(Ordering::Acquire) {
            *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = Some(shown);
            // The patterns this card goes with, then the card, at the same present.
            set_pattern(Some(Pattern::of(s)));
            super::super::show_ready_bottom(ready);
            let pointer = POINTER.lock().unwrap_or_else(|e| e.into_inner());
            light_at(*pointer);
        }
    }
}

/// The point of the card under the pointer at `client` in a window whose client area is
/// `client_size`, in the card's reference units; none while the card does not show.
pub fn point(client: (i32, i32), (cw, ch): (u32, u32)) -> Option<(f32, f32)> {
    let placed = super::super::placed()?;
    let shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let s = shown.as_ref()?;
    let (ow, oh) = placed.output;
    let bx = client.0 as f32 * ow as f32 / cw.max(1) as f32;
    let by = client.1 as f32 * oh as f32 / ch.max(1) as f32;
    let px = (bx - placed.at.0 as f32) * s.size.0 as f32 / placed.size.0.max(1) as f32;
    let py = (by - placed.at.1 as f32) * s.size.1 as f32 / placed.size.1.max(1) as f32;
    Some((px / s.k, py / s.k))
}

/// The pointer is at `at` of the card (none: off it): what is under it is lit from the next
/// present on, with nothing painted again. What is under it.
pub fn hover(at: Option<(f32, f32)>) -> Option<Hit> {
    let mut pointer = POINTER.lock().unwrap_or_else(|e| e.into_inner());
    *pointer = at;
    light_at(at)
}

/// The light for the pointer at `at`, set; what is under it. Called with the pointer's lock held.
fn light_at(at: Option<(f32, f32)>) -> Option<Hit> {
    let shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = shown.as_ref() else { return None };
    let hit = at.and_then(|at| hit_in(s, at));
    super::super::light(hit.and_then(|h| light_of(s, h, at?)));
    hit
}

// ---------------------------------------------------------------- pictures without the game

/// How [`preview_png`] makes the HDR picture into one a PNG can hold.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preview {
    /// The PQ signal as it leaves for the display, each value as a byte: what the cable carries,
    /// pale and flat to the eye on an SDR screen.
    Signal,
    /// As a display that shows up to `clip` nits and clips above (as the peak step expects) would
    /// show it, then brought down for an SDR screen: `white` nits as white, gamma 2.2.
    Display { clip: f32, white: f32 },
}

/// For pictures to look at without the game: the patterns and the card for `s` on an output
/// `output` large, at a paper white of `paper_white` nits, as a PNG file. The card is blended
/// over the patterns as the overlay's pass does (its colours at [`card_white_of`] the paper white,
/// mixed in PQ). With a `window` of another shape than the output, the buffer is laid out as the
/// present lays it out for it (the patterns and the card drawn narrower or lower) and the picture
/// is the window's, as it stretches the buffer.
#[doc(hidden)]
pub fn preview_png(s: &Screen, output: (u32, u32), paper_white: f32, how: Preview, window: Option<(u32, u32)>) -> Vec<u8> {
    let (w, h) = output;
    let viewport = window.and_then(|win| crate::planes::aspect_viewport_for([w, h], [win.0, win.1])).map(|vp| (vp.Width, vp.Height));
    let squeeze = squeeze_of(viewport, output);
    let g = Geometry::of(Pattern::of(s), output, squeeze);
    let (c, _) = paint(s, output);
    let (cw, ch, card) = super::super::squeeze_rgba(super::straight(&c.px), (c.w, c.h), (squeeze[0], squeeze[1]));
    let at = super::super::anchored(super::super::Anchor::Bottom, (cw, ch), output);
    let white = card_white_of(s.step, paper_white);
    let linear = |v: u8| (f32::from(v) / 255.0).powf(2.2);
    let mut raw = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut code = g.nits_at((x as f32 + 0.5) / squeeze[0], (y as f32 + 0.5) / squeeze[1]).map(pq);
            if x >= at.0 && y >= at.1 && x < at.0 + cw && y < at.1 + ch {
                let [r, gr, b, a] = card[((y - at.1) * cw + x - at.0) as usize];
                let a = f32::from(a) / 255.0;
                for (out, v) in code.iter_mut().zip([r, gr, b]) {
                    *out = a * pq(linear(v) * white) + (1.0 - a) * *out;
                }
            }
            raw.extend(code.map(|q| match how {
                Preview::Signal => (q * 255.0).round() as u8,
                Preview::Display { clip, white } => {
                    let n = pq_nits(q).min(clip) / white.max(1e-6);
                    (n.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8
                }
            }));
        }
    }
    match window.filter(|&win| win != output && win.0 > 0 && win.1 > 0) {
        // The window's stretch of the buffer: each of its pixels the buffer's under its middle.
        Some((ww, wh)) => {
            let mut shown = Vec::with_capacity((ww * wh * 3) as usize);
            for y in 0..wh {
                let by = ((y as f32 + 0.5) * h as f32 / wh as f32) as u32;
                for x in 0..ww {
                    let bx = ((x as f32 + 0.5) * w as f32 / ww as f32) as u32;
                    let i = ((by.min(h - 1) * w + bx.min(w - 1)) * 3) as usize;
                    shown.extend_from_slice(&raw[i..i + 3]);
                }
            }
            crate::capture::png_rgb(ww, wh, &shown)
        }
        None => crate::capture::png_rgb(w, h, &raw),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Held by the tests that change the patterns' state.
    static TEST_STATE: Mutex<()> = Mutex::new(());

    pub(crate) fn sample(step: Step) -> Screen {
        Screen {
            step,
            nits: if step == Step::PaperWhite { 203.0 } else { 1000.0 },
            peak: 1000.0,
            lower: true,
            raise: step != Step::Black,
            pad: false,
            words: Words {
                title: "HDR calibration".into(),
                steps: ["Peak brightness".into(), "Paper white".into(), "Black".into()],
                text: "Raise the value until the mark in the bright square is lost in it; then go back one step.".into(),
                value: if step == Step::Black { "0.005 · 0.01 · 0.02 · 0.05 · 0.1 · 0.2 · 0.5 · 1 nits".into() } else { "1000 nits".into() },
                facts: vec!["Windows: peak 1015 nits".into(), "Windows: least 0.05 nits".into(), "Kept: display's own".into()],
                note: Some("Takes effect at the next start.".into()),
                buttons: [
                    ("Adjust".into(), 'L'),
                    ("Windows' value".into(), 'X'),
                    ("Back a step".into(), 'Y'),
                    ("Next".into(), 'A'),
                    ("Cancel".into(), 'B'),
                ],
            },
        }
    }

    /// PQ's known points, and its inverse.
    #[test]
    fn pq_gives_its_known_signal_and_back() {
        assert!((pq(10_000.0) - 1.0).abs() < 1e-5);
        assert!((pq(100.0) - 0.508).abs() < 1e-3, "{}", pq(100.0));
        assert!((pq(1000.0) - 0.752).abs() < 1e-3, "{}", pq(1000.0));
        assert!(pq(0.0) < 1e-5);
        for n in [0.005f32, 0.1, 1.0, 80.0, 203.0, 600.0, 1450.0, 4000.0] {
            assert!((pq_nits(pq(n)) - n).abs() / n < 2e-3, "{n}: {}", pq_nits(pq(n)));
        }
    }

    /// The peak step: the window at the top of PQ, the mark in it at the value tried, black around
    /// it, the window a tenth of the output above the card.
    #[test]
    fn the_peak_pattern_is_a_bright_window_with_a_mark_at_the_value() {
        for output in [(1920u32, 1080u32), (1280, 720), (3840, 2160), (3440, 1440)] {
            let g = Geometry::of(Pattern { step: Step::Peak, nits: 750.0, peak: 750.0 }, output, [1.0, 1.0]);
            let f = g.frame;
            let (cx, cy) = ((f[0] + f[2]) / 2.0, (f[1] + f[3]) / 2.0);
            let s = f[2] - f[0];
            assert_eq!(g.nits_at(cx, cy), [750.0; 3], "the dot");
            assert_eq!(g.nits_at(cx - 0.28 * s, cy), [750.0; 3], "the ring's left");
            assert_eq!(g.nits_at(cx + 0.28 * s, cy), [TOP_NITS; 3], "the ring's opening");
            assert_eq!(g.nits_at(f[0] + 1.0, f[1] + 1.0), [TOP_NITS; 3], "the window");
            assert_eq!(g.nits_at(f[0] - 1.0, cy), [0.0; 3], "around it");
            let share = s * s / (output.0 * output.1) as f32;
            assert!((0.07..=0.101).contains(&share), "{output:?}: {share}");
            assert!(f[3] <= g.area[3], "{output:?}: the window runs under the card");
            assert!(f[0] >= 0.0 && f[2] <= output.0 as f32);
        }
    }

    /// On a window wider (or taller) than the buffer, which the window stretches: the patterns are
    /// laid out in the screen's pixels, so the peak's window is square on the screen (narrower in
    /// the buffer by the squeeze) and still a tenth of it, and the squares are square.
    #[test]
    fn the_patterns_keep_their_shape_on_a_window_of_another_shape() {
        // A 16:9 buffer on a 21:9 window (3440x1440): drawn 2560/3440 as wide.
        let output = (2560u32, 1440u32);
        let viewport = crate::planes::aspect_viewport_for([output.0, output.1], [3440, 1440]).map(|vp| (vp.Width, vp.Height));
        let squeeze = squeeze_of(viewport, output);
        assert!((squeeze[0] - 2560.0 / 3440.0).abs() < 1e-3 && squeeze[1] == 1.0, "{squeeze:?}");
        let g = Geometry::of(Pattern { step: Step::Peak, nits: 750.0, peak: 750.0 }, output, squeeze);
        assert!((g.size[0] - 3440.0).abs() < 1.0 && g.size[1] == 1440.0, "{:?}", g.size);
        let f = g.frame;
        assert_eq!(f[2] - f[0], f[3] - f[1], "square on the screen");
        let share = (f[2] - f[0]) * (f[3] - f[1]) / (g.size[0] * g.size[1]);
        assert!((0.07..=0.101).contains(&share), "{share}");
        // The buffer's pixel at the window's middle, read as the program reads it (over the squeeze).
        let (cx, cy) = ((f[0] + f[2]) / 2.0, (f[1] + f[3]) / 2.0);
        let buffer_x = cx * squeeze[0];
        assert_eq!(g.nits_at(buffer_x / squeeze[0], cy), [750.0; 3], "the dot");
        assert!(buffer_x < output.0 as f32);
        let w = g.words();
        assert_eq!((f32::from_bits(w[22]), f32::from_bits(w[23])), (squeeze[0], squeeze[1]));
        // The same window and buffer shape: nothing squeezed.
        assert_eq!(squeeze_of(None, output), [1.0, 1.0]);
        assert_eq!(Geometry::of(Pattern { step: Step::Peak, nits: 1.0, peak: 1.0 }, output, [0.0, f32::NAN]).squeeze, [1.0, 1.0]);
    }

    /// The patterns go only into a ten-bit buffer presented as HDR10.
    #[test]
    fn the_patterns_go_only_into_a_ten_bit_buffer_presented_as_hdr10() {
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT};
        assert!(draws_into(DXGI_FORMAT_R10G10B10A2_UNORM, true));
        assert!(!draws_into(DXGI_FORMAT_R10G10B10A2_UNORM, false));
        assert!(!draws_into(DXGI_FORMAT_R16G16B16A16_FLOAT, true));
        assert!(!draws_into(DXGI_FORMAT_R8G8B8A8_UNORM, true));
    }

    /// The card is drawn at no less than 150 nits in the peak and black steps, at the paper white
    /// itself in its own step.
    #[test]
    fn the_cards_words_have_a_floor_but_in_the_paper_white_step() {
        assert_eq!(card_white_of(Step::Peak, 80.0), 150.0);
        assert_eq!(card_white_of(Step::Black, 100.0), 150.0);
        assert_eq!(card_white_of(Step::Peak, 203.0), 203.0);
        assert_eq!(card_white_of(Step::PaperWhite, 80.0), 80.0);
        assert_eq!(card_white_of(Step::PaperWhite, 400.0), 400.0);
    }

    /// The patterns and the card go together: the patterns are set when a card is handed over;
    /// taken off, they stay under the last card until the middle shows something else, or for
    /// [`LEAVE_AT_MOST`] at most.
    #[test]
    fn the_patterns_stay_under_the_last_card_until_the_middle_is_taken() {
        let _g = TEST_STATE.lock().unwrap_or_else(|e| e.into_inner());
        set_pattern(None);
        assert!(!pattern_on());
        middle_taken();
        assert!(!pattern_on());
        let p = Pattern::of(&sample(Step::Peak));
        set_pattern(Some(p));
        assert!(pattern_on());
        assert_eq!(card_white(80.0), 150.0);
        retire();
        assert!(pattern_on(), "under the last card, until the menu's comes");
        middle_taken();
        assert!(!pattern_on());
        assert_eq!(card_white(80.0), 80.0, "no calibration: the game's paper white");
        set_pattern(Some(p));
        retire();
        *LEAVING.lock().unwrap() = Some(Instant::now() - LEAVE_AT_MOST - Duration::from_millis(1));
        assert!(!pattern_on(), "nothing took the middle: gone after a while");
        assert!(pattern().is_none());
    }

    /// The black step: each square its value, black between them and around.
    #[test]
    fn the_black_pattern_is_its_squares_on_black() {
        let g = Geometry::of(Pattern { step: Step::Black, nits: 0.0, peak: 1000.0 }, (1920, 1080), [1.0, 1.0]);
        let f = g.frame;
        let cell = (f[2] - f[0]) / 8.0;
        let y = (f[1] + f[3]) / 2.0;
        for (i, &v) in BLACK_STEPS.iter().enumerate() {
            assert_eq!(g.nits_at(f[0] + (i as f32 + 0.5) * cell, y), [v; 3], "square {i}");
            assert_eq!(g.nits_at(f[0] + i as f32 * cell + 0.02 * cell, y), [0.0; 3], "gap before {i}");
        }
        assert_eq!(g.nits_at(f[0] + 0.5 * cell, f[1] - 1.0), [0.0; 3]);
        assert!(f[3] <= g.area[3]);
    }

    /// The scene: a sky brighter at the horizon, the sun at the peak chosen, a dark ground, and
    /// nothing in it above the sun.
    #[test]
    fn the_scene_has_its_sun_at_the_peak_and_a_middling_sky() {
        let (w, h) = (1920u32, 1080u32);
        let g = Geometry::of(Pattern { step: Step::PaperWhite, nits: 203.0, peak: 800.0 }, (w, h), [1.0, 1.0]);
        assert_eq!(g.nits_at(0.74 * w as f32, 0.30 * h as f32), [800.0; 3]);
        let top = g.nits_at(5.0, 5.0)[1];
        assert!(top > 30.0 && top < 120.0, "{top}");
        let ground = g.nits_at(w as f32 / 2.0, 0.95 * h as f32)[1];
        assert!(ground < 15.0, "{ground}");
        let mut most = 0.0f32;
        for y in (0..h).step_by(7) {
            for x in (0..w).step_by(7) {
                most = most.max(g.nits_at(x as f32 + 0.5, y as f32 + 0.5).into_iter().fold(0.0, f32::max));
            }
        }
        assert!(most <= 800.0 + 1e-3, "{most}");
    }

    /// The constants are laid out as the pixel program's `Set` reads them.
    #[test]
    fn the_constants_are_where_the_program_reads_them() {
        let g = Geometry::of(Pattern { step: Step::Black, nits: 1.0, peak: 600.0 }, (2560, 1440), [1.0, 1.0]);
        let w = g.words();
        assert_eq!(w[0], 3);
        assert_eq!(f32::from_bits(w[3]), 600.0);
        assert_eq!(f32::from_bits(w[8]), g.frame[0]);
        assert_eq!(f32::from_bits(w[12]), BLACK_STEPS[0]);
        assert_eq!(f32::from_bits(w[19]), BLACK_STEPS[7]);
        assert_eq!((f32::from_bits(w[20]), f32::from_bits(w[21])), (2560.0, 1440.0));
    }

    /// The card fits every screen, and each part the mouse clicks is on it and is what is under
    /// its middle.
    #[test]
    fn the_card_fits_and_its_parts_take_the_clicks() {
        for output in [(1280u32, 720u32), (1920, 1080), (2560, 1440), (3440, 1440), (3840, 2160), (800, 600)] {
            for step in Step::ALL {
                let (c, shown) = paint(&sample(step), output);
                assert!(c.w <= output.0 && c.h * 3 <= output.1 * 2, "{output:?}: {}x{}", c.w, c.h);
                for &((x, y, w, h), hit) in shown.hits.iter().filter(|(_, h)| *h != Hit::Card) {
                    assert!(x >= -8.0 && y >= 0.0 && x + w <= WIDTH + 8.0 && y + h <= TALL, "{hit:?}");
                    assert_eq!(hit_in(&shown, (x + w / 2.0, y + h / 2.0)), Some(hit), "{output:?} {step:?}");
                }
                let has = |want: Hit| shown.hits.iter().any(|(_, h)| *h == want);
                assert!(has(Hit::Close) && (0..3).all(|i| has(Hit::Step(i))));
                assert!((1..5).all(|i| has(Hit::Button(i))), "{output:?} {step:?}: a key cannot be clicked");
                assert!(!has(Hit::Button(0)), "the adjusting key is words only");
                assert_eq!(has(Hit::Raise), step != Step::Black);
            }
        }
    }

    /// The black step's card is dim: nothing on it brighter than a third of white.
    #[test]
    fn the_black_steps_card_is_dim() {
        let (c, _) = paint(&sample(Step::Black), (1920, 1080));
        let brightest = super::super::straight(&c.px).iter().filter(|p| p[3] > 200).map(|p| p[0].max(p[1]).max(p[2])).max().unwrap_or(0);
        assert!(brightest <= 80, "{brightest}");
        let (c, _) = paint(&sample(Step::PaperWhite), (1920, 1080));
        let brightest = super::super::straight(&c.px).iter().filter(|p| p[3] > 200).map(|p| p[0].max(p[1]).max(p[2])).max().unwrap_or(0);
        assert!(brightest > 200, "{brightest}");
    }
}
