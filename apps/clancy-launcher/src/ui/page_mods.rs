//! The Mods page, and the frame generation tools of Graphics (OptiScaler, MFG Unlocker, DLSS INT8).

use super::*;

impl App {
    pub(super) fn page_game_mods(&mut self, ui: &mut egui::Ui) {
        let layer = self.root.layer.clone();
        match (self.sub_tabs(ui, MODS), layer) {
            (PART_INSTALLED, Some(layer)) => {
                self.mods_group(ui, &layer);
                self.catalog_installed(ui, &layer);
            }
            (PART_CATALOG, Some(layer)) => self.catalog_group(ui, &layer),
            (PART_INSTALLED | PART_CATALOG, None) => banner(ui, self.t("m_no_layer"), true),
            (_, layer) => {
                if layer.is_some() {
                    self.native_keys_card(ui);
                }
                self.store_group(ui, layer.is_none());
            }
        }
    }

    /// The first opening of Mods this session: the catalogue where nothing is installed, else what is.
    pub(super) fn first_mods_tab(&mut self) {
        if std::mem::replace(&mut self.mods_opened, true) {
            return;
        }
        let none = self.root.layer.as_ref().is_none_or(|l| mods::list(&mods::dirs(l)).is_empty() && crate::modstore::installed(&l.home).is_empty());
        if none {
            self.subs[MODS] = PART_CATALOG;
        }
    }

    /// What is in the mods folders and what is installed for frame generation, read once a visit of
    /// the page that shows it (again after a change).
    fn mods_seen(&mut self, layer: &paths::Layer) -> ModsView {
        if let Some(v) = &self.mods_view {
            return v.clone();
        }
        let dirs = mods::dirs(layer);
        let list = mods::list(&dirs);
        // The last game's, whichever engine it ran in: both say it in the same words.
        let logs = ["play.log", crate::engine::LOG].map(|name| layer.home.join("logs").join(name));
        let last = logs.iter().max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        let log = last.and_then(|p| std::fs::read(p).ok()).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let main = mods::main_dir(layer);
        let installed = modstore::installed(&layer.home)
            .into_iter()
            .map(|r| {
                r.files
                    .into_iter()
                    .filter(|(f, _)| !f.contains('/') || (f.starts_with("packages/") && f.matches('/').count() == 2))
                    .map(|(f, _)| main.join(f.replace('/', "\\")))
                    .collect()
            })
            .collect();
        let v = ModsView { failures: mods::failures(&log), dirs, list, installed, opti: optiscaler::state(&layer.bin), int8: dlssint8::state(&layer.bin) };
        self.mods_view = Some(v.clone());
        v
    }

    /// The frame generation tools, at the end of Graphics' upscaling: OptiScaler, MFG Unlocker and
    /// DLSS INT8.
    pub(super) fn frame_tools(&mut self, ui: &mut egui::Ui) {
        head(ui, self.t("grp_fg_tools"), false);
        let Some(layer) = self.root.layer.clone() else {
            banner(ui, self.t("m_no_layer"), true);
            return;
        };
        let view = self.mods_seen(&layer);
        self.optiscaler_cards(ui, &layer, &view.opti);
        let unlocker = view.opti.manifest.unlocker.is_some() || !view.opti.foreign_unlocker.is_empty();
        self.dlss_int8_cards(ui, &layer, &view.int8, unlocker);
    }

    /// The mods `clancy.exe` loads from its mods folders, each with its switch (a mod turned off
    /// is renamed to `.off`), the switch for all of them, and the folder.
    fn mods_group(&mut self, ui: &mut egui::Ui, layer: &paths::Layer) {
        let view = self.mods_seen(layer);
        head(ui, self.t("grp_mods"), true);
        self.toggle_card(ui, "mods", "mods_load", "mods_load_note", true);
        let folders: Vec<String> = view.dirs.iter().map(|d| d.display().to_string()).collect();
        let note = fmt(self.t("mods_folders_note"), &[&folders.join("\n")]);
        let mut act = "";
        let busy = self.task.is_some() || self.playing_now() || self.picking();
        // The folders' paths whole on their lines where the room allows, else the buttons under them.
        let longest = folders.iter().map(|f| text_width(ui, f, desc())).fold(0.0, f32::max);
        card_help_wide(ui, self.t("mods_folders"), Help { note: &note, more: self.more_of("mods_folders_note"), link: None }, longest, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled_ui(!busy, |ui| button(ui, self.t("b_import_mod"), true, 0.0, 32.0).clicked()).inner {
                    act = "import";
                }
                if ui.add_enabled_ui(!busy, |ui| button(ui, self.t("b_import_url"), false, 0.0, 32.0).clicked()).inner {
                    act = "import_url";
                }
                if button(ui, self.t("b_open"), false, 0.0, 32.0).clicked() {
                    act = "open";
                }
                if button(ui, self.t("b_refresh"), false, 0.0, 32.0).clicked() {
                    act = "refresh";
                }
            });
        });
        // A standing word, not a state: the section's note (D3).
        self.foot(ui, "mods_trust");
        if view.list.is_empty() {
            banner(ui, self.t("mods_none"), false);
        }
        let installed_recs = self.mcat_installed(layer);
        let (on_word, off_word) = (self.t("on"), self.t("off"));
        let mut flip: Option<(usize, bool)> = None;
        let mut update_rec: Option<modstore::Record> = None;
        let mut link_mod: Option<(String, String, String, String)> = None;
        let main_dir = mods::main_dir(layer);
        for (i, m) in view.list.iter().enumerate() {
            let kb = paths::thousands(m.size.div_ceil(1024), self.lang.thousands());
            let rel_path = m.dir.strip_prefix(&main_dir).ok().map(|r| {
                let s = r.to_string_lossy().replace('\\', "/");
                if s.is_empty() { m.name.clone() } else { format!("{s}/{}", m.name) }
            });
            let matched = installed_recs.iter().find(|(r, _, _)| {
                r.files.iter().any(|(f, _)| {
                    if m.script_host {
                        f.eq_ignore_ascii_case("vise/vise_core.dll")
                    } else if let Some(rel) = &rel_path {
                        f.eq_ignore_ascii_case(rel)
                    } else {
                        !f.contains('/') && f.eq_ignore_ascii_case(&m.name)
                    }
                })
            });
            let where_shown = m.dir.strip_prefix(&main_dir).ok().filter(|r| !r.as_os_str().is_empty()).map_or_else(
                || m.dir.display().to_string(),
                |r| format!("mods\\{}", r.display()),
            );
            let ver = m.version.as_deref().or_else(|| matched.map(|(r, _, _)| r.tag.as_str()).filter(|t| !t.is_empty()));
            let newer = matched.and_then(|(r, _, _)| self.mcat_newer_of(r));
            let mut note = match (&newer, ver) {
                (Some((_, target, _)), Some(v)) => format!("{}  ·  {where_shown}", fmt(self.t("mcat_update_to"), &[v, target])),
                (_, Some(v)) => format!("{v}  ·  {where_shown}"),
                (None, None) => where_shown,
                (Some((_, target, _)), None) => format!("{target}  ·  {where_shown}"),
            };
            note = format!("{note}  ·  {kb} KB");
            if let Some(t) = m.modified {
                note = format!("{note}  ·  {}", paths::local_time(t));
            }
            if let Some(first) = &m.shadowed_by {
                note = format!("{note}\n{}", fmt(self.t("mod_shadowed"), &[&first.display().to_string()]));
            } else if let Some(f) = mods::failure_of(m, &view.failures) {
                note = format!("{note}\n{}", fmt(self.t("mod_failed"), &[&f.code.to_string()]));
            }
            if m.runs_scripts() {
                note = format!("{note}\n{}", self.t("mod_script_cost"));
            }
            // A library of another mod: it goes on and off with that one (and, off, fails it).
            if let Some(by) = mods::used_by(&view.list, m) {
                note = format!("{note}\n{}", fmt(self.t(if m.on { "mod_used_by" } else { "mod_used_by_off" }), &[&by.name]));
            }
            let mut on = m.on;
            let has_update = newer.is_some();
            let can_link = matched.is_none() && !m.script_host && m.shadowed_by.is_none() && mods::used_by(&view.list, m).is_none();
            card(ui, &m.shown(), &note, true, |ui| {
                if has_update && ui.add_enabled_ui(!busy, |ui| button(ui, self.t("b_update_mod"), false, 96.0, 28.0).clicked()).inner {
                    update_rec = matched.map(|(r, _, _)| r.clone());
                } else if can_link && ui.add_enabled_ui(!busy, |ui| button(ui, self.t("b_link_short"), false, 90.0, 28.0).clicked()).inner {
                    let stem = Path::new(&m.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| m.name.clone());
                    link_mod = Some((modstore::slug_id(&stem), stem, ver.unwrap_or("").to_owned(), m.name.clone()));
                }
                if toggle(ui, &mut on, on_word, off_word) {
                    flip = Some((i, on));
                }
            });
        }
        match act {
            "import" => self.pick_local_mod(None),
            "import_url" => self.open_import_url_modal(),
            "open" => {
                let dir = mods::main_dir(layer);
                let _ = std::fs::create_dir_all(&dir);
                paths::open(&dir.display().to_string());
            }
            "refresh" => {
                self.mods_view = None;
                self.mcat_refresh_installed();
            }
            _ => {}
        }
        if let Some(rec) = update_rec {
            self.ask_update_record(&rec, layer);
        }
        if let Some((id, name, ver, top_file)) = link_mod {
            self.open_mod_link_modal(id, name, ver, Some(top_file), String::new());
        }
        if let Some((i, on)) = flip
            && let Some(m) = view.list.get(i)
        {
            if self.game_running_here() {
                self.say(self.t("m_close_game"), Kind::Warning);
            } else {
                match mods::turned_with(&view.list, i, on, &view.installed) {
                    Err(by) => self.say(fmt(self.t("mod_kept_for"), &[&m.name, &by]), Kind::Warning),
                    Ok(all) => {
                        if let Err((path, e)) = mods::set_all_on(&view.list, &all, on) {
                            self.say(fmt(self.t("m_mod_rename"), &[&path.display().to_string(), &e.to_string()]), Kind::Warning);
                        }
                    }
                }
            }
            self.mods_view = None;
        }
    }

    /// OptiScaler for frame generation on RTX 20 and 30 cards, and MFG Unlocker with it: each a
    /// switch that downloads and installs it into `bin` (asked first), or removes what the
    /// launcher installed. Off on a card that is not NVIDIA's (Streamline is NVIDIA's), unless
    /// installed: it can always be turned off.
    pub(super) fn optiscaler_cards(&mut self, ui: &mut egui::Ui, layer: &paths::Layer, st: &optiscaler::State) {
        use optiscaler::Part;
        let busy = self.task.is_some();
        let (on_word, off_word) = (self.t("on"), self.t("off"));
        let installed = st.manifest.optiscaler.is_some();
        let mut state = match &st.manifest.optiscaler {
            Some(v) if st.changed.is_empty() => fmt(self.t("os_state_on"), &[v]),
            Some(v) => fmt(self.t("os_state_changed"), &[v, &st.changed.join(", ")]),
            None if !st.foreign.is_empty() => fmt(self.t("os_state_foreign"), &[&st.foreign.join(", ")]),
            None => self.t("os_state_none").to_owned(),
        };
        if installed && !play::has_streamline(Some(layer)) {
            state = format!("{state}. {}", self.t("os_no_streamline"));
        }
        // Not for a card that is not NVIDIA's (unless installed: it can always be removed), and
        // then one line saying so; off while a download works.
        let usable = self.has_nvidia || installed;
        let mut os_on = installed;
        let mut click: Option<(Part, bool)> = None;
        if usable {
            let note = format!("{}\n{state}", self.t("os_note"));
            let why = busy.then(|| Why { text: self.t("why_busy"), fix: None });
            card_help(ui, self.t("os_title"), Help { note: &note, more: self.more_of("os_note"), link: None }, why, |ui| {
                if toggle(ui, &mut os_on, on_word, off_word) {
                    click = Some((Part::OptiScaler, os_on));
                }
            });
        } else if st.foreign.is_empty() {
            na_row(ui, self.t("os_title"), self.t("os_na"));
        } else {
            // Files of another OptiScaler are here: what was found is still said, the row off.
            let why = Some(Why { text: self.t("os_na"), fix: None });
            card_help(ui, self.t("os_title"), Help::note(&state), why, |ui| {
                toggle(ui, &mut os_on, on_word, off_word);
            });
        }
        let unlocker = st.manifest.unlocker.is_some();
        let mut mfg_state = match &st.manifest.unlocker {
            Some(v) => fmt(self.t("mfg_state_on"), &[v]),
            None if !st.foreign_unlocker.is_empty() => self.t("mfg_state_foreign").to_owned(),
            None => self.t("os_state_none").to_owned(),
        };
        // The two hook the same DLSS: with the package's frame generation, the unlocker is not loaded.
        if (unlocker || !st.foreign_unlocker.is_empty()) && self.int8_frames() {
            mfg_state = format!("{mfg_state}. {}", self.t("int8_fg_warn"));
        }
        let mfg_note = format!("{}\n{mfg_state}", self.t("mfg_note"));
        let mfg_more = fmt(self.t("mfg_note_more"), &[optiscaler::UNLOCKER_VERSION]);
        let mut mfg_on = unlocker;
        if !usable && !unlocker && st.foreign_unlocker.is_empty() {
            // It stands on OptiScaler: the same card, the same line.
            na_row(ui, self.t("mfg_title"), self.t("os_na"));
        } else {
            let why = if !(installed || unlocker) {
                Some(Why { text: self.t("why_needs_os"), fix: None })
            } else {
                busy.then(|| Why { text: self.t("why_busy"), fix: None })
            };
            card_help(ui, self.t("mfg_title"), Help { note: &mfg_note, more: &mfg_more, link: None }, why, |ui| {
                if toggle(ui, &mut mfg_on, on_word, off_word) {
                    click = Some((Part::Unlocker, mfg_on));
                }
            });
        }
        // A download's progress is in the footer, whatever the page.
        let Some((part, on)) = click else { return };
        if self.game_running_here() {
            self.say(self.t("m_close_game"), Kind::Warning);
            return;
        }
        let bin = layer.bin.display().to_string();
        let foreign = match part {
            Part::OptiScaler => &st.foreign,
            Part::Unlocker => &st.foreign_unlocker,
        };
        if on && !foreign.is_empty() {
            self.say(fmt(self.t("m_os_foreign"), &[&foreign.join(", "), &bin]), Kind::Warning);
        } else if on {
            let ask = match part {
                Part::OptiScaler => fmt(self.t("m_os_get"), &[optiscaler::VERSION, &(optiscaler::SIZE >> 20).to_string(), &bin, optiscaler::PAGE]),
                Part::Unlocker => fmt(self.t("m_mfg_get"), &[optiscaler::UNLOCKER_VERSION, &(optiscaler::UNLOCKER_SIZE >> 20).max(1).to_string(), &bin, optiscaler::UNLOCKER_PAGE]),
            };
            self.ask(ask, Kind::Question, Then::OptiScaler(part));
        } else {
            match optiscaler::remove(&layer.bin, part) {
                Ok(r) => {
                    let removed = if r.removed.is_empty() { "-".to_owned() } else { r.removed.join(", ") };
                    let mut text = fmt(self.t("m_os_removed"), &[&bin, &removed]);
                    if !r.kept.is_empty() {
                        text = format!("{text}\n\n{}", fmt(self.t("m_os_kept"), &[&r.kept.join(", ")]));
                    }
                    self.say(text, Kind::Info);
                }
                Err(e) => self.say(fmt(self.t("m_os_failed"), &[&format!("{e:#}")]), Kind::Warning),
            }
            self.mods_view = None;
        }
    }

    /// DLSS INT8 (experimental, off by default), on an NVIDIA RTX 20 or 30 card whose `clancy.exe`
    /// loads it: a switch that downloads its package (asked first) or removes it, then its mode and
    /// whether it makes the generated frames. On RTX 40 and 50 one line says why it is not offered;
    /// on any other card nothing. `unlocker`: MFG Unlocker is in `bin`.
    pub(super) fn dlss_int8_cards(&mut self, ui: &mut egui::Ui, layer: &paths::Layer, st: &dlssint8::State, unlocker: bool) {
        match self.int8_offer() {
            dlssint8::Offer::Hidden => return,
            dlssint8::Offer::Native => {
                na_row(ui, self.t("int8_title"), self.t("int8_na"));
                return;
            }
            dlssint8::Offer::Here => {}
        }
        let busy = self.task.is_some();
        let (on_word, off_word) = (self.t("on"), self.t("off"));
        let was = self.s.on(dlssint8::KEY);
        let dir_path = dlssint8::folder(layer);
        // Its files being read on a thread of their own ([`dlssint8::warm`]): the page looks again
        // shortly, and is made again once they are known.
        let checking = st.installed.is_none();
        if checking {
            if dlssint8::installed_cached(&dir_path).is_some() {
                self.mods_view = None;
            } else {
                dlssint8::warm(dir_path.clone());
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
        let installed = st.installed == Some(true);
        let mut state = if installed {
            fmt(self.t("int8_state_on"), &[dlssint8::VERSION])
        } else if !st.foreign.is_empty() {
            fmt(self.t("int8_state_foreign"), &[&st.foreign.join(", ")])
        } else if was {
            self.t("int8_state_bad").to_owned()
        } else {
            self.t("os_state_none").to_owned()
        };
        // An NVIDIA driver read and older than the package wants; nothing where it is not known.
        if self.hw.as_ref().is_some_and(dlssint8::driver_too_old) {
            state = format!("{state}. {}", self.t("int8_driver"));
        }
        // While its files are checked, the row's reason says so (not the state line as well).
        let note = if checking { self.t("int8_note").to_owned() } else { format!("{}\n{state}", self.t("int8_note")) };
        let why = busy.then(|| Why { text: self.t("why_busy"), fix: None });
        // Not while its files are being checked: whether to download is not known yet.
        let why = why.or_else(|| checking.then(|| Why { text: self.t("int8_checking"), fix: None }));
        let mut on = was;
        let mut click = None;
        card_help(ui, self.t("int8_title"), Help { note: &note, more: self.more_of("int8_note"), link: None }, why, |ui| {
            if toggle(ui, &mut on, on_word, off_word) {
                click = Some(on);
            }
        });
        if was {
            self.picker_card(ui, dlssint8::MODE_KEY, "int8_mode", "int8_mode_note", true);
            let fg_was = self.s.on(dlssint8::FG_KEY);
            let mut fg_note = self.t("int8_fg_note").to_owned();
            if fg_was && !play::has_streamline(Some(layer)) {
                fg_note = format!("{fg_note}\n{}", self.t("os_no_streamline"));
            }
            // MFG Unlocker here: the two are not used together.
            if unlocker {
                fg_note = format!("{fg_note}\n{}", self.t("int8_fg_warn"));
            }
            let mut fg = fg_was;
            let why = busy.then(|| Why { text: self.t("why_busy"), fix: None });
            card_help(ui, self.t("int8_fg"), Help { note: &fg_note, more: self.more_of("int8_fg_note"), link: None }, why, |ui| {
                toggle(ui, &mut fg, on_word, off_word);
            });
            if fg != fg_was && !busy {
                self.s.set(dlssint8::FG_KEY, if fg { "on" } else { "off" });
                // Its frames go through Streamline: fetched now where it is not here (the footer shows it).
                if fg && !play::has_streamline(Some(layer)) {
                    self.start_task(Work::Deps(vec![deps::Set::Streamline]));
                }
            }
        }
        let Some(on) = click else { return };
        if busy || checking {
            return;
        }
        if self.game_running_here() {
            self.say(self.t("m_close_game"), Kind::Warning);
            return;
        }
        let dir = dir_path.display().to_string();
        if on && installed {
            // Its files are here and checked: nothing to download.
            self.s.set(dlssint8::KEY, "on");
        } else if on && !st.foreign.is_empty() {
            self.say(fmt(self.t("m_int8_foreign"), &[&st.foreign.join(", "), &dir]), Kind::Warning);
        } else if on {
            self.int8_on();
        } else {
            // Off at once; its files are taken out on a thread of their own (they are read first).
            self.s.set(dlssint8::KEY, "off");
            self.start_task(Work::DlssInt8Off);
        }
    }

    /// The native keyboard and mouse controls, an optional mod for keyboard and mouse players
    /// (with them the game does not switch to a controller): set up or taken out by the switch.
    fn native_keys_card(&mut self, ui: &mut egui::Ui) {
        head(ui, self.t("grp_native_keys"), true);
        let was = self.s.on("native_keys");
        // Off while PLAY lacks something (Home's status, linked) or a download works.
        let off: Off = if !self.ok() {
            Some(("why_missing", Some(Fix::Home)))
        } else if self.task.is_some() {
            Some(("why_busy", None))
        } else {
            None
        };
        // The library's credit at the end of the note.
        let credit = format!("truekeys {} (GPL-3.0)", nativekeys::VERSION);
        self.toggle_card_link(ui, "native_keys", "native_keys", "native_keys_note", off, Some((&credit, nativekeys::PAGE)));
        if was != self.s.on("native_keys") && self.task.is_none() {
            self.keys_tried = true;
            self.start_task(Work::NativeKeys(self.s.on("native_keys"), false));
        }
    }

    /// What the offline store says is owned.
    fn store_group(&mut self, ui: &mut egui::Ui, first: bool) {
        head(ui, self.t("grp_store"), first);
        self.toggle_card(ui, "store_ultimate", "store_ultimate", "store_ultimate_note", true);
        self.toggle_card(ui, "store_vice_city", "store_vice_city", "store_vice_city_note", true);
        let mut store_owned = self.s.get("store_owned").to_owned();
        let mut store_focused = false;
        let owned = egui::Frame::new()
            .fill(c::CARD)
            .corner_radius(CornerRadius::ZERO)
            .inner_margin(egui::Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(self.t("store_owned_title")).font(title_font()));
                ui.add(egui::Label::new(RichText::new(self.t("store_owned_note")).font(desc()).color(c::SUB)).wrap());
                ui.add_space(6.0);
                let resp = ui.add_sized(
                    vec2(ui.available_width(), 32.0),
                    egui::TextEdit::singleline(&mut store_owned)
                        .hint_text(self.t("store_owned_hint"))
                        .font(body())
                        .align(Align2::LEFT_CENTER)
                        .margin(vec2(10.0, 6.0)),
                );
                store_focused = resp.has_focus();
            });
        seek(ui, self.t("store_owned_title"), owned.response.rect, false);
        ui.add_space(4.0);
        self.s.set("store_owned", if store_focused { store_owned.as_str() } else { store_owned.trim() });
    }
}
