//! The card that tells the player something, in the look of the performance panels: a dot, the build in Clancy's red and what it is about; under them,
//! as far as there is any, a bar, what happens, and a line in small letters. The notices, the pipelines' progress and the window over a picture that
//! stands still are all painted by it.
use super::canvas::{Align, Canvas, Face, Type, measure};
use super::medium::{ACCENT, AMBER, LABEL, LINE, SOFT, WHITE, ty};
use super::{look, small, under};

// The layout, in reference units (pixels of a screen 941 high).
const PAD: f32 = 14.0;
const PAD_TOP: f32 = 10.0;
const PAD_BOTTOM: f32 = 11.0;
const RADIUS: f32 = 10.0;
/// The contents' most width, and the least when there is more than a line: long texts break.
const MOST: f32 = 470.0;
const LEAST: f32 = 330.0;
/// So many lines of a text at the most: a longer one is cut.
const MOST_LINES: usize = 6;
/// On a low screen the letters stay readable.
const LEAST_SCALE: f32 = 1.0;
const DOT: f32 = 7.0;
const GAP: f32 = 18.0;
const HEAD_H: f32 = 20.0;
const LINE_H: f32 = 17.0;
const HINT_H: f32 = 15.0;
const BAR_H: f32 = 5.0;

const BRAND: Type = ty(Face::Names, 11.5, 400, 0.12, false);
const TITLE: Type = ty(Face::Large, 15.0, 600, 0.0, false);
const COUNT: Type = ty(Face::Figures, 15.0, 400, 0.0, true);
const PERCENT: Type = ty(Face::Ui, 11.0, 400, 0.0, false);
const BODY: Type = ty(Face::Ui, 12.5, 400, 0.0, false);
const HINT: Type = ty(Face::Ui, 11.5, 400, 0.0, false);

/// What the dot says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::panels) enum Dot {
    #[default]
    None,
    /// Something to look at.
    Look,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::panels) struct Says {
    pub(in crate::panels) dot: Dot,
    pub(in crate::panels) title: String,
    /// At the right of the title: figures, and smaller ones behind them.
    pub(in crate::panels) count: String,
    pub(in crate::panels) percent: String,
    /// How full the bar is (0 to 1).
    pub(in crate::panels) bar: Option<f32>,
    pub(in crate::panels) body: String,
    pub(in crate::panels) hints: Vec<String>,
}

/// Letters that need no space between words.
fn breaks_anywhere(text: &str) -> bool {
    text.chars().any(|c| ('\u{2e80}'..'\u{fb00}').contains(&c) && !('\u{ac00}'..'\u{d7b0}').contains(&c))
}

/// `text` cut with "…" where it is wider than `room`.
fn fit(text: &str, room: f32, wide: &dyn Fn(&str) -> f32) -> String {
    if wide(text) <= room {
        return text.to_owned();
    }
    let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    let cut = |n: usize| format!("{}\u{2026}", text[..ends[n]].trim_end());
    // (As many letters as have room: a text gets wider with each.)
    let (mut fits, mut not) = (0, ends.len());
    while not - fits > 1 {
        let half = (fits + not) / 2;
        if wide(&cut(half)) <= room { fits = half } else { not = half }
    }
    cut(fits)
}

/// `text` in lines no wider than `room`, [`MOST_LINES`] at the most.
fn wrap(text: &str, room: f32, wide: &dyn Fn(&str) -> f32) -> Vec<String> {
    let pieces: Vec<&str> = if breaks_anywhere(text) { text.split_inclusive(|_: char| true).collect() } else { text.split_inclusive([' ', '\n']).collect() };
    let (mut lines, mut line) = (Vec::new(), String::new());
    for piece in pieces {
        if !line.trim().is_empty() && wide(format!("{line}{piece}").trim_end()) > room {
            lines.push(std::mem::take(&mut line).trim_end().to_owned());
        }
        line.push_str(piece);
        if piece.ends_with('\n') {
            lines.push(std::mem::take(&mut line).trim_end().to_owned());
        }
    }
    lines.push(line.trim_end().to_owned());
    lines.retain(|line| !line.is_empty());
    if lines.len() > MOST_LINES {
        let rest = lines.split_off(MOST_LINES - 1).join(" ");
        lines.push(fit(&rest, room, wide));
    }
    // (One word may be wider than all the room, as a path is.)
    lines.iter().map(|line| fit(line, room, wide)).collect()
}

/// Pixels a reference unit has on a picture `height` high.
pub(in crate::panels) fn scale(height: u32) -> f32 {
    small::scale(height).max(LEAST_SCALE) * look::now().percent.map_or(1.0, |n| n as f32 / 100.0)
}

/// How far cards are from the picture's edge and from each other.
pub(in crate::panels) fn margin(height: u32) -> u32 {
    (14 * height).div_ceil(941)
}

/// The card, `k` pixels a unit, and no wider than `most` pixels.
pub(in crate::panels) fn paint(says: &Says, k: f32, most: u32) -> Canvas {
    let k = k.min(most as f32 / (MOST + 2.0 * PAD)).max(0.5);
    let wide = |t: Type, text: &str| if text.is_empty() { 0.0 } else { measure(t.at(k), text) / k };
    let brand_x = if says.dot == Dot::None { 0.0 } else { DOT + 7.0 };
    let title_x = brand_x + wide(BRAND, "CLANCY") + 8.0;
    // (The percent keeps its room as it grows.)
    let percent_w = if says.percent.is_empty() { 0.0 } else { 6.0 + wide(PERCENT, "100%") };
    let right_w = if says.count.is_empty() { 0.0 } else { GAP + wide(COUNT, &says.count) + percent_w };
    let more = says.bar.is_some() || !says.body.is_empty() || !says.hints.is_empty();
    let texts = says.hints.iter().map(|hint| wide(HINT, hint)).fold(wide(BODY, &says.body), f32::max);
    let inner = (title_x + wide(TITLE, &says.title) + right_w).max(texts).clamp(if more { LEAST } else { 0.0 }, MOST).ceil();
    let body = wrap(&says.body, inner, &|s| wide(BODY, s));
    let hints: Vec<String> = says.hints.iter().flat_map(|hint| wrap(hint, inner, &|s| wide(HINT, s))).collect();

    let bar_h = if says.bar.is_some() { 6.0 + BAR_H } else { 0.0 };
    let room = |lines: usize, each: f32| if lines > 0 { 4.0 + lines as f32 * each } else { 0.0 };
    let tall = PAD_TOP + HEAD_H + bar_h + room(body.len(), LINE_H) + room(hints.len(), HINT_H) + PAD_BOTTOM;
    let mut c = Canvas::new(((inner + 2.0 * PAD) * k).ceil() as u32, (tall * k).ceil() as u32);
    let write = |c: &mut Canvas, x: f32, baseline: f32, t: Type, colour: [u8; 3], align: Align, text: &str| {
        c.write(x * k, baseline * k, t.at(k), colour, 1.0, align, text);
    };
    let (left, right, baseline) = (PAD, PAD + inner, PAD_TOP + 15.0);
    let dot = match says.dot {
        Dot::None => None,
        Dot::Look => Some(AMBER),
    };
    if let Some(colour) = dot {
        c.round_rect((left * k, (baseline - 5.0 - DOT / 2.0) * k, DOT * k, DOT * k), DOT * k / 2.0, colour, 1.0);
    }
    write(&mut c, left + brand_x, baseline, BRAND, ACCENT, Align::Left, "CLANCY");
    write(&mut c, left + title_x, baseline, TITLE, WHITE, Align::Left, &fit(&says.title, inner - title_x - right_w, &|s| wide(TITLE, s)));
    write(&mut c, right, baseline, PERCENT, LABEL, Align::Right, &says.percent);
    let behind = if says.percent.is_empty() { 0.0 } else { wide(PERCENT, &says.percent) + 6.0 };
    write(&mut c, right - behind, baseline, COUNT, WHITE, Align::Right, &says.count);

    let mut y = PAD_TOP + HEAD_H;
    if let Some(share) = says.bar {
        let track = (left * k, (y + 6.0) * k, inner * k, BAR_H * k);
        c.round_rect(track, BAR_H / 2.0 * k, LINE, 0.10);
        if share > 0.0 {
            c.round_rect((track.0, track.1, (track.2 * share.min(1.0)).max(track.3), track.3), BAR_H / 2.0 * k, ACCENT, 1.0);
        }
        y += bar_h;
    }
    for (lines, each, t, colour) in [(&body, LINE_H, BODY, SOFT), (&hints, HINT_H, HINT, LABEL)] {
        y += if lines.is_empty() { 0.0 } else { 4.0 };
        for line in lines {
            y += each;
            write(&mut c, left, y - 4.0, t, colour, Align::Left, line);
        }
    }

    let r = RADIUS * k;
    let whole = (0.0, 0.0, c.w as f32, c.h as f32);
    c.round_ring(whole, r, (0.9 * k).max(1.0), LINE, 0.10);
    // (A little more solid than the panels: it is read, and goes.)
    under(&mut c, 0.6 + 0.35 * look::now().opacity, r);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(body: &str) -> Says {
        Says { dot: Dot::Look, title: "Card memory almost full".into(), body: body.into(), ..Says::default() }
    }

    #[test]
    fn a_long_text_breaks_and_the_card_stays_off_the_middle() {
        let text = "Textures may blur and the game may hitch. ";
        for (w, h) in [(1280, 720), (1920, 1080), (3840, 2160)] {
            let k = small::scale(h).max(LEAST_SCALE);
            let [short, long, huge, more] = [1, 4, 40, 80].map(|n| paint(&notice(&text.repeat(n)), k, w));
            assert!(long.h > short.h && huge.h == more.h, "{w}x{h}: {} {} {} {}", short.h, long.h, huge.h, more.h);
            assert!(huge.w as f32 <= (MOST + 2.0 * PAD) * k + 1.0 && huge.w * 5 <= w * 2 + 10, "{w}x{h}: {}", huge.w);
            assert!(huge.h < h / 4, "{w}x{h}: {}", huge.h);
        }
    }

    #[test]
    fn lines_are_no_wider_than_the_room_and_lose_nothing() {
        let wide = |s: &str| s.chars().count() as f32;
        assert_eq!(wrap("one two three", 7.0, &wide), ["one two", "three"]);
        assert_eq!(wrap("one\ntwo", 7.0, &wide), ["one", "two"]);
        assert_eq!(wrap("显存几乎已满", 4.0, &wide), ["显存几乎", "已满"]);
        assert_eq!(wrap("C:\\a\\long\\path", 6.0, &wide), ["C:\\a\\\u{2026}"]);
        assert!(wrap("", 7.0, &wide).is_empty());
        let cut = wrap(&"word ".repeat(40), 9.0, &wide);
        assert!(cut.len() == MOST_LINES && cut[MOST_LINES - 1].ends_with('\u{2026}') && cut.iter().all(|l| wide(l) <= 9.0), "{cut:?}");
    }

    #[test]
    fn the_bar_is_as_full_as_it_says_and_a_word_alone_is_a_small_card() {
        let red = |bar: f32| {
            let c = paint(&Says { title: "Compiling".into(), count: "1 / 2".into(), percent: "50%".into(), bar: Some(bar), ..Says::default() }, 1.0, 1920);
            c.px.chunks_exact(4).filter(|p| p[0] > 150 && p[1] < 80 && p[3] > 200).count()
        };
        let [none, half, all] = [0.0, 0.5, 1.0].map(red);
        assert!(half > none + 100 && all > half + 100, "{none} {half} {all}");
        let small = paint(&Says { title: "On".into(), ..Says::default() }, 1.0, 1920);
        assert!((small.w as f32) < LEAST / 2.0 && small.h < 50, "{}x{}", small.w, small.h);
    }

    /// To be looked at.
    #[test]
    fn pictures() {
        let Ok(folder) = std::env::var("CLANCY_NATIVE_TEST_CARDS") else { return };
        let folder = std::path::Path::new(&folder);
        let cards = [
            ("problem", notice("The game's textures and the card's memory do not fit together: textures may stay blurred for a while. In F10, lower the texture detail by one level.")),
            ("done", Says { title: "Screenshot saved".into(), body: "Clancy 2026-12-31 02-40-11.png".into(), ..Says::default() }),
            ("key", Says { title: "Frame rate limit: 60".into(), ..Says::default() }),
            ("making", Says { title: "Compiling pipelines".into(), count: "1999 / 4000".into(), percent: "49%".into(), bar: Some(0.49), hints: vec!["You can go on once the pipelines are ready.".into(), "About 2 minutes left".into()], ..Says::default() }),
        ];
        for (name, says) in cards {
            let c = paint(&says, 2.0, 3840);
            let rgb: Vec<u8> = c.px.chunks_exact(4).flat_map(|p| [0, 1, 2].map(|i| (u32::from(p[i]) + 90 * (255 - u32::from(p[3])) / 255).min(255) as u8)).collect();
            std::fs::write(folder.join(format!("{name}.png")), crate::render::pictures::png([c.w, c.h], &rgb)).unwrap();
        }
    }
}
