//! The menu of F1 and F10: Clancy's own (`crates/clancy-hle/src/settings`), page by page and row by row, on this program's settings.
//!
//! `look` and the files beside it are Clancy's sources; what they ask of the program around them is in [`base`]. This file has what Clancy has in
//! `settings.rs`: the options and where a change of one goes ([`choose`]). They are this program's (`crate::settings`), which keeps them in
//! `settings.ini`; the menu's own choices are in `menu_style.ini` beside it, where Clancy has them.
//!
//! Everything here happens on the panels' thread, which gives it keys and pads ([`input_with_state`]) and paints what comes of it
//! ([`overlay::painted`]). A row that nothing here answers yet is dim and says so ([`not_ready`]).
#![allow(clippy::all, reason = "Clancy's sources as they are, so that what is changed there can be brought over")]
mod advanced;
pub(crate) mod base;
mod bench_run;
mod extra;
mod file;
mod keybinds;
mod lighting;
mod look;
mod menu;
mod neural;
mod online;
pub(crate) mod overlay;
mod picture;
mod share;
mod textbox;
mod tools;
mod trainer;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) use base::core::i18n;
use base::game::settings::{SETTINGS, Setting, Target, When, size_of};
use crate::settings;

pub use extra::{by_menu, set_by_menu};
pub(crate) use extra::set_by_rows;
pub(crate) use bench_run::goes_on as benchmark_goes_on;
pub(crate) use menu::{BACK, CONFIRM, DOWN, LEFT, NEXT_PAGE, PREV_PAGE, RESET, RESET_ALL, RIGHT, TOGGLE, UP, from_pad, input_with_state, takes_text, typed};

/// An option's value: one of its choices, or none, which is what it is by itself.
type Pick = Option<usize>;

struct Opt {
    def: &'static Setting,
    /// What the player chose.
    wanted: Pick,
    /// What counts in this run.
    running: Pick,
    /// What the game itself has, if that is known.
    title: Option<f64>,
    /// An environment variable says it: its text and the number.
    env: Option<(String, f64)>,
    /// This program does something with it.
    ready: bool,
}

impl Opt {
    fn when(&self, _live: bool) -> When {
        self.def.when
    }

    fn text(&self, pick: Pick) -> String {
        match (pick, self.def.target.layer_default(), self.title) {
            (Some(i), ..) => self.def.choices[i].text.to_owned(),
            (None, Some(usual), _) => format!("default ({usual})"),
            (None, None, Some(v)) => format!("title ({})", self.number(v)),
            (None, None, None) => "title".to_owned(),
        }
    }

    /// The same in the menu's language.
    fn display_text(&self, pick: Pick) -> String {
        let with = |word: &str, value: String| format!("{} ({value})", i18n::text(word));
        match (pick, self.def.target.layer_default(), self.title) {
            (Some(i), ..) => display_choice(self.def.target, self.def.choices[i].text),
            (None, Some(_), _) if self.def.target == Target::Upscaler => with("menu.value.default", i18n::text("menu.default.dlss_or_fsr").to_owned()),
            (None, Some(usual), _) => with("menu.value.default", display_choice(self.def.target, usual)),
            (None, None, Some(v)) => with("menu.value.title", self.number(v)),
            (None, None, None) => i18n::text("menu.value.title").to_owned(),
        }
    }

    /// A number as its choice's text if one has it.
    fn number(&self, v: f64) -> String {
        if let Some(c) = self.def.choices.iter().find(|c| (c.value - v).abs() < 1e-4) {
            return c.text.to_owned();
        }
        if let Target::OutputSize { .. } = self.def.target {
            let (w, h) = size_of(v);
            return format!("{w}x{h}");
        }
        format!("{v:.3}").trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Why a change that makes the renderer's pictures anew waits for the next start.
const RESET_CAN_FREEZE: &str = "a change during play can freeze the PC with this driver";

struct State {
    path: PathBuf,
    file: file::File,
    opts: Vec<Opt>,
    menu: menu::Menu,
    /// Options in the game's own settings can be changed while it runs.
    live: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// The menu is open.
static MENU_OPEN: AtomicBool = AtomicBool::new(false);
/// The program's start says which console it is, and not the menu.
static CONSOLE_FROM_COMMAND_LINE: AtomicBool = AtomicBool::new(false);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whoever opens the menu next wants to close the game (the pause menu's "Quit game").
static QUITS: AtomicBool = AtomicBool::new(false);

pub(crate) fn asks_to_quit() {
    QUITS.store(true, Ordering::Relaxed);
}

pub(crate) fn menu_open() -> bool {
    MENU_OPEN.load(Ordering::Relaxed)
}

fn set_menu_open(open: bool) {
    MENU_OPEN.store(open, Ordering::Relaxed);
}

/// Whether a card with so many bytes of its own is too small for what the larger console shows: one of 8 GB or less. (As in Clancy's
/// `clancy_gpu::smallcard`. 0: nobody knows.)
fn small_card(memory: u64) -> bool {
    const MOST: u64 = (8 * 1024 + 512) << 20;
    (1..=MOST).contains(&memory)
}

/// The console a start without a word from outside is: the player's choice, else the smaller one on a small card; nothing: the larger one.
fn console_of(kept: Option<String>, memory: u64) -> Option<String> {
    kept.or_else(|| small_card(memory).then(|| "series-s".to_owned()))
}

/// The menu for the settings in `path` (`settings.ini`), once those are read.
pub(crate) fn load(path: PathBuf) {
    i18n::initialize(settings::language(&path).as_deref());
    neural::load(&path);
    crate::trainer::rows::pad_hotkeys(look::has_pad_hotkey);
    base::begin::rows(&path);
    // The console it is counts from the start on.
    let outside = std::env::var_os("CLANCY_CONSOLE").is_some_and(|which| !which.is_empty()) && !by_menu("CLANCY_CONSOLE");
    CONSOLE_FROM_COMMAND_LINE.store(outside, Ordering::Relaxed);
    if !outside {
        let kept = menu_value(&path, "console");
        let memory = if kept.is_none() { crate::render::card_memory_to_be() } else { 0 };
        if kept.is_none() && small_card(memory) {
            tracing::info!("console: Series S: the card has {} MiB, 8 GB or less (F1 > Picture > Console chooses another)", memory >> 20);
        }
        if let Some(console) = console_of(kept, memory) {
            // SAFETY: Windows has a lock of its own for these.
            unsafe { std::env::set_var("CLANCY_CONSOLE", console) };
            set_by_menu("CLANCY_CONSOLE");
        }
    }
    let text = read_text(&path).unwrap_or_default();
    let opts = SETTINGS.iter().map(|def| Opt { def, wanted: None, running: None, title: None, env: None, ready: false }).collect();
    let mut s = State { file: file::File::parse(&text), path, opts, menu: menu::Menu::default(), live: true };
    renew(&mut s);
    for o in &mut s.opts {
        o.running = o.wanted;
    }
    *state() = Some(s);
}

/// The options as they are in `crate::settings` now. (Other keys change some of them too.)
fn renew(s: &mut State) {
    let all = settings::shown();
    let language = settings::language(&s.path);
    for o in &mut s.opts {
        if o.def.target == Target::Language {
            // (Not the engine's.)
            o.ready = true;
            o.wanted = language.as_deref().and_then(|tag| parse(o.def, tag)).flatten();
            o.running = o.wanted;
            continue;
        }
        let Some(is) = all.iter().find(|is| is.def.key == o.def.key) else {
            o.ready = false;
            continue;
        };
        o.ready = true;
        o.wanted = is.pick;
        if !matches!(o.def.when, When::Start(_)) {
            o.running = is.pick;
        }
        o.title = o.def.choices.iter().find(|c| c.text == is.usual).map(|c| c.value).or_else(|| is.usual.parse().ok());
        o.env = is.fixed.as_ref().map(|(value, _)| (value.clone(), parse(o.def, value).flatten().map_or(0.0, |i| o.def.choices[i].value)));
    }
}

/// The player chose for an option, for good or (`keep` is not set) until the menu takes it back.
fn choose(s: &mut State, o: usize, to: Pick, keep: bool) {
    let opt = &mut s.opts[o];
    if opt.wanted == to || !opt.ready {
        return;
    }
    let key = opt.def.key;
    if opt.def.target == Target::Language {
        let tag = to.map(|i| opt.def.choices[i].text);
        i18n::set_language(tag);
        if keep {
            if let Err(why) = settings::keep_language(&s.path, tag) {
                tracing::warn!("menu: language: {why}; it counts until the game ends");
            }
        }
        return renew(s);
    }
    let went = if keep { settings::choose(key, to) } else { settings::try_out(key, to.map_or("default", |i| opt.def.choices[i].text)) };
    if let Err(why) = went {
        tracing::warn!("menu: {key}: {why}");
        s.menu.note = Some(why);
    }
    renew(s);
}

/// The choice of `s` that a text means: by its text or its number; `Some(None)` for `default`.
fn parse(s: &Setting, value: &str) -> Option<Pick> {
    if value.eq_ignore_ascii_case("default") {
        return Some(None);
    }
    let by_number = || value.parse::<f64>().ok().and_then(|n| s.choices.iter().position(|c| (c.value - n).abs() < 1e-4));
    s.choices.iter().position(|c| c.text.eq_ignore_ascii_case(value)).or_else(by_number).map(Some)
}

fn display_choice(target: Target, text: &str) -> String {
    if target == Target::Language {
        return i18n::language_name(text).unwrap_or(text).to_owned();
    }
    match (target, text) {
        (Target::Fsr4Model, "int8") => return "INT8".into(),
        (Target::Fsr4Model, "int8-rdna2") => return "INT8 RX 6000".into(),
        (Target::AntiLag, "frame_gen") => return format!("{} + FSR FG", display_choice(target, "on")).into(),
        (Target::Fsr4Model, "lite") => return "Lite".into(),
        (Target::Upscaler | Target::FrameGenerator, "dlss" | "fsr") => return text.to_uppercase(),
        (Target::Upscaler | Target::FrameGenerator, "xess") => return "XeSS".into(),
        _ => {}
    }
    let key = match text {
        "off" | "on" | "unlimited" | "low" | "medium" | "high" | "ultra" | "native" | "quality" | "balanced" | "performance" | "boost" | "full" | "auto" | "centered"
        | "ultra quality" | "ultra performance" | "1 level down" | "2 levels down" | "as on foot"
        | "red" | "orange" | "gold" | "green" | "teal" | "blue" | "violet" | "rose" => format!("menu.choice.{}", text.replace(' ', "_")),
        _ => return text.to_owned(),
    };
    i18n::lookup(&key).unwrap_or(text).to_owned()
}

/// What stands beside an option of Clancy's own: what it does now, where this program can say so.
fn ours_status(target: Target) -> String {
    match target {
        Target::UnderScreen => crate::render::frames::screen_status(),
        Target::Upscaler => crate::render::upscaler::status(),
        Target::FrameGeneration | Target::FrameGenerator => crate::render::generate::status(),
        Target::AntiLag => crate::render::antilag::status(),
        Target::Fsr4Model => crate::render::fsr::model::status(),
        Target::FsrRayRegen => crate::render::rayregen::status(),
        _ => String::new(),
    }
}

fn menu_path(settings: &Path) -> PathBuf {
    settings.with_file_name("menu_style.ini")
}

/// A file's text, in whatever way an editor wrote it.
fn read_text(path: &Path) -> std::io::Result<String> {
    let text = base::modules::gameinput::mouse::decode_controls(&std::fs::read(path)?);
    Ok(text.strip_prefix('\u{feff}').map_or(text.clone(), str::to_owned))
}

/// The menu's own file as key and value.
fn menu_values(settings: &Path) -> std::collections::BTreeMap<String, String> {
    let text = read_text(&menu_path(settings)).unwrap_or_default();
    let pairs = text.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()));
    pairs.filter(|(k, v)| !k.is_empty() && !v.is_empty()).collect()
}

fn menu_value(settings: &Path, key: &str) -> Option<String> {
    menu_values(settings).remove(key)
}

/// Keys of the settings file that are no option of the menu.
const LAYER_KEYS: &[&str] = &["pipeline_cache_dir", "keep_graphics_pipelines"];

/// Writes a file's text, through a new one put in its place.
/// The settings' file as it is now, before the menu puts lines of its own into it: `crate::settings` writes it too. `false`: it could not be read, and
/// must not be written over.
fn file_again(s: &mut State) -> bool {
    match read_text(&s.path) {
        Ok(text) => s.file = file::File::parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!("menu: {} cannot be read, so nothing is written into it: {e}", s.path.display());
            s.menu.note = Some(i18n::format("look.padbind.not_saved", &[&e]));
            return false;
        }
    }
    true
}

fn save(path: &Path, text: &str) -> std::io::Result<()> {
    let new = path.with_extension("ini.new");
    std::fs::write(&new, text)?;
    std::fs::rename(&new, path)
}

/// Whether one of our windows is in front.
pub(crate) fn in_front() -> bool {
    look::our_window().is_some()
}

/// What the menu calls the benchmark's goal `i`: a key of the texts.
pub(super) fn bench_goal(i: usize) -> &'static str {
    look::studio::GOALS[i % look::studio::GOALS.len()]
}

#[cfg(test)]
mod tests;
