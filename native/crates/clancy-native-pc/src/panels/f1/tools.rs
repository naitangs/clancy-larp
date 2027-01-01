//! Clancy's F1 Tools tab (its `host/menu.rs`): the Clancy and shader cache folders
//! (`crate::panels::f1::base::core::folders`), and its actions (on the action bar under every tab, `super::look`):
//! reset all, export and import the game's save (`crate::panels::f1::base::save_share`), auto-detect run again with its list of changes and UNDO (`crate::panels::f1::base::rig`),
//! zip the logs for a bug report (this build's `clancy zip-logs`), close, save and close the game,
//! save and restart, save. The first start's auto-detect offer is here too
//! ([`first_start_auto_detect`]). The look (`super::look`) draws the rows and the lists.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use super::{State, menu};
use crate::panels::f1::base::rig;

fn t(key: &str) -> &str {
    crate::panels::f1::base::core::i18n::text(key)
}

fn say(s: &mut State, note: impl Into<String>) {
    s.menu.note = Some(note.into());
}

// ---------------------------------------------------------------- folders

/// The two folder rows: the Clancy folder (`false`) and the shader cache folder (`true`).
fn folder_var(cache: bool) -> &'static str {
    if cache { crate::panels::f1::base::core::folders::CACHE } else { crate::panels::f1::base::core::folders::HOME }
}

/// The PC's fixed drives (no USB sticks, network or CD drives) and their free space in GB.
fn fixed_drives() -> Vec<(char, u64)> {
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    let mut all = Vec::new();
    for i in 0..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i) as char;
        let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain([0]).collect();
        // SAFETY: a NUL-terminated root path of ours.
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            continue;
        }
        let mut free = 0u64;
        // SAFETY: as above; one out value of ours, the others may be null.
        if unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } == 0 {
            continue;
        }
        all.push((letter, free >> 30));
    }
    all
}

/// The folder the file names for a row, empty for the default.
pub(super) fn folder_picked(cache: bool) -> String {
    crate::panels::f1::base::core::folders::value(&crate::panels::f1::base::core::folders::read(), folder_var(cache)).unwrap_or("").to_owned()
}

/// The choices of a folder row, `(value, shown)`: the default, then a folder on each fixed drive
/// with its free space (`X:\clancy`, or `X:\clancy-cache` for the cache), and the picked one if
/// it is none of those. The drives are looked at once a run.
pub(super) fn folder_choices(cache: bool) -> Vec<(String, String)> {
    static DRIVES: OnceLock<Vec<(char, u64)>> = OnceLock::new();
    let mut all = vec![(String::new(), t(if cache { "look.cache_folder.default" } else { "look.home_folder.default" }).to_owned())];
    for &(letter, free_gb) in DRIVES.get_or_init(fixed_drives) {
        let path = if cache { format!("{letter}:\\clancy-cache") } else { format!("{letter}:\\clancy") };
        let shown = crate::panels::f1::base::core::i18n::format("look.folder.free", &[&path, &free_gb]);
        all.push((path, shown));
    }
    let picked = folder_picked(cache);
    if !picked.is_empty() && !all.iter().any(|(v, _)| v.eq_ignore_ascii_case(&picked)) {
        all.push((picked.clone(), picked));
    }
    all
}

/// The index of the picked folder in [`folder_choices`].
pub(super) fn folder_at(cache: bool, choices: &[(String, String)]) -> usize {
    let picked = folder_picked(cache);
    choices.iter().position(|(v, _)| v.eq_ignore_ascii_case(&picked)).unwrap_or(0)
}

/// Whether a variable set in Windows fixes the row. (`clancy.exe` names both folders to this program always, and marks those that are its own.)
pub(super) fn folder_fixed(cache: bool) -> bool {
    crate::panels::f1::base::core::folders::outside(folder_var(cache))
}

/// The folders this run uses: the Clancy folder and the shader cache.
fn folders_in_use() -> (PathBuf, Option<PathBuf>) {
    let home = crate::panels::f1::base::core::folders::home().unwrap_or_default();
    let cache = std::env::var_os(crate::panels::f1::base::core::folders::CACHE).filter(|v| !v.is_empty()).map(PathBuf::from);
    let cache = cache.unwrap_or_else(|| home.join(crate::panels::f1::base::core::folders::CACHE_IN_HOME));
    (home, Some(cache))
}

/// The folder in use for a row, for its help.
pub(super) fn folder_in_use(cache: bool) -> String {
    let (home, cache_dir) = folders_in_use();
    if cache { cache_dir.map(|c| c.display().to_string()).unwrap_or_default() } else { home.display().to_string() }
}

/// Whether the pick waits for the next start (it is not the folder in use).
pub(super) fn folder_pending(cache: bool) -> bool {
    let picked = folder_picked(cache);
    let now = folder_in_use(cache);
    let default = if cache {
        crate::panels::f1::base::core::folders::home().map(|h| h.join(crate::panels::f1::base::core::folders::CACHE_IN_HOME))
    } else {
        crate::panels::f1::base::core::folders::default_home()
    };
    let wanted = if picked.is_empty() { default.map(|d| d.display().to_string()).unwrap_or_default() } else { picked };
    !wanted.trim_end_matches('\\').eq_ignore_ascii_case(now.trim_end_matches('\\'))
}

/// The row set to `value` (empty: the default) and written to `folders.txt` at once, with the
/// folders in use for the next start to move from.
pub(super) fn set_folder(s: &mut State, cache: bool, value: &str) {
    if folder_fixed(cache) {
        say(s, crate::panels::f1::base::core::i18n::format("look.folder.fixed", &[&folder_var(cache)]));
        return;
    }
    if folder_picked(cache).eq_ignore_ascii_case(value) {
        return;
    }
    let (home, cache_dir) = folders_in_use();
    match crate::panels::f1::base::core::folders::save_picks(&[(folder_var(cache), value.to_owned())], &home, cache_dir.as_deref()) {
        Ok(()) => {
            tracing::info!("settings       menu: {} -> {} at the next start (folders.txt)", folder_var(cache), if value.is_empty() { "default" } else { value });
            say(s, t("look.folder.saved"));
        }
        Err(e) => {
            tracing::info!("settings       menu: folders.txt not written ({e})");
            say(s, t("look.folder.failed"));
        }
    }
}

// ---------------------------------------------------------------- the lists

/// A list shown in place of the tab's rows: IMPORT SAVE's saves, or what AUTO-DETECT changed.
pub(super) enum List {
    /// The saves in `Saves`, then BACK; Enter twice on one imports it.
    Import { names: Vec<String>, at: usize, armed: bool },
    Auto(AutoDone),
    /// KEYBIND PRESETS (`super::keybinds`).
    Keybinds(super::keybinds::Page),
}

/// What "AUTO-DETECT: RUN AGAIN" did: UNDO, one line per change (old -> new, and whether the
/// old value was the player's or auto-detect's), the one-line summary, then BACK, picked at first
/// so a stray Enter undoes nothing. UNDO is kept until the list is left or F1 closes.
pub(super) struct AutoDone {
    changes: Vec<rig::Change>,
    summary: String,
    /// The mark's value before (`None`: none).
    mark_before: Option<String>,
    at: usize,
}

impl AutoDone {
    const UNDO: usize = 0;

    fn len(&self) -> usize {
        3 + self.changes.len().max(1)
    }

    fn back(&self) -> usize {
        self.len() - 1
    }
}

impl List {
    /// The pointer is on line `row`: that one is picked. Whether another was before; `None`: the line does nothing.
    fn point(&mut self, row: usize) -> Option<bool> {
        let (at, armed) = match self {
            // (Without a save its line says so, and only BACK is one to pick.)
            List::Import { names, at, armed } if row <= names.len().max(1) && !(names.is_empty() && row == 0) => (at, Some(armed)),
            List::Auto(done) if row < done.len() => (&mut done.at, None),
            List::Keybinds(page) => return page.point(row),
            _ => return None,
        };
        let other = std::mem::replace(at, row) != row;
        if other && let Some(armed) = armed {
            *armed = false;
        }
        Some(other)
    }
}

static LIST: Mutex<Option<List>> = Mutex::new(None);

fn list() -> std::sync::MutexGuard<'static, Option<List>> {
    LIST.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a list is shown.
pub(super) fn list_open() -> bool {
    list().is_some()
}

/// [`List::point`] for the list that is shown.
pub(super) fn list_point(row: usize) -> Option<bool> {
    list().as_mut()?.point(row)
}

/// The list goes (F1 closed: UNDO lasts until then).
pub(super) fn close_list() {
    *list() = None;
}

/// A list as the look draws it.
pub(super) struct ListView {
    pub(super) title: String,
    /// `(label, value)` of each line.
    pub(super) rows: Vec<(String, String)>,
    pub(super) picked: usize,
    pub(super) about_title: String,
    pub(super) about: String,
}

/// What the import says besides while the game is told of no add-ons: a save from elsewhere may wear what one of them brought, and then it is not there.
fn without_add_ons(s: &State) -> String {
    let Some(row) = super::extra::start("dlc_owned").filter(|&row| super::extra::current(s, row) == 0) else { return String::new() };
    let row = t(&format!("look.start.{}.label", super::extra::STARTS[row].key)).to_owned();
    format!(" {}", crate::panels::f1::base::core::i18n::format("look.import_save.add_ons", &[&row]))
}

/// The list shown, if one is.
pub(super) fn list_view(s: &State) -> Option<ListView> {
    let guard = list();
    match guard.as_ref()? {
        List::Import { names, at, .. } => {
            let mut rows: Vec<(String, String)> = names.iter().map(|n| (n.clone(), String::new())).collect();
            if names.is_empty() {
                rows.push((t("look.import_save.none").to_owned(), String::new()));
            }
            let back = rows.len();
            rows.push((t("look.list.back").to_owned(), String::new()));
            Some(ListView {
                title: t("look.import_save.title").to_owned(),
                rows,
                picked: if names.is_empty() { back } else { *at },
                about_title: t("look.import_save.title").to_owned(),
                about: format!("{}{}", t("look.import_save.pick_about"), without_add_ons(s)),
            })
        }
        List::Auto(done) => {
            let mut rows = vec![(t("look.auto.undo").to_owned(), String::new())];
            if done.changes.is_empty() {
                rows.push((t("look.auto.same").to_owned(), String::new()));
            }
            for c in &done.changes {
                let was = match c.was {
                    rig::Origin::Player => format!(" ({})", t("look.auto.yours")),
                    rig::Origin::Auto => format!(" ({})", t("look.auto.auto")),
                    rig::Origin::Unset => String::new(),
                };
                let value = format!("{}{was} -> {}", shown(s, c.key, c.old.as_deref()), shown(s, c.key, Some(c.new)));
                rows.push((row_label(s, c.key), value));
            }
            rows.push((done.summary.clone(), String::new()));
            rows.push((t("look.list.back").to_owned(), String::new()));
            Some(ListView {
                title: t("look.auto.title").to_owned(),
                rows,
                picked: done.at,
                about_title: t("look.auto.title").to_owned(),
                about: t("look.auto.list_about").to_owned(),
            })
        }
        List::Keybinds(page) => Some(super::keybinds::view(page)),
    }
}

/// A key pressed while a list is shown.
pub(super) fn list_act(s: &mut State, act: u32) {
    use super::menu::{BACK, CONFIRM, DOWN, UP};
    let mut guard = list();
    let Some(open) = guard.as_mut() else { return };
    let step = |at: usize, n: usize| {
        if act & UP != 0 {
            (at + n - 1) % n
        } else if act & DOWN != 0 {
            (at + 1) % n
        } else {
            at
        }
    };
    // KEYBIND PRESETS: back from a preset's page goes to the list, not out.
    if let List::Keybinds(page) = open {
        if !super::keybinds::act(s, page, act) {
            *guard = None;
        }
        return;
    }
    if act & BACK != 0 {
        *guard = None;
        return;
    }
    match open {
        List::Keybinds(_) => {}
        List::Import { names, at, armed } => {
            let n = names.len() + 1;
            if names.is_empty() {
                if act & CONFIRM != 0 {
                    *guard = None;
                }
                return;
            }
            if act & (UP | DOWN) != 0 {
                *at = step(*at, n);
                *armed = false;
            } else if act & CONFIRM != 0 {
                if *at == names.len() {
                    *guard = None;
                } else if !*armed {
                    *armed = true;
                    say(s, t("look.import_save.again"));
                } else {
                    let name = names[*at].clone();
                    *armed = false;
                    drop(guard);
                    import_save(s, &name);
                }
            }
        }
        List::Auto(done) => {
            if act & (UP | DOWN) != 0 {
                done.at = step(done.at, done.len());
            } else if act & CONFIRM != 0 {
                if done.at == done.back() {
                    *guard = None;
                } else if done.at == AutoDone::UNDO {
                    let Some(List::Auto(done)) = guard.take() else { return };
                    drop(guard);
                    undo_auto(s, done);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- actions

/// RESET ALL TO PLAY DEFAULTS: every setting of this menu back to its default (the title's
/// settings, the console and the start options); the game's saves, the menu's own look and the
/// folders stay. The auto-detect mark goes too, so the next start offers its picks again (as
/// Clancy's reset, which deletes its settings file).
pub(super) fn reset_all(s: &mut State) {
    for o in 0..s.opts.len() {
        if s.opts[o].env.is_none() {
            let def = s.opts[o].def;
            let texts: Vec<&str> = def.choices.iter().map(|c| c.text).collect();
            if let Some(to) = reset_pick(def.key, &texts) {
                menu::change(s, o, to);
            }
        }
    }
    for (i, start) in super::extra::STARTS.iter().enumerate() {
        if start.key == "panel_shown" || super::extra::fixed(i) {
            continue;
        }
        let default = super::extra::default_of(start);
        if super::extra::current(s, i) != default {
            super::extra::set(s, i, default);
        }
    }
    if !menu::console_fixed() {
        menu::set_value(s, "console", None);
    }
    crate::screenshot::set_names(None);
    menu::set_value(s, super::look::SHOT_NAME, None);
    menu::set_value(s, rig::AUTO_KEY, None);
    menu::set_value(s, rig::OFFERED_KEY, None);
    tracing::info!("settings       menu: every setting reset to its default");
    say(s, t("look.reset_all.done"));
}

/// What RESET ALL makes option `key` (its choices' texts `choices`): `None` keeps the
/// player's value, `Some(None)` is the file's default. The frame-rate cap is kept, and so is
/// `nvapi_cvv`: without it this version cannot start on some PCs. The
/// upscaler goes off at native size, not to the default's DLSS at performance size and the
/// title's 30 cap.
fn reset_pick(key: &str, choices: &[&str]) -> Option<Option<usize>> {
    let named = |text: &str| Some(choices.iter().position(|c| *c == text));
    match key {
        "frame_rate" | "nvapi_cvv" => None,
        "upscaler" => named("off"),
        "upscaler_mode" => named("native"),
        _ => Some(None),
    }
}

#[test]
fn reset_all_keeps_the_cap_and_what_the_next_start_needs() {
    assert_eq!(reset_pick("frame_rate", &["30", "60"]), None);
    assert_eq!(reset_pick("nvapi_cvv", &["off", "on"]), None);
    assert_eq!(reset_pick("upscaler", &["off", "dlss", "fsr"]), Some(Some(0)));
    assert_eq!(reset_pick("upscaler_mode", &["quality", "native"]), Some(Some(1)));
    assert_eq!(reset_pick("resolution", &["1920x1080"]), Some(None));
}

/// The local time as a file name can hold it: `2026-11-27 23-45-10`.
fn stamp() -> String {
    crate::panels::f1::base::save_share::stamp()
}

/// The text for what went wrong with a file: what Windows refused or had no room for is said as that, as nothing is wrong with the save or the
/// logs then. `missing` where there was nothing to take, `otherwise` for all else.
fn why_failed(e: &std::io::Error, missing: &'static str, otherwise: &'static str) -> &'static str {
    use std::io::ErrorKind::{NotFound, PermissionDenied, ReadOnlyFilesystem, StorageFull};
    /// `ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`: another program has it.
    const IN_USE: [i32; 2] = [32, 33];
    match e.kind() {
        PermissionDenied | ReadOnlyFilesystem => "look.file_refused",
        _ if e.raw_os_error().is_some_and(|code| IN_USE.contains(&code)) => "look.file_refused",
        StorageFull => "look.drive_full",
        NotFound => missing,
        _ => otherwise,
    }
}

/// EXPORT SAVE: the game's save into a new zip in `Saves`.
pub(super) fn export_save(s: &mut State) {
    match crate::player::export_save() {
        Ok(to) => {
            let name = to.file_stem().unwrap_or_default().to_string_lossy();
            tracing::info!("settings       menu: save exported to {}", to.display());
            say(s, crate::panels::f1::base::core::i18n::format("look.export_save.done", &[&name]));
        }
        Err(e) => {
            tracing::info!("settings       menu: save not exported ({e})");
            say(s, t(why_failed(&e, "look.export_save.no_save", "look.export_save.failed")));
        }
    }
}

/// IMPORT SAVE: the list of the saves in `Saves`, newest first.
pub(super) fn open_import(s: &mut State) {
    let Some(share) = crate::panels::f1::base::save_share::share() else {
        say(s, t("look.save_folders_unknown"));
        return;
    };
    *list() = Some(List::Import { names: crate::panels::f1::base::save_share::exports(&share), at: 0, armed: false });
}

/// IMPORT SAVE's list with these saves.
#[cfg(test)]
pub(super) fn open_import_of(names: &[&str]) {
    *list() = Some(List::Import { names: names.iter().map(|&name| name.to_owned()).collect(), at: 0, armed: false });
}

/// KEYBIND PRESETS: the list of the presets in `<Clancy folder>\keybinds`.
pub(super) fn open_keybinds() {
    *list() = Some(List::Keybinds(super::keybinds::Page::open()));
}

/// Stages the save `name` to be put in place at the next start, and starts the game again.
fn import_save(s: &mut State, name: &str) {
    let (Some(data), Some(share)) = (crate::panels::f1::base::save_share::data(), crate::panels::f1::base::save_share::share()) else {
        say(s, t("look.save_folders_unknown"));
        return;
    };
    if let Err(e) = crate::panels::f1::base::save_share::stage(&data, &share, name) {
        tracing::info!("settings       menu: save import of {name} not staged ({e})");
        say(s, t(why_failed(&e, "look.import_save.no_save_in_zip", "look.import_save.invalid")));
        return;
    }
    tracing::info!("settings       menu: save import of {name} staged; put in place at the next start");
    // At once, before an autosave of this run (the staged save replaces the live one at the
    // start, so the import itself is safe either way). Back here only if it failed.
    if !super::extra::restart() {
        say(s, t("look.import_save.restart_failed"));
    }
}

/// SAVE FOR NEXT START: every setting written to its files now (they are also written as they
/// change).
pub(super) fn save_now(s: &mut State) {
    // (Every change is kept as it is made.)
    say(s, t("look.save_now.done"));
}

/// SAVE AND CLOSE GAME: the settings are saved (they are, as they change), and the game ends
/// at once, as the title's own end does (`crate::panels::f1::base::modules::lifecycle`).
pub(super) fn save_and_quit(s: &mut State) {
    save_now(s);
    tracing::info!("settings       menu: saved, closing the game");
    crate::system::ending::end("the menu closes the game");
}

/// What the zip thread said, taken into the note when the menu next shows.
// ---------------------------------------------------------------- player profiles

/// The title's shared data folder, where the profiles' list is.
pub(super) fn profiles_data() -> Option<std::path::PathBuf> {
    crate::panels::f1::base::profiles::data_folder()
}

/// ADD PROFILE: another player with saves of their own (`crate::panels::f1::base::profiles`). From then on
/// each start asks who plays.
pub(super) fn add_player(s: &mut State) {
    SWITCH_ARMED.store(false, std::sync::atomic::Ordering::Relaxed);
    let added = profiles_data().map(|data| crate::panels::f1::base::profiles::add(&data));
    match added {
        Some(Ok(Some(profile))) => {
            tracing::info!("settings       menu: profile added: {} ({})", profile.name, profile.id);
            say(s, t("look.add_player.done").replace("{name}", &profile.name));
        }
        Some(Ok(None)) => say(s, t("look.add_player.full")),
        _ => say(s, t("look.add_player.failed")),
    }
}

/// SWITCH PROFILE was pressed once: the next press restarts.
static SWITCH_ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// SWITCH PROFILE: starts the game again as the profile of this name, or as the next one (two presses, as the
/// restart: progress since the last game save is lost).
pub(super) fn switch_player(s: &mut State, name: Option<&str>) {
    use std::sync::atomic::Ordering;
    let all = crate::player::all_profiles();
    let playing = crate::panels::f1::base::profiles::active().and_then(|now| all.iter().position(|p| p.id == now.id)).unwrap_or(0);
    let mut others = (1..all.len()).map(|i| &all[(playing + i) % all.len()]);
    let Some(next) = others.find(|p| name.is_none_or(|name| p.name == name)) else {
        SWITCH_ARMED.store(false, Ordering::Relaxed);
        say(s, t("look.switch_player.one"));
        return;
    };
    if !SWITCH_ARMED.swap(true, Ordering::Relaxed) {
        let who = crate::panels::f1::base::profiles::active().map(|p| p.name).unwrap_or_default();
        say(s, t("look.switch_player.again").replace("{name}", &who));
        return;
    }
    SWITCH_ARMED.store(false, Ordering::Relaxed);
    if !super::extra::restart_as_profile(&next.id) {
        say(s, t("look.switch_player.failed"));
    }
}

static ZIP_DONE: Mutex<Option<&'static str>> = Mutex::new(None);

/// ZIP LOGS FOR A BUG REPORT, on a thread of its own so the game keeps drawing; the zip is shown in File Explorer.
pub(super) fn zip_logs(s: &mut State) {
    let started = std::thread::Builder::new().name("clancy-log-zip".to_owned()).spawn(move || {
        let note = match &crate::player::zip_logs() {
            Ok(zip) => {
                tracing::info!("settings       menu: logs zipped for a report: {}", zip.display());
                show_in_explorer(zip);
                "look.zip_logs.done"
            }
            Err(e) => {
                tracing::info!("settings       menu: logs not zipped ({e})");
                why_failed(e, "look.zip_logs.failed", "look.zip_logs.failed")
            }
        };
        *ZIP_DONE.lock().unwrap_or_else(|e| e.into_inner()) = Some(note);
        // Shown at once if the menu is open in the new look.
        if let Some(s) = super::state().as_mut()
            && super::menu_open()
            && let Some(note) = ZIP_DONE.lock().unwrap_or_else(|e| e.into_inner()).take()
        {
            say(s, t(note));
            super::look::show(s);
        }
    });
    say(s, t(if started.is_ok() { "look.zip_logs.zipping" } else { "look.zip_logs.failed" }));
}

/// The photos taken with the game's phone as files, on a thread of its own; their folder is shown then.
pub(super) fn phone_photos(s: &mut State) {
    let work = || {
        let note = match crate::screenshot::phone_photos() {
            Ok((folder, done)) => {
                tracing::info!("settings       menu: the phone's photos: {done:?}");
                if done.new + done.there == 0 {
                    t(if done.unread == 0 { "look.phone_photos.none" } else { "look.phone_photos.failed" }).to_owned()
                } else {
                    if let Err(e) = std::process::Command::new("explorer.exe").arg(&folder).spawn() {
                        tracing::warn!("settings       menu: File Explorer did not start ({e})");
                    }
                    t("look.phone_photos.done").replace("{new}", &done.new.to_string()).replace("{all}", &(done.new + done.there).to_string())
                }
            }
            Err(e) => {
                tracing::warn!("settings       menu: the phone's photos were not written ({e})");
                t("look.phone_photos.failed").to_owned()
            }
        };
        crate::panels::notice(t("look.phone_photos.label"), note.clone());
        menu_says(&note);
    };
    if std::thread::Builder::new().name("clancy-photos".to_owned()).spawn(work).is_err() {
        say(s, t("look.phone_photos.failed"));
    }
}

fn menu_says(note: &str) {
    if let Some(s) = super::state().as_mut()
        && super::menu_open()
    {
        say(s, note);
        super::look::show(s);
    }
}

/// A note the zip thread left, for the next showing.
pub(super) fn take_zip_note() -> Option<&'static str> {
    ZIP_DONE.lock().unwrap_or_else(|e| e.into_inner()).take().map(t)
}

/// Opens File Explorer on the folder of `zip`, with it picked.
fn show_in_explorer(zip: &Path) {
    use std::os::windows::process::CommandExt;
    // Explorer reads `/select,` and the path as one argument, quoted as a whole path.
    if let Err(e) = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", zip.display())).spawn() {
        tracing::info!("settings       menu: File Explorer did not open ({e})");
    }
}

// ---------------------------------------------------------------- auto-detect

/// A row of auto-detect's as the menu names it.
fn row_label(s: &State, key: &str) -> String {
    if key == rig::CONSOLE_ROW {
        return t("look.console.label").to_owned();
    }
    s.opts.iter().find(|o| o.def.key == key).map_or_else(|| key.to_owned(), |o| menu::setting_label(o.def).to_owned())
}

/// A value of a row of auto-detect's as the menu shows it (`None`: its default).
fn shown(s: &State, key: &str, value: Option<&str>) -> String {
    if key == rig::CONSOLE_ROW {
        return match value {
            Some("series-s") => "Xbox Series S".to_owned(),
            Some("series-x") => "Xbox Series X".to_owned(),
            _ => t("menu.value.default").to_owned(),
        };
    }
    match s.opts.iter().find(|o| o.def.key == key) {
        Some(o) => o.display_text(value.and_then(|v| super::parse(o.def, v)).flatten()),
        None => value.unwrap_or("").to_owned(),
    }
}

/// The saved values of auto-detect's rows in the running menu.
fn lines_of(s: &State) -> Vec<(String, String)> {
    let mut lines = Vec::new();
    if let Some(v) = menu::value(s, "console") {
        lines.push((rig::CONSOLE_ROW.to_owned(), v));
    }
    for o in s.opts.iter().filter(|o| rig::ROWS.contains(&o.def.key)) {
        if let Some(i) = o.wanted {
            lines.push((o.def.key.to_owned(), o.def.choices[i].text.to_owned()));
        }
    }
    lines
}

/// Whether something set at the start fixes the row (the environment, the command line).
fn row_fixed(s: &State, key: &str) -> bool {
    if key == rig::CONSOLE_ROW {
        return menu::console_fixed();
    }
    s.opts.iter().any(|o| o.def.key == key && o.env.is_some())
}

/// Sets row `key` to `value` (`None`: its default) in the running menu; whether it waits for the
/// next start.
fn set_row(s: &mut State, key: &str, value: Option<&str>) -> bool {
    if key == rig::CONSOLE_ROW {
        menu::set_value(s, "console", value);
        let running = crate::panels::f1::base::console::current() == crate::panels::f1::base::console::Console::SeriesS;
        return menu::series_s(s) != running;
    }
    let Some(o) = s.opts.iter().position(|o| o.def.key == key) else { return false };
    let pick = match value {
        Some(v) => match super::parse(s.opts[o].def, v) {
            Some(p) => p,
            None => return false,
        },
        None => None,
    };
    menu::change(s, o, pick);
    matches!(s.opts[o].when(s.live), crate::panels::f1::base::game::settings::When::Start(_))
}

/// AUTO-DETECT: RUN AGAIN: looks at the PC (DXGI, the registry and a display query, all local and
/// quick), saves its picks for every row at once ([`rig::Fill::All`], with the mark) and shows
/// what changed with UNDO.
pub(super) fn run_auto(s: &mut State) {
    let rec = rig::recommend(&rig::detect_in_game());
    run_auto_with(s, &rec);
}

fn run_auto_with(s: &mut State, rec: &rig::Recommendation) {
    let lines = lines_of(s);
    let mark_before = menu::value(s, rig::AUTO_KEY);
    let mark = rig::auto_mark(mark_before.as_deref());
    let picks: Vec<_> = rig::base_picks(rec).into_iter().filter(|(k, _)| !row_fixed(s, k)).collect();
    let (write, _) = rig::to_write(&picks, &lines, rig::Fill::All);
    let changes = rig::changes(&lines, &write, mark.as_ref());
    let mut restart = false;
    for c in &changes {
        restart |= set_row(s, c.key, Some(c.new));
    }
    menu::set_value(s, rig::AUTO_KEY, Some(&rig::auto_mark_value(rec.tier, &write)));
    tracing::info!(
        "settings       menu: auto-detect saved its picks (tier {}, preset {}, {} changed): {}",
        rec.tier.number(),
        rec.preset,
        changes.len(),
        rec.reasons.join("; ")
    );
    say(s, t(if restart { "look.auto.saved_restart" } else { "look.auto.saved_now" }));
    let mut done = AutoDone { changes, summary: rig::short_summary(rec), mark_before, at: 0 };
    done.at = done.back();
    *list() = Some(List::Auto(done));
}

/// UNDO: every changed row's old value back, and the old mark; the list closes.
fn undo_auto(s: &mut State, done: AutoDone) {
    for c in &done.changes {
        set_row(s, c.key, c.old.as_deref());
    }
    menu::set_value(s, rig::AUTO_KEY, done.mark_before.as_deref());
    tracing::info!("settings       menu: auto-detect undone");
    say(s, t("look.auto.undone"));
}

/// Whether the first start's offer is still due: auto-detect never wrote (no mark) and the
/// offer was not made before.
fn offer_due(menu_values: &std::collections::BTreeMap<String, String>) -> bool {
    !menu_values.contains_key(rig::AUTO_KEY) && !menu_values.contains_key(rig::OFFERED_KEY)
}

/// Whether a question can be asked and answered: a console on both ends. A launcher that reads
/// our output line by line would show a question without its line's end only later, and the
/// start would wait unseen for an answer.
fn can_ask() -> bool {
    crate::panels::f1::base::core::console::can_ask()
}

/// How long the one-time offer waits for an answer.
const OFFER_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The first start: offers auto-detect's picks for this PC once, from a console, as Clancy's
/// launcher does (only rows the player has not set: [`rig::Fill::Unset`]). Either answer is
/// recorded ([`rig::OFFERED_KEY`] in the menu's own file) and the question never comes back; F1's
/// AUTO-DETECT applies the picks later. Call before the console is chosen and before the
/// settings file is read ([`super::load`]).
pub fn first_start_auto_detect(settings: &Path) {
    let values = super::menu_values(settings);
    if !offer_due(&values) || !can_ask() {
        return;
    }
    let rec = rig::recommend(&rig::detect());
    let picks = rig::base_picks(&rec);
    tracing::info!("Recommended settings for this PC: preset {} ({}).", rec.preset.to_uppercase(), rec.reasons.join("; "));
    tracing::info!(
        "  {}",
        picks.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")
    );
    print!(
        "Apply them now? Only settings you have not changed are set; this is asked once. [Y/n] (no answer in {} s: not applied) ",
        OFFER_WAIT.as_secs()
    );
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new().name("console-answer".into()).spawn(move || {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        let _ = tx.send(line);
    });
    let mut values = values;
    match rx.recv_timeout(OFFER_WAIT) {
        Err(_) => {
            tracing::info!("No answer: not applied. F1 > SETTINGS > AUTO-DETECT: RUN AGAIN applies them later.");
        }
        Ok(answer) if answer.trim().to_ascii_lowercase().starts_with('n') => {
            tracing::info!("Not applied. F1 > SETTINGS > AUTO-DETECT: RUN AGAIN applies them later; F1 changes any setting.");
        }
        Ok(_) => match write_first_start(settings, &rec, &mut values) {
            Ok(written) if written.is_empty() => tracing::info!("Every one of these settings is already yours: nothing changed."),
            Ok(_) => tracing::info!("{}", rig::summary(&rec)),
            Err(e) => tracing::info!("Auto-detect's picks not written ({e})."),
        },
    }
    values.insert(rig::OFFERED_KEY.to_owned(), "1".to_owned());
    if let Err(e) = write_menu_values(settings, &values) {
        tracing::info!("could not note the offer in {} ({e})", super::menu_path(settings).display());
    }
}

/// Writes `rec`'s picks the player has not set into the settings file at `settings` and the
/// menu's own `values` (written by the caller), with the mark. The picks written.
fn write_first_start(
    settings: &Path,
    rec: &rig::Recommendation,
    values: &mut std::collections::BTreeMap<String, String>,
) -> std::io::Result<Vec<(&'static str, &'static str)>> {
    let text = match super::read_text(settings) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => super::file::default_text(),
        Err(e) => return Err(e),
    };
    let mut file = super::file::File::parse(&text);
    let mut lines: Vec<(String, String)> = file
        .entries()
        .filter(|e| rig::ROWS.contains(&e.key) && !e.value.eq_ignore_ascii_case("default"))
        .map(|e| (e.key.to_owned(), e.value.to_owned()))
        .collect();
    if let Some(v) = values.get("console") {
        lines.push((rig::CONSOLE_ROW.to_owned(), v.clone()));
    }
    // A row the environment fixes is the player's.
    let fixed = |key: &str| {
        crate::panels::f1::base::game::settings::SETTINGS.iter().any(|d| d.key == key && d.env.is_some_and(|v| std::env::var_os(v).is_some_and(|x| !x.is_empty())))
    };
    let picks: Vec<_> = rig::base_picks(rec).into_iter().filter(|(k, _)| !fixed(k)).collect();
    let (write, _) = rig::to_write(&picks, &lines, rig::Fill::Unset);
    for &(key, value) in &write {
        if key == rig::CONSOLE_ROW {
            values.insert("console".to_owned(), value.to_owned());
        } else if let Some(def) = crate::panels::f1::base::game::settings::SETTINGS.iter().find(|d| d.key == key) {
            file.set(key, value, def.page);
        }
    }
    if write.iter().any(|(k, _)| *k != rig::CONSOLE_ROW) {
        super::save(settings, &file.text())?;
    }
    values.insert(rig::AUTO_KEY.to_owned(), rig::auto_mark_value(rec.tier, &write));
    Ok(write)
}

/// The output size of the title's list that fits a `monitor` of this size: the monitor's own
/// where the list has it, else the largest 16:9 one inside it. None where the title's default
/// (3840x2160) already fits.
pub fn resolution_for_monitor((w, h): (u32, u32)) -> Option<&'static str> {
    const LIST: [(&str, u32, u32); 7] = [
        ("3840x2160", 3840, 2160),
        ("5120x1440", 5120, 1440),
        ("3440x1440", 3440, 1440),
        ("2560x1440", 2560, 1440),
        ("1920x1080", 1920, 1080),
        ("1664x936", 1664, 936),
        ("1280x720", 1280, 720),
    ];
    if w >= 3840 && h >= 2160 {
        return None;
    }
    if let Some((name, ..)) = LIST.iter().find(|(_, lw, lh)| (*lw, *lh) == (w, h)) {
        return Some(name);
    }
    LIST.iter().filter(|(_, lw, lh)| lw * 9 == lh * 16 && *lw <= w && *lh <= h).map(|(name, ..)| *name).next().or(Some("1280x720"))
}

/// Where the player never chose an output size, a Series X start on a monitor smaller than
/// 3840x2160 gets the monitor's (written to the settings file, so F1 shows and changes it).
/// The title's own default is 3840x2160 whatever the monitor: on a 2560x1440 one every frame
/// was made at 4K and scaled down, and frame generation's pacing looked wrong (players' .02
/// reports). The menu's `resolution_fitted` key keeps this to once.
pub fn fit_resolution_to_monitor(settings: &Path, series_s: bool, monitor: Option<(u32, u32)>) {
    let Some(monitor) = monitor else { return };
    if series_s || std::env::var_os("CLANCY_RESOLUTION").is_some_and(|v| !v.is_empty()) {
        return;
    }
    let mut values = super::menu_values(settings);
    if values.contains_key("resolution_fitted") {
        return;
    }
    let text = match super::read_text(settings) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => super::file::default_text(),
        Err(_) => return,
    };
    let mut file = super::file::File::parse(&text);
    let chosen = file.entries().any(|e| e.key == "resolution" && !e.value.eq_ignore_ascii_case("default"));
    values.insert("resolution_fitted".to_owned(), "1".to_owned());
    if !chosen
        && let Some(fit) = resolution_for_monitor(monitor)
        && let Some(def) = crate::panels::f1::base::game::settings::SETTINGS.iter().find(|d| d.key == "resolution")
    {
        file.set("resolution", fit, def.page);
        match super::save(settings, &file.text()) {
            Ok(()) => tracing::info!("settings       resolution {fit}: the monitor is {}x{} (F1 > Picture > Resolution changes it)", monitor.0, monitor.1),
            Err(e) => {
                tracing::info!("settings       resolution for the {}x{} monitor not written ({e})", monitor.0, monitor.1);
                return;
            }
        }
    }
    let _ = write_menu_values(settings, &values);
}

/// The menu's own file beside `settings` written with `values`.
fn write_menu_values(settings: &Path, values: &std::collections::BTreeMap<String, String>) -> std::io::Result<()> {
    let text: String = values.iter().map(|(k, x)| format!("{k} = {x}\n")).collect();
    super::save(&super::menu_path(settings), &text)
}

#[cfg(test)]
mod why_tests {
    use super::why_failed;
    use std::io::{Error, ErrorKind};

    #[test]
    fn a_file_windows_refuses_is_no_damaged_save() {
        let say = |e: Error| why_failed(&e, "missing", "damaged");
        // Access denied, in use, locked, write-protected.
        for code in [5, 32, 33, 19] {
            assert_eq!(say(Error::from_raw_os_error(code)), "look.file_refused", "{code}");
        }
        // The drive is full, by both of Windows' names for it.
        for code in [112, 39] {
            assert_eq!(say(Error::from_raw_os_error(code)), "look.drive_full", "{code}");
        }
        assert_eq!(say(Error::from_raw_os_error(2)), "missing");
        assert_eq!(say(Error::new(ErrorKind::InvalidData, "no zip")), "damaged");
    }

    /// As it is on a player's PC: a file another program holds open alone.
    #[test]
    fn a_file_held_by_another_program_is_said_as_that() {
        use std::os::windows::fs::OpenOptionsExt;
        let at = std::env::temp_dir().join(format!("clancy-held-{}", std::process::id()));
        let held = std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).open(&at).unwrap();
        let refused = std::fs::read(&at).unwrap_err();
        drop(held);
        std::fs::remove_file(&at).unwrap();
        assert_eq!(why_failed(&refused, "missing", "damaged"), "look.file_refused");
    }
}

/// Part of the menu test, which owns the process-wide menu and a temporary settings folder.
#[cfg(test)]
pub(super) fn list_clicks() {
    use super::base::mouse;
    use super::keybinds::Page;
    use super::overlay::{self, card};
    use super::{input_with_state, look, state};

    let poll = || assert!(input_with_state(0, 0, &[]));
    let paint = || {
        assert!(look::show(state().as_ref().unwrap()));
        overlay::painted((1280, 720)).unwrap();
    };
    let point = |line| {
        let y = (0..720)
            .find(|&y| {
                matches!(card::hit_at((1000, y)), Some(card::Hit::Row { row, .. }) if row == line)
            })
            .expect("visible row");
        ((1000, y as i32), (1280, 720))
    };
    let click = |line| {
        paint();
        mouse::clicked(point(line));
        poll();
    };
    let selection = || match list().as_ref().unwrap() {
        List::Import { at, armed, .. } | List::Keybinds(Page::One { at, armed, .. }) => {
            (*at, *armed)
        }
        List::Keybinds(Page::All { at, .. }) => (*at, false),
        List::Auto(done) => (done.at, false),
    };
    let import = |names| List::Import {
        names,
        at: 0,
        armed: false,
    };
    *list() = Some(import((0..40).map(|i| i.to_string()).collect()));
    mouse::wheel(-240);
    poll();
    paint();
    let top = card::painted_list().unwrap().1;
    assert!(top > 0);
    let first = point(top);
    menu::suppressed_clicks(|| mouse::clicked(first));
    assert_eq!(selection(), (0, false));

    mouse::clicked(first);
    mouse::clicked(point(top + 1));
    poll();
    assert_eq!(selection(), (top - 1, true));
    // A second poll before the confirmation prompt is painted must not import.
    mouse::clicked(first);
    poll();
    assert_eq!(selection(), (top - 1, true));
    // A click queued during painting must not fire on the new picture either.
    mouse::clicked(first);
    paint();
    poll();
    assert_eq!(selection(), (top - 1, true));
    click(top + 1);
    assert_eq!(selection(), (top, true));
    input_with_state(menu::RIGHT, 0, &[]);
    poll();
    assert_eq!(
        state().as_ref().unwrap().menu.note.as_deref(),
        Some(t("look.import_save.again"))
    );

    *list() = Some(import(vec![]));
    click(1); // No saves.
    assert!(list_open());
    click(2);
    assert!(!list_open());

    let presets = |names| List::Keybinds(Page::All { names, at: 0 });
    *list() = Some(presets(vec!["keys".into()]));
    click(2);
    assert!(matches!(*list(), Some(List::Keybinds(Page::One { .. }))));
    assert_eq!(selection(), (0, false));
    click(1); // Load.
    assert_eq!(selection(), (0, true));
    click(3); // Delete needs its own confirmation.
    assert_eq!(selection(), (2, true));
    click(4);
    assert!(matches!(*list(), Some(List::Keybinds(Page::All { .. }))));
    *list() = Some(presets(vec![]));
    click(2); // No presets.
    assert_eq!(selection(), (0, false));
    click(3);
    assert!(!list_open());

    for line in [4, 1] {
        *list() = Some(List::Auto(AutoDone {
            changes: vec![],
            summary: String::new(),
            mark_before: None,
            at: 3,
        }));
        click(3); // Summary.
        assert_eq!(selection(), (2, false));
        click(line);
        assert!(!list_open());
        assert_eq!(
            state().as_ref().unwrap().menu.note.as_deref() == Some(t("look.auto.undone")),
            line == 1
        );
    }
}
