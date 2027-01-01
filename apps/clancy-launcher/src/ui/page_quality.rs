//! Graphics' profiles, its upscaling and its quality.

use super::*;

impl App {
    /// The profiles at the top of Graphics: the whole picture at once, light, balanced or high,
    /// or the recommendation for this PC; each lists its changes before they are applied.
    pub(super) fn profile_card(&mut self, ui: &mut egui::Ui) {
        let mut picked = None;
        let names = [self.t("prof_light"), self.t("prof_balanced"), self.t("prof_high"), self.t("prof_ps5pro"), self.t("prof_reco")];
        let last_id = ui.scope_id().with("profile_last_picked");
        let last = ui.ctx().data(|d| d.get_temp::<usize>(last_id));
        let active = self.active_profile(last);
        // The profile the settings are on, chosen in one set of choices under the words (five
        // do not fit the right column); a click lists its changes before they are applied.
        // Off, saying so, while the PC is being read.
        let why = self.hw.is_none().then(|| Why { text: self.t("reco_wait"), fix: None });
        card_below(ui, self.t("prof_title"), self.t("prof_note"), why, |ui| {
            picked = segments(ui, "profile", &names, active, ui.available_width());
        });
        if let Some(n) = picked {
            ui.ctx().data_mut(|d| d.insert_temp(last_id, n));
        }
        match picked {
            Some(0) => self.profile(system::Profile::Light),
            Some(1) => self.profile(system::Profile::Balanced),
            Some(2) => self.profile(system::Profile::High),
            Some(3) => self.profile(system::Profile::Ps5Pro),
            Some(_) => self.recommend(false, false),
            None => {}
        }
    }

    /// The profile button the settings are on now, launcher's and game's alike (0 light, 1
    /// balanced, 2 high, 3 PS5 Pro, 4 the recommendation): the one drawn red. Where several
    /// match, the last one clicked wins, else the most specific; none when the settings were
    /// changed by hand or only some of a profile's lines were applied.
    fn active_profile(&self, last: Option<usize>) -> Option<usize> {
        let hw = self.hw.as_ref()?;
        // No game folder chosen yet: the game's options are neither written nor read, so only
        // the launcher's own choices are compared.
        let text = self
            .root
            .layer
            .as_ref()
            .and_then(|l| options::Files::of(l, self.s.get("game_dir")))
            .map(|f| options::read_text(&f.settings));
        let game = |key: &str, default: &str| text.as_deref().and_then(|t| options::value_in(t, key)).unwrap_or_else(|| default.to_owned());
        let ours_ok = |ours: &[(&'static str, String)]| ours.iter().all(|(k, v)| same_choice(k, self.s.get(k), v));
        let game_ok = |list: &[(&'static str, String)]| {
            text.is_none() || list.iter().all(|(k, v)| {
                if *k == system::PS5_PRO_KEY {
                    system::PS5_PRO.iter().all(|(k, v)| game(k, "default") == *v)
                } else if system::back_to_default(k) {
                    // Under 10 GB (2.0): the title's own, which a file without the key means, or no
                    // more than its lowest level; never above it.
                    !system::may_exceed_default(k, &game(k, "default"))
                } else if *k == "motion_blur" {
                    game(k, "default") == *v
                } else if *k == "dlss_rr" {
                    game(k, "off") == *v
                } else {
                    game(k, if k.ends_with("_density") { "100%" } else { "1" }) == *v
                }
            })
        };
        let profiles = [system::Profile::Light, system::Profile::Balanced, system::Profile::High, system::Profile::Ps5Pro];
        let on = |n: usize| -> bool {
            if n == 4 {
                ours_ok(&system::recommendation(hw)) && game_ok(&system::recommendation_game(hw))
            } else {
                let (ours, gm) = system::profile(hw, profiles[n]);
                ours_ok(&ours) && game_ok(&gm)
            }
        };
        if let Some(n) = last.filter(|&n| n <= 4 && on(n)) {
            return Some(n);
        }
        [3, 2, 1, 0, 4].into_iter().find(|&n| on(n))
    }

    /// The upscaler at Performance (in the family now chosen) to offer where frame generation is on
    /// for a card under 10 GB and the upscaler is above Performance ([`system::spare_upscaler`]);
    /// `None` where the page has nothing to warn of, or the PC is not read yet.
    pub(super) fn spare_upscaler(&self) -> Option<String> {
        system::spare_upscaler(self.hw.as_ref()?, self.s.get("frame_generation"), self.s.get("upscaler"))
    }

    /// What the last game said of Intel's upscaler, as the page's line, and whether it is a warning:
    /// the sizes it ran at, or why it did not run (the game then upscaled with another). None
    /// before a game asked for it.
    fn xess_said(&mut self) -> Option<(String, bool)> {
        let layer = self.root.layer.clone()?;
        let log = crate::services::last_log(&layer);
        let changed = std::fs::metadata(&log).and_then(|m| m.modified()).ok();
        let stale = self.xess_seen.as_ref().is_none_or(|(read, at, _)| *at != changed && read.elapsed() >= std::time::Duration::from_secs(10));
        if stale {
            self.xess_seen = Some((std::time::Instant::now(), changed, crate::services::log_versions(&crate::services::play_log(&layer)).xess));
        }
        match self.xess_seen.as_ref()?.2.as_ref()? {
            crate::services::XessSeen::Ran { render, output, .. } => Some((fmt(self.t("xess_ran"), &[render, output]), false)),
            crate::services::XessSeen::Not(why) if why.contains("refused this card or driver") => Some((fmt(self.t("xess_refused"), &[&self.runtime_fallback()]), true)),
            crate::services::XessSeen::Not(why) => Some((fmt(self.t("xess_not_run"), &[why, &self.runtime_fallback()]), true)),
        }
    }

    /// What upscales where Intel's library is not here, as `play::menu_choices` falls back: DLSS on
    /// an NVIDIA card where it answers, else the game's own anti-aliasing; FSR on another card where
    /// its files are.
    fn makers_fallback(&self) -> String {
        let layer = self.root.layer.as_ref();
        let by = if self.has_nvidia { play::dlss_answers(layer, true).then_some("DLSS") } else { play::has_fsr(layer).then_some("FSR") };
        by.map_or_else(|| self.t("xess_own_aa").to_owned(), str::to_owned)
    }

    /// What upscaled where Intel's refused the card or did not load, as the runtime falls back, by the
    /// game's card (`hw.gpu`): FSR on an AMD card, DLSS on an NVIDIA RTX, each where its files are;
    /// else (an Intel card, a GTX) the game's own anti-aliasing.
    pub(super) fn runtime_fallback(&self) -> String {
        let layer = self.root.layer.as_ref();
        let gpu = self.hw.as_ref().map(|h| h.gpu.to_ascii_uppercase()).unwrap_or_default();
        let by = if gpu.contains("NVIDIA") && gpu.contains("RTX") {
            play::dlss_answers(layer, true).then_some("DLSS")
        } else if gpu.contains("AMD") || gpu.contains("RADEON") {
            play::has_fsr(layer).then_some("FSR")
        } else {
            None
        };
        by.map_or_else(|| self.t("xess_own_aa").to_owned(), str::to_owned)
    }

    /// Whether the layer runs the upscaler chosen, from what is in this folder ([`upscaler_runs`]).
    pub(super) fn upscaled(&self) -> bool {
        let layer = self.root.layer.as_ref();
        upscaler_runs(self.s.get("upscaler"), play::has_fsr(layer), play::has_dlss(layer), play::has_xess_sr(layer), self.has_nvidia)
    }

    /// What the page says of frame generation on a card under 10 GB ([`system::fg_warning`]):
    /// only where its row is on, as the layer turns frame generation off without an upscaler (FSR
    /// or DLSS here, and chosen); `None` where there is nothing to say, or the PC is not read yet.
    pub(super) fn fg_warning(&self) -> Option<system::FgWarning> {
        if !self.upscaled() {
            return None;
        }
        system::fg_warning(self.hw.as_ref()?, self.s.get("frame_generation"), self.s.get("upscaler"))
    }

    /// The warning's button: the upscaler at Performance, set as the picker sets it (the choices
    /// are saved at the end of the frame).
    pub(super) fn use_performance(&mut self) {
        if let Some(value) = self.spare_upscaler() {
            self.s.set("upscaler", value);
        }
    }

    /// The anti-aliasing, the upscaler and the frame generation.
    pub(super) fn upscaling(&mut self, ui: &mut egui::Ui) {
        let fsr = play::has_fsr(self.root.layer.as_ref());
        // The shortcuts take DLSS on an NVIDIA card that has it here (as the profiles and the
        // suggestion do), FSR elsewhere.
        let by = if self.has_nvidia && play::has_dlss(self.root.layer.as_ref()) { "dlss" } else { "fsr" };
        // The heading and the presets in one line where the heading keeps its whole width beside
        // them (measured the frame before), else the presets under it.
        let aa = self.t("grp_aa").to_owned();
        let heading = RichText::new(aa.to_uppercase()).font(cond(11.5)).color(c::SUB);
        let heading_w = text_width(ui, &aa.to_uppercase(), cond(11.5));
        let presets_id = ui.scope_id().with("aa presets");
        let beside = side_by_side(ui, presets_id, heading_w + SP_MD);
        let mut presets_w = 0.0;
        let mut presets = |ui: &mut egui::Ui| {
            presets_w = ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for (key, mode) in [("pre_fps", "performance"), ("pre_balanced", "quality"), ("pre_best", "native")] {
                    let value = format!("{by} {mode}");
                    let label = format!("v_{by}_{mode}");
                    let sel = self.s.get("upscaler") == value && (by == "dlss" || self.s.get("fsr_version") == "newest") && self.s.get("sharpening") == "default";
                    let r = ui.add_enabled_ui(fsr || by == "dlss", |ui| {
                        egui::Button::new(RichText::new(self.t(key)).font(head_font(10.0)).color(if sel { c::TEXT } else { c::SUB }))
                            .fill(c::FIELD)
                            .stroke(Stroke::new(if sel { 1.5 } else { 1.0 }, if sel { c::ACCENT } else { c::FIELD_LINE }))
                            .corner_radius(CornerRadius::same(5))
                            .min_size(vec2(60.0, 30.0))
                            .ui(ui)
                    });
                    if r.inner.on_hover_text(fmt(self.t("pre_tip"), &[self.t(&label)])).clicked() {
                        self.s.set("upscaler", &value);
                        if by == "fsr" {
                            self.s.set("fsr_version", "newest");
                        }
                        self.s.set("sharpening", "default");
                    }
                }
                ui.label(RichText::new(self.t("presets")).font(desc()).color(c::SUB));
                // What they took (the layout's own width is all the line's room).
                ui.min_rect().width()
            })
            .inner;
        };
        if beside {
            ui.horizontal(|ui| {
                let label = ui.label(heading);
                seek(ui, &aa, label.rect, true);
                presets(ui);
            });
        } else {
            let label = ui.label(heading);
            seek(ui, &aa, label.rect, true);
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 30.0), Layout::left_to_right(Align::Center), |ui| presets(ui));
        }
        note_side(ui, presets_id, presets_w);
        ui.add_space(4.0);
        self.picker_card(ui, "upscaler", "upscaler", "upscaler_note", true);
        // Intel's upscaler chosen (here, or by a profile brought in) without its library: offered,
        // its size said before anything is fetched (its library alone, from XeSS's package; the
        // frame generation's files are not taken).
        if self.s.get("upscaler").starts_with("xess ") && !play::has_xess_sr(self.root.layer.as_ref()) && self.root.layer.is_some() {
            let text = fmt(self.t("xess_lib_missing"), &[&self.makers_fallback()]);
            if self.task.is_some() {
                banner(ui, &text, true);
            } else if banner_action(ui, &text, true, Some(self.t("b_get_xess"))) {
                self.start_task(Work::Deps(vec![deps::Set::XessSr]));
            }
        }
        let uses_fsr = fsr && self.s.get("upscaler") != "game taa";
        // Clancy's upscaler at PLAY (`play::menu_choices`): DLSS where its DLL is here, else the
        // same mode by FSR; FSR where its DLLs are. Frame generation needs one of them: its inputs
        // come with the upscaler's dispatch. DLSS alone is enough (1.7.7: it asked for FSR).
        let dlss = play::has_dlss(self.root.layer.as_ref());
        let chosen = self.s.get("upscaler").to_owned();
        let upscaled = upscaler_runs(&chosen, fsr, dlss, play::has_xess_sr(self.root.layer.as_ref()), self.has_nvidia);
        // Each row that is off says why, with the download that mends it where one does.
        let fsr_off: Off = if uses_fsr {
            None
        } else if !fsr {
            Some(("why_no_fsr", Some(Fix::Get(deps::Set::Fsr))))
        } else {
            Some(("why_fsr_only", None))
        };
        // FSR's version: not on an NVIDIA card, where FSR is never used.
        if !self.has_nvidia {
            if !self.not_in_native(ui, "fsr_version") {
                self.picker_card_off(ui, "fsr_version", "fsr_version", "fsr_version_note", fsr_off);
            }
            self.fsr4_model(ui);
        }
        // The DLSS upscaler's version, where DLSS is here and asked for; an older one is fetched
        // when picked.
        if dlss {
            let was = self.s.get("dlss_version").to_owned();
            let dlss_off: Off = if !chosen.starts_with("dlss ") {
                Some(("why_dlss_only", None))
            } else if self.task.is_some() {
                Some(("why_busy", None))
            } else {
                None
            };
            self.picker_card_off(ui, "dlss_version", "dlss_version", "dlss_version_note", dlss_off);
            let now = self.s.get("dlss_version").to_owned();
            if now != was
                && let Some(n) = deps::DLSS_OLDER.iter().position(|(v, _)| *v == now)
                && play::dlss_older_dir(self.root.layer.as_ref(), &now).is_none()
                && self.task.is_none()
            {
                self.start_task(Work::Deps(vec![deps::Set::DlssOlder(n)]));
            }
        }
        // Sharpening and frame generation come with Clancy's upscaler: none in this folder (the
        // card's own one offered: DLSS on NVIDIA, FSR elsewhere), or the game's own chosen.
        let up_off: Off = if upscaled {
            None
        } else if !fsr && !dlss {
            Some(("why_no_upscaler", Some(Fix::Get(if self.has_nvidia { deps::Set::Dlss } else { deps::Set::Fsr }))))
        } else {
            Some(("why_upscaler_off", None))
        };
        self.picker_card_off(ui, "sharpening", "sharpening", "sharpening_note", up_off);
        self.picker_card_off(ui, "frame_generation", "framegen", "framegen_note", up_off);
        // DLSS frame generation's backend: Streamline only on an NVIDIA card with it fetched and
        // DLSS's frames asked for; otherwise the picker is off and Clancy's own is used.
        if self.has_nvidia {
            let usable = play::streamline_usable(&self.s, self.root.layer.as_ref());
            let off: Off = if usable {
                None
            } else if !play::has_streamline(self.root.layer.as_ref()) {
                Some(("why_no_streamline", Some(Fix::Get(deps::Set::Streamline))))
            } else {
                Some(("why_dlss_fg_only", None))
            };
            self.picker_card_off(ui, "fg_backend", "fg_backend", "fg_backend_note", off);
        }
        let up = self.s.get("upscaler").to_owned();
        if !fsr && !dlss {
            banner(ui, self.t("no_upscaler"), true);
        } else if !upscaled && up != "game taa" {
            banner(ui, self.t("no_fsr"), true);
        } else if up.starts_with("xess ")
            && let Some((text, warn)) = self.xess_said()
        {
            banner(ui, &text, warn);
        } else if up.ends_with(" native") && self.s.get("console") == "series-s" && play::native_stopped_as_series_s(self.root.layer.as_ref()) {
            // The game stopped at boot as Series S at native size: PLAY makes it quality.
            banner(ui, self.t("native_series_s"), true);
        } else if !up.ends_with(" native") && up != "game taa" {
            banner(ui, self.t("upscaling_note"), false);
        }
        // Frame generation on a card under 10 GB, whenever its row is on (2.0; the warning was for
        // cards of 8 GB or less before): its own frames take memory the card has little of (players'
        // 8 GB cards that lost the device were at or past their budget). With the upscaler above
        // Performance, a button sets its Performance, as the picker above does; at Performance or
        // lower the warning stands alone.
        match self.fg_warning() {
            Some(system::FgWarning::Spare(_)) => {
                if banner_action(ui, self.t("fg_few_gb"), true, Some(self.t("fg_few_gb_use"))) {
                    self.use_performance();
                }
            }
            Some(system::FgWarning::Plain) => banner(ui, self.t("fg_few_gb_low"), true),
            None => {}
        }
        // Off by default, each a little of the card's time (`play::environment`'s variables).
        self.toggle_card(ui, "anisotropy", "aniso", "aniso_note", true);
        // Only on an AMD card of 11 GB or more, where the layer gives it, or a card not known.
        if system::offers_amd_texture_distance(self.hw.as_ref()) {
            if !self.not_in_native(ui, "tex_distance") {
                self.toggle_card(ui, "amd_texture_distance", "tex_distance", "tex_distance_note", true);
            }
        }
    }

    /// The textures and the card's memory, and the ultra quality.
    pub(super) fn quality(&mut self, ui: &mut egui::Ui) {
        head(ui, self.t("grp_memory"), true);
        self.picker_card(ui, "texture_detail", "texture", "texture_note", true);
        self.picker_card(ui, "stream_budget", "budget", "budget_note", true);
        self.picker_card(ui, "texture_upgrades", "upgrades", "upgrades_note", true);
        head(ui, self.t("grp_ultra"), false);
        let was_ultra = self.s.on("quality_ultra");
        self.toggle_card(ui, "quality_ultra", "ultra", "ultra_note", true);
        if was_ultra
            && !self.s.on("quality_ultra")
            && let Some(layer) = &self.root.layer
            && let Err(e) = play::ultra_off(layer, self.s.get("game_dir"))
        {
            eprintln!("ultra quality not put back: {e}");
        }
        self.gi_after_ultra(ui);
    }

    /// The ray tracing's one choice of the launcher.
    pub(super) fn ray_tracing(&mut self, ui: &mut egui::Ui) {
        head(ui, self.t("grp_rt"), false);
        self.rays_row(ui);
        // A card the layer uses no micromaps on: the switch grey and off, saying why; what was
        // chosen stays saved. Not told without the Agility SDK, whose runtime reports the tier.
        if self.not_in_native(ui, "rt_omm") {
        } else if self.hw.as_ref().is_some_and(|h| h.omm == Some(false)) && play::has_agility(self.root.layer.as_ref()) {
            na_row(ui, self.t("rt_omm"), self.t("rt_omm_no"));
        } else {
            self.toggle_card(ui, "rt_omm", "rt_omm", "rt_omm_note", true);
        }
    }
}

/// Whether the layer runs the upscaler `chosen` (`<family> <mode>`), given FSR's files (`fsr`) and
/// DLSS's (`dlss`) in the folder: DLSS asked runs by DLSS, or by FSR in the same mode; FSR asked
/// by FSR; the game's own anti-aliasing never. Without one the layer has nothing to take frame
/// generation's inputs from, and turns it off.
pub(super) fn upscaler_runs(chosen: &str, fsr: bool, dlss: bool, xess: bool, nvidia: bool) -> bool {
    // Intel's upscaler without its library falls to the card maker's own (`play::menu_choices`):
    // DLSS on an NVIDIA card (else the game's own), FSR on any other. DLSS not here falls to FSR
    // but on an NVIDIA card, where the game's own runs; FSR on an NVIDIA card is DLSS's.
    if chosen.starts_with("xess ") {
        xess || if nvidia { dlss } else { fsr }
    } else if chosen.starts_with("dlss ") || (nvidia && chosen.starts_with("fsr ")) {
        dlss || (fsr && !nvidia)
    } else {
        chosen.starts_with("fsr ") && fsr
    }
}
