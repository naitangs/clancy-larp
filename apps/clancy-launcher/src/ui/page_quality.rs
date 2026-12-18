//! The Quality page.

use super::*;

impl App {
    /// The profiles at the top of Graphics: the whole picture at once, light, balanced or high,
    /// or the recommendation for this PC; each lists its changes before they are applied.
    pub(super) fn profile_card(&mut self, ui: &mut egui::Ui) {
        let has_hw = self.hw.is_some();
        let mut picked = None;
        let names = [self.t("prof_light"), self.t("prof_balanced"), self.t("prof_high"), self.t("prof_ps5pro"), self.t("prof_reco")];
        let last_id = ui.scope_id().with("profile_last_picked");
        let last = ui.ctx().data(|d| d.get_temp::<usize>(last_id));
        let active = self.active_profile(last);
        card(ui, self.t("prof_title"), self.t("prof_note"), has_hw, |ui| {
            for (n, name) in names.iter().enumerate().rev() {
                if button(ui, name, active == Some(n), 0.0, 32.0).clicked() {
                    picked = Some(n);
                }
            }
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
        let ours_ok = |ours: &[(&'static str, String)]| ours.iter().all(|(k, v)| self.s.get(k) == v.as_str());
        let game_ok = |list: &[(&'static str, String)]| {
            text.is_none() || list.iter().all(|(k, v)| {
                if *k == system::PS5_PRO_KEY {
                    system::PS5_PRO.iter().all(|(k, v)| game(k, "default") == *v)
                } else if *k == "motion_blur" {
                    game(k, "default") == *v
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

    pub(super) fn page_quality(&mut self, ui: &mut egui::Ui) {
        let fsr = play::has_fsr(self.root.layer.as_ref());
        // The shortcuts take DLSS on an NVIDIA card that has it here (as the profiles and the
        // suggestion do), FSR elsewhere.
        let by = if self.has_nvidia && play::has_dlss(self.root.layer.as_ref()) { "dlss" } else { "fsr" };
        ui.horizontal(|ui| {
            ui.add_space(0.0);
            ui.label(RichText::new(self.t("grp_aa").to_uppercase()).font(cond(11.5)).color(c::SUB));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
                        self.record_preset_baseline(key);
                    }
                }
                ui.label(RichText::new(self.t("presets")).font(desc()).color(c::SUB));
            });
        });
        ui.add_space(4.0);
        self.picker_card(ui, "upscaler", "upscaler", "upscaler_note", true);
        let uses_fsr = fsr && self.s.get("upscaler") != "game taa";
        // Clancy's upscaler at PLAY (`play::menu_choices`): DLSS where its DLL is here, else the
        // same mode by FSR; FSR where its DLLs are. Frame generation needs one of them: its inputs
        // come with the upscaler's dispatch. DLSS alone is enough (1.7.7: it asked for FSR).
        let dlss = play::has_dlss(self.root.layer.as_ref());
        let chosen = self.s.get("upscaler").to_owned();
        let upscaled = if chosen.starts_with("dlss ") { dlss || fsr } else { chosen.starts_with("fsr ") && fsr };
        self.picker_card(ui, "fsr_version", "fsr_version", "fsr_version_note", uses_fsr);
        // The DLSS upscaler's version, where DLSS is here and asked for; an older one is fetched
        // when picked.
        if dlss {
            let was = self.s.get("dlss_version").to_owned();
            self.picker_card(ui, "dlss_version", "dlss_version", "dlss_version_note", chosen.starts_with("dlss ") && self.task.is_none());
            let now = self.s.get("dlss_version").to_owned();
            if now != was
                && let Some(n) = deps::DLSS_OLDER.iter().position(|(v, _)| *v == now)
                && play::dlss_older_dir(self.root.layer.as_ref(), &now).is_none()
                && self.task.is_none()
            {
                self.start_task(Work::Deps(vec![deps::Set::DlssOlder(n)]));
            }
            if let Some(task) = &self.task
                && let Work::Deps(sets) = &task.work
                && sets.iter().any(|s| matches!(s, deps::Set::DlssOlder(_)))
            {
                let p = task.progress.lock().map(|p| p.clone()).unwrap_or_default();
                banner(ui, &format!("… {p}"), false);
            }
        }
        self.picker_card(ui, "sharpening", "sharpening", "sharpening_note", upscaled);
        self.picker_card(ui, "frame_generation", "framegen", "framegen_note", upscaled);
        // DLSS frame generation's backend: Streamline only on an NVIDIA card with it fetched and
        // DLSS's frames asked for; otherwise the picker is off and Clancy's own is used.
        if self.has_nvidia {
            let usable = play::streamline_usable(&self.s, self.root.layer.as_ref());
            self.picker_card(ui, "fg_backend", "fg_backend", "fg_backend_note", usable);
        }
        let up = self.s.get("upscaler");
        if !fsr && !dlss {
            banner(ui, self.t("no_upscaler"), true);
        } else if !upscaled && up != "game taa" {
            banner(ui, self.t("no_fsr"), true);
        } else if up.ends_with(" native") && self.s.get("console") == "series-s" && play::native_stopped_as_series_s(self.root.layer.as_ref()) {
            // The game stopped at boot as Series S at native size: PLAY makes it quality.
            banner(ui, self.t("native_series_s"), true);
        } else if !up.ends_with(" native") && up != "game taa" {
            banner(ui, self.t("upscaling_note"), false);
        }
        // Frame generation on a card of 8 GB or less: its own frames take memory the card has
        // little of (players' 8 GB cards that lost the device were at or past their budget).
        if self.s.get("frame_generation") != "off" && self.hw.as_ref().is_some_and(|h| h.vram_gb > 0.0 && h.vram_gb < 9.0) {
            banner(ui, self.t("fg_small_card"), true);
        }
        // Off by default, each a little of the card's time (`play::environment`'s variables).
        self.toggle_card(ui, "anisotropy", "aniso", "aniso_note", true);
        // Only on an AMD card of 11 GB or more, where the layer gives it, or a card not known.
        if system::offers_amd_texture_distance(self.hw.as_ref()) {
            self.toggle_card(ui, "amd_texture_distance", "tex_distance", "tex_distance_note", true);
        }
        head(ui, self.t("grp_memory"), false);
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
    }

}
