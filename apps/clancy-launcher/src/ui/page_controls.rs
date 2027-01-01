//! The Controls page.

use super::*;

impl App {
    pub(super) fn page_controls(&mut self, ui: &mut egui::Ui) {
        match self.sub_tabs(ui, CONTROLS) {
            PART_GENERAL => self.controls_general(ui),
            PART_KEYS => self.controls_keys(ui),
            _ => self.controls_gamepad(ui),
        }
    }

    /// Controls' General: what the game takes, the mouse, and the game's own control options (F10).
    fn controls_general(&mut self, ui: &mut egui::Ui) {
        head(ui, self.t("grp_input"), true);
        let native = play::native_keys_active(&self.s);
        // Off while the native controls (Mods) are on, saying so.
        let off: Off = native.then_some(("input_native", None));
        self.picker_card_off(ui, "input", "input", if native { "" } else { "input_note" }, off);
        self.toggle_card(ui, "first_person", "first_person", "first_person_note", true);
        head(ui, self.t("grp_mouse"), false);
        self.picker_card(ui, "mouse_sens", "sens", "", true);
        self.toggle_card(ui, "invert_y", "invert", "invert_note", true);
        self.game_options(ui, true);
    }

    /// Controls' Keys: the native controls' keys, while that mod (Mods) is on, and Clancy's.
    fn controls_keys(&mut self, ui: &mut egui::Ui) {
        if play::native_keys_active(&self.s) {
            head(ui, self.t("grp_keys"), true);
            self.foot(ui, "keys_note");
            self.key_editor(ui);
        } else {
            self.key_wait = None;
        }
        self.clancy_keys(ui);
    }

    /// Controls' Gamepad: the controller visual style grid, the DualSense's triggers and other controllers through SDL3.
    fn controls_gamepad(&mut self, ui: &mut egui::Ui) {
        self.controller_style_grid(ui);
        head(ui, self.t("grp_pad"), false);
        // Under SDL the DualSense's trigger effects and light bar are not sent: the switch is off there.
        let sdl = self.s.on("sdl_pads");
        self.toggle_card_off(ui, "ds_triggers", "triggers", if sdl { "" } else { "triggers_note" }, sdl.then_some(("triggers_sdl", None)));
        let was = self.s.on("sdl_pads");
        self.toggle_card(ui, "sdl_pads", "sdl", "sdl_note", true);
        // Turned on with SDL3 not here: fetched at once (as the status row's Get would).
        if !was && self.s.on("sdl_pads") && !play::has_sdl(self.root.layer.as_ref()) && self.task.is_none() && self.root.layer.is_some() {
            self.start_task(Work::Deps(vec![deps::Set::Sdl]));
        }
        // Steam and DS4Windows taking a PlayStation pad: a question players brought to support,
        // in a box at the page's first visit, a note after (D3). The download's progress is in
        // the footer.
        self.first_visit_note(ui, "pad", "pad_note");
    }

    /// Visual card grid selecting `prompts` (`auto`, Xbox Series, Xbox 360, PS5, PS4, Nintendo, Steam Deck, Keys).
    fn controller_style_grid(&mut self, ui: &mut egui::Ui) {
        use clancy_core::controller::ControllerStyle;
        head(ui, self.t("prompts"), true);
        self.foot(ui, "prompts_note");
        let cur = self.s.get("prompts").to_owned();
        let norm_cur = match cur.as_str() {
            "ps5" => "playstation",
            other => other,
        };
        let items: &[(&str, &str, Option<ControllerStyle>)] = &[
            ("auto", self.t("v_prompts_auto_short"), None),
            ("xbox", self.t("v_xbox_series"), Some(ControllerStyle::Xbox)),
            ("xbox360", self.t("v_xbox360"), Some(ControllerStyle::Xbox360)),
            ("playstation", self.t("v_ps5"), Some(ControllerStyle::Ps5)),
            ("ps4", self.t("v_ps4"), Some(ControllerStyle::Ps4)),
            ("nintendo", self.t("v_nintendo"), Some(ControllerStyle::Nintendo)),
            ("steamdeck", self.t("v_steamdeck"), Some(ControllerStyle::SteamDeck)),
            ("keys", self.t("v_keys"), Some(ControllerStyle::Keys)),
        ];
        let ctx = ui.ctx().clone();
        let avail = ui.available_width();
        let cols = if avail >= 640.0 { 4 } else { 2 };
        let gap = SP_SM;
        let card_w = ((avail - gap * (cols - 1) as f32) / cols as f32).floor().max(120.0);
        let card_h = 104.0;
        let mut picked = None;
        for chunk in items.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for &(value, label, style) in chunk {
                    let selected = norm_cur == value;
                    let (rect, resp) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
                    let fill = if selected {
                        Color32::from_rgba_unmultiplied(0x9E, 0x36, 0x3D, 0x3A)
                    } else if resp.hovered() {
                        c::FIELD_HOVER
                    } else {
                        c::CARD
                    };
                    let stroke = if selected {
                        Stroke::new(1.5, c::ACCENT_HOVER)
                    } else {
                        Stroke::new(1.0, c::CARD_LINE)
                    };
                    ui.painter().rect(rect, CornerRadius::same(R_MD), fill, stroke, StrokeKind::Inside);
                    if selected {
                        ui.painter().rect_filled(Rect::from_min_size(rect.left_top(), vec2(rect.width(), 3.0)), CornerRadius { nw: R_MD, ne: R_MD, sw: 0, se: 0 }, c::ACCENT);
                    }
                    let img_rect = Rect::from_min_max(pos2(rect.left() + 10.0, rect.top() + 8.0), pos2(rect.right() - 10.0, rect.bottom() - 28.0));
                    if let Some(st) = style {
                        if let Some(tex) = self.ctrl_art.texture(&ctx, st) {
                            let aspect = 2.0_f32;
                            let mut h = img_rect.height();
                            let mut w = h * aspect;
                            if w > img_rect.width() {
                                w = img_rect.width();
                                h = w / aspect;
                            }
                            let draw = Rect::from_center_size(img_rect.center(), vec2(w, h));
                            ui.painter().image(tex.id(), draw, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                        }
                    } else {
                        paint_text(ui, img_rect.center() - vec2(0.0, 6.0), Align2::CENTER_CENTER, "\u{E962}", icon(18.0), if selected { c::TEXT } else { c::SUB });
                        paint_text(ui, img_rect.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, self.t("prompts_auto_sub"), small(), c::SUB);
                    }
                    paint_text(ui, pos2(rect.center().x, rect.bottom() - 14.0), Align2::CENTER_CENTER, label, strong(), if selected { c::TEXT } else { c::NAV_TEXT });
                    if resp.has_focus() {
                        focus_ring(ui, rect, R_MD);
                    }
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        picked = Some(value);
                    }
                }
            });
            ui.add_space(gap);
        }
        if let Some(v) = picked {
            self.s.set("prompts", v);
        }
    }

    /// The native controls' keys: a key cap per function, clicked to take the next key pressed.
    fn key_editor(&mut self, ui: &mut egui::Ui) {
        let ini = PathBuf::from(self.s.get("game_dir").trim()).join(nativekeys::INI);
        let Ok(text) = std::fs::read_to_string(&ini) else {
            banner(ui, &fmt(self.t("keys_unread"), &[&ini.display().to_string()]), true);
            return;
        };
        // Waiting for a key: read from Windows (both Shifts, Ctrls and Alts, Caps Lock and the
        // mouse buttons), once the click that started it is let go; Esc, or leaving the window,
        // gives up.
        if let Some((n, armed)) = self.key_wait {
            ui.ctx().request_repaint();
            let down = |vk: u16| keymap::os_down(vk);
            if !ui.ctx().input(|i| i.focused) {
                self.key_wait = None;
            } else if !armed {
                if !keymap::any_down(&down) {
                    self.key_wait = Some((n, true));
                }
            } else if let Some(key) = keymap::pressed(&down) {
                self.key_wait = None;
                if key != "Esc" {
                    self.rebind(&ini, &text, n, key);
                    return;
                }
            }
        }
        let waiting = self.key_wait.map(|(n, _)| n);
        let mut clicked = None;
        let funcs = &keymap::FUNCTIONS;
        let half = funcs.len().div_ceil(2);
        ui.columns(2, |cols| {
            for (col, ui) in cols.iter_mut().enumerate() {
                for (n, f) in funcs.iter().enumerate().skip(col * half).take(half) {
                    let now = keymap::current(&text, f);
                    let r = ui.horizontal(|ui| {
                        ui.set_height(34.0);
                        ui.label(RichText::new(self.t(&format!("kb_{}", f.id))).font(body()).color(c::TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_space(10.0);
                            let shown = if waiting == Some(n) { "…".to_owned() } else { now.map_or_else(|| "—".to_owned(), keymap::cap) };
                            if keycap(ui, &shown, waiting == Some(n), now.is_some()).clicked() {
                                clicked = Some(n);
                            }
                        });
                    });
                    let rect = r.response.rect;
                    ui.painter().hline(rect.left()..=rect.right() - 10.0, rect.bottom() + 0.5, Stroke::new(1.0, c::LINE));
                    seek(ui, self.t(&format!("kb_{}", f.id)), rect, false);
                }
            }
        });
        if let Some(n) = clicked {
            self.key_wait = if waiting == Some(n) { None } else { Some((n, false)) };
            // One key editor waits at a time: Clancy's keys give up theirs.
            self.keys.wait = None;
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if button(ui, self.t("keys_default"), false, 0.0, 32.0).clicked() {
                let back = keymap::defaults(&text);
                self.key_wait = None;
                self.key_note = match std::fs::write(&ini, back) {
                    Ok(()) => self.t("keys_defaulted").to_owned(),
                    Err(e) => format!("{}: {e}", ini.display()),
                };
            }
            ui.add_space(10.0);
            let note = if waiting.is_some() { self.t("keys_waiting").to_owned() } else { self.key_note.clone() };
            ui.label(RichText::new(note).font(desc()).color(if waiting.is_some() { c::ACCENT_TEXT } else { c::SUB }));
        });
    }

    /// Function `n` of `keymap::FUNCTIONS` moved to `key` in `ini` (whose text is `text`): its key
    /// and `key` swap everything they do.
    fn rebind(&mut self, ini: &Path, text: &str, n: usize, key: &str) {
        let f = &keymap::FUNCTIONS[n];
        let Some(now) = keymap::current(text, f) else { return };
        if now == key {
            return;
        }
        let swapped = keymap::swap_in(text, now, key);
        self.key_note = match std::fs::write(ini, swapped) {
            Ok(()) => fmt(self.t("keys_moved"), &[self.t(&format!("kb_{}", f.id)), &keymap::cap(key), &keymap::cap(now)]),
            Err(e) => format!("{}: {e}", ini.display()),
        };
    }

    /// CLANCY'S KEYS: the keys of the layer's own `controls.ini`, read and written by `clancy.exe`
    /// with F10's rules ([`controls`]), where it has those commands ([`caps::CONTROLS`]); an older
    /// one is told to be updated, one that did not answer is offered a retry. Nothing is written
    /// while the game runs (F10 writes the whole file as it saves, which would undo the change),
    /// nor while the native controls (Mods) are on (they answer the keys then).
    pub(super) fn clancy_keys(&mut self, ui: &mut egui::Ui) {
        if self.root.layer.is_none() {
            return;
        }
        // Whether clancy.exe has the commands; `None`: it did not answer (which says nothing of them).
        let state = match (&self.caps, &self.caps_error) {
            (Some(c), _) => Some(c.has(caps::CONTROLS, 1)),
            (None, Some(_)) => None,
            (None, None) => return,
        };
        head(ui, self.t("grp_clancy_keys"), false);
        let Some(has) = state else {
            self.keys.wait = None;
            if self.caps_rx.is_some() {
                self.foot(ui, "ck_loading");
            } else if banner_action(ui, self.t("ck_no_answer"), true, Some(self.t("ck_retry"))) {
                self.load_caps();
            }
            return;
        };
        if !has {
            self.keys.wait = None;
            self.foot(ui, "ck_update");
            return;
        }
        let native = play::native_keys_active(&self.s);
        if native {
            self.foot(ui, "ck_native");
        }
        let running = !self.running.1.is_empty();
        if running {
            // F10 may change them meanwhile: read again once the game has left.
            self.keys.stale = true;
            self.keys.wait = None;
        } else if self.keys.stale && self.load_keys(true) {
            self.keys.stale = false;
        }
        self.load_keys(false);
        // The catalogue, or why not (`None`: on its way).
        let read: Result<std::rc::Rc<controls::Catalog>, Option<String>> = match &self.keys.cat {
            Some((l, Ok(cat))) if *l == self.lang => Ok(std::rc::Rc::clone(cat)),
            Some((l, Err(errors))) if *l == self.lang => {
                let said = controls::describe(errors, None, &|code: &str| controls::text_key(code).map(|k| self.t(&k)));
                Err(Some(if said.is_empty() { self.t("ck_unavailable").to_owned() } else { format!("{}\n{said}", self.t("ck_unavailable")) }))
            }
            _ => Err(None),
        };
        let cat = match read {
            Ok(cat) => cat,
            Err(Some(text)) if self.keys.rx.is_none() => {
                if banner_action(ui, &text, true, Some(self.t("ck_retry"))) {
                    self.load_keys(true);
                }
                return;
            }
            Err(_) => {
                self.foot(ui, "ck_loading");
                return;
            }
        };
        let hotkeys_enabled = !running && self.keys.write.is_none() && self.keys.rx.is_none();
        let enabled = hotkeys_enabled && !native;
        if native && self.keys.wait.as_ref().is_some_and(|(k, _)| !k.starts_with("hotkey_")) {
            self.keys.wait = None;
        }
        if running {
            banner(ui, self.t("ck_game_open"), true);
        }
        // Waiting for a key: the first pressed once the click that started it is let go. A frame
        // whose keys the capture took does nothing else (Space or Enter is not also a click).
        let mut captured = false;
        if hotkeys_enabled && self.keys.wait.is_some() {
            let (edit, took) = self.key_capture(ui, &cat);
            captured = took;
            if let Some(edit) = edit {
                self.write_keys(edit);
            }
        }
        // What the last change said (while the game runs, the word above stands for it).
        if !running && let Some((text, warn)) = &self.keys.note {
            banner(ui, text, *warn);
        }
        // The layout: Classic and Modern replace every key (asked first), Custom keeps them.
        let values: Vec<String> = cat.profiles.iter().map(|p| p.id.clone()).collect();
        let labels: Vec<String> = cat.profiles.iter().map(|p| p.name.clone()).collect();
        let mut picked = cat.current_profile.clone();
        let mut changed = false;
        let note = fmt(self.t("ck_profile_note"), &[cat.profile_name(controls::CLASSIC), cat.profile_name("modern"), cat.profile_name(controls::CUSTOM)]);
        card_help(ui, self.t("ck_profile"), Help::note(&note), (!enabled).then(Why::default), |ui| {
            changed = picker(ui, "ck_profile", &values, &labels, &mut picked, CTL_W);
        });
        // Only a pick among the layouts listed, from one of them: a list shown with a layout it does
        // not have would say a change at every frame (and ask at every frame).
        if changed && !captured && values.contains(&picked) && values.contains(&cat.current_profile) {
            self.pick_profile(&cat, &picked);
        }
        ui.add_space(SP_MD);
        let mut shown = self.keys.shown;
        self.key_board(ui, &cat, &mut shown);
        self.keys.shown = shown;
        ui.add_space(SP_SM);
        // Kept to one key: what is on it, and what waits for another meanwhile.
        let of_key = shown.and_then(key_board::board_key);
        if let Some(k) = of_key {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(fmt(self.t("ck_board_key"), &[&k.said(&cat)])).font(title_font()).color(c::TEXT));
                if button(ui, self.t("ck_board_all"), false, 0.0, CTL_H_SM).clicked() {
                    self.keys.shown = None;
                }
            });
            let fixed = k.fixed(&cat);
            if fixed.is_empty() && k.actions(&cat).is_empty() {
                self.foot(ui, "ck_none");
            }
            for id in fixed {
                let said = controls::fixed_text_key(id).map_or(id, |t| self.t(t));
                ui.label(RichText::new(said).font(desc()).color(c::SUB));
            }
        } else {
            self.foot(ui, "ck_board_note");
        }
        let waits = self.keys.wait.as_ref().map(|(key, _)| key.clone());
        let listed: Option<Vec<String>> = of_key.map(|k| k.actions(&cat).iter().map(|b| b.key.clone()).chain(waits).collect());
        // The actions by the catalogue's sections, as F10 lists them.
        let mut act = None;
        for (title, mut list) in cat.groups() {
            if let Some(listed) = &listed {
                list.retain(|b| listed.contains(&b.key));
                if list.is_empty() {
                    continue;
                }
            }
            if !title.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(title.to_uppercase()).font(desc()).color(c::SUB));
                ui.add_space(2.0);
            }
            for b in list {
                let row_enabled = enabled || (hotkeys_enabled && b.section == "clancy_hotkeys");
                if let Some(a) = self.key_row(ui, &cat, b, row_enabled) {
                    act = Some(a);
                }
            }
        }
        ui.add_space(SP_SM);
        let any = cat.bindings.iter().any(|b| !cat.is_default(&b.key));
        let all = ui.add_enabled_ui(enabled && any, |ui| button(ui, self.t("ck_reset_all"), false, 0.0, CTL_H_SM)).inner;
        if captured {
            return;
        }
        if all.clicked() {
            let ask = fmt(self.t("ck_reset_all_ask"), &[cat.profile_name(cat.reset_profile())]);
            self.ask_verb(ask, "b_reset_now", Then::KeysResetAll);
        }
        match act {
            Some(KeyAct::Change(key)) => {
                self.keys.wait = Some((key, false));
                self.keys.pending = None;
                self.keys.note = None;
                // One key editor waits at a time; the button that started it gives up the
                // keyboard, so that a Space or an Enter is the capture's, not a click again.
                self.key_wait = None;
                ui.ctx().memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id);
                    }
                });
                ui.ctx().request_repaint();
            }
            Some(KeyAct::Cancel) => {
                self.keys.wait = None;
                self.keys.pending = None;
                self.keys.note = None;
            }
            Some(KeyAct::Clear(key)) => self.write_keys(controls::Edit::Keys(vec![(key, Vec::new())])),
            Some(KeyAct::Reset(key)) => self.write_keys(controls::Edit::Reset(key)),
            None => {}
        }
    }

    /// The keys' catalogue in the launcher's language, as last read.
    pub(super) fn keys_catalog(&self) -> Option<&controls::Catalog> {
        match &self.keys.cat {
            Some((l, Ok(cat))) if *l == self.lang => Some(&**cat),
            _ => None,
        }
    }

    /// The keys' catalogue asked of `clancy.exe` on a thread of its own: once a language, data folder
    /// and game folder (the file is found by them), and again when `again` (after a write, after the
    /// game ran, a retry); one asked again while another is under way follows it. Whether a read was
    /// started or put after the one under way.
    fn load_keys(&mut self, again: bool) -> bool {
        let Some(layer) = self.root.layer.clone() else { return false };
        if self.keys.rx.is_some() {
            if again {
                self.keys.again_after = true;
            }
            return again;
        }
        let lang = self.lang;
        let place = (layer.data.clone(), self.s.get("game_dir").trim().to_owned());
        let have = self.keys.cat.as_ref().is_some_and(|(l, _)| *l == lang) && self.keys.place.as_ref() == Some(&place);
        if have && !again {
            return false;
        }
        let env = play::helper_environment(&self.s, &layer);
        let code = lang.code();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(controls::load(&layer, &env, code));
        });
        self.keys.rx = Some((lang, rx));
        self.keys.place = Some(place);
        true
    }

    /// The answers of the keys' threads: the catalogue read (and one asked for meanwhile started);
    /// a write ended (said, and the catalogue read again after it).
    pub(super) fn poll_keys(&mut self) {
        let read = self.keys.rx.as_ref().and_then(|(l, rx)| match rx.try_recv() {
            Ok(answer) => Some((*l, answer)),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some((*l, Err(Vec::new()))),
        });
        if let Some((l, answer)) = read {
            self.keys.cat = Some((l, answer.map(std::rc::Rc::new)));
            self.keys.rx = None;
            if std::mem::take(&mut self.keys.again_after) {
                self.load_keys(true);
            }
        }
        let written = self.keys.write.as_ref().and_then(|(rx, before)| match rx.try_recv() {
            Ok(outcome) => Some((outcome, before.clone())),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some((controls::Outcome::Failed(Vec::new()), before.clone())),
        });
        if let Some((outcome, before)) = written {
            self.keys.write = None;
            self.keys_written(outcome, &before);
        }
    }

    /// A write's end, said: a change that made the layout Custom, or why nothing was written (in
    /// the launcher's words for each code); the catalogue is read again either way.
    fn keys_written(&mut self, outcome: controls::Outcome, before: &str) {
        self.keys.note = match outcome {
            controls::Outcome::Done(now) => {
                (now == controls::CUSTOM && !before.is_empty() && before != controls::CUSTOM).then(|| (self.t("ck_custom_now").to_owned(), false))
            }
            controls::Outcome::Failed(errors) => {
                let said = controls::describe(&errors, self.keys_catalog(), &|code: &str| controls::text_key(code).map(|k| self.t(&k)));
                Some((if said.is_empty() { self.t("ck_failed").to_owned() } else { said }, true))
            }
        };
        self.load_keys(true);
    }

    /// A change of Clancy's keys, written by `clancy.exe` on a thread of its own (the game's
    /// environment and folder); refused while the game runs or the native controls are on, and
    /// where an id or a key name is not of the runtime's shape ([`controls::Edit::valid`]).
    pub(super) fn write_keys(&mut self, edit: controls::Edit) {
        self.keys.wait = None;
        self.keys.pending = None;
        if !self.running.1.is_empty() || self.game_running_here() {
            self.keys.note = Some((self.t("ck_game_open").to_owned(), true));
            return;
        }
        if play::native_keys_active(&self.s) {
            self.keys.note = Some((self.t("ck_native").to_owned(), true));
            return;
        }
        let Some(layer) = self.root.layer.clone() else { return };
        if self.keys.write.is_some() {
            return;
        }
        if !edit.valid() {
            self.keys.note = Some((self.t("ck_failed").to_owned(), true));
            return;
        }
        let before = self.keys_catalog().map_or_else(String::new, |c| c.current_profile.clone());
        let rx = self.send_keys(&layer, edit);
        self.keys.write = Some((rx, before));
        self.keys.note = None;
    }

    /// A write run by `clancy.exe` on a thread of its own: its end comes on the channel.
    #[cfg(not(test))]
    fn send_keys(&mut self, layer: &paths::Layer, edit: controls::Edit) -> Receiver<controls::Outcome> {
        let env = play::helper_environment(&self.s, layer);
        let (layer, code) = (layer.clone(), self.lang.code());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(controls::run(&layer, &env, &edit, code));
        });
        rx
    }

    /// The tests': the write kept, and no clancy.exe run (its end never comes).
    #[cfg(test)]
    fn send_keys(&mut self, _layer: &paths::Layer, edit: controls::Edit) -> Receiver<controls::Outcome> {
        self.keys.sent.push(edit);
        channel().1
    }

    /// A layout picked: Classic and Modern replace every key, so they are asked about first; Custom
    /// only names it.
    pub(super) fn pick_profile(&mut self, cat: &controls::Catalog, id: &str) {
        match controls::switch(cat, id) {
            controls::Switch::Same => {}
            controls::Switch::Keeps => self.write_keys(controls::Edit::Profile(id.to_owned())),
            controls::Switch::Replaces => {
                let ask = fmt(self.t("ck_profile_ask"), &[cat.profile_name(id)]);
                self.ask(ask, Kind::Warning, Then::KeysProfile(id.to_owned()));
            }
        }
    }

    /// While a row waits for a key: Esc gives up, a reserved key or one the game has no name for
    /// is said (and it waits on), any other is the action's new key; a modifier counts at its
    /// release. Leaving the window gives up. The frame's key events are taken out once it waits
    /// (no button has them too). The write asked for, and whether the frame's input was a press.
    fn key_capture(&mut self, ui: &egui::Ui, cat: &controls::Catalog) -> (Option<controls::Edit>, bool) {
        let Some((action, armed)) = self.keys.wait.clone() else { return (None, false) };
        let ctx = ui.ctx().clone();
        if !ctx.input(|i| i.focused) {
            self.keys.wait = None;
            self.keys.pending = None;
            return (None, false);
        }
        if !armed {
            // The click (or the key) that started it, let go first; until then a frame now and
            // then (no frame comes by itself while all is still).
            if ctx.input(|i| i.pointer.any_down() || !i.keys_down.is_empty()) {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                return (None, false);
            }
            self.keys.wait = Some((action.clone(), true));
        }
        let events = ctx.input_mut(|i| {
            let events = i.events.clone();
            i.events.retain(|e| !matches!(e, egui::Event::Key { .. }));
            events
        });
        let mut pending = self.keys.pending.take();
        let got = controls::capture_for(cat, &action, &events, &mut pending);
        self.keys.pending = pending;
        let took = got != controls::Capture::Nothing;
        let edit = match got {
            controls::Capture::Nothing => None,
            controls::Capture::Cancel => {
                self.keys.wait = None;
                self.keys.note = None;
                None
            }
            controls::Capture::Reserved(name) => {
                self.keys.note = Some((fmt(self.t("ck_reserved"), &[&controls::cap(&name)]), true));
                None
            }
            controls::Capture::Unknown => {
                self.keys.note = Some((self.t("ck_unknown_key").to_owned(), true));
                None
            }
            controls::Capture::Key(name) => {
                self.keys.wait = None;
                Some(controls::Edit::Keys(vec![(action, vec![name])]))
            }
        };
        (edit, took)
    }

    /// An action's row: its name and help on the left, which wrap before what is on the right (its
    /// keys, Change and Reset; while it waits for a key, None and Cancel); where under 160 points
    /// would be left for the words, those go under them. What else is on its keys is said under
    /// the help. What was clicked.
    fn key_row(&self, ui: &mut egui::Ui, cat: &controls::Catalog, b: &controls::Binding, enabled: bool) -> Option<KeyAct> {
        let waiting = self.keys.wait.as_ref().is_some_and(|(k, _)| *k == b.key);
        let keys = cat.keys_of(&b.key);
        // The caps: the first keys, the others counted; None (in SUB) for none.
        let caps: Vec<(String, bool)> = if waiting {
            vec![("\u{2026}".to_owned(), true)]
        } else if keys.is_empty() {
            vec![(self.t("ck_none").to_owned(), false)]
        } else {
            let mut v: Vec<(String, bool)> = keys.iter().take(controls::SHOWN_KEYS).map(|k| (controls::cap(k), true)).collect();
            if keys.len() > controls::SHOWN_KEYS {
                v.push((format!("+{}", keys.len() - controls::SHOWN_KEYS), true));
            }
            v
        };
        let buttons: [(&str, bool); 2] =
            if waiting { [(self.t("ck_none"), true), (self.t("ck_cancel"), true)] } else { [(self.t("ck_change"), true), (self.t("ck_reset"), !cat.is_default(&b.key))] };
        // The right side's width as its controls draw it: a cap's words (30 at least) and 22 more,
        // a button's words and its padding, the space after each.
        let gap = ui.spacing().item_spacing.x;
        let pad = ui.spacing().button_padding.x;
        let caps_w: f32 = caps.iter().map(|(s, _)| text_width(ui, s, strong()).max(30.0) + 22.0 + gap).sum();
        let buttons_w: f32 = buttons.iter().map(|(s, _)| (text_width(ui, s, strong()) + 2.0 * pad).ceil() + gap).sum();
        // What they took when last drawn counts over the reckoning (a button's own least width,
        // the theme's padding): the reckoning alone let a narrow window cut the last button off.
        let side_id = ui.scope_id().with(("clancy key row", &b.key));
        let drawn_w = ui.ctx().data(|d| d.get_temp::<f32>(side_id)).unwrap_or(0.0);
        let below = ui.available_width() - (caps_w + buttons_w).max(drawn_w) - SP_XL < 160.0;
        let mut side_w = 0.0;
        let (note, more) = option_note(&b.help, None);
        let conflicts: Vec<String> = cat
            .conflicts_of(&b.key)
            .into_iter()
            .map(|(other, key)| {
                let other = if cat.is_fixed(other) {
                    controls::fixed_text_key(other).map_or_else(|| other.to_owned(), |k| self.t(k).to_owned())
                } else {
                    cat.binding(other).map_or_else(|| other.to_owned(), |o| o.name.clone())
                };
                fmt(self.t("ck_conflict"), &[&controls::cap(key), &other])
            })
            .collect();
        let (title_color, note_color) = if enabled { (c::TEXT, c::SUB) } else { (c::DIM, c::DIM) };
        let words = |ui: &mut egui::Ui| {
            ui.vertical(|ui| {
                // Never wider than the room the keys and buttons on the right leave.
                ui.set_max_width(ui.available_width().min(NOTE_W));
                ui.spacing_mut().item_spacing.y = SP_XS;
                title_line(ui, RichText::new(&b.name).font(title_font()).color(title_color), &more);
                if waiting {
                    ui.add(egui::Label::new(RichText::new(self.t("ck_waiting")).font(desc()).color(c::ACCENT_TEXT)).wrap());
                } else if !note.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&note).font(desc()).color(note_color)).wrap());
                }
                for line in &conflicts {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = SP_XS;
                        ui.label(RichText::new("\u{E7BA}").font(icon(8.5)).color(c::WARN));
                        ui.add(egui::Label::new(RichText::new(line).font(desc()).color(title_color)).wrap());
                    });
                }
            });
        };
        let mut clicked = None;
        let r = egui::Frame::new().inner_margin(egui::Margin::symmetric(0, SP_MD as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if below {
                words(ui);
                ui.add_space(SP_SM);
                ui.horizontal(|ui| {
                    side_w = ui
                        .add_enabled_ui(enabled, |ui| {
                            clicked = key_controls(ui, &b.name, &caps, &buttons, waiting, false);
                        })
                        .response
                        .rect
                        .width();
                });
            } else {
                egui::Sides::new().shrink_left().spacing(SP_XL).show(ui, words, |ui| {
                    side_w = ui
                        .add_enabled_ui(enabled, |ui| {
                            clicked = key_controls(ui, &b.name, &caps, &buttons, waiting, true);
                        })
                        .response
                        .rect
                        .width();
                });
            }
        });
        if side_w > 0.0 && (side_w - drawn_w).abs() > 0.5 {
            ui.ctx().data_mut(|d| d.insert_temp(side_id, side_w));
            ui.ctx().request_repaint();
        }
        let rect = r.response.rect;
        ui.painter().hline(rect.x_range(), rect.bottom() + 0.5, Stroke::new(1.0, c::LINE));
        ui.add_space(1.0);
        seek(ui, &b.name, rect, false);
        let key = b.key.clone();
        Some(match (clicked?, waiting) {
            (0, true) | (2, true) => KeyAct::Cancel,
            (1, true) => KeyAct::Clear(key),
            (2, false) => KeyAct::Reset(key),
            _ => KeyAct::Change(key),
        })
    }
}

/// What a row of Clancy's keys asks for.
enum KeyAct {
    /// Wait for a key for this action.
    Change(String),
    /// Stop waiting.
    Cancel,
    /// The action's keys taken away.
    Clear(String),
    /// The action back to its layout's keys.
    Reset(String),
}

/// The right side of a key's row, left to right: its caps, then its two buttons (each with whether
/// it can be pressed: Reset, with nothing to put back, keeps its place and is not drawn); `rtl` where the layout adds from the right (the row's [`egui::Sides`]).
/// What was clicked: 0 a cap, 1 and 2 the buttons. A screen reader hears each with the action's
/// `name` ("Jump: Space", "Change: Jump"), as many rows have the same buttons.
fn key_controls(ui: &mut egui::Ui, name: &str, caps: &[(String, bool)], buttons: &[(&str, bool); 2], waiting: bool, rtl: bool) -> Option<usize> {
    let n = caps.len();
    let mut order: Vec<usize> = (0..n + buttons.len()).collect();
    if rtl {
        order.reverse();
    }
    let mut clicked = None;
    for i in order {
        if i < n {
            let (s, known) = &caps[i];
            if keycap_said(ui, s, &format!("{name}: {s}"), waiting, *known).clicked() {
                clicked = Some(0);
            }
        } else {
            let (label, on) = buttons[i - n];
            if !on && !waiting {
                let w = (text_width(ui, label, strong()) + 2.0 * ui.spacing().button_padding.x).ceil();
                ui.allocate_exact_size(vec2(w, CTL_H_SM), Sense::hover());
                continue;
            }
            if ui.add_enabled_ui(on, |ui| button_said(ui, label, &format!("{label}: {name}"), false, 0.0, CTL_H_SM)).inner.clicked() {
                clicked = Some(i - n + 1);
            }
        }
    }
    clicked
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::folder;
    use super::*;

    /// A catalogue as `clancy.exe controls-catalog` writes it: Custom, crouch off its default, the
    /// radio on the pause key (fixed).
    const CATALOG: &str = "controls\t1\n\
        file\tD:\\Clancy\\data\\7952987A\\controls.ini\n\
        current_profile\tcustom\n\
        profile\tclassic\tClassic PC\t1\n\
        profile\tmodern\tModern PC\t0\n\
        profile\tcustom\tCustom\t0\n\
        section\ton_foot\tOn foot\n\
        binding\tjump\ton_foot\tJump\tJump or climb.\tSpace\t\n\
        binding\tcrouch\ton_foot\tCrouch\tCrouch or take cover.\tLCtrl\t\n\
        binding\tradio\tmenus\tRadio\tThe radio wheel.\tQ\t\n\
        preset\tclassic\tjump\tSpace\n\
        preset\tclassic\tcrouch\tLCtrl\n\
        preset\tclassic\tradio\tQ\n\
        current\tjump\tSpace\n\
        current\tcrouch\tC\n\
        current\tradio\tP\n\
        keyname\tC\n\
        keyname\tP\n\
        keyname\tQ\n\
        keyname\tF9\n\
        keyname\tF10\n\
        keyname\tSpace\tSPACE\n\
        keyname\tLCtrl\tLCTRL\n\
        keyname\tMouse2\tMOUSE2\n\
        reserved\tMouse1\n\
        reserved\tMouse2\n\
        reserved\tF9\n\
        reserved\tF10\n\
        fixed\tpause\tP\n\
        conflict\tradio\tpause\tP\n";

    /// `app` with the keys' catalogue read for its folders (so that no clancy.exe is asked).
    pub(in crate::ui) fn with_keys(app: &mut App) {
        let layer = app.root.layer.clone().expect("a layer");
        app.keys.cat = Some((app.lang, Ok(std::rc::Rc::new(controls::parse(CATALOG).expect("a catalogue")))));
        app.keys.place = Some((layer.data, app.s.get("game_dir").trim().to_owned()));
    }

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        fonts(&ctx, false);
        style(&ctx);
        ctx
    }

    fn painted(shape: &egui::epaint::Shape, words: &mut Vec<(String, Rect)>) {
        match shape {
            egui::epaint::Shape::Text(t) => words.push((t.galley.job.text.clone(), t.visual_bounding_rect())),
            egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| painted(s, words)),
            _ => {}
        }
    }

    /// The rows and headings a frame drew, and the words it painted with their places.
    type Drawn = (Vec<(bool, String)>, Vec<(String, Rect)>);

    /// A frame of `draw` in a column `width` wide, with `events`: the rows and headings it drew, and
    /// the words it painted with their places.
    fn frame_of(app: &mut App, ctx: &egui::Context, width: f32, events: Vec<egui::Event>, draw: fn(&mut App, &mut egui::Ui)) -> Drawn {
        ctx.data_mut(|d| d.remove_temp::<Vec<(bool, String)>>(drawn_id()));
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 1600.0));
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 1600.0))), |ui| draw(&mut *app, ui));
        });
        let drawn = ctx.data(|d| d.get_temp::<Vec<(bool, String)>>(drawn_id())).unwrap_or_default();
        let mut words = Vec::new();
        out.shapes.iter().for_each(|s| painted(&s.shape, &mut words));
        out.textures_delta.clear();
        (drawn, words)
    }

    /// A frame of Clancy's keys.
    fn draw(app: &mut App, ctx: &egui::Context, width: f32, events: Vec<egui::Event>) -> Drawn {
        frame_of(app, ctx, width, events, App::clancy_keys)
    }

    fn has(words: &[(String, Rect)], text: &str) -> bool {
        words.iter().any(|(w, _)| w == text)
    }

    /// The place of the `n`th text of `words` from the top (the rows' buttons share their words).
    fn nth(words: &[(String, Rect)], text: &str, n: usize) -> Rect {
        let mut found: Vec<Rect> = words.iter().filter(|(w, _)| w == text).map(|(_, r)| *r).collect();
        found.sort_by(|a, b| a.top().total_cmp(&b.top()));
        *found.get(n).unwrap_or_else(|| panic!("no {n}th {text:?}"))
    }

    /// A click of the left button at `at`, as a mouse gives it (over it, down, up).
    fn click(app: &mut App, ctx: &egui::Context, at: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        draw(app, ctx, 900.0, vec![egui::Event::PointerMoved(at)]);
        draw(app, ctx, 900.0, vec![button(true)]);
        draw(app, ctx, 900.0, vec![button(false)]);
    }

    fn key(key: egui::Key) -> Vec<egui::Event> {
        let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        vec![event(true), event(false)]
    }

    /// A key pressed (`true`) or let go alone, with `modifiers` held.
    fn half(key: egui::Key, pressed: bool, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        vec![egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }]
    }

    /// The places of the keyboard's focus rings (2 points of FOCUS) a frame painted.
    fn rings(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> Vec<Rect> {
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<Rect>) {
            match shape {
                egui::epaint::Shape::Rect(r) if r.stroke.color == c::FOCUS && r.stroke.width >= 2.0 => out.push(r.rect),
                egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 1600.0))), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 1600.0))), |ui| app.clancy_keys(ui));
        });
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| walk(&s.shape, &mut found));
        out.textures_delta.clear();
        found
    }

    /// Not known yet: nothing; an older clancy.exe: the heading and a word to update it, no row; one
    /// that has the commands: the layout and every action, and a conflict said by the launcher's
    /// name for the fixed key.
    #[test]
    fn the_keys_are_offered_only_where_clancy_exe_has_them() {
        let (dir, mut app) = folder("ck-caps");
        let ctx = context();
        let (drawn, _) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert!(drawn.is_empty(), "{drawn:?}");
        app.caps = Some(caps::Caps::default());
        let (drawn, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert_eq!(drawn, vec![(true, app.t("grp_clancy_keys").to_owned())]);
        assert!(has(&words, app.t("ck_update")));
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let (drawn, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        let rows: Vec<&str> = drawn.iter().filter(|(heading, _)| !heading).map(|(_, t)| t.as_str()).collect();
        assert_eq!(rows, [app.t("ck_profile"), "Jump", "Crouch", "Radio"]);
        assert!(!has(&words, app.t("ck_update")));
        assert!(has(&words, &fmt(app.t("ck_conflict"), &["P", app.t("ck_fixed_pause")])), "the radio on the pause key");
        // The keys now, and none for an action without (its cap dimmed, its word the launcher's).
        assert!(has(&words, "Space") && has(&words, "C") && has(&words, "P"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A clancy.exe that did not answer is not one without the commands: an error and a retry, not
    /// "update Clancy"; a read of the keys that did not end in time the same.
    #[test]
    fn no_answer_is_said_with_a_retry_not_as_an_older_clancy() {
        let (dir, mut app) = folder("ck-no-answer");
        let ctx = context();
        app.caps_error = Some(controls::TIMEOUT.to_owned());
        let (drawn, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert_eq!(drawn, vec![(true, app.t("grp_clancy_keys").to_owned())]);
        assert!(has(&words, app.t("ck_no_answer")) && has(&words, app.t("ck_retry")));
        assert!(!has(&words, app.t("ck_update")));
        // The keys' read ended after its time: said, with a retry.
        app.caps_error = None;
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let late = vec![controls::ControlError { action: String::new(), code: controls::TIMEOUT.to_owned(), reason: controls::TIMEOUT.to_owned() }];
        app.keys.cat = Some((app.lang, Err(late)));
        let (drawn, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert!(drawn.iter().all(|(heading, _)| *heading), "no row without a catalogue");
        assert!(has(&words, &format!("{}\n{}", app.t("ck_unavailable"), app.t("ck_timeout"))) && has(&words, app.t("ck_retry")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the native controls on (Mods), Clancy's keys do not count: shown, not to be changed,
    /// saying why; and Change of one key editor gives up the other's wait.
    #[test]
    fn with_the_native_controls_on_the_keys_are_off() {
        let (dir, mut app) = folder("ck-native");
        let ctx = context();
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        let at = nth(&words, app.t("ck_change"), 0).center();
        app.key_wait = Some((0, true));
        click(&mut app, &ctx, at);
        assert_eq!(app.keys.wait, Some(("jump".to_owned(), false)));
        assert_eq!(app.key_wait, None, "one editor waits at a time");
        // The native controls set up in the game's folder and on.
        let game = PathBuf::from(app.s.get("game_dir"));
        for file in ["amd_fidelityfx_loader_xbox_original.dll", "amd_fidelityfx_loader_xbox.dll", nativekeys::INI] {
            std::fs::write(game.join(file), b"x").unwrap();
        }
        app.s.set("native_keys", "on");
        assert!(play::native_keys_active(&app.s));
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert!(has(&words, app.t("ck_native")));
        assert_eq!(app.keys.wait, None);
        click(&mut app, &ctx, at);
        assert_eq!(app.keys.wait, None, "Change is off");
        app.write_keys(controls::Edit::Reset("jump".to_owned()));
        assert!(app.keys.sent.is_empty() && app.keys.write.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// From the keyboard: Tab to Change, Space opens the wait (the button gives up the keyboard);
    /// the next Space is the key taken, and does not open the wait again.
    #[test]
    fn space_opens_the_wait_from_the_keyboard_and_is_then_the_key_taken() {
        let (dir, mut app) = folder("ck-space");
        let ctx = context();
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        // Crouch's Change (Jump's Reset is off: it is at its default).
        let change = nth(&words, app.t("ck_change"), 1);
        let mut found = false;
        for _ in 0..16 {
            rings(&mut app, &ctx, key(egui::Key::Tab));
            // A frame with no key: the focus where the Tab left it.
            if rings(&mut app, &ctx, Vec::new()).iter().any(|r| r.contains(change.center())) {
                found = true;
                break;
            }
        }
        assert!(found, "Tab never reached Change");
        draw(&mut app, &ctx, 900.0, key(egui::Key::Space));
        assert_eq!(app.keys.wait, Some(("crouch".to_owned(), false)));
        assert!(ctx.memory(|m| m.focused()).is_none(), "Change kept the keyboard");
        draw(&mut app, &ctx, 900.0, Vec::new());
        draw(&mut app, &ctx, 900.0, key(egui::Key::Space));
        assert_eq!(app.keys.sent, vec![controls::Edit::Keys(vec![("crouch".to_owned(), vec!["Space".to_owned()])])]);
        assert_eq!(app.keys.wait, None, "the Space taken opened the wait again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A modifier is taken as it is let go, alone: Ctrl down then up is LCtrl; Ctrl+Space is nothing.
    #[test]
    fn a_modifier_is_the_key_taken_only_alone_and_at_its_release() {
        let (dir, mut app) = folder("ck-modifier");
        let ctx = context();
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let ctrl = egui::Modifiers::CTRL;
        app.keys.wait = Some(("jump".to_owned(), true));
        draw(&mut app, &ctx, 900.0, half(egui::Key::ControlLeft, true, ctrl));
        draw(&mut app, &ctx, 900.0, [half(egui::Key::Space, true, ctrl), half(egui::Key::Space, false, ctrl)].concat());
        draw(&mut app, &ctx, 900.0, half(egui::Key::ControlLeft, false, egui::Modifiers::NONE));
        assert!(app.keys.sent.is_empty(), "Ctrl+Space took a key");
        assert_eq!(app.keys.wait, Some(("jump".to_owned(), true)));
        draw(&mut app, &ctx, 900.0, half(egui::Key::ControlLeft, true, ctrl));
        assert!(app.keys.sent.is_empty(), "Ctrl taken as it went down");
        draw(&mut app, &ctx, 900.0, half(egui::Key::ControlLeft, false, egui::Modifiers::NONE));
        assert_eq!(app.keys.sent, vec![controls::Edit::Keys(vec![("jump".to_owned(), vec!["LCtrl".to_owned()])])]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the game open the keys are not changed (F10 writes the whole file as it saves): every
    /// control is off, the reason is said, and a write is refused; once it has left, the catalogue
    /// is to be read again and Change works.
    #[test]
    fn with_the_game_open_nothing_can_be_changed_and_it_says_why() {
        let (dir, mut app) = folder("ck-running");
        let ctx = context();
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        app.running.1 = vec![4242];
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert!(has(&words, app.t("ck_game_open")));
        let change = nth(&words, app.t("ck_change"), 0);
        click(&mut app, &ctx, change.center());
        assert!(app.keys.wait.is_none(), "Change is off while the game runs");
        app.write_keys(controls::Edit::Reset("jump".to_owned()));
        assert!(app.keys.write.is_none());
        assert_eq!(app.keys.note.as_ref().map(|(t, warn)| (t.as_str(), *warn)), Some((app.t("ck_game_open"), true)));
        assert!(app.keys.stale, "F10 may change the keys meanwhile");
        // The game has left (its read again is not asked of a clancy.exe here): Change waits.
        app.running.1.clear();
        app.keys.stale = false;
        app.keys.note = None;
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert!(!has(&words, app.t("ck_game_open")));
        let at = nth(&words, app.t("ck_change"), 0).center();
        click(&mut app, &ctx, at);
        assert_eq!(app.keys.wait, Some(("jump".to_owned(), false)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Change waits for the next key once the click that started it is let go: a reserved key is
    /// refused with a word (and it waits on), Esc gives up, and Enter does not start the game meanwhile.
    #[test]
    fn a_reserved_key_is_refused_and_esc_gives_up() {
        let (dir, mut app) = folder("ck-capture");
        let ctx = context();
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        let at = nth(&words, app.t("ck_change"), 1).center();
        click(&mut app, &ctx, at);
        assert_eq!(app.keys.wait, Some(("crouch".to_owned(), false)));
        // Let go: it takes keys from now on; its row says so.
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert_eq!(app.keys.wait, Some(("crouch".to_owned(), true)));
        assert!(has(&words, app.t("ck_waiting")) && has(&words, app.t("ck_none")) && has(&words, app.t("ck_cancel")));
        draw(&mut app, &ctx, 900.0, key(egui::Key::F10));
        assert_eq!(app.keys.wait, Some(("crouch".to_owned(), true)), "a reserved key is not taken");
        assert_eq!(app.keys.note, Some((fmt(app.t("ck_reserved"), &["F10"]), true)));
        assert!(app.keys.write.is_none());
        // The search is not opened over it, nor PLAY started by its Enter.
        app.open_search(&ctx);
        assert!(!app.search.open);
        draw(&mut app, &ctx, 900.0, key(egui::Key::Escape));
        assert_eq!((app.keys.wait.clone(), app.keys.note.clone()), (None, None));
        assert!(app.keys.write.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is not of the runtime's shape never reaches clancy.exe: refused, saying so.
    #[test]
    fn a_write_with_an_odd_id_or_key_is_refused() {
        let (dir, mut app) = folder("ck-odd");
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        app.write_keys(controls::Edit::Keys(vec![("jump".to_owned(), vec!["A B".to_owned()])]));
        app.write_keys(controls::Edit::Profile("--file".to_owned()));
        assert!(app.keys.sent.is_empty());
        assert_eq!(app.keys.note.as_ref().map(|(t, _)| t.as_str()), Some(app.t("ck_failed")));
        app.write_keys(controls::Edit::Reset("jump".to_owned()));
        assert_eq!(app.keys.sent, vec![controls::Edit::Reset("jump".to_owned())]);
        // While a write is under way, PLAY waits.
        assert!(app.keys.write.is_some());
        let ctx = context();
        let input = egui::RawInput::default();
        let mut out = ctx.run_ui(input, |ui| app.play(ui.ctx(), 0));
        out.textures_delta.clear();
        assert!(app.dialogs.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A layout the list does not have (a newer runtime's, or none) asks nothing, at any frame.
    #[test]
    fn a_layout_not_listed_asks_nothing() {
        let (dir, mut app) = folder("ck-odd-profile");
        let ctx = context();
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let mut odd = app.keys_catalog().cloned().expect("read");
        odd.current_profile = "esports".to_owned();
        app.keys.cat = Some((app.lang, Ok(std::rc::Rc::new(odd))));
        for _ in 0..3 {
            draw(&mut app, &ctx, 900.0, Vec::new());
        }
        assert!(app.dialogs.is_empty() && app.keys.sent.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Classic and Modern replace every key: asked first, nothing written before the answer; the one
    /// in use is nothing; Custom keeps the keys and is not asked.
    #[test]
    fn a_switch_to_classic_or_modern_is_asked_first() {
        let (dir, mut app) = folder("ck-profile");
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let cat = app.keys_catalog().cloned().expect("read");
        app.pick_profile(&cat, "modern");
        assert_eq!(app.dialogs.len(), 1);
        let d = app.dialogs.front().expect("a question");
        assert_eq!(d.text, fmt(app.t("ck_profile_ask"), &["Modern PC"]));
        assert!(matches!(&d.yes, Then::KeysProfile(id) if id == "modern"));
        assert!(app.keys.write.is_none(), "nothing written before the answer");
        app.dialogs.clear();
        app.pick_profile(&cat, "custom");
        assert!(app.dialogs.is_empty() && app.keys.write.is_none());
        // From Classic to Custom: not asked (written at once; refused here, the game running).
        let mut classic = cat.clone();
        classic.current_profile = "classic".to_owned();
        app.running.1 = vec![4242];
        app.pick_profile(&classic, "custom");
        assert!(app.dialogs.is_empty());
        assert_eq!(app.keys.note.as_ref().map(|(t, _)| t.as_str()), Some(app.t("ck_game_open")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// In every row the words wrap before what is on the right, never under it; where too little
    /// would be left for them, the keys and buttons go under the words.
    #[test]
    fn a_rows_words_wrap_before_its_buttons_or_the_buttons_go_under() {
        let (dir, mut app) = folder("ck-layout");
        let ctx = context();
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let mut beside = Vec::new();
        for width in [900.0, 560.0, 420.0, 300.0] {
            let (_, words) = draw(&mut app, &ctx, width, Vec::new());
            let (name, note) = (nth(&words, "Crouch", 0), nth(&words, "Crouch or take cover.", 0));
            // (The first C is the one of the keyboard drawn above the rows.)
            let (cap, reset) = (nth(&words, "C", 1), nth(&words, app.t("ck_reset"), 1));
            let side = cap.top() < note.bottom();
            if side {
                assert!(name.right() <= cap.left() && note.right() <= cap.left(), "{width}: the words run under the keys");
            } else {
                assert!(cap.top() >= note.bottom() && reset.top() >= note.bottom(), "{width}: the keys are not under the words");
            }
            assert!(reset.right() <= width + 0.5, "{width}: Reset is cut off");
            beside.push(side);
        }
        assert_eq!(beside, [true, true, true, false]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A click on a key of the drawing keeps the list to what is on it; a second one shows all again.
    #[test]
    fn a_key_of_the_drawing_keeps_the_list_to_its_actions() {
        let (dir, mut app) = folder("ck-board");
        let ctx = context();
        app.caps = Some(caps::Caps::parse("controls\t1\n"));
        with_keys(&mut app);
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert!(has(&words, "Crouch") && has(&words, "Jump") && has(&words, app.t("ck_board_note")));
        let c = nth(&words, "C", 0).center();
        click(&mut app, &ctx, c);
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert!(has(&words, "Crouch") && !has(&words, "Jump") && has(&words, &fmt(app.t("ck_board_key"), &["C"])));
        click(&mut app, &ctx, c);
        let (_, words) = draw(&mut app, &ctx, 900.0, Vec::new());
        assert!(has(&words, "Crouch") && has(&words, "Jump"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The button icons: the catalogue's looks and words where clancy.exe has them; else the five of
    /// before; the look chosen kept while the catalogue is on its way; one not offered is Automatic.
    #[test]
    fn the_button_icons_come_from_the_catalogue_with_the_five_of_before_else() {
        let (dir, mut app) = folder("ck-prompts");
        let ctx = context();
        let five = ["auto", "xbox", "playstation", "nintendo", "keys"];
        app.caps = Some(caps::Caps::default());
        assert_eq!(app.choices("prompts").0, five);
        let catalog = [
            "catalog\t1",
            "tab\tlook.tab.controls\tControls",
            "section\tlook.section.pad\tController",
            "option\tmenu\t-\tprompts\tstart\tauto\tButton prompts\tThe buttons the game shows.",
            "value\tauto\tAutomatic",
            "value\txbox\tXbox Series",
            "value\txbox360\tXbox 360",
            "value\tplaystation\tPlayStation 5",
            "value\tps4\tPlayStation 4",
            "value\tnintendo\tNintendo Switch",
            "value\tsteamdeck\tSteam Deck",
            "value\tkeys\tKeyboard keys",
        ]
        .join("\n");
        app.caps = Some(caps::Caps::parse("prompts\t1\n"));
        app.opts.cat = Some((Lang::En, Some(options::parse(&catalog).expect("a catalogue"))));
        let (values, labels) = app.choices("prompts");
        assert_eq!(values, ["auto", "xbox", "xbox360", "playstation", "ps4", "nintendo", "steamdeck", "keys"]);
        assert_eq!((labels[1].as_str(), labels[4].as_str()), ("Xbox Series", "PlayStation 4"));
        // The catalogue on its way: the five, and the look chosen.
        app.s.set("prompts", "ps4");
        app.opts.cat = None;
        assert_eq!(app.choices("prompts").0, ["auto", "xbox", "playstation", "nintendo", "keys", "ps4"]);
        // No catalogue from this clancy.exe: the five; the look kept is not offered and goes back to Automatic.
        app.opts.cat = Some((Lang::En, None));
        assert_eq!(app.choices("prompts").0, five);
        frame_of(&mut app, &ctx, 900.0, Vec::new(), |app, ui| {
            app.picker_card(ui, "prompts", "prompts", "prompts_note", true);
        });
        assert_eq!(app.s.get("prompts"), "auto");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The cores for compiling shaders: a row of Advanced only where clancy.exe takes them;
    /// automatic, every two, then all of this PC's.
    #[test]
    fn the_cores_row_is_there_only_where_clancy_exe_takes_them() {
        let (dir, mut app) = folder("ck-cores");
        let ctx = context();
        let title = app.t("shader_threads").to_owned();
        let drawn = |app: &mut App| frame_of(app, &ctx, 900.0, Vec::new(), App::page_performance).0.into_iter().any(|(heading, t)| !heading && t == title);
        app.caps = Some(caps::Caps::default());
        assert!(!drawn(&mut app));
        app.caps = Some(caps::Caps::parse("shader_threads\t1\n"));
        assert!(drawn(&mut app));
        app.hw = Some(Hardware { threads: 12, ..super::super::tests::card("GPU", 12.0, 1920, 1080) });
        let (values, labels) = app.choices("shader_threads");
        assert_eq!(values, ["0", "2", "4", "6", "8", "10", "12"]);
        assert_eq!(app.t("shader_threads"), "Threads for compiling shaders");
        assert_eq!((labels[0].as_str(), labels[6].clone()), (app.t("v_auto"), fmt(app.t("v_threads_all"), &["12"])));
        app.hw = Some(Hardware { threads: 7, ..super::super::tests::card("GPU", 12.0, 1920, 1080) });
        assert_eq!(app.choices("shader_threads").0, ["0", "2", "4", "6", "7"]);
        // A number of another PC (an imported file, another processor): automatic.
        app.s.set("shader_threads", "32");
        frame_of(&mut app, &ctx, 900.0, Vec::new(), App::page_performance);
        assert_eq!(app.s.get("shader_threads"), "0");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
