//! The Tools page.

use super::*;

impl App {
    /// Highlighted current version and update check at the top of Support.
    pub(super) fn update_highlight(&mut self, ui: &mut egui::Ui) {
        head(ui, self.t("grp_update"), true);
        ui.add_space(4.0);
        let (dot_color, status_text) = match &self.check {
            Check::Idle => (c::SUB, fmt(self.t("upd_current"), &[&self.root.version])),
            Check::Checking(_) => (c::SUB, self.t("upd_checking").to_owned()),
            Check::Latest => (c::GOOD, self.t("upd_latest").to_owned()),
            Check::New(r) => (c::ACCENT, fmt(self.t("upd_new"), &[&r.version_text()])),
            Check::Failed(e) => (c::WARN, fmt(self.t("upd_failed"), &[e])),
            Check::Dev => (c::SUB, self.t("upd_dev").to_owned()),
        };
        let upd_label = match &self.check {
            Check::New(r) => fmt(self.t("b_update"), &[&r.version_text()]),
            _ => self.t("b_check").to_owned(),
        };
        let can = !matches!(self.check, Check::Dev | Check::Checking(_)) && self.task.is_none();
        let has_new = matches!(self.check, Check::New(_));
        let notes_url = match &self.check {
            Check::New(r) => Some(r.notes_url()),
            _ => None,
        };
        let mut do_update = false;
        let width = ui.available_width();
        let top = ui.cursor().top();
        let back = ui.painter().add(egui::Shape::Noop);
        let inner = egui::Frame::new()
            .inner_margin(egui::Margin { left: 20, right: 16, top: 16, bottom: 16 })
            .show(ui, |ui| {
                ui.set_width((width - 36.0).max(0.0));
                egui::Sides::new().shrink_left().spacing(20.0).show(
                    ui,
                    |ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.label(RichText::new(format!("v{}", self.root.version)).font(cond(22.0)).color(c::TEXT));
                            ui.horizontal_wrapped(|ui| {
                                let (dot, _) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
                                ui.painter().circle_filled(dot.center(), 4.0, dot_color);
                                ui.add(egui::Label::new(RichText::new(&status_text).font(desc()).color(if has_new { c::ACCENT } else { c::SUB })).wrap());
                            });
                        });
                    },
                    |ui| {
                        ui.horizontal(|ui| {
                            if let Some(url) = &notes_url
                                && button(ui, self.t("b_notes"), false, 0.0, 34.0).clicked()
                            {
                                paths::open(url);
                            }
                            ui.add_enabled_ui(can, |ui| {
                                if button(ui, &upd_label, true, 0.0, 34.0).clicked() {
                                    do_update = true;
                                }
                            });
                        });
                    },
                );
            });
        let rect = Rect::from_min_max(pos2(ui.min_rect().left(), top), pos2(ui.min_rect().left() + width, inner.response.rect.bottom()));
        let shapes = vec![
            egui::Shape::rect_filled(rect, CornerRadius::same(8), c::CARD),
            egui::Shape::rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, if has_new { c::ACCENT } else { c::CARD_LINE }), StrokeKind::Inside),
            egui::Shape::rect_filled(Rect::from_min_size(rect.left_top(), vec2(3.0, rect.height())), CornerRadius::ZERO, c::ACCENT),
        ];
        ui.painter().set(back, egui::Shape::Vec(shapes));
        ui.add_space(4.0);
        // The test channel: test builds (pre-releases) offered as updates too; check again when it changes.
        let tests_were = self.s.on("update_tests");
        self.toggle_card(ui, "update_tests", "upd_tests", "upd_tests_note", true);
        if tests_were != self.s.on("update_tests") && self.task.is_none() && !matches!(self.check, Check::Dev) {
            self.start_check();
        }
        if let Some(prev) = update::previous_backup(&self.root) {
            let mut rollback = false;
            card(ui, self.t("upd_rollback"), &fmt(self.t("upd_rollback_note"), &[&prev.version]), self.task.is_none(), |ui| {
                rollback = button(ui, &fmt(self.t("b_rollback"), &[&prev.version]), false, 0.0, 32.0).clicked();
            });
            if rollback {
                self.ask(fmt(self.t("m_rollback"), &[&prev.version, &self.root.version]), Kind::Question, Then::Rollback(prev.version));
            }
        }
        if let Some(task) = &self.task
            && matches!(task.work, Work::Update(_) | Work::Rollback(_))
        {
            let p = task.progress.lock().map(|p| p.clone()).unwrap_or_default();
            banner(ui, &format!("… {p}"), false);
        }
        if do_update {
            self.on_update();
        }
    }

    /// Windows' GPU timeout: how long a card may take before Windows resets it (the run then
    /// ends with a device removal), read from the registry; raised to 10 s, or back to Windows'
    /// own, by `clancy.exe tdr` run as Administrator.
    pub(super) fn tdr_card(&mut self, ui: &mut egui::Ui, bw: f32) {
        let now = *self.tdr.0.get_or_insert_with(paths::tdr_delay);
        let note = fmt(self.t("t_tdr_note"), &[&now.unwrap_or(2).to_string()]);
        let busy = self.tdr.1.is_some();
        let mut run: Option<&'static str> = None;
        card(ui, self.t("t_tdr"), &note, true, |ui| {
            ui.add_enabled_ui(!busy && now.is_none_or(|s| s < 10), |ui| {
                if button(ui, self.t("b_tdr_raise"), false, bw, 32.0).clicked() {
                    run = Some("tdr --delay 10");
                }
            });
            if now.is_some() {
                ui.add_enabled_ui(!busy, |ui| {
                    if button(ui, self.t("b_tdr_reset"), false, bw, 32.0).clicked() {
                        run = Some("tdr --reset");
                    }
                });
            }
        });
        if let (Some(args), Some(layer)) = (run, &self.root.layer) {
            let exe = layer.exe.clone();
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let _ = tx.send(paths::run_elevated(&exe, args));
            });
            self.tdr.1 = Some(rx);
        } else if run.is_some() {
            self.say(self.t("m_no_layer"), Kind::Warning);
        }
    }

    pub(super) fn page_tools(&mut self, ui: &mut egui::Ui) {
        let keys = ["b_open", "b_zip", "b_clear", "b_clear_old", "b_report", "b_reset", "b_check", "b_import", "b_tdr_raise", "b_tdr_reset", "b_donate", "donate_kofi", "b_pix_copy"];
        let bw = keys.iter().map(|k| ui.fonts_mut(|f| f.layout_no_wrap(self.t(k).to_owned(), body(), c::TEXT).size().x) + 36.0).fold(120.0, f32::max);
        let layer = self.root.layer.clone();
        // The game's last crash, with what to try for its kind and the report.
        if self.last_crash.as_ref().is_none_or(|(read, _)| read.elapsed() >= std::time::Duration::from_secs(3)) {
            self.last_crash = Some((std::time::Instant::now(), services::last_crash(layer.as_ref())));
        }
        let crash = self.last_crash.as_ref().and_then(|(_, crash)| crash.clone());
        if let Some(crash) = crash {
            head(ui, self.t("grp_crash"), false);
            let when = paths::local_time(crash.when);
            let mut what = crash.what.clone();
            if what.chars().count() > 160 {
                what = what.chars().take(160).collect::<String>() + "...";
            }
            let note = format!("{when}: {what}\n\n{}", self.t(services::crash_hint(&crash.what)));
            let mut report = false;
            card(ui, self.t("t_last_crash"), &note, true, |ui| {
                report = button(ui, self.t("b_report"), false, bw, 32.0).clicked();
            });
            if report {
                // What the log holds at the click, not what the page showed a moment ago.
                let crash = services::last_crash(layer.as_ref()).unwrap_or(crash);
                let when = paths::local_time(crash.when);
                self.report(&crash, &when);
            }
        }
        head(ui, self.t("grp_files"), false);
        self.toggle_card(ui, "save_backup", "save_backup", "save_backup_note", true);
        self.data_folder_card(ui, bw);
        self.toggle_card(ui, "memory_check", "mem_check", "mem_check_note", true);
        let mut act = "";
        card(ui, self.t("t_logs"), self.t("t_logs_note"), true, |ui| {
            if button(ui, self.t("b_open"), false, bw, 32.0).clicked() {
                act = "logs";
            }
        });
        card(ui, self.t("t_zip"), self.t("t_zip_note"), true, |ui| {
            if button(ui, self.t("b_zip"), false, bw, 32.0).clicked() {
                act = "zip";
            }
        });
        card(ui, self.t("t_saves"), self.t("t_saves_note"), true, |ui| {
            if button(ui, self.t("b_open"), false, bw, 32.0).clicked() {
                act = "saves";
            }
            if button(ui, self.t("b_import"), false, bw, 32.0).clicked() {
                act = "import";
            }
        });
        // The shader caches: Clancy's (this version's and the old ones'), the driver's, and the
        // preparation of the shaders.
        head(ui, self.t("grp_cache"), false);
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
            card(ui, self.t("t_driver_cache"), &format!("{list}. {}", self.t("t_driver_cache_note")), true, |ui| {
                if button(ui, self.t("b_clear"), false, bw, 32.0).clicked() {
                    act = "driver_cache";
                }
            });
        }
        let preparing = self.preparing.as_ref().map(|(_, began)| clock(began.elapsed()));
        card(ui, self.t("t_prepare"), self.t("t_prepare_note"), self.preparing.is_none() && self.task.is_none(), |ui| {
            if button(ui, self.t("b_prepare"), false, bw, 32.0).clicked() {
                act = "prepare";
            }
        });
        if let Some(took) = preparing {
            banner(ui, &fmt(self.t("m_preparing"), &[&took]), false);
        }
        self.cache_folder_card(ui, bw);
        self.tdr_card(ui, bw);
        head(ui, self.t("grp_launcher"), false);
        self.toggle_card(ui, "close_on_play", "close_on_play", "", true);
        card(ui, self.t("t_reset"), self.t("t_reset_note"), true, |ui| {
            if button(ui, self.t("b_reset"), false, bw, 32.0).clicked() {
                act = "reset";
            }
        });
        card(ui, self.t("t_page"), self.t("t_page_note"), true, |ui| {
            if button(ui, self.t("b_open"), false, bw, 32.0).clicked() {
                act = "page";
            }
        });
        card(ui, self.t("t_donate"), self.t("t_donate_note"), true, |ui| {
            // The controls run from the right edge: PIX's page, the PIX code, then Ko-fi's.
            if button(ui, self.t("b_donate"), false, bw, 32.0).on_hover_text(self.t("donate_tip")).clicked() {
                act = "donate";
            }
            if button(ui, self.t("b_pix_copy"), false, bw, 32.0).clicked() {
                act = "pix";
            }
            if button(ui, self.t("donate_kofi"), false, bw, 32.0).on_hover_text(self.t("donate_kofi_tip")).clicked() {
                act = "kofi";
            }
        });
        if matches!(act, "logs" | "saves" | "import" | "zip" | "cache") && layer.is_none() {
            self.say(self.t("m_no_layer"), Kind::Warning);
            return;
        }
        match act {
            "logs" | "saves" => {
                if let Some(l) = layer {
                    let d = l.home.join(if act == "logs" { "logs" } else { "data" });
                    let _ = std::fs::create_dir_all(&d);
                    paths::open(&d.display().to_string());
                }
            }
            "zip" => {
                if let Some(l) = layer
                    && services::log_zip(&l).is_none()
                {
                    self.say(self.t("m_no_zip"), Kind::Warning);
                }
            }
            "cache_old" => {
                if let Some(z) = &self.cache_sizes {
                    let ask = fmt(self.t("m_cache_old_ask"), &[&cachesize::gb(z.old_mb, self.comma())]);
                    self.ask(ask, Kind::Question, Then::RemoveOld(z.old.clone()));
                }
            }
            "driver_cache" => {
                if let Some(z) = &self.cache_sizes {
                    let total: u64 = z.drivers.iter().map(|(_, _, mb)| mb).sum();
                    let ask = fmt(self.t("m_driver_ask"), &[&cachesize::gb(total, self.comma())]);
                    self.ask(ask, Kind::Question, Then::ClearDriver(z.drivers.iter().map(|(_, d, _)| d.clone()).collect()));
                }
            }
            "cache" => {
                if let Some(l) = layer {
                    if paths::game_running() {
                        self.say(self.t("m_close_game"), Kind::Warning);
                    } else {
                        let dir = paths::cache_dir(&l.home, self.s.get("cache_dir"));
                        // The size measured in the background (`cachesize`), not counted again here.
                        let mb = self.cache_sizes.as_ref().map_or_else(|| "?".to_owned(), |z| z.total_mb.to_string());
                        let ask = fmt(self.t("m_clear"), &[&mb]);
                        self.ask(ask, Kind::Question, Then::ClearCache(dir));
                    }
                }
            }
            "import" => {
                // A backup is the likeliest pick: the dialog opens on the backups folder.
                if paths::game_running() {
                    self.say(self.t("m_close_game"), Kind::Warning);
                } else if let Some((layer, _)) = self.title_data()
                    && self.folder_rx.is_none()
                {
                    let backups = layer.home.join("backups");
                    let start = if backups.is_dir() { backups } else { self.root.dir.clone() };
                    let (tx, rx) = channel();
                    let (title, start) = (self.t("import_pick").to_owned(), start.display().to_string());
                    std::thread::spawn(move || {
                        let _ = tx.send(paths::pick_folder(&title, &start, false));
                    });
                    self.folder_rx = Some((rx, "import"));
                }
            }
            "reset" => self.ask(self.t("m_reset"), Kind::Question, Then::Reset),
            "page" => paths::open(paths::REPO_URL),
            "donate" => paths::open(paths::DONATE_URL),
            "kofi" => paths::open(paths::KOFI_URL),
            "prepare" => self.prepare_shaders(),
            "pix" => {
                ui.ctx().copy_text(paths::PIX_CODE.to_owned());
                self.say(self.t("m_pix_copied"), Kind::Info);
            }
            _ => {}
        }
    }
}
