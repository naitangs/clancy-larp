//! One frame's input, read as the frame begins.
//!
//! Pads, keys and mouse are read at one moment, on the thread that makes the frame, when the engine asks for the first of them
//! ([`crate::engine`]). Everything it asks afterwards is answered from that, so a press reaches the game in the very frame that reads it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::joined::{AutoHid, MotorTarget, any_pressed, joined_input, select_host_pads};
use crate::keys::{self, Kept, Keys};
use crate::chord_gate::Gate;
use crate::hotkeys::{Hotkeys, OURS};
use crate::pad::{A, LastInput, MENU, PADS, PadState, fallback, note_input, note_mouse, stand_in, with_keys};
use crate::pad_bindings::Router;
use crate::script::Scripted;
use crate::{Asked, Look, flight, menumouse, mnk, pads, playstation, pointer, rumble, strength};

/// The game's window is in front. Until a frame has looked it counts as if it were.
static FOCUSED: AtomicBool = AtomicBool::new(true);
/// ... and nothing of ours has the input.
static THE_GAMES: AtomicBool = AtomicBool::new(false);
/// Nothing of ours has the pads. They are the game's behind another program's window too, as in Classic; keys and mouse are not.
static PADS_THE_GAMES: AtomicBool = AtomicBool::new(false);
/// See [`kept`].
static KEPT: AtomicBool = AtomicBool::new(false);
/// The key that leaves the game's menu.
const ESCAPE: u8 = 0x1B;
/// When the player last did something in the game's window: milliseconds by [`clock`] and one (0: nothing yet).
static TOUCHED: AtomicU64 = AtomicU64::new(0);

/// What the engine is told in this frame.
#[derive(Clone, Copy)]
pub(crate) struct Shown {
    pub(crate) pad: PadState,
    /// The buttons of the pad's last state that was another one than this.
    pub(crate) before: u32,
    /// Those of its buttons that this program presses for the player: no hand on a pad.
    pub(crate) ours: u32,
}

static SHOWN: Mutex<Shown> = Mutex::new(Shown { pad: PadState::REST, before: 0, ours: 0 });
/// What all pads together read, also while something of ours has the input, after the player's bindings of their buttons.
static PADS_NOW: Mutex<PadState> = Mutex::new(PadState::REST);

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn focused() -> bool {
    FOCUSED.load(Relaxed)
}

/// Whether this frame's input is the game's: its window is in front, and nothing of ours has the input.
pub(crate) fn is_the_games() -> bool {
    THE_GAMES.load(Relaxed)
}

/// Whether the pads are the game's in this frame, whichever window is in front.
pub(crate) fn pads_are_the_games() -> bool {
    PADS_THE_GAMES.load(Relaxed)
}

fn clock() -> u64 {
    static BEGAN: OnceLock<Instant> = OnceLock::new();
    BEGAN.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// The player did something with the keys or the mouse just now; it counts if the game's window is in front, for the game or for a panel of ours.
pub(crate) fn touched() {
    if focused() {
        touched_a_pad();
    }
}

/// The same with a pad, which counts behind other windows too.
fn touched_a_pad() {
    TOUCHED.store(clock() + 1, Relaxed);
}

pub(crate) fn untouched_for() -> Option<Duration> {
    let at = TOUCHED.load(Relaxed);
    (at != 0).then(|| Duration::from_millis((clock() + 1).saturating_sub(at)))
}

/// Something is pressed now: a key or a button of the mouse in the game's window, or an Xbox pad wherever. Then it was touched.
pub(crate) fn stirs() -> bool {
    let stirs = keys::window().is_some() && !keys::down().is_empty() || !pads::left_out() && crate::xinput::pressed();
    if stirs {
        touched_a_pad();
    }
    stirs
}

static ANSWERS_START: AtomicBool = AtomicBool::new(false);

pub(crate) fn answer_start_screen(on: bool) {
    ANSWERS_START.store(on, Relaxed);
}

/// A run that plays by itself: the game gets nothing of the player's, but it has to get past the start screen.
static RUNS_ITSELF: AtomicBool = AtomicBool::new(false);

pub(crate) fn runs_itself() {
    RUNS_ITSELF.store(true, Relaxed);
}

/// Whether the start screen is answered: for a run that plays by itself always, for the player if they want it so and nothing of ours has the pad (`out`).
fn is_answered(itself: bool, wanted: bool, out: bool) -> bool {
    itself || wanted && !out
}

/// Whether A is pressed for the player, so long after the first frame: for the end of every two seconds, so that it was up before.
fn answers(on: bool, since: Duration, world: bool) -> bool {
    const EVERY: u128 = 2000;
    const HELD: u128 = 200;
    on && !world && since.as_millis() % EVERY >= EVERY - HELD
}

pub(crate) fn shown() -> Shown {
    *lock(&SHOWN)
}

pub(crate) fn pads_now() -> PadState {
    *lock(&PADS_NOW)
}

impl Shown {
    fn next(&mut self, pad: PadState) {
        if pad != self.pad {
            *self = Self { pad, before: self.pad.buttons, ours: self.ours };
        }
    }
}

/// What is kept from one frame to the next.
struct Reader {
    /// The PlayStation pads' waits are counted from here.
    began: Instant,
    script: Option<Scripted>,
    auto: AutoHid,
    /// What the Xbox pads read last, by their places in Windows.
    xbox: [Option<PadState>; PADS],
    /// What they and those beside them read, by our places.
    pads: [Option<PadState>; PADS],
    /// Which places are Nintendo's Switch Pro or paired Joy-Con.
    nintendo: [bool; PADS],
    /// What the PlayStation pads read, by their numbers.
    reports: Vec<(u64, PadState)>,
    /// The pads whose motors turn.
    motors: Vec<MotorTarget>,
    /// A pad was used: from then on a keyboard without bindings is a keyboard, and no stand-in for a pad.
    pad_used: bool,
    hotkeys: Hotkeys,
    bound: Router,
    gate: Gate,
    buttons: Kept,
    keys: Kept,
    /// Something of ours had the input in the frame before.
    out: bool,
    /// The next frame shows every press since this one, not only the last.
    every_press: bool,
    /// An entry of ours in the game's menu was confirmed with a key: that menu is left with one, too.
    by_key: bool,
}

/// What all pads together read, and which kind of them the player is using.
struct Pads {
    all: PadState,
    used: Option<LastInput>,
}

impl Reader {
    fn new(script: Option<Scripted>) -> Self {
        Self {
            began: Instant::now(),
            script,
            auto: AutoHid::default(),
            xbox: [None; PADS],
            pads: [None; PADS],
            nintendo: [false; PADS],
            reports: Vec::new(),
            motors: Vec::new(),
            pad_used: false,
            hotkeys: Hotkeys::from_env(),
            bound: Router::default(),
            gate: Gate::default(),
            buttons: Kept::default(),
            keys: Kept::default(),
            out: false,
            every_press: false,
            by_key: false,
        }
    }

    /// The pads' part of a frame, after the Xbox pads were read; `read` reads the PlayStation pads.
    fn pads(&mut self, mode: playstation::Mode, wanted: bool, now: u64, read: impl FnOnce(&mut Vec<(u64, PadState)>)) -> Pads {
        self.auto.sample(mode, &self.pads, now, &mut self.reports, read);
        let mut pads = self.pads;
        if wanted {
            self.auto.motor_targets(mode, &pads, &self.reports, &mut self.motors);
        } else {
            // The player wants no pads: everything is let go, and no motor turns.
            pads.fill(None);
            self.reports.clear();
            self.motors.clear();
        }
        let active = any_pressed(&pads);
        // The script plays on the first pad, for runs nobody plays: without the focus too, and it is no player's hand.
        if let Some(script) = &self.script {
            pads[0] = Some(script.over(pads[0].unwrap_or_default()));
        }
        // (As the script's: no player's hand, and without the focus.)
        #[cfg(feature = "bench-remote")]
        if let Some(over) = pads::outside() {
            over(&mut pads);
        }
        let hid = self.reports.first().map(|&(_, pad)| pad);
        let nintendo = self.nintendo;
        let used = select_host_pads(mode, &mut pads, active, hid, &nintendo);
        Pads { all: joined_input(mode, &pads, hid), used }
    }

    /// What the pads' buttons do that is not the game's, and what is left of them for it or for a panel of ours (`out`).
    fn asks(&mut self, out: bool, mut pad: PadState, now: Instant) -> (PadState, Vec<Asked>) {
        let mut asked = Vec::new();
        self.hotkeys.step(&mut pad, &mut asked);
        self.bound.turn(&mut pad, out, now, &mut asked);
        if self.gate.step(&mut pad, now) {
            asked.push(Asked::Menu);
        }
        pad.buttons &= !OURS;
        if out {
            asked.retain(|asked| *asked != Asked::FirstPerson);
        }
        (pad, asked)
    }

    /// The game's part of what the pads read, nothing while something of ours has the input (`out`).
    fn game_pad(&mut self, out: bool, all: PadState) -> PadState {
        let buttons = self.buttons.pass_buttons(out, all.buttons & !OURS);
        if out { PadState::REST } else { PadState { buttons, ..all } }
    }
}

static READER: Mutex<Option<Reader>> = Mutex::new(None);

/// The script to play, if there is one. Before the first frame.
pub(crate) fn begin(script: Option<Scripted>) {
    *lock(&READER) = Some(Reader::new(script));
}

/// Reads everything for the frame that begins. The answer is the keyboard's keys.
pub(crate) fn next() -> Keys {
    let window = keys::window();
    // (A click or a key of whoever sits at the PC meanwhile is none of the test's.)
    #[cfg(feature = "bench-remote")]
    let window = window.filter(|_| pads::outside().is_none());
    let focused = window.is_some();
    let (out, (made, world)) = (crate::held_out(), crate::progress());
    FOCUSED.store(focused, Relaxed);
    THE_GAMES.store(focused && !out, Relaxed);
    PADS_THE_GAMES.store(!out, Relaxed);

    let mut guard = lock(&READER);
    let reader = guard.get_or_insert_with(|| Reader::new(None));
    if let Some(script) = &mut reader.script {
        script.advance(Instant::now(), made, world);
    }
    reader.pads = pads::read(&mut reader.xbox, &mut reader.nintendo);
    crate::pad::note_other_pad(reader.pads.iter().any(Option::is_some));
    let now = reader.began.elapsed().as_micros() as u64;
    let Pads { all, used } = reader.pads(playstation::mode(), !pads::left_out(), now, playstation::pads_into);
    rumble::route(&reader.motors);
    let (all, asked) = reader.asks(out, all, Instant::now());
    *lock(&PADS_NOW) = all;
    if let Some(input) = used
        && !out
    {
        note_input(input);
        menumouse::on_pad_activity();
        reader.pad_used = true;
    }
    let mut pad = flight::pad(reader.game_pad(out, all));
    crate::sdl::gyro::allow(focused && !out);
    if let Some(told) = crate::aim::told() {
        (told.stick)(pad.right_x, pad.right_y, crate::vehicle::seat() != crate::vehicle::Seat::None);
    }
    let answered = is_answered(RUNS_ITSELF.load(Relaxed), ANSWERS_START.load(Relaxed), out);
    let mut ours = 0;
    if answers(answered, reader.began.elapsed(), world) {
        ours |= A;
        pad.buttons |= A;
    }

    let down = if focused { keys::down() } else { Keys::default() };
    // (Fingers only: the script's presses are not in `used`, and those a scene makes come as messages of the window's.)
    if used.is_some() || !down.is_empty() {
        touched_a_pad();
    }
    pointer::frame(window, out, reader.out, used.is_some());
    let passed = reader.keys.pass(out, flight::keys(out, down));
    if out || reader.out {
        // What was pressed for something of ours, the key that closed it among them.
        keys::forget_all();
    }
    reader.out = out;
    if focused && !out {
        strength::frame();
    }
    let held = keys::frame(passed, if reader.every_press { keys::ALL } else { keys::LAST });
    let typed = mnk::sample(window.filter(|_| !out), keys::was_unfocused(), held, passed.buttons());
    reader.every_press = typed.as_ref().is_some_and(|typed| typed.retain_taps);
    let mut keyboard = held.without(keys::MOUSE);
    let mut typed = match typed {
        Some(typed) => typed.pad,
        // (TrueKeys' own pad inputs need a pad, which the first button gives the player.)
        None if crate::library::truekeys() && !world && !reader.pad_used => stand_in(keyboard),
        None if reader.pad_used || crate::library::controls_are_a_mods() => PadState::REST,
        None => fallback(keyboard),
    };
    let (by_pad, by_key) = ((pad.buttons | typed.buttons) & A != 0, confirms_for_a_mod(held));
    let look = crate::first_look(by_pad || by_key, all.buttons & A != 0 || !down.is_empty());
    KEPT.store(look == Look::Ours, Relaxed);
    match look {
        Look::Games => {}
        Look::Ours => {
            if by_pad || by_key {
                reader.by_key = by_key && !by_pad;
            }
            // (What is held now is the game's again only once it was let go.)
            (pad, typed, keyboard) = (reader.game_pad(true, all), PadState::REST, reader.keys.pass(true, down));
            ours = 0;
            reader.out = true;
            keys::forget_all();
            THE_GAMES.store(false, Relaxed);
            PADS_THE_GAMES.store(false, Relaxed);
        }
        // (While the keys are in use, the game hears no button of a pad.)
        Look::Menu if reader.by_key => keyboard.insert(ESCAPE),
        Look::Menu => {
            ours |= MENU;
            pad.buttons |= MENU;
        }
    }
    let mouse = if look == Look::Ours { Keys::default() } else { held.and(keys::MOUSE) };
    note_kbm_if_needed(&pad, keyboard, mouse, &typed);
    let mut pad = with_keys(pad, &typed);
    // (Mods that sit in the console's controller library have their say, but not while a panel of ours is open.)
    if let Some(theirs) = crate::library::through(pad, keyboard).filter(|_| !out) {
        (pad, keyboard) = theirs;
    }
    {
        let mut shown = lock(&SHOWN);
        shown.next(pad);
        shown.ours = ours;
    }
    drop(guard);
    // (The PlayStation pads' own threads want to know where the player sits, and whom they play.)
    crate::seat::sample(|| !out && crate::vehicle::plays());
    asked.into_iter().for_each(crate::ask);
    keyboard
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KbmInput {
    None,
    Keyboard,
    Mouse,
}

fn classify_kbm(pad: &PadState, keyboard: Keys, mouse: Keys, typed: &PadState) -> KbmInput {
    if pad.pressed() {
        KbmInput::None
    } else if !keyboard.is_empty() {
        KbmInput::Keyboard
    } else if !mouse.is_empty() || typed.pressed() {
        // (What is pressed without a key is the mouse's.)
        KbmInput::Mouse
    } else {
        KbmInput::None
    }
}

fn note_kbm_if_needed(pad: &PadState, keyboard: Keys, mouse: Keys, typed: &PadState) {
    match classify_kbm(pad, keyboard, mouse, typed) {
        KbmInput::None => {}
        KbmInput::Keyboard => note_input(LastInput::KeyboardMouse),
        KbmInput::Mouse => note_mouse(),
    }
}

/// Enter, Space or the left button while the keyboard and the mouse are a mod's: `typed` has not them then. (Nobody here knows where the mod's pointer
/// is. But whatever it is over has the highlight, and a press only counts while an entry of ours has that: a click on another entry is the game's.)
fn confirms_for_a_mod(held: Keys) -> bool {
    crate::library::controls_are_a_mods() && confirms_there(held)
}

fn confirms_there(held: Keys) -> bool {
    const ENTER: u8 = 0x0D;
    const SPACE: u8 = 0x20;
    const LEFT_BUTTON: u8 = 0x01;
    held.has(ENTER) || held.has(SPACE) || held.has(LEFT_BUTTON)
}

/// This frame's input was for an entry of ours in the game's menu.
pub(crate) fn kept() -> bool {
    KEPT.load(Relaxed)
}

/// The frame could not be read: nothing is pressed in it.
pub(crate) fn nothing() -> Keys {
    THE_GAMES.store(false, Relaxed);
    PADS_THE_GAMES.store(false, Relaxed);
    KEPT.store(false, Relaxed);
    let mut shown = lock(&SHOWN);
    shown.next(PadState::REST);
    shown.ours = 0;
    Keys::default()
}

#[cfg(test)]
pub(crate) fn show(pad: PadState) {
    lock(&SHOWN).next(pad);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pad::{B, X};
    use crate::playstation::Mode;

    const PRESSED: PadState = PadState { buttons: A, left_trigger: 0.5, left_x: -0.75, ..PadState::REST };

    fn frame(reader: &mut Reader, focused: bool, now: u64, reports: &[(u64, PadState)]) -> PadState {
        reader.pads(Mode::Auto, focused, now, |out| out.extend_from_slice(reports)).all
    }

    #[test]
    fn a_mods_click_confirms_like_its_keys_do() {
        let held = |keys: &[u8]| keys.iter().copied().collect::<Keys>();
        assert!([0x0D, 0x20, 0x01].iter().all(|&key| confirms_there(held(&[key]))), "Enter, Space, the left button");
        assert!([0x02, 0x04, b'E', 0x26, 0x1B].iter().all(|&key| !confirms_there(held(&[key]))) && !confirms_there(Keys::default()));
        assert!(!confirms_for_a_mod(held(&[0x0D, 0x01])), "no mod has the controls here");
    }

    #[test]
    fn a_touch_counts_when_the_window_is_in_front() {
        FOCUSED.store(false, Relaxed);
        touched();
        assert_eq!(untouched_for(), None, "in another window");
        FOCUSED.store(true, Relaxed);
        assert_eq!(untouched_for(), None, "the window in front is no touch");
        touched();
        let at_once = untouched_for().expect("a touch");
        std::thread::sleep(Duration::from_millis(30));
        FOCUSED.store(false, Relaxed);
        touched();
        let later = untouched_for().expect("a touch");
        touched_a_pad();
        let with_a_pad = untouched_for().expect("a touch");
        FOCUSED.store(true, Relaxed);
        assert!(with_a_pad < later, "a pad counts behind another window: {with_a_pad:?}, {later:?}");
        assert!(at_once < Duration::from_secs(5) && later >= at_once + Duration::from_millis(25), "{at_once:?}, {later:?}");
    }

    #[test]
    fn the_start_screen_is_answered_until_the_world_is_there() {
        let at = |ms, world| answers(true, Duration::from_millis(ms), world);
        assert_eq!([0, 1799, 1800, 1999, 2000, 3900].map(|ms| at(ms, false)), [false, false, true, true, false, true]);
        assert!(!at(1900, true) && !answers(false, Duration::from_millis(1900), false));
        // (A panel of ours has the pad; the benchmark keeps everything from the game the whole time.)
        assert!(is_answered(false, true, false) && !is_answered(false, true, true) && !is_answered(false, false, false));
        assert!(is_answered(true, false, true) && is_answered(true, false, false));
    }

    #[test]
    fn a_pad_is_read_in_its_frame() {
        let mut reader = Reader::new(None);
        assert_eq!(frame(&mut reader, true, 0, &[]), PadState::REST);
        assert!(reader.motors.is_empty());
        reader.pads[2] = Some(PRESSED);
        assert_eq!(frame(&mut reader, true, 16_667, &[]), PRESSED);
        assert_eq!(reader.motors, [MotorTarget::Host(2)]);
    }

    #[test]
    fn a_pad_leaves_and_comes_back_in_another_place() {
        let mut reader = Reader::new(None);
        reader.pads[0] = Some(PRESSED);
        assert_eq!(frame(&mut reader, true, 0, &[]), PRESSED);
        reader.pads[0] = None;
        assert_eq!(frame(&mut reader, true, 16_667, &[]), PadState::REST);
        assert!(reader.motors.is_empty());
        reader.pads[3] = Some(PRESSED);
        assert_eq!(frame(&mut reader, true, 33_333, &[]), PRESSED);
        assert_eq!(reader.motors, [MotorTarget::Host(3)]);
        // A PlayStation pad comes back with a new number.
        reader.pads[3] = None;
        for (id, begins) in [(7, 1_000_000), (9, 2_000_000)] {
            assert_eq!(frame(&mut reader, true, begins, &[(id, PRESSED)]).buttons, A, "at once: no other pad could be the same finger's");
            assert_eq!(reader.motors, [MotorTarget::Hid(id)]);
            assert_eq!(frame(&mut reader, true, begins + 16_667, &[]), PadState::REST);
        }
    }

    #[test]
    fn without_pads_everything_is_let_go_and_no_motor_turns() {
        for mode in [Mode::Auto, Mode::Native, Mode::Both, Mode::Off] {
            let mut reader = Reader::new(None);
            let frame = |reader: &mut Reader, focused, now| {
                let pads = reader.pads(mode, focused, now, |out| out.push((1, PadState { buttons: X, ..PadState::REST })));
                (pads.all, pads.used)
            };
            reader.pads[1] = Some(PRESSED);
            frame(&mut reader, true, 0);
            let (there, _) = frame(&mut reader, true, 50_000);
            assert_ne!(there, PadState::REST);
            assert!(!reader.motors.is_empty());
            assert_eq!(frame(&mut reader, false, 66_667), (PadState::REST, None));
            assert!(reader.motors.is_empty(), "{mode:?}");
            assert_eq!(frame(&mut reader, true, 83_333).0, there);
            assert!(!reader.motors.is_empty());
        }
    }

    #[test]
    fn a_panel_of_ours_has_the_pad_and_the_button_that_closed_it() {
        let mut reader = Reader::new(None);
        let stick = PadState { left_x: 0.5, ..PadState::REST };
        let with = |buttons| PadState { buttons, ..stick };
        assert_eq!(reader.game_pad(false, with(A)), with(A));
        assert_eq!(reader.game_pad(true, with(A)), PadState::REST);
        // B closes the panel, and stays down for a while.
        assert_eq!(reader.game_pad(false, with(A | B)), with(A));
        assert_eq!(reader.game_pad(false, with(B)), stick);
        assert_eq!(reader.game_pad(false, stick), stick);
        assert_eq!(reader.game_pad(false, with(B)), with(B));
    }

    #[test]
    fn a_pads_combination_opens_the_menu_and_the_game_sees_none_of_it() {
        use crate::hotkeys::{CREATE, TOUCHPAD};
        use crate::pad::{MENU, VIEW};
        let mut reader = Reader::new(None);
        let begin = Instant::now();
        let mut at = |ms, out, buttons| {
            let (pad, asked) = reader.asks(out, PadState { buttons, ..PadState::REST }, begin + Duration::from_millis(ms));
            (pad.buttons, asked)
        };
        assert_eq!(at(0, false, VIEW), (0, vec![]));
        assert_eq!(at(16, false, VIEW | MENU | A), (A, vec![Asked::Menu]));
        assert_eq!(at(32, true, VIEW | MENU), (0, vec![]));
        assert_eq!(at(48, true, 0), (0, vec![]));
        assert_eq!(at(500, true, CREATE | MENU), (0, vec![Asked::Menu]), "it closes it too");
        assert_eq!(at(600, false, 0), (0, vec![]));
        assert_eq!(at(700, false, CREATE | TOUCHPAD | VIEW), (0, vec![Asked::FirstPerson]));
        at(800, true, 0);
        assert_eq!(at(900, true, CREATE | TOUCHPAD | VIEW), (0, vec![]), "not behind the menu");
    }

    #[test]
    fn a_script_plays_without_the_focus_and_is_no_players_hand() {
        let mut reader = Reader::new(Some(crate::script::from_text("0s down A")));
        reader.script.as_mut().unwrap().advance(Instant::now(), 1, false);
        for focused in [true, false] {
            let pads = reader.pads(Mode::Auto, focused, 0, |_| {});
            assert_eq!((pads.all.buttons, pads.used), (A, None));
        }
        reader.pads[0] = Some(PadState { buttons: X, ..PadState::REST });
        let pads = reader.pads(Mode::Auto, true, 0, |_| {});
        assert_eq!((pads.all.buttons, pads.used), (A | X, Some(LastInput::Pad)));
    }

    #[test]
    fn the_state_before_is_the_last_that_was_another() {
        let mut shown = Shown { pad: PadState::REST, before: 0, ours: 0 };
        let with = |buttons, left_x| PadState { buttons, left_x, ..PadState::REST };
        shown.next(with(A, 0.0));
        shown.next(with(A, 0.0));
        assert_eq!((shown.pad.buttons, shown.before), (A, 0));
        shown.next(with(0, 0.0));
        shown.next(with(0, 0.0));
        assert_eq!((shown.pad.buttons, shown.before), (0, A));
        shown.next(with(0, 0.5));
        assert_eq!((shown.pad.buttons, shown.before), (0, 0));
    }

    #[test]
    fn gamepad_vks_never_switch_prompts_to_kbm_after_pad_release() {
        let mut reader = Reader::new(None);
        // Play with a controller first, then release it.
        reader.pads[0] = Some(PRESSED);
        let active = reader.pads(Mode::Auto, true, 0, |_| {});
        assert_eq!(active.used, Some(LastInput::Pad));
        reader.pads[0] = Some(PadState::REST);
        let released = reader.pads(Mode::Auto, true, 16_667, |_| {});
        assert!(!released.all.pressed());

        // Windows reporting VK_GAMEPAD_* or VK_NAVIGATION_* down must not trigger KeyboardMouse.
        let down: Keys = (0x88..=0x8F)
            .chain(0xC3..=0xDA)
            .filter(|&vk| keys::GAME_KEYS.has(vk))
            .collect();
        assert_eq!(
            classify_kbm(&released.all, down.without(keys::MOUSE), down.and(keys::MOUSE), &PadState::REST),
            KbmInput::None,
        );

        // While the pad is still pressed, neither keys nor mouse switch away from the pad.
        let w_key: Keys = [b'W'].into_iter().collect();
        let lmb: Keys = [0x01].into_iter().collect();
        assert_eq!(classify_kbm(&active.all, w_key, Keys::default(), &PadState::REST), KbmInput::None);
        assert_eq!(classify_kbm(&active.all, Keys::default(), lmb, &PadState::REST), KbmInput::None);

        // Once the pad is idle, a real key switches to Keyboard and a mouse button or mouse-driven typed state switches to Mouse.
        assert_eq!(classify_kbm(&released.all, w_key, Keys::default(), &PadState::REST), KbmInput::Keyboard);
        assert_eq!(classify_kbm(&released.all, Keys::default(), lmb, &PadState::REST), KbmInput::Mouse);
        assert_eq!(classify_kbm(&released.all, Keys::default(), Keys::default(), &PRESSED), KbmInput::Mouse);
    }

    /// Without the focus, so the keys' part is not in it ([`crate::keys`] measures that), and without PlayStation pads.
    #[test]
    #[ignore = "measures this computer"]
    fn a_whole_frame() {
        if !crate::alone(concat!(module_path!(), "::a_whole_frame"), &[("CLANCY_DUALSENSE", &"0"), ("CLANCY_MNK", &"0")]) {
            return;
        }
        begin(None);
        crate::xinput::start();
        rumble::start();
        let mut times: Vec<_> = (0..1000)
            .map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(2));
                let begun = Instant::now();
                std::hint::black_box(next());
                begun.elapsed()
            })
            .collect();
        times.sort();
        println!("a frame: {:?} as a rule, {:?} one in a hundred, at worst {:?}", times[500], times[990], times[999]);
    }
}
