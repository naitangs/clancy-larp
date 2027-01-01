//! A keyboard and a mouse drawn over the list of Clancy's keys: each key tinted by how many
//! actions it has, its actions said under the pointer; a click keeps the list to that key's.

use super::*;

/// A key of the drawing: the names the catalogue may write it by (upper case; none for a key the
/// game does not take), what stands on it, and its place in units of one key.
pub(super) struct BoardKey {
    names: &'static [&'static str],
    label: &'static str,
    at: [f32; 4],
}

/// The drawing's size in units: the keyboard's 22.5 columns, a gap and the mouse.
const SIZE: egui::Vec2 = vec2(26.6, 6.25);
/// Where the mouse begins.
const MOUSE_X: f32 = 23.1;

const fn key(names: &'static [&'static str], label: &'static str, x: f32, y: f32, w: f32, h: f32) -> BoardKey {
    BoardKey { names, label, at: [x, y, w, h] }
}

/// (The rows of a US keyboard; the names are positions', as the game's are.)
#[rustfmt::skip]
const KEYS: &[BoardKey] = &[
    key(&["ESC", "ESCAPE"], "Esc", 0.0, 0.0, 1.0, 1.0),
    key(&["F1"], "F1", 2.0, 0.0, 1.0, 1.0), key(&["F2"], "F2", 3.0, 0.0, 1.0, 1.0),
    key(&["F3"], "F3", 4.0, 0.0, 1.0, 1.0), key(&["F4"], "F4", 5.0, 0.0, 1.0, 1.0),
    key(&["F5"], "F5", 6.5, 0.0, 1.0, 1.0), key(&["F6"], "F6", 7.5, 0.0, 1.0, 1.0),
    key(&["F7"], "F7", 8.5, 0.0, 1.0, 1.0), key(&["F8"], "F8", 9.5, 0.0, 1.0, 1.0),
    key(&["F9"], "F9", 11.0, 0.0, 1.0, 1.0), key(&["F10"], "F10", 12.0, 0.0, 1.0, 1.0),
    key(&["F11"], "F11", 13.0, 0.0, 1.0, 1.0), key(&["F12"], "F12", 14.0, 0.0, 1.0, 1.0),

    key(&["GRAVE", "TILDE", "`"], "`", 0.0, 1.25, 1.0, 1.0),
    key(&["1"], "1", 1.0, 1.25, 1.0, 1.0), key(&["2"], "2", 2.0, 1.25, 1.0, 1.0), key(&["3"], "3", 3.0, 1.25, 1.0, 1.0),
    key(&["4"], "4", 4.0, 1.25, 1.0, 1.0), key(&["5"], "5", 5.0, 1.25, 1.0, 1.0), key(&["6"], "6", 6.0, 1.25, 1.0, 1.0),
    key(&["7"], "7", 7.0, 1.25, 1.0, 1.0), key(&["8"], "8", 8.0, 1.25, 1.0, 1.0), key(&["9"], "9", 9.0, 1.25, 1.0, 1.0),
    key(&["0"], "0", 10.0, 1.25, 1.0, 1.0), key(&["MINUS", "-"], "-", 11.0, 1.25, 1.0, 1.0),
    key(&["EQUALS", "PLUS", "="], "=", 12.0, 1.25, 1.0, 1.0), key(&["BACKSPACE", "BACK"], "Back", 13.0, 1.25, 2.0, 1.0),

    key(&["TAB"], "Tab", 0.0, 2.25, 1.5, 1.0),
    key(&["Q"], "Q", 1.5, 2.25, 1.0, 1.0), key(&["W"], "W", 2.5, 2.25, 1.0, 1.0), key(&["E"], "E", 3.5, 2.25, 1.0, 1.0),
    key(&["R"], "R", 4.5, 2.25, 1.0, 1.0), key(&["T"], "T", 5.5, 2.25, 1.0, 1.0), key(&["Y"], "Y", 6.5, 2.25, 1.0, 1.0),
    key(&["U"], "U", 7.5, 2.25, 1.0, 1.0), key(&["I"], "I", 8.5, 2.25, 1.0, 1.0), key(&["O"], "O", 9.5, 2.25, 1.0, 1.0),
    key(&["P"], "P", 10.5, 2.25, 1.0, 1.0), key(&["LBRACKET", "["], "[", 11.5, 2.25, 1.0, 1.0),
    key(&["RBRACKET", "]"], "]", 12.5, 2.25, 1.0, 1.0), key(&["BACKSLASH", "\\"], "\\", 13.5, 2.25, 1.5, 1.0),

    key(&["CAPSLOCK", "CAPS"], "Caps", 0.0, 3.25, 1.75, 1.0),
    key(&["A"], "A", 1.75, 3.25, 1.0, 1.0), key(&["S"], "S", 2.75, 3.25, 1.0, 1.0), key(&["D"], "D", 3.75, 3.25, 1.0, 1.0),
    key(&["F"], "F", 4.75, 3.25, 1.0, 1.0), key(&["G"], "G", 5.75, 3.25, 1.0, 1.0), key(&["H"], "H", 6.75, 3.25, 1.0, 1.0),
    key(&["J"], "J", 7.75, 3.25, 1.0, 1.0), key(&["K"], "K", 8.75, 3.25, 1.0, 1.0), key(&["L"], "L", 9.75, 3.25, 1.0, 1.0),
    key(&["SEMICOLON", ";"], ";", 10.75, 3.25, 1.0, 1.0), key(&["QUOTE", "'"], "'", 11.75, 3.25, 1.0, 1.0),
    key(&["ENTER", "RETURN"], "Enter", 12.75, 3.25, 2.25, 1.0),

    key(&["LSHIFT", "LEFT_SHIFT", "LEFTSHIFT", "SHIFT"], "Shift", 0.0, 4.25, 2.25, 1.0),
    key(&["Z"], "Z", 2.25, 4.25, 1.0, 1.0), key(&["X"], "X", 3.25, 4.25, 1.0, 1.0), key(&["C"], "C", 4.25, 4.25, 1.0, 1.0),
    key(&["V"], "V", 5.25, 4.25, 1.0, 1.0), key(&["B"], "B", 6.25, 4.25, 1.0, 1.0), key(&["N"], "N", 7.25, 4.25, 1.0, 1.0),
    key(&["M"], "M", 8.25, 4.25, 1.0, 1.0), key(&["COMMA", ","], ",", 9.25, 4.25, 1.0, 1.0),
    key(&["PERIOD", "DOT", "."], ".", 10.25, 4.25, 1.0, 1.0), key(&["SLASH", "/"], "/", 11.25, 4.25, 1.0, 1.0),
    key(&["RSHIFT", "RIGHT_SHIFT", "RIGHTSHIFT", "SHIFT"], "Shift", 12.25, 4.25, 2.75, 1.0),

    key(&["LCTRL", "LCONTROL", "LEFT_CTRL", "LEFTCTRL", "CTRL", "CNTRL", "CONTROL"], "Ctrl", 0.0, 5.25, 1.25, 1.0),
    key(&[], "", 1.25, 5.25, 1.25, 1.0),
    key(&["LALT", "LMENU", "LEFT_ALT", "LEFTALT", "ALT", "MENU"], "Alt", 2.5, 5.25, 1.25, 1.0),
    key(&["SPACE", "SPACEBAR"], "Space", 3.75, 5.25, 6.25, 1.0),
    key(&["RALT", "RMENU", "RIGHT_ALT", "RIGHTALT", "ALT", "MENU"], "Alt", 10.0, 5.25, 1.25, 1.0),
    key(&[], "", 11.25, 5.25, 1.25, 1.0), key(&[], "", 12.5, 5.25, 1.25, 1.0),
    key(&["RCTRL", "RCONTROL", "RIGHT_CTRL", "RIGHTCTRL", "CTRL", "CNTRL", "CONTROL"], "Ctrl", 13.75, 5.25, 1.25, 1.0),

    key(&["INSERT", "INS"], "Ins", 15.25, 1.25, 1.0, 1.0), key(&["HOME"], "Home", 16.25, 1.25, 1.0, 1.0),
    key(&["PAGEUP", "PGUP"], "PgUp", 17.25, 1.25, 1.0, 1.0), key(&["DELETE", "DEL"], "Del", 15.25, 2.25, 1.0, 1.0),
    key(&["END"], "End", 16.25, 2.25, 1.0, 1.0), key(&["PAGEDOWN", "PGDN"], "PgDn", 17.25, 2.25, 1.0, 1.0),
    key(&["UP", "ARROW_UP"], "^", 16.25, 4.25, 1.0, 1.0), key(&["LEFT", "ARROW_LEFT"], "<", 15.25, 5.25, 1.0, 1.0),
    key(&["DOWN", "ARROW_DOWN"], "v", 16.25, 5.25, 1.0, 1.0), key(&["RIGHT", "ARROW_RIGHT"], ">", 17.25, 5.25, 1.0, 1.0),

    key(&[], "", 18.5, 1.25, 1.0, 1.0),
    key(&["NUMDIVIDE", "NUMPADDIVIDE", "NUM/"], "/", 19.5, 1.25, 1.0, 1.0),
    key(&["NUMMULTIPLY", "NUMPADMULTIPLY", "NUM*"], "*", 20.5, 1.25, 1.0, 1.0),
    key(&["NUMSUBTRACT", "NUMPADSUBTRACT", "NUMMINUS", "NUM-"], "-", 21.5, 1.25, 1.0, 1.0),
    key(&["NUM7", "NUMPAD7"], "7", 18.5, 2.25, 1.0, 1.0), key(&["NUM8", "NUMPAD8"], "8", 19.5, 2.25, 1.0, 1.0),
    key(&["NUM9", "NUMPAD9"], "9", 20.5, 2.25, 1.0, 1.0),
    key(&["NUMADD", "NUMPADADD", "NUMPLUS", "NUM+"], "+", 21.5, 2.25, 1.0, 2.0),
    key(&["NUM4", "NUMPAD4"], "4", 18.5, 3.25, 1.0, 1.0), key(&["NUM5", "NUMPAD5"], "5", 19.5, 3.25, 1.0, 1.0),
    key(&["NUM6", "NUMPAD6"], "6", 20.5, 3.25, 1.0, 1.0),
    key(&["NUM1", "NUMPAD1"], "1", 18.5, 4.25, 1.0, 1.0), key(&["NUM2", "NUMPAD2"], "2", 19.5, 4.25, 1.0, 1.0),
    key(&["NUM3", "NUMPAD3"], "3", 20.5, 4.25, 1.0, 1.0), key(&[], "", 21.5, 4.25, 1.0, 2.0),
    key(&["NUM0", "NUMPAD0"], "0", 18.5, 5.25, 2.0, 1.0),
    key(&["NUMDECIMAL", "NUMPADDECIMAL", "NUM."], ".", 20.5, 5.25, 1.0, 1.0),

    key(&["MOUSE1", "LMB", "LEFTMOUSE"], "1", MOUSE_X + 0.5, 0.6, 1.1, 2.1),
    key(&["MOUSE3", "MMB"], "3", MOUSE_X + 1.6, 0.6, 0.8, 2.1),
    key(&["MOUSE2", "RMB", "RIGHTMOUSE"], "2", MOUSE_X + 2.4, 0.6, 1.1, 2.1),
    key(&["MOUSE5", "XBUTTON2"], "5", MOUSE_X, 2.9, 0.5, 1.0),
    key(&["MOUSE4", "XBUTTON1"], "4", MOUSE_X, 3.9, 0.5, 1.0),
];

impl BoardKey {
    /// Whether the catalogue's `name` is this key (`Shift` alone is both of them).
    fn is(&self, name: &str) -> bool {
        self.names.iter().any(|n| n.eq_ignore_ascii_case(name))
    }

    /// Its name for the player's eyes: what stands on it where that is a sign of the keyboard's main part, else as the game writes it.
    pub(super) fn said(&self, cat: &controls::Catalog) -> String {
        if self.label.len() == 1 && self.at[0] < 15.0 {
            return self.label.to_owned();
        }
        let known = cat.keynames.iter().find(|k| self.is(&k.name)).map(|k| controls::cap(&k.name));
        known.unwrap_or_else(|| self.label.to_owned())
    }

    /// The actions on it that can be given another key, in the catalogue's order.
    pub(super) fn actions<'a>(&self, cat: &'a controls::Catalog) -> Vec<&'a controls::Binding> {
        cat.bindings.iter().filter(|b| cat.keys_of(&b.key).iter().any(|k| self.is(k))).collect()
    }

    /// What the game always does with it, whatever the layout.
    pub(super) fn fixed<'a>(&self, cat: &'a controls::Catalog) -> Vec<&'a str> {
        cat.fixed.iter().filter(|f| f.keys.iter().any(|k| self.is(k))).map(|f| f.id.as_str()).collect()
    }

    /// Never an action's.
    fn is_reserved(&self, cat: &controls::Catalog) -> bool {
        cat.reserved.iter().any(|k| self.is(k))
    }
}

/// The key numbered `n` of the drawing.
pub(super) fn board_key(n: usize) -> Option<&'static BoardKey> {
    KEYS.get(n)
}

/// How a key with so many actions looks: its colour and that of what stands on it.
fn tint(actions: usize) -> (Color32, Color32) {
    let towards = |part: f32| c::FIELD.lerp_to_gamma(c::ACCENT, part);
    match actions {
        0 => (c::FIELD, c::DIM),
        1 => (towards(0.38), c::WHITE),
        2 => (towards(0.62), c::WHITE),
        _ => (towards(0.9), c::WHITE),
    }
}

/// An arrow's three corners, for the four keys no letter stands on.
fn arrow(label: &str, at: egui::Pos2, r: f32) -> Option<[egui::Pos2; 3]> {
    let turn = |x: f32, y: f32| match label {
        "^" => Some(at + vec2(x, y)),
        "v" => Some(at + vec2(x, -y)),
        "<" => Some(at + vec2(y, x)),
        ">" => Some(at + vec2(-y, x)),
        _ => None,
    };
    Some([turn(0.0, -r)?, turn(r, r * 0.8)?, turn(-r, r * 0.8)?])
}

impl App {
    /// The drawing, as wide as the page. The key clicked is `shown` from then on, and one clicked again is not.
    pub(super) fn key_board(&self, ui: &mut egui::Ui, cat: &controls::Catalog, shown: &mut Option<usize>) {
        let unit = (ui.available_width() / SIZE.x).min(34.0);
        let (all, _) = ui.allocate_exact_size(SIZE * unit, Sense::hover());
        let place = |[x, y, w, h]: [f32; 4]| Rect::from_min_size(all.min + vec2(x, y) * unit, vec2(w, h) * unit).shrink(1.5);
        // The mouse's body, behind its buttons.
        let body = place([MOUSE_X + 0.5, 0.6, 3.0, 5.2]);
        let round = CornerRadius::same((unit * 1.3) as u8);
        ui.painter().rect(body, round, c::CARD, Stroke::new(1.0, c::CARD_LINE), StrokeKind::Inside);
        let font = FontId::new((unit * 0.36).max(8.0), strong().family);
        for (n, k) in KEYS.iter().enumerate() {
            let r = place(k.at);
            let actions = k.actions(cat);
            let (fill, ink) = tint(actions.len());
            let sense = if k.names.is_empty() { Sense::hover() } else { Sense::CLICK };
            // (By the pointer alone: with the keyboard the list below is reached at once.)
            let resp = ui.interact(r, ui.id().with(("board", n)), sense);
            let p = ui.painter();
            let corner = match k.label {
                "1" if k.at[0] > MOUSE_X => CornerRadius { nw: round.nw, ..CornerRadius::same(2) },
                "2" if k.at[0] > MOUSE_X => CornerRadius { ne: round.ne, ..CornerRadius::same(2) },
                _ => CornerRadius::same((unit * 0.16) as u8),
            };
            let fill = if k.names.is_empty() { c::CARD } else if resp.hovered() { fill.lerp_to_gamma(c::WHITE, 0.14) } else { fill };
            p.rect_filled(r, corner, fill);
            if *shown == Some(n) {
                p.rect_stroke(r, corner, Stroke::new(2.0, c::TEXT), StrokeKind::Inside);
            } else if actions.is_empty() && (!k.fixed(cat).is_empty() || k.is_reserved(cat)) {
                p.rect_stroke(r, corner, Stroke::new(1.0, c::OFF), StrokeKind::Inside);
            }
            if let Some(corners) = arrow(k.label, r.center(), unit * 0.16) {
                p.add(egui::Shape::convex_polygon(corners.to_vec(), ink, Stroke::NONE));
            } else {
                let tight = k.label.len() > 3 && k.at[2] <= 1.0;
                let font = if tight { FontId::new(font.size * 0.84, font.family.clone()) } else { font.clone() };
                paint_text(ui, r.center(), Align2::CENTER_CENTER, k.label, font, ink);
            }
            if k.names.is_empty() {
                continue;
            }
            if resp.clicked() {
                *shown = if *shown == Some(n) { None } else { Some(n) };
            }
            resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| {
                ui.label(RichText::new(k.said(cat)).font(title_font()).color(c::TEXT));
                for b in &actions {
                    ui.label(RichText::new(&b.name).font(desc()).color(c::BANNER_TEXT));
                }
                for id in k.fixed(cat) {
                    let said = controls::fixed_text_key(id).map_or(id, |t| self.t(t));
                    ui.label(RichText::new(said).font(desc()).color(c::SUB));
                }
                if actions.is_empty() && k.fixed(cat).is_empty() {
                    let said = if k.is_reserved(cat) { fmt(self.t("ck_reserved"), &[&k.said(cat)]) } else { self.t("ck_none").to_owned() };
                    ui.label(RichText::new(said).font(desc()).color(c::SUB));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_keys_lie_on_one_place_and_all_are_inside() {
        let rects: Vec<Rect> = KEYS.iter().map(|k| Rect::from_min_size(pos2(k.at[0], k.at[1]), vec2(k.at[2], k.at[3])).shrink(0.01)).collect();
        for (i, a) in rects.iter().enumerate() {
            assert!(a.max.x <= SIZE.x && a.max.y <= SIZE.y, "{}", KEYS[i].label);
            assert!(rects[i + 1..].iter().all(|b| !a.intersects(*b)), "{} lies on another", KEYS[i].label);
        }
    }

    #[test]
    fn a_key_the_launcher_can_take_is_on_the_drawing() {
        use egui::Key as K;
        let plain = [K::A, K::Z, K::Num0, K::Num9, K::F1, K::F12, K::Space, K::Enter, K::Tab, K::Backspace, K::Insert, K::Delete, K::Home, K::End];
        let named = [K::PageUp, K::PageDown, K::ArrowUp, K::ArrowDown, K::ArrowLeft, K::ArrowRight, K::Comma, K::Period, K::Slash, K::Backslash];
        let rest = [K::Semicolon, K::Quote, K::OpenBracket, K::CloseBracket, K::Backtick, K::Minus, K::Equals, K::CapsLock, K::ShiftLeft, K::ShiftRight, K::ControlLeft, K::ControlRight, K::AltLeft, K::AltRight];
        for key in plain.into_iter().chain(named).chain(rest) {
            assert!(controls::key_names(key).iter().any(|name| KEYS.iter().any(|k| k.is(name))), "{key:?}");
        }
        for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary, egui::PointerButton::Middle, egui::PointerButton::Extra1, egui::PointerButton::Extra2] {
            assert!(controls::pointer_names(button).iter().any(|name| KEYS.iter().any(|k| k.is(name))), "{button:?}");
        }
    }

    #[test]
    fn one_name_is_one_key_but_for_the_pairs() {
        for k in KEYS {
            for name in k.names {
                let n = KEYS.iter().filter(|o| o.is(name)).count();
                let pair = ["SHIFT", "CTRL", "CNTRL", "CONTROL", "ALT", "MENU"].contains(name);
                assert_eq!(n, if pair { 2 } else { 1 }, "{name}");
            }
        }
    }
}
