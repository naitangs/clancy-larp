//! How the game runs, in a corner of the picture, as Clancy shows it: F9 goes through its sizes (a small card, the whole one, nothing), F3 has the
//! whole one or nothing.
//!
//! All of it happens on the panels' thread, twice a second while it is open ([`EVERY`]); what a hardware monitor shows comes from a thread of its own
//! ([`sensors`]).
pub(in crate::panels) mod canvas;
pub(super) mod card;
pub(super) mod line;
mod look;
pub(in crate::panels) mod medium;
mod sensors;
mod small;
mod specs;
pub(super) mod temps;
mod told;

pub(super) fn pc() -> String {
    specs::line()
}

use std::sync::Arc;
use std::time::Duration;

use clancy_native_core::i18n;
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::Pane;
use super::figures::Figures;
use super::page::Colour;
use crate::{player, render, settings};
use canvas::Canvas;
pub(crate) use look::set;
use look::{End, Look, Part};
use told::{Told, Vram};

/// How often there are new figures.
pub(super) const EVERY: Duration = Duration::from_millis(500);
/// The build, so that a picture of the card says which one a player has.
const VERSION: &str = match option_env!("CLANCY_BUILD_ID") {
    Some(build) => build,
    None => env!("CARGO_PKG_VERSION"),
};
/// The slowest hundredth of fewer frames than this says little.
const ENOUGH: usize = 100;

/// How much there is of the figures after F3 (0: nothing, 1: the small card, 2: all): all if there was nothing, else nothing.
pub(super) fn shown_or_not(now: u8) -> u8 {
    if now == 0 { 2 } else { 0 }
}

/// How the player wants the cards.
struct Frame {
    /// How much larger than usual.
    scale: f32,
    /// How dark the ground is, and its colours at the corners (top left, top right, bottom left, bottom right).
    opacity: f32,
    colours: &'static [Colour; 4],
    /// The small one says more than how fast it is.
    detail: bool,
    look: Look,
}

impl Frame {
    fn of(look: Look) -> Frame {
        let percent = look.percent.map_or(1.0, |p| p as f32 / 100.0);
        Frame { scale: settings::panel_scale() * percent, opacity: look.opacity, colours: look.colours(), detail: look.detail, look }
    }

    fn has(&self, part: Part) -> bool {
        self.look.has(part)
    }

    /// Where a card of this size lies in the picture.
    fn place(&self, size: [u32; 2], picture: [u32; 2]) -> [u32; 2] {
        let corner = self.look.corner.unwrap_or([if settings::panel_left() { End::Near } else { End::Far }, End::Near]);
        let margin = (14 * picture[1]).div_ceil(941);
        std::array::from_fn(|i| corner[i].begins(picture[i].saturating_sub(size[i]), margin))
    }

    fn pane(&self, card: &Canvas, picture: [u32; 2]) -> Pane {
        let size = [card.w, card.h];
        Pane { at: self.place(size, picture), size, texels: card.texels() }
    }
}

/// Lays the ground under what is drawn, as strong at a texel as `shape` says (0 to 1), and never quite clear.
fn ground(card: &mut Canvas, frame: &Frame, shape: impl Fn(f32, f32) -> f32) {
    lay(card, frame.colours, 0.5 + 0.45 * frame.opacity, shape);
}

/// The panels' ground with round corners under a card of another panel's.
pub(super) fn under(card: &mut Canvas, strength: f32, r: f32) {
    let (w, h) = (card.w as f32, card.h as f32);
    // (Only the corners are not whole.)
    let shape = |x: f32, y: f32| if (x > r && x < w - r) || (y > r && y < h - r) { 1.0 } else { canvas::rounded_cover(x, y, (0.0, 0.0, w, h), r) };
    lay(card, look::now().colours(), strength, shape);
}

fn lay(card: &mut Canvas, colours: &[Colour; 4], strength: f32, shape: impl Fn(f32, f32) -> f32) {
    let (w, h) = (card.w as usize, card.h as usize);
    let [a, b, c, d] = colours.map(|colour| colour.map(f32::from));
    for (i, p) in card.px.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % w, i / w);
        let under = strength * shape(x as f32 + 0.5, y as f32 + 0.5) * (1.0 - f32::from(p[3]) / 255.0);
        if under <= 0.0 {
            continue;
        }
        let (fx, fy) = (x as f32 / (w.max(2) - 1) as f32, y as f32 / (h.max(2) - 1) as f32);
        for i in 0..3 {
            let (top, bottom) = (a[i] + (b[i] - a[i]) * fx, c[i] + (d[i] - c[i]) * fx);
            p[i] = (f32::from(p[i]) + under * (top + (bottom - top) * fy) + 0.5) as u8;
        }
        p[3] = (f32::from(p[3]) + under * 255.0 + 0.5) as u8;
    }
}

/// The game's memory that is in the PC's, the PC's that is used, all of it; and what the game has asked for.
fn memory() -> Option<([u64; 3], u64)> {
    let mut game = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: questions about this process and the system; both structures say how large they are.
    unsafe {
        let mut all: MEMORYSTATUSEX = std::mem::zeroed();
        all.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        let own = windows::Win32::Foundation::HANDLE(GetCurrentProcess());
        let known = K32GetProcessMemoryInfo(own, &mut game, game.cb).as_bool() && GlobalMemoryStatusEx(&mut all) != 0;
        known.then(|| ([game.WorkingSetSize as u64, all.ullTotalPhys - all.ullAvailPhys, all.ullTotalPhys], game.PagefileUsage as u64))
    }
}

/// What both cards say; what only the whole one does if `all`.
fn told(numbers: &Figures, all: bool, picture: [u32; 2]) -> Told {
    let told = Told {
        playtime: player::playtime::minutes().map(|m| told::playtime(m.session, m.total)),
        rate: numbers.frame.filter(|&ms| ms > 0.0).map(|ms| (1000.0 / ms, ms)),
        shown: numbers.shown.map(f64::from),
        times: numbers.last.clone(),
        lows: numbers.slow.filter(|_| numbers.last.len() >= ENOUGH),
        ..Told::default()
    };
    if !all {
        return told;
    }
    let made = render::figures::made(picture);
    let (rays, lacks) = told::reconstruction(&made.reconstruction);
    let mut upscaler = made.upscaler.map_or_else(|| i18n::text("card.game_own").to_owned(), |_| made.upscaler_named.clone()) + rays;
    if let Some([asked, shown]) = numbers.less {
        upscaler += &format!(" + {} {shown}x / {asked}x", i18n::text("card.frame_gen"));
    } else if numbers.shown.is_some() {
        upscaler += &match render::generate::runs() {
            Some((name, each)) => format!(" + {name} {} {each}x", i18n::text("card.frame_gen")),
            None => format!(" + {}", i18n::text("card.frame_gen")),
        };
    }
    let (ram, commit) = memory().unzip();
    Told {
        hardware: sensors::hardware(),
        reading: sensors::latest().unwrap_or_default(),
        busy: numbers.card,
        lanes: temps::few_lanes(),
        render: made.upscaler.map(|(_, drawn)| (drawn, (made.output[0] > 0).then(|| (100.0 * drawn[0] as f32 / made.output[0] as f32).round() as u32))),
        output: made.output,
        hdr: made.hdr,
        upscaler,
        lacks: lacks || numbers.less.is_some(),
        reflex: made.reflex,
        holds: render::reflex::holds(),
        ram,
        commit: commit.unwrap_or(0),
        vram: render::figures::memory().map(|groups| {
            let groups = groups.map(|[used, given]| [given, used]);
            Vram { groups, pools: told::pools(groups[0], &render::figures::kept()) }
        }),
        strayed: render::strayed::bytes() >= render::strayed::WORTH_A_WORD,
        pipelines: render::figures::counted().pipelines,
        waiting: numbers.waiting,
        ..told
    }
}

/// The cards while one is open: how wide each has been, for one that grew stays so.
#[derive(Default)]
pub(super) struct Overlay {
    small: [f32; 2],
    whole: f32,
}

impl Overlay {
    /// The card with these figures for a picture of this size: the whole one, or the small one.
    pub(super) fn pane(&mut self, numbers: &Figures, all: bool, picture: [u32; 2]) -> Arc<Pane> {
        self.painted(&told(numbers, all, picture), all, &Frame::of(look::now()), picture)
    }

    fn painted(&mut self, told: &Told, all: bool, frame: &Frame, picture: [u32; 2]) -> Arc<Pane> {
        let card = if all { medium::paint(told, picture[1], frame, &mut self.whole) } else { small::paint(told, picture[1], frame, &mut self.small) };
        Arc::new(frame.pane(&card, picture))
    }
}

#[cfg(test)]
mod tests;
