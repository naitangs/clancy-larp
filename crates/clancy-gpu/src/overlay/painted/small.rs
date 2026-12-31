//! The small performance panel as a card: the medium card's top, smaller, of the same dark
//! translucent ground, rounded corners and faint border. The build at its top in Clancy's red;
//! under it the frame rate, large, with its unit and, with frame generation, the title's own rate
//! small in a green outline (the large rate is then what the screen shows, `perf::headline`);
//! unless hidden, the frame time and the 1 % low at the right of the rate
//! and a line of the last frames' times under them, coloured as the medium card's graph. Painted
//! from a [`Snapshot`] on the panel's own thread (`painted::paint_loop`).

use super::super::panels::{self, Part};
use super::super::perf;
use super::canvas::{Align, Canvas, Face, Type, measure, rounded_cover};
use super::medium::{ACCENT, GREEN, LABEL, LINE, QUIET, WHITE, plot, ty};
use super::paint::Snapshot;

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

/// The build, at the card's top.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The small card for `s` on a screen `height` high (scaled as the medium card is, times the
/// menu's size), as a premultiplied picture; `widest` is the widest its contents were while it
/// shows, with the detail hidden and shown, kept by the caller.
pub(super) fn paint(s: &Snapshot, height: u32, widest: &mut [f32; 2]) -> Canvas {
    let detail = panels::shows(Part::SmallDetail);
    card(s, scale(height) * panels::scale(), detail, &mut widest[usize::from(detail)])
}

/// The card for `s` at a scale of `k`, with the frame time, the 1 % low and the line of frame
/// times where `detail`; it does not narrow below `widest`, which it raises to its own width.
fn card(s: &Snapshot, k: f32, detail: bool, widest: &mut f32) -> Canvas {
    let wide = |t: Type, text: &str| measure(t.at(k), text) / k;
    // The large number is what the screen shows while frame generation runs, the title's own rate
    // small beside it (`perf::headline`).
    let head = perf::headline(s.fps, s.shown, perf::big());
    let rate = format!("{:.0}", head.big);
    let shown = head.small.map(perf::Small::pill);
    let ms = s.frame_ms;
    let time = if ms < 99.95 { format!("{ms:.1}") } else { format!("{ms:.0}") };
    // (Until a hundred frames count, a dash in the 1 % low's place.)
    let low = if s.counted { format!("{:.0}", s.low1_fps) } else { "-".to_owned() };
    let low_label = clancy_core::i18n::text("perf.1pct_low");

    // What each part needs of width: the play time at the right of the build.
    let name_w = wide(BRAND, "CLANCY N.");
    let playtime_w = s.playtime.as_deref().map_or(0.0, |t| GAP + wide(BUILD, t));
    let brand_w = name_w + 5.0 + wide(BUILD, VERSION) + playtime_w;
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
    write(&mut c, left + name_w + 5.0, baseline, BUILD, LABEL, Align::Left, VERSION);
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
        write(&mut c, right, baseline, FIG, if s.counted { WHITE } else { LABEL }, Align::Right, &low);
        write(&mut c, right - low_fig_w - 4.0, baseline, UNIT, LABEL, Align::Right, low_label);

        // The last frames' times across the card, as the medium card's graph without its guides.
        let rect = (left * k, (top + RATE_ROW + SPARK_GAP) * k, inner * k, SPARK_H * k);
        c.round_rect(rect, 4.0 * k, LINE, 0.035);
        plot(&mut c, rect, 4.0 * k, k, &s.times, FRAMES, 1.3, false);
    }

    let card = (0.0, 0.0, w as f32, h as f32);
    let r = RADIUS * k;
    c.round_ring(card, r, (0.9 * k).max(1.0), LINE, 0.10);
    // The ground under it all, as the medium card's: the menu's colour, darker as the menu's shade
    // is, never quite clear.
    let ground = 0.5 + 0.45 * panels::opacity();
    super::shade(&mut c.px, w, |x, y| ground * rounded_cover(x as f32 + 0.5, y as f32 + 0.5, card, r));
    c
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Figures as a steady run gives them, with frame generation or without: the same each time.
    pub(in crate::overlay) fn sample(generation: bool) -> Snapshot {
        // A steady 72 fps with a little jitter, a hitch and a slow patch.
        let times = (0..FRAMES)
            .map(|i| {
                let wobble = ((i as f32 * 0.7).sin() * 0.9) + ((i as f32 * 2.3).cos() * 0.5);
                match i {
                    30 => 31.0,
                    31 => 19.0,
                    70..=73 => 21.5,
                    _ => 13.8 + wobble,
                }
            })
            .collect();
        Snapshot {
            playtime: Some(super::super::super::perf::playtime_text(42, Some(1865))),
            fps: 72.4,
            frame_ms: 13.8,
            low1_fps: 46.0,
            shown: generation.then_some(144.6),
            counted: true,
            times,
            height: 1080,
        }
    }

    /// Paints the card over a scene at 1920x1080, without frame generation and with it, and writes
    /// `target/perf-panel-small-preview.png` and `target/perf-panel-small-preview-fg.png`.
    #[test]
    #[ignore = "writes pictures to look at: cargo test -p clancy-gpu perf_panel_small_preview -- --ignored"]
    fn perf_panel_small_preview() {
        let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        for (generation, name) in [(false, "perf-panel-small-preview.png"), (true, "perf-panel-small-preview-fg.png")] {
            let (w, h) = (1920u32, 1080u32);
            let card = paint(&sample(generation), h, &mut [0.0; 2]);
            let px = super::super::over_a_scene(w, h, &card);
            let raw: Vec<u8> = px.iter().flatten().copied().collect();
            std::fs::create_dir_all(&target).expect("target folder");
            std::fs::write(target.join(name), crate::capture::png_rgb(w, h, &raw)).expect("written");
        }
    }

    /// Hidden, the detail takes its room with it: the card is narrower and shorter.
    #[test]
    fn the_detail_hidden_makes_the_card_smaller() {
        // (Without the play time, whose line at the top would set the width.)
        let s = Snapshot { playtime: None, ..sample(false) };
        let with = card(&s, 1.0, true, &mut 0.0);
        let without = card(&s, 1.0, false, &mut 0.0);
        assert!(without.w < with.w, "{} < {}", without.w, with.w);
        assert!(without.h < with.h, "{} < {}", without.h, with.h);
    }

    /// The game's rate in the pill widens the card; it does not narrow again while it shows.
    #[test]
    fn the_card_does_not_narrow_while_it_shows() {
        let mut widest = 0.0;
        let mut s = Snapshot { playtime: None, ..sample(false) };
        let narrow = card(&s, 1.0, false, &mut widest).w;
        s.shown = Some(217.2);
        let wide = card(&s, 1.0, false, &mut widest).w;
        assert!(wide > narrow, "{wide} > {narrow}");
        s.shown = None;
        assert_eq!(card(&s, 1.0, false, &mut widest).w, wide);
    }

    /// The card grows with the screen and with the menu's size, as the medium one.
    #[test]
    fn the_card_scales_with_the_screen() {
        let s = sample(true);
        let small = card(&s, scale(1080), true, &mut 0.0);
        let large = card(&s, scale(2160), true, &mut 0.0);
        assert!(large.h > small.h * 19 / 10, "{} {}", large.h, small.h);
    }
}
