//! Fewer of the white points that flash in what shines (`reflection_sparkles`): before NVIDIA's upscaler gets the picture, a pixel that is suddenly much
//! brighter than it and those around it were is brought down to that. The engine's own upscaler does so by itself, NVIDIA's keeps such points as stars.
//! (`shaders/sparkles.hlsl` has the rule.) Off, there is nothing of it, and the upscaler gets the engine's picture.
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::passes::{Is, Pass, plain, texture, turn};

const CODE: &[u8] = include_bytes!("../../shaders/sparkles.dxil");
/// So many words it is given.
const WORDS: usize = 10;
/// So many times the brightest that was around it a pixel may be.
const MOST: f32 = 1.25;
/// How much what was there before weighs against what is there now.
const WEIGHT: f32 = 0.9;
/// How far the depth there may be from the pixel's, of it, and be the same thing.
const DEPTH: f32 = 0.1;
/// Brought down in so many pictures in a row, a pixel is let through: it is a light.
const RELEASE: u32 = 4;
const VALID: u32 = 1;
const INVERTED: u32 = 2;
/// Longer ago than this, what was there before says nothing any more.
const GAP: Duration = Duration::from_millis(250);
static ASKED: AtomicBool = AtomicBool::new(false);

/// The player wants fewer of them.
pub(crate) fn ask(on: bool) {
    ASKED.store(on, Relaxed);
}

/// A picture of the engine's for its upscaler.
pub(super) struct Picture<'a> {
    pub(super) colour: (&'a ID3D12Resource, DXGI_FORMAT),
    pub(super) depth: &'a ID3D12Resource,
    pub(super) vectors: &'a ID3D12Resource,
    pub(super) render: [u32; 2],
    pub(super) vectors_scale: [f32; 2],
    pub(super) vectors_at_output: bool,
    pub(super) inverted: bool,
    pub(super) reset: bool,
    pub(super) pre_exposure: f32,
}

struct Kept {
    pass: Pass,
    /// What the upscaler gets, and what it was made for.
    ours: ID3D12Resource,
    size: ([u32; 2], DXGI_FORMAT),
    /// What was there before and what is there now, in turn, both to be written.
    history: [ID3D12Resource; 2],
    render: [u32; 2],
    now: usize,
    last: Option<Instant>,
}

#[derive(Default)]
struct All {
    kept: Option<Kept>,
    left: Vec<(Instant, Kept)>,
    refused: bool,
}

static ALL: Mutex<Option<All>> = Mutex::new(None);

// SAFETY: D3D12's objects are free-threaded.
unsafe impl Send for Kept {}

impl Kept {
    fn new(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, size: ([u32; 2], DXGI_FORMAT), render: [u32; 2]) -> Result<Kept, String> {
        let pass = Pass::new(device, CODE, WORDS as u32, 3, 3)?;
        let history = [texture(device, render, DXGI_FORMAT_R32_UINT)?, texture(device, render, DXGI_FORMAT_R32_UINT)?];
        history.iter().for_each(|h| turn(list, h, Is::Home, Is::Written));
        Ok(Kept { pass, ours: texture(device, size.0, size.1)?, size, history, render, now: 0, last: None })
    }
}

/// Records it into `list`, which is open. The texture the upscaler is to get in the place of the engine's, at home; none: the engine's own.
pub(super) fn record(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, of: &Picture) -> Option<ID3D12Resource> {
    let wanted = ASKED.load(Relaxed);
    let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    if !wanted && all.is_none() {
        return None;
    }
    let all = all.get_or_insert_default();
    all.left.retain(|(since, _)| super::hooks::may_need(*since));
    if !wanted || all.refused || of.vectors_at_output {
        all.left.extend(all.kept.take().map(|kept| (Instant::now(), kept)));
        return None;
    }
    // SAFETY: a plain question.
    let desc = unsafe { of.colour.0.GetDesc() };
    let size = ([desc.Width as u32, desc.Height], of.colour.1);
    let render = [0, 1].map(|i| of.render[i].min(size.0[i]).max(1));
    if !all.kept.as_ref().is_some_and(|kept| kept.size == size && kept.render == render) {
        all.left.extend(all.kept.take().map(|kept| (Instant::now(), kept)));
        match Kept::new(device, list, size, render) {
            Ok(kept) => all.kept = Some(kept),
            Err(why) => {
                tracing::warn!("reflection_sparkles: nothing is done about them until the next start: {why}");
                all.refused = true;
                return None;
            }
        }
    }
    let kept = all.kept.as_mut()?;
    let valid = !of.reset && kept.last.replace(Instant::now()).is_some_and(|last| last.elapsed() <= GAP);
    let marks = if valid { VALID } else { 0 } | if of.inverted { INVERTED } else { 0 };
    let exposure = Some(of.pre_exposure).filter(|e| e.is_finite() && *e > 0.0).unwrap_or(1.0);
    let [across, down] = of.vectors_scale.map(|s| if s == 0.0 { 1.0 } else { s }.to_bits());
    let [k, weight, light, depth] = [MOST, WEIGHT, 1.0 / exposure, DEPTH].map(f32::to_bits);
    let words: [u32; WORDS] = [render[0], render[1], across, down, k, weight, light, depth, marks, RELEASE];
    // SAFETY: plain questions.
    let [depth, vectors] = [of.depth, of.vectors].map(|t| (t, plain(unsafe { t.GetDesc() }.Format)));
    let (before, after) = (&kept.history[kept.now], &kept.history[1 - kept.now]);
    turn(list, &kept.ours, Is::Home, Is::Written);
    // (What the run before wrote is there.)
    kept.history.iter().for_each(|h| turn(list, h, Is::Written, Is::Written));
    let writes = [(&kept.ours, size.1), (before, DXGI_FORMAT_R32_UINT), (after, DXGI_FORMAT_R32_UINT)];
    kept.pass.run(device, list, &words, &[Some(of.colour), Some(depth), Some(vectors)], &writes, render.map(|n| n.div_ceil(8)));
    turn(list, &kept.ours, Is::Written, Is::Home);
    kept.now = 1 - kept.now;
    Some(kept.ours.clone())
}

#[cfg(test)]
#[path = "sparkles_tests.rs"]
mod tests;
