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

    /// Top header bar (acts as the unified borderless window titlebar): compact brand mark +
    /// `CLANCY N.`, draggable spacer, Search (Ctrl+K), Changed (N), Playtime, Version / Update
    /// button, Language picker, and native-style Minimize / Maximize-Restore / Close controls.
    pub(super) fn header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.refresh_changed(ctx);
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, c::CARD_LINE));
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let mut controls_left = rect.right();
        ui.horizontal_centered(|ui| {
            ui.add_space(14.0);
            let (mark_r, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
            super::brand::paint_mark(ui.painter(), mark_r);
            ui.add_space(4.0);
            ui.label(RichText::new("CLANCY N.").font(cond(12.5)).color(c::TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // Integrated window controls flush against the top-right edge.
                let btn_sz = vec2(42.0, rect.height());
                let (close_r, close_resp) = ui.allocate_exact_size(btn_sz, Sense::click());
                close_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, self.t("win_close")));
                if close_resp.hovered() {
                    ui.painter().rect_filled(close_r, CornerRadius::ZERO, Color32::from_rgb(0xC4, 0x2B, 0x1C));
                }
                let x_col = if close_resp.hovered() { c::WHITE } else { c::NAV_TEXT };
                let xc = close_r.center();
                let xo = 5.0;
                ui.painter().line_segment([pos2(xc.x - xo, xc.y - xo), pos2(xc.x + xo, xc.y + xo)], Stroke::new(1.3, x_col));
                ui.painter().line_segment([pos2(xc.x + xo, xc.y - xo), pos2(xc.x - xo, xc.y + xo)], Stroke::new(1.3, x_col));
                if close_resp.on_hover_text(self.t("win_close")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }

                let (max_r, max_resp) = ui.allocate_exact_size(btn_sz, Sense::click());
                let max_lbl = self.t(if maximized { "win_restore" } else { "win_max" });
                max_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, max_lbl));
                if max_resp.hovered() {
                    ui.painter().rect_filled(max_r, CornerRadius::ZERO, c::NAV_HOVER);
                }
                let m_col = if max_resp.hovered() { c::TEXT } else { c::NAV_TEXT };
                let mc = max_r.center();
                if maximized {
                    let back = Rect::from_center_size(pos2(mc.x + 1.5, mc.y - 1.5), vec2(8.0, 8.0));
                    let front = Rect::from_center_size(pos2(mc.x - 1.5, mc.y + 1.5), vec2(8.0, 8.0));
                    ui.painter().rect_stroke(back, CornerRadius::ZERO, Stroke::new(1.1, m_col), StrokeKind::Middle);
                    ui.painter().rect_filled(front, CornerRadius::ZERO, if max_resp.hovered() { c::NAV_HOVER } else { c::HEADER });
                    ui.painter().rect_stroke(front, CornerRadius::ZERO, Stroke::new(1.1, m_col), StrokeKind::Middle);
                } else {
                    let sq = Rect::from_center_size(mc, vec2(9.5, 9.5));
                    ui.painter().rect_stroke(sq, CornerRadius::ZERO, Stroke::new(1.2, m_col), StrokeKind::Middle);
                }
                if max_resp.on_hover_text(max_lbl).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }

                let (min_r, min_resp) = ui.allocate_exact_size(btn_sz, Sense::click());
                min_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, self.t("win_min")));
                if min_resp.hovered() {
                    ui.painter().rect_filled(min_r, CornerRadius::ZERO, c::NAV_HOVER);
                }
                let nc = min_r.center();
                ui.painter().line_segment(
                    [pos2(nc.x - 5.0, nc.y + 0.5), pos2(nc.x + 5.0, nc.y + 0.5)],
                    Stroke::new(1.2, if min_resp.hovered() { c::TEXT } else { c::NAV_TEXT }),
                );
                if min_resp.on_hover_text(self.t("win_min")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }

                // Subtle divider between window controls and launcher header actions.
                let (div_r, _) = ui.allocate_exact_size(vec2(1.0, 18.0), Sense::hover());
                ui.painter().vline(div_r.center().x, div_r.y_range(), Stroke::new(1.0, c::CARD_LINE));
                ui.add_space(10.0);

                // Compact language dropdown.
                let mut lang_value = self.lang.code().to_owned();
                let langs: Vec<String> = Lang::ALL.iter().map(|l| l.code().to_owned()).collect();
                let names: Vec<String> = Lang::ALL.iter().map(|l| l.name().to_owned()).collect();
                let prev = lang_value.clone();
                let lang_r = egui::ComboBox::from_id_salt("hdr_lang")
                    .selected_text(self.lang.name())
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for (val, label) in langs.iter().zip(names.iter()) {
                            ui.selectable_value(&mut lang_value, val.clone(), label);
                        }
                    });
                controls_left = controls_left.min(lang_r.response.rect.left());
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
                controls_left = controls_left.min(ver_btn.rect.left());
                if ver_btn
                    .on_hover_text(fmt(self.t("ver_base_clancy"), &[paths::BASE_VERSION]))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    if has_new {
                        self.page = SETTINGS;
                        self.subs[SETTINGS] = PART_SETTINGS_LAUNCHER;
                    } else if self.task.is_none() && !matches!(self.check, Check::Dev | Check::Checking { .. }) {
                        self.start_check(true);
                        self.page = SETTINGS;
                        self.subs[SETTINGS] = PART_SETTINGS_LAUNCHER;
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
                controls_left = controls_left.min(pt_btn.rect.left());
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
                controls_left = controls_left.min(chg_btn.rect.left());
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
                controls_left = controls_left.min(search_btn.rect.left());
                if search_btn.on_hover_text(self.t("search_tip")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.open_search(ctx);
                }
            });
        });
        // Brand + empty header space acts as a native draggable titlebar.
        let drag_right = (controls_left - 8.0).max(rect.left() + 120.0);
        let drag_rect = Rect::from_min_max(rect.min, pos2(drag_right, rect.bottom()));
        let drag = ui.interact(drag_rect, ui.scope_id().with("titlebar_drag"), Sense::click_and_drag());
        if drag.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
    }

    /// Subtle 1px outer border and invisible 6px edge resize handles for the borderless window
    /// when not maximized.
    pub(super) fn window_frame_edges(&self, ctx: &egui::Context) {
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if maximized {
            return;
        }
        let screen = ctx.content_rect();
        let border = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("win_border")));
        border.rect_stroke(screen.shrink(0.5), CornerRadius::ZERO, Stroke::new(1.0, c::CARD_LINE), StrokeKind::Inside);
        if !self.dialogs.is_empty() || egui::Popup::is_any_open(ctx) {
            return;
        }
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
        let edge = 6.0;
        let left = pos.x <= screen.left() + edge;
        let right = pos.x >= screen.right() - edge;
        let top = pos.y <= screen.top() + edge;
        let bottom = pos.y >= screen.bottom() - edge;
        let dir = match (left, right, top, bottom) {
            (true, _, true, _) => Some((egui::ResizeDirection::NorthWest, egui::CursorIcon::ResizeNwSe)),
            (_, true, true, _) => Some((egui::ResizeDirection::NorthEast, egui::CursorIcon::ResizeNeSw)),
            (true, _, _, true) => Some((egui::ResizeDirection::SouthWest, egui::CursorIcon::ResizeNeSw)),
            (_, true, _, true) => Some((egui::ResizeDirection::SouthEast, egui::CursorIcon::ResizeNwSe)),
            (true, _, _, _) => Some((egui::ResizeDirection::West, egui::CursorIcon::ResizeHorizontal)),
            (_, true, _, _) => Some((egui::ResizeDirection::East, egui::CursorIcon::ResizeHorizontal)),
            (_, _, true, _) => Some((egui::ResizeDirection::North, egui::CursorIcon::ResizeVertical)),
            (_, _, _, true) => Some((egui::ResizeDirection::South, egui::CursorIcon::ResizeVertical)),
            _ => None,
        };
        if let Some((resize_dir, cursor)) = dir {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(resize_dir));
            }
        }
    }

    /// Slim progress strip shown directly above the bottom navigation bar while a task or shader
    /// preparation is running.
    pub(super) fn progress_strip(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, c::CARD_LINE));
        let mut skip = false;
        let mut stop_compile = false;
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
                let show_skip = p.then_play;
                let tip = self.t(if p.native { "eng_skip_tip" } else { "prep_skip_tip" });
                let skip_label = self.t("b_skip");
                let stop_label = self.t("b_stop_compile");
                let stop_tip = self.t("stop_compile_tip");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(16.0);
                    stop_compile = button(ui, stop_label, false, 0.0, 24.0).on_hover_text(stop_tip).clicked();
                    if show_skip {
                        ui.add_space(6.0);
                        ui.add_enabled_ui(stop_none, |ui| {
                            skip = button(ui, skip_label, false, 0.0, 24.0).on_hover_text(tip).clicked();
                        });
                    }
                });
            }
        });
        if let Some(frac) = bar_frac {
            let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 3.0), pos2(rect.left() + rect.width() * frac.clamp(0.0, 1.0), rect.bottom()));
            ui.painter().rect_filled(bar, CornerRadius::ZERO, c::ACCENT);
        }
        if stop_compile {
            self.cancel_prepare();
        } else if skip {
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
        let ending = self.playing_now();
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
            for (w, h) in [(860.0, 560.0), (1140.0, 720.0), (1280.0, 760.0), (1920.0, 1080.0)] {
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
