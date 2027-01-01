//! Home (the game folder, the suggestion, updates and the status) and Graphics (its sub-tabs, made of
//! the older pages' parts), what the pages share, and the pages' ids of before.

use super::*;

impl App {
    /// New Clancy N. Home stage over the full-opacity skyline:
    /// giant condensed brand title on the left + floating translucent "Antes de jogar" / "Este PC" card on the right.
    pub(super) fn home_stage(&mut self, ui: &mut egui::Ui, moved: bool) {
        let stage = ui.max_rect();
        let pad = ((stage.width() - 1280.0) * 0.10).max(0.0) + 32.0;
        let side_w = (stage.width() * 0.34).clamp(340.0, 460.0);
        let side_rect = Rect::from_min_max(
            pos2(stage.right() - pad - side_w, stage.top() + 24.0),
            pos2(stage.right() - pad, stage.bottom() - 24.0),
        );
        let hero_rect = Rect::from_min_max(
            pos2(stage.left() + pad, stage.top() + 24.0),
            pos2(side_rect.left() - 28.0, stage.bottom() - 28.0),
        );

        // Left/Bottom: Giant bold display title + status dot + playtime chip + primary CTAs.
        ui.scope_builder(egui::UiBuilder::new().max_rect(hero_rect), |ui| {
            ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(
                    RichText::new(format!(
                        "v{}  \u{b7}  {}",
                        self.root.version,
                        fmt(self.t("ver_base_clancy"), &[paths::BASE_VERSION])
                    ))
                    .font(desc())
                    .color(c::SUB),
                );
                // Primary CTAs when files need downloading or shaders need preparing.
                let ok = self.ok();
                let busy = self.preparing.is_some() || self.task.is_some();
                let sets = self.missing_sets();
                let get = !sets.is_empty() && self.root.layer.is_some();
                let prepare = ok && self.prepare_waits();
                if get || prepare {
                    ui.horizontal(|ui| {
                        if get && ui.add_enabled_ui(!busy, |ui| button(ui, self.t("hero_get"), true, 0.0, CTL_H)).inner.on_hover_text(self.t("hero_get_tip")).clicked() {
                            self.start_task(Work::Deps(sets));
                        }
                        if prepare && ui.add_enabled_ui(!busy, |ui| button(ui, self.t("t_prepare"), !get, 0.0, CTL_H)).inner.clicked() {
                            self.prepare_shaders();
                        }
                    });
                }
                // Live playtime indicator + history button.
                let pt = self.playtime.snapshot(std::time::Instant::now());
                let pt_text = match pt.session_secs {
                    Some(sess) => fmt(self.t("playtime_live"), &[&crate::playtime::format_session(sess), &crate::playtime::format_total(pt.total_secs)]),
                    None => fmt(self.t("playtime_total"), &[&crate::playtime::format_total(pt.total_secs)]),
                };
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::Button::new(RichText::new(pt_text).font(desc()).color(c::TEXT))
                            .fill(Color32::from_rgba_unmultiplied(0x14, 0x15, 0x18, 0xC8))
                            .stroke(Stroke::new(1.0, c::CARD_LINE))
                            .corner_radius(CornerRadius::same(R_SM)),
                    );
                    if resp.on_hover_text(self.t("playtime_tip")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.show_playtime_history = true;
                    }
                });
                // Ready / missing status line.
                let l = self.root.layer.as_ref();
                let missing = first_missing(l.is_some(), self.game_state() == GameExe::Ok, !self.memory_blocks(), play::has_agility(l));
                let (dot_col, status_words) = match missing {
                    None if self.int8_wait => (c::WARN, self.t("int8_play_wait").to_owned()),
                    None if self.reco_wait.is_some() => (c::WARN, self.t("reco_wait").to_owned()),
                    None if self.prep.asking() => (c::WARN, self.t("prep_checking").to_owned()),
                    None => (c::GOOD, self.t("ready").to_owned()),
                    Some("st_agility") => (c::WARN, fmt(self.t("missing_item"), &[self.t("st_agility")])),
                    Some(k) => (c::BAD, fmt(self.t("missing_item"), &[self.t(k)])),
                };
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(12.0, 20.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.5, dot_col);
                    ui.label(RichText::new(status_words).font(strong()).color(c::TEXT));
                });
                // Giant CLANCY\nN. condensed display headline.
                let big_sz = (stage.height() * 0.19).clamp(64.0, 122.0);
                let big = FontId::new(big_sz, egui::FontFamily::Name("cond".into()));
                ui.label(RichText::new("N.").font(big.clone()).color(c::ACCENT_BAR).line_height(Some(big_sz * 0.86)));
                ui.label(RichText::new("CLANCY").font(big.clone()).color(c::TEXT).line_height(Some(big_sz * 0.86)));
            });
        });

        // Right: Floating translucent "Antes de jogar" + "Este PC" card (top-down layout so ScrollArea never flips).
        ui.scope_builder(egui::UiBuilder::new().max_rect(side_rect), |ui| {
            let mut area = egui::ScrollArea::vertical().id_salt("home_side").auto_shrink([false, true]);
            if moved {
                area = area.vertical_scroll_offset(0.0);
            }
            egui::Frame::new()
                .fill(c::SIDE_GLASS)
                .stroke(Stroke::new(1.0, c::CARD_LINE))
                .corner_radius(CornerRadius::same(R_SM))
                .inner_margin(egui::Margin::symmetric(18, 16))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    area.show(ui, |ui| {
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(self.t("home_before_play")).font(head_font(13.0)).color(c::NAV_TEXT));
                            ui.add_space(6.0);
                            self.update_strip(ui);
                            self.notices(ui);
                            // Quick game folder row.
                            let dir = self.s.get("game_dir").trim().to_owned();
                            let dir_sub = if dir.is_empty() { self.t("game_none").to_owned() } else { dir.clone() };
                            let mut open_dir = false;
                            let mut browse = false;
                            card(ui, self.t("game_folder"), &dir_sub, true, |ui| {
                                if !dir.is_empty() && button(ui, self.t("b_open"), false, 0.0, CTL_H_SM).clicked() {
                                    open_dir = true;
                                }
                                if button(ui, self.t("browse"), false, 0.0, CTL_H_SM).clicked() {
                                    browse = true;
                                }
                            });
                            if open_dir {
                                paths::open(&dir);
                            }
                            if browse {
                                self.browse_game_dir();
                            }
                            // Quick missing status preview (up to 3 items).
                            if !self.ok() {
                                ui.add_space(6.0);
                                if let Some(f) = self.hero_missing(ui) {
                                    self.apply_fix(f);
                                }
                            }
                            if let Some(n) = self.reco_offer {
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(fmt(self.t(if n == 1 { "hero_reco_one" } else { "hero_reco" }), &[&n.to_string()])).font(desc()).color(c::TEXT));
                                    if ui.add_enabled_ui(self.hw.is_some(), |ui| button(ui, self.t("b_reco"), false, 0.0, CTL_H_SM)).inner.clicked() {
                                        self.open_reco();
                                    }
                                });
                            }
                            ui.add_space(12.0);
                            ui.label(RichText::new(self.t("home_this_pc")).font(head_font(13.0)).color(c::NAV_TEXT));
                            ui.add_space(4.0);
                            self.facts(ui);
                            ui.horizontal_wrapped(|ui| {
                                if button(ui, self.t("home_checks_all"), false, 0.0, CTL_H_SM).clicked() {
                                    self.home_checks_open = true;
                                }
                                if button(ui, self.t("tab_graphics"), false, 0.0, CTL_H_SM).clicked() {
                                    self.page = GRAPHICS;
                                }
                            });
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 14.0;
                                if quiet_link(ui, self.t("b_support_us")).clicked() {
                                    self.page = SUPPORTERS;
                                }
                                if quiet_link(ui, "Discord").clicked() {
                                    paths::open(paths::DISCORD_URL);
                                }
                            });
                        });
                    });
                });
        });
    }

    /// Modal displaying every status check (`status_rows()`) plus quick game configuration.
    pub(super) fn show_home_checks(&mut self, ctx: &egui::Context) {
        let mut close = false;
        let frame = egui::Frame::new()
            .fill(c::PAGE)
            .stroke(Stroke::new(1.0, c::CARD_LINE))
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(egui::Margin::same(22));
        let shown = egui::Modal::new(egui::Id::unique("home_checks"))
            .frame(frame)
            .backdrop_color(c::BACKDROP)
            .show(ctx, |ui| {
                let w = (ctx.content_rect().width() - 120.0).clamp(380.0, 720.0);
                ui.set_width(w);
                ui.label(RichText::new(self.t("home_checks_all")).font(head_font(18.0)).color(c::TEXT));
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 220.0).clamp(200.0, 460.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.status_open = true;
                        self.status_group(ui);
                        self.page_game(ui);
                    });
                ui.add_space(12.0);
                ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::right_to_left(Align::Center), |ui| {
                    if button(ui, self.t("playtime_history_close"), true, 96.0, 32.0).clicked() {
                        close = true;
                    }
                });
            });
        if close || shown.should_close() {
            self.home_checks_open = false;
        }
    }

    pub(super) fn page_home(&mut self, ui: &mut egui::Ui) {
        self.hero(ui);
        self.update_strip(ui);
        self.notices(ui);
        ui.add_space(6.0);
        if let Some(hw) = self.hw.as_ref().filter(|h| h.unsupported) {
            banner(ui, &fmt(self.t(hw.unsupported_key()), &[&hw.gpu, &hw.refusal_detail()]), true);
        }
        // The whole status under the block (its first lines are in the block when PLAY lacks one).
        self.status_group(ui);
        self.page_game(ui);
    }

    /// Home's top: the brand's block, one flat dark red, the mark faded behind. It answers "can I
    /// play, and what is missing?": ready with the PC's facts, or the first things missing each with
    /// its fix, and what to download at once, its one main button (D1: offered here, asked only at
    /// PLAY). The suggestion for this PC waits here too; a new version has its own strip under it.
    fn hero(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let top = ui.cursor().top();
        // The block's place in the paint order, before what is laid out on it.
        let back = ui.painter().add(egui::Shape::Noop);
        let mut fix = None;
        let inner = egui::Frame::new().inner_margin(egui::Margin { left: 28, right: 28, top: 24, bottom: 22 }).show(ui, |ui| {
            ui.set_width(width - 56.0);
            let ok = self.ok();
            let title = if ok { self.t("hero_ready") } else { self.t("hero_missing") };
            ui.label(RichText::new(title.to_uppercase()).font(cond(24.0)).color(c::TEXT));
            // A new version is said in its own strip under the block.
            ui.label(RichText::new(fmt(self.t("hero_sub"), &[&self.root.version])).font(desc()).color(c::SUB));
            ui.add_space(14.0);
            if !ok {
                if let Some(f) = self.hero_missing(ui) {
                    fix = Some(Some(f));
                }
                ui.add_space(8.0);
            }
            self.facts(ui);
            if let Some(n) = self.reco_offer {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(fmt(self.t(if n == 1 { "hero_reco_one" } else { "hero_reco" }), &[&n.to_string()])).font(desc()).color(c::TEXT));
                    if ui.add_enabled_ui(self.hw.is_some(), |ui| button(ui, self.t("b_reco"), false, 0.0, CTL_H_SM)).inner.clicked() {
                        fix = Some(None);
                    }
                });
                ui.add_space(8.0);
            }
            // The suggestion applied by itself at the first PLAY: said, until Graphics is opened.
            if self.s.get("reco_auto") == "1" {
                ui.add(egui::Label::new(RichText::new(self.t("reco_auto_note")).font(desc()).color(c::SUB)).wrap());
                ui.add_space(8.0);
            }
            // After an update or another driver: PLAY prepares the shaders first (never by itself here).
            if ok && self.prepare_waits() {
                ui.add(egui::Label::new(RichText::new(self.t("hero_prepare")).font(desc()).color(c::TEXT)).wrap());
                ui.add_space(8.0);
            }
            ui.add_space(4.0);
            let busy = self.preparing.is_some() || self.task.is_some();
            // What this folder lacks of the DLLs, at once (the one download a new folder needs): the
            // block's one button. The shaders' preparation only where it is due (else on Performance).
            let sets = self.missing_sets();
            let get = !sets.is_empty() && self.root.layer.is_some();
            let prepare = ok && self.prepare_waits();
            if get || prepare {
                ui.horizontal(|ui| {
                    if get && ui.add_enabled_ui(!busy, |ui| button(ui, self.t("hero_get"), true, 0.0, CTL_H)).inner.on_hover_text(self.t("hero_get_tip")).clicked() {
                        self.start_task(Work::Deps(sets));
                    }
                    let tip = if self.more_of("t_prepare_note").is_empty() { self.t("t_prepare_note") } else { self.more_of("t_prepare_note") };
                    if prepare && ui.add_enabled_ui(!busy, |ui| button(ui, self.t("t_prepare"), !get, 0.0, CTL_H)).inner.on_hover_text(tip).clicked() {
                        self.prepare_shaders();
                    }
                });
            }
        });
        match fix {
            Some(Some(f)) => self.apply_fix(f),
            Some(None) => self.open_reco(),
            None => {}
        }
        // Behind what was laid out: the block and the mark.
        let rect = Rect::from_min_max(pos2(ui.min_rect().left(), top), pos2(ui.min_rect().left() + width, inner.response.rect.bottom()));
        // One flat colour (no gradient), the red bar at its left.
        let mut shapes = vec![egui::Shape::rect_filled(rect, 0.0, c::HERO)];
        let mark = Rect::from_center_size(pos2(rect.right() - 90.0, rect.center().y), vec2(150.0, 176.0));
        shapes.extend(super::brand::mark_shapes(mark).into_iter().map(|mut shape| {
            if let egui::Shape::Path(path) = &mut shape {
                path.fill = path.fill.gamma_multiply(0.14);
            }
            shape
        }));
        shapes.push(egui::Shape::rect_filled(Rect::from_min_size(rect.left_top(), vec2(3.0, rect.height())), 0.0, c::ACCENT));
        ui.painter().set(back, egui::Shape::Vec(shapes));
        ui.add_space(8.0);
    }

    /// The block's answer to "what is missing?": the first three of the status's problems
    /// (what stops the game first), each with its fix where the block's own button is not it (the
    /// files it fetches); their words whole, on two lines where they need it. The fix clicked.
    fn hero_missing(&mut self, ui: &mut egui::Ui) -> Option<Fix> {
        let rows = hero_rows(self.status_rows());
        let busy = self.task.is_some();
        // What the block's own button fetches: those rows need no button of their own.
        let covered = if self.root.layer.is_some() { self.missing_sets() } else { Vec::new() };
        let mut clicked = None;
        for row in &rows {
            let fix = row_fix(row.fix, &covered);
            egui::Sides::new().shrink_left().spacing(SP_MD).show(
                ui,
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(10.0, CTL_H_SM), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.5, row.dot.color());
                        ui.label(RichText::new(self.t(row.key)).font(body()).color(c::TEXT));
                        if !row.value.is_empty() {
                            ui.add(egui::Label::new(RichText::new(&row.value).font(desc()).color(c::SUB)).wrap());
                        }
                    });
                },
                |ui| {
                    if let Some(f) = fix {
                        let label = self.fix_label(f);
                        if ui.add_enabled_ui(!busy || f == Fix::Browse, |ui| button(ui, label, false, 0.0, CTL_H_SM)).inner.clicked() {
                            clicked = Some(f);
                        }
                    }
                },
            );
        }
        clicked
    }

    /// The PC's facts in one line, a "·" between them; a dot only where there is a state to
    /// show (the driver: fine, or old).
    fn facts(&mut self, ui: &mut egui::Ui) {
        // Nothing until the PC is read: the console's name alone read as a stray line.
        if self.hw.is_none() {
            return;
        }
        let mut facts: Vec<(String, Option<Color32>)> = Vec::new();
        if let Some(hw) = &self.hw {
            facts.push((hw.gpu.clone(), None));
            if hw.vram_gb > 0.0 {
                facts.push((format!("{:.0} GB VRAM", hw.vram_gb), None));
            }
            facts.push((format!("{:.0} GB RAM", hw.ram_gb), None));
            facts.push((format!("{}x{}  {} Hz", hw.screen_w, hw.screen_h, hw.hz), None));
            if let Some(d) = &hw.driver {
                let old = d.age_days() > system::DRIVER_OLD_DAYS;
                facts.push((format!("{} {}", self.t("hero_driver"), d.month_year()), Some(if old { c::WARN } else { c::GOOD })));
            }
        }
        facts.push((self.label_of("console", self.s.get("console")), None));
        // One wrapping line, each fact kept together.
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = ui.available_width();
        let text = |color| egui::TextFormat { font_id: small(), color, ..Default::default() };
        for (n, (f, dot)) in facts.iter().enumerate() {
            if n > 0 {
                // A line breaks after a "·", not before it.
                job.append("\u{00A0}\u{00B7} ", 0.0, text(c::DIM));
            }
            if let Some(dot) = dot {
                job.append("\u{25CF}\u{00A0}", 0.0, text(*dot));
            }
            job.append(&f.replace(' ', "\u{00A0}"), 0.0, text(c::SUB));
        }
        ui.label(job);
        ui.add_space(10.0);
    }

    /// A new version, under Home's block: said in its own strip, its notes and its update at the right
    /// (the update the strip's red button only where nothing is missing; Settings has the other versions).
    fn update_strip(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.check.release() else { return };
        let mut label = fmt(self.t("b_update"), &[&r.version_text()]);
        if r.is_test() {
            label = format!("{label} ({})", self.t("upd_tests"));
        }
        let (url, said) = (r.notes_url(), fmt(self.t("home_upd"), &[&r.version_text()]));
        let busy = self.preparing.is_some() || self.task.is_some();
        // Red only where the block above has no main button of its own (one red at a time).
        let first = self.ok() && !self.prepare_waits();
        egui::Frame::new().fill(c::CARD).stroke(Stroke::new(1.0, c::CARD_LINE)).corner_radius(CornerRadius::same(R_MD)).inner_margin(egui::Margin::symmetric(16, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if ui.available_width() < 540.0 {
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.5, c::ACCENT);
                    ui.add(egui::Label::new(RichText::new(&said).font(body()).color(c::TEXT)).wrap());
                });
                ui.add_space(SP_SM);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled_ui(!busy, |ui| button(ui, &label, first, 0.0, CTL_H_SM)).inner.on_hover_text(self.t("home_upd_note")).clicked() {
                        self.on_update();
                    }
                    if button(ui, self.t("b_notes"), false, 0.0, CTL_H_SM).clicked() {
                        paths::open(&url);
                    }
                });
            } else {
                egui::Sides::new().shrink_left().spacing(SP_MD).show(
                    ui,
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let (dot, _) = ui.allocate_exact_size(vec2(10.0, CTL_H_SM), Sense::hover());
                            ui.painter().circle_filled(dot.center(), 4.5, c::ACCENT);
                            ui.add(egui::Label::new(RichText::new(&said).font(body()).color(c::TEXT)).wrap());
                        });
                    },
                    |ui| {
                        // Right to left: the update rightmost.
                        if ui.add_enabled_ui(!busy, |ui| button(ui, &label, first, 0.0, CTL_H_SM)).inner.on_hover_text(self.t("home_upd_note")).clicked() {
                            self.on_update();
                        }
                        if button(ui, self.t("b_notes"), false, 0.0, CTL_H_SM).clicked() {
                            paths::open(&url);
                        }
                    },
                );
            }
        });
        ui.add_space(8.0);
    }

    /// What was found at the start (saves elsewhere, the last crash): a card each under the block,
    /// its words and its two answers; answered, it goes.
    fn notices(&mut self, ui: &mut egui::Ui) {
        let mut answered = None;
        for (n, notice) in self.notices.iter().enumerate() {
            let (words, edge, yes, no) = match notice {
                Notice::Saves(words, _) => (words.as_str(), c::SUB, "b_saves_copy", "b_not_now"),
                Notice::Crash(words, ..) => (words.as_str(), c::WARN, "b_crash_report", "b_dismiss"),
                Notice::Rate => (self.t("rate_default_now"), c::SUB, "tab_graphics", "b_dismiss"),
            };
            let frame = egui::Frame::new().fill(c::CARD).stroke(Stroke::new(1.0, c::CARD_LINE)).corner_radius(CornerRadius::same(R_MD)).inner_margin(egui::Margin { left: 18, right: 16, top: 12, bottom: 12 });
            let shown = frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new(words).font(desc()).color(c::TEXT)).wrap());
                ui.add_space(SP_SM);
                ui.horizontal(|ui| {
                    if button(ui, self.t(yes), false, 0.0, CTL_H_SM).clicked() {
                        answered = Some((n, true));
                    }
                    if button(ui, self.t(no), false, 0.0, CTL_H_SM).clicked() {
                        answered = Some((n, false));
                    }
                });
            });
            let r = shown.response.rect;
            ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(3.0, r.height())), CornerRadius { nw: R_MD, sw: R_MD, ne: 0, se: 0 }, edge);
            ui.add_space(8.0);
        }
        if let Some((n, yes)) = answered {
            let then = match self.notices.remove(n) {
                // Copied only after a look again (saves here by now are asked about first).
                Notice::Saves(_, folder) if yes => {
                    self.copy_saves_from(folder);
                    Then::Nothing
                }
                Notice::Saves(..) => Then::Saves(None),
                Notice::Crash(_, crash, when) if yes => Then::Report(crash, when),
                Notice::Crash(..) => Then::Nothing,
                Notice::Rate if yes => {
                    self.page = GRAPHICS;
                    Then::Nothing
                }
                Notice::Rate => Then::Nothing,
            };
            let ctx = ui.ctx().clone();
            self.run(then, &ctx);
        }
    }

    pub(super) fn page_graphics(&mut self, ui: &mut egui::Ui) {
        // Home's word on the suggestion applied by itself: seen once Graphics is open.
        if self.s.get("reco_auto") == "1" {
            self.s.set("reco_auto", "2");
        }
        // The profile is of the whole page: over its sub-tabs, whichever is open.
        self.profile_card(ui);
        ui.add_space(SP_MD);
        match self.sub_tabs(ui, GRAPHICS) {
            PART_IMAGE => self.page_display(ui),
            PART_UPSCALING => {
                self.upscaling(ui);
                self.frame_tools(ui);
            }
            PART_QUALITY => {
                self.quality(ui);
                self.distances(ui);
                self.ray_tracing(ui);
            }
            _ => self.game_options(ui, false),
        }
    }

    /// The width of a page's buttons, so that they are all as wide: the widest words of `keys` (120 at
    /// the least).
    pub(super) fn buttons_w(&self, ui: &egui::Ui, keys: &[&str]) -> f32 {
        keys.iter().map(|k| text_width(ui, self.t(k), body()) + 36.0).fold(120.0, f32::max)
    }
}

/// A row's fix in Home's block: none where the block's own button fetches it (`covered`: what
/// "Get what is missing" downloads, XeSS among it since 2.0), else its own (Streamline, SDL, and a
/// file not missing from the bundle: the block's button is not there).
fn row_fix(fix: Option<Fix>, covered: &[deps::Set]) -> Option<Fix> {
    fix.filter(|f| !matches!(f, Fix::Get(s) if covered.contains(s)))
}

/// The status rows Home's block lists: its problems, what stops the game (red) before what is
/// worth a look (yellow), the first three.
fn hero_rows(rows: Vec<StatusRow>) -> Vec<StatusRow> {
    let mut rows: Vec<StatusRow> = rows.into_iter().filter(|r| r.dot != Dot::Good).collect();
    rows.sort_by_key(|r| r.dot != Dot::Bad);
    rows.truncate(3);
    rows
}

/// The pages' ids of the launcher before 1.8.5 (`last_tab` in `launcher.ini`), as the page now
/// holding each.
pub(super) fn page_of_old(id: &str) -> Option<&'static str> {
    Some(match id {
        "game" => "home",
        // The game's options (F10) had a page; they are Graphics' last sub-tab.
        "display" | "quality" | "options" => "graphics",
        "controls" => "controls",
        "mods" => "game_mods",
        "advanced" => "performance",
        "tools" => "support",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_old_page_opens_the_page_that_holds_it_now() {
        let now = [
            ("game", HOME),
            ("display", GRAPHICS),
            ("quality", GRAPHICS),
            ("controls", CONTROLS),
            ("options", GRAPHICS),
            ("advanced", PERFORMANCE),
            ("mods", MODS),
            ("tools", SUPPORT),
        ];
        for (old, page) in now {
            assert_eq!(page_of_old(old), Some(PAGES[page].0), "{old}");
        }
        // The ids of the pages of now are their own (Support is still one).
        for (id, _, _) in PAGES.iter().filter(|p| p.0 != "controls") {
            assert_eq!(page_of_old(id), None, "{id}");
        }
    }

    /// UX-1: Home's block lists what stops the game before what is worth a look, three at most,
    /// nothing that is fine.
    #[test]
    fn homes_block_lists_the_blocking_problems_first() {
        let row = |key: &'static str, dot: Dot| StatusRow { key, dot, value: String::new(), tip: String::new(), fix: None };
        let rows = vec![
            row("st_layer", Dot::Good),
            row("st_fsr", Dot::Warn),
            row("st_agility", Dot::Bad),
            row("st_xess", Dot::Warn),
            row("st_game", Dot::Bad),
            row("st_cache", Dot::Good),
        ];
        let keys: Vec<&str> = hero_rows(rows).iter().map(|r| r.key).collect();
        assert_eq!(keys, ["st_agility", "st_game", "st_fsr"]);
        assert!(hero_rows(vec![row("st_layer", Dot::Good)]).is_empty());
    }

    /// Home's block drops a row's Get where its own button fetches that file, and only there.
    #[test]
    fn a_rows_get_is_dropped_only_where_the_main_button_fetches_it() {
        use deps::Set::{Agility, Fsr, Streamline, Xess};
        // The bundle with XeSS (2.0): its row has no button of its own either.
        let covered = [Agility, Fsr, Xess];
        assert_eq!(row_fix(Some(Fix::Get(Agility)), &covered), None);
        assert_eq!(row_fix(Some(Fix::Get(Fsr)), &covered), None);
        assert_eq!(row_fix(Some(Fix::Get(Xess)), &covered), None);
        // XeSS here already, FSR missing: only FSR's is the block's.
        assert_eq!(row_fix(Some(Fix::Get(Xess)), &[Fsr]), Some(Fix::Get(Xess)));
        assert_eq!(row_fix(Some(Fix::Get(Streamline)), &covered), Some(Fix::Get(Streamline)));
        assert_eq!(row_fix(Some(Fix::Browse), &covered), Some(Fix::Browse));
        // Nothing fetched by the block (no layer, or nothing it fetches): every row keeps its own.
        assert_eq!(row_fix(Some(Fix::Get(Agility)), &[]), Some(Fix::Get(Agility)));
        assert_eq!(row_fix(None, &covered), None);
    }

    #[test]
    fn lists_of_number_steps_become_sliders() {
        let list = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<String>>();
        // A field of view: the default, then 80 to 120 in fives.
        assert_eq!(slider_steps(&list(&["default", "80", "85", "90", "95", "100"])), Some(vec![1, 2, 3, 4, 5]));
        assert_eq!(slider_steps(&list(&["0.5", "0.75", "1", "1.25"])), Some(vec![0, 1, 2, 3]));
        // Percentages (the crowd and traffic): their default, then 25 to 100 %.
        assert_eq!(slider_steps(&list(&["default", "25%", "50%", "75%", "100%"])), Some(vec![1, 2, 3, 4]));
        // Too few numbers, words among them, or out of order: a list.
        assert_eq!(slider_steps(&list(&["default", "30", "60", "120"])), None);
        assert_eq!(slider_steps(&list(&["off", "on", "1", "2", "3", "4"])), None);
        assert_eq!(slider_steps(&list(&["80", "100", "90", "110"])), None);
        assert_eq!(slider_steps(&list(&["windowed", "borderless"])), None);
    }

    #[test]
    fn narrow_update_strip_stacks_buttons_below_text_without_cramping() {
        let dir = std::env::temp_dir().join(format!("clancy-upd-strip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = paths::Root::at(&dir);
        let mut app = App::new(root, None, None);
        app.check = Check::New(update::release_of_tag("v3.1.18").unwrap());
        let ctx = egui::Context::default();
        fonts(&ctx, false);
        style(&ctx);
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_width(340.0);
                app.update_strip(ui);
            });
        });
        let expected = fmt(app.t("home_upd"), &["3.1.18"]);
        let mut label_rect = None;
        for clipped in &out.shapes {
            if let egui::Shape::Text(text) = &clipped.shape {
                if text.galley.job.text == expected {
                    label_rect = Some(text.galley.rect.translate(text.pos.to_vec2()));
                }
            }
        }
        out.textures_delta.clear();
        let rect = label_rect.expect("update banner text rendered");
        assert!(rect.height() < 48.0, "text wrapped too tall in narrow card: {rect:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
