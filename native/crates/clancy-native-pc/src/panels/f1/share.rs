//! Export and import of the F10 menu's settings, to share them as one `.ini`.
//!
//! The file names every setting the menu has by its stable key, in three
//! sections: `[settings]` (the options of `settings.ini`), `[menu]` (the
//! menu's own file and the start options), `[controls]` (the Controls tab:
//! `controls.ini`) and `[controller]` (the controller's button bindings, chords
//! and macros: `settings.ini`'s own `[controller]`). It is self-describing: `[clancy-settings]` has a `format`
//! and a `version`.
//!
//! Nothing machine-specific goes in: no folder (the pipeline cache), no
//! path, no DLL, nothing that names a device, and no memory budget (its
//! sensible size is the card's). On import an unknown key is ignored, a value
//! the option does not take is skipped, and so is an excluded key or a value
//! that is a path, even if a hand-made file has them. Every value goes through
//! the same save path the menu's own changes use.
//!
//! The pure part (`render`, `parse`, `plan`) knows nothing of the running
//! game; `snapshot` reads the menu's state and `apply` puts a plan into it.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::panels::f1::base::game::settings::{SETTINGS, When};

use crate::panels::f1::base::modules::gameinput::mouse::{self, AutoCenterMode, ControlsImport, Profile};
use crate::panels::f1::base::modules::gameinput::{bindings, vibration};

use super::extra::{self, STARTS, Store};
use super::{LAYER_KEYS, Pick, State, look, menu, parse as parse_choice, save};

/// The columns a note has in the classic panel's one line.
const NOTE_COLUMNS: usize = 74;

/// The file the export writes, beside `settings.ini`.
pub(super) const FILE_NAME: &str = "clancy-settings-export.ini";
/// The file of F1 > Settings > Export controls: key bindings and controller bindings only.
pub(super) const CONTROLS_FILE_NAME: &str = "clancy-controls-export.ini";

/// The next import (its dialog) applies only key bindings and controller bindings.
static CONTROLS_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether an entry is one of the custom bindings: the key layout and its keys of
/// `[controls]`, or anything of `[controller]`.
fn is_binding(e: &Entry) -> bool {
    e.section == CONTROLLER_SECTION
        || e.section == CONTROLS_SECTION && (e.key == "profile" || mouse::CONTROLS.iter().any(|m| m.key == e.key))
}

impl Plan {
    /// Only the bindings: the key layout and its keys, and the controller's bindings and macros.
    fn bindings_only(mut self) -> Plan {
        self.settings.clear();
        self.menu.clear();
        self.starts.clear();
        let controls = std::mem::take(&mut self.controls);
        self.controls = ControlsImport { profile: controls.profile, binds: controls.binds, ..ControlsImport::default() };
        self
    }
}
/// The format's name and version, in `[clancy-settings]`.
const FORMAT: &str = "clancy-settings";
const VERSION: u32 = 1;
/// A file larger than this is not a settings file.
const MAX_BYTES: u64 = 1 << 20;

const HEADER: &str = "clancy-settings";
pub(super) const SETTINGS_SECTION: &str = "settings";
pub(super) const MENU_SECTION: &str = "menu";
const CONTROLS_SECTION: &str = "controls";
const CONTROLLER_SECTION: &str = bindings::SECTION;

/// Keys that are never exported and never imported besides the layer's own
/// (`LAYER_KEYS`: folders): the memory budgets, which depend on the machine's
/// card and memory.
const EXCLUDED: &[&str] = &["stream_budget", "card_budget", "host_cache"];

/// Whether `key` is machine-specific: by name, or by looking like a folder,
/// a path, a library or a device.
pub(super) fn excluded(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    LAYER_KEYS.contains(&k.as_str())
        || EXCLUDED.contains(&k.as_str())
        || k.ends_with("_dir")
        || k.ends_with("_id")
        || ["path", "folder", "dll", "device", "guid", "serial"].iter().any(|w| k.contains(w))
}

/// Whether `value` is a path (a drive, a UNC path or a slash).
fn looks_like_path(value: &str) -> bool {
    value.contains(":\\") || value.contains(":/") || value.starts_with("\\\\") || value.starts_with('/') || value.contains('\\')
}

/// One `key = value` of the export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) section: &'static str,
    pub(super) key: String,
    pub(super) value: String,
}

fn entry(section: &'static str, key: &str, value: impl Into<String>) -> Entry {
    Entry { section, key: key.to_owned(), value: value.into() }
}

/// Start options of the menu that are what shows right now, not a value the
/// file keeps.
fn not_kept(key: &str) -> bool {
    key == "panel_shown"
}

/// What the F10 menu has now, as entries, every excluded key left out.
pub(super) fn snapshot(s: &State) -> Vec<Entry> {
    let mut out = Vec::new();
    for o in &s.opts {
        let text = o.wanted.map_or("default", |i| o.def.choices[i].text);
        out.push(entry(SETTINGS_SECTION, o.def.key, text));
    }
    out.push(entry(MENU_SECTION, "see", menu::see(s).to_string()));
    out.push(entry(MENU_SECTION, "text", look::text_name(s)));
    // The console only when it was chosen in the menu: else it follows the host.
    if menu::value(s, "console").is_some() {
        out.push(entry(MENU_SECTION, "console", if menu::series_s(s) { "series-s" } else { "series-x" }));
    }
    for (i, start) in STARTS.iter().enumerate() {
        if start.store == Store::Menu && !not_kept(start.key) {
            out.push(entry(MENU_SECTION, start.key, start.values[extra::current(s, i)].0));
        }
    }
    let profile = mouse::profile();
    out.push(entry(CONTROLS_SECTION, "profile", profile.as_str()));
    out.push(entry(CONTROLS_SECTION, "enabled", if mouse::live_enabled() { "1" } else { "0" }));
    out.push(entry(CONTROLS_SECTION, "sensitivity", format!("{:.2}", mouse::shared_sensitivity())));
    out.push(entry(CONTROLS_SECTION, "invert_y", if mouse::look_invert_y() { "1" } else { "0" }));
    out.push(entry(CONTROLS_SECTION, "wheel_invert", if mouse::wheel_invert() { "1" } else { "0" }));
    out.push(entry(CONTROLS_SECTION, "lmb_melee", mouse::lmb_melee().ini_value()));
    out.push(entry(CONTROLS_SECTION, "vehicle_auto_center", mouse::auto_center_text(mouse::vehicle_auto_center_mode())));
    out.push(entry(CONTROLS_SECTION, "keyboard_driving", if mouse::keyboard_driving_wanted() { "1" } else { "0" }));
    for (key, default) in vibration::STRENGTH_DEFAULTS {
        out.push(entry(CONTROLS_SECTION, key, vibration::text(vibration::strength_value(key).unwrap_or(default))));
    }
    for (source, key) in vibration::SOURCES {
        out.push(entry(CONTROLS_SECTION, key, if vibration::on(source) { "1" } else { "0" }));
    }
    // The Clancy layout remains editable and exports the keys it uses.
    if matches!(profile, Profile::Custom | Profile::Clancy) {
        for m in mouse::CONTROLS {
            if let Some(text) = mouse::binding_text(m.key) {
                out.push(entry(CONTROLS_SECTION, m.key, text));
            }
        }
    }
    // The controller's bindings, chords and macros, as `settings.ini` keeps them.
    for e in s.file.entries() {
        if bindings::entry_ok(e.key, e.value) {
            out.push(entry(CONTROLLER_SECTION, e.key, e.value));
        }
    }
    out.retain(|e| !excluded(&e.key));
    out
}

/// The export's text.
pub(super) fn render(entries: &[Entry]) -> String {
    let mut out = String::from(
        "; Clancy settings export (F10 menu). Share this file and import it with\n\
         ; F10 > Import settings (Picture tab; Display tab in the new look).\n\
         ; Never in it: folders (pipeline cache), paths, DLLs, device names,\n\
         ; memory budgets. Unknown keys are ignored and invalid values skipped.\n\n",
    );
    out.push_str(&format!("[{HEADER}]\nformat = {FORMAT}\nversion = {VERSION}\n"));
    for section in [SETTINGS_SECTION, MENU_SECTION, CONTROLS_SECTION, CONTROLLER_SECTION] {
        let mut any = false;
        for e in entries.iter().filter(|e| e.section == section) {
            if !any {
                out.push_str(&format!("\n[{section}]\n"));
                any = true;
            }
            // A key row's label beside it: the file's names are the layout's old ones
            // (`sprint` is "Jump / Confirm (A)", `crouch` "Sprint / Horn (LS)").
            match mouse::CONTROLS.iter().find(|m| section == CONTROLS_SECTION && m.key == e.key) {
                Some(m) => out.push_str(&format!("{} = {}  ; {}\n", e.key, e.value, m.label)),
                None => out.push_str(&format!("{} = {}\n", e.key, e.value)),
            }
        }
    }
    out
}

/// A line of an import file: its number, section, key and value.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Line {
    pub(super) number: usize,
    pub(super) section: String,
    pub(super) key: String,
    pub(super) value: String,
}

/// The lines of an import file, or why it is not a settings file.
pub(super) fn parse(text: &str) -> Result<Vec<Line>, String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut section = String::new();
    let mut lines = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let t = raw.split([';', '#']).next().unwrap_or("").trim();
        if t.is_empty() {
            continue;
        }
        if let Some(name) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            section = name.trim().to_ascii_lowercase();
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            lines.push(Line { number: i + 1, section: section.clone(), key: k.trim().to_ascii_lowercase(), value: v.trim().to_owned() });
        }
    }
    let header = |key: &str| lines.iter().rev().find(|l| l.section == HEADER && l.key == key).map(|l| l.value.as_str());
    let version = header("version")
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|_| header("format").is_none_or(|f| f.eq_ignore_ascii_case(FORMAT)))
        .ok_or_else(|| "not a settings file made by the export (no [clancy-settings] version)".to_owned())?;
    if version == 0 || version > VERSION {
        return Err(format!("version {version} is not one this build reads (it reads up to {VERSION})"));
    }
    Ok(lines)
}

/// A value of the menu's own file to set.
#[derive(Debug, PartialEq)]
pub(super) enum MenuSet {
    See(u8),
    Text(&'static str),
    Console { series_s: bool },
}

/// What an import will do, checked: nothing here is applied yet.
#[derive(Default)]
pub(super) struct Plan {
    /// An option of `SETTINGS` (its index) and the pick.
    pub(super) settings: Vec<(usize, Pick)>,
    pub(super) menu: Vec<MenuSet>,
    /// A start option of `STARTS` (its index) and the index of its value.
    pub(super) starts: Vec<(usize, usize)>,
    pub(super) controls: ControlsImport,
    /// `[controller]` entries (`bind_*`, `macro_*`), each checked by [`bindings::entry_ok`].
    pub(super) controller: Vec<(String, String)>,
    /// Keys skipped and why.
    pub(super) skipped: Vec<(String, String)>,
    /// Keys the layer does not know (not a failure: a newer file's, say).
    pub(super) ignored: Vec<String>,
}

impl Plan {
    /// How many values the plan sets.
    #[cfg(test)]
    pub(super) fn count(&self) -> usize {
        self.settings.len() + self.menu.len() + self.starts.len() + self.controls.count() + self.controller.len()
    }
}

fn flag(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

fn not_a_value(plan: &mut Plan, name: &str, value: &str) {
    plan.skipped.push((name.to_owned(), format!("`{value}` is not a value it takes")));
}

/// The lines with a key that comes again later left out: of a key written
/// twice (a hand-edited file) the last line counts, whatever the section's
/// kind, so a value is applied and counted once.
fn last_line_wins(lines: &[Line]) -> Vec<&Line> {
    let mut seen = std::collections::HashSet::new();
    let mut kept: Vec<&Line> = lines.iter().rev().filter(|l| seen.insert((l.section.as_str(), l.key.as_str()))).collect();
    kept.reverse();
    kept
}

/// A start option's value in a file as this build has it. `fg_backend = ngx`: builds before
/// 2026-12-22 wrote it for the row's default while the automatic pick ran, so it is that
/// default and must not hold a player on Clancy's own path. (That path is `clancy` now.)
fn start_token<'a>(key: &str, value: &'a str) -> &'a str {
    if key == "fg_backend" && value.eq_ignore_ascii_case("ngx") { "auto" } else { value }
}

/// Checks every line of an import file against what the menu has.
pub(super) fn plan(lines: &[Line]) -> Plan {
    let mut plan = Plan::default();
    for l in last_line_wins(lines) {
        if l.section == HEADER {
            continue;
        }
        let name = format!("{}.{}", l.section, l.key);
        if excluded(&l.key) {
            plan.skipped.push((name, "machine-specific, never imported".to_owned()));
            continue;
        }
        if looks_like_path(&l.value) {
            plan.skipped.push((name, "a path, never imported".to_owned()));
            continue;
        }
        let bad = |plan: &mut Plan| not_a_value(plan, &name, &l.value);
        match l.section.as_str() {
            SETTINGS_SECTION => match SETTINGS.iter().position(|d| d.key == crate::panels::f1::base::game::settings::renamed_key(&l.key).unwrap_or(&l.key)) {
                None => plan.ignored.push(name),
                Some(i) => match parse_choice(&SETTINGS[i], &l.value) {
                    Some(pick) => plan.settings.push((i, pick)),
                    None => bad(&mut plan),
                },
            },
            MENU_SECTION => match l.key.as_str() {
                // Older exports name a menu style; there is only Clancy's now.
                "style" => {}
                "see" => match l.value.parse::<u8>().ok().filter(|v| menu::SEES.contains(v)) {
                    Some(v) => plan.menu.push(MenuSet::See(v)),
                    None => bad(&mut plan),
                },
                "text" => match look::text_names().iter().find(|t| t.eq_ignore_ascii_case(&l.value)) {
                    Some(t) => plan.menu.push(MenuSet::Text(t)),
                    None => bad(&mut plan),
                },
                "console" => match l.value.to_ascii_lowercase().as_str() {
                    "series-s" => plan.menu.push(MenuSet::Console { series_s: true }),
                    "series-x" => plan.menu.push(MenuSet::Console { series_s: false }),
                    _ => bad(&mut plan),
                },
                key => match STARTS.iter().position(|st| st.key == key && st.store == Store::Menu && !not_kept(key)) {
                    None => plan.ignored.push(name),
                    Some(i) => match STARTS[i].values.iter().position(|v| v.0.eq_ignore_ascii_case(start_token(key, &l.value))) {
                        Some(v) => plan.starts.push((i, v)),
                        None => bad(&mut plan),
                    },
                },
            },
            CONTROLS_SECTION => match l.key.as_str() {
                "profile" => match Profile::parse(&l.value) {
                    Some(p) => plan.controls.profile = Some(p),
                    None => bad(&mut plan),
                },
                "enabled" => match flag(&l.value) {
                    Some(v) => plan.controls.enabled = Some(v),
                    None => bad(&mut plan),
                },
                "invert_y" => match flag(&l.value) {
                    Some(v) => plan.controls.invert_y = Some(v),
                    None => bad(&mut plan),
                },
                "wheel_invert" => match flag(&l.value) {
                    Some(v) => plan.controls.wheel_invert = Some(v),
                    None => bad(&mut plan),
                },
                "sensitivity" => match l.value.parse::<f32>().ok().filter(|v| (mouse::MIN_SENS..=mouse::MAX_SENS).contains(v)) {
                    Some(v) => plan.controls.sensitivity = Some(v),
                    None => bad(&mut plan),
                },
                "keyboard_driving" => match flag(&l.value) {
                    Some(v) => plan.controls.keyboard_driving = Some(v),
                    None => bad(&mut plan),
                },
                "lmb_melee" => match mouse::LmbMelee::parse(&l.value) {
                    Some(mode) => plan.controls.lmb_melee = Some(mode),
                    None => bad(&mut plan),
                },
                "vehicle_auto_center" => match AutoCenterMode::parse(&l.value) {
                    Some(m) => plan.controls.vehicle_auto_center = Some(m),
                    None => bad(&mut plan),
                },
                key if vibration::strength_key(key).is_some() => {
                    let key = vibration::strength_key(key).expect("known vibration strength");
                    match vibration::parse(&l.value) {
                        Some(percent) => plan.controls.vibration.push((key, vibration::text(percent))),
                        None => bad(&mut plan),
                    }
                }
                key => {
                    if let Some(source) = vibration::source_of(key) {
                        match vibration::parse_switch(&l.value) {
                            Some(on) => {
                                let token = if on { "1" } else { "0" };
                                plan.controls.vibration.push((vibration::key_of(source), token.to_owned()));
                            }
                            None => bad(&mut plan),
                        }
                    } else {
                        match mouse::CONTROLS.iter().find(|m| m.key == key) {
                            None => plan.ignored.push(name),
                            Some(m) => match mouse::clean_binding(&l.value) {
                                Some(text) => plan.controls.binds.push((m.key, text)),
                                None => bad(&mut plan),
                            },
                        }
                    }
                }
            },
            CONTROLLER_SECTION => {
                if bindings::entry_ok(&l.key, &l.value) {
                    plan.controller.push((l.key.clone(), l.value.clone()));
                } else if bindings::is_key(&l.key) {
                    bad(&mut plan);
                } else {
                    plan.ignored.push(name);
                }
            }
            _ => plan.ignored.push(name),
        }
    }
    plan
}

/// The result of an import, for the menu's note and the log.
pub(super) struct Outcome {
    pub(super) applied: usize,
    pub(super) skipped: Vec<(String, String)>,
    pub(super) ignored: usize,
    /// Something waits for the next start.
    pub(super) restart: bool,
}

impl Outcome {
    pub(super) fn note(&self) -> String {
        let mut note = crate::panels::f1::base::core::i18n::format("share.imported", &[&self.applied, &self.skipped.len(), &self.ignored]);
        if self.restart {
            note.push(' ');
            note.push_str(crate::panels::f1::base::core::i18n::text("share.restart"));
        }
        note
    }
}

/// Whether a start option's change waits for the next start: not the display
/// mode (set at once, as Alt+Enter does), not the panels' (read at their next
/// painting), and not a DualSense's, all of which count at once
/// (`clancy_native_input::dualsense`; `ds_haptics` while the mixer hook is active).
fn start_needs_restart(key: &str) -> bool {
    start_needs_restart_with_haptics(key, crate::panels::f1::base::modules::gameinput::dualsense_haptics_live())
}

fn start_needs_restart_with_haptics(key: &str, haptics_live: bool) -> bool {
    !matches!(
        key,
        "display_mode"
    )
        && !clancy_native_input::dualsense::is(key)
        && !key.starts_with("panel_")
        && !(key == "ds_haptics" && haptics_live)
}

/// Whether the Controls values to import wait for the next start: keyboard
/// driving is read once at the title's start (`running`: what the title runs
/// with), and the vehicle camera's auto-center only without its hook.
fn controls_need_restart(c: &ControlsImport, running_keyboard_driving: bool, auto_center_now: AutoCenterMode, hook_active: bool) -> bool {
    c.keyboard_driving.is_some_and(|v| v != running_keyboard_driving)
        || (!hook_active && c.vehicle_auto_center.is_some_and(|m| m != auto_center_now))
}

/// Puts a checked plan into the menu: every value through the menu's own
/// way of changing it (so it is saved where the menu saves it).
pub(super) fn apply(s: &mut State, mut plan: Plan) -> Outcome {
    let mut applied = 0;
    let mut restart = false;
    for (i, pick) in std::mem::take(&mut plan.settings) {
        let key = SETTINGS[i].key;
        if let Some(var) = s.opts[i].def.env.filter(|_| s.opts[i].env.is_some()) {
            plan.skipped.push((format!("{SETTINGS_SECTION}.{key}"), format!("fixed by {var} in the environment")));
            continue;
        }
        if s.opts[i].wanted != pick && matches!(s.opts[i].when(s.live), When::Start(_)) {
            restart = true;
        }
        menu::change(s, i, pick);
        applied += 1;
    }
    for set in std::mem::take(&mut plan.menu) {
        match set {
            MenuSet::See(v) => menu::set_see(s, v),
            MenuSet::Text(name) => menu::set_value(s, "text", (name != look::text_names()[0]).then_some(name)),
            MenuSet::Console { series_s } => {
                if menu::console_fixed() {
                    plan.skipped.push((format!("{MENU_SECTION}.console"), "fixed on the command line".to_owned()));
                    continue;
                }
                if menu::series_s(s) != series_s {
                    menu::switch_console(s);
                    restart = true;
                }
            }
        }
        applied += 1;
    }
    for (i, v) in std::mem::take(&mut plan.starts) {
        let key = STARTS[i].key;
        if extra::fixed(i) {
            plan.skipped.push((format!("{MENU_SECTION}.{key}"), "fixed by the environment or command line".to_owned()));
            continue;
        }
        if extra::current(s, i) != v {
            extra::set(s, i, v);
            restart |= start_needs_restart(key);
        }
        applied += 1;
    }
    let mut controls = std::mem::take(&mut plan.controls);
    if controls.enabled.is_some() && mouse::controls_mode() == mouse::ControlsMode::Pad {
        controls.enabled = None;
        plan.skipped.push((format!("{CONTROLS_SECTION}.enabled"), "fixed by CLANCY_CONTROLS=pad".to_owned()));
    }
    let controls_count = controls.count();
    // Read before the import changes them: what runs now against what is asked.
    let controls_restart = controls_need_restart(
        &controls,
        crate::panels::f1::base::vehicle::keyboard_driving(),
        mouse::vehicle_auto_center_mode(),
        crate::panels::f1::base::vehicle::auto_center_hook_active(),
    );
    if controls_count > 0 {
        match mouse::import_controls(&controls) {
            Ok(path) => {
                applied += controls_count;
                restart |= controls_restart;
                tracing::info!("settings       import: controls saved to {}", path.display());
            }
            Err(e) => plan.skipped.push((format!("{CONTROLS_SECTION}.*"), format!("controls.ini not saved ({e})"))),
        }
    }
    let controller = std::mem::take(&mut plan.controller);
    if !controller.is_empty() && super::file_again(s) {
        for (key, value) in &controller {
            s.file.set_in(key, value, bindings::SECTION);
        }
        match super::save(&s.path, &s.file.text()) {
            Ok(()) => {
                applied += controller.len();
                let kept: Vec<(String, String)> = s
                    .file
                    .entries()
                    .filter(|e| bindings::is_key(e.key))
                    .map(|e| (e.key.to_owned(), e.value.to_owned()))
                    .collect();
                bindings::load(kept.iter().map(|(k, v)| (k.as_str(), v.as_str())));
                tracing::info!("settings       import: {} controller bindings saved to {}", controller.len(), s.path.display());
            }
            Err(e) => plan.skipped.push((format!("{CONTROLLER_SECTION}.*"), format!("settings.ini not saved ({e})"))),
        }
    }
    for (key, why) in &plan.skipped {
        tracing::info!("settings       import: skipped {key}: {why}");
    }
    for key in &plan.ignored {
        tracing::info!("settings       import: ignored unknown key {key}");
    }
    Outcome { applied, skipped: plan.skipped, ignored: plan.ignored.len(), restart }
}

/// Reads `path` as an export and applies it; the note says what happened.
pub(super) fn import_file(s: &mut State, path: &Path) -> String {
    let result = (|| -> Result<Outcome, String> {
        let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
        if meta.len() > MAX_BYTES {
            return Err("the file is too large to be a settings file".to_owned());
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let lines = parse(&mouse::decode_controls(&bytes))?;
        let plan = plan(&lines);
        let only = CONTROLS_ONLY.swap(false, std::sync::atomic::Ordering::Relaxed);
        Ok(apply(s, if only { plan.bindings_only() } else { plan }))
    })();
    match result {
        Ok(outcome) => {
            tracing::info!(
                "settings       import: {}: {} applied, {} skipped, {} ignored{}",
                path.display(),
                outcome.applied,
                outcome.skipped.len(),
                outcome.ignored,
                if outcome.restart { ", some at the next start" } else { "" }
            );
            outcome.note()
        }
        Err(e) => {
            tracing::info!("settings       import: {} not imported ({e})", path.display());
            crate::panels::f1::base::core::i18n::format("share.import_failed", &[&e])
        }
    }
}

/// `path` as an absolute path Explorer and the Shell take: made absolute
/// against the working folder (an empty one is the working folder itself),
/// slashes and `..` as the OS normalises them, and without the `\\?\` prefix.
pub(super) fn absolute_clean(path: &Path) -> PathBuf {
    let path = if path.as_os_str().is_empty() { Path::new(".") } else { path };
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    PathBuf::from(strip_verbatim(&abs.to_string_lossy()))
}

/// `text` without a verbatim prefix: `\\?\C:\x` is `C:\x`, `\\?\UNC\h\s` is `\\h\s`.
fn strip_verbatim(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        text.to_owned()
    }
}

/// `text` in at most `width` columns, its end kept (`...` before it).
fn shorten_tail(text: &str, width: usize) -> String {
    let n = text.chars().count();
    if n <= width {
        return text.to_owned();
    }
    let keep = width.saturating_sub(3);
    let tail: String = text.chars().skip(n - keep).collect();
    format!("...{tail}")
}

/// Where the export is written: beside `settings.ini`.
pub(super) fn export_path(s: &State) -> PathBuf {
    s.path.with_file_name(FILE_NAME)
}

/// Writes the export and shows it in Explorer; the note says where.
pub(super) fn export(s: &State) -> String {
    write_export(snapshot(s), export_path(s))
}

/// F1 > Settings > Export controls: only the key layout, its keys and the controller's
/// bindings and macros, in [`CONTROLS_FILE_NAME`] beside `settings.ini`.
pub(super) fn export_controls(s: &State) -> String {
    let entries = snapshot(s).into_iter().filter(is_binding).collect();
    write_export(entries, s.path.with_file_name(CONTROLS_FILE_NAME))
}

fn write_export(entries: Vec<Entry>, path: PathBuf) -> String {
    match save(&path, &render(&entries)) {
        Ok(()) => {
            let full = absolute_clean(&path);
            tracing::info!("settings       export: {} values written to {}", entries.len(), full.display());
            show_in_explorer(&full);
            // One line of the classic panel (74 columns): the path's end if it does not fit.
            let room = NOTE_COLUMNS.saturating_sub(crate::panels::f1::base::core::i18n::display_width(&crate::panels::f1::base::core::i18n::format("share.exported", &[&entries.len(), &""])));
            crate::panels::f1::base::core::i18n::format("share.exported", &[&entries.len(), &shorten_tail(&full.to_string_lossy(), room)])
        }
        Err(e) => {
            tracing::info!("settings       export: {} not written ({e})", path.display());
            crate::panels::f1::base::core::i18n::format("share.export_failed", &[&e])
        }
    }
}

/// Selects `file` in Explorer, from a thread of its own (nothing waits).
#[cfg(windows)]
fn show_in_explorer(file: &Path) {
    use std::os::windows::process::CommandExt;
    let arg = format!("/select,\"{}\"", file.display());
    let _ = std::thread::Builder::new().name("clancy-show-export".into()).spawn(move || {
        // Explorer's exit code is 1 on success: only a failure to start counts.
        if let Err(e) = std::process::Command::new("explorer.exe").raw_arg(arg).spawn() {
            tracing::warn!("settings: explorer.exe did not open the export ({e})");
        }
    });
}

#[cfg(not(windows))]
fn show_in_explorer(_file: &Path) {}

// ------------------------------------------------------------------ dialog

/// The open-file dialog's state: it runs on a thread of its own, so that the
/// title's and the renderer's threads never wait for it.
#[derive(Default)]
enum Dialog {
    #[default]
    Idle,
    Running,
    /// The file chosen, none if cancelled, or why not.
    Done(Result<Option<PathBuf>, String>),
}

static DIALOG: Mutex<Dialog> = Mutex::new(Dialog::Idle);

fn dialog() -> std::sync::MutexGuard<'static, Dialog> {
    DIALOG.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the dialog is open. The menu takes all input meanwhile.
pub(super) fn picking() -> bool {
    matches!(*dialog(), Dialog::Running)
}

/// The dialog's result, once, if it has ended.
pub(super) fn take_picked() -> Option<Result<Option<PathBuf>, String>> {
    let mut state = dialog();
    if matches!(*state, Dialog::Done(_)) {
        match std::mem::take(&mut *state) {
            Dialog::Done(result) => Some(result),
            _ => None,
        }
    } else {
        None
    }
}

/// Opens the dialog (in `start`'s folder) on its own thread. False if a
/// dialog is open already or the thread cannot start.
pub(super) fn start_picker(start: Option<PathBuf>) -> bool {
    {
        let mut state = dialog();
        if !matches!(*state, Dialog::Idle) {
            return false;
        }
        *state = Dialog::Running;
    }
    let owner = game_window();
    let spawned = std::thread::Builder::new().name("clancy-import-dialog".into()).spawn(move || {
        let result = std::panic::catch_unwind(|| pick_file(owner, start.as_deref()))
            .unwrap_or_else(|_| Err("the file dialog failed".to_owned()));
        *dialog() = Dialog::Done(result);
    });
    if spawned.is_err() {
        *dialog() = Dialog::Idle;
        return false;
    }
    true
}

/// The window the dialog belongs to: the foreground window if it is ours (the
/// menu was just used in it), else none.
#[cfg(windows)]
fn game_window() -> isize {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    // SAFETY: plain queries; the handle is only passed on.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() { hwnd as isize } else { 0 }
    }
}

#[cfg(not(windows))]
fn game_window() -> isize {
    0
}

/// The native open-file dialog (`IFileOpenDialog`): the `.ini` chosen, none
/// if cancelled.
#[cfg(windows)]
fn pick_file(owner: isize, start: Option<&Path>) -> Result<Option<PathBuf>, String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FileOpenDialog, IFileOpenDialog, IShellItem,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::{HRESULT, PCWSTR, w};

    const ERROR_CANCELLED: u32 = 1223;
    // SAFETY: COM on a thread of its own, initialised and uninitialised here;
    // every interface is released before `CoUninitialize`.
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if init.is_err() {
            return Err(format!("COM did not start ({init:?})"));
        }
        let result = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let options = dialog.GetOptions()?;
            dialog.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR)?;
            dialog.SetTitle(w!("Import F10 settings (.ini)"))?;
            let types = [
                COMDLG_FILTERSPEC { pszName: w!("Settings (*.ini)"), pszSpec: w!("*.ini") },
                COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") },
            ];
            dialog.SetFileTypes(&types)?;
            if let Some(start) = start {
                let wide: Vec<u16> = start.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None) {
                    let _ = dialog.SetFolder(&item);
                }
            }
            let parent = (owner != 0).then(|| HWND(owner as *mut core::ffi::c_void));
            if let Err(e) = dialog.Show(parent) {
                if e.code() == HRESULT::from_win32(ERROR_CANCELLED) {
                    return Ok(None);
                }
                return Err(e);
            }
            let item = dialog.GetResult()?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(OsString::from_wide(name.as_wide()));
            CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
            Ok(Some(path))
        })();
        CoUninitialize();
        result.map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
fn pick_file(_owner: isize, _start: Option<&Path>) -> Result<Option<PathBuf>, String> {
    Err("no file dialog on this host".to_owned())
}

/// What the file dialog gave: imported, or why not.
pub(super) fn finish_pick(s: &mut State, result: Result<Option<PathBuf>, String>) -> String {
    match result {
        Ok(None) => crate::panels::f1::base::core::i18n::text("share.cancelled").to_owned(),
        Err(e) => crate::panels::f1::base::core::i18n::format("share.dialog_failed", &[&e]),
        Ok(Some(path)) => import_file(s, &path),
    }
}

/// Starts the import's dialog; the note says what to do or why not.
pub(super) fn start_import(s: &State) -> String {
    CONTROLS_ONLY.store(false, std::sync::atomic::Ordering::Relaxed);
    open_import_dialog(s)
}

/// F1 > Settings > Import controls: the same dialog; only the bindings of the file chosen
/// (a controls export or a whole settings export) are applied.
pub(super) fn start_import_controls(s: &State) -> String {
    CONTROLS_ONLY.store(true, std::sync::atomic::Ordering::Relaxed);
    open_import_dialog(s)
}

fn open_import_dialog(s: &State) -> String {
    // The dialog's start folder must be absolute (`SHCreateItemFromParsingName`);
    // a bare `settings.ini` has the working folder.
    let start = Some(absolute_clean(s.path.parent().unwrap_or(Path::new(""))));
    if start_picker(start) {
        crate::panels::f1::base::core::i18n::text("share.choose").to_owned()
    } else {
        crate::panels::f1::base::core::i18n::text("share.dialog_busy").to_owned()
    }
}
