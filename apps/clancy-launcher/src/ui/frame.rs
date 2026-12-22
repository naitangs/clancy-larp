//! The window's frame: the side bar (the mark, the pages, the supporters) and the footer (the status and PLAY).

use super::*;

impl App {
    pub(super) fn toggle_card(&mut self, ui: &mut egui::Ui, key: &str, title: &str, note: &str, enabled: bool) {
        let (on, off) = (self.t("on"), self.t("off"));
        let mut v = self.s.on(key);
        card(ui, self.t(title), if note.is_empty() { "" } else { self.t(note) }, enabled, |ui| {
            if toggle(ui, &mut v, on, off) {}
        });
        self.s.set(key, if v { "on" } else { "off" });
    }

    pub(super) fn picker_card(&mut self, ui: &mut egui::Ui, key: &str, title: &str, note: &str, enabled: bool) -> bool {
        let (values, labels) = self.choices(key);
        let mut cur = self.s.get(key).to_owned();
        let mut changed = false;
        // Steps of one number (sensitivity, a budget, sharpening) are a slider.
        let steps = slider_steps(&values);
        let default_word = self.t("b_default");
        card(ui, self.t(title), if note.is_empty() { "" } else { self.t(note) }, enabled, |ui| {
            changed = match &steps {
                Some(steps) => step_slider(ui, &values, &labels, steps, &mut cur, default_word),
                None => picker(ui, key, &values, &labels, &mut cur, 250.0),
            };
        });
        if changed || !values.contains(&cur) {
            // An unknown value (an older one, a DLSS choice on another card) is the first.
            if !values.contains(&cur) && !values.is_empty() {
                cur = values[0].clone();
            }
            self.s.set(key, cur);
        }
        changed
    }

    /// The launcher's language, a row of the Support page.
    pub(super) fn language_row(&mut self, ui: &mut egui::Ui) {
        let mut lang_value = self.lang.code().to_owned();
        let langs: Vec<String> = Lang::ALL.iter().map(|l| l.code().to_owned()).collect();
        let names: Vec<String> = Lang::ALL.iter().map(|l| l.name().to_owned()).collect();
        let mut changed = false;
        card(ui, self.t("lang_title"), self.t("lang_tip"), true, |ui| {
            changed = picker(ui, "ui_language", &langs, &names, &mut lang_value, 220.0);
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

    pub(super) fn nav(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        // The mark and the name, the version under them.
        let mark = Rect::from_min_size(pos2(rect.left() + 24.0, rect.top() + 26.0), vec2(28.0, 34.0));
        super::brand::paint_mark(ui.painter(), mark);
        let name = paint_text(ui, pos2(mark.right() + 12.0, mark.center().y - 3.0), Align2::LEFT_CENTER, "CLANCY", cond(21.0), c::TEXT);
        paint_text(ui, pos2(name.left() + 1.0, name.bottom() - 1.0), Align2::LEFT_TOP, &format!("v{}", self.root.version), small(), c::DIM);
        let top = mark.bottom() + 30.0;
        const ROW: f32 = 42.0;
        for (n, (_, key, glyph)) in PAGES.iter().enumerate() {
            let r = Rect::from_min_size(pos2(rect.left() + 14.0, top + (ROW + 4.0) * n as f32), vec2(rect.width() - 26.0, ROW));
            let resp = ui.interact(r, ui.scope_id().with(("nav", n)), Sense::click()).on_hover_text(fmt(self.t("nav_tip"), &[&format!("Ctrl+{}", n + 1)]));
            if resp.clicked() {
                self.page = n;
                self.show_modified = false;
            }
            let sel = self.page == n;
            let p = ui.painter();
            if sel {
                p.rect_filled(r, CornerRadius::same(9), c::NAV_SEL);
                p.rect_filled(Rect::from_min_size(pos2(r.left(), r.top() + 11.0), vec2(3.0, r.height() - 22.0)), CornerRadius::same(1), c::ACCENT);
            } else if resp.hovered() {
                p.rect_filled(r, CornerRadius::same(9), c::NAV_HOVER);
            }
            // A new version: a red dot on Support, where the update is.
            if PAGES[n].0 == "support" && matches!(self.check, Check::New(_)) {
                p.circle_filled(pos2(r.right() - 16.0, r.center().y), 4.0, c::ACCENT);
            }
            paint_text(ui, pos2(r.left() + 22.0, r.center().y), Align2::CENTER_CENTER, &glyph.to_string(), icon(12.0), if sel { c::ACCENT } else { c::SUB });
            let font = FontId::new(pt(11.0), eframe::egui::FontFamily::Name(if sel { "semibold" } else { "medium" }.into()));
            paint_text(ui, pos2(r.left() + 44.0, r.center().y), Align2::LEFT_CENTER, self.t(key), font, if sel || resp.hovered() { c::TEXT } else { c::NAV_TEXT });
        }
        let below = top + (ROW + 4.0) * PAGES.len() as f32 + 12.0;
        // At the bottom: the Discord server, Support Clancy above it (outlined buttons), the
        // supporters running above them.
        let discord = Rect::from_min_size(pos2(rect.left() + 14.0, rect.bottom() - 18.0 - 40.0), vec2(rect.width() - 26.0, 40.0));
        let card = discord.translate(vec2(0.0, -48.0));
        if discord.top() >= below {
            let resp = ui.interact(discord, ui.scope_id().with("discord"), Sense::click());
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(discord, CornerRadius::same(9), c::NAV_HOVER);
            }
            // Discord's own blue.
            let blue = Color32::from_rgb(0x58, 0x65, 0xF2);
            p.rect_stroke(discord, CornerRadius::same(9), Stroke::new(1.0, if resp.hovered() { blue } else { c::FIELD_LINE }), StrokeKind::Inside);
            let label = "Discord";
            let lw = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), strong(), c::TEXT).size().x);
            let x = discord.center().x - (20.0 + lw) / 2.0;
            paint_text(ui, pos2(x + 7.0, discord.center().y), Align2::CENTER_CENTER, "\u{E8F2}", icon(12.0), blue);
            paint_text(ui, pos2(x + 20.0, discord.center().y), Align2::LEFT_CENTER, label, strong(), c::TEXT);
            if resp.on_hover_text(self.t("discord_tip")).clicked() {
                paths::open(paths::DISCORD_URL);
            }
        }
        // Above it the top supporters, three rows in sight running upward through all of them
        // (still under the pointer): a medal, the name, the amount.
        let shown = self.donors.0.len().min(3);
        let podium = Rect::from_min_max(pos2(card.left(), card.top() - 12.0 - 26.0 - 24.0 * shown as f32), pos2(card.right(), card.top() - 12.0));
        if card.top() >= below {
            // Two buttons side by side in the card's place, each with its own tip: PIX (the
            // LivePix page, for Brazil) and Ko-fi (card or PayPal, for any other country).
            const GAP: f32 = 6.0;
            let half = ((card.width() - GAP) / 2.0).floor();
            let ways = [
                (Rect::from_min_size(card.min, vec2(half, card.height())), "donate", "PIX", "donate_tip", paths::DONATE_URL),
                (Rect::from_min_size(pos2(card.max.x - half, card.top()), vec2(half, card.height())), "kofi", "Ko-fi", "donate_kofi_tip", paths::KOFI_URL),
            ];
            for (part, id, label, tip, url) in ways {
                let resp = ui.interact(part, ui.scope_id().with(id), Sense::click());
                let p = ui.painter();
                if resp.hovered() {
                    p.rect_filled(part, CornerRadius::same(9), c::NAV_HOVER);
                }
                p.rect_stroke(part, CornerRadius::same(9), Stroke::new(1.0, if resp.hovered() { c::ACCENT } else { c::FIELD_LINE }), StrokeKind::Inside);
                let lw = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), strong(), c::TEXT).size().x);
                let x = part.center().x - (18.0 + lw) / 2.0;
                paint_text(ui, pos2(x + 6.0, part.center().y), Align2::CENTER_CENTER, "\u{EB51}", icon(11.0), c::ACCENT);
                paint_text(ui, pos2(x + 18.0, part.center().y), Align2::LEFT_CENTER, label, strong(), c::TEXT);
                if resp.on_hover_text(self.t(tip)).clicked() {
                    paths::open(url);
                }
            }
        }
        if shown > 0 && podium.top() >= below {
            let resp = ui.interact(podium, ui.scope_id().with("donors"), Sense::click());
            let p = ui.painter();
            p.rect_filled(podium, CornerRadius::same(10), if resp.hovered() { c::NAV_HOVER } else { c::NAV_SEL });
            paint_text(ui, pos2(podium.left() + 12.0, podium.top() + 15.0), Align2::LEFT_CENTER, &self.t("donors_top").to_uppercase(), FontId::new(pt(8.5), eframe::egui::FontFamily::Name("cond".into())), c::SUB);
            const ROW_H: f32 = 24.0;
            let all = self.donors.0.len();
            let rows = Rect::from_min_max(pos2(podium.left(), podium.top() + 26.0), pos2(podium.right(), podium.bottom() - 2.0));
            // More than fit: about 10 points a second, the list followed by itself.
            let shift = if all > shown && !resp.hovered() { (ui.ctx().input(|i| i.time) as f32 * 10.0) % (ROW_H * all as f32) } else { 0.0 };
            let first = (shift / ROW_H) as usize;
            for k in 0..=shown {
                let n = (first + k) % all;
                if k == shown && all <= shown {
                    break;
                }
                let d = &self.donors.0[n];
                let y = rows.top() + ROW_H * (first + k) as f32 - shift + ROW_H / 2.0;
                let clip = ui.painter().with_clip_rect(rows);
                let medal = pos2(podium.left() + 21.0, y);
                clip.circle_filled(medal, 8.0, medal_colour(n));
                let number = FontId::new(pt(7.5), eframe::egui::FontFamily::Name("cond".into()));
                clip.text(medal, Align2::CENTER_CENTER, (n + 1).to_string(), number, if n < 3 { Color32::from_rgb(0x1A, 0x18, 0x1B) } else { c::TEXT });
                let amount = clip.text(pos2(podium.right() - 12.0, y), Align2::RIGHT_CENTER, donors::reais(d.cents), small(), c::SUB);
                let room = (amount.left() - 8.0) - (medal.x + 14.0);
                let name = ui.fonts_mut(|f| f.layout(d.name.clone(), strong(), c::TEXT, f32::INFINITY));
                let names = clip.with_clip_rect(Rect::from_min_max(pos2(medal.x + 14.0, rows.top()), pos2(medal.x + 14.0 + room, rows.bottom())).intersect(rows));
                names.galley(pos2(medal.x + 14.0, y - name.size().y / 2.0), name, c::TEXT);
            }
            if all > shown && ui.ctx().input(|i| i.focused) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
            }
            if resp.on_hover_text(self.t("donors_tip")).clicked() {
                self.page = PAGES.iter().position(|p| p.0 == "support").unwrap_or(self.page);
                self.scroll_to_donors = true;
            }
        }
    }

    pub(super) fn footer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, nav_w: f32) {
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, c::LINE));
        // While this folder's game runs, PLAY ends it instead (after a question).
        let ending = !self.running.1.is_empty();
        let play_label = if ending { self.t("end_game") } else { self.t("play") };
        let play_w = (ui.fonts_mut(|f| f.layout_no_wrap(play_label.to_owned(), cond(17.0), c::TEXT).size().x) + 90.0).max(180.0);
        let play_rect = Rect::from_min_size(pos2(rect.right() - 24.0 - play_w, rect.center().y - 23.0), vec2(play_w, 46.0));
        let enabled = self.root.layer.is_some() && self.task.is_none();
        let mut clicked = false;
        let home = false;
        if !home { ui.scope_builder(egui::UiBuilder::new().max_rect(play_rect), |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(play_w, 46.0), Sense::click());
                let on = ui.is_enabled();
                let fill = if !on {
                    c::OFF
                } else if ending {
                    if resp.is_pointer_button_down_on() {
                        c::FIELD_DOWN
                    } else if resp.hovered() {
                        c::FIELD_HOVER
                    } else {
                        c::FIELD
                    }
                } else if resp.is_pointer_button_down_on() {
                    c::ACCENT_DOWN
                } else if resp.hovered() {
                    c::ACCENT_HOVER
                } else {
                    c::ACCENT
                };
                ui.painter().rect_filled(r, CornerRadius::same(10), fill);
                if ending {
                    ui.painter().rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0, c::BAD), StrokeKind::Inside);
                }
                if resp.has_focus() {
                    ui.painter().rect_stroke(r.shrink(3.0), CornerRadius::same(4), Stroke::new(1.5, c::WHITE), StrokeKind::Inside);
                }
                let tw = ui.fonts_mut(|f| f.layout_no_wrap(play_label.to_owned(), cond(17.0), c::TEXT).size().x);
                let left = r.center().x - (13.0 + 12.0 + tw) / 2.0;
                let cy = r.center().y;
                let h = 13.0 * 0.58;
                let color = if on { c::WHITE } else { c::DIM };
                if ending {
                    // A stop square in place of the play triangle.
                    ui.painter().rect_filled(Rect::from_center_size(pos2(left + 6.5, cy), vec2(12.0, 12.0)), CornerRadius::same(1), c::BAD);
                } else {
                    ui.painter().add(egui::Shape::convex_polygon(vec![pos2(left, cy - h), pos2(left + 13.0, cy), pos2(left, cy + h)], color, Stroke::NONE));
                }
                paint_text(ui, pos2(left + 25.0, cy), Align2::LEFT_CENTER, play_label, cond(17.0), color);
                let r = resp;
                clicked = r.on_hover_text(self.t(if ending { "end_game_tip" } else { "play_tip" })).clicked();
            });
        }); }
        // The Enter keycap left of PLAY.
        let kw = ui.fonts_mut(|f| f.layout_no_wrap("Enter".to_owned(), small(), c::SUB).size().x) + 16.0;
        let key = Rect::from_min_size(pos2(play_rect.left() - 12.0 - kw, rect.center().y - 11.0), vec2(kw, 22.0));
        // The status on the left: ready, or what is missing (a click shows Home's status).
        let ok = self.ok();
        let status = if ok { self.t("ready") } else { self.t("missing") };
        let sr = paint_text(ui, pos2(rect.left() + 32.0 + 16.0, rect.center().y), Align2::LEFT_CENTER, status, strong(), if ok { c::TEXT } else { c::ACCENT });
        ui.painter().circle_filled(pos2(rect.left() + 32.0 + 4.0, rect.center().y), 4.5, if ok { c::GOOD } else { c::ACCENT });
        let sresp = ui.interact(sr.expand(6.0), ui.scope_id().with("status"), Sense::click());
        if !ok && sresp.on_hover_text(self.t("missing_tip")).clicked() {
            self.page = 0;
        }
        // Live playtime counter right of the status indicator.
        let pt = self.playtime.snapshot(std::time::Instant::now());
        let pt_text = match pt.session_secs {
            Some(sess) => fmt(self.t("playtime_live"), &[&crate::playtime::format_session(sess), &crate::playtime::format_total(pt.total_secs)]),
            None => fmt(self.t("playtime_total"), &[&crate::playtime::format_total(pt.total_secs)]),
        };
        let pt_live = pt.session_secs.is_some();
        let pt_w = ui.fonts_mut(|f| f.layout_no_wrap(pt_text.clone(), small(), c::SUB).size().x) + if pt_live { 12.0 } else { 0.0 };
        let pt_x = sr.right() + 20.0;
        if pt_x + pt_w < key.left() - 16.0 {
            let mut text_x = pt_x;
            if pt_live {
                ui.painter().circle_filled(pos2(pt_x + 3.0, rect.center().y), 3.0, c::GOOD);
                text_x += 12.0;
            }
            let pr = paint_text(
                ui,
                pos2(text_x, rect.center().y),
                Align2::LEFT_CENTER,
                &pt_text,
                small(),
                if pt_live { c::TEXT } else { c::SUB },
            );
            let presp = ui.interact(pr.expand(4.0), ui.scope_id().with("playtime_footer"), Sense::hover());
            presp.on_hover_text(self.t("playtime_tip"));
        }
        // The Enter keycap beside PLAY, where it fits right of the status.
        if key.left() > sr.right() + 24.0 {
            let p = ui.painter();
            p.rect_stroke(key, CornerRadius::same(5), Stroke::new(1.0, c::FIELD_LINE), StrokeKind::Inside);
            paint_text(ui, key.center(), Align2::CENTER_CENTER, "Enter", small(), c::SUB);
        }
        let _ = key;
        let _ = nav_w;
        if clicked && ending {
            self.ask(self.t("m_end_game"), Kind::Question, Then::EndOnly(self.running.1.clone()));
        } else if clicked {
            self.play(ctx, 0);
        }
    }

    // ---- pages ----

}
