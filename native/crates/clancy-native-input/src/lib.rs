//! Controllers, keyboard and mouse of a PC, for the game's own engine.
//!
//! The engine read its pads and its keyboard through the console's library. Here the engine's functions that did so are ours ([`engine`]): they
//! give it one pad, which all pads, keys and mouse are together, and the keyboard's keys, all read once as a frame begins ([`frame`]). Pads
//! are read through SDL or XInput ([`pads`]) or, Sony's, directly ([`playstation`]); keys and mouse become a pad by the player's `bindings.ini`
//! ([`mnk`]), and where the game can take them as they are it gets them so: the camera ([`mouselook`]), the menus and the map
//! ([`menumouse`]), driving ([`vehicle`]), and actions that no pad has a button for ([`native_actions`]).
//!
//! No reading waits: whatever can take time (a pad that has gone, motors, looking for new pads) is a thread's of its own.

pub mod actions;
pub mod aim;
mod chord_gate;
mod controls_ini;
pub mod dualsense;
mod engine;
mod engine_haptics;
mod feedback;
pub mod flight;
mod frame;
mod generic;
mod endpoint;
mod haptics;
mod sony_gyro;
mod speaker;
pub mod hotkeys;
pub mod impulse;
mod joined;
mod keys;
pub mod layouts;
mod library;
mod linearlook;
mod menumouse;
pub mod mnk;
mod mouselook;
mod native_actions;
mod options;
pub mod pad;
pub mod pads;
pub mod pad_bindings;
mod playstation;
mod pointer;
#[cfg(test)]
mod program_tests;
mod prompts;
mod ps5_rumble;
mod ps5_trigger;
mod rumble;
mod script;
mod sdl;
mod seat;
mod stadia;
pub mod strength;
mod touchpad;
mod gas;
mod vehicle;
pub mod vibration;
pub mod ways;
mod xinput;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Once, OnceLock};

use clancy_native_loader::LoadedImage;

use feedback::{Feedback, Motors};
// For a panel that shows and changes the settings in `bindings.ini`, as the rest of [`mnk`]'s public half is.
pub use controls_ini::{keep as keep_in_controls_ini, kept as kept_in_controls_ini, path as controls_ini_path, screenshot_keys, screenshot_keys_changed, take_over};
pub use vehicle::{AutoCenterMode, auto_center_hook_active, player_in_vehicle};

/// The one build of the game that this is made for (BLAKE3).
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// What the player asks of the program around the game with a pad or a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    /// The menu opens or closes.
    Menu,
    /// The figures of how the game runs come or go.
    Figures,
    /// First or third person.
    FirstPerson,
    Screenshot,
    /// One of the trainer's options, by its name.
    Trainer(&'static str),
}

/// What the input needs from the program around it.
pub struct Host {
    /// The game's program as it is mapped: the pictures of the prompts are changed through it.
    pub image: LoadedImage,
    /// Where the game's files are.
    pub game: std::path::PathBuf,
    /// The number of the frame being made: a script of inputs can wait for one.
    pub frame: fn() -> u64,
    /// The world has been drawn: such a script leaves out what was meant for the menus before it.
    pub world_drawn: fn() -> bool,
    /// Pads, keys and mouse are kept from the game: a panel of ours has them. Nothing else may ever do that, no test either: whoever sits there can
    /// always take over. Asked once a frame and for every message.
    pub held_out: fn() -> bool,
    /// Does what the player asked. On the thread that makes the frame, which it must not hold up.
    pub ask: fn(Asked),
    /// Shows for a moment what a key just did. From any thread; it must not wait.
    pub tell: fn(&str),
    /// Asked once a frame, before the game has any of it: whether something is pressed that confirms in its menus, and whether that or any key
    /// is held down.
    pub first_look: fn(bool, bool) -> Look,
    /// Whether the game's own controls can be held, and holds these (hashes of their names) from now on. Said again every frame; no list for a moment is an
    /// empty one.
    pub controls_ready: fn() -> bool,
    pub hold: fn(&[u32]),
}

/// Whose a frame's input is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Games,
    /// The game gets nothing.
    Ours,
    /// The game gets a press of Menu as well.
    Menu,
}

fn first_look(confirms: bool, held: bool) -> Look {
    HOST.get().map_or(Look::Games, |host| (host.first_look)(confirms, held))
}

/// Whether the player used a pad last, and if so whether it is a PlayStation's.
pub fn last_pad_used() -> Option<bool> {
    match pad::last_input() {
        Some(pad::LastInput::PlayStationPad) => Some(true),
        Some(pad::LastInput::Pad | pad::LastInput::NintendoPad) => Some(false),
        _ => None,
    }
}

static HOST: OnceLock<Host> = OnceLock::new();

fn lock<T>(what: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    what.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn controls_ready() -> bool {
    HOST.get().is_some_and(|host| (host.controls_ready)())
}

fn hold(controls: &[u32]) {
    if let Some(host) = HOST.get() {
        (host.hold)(controls);
    }
}

fn held_out() -> bool {
    HOST.get().is_some_and(|host| (host.held_out)())
}

fn ask(what: Asked) {
    tracing::debug!("input: the pad asks for {what:?}");
    if let Some(host) = HOST.get() {
        (host.ask)(what);
    }
}

/// Lets the player see what a key just did.
fn tell(what: &str) {
    if let Some(host) = HOST.get() {
        (host.tell)(what);
    }
}

/// The number of the frame being made, and whether the world has been drawn.
fn progress() -> (u64, bool) {
    HOST.get().map_or((0, false), |host| ((host.frame)(), (host.world_drawn)()))
}

/// Puts ours in the place of the engine's functions that asked the console's library, and begins looking for pads. An error means that nothing
/// was changed. What is only more than the console had (the mouse's camera, the prompts, a pad's haptics) says for itself in the log if it
/// cannot be there.
///
/// # Safety
/// `base` is where the program of this build is mapped, and nothing of it runs yet.
pub unsafe fn install(base: usize, host: Host) -> Result<(), String> {
    let (image, game) = (host.image.clone(), host.game.clone());
    if image.base() != base {
        return Err(format!("the program is mapped at {:#x}, not at {base:#x}", image.base()));
    }
    // SAFETY: the caller's promise.
    unsafe { engine::install(base) }?;
    // The engine's functions being ours now, this is the first time.
    let _ = HOST.set(host);
    frame::begin(script::load());
    let library = image.info().imports.iter().find(|import| import.dll.eq_ignore_ascii_case(LIBRARY)).and_then(|import| import.entries.first());
    if let Some(entry) = library {
        library::begin(base + entry.iat_slot_rva as usize);
    }
    let clancys = controls_ini::all();
    vibration::sync(|key| clancys.get(key).cloned());
    strength::sync(|key| clancys.get(key).cloned());
    strength::bind(|key| clancys.get(key).cloned());
    ways::sync(|key| clancys.get(key).cloned());
    dualsense::begin();
    actions::bind(|key| clancys.get(key).cloned());
    pads::start(clancys.get("pad_buttons").map(String::as_str));
    impulse::start();
    rumble::start();
    // SAFETY: the caller's promise; each compares the program's code before it changes any.
    unsafe {
        // (A mod that brings its own keyboard and mouse draws the keys itself.)
        let ours = !library::controls_are_a_mods();
        if ours {
            prompts::install(&image);
        }
        playstation::install_hook(base, image.info().size_of_image as usize);
        haptics::install(base, image.info().size_of_image as usize);
        mouselook::install_asked(base);
        if ours {
            linearlook::install(base, image.info().size_of_image as usize);
        }
        vehicle::install(base);
        native_actions::install(base);
    }
    tracing::info!("input: pads, keyboard and mouse are ours");
    Ok(())
}

/// Says `what` once; for a panic that must not get into the engine or into Windows.
fn survived<T>(once: &'static Once, what: &str, work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|_| once.call_once(|| tracing::error!("input: {what}"))).ok()
}

/// The window's messages (raw input, keys, wheel, focus): an answer when the message is ours.
pub fn window_message(window: isize, message: u32, wparam: usize, lparam: isize) -> Option<isize> {
    static ONCE: Once = Once::new();
    survived(&ONCE, "a message of the window's was not understood", || {
        ways::window_message(message, wparam);
        keys::window_message(message, wparam, lparam);
        if pointer::window_message(message, lparam) {
            return Some(1);
        }
        mnk::window_message(window as _, message, wparam, lparam)
    })?
}

/// What all pads together read in this frame, also while [`Host::held_out`] keeps them from the game: for a panel of ours, since nobody else
/// reads the pads.
pub fn pads_now() -> pad::PadState {
    frame::pads_now()
}

/// The pad as the game has it in this frame, with what the keyboard and mouse press on it; at rest while [`Host::held_out`] keeps the input from
/// the game.
pub fn shown_now() -> pad::PadState {
    frame::shown().pad
}

/// How long ago the player last did something in the game's window with a pad, a key or the mouse, in a panel of ours too; `None`: nothing yet. What a script of inputs or a scene presses is nobody's hand.
pub fn untouched_for() -> Option<std::time::Duration> {
    frame::untouched_for()
}

/// Where the interface lies in the game's window: left, top, width and height, of 1. (The mouse points at places of it.)
pub fn interface_at(place: [f32; 4]) {
    menumouse::interface_at(place);
}

/// The start screen is answered for the player, until the world is there.
pub fn answer_start_screen(on: bool) {
    frame::answer_start_screen(on);
}

/// This run plays by itself, and its start screen is answered whoever has the pad.
pub fn runs_itself() {
    frame::runs_itself();
}

/// The game stands still: its pause menu or its map is open.
pub fn paused() -> bool {
    // SAFETY: the program this library was installed in.
    HOST.get().is_some_and(|host| unsafe { mouselook::paused(host.image.base()) })
}

/// Whether the camera of the game's photo mode is open.
pub fn photo_mode() -> bool {
    // SAFETY: the program this library was installed in.
    HOST.get().is_some_and(|host| unsafe { mouselook::photo_mode(host.image.base()) })
}

/// Whether somebody presses something this very moment, whatever the frames do. (While they go on, [`untouched_for`] says it.)
pub fn stirs() -> bool {
    frame::stirs()
}

/// To call once the mods are loaded, before anything else here: one that brings its own keyboard and mouse has them, and ours stay off.
///
/// # Safety
/// `base` is where the program of this build is mapped, and nothing of it runs yet.
pub unsafe fn mods_are_in(base: usize) {
    // SAFETY: the caller's promise.
    unsafe { library::look_for_controls(base) };
}

/// To call once TrueKeys has started, before [`install`]: it has the keyboard and the mouse, and ours stay off.
pub fn leave_controls_to_truekeys() {
    library::leave_controls_to_truekeys();
}

pub use engine::look_for_truekeys_pads;

/// The console's controller library, by the name the program has for it.
const LIBRARY: &str = "gameinput.dll";

/// What stands in the game's address slot for the library's one function. Nothing of the engine's calls it any more, but mods do.
pub fn imports() -> Vec<(&'static str, &'static str, usize)> {
    vec![(LIBRARY, "#1", library::create as *const () as usize)]
}

/// The end: motors off, the pads' light as it was, triggers released, and nothing turns them on again, whatever the game still asks for. For every
/// way out of the program, while its threads still run; more than once does no harm. A pad that does not answer is waited for a quarter of a
/// second.
pub fn shut_down() {
    clancy_native_grips::stop();
    haptics::stop();
    rumble::stop();
    impulse::stop();
    playstation::stop_rumble();
}

/// Whether this is the process of its own that `test` (by its path) wants, because it changes for good what other tests need as it was. Anywhere
/// else this makes one for it, with `variables` set, and requires that the test ran there and passed.
#[cfg(test)]
pub(crate) fn alone(test: &str, variables: &[(&str, &dyn AsRef<std::ffi::OsStr>)]) -> bool {
    const ALONE: &str = "CLANCY_NATIVE_TEST_ALONE";
    if std::env::var(ALONE).is_ok_and(|alone| alone == test) {
        return true;
    }
    let (_, name) = test.split_once("::").unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", name, "--nocapture", "--include-ignored"]).env(ALONE, test);
    child.env("CLANCY_NATIVE_CONTROLS", "clancy");
    for (variable, value) in variables {
        child.env(variable, value);
    }
    let child = child.output().unwrap();
    let said = String::from_utf8_lossy(&child.stdout);
    assert!(child.status.success() && said.contains("1 passed;"), "{said}{}", String::from_utf8_lossy(&child.stderr));
    print!("{said}");
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_stays_here_and_is_said_once() {
        static ONCE: Once = Once::new();
        assert_eq!(survived(&ONCE, "test", || 5), Some(5));
        assert_eq!(survived(&ONCE, "test", || -> i32 { panic!("expected by a test") }), None);
        assert!(ONCE.is_completed());
    }
}
