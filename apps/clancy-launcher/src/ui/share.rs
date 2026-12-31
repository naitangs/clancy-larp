//! Support's Settings and the game's own options: the choices exported to a `.ini` and imported
//! from one ([`transfer`]), a choice applied the way its page applies it, and F10's options put
//! back to their default.
//!
//! An import and the list of the options changed ([`search::changed`]) both set a choice here
//! ([`App::apply_setting`]), and so do what its page does when it changes: the ultra quality's
//! options put back, the native keyboard and mouse taken out, a look for a newer version.
//!
//! A file never installs or downloads anything, nor turns on the loading of mods, of a DLL or of
//! any code: what does is not among the launcher's keys it may hold ([`transfer::LAUNCHER_KEYS`]),
//! nor among the game's options it may carry ([`transfer::never_shared`]: MFG Unlocker, which
//! loads a DLL from `mfg\`, DLSS Ray Reconstruction and Reflex Warp, which load theirs; and any
//! option whose help speaks of a DLL, [`transfer::never_shared_opt`]), and an import ignores them.
//! The only install this module does is taking the native controls out, which "Back to default"
//! asks; it waits in a line ([`App::queued`]) for the one task the window runs at a time. Putting
//! the game's options back to their default (Support) does include those that load a DLL (off is
//! their default), but not what is of this PC (a memory budget, the game's language).

use super::*;

/// The choices that are a switch on their pages: on or off.
const SWITCHES: &[&str] = &[
    "skip_intro", "screen_size", "vsync", "frame_pacing", "hdr", "anisotropy", "amd_texture_distance", "quality_ultra", "first_person", "invert_y", "ds_triggers", "sdl_pads", "native_keys", "mods",
    "perf_panel", "metrics", "weather_fix", "rt_omm", "pipelines_all", "native_prewarm", "priority", "mmcss", "store_ultimate", "store_vice_city", "update_tests", "save_backup", "memory_check", "close_on_play",
    "dlss_int8", "dlss_int8_fg", "prepare_auto",
];

/// What an import changes: the launcher's choices and the game's own options, each with the value
/// it takes.
pub(super) struct Import {
    changes: Vec<(&'static str, String)>,
    game: Vec<(options::Opt, String)>,
}

/// An import as the file asks for it, before it is asked about: what changes (as lines for the
/// question), how many lines of the file were taken (changing something or not) and how many were
/// not (none of ours, or a value this PC does not offer).
struct Plan {
    import: Import,
    lines: Vec<String>,
    taken: usize,
    ignored: usize,
}

/// What the file dialog of Support's Settings came back with: the file to write, or the file to
/// read as it was read (on the dialog's own thread).
pub(super) enum Picked {
    Export(PathBuf),
    Import(Result<transfer::File, transfer::Unreadable>),
}

/// The option `key` of `store` in the catalogue.
pub(super) fn find_opt<'a>(cat: &'a options::Catalog, store: options::Store, key: &str) -> Option<&'a options::Opt> {
    cat.tabs.iter().flat_map(|t| &t.sections).flat_map(|s| &s.opts).find(|o| o.store == store && o.key == key)
}

/// Every option of the catalogue that is the game's own, not one the launcher's pages choose
/// (`managed`), each key once.
fn own_options<'a>(cat: &'a options::Catalog, managed: &[&str]) -> Vec<&'a options::Opt> {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for opt in cat.tabs.iter().flat_map(|t| &t.sections).flat_map(|s| &s.opts) {
        if managed.contains(&opt.key.as_str()) || seen.contains(&opt.key.as_str()) {
            continue;
        }
        seen.push(&opt.key);
        out.push(opt);
    }
    out
}

/// The game's own options a file may carry: [`own_options`] but what never travels
/// ([`transfer::never_shared_opt`]: by its key, or a help that speaks of a DLL).
fn shareable<'a>(cat: &'a options::Catalog, managed: &[&str]) -> Vec<&'a options::Opt> {
    own_options(cat, managed).into_iter().filter(|o| !transfer::never_shared_opt(&o.key, &o.help)).collect()
}

/// The game's own options "Put every game option back to its default" puts back: [`own_options`]
/// but what is of this PC ([`transfer::machine_specific`]: a memory budget, the game's language, a
/// folder), which a default of the catalogue would not suit. What loads a DLL is put back (to the
/// catalogue's default, off), as nothing is brought in from outside.
fn resettable<'a>(cat: &'a options::Catalog, managed: &[&str]) -> Vec<&'a options::Opt> {
    own_options(cat, managed).into_iter().filter(|o| !transfer::machine_specific(&o.key)).collect()
}

/// The words an option of the game's menu shows for `value`.
pub(super) fn game_label(opt: &options::Opt, value: &str) -> String {
    opt.values.iter().find(|(kept, _)| kept == value).map_or_else(|| value.to_owned(), |(_, shown)| shown.clone())
}

/// `changes` (options of the catalogue, each with the value it takes) written to the files that
/// keep them, one write to a file ([`options::set_values`]); how many were written, and the first
/// failure (the options of a file that failed are not counted).
fn write_game(files: &options::Files, changes: &[(&options::Opt, &str)]) -> (usize, Option<std::io::Error>) {
    use options::Store;
    let (mut written, mut failed) = (0, None);
    for (store, path) in [(Store::Settings, &files.settings), (Store::Menu, &files.menu), (Store::Controls, &files.controls)] {
        let values: Vec<(&str, String)> = changes.iter().filter(|(o, _)| o.store == store).map(|(o, v)| (o.key.as_str(), (*v).to_owned())).collect();
        if values.is_empty() {
            continue;
        }
        match options::set_values(path, &values) {
            Ok(()) => written += values.len(),
            Err(e) => failed = failed.or(Some(e)),
        }
    }
    (written, failed)
}

impl App {
    /// F10's catalogue (in the launcher's language) and the files its options are kept in, once
    /// both are known.
    pub(super) fn game_ready(&self) -> Option<(&options::Catalog, options::Files)> {
        let Some((lang, Some(cat))) = &self.opts.cat else { return None };
        if *lang != self.lang {
            return None;
        }
        Some((cat, options::Files::of(self.root.layer.as_ref()?, self.s.get("game_dir"))?))
    }

    /// The words a choice of the launcher is shown in.
    pub(super) fn shown_setting(&self, key: &str, value: &str) -> String {
        if SWITCHES.contains(&key) {
            return self.t(if value == "on" { "on" } else { "off" }).to_owned();
        }
        match key {
            "frame_rate" if play::frame_rate(value) == play::DEFAULT_RATE => self.t("v_rate_default").to_owned(),
            "frame_rate" => format!("{value} FPS"),
            "exposure" => {
                let v: f64 = value.parse().unwrap_or(0.0);
                self.num(&if v == 0.0 { "0.0".to_owned() } else { format!("{v:+.1}") })
            }
            _ => self.label_of(key, value),
        }
    }

    /// `value` as the page of the choice `key` takes it, or `None` where it does not (a value its
    /// list does not have on this PC, a number out of its range, a switch that is not on or off).
    pub(super) fn valid_choice(&self, key: &str, value: &str) -> Option<String> {
        let value = value.trim();
        match key {
            // The default (the game's own, 30 since 2.0), or a number in the range.
            "frame_rate" if value.eq_ignore_ascii_case("default") => Some("default".to_owned()),
            "frame_rate" => value.parse::<u32>().ok().filter(|r| play::RATE_RANGE.contains(r)).map(|r| r.to_string()),
            // A slider of tenths, from -2 to 2.
            "exposure" => {
                let v: f64 = value.parse().ok().filter(|v: &f64| v.is_finite())?;
                let tenths = (v * 10.0).round();
                ((v * 10.0 - tenths).abs() < 1e-6 && (-20.0..=20.0).contains(&tenths)).then(|| if tenths == 0.0 { "0".to_owned() } else { format!("{:.1}", tenths / 10.0) })
            }
            // Not offered (and put off by the launcher) on a card under 10 GB or a PC of 32 GB or less.
            "pipelines_all" if value == "on" && self.hw.as_ref().is_some_and(system::holds_few_pipelines) => None,
            _ if SWITCHES.contains(&key) => matches!(value, "on" | "off").then(|| value.to_owned()),
            _ => self.choices(key).0.into_iter().find(|v| v == value),
        }
    }

    /// The choice `key` set to `value` as its page sets it, and what its page does when it changes:
    /// the ultra quality's options put back, the native keyboard and mouse taken out (it waits its
    /// turn, [`App::queued`]), a look for a newer version. Nothing is set up or downloaded here: that
    /// is the switch of the page that has it (and no file or default asks for it).
    pub(super) fn apply_setting(&mut self, key: &str, value: &str) {
        if self.s.get(key) == value {
            return;
        }
        self.s.set(key, value);
        let layer = self.root.layer.clone();
        match key {
            "native_keys" if value == "off" && layer.is_some() => {
                self.keys_tried = true;
                self.queued.push_back(Work::NativeKeys(false, false));
            }
            "quality_ultra" if value == "off" => {
                if let Some(layer) = &layer
                    && let Err(e) = play::ultra_off(layer, self.s.get("game_dir"))
                {
                    self.say(format!("{}: {e}", self.t("opt_not_written")), Kind::Warning);
                }
            }
            "update_tests" => {
                if self.task.is_none() && !matches!(self.check, Check::Dev) {
                    self.start_check(true);
                }
            }
            "frame_rate" => self.rate_other = false,
            _ => {}
        }
    }

    /// Choosing a file to export to, or to import from, on a thread of its own: a file to import is
    /// read there too, so that a slow disk does not hold the window (`poll` takes the answer).
    pub(super) fn pick_settings_file(&mut self, save: bool) {
        if self.picking() {
            return;
        }
        let (tx, rx) = channel();
        let title = self.t(if save { "set_export_name" } else { "set_import_name" }).to_owned();
        std::thread::spawn(move || {
            let picked = paths::pick_file(&title, "", "clancy-settings.ini", save).map(|path| if save { Picked::Export(path) } else { Picked::Import(transfer::read(&path)) });
            let _ = tx.send(picked);
        });
        self.settings_rx = Some(rx);
    }

    /// The answer of the file dialog, once it comes (a thread that ended without one frees it).
    pub(super) fn poll_settings_pick(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let Some(rx) = &self.settings_rx else { return };
        let answer = match rx.try_recv() {
            Ok(picked) => picked,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
        };
        self.settings_rx = None;
        match answer {
            Some(Picked::Export(path)) => self.export_settings_to(&path),
            Some(Picked::Import(read)) => self.import_settings_read(read),
            None => {}
        }
    }

    /// The game's own options that differ from their default, as a file keeps them; `None` where
    /// F10's list or its files are not known (no game folder, the list not loaded).
    fn game_to_export(&self) -> Option<Vec<(String, String)>> {
        let (cat, files) = self.game_ready()?;
        let values = options::Values::read(cat, &files);
        Some(shareable(cat, &options::managed(&self.s)).into_iter().filter(|o| values.get(o) != o.default).map(|o| (o.key.clone(), values.get(o).to_owned())).collect())
    }

    /// The settings written to `path` ([`transfer::export`]); said where the game's own options
    /// could not be included.
    pub(super) fn export_settings_to(&mut self, path: &Path) {
        let game = self.game_to_export();
        let text = transfer::export(&self.root.version, &self.s, game.as_deref().unwrap_or_default());
        let at = path.display().to_string();
        match std::fs::write(path, text) {
            Ok(()) => self.say(fmt(self.t(if game.is_some() { "set_exported" } else { "set_exported_no_game" }), &[&at]), if game.is_some() { Kind::Info } else { Kind::Warning }),
            Err(e) => self.say(fmt(self.t("set_export_failed"), &[&at, &e.to_string()]), Kind::Warning),
        }
    }

    /// The file at `path` read and asked about (what the dialog's thread does, for a test).
    #[cfg(test)]
    pub(super) fn import_settings_from(&mut self, path: &Path) {
        self.import_settings_read(transfer::read(path));
    }

    /// A file as it was read: what it would change asked about before anything is, or why not.
    pub(super) fn import_settings_read(&mut self, read: Result<transfer::File, transfer::Unreadable>) {
        match read {
            Ok(file) => {
                let plan = self.plan_import(&file);
                self.ask_import(plan);
            }
            Err(transfer::Unreadable::TooBig) => self.say(self.t("set_import_big"), Kind::Warning),
            Err(transfer::Unreadable::NotText) => self.say(fmt(self.t("set_import_read"), &[self.t("set_not_text")]), Kind::Warning),
            Err(transfer::Unreadable::Io(e)) => self.say(fmt(self.t("set_import_read"), &[&e]), Kind::Warning),
        }
    }

    /// What `file` would change here: only the keys the launcher exports ([`transfer::LAUNCHER_KEYS`])
    /// with a value its page offers on this PC, and the game's own options of the catalogue that may
    /// travel ([`transfer::never_shared_opt`] ones are left) with a value they take; every other line is
    /// counted and left.
    fn plan_import(&self, file: &transfer::File) -> Plan {
        let mut plan = Plan { import: Import { changes: Vec::new(), game: Vec::new() }, lines: Vec::new(), taken: 0, ignored: file.other };
        for (key, value) in &file.launcher {
            let Some(known) = transfer::LAUNCHER_KEYS.iter().copied().find(|k| *k == key.as_str()) else {
                plan.ignored += 1;
                continue;
            };
            let Some(value) = self.valid_choice(known, value) else {
                plan.ignored += 1;
                continue;
            };
            plan.taken += 1;
            let now = self.s.get(known);
            if now != value {
                let name = search::title_of(known).map_or(known, |t| self.t(t));
                plan.lines.push(format!("{name}: {}  ->  {}", self.shown_setting(known, now), self.shown_setting(known, &value)));
                plan.import.changes.push((known, value));
            }
        }
        // The options the launcher's pages choose are decided with the choices the import brings
        // (ultra quality on makes its options its own).
        let mut after = self.s.clone();
        for (key, value) in &plan.import.changes {
            after.set(key, value.as_str());
        }
        let managed = options::managed(&after);
        let Some((cat, files)) = self.game_ready() else {
            plan.ignored += file.game.len();
            return plan;
        };
        let values = options::Values::read(cat, &files);
        let own = shareable(cat, &managed);
        for (key, value) in &file.game {
            let Some(opt) = own.iter().copied().find(|o| o.key.eq_ignore_ascii_case(key)) else {
                plan.ignored += 1;
                continue;
            };
            let Some((kept, _)) = opt.values.iter().find(|(kept, _)| kept.eq_ignore_ascii_case(value)) else {
                plan.ignored += 1;
                continue;
            };
            plan.taken += 1;
            let now = values.get(opt);
            if now != kept.as_str() {
                plan.lines.push(format!("{}: {}  ->  {}", opt.name, game_label(opt, now), game_label(opt, kept)));
                plan.import.game.push((opt.clone(), kept.clone()));
            }
        }
        plan
    }

    /// The question for an import: how many options change and how many lines are ignored, the
    /// changes in its detail. Nothing is asked where nothing changes. Enter is not a yes here.
    fn ask_import(&mut self, plan: Plan) {
        let n = plan.import.changes.len() + plan.import.game.len();
        if plan.taken == 0 {
            self.say(self.t("set_import_bad"), Kind::Warning);
        } else if n == 0 {
            self.say(fmt(self.t("set_import_same"), &[&plan.ignored.to_string()]), Kind::Info);
        } else {
            let text = fmt(self.t("set_import_ask"), &[&n.to_string(), &plan.ignored.to_string()]);
            self.ask_careful(text, plan.lines.join("\n"), Kind::Question, Then::ImportSettings(plan.import));
        }
    }

    /// An import said yes to: the launcher's choices through [`App::apply_setting`], then the game's
    /// own options written to their files (a write to each file). What is said counts only what was
    /// written, and where the game's files could not be written, says so.
    pub(super) fn apply_import(&mut self, import: Import) {
        for (key, value) in &import.changes {
            self.apply_setting(key, value);
        }
        let mut written = 0;
        if !import.game.is_empty() {
            let files = self.root.layer.as_ref().and_then(|l| options::Files::of(l, self.s.get("game_dir")));
            if let Some(files) = files {
                let changes: Vec<(&options::Opt, &str)> = import.game.iter().map(|(o, v)| (o, v.as_str())).collect();
                let (n, failed) = write_game(&files, &changes);
                written = n;
                if let Some(e) = failed {
                    self.say(format!("{}: {e}", self.t("opt_not_written")), Kind::Warning);
                }
            } else {
                self.say(self.t("opt_no_game"), Kind::Warning);
            }
            self.game_files_changed();
        }
        self.say(fmt(self.t("set_import_done"), &[&(import.changes.len() + written).to_string()]), Kind::Info);
    }

    /// The question for putting every game option (F10) back to its default, or why not: with the
    /// game open its files are in use. Enter is not a yes here.
    pub(super) fn ask_reset_game(&mut self) {
        let open = self.game_running_here();
        self.ask_reset_game_with(open);
    }

    fn ask_reset_game_with(&mut self, open: bool) {
        if open {
            self.say(self.t("m_close_game"), Kind::Warning);
        } else {
            self.ask_verb(self.t("m_reset_game"), "b_reset_now", Then::ResetGame);
        }
    }

    /// Every game option (F10) the launcher's pages do not choose put back to the default of the
    /// catalogue (those that load a DLL too: off is their default), written to the files as F10
    /// writes them, a write to each file. What is of this PC ([`resettable`]) is left as it is.
    /// The value written is the catalogue's own default, always a line of the file: the catalogue
    /// does not tell "missing" from a value (a key missing from its file means its default), and
    /// [`options::set_values`] never takes a line out.
    pub(super) fn reset_game_options(&mut self) {
        let open = self.game_running_here();
        self.reset_game_options_with(open);
    }

    fn reset_game_options_with(&mut self, open: bool) {
        if open {
            self.say(self.t("m_close_game"), Kind::Warning);
            return;
        }
        let Some(layer) = self.root.layer.clone() else {
            self.say(self.t("opt_no_layer"), Kind::Warning);
            return;
        };
        self.load_catalog();
        let cat = match &self.opts.cat {
            Some((l, Some(cat))) if *l == self.lang => cat.clone(),
            Some((l, None)) if *l == self.lang => {
                self.say(self.t("opt_unavailable"), Kind::Warning);
                return;
            }
            // Still asked for.
            _ => {
                self.say(self.t("reco_wait"), Kind::Info);
                return;
            }
        };
        let Some(files) = options::Files::of(&layer, self.s.get("game_dir")) else {
            self.say(self.t("opt_no_game"), Kind::Warning);
            return;
        };
        let values = options::Values::read(&cat, &files);
        let changes: Vec<(&options::Opt, &str)> = resettable(&cat, &options::managed(&self.s)).into_iter().filter(|o| values.get(o) != o.default).map(|o| (o, o.default.as_str())).collect();
        let (n, failed) = write_game(&files, &changes);
        self.game_files_changed();
        if let Some(e) = failed {
            self.say(format!("{}: {e}", self.t("opt_not_written")), Kind::Warning);
        } else if n == 0 {
            self.say(self.t("m_reset_game_none"), Kind::Info);
        } else {
            self.say(fmt(self.t("m_reset_game_done"), &[&n.to_string()]), Kind::Info);
        }
    }

    /// One game option put back to its default, written to its file as its row writes it.
    pub(super) fn reset_game_option(&mut self, store: options::Store, key: &str) {
        let Some((cat, files)) = self.game_ready() else { return };
        let Some(opt) = find_opt(cat, store, key).cloned() else { return };
        if let Err(e) = options::write(&files, &mut self.opts.values, &opt, &opt.default) {
            self.say(format!("{}: {e}", self.t("opt_not_written")), Kind::Warning);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::folder;
    use super::*;
    use crate::settings;

    /// A small F10 catalogue: a shadow option and the game's own V-Sync (which the launcher's pages
    /// choose), a distance, a menu option and a control.
    fn catalog() -> options::Catalog {
        let text = [
            "catalog\t1",
            "tab\tlook.tab.visuals\tVisuals",
            "section\tlook.section.shadows\tShadows",
            "option\tsettings\tshadows\tshadow_quality\tstart\t1\tShadow quality\tSharper shadows. Costs frames.",
            "value\t0\tLow",
            "value\t1\tHigh",
            "value\t2\tMax",
            "option\tsettings\tshadows\tvsync\tnow\toff\tGame V-Sync\tThe launcher's page chooses it.",
            "value\toff\tOff",
            "value\ton\tOn",
            "option\tsettings\tshadows\tgrass_lod\tnow\t1\tGrass\tHow far the grass is drawn.",
            "value\t1\t1",
            "value\t2\t2",
            "option\tsettings\tshadows\tcache_folder\tstart\ta\tCache place\tA place of this PC.",
            "value\ta\tA",
            "value\tb\tB",
            "section\tlook.section.compat\tCompat",
            "option\tmenu\tcompat\tmfg_unlocker\tstart\t0\tMFG Unlocker\tLoads a DLL.",
            "value\t0\tOff",
            "value\t1\tOn",
            "option\tsettings\tcompat\tdlss_rr\tstart\toff\tRay Reconstruction\tLoads a DLL.",
            "value\toff\tOff",
            "value\ton\tOn",
            "option\tsettings\tcompat\treflex_warp\tstart\toff\tReflex Warp\tLoads a DLL.",
            "value\toff\tOff",
            "value\ton\tOn",
            "tab\tlook.tab.audio\tAudio",
            "section\tlook.section.mix\tMix",
            "option\tmenu\tmix\tmusic_volume\tnow\t5\tMusic volume\tHow loud the music is.",
            "value\t5\t50%",
            "value\t8\t80%",
            "tab\tlook.tab.controls\tControls",
            "section\tlook.section.keys\tKeys",
            "option\tcontrols\t-\twheel_invert\tstart\t0\tInvert wheel\tScroll the other way.",
            "value\t0\tOff",
            "value\t1\tOn",
        ]
        .join("\n");
        options::parse(&text).expect("a catalogue")
    }

    /// A launcher folder with a game folder that has a title id (so that F10's files have a place)
    /// and F10's catalogue loaded (so that no `clancy.exe` is asked).
    fn window(name: &str) -> (PathBuf, App) {
        let (dir, mut app) = folder(name);
        std::fs::write(Path::new(app.s.get("game_dir")).join("MicrosoftGame.config"), "<Config><TitleId>7952987A</TitleId></Config>").unwrap();
        app.opts.cat = Some((Lang::En, Some(catalog())));
        (dir, app)
    }

    fn files(app: &App) -> options::Files {
        options::Files::of(app.root.layer.as_ref().unwrap(), app.s.get("game_dir")).unwrap()
    }

    /// F10's three files as they are written (text), and the page's reading of them again.
    fn f10(app: &mut App, settings: &str, menu: &str, controls: &str) {
        let f = files(app);
        for (path, text) in [(&f.settings, settings), (&f.menu, menu), (&f.controls, controls)] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        app.opts.read = None;
    }

    /// What F10's option `key` is now, as its files say.
    fn game(app: &App, key: &str) -> String {
        let (cat, files) = app.game_ready().expect("the catalogue and the files");
        let values = options::Values::read(cat, &files);
        let opt = cat.tabs.iter().flat_map(|t| &t.sections).flat_map(|s| &s.opts).find(|o| o.key == key).expect(key);
        values.get(opt).to_owned()
    }

    fn pair(k: &str, v: &str) -> (String, String) {
        (k.to_owned(), v.to_owned())
    }

    /// The question an import asked, answered yes: what it leads to is run.
    fn yes(app: &mut App) {
        let d = app.dialogs.pop_front().expect("a question");
        assert!(d.ask == Ask::YesNo);
        let Then::ImportSettings(import) = d.yes else { panic!("an import") };
        app.apply_import(import);
    }

    /// Every choice of the file with a value its page offers that is not the default.
    fn moved(app: &App) -> Vec<(&'static str, String)> {
        transfer::LAUNCHER_KEYS
            .iter()
            .map(|&k| {
                let default = settings::default_of(k).unwrap();
                let value = match k {
                    "frame_rate" => "90".to_owned(),
                    "exposure" => "-0.5".to_owned(),
                    _ if SWITCHES.contains(&k) => (if default == "on" { "off" } else { "on" }).to_owned(),
                    _ => app.choices(k).0.into_iter().find(|v| v != default).unwrap_or_else(|| panic!("{k} has no other value")),
                };
                (k, value)
            })
            .collect()
    }

    /// Each choice of the table that sets one takes its own default, and every key a file may hold
    /// is a choice with a row (and so a name for the question's lines).
    #[test]
    fn what_a_file_may_hold_is_what_the_pages_offer() {
        let (dir, app) = window("share-valid");
        for key in transfer::LAUNCHER_KEYS {
            let default = settings::default_of(key).unwrap();
            assert_eq!(app.valid_choice(key, default).as_deref(), Some(default), "{key}'s default");
            assert!(search::title_of(key).is_some(), "{key} has no row of the table");
        }
        // Numbers: whole frame rates in the range, tenths of exposure from -2 to 2, as the sliders.
        let valid = |k, v| app.valid_choice(k, v);
        assert_eq!(valid("frame_rate", "75").as_deref(), Some("75"));
        assert_eq!(valid("frame_rate", "014"), None);
        assert_eq!(valid("frame_rate", "Default").as_deref(), Some("default"));
        assert_eq!((valid("frame_rate", "500"), valid("frame_rate", "7.5"), valid("frame_rate", "x")), (None, None, None));
        assert_eq!((valid("exposure", "-0.5").as_deref(), valid("exposure", "0.0").as_deref(), valid("exposure", "2").as_deref()), (Some("-0.5"), Some("0"), Some("2.0")));
        assert_eq!((valid("exposure", "2.1"), valid("exposure", "0.25"), valid("exposure", "NaN"), valid("exposure", "inf")), (None, None, None, None));
        // Switches are on or off; lists are their own values, as written.
        assert_eq!((valid("vsync", "on").as_deref(), valid("vsync", "On"), valid("vsync", "1")), (Some("on"), None, None));
        assert_eq!((valid("upscaler", "fsr quality").as_deref(), valid("upscaler", "FSR Quality")), (Some("fsr quality"), None));
        // DLSS is not offered on a card that is not NVIDIA's.
        assert_eq!(valid("upscaler", "dlss quality"), None);
        // Every pipeline held is not offered under 10 GB.
        assert_eq!(valid("pipelines_all", "on").as_deref(), Some("on"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_export_holds_the_options_and_nothing_of_this_pc() {
        let (dir, mut app) = window("share-export");
        app.root.version = "1.9.9".to_owned();
        for (k, v) in [
            ("vsync", "on"),
            ("frame_rate", "90"),
            ("upscaler", "fsr quality"),
            ("ui_language", "pt"),
            ("language", "pt-BR"),
            ("monitor", "\\\\.\\DISPLAY2"),
            ("data_dir", "E:\\Saves"),
            ("cache_dir", "F:\\Shaders"),
            ("extra", "-x C:\\y"),
            ("prev_version", "1.9.8"),
            ("notes_seen", "pad"),
            ("stream_budget", "3000"),
        ] {
            app.s.set(k, v);
        }
        f10(&mut app, "[shadows]\r\nshadow_quality = 2\r\ngrass_lod = 2\r\nvsync = on\r\ncache_folder = b\r\n", "music_volume = 8\r\n", "wheel_invert = 1\r\n");
        let out = dir.join("out.ini");
        app.export_settings_to(&out);
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(fmt(app.t("set_exported"), &[&out.display().to_string()])));
        let text = std::fs::read_to_string(&out).unwrap();
        let file = transfer::parse(text.as_bytes()).unwrap();
        // The game's section: what differs from the default, but what the launcher's pages choose
        // (the game's V-Sync) and what is of this PC (the cache's place).
        assert_eq!(file.game, [pair("shadow_quality", "2"), pair("grass_lod", "2"), pair("music_volume", "8"), pair("wheel_invert", "1")]);
        assert_eq!(file.launcher.len(), transfer::LAUNCHER_KEYS.len());
        assert!(text.contains("vsync = on\r\n") && text.contains("frame_rate = 90\r\n") && text.contains("upscaler = fsr quality\r\n"));
        for leak in [
            dir.display().to_string(),
            app.s.get("game_dir").to_owned(),
            "game_dir".into(),
            "data_dir".into(),
            "cache_dir".into(),
            "ui_language".into(),
            "language".into(),
            "pt-BR".into(),
            "monitor".into(),
            "DISPLAY".into(),
            "Saves".into(),
            "Shaders".into(),
            "extra".into(),
            "prev_version".into(),
            "1.9.8".into(),
            "notes_seen".into(),
            "stream_budget".into(),
            "cache_folder".into(),
            "D:\\".into(),
            ":\\".into(),
        ] {
            assert!(!text.contains(&leak), "{leak} leaked:\n{text}");
        }
        assert!(text.contains("version 1.9.9"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_is_exported_comes_back_as_it_was() {
        let (dir, mut app) = window("share-roundtrip");
        for (k, v) in moved(&app) {
            app.s.set(k, v);
        }
        f10(&mut app, "shadow_quality = 2\r\ngrass_lod = 2\r\n", "music_volume = 8\r\n", "wheel_invert = 1\r\n");
        let (first, second) = (dir.join("first.ini"), dir.join("second.ini"));
        app.export_settings_to(&first);
        app.dialogs.clear();
        let wanted = moved(&app);
        // Everything back to its default, here and in F10's files, then the file imported.
        for key in transfer::LAUNCHER_KEYS {
            app.s.set(key, settings::default_of(key).unwrap());
        }
        f10(&mut app, "", "", "");
        assert_eq!(game(&app, "shadow_quality"), "1");
        app.import_settings_from(&first);
        yes(&mut app);
        for (key, value) in &wanted {
            assert_eq!(app.s.get(key), value, "{key}");
        }
        assert_eq!([game(&app, "shadow_quality"), game(&app, "grass_lod"), game(&app, "music_volume"), game(&app, "wheel_invert")], ["2", "2", "8", "1"]);
        // The same file again from what came back: the same bytes, and nothing left to change.
        app.dialogs.clear();
        app.export_settings_to(&second);
        assert_eq!(std::fs::read(&first).unwrap(), std::fs::read(&second).unwrap());
        app.dialogs.clear();
        app.import_settings_from(&first);
        assert_eq!(app.dialogs.len(), 1);
        let d = app.dialogs.front().unwrap();
        assert!(d.ask == Ask::Ok && matches!(d.yes, Then::Nothing));
        assert_eq!(d.text, fmt(app.t("set_import_same"), &["0"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_import_takes_known_keys_with_valid_values_and_counts_the_rest() {
        let (dir, mut app) = window("share-ignore");
        let file = dir.join("hand-made.ini");
        let text = "\u{feff}; made by hand\n\
            [launcher]\n\
            vsync = on\n\
            game_dir = D:\\Evil\n\
            ui_language = pt\n\
            language = pt-BR\n\
            upscaler = dlss quality\n\
            frame_rate = 500\n\
            frame_rate = 75\n\
            exposure = 3\n\
            hdr = maybe\n\
            mouse_sens = 1.25\n\
            bogus = 1\n\
            native_keys = on\n\
            sdl_pads = on\n\
            dlss_version = 310.2.1\n\
            mods = off\n\
            [game]\n\
            shadow_quality = 2\n\
            grass_lod = 99\n\
            vsync = on\n\
            cache_folder = b\n\
            unknown_option = 1\n\
            [extra]\n\
            vsync = off\n";
        std::fs::write(&file, text).unwrap();
        app.import_settings_from(&file);
        assert_eq!(app.dialogs.len(), 1);
        let d = app.dialogs.front().unwrap();
        // Four change (vsync, the frame rate that came last, the sensitivity, the shadows); seventeen
        // are left: the replaced frame rate and the other section's line, seven choices that are not
        // the file's to set or not valid here, four that install, download or load mods (never in a
        // file), four options of the game's.
        assert_eq!(d.text, fmt(app.t("set_import_ask"), &["4", "17"]));
        let lines: Vec<&str> = d.detail.lines().collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[0], format!("{}: {}  ->  {}", app.t("vsync"), app.t("off"), app.t("on")));
        assert_eq!(lines[1], format!("{}: {}  ->  75 FPS", app.t("rate"), app.t("v_rate_default")));
        assert!(lines[2].starts_with(&format!("{}: ", app.t("sens"))) && lines[2].ends_with("1.25"), "{}", lines[2]);
        assert_eq!(lines[3], "Shadow quality: High  ->  Max");
        // Nothing is applied before the answer.
        assert!(!app.s.on("vsync") && game(&app, "shadow_quality") == "1");
        yes(&mut app);
        assert!(app.s.on("vsync"));
        assert_eq!((app.s.get("frame_rate"), app.s.get("mouse_sens"), game(&app, "shadow_quality").as_str()), ("75", "1.25", "2"));
        // What is of this PC, or not offered here, was not touched.
        assert_eq!(app.s.get("game_dir"), Path::new(&dir).join("game").display().to_string());
        assert_eq!((app.s.get("ui_language"), app.s.get("language"), app.s.get("upscaler"), app.s.get("exposure"), app.s.get("hdr")), ("", "auto", "fsr native", "0", "off"));
        // Nothing that installs, downloads or loads mods was set, nor lined up.
        assert_eq!((app.s.get("native_keys"), app.s.get("sdl_pads"), app.s.get("dlss_version"), app.s.get("mods")), ("off", "off", "newest", "on"));
        assert!(app.queued.is_empty());
        assert_eq!((game(&app, "grass_lod").as_str(), game(&app, "cache_folder").as_str()), ("1", "a"));
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(fmt(app.t("set_import_done"), &["4"])));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DLSS INT8 loads DLLs: a file never carries it out, and a file that has it changes nothing of it.
    #[test]
    fn the_dlss_int8_package_never_goes_out_nor_comes_in() {
        let (dir, mut app) = window("share-int8");
        for (k, v) in [("dlss_int8", "on"), ("dlss_int8_mode", "l-int8"), ("dlss_int8_fg", "on")] {
            app.s.set(k, v);
        }
        let out = dir.join("out.ini");
        app.export_settings_to(&out);
        app.dialogs.clear();
        assert!(!std::fs::read_to_string(&out).unwrap().contains("dlss_int8"));
        for (k, v) in [("dlss_int8", "off"), ("dlss_int8_mode", "auto-performance"), ("dlss_int8_fg", "off")] {
            app.s.set(k, v);
        }
        let file = dir.join("int8.ini");
        std::fs::write(&file, "[launcher]\nvsync = on\ndlss_int8 = on\ndlss_int8_mode = l-int8\ndlss_int8_fg = on\n").unwrap();
        app.import_settings_from(&file);
        // One change (V-Sync); the three of DLSS INT8 are left.
        assert_eq!(app.dialogs.front().map(|d| d.text.clone()), Some(fmt(app.t("set_import_ask"), &["1", "3"])));
        yes(&mut app);
        assert!(app.s.on("vsync"));
        assert_eq!((app.s.get("dlss_int8"), app.s.get("dlss_int8_mode"), app.s.get("dlss_int8_fg")), ("off", "auto-performance", "off"));
        assert!(app.queued.is_empty() && app.task.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_too_big_not_text_or_empty_of_settings_says_so() {
        let (dir, mut app) = window("share-files");
        fn take(app: &mut App) -> Dialog {
            assert_eq!(app.dialogs.len(), 1);
            app.dialogs.pop_front().unwrap()
        }
        // A note, which leads to nothing.
        fn say(app: &mut App) -> String {
            let d = take(app);
            assert!(d.ask == Ask::Ok && matches!(d.yes, Then::Nothing));
            d.text
        }
        // Over 64 KB: not read.
        let big = dir.join("big.ini");
        let mut bytes = b"[launcher]\nvsync = on\n".to_vec();
        bytes.resize(64 * 1024 + 1, b' ');
        std::fs::write(&big, &bytes).unwrap();
        app.import_settings_from(&big);
        assert_eq!(say(&mut app), app.t("set_import_big"));
        // Exactly 64 KB, a byte order mark and plain line ends: read.
        let edge = dir.join("edge.ini");
        let mut bytes = b"\xEF\xBB\xBF[launcher]\nvsync = on\n".to_vec();
        bytes.resize(64 * 1024, b' ');
        std::fs::write(&edge, &bytes).unwrap();
        app.import_settings_from(&edge);
        let d = take(&mut app);
        assert!(d.ask == Ask::YesNo && matches!(d.yes, Then::ImportSettings(_)));
        assert_eq!(d.text, fmt(app.t("set_import_ask"), &["1", "0"]));
        // Not UTF-8, missing, and a file with nothing of ours.
        let latin = dir.join("latin.ini");
        std::fs::write(&latin, b"[launcher]\nvsync = \xE9\n").unwrap();
        app.import_settings_from(&latin);
        assert_eq!(say(&mut app), fmt(app.t("set_import_read"), &[app.t("set_not_text")]));
        app.import_settings_from(&dir.join("missing.ini"));
        assert!(say(&mut app).starts_with(app.t("set_import_read").split('{').next().unwrap()));
        let other = dir.join("other.ini");
        std::fs::write(&other, "[display]\nwidth = 1920\nsome words\n").unwrap();
        app.import_settings_from(&other);
        assert_eq!(say(&mut app), app.t("set_import_bad"));
        // Only values already set: nothing to apply, said, with how many were left.
        let same = dir.join("same.ini");
        std::fs::write(&same, "[launcher]\nvsync = off\nbogus = 1\n").unwrap();
        app.import_settings_from(&same);
        assert_eq!(say(&mut app), fmt(app.t("set_import_same"), &["1"]));
        assert!(!app.s.on("vsync"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_import_does_what_the_page_does_when_a_choice_changes() {
        let (dir, mut app) = window("share-effects");
        let import = |app: &mut App, lines: &str| {
            let file = app.root.dir.join("effects.ini");
            std::fs::write(&file, format!("[launcher]\n{lines}")).unwrap();
            app.dialogs.clear();
            app.import_settings_from(&file);
            yes(app);
            app.dialogs.clear();
        };
        // Ultra quality off puts back the options it set.
        let f = files(&app);
        std::fs::create_dir_all(f.settings.parent().unwrap()).unwrap();
        std::fs::write(&f.settings, "water_quality = ultra\r\ntree_quality = medium\r\n").unwrap();
        app.s.set("quality_ultra", "on");
        import(&mut app, "quality_ultra = off\n");
        let now = std::fs::read_to_string(&f.settings).unwrap();
        assert!(now.contains("water_quality = default") && now.contains("tree_quality = medium"), "{now}");
        // The frame rate typed as Other is no longer Other once it is a choice again (30, 60).
        for (other, choice) in [("45", "30"), ("75", "60")] {
            app.s.set("frame_rate", other);
            app.rate_other = true;
            import(&mut app, &format!("frame_rate = {choice}\n"));
            assert!(!app.rate_other && app.s.get("frame_rate") == choice, "{choice}");
        }
        // Nothing an import does starts a download or an install.
        assert!(app.queued.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What installs or downloads (the native controls, SDL3, an older DLSS) is not set by a choice
    /// applied here, except the native controls taken out, which waits its turn and is run by `poll`.
    #[test]
    fn applying_a_choice_never_sets_up_or_downloads_and_taking_out_waits_its_turn() {
        let (dir, mut app) = window("share-queue");
        std::fs::create_dir_all(dir.join("bin").join("D3D12")).unwrap();
        std::fs::write(dir.join("bin").join("D3D12").join("D3D12Core.dll"), b"x").unwrap();
        assert!(app.ok());
        let older = deps::DLSS_OLDER[0].0;
        for (key, value) in [("native_keys", "on"), ("sdl_pads", "on"), ("dlss_version", older)] {
            app.apply_setting(key, value);
            assert_eq!(app.s.get(key), value);
        }
        assert!(app.queued.is_empty() && !app.keys_tried);
        // Taken out: lined up, and run in its turn by the next frame, one at a time.
        app.apply_setting("native_keys", "off");
        assert!(matches!(app.queued.front(), Some(Work::NativeKeys(false, false))) && app.keys_tried);
        app.queued.push_back(Work::Deps(Vec::new()));
        let ctx = egui::Context::default();
        app.poll(&ctx);
        assert!(app.task.as_ref().is_some_and(|t| matches!(t.work, Work::NativeKeys(false, false))));
        assert_eq!(app.queued.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_game_options_go_back_to_their_default_but_not_with_the_game_open() {
        let (dir, mut app) = window("share-reset");
        f10(&mut app, "shadow_quality = 2\r\ngrass_lod = 2\r\nvsync = on\r\n", "music_volume = 8\r\n", "wheel_invert = 1\r\n");
        app.s.set("vsync", "on");
        let now = |app: &App| ["shadow_quality", "grass_lod", "vsync", "music_volume", "wheel_invert"].map(|k| game(app, k));
        assert_eq!(now(&app), ["2", "2", "on", "8", "1"]);
        // The game open: refused with a word, at the question and at the answer; nothing changes.
        app.ask_reset_game_with(true);
        app.reset_game_options_with(true);
        let said: Vec<(String, bool)> = app.dialogs.drain(..).map(|d| (d.text, d.ask == Ask::Ok && matches!(d.yes, Then::Nothing))).collect();
        assert_eq!(said, [(app.t("m_close_game").to_owned(), true), (app.t("m_close_game").to_owned(), true)]);
        assert_eq!(now(&app), ["2", "2", "on", "8", "1"]);
        // The game closed: asked, and on a yes the game's own options are at the catalogue's default
        // (the launcher's V-Sync, chosen on its page, is not one of them).
        app.ask_reset_game_with(false);
        let d = app.dialogs.pop_front().unwrap();
        assert!(d.ask == Ask::YesNo && matches!(d.yes, Then::ResetGame) && d.text == app.t("m_reset_game"));
        app.reset_game_options_with(false);
        assert_eq!(now(&app), ["1", "1", "on", "5", "0"]);
        assert!(app.s.on("vsync"));
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(fmt(app.t("m_reset_game_done"), &["4"])));
        // Again: nothing left to put back.
        app.reset_game_options_with(false);
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(app.t("m_reset_game_none").to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_game_options_cannot_be_reset_without_their_files_or_their_list() {
        let (dir, mut app) = window("share-reset-none");
        app.s.set("game_dir", "");
        app.reset_game_options_with(false);
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(app.t("opt_no_game").to_owned()));
        app.s.set("game_dir", dir.join("game").display().to_string());
        app.opts.cat = Some((Lang::En, None));
        app.reset_game_options_with(false);
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(app.t("opt_unavailable").to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What loads code is not carried by a file, whatever it says, nor written, nor exported: MFG
    /// Unlocker (a DLL of `mfg\`), Ray Reconstruction and Reflex Warp (their own DLLs). Putting the
    /// game's options back to their default does turn them off.
    #[test]
    fn a_file_cannot_turn_on_what_loads_a_dll_and_an_export_does_not_carry_it() {
        let (dir, mut app) = window("share-dll");
        let file = dir.join("dll.ini");
        std::fs::write(&file, "[game]\nmfg_unlocker = 1\nMFG_UNLOCKER = 1\ndlss_rr = on\nreflex_warp = on\nshadow_quality = 2\n").unwrap();
        app.import_settings_from(&file);
        let d = app.dialogs.front().unwrap();
        // One change (the shadows). The three that load a DLL, and the line that said one twice, are
        // left: counted, not asked about.
        assert_eq!(d.text, fmt(app.t("set_import_ask"), &["1", "4"]));
        assert_eq!(d.detail, "Shadow quality: High  ->  Max");
        yes(&mut app);
        let f = files(&app);
        assert!(!std::fs::read_to_string(&f.menu).unwrap_or_default().contains("mfg_unlocker"));
        assert_eq!([game(&app, "mfg_unlocker"), game(&app, "dlss_rr"), game(&app, "reflex_warp")], ["0", "off", "off"]);
        assert_eq!(game(&app, "shadow_quality"), "2");
        // Turned on by hand in F10's files: the export does not carry them.
        f10(&mut app, "dlss_rr = on\r\nreflex_warp = on\r\nshadow_quality = 2\r\n", "mfg_unlocker = 1\r\n", "");
        app.dialogs.clear();
        let out = dir.join("out.ini");
        app.export_settings_to(&out);
        let text = std::fs::read_to_string(&out).unwrap();
        for never in ["mfg_unlocker", "dlss_rr", "reflex_warp"] {
            assert!(!text.contains(never), "{never} went out:\n{text}");
        }
        assert!(text.contains("shadow_quality = 2"));
        // The import of that very file brings none of them either.
        app.dialogs.clear();
        std::fs::write(&file, &text).unwrap();
        app.import_settings_from(&file);
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(fmt(app.t("set_import_same"), &["0"])));
        // The game's options put back to their default are all put back.
        assert_eq!([game(&app, "mfg_unlocker"), game(&app, "dlss_rr"), game(&app, "reflex_warp")], ["1", "on", "on"]);
        app.reset_game_options_with(false);
        assert_eq!([game(&app, "mfg_unlocker"), game(&app, "dlss_rr"), game(&app, "reflex_warp"), game(&app, "shadow_quality")], ["0", "off", "off", "1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_export_says_when_the_games_options_could_not_go_in() {
        let (dir, mut app) = window("share-nocat");
        let (out, at) = (dir.join("out.ini"), dir.join("out.ini").display().to_string());
        app.opts.cat = Some((Lang::En, None));
        app.export_settings_to(&out);
        let d = app.dialogs.pop_front().unwrap();
        assert_eq!(d.text, fmt(app.t("set_exported_no_game"), &[&at]));
        assert!(d.kind == Kind::Warning);
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("[launcher]") && !text.contains("[game]"));
        // With the list and the files: the plain note.
        app.opts.cat = Some((Lang::En, Some(catalog())));
        app.export_settings_to(&out);
        let d = app.dialogs.pop_front().unwrap();
        assert_eq!(d.text, fmt(app.t("set_exported"), &[&at]));
        assert!(d.kind == Kind::Info);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is said counts what was written; a file that cannot be written is said, and its options
    /// are not counted.
    #[test]
    fn an_import_counts_what_was_written_and_says_when_the_games_files_failed() {
        let (dir, mut app) = window("share-failed");
        // A folder where the menu's file should be: it cannot be written.
        std::fs::create_dir_all(files(&app).menu).unwrap();
        let file = dir.join("two.ini");
        std::fs::write(&file, "[launcher]\nvsync = on\n[game]\nshadow_quality = 2\nmusic_volume = 8\n").unwrap();
        app.import_settings_from(&file);
        assert_eq!(app.dialogs.front().unwrap().text, fmt(app.t("set_import_ask"), &["3", "0"]));
        yes(&mut app);
        let said: Vec<String> = app.dialogs.drain(..).map(|d| d.text).collect();
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[0].starts_with(app.t("opt_not_written")), "{}", said[0]);
        // The choice and the shadows were written; the music, in the file that failed, was not.
        assert_eq!(said[1], fmt(app.t("set_import_done"), &["2"]));
        assert!(app.s.on("vsync") && game(&app, "shadow_quality") == "2");
        // No game folder to write to: said, and only the choices counted.
        app.dialogs.clear();
        std::fs::write(&file, "[launcher]\nvsync = off\n[game]\nshadow_quality = 1\n").unwrap();
        app.import_settings_from(&file);
        app.s.set("game_dir", "");
        yes(&mut app);
        let said: Vec<String> = app.dialogs.drain(..).map(|d| d.text).collect();
        assert_eq!(said, [app.t("opt_no_game").to_owned(), fmt(app.t("set_import_done"), &["1"])]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_file_dialogs_answer_is_taken_and_one_that_ended_does_not_hold_the_window() {
        let (dir, mut app) = window("share-rx");
        let ctx = egui::Context::default();
        // A thread that ended without an answer frees the dialog.
        let (tx, rx) = channel::<Option<Picked>>();
        drop(tx);
        app.settings_rx = Some(rx);
        app.poll_settings_pick();
        assert!(app.settings_rx.is_none() && app.dialogs.is_empty());
        // The folder dialog's too: it held every picker, and PLAY.
        let (tx, rx) = channel::<Option<PathBuf>>();
        drop(tx);
        app.folder_rx = Some((rx, "game_dir"));
        app.poll(&ctx);
        assert!(app.folder_rx.is_none());
        // Waiting for an answer: held.
        let (tx, rx) = channel::<Option<Picked>>();
        app.settings_rx = Some(rx);
        app.poll_settings_pick();
        assert!(app.settings_rx.is_some());
        // A file read on the dialog's thread is asked about; one to write is written; cancelled, nothing.
        let file = dir.join("in.ini");
        std::fs::write(&file, "[launcher]\nvsync = on\n").unwrap();
        tx.send(Some(Picked::Import(transfer::read(&file)))).unwrap();
        app.poll_settings_pick();
        assert!(app.settings_rx.is_none());
        assert!(matches!(app.dialogs.front(), Some(d) if matches!(d.yes, Then::ImportSettings(_))));
        app.dialogs.clear();
        let out = dir.join("out.ini");
        let (tx, rx) = channel();
        tx.send(Some(Picked::Export(out.clone()))).unwrap();
        app.settings_rx = Some(rx);
        app.poll_settings_pick();
        assert!(out.is_file() && app.settings_rx.is_none());
        app.dialogs.clear();
        let (tx, rx) = channel();
        tx.send(None).unwrap();
        app.settings_rx = Some(rx);
        app.poll_settings_pick();
        assert!(app.settings_rx.is_none() && app.dialogs.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An item in line stays while another launcher's clean install holds the folder (nothing is
    /// said), starts when it ends, and is dropped with the window's close and the end of an update
    /// or a clean install.
    #[test]
    fn what_waits_in_line_stays_for_a_locked_folder_and_goes_with_a_close_or_an_update() {
        let (dir, mut app) = window("share-line");
        let ctx = egui::Context::default();
        app.root.version = "1.9.9".to_owned();
        let lock = clean::Lock::take(&dir).unwrap();
        app.queued.push_back(Work::Deps(Vec::new()));
        app.poll(&ctx);
        assert!(app.task.is_none() && app.queued.len() == 1 && app.dialogs.is_empty());
        drop(lock);
        app.poll(&ctx);
        assert!(app.task.is_some() && app.queued.is_empty());
        app.task = None;
        app.dialogs.clear();
        // The window closing.
        app.queued.push_back(Work::Deps(Vec::new()));
        app.closing = true;
        app.poll(&ctx);
        assert!(app.queued.is_empty() && app.task.is_none());
        app.closing = false;
        // An update done, and a clean install done: what waited was for the files that were.
        let done = |app: &mut App, work: Work| {
            let (tx, rx) = channel();
            tx.send(Ok(Vec::new())).unwrap();
            app.queued.push_back(Work::Deps(Vec::new()));
            app.task = Some(Task { work, progress: Arc::new(Mutex::new(String::new())), done: rx });
            app.poll(&ctx);
            assert!(app.queued.is_empty() && app.task.is_none());
            app.dialogs.clear();
        };
        done(&mut app, Work::Update(update::release_of_tag("v1.9.10").unwrap()));
        done(&mut app, Work::Clean(update::release_of_tag("v1.9.8").unwrap(), clean::backup_dir(&dir, "1.9.9", "20261218-120000")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What waits in line is put away with the window's close and with an update or a clean install;
    /// a take-out of the native controls that never ran puts their switch back on (it must not say
    /// off over the files that are still there). Another item leaves the switch as it is.
    #[test]
    fn a_take_out_that_never_ran_leaves_the_switch_on() {
        let (dir, mut app) = window("share-line-keys");
        let ctx = egui::Context::default();
        app.root.version = "1.9.9".to_owned();
        app.s.set("native_keys", "on");
        app.apply_setting("native_keys", "off");
        assert!(!app.s.on("native_keys") && app.queued.len() == 1);
        // The window closing.
        app.closing = true;
        app.poll(&ctx);
        assert!(app.queued.is_empty() && app.s.on("native_keys"));
        app.closing = false;
        // An update done, and a clean install done.
        let done = |app: &mut App, work: Work| {
            app.apply_setting("native_keys", "off");
            assert!(!app.s.on("native_keys"));
            let (tx, rx) = channel();
            tx.send(Ok(Vec::new())).unwrap();
            app.task = Some(Task { work, progress: Arc::new(Mutex::new(String::new())), done: rx });
            app.poll(&ctx);
            assert!(app.queued.is_empty() && app.task.is_none() && app.s.on("native_keys"));
            app.dialogs.clear();
        };
        done(&mut app, Work::Update(update::release_of_tag("v1.9.10").unwrap()));
        done(&mut app, Work::Clean(update::release_of_tag("v1.9.8").unwrap(), clean::backup_dir(&dir, "1.9.9", "20261218-120000")));
        // What else waits does not touch it.
        app.s.set("native_keys", "off");
        app.queued.push_back(Work::Deps(Vec::new()));
        app.closing = true;
        app.poll(&ctx);
        assert!(app.queued.is_empty() && !app.s.on("native_keys"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One dialog at a time: a folder picker is not opened while the settings file's is, nor the
    /// settings file's while a folder picker is.
    #[test]
    fn a_folder_picker_waits_for_the_settings_files_dialog() {
        let (dir, mut app) = window("share-one-dialog");
        let (_tx, rx) = channel::<Option<Picked>>();
        app.settings_rx = Some(rx);
        assert!(app.picking());
        app.browse_game_dir();
        app.pick_settings_file(true);
        assert!(app.folder_rx.is_none(), "a folder picker opened over the settings dialog");
        app.settings_rx = None;
        assert!(!app.picking());
        let (_tx, rx) = channel::<Option<PathBuf>>();
        app.folder_rx = Some((rx, "game_dir"));
        assert!(app.picking());
        app.pick_settings_file(false);
        assert!(app.settings_rx.is_none(), "the settings dialog opened over a folder picker");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A catalogue with options that load a library without their key saying so: their help does.
    fn help_catalog() -> options::Catalog {
        let text = [
            "catalog\t1",
            "tab\tlook.tab.visuals\tVisuals",
            "section\tlook.section.one\tOne",
            "option\tsettings\tone\tshadow_quality\tstart\t1\tShadow quality\tSharper shadows.",
            "value\t1\tHigh",
            "value\t2\tMax",
            "option\tsettings\tone\txess_runtime\tstart\toff\tXeSS runtime\tLoads the XeSS library from a dll in bin.",
            "value\toff\tOff",
            "value\ton\tOn",
            "option\tsettings\tone\tfancy_blend\tstart\toff\tFancy blend\tNeeds Fancy.DLL beside the game.",
            "value\toff\tOff",
            "value\ton\tOn",
            "option\tmenu\tone\tglow_pass\tstart\toff\tGlow pass\tNeeds the glow.Dll library.",
            "value\toff\tOff",
            "value\ton\tOn",
            "option\tmenu\tone\tplain_pass\tstart\toff\tPlain pass\tNothing special.",
            "value\toff\tOff",
            "value\ton\tOn",
        ]
        .join("\n");
        options::parse(&text).expect("a catalogue")
    }

    /// An option whose help speaks of a DLL (in any case) never travels, whatever its key is: not
    /// exported, ignored on an import.
    #[test]
    fn an_option_whose_help_speaks_of_a_dll_never_travels() {
        assert!(transfer::never_shared_opt("any_key", "Loads a DLL."));
        assert!(transfer::never_shared_opt("any_key", "from the .dll beside the game"));
        assert!(transfer::never_shared_opt("any_key", "Needs Fancy.Dll"));
        assert!(transfer::never_shared_opt("mfg_unlocker", "A plain help"));
        assert!(!transfer::never_shared_opt("any_key", "Handles the middle and the bundle."));
        let (dir, mut app) = window("share-help-dll");
        app.opts.cat = Some((Lang::En, Some(help_catalog())));
        f10(&mut app, "shadow_quality = 2\r\nxess_runtime = on\r\nfancy_blend = on\r\n", "glow_pass = on\r\nplain_pass = on\r\n", "");
        let out = dir.join("out.ini");
        app.export_settings_to(&out);
        let text = std::fs::read_to_string(&out).unwrap();
        for never in ["xess_runtime", "fancy_blend", "glow_pass"] {
            assert!(!text.contains(never), "{never} went out:\n{text}");
        }
        assert!(text.contains("shadow_quality = 2") && text.contains("plain_pass = on"), "{text}");
        // Put away, then a file that carries all of them: two are taken, three ignored.
        f10(&mut app, "", "", "");
        app.dialogs.clear();
        let file = dir.join("all.ini");
        std::fs::write(&file, "[game]\nshadow_quality = 2\nxess_runtime = on\nfancy_blend = on\nglow_pass = on\nplain_pass = on\n").unwrap();
        app.import_settings_from(&file);
        assert_eq!(app.dialogs.front().unwrap().text, fmt(app.t("set_import_ask"), &["2", "3"]));
        yes(&mut app);
        assert_eq!(["shadow_quality", "xess_runtime", "fancy_blend", "glow_pass", "plain_pass"].map(|k| game(&app, k)), ["2", "off", "off", "off", "on"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Putting the game's options back to their default leaves what is of this PC (memory budgets,
    /// the game's language) as it is; what loads a DLL is put back to the catalogue's own default.
    #[test]
    fn putting_the_game_options_back_leaves_what_is_of_this_pc() {
        let (dir, mut app) = window("share-reset-pc");
        let text = [
            "catalog\t1",
            "tab\tlook.tab.visuals\tVisuals",
            "section\tlook.section.one\tOne",
            "option\tsettings\tone\tshadow_quality\tstart\t1\tShadow quality\tSharper shadows.",
            "value\t1\tHigh",
            "value\t2\tMax",
            "option\tsettings\tone\tcard_budget\tstart\t0\tCard budget\tMemory of this card.",
            "value\t0\tAuto",
            "value\t4096\t4 GB",
            "option\tsettings\tone\thair_gpu_memory_budget\tstart\t0\tHair budget\tMemory for hair.",
            "value\t0\tAuto",
            "value\t512\t512 MB",
            "option\tmenu\tone\tstream_budget\tstart\t0\tStream budget\tMemory for streaming.",
            "value\t0\tAuto",
            "value\t2048\t2 GB",
            "option\tmenu\tone\tlanguage\tstart\ten\tLanguage\tThe game's language.",
            "value\ten\tEnglish",
            "value\tpt\tPortuguese",
            "option\tmenu\tone\tmfg_unlocker\tstart\t0\tMFG Unlocker\tLoads a DLL.",
            "value\t0\tOff",
            "value\t1\tOn",
            "option\tsettings\tone\tdlss_rr\tstart\toff\tRay Reconstruction\tLoads a DLL.",
            "value\toff\tOff",
            "value\ton\tOn",
        ]
        .join("\n");
        app.opts.cat = Some((Lang::En, Some(options::parse(&text).expect("a catalogue"))));
        f10(&mut app, "shadow_quality = 2\r\ncard_budget = 4096\r\nhair_gpu_memory_budget = 512\r\ndlss_rr = on\r\n", "stream_budget = 2048\r\nlanguage = pt\r\nmfg_unlocker = 1\r\n", "");
        app.reset_game_options_with(false);
        let keys = ["shadow_quality", "card_budget", "hair_gpu_memory_budget", "stream_budget", "language", "mfg_unlocker", "dlss_rr"];
        assert_eq!(keys.map(|k| game(&app, k)), ["1", "4096", "512", "2048", "pt", "0", "off"]);
        // What was put back: the shadows and the two that load a DLL, each with the catalogue's default.
        assert_eq!(app.dialogs.pop_front().map(|d| d.text), Some(fmt(app.t("m_reset_game_done"), &["3"])));
        let f = files(&app);
        assert_eq!(options::value_in(&options::read_text(&f.settings), "dlss_rr").as_deref(), Some("off"));
        assert_eq!(options::value_in(&options::read_text(&f.menu), "mfg_unlocker").as_deref(), Some("0"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
