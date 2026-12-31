//! The window's frame: top header bar (brand, search, changed, playtime, update, language),
//! optional progress strip when busy, and bottom navigation bar (8 tabs + full-height PLAY button).

use super::*;

/// Bottom navigation tab order (matches `Ctrl+1..8`).
const NAV_ORDER: [usize; 8] = [HOME, GRAPHICS, PERFORMANCE, CONTROLS, MODS, SAVES, SETTINGS, SUPPORT];

impl App {
    pub(super) fn toggle_card(&mut self, ui: &mut egui::Ui, key: &str, title: &str, note: &str, enabled: bool) {
        self.toggle_card_off(ui, key, title, note, if enabled { None } else { Some(("", None)) });
    }

    /// A row's reason to be off ([`Off`], a text key) as its words, with its fix's.
    pub(super) fn why(&self, off: Off) -> Option<Why<'static>> {
        off.map(|(key, fix)| Why { text: if key.is_empty() { "" } else { self.t(key) }, fix: fix.map(|f| self.fix_label(f)) })
    }

    /// The words of a fix's link.
    pub(super) fn fix_label(&self, fix: Fix) -> &'static str {
        self.t(match fix {
            Fix::Get(_) => "get_it",
            Fix::Browse => "browse",
            Fix::PageFile => "b_pagefile_short",
            Fix::Home => "tab_home",
        })
    }

    /// The rest of a note's words (`<note>_more`, the tip behind its "i"), empty where it has none.
    pub(super) fn more_of(&self, note: &str) -> &'static str {
        if note.is_empty() { "" } else { crate::texts::find(self.lang, &format!("{note}_more")).unwrap_or("") }
    }

    /// A page's standing note (a text key), with its "i" where it has more to say.
    pub(super) fn foot(&self, ui: &mut egui::Ui, note: &str) {
        foot_note_more(ui, self.t(note), self.more_of(note));
    }

    /// A row's note (a text key, none where empty) and the rest of it in a tip.
    pub(super) fn help_of<'a>(&self, note: &str, link: Option<(&'a str, &'a str)>) -> Help<'a> {
        if note.is_empty() {
            return Help { link, ..Help::default() };
        }
        Help { note: self.t(note), more: self.more_of(note), link }
    }

    /// A switch's row, off (and saying why) when `off` is given.
    pub(super) fn toggle_card_off(&mut self, ui: &mut egui::Ui, key: &str, title: &str, note: &str, off: Off) {
        self.toggle_card_link(ui, key, title, note, off, None);
    }

    /// [`Self::toggle_card_off`] with a credit's link (its words and address) at the end of the note.
    pub(super) fn toggle_card_link(&mut self, ui: &mut egui::Ui, key: &str, title: &str, note: &str, off: Off, link: Option<(&str, &str)>) {
        let (on, off_word) = (self.t("on"), self.t("off"));
        let mut v = self.s.on(key);
        let why = self.why(off);
        let cost = self.row_cost(key);
        let fixed = card_help(ui, self.t(title), self.help_of(note, link), why, |ui| {
            with_cost(ui, cost.as_ref().map(|c| c.words()), |ui| {
                toggle(ui, &mut v, on, off_word);
                cost.as_ref()?.at(key, if v { "on" } else { "off" })
            });
        });
        self.s.set(key, if v { "on" } else { "off" });
        if fixed && let Some((_, Some(fix))) = off {
            self.apply_fix(fix);
        }
    }

    pub(super) fn picker_card(&mut self, ui: &mut egui::Ui, key: &str, title: &str, note: &str, enabled: bool) -> bool {
        self.picker_card_off(ui, key, title, note, if enabled { None } else { Some(("", None)) })
    }

    /// A list's row, off (and saying why) when `off` is given; true when its choice changed.
    pub(super) fn picker_card_off(&mut self, ui: &mut egui::Ui, key: &str, title: &str, note: &str, off: Off) -> bool {
        let (values, labels) = self.choices(key);
        let mut cur = self.s.get(key).to_owned();
        if cur.starts_with("xess ") && !values.contains(&cur) && values.iter().any(|v| v == "xess 2x") {
            "xess 2x".clone_into(&mut cur);
            self.s.set(key, cur.as_str());
        }
        let mut changed = false;
        let steps = slider_steps(&values);
        let default_word = self.t("b_default");
        let why = self.why(off);
        let cost = self.row_cost(key);
        let fixed = card_help(ui, self.t(title), self.help_of(note, None), why, |ui| {
            with_cost(ui, cost.as_ref().map(|c| c.words()), |ui| {
                changed = match &steps {
                    Some(steps) => step_slider(ui, &values, &labels, steps, &mut cur, default_word),
                    None => picker(ui, key, &values, &labels, &mut cur, CTL_W),
                };
                cost.as_ref()?.at(key, &cur)
            });
        });
        if fixed && let Some((_, Some(fix))) = off {
            self.apply_fix(fix);
        }
        if changed || !values.contains(&cur) {
            if !values.contains(&cur) && !values.is_empty() {
                cur = values[0].clone();
            }
            self.s.set(key, cur);
        }
        changed
    }

    /// The launcher's language, a row of the Settings page.
    pub(super) fn language_row(&mut self, ui: &mut egui::Ui) {
        let mut lang_value = self.lang.code().to_owned();
        let langs: Vec<String> = Lang::ALL.iter().map(|l| l.code().to_owned()).collect();
        let names: Vec<String> = Lang::ALL.iter().map(|l| l.name().to_owned()).collect();
        let mut changed = false;
        card(ui, self.t("lang_title"), self.t("lang_tip"), true, |ui| {
            changed = picker(ui, "ui_language", &langs, &names, &mut lang_value, CTL_W);
        });
        if changed {
            self.s.set("ui_language", lang_value.as_str());
            self.lang = App::lang_of(&lang_value);
            if matches!(self.lang, Lang::ZhCn | Lang::ZhTw) {
                fonts(ui.ctx(), true);
            }
            self.lang_arg = None;
        }
    }

    /// Top header bar: compact brand mark + `CLANCY N.`, Search (Ctrl+K), Changed (N), Playtime,
    /// Version / Update status button, and compact Language picker.
    pub(super) fn header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.refresh_changed(ctx);
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, c::CARD_LINE));
        ui.horizontal_centered(|ui| {
            ui.add_space(14.0);
            let (mark_r, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
            super::brand::paint_mark(ui.painter(), mark_r);
            ui.add_space(4.0);
            ui.label(RichText::new("CLANCY N.").font(cond(12.5)).color(c::TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(12.0);
                // Compact language dropdown.
                let mut lang_value = self.lang.code().to_owned();
                let langs: Vec<String> = Lang::ALL.iter().map(|l| l.code().to_owned()).collect();
                let names: Vec<String> = Lang::ALL.iter().map(|l| l.name().to_owned()).collect();
                let prev = lang_value.clone();
                egui::ComboBox::from_id_salt("hdr_lang")
                    .selected_text(self.lang.name())
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for (val, label) in langs.iter().zip(names.iter()) {
                            ui.selectable_value(&mut lang_value, val.clone(), label);
                        }
                    });
                if lang_value != prev {
                    self.s.set("ui_language", lang_value.as_str());
                    self.lang = App::lang_of(&lang_value);
                    if matches!(self.lang, Lang::ZhCn | Lang::ZhTw) {
                        fonts(ctx, true);
                    }
                    self.lang_arg = None;
                }
                ui.add_space(6.0);
                // Version / Update button.
                let has_new = self.check.release().is_some();
                let ver_text = match self.check.release() {
                    Some(r) => format!("\u{25CF} v{} \u{2192} v{}", self.root.version, r.version_text()),
                    None => format!("v{} \u{b7} {}", self.root.version, self.t("b_check")),
                };
                let ver_btn = ui.add(
                    egui::Button::new(RichText::new(ver_text).font(small()).color(if has_new { c::ACCENT_TEXT } else { c::NAV_TEXT }))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(R_SM)),
                );
                if ver_btn.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    if has_new {
                        self.page = SETTINGS;
                    } else if self.task.is_none() && !matches!(self.check, Check::Dev | Check::Checking { .. }) {
                        self.start_check(true);
                        self.page = SETTINGS;
                    }
                }
                ui.add_space(4.0);
                // Live Playtime button -> opens session history modal.
                let pt = self.playtime.snapshot(std::time::Instant::now());
                let pt_short = crate::playtime::format_total(pt.total_secs);
                let pt_btn = ui.add(
                    egui::Button::new(RichText::new(pt_short).font(small()).color(if pt.session_secs.is_some() { c::GOOD } else { c::NAV_TEXT }))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(R_SM)),
                );
                if pt_btn.on_hover_text(self.t("playtime_tip")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.show_playtime_history = true;
                }
                ui.add_space(4.0);
                // Changed (N) button.
                let count = self.changed_count();
                let chg_label = fmt(self.t("chg_title"), &[&count.to_string()]);
                let chg_btn = ui.add(
                    egui::Button::new(RichText::new(chg_label).font(small()).color(if count > 0 { c::TEXT } else { c::NAV_TEXT }))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(R_SM)),
                );
                if chg_btn.on_hover_text(self.t("chg_tip")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.open_changed_panel(ctx);
                }
                ui.add_space(4.0);
                // Search (Ctrl+K) button.
                let search_label = format!("{} (Ctrl+K)", self.t("search_open"));
                let search_btn = ui.add(
                    egui::Button::new(RichText::new(search_label).font(small()).color(c::NAV_TEXT))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(R_SM)),
                );
                if search_btn.on_hover_text(self.t("search_tip")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.open_search(ctx);
                }
            });
        });
    }

    /// Slim progress strip shown directly above the bottom navigation bar while a task or shader
    /// preparation is running.
    pub(super) fn progress_strip(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, c::CARD_LINE));
        let mut skip = false;
        let left = rect.left() + 18.0;
        let mut bar_frac = None;
        let text = if let Some(task) = &self.task {
            let words = task.progress.lock().map(|p| p.clone()).unwrap_or_default();
            bar_frac = progress_fraction(&words);
            format!("\u{2026} {words}")
        } else if let Some(p) = &self.preparing {
            let (words, done) = self.prepare_words(p);
            bar_frac = done;
            format!("\u{2026} {words}")
        } else {
            String::new()
        };
        ui.horizontal_centered(|ui| {
            ui.add_space(left - rect.left());
            ui.label(RichText::new(text).font(small()).color(c::TEXT));
            if let Some(p) = &self.preparing {
                let stop_none = p.stop.is_none();
                let tip = self.t(if p.native { "eng_skip_tip" } else { "prep_skip_tip" });
                let label = self.t("b_skip");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(16.0);
                    ui.add_enabled_ui(stop_none, |ui| {
                        skip = button(ui, label, false, 0.0, 24.0).on_hover_text(tip).clicked();
                    });
                });
            }
        });
        if let Some(frac) = bar_frac {
            let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 3.0), pos2(rect.left() + rect.width() * frac.clamp(0.0, 1.0), rect.bottom()));
            ui.painter().rect_filled(bar, CornerRadius::ZERO, c::ACCENT);
        }
        if skip {
            self.skip_prepare();
        }
    }

    /// Bottom navigation bar: 8 horizontal icon-above-label tabs on the left, full-height crimson
    /// PLAY button on the right with subtitle and white bottom progress bar.
    pub(super) fn footer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, c::CARD_LINE));
        let play_w = (rect.width() * 0.22).clamp(190.0, 260.0);
        let play_rect = Rect::from_min_max(pos2(rect.right() - play_w, rect.top() + 1.0), rect.max);
        let nav_rect = Rect::from_min_max(rect.min, pos2(play_rect.left(), rect.bottom()));

        // 8 horizontal tabs evenly dividing `nav_rect`.
        let tab_w = nav_rect.width() / NAV_ORDER.len() as f32;
        for (i, &page) in NAV_ORDER.iter().enumerate() {
            let r = Rect::from_min_size(pos2(nav_rect.left() + tab_w * i as f32, nav_rect.top() + 1.0), vec2(tab_w, nav_rect.height() - 1.0));
            self.nav_tab(ui, page, i, r);
        }

        // Full-height crimson PLAY button.
        let preparing = self.preparing.as_ref().is_some_and(|p| !p.behind);
        let ending = !self.running.1.is_empty() && self.preparing.is_none();
        let play_label = if ending {
            self.t("end_game")
        } else if self.task.is_some() || preparing {
            self.t("play_wait")
        } else {
            self.t("play")
        };
        let enabled = self.root.layer.is_some() && self.task.is_none() && !preparing && !self.prep.asking();
        let resp = ui.interact(play_rect, ui.scope_id().with("play_big"), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, play_label));
        let fill = if !enabled {
            c::OFF
        } else if ending {
            if resp.hovered() { Color32::from_rgb(0x8E, 0x24, 0x2B) } else { Color32::from_rgb(0x70, 0x1D, 0x22) }
        } else if resp.is_pointer_button_down_on() {
            c::ACCENT_DOWN
        } else if resp.hovered() {
            c::ACCENT_HOVER
        } else {
            c::ACCENT
        };
        ui.painter().rect_filled(play_rect, CornerRadius::ZERO, fill);
        if resp.has_focus() {
            ui.painter().rect_stroke(play_rect.shrink(2.0), CornerRadius::ZERO, Stroke::new(2.0, c::WHITE), StrokeKind::Inside);
        }
        let sub = if ending {
            self.t("playtime_active").to_owned()
        } else if let Some(task) = &self.task {
            task.progress.lock().map(|p| p.clone()).unwrap_or_default()
        } else if let Some(p) = &self.preparing {
            self.prepare_words(p).0
        } else {
            format!("Enter \u{b7} {}", self.s.get("console"))
        };
        let color = if enabled { c::WHITE } else { c::SUB };
        paint_text(ui, pos2(play_rect.center().x, play_rect.center().y - 9.0), Align2::CENTER_CENTER, play_label, cond(22.0), color);
        paint_text(ui, pos2(play_rect.center().x, play_rect.center().y + 18.0), Align2::CENTER_CENTER, &sub, small(), Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0xCC));
        // Thin white progress bar at the bottom of PLAY when busy.
        let frac = if let Some(task) = &self.task {
            task.progress.lock().ok().and_then(|p| progress_fraction(&p))
        } else if let Some(p) = &self.preparing {
            self.prepare_words(p).1
        } else {
            None
        };
        if let Some(f) = frac {
            let bar = Rect::from_min_max(pos2(play_rect.left(), play_rect.bottom() - 6.0), pos2(play_rect.left() + play_rect.width() * f.clamp(0.0, 1.0), play_rect.bottom()));
            ui.painter().rect_filled(bar, CornerRadius::ZERO, c::WHITE);
        }
        let clicked = enabled && resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(self.t(if ending { "end_game_tip" } else { "play_tip" })).clicked();
        if clicked && ending {
            self.ask_verb(self.t("m_end_game"), "b_end_now", Then::EndOnly(self.running.1.clone()));
        } else if clicked {
            self.play(ctx, 0);
        }
    }

    fn nav_tab(&mut self, ui: &mut egui::Ui, page: usize, slot: usize, r: Rect) {
        let (_, key, glyph) = PAGES[page];
        let sel = self.page == page;
        let has_new = page == SETTINGS && self.check.release().is_some();
        let name = if has_new {
            format!("{}. {}", self.t(key), fmt(self.t("home_upd"), &[&self.check.release().unwrap().version_text()]))
        } else {
            self.t(key).to_owned()
        };
        let tip = fmt(self.t("nav_tip"), &[&format!("Ctrl+{}", slot + 1)]);
        let resp = ui.interact(r, ui.scope_id().with(("nav", page)), Sense::click()).on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, sel, &name));
        if resp.clicked() {
            if page == MODS && self.page != MODS {
                self.first_mods_tab();
            }
            self.page = page;
        }
        let p = ui.painter();
        if sel {
            p.rect_filled(r, CornerRadius::ZERO, c::NAV_SEL);
            p.rect_filled(Rect::from_min_size(r.left_top(), vec2(r.width(), 3.0)), CornerRadius::ZERO, c::ACCENT);
        } else if resp.hovered() {
            p.rect_filled(r, CornerRadius::ZERO, c::NAV_HOVER);
        }
        if resp.has_focus() {
            p.rect_stroke(r.shrink(2.0), CornerRadius::same(R_SM), Stroke::new(1.5, c::FOCUS), StrokeKind::Inside);
        }
        if has_new {
            p.circle_filled(pos2(r.right() - 12.0, r.top() + 12.0), 4.0, c::ACCENT_BAR);
        }
        let ink = if sel || resp.hovered() { c::TEXT } else { c::SUB };
        paint_text(ui, pos2(r.center().x, r.center().y - 11.0), Align2::CENTER_CENTER, &glyph.to_string(), icon(14.5), ink);
        paint_text(ui, pos2(r.center().x, r.center().y + 15.0), Align2::CENTER_CENTER, self.t(key), small(), ink);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::folder;
    use super::*;

    fn shell(app: &mut App, ctx: &egui::Context, width: f32, height: f32) -> Vec<(egui::Role, String, Rect)> {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            egui::Panel::top("header").exact_size(40.0).frame(egui::Frame::new().fill(c::HEADER)).show(ui, |ui| app.header(ui, ctx));
            egui::Panel::bottom("footer").exact_size(84.0).frame(egui::Frame::new().fill(c::BASE)).show(ui, |ui| app.footer(ui, ctx));
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.map(|u| u.nodes).unwrap_or_default();
        nodes
            .iter()
            .filter_map(|(_, n)| {
                let b = n.bounds()?;
                Some((n.role(), n.label()?.to_owned(), Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32))))
            })
            .collect()
    }

    #[test]
    fn the_bottom_nav_and_play_button_hold_all_eight_pages_without_overlap() {
        let (dir, mut app) = folder("new-shell-nav");
        app.opts.cat = Some((app.lang, None));
        let ctx = egui::Context::default();
        fonts(&ctx, true);
        style(&ctx);
        ctx.enable_accesskit();
        for lang in [Lang::En, Lang::Pt] {
            app.lang = lang;
            app.opts.cat = Some((lang, None));
            for (w, h) in [(860.0, 560.0), (1140.0, 720.0), (1280.0, 760.0)] {
                let _ = shell(&mut app, &ctx, w, h);
                let nodes = shell(&mut app, &ctx, w, h);
                let tabs: Vec<Rect> = NAV_ORDER
                    .iter()
                    .map(|&p| {
                        let name = app.t(PAGES[p].1);
                        nodes.iter().find(|(r, n, _)| *r == egui::Role::Tab && n == name).map(|(_, _, rect)| *rect).unwrap_or_else(|| panic!("{} {w}x{h}: missing tab {name}", lang.code()))
                    })
                    .collect();
                let play = nodes
                    .iter()
                    .find(|(r, n, _)| *r == egui::Role::Button && n == app.t("play"))
                    .map(|(_, _, rect)| *rect)
                    .expect("PLAY button");
                for (i, a) in tabs.iter().enumerate() {
                    assert!(!a.shrink(0.5).intersects(play.shrink(0.5)), "{} {w}x{h}: tab {i} overlaps PLAY", lang.code());
                    for (j, b) in tabs.iter().enumerate().skip(i + 1) {
                        assert!(!a.shrink(0.5).intersects(b.shrink(0.5)), "{} {w}x{h}: tab {i} overlaps tab {j}", lang.code());
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_status_names_the_first_thing_play_lacks() {
        assert_eq!(first_missing(false, false, false, false), Some("st_layer"));
        assert_eq!(first_missing(true, false, false, false), Some("st_game"));
        assert_eq!(first_missing(true, true, false, false), Some("st_memory"));
        assert_eq!(first_missing(true, true, true, false), Some("st_agility"));
        assert_eq!(first_missing(true, true, true, true), None);
    }
}
