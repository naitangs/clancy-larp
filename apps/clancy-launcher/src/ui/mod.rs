//! The window: the header (name, version, status, language), the pages on the left (Game,
//! Display, Quality, Controls, Advanced, Mods, Tools), the footer (close on play, PLAY), as
//! `launcher.ps1` drew them, and the work behind them (the update check, the downloads, the
//! update) on threads of their own so that the window is never held.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};

use crate::paths::{self, Ask, GameExe, Kind, Root};
use crate::settings::Settings;
use crate::system::{self, Hardware, RES_SIZES};
use crate::texts::{Lang, fmt, text};
use crate::update::{self, Progress, Release};
use crate::{cachesize, keymap, nativekeys, deps, donors, mods, optiscaler, options, play, services};

mod brand;
mod theme;
mod widgets;
mod frame;
mod page_game;
mod page_display;
mod page_quality;
mod page_controls;
mod page_options;
mod page_advanced;
mod page_mods;
mod page_modified;
mod page_tools;
mod pages;

use theme::*;
pub use theme::{fonts, style, window_icon};
use widgets::*;

/// The pages: id, text key, glyph.
const PAGES: [(&str, &str, char); 5] = [
    ("home", "tab_home", '\u{E80F}'),
    ("graphics", "tab_graphics", '\u{E7F4}'),
    ("controls", "tab_controls", '\u{E962}'),
    ("game_mods", "tab_game_mods", '\u{E7FC}'),
    ("support", "tab_support", '\u{E90F}'),
];

enum Check {
    Idle,
    Checking(Receiver<Result<Option<Release>, String>>),
    Latest,
    New(Release),
    Failed(String),
    Dev,
}

enum Work {
    Deps(Vec<deps::Set>),
    Update(Release),
    Rollback(String),
    /// The shader cache's contents moved from the first folder into the second.
    MoveCache(PathBuf, PathBuf),
    /// OptiScaler (or MFG Unlocker) installed in `bin`; NVIDIA Streamline fetched first (`true`).
    OptiScaler(optiscaler::Part, bool),
    /// The native keyboard and mouse controls set up in the game's folder (`true`) or taken out;
    /// the second: set up by themselves (said only if it failed).
    NativeKeys(bool, bool),
}

struct Task {
    work: Work,
    progress: Progress,
    done: Receiver<Result<Vec<String>, String>>,
}

/// What an answer leads to.
enum Then {
    Nothing,
    /// The DLLs of a new folder.
    Deps(Vec<deps::Set>),
    /// The saves of a folder beside, copied in (`Some`) or declined.
    Saves(Option<PathBuf>),
    /// The saves of a folder chosen on the Tools page (a [`play::saves_source`]) put in place
    /// of these, which are backed up first.
    ImportSaves(PathBuf),
    /// The title's data copied from the folder used before into the one chosen for it, which
    /// has none (the Tools page's data folder).
    CopyData(PathBuf, PathBuf),
    /// The last crash, reported (its crash and its time as shown).
    Report(services::Crash, String),
    /// The suggestion's changes, applied: the launcher's, then the game's own options.
    Reco(Vec<(&'static str, String)>, Vec<(&'static str, String)>),
    /// A Graphics profile: the launcher's changes, the game's own options, and the profile's text key.
    Profile(Vec<(&'static str, String)>, Vec<(&'static str, String)>, &'static str),
    /// PLAY again from its check number `n` (see [`App::play`]).
    Play(u8),
    /// This folder's game left running (`pids`), ended; then PLAY goes on.
    EndGame(Vec<u32>),
    /// This folder's running game (`pids`) ended, from the End game button.
    EndOnly(Vec<u32>),
    /// NVIDIA's shader heap: its file shown (true) or declined; then PLAY goes on.
    NvHeap(bool),
    Update(Release),
    Rollback(String),
    /// The shader cache's folder emptied.
    ClearCache(PathBuf),
    /// The pipeline folders of other drivers or cards removed.
    RemoveOld(Vec<PathBuf>),
    /// Removing them declined at this size (MiB): not offered again before they grow 2 GB more.
    DeclineOld(u64),
    /// The driver's shader caches emptied.
    ClearDriver(Vec<PathBuf>),
    /// The shader cache's contents moved to the folder just chosen.
    MoveCache(PathBuf, PathBuf),
    Reset,
    /// The new launcher opened, this one closed (after an update or rollback; `false` skips re-saving `launcher.ini`).
    Relaunch(bool),
    /// Windows' Performance Options opened (its Advanced tab has the page file).
    VirtualMemory,
    /// OptiScaler (or MFG Unlocker) downloaded and installed (the Mods page).
    OptiScaler(optiscaler::Part),
}

/// A question or a note, shown in the launcher's own window. Not Windows' message box:
/// called inside a frame, its box never showed (it waits for an idle queue the window's paint
/// never leaves) while it held the window, so that nothing took a click.
struct Dialog {
    text: String,
    kind: Kind,
    ask: Ask,
    yes: Then,
    no: Then,
    /// Lines with a box each, shown where [`PICKS`] stands in `text` (1.9): the changes of a
    /// suggestion or a profile, an unticked one left as it is. Empty: a plain question.
    picks: Vec<(String, bool)>,
}

/// Where a dialog's boxes go in its text.
const PICKS: &str = "\u{1}";

/// The changes `ours` (the launcher's) then `game` (the game's own) that `keep` leaves ticked:
/// the boxes stand in that order.
fn picked<A, B>(ours: Vec<A>, game: Vec<B>, keep: &[bool]) -> (Vec<A>, Vec<B>) {
    let n = ours.len();
    let ours = ours.into_iter().enumerate().filter(|(i, _)| keep.get(*i).copied().unwrap_or(true)).map(|(_, x)| x).collect();
    let game = game.into_iter().enumerate().filter(|(i, _)| keep.get(n + *i).copied().unwrap_or(true)).map(|(_, x)| x).collect();
    (ours, game)
}

pub struct App {
    root: Root,
    lang: Lang,
    s: Settings,
    saved: Settings,
    has_nvidia: bool,
    has_intel_mfg: bool,
    hw: Option<Hardware>,
    hw_rx: Option<Receiver<Hardware>>,
    page: usize,
    frames: u32,
    check: Check,
    task: Option<Task>,
    reco_pending_first: bool,
    lang_arg: Option<String>,
    /// The questions and notes waiting, the first one shown.
    dialogs: VecDeque<Dialog>,
    /// The folder picker's answer, while it is open (on a thread of its own).
    /// A folder dialog's answer, and the setting it is for (`game_dir`, `cache_dir`).
    folder_rx: Option<(Receiver<Option<PathBuf>>, &'static str)>,
    /// When the power state was last read, and why Windows holds the PC back (`power_r_*`).
    power: (Option<std::time::Instant>, Option<&'static str>),
    /// When RivaTuner was last looked for, and whether it runs beside OptiScaler's frame generation.
    rtss: (Option<std::time::Instant>, bool),
    /// The Mods page's list, read when the page is shown (again after a change or Refresh).
    mods_view: Option<ModsView>,
    /// The Game options page: what it shows, and the catalogue being asked for.
    opts: OptionsView,
    /// When this folder's running game was last looked for, and its processes (PLAY becomes
    /// End game while it runs).
    running: (Option<std::time::Instant>, Vec<u32>),
    /// Windows' GPU timeout as last read (`None` inside: not set, 2 s), and the answer of the
    /// Administrator run that changes it, while it runs (on a thread of its own).
    tdr: (Option<Option<u32>>, Option<Receiver<Option<u32>>>),
    /// The game's last crash (of three days) as Support read it, and when: read again once it is a
    /// few seconds old, as the game may have crashed since the page was first shown (#1163: the
    /// report of a crash of the day before was opened with five newer ones in the log).
    last_crash: Option<(std::time::Instant, Option<services::Crash>)>,
    /// The supporters' running line of the side bar (empty: none to show), and the list being
    /// fetched (on a thread of its own, once, beside the update check).
    donors: (Vec<donors::Donor>, Option<Receiver<Vec<donors::Donor>>>),
    /// The side bar's top supporters were clicked: Support scrolls to its supporters' list.
    scroll_to_donors: bool,
    /// The game started to prepare its shaders (Tools), while it runs, and when it started.
    preparing: Option<(std::process::Child, std::time::Instant)>,
    /// The native keyboard and mouse controls were set up once by themselves this session (or
    /// tried): not again until the player asks.
    keys_tried: bool,
    /// The shader caches' sizes (Support), and the thread measuring them.
    cache_sizes: Option<cachesize::Sizes>,
    cache_sizes_rx: Option<Receiver<cachesize::Sizes>>,
    /// Removing the old pipeline folders was offered this session.
    old_offered: bool,
    /// The key editor waiting for a key for this function of `keymap::FUNCTIONS`, and whether
    /// every key was up since (so the click that started it is not taken).
    key_wait: Option<(usize, bool)>,
    /// What the key editor's last change did.
    key_note: String,
    /// Cached preview textures for the controller style selector.
    controller_art: crate::controller_art::Cache,
    /// Live playtime tracker sharing `data\<title_id>\playtime.txt` with the game.
    playtime: crate::playtime::Tracker,
    /// Last applied profile/preset baseline for filtering modified settings.
    preset_baseline: Option<crate::baseline::PresetBaseline>,
    show_modified: bool,
    modified_use_preset: bool,
    modified_filter: String,
}

/// The Game options page's state: F10's catalogue (asked of `clancy.exe` once a language) and
/// the values of its files (read again every second, as F10 may change them while the game runs).
#[derive(Default)]
struct OptionsView {
    /// The catalogue of a language: `None` when `clancy.exe` gave none.
    cat: Option<(Lang, Option<options::Catalog>)>,
    rx: Option<(Lang, Receiver<Option<options::Catalog>>)>,
    files: Option<options::Files>,
    values: options::Values,
    read: Option<std::time::Instant>,
    tab: usize,
    error: Option<String>,
}

/// What the Mods page shows of the mods folders.
#[derive(Clone, Default)]
struct ModsView {
    dirs: Vec<PathBuf>,
    list: Vec<mods::Mod>,
    /// The mods the last game's `play.log` says did not load.
    failures: Vec<mods::Failure>,
    /// OptiScaler in `bin`, as the launcher installed it.
    opti: optiscaler::State,
}

impl App {
    pub fn new(mut root: Root, lang_arg: Option<String>, page_arg: Option<usize>) -> App {
        let first_open = !root.ini().is_file();
        let s = Settings::load(&root.ini());
        root.with_data(s.get("data_dir"));
        let lang = Self::lang_of(lang_arg.as_deref().unwrap_or(s.get("ui_language")));
        let last = s.get("last_tab");
        let last = pages::page_of_old(last).unwrap_or(last);
        let page = page_arg.filter(|&p| p < PAGES.len()).unwrap_or_else(|| PAGES.iter().position(|p| p.0 == last).unwrap_or(0));
        let layer = root.layer.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(system::hardware(layer.as_ref()));
        });
        let check = if !root.packaged { Check::Dev } else { Check::Idle };
        let preset_baseline = crate::baseline::PresetBaseline::load(&crate::baseline::path(&root));
        let modified_use_preset = preset_baseline.is_some();
        let mut app = App {
            saved: s.clone(),
            s,
            lang,
            has_nvidia: system::has_nvidia(),
            has_intel_mfg: system::has_intel_mfg(),
            hw: None,
            hw_rx: Some(rx),
            page,
            frames: 0,
            check,
            task: None,
            reco_pending_first: first_open,
            lang_arg,
            dialogs: VecDeque::new(),
            folder_rx: None,
            power: (None, None),
            rtss: (None, false),
            mods_view: None,
            opts: OptionsView::default(),
            running: (None, Vec::new()),
            tdr: (None, None),
            last_crash: None,
            donors: (Vec::new(), None),
            scroll_to_donors: false,
            preparing: None,
            keys_tried: false,
            cache_sizes: None,
            cache_sizes_rx: None,
            old_offered: false,
            key_wait: None,
            key_note: String::new(),
            controller_art: crate::controller_art::Cache::default(),
            playtime: crate::playtime::Tracker::default(),
            preset_baseline,
            show_modified: false,
            modified_use_preset,
            modified_filter: String::new(),
            root,
        };
        app.take_f10_changes();
        app
    }

    /// The launcher's choices that F10 changed since the last Play ([`play::f10_changes`]), taken
    /// where the launcher's pages offer the value, so that they show what the game will use.
    fn take_f10_changes(&mut self) {
        let Some(layer) = self.root.layer.clone() else { return };
        let dlss = self.has_nvidia && play::has_dlss(Some(&layer));
        for (key, value) in play::f10_changes_of(&layer, self.s.get("game_dir"), dlss) {
            let (values, _) = self.choices(key);
            let offered = if values.is_empty() { value == "on" || value == "off" } else { values.contains(&value) };
            if offered {
                self.s.set(key, value);
            }
        }
    }

    /// Whether the launcher speaks Chinese, so that the fonts carry Han characters.
    pub fn chinese(&self) -> bool {
        matches!(self.lang, Lang::ZhCn | Lang::ZhTw)
    }

    fn lang_of(code: &str) -> Lang {
        Lang::from_code(code).unwrap_or_else(|| {
            use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
            // SAFETY: a plain query.
            Lang::from_windows(unsafe { GetUserDefaultUILanguage() })
        })
    }

    fn t(&self, key: &str) -> &'static str {
        text(self.lang, key)
    }

    /// The choices kept in `launcher.ini`. One that cannot be written (a folder Windows'
    /// Controlled folder access or OneDrive guards, a read-only file) is said once a session:
    /// before, the choices were lost at the next start with nothing said.
    fn save_choices(&mut self) {
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let ini = self.root.ini();
        if let Err(e) = self.s.save(&ini)
            && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            self.say(fmt(self.t("m_choices_not_saved"), &[&ini.display().to_string(), &e.to_string()]), Kind::Warning);
        }
        self.saved = self.s.clone();
    }

    /// A note (OK) shown after the ones before it.
    fn say(&mut self, text: impl Into<String>, kind: Kind) {
        self.say_then(text, kind, Then::Nothing);
    }

    fn say_then(&mut self, text: impl Into<String>, kind: Kind, then: Then) {
        self.dialogs.push_back(Dialog { text: text.into(), kind, ask: Ask::Ok, yes: then, no: Then::Nothing, picks: Vec::new() });
    }

    /// A question: `yes` follows a Yes, nothing a No.
    fn ask(&mut self, text: impl Into<String>, kind: Kind, yes: Then) {
        self.ask_or(text, kind, yes, Then::Nothing);
    }

    fn ask_or(&mut self, text: impl Into<String>, kind: Kind, yes: Then, no: Then) {
        self.dialogs.push_back(Dialog { text: text.into(), kind, ask: Ask::YesNo, yes, no, picks: Vec::new() });
    }

    /// A question whose `lines` each have a box, all ticked; `yes` gets only the ticked ones
    /// (a [`Then::Reco`] or [`Then::Profile`], its changes in the lines' order).
    fn ask_picks(&mut self, text: impl Into<String>, lines: Vec<String>, yes: Then) {
        let picks = lines.into_iter().map(|l| (l, true)).collect();
        self.dialogs.push_back(Dialog { text: text.into(), kind: Kind::Question, ask: Ask::YesNo, yes, no: Then::Nothing, picks });
    }

    /// The first dialog waiting, over the window (which takes nothing else meanwhile); what
    /// its answer leads to once answered. Enter is Yes (OK), Escape No, as Windows' box had.
    fn show_dialog(&mut self, ctx: &egui::Context) -> Option<Then> {
        let untick = self.t("reco_untick").to_owned();
        let (yes_label, no_label) = match self.dialogs.front()?.ask {
            Ask::Ok => (self.t("b_ok").to_owned(), None),
            Ask::YesNo => (self.t("b_yes").to_owned(), Some(self.t("b_no").to_owned())),
        };
        let d = self.dialogs.front_mut()?;
        let ok_only = d.ask == Ask::Ok;
        let (mark, color) = match d.kind {
            Kind::Info => ("i", c::SUB),
            Kind::Question => ("?", c::SUB),
            Kind::Warning => ("!", Color32::from_rgb(232, 170, 60)),
            Kind::Error => ("!", c::ACCENT),
        };
        let mut answer = None;
        let frame = egui::Frame::new().fill(c::CARD).stroke(Stroke::new(1.0, c::CARD_LINE)).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::same(20));
        let shown = egui::Modal::new(egui::Id::unique("dialog")).frame(frame).backdrop_color(Color32::from_black_alpha(150)).show(ctx, |ui| {
            let w = (ctx.content_rect().width() - 120.0).clamp(280.0, 560.0);
            ui.set_width(w);
            let (before, after) = d.text.split_once(PICKS).unwrap_or((&d.text, ""));
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(mark).font(head_font(22.0)).color(color));
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(RichText::new(before.trim_end()).font(body()).color(c::TEXT)).wrap());
                    if !d.picks.is_empty() {
                        ui.add_space(8.0);
                        // Long lists scroll: the box stays inside the window.
                        egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 300.0).max(120.0)).show(ui, |ui| {
                            for (line, on) in &mut d.picks {
                                ui.checkbox(on, RichText::new(line.as_str()).font(body()).color(if *on { c::TEXT } else { c::SUB }));
                            }
                        });
                        ui.add_space(4.0);
                        ui.label(RichText::new(&untick).font(desc()).color(c::SUB));
                        ui.add_space(8.0);
                    }
                    if !after.trim().is_empty() {
                        ui.add(egui::Label::new(RichText::new(after.trim_start()).font(body()).color(c::TEXT)).wrap());
                    }
                });
            });
            ui.add_space(16.0);
            // As tall as the buttons (a layout of its own would take the height left).
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::right_to_left(Align::Center), |ui| {
                if let Some(no) = &no_label
                    && button(ui, no, false, 96.0, 32.0).clicked()
                {
                    answer = Some(false);
                }
                ui.add_space(8.0);
                if button(ui, &yes_label, true, 96.0, 32.0).clicked() {
                    answer = Some(true);
                }
            });
        });
        if answer.is_none() {
            let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if enter {
                answer = Some(true);
            } else if shown.should_close() && !shown.backdrop_response.clicked() {
                // Escape (a click beside the box does not answer it).
                answer = Some(ok_only);
            }
        }
        let yes = answer?;
        let d = self.dialogs.pop_front()?;
        if !yes {
            return Some(d.no);
        }
        if d.picks.is_empty() {
            return Some(d.yes);
        }
        let keep: Vec<bool> = d.picks.iter().map(|p| p.1).collect();
        Some(match d.yes {
            Then::Reco(ours, game) => {
                let (ours, game) = picked(ours, game, &keep);
                Then::Reco(ours, game)
            }
            Then::Profile(ours, game, name_key) => {
                let (ours, game) = picked(ours, game, &keep);
                Then::Profile(ours, game, name_key)
            }
            other => other,
        })
    }

    /// What an answer leads to.
    fn run(&mut self, then: Then, ctx: &egui::Context) {
        match then {
            Then::Nothing => {}
            Then::Deps(sets) => self.start_task(Work::Deps(sets)),
            Then::Saves(None) => self.s.set("saves_import", "declined"),
            Then::Saves(Some(folder)) => self.import_saves(&folder),
            Then::ImportSaves(from) => self.replace_saves(&from),
            Then::CopyData(from, to) => self.copy_data(&from, &to),
            Then::Report(crash, when) => self.report(&crash, &when),
            Then::Reco(changes, game) => {
                for (k, v) in changes {
                    self.s.set(k, v);
                }
                self.write_game_options(&game);
                self.record_preset_baseline("prof_reco");
            }
            Then::Profile(changes, game, name_key) => {
                // The PS5 Pro profile's one line stands for all its options.
                let game: Vec<(&'static str, String)> = game
                    .into_iter()
                    .flat_map(|(k, v)| {
                        if k == system::PS5_PRO_KEY {
                            system::PS5_PRO.iter().map(|(k, v)| (*k, (*v).to_owned())).collect()
                        } else {
                            vec![(k, v)]
                        }
                    })
                    .collect();
                // Ultra turned off puts the game's options back, as its switch does.
                let was_ultra = self.s.on("quality_ultra");
                for (k, v) in changes {
                    self.s.set(k, v);
                }
                if was_ultra
                    && !self.s.on("quality_ultra")
                    && let Some(layer) = &self.root.layer
                    && let Err(e) = play::ultra_off(layer, self.s.get("game_dir"))
                {
                    self.say(format!("{}: {e}", self.t("opt_not_written")), Kind::Warning);
                }
                self.write_game_options(&game);
                self.record_preset_baseline(name_key);
            }
            Then::Play(n) => self.play(ctx, n),
            Then::EndGame(pids) => {
                let left = paths::end_processes(&pids);
                if left.is_empty() {
                    self.play(ctx, 4);
                } else {
                    self.say(self.t("m_running_stuck").to_owned(), Kind::Error);
                }
            }
            Then::EndOnly(pids) => {
                if !paths::end_processes(&pids).is_empty() {
                    self.say(self.t("m_end_stuck").to_owned(), Kind::Error);
                }
                self.running = (None, Vec::new());
            }
            Then::NvHeap(show) => {
                if show {
                    let cmd = self.root.dir.join("nvidia-shader-heap.cmd");
                    if cmd.is_file() {
                        paths::show_in_folder(&cmd);
                    } else {
                        paths::open(&self.root.dir.display().to_string());
                    }
                } else {
                    self.s.set("nv_heap", "declined");
                }
                self.play(ctx, 5);
            }
            Then::Update(rel) => {
                if paths::game_running() {
                    self.say(fmt(self.t("m_update_bad"), &[self.t("m_close_game")]), Kind::Warning);
                } else {
                    self.start_task(Work::Update(rel));
                }
            }
            Then::Rollback(ver) => {
                if paths::game_running() {
                    self.say(fmt(self.t("m_rollback_bad"), &[self.t("m_close_game")]), Kind::Warning);
                } else {
                    self.start_task(Work::Rollback(ver));
                }
            }
            Then::ClearCache(dir) => {
                services::clear_cache(&dir);
                self.cache_sizes = None;
            }
            Then::RemoveOld(dirs) => {
                if paths::game_running() {
                    self.say(self.t("m_close_game"), Kind::Warning);
                } else {
                    let freed = self.cache_sizes.as_ref().map_or(0, |s| s.old_mb);
                    let stayed = cachesize::remove(&dirs);
                    self.cache_sizes = None;
                    if stayed == 0 {
                        self.say(fmt(self.t("m_cache_old_removed"), &[&cachesize::gb(freed, self.comma())]), Kind::Info);
                    } else {
                        self.say(self.t("m_cache_in_use"), Kind::Warning);
                    }
                }
            }
            Then::DeclineOld(mb) => self.s.set("cache_old_seen", mb.to_string()),
            Then::ClearDriver(dirs) => {
                if paths::game_running() {
                    self.say(self.t("m_close_game"), Kind::Warning);
                } else {
                    let stayed: usize = dirs.iter().map(|d| cachesize::empty(d)).sum();
                    self.cache_sizes = None;
                    self.say(self.t(if stayed == 0 { "m_driver_cleared" } else { "m_cache_in_use" }).to_owned(), if stayed == 0 { Kind::Info } else { Kind::Warning });
                }
            }
            Then::MoveCache(from, to) => {
                if paths::game_running() {
                    self.say(self.t("m_close_game"), Kind::Warning);
                } else {
                    self.start_task(Work::MoveCache(from, to));
                }
            }
            Then::Reset => {
                let dir = self.s.get("game_dir").to_owned();
                self.s.reset(&dir);
                self.preset_baseline = None;
                self.modified_use_preset = false;
                crate::baseline::PresetBaseline::remove(&crate::baseline::path(&self.root));
            }
            Then::VirtualMemory => {
                let _ = std::process::Command::new("SystemPropertiesPerformance.exe").spawn();
            }
            Then::OptiScaler(part) => {
                if paths::game_running() {
                    self.say(self.t("m_close_game"), Kind::Warning);
                } else {
                    // OptiScaler takes DLSS frame generation's inputs through Streamline: fetched with it.
                    let streamline = part == optiscaler::Part::OptiScaler && !play::has_streamline(self.root.layer.as_ref());
                    self.start_task(Work::OptiScaler(part, streamline));
                }
            }
            Then::Relaunch(save_ini) => {
                if save_ini {
                    let _ = self.s.save(&self.root.ini());
                    self.saved = self.s.clone();
                }
                let _ = std::process::Command::new(self.root.dir.join(paths::LAUNCHER_EXE)).current_dir(&self.root.dir).spawn();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn num(&self, v: &str) -> String {
        if self.lang.decimal_comma() { v.replace('.', ",") } else { v.to_owned() }
    }

    fn game_state(&self) -> GameExe {
        paths::game_exe(self.s.get("game_dir"))
    }

    fn ok(&self) -> bool {
        let layer = self.root.layer.as_ref();
        layer.is_some() && play::has_agility(layer) && self.game_state() == GameExe::Ok
    }

    fn start_check(&mut self) {
        if !self.root.packaged {
            self.check = Check::Dev;
            return;
        }
        let (tx, rx) = channel();
        let tests = self.s.on("update_tests");
        std::thread::spawn(move || {
            let r = if tests { update::latest_with_tests() } else { update::latest() };
            let _ = tx.send(r.map_err(|e| e.to_string()));
        });
        self.check = Check::Checking(rx);
    }

    /// The work of the first frames: the window's title bar, the saves of a folder beside, the
    /// last crash, the update check.
    fn first_frames(&mut self, ctx: &egui::Context) {
        self.frames += 1;
        if self.frames == 2 {
            dark_title_bar();
            update::tidy(&self.root);
        }
        if self.frames != 3 {
            return;
        }
        self.offer_deps();
        self.offer_saves();
        self.offer_crash();
        if self.s.get("update_check") == "on" {
            self.start_check();
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let _ = tx.send(donors::fetch().unwrap_or_default());
            });
            self.donors.1 = Some(rx);
        }
        ctx.request_repaint();
    }

    /// No Agility SDK in this folder (a new one): the DLLs from their sources, all at once.
    fn offer_deps(&mut self) {
        let layer = self.root.layer.as_ref();
        if layer.is_none() || play::has_agility(layer) {
            return;
        }
        let mut sets = vec![deps::Set::Agility];
        if !play::has_fsr(layer) {
            sets.push(deps::Set::Fsr);
        }
        if self.has_nvidia && !play::has_dlss_all(layer) {
            sets.push(deps::Set::Dlss);
        }
        self.ask(self.t("m_deps_first"), Kind::Question, Then::Deps(sets));
    }

    fn offer_saves(&mut self) {
        if self.s.get("saves_import") != "ask" {
            return;
        }
        let Some((folder, count, newest)) = services::other_saves(&self.root) else { return };
        let ask = fmt(self.t("m_saves_found"), &[&folder.display().to_string(), &count.to_string(), &paths::local_time(newest)]);
        self.ask_or(ask, Kind::Question, Then::Saves(Some(folder)), Then::Saves(None));
    }

    fn import_saves(&mut self, folder: &std::path::Path) {
        if paths::game_running() {
            self.say(self.t("m_close_game"), Kind::Warning);
            return;
        }
        let Some(layer) = self.root.layer.clone() else { return };
        let code = services::robocopy(&folder.join("data"), &layer.data, &["/E"]);
        if code >= 8 {
            self.say(fmt(self.t("m_saves_failed"), &[&format!("robocopy {code}")]), Kind::Warning);
            return;
        }
        self.s.set("saves_import", "done");
        self.say(self.t("m_saves_copied"), Kind::Info);
    }

    /// The title's data of the folder used before copied into the one now chosen ([`Then::CopyData`]).
    fn copy_data(&mut self, from: &std::path::Path, to: &std::path::Path) {
        if paths::game_running() {
            self.say(self.t("m_close_game"), Kind::Warning);
            return;
        }
        let code = services::robocopy(from, to, &["/E"]);
        if code >= 8 {
            self.say(fmt(self.t("m_saves_failed"), &[&format!("robocopy {code}")]), Kind::Warning);
            return;
        }
        self.say(self.t("m_saves_copied"), Kind::Info);
    }

    /// The title's data folder of this install (`data\<title>`), from the game folder chosen.
    fn title_data(&mut self) -> Option<(paths::Layer, PathBuf)> {
        let layer = self.root.layer.clone()?;
        let Some(id) = paths::title_id(self.s.get("game_dir")) else {
            self.say(self.t("opt_no_game"), Kind::Warning);
            return None;
        };
        let data = layer.data.join(id);
        Some((layer, data))
    }

    /// A folder chosen to import saves from: where its saves are, and the question.
    fn import_picked(&mut self, picked: &std::path::Path) {
        let Some((_, data)) = self.title_data() else { return };
        let id = data.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let found = play::saves_source(picked, &id).map(|from| {
            let (n, newest) = services::files_in(&from.join("saves"));
            (from, n, newest)
        });
        let Some((from, n, newest)) = found.filter(|f| f.1 > 0) else {
            self.say(fmt(self.t("m_import_none"), &[&picked.display().to_string()]), Kind::Warning);
            return;
        };
        if paths::nested(&from, &data) {
            self.say(self.t("m_import_same"), Kind::Warning);
            return;
        }
        let when = newest.map_or_else(String::new, |t| {
            paths::local_time(t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64))
        });
        let ask = fmt(self.t("m_import_ask"), &[&from.display().to_string(), &n.to_string(), &when]);
        self.ask(ask, Kind::Question, Then::ImportSaves(from));
    }

    /// The saves of `from` in place of these, which go to the backups first.
    fn replace_saves(&mut self, from: &std::path::Path) {
        if paths::game_running() {
            self.say(self.t("m_close_game"), Kind::Warning);
            return;
        }
        let Some((layer, data)) = self.title_data() else { return };
        let backups = layer.home.join("backups");
        match play::replace_saves(from, &data, &backups, &paths::stamp_now()) {
            Ok(kept) => {
                let mut text = self.t("m_import_done").to_owned();
                if let Some(kept) = kept {
                    text = format!("{text}\n\n{}", fmt(self.t("m_import_kept"), &[&kept.display().to_string()]));
                }
                self.say(text, Kind::Info);
            }
            Err(e) => {
                let text = fmt(self.t("m_import_failed"), &[&e.to_string(), &backups.display().to_string()]);
                self.say(text, Kind::Warning);
            }
        }
    }

    fn offer_crash(&mut self) {
        let Some(crash) = services::last_crash(self.root.layer.as_ref()) else { return };
        if self.s.get("crash_seen").parse::<i64>().unwrap_or(0) >= crash.when {
            return;
        }
        // Kept at once: a launcher closed by force or by a crash would ask about it again.
        self.s.set("crash_seen", crash.when.to_string());
        self.save_choices();
        let mut what = crash.what.clone();
        if what.chars().count() > 300 {
            what = what.chars().take(300).collect::<String>() + "...";
        }
        let when = paths::local_time(crash.when);
        let ask = format!("{}\n\n{}", fmt(self.t("m_crash_found"), &[&when, &what]), self.t(services::crash_hint(&crash.what)));
        self.ask(ask, Kind::Warning, Then::Report(crash, when));
    }

    fn report(&mut self, crash: &services::Crash, when: &str) {
        let Some(layer) = self.root.layer.clone() else { return };
        let zip = services::log_zip(&layer);
        if zip.is_none() {
            self.say(self.t("m_no_zip"), Kind::Warning);
        }
        let hw = self.hw.clone().unwrap_or_else(|| system::hardware(Some(&layer)));
        let stack = play::stack_of(&self.s, Some(&layer), self.has_nvidia, &services::play_log(&layer));
        let url = services::report_url(crash, &hw.gpu, hw.vram_gb, hw.ram_gb, &stack, when, zip.as_deref());
        paths::open(&url);
    }

    /// The suggestion against the choices now; applied if the player says so. `first`: the
    /// folder's first open (asked once, and only when something would change).
    /// Offers the suggestion for this PC: `first` at the first start and when the suggestion
    /// changed since the one this launcher's settings saw (`again`), asked from the Game page
    /// otherwise. Only the first and the asked one say when nothing would change.
    fn recommend(&mut self, first: bool, again: bool) {
        let Some(hw) = self.hw.clone() else { return };
        let mut lines = Vec::new();
        let mut changes = Vec::new();
        for (key, want) in system::recommendation(&hw) {
            let now = self.s.get(key).to_owned();
            if now != want {
                let name = match key {
                    "resolution" => self.t("resolution"),
                    "upscaler" => self.t("upscaler"),
                    "frame_rate" => self.t("rate"),
                    "console" => self.t("console"),
                    "stream_budget" => self.t("budget"),
                    "frame_generation" => self.t("framegen"),
                    "texture_upgrades" => self.t("upgrades"),
                    "dlss_version" => self.t("dlss_version"),
                    "hdr" => self.t("hdr"),
                    "pipelines_all" => self.t("all_pipes"),
                    "sharpening" => self.t("sharpening"),
                    "anisotropy" => self.t("aniso"),
                    "amd_texture_distance" => self.t("tex_distance"),
                    _ => self.t("texture"),
                };
                let (from, to) = if matches!(key, "hdr" | "pipelines_all" | "anisotropy" | "amd_texture_distance") {
                    let word = |v: &str| self.t(if v == "on" { "on" } else { "off" }).to_owned();
                    (word(&now), word(&want))
                } else {
                    (self.label_of(key, &now), self.label_of(key, &want))
                };
                lines.push(format!("{name}: {from}  ->  {to}"));
                changes.push((key, want));
            }
        }
        // The game's own options: the crowd and traffic by the processor, the distances on
        // small cards.
        let mut game = Vec::new();
        for (key, want) in system::recommendation_game(&hw) {
            let switch = key == "motion_blur";
            let default = if key.ends_with("_density") {
                "100%"
            } else if switch {
                "default"
            } else {
                "1"
            };
            let now = self.game_option(key, default);
            if now != want {
                let name = match key {
                    "crowd_density" => self.t("dens_crowd"),
                    "traffic_density" => self.t("dens_traffic"),
                    "object_detail_distance" => self.t("dist_render"),
                    "grass_lod" => self.t("dist_grass"),
                    "motion_blur" => self.t("motion_blur"),
                    _ => self.t("dist_textures"),
                };
                // A switch of the game's: on, off, or the game's own where the file leaves it.
                let shown = |v: &str| match v {
                    "on" | "off" if switch => self.t(v).to_owned(),
                    _ if switch => self.t("b_default").to_owned(),
                    _ => v.replace('.', if self.comma() { "," } else { "." }),
                };
                lines.push(format!("{name}: {}  ->  {}", shown(&now), shown(&want)));
                game.push((key, want));
            }
        }
        // A note, not a change: it goes above the boxes.
        let ram = if hw.ram_gb > 0.0 && hw.ram_gb < 15.5 { format!("{}\n\n", self.t("reco_ram")) } else { String::new() };
        // The card's memory and the PC's named as such: a bare "8 GB" beside the card was
        // read as the PC's RAM.
        let mut pc = format!("{} ({})", hw.gpu, fmt(self.t("pc_vram"), &[&format!("{:.0}", hw.vram_gb)]));
        if !hw.cpu.is_empty() {
            pc.push_str(&format!(", {}", hw.cpu));
        }
        if hw.ram_gb > 0.0 {
            pc.push_str(&format!(", {}", fmt(self.t("pc_ram"), &[&format!("{:.0}", hw.ram_gb)])));
        }
        if changes.is_empty() && game.is_empty() {
            if !first && !again {
                self.say(fmt(self.t("m_reco_same"), &[&pc]), Kind::Info);
            }
            return;
        }
        let key = if again {
            "m_reco_new"
        } else if first {
            "m_reco_first"
        } else {
            "m_reco"
        };
        self.ask_picks(fmt(self.t(key), &[&pc, &format!("{ram}{PICKS}")]), lines, Then::Reco(changes, game));
    }

    /// The game's own options `values` written into its `settings.ini` (live while it runs).
    fn write_game_options(&mut self, values: &[(&'static str, String)]) {
        if values.is_empty() {
            return;
        }
        let written = self.root.layer.as_ref().and_then(|l| options::Files::of(l, self.s.get("game_dir"))).map(|files| options::set_values(&files.settings, values));
        if let Some(Err(e)) = written {
            self.say(format!("{}: {e}", self.t("opt_not_written")), Kind::Warning);
        }
        self.opts.read = None;
    }

    /// A game option's value in its `settings.ini` now (`default` where it has none).
    fn game_option(&self, key: &str, default: &str) -> String {
        self.root
            .layer
            .as_ref()
            .and_then(|l| options::Files::of(l, self.s.get("game_dir")))
            .and_then(|f| options::value_in(&options::read_text(&f.settings), key))
            .unwrap_or_else(|| default.to_owned())
    }

    /// A Graphics profile: what it changes, asked before it is applied.
    fn profile(&mut self, which: system::Profile) {
        let Some(hw) = self.hw.clone() else { return };
        let (ours, game) = system::profile(&hw, which);
        let mut lines = Vec::new();
        let mut changes = Vec::new();
        for (key, want) in ours {
            let now = self.s.get(key).to_owned();
            if now != want {
                let name = match key {
                    "upscaler" => self.t("upscaler"),
                    "frame_rate" => self.t("rate"),
                    "console" => self.t("console"),
                    "frame_generation" => self.t("framegen"),
                    "quality_ultra" => self.t("ultra"),
                    "anisotropy" => self.t("aniso"),
                    "amd_texture_distance" => self.t("tex_distance"),
                    _ => self.t("texture"),
                };
                let (from, to) = if matches!(key, "quality_ultra" | "anisotropy" | "amd_texture_distance") {
                    let word = |v: &str| self.t(if v == "on" { "on" } else { "off" }).to_owned();
                    (word(&now), word(&want))
                } else {
                    (self.label_of(key, &now), self.label_of(key, &want))
                };
                lines.push(format!("{name}: {from}  ->  {to}"));
                changes.push((key, want));
            }
        }
        let mut options = Vec::new();
        for (key, want) in game {
            if key == system::PS5_PRO_KEY {
                let differ = system::PS5_PRO.iter().filter(|(k, v)| self.game_option(k, "default") != *v).count();
                if differ > 0 {
                    lines.push(fmt(self.t("prof_ps5pro_options"), &[&differ.to_string()]));
                    options.push((key, want));
                }
                continue;
            }
            let default = if key.ends_with("_density") { "100%" } else { "1" };
            let now = self.game_option(key, default);
            if now != want {
                let name = match key {
                    "object_detail_distance" => self.t("dist_render"),
                    "grass_lod" => self.t("dist_grass"),
                    "crowd_density" => self.t("dens_crowd"),
                    "traffic_density" => self.t("dens_traffic"),
                    _ => self.t("dist_textures"),
                };
                let shown = |v: &str| v.replace('.', if self.comma() { "," } else { "." });
                lines.push(format!("{name}: {}  ->  {}", shown(&now), shown(&want)));
                options.push((key, want));
            }
        }
        let (name_key, name) = match which {
            system::Profile::Light => ("prof_light", self.t("prof_light")),
            system::Profile::Balanced => ("prof_balanced", self.t("prof_balanced")),
            system::Profile::High => ("prof_high", self.t("prof_high")),
            system::Profile::Ps5Pro => ("prof_ps5pro", self.t("prof_ps5pro")),
        };
        if lines.is_empty() {
            self.say(fmt(self.t("m_profile_same"), &[name]), Kind::Info);
            return;
        }
        self.ask_picks(fmt(self.t("m_profile"), &[name, PICKS]), lines, Then::Profile(changes, options, name_key));
    }

    /// The label a picker shows for `value` of `key`.
    fn label_of(&self, key: &str, value: &str) -> String {
        let (values, labels) = self.choices(key);
        values.iter().position(|v| v == value).map_or_else(|| value.to_owned(), |i| labels[i].clone())
    }

    /// A picker's values and labels.
    fn choices(&self, key: &str) -> (Vec<String>, Vec<String>) {
        let t = |k| self.t(k).to_owned();
        let pairs: Vec<(String, String)> = match key {
            "console" => vec![("series-x".into(), t("v_series_x")), ("series-s".into(), t("v_series_s"))],
            "language" => [
                ("auto", t("v_lang_auto")),
                ("en", "English".into()),
                ("pt-BR", "Português (Brasil)".into()),
                ("es", "Español".into()),
                ("de", "Deutsch".into()),
                ("fr", "Français".into()),
                ("pl", "Polski".into()),
                ("tr", "Türkçe".into()),
                ("zh-CN", "中文 (简体)".into()),
                ("zh-TW", "中文 (繁體)".into()),
            ]
            .into_iter()
            .map(|(v, l)| (v.to_owned(), l))
            .collect(),
            "prompts" => vec![
                ("auto".into(), t("v_prompts_auto")),
                ("xbox".into(), t("v_xbox_series")),
                ("xbox360".into(), t("v_xbox360")),
                ("ps5".into(), t("v_ps5")),
                ("ps4".into(), t("v_ps4")),
                ("nintendo".into(), t("v_nintendo")),
                ("steamdeck".into(), t("v_steamdeck")),
                ("keys".into(), t("v_keys")),
            ],
            "window_mode" => vec![("borderless".into(), t("v_borderless")), ("fullscreen".into(), t("v_fullscreen")), ("windowed".into(), t("v_windowed"))],
            // The monitors of the desktop: the primary first (Windows' own choice), then each by
            // its number, size and name.
            "monitor" => {
                let all = system::displays();
                let mut v = vec![("primary".to_owned(), t("v_mon_primary"))];
                for (i, d) in all.iter().enumerate() {
                    let mut label = fmt(&t("v_mon_n"), &[&(i + 1).to_string(), &d.width.to_string(), &d.height.to_string(), &d.hz.to_string()]);
                    if !d.name.is_empty() {
                        label = format!("{label}, {}", d.name);
                    }
                    if d.primary {
                        label = format!("{label} ({})", t("v_mon_is_primary"));
                    }
                    v.push((d.device.clone(), label));
                }
                v
            }
            "resolution" => {
                // On a monitor that is not 16:9 (ultrawide), the sizes of its own shape come
                // first, as full screen; the others keep their shape with black bars.
                let aspect = |s: &str| {
                    let (w, h) = s.split_once('x').unwrap_or(("16", "9"));
                    w.parse::<f64>().unwrap_or(16.0) / h.parse::<f64>().unwrap_or(9.0).max(1.0)
                };
                let screen = self
                    .hw
                    .as_ref()
                    .filter(|h| h.screen_w > 0 && h.screen_h > 0)
                    .map(|h| f64::from(h.screen_w) / f64::from(h.screen_h))
                    .filter(|a| (a - 16.0 / 9.0).abs() > 0.05);
                let mut sizes: Vec<&str> = RES_SIZES.to_vec();
                if let Some(a) = screen {
                    sizes.sort_by_key(|s| (aspect(s) - a).abs() >= 0.05);
                }
                // The monitor's own size, whatever it is (2560x1600, 5120x2160), where the game
                // takes it: always full screen.
                let monitor = system::monitor_resolution(self.s.get("monitor"))
                    .map(|m| ("monitor".to_owned(), fmt(&t("v_res_monitor"), &[&m.replace('x', " × ")])));
                std::iter::once(("default".to_owned(), t("v_res_default")))
                    .chain(monitor)
                    .chain(sizes.into_iter().map(|s| {
                        let shape = match s {
                            "3840x2160" => " (4K)",
                            "5120x2160" | "3840x1600" | "3440x1440" | "2560x1080" => " (21:9)",
                            "5120x1440" | "3840x1080" => " (32:9)",
                            _ => "",
                        };
                        let fit = match screen {
                            Some(a) if (aspect(s) - a).abs() < 0.05 => format!(", {}", t("v_res_full")),
                            Some(_) => format!(", {}", t("v_res_bars")),
                            None => String::new(),
                        };
                        (s.to_owned(), format!("{}{shape}{fit}", s.replace('x', " × ")))
                    }))
                    .collect()
            }
            "frame_rate" => ["30", "40", "60"].iter().map(|v| ((*v).to_owned(), format!("{v} FPS"))).collect(),
            "upscaler" => {
                let mut v = Vec::new();
                if self.has_nvidia {
                    for m in ["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"] {
                        let key = format!("v_dlss_{}", m.replace(' ', "_"));
                        v.push((format!("dlss {m}"), self.t(&key).to_owned()));
                    }
                }
                for m in ["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"] {
                    let key = format!("v_fsr_{}", m.replace(' ', "_"));
                    v.push((format!("fsr {m}"), self.t(&key).to_owned()));
                }
                v.push(("game taa".into(), t("v_game_taa")));
                v
            }
            "fsr_version" => vec![
                ("newest".into(), t("v_newest")),
                ("4-int8-lite".into(), "FSR 4 (INT8 Lite)".into()),
                ("4-int8-rdna2".into(), "FSR 4 (INT8 RDNA2)".into()),
                ("4-int8".into(), "FSR 4 (INT8)".into()),
                ("3.1".into(), "FSR 3.1".into()),
            ],
            "dlss_version" => vec![
                ("newest".into(), format!("{} ({})", t("v_newest"), deps::DLSS_VERSION)),
                (deps::DLSS_OLDER[0].0.into(), deps::DLSS_OLDER[0].0.into()),
                (deps::DLSS_OLDER[1].0.into(), format!("{} ({})", deps::DLSS_OLDER[1].0, t("v_dlss_cnn"))),
            ],
            "sharpening" => {
                let mut v = vec![("default".to_owned(), t("v_sharp_default")), ("off".to_owned(), t("v_off_f"))];
                for x in ["0.2", "0.4", "0.5", "0.6", "0.8"] {
                    v.push((x.to_owned(), self.num(x)));
                }
                v.push(("1".to_owned(), format!("1 ({})", t("v_max"))));
                v
            }
            "fg_backend" => vec![("ngx".into(), t("v_fg_clancy")), ("streamline".into(), "NVIDIA Streamline".into())],
            "frame_generation" => {
                let mut v = vec![
                    ("off".to_owned(), t("v_off_f")),
                    ("fsr 2x".to_owned(), "FSR 2×".to_owned()),
                    ("mvfg 2x".to_owned(), "MVFG 2×".to_owned()),
                    ("mvfg 3x".to_owned(), "MVFG 3×".to_owned()),
                    ("mvfg 4x".to_owned(), "MVFG 4×".to_owned()),
                ];
                // On RTX 40 and 50 cards NVIDIA's own frame generation is the recommended one (it
                // runs on their hardware); Intel XeSS on every other card (1.7.2).
                let rtx = self.hw.as_ref().and_then(|h| system::rtx_series(&h.gpu)).unwrap_or(0);
                let dlss_first = self.has_nvidia && rtx >= 4;
                if self.has_nvidia {
                    // 3x and 4x: NVIDIA's multi frame generation, RTX 50 cards' own (the driver's
                    // DLSSG.MultiFrameCountMax; the layer keeps to it on any other card).
                    let most: &[&str] = if rtx >= 5 { &["2", "3", "4"] } else { &["2"] };
                    let note = if dlss_first { format!(" ({})", t("v_recommended")) } else { String::new() };
                    for &n in most {
                        v.push((format!("dlss {n}x"), format!("DLSS {n}×{note}")));
                    }
                }
                if play::has_xess(self.root.layer.as_ref()) {
                    // 3x and 4x are Intel's on its own cards only; elsewhere the library gives 2x.
                    let most: &[&str] = if self.has_intel_mfg { &["2", "3", "4"] } else { &["2"] };
                    // The recommended frame generation but on RTX 40 and 50 cards (the user, 1.7.1-1.7.2).
                    let note = if dlss_first { String::new() } else { format!(" ({})", t("v_recommended")) };
                    for &n in most {
                        v.push((format!("xess {n}x"), format!("Intel XeSS {n}×{note}")));
                    }
                }
                v
            }
            "texture_detail" => vec![("full".into(), t("v_full")), ("1 level down".into(), t("v_1down")), ("2 levels down".into(), t("v_2down"))],
            "stream_budget" => std::iter::once(("default".to_owned(), t("v_default")))
                .chain(["3977", "3500", "3000", "2800", "2500", "2200"].iter().map(|v| ((*v).to_owned(), format!("{v} MB"))))
                .collect(),
            "texture_upgrades" => std::iter::once(("default".to_owned(), t("v_upgrades_default")))
                .chain(["10", "20", "40"].iter().map(|v| ((*v).to_owned(), (*v).to_owned())))
                .collect(),
            "input" => vec![("auto".into(), t("v_auto")), ("mnk".into(), t("v_mnk")), ("pad".into(), t("v_pad"))],
            "mouse_sens" => ["0.5", "0.75", "1.0", "1.25", "1.5", "2.0"]
                .iter()
                .map(|v| ((*v).to_owned(), if *v == "1.0" { format!("{} ({})", self.num(v), t("v_sens_default")) } else { self.num(v) }))
                .collect(),
            "audio_lock" => vec![("auto".into(), t("v_auto")), ("on".into(), t("v_on")), ("off".into(), t("v_off"))],
            "pipeline_wait" => vec![("off".into(), t("v_off_f")), ("4".into(), "4 ms".into()), ("8".into(), "8 ms".into()), ("16".into(), "16 ms".into())],
            _ => Vec::new(),
        };
        pairs.into_iter().unzip()
    }

    // ---- PLAY ----

    /// PLAY from its check `from` on: 0 the game's file, 1 the memory, 2 the Agility SDK, 3
    /// a game already running, 4 NVIDIA's shader heap, 5 the start. A question stops it; its
    /// Yes goes on from the next check.
    fn play(&mut self, ctx: &egui::Context, from: u8) {
        let Some(layer) = self.root.layer.clone() else { return };
        // A card without what the game's pipelines need: said plainly, rather than the game
        // closing at once with no word.
        if from == 0 && self.hw.as_ref().is_some_and(|h| h.unsupported) {
            let (gpu, detail) = self.hw.as_ref().map_or_else(Default::default, |h| (h.gpu.clone(), h.refusal_detail()));
            let key = self.hw.as_ref().map_or("m_gpu_unsupported", |h| h.unsupported_key());
            self.say(fmt(self.t(key), &[&gpu, &detail]), Kind::Error);
            return;
        }
        if from == 0 {
            match self.game_state() {
                GameExe::Ok => {}
                other => {
                    self.page = 0;
                    let msg = match other {
                        GameExe::Empty(n) => fmt(self.t("m_game_empty"), &[&paths::format_bytes(n)]),
                        GameExe::Cloud => self.t("m_game_cloud").to_owned(),
                        _ => self.t("m_folder").to_owned(),
                    };
                    self.say(msg, Kind::Warning);
                    return;
                }
            }
            // The packages the game opens first, misplaced, renamed or empty: said before the
            // start, which goes on from a Yes (without them it stops within a second).
            if let Some(problem) = paths::rpf_problem(self.s.get("game_dir")) {
                let msg = match problem {
                    paths::RpfProblem::Missing => self.t("m_rpf_missing").to_owned(),
                    paths::RpfProblem::Renamed(n) => fmt(self.t("m_rpf_renamed"), &[&n]),
                    paths::RpfProblem::Elsewhere(n) => fmt(self.t("m_rpf_elsewhere"), &[&n]),
                    paths::RpfProblem::Empty(n) => fmt(self.t("m_rpf_empty"), &[&n]),
                };
                self.ask(msg, Kind::Warning, Then::Play(1));
                return;
            }
        }
        if from <= 1
            && self.s.on("memory_check")
            && let Some((w, block)) = system::memory_check(self.lang)
        {
            // Under 32 GB the game runs out of memory for sure: not started; Windows' page file
            // settings offered (Tools, Memory check turns the check off).
            if block {
                self.ask(w, Kind::Error, Then::VirtualMemory);
            } else {
                self.ask(w, Kind::Warning, Then::Play(2));
            }
            return;
        }
        if from <= 2 && !play::has_agility(Some(&layer)) {
            self.page = 0;
            self.ask(self.t("m_agility"), Kind::Warning, Then::Play(3));
            return;
        }
        if from <= 3 {
            let here = paths::game_processes_of(&layer.exe);
            if !here.is_empty() {
                self.ask(self.t("m_running_here"), Kind::Warning, Then::EndGame(here));
                return;
            }
            if paths::game_running() {
                self.ask(self.t("m_running"), Kind::Warning, Then::Play(4));
                return;
            }
        }
        if from <= 4 && self.nv_heap(&layer) {
            return;
        }
        // The first start of a version that translates many shaders again (`clancy.exe
        // shader-key`, the translator's version the shader cache keys on): said once.
        if from <= 5
            && let Some(key) = play::shader_key(&layer)
            && self.s.get("shaders_seen") != key.version
        {
            let notice = play::shaders_notice(self.s.get("shaders_seen"), &key);
            self.s.set("shaders_seen", &key.version);
            if notice {
                self.say_then(self.t("m_shaders"), Kind::Info, Then::Play(6));
                return;
            }
        }
        // Resizable BAR off: said once (the Status panel keeps it); the game starts all the same.
        // Only when the card's own BAR is off: on with no way to map it is no BIOS matter.
        if from <= 6
            && self.hw.as_ref().is_some_and(|h| h.rebar == Some(false) && h.bar == Some(false) && !h.bar_none)
            && self.s.get("rebar_seen").is_empty()
        {
            self.s.set("rebar_seen", "1");
            self.say_then(fmt(self.t("m_rebar"), &[self.t("rebar_tip")]), Kind::Info, Then::Play(7));
            return;
        }
        // Fullscreen with HDR on in an older settings.ini: said before the start, which goes on
        // from a Yes (the game's own files are not touched).
        if from <= 7 && play::fullscreen_with_hdr_in(&self.s, &layer) {
            self.ask(self.t("m_fullscreen_hdr"), Kind::Warning, Then::Play(8));
            return;
        }
        self.save_choices();
        match play::start(&self.s, &layer) {
            // Choices that did not reach the game are said, and the launcher stays to say it.
            Ok(unwritten) if !unwritten.is_empty() => {
                self.say(fmt(self.t("m_game_not_written"), &[&unwritten.join(", ")]), Kind::Warning);
            }
            Ok(_) => {
                if self.s.on("close_on_play") {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Err(e) => {
                self.say(fmt(self.t("m_failed"), &[&e.to_string()]), Kind::Error);
            }
        }
    }

    /// Tools' Prepare: the game started only to make the shaders earlier games used
    /// ([`play::prepare`]), when there is a list of them and the game is not running.
    fn prepare_shaders(&mut self) {
        let Some(layer) = self.root.layer.clone() else {
            self.say(self.t("m_no_layer"), Kind::Warning);
            return;
        };
        if self.game_state() != GameExe::Ok {
            self.say(self.t("m_folder"), Kind::Warning);
            return;
        }
        if !paths::game_processes_of(&layer.exe).is_empty() || paths::game_running() {
            self.say(self.t("m_close_game"), Kind::Warning);
            return;
        }
        if !play::has_pipeline_list(&self.s, &layer) {
            self.say(self.t("m_prepare_none"), Kind::Info);
            return;
        }
        self.save_choices();
        match play::prepare(&self.s, &layer) {
            Ok(child) => self.preparing = Some((child, std::time::Instant::now())),
            Err(e) => self.say(fmt(self.t("m_failed"), &[&e.to_string()]), Kind::Error),
        }
    }

    /// NVIDIA's shader heap for `clancy.exe`: asked about while it is under 1 GB (and once more
    /// after a crash with the card stopped, where it was declined). Once set it is read again
    /// at each start: installing or changing the NVIDIA driver drops the profile, and the heap
    /// is back at 512 MB with nothing said before the game. Never blocks the start: true when
    /// it asks, the start going on from either answer.
    fn nv_heap(&mut self, layer: &crate::paths::Layer) -> bool {
        let mut again = false;
        if self.s.get("nv_heap") == "declined"
            && let Some(crash) = services::last_crash(Some(layer))
            && services::is_gpu_crash(&crash.what)
            && self.s.get("nv_heap_crash").parse::<i64>().unwrap_or(0) < crash.when
        {
            self.s.set("nv_heap_crash", crash.when.to_string());
            again = true;
        }
        let lost = self.s.get("nv_heap") == "done";
        if (self.s.get("nv_heap") != "ask" && !lost && !again) || !self.has_nvidia {
            return false;
        }
        let Some(mb) = services::nv_heap_mb(layer) else { return false };
        if mb >= 1024 {
            self.s.set("nv_heap", "done");
            return false;
        }
        // Set before and gone now: asked as at first ("No" declines it, as there).
        self.s.set("nv_heap", "ask");
        let first = if again {
            "m_nv_heap_crash"
        } else if lost {
            "m_nv_heap_lost"
        } else {
            ""
        };
        let ask = if first.is_empty() { self.t("m_nv_heap").to_owned() } else { format!("{}\n\n{}", self.t(first), self.t("m_nv_heap")) };
        self.ask_or(ask, Kind::Info, Then::NvHeap(true), Then::NvHeap(false));
        true
    }

    // ---- background work ----

    fn start_task(&mut self, work: Work) {
        if self.task.is_some() {
            return;
        }
        let Some(layer) = self.root.layer.clone() else { return };
        let progress: Progress = Arc::new(Mutex::new(String::new()));
        let (tx, rx) = channel();
        let p = progress.clone();
        let root = self.root.clone();
        // Said after a download that never reached its server (a network or provider blocking it).
        let blocked = self.t("m_net_blocked").to_owned();
        let told = move |e: anyhow::Error| if clancy_net::unreachable(&e) { format!("{e:#}\n\n{blocked}") } else { format!("{e:#}") };
        match &work {
            Work::Deps(sets) => {
                let sets = sets.clone();
                std::thread::spawn(move || {
                    let mut lines = Vec::new();
                    for set in sets {
                        match deps::install(&layer.bin, set, &p) {
                            Ok(mut done) => lines.append(&mut done),
                            Err(e) => {
                                let _ = tx.send(Err(format!("{}{}", lines.iter().map(|l| format!("{l}
")).collect::<String>(), told(e))));
                                return;
                            }
                        }
                    }
                    let _ = tx.send(Ok(lines));
                });
            }
            Work::Update(release) => {
                let release = release.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(update::install(&root, &release, &p).map(|()| Vec::new()).map_err(told));
                });
            }
            Work::Rollback(_) => {
                std::thread::spawn(move || {
                    let _ = tx.send(update::restore_previous(&root, &p).map(|_| Vec::new()).map_err(told));
                });
            }
            Work::MoveCache(from, to) => {
                let (from, to) = (from.clone(), to.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(paths::move_cache(&from, &to, &p).map(|()| Vec::new()).map_err(|e| e.to_string()));
                });
            }
            Work::OptiScaler(part, streamline) => {
                let (part, streamline) = (*part, *streamline);
                std::thread::spawn(move || {
                    let mut lines = Vec::new();
                    if streamline {
                        match deps::install(&layer.bin, deps::Set::Streamline, &p) {
                            Ok(mut done) => lines.append(&mut done),
                            Err(e) => {
                                let _ = tx.send(Err(told(e)));
                                return;
                            }
                        }
                    }
                    let result = optiscaler::install(&layer.bin, part, &p).map(|mut done| {
                        lines.append(&mut done);
                        lines
                    });
                    let _ = tx.send(result.map_err(told));
                });
            }
            Work::NativeKeys(on, _) => {
                let on = *on;
                let game = PathBuf::from(self.s.get("game_dir").trim());
                std::thread::spawn(move || {
                    let result = if on { nativekeys::install(&layer.bin, &game, &p) } else { nativekeys::uninstall(&layer.bin, &game) };
                    let _ = tx.send(result.map_err(told));
                });
            }
        }
        self.task = Some(Task { work, progress, done: rx });
    }

    /// Whether numbers in this language take a decimal comma.
    fn comma(&self) -> bool {
        !matches!(self.lang.code(), "en" | "zh-CN" | "zh-TW")
    }

    fn poll(&mut self, ctx: &egui::Context) {
        // The shader caches' sizes, measured once (again after a cleanup); with old pipeline
        // folders past 3 GB, their removal is offered once a session.
        if self.cache_sizes.is_none()
            && self.cache_sizes_rx.is_none()
            && let Some(layer) = &self.root.layer
        {
            let cache = paths::cache_dir(&layer.home, self.s.get("cache_dir"));
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let _ = tx.send(cachesize::measure(&cache));
            });
            self.cache_sizes_rx = Some(rx);
        }
        if let Some(rx) = &self.cache_sizes_rx
            && let Ok(sizes) = rx.try_recv()
        {
            self.cache_sizes_rx = None;
            let seen = self.s.get("cache_old_seen").parse::<u64>().unwrap_or(0);
            if !self.old_offered && sizes.old_mb >= 3072 && sizes.old_mb >= seen + 2048 && !paths::game_running() {
                self.old_offered = true;
                let text = fmt(self.t("m_cache_old_offer"), &[&cachesize::gb(sizes.old_mb, self.comma())]);
                self.ask_or(text, Kind::Question, Then::RemoveOld(sizes.old.clone()), Then::DeclineOld(sizes.old_mb));
            }
            self.cache_sizes = Some(sizes);
            ctx.request_repaint();
        }
        // The native keyboard and mouse controls, an optional mod (Mods) for keyboard and mouse
        // players: once turned on, set up again by themselves when the game's folder lost them
        // or an older launcher put them there.
        if !self.keys_tried && self.task.is_none() && self.ok() && self.s.on("native_keys") {
            self.keys_tried = true;
            // Not there, or put there by an older launcher (its installer keeps the player's
            // changed bindings); one the player set up by hand is left as it is.
            let ours = self.s.get("native_keys_version");
            if !nativekeys::installed(Path::new(self.s.get("game_dir").trim())) || (!ours.is_empty() && ours != nativekeys::VERSION) {
                self.start_task(Work::NativeKeys(true, true));
            }
        }
        // The shaders' preparation: said when the game it started has left.
        if let Some((child, began)) = &mut self.preparing
            && let Ok(Some(status)) = child.try_wait()
        {
            let took = clock(began.elapsed());
            self.preparing = None;
            if status.success() {
                self.say(fmt(self.t("m_prepared"), &[&took]), Kind::Info);
            } else {
                let code = status.code().map_or_else(|| "?".to_owned(), |c| format!("{c:#x}"));
                self.say(fmt(self.t("m_prepare_failed"), &[&code]), Kind::Warning);
            }
        }
        if let Some(rx) = &self.donors.1
            && let Ok(list) = rx.try_recv()
        {
            self.donors = (list, None);
        }
        if let Some(rx) = &self.hw_rx
            && let Ok(hw) = rx.try_recv()
        {
            self.hw = Some(hw);
            self.hw_rx = None;
            if self.reco_pending_first {
                self.reco_pending_first = false;
                self.s.set("reco_version", system::RECO_VERSION);
                self.recommend(true, false);
            } else if self.s.get("reco_version") != system::RECO_VERSION {
                // A launcher updated past a change of the suggestion: offered once again.
                self.s.set("reco_version", system::RECO_VERSION);
                self.recommend(false, true);
            }
            // Every pipeline held does not fit a card under 10 GB: off there, and not offered
            // (Advanced shows it greyed out).
            if self.hw.as_ref().is_some_and(system::holds_few_pipelines) {
                self.s.set("pipelines_all", "off");
            }
        }
        if let Check::Checking(rx) = &self.check
            && let Ok(r) = rx.try_recv()
        {
            let mine = update::order_of(&self.root.version);
            self.check = match r {
                Ok(Some(rel)) if mine.is_some_and(|m| rel.order > m) => Check::New(rel),
                Ok(_) => Check::Latest,
                Err(e) => Check::Failed(e),
            };
        }
        let finished = self.task.as_ref().and_then(|t| t.done.try_recv().ok());
        if let Some(result) = finished {
            let task = self.task.take();
            match (task.map(|t| t.work), result) {
                (Some(Work::Update(rel)), Ok(_)) => {
                    self.say_then(fmt(self.t("m_update_done"), &[&rel.version_text()]), Kind::Info, Then::Relaunch(true));
                }
                (Some(Work::Update(_)), Err(e)) => {
                    self.say(fmt(self.t("m_update_bad"), &[&e]), Kind::Warning);
                }
                (Some(Work::Rollback(ver)), Ok(_)) => {
                    self.s = Settings::load(&self.root.ini());
                    self.saved = self.s.clone();
                    self.preset_baseline = crate::baseline::PresetBaseline::load(&crate::baseline::path(&self.root));
                    self.modified_use_preset = self.preset_baseline.is_some();
                    self.say_then(fmt(self.t("m_rollback_done"), &[&ver]), Kind::Info, Then::Relaunch(false));
                }
                (Some(Work::Rollback(_)), Err(e)) => {
                    self.say(fmt(self.t("m_rollback_bad"), &[&e]), Kind::Warning);
                }
                (Some(Work::Deps(_)), Err(e)) => {
                    self.say(e, Kind::Warning);
                }
                (Some(Work::MoveCache(_, to)), Ok(_)) => {
                    self.cache_sizes = None;
                    self.say(fmt(self.t("m_cache_moved"), &[&to.display().to_string()]), Kind::Info);
                }
                (Some(Work::MoveCache(..)), Err(e)) => {
                    self.cache_sizes = None;
                    self.say(fmt(self.t("m_cache_move_bad"), &[&e]), Kind::Warning);
                }
                (Some(Work::OptiScaler(part, _)), result) => {
                    self.mods_view = None;
                    match (part, result) {
                        (optiscaler::Part::OptiScaler, Ok(_)) => self.say(fmt(self.t("m_os_done"), &[optiscaler::VERSION]), Kind::Info),
                        (optiscaler::Part::Unlocker, Ok(_)) => self.say(fmt(self.t("m_mfg_done"), &[optiscaler::UNLOCKER_VERSION]), Kind::Info),
                        (_, Err(e)) => self.say(fmt(self.t("m_os_failed"), &[&e]), Kind::Warning),
                    }
                }
                (Some(Work::NativeKeys(on, quiet)), result) => match result {
                    Ok(_) if on => {
                        self.s.set("native_keys_version", nativekeys::VERSION);
                        if !quiet {
                            self.say(fmt(self.t("m_keys_done"), &[nativekeys::VERSION]), Kind::Info);
                        }
                    }
                    Ok(_) => {
                        self.s.set("native_keys_version", "");
                        self.say(self.t("m_keys_removed").to_owned(), Kind::Info);
                    }
                    Err(e) => self.say(fmt(self.t("m_keys_failed"), &[&e]), Kind::Warning),
                },
                (Some(Work::Deps(_)), Ok(lines)) => {
                    self.say(fmt(self.t("m_deps_done"), &[&lines.join("
")]), Kind::Info);
                }
                _ => {}
            }
        }
        if let Some((rx, key)) = &self.folder_rx
            && let Ok(picked) = rx.try_recv()
        {
            let key = *key;
            self.folder_rx = None;
            match (picked, key) {
                (Some(p), "cache_dir") => self.cache_folder_chosen(p),
                (Some(p), "data_dir") => self.data_folder_chosen(p),
                (Some(p), "import") => self.import_picked(&p),
                (Some(p), _) => self.s.set("game_dir", p.display().to_string().trim_end_matches('\\')),
                (None, _) => {}
            }
        }
        if let Some(rx) = &self.tdr.1
            && let Ok(code) = rx.try_recv()
        {
            self.tdr = (Some(paths::tdr_delay()), None);
            match code {
                Some(0) => self.say(self.t("m_tdr_done"), Kind::Info),
                Some(_) => self.say(self.t("m_tdr_failed"), Kind::Error),
                // The Administrator question declined: nothing changed, nothing to say.
                None => {}
            }
        }
        // This folder's game, looked for once a second (a process list each frame would cost).
        if let Some(layer) = &self.root.layer
            && self.running.0.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1))
        {
            self.running = (Some(std::time::Instant::now()), paths::game_processes_of(&layer.exe));
        }
        self.playtime.tick(
            !self.running.1.is_empty(),
            crate::playtime::path(&self.s, self.root.layer.as_ref()),
            std::time::Instant::now(),
        );
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        if self.task.is_some() || matches!(self.check, Check::Checking(_)) || self.hw_rx.is_some() || self.folder_rx.is_some() || self.tdr.1.is_some() || self.preparing.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    fn on_update(&mut self) {
        let Check::New(rel) = &self.check else {
            self.start_check();
            return;
        };
        let rel = rel.clone();
        let bytes = clancy_net::size(&rel.zip_url()).unwrap_or(18 << 20);
        let mb = ((bytes as f64) / f64::from(1u32 << 20)).round().max(1.0);
        let ask = fmt(self.t("m_update"), &[&self.root.version, &rel.version_text(), &format!("{mb:.0}")]);
        self.ask(ask, Kind::Question, Then::Update(rel));
    }

    fn keys(&mut self, ctx: &egui::Context) -> bool {
        let mut play = false;
        ctx.input(|i| {
            if i.modifiers.ctrl && !i.modifiers.alt {
                let keys = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5];
                for (n, k) in keys.iter().enumerate() {
                    if i.key_pressed(*k) {
                        self.page = n;
                        self.show_modified = false;
                    }
                }
                if i.key_pressed(egui::Key::PageDown) {
                    self.page = (self.page + 1) % PAGES.len();
                    self.show_modified = false;
                }
                if i.key_pressed(egui::Key::PageUp) {
                    self.page = (self.page + PAGES.len() - 1) % PAGES.len();
                    self.show_modified = false;
                }
            } else if i.key_pressed(egui::Key::Enter) && !i.modifiers.any() {
                play = true;
            }
        });
        play && !egui::Popup::is_any_open(ctx) && self.task.is_none() && self.dialogs.is_empty() && self.folder_rx.is_none()
    }
}

use egui::Widget as _;

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.first_frames(&ctx);
        self.poll(&ctx);
        let enter = self.keys(&ctx);
        let nav_w = {
            let widest = PAGES.iter().map(|p| ctx.fonts_mut(|f| f.layout_no_wrap(self.t(p.1).to_owned(), head_font(12.5), c::TEXT).size().x)).fold(0.0, f32::max);
            (12.0 + 44.0 + widest + 24.0).max(224.0)
        };
        // The side bar the window's full height (the mark at its top, the pages, the supporters),
        // then the footer (the status and PLAY) under the page.
        egui::Panel::left("nav").exact_size(nav_w).resizable(false).frame(egui::Frame::new().fill(c::BASE)).show(ui, |ui| self.nav(ui));
        egui::Panel::bottom("footer").exact_size(76.0).frame(egui::Frame::new().fill(c::BASE)).show(ui, |ui| self.footer(ui, &ctx, 0.0));
        // The page on a rounded panel of its own, lifted off the window's ground.
        egui::CentralPanel::default().frame(egui::Frame::new().fill(c::BASE).inner_margin(egui::Margin { left: 0, right: 12, top: 12, bottom: 0 })).show(ui, |ui| {
            egui::Frame::new().fill(c::PAGE).corner_radius(CornerRadius::same(14)).inner_margin(egui::Margin { left: 36, right: 14, top: 26, bottom: 6 }).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 22, top: 0, bottom: 20 }).show(ui, |ui| {
                    ui.set_width((ui.available_width()).max(360.0));
                    let id = PAGES[self.page].0;
                    if self.show_modified {
                        self.page_modified(ui);
                    } else {
                        if id != "home" {
                            let title = self.t(PAGES[self.page].1);
                            let sub = self.t(&format!("sub_{id}"));
                            egui::Sides::new().shrink_left().spacing(16.0).show(
                                ui,
                                |ui| page_title(ui, title, sub),
                                |ui| self.modified_pill(ui),
                            );
                        }
                        match self.page {
                            0 => self.page_home(ui),
                            1 => self.page_graphics(ui),
                            2 => self.page_controls(ui),
                            3 => self.page_game_mods(ui),
                            _ => self.page_support(ui),
                        }
                    }
                });
            });
            });
        });
        self.s.set("last_tab", PAGES[self.page].0);
        // The mods folders read again when the Mods page is next shown.
        if PAGES[self.page].0 != "game_mods" {
            self.mods_view = None;
        }
        if enter && self.root.layer.is_some() {
            self.play(&ctx, 0);
        }
        if let Some(then) = self.show_dialog(&ctx) {
            self.run(then, &ctx);
            ctx.request_repaint();
        }
        if self.s != self.saved {
            self.save_choices();
        }
    }
}
