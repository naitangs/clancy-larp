//! What a long session changes: a line a minute with the figures that tell
//! a frame rate that fell for good from one that follows the scene.
//!
//! Reports of a run that is fine for 15 to 90 minutes and then stays at 2
//! to 10 fps until the title is started again show one signature in
//! `play.log`: the frame line's "ms on the GPU" (the wait for the card)
//! steps from a few ms to 50 to 500 and stays there, also in the pause
//! menu, with the card's own memory in use just under its budget. The
//! frame line does not say which of the layer's pools grew up to that
//! budget: the account of them (`crate::hostmem`) is a debug line. This
//! module says it at the default level, once a minute, as changes:
//!
//! - **the minute's line**: the world's frame rate and wait for the card
//!   over the minute beside the run's best minute, and every figure of
//!   the account with its change since the last line;
//! - **a warning** when a minute's wait for the card is several times the
//!   best minute's ([`COLLAPSE_TIMES`]), with what changed since the last
//!   minute that was still near the best: the step that came with the fall;
//! - **a scene break's summary**: a break is a stretch with next to no
//!   draws (a load, a full-screen menu, a cut to black: [`BREAK_DRAWS`])
//!   between two stretches of the world. Once the world has run again for
//!   [`SETTLE`] samples the line says the frame rate and the wait before
//!   and after, and what every figure changed by across the break. A
//!   cutscene drawn by the world's own passes with no cut to black is not
//!   a break by this test; the minute's lines cover it.
//!
//! - **a step of on the card in no pool**: a rise of 48 MB or more within
//!   10 s ([`Steps`]) is said with what the layer made in that time (host
//!   view heaps, frame generation and upscaler contexts, the swap chain,
//!   pipelines kept), so a log names the cause of each step.
//!
//! The minute's figures are read only when a line needs them
//! ([`Watch::feed`]'s `figures`); the steps' look reads the card's use and
//! the account's total once a second.
//! `CLANCY_SESSION_WATCH=0` (or `off`, `false`, `no`) writes none.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// Draws a frame from which a sample counts as the world.
const WORLD_DRAWS: f64 = 1000.0;
/// Draws a frame under which a sample counts as a scene break.
const BREAK_DRAWS: f64 = 500.0;
/// Samples under [`BREAK_DRAWS`] in a row that make a break.
const BREAK_SAMPLES: u32 = 3;
/// World samples in a row after a break before its summary is written.
const SETTLE: u32 = 20;
/// World samples kept for the "before" of a break.
const BEFORE: usize = 30;
/// Seconds between two of the minute's lines.
const EVERY: f64 = 60.0;
/// World samples a minute needs to be compared with the best.
const MINUTE_LEAST: u32 = 20;
/// A minute's wait for the card that is this many times the best
/// minute's, and at least [`COLLAPSE_LEAST_MS`], is said as a warning.
const COLLAPSE_TIMES: f64 = 4.0;
const COLLAPSE_LEAST_MS: f64 = 20.0;
/// A minute within this many times the best minute's wait (or under
/// [`COLLAPSE_LEAST_MS`]) is "still near the best".
const NEAR_TIMES: f64 = 2.0;
/// Changes under this many MB are left out of a list of changes.
const SAID_FROM_MB: i64 = 8;

/// One figure of the account.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Figure {
    pub(crate) name: &'static str,
    pub(crate) value: i64,
    /// Bytes, said in MB; otherwise a count.
    pub(crate) bytes: bool,
}

impl Figure {
    pub(crate) fn bytes(name: &'static str, value: u64) -> Self {
        Self {
            name,
            value: value as i64,
            bytes: true,
        }
    }
    pub(crate) fn count(name: &'static str, value: u64) -> Self {
        Self {
            name,
            value: value as i64,
            bytes: false,
        }
    }
    fn said(&self) -> i64 {
        if self.bytes {
            self.value >> 20
        } else {
            self.value
        }
    }
}

/// One second of the frame line.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sample {
    /// Seconds the sample covers.
    pub(crate) secs: f64,
    pub(crate) fps: f64,
    /// Of a frame, ms waiting for the card.
    pub(crate) gpu_ms: f64,
    pub(crate) draws: f64,
}

/// A line to write.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Line {
    Info(String),
    Warn(String),
}

#[derive(Debug, Clone, Copy, Default)]
struct Mean {
    fps: f64,
    gpu_ms: f64,
    n: u32,
}

impl Mean {
    fn add(&mut self, s: &Sample) {
        self.fps += s.fps;
        self.gpu_ms += s.gpu_ms;
        self.n += 1;
    }
    fn fps(&self) -> f64 {
        if self.n == 0 {
            0.0
        } else {
            self.fps / f64::from(self.n)
        }
    }
    fn gpu_ms(&self) -> f64 {
        if self.n == 0 {
            0.0
        } else {
            self.gpu_ms / f64::from(self.n)
        }
    }
}

struct Break {
    /// The world's mean before it, and the figures as it began.
    before: Mean,
    figures: Vec<Figure>,
    /// Seconds under [`BREAK_DRAWS`].
    secs: f64,
    /// World samples since it ended, and their mean.
    after: Mean,
}

/// The session's state (module comment). Fed once a second.
#[derive(Default)]
pub(crate) struct Watch {
    /// Seconds since the start, and at the last minute's line.
    now: f64,
    written: f64,
    minutes: u32,
    /// The world's samples of the minute being gathered.
    minute: Mean,
    /// The best minute so far (the lowest wait for the card).
    best: Option<Mean>,
    /// The figures at the last minute's line, and at the last minute that
    /// was near the best, with its number.
    last: Option<Vec<Figure>>,
    near: Option<(u32, Vec<Figure>)>,
    /// Whether the last compared minute was a collapsed one (the warning is
    /// written when one begins, not every minute of it).
    collapsed: bool,
    /// The last world samples, newest last.
    recent: Vec<Sample>,
    /// Samples under [`BREAK_DRAWS`] in a row, their seconds, and the
    /// figures read at the first of them.
    low: u32,
    low_secs: f64,
    low_figures: Option<Vec<Figure>>,
    /// Whether the world was seen at all (the start's menu is no break).
    world_seen: bool,
    open: Option<Break>,
    breaks: u32,
}

/// The changes from `from` to `to` worth saying, largest first: `name
/// +change (now value)`. Figures are matched by name.
fn changes(from: &[Figure], to: &[Figure]) -> String {
    let mut list: Vec<(i64, String)> = to
        .iter()
        .filter_map(|t| {
            let f = from.iter().find(|f| f.name == t.name)?;
            let d = t.said() - f.said();
            let least = if t.bytes { SAID_FROM_MB } else { 1 };
            (d.abs() >= least).then(|| (d, format!("{} {:+} (now {})", t.name, d, t.said())))
        })
        .collect();
    list.sort_by_key(|(d, _)| std::cmp::Reverse(d.abs()));
    if list.is_empty() {
        "nothing by 8 MB or more".to_owned()
    } else {
        list.into_iter()
            .map(|(_, s)| s)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Every figure with its change since `from` (where there is one).
fn all(from: Option<&[Figure]>, to: &[Figure]) -> String {
    to.iter()
        .filter(|t| t.value != 0)
        .map(|t| {
            let d = from
                .and_then(|f| f.iter().find(|f| f.name == t.name))
                .map(|f| t.said() - f.said());
            match d {
                Some(d) if d != 0 => format!("{} {} ({:+})", t.name, t.said(), d),
                _ => format!("{} {}", t.name, t.said()),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl Watch {
    /// Takes a second's sample; `figures` reads the account and is called
    /// only when a line or a break's start needs it.
    /// `stream` gives the minute's streaming figures, read once a minute line
    /// is written and put at its end (empty: none).
    pub(crate) fn feed(
        &mut self,
        s: Sample,
        figures: &mut dyn FnMut() -> Vec<Figure>,
        stream: &mut dyn FnMut() -> String,
    ) -> Vec<Line> {
        let mut lines = Vec::new();
        self.now += s.secs;
        if s.draws >= WORLD_DRAWS {
            self.world(s, figures, &mut lines);
        } else if s.draws < BREAK_DRAWS && self.world_seen {
            if self.low == 0 {
                self.low_figures = Some(figures());
                self.low_secs = 0.0;
            }
            self.low += 1;
            self.low_secs += s.secs;
            if let Some(open) = self.open.as_mut() {
                // The world did not settle after the break before: the two are one.
                open.secs += s.secs;
                open.after = Mean::default();
            }
        }
        if self.now - self.written >= EVERY {
            self.minute_line(figures, stream, &mut lines);
        }
        lines
    }

    fn world(
        &mut self,
        s: Sample,
        figures: &mut dyn FnMut() -> Vec<Figure>,
        lines: &mut Vec<Line>,
    ) {
        self.world_seen = true;
        if self.low >= BREAK_SAMPLES && self.open.is_none() {
            let mut before = Mean::default();
            self.recent.iter().for_each(|r| before.add(r));
            self.open = Some(Break {
                before,
                figures: self.low_figures.take().unwrap_or_default(),
                secs: self.low_secs,
                after: Mean::default(),
            });
        }
        self.low = 0;
        self.minute.add(&s);
        if let Some(open) = self.open.as_mut() {
            open.after.add(&s);
        }
        if let Some(b) = self.open.take_if(|o| o.after.n >= SETTLE) {
            self.breaks += 1;
            let now = figures();
            lines.push(Line::Info(format!(
                "session watch: scene break {} ({:.0} s with under {BREAK_DRAWS:.0} draws a frame: a load, a menu or a cut to \
                 black) and {SETTLE} s of the world since: before it {:.1} fps with {:.1} ms a frame waiting for the GPU, \
                 after it {:.1} fps with {:.1} ms; changed across it, MB: {}",
                self.breaks,
                b.secs,
                b.before.fps(),
                b.before.gpu_ms(),
                b.after.fps(),
                b.after.gpu_ms(),
                changes(&b.figures, &now),
            )));
            self.recent.clear();
        }
        if self.recent.len() == BEFORE {
            self.recent.remove(0);
        }
        self.recent.push(s);
    }

    fn minute_line(
        &mut self,
        figures: &mut dyn FnMut() -> Vec<Figure>,
        stream: &mut dyn FnMut() -> String,
        lines: &mut Vec<Line>,
    ) {
        self.written = self.now;
        self.minutes += 1;
        let now = figures();
        let m = std::mem::take(&mut self.minute);
        let world = if m.n == 0 {
            "no second of it in the world".to_owned()
        } else {
            format!(
                "in the world {:.1} fps with {:.1} ms a frame waiting for the GPU",
                m.fps(),
                m.gpu_ms()
            )
        };
        let best = self.best.map_or_else(String::new, |b| {
            format!(
                " (the run's best minute: {:.1} fps with {:.1} ms)",
                b.fps(),
                b.gpu_ms()
            )
        });
        let stream = stream();
        lines.push(Line::Info(format!(
            "session watch (CLANCY_SESSION_WATCH=0 for none): minute {}: {world}{best}; MB and counts now, with the change since \
             the last line: {}{}",
            self.minutes,
            all(self.last.as_deref(), &now),
            if stream.is_empty() { String::new() } else { format!("; {stream}") },
        )));
        if m.n >= MINUTE_LEAST {
            let best = *self.best.get_or_insert(m);
            let near = m.gpu_ms() < COLLAPSE_LEAST_MS || m.gpu_ms() <= best.gpu_ms() * NEAR_TIMES;
            let collapsed =
                m.gpu_ms() >= COLLAPSE_LEAST_MS && m.gpu_ms() >= best.gpu_ms() * COLLAPSE_TIMES;
            if collapsed && !self.collapsed {
                let since = self.near.as_ref().map_or_else(
                    || "no earlier minute of this run was near the best".to_owned(),
                    |(minute, then)| {
                        format!(
                            "changed since minute {minute}, the last near the best, MB: {}",
                            changes(then, &now)
                        )
                    },
                );
                lines.push(Line::Warn(format!(
                    "session watch: frames wait for the GPU {:.1} ms in the world this minute, {:.0} times the run's best \
                     minute ({:.1} ms): {:.1} fps against {:.1}. When this stays, also in a menu, the system has likely moved \
                     memory of the layer's off the card (the card's own use at its budget); starting the title again undoes \
                     it. {since}",
                    m.gpu_ms(),
                    m.gpu_ms() / best.gpu_ms().max(0.1),
                    best.gpu_ms(),
                    m.fps(),
                    best.fps(),
                )));
            }
            if collapsed || near {
                self.collapsed = collapsed;
            }
            if near {
                self.near = Some((self.minutes, now.clone()));
            }
            if m.gpu_ms() < best.gpu_ms() {
                self.best = Some(m);
            }
        }
        self.last = Some(now);
    }
}

/// What the layer makes that takes the card's memory in none of its pools
/// (on the card in no pool, with the driver's and the runtime's own):
/// counted as made ([`made`]), so a step of that figure can be told
/// ([`Steps`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Made {
    /// A host shader-visible view heap (`crate::descriptor::host`).
    ViewHeap,
    /// A host shader-visible sampler heap.
    SamplerHeap,
    /// A frame generation context or feature (`crate::dlssfg`, `crate::xefg`).
    FrameGeneration,
    /// An upscaler's context or feature (`crate::dlss`, `crate::fsr`).
    Upscaler,
    /// The swap chain, or its buffers made again.
    SwapChain,
}

/// [`Made`]'s kinds, in its order, as a step's line names them: one, more.
const MADE_NAMES: [[&str; 2]; 5] = [
    ["host view heap", "host view heaps"],
    ["host sampler heap", "host sampler heaps"],
    ["frame generation context", "frame generation contexts"],
    ["upscaler context", "upscaler contexts"],
    [
        "swap chain made (or its buffers again)",
        "swap chains made (or their buffers again)",
    ],
];

/// By [`Made`]: how many were made since the start and their bytes where
/// known.
static MADE: [[AtomicU64; 2]; 5] = [const { [const { AtomicU64::new(0) }; 2] }; 5];

/// Counts a `what` made, of `bytes` on the card (0: not known).
pub(crate) fn made(what: Made, bytes: u64) {
    let [n, b] = &MADE[what as usize];
    n.fetch_add(1, Relaxed);
    b.fetch_add(bytes, Relaxed);
}

/// Counts `bytes` more on the card for a `what` counted already ([`made`]),
/// which made them later.
pub(crate) fn grew(what: Made, bytes: u64) {
    MADE[what as usize][1].fetch_add(bytes, Relaxed);
}

/// What the layer has made since the start, read at a look ([`Steps`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Ledger {
    /// By [`Made`]: how many and their bytes.
    made: [[u64; 2]; 5],
    /// Host pipelines kept, compiled by the driver and loaded from the
    /// pipeline library.
    pipelines: [u64; 3],
    /// Bytes let go and waiting for lists to run, now.
    held: u64,
    /// Host view heaps alive now, and their bytes.
    views_alive: [u64; 2],
}

/// The ledger as it stands.
fn ledger() -> Ledger {
    let [compiled, loaded, ..] = crate::pipeline::host_counts();
    Ledger {
        made: MADE
            .each_ref()
            .map(|k| k.each_ref().map(|a| a.load(Relaxed))),
        pipelines: [crate::pipeline::pipelines_kept(), compiled, loaded],
        held: crate::host::held_for_lists()[1],
        views_alive: crate::descriptor::host::alive_now(false),
    }
}

/// A rise of on the card in no pool from the lowest look of the last
/// [`STEP_SECS`] that is told ([`Steps`]).
const STEP_BYTES: i64 = 48 << 20;
/// Seconds of looks a rise is measured over.
const STEP_SECS: f64 = 10.0;

/// One look ([`Steps::look`]).
#[derive(Debug, Clone, Copy)]
struct StepLook {
    at: f64,
    no_pool: i64,
    ledger: Ledger,
}

/// The steps of on the card in no pool: once a second the figure is looked
/// at, and a rise of [`STEP_BYTES`] or more from the lowest look of the last
/// [`STEP_SECS`] is said once, with what the layer made from that look on.
/// The looks start again from the one that said it.
#[derive(Default)]
pub(crate) struct Steps {
    now: f64,
    looks: std::collections::VecDeque<StepLook>,
}

impl Steps {
    /// Takes a look `secs` after the last: on the card in no pool, the
    /// card's own in use and its budget, and the ledger. A rise to say
    /// gives its line.
    pub(crate) fn look(
        &mut self,
        secs: f64,
        no_pool: i64,
        card: [u64; 2],
        ledger: Ledger,
    ) -> Option<String> {
        self.now += secs;
        let now = self.now;
        self.looks.retain(|l| now - l.at <= STEP_SECS + 1e-6);
        let here = StepLook {
            at: now,
            no_pool,
            ledger,
        };
        let low = self.looks.iter().min_by_key(|l| l.no_pool).copied();
        let line = low
            .filter(|low| no_pool - low.no_pool >= STEP_BYTES)
            .map(|low| step_line(&low, &here, card));
        if line.is_some() {
            self.looks.clear();
        }
        self.looks.push_back(here);
        line
    }
}

/// The line of a rise of on the card in no pool from `from` to `to`, with
/// the card's own in use and its budget.
fn step_line(from: &StepLook, to: &StepLook, card: [u64; 2]) -> String {
    let (a, b) = (&from.ledger, &to.ledger);
    let mut list = Vec::new();
    for (i, names) in MADE_NAMES.iter().enumerate() {
        let n = b.made[i][0].saturating_sub(a.made[i][0]);
        if n == 0 {
            continue;
        }
        let bytes = b.made[i][1].saturating_sub(a.made[i][1]);
        let mut said = format!("{n} {}", names[usize::from(n > 1)]);
        if bytes != 0 {
            said += &format!(" ({})", crate::descriptor::host::mb_or_kb(bytes));
        }
        if i == Made::ViewHeap as usize {
            said += &format!(
                ", host view heaps alive now {}, {}",
                b.views_alive[0],
                crate::descriptor::host::mb_or_kb(b.views_alive[1])
            );
        }
        list.push(said);
    }
    let [kept, compiled, loaded] =
        std::array::from_fn::<u64, 3, _>(|i| b.pipelines[i].saturating_sub(a.pipelines[i]));
    if kept + compiled + loaded != 0 {
        list.push(format!(
            "{kept} host pipelines kept ({compiled} compiled by the driver, {loaded} loaded from the pipeline library)"
        ));
    }
    let held = (b.held >> 20) as i64 - (a.held >> 20) as i64;
    if held.abs() >= SAID_FROM_MB {
        list.push(format!("let go and waiting for lists to run {held:+} MB"));
    }
    let made = if list.is_empty() {
        "nothing of the layer's (no host heap, frame generation or upscaler context, swap chain or pipeline): the \
         driver's or the runtime's own"
            .to_owned()
    } else {
        list.join("; ")
    };
    format!(
        "card memory: on the card in no pool of the layer's rose {} MB in {:.0} s, to {} MB (the card's own in use {} \
         MB of a budget of {} MB); made in that time: {made}",
        (to.no_pool - from.no_pool) >> 20,
        to.at - from.at,
        to.no_pool >> 20,
        card[0] >> 20,
        card[1] >> 20,
    )
}

/// The steps' look of this second ([`Steps`]): `None` before the host is
/// made or where the system reports no figures, else the line of a rise.
fn step_look(secs: f64) -> Option<String> {
    static STEPS: Mutex<Option<Steps>> = Mutex::new(None);
    let [own, _] = crate::host::host_if_initialized()?.video_memory_groups()?;
    let card = crate::hostmem::now().total(crate::hostmem::Place::Card);
    let no_pool = own[1] as i64 - card as i64;
    let ledger = ledger();
    STEPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(Steps::default)
        .look(secs, no_pool, [own[1], own[0]], ledger)
}

fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| {
            v != "0"
                && !v.eq_ignore_ascii_case("off")
                && !v.eq_ignore_ascii_case("false")
                && !v.eq_ignore_ascii_case("no")
        })
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| flag_on(std::env::var_os("CLANCY_SESSION_WATCH").as_deref()))
}

/// The account's figures as they stand: the system's count, the layer's
/// pools on the card, its heaps' free space, and what is on the card in no
/// pool of the layer's.
fn figures() -> Vec<Figure> {
    use crate::hostmem::Place;
    let a = crate::hostmem::now();
    let card = a.total(Place::Card);
    let mut out = Vec::with_capacity(24);
    if let Some([own, shared]) =
        crate::host::host_if_initialized().and_then(|h| h.video_memory_groups())
    {
        out.push(Figure::bytes("the card's own in use", own[1]));
        out.push(Figure::bytes("its budget", own[0]));
        out.push(Figure::bytes(
            "the PC's shared with the card in use",
            shared[1],
        ));
        out.push(Figure {
            name: "on the card in no pool",
            value: own[1] as i64 - card as i64,
            bytes: true,
        });
    }
    out.push(Figure::bytes("the layer's pools on the card", card));
    for (pool, bytes) in a.largest(Place::Card) {
        out.push(Figure::bytes(pool.name(), bytes));
    }
    out.push(Figure::bytes(
        "kept mip textures (of the streamed)",
        crate::mips::kept_bytes(),
    ));
    out.push(Figure::bytes(
        "free in the layer's heaps on the card",
        a.free[Place::Card as usize],
    ));
    out.push(Figure::bytes(
        "free in the streamed textures' heaps",
        a.streamed_free,
    ));
    out.push(Figure::bytes(
        "the layer's in the PC's memory",
        a.total(Place::Pc),
    ));
    let [.., heaps, released] = crate::heaps::counts();
    out.push(Figure::count("heaps of placed buffers held", heaps));
    out.push(Figure::count("heaps of placed buffers released", released));
    // What the card's use outside the layer's pools may grow with: the
    // host pipelines kept, never let go (on the card in no pool grew in
    // steps of 100-250 MB as they grew, on 8 GB cards, #1210), and what
    // waits for every list live when it was let go
    // (`crate::host::retire_as`, the hold of heaps).
    // Host view heaps: each a heap of the host's size, whatever the title's,
    // on the card in no pool (`crate::descriptor::host`).
    let [views, views_bytes] = crate::descriptor::host::alive_now(false);
    out.push(Figure::count("host view heaps alive", views));
    out.push(Figure::bytes("host view heaps' memory", views_bytes));
    out.push(Figure::count(
        "host pipelines kept",
        crate::pipeline::pipelines_kept(),
    ));
    let [_, held_bytes, ..] = crate::host::held_for_lists();
    out.push(Figure::bytes(
        "let go and waiting for lists to run",
        held_bytes,
    ));
    out
}

/// Once a second, from the frame line: the second's frame rate, wait for
/// the card of a frame and draws a frame.
pub(crate) fn second(secs: f64, fps: f64, gpu_ms: f64, draws: f64) {
    if !enabled() {
        return;
    }
    static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
    let lines = {
        let mut w = WATCH
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        w.get_or_insert_with(Watch::default).feed(
            Sample {
                secs,
                fps,
                gpu_ms,
                draws,
            },
            &mut figures,
            &mut crate::cardmem::stream_minute,
        )
    };
    for line in lines {
        match line {
            Line::Info(l) => tracing::info!("{l}"),
            Line::Warn(l) => tracing::warn!("{l}"),
        }
    }
    if let Some(l) = step_look(secs) {
        tracing::info!("{l}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: i64 = 1 << 20;

    /// A ledger with `views` host view heaps of 128 MB made (and alive) and
    /// `kept` pipelines kept.
    fn led(views: u64, kept: u64) -> Ledger {
        let mut l = Ledger::default();
        l.made[Made::ViewHeap as usize] = [views, views * (128 << 20)];
        l.views_alive = [views, views * (128 << 20)];
        l.pipelines = [kept, kept, 0];
        l
    }

    const CARD: [u64; 2] = [6890 << 20, 7160 << 20];

    #[test]
    fn a_rise_under_48_mb_is_not_said_and_one_of_48_is() {
        let mut s = Steps::default();
        assert_eq!(s.look(1.0, 1400 * MB, CARD, led(1, 10)), None);
        assert_eq!(s.look(1.0, 1447 * MB, CARD, led(1, 10)), None);
        let line = s
            .look(1.0, 1448 * MB, CARD, led(1, 10))
            .expect("48 MB over the lowest look");
        assert_eq!(
            line,
            "card memory: on the card in no pool of the layer's rose 48 MB in 2 s, to 1448 MB (the card's own in use \
             6890 MB of a budget of 7160 MB); made in that time: nothing of the layer's (no host heap, frame \
             generation or upscaler context, swap chain or pipeline): the driver's or the runtime's own"
        );
    }

    #[test]
    fn a_step_names_what_was_made_in_its_window() {
        let mut s = Steps::default();
        assert_eq!(s.look(1.0, 1400 * MB, CARD, led(1, 10)), None);
        let mut l = led(2, 14);
        l.pipelines[2] = 3;
        l.made[Made::FrameGeneration as usize] = [1, 119 << 20];
        l.held = 20 << 20;
        let line = s.look(1.0, 1528 * MB, CARD, l).expect("a step");
        assert!(
            line.starts_with(
                "card memory: on the card in no pool of the layer's rose 128 MB in 1 s, to 1528 MB"
            ),
            "{line}"
        );
        assert!(
            line.ends_with(
                "made in that time: 1 host view heap (128 MB), host view heaps alive now 2, 256 MB; 1 frame generation \
                 context (119 MB); 4 host pipelines kept (4 compiled by the driver, 3 loaded from the pipeline \
                 library); let go and waiting for lists to run +20 MB"
            ),
            "{line}"
        );
        // Staying at the new level says nothing more; another step is measured from it.
        for _ in 0..20 {
            assert_eq!(s.look(1.0, 1530 * MB, CARD, led(2, 14)), None);
        }
        let line = s
            .look(1.0, 1650 * MB, CARD, led(4, 14))
            .expect("a second step");
        assert!(
            line.contains("rose 120 MB in 10 s")
                && line.contains("2 host view heaps (256 MB), host view heaps alive now 4, 512 MB"),
            "{line}"
        );
    }

    #[test]
    fn a_rise_is_measured_from_the_lowest_look_of_the_last_10_s() {
        // Spread over a few looks: said once it reaches 48 MB.
        let mut s = Steps::default();
        let mut said = Vec::new();
        for (i, mb) in [1400, 1420, 1435, 1452, 1460].into_iter().enumerate() {
            if let Some(l) = s.look(1.0, mb * MB, CARD, led(0, 0)) {
                said.push((i, l));
            }
        }
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].0, 3);
        assert!(said[0].1.contains("rose 52 MB in 3 s"), "{}", said[0].1);
        // A slow drift of 4 MB a second never makes 48 MB within 10 s.
        let mut s = Steps::default();
        for i in 0..120 {
            assert_eq!(
                s.look(1.0, (1400 + 4 * i) * MB, CARD, led(0, 0)),
                None,
                "second {i}"
            );
        }
        // A rise is measured from the lowest look, a dip included.
        let mut s = Steps::default();
        assert_eq!(s.look(1.0, 1500 * MB, CARD, led(0, 0)), None);
        assert_eq!(s.look(1.0, 1470 * MB, CARD, led(0, 0)), None);
        assert_eq!(s.look(1.0, 1500 * MB, CARD, led(0, 0)), None);
        assert!(s.look(1.0, 1518 * MB, CARD, led(0, 0)).is_some());
    }

    fn s(fps: f64, gpu_ms: f64, draws: f64) -> Sample {
        Sample {
            secs: 1.0,
            fps,
            gpu_ms,
            draws,
        }
    }

    /// Feeds `n` samples with figures from `mb` (the card's use and one pool, in MB).
    fn run(w: &mut Watch, n: u32, sample: Sample, mb: (u64, u64), reads: &mut u32) -> Vec<Line> {
        let mut lines = Vec::new();
        for _ in 0..n {
            lines.extend(w.feed(
                sample,
                &mut || {
                    *reads += 1;
                    vec![
                        Figure::bytes("the card's own in use", mb.0 << 20),
                        Figure::bytes("streamed textures", mb.1 << 20),
                        Figure::count("heaps of placed buffers held", 3),
                    ]
                },
                &mut || "streaming: pool 2999 of 3000 MB".to_owned(),
            ));
        }
        lines
    }

    #[test]
    fn the_switch_is_on_unless_turned_off() {
        use std::ffi::OsStr;
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new("1"))));
        for off in ["0", "off", "FALSE", " no "] {
            assert!(!flag_on(Some(OsStr::new(off))));
        }
    }

    #[test]
    fn a_minute_writes_one_line_and_reads_the_figures_once() {
        let (mut w, mut reads) = (Watch::default(), 0);
        let lines = run(&mut w, 59, s(60.0, 2.0, 5000.0), (6000, 3000), &mut reads);
        assert!(lines.is_empty());
        assert_eq!(reads, 0, "a second with no line reads nothing");
        let lines = run(&mut w, 1, s(60.0, 2.0, 5000.0), (6000, 3000), &mut reads);
        assert_eq!(reads, 1);
        let [Line::Info(l)] = &lines[..] else {
            panic!("{lines:?}")
        };
        assert!(
            l.contains("minute 1: in the world 60.0 fps with 2.0 ms"),
            "{l}"
        );
        assert!(
            l.contains("the card's own in use 6000, streamed textures 3000"),
            "{l}"
        );
        // The streaming figures end the same line.
        assert!(l.ends_with("; streaming: pool 2999 of 3000 MB"), "{l}");
        assert!(!l.contains('\n'), "{l}");
        // The next minute says the change.
        let lines = run(&mut w, 60, s(58.0, 2.5, 5000.0), (6400, 3350), &mut reads);
        let [Line::Info(l)] = &lines[..] else {
            panic!("{lines:?}")
        };
        assert!(
            l.contains("the card's own in use 6400 (+400), streamed textures 3350 (+350)"),
            "{l}"
        );
        assert!(
            l.contains("the run's best minute: 60.0 fps with 2.0 ms"),
            "{l}"
        );
        assert!(l.contains("heaps of placed buffers held 3"), "{l}");
    }

    #[test]
    fn a_wait_that_steps_up_is_warned_once_with_what_changed_since_the_last_good_minute() {
        let (mut w, mut reads) = (Watch::default(), 0);
        assert_eq!(
            run(&mut w, 60, s(30.0, 2.0, 6000.0), (6000, 3000), &mut reads).len(),
            1
        );
        assert_eq!(
            run(&mut w, 60, s(29.0, 3.0, 6000.0), (6500, 3400), &mut reads).len(),
            1
        );
        // The fall (issue #3789's figures: 0.8-5 ms to 90-128 ms).
        let lines = run(&mut w, 60, s(5.0, 110.0, 8000.0), (6850, 3720), &mut reads);
        let [Line::Info(_), Line::Warn(l)] = &lines[..] else {
            panic!("{lines:?}")
        };
        assert!(
            l.contains(
                "110.0 ms in the world this minute, 55 times the run's best minute (2.0 ms)"
            ),
            "{l}"
        );
        assert!(
            l.contains("changed since minute 2, the last near the best"),
            "{l}"
        );
        assert!(
            l.contains("the card's own in use +350 (now 6850), streamed textures +320 (now 3720)"),
            "{l}"
        );
        // It stays: no second warning.
        let lines = run(&mut w, 120, s(5.0, 115.0, 8000.0), (6850, 3720), &mut reads);
        assert!(
            lines.iter().all(|l| matches!(l, Line::Info(_))),
            "{lines:?}"
        );
        // It recovers and falls again: warned again.
        run(&mut w, 60, s(30.0, 2.5, 6000.0), (6000, 3000), &mut reads);
        let lines = run(&mut w, 60, s(5.0, 100.0, 8000.0), (6900, 3800), &mut reads);
        assert!(
            lines.iter().any(|l| matches!(l, Line::Warn(_))),
            "{lines:?}"
        );
    }

    #[test]
    fn a_heavy_scene_that_only_doubles_the_wait_is_not_warned() {
        let (mut w, mut reads) = (Watch::default(), 0);
        run(&mut w, 60, s(40.0, 4.0, 4000.0), (6000, 3000), &mut reads);
        let lines = run(&mut w, 60, s(30.0, 14.0, 11000.0), (6000, 3000), &mut reads);
        assert!(
            lines.iter().all(|l| matches!(l, Line::Info(_))),
            "{lines:?}"
        );
        // Under the least wait nothing is a collapse, whatever the ratio.
        let (mut w, mut reads) = (Watch::default(), 0);
        run(&mut w, 60, s(60.0, 0.1, 4000.0), (6000, 3000), &mut reads);
        let lines = run(&mut w, 60, s(40.0, 9.0, 9000.0), (6000, 3000), &mut reads);
        assert!(
            lines.iter().all(|l| matches!(l, Line::Info(_))),
            "{lines:?}"
        );
    }

    #[test]
    fn a_scene_break_is_summed_up_once_the_world_has_settled() {
        let (mut w, mut reads) = (Watch::default(), 0);
        assert!(run(&mut w, 30, s(30.0, 2.0, 6000.0), (6000, 3000), &mut reads).is_empty());
        // A break of 8 s: its figures are read once, as it begins.
        assert!(run(&mut w, 8, s(30.0, 0.0, 90.0), (6000, 3000), &mut reads).is_empty());
        assert_eq!(reads, 1);
        assert!(run(&mut w, 19, s(12.0, 60.0, 7000.0), (6700, 3600), &mut reads).is_empty());
        let lines = run(&mut w, 1, s(12.0, 60.0, 7000.0), (6700, 3600), &mut reads);
        let [Line::Info(l)] = &lines[..] else {
            panic!("{lines:?}")
        };
        assert!(
            l.contains("scene break 1 (8 s with under 500 draws a frame"),
            "{l}"
        );
        assert!(l.contains("before it 30.0 fps with 2.0 ms a frame waiting for the GPU, after it 12.0 fps with 60.0 ms"), "{l}");
        assert!(
            l.contains("the card's own in use +700 (now 6700), streamed textures +600 (now 3600)"),
            "{l}"
        );
    }

    #[test]
    fn the_start_and_a_short_dip_are_no_break() {
        let (mut w, mut reads) = (Watch::default(), 0);
        // The start's menu, before any world.
        run(&mut w, 40, s(60.0, 0.0, 13.0), (2000, 0), &mut reads);
        // Two low seconds in the world.
        run(&mut w, 10, s(30.0, 2.0, 6000.0), (6000, 3000), &mut reads);
        run(&mut w, 2, s(30.0, 0.0, 90.0), (6000, 3000), &mut reads);
        let lines = run(&mut w, 40, s(30.0, 2.0, 6000.0), (6000, 3000), &mut reads);
        assert!(
            lines
                .iter()
                .all(|l| matches!(l, Line::Info(t) if !t.contains("scene break"))),
            "{lines:?}"
        );
    }

    #[test]
    fn a_break_resumed_before_the_world_settled_is_one_break() {
        let (mut w, mut reads) = (Watch::default(), 0);
        // 54 s in all: no minute's line among them.
        run(&mut w, 20, s(30.0, 2.0, 6000.0), (6000, 3000), &mut reads);
        run(&mut w, 5, s(30.0, 0.0, 90.0), (6000, 3000), &mut reads);
        assert!(run(&mut w, 5, s(30.0, 2.0, 6000.0), (6100, 3100), &mut reads).is_empty());
        run(&mut w, 4, s(30.0, 0.0, 90.0), (6100, 3100), &mut reads);
        let lines = run(&mut w, 20, s(30.0, 2.0, 6000.0), (6300, 3200), &mut reads);
        let [Line::Info(l)] = &lines[..] else {
            panic!("{lines:?}")
        };
        assert!(l.contains("scene break 1 (9 s"), "{l}");
        assert!(l.contains("the card's own in use +300 (now 6300)"), "{l}");
    }

    #[test]
    fn changes_leave_out_what_moved_under_8_mb_and_say_counts_from_one() {
        let from = [
            Figure::bytes("a", 100 << 20),
            Figure::bytes("b", 100 << 20),
            Figure::count("heaps", 3),
        ];
        let to = [
            Figure::bytes("a", 107 << 20),
            Figure::bytes("b", 40 << 20),
            Figure::count("heaps", 5),
        ];
        assert_eq!(changes(&from, &to), "b -60 (now 40), heaps +2 (now 5)");
        assert_eq!(changes(&from, &from), "nothing by 8 MB or more");
    }
}
