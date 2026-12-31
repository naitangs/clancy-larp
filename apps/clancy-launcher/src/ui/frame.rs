//! The window's frame: the side bar (the mark, the pages, the supporters, the gear of Settings) and the
//! footer (the status and PLAY).

use super::*;

/// The button of the changed options beside the search on the side bar (a glyph and a count), and
/// the space between.
pub(super) const CHANGED_W: f32 = 40.0;
pub(super) const CHANGED_GAP: f32 = 6.0;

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
        // The cost of the game option it writes, where it writes one.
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
        // Intel's 3x or 4x with a clancy.exe that makes 2x alone: 2x, not off.
        if cur.starts_with("xess ") && !values.contains(&cur) && values.iter().any(|v| v == "xess 2x") {
            "xess 2x".clone_into(&mut cur);
            self.s.set(key, cur.as_str());
        }
        let mut changed = false;
        // Steps of one number (sensitivity, a budget, sharpening) are a slider.
        let steps = slider_steps(&values);
        let default_word = self.t("b_default");
        let why = self.why(off);
        // The cost of the game option it writes, at the value it has now.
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
            // An unknown value (an older one, a DLSS choice on another card) is the first.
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

    /// The side bar's width: 224, or what the pages' names need. The search and the changed options'
    /// button do not widen it: where the search's key (Ctrl+K) does not fit beside its word it is
    /// left out (the tip and the button's name still have it).
    pub(super) fn nav_width(&self, ctx: &egui::Context) -> f32 {
        let width = |s: &str, font: FontId| ctx.fonts_mut(|f| f.layout_no_wrap(s.to_owned(), font, c::TEXT).size().x);
        let widest = PAGES[..NAV].iter().chain([&PAGES[SETTINGS]]).map(|p| width(self.t(p.1), head_font(12.5))).fold(0.0, f32::max);
        (12.0 + 44.0 + widest + 24.0).max(224.0)
    }

    pub(super) fn nav(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        // The mark and the name, and under them the version with where it is made, then the author (their
        // page on X): each line centred over the search and the pages.
        const MARK: egui::Vec2 = vec2(28.0, 34.0);
        const MARK_GAP: f32 = 12.0;
        let axis = rect.center().x.round() + 1.0;
        let size = |ui: &egui::Ui, text: &str, font: FontId| ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, c::TEXT).size());
        let name_w = size(ui, "CLANCY N.", cond(21.0)).x;
        let mark = Rect::from_min_size(pos2((axis - (MARK.x + MARK_GAP + name_w) / 2.0).round(), rect.top() + 26.0), MARK);
        super::brand::paint_mark(ui.painter(), mark);
        paint_text(ui, pos2(mark.right() + MARK_GAP, mark.center().y), Align2::LEFT_CENTER, "CLANCY N.", cond(21.0), c::TEXT);
        // Portuguese to its own, English to everyone else.
        let tiny = FontId::new(pt(8.0), small().family);
        let made = if self.lang == Lang::Pt { "Feito no Brasil" } else { "Made in Brazil" };
        let made = paint_text(ui, pos2(axis, mark.bottom() + 8.0), Align2::CENTER_TOP, &format!("v{}  \u{b7}  {made}", self.root.version), tiny.clone(), c::SUB);
        let [by, author, on] = ["by ", paths::AUTHOR, " on X"].map(|t| size(ui, t, tiny.clone()));
        let left = (axis - (by.x + author.x + on.x) / 2.0).round();
        paint_text(ui, pos2(left, made.bottom() + 2.0), Align2::LEFT_TOP, "by ", tiny.clone(), c::SUB);
        let author = Rect::from_min_size(pos2(left + by.x, made.bottom() + 2.0), author);
        let resp = ui.interact(author.expand(2.0), ui.scope_id().with("author"), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, paths::AUTHOR));
        paint_text(ui, author.min, Align2::LEFT_TOP, paths::AUTHOR, tiny.clone(), if resp.hovered() { c::TEXT } else { c::SUB });
        if resp.hovered() {
            ui.painter().hline(author.x_range(), author.bottom() - 1.0, Stroke::new(1.0, c::TEXT));
        }
        paint_text(ui, author.right_top(), Align2::LEFT_TOP, " on X", tiny, c::SUB);
        if resp.has_focus() {
            focus_ring(ui, author.expand(2.0), 4);
        }
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(paths::AUTHOR_URL).clicked() {
            paths::open(paths::AUTHOR_URL);
        }
        // The search, under the mark: a field's look, its word and its key (Ctrl+K opens the same box),
        // and beside it the button of the options changed from their default.
        let ctx = ui.ctx().clone();
        self.refresh_changed(&ctx);
        let line = Rect::from_min_size(pos2(rect.left() + 14.0, author.bottom() + 14.0), vec2(rect.width() - 26.0, 36.0));
        let search = Rect::from_min_max(line.min, pos2(line.right() - CHANGED_W - CHANGED_GAP, line.bottom()));
        let changed = Rect::from_min_max(pos2(line.right() - CHANGED_W, line.top()), line.max);
        let resp = ui.interact(search, ui.scope_id().with("search"), Sense::click()).on_hover_text(self.t("search_tip"));
        let word = self.t("search_open");
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{word}, Ctrl+K")));
        let lit = resp.hovered();
        ui.painter().rect(search, CornerRadius::same(R_MD), if lit { c::FIELD_HOVER } else { c::FIELD }, Stroke::new(1.0, c::FIELD_LINE), StrokeKind::Inside);
        if resp.has_focus() {
            focus_ring(ui, search, R_MD);
        }
        paint_text(ui, pos2(search.left() + 22.0, search.center().y), Align2::CENTER_CENTER, "\u{E721}", icon(11.0), c::SUB);
        let label = paint_text(ui, pos2(search.left() + 44.0, search.center().y), Align2::LEFT_CENTER, word, strong(), if lit { c::TEXT } else { c::NAV_TEXT });
        let kw = ui.fonts_mut(|f| f.layout_no_wrap("Ctrl+K".to_owned(), small(), c::SUB).size().x) + 16.0;
        let key = Rect::from_center_size(pos2(search.right() - 12.0 - kw / 2.0, search.center().y), vec2(kw, 22.0));
        if key.left() > label.right() + SP_SM {
            ui.painter().rect_stroke(key, CornerRadius::same(R_SM), Stroke::new(1.0, c::FIELD_LINE), StrokeKind::Inside);
            paint_text(ui, key.center(), Align2::CENTER_CENTER, "Ctrl+K", small(), c::SUB);
        }
        if resp.clicked() {
            self.open_search(&ctx);
        }
        // The options changed: a filter's glyph and how many, in the field's look; a click lists them.
        let count = self.changed_count();
        let name = fmt(self.t("chg_title"), &[&count.to_string()]);
        let resp = ui.interact(changed, ui.scope_id().with("changed"), Sense::click()).on_hover_text(self.t("chg_tip"));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        ui.painter().rect(changed, CornerRadius::same(R_MD), if resp.hovered() { c::FIELD_HOVER } else { c::FIELD }, Stroke::new(1.0, c::FIELD_LINE), StrokeKind::Inside);
        if resp.has_focus() {
            focus_ring(ui, changed, R_MD);
        }
        if count > 0 {
            // The glyph and the count side by side, centred in the button. Past 99 only that is said
            // (the button is narrow); the button's name has the number.
            let shown = if count > 99 { "99+".to_owned() } else { count.to_string() };
            let (glyph, gap) = (11.0, 4.0);
            let number = ui.fonts_mut(|f| f.layout_no_wrap(shown.clone(), small(), c::TEXT).size().x);
            let left = changed.center().x - (glyph + gap + number) / 2.0;
            paint_text(ui, pos2(left + glyph / 2.0, changed.center().y), Align2::CENTER_CENTER, "\u{E71C}", icon(11.0), c::TEXT);
            paint_text(ui, pos2(left + glyph + gap, changed.center().y), Align2::LEFT_CENTER, &shown, small(), c::TEXT);
        } else {
            paint_text(ui, changed.center(), Align2::CENTER_CENTER, "\u{E71C}", icon(11.0), c::SUB);
        }
        if resp.clicked() {
            self.open_changed_panel(&ctx);
        }
        let top = search.bottom() + 16.0;
        // At the bottom, the whole width: Discord, and above it the way to support Clancy (its page
        // has PIX and Ko-fi); side by side where the window is too short for both; the top supporters
        // over them where there is room.
        const BUTTON_H: f32 = 40.0;
        const ROW_GAP: f32 = 4.0;
        // Between the pages and Settings: a hairline with room around it.
        const SEP: f32 = 13.0;
        let inner = |y: f32, h: f32| Rect::from_min_size(pos2(rect.left() + 14.0, y), vec2(rect.width() - 26.0, h));
        let last = inner(rect.bottom() - 18.0 - BUTTON_H, BUTTON_H);
        let rows_for = |bottom: f32| ((bottom - 12.0 - top - SEP) / (NAV + 1) as f32 - ROW_GAP).floor();
        let stacked = rows_for(last.top() - 8.0 - BUTTON_H) >= 32.0;
        let (support, discord) = if stacked {
            (last.translate(vec2(0.0, -(BUTTON_H + 8.0))), last)
        } else {
            let half = ((last.width() - 6.0) / 2.0).floor();
            (Rect::from_min_size(last.min, vec2(half, BUTTON_H)), Rect::from_min_max(pos2(last.right() - half, last.top()), last.max))
        };
        // Above them the top supporters (the first three, still, and a way to all of them), where the
        // rows fit over them at their lowest.
        let shown = self.donors.0.len().min(3);
        const ROW_H: f32 = 24.0;
        let podium = Rect::from_min_max(pos2(support.left(), support.top() - 12.0 - 30.0 - ROW_H * shown as f32), pos2(last.right(), support.top() - 12.0));
        let podium_fits = shown > 0 && rows_for(podium.top()) >= 32.0;
        // The pages' rows, then Settings: lower in a short window, so that every one fits over the rest.
        let row = rows_for(if podium_fits { podium.top() } else { support.top() }).clamp(32.0, 42.0);
        for n in 0..=NAV {
            let page = if n < NAV { n } else { SETTINGS };
            let y = top + (row + ROW_GAP) * n as f32 + if n == NAV { SEP } else { 0.0 };
            if n == NAV {
                ui.painter().hline(rect.left() + 26.0..=rect.right() - 24.0, (y - SEP / 2.0 - ROW_GAP / 2.0).round() + 0.5, Stroke::new(1.0, c::LINE));
            }
            self.nav_row(ui, page, inner(y, row));
        }
        let below = top + (row + ROW_GAP) * (NAV + 1) as f32 + SEP + 8.0;
        if support.top() >= below {
            let words = self.t("b_support_us");
            if outlined(ui, support, "support", '\u{EB51}', c::ACCENT, words, None, c::ACCENT).on_hover_text(self.t("support_us_tip")).clicked() {
                self.page = SUPPORTERS;
            }
            if outlined(ui, discord, "discord", '\u{E8F2}', c::DISCORD, "Discord", Some('\u{E8A7}'), c::DISCORD).on_hover_text(self.t("discord_tip")).clicked() {
                paths::open(paths::DISCORD_URL);
            }
        }
        if podium_fits && podium.top() >= below {
            let resp = ui.interact(podium, ui.scope_id().with("donors"), Sense::click());
            let p = ui.painter();
            p.rect(podium, CornerRadius::same(R_MD), if resp.hovered() { c::NAV_HOVER } else { c::NAV_SEL }, Stroke::new(1.0, c::CARD_LINE), StrokeKind::Inside);
            let head = FontId::new(pt(8.5), eframe::egui::FontFamily::Name("cond".into()));
            paint_text(ui, pos2(podium.left() + 12.0, podium.top() + 16.0), Align2::LEFT_CENTER, &self.t("donors_top").to_uppercase(), head, c::SUB);
            paint_text(ui, pos2(podium.right() - 12.0, podium.top() + 16.0), Align2::RIGHT_CENTER, &format!("{} \u{203A}", self.t("donors_all")), small(), if resp.hovered() { c::TEXT } else { c::SUB });
            let rows = Rect::from_min_max(pos2(podium.left(), podium.top() + 30.0), pos2(podium.right() - 12.0, podium.bottom() - 2.0));
            let clip = ui.painter().with_clip_rect(rows);
            for (n, d) in self.donors.0.iter().take(shown).enumerate() {
                let y = rows.top() + ROW_H * n as f32 + ROW_H / 2.0;
                let medal = pos2(podium.left() + 21.0, y);
                clip.circle_filled(medal, 8.0, medal_colour(n));
                let number = FontId::new(pt(7.5), eframe::egui::FontFamily::Name("cond".into()));
                clip.text(medal, Align2::CENTER_CENTER, (n + 1).to_string(), number, c::MEDAL_INK);
                let name = ui.fonts_mut(|f| f.layout(d.name.clone(), strong(), c::TEXT, f32::INFINITY));
                clip.galley(pos2(medal.x + 14.0, y - name.size().y / 2.0), name, c::TEXT);
            }
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, self.t("donors_top")));
            if resp.has_focus() {
                focus_ring(ui, podium, R_MD);
            }
            if resp.on_hover_text(self.t("donors_tip")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.page = SUPPORTERS;
            }
        }
    }

    /// A row of the side bar in `r`: `page`'s glyph and name, lit while it is open. Settings' row says
    /// a new version (a red dot; its updates are on that page).
    fn nav_row(&mut self, ui: &mut egui::Ui, page: usize, r: Rect) {
        let (_, key, glyph) = PAGES[page];
        let sel = self.page == page;
        let new = (page == SETTINGS).then(|| self.check.release().map(|r| fmt(self.t("home_upd"), &[&r.version_text()]))).flatten();
        let name = match &new {
            Some(new) => format!("{}. {new}", self.t(key)),
            None => self.t(key).to_owned(),
        };
        let tip = if page < NAV { fmt(self.t("nav_tip"), &[&format!("Ctrl+{}", page + 1)]) } else { self.t("sub_settings").to_owned() };
        let resp = ui.interact(r, ui.scope_id().with(("nav", page)), Sense::click()).on_hover_text(tip);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, sel, &name));
        if resp.clicked() {
            if page == MODS && self.page != MODS {
                self.first_mods_tab();
            }
            self.page = page;
        }
        let p = ui.painter();
        if sel {
            p.rect_filled(r, CornerRadius::same(R_MD), c::NAV_SEL);
            p.rect_filled(Rect::from_min_size(pos2(r.left(), r.top() + 11.0), vec2(3.0, r.height() - 22.0)), CornerRadius::same(1), c::ACCENT);
        } else if resp.hovered() {
            p.rect_filled(r, CornerRadius::same(R_MD), c::NAV_HOVER);
        }
        if resp.has_focus() {
            focus_ring(ui, r, R_MD);
        }
        if new.is_some() {
            ui.painter().circle_filled(pos2(r.right() - 16.0, r.center().y), 4.0, c::ACCENT);
        }
        paint_text(ui, pos2(r.left() + 22.0, r.center().y), Align2::CENTER_CENTER, &glyph.to_string(), icon(12.0), if sel { c::ACCENT } else { c::SUB });
        let font = FontId::new(pt(11.0), eframe::egui::FontFamily::Name(if sel { "semibold" } else { "medium" }.into()));
        paint_text(ui, pos2(r.left() + 44.0, r.center().y), Align2::LEFT_CENTER, self.t(key), font, if sel || resp.hovered() { c::TEXT } else { c::NAV_TEXT });
    }

    pub(super) fn footer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, c::LINE));
        // While this folder's game runs, PLAY ends it instead (after a question); while a
        // download or an install works, it waits (its progress at the left).
        // The shaders being prepared run the game's process: PLAY waits, it is no End game.
        let preparing = self.preparing.as_ref().is_some_and(|p| !p.behind);
        let ending = !self.running.1.is_empty() && self.preparing.is_none();
        let play_label = if ending {
            self.t("end_game")
        } else if self.task.is_some() || preparing {
            self.t("play_wait")
        } else {
            self.t("play")
        };
        let play_font = cond(17.0);
        let tw = ui.fonts_mut(|f| f.layout_no_wrap(play_label.to_owned(), play_font.clone(), c::TEXT).size().x);
        let play_w = (tw + 90.0).max(180.0);
        // Its right edge where the pages' content ends, the status's words where it starts.
        let play_rect = Rect::from_min_size(pos2(rect.right() - 48.0 - play_w, rect.center().y - 23.0), vec2(play_w, 46.0));
        let enabled = self.root.layer.is_some() && self.task.is_none() && !preparing && !self.prep.asking();
        let mut clicked = false;
        ui.scope_builder(egui::UiBuilder::new().max_rect(play_rect), |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(play_w, 46.0), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, play_label));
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
                // The brand's cut (D2): the top left and bottom right corners slanted as the
                // mark's C arms, PLAY's alone in the window.
                let edge = if ending { Stroke::new(1.0, c::BAD) } else { Stroke::NONE };
                ui.painter().add(egui::Shape::convex_polygon(play_shape(r, PLAY_CUT), fill, edge));
                if resp.has_focus() {
                    // The keyboard's focus 3 points outside, its cuts parallel to the button's.
                    const GAP: f32 = 3.0;
                    let cut = PLAY_CUT + GAP * (1.0 + BRAND_SLOPE - (1.0 + BRAND_SLOPE * BRAND_SLOPE).sqrt()) / BRAND_SLOPE;
                    ui.painter().add(egui::Shape::closed_line(play_shape(r.expand(GAP), cut), Stroke::new(2.0, c::FOCUS)));
                }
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
                paint_text(ui, pos2(left + 25.0, cy), Align2::LEFT_CENTER, play_label, play_font.clone(), color);
                clicked = resp.on_hover_text(self.t(if ending { "end_game_tip" } else { "play_tip" })).clicked();
            });
        });
        // What stands left of PLAY (Skip while the shaders are prepared) ends here; Enter is in PLAY's tip.
        let key = Rect::from_min_size(pos2(play_rect.left() - 8.0, rect.center().y - 11.0), vec2(0.0, 22.0));
        let left = rect.left() + 36.0;
        let mut skip = false;
        if let Some(task) = &self.task {
            // A download or an install: its words and a thin bar under them, whatever the page.
            let words = task.progress.lock().map(|p| p.clone()).unwrap_or_default();
            let room = (key.left() - 24.0 - left).max(120.0);
            let mut job = egui::text::LayoutJob::simple_singleline(format!("\u{2026} {words}"), strong(), c::TEXT);
            job.wrap = egui::text::TextWrapping::truncate_at_width(room);
            let galley = ui.painter().layout_job(job);
            let at = pos2(left, rect.center().y - 4.0 - galley.size().y / 2.0);
            let sr = Rect::from_min_size(at, galley.size());
            ui.painter().galley(at, galley, c::TEXT);
            let bar = Rect::from_min_size(pos2(left, sr.bottom() + 6.0), vec2(room.min(320.0), 4.0));
            ui.painter().rect_filled(bar, CornerRadius::same(2), c::FIELD);
            if let Some(done) = progress_fraction(&words) {
                ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * done, bar.height())), CornerRadius::same(2), c::ACCENT);
            }
        } else if let Some(p) = &self.preparing {
            // The shaders being prepared: their count and the time left (or the time taken), the thin
            // bar where counted, and Skip where the Enter keycap stands (PLAY waits meanwhile).
            let (words, done) = self.prepare_words(p);
            let label = self.t("b_skip");
            let skip_w = (text_width(ui, label, strong()) + 2.0 * ui.spacing().button_padding.x).max(72.0).ceil();
            let skip_rect = Rect::from_min_size(pos2(key.right() - skip_w, rect.center().y - CTL_H_SM / 2.0), vec2(skip_w, CTL_H_SM));
            let room = (skip_rect.left() - 16.0 - left).max(1.0);
            let mut job = egui::text::LayoutJob::simple_singleline(format!("\u{2026} {words}"), strong(), c::TEXT);
            job.wrap = egui::text::TextWrapping::truncate_at_width(room);
            let galley = ui.painter().layout_job(job);
            let at = pos2(left, rect.center().y - if done.is_some() { 4.0 } else { 0.0 } - galley.size().y / 2.0);
            let sr = Rect::from_min_size(at, galley.size());
            ui.painter().galley(at, galley, c::TEXT);
            if let Some(done) = done {
                let bar = Rect::from_min_size(pos2(left, sr.bottom() + 6.0), vec2(room.min(320.0), 4.0));
                ui.painter().rect_filled(bar, CornerRadius::same(2), c::FIELD);
                ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * done, bar.height())), CornerRadius::same(2), c::ACCENT);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(skip_rect), |ui| {
                // Pressed once: it waits for the game to leave, off meanwhile.
                ui.add_enabled_ui(p.stop.is_none(), |ui| {
                    skip = button(ui, label, false, skip_w, CTL_H_SM).on_hover_text(self.t(if p.native { "eng_skip_tip" } else { "prep_skip_tip" })).clicked();
                });
            });
        } else {
            // Ready, or the first thing PLAY lacks, named (a click opens Home's status at it).
            let l = self.root.layer.as_ref();
            let missing = first_missing(l.is_some(), self.game_state() == GameExe::Ok, !self.memory_blocks(), play::has_agility(l));
            let status = match missing {
                // PLAY waiting for DLSS INT8's files to be checked.
                None if self.int8_wait => self.t("int8_play_wait").to_owned(),
                // The first PLAY held for the PC to be read (its suggestion).
                None if self.reco_wait.is_some() => self.t("reco_wait").to_owned(),
                // PLAY asking what the shader cache lacks.
                None if self.prep.asking() => self.t("prep_checking").to_owned(),
                None => self.t("ready").to_owned(),
                Some(k) => fmt(self.t("missing_item"), &[self.t(k)]),
            };
            let ok = missing.is_none();
            // The words in the text's colour (PLAY is the one red here); the dot says how it stands:
            // ready, what PLAY fetches by itself (the Agility SDK), or what stops it.
            let dot = match missing {
                None => c::GOOD,
                Some("st_agility") => c::WARN,
                Some(_) => c::BAD,
            };
            ui.painter().circle_filled(pos2(left - 12.0, rect.center().y), 4.5, dot);
            if ok {
                paint_text(ui, pos2(left, rect.center().y), Align2::LEFT_CENTER, &status, strong(), c::TEXT);
            } else {
                // A link to Home's status: an arrow after its words, underlined under the pointer.
                let shown = format!("{status}  \u{203A}");
                let size = ui.fonts_mut(|f| f.layout_no_wrap(shown.clone(), strong(), c::TEXT).size());
                let sr = Rect::from_min_size(pos2(left, rect.center().y - size.y / 2.0), size);
                let sresp = ui.interact(sr.expand2(vec2(6.0, 10.0)), ui.scope_id().with("status"), Sense::click());
                sresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, &status));
                paint_text(ui, sr.left_center(), Align2::LEFT_CENTER, &shown, strong(), c::TEXT);
                if sresp.hovered() {
                    ui.painter().hline(sr.x_range(), sr.bottom(), Stroke::new(1.0, c::TEXT));
                }
                if sresp.has_focus() {
                    focus_ring(ui, sr.expand(6.0), R_SM);
                }
                if sresp.on_hover_text(self.t("missing_tip")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.apply_fix(Fix::Home);
                }
            }
        }
        if skip {
            self.skip_prepare();
        }
        if clicked && ending {
            self.ask_verb(self.t("m_end_game"), "b_end_now", Then::EndOnly(self.running.1.clone()));
        } else if clicked {
            self.play(ctx, 0);
        }
    }
}

/// How far PLAY's corners are cut (across; up by [`BRAND_SLOPE`] of it).
const PLAY_CUT: f32 = 16.0;

/// An outlined button of the side bar in `rect`: a glyph (`ink`) and its words, centred, and a
/// trailing glyph (a link's arrow) at its right; its edge goes `lit` under the pointer. Where the
/// words do not fit, the glyph alone (the words still its name and in its tip).
#[allow(clippy::too_many_arguments)]
fn outlined(ui: &mut egui::Ui, rect: Rect, id: &str, glyph: char, ink: Color32, words: &str, trailing: Option<char>, lit: Color32) -> egui::Response {
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(if trailing.is_some() { egui::Role::Link } else { egui::Role::Button }, true, words));
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(R_MD), c::NAV_HOVER);
    }
    p.rect_stroke(rect, CornerRadius::same(R_MD), Stroke::new(1.0, if resp.hovered() { lit } else { c::FIELD_LINE }), StrokeKind::Inside);
    if resp.has_focus() {
        focus_ring(ui, rect, R_MD);
    }
    let tail = if trailing.is_some() && rect.width() > 150.0 { 24.0 } else { 0.0 };
    let lw = ui.fonts_mut(|f| f.layout_no_wrap(words.to_owned(), strong(), c::TEXT).size().x);
    let fits = 20.0 + lw + 2.0 * tail + 16.0 <= rect.width();
    let x = rect.center().x - if fits { (20.0 + lw) / 2.0 } else { 7.0 };
    paint_text(ui, pos2(x + 7.0, rect.center().y), Align2::CENTER_CENTER, &glyph.to_string(), icon(12.0), ink);
    if fits {
        paint_text(ui, pos2(x + 20.0, rect.center().y), Align2::LEFT_CENTER, words, strong(), c::TEXT);
        if let Some(t) = trailing.filter(|_| tail > 0.0) {
            paint_text(ui, pos2(rect.right() - 16.0, rect.center().y), Align2::CENTER_CENTER, &t.to_string(), icon(9.0), c::SUB);
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}


#[cfg(test)]
mod tests {
    use super::super::tests::folder;
    use super::*;

    /// A frame of the side bar in a window `height` tall, with `events`: what a screen reader finds
    /// on it (the kind, the name and the place of each).
    fn bar(app: &mut App, ctx: &egui::Context, height: f32, events: Vec<egui::Event>) -> Vec<(egui::Role, String, Rect)> {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(940.0, height))), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let width = app.nav_width(ui.ctx());
            ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height))), |ui| app.nav(ui));
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.map(|update| update.nodes).unwrap_or_default();
        nodes
            .iter()
            .filter_map(|(_, n)| {
                let b = n.bounds()?;
                Some((n.role(), n.label()?.to_owned(), Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32))))
            })
            .collect()
    }

    /// `folder` with five supporters and F10's catalogue said to be missing (no clancy.exe asked).
    fn with_supporters(name: &str) -> (PathBuf, App, egui::Context) {
        let (dir, mut app) = folder(name);
        app.opts.cat = Some((app.lang, None));
        app.donors.0 = (1..=5).map(|n| donors::Donor { name: format!("Supporter {n}"), message: String::new() }).collect();
        let ctx = egui::Context::default();
        fonts(&ctx, true);
        style(&ctx);
        ctx.enable_accesskit();
        (dir, app, ctx)
    }

    fn place(nodes: &[(egui::Role, String, Rect)], role: egui::Role, name: &str) -> Option<Rect> {
        nodes.iter().find(|(r, n, _)| *r == role && n == name).map(|(_, _, rect)| *rect)
    }

    /// Every page's row, Settings', Discord and the way to support Clancy are on the side bar at any
    /// height the window has, the supporters too from 720 points up (its height at first), none over
    /// another.
    #[test]
    fn the_side_bar_holds_every_page_and_settings_with_nothing_over_another() {
        use egui::Role::{Button, Link, Tab};
        let (dir, mut app, ctx) = with_supporters("nav-rows");
        for lang in Lang::ALL {
            app.lang = lang;
            app.opts.cat = Some((lang, None));
            for height in [540.0, 720.0, 760.0, 1000.0] {
                bar(&mut app, &ctx, height, Vec::new());
                let nodes = bar(&mut app, &ctx, height, Vec::new());
                let mut wanted: Vec<(egui::Role, &str)> = PAGES[..NAV].iter().map(|p| (Tab, app.t(p.1))).collect();
                wanted.extend([(Tab, app.t("tab_settings")), (Link, "Discord"), (Button, app.t("b_support_us"))]);
                if height >= 720.0 {
                    wanted.push((Link, app.t("donors_top")));
                }
                let at = |(role, name): (egui::Role, &str)| place(&nodes, role, name).unwrap_or_else(|| panic!("{} at {height}: no {name}", lang.code()));
                let places: Vec<Rect> = wanted.iter().map(|&w| at(w)).collect();
                let bar_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(app.nav_width(&ctx), height));
                for (i, a) in places.iter().enumerate() {
                    assert!(bar_rect.contains_rect(*a), "{} at {height}: {} is at {a:?}", lang.code(), wanted[i].1);
                    for (j, b) in places.iter().enumerate().skip(i + 1) {
                        assert!(!a.shrink(0.5).intersects(b.shrink(0.5)), "{} at {height}: {} {a:?} over {} {b:?}", lang.code(), wanted[i].1, wanted[j].1);
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Settings' row opens it, and says a new version; the supporters' card and the support button open
    /// their page; the pages' rows (Ctrl+1 to 7) are neither.
    #[test]
    fn settings_row_opens_settings_and_the_supporters_their_page() {
        let (dir, mut app, ctx) = with_supporters("nav-gear");
        let click = |app: &mut App, at: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            for events in [vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
                bar(app, &ctx, 760.0, events);
            }
        };
        bar(&mut app, &ctx, 760.0, Vec::new());
        let nodes = bar(&mut app, &ctx, 760.0, Vec::new());
        let settings = place(&nodes, egui::Role::Tab, app.t("tab_settings")).expect("Settings' row");
        let supporters = place(&nodes, egui::Role::Link, app.t("donors_top")).expect("the supporters");
        let support = place(&nodes, egui::Role::Button, app.t("b_support_us")).expect("the support button");
        click(&mut app, settings.center());
        assert_eq!(app.page, SETTINGS);
        click(&mut app, supporters.center());
        assert_eq!(app.page, SUPPORTERS);
        app.page = HOME;
        click(&mut app, support.center());
        assert_eq!(app.page, SUPPORTERS);
        // Neither of them is a row of the side bar.
        assert!(PAGES[..NAV].iter().all(|p| p.0 != "settings" && p.0 != "supporters"));
        // A new version: Settings' row's name says it.
        let new = update::release_of_tag("v9.9.9").expect("a release");
        app.check = Check::New(new.clone());
        let nodes = bar(&mut app, &ctx, 760.0, Vec::new());
        let name = format!("{}. {}", app.t("tab_settings"), fmt(app.t("home_upd"), &[&new.version_text()]));
        assert!(place(&nodes, egui::Role::Tab, &name).is_some(), "{nodes:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_status_names_the_first_thing_play_lacks() {
        // PLAY's order: the layer, the game's folder, virtual memory, the files it fetches.
        assert_eq!(first_missing(false, false, false, false), Some("st_layer"));
        assert_eq!(first_missing(true, false, false, false), Some("st_game"));
        assert_eq!(first_missing(true, true, false, false), Some("st_memory"));
        assert_eq!(first_missing(true, true, true, false), Some("st_agility"));
        assert_eq!(first_missing(true, true, true, true), None);
    }
}
