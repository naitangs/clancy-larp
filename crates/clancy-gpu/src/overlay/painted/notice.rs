//! The pipelines' progress as a card in the performance panels' look, in the middle of the top of
//! the output while the layer makes the title's pipelines (`crate::pipeline::make`): the build in
//! Clancy's red and what is being done, the count at the right, a bar in Clancy's red under them
//! and a line saying the game goes on once they are made. Painted on the progress thread itself
//! (a few times a second at most) and shown with [`show`].

use std::sync::Mutex;

use super::canvas::{Align, Canvas, Face, Type, measure, rounded_cover};
use super::medium::{ACCENT, LABEL, LINE, WHITE, ty};

// The layout, in reference units (pixels of a screen 941 high).
const PAD: f32 = 14.0;
const PAD_TOP: f32 = 10.0;
const PAD_BOTTOM: f32 = 11.0;
const RADIUS: f32 = 10.0;
/// The contents' least width: the bar is not a stub with a short title.
const LEAST: f32 = 330.0;
const GAP: f32 = 18.0;
/// The least scale: on a low screen the letters stay readable.
const LEAST_SCALE: f32 = 1.0;

const BRAND: Type = ty(Face::Names, 11.5, 400, 0.12, false);
const TITLE: Type = ty(Face::Large, 15.0, 600, 0.0, false);
const COUNT: Type = ty(Face::Figures, 15.0, 400, 0.0, true);
const PERCENT: Type = ty(Face::Ui, 11.0, 400, 0.0, false);
const HINT: Type = ty(Face::Ui, 11.5, 400, 0.0, false);

/// The card for `made` of `of` pipelines (`loading_cache`: loaded from the cache, not compiled)
/// on a screen `height` high, as a premultiplied picture.
pub(super) fn paint(made: u64, of: u64, loading_cache: bool, height: u32) -> Canvas {
    // (No smaller than at 941 lines: at 720 the line under the bar was 8 pixels high.)
    let k = super::small::scale(height).max(LEAST_SCALE);
    let wide = |t: Type, text: &str| measure(t.at(k), text) / k;
    let title = clancy_core::i18n::text(if loading_cache { "overlay.loading_pipelines" } else { "overlay.compiling_pipelines" });
    let hint = clancy_core::i18n::text("overlay.pipelines_hint");
    let count = format!("{made} / {of}");
    let share = if of == 0 { 1.0 } else { (made as f64 / of as f64).clamp(0.0, 1.0) as f32 };
    let percent = format!("{:.0}%", share * 100.0);

    let brand_w = wide(BRAND, "CLANCY N.");
    let left_w = brand_w + 8.0 + wide(TITLE, title);
    let right_w = wide(COUNT, &count) + 6.0 + wide(PERCENT, "100%");
    let inner = (left_w + GAP + right_w).max(wide(HINT, hint)).max(LEAST).ceil();
    let tall = PAD_TOP + 20.0 + 6.0 + 5.0 + 8.0 + 14.0 + PAD_BOTTOM;
    let (w, h) = (((inner + 2.0 * PAD) * k).ceil() as u32, (tall * k).ceil() as u32);
    let mut c = Canvas::new(w, h);
    let write = |c: &mut Canvas, x: f32, baseline: f32, t: Type, colour: [u8; 3], align: Align, text: &str| {
        c.write(x * k, baseline * k, t.at(k), colour, 1.0, align, text);
    };
    let (left, right) = (PAD, PAD + inner);
    let baseline = PAD_TOP + 15.0;
    write(&mut c, left, baseline, BRAND, ACCENT, Align::Left, "CLANCY N.");
    write(&mut c, left + brand_w + 8.0, baseline, TITLE, WHITE, Align::Left, title);
    let percent_w = wide(PERCENT, &percent);
    write(&mut c, right, baseline, PERCENT, LABEL, Align::Right, &percent);
    write(&mut c, right - percent_w - 6.0, baseline, COUNT, WHITE, Align::Right, &count);

    // The bar: a faint track, Clancy's red over the share made.
    let y = PAD_TOP + 20.0 + 6.0;
    let track = (left * k, y * k, inner * k, 5.0 * k);
    c.round_rect(track, 2.5 * k, LINE, 0.10);
    if share > 0.0 {
        c.round_rect((track.0, track.1, (track.2 * share).max(track.3), track.3), 2.5 * k, ACCENT, 1.0);
    }
    write(&mut c, left, y + 5.0 + 8.0 + 10.0, HINT, LABEL, Align::Left, hint);

    let card = (0.0, 0.0, w as f32, h as f32);
    let r = RADIUS * k;
    c.round_ring(card, r, (0.9 * k).max(1.0), LINE, 0.10);
    // The ground: the panels' colour, a little more solid than theirs (it says to wait).
    let ground = 0.6 + 0.35 * super::super::panels::opacity();
    super::shade(&mut c.px, w, |x, y| ground * rounded_cover(x as f32 + 0.5, y as f32 + 0.5, card, r));
    c
}

/// The output the card was last painted for.
static PAINTED_FOR: Mutex<Option<(u32, u32)>> = Mutex::new(None);

/// Shows the card for `made` of `of` pipelines at the top of the output from the next present on.
pub(crate) fn show(made: u64, of: u64, loading_cache: bool) {
    let output = super::super::output().unwrap_or((1920, 1080));
    let canvas = paint(made, of, loading_cache, output.1);
    let ready = super::super::ready(canvas.w, canvas.h, super::straight(&canvas.px), output, None);
    *PAINTED_FOR.lock().unwrap_or_else(|e| e.into_inner()) = Some(output);
    super::super::show_ready_at_top(ready);
}

/// Whether the card shown was painted for another output than the one drawn now.
pub(crate) fn stale() -> bool {
    let painted = *PAINTED_FOR.lock().unwrap_or_else(|e| e.into_inner());
    painted.is_some_and(|p| super::super::output().is_some_and(|now| now != p))
}

/// For pictures to look at without the game: the card at the top of a picture like a game's,
/// `output` large, as a PNG file.
#[cfg(test)]
pub(super) fn preview_png(made: u64, of: u64, loading_cache: bool, (w, h): (u32, u32)) -> Vec<u8> {
    let card = paint(made, of, loading_cache, h);
    let mut scene = super::a_scene(w, h);
    let at = super::super::anchored(super::super::Anchor::Top, (card.w, card.h), (w, h));
    super::lay_over(&mut scene, w, h, (card.w, card.h, &super::straight(&card.px)), at);
    let raw: Vec<u8> = scene.iter().flatten().copied().collect();
    crate::capture::png_rgb(w, h, &raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The card grows with the screen and keeps its least width.
    #[test]
    fn the_card_scales_with_the_screen() {
        let small = paint(120, 4000, false, 1080);
        let large = paint(120, 4000, false, 2160);
        assert!(large.w > small.w * 19 / 10 && large.h > small.h * 19 / 10, "{}x{} {}x{}", small.w, small.h, large.w, large.h);
        assert!(small.w as f32 >= (LEAST + 2.0 * PAD) * super::super::small::scale(1080) - 1.0);
    }

    /// Nothing made is an empty bar; all made a full one; none to make counts as all made.
    #[test]
    fn the_bar_shows_the_share_made() {
        let red = |c: &Canvas| c.px.chunks_exact(4).filter(|p| p[0] > 150 && p[1] < 80 && p[3] > 200).count();
        let none = paint(0, 4000, false, 1080);
        let half = paint(2000, 4000, false, 1080);
        let all = paint(4000, 4000, false, 1080);
        assert!(red(&half) > red(&none) + 100, "{} {}", red(&half), red(&none));
        assert!(red(&all) > red(&half) + 100, "{} {}", red(&all), red(&half));
        assert_eq!(red(&paint(0, 0, true, 1080)), red(&paint(7, 7, true, 1080)));
    }
}
