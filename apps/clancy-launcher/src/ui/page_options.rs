//! The game's own options (the F10 catalogue): the More options sub-tab of Graphics, the end of
//! Controls' general one, and Graphics' distances and crowd.

use super::*;

/// The tab of F10's catalogue that holds the controls (shown on the Controls page).
pub(super) const CONTROLS_TAB: &str = "look.tab.controls";

/// F10's FSR Ray Regeneration row: AMD cards only, and it runs on an RX 9000.
pub(super) const RAY_REGEN: &str = "fsr_ray_regen";

/// F10's neural rendering row: AMD cards only, and it runs on an RX 7000 or RX 9000 ([`neural`]).
pub(super) const NEURAL: &str = "neural_rendering";

/// Whether an option of F10 is a row of the game options (not one the launcher's own pages choose,
/// `managed`, nor the distances and the crowd, which Graphics draws as rows of their own).
pub(super) fn shown_in_f10(managed: &[&str], o: &options::Opt) -> bool {
    !managed.contains(&o.key.as_str()) && !options::DISTANCES.contains(&o.key.as_str()) && !options::POPULATION.contains(&o.key.as_str()) && o.key != options::GI_AFTER_ULTRA && o.key != options::FSR4_MODEL
}

impl App {
    /// The keys of F10 the launcher does not show as its rows: its own pages' ([`options::managed`]),
    /// and another maker's card's: FSR Ray Regeneration on an AMD card only (never offered on an
    /// NVIDIA or Intel card, nor while the card is not known).
    pub(super) fn f10_hidden(&self) -> Vec<&'static str> {
        let mut keys = options::managed(&self.s);
        if !self.hw.as_ref().is_some_and(|h| system::amd(&h.gpu)) {
            keys.push(RAY_REGEN);
            keys.push(NEURAL);
        }
        if self.native_wanted() {
            keys.extend(engine::NOT_THERE);
        }
        keys
    }

    /// FSR Ray Regeneration's denoiser, under its row on an RX 9000 card: fetched when the row is
    /// turned on (its 9 MB, never before), else offered while the row is on and the file is not here.
    fn ray_regen_file(&mut self, ui: &mut egui::Ui, opt: &options::Opt, was: &str) {
        let now = self.opts.values.get(opt).to_owned();
        let layer = self.root.layer.as_ref();
        if now == opt.default || !play::has_fsr(layer) || play::has_fsr_denoiser(layer) {
            return;
        }
        let turned_on = now != was;
        if self.task.is_some() {
            banner(ui, self.t("fsr_no_rr"), true);
        } else if turned_on || banner_action(ui, self.t("fsr_no_rr"), true, Some(self.t("b_get_rr"))) {
            self.start_task(Work::Deps(vec![deps::Set::FsrDenoiser]));
        }
    }

    /// Neural rendering's files, under its row on an RX 7000 or RX 9000: nothing fetched before the row
    /// is turned on and the question (what it is, whose, its cost) answered yes; then its runtime, and
    /// its model from NVIDIA's file found in the games here or picked. Declined, the row goes back
    /// off. With the row off and its files here, they may be removed.
    fn neural_files(&mut self, ui: &mut egui::Ui, files: &options::Files, opt: &options::Opt, was: &str) {
        let now = self.opts.values.get(opt).to_owned();
        let on = now != opt.default;
        if std::mem::take(&mut self.neural.2) && on {
            if let Err(e) = options::write(files, &mut self.opts.values, opt, &opt.default) {
                self.opts.error = Some(format!("{}: {e}", self.t("opt_not_written")));
            }
            return;
        }
        if matches!(self.task.as_ref().map(|t| &t.work), Some(Work::Neural(_) | Work::NeuralRemove)) {
            banner(ui, self.t("nr_working"), false);
            return;
        }
        let Some(st) = self.neural_state() else { return };
        if on && !(st.runtime && st.model) {
            if now != was {
                self.ask_neural();
            } else if !st.runtime {
                if banner_action(ui, self.t("nr_needs_runtime"), true, Some(self.t("b_nr_prepare"))) {
                    self.ask_neural();
                }
            } else if banner_action(ui, self.t("nr_needs_model"), true, Some(self.t("b_nr_pick"))) {
                self.pick_nvidia_file();
            }
        }
        if !on && st.any && banner_action(ui, self.t("nr_files_here"), false, Some(self.t("b_nr_remove"))) {
            let labels = (self.t("b_nr_remove"), self.t("b_cancel"));
            self.ask_careful(self.t("m_nr_remove"), "", Kind::Question, Then::NeuralRemove);
            if let Some(d) = self.dialogs.back_mut() {
                d.labels = Some(labels);
            }
        }
    }

    /// F10's catalogue, asked of `clancy.exe` once a language (in the launcher's language, on a
    /// thread of its own) and taken when it comes: the pages that show it ask for it as they are
    /// drawn, and the search as it opens, so that its options are found before those pages were.
    pub(super) fn load_catalog(&mut self) {
        let Some(layer) = self.root.layer.clone() else { return };
        let lang = self.lang;
        let o = &mut self.opts;
        if let Some((l, rx)) = &o.rx
            && let Ok(cat) = rx.try_recv()
        {
            o.cat = Some((*l, cat));
            o.rx = None;
            o.read = None;
        }
        if o.cat.as_ref().is_none_or(|(l, _)| *l != lang) && o.rx.as_ref().is_none_or(|(l, _)| *l != lang) {
            let (tx, rx) = channel();
            let code = lang.code();
            let asked = layer;
            std::thread::spawn(move || {
                let _ = tx.send(options::load(&asked, code));
            });
            o.rx = Some((lang, rx));
        }
    }

    /// GAME OPTIONS: the options of the menu over the game (F10) that the other pages do not
    /// choose, by F10's tabs; a change written to F10's file at once ([`options`]).
    /// The game options' catalog (in the launcher's language, loaded on a thread) and the files
    /// they are in, their values read again each second; `Err` with the text to show instead
    /// (`None` while it loads).
    fn options_ready(&mut self, ui: &egui::Ui) -> Result<(options::Catalog, options::Files), Option<&'static str>> {
        let Some(layer) = self.root.layer.clone() else { return Err(Some("opt_no_layer")) };
        let lang = self.lang;
        self.load_catalog();
        let o = &mut self.opts;
        let cat = match &o.cat {
            Some((l, Some(cat))) if *l == lang => cat.clone(),
            Some((l, None)) if *l == lang => return Err(Some("opt_unavailable")),
            _ => {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                return Err(None);
            }
        };
        let Some(mut files) = options::Files::of(&layer, self.s.get("game_dir")) else { return Err(Some("opt_no_game")) };
        files.native = self.native_wanted();
        let o = &mut self.opts;
        if o.files.as_ref() != Some(&files) || o.read.is_none_or(|t| t.elapsed().as_secs_f32() >= 1.0) {
            o.values = options::Values::read(&cat, &files);
            o.files = Some(files.clone());
            o.read = Some(std::time::Instant::now());
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        Ok((cat, files))
    }

    /// One game option as a row: a slider for steps of a number, else a list; written at once.
    /// `title` and `note` (a line, and the rest of it for the tip) in place of the catalog's own
    /// where given. The catalogue's help is shown by its first sentence, the whole in the tip.
    fn option_row(&mut self, ui: &mut egui::Ui, files: &options::Files, opt: &options::Opt, title: Option<&str>, note: Option<(&str, &str)>) {
        let values: Vec<String> = opt.values.iter().map(|v| v.0.clone()).collect();
        let labels: Vec<String> = opt.values.iter().map(|v| v.1.clone()).collect();
        let mut cur = self.opts.values.get(opt).to_owned();
        let (note, more) = match note {
            Some((note, more)) => (note.to_owned(), more.to_owned()),
            None => option_note(&opt.help, (opt.when == options::When::Start).then(|| self.t("opt_next_start"))),
        };
        let mut changed = false;
        // A list that is steps of one number (a field of view, a scale, a budget) is a slider.
        let steps = slider_steps(&values);
        let default_word = self.t("b_default");
        let costs = self.cost_words();
        card_help(ui, title.unwrap_or(&opt.name), Help { note: &note, more: &more, link: None }, None, |ui| {
            // Its cost under it, at the value it has now.
            with_cost(ui, costs, |ui| {
                changed = match &steps {
                    Some(steps) => step_slider(ui, &values, &labels, steps, &mut cur, default_word),
                    None => picker(ui, &format!("opt_{}", opt.key), &values, &labels, &mut cur, 250.0),
                };
                Some(cost_shown(&costs?, opt.cost_of(&cur)?, None))
            });
        });
        if changed {
            let not_written = self.t("opt_not_written");
            let o = &mut self.opts;
            o.error = options::write(files, &mut o.values, opt, &cur).err().map(|e| format!("{not_written}: {e}"));
        }
    }

    /// The game's own options (F10's): on Graphics, in a sub-tab, every tab of F10 but its Controls, by
    /// F10's tabs; on Controls (`controls`) that tab's options alone, at the end of its general ones.
    pub(super) fn game_options(&mut self, ui: &mut egui::Ui, controls: bool) {
        let (cat, files) = match self.options_ready(ui) {
            Ok(ready) => ready,
            Err(Some(key)) => {
                if !controls {
                    head(ui, self.t("grp_game_options"), true);
                    banner(ui, self.t(key), true);
                }
                return;
            }
            Err(None) => {
                // Asked of clancy.exe: the sub-tab has nothing else to show meanwhile.
                if !controls {
                    self.foot(ui, "ck_loading");
                }
                return;
            }
        };
        let not_written = self.t("opt_not_written");
        let is_controls = |t: &options::Tab| t.id == CONTROLS_TAB;
        let mine: Vec<usize> = (0..cat.tabs.len()).filter(|&n| is_controls(&cat.tabs[n]) == controls).collect();
        let Some(&first_tab) = mine.first() else { return };
        let managed = self.f10_hidden();
        let shows = |o: &options::Opt| shown_in_f10(&managed, o);
        // Ray Regeneration on an AMD card before the RX 9000: shown off, saying why.
        let rx9000 = self.hw.as_ref().is_some_and(|h| system::rdna4(&h.gpu));
        let rr_off = self.t("rr_rx9000_only");
        let nr_takes = self.hw.as_ref().is_some_and(|h| neural::card_takes(&h.gpu));
        let nr_off = self.t("nr_only_rx");
        // Controls: one tab, no buttons; a tab with nothing left to show is not offered.
        let mine: Vec<usize> = mine.into_iter().filter(|&n| cat.tabs[n].sections.iter().any(|s| s.opts.iter().any(&shows))).collect();
        if mine.is_empty() {
            return;
        }
        let at = if controls {
            mine[0]
        } else if mine.contains(&self.opts.tab) {
            self.opts.tab
        } else {
            mine.first().copied().unwrap_or(first_tab)
        };
        head(ui, self.t(if controls { "grp_game_controls" } else { "grp_game_options" }), !controls);
        // Standing words, not states: the section's notes (D3; boxes are for what is true now).
        self.foot(ui, "opt_intro");
        if !controls {
            // The game's own graphics options are tuned by it for the console; a change can show
            // wrong pictures on the PC.
            self.foot(ui, "opt_keep_default");
            self.opts.tab = at;
        }
        // F10's tabs.
        ui.add_space(4.0);
        if !controls {
            let names: Vec<&str> = mine.iter().map(|&n| cat.tabs[n].name.as_str()).collect();
            if let Some(picked) = tab_strip(ui, &names, mine.iter().position(|&n| n == at).unwrap_or(0)) {
                self.opts.tab = mine[picked];
            }
        }
        ui.add_space(6.0);
        let tab = &cat.tabs[if controls { at } else { self.opts.tab }];
        if tab.untested() {
            banner(ui, self.t("opt_untested"), true);
        }
        if let Some(e) = &self.opts.error {
            banner(ui, e, true);
        }
        let mut shown: Vec<&options::Opt> = Vec::new();
        for section in &tab.sections {
            let opts: Vec<&options::Opt> = section.opts.iter().filter(|o| shows(o)).collect();
            if opts.is_empty() {
                continue;
            }
            // F10's sections as smaller titles under the page's own heading.
            ui.add_space(6.0);
            ui.label(RichText::new(&section.title).font(strong()).color(c::SUB));
            ui.add_space(2.0);
            for opt in opts {
                if opt.key == RAY_REGEN && !rx9000 {
                    ui.add_enabled_ui(false, |ui| self.option_row(ui, &files, opt, None, Some((rr_off, ""))));
                } else if opt.key == RAY_REGEN {
                    let was = self.opts.values.get(opt).to_owned();
                    self.option_row(ui, &files, opt, None, None);
                    self.ray_regen_file(ui, opt, &was);
                } else if opt.key == NEURAL && !nr_takes {
                    ui.add_enabled_ui(false, |ui| self.option_row(ui, &files, opt, None, Some((nr_off, ""))));
                } else if opt.key == NEURAL {
                    let was = self.opts.values.get(opt).to_owned();
                    self.option_row(ui, &files, opt, None, None);
                    self.neural_files(ui, &files, opt, &was);
                } else {
                    self.option_row(ui, &files, opt, None, None);
                }
                shown.push(opt);
            }
        }
        if shown.is_empty() {
            return;
        }
        ui.add_space(8.0);
        if button(ui, self.t("opt_reset"), false, 0.0, 30.0).on_hover_text(self.t("opt_reset_tip")).clicked() {
            let o = &mut self.opts;
            o.error = None;
            for opt in shown {
                if o.values.get(opt) != opt.default
                    && let Err(e) = options::write(&files, &mut o.values, opt, &opt.default)
                {
                    o.error = Some(format!("{not_written}: {e}"));
                }
            }
        }
    }


    /// How the native engine makes light and reflections: the card's ray tracing cores, estimates, or the least (the row Ray tracing of F10, in the
    /// same file).
    pub(super) fn rays_row(&mut self, ui: &mut egui::Ui) {
        if !self.native_wanted() {
            return;
        }
        let Ok((_, files)) = self.options_ready(ui) else { return };
        let opt = options::rays([self.t("rays_hardware"), self.t("rays_software"), self.t("rays_off")]);
        let note = (self.t("rays_note"), self.more_of("rays_note"));
        self.option_row(ui, &files, &opt, Some(self.t("rays")), Some(note));
    }

    /// The global illumination after ultra, under the ultra quality: F10's row, with the launcher's
    /// title and note; nothing where this clancy.exe's catalogue has no such row.
    pub(super) fn gi_after_ultra(&mut self, ui: &mut egui::Ui) {
        if self.native_wanted() {
            return;
        }
        let Ok((cat, files)) = self.options_ready(ui) else { return };
        let Some(opt) = cat.tabs.iter().flat_map(|t| &t.sections).flat_map(|s| &s.opts).find(|o| o.key == options::GI_AFTER_ULTRA) else { return };
        let note = (self.t("gi_after_ultra_note"), self.more_of("gi_after_ultra_note"));
        self.option_row(ui, &files, opt, Some(self.t("gi_after_ultra")), Some(note));
    }

    /// Whether Graphics has the row of FSR 4's model: on an AMD card (FSR 4 runs on no other), with
    /// FSR's files here.
    pub(super) fn has_fsr4_row(&self) -> bool {
        !self.has_nvidia && self.hw.as_ref().is_some_and(|h| system::amd(&h.gpu)) && play::has_fsr(self.root.layer.as_ref())
    }

    /// FSR 4's model (Lite, INT8), under FSR's version: F10's row, with the launcher's title and
    /// note; off, saying why, where FSR 4 does not run. Nothing without FSR's files, nor where this
    /// clancy.exe's catalogue has no such row.
    pub(super) fn fsr4_model(&mut self, ui: &mut egui::Ui) {
        if !self.has_fsr4_row() {
            return;
        }
        let Ok((cat, files)) = self.options_ready(ui) else { return };
        let Some(opt) = cat.tabs.iter().flat_map(|t| &t.sections).flat_map(|s| &s.opts).find(|o| o.key == options::FSR4_MODEL) else { return };
        let upscaler = self.s.get("upscaler");
        let off = if !self.hw.as_ref().is_some_and(|h| system::fsr4(&h.gpu)) {
            Some("fsr4_model_card")
        } else if upscaler == "game taa" || (upscaler.starts_with("xess ") && play::has_xess_sr(self.root.layer.as_ref())) {
            // (XeSS without Intel's file runs as FSR: [`play::menu_choices`].)
            Some("why_fsr_only")
        } else if !self.native_wanted() && self.s.get("fsr_version") != "newest" {
            // (The native engine has no version to choose: a 3.1 kept from the normal one says nothing there.)
            Some("why_fsr4_only")
        } else {
            None
        };
        let note = off.map_or_else(|| (self.t("fsr4_model_note"), self.more_of("fsr4_model_note")), |why| (self.t(why), ""));
        ui.add_enabled_ui(off.is_none(), |ui| self.option_row(ui, &files, opt, Some(self.t("fsr4_model")), Some(note)));
        if let Some(e) = &self.opts.error {
            banner(ui, e, true);
        }
    }

    /// Graphics' distance sliders: the game's own options, live while it runs.
    pub(super) fn distances(&mut self, ui: &mut egui::Ui) {
        let Ok((cat, files)) = self.options_ready(ui) else { return };
        let all: Vec<&options::Opt> = cat.tabs.iter().flat_map(|t| &t.sections).flat_map(|s| &s.opts).collect();
        let found: Vec<&options::Opt> = options::DISTANCES.iter().filter_map(|k| all.iter().find(|o| o.key == *k).copied()).collect();
        let people: Vec<&options::Opt> = options::POPULATION.iter().filter_map(|k| all.iter().find(|o| o.key == *k).copied()).collect();
        if found.is_empty() && people.is_empty() {
            return;
        }
        head(ui, self.t("grp_distance"), false);
        for opt in found {
            let (title, note) = match opt.key.as_str() {
                "object_detail_distance" => (Some("dist_render"), Some("dist_render_note")),
                "grass_lod" => (Some("dist_grass"), Some("dist_grass_note")),
                "texture_distance_all" => (Some("dist_textures"), Some("dist_textures_note")),
                _ => (None, None),
            };
            let note = note.map(|k| (self.t(k), self.more_of(k)));
            self.option_row(ui, &files, opt, title.map(|k| self.t(k)), note);
        }
        // The crowd and traffic (the layer's own options, live while the game runs).
        if !people.is_empty() {
            head(ui, self.t("grp_population"), false);
            for opt in people {
                let (title, note) = match opt.key.as_str() {
                    "crowd_density" => ("dens_crowd", "dens_crowd_note"),
                    _ => ("dens_traffic", "dens_traffic_note"),
                };
                self.option_row(ui, &files, opt, Some(self.t(title)), Some((self.t(note), self.more_of(note))));
            }
        }
        if let Some(e) = &self.opts.error {
            banner(ui, e, true);
        }
    }
}

/// What a row of the launcher's own needs to show the cost of the value it has
/// ([`App::row_cost`]).
pub(super) struct RowCost<'a> {
    words: CostWords,
    cat: &'a options::Catalog,
    s: &'a Settings,
    fsr: bool,
    dlss: bool,
    nvidia: bool,
}

impl RowCost<'_> {
    /// The words of the costs (the meter's room is kept by them where a value has none).
    pub(super) fn words(&self) -> CostWords {
        self.words
    }

    /// The cost of the launcher's `setting` at `value`: the game option it writes at that value
    /// ([`options::cost_of_setting`]), as the catalogue gives it; none where that is not sure.
    pub(super) fn at(&self, setting: &str, value: &str) -> Option<CostShown> {
        let of = options::cost_of_setting(setting, value, self.s, self.fsr, self.dlss, self.nvidia)?;
        let (cost, also) = self.cat.cost_for(&of)?;
        Some(cost_shown(&self.words, cost, also))
    }
}

impl App {
    /// The words of the costs, where this folder's `clancy.exe` gives costs ([`caps::COST`]);
    /// without, no row shows one.
    pub(super) fn cost_words(&self) -> Option<CostWords> {
        if !self.has_cap(caps::COST) {
            return None;
        }
        let t = |k: &str| self.t(k);
        Some(CostWords {
            short: [t("cost_gpu"), t("cost_vram"), t("cost_cpu"), t("cost_ram")],
            names: [t("cost_gpu_name"), t("cost_vram_name"), t("cost_cpu_name"), t("cost_ram_name")],
            levels: [t("cost_none"), t("cost_low"), t("cost_medium"), t("cost_high")],
            pair: t("cost_pair"),
            head: t("cost_head"),
            measured: t("cost_measured"),
            estimated: t("cost_estimated"),
            measured_note: t("cost_measured_note"),
        })
    }

    /// For the row of the launcher's `setting`: what it needs to show its cost, where it has one
    /// ([`options::COST_ROWS`]), `clancy.exe` gives costs and F10's catalogue of this language is
    /// here (Graphics asks for it); else `None`, and the row is as it was.
    pub(super) fn row_cost(&self, setting: &str) -> Option<RowCost<'_>> {
        if !options::COST_ROWS.iter().any(|(k, _)| *k == setting) {
            return None;
        }
        let words = self.cost_words()?;
        let Some((lang, Some(cat))) = &self.opts.cat else { return None };
        if *lang != self.lang {
            return None;
        }
        // What the upscaler runs by: asked only by the rows that depend on it (files looked for).
        let (fsr, dlss) = if matches!(setting, "upscaler" | "sharpening" | "frame_generation") {
            let layer = self.root.layer.as_ref();
            (play::has_fsr(layer), play::dlss_answers(layer, self.has_nvidia))
        } else {
            (false, false)
        };
        Some(RowCost { words, cat, s: &self.s, fsr, dlss, nvidia: self.has_nvidia })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::folder;
    use super::*;

    /// F10's catalogue with costs: an option of its own page (the shadows) and one the launcher
    /// writes (the textures, on Graphics).
    const CATALOG: &str = "catalog\t1\n\
        tab\tlook.tab.display\tDisplay\n\
        section\tlook.section.image\tImage\n\
        option\tsettings\timage\tshadow_quality\treset\tdefault\tShadows\tSharper shadows.\n\
        value\tdefault\tTitle\n\
        value\tlow\tLow\n\
        value\thigh\tHigh\n\
        cost\tshadow_quality\t*\thigh\tmedium\tnone\tnone\testimated\t-\tShadows take card time.\n\
        cost\tshadow_quality\tdefault\tmedium\tlow\tnone\tnone\testimated\t-\tShadows take card time.\n\
        cost\tshadow_quality\tlow\tlow\tnone\tnone\tnone\testimated\t-\tShadows take card time.\n\
        option\tsettings\timage\ttexture_detail\tstart\tfull\tTextures\tTexture detail.\n\
        value\tfull\tFull\n\
        value\t1 level down\tOne level down\n\
        value\t2 levels down\tTwo levels down\n\
        cost\ttexture_detail\t*\tnone\thigh\tnone\tnone\testimated\t-\tTexture memory.\n\
        cost\ttexture_detail\t1 level down\tnone\tmedium\tnone\tnone\testimated\t-\tTexture memory.\n\
        cost\ttexture_detail\t2 levels down\tnone\tnone\tnone\tnone\testimated\t-\tTexture memory.\n\
        option\tsettings\timage\tupscaler_mode\tstart\tdefault\tUpscaler mode\tThe size it is drawn at.\n\
        value\tdefault\tTitle\n\
        value\tquality\tQuality\n\
        cost\tupscaler_mode\t*\thigh\thigh\tnone\tnone\testimated\t-\tThe size it is drawn at.\n";

    /// `app` with F10's catalogue (no clancy.exe asked) and its game folder's title id (so that
    /// F10's files are found).
    fn with_catalog(app: &mut App) {
        let game = PathBuf::from(app.s.get("game_dir"));
        std::fs::write(game.join("MicrosoftGame.config"), "<Game><TitleId>7952987A</TitleId></Game>").unwrap();
        app.opts.cat = Some((app.lang, Some(options::parse(CATALOG).expect("a catalogue"))));
    }

    /// FSR 4 Lite is on Graphics, under FSR's version, on AMD cards alone: off with its reason where
    /// FSR 4 does not run, a write that failed said under it, and not twice among F10's rows.
    #[test]
    fn fsr_4_lite_is_offered_under_fsrs_version_on_amd_cards() {
        let (dir, mut app) = folder("fsr4-lite");
        with_catalog(&mut app);
        let catalog = CATALOG.to_owned()
            + "option\tsettings\timage\tfsr4_model\tstart\tdefault\tFSR 4 model\tWhich model.\n\
               value\tdefault\tTitle\n\
               value\tint8\tINT8\n\
               value\tlite\tLite\n";
        let cat = options::parse(&catalog).expect("a catalogue");
        assert!(cat.tabs[0].sections[0].opts.iter().filter(|o| o.key == options::FSR4_MODEL).all(|o| !shown_in_f10(&[], o)));
        app.opts.cat = Some((app.lang, Some(cat)));
        let fsr = app.root.layer.as_ref().unwrap().bin.join("fsr");
        std::fs::create_dir_all(&fsr).unwrap();
        for f in ["amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_upscaler_dx12.dll"] {
            std::fs::write(fsr.join(f), b"x").unwrap();
        }
        app.has_nvidia = false;
        app.s.set("upscaler", "fsr quality");
        let ctx = context();
        let said = |app: &mut App, gpu: &str| {
            app.hw = Some(super::super::tests::card(gpu, 16.0, 2560, 1440));
            settled(app, &ctx, |app, ui| app.fsr4_model(ui)).0.into_iter().map(|(t, _)| t).collect::<Vec<_>>().join("\n")
        };
        let shown = said(&mut app, "AMD Radeon RX 7800 XT");
        assert!(shown.contains(app.t("fsr4_model")) && shown.contains(app.t("fsr4_model_note")), "{shown}");
        assert!(said(&mut app, "AMD Radeon RX 5700 XT").contains(app.t("fsr4_model_card")));
        app.opts.error = Some("not written here".to_owned());
        assert!(said(&mut app, "AMD Radeon RX 7800 XT").contains("not written here"));
        app.opts.error = None;
        // XeSS chosen without Intel's file runs as FSR: the row is on.
        app.s.set("upscaler", "xess quality");
        assert!(said(&mut app, "AMD Radeon RX 7800 XT").contains(app.t("fsr4_model_note")));
        app.s.set("upscaler", "fsr quality");
        app.s.set("fsr_version", "3.1");
        assert!(said(&mut app, "AMD Radeon RX 7800 XT").contains(app.t("why_fsr4_only")));
        app.s.set("upscaler", "game taa");
        assert!(said(&mut app, "AMD Radeon RX 7800 XT").contains(app.t("why_fsr_only")));
        assert_eq!(said(&mut app, "Intel(R) Arc(TM) B580 Graphics"), "");
        app.has_nvidia = true;
        assert_eq!(said(&mut app, "NVIDIA GeForce RTX 4070"), "");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fsr_4_runs_on_rx_6000_7000_and_9000() {
        for yes in ["AMD Radeon RX 6600", "AMD Radeon RX 6900 XT", "AMD Radeon RX 7800 XT", "AMD Radeon RX 9070 XT"] {
            assert!(system::fsr4(yes), "{yes}");
        }
        for no in ["AMD Radeon RX 5700 XT", "AMD Radeon RX 580", "Radeon RX 640", "AMD Radeon 780M Graphics", "NVIDIA GeForce RTX 4070", "Intel(R) Arc(TM) B580 Graphics"] {
            assert!(!system::fsr4(no), "{no}");
        }
    }

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        fonts(&ctx, false);
        style(&ctx);
        ctx
    }

    /// The words a frame painted and how many bars of the cost meters it lit.
    type Painted = (Vec<(String, Rect)>, usize);

    /// A frame of `draw` (900 wide), after two to settle in.
    fn settled(app: &mut App, ctx: &egui::Context, draw: fn(&mut App, &mut egui::Ui)) -> Painted {
        fn walk(shape: &egui::epaint::Shape, words: &mut Vec<(String, Rect)>, lit: &mut usize) {
            match shape {
                egui::epaint::Shape::Text(t) => words.push((t.galley.job.text.clone(), t.visual_bounding_rect())),
                egui::epaint::Shape::Rect(r) if r.fill == c::TEXT && (r.rect.width() - 3.0).abs() < 0.01 && r.rect.height() < 12.0 => *lit += 1,
                egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, words, lit)),
                _ => {}
            }
        }
        let mut painted = (Vec::new(), 0);
        for _ in 0..3 {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 1600.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| draw(&mut *app, ui));
            painted = (Vec::new(), 0);
            out.shapes.iter().for_each(|s| walk(&s.shape, &mut painted.0, &mut painted.1));
            out.textures_delta.clear();
        }
        painted
    }

    fn f10(app: &mut App, ui: &mut egui::Ui) {
        app.game_options(ui, false);
    }

    fn textures(app: &mut App, ui: &mut egui::Ui) {
        app.picker_card(ui, "texture_detail", "texture", "texture_note", true);
    }

    fn both(app: &mut App, ui: &mut egui::Ui) {
        textures(app, ui);
        f10(app, ui);
    }

    /// Not known yet, or an older clancy.exe: no meter, and the rows drawn as before; one that gives
    /// costs: a meter on F10's row and on the launcher's row that writes a game option.
    #[test]
    fn the_cost_is_shown_only_where_clancy_exe_gives_it() {
        let (dir, mut app) = folder("cost-caps");
        with_catalog(&mut app);
        let ctx = context();
        let vram = app.t("cost_vram");
        let meters = |p: &Painted| p.0.iter().filter(|(w, _)| w == vram).count();
        app.caps = None;
        let none = settled(&mut app, &ctx, both);
        assert_eq!((meters(&none), none.1), (0, 0));
        assert!(app.row_cost("texture_detail").is_none());
        app.caps = Some(caps::Caps::parse("controls\t1\nprompts\t1\n"));
        let older = settled(&mut app, &ctx, both);
        assert_eq!(older, none, "the rows as they were");
        app.caps = Some(caps::Caps::parse("controls\t1\ncost\t1\n"));
        let costed = settled(&mut app, &ctx, both);
        assert_eq!(meters(&costed), 2, "F10's row and the launcher's");
        assert!(costed.1 > 0);
        // Only the rows that write a game option.
        assert!(app.row_cost("texture_detail").is_some() && app.row_cost("anisotropy").is_none() && app.row_cost("quality_ultra").is_none());
        // A catalogue of another language (the launcher's changed, its own not come yet): none.
        app.lang = Lang::Pt;
        assert!(app.row_cost("texture_detail").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The cost is that of the value chosen now: the launcher's choice, and F10's in its file.
    #[test]
    fn the_cost_follows_the_value_chosen() {
        let (dir, mut app) = folder("cost-value");
        with_catalog(&mut app);
        let ctx = context();
        app.caps = Some(caps::Caps::parse("cost\t1\n"));
        // The launcher's textures: the default (`*`, its memory high), then each level's own line.
        for (value, lit) in [("full", 3), ("1 level down", 2), ("2 levels down", 0)] {
            app.s.set("texture_detail", value);
            assert_eq!(settled(&mut app, &ctx, textures).1, lit, "{value}");
        }
        // F10's shadows, as their file has them: its own line, `*`, the `default` line.
        let files = options::Files::of(app.root.layer.as_ref().unwrap(), app.s.get("game_dir")).unwrap();
        std::fs::create_dir_all(files.settings.parent().unwrap()).unwrap();
        for (value, lit) in [("low", 1), ("high", 3 + 2), ("default", 2 + 1)] {
            std::fs::write(&files.settings, format!("[image]\r\nshadow_quality = {value}\r\n")).unwrap();
            app.opts.read = None;
            assert_eq!(settled(&mut app, &ctx, f10).1, lit, "{value}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The upscaler's cost only where the layer upscales: DLSS's files on an AMD card (no NVIDIA, no
    /// OptiScaler) are no DLSS, and without FSR the game is told `off`; FSR's files take its place.
    #[test]
    fn the_upscalers_cost_is_shown_only_where_it_runs() {
        let (dir, mut app) = folder("cost-dlss");
        with_catalog(&mut app);
        app.caps = Some(caps::Caps::parse("cost\t1\n"));
        let bin = app.root.layer.as_ref().unwrap().bin.clone();
        std::fs::create_dir_all(bin.join("dlss")).unwrap();
        std::fs::write(bin.join("dlss").join("nvngx_dlss.dll"), b"").unwrap();
        let shown = |app: &App, value: &str| app.row_cost("upscaler").and_then(|c| c.at("upscaler", value)).is_some();
        app.has_nvidia = false;
        assert!(!shown(&app, "dlss quality"), "DLSS's files on an AMD card: off");
        app.has_nvidia = true;
        assert!(shown(&app, "dlss quality"), "on an NVIDIA card: DLSS");
        // FSR here: DLSS on the AMD card runs as FSR in the same mode.
        app.has_nvidia = false;
        std::fs::create_dir_all(bin.join("fsr")).unwrap();
        std::fs::write(bin.join("fsr").join("amd_fidelityfx_loader_dx12.dll"), b"").unwrap();
        assert!(shown(&app, "dlss quality") && shown(&app, "fsr quality"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The resources and levels are written in every language, and the meter keeps within the
    /// column of the controls (a list's width) in each.
    #[test]
    fn the_cost_words_are_in_every_language_and_the_meter_fits() {
        let ctx = egui::Context::default();
        fonts(&ctx, true);
        let own = ["cost_cpu_name", "cost_estimated", "cost_gpu_name", "cost_head", "cost_high", "cost_low", "cost_measured", "cost_measured_note", "cost_medium", "cost_none", "cost_ram_name", "cost_vram_name"];
        for lang in Lang::ALL {
            if lang != Lang::En {
                for key in own {
                    assert_ne!(text(lang, key), text(Lang::En, key), "{}: {key}", lang.code());
                }
            }
            let short = ["cost_gpu", "cost_vram", "cost_cpu", "cost_ram"].map(|k| text(lang, k));
            let mut width = 0.0;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| width = cost_meter_size(ui, &short).x);
            out.textures_delta.clear();
            assert!(width > 0.0 && width <= CTL_W, "{}: {width}", lang.code());
        }
    }
}
