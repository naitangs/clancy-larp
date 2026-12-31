//! The settings menu (F10) as a card, in the performance panels' look: a dark translucent box
//! with rounded corners against the right edge of the output, as tall as the output less a margin.
//! At its top the build in Clancy's red, the menu's title, and its tabs as
//! rounded tags that wrap onto a second line; then the list of the tab's rows (a section's heading
//! small and spaced with a hairline, a row's label at the left and its value at the right, a switch
//! or the value between two arrows); under the list what the row picked does, and at the foot the
//! keys. Each thing the mouse can click is noted where it is painted ([`Hit`]): the menu
//! (`clancy_hle::settings`) asks [`hit`] what is under the pointer.
//!
//! What the menu shows is given as a [`Menu`] (texts and indices only: the menu decides, this
//! file paints). It is painted on a thread of its own, as the performance panels are, and the
//! picture is handed to the overlay ([`show`]); [`hide`] takes it off, and no picture painted
//! for a menu since closed is shown after it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};

use super::canvas::{Align, Canvas, Face, Type, measure, rounded_cover};
use super::medium::{ACCENT, AMBER, LABEL, LINE, QUIET, SOFT, WHITE, ty};

/// A row's control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// Off or on, as a switch.
    Switch(bool),
    /// One of a list: the value between two arrows (none with a single value).
    Choice,
}

/// A line of the list.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// A section's heading.
    Heading(String),
    /// A row: its label, its value and all its values in order, its control, whether it is dimmed
    /// (fixed elsewhere, or doing nothing as the others stand) and whether its change waits for
    /// the next start.
    Row { label: String, value: String, values: Vec<String>, control: Control, dim: bool, pending: bool },
}

/// What the mouse is over, or clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// The cross at the top right: closes the menu.
    Close,
    /// A tab, by its index.
    Tab(usize),
    /// A row's label, by its line's index.
    Row(usize),
    /// A row's arrow (its line, and whether it is the right one).
    Arrow(usize, bool),
    /// A row's value (or its switch).
    Value(usize),
    /// A value of the list open under the row picked, by its index in the row's values.
    Choice(usize),
    /// A key at the foot, by its index in [`Words::buttons`].
    Button(usize),
    /// An answer to the reset question: the tab, every tab, no.
    Reset(usize),
    /// The card, on nothing of the above.
    Card,
}

/// The card's own words in the language shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Words {
    /// The menu's title.
    pub title: String,
    /// The keys at the foot, as words and the pad's button for each: `Y` (every option of the tab
    /// back to its default), `X` (the row's), `T` (the tabs), `A` (choose), `B` (back).
    pub buttons: [(String, char); 5],
    pub reset_title: String,
    pub reset_text: String,
    pub yes: String,
    /// Every tab's options back to their defaults.
    pub all: String,
    pub no: String,
    /// A switch's two words.
    pub on: String,
    pub off: String,
}

/// What the card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub tabs: Vec<String>,
    pub tab: usize,
    pub lines: Vec<Line>,
    /// The line of the row picked.
    pub picked: usize,
    /// How far the list is scrolled (reference units), as asked; and whether the row picked is
    /// to be kept in sight (moved by the keys) or the list left where the wheel put it.
    pub scroll: f32,
    pub follow: bool,
    /// What the row picked is and does, and notes on it (a warning, then after a tab plain help).
    pub help_title: String,
    pub help_text: String,
    pub notes: Vec<String>,
    /// A line over the keys (a confirmation, a refused change, a change waiting for a restart).
    pub foot_note: Option<String>,
    /// While a value is chosen from the row's list: the value the cursor is on.
    pub choosing: Option<usize>,
    /// The last input came from a pad: its buttons are shown at the foot.
    pub pad: bool,
    pub ask_reset: bool,
    /// How much of the game shows through the card, in percent.
    pub see: u8,
    /// The text's own scale.
    pub text: f32,
    pub words: Words,
}

// The layout, in reference units (pixels of a screen 941 high, as the performance panels').
const REF_H: f32 = 941.0;
/// The card's width.
const WIDTH: f32 = 420.0;
/// Between the card's sides and its contents, above them and below them.
const PAD: f32 = 16.0;
const PAD_TOP: f32 = 12.0;
const PAD_BOTTOM: f32 = 10.0;
const RADIUS: f32 = 10.0;
/// The share of the output's width the card may take at most.
const MOST_OF_WIDTH: f32 = 0.42;
/// The least scale: on a low screen the letters stay readable.
const LEAST_SCALE: f32 = 0.8;
/// A heading's and a row's height, and the room above a heading after a row.
const HEAD_H: f32 = 22.0;
const ROW_H: f32 = 28.0;
const HEAD_GAP: f32 = 8.0;
/// The room a row's control takes at the right.
const CONTROL_W: f32 = 176.0;
/// What the row picked does: the room it has.
const HELP_H: f32 = 140.0;
/// The values of the list open under a row shown at once.
const CHOICES_SHOWN: usize = 9;
const CHOICE_H: f32 = 22.0;

const BRAND: Type = ty(Face::Names, 11.5, 400, 0.12, false);
const SMALL: Type = ty(Face::Ui, 11.0, 400, 0.0, false);
const TITLE: Type = ty(Face::Large, 21.0, 600, 0.0, false);
const TAB: Type = ty(Face::Names, 11.5, 400, 0.08, false);
const HEAD: Type = ty(Face::Names, 11.0, 400, 0.12, false);
const LABEL_T: Type = ty(Face::Ui, 13.0, 400, 0.0, false);
const VALUE: Type = ty(Face::Ui, 13.0, 400, 0.0, false);
const SWITCH_WORD: Type = ty(Face::Ui, 11.5, 400, 0.0, false);
const HELP_HEAD: Type = ty(Face::Names, 12.5, 400, 0.08, false);
const BODY: Type = ty(Face::Ui, 12.0, 400, 0.0, false);
const NOTE: Type = ty(Face::Ui, 11.5, 400, 0.0, false);
const CAP: Type = ty(Face::Names, 10.0, 400, 0.04, false);
const FOOT: Type = ty(Face::Ui, 11.5, 400, 0.0, false);
const CHOICE: Type = ty(Face::Ui, 12.5, 400, 0.0, false);
const QUESTION: Type = ty(Face::Large, 18.0, 600, 0.0, false);
const ANSWER: Type = ty(Face::Names, 12.0, 400, 0.06, false);

/// The ground under the list open under a row and the reset question: solid, a little lighter
/// than the card's.
const RAISED: [u8; 3] = [30, 31, 36];
const SHADOW: [u8; 3] = [0, 0, 0];

/// A rectangle `(x, y, w, h)` in reference units.
type Rect = (f32, f32, f32, f32);

/// The card's scale (pixels a reference unit) and its height in reference units on an output
/// `(width, height)` with the text at `text` times its size: the performance panels' scale (the
/// output's height over 941), no less than [`LEAST_SCALE`], and no wider than [`MOST_OF_WIDTH`]
/// of the output.
pub(super) fn metrics((width, height): (u32, u32), text: f32) -> (f32, f32) {
    let mut k = (height as f32 / REF_H).max(LEAST_SCALE) * text.clamp(0.5, 2.0);
    let widest = width as f32 * MOST_OF_WIDTH;
    if WIDTH * k > widest && widest > 0.0 {
        k = widest / WIDTH;
    }
    let k = k.max(0.25);
    let margin = (14 * height).div_ceil(941);
    let tall = height.saturating_sub(2 * margin) as f32 / k;
    (k, tall)
}

/// The key shown for a foot button: the pad's, or the keyboard's.
fn key_name(key: char, pad: bool) -> String {
    match (key, pad) {
        ('T', true) => "LB / RB".to_owned(),
        (k, true) => k.to_string(),
        ('A', false) => "ENTER".to_owned(),
        ('X', false) => "SPACE".to_owned(),
        ('Y', false) => "F".to_owned(),
        ('T', false) => "Q / E".to_owned(),
        _ => "ESC".to_owned(),
    }
}

/// Paints on a canvas in reference units and notes what the mouse can click there.
struct Pen<'a> {
    c: &'a mut Canvas,
    k: f32,
    hits: Vec<(Rect, Hit)>,
}

impl Pen<'_> {
    fn wide(&self, t: Type, text: &str) -> f32 {
        measure(t.at(self.k), text) / self.k
    }

    #[allow(clippy::too_many_arguments)]
    fn write(&mut self, x: f32, baseline: f32, t: Type, colour: [u8; 3], align: Align, text: &str) {
        let k = self.k;
        self.c.write(x * k, baseline * k, t.at(k), colour, 1.0, align, text);
    }

    fn rect(&mut self, (x, y, w, h): Rect, r: f32, colour: [u8; 3], alpha: f32) {
        let k = self.k;
        self.c.round_rect((x * k, y * k, w * k, h * k), r * k, colour, alpha);
    }

    fn ring(&mut self, (x, y, w, h): Rect, r: f32, colour: [u8; 3], alpha: f32) {
        let k = self.k;
        self.c.round_ring((x * k, y * k, w * k, h * k), r * k, (0.9 * k).max(1.0), colour, alpha);
    }

    /// A hairline across from `from` to `to` at `y`.
    fn hairline(&mut self, from: f32, to: f32, y: f32) {
        if to > from {
            let k = self.k;
            self.c.round_rect((from * k, (y * k).round(), (to - from) * k, (0.8 * k).max(1.0)), 0.0, LINE, 0.09);
        }
    }

    /// A chevron pointing left or right with its middle at `(x, y)`, `h` high.
    fn chevron(&mut self, x: f32, y: f32, h: f32, right: bool, colour: [u8; 3]) {
        let k = self.k;
        let w = h * 0.5 * if right { 1.0 } else { -1.0 };
        let points = [((x - w / 2.0) * k, (y - h / 2.0) * k), ((x + w / 2.0) * k, y * k), ((x - w / 2.0) * k, (y + h / 2.0) * k)];
        self.c.polyline(&points, &[colour, colour], 1.6 * k, 1.0);
    }

    fn hit(&mut self, rect: Rect, hit: Hit) {
        self.hits.push((rect, hit));
    }

    /// `text` cut with "…" to fit `room` (the longest cut that fits, found by halves).
    fn fit(&self, t: Type, text: &str, room: f32) -> String {
        if self.wide(t, text) <= room {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        let cut = |n: usize| chars[..n].iter().collect::<String>().trim_end().to_owned() + "\u{2026}";
        // The most characters kept with the cut fitting: `lo` fits (or is none), `hi` does not.
        let (mut lo, mut hi) = (0, chars.len());
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if self.wide(t, &cut(mid)) <= room {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        if lo == 0 && self.wide(t, &cut(0)) > room { String::new() } else { cut(lo) }
    }

    /// `text` broken into lines no wider than `room` (between words, or between the letters of
    /// a text in Chinese).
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

/// Where each line of the list goes from the list's top, and the list's whole height.
fn places(lines: &[Line]) -> (Vec<(f32, f32)>, f32) {
    let mut y = 0.0;
    let mut bounds = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let h = match line {
            Line::Heading(_) => {
                if i > 0 {
                    y += HEAD_GAP;
                }
                HEAD_H
            }
            Line::Row { .. } => ROW_H,
        };
        bounds.push((y, y + h));
        y += h;
    }
    (bounds, y)
}

/// The list's scroll for `asked` in a view `view` high: within the list, and with `follow` the
/// row picked in sight (with its section's heading when it is the section's first).
fn scrolled(lines: &[Line], picked: usize, asked: f32, follow: bool, view: f32) -> (f32, f32) {
    let (bounds, total) = places(lines);
    let most = (total - view).max(0.0);
    let mut scroll = asked.clamp(0.0, most);
    if follow && let Some(&(start, end)) = bounds.get(picked) {
        let start = if picked > 0 && matches!(lines[picked - 1], Line::Heading(_)) { bounds[picked - 1].0 } else { start };
        scroll = scroll.max(end - view).min(start).clamp(0.0, most);
    }
    (scroll, most)
}

/// What the overlay shows of the card: what was painted, where its parts are and how far its
/// list is scrolled, for the mouse and the next painting.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Shown {
    /// The scale and the picture's size in pixels.
    k: f32,
    size: (u32, u32),
    /// The tab, its list's scroll and the most it scrolls.
    tab: usize,
    scroll: f32,
    most: f32,
    /// What the mouse can click, in reference units, the last painted over the others.
    hits: Vec<(Rect, Hit)>,
}

/// The card for `m` on an output `(width, height)`, as a premultiplied picture, and what it shows.
pub(super) fn paint(m: &Menu, output: (u32, u32)) -> (Canvas, Shown) {
    let (k, tall) = metrics(output, m.text);
    let (w, h) = ((WIDTH * k).ceil() as u32, (tall * k).floor().max(1.0) as u32);
    let mut c = Canvas::new(w, h);
    let mut pen = Pen { c: &mut c, k, hits: Vec::new() };
    let (left, right) = (PAD, WIDTH - PAD);
    let inner = right - left;
    pen.hit((0.0, 0.0, WIDTH, tall), Hit::Card);

    // The build in Clancy's red, and the cross that closes the menu.
    let mut y = PAD_TOP;
    let baseline = y + 10.0;
    let name = pen.wide(BRAND, "CLANCY N.");
    pen.write(left, baseline, BRAND, ACCENT, Align::Left, "CLANCY N.");
    pen.write(left + name + 5.0, baseline, SMALL, LABEL, Align::Left, env!("CARGO_PKG_VERSION"));
    let close = (right - 16.0, y - 2.0, 18.0, 18.0);
    let (cx, cy) = (close.0 + 9.0, close.1 + 9.0);
    let cross = LABEL;
    for (a, b) in [((-3.6, -3.6), (3.6, 3.6)), ((-3.6, 3.6), (3.6, -3.6))] {
        pen.c.polyline(&[((cx + a.0) * k, (cy + a.1) * k), ((cx + b.0) * k, (cy + b.1) * k)], &[cross], 1.5 * k, 1.0);
    }
    pen.hit(close, Hit::Close);
    y += 20.0;

    // The title.
    let title = pen.fit(TITLE, &m.words.title, inner);
    pen.write(left, y + 19.0, TITLE, WHITE, Align::Left, &title);
    y += 30.0;

    // The tabs, as tags that wrap onto the lines under.
    let (tab_h, tab_gap) = (20.0, 5.0);
    let mut x = left;
    for (i, name) in m.tabs.iter().enumerate() {
        let name = pen.fit(TAB, name, inner - 18.0);
        let tw = pen.wide(TAB, &name) + 18.0;
        if x + tw > right + 0.5 && x > left {
            x = left;
            y += tab_h + tab_gap;
        }
        let rect = (x, y, tw, tab_h);
        let ink = if i == m.tab {
            pen.rect(rect, 5.0, ACCENT, 0.92);
            WHITE
        } else {
            pen.rect(rect, 5.0, LINE, 0.06);
            SOFT
        };
        pen.write(x + 9.0, y + 14.0, TAB, ink, Align::Left, &name);
        pen.hit(rect, Hit::Tab(i));
        x += tw + tab_gap;
    }
    y += tab_h + 9.0;
    pen.hairline(left, right, y);
    y += 8.0;
    let list_top = y;

    // From the foot up: the keys, a line over them, what the row picked does.
    let bottom = tall - PAD_BOTTOM;
    let buttons: Vec<(usize, String, String, f32, f32)> = m
        .words
        .buttons
        .iter()
        .enumerate()
        .map(|(i, (word, key))| {
            let key = key_name(*key, m.pad);
            let cap = pen.wide(CAP, &key) + 10.0;
            let total = cap + 5.0 + pen.wide(FOOT, word);
            (i, key, word.clone(), cap, total)
        })
        .collect();
    // Rows of keys from the left, in their order, as many as they take.
    let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
    let mut x = left;
    for (n, b) in buttons.iter().enumerate() {
        if x + b.4 > right + 0.5 && !rows.last().is_some_and(Vec::is_empty) {
            rows.push(Vec::new());
            x = left;
        }
        rows.last_mut().expect("a row").push(n);
        x += b.4 + 14.0;
    }
    let foot_top = bottom - rows.len() as f32 * 22.0;
    for (r, row) in rows.iter().enumerate() {
        let mid = foot_top + 11.0 + r as f32 * 22.0;
        let mut x = left;
        for &n in row {
            let (i, key, word, cap, total) = &buttons[n];
            let x0 = x;
            let cap_rect = (x0, mid - 8.0, *cap, 16.0);
            pen.ring(cap_rect, 4.0, LINE, 0.45);
            let key_w = pen.wide(CAP, key);
            pen.write(x0 + (cap - key_w) / 2.0, mid + 3.6, CAP, WHITE, Align::Left, key);
            pen.write(x0 + cap + 5.0, mid + 4.0, FOOT, LABEL, Align::Left, word);
            pen.hit((x0 - 3.0, mid - 10.0, total + 6.0, 20.0), Hit::Button(*i));
            x = x0 + total + 14.0;
        }
    }
    let note_top = foot_top - if m.foot_note.is_some() { 20.0 } else { 0.0 };
    if let Some(note) = &m.foot_note {
        let note = pen.fit(NOTE, note, inner);
        pen.write(left, note_top + 13.0, NOTE, AMBER, Align::Left, &note);
    }
    let help_bottom = note_top - 4.0;
    let help_top = (help_bottom - HELP_H).max(list_top + ROW_H * 3.0);
    pen.hairline(left, right, help_top - 7.0);
    let list_bottom = help_top - 12.0;

    // The list.
    let view = (list_bottom - list_top).max(0.0);
    let (scroll, most) = scrolled(&m.lines, m.picked, m.scroll, m.follow, view);
    let (bounds, total) = places(&m.lines);
    let mut picked_at = None;
    for (i, (line, &(y0, y1))) in m.lines.iter().zip(&bounds).enumerate() {
        let (y0, y1) = (y0 - scroll, y1 - scroll);
        if y0 < -0.5 || y1 > view + 0.5 {
            continue;
        }
        // A heading is not left at the foot without its first row.
        if matches!(line, Line::Heading(_)) && bounds.get(i + 1).is_some_and(|&(_, next)| next - scroll > view + 0.5) {
            continue;
        }
        let top = list_top + y0;
        match line {
            Line::Heading(title) => {
                let baseline = top + HEAD_H - 6.0;
                let title = pen.fit(HEAD, title, inner - 20.0);
                let tw = pen.wide(HEAD, &title);
                pen.write(left, baseline, HEAD, QUIET, Align::Left, &title);
                pen.hairline(left + tw + 8.0, right, baseline - 3.8);
            }
            Line::Row { label, value, values, control, dim, pending } => {
                let picked = i == m.picked;
                if picked {
                    picked_at = Some(top);
                }
                row(&mut pen, i, top, (label, value, values), *control, *dim, *pending, picked, &m.words);
            }
        }
    }
    // More above or below: a thin bar at the list's right, as long as the part shown.
    if most > 0.0 {
        let x = right + 9.0;
        pen.rect((x, list_top, 2.5, view), 1.25, LINE, 0.06);
        let shown = view / total;
        let t0 = list_top + view * (scroll / total);
        pen.rect((x, t0, 2.5, view * shown), 1.25, LINE, 0.38);
    }

    // What the row picked does.
    let mut y = help_top;
    let help_title = pen.fit(HELP_HEAD, &m.help_title, inner);
    pen.write(left, y + 11.0, HELP_HEAD, WHITE, Align::Left, &help_title);
    y += 19.0;
    let room = |y: &mut f32, step: f32| {
        if *y + step > help_bottom {
            return false;
        }
        *y += step;
        true
    };
    'help: for l in pen.wrap(BODY, &m.help_text, inner) {
        if !room(&mut y, 15.5) {
            break 'help;
        }
        pen.write(left, y - 3.5, BODY, SOFT, Align::Left, &l);
    }
    y += 4.0;
    'notes: for note in &m.notes {
        let (warn, plain) = note.split_once('\t').unwrap_or((note.as_str(), ""));
        for (part, colour) in [(warn, AMBER), (plain, LABEL)] {
            for l in pen.wrap(NOTE, part, inner) {
                if !room(&mut y, 15.0) {
                    break 'notes;
                }
                pen.write(left, y - 3.5, NOTE, colour, Align::Left, &l);
            }
        }
    }

    // The values of the row picked, in a list open under it (over it at the card's foot).
    if let (Some(at), Some(top), Some(Line::Row { values, value, .. })) = (m.choosing, picked_at, m.lines.get(m.picked)) {
        choices(&mut pen, values, value, at, top, tall);
    }

    // Reset the tab? Over all of the card.
    if m.ask_reset {
        reset(&mut pen, m, tall);
    }

    let Pen { hits, .. } = pen;
    let card = (0.0, 0.0, w as f32, h as f32);
    c.round_ring(card, RADIUS * k, (0.9 * k).max(1.0), LINE, 0.10);
    (c, Shown { k, size: (w, h), tab: m.tab, scroll, most, hits })
}

/// The card for `m` on `output` as the overlay shows it: on its ground, in straight alpha; and
/// what it shows. The ground (the panels' colour, as solid as the menu's see-through leaves it)
/// is painted once for the card's size and kept ([`ground`]): laid under the contents with them
/// made straight in one pass, a change of the menu does not paint it again.
pub(super) fn painted(m: &Menu, output: (u32, u32)) -> (u32, u32, Vec<[u8; 4]>, Shown) {
    let (c, shown) = paint(m, output);
    let strength = (1.0 - 0.75 * f32::from(m.see.min(100)) / 100.0).clamp(0.25, 1.0);
    let g = ground(c.w, c.h, RADIUS * shown.k, strength);
    (c.w, c.h, on_ground(&c.px, &g), shown)
}

/// The card's ground at a size: premultiplied and straight.
struct Ground {
    key: (u32, u32, u32, u32, [[u32; 3]; 4]),
    premultiplied: Vec<[u8; 4]>,
    straight: Vec<[u8; 4]>,
}

static GROUND: Mutex<Option<std::sync::Arc<Ground>>> = Mutex::new(None);

/// The ground of a card `w` by `h` with corners rounded by `r`, at `strength`, in the panels'
/// colour: the one kept if it is the same, else painted and kept.
fn ground(w: u32, h: u32, r: f32, strength: f32) -> std::sync::Arc<Ground> {
    let colour = super::super::panels::background().map(|c| c.map(f32::to_bits));
    let key = (w, h, r.to_bits(), strength.to_bits(), colour);
    let mut kept = GROUND.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(g) = kept.as_ref().filter(|g| g.key == key) {
        return g.clone();
    }
    let mut px = vec![0u8; (w * h * 4) as usize];
    let card = (0.0, 0.0, w as f32, h as f32);
    super::shade(&mut px, w, |x, y| strength * rounded_cover(x as f32 + 0.5, y as f32 + 0.5, card, r));
    let g = std::sync::Arc::new(Ground {
        key,
        premultiplied: px.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect(),
        straight: super::straight(&px),
    });
    *kept = Some(g.clone());
    g
}

/// `px` (premultiplied RGBA) over `g`, in straight alpha: what [`super::shade`] and
/// [`super::straight`] give (within a level), with integers and the ground's pixels as they are
/// where nothing is painted.
fn on_ground(px: &[u8], g: &Ground) -> Vec<[u8; 4]> {
    px.chunks_exact(4)
        .zip(g.premultiplied.iter().zip(&g.straight))
        .map(|(p, (under, plain))| {
            let a = u32::from(p[3]);
            if a == 0 {
                return *plain;
            }
            if a == 255 {
                return [p[0], p[1], p[2], 255];
            }
            let keep = 255 - a;
            let over = |c: u8, u: u8| (u32::from(c) + (u32::from(u) * keep + 127) / 255).min(255);
            let out_a = over(p[3], under[3]);
            let (r, gr, b) = (over(p[0], under[0]), over(p[1], under[1]), over(p[2], under[2]));
            // (c * 255 + a / 2) / a, as `super::straight` does it.
            let by = super::RECIPROCALS[out_a as usize];
            let un = |c: u32| ((((u64::from(c) * 255 + u64::from(out_a) / 2) * by) >> 32).min(255)) as u8;
            [un(r), un(gr), un(b), out_a as u8]
        })
        .collect()
}

/// A row of the list with its top at `top`: its label at the left, its control at the right.
#[allow(clippy::too_many_arguments)]
fn row(pen: &mut Pen, i: usize, top: f32, (label, value, values): (&str, &str, &[String]), control: Control, dim: bool, pending: bool, picked: bool, words: &Words) {
    let (left, right) = (PAD, WIDTH - PAD);
    let mid = top + ROW_H / 2.0;
    let baseline = mid + 4.5;
    let band = (left - 7.0, top + 1.0, right - left + 14.0, ROW_H - 2.0);
    if picked {
        pen.rect(band, 6.0, ACCENT, 0.20);
        pen.rect((left - 7.0, top + 6.0, 3.0, ROW_H - 12.0), 1.5, ACCENT, 1.0);
    }
    pen.hit(band, Hit::Row(i));
    if pending {
        pen.rect((left - 1.0, mid - 2.5, 5.0, 5.0), 2.5, AMBER, 1.0);
    }
    let x0 = right - CONTROL_W;
    let ink = if dim { QUIET } else if picked { WHITE } else { SOFT };
    let label = pen.fit(LABEL_T, label, x0 - 8.0 - (left + 9.0));
    pen.write(left + 9.0, baseline, LABEL_T, ink, Align::Left, &label);
    match control {
        Control::Switch(on) => {
            let track = (right - 30.0, mid - 8.0, 30.0, 16.0);
            pen.rect(track, 8.0, if on { ACCENT } else { LINE }, if on { 0.95 } else { 0.20 });
            let knob = if on { right - 8.0 } else { right - 22.0 };
            pen.rect((knob - 6.0, mid - 6.0, 12.0, 12.0), 6.0, if on { WHITE } else { SOFT }, 1.0);
            let word = if on { &words.on } else { &words.off };
            pen.write(right - 38.0, mid + 4.0, SWITCH_WORD, if dim { QUIET } else { LABEL }, Align::Right, word);
            pen.hit((x0, top, CONTROL_W, ROW_H), Hit::Value(i));
        }
        Control::Choice if values.len() > 1 => {
            let arrow = if dim { QUIET } else { LABEL };
            pen.chevron(x0 + 9.0, mid, 9.0, false, arrow);
            pen.chevron(right - 5.0, mid, 9.0, true, arrow);
            let room = CONTROL_W - 44.0;
            let shown = pen.fit(VALUE, value, room);
            let vw = pen.wide(VALUE, &shown);
            let centre = x0 + 20.0 + room / 2.0;
            pen.write(centre - vw / 2.0, baseline, VALUE, if dim { QUIET } else { WHITE }, Align::Left, &shown);
            pen.hit((x0 - 2.0, top, 22.0, ROW_H), Hit::Arrow(i, false));
            pen.hit((x0 + 20.0, top, room, ROW_H), Hit::Value(i));
            pen.hit((right - 18.0, top, 22.0, ROW_H), Hit::Arrow(i, true));
        }
        Control::Choice => {
            // One value (an action): it at the right, as a button.
            let shown = pen.fit(VALUE, value, CONTROL_W - 12.0);
            let vw = pen.wide(VALUE, &shown);
            let rect = (right - vw - 12.0, top + 4.0, vw + 12.0, ROW_H - 8.0);
            pen.rect(rect, 4.0, LINE, 0.07);
            pen.write(right - 6.0, baseline, VALUE, if dim { QUIET } else { WHITE }, Align::Right, &shown);
            pen.hit(rect, Hit::Value(i));
        }
    }
}

/// The list of a row's `values` open under its row (top at `row_top`), the cursor on `at`, the
/// row's `value` marked; over the row where it has no room under it.
fn choices(pen: &mut Pen, values: &[String], value: &str, at: usize, row_top: f32, tall: f32) {
    let n = values.len();
    if n == 0 {
        return;
    }
    let shown = n.min(CHOICES_SHOWN);
    let first = at.saturating_sub(shown / 2).min(n - shown);
    let right = WIDTH - PAD + 4.0;
    let w = CONTROL_W + 30.0;
    let h = shown as f32 * CHOICE_H + 8.0;
    let x = right - w;
    let below = row_top + ROW_H + 2.0;
    let y = if below + h <= tall - PAD_BOTTOM { below } else { (row_top - h - 2.0).max(PAD_TOP) };
    pen.rect((x + 1.5, y + 3.0, w, h), 7.0, SHADOW, 0.45);
    pen.rect((x, y, w, h), 7.0, RAISED, 0.98);
    pen.ring((x, y, w, h), 7.0, LINE, 0.16);
    pen.hit((x, y, w, h), Hit::Card);
    for (slot, j) in (first..first + shown).enumerate() {
        let top = y + 4.0 + slot as f32 * CHOICE_H;
        let item = (x + 4.0, top, w - 8.0, CHOICE_H);
        if j == at {
            pen.rect(item, 5.0, ACCENT, 0.32);
        }
        if values[j] == value {
            pen.rect((x + 11.0, top + CHOICE_H / 2.0 - 2.5, 5.0, 5.0), 2.5, ACCENT, 1.0);
        }
        let text = pen.fit(CHOICE, &values[j], w - 34.0);
        pen.write(x + 22.0, top + 15.5, CHOICE, if j == at { WHITE } else { SOFT }, Align::Left, &text);
        pen.hit(item, Hit::Choice(j));
    }
    // More above or below: a small arrow at the list's right.
    let k = pen.k;
    for (more, ty_) in [(first > 0, y + 9.0), (first + shown < n, y + h - 9.0)] {
        if more {
            let up = ty_ < y + h / 2.0;
            let (cx, d) = (x + w - 12.0, if up { -2.5 } else { 2.5 });
            pen.c.polyline(&[((cx - 4.0) * k, (ty_ - d) * k), (cx * k, (ty_ + d) * k), ((cx + 4.0) * k, (ty_ - d) * k)], &[LABEL, LABEL], 1.4 * k, 1.0);
        }
    }
}

/// The question whether to reset the tab's options (or every tab's), over the whole card: what
/// is under it is dimmed and takes no click.
fn reset(pen: &mut Pen, m: &Menu, tall: f32) {
    pen.hits.clear();
    pen.rect((0.0, 0.0, WIDTH, tall), RADIUS, SHADOW, 0.6);
    pen.hit((0.0, 0.0, WIDTH, tall), Hit::Card);
    let (left, right) = (PAD + 6.0, WIDTH - PAD - 6.0);
    let inner = right - left - 24.0;
    let title = pen.wrap(QUESTION, &m.words.reset_title, inner);
    let text = pen.wrap(BODY, &m.words.reset_text, inner);
    let answers = [(&m.words.yes, 'A', true), (&m.words.all, 'X', false), (&m.words.no, 'B', false)];
    let answer_h = 28.0;
    let h = 20.0 + title.len() as f32 * 24.0 + 6.0 + text.len() as f32 * 16.0 + 16.0 + answers.len() as f32 * (answer_h + 6.0) + 10.0;
    let y0 = ((tall - h) / 2.0).max(PAD_TOP);
    let rect = (left, y0, right - left, h);
    pen.rect(rect, 8.0, RAISED, 0.98);
    pen.ring(rect, 8.0, LINE, 0.16);
    let mut y = y0 + 16.0;
    for l in &title {
        y += 24.0;
        pen.write(left + 12.0, y - 4.0, QUESTION, WHITE, Align::Left, l);
    }
    y += 6.0;
    for l in &text {
        y += 16.0;
        pen.write(left + 12.0, y - 4.0, BODY, SOFT, Align::Left, l);
    }
    y += 16.0;
    for (i, (word, key, main)) in answers.into_iter().enumerate() {
        let b = (left + 12.0, y, right - left - 24.0, answer_h);
        if main {
            pen.rect(b, 6.0, ACCENT, 0.85);
        } else {
            pen.rect(b, 6.0, LINE, 0.08);
        }
        let word = pen.fit(ANSWER, word, b.2 - 70.0);
        pen.write(b.0 + 12.0, y + 18.5, ANSWER, WHITE, Align::Left, &word);
        let key = key_name(key, m.pad);
        let cap = pen.wide(CAP, &key) + 10.0;
        let cap_rect = (b.0 + b.2 - cap - 8.0, y + 6.0, cap, 16.0);
        pen.ring(cap_rect, 4.0, WHITE, 0.55);
        pen.write(cap_rect.0 + 5.0, y + 17.6, CAP, WHITE, Align::Left, &key);
        pen.hit(b, Hit::Reset(i));
        y += answer_h + 6.0;
    }
}

// ---------------------------------------------------------------- showing

/// What the overlay shows of the card now.
static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);

/// The list's scroll the card was last painted with for `tab`, and the most it scrolls.
pub fn scroll_of(tab: usize) -> Option<(f32, f32)> {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|s| s.tab == tab).map(|s| (s.scroll, s.most))
}

/// A row's height in the list, for the wheel's steps.
pub const ROW: f32 = ROW_H;

/// The point of the card under the pointer at `client` in a window whose client area is
/// `client_size` (the swap chain's picture stretched over it), in the card's reference units; none
/// while the card does not show.
pub fn point(client: (i32, i32), client_size: (u32, u32)) -> Option<(f32, f32)> {
    let placed = super::super::placed()?;
    let shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let s = shown.as_ref()?;
    Some(to_card(client, client_size, placed, s.size, s.k))
}

/// [`point`] for a card `painted` pixels large at a scale of `k` placed as `placed` says.
fn to_card(client: (i32, i32), (cw, ch): (u32, u32), placed: super::super::Placed, painted: (u32, u32), k: f32) -> (f32, f32) {
    let (ow, oh) = placed.output;
    // The client area to the output: the window stretches the swap chain's picture over it.
    let bx = client.0 as f32 * ow as f32 / cw.max(1) as f32;
    let by = client.1 as f32 * oh as f32 / ch.max(1) as f32;
    // The output to the card painted: it was put at `at`, squeezed to `size`.
    let px = (bx - placed.at.0 as f32) * painted.0 as f32 / placed.size.0.max(1) as f32;
    let py = (by - placed.at.1 as f32) * painted.1 as f32 / placed.size.1.max(1) as f32;
    (px / k, py / k)
}

/// What of the card is at `at` (reference units, [`point`]): none off the card.
pub fn hit(at: (f32, f32)) -> Option<Hit> {
    let shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    hit_in(shown.as_ref()?, at)
}

/// Where the pointer is over the card (reference units), as last told by [`hover`].
static POINTER: Mutex<Option<(f32, f32)>> = Mutex::new(None);

/// The pointer is at `at` of the card (none: off the window or no card): the overlay lights what
/// is under it from the next present on, with nothing painted again. What is under it.
pub fn hover(at: Option<(f32, f32)>) -> Option<Hit> {
    // (The pointer's lock held while its light is made: a light made for an older place cannot
    // be set after a newer one's, `relight`.)
    let mut pointer = POINTER.lock().unwrap_or_else(|e| e.into_inner());
    *pointer = at;
    light_at(at)
}

/// The light for the pointer at `at`, set; what is under it. Called with the pointer's lock held.
fn light_at(at: Option<(f32, f32)>) -> Option<Hit> {
    let shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let (hit, light) = match shown.as_ref() {
        Some(s) => {
            let hit = at.and_then(|at| hit_in(s, at));
            (hit, hit.and_then(|h| light_of(s, h, at?)))
        }
        None => (None, None),
    };
    super::super::light(light);
    hit
}

/// The light over `hit` of the card `s` under the pointer at `at`: the part's own shape, faint
/// white (none for the card's ground).
fn light_of(s: &Shown, hit: Hit, (x, y): (f32, f32)) -> Option<super::super::Light> {
    let (radius, alpha) = match hit {
        Hit::Card => return None,
        Hit::Close => (9.0, 0.14),
        Hit::Row(_) => (6.0, 0.06),
        Hit::Tab(_) | Hit::Arrow(..) | Hit::Button(_) => (5.0, 0.12),
        Hit::Value(_) | Hit::Choice(_) => (5.0, 0.09),
        Hit::Reset(_) => (6.0, 0.14),
    };
    // The part's rectangle under the pointer (the last painted over the others).
    let &((rx, ry, rw, rh), _) =
        s.hits.iter().rev().find(|((rx, ry, rw, rh), h)| *h == hit && x >= *rx && y >= *ry && x < rx + rw && y < ry + rh)?;
    let k = s.k;
    Some(super::super::Light { rect: (rx * k, ry * k, rw * k, rh * k), radius: radius * k, alpha })
}

/// The light at the pointer again, over a card painted anew (its parts may have moved): at the
/// place the pointer has while the lock is held, never an older one written back.
fn relight() {
    let pointer = POINTER.lock().unwrap_or_else(|e| e.into_inner());
    light_at(*pointer);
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

enum Job {
    /// Paint this menu, shown since the menu's showing numbered so ([`GENERATION`]).
    Paint(Box<Menu>, u64),
    /// Paint the last menu again (the output changed).
    Again,
}

/// The way to the painting thread.
static TO: Mutex<Option<Sender<Job>>> = Mutex::new(None);
/// One more each time the card is taken off: a picture painted before is not shown.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Held while a picture is handed to the overlay, and while the card is taken off.
static SHOWING: Mutex<()> = Mutex::new(());

/// Shows the card for `m` from a present soon (painted on the card's thread).
pub fn show(m: Menu) {
    let generation = GENERATION.load(Ordering::Acquire);
    send(Job::Paint(Box::new(m), generation));
}

/// Takes the card off the output, and with it any picture of it being painted and its light.
pub fn hide() {
    retire();
    super::super::hide();
}

/// Something else takes the middle (the classic panel): no picture of the card painted before is
/// shown after, and its light goes.
pub fn retire() {
    let _showing = SHOWING.lock().unwrap_or_else(|e| e.into_inner());
    GENERATION.fetch_add(1, Ordering::AcqRel);
    *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *POINTER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    super::super::light(None);
}

fn send(job: Job) {
    let mut to = TO.lock().unwrap_or_else(|e| e.into_inner());
    let sender = to.get_or_insert_with(|| {
        let (to, from) = std::sync::mpsc::channel::<Job>();
        let _ = std::thread::Builder::new().name("clancy-menu-card".into()).spawn(move || paint_loop(from));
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

/// The card's thread. It is never joined: it waits for the next menu (the way to it is kept in a
/// static, so the wait does not end) and ends with the process, holding no lock while it waits.
fn paint_loop(from: Receiver<Job>) {
    let mut last: Option<(Box<Menu>, u64)> = None;
    while let Ok(job) = from.recv() {
        let mut jobs = vec![job];
        // Only the newest.
        while let Ok(newer) = from.try_recv() {
            jobs.push(newer);
        }
        for job in jobs {
            if let Job::Paint(m, g) = job {
                last = Some((m, g));
            }
        }
        let Some((m, generation)) = &last else { continue };
        if *generation != GENERATION.load(Ordering::Acquire) {
            continue;
        }
        let output = super::super::output().unwrap_or((1920, 1080));
        let (w, h, px, shown) = painted(m, output);
        // Made ready here, off the present: straight alpha, squeezed for the window, in an
        // upload buffer. Shown on another output or squeeze, it asks to be painted again.
        let again: Box<dyn Fn() + Send + Sync> = Box::new(|| {
            if let Some(to) = TO.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                let _ = to.send(Job::Again);
            }
        });
        let ready = super::super::ready(w, h, px, output, Some(again));
        let _showing = SHOWING.lock().unwrap_or_else(|e| e.into_inner());
        if *generation == GENERATION.load(Ordering::Acquire) {
            *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = Some(shown);
            super::super::show_ready_right(ready);
            relight();
        }
    }
}

/// The light `l` over `px` (straight RGBA, `w` wide), as the blend pass draws it.
fn apply_light(px: &mut [[u8; 4]], w: u32, l: super::super::Light) {
    let (x, y, lw, lh) = l.rect;
    let h = px.len() as u32 / w.max(1);
    let (cx, cy, hx, hy) = (x + lw / 2.0, y + lh / 2.0, lw / 2.0, lh / 2.0);
    for py in (y.floor().max(0.0) as u32)..((y + lh).ceil() as u32).min(h) {
        for qx in (x.floor().max(0.0) as u32)..((x + lw).ceil() as u32).min(w) {
            let (dx, dy) = ((qx as f32 + 0.5 - cx).abs() - (hx - l.radius), (py as f32 + 0.5 - cy).abs() - (hy - l.radius));
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - l.radius;
            let lit = (0.5 - dist).clamp(0.0, 1.0) * l.alpha;
            let p = &mut px[(py * w + qx) as usize];
            let a0 = f32::from(p[3]) / 255.0;
            let a = lit + a0 * (1.0 - lit);
            if a > 0.0 {
                for c in 0..3 {
                    p[c] = (((lit + f32::from(p[c]) / 255.0 * a0 * (1.0 - lit)) / a) * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
            p[3] = (a * 255.0).round() as u8;
        }
    }
}

/// For pictures to look at without the game (here and in the settings' tests): the card for `m`
/// against the right edge of a picture like a game's, `output` large, with the pointer over
/// `hover` lit as the blend pass lights it, as a PNG file.
#[doc(hidden)]
pub fn preview_png(m: &Menu, output: (u32, u32), hover: Option<Hit>) -> Vec<u8> {
    let (w, h) = output;
    let (cw, ch, mut px, shown) = painted(m, output);
    if let Some(hit) = hover
        && let Some(&((x, y, rw, rh), _)) = shown.hits.iter().rev().find(|(_, h)| *h == hit)
        && let Some(l) = light_of(&shown, hit, (x + rw / 2.0, y + rh / 2.0))
    {
        apply_light(&mut px, cw, l);
    }
    let mut scene = super::a_scene(w, h);
    let at = super::super::anchored(super::super::Anchor::Right, (cw, ch), output);
    super::lay_over(&mut scene, w, h, (cw, ch, &px), at);
    let raw: Vec<u8> = scene.iter().flatten().copied().collect();
    crate::capture::png_rgb(w, h, &raw)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn switch(label: &str, on: bool) -> Line {
        Line::Row {
            label: label.into(),
            value: if on { "On" } else { "Off" }.into(),
            values: vec!["Off".into(), "On".into()],
            control: Control::Switch(on),
            dim: false,
            pending: false,
        }
    }

    fn choice(label: &str, value: &str, values: &[&str]) -> Line {
        Line::Row {
            label: label.into(),
            value: value.into(),
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            control: Control::Choice,
            dim: false,
            pending: false,
        }
    }

    /// A menu as the game's Display tab shows it, the same each time.
    pub(in crate::overlay) fn sample() -> Menu {
        let resolutions = ["Default (3840 × 2160)", "1280 × 720", "1920 × 1080", "2560 × 1440", "3840 × 2160"];
        let mut lines = vec![
            Line::Heading("OUTPUT".into()),
            choice("Console", "Xbox Series X", &["Xbox Series X", "Xbox Series S"]),
            choice("Window mode", "Borderless", &["Windowed", "Borderless", "Fullscreen"]),
            choice("Resolution", "2560 × 1440", &resolutions),
            choice("Frame rate", "Unlocked", &["Default (30)", "30", "40", "60", "Unlocked"]),
            switch("V-Sync", false),
            Line::Heading("IMAGE".into()),
            choice("Gamma", "Default (2.2)", &["Default (2.2)", "2.0", "2.4"]),
            choice("Exposure", "+0.25 EV", &["Default (0)", "-0.5 EV", "-0.25 EV", "+0.25 EV", "+0.5 EV"]),
            Line::Heading("HDR".into()),
            switch("HDR10 output", true),
            choice("Paper white", "200 nits", &["Default (200 nits)", "100 nits", "200 nits", "300 nits"]),
            choice("Peak brightness", "1000 nits", &["Default (1000 nits)", "600 nits", "1000 nits", "1500 nits"]),
            Line::Heading("SCREEN EFFECTS".into()),
            switch("Vignette", true),
            switch("Film grain", false),
            switch("Lens flares", true),
            switch("Depth of field", true),
            switch("Heat haze", true),
            Line::Heading("FIELD OF VIEW".into()),
        ];
        for label in ["Third person on foot", "Third person in a vehicle", "First person on foot", "First person in a vehicle"] {
            lines.push(choice(label, "Default", &["Default", "-10°", "-5°", "+5°", "+10°", "+15°"]));
        }
        lines.push(Line::Heading("MENU".into()));
        lines.push(choice("Export settings", "Export", &["Export"]));
        if let Line::Row { pending, .. } = &mut lines[2] {
            *pending = true;
        }
        if let Line::Row { dim, .. } = &mut lines[1] {
            *dim = true;
        }
        Menu {
            tabs: ["DISPLAY", "CONTROLS", "HUD", "MEMORY", "UPSCALING", "FRAMES", "QUALITY", "SHADOWS", "TEXTURES", "WATER"]
                .iter()
                .map(|t| (*t).to_owned())
                .collect(),
            tab: 0,
            lines,
            picked: 3,
            scroll: 0.0,
            follow: true,
            help_title: "RESOLUTION".into(),
            help_text: "The size of the picture the game makes for the screen. The console's own is 3840 × 2160 on a Series X \
                        and 1920 × 1080 on a Series S; a smaller one is faster and less sharp."
                .into(),
            notes: vec!["At the next start\tThis run: 3840 × 2160".into(), "\tThe first value is the game's own.".into()],
            foot_note: Some("A change waits for the next start.".into()),
            choosing: None,
            pad: false,
            ask_reset: false,
            see: 20,
            text: 1.0,
            words: Words {
                title: "Settings".into(),
                buttons: [('Y', "Reset all"), ('X', "Reset to default"), ('T', "Switch tab"), ('A', "Select"), ('B', "Back")]
                    .map(|(k, w)| (w.to_owned(), k)),
                reset_title: "Reset this tab's options?".into(),
                reset_text: "Every option of the tab goes back to its default value.".into(),
                yes: "Yes, this tab".into(),
                all: "Every tab".into(),
                no: "No".into(),
                on: "On".into(),
                off: "Off".into(),
            },
        }
    }

    /// The card's parts the mouse clicks are where they are painted, and nothing is off the card.
    #[test]
    fn the_hits_are_on_the_card_and_each_part_has_one() {
        let (c, shown) = paint(&sample(), (1920, 1080));
        let (w, h) = (c.w as f32 / shown.k, c.h as f32 / shown.k);
        for ((x, y, rw, rh), hit) in &shown.hits {
            assert!(*x >= -8.0 && *y >= -1.0 && x + rw <= w + 8.0 && y + rh <= h + 1.0, "{hit:?} at {x},{y} {rw}x{rh}");
        }
        let has = |want: &dyn Fn(&Hit) -> bool| shown.hits.iter().any(|(_, h)| want(h));
        assert!(has(&|h| *h == Hit::Close));
        assert!((0..10).all(|t| has(&|h| *h == Hit::Tab(t))), "a tab cannot be clicked");
        assert!(has(&|h| matches!(h, Hit::Arrow(3, true))));
        assert!(has(&|h| matches!(h, Hit::Value(5))));
        assert!((0..5).all(|b| has(&|h| *h == Hit::Button(b))));
        // The middle of a hit is that hit (nothing painted later lies over it).
        for &((x, y, rw, rh), want) in shown.hits.iter().filter(|(_, h)| matches!(h, Hit::Tab(_) | Hit::Arrow(..) | Hit::Button(_))) {
            assert_eq!(hit_in(&shown, (x + rw / 2.0, y + rh / 2.0)), Some(want));
        }
        assert_eq!(hit_in(&shown, (-1.0, 10.0)), None);
        assert_eq!(hit_in(&shown, (w / 2.0, h + 1.0)), None);
    }

    /// What a move of the pointer costs: the part under it found and its light made (no
    /// painting), in microseconds, over many points across the card.
    pub(in crate::overlay) fn pointer_us(output: (u32, u32)) -> f64 {
        let (_, shown) = paint(&sample(), output);
        let (w, h) = (shown.size.0 as f32 / shown.k, shown.size.1 as f32 / shown.k);
        let points: Vec<(f32, f32)> = (0..1000).map(|i| ((i % 37) as f32 / 37.0 * w, (i / 37) as f32 / 28.0 * h)).collect();
        let t = std::time::Instant::now();
        for &p in &points {
            std::hint::black_box(hit_in(&shown, p).and_then(|hit| light_of(&shown, hit, p)));
        }
        t.elapsed().as_secs_f64() * 1e6 / points.len() as f64
    }

    /// The card on its kept ground is what shading it and making it straight gave, within a level.
    #[test]
    fn the_kept_ground_gives_what_shading_gave() {
        let m = sample();
        let (c, shown) = paint(&m, (1280, 720));
        let (_, _, fast, _) = painted(&m, (1280, 720));
        let mut px = c.px.clone();
        let card = (0.0, 0.0, c.w as f32, c.h as f32);
        let strength = (1.0 - 0.75 * f32::from(m.see) / 100.0).clamp(0.25, 1.0);
        super::super::shade(&mut px, c.w, |x, y| strength * rounded_cover(x as f32 + 0.5, y as f32 + 0.5, card, RADIUS * shown.k));
        let slow = super::super::straight(&px);
        let worst = fast.iter().zip(&slow).flat_map(|(a, b)| (0..4).map(move |i| a[i].abs_diff(b[i]))).max().unwrap();
        // (A level from rounding twice; more only where a few levels of alpha divide it.)
        let off = fast.iter().zip(&slow).filter(|(a, b)| (0..4).any(|i| a[i].abs_diff(b[i]) > 2)).count();
        assert!(off * 1000 < fast.len(), "{off} pixels off by more than 2 (worst {worst})");
    }

    /// The light is the part under the pointer, in the picture's pixels; none for the ground or
    /// off the part.
    #[test]
    fn the_light_is_the_part_under_the_pointer() {
        let (_, s) = paint(&sample(), (1920, 1080));
        let &((x, y, w, h), _) = s.hits.iter().find(|(_, h)| *h == Hit::Tab(2)).expect("a tab");
        let l = light_of(&s, Hit::Tab(2), (x + w / 2.0, y + h / 2.0)).expect("lit");
        assert_eq!(l.rect, (x * s.k, y * s.k, w * s.k, h * s.k));
        assert!(l.alpha > 0.0 && l.alpha < 0.2);
        assert!(light_of(&s, Hit::Card, (1.0, 1.0)).is_none());
        assert!(light_of(&s, Hit::Tab(2), (x - 50.0, y)).is_none());
        // Lit as the pass lights it: whiter inside, the same outside.
        let mut px = vec![[40u8, 40, 40, 200]; 64 * 32];
        apply_light(&mut px, 64, super::super::super::Light { rect: (8.0, 8.0, 32.0, 16.0), radius: 4.0, alpha: 0.5 });
        assert!(px[16 * 64 + 24][0] > 100 && px[16 * 64 + 24][3] > 200, "{:?}", px[16 * 64 + 24]);
        assert_eq!(px[2 * 64 + 2], [40, 40, 40, 200]);
    }

    /// The card is as tall as the output less its margins, at the right scale, and never wider
    /// than its share of the output.
    #[test]
    fn the_card_fits_every_screen() {
        for (w, h) in [(1280u32, 720u32), (1920, 1080), (2560, 1440), (3440, 1440), (3840, 2160), (1024, 768), (800, 600)] {
            let (c, _) = paint(&sample(), (w, h));
            let margin = (14 * h).div_ceil(941);
            assert!(c.h + 2 * margin <= h, "{w}x{h}: {} high", c.h);
            assert!(c.h + 2 * margin + 2 >= h, "{w}x{h}: {} high", c.h);
            assert!(c.w as f32 <= w as f32 * MOST_OF_WIDTH + 1.0, "{w}x{h}: {} wide", c.w);
        }
        // The larger text widens the card, up to its share.
        let (k1, _) = metrics((1920, 1080), 1.0);
        let (k2, _) = metrics((1920, 1080), 1.4);
        assert!(k2 > k1);
        assert!(metrics((1280, 720), 1.0).0 >= LEAST_SCALE);
    }

    /// The keys keep the row picked in sight; the wheel's scroll stays where it is put.
    #[test]
    fn the_list_follows_the_keys_and_stays_where_the_wheel_puts_it() {
        let m = sample();
        let (_, total) = places(&m.lines);
        let view = 300.0;
        let last = m.lines.len() - 1;
        let (s, most) = scrolled(&m.lines, last, 0.0, true, view);
        assert_eq!(most, total - view);
        assert_eq!(s, most);
        // Back to the first row: its heading shows with it.
        assert_eq!(scrolled(&m.lines, 1, s, true, view).0, 0.0);
        // The wheel: the row picked out of sight, the scroll kept, within the list.
        assert_eq!(scrolled(&m.lines, 1, 200.0, false, view).0, 200.0);
        assert_eq!(scrolled(&m.lines, 1, 1e6, false, view).0, most);
    }

    /// The pointer over the window maps to the card's point, through the window's stretch and
    /// the picture's squeeze.
    #[test]
    fn the_pointer_maps_through_the_stretch_and_the_squeeze() {
        let placed = super::super::super::Placed { output: (2560, 1440), at: (2000, 20), size: (500, 1400) };
        // Painted 600 wide, shown 500 wide (a window wider than the picture).
        let k = 2.0;
        // The window's client area is half the output.
        let p = to_card((1050, 360), (1280, 720), placed, (600, 1400), k);
        assert!((p.0 - (100.0 * 600.0 / 500.0) / k).abs() < 1e-3, "{p:?}");
        assert!((p.1 - 700.0 / k).abs() < 1e-3, "{p:?}");
    }

    #[test]
    fn the_list_under_a_row_and_the_reset_question_take_the_clicks() {
        let mut m = sample();
        m.choosing = Some(2);
        let (_, shown) = paint(&m, (1920, 1080));
        let choices: Vec<usize> = shown.hits.iter().filter_map(|(_, h)| if let Hit::Choice(j) = h { Some(*j) } else { None }).collect();
        assert_eq!(choices, vec![0, 1, 2, 3, 4]);
        let &(r, _) = shown.hits.iter().find(|(_, h)| *h == Hit::Choice(4)).unwrap();
        assert_eq!(hit_in(&shown, (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0)), Some(Hit::Choice(4)));
        m.choosing = None;
        m.ask_reset = true;
        let (_, shown) = paint(&m, (1920, 1080));
        assert!(shown.hits.iter().all(|(_, h)| matches!(h, Hit::Card | Hit::Reset(_))));
        assert_eq!(shown.hits.iter().filter(|(_, h)| matches!(h, Hit::Reset(_))).count(), 3);
    }
}
