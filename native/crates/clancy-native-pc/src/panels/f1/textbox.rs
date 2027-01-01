//! F1's text box: a line of text typed on the keyboard, or on a keyboard drawn on screen
//! that the pad (or the mouse) works, for a row that needs words (the Online tab's name,
//! room code, password, chat).
//!
//! The pad: the D-pad or stick moves over the keys, A types the key, X takes a letter back,
//! Y types a space, LB is Caps, RB or Menu is Done and B cancels. The keyboard: type, Enter is
//! Done, Esc cancels, Backspace takes a letter back and Ctrl+V pastes.

use std::time::{Duration, Instant};

use super::online;

/// What the words are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    /// A row of the Online tab.
    Online(online::Field),
    /// How screenshots are named.
    ShotName,
}

/// The keys drawn: five lines of ten, then a line of [`SPECIAL`].
pub(super) const CHARS: [&str; 5] = ["1234567890", "qwertyuiop", "asdfghjkl:", "zxcvbnm.-_", "!?,'@#[]/+"];
/// The last line's keys, after the 50 letters.
pub(super) const SPECIAL: [Special; 5] = [Special::Caps, Special::Space, Special::Delete, Special::Paste, Special::Done];
const COLS: usize = 10;
const LETTERS: usize = CHARS.len() * COLS;
/// Every key: the letters, then the specials.
pub(super) const KEYS: usize = LETTERS + SPECIAL.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Special {
    Caps,
    Space,
    Delete,
    Paste,
    Done,
}

/// The box open: what it is for, the text, the most letters it takes, whether the text is
/// shown as dots (a password), the key the pad is on, Caps, and a held direction's repeat.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TextBox {
    pub field: Field,
    pub text: String,
    pub max: usize,
    pub masked: bool,
    pub at: usize,
    pub caps: bool,
    repeat: Option<(u32, Instant, bool)>,
}

/// What a key or button did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// Still typing (whether anything changed).
    Typing(bool),
    /// Done: the text.
    Done(String),
    Cancel,
}

/// Directions as the menu's bits (`menu::UP` ...).
const UP: u32 = super::menu::UP;
const DOWN: u32 = super::menu::DOWN;
const LEFT: u32 = super::menu::LEFT;
const RIGHT: u32 = super::menu::RIGHT;
const REPEAT_AFTER: Duration = Duration::from_millis(350);
const REPEAT_EVERY: Duration = Duration::from_millis(90);

/// Pad buttons (`modules::gameinput`).
pub(super) const PAD_MENU: u32 = 0x1;
pub(super) const PAD_A: u32 = 0x4;
pub(super) const PAD_B: u32 = 0x8;
pub(super) const PAD_X: u32 = 0x10;
pub(super) const PAD_Y: u32 = 0x20;
pub(super) const PAD_LB: u32 = 0x400;
pub(super) const PAD_RB: u32 = 0x800;

impl TextBox {
    pub(super) fn new(field: Field, text: String, max: usize, masked: bool) -> Self {
        let text = text.chars().take(max).collect();
        // The cursor starts on q.
        Self { field, text, max, masked, at: COLS, caps: false, repeat: None }
    }

    /// A key's face.
    pub(super) fn label(&self, key: usize) -> String {
        match key {
            k if k < LETTERS => {
                let c = CHARS[k / COLS].as_bytes()[k % COLS] as char;
                if self.caps { c.to_ascii_uppercase() } else { c }.to_string()
            }
            k => match SPECIAL[(k - LETTERS).min(SPECIAL.len() - 1)] {
                Special::Caps => "Caps".into(),
                Special::Space => "Space".into(),
                Special::Delete => "Delete".into(),
                Special::Paste => "Paste".into(),
                Special::Done => "Done".into(),
            },
        }
    }

    /// The text as shown: dots for a password.
    pub(super) fn shown(&self) -> String {
        if self.masked { "•".repeat(self.text.chars().count()) } else { self.text.clone() }
    }

    pub(super) fn push(&mut self, c: char) -> bool {
        if c.is_control() || self.text.chars().count() >= self.max {
            return false;
        }
        self.text.push(c);
        true
    }

    /// Text pasted: one line, as much as fits.
    pub(super) fn paste(&mut self, text: &str) -> bool {
        let mut any = false;
        for c in text.lines().next().unwrap_or("").trim().chars() {
            any |= self.push(c);
        }
        any
    }

    /// A key taken (A on it, or a click): what it did. `clipboard` gives the Paste key's text.
    pub(super) fn press(&mut self, key: usize, clipboard: impl FnOnce() -> Option<String>) -> Outcome {
        if key < LETTERS {
            let c = self.label(key).chars().next().unwrap_or(' ');
            return Outcome::Typing(self.push(c));
        }
        match SPECIAL[(key - LETTERS).min(SPECIAL.len() - 1)] {
            Special::Caps => {
                self.caps = !self.caps;
                Outcome::Typing(true)
            }
            Special::Space => Outcome::Typing(self.push(' ')),
            Special::Delete => Outcome::Typing(self.text.pop().is_some()),
            Special::Paste => Outcome::Typing(clipboard().is_some_and(|t| self.paste(&t))),
            Special::Done => Outcome::Done(self.text.trim().to_owned()),
        }
    }

    /// The pad cursor moved one step (wrapping); the last line's five keys are two wide.
    pub(super) fn step(&mut self, dir: u32) {
        let (row, col) = if self.at < LETTERS { (self.at / COLS, self.at % COLS) } else { (CHARS.len(), (self.at - LETTERS) * 2) };
        let rows = CHARS.len() + 1;
        let (row, col) = match dir {
            UP => ((row + rows - 1) % rows, col),
            DOWN => ((row + 1) % rows, col),
            LEFT if row == CHARS.len() => (row, (col + COLS - 2) % COLS),
            LEFT => (row, (col + COLS - 1) % COLS),
            RIGHT if row == CHARS.len() => (row, (col + 2) % COLS),
            RIGHT => (row, (col + 1) % COLS),
            _ => (row, col),
        };
        self.at = if row == CHARS.len() { LETTERS + col / 2 } else { row * COLS + col };
    }

    /// One poll of the pad: `held` the menu's direction bits held, `pad` the buttons down
    /// now and `before` at the last poll. Directions repeat while held.
    pub(super) fn pad(&mut self, held: u32, pad: u32, before: u32, now: Instant, clipboard: impl FnOnce() -> Option<String>) -> Outcome {
        let fresh = pad & !before;
        if fresh & PAD_B != 0 {
            return Outcome::Cancel;
        }
        if fresh & (PAD_RB | PAD_MENU) != 0 {
            return Outcome::Done(self.text.trim().to_owned());
        }
        let mut changed = false;
        let dir = [UP, DOWN, LEFT, RIGHT].into_iter().find(|d| held & d != 0).unwrap_or(0);
        match (dir, self.repeat) {
            (0, _) => self.repeat = None,
            (d, Some((was, since, repeating))) if d == was => {
                let wait = if repeating { REPEAT_EVERY } else { REPEAT_AFTER };
                if now.duration_since(since) >= wait {
                    self.step(d);
                    self.repeat = Some((d, now, true));
                    changed = true;
                }
            }
            (d, _) => {
                self.step(d);
                self.repeat = Some((d, now, false));
                changed = true;
            }
        }
        if fresh & PAD_A != 0 {
            match self.press(self.at, clipboard) {
                Outcome::Typing(c) => changed |= c,
                done => return done,
            }
        }
        if fresh & PAD_X != 0 {
            changed |= self.text.pop().is_some();
        }
        if fresh & PAD_Y != 0 {
            changed |= self.push(' ');
        }
        if fresh & PAD_LB != 0 {
            self.caps = !self.caps;
            changed = true;
        }
        Outcome::Typing(changed)
    }

    /// One poll of the keyboard: the keys pressed this poll (virtual-key codes) and their
    /// letters in the keyboard's layout (`typed`), `ctrl` held.
    pub(super) fn keys(&mut self, fresh: &[u8], ctrl: bool, typed: impl Fn(u8) -> Option<char>, clipboard: impl FnOnce() -> Option<String>) -> Outcome {
        let mut changed = false;
        let mut clipboard = Some(clipboard);
        for &vk in fresh {
            match vk {
                0x1B => return Outcome::Cancel,
                0x0D => return Outcome::Done(self.text.trim().to_owned()),
                0x08 => changed |= self.text.pop().is_some(),
                0x56 if ctrl => {
                    if let Some(t) = clipboard.take().and_then(|f| f()) {
                        changed |= self.paste(&t);
                    }
                }
                _ if ctrl || !typing_key(vk) => {}
                _ => {
                    if let Some(c) = typed(vk) {
                        changed |= self.push(c);
                    }
                }
            }
        }
        Outcome::Typing(changed)
    }
}

/// A key that types: space, letters, digits, the number pad's and the punctuation keys; not
/// an arrow, a modifier, a function key, a pad's key code (0xC3 on) or a character sent as a
/// packet (0xE7, which carries no key of its own).
pub(super) fn typing_key(vk: u8) -> bool {
    matches!(vk, 0x20 | 0x30..=0x39 | 0x41..=0x5A | 0x60..=0x6F | 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2)
}

/// A key's letter in the keyboard's layout, with Shift, Caps Lock and AltGr as held now.
pub(super) fn typed(vk: u8) -> Option<char> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState, GetKeyboardLayout, MapVirtualKeyW, ToUnicodeEx};
    let mut state = [0u8; 256];
    // SAFETY: plain Win32 reads of the keyboard; the buffers are ours and sized as passed.
    unsafe {
        let down = |k: i32| GetAsyncKeyState(k) < 0;
        if down(0x10) {
            state[0x10] = 0x80;
            state[0xA0] = 0x80;
        }
        if GetKeyState(0x14) & 1 != 0 {
            state[0x14] = 0x01;
        }
        if down(0xA5) {
            // AltGr is Ctrl + Alt to the layout.
            state[0x11] = 0x80;
            state[0x12] = 0x80;
            state[0xA2] = 0x80;
            state[0xA5] = 0x80;
        }
        let mut buf = [0u16; 4];
        let scan = MapVirtualKeyW(u32::from(vk), 0);
        // Flag 4: the keyboard's dead-key state is left as it is.
        let n = ToUnicodeEx(u32::from(vk), scan, state.as_ptr(), buf.as_mut_ptr(), buf.len() as i32, 4, GetKeyboardLayout(0));
        if n == 1 {
            return char::from_u32(u32::from(buf[0])).filter(|c| !c.is_control());
        }
    }
    None
}
