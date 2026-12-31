//! A performance warning as a card in the performance panels' look, in the middle of the top of
//! the output (under the pipelines' progress while it shows; `crate::overlay::warnings`): an
//! amber dot, the build in Clancy's red and what is wrong, a cross at the right; under them what
//! happens with the figures, what to change, and how to close it. Painted on the warnings' thread
//! and shown with [`show`]; it is small, never near the middle of the screen, and goes by itself.

use super::canvas::{Align, Canvas, Face, Type, measure, rounded_cover};
use super::medium::{ACCENT, AMBER, LABEL, LINE, QUIET, SOFT, WHITE, ty};

// The layout, in reference units (pixels of a screen 941 high).
const PAD: f32 = 14.0;
const PAD_TOP: f32 = 10.0;
const PAD_BOTTOM: f32 = 10.0;
const RADIUS: f32 = 10.0;
/// The contents' least and most width: long texts break into lines.
const LEAST: f32 = 330.0;
const MOST: f32 = 470.0;
/// The lines of each text at most (a longer one is cut with "…").
const MOST_LINES: usize = 3;
/// The least scale: on a low screen the letters stay readable (as the pipelines' card's).
const LEAST_SCALE: f32 = 1.0;
/// The cross's size and the room kept for it at the right of the title.
const CROSS: f32 = 9.0;
const CROSS_ROOM: f32 = 22.0;
const DOT: f32 = 7.0;

const BRAND: Type = ty(Face::Names, 11.5, 400, 0.12, false);
const TITLE: Type = ty(Face::Large, 15.0, 600, 0.0, false);
const BODY: Type = ty(Face::Ui, 12.5, 400, 0.0, false);
const HINT: Type = ty(Face::Ui, 11.0, 400, 0.0, false);
const LINE_H: f32 = 17.0;
const HINT_H: f32 = 15.0;

/// What a card says: its title, what happens (with the figures), what to change, and how to
/// close it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Words {
    pub title: String,
    pub what: String,
    pub action: String,
    pub close: String,
}

/// `text` set as `t` (at the scale `k`) broken into lines no wider than `room` reference units,
/// between words (or between the letters of a text in Chinese; never at a no-break space); at
/// most `most`, the last cut
/// with "…" if more were needed.
fn wrap(t: Type, k: f32, text: &str, room: f32, most: usize) -> Vec<String> {
    let wide = |s: &str| measure(t.at(k), s) / k;
    let cjk = text.chars().any(|c| clancy_core::i18n::char_width(c) > 1);
    let pieces: Vec<String> =
        if cjk { text.chars().map(String::from).collect() } else { text.split(' ').filter(|w| !w.is_empty()).map(|w| format!("{w} ")).collect() };
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for p in pieces {
        let next = format!("{line}{p}");
        if !line.trim().is_empty() && wide(next.trim_end()) > room {
            lines.push(line.trim_end().to_owned());
            line = p;
        } else {
            line = next;
        }
    }
    if !line.trim().is_empty() {
        lines.push(line.trim_end().to_owned());
    }
    if lines.len() > most {
        let mut last: String = lines[most - 1].clone();
        while !last.is_empty() && wide(&format!("{last}\u{2026}")) > room {
            last.pop();
        }
        lines.truncate(most - 1);
        lines.push(format!("{}\u{2026}", last.trim_end()));
    }
    lines
}

/// The card saying `words` on a screen `height` high, as a premultiplied picture.
pub(super) fn paint(words: &Words, height: u32) -> Canvas {
    let k = super::small::scale(height).max(LEAST_SCALE);
    let wide = |t: Type, text: &str| measure(t.at(k), text) / k;
    let brand_w = wide(BRAND, "CLANCY N.");
    let head_w = DOT + 7.0 + brand_w + 8.0 + wide(TITLE, &words.title) + CROSS_ROOM;
    let body_w = wide(BODY, &words.what).max(wide(BODY, &words.action));
    let inner = head_w.max(body_w.min(MOST)).max(wide(HINT, &words.close)).clamp(LEAST, MOST).ceil();
    let what = wrap(BODY, k, &words.what, inner, MOST_LINES);
    let action = wrap(BODY, k, &words.action, inner, MOST_LINES);
    let close = wrap(HINT, k, &words.close, inner, 2);
    let tall = PAD_TOP + 20.0 + 6.0 + (what.len() + action.len()) as f32 * LINE_H + 4.0 + close.len() as f32 * HINT_H + PAD_BOTTOM;
    let (w, h) = (((inner + 2.0 * PAD) * k).ceil() as u32, (tall * k).ceil() as u32);
    let mut c = Canvas::new(w, h);
    let write = |c: &mut Canvas, x: f32, baseline: f32, t: Type, colour: [u8; 3], text: &str| {
        c.write(x * k, baseline * k, t.at(k), colour, 1.0, Align::Left, text);
    };
    let (left, right) = (PAD, PAD + inner);
    let baseline = PAD_TOP + 15.0;
    // The amber dot: something to look at, not an error.
    let dot_y = baseline - 5.0 - DOT / 2.0;
    c.round_rect((left * k, dot_y * k, DOT * k, DOT * k), DOT * k / 2.0, AMBER, 1.0);
    let mut x = left + DOT + 7.0;
    write(&mut c, x, baseline, BRAND, ACCENT, "CLANCY N.");
    x += brand_w + 8.0;
    let title_room = right - CROSS_ROOM - x;
    let title = fit(TITLE, k, &words.title, title_room);
    write(&mut c, x, baseline, TITLE, WHITE, &title);
    // The cross at the right of the title.
    let (cx, cy) = (right - CROSS / 2.0, baseline - 5.0);
    let r = CROSS / 2.0;
    for (a, b) in [((cx - r, cy - r), (cx + r, cy + r)), ((cx - r, cy + r), (cx + r, cy - r))] {
        c.polyline(&[(a.0 * k, a.1 * k), (b.0 * k, b.1 * k)], &[SOFT], 1.5 * k, 0.9);
    }
    let mut y = PAD_TOP + 20.0 + 6.0;
    for line in &what {
        y += LINE_H;
        write(&mut c, left, y - 4.0, BODY, LABEL, line);
    }
    for line in &action {
        y += LINE_H;
        write(&mut c, left, y - 4.0, BODY, WHITE, line);
    }
    y += 4.0;
    for line in &close {
        y += HINT_H;
        write(&mut c, left, y - 3.0, HINT, QUIET, line);
    }

    let card = (0.0, 0.0, w as f32, h as f32);
    let r = RADIUS * k;
    c.round_ring(card, r, (0.9 * k).max(1.0), LINE, 0.10);
    // The ground: the panels' colour, as solid as the pipelines' card's (it is read, then goes).
    let ground = 0.6 + 0.35 * super::super::panels::opacity();
    super::shade(&mut c.px, w, |x, y| ground * rounded_cover(x as f32 + 0.5, y as f32 + 0.5, card, r));
    c
}

/// `text` cut with "…" to fit `room` reference units.
fn fit(t: Type, k: f32, text: &str, room: f32) -> String {
    let wide = |s: &str| measure(t.at(k), s) / k;
    if wide(text) <= room {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() && wide(&format!("{}\u{2026}", chars.iter().collect::<String>().trim_end())) > room {
        chars.pop();
    }
    format!("{}\u{2026}", chars.iter().collect::<String>().trim_end())
}

/// The card saying `words` painted for the output drawn now and made ready to show
/// (`crate::overlay::show_ready_warning`); `stale` is called once if the output changes before
/// it shows.
pub(crate) fn ready(words: &Words, stale: Box<dyn Fn() + Send + Sync>) -> std::sync::Arc<super::super::Ready> {
    let output = super::super::output().unwrap_or((1920, 1080));
    let canvas = paint(words, output.1);
    super::super::ready(canvas.w, canvas.h, super::straight(&canvas.px), output, Some(stale))
}

/// For pictures to look at without the game: the card under the pipelines' card (`progress`:
/// made and of, or none) on a picture like a game's, `output` large, as a PNG file.
#[cfg(test)]
pub(super) fn preview_png(words: &Words, progress: Option<(u64, u64)>, (w, h): (u32, u32)) -> Vec<u8> {
    use super::super::{Anchor, anchored, below_top};
    let mut scene = super::a_scene(w, h);
    let mut top_bottom = 0;
    if let Some((made, of)) = progress {
        let top = super::notice::paint(made, of, false, h);
        let at = anchored(Anchor::Top, (top.w, top.h), (w, h));
        super::lay_over(&mut scene, w, h, (top.w, top.h, &super::straight(&top.px)), at);
        top_bottom = at.1 + top.h;
    }
    let card = paint(words, h);
    let at = (w.saturating_sub(card.w) / 2, below_top(top_bottom, h));
    super::lay_over(&mut scene, w, h, (card.w, card.h, &super::straight(&card.px)), at);
    let raw: Vec<u8> = scene.iter().flatten().copied().collect();
    crate::capture::png_rgb(w, h, &raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(what: &str) -> Words {
        Words {
            title: "Card memory almost full".into(),
            what: what.into(),
            action: "F10 › Upscaling › Texture detail: one level down.".into(),
            close: "Shift+F9 or a click closes this.".into(),
        }
    }

    /// The card keeps to its widths and grows down with longer texts, never past its lines.
    #[test]
    fn the_card_breaks_long_texts_into_a_few_lines() {
        let k = super::super::small::scale(1080).max(LEAST_SCALE);
        let short = paint(&words("7.4 of 7.6 GB in use."), 1080);
        let long = paint(&words(&"Textures may blur and the game may hitch. ".repeat(4)), 1080);
        let huge = paint(&words(&"Textures may blur and the game may hitch. ".repeat(40)), 1080);
        assert!(short.w as f32 >= (LEAST + 2.0 * PAD) * k - 1.0, "{}", short.w);
        assert!(long.w as f32 <= (MOST + 2.0 * PAD) * k + 1.0, "{}", long.w);
        assert!(long.h > short.h, "{} {}", long.h, short.h);
        assert_eq!(huge.h, paint(&words(&"Textures may blur and the game may hitch. ".repeat(80)), 1080).h);
        let lines = wrap(BODY, k, &"Textures may blur and the game may hitch. ".repeat(40), MOST, MOST_LINES);
        assert_eq!(lines.len(), MOST_LINES);
        assert!(lines[MOST_LINES - 1].ends_with('\u{2026}'));
    }

    /// A text in Chinese breaks between its letters.
    #[test]
    fn chinese_breaks_between_letters() {
        let k = 1.0;
        let lines = wrap(BODY, k, &"显存几乎已满".repeat(20), 200.0, MOST_LINES);
        assert!(lines.len() >= 2, "{lines:?}");
        assert!(lines.iter().all(|l| measure(BODY, l) <= 200.0 + 1.0 || l.ends_with('\u{2026}')));
    }

    /// The card stays small: no more than two fifths of the width (at 720p, where its letters
    /// keep their least size) with long texts, and its bottom far above the middle, under the
    /// pipelines' card.
    #[test]
    fn the_card_stays_off_the_middle() {
        for (w, h) in [(1280u32, 720u32), (1920, 1080), (3840, 2160)] {
            let card = paint(&words(&"Textures may blur and the game may hitch. ".repeat(3)), h);
            assert!(card.w * 5 <= w * 2 + 10, "{w}x{h}: {}", card.w);
            let top = super::super::notice::paint(1, 2, false, h);
            let under = super::super::super::below_top(super::super::super::card_margin(h) + top.h, h);
            assert!(under + card.h < h * 2 / 5, "{w}x{h}: {} + {}", under, card.h);
        }
    }
}
