//! The small card: the build at its top in Clancy's red; under it how many frames a second, large, and while some are generated the game's own beside
//! it, small, in a green outline (the large figure is then what the screen shows); unless it is hidden, how long a frame takes and the slowest hundredth at the
//! right, and the last frames as a line under them.

use super::canvas::{Align, Canvas, Face, Type, measure, rounded_cover};
use super::medium::{ACCENT, GREEN, LABEL, LINE, QUIET, WHITE, plot, ty};
use super::told::{self, Told};
use super::{Frame, ground};

/// The reference's height: layouts are drawn for a screen of this many pixels and scaled to the
/// screen's own.
const REF_H: f32 = 941.0;

/// Reference units to pixels for a screen `height` high.
pub(super) fn scale(height: u32) -> f32 {
    (height as f32 / REF_H).max(0.5)
}

/// The frames the line under the figures has room for.
pub(super) const FRAMES: usize = 96;

// The layout, in reference units.
/// Between the card's sides and its contents, above them and below them.
const PAD: f32 = 10.0;
const PAD_TOP: f32 = 8.0;
const PAD_BOTTOM: f32 = 9.0;
const RADIUS: f32 = 8.0;
/// The contents' least width with the frame time and the 1 % low: the line under them is not a
/// stub when the rate is short.
const LEAST: f32 = 168.0;
/// The least room between the rate and the figures at its right.
const GAP: f32 = 14.0;
/// The build's baseline below the contents' top, and the rate's top below it.
const BRAND_BASE: f32 = 9.0;
const BRAND_ROW: f32 = 13.0;
/// The rate's baseline below its top, and its row's height.
const RATE_BASE: f32 = 24.0;
const RATE_ROW: f32 = 25.0;
/// The frame time's baseline above the rate's (the 1 % low's is the rate's).
const TIME_RISE: f32 = 14.0;
/// The line of frame times: the room above it and its height.
const SPARK_GAP: f32 = 4.0;
const SPARK_H: f32 = 16.0;

const BRAND: Type = ty(Face::Names, 10.5, 400, 0.12, false);
const BUILD: Type = ty(Face::Ui, 10.0, 400, 0.0, false);
const RATE: Type = ty(Face::Large, 32.0, 600, 0.0, true);
const RATE_UNIT: Type = ty(Face::Names, 12.0, 400, 0.1, false);
const PILL: Type = ty(Face::Names, 10.0, 400, 0.06, false);
const FIG: Type = ty(Face::Figures, 13.5, 400, 0.0, true);
const UNIT: Type = ty(Face::Ui, 10.5, 400, 0.0, false);

/// The small card for `s` on a screen `height` high (scaled as the medium card is, times the
/// menu's size), as a premultiplied picture; `widest` is the widest its contents were while it
/// shows, with the detail hidden and shown, kept by the caller.
pub(super) fn paint(s: &Told, height: u32, frame: &Frame, widest: &mut [f32; 2]) -> Canvas {
    card(s, scale(height) * frame.scale, frame, &mut widest[usize::from(frame.detail)])
}

/// The card for `s` at a scale of `k`, with the frame time, the 1 % low and the line of frame
/// times where `detail`; it does not narrow below `widest`, which it raises to its own width.
fn card(s: &Told, k: f32, frame: &Frame, widest: &mut f32) -> Canvas {
    let detail = frame.detail;
    let wide = |t: Type, text: &str| measure(t.at(k), text) / k;
    // The large number is what the screen shows while frame generation runs, the title's own rate
    // small beside it (`perf::headline`).
    let (fps, ms) = s.rate.unwrap_or_default();
    let head = told::headline(f64::from(fps), s.shown);
    let rate = if s.rate.is_some() { format!("{:.0}", head.big) } else { "-".to_owned() };
    let shown = head.small.map(told::pill);
    let time = if ms < 99.95 { format!("{ms:.1}") } else { format!("{ms:.0}") };
    // (Until a hundred frames count, a dash in the 1 % low's place.)
    let low = s.lows.map_or("-".to_owned(), |l| format!("{:.0}", 1000.0 / l[0].max(0.001)));
    let low_label = clancy_native_core::i18n::text("card.1pct_low");

    // What each part needs of width: the play time at the right of the build.
    let name_w = wide(BRAND, "CLANCY N.");
    let playtime_w = s.playtime.as_deref().map_or(0.0, |t| GAP + wide(BUILD, t));
    let brand_w = name_w + 5.0 + wide(BUILD, super::VERSION) + playtime_w;
    let rate_w = wide(RATE, &rate);
    let unit_w = wide(RATE_UNIT, "FPS");
    let pill_w = shown.as_deref().map_or(0.0, |t| wide(PILL, t) + 9.0);
    let left_w = rate_w + 6.0 + unit_w + if shown.is_some() { 10.0 + pill_w } else { 0.0 };
    let ms_w = wide(UNIT, "ms");
    let time_w = wide(FIG, &time) + 2.5 + ms_w;
    let low_fig_w = wide(FIG, &low);
    let low_w = wide(UNIT, low_label) + 4.0 + low_fig_w;
    let need = if detail { brand_w.max(left_w + GAP + time_w.max(low_w)).max(LEAST) } else { brand_w.max(left_w) };
    let inner = need.max(*widest).ceil();
    *widest = inner;
    let tall = PAD_TOP + BRAND_ROW + RATE_ROW + if detail { SPARK_GAP + SPARK_H } else { 0.0 } + PAD_BOTTOM;

    let (w, h) = (((inner + 2.0 * PAD) * k).ceil() as u32, (tall * k).ceil() as u32);
    let mut c = Canvas::new(w, h);
    let (left, right) = (PAD, PAD + inner);
    let write = |c: &mut Canvas, x: f32, baseline: f32, t: Type, colour: [u8; 3], align: Align, text: &str| {
        c.write(x * k, baseline * k, t.at(k), colour, 1.0, align, text);
    };

    // The build, so a screenshot of the panel says which version a player runs.
    let baseline = PAD_TOP + BRAND_BASE;
    write(&mut c, left, baseline, BRAND, ACCENT, Align::Left, "CLANCY N.");
    write(&mut c, left + name_w + 5.0, baseline, BUILD, LABEL, Align::Left, super::VERSION);
    if let Some(time) = &s.playtime {
        write(&mut c, right, baseline, BUILD, LABEL, Align::Right, time);
    }

    // The rate, its unit in Clancy's red, and with frame generation the title's own rate small.
    let top = PAD_TOP + BRAND_ROW;
    let baseline = top + RATE_BASE;
    let colour = if head.big > 0.0 { WHITE } else { QUIET };
    write(&mut c, left, baseline, RATE, colour, Align::Left, &rate);
    let mut x = left + rate_w + 6.0;
    write(&mut c, x, baseline, RATE_UNIT, ACCENT, Align::Left, "FPS");
    x += unit_w;
    if let Some(shown) = &shown {
        x += 10.0;
        let rect = (x * k, (baseline - 11.0) * k, pill_w * k, 14.0 * k);
        c.round_rect(rect, 4.0 * k, GREEN, 0.14);
        c.round_ring(rect, 4.0 * k, (0.9 * k).max(1.0), GREEN, 0.55);
        write(&mut c, x + 4.5, baseline - 0.5, PILL, GREEN, Align::Left, shown);
    }

    if detail {
        // The frame time over the 1 % low, against the right edge.
        let up = baseline - TIME_RISE;
        write(&mut c, right, up, UNIT, LABEL, Align::Right, "ms");
        write(&mut c, right - ms_w - 2.5, up, FIG, WHITE, Align::Right, &time);
        write(&mut c, right, baseline, FIG, if s.lows.is_some() { WHITE } else { LABEL }, Align::Right, &low);
        write(&mut c, right - low_fig_w - 4.0, baseline, UNIT, LABEL, Align::Right, low_label);

        // The last frames' times across the card, as the medium card's graph without its guides.
        let rect = (left * k, (top + RATE_ROW + SPARK_GAP) * k, inner * k, SPARK_H * k);
        c.round_rect(rect, 4.0 * k, LINE, 0.035);
        plot(&mut c, rect, 4.0 * k, k, &s.times[s.times.len().saturating_sub(FRAMES)..], FRAMES, 1.3, false);
    }

    let card = (0.0, 0.0, w as f32, h as f32);
    let r = RADIUS * k;
    c.round_ring(card, r, (0.9 * k).max(1.0), LINE, 0.10);
    // The ground under it all, as the medium card's: the menu's colour, darker as the menu's shade
    // is, never quite clear.
    ground(&mut c, frame, |x, y| rounded_cover(x, y, card, r));
    c
}

