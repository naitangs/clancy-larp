//! The medium performance panel as a card: a dark translucent box with rounded corners in a corner
//! of the output. At its top the build and the machine it runs on; then the title's frame rate,
//! large, with the frame time beside it and a graph of the last frames' times under them; then the
//! figures in sections (performance, the card and the processor, the picture, memory), each a small
//! heading and rows of a label at the left and its value at the right, with thin bars for the loads
//! and for the card's memory by pool. Painted from [`Figures`] on the card's own thread
//! (`painted::card_loop`), with Windows' own fonts: Bahnschrift for the figures and headings,
//! Segoe UI for the labels.

use super::super::panels;
use super::super::perf::{Figures, UNNAMED};
use super::canvas::{Align, Canvas, Face, Type, measure, rounded_cover};

// The layout, in reference units (pixels of a screen 941 high, `small::scale`).
/// Between the card's sides and its contents, above them and below them.
const PAD: f32 = 14.0;
const PAD_TOP: f32 = 11.0;
const PAD_BOTTOM: f32 = 11.0;
const RADIUS: f32 = 10.0;
/// The contents' least width: values are laid against it, and a longer row widens the card.
const LEAST: f32 = 262.0;
/// The least room between a label and its value.
const GAP: f32 = 16.0;
/// A row's height and its baseline below its top.
const ROW: f32 = 17.0;
const BASE: f32 = 12.5;
/// The frame time graph's height.
const GRAPH_H: f32 = 50.0;

// The palette (sRGB), the small panel's too: greys for labels, white for values, Clancy's red for
// the name and the unit of the rate, green, amber and red only for states.
pub(super) const WHITE: [u8; 3] = [242, 243, 246];
pub(super) const SOFT: [u8; 3] = [196, 200, 208];
pub(super) const LABEL: [u8; 3] = [148, 153, 162];
pub(super) const QUIET: [u8; 3] = [116, 121, 131];
pub(super) const ACCENT: [u8; 3] = [229, 57, 53];
pub(super) const GREEN: [u8; 3] = [102, 187, 106];
pub(super) const AMBER: [u8; 3] = [255, 179, 64];
const RED: [u8; 3] = [239, 83, 80];
/// The graph's colour while frames come evenly.
const CALM: [u8; 3] = [112, 196, 152];
/// A load's bar, and the rest of a memory bar's use.
const BAR: [u8; 3] = [206, 211, 220];
const BAR_REST: [u8; 3] = [112, 118, 130];
/// Tracks, hairlines and the border: white, faint.
pub(super) const LINE: [u8; 3] = [255, 255, 255];

pub(super) const fn ty(face: Face, size: f32, weight: i32, tracking: f32, tabular: bool) -> Type {
    Type { face, size, weight, tracking, tabular }
}

const BRAND: Type = ty(Face::Names, 11.5, 400, 0.12, false);
const SMALL: Type = ty(Face::Ui, 11.0, 400, 0.0, false);
const HERO: Type = ty(Face::Large, 42.0, 600, 0.0, true);
const HERO_UNIT: Type = ty(Face::Names, 13.0, 400, 0.1, false);
const TIME: Type = ty(Face::Figures, 22.0, 400, 0.0, true);
const HEAD: Type = ty(Face::Names, 11.0, 400, 0.12, false);
const LABEL_T: Type = ty(Face::Ui, 12.5, 400, 0.0, false);
const FIG: Type = ty(Face::Figures, 14.0, 400, 0.0, true);
const UNIT: Type = ty(Face::Ui, 11.0, 400, 0.0, false);
const TEXT: Type = ty(Face::Ui, 12.5, 400, 0.0, false);
const PILL: Type = ty(Face::Names, 10.5, 400, 0.06, false);
const POOL: Type = ty(Face::Ui, 11.5, 400, 0.0, false);
const POOL_FIG: Type = ty(Face::Figures, 12.5, 400, 0.0, true);
const GUIDE: Type = ty(Face::Names, 9.5, 400, 0.04, false);

/// What a piece of a value is, which sets its type and colour.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// A figure, in the row's colour.
    Num,
    /// A unit or a word between figures, small and grey.
    Unit,
    /// Words in the row's colour.
    Text,
    /// A figure of less weight, grey.
    Soft,
    /// A word in a rounded outline.
    Pill,
}

/// A piece of a value: its kind, its text, a colour of its own, and the room before it.
#[derive(Clone, Debug)]
struct Bit {
    kind: Kind,
    text: String,
    colour: Option<[u8; 3]>,
    gap: f32,
}

impl Bit {
    fn new(kind: Kind, text: impl Into<String>, gap: f32) -> Bit {
        Bit { kind, text: text.into(), colour: None, gap }
    }

    fn in_colour(self, colour: [u8; 3]) -> Bit {
        Bit { colour: Some(colour), ..self }
    }

    fn ty(&self) -> Type {
        match self.kind {
            Kind::Num | Kind::Soft => FIG,
            Kind::Unit => UNIT,
            Kind::Text => TEXT,
            Kind::Pill => PILL,
        }
    }

    fn colour(&self, tone: [u8; 3]) -> [u8; 3] {
        self.colour.unwrap_or(match self.kind {
            Kind::Num | Kind::Text => tone,
            Kind::Unit | Kind::Soft | Kind::Pill => LABEL,
        })
    }
}

fn num(text: impl Into<String>) -> Bit {
    Bit::new(Kind::Num, text, 10.0)
}

fn unit(text: impl Into<String>) -> Bit {
    Bit::new(Kind::Unit, text, 2.5)
}

fn words(text: impl Into<String>) -> Bit {
    Bit::new(Kind::Text, text, 10.0)
}

fn soft(text: impl Into<String>) -> Bit {
    Bit::new(Kind::Soft, text, 5.0)
}

fn pill(text: impl Into<String>) -> Bit {
    Bit::new(Kind::Pill, text, 8.0)
}

/// A thin bar under a row: its parts from the left (each a share of the whole and a colour), the
/// marks across it (a share and a colour), and its thickness.
#[derive(Clone, Debug)]
struct Meter {
    parts: Vec<(f32, [u8; 3])>,
    marks: Vec<(f32, [u8; 3])>,
    thick: f32,
}

fn meter(share: f32, colour: [u8; 3]) -> Meter {
    Meter { parts: vec![(share.clamp(0.0, 1.0), colour)], marks: Vec::new(), thick: 3.5 }
}

/// A line of the card, top to bottom.
#[derive(Clone, Debug)]
enum Line {
    /// The build, the play time, and the processor and the card.
    Brand(String, Option<String>),
    /// The title's rate and frame time, and the rate shown with frame generation (the large
    /// number is then the rate shown, the title's own small beside it: `perf::headline`).
    Hero(Option<(f32, f32)>, Option<f64>),
    /// The last frames' times and how many the graph has room for.
    Graph(Vec<f32>, usize),
    /// A section's heading.
    Head(String),
    /// A label, its value (in a colour) and a bar under them.
    Row(String, Vec<Bit>, [u8; 3], Option<Meter>),
    /// A frame time as the rate it makes and itself, in columns the rows of lows share.
    Low(String, Option<f32>, [u8; 3]),
    /// A pool of the card's memory: its name, its bytes, its colour and its share of the bar.
    Pool(String, u64, [u8; 3], f32),
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1u32 << 30)
}

/// A size as a figure and its unit: GB with a decimal from 1 GB on, else MB.
fn size(bytes: u64) -> (String, &'static str) {
    if bytes >= 1 << 30 { (format!("{:.1}", gb(bytes)), "GB") } else { ((bytes >> 20).to_string(), "MB") }
}

/// A clock as a figure and its unit.
fn clock(mhz: f32) -> [Bit; 2] {
    if mhz >= 1000.0 { [num(format!("{:.2}", mhz / 1000.0)), unit("GHz")] } else { [num(format!("{mhz:.0}")), unit("MHz")] }
}

fn percent(v: f32) -> [Bit; 2] {
    [num(format!("{v:.0}")), unit("%")]
}

/// A translated phrase with figures in it (`{0}`, `{1}`...): its words small and grey, the figures
/// in the row's colour.
fn phrase(key: &str, figures: &[String]) -> Vec<Bit> {
    let mut bits = Vec::new();
    let mut rest = clancy_core::i18n::text(key);
    let push = |bits: &mut Vec<Bit>, text: &str| {
        let text = text.trim();
        if !text.is_empty() {
            bits.push(Bit::new(Kind::Unit, text, 3.5));
        }
    };
    while let Some((before, after)) = rest.split_once('{') {
        push(&mut bits, before);
        match after.split_once('}').and_then(|(i, after)| Some((figures.get(i.parse::<usize>().ok()?)?, after))) {
            Some((figure, after)) => {
                bits.push(Bit::new(Kind::Num, figure.clone(), 3.5));
                rest = after;
            }
            None => {
                push(&mut bits, "{");
                rest = after;
            }
        }
    }
    push(&mut bits, rest);
    bits
}

/// A section: its heading and its rows, or nothing without rows.
fn section(lines: &mut Vec<Line>, key: &str, rows: Vec<Line>) {
    if !rows.is_empty() {
        lines.push(Line::Head(clancy_core::i18n::text(key).to_uppercase()));
        lines.extend(rows);
    }
}

/// The card's lines for `f`.
fn lines(f: &Figures) -> Vec<Line> {
    let text = clancy_core::i18n::text;
    let row = |label: &str, value: Vec<Bit>, tone: [u8; 3], meter: Option<Meter>| Line::Row(label.to_owned(), value, tone, meter);
    let (cpu, gpu) = &f.hardware;
    let machine: Vec<&str> = [cpu.as_str(), gpu.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
    let mut lines = vec![
        Line::Brand(machine.join("  \u{b7}  "), f.playtime.clone()),
        Line::Hero(f.rate, f.shown),
        Line::Graph(f.times.clone(), f.frames),
    ];

    // The last minute's slowest hundredth and thousandth of frames and its longest frame; the
    // pipelines; the latency helpers.
    let mut rows = Vec::new();
    for (i, key) in ["perf.1pct_low", "perf.01pct_low", "perf.longest"].into_iter().enumerate() {
        rows.push(Line::Low(text(key).to_owned(), f.lows.map(|l| l[i]), if i == 2 { LABEL } else { WHITE }));
    }
    let [made, loaded, making, waiting] = f.pipelines;
    rows.push(row(text("perf.pipelines"), vec![num((made + loaded).to_string())], WHITE, None));
    if waiting > 0 {
        let queued = waiting.saturating_sub(making);
        let now = super::super::perf::making_now(making, f.workers);
        rows.push(row(text("perf.compiling"), phrase("perf.compiling_detail", &[now, queued.to_string()]), AMBER, None));
    }
    if let Some(lw) = f.warp {
        let value = if lw.paused_fg {
            vec![words("paused (frame gen)").in_colour(LABEL)]
        } else if lw.active {
            let mut v = vec![words(text("menu.choice.on")).in_colour(GREEN), num(format!("{:.2}", lw.angle_deg)), unit("deg")];
            match lw.subframe_kind {
                crate::latewarp::SubframeKind::Mouse => v.push(Bit::new(Kind::Unit, format!("(+{:.2} deg m)", lw.subframe_deg), 6.0)),
                crate::latewarp::SubframeKind::Stick => v.push(Bit::new(Kind::Unit, format!("(+{:.2} deg pad)", lw.subframe_deg), 6.0)),
                crate::latewarp::SubframeKind::None => {}
            }
            v
        } else {
            vec![words(text("menu.choice.off")).in_colour(LABEL)]
        };
        rows.push(row("Reflex warp", value, WHITE, None));
    }
    let antilag = match f.antilag {
        Some((true, paced)) => vec![words(text("menu.choice.on")).in_colour(GREEN), Bit::new(Kind::Unit, format!("({paced})"), 5.0)],
        Some((false, _)) => vec![words("paused (frame gen)").in_colour(LABEL)],
        None => vec![words(text("menu.choice.off")).in_colour(LABEL)],
    };
    rows.push(row("Anti-Lag 2", antilag, WHITE, None));
    section(&mut lines, "perf.section_frames", rows);

    // The card and the processor, as a hardware monitor shows them; a figure the system does not
    // give is left out, a row with none of its figures too.
    let r = f.reading;
    let mut rows = Vec::new();
    let load = r.gpu.or((!f.busy.is_nan()).then_some(f.busy));
    let mut gpu = Vec::new();
    if let Some(load) = load {
        gpu.extend(percent(load));
    }
    if let Some(mhz) = r.gpu_mhz {
        gpu.extend(clock(mhz));
    }
    if let Some(c) = r.gpu_celsius {
        let hot = if r.gpu_hot { Some(AMBER) } else { None };
        let mut figure = num(format!("{c:.0}"));
        figure.colour = hot;
        gpu.extend([figure, unit("\u{b0}C")]);
    }
    if !gpu.is_empty() {
        rows.push(row("GPU", gpu, WHITE, load.map(|l| meter(l / 100.0, if r.gpu_hot { AMBER } else { BAR }))));
    }
    if let Some(mhz) = r.vram_mhz {
        rows.push(row(text("perf.vram_clock"), clock(mhz).to_vec(), WHITE, None));
    }
    if let Some(rpm) = r.fan_rpm {
        rows.push(row(text("perf.fan"), vec![num(rpm.to_string()), unit("rpm")], WHITE, None));
    }
    if let Some(power) = r.power {
        rows.push(row(text("perf.power"), percent(power).to_vec(), WHITE, Some(meter(power / 100.0, BAR))));
    }
    let mut cpu = Vec::new();
    if let Some(load) = r.cpu {
        cpu.extend(percent(load));
    }
    if let Some(mhz) = r.cpu_mhz {
        cpu.extend(clock(mhz));
    }
    if !cpu.is_empty() {
        rows.push(row("CPU", cpu, WHITE, r.cpu.map(|l| meter(l / 100.0, BAR))));
    }
    if let Some(core) = r.cpu_core {
        rows.push(row(text("perf.cpu_core"), percent(core).to_vec(), if core >= 95.0 { AMBER } else { WHITE }, None));
    }
    if let Some(game) = r.cpu_game {
        rows.push(row(text("perf.cpu_game"), percent(game).to_vec(), WHITE, None));
    }
    if !f.copied.is_nan() {
        rows.push(row(text("perf.copies"), vec![num(format!("{:.0}", f.copied)), unit("MB/frame")], WHITE, None));
    }
    section(&mut lines, "perf.section_hardware", rows);

    // What the picture is: the size the game renders at with the upscaler's share of the output's
    // width, the output's size and range, and the upscaler with frame generation.
    let mut rows = Vec::new();
    if let Some((render, share)) = f.render {
        let mut v = vec![num(format!("{} \u{d7} {}", render[0], render[1]))];
        if let Some(p) = share {
            v.push(soft(format!("{p}%")));
        }
        rows.push(row(text("perf.render"), v, WHITE, None));
    }
    if f.output[0] > 0 {
        let range = if f.hdr { pill("HDR10").in_colour(WHITE) } else { pill("SDR") };
        rows.push(row(text("perf.output"), vec![num(format!("{} \u{d7} {}", f.output[0], f.output[1])), range], WHITE, None));
    }
    rows.push(row(text("perf.upscaler"), vec![words(f.upscaler.clone())], WHITE, None));
    section(&mut lines, "perf.section_picture", rows);

    // Memory: the game's and the PC's, the process's commit, the card's own (in use, the limit of
    // the kept textures, the budget) by the layer's pools, and the PC's shared with the card once
    // it is used.
    let mut rows = Vec::new();
    if let Some([game, used, total]) = f.ram {
        let full = used * 10 > total * 9;
        let figures = [format!("{:.1}", gb(game)), format!("{:.1}", gb(used)), format!("{:.0}", gb(total))];
        let share = |b: u64| b as f32 / total.max(1) as f32;
        let bar = Meter {
            parts: vec![(share(game), BAR), (share(used.saturating_sub(game)), if full { AMBER } else { BAR_REST })],
            marks: Vec::new(),
            thick: 3.5,
        };
        rows.push(row(text("perf.ram"), phrase("perf.ram_detail", &figures), if full { AMBER } else { WHITE }, Some(bar)));
    }
    rows.push(row("Commit", vec![num(format!("{:.1}", gb(f.commit))), unit("GB")], WHITE, None));
    if let Some(v) = &f.vram {
        let g = v.groups;
        let over = |group: [u64; 4]| if group[1] > group[0] { AMBER } else { WHITE };
        let scale = v.pools.scale.max(1) as f32;
        let share = |b: u64| b as f32 / scale;
        let bar = Meter {
            parts: v.pools.stacked.iter().map(|&(bytes, c)| (share(bytes), c)).collect(),
            marks: vec![(share(v.target), LABEL), (share(g[0][0]), WHITE)],
            thick: 6.0,
        };
        let value = vec![
            num(format!("{:.1}", gb(g[0][1]))),
            soft(format!("/ {:.1} / {:.1}", gb(v.target), gb(g[0][0]))),
            unit("GB"),
        ];
        rows.push(row("VRAM", value, over(g[0]), Some(bar)));
        for &(name, bytes, c) in &v.pools.rows {
            rows.push(Line::Pool(name.to_owned(), bytes, c, share(bytes)));
        }
        if g[1][1] >= 1 << 29 {
            let value = vec![num(format!("{:.1}", gb(g[1][1]))), soft(format!("/ {:.1}", gb(g[1][0]))), unit("GB")];
            rows.push(row(text("perf.shared"), value, over(g[1]), None));
        }
    }
    section(&mut lines, "perf.section_memory", rows);
    lines
}

/// The graph's colour for a frame of `ms` among frames whose median is `median`: calm while it
/// is near the others and under 33.3 ms (30 fps), amber then red as it is longer.
fn heat(ms: f32, median: f32) -> [u8; 3] {
    let uneven = (ms / median.max(0.1) - 1.3) / 0.9;
    let slow = (ms - 1000.0 / 30.0 - 0.5) / 16.0;
    let s = uneven.max(slow).clamp(0.0, 1.0);
    if s < 0.5 { mix(CALM, AMBER, s * 2.0) } else { mix(AMBER, RED, s * 2.0 - 1.0) }
}

/// `a` and `b` mixed, `t` of the way to `b`.
pub(super) fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    std::array::from_fn(|i| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t.clamp(0.0, 1.0)).round() as u8)
}

/// Lays the card's lines out from its top, painting them where there is a canvas: what the lines
/// need of width and where the next one would go, in reference units.
struct Card<'a> {
    c: Option<&'a mut Canvas>,
    k: f32,
    y: f32,
    left: f32,
    right: f32,
    need: f32,
}

impl Card<'_> {
    /// A text's width in reference units.
    fn wide(&self, t: Type, text: &str) -> f32 {
        measure(t.at(self.k), text) / self.k
    }

    #[allow(clippy::too_many_arguments)]
    fn write(&mut self, x: f32, baseline: f32, t: Type, colour: [u8; 3], alpha: f32, align: Align, text: &str) {
        let k = self.k;
        if let Some(c) = self.c.as_deref_mut() {
            c.write(x * k, baseline * k, t.at(k), colour, alpha, align, text);
        }
    }

    fn rect(&mut self, (x, y, w, h): (f32, f32, f32, f32), r: f32, colour: [u8; 3], alpha: f32) {
        let k = self.k;
        if let Some(c) = self.c.as_deref_mut() {
            c.round_rect((x * k, y * k, w * k, h * k), r * k, colour, alpha);
        }
    }

    fn line(&mut self, line: &Line) {
        match line {
            Line::Brand(machine, playtime) => self.brand(machine, playtime.as_deref()),
            Line::Hero(rate, shown) => self.hero(*rate, *shown),
            Line::Graph(times, frames) => self.graph(times, *frames),
            Line::Head(title) => self.head(title),
            Line::Row(label, value, tone, meter) => self.row(label, value, *tone, meter.as_ref()),
            Line::Low(label, ms, tone) => self.low(label, *ms, *tone),
            Line::Pool(name, bytes, colour, share) => self.pool(name, *bytes, *colour, *share),
        }
    }

    /// The build at the left in Clancy's red, so a screenshot says which version a player runs,
    /// the play time at the right of it, and the processor and the card at the right (under it
    /// where the line has not the room, as with the play time there).
    fn brand(&mut self, machine: &str, playtime: Option<&str>) {
        let (left, right) = (self.left, self.right);
        let name = self.wide(BRAND, "CLANCY N.");
        let version = self.wide(SMALL, env!("CARGO_PKG_VERSION"));
        let own = name + 5.0 + version;
        let hw = self.wide(SMALL, machine);
        let baseline = self.y + 10.0;
        self.write(left, baseline, BRAND, ACCENT, 1.0, Align::Left, "CLANCY N.");
        self.write(left + name + 5.0, baseline, SMALL, LABEL, 1.0, Align::Left, env!("CARGO_PKG_VERSION"));
        if let Some(time) = playtime {
            // The play time at the right of the build; the machine on the line under.
            let tw = self.wide(SMALL, time);
            self.need = self.need.max(own + GAP + tw).max(hw);
            self.write(right, baseline, SMALL, LABEL, 1.0, Align::Right, time);
            if machine.is_empty() {
                self.y += 15.0;
            } else {
                self.write(left, baseline + 15.0, SMALL, LABEL, 1.0, Align::Left, machine);
                self.y += 30.0;
            }
            return;
        }
        self.need = self.need.max(own).max(hw);
        if machine.is_empty() {
            self.y += 15.0;
        } else if own + 14.0 + hw <= right - left {
            self.write(right, baseline, SMALL, LABEL, 1.0, Align::Right, machine);
            self.y += 15.0;
        } else {
            self.write(left, baseline + 15.0, SMALL, LABEL, 1.0, Align::Left, machine);
            self.y += 30.0;
        }
    }

    /// The rate, large, with its unit in Clancy's red; with frame generation the large rate is what
    /// the screen shows and the title's own rate is small beside it (`perf::headline`). The title's
    /// frame time at the right.
    fn hero(&mut self, rate: Option<(f32, f32)>, shown: Option<f64>) {
        let (left, right) = (self.left, self.right);
        let baseline = self.y + 40.0;
        let Some((fps, ms)) = rate else {
            self.write(left, baseline, HERO, QUIET, 1.0, Align::Left, "-");
            let w = self.wide(HERO, "-");
            self.write(left + w + 6.0, baseline, HERO_UNIT, ACCENT, 1.0, Align::Left, "FPS");
            self.y += 48.0;
            return;
        };
        let head = super::super::perf::headline(f64::from(fps), shown, super::super::perf::big());
        let figure = format!("{:.0}", head.big);
        let mut x = left + self.wide(HERO, &figure);
        self.write(left, baseline, HERO, WHITE, 1.0, Align::Left, &figure);
        x += 6.0;
        self.write(x, baseline, HERO_UNIT, ACCENT, 1.0, Align::Left, "FPS");
        x += self.wide(HERO_UNIT, "FPS");
        if let Some(small) = head.small {
            x += 10.0;
            x += self.pill(x, baseline, &small.pill(), GREEN);
        }
        let time = if ms < 99.95 { format!("{ms:.1}") } else { format!("{ms:.0}") };
        let ms_w = self.wide(HERO_UNIT, "MS");
        let time_w = self.wide(TIME, &time);
        self.write(right, baseline, HERO_UNIT, LABEL, 1.0, Align::Right, "MS");
        self.write(right - ms_w - 4.0, baseline, TIME, WHITE, 1.0, Align::Right, &time);
        self.need = self.need.max(x - left + GAP + time_w + 4.0 + ms_w);
        self.y += 48.0;
    }

    /// A word in a rounded outline, its baseline at `baseline`; returns its width.
    fn pill(&mut self, x: f32, baseline: f32, text: &str, colour: [u8; 3]) -> f32 {
        let w = self.wide(PILL, text) + 10.0;
        let box_ = (x, baseline - 11.5, w, 15.0);
        self.rect(box_, 4.0, colour, 0.14);
        let k = self.k;
        if let Some(c) = self.c.as_deref_mut() {
            c.round_ring((box_.0 * k, box_.1 * k, box_.2 * k, box_.3 * k), 4.0 * k, (0.9 * k).max(1.0), colour, 0.55);
        }
        self.write(x + 5.0, baseline - 0.5, PILL, colour, 1.0, Align::Left, text);
        w
    }

    /// The last frames' times in a faint box across the card, drawn by [`plot`].
    fn graph(&mut self, times: &[f32], frames: usize) {
        let (x, y, w, h) = (self.left, self.y + 2.0, self.right - self.left, GRAPH_H);
        self.y += 2.0 + h + 4.0;
        self.rect((x, y, w, h), 5.0, LINE, 0.035);
        let k = self.k;
        if let Some(c) = self.c.as_deref_mut() {
            plot(c, (x * k, y * k, w * k, h * k), 5.0 * k, k, times, frames, 1.6, true);
        }
    }

    /// A section's heading, small and spaced, with a hairline to the right edge.
    fn head(&mut self, title: &str) {
        self.y += 9.0;
        let baseline = self.y + 9.0;
        let w = self.wide(HEAD, title);
        self.need = self.need.max(w);
        self.write(self.left, baseline, HEAD, QUIET, 1.0, Align::Left, title);
        let (from, to) = (self.left + w + 8.0, self.right);
        if to > from {
            let k = self.k;
            if let Some(c) = self.c.as_deref_mut() {
                c.round_rect((from * k, ((baseline - 3.8) * k).round(), (to - from) * k, (0.8 * k).max(1.0)), 0.0, LINE, 0.09);
            }
        }
        self.y += 15.0;
    }

    /// The width of a value's pieces.
    fn value_width(&self, value: &[Bit]) -> f32 {
        value
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let pad = if b.kind == Kind::Pill { 10.0 } else { 0.0 };
                (if i == 0 { 0.0 } else { b.gap }) + self.wide(b.ty(), &b.text) + pad
            })
            .sum()
    }

    /// A label at the left and its value against the right edge, in `tone`; and a bar under them.
    fn row(&mut self, label: &str, value: &[Bit], tone: [u8; 3], meter: Option<&Meter>) {
        let baseline = self.y + BASE;
        let label_w = self.wide(LABEL_T, label);
        let value_w = self.value_width(value);
        self.need = self.need.max(label_w + GAP + value_w);
        self.write(self.left, baseline, LABEL_T, LABEL, 1.0, Align::Left, label);
        let mut x = self.right - value_w;
        for (i, b) in value.iter().enumerate() {
            if i > 0 {
                x += b.gap;
            }
            if b.kind == Kind::Pill {
                x += self.pill(x, baseline, &b.text, b.colour(tone));
            } else {
                let w = self.wide(b.ty(), &b.text);
                self.write(x, baseline, b.ty(), b.colour(tone), 1.0, Align::Left, &b.text);
                x += w;
            }
        }
        self.y += ROW;
        if let Some(m) = meter {
            self.meter(m);
        }
    }

    /// A thin bar across the card: a faint track, the parts laid on it from the left, and the
    /// marks across it.
    fn meter(&mut self, m: &Meter) {
        let (x, y, w, h) = (self.left, self.y + 0.5, self.right - self.left, m.thick);
        self.y += 0.5 + h + 5.0;
        let k = self.k;
        let Some(c) = self.c.as_deref_mut() else {
            return;
        };
        let rect = (x * k, y * k, w * k, h * k);
        let r = rect.3 / 2.0;
        // The parts' ends, in pixels.
        let mut ends = Vec::with_capacity(m.parts.len());
        let mut at = 0.0f32;
        for &(share, colour) in &m.parts {
            let next = (at + share.max(0.0)).min(1.0);
            ends.push((rect.0 + at * rect.2, rect.0 + next * rect.2, colour));
            at = next;
        }
        for py in (rect.1.floor() as i32)..((rect.1 + rect.3).ceil() as i32) {
            for px in (rect.0.floor() as i32)..((rect.0 + rect.2).ceil() as i32) {
                let shape = rounded_cover(px as f32 + 0.5, py as f32 + 0.5, rect, r);
                if shape <= 0.0 {
                    continue;
                }
                c.put(px, py, LINE, 0.10 * shape);
                for &(a, b, colour) in &ends {
                    let over = ((px + 1) as f32).min(b) - (px as f32).max(a);
                    if over > 0.0 {
                        c.put(px, py, colour, 0.95 * shape * over.min(1.0));
                    }
                }
            }
        }
        for &(share, colour) in &m.marks {
            let mx = rect.0 + share.clamp(0.0, 1.0) * rect.2;
            let mw = (1.4 * k).max(1.0);
            let mx = mx.min(rect.0 + rect.2 - mw);
            c.round_rect((mx - mw / 2.0, rect.1 - 2.5 * k, mw, rect.3 + 5.0 * k), mw / 2.0, colour, 0.95);
        }
    }

    /// A frame time as the rate it makes and itself, each figure in a column of its own.
    fn low(&mut self, label: &str, ms: Option<f32>, tone: [u8; 3]) {
        let baseline = self.y + BASE;
        let label_w = self.wide(LABEL_T, label);
        let ms_unit = self.wide(UNIT, "ms");
        let fps_unit = self.wide(UNIT, "fps");
        let ms_col = self.wide(FIG, "000.0") + 2.5 + ms_unit;
        let fps_col = self.wide(FIG, "000") + 2.5 + fps_unit;
        self.need = self.need.max(label_w + GAP + fps_col + 14.0 + ms_col);
        self.write(self.left, baseline, LABEL_T, LABEL, 1.0, Align::Left, label);
        let right = self.right;
        match ms {
            Some(ms) => {
                let time = if ms < 99.95 { format!("{ms:.1}") } else { format!("{ms:.0}") };
                let rate = format!("{:.0}", 1000.0 / ms.max(0.001));
                self.write(right, baseline, UNIT, LABEL, 1.0, Align::Right, "ms");
                self.write(right - ms_unit - 2.5, baseline, FIG, tone, 1.0, Align::Right, &time);
                let at = right - ms_col - 14.0;
                self.write(at, baseline, UNIT, LABEL, 1.0, Align::Right, "fps");
                self.write(at - fps_unit - 2.5, baseline, FIG, tone, 1.0, Align::Right, &rate);
            }
            None => self.write(right, baseline, FIG, LABEL, 1.0, Align::Right, "-"),
        }
        self.y += ROW;
    }

    /// A pool of the card's memory: a dot of its colour, its name, a small bar of its share of the
    /// memory bar and its size.
    fn pool(&mut self, name: &str, bytes: u64, colour: [u8; 3], share: f32) {
        let baseline = self.y + 10.5;
        let (figure, unit_) = size(bytes);
        let size_col = self.wide(POOL_FIG, "00.0") + 2.5 + self.wide(UNIT, "MB");
        let name_w = self.wide(POOL, name);
        const BAR_W: f32 = 36.0;
        self.need = self.need.max(12.0 + name_w + 10.0 + BAR_W + 10.0 + size_col);
        let left = self.left;
        let right = self.right;
        let middle = baseline - 4.0;
        self.rect((left + 0.5, middle - 3.2, 6.4, 6.4), 3.2, colour, 1.0);
        let name_colour = if colour == UNNAMED { QUIET } else { SOFT };
        self.write(left + 12.0, baseline, POOL, name_colour, 1.0, Align::Left, name);
        let unit_w = self.wide(UNIT, unit_);
        self.write(right, baseline, UNIT, LABEL, 1.0, Align::Right, unit_);
        self.write(right - unit_w - 2.5, baseline, POOL_FIG, WHITE, 1.0, Align::Right, &figure);
        let bar_x = right - size_col - 10.0 - BAR_W;
        self.rect((bar_x, middle - 1.5, BAR_W, 3.0), 1.5, LINE, 0.08);
        if share > 0.0 {
            self.rect((bar_x, middle - 1.5, (BAR_W * share.min(1.0)).max(3.0), 3.0), 1.5, colour, 0.9);
        }
        self.y += 14.5;
    }
}

/// The last frames' `times` (oldest first, room for `frames`) as an area under a line `line`
/// reference units thick, in `rect` (pixels, at a scale of `k`) with corners rounded by `r`: the
/// newest at the right, with dashed guides at 60 and 30 fps and their figures where `guides`; on a
/// scale whose top is well over the usual frame (2.4 times the median, and a little over 30 fps's),
/// so that the line runs low and a hitch stands up from it (one past the top is cut there);
/// coloured by [`heat`]. The medium panel's graph, and the small panel's line under its figures.
#[allow(clippy::too_many_arguments)]
pub(super) fn plot(c: &mut Canvas, rect: (f32, f32, f32, f32), r: f32, k: f32, times: &[f32], frames: usize, line: f32, guides: bool) {
    let mut sorted = times.to_vec();
    sorted.sort_by(f32::total_cmp);
    let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
    let top = (median * 2.4).max(1000.0 / 30.0 * 1.1);
    let bottom = rect.1 + rect.3;
    // (Room above the top for a guide's figure; less in a low box.)
    let plot = rect.3 - (6.0 * k).min(rect.3 * 0.12);
    let y_of = |ms: f32| bottom - (ms / top).min(1.0) * plot;
    // The guides' dashes under the area, their figures over it (just above their lines).
    let guides: Vec<(f32, &str)> = [(1000.0 / 60.0, "60"), (1000.0 / 30.0, "30")]
        .into_iter()
        .filter(|&(ms, _)| guides && ms <= top * 0.92)
        .map(|(ms, label)| (y_of(ms).round(), label))
        .collect();
    let thick = (0.8 * k).max(1.0);
    for &(gy, _) in &guides {
        let mut gx = rect.0 + 4.0 * k;
        while gx < rect.0 + rect.2 - 4.0 * k {
            let dash = (gx, gy - thick / 2.0, (3.0 * k).min(rect.0 + rect.2 - 4.0 * k - gx), thick);
            c.round_rect(dash, 0.0, LINE, 0.16);
            gx += 6.0 * k;
        }
    }
    let n = times.len();
    // Around 30 fps the two lines are too near for a figure between them: 60's goes under its
    // line, or out where the box has no room for it there.
    let near = guides.len() == 2 && guides[0].0 - guides[1].0 < 11.0 * k;
    let labels = |c: &mut Canvas| {
        for (i, &(gy, label)) in guides.iter().enumerate() {
            let baseline = if near && i == 0 { gy + 8.5 * k } else { gy - 2.5 * k };
            if baseline < bottom {
                c.write(rect.0 + 6.0 * k, baseline, GUIDE.at(k), LABEL, 0.85, Align::Left, label);
            }
        }
    };
    if n < 2 {
        labels(c);
        return;
    }
    let step = rect.2 / (frames.max(n).max(2) - 1) as f32;
    let first = rect.0 + rect.2 - (n - 1) as f32 * step;
    let points: Vec<(f32, f32)> = times.iter().enumerate().map(|(i, &ms)| (first + i as f32 * step, y_of(ms))).collect();
    let colours: Vec<[u8; 3]> = times.iter().map(|&ms| heat(ms, median)).collect();
    // The area: each column from the line down, fading, inside the graph's rounded box.
    for col in (first.floor() as i32).max(rect.0 as i32)..((rect.0 + rect.2).ceil() as i32) {
        let cx = col as f32 + 0.5;
        let t = ((cx - first) / step).clamp(0.0, (n - 1) as f32);
        let i = (t.floor() as usize).min(n - 2);
        let along = t - i as f32;
        let ly = points[i].1 + (points[i + 1].1 - points[i].1) * along;
        let colour = mix(colours[i], colours[i + 1], along);
        for row in (ly.floor() as i32)..(bottom.ceil() as i32) {
            let cy = row as f32 + 0.5;
            let under = ((row + 1) as f32 - ly).clamp(0.0, 1.0);
            let depth = ((cy - ly) / (bottom - ly).max(1.0)).clamp(0.0, 1.0);
            let a = (0.32 - 0.27 * depth) * under * rounded_cover(cx, cy, rect, r);
            c.put(col, row, colour, a);
        }
    }
    // The line, each piece in the colour of the slower of its frames.
    let pieces: Vec<[u8; 3]> = (0..n - 1).map(|i| if times[i] > times[i + 1] { colours[i] } else { colours[i + 1] }).collect();
    c.polyline(&points, &pieces, line * k, 1.0);
    labels(c);
}

/// Lays `lines` out at a scale of `k` with contents `inner` wide, painting them into `c` if
/// given: the width they need and the card's height, in reference units.
fn lay(lines: &[Line], k: f32, inner: f32, c: Option<&mut Canvas>) -> (f32, f32) {
    let mut card = Card { c, k, y: PAD_TOP, left: PAD, right: PAD + inner, need: 0.0 };
    for line in lines {
        card.line(line);
    }
    (card.need, card.y + PAD_BOTTOM)
}

/// The contents' width and the card's height at a scale of `k`, in reference units: as wide as
/// its rows need, at least [`LEAST`] and the widest it was while it shows (`widest`).
fn measured(lines: &[Line], k: f32, widest: f32) -> (f32, f32) {
    let need = lay(lines, k, LEAST, None).0;
    let inner = LEAST.max(need).max(widest).ceil();
    (inner, lay(lines, k, inner, None).1)
}

/// The card for `f` on a screen `height` high (the small panel's scale, times the menu's), as a
/// premultiplied picture; `widest` is the widest its contents were while it shows, kept by the
/// caller.
pub(super) fn paint(f: &Figures, height: u32, widest: &mut f32) -> Canvas {
    let lines = lines(f);
    let mut k = super::small::scale(height) * panels::scale();
    let (mut inner, mut tall) = measured(&lines, k, *widest);
    // Too tall for the screen at the scale asked: smaller, so that all of it shows.
    let room = height as f32 - 2.0 * (14 * height).div_ceil(941) as f32;
    if tall * k > room && room > 0.0 {
        k *= room / (tall * k);
        (inner, tall) = measured(&lines, k, *widest);
    }
    *widest = inner;
    let (w, h) = (((inner + 2.0 * PAD) * k).ceil() as u32, (tall * k).ceil() as u32);
    let mut c = Canvas::new(w, h);
    lay(&lines, k, inner, Some(&mut c));
    let card = (0.0, 0.0, w as f32, h as f32);
    let r = RADIUS * k;
    c.round_ring(card, r, (0.9 * k).max(1.0), LINE, 0.10);
    // The ground under it all: the menu's colour, darker as the menu's shade is, never quite clear.
    let ground = 0.5 + 0.45 * panels::opacity();
    super::shade(&mut c.px, w, |x, y| ground * rounded_cover(x as f32 + 0.5, y as f32 + 0.5, card, r));
    c
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::overlay::perf::{Pools, Vram};

    const GB: u64 = 1 << 30;
    const MB: u64 = 1 << 20;

    /// Figures as a run with frame generation, an upscaler and the card's memory well used gives
    /// them: the same each time, so the card can be looked at without the game.
    pub(in crate::overlay) fn sample() -> Figures {
        // A steady 72 fps with a little jitter, two hitches and a slow patch.
        let times: Vec<f32> = (0..120)
            .map(|i| {
                let wobble = ((i as f32 * 0.7).sin() * 0.9) + ((i as f32 * 2.3).cos() * 0.5);
                match i {
                    41 => 31.0,
                    42 => 19.0,
                    88 => 44.0,
                    95..=99 => 21.5,
                    _ => 13.8 + wobble,
                }
            })
            .collect();
        let stacked = vec![
            (3_900 * MB, [86, 156, 255]),
            (1_700 * MB, [255, 146, 72]),
            (1_100 * MB, [96, 206, 124]),
            (700 * MB, [184, 124, 255]),
            (420 * MB, [112, 132, 162]),
            (300 * MB, [255, 98, 124]),
            (150 * MB, [80, 214, 214]),
            (600 * MB, UNNAMED),
        ];
        let rows = vec![
            ("streamed textures", 3_900 * MB, [86, 156, 255]),
            ("texture objects", 1_700 * MB, [255, 146, 72]),
            ("title memory copies", 1_100 * MB, [96, 206, 124]),
            ("geometry pieces", 700 * MB, [184, 124, 255]),
            ("named by no pool", 600 * MB, UNNAMED),
            ("heaps' free space", 420 * MB, [112, 132, 162]),
            ("ray tracing", 300 * MB, [255, 98, 124]),
            ("bind scratch, tables", 150 * MB, [80, 214, 214]),
            ("the smaller ones", 40 * MB, [136, 140, 150]),
        ];
        Figures {
            playtime: Some(super::super::super::perf::playtime_text(42, Some(1865))),
            rate: Some((72.4, 13.8)),
            shown: Some(144.6),
            times,
            frames: 120,
            lows: Some([22.1, 38.5, 44.0]),
            hardware: ("Ryzen 7 7800X3D".into(), "RTX 4070 Ti".into()),
            reading: crate::overlay::sensors::Reading {
                cpu: Some(46.0),
                cpu_core: Some(88.0),
                cpu_game: Some(31.0),
                cpu_mhz: Some(4950.0),
                gpu: Some(97.0),
                gpu_mhz: Some(2745.0),
                vram_mhz: Some(10501.0),
                gpu_celsius: Some(67.0),
                gpu_hot: false,
                fan_rpm: Some(1480),
                power: Some(86.0),
            },
            busy: f32::NAN,
            copied: 14.0,
            render: Some(([1708, 960], Some(66))),
            output: [2560, 1440],
            hdr: false,
            upscaler: "DLSS 310.2.1 + DLSS frame gen x2".into(),
            ram: Some([63 * GB / 10, 214 * GB / 10, 32 * GB]),
            commit: 148 * GB / 10,
            vram: Some(Vram {
                groups: [[115 * GB / 10, 91 * GB / 10, 0, 0], [16 * GB, 7 * GB / 10, 0, 0]],
                target: 98 * GB / 10,
                pools: Pools { stacked, rows, scale: 115 * GB / 10 },
            }),
            pipelines: [3120, 18850, 2, 14],
            workers: None,
            warp: None,
            antilag: Some((true, 51234)),
        }
    }

    /// Paints the card from [`sample`] over a scene at 1920x1080 and at 2560x1440 and writes
    /// `target/perf-panel-preview.png` and `target/perf-panel-preview-1440p.png`.
    #[test]
    #[ignore = "writes pictures to look at: cargo test -p clancy-gpu perf_panel_preview -- --ignored"]
    fn perf_panel_preview() {
        let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        for ((w, h), name) in [((1920u32, 1080u32), "perf-panel-preview.png"), ((2560, 1440), "perf-panel-preview-1440p.png")] {
            let mut widest = 0.0;
            let card = paint(&sample(), h, &mut widest);
            let px = super::super::over_a_scene(w, h, &card);
            let raw: Vec<u8> = px.iter().flatten().copied().collect();
            std::fs::create_dir_all(&target).expect("target folder");
            std::fs::write(target.join(name), crate::capture::png_rgb(w, h, &raw)).expect("written");
        }
    }

    /// Every figure of the sample reaches the card: a row for each.
    #[test]
    fn every_figure_has_a_line() {
        let lines = lines(&sample());
        let labels: Vec<String> = lines
            .iter()
            .filter_map(|l| match l {
                Line::Row(label, ..) | Line::Low(label, ..) | Line::Pool(label, ..) => Some(label.clone()),
                _ => None,
            })
            .collect();
        for wanted in ["GPU", "CPU", "Commit", "VRAM", "Anti-Lag 2", "streamed textures", "the smaller ones"] {
            assert!(labels.iter().any(|l| l == wanted), "{wanted} missing from {labels:?}");
        }
        // Lows, pipelines, compiling, Anti-Lag; GPU, VRAM clock, fan, power, CPU, core, game,
        // copies; render, output, upscaler; RAM, Commit, VRAM, nine pools, shared.
        assert_eq!(labels.len(), 6 + 8 + 3 + 3 + 9 + 1);
        assert_eq!(lines.iter().filter(|l| matches!(l, Line::Head(_))).count(), 4);
    }

    /// A row longer than the card widens it; the card does not narrow again while it shows.
    #[test]
    fn a_long_row_widens_the_card_and_it_stays_wide() {
        let mut f = sample();
        let mut widest = 0.0;
        let narrow = paint(&f, 1080, &mut widest).w;
        f.upscaler = "an upscaler with a very long name indeed, and its version 1.2.3.4".into();
        let wide = paint(&f, 1080, &mut widest).w;
        assert!(wide > narrow, "{wide} > {narrow}");
        f.upscaler = "DLSS".into();
        assert_eq!(paint(&f, 1080, &mut widest).w, wide);
    }

    /// At a scale too large for the screen the card is made smaller to fit it.
    #[test]
    fn the_card_fits_a_small_screen() {
        let mut widest = 0.0;
        let card = paint(&sample(), 600, &mut widest);
        assert!(card.h <= 600, "{}", card.h);
    }

    #[test]
    fn phrases_keep_their_words_and_figures_in_order() {
        let bits = phrase("perf.ram_detail", &["6.3".into(), "21.4".into(), "32".into()]);
        let kinds: Vec<Kind> = bits.iter().map(|b| b.kind).collect();
        assert_eq!(bits.iter().filter(|b| b.kind == Kind::Num).count(), 3);
        assert_eq!(kinds.iter().filter(|&&k| k == Kind::Num).count(), 3);
        assert!(bits.iter().any(|b| b.text == "21.4"));
    }
}
