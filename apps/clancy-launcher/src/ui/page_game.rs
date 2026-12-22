//! The Game page.

use super::*;

impl App {
    pub(super) fn page_game(&mut self, ui: &mut egui::Ui) {
        if let Check::New(r) = &self.check {
            let mut title = fmt(self.t("home_upd"), &[&r.version_text()]);
            if r.is_test() {
                title = format!("{title} ({})", self.t("upd_tests"));
            }
            let b = fmt(self.t("b_update"), &[&r.version_text()]);
            let url = r.notes_url();
            let (mut go, mut notes) = (false, false);
            card(ui, &title, self.t("home_upd_note"), self.task.is_none(), |ui| {
                go = button(ui, &b, false, 120.0, 32.0).clicked();
                notes = button(ui, self.t("b_notes"), false, 120.0, 32.0).clicked();
            });
            if notes {
                paths::open(&url);
            }
            if go {
                self.on_update();
            }
        }
        // A driver of the card older than half a year: said, with the maker's page, until the
        // player dismisses it for that driver (a laptop maker's driver may be all there is).
        if let Some(d) = self.hw.as_ref().and_then(|h| h.driver.clone())
            && d.age_days() > system::DRIVER_OLD_DAYS
            && self.s.get("driver_dismissed") != d.version
        {
            let note = fmt(self.t("drv_old_note"), &[&d.month_year(), &d.version]);
            let (mut open, mut dismiss) = (false, false);
            card(ui, self.t("drv_old"), &note, true, |ui| {
                open = button(ui, self.t("b_driver"), false, 120.0, 32.0).clicked();
                dismiss = button(ui, self.t("b_driver_dismiss"), false, 120.0, 32.0).clicked();
            });
            if open {
                paths::open(d.page);
            }
            if dismiss {
                self.s.set("driver_dismissed", d.version.as_str());
            }
        }
        // Windows holding the PC below its speed (battery saver, the battery, a saving plan or
        // power mode): said while it lasts, read again every few seconds.
        if self.power.0.is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(5)) {
            self.power = (Some(std::time::Instant::now()), system::power_limit());
        }
        if let Some(why) = self.power.1 {
            banner(ui, &fmt(self.t("power_note"), &[self.t(why)]), true);
        }
        // RivaTuner's overlay running while OptiScaler (its dxgi.dll beside clancy.exe) can make
        // frames: a player's game stopped at every present of the generated frames. Read again
        // every few seconds.
        if self.rtss.0.is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(5)) {
            let optiscaler = self.root.layer.as_ref().is_some_and(|l| l.bin.join("dxgi.dll").is_file());
            self.rtss = (Some(std::time::Instant::now()), optiscaler && paths::rtss_running());
        }
        if self.rtss.1 {
            banner(ui, self.t("rtss_note"), true);
        }
        head(ui, self.t("grp_game"), true);
        // The game folder: a field and Browse.
        let mut dir = self.s.get("game_dir").to_owned();
        let mut browse = false;
        let folder = egui::Frame::new().inner_margin(egui::Margin::symmetric(2, 13)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(self.t("game_folder")).font(title_font()));
            ui.label(RichText::new(self.t("browse_desc")).font(desc()).color(c::SUB));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let bw = ui.fonts_mut(|f| f.layout_no_wrap(self.t("browse").to_owned(), body(), c::TEXT).size().x) + 36.0;
                ui.add_sized(vec2(ui.available_width() - bw - 10.0, 32.0), egui::TextEdit::singleline(&mut dir).font(body()).align(Align2::LEFT_CENTER).margin(vec2(10.0, 6.0)));
                browse = button(ui, self.t("browse"), false, bw, 32.0).clicked();
            });
        });
        ui.painter().hline(folder.response.rect.x_range(), folder.response.rect.bottom() + 0.5, Stroke::new(1.0, c::LINE));
        ui.add_space(1.0);
        if browse && self.folder_rx.is_none() {
            let (tx, rx) = channel();
            let (title, start) = (self.t("browse_desc"), dir.clone());
            std::thread::spawn(move || {
                let _ = tx.send(paths::pick_folder(title, &start, false));
            });
            self.folder_rx = Some((rx, "game_dir"));
        }
        self.s.set("game_dir", dir.trim_end_matches('\\'));
        // The suggestion for this PC.
        let note = match &self.hw {
            Some(hw) => {
                let pc = fmt(
                    self.t("reco_note"),
                    &[&hw.gpu, &format!("{:.0}", hw.vram_gb), &hw.screen_w.to_string(), &hw.screen_h.to_string(), &hw.hz.to_string(), &format!("{:.0}", hw.ram_gb)],
                );
                // The processor and the crowd and traffic suggested for it, always in sight.
                match system::population_for(hw) {
                    Some(part) => format!("{pc}\n{}", fmt(self.t("reco_cpu"), &[&system::cpu_short(&hw.cpu), &hw.threads.to_string(), part])),
                    None => pc,
                }
            }
            None => self.t("reco_wait").to_owned(),
        };
        let mut reco = false;
        let has_hw = self.hw.is_some();
        card(ui, self.t("reco"), &note, true, |ui| {
            ui.add_enabled_ui(has_hw, |ui| reco = button(ui, self.t("b_reco"), false, 120.0, 32.0).clicked());
        });
        if reco {
            self.recommend(false, false);
        }
        self.picker_card(ui, "console", "console", "console_note", true);
        self.picker_card(ui, "language", "game_language", "game_language_note", true);
        self.picker_card(ui, "prompts", "prompts", "prompts_note", true);
        self.toggle_card(ui, "skip_intro", "skip_intro", "skip_intro_note", true);
        head(ui, self.t("grp_status"), false);
        self.status(ui);
    }

    pub(super) fn status(&mut self, ui: &mut egui::Ui) {
        let layer = self.root.layer.clone();
        let l = layer.as_ref();
        // The cache's size, measured on a thread of its own (`cachesize`, as on Support): a large
        // cache on a slow disk held the window here.
        let cache_mb = self.cache_sizes.as_ref().map(|z| z.total_mb);
        #[derive(Clone, Copy, PartialEq)]
        enum Dot {
            Good,
            Warn,
            Bad,
        }
        let mut rows: Vec<(&str, Dot, String, String, Option<deps::Set>)> = Vec::new();
        let found = self.t("found").to_owned();
        match l {
            Some(layer) => rows.push(("st_layer", Dot::Good, found.clone(), layer.exe.display().to_string(), None)),
            None => rows.push(("st_layer", Dot::Bad, self.t("not_found").to_owned(), String::new(), None)),
        }
        // A card without mesh shaders and barycentrics cannot run the game (1.8.7).
        // OptiScaler made the card pass for another (1.9): Windows' own name is used.
        if let Some(hw) = self.hw.as_ref()
            && let Some(said) = &hw.spoofed
        {
            rows.push(("st_gpu", Dot::Warn, self.t("gpu_spoofed").to_owned(), fmt(self.t("m_gpu_spoofed"), &[said, &hw.gpu]), None));
        }
        if let Some(hw) = self.hw.as_ref().filter(|h| h.unsupported) {
            rows.push(("st_gpu", Dot::Bad, self.t("gpu_unsupported").to_owned(), fmt(self.t(hw.unsupported_key()), &[&hw.gpu, &hw.refusal_detail()]), None));
        }
        if play::has_agility(l) {
            rows.push(("st_agility", Dot::Good, found.clone(), l.map(|l| l.bin.join("D3D12").join("D3D12Core.dll").display().to_string()).unwrap_or_default(), None));
        } else {
            rows.push(("st_agility", Dot::Bad, self.t("agility_missing").to_owned(), String::new(), Some(deps::Set::Agility)));
        }
        if play::has_fsr(l) {
            rows.push(("st_fsr", Dot::Good, found.clone(), l.map(|l| l.bin.join("fsr").display().to_string()).unwrap_or_default(), None));
        } else {
            rows.push(("st_fsr", Dot::Warn, self.t("fsr_missing").to_owned(), String::new(), Some(deps::Set::Fsr)));
        }
        if self.has_nvidia {
            if play::has_dlss_all(l) {
                rows.push(("st_dlss", Dot::Good, found.clone(), l.map(|l| l.bin.join("dlss").display().to_string()).unwrap_or_default(), None));
            } else if play::has_dlss(l) {
                // A folder from before 1.9: upscaling here, Ray Reconstruction not.
                rows.push(("st_dlss", Dot::Warn, self.t("dlss_no_rr").to_owned(), String::new(), Some(deps::Set::Dlss)));
            } else {
                rows.push(("st_dlss", Dot::Warn, self.t("dlss_missing").to_owned(), String::new(), Some(deps::Set::Dlss)));
            }
        }
        if play::has_xess(l) {
            rows.push(("st_xess", Dot::Good, found.clone(), l.map(|l| l.bin.join("xess").display().to_string()).unwrap_or_default(), None));
        } else {
            rows.push(("st_xess", Dot::Warn, self.t("xess_missing").to_owned(), String::new(), Some(deps::Set::Xess)));
        }
        // Streamline: NVIDIA cards only (DLSS frame generation's other backend, OptiScaler's way in).
        if self.has_nvidia {
            if play::has_streamline(l) {
                rows.push(("st_streamline", Dot::Good, found.clone(), l.map(|l| l.bin.join("streamline").display().to_string()).unwrap_or_default(), None));
            } else {
                rows.push(("st_streamline", Dot::Warn, self.t("streamline_missing").to_owned(), String::new(), Some(deps::Set::Streamline)));
            }
        }
        if self.s.on("sdl_pads") {
            if play::has_sdl(l) {
                rows.push(("st_sdl", Dot::Good, found.clone(), l.map(|l| l.bin.join("sdl").display().to_string()).unwrap_or_default(), None));
            } else {
                rows.push(("st_sdl", Dot::Warn, self.t("sdl_missing").to_owned(), String::new(), Some(deps::Set::Sdl)));
            }
        }
        // Resizable BAR: the game's buffers written straight into the card's memory (1.7.1);
        // without it each frame takes longer to prepare.
        // Off in use but on in the card (or unknown): this Windows or driver gives no way to map
        // it, not the BIOS (1.7.5: the card was said off when it was on).
        match self.hw.as_ref().map(|h| (h.rebar, h.bar)) {
            // A card with no Resizable BAR at all: nothing to turn on, said plainly.
            _ if self.hw.as_ref().is_some_and(|h| h.bar_none) => {
                rows.push(("st_rebar", Dot::Warn, self.t("rebar_none").to_owned(), self.t("rebar_none_tip").to_owned(), None))
            }
            Some((Some(true), _)) => rows.push(("st_rebar", Dot::Good, self.t("rebar_on").to_owned(), self.t("rebar_tip").to_owned(), None)),
            Some((Some(false), Some(false))) => rows.push(("st_rebar", Dot::Warn, self.t("rebar_off").to_owned(), self.t("rebar_tip").to_owned(), None)),
            Some((Some(false), _)) => rows.push(("st_rebar", Dot::Warn, self.t("rebar_unused").to_owned(), self.t("rebar_unused_tip").to_owned(), None)),
            _ => {}
        }
        if let Some(d) = self.hw.as_ref().and_then(|h| h.driver.clone()) {
            let old = d.age_days() > system::DRIVER_OLD_DAYS;
            let text = fmt(self.t(if old { "drv_state_old" } else { "drv_state" }), &[&d.month_year(), &d.version]);
            rows.push(("st_driver", if old { Dot::Warn } else { Dot::Good }, text, d.page.to_owned(), None));
        }
        let dir = self.s.get("game_dir").trim().to_owned();
        let game = match self.game_state() {
            GameExe::Ok => (Dot::Good, self.t("game_ok").to_owned()),
            GameExe::Empty(n) => (Dot::Bad, fmt(self.t("game_empty"), &[&paths::format_bytes(n)])),
            GameExe::Cloud => (Dot::Bad, self.t("game_cloud").to_owned()),
            GameExe::Missing => (Dot::Bad, if dir.is_empty() { self.t("game_none") } else { self.t("game_wrong") }.to_owned()),
        };
        rows.push(("st_game", game.0, game.1, dir, None));
        match (l, cache_mb) {
            (Some(layer), Some(mb)) => rows.push((
                "st_cache",
                Dot::Good,
                if mb == 0 { self.t("cache_empty").to_owned() } else { fmt(self.t("cache_mb"), &[&mb.to_string()]) },
                paths::cache_dir(&layer.home, self.s.get("cache_dir")).display().to_string(),
                None,
            )),
            (Some(_), None) => rows.push(("st_cache", Dot::Good, self.t("cache_measuring").to_owned(), String::new(), None)),
            _ => rows.push(("st_cache", Dot::Bad, "-".to_owned(), String::new(), None)),
        }
        let pt = self.playtime.snapshot(std::time::Instant::now());
        let pt_val = match pt.session_secs {
            Some(sess) => fmt(self.t("playtime_live"), &[&crate::playtime::format_session(sess), &crate::playtime::format_total(pt.total_secs)]),
            None => crate::playtime::format_total(pt.total_secs),
        };
        rows.push(("playtime_row", Dot::Good, pt_val, self.t("playtime_tip").to_owned(), None));
        let busy = self.task.is_some();
        let mut get: Option<deps::Set> = None;
        egui::Frame::new().fill(c::CARD).corner_radius(CornerRadius::ZERO).inner_margin(egui::Margin::symmetric(16, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let name_w = rows.iter().map(|r| ui.fonts_mut(|f| f.layout_no_wrap(self.t(r.0).to_owned(), body(), c::TEXT).size().x)).fold(0.0, f32::max) + 24.0;
            for (key, dot, value, tip, set) in &rows {
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    let (r, _) = ui.allocate_exact_size(vec2(14.0, 28.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 5.0, match dot {
                        Dot::Good => c::GOOD,
                        Dot::Warn => c::WARN,
                        Dot::Bad => c::BAD,
                    });
                    let w = name_w.min(ui.available_width() * 0.45);
                    ui.allocate_ui_with_layout(vec2(w, 28.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_min_width(w);
                        ui.add(egui::Label::new(RichText::new(self.t(key)).font(body())).truncate());
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(set) = set {
                            let url = match set {
                                deps::Set::Agility => paths::AGILITY_PAGE,
                                deps::Set::Fsr => paths::FSR_PAGE,
                                deps::Set::Dlss | deps::Set::DlssOlder(_) => paths::DLSS_PAGE,
                                deps::Set::Xess => paths::XESS_PAGE,
                                deps::Set::Sdl => paths::SDL_PAGE,
                                deps::Set::Streamline => paths::STREAMLINE_PAGE,
                            };
                            let r = ui.add_enabled_ui(!busy && self.root.layer.is_some(), |ui| button(ui, self.t("get_it"), false, 60.0, 26.0)).inner;
                            if r.on_hover_text(format!("{}\n{url}", self.t("get_it_tip"))).clicked() {
                                get = Some(*set);
                            }
                        }
                        let resp = ui.add(egui::Label::new(RichText::new(value).font(body()).color(c::SUB)).truncate());
                        if !tip.is_empty() {
                            resp.on_hover_text(tip);
                        }
                    });
                });
            }
        });
        ui.add_space(4.0);
        if let Some(task) = &self.task
            && let Work::Deps(_) = task.work
        {
            let p = task.progress.lock().map(|p| p.clone()).unwrap_or_default();
            banner(ui, &format!("… {p}"), false);
        }
        if let Some(set) = get {
            self.start_task(Work::Deps(vec![set]));
        }
    }

}
