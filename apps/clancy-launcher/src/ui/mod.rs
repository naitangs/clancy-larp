//! The window: the side bar (the name, the version, the pages, Settings' gear, the supporters), the
//! page, some with sub-tabs ([`parts_of`]), the footer (the status, PLAY), and the work behind them (the update check, the downloads, the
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
use crate::{bench, cachesize, caps, pagefile, modstore, neural, clean, controls, keymap, nativekeys, deps, dlssint8, donors, engine, mods, optiscaler, options, play, preload, saveimport, services, transfer};

mod art;
mod brand;
mod theme;
mod widgets;
mod frame;
mod page_game;
mod page_display;
mod page_quality;
mod page_performance;
mod page_bench;
mod key_board;
mod page_controls;
mod page_options;
mod page_saves;
mod page_mods;
mod page_modstore;
mod page_support;
mod page_settings;
mod page_supporters;
mod pages;
mod search;
mod share;

use theme::*;
pub use theme::{fonts, style, window_icon};
use search::Search;
use search::changed::ChangedView;
use widgets::*;

/// The pages: id, text key, glyph. The side bar has a row for the first [`NAV`]; Settings is opened
/// by its gear, the supporters by their card.
const PAGES: [(&str, &str, char); 9] = [
    ("home", "tab_home", '\u{E80F}'),
    ("graphics", "tab_graphics", '\u{E7F4}'),
    ("performance", "tab_performance", '\u{EC4A}'),
    ("controls", "tab_controls", '\u{E962}'),
    ("saves", "tab_saves", '\u{E74E}'),
    ("game_mods", "tab_game_mods", '\u{E7FC}'),
    ("support", "tab_support", '\u{E90F}'),
    ("settings", "tab_settings", '\u{E713}'),
    ("supporters", "tab_supporters", '\u{EB51}'),
];

/// How many of [`PAGES`], from the first, have a row on the side bar.
const NAV: usize = 7;

/// The pages' places in [`PAGES`].
const HOME: usize = 0;
const GRAPHICS: usize = 1;
const PERFORMANCE: usize = 2;
const CONTROLS: usize = 3;
const SAVES: usize = 4;
const MODS: usize = 5;
const SUPPORT: usize = 6;
const SETTINGS: usize = 7;
const SUPPORTERS: usize = 8;

/// The sub-tabs of Graphics, then of Controls, in the order of [`parts_of`].
const PART_IMAGE: usize = 0;
const PART_UPSCALING: usize = 1;
const PART_QUALITY: usize = 2;
const PART_MORE: usize = 3;
const PART_GENERAL: usize = 0;
const PART_KEYS: usize = 1;
const PART_GAMEPAD: usize = 2;
const PART_INSTALLED: usize = 0;
const PART_CATALOG: usize = 1;
const PART_EXTRAS: usize = 2;
const PART_SETTINGS_LAUNCHER: usize = 0;
const PART_SETTINGS_GAME: usize = 1;

/// The names (text keys) of a page's sub-tabs, in order; none for a page without.
fn parts_of(page: usize) -> &'static [&'static str] {
    match page {
        GRAPHICS => &["part_image", "part_upscaling", "part_quality", "part_f10"],
        CONTROLS => &["part_general", "part_keys", "part_gamepad"],
        MODS => &["part_installed", "part_catalog", "part_extras"],
        SETTINGS => &["grp_launcher", "grp_game"],
        _ => &[],
    }
}

enum Check {
    Idle,
    /// A look under way: its answer, whether the player asked for it (the button, the test
    /// channel's switch) or the launcher did by itself (the start, the clock, the window's
    /// return), and what the pages showed before it.
    Checking {
        rx: Receiver<Result<Option<Release>, String>>,
        asked: bool,
        before: Box<Check>,
    },
    Latest,
    New(Release),
    Failed(String),
    Dev,
}

impl Check {
    /// The newer version known, also while a look for a still newer one is under way: the pages
    /// keep it (the dots, the block, Home's card, Settings' buttons) until that look answers.
    fn release(&self) -> Option<&Release> {
        match self {
            Check::New(r) => Some(r),
            Check::Checking { before, .. } => before.release(),
            _ => None,
        }
    }
}

/// What the pages show once a look has failed. A newer version known stays, whoever asked: a look
/// that could not reach GitHub says nothing against it. Else the player's look says it failed; a look of
/// the launcher's own is not worth a word (an offline PC at every start), and what was shown stays.
fn after_failed_look(asked: bool, before: Check, error: String) -> Check {
    match before {
        Check::New(_) => before,
        _ if asked => Check::Failed(error),
        _ => before,
    }
}

enum Work {
    Deps(Vec<deps::Set>),
    Update(Release),
    /// A clean install of this release (an older one, or the one here again), this version's
    /// files moved to the backup folder given ([`clean`]).
    Clean(Release, PathBuf),
    /// The shader cache's contents moved from the first folder into the second.
    MoveCache(PathBuf, PathBuf),
    /// OptiScaler (or MFG Unlocker) installed in `bin`; NVIDIA Streamline fetched first (`true`).
    OptiScaler(optiscaler::Part, bool),
    /// The DLSS INT8 package downloaded and installed beside `clancy.exe`; NVIDIA Streamline fetched
    /// first (`true`), for its frame generation.
    DlssInt8(bool),
    /// The DLSS INT8 package taken out (its switch turned off on Graphics).
    DlssInt8Off,
    /// The native keyboard and mouse controls set up in the game's folder (`true`) or taken out;
    /// the second: set up by themselves (said only if it failed).
    NativeKeys(bool, bool),
    /// A save of another console looked at (`false`), or brought into the game's saves (`true`)
    /// ([`saveimport`]).
    ConsoleSave(PathBuf, bool),
    /// Mods of the catalogue or custom-linked forges installed together:
    /// `(entry, use_latest, allow_untracked)`.
    ModInstall(Vec<(modstore::Entry, bool, bool)>),
    /// A local mod package or library (`.zip`, `.dll`, `.asi`) imported into `mods\`, with
    /// optional `(catalog_id, catalog_repo)` to auto-link it to the catalog.
    ModInstallLocal(PathBuf, Option<String>, Option<(String, String)>),
    /// Mods of the catalogue taken out (their ids: VISE with the mods on it).
    ModRemove(Vec<String>),
    /// Loose managed mods organized into `mods\packages\<id>\`.
    ModOrganize,
    /// Neural rendering made ready ([`neural::prepare`]): its runtime, then its model from NVIDIA's
    /// file picked by the player, or found in the games here.
    Neural(Option<PathBuf>),
    /// Neural rendering's files taken out (`bin\nr`).
    NeuralRemove,
}

struct Task {
    work: Work,
    progress: Progress,
    done: Receiver<Result<Vec<String>, String>>,
}

/// What an answer leads to.
enum Then {
    Nothing,
    /// The DLLs PLAY lacked, from its question: once here, playing is offered (never started by itself).
    DepsForPlay(Vec<deps::Set>),
    /// The saves of a folder beside, copied in (`Some`) or declined.
    Saves(Option<PathBuf>),
    /// The saves of a folder chosen on the Saves page (a [`play::saves_source`]) put in place
    /// of these, which are backed up first.
    ImportSaves(PathBuf),
    /// A save of another console, looked at and wanted ([`App::console_save`]).
    ConsoleSave(PathBuf),
    /// Mods of the catalogue or linked forge installed, the player having been told what they are.
    ModInstall(Vec<(modstore::Entry, bool, bool)>),
    /// A local mod package or library imported after preview confirmation.
    ModInstallLocal(PathBuf, Option<String>, Option<(String, String)>),
    /// Mods of the catalogue taken out, the player having been told which (VISE and those on it).
    ModRemove(Vec<String>),
    /// Loose managed mods moved into `mods\packages\<id>\`.
    ModOrganize,
    /// Open `logs\mod-install.log` (or the `logs\` folder if absent).
    OpenModLog,
    /// Neural rendering made ready, the player having been told what it is (NVIDIA's file picked).
    Neural(Option<PathBuf>),
    /// Neural rendering's files taken out.
    NeuralRemove,
    /// NVIDIA's file picked by the player (none was found in the games here).
    NeuralPick,
    /// Neural rendering's row turned back off (its question declined).
    NeuralOff,
    /// The title's data copied from the folder used before into the one chosen for it, which
    /// has none (the Saves page's data folder).
    CopyData(PathBuf, PathBuf),
    /// The last crash, reported (its crash and its time as shown).
    Report(services::Crash, String),
    /// The suggestion's changes, applied: the launcher's, then the game's own options.
    Reco(Vec<(&'static str, String)>, Vec<(&'static str, String)>),
    /// A Graphics profile: the launcher's changes, and the game's own options.
    Profile(Vec<(&'static str, String)>, Vec<(&'static str, String)>),
    /// PLAY again from its check number `n` (see [`App::play`]).
    Play(u8),
    /// PLAY's question before its first preparation of the shaders: prepared, then the game.
    PrepareAndPlay,
    /// The same question: the game without them (offered again at the next PLAY).
    PlayUnprepared,
    /// This folder's game left running (`pids`), ended; then PLAY goes on.
    EndGame(Vec<u32>),
    /// This folder's running game (`pids`) ended, from the End game button.
    EndOnly(Vec<u32>),
    /// NVIDIA's shader heap: its file shown (true) or declined; then PLAY goes on.
    NvHeap(bool),
    Update(Release),
    /// A clean install of this release, into the backup folder named in the question.
    Clean(Release, PathBuf),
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
    /// Every game option (F10) back to its default (Settings).
    ResetGame,
    /// The changes of an import of settings applied ([`share`]).
    ImportSettings(share::Import),
    /// The new launcher opened, this one closed (after an update).
    Relaunch,
    /// The clean install or update cancelled before its swap (its download's folder deleted), and
    /// the window closed.
    CancelClose,
    /// The window closed in the middle of a swap (the next start puts the folder right).
    ForceClose,
    /// The page file to set, said with its drive and sizes first ([`pagefile`]).
    PageFile,
    /// That page file written by Windows' `reg.exe` run as Administrator, then read back.
    PageFileApply(pagefile::Plan),
    /// Windows' Performance Options opened (its Advanced tab has the page file).
    VirtualMemory,
    /// OptiScaler (or MFG Unlocker) downloaded and installed (Graphics).
    OptiScaler(optiscaler::Part),
    /// The DLSS INT8 package downloaded and installed (Graphics, after its question).
    DlssInt8,
    /// Clancy's keys: this layout (Classic, Modern) in use, every key replaced by its own.
    KeysProfile(String),
    /// Clancy's keys: every action back to the keys of its layout.
    KeysResetAll,
}

/// A question or a note, shown in the launcher's own window. Not Windows' message box:
/// called inside a frame, its box never showed (it waits for an idle queue the window's paint
/// never leaves) while it held the window, so that nothing took a click.
struct Dialog {
    text: String,
    /// What is technical about it, small under the text (none: empty).
    detail: String,
    kind: Kind,
    ask: Ask,
    yes: Then,
    no: Then,
    /// Lines with a box each, shown where [`PICKS`] stands in `text` (1.9): the changes of a
    /// suggestion or a profile, an unticked one left as it is. Empty: a plain question.
    picks: Vec<(String, bool)>,
    /// A question that Enter does not say yes to ([`App::ask_careful`]): its No has the keyboard at
    /// first, Enter and Esc answer no, and the arrows and Page keys scroll its detail.
    careful: bool,
    /// The keyboard was given to its No (once, as it was shown).
    focused: bool,
    /// How far its detail is scrolled (a careful one keeps it, for the keys).
    scroll: f32,
    /// Its Yes and No in words of their own (none: Yes and No); with them, Escape answers neither.
    labels: Option<(&'static str, &'static str)>,
}

/// Where a dialog's boxes go in its text.
const PICKS: &str = "\u{1}";

/// The suggestion for this PC against the choices now: a line a change (the launcher's, then
/// the game's own options), the PC as named in the question, and its notes (a card under 10 GB,
/// little RAM), each a paragraph of its own with the blank line after it.
struct Reco {
    lines: Vec<String>,
    changes: Vec<(&'static str, String)>,
    game: Vec<(&'static str, String)>,
    pc: String,
    notes: String,
}

/// Whether a launcher choice is already `want`: the frame rate by the cap it comes to (`default` is
/// the game's own, 30: a 30 chosen is the same).
fn same_choice(key: &str, now: &str, want: &str) -> bool {
    now == want || (key == "frame_rate" && play::frame_rate(now) == play::frame_rate(want))
}

/// An FSR mode's words for Intel's upscaler in the same mode, said to be experimental: "FSR
/// Quality (67%)" is "XeSS Quality (67%, experimental)".
fn xess_label(fsr: &str, experimental: &str) -> String {
    let named = fsr.replacen("FSR", "XeSS", 1);
    if let Some(open) = named.strip_suffix(')') {
        format!("{open}, {experimental})")
    } else if let Some(open) = named.strip_suffix('）') {
        format!("{open}，{experimental}）")
    } else {
        format!("{named} ({experimental})")
    }
}

/// The changes `ours` (the launcher's) then `game` (the game's own) that `keep` leaves ticked:
/// the boxes stand in that order.
/// A first start (no suggestion seen) on an NVIDIA card with the upscaler still the default,
/// FSR's anti-aliasing at native size: the card maker's own in its place, DLAA on an RTX, the
/// game's own on another. FSR is never left on an NVIDIA card by the launcher itself.
fn first_upscaler(s: &mut Settings, gpu: &str) {
    if s.get("reco_version").is_empty() && Some(s.get("upscaler")) == crate::settings::default_of("upscaler") && gpu.to_ascii_uppercase().contains("NVIDIA") {
        s.set("upscaler", system::card_upscaler(gpu, "native"));
    }
}

fn picked<A, B>(ours: Vec<A>, game: Vec<B>, keep: &[bool]) -> (Vec<A>, Vec<B>) {
    let n = ours.len();
    let ours = ours.into_iter().enumerate().filter(|(i, _)| keep.get(*i).copied().unwrap_or(true)).map(|(_, x)| x).collect();
    let game = game.into_iter().enumerate().filter(|(i, _)| keep.get(n + *i).copied().unwrap_or(true)).map(|(_, x)| x).collect();
    (ours, game)
}

/// A clean install's failure in the player's words: `words` are the texts of a source tree, a
/// running game, a launcher in the game's folder, a link, too little room, files left in the
/// backup, a folder put back as it was, a folder kept that mixes with Clancy's files, and another
/// clean install under way (taken before the thread, which has no window).
fn clean_words(f: clean::Failure, words: [&str; 9]) -> String {
    let [dev, game, in_game, link, space, stranded, undone, keep, busy] = words;
    match f {
        clean::Failure::Refused(clean::Refusal::Keep(p)) => fmt(keep, &[&p.display().to_string()]),
        clean::Failure::Refused(clean::Refusal::Busy) => busy.to_owned(),
        clean::Failure::Refused(clean::Refusal::NotPackaged) => dev.to_owned(),
        clean::Failure::Refused(clean::Refusal::GameRunning) => game.to_owned(),
        clean::Failure::Refused(clean::Refusal::GameFolder) => in_game.to_owned(),
        clean::Failure::Refused(clean::Refusal::Path(p)) => fmt(link, &[&p.display().to_string()]),
        clean::Failure::Refused(clean::Refusal::Space(bytes, at)) => fmt(space, &[&(bytes.div_ceil(1 << 20)).to_string(), &at.display().to_string()]),
        clean::Failure::Undone(e) => format!("{e}\n\n{undone}"),
        clean::Failure::Stranded(e, backup) => fmt(stranded, &[&e, &backup.display().to_string()]),
        clean::Failure::Cancelled => undone.to_owned(),
    }
}

pub struct App {
    root: Root,
    lang: Lang,
    s: Settings,
    saved: Settings,
    has_nvidia: bool,
    hw: Option<Hardware>,
    hw_rx: Option<Receiver<Hardware>>,
    page: usize,
    /// Each page's sub-tab ([`parts_of`]), as it was left while the launcher is open.
    subs: [usize; PAGES.len()],
    frames: u32,
    check: Check,
    /// When the last look for a newer version ended, whatever it found (or that it failed): the
    /// open launcher looks again from it ([`update::Recheck`]).
    checked: Option<std::time::Instant>,
    /// When the last look that got an answer ended: what Settings says "checked ... ago" of.
    looked: Option<std::time::Instant>,
    /// The window had the keyboard's focus at the last frame (its return to the front starts a look).
    focused: bool,
    task: Option<Task>,
    lang_arg: Option<String>,
    /// The questions and notes waiting, the first one shown.
    dialogs: VecDeque<Dialog>,
    /// The folder picker's answer, while it is open (on a thread of its own).
    /// A folder dialog's answer, and the setting it is for (`game_dir`, `cache_dir`).
    folder_rx: Option<(Receiver<Option<PathBuf>>, &'static str)>,
    /// The file dialog of Settings' export and import, while it is open (it reads a file it was given for an
    /// import on its own thread too), and what it came back with.
    settings_rx: Option<Receiver<Option<share::Picked>>>,
    /// The monitors as Windows lists them, asked again after a few seconds ([`App::displays_now`]).
    displays: std::cell::RefCell<Option<(std::time::Instant, Vec<system::Display>)>>,
    /// When the power state was last read, and why Windows holds the PC back (`power_r_*`).
    power: (Option<std::time::Instant>, Option<&'static str>),
    /// When RivaTuner was last looked for, and whether it runs beside OptiScaler's frame generation.
    rtss: (Option<std::time::Instant>, bool),
    /// The mods' list and what is installed for frame generation, read when a page that shows them
    /// (Mods, Graphics' upscaling) is shown (again after a change or Refresh).
    mods_view: Option<ModsView>,
    /// The page file's Administrator run (`reg.exe`), how it ended.
    pagefile_rx: Option<Receiver<pagefile::Outcome>>,
    /// DLSS INT8 asked for (the suggestion) while its files were being checked, and since when: turned
    /// on once they are ([`App::poll_int8_on`]).
    int8_pending: Option<std::time::Instant>,
    /// The new version's zip size being asked for its clean update's question.
    clean_size_rx: Option<Receiver<(Release, u64)>>,
    /// Neural rendering's files here (read on a thread), that read under way, and its row to be turned
    /// back off (its question declined).
    neural: (Option<neural::State>, Option<Receiver<neural::State>>, bool),
    /// NVIDIA's file being picked by the player.
    neural_pick_rx: Option<Receiver<Option<PathBuf>>>,
    /// A local mod file being picked by the player (`target_id` when updating an existing local mod).
    mod_pick_rx: Option<Receiver<Option<(PathBuf, Option<String>)>>>,
    /// A local mod package being inspected off the window thread before showing the preview dialog.
    mod_inspect_rx: Option<Receiver<Result<modstore::LocalPreview, String>>>,
    /// The Mods page's catalogue of the community's mods.
    mcat: page_modstore::ModStoreView,
    /// The Mods page was opened this session (its first opening chose its sub-tab).
    mods_opened: bool,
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
    /// What the last game's `play.log` said of Intel's upscaler, and when it was read and the
    /// log's time then: read again when the log changed, at most every ten seconds.
    xess_seen: Option<(std::time::Instant, Option<std::time::SystemTime>, Option<services::XessSeen>)>,
    /// The Performance page's benchmark: a run under way, and the last one's outcome.
    bench: page_bench::BenchView,
    /// The supporters' running line of the side bar (empty: none to show), and the list being
    /// fetched (on a thread of its own, once, beside the update check).
    donors: (Vec<donors::Donor>, Option<Receiver<Vec<donors::Donor>>>),
    /// The game started to prepare its shaders (Performance, Home, or PLAY), while it runs.
    preparing: Option<Preparing>,
    native: NativeView,
    /// What PLAY knows of the shaders to prepare ([`preload`]).
    prep: PrepView,
    /// The native keyboard and mouse controls were set up once by themselves this session (or
    /// tried): not again until the player asks.
    keys_tried: bool,
    /// The shader caches' sizes (Performance), and the thread measuring them.
    cache_sizes: Option<cachesize::Sizes>,
    cache_sizes_rx: Option<Receiver<cachesize::Sizes>>,
    /// Removing the old pipeline folders was offered this session.
    old_offered: bool,
    /// The key editor waiting for a key for this function of `keymap::FUNCTIONS`, and whether
    /// every key was up since (so the click that started it is not taken).
    key_wait: Option<(usize, bool)>,
    /// What the key editor's last change did.
    key_note: String,
    /// Live playtime tracker sharing `data\<title_id>\playtime.txt` with the game.
    playtime: crate::playtime::Tracker,
    show_playtime_history: bool,
    /// Cached preview textures for the controller visual style card grid.
    ctrl_art: crate::controller_art::Cache,
    /// Home's "View all checks" modal.
    home_checks_open: bool,
    /// The suggestion for this PC waiting on Home's block (D1: offered there, not asked at the
    /// start): how many of its lines would change something.
    reco_offer: Option<usize>,
    /// A new folder's first PLAY held for the PC to be read (for its suggestion), since when.
    reco_wait: Option<std::time::Instant>,
    /// That wait gave up this session (the PC not read in time): PLAY goes on without it.
    reco_wait_over: bool,
    /// The DLLs being fetched were PLAY's: playing is offered once they are here.
    play_after_deps: bool,
    /// Virtual memory, looked at every few seconds (`poll`): when, the check's words, whether PLAY is
    /// refused and how much Windows can commit (GB), and whether a page file set here waits for a restart.
    memory: (Option<std::time::Instant>, Option<(String, bool, f64)>, bool),
    /// What was found at the start (saves in another folder, the last crash): cards on Home, not
    /// questions before the window is seen.
    notices: Vec<Notice>,
    /// Home's Status group open, and to be scrolled to once (the footer's "Missing" clicked).
    status_open: bool,
    status_scroll: bool,
    /// The frame rate's "Other" chosen: its number field shown, whatever the number.
    rate_other: bool,
    /// The page and the sub-tab of this visit, and the notes shown in a box on it because it is their
    /// first (kept in `notes_seen` at once, still boxed until the page is left).
    visit: ((usize, usize), Vec<&'static str>),
    /// The search box (Ctrl+K): its words, its results, what it gives the keyboard back to.
    search: Search,
    /// The options changed from their default, kept as a list (the side bar's "Changed (N)"), and
    /// whether its panel is open.
    changed: ChangedView,
    /// Downloads and installs that a choice asked for (an import, the list of changed options) while
    /// another was under way: the window runs one task at a time, these start in their turn.
    queued: VecDeque<Work>,
    /// Settings' list of the published versions.
    versions: VersionsView,
    /// The clean install's or the update's control (cancel, swap begun) and its download's folder,
    /// while it works; the window's close let through (asked and confirmed); the closes asked for
    /// during the swap.
    control: Option<(clean::Control, PathBuf)>,
    closing: bool,
    close_tries: u32,
    /// The close asked for during an update's copy: the window closes once it is done.
    close_after: bool,
    /// What this folder's `clancy.exe` says it can do (`None` until it has answered), why it did not
    /// answer at all (it did not start, or not end in time: no word on what it can do), and the
    /// answer being asked for (at the start, again after an update or a clean install, or a retry).
    caps: Option<caps::Caps>,
    caps_error: Option<String>,
    caps_rx: Option<Receiver<Result<caps::Caps, String>>>,
    /// Said this session that the weather fix is off without the title's id.
    weather_said: bool,
    /// The Controls page's Clancy's keys.
    keys: KeysView,
    /// PLAY waits for the DLSS INT8 package's files to be checked off the window's thread ([`dlssint8::warm`]).
    int8_wait: bool,
}

/// Clancy's keys as last read: the catalogue (shared, not copied at each frame), or why not.
type KeysRead = Result<std::rc::Rc<controls::Catalog>, Vec<controls::ControlError>>;

/// A read of Clancy's keys: the catalogue, or what `clancy.exe` said was wrong.
type KeysAnswer = Result<controls::Catalog, Vec<controls::ControlError>>;

/// The Controls page's Clancy's keys ([`controls`]): the catalogue of a language as `clancy.exe`
/// gave it (or why not), the read and the write under way (on threads of their own), the action
/// waiting for a key, and what the last change said.
#[derive(Default)]
struct KeysView {
    /// Kept behind an `Rc`: each frame takes it as it draws, without copying it.
    cat: Option<(Lang, KeysRead)>,
    rx: Option<(Lang, Receiver<KeysAnswer>)>,
    /// A read again was asked for while one was under way: it is started once that one ends.
    again_after: bool,
    /// The key of the drawing the list is kept to ([`key_board`]).
    shown: Option<usize>,
    /// A modifier pressed while waiting for a key, taken only at its release ([`controls::capture`]).
    pending: Option<egui::Key>,
    /// The data folder and the game folder the catalogue was read for: read again where they change.
    place: Option<(PathBuf, String)>,
    /// A write under way, and the layout before it (a change to Custom is said).
    write: Option<(Receiver<controls::Outcome>, String)>,
    /// The action waiting for a key, and whether every key and button was let go since (so that
    /// the click that started it is not taken).
    wait: Option<(String, bool)>,
    /// What the last change said, and whether it is a warning.
    note: Option<(String, bool)>,
    /// The game ran (F10 may have changed the keys): read again once it has left.
    stale: bool,
    /// The writes asked for, kept in place of running clancy.exe (the tests').
    #[cfg(test)]
    sent: Vec<controls::Edit>,
}

/// What mends a row that is off: the link after its reason, or a Home block's button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fix {
    /// These DLLs fetched (Home's status row's Get it).
    Get(deps::Set),
    /// The game folder picked.
    Browse,
    /// The page file set (its drive and sizes said first).
    PageFile,
    /// Home's Status group, open.
    Home,
}

/// Why a row is off (a text key) and what mends it.
type Off = Option<(&'static str, Option<Fix>)>;

/// A status row's state: fine, worth a look, or in the way of the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dot {
    Good,
    Warn,
    Bad,
}

impl Dot {
    fn color(self) -> Color32 {
        match self {
            Dot::Good => c::GOOD,
            Dot::Warn => c::WARN,
            Dot::Bad => c::BAD,
        }
    }

    /// The word of its pill (a text key).
    fn pill(self) -> &'static str {
        match self {
            Dot::Good => "st_pill_ok",
            Dot::Warn => "st_pill_warn",
            Dot::Bad => "st_pill_bad",
        }
    }
}

/// A line of Home's status: its name (a text key), its state, what was found (the path or the
/// detail in its tip) and what mends it.
#[derive(Clone, Debug)]
struct StatusRow {
    key: &'static str,
    dot: Dot,
    value: String,
    tip: String,
    fix: Option<Fix>,
}

/// The DLLs a folder without the Agility SDK is offered at once (Home's block, PLAY): the SDK,
/// FSR, on an NVIDIA card DLSS, and Intel's XeSS last (its frame generation, on any card: the
/// owner's), each where it is not here yet. Fetched in this order ([`fetch_sets`]).
fn deps_bundle(agility: bool, fsr: bool, xess: bool, dlss_all: bool, nvidia: bool) -> Vec<deps::Set> {
    let mut sets = Vec::new();
    if !agility {
        sets.push(deps::Set::Agility);
    }
    if !fsr {
        sets.push(deps::Set::Fsr);
    }
    if nvidia && !dlss_all {
        sets.push(deps::Set::Dlss);
    }
    if !xess {
        sets.push(deps::Set::Xess);
    }
    sets
}

/// `sets` fetched in their order by `install`: the lines of what was done. The Agility SDK, without
/// which the game does not start, stops the rest where it fails (an error, with what was done before
/// it); another's failure (FSR, DLSS, XeSS) is said among the lines and the rest goes on, so PLAY
/// still has what it needs. Where none was fetched (one file asked, or every one failing) it is an
/// error: "downloaded and checked" is said only of something that was.
fn fetch_sets(sets: &[deps::Set], mut install: impl FnMut(deps::Set) -> anyhow::Result<Vec<String>>, told: impl Fn(anyhow::Error) -> String, not_fetched: &str) -> Result<Vec<String>, String> {
    let (mut lines, mut failed, mut got) = (Vec::new(), Vec::new(), false);
    for &set in sets {
        match install(set) {
            Ok(mut done) => {
                got = true;
                lines.append(&mut done);
            }
            Err(e) if set == deps::Set::Agility => {
                return Err(format!("{}{}", lines.iter().map(|l| format!("{l}\n")).collect::<String>(), told(e)));
            }
            Err(e) => {
                let said = told(e);
                lines.push(format!("{not_fetched} {said}"));
                failed.push(said);
            }
        }
    }
    if !got && !failed.is_empty() {
        return Err(failed.join("\n"));
    }
    Ok(lines)
}

/// What a new folder's first PLAY does about the suggestion ([`App::reco_on_first_play`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstReco {
    /// On with PLAY (applied, or not to be).
    Go,
    /// Held: the PC is still being read.
    Wait,
}

/// The longest a new folder's first PLAY waits for the PC to be read.
const RECO_WAIT_MOST: std::time::Duration = std::time::Duration::from_secs(15);

/// What DLSS INT8 asked for by the suggestion does while its files are checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Int8Wait {
    Wait,
    /// Checked: on, or its question.
    Go,
    /// The check ended with no answer, or [`INT8_WAIT_MOST`] went by: said, not turned on.
    GiveUp,
}

/// The longest the suggestion's DLSS INT8 waits for its files' check.
const INT8_WAIT_MOST: std::time::Duration = std::time::Duration::from_secs(60);

/// [`Int8Wait`] from whether the files are checked, whether their check still runs, and how long it
/// has been.
fn int8_wait(checked: bool, warming: bool, waited: std::time::Duration) -> Int8Wait {
    if checked {
        Int8Wait::Go
    } else if !warming || waited >= INT8_WAIT_MOST {
        Int8Wait::GiveUp
    } else {
        Int8Wait::Wait
    }
}

/// What PLAY waiting for DLSS INT8's files does at a look ([`App::poll`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Int8Next {
    Wait,
    /// Given up: Prepare shaders runs.
    Stop,
    /// This folder's game was started meanwhile: asked about, as PLAY does.
    Running,
    /// PLAY goes on from after the wait.
    Play,
}

/// `known`: the files' answer is there; `warming`: their check still runs; `preparing`: Prepare
/// shaders runs; `running`: this folder's game runs. Once the check has ended PLAY goes on, the
/// answer there or not (a file that could not be read: no package for this run, said in its log).
fn int8_next(known: bool, warming: bool, preparing: bool, running: bool) -> Int8Next {
    if preparing {
        Int8Next::Stop
    } else if !known && warming {
        Int8Next::Wait
    } else if running {
        Int8Next::Running
    } else {
        Int8Next::Play
    }
}

/// The game started to prepare the shaders, as the window looks at it (a stand-in in the tests).
trait Run {
    /// Its exit code once it has ended (`Some(None)`: ended without one); `None` while it runs.
    fn ended(&mut self) -> Option<Option<i32>>;
    /// Ended at once (Skip, or a stop not taken in time).
    fn end(&mut self);
}

impl Run for std::process::Child {
    fn ended(&mut self) -> Option<Option<i32>> {
        std::process::Child::try_wait(self).ok().flatten().map(|status| status.code())
    }

    fn end(&mut self) {
        let _ = std::process::Child::kill(self);
    }
}

/// A stop asked of the preparation (Skip) that it has not taken in this long: it is ended.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(20);

/// How long the look at the driver's files holds ([`App::driver_lost`]).
const DRIVER_LOOK: std::time::Duration = std::time::Duration::from_secs(10);

/// A preparation of the shaders under way.
struct Preparing {
    run: Box<dyn Run>,
    began: std::time::Instant,
    /// PLAY goes on once it has ended (it came from PLAY).
    then_play: bool,
    /// What it prepares for: `prepared_for` once it has ended well (not after a Skip it took).
    stamp: preload::Prepared,
    /// `clancy.exe` writes its progress and takes a stop ([`caps::PRELOAD_PROGRESS`]).
    told: bool,
    /// Where its files are (`logs\`).
    logs: PathBuf,
    /// The progress file's last change read, what it said, and the counts' speed.
    seen: Option<std::time::SystemTime>,
    progress: Option<preload::Progress>,
    rate: preload::Rate,
    /// Skip pressed, and when; and whether the process was ended.
    stop: Option<std::time::Instant>,
    ended: bool,
    /// The native engine made ready ([`engine::setup`]), not the shaders of the usual one.
    native: bool,
    /// Every pipeline of the native engine compiled ([`engine::compile`]).
    compiles: bool,
    /// That after a game, with nobody waiting: PLAY ends it and starts.
    behind: bool,
    /// Right after the engine was made ready: the bar says it is the second of two, each with a count of its own.
    second: bool,
}

/// What PLAY knows of the native engine.
#[derive(Default)]
struct NativeView {
    /// Given up for this PLAY: the usual engine instead.
    instead: bool,
    /// Its game, watched until it has opened, and since when.
    game: Option<(Box<dyn Run>, std::time::Instant)>,
    /// The game was ended from the launcher.
    ended_here: bool,
    /// The launcher closes once it has opened (`close_on_play`).
    close: bool,
    /// A game of it was started: what is left to compile is compiled once it is closed.
    after: bool,
    /// No game of this folder seen since.
    closed: Option<std::time::Instant>,
}

impl Preparing {
    fn new(run: Box<dyn Run>, then_play: bool, stamp: preload::Prepared, told: bool, logs: PathBuf) -> Preparing {
        Preparing { run, began: std::time::Instant::now(), then_play, stamp, told, logs, seen: None, progress: None, rate: preload::Rate::default(), stop: None, ended: false, native: false, compiles: false, behind: false, second: false }
    }

    /// The progress file read again where it changed (it is small; a file being rewritten that does
    /// not read whole is taken at the next change).
    fn read_progress(&mut self) {
        let path = self.logs.join(preload::PROGRESS_FILE);
        let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified()) else { return };
        if self.seen == Some(modified) {
            return;
        }
        self.seen = Some(modified);
        if let Some(p) = std::fs::read_to_string(&path).ok().as_deref().and_then(preload::parse_progress) {
            self.rate.note(self.began.elapsed(), p.made);
            self.progress = Some(p);
        }
    }

    /// The process ended (once).
    fn end(&mut self) {
        if !self.ended {
            self.ended = true;
            self.run.end();
        }
    }
}

impl PrepView {
    /// PLAY waits for `clancy.exe` (what it can do, or what the cache lacks): no second press.
    fn asking(&self) -> bool {
        self.caps_wait || self.status_rx.is_some()
    }
}

/// What PLAY knows of the shaders to prepare.
#[derive(Default)]
struct PrepView {
    /// The translator's shader key (`clancy.exe shader-key`), asked once on a thread of its own:
    /// `None` until it answered, empty inside where it has none.
    key: Option<String>,
    key_rx: Option<Receiver<Option<String>>>,
    /// `preload-status` asked for this PLAY (PLAY waits for it), and its answer (`None` inside: none).
    status_rx: Option<Receiver<Option<preload::Status>>>,
    /// Whether the driver lost the game's shaders, and when that was looked at ([`App::driver_lost`]).
    driver_lost: std::cell::Cell<Option<(std::time::Instant, bool)>>,
    status: Option<Option<preload::Status>>,
    /// PLAY waits for what this `clancy.exe` can do ([`App::load_caps`]).
    caps_wait: bool,
    /// This PLAY went past the preparation (declined, skipped, failed or done): not offered again
    /// before the next press of PLAY.
    passed: bool,
    /// The tests' stand-ins: each preparation started, and the games started, in place of clancy.exe.
    #[cfg(test)]
    runs: Vec<tests::FakeRun>,
    #[cfg(test)]
    games: u32,
    /// Whether the last of them had what settings.ini says of the weather fix.
    #[cfg(test)]
    weather: bool,
}

/// The first of what PLAY needs that is missing (its status row's key), as the footer names it:
/// the layer, the Agility SDK, the game's folder.
fn first_missing(layer: bool, game: bool, memory: bool, agility: bool) -> Option<&'static str> {
    // PLAY's own order: the layer, the game's folder, virtual memory, then the files it fetches.
    if !layer {
        Some("st_layer")
    } else if !game {
        Some("st_game")
    } else if !memory {
        Some("st_memory")
    } else if !agility {
        Some("st_agility")
    } else {
        None
    }
}

/// What was found at the start, a card on Home with its two answers.
enum Notice {
    /// Saves in another Clancy folder beside this one: its words and that folder.
    Saves(String, PathBuf),
    /// The game closed with an error last time: its words, the crash and when.
    Crash(String, services::Crash, String),
    /// The cap of 60 put back to the default, 30 ([`play::rate_back_once`]): Graphics raises it.
    Rate,
}

/// Enter pressed (no modifier) for PLAY: not while egui has a widget in the keyboard's focus
/// (a text field being typed in, whose Enter ends the typing; a control reached by Tab, which
/// Enter presses).
fn enter_plays(ctx: &egui::Context) -> bool {
    // A fresh press only: an Enter held on after it chose a search result (or a folder) repeats,
    // and a repeat must not start the game.
    let pressed = |i: &egui::InputState| {
        i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, .. }))
    };
    ctx.input(|i| pressed(i) && !i.modifiers.any()) && !ctx.egui_wants_keyboard_input()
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

/// Settings' "Other versions": open or not, the published versions read (and when: kept
/// [`update::LIST_FRESH`]), the read under way, what it failed with, and a version asked for
/// before the list came (the card's "Back to").
#[derive(Default)]
struct VersionsView {
    open: bool,
    list: Option<(std::time::Instant, Vec<update::Listed>)>,
    rx: Option<Receiver<Result<Vec<update::Listed>, String>>>,
    error: Option<String>,
    want: Option<String>,
}

/// What the pages show of the mods folders and of the frame generation tools.
#[derive(Clone, Default)]
struct ModsView {
    dirs: Vec<PathBuf>,
    list: Vec<mods::Mod>,
    /// The mods the last game's `play.log` says did not load.
    failures: Vec<mods::Failure>,
    /// The files each mod of the catalogue put at the top of the mods folder (paths).
    installed: Vec<Vec<PathBuf>>,
    /// OptiScaler in `bin`, as the launcher installed it.
    opti: optiscaler::State,
    /// The DLSS INT8 package beside `clancy.exe`.
    int8: dlssint8::State,
}

impl App {
    pub fn new(root: Root, lang_arg: Option<String>, page_arg: Option<usize>) -> App {
        let layer = root.layer.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(system::hardware(layer.as_ref()));
        });
        let mut app = App::with(root, lang_arg, page_arg, Some(rx), system::has_nvidia());
        app.take_f10_changes();
        app.load_caps();
        app.load_shader_key();
        // Opened on Mods (its last page, or asked): its sub-tab chosen as a first opening chooses it.
        if app.page == MODS {
            app.first_mods_tab();
        }
        app
    }

    /// The translator's shader key ([`play::shader_key`]), asked on a thread of its own: what the
    /// shaders are prepared for ([`preload::Prepared`]) before the first PLAY of a version sets
    /// `shaders_seen`.
    fn load_shader_key(&mut self) {
        // The tests' clancy.exe is an empty file: never run.
        if cfg!(test) {
            return;
        }
        let Some(layer) = self.root.layer.clone() else { return };
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(play::shader_key(&layer).map(|k| k.version));
        });
        self.prep.key_rx = Some(rx);
    }

    /// The window's state for `root`, the hardware coming from `hw_rx`.
    fn with(mut root: Root, lang_arg: Option<String>, page_arg: Option<usize>, hw_rx: Option<Receiver<Hardware>>, has_nvidia: bool) -> App {
        let mut s = Settings::load(&root.ini());
        root.with_data(s.get("data_dir"));
        play::weather_version_once(&mut s, root.layer.as_ref(), &root.ini());
        play::distances_back_once(&mut s, root.layer.as_ref(), &root.ini());
        play::effects_back_once(&mut s, root.layer.as_ref(), &root.ini());
        let rate_back = play::rate_back_once(&mut s, root.layer.as_ref(), &root.ini());
        play::store_on_once(&mut s, &root.ini());
        let lang = Self::lang_of(lang_arg.as_deref().unwrap_or(s.get("ui_language")));
        let last = s.get("last_tab");
        let last = pages::page_of_old(last).unwrap_or(last);
        let page = page_arg.filter(|&p| p < PAGES.len()).unwrap_or_else(|| PAGES.iter().position(|p| p.0 == last).unwrap_or(0));
        let check = if !root.packaged { Check::Dev } else { Check::Idle };
        App {
            saved: s.clone(),
            s,
            lang,
            has_nvidia,
            hw: None,
            hw_rx,
            page,
            subs: [0; PAGES.len()],
            frames: 0,
            check,
            checked: None,
            looked: None,
            focused: true,
            task: None,
            lang_arg,
            dialogs: VecDeque::new(),
            folder_rx: None,
            settings_rx: None,
            displays: std::cell::RefCell::new(None),
            power: (None, None),
            rtss: (None, false),
            mods_view: None,
            pagefile_rx: None,
            int8_pending: None,
            clean_size_rx: None,
            neural: (None, None, false),
            neural_pick_rx: None,
            mod_pick_rx: None,
            mod_inspect_rx: None,
            mcat: page_modstore::ModStoreView::default(),
            mods_opened: false,
            opts: OptionsView::default(),
            running: (None, Vec::new()),
            tdr: (None, None),
            last_crash: None,
            xess_seen: None,
            bench: page_bench::BenchView::default(),
            donors: (Vec::new(), None),
            preparing: None,
            native: NativeView::default(),
            prep: PrepView::default(),
            keys_tried: false,
            cache_sizes: None,
            cache_sizes_rx: None,
            old_offered: false,
            key_wait: None,
            key_note: String::new(),
            playtime: crate::playtime::Tracker::default(),
            show_playtime_history: false,
            ctrl_art: crate::controller_art::Cache::default(),
            home_checks_open: false,
            reco_offer: None,
            reco_wait: None,
            reco_wait_over: false,
            play_after_deps: false,
            memory: (None, None, false),
            notices: if rate_back { vec![Notice::Rate] } else { Vec::new() },
            status_open: false,
            status_scroll: false,
            rate_other: false,
            visit: ((page, 0), Vec::new()),
            search: Search::default(),
            changed: ChangedView::default(),
            queued: VecDeque::new(),
            versions: VersionsView::default(),
            control: None,
            closing: false,
            close_tries: 0,
            close_after: false,
            caps: None,
            caps_error: None,
            caps_rx: None,
            keys: KeysView::default(),
            int8_wait: false,
            weather_said: false,
            root,
        }
    }

    /// What this folder's `clancy.exe` can do, asked on a thread of its own (with the game's
    /// environment); the window goes on meanwhile, every section that needs it hidden.
    pub(super) fn load_caps(&mut self) {
        let Some(layer) = self.root.layer.clone() else { return };
        if self.caps_rx.is_some() {
            return;
        }
        let env = play::helper_environment(&self.s, &layer);
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(caps::load(&layer, &env));
        });
        self.caps_rx = Some(rx);
    }

    /// Whether this folder's `clancy.exe` has `name` (version 1 or newer); not while it has not said.
    pub(super) fn has_cap_at(&self, name: &str, version: u32) -> bool {
        self.caps.as_ref().is_some_and(|c| c.has(name, version))
    }

    pub(super) fn has_cap(&self, name: &str) -> bool {
        self.caps.as_ref().is_some_and(|c| c.has(name, 1))
    }

    /// Whether DLSS INT8 is offered here: this folder's `clancy.exe` loads it, and by the card the
    /// game runs on ([`dlssint8::offer`]); hidden until both are known.
    pub(super) fn int8_offer(&self) -> dlssint8::Offer {
        match &self.hw {
            Some(hw) if self.has_cap(caps::DLSS_INT8) && !self.native_wanted() => dlssint8::offer(&hw.gpu),
            _ => dlssint8::Offer::Hidden,
        }
    }

    /// Whether the DLSS INT8 package makes the generated frames: offered, on, its frame generation
    /// chosen (MFG Unlocker is then not used).
    /// What PLAY gives DLSS INT8 ([`dlssint8::Gate`]): the card read, `clancy.exe`'s word, and
    /// whether its files were checked (from what was read: no file is read here).
    fn int8_gate(&self, layer: &paths::Layer) -> dlssint8::Gate {
        dlssint8::Gate {
            gpu: self.hw.as_ref().map(|h| h.gpu.clone()),
            cap: self.has_cap(caps::DLSS_INT8),
            checked: dlssint8::installed_cached(&dlssint8::folder(layer)) == Some(true),
        }
    }

    pub(super) fn int8_frames(&self) -> bool {
        self.int8_offer() == dlssint8::Offer::Here && self.s.on(dlssint8::KEY) && self.s.on(dlssint8::FG_KEY)
    }

    /// The monitors of the desktop, asked of Windows again only after a few seconds (the pages and the
    /// list of the changed options ask many times a frame).
    fn displays_now(&self) -> Vec<system::Display> {
        let mut slot = self.displays.borrow_mut();
        if slot.as_ref().is_none_or(|(at, _)| at.elapsed() >= std::time::Duration::from_secs(5)) {
            *slot = Some((std::time::Instant::now(), system::displays()));
        }
        slot.as_ref().map(|(_, all)| all.clone()).unwrap_or_default()
    }

    /// Whether the actual game (not shader/pipeline compilation or a benchmark) is currently running.
    pub(super) fn playing_now(&self) -> bool {
        !self.running.1.is_empty() && self.preparing.is_none() && !self.benchmarking()
    }

    /// This folder's game running (only its own: a game started from another folder uses its
    /// own files, see [`paths::game_processes_of`]).
    fn game_running_here(&self) -> bool {
        self.root.layer.as_ref().is_some_and(|l| !paths::game_processes_of(&l.exe).is_empty())
    }

    /// What waited in line put away (the window closes, or an update or a clean install ended: it
    /// was for the files that were). A take-out of the native controls that never ran leaves them
    /// in the game folder, so their switch goes back to on: it must not say off over files that are
    /// still there.
    fn drop_queued(&mut self) {
        if self.queued.iter().any(|w| matches!(w, Work::NativeKeys(false, _))) {
            self.s.set("native_keys", "on");
        }
        self.queued.clear();
    }

    /// A folder or a file dialog is open (on a thread of its own): only one at a time.
    fn picking(&self) -> bool {
        self.folder_rx.is_some() || self.settings_rx.is_some() || self.neural_pick_rx.is_some() || self.mod_pick_rx.is_some() || self.mod_inspect_rx.is_some() || self.mcat.busy_url_inspect()
    }

    /// Neural rendering's files here, read on a thread where not yet (and again after its work).
    pub(super) fn neural_state(&mut self) -> Option<neural::State> {
        if let Some(rx) = &self.neural.1
            && let Ok(s) = rx.try_recv()
        {
            self.neural.0 = Some(s);
            self.neural.1 = None;
        }
        if self.neural.0.is_none() && self.neural.1.is_none() && self.task.is_none() {
            let bin = self.root.layer.as_ref().map(|l| l.bin.clone())?;
            if cfg!(test) {
                self.neural.0 = Some(neural::state(&bin));
            } else {
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let _ = tx.send(neural::state(&bin));
                });
                self.neural.1 = Some(rx);
            }
        }
        self.neural.0
    }

    /// NVIDIA's file picked by the player (a thread of its own), then made ready from it.
    fn pick_nvidia_file(&mut self) {
        if self.picking() {
            return;
        }
        let title = self.t("nr_pick_title").to_owned();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(paths::pick_nvidia_file(&title));
        });
        self.neural_pick_rx = Some(rx);
    }

    fn poll_neural_pick(&mut self) {
        let Some(rx) = &self.neural_pick_rx else { return };
        let Ok(picked) = rx.try_recv() else { return };
        self.neural_pick_rx = None;
        if let Some(path) = picked {
            self.neural_work(Work::Neural(Some(path)));
        }
    }

    /// Neural rendering's files installed or removed: never with the game open (it holds `bin\nr`,
    /// and the folder would be left half done).
    fn neural_work(&mut self, work: Work) {
        if self.game_running_here() {
            self.say(self.t("m_close_game"), Kind::Warning);
        } else {
            self.start_task(work);
        }
    }

    /// Neural rendering's question before anything is fetched: what it is, whose, what it costs; its
    /// yes "Download and prepare", its no turns the row back off; Enter is not its yes.
    pub(super) fn ask_neural(&mut self) {
        let labels = (self.t("b_nr_prepare"), self.t("b_cancel"));
        self.ask_careful(self.t("m_nr_ask"), "", Kind::Question, Then::Neural(None));
        if let Some(d) = self.dialogs.back_mut() {
            d.no = Then::NeuralOff;
            d.labels = Some(labels);
        }
    }

    /// The DLLs this folder is offered at once ([`deps_bundle`]).
    fn missing_sets(&self) -> Vec<deps::Set> {
        let l = self.root.layer.as_ref();
        deps_bundle(play::has_agility(l), play::has_fsr(l), play::has_xess(l), play::has_dlss_all(l), self.has_nvidia)
    }

    /// A row's or a block's fix, done.
    fn apply_fix(&mut self, fix: Fix) {
        match fix {
            Fix::Get(set) => {
                if self.task.is_none() && self.root.layer.is_some() {
                    self.start_task(Work::Deps(vec![set]));
                }
            }
            Fix::Browse => self.browse_game_dir(),
            Fix::PageFile => self.ask_pagefile(),
            Fix::Home => {
                self.page = HOME;
                self.status_open = true;
                self.status_scroll = true;
            }
        }
    }

    /// The folder picker for the game's folder, on a thread of its own (its answer read by `poll`).
    fn browse_game_dir(&mut self) {
        if self.picking() {
            return;
        }
        let (tx, rx) = channel();
        let (title, start) = (self.t("browse_desc"), self.s.get("game_dir").to_owned());
        std::thread::spawn(move || {
            let _ = tx.send(paths::pick_folder(title, &start, false));
        });
        self.folder_rx = Some((rx, "game_dir"));
    }

    /// A standing note of the page (`name` in `notes_seen`, `key` its text) that came from
    /// players' questions: in a box at its first visit, then a plain note.
    fn first_visit_note(&mut self, ui: &mut egui::Ui, name: &'static str, key: &str) {
        let seen: Vec<&str> = self.s.get("notes_seen").split(',').filter(|n| !n.is_empty()).collect();
        if !seen.contains(&name) {
            let mut all = seen.join(",");
            if !all.is_empty() {
                all.push(',');
            }
            all.push_str(name);
            self.s.set("notes_seen", all);
            self.visit.1.push(name);
        }
        if self.visit.1.contains(&name) {
            banner(ui, self.t(key), false);
        } else {
            self.foot(ui, key);
        }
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

    pub(crate) fn lang_of(code: &str) -> Lang {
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

    /// The page file the launcher would set, said (its drive, its sizes, the restart), or why none.
    fn ask_pagefile(&mut self) {
        let (ram, _) = system::memory();
        let ram_gb = ram as f64 / f64::from(1u32 << 30);
        let system_drive = pagefile::system_drive();
        match pagefile::plan(ram_gb, &system_drive, &pagefile::fixed_drives()) {
            Some(plan) => {
                let gb = |mb: u64| (mb / 1024).to_string();
                let mut words = fmt(self.t("m_pagefile_ask"), &[&plan.drive, &gb(plan.min_mb), &gb(plan.max_mb)]);
                // Elsewhere than the system drive: it keeps a small one, said.
                if pagefile::keeps_system(&plan, &system_drive) {
                    words = format!("{words}\n\n{}", fmt(self.t("m_pagefile_keep_system"), &[&system_drive]));
                }
                let labels = (self.t("b_pagefile_apply"), self.t("b_cancel"));
                self.ask(words, Kind::Question, Then::PageFileApply(plan));
                if let Some(d) = self.dialogs.back_mut() {
                    d.labels = Some(labels);
                }
            }
            None => self.say(fmt(self.t("m_pagefile_no_space"), &[&pagefile::room_needed(ram_gb).ceil().to_string()]), Kind::Warning),
        }
    }

    /// The page file written by Windows' `reg.exe` run as Administrator (Windows asks first), on a
    /// thread: the drive's room looked at again, and the value made here from what the registry has now.
    fn apply_pagefile(&mut self, plan: &pagefile::Plan) {
        if self.pagefile_rx.is_some() {
            return;
        }
        let (ram, _) = system::memory();
        let ram_gb = ram as f64 / f64::from(1u32 << 30);
        if !pagefile::still_fits(plan, ram_gb, &pagefile::fixed_drives()) {
            self.say(fmt(self.t("m_pagefile_no_space"), &[&pagefile::room_needed(ram_gb).ceil().to_string()]), Kind::Warning);
            return;
        }
        // Not read: nothing written (written from nothing, the other drives' page files would be lost).
        let Some(existing) = system::reg_multi(pagefile::KEY, "PagingFiles") else {
            self.say(fmt(self.t("m_pagefile_failed"), &["13"]), Kind::Warning);
            return;
        };
        let entries = pagefile::new_entries(&existing, plan, &pagefile::system_drive());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(pagefile::write(&entries));
        });
        self.pagefile_rx = Some(rx);
    }

    /// The Administrator run's end: set (a restart said, never made), declined, or failed (nothing changed).
    fn poll_pagefile(&mut self) {
        let Some(rx) = &self.pagefile_rx else { return };
        let Ok(outcome) = rx.try_recv() else { return };
        self.pagefile_rx = None;
        match outcome {
            pagefile::Outcome::Set => {
                pagefile::mark_restart(&self.root.dir);
                self.say(self.t("m_pagefile_done"), Kind::Info);
            }
            pagefile::Outcome::Declined => self.say(self.t("m_pagefile_declined"), Kind::Warning),
            pagefile::Outcome::Unconfirmed => self.say(self.t("m_pagefile_unconfirmed"), Kind::Warning),
            pagefile::Outcome::Failed(code) => self.say(fmt(self.t("m_pagefile_failed"), &[&code.to_string()]), Kind::Warning),
        }
    }

    /// The first PLAY of a new folder: where the suggestion was never offered nor taken, the PC is read,
    /// the game's `settings.ini` holds none of the player's choices and the launcher's own picture
    /// choices are as they came, the suggestion for this card is applied before the game opens (but DLSS
    /// INT8, a third party's package, never fetched by itself), said in `logs\launcher.log` and on Home
    /// until Graphics is opened. Anything of the player's: nothing changes. Once.
    fn reco_on_first_play(&mut self) -> FirstReco {
        if !self.s.get("reco_version").is_empty() {
            return FirstReco::Go;
        }
        let Some(layer) = self.root.layer.clone() else { return FirstReco::Go };
        // This folder's game open: nothing here (PLAY's own question about it comes next).
        if !paths::game_processes_of(&layer.exe).is_empty() {
            return FirstReco::Go;
        }
        let Some(files) = options::Files::of(&layer, self.s.get("game_dir")) else { return FirstReco::Go };
        // A folder whose game was ever started (a reset, a lost launcher.ini aside): never by itself.
        if !files.settings.parent().is_some_and(|data| play::never_played(&layer.home, data)) {
            return FirstReco::Go;
        }
        // The PC not read yet: PLAY waits for it ([`App::poll_reco_wait`]), unless that gave up already.
        let Some(hw) = self.hw.clone() else {
            return if self.reco_wait_over || self.hw_rx.is_none() { FirstReco::Go } else { FirstReco::Wait };
        };
        // A choice of the player's: one not as it came. The upscaler the launcher itself puts on an NVIDIA
        // card at its first start ([`first_upscaler`]) is not the player's.
        let launchers = system::card_upscaler(&hw.gpu, "native");
        let chosen = system::recommendation(&hw).iter().any(|(k, _)| {
            crate::settings::default_of(k).is_some_and(|d| self.s.get(k) != d && !(*k == "upscaler" && self.s.get(k) == launchers))
        });
        if chosen {
            return FirstReco::Go;
        }
        let Some(reco) = self.reco() else { return FirstReco::Go };
        for (k, v) in reco.changes.into_iter().filter(|(k, _)| *k != dlssint8::KEY) {
            self.s.set(k, v);
        }
        self.write_game_options(&system::expand_back_to_default(reco.game));
        self.s.set("reco_version", system::reco_version(&hw));
        self.s.set("reco_auto", "1");
        self.reco_offer = None;
        self.save_choices();
        play::launcher_log(&layer.home, &format!("the first PLAY of a new folder: the suggestion for {} applied, the player having chosen nothing", hw.gpu));
        FirstReco::Go
    }

    /// The first PLAY held for the PC's reading: on once it is read (the suggestion applied then); after
    /// [`RECO_WAIT_MOST`] without it, on without the suggestion, written in `logs\launcher.log`.
    fn poll_reco_wait(&mut self, ctx: &egui::Context) {
        let Some(since) = self.reco_wait else { return };
        if self.hw.is_some() {
            self.reco_wait = None;
            self.play(ctx, 0);
        } else if since.elapsed() >= RECO_WAIT_MOST {
            self.reco_wait = None;
            self.reco_wait_over = true;
            if let Some(layer) = &self.root.layer {
                play::launcher_log(&layer.home, "the first PLAY of a new folder: the PC not read in 15 s, the game opened without the suggestion");
            }
            self.play(ctx, 0);
        }
    }

    /// A note (OK) shown after the ones before it.
    fn say(&mut self, text: impl Into<String>, kind: Kind) {
        self.say_then(text, kind, Then::Nothing);
    }

    fn say_then(&mut self, text: impl Into<String>, kind: Kind, then: Then) {
        self.dialogs.push_back(Dialog { text: text.into(), detail: String::new(), kind, ask: Ask::Ok, yes: then, no: Then::Nothing, picks: Vec::new(), careful: false, focused: false, scroll: 0.0, labels: None });
    }

    /// A question: `yes` follows a Yes, nothing a No.
    fn ask(&mut self, text: impl Into<String>, kind: Kind, yes: Then) {
        self.ask_or(text, kind, yes, Then::Nothing);
    }

    fn ask_or(&mut self, text: impl Into<String>, kind: Kind, yes: Then, no: Then) {
        self.dialogs.push_back(Dialog { text: text.into(), detail: String::new(), kind, ask: Ask::YesNo, yes, no, picks: Vec::new(), careful: false, focused: false, scroll: 0.0, labels: None });
    }

    /// A question with its technical `detail` in small words under it.
    fn ask_detail(&mut self, text: impl Into<String>, detail: impl Into<String>, kind: Kind, yes: Then) {
        self.ask(text, kind, yes);
        if let Some(d) = self.dialogs.back_mut() {
            d.detail = detail.into();
        }
    }

    /// A question for what changes many things at once (an import, the game's options put back):
    /// Enter does not say yes to it. Its Yes wants a click (or Tab and Space), its No is where the
    /// keyboard starts, and the arrows and Page keys scroll the changes in its `detail`.
    fn ask_careful(&mut self, text: impl Into<String>, detail: impl Into<String>, kind: Kind, yes: Then) {
        self.ask_detail(text, detail, kind, yes);
        if let Some(d) = self.dialogs.back_mut() {
            d.careful = true;
        }
    }

    /// A question whose `lines` each have a box, all ticked; `yes` gets only the ticked ones
    /// (a [`Then::Reco`] or [`Then::Profile`], its changes in the lines' order).
    fn ask_picks(&mut self, text: impl Into<String>, lines: Vec<String>, yes: Then) {
        let picks = lines.into_iter().map(|l| (l, true)).collect();
        self.dialogs.push_back(Dialog { text: text.into(), detail: String::new(), kind: Kind::Question, ask: Ask::YesNo, yes, no: Then::Nothing, picks, careful: false, focused: false, scroll: 0.0, labels: None });
    }

    /// PLAY's question before its first preparation of the shaders: its buttons say what each does,
    /// Enter is not its yes (its No, "Play without", has the keyboard), Escape answers neither.
    fn ask_prepare(&mut self) {
        let labels = (self.t("b_prepare_play"), self.t("b_play_unprepared"));
        self.ask_or(self.t("m_prepare_ask"), Kind::Question, Then::PrepareAndPlay, Then::PlayUnprepared);
        if let Some(d) = self.dialogs.back_mut() {
            d.careful = true;
            d.labels = Some(labels);
        }
    }

    /// The first dialog waiting, over the window (which takes nothing else meanwhile); what
    /// its answer leads to once answered. Enter is Yes (OK), Escape No, as Windows' box had.
    fn show_dialog(&mut self, ctx: &egui::Context) -> Option<Then> {
        let untick = self.t("reco_untick").to_owned();
        let front = self.dialogs.front()?;
        let (yes_label, no_label) = match (front.ask, front.labels) {
            (Ask::Ok, _) => (self.t("b_ok").to_owned(), None),
            (Ask::YesNo, Some((yes, no))) => (yes.to_owned(), Some(no.to_owned())),
            (Ask::YesNo, None) => (self.t("b_yes").to_owned(), Some(self.t("b_no").to_owned())),
        };
        let d = self.dialogs.front_mut()?;
        let ok_only = d.ask == Ask::Ok;
        let careful = d.careful;
        // A careful question's changes scroll by the keys (taken before the buttons see the arrows).
        if careful {
            let none = egui::Modifiers::NONE;
            let (down, up, page_down, page_up) = ctx.input_mut(|i| (i.consume_key(none, egui::Key::ArrowDown), i.consume_key(none, egui::Key::ArrowUp), i.consume_key(none, egui::Key::PageDown), i.consume_key(none, egui::Key::PageUp)));
            d.scroll = (d.scroll + 40.0 * (f32::from(down) - f32::from(up)) + 240.0 * (f32::from(page_down) - f32::from(page_up))).max(0.0);
        }
        // Its kind as a Segoe glyph on a disc of the kind's colour, faint (the tokens').
        let (glyph, tone) = match d.kind {
            Kind::Info => ("\u{E946}", c::SUB),
            Kind::Question => ("\u{E897}", c::SUB),
            Kind::Warning => ("\u{E7BA}", c::WARN),
            Kind::Error => ("\u{E7BA}", c::ACCENT_TEXT),
        };
        let mut answer = None;
        let frame = egui::Frame::new()
            .fill(c::CARD)
            .stroke(Stroke::new(1.0, c::CARD_LINE))
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(egui::Margin::same(SP_XL as i8))
            .shadow(shadow_dialog());
        let shown = egui::Modal::new(egui::Id::unique("dialog")).frame(frame).backdrop_color(c::BACKDROP).show(ctx, |ui| {
            let w = (ctx.content_rect().width() - 120.0).clamp(280.0, 560.0);
            ui.set_width(w);
            let (before, after) = d.text.split_once(PICKS).unwrap_or((&d.text, ""));
            ui.horizontal_top(|ui| {
                let (badge, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                ui.painter().circle_filled(badge.center(), 16.0, tone.gamma_multiply(0.16));
                paint_text(ui, badge.center(), Align2::CENTER_CENTER, glyph, icon(12.0), tone);
                ui.add_space(SP_MD);
                ui.vertical(|ui| {
                    // The first sentence is the title, in bold, where there is more under it.
                    let (title, rest) = first_sentence(before);
                    if !title.is_empty() && title.chars().count() <= 140 && (!rest.is_empty() || title.chars().count() <= 90) {
                        ui.add(egui::Label::new(RichText::new(title).font(title_font()).color(c::TEXT)).wrap());
                        if !rest.is_empty() {
                            ui.add_space(SP_XS);
                            ui.add(egui::Label::new(RichText::new(rest).font(body()).color(c::TEXT)).wrap());
                        }
                    } else {
                        ui.add(egui::Label::new(RichText::new(before.trim_end()).font(body()).color(c::TEXT)).wrap());
                    }
                    if !d.detail.is_empty() {
                        ui.add_space(SP_SM);
                        // A long detail (the changes of an import) scrolls: the box stays inside the window.
                        let mut area = egui::ScrollArea::vertical().id_salt("detail").max_height((ctx.content_rect().height() - 300.0).max(120.0)).auto_shrink([false, true]);
                        if careful {
                            area = area.vertical_scroll_offset(d.scroll);
                        }
                        let scrolled = area.show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(&d.detail).font(desc()).color(c::SUB)).wrap());
                        });
                        if careful {
                            d.scroll = scrolled.state.clamped_offset().y;
                        }
                    }
                    if !d.picks.is_empty() {
                        ui.add_space(SP_SM);
                        // Long lists scroll: the box stays inside the window.
                        egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 300.0).max(120.0)).show(ui, |ui| {
                            for (line, on) in &mut d.picks {
                                ui.checkbox(on, RichText::new(line.as_str()).font(body()).color(if *on { c::TEXT } else { c::SUB }));
                            }
                        });
                        ui.add_space(SP_XS);
                        ui.label(RichText::new(&untick).font(desc()).color(c::SUB));
                        ui.add_space(SP_SM);
                    }
                    if !after.trim().is_empty() {
                        ui.add(egui::Label::new(RichText::new(after.trim_start()).font(body()).color(c::TEXT)).wrap());
                    }
                });
            });
            ui.add_space(SP_LG);
            // As tall as the buttons (a layout of its own would take the height left).
            ui.allocate_ui_with_layout(vec2(ui.available_width(), CTL_H), Layout::right_to_left(Align::Center), |ui| {
                if let Some(no) = &no_label {
                    let r = button(ui, no, false, 96.0, CTL_H);
                    // A careful question starts on its No: Enter there is a no.
                    if careful && !d.focused {
                        r.request_focus();
                        d.focused = true;
                    }
                    if r.clicked() {
                        answer = Some(false);
                    }
                }
                ui.add_space(SP_SM);
                if button(ui, &yes_label, true, 96.0, CTL_H).clicked() {
                    answer = Some(true);
                }
            });
        });
        let mut escaped = false;
        if answer.is_none() {
            let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if enter {
                // Not for a careful question: its Yes is a click, or Tab and Space or Enter on it.
                answer = (!careful).then_some(true);
            } else if shown.should_close() && !shown.backdrop_response.clicked() {
                // Escape (a click beside the box does not answer it).
                answer = Some(ok_only);
                escaped = true;
            }
        }
        let yes = answer?;
        let d = self.dialogs.pop_front()?;
        // Buttons that each do something (PLAY's preparation): Escape is neither.
        if escaped && d.labels.is_some() {
            return Some(Then::Nothing);
        }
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
            Then::Profile(ours, game) => {
                let (ours, game) = picked(ours, game, &keep);
                Then::Profile(ours, game)
            }
            other => other,
        })
    }

    /// What an answer leads to.
    fn run(&mut self, then: Then, ctx: &egui::Context) {
        match then {
            Then::Nothing => {}
            Then::DepsForPlay(sets) => {
                self.play_after_deps = true;
                self.start_task(Work::Deps(sets));
            }
            Then::Saves(None) => self.s.set("saves_import", "declined"),
            Then::Saves(Some(folder)) => self.import_saves(&folder),
            Then::ImportSaves(from) => self.replace_saves(&from),
            Then::ConsoleSave(from) => self.console_save(from, true),
            Then::ModInstall(entries) => self.mod_work(Work::ModInstall(entries)),
            Then::ModInstallLocal(path, target_id, link) => self.mod_work(Work::ModInstallLocal(path, target_id, link)),
            Then::ModRemove(ids) => self.mod_work(Work::ModRemove(ids)),
            Then::ModOrganize => self.mod_work(Work::ModOrganize),
            Then::OpenModLog => {
                if let Some(layer) = &self.root.layer {
                    let log = modstore::install_log_path(&layer.home);
                    let target = if log.is_file() { log } else { layer.home.join("logs") };
                    paths::open(&target.display().to_string());
                }
            }
            Then::Neural(dll) => self.neural_work(Work::Neural(dll)),
            Then::NeuralRemove => self.neural_work(Work::NeuralRemove),
            Then::NeuralPick => self.pick_nvidia_file(),
            Then::NeuralOff => self.neural.2 = true,
            Then::CopyData(from, to) => self.copy_data(&from, &to),
            Then::Report(crash, when) => self.report(&crash, &when),
            Then::Reco(mut changes, game) => {
                // The one line of the options put back to the title's own stands for each.
                let game = system::expand_back_to_default(game);
                // DLSS INT8 is not turned on by a line: its package, where it is not here, comes after
                // its own question (who made it, where from, its size), as on the Mods page.
                let int8 = changes.iter().any(|(k, v)| *k == dlssint8::KEY && v == "on");
                changes.retain(|(k, _)| *k != dlssint8::KEY);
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
                if int8 {
                    self.int8_on();
                }
            }
            Then::Profile(changes, game) => {
                // The PS5 Pro profile's one line stands for all its options.
                let game: Vec<(&'static str, String)> = system::expand_back_to_default(game)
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
            }
            Then::Play(n) => self.play(ctx, n),
            Then::PrepareAndPlay => {
                // Asked once: from here on PLAY prepares them first by itself (Skip in the footer).
                self.s.set("prepare_asked", "1");
                if !self.begin_prepare(true) {
                    // Could not start (said): the game as it would have, as at step 9.
                    self.prep.passed = true;
                    self.play(ctx, 10);
                }
            }
            Then::PlayUnprepared => {
                self.prep.passed = true;
                self.play(ctx, 10);
            }
            Then::EndGame(pids) => {
                self.native.ended_here = true;
                let left = paths::end_processes(&pids);
                // Looked for again: the list of a second ago still names it.
                self.running = (None, Vec::new());
                if left.is_empty() {
                    self.play(ctx, 4);
                } else {
                    self.say(self.t("m_running_stuck").to_owned(), Kind::Error);
                }
            }
            Then::EndOnly(pids) => {
                self.native.ended_here = true;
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
                if self.game_running_here() {
                    self.say(fmt(self.t("m_update_bad"), &[self.t("m_close_game")]), Kind::Warning);
                } else {
                    self.start_task(Work::Update(rel));
                }
            }
            Then::Clean(rel, backup) => {
                if self.game_running_here() {
                    self.say(fmt(self.t("m_clean_bad"), &[&rel.version_text(), self.t("m_close_game")]), Kind::Warning);
                } else {
                    self.start_task(Work::Clean(rel, backup));
                }
            }
            Then::ClearCache(dir) => {
                services::clear_cache(&dir);
                self.cache_sizes = None;
            }
            Then::RemoveOld(dirs) => {
                if self.game_running_here() {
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
                if self.game_running_here() {
                    self.say(self.t("m_close_game"), Kind::Warning);
                } else {
                    let stayed: usize = dirs.iter().map(|d| cachesize::empty(d)).sum();
                    self.cache_sizes = None;
                    // The game's own shaders went with them: what the last PLAY was told no longer holds.
                    self.prep.status = None;
                    self.prep.driver_lost.set(None);
                    self.s.set("driver_prepared", "");
                    self.say(self.t(if stayed == 0 { "m_driver_cleared" } else { "m_cache_in_use" }).to_owned(), if stayed == 0 { Kind::Info } else { Kind::Warning });
                }
            }
            Then::MoveCache(from, to) => {
                if self.game_running_here() {
                    self.say(self.t("m_close_game"), Kind::Warning);
                } else {
                    self.start_task(Work::MoveCache(from, to));
                }
            }
            Then::Reset => {
                let dir = self.s.get("game_dir").to_owned();
                self.s.reset(&dir);
            }
            Then::ResetGame => self.reset_game_options(),
            Then::ImportSettings(import) => self.apply_import(import),
            Then::VirtualMemory => {
                let _ = std::process::Command::new("SystemPropertiesPerformance.exe").spawn();
            }
            Then::PageFile => self.ask_pagefile(),
            Then::PageFileApply(plan) => self.apply_pagefile(&plan),
            Then::OptiScaler(part) => {
                if self.game_running_here() {
                    self.say(self.t("m_close_game"), Kind::Warning);
                } else {
                    // OptiScaler takes DLSS frame generation's inputs through Streamline: fetched with it.
                    let streamline = part == optiscaler::Part::OptiScaler && !play::has_streamline(self.root.layer.as_ref());
                    self.start_task(Work::OptiScaler(part, streamline));
                }
            }
            Then::DlssInt8 => {
                if self.task.is_some() {
                    // Another download under way: the window runs one at a time.
                    self.say(self.t("why_busy"), Kind::Warning);
                } else if self.game_running_here() {
                    self.say(self.t("m_close_game"), Kind::Warning);
                } else {
                    // Its frame generation goes through Streamline: fetched with it where asked for.
                    let streamline = dlssint8::needs_streamline(&self.s, self.root.layer.as_ref());
                    self.start_task(Work::DlssInt8(streamline));
                }
            }
            Then::CancelClose => {
                if let Some((control, work)) = &self.control {
                    control.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                    if control.is_swapping() {
                        // Too late: the swap began meanwhile.
                        self.say(self.t("m_clean_wait"), Kind::Warning);
                        return;
                    }
                    // Only the download's folder in %TEMP%: nothing of the launcher's folder.
                    let _ = std::fs::remove_dir_all(work);
                }
                self.closing = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Then::ForceClose => {
                self.closing = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Then::KeysProfile(id) => self.write_keys(controls::Edit::Profile(id)),
            Then::KeysResetAll => self.write_keys(controls::Edit::Reset(controls::ALL.to_owned())),
            Then::Relaunch => {
                let _ = self.s.save(&self.root.ini());
                self.saved = self.s.clone();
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
        layer.is_some() && play::has_agility(layer) && self.game_state() == GameExe::Ok && !self.memory_blocks()
    }

    /// Whether PLAY is refused for too little virtual memory (its check on).
    fn memory_blocks(&self) -> bool {
        self.s.on("memory_check") && self.memory.1.as_ref().is_some_and(|m| m.1)
    }

    /// Virtual memory looked at again where it was not for 5 seconds (registry and disks: not each frame).
    fn poll_memory(&mut self) {
        if cfg!(test) || self.memory.0.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(5)) {
            return;
        }
        self.memory = (Some(std::time::Instant::now()), system::memory_check(self.lang), pagefile::restart_pending(&self.root.dir));
    }

    /// This folder's game already open: closing it asked, its yes "Close the game" and never Enter (the
    /// Enter that pressed PLAY, in this frame or a later one, must not close a game with its progress).
    fn ask_end_running(&mut self, here: Vec<u32>) {
        self.ask_verb(self.t("m_running_here"), "b_end_now", Then::EndGame(here));
        if let Some(d) = self.dialogs.back_mut() {
            d.kind = Kind::Warning;
        }
    }

    /// The saves of another folder copied here, from Home's card: looked at again first, and where this
    /// folder has saves by now (the game played meanwhile), asked before they are replaced (the copy
    /// writes over them).
    fn copy_saves_from(&mut self, folder: PathBuf) {
        let here = self.root.layer.as_ref().map_or(0, |l| services::saves_in(&l.data).0);
        if here > 0 {
            // Replaced as the Saves page replaces them ([`App::replace_saves`]): these backed up first,
            // never copied over.
            let Some((_, data)) = self.title_data() else { return };
            let title = data.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let Some(from) = play::saves_source(&folder, &title) else {
                self.say(fmt(self.t("m_saves_failed"), &[&folder.display().to_string()]), Kind::Warning);
                return;
            };
            self.ask_verb(fmt(self.t("m_saves_now_here"), &[&here.to_string()]), "b_replace", Then::ImportSaves(from));
        } else {
            self.import_saves(&folder);
        }
    }

    /// A question whose yes undoes something (closes the game, deletes, resets): its yes says what it
    /// does (`verb`), its other button Cancel, and Enter is not its yes.
    fn ask_verb(&mut self, text: impl Into<String>, verb: &str, yes: Then) {
        let labels = (self.t(verb), self.t("b_cancel"));
        self.ask_careful(text, "", Kind::Question, yes);
        if let Some(d) = self.dialogs.back_mut() {
            d.labels = Some(labels);
        }
    }

    /// A look for a newer version, on a thread of its own; `asked`: the player asked for it.
    fn start_check(&mut self, asked: bool) {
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
        self.begin_check(asked, rx);
    }

    /// A look under way, its answer to come on `rx`. What the pages showed stays what it was
    /// before it (a look started over one under way keeps that, and has been asked for if either was).
    fn begin_check(&mut self, asked: bool, rx: Receiver<Result<Option<Release>, String>>) {
        let (before, asked) = match std::mem::replace(&mut self.check, Check::Idle) {
            Check::Checking { before, asked: was, .. } => (before, asked || was),
            other => (Box::new(other), asked),
        };
        self.check = Check::Checking { rx, asked, before };
    }

    /// The answer of the look under way: a newer version, none, or a failure ([`after_failed_look`]).
    /// Any answer stamps the look's time, so that a failure waits like the rest.
    fn end_check(&mut self, answer: Result<Option<Release>, String>) {
        let now = std::time::Instant::now();
        self.checked = Some(now);
        if !matches!(self.check, Check::Checking { .. }) {
            return;
        }
        let Check::Checking { asked, mut before, .. } = std::mem::replace(&mut self.check, Check::Idle) else { return };
        // A test build known is not kept once the test channel is off (it was turned off, and
        // this look could not say what the channel without tests has).
        if matches!(&*before, Check::New(r) if r.is_test()) && !self.s.on("update_tests") {
            *before = Check::Idle;
        }
        let mine = update::order_of(&self.root.version);
        self.check = match answer {
            Ok(Some(rel)) if mine.is_some_and(|m| rel.order > m) => {
                self.looked = Some(now);
                Check::New(rel)
            }
            Ok(_) => {
                self.looked = Some(now);
                Check::Latest
            }
            Err(e) => after_failed_look(asked, *before, e),
        };
    }

    /// What the look for a newer version asks of this frame ([`update::Recheck`]), at `now`, the
    /// window `focused` or not (both given, so that a test can say them). The game is looked for
    /// by `poll` once a second ([`Self::game_running_here`] lists the processes at each call).
    fn recheck_at(&mut self, now: std::time::Instant, focused: bool) -> update::Recheck {
        let gained = focused && !self.focused;
        self.focused = focused;
        update::Recheck {
            on: self.s.on("update_check"),
            packaged: self.root.packaged,
            busy: self.task.is_some() || matches!(self.check, Check::Checking { .. }),
            known: self.check.release().is_some(),
            game_running: !self.running.1.is_empty(),
            focus_gained: gained,
            since: self.checked.map(|at| now.saturating_duration_since(at)),
        }
    }

    /// The work of the first frames: the window's title bar, the saves of a folder beside, the
    /// last crash, the update check. The DLLs a new folder lacks are not asked about here (D1):
    /// Home's block offers them, and PLAY asks for them only when they are missing.
    fn first_frames(&mut self, ctx: &egui::Context) {
        self.frames += 1;
        if self.frames == 2 {
            dark_title_bar();
            update::tidy(&self.root);
        }
        if self.frames != 3 {
            return;
        }
        self.offer_saves();
        self.offer_crash();
        if self.s.get("update_check") == "on" {
            self.start_check(false);
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let _ = tx.send(donors::fetch().unwrap_or_default());
            });
            self.donors.1 = Some(rx);
        }
        ctx.request_repaint();
    }

    fn offer_saves(&mut self) {
        if self.s.get("saves_import") != "ask" {
            return;
        }
        let Some((folder, count, newest)) = services::other_saves(&self.root) else { return };
        let ask = fmt(self.t("m_saves_found"), &[&folder.display().to_string(), &count.to_string(), &paths::local_time(newest)]);
        self.notices.push(Notice::Saves(ask, folder));
    }

    /// Whether the saves may be touched now: not with the game open, nor while a task works (it may be
    /// writing them: a console's save brought in). Said where not.
    pub(super) fn saves_free(&mut self) -> bool {
        let why = if self.preparing.is_some() || self.game_running_here() {
            "m_close_game"
        } else if self.task.is_some() {
            "why_busy"
        } else {
            return true;
        };
        self.say(self.t(why), Kind::Warning);
        false
    }

    fn import_saves(&mut self, folder: &std::path::Path) {
        if !self.saves_free() {
            return;
        }
        let Some(layer) = self.root.layer.clone() else { return };
        play::weather_saves_changing_in(&layer.data);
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
        if !self.saves_free() {
            return;
        }
        play::weather_saves_changing_in(to);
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
        if !self.saves_free() {
            return;
        }
        let Some((layer, data)) = self.title_data() else { return };
        let backups = layer.home.join("backups");
        // Other saves: theirs are copied too before a game with the weather fix.
        play::weather_saves_changing(&data);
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

    /// A save of another console picked (or, `bring`, wanted once looked at): `clancy.exe` run on it
    /// as a task, which PLAY and everything else that touches this folder waits for. Never with the
    /// game open: it writes its saves too.
    fn console_save(&mut self, from: PathBuf, bring: bool) {
        if self.saves_free() && self.title_data().is_some() {
            self.start_task(Work::ConsoleSave(from, bring));
        }
    }

    /// What it said: after the look the question, with what it found and what becomes of the saves
    /// here; after the import where the saves of before are; or why not.
    fn console_save_said(&mut self, from: PathBuf, brought: bool, answer: Result<saveimport::Report, saveimport::Failed>) {
        let r = match answer {
            Ok(r) => r,
            Err(e) => {
                let reason = if e.reason.is_empty() { "clancy.exe" } else { e.reason.as_str() };
                self.say(fmt(self.t(e.text_key()), &[reason]), Kind::Warning);
                return;
            }
        };
        if brought {
            if let Some(layer) = &self.root.layer {
                play::weather_saves_changing_in(&layer.data);
            }
            let mut text = self.t("csave_done").to_owned();
            if let Some(kept) = &r.backup {
                text = format!("{text}\n\n{}", fmt(self.t("csave_kept"), &[kept]));
            }
            self.say(text, Kind::Info);
            return;
        }
        let mut lines: Vec<String> = r.found.iter().take(saveimport::LISTED).map(|f| self.console_save_line(f)).collect();
        if r.found.len() > saveimport::LISTED {
            lines.push(format!("+ {}", r.found.len() - saveimport::LISTED));
        }
        let mut text = fmt(self.t("csave_ask"), &[&lines.join("\n")]);
        if r.autosave {
            text = format!("{text}\n\n{}", self.t("csave_autosave"));
        }
        if r.skipped > 0 {
            text = format!("{text}\n\n{}", fmt(self.t("csave_skipped"), &[&r.skipped.to_string()]));
        }
        self.ask(text, Kind::Question, Then::ConsoleSave(from));
    }

    /// A save found, in a line: `Company Cars, 70,29% (PS5)`.
    fn console_save_line(&self, f: &saveimport::Found) -> String {
        let console = if f.ps5 { "PS5" } else { "Xbox" };
        let done = f.done.map_or_else(String::new, |d| format!(", {}{}{:02}%", d / 100, if self.comma() { ',' } else { '.' }, d % 100));
        format!("{}{done} ({console})", f.name)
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
        self.notices.push(Notice::Crash(ask, crash, when));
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

    /// Home's block offers the suggestion for this PC (D1, not a question at the start): once
    /// the hardware is read, at the folder's first start or when the suggestion changed since
    /// the one this launcher's settings saw; where it would change nothing it is taken as seen.
    fn offer_reco(&mut self) {
        // By the class of this PC's card (2.0: a card under 10 GB has a version of its own, the
        // others' did not change); a PC not read, or a card whose memory is not known, is of the
        // others' class and offered nothing it has seen.
        let Some(hw) = self.hw.as_ref() else { return };
        if system::reco_seen(self.s.get("reco_version"), hw) {
            return;
        }
        let version = system::reco_version(hw);
        match self.reco().map_or(0, |r| r.lines.len()) {
            0 => self.s.set("reco_version", version),
            n => self.reco_offer = Some(n),
        }
    }

    /// Home's block's suggestion opened: asked now (its boxes), and seen.
    fn open_reco(&mut self) {
        // Never seen one (a first start): the first's words; else the one seen has changed.
        let again = !self.s.get("reco_version").is_empty();
        self.reco_offer = None;
        let version = self.hw.as_ref().map_or(system::RECO_VERSION, system::reco_version);
        self.s.set("reco_version", version);
        self.recommend(!again, again);
    }

    /// The suggestion for this PC against the choices now (`None` before the hardware is read).
    fn reco(&self) -> Option<Reco> {
        let hw = self.hw.clone()?;
        let mut lines = Vec::new();
        let mut changes = Vec::new();
        for (key, want) in system::recommendation(&hw) {
            // DLSS INT8 only where this clancy.exe takes it.
            if key == dlssint8::KEY && !self.has_cap(caps::DLSS_INT8) {
                continue;
            }
            let now = self.s.get(key).to_owned();
            if !same_choice(key, &now, &want) {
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
                    "quality_ultra" => self.t("ultra"),
                    "dlss_int8" => self.t("int8_title"),
                    _ => self.t("texture"),
                };
                let (from, to) = if matches!(key, "hdr" | "pipelines_all" | "anisotropy" | "amd_texture_distance" | "quality_ultra" | "dlss_int8") {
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
        // Under 10 GB (2.0) the options the PS5 Pro profile and ultra quality raise go back to the
        // title's own: those that may be above it in the file now, said in one line with one box (as
        // the PS5 Pro profile's), not one line each.
        let mut back: Vec<&'static str> = Vec::new();
        for (key, want) in system::recommendation_game(&hw) {
            if system::back_to_default(key) {
                if system::may_exceed_default(key, &self.game_option(key, "default")) {
                    back.push(key);
                }
                continue;
            }
            let switch = matches!(key, "motion_blur" | "dlss_rr");
            let default = if key.ends_with("_density") {
                "100%"
            } else if key == "dlss_rr" {
                "off"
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
                    "dlss_rr" => self.t("reco_rr"),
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
        if !back.is_empty() {
            lines.push(fmt(self.t("reco_game_default"), &[&back.len().to_string()]));
            game.push((system::BACK_TO_DEFAULT_KEY, back.join(",")));
        }
        // Notes, not changes: they go above the boxes.
        let mut notes = String::new();
        if system::under_10_gb(&hw) {
            notes.push_str(&format!("{}\n\n", self.t("reco_small")));
        }
        if hw.ram_gb > 0.0 && hw.ram_gb < 15.5 {
            notes.push_str(&format!("{}\n\n", self.t("reco_ram")));
        }
        // DLSS INT8 offered: experimental, its gain measured by other players, its package fetched
        // after its own question.
        if changes.iter().any(|(k, _)| *k == dlssint8::KEY) {
            notes.push_str(&format!("{}\n\n", self.t("reco_int8")));
            // Its video memory with Ray Reconstruction was not measured on the smaller cards.
            if hw.vram_gb > 0.0 && hw.vram_gb < 8.5 {
                notes.push_str(&format!("{}\n\n", self.t("reco_int8_vram")));
            }
        }
        // The card's memory and the PC's named as such: a bare "8 GB" beside the card was
        // read as the PC's RAM.
        let mut pc = format!("{} ({})", hw.gpu, fmt(self.t("pc_vram"), &[&format!("{:.0}", hw.vram_gb)]));
        if !hw.cpu.is_empty() {
            pc.push_str(&format!(", {}", hw.cpu));
        }
        if hw.ram_gb > 0.0 {
            pc.push_str(&format!(", {}", fmt(self.t("pc_ram"), &[&format!("{:.0}", hw.ram_gb)])));
        }
        Some(Reco { lines, changes, game, pc, notes })
    }

    /// The suggestion against the choices now; applied if the player says so. `first`: the
    /// folder's first start, `again`: the suggestion changed since the one this launcher's
    /// settings saw (both offered from Home's block, D1), asked from the Game page otherwise.
    /// Only the asked one says when nothing would change.
    fn recommend(&mut self, first: bool, again: bool) {
        let Some(Reco { lines, changes, game, pc, notes }) = self.reco() else { return };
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
        self.ask_picks(fmt(self.t(key), &[&pc, &format!("{notes}{PICKS}")]), lines, Then::Reco(changes, game));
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
            if !same_choice(key, &now, &want) {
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
        // (What the PS5 Pro profile has written goes back to the game's own with any other.)
        if which != system::Profile::Ps5Pro {
            let back = system::left_by_ps5_pro(|key| self.game_option(key, "default"));
            if !back.is_empty() {
                lines.push(fmt(self.t("reco_game_default"), &[&back.len().to_string()]));
                options.push((system::BACK_TO_DEFAULT_KEY, back.join(",")));
            }
        }
        let name = self.t(match which {
            system::Profile::Light => "prof_light",
            system::Profile::Balanced => "prof_balanced",
            system::Profile::High => "prof_high",
            system::Profile::Ps5Pro => "prof_ps5pro",
        });
        if lines.is_empty() {
            self.say(fmt(self.t("m_profile_same"), &[name]), Kind::Info);
            return;
        }
        // (Above the boxes and not among them: each line is one change.)
        let warn = if options.iter().any(|(k, _)| *k == system::PS5_PRO_KEY) { format!("{}\n\n", self.t("prof_ps5pro_warn")) } else { String::new() };
        self.ask_picks(fmt(self.t("m_profile"), &[name, &format!("{warn}{PICKS}")]), lines, Then::Profile(changes, options));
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
            "engine" => vec![("native".into(), t("v_engine_native")), ("normal".into(), t("v_engine_normal"))],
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
            "prompts" => self.prompt_choices(),
            // The most threads that compile shaders: automatic (the layer's count), even numbers
            // up to this PC's logical processors, then all of them.
            "shader_threads" => {
                let all = self.logical_threads();
                let mut v = vec![("0".to_owned(), t("v_auto"))];
                v.extend((2..all).step_by(2).map(|n| (n.to_string(), n.to_string())));
                v.push((all.to_string(), fmt(&t("v_threads_all"), &[&all.to_string()])));
                v
            }
            "window_mode" => vec![("borderless".into(), t("v_borderless")), ("fullscreen".into(), t("v_fullscreen")), ("windowed".into(), t("v_windowed"))],
            // The monitors of the desktop: the primary first (Windows' own choice), then each by
            // its number, size and name.
            "monitor" => {
                let all = self.displays_now();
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
                let monitor = system::monitor_resolution_of(&self.displays_now(), self.s.get("monitor"))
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
            "frame_rate" => std::iter::once(("30".to_owned(), t("v_rate_default")))
                .chain(["40", "60"].iter().map(|v| ((*v).to_owned(), format!("{v} FPS"))))
                .collect(),
            "bench_scene" => vec![("default".into(), t("v_scene_default")), ("save".into(), t("v_scene_save"))],
            "upscaler" => {
                let mut v = Vec::new();
                if self.has_nvidia {
                    for m in ["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"] {
                        let key = format!("v_dlss_{}", m.replace(' ', "_"));
                        v.push((format!("dlss {m}"), self.t(&key).to_owned()));
                    }
                }
                // FSR is never offered on an NVIDIA card: only its RTX cards are supported, and
                // DLSS is theirs (a choice of FSR made before runs as DLSS, `play::menu_choices`).
                if !self.has_nvidia {
                    for m in ["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"] {
                        let key = format!("v_fsr_{}", m.replace(' ', "_"));
                        v.push((format!("fsr {m}"), self.t(&key).to_owned()));
                    }
                }
                // Intel's upscaler, where this clancy.exe has it: experimental, on any card, never
                // the default nor a recommendation (its library is fetched when picked).
                if self.has_cap(caps::XESS_SR) {
                    for m in ["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"] {
                        let key = format!("v_fsr_{}", m.replace(' ', "_"));
                        v.push((format!("xess {m}"), xess_label(self.t(&key), self.t("v_experimental"))));
                    }
                }
                v.push(("game taa".into(), t("v_game_taa")));
                v
            }
            "fsr_version" => vec![("newest".into(), t("v_newest")), ("3.1".into(), "FSR 3.1".into())],
            "dlss_version" => vec![
                ("newest".into(), format!("{} ({})", t("v_newest"), deps::DLSS_VERSION)),
                (deps::DLSS_OLDER[0].0.into(), deps::DLSS_OLDER[0].0.into()),
                (deps::DLSS_OLDER[1].0.into(), format!("{} ({})", deps::DLSS_OLDER[1].0, t("v_dlss_cnn"))),
            ],
            "sharpening" => {
                // (The two engines' own differ.)
                let usual = if self.native_wanted() { "v_sharp_default_native" } else { "v_sharp_default" };
                let mut v = vec![("default".to_owned(), t(usual)), ("off".to_owned(), t("v_off_f"))];
                for x in ["0.2", "0.4", "0.5", "0.6", "0.8"] {
                    v.push((x.to_owned(), self.num(x)));
                }
                v.push(("1".to_owned(), format!("1 ({})", t("v_max"))));
                v
            }
            "fg_backend" => vec![("ngx".into(), t("v_fg_clancy")), ("streamline".into(), "NVIDIA Streamline".into())],
            "frame_generation" => {
                let mut v = vec![("off".to_owned(), t("v_off_f"))];
                // FSR's frame generation not on an NVIDIA card either (off there, `play::menu_choices`).
                if !self.has_nvidia {
                    v.push(("fsr 2x".to_owned(), "FSR 2×".to_owned()));
                }
                v.extend([
                    ("mvfg 2x".to_owned(), "MVFG 2×".to_owned()),
                    ("mvfg 3x".to_owned(), "MVFG 3×".to_owned()),
                    ("mvfg 4x".to_owned(), "MVFG 4×".to_owned()),
                ]);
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
                    // 2x to 4x on every card: off Intel's own the layer makes 3x and 4x
                    // (`CLANCY_XESS_FG_UNLOCK`; where it cannot, the run stays at 2x and F10 says so).
                    // An older clancy.exe has 2x alone; until it has said, all are offered, so
                    // that a page drawn meanwhile keeps the one chosen.
                    let most = if self.caps.is_none() || self.has_cap(caps::XESS_MFG) { 4 } else { 2 };
                    // The recommended frame generation but on RTX 40 and 50 cards (the user, 1.7.1-1.7.2).
                    // 3x and 4x only on Intel's own: elsewhere they come from its 2x model, less exact.
                    let intel = self.hw.as_ref().is_some_and(|h| system::intel(&h.gpu));
                    for n in 2..=most {
                        let note = if dlss_first || (n > 2 && !intel) { String::new() } else { format!(" ({})", t("v_recommended")) };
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
            "dlss_int8_mode" => dlssint8::MODES.iter().map(|(v, label)| ((*v).to_owned(), t(*label))).collect(),
            "pipeline_wait" => vec![("off".into(), t("v_off_f")), ("4".into(), "4 ms".into()), ("8".into(), "8 ms".into()), ("16".into(), "16 ms".into())],
            _ => Vec::new(),
        };
        let pairs = if self.native_wanted() && matches!(key, "frame_generation" | "window_mode") { without_normal_only(pairs, self.s.get(key), &t("v_normal_only")) } else { pairs };
        pairs.into_iter().unzip()
    }

    /// The button icons' looks (`prompts`): the settings catalogue's, with its words, where this
    /// `clancy.exe` offers them ([`caps::PROMPTS`]); else the five of before. While that is not
    /// known yet (the answer or the catalogue on their way) the look chosen is offered too, so that
    /// a page drawn meanwhile does not take it for an unknown one (put back to Automatic).
    fn prompt_choices(&self) -> Vec<(String, String)> {
        let t = |k: &str| self.t(k).to_owned();
        let mut five: Vec<(String, String)> =
            vec![("auto".into(), t("v_prompts_auto")), ("xbox".into(), t("v_xbox")), ("playstation".into(), t("v_playstation")), ("nintendo".into(), t("v_nintendo")), ("keys".into(), t("v_keys"))];
        let waiting = match &self.caps {
            None => self.root.layer.is_some(),
            Some(c) if c.has(caps::PROMPTS, 1) => match &self.opts.cat {
                Some((l, Some(cat))) if *l == self.lang => {
                    let opt = cat.tabs.iter().flat_map(|tab| &tab.sections).flat_map(|s| &s.opts).find(|o| o.key == "prompts" && !o.values.is_empty());
                    if let Some(opt) = opt {
                        return opt.values.clone();
                    }
                    false
                }
                Some((l, None)) if *l == self.lang => false,
                _ => true,
            },
            Some(_) => false,
        };
        let now = self.s.get("prompts");
        if waiting && !now.is_empty() && !five.iter().any(|(v, _)| v == now) {
            five.push((now.to_owned(), now.to_owned()));
        }
        five
    }

    /// The logical processors of this PC, as the hardware read gives them (Windows' count until then).
    fn logical_threads(&self) -> u32 {
        let read = self.hw.as_ref().map_or(0, |h| h.threads);
        if read > 0 { read } else { std::thread::available_parallelism().map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX)) }
    }

    // ---- PLAY ----

    /// PLAY from its check `from` on: 0 the game's file, 1 the memory, 2 the Agility SDK, 3
    /// this folder's game already running, 4 NVIDIA's shader heap, 5 the shader notice, 6 Resizable
    /// BAR, 7 fullscreen with HDR, 8 DLSS INT8's files, 9 the shaders prepared first, 10 this folder's
    /// game looked for again (after a preparation), then the start. A question stops it; its Yes goes
    /// on from the next check.
    fn play(&mut self, ctx: &egui::Context, from: u8) {
        let Some(layer) = self.root.layer.clone() else { return };
        // A benchmark runs the game: nothing else starts until it ends.
        if self.benchmarking() {
            self.say(self.t("m_bench_running"), Kind::Warning);
            return;
        }
        // Clancy's keys being written: the game reads the file as it starts.
        if self.keys.write.is_some() {
            return;
        }
        // What is compiled after a game gives way: PLAY goes on once it has kept what it made.
        if from == 0 && self.preparing.as_ref().is_some_and(|p| p.behind) {
            if let Some(p) = &mut self.preparing {
                p.then_play = true;
            }
            self.skip_prepare();
            return;
        }
        // The shaders being prepared, or what is left of them being asked: PLAY goes on after.
        if self.preparing.is_some() || self.prep.asking() {
            return;
        }
        // Gone on after a question or a wait (DLSS INT8's files, what the cache lacks, a preparation): a
        // task started meanwhile may be moving this folder's files, or writing the saves.
        if self.task.is_some() {
            self.say(self.t("why_busy"), Kind::Warning);
            return;
        }
        // A new press: the preparation is offered again, and what the cache lacks asked again.
        if from == 0 {
            self.native.instead = false;
            self.prep.passed = false;
            self.prep.status = None;
            self.prep.driver_lost.set(None);
        }
        // A clean install of this folder under way (another launcher's): its files are moving.
        if from == 0 && clean::locked(&self.root.dir) {
            self.say(self.t("m_clean_busy"), Kind::Warning);
            return;
        }
        // A card without what the game's pipelines need: said plainly, rather than the game
        // closing at once with no word.
        if from == 0 && self.hw.as_ref().is_some_and(|h| h.unsupported) {
            let (gpu, detail) = self.hw.as_ref().map_or_else(Default::default, |h| (h.gpu.clone(), h.refusal_detail()));
            let key = self.hw.as_ref().map_or("m_gpu_unsupported", |h| h.unsupported_key());
            self.say(fmt(self.t(key), &[&gpu, &detail]), Kind::Error);
            return;
        }
        // The game's folder, looked at again after a wait: another may have been chosen meanwhile.
        if from == 0 || from >= 8 {
            match self.game_state() {
                GameExe::Ok => {}
                other => {
                    self.page = HOME;
                    let msg = match other {
                        GameExe::Empty(n) => fmt(self.t("m_game_empty"), &[&paths::format_bytes(n)]),
                        GameExe::Cloud => self.t("m_game_cloud").to_owned(),
                        _ => self.t("m_folder").to_owned(),
                    };
                    self.say(msg, Kind::Warning);
                    return;
                }
            }
        }
        // A new folder's first PLAY with nothing chosen: the suggestion for this card, not the game's
        // own (a 4K native picture that a card of 16 GB runs at 16 FPS).
        if from == 0 {
            // Held already: the PC's reading comes first.
            if self.reco_wait.is_some() {
                return;
            }
            if self.reco_on_first_play() == FirstReco::Wait {
                self.reco_wait = Some(std::time::Instant::now());
                return;
            }
        }
        if from == 0 {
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
            && let Some((w, block, _)) = system::memory_check(self.lang)
        {
            // Under 32 GB the game runs out of memory for sure: not started; Windows' page file
            // settings offered (Support, Memory check turns the check off).
            if block {
                // Set by the launcher (with Windows' Administrator question), or by hand in Windows.
                self.ask_or(w, Kind::Error, Then::PageFile, Then::VirtualMemory);
                if let Some(d) = self.dialogs.back_mut() {
                    d.labels = Some((text(self.lang, "b_pagefile_fix"), text(self.lang, "b_pagefile_windows")));
                }
            } else {
                self.ask(w, Kind::Warning, Then::Play(2));
            }
            return;
        }
        // The page file set from here, Windows not restarted since: it is not in use yet (the check
        // above reads what is set), said at each PLAY until the restart.
        if from <= 1 && self.s.on("memory_check") && pagefile::restart_pending(&self.root.dir) {
            self.ask(self.t("m_pagefile_restart"), Kind::Warning, Then::Play(2));
            return;
        }
        // No Agility SDK: the game cannot make its device. The one question about the DLLs
        // (D1): they are downloaded from a Yes (with FSR, and DLSS on an NVIDIA card, where
        // missing), and PLAY is pressed again once they are here.
        if from <= 2 && !play::has_agility(Some(&layer)) {
            self.page = HOME;
            self.status_open = true;
            let sets = self.missing_sets();
            self.ask_detail(self.t("m_deps_first"), self.t("m_deps_first_detail"), Kind::Question, Then::DepsForPlay(sets));
            return;
        }
        // This folder's game only: one started from another folder runs on its own files, and
        // asking about it (any clancy.exe of the PC) stopped a start that would have worked.
        if from <= 3 {
            let here = paths::game_processes_of(&layer.exe);
            if !here.is_empty() {
                self.ask_end_running(here);
                return;
            }
        }
        let native = self.native_wanted();
        if from <= 4 && !native && self.nv_heap(&layer) {
            return;
        }
        // The first start of a version that translates many shaders again (`clancy.exe
        // shader-key`, the translator's version the shader cache keys on): said once.
        if from <= 5
            && !native
            && let Some(key) = play::shader_key(&layer)
        {
            self.prep.key = Some(key.version.clone());
            if self.s.get("shaders_seen") != key.version {
                let notice = play::shaders_notice(self.s.get("shaders_seen"), &key);
                self.s.set("shaders_seen", &key.version);
                // Not where PLAY prepares them first (9): its question says it, and the wait goes.
                if notice && !self.prepare_waits() {
                    self.say_then(self.t("m_shaders"), Kind::Info, Then::Play(6));
                    return;
                }
            }
        }
        // An Intel processor that may grow unstable, without Intel's fix: said once for each microcode (the Status panel keeps it).
        if from <= 6
            && let Some(old) = self.hw.as_ref().and_then(|h| h.cpu_old).map(|m| format!("{m:#x}"))
            && self.s.get("cpu_seen") != old
        {
            self.s.set("cpu_seen", &old);
            self.say_then(fmt(self.t("m_cpu_old"), &[self.t("cpu_old_tip")]), Kind::Warning, Then::Play(6));
            return;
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
        if from <= 7 && !native && play::fullscreen_with_hdr_in(&self.s, &layer) {
            self.ask(self.t("m_fullscreen_hdr"), Kind::Warning, Then::Play(8));
            return;
        }
        // 8: DLSS INT8 on and offered: its files are read on a thread of their own the first time
        // (some 220 MB, never on the window's), and PLAY goes on from 9 once that is done ([`App::poll`]).
        let int8_dir = dlssint8::folder(&layer);
        if from <= 8 && !native && self.s.on(dlssint8::KEY) && self.int8_offer() == dlssint8::Offer::Here && dlssint8::installed_cached(&int8_dir).is_none() {
            dlssint8::warm(int8_dir);
            self.int8_wait = true;
            return;
        }
        self.int8_wait = false;
        // 9: the native engine made ready where it is asked for; else, after an update, a clean install
        // or another driver, the shaders made before the game.
        if from <= 9 && if native { self.native_first(&layer) } else { self.prepare_first(&layer) } {
            return;
        }
        // 10: this folder's game looked for again where minutes may have gone by (a preparation, the
        // wait for DLSS INT8 or for what the cache lacks): never a second game over it.
        if from >= 8 {
            let here = paths::game_processes_of(&layer.exe);
            if !here.is_empty() {
                self.ask_end_running(here);
                return;
            }
        }
        // The saves of before the weather fix, copied once; without that copy this game goes without it
        // (the choice stays, and the next PLAY tries again). Never with this folder's game open: then the
        // runtime copies them, holding the saves (the launcher cannot); the record's lock is held only
        // by a running game, so its wait (up to 10 s) is not met here.
        let open = !paths::game_processes_of(&layer.exe).is_empty();
        let kept = if open { Ok(()) } else { play::keep_saves_before_weather(&self.s, &layer, &paths::stamp_now()) };
        let without = match kept {
            Ok(()) => None,
            Err(play::NoWeather::NotCopied(e)) => Some(fmt(self.t("m_weather_off"), &[&e])),
            // Said once a session: it is so at every PLAY.
            Err(play::NoWeather::NoId) => (!std::mem::replace(&mut self.weather_said, true)).then(|| self.t("m_weather_no_id").to_owned()),
        };
        self.save_choices();
        let gate = self.int8_gate(&layer);
        let started = if self.native_wanted() { self.start_native(&layer, &gate) } else { self.start_game(&layer, &gate) };
        play::weather_settled(&self.s, &layer, &self.root.ini());
        let stays = started.is_ok() && without.is_some();
        if let Some(text) = without.filter(|_| stays) {
            self.say(text, Kind::Warning);
        }
        match started {
            // Choices that did not reach the game are said, and the launcher stays to say it.
            Ok(unwritten) if !unwritten.is_empty() => {
                self.say(fmt(self.t("m_game_not_written"), &[&unwritten.join(", ")]), Kind::Warning);
            }
            Ok(_) => {
                if self.s.on("close_on_play") && !stays && self.native.game.is_some() {
                    // (Once it has opened: until then the launcher may have to open the other.)
                    self.native.close = true;
                } else if self.s.on("close_on_play") && !stays {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Err(e) => {
                self.say(fmt(self.t("m_failed"), &[&e.to_string()]), Kind::Error);
            }
        }
    }

    /// Whether this PLAY runs the game in the native engine: chosen, here, and not given up for it.
    fn native_wanted(&self) -> bool {
        !self.native.instead && engine::wanted(&self.s, self.root.layer.as_ref())
    }

    /// PLAY's step 9 in the native engine: made ready first where it is not (the first time, after an
    /// update, another card or game). True: PLAY waits, and goes on once that has ended ([`Self::poll_prepare`]).
    fn native_first(&mut self, layer: &paths::Layer) -> bool {
        let card = self.hw.as_ref().map(|h| h.gpu.clone()).unwrap_or_default();
        if engine::ready(&self.s, layer, &self.root.version, &card) {
            return self.compile_first(layer, false);
        }
        self.save_choices();
        let logs = preload::logs_of(layer);
        preload::clear(&logs);
        match self.spawn_setup(layer, &card) {
            Ok(run) => {
                let mut p = Preparing::new(run, true, preload::Prepared::default(), true, logs);
                p.native = true;
                self.preparing = Some(p);
            }
            Err(e) => self.not_native(fmt(self.t("eng_no_other"), &[&e.to_string()])),
        }
        true
    }

    /// The Prepare button with the native engine: made ready where it is not, then every pipeline compiled that is missing. No game after it.
    fn prepare_native(&mut self, layer: &paths::Layer) -> bool {
        let (card, _) = self.card_and_driver();
        let ready = engine::ready(&self.s, layer, &self.root.version, &card);
        self.save_choices();
        let logs = preload::logs_of(layer);
        preload::clear(&logs);
        match if ready { self.spawn_compile(layer, false) } else { self.spawn_setup(layer, &card) } {
            Ok(run) => {
                let mut p = Preparing::new(run, false, preload::Prepared::default(), true, logs);
                (p.compiles, p.native) = (ready, !ready);
                self.preparing = Some(p);
                true
            }
            Err(e) => {
                self.say(fmt(self.t("eng_no_other"), &[&e.to_string()]), Kind::Error);
                false
            }
        }
    }

    #[cfg(not(test))]
    fn spawn_setup(&mut self, layer: &paths::Layer, card: &str) -> anyhow::Result<Box<dyn Run>> {
        Ok(Box::new(engine::setup(&self.s, layer, &self.root.version, card)?))
    }

    #[cfg(test)]
    fn spawn_setup(&mut self, _layer: &paths::Layer, _card: &str) -> anyhow::Result<Box<dyn Run>> {
        let run = tests::FakeRun::default();
        self.prep.runs.push(run.clone());
        Ok(Box::new(run))
    }

    fn card_and_driver(&self) -> (String, String) {
        let hw = self.hw.as_ref();
        (hw.map(|h| h.gpu.clone()).unwrap_or_default(), hw.and_then(|h| h.driver.as_ref()).map(|d| d.version.clone()).unwrap_or_default())
    }

    /// Every pipeline of the native engine compiled before its game (the first time, after an update or another driver), or `behind` one:
    /// the engine creates over 90,000 of them and never says which it will draw with, and each one missing holds the picture for as long as
    /// the driver takes. True where that has begun. A Skip starts the game, whose own menu waits for the likeliest.
    fn compile_first(&mut self, layer: &paths::Layer, behind: bool) -> bool {
        let (card, driver) = self.card_and_driver();
        if !self.s.on("prepare_auto") || engine::compiled(&self.s, layer, &self.root.version, &card, &driver) {
            return false;
        }
        self.save_choices();
        let logs = preload::logs_of(layer);
        preload::clear(&logs);
        // (One that cannot start is no reason not to play.)
        let Ok(run) = self.spawn_compile(layer, behind) else { return false };
        let mut p = Preparing::new(run, !behind, preload::Prepared::default(), true, logs);
        (p.compiles, p.behind) = (true, behind);
        self.preparing = Some(p);
        true
    }

    #[cfg(not(test))]
    fn spawn_compile(&mut self, layer: &paths::Layer, behind: bool) -> anyhow::Result<Box<dyn Run>> {
        let gate = self.int8_gate(layer);
        Ok(Box::new(play::compile_native(&self.s, layer, &gate, behind)?))
    }

    #[cfg(test)]
    fn spawn_compile(&mut self, _layer: &paths::Layer, _behind: bool) -> anyhow::Result<Box<dyn Run>> {
        let run = tests::FakeRun::default();
        self.prep.runs.push(run.clone());
        Ok(Box::new(run))
    }

    /// That has ended: written down where nothing is missing; PLAY goes on whatever came of it (its game's menu makes the likeliest).
    fn compile_ended(&mut self, ctx: &egui::Context, code: Option<i32>, p: (bool, bool, bool)) {
        let (then_play, behind, stopped) = p;
        let alone = !then_play && !behind;
        if code == Some(0)
            && let Some(layer) = &self.root.layer
        {
            let (card, driver) = self.card_and_driver();
            engine::keep_compiled(&self.s, layer, &self.root.version, &card, &driver);
        }
        if then_play {
            self.play(ctx, if behind { 0 } else { 10 });
        } else if alone && code == Some(0) && !stopped {
            self.say(self.t("m_native_prepared"), Kind::Info);
        } else if alone && !stopped && code != Some(preload::EXIT_STOPPED) {
            let code = code.map_or_else(|| "?".to_owned(), |c| format!("{c:#x}"));
            self.say(fmt(self.t("m_prepare_failed"), &[&code]), Kind::Warning);
        }
    }

    /// After a game in the native engine: what is left is compiled once it has been closed for a while (it may start itself again).
    fn poll_after(&mut self) {
        const CLOSED: std::time::Duration = std::time::Duration::from_secs(10);
        if !self.native.after || self.native.game.is_some() || self.preparing.is_some() || !self.running.1.is_empty() {
            self.native.closed = None;
            return;
        }
        if self.native.closed.get_or_insert_with(std::time::Instant::now).elapsed() < CLOSED || self.task.is_some() || self.prep.asking() || self.benchmarking() || !self.dialogs.is_empty() {
            return;
        }
        (self.native.after, self.native.closed) = (false, None);
        if self.native_wanted()
            && let Some(layer) = self.root.layer.clone()
            && paths::game_processes_of(&layer.exe).is_empty()
        {
            self.compile_first(&layer, true);
        }
    }

    /// The native engine given up for this PLAY, which goes on with the usual one once `why` is read.
    fn not_native(&mut self, why: String) {
        self.native.instead = true;
        self.native.close = false;
        self.say_then(fmt(self.t("m_engine_instead"), &[&why]), Kind::Warning, Then::Play(9));
    }

    /// The native engine made ready by the Prepare button: on with the pipelines, and no game.
    fn setup_alone_ended(&mut self, code: Option<i32>, stop: bool) {
        let Some(layer) = self.root.layer.clone() else { return };
        if code == Some(0) {
            let (card, _) = self.card_and_driver();
            if !stop
                && engine::ready(&self.s, &layer, &self.root.version, &card)
                && self.prepare_native(&layer)
                && let Some(p) = &mut self.preparing
            {
                p.second = true;
            }
        } else if !stop && code != Some(preload::EXIT_STOPPED) {
            let (kind, why) = engine::refusal(&layer);
            self.say(fmt(self.t(kind), &[&why]), Kind::Error);
        }
    }

    /// The native engine's preparation has ended (`stop`: Skip was pressed).
    fn setup_ended(&mut self, ctx: &egui::Context, code: Option<i32>, stop: bool) {
        match code {
            Some(0) => {
                if !self.root.layer.clone().is_some_and(|layer| self.compile_first(&layer, false)) {
                    self.play(ctx, 10);
                } else if let Some(p) = &mut self.preparing {
                    p.second = true;
                }
            }
            // Skipped: this game in the usual engine; the next PLAY goes on where it was.
            Some(preload::EXIT_STOPPED) => {
                self.native.instead = true;
                self.play(ctx, 9);
            }
            _ if stop => {
                self.native.instead = true;
                self.play(ctx, 9);
            }
            _ => {
                let Some((kind, why)) = self.root.layer.as_ref().map(engine::refusal) else { return };
                self.not_native(fmt(self.t(kind), &[&why]));
            }
        }
    }

    /// A game in the native engine that has just started: one that ends with an error before it has
    /// opened is said, and the usual engine opened in its place.
    fn poll_native(&mut self, ctx: &egui::Context) {
        let Some((run, began)) = &mut self.native.game else { return };
        match run.ended() {
            None if began.elapsed() < engine::OPENING => return,
            None | Some(Some(0)) => {
                self.native.game = None;
                if std::mem::take(&mut self.native.close) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Some(code) => {
                self.native.game = None;
                self.running = (None, Vec::new());
                // (Ended from here, that is no failure.)
                if !std::mem::take(&mut self.native.ended_here)
                    && let Some(layer) = &self.root.layer
                {
                    let why = engine::why_ended(layer, code);
                    self.not_native(fmt(self.t("eng_ended"), &[&why]));
                }
            }
        }
        ctx.request_repaint();
    }

    #[cfg(not(test))]
    fn start_native(&mut self, layer: &paths::Layer, gate: &dlssint8::Gate) -> anyhow::Result<Vec<String>> {
        let (unwritten, child) = play::start_native(&self.s, layer, gate)?;
        self.native.game = Some((Box::new(child), std::time::Instant::now()));
        self.native.after = true;
        self.native.ended_here = false;
        Ok(unwritten)
    }

    #[cfg(test)]
    fn start_native(&mut self, _layer: &paths::Layer, _gate: &dlssint8::Gate) -> anyhow::Result<Vec<String>> {
        let run = tests::FakeRun::default();
        self.prep.runs.push(run.clone());
        self.native.game = Some((Box::new(run), std::time::Instant::now()));
        self.native.after = true;
        self.native.ended_here = false;
        Ok(Vec::new())
    }

    /// The game started, with the choices of the pages (in the tests a count, not clancy.exe).
    #[cfg(not(test))]
    fn start_game(&mut self, layer: &paths::Layer, gate: &dlssint8::Gate) -> anyhow::Result<Vec<String>> {
        play::start(&self.s, layer, gate)
    }

    #[cfg(test)]
    fn start_game(&mut self, _layer: &paths::Layer, _gate: &dlssint8::Gate) -> anyhow::Result<Vec<String>> {
        self.prep.games += 1;
        self.prep.weather = !play::weather_withheld(&self.s, _layer);
        Ok(Vec::new())
    }

    /// Performance's and Home's Prepare: the game started only to make the shaders earlier games used
    /// ([`play::prepare`]), when there is a list of them and the game is not running.
    fn prepare_shaders(&mut self) {
        if self.benchmarking() {
            self.say(self.t("m_bench_running"), Kind::Warning);
            return;
        }
        self.begin_prepare(false);
    }

    /// The shaders being prepared ([`Self::prepare_shaders`], or PLAY's step 9 with `then_play`, the
    /// game started once it has ended): never with this folder's game open, nor without a list of
    /// pipelines. Whether it started.
    fn begin_prepare(&mut self, then_play: bool) -> bool {
        // A benchmark runs the game (or fetches its scene): nothing else starts until it ends.
        if self.benchmarking() {
            self.say(self.t("m_bench_running"), Kind::Warning);
            return false;
        }
        // A PLAY waiting for DLSS INT8's files is given up: this runs the game instead.
        self.int8_wait = false;
        if self.preparing.is_some() {
            return false;
        }
        let Some(layer) = self.root.layer.clone() else {
            self.say(self.t("m_no_layer"), Kind::Warning);
            return false;
        };
        if self.game_state() != GameExe::Ok {
            self.say(self.t("m_folder"), Kind::Warning);
            return false;
        }
        if !self.running.1.is_empty() || !paths::game_processes_of(&layer.exe).is_empty() {
            self.say(self.t("m_close_game"), Kind::Warning);
            return false;
        }
        if self.native_wanted() {
            return self.prepare_native(&layer);
        }
        if !play::has_pipeline_list(&self.s, &layer) {
            self.say(self.t("m_prepare_none"), Kind::Info);
            return false;
        }
        self.save_choices();
        let logs = preload::logs_of(&layer);
        // An earlier one's stop file would end this one at once.
        preload::clear(&logs);
        let (stamp, told) = (self.prepared_now(), self.has_cap(caps::PRELOAD_PROGRESS));
        match self.spawn_prepare(&layer) {
            Ok(run) => {
                self.preparing = Some(Preparing::new(run, then_play, stamp, told, logs));
                true
            }
            Err(e) => {
                self.say(fmt(self.t("m_failed"), &[&e.to_string()]), Kind::Error);
                false
            }
        }
    }

    /// The game started to prepare the shaders (in the tests a stand-in, not clancy.exe).
    #[cfg(not(test))]
    fn spawn_prepare(&mut self, layer: &paths::Layer) -> anyhow::Result<Box<dyn Run>> {
        let gate = self.int8_gate(layer);
        let minimized = preload::MINIMIZE && self.has_cap(caps::PRELOAD_PROGRESS);
        Ok(Box::new(play::prepare(&self.s, layer, &gate, minimized)?))
    }

    #[cfg(test)]
    fn spawn_prepare(&mut self, _layer: &paths::Layer) -> anyhow::Result<Box<dyn Run>> {
        let run = tests::FakeRun::default();
        self.prep.runs.push(run.clone());
        Ok(Box::new(run))
    }

    /// What the shaders would be prepared for now: this version, the translator's key (asked at the
    /// start, or by PLAY; the last one seen until then) and the card's driver with its name (once
    /// read: another card is another list to make, whatever its driver).
    fn prepared_now(&self) -> preload::Prepared {
        let key = self.prep.key.clone().unwrap_or_else(|| self.s.get("shaders_seen").to_owned());
        let driver = self.hw.as_ref().and_then(|h| h.driver.as_ref().map(|d| format!("{} {}", d.version, h.gpu.trim()).trim_end().to_owned())).unwrap_or_default();
        preload::Prepared { version: self.root.version.clone(), key, driver }
    }

    /// `prepared_for` kept before the card was read (its driver empty, which no other driver
    /// differs from): given this one, where the version and the key are still those.
    fn fill_prepared_driver(&mut self) {
        let (kept, now) = (preload::Prepared::parse(self.s.get("prepared_for")), self.prepared_now());
        if kept.driver.is_empty() && !now.driver.is_empty() && !kept.version.is_empty() && !kept.differs(&now) {
            self.s.set("prepared_for", preload::Prepared { driver: now.driver, ..kept }.text());
        }
    }

    /// What PLAY does about the shaders here ([`preload::due`]), `status` what `preload-status` said
    /// of the cache. This folder's game is looked for by PLAY's own checks.
    fn prepare_due_here(&self, layer: &paths::Layer, status: Option<preload::Status>) -> preload::Due {
        let now = self.prepared_now();
        let changed = preload::Prepared::parse(self.s.get("prepared_for")).differs(&now)
            || (preload::driver_rested(self.s.get("driver_prepared"), preload::now_s()) && self.driver_lost(layer));
        let due = preload::due(self.s.on("prepare_auto"), play::has_pipeline_list(&self.s, layer), false, changed, status);
        // Two in a row that made nothing: not by itself again (once what is left is known, where
        // clancy.exe says it).
        let known = status.is_some() || !self.has_cap(caps::PRELOAD_PROGRESS);
        let driver = status.is_some_and(|s| s.reason == preload::Reason::DriverShaders);
        // One a day by itself, also where the version or the driver changed: a preparation that fails is not run before
        // every game.
        if due == preload::Due::Yes && driver && !preload::driver_rested(self.s.get("driver_prepared"), preload::now_s()) {
            return preload::Due::No;
        }
        if due == preload::Due::Yes && known && !driver && preload::stuck(self.s.get("prepare_tries"), &now, status.map(|s| s.pending)) {
            return preload::Due::No;
        }
        due
    }

    /// [`preload::driver_lost`], looked at again after [`DRIVER_LOOK`]: Home asks at every repaint.
    /// Only an AMD card's: another's would never write the record anew, after a card was changed.
    fn driver_lost(&self, layer: &paths::Layer) -> bool {
        if !self.hw.as_ref().is_some_and(|h| system::amd(&h.gpu)) || preload::driver_check_off(self.s.get("extra")) {
            return false;
        }
        if let Some((at, lost)) = self.prep.driver_lost.get()
            && at.elapsed() < DRIVER_LOOK
        {
            return lost;
        }
        let lost = preload::driver_lost(layer, &paths::cache_dir(&layer.home, self.s.get("cache_dir")));
        self.prep.driver_lost.set(Some((std::time::Instant::now(), lost)));
        lost
    }

    /// Whether the next PLAY prepares the shaders first, as far as the window knows without asking
    /// `clancy.exe` (Home's line; the shader notice of a new version left to its question).
    fn prepare_waits(&self) -> bool {
        // What the last PLAY was told counts: a cache that cannot be told about is not promised.
        let said = self.prep.status.flatten();
        self.preparing.is_none() && !self.native_wanted() && self.root.layer.as_ref().is_some_and(|l| self.prepare_due_here(l, said) == preload::Due::Yes)
    }

    /// PLAY's step 9: the shaders prepared first where they are due. With a `clancy.exe` that says
    /// what the cache lacks, that is asked first (on a thread of its own; PLAY goes on from 9 once it
    /// answers). The first time, asked about ([`Self::ask_prepare`]); then started at once, Skip in
    /// the footer. True: PLAY waits (the answer, the question, or the preparation).
    fn prepare_first(&mut self, layer: &paths::Layer) -> bool {
        if self.prep.passed {
            return false;
        }
        let mut said = None;
        let due = self.prepare_due_here(layer, None) == preload::Due::Yes;
        // clancy.exe has not said yet what it can do (PLAY right after the start): waited for, or it
        // would be taken for one without any of it. PLAY goes on from 8 (DLSS INT8 is one of them) once it has ([`App::poll`]).
        if due && self.caps_rx.is_some() {
            self.prep.caps_wait = true;
            return true;
        }
        if due && self.has_cap(caps::PRELOAD_PROGRESS) {
            let status = self.prep.status;
            match status {
                Some(answer) => said = answer,
                None => {
                    self.ask_status(layer);
                    return true;
                }
            }
        }
        let answer = self.prepare_due_here(layer, said);
        // Nothing to make for the driver after all: not asked again before every game.
        if answer != preload::Due::Yes && said.is_some_and(|s| s.reason != preload::Reason::DriverShaders) && self.driver_lost(layer) {
            self.s.set("driver_prepared", preload::now_s().to_string());
        }
        match answer {
            preload::Due::No => false,
            // No list yet, or nothing left to make (ready): kept as prepared for this version and driver.
            preload::Due::Nothing => {
                self.s.set("prepared_for", self.prepared_now().text());
                false
            }
            preload::Due::Yes if self.s.get("prepare_asked").is_empty() => {
                self.ask_prepare();
                true
            }
            preload::Due::Yes => {
                // Could not start (said): the game starts as it would have.
                if !self.begin_prepare(true) {
                    self.prep.passed = true;
                    return false;
                }
                true
            }
        }
    }

    /// `preload-status` asked on a thread of its own (it reads the list and the cache).
    fn ask_status(&mut self, layer: &paths::Layer) {
        if self.prep.status_rx.is_some() {
            return;
        }
        let env = play::helper_environment(&self.s, layer);
        let layer = layer.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(preload::status(&layer, &env));
        });
        self.prep.status_rx = Some(rx);
    }

    /// The footer's Skip: a `clancy.exe` that takes a stop is asked to (it keeps what it made, and is
    /// ended if it has not left in [`STOP_GRACE`]); another is ended at once. Not kept as prepared (but
    /// where it had already finished): the next PLAY offers it again. PLAY, if it came from there, goes on once it has left.
    /// Stops shader/pipeline compilation without launching the game. Clicking a second time while
    /// waiting for a graceful stop terminates the process immediately.
    pub(super) fn cancel_prepare(&mut self) {
        let Some(p) = &mut self.preparing else { return };
        p.then_play = false;
        if p.stop.is_some() {
            p.end();
            return;
        }
        p.stop = Some(std::time::Instant::now());
        if !(p.told && preload::ask_stop(&p.logs).is_ok()) {
            p.end();
        }
    }

    fn skip_prepare(&mut self) {
        let Some(p) = &mut self.preparing else { return };
        if p.stop.is_some() {
            return;
        }
        p.stop = Some(std::time::Instant::now());
        if !(p.told && preload::ask_stop(&p.logs).is_ok()) {
            p.end();
        }
    }

    /// The preparation under way: its progress read where it changed, ended [`STOP_GRACE`] after a
    /// stop not taken, and once it has left: kept as prepared where it ended well (not
    /// stopped: exit 79, [`preload::EXIT_STOPPED`], or a Skip it took), said, or PLAY goes on (a failure
    /// said first).
    fn poll_prepare(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.preparing else { return };
        if p.told {
            p.read_progress();
        }
        if p.stop.is_some_and(|at| at.elapsed() >= STOP_GRACE) {
            p.end();
        }
        let Some(code) = p.run.ended() else { return };
        let Some(mut p) = self.preparing.take() else { return };
        self.running = (None, Vec::new());
        // Its last lines (`stopped`), written after the read above.
        if p.told {
            p.read_progress();
        }
        if p.compiles {
            // (A Skip is no crash. One behind a game is not counted at all.)
            let stopped = p.stop.is_some();
            if stopped && !p.behind && let Some(layer) = &self.root.layer {
                engine::skipped_compile(layer);
            }
            let how = (p.then_play, p.behind, stopped);
            drop(p);
            self.compile_ended(ctx, code, how);
            ctx.request_repaint();
            return;
        }
        if p.native {
            let (stop, then_play) = (p.stop.is_some(), p.then_play);
            drop(p);
            if then_play {
                self.setup_ended(ctx, code, stop);
            } else {
                self.setup_alone_ended(code, stop);
            }
            ctx.request_repaint();
            return;
        }
        self.prep.driver_lost.set(None);
        let took = clock(p.began.elapsed());
        let (then_play, stop, stamp) = (p.then_play, p.stop.is_some(), p.stamp.text());
        if then_play && !stop && code != Some(preload::EXIT_STOPPED) {
            let said = self.prep.status.flatten();
            if said.is_some_and(|s| s.reason == preload::Reason::DriverShaders) {
                // Held to one a day, not to the tries: it made what was gone.
                self.s.set("driver_prepared", preload::now_s().to_string());
            } else {
                self.s.set("prepare_tries", preload::tried(self.s.get("prepare_tries"), &p.stamp, said.map(|s| s.pending)));
            }
        }
        if then_play {
            self.prep.passed = true;
        }
        // A stop asked while it was already finishing ends well (exit 0, all made): that is prepared,
        // unless its own last line says it stopped.
        let stopped = p.progress.as_ref().is_some_and(|pr| pr.stopped);
        // Its own last line says it finished: that counts, whatever the game's exit gave.
        let well = !stopped && (code == Some(0) || p.progress.as_ref().is_some_and(|pr| pr.done));
        // The ended process let go before PLAY looks for this folder's game.
        drop(p);
        if code == Some(preload::EXIT_STOPPED) || (stop && !well) {
            if then_play {
                self.play(ctx, 10);
            }
        } else if well {
            self.s.set("prepared_for", stamp);
            // The card may have been read meanwhile.
            self.fill_prepared_driver();
            if then_play {
                self.play(ctx, 10);
            } else {
                self.say(fmt(self.t("m_prepared"), &[&took]), Kind::Info);
            }
        } else {
            let code = code.map_or_else(|| "?".to_owned(), |c| format!("{c:#x}"));
            let text = fmt(self.t("m_prepare_failed"), &[&code]);
            if then_play {
                self.say_then(text, Kind::Warning, Then::Play(10));
            } else {
                self.say(text, Kind::Warning);
            }
        }
        ctx.request_repaint();
    }

    /// The preparation in words (the footer, Performance's card): stopping; its count and the time left
    /// where `clancy.exe` says them; else the time it has taken. With the share made where counted.
    fn prepare_words(&self, p: &Preparing) -> (String, Option<f32>) {
        if p.stop.is_some() {
            return (self.t("prep_stopping").to_owned(), None);
        }
        match &p.progress {
            // Past its listing: the count (while it lists, its total grows).
            Some(pr) if pr.counted() => {
                let sep = self.lang.thousands();
                let (made, total) = (paths::thousands(pr.made, sep), paths::thousands(pr.total, sep));
                // Two steps: which one it is in place of what is made, or the time left has no room.
                // (With the shaders not prepared by themselves there is no second.)
                let mut words = if p.second || p.native && self.s.on("prepare_auto") {
                    format!("{} \u{b7} {made} / {total}", fmt(self.t("eng_step"), &[if p.second { "2" } else { "1" }]))
                } else {
                    fmt(self.t(if p.native { "eng_progress" } else { "prep_progress" }), &[&made, &total])
                };
                if pr.counting()
                    && let Some(left) = p.rate.left(pr.total)
                {
                    words = format!("{words} {}", fmt(self.t("prep_eta"), &[&preload::minutes(left).to_string()]));
                }
                (words, Some((pr.made as f32 / pr.total as f32).clamp(0.0, 1.0)))
            }
            _ if p.native => (fmt(self.t("eng_preparing"), &[&clock(p.began.elapsed())]), None),
            _ => (fmt(self.t("m_preparing"), &[&clock(p.began.elapsed())]), None),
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
        // Another launcher's clean install of this folder: nothing starts until it ends.
        if clean::locked(&self.root.dir) {
            self.say(self.t("m_clean_busy"), Kind::Warning);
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
                let not_fetched = self.t("deps_not_fetched").to_owned();
                std::thread::spawn(move || {
                    let _ = tx.send(fetch_sets(&sets, |set| deps::install(&layer.bin, set, &p), told, &not_fetched));
                });
            }
            Work::Update(release) => {
                let release = release.clone();
                let control = clean::Control::default();
                self.control = Some((control.clone(), update::work_dir(&release)));
                std::thread::spawn(move || {
                    let _ = tx.send(update::install(&root, &release, &p, &control).map(|()| Vec::new()).map_err(told));
                });
            }
            Work::Clean(release, backup) => {
                let (release, backup) = (release.clone(), backup.clone());
                // What stays where it is inside the folder: the data, the cache and the game
                // folders chosen (their default places are kept anyway).
                let game = PathBuf::from(self.s.get("game_dir").trim());
                let keep = vec![layer.data.clone(), paths::cache_dir(&layer.home, self.s.get("cache_dir")), game.clone()];
                let words = ["upd_dev", "m_close_game", "m_clean_in_game", "m_clean_link", "m_clean_space", "m_clean_stranded", "m_clean_undone", "m_clean_keep", "m_clean_busy"].map(|k| self.t(k));
                let control = clean::Control::default();
                self.control = Some((control.clone(), clean::work_dir(&release)));
                std::thread::spawn(move || {
                    let exe = layer.exe.clone();
                    let running = move || !paths::game_processes_of(&exe).is_empty();
                    let checks = clean::Checks { game_running: &running, free: &clean::free_bytes, same_drive: &clean::same_drive };
                    let work = clean::work_dir(&release);
                    let size = clancy_net::size(&release.zip_url()).ok();
                    let game = (!game.as_os_str().is_empty()).then_some(game.as_path());
                    let result = clean::install(&root, &release, &backup, &keep, game, &update::GitHub, &work, &checks, size, &p, &control);
                    // The backup's name (`-2` where one of that name was there) for the note.
                    let _ = tx.send(result.map(|done| vec![done.backup.display().to_string()]).map_err(|f| clean_words(f, words)));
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
            Work::DlssInt8(streamline) => {
                let streamline = *streamline;
                // A download that failed (not reached, not the file expected) and an install that
                // failed here (a folder not written, a file blocked) are said apart.
                let [download, local, sl_failed] = ["m_int8_failed", "m_int8_install_failed", "m_int8_sl_failed"].map(|k| self.t(k));
                std::thread::spawn(move || {
                    // Streamline first; the package goes in without it where it fails, which is said.
                    let mut warnings = Vec::new();
                    if streamline && let Err(e) = deps::install(&layer.bin, deps::Set::Streamline, &p) {
                        warnings.push(fmt(sl_failed, &[&told(e)]));
                    }
                    let result = match dlssint8::install(&layer.bin, &p) {
                        Ok(_) => Ok(warnings),
                        Err(dlssint8::Failed::Download(e)) => Err(format!("{download}\n\n{}", told(e))),
                        Err(dlssint8::Failed::Local(e)) => Err(format!("{local}\n\n{e:#}")),
                    };
                    let _ = tx.send(result);
                });
            }
            Work::DlssInt8Off => {
                let dir = dlssint8::folder(&layer).display().to_string();
                let [removed, moved, kept, failed] = ["m_int8_removed", "m_int8_moved", "m_int8_kept", "m_os_failed"].map(|k| self.t(k));
                std::thread::spawn(move || {
                    let result = dlssint8::remove(&layer.bin)
                        .map(|r| {
                            // Nothing was there: nothing to say.
                            if r.removed.is_empty() && r.moved.is_empty() && r.kept.is_empty() {
                                return Vec::new();
                            }
                            let mut text = fmt(removed, &[&dir]);
                            if let Some(aside) = &r.aside
                                && !r.moved.is_empty()
                            {
                                text = format!("{text}\n\n{}", fmt(moved, &[&aside.display().to_string(), &r.moved.join(", ")]));
                            }
                            if !r.kept.is_empty() {
                                text = format!("{text}\n\n{}", fmt(kept, &[&r.kept.join(", ")]));
                            }
                            vec![text]
                        })
                        .map_err(|e| fmt(failed, &[&format!("{e:#}")]));
                    let _ = tx.send(result);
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
            Work::ModInstall(entries) => {
                let entries = entries.clone();
                let dir = mods::main_dir(&layer);
                std::thread::spawn(move || {
                    // The keys written, then the files of code put back (marked), for the page's words.
                    let done = modstore::install_all_with(&layer.home, &dir, &entries, &p).map(|all| {
                        let mut lines: Vec<String> = all.iter().flat_map(|i| i.keys.clone()).collect();
                        lines.extend(all.iter().flat_map(|i| i.restored.iter().map(|r| format!("{}{r}", modstore::RESTORED))));
                        lines
                    });
                    let _ = tx.send(done.map_err(told));
                });
            }
            Work::ModInstallLocal(source, target_id, catalog_link) => {
                let source = source.clone();
                let target_id = target_id.clone();
                let catalog_link = catalog_link.clone();
                let dir = mods::main_dir(&layer);
                std::thread::spawn(move || {
                    let link_ref = catalog_link.as_ref().map(|(id, repo)| (id.as_str(), repo.as_str()));
                    let done = modstore::install_local_linked(&layer.home, &dir, &source, target_id.as_deref(), link_ref, &p).map(|inst| {
                        inst.restored.into_iter().map(|r| format!("{}{r}", modstore::RESTORED)).collect::<Vec<_>>()
                    });
                    let _ = tx.send(done.map_err(told));
                });
            }
            Work::ModRemove(ids) => {
                let ids = ids.clone();
                let dir = mods::main_dir(&layer);
                std::thread::spawn(move || {
                    // Those on VISE first, then VISE: the files removed, all of them.
                    let mut files = Vec::new();
                    for id in ids.iter().rev() {
                        match modstore::remove(&layer.home, &dir, id) {
                            Ok(mut f) => files.append(&mut f),
                            Err(e) => {
                                let _ = tx.send(Err(told(e)));
                                return;
                            }
                        }
                    }
                    let _ = tx.send(Ok(files));
                });
            }
            Work::ModOrganize => {
                let dir = mods::main_dir(&layer);
                std::thread::spawn(move || {
                    let done = modstore::organize_installed(&layer.home, &dir)
                        .map(|all| all.into_iter().map(|(name, _)| name).collect::<Vec<_>>());
                    let _ = tx.send(done.map_err(told));
                });
            }
            Work::Neural(dll) => {
                let dll = dll.clone();
                std::thread::spawn(move || {
                    let say = |s: String| {
                        if let Ok(mut words) = p.lock() {
                            *words = s;
                        }
                    };
                    let log = |s: &str| play::launcher_log(&layer.home, s);
                    let _ = tx.send(neural::prepare(&layer.bin, dll.as_deref(), &say, &log));
                });
            }
            Work::NeuralRemove => {
                std::thread::spawn(move || {
                    let _ = tx.send(neural::remove(&layer.bin).map(|()| Vec::new()).map_err(|e| format!("{e:#}")));
                });
            }
            Work::ConsoleSave(from, bring) => {
                let (from, bring) = (from.clone(), *bring);
                let env = play::helper_environment(&self.s, &layer);
                if let Ok(mut words) = p.lock() {
                    *words = self.t(if bring { "csave_bringing" } else { "csave_looking" }).to_owned();
                }
                std::thread::spawn(move || {
                    let _ = tx.send(saveimport::run(&layer, &env, &from, !bring).map(|said| vec![said]));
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
        self.poll_pagefile();
        self.poll_reco_wait(ctx);
        self.poll_int8_on();
        self.poll_clean_size();
        self.poll_neural_pick();
        self.poll_mod_pick();
        self.poll_memory();
        self.poll_bench();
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
            if !self.old_offered && sizes.old_mb >= 3072 && sizes.old_mb >= seen + 2048 && !self.game_running_here() {
                self.old_offered = true;
                let text = fmt(self.t("m_cache_old_offer"), &[&cachesize::gb(sizes.old_mb, self.comma())]);
                self.ask_verb(text, "b_delete_now", Then::RemoveOld(sizes.old.clone()));
                if let Some(d) = self.dialogs.back_mut() {
                    d.no = Then::DeclineOld(sizes.old_mb);
                }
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
        // The shaders' preparation: its progress, and its end (said, or PLAY goes on).
        self.poll_prepare(ctx);
        self.poll_native(ctx);
        self.poll_after();
        // The translator's shader key, asked at the start.
        if let Some(rx) = &self.prep.key_rx {
            match rx.try_recv() {
                Ok(key) => {
                    self.prep.key = Some(key.unwrap_or_default());
                    self.prep.key_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.prep.key_rx = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        // What the cache lacks, asked by PLAY: it goes on from its step 9 (no answer: as without it).
        // Not while Clancy's keys are being written: PLAY would be dropped.
        let status = self.prep.status_rx.as_ref().filter(|_| self.keys.write.is_none()).and_then(|rx| match rx.try_recv() {
            Ok(said) => Some(said),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(None),
        });
        if let Some(said) = status {
            self.prep.status_rx = None;
            self.prep.status = Some(said);
            self.play(ctx, 9);
        }
        if let Some(rx) = &self.donors.1
            && let Ok(list) = rx.try_recv()
        {
            self.donors = (list, None);
        }
        // What clancy.exe can do; a thread that ended without an answer is no answer.
        let answer = self.caps_rx.as_ref().and_then(|rx| match rx.try_recv() {
            Ok(said) => Some(said),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("no answer".to_owned())),
        });
        match answer {
            Some(Ok(said)) => {
                self.caps_rx = None;
                self.caps_error = None;
                // Another clancy.exe (an update): its catalogues are read again.
                if self.caps.as_ref().is_some_and(|before| *before != said) {
                    self.keys = KeysView::default();
                    self.opts.cat = None;
                }
                self.caps = Some(said);
            }
            Some(Err(e)) => {
                self.caps_rx = None;
                self.caps_error = Some(e);
            }
            None => {}
        }
        if self.caps_rx.is_none() && self.keys.write.is_none() && std::mem::take(&mut self.prep.caps_wait) {
            self.play(ctx, 8);
        }
        // The button icons' looks come with the settings catalogue: asked for as soon as clancy.exe
        // says it has them, so that Home's list shows them (taken when it comes).
        if self.has_cap(caps::PROMPTS) && self.opts.cat.as_ref().is_none_or(|(l, _)| *l != self.lang) {
            self.load_catalog();
        }
        self.poll_keys();
        // PLAY waiting for DLSS INT8's files to be checked: it goes on once they are.
        if self.int8_wait
            && let Some(layer) = self.root.layer.clone()
        {
            let known = dlssint8::installed_cached(&dlssint8::folder(&layer)).is_some();
            let warming = dlssint8::warming();
            // This folder's game started meanwhile (looked for only once the wait is over).
            let here = if known || !warming { paths::game_processes_of(&layer.exe) } else { Vec::new() };
            match int8_next(known, warming, self.preparing.is_some(), !here.is_empty()) {
                Int8Next::Wait => {}
                Int8Next::Stop => self.int8_wait = false,
                Int8Next::Running => {
                    self.int8_wait = false;
                    self.ask_end_running(here);
                }
                Int8Next::Play => {
                    self.int8_wait = false;
                    self.play(ctx, 9);
                }
            }
        }
        if let Some(rx) = &self.hw_rx
            && let Ok(hw) = rx.try_recv()
        {
            // DLSS INT8 on: its files read on a thread of their own, for Graphics and PLAY.
            if self.s.on(dlssint8::KEY)
                && let Some(layer) = &self.root.layer
            {
                dlssint8::warm(dlssint8::folder(layer));
            }
            first_upscaler(&mut self.s, &hw.gpu);
            self.hw = Some(hw);
            self.hw_rx = None;
            self.fill_prepared_driver();
            // The suggestion of a first start, or of a launcher updated past a change of it:
            // offered on Home's block (D1), not asked over the window.
            self.offer_reco();
            // Every pipeline held does not fit a card under 10 GB or a PC of 32 GB: off there, and not offered
            // (Performance shows it greyed out).
            if self.hw.as_ref().is_some_and(system::holds_few_pipelines) {
                self.s.set("pipelines_all", "off");
            }
        }
        if let Check::Checking { rx, .. } = &self.check {
            // A thread that ended without an answer (it panicked) is a failed look.
            let answer = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("the look ended without an answer".to_owned())),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
            };
            if let Some(r) = answer {
                self.end_check(r);
            }
        }
        let finished = self.task.as_ref().and_then(|t| t.done.try_recv().ok());
        if let Some(result) = finished {
            let task = self.task.take();
            // An update or a clean install leaves nothing waiting: it was for the files that were.
            if matches!(task.as_ref().map(|t| &t.work), Some(Work::Update(_) | Work::Clean(..))) {
                self.drop_queued();
            }
            self.control = None;
            self.close_tries = 0;
            match (task.map(|t| t.work), result) {
                (Some(Work::Update(rel)), Ok(_)) => {
                    self.installed(&rel);
                    // A new clancy.exe: asked again what it can do, and its shader key.
                    self.load_caps();
                    self.load_shader_key();
                    if self.close_after {
                        // Asked to close while it copied: closed now (the next start is the new version).
                        self.closing = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        self.say_then(fmt(self.t("m_update_done"), &[&rel.version_text()]), Kind::Info, Then::Relaunch);
                    }
                }
                (Some(Work::Clean(rel, backup)), Ok(lines)) => {
                    self.installed(&rel);
                    self.load_caps();
                    self.load_shader_key();
                    let backup = lines.first().cloned().unwrap_or_else(|| backup.display().to_string());
                    self.say_then(fmt(self.t("m_clean_done"), &[&rel.version_text(), &backup]), Kind::Info, Then::Relaunch);
                }
                (Some(Work::Clean(rel, _)), Err(e)) => {
                    self.say(fmt(self.t("m_clean_bad"), &[&rel.version_text(), &e]), Kind::Warning);
                }
                (Some(Work::Update(_)), Err(e)) => {
                    self.say(fmt(self.t("m_update_bad"), &[&e]), Kind::Warning);
                }
                (Some(Work::Deps(_)), Err(e)) => {
                    self.play_after_deps = false;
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
                (Some(Work::DlssInt8(_)), result) => {
                    self.mods_view = None;
                    match result {
                        Ok(warnings) => {
                            self.s.set(dlssint8::KEY, "on");
                            let mut text = fmt(self.t("m_int8_done"), &[dlssint8::VERSION]);
                            if !warnings.is_empty() {
                                text = format!("{text}\n\n{}", warnings.join("\n"));
                            }
                            self.say(text, if warnings.is_empty() { Kind::Info } else { Kind::Warning });
                        }
                        // Not downloaded, not the files expected, or not installed here: the option
                        // goes off, and the words (made by the task) say which.
                        Err(e) => {
                            self.s.set(dlssint8::KEY, "off");
                            self.say(e, Kind::Warning);
                        }
                    }
                }
                (Some(Work::DlssInt8Off), result) => {
                    self.mods_view = None;
                    match result {
                        Ok(lines) => {
                            if let Some(text) = lines.into_iter().next() {
                                self.say(text, Kind::Info);
                            }
                        }
                        Err(e) => self.say(e, Kind::Warning),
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
                (Some(Work::ConsoleSave(from, brought)), result) => {
                    let answer = result
                        .map_err(|reason| saveimport::Failed { code: String::new(), reason })
                        .and_then(|said| saveimport::parse(said.first().map_or("", String::as_str)));
                    self.console_save_said(from, brought, answer);
                }
                (Some(w @ (Work::ModInstall(_) | Work::ModInstallLocal(_, _, _) | Work::ModRemove(_) | Work::ModOrganize)), result) => self.mod_work_done(&w, result),
                (Some(Work::Neural(_)), result) => {
                    self.neural.0 = None;
                    match result {
                        Ok(_) => self.say(self.t("m_nr_ready"), Kind::Info),
                        // None found here, or the one picked not NVIDIA's: the player may pick one.
                        Err(e) if e == neural::NO_FILE || e == neural::BAD_FILE => {
                            let labels = (self.t("b_nr_pick"), self.t("b_later"));
                            let words = self.t(if e == neural::NO_FILE { "m_nr_no_file" } else { "m_nr_bad_file" });
                            self.ask(words, Kind::Warning, Then::NeuralPick);
                            if let Some(d) = self.dialogs.back_mut() {
                                d.labels = Some(labels);
                            }
                        }
                        // The runtime's source gone: no address nor project shown (they are in the log).
                        Err(e) if e == neural::NO_SOURCE => self.say(self.t("m_nr_no_source"), Kind::Warning),
                        Err(e) => self.say(fmt(self.t("m_nr_failed"), &[&e]), Kind::Warning),
                    }
                }
                (Some(Work::NeuralRemove), result) => {
                    self.neural.0 = None;
                    match result {
                        Ok(_) => self.say(self.t("m_nr_removed"), Kind::Info),
                        Err(e) => self.say(fmt(self.t("m_nr_failed"), &[&e]), Kind::Warning),
                    }
                }
                // Fetched from PLAY's question: ready, and playing offered (its files in the detail).
                (Some(Work::Deps(_)), Ok(lines)) if std::mem::take(&mut self.play_after_deps) => {
                    let labels = (self.t("b_play_now"), self.t("b_later"));
                    self.ask_detail(self.t("m_deps_ready"), lines.join("\n"), Kind::Question, Then::Play(0));
                    if let Some(d) = self.dialogs.back_mut() {
                        d.labels = Some(labels);
                    }
                }
                (Some(Work::Deps(_)), Ok(lines)) => {
                    self.say(fmt(self.t("m_deps_done"), &[&lines.join("
")]), Kind::Info);
                }
                _ => {}
            }
            self.close_after = false;
        }
        // The window closing leaves nothing waiting.
        if self.closing || self.close_after {
            self.drop_queued();
        }
        // A download or an install asked for while another was under way starts in its turn (it stays
        // in line while another launcher's clean install holds the folder).
        if self.task.is_none()
            && !self.queued.is_empty()
            && !clean::locked(&self.root.dir)
            && let Some(work) = self.queued.pop_front()
        {
            self.start_task(work);
        }
        self.poll_versions();
        self.poll_settings_pick();
        // The folder dialog's answer; a thread that ended without one (it panicked) frees the dialog.
        if let Some((rx, key)) = &self.folder_rx {
            let answer = match rx.try_recv() {
                Ok(picked) => Some(picked),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(None),
            };
            if let Some(picked) = answer {
                let key = *key;
                self.folder_rx = None;
                match (picked, key) {
                    (Some(p), "cache_dir") => self.cache_folder_chosen(p),
                    (Some(p), "data_dir") => self.data_folder_chosen(p),
                    (Some(p), "import") => self.import_picked(&p),
                    (Some(p), "console_save") => self.console_save(p, false),
                    (Some(p), _) => self.s.set("game_dir", p.display().to_string().trim_end_matches('\\')),
                    (None, _) => {}
                }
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
            self.playing_now(),
            crate::playtime::path(&self.s, self.root.layer.as_ref()),
            std::time::Instant::now(),
        );
        // The game running, whatever page is shown: F10 may change Clancy's keys meanwhile, which
        // are read again once it has left.
        if !self.running.1.is_empty() {
            self.keys.stale = true;
        }
        // Left open, the launcher looks for a newer version again (every few hours, and when the
        // window comes back to the front): on a thread of its own, like the first look.
        let look = self.recheck_at(std::time::Instant::now(), ctx.input(|i| i.focused));
        if look.due() {
            self.start_check(false);
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        let keys_busy = self.caps_rx.is_some() || self.keys.rx.is_some() || self.keys.write.is_some();
        if keys_busy || self.int8_wait || self.reco_wait.is_some() || self.task.is_some() || !self.queued.is_empty() || matches!(self.check, Check::Checking { .. }) || self.versions.rx.is_some() || self.int8_pending.is_some() || self.clean_size_rx.is_some() || self.hw_rx.is_some() || self.folder_rx.is_some() || self.settings_rx.is_some() || self.mod_pick_rx.is_some() || self.mod_inspect_rx.is_some() || self.mcat.busy_url_inspect() || self.mcat.checking_updates() || self.tdr.1.is_some() || self.preparing.is_some() || self.prep.status_rx.is_some() || self.prep.key_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    /// An install that worked: the version it replaced kept for Settings' "Back to", written at
    /// once (the relaunch writes the choices again, this with them).
    fn installed(&mut self, rel: &Release) {
        // The same version again (Reinstall): there is no version of before.
        if update::order_of(&self.root.version) == Some(rel.order) {
            return;
        }
        self.s.set("prev_version", self.root.version.as_str());
        if update::order_of(&self.root.version).is_some_and(|here| rel.order < here) {
            play::weather_before_older(&mut self.s, self.root.layer.as_ref());
        }
        self.save_choices();
    }

    /// What the start found of a clean install cut short ([`clean::recover`]), said.
    pub fn recovered(&mut self, list: &[clean::Recovered]) {
        for r in list {
            let at = r.backup.display().to_string();
            match r.outcome {
                clean::Outcome::Undone => self.say(self.t("m_clean_cut"), Kind::Warning),
                clean::Outcome::Finished => self.say(self.t("m_clean_cut_done"), Kind::Info),
                clean::Outcome::Stranded => self.say(fmt(self.t("m_clean_stranded"), &[self.t("m_clean_cut_left"), &at]), Kind::Error),
                clean::Outcome::Left => self.say(fmt(self.t("m_clean_left"), &[&at]), Kind::Error),
                clean::Outcome::Retry => self.say(fmt(self.t("m_clean_retry"), &[&at]), Kind::Warning),
                clean::Outcome::Busy => self.say(self.t("m_clean_busy"), Kind::Warning),
                clean::Outcome::Reopen => self.say(self.t("m_clean_reopen"), Kind::Warning),
            }
        }
        // `finish` may have written the version of before.
        let prev = Settings::load(&self.root.ini()).get("prev_version").to_owned();
        if !prev.is_empty() {
            self.s.set("prev_version", prev);
        }
    }

    /// The window's close held while a clean install or an update works (a launcher closed in the
    /// middle would leave the folder half swapped), with a word why, once.
    fn hold_close(&mut self, ctx: &egui::Context) {
        // The shaders being prepared: stopped with the launcher (what is made is kept), not left
        // running minimised with nobody to say so; no game after it.
        if self.preparing.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            self.skip_prepare();
            if let Some(p) = &mut self.preparing {
                p.then_play = false;
            }
        }
        if self.closing || self.task.is_none() || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        // A save being written: a few seconds, and whether it worked still to be said.
        if matches!(self.task.as_ref().map(|t| &t.work), Some(Work::ConsoleSave(_, true))) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.dialogs.iter().any(|d| d.text == self.t("csave_wait")) {
                self.say(self.t("csave_wait"), Kind::Info);
            }
            return;
        }
        let Some((control, _)) = &self.control else { return };
        let swapping = control.is_swapping();
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        // An update's copy has no undoing: held, and closed by itself once it is done.
        if swapping && matches!(self.task.as_ref().map(|t| &t.work), Some(Work::Update(_))) {
            self.close_after = true;
            if !self.dialogs.iter().any(|d| d.text == self.t("m_update_wait")) {
                self.say(self.t("m_update_wait"), Kind::Info);
            }
            return;
        }
        let queued = |app: &App, key: &str| app.dialogs.iter().any(|d| d.text == app.t(key));
        if !swapping {
            // The download: cancelled and closed, if the player wants (nothing of the folder touched).
            if !queued(self, "m_clean_cancel") {
                self.ask(self.t("m_clean_cancel"), Kind::Question, Then::CancelClose);
            }
        } else if self.close_tries == 0 {
            // The swap, which takes seconds: wait for it.
            self.close_tries += 1;
            if !queued(self, "m_clean_wait") {
                self.say(self.t("m_clean_wait"), Kind::Warning);
            }
        } else if !queued(self, "m_clean_force") {
            // Asked again: closed if confirmed (the next start puts the folder right).
            self.ask(self.t("m_clean_force"), Kind::Warning, Then::ForceClose);
        }
    }

    /// Settings open as the window shows, with its list of the published versions (`--versions`, for a
    /// picture).
    pub fn open_versions(&mut self) {
        self.page = SETTINGS;
        self.subs[SETTINGS] = PART_SETTINGS_LAUNCHER;
        self.versions.open = true;
    }

    /// The version installed before this one, where there is one to go back to.
    pub(super) fn prev_version(&self) -> Option<String> {
        let prev = self.s.get("prev_version").trim();
        (self.root.packaged && update::order_of(prev).is_some() && update::order_of(prev) != update::order_of(&self.root.version)).then(|| prev.to_owned())
    }

    /// The list of the published versions read, on a thread of its own, unless the one read is
    /// fresh ([`update::list_fresh`]) or a read is under way.
    pub(super) fn load_versions(&mut self) {
        let fresh = self.versions.list.as_ref().is_some_and(|(at, _)| update::list_fresh(*at, std::time::Instant::now()));
        if fresh || self.versions.rx.is_some() || !self.root.packaged {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(update::releases().map_err(|e| format!("{e:#}")));
        });
        self.versions.error = None;
        self.versions.rx = Some(rx);
    }

    /// The list's answer; a version asked for meanwhile (the card's "Back to") asked about.
    fn poll_versions(&mut self) {
        let Some(rx) = &self.versions.rx else { return };
        let answer = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the read ended without an answer".to_owned()),
        };
        self.end_versions(answer, std::time::Instant::now());
    }

    fn end_versions(&mut self, answer: Result<Vec<update::Listed>, String>, now: std::time::Instant) {
        self.versions.rx = None;
        match answer {
            Ok(list) => {
                self.versions.list = Some((now, list));
                self.versions.error = None;
                if let Some(want) = self.versions.want.take() {
                    self.go_to_version(&want);
                }
            }
            Err(e) => {
                if self.versions.want.take().is_some() {
                    self.say(fmt(self.t("upd_list_failed"), &[&e]), Kind::Warning);
                }
                self.versions.error = Some(e);
            }
        }
    }

    /// The card's "Back to": the version of before, found in the published list (read first if
    /// it is not fresh), then asked about as its row would.
    pub(super) fn back_to(&mut self, version: String) {
        let fresh = self.versions.list.as_ref().is_some_and(|(at, _)| update::list_fresh(*at, std::time::Instant::now()));
        if fresh {
            self.go_to_version(&version);
        } else {
            self.versions.want = Some(version);
            self.load_versions();
        }
    }

    fn go_to_version(&mut self, version: &str) {
        let found = self.versions.list.as_ref().and_then(|(_, list)| list.iter().find(|l| l.release.version_text() == version).cloned());
        match found {
            Some(l) => self.ask_version(&l),
            None => self.say(fmt(self.t("m_back_missing"), &[version]), Kind::Warning),
        }
    }

    /// DLSS INT8 turned on: at once where its package is here and checked (each file's SHA-256, kept
    /// as checked); where its files are still being checked, once they are ([`App::poll_int8_on`]);
    /// never over files the launcher did not put there (said); else after its question (who made it,
    /// where from, its size, the folder), which installs it and turns it on.
    pub(super) fn int8_on(&mut self) {
        let Some(layer) = self.root.layer.clone() else { return };
        let dir = dlssint8::folder(&layer);
        let st = dlssint8::state(&layer.bin);
        if !st.foreign.is_empty() {
            self.say(fmt(self.t("m_int8_foreign"), &[&st.foreign.join(", "), &dir.display().to_string()]), Kind::Warning);
            return;
        }
        match st.installed {
            Some(true) => {
                self.s.set(dlssint8::KEY, "on");
                return;
            }
            // Its files being checked (a thread of their own): looked at again once they are.
            None => {
                self.int8_pending = Some(std::time::Instant::now());
                return;
            }
            Some(false) => {}
        }
        let mb = dlssint8::SIZE.div_ceil(1_000_000).to_string();
        // NVIDIA Streamline comes with it where its frame generation is asked for and it is not here.
        let streamline = if dlssint8::needs_streamline(&self.s, Some(&layer)) {
            let gap = if self.chinese() { "" } else { " " };
            format!("{gap}{}", self.t("m_int8_get_sl"))
        } else {
            String::new()
        };
        let ask = fmt(self.t("m_int8_get"), &[dlssint8::VERSION, dlssint8::author(), &mb, dlssint8::URL, &dir.display().to_string(), &streamline]);
        self.ask_detail(ask, self.t("m_int8_av"), Kind::Question, Then::DlssInt8);
    }

    /// DLSS INT8 asked for while its files were being checked: on (or its question) once they are.
    fn poll_int8_on(&mut self) {
        let Some(since) = self.int8_pending else { return };
        let Some(layer) = self.root.layer.clone() else {
            self.int8_pending = None;
            return;
        };
        let checked = dlssint8::installed_cached(&dlssint8::folder(&layer)).is_some();
        match int8_wait(checked, dlssint8::warming(), since.elapsed()) {
            Int8Wait::Wait => {}
            Int8Wait::Go => {
                self.int8_pending = None;
                self.int8_on();
            }
            // The check ended with no answer (a file held by another program) or took too long: said,
            // and the switch left as it was.
            Int8Wait::GiveUp => {
                self.int8_pending = None;
                self.say(self.t("m_int8_unchecked"), Kind::Warning);
            }
        }
    }

    /// The question for a version of the list: the update for a newer one; for an older one or
    /// this one again, a clean install, with what stays, the backup's folder and, going back,
    /// the risk of an older version reading newer files.
    pub(super) fn ask_version(&mut self, l: &update::Listed) {
        if self.task.is_some() {
            return;
        }
        self.ask_version_as(l, false);
    }

    /// [`App::ask_version`], a newer one installed clean (`clean`: its files put in place of these,
    /// which go to a backup) instead of over the folder.
    pub(super) fn ask_version_as(&mut self, l: &update::Listed, clean: bool) {
        if self.task.is_some() {
            return;
        }
        let rel = l.release.clone();
        let mb = (l.size.unwrap_or(18 << 20) as f64 / f64::from(1u32 << 20)).round().max(1.0);
        let (from, to) = (self.root.version.clone(), rel.version_text());
        match update::act_of(&from, &rel) {
            update::Act::Update if !clean => {
                let ask = fmt(self.t("m_update"), &[&from, &to, &format!("{mb:.0}")]);
                self.ask(ask, Kind::Question, Then::Update(rel));
            }
            act => self.ask_clean(rel, mb, act),
        }
    }

    /// A clean install of `rel` asked (`mb` its zip): newer (a clean update), the same again, or older
    /// (said to be riskier); the backup folder in its detail, with the older backups' pruning. A careful
    /// question: its yes says what it does, its other button Cancel, and Enter is not its yes.
    fn ask_clean(&mut self, rel: Release, mb: f64, act: update::Act) {
        let (from, to) = (self.root.version.clone(), rel.version_text());
        let backup = clean::backup_dir(&self.root.dir, &from, &paths::stamp_now());
        let mut ask = if act == update::Act::Reinstall { fmt(self.t("m_reinstall"), &[&to, &format!("{mb:.0}")]) } else { fmt(self.t("m_clean"), &[&from, &to, &format!("{mb:.0}")]) };
        if act == update::Act::Back {
            ask = format!("{ask}\n\n{}", self.t("m_clean_older"));
        }
        let detail = format!("{}\n{}", fmt(self.t("m_clean_detail"), &[&backup.display().to_string()]), fmt(self.t("m_clean_pruned"), &[&clean::KEEP_BACKUPS.to_string()]));
        let verb = match act {
            update::Act::Update => "b_clean_now",
            update::Act::Reinstall => "b_ver_reinstall",
            update::Act::Back => "b_ver_back",
        };
        let labels = (self.t(verb), self.t("b_cancel"));
        self.ask_careful(ask, detail, if act == update::Act::Back { Kind::Warning } else { Kind::Question }, Then::Clean(rel, backup));
        if let Some(d) = self.dialogs.back_mut() {
            d.labels = Some(labels);
        }
    }

    /// The new version installed clean (Settings' card): its files in place of these, which go to a
    /// backup; nothing the new one lacks is left behind.
    pub(super) fn on_clean_update(&mut self) {
        if self.task.is_some() {
            return;
        }
        let Some(rel) = self.check.release().cloned() else {
            self.start_check(true);
            return;
        };
        if self.clean_size_rx.is_some() {
            return;
        }
        // The zip's size asked of its server off the window's thread; the question when it answers.
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let bytes = clancy_net::size(&rel.zip_url()).unwrap_or(18 << 20);
            let _ = tx.send((rel, bytes));
        });
        self.clean_size_rx = Some(rx);
    }

    fn poll_clean_size(&mut self) {
        let Some(rx) = &self.clean_size_rx else { return };
        let Ok((rel, bytes)) = rx.try_recv() else { return };
        self.clean_size_rx = None;
        // A task begun meanwhile (an update, another install): not asked over it.
        if self.task.is_some() {
            return;
        }
        let mb = ((bytes as f64) / f64::from(1u32 << 20)).round().max(1.0);
        self.ask_clean(rel, mb, update::Act::Update);
    }

    fn on_update(&mut self) {
        let Some(rel) = self.check.release().cloned() else {
            self.start_check(true);
            return;
        };
        let bytes = clancy_net::size(&rel.zip_url()).unwrap_or(18 << 20);
        let mb = ((bytes as f64) / f64::from(1u32 << 20)).round().max(1.0);
        let ask = fmt(self.t("m_update"), &[&self.root.version, &rel.version_text(), &format!("{mb:.0}")]);
        self.ask(ask, Kind::Question, Then::Update(rel));
    }

    fn keys(&mut self, ctx: &egui::Context) -> bool {
        // `--search`: the box opens with its words as soon as nothing else is being asked.
        if self.search.start.is_some()
            && self.dialogs.is_empty()
            && let Some(text) = self.search.start.take()
        {
            self.open_search(ctx);
            self.search.text = text;
        }
        self.open_changed_when_free(ctx);
        // Ctrl+K and Ctrl+F open the search (taken here, before a text field can use them).
        let (k, f) = ctx.input_mut(|i| {
            if i.modifiers.alt {
                return (false, false);
            }
            (i.consume_key(egui::Modifiers::CTRL, egui::Key::K), i.consume_key(egui::Modifiers::CTRL, egui::Key::F))
        });
        if k || f {
            self.open_search(ctx);
        }
        let play = enter_plays(ctx);
        // Over the search the page keys are not taken (nor Enter: it is the box's); nor while Clancy's
        // keys wait for a key (Enter or Ctrl may be the one taken).
        let searching = self.search.open || self.changed.open || self.keys.wait.is_some();
        ctx.input(|i| {
            if i.modifiers.ctrl && !i.modifiers.alt && !searching {
                let keys = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8];
                let order = [HOME, GRAPHICS, PERFORMANCE, CONTROLS, MODS, SAVES, SETTINGS, SUPPORT];
                for (n, k) in keys.iter().enumerate() {
                    if i.key_pressed(*k) {
                        let page = order[n];
                        if page == MODS && self.page != MODS {
                            self.first_mods_tab();
                        }
                        self.page = page;
                    }
                }
                if i.key_pressed(egui::Key::PageDown) {
                    let pos = order.iter().position(|&p| p == self.page).unwrap_or(0);
                    self.page = order[(pos + 1) % order.len()];
                }
                if i.key_pressed(egui::Key::PageUp) {
                    let pos = order.iter().position(|&p| p == self.page).unwrap_or(0);
                    self.page = order[(pos + order.len() - 1) % order.len()];
                }
            }
        });
        play && !searching && !egui::Popup::is_any_open(ctx) && self.task.is_none() && self.preparing.as_ref().is_none_or(|p| p.behind) && !self.prep.asking() && self.dialogs.is_empty() && !self.show_playtime_history && !self.home_checks_open && !self.mcat.linking() && !self.picking()
    }

    pub(super) fn show_playtime_history(&mut self, ctx: &egui::Context) {
        let now = std::time::Instant::now();
        let pt = self.playtime.snapshot(now);
        let active_started = self.playtime.active_started_unix();
        let sessions = self.playtime.sessions();
        let count = sessions.len() + usize::from(pt.session_secs.is_some());
        let title = self.t("playtime_history_title").to_owned();
        let summary = fmt(
            self.t("playtime_history_summary"),
            &[&crate::playtime::format_total(pt.total_secs), &count.to_string()],
        );
        let active_label = self.t("playtime_active").to_owned();
        let empty_label = self.t("playtime_history_empty").to_owned();
        let close_label = self.t("playtime_history_close").to_owned();
        let mut close = false;
        let frame = egui::Frame::new()
            .fill(c::CARD)
            .stroke(Stroke::new(1.0, c::CARD_LINE))
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(egui::Margin::same(20));
        let shown = egui::Modal::new(egui::Id::unique("playtime_history"))
            .frame(frame)
            .backdrop_color(c::BACKDROP)
            .show(ctx, |ui| {
                let w = (ctx.content_rect().width() - 120.0).clamp(320.0, 520.0);
                ui.set_width(w);
                ui.label(RichText::new(&title).font(head_font(18.0)).color(c::TEXT));
                ui.label(RichText::new(&summary).font(desc()).color(c::SUB));
                ui.add_space(12.0);
                if pt.session_secs.is_none() && sessions.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&empty_label).font(body()).color(c::SUB)).wrap());
                } else {
                    egui::ScrollArea::vertical()
                        .max_height((ctx.content_rect().height() - 280.0).clamp(140.0, 340.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if let (Some(sess), Some(started_unix)) = (pt.session_secs, active_started) {
                                let row = ui.horizontal(|ui| {
                                    ui.set_min_height(30.0);
                                    let (dot, _) = ui.allocate_exact_size(vec2(12.0, 28.0), Sense::hover());
                                    ui.painter().circle_filled(dot.center(), 4.0, c::GOOD);
                                    ui.label(RichText::new(paths::local_time(started_unix)).font(body()).color(c::TEXT));
                                    ui.label(RichText::new(&active_label).font(desc()).color(c::GOOD));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(RichText::new(crate::playtime::format_session(sess)).font(strong()).color(c::TEXT));
                                    });
                                });
                                ui.painter().hline(row.response.rect.x_range(), row.response.rect.bottom() + 0.5, Stroke::new(1.0, c::LINE));
                            }
                            for (i, rec) in sessions.iter().enumerate() {
                                let started = paths::local_time(rec.started_unix);
                                let ended = paths::local_time(rec.ended_unix);
                                let tip = format!("{started} \u{2192} {ended}");
                                let row = ui.horizontal(|ui| {
                                    ui.set_min_height(28.0);
                                    ui.label(RichText::new(&started).font(body()).color(c::SUB)).on_hover_text(&tip);
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(RichText::new(crate::playtime::format_total(rec.duration_secs)).font(strong()).color(c::TEXT))
                                            .on_hover_text(&tip);
                                    });
                                });
                                if i + 1 < sessions.len() {
                                    ui.painter().hline(row.response.rect.x_range(), row.response.rect.bottom() + 0.5, Stroke::new(1.0, c::LINE));
                                }
                            }
                        });
                }
                ui.add_space(16.0);
                ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::right_to_left(Align::Center), |ui| {
                    if button(ui, &close_label, true, 96.0, 32.0).clicked() {
                        close = true;
                    }
                });
            });
        if close || shown.should_close() {
            self.show_playtime_history = false;
        }
    }

    /// Returns the active sub-tab index (switched via the left category column on non-Home pages).
    fn sub_tabs(&mut self, _ui: &mut egui::Ui, page: usize) -> usize {
        self.subs[page]
    }

    /// The central stage over the vector skyline: Home renders the hero + floating right card;
    /// every other page renders the 2-column category + translucent glass body layout.
    fn page_panel(&mut self, ui: &mut egui::Ui) {
        let here = (self.page, self.subs[self.page]);
        let moved = self.visit.0 != here;
        if moved {
            self.visit = (here, Vec::new());
            self.mods_view = None;
        }
        let is_home = self.page == HOME;
        let page = self.page;
        let (_, name_key, _) = PAGES[page];
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            let stage = ui.max_rect();
            art::paint_stage(ui.painter(), stage, if is_home { 1.0 } else { 0.55 });
            if is_home {
                self.home_stage(ui, moved);
            } else {
                let avail_w = stage.width();
                let cat_w = if avail_w >= 1400.0 { 260.0 } else if avail_w >= 880.0 { 244.0 } else { 200.0 };
                let left_rect = Rect::from_min_size(stage.min, vec2(cat_w, stage.height()));
                let right_rect = Rect::from_min_max(pos2(stage.left() + cat_w, stage.top()), stage.max);
                // Left category column over the translucent skyline.
                ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect), |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin { left: 24, right: 16, top: 28, bottom: 20 })
                        .show(ui, |ui| {
                            ui.set_min_size(vec2((cat_w - 40.0).max(100.0), (stage.height() - 48.0).max(0.0)));
                            ui.label(RichText::new(self.t(name_key).to_uppercase()).font(cond(20.0)).color(c::TEXT));
                            ui.add_space(16.0);
                            let parts = parts_of(page);
                            if !parts.is_empty() {
                                for (idx, pkey) in parts.iter().enumerate() {
                                    let sel = self.subs[page] == idx;
                                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
                                    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, sel, self.t(pkey)));
                                    let fill = if sel {
                                        Color32::from_rgba_unmultiplied(0x9E, 0x36, 0x3D, 0x38)
                                    } else if resp.hovered() {
                                        Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x18)
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    ui.painter().rect_filled(r, CornerRadius::same(R_SM), fill);
                                    if sel {
                                        ui.painter().rect_filled(Rect::from_min_size(r.left_top(), vec2(3.0, r.height())), CornerRadius::ZERO, c::ACCENT_BAR);
                                    }
                                    paint_text(ui, pos2(r.left() + 14.0, r.center().y), Align2::LEFT_CENTER, self.t(pkey), strong(), if sel || resp.hovered() { c::TEXT } else { c::NAV_TEXT });
                                    if resp.has_focus() {
                                        focus_ring(ui, r, R_SM);
                                    }
                                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                        self.subs[page] = idx;
                                        ui.ctx().request_repaint();
                                    }
                                    ui.add_space(4.0);
                                }
                            } else {
                                let (id, _, _) = PAGES[page];
                                ui.add(egui::Label::new(RichText::new(self.t(&format!("sub_{id}"))).font(desc()).color(c::SUB)).wrap());
                            }
                            ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                                ui.spacing_mut().item_spacing.y = 6.0;
                                if quiet_link(ui, "Discord").clicked() {
                                    paths::open(paths::DISCORD_URL);
                                }
                                if quiet_link(ui, self.t("b_support_us")).clicked() {
                                    self.page = SUPPORTERS;
                                }
                            });
                        });
                });
                // Right translucent glass body with all existing controls.
                ui.scope_builder(egui::UiBuilder::new().max_rect(right_rect), |ui| {
                    egui::Frame::new()
                        .fill(c::PAGE_GLASS)
                        .inner_margin(egui::Margin { left: 28, right: 16, top: 14, bottom: 12 })
                        .show(ui, |ui| {
                            ui.set_min_size(ui.available_size());
                            let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                            if moved {
                                area = area.vertical_scroll_offset(0.0);
                            }
                            area.show(ui, |ui| {
                                let avail = (ui.available_width() - 18.0).max(320.0);
                                let content_w = avail.min(960.0);
                                let side_pad = ((avail - content_w) * 0.5).max(0.0);
                                ui.horizontal(|ui| {
                                    if side_pad > 0.0 {
                                        ui.add_space(side_pad);
                                    }
                                    ui.vertical(|ui| {
                                        ui.set_width(content_w);
                                        ui.add_space(4.0);
                                        self.draw_page(ui);
                                        ui.add_space(20.0);
                                    });
                                });
                            });
                        });
                });
            }
        });
        self.stop_captures_elsewhere();
    }

    /// The open page's body inside the right glass column.
    fn draw_page(&mut self, ui: &mut egui::Ui) {
        match self.page {
            HOME => self.page_home(ui),
            GRAPHICS => self.page_graphics(ui),
            PERFORMANCE => self.page_performance(ui),
            CONTROLS => self.page_controls(ui),
            SAVES => self.page_saves(ui),
            MODS => self.page_game_mods(ui),
            SUPPORT => self.page_support(ui),
            SETTINGS => self.page_settings(ui),
            _ => self.page_supporters(ui),
        }
    }

    /// A key is waited for (the native controls' or Clancy's) only while its editor is in sight: the
    /// Controls page, on its keys.
    fn stop_captures_elsewhere(&mut self) {
        if (self.page, self.subs[self.page]) != (CONTROLS, PART_KEYS) {
            self.key_wait = None;
            self.keys.wait = None;
        }
    }
}

use egui::Widget as _;

impl eframe::App for App {
    /// The pointer's buttons are left out for a moment after a result of the search was chosen with
    /// the pointer, so that the second click of a double click does not land on the page it goes to.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.drop_held_clicks(raw_input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        crate::startfail::frame();
        let ctx = ui.ctx().clone();
        self.first_frames(&ctx);
        self.poll(&ctx);
        self.hold_close(&ctx);
        let enter = self.keys(&ctx);
        // Top header bar (brand, Search, Changed, Playtime, Version/Update, Language),
        // bottom navigation bar + full-height PLAY button, optional progress strip when busy.
        egui::Panel::top("header").exact_size(42.0).frame(egui::Frame::new().fill(c::HEADER)).show(ui, |ui| self.header(ui, &ctx));
        egui::Panel::bottom("footer").exact_size(84.0).frame(egui::Frame::new().fill(c::BASE)).show(ui, |ui| self.footer(ui, &ctx));
        if self.task.is_some() || self.preparing.is_some() {
            egui::Panel::bottom("progress_strip").exact_size(36.0).frame(egui::Frame::new().fill(c::HEADER)).show(ui, |ui| self.progress_strip(ui));
        }
        self.page_panel(ui);
        // What the search asked of the page: its light, or its search for the row, goes on.
        after_page(&ctx);
        self.s.set("last_tab", PAGES[self.page].0);
        if enter && self.root.layer.is_some() {
            self.play(&ctx, 0);
        }
        if self.home_checks_open && self.dialogs.is_empty() {
            self.show_home_checks(&ctx);
        }
        if self.show_playtime_history && self.dialogs.is_empty() {
            self.show_playtime_history(&ctx);
        }
        if self.mcat.linking() && self.dialogs.is_empty() {
            self.show_mod_link_modal(&ctx);
            self.show_import_url_modal(&ctx);
        }
        self.show_search(&ctx);
        self.show_changed(&ctx);
        if let Some(then) = self.show_dialog(&ctx) {
            self.run(then, &ctx);
            ctx.request_repaint();
        }
        if self.s != self.saved {
            self.save_choices();
        }
        self.window_frame_edges(&ctx);
    }
}

/// What the native engine does not have (MVFG, the exclusive full screen) is not offered for a game in it. One chosen before stays in the
/// list, saying whose it is, so that it is not lost for the normal engine.
fn without_normal_only(mut pairs: Vec<(String, String)>, chosen: &str, word: &str) -> Vec<(String, String)> {
    pairs.retain_mut(|(value, label)| {
        if !(value.starts_with("mvfg ") || value == "fullscreen") {
            return true;
        }
        *label = format!("{label} ({word})");
        value == chosen
    });
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_native_engine_lacks_is_not_offered_for_it() {
        let pairs = || ["off", "mvfg 2x", "mvfg 3x", "dlss 2x"].map(|v| (v.to_owned(), v.to_owned())).to_vec();
        let of = |chosen| super::without_normal_only(pairs(), chosen, "normal").into_iter().map(|(v, l)| format!("{v}={l}")).collect::<Vec<_>>();
        assert_eq!(of("off"), ["off=off", "dlss 2x=dlss 2x"]);
        assert_eq!(of("mvfg 3x"), ["off=off", "mvfg 3x=mvfg 3x (normal)", "dlss 2x=dlss 2x"]);
    }

    #[test]
    fn the_default_cap_is_30_and_the_benchmark_aims_at_the_players_cap() {
        assert!(same_choice("frame_rate", "default", "30") && same_choice("frame_rate", "30", "default"));
        assert!(!same_choice("frame_rate", "60", "default") && !same_choice("console", "default", "30"));
        let mut s = Settings::default();
        assert_eq!(s.get("frame_rate"), "30");
        assert_eq!(page_bench::bench_target(&s), 30);
        s.set("frame_rate", "45");
        assert_eq!(page_bench::bench_target(&s), 45);
        s.set("frame_rate", "60");
        assert_eq!(page_bench::bench_target(&s), 60);
        s.set("frame_rate", "120");
        assert_eq!(page_bench::bench_target(&s), 120);
    }

    /// A frame of `ctx` with `events`, a text field drawn (put in the keyboard's focus at
    /// `focus`): whether Enter played, as `keys` reads it before the page.
    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, focus: bool) -> bool {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), events, ..Default::default() };
        let mut plays = false;
        let mut text = String::from("D:\\Games\\GTA");
        let mut out = ctx.run_ui(input, |ui| {
            plays = enter_plays(ui.ctx());
            let r = ui.add(egui::TextEdit::singleline(&mut text));
            if focus {
                r.request_focus();
            }
        });
        // No window to draw it in.
        out.textures_delta.clear();
        plays
    }

    /// Enter pressed with `modifiers` held (said first, as the window says them).
    fn enter(modifiers: egui::Modifiers) -> Vec<egui::Event> {
        // Let go again in the frame, as a keyboard does: egui takes a press of a key still down for a repeat.
        let key = egui::Key::Enter;
        vec![
            egui::Event::ModifiersChanged(modifiers),
            egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers },
            egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers },
        ]
    }

    /// UX-8: Enter in the game folder's field (or the typed frame rate) ends the typing, it does
    /// not start the game; with no field in focus it is PLAY, as before.
    #[test]
    fn enter_does_not_play_while_a_text_field_has_the_keyboard() {
        let none = egui::Modifiers::NONE;
        // Typing in the field: its Enter is the field's.
        let ctx = egui::Context::default();
        frame(&ctx, Vec::new(), true);
        frame(&ctx, Vec::new(), false);
        assert!(ctx.text_edit_focused());
        assert!(!frame(&ctx, enter(none), false));
        // No field in focus: Enter plays; with a modifier it does not.
        let ctx = egui::Context::default();
        frame(&ctx, Vec::new(), false);
        assert!(frame(&ctx, enter(none), false));
        assert!(!frame(&ctx, enter(egui::Modifiers::CTRL), false));
        // An Enter held on (after it chose a search result) repeats: that does not play.
        let ctx = egui::Context::default();
        frame(&ctx, Vec::new(), false);
        let down = || vec![egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: none }];
        assert!(frame(&ctx, down(), false));
        assert!(!frame(&ctx, down(), false));
    }

    #[test]
    fn a_new_folder_is_offered_the_agility_sdk_fsr_and_xess_and_dlss_on_nvidia_only() {
        use deps::Set::*;
        assert_eq!(deps_bundle(false, false, false, false, false), vec![Agility, Fsr, Xess]);
        assert_eq!(deps_bundle(false, false, false, false, true), vec![Agility, Fsr, Dlss, Xess]);
        assert_eq!(deps_bundle(false, true, true, true, true), vec![Agility]);
        assert_eq!(deps_bundle(true, false, true, true, true), vec![Fsr]);
        // Intel's XeSS with the rest, on any card, where it is not here.
        assert_eq!(deps_bundle(true, true, false, true, false), vec![Xess]);
        assert!(deps_bundle(true, true, true, true, true).is_empty());
        // No DLSS for a card that is not NVIDIA's, whatever is here.
        assert!(!deps_bundle(false, false, false, false, false).contains(&Dlss));
    }

    /// The bundle fetched in its order: the Agility SDK's failure stops it (the game would not
    /// start); FSR's, DLSS's or XeSS's is said and the rest is fetched, and it ends well (PLAY's Play
    /// now still offered).
    #[test]
    fn only_the_agility_sdk_stops_the_bundle_where_it_fails() {
        use deps::Set::{Agility, Dlss, Fsr, Xess};
        let told = |e: anyhow::Error| format!("{e:#}");
        let fails = |bad: deps::Set| {
            move |set: deps::Set| if set == bad { Err(anyhow::anyhow!("{set:?} broke")) } else { Ok(vec![format!("{set:?} done")]) }
        };
        let all = [Agility, Fsr, Dlss, Xess];
        // XeSS (last) or FSR failing: the rest fetched, said, and a good end.
        let got = fetch_sets(&all, fails(Xess), told, "not fetched:").unwrap();
        assert_eq!(got, ["Agility done", "Fsr done", "Dlss done", "not fetched: Xess broke"]);
        let got = fetch_sets(&all, fails(Fsr), told, "not fetched:").unwrap();
        assert_eq!(got, ["Agility done", "not fetched: Fsr broke", "Dlss done", "Xess done"]);
        // The Agility SDK failing: stopped there.
        let mut asked = Vec::new();
        let err = fetch_sets(&all, |set| {
            asked.push(set);
            if set == Agility { Err(anyhow::anyhow!("no SDK")) } else { Ok(Vec::new()) }
        }, told, "not fetched:").unwrap_err();
        assert_eq!((asked, err.as_str()), (vec![Agility], "no SDK"));
        // One file asked (a Status row's Get, SDL, Streamline...), or every one failing: an error, never
        // "downloaded and checked" of nothing.
        assert_eq!(fetch_sets(&[Xess], fails(Xess), told, "not fetched:"), Err("Xess broke".to_owned()));
        let none = fetch_sets(&[Fsr, Xess], |set| Err(anyhow::anyhow!("{set:?} broke")), told, "not fetched:");
        assert_eq!(none, Err("Fsr broke\nXess broke".to_owned()));
        // One fetched and one failing: a good end, the failure said among the lines.
        assert_eq!(fetch_sets(&[Fsr, Xess], fails(Xess), told, "not fetched:"), Ok(vec!["Fsr done".to_owned(), "not fetched: Xess broke".to_owned()]));
    }

    /// A launcher folder of its own in the temp folder: `bin\clancy.exe` (an empty file, never
    /// run here) and a game folder that passes PLAY's first checks, without the Agility SDK.
    pub(super) fn folder(name: &str) -> (PathBuf, App) {
        let dir = std::env::temp_dir().join(format!("clancy-launcher-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let game = dir.join("game");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(dir.join("bin").join("clancy.exe"), b"").unwrap();
        // Big enough to be no placeholder (1 MB), with the package the game opens first.
        std::fs::File::create(game.join(paths::GAME_EXE)).unwrap().set_len(2 << 20).unwrap();
        std::fs::write(game.join("appdata0.rpf"), b"RPF").unwrap();
        // No hardware thread (it would run clancy.exe), no NVIDIA, no animations.
        let mut app = App::with(Root::at(&dir), Some("en".into()), Some(1), None, false);
        app.s.set("game_dir", game.display().to_string());
        // The tests' game has no MicrosoftGame.config: its word on the weather fix is a test's own.
        app.weather_said = true;
        app.s.set("memory_check", "off");
        app.s.set("update_check", "off");
        app.s.set("saves_import", "done");
        (dir, app)
    }

    /// D1: no question about the DLLs when the window opens; PLAY with the Agility SDK missing
    /// asks to download it (and FSR), shows Home's status, and starts nothing; the download
    /// done is said, and the game is not started by itself.
    /// A question whose yes undoes something says what it does, its other button is Cancel, and
    /// Enter is not its yes (closing the game, deleting the cache, resetting).
    /// B1: this folder's game open at PLAY: closing it is asked with "Close the game", a careful
    /// question (Enter, the one that pressed PLAY, is not its yes).
    #[test]
    fn the_game_already_open_is_not_closed_by_plays_enter() {
        let (dir, mut app) = folder("running-here");
        app.ask_end_running(vec![42]);
        let d = app.dialogs.back().unwrap();
        assert!(d.careful && d.kind == Kind::Warning && d.text == app.t("m_running_here"));
        assert!(matches!(&d.yes, Then::EndGame(p) if *p == vec![42]) && matches!(d.no, Then::Nothing));
        assert_eq!(d.labels, Some((app.t("b_end_now"), app.t("b_cancel"))));
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// B3: the saves' card, answered after this folder got saves of its own: asked before they are
    /// replaced (carefully), and replaced as the Saves page does: these backed up first, and found
    /// again whole in the backup.
    #[test]
    fn saves_found_by_now_are_backed_up_before_they_are_replaced() {
        let (dir, mut app) = folder("saves-now");
        std::fs::write(Path::new(app.s.get("game_dir")).join("MicrosoftGame.config"), "<Config><TitleId>7952987A</TitleId></Config>").unwrap();
        let layer = app.root.layer.clone().unwrap();
        let saves = layer.data.join("7952987A").join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(saves.join("save0.dat"), b"mine").unwrap();
        let other = dir.join("other");
        let theirs = other.join("data").join("7952987A").join("saves");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join("save0.dat"), b"theirs").unwrap();
        app.copy_saves_from(other.clone());
        assert_eq!(app.dialogs.len(), 1);
        let d = app.dialogs.pop_back().unwrap();
        assert!(d.careful);
        assert_eq!(d.labels, Some((app.t("b_replace"), app.t("b_cancel"))));
        assert!(matches!(&d.yes, Then::ImportSaves(f) if *f == other.join("data").join("7952987A")), "the Saves page's way, not a copy over");
        // Answered yes: the other folder's saves here, these in a backup, whole.
        app.run(d.yes, &egui::Context::default());
        assert_eq!(std::fs::read(saves.join("save0.dat")).unwrap(), b"theirs");
        let mut kept = Vec::new();
        let mut stack = vec![layer.home.join("backups")];
        while let Some(at) = stack.pop() {
            for e in std::fs::read_dir(&at).into_iter().flatten().flatten() {
                if e.path().is_dir() {
                    stack.push(e.path());
                } else if e.file_name() == "save0.dat" {
                    kept.push(std::fs::read(e.path()).unwrap());
                }
            }
        }
        assert_eq!(kept, [b"mine".to_vec()], "the saves of before, in the backup");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_question_that_undoes_says_its_verb_and_enter_is_not_its_yes() {
        let (dir, mut app) = folder("verb");
        app.ask_verb("x", "b_end_now", Then::Nothing);
        let d = app.dialogs.back().unwrap();
        assert!(d.careful && d.ask == Ask::YesNo);
        assert_eq!(d.labels, Some((app.t("b_end_now"), app.t("b_cancel"))));
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_dlls_are_asked_for_at_play_not_at_the_start() {
        let (dir, mut app) = folder("play-deps");
        assert!(app.root.layer.is_some() && !app.ok());
        let ctx = egui::Context::default();
        for _ in 0..4 {
            app.first_frames(&ctx);
        }
        assert!(app.dialogs.is_empty(), "a question at the start");
        app.play(&ctx, 0);
        assert_eq!(app.dialogs.len(), 1);
        let d = app.dialogs.front().unwrap();
        assert_eq!(d.text, app.t("m_deps_first"));
        assert!(d.ask == Ask::YesNo);
        assert!(matches!(&d.yes, Then::DepsForPlay(sets) if *sets == vec![deps::Set::Agility, deps::Set::Fsr, deps::Set::Xess]));
        assert!(matches!(d.no, Then::Nothing));
        assert_eq!(app.page, HOME);
        assert!(app.status_open);
        // The download (as its thread would end it), from that question: ready, and playing offered
        // (its own buttons), never started by itself.
        app.play_after_deps = true;
        app.dialogs.clear();
        let (tx, rx) = channel();
        tx.send(Ok(vec!["D3D12Core.dll".to_owned()])).unwrap();
        app.task = Some(Task { work: Work::Deps(vec![deps::Set::Agility]), progress: Arc::new(Mutex::new(String::new())), done: rx });
        app.poll(&ctx);
        assert!(app.task.is_none() && !app.play_after_deps);
        let d = app.dialogs.front().unwrap();
        assert_eq!((d.text.as_str(), d.detail.as_str()), (app.t("m_deps_ready"), "D3D12Core.dll"));
        assert!(matches!(d.yes, Then::Play(0)) && matches!(d.no, Then::Nothing));
        assert_eq!(d.labels, Some((app.t("b_play_now"), app.t("b_later"))));
        // Fetched from elsewhere (Home's button): said, and PLAY waits for the player.
        app.dialogs.clear();
        let (tx, rx) = channel();
        tx.send(Ok(vec!["D3D12Core.dll".to_owned()])).unwrap();
        app.task = Some(Task { work: Work::Deps(vec![deps::Set::Agility]), progress: Arc::new(Mutex::new(String::new())), done: rx });
        app.poll(&ctx);
        assert!(app.task.is_none());
        assert_eq!(app.dialogs.len(), 1);
        let d = app.dialogs.front().unwrap();
        assert!(d.text.starts_with(app.t("m_deps_done").split('{').next().unwrap()));
        assert!(matches!(d.yes, Then::Nothing));
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// UX-2: the downloads' question is its title, then its size, and the technical words small
    /// under them.
    #[test]
    fn the_downloads_question_is_a_title_with_its_size_under_it() {
        for lang in Lang::ALL {
            let (title, rest) = first_sentence(text(lang, "m_deps_first"));
            assert!(!title.is_empty() && title.chars().count() <= 140, "{}: {title}", lang.code());
            assert!(rest.contains("195") && rest.contains("315"), "{}: its size: {rest}", lang.code());
            assert!(text(lang, "m_deps_first_detail").contains("SHA-256"), "{}", lang.code());
            assert!(!text(lang, "m_deps_first").contains("SHA-256"), "{}", lang.code());
        }
    }

    /// 3.2: a dialog of every kind is drawn (a glyph on a disc, its title in bold, its detail), and
    /// answered by Enter.
    #[test]
    fn every_kind_of_dialog_is_drawn_and_answered() {
        let (dir, mut app) = folder("dialogs");
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        for (n, kind) in [Kind::Info, Kind::Question, Kind::Warning, Kind::Error].into_iter().enumerate() {
            app.ask_detail("Is this a title? Then the rest of it, longer.", "The technical words.", kind, Then::Nothing);
            app.say("One sentence only.", kind);
            for _ in 0..2 {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| {
                    assert!(app.show_dialog(ui.ctx()).is_none());
                });
                out.textures_delta.clear();
            }
            // Enter answers the first, then the second.
            for _ in 0..2 {
                let enter = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), events: vec![enter], ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| {
                    app.show_dialog(ui.ctx());
                });
                out.textures_delta.clear();
            }
            assert!(app.dialogs.is_empty(), "kind {n} left a dialog");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A clean install (a newer version, the same again, an older one) is never started by Enter: a
    /// careful question, its yes saying what it does, the older backups' pruning said.
    #[test]
    fn a_clean_install_is_not_started_by_enter() {
        let (dir, mut app) = folder("clean-enter");
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        app.root.version = "1.9.9".to_owned();
        let enter = || {
            let event = |pressed| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
            vec![event(true), event(false)]
        };
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), events, ..Default::default() };
            let mut led = None;
            let mut out = ctx.run_ui(input, |ui| {
                if let Some(then) = app.show_dialog(ui.ctx()) {
                    led = Some(then);
                }
            });
            out.textures_delta.clear();
            led
        };
        for (tag, act, verb) in [("v1.9.10", update::Act::Update, "b_clean_now"), ("v1.9.9", update::Act::Reinstall, "b_ver_reinstall"), ("v1.9.7", update::Act::Back, "b_ver_back")] {
            app.ask_clean(update::release_of_tag(tag).unwrap(), 20.0, act);
            let d = app.dialogs.back().unwrap();
            assert!(d.careful && matches!(d.yes, Then::Clean(..)), "{tag}");
            assert_eq!(d.labels, Some((app.t(verb), app.t("b_cancel"))), "{tag}");
            assert!(d.detail.contains(&fmt(app.t("m_clean_pruned"), &[&clean::KEEP_BACKUPS.to_string()])), "{tag}: {}", d.detail);
            frame(&mut app, Vec::new());
            let led = frame(&mut app, enter());
            assert!(matches!(led, Some(Then::Nothing)), "{tag}: Enter started a clean install");
            assert!(app.dialogs.is_empty());
        }
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The suggestion with DLSS INT8 taken: the switch is not turned on by its line while the package
    /// is not here: its own question comes (who made it, where from, its size), which installs it and
    /// turns it on; the suggestion's other lines are applied at once.
    /// The suggestion's DLSS INT8 waiting for its files' check: on (or its question) once checked;
    /// given up, and said, when the check ended with no answer or a minute went by.
    #[test]
    fn the_suggestions_dlss_int8_waits_for_its_check_but_not_for_ever() {
        use std::time::Duration;
        assert_eq!(int8_wait(true, true, Duration::ZERO), Int8Wait::Go);
        assert_eq!(int8_wait(true, false, Duration::from_secs(90)), Int8Wait::Go);
        assert_eq!(int8_wait(false, true, Duration::from_secs(5)), Int8Wait::Wait);
        assert_eq!(int8_wait(false, false, Duration::from_secs(1)), Int8Wait::GiveUp, "the check ended unanswered");
        assert_eq!(int8_wait(false, true, INT8_WAIT_MOST), Int8Wait::GiveUp, "too long");
        // Its package not here at all: checked at once (not here), so on to its question, never pending.
        let (dir, mut app) = folder("int8-wait");
        app.int8_pending = Some(std::time::Instant::now());
        app.poll_int8_on();
        assert!(app.int8_pending.is_none());
        assert!(app.dialogs.back().is_some_and(|d| matches!(d.yes, Then::DlssInt8)));
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_suggestions_dlss_int8_comes_through_its_own_question() {
        let (dir, mut app) = folder("reco-int8");
        app.s.set("frame_rate", "30");
        app.run(Then::Reco(vec![(dlssint8::KEY, "on".to_owned()), ("frame_rate", "60".to_owned())], Vec::new()), &egui::Context::default());
        assert_eq!(app.s.get("frame_rate"), "60");
        assert!(!app.s.on(dlssint8::KEY), "on before its package is here");
        let d = app.dialogs.back().expect("its question");
        assert!(matches!(d.yes, Then::DlssInt8));
        assert!(d.text.contains(dlssint8::URL), "{}", d.text);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A new folder's first PLAY gets the suggestion for its card (said in the log and on Home); a game
    /// settings file with the player's choices, or a launcher choice of the player's, is left as it is;
    /// and it is never applied twice.
    #[test]
    fn a_new_folders_first_play_gets_the_suggestion_once_and_never_over_the_players() {
        let setup = |name: &str| {
            let (dir, mut app) = folder(name);
            std::fs::write(PathBuf::from(app.s.get("game_dir")).join("MicrosoftGame.config"), "<Game><TitleId>7952987A</TitleId></Game>").unwrap();
            app.hw = Some(card("AMD Radeon RX 7800 XT", 15.98, 2560, 1440));
            let settings = app.root.layer.as_ref().unwrap().data.join("7952987A").join("settings.ini");
            (dir, app, settings)
        };
        let want = system::recommendation(&card("AMD Radeon RX 7800 XT", 15.98, 2560, 1440));
        let upscaler = want.iter().find(|(k, _)| *k == "upscaler").map(|(_, v)| v.clone()).unwrap();
        // A new folder: applied, said, once.
        let (dir, mut app, _settings) = setup("first-reco");
        assert!(app.s.get("reco_version").is_empty());
        app.reco_on_first_play();
        assert_eq!(app.s.get("upscaler"), upscaler);
        assert_eq!(app.s.get("reco_version"), system::reco_version(app.hw.as_ref().unwrap()));
        assert_eq!(app.s.get("reco_auto"), "1");
        let log = std::fs::read_to_string(app.root.layer.as_ref().unwrap().home.join("logs").join("launcher.log")).unwrap();
        assert!(log.contains("the suggestion for AMD Radeon RX 7800 XT applied"), "{log}");
        // A second time: not again, whatever was changed since.
        app.s.set("upscaler", "fsr native");
        app.reco_on_first_play();
        assert_eq!(app.s.get("upscaler"), "fsr native");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        // The game's settings with the player's choices: nothing touched.
        let (dir, mut app, settings) = setup("first-reco-settings");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, "; mine\r\nvsync = on\r\n").unwrap();
        let before = app.s.clone();
        app.reco_on_first_play();
        assert_eq!(app.s, before);
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), "; mine\r\nvsync = on\r\n");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        // A launcher choice of the player's (the upscaler picked before the first PLAY): nothing changes.
        let (dir, mut app, _) = setup("first-reco-chosen");
        app.s.set("upscaler", "fsr performance");
        app.reco_on_first_play();
        assert!(app.s.get("reco_version").is_empty() && app.s.get("upscaler") == "fsr performance");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        // A folder whose game was started before (its start's record, a save or play.log), then the
        // launcher reset (reco_version emptied): nothing changes.
        for (what, make) in [("record", 0), ("save", 1), ("play.log", 2)] {
            let (dir, mut app, settings) = setup(&format!("first-reco-played-{what}"));
            let data = settings.parent().unwrap().to_path_buf();
            std::fs::create_dir_all(&data).unwrap();
            match make {
                0 => std::fs::write(data.join("launcher_written.ini"), "settings.resolution = default\r\n").unwrap(),
                1 => {
                    std::fs::create_dir_all(data.join("saves")).unwrap();
                    std::fs::write(data.join("saves").join("x.bin"), b"s").unwrap();
                }
                _ => {
                    let logs = app.root.layer.as_ref().unwrap().home.join("logs");
                    std::fs::create_dir_all(&logs).unwrap();
                    std::fs::write(logs.join("play.log"), "a game").unwrap();
                }
            }
            let dir_game = PathBuf::from(app.s.get("game_dir"));
            app.s.reset(&dir_game.display().to_string());
            let before = app.s.clone();
            assert_eq!(app.reco_on_first_play(), FirstReco::Go, "{what}");
            assert_eq!(app.s, before, "{what}: nothing applied");
            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
        // An NVIDIA card: the upscaler the launcher put at its first start is not the player's; applied,
        // and DLSS INT8 (where this clancy.exe has it) never turned on by itself.
        for gpu in ["NVIDIA GeForce RTX 4070", "NVIDIA GeForce RTX 3070"] {
            let (dir, mut app, _) = setup(&format!("first-reco-nv-{}", &gpu[gpu.len() - 4..]));
            app.has_nvidia = true;
            app.hw = Some(card(gpu, 11.99, 2560, 1440));
            app.caps = Some(caps::Caps::parse("dlss_int8\t1\n"));
            first_upscaler(&mut app.s, gpu);
            assert_ne!(Some(app.s.get("upscaler")), crate::settings::default_of("upscaler"), "the launcher's own first upscaler");
            assert_eq!(app.reco_on_first_play(), FirstReco::Go);
            assert_eq!(app.s.get("reco_auto"), "1", "{gpu}: applied");
            assert!(!app.s.on(dlssint8::KEY), "{gpu}: DLSS INT8 not by itself");
            assert!(app.dialogs.is_empty(), "{gpu}: nothing asked");
            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
        // A settings.ini there but not readable is not empty; missing is.
        let d = std::env::temp_dir().join(format!("clancy-first-reco-unread-{}", std::process::id()));
        std::fs::create_dir_all(d.join("settings.ini")).unwrap();
        assert!(!play::game_settings_empty(&d.join("settings.ini")), "a folder in its place: not read");
        assert!(play::game_settings_empty(&d.join("other.ini")));
        let _ = std::fs::remove_dir_all(&d);
        assert!(play::game_settings_empty(Path::new("C:\\no such\\settings.ini")));
    }

    /// The first PLAY before the PC is read: held ("reading your PC"), then on with the suggestion once
    /// it is read; given up after 15 s (written in the log), on without it, and not held again.
    #[test]
    fn the_first_play_waits_for_the_pc_to_be_read_but_not_for_ever() {
        let ctx = egui::Context::default();
        let setup = |name: &str| {
            let (dir, mut app) = folder(name);
            std::fs::write(PathBuf::from(app.s.get("game_dir")).join("MicrosoftGame.config"), "<Game><TitleId>7952987A</TitleId></Game>").unwrap();
            app.hw = None;
            // The PC being read (its answer to come).
            let (tx, rx) = channel();
            app.hw_rx = Some(rx);
            (dir, app, tx)
        };
        // Read meanwhile: held, then the suggestion applied and PLAY on.
        let (dir, mut app, _tx) = setup("first-reco-wait");
        app.play(&ctx, 0);
        assert!(app.reco_wait.is_some() && app.s.get("reco_version").is_empty(), "held");
        assert!(app.dialogs.is_empty(), "nothing asked while held");
        app.play(&ctx, 0);
        assert!(app.reco_wait.is_some(), "a second press waits too");
        app.hw = Some(card("AMD Radeon RX 7800 XT", 15.98, 2560, 1440));
        app.poll_reco_wait(&ctx);
        assert!(app.reco_wait.is_none());
        assert_eq!(app.s.get("reco_auto"), "1", "applied once read");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        // Never read in 15 s: on without it, said in the log, and not held again.
        let (dir, mut app, _tx) = setup("first-reco-wait-over");
        app.play(&ctx, 0);
        app.reco_wait = Some(std::time::Instant::now() - RECO_WAIT_MOST);
        app.poll_reco_wait(&ctx);
        assert!(app.reco_wait.is_none() && app.reco_wait_over && app.s.get("reco_version").is_empty());
        let log = std::fs::read_to_string(app.root.layer.as_ref().unwrap().home.join("logs").join("launcher.log")).unwrap();
        assert!(log.contains("the PC not read in 15 s"), "{log}");
        assert_eq!(app.reco_on_first_play(), FirstReco::Go);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Enter is never a yes to a careful question (an import, the game's options put back): its No
    /// has the keyboard, so Enter there is a no; its Yes is a click, or Tab and then Enter; and its
    /// changes scroll by the arrows and the Page keys, whatever the window's size.
    #[test]
    fn a_careful_question_is_not_answered_yes_by_enter_and_its_changes_scroll_by_the_keys() {
        let (dir, mut app) = folder("careful");
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        let detail = (0..200).map(|n| format!("Option {n}: Off  ->  On")).collect::<Vec<_>>().join("\n");
        let key = |key: egui::Key| {
            let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
            vec![event(true), event(false)]
        };
        // A frame of the window's questions with `events`: what the question led to, if it was answered.
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), events, ..Default::default() };
            let mut led = None;
            let mut out = ctx.run_ui(input, |ui| {
                if let Some(then) = app.show_dialog(ui.ctx()) {
                    led = Some(then);
                }
            });
            out.textures_delta.clear();
            led
        };
        app.ask_careful("Apply these? Some change.", detail.clone(), Kind::Question, Then::Reset);
        assert!(frame(&mut app, Vec::new()).is_none() && frame(&mut app, Vec::new()).is_none());
        assert!(app.dialogs.front().is_some_and(|d| d.careful && d.focused));
        // The arrows and the Page keys scroll the changes.
        for _ in 0..3 {
            assert!(frame(&mut app, key(egui::Key::ArrowDown)).is_none());
        }
        let after_arrows = app.dialogs.front().unwrap().scroll;
        assert!(after_arrows >= 119.0, "{after_arrows}");
        assert!(frame(&mut app, key(egui::Key::PageDown)).is_none());
        assert!(app.dialogs.front().unwrap().scroll > after_arrows);
        assert!(frame(&mut app, key(egui::Key::ArrowUp)).is_none());
        // Enter is a no, not a yes.
        let led = frame(&mut app, key(egui::Key::Enter));
        assert!(matches!(led, Some(Then::Nothing)), "Enter answered yes");
        assert!(app.dialogs.is_empty());
        // Tab to its Yes, then Enter: yes.
        app.ask_careful("Apply these? Some change.", detail, Kind::Question, Then::Reset);
        frame(&mut app, Vec::new());
        frame(&mut app, Vec::new());
        assert!(frame(&mut app, key(egui::Key::Tab)).is_none());
        let led = frame(&mut app, key(egui::Key::Enter));
        assert!(matches!(led, Some(Then::Reset)), "Tab and Enter did not say yes");
        // An ordinary question keeps its Enter as a yes.
        app.ask("Plain question?", Kind::Question, Then::Reset);
        frame(&mut app, Vec::new());
        frame(&mut app, Vec::new());
        assert!(matches!(frame(&mut app, key(egui::Key::Enter)), Some(Then::Reset)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// UX-10: OptiScaler on a card that is not NVIDIA's, and not installed, is one line (and the
    /// MFG Unlocker which stands on it the same); on an NVIDIA card both are rows.
    #[test]
    fn what_does_not_apply_here_is_one_line() {
        let (dir, mut app) = folder("na-rows");
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        let layer = app.root.layer.clone().unwrap();
        let height = |app: &mut App| {
            let mut h = 0.0;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 900.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let top = ui.cursor().top();
                app.optiscaler_cards(ui, &layer, &optiscaler::State::default());
                h = ui.cursor().top() - top;
            });
            out.textures_delta.clear();
            h
        };
        app.has_nvidia = false;
        let na = height(&mut app);
        app.has_nvidia = true;
        let rows = height(&mut app);
        assert!(na < rows * 0.6, "{na} against {rows}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A page opens at its top, and so does a sub-tab, wherever the one before was scrolled to.
    #[test]
    fn a_page_and_a_sub_tab_open_at_their_top() {
        let (dir, mut app) = folder("scroll-top");
        app.opts.cat = Some((Lang::En, None));
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        ctx.global_style_mut(|s| s.animation_time = 0.0);
        // Where the page's title is after so many frames of the page (none: out of sight).
        let clock = std::cell::Cell::new(0.0);
        let title = |app: &mut App, frames: usize| {
            fn find(shape: &egui::epaint::Shape, words: &str) -> Option<f32> {
                match shape {
                    egui::epaint::Shape::Text(t) if t.galley.job.text == words => Some(t.pos.y),
                    egui::epaint::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, words)),
                    _ => None,
                }
            }
            let words = app.t("grp_window").to_uppercase();
            let perf_words = app.t("grp_cache").to_uppercase();
            let target_words = if app.page == GRAPHICS { words.as_str() } else { perf_words.as_str() };
            let mut at = None;
            for _ in 0..frames {
                clock.set(clock.get() + 0.1);
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(716.0, 480.0))), time: Some(clock.get()), ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| app.page_panel(ui));
                at = out.shapes.iter().find_map(|s| find(&s.shape, target_words));
                out.textures_delta.clear();
            }
            at
        };
        let scroll = |app: &mut App, to: &str| {
            set_goto(&ctx, Goto { title: app.t(to).to_owned(), ..Goto::default() });
            let at = title(app, 4);
            clear_goto(&ctx);
            at
        };
        app.page = GRAPHICS;
        let top = title(&mut app, 3).expect("the title at the top");
        assert_ne!(scroll(&mut app, "exposure"), Some(top), "the page did not scroll");
        // Another page: at its top in its first frame.
        app.page = PERFORMANCE;
        assert_eq!(title(&mut app, 1), Some(22.0));
        app.page = GRAPHICS;
        assert_eq!(title(&mut app, 1), Some(top));
        // Another sub-tab of the page scrolled down: the same.
        assert_ne!(scroll(&mut app, "exposure"), Some(top));
        app.subs[GRAPHICS] = PART_QUALITY;
        assert!(title(&mut app, 1).is_none());
        // The sub-tab is kept while other pages are looked at.
        app.page = HOME;
        title(&mut app, 1);
        app.page = GRAPHICS;
        title(&mut app, 1);
        assert_eq!(app.subs[GRAPHICS], PART_QUALITY);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Where Intel's upscaler refused, the page names what the runtime ran instead by the game's card:
    /// FSR on AMD, DLSS on an NVIDIA RTX, else the game's own (never FSR on an Intel card or NVIDIA).
    #[test]
    fn a_refused_xess_names_the_runtimes_fallback_by_the_card() {
        let (dir, mut app) = folder("xess-fallback");
        let bin = app.root.layer.as_ref().unwrap().bin.clone();
        std::fs::create_dir_all(bin.join("fsr")).unwrap();
        std::fs::write(bin.join("fsr").join("amd_fidelityfx_loader_dx12.dll"), b"x").unwrap();
        std::fs::create_dir_all(bin.join("dlss")).unwrap();
        std::fs::write(bin.join("dlss").join("nvngx_dlss.dll"), b"x").unwrap();
        let own = app.t("xess_own_aa").to_owned();
        for (gpu, want) in [("AMD Radeon RX 7800 XT", "FSR"), ("NVIDIA GeForce RTX 4070", "DLSS"), ("Intel(R) Arc(TM) B580 Graphics", own.as_str()), ("NVIDIA GeForce GTX 1660", own.as_str())] {
            app.hw = Some(card(gpu, 12.0, 2560, 1440));
            assert_eq!(app.runtime_fallback(), want, "{gpu}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Intel's frame generation is offered at 2x, 3x and 4x whatever the card, once its two files
    /// are here, and a multiplier chosen stays chosen.
    #[test]
    fn xess_frame_generation_goes_to_4x_on_every_card() {
        let (dir, mut app) = folder("xess-fg-most");
        let offered = |app: &App| app.choices("frame_generation").0.into_iter().filter(|v| v.starts_with("xess ")).collect::<Vec<_>>();
        assert!(offered(&app).is_empty(), "not without Intel's files");
        let xess = app.root.layer.as_ref().unwrap().bin.join("xess");
        std::fs::create_dir_all(&xess).unwrap();
        std::fs::write(xess.join("libxess_fg.dll"), b"x").unwrap();
        std::fs::write(xess.join("libxell.dll"), b"x").unwrap();
        for (gpu, nvidia) in [("AMD Radeon RX 7800 XT", false), ("NVIDIA GeForce RTX 3060", true), ("NVIDIA GeForce RTX 4070", true), ("Intel(R) Arc(TM) B580 Graphics", false)] {
            app.hw = Some(card(gpu, 12.0, 2560, 1440));
            app.has_nvidia = nvidia;
            for said in [None, Some(caps::Caps::parse("xess_mfg\t1\n"))] {
                app.caps = said;
                assert_eq!(offered(&app), ["xess 2x", "xess 3x", "xess 4x"], "{gpu}");
            }
            // Recommended: 2x, and 3x and 4x on Intel's own cards; none where DLSS's is.
            let word = format!("({})", app.t("v_recommended"));
            let marked: Vec<bool> = app.choices("frame_generation").1.iter().filter(|l| l.starts_with("Intel XeSS")).map(|l| l.ends_with(&word)).collect();
            let want = if gpu.contains("Intel") { [true; 3] } else { [!gpu.contains("4070"), false, false] };
            assert_eq!(marked, want, "{gpu}");
            app.caps = Some(caps::Caps::parse("xess_sr\t1\n"));
            assert_eq!(offered(&app), ["xess 2x"], "{gpu}, an older clancy.exe");
        }
        app.caps = Some(caps::Caps::parse("xess_mfg\t1\n"));
        app.hw = Some(card("AMD Radeon RX 7800 XT", 16.0, 2560, 1440));
        app.has_nvidia = false;
        app.s.set("upscaler", "fsr quality");
        app.s.set("frame_generation", "xess 4x");
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        let draw = |app: &mut App| {
            for _ in 0..2 {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))), ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| app.upscaling(ui));
                });
                out.textures_delta.clear();
            }
        };
        draw(&mut app);
        assert_eq!(app.s.get("frame_generation"), "xess 4x");
        app.caps = Some(caps::Caps::parse("xess_sr\t1\n"));
        draw(&mut app);
        assert_eq!(app.s.get("frame_generation"), "xess 2x", "an older clancy.exe: the most it makes, not off");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Intel's upscaler is offered only where this clancy.exe has it, as experimental, and is not
    /// the default.
    #[test]
    fn xess_is_offered_where_clancy_has_it_and_never_by_default() {
        let (dir, mut app) = folder("xess-sr");
        assert!(!app.choices("upscaler").0.iter().any(|v| v.starts_with("xess ")));
        app.caps = Some(caps::Caps::parse("xess_sr\t1\n"));
        let (values, labels) = app.choices("upscaler");
        let at = values.iter().position(|v| v == "xess quality").unwrap();
        assert_eq!(labels[at], "XeSS Quality (67%, experimental)");
        assert_eq!(values.iter().filter(|v| v.starts_with("xess ")).count(), 6);
        assert!(!crate::settings::Settings::default().get("upscaler").starts_with("xess"));
        assert_eq!(xess_label("FSR native (anti-aliasing only)", "experimental"), "XeSS native (anti-aliasing only, experimental)");
        assert_eq!(xess_label("FSR 质量（67%）", "实验性"), "XeSS 质量（67%，实验性）");
        assert_eq!(xess_label("FSR", "x"), "XeSS (x)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A first start on an NVIDIA card does not keep the default FSR: DLAA on an RTX, the game's
    /// own on a GTX; another card, a choice made, or a suggestion seen are left as they are.
    #[test]
    fn a_first_start_on_nvidia_leaves_no_fsr() {
        let first = |gpu: &str, upscaler: Option<&str>, seen: bool| {
            let mut s = Settings::default();
            if let Some(u) = upscaler {
                s.set("upscaler", u);
            }
            if seen {
                s.set("reco_version", "7");
            }
            first_upscaler(&mut s, gpu);
            s.get("upscaler").to_owned()
        };
        assert_eq!(first("NVIDIA GeForce RTX 3060", None, false), "dlss native");
        assert_eq!(first("NVIDIA GeForce GTX 1660 SUPER", None, false), "game taa");
        assert_eq!(first("AMD Radeon RX 7800 XT", None, false), "fsr native");
        assert_eq!(first("NVIDIA GeForce RTX 3060", Some("fsr quality"), false), "fsr quality");
        assert_eq!(first("NVIDIA GeForce RTX 3060", None, true), "fsr native");
    }

    /// A key editor waits for a key only while it is in sight: leaving Controls stops it, and so does
    /// leaving its Keys sub-tab.
    #[test]
    fn leaving_the_keys_stops_the_wait_for_a_key() {
        let (dir, mut app) = folder("wait-elsewhere");
        app.opts.cat = Some((Lang::En, None));
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        super::page_controls::tests::with_keys(&mut app);
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        let frame = |app: &mut App| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(716.0, 640.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| app.page_panel(ui));
            out.textures_delta.clear();
        };
        for (page, part) in [(CONTROLS, PART_GENERAL), (CONTROLS, PART_GAMEPAD), (GRAPHICS, PART_UPSCALING)] {
            app.page = CONTROLS;
            app.subs[CONTROLS] = PART_KEYS;
            app.keys.wait = Some(("jump".to_owned(), true));
            frame(&mut app);
            assert_eq!(app.keys.wait, Some(("jump".to_owned(), true)), "stopped while its editor is in sight");
            app.key_wait = Some((0, true));
            app.page = page;
            app.subs[page] = part;
            frame(&mut app);
            assert_eq!((app.keys.wait.clone(), app.key_wait), (None, None), "page {page}, sub-tab {part}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Ctrl and a number opens the side bar's rows, Ctrl+Page Down and Up go through them round; from
    /// a page that has none (Settings, the supporters) they go to the first and the last.
    #[test]
    fn the_page_keys_go_through_the_side_bars_rows() {
        let (dir, mut app) = folder("page-keys");
        app.opts.cat = Some((Lang::En, None));
        let ctx = egui::Context::default();
        let press = |app: &mut App, key: egui::Key| {
            let ctrl = egui::Modifiers::CTRL;
            let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: ctrl };
            let input = egui::RawInput { events: vec![egui::Event::ModifiersChanged(ctrl), event(true), event(false)], ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                app.keys(ui.ctx());
            });
            out.textures_delta.clear();
            app.page
        };
        assert_eq!(press(&mut app, egui::Key::Num7), SETTINGS);
        assert_eq!(press(&mut app, egui::Key::Num8), SUPPORT);
        assert_eq!(press(&mut app, egui::Key::PageDown), HOME);
        assert_eq!(press(&mut app, egui::Key::PageUp), SUPPORT);
        app.page = SUPPORTERS;
        assert_eq!(press(&mut app, egui::Key::PageDown), GRAPHICS);
        app.page = SUPPORTERS;
        assert_eq!(press(&mut app, egui::Key::PageUp), SUPPORT);
        // The list of versions is on Settings.
        app.open_versions();
        assert!(app.page == SETTINGS && app.versions.open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D3: a note that came from support is a box at its page's first visit only.
    #[test]
    fn a_support_note_is_a_box_at_the_first_visit_only() {
        let (dir, mut app) = folder("notes");
        let ctx = egui::Context::default();
        // The banner's glyph is in the icons' font.
        super::theme::fonts(&ctx, false);
        let draw = |app: &mut App| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| app.first_visit_note(ui, "pad", "pad_note"));
            out.textures_delta.clear();
        };
        draw(&mut app);
        assert_eq!(app.s.get("notes_seen"), "pad");
        assert_eq!(app.visit.1, vec!["pad"]);
        // Still this visit: still the box; seen once only.
        draw(&mut app);
        assert_eq!(app.s.get("notes_seen"), "pad");
        assert_eq!(app.visit.1, vec!["pad"]);
        // Another visit: a plain note.
        app.visit = ((CONTROLS, PART_GAMEPAD), Vec::new());
        draw(&mut app);
        assert!(app.visit.1.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L3: each frame the window asks [`update::Recheck`] of its own state: the clock of the last
    /// look, the focus coming back, a task or a look under way, a version known, the game running.
    #[test]
    fn the_frame_asks_for_a_look_by_its_clock_and_its_focus() {
        use std::time::{Duration, Instant};
        let (dir, mut app) = folder("recheck");
        let now = Instant::now();
        let later = |minutes: u64| now + Duration::from_secs(minutes * 60);
        app.s.set("update_check", "on");
        assert!(app.root.packaged);
        // No look yet (the start's own comes first): never, whatever the time.
        assert!(!app.recheck_at(later(600), true).due());
        app.checked = Some(now);
        assert!(!app.recheck_at(later(179), true).due());
        assert!(app.recheck_at(later(180), true).due());
        // The window comes back to the front: a look after half an hour, not at 29 minutes; the
        // frames after it, with the focus held, are not a return.
        app.recheck_at(later(29), false);
        let back = app.recheck_at(later(29), true);
        assert!(back.focus_gained && !back.due());
        app.recheck_at(later(40), false);
        let back = app.recheck_at(later(40), true);
        assert!(back.focus_gained && back.due());
        assert!(!app.recheck_at(later(41), true).due(), "a held focus is not a return");
        // A look ended just now is no reason for another, at the return or at any time.
        app.checked = Some(later(41));
        app.recheck_at(later(42), false);
        assert!(!app.recheck_at(later(43), true).due());
        // Off, or the game running, or a look or a download under way, or a version known.
        app.checked = Some(now);
        let late = |app: &mut App| {
            app.recheck_at(later(300), false);
            app.recheck_at(later(300), true).due()
        };
        assert!(late(&mut app));
        app.s.set("update_check", "off");
        assert!(!late(&mut app), "the check is off");
        app.s.set("update_check", "on");
        app.running = (Some(now), vec![4242]);
        assert!(!late(&mut app), "the game runs");
        app.running = (Some(now), Vec::new());
        assert!(late(&mut app));
        let (_tx, rx) = channel();
        app.check = Check::Checking { rx, asked: false, before: Box::new(Check::Latest) };
        assert!(!late(&mut app), "a look is under way");
        app.check = Check::New(update::release_of_tag("v9.9.9").unwrap());
        assert!(!late(&mut app), "a newer version is known");
        app.check = Check::Latest;
        assert!(late(&mut app));
        let (_done, rx) = channel();
        app.task = Some(Task { work: Work::Deps(Vec::new()), progress: Arc::new(Mutex::new(String::new())), done: rx });
        assert!(!late(&mut app), "a download is under way");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A look under way as `app` has it, its thread's answer sent at once (`None`: the thread ended
    /// without one), and what the window does with it in a frame.
    fn answered(app: &mut App, ctx: &egui::Context, asked: bool, answer: Option<Result<Option<Release>, String>>) {
        let (tx, rx) = channel();
        if let Some(answer) = answer {
            tx.send(answer).unwrap();
        }
        drop(tx);
        app.begin_check(asked, rx);
        assert!(matches!(app.check, Check::Checking { .. }));
        app.poll(ctx);
    }

    /// R1: a look that cannot reach GitHub gives back the newer version known (the dot, the block,
    /// Home's card stay; Settings' buttons too), however it was asked for; and its time is stamped.
    #[test]
    fn a_failed_look_gives_back_the_new_version_known() {
        use std::time::{Duration, Instant};
        let (dir, mut app) = folder("recheck-keeps-new");
        let ctx = egui::Context::default();
        app.s.set("update_check", "on");
        let new = update::release_of_tag("v9.9.9").unwrap();
        let found = Instant::now();
        for asked in [true, false] {
            app.check = Check::New(new.clone());
            app.looked = Some(found);
            app.checked = None;
            // While it looks, the pages keep the version shown (the dot on Home, the block).
            let (tx, rx) = channel();
            app.begin_check(asked, rx);
            assert!(matches!(app.check, Check::Checking { .. }));
            assert_eq!(app.check.release(), Some(&new), "the version is on the pages while it looks");
            tx.send(Err("offline".to_owned())).unwrap();
            app.poll(&ctx);
            assert!(matches!(&app.check, Check::New(r) if *r == new), "asked {asked}: the version is gone");
            assert!(app.checked.is_some(), "asked {asked}: a failure is stamped");
            assert_eq!(app.looked, Some(found), "asked {asked}: a failure got no answer");
            // The same when the thread ends without saying anything.
            app.check = Check::New(new.clone());
            answered(&mut app, &ctx, asked, None);
            assert!(matches!(&app.check, Check::New(r) if *r == new), "asked {asked}: a thread that ended");
            // A look that finds a still newer one shows that; one that finds the same, the same.
            let newer = update::release_of_tag("v9.9.10").unwrap();
            answered(&mut app, &ctx, asked, Some(Ok(Some(newer.clone()))));
            assert!(matches!(&app.check, Check::New(r) if *r == newer));
            answered(&mut app, &ctx, asked, Some(Ok(Some(newer.clone()))));
            assert!(matches!(&app.check, Check::New(r) if *r == newer));
            assert!(app.looked.is_some_and(|at| at > found), "an answer is the last look");
        }
        // And no look of its own follows a minute after the failure.
        assert!(!app.recheck_at(Instant::now() + Duration::from_secs(60), true).due());
        // A test build known is dropped when the look that failed was the channel turned off.
        let test = update::release_of_tag("v9.9.11-test.1").unwrap();
        app.s.set("update_tests", "on");
        app.check = Check::New(test.clone());
        answered(&mut app, &ctx, true, Some(Err("offline".to_owned())));
        assert!(matches!(&app.check, Check::New(r) if *r == test), "the channel is on: it stays");
        app.s.set("update_tests", "off");
        answered(&mut app, &ctx, true, Some(Err("offline".to_owned())));
        assert!(app.check.release().is_none(), "the channel is off: no test build is offered");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R1, N3 and N5: what a failed look leaves is told by who asked. The player's look says it
    /// failed; the launcher's own (the start, the clock, the window's return) leaves what was
    /// shown (the newest version said, or nothing said yet), whether its thread answered or not;
    /// a failure waits its time like any look.
    #[test]
    fn only_a_look_the_player_asked_for_says_that_it_failed() {
        use std::time::{Duration, Instant};
        let (dir, mut app) = folder("recheck-failed");
        let ctx = egui::Context::default();
        app.s.set("update_check", "on");
        assert!(app.checked.is_none());
        let failed = |app: &App| matches!(&app.check, Check::Failed(_));
        for answer in [Some(Err("offline".to_owned())), None] {
            for (asked, before) in [(true, "latest"), (true, "idle"), (false, "latest"), (false, "idle")] {
                app.checked = None;
                app.check = if before == "latest" { Check::Latest } else { Check::Idle };
                answered(&mut app, &ctx, asked, answer.clone());
                assert!(app.checked.is_some(), "{asked} {before}: a failure is stamped");
                assert_eq!(failed(&app), asked, "{asked} {before}: failed said or not");
                if !asked {
                    assert_eq!(matches!(app.check, Check::Latest), before == "latest", "{before}: what was shown stays");
                    assert_eq!(matches!(app.check, Check::Idle), before == "idle", "{before}: what was shown stays");
                }
                // Not due a minute after, at the window's return or on the clock; due after the whole interval.
                app.recheck_at(Instant::now(), false);
                assert!(!app.recheck_at(Instant::now() + Duration::from_secs(60), true).due());
                assert!(app.recheck_at(Instant::now() + update::RECHECK_EVERY + Duration::from_secs(5), true).due());
            }
        }
        // A thread that ended is told as it is: "failed" with its words.
        app.check = Check::Latest;
        answered(&mut app, &ctx, true, None);
        assert!(matches!(&app.check, Check::Failed(e) if !e.is_empty()));
        // A look started over one under way keeps what was shown before that one, and is asked
        // for if either was.
        app.check = Check::Latest;
        let (_a, rx) = channel();
        app.begin_check(false, rx);
        let (_b, rx) = channel();
        app.begin_check(true, rx);
        assert!(matches!(&app.check, Check::Checking { asked: true, before, .. } if matches!(**before, Check::Latest)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An install that worked keeps the version it replaced (`prev_version`), in `launcher.ini` at
    /// once and in the choices the relaunch writes; a clean install says where the old files went.
    /// A failed one keeps nothing.
    #[test]
    fn the_version_of_before_is_kept_after_an_install_that_worked() {
        let (dir, mut app) = folder("prev-version");
        let ctx = egui::Context::default();
        app.root.version = "1.9.9".to_owned();
        let ini = app.root.ini();
        let done = |app: &mut App, work: Work, result: Result<Vec<String>, String>| {
            let (tx, rx) = channel();
            tx.send(result).unwrap();
            app.task = Some(Task { work, progress: Arc::new(Mutex::new(String::new())), done: rx });
            app.dialogs.clear();
            app.poll(&ctx);
            assert!(app.task.is_none());
        };
        let older = update::release_of_tag("v1.9.8").unwrap();
        let backup = clean::backup_dir(&dir, "1.9.9", "20261218-120000");
        done(&mut app, Work::Clean(older.clone(), backup.clone()), Err("disk full".to_owned()));
        assert_eq!(app.s.get("prev_version"), "");
        assert!(matches!(app.dialogs.front(), Some(d) if d.text.contains("disk full") && matches!(d.yes, Then::Nothing)));
        done(&mut app, Work::Clean(older.clone(), backup.clone()), Ok(Vec::new()));
        assert_eq!(app.s.get("prev_version"), "1.9.9");
        assert_eq!(Settings::load(&ini).get("prev_version"), "1.9.9", "written at once");
        let d = app.dialogs.front().unwrap();
        assert_eq!(d.text, fmt(app.t("m_clean_done"), &["1.9.8", &backup.display().to_string()]));
        assert!(matches!(d.yes, Then::Relaunch));
        // The update over the folder keeps it as well.
        app.root.version = "1.9.8".to_owned();
        done(&mut app, Work::Update(update::release_of_tag("v1.9.10").unwrap()), Ok(Vec::new()));
        assert_eq!(Settings::load(&ini).get("prev_version"), "1.9.8");
        assert!(matches!(app.dialogs.front(), Some(d) if matches!(d.yes, Then::Relaunch)));
        // Shown only in a release folder, for a version that is not this one.
        app.root.version = "1.9.10".to_owned();
        assert_eq!(app.prev_version().as_deref(), Some("1.9.8"));
        app.s.set("prev_version", "1.9.10");
        assert_eq!(app.prev_version(), None);
        app.s.set("prev_version", "garbage");
        assert_eq!(app.prev_version(), None);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The question for each version: the update for a newer one; a clean install for an older
    /// one (with the line on older versions and a warning's look) or this one again; what stays,
    /// and the backup's folder in the small words under it.
    #[test]
    fn each_version_is_asked_about_as_it_should() {
        let (dir, mut app) = folder("ask-version");
        app.root.version = "1.9.9".to_owned();
        let listed = |tag: &str| update::Listed { release: update::release_of_tag(tag).unwrap(), date: "2026-12-01".into(), size: Some(19 << 20) };
        app.ask_version(&listed("v1.9.10"));
        let d = app.dialogs.pop_front().unwrap();
        assert_eq!(d.text, fmt(app.t("m_update"), &["1.9.9", "1.9.10", "19"]));
        assert!(matches!(&d.yes, Then::Update(r) if r.version_text() == "1.9.10"));
        for (tag, older) in [("v1.9.8", true), ("v1.9.9", false)] {
            app.ask_version(&listed(tag));
            let d = app.dialogs.pop_front().unwrap();
            let Then::Clean(r, backup) = &d.yes else { panic!("{tag}: a clean install") };
            assert_eq!(r.tag, tag);
            assert_eq!(backup.parent(), Some(dir.join("backups").as_path()));
            assert!(backup.file_name().unwrap().to_string_lossy().starts_with("before-1.9.9-"), "{}", backup.display());
            assert!(d.detail.starts_with(&fmt(app.t("m_clean_detail"), &[&backup.display().to_string()])), "{}", d.detail);
            assert!(d.careful, "{tag}: Enter is not its yes");
            assert_eq!(d.text.contains(app.t("m_clean_older")), older, "{tag}");
            assert!(d.text.contains("19 MB"), "{}", d.text);
            assert!(d.kind == if older { Kind::Warning } else { Kind::Question }, "{tag}");
        }
        // Portuguese says what stays in the owner's words.
        assert!(text(Lang::Pt, "m_clean").contains("Saves, configurações, cache, mods e DLLs baixadas ficam"));
        assert!(text(Lang::Pt, "m_clean_older").starts_with("Versões mais antigas podem não ler o que a nova gravou; se algo der errado, reinstale a nova"));
        // Nothing is asked while a task runs.
        let (_tx, rx) = channel();
        app.task = Some(Task { work: Work::Deps(Vec::new()), progress: Arc::new(Mutex::new(String::new())), done: rx });
        app.ask_version(&listed("v1.9.8"));
        assert!(app.dialogs.is_empty());
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The card's "Back to": with the list read less than ten minutes ago, it is asked about at
    /// once from that list (no new read); a version no longer published is said so.
    #[test]
    fn back_to_uses_the_list_kept_and_names_a_version_gone() {
        let (dir, mut app) = folder("back-to");
        app.root.version = "1.9.9".to_owned();
        let listed = |tag: &str| update::Listed { release: update::release_of_tag(tag).unwrap(), date: String::new(), size: None };
        app.versions.list = Some((std::time::Instant::now(), vec![listed("v1.9.9"), listed("v1.9.8")]));
        app.back_to("1.9.8".to_owned());
        assert!(app.versions.rx.is_none(), "the list kept: no read");
        assert!(matches!(app.dialogs.pop_front(), Some(Dialog { yes: Then::Clean(r, _), .. }) if r.tag == "v1.9.8"));
        app.back_to("1.9.5".to_owned());
        assert!(app.versions.rx.is_none());
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(fmt(app.t("m_back_missing"), &["1.9.5"])));
        // A list that came while "Back to" waited: asked about then; a failed read says so.
        app.versions.list = None;
        app.versions.want = Some("1.9.8".to_owned());
        app.end_versions(Ok(vec![listed("v1.9.8")]), std::time::Instant::now());
        assert!(matches!(app.dialogs.pop_front(), Some(Dialog { yes: Then::Clean(..), .. })));
        app.versions.want = Some("1.9.8".to_owned());
        app.end_versions(Err("rate limited".to_owned()), std::time::Instant::now());
        assert!(app.dialogs.pop_front().is_some_and(|d| d.text.contains("rate limited")));
        assert_eq!(app.versions.error.as_deref(), Some("rate limited"));
        assert!(app.versions.want.is_none());
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A clean install's failures in the player's words: each refusal its text, a folder put back
    /// says so, files left in the backup name it.
    #[test]
    fn a_clean_installs_failures_are_told() {
        let words = ["dev", "game", "in game", "link {0}", "{0} MB on {1}", "{0} / left in {1}", "as it was", "keep {0}", "busy"];
        let say = |f| clean_words(f, words);
        assert_eq!(say(clean::Failure::Refused(clean::Refusal::GameRunning)), "game");
        assert_eq!(say(clean::Failure::Refused(clean::Refusal::Space((1 << 20) + 1, PathBuf::from("D:\\")))), "2 MB on D:\\");
        assert_eq!(say(clean::Failure::Refused(clean::Refusal::Path(PathBuf::from("C:\\x")))), "link C:\\x");
        assert_eq!(say(clean::Failure::Undone("disk full".into())), "disk full\n\nas it was");
        assert_eq!(say(clean::Failure::Stranded("disk full".into(), PathBuf::from("C:\\b"))), "disk full / left in C:\\b");
        assert_eq!(say(clean::Failure::Refused(clean::Refusal::Keep(PathBuf::from("C:\\g")))), "keep C:\\g");
        assert_eq!(say(clean::Failure::Refused(clean::Refusal::Busy)), "busy");
    }

    /// While a clean install works the window's close is held (said once), the same version
    /// installed again keeps no version of before, another launcher's install holds PLAY and the
    /// downloads, and what the start put right is said.
    #[test]
    fn a_clean_install_holds_the_window_and_the_folder() {
        let (dir, mut app) = folder("hold");
        let ctx = egui::Context::default();
        app.root.version = "1.9.9".to_owned();
        let same = update::release_of_tag("v1.9.9").unwrap();
        let backup = clean::backup_dir(&dir, "1.9.9", "20261218-120000");
        let task = |work: Work, result: Option<Result<Vec<String>, String>>| {
            let (tx, rx) = channel();
            if let Some(r) = result {
                tx.send(r).unwrap();
            } else {
                std::mem::forget(tx);
            }
            Task { work, progress: Arc::new(Mutex::new(String::new())), done: rx }
        };
        // Reinstall: the version of before stays what it was.
        app.s.set("prev_version", "1.9.7");
        app.task = Some(task(Work::Clean(same.clone(), backup.clone()), Some(Ok(vec![backup.display().to_string()]))));
        app.poll(&ctx);
        assert_eq!(app.s.get("prev_version"), "1.9.7");
        // The close asked for while it downloads: asked whether to cancel and close.
        app.dialogs.clear();
        app.task = Some(task(Work::Clean(same.clone(), backup.clone()), None));
        let control = clean::Control::default();
        app.control = Some((control.clone(), dir.join("work")));
        let close = || egui::RawInput {
            viewports: std::iter::once((egui::ViewportId::ROOT, egui::ViewportInfo { events: vec![egui::ViewportEvent::Close], ..Default::default() })).collect(),
            ..Default::default()
        };
        let held = |out: &egui::FullOutput| out.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|v| v.commands.contains(&egui::ViewportCommand::CancelClose));
        let frame = |app: &mut App| {
            let mut out = ctx.run_ui(close(), |ui| app.hold_close(ui.ctx()));
            let h = held(&out);
            out.textures_delta.clear();
            h
        };
        assert!(frame(&mut app) && frame(&mut app));
        assert_eq!(app.dialogs.len(), 1);
        assert!(matches!(app.dialogs.front(), Some(d) if d.text == app.t("m_clean_cancel") && matches!(d.yes, Then::CancelClose)));
        // The swap: wait (said once), then, asked again, closed only if confirmed.
        app.dialogs.clear();
        control.swapping.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(frame(&mut app) && frame(&mut app) && frame(&mut app));
        let said: Vec<&str> = app.dialogs.iter().map(|d| d.text.as_str()).collect();
        assert_eq!(said, [app.t("m_clean_wait"), app.t("m_clean_force")]);
        assert!(matches!(app.dialogs.back(), Some(d) if matches!(d.yes, Then::ForceClose)));
        app.dialogs.clear();
        // An update's copy: held with its own words, never forced, and closed by itself at its end.
        app.task = Some(task(Work::Update(update::release_of_tag("v1.9.10").unwrap()), None));
        app.close_tries = 0;
        assert!(frame(&mut app) && frame(&mut app) && frame(&mut app));
        assert_eq!(app.dialogs.iter().map(|d| d.text.as_str()).collect::<Vec<_>>(), [app.t("m_update_wait")]);
        assert!(app.close_after);
        app.dialogs.clear();
        app.task = Some(task(Work::Update(update::release_of_tag("v1.9.10").unwrap()), Some(Ok(Vec::new()))));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.poll(ui.ctx()));
        let closed = out.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|v| v.commands.contains(&egui::ViewportCommand::Close));
        out.textures_delta.clear();
        assert!(closed && app.closing && !app.close_after && app.dialogs.is_empty());
        app.closing = false;
        app.task = None;
        assert!(!frame(&mut app), "nothing working: it closes");
        // Another launcher's clean install of this folder (its lock held here).
        let lock = clean::Lock::take(&dir).unwrap();
        app.dialogs.clear();
        app.start_task(Work::Deps(Vec::new()));
        assert!(app.task.is_none());
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(app.t("m_clean_busy").to_owned()));
        app.play(&ctx, 0);
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(app.t("m_clean_busy").to_owned()));
        drop(lock);
        assert!(!clean::locked(&dir));
        // What the start put right, said.
        let r = |outcome| clean::Recovered { backup: backup.clone(), outcome, relaunch: false };
        let all = [clean::Outcome::Undone, clean::Outcome::Finished, clean::Outcome::Stranded, clean::Outcome::Left, clean::Outcome::Busy, clean::Outcome::Reopen];
        app.recovered(&all.map(r));
        let said: Vec<String> = app.dialogs.drain(..).map(|d| d.text).collect();
        let at = backup.display().to_string();
        assert_eq!(
            said,
            [
                app.t("m_clean_cut").to_owned(),
                app.t("m_clean_cut_done").to_owned(),
                fmt(app.t("m_clean_stranded"), &[app.t("m_clean_cut_left"), &at]),
                fmt(app.t("m_clean_left"), &[&at]),
                app.t("m_clean_busy").to_owned(),
                app.t("m_clean_reopen").to_owned(),
            ]
        );
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// PLAY waiting for DLSS INT8's files: it waits while they are read, gives up for Prepare shaders,
    /// asks about this folder's game started meanwhile, and goes on once the read has ended, the
    /// answer there or not (never a wait without end).
    #[test]
    fn play_waiting_for_dlss_int8_goes_on_only_when_it_may() {
        use Int8Next::*;
        // Prepare shaders runs: never started from the wait, whatever the files.
        for (known, warming, running) in [(true, false, false), (false, true, false), (false, false, true), (true, true, true)] {
            assert_eq!(int8_next(known, warming, true, running), Stop, "{known} {warming} {running}");
        }
        assert_eq!(int8_next(false, true, false, false), Wait);
        assert_eq!(int8_next(false, true, false, true), Wait);
        assert_eq!(int8_next(true, false, false, true), Running);
        assert_eq!(int8_next(true, true, false, false), Play);
        // The read ended with no answer (a file held by another program): on, without the package.
        assert_eq!(int8_next(false, false, false, false), Play);
        // Prepare shaders drops a waiting PLAY.
        let (dir, mut app) = folder("int8-wait");
        app.int8_wait = true;
        app.prepare_shaders();
        assert!(!app.int8_wait);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DLSS INT8's download that fails (gone from GitHub, not the file expected) turns the option off
    /// and says so; one that worked turns it on. Put back to its default (the list of the changed
    /// options, a reset), it goes off with nothing downloaded nor removed.
    #[test]
    fn a_failed_dlss_int8_download_turns_the_option_off() {
        let (dir, mut app) = folder("int8-task");
        let ctx = egui::Context::default();
        let done = |app: &mut App, result: Result<Vec<String>, String>| {
            let (tx, rx) = channel();
            tx.send(result).unwrap();
            app.task = Some(Task { work: Work::DlssInt8(false), progress: Arc::new(Mutex::new(String::new())), done: rx });
            app.dialogs.clear();
            app.poll(&ctx);
            assert!(app.task.is_none());
        };
        app.s.set("dlss_int8", "on");
        let failed = format!("{}\n\nhttps://github.com/x/y/releases/download/z.zip answered 404", app.t("m_int8_failed"));
        done(&mut app, Err(failed.clone()));
        assert_eq!(app.s.get("dlss_int8"), "off");
        assert_eq!(app.dialogs.front().map(|d| d.text.clone()), Some(failed));
        done(&mut app, Ok(Vec::new()));
        assert_eq!(app.s.get("dlss_int8"), "on");
        assert_eq!(app.dialogs.front().map(|d| d.text.clone()), Some(fmt(app.t("m_int8_done"), &[dlssint8::VERSION])));
        // Streamline that failed is said with it, not dropped.
        done(&mut app, Ok(vec!["Streamline: answered 503".to_owned()]));
        assert!(app.dialogs.front().is_some_and(|d| d.kind == Kind::Warning && d.text.ends_with("Streamline: answered 503")));
        // Its Yes while another download works: said, nothing started.
        app.dialogs.clear();
        let (_keep, rx) = channel();
        app.task = Some(Task { work: Work::Deps(Vec::new()), progress: Arc::new(Mutex::new(String::new())), done: rx });
        app.s.set("dlss_int8", "off");
        app.run(Then::DlssInt8, &ctx);
        assert_eq!(app.dialogs.front().map(|d| d.text.clone()), Some(app.t("why_busy").to_owned()));
        assert!(matches!(app.task.as_ref().map(|t| &t.work), Some(Work::Deps(_))));
        app.task = None;
        app.dialogs.clear();
        app.dialogs.clear();
        app.apply_setting("dlss_int8", "off");
        assert!(!app.s.on("dlss_int8") && app.task.is_none() && app.queued.is_empty() && app.dialogs.is_empty());
        app.s.set("dlss_int8", "on");
        app.s.set("dlss_int8_fg", "on");
        let game = app.s.get("game_dir").to_owned();
        app.s.reset(&game);
        assert_eq!((app.s.get("dlss_int8"), app.s.get("dlss_int8_mode"), app.s.get("dlss_int8_fg")), ("off", "auto-performance", "off"));
        assert!(app.task.is_none() && app.queued.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PC for a test: a card of `vram` GB on a `w` x `h` screen, with nothing read of its driver.
    pub(super) fn card(gpu: &str, vram: f64, w: u32, h: u32) -> Hardware {
        Hardware {
            gpu: gpu.into(),
            cpu: String::new(),
            threads: 0,
            vram_gb: vram,
            screen_w: w,
            screen_h: h,
            hz: 60,
            ram_gb: 32.0,
            driver: None,
            rebar: None,
            bar: None,
            bar_none: false,
            cpu_old: None,
            unsupported: false,
            gtx: false,
            refusal: system::Refusal::default(),
            omm: None,
            spoofed: None,
            hdr: None,
        }
    }

    /// A launcher folder whose game folder has a title id, so that the game's own options have a
    /// file: its `settings.ini` with `text` in it.
    fn folder_with_options(name: &str, text: &str) -> (PathBuf, App, PathBuf) {
        let (dir, app) = folder(name);
        std::fs::write(Path::new(app.s.get("game_dir")).join("MicrosoftGame.config"), "<Config><TitleId>7952987A</TitleId></Config>").unwrap();
        let settings = dir.join("data").join("7952987A").join("settings.ini");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, text).unwrap();
        (dir, app, settings)
    }

    /// 2.0: the suggestion for a card under 10 GB says why (one note above the boxes) and lists a
    /// 1080p output, Balanced, frame generation off, HDR off (Windows' on), and the game's options
    /// raised back to the title's own in one line; applied, it leaves nothing more to suggest; a
    /// card of 12 GB gets no note and no such line.
    #[test]
    fn the_suggestion_for_a_card_under_10_gb_says_why_and_lists_its_changes() {
        // The preset of the game is raised in the file.
        let (dir, mut app, settings) = folder_with_options("reco-under-10", "graphics_quality_preset = 3\r\n");
        // The player's choices: 1440p, native, frame generation and HDR on.
        for (key, value) in [("resolution", "2560x1440"), ("upscaler", "dlss native"), ("frame_generation", "dlss 2x"), ("hdr", "on")] {
            app.s.set(key, value);
        }
        let mut pc = card("NVIDIA GeForce RTX 4060", 8.0, 2560, 1440);
        pc.hdr = Some(true);
        app.hw = Some(pc);
        let reco = app.reco().unwrap();
        let change = |k: &str| reco.changes.iter().find(|c| c.0 == k).map(|c| c.1.as_str());
        assert_eq!(change("resolution"), Some("1920x1080"));
        assert_eq!(change("upscaler"), Some("dlss balanced"));
        assert_eq!(change("frame_generation"), Some("off"));
        assert_eq!(change("hdr"), Some("off"));
        // One line and one box for the game's raised options: here the preset alone.
        let back: Vec<_> = reco.game.iter().filter(|g| g.0 == system::BACK_TO_DEFAULT_KEY).collect();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].1, "graphics_quality_preset");
        assert_eq!(reco.lines.iter().filter(|l| **l == fmt(app.t("reco_game_default"), &["1"])).count(), 1);
        assert_eq!(reco.lines.len(), reco.changes.len() + reco.game.len(), "a line for each box");
        // The reason, once, above the boxes.
        assert_eq!(reco.notes.matches(app.t("reco_small")).count(), 1);
        // Applied: the preset is the title's own in the file, and there is nothing left to suggest.
        let Reco { changes, game, .. } = reco;
        app.run(Then::Reco(changes, game), &egui::Context::default());
        let written = std::fs::read_to_string(&settings).unwrap();
        assert!(written.contains("graphics_quality_preset = default"), "{written}");
        assert!(!written.contains("graphics_quality_preset = 3"), "{written}");
        let again = app.reco().unwrap();
        assert!(again.changes.is_empty() && again.game.is_empty(), "{:?} {:?}", again.changes, again.game);
        // A card of 12 GB: no note about its memory, no line for the options.
        app.hw = Some(card("NVIDIA GeForce RTX 4070", 12.0, 2560, 1440));
        let big = app.reco().unwrap();
        assert!(!big.notes.contains(app.t("reco_small")));
        assert!(big.game.iter().all(|g| g.0 != system::BACK_TO_DEFAULT_KEY));
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The PS5 Pro profile's dialog says what its game options can cause, beside the boxes: a box stands for one change each.
    #[test]
    fn the_ps5_pro_profile_warns_beside_its_boxes() {
        let (dir, mut app, _) = folder_with_options("ps5-pro-warns", "");
        app.hw = Some(card("NVIDIA GeForce RTX 4070", 12.0, 2560, 1440));
        app.profile(system::Profile::Ps5Pro);
        let warn = app.t("prof_ps5pro_warn").to_owned();
        let d = app.dialogs.back().unwrap();
        assert!(d.text.contains(&warn), "{}", d.text);
        assert!(!d.picks.iter().any(|(line, _)| line.contains(&warn)));
        let Then::Profile(changes, options) = &d.yes else { panic!() };
        assert_eq!(d.picks.len(), changes.len() + options.len(), "a line for each box");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 2.0: the PS5 Pro profile's options written in the file go back to `default` on a card under
    /// 10 GB when they are at the top of their scale; a `medium`, a 2 of 0 to 8, the lowest levels,
    /// motion blur (the suggestion sets it itself) and the options that are not a picture's level
    /// stay; a card of 12 GB is given none of it, and its file is not touched.
    #[test]
    fn the_options_the_ps5_pro_wrote_go_back_to_default_on_a_card_under_10_gb_only() {
        let ps5: String = system::ps5_pro_before().map(|(k, v)| format!("{k} = {v}\r\n")).collect();
        let (dir, mut app, settings) = folder_with_options("reco-ps5-pro", &ps5);
        // What stays: the lowest levels, the `medium`s, the 2 of the vehicles in high detail and of
        // the sun's screen-space shadows (their scales go to 8 and 3), and what is not a picture's
        // level (the frame's pace, the game's own features).
        let stay = [
            "rt_directional_shadows",
            "local_shadow_quality",
            "shadow_soft_shadows",
            "directional_shadow_quality",
            "volumetrics_quality",
            "texture_streaming_quality",
            "volumetrics_lighting_quality",
            "weapon_texture_limit",
            "timecycle_quality",
            "vehicle_hd_count",
            "directional_screen_space_shadow_quality",
            "desired_fps",
            "async_compute_enabled",
            "vrs_enabled",
            "damage_models_enabled",
        ];
        assert!(stay.iter().all(|k| system::PS5_PRO.iter().any(|(p, _)| p == k)));
        let n = system::PS5_PRO.len() - stay.len();
        // 12 GB: nothing of these.
        app.hw = Some(card("NVIDIA GeForce RTX 4070", 12.0, 1920, 1080));
        let big = app.reco().unwrap();
        assert!(big.game.is_empty(), "{:?}", big.game);
        assert!(!big.lines.iter().any(|l| l.starts_with(app.t("reco_game_default").split('{').next().unwrap())));
        let Reco { changes, game, .. } = big;
        app.run(Then::Reco(changes, game), &egui::Context::default());
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), ps5);
        // 8 GB: all in one line, each at `default` when applied.
        app.hw = Some(card("NVIDIA GeForce RTX 4060", 8.0, 1920, 1080));
        let reco = app.reco().unwrap();
        let back = reco.game.iter().find(|g| g.0 == system::BACK_TO_DEFAULT_KEY).expect("the line of the options put back");
        assert_eq!(back.1.split(',').count(), n);
        for (key, _) in system::PS5_PRO {
            assert_eq!(back.1.split(',').any(|b| b == *key), !stay.contains(key), "{key}");
        }
        assert_eq!(reco.lines.iter().filter(|l| **l == fmt(app.t("reco_game_default"), &[&n.to_string()])).count(), 1);
        let Reco { changes, game, .. } = reco;
        app.run(Then::Reco(changes, game), &egui::Context::default());
        let written = std::fs::read_to_string(&settings).unwrap();
        for (key, value) in system::ps5_pro_before() {
            let want = if stay.contains(&key) { value } else { "default" };
            assert_eq!(options::value_in(&written, key).as_deref(), Some(want), "{key}");
        }
        // Nothing of them left to suggest.
        let again = app.reco().unwrap();
        assert!(again.game.iter().all(|g| g.0 != system::BACK_TO_DEFAULT_KEY), "{:?}", again.game);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 2.0: the experimental ultra quality on, with its options at ultra in the file: on a card under
    /// 10 GB the suggestion turns it off and puts each option back to `default`; on a card of 12 GB
    /// it leaves both as they are.
    #[test]
    fn ultra_quality_is_turned_off_and_its_options_put_back_on_a_card_under_10_gb_only() {
        let ultra: String = play::ULTRA_KEYS.iter().map(|k| format!("{k} = ultra\r\n")).collect();
        let (dir, mut app, settings) = folder_with_options("reco-ultra", &ultra);
        app.s.set("quality_ultra", "on");
        app.hw = Some(card("NVIDIA GeForce RTX 4070", 12.0, 1920, 1080));
        let big = app.reco().unwrap();
        assert!(big.changes.iter().all(|c| c.0 != "quality_ultra"));
        assert!(big.game.iter().all(|g| g.0 != system::BACK_TO_DEFAULT_KEY));
        app.hw = Some(card("NVIDIA GeForce RTX 4060", 8.0, 1920, 1080));
        let reco = app.reco().unwrap();
        assert!(reco.changes.iter().any(|c| c.0 == "quality_ultra" && c.1 == "off"));
        let back = reco.game.iter().find(|g| g.0 == system::BACK_TO_DEFAULT_KEY).expect("the line of the options put back");
        assert_eq!(back.1.split(',').count(), play::ULTRA_KEYS.len());
        let Reco { changes, game, .. } = reco;
        app.run(Then::Reco(changes, game), &egui::Context::default());
        assert_eq!(app.s.get("quality_ultra"), "off");
        let written = std::fs::read_to_string(&settings).unwrap();
        for key in play::ULTRA_KEYS {
            assert_eq!(options::value_in(&written, key).as_deref(), Some("default"), "{key}");
        }
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 2.0: the new suggestion is offered again only to a card under 10 GB: a launcher that saw 7 is
    /// offered it once on 8 GB (asked, and kept as 8), and nothing on 12 GB or a PC not read.
    #[test]
    fn the_new_suggestion_is_offered_again_only_to_cards_under_10_gb() {
        let (dir, mut app) = folder("reco-version");
        app.s.set("reco_version", "7");
        // The PC not read yet: nothing, and nothing kept.
        app.offer_reco();
        assert_eq!((app.reco_offer, app.s.get("reco_version")), (None, "7"));
        // 12 GB, and a card whose memory is not known: the 7 is theirs.
        for pc in [card("NVIDIA GeForce RTX 4070", 12.0, 2560, 1440), card("?", 0.0, 2560, 1440)] {
            app.hw = Some(pc);
            app.offer_reco();
            assert_eq!((app.reco_offer, app.s.get("reco_version")), (None, "7"));
        }
        // 8 GB: offered, and the version is kept only once it is seen.
        app.hw = Some(card("NVIDIA GeForce RTX 4060", 8.0, 2560, 1440));
        app.offer_reco();
        assert!(app.reco_offer.is_some());
        assert_eq!(app.s.get("reco_version"), "7");
        app.open_reco();
        assert_eq!(app.reco_offer, None);
        assert_eq!(app.s.get("reco_version"), "8");
        assert_eq!(app.dialogs.len(), 1);
        assert_eq!(app.dialogs.front().map(|d| d.text.starts_with(app.t("m_reco_new").split('{').next().unwrap())), Some(true), "the changed suggestion's words");
        // Once: seen, it is not offered again, on this card or a larger one.
        app.dialogs.clear();
        app.offer_reco();
        assert_eq!(app.reco_offer, None);
        app.hw = Some(card("NVIDIA GeForce RTX 4070", 12.0, 2560, 1440));
        app.offer_reco();
        assert_eq!((app.reco_offer, app.s.get("reco_version")), (None, "8"));
        // A folder that never saw one: offered on a card of any size, as before.
        app.s.set("reco_version", "");
        app.offer_reco();
        assert!(app.reco_offer.is_some());
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 2.0: the Graphics page warns of frame generation on a card under 10 GB wherever its row is
    /// on (FSR or DLSS here, and chosen): with the button above Performance, without it at
    /// Performance or lower; the button sets Performance in the upscaler's own family, and the
    /// page, with each warning on, is drawn.
    #[test]
    fn the_frame_generation_warning_is_always_shown_on_a_card_under_10_gb_where_its_row_is_on() {
        use system::FgWarning;
        let (dir, mut app) = folder("fg-under-10");
        app.s.set("frame_generation", "mvfg 2x");
        app.s.set("upscaler", "fsr quality");
        // The PC not read yet: nothing to say.
        assert_eq!(app.spare_upscaler(), None);
        assert_eq!(app.fg_warning(), None);
        app.hw = Some(card("AMD Radeon RX 7600", 8.0, 1920, 1080));
        // Neither FSR nor DLSS in this folder: the layer turns frame generation off, so there is
        // nothing to warn of.
        assert!(!app.upscaled());
        assert_eq!(app.fg_warning(), None);
        let fsr = dir.join("bin").join("fsr");
        std::fs::create_dir_all(&fsr).unwrap();
        std::fs::write(fsr.join("amd_fidelityfx_loader_dx12.dll"), b"").unwrap();
        assert!(app.upscaled());
        assert_eq!(app.fg_warning(), Some(FgWarning::Spare("fsr performance".to_owned())));
        // The page with the warning and its button on is drawn, and nothing is changed by it.
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        let draw = |app: &mut App| {
            for _ in 0..2 {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))), ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| app.upscaling(ui));
                });
                out.textures_delta.clear();
            }
        };
        draw(&mut app);
        assert_eq!((app.s.get("upscaler"), app.s.get("frame_generation")), ("fsr quality", "mvfg 2x"));
        // At Performance or lower: the warning alone; the game's own anti-aliasing: none (its row is off).
        for chosen in ["fsr performance", "fsr ultra performance"] {
            app.s.set("upscaler", chosen);
            assert_eq!(app.fg_warning(), Some(FgWarning::Plain), "{chosen}");
            assert_eq!(app.spare_upscaler(), None, "{chosen}");
            draw(&mut app);
            assert_eq!((app.s.get("upscaler"), app.s.get("frame_generation")), (chosen, "mvfg 2x"));
        }
        app.s.set("upscaler", "game taa");
        assert_eq!(app.fg_warning(), None);
        // DLSS chosen on an NVIDIA card, with only FSR's files here: the layer runs the same mode by FSR.
        app.hw = Some(card("NVIDIA GeForce RTX 4060", 8.0, 1920, 1080));
        app.s.set("upscaler", "dlss quality");
        assert!(app.upscaled());
        assert_eq!(app.fg_warning(), Some(FgWarning::Spare("dlss performance".to_owned())));
        // Frame generation off: nothing to say, whatever the upscaler.
        app.s.set("frame_generation", "off");
        assert_eq!(app.fg_warning(), None);
        // On a card of 10 GB or more: nothing to say, and the button does nothing.
        app.s.set("frame_generation", "xess 2x");
        app.hw = Some(card("NVIDIA GeForce RTX 4070", 12.0, 1920, 1080));
        assert_eq!(app.fg_warning(), None);
        app.use_performance();
        assert_eq!(app.s.get("upscaler"), "dlss quality", "the button does nothing where there is no warning");
        // The card under 10 GB: the button sets Performance, in the family chosen, and the button is gone.
        app.hw = Some(card("NVIDIA GeForce RTX 4060", 8.0, 1920, 1080));
        app.use_performance();
        assert_eq!(app.s.get("upscaler"), "dlss performance");
        assert_eq!(app.spare_upscaler(), None);
        assert_eq!(app.fg_warning(), Some(FgWarning::Plain));
        // An AMD card is never given DLSS: Performance in FSR's family.
        app.hw = Some(card("AMD Radeon RX 7600", 8.0, 1920, 1080));
        app.s.set("upscaler", "fsr balanced");
        assert_eq!(app.spare_upscaler().as_deref(), Some("fsr performance"));
        app.use_performance();
        assert_eq!(app.s.get("upscaler"), "fsr performance");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preparation's process as the tests stand it in: it leaves when told to (or once ended),
    /// and says whether it was ended.
    #[derive(Clone, Default)]
    pub(super) struct FakeRun {
        exit: std::rc::Rc<std::cell::Cell<Option<Option<i32>>>>,
        killed: std::rc::Rc<std::cell::Cell<bool>>,
    }

    impl FakeRun {
        fn leave(&self, code: i32) {
            self.exit.set(Some(Some(code)));
        }

        fn killed(&self) -> bool {
            self.killed.get()
        }
    }

    impl Run for FakeRun {
        fn ended(&mut self) -> Option<Option<i32>> {
            self.exit.get()
        }

        fn end(&mut self) {
            self.killed.set(true);
            if self.exit.get().is_none() {
                self.exit.set(Some(Some(1)));
            }
        }
    }

    /// A folder whose earlier games left a list of pipelines, now at version 2.0.1 (shader key
    /// `manifest k.2`), its shaders last prepared for 2.0.0 (`manifest k.1`): an update.
    fn updated(name: &str) -> (PathBuf, App) {
        let (dir, mut app) = folder(name);
        let layer = app.root.layer.clone().unwrap();
        let pipelines = paths::cache_dir(&layer.home, app.s.get("cache_dir")).join("pipelines");
        std::fs::create_dir_all(&pipelines).unwrap();
        std::fs::write(pipelines.join("created-pipelines.bin"), b"pipelines").unwrap();
        app.root.version = "2.0.1".to_owned();
        app.prep.key = Some("manifest k.2".to_owned());
        app.caps_rx = None;
        app.s.set("prepared_for", "2.0.0|manifest k.1|");
        (dir, app)
    }

    /// After an update, opening the window starts nothing (Home says PLAY will prepare). PLAY asks
    /// first, its buttons saying what each does: Enter is "Play without" (the game, nothing kept,
    /// asked again at the next PLAY), Escape neither; "Prepare and play" prepares, PLAY waits, and
    /// once it ended well the shaders are kept as prepared and the game starts. From then on it is
    /// not asked: another driver prepares at once, and a failure is said before the game.
    #[test]
    fn play_asks_before_its_first_preparation_then_prepares_and_starts_the_game() {
        let (dir, mut app) = updated("prepare-play");
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        for _ in 0..4 {
            app.first_frames(&ctx);
        }
        assert!(app.prep.runs.is_empty() && app.dialogs.is_empty(), "the window opened prepares nothing");
        assert!(app.prepare_waits());
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), events, ..Default::default() };
            let mut led = None;
            let mut out = ctx.run_ui(input, |ui| {
                if let Some(then) = app.show_dialog(ui.ctx()) {
                    led = Some(then);
                }
            });
            out.textures_delta.clear();
            led
        };
        let key = |key: egui::Key| {
            let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
            vec![event(true), event(false)]
        };
        // PLAY, past its first checks: asked, nothing started.
        app.play(&ctx, 9);
        let d = app.dialogs.front().expect("the question");
        assert_eq!(d.text, app.t("m_prepare_ask"));
        assert!(d.careful && d.labels == Some((app.t("b_prepare_play"), app.t("b_play_unprepared"))));
        assert!(matches!((&d.yes, &d.no), (Then::PrepareAndPlay, Then::PlayUnprepared)));
        assert!(app.prep.runs.is_empty() && app.prep.games == 0);
        // Enter is its No: the game without them, not kept, the question not taken as answered.
        assert!(frame(&mut app, Vec::new()).is_none() && frame(&mut app, Vec::new()).is_none());
        let led = frame(&mut app, key(egui::Key::Enter)).expect("answered");
        assert!(matches!(led, Then::PlayUnprepared), "Enter said prepare");
        app.run(led, &ctx);
        assert_eq!((app.prep.games, app.prep.runs.len()), (1, 0));
        assert_eq!(app.s.get("prepared_for"), "2.0.0|manifest k.1|");
        assert!(app.s.get("prepare_asked").is_empty());
        // The next press of PLAY asks again; Escape answers neither.
        app.prep.passed = false;
        app.play(&ctx, 9);
        assert!(frame(&mut app, Vec::new()).is_none() && frame(&mut app, Vec::new()).is_none());
        let led = frame(&mut app, key(egui::Key::Escape)).expect("closed");
        assert!(matches!(led, Then::Nothing), "Escape answered");
        assert!(app.dialogs.is_empty());
        assert_eq!((app.prep.games, app.prep.runs.len()), (1, 0));
        // Prepare and play: started, the game not yet; PLAY waits meanwhile.
        app.prep.passed = false;
        app.play(&ctx, 9);
        let d = app.dialogs.pop_front().expect("asked again");
        app.run(d.yes, &ctx);
        assert_eq!(app.s.get("prepare_asked"), "1");
        assert_eq!(app.prep.runs.len(), 1);
        assert!(app.preparing.as_ref().is_some_and(|p| p.then_play && !p.told));
        assert!(!app.prepare_waits(), "Home's line goes while it prepares");
        app.play(&ctx, 0);
        app.poll_prepare(&ctx);
        assert!(app.preparing.is_some() && app.dialogs.is_empty() && app.prep.games == 1);
        // Ended well: kept as prepared, then the game.
        app.prep.runs[0].leave(0);
        app.poll_prepare(&ctx);
        assert!(app.preparing.is_none() && app.dialogs.is_empty());
        assert_eq!(app.s.get("prepared_for"), "2.0.1|manifest k.2|");
        assert_eq!(app.prep.games, 2);
        // Nothing changed since: the game at once.
        assert!(!app.prepare_waits());
        app.prep.passed = false;
        app.play(&ctx, 9);
        assert_eq!((app.prep.games, app.prep.runs.len()), (3, 1));
        // Another driver: not asked again, prepared at once; a failure is said, then the game.
        let mut pc = card("NVIDIA GeForce RTX 4070", 12.0, 1920, 1080);
        pc.driver = Some(system::Driver { version: "32.0.15.7000".into(), date: (2026, 12, 1), page: "" });
        app.hw = Some(pc);
        app.s.set("prepared_for", "2.0.1|manifest k.2|32.0.15.6094 NVIDIA GeForce RTX 4070");
        assert!(app.prepare_waits());
        app.prep.passed = false;
        app.play(&ctx, 9);
        assert!(app.dialogs.is_empty() && app.prep.runs.len() == 2);
        app.prep.runs[1].leave(3);
        app.poll_prepare(&ctx);
        let d = app.dialogs.pop_front().expect("the failure said");
        assert!(d.kind == Kind::Warning && matches!(d.yes, Then::Play(10)));
        assert_eq!(app.s.get("prepared_for"), "2.0.1|manifest k.2|32.0.15.6094 NVIDIA GeForce RTX 4070", "a failure is not kept");
        app.run(d.yes, &ctx);
        assert_eq!(app.prep.games, 4);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The native engine: offered only where its files are; made ready first, then its game; skipped, or
    /// where it cannot run or does not open, the usual engine (said why, but for a skip); once ready it
    /// starts at once, and a game that closed well or was ended from here says nothing.
    #[test]
    fn the_native_engine_is_made_ready_and_gives_way_to_the_usual_one() {
        let (dir, mut app) = folder("native-engine");
        let ctx = egui::Context::default();
        let layer = app.root.layer.clone().unwrap();
        assert_eq!(app.s.get("engine"), "native", "the default");
        app.s.set("prepare_auto", "off");
        app.caps_rx = None;
        assert!(!app.native_wanted(), "a release without it");
        let native = dir.join("bin").join("native");
        std::fs::create_dir_all(&native).unwrap();
        for name in ["clancy-native.exe", "clancy_native.dll", "render.pipelines"] {
            std::fs::write(native.join(name), b"x").unwrap();
        }
        assert!(app.native_wanted());
        let press = |app: &mut App| {
            app.native.instead = false;
            app.play(&ctx, 8);
        };
        // Skipped: the usual one, nothing said.
        press(&mut app);
        assert!(app.preparing.as_ref().is_some_and(|p| p.native && p.told) && app.prep.games == 0);
        app.skip_prepare();
        app.prep.runs[0].leave(preload::EXIT_STOPPED);
        app.poll_prepare(&ctx);
        assert!(app.preparing.is_none() && app.dialogs.is_empty() && app.prep.games == 1 && app.native.game.is_none());
        // A card it does not run on: said, then the usual one.
        press(&mut app);
        std::fs::create_dir_all(layer.home.join("logs")).unwrap();
        std::fs::write(layer.home.join("logs").join(engine::SETUP_LOG), "refused\tcard\tCard 1 lacks mesh shaders\n").unwrap();
        app.prep.runs[1].leave(3);
        app.poll_prepare(&ctx);
        let d = app.dialogs.pop_front().expect("said why");
        assert!(d.text.contains("Card 1 lacks mesh shaders") && matches!(d.yes, Then::Play(9)) && app.prep.games == 1);
        app.run(d.yes, &ctx);
        assert!(app.prep.games == 2 && app.native.game.is_none() && app.dialogs.is_empty());
        assert_eq!(app.s.get("engine"), "native", "the choice stays");
        // Ready: its own game, watched while it opens.
        press(&mut app);
        app.prep.runs[2].leave(0);
        app.poll_prepare(&ctx);
        assert!(app.prep.games == 2 && app.native.game.is_some() && app.dialogs.is_empty());
        app.poll_native(&ctx);
        assert!(app.native.game.is_some());
        // It ends at once with an error: the usual one, with its log's word.
        std::fs::write(layer.home.join("logs").join(engine::LOG), "1 ERROR a::b: the game cannot start: no room\n").unwrap();
        app.prep.runs[3].leave(1);
        app.poll_native(&ctx);
        let d = app.dialogs.pop_front().expect("said why");
        assert!(d.text.contains("the game cannot start: no room") && app.native.game.is_none());
        app.run(d.yes, &ctx);
        assert!(app.prep.games == 3 && app.native.game.is_none());
        // Closed by the player, or ended from here: nothing said.
        for (code, here) in [(0, false), (1, true)] {
            app.native.instead = false;
            app.start_native(&layer, &dlssint8::Gate::default()).unwrap();
            app.native.ended_here = here;
            app.prep.runs.last().unwrap().leave(code);
            app.poll_native(&ctx);
            assert!(app.dialogs.is_empty() && app.native.game.is_none() && app.prep.games == 3);
        }
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Prepare button prepares the engine that will run, and opens no game after it.
    #[test]
    fn prepare_by_itself_makes_the_native_engine_ready_and_compiles_without_a_game() {
        let (dir, mut app) = folder("native-prepare");
        let ctx = egui::Context::default();
        app.caps_rx = None;
        app.s.set("prepare_auto", "off");
        app.hw = Some(card("AMD Radeon RX 9070 XT", 16.0, 2560, 1440));
        let native = dir.join("bin").join("native");
        std::fs::create_dir_all(&native).unwrap();
        for name in ["clancy-native.exe", "clancy_native.dll", "render.pipelines"] {
            std::fs::write(native.join(name), b"x").unwrap();
        }
        app.prepare_shaders();
        assert!(app.preparing.as_ref().is_some_and(|p| p.native && !p.compiles && !p.then_play));
        // What its preparation leaves.
        for name in [engine::PROGRAM, "render.pack"] {
            std::fs::write(native.join(name), b"x").unwrap();
        }
        let layer = app.root.layer.clone().unwrap();
        engine::keep_ready(&app.s, &layer, &app.root.version, "AMD Radeon RX 9070 XT");
        app.prep.runs[0].leave(0);
        app.poll_prepare(&ctx);
        assert!(app.preparing.as_ref().is_some_and(|p| p.compiles && p.second && !p.then_play && !p.behind));
        app.prep.runs[1].leave(0);
        app.poll_prepare(&ctx);
        assert!(app.preparing.is_none() && app.native.game.is_none() && app.prep.games == 0 && app.dialogs.len() == 1, "said, and no game");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every pipeline of the native engine is compiled before its first game, once; a Skip plays without, and the rest is made after the
    /// game, where PLAY ends that and starts over.
    #[test]
    fn every_pipeline_is_compiled_before_the_native_game_or_behind_it() {
        let (dir, mut app) = folder("native-compile");
        let ctx = egui::Context::default();
        let layer = app.root.layer.clone().unwrap();
        app.caps_rx = None;
        let mut pc = card("AMD Radeon RX 9070 XT", 16.0, 2560, 1440);
        pc.driver = Some(system::Driver { version: "32.0.1".into(), date: (2026, 12, 1), page: "" });
        app.hw = Some(pc);
        let native = dir.join("bin").join("native");
        std::fs::create_dir_all(&native).unwrap();
        for name in ["clancy-native.exe", "clancy_native.dll", "render.pipelines"] {
            std::fs::write(native.join(name), b"x").unwrap();
        }
        let kept = paths::cache_dir(&layer.home, app.s.get("cache_dir")).join("pipelines").join("pc");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("pipelines.list"), b"x").unwrap();
        // Made ready, and at once on with the compiling.
        app.play(&ctx, 8);
        app.prep.runs[0].leave(0);
        app.poll_prepare(&ctx);
        assert!(app.preparing.as_ref().is_some_and(|p| p.compiles && p.second && p.then_play && !p.behind) && app.native.game.is_none());
        // Skipped: its game all the same, in the native engine.
        std::fs::write(native.join("compiling.txt"), "1\n").unwrap();
        app.skip_prepare();
        app.prep.runs[1].leave(preload::EXIT_STOPPED);
        app.poll_prepare(&ctx);
        assert!(!native.join("compiling.txt").exists(), "a skip is not counted as a crash");
        assert!(app.native.game.is_some() && app.native.after && app.dialogs.is_empty() && app.prep.games == 0);
        // The game open, then closed: the rest.
        app.poll_after();
        assert!(app.preparing.is_none());
        app.prep.runs[2].leave(0);
        app.poll_native(&ctx);
        app.poll_after();
        assert!(app.preparing.is_none(), "it may start itself again");
        app.native.closed = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(11));
        app.poll_after();
        assert!(app.preparing.as_ref().is_some_and(|p| p.behind && !p.then_play) && !app.native.after);
        // PLAY has it stop.
        app.play(&ctx, 0);
        assert!(app.preparing.as_ref().is_some_and(|p| p.stop.is_some() && p.then_play));
        // Through before it heard that: written down for this driver alone.
        app.preparing.as_mut().unwrap().then_play = false;
        app.prep.runs[3].leave(0);
        app.poll_prepare(&ctx);
        assert!(app.preparing.is_none() && !app.compile_first(&layer, false));
        app.hw.as_mut().unwrap().driver.as_mut().unwrap().version = "32.0.2".into();
        assert!(app.compile_first(&layer, false), "another driver");
        app.preparing = None;
        app.s.set("prepare_auto", "off");
        assert!(!app.compile_first(&layer, false), "not wanted");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Skip: a clancy.exe that takes a stop gets its stop file and is waited for (its exit 79 is no
    /// failure), another is ended at once; one that has not left in 20 s is ended. A skip is never
    /// kept as prepared, and PLAY goes on.
    #[test]
    fn skip_asks_a_stop_or_ends_the_preparation_and_is_never_kept() {
        let (dir, mut app) = updated("prepare-skip");
        let ctx = egui::Context::default();
        app.s.set("prepare_asked", "1");
        let logs = preload::logs_of(app.root.layer.as_ref().unwrap());
        assert!(logs.starts_with(&app.root.layer.as_ref().unwrap().data), "the data folder's logs");
        let stop = logs.join(preload::STOP_FILE);
        let start = |app: &mut App, told: bool| {
            app.caps = Some(caps::Caps::parse(if told { "preload_progress\t1\n" } else { "controls\t1\n" }));
            app.prep.passed = false;
            app.prep.status = Some(Some(preload::Status { pending: 300, reason: preload::Reason::Missing }));
            app.play(&ctx, 9);
            assert!(app.dialogs.is_empty() && app.preparing.as_ref().is_some_and(|p| p.told == told));
            app.prep.runs.last().cloned().expect("started")
        };
        for told in [true, false] {
            let games = app.prep.games;
            let run = start(&mut app, told);
            app.skip_prepare();
            assert_eq!(stop.is_file(), told, "the stop file only where it is taken");
            assert_eq!(run.killed(), !told, "ended at once only where no stop is taken");
            if told {
                // It keeps what it made and leaves: PLAY waits for it.
                app.poll_prepare(&ctx);
                assert!(app.preparing.is_some() && app.prep.games == games);
                run.leave(preload::EXIT_STOPPED);
            }
            app.poll_prepare(&ctx);
            assert!(app.preparing.is_none() && app.dialogs.is_empty(), "a stop is no failure");
            assert_eq!(app.s.get("prepared_for"), "2.0.0|manifest k.1|", "a skip is not kept");
            assert_eq!(app.prep.games, games + 1, "PLAY goes on");
            let _ = std::fs::remove_file(&stop);
        }
        // A stop not taken in time: ended.
        let run = start(&mut app, true);
        app.skip_prepare();
        app.poll_prepare(&ctx);
        assert!(!run.killed() && app.preparing.is_some());
        if let Some(p) = &mut app.preparing {
            p.stop = std::time::Instant::now().checked_sub(STOP_GRACE);
        }
        app.poll_prepare(&ctx);
        assert!(run.killed() && app.preparing.is_none());
        assert_eq!(app.s.get("prepared_for"), "2.0.0|manifest k.1|");
        // The button's preparation, skipped: nothing kept, nothing started after it.
        let games = app.prep.games;
        app.caps = Some(caps::Caps::default());
        app.prepare_shaders();
        let run = app.prep.runs.last().cloned().unwrap();
        app.skip_prepare();
        app.poll_prepare(&ctx);
        assert!(run.killed() && app.preparing.is_none() && app.dialogs.is_empty());
        assert_eq!((app.prep.games, app.s.get("prepared_for")), (games, "2.0.0|manifest k.1|"));
        // Ended well, from the button: kept, said, no game.
        app.prepare_shaders();
        app.prep.runs.last().unwrap().leave(0);
        app.poll_prepare(&ctx);
        assert_eq!(app.s.get("prepared_for"), "2.0.1|manifest k.2|");
        assert!(app.dialogs.pop_front().is_some_and(|d| d.kind == Kind::Info) && app.prep.games == games);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preparation that fails twice with as much left to make is not begun again by PLAY; the button
    /// still does it.
    #[test]
    fn play_gives_up_a_preparation_that_never_gets_anywhere() {
        let (dir, mut app) = updated("prepare-stuck");
        let ctx = egui::Context::default();
        app.s.set("prepare_asked", "1");
        app.caps = Some(caps::Caps::parse("preload_progress\t1\n"));
        for (runs, pending) in [(1, 300), (2, 300), (2, 300), (3, 200)] {
            let games = app.prep.games;
            app.prep.passed = false;
            app.prep.status = Some(Some(preload::Status { pending, reason: preload::Reason::Missing }));
            app.play(&ctx, 9);
            assert_eq!(app.prep.runs.len(), runs, "{pending} left");
            if app.preparing.is_some() {
                app.prep.runs.last().unwrap().leave(3);
                app.poll_prepare(&ctx);
                assert!(app.dialogs.pop_front().is_some(), "the failure said");
            } else {
                assert_eq!(app.prep.games, games + 1, "the game starts");
            }
        }
        app.prepare_shaders();
        assert_eq!(app.prep.runs.len(), 4);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The preparation's last line says it finished: kept as prepared, whatever the exit; a count
    /// without it and an exit that is not 0 is a failure.
    #[test]
    fn a_preparation_that_says_it_finished_has() {
        let (dir, mut app) = updated("prepare-done");
        let ctx = egui::Context::default();
        app.s.set("prepare_asked", "1");
        app.caps = Some(caps::Caps::parse("preload_progress\t1\n"));
        let progress = preload::logs_of(app.root.layer.as_ref().unwrap()).join(preload::PROGRESS_FILE);
        std::fs::create_dir_all(progress.parent().unwrap()).unwrap();
        for (done, kept) in [("0", "2.0.0|manifest k.1|"), ("1", "2.0.1|manifest k.2|")] {
            app.prep.passed = false;
            app.prep.status = Some(Some(preload::Status { pending: 300, reason: preload::Reason::Missing }));
            app.play(&ctx, 9);
            std::fs::write(&progress, format!("made\t300\ntotal\t300\nphase\tflushing\ndone\t{done}\nfailed\t0\nstopped\t0\n")).unwrap();
            app.prep.runs.last().unwrap().leave(1);
            app.poll_prepare(&ctx);
            assert_eq!(app.s.get("prepared_for"), kept);
            assert_eq!(app.dialogs.pop_front().is_some(), done == "0", "a failure is said");
        }
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The first game with the weather fix has the saves of before it copied, once; a copy that fails
    /// leaves that game without it, says so, and the choice stays for the next PLAY.
    #[test]
    fn the_saves_are_kept_before_the_first_game_with_the_weather_fix() {
        let (dir, mut app) = folder("weather-first");
        let ctx = egui::Context::default();
        let game = PathBuf::from(app.s.get("game_dir"));
        // Off by default (2.0): turned on by the player.
        app.s.set("weather_fix", "on");
        {
            // Without the title's id: off, said once.
            app.weather_said = false;
            for said in [true, false] {
                app.play(&ctx, 10);
                assert!(!app.prep.weather);
                assert_eq!(app.dialogs.pop_front().is_some_and(|d| d.text == app.t("m_weather_no_id")), said);
            }
            app.prep.games = 0;
            std::fs::write(game.join("MicrosoftGame.config"), "<Game><TitleId>7952987A</TitleId></Game>").unwrap();
        }
        let id = paths::title_id(app.s.get("game_dir")).expect("the title's id");
        let layer = app.root.layer.clone().unwrap();
        let saves = layer.data.join(&id).join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(saves.join("x.bin"), b"winter").unwrap();
        // The game's file says it on (as the Play writes the page's choice): off is its default since 2.0.
        std::fs::write(layer.data.join(id).join("settings.ini"), "weather_fix = on\n").unwrap();
        let backups = layer.home.join("backups");
        let copies = || std::fs::read_dir(&backups).map_or(0, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("before-weather-fix-")).count());
        // The copy cannot be made (a file where the folder goes).
        std::fs::write(&backups, b"").unwrap();
        app.play(&ctx, 10);
        assert_eq!((app.prep.games, app.prep.weather), (1, false));
        assert!(app.s.on("weather_fix"));
        assert!(app.dialogs.pop_front().is_some_and(|d| d.kind == Kind::Warning));
        std::fs::remove_file(&backups).unwrap();
        // The next PLAY: copied, on; the one after copies nothing more.
        for games in [2, 3] {
            app.play(&ctx, 10);
            assert_eq!((app.prep.games, app.prep.weather, copies()), (games, true, 1));
            assert!(app.dialogs.is_empty());
        }
        // Another data folder: its saves are copied too.
        let other = dir.join("other").join("data");
        std::fs::create_dir_all(other.join(paths::title_id(app.s.get("game_dir")).unwrap()).join("saves")).unwrap();
        app.data_folder_chosen(other);
        app.dialogs.clear();
        // Turned off by the player: nothing to copy; on again: these are copied.
        app.s.set("weather_fix", "off");
        app.play(&ctx, 10);
        assert_eq!(copies(), 1);
        assert!(!app.s.on("weather_fix") && app.dialogs.is_empty());
        app.s.set("weather_fix", "on");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        app.play(&ctx, 10);
        assert_eq!((app.prep.weather, copies()), (true, 2));
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A save of another console: looked at, asked about with what it holds and what becomes of the
    /// saves here, then brought, the backup named; a failure in the player's words. Nothing starts
    /// while another task works, and the window does not close over the writing.
    #[test]
    fn a_console_save_is_looked_at_asked_about_then_brought() {
        let (dir, mut app) = folder("console-save");
        let ctx = egui::Context::default();
        let from = dir.join("save.zip");
        // Each step as its task would end: the answer given in place of clancy.exe's.
        let answer = |app: &mut App, bring: bool, said: Result<Vec<String>, String>| {
            app.dialogs.clear();
            let (tx, rx) = channel();
            app.task = Some(Task { work: Work::ConsoleSave(from.clone(), bring), progress: Arc::new(Mutex::new(String::new())), done: rx });
            tx.send(said).unwrap();
            app.poll(&ctx);
            assert!(app.task.is_none());
            app.dialogs.pop_front().expect("said")
        };
        let look = "dry_run\t1\nfound\ta\tps5_decrypted\tCompany Cars\t70.29\nskipped\tb\tencrypted\nbackup\t-\nnote\tautosave\tx\nslot\tSARC0002\td\ndone\t1\n";
        let d = answer(&mut app, false, Ok(vec![look.to_owned()]));
        assert!(d.text.contains("Company Cars, 70.29% (PS5)"), "{}", d.text);
        assert!(d.text.contains(app.t("csave_autosave")) && d.text.contains(&fmt(app.t("csave_skipped"), &["1"])));
        assert!(matches!(&d.yes, Then::ConsoleSave(p) if *p == from) && matches!(d.no, Then::Nothing));
        let d = answer(&mut app, true, Ok(vec!["found\ta\tps5_decrypted\tN\t1\nbackup\tC:\\b\\import-1\nslot\tSARC0002\td\ndone\t1\n".to_owned()]));
        assert!(d.kind == Kind::Info && d.text.starts_with(app.t("csave_done")) && d.text.contains("C:\\b\\import-1"));
        let d = answer(&mut app, false, Ok(vec!["error\tencrypted\tsealed\n".to_owned()]));
        assert!(d.kind == Kind::Warning && d.text == app.t("csave_e_sealed") && matches!(d.yes, Then::Nothing));
        let d = answer(&mut app, true, Err("not started".to_owned()));
        assert!(d.text.contains("not started"));
        // Another task under way: said, not started.
        app.dialogs.clear();
        let (_tx, rx) = channel();
        app.task = Some(Task { work: Work::ConsoleSave(from.clone(), true), progress: Arc::new(Mutex::new(String::new())), done: rx });
        app.console_save(from.clone(), false);
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(app.t("why_busy").to_owned()));
        // Nor do these saves change under it, nor the game start over it (a question answered late).
        app.replace_saves(&dir);
        app.play(&ctx, 6);
        for _ in 0..2 {
            assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(app.t("why_busy").to_owned()));
        }
        assert_eq!(app.prep.games, 0);
        // The window closed over the writing: held, said once.
        let close = || egui::RawInput {
            viewports: std::iter::once((egui::ViewportId::ROOT, egui::ViewportInfo { events: vec![egui::ViewportEvent::Close], ..Default::default() })).collect(),
            ..Default::default()
        };
        for _ in 0..2 {
            let mut out = ctx.run_ui(close(), |ui| app.hold_close(ui.ctx()));
            out.textures_delta.clear();
            let held = out.viewport_output.values().any(|v| v.commands.contains(&egui::ViewportCommand::CancelClose));
            assert!(held && app.dialogs.len() == 1);
        }
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// PLAY going on after a wait: not over a task started meanwhile, nor into a folder without the
    /// game chosen meanwhile. Right after the start it waits for what clancy.exe can do.
    #[test]
    fn play_goes_on_after_a_wait_only_where_it_still_may() {
        let (dir, mut app) = updated("prepare-resume");
        let ctx = egui::Context::default();
        app.s.set("prepare_asked", "1");
        // What clancy.exe can do is not known yet: waited for, nothing started as for an older one.
        let (tx, rx) = channel();
        app.caps_rx = Some(rx);
        app.play(&ctx, 9);
        assert!(app.prep.caps_wait && app.prep.runs.is_empty() && app.prep.games == 0 && app.dialogs.is_empty());
        // A second press meanwhile is no second PLAY.
        app.play(&ctx, 0);
        assert!(app.prep.caps_wait && app.dialogs.is_empty() && app.prep.games == 0);
        tx.send(Err("no answer".to_owned())).unwrap();
        app.poll(&ctx);
        assert!(!app.prep.caps_wait && app.prep.runs.len() == 1 && app.preparing.is_some());
        // Another folder chosen while it prepared: said, no game.
        let game = app.s.get("game_dir").to_owned();
        app.s.set("game_dir", dir.join("nothing here").to_string_lossy());
        app.prep.runs[0].leave(0);
        app.poll_prepare(&ctx);
        assert_eq!(app.prep.games, 0);
        assert!(app.dialogs.pop_front().is_some_and(|d| d.text == app.t("m_folder")));
        app.s.set("game_dir", game);
        app.play(&ctx, 10);
        assert_eq!(app.prep.games, 1);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The launcher closed while it prepares: asked to stop (what is made is kept), no game after it.
    #[test]
    fn closing_the_launcher_stops_the_preparation() {
        let (dir, mut app) = updated("prepare-close");
        let ctx = egui::Context::default();
        app.s.set("prepare_asked", "1");
        app.play(&ctx, 9);
        assert!(app.preparing.is_some());
        let mut input = egui::RawInput::default();
        input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        let mut out = ctx.run_ui(input, |ui| app.hold_close(ui.ctx()));
        out.textures_delta.clear();
        assert!(app.prep.runs[0].killed(), "an older clancy.exe takes no stop: ended");
        app.poll_prepare(&ctx);
        assert!(app.preparing.is_none() && app.prep.games == 0 && app.dialogs.is_empty());
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Shaders kept as prepared before the card was read take its driver once it is, so that the
    /// next driver or card is seen; one kept for another version is left as it was.
    #[test]
    fn the_driver_read_late_joins_what_was_prepared() {
        let (dir, mut app) = updated("prepare-driver");
        let mut pc = card("NVIDIA GeForce RTX 4070", 12.0, 1920, 1080);
        pc.driver = Some(system::Driver { version: "32.0.15.7000".into(), date: (2026, 12, 1), page: "" });
        app.hw = Some(pc);
        app.fill_prepared_driver();
        assert_eq!(app.s.get("prepared_for"), "2.0.0|manifest k.1|");
        app.s.set("prepared_for", "2.0.1|manifest k.2|");
        app.fill_prepared_driver();
        assert_eq!(app.s.get("prepared_for"), "2.0.1|manifest k.2|32.0.15.7000 NVIDIA GeForce RTX 4070");
        assert!(!app.prepare_waits());
        // Another card with the same driver.
        app.hw.as_mut().unwrap().gpu = "NVIDIA GeForce RTX 5080".to_owned();
        assert!(app.prepare_waits());
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Skip pressed while the preparation was already finishing: it leaves with 0 and all of it made,
    /// which is kept as prepared; with 0 but its last line saying it stopped, it is not.
    #[test]
    fn a_skip_too_late_is_a_preparation_done() {
        let (dir, mut app) = updated("prepare-late");
        let ctx = egui::Context::default();
        app.s.set("prepare_asked", "1");
        app.caps = Some(caps::Caps::parse("preload_progress\t1\n"));
        let progress = preload::logs_of(app.root.layer.as_ref().unwrap()).join(preload::PROGRESS_FILE);
        for (stopped, kept) in [("1", "2.0.0|manifest k.1|"), ("0", "2.0.1|manifest k.2|")] {
            let games = app.prep.games;
            app.prep.passed = false;
            app.prep.status = Some(Some(preload::Status { pending: 300, reason: preload::Reason::Missing }));
            app.play(&ctx, 9);
            app.skip_prepare();
            std::fs::write(&progress, format!("made\t300\ntotal\t300\nphase\tflushing\ndone\t1\nfailed\t0\nstopped\t{stopped}\n")).unwrap();
            app.prep.runs.last().unwrap().leave(0);
            app.poll_prepare(&ctx);
            assert!(app.preparing.is_none() && app.dialogs.is_empty());
            assert_eq!((app.s.get("prepared_for"), app.prep.games), (kept, games + 1));
        }
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a clancy.exe that says what the cache lacks, PLAY asks it (on its thread) and goes on from
    /// its answer: nothing left is kept as prepared, a status that cannot tell prepares nothing, no
    /// answer goes by the version as without it. The switch off never prepares, nor does anything
    /// with this folder's game open.
    #[test]
    fn play_asks_what_the_cache_lacks_and_never_prepares_off_or_over_the_game() {
        let (dir, mut app) = updated("prepare-status");
        let ctx = egui::Context::default();
        app.caps = Some(caps::Caps::parse("preload_progress\t1\n"));
        // Its answer to come: PLAY waits (a press does nothing), then goes on.
        let (tx, rx) = channel();
        app.prep.status_rx = Some(rx);
        app.play(&ctx, 0);
        assert_eq!(app.prep.games, 0);
        tx.send(Some(preload::Status { pending: 0, reason: preload::Reason::Nothing })).unwrap();
        app.poll(&ctx);
        assert!(app.prep.status_rx.is_none() && app.prep.runs.is_empty() && app.dialogs.is_empty());
        assert_eq!(app.prep.games, 1);
        assert_eq!(app.s.get("prepared_for"), "2.0.1|manifest k.2|", "nothing left: kept");
        // No card listed (or Wine): it cannot tell, nothing by itself, nothing kept.
        app.s.set("prepared_for", "2.0.0|manifest k.1|");
        app.prep.passed = false;
        app.prep.status = Some(Some(preload::Status { pending: 900, reason: preload::Reason::Unsure }));
        app.play(&ctx, 9);
        assert!(app.prep.runs.is_empty() && app.dialogs.is_empty() && app.prep.games == 2);
        assert_eq!(app.s.get("prepared_for"), "2.0.0|manifest k.1|");
        // No answer: as without it, the version changed: asked.
        app.prep.passed = false;
        app.prep.status = Some(None);
        app.play(&ctx, 9);
        assert!(matches!(app.dialogs.pop_front().map(|d| d.yes), Some(Then::PrepareAndPlay)));
        // The switch off: the game at once, Home says nothing, nothing kept.
        app.s.set("prepare_auto", "off");
        assert!(!app.prepare_waits());
        app.prep.passed = false;
        app.prep.status = None;
        app.play(&ctx, 9);
        assert!(app.prep.runs.is_empty() && app.dialogs.is_empty() && app.prep.games == 3 && app.prep.status_rx.is_none());
        assert_eq!(app.s.get("prepared_for"), "2.0.0|manifest k.1|");
        // This folder's game open: neither the button nor PLAY's question starts it.
        app.s.set("prepare_auto", "on");
        app.running = (Some(std::time::Instant::now()), vec![4242]);
        app.prepare_shaders();
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(app.t("m_close_game").to_owned()));
        app.run(Then::PrepareAndPlay, &ctx);
        assert!(app.prep.runs.is_empty() && app.preparing.is_none());
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The footer while the shaders are prepared: the time taken before a count, none while it
    /// lists, then the count, its share and the time left at the speed of the last seconds; the file
    /// read again only when it changed; Skip in place of the Enter keycap, PLAY waiting.
    #[test]
    fn the_footer_counts_the_preparation_and_says_the_time_left() {
        let (dir, mut app) = updated("prepare-words");
        let ctx = egui::Context::default();
        super::theme::fonts(&ctx, false);
        super::theme::style(&ctx);
        app.s.set("prepare_asked", "1");
        app.caps = Some(caps::Caps::parse("preload_progress\t1\n"));
        app.prep.status = Some(Some(preload::Status { pending: 5000, reason: preload::Reason::Missing }));
        app.play(&ctx, 9);
        let logs = preload::logs_of(app.root.layer.as_ref().unwrap());
        std::fs::create_dir_all(&logs).unwrap();
        let path = logs.join(preload::PROGRESS_FILE);
        // The file as the runtime writes it, changed at `at` (its time set: a file written twice in
        // a tick of the clock would keep its time).
        let put = |text: &str, at: u64| {
            std::fs::write(&path, text).unwrap();
            let f = std::fs::File::options().write(true).open(&path).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000 + at)).unwrap();
        };
        let words = |app: &App| app.preparing.as_ref().map(|p| app.prepare_words(p)).expect("preparing");
        let taken = app.t("m_preparing").split('{').next().unwrap().to_owned();
        assert!(words(&app).0.starts_with(&taken) && words(&app).1.is_none());
        put("made\t0\ntotal\t40\nphase\tlisting\ndone\t0\n", 1);
        app.poll_prepare(&ctx);
        assert!(words(&app).0.starts_with(&taken) && words(&app).1.is_none(), "listing: no count");
        put("made\t1000\ntotal\t5000\nphase\tcompiling\ndone\t0\nfailed\t2\nstopped\t0\n", 2);
        app.poll_prepare(&ctx);
        if let Some(p) = &mut app.preparing {
            // 1,000 made in the last 20 seconds: 50 a second, 4,000 left.
            p.rate = preload::Rate::default();
            p.rate.note(std::time::Duration::from_secs(0), 0);
            p.rate.note(std::time::Duration::from_secs(20), 1000);
        }
        assert_eq!(words(&app), ("Preparing shaders: 1,000 / 5,000 (≈ 2 min)".to_owned(), Some(0.2)));
        // The native engine's two steps: which one, the count and the time left.
        app.s.set("prepare_auto", "on");
        for (second, step) in [(false, "1"), (true, "2")] {
            if let Some(p) = &mut app.preparing {
                (p.native, p.second) = (!second, second);
            }
            assert_eq!(words(&app).0, format!("Step {step} of 2 \u{b7} 1,000 / 5,000 (≈ 2 min)"));
        }
        if let Some(p) = &mut app.preparing {
            (p.native, p.second) = (false, false);
        }
        // Rewritten with the same time: not read again.
        put("made\t4000\ntotal\t5000\nphase\tcompiling\ndone\t0\n", 2);
        app.poll_prepare(&ctx);
        assert!(words(&app).0.contains("1,000 / 5,000"));
        // Writing the cache: the count, no time left.
        put("made\t5000\ntotal\t5000\nphase\tflushing\ndone\t0\n", 3);
        app.poll_prepare(&ctx);
        assert_eq!(words(&app), ("Preparing shaders: 5,000 / 5,000".to_owned(), Some(1.0)));
        // Drawn: the words and Skip, no Enter keycap; PLAY waits.
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 120.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::bottom("footer").exact_size(84.0).show(ui, |ui| app.footer(ui, &c));
            egui::Panel::bottom("progress_strip").exact_size(36.0).show(ui, |ui| app.progress_strip(ui));
        });
        fn walk(shape: &egui::epaint::Shape, texts: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => texts.push(t.galley.job.text.clone()),
                egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, texts)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|s| walk(&s.shape, &mut texts));
        out.textures_delta.clear();
        assert!(texts.iter().any(|t| t.contains("5,000 / 5,000")), "{texts:?}");
        assert!(texts.iter().any(|t| t == app.t("b_skip")) && texts.iter().any(|t| t == app.t("play_wait")), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "Enter"), "{texts:?}");
        // Skip pressed: said as stopping.
        app.skip_prepare();
        assert_eq!(words(&app), (app.t("prep_stopping").to_owned(), None));
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playtime_does_not_tick_while_compiling_shaders() {
        let (dir, mut app) = folder("playtime-compile");
        let run = FakeRun::default();
        app.preparing = Some(Preparing::new(Box::new(run), false, preload::Prepared::default(), true, dir.join("logs")));
        app.running = (Some(std::time::Instant::now()), vec![1234]);
        assert!(!app.playing_now());
        app.playtime.tick(app.playing_now(), None, std::time::Instant::now());
        assert_eq!(app.playtime.snapshot(std::time::Instant::now()).session_secs, None);
        app.preparing = None;
        assert!(app.playing_now());
        app.playtime.tick(app.playing_now(), None, std::time::Instant::now());
        assert!(app.playtime.snapshot(std::time::Instant::now()).session_secs.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_prepare_clears_then_play_and_stops_compilation() {
        let (dir, mut app) = folder("cancel-prepare");
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let run = FakeRun::default();
        app.preparing = Some(Preparing::new(Box::new(run.clone()), true, preload::Prepared::default(), true, logs));
        app.cancel_prepare();
        let p = app.preparing.as_ref().unwrap();
        assert!(!p.then_play, "cancel must never launch the game afterward");
        assert!(p.stop.is_some(), "stop timestamp recorded");
        // Second click forces immediate termination.
        app.cancel_prepare();
        assert!(run.killed(), "second cancel click forces immediate stop");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
