//! The Performance page: the shader caches and the preparation of the shaders, how they are compiled,
//! the game's priority, and the measures of a game.

use super::*;

impl App {
    pub(super) fn page_performance(&mut self, ui: &mut egui::Ui) {
        let bench = self.has_cap(caps::BENCHMARK);
        self.bench_group(ui);
        self.cache_group(ui, !bench);
        head(ui, self.t("grp_pipelines"), false);
        // A standing word, not a state: under the heading as a note (D3).
        self.foot(ui, "adv_show_note");
        // Off and greyed out on a card under 10 GB or a PC of 32 GB or less (`holds_few_pipelines`).
        let small = self.hw.as_ref().is_some_and(system::holds_few_pipelines);
        if small {
            self.s.set("pipelines_all", "off");
        }
        // Not for this card: one line saying why.
        if self.native_wanted() {
            self.toggle_card(ui, "native_prewarm", "native_prewarm", "native_prewarm_note", true);
        } else if small {
            let card = self.hw.as_ref().is_some_and(system::under_10_gb);
            na_row(ui, self.t("all_pipes"), self.t(if card { "all_pipes_small" } else { "all_pipes_ram" }));
        } else {
            self.toggle_card(ui, "pipelines_all", "all_pipes", "all_pipes_note", true);
        }
        if !self.not_in_native(ui, "wait") {
            self.picker_card(ui, "pipeline_wait", "wait", "wait_note", true);
        }
        // The most threads that compile shaders (the game's and Prepare shaders'), where clancy.exe
        // takes it (`CLANCY_SHADER_THREADS`).
        if self.has_cap(caps::SHADER_THREADS) {
            self.picker_card(ui, "shader_threads", "shader_threads", "shader_threads_note", true);
        }
        head(ui, self.t("grp_cpu"), false);
        self.toggle_card(ui, "priority", "prio", "prio_note", true);
        if !self.not_in_native(ui, "mmcss") {
            self.toggle_card(ui, "mmcss", "mmcss", "mmcss_note", true);
        }
        head(ui, self.t("grp_debug"), false);
        self.toggle_card(ui, "perf_panel", "perf", "perf_note", true);
        if !self.not_in_native(ui, "metrics") {
            self.toggle_card(ui, "metrics", "metrics", "metrics_note", true);
        }
    }

    /// A row of the normal engine's alone: with the native one chosen, a line says so in its place, and what was chosen stays saved.
    pub(super) fn not_in_native(&self, ui: &mut egui::Ui, title: &str) -> bool {
        let native = self.native_wanted();
        if native {
            na_row(ui, self.t(title), self.t("eng_row_na"));
        }
        native
    }

    /// The shader caches: Clancy's (this version's and the old ones'), the driver's, the preparation
    /// of the shaders and the cache's folder.
    fn cache_group(&mut self, ui: &mut egui::Ui, first: bool) {
        head(ui, self.t("grp_cache"), first);
        let bw = self.buttons_w(ui, &["b_clear", "b_clear_old", "b_prepare", "browse", "b_default"]);
        let mut act = "";
        let comma = self.comma();
        let sizes = self.cache_sizes.clone();
        let note = match &sizes {
            None => self.t("cache_measuring").to_owned(),
            Some(z) => fmt(self.t("t_cache_sizes"), &[&cachesize::gb(z.total_mb, comma), &cachesize::gb(z.total_mb.saturating_sub(z.old_mb), comma), &cachesize::gb(z.old_mb, comma)]),
        };
        card(ui, self.t("t_cache"), &format!("{note}. {}", self.t("t_cache_note")), true, |ui| {
            if button(ui, self.t("b_clear"), false, bw, 32.0).clicked() {
                act = "cache";
            }
            let old = sizes.as_ref().is_some_and(|z| !z.old.is_empty());
            if ui.add_enabled_ui(old, |ui| button(ui, self.t("b_clear_old"), false, bw, 32.0)).inner.clicked() {
                act = "cache_old";
            }
        });
        if let Some(z) = &sizes
            && !z.drivers.is_empty()
        {
            // Those under 100 MB are not named (they are emptied with the others).
            let big: Vec<_> = z.drivers.iter().filter(|(_, _, mb)| *mb >= 100).collect();
            let shown = if big.is_empty() { z.drivers.iter().collect() } else { big };
            let list = shown.iter().map(|(name, _, mb)| format!("{name} {} GB", cachesize::gb(*mb, comma))).collect::<Vec<_>>().join(" · ");
            let note = format!("{list}. {}", self.t("t_driver_cache_note"));
            card_help(ui, self.t("t_driver_cache"), Help { note: &note, more: self.more_of("t_driver_cache_note"), link: None }, None, |ui| {
                if button(ui, self.t("b_clear"), false, bw, 32.0).clicked() {
                    act = "driver_cache";
                }
            });
        }
        // Show a working "Stop compiling" button while shaders/pipelines are compiling.
        let preparing = self.preparing.as_ref().map(|p| self.prepare_words(p).0);
        if let Some(text) = &preparing {
            let note = format!("{}\n{text}", self.t("t_prepare_note"));
            card_help(ui, self.t("t_prepare"), Help { note: &note, more: self.more_of("t_prepare_note"), link: None }, None, |ui| {
                if button(ui, self.t("b_stop_compile"), false, bw, 32.0).on_hover_text(self.t("stop_compile_tip")).clicked() {
                    act = "stop_prepare";
                }
            });
        } else {
            let why = self.task.is_some().then(|| Why { text: self.t("why_busy"), fix: None });
            card_help(ui, self.t("t_prepare"), self.help_of("t_prepare_note", None), why, |ui| {
                if button(ui, self.t("b_prepare"), false, bw, 32.0).clicked() {
                    act = "prepare";
                }
            });
        }
        // PLAY preparing them first after an update or another driver (it asks the first time).
        self.toggle_card(ui, "prepare_auto", "prepare_auto", "prepare_auto_note", true);
        self.cache_folder_card(ui, bw);
        match act {
            "cache_old" => {
                if let Some(z) = &self.cache_sizes {
                    let ask = fmt(self.t("m_cache_old_ask"), &[&cachesize::gb(z.old_mb, self.comma())]);
                    self.ask_verb(ask, "b_delete_now", Then::RemoveOld(z.old.clone()));
                }
            }
            "driver_cache" => {
                if let Some(z) = &self.cache_sizes {
                    let total: u64 = z.drivers.iter().map(|(_, _, mb)| mb).sum();
                    let ask = fmt(self.t("m_driver_ask"), &[&cachesize::gb(total, self.comma())]);
                    self.ask_verb(ask, "b_clear_now", Then::ClearDriver(z.drivers.iter().map(|(_, d, _)| d.clone()).collect()));
                }
            }
            "cache" => {
                if let Some(l) = self.root.layer.clone() {
                    if self.game_running_here() {
                        self.say(self.t("m_close_game"), Kind::Warning);
                    } else {
                        let dir = paths::cache_dir(&l.home, self.s.get("cache_dir"));
                        // The size measured in the background (`cachesize`), not counted again here.
                        let mb = self.cache_sizes.as_ref().map_or_else(|| "?".to_owned(), |z| z.total_mb.to_string());
                        let ask = fmt(self.t("m_clear"), &[&mb]);
                        self.ask_verb(ask, "b_delete_now", Then::ClearCache(dir));
                    }
                } else {
                    self.say(self.t("m_no_layer"), Kind::Warning);
                }
            }
            "prepare" => self.prepare_shaders(),
            "stop_prepare" => self.cancel_prepare(),
            _ => {}
        }
    }

    /// Where the shader cache lives: Clancy's own `cache` folder by default, or one chosen (another
    /// drive with room, a faster one). Typed or picked; Default goes back to Clancy's folder.
    pub(super) fn cache_folder_card(&mut self, ui: &mut egui::Ui, bw: f32) {
        let Some(layer) = self.root.layer.clone() else { return };
        let mut dir = paths::cache_dir(&layer.home, self.s.get("cache_dir")).display().to_string();
        let (mut browse, mut default, mut typed) = (false, false, None);
        let folder_row = egui::Frame::new().fill(c::CARD).corner_radius(CornerRadius::ZERO).inner_margin(egui::Margin::symmetric(16, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            title_line(ui, RichText::new(self.t("cache_folder")).font(title_font()), self.more_of("cache_folder_note"));
            ui.add(egui::Label::new(RichText::new(self.t("cache_folder_note")).font(desc()).color(c::SUB)).wrap());
            ui.add_space(6.0);
            let (edit, clicked) = field_with_buttons(ui, &mut dir, &[self.t("browse"), self.t("b_default")], bw);
            browse = clicked == Some(0);
            default = clicked == Some(1);
            // A typed folder counts when the field is left: no moving, as a typed path may be
            // half written.
            if edit.lost_focus() && !dir.trim().is_empty() {
                typed = Some(PathBuf::from(dir.trim().trim_end_matches('\\')));
            }
        });
        seek(ui, self.t("cache_folder"), folder_row.response.rect, false);
        ui.add_space(4.0);
        if let Some(t) = typed
            && t != paths::cache_dir(&layer.home, self.s.get("cache_dir"))
        {
            self.cache_folder_chosen(t);
        }
        if browse && !self.picking() {
            let (tx, rx) = channel();
            let (title, start) = (self.t("cache_folder_note").to_owned(), dir.clone());
            std::thread::spawn(move || {
                let _ = tx.send(paths::pick_folder(&title, &start, true));
            });
            self.folder_rx = Some((rx, "cache_dir"));
        }
        if default {
            self.cache_folder_chosen(layer.home.join("cache"));
        }
    }

    /// A new folder for the shader cache: kept, and what the old one holds offered to move there
    /// (a cache left behind means every shader compiled again).
    pub(super) fn cache_folder_chosen(&mut self, to: PathBuf) {
        let Some(layer) = self.root.layer.clone() else { return };
        let from = paths::cache_dir(&layer.home, self.s.get("cache_dir"));
        if paths::nested(&from, &to) && from != to {
            self.say(self.t("m_cache_nested"), Kind::Warning);
            return;
        }
        if to == layer.home.join("cache") {
            self.s.set("cache_dir", "");
        } else {
            self.s.set("cache_dir", to.display().to_string().trim_end_matches('\\'));
        }
        self.cache_sizes = None;
        let mb = paths::folder_mb(&from);
        if from != to && mb > 0 {
            let ask = fmt(self.t("m_cache_move"), &[&mb.to_string(), &to.display().to_string()]);
            self.ask(ask, Kind::Question, Then::MoveCache(from, to));
        }
    }
}
