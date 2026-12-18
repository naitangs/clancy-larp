//! The five pages the side bar shows, made of the older pages' parts: Home (the game folder,
//! the suggestion, updates and the status), Graphics (the window and the picture), Controls,
//! Mods (since 1.9; F10's own options are at the end of Graphics and Controls) and Support (logs, saves, the cache,
//! the GPU timeout, the launcher, and the advanced options behind a switch).

use super::*;

impl App {
    pub(super) fn page_home(&mut self, ui: &mut egui::Ui) {
        self.hero(ui);
        ui.add_space(6.0);
        if let Some(hw) = self.hw.as_ref().filter(|h| h.unsupported) {
            banner(ui, &fmt(self.t(hw.unsupported_key()), &[&hw.gpu, &hw.refusal_detail()]), true);
        }
        self.page_game(ui);
    }

    /// Home's top: the brand's block, charcoal going into deep red, the mark faded behind, with
    /// the state, the version, the PC's facts and the shortcuts.
    fn hero(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let top = ui.cursor().top();
        // The block's place in the paint order, before what is laid out on it.
        let back = ui.painter().add(egui::Shape::Noop);
        let inner = egui::Frame::new().inner_margin(egui::Margin { left: 28, right: 28, top: 24, bottom: 22 }).show(ui, |ui| {
            ui.set_width(width - 56.0);
            let ok = self.ok();
            let title = if ok { self.t("hero_ready") } else { self.t("hero_missing") };
            ui.label(RichText::new(title.to_uppercase()).font(cond(24.0)).color(c::TEXT));
            let sub = match &self.check {
                Check::New(r) => fmt(self.t("upd_banner"), &[&r.version_text()]),
                _ => fmt(self.t("hero_sub"), &[&self.root.version]),
            };
            ui.label(RichText::new(sub).font(desc()).color(if matches!(self.check, Check::New(_)) { c::ACCENT } else { c::SUB }));
            ui.add_space(14.0);
            self.facts(ui);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let busy = self.preparing.is_some() || self.task.is_some();
                if ui.add_enabled_ui(!busy, |ui| button(ui, self.t("t_prepare"), false, 0.0, 34.0)).inner.on_hover_text(self.t("t_prepare_note")).clicked() {
                    self.prepare_shaders();
                }
                if button(ui, self.t("tab_support"), false, 0.0, 34.0).clicked() {
                    self.page = PAGES.iter().position(|p| p.0 == "support").unwrap_or(0);
                }
                self.modified_pill(ui);
            });
        });
        // Behind what was laid out: the block and the mark.
        let rect = Rect::from_min_max(pos2(ui.min_rect().left(), top), pos2(ui.min_rect().left() + width, inner.response.rect.bottom()));
        let mut shapes = Vec::new();
        let mut mesh = egui::Mesh::default();
        let (left, right) = (Color32::from_rgb(0x34, 0x10, 0x14), Color32::from_rgb(0x1A, 0x18, 0x1B));
        mesh.colored_vertex(rect.left_top(), left);
        mesh.colored_vertex(rect.right_top(), right);
        mesh.colored_vertex(rect.right_bottom(), right);
        mesh.colored_vertex(rect.left_bottom(), left);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        shapes.push(egui::Shape::mesh(mesh));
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

    /// The PC's facts, a line of them each behind a dot.
    fn facts(&mut self, ui: &mut egui::Ui) {
        let mut facts: Vec<(Color32, String)> = Vec::new();
        if let Some(hw) = &self.hw {
            facts.push((c::GOOD, format!("{}  \u{00B7}  {:.0} GB", hw.gpu, hw.vram_gb)));
            facts.push((c::GOOD, format!("{:.0} GB RAM", hw.ram_gb)));
            facts.push((c::SUB, format!("{}x{}  {} Hz", hw.screen_w, hw.screen_h, hw.hz)));
            if let Some(d) = &hw.driver {
                let old = d.age_days() > system::DRIVER_OLD_DAYS;
                facts.push((if old { c::WARN } else { c::GOOD }, format!("{} {}", self.t("hero_driver"), d.month_year())));
            }
        }
        facts.push((c::SUB, self.label_of("console", self.s.get("console"))));
        // One wrapping line: each fact a coloured dot and its words, kept together.
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = ui.available_width();
        for (n, (dot, f)) in facts.iter().enumerate() {
            let gap = if n == 0 { "" } else { "      " };
            job.append(&format!("{gap}\u{25CF} "), 0.0, egui::TextFormat { font_id: small(), color: *dot, ..Default::default() });
            job.append(&f.replace(' ', "\u{00A0}"), 0.0, egui::TextFormat { font_id: small(), color: c::SUB, ..Default::default() });
        }
        ui.label(job);
        ui.add_space(10.0);
    }

    pub(super) fn page_graphics(&mut self, ui: &mut egui::Ui) {
        self.profile_card(ui);
        self.page_display(ui);
        ui.add_space(12.0);
        self.page_quality(ui);
        self.distances(ui);
        self.game_options(ui, false);
    }

    /// Mods (1.9: the game's options moved to Graphics and Controls).
    pub(super) fn page_game_mods(&mut self, ui: &mut egui::Ui) {
        self.page_mods(ui);
    }

    pub(super) fn page_support(&mut self, ui: &mut egui::Ui) {
        self.update_highlight(ui);
        ui.add_space(12.0);
        head(ui, self.t("grp_launcher_lang"), false);
        self.language_row(ui);
        ui.add_space(12.0);
        self.page_tools(ui);
        // Shown in full (1.9; behind a switch before, which players did not find), and before the
        // supporters, whose whole list is long.
        head(ui, self.t("tab_advanced"), false);
        banner(ui, self.t("adv_show_note"), false);
        self.page_advanced(ui);
        ui.add_space(12.0);
        self.donors_section(ui);
    }
}

impl App {
    /// Support's top supporters: rank, name, message and amount, then the way to support the
    /// project.
    fn donors_section(&mut self, ui: &mut egui::Ui) {
        head(ui, self.t("donors_top"), false);
        let resp = ui.vertical(|ui| {
            if self.donors.0.is_empty() {
                ui.label(RichText::new(self.t("donors_none")).font(desc()).color(c::SUB));
            }
            for (n, d) in self.donors.0.iter().enumerate() {
                // A row: the medal and the name with the message, the amount held at the right
                // edge (a column down the list).
                let r = egui::Frame::new().inner_margin(egui::Margin::symmetric(2, 9)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::Sides::new().shrink_left().spacing(20.0).show(
                        ui,
                        |ui| {
                            let (m, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                            ui.painter().circle_filled(m.center(), 13.0, medal_colour(n));
                            let ink = if n < 3 { Color32::from_rgb(0x1A, 0x18, 0x1B) } else { c::TEXT };
                            paint_text(ui, m.center(), Align2::CENTER_CENTER, &(n + 1).to_string(), cond(11.0), ink);
                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(RichText::new(&d.name).font(title_font()).color(c::TEXT));
                                if !d.message.is_empty() {
                                    ui.add(egui::Label::new(RichText::new(format!("\u{201c}{}\u{201d}", d.message)).font(desc()).color(c::SUB)).truncate());
                                }
                            });
                        },
                        |ui| {
                            ui.label(RichText::new(donors::reais(d.cents)).font(strong()).color(if n < 3 { medal_colour(n) } else { c::TEXT }));
                        },
                    );
                });
                let rect = r.response.rect;
                ui.painter().hline(rect.x_range(), rect.bottom() + 0.5, Stroke::new(1.0, c::LINE));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if button(ui, self.t("b_donate"), true, 0.0, 34.0).on_hover_text(self.t("donate_tip")).clicked() {
                    paths::open(paths::DONATE_URL);
                }
                ui.add_space(8.0);
                if button(ui, self.t("donate_kofi"), true, 0.0, 34.0).on_hover_text(self.t("donate_kofi_tip")).clicked() {
                    paths::open(paths::KOFI_URL);
                }
                ui.add_space(8.0);
                ui.label(RichText::new(self.t("donors_note")).font(desc()).color(c::SUB));
            });
        });
        if std::mem::take(&mut self.scroll_to_donors) {
            resp.response.scroll_to_me(Some(Align::Min));
        }
    }
}

/// The pages' ids of the launcher before 1.8.5 (`last_tab` in `launcher.ini`), as the page now
/// holding each.
pub(super) fn page_of_old(id: &str) -> Option<&'static str> {
    Some(match id {
        "game" => "home",
        "display" | "quality" => "graphics",
        "controls" => "controls",
        "options" | "mods" => "game_mods",
        "advanced" | "tools" => "support",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_old_page_opens_the_page_that_holds_it_now() {
        for old in ["game", "display", "quality", "controls", "options", "advanced", "mods", "tools"] {
            let new = page_of_old(old).expect(old);
            assert!(PAGES.iter().any(|p| p.0 == new), "{old} -> {new}");
        }
        assert_eq!(page_of_old("graphics"), None);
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
}
