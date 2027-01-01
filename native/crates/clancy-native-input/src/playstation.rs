//! PlayStation pads read straight from HID: the PS4's DualShock 4 (both
//! revisions and Sony's wireless adapter) and the PS5's DualSense and
//! DualSense Edge. They are not XInput devices, so without a remapper (Steam
//! Input, DS4Windows) XInput never lists them. Reports can be USB or
//! Bluetooth. A scan thread looks for new pads every [`SCAN`]; each pad has a
//! reader thread that keeps its latest state until the pad goes away, and
//! sends the pad the motor speeds the title last asked for. Auto samples
//! HID beside host pads. New HID button and trigger presses wait up to
//! two polls for a host translation. Sticks and a lone HID pad stay live.
//!
//! Unset, `CLANCY_DS_TRIGGERS` defaults to on when a PlayStation controller is
//! detected (forwarding the title's PS5 adaptive-trigger effects, light bar, R2
//! vehicle notch and PS5 rumble curve); set `0` to turn them off.
//!
//! The DualShock 4 reading and the rumble reports (both pads, with the CRC that
//! Bluetooth output reports carry) are ported from
//! FrancescoGelosoEterea/VIscosity, commit d8db7a0, GPL-3.0 like this crate.
//! Its report layouts are the ones Linux's `hid-playstation` and `hid-sony`
//! drivers read and write. This reader opens Sony's pads only; other HID pads
//! are [`super::generic`]'s.

use super::hotkeys::{CREATE, GUIDE, MISC, PADDLE_L1, PADDLE_L2, PADDLE_R1, PADDLE_R2, TOUCHPAD, create_is_select};
use super::options::ControllerOption;
use super::pad::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

const SONY: u16 = 0x054C;
/// The DualShock 4 wireless adapter: a USB device that sends the USB
/// reports of the pad paired with it, and reports while no pad is.
const DONGLE: u16 = 0x0BA0;

/// The pads we read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sony {
    DualShock4,
    DualSense,
}

impl Sony {
    /// The pad with this vendor and product id, `None` for anything else.
    pub(super) fn of(vendor: u16, product: u16) -> Option<Sony> {
        match (vendor, product) {
            // Both revisions, and the wireless adapter.
            (SONY, 0x05C4 | 0x09CC | DONGLE) => Some(Sony::DualShock4),
            // DualSense and DualSense Edge.
            (SONY, 0x0CE6 | 0x0DF2) => Some(Sony::DualSense),
            _ => None,
        }
    }

    /// The calibration feature report: asking for it switches a pad on
    /// Bluetooth from its short reports to the full ones.
    fn full_reports_feature(self) -> u8 {
        match self {
            Sony::DualShock4 => 0x02,
            Sony::DualSense => 0x05,
        }
    }

    /// The feature report with the pad's Bluetooth address at 1..7: the
    /// DualSense's on both transports, the DualShock 4's over USB only.
    fn pairing_feature(self) -> u8 {
        match self {
            Sony::DualShock4 => 0x12,
            Sony::DualSense => 0x09,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Sony::DualShock4 => "DualShock 4",
            Sony::DualSense => "DualSense",
        }
    }
}

/// One DualSense adaptive-trigger effect: the eleven bytes Sony's output
/// report carries (mode, then ten parameters).
pub(super) type Trigger = [u8; 11];

/// The latest effect on each trigger. Zero mode means no active effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Triggers {
    pub left: Trigger,
    pub right: Trigger,
}

/// Real adaptive-trigger & lightbar presets as the title's PlayStation version sets them
/// (its control settings), for the b99f876b build.
pub(super) mod title_presets {
    use super::{Trigger, encode_multi_position};

    /// 10-zone `Strength` curves (`0` = disabled, `1..=8` = resistance level).
    pub const RIFLE_SHOTGUN_SNIPER: [u8; 10] = [1, 1, 1, 1, 1, 1, 1, 2, 2, 1];
    pub const VEH_BRAKE_HEAVY: [u8; 10] = [0, 0, 0, 2, 3, 5, 5, 3, 2, 2];

    /// Lightbar RGB colors from `<Category>lightEffects</Category>`.
    pub const LIGHTBAR_MAGENTA: [u8; 3] = [0xF3, 0x30, 0xD9];
    pub const LIGHTBAR_RED: [u8; 3] = [0xFF, 0x00, 0x00];
    pub const LIGHTBAR_AMBER: [u8; 3] = [0x94, 0x4F, 0x00];
    pub const LIGHTBAR_WHITE: [u8; 3] = [0xFF, 0xFF, 0xFF];

    pub fn resistance(strengths: [u8; 10]) -> Trigger {
        encode_multi_position(0x21, strengths, 0)
    }
}

/// `CLANCY_DS_TRIGGERS` parsed setting (whitespace-trimmed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TriggerSetting {
    Off,
    Auto,
    ForceOn,
    Test,
    Demo,
}

fn parse_trigger_setting(raw: Option<&str>) -> TriggerSetting {
    let Some(val) = raw.map(str::trim) else {
        return TriggerSetting::Auto;
    };
    if val.is_empty() {
        return TriggerSetting::Auto;
    }
    if val == "0"
        || val.eq_ignore_ascii_case("off")
        || val.eq_ignore_ascii_case("false")
        || val.eq_ignore_ascii_case("no")
    {
        return TriggerSetting::Off;
    }
    match val {
        "1" => TriggerSetting::ForceOn,
        "2" => TriggerSetting::Test,
        "3" => TriggerSetting::Demo,
        _ if val.eq_ignore_ascii_case("on")
            || val.eq_ignore_ascii_case("true")
            || val.eq_ignore_ascii_case("yes") =>
        {
            TriggerSetting::ForceOn
        }
        _ => TriggerSetting::Auto,
    }
}

fn trigger_setting() -> TriggerSetting {
    static SETTING: std::sync::LazyLock<TriggerSetting> = std::sync::LazyLock::new(|| {
        parse_trigger_setting(std::env::var("CLANCY_DS_TRIGGERS").ok().as_deref())
    });
    *SETTING
}

/// Trimmed boolean flag parser (`1`/`on`/`true`/`yes`).
pub(super) fn parse_flag(raw: Option<&str>) -> bool {
    raw.map(str::trim).is_some_and(|v| {
        v == "1"
            || v.eq_ignore_ascii_case("on")
            || v.eq_ignore_ascii_case("true")
            || v.eq_ignore_ascii_case("yes")
    })
}

pub(super) fn env_flag(name: &str) -> bool {
    parse_flag(std::env::var(name).ok().as_deref())
}

/// Whether a PlayStation pad is currently connected (initialized from
/// [`present`] at startup and updated dynamically by the HID scan/reader
/// threads when pads connect or disconnect after launch).
static CONNECTED_NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a PlayStation pad is connected, as last seen (no scan).
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn connected_now() -> bool {
    CONNECTED_NOW.load(std::sync::atomic::Ordering::Acquire)
}

/// Set when the process is exiting so every open pad sends a trigger release
/// (`0x05`) and motor stop `(0, 0)` before termination.
static RELEASING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the startup trigger/notch/rumble hooks should be placed (active
/// immediately if a pad is present or forced on, otherwise in standby until a
/// PlayStation pad connects). `false` when `CLANCY_DS_TRIGGERS=0`, or in auto
/// mode when `CLANCY_DUALSENSE=0`.
pub(super) fn hooks_enabled() -> bool {
    match trigger_setting() {
        TriggerSetting::Off => false,
        TriggerSetting::ForceOn | TriggerSetting::Test | TriggerSetting::Demo => true,
        TriggerSetting::Auto => {
            {
                mode() != Mode::Off
            }
        }
    }
}

/// `CLANCY_DS_TRIGGERS=0`: disable adaptive triggers, title light bar, R2 notch and PS5 rumble curve.
/// `CLANCY_DS_TRIGGERS=1`: forward the title's DualSense effects & trigger rumble (default when a PlayStation controller is connected, including pads connected after launch).
/// `CLANCY_DS_TRIGGERS=2`: fixed strong feedback test on both triggers.
/// `CLANCY_DS_TRIGGERS=3`: the title's PlayStation preset demo (left = brake curve, right = rifle break).
pub(super) fn enabled() -> bool {
    use std::sync::atomic::Ordering;
    match trigger_setting() {
        TriggerSetting::Off => false,
        TriggerSetting::ForceOn | TriggerSetting::Test | TriggerSetting::Demo => true,
        TriggerSetting::Auto => {
            {
                mode() != Mode::Off && CONNECTED_NOW.load(Ordering::Acquire)
            }
        }
    }
}

pub(super) fn sync_active_hooks() {
    let active = enabled();
    clancy_native_loader::vehicle_notch::set_active(active);
    super::ps5_rumble::set_active(active);
}

pub(super) fn clear_triggers() {
    *HOOKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Triggers::default();
}

fn clear_effects() {
    clear_triggers();
    set_title_lightbar(TitleBar::Never);
}

/// Any colour (`#RRGGBB`, `RRGGBB`) by `CLANCY_DS_LIGHTBAR`. Its words are the menu's (`dualsense`).
pub(super) fn configured_lightbar() -> Option<[u8; 3]> {
    static LIGHTBAR: std::sync::LazyLock<Option<[u8; 3]>> = std::sync::LazyLock::new(|| {
        let raw = std::env::var("CLANCY_DS_LIGHTBAR").ok().filter(|raw| !crate::dualsense::knows("ds_lightbar", raw))?;
        parse_lightbar_color(&raw)
    });
    *LIGHTBAR
}

fn parse_lightbar_color(raw: &str) -> Option<[u8; 3]> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("off") {
        return Some([0, 0, 0]);
    }
    if s.eq_ignore_ascii_case("blue") {
        return Some(LIGHTBAR_DEFAULT);
    }
    if s.eq_ignore_ascii_case("red") {
        return Some(title_presets::LIGHTBAR_RED);
    }
    if s.eq_ignore_ascii_case("amber") || s.eq_ignore_ascii_case("orange") {
        return Some(title_presets::LIGHTBAR_AMBER);
    }
    if s.eq_ignore_ascii_case("magenta") || s.eq_ignore_ascii_case("pink") {
        return Some(title_presets::LIGHTBAR_MAGENTA);
    }
    if s.eq_ignore_ascii_case("white") {
        return Some(title_presets::LIGHTBAR_WHITE);
    }
    let hex = s.strip_prefix('#').unwrap_or(s);
    // Validate before slicing by byte. A channel must not split a UTF-8
    // character or accept a leading sign through from_str_radix.
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

/// A strong vibration on both triggers: full force on every zone. It stays
/// until the process ends, so a pad that takes it is easy to tell from one
/// that does not.
fn test_effect() -> Triggers {
    Triggers {
        left: zone_effect(0x21, 7, 0),
        right: zone_effect(0x21, 7, 0),
    }
}

/// Sends real the title's own PlayStation presets (left = heavy brake curve, right = rifle break).
fn title_demo_effect() -> Triggers {
    Triggers {
        left: title_presets::resistance(title_presets::VEH_BRAKE_HEAVY),
        right: title_presets::resistance(title_presets::RIFLE_SHOTGUN_SNIPER),
    }
}

/// Cleanly disables an adaptive trigger motor (DualSense mode `0x05`).
pub(super) const fn effect_off() -> Trigger {
    [0x05, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}

/// Encodes a 10-zone `Strength` array (`0` = zone inactive, `1..=8` = force)
/// into DualSense's 11-byte multi-position payload (`0x21` Feedback,
/// `0x25` Weapon, or `0x26` Vibration with `frequency_hz` at byte 9).
pub(super) fn encode_multi_position(mode: u8, strengths: [u8; 10], frequency_hz: u8) -> Trigger {
    let mut effect = [0u8; 11];
    let mut mask = 0u16;
    let mut packed = 0u32;
    for (zone, &strength) in strengths.iter().enumerate() {
        if strength == 0 {
            continue;
        }
        mask |= 1u16 << zone;
        let force = u32::from(strength.min(8) - 1);
        packed |= force << (3 * zone);
    }
    if mask == 0 {
        return effect_off();
    }
    effect[0] = mode;
    effect[1] = (mask & 0xFF) as u8;
    effect[2] = ((mask >> 8) & 0x03) as u8;
    effect[3..7].copy_from_slice(&packed.to_le_bytes());
    effect[9] = frequency_hz;
    effect
}

/// Sony's uniform zone-bitmask form across all 10 zones (`force` in `0..=7`).
fn zone_effect(mode: u8, force: u8, frequency: u8) -> Trigger {
    let mut effect = [0u8; 11];
    effect[0] = mode;
    effect[1] = 0xFF; // zones 0..7
    effect[2] = 0x03; // zones 8..9
    let force = u32::from(force.min(7));
    let mut bits = 0u32;
    for zone in 0..10 {
        bits |= force << (3 * zone);
    }
    effect[3..7].copy_from_slice(&bits.to_le_bytes());
    effect[9] = frequency;
    effect
}

static HOOKED: std::sync::Mutex<Triggers> = std::sync::Mutex::new(Triggers {
    left: [0; 11],
    right: [0; 11],
});

fn lock_triggers(slot: &'static std::sync::Mutex<Triggers>) -> Triggers {
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Trigger Strength; a PlayStation 5's unless chosen.
pub(super) fn trigger_intensity() -> super::ps5_trigger::Intensity {
    super::options::chosen(ControllerOption::TriggerStrength)
        .map_or(super::ps5_trigger::Intensity::STRONG, |level| super::ps5_trigger::Intensity::from_level(level.round() as u8))
}

/// The effects to send: the title's own (from the hook), scaled by the
/// player's strengths, and the stiffness where it has none.
pub(super) fn triggers() -> Triggers {
    if RELEASING.load(std::sync::atomic::Ordering::Acquire)
        || !super::Feedback::current().enabled()
        || !enabled()
        || super::pad::playstation_aside()
    {
        return Triggers::default();
    }
    // Debug sanity modes (`CLANCY_DS_TRIGGERS=2` test, `3` demo) bypass intensity
    // scaling so hardware checks stay deterministic even when strength is Off.
    match trigger_setting() {
        TriggerSetting::Test => return test_effect(),
        TriggerSetting::Demo => return title_demo_effect(),
        _ => {}
    }
    let intensity = trigger_intensity();
    let (left, right) = side_intensities(intensity);
    let stiffness = stiffness_level();
    if left == super::ps5_trigger::Intensity::OFF && right == super::ps5_trigger::Intensity::OFF && stiffness == 0 {
        return Triggers::default();
    }
    let raw = lock_triggers(&HOOKED);
    let scaled = Triggers {
        left: super::ps5_trigger::scale_encoded(raw.left, left),
        right: super::ps5_trigger::scale_encoded(raw.right, right),
    };
    if stiffness == 0 || !stiffness_allowed() {
        return scaled;
    }
    with_stiffness(raw, scaled, stiffness)
}

/// Whether the touchpads of a Steam Controller play what the triggers of a DualSense would.
fn touchpads_play() -> bool {
    clancy_native_grips::has_pad() && super::options::on(ControllerOption::GripHaptics) && matches!(trigger_setting(), TriggerSetting::Auto | TriggerSetting::ForceOn) && hooks_enabled()
}

/// The vibration of the triggers' effects at how far each is pressed (0 to 1), for them.
pub(super) fn touchpad_vibration(pressed: [f32; 2]) -> [Option<clancy_native_grips::TriggerVibration>; 2] {
    if !touchpads_play() || !crate::frame::focused() || RELEASING.load(std::sync::atomic::Ordering::Acquire) || !crate::Feedback::current().enabled() {
        return [None; 2];
    }
    let (left, right) = side_intensities(trigger_intensity());
    let raw = lock_triggers(&HOOKED);
    [
        vibration_at(super::ps5_trigger::scale_encoded(raw.left, left), pressed[0]),
        vibration_at(super::ps5_trigger::scale_encoded(raw.right, right), pressed[1]),
    ]
}

/// A resistance is nothing a touchpad can do.
fn vibration_at(effect: Trigger, pressed: f32) -> Option<clancy_native_grips::TriggerVibration> {
    if effect[0] != 0x26 || effect[9] == 0 || pressed <= 0.0 {
        return None;
    }
    let zone = ((pressed * 10.0) as u32).min(9);
    if u16::from_le_bytes([effect[1], effect[2]]) & (1 << zone) == 0 {
        return None;
    }
    let strengths = u32::from_le_bytes([effect[3], effect[4], effect[5], effect[6]]);
    Some(clancy_native_grips::TriggerVibration { frequency: effect[9], amplitude: ((strengths >> (3 * zone)) & 7) as u8 + 1 })
}

/// Each trigger's strength: Trigger Strength (`main`) unless the trigger's
/// own is chosen for where the player is. The seat is read only when one of
/// the four is chosen, so with none chosen this is as before.
fn side_intensities(main: super::ps5_trigger::Intensity) -> (super::ps5_trigger::Intensity, super::ps5_trigger::Intensity) {
    let own = [
        ControllerOption::AimTrigger,
        ControllerOption::ShootTrigger,
        ControllerOption::BrakeTrigger,
        ControllerOption::GasTrigger,
    ]
    .map(|option| super::options::chosen(option).map(|level| super::ps5_trigger::Intensity::from_level(level.round() as u8)));
    if own.iter().all(Option::is_none) {
        return (main, main);
    }
    pick_sides(trigger_place(), main, own)
}

/// L2's and R2's strength at `place`, from the four own ones (Aim, Shoot,
/// Brake, Gas) where chosen; `main` where not, and anywhere unsure.
fn pick_sides(
    place: crate::vehicle::TriggerPlace,
    main: super::ps5_trigger::Intensity,
    [aim, shoot, brake, gas]: [Option<super::ps5_trigger::Intensity>; 4],
) -> (super::ps5_trigger::Intensity, super::ps5_trigger::Intensity) {
    use crate::vehicle::TriggerPlace;
    match place {
        TriggerPlace::OnFoot => (aim.unwrap_or(main), shoot.unwrap_or(main)),
        TriggerPlace::Driving => (brake.unwrap_or(main), gas.unwrap_or(main)),
        TriggerPlace::Unsure => (main, main),
    }
}

#[cfg(not(test))]
fn trigger_place() -> crate::vehicle::TriggerPlace {
    super::seat::now().place
}

#[cfg(test)]
thread_local! {
    static TEST_PLACE: std::cell::Cell<crate::vehicle::TriggerPlace> = const { std::cell::Cell::new(crate::vehicle::TriggerPlace::Unsure) };
    static TEST_STIFFNESS_ALLOWED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn trigger_place() -> crate::vehicle::TriggerPlace {
    TEST_PLACE.get()
}

/// Always On Stiffness: 1 to 10, 0 off.
fn stiffness_level() -> u8 {
    super::options::chosen(ControllerOption::AlwaysOnStiffness).map_or(0, |level| level.round().clamp(0.0, 10.0) as u8)
}

/// Only while the player plays: no menu, pause, map or loading, F1 closed,
/// and the title's window in front.
#[cfg(not(test))]
fn stiffness_allowed() -> bool {
    super::seat::now().gameplay && !crate::held_out() && crate::keys::window().is_some()
}

#[cfg(test)]
fn stiffness_allowed() -> bool {
    TEST_STIFFNESS_ALLOWED.get()
}

/// The stiffness on each trigger the title sets nothing on (no effect, or
/// its release). Over the title's resistance, the stronger of the two in
/// each zone; its weapon and vibration effects replace it whole.
fn with_stiffness(raw: Triggers, scaled: Triggers, level: u8) -> Triggers {
    let free = |effect: Trigger| effect[0] == 0 || effect[0] == 0x05;
    let stiff = super::ps5_trigger::stiffness(level);
    let one = |raw: Trigger, scaled: Trigger| {
        if free(raw) { stiff } else { super::ps5_trigger::stiffer(scaled, stiff) }
    };
    Triggers { left: one(raw.left, scaled.left), right: one(raw.right, scaled.right) }
}

/// Resolves the hardware report triggers from the previous sent state and the
/// newly desired state: if a previously active trigger (`mode != 0 && mode != 0x05`)
/// drops to zero, emit `effect_off()` (`0x05`) so the hardware releases it.
pub(super) fn resolve_trigger_transition(sent: Triggers, wanted: Triggers) -> Triggers {
    let transition = |prev: Trigger, next: Trigger| -> Trigger {
        if next[0] != 0 {
            next
        } else if prev[0] != 0 && prev[0] != 0x05 {
            effect_off()
        } else {
            [0u8; 11]
        }
    };
    Triggers {
        left: transition(sent.left, wanted.left),
        right: transition(sent.right, wanted.right),
    }
}

/// What one output report tells a pad.
#[derive(Clone, Copy, PartialEq)]
struct Output {
    motors: (u16, u16),
    triggers: Triggers,
    lightbar: Option<[u8; 3]>,
    audio: PadAudio,
    /// The player lights: `None` while they are the normal ones.
    player: Option<u8>,
}

/// What a reader knows of what its pad was told. A report that does not go out
/// may still have arrived, or in part, so the pad is then taken to have begun
/// what the report was to begin, and not to have ended what it was to end; and
/// it is told again until it takes one.
struct Told {
    pad: Output,
    /// The last report, whether or not it went out.
    tried: Output,
    /// When that one failed, and how many have since one went out.
    failed: Option<std::time::Instant>,
    fails: u32,
    /// Whether the pad has confirmed that its speaker is on: by the last
    /// whole report. One that failed to turn it on changes nothing of that;
    /// one that failed to turn it off may have.
    speaker_on: bool,
}

impl Told {
    /// The wait before the same is told again, doubled with each failure up to
    /// 32 times: a write to a pad that does not take it holds up its input.
    const AGAIN: std::time::Duration = std::time::Duration::from_millis(200);

    fn new(pad: Output) -> Told {
        Told { pad, tried: pad, failed: None, fails: 0, speaker_on: false }
    }

    /// Whether `next` is to be sent.
    fn due(&self, next: &Output, now: std::time::Instant) -> bool {
        let wait = Self::AGAIN * (1 << self.fails.saturating_sub(1).min(5));
        *next != self.tried || self.failed.is_some_and(|at| now.saturating_duration_since(at) >= wait)
    }

    /// The report that tells `next`.
    fn report(&self, pad: Sony, bluetooth: bool, len: usize, next: &Output) -> Vec<u8> {
        let triggers = resolve_trigger_transition(self.pad.triggers, next.triggers);
        let mut report =
            rumble_report_with_lightbar(pad, bluetooth, len, next.motors.0, next.motors.1, triggers, next.lightbar);
        set_audio(pad, bluetooth, &mut report, next.audio);
        if let Some(lights) = player_lights_in_report(next.player, self.pad.player, next.lightbar.is_some()) {
            set_player_lights(pad, bluetooth, &mut report, lights);
        }
        report
    }

    /// The report for `next` went out whole, or not.
    fn sent(&mut self, next: Output, went: bool, now: std::time::Instant) {
        self.tried = next;
        self.failed = (!went).then_some(now);
        self.fails = if went { 0 } else { self.fails.saturating_add(1) };
        let on = next.audio.speaker == super::speaker::Audio::Speaker;
        self.speaker_on = on && (went || self.speaker_on);
        if went {
            self.pad = next;
            return;
        }
        let trigger = |before: Trigger, next: Trigger| if matches!(next[0], 0 | 0x05) { before } else { next };
        self.pad = Output {
            motors: next.motors,
            triggers: Triggers {
                left: trigger(self.pad.triggers.left, next.triggers.left),
                right: trigger(self.pad.triggers.right, next.triggers.right),
            },
            lightbar: next.lightbar.or(self.pad.lightbar),
            audio: next.audio.unconfirmed(self.pad.audio),
            player: next.player.or(self.pad.player),
        };
    }
}

/// Where the title's `pad` class apply lives in the b99f876b image, and the
/// vtable slot that holds it (also the base vtable's slot 22).
const APPLY_RVA: usize = 0xc16250;
const APPLY_SLOT_RVA: usize = 0x65f1cf0;
/// Upper bound on the mapped image, for validating pointers the title passes.
const IMAGE_MAX: usize = 0xb06c200;

/// What the title last asked of the light bar (target 4 of its effect objects:
/// type 1 sets the colour from the bytes at +0x10, type 2 puts the default
/// back): its police lights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TitleBar {
    /// Nothing, since a pad connected: the bar keeps the pad's own light.
    Never,
    Lit([u8; 3]),
    Reset,
}

static TITLE_LIGHTBAR: std::sync::Mutex<TitleBar> = std::sync::Mutex::new(TitleBar::Never);

fn title_lightbar() -> TitleBar {
    *TITLE_LIGHTBAR.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Nobody's colour from now on: the pad's own again, where the title has said nothing.
pub(super) fn let_lightbar_go() {
    let mut title = TITLE_LIGHTBAR.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if *title == TitleBar::Never {
        *title = TitleBar::Reset;
    }
}

/// The F1 menu's Light Bar Color, or the player's character's where chosen.
fn chosen_lightbar() -> Option<[u8; 3]> {
    chosen_for(character_colour()).or_else(|| colour_of(ControllerOption::LightBarColor))
}

/// The character's own colour option, where one is chosen.
#[cfg(not(test))]
fn character_colour() -> Option<ControllerOption> {
    use crate::vehicle::Character;
    let option = |who| match who {
        Character::First => ControllerOption::FirstLightBar,
        Character::Second => ControllerOption::SecondLightBar,
    };
    super::seat::now().character.map(option)
}

#[cfg(test)]
thread_local! {
    static TEST_CHARACTER: std::cell::Cell<Option<ControllerOption>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn character_colour() -> Option<ControllerOption> {
    TEST_CHARACTER.get()
}

fn chosen_for(option: Option<ControllerOption>) -> Option<[u8; 3]> {
    colour_of(option?)
}

fn colour_of(option: ControllerOption) -> Option<[u8; 3]> {
    Some(match super::options::chosen(option)?.round() as u8 {
        1 => [0x00, 0x00, 0xFF],
        2 => title_presets::LIGHTBAR_RED,
        3 => title_presets::LIGHTBAR_AMBER,
        4 => title_presets::LIGHTBAR_MAGENTA,
        5 => [0x00, 0xFF, 0x00],
        6 => [0x80, 0x00, 0xFF],
        7 => title_presets::LIGHTBAR_WHITE,
        _ => return None,
    })
}

/// The title's police lights, or none of them.
fn set_title_lightbar(bar: TitleBar) {
    let before = std::mem::replace(
        &mut *TITLE_LIGHTBAR.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
        bar,
    );
    let lit = |bar| matches!(bar, TitleBar::Lit(_));
    if lit(before) != lit(bar) {
        tracing::info!(on = lit(bar), "light bar: the title's police lights");
    }
}

/// F1's colour under the title's police lights, then the launcher's or
/// `CLANCY_DS_LIGHTBAR`'s, then the title's own. `None` leaves the pad's light
/// as it is: with the title's effects turned off nobody asked for a dark bar.
fn pick_bar(title: TitleBar, effects: bool, chosen: Option<[u8; 3]>, configured: Option<[u8; 3]>) -> Option<[u8; 3]> {
    let title = if effects { title } else { TitleBar::Never };
    if let Some(chosen) = chosen {
        return Some(if let TitleBar::Lit(rgb) = title { rgb } else { chosen });
    }
    configured.or(match title {
        TitleBar::Lit(rgb) => Some(rgb),
        TitleBar::Reset => Some(LIGHTBAR_DEFAULT),
        TitleBar::Never => None,
    })
}

/// The light bar to show: dark where the player wants it so, else [`pick_bar`]'s.
pub(super) fn lightbar() -> Option<[u8; 3]> {
    if super::options::chosen(ControllerOption::LightBarColor) == Some(0.0) {
        return Some([0; 3]);
    }
    pick_bar(title_lightbar(), super::options::on(ControllerOption::LightBar), chosen_lightbar(), configured_lightbar())
}

/// The first player's colour, the console's own: put back on the way out.
pub(super) const LIGHTBAR_DEFAULT: [u8; 3] = [0, 0, 0x40];

/// Points the title's pad apply at [`apply_hook`], which forwards the effects
/// it builds and then runs the original, and installs the PS5 R2 vehicle notch
/// and rumble curve. Placed unless `CLANCY_DS_TRIGGERS=0` (or `CLANCY_DUALSENSE=0`
/// in auto mode), and only when the slot still holds the expected function.
/// Hooks activate automatically when a PlayStation pad is present at startup or
/// connects later, leaving Xbox controllers untouched while none is connected.
///
/// # Safety
/// The title image of `size` bytes is mapped at `base`, and none of its code runs yet.
pub(super) unsafe fn install_hook(base: usize, size: usize) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::impulse::guns::begin(base);
    CONNECTED_NOW.store(present(), Ordering::Release);
    // Keep the early return unless an Xbox pad's gunfire triggers are enabled.
    let ds = hooks_enabled();
    if !ds && !crate::impulse::guns::wanted() {
        tracing::debug!("adaptive triggers: disabled (CLANCY_DS_TRIGGERS=0 or CLANCY_DUALSENSE=0)");
        return;
    }
    let active = enabled();
    if APPLY_SLOT_RVA + std::mem::size_of::<usize>() > size {
        return;
    }
    let slot = (base + APPLY_SLOT_RVA) as *mut usize;
    let original = base + APPLY_RVA;
    // SAFETY: the slot is in the mapped image's read-only data.
    if unsafe { std::ptr::read_volatile(slot) } != original {
        tracing::debug!("adaptive triggers: the pad apply slot is not this build's");
        return;
    }
    let mut old = 0;
    // SAFETY: the slot is inside the mapped image.
    if unsafe {
        VirtualProtect(
            slot.cast(),
            std::mem::size_of::<usize>(),
            PAGE_READWRITE,
            &mut old,
        )
    } == 0
    {
        tracing::warn!("adaptive triggers: could not make the pad apply slot writable");
        return;
    }
    // SAFETY: writable now, and the original is called before it is replaced.
    unsafe { std::ptr::write_volatile(slot, apply_hook as *const () as usize) };
    // SAFETY: restore the page's protection.
    unsafe {
        VirtualProtect(
            slot.cast(),
            std::mem::size_of::<usize>(),
            old,
            &mut old,
        )
    };
    IMAGE.store(base, Ordering::Release);
    ORIGINAL.store(original, Ordering::Release);
    if active {
        tracing::info!("adaptive triggers: forwarding the title's DualSense effects");
    } else {
        tracing::info!(
            "adaptive triggers: hooks ready in standby (will activate automatically when a PlayStation pad connects; CLANCY_DS_TRIGGERS=0 disables)"
        );
    }
    let log = env_flag("CLANCY_PAD_EFFECTS_LOG");
    // SAFETY: `base` is the mapped title image (`size` bytes) and title
    // code is not running yet.
    unsafe {
        clancy_native_loader::vehicle_notch::install(base, size, log, active);
        match super::engine::ps5_speed_limiter::install(base, size) {
            Ok(()) => tracing::info!("PlayStation road speed limiter installed"),
            Err(why) => tracing::warn!(%why, "adaptive speed limiter skipped"),
        }
        super::ps5_rumble::set_active(active);
        match super::ps5_rumble::install(base, size) {
            Ok(()) => tracing::info!("PS5 rumble: the motors get the PS5 build's levels while a PlayStation pad is connected"),
            Err(why) => tracing::warn!("PS5 rumble: not placed: {why}"),
        }
    }
}

static ORIGINAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static IMAGE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "system" fn apply_hook(
    pad: *mut std::ffi::c_void,
    list: *const std::ffi::c_void,
) -> u8 {
    use std::sync::atomic::Ordering;
    clancy_native_loader::vehicle_notch::set_pad(pad as usize);
    let feedback = super::Feedback::current();
    let original = ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    // SAFETY: the slot held this function until [`install_hook`] replaced it.
    let original: unsafe extern "system" fn(*mut std::ffi::c_void, *const std::ffi::c_void) -> u8 =
        unsafe { std::mem::transmute(original) };
    // SAFETY: forwarded from the title's call.
    let result = unsafe { original(pad, list) };
    let guns = crate::impulse::guns::wanted();
    if (enabled() || touchpads_play() || guns) && !RELEASING.load(Ordering::Acquire) {
        if guns {
            crate::impulse::guns::applied();
        }
        // SAFETY: the list is the title's, and `capture` checks every pointer.
        unsafe { capture(IMAGE.load(Ordering::Acquire), list, feedback) };
    }
    result
}

/// Logs each effect kind and target the first time the title sends it.
fn note_target(ty: i32, target: u32) {
    static SEEN: std::sync::Mutex<Vec<(i32, u32)>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if seen.len() < 64 && !seen.contains(&(ty, target)) {
        seen.push((ty, target));
        tracing::info!(kind = ty, target, "adaptive triggers: first effect of this kind for this target (0/1 motors, 2 L2, 3 R2, 4 light bar)");
    }
}

/// An effect of the title's for the light bar.
fn title_lightbar_effect(ty: i32, values: &[u8; 16]) {
    match ty {
        1 => set_title_lightbar(TitleBar::Lit([values[0], values[1], values[2]])),
        2 => set_title_lightbar(TitleBar::Reset),
        _ => {}
    }
}

/// Reads the effect objects the title built and keeps the last one of each
/// trigger. The list is `{ pointer, count }` at `list`.
unsafe fn capture(base: usize, list: *const std::ffi::c_void, feedback: super::Feedback) {
    // The title sends an effect when it changes, not every frame: a trigger
    // keeps its effect until the title sends another or releases it.
    if list.is_null() {
        return;
    }
    // SAFETY: the title passes this layout.
    let objects =
        unsafe { std::ptr::read_unaligned(list.cast::<*const *const std::ffi::c_void>()) };
    let count = unsafe { std::ptr::read_unaligned((list as *const u8).add(8).cast::<u32>()) };
    if objects.is_null() || count == 0 || count > 64 {
        return;
    }
    let in_image = |address: usize, size: usize| {
        address >= base && address.saturating_add(size) <= base.saturating_add(IMAGE_MAX)
    };
    let mut found = lock_triggers(&HOOKED);
    for index in 0..count as usize {
        // SAFETY: checked pointer array.
        let object = unsafe { std::ptr::read_unaligned(objects.add(index)) };
        // The objects are heap allocations; only their vtable and getter
        // have to be in the title image.
        if object.is_null() {
            continue;
        }
        // SAFETY: the object starts with its vtable.
        let vtable = unsafe { std::ptr::read_unaligned(object.cast::<usize>()) };
        if !in_image(vtable, 16) {
            continue;
        }
        // SAFETY: the type getter is the object's second vtable method.
        let getter = unsafe { std::ptr::read_unaligned((vtable as *const usize).add(1)) };
        if !in_image(getter, 1) {
            continue;
        }
        let getter: unsafe extern "system" fn(*const std::ffi::c_void) -> i32 =
            unsafe { std::mem::transmute(getter) };
        // SAFETY: a method of this object's vtable.
        let ty = unsafe { getter(object) };
        // SAFETY: the object has its target at +8 and its values from +0x10.
        let target = unsafe { std::ptr::read_unaligned((object as *const u8).add(8).cast::<u32>()) };
        let values = unsafe { std::ptr::read_unaligned((object as *const u8).add(0x10).cast::<[u8; 16]>()) };
        note_target(ty, target);
        // Targets: 0 and 1 the rumble motors (they reach the pad as rumble
        // already), 2 L2, 3 R2, 4 the light bar.
        if target == 4 {
            title_lightbar_effect(ty, &values);
            continue;
        }
        let slot = match target {
            2 => &mut found.left,
            3 => &mut found.right,
            _ => continue,
        };
        let Some(effect) = super::ps5_trigger::decode(ty, &values) else {
            continue;
        };
        crate::impulse::guns::heard(target == 3, effect);
        // A release is no effect: the pad loop sends the pad its release.
        // One the PS5's pad library would refuse leaves the trigger as it was.
        let Some(bytes) = super::ps5_trigger::encode(effect) else {
            continue;
        };
        *slot = if bytes[0] == 0x05 { [0; 11] } else { bytes };
    }
    // Always process lightbar events above, even with feedback muted.
    keep(feedback, found);
}

/// What the triggers are to do from now on, unless the player has turned the feedback off since `feedback`.
pub(super) fn keep(feedback: super::Feedback, effects: Triggers) {
    let mut hooked = HOOKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if feedback.allows() {
        *hooked = effects;
    }
}

/// The D-pad hat (low nibble of the first button byte): 0 up, clockwise in
/// eighths, 8 and above centred.
fn hat(value: u8) -> u32 {
    match value & 0xF {
        0 => UP,
        1 => UP | RIGHT,
        2 => RIGHT,
        3 => RIGHT | DOWN,
        4 => DOWN,
        5 => DOWN | LEFT,
        6 => LEFT,
        7 => LEFT | UP,
        _ => 0,
    }
}

/// Face buttons in the first button byte, the rest in the second and third
/// (the PS button and the mute button have no console pad button). Both pads
/// lay the three bytes out alike; the DualShock 4's Share is the
/// DualSense's Create.
const BUTTONS: [(usize, u8, u32); 11] = [
    (0, 0x10, X), // square
    (0, 0x20, A), // cross
    (0, 0x40, B), // circle
    (0, 0x80, Y), // triangle
    (1, 0x01, LEFT_SHOULDER),
    (1, 0x02, RIGHT_SHOULDER),
    (1, 0x10, CREATE), // create: not the game's View (`crate::hotkeys`)
    (1, 0x20, MENU), // options
    (1, 0x40, LEFT_STICK),
    (1, 0x80, RIGHT_STICK),
    (2, 0x02, VIEW | TOUCHPAD), // touchpad click
];

/// The buttons in the third button byte that no console pad has. The PS button on both pads; on the DualSense's full reports also mute and a
/// DualSense Edge's Fn (0x10 left, 0x20 right) and back buttons (0x40 left, 0x80 right), which a plain DualSense leaves at 0. The other reports count
/// in the byte's upper six bits.
fn extra_buttons(pad: Sony, report_id: u8, bluetooth: bool, byte: u8) -> u32 {
    let full = matches!((pad, report_id, bluetooth), (Sony::DualSense, 0x01, false) | (Sony::DualSense, 0x31, true));
    let known = [(0x01, GUIDE), (0x04, MISC), (0x10, PADDLE_L2), (0x20, PADDLE_R2), (0x40, PADDLE_L1), (0x80, PADDLE_R1)];
    let there = &known[..if full { known.len() } else { 1 }];
    there.iter().filter(|(mask, _)| byte & mask != 0).fold(0, |all, (_, bit)| all | bit)
}

/// Offsets of `(sticks, triggers, buttons)` inside a Sony HID input report.
pub(super) fn report_offsets(pad: Sony, report_id: u8, bluetooth: bool) -> Option<(usize, usize, usize)> {
    match (pad, report_id, bluetooth) {
        (Sony::DualSense, 0x01, false) => Some((1, 5, 8)),
        (Sony::DualSense, 0x31, true) => Some((2, 6, 9)),
        (Sony::DualSense, 0x01, true) => Some((1, 8, 5)),
        (Sony::DualShock4, 0x01, _) => Some((1, 8, 5)),
        (Sony::DualShock4, 0x11, _) => Some((3, 10, 7)),
        _ => None,
    }
}

/// Raw `(create_or_share_held, touchpad_click_held)` bits for a Sony HID report.
fn raw_clicks(pad: Sony, report: &[u8], bluetooth: bool) -> (bool, bool) {
    let Some(&report_id) = report.first() else {
        return (false, false);
    };
    let Some((_, _, buttons)) = report_offsets(pad, report_id, bluetooth) else {
        return (false, false);
    };
    if report.len() < buttons + 3 {
        return (false, false);
    }
    let bytes = &report[buttons..buttons + 3];
    (bytes[1] & 0x10 != 0, bytes[2] & 0x02 != 0)
}

/// Whether the mute button is held, from one input report; `None` from one that
/// does not say, or from a pad without the button.
fn mute_held(pad: Sony, report: &[u8], bluetooth: bool) -> Option<bool> {
    let at = match (pad, report.first()?, bluetooth) {
        (Sony::DualSense, 0x01, false) => 10,
        (Sony::DualSense, 0x31, true) => 11,
        _ => return None,
    };
    report.get(at).map(|buttons| buttons & 0x04 != 0)
}

/// Whether headphones are in the pad's jack, from one input report (the
/// second status byte's bit 0, as Linux's `hid-playstation` reads it); `None`
/// from a report that does not say.
pub(super) fn headphones(pad: Sony, report: &[u8], bluetooth: bool) -> Option<bool> {
    let at = match (pad, report.first()?, bluetooth) {
        (Sony::DualSense, 0x01, false) => 54,
        (Sony::DualSense, 0x31, true) => 55,
        _ => return None,
    };
    report.get(at).map(|status| status & 1 != 0)
}

/// Applies a split-click right-half override (`VIEW` -> `MENU`) while keeping
/// `VIEW` set if Create/Share is held simultaneously and gives it too.
fn apply_split_click(state: &mut PadState, create_held: bool) {
    if !create_held {
        state.buttons &= !VIEW;
    }
    state.buttons |= MENU;
}

/// A stick byte (0 to 255, the hardware's centre 128) as -1 to 1 with the
/// centre exactly 0: 128 steps below it, 127 above. Centred on 127.5 instead, a
/// stick at rest read +1/255 on every axis. Not a calibration and no dead zone:
/// the ends still reach -1 and 1, and the gameplay response (`super::sticks`)
/// is unchanged.
fn stick_axis(v: u8) -> f32 {
    let from_centre = f32::from(v) - 128.0;
    (from_centre / if v < 128 { 128.0 } else { 127.0 }).clamp(-1.0, 1.0)
}

/// The pad in one input report, `None` for a report of another kind.
/// `bluetooth`: the pad is connected over Bluetooth, where the DualSense's
/// full report is 0x31 (one byte further in) and 0x01 is the short report
/// the pad sends before it was asked for the full one. The DualShock 4's
/// 0x01 is the same report over USB and Bluetooth (buttons before the
/// triggers, as in the DualSense's short one), and its full Bluetooth report
/// 0x11 is that two bytes further in; 0x11 is never a USB report, so it
/// needs no transport.
pub(super) fn parse(pad: Sony, report: &[u8], bluetooth: bool) -> Option<PadState> {
    // Offsets of the sticks (LX LY RX RY), the triggers (L2 R2) and the
    // three button bytes.
    let (sticks, triggers, buttons) = report_offsets(pad, *report.first()?, bluetooth)?;
    if report.len() < sticks + 4 || report.len() < triggers + 2 || report.len() < buttons + 3 {
        return None;
    }
    let bytes = &report[buttons..buttons + 3];
    // 0 to 255 with 128 centred; down is positive on the pad, up here.
    let axis = stick_axis;
    let mut pressed = BUTTONS.iter().filter(|&&(byte, mask, _)| bytes[byte] & mask != 0).fold(hat(bytes[0]), |all, &(_, _, bit)| all | bit);
    if pressed & CREATE != 0 && create_is_select() {
        pressed |= VIEW;
    }
    Some(PadState {
        buttons: pressed | extra_buttons(pad, report[0], bluetooth, bytes[2]),
        left_trigger: f32::from(report[triggers]) / 255.0,
        right_trigger: f32::from(report[triggers + 1]) / 255.0,
        left_x: axis(report[sticks]),
        left_y: -axis(report[sticks + 1]),
        right_x: axis(report[sticks + 2]),
        right_y: -axis(report[sticks + 3]),
    })
}

/// The Bluetooth address in a pairing feature report (0x09, the address at
/// 1..7 on both transports), `None` when it is too short or all zeros.
fn mac(pairing: &[u8]) -> Option<[u8; 6]> {
    let mac: [u8; 6] = pairing.get(1..7)?.try_into().ok()?;
    (mac != [0; 6]).then_some(mac)
}

/// The Bluetooth address in the serial number Windows gives a Bluetooth HID
/// device (twelve hex digits, the first byte first as the address is
/// written; separators allowed), in the pairing report's order (last byte
/// first), `None` for anything else. A DualShock 4 on Bluetooth has no
/// pairing report to ask, and without the address its USB twin is not
/// recognised: only that is lost when this reads nothing.
fn serial_mac(serial: &str) -> Option<[u8; 6]> {
    let digits: Vec<u8> = serial
        .bytes()
        .filter(|c| !matches!(c, b':' | b'-'))
        .map(|c| char::from(c).to_digit(16).map(|d| d as u8))
        .collect::<Option<_>>()?;
    if digits.len() != 12 {
        return None;
    }
    let mut mac = [0u8; 6];
    // Last byte first.
    for (byte, pair) in mac.iter_mut().rev().zip(digits.chunks(2)) {
        *byte = pair[0] << 4 | pair[1];
    }
    (mac != [0; 6]).then_some(mac)
}

/// The DualShock 4 adapter's report while no pad is paired with it: bit 2
/// of byte 31 of its 64-byte USB report, which a pad (wired or through the
/// adapter) leaves clear (as Linux's `hid-sony` reads it).
pub(super) fn dongle_empty(report: &[u8]) -> bool {
    report.len() >= 64 && report[0] == 0x01 && report[31] & 0x04 != 0
}

/// CRC-32 (IEEE) as Sony's Bluetooth output reports carry it.
pub(super) fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for byte in parts.iter().flat_map(|p| p.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// The output report that sets the motors (`low` the left, heavy one;
/// `high` the right, light one) and, on a DualSense, the adaptive-trigger
/// effects in `triggers`. Over Bluetooth the report is 78 bytes ending in
/// its CRC (seeded with 0xA2, the HID output header). Windows takes a write
/// as long as the device's longest output report (`length`, 547 bytes for
/// these pads over Bluetooth), so the report is padded with zeros to that
/// after the CRC, which stays at 74.
#[cfg(test)]
pub(super) fn rumble_report(
    pad: Sony,
    bluetooth: bool,
    length: usize,
    low: u16,
    high: u16,
    triggers: Triggers,
) -> Vec<u8> {
    rumble_report_with_lightbar(pad, bluetooth, length, low, high, triggers, None)
}

pub(super) fn rumble_report_with_lightbar(
    pad: Sony,
    bluetooth: bool,
    length: usize,
    low: u16,
    high: u16,
    triggers: Triggers,
    lightbar: Option<[u8; 3]>,
) -> Vec<u8> {
    let motor = |level: u16| match pad {
        // As the PS5 build hands them to `scePadSetVibration`.
        Sony::DualSense => ((u32::from(level) * 0xff01) >> 24) as u8,
        Sony::DualShock4 => (level >> 8) as u8,
    };
    let (low, high) = (motor(low), motor(high));
    let min_usb = if pad == Sony::DualSense && lightbar.is_some() {
        48
    } else {
        32
    };
    let mut r = vec![0u8; if bluetooth { 78 } else { length.max(min_usb) }];
    // Where the part both transports share (flags, then the motors) starts.
    let common = match (pad, bluetooth) {
        (Sony::DualSense, false) => {
            r[0] = 0x02;
            1
        }
        (Sony::DualSense, true) => {
            r[0] = 0x31;
            r[1] = 0x00; // sequence 0
            r[2] = 0x10; // the tag Sony's driver sends
            3
        }
        (Sony::DualShock4, false) => {
            r[0] = 0x05;
            1
        }
        (Sony::DualShock4, true) => {
            r[0] = 0x11;
            r[1] = 0xC0; // a HID report, with a CRC
            3
        }
    };
    // DualSense: compatible vibration and haptics select, plus the triggers
    // that carry an effect. DualShock 4: motors, plus RGB light bar when set.
    r[common] = match pad {
        Sony::DualSense => 0x03,
        Sony::DualShock4 => 0x01,
    };
    let motors = match pad {
        Sony::DualSense => common + 2,
        Sony::DualShock4 => common + 3,
    };
    r[motors] = high;
    r[motors + 1] = low;
    match pad {
        Sony::DualSense => {
            // Motor power reduction (common + 36) at none: the PS5's "Strong".
            if r.len() > common + 36 {
                r[common + 1] |= 0x40;
            }
            if triggers.right[0] != 0 {
                r[common] |= 0x04;
                r[common + 10..common + 21].copy_from_slice(&triggers.right);
            }
            if triggers.left[0] != 0 {
                r[common] |= 0x08;
                r[common + 21..common + 32].copy_from_slice(&triggers.left);
            }
            if let Some([red, green, blue]) = lightbar
                && r.len() > common + 46
            {
                // DS_OUTPUT_VALID_FLAG1_LIGHTBAR_CONTROL_ENABLE (0x04)
                r[common + 1] |= 0x04;
                r[common + 38] |= 0x02; // lightbar setup enable
                r[common + 41] = 0x02; // enable LEDs immediately
                r[common + 44] = red;
                r[common + 45] = green;
                r[common + 46] = blue;
                // The first player's LED alone, as the PS5 lights it.
                r[common + 1] |= 0x10;
                r[common + 43] = 0x04;
            }
        }
        Sony::DualShock4 => {
            if let Some([red, green, blue]) = lightbar
                && r.len() > common + 7
            {
                // DS4_OUTPUT_VALID_FLAG0_LED (0x02): RGB at common+5..=common+7
                // (USB bytes 6..=8, Bluetooth bytes 8..=10).
                r[common] |= 0x02;
                r[common + 5] = red;
                r[common + 6] = green;
                r[common + 7] = blue;
            }
        }
    }
    if bluetooth {
        let crc = crc32(&[&[0xA2], &r[..74]]);
        r[74..].copy_from_slice(&crc.to_le_bytes());
        r.resize(length.max(78), 0);
    }
    r
}

/// Builds the shutdown output report sent when the game exits: stops both
/// rumble motors, explicitly releases both DualSense adaptive triggers (`0x05`),
/// and optionally restores the default light bar colour if the title changed it.
pub(super) fn release_report(
    pad: Sony,
    bluetooth: bool,
    length: usize,
    reset_lightbar: bool,
) -> Vec<u8> {
    rumble_report_with_lightbar(
        pad,
        bluetooth,
        length,
        0,
        0,
        Triggers {
            left: effect_off(),
            right: effect_off(),
        },
        reset_lightbar.then_some(LIGHTBAR_DEFAULT),
    )
}

/// What a DualSense's audio needs of its reports.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PadAudio {
    speaker: super::speaker::Audio,
    /// The speaker's volume, part of the report only while it plays.
    volume: u8,
    /// The haptics play on the actuators: a report must not switch them off.
    haptics: bool,
    /// The mute button's light; `None` leaves it alone.
    mute_light: Option<bool>,
}

impl PadAudio {
    /// With the speaker's volume as chosen. While the speaker does not play a
    /// change of it is no change of the report.
    fn new(speaker: super::speaker::Audio, haptics: bool, mute_light: Option<bool>) -> Self {
        let volume = match speaker {
            super::speaker::Audio::Speaker => super::speaker::volume(),
            _ => super::speaker::SPEAKER_VOLUME,
        };
        Self { speaker, volume, haptics, mute_light }
    }

    /// The pad's, `before` being what it was, after a report of this that may
    /// not have arrived: the speaker is given back and the light put out
    /// until a report that does so goes out.
    fn unconfirmed(self, before: Self) -> Self {
        use super::speaker::Audio;
        Self {
            speaker: if self.speaker == Audio::Speaker { Audio::Speaker } else { before.speaker },
            mute_light: if before.mute_light == Some(true) { before.mute_light } else { self.mute_light },
            ..self
        }
    }
}

/// Puts `audio` into a DualSense's `report`; any other pad's stays as it is.
fn set_audio(pad: Sony, bluetooth: bool, report: &mut [u8], audio: PadAudio) {
    if pad != Sony::DualSense {
        return;
    }
    let shared = if bluetooth { 3 } else { 1 };
    let e = &mut report[shared..];
    super::speaker::set_report(e, audio.speaker, audio.volume);
    if audio.haptics {
        // "Haptics select" clear: set, the pad plays the motor bytes and
        // stops the audio haptics, which carry the motors (haptics::rumble).
        e[0] &= !0x02;
    }
    if audio.speaker == super::speaker::Audio::Speaker && e.len() > 37 {
        // The speaker's preamp, and the bit without which the pad turns its
        // speaker down: the same over both, or the cable is quieter.
        e[1] |= 0x80;
        e[7] |= 0x08;
        e[37] = 0x02;
    }
    if let Some(lit) = audio.mute_light {
        // Linux's DS_OUTPUT_VALID_FLAG1_MIC_MUTE_LED_CONTROL_ENABLE.
        e[1] |= 0x01;
        e[8] = u8::from(lit);
    }
    if bluetooth {
        let crc = crc32(&[&[0xA2], &report[..74]]);
        report[74..78].copy_from_slice(&crc.to_le_bytes());
    }
}

/// The motors' speeds for `pad` with F1's Vibration Strength at `strength`,
/// which is a DualSense's. Which connection it is on makes no difference.
fn motor_speeds(pad: Sony, speeds: (u16, u16), strength: f32) -> (u16, u16) {
    if pad == Sony::DualSense { super::haptics::usb::motors(speeds, strength) } else { speeds }
}

/// What a DualSense on the cable is told again while the haptics play: the
/// motors as they are (`low`, `high`) and "Disable audio haptics" (0x02)
/// clear, which another program may have set. Nothing else has its flag in it,
/// so the triggers, the lights and the speaker stay as they are.
fn audio_haptics_report(length: usize, (low, high): (u16, u16)) -> Vec<u8> {
    let mut report = rumble_report_with_lightbar(Sony::DualSense, false, length, low, high, Triggers::default(), None);
    report[1] &= !0x02;
    report
}

/// The wanted stars on a DualSense's five player lights (F1's Wanted Stars
/// on Player Lights). The light bar is left alone.
pub(super) mod player_lights {
    use std::time::Duration;

    /// The center light alone: what a report with a light bar colour lights.
    pub const NORMAL_WITH_LIGHTBAR: u8 = 0x04;
    /// No light: a pad that was never sent a light bar colour.
    pub const NORMAL_WITHOUT_LIGHTBAR: u8 = 0x00;
    /// Not known what the pad shows: the first report sets it either way.
    pub const UNKNOWN: u8 = 0xFF;
    const ALL: u8 = 0x1F;
    const BLINK: Duration = Duration::from_millis(500);

    /// One to five stars as the PS5 lights players one to five, symmetric
    /// (Linux's `player_ids` in hid-playstation.c the same): the middle, the
    /// two inner, the middle and both outer, all but the middle, all five.
    const STARS: [u8; 5] = [0x04, 0x0A, 0x15, 0x1B, ALL];

    /// What `stars` show, `since` a moment that stays the same: none lit for no
    /// stars (so one star, the middle light, is not taken for the normal
    /// lights), [`STARS`] for one to five, all five blinking at six.
    pub fn pattern(stars: u8, since: Duration) -> u8 {
        match stars {
            0 => 0,
            1..=5 => STARS[usize::from(stars) - 1],
            _ => if (since.as_millis() / BLINK.as_millis()) % 2 == 0 { ALL } else { 0 },
        }
    }

    /// The lights as they would be without the stars.
    pub fn normal(lightbar_sent: bool) -> u8 {
        if lightbar_sent { NORMAL_WITH_LIGHTBAR } else { NORMAL_WITHOUT_LIGHTBAR }
    }
}

/// The player lights a report should set, `None` for the normal ones.
fn wanted_player_lights(since: std::time::Duration) -> Option<u8> {
    if super::options::chosen(ControllerOption::WantedStars) != Some(1.0) {
        return None;
    }
    Some(player_lights::pattern(super::seat::now().stars?, since))
}

/// What a report sets the player lights to: the stars while they show; the
/// normal lights while this reader has set them (`sent`), so they go back;
/// else nothing, and the pad keeps what it has.
fn player_lights_in_report(wanted: Option<u8>, sent: Option<u8>, lightbar_sent: bool) -> Option<u8> {
    wanted.or_else(|| sent.map(|_| player_lights::normal(lightbar_sent)))
}

/// Puts the player lights `lights` into a DualSense's `report`, after any other
/// change to it; any other pad's stays as it is.
fn set_player_lights(pad: Sony, bluetooth: bool, report: &mut [u8], lights: u8) {
    let shared = if bluetooth { 3 } else { 1 };
    if pad != Sony::DualSense || report.len() <= shared + 43 || (bluetooth && report.len() < 78) {
        return;
    }
    // Linux's DS_OUTPUT_VALID_FLAG1_PLAYER_INDICATOR_CONTROL_ENABLE.
    report[shared + 1] |= 0x10;
    report[shared + 43] = lights & 0x1F;
    if bluetooth {
        let crc = crc32(&[&[0xA2], &report[..74]]);
        report[74..78].copy_from_slice(&crc.to_le_bytes());
    }
}

/// Which connection a DualSense that has both is used over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Link {
    /// The cable while it is in, and Bluetooth otherwise.
    Auto,
    /// Bluetooth, also while the cable charges it.
    Bluetooth,
    /// The cable; over Bluetooth plain rumble and triggers only.
    Usb,
}

impl Link {
    /// By a choice of the setting's.
    fn of(value: f32) -> Link {
        match value {
            0.0 => Link::Auto,
            1.0 => Link::Bluetooth,
            _ => Link::Usb,
        }
    }
}

/// The player's choice, else what is there.
pub(super) fn link() -> Link {
    super::options::chosen(ControllerOption::Connection).map_or(Link::Auto, Link::of)
}

pub(super) use host::{bluetooth_radio, hid_paths, media_out, media_pad, on_cable, pads_into, rumble, stop_rumble};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Auto,
    Both,
    Native,
}

fn parse_dualsense_mode(raw: Option<&str>) -> Mode {
    let Some(val) = raw.map(str::trim) else {
        return Mode::Auto;
    };
    if val == "0"
        || val.eq_ignore_ascii_case("off")
        || val.eq_ignore_ascii_case("false")
        || val.eq_ignore_ascii_case("no")
    {
        return Mode::Off;
    }
    if val == "1" {
        return Mode::Both;
    }
    if val.eq_ignore_ascii_case("native") {
        return Mode::Native;
    }
    Mode::Auto
}

/// `CLANCY_DUALSENSE`, named before the DualShock 4 was read and kept for
/// both: 0 disables HID, 1 combines it with host pads, native prefers
/// reporting HID pads exclusively. Auto allows HID beside idle host pads
/// and defers to nearby host button and trigger changes. Auto and Both skip
/// HID when SDL reports a PlayStation pad. Native keeps SDL as a fallback
/// until a HID pad reports.
pub(super) fn mode() -> Mode {
    static MODE: std::sync::LazyLock<Mode> = std::sync::LazyLock::new(|| {
        parse_dualsense_mode(std::env::var("CLANCY_DUALSENSE").ok().as_deref())
    });
    *MODE
}

/// Whether a PlayStation pad (DualSense, DualSense Edge or DualShock 4) is
/// connected, read from the HID device paths alone, without opening one:
/// the runner draws PlayStation prompts at the start when it is (unless
/// `CLANCY_PROMPTS=xbox`).
/// None with `CLANCY_DUALSENSE=0`, which reads no PlayStation pad.
pub(super) fn present() -> bool {
    mode() != Mode::Off && hid_paths().iter().any(|path| in_path(&String::from_utf16_lossy(path)).is_some())
}

/// The same for a DualSense or DualSense Edge: the pads with haptics and a
/// speaker.
pub(super) fn dualsense_present() -> bool {
    mode() != Mode::Off && hid_paths().iter().any(|path| in_path(&String::from_utf16_lossy(path)) == Some(Sony::DualSense))
}

/// The PlayStation pad a HID device path names by its vendor and product
/// id: `vid_054c&pid_0ce6` on USB, `vid&0002054c_pid&0ce6` on Bluetooth.
pub(super) fn in_path(path: &str) -> Option<Sony> {
    let (vendor, product) = ids_in(path)?;
    Sony::of(vendor, product)
}

/// The vendor and product id in such a path.
fn ids_in(path: &str) -> Option<(u16, u16)> {
    let path = path.to_ascii_lowercase();
    let hex = |key: &str| -> Option<u16> {
        let at = path.find(key)? + key.len();
        u16::from_str_radix(path.get(at..at + 4)?, 16).ok()
    };
    let vendor = hex("vid_").or_else(|| hex("vid&0002"))?;
    let product = hex("pid_").or_else(|| hex("pid&"))?;
    Some((vendor, product))
}

/// In Both mode retain HID slot assignments unless claimed by XInput.
#[cfg(test)]
fn slots(
    mut xinput: [Option<PadState>; super::pad::PADS],
    assigned: &mut [Option<u64>; super::pad::PADS],
    hid: impl FnOnce() -> Vec<(u64, PadState)>,
) -> [Option<PadState>; super::pad::PADS] {
    let pads = hid();
    for (slot, owner) in xinput.iter_mut().zip(assigned.iter_mut()) {
        if slot.is_none()
            && let Some((_, state)) = pads.iter().find(|(id, _)| Some(*id) == *owner)
        {
            *slot = Some(*state);
        } else {
            *owner = None;
        }
    }
    for (id, state) in pads {
        if assigned.contains(&Some(id)) {
            continue;
        }
        let Some(slot) = xinput.iter().position(Option::is_none) else {
            break;
        };
        xinput[slot] = Some(state);
        assigned[slot] = Some(id);
    }
    xinput
}

mod host {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SetupDiCreateDeviceInfoList,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
        SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW, SetupDiGetDevicePropertyW,
        SetupDiOpenDeviceInterfaceW,
    };
    use windows_sys::Win32::Devices::Properties::{DEVPKEY_Device_ContainerId, DEVPROP_TYPE_GUID};
    use windows_sys::Win32::Devices::HumanInterfaceDevice::{
        HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData,
        HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid, HidD_GetPreparsedData,
        HidD_GetSerialNumberString, HidP_GetCaps,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::IO::{
        CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
    };
    use windows_sys::Win32::System::Threading::CreateEventW;

    use super::super::endpoint::Container;
    use super::super::{Motors, haptics, speaker};
    use super::{
        CONNECTED_NOW, DONGLE, PadState, RELEASING, Sony, Triggers, apply_split_click,
        clear_effects, dongle_empty, effect_off, enabled, lightbar, mac, parse, raw_clicks,
        release_report, rumble_report_with_lightbar, serial_mac,
        Output, PadAudio, Told, set_audio, sync_active_hooks, triggers,
    };

    /// How often to look for newly connected pads.
    const SCAN: Duration = Duration::from_secs(2);

    /// A pad in full-report mode sends reports all the time (hundreds a
    /// second); this long without one and we ask it whether it is still
    /// there. Over Bluetooth Windows can keep the device after the pad is
    /// switched off or out of range, and a read then waits for ever.
    const QUIET_MS: u32 = 500;

    /// The longest a reader waits for a rumble report to go out before it
    /// gives up on it and reads on.
    const WRITE_MS: u32 = 100;

    /// How often a DualSense on the cable is told that its haptics are on:
    /// nothing says when another program turned them off.
    const REMIND: Duration = Duration::from_secs(1);

    struct Pad {
        /// This connection's: a pad that reconnects gets a new one.
        id: u64,
        /// The open HID handle (`HANDLE` as `usize`); valid while listed in [`PADS`].
        handle: usize,
        path: Vec<u16>,
        /// The pad's Bluetooth address, the same over USB and Bluetooth:
        /// one pad seen through both is opened once.
        mac: Option<[u8; 6]>,
        bluetooth: bool,
        /// On a cable: the physical device it is, where Windows says.
        container: Option<Container>,
        /// `None` until the first report, and while the pad is silent.
        state: Option<PadState>,
        /// The buttons a touchpad swipe presses or holds (`touchpad::press`), merged
        /// on poll until its expiration so it never sticks if HID reports pause.
        touch_pulse: Option<(u32, Instant)>,
        /// The motor speeds (low, high) the title asked for last; the
        /// reader sends them when they change.
        rumble: Motors,
        /// Set by the reader once it leaves the read loop to send its final
        /// exit release report, so a retry cancel cannot abort that write.
        releasing: bool,
    }

    /// The open pads, in the order they were found.
    static PADS: Mutex<Vec<Pad>> = Mutex::new(Vec::new());
    /// Notified whenever a pad reader finishes releasing and leaves [`PADS`].
    static RELEASED: Condvar = Condvar::new();

    fn lock() -> std::sync::MutexGuard<'static, Vec<Pad>> {
        PADS.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Paths found to be a pad already open over its other transport, with
    /// its address: not opened again on every scan (two feature reports
    /// and a log line each time) while that pad stays open.
    static TWINS: Mutex<Vec<(Vec<u16>, [u8; 6])>> = Mutex::new(Vec::new());

    fn fill_states_at(pads: &[Pad], now: Instant, out: &mut Vec<(u64, PadState)>) {
        out.clear();
        out.extend(pads.iter().filter_map(|pad| {
            let mut state = pad.state?;
            if let Some((buttons, expires)) = pad.touch_pulse
                && now < expires
            {
                super::super::touchpad::press(&mut state, buttons);
            }
            Some((pad.id, state))
        }));
    }

    fn fill_states(pads: &[Pad], out: &mut Vec<(u64, PadState)>) {
        fill_states_at(pads, Instant::now(), out);
    }

    /// Fills `out` with the open pads' latest states and connection ids, oldest
    /// connection first, without the pads that are silent or yet to report;
    /// the first call starts looking for them.
    pub(in super::super) fn pads_into(out: &mut Vec<(u64, PadState)>) {
        static STARTED: LazyLock<()> = LazyLock::new(|| {
            std::thread::spawn(|| {
                while !RELEASING.load(Ordering::Acquire) {
                    scan();
                    std::thread::sleep(SCAN);
                }
            });
        });
        LazyLock::force(&STARTED);
        let pads = lock();
        fill_states(&pads, out)
    }

    /// Asks pad `id` (a connection id from [`pads_into`]) to run its motors at
    /// these speeds; its reader sends them with the next report. A pad that
    /// went away is ignored.
    pub(in super::super) fn rumble(id: u64, request: Motors) {
        if let Some(pad) = lock().iter_mut().find(|pad| pad.id == id) {
            pad.rumble = request;
        }
    }

    /// Stops rumble motors and releases DualSense adaptive triggers (`0x05`) on
    /// every open PlayStation pad before the process exits (#718, #875). Safe
    /// and idempotent when called repeatedly or before the PlayStation HID
    /// backend was ever initialized (does not start the scan thread). Cancels
    /// pending HID reads so each reader writes its release report immediately,
    /// and waits up to 250 ms for the writes to finish.
    pub(in super::super) fn stop_rumble() -> bool {
        RELEASING.store(true, Ordering::Release);
        CONNECTED_NOW.store(false, Ordering::Release);
        sync_active_hooks();
        clear_effects();
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut pads = lock();
        if pads.is_empty() {
            return false;
        }
        let cancel_waiting = |pads: &mut Vec<Pad>| {
            for pad in pads.iter_mut() {
                pad.rumble = Motors::default();
                if !pad.releasing {
                    // SAFETY: `pad.handle` stays open until `read` removes it from `PADS`.
                    unsafe { CancelIoEx(pad.handle as HANDLE, std::ptr::null()) };
                }
            }
        };
        cancel_waiting(&mut pads);
        while !pads.is_empty() {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let step = left.min(Duration::from_millis(50));
            let (guard, wait_result) = RELEASED
                .wait_timeout(pads, step)
                .unwrap_or_else(PoisonError::into_inner);
            pads = guard;
            if wait_result.timed_out() && !pads.is_empty() {
                // Covers a reader that entered `ReadFile` just after the first cancel.
                cancel_waiting(&mut pads);
            }
        }
        true
    }

    /// Removes pad `id` from [`PADS`], updates [`CONNECTED_NOW`], wakes any
    /// waiting [`stop_rumble`] call, and deactivates PS5-only hooks when no
    /// PlayStation pad remains connected.
    pub(super) fn on_pad_disconnected(id: u64) {
        let any_open = {
            let mut pads = lock();
            pads.retain(|pad| pad.id != id);
            note_media_pad(&pads);
            let any = !pads.is_empty();
            CONNECTED_NOW.store(any, Ordering::Release);
            RELEASED.notify_all();
            any
        };
        if !any_open {
            sync_active_hooks();
            // Or the police lights would be on still for the next pad.
            super::set_title_lightbar(super::TitleBar::Never);
            if !enabled() {
                clear_effects();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn insert_test_pad(id: u64, releasing: bool) {
        insert_test_pad_at(id, releasing, "", None);
    }

    /// One at the device path `path`, of the device `container`.
    #[cfg(test)]
    pub(super) fn insert_test_pad_at(id: u64, releasing: bool, path: &str, container: Option<Container>) {
        let mut pads = lock();
        pads.push(Pad {
            id,
            handle: 0,
            path: path.encode_utf16().collect(),
            mac: None,
            bluetooth: over_bluetooth(path),
            container,
            state: None,
            touch_pulse: None,
            rumble: super::super::Feedback::current().motors(0x8000, 0x4000),
            releasing,
        });
        note_media_pad(&pads);
        drop(pads);
        CONNECTED_NOW.store(true, Ordering::Release);
        sync_active_hooks();
    }

    #[cfg(test)]
    #[test]
    fn fill_states_reuses_capacity_and_skips_silent_pads() {
        let state = PadState {
            buttons: 0x4,
            ..Default::default()
        };
        let pad = |id, state, touch_pulse| Pad {
            id,
            handle: 0,
            path: Vec::new(),
            mac: None,
            bluetooth: false,
            container: None,
            state,
            touch_pulse,
            rumble: Motors::default(),
            releasing: false,
        };
        let t0 = Instant::now();
        let pads = [
            pad(1, Some(state), Some((super::UP, t0 + Duration::from_millis(80)))),
            pad(2, None, Some((super::DOWN, t0 + Duration::from_millis(80)))),
        ];
        let mut out = Vec::with_capacity(2);
        out.push((99, PadState::default()));
        let pointer = out.as_ptr();
        let capacity = out.capacity();

        fill_states_at(&pads, t0 + Duration::from_millis(20), &mut out);
        assert_eq!(
            out,
            [(
                1,
                PadState {
                    buttons: 0x4 | super::UP,
                    ..Default::default()
                }
            )]
        );
        assert_eq!(out.capacity(), capacity);
        assert_eq!(out.as_ptr(), pointer);

        // Once expired, the swipe pulse stops merging automatically even without new HID reports.
        fill_states_at(&pads, t0 + Duration::from_millis(80), &mut out);
        assert_eq!(out, [(1, state)]);
    }

    #[cfg(test)]
    #[test]
    fn split_click_override_keeps_create_view_bit_when_both_held() {
        let mut only_touchpad = PadState {
            buttons: super::VIEW,
            ..Default::default()
        };
        apply_split_click(&mut only_touchpad, false);
        assert_eq!(only_touchpad.buttons, super::MENU);

        let mut with_create = PadState {
            buttons: super::VIEW,
            ..Default::default()
        };
        apply_split_click(&mut with_create, true);
        assert_eq!(with_create.buttons, super::VIEW | super::MENU);
    }

    /// Windows sizes each report buffer for its top-level HID collection.
    /// The calibration and pairing reports use the same feature buffer; an
    /// output report is written as long as `output`, 0 when the pad
    /// declares none (then it does not rumble).
    struct Reports {
        input: Vec<u8>,
        feature: Vec<u8>,
        output: usize,
    }

    impl Reports {
        fn for_device(handle: HANDLE) -> Option<Self> {
            let mut data = 0;
            // SAFETY: the device is open and the output is writable.
            if !unsafe { HidD_GetPreparsedData(handle, &mut data) } {
                return None;
            }
            let mut caps = HIDP_CAPS::default();
            // SAFETY: `data` was obtained above and is released after its last use.
            let status = unsafe { HidP_GetCaps(data, &mut caps) };
            unsafe { HidD_FreePreparsedData(data) };
            if status != HIDP_STATUS_SUCCESS
                || caps.InputReportByteLength == 0
                || caps.FeatureReportByteLength == 0
            {
                return None;
            }
            Some(Self {
                input: vec![0; usize::from(caps.InputReportByteLength)],
                feature: vec![0; usize::from(caps.FeatureReportByteLength)],
                output: usize::from(caps.OutputReportByteLength),
            })
        }
    }

    /// Feature report `id` into `buffer` (its first byte), `false` when the
    /// pad did not answer. A round trip to the pad, so over Bluetooth it also
    /// tells whether the pad is still there.
    fn feature(handle: HANDLE, id: u8, buffer: &mut [u8]) -> bool {
        buffer.fill(0);
        buffer[0] = id;
        // SAFETY: the buffer is as long as we say.
        unsafe { HidD_GetFeature(handle, buffer.as_mut_ptr().cast(), buffer.len() as u32) }
    }

    /// Asks for the calibration report: it switches a pad on Bluetooth to
    /// full reports (DualSense 0x31, DualShock 4 0x11), again after it
    /// reconnected; over USB it changes nothing. `false` when the pad did
    /// not answer.
    fn full_reports(handle: HANDLE, pad: Sony, buffer: &mut [u8]) -> bool {
        feature(handle, pad.full_reports_feature(), buffer)
    }

    /// The pad's Bluetooth address, `None` when it does not tell: from its
    /// pairing report, or for a DualShock 4 on Bluetooth (no pairing report
    /// there) from the serial number Windows gives the device.
    fn address(handle: HANDLE, pad: Sony, bluetooth: bool, buffer: &mut [u8]) -> Option<[u8; 6]> {
        if pad == Sony::DualShock4 && bluetooth {
            let mut serial = [0u16; 128];
            // SAFETY: the buffer is as long as we say, in bytes.
            let ok = unsafe {
                HidD_GetSerialNumberString(
                    handle,
                    serial.as_mut_ptr().cast(),
                    size_of_val(&serial) as u32,
                )
            };
            let end = serial.iter().position(|&c| c == 0).unwrap_or(serial.len());
            return ok
                .then(|| serial_mac(&String::from_utf16_lossy(&serial[..end])))
                .flatten();
        }
        feature(handle, pad.pairing_feature(), buffer)
            .then(|| mac(buffer))
            .flatten()
    }

    /// Writes one output report, waiting at most [`WRITE_MS`] for it;
    /// `false` when it did not go out whole (the reader then notices a pad that
    /// went away on its own).
    fn write(handle: HANDLE, event: HANDLE, report: &[u8]) -> bool {
        // SAFETY: plain data; only the event is set.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event;
        let mut put = 0;
        // SAFETY: the report and `overlapped` outlive the write: every way
        // out below waits for it to end first.
        let started = unsafe {
            WriteFile(
                handle,
                report.as_ptr(),
                report.len() as u32,
                std::ptr::null_mut(),
                &mut overlapped,
            )
        };
        // SAFETY: plain query.
        if started == 0 && unsafe { GetLastError() } != ERROR_IO_PENDING {
            return false;
        }
        // SAFETY: the write started above.
        if unsafe { GetOverlappedResultEx(handle, &overlapped, &mut put, WRITE_MS, 0) } != 0 {
            return put as usize >= report.len();
        }
        // SAFETY: cancel the write and wait for it to end, so nothing reads
        // the report once we return.
        unsafe {
            CancelIoEx(handle, &overlapped);
            GetOverlappedResult(handle, &overlapped, &mut put, 1);
        }
        false
    }

    /// The Bluetooth HID service in a device path.
    fn over_bluetooth(path: &str) -> bool {
        path.to_ascii_lowercase().contains("{00001124-")
    }

    /// The open pad that is the one at address `mac`, over either transport.
    fn twin_of(pads: &[Pad], mac: Option<[u8; 6]>) -> Option<usize> {
        pads.iter().position(|pad| mac.is_some() && pad.mac == mac)
    }

    /// Whether a new connection of the pad `open` replaces it: USB does
    /// Bluetooth, or the other way when Bluetooth was asked for.
    fn takes_over(open: &Pad, bluetooth: bool, link: super::Link) -> bool {
        open.bluetooth != bluetooth && bluetooth == (link == super::Link::Bluetooth)
    }

    /// The pad in `pads` whose haptics and speaker go over Bluetooth: none
    /// while a DualSense is on USB, unless Bluetooth was asked for.
    fn media_pad_of(pads: &[Pad], link: super::Link) -> Option<u64> {
        let wired = pads.iter().filter(|pad| is_dualsense(pad)).any(|pad| !pad.bluetooth);
        if link == super::Link::Usb || wired && link == super::Link::Auto {
            return None;
        }
        pads.iter().filter(|pad| is_dualsense(pad)).find(|pad| pad.bluetooth).map(|pad| pad.id)
    }

    fn is_dualsense(pad: &Pad) -> bool {
        super::in_path(&String::from_utf16_lossy(&pad.path)) == Some(Sony::DualSense)
    }

    /// The pad in `pads` whose speaker is used, and the device it is when that
    /// is over the cable: the one whose haptics go over Bluetooth, else the
    /// one on a cable. With two on cables nothing says which of them the player
    /// holds, so it is neither; nor is it one whose device is not known, as its
    /// sound output is not either.
    fn speaker_pad_of(pads: &[Pad], link: super::Link) -> Option<(u64, Option<Container>)> {
        if let Some(id) = media_pad_of(pads, link) {
            return Some((id, None));
        }
        let mut wired = pads.iter().filter(|pad| is_dualsense(pad) && !pad.bluetooth);
        let pad = wired.next().filter(|_| wired.next().is_none())?;
        Some((pad.id, Some(pad.container?)))
    }

    /// The devices that the DualSenses on cables are. One whose device is not
    /// known has no sound output that is known as its.
    fn cabled_of(pads: &[Pad]) -> Vec<Container> {
        pads.iter().filter(|pad| is_dualsense(pad) && !pad.bluetooth).filter_map(|pad| pad.container).collect()
    }

    /// Whether the sound output of the device `output` is that of a DualSense
    /// open on a cable now.
    pub(in super::super) fn on_cable(output: Container) -> bool {
        CABLED.lock().unwrap_or_else(PoisonError::into_inner).contains(&output)
    }

    static CABLED: Mutex<Vec<Container>> = Mutex::new(Vec::new());

    /// Notes who of the pads open now has the haptics and the speaker, and
    /// tells both when it changed: at once, before the pads' lock is let go.
    fn note_media_pad(pads: &[Pad]) {
        static TOLD: Mutex<(Option<(u64, Option<Container>)>, bool)> = Mutex::new((None, false));
        let link = super::link();
        MEDIA_PAD.store(media_pad_of(pads, link).map_or(0, |id| id + 1), Ordering::Release);
        *CABLED.lock().unwrap_or_else(PoisonError::into_inner) = cabled_of(pads);
        let now = (speaker_pad_of(pads, link), pads.iter().any(is_dualsense));
        let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
        if told.0 != now.0 {
            speaker::own(now.0.map(|(id, _)| id), now.0.and_then(|(_, wired)| wired));
        }
        if told.1 != now.1 {
            haptics::dualsense_open(now.1);
        }
        *told = now;
    }

    /// One more than its connection id; 0 for none.
    static MEDIA_PAD: AtomicU64 = AtomicU64::new(0);

    pub(in super::super) fn media_pad() -> Option<u64> {
        MEDIA_PAD.load(Ordering::Acquire).checked_sub(1)
    }

    /// A pad opened a second time, to write its haptics and speaker reports
    /// beside its reader.
    pub(in super::super) struct MediaOut {
        handle: HANDLE,
        event: HANDLE,
        length: usize,
    }

    impl MediaOut {
        /// The bytes of its longest output report.
        pub(in super::super) fn length(&self) -> usize {
            self.length
        }

        /// Sends `report`, as long as Windows wants every one of the pad's.
        pub(in super::super) fn write(&self, report: &[u8]) -> bool {
            let mut whole = report.to_vec();
            whole.resize(self.length.max(report.len()), 0);
            write(self.handle, self.event, &whole)
        }
    }

    impl Drop for MediaOut {
        fn drop(&mut self) {
            // SAFETY: ours, and no write is under way.
            unsafe {
                CloseHandle(self.event);
                CloseHandle(self.handle);
            }
        }
    }

    /// One more than the connection id of the last pad that was sent haptics
    /// and speaker reports over Bluetooth.
    static STREAMED: AtomicU64 = AtomicU64::new(0);

    /// Ends the Bluetooth connection of the pad at `mac` (as its pairing
    /// information has it, last byte first).
    ///
    /// The cable does not end it, and a DualSense that was being sent its
    /// haptics and speaker over Bluetooth goes on waiting for them there: what
    /// the USB endpoint is given is not played until that connection is gone.
    fn hang_up(mac: [u8; 6]) -> bool {
        const DISCONNECT_DEVICE: u32 = 0x41_000c;
        let mut address = [0u8; 8];
        address[..6].copy_from_slice(&mac);
        device_paths(BTHPORT).into_iter().any(|mut path| {
            path.push(0);
            // SAFETY: a terminated path; no security attributes or template.
            let handle = unsafe {
                CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut got = 0;
            // SAFETY: an open device and the eight bytes it reads; closed
            // after its last use.
            unsafe {
                let ok = windows_sys::Win32::System::IO::DeviceIoControl(
                    handle,
                    DISCONNECT_DEVICE,
                    address.as_ptr().cast(),
                    address.len() as u32,
                    std::ptr::null_mut(),
                    0,
                    &mut got,
                    std::ptr::null_mut(),
                );
                CloseHandle(handle);
                ok != 0
            }
        })
    }

    /// Opens the pad `id` for its haptics and speaker.
    pub(in super::super) fn media_out(id: u64) -> Option<MediaOut> {
        let path = lock().iter().find(|pad| pad.id == id)?.path.clone();
        let (handle, reports, ..) = open(&path)?;
        // SAFETY: an unnamed manual-reset event; no security attributes.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            // SAFETY: just opened.
            unsafe { CloseHandle(handle) };
            return None;
        }
        STREAMED.store(id + 1, Ordering::Release);
        Some(MediaOut { handle, event, length: reports.output })
    }

    #[cfg(test)]
    #[test]
    fn usb_takes_over_from_bluetooth_unless_bluetooth_is_asked_for() {
        use super::Link;
        let pad = |mac, bluetooth| Pad {
            id: 0,
            handle: 0,
            path: Vec::new(),
            mac,
            bluetooth,
            container: (!bluetooth).then(|| Container::new(1)).flatten(),
            state: None,
            touch_pulse: None,
            rumble: Motors::default(),
            releasing: false,
        };
        let (ours, other) = (Some([1; 6]), Some([2; 6]));
        let pads = [pad(None, true), pad(other, true), pad(ours, true)];
        assert_eq!(twin_of(&pads, ours), Some(2));
        assert_eq!(twin_of(&pads, Some([3; 6])), None);
        // Pads without an address are never taken for one another.
        assert_eq!(twin_of(&pads, None), None);
        assert!(takes_over(&pad(ours, true), false, Link::Auto));
        assert!(!takes_over(&pad(ours, true), true, Link::Auto));
        assert!(!takes_over(&pad(ours, false), true, Link::Auto));
        assert!(!takes_over(&pad(ours, false), false, Link::Auto));
        // Asked for, Bluetooth takes over from the cable instead.
        assert!(takes_over(&pad(ours, false), true, Link::Bluetooth));
        assert!(!takes_over(&pad(ours, true), false, Link::Bluetooth));
        assert!(!takes_over(&pad(ours, true), true, Link::Bluetooth));
        // The paths of the machine it failed on, as Windows listed them.
        let mut paths = [
            r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#c",
            r"\\?\hid#vid_054c&pid_0ce6&mi_03#a",
        ];
        paths.sort_by_key(|path| over_bluetooth(path));
        assert!(paths[0].contains("mi_03"));
        // Who plays over Bluetooth.
        let on = |id, bluetooth| Pad {
            id,
            path: paths[usize::from(bluetooth)].encode_utf16().collect(),
            ..pad(ours, bluetooth)
        };
        assert_eq!(media_pad_of(&[on(3, true)], Link::Auto), Some(3));
        assert_eq!(media_pad_of(&[on(3, true)], Link::Usb), None);
        assert_eq!(media_pad_of(&[on(3, true), on(4, false)], Link::Auto), None);
        assert_eq!(media_pad_of(&[on(4, false), on(3, true)], Link::Bluetooth), Some(3));
        assert_eq!(media_pad_of(&[on(4, false)], Link::Bluetooth), None);
        // Whose speaker it is: over the cable only the one that is on one.
        let wired = Container::new(1);
        assert_eq!(speaker_pad_of(&[on(3, true)], Link::Auto), Some((3, None)));
        assert_eq!(speaker_pad_of(&[on(3, true), on(4, false)], Link::Auto), Some((4, wired)));
        assert_eq!(speaker_pad_of(&[on(3, true), on(4, false)], Link::Bluetooth), Some((3, None)));
        assert_eq!(speaker_pad_of(&[on(4, false)], Link::Bluetooth), Some((4, wired)));
        assert_eq!(speaker_pad_of(&[on(3, true)], Link::Usb), None);
        assert_eq!(speaker_pad_of(&[on(4, false), on(5, false)], Link::Auto), None);
        // Windows does not say what device it is: no output is known as its.
        let unknown = |id| Pad { container: None, ..on(id, false) };
        assert_eq!(speaker_pad_of(&[unknown(4)], Link::Auto), None);
        let path = |id, path: &str| Pad { path: path.encode_utf16().collect(), ..on(id, false) };
        let (edge, dualshock) = (path(6, r"\\?\hid#vid_054c&pid_0df2&mi_03#b"), path(7, r"\\?\hid#vid_054c&pid_09cc&mi_03#d"));
        assert_eq!(speaker_pad_of(&[dualshock, edge], Link::Auto), Some((6, wired)));
        let dualshock = path(7, r"\\?\hid#vid_054c&pid_09cc&mi_03#d");
        assert_eq!(speaker_pad_of(std::slice::from_ref(&dualshock), Link::Auto), None);
        // Whose outputs the haptics may be played on: the DualSenses' that are
        // on a cable now and known, and nobody's for one that is not known.
        assert_eq!(cabled_of(&[]), []);
        assert_eq!(cabled_of(&[on(3, true), dualshock]), []);
        assert_eq!(cabled_of(&[on(3, true), on(4, false)]), [wired.unwrap()]);
        assert_eq!(cabled_of(&[unknown(4)]), []);
        assert_eq!(cabled_of(&[unknown(4), on(5, false)]), [wired.unwrap()]);
    }

    /// Opens the pads not open yet, each with a reader thread.
    fn scan() {
        if RELEASING.load(Ordering::Acquire) {
            return;
        }
        let mut paths = hid_paths();
        // USB first (or Bluetooth, asked for): a pad there over both is read
        // and written over that one.
        let first = super::link() == super::Link::Bluetooth;
        paths.sort_by_key(|path| over_bluetooth(&String::from_utf16_lossy(path)) != first);
        {
            let pads = lock();
            // A twin whose pad went away is opened again: over USB, say,
            // after the Bluetooth link dropped with the cable still in.
            TWINS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|(path, mac)| {
                    paths.contains(path) && pads.iter().any(|pad| pad.mac == Some(*mac))
                });
        }
        for path in paths {
            if RELEASING.load(Ordering::Acquire) {
                return;
            }
            // Cheap filter before opening anything: Sony's vendor id is in
            // the path, as `vid_054c` (USB) or `vid&0002054c` (Bluetooth).
            let lower = String::from_utf16_lossy(&path).to_ascii_lowercase();
            if !lower.contains("054c") {
                continue;
            }
            if lock().iter().any(|pad| pad.path == path)
                || TWINS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .any(|(twin, _)| *twin == path)
            {
                continue;
            }
            let Some((handle, mut reports, pad, product)) = open(&path) else {
                continue;
            };
            // The Bluetooth HID service in the path; reports longer than USB's
            // 64 bytes are Bluetooth's too.
            let bluetooth = over_bluetooth(&lower) || reports.input.len() > 64;
            let link = Connection {
                pad,
                dongle: product == DONGLE,
                bluetooth,
                took_over: false,
            };
            let name = pad.name();
            // A paired pad that is switched off can still be listed over
            // Bluetooth, and the DualShock 4 adapter without a pad: it does
            // not answer.
            if !full_reports(handle, pad, &mut reports.feature) {
                passed_by(&path, &format!("a {name} that does not answer (switched off, or out of reach)"));
                // SAFETY: just opened, nothing else has it.
                unsafe { CloseHandle(handle) };
                continue;
            }
            let mac = address(handle, pad, bluetooth, &mut reports.feature);
            let container = if bluetooth { None } else { container_of(&path) };
            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            let raw = handle as usize;
            // The cable replaced a connection that was playing over Bluetooth.
            let mut left_streaming = false;
            let mut took_over = false;
            let id = {
                let mut pads = lock();
                if RELEASING.load(Ordering::Acquire) {
                    None
                } else {
                    let twin = twin_of(&pads, mac);
                    // The cable came after Bluetooth: USB takes over, from the
                    // state the pad had so that the title sees no gap. Its
                    // reader ends once it finds itself unlisted.
                    let before = twin.filter(|&at| takes_over(&pads[at], bluetooth, super::link())).map(|at| {
                        // SAFETY: the handle stays open while the pad is listed,
                        // and the lock is held.
                        unsafe { CancelIoEx(pads[at].handle as HANDLE, std::ptr::null()) };
                        pads.remove(at)
                    });
                    if let Some(before) = &before {
                        took_over = true;
                        left_streaming = !bluetooth && STREAMED.load(Ordering::Acquire) == before.id + 1;
                        tracing::info!(pad = name, bluetooth, "PlayStation pad: taken over by its other connection");
                    }
                    (twin.is_none() || before.is_some()).then(|| {
                        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                        pads.push(Pad {
                            id,
                            handle: raw,
                            path: path.clone(),
                            mac,
                            bluetooth,
                            container,
                            state: before.as_ref().and_then(|pad| pad.state),
                            touch_pulse: None,
                            rumble: before.map_or_else(Motors::default, |pad| pad.rumble),
                            releasing: false,
                        });
                        note_media_pad(&pads);
                        id
                    })
                }
            };
            let Some(id) = id else {
                if !RELEASING.load(Ordering::Acquire) {
                    tracing::info!(path = %lower, pad = name, bluetooth, "PlayStation pad already open over the other transport");
                    if let Some(mac) = mac {
                        TWINS
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((path, mac));
                    }
                }
                // SAFETY: just opened, nothing else has it.
                unsafe { CloseHandle(handle) };
                continue;
            };
            tracing::info!(path = %lower, pad = name, bluetooth, "PlayStation pad connected");
            if pad == Sony::DualSense && !bluetooth && container.is_none() {
                tracing::warn!("PlayStation pad: Windows does not say which sound output is this controller's; it gets plain rumble instead of haptics, its speaker stays off, and headphones in it are not noticed");
            }
            // Before its reader: what that sends the pad first (the speaker's
            // path) is for the connection that stays.
            if let Some(mac) = mac.filter(|_| left_streaming) {
                let ended = hang_up(mac);
                tracing::info!(ended, "PlayStation pad: its Bluetooth connection ended, so that it plays over the cable (Controller connection: Bluetooth keeps it, and only charges)");
                if ended {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }
            }
            let was_connected = CONNECTED_NOW.swap(true, Ordering::AcqRel);
            sync_active_hooks();
            if pad == Sony::DualSense {
                haptics::on_dualsense_connected();
            }
            if !was_connected && enabled() {
                tracing::info!(
                    "PlayStation pad active: DualSense adaptive triggers, light bar, R2 notch, and PS5 rumble curve enabled"
                );
            }
            if let Err(error) = std::thread::Builder::new()
                .name("PlayStation pad reader".into())
                .spawn(move || read(raw as HANDLE, id, Connection { took_over, ..link }, reports))
            {
                on_pad_disconnected(id);
                // SAFETY: just opened, and no reader has it.
                unsafe { CloseHandle(handle) };
                tracing::warn!(%error, "could not start a PlayStation pad reader");
            }
        }
        // If a paired-but-asleep Bluetooth pad was listed at startup without
        // answering, keep `CONNECTED_NOW` synced to actually open pads so Xbox
        // controllers keep their stock rumble curve while no PS pad is awake.
        let any_open = !lock().is_empty();
        if CONNECTED_NOW.swap(any_open, Ordering::AcqRel) != any_open {
            sync_active_hooks();
        }
    }

    /// What a reader needs to know about its pad.
    #[derive(Clone, Copy)]
    struct Connection {
        pad: Sony,
        /// The DualShock 4 adapter, which reports while no pad is paired.
        dongle: bool,
        bluetooth: bool,
        /// The same pad was read over its other connection until now, whose
        /// reader leaves what it told the pad to this one.
        took_over: bool,
    }

    /// Reads reports until the pad goes away, then forgets it. Between
    /// reports it sends the pad the motor speeds the title asked for, when
    /// they changed: here rather than on the title's thread, which a write
    /// to a pad that went quiet would hold up.
    fn read(handle: HANDLE, id: u64, link: Connection, mut reports: Reports) {
        let Connection {
            pad: kind,
            dongle,
            bluetooth,
            took_over,
        } = link;
        // Sets the state (and optional touchpad pulse update), returning the
        // motor speeds the title wants.
        let set = |state: Option<PadState>, pulse: Option<Option<(u32, Instant)>>| {
            lock().iter_mut().find(|pad| pad.id == id).map(|pad| {
                pad.state = state;
                if let Some(pulse) = pulse {
                    pad.touch_pulse = pulse;
                }
                pad.rumble
            })
        };
        let mut touchpad = super::super::touchpad::TouchpadTracker::new();
        let mut gyro = crate::sony_gyro::Gyro::new();
        // SAFETY: unnamed manual-reset events; no security attributes.
        let (event, wrote) = unsafe {
            (
                CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()),
                CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()),
            )
        };
        let mut request = Motors::default();
        // The player lights this reader set: `None` while they are the normal
        // ones. A pad that connects with the stars chosen is set either way,
        // so nothing an earlier run left stays.
        let stars_since = Instant::now();
        let player = (kind == Sony::DualSense
            && super::super::options::chosen(super::ControllerOption::WantedStars) == Some(1.0))
        .then_some(super::player_lights::UNKNOWN);
        let speaker_left = if took_over && kind == Sony::DualSense { speaker::Audio::Speaker } else { speaker::Audio::Untouched };
        let mut told = Told::new(Output {
            // A new connection's motors are still.
            motors: (0, 0),
            // A pad keeps the last trigger effect it was sent (a run that
            // ended, or crashed, with one set leaves it stiff); as if one were
            // set, so the first report releases both triggers.
            triggers: Triggers { left: [0xFF; 11], right: [0xFF; 11] },
            lightbar: None,
            // As if the mute light were lit: a run that crashed may have left
            // it. The same for the speaker, by the pad's other connection.
            audio: PadAudio::new(speaker_left, false, speaker::mute_button().then_some(true)),
            player,
        });
        // Held as it connects is no press.
        let mut mute_was_held = true;
        let mut write_failed = false;
        // Whether the haptics carry this pad's motors.
        let mut carrying = false;
        let mut written = Instant::now();
        // Clear any leftover adaptive-trigger resistance from a previous
        // session before the title sets new effects (#1285).
        let nothing = PadAudio::new(speaker::Audio::Untouched, false, None);
        release_adaptive_triggers(handle, wrote, kind, bluetooth, reports.output, nothing);
        let listed = || lock().iter().any(|pad| pad.id == id);
        let why = 'pad: loop {
            if !listed() {
                break 'pad "now read over its other connection";
            }
            if RELEASING.load(Ordering::Acquire) {
                break 'pad "exiting";
            }
            if event.is_null() {
                break 'pad "no event";
            }
            let asked = request.speeds();
            // While this pad plays the haptics its motor bytes are not felt:
            // the haptics carry the motors.
            let carried = kind == Sony::DualSense
                && haptics::playing()
                && if bluetooth { media_pad() == Some(id) } else { media_pad().is_none() };
            if carried || carrying {
                haptics::rumble::ask(if carried { haptics::usb::before_strength(asked) } else { (0, 0) });
            }
            carrying = carried;
            // Haptics Boost, the same over USB and Bluetooth.
            let wanted = if carried { (0, 0) } else { super::motor_speeds(kind, asked, haptics::usb::boost()) };
            let usb_haptics = carried && !bluetooth;
            let player = if kind != Sony::DualSense {
                None
            } else {
                super::wanted_player_lights(stars_since.elapsed())
            };
            let muted = speaker::muted() && speaker::owned_by(id);
            let next = Output {
                motors: wanted,
                triggers: triggers(),
                // A colour nothing sets any more does not stay.
                lightbar: lightbar().or(told.pad.lightbar.and(Some(super::LIGHTBAR_DEFAULT))),
                audio: PadAudio::new(
                    speaker::audio(id, told.pad.audio.speaker, false),
                    carried,
                    speaker::mute_light(told.pad.audio.mute_light, muted),
                ),
                player,
            };
            if told.due(&next, Instant::now()) && reports.output > 0 && !wrote.is_null() {
                let went = write(handle, wrote, &told.report(kind, bluetooth, reports.output, &next));
                written = Instant::now();
                told.sent(next, went, written);
                if !went && !write_failed && !RELEASING.load(Ordering::Acquire) {
                    write_failed = true;
                    tracing::info!(
                        pad = kind.name(),
                        bluetooth,
                        "a PlayStation pad output report did not go out; it is sent again until one does"
                    );
                }
            } else if usb_haptics
                && written.elapsed() >= REMIND
                && super::super::Feedback::current().enabled()
                && reports.output > 0
                && !wrote.is_null()
            {
                write(handle, wrote, &super::audio_haptics_report(reports.output, told.tried.motors));
                written = Instant::now();
            }
            // Each turn, not only with a report: another pad may have had the
            // speaker in between.
            speaker::path_set(id, told.speaker_on);
            if RELEASING.load(Ordering::Acquire) {
                break 'pad "exiting";
            }
            // SAFETY: plain data; only the event is set.
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = event;
            let mut got = 0;
            // SAFETY: the buffer and `overlapped` outlive the read: every way
            // out below waits for it to end first.
            let started = unsafe {
                ReadFile(
                    handle,
                    reports.input.as_mut_ptr(),
                    reports.input.len() as u32,
                    std::ptr::null_mut(),
                    &mut overlapped,
                )
            };
            // SAFETY: plain query.
            if started == 0 && unsafe { GetLastError() } != ERROR_IO_PENDING {
                break 'pad if RELEASING.load(Ordering::Acquire) {
                    "exiting"
                } else {
                    "read failed"
                };
            }
            loop {
                // SAFETY: the read started above.
                let done =
                    unsafe { GetOverlappedResultEx(handle, &overlapped, &mut got, QUIET_MS, 0) };
                if done != 0 {
                    if got == 0 {
                        break 'pad "read nothing";
                    }
                    break;
                }
                // SAFETY: plain query.
                if unsafe { GetLastError() } != WAIT_TIMEOUT {
                    break 'pad if RELEASING.load(Ordering::Acquire) {
                        "exiting"
                    } else {
                        "read failed"
                    };
                }
                if RELEASING.load(Ordering::Acquire) {
                    // SAFETY: cancel the read and wait for it to end before leaving.
                    unsafe {
                        CancelIoEx(handle, &overlapped);
                        GetOverlappedResult(handle, &overlapped, &mut got, 1);
                    }
                    break 'pad "exiting";
                }
                // Silent: whatever was held is not held any more, and the
                // pad may be gone without the read failing.
                touchpad.reset();
                set(None, Some(None));
                if !full_reports(handle, kind, &mut reports.feature) {
                    // SAFETY: cancel the read and wait for it to end, so
                    // nothing writes into the input buffer once we return.
                    unsafe {
                        CancelIoEx(handle, &overlapped);
                        GetOverlappedResult(handle, &overlapped, &mut got, 1);
                    }
                    break 'pad "not answering";
                }
            }
            let report = &reports.input[..got as usize];
            let touchpad_mode = super::super::touchpad::mode();
            if let Some(plugged) = super::headphones(kind, report, bluetooth) {
                speaker::headphones(id, plugged);
            }
            if let Some(held) = super::mute_held(kind, report, bluetooth) {
                if held && !mute_was_held && speaker::available() && speaker::owned_by(id) {
                    speaker::mute_pressed();
                }
                mute_was_held = held;
            }
            // The adapter without a pad: nothing held, and no pad listed.
            let mut pulse_update: Option<Option<(u32, Instant)>> = None;
            let state = if dongle && dongle_empty(report) {
                touchpad.reset();
                pulse_update = Some(None);
                Some(None)
            } else {
                parse(kind, report, bluetooth).map(|mut state| {
                    let gestures = touchpad_mode != super::super::touchpad::TouchpadMode::Off;
                    let packets = if gestures {
                        super::super::touchpad::parse_report(kind, report, bluetooth)
                    } else {
                        Default::default()
                    };
                    let (create_held, click_held) = raw_clicks(kind, report, bluetooth);
                    let now = Instant::now();
                    if gestures {
                        let out = touchpad.update_with(
                            touchpad_mode,
                            &packets,
                            click_held,
                            crate::menumouse::map_open(),
                            false, // Clancy: no F1 settings overlay
                            now,
                            || !crate::held_out() && super::super::seat::now().gameplay,
                        );
                        if out.click_as_menu {
                            apply_split_click(&mut state, create_held && super::create_is_select());
                        }
                        crate::menumouse::touch_map(out.map_pan, out.map_zoom);
                        if out.clear_pulse {
                            pulse_update = Some(None);
                        }
                        if out.held_buttons != 0 {
                            pulse_update = Some(Some((out.held_buttons, now + super::super::touchpad::HOLD_DURATION)));
                        }
                        if out.pulse_buttons != 0 {
                            pulse_update = Some(Some((
                                out.pulse_buttons,
                                now + super::super::touchpad::PULSE_DURATION,
                            )));
                        }
                    }
                    Some(state)
                })
            };
            // (Asked for once, when the player wants it: its answer comes from the pad.)
            let gain = crate::options::chosen(crate::options::ControllerOption::SonyGyroAim).unwrap_or(0.0);
            crate::sdl::gyro::note(crate::sdl::gyro::SONY, gain != 0.0);
            match state.flatten() {
                Some(state) if gain != 0.0 => {
                    if gyro.is_new() {
                        let said = full_reports(handle, kind, &mut reports.feature);
                        gyro.calibrate(if said { &reports.feature } else { &[] });
                    }
                    gyro.read(kind, report, bluetooth, state.left_trigger, gain);
                }
                _ => gyro.off(),
            }
            if let Some(state) = state
                && let Some(asked) = set(state, pulse_update)
            {
                request = asked;
            }
        };
        let parting = PadAudio::new(
            speaker::audio(id, told.pad.audio.speaker, true),
            false,
            speaker::mute_light(told.pad.audio.mute_light, false),
        );
        if RELEASING.load(Ordering::Acquire) {
            if let Some(pad) = lock().iter_mut().find(|pad| pad.id == id) {
                pad.releasing = true;
            }
            if reports.output > 0 && !wrote.is_null() {
                let mut report =
                    release_report(kind, bluetooth, reports.output, told.pad.lightbar.is_some());
                set_audio(kind, bluetooth, &mut report, parting);
                // The game closes: the normal lights.
                if let Some(lights) = super::player_lights_in_report(None, told.pad.player, told.pad.lightbar.is_some()) {
                    super::set_player_lights(kind, bluetooth, &mut report, lights);
                }
                // Once more if it did not go out: nothing else ends the
                // speaker, the motors and the triggers after this.
                let _ = write(handle, wrote, &report) || write(handle, wrote, &report);
            }
        }
        tracing::info!(
            why,
            pad = kind.name(),
            bluetooth,
            "PlayStation pad disconnected"
        );
        if carrying {
            haptics::rumble::ask((0, 0));
        }
        // Release adaptive triggers before closing the HID handle so resistance
        // does not stick until the pad is power-cycled (#1285).
        // The speaker's path and the mute light with them.
        // Not when USB took over: its reader has set them since.
        if listed() {
            release_adaptive_triggers(handle, wrote, kind, bluetooth, reports.output, parting);
        }
        on_pad_disconnected(id);
        // SAFETY: ours, and nothing uses them any more.
        unsafe {
            for event in [event, wrote] {
                if !event.is_null() {
                    CloseHandle(event);
                }
            }
            CloseHandle(handle);
        }
    }

    /// Writes DualSense `effect_off` (mode `0x05`) on both triggers, and
    /// `audio`. No-op for
    /// DualShock 4 or when output reports / write event are unavailable.
    fn release_adaptive_triggers(
        handle: HANDLE,
        wrote: HANDLE,
        kind: Sony,
        bluetooth: bool,
        output_len: usize,
        audio: PadAudio,
    ) {
        if kind != Sony::DualSense || output_len == 0 || wrote.is_null() {
            return;
        }
        let off = Triggers {
            left: effect_off(),
            right: effect_off(),
        };
        let mut report = rumble_report_with_lightbar(kind, bluetooth, output_len, 0, 0, off, None);
        set_audio(kind, bluetooth, &mut report, audio);
        if !write(handle, wrote, &report) {
            tracing::debug!(
                pad = kind.name(),
                bluetooth,
                "DualSense adaptive-trigger release report did not go out"
            );
        }
    }

    /// The devices of Sony's that were passed by, and why, each of which is said once: they are looked at every two seconds.
    static PASSED: Mutex<Vec<(Vec<u16>, String)>> = Mutex::new(Vec::new());

    /// Whether that is news.
    fn passed_by(path: &[u16], why: &str) -> bool {
        let mut passed = PASSED.lock().unwrap_or_else(PoisonError::into_inner);
        let news = passed.len() < 32 && !passed.iter().any(|(at, said)| at == path && said == why);
        if news {
            passed.push((path.to_vec(), why.to_owned()));
            tracing::info!(path = %String::from_utf16_lossy(path), "PlayStation pad: Windows lists a device of Sony's that is not used: {why}");
        }
        news
    }

    #[cfg(test)]
    #[test]
    fn a_device_that_is_passed_by_is_named_once_for_each_reason() {
        let path: Vec<u16> = "a device of the test".encode_utf16().collect();
        assert!(passed_by(&path, "one"));
        assert!(!passed_by(&path, "one"));
        assert!(passed_by(&path, "another"));
    }

    /// The pad at `path` opened for reading and writing, which pad it is and
    /// its product id; `None` when it is something
    /// else or cannot be opened.
    fn open(path: &[u16]) -> Option<(HANDLE, Reports, Sony, u16)> {
        let mut name = path.to_vec();
        name.push(0);
        // SAFETY: a terminated path; no security attributes or template.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            // SAFETY: plain query.
            let code = unsafe { GetLastError() };
            passed_by(path, &format!("it could not be opened (Windows error {code})"));
            return None;
        }
        let mut attributes = HIDD_ATTRIBUTES {
            Size: size_of::<HIDD_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        // SAFETY: an open device and room for its attributes.
        let ours = unsafe { HidD_GetAttributes(handle, &mut attributes) }
            .then(|| Sony::of(attributes.VendorID, attributes.ProductID))
            .flatten();
        if let Some(pad) = ours
            && let Some(reports) = Reports::for_device(handle)
        {
            return Some((handle, reports, pad, attributes.ProductID));
        }
        if let Some(pad) = ours {
            passed_by(path, &format!("a {} whose reports Windows does not describe", pad.name()));
        }
        // SAFETY: just opened.
        unsafe { CloseHandle(handle) };
        None
    }

    /// The device paths of the HID devices present, without terminators
    /// (also [`super::super::generic`]'s scan).
    pub(in super::super) fn hid_paths() -> Vec<Vec<u16>> {
        // SAFETY: a plain query.
        let guid = unsafe {
            let mut guid = std::mem::zeroed();
            HidD_GetHidGuid(&mut guid);
            guid
        };
        device_paths(guid)
    }

    /// `GUID_BTHPORT_DEVICE_INTERFACE`.
    const BTHPORT: windows_sys::core::GUID =
        windows_sys::core::GUID::from_u128(0x0850302a_b344_4fda_9be9_90576b8d46f0);

    /// The Bluetooth adapter in use: its device path, and what its driver says
    /// of it (`IOCTL_BTH_GET_LOCAL_INFO`'s `BTH_LOCAL_RADIO_INFO`).
    pub(in super::super) fn bluetooth_radio() -> Option<(String, Vec<u8>)> {
        const GET_LOCAL_INFO: u32 = 0x41_0000;
        device_paths(BTHPORT).into_iter().find_map(|mut path| {
            let name = String::from_utf16_lossy(&path);
            path.push(0);
            // SAFETY: a terminated path; no security attributes or template.
            let handle = unsafe {
                CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut info = vec![0u8; 512];
            let mut got = 0;
            // SAFETY: an open device and a buffer as long as we say; closed
            // after its last use.
            let ok = unsafe {
                let ok = windows_sys::Win32::System::IO::DeviceIoControl(
                    handle,
                    GET_LOCAL_INFO,
                    std::ptr::null(),
                    0,
                    info.as_mut_ptr().cast(),
                    info.len() as u32,
                    &mut got,
                    std::ptr::null_mut(),
                );
                CloseHandle(handle);
                ok
            };
            info.truncate(if ok != 0 { got as usize } else { 0 });
            Some((name, info))
        })
    }

    /// The physical device that the one at the interface `path` is a part of,
    /// where Windows says.
    fn container_of(path: &[u16]) -> Option<Container> {
        let path: Vec<u16> = path.iter().copied().chain([0]).collect();
        let mut id = windows::core::GUID::zeroed();
        let mut kind = 0;
        // SAFETY: a terminated path, and queries into structures of ours of the
        // sizes given; the list is destroyed before returning.
        let told = unsafe {
            let set = SetupDiCreateDeviceInfoList(std::ptr::null(), std::ptr::null_mut());
            if set == INVALID_HANDLE_VALUE as isize {
                return None;
            }
            let mut interface =
                SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..std::mem::zeroed() };
            let mut device = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..std::mem::zeroed() };
            // The list is empty until the interface's device is put in it.
            let told = SetupDiOpenDeviceInterfaceW(set, path.as_ptr(), 0, &mut interface) != 0
                && SetupDiEnumDeviceInfo(set, 0, &mut device) != 0
                && SetupDiGetDevicePropertyW(
                    set,
                    &device,
                    &DEVPKEY_Device_ContainerId,
                    &mut kind,
                    (&raw mut id).cast(),
                    size_of_val(&id) as u32,
                    std::ptr::null_mut(),
                    0,
                ) != 0;
            SetupDiDestroyDeviceInfoList(set);
            told
        };
        if told && kind == DEVPROP_TYPE_GUID { Container::new(id.to_u128()) } else { None }
    }

    /// The device paths of the devices present with the interface `guid`.
    fn device_paths(guid: windows_sys::core::GUID) -> Vec<Vec<u16>> {
        let mut paths = Vec::new();
        // SAFETY: plain queries into buffers we own; the list is destroyed
        // before returning.
        unsafe {
            let set = SetupDiGetClassDevsW(
                &guid,
                std::ptr::null(),
                std::ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if set == INVALID_HANDLE_VALUE as isize {
                return paths;
            }
            for index in 0.. {
                let mut interface = SP_DEVICE_INTERFACE_DATA {
                    cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                    ..std::mem::zeroed()
                };
                if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &guid, index, &mut interface)
                    == 0
                {
                    break;
                }
                let mut size = 0;
                SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &interface,
                    std::ptr::null_mut(),
                    0,
                    &mut size,
                    std::ptr::null_mut(),
                );
                if size == 0 {
                    continue;
                }
                // u64s keep the detail's alignment.
                let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
                let detail = buffer
                    .as_mut_ptr()
                    .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
                (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &interface,
                    detail,
                    size,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) == 0
                {
                    continue;
                }
                let start = std::ptr::addr_of!((*detail).DevicePath).cast::<u16>();
                let room = (size as usize
                    - std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath))
                    / 2;
                let wide = std::slice::from_raw_parts(start, room);
                let end = wide.iter().position(|&c| c == 0).unwrap_or(room);
                paths.push(wide[..end].to_vec());
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        paths
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_touchpad_plays_a_triggers_vibration_where_that_is() {
        use super::super::ps5_trigger::{Trigger, encode};
        use super::{effect_off, vibration_at, zone_effect};
        let vibration = encode(Trigger::Vibration { position: 4, amplitude: 5, frequency: 57 }).unwrap();
        let resistance = encode(Trigger::Feedback { position: 4, strength: 8 }).unwrap();
        let plays = clancy_native_grips::TriggerVibration { frequency: 57, amplitude: 5 };
        assert_eq!([0.39, 0.4, 1.0].map(|at| vibration_at(vibration, at)), [None, Some(plays), Some(plays)]);
        assert_eq!([resistance, effect_off(), zone_effect(0x26, 7, 0)].map(|e| vibration_at(e, 0.7)), [None; 3]);
        assert_eq!(vibration_at(zone_effect(0x26, 7, 57), 0.0), None);
    }

    #[test]
    fn a_playstation_pad_is_found_by_its_device_path() {
        use super::{Sony, in_path};
        let usb = r"\\?\HID#VID_054C&PID_0CE6&MI_03#8&1a2b3c&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let bluetooth = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#9&2b3c4d&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let edge = r"\\?\HID#VID_054C&PID_0DF2#7&aa&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let ds4 = r"\\?\HID#VID_054C&PID_09CC#7&bb&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let xbox = r"\\?\HID#VID_045E&PID_0B13&IG_00#7&cc&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let sony_other = r"\\?\HID#VID_054C&PID_1234#7&dd&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(in_path(usb), Some(Sony::DualSense));
        assert_eq!(in_path(bluetooth), Some(Sony::DualSense));
        assert_eq!(in_path(edge), Some(Sony::DualSense));
        assert_eq!(in_path(ds4), Some(Sony::DualShock4));
        assert_eq!(in_path(xbox), None);
        assert_eq!(in_path(sony_other), None);
        // Sony headphones share the vendor id: not a pad.
        let headphones = r"\\?\hid#{0000111e-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0d58#a&2&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(in_path(headphones), None);
        assert_eq!(in_path("no ids here"), None);
    }

    use super::*;

    #[test]
    fn automatic_input_prefers_the_remapper_in_any_slot_and_falls_back_to_hid() {
        let physical = PadState {
            buttons: A,
            ..PadState::default()
        };
        let remapped = PadState {
            buttons: Y,
            ..PadState::default()
        };
        let mut auto = super::super::joined::AutoHid::default();
        let none = [None; super::super::pad::PADS];
        let xinput = [None, None, Some(remapped), None];
        let mut read = |host, id| {
            let mut reports = Vec::new();
            auto.sample(Mode::Auto, &host, 0, &mut reports, |out| out.push((id, physical)));
            super::super::joined::joined_input(Mode::Auto, &host, Some(reports[0].1))
        };
        assert_eq!(read(none, 1), physical);
        for _ in 0..4 {
            assert_eq!(read(xinput, 2), remapped);
        }
        assert_eq!(read(none, 2), physical);
    }

    #[test]
    fn a_surviving_hid_pad_keeps_its_slot_through_disconnect_and_reconnect() {
        let a = PadState {
            buttons: A,
            ..PadState::default()
        };
        let b = PadState {
            buttons: B,
            ..PadState::default()
        };
        let x = PadState {
            buttons: X,
            ..PadState::default()
        };
        let xinput = [None, Some(x), None, None];
        let mut assigned = [None; super::super::pad::PADS];
        assert_eq!(
            slots(xinput, &mut assigned, || vec![(7, a), (8, b)]),
            [Some(a), Some(x), Some(b), None]
        );
        assert_eq!(
            slots(xinput, &mut assigned, || vec![(8, b)]),
            [None, Some(x), Some(b), None]
        );
        assert_eq!(
            slots(xinput, &mut assigned, || vec![(8, b), (9, a)]),
            [Some(a), Some(x), Some(b), None]
        );
    }

    #[test]
    fn the_pairing_report_holds_the_address() {
        let mut pairing = [0u8; 20];
        pairing[0] = 0x09;
        pairing[1..7].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(mac(&pairing), Some([1, 2, 3, 4, 5, 6]));
        // a pad that answered with nothing cannot be told apart
        assert_eq!(mac(&[0x09; 1]), None);
        assert_eq!(mac(&[0x09, 0, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn a_usb_report_reads_as_a_pad() {
        let mut report = [0u8; 64];
        report[0] = 0x01;
        report[1..5].copy_from_slice(&[0, 255, 128, 128]); // left stick: left, down
        report[5] = 255; // L2
        report[8] = 0x20 | 2; // cross, D-pad right
        report[9] = 0x20 | 0x01; // options, L1
        let pad = parse(Sony::DualSense, &report, false).unwrap();
        assert_eq!(pad.buttons, A | RIGHT | MENU | LEFT_SHOULDER);
        assert_eq!(
            (pad.left_x, pad.left_y, pad.left_trigger),
            (-1.0, -1.0, 1.0)
        );
        assert_eq!((pad.right_x, pad.right_y), (0.0, 0.0));
    }

    #[test]
    fn bluetooth_reports_read_one_byte_further_in() {
        let mut report = [0u8; 78];
        report[0] = 0x31;
        report[2..6].copy_from_slice(&[128, 0, 255, 128]); // left up, right right
        report[7] = 255; // R2
        report[9] = 0x80 | 8; // triangle, D-pad centred
        let pad = parse(Sony::DualSense, &report, true).unwrap();
        assert_eq!(pad.buttons, Y);
        assert_eq!(
            (pad.left_y, pad.right_x, pad.right_trigger),
            (1.0, 1.0, 1.0)
        );
        // the same bytes over USB are not a pad report
        assert_eq!(parse(Sony::DualSense, &report, false), None);
    }

    #[test]
    fn the_short_bluetooth_report_reads_too() {
        let mut report = [0u8; 78];
        report[0] = 0x01;
        report[1..5].copy_from_slice(&[128; 4]);
        report[5] = 0x40 | 4; // circle, D-pad down
        report[7] = 0x02; // touchpad click
        report[8] = 128; // L2 halfway
        let pad = parse(Sony::DualSense, &report, true).unwrap();
        assert_eq!(pad.buttons, B | DOWN | VIEW | TOUCHPAD);
        assert!((pad.left_trigger - 0.5).abs() < 0.01);
    }

    #[test]
    fn a_centred_stick_reads_exactly_zero_and_the_ends_reach_one() {
        assert_eq!(stick_axis(128), 0.0);
        assert_eq!((stick_axis(0), stick_axis(255)), (-1.0, 1.0));
        assert_eq!((stick_axis(64), stick_axis(192)), (-0.5, 64.0 / 127.0));
        assert_eq!((stick_axis(127), stick_axis(129)), (-1.0 / 128.0, 1.0 / 127.0));
        // Every byte: inside the range, the exact step from the centre on
        // its side, strictly rising, and of the sign of its side.
        for v in 0..=255u8 {
            let a = stick_axis(v);
            assert!((-1.0..=1.0).contains(&a), "{v}");
            let expected = (f32::from(v) - 128.0) / if v < 128 { 128.0 } else { 127.0 };
            assert_eq!(a, expected, "{v}");
            assert_eq!(a < 0.0, v < 128, "{v}");
            assert_eq!(a > 0.0, v > 128, "{v}");
            if v < 255 {
                assert!(a < stick_axis(v + 1), "{v}");
            }
        }
    }

    #[test]
    fn every_stick_byte_reads_the_same_on_both_sticks_and_transports() {
        // Y is inverted (down on the pad is positive); X is not. Each
        // report form carries the sticks at its own offset.
        for v in 0..=255u8 {
            let a = stick_axis(v);
            let mut usb = vec![0u8; 64];
            usb[0] = 0x01;
            usb[1..5].copy_from_slice(&[v, v, v, v]);
            let mut bt_full = vec![0u8; 78];
            bt_full[0] = 0x31;
            bt_full[2..6].copy_from_slice(&[v, v, v, v]);
            let mut bt_short = vec![0u8; 10];
            bt_short[0] = 0x01;
            bt_short[1..5].copy_from_slice(&[v, v, v, v]);
            let mut ds4_bt = vec![0u8; 547];
            ds4_bt[0] = 0x11;
            ds4_bt[3..7].copy_from_slice(&[v, v, v, v]);
            let pads = [
                parse(Sony::DualSense, &usb, false),
                parse(Sony::DualSense, &bt_full, true),
                parse(Sony::DualSense, &bt_short, true),
                parse(Sony::DualShock4, &usb, false),
                parse(Sony::DualShock4, &bt_short, true),
                parse(Sony::DualShock4, &ds4_bt, true),
            ];
            for pad in pads {
                let pad = pad.unwrap();
                assert_eq!((pad.left_x, pad.right_x), (a, a), "{v}");
                assert_eq!((pad.left_y, pad.right_y), (-a, -a), "{v}");
            }
        }
        // Both sticks independently: left at rest, right at its ends.
        let mut usb = vec![0u8; 64];
        usb[0] = 0x01;
        usb[1..5].copy_from_slice(&[128, 128, 0, 255]);
        let pad = parse(Sony::DualSense, &usb, false).unwrap();
        assert_eq!((pad.left_x, pad.left_y, pad.right_x, pad.right_y), (0.0, 0.0, -1.0, -1.0));
    }

    // Ported from VIscosity's hid.rs tests (commit d8db7a0), adapted to
    // this reader: sticks centre at 128 here, which reads as exactly 0.

    /// A DualSense USB report: sticks, triggers, counter, three button
    /// bytes, the rest zero.
    fn dualsense_usb(sticks: [u8; 4], triggers: [u8; 2], buttons: [u8; 3]) -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0] = 0x01;
        r[1..5].copy_from_slice(&sticks);
        r[5..7].copy_from_slice(&triggers);
        r[8..11].copy_from_slice(&buttons);
        r
    }

    fn at_rest(v: f32) -> bool {
        v == 0.0
    }

    #[test]
    fn a_dualsense_on_usb_reads_as_a_console_pad() {
        // Cross, R1, Options, D-pad down-left; left stick fully up and
        // left, right stick at rest, L2 full.
        let r = dualsense_usb([0, 0, 128, 128], [255, 0], [0x20 | 5, 0x02 | 0x20, 0]);
        let pad = parse(Sony::DualSense, &r, false).unwrap();
        assert_eq!(pad.buttons, A | RIGHT_SHOULDER | MENU | DOWN | LEFT);
        assert_eq!((pad.left_x, pad.left_y), (-1.0, 1.0));
        assert!(at_rest(pad.right_x) && at_rest(pad.right_y));
        assert_eq!((pad.left_trigger, pad.right_trigger), (1.0, 0.0));
    }

    #[test]
    fn a_dualsense_on_bluetooth_reads_in_both_report_forms() {
        // The full report: the USB layout one byte later.
        let usb = dualsense_usb([255, 255, 0, 255], [0, 128], [0x80 | 8, 0x40, 0x02]);
        let mut full = vec![0x31, 0x00];
        full.extend(&usb[1..]);
        full.resize(78, 0);
        let pad = parse(Sony::DualSense, &full, true).unwrap();
        assert_eq!(pad, parse(Sony::DualSense, &usb, false).unwrap());
        assert_eq!(pad.buttons, Y | LEFT_STICK | VIEW | TOUCHPAD);
        assert_eq!(
            (pad.left_x, pad.left_y, pad.right_x, pad.right_y),
            (1.0, -1.0, -1.0, -1.0)
        );
        // The short report before the full ones are asked for: buttons
        // before triggers.
        let short = [0x01, 128, 128, 128, 128, 0x10, 0x01, 0, 0, 255];
        let pad = parse(Sony::DualSense, &short, true).unwrap();
        assert_eq!(pad.buttons, X | UP | LEFT_SHOULDER);
        assert_eq!(pad.right_trigger, 1.0);
    }

    #[test]
    fn the_buttons_no_console_pad_has_are_read_where_they_are() {
        let usb = |third| dualsense_usb([128; 4], [0; 2], [8, 0, third]);
        let read = |third| parse(Sony::DualSense, &usb(third), false).unwrap().buttons;
        assert_eq!([0x01, 0x04, 0x10, 0x20, 0x40, 0x80].map(read), [GUIDE, MISC, PADDLE_L2, PADDLE_R2, PADDLE_L1, PADDLE_R1]);
        let short = [0x01, 128, 128, 128, 128, 8, 0, 0xfd, 0, 0];
        assert_eq!(parse(Sony::DualSense, &short, true).unwrap().buttons, GUIDE, "the rest counts reports");
        assert_eq!(parse(Sony::DualShock4, &short, true).unwrap().buttons, GUIDE);
    }

    #[test]
    fn a_dualshock_4_reads_on_usb_and_bluetooth() {
        let mut usb = vec![0u8; 64];
        usb[0] = 0x01;
        usb[1..5].copy_from_slice(&[128, 128, 255, 0]);
        usb[5] = 0x40 | 2; // circle, D-pad right
        usb[6] = 0x10 | 0x80; // share, R3
        usb[7] = 0x02; // touchpad click
        usb[8] = 0;
        usb[9] = 255;
        let pad = parse(Sony::DualShock4, &usb, false).unwrap();
        assert_eq!(pad.buttons, B | RIGHT | VIEW | TOUCHPAD | CREATE | RIGHT_STICK);
        assert_eq!(
            (pad.right_x, pad.right_y, pad.right_trigger),
            (1.0, 1.0, 1.0)
        );
        assert!(at_rest(pad.left_x) && at_rest(pad.left_y) && pad.left_trigger == 0.0);
        // The same 0x01 report on Bluetooth, before the full ones: the 10
        // bytes the pad sends then.
        assert_eq!(parse(Sony::DualShock4, &usb[..10], true), Some(pad));
        // The full Bluetooth report: two bytes further in.
        let mut bt = vec![0x11, 0xC0, 0x00];
        bt.extend(&usb[1..]);
        bt.resize(547, 0);
        assert_eq!(parse(Sony::DualShock4, &bt, true), Some(pad));
        // Reports that are not input state, or too short.
        assert_eq!(parse(Sony::DualShock4, &[0x05, 0, 0], false), None);
        assert_eq!(parse(Sony::DualShock4, &usb[..9], false), None);
        assert_eq!(parse(Sony::DualSense, &[], false), None);
        // A DualShock 4 report is not a DualSense's, nor the other way.
        assert_eq!(parse(Sony::DualSense, &bt, true), None);
        assert_eq!(parse(Sony::DualShock4, &[0x31; 78], true), None);
    }

    #[test]
    fn the_adapter_without_a_pad_reads_as_no_pad() {
        let mut report = [0u8; 64];
        report[0] = 0x01;
        assert!(!dongle_empty(&report));
        report[31] = 0x04;
        assert!(dongle_empty(&report));
        // only the 64-byte USB report says so
        assert!(!dongle_empty(&report[..32]));
    }

    #[test]
    fn a_bluetooth_serial_number_holds_the_address_last_byte_first() {
        let pairing = Some([0x56, 0x34, 0x12, 0xEF, 0xCD, 0xAB]);
        assert_eq!(serial_mac("abcdef123456"), pairing);
        assert_eq!(serial_mac("AB:CD:EF:12:34:56"), pairing);
        assert_eq!(serial_mac("ab-cd-ef-12-34-56"), pairing);
        assert_eq!(serial_mac("000000000000"), None);
        assert_eq!(serial_mac("abcdef12345"), None);
        assert_eq!(serial_mac("abcdef1234567"), None);
        assert_eq!(serial_mac("Wireless Controller"), None);
        assert_eq!(serial_mac(""), None);
    }

    #[test]
    fn the_crc_is_ieee_crc_32() {
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xCBF4_3926);
    }

    #[test]
    fn rumble_reports_put_the_motors_where_sony_reads_them() {
        let r = rumble_report(Sony::DualSense, false, 48, 0xFF00, 0x8000, Triggers::default());
        assert_eq!(r.len(), 48);
        assert_eq!(&r[..5], &[0x02, 0x03, 0x40, 0x7F, 0xFE]);
        let r = rumble_report(Sony::DualShock4, false, 32, 0x1000, 0x2000, Triggers::default());
        assert_eq!(r.len(), 32);
        assert_eq!(&r[..6], &[0x05, 0x01, 0x00, 0x00, 0x20, 0x10]);
        // Over Bluetooth the CRC ends the 78-byte report however long the
        // write is.
        for pad in [Sony::DualSense, Sony::DualShock4] {
            for length in [78, 547] {
                let r = rumble_report(pad, true, length, 0xFFFF, 0, Triggers::default());
                assert_eq!(r.len(), length);
                let crc = crc32(&[&[0xA2], &r[..74]]);
                assert_eq!(&r[74..78], &crc.to_le_bytes());
                assert!(r[78..].iter().all(|&b| b == 0));
            }
        }
        let r = rumble_report(Sony::DualSense, true, 547, 0xFFFF, 0, Triggers::default());
        assert_eq!(&r[..7], &[0x31, 0x00, 0x10, 0x03, 0x40, 0x00, 0xFF]);
        let r = rumble_report(Sony::DualShock4, true, 547, 0xFFFF, 0, Triggers::default());
        assert_eq!(&r[..8], &[0x11, 0xC0, 0x00, 0x01, 0x00, 0x00, 0x00, 0xFF]);
    }

    #[test]
    fn a_new_speaker_volume_is_sent_over_both_connections() {
        use super::super::{options, speaker::Audio};
        use super::super::options::ControllerOption;
        let sent = super::PadAudio::new(Audio::Speaker, false, None);
        assert_eq!(sent.volume, 0x64);
        let silent = super::PadAudio::new(Audio::Untouched, false, None);
        options::set(ControllerOption::SpeakerVolume, Some(80.0));
        let next = super::PadAudio::new(Audio::Speaker, false, None);
        // No report for it while the speaker does not play.
        let still = super::PadAudio::new(Audio::Untouched, false, None) == silent;
        options::set(ControllerOption::SpeakerVolume, None);
        assert!(next != sent && still);
        for (bluetooth, length, shared) in [(false, 48, 1), (true, 547, 3)] {
            let mut report = rumble_report(Sony::DualSense, bluetooth, length, 0, 0, Triggers::default());
            super::set_audio(Sony::DualSense, bluetooth, &mut report, next);
            assert_eq!((report[shared] & 0x20, report[shared + 5]), (0x20, 80));
            if bluetooth {
                assert_eq!(report[74..78], crc32(&[&[0xA2], &report[..74]]).to_le_bytes());
            }
        }
    }

    #[test]
    fn the_motors_follow_the_strength_alike_over_usb_and_bluetooth() {
        let off = Triggers::default();
        let sent = |pad, bluetooth, (low, high)| {
            let report = rumble_report(pad, bluetooth, if bluetooth { 547 } else { 48 }, low, high, off);
            let at = if bluetooth { 5 } else { 3 };
            (report[at], report[at + 1])
        };
        let speeds = (0x3000, 0xC000);
        let mut before = (0, 0);
        for step in 1..=10 {
            let now = super::motor_speeds(Sony::DualSense, speeds, step as f32 * 0.25);
            let usb = sent(Sony::DualSense, false, now);
            assert_eq!(usb, sent(Sony::DualSense, true, now), "step {step}");
            assert!(usb.0 > before.0 && usb.1 > before.1, "step {step}: {before:?} {usb:?}");
            before = usb;
            if step == 4 {
                assert_eq!(now, speeds, "as without the setting");
            }
            assert_eq!(super::motor_speeds(Sony::DualSense, (0, 0), step as f32 * 0.25), (0, 0));
            assert_eq!(super::motor_speeds(Sony::DualShock4, speeds, step as f32 * 0.25), speeds);
        }
    }

    #[test]
    fn the_haptics_reminder_sets_nothing_but_them() {
        use super::super::speaker::Audio;
        let report = super::audio_haptics_report(48, (0xFFFF, 0x8000));
        // The motors, "Disable audio haptics" clear, the motors' power: no
        // trigger, volume, path, light bar, player light or mute light flag.
        assert_eq!((report.len(), report[0], report[1], report[2]), (48, 0x02, 0x01, 0x40));
        assert_eq!((report[3], report[4]), (127, 255));
        assert!(report[5..].iter().all(|&b| b == 0));
        // What a change of the motors sends then, but for the speaker's part.
        let mut plain = rumble_report(Sony::DualSense, false, 48, 0xFFFF, 0x8000, Triggers::default());
        super::set_audio(Sony::DualSense, false, &mut plain, super::PadAudio { speaker: Audio::Untouched, volume: 0x64, haptics: true, mute_light: None });
        assert_eq!(report, plain);
    }

    #[test]
    fn only_a_dualsense_report_carries_its_audio() {
        use super::super::speaker::Audio;
        let on = super::PadAudio { speaker: Audio::Speaker, volume: 0x64, haptics: true, mute_light: None };
        let off = Triggers::default();
        let mut usb = rumble_report(Sony::DualSense, false, 48, 0xFFFF, 0x8000, off);
        super::set_audio(Sony::DualSense, false, &mut usb, on);
        // Report id, then the shared part: flags (audio haptics left on),
        // volume at 5, path at 7.
        assert_eq!((usb[0], usb[1], usb[6], usb[8]), (0x02, 0x01 | 0xa0, 0x64, 0x38));
        assert_eq!((usb[2], usb[38]), (0xC0, 0x02));
        // The PS5's motor bytes, at full power.
        assert_eq!((usb[3], usb[4], usb[2] & 0x40, usb[37]), (127, 255, 0x40, 0));
        // The same shared part over Bluetooth, the preamp beside it, and the
        // CRC over what is sent.
        let mut report = rumble_report(Sony::DualSense, true, 547, 0xFFFF, 0x8000, off);
        super::set_audio(Sony::DualSense, true, &mut report, on);
        assert_eq!((report[0], report[3], report[8], report[10]), (0x31, 0xa1, 0x64, 0x38));
        assert_eq!((report[4], report[40], report.len()), (0xC0, 0x02, 547));
        assert_eq!(report[74..78], crc32(&[&[0xA2], &report[..74]]).to_le_bytes());
        // Nothing playing: as it was.
        let plain = rumble_report(Sony::DualSense, true, 547, 1, 1, off);
        let mut report = plain.clone();
        super::set_audio(Sony::DualSense, true, &mut report, super::PadAudio { speaker: Audio::Untouched, volume: 0x64, haptics: false, mute_light: None });
        assert_eq!(report, plain);
        for bluetooth in [false, true] {
            let plain = rumble_report(Sony::DualShock4, bluetooth, 78, 1, 1, off);
            let mut report = plain.clone();
            super::set_audio(Sony::DualShock4, bluetooth, &mut report, on);
            assert_eq!(report, plain);
        }
    }

    #[test]
    fn dualsense_reports_carry_trigger_effects() {
        let triggers = Triggers {
            right: [0x06, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            left: [0x03, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
        };
        let r = rumble_report(Sony::DualSense, false, 48, 0, 0, triggers);
        assert_eq!(r[1], 0x03 | 0x04 | 0x08);
        assert_eq!(&r[11..22], &triggers.right);
        assert_eq!(&r[22..33], &triggers.left);

        // Bluetooth moves the shared part three bytes in, so the effects do
        // too.
        let r = rumble_report(Sony::DualSense, true, 547, 0, 0, triggers);
        assert_eq!(r[3], 0x03 | 0x04 | 0x08);
        assert_eq!(&r[13..24], &triggers.right);
        assert_eq!(&r[24..35], &triggers.left);

        // The DualShock 4 has no adaptive triggers; only the motors.
        let r = rumble_report(Sony::DualShock4, false, 32, 0, 0, triggers);
        assert_eq!(r[1], 0x01);
        assert!(r[2..].iter().all(|&b| b == 0));
    }

    /// A pad that was told nothing yet and is to do nothing.
    fn idle() -> Output {
        Output {
            motors: (0, 0),
            triggers: Triggers::default(),
            lightbar: None,
            audio: PadAudio::new(speaker::Audio::Untouched, false, None),
            player: None,
        }
    }

    use super::super::speaker;

    const LEFT_AT: usize = 22;
    const RIGHT_AT: usize = 11;

    /// The report sent for `next`, which goes out or not, `ms` after `start`;
    /// `None` when none is due.
    fn tell(told: &mut Told, next: Output, went: bool, start: std::time::Instant, ms: u64) -> Option<Vec<u8>> {
        let now = start + std::time::Duration::from_millis(ms);
        told.due(&next, now).then(|| {
            let report = told.report(Sony::DualSense, false, 48, &next);
            told.sent(next, went, now);
            report
        })
    }

    #[test]
    fn a_failed_release_is_sent_again_until_it_goes_out() {
        let start = std::time::Instant::now();
        let active = Triggers { left: [0x21; 11], right: [0x26; 11] };
        for side in [LEFT_AT, RIGHT_AT] {
            let mut told = Told::new(Output { triggers: active, ..idle() });
            let mut wanted = active;
            if side == LEFT_AT { wanted.left = [0; 11] } else { wanted.right = [0; 11] }
            let next = Output { triggers: wanted, ..idle() };
            let mut tell = |went, ms| tell(&mut told, next, went, start, ms);
            for (went, ms) in [(false, 0), (false, 200), (true, 600)] {
                let report = tell(went, ms).unwrap();
                assert_eq!(report[side..side + 11], effect_off());
                let (other, effect) = if side == LEFT_AT { (RIGHT_AT, active.right) } else { (LEFT_AT, active.left) };
                assert_eq!(report[other..other + 11], effect, "the other trigger keeps its effect");
                // Not with every input report in between.
                assert!(went || tell(false, ms + 199).is_none());
            }
            // It went out: that was all.
            assert!(tell(true, 10_000).is_none());
        }
    }

    #[test]
    fn a_new_trigger_effect_wins_over_a_failed_release_and_one_that_may_have_begun_ends() {
        let start = std::time::Instant::now();
        let active = Triggers { left: [0x21; 11], right: [0x26; 11] };
        let mut told = Told::new(Output { triggers: active, ..idle() });
        assert!(tell(&mut told, idle(), false, start, 0).is_some());
        // At once, being another.
        let report = tell(&mut told, Output { triggers: active, ..idle() }, true, start, 1).unwrap();
        assert_eq!((&report[LEFT_AT..LEFT_AT + 11], &report[RIGHT_AT..RIGHT_AT + 11]), (&active.left[..], &active.right[..]));
        // Off, and an effect whose report failed: it may be set.
        assert!(tell(&mut told, idle(), true, start, 2).is_some());
        assert!(tell(&mut told, Output { triggers: active, ..idle() }, false, start, 3).is_some());
        let report = tell(&mut told, idle(), true, start, 4).unwrap();
        assert_eq!((&report[LEFT_AT..LEFT_AT + 11], &report[RIGHT_AT..RIGHT_AT + 11]), (&effect_off()[..], &effect_off()[..]));
        // An explicit off is nothing to release.
        let off = Output { triggers: Triggers { left: effect_off(), right: effect_off() }, ..idle() };
        assert!(tell(&mut told, off, true, start, 5).is_some());
        assert!(tell(&mut told, off, true, start, 10_000).is_none());
    }

    /// Its input goes on: a failed write takes up to 100 ms.
    #[test]
    fn a_pad_that_takes_nothing_is_told_ever_less_often() {
        let start = std::time::Instant::now();
        let mut told = Told::new(idle());
        let on = Output { motors: (0x8000, 0x8000), ..idle() };
        let tries: Vec<u64> = (0..30_000).step_by(100).filter(|&ms| tell(&mut told, on, false, start, ms).is_some()).collect();
        assert_eq!(tries, [0, 200, 600, 1400, 3000, 6200, 12_600, 19_000, 25_400]);
        // A change is told at once, and the count begins again with the first
        // that goes out.
        assert!(tell(&mut told, idle(), true, start, 25_401).is_some());
        assert!(tell(&mut told, on, false, start, 25_402).is_some());
        assert!(tell(&mut told, on, true, start, 25_602).is_some());
    }

    #[test]
    fn a_failed_stop_of_the_motors_is_sent_again() {
        let start = std::time::Instant::now();
        let mut told = Told::new(idle());
        assert!(tell(&mut told, idle(), true, start, 0).is_none());
        let report = tell(&mut told, Output { motors: (0x8000, 0x4000), ..idle() }, true, start, 1).unwrap();
        assert!(report[3] > 0 && report[4] > report[3]);
        for (went, ms) in [(false, 2), (false, 202), (true, 602)] {
            assert_eq!(tell(&mut told, idle(), went, start, ms).unwrap()[3..5], [0, 0]);
        }
        assert!(tell(&mut told, idle(), true, start, 10_000).is_none());
        // The light bar, the mute light and the player lights go back too.
        let lit = Output {
            lightbar: Some([1, 2, 3]),
            audio: PadAudio::new(speaker::Audio::Untouched, false, Some(true)),
            player: Some(0x0A),
            ..idle()
        };
        assert!(tell(&mut told, lit, false, start, 10_001).is_some());
        assert_eq!(told.pad.lightbar, Some([1, 2, 3]));
        assert_eq!(speaker::mute_light(told.pad.audio.mute_light, false), Some(false));
        let dark = Output { audio: PadAudio::new(speaker::Audio::Untouched, false, Some(false)), ..idle() };
        for went in [false, true] {
            let report = told.report(Sony::DualSense, false, 48, &dark);
            told.sent(dark, went, start);
            assert_eq!((report[2] & 0x11, report[9], report[44]), (0x11, 0, player_lights::normal(false)));
        }
        assert_eq!((told.pad.player, told.pad.audio.mute_light), (None, Some(false)));
    }

    /// The speaker's path through reports that fail: what the pad is sent, and
    /// whether the title's main output is left out.
    #[test]
    fn a_failed_report_never_leaves_the_speaker_on_nor_the_sounds_nowhere() {
        const ID: u64 = 80;
        let _routing = speaker::ROUTING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        speaker::test(true);
        let device = super::super::endpoint::Container::new(1);
        speaker::own(Some(ID), device);
        speaker::headphones(ID, false);
        let start = std::time::Instant::now();
        let mut told = Told::new(idle());
        // One turn of the player and of the reader: the report's enable bits
        // and path, if one is sent, and whether the sounds are the pad's.
        let turn = |told: &mut Told, went: bool, ms: u64| {
            speaker::route(Some(ID));
            let audio = PadAudio::new(speaker::audio(ID, told.pad.audio.speaker, false), false, None);
            let report = tell(told, Output { audio, ..idle() }, went, start, ms);
            speaker::path_set(ID, told.speaker_on);
            (report.map(|r| (r[1] & 0xA0, r[8] & 0x30)), speaker::routed())
        };
        const ON: Option<(u8, u8)> = Some((0xA0, 0x30));
        const BACK: Option<(u8, u8)> = Some((0x80, 0));
        // The first does not go out: the main output has the sounds, and an
        // unchanged one that does gives them to the pad.
        assert_eq!(turn(&mut told, false, 0), (ON, false));
        assert_eq!(turn(&mut told, false, 100), (None, false));
        assert_eq!(turn(&mut told, true, 200), (ON, true));
        assert_eq!(turn(&mut told, true, 201), (None, true));
        // Headphones: off at once, and told until the pad took it.
        speaker::headphones(ID, true);
        assert!(!speaker::routed());
        assert_eq!(turn(&mut told, false, 300), (BACK, false));
        assert_eq!(turn(&mut told, false, 400), (None, false));
        assert_eq!(turn(&mut told, false, 500), (BACK, false));
        // The game closes meanwhile: the speaker is still to be given back.
        assert_eq!(speaker::audio(ID, told.pad.audio.speaker, true), speaker::Audio::Restored);
        assert_eq!(turn(&mut told, true, 900), (BACK, false));
        assert!(matches!(turn(&mut told, true, 901), (Some((0, 0)), false)));
        assert_eq!(turn(&mut told, true, 10_000), (None, false));
        assert_eq!(speaker::audio(ID, told.pad.audio.speaker, true), speaker::Audio::Untouched);
        // Out again, and in while the report that turns it on fails: it may
        // have arrived.
        speaker::headphones(ID, false);
        assert_eq!(turn(&mut told, false, 10_001), (ON, false));
        speaker::headphones(ID, true);
        assert_eq!(turn(&mut told, true, 10_002), (BACK, false));
        // Another pad has the speaker: this one gives it back, and takes it
        // again from the start.
        speaker::headphones(ID, false);
        assert_eq!(turn(&mut told, true, 10_003), (ON, true));
        speaker::own(None, None);
        assert!(!speaker::routed() && !speaker::armed());
        // Back before this reader's next turn: the pad still has it on.
        speaker::own(Some(ID), device);
        speaker::headphones(ID, false);
        assert_eq!(turn(&mut told, true, 10_005), (None, true));
        speaker::own(None, None);
        assert_eq!(turn(&mut told, false, 10_006), (BACK, false));
        assert_eq!(turn(&mut told, true, 10_206), (BACK, false));
        speaker::route(None);
        speaker::test(false);
    }

    /// Pads coming and going as the scan and the readers see them, with the
    /// sound output still open: nothing of the hooks stays on without a
    /// DualSense.
    #[test]
    fn the_audio_hooks_follow_the_pads_that_are_open() {
        const USB: &str = r"\\?\hid#vid_054c&pid_0ce6&mi_03#a";
        const DUALSHOCK: &str = r"\\?\hid#vid_054c&pid_09cc&mi_03#b";
        let _guard = STATE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _routing = speaker::ROUTING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        speaker::test(true);
        let [first, second, third] = [1, 2, 3].map(|id| super::super::endpoint::Container::new(id).unwrap());
        // The player's turn on an output that Windows lists: whether the
        // haptics may be played on it, whose speaker it is, and the hooks.
        let turn = |output| {
            let owner = speaker::usb_owner(output);
            speaker::route(owner);
            (on_cable(output), owner, speaker::armed())
        };
        const NOBODYS: (bool, Option<u64>, bool) = (false, None, false);
        // No pad; a DualShock 4 alone.
        assert_eq!(turn(first), NOBODYS);
        host::insert_test_pad_at(9201, true, DUALSHOCK, Some(third));
        assert_eq!((turn(first), turn(third)), (NOBODYS, NOBODYS));
        host::insert_test_pad_at(9202, true, USB, Some(first));
        assert_eq!(turn(first), (true, Some(9202), true));
        // A second on a cable: no telling which the player holds.
        host::insert_test_pad_at(9203, true, &USB.replace("#a", "#c"), Some(second));
        assert!(!speaker::armed(), "at once");
        assert_eq!([first, second].map(turn), [(true, None, false); 2]);
        // The first goes, and Windows keeps its output: the second, of the
        // same model, plays on its own alone, and only its own hears of its jack.
        host::on_pad_disconnected(9202);
        speaker::headphones(9203, true);
        assert_eq!([first, second].map(speaker::usb_headphones), [None, Some(true)]);
        assert_eq!(turn(second), (true, Some(9203), true));
        assert_eq!(turn(first), NOBODYS);
        assert_eq!(turn(second), (true, Some(9203), true));
        host::on_pad_disconnected(9203);
        assert!(!speaker::armed(), "at once");
        assert_eq!([first, second].map(turn), [NOBODYS; 2]);
        // Connected again; then one Windows says nothing of: no output is
        // known as its.
        host::insert_test_pad_at(9204, true, USB, Some(first));
        assert_eq!(turn(first), (true, Some(9204), true));
        // Outputs left by others are listed first, one of them without a
        // device: the haptics go to the pad's own, and to none without it.
        let pick = |outputs: &[Option<super::super::endpoint::Container>]| {
            let candidates = outputs.iter().filter_map(|&output| super::super::haptics::playable(output)).map(|output| (output, String::new()));
            super::super::haptics::select_endpoint(candidates, |_, _| Ok::<_, String>(4)).map(|(output, _)| output)
        };
        assert_eq!(pick(&[None, Some(second), Some(first)]), Some(first));
        assert_eq!(pick(&[None, Some(second)]), None);
        host::on_pad_disconnected(9204);
        assert_eq!(pick(&[None, Some(second), Some(first)]), None);
        host::insert_test_pad_at(9205, true, USB, None);
        assert_eq!(turn(first), NOBODYS);
        assert_eq!(pick(&[None, Some(first)]), None);
        host::on_pad_disconnected(9205);
        host::on_pad_disconnected(9201);
        assert_eq!(turn(first), NOBODYS);
        speaker::test(false);
    }

    #[test]
    fn trigger_levels_use_the_vibration_form_and_release_cleanly() {
        let eff = zone_effect(0x26, 7, 80);
        assert_eq!(eff[0], 0x26);
        assert_eq!(&eff[1..3], &[0xFF, 0x03]);
        assert_eq!(&eff[3..7], &[0xFF, 0xFF, 0xFF, 0x3F]);
        assert_eq!(eff[9], 80);

        let active = Triggers {
            left: eff,
            right: [0u8; 11],
        };
        let released = resolve_trigger_transition(active, Triggers::default());
        assert_eq!(released.left, effect_off());
        assert_eq!(released.right, [0u8; 11]);
    }

    #[test]
    fn title_presets_encode_multi_position_and_lightbar() {
        let pistol = title_presets::resistance([1, 1, 1, 1, 1, 1, 1, 1, 2, 1]);
        assert_eq!(pistol[0], 0x21);
        assert_eq!(&pistol[1..3], &[0xFF, 0x03]);
        // Zone 8 has strength 2 (encoded 1), others have strength 1 (encoded 0).
        let packed = u32::from_le_bytes(pistol[3..7].try_into().unwrap());
        assert_eq!((packed >> (3 * 8)) & 0x7, 1);
        assert_eq!((packed >> (3 * 7)) & 0x7, 0);

        let brake = title_presets::resistance(title_presets::VEH_BRAKE_HEAVY);
        assert_eq!(brake[0], 0x21);
        // Zones 0..=2 disabled (0), zones 3..=9 enabled -> 0b11_1111_1000 = 0x03F8.
        assert_eq!(&brake[1..3], &[0xF8, 0x03]);

        let usb = rumble_report_with_lightbar(
            Sony::DualSense,
            false,
            48,
            0,
            0,
            Triggers::default(),
            Some(title_presets::LIGHTBAR_MAGENTA),
        );
        assert_eq!(usb[2] & 0x04, 0x04);
        assert_eq!(&usb[45..48], &[0xF3, 0x30, 0xD9]);

        let bt = rumble_report_with_lightbar(
            Sony::DualSense,
            true,
            547,
            0,
            0,
            Triggers::default(),
            Some(title_presets::LIGHTBAR_RED),
        );
        assert_eq!(bt[4] & 0x04, 0x04);
        assert_eq!(&bt[47..50], &[0xFF, 0x00, 0x00]);
    }

    #[test]
    fn dualshock4_lightbar_report_sets_rgb_over_usb_and_bluetooth_and_resets_on_exit() {
        // USB report 0x05: flags at [1] (0x01 rumble | 0x02 LED = 0x03), RGB at [6..9].
        let usb = rumble_report_with_lightbar(
            Sony::DualShock4,
            false,
            32,
            0x8000,
            0x4000,
            Triggers::default(),
            Some(title_presets::LIGHTBAR_MAGENTA),
        );
        assert_eq!(usb[0], 0x05);
        assert_eq!(usb[1], 0x03);
        assert_eq!((usb[4], usb[5]), (0x40, 0x80));
        assert_eq!(&usb[6..9], &title_presets::LIGHTBAR_MAGENTA);

        // Bluetooth report 0x11: flags at [3] (0x03), RGB at [8..11], valid CRC-32 at [74..78].
        let bt = rumble_report_with_lightbar(
            Sony::DualShock4,
            true,
            547,
            0x2000,
            0x1000,
            Triggers::default(),
            Some(title_presets::LIGHTBAR_RED),
        );
        assert_eq!(bt[0], 0x11);
        assert_eq!(bt[1], 0xC0);
        assert_eq!(bt[3], 0x03);
        assert_eq!((bt[6], bt[7]), (0x10, 0x20));
        assert_eq!(&bt[8..11], &title_presets::LIGHTBAR_RED);
        let crc = crc32(&[&[0xA2], &bt[..74]]);
        assert_eq!(&bt[74..78], &crc.to_le_bytes());

        // Exit release with reset_lightbar = true restores default PlayStation blue.
        let reset_usb = release_report(Sony::DualShock4, false, 32, true);
        assert_eq!(reset_usb[1], 0x03);
        assert_eq!((reset_usb[4], reset_usb[5]), (0, 0));
        assert_eq!(&reset_usb[6..9], &LIGHTBAR_DEFAULT);

        // Without a lightbar colour, LED flag stays clear (0x01).
        let no_led = rumble_report(Sony::DualShock4, false, 32, 0x8000, 0, Triggers::default());
        assert_eq!(no_led[1], 0x01);
        assert_eq!(&no_led[6..9], &[0, 0, 0]);
    }

    #[test]
    fn sony_pads_are_known_by_vendor_and_product() {
        assert_eq!(Sony::of(0x054C, 0x0CE6), Some(Sony::DualSense));
        assert_eq!(Sony::of(0x054C, 0x0DF2), Some(Sony::DualSense));
        assert_eq!(Sony::of(0x054C, 0x05C4), Some(Sony::DualShock4));
        assert_eq!(Sony::of(0x054C, 0x09CC), Some(Sony::DualShock4));
        assert_eq!(Sony::of(0x054C, 0x0BA0), Some(Sony::DualShock4));
        assert_eq!(Sony::of(0x054C, 0x0268), None); // DualShock 3
        assert_eq!(Sony::of(0x045E, 0x0B12), None);
    }

    #[test]
    fn env_parsers_trim_cmd_trailing_spaces() {
        // Windows cmd `set VAR=0 && ...` leaves a trailing space on the value.
        assert_eq!(parse_trigger_setting(None), TriggerSetting::Auto);
        assert_eq!(parse_trigger_setting(Some("")), TriggerSetting::Auto);
        assert_eq!(parse_trigger_setting(Some("   ")), TriggerSetting::Auto);
        assert_eq!(parse_trigger_setting(Some("0")), TriggerSetting::Off);
        assert_eq!(parse_trigger_setting(Some("0 ")), TriggerSetting::Off);
        assert_eq!(parse_trigger_setting(Some(" off ")), TriggerSetting::Off);
        assert_eq!(parse_trigger_setting(Some("FALSE")), TriggerSetting::Off);
        assert_eq!(parse_trigger_setting(Some("1 ")), TriggerSetting::ForceOn);
        assert_eq!(parse_trigger_setting(Some(" true ")), TriggerSetting::ForceOn);
        assert_eq!(parse_trigger_setting(Some("2 ")), TriggerSetting::Test);
        assert_eq!(parse_trigger_setting(Some(" 3 ")), TriggerSetting::Demo);

        assert_eq!(parse_dualsense_mode(None), Mode::Auto);
        assert_eq!(parse_dualsense_mode(Some("0 ")), Mode::Off);
        assert_eq!(parse_dualsense_mode(Some(" off ")), Mode::Off);
        assert_eq!(parse_dualsense_mode(Some("1 ")), Mode::Both);
        assert_eq!(parse_dualsense_mode(Some(" Native ")), Mode::Native);
        assert_eq!(parse_dualsense_mode(Some("oops")), Mode::Auto);

        assert!(parse_flag(Some("1")));
        assert!(parse_flag(Some("1 ")));
        assert!(parse_flag(Some(" true ")));
        assert!(!parse_flag(Some("0 ")));
        assert!(!parse_flag(None));

    }

    #[test]
    fn wanted_stars_light_that_many_player_lights_and_six_blinks() {
        use std::time::Duration;
        let at = |stars| player_lights::pattern(stars, Duration::ZERO);
        // The PS5's player patterns, the same on the left and the right.
        assert_eq!([at(1), at(2), at(3), at(4), at(5)], [0x04, 0x0A, 0x15, 0x1B, 0x1F]);
        for stars in 1..=5u8 {
            assert_eq!(at(stars).count_ones(), u32::from(stars));
            assert_eq!(at(stars).reverse_bits() >> 3, at(stars), "{stars} is symmetric");
        }
        // No stars: none lit, so one star (the middle) is not the normal light.
        assert_eq!(at(0), 0);
        assert_eq!(at(1), player_lights::NORMAL_WITH_LIGHTBAR);
        let six = |ms| player_lights::pattern(6, Duration::from_millis(ms));
        assert_eq!((six(0), six(499), six(500), six(999), six(1000)), (0x1F, 0x1F, 0, 0, 0x1F));
        assert_eq!(player_lights::normal(true), 0x04);
        assert_eq!(player_lights::normal(false), 0);
    }

    #[test]
    fn the_normal_player_lights_come_back_once_and_are_otherwise_left_alone() {
        use player_lights::UNKNOWN;
        // Off from the start, no stars: reports are as before.
        assert_eq!(player_lights_in_report(None, None, true), None);
        // On as the pad connects (or reconnects): set either way.
        assert_eq!(player_lights_in_report(None, Some(UNKNOWN), true), Some(0x04));
        assert_eq!(player_lights_in_report(Some(0x0A), Some(UNKNOWN), true), Some(0x0A));
        // No stars with the setting on: none lit, in every report.
        assert_eq!(player_lights_in_report(Some(0), Some(0x04), true), Some(0));
        // Stars show in every report, light bar or not.
        assert_eq!(player_lights_in_report(Some(0x15), Some(0x15), false), Some(0x15));
        // The setting turned off, the stars not readable, or the game closing:
        // the normal light again.
        assert_eq!(player_lights_in_report(None, Some(0x15), true), Some(0x04));
        assert_eq!(player_lights_in_report(None, Some(0), true), Some(0x04));
        assert_eq!(player_lights_in_report(None, Some(0x15), false), Some(0x00));
    }

    #[test]
    fn player_lights_go_into_dualsense_reports_over_usb_and_bluetooth() {
        let off = Triggers::default();
        let mut usb = rumble_report_with_lightbar(Sony::DualSense, false, 48, 0, 0, off, Some([1, 2, 3]));
        assert_eq!(usb[1 + 43], 0x04);
        set_player_lights(Sony::DualSense, false, &mut usb, 0x15);
        assert_eq!((usb[1 + 1] & 0x10, usb[1 + 43]), (0x10, 0x15));
        set_player_lights(Sony::DualSense, false, &mut usb, 0);
        assert_eq!((usb[1 + 1] & 0x10, usb[1 + 43]), (0x10, 0), "none lit is sent too");
        assert_eq!(&usb[1 + 44..1 + 47], &[1, 2, 3], "the light bar stays");

        let mut bt = rumble_report_with_lightbar(Sony::DualSense, true, 547, 0, 0, off, None);
        set_player_lights(Sony::DualSense, true, &mut bt, 0x1F);
        assert_eq!((bt[3 + 1] & 0x10, bt[3 + 43]), (0x10, 0x1F));
        let crc = crc32(&[&[0xA2], &bt[..74]]);
        assert_eq!(bt[74..78], crc.to_le_bytes());
        assert_eq!(bt.len(), 547);

        // The DualShock 4 has none, and a short report is left alone.
        let ds4 = rumble_report_with_lightbar(Sony::DualShock4, false, 32, 0, 0, off, Some([1, 2, 3]));
        let mut changed = ds4.clone();
        set_player_lights(Sony::DualShock4, false, &mut changed, 0x1F);
        assert_eq!(changed, ds4);
        let mut short = vec![0x02; 32];
        set_player_lights(Sony::DualSense, false, &mut short, 0x1F);
        assert_eq!(short, vec![0x02; 32]);
    }

    #[test]
    fn exit_release_report_releases_both_triggers_and_stops_motors() {
        let usb = release_report(Sony::DualSense, false, 48, false);
        assert_eq!(usb[0], 0x02);
        assert_eq!(usb[1], 0x03 | 0x04 | 0x08);
        assert_eq!(usb[2] & 0x04, 0); // lightbar untouched
        assert_eq!((usb[3], usb[4]), (0, 0)); // motors off
        assert_eq!(&usb[11..22], &effect_off()); // R2 off (0x05)
        assert_eq!(&usb[22..33], &effect_off()); // L2 off (0x05)

        let bt = release_report(Sony::DualSense, true, 547, true);
        assert_eq!(bt[0], 0x31);
        assert_eq!(bt[3], 0x03 | 0x04 | 0x08);
        assert_eq!(bt[4] & 0x04, 0x04); // lightbar reset requested
        assert_eq!((bt[5], bt[6]), (0, 0));
        assert_eq!(&bt[13..24], &effect_off());
        assert_eq!(&bt[24..35], &effect_off());
        assert_eq!(&bt[47..50], &LIGHTBAR_DEFAULT);
        let crc = crc32(&[&[0xA2], &bt[..74]]);
        assert_eq!(&bt[74..78], &crc.to_le_bytes());

        let ds4 = release_report(Sony::DualShock4, false, 32, false);
        assert_eq!(&ds4[..6], &[0x05, 0x01, 0x00, 0x00, 0x00, 0x00]);
    }

    fn pads() -> Vec<(u64, PadState)> {
        let mut out = Vec::new();
        pads_into(&mut out);
        out
    }

    /// With a pad connected: sends the fixed test effect (feedback on the
    /// right trigger, a weapon stop on the left) for a few seconds. A pad that
    /// takes it is easy to tell from one that does not.
    #[test]
    #[ignore = "needs a pad: cargo test -p clancy-native-input connected_playstation_triggers -- --ignored --nocapture"]
    fn connected_playstation_triggers() {
        use std::time::{Duration, Instant};
        // `test_mode` is read once, and nothing else has asked yet.
        // SAFETY: this test runs by itself; no other thread reads the environment.
        unsafe { std::env::set_var("CLANCY_DS_TRIGGERS", "2") };
        let found = Instant::now();
        while pads().is_empty() && found.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(100));
        }
        eprintln!("sending the fixed trigger effect for 8 seconds");
        std::thread::sleep(Duration::from_secs(8));
    }

    #[test]
    fn zero_strength_vibration_releases_trigger_off() {
        // #875: mode 0x26 with strength 0 must emit effect_off (0x05), not an
        // all-zones-enabled payload with force=0 (which DualSense latches stiff).
        let zero_vib = super::super::ps5_trigger::encode(super::super::ps5_trigger::Trigger::Vibration {
            position: 0,
            amplitude: 0,
            frequency: 40,
        })
        .unwrap();
        assert_eq!(zero_vib, effect_off());
        let active = Triggers {
            left: [0; 11],
            right: zone_effect(0x26, 4, 54),
        };
        let released = resolve_trigger_transition(active, Triggers::default());
        assert_eq!(released.right, effect_off());
    }

    #[test]
    fn lightbar_color_parser_supports_off_and_named_presets() {
        assert_eq!(parse_lightbar_color("off"), Some([0, 0, 0]));
        assert_eq!(parse_lightbar_color(" OFF "), Some([0, 0, 0]));
        assert_eq!(parse_lightbar_color("blue"), Some(LIGHTBAR_DEFAULT));
        assert_eq!(parse_lightbar_color("#FF0080"), Some([0xFF, 0x00, 0x80]));
        assert_eq!(parse_lightbar_color(" 0afF01 "), Some([0x0A, 0xFF, 0x01]));
        assert_eq!(parse_lightbar_color("red "), Some(title_presets::LIGHTBAR_RED));
        assert_eq!(parse_lightbar_color("invalid"), None);
    }

    #[test]
    fn the_mute_button_is_read_from_a_dualsenses_full_reports() {
        let mut usb = [0u8; 64];
        usb[0] = 0x01;
        usb[10] = 0xFB;
        assert_eq!(mute_held(Sony::DualSense, &usb, false), Some(false));
        usb[10] = 0x04;
        assert_eq!(mute_held(Sony::DualSense, &usb, false), Some(true));
        let mut bluetooth = [0u8; 78];
        bluetooth[0] = 0x31;
        assert_eq!(mute_held(Sony::DualSense, &bluetooth, true), Some(false));
        bluetooth[11] = 0x04;
        assert_eq!(mute_held(Sony::DualSense, &bluetooth, true), Some(true));
        // The short report over Bluetooth, and a DualShock 4's counter there.
        assert_eq!(mute_held(Sony::DualSense, &[0x01, 0, 0, 0, 0, 0, 0, 0x04, 0, 0], true), None);
        assert_eq!(mute_held(Sony::DualShock4, &usb, false), None);
    }

    #[test]
    fn the_mute_light_is_sent_over_both_connections() {
        use super::super::speaker::Audio;
        for (bluetooth, length, shared) in [(false, 48, 1), (true, 547, 3)] {
            for (light, sent) in [(Some(true), (1, 1)), (Some(false), (1, 0)), (None, (0, 0))] {
                let mut report = rumble_report(Sony::DualSense, bluetooth, length, 0, 0, Triggers::default());
                super::set_audio(Sony::DualSense, bluetooth, &mut report, super::PadAudio::new(Audio::Untouched, false, light));
                assert_eq!((report[shared + 1] & 1, report[shared + 8]), sent);
                if bluetooth {
                    assert_eq!(report[74..78], crc32(&[&[0xA2], &report[..74]]).to_le_bytes());
                }
            }
        }
    }

    #[test]
    fn headphones_are_read_from_full_reports_only() {
        let mut usb = [0u8; 64];
        usb[0] = 0x01;
        assert_eq!(headphones(Sony::DualSense, &usb, false), Some(false));
        usb[54] = 0x03;
        assert_eq!(headphones(Sony::DualSense, &usb, false), Some(true));
        assert_eq!(headphones(Sony::DualSense, &usb[..10], true), None);
        assert_eq!(headphones(Sony::DualShock4, &usb, false), None);
        let mut bluetooth = [0u8; 78];
        bluetooth[0] = 0x31;
        bluetooth[55] = 0x01;
        assert_eq!(headphones(Sony::DualSense, &bluetooth, true), Some(true));
    }

    #[test]
    fn lightbar_color_parser_rejects_malformed_hex() {
        // Six bytes can split a character at either channel boundary.
        for raw in [
            "a\u{20ac}bc", "#ab\u{20ac}d", "\u{e9}\u{e9}\u{e9}", "#+f+f+f", "ff00+1",
            "#ff00zz", "", "#", "abcde", "abcdef0", "##123456",
        ] {
            assert_eq!(parse_lightbar_color(raw), None, "{raw:?}");
        }
    }

    static STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_dark_bar_stays_dark_and_a_colour_let_go_gives_it_back() {
        use super::super::options;
        let _guard = STATE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                options::set(ControllerOption::LightBarColor, None);
                set_title_lightbar(TitleBar::Never);
            }
        }
        let _reset = Reset;
        // Dark also while the police have their lights on it.
        assert!(crate::dualsense::say("ds_lightbar", "off"));
        assert_eq!(lightbar(), Some([0, 0, 0]));
        set_title_lightbar(TitleBar::Lit(title_presets::LIGHTBAR_RED));
        assert_eq!(lightbar(), Some([0, 0, 0]));
        assert!(crate::dualsense::say("ds_lightbar", "dynamic"));
        assert_eq!(lightbar(), Some(title_presets::LIGHTBAR_RED));
        // Where the title has said nothing the pad gets its own light again.
        set_title_lightbar(TitleBar::Never);
        assert!(crate::dualsense::say("ds_lightbar", "magenta"));
        assert_eq!(lightbar(), Some(title_presets::LIGHTBAR_MAGENTA));
        assert!(crate::dualsense::say("ds_lightbar", "dynamic"));
        assert_eq!(lightbar(), Some(LIGHTBAR_DEFAULT));
    }

    #[test]
    fn each_character_has_its_colour_and_the_police_still_win() {
        use super::super::options;
        let _guard = STATE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                for o in [ControllerOption::LightBarColor, ControllerOption::FirstLightBar, ControllerOption::SecondLightBar, ControllerOption::LightBar] {
                    options::set(o, None);
                }
                TEST_CHARACTER.set(None);
                set_title_lightbar(TitleBar::Never);
            }
        }
        let _reset = Reset;
        let (red, green, white) = (Some(title_presets::LIGHTBAR_RED), Some([0, 0xFF, 0]), Some(title_presets::LIGHTBAR_WHITE));
        options::set(ControllerOption::LightBarColor, Some(5.0));
        options::set(ControllerOption::FirstLightBar, Some(2.0));
        // Nobody known, or somebody with nothing of their own: Light Bar Color.
        assert_eq!(lightbar(), green);
        TEST_CHARACTER.set(Some(ControllerOption::SecondLightBar));
        assert_eq!(lightbar(), green);
        TEST_CHARACTER.set(Some(ControllerOption::FirstLightBar));
        assert_eq!(lightbar(), red);
        options::set(ControllerOption::SecondLightBar, Some(7.0));
        TEST_CHARACTER.set(Some(ControllerOption::SecondLightBar));
        assert_eq!(lightbar(), white);
        // Also without a Light Bar Color.
        options::set(ControllerOption::LightBarColor, None);
        assert_eq!(lightbar(), white);
        // The police lights come first, then the colour is back.
        let mut values = [0u8; 16];
        values[..3].copy_from_slice(&[0, 0, 0xFF]);
        title_lightbar_effect(1, &values);
        assert_eq!(lightbar(), Some([0, 0, 0xFF]));
        title_lightbar_effect(2, &[0; 16]);
        assert_eq!(lightbar(), white);
        // Nonsense is no colour.
        options::set(ControllerOption::SecondLightBar, Some(99.0));
        assert_eq!(lightbar(), Some(LIGHTBAR_DEFAULT), "the title's own, after its police lights");
        set_title_lightbar(TitleBar::Never);
        assert_eq!(lightbar(), None);
    }

    #[test]
    fn the_light_bar_is_the_pads_own_until_the_title_or_the_player_sets_one() {
        let (red, green, white) = ([0xFF, 0, 0], [0, 0xFF, 0], [0xFF; 3]);
        use TitleBar::*;
        for (title, effects, chosen, configured, wanted) in [
            (Never, true, None, None, None),
            (Lit(red), true, None, None, Some(red)),
            (Reset, true, None, None, Some(LIGHTBAR_DEFAULT)),
            // The title's effects off: the pad's own light, not a dark bar.
            (Lit(red), false, None, None, None),
            (Reset, false, None, None, None),
            // The menu's colour, under the police lights alone.
            (Never, true, Some(green), Some(white), Some(green)),
            (Lit(red), true, Some(green), Some(white), Some(red)),
            (Reset, true, Some(green), Some(white), Some(green)),
            (Lit(red), false, Some(green), Some(white), Some(green)),
            // The launcher's or the variable's is always shown.
            (Never, true, None, Some(white), Some(white)),
            (Lit(red), true, None, Some(white), Some(white)),
            (Reset, false, None, Some(white), Some(white)),
        ] {
            assert_eq!(pick_bar(title, effects, chosen, configured), wanted, "{title:?} {effects} {chosen:?} {configured:?}");
        }
    }

    #[test]
    fn police_lights_win_over_the_chosen_colour_until_the_title_puts_it_back() {
        use super::super::options;
        let _guard = STATE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                options::set(ControllerOption::LightBarColor, None);
                options::set(ControllerOption::LightBar, None);
                set_title_lightbar(TitleBar::Never);
            }
        }
        let _reset = Reset;
        let police = |rgb: [u8; 3]| {
            let mut values = [0u8; 16];
            values[..3].copy_from_slice(&rgb);
            title_lightbar_effect(1, &values);
        };
        let (red, blue) = ([0xFF, 0, 0], [0, 0, 0xFF]);

        assert_eq!(lightbar(), None);
        let colours = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0].map(|choice| {
            options::set(ControllerOption::LightBarColor, Some(choice));
            lightbar().unwrap()
        });
        assert!((1..7).all(|i| !colours[..i].contains(&colours[i]) && colours[i] != [0; 3]));
        options::set(ControllerOption::LightBarColor, Some(5.0));
        let green = Some([0, 0xFF, 0]);
        assert_eq!(lightbar(), green);
        // The dark between two flashes is the police's too, however long.
        for rgb in [red, [0; 3], blue, blue] {
            police(rgb);
            assert_eq!(lightbar(), Some(rgb));
        }
        title_lightbar_effect(6, &[7; 16]);
        assert_eq!(lightbar(), Some(blue));
        title_lightbar_effect(2, &[0; 16]);
        assert_eq!(lightbar(), green);
        // Light Bar Effect off: the colour alone.
        police(red);
        options::set(ControllerOption::LightBar, Some(0.0));
        assert_eq!(lightbar(), green);
        options::set(ControllerOption::LightBar, None);
        // A choice taken back leaves the title its lights.
        options::set(ControllerOption::LightBarColor, None);
        assert_eq!(lightbar(), Some(red));
        // Reset, in the middle of a chase.
        options::set(ControllerOption::LightBarColor, Some(5.0));
        clear_effects();
        assert_eq!(lightbar(), green);
        // And the last pad going away; not one of two.
        {
            host::insert_test_pad(9101, true);
            host::insert_test_pad(9102, true);
            police(red);
            host::on_pad_disconnected(9101);
            assert_eq!(lightbar(), Some(red));
            host::on_pad_disconnected(9102);
            assert_eq!(lightbar(), green);
        }
    }

    #[test]
    fn live_trigger_intensity_scales_and_releases_active_effects() {
        use std::sync::atomic::Ordering;

        let _guard = STATE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                RELEASING.store(false, Ordering::Release);
                CONNECTED_NOW.store(false, Ordering::Release);
                sync_active_hooks();
                clear_effects();
            }
        }
        let _reset = Reset;

        CONNECTED_NOW.store(true, Ordering::Release);
        let weapon = super::super::ps5_trigger::encode(super::super::ps5_trigger::Trigger::Weapon {
            start: 2,
            end: 6,
            strength: 8,
        })
        .unwrap();
        *HOOKED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Triggers {
            left: [0; 11],
            right: weapon,
        };

        let say = |word| assert!(crate::dualsense::say("ds_trigger_strength", word), "{word}");
        let mut forces = Vec::new();
        for word in ["strong", "medium", "weak", "off", "10", "5", "1", "0", "default"] {
            say(word);
            forces.push((triggers().right[0], triggers().right[3]));
        }
        assert_eq!(forces, [(0x25, 7), (0x25, 4), (0x25, 2), (0, 0), (0x25, 7), (0x25, 3), (0x25, 0), (0, 0), (0x25, 7)]);
        say("off");
        assert_eq!(triggers(), Triggers::default());
        assert_eq!(
            resolve_trigger_transition(Triggers { left: [0; 11], right: weapon }, triggers()).right,
            effect_off()
        );
        // Back again it is at once what it was.
        say("default");
        assert_eq!(triggers().right, weapon);
    }

    #[test]
    fn each_trigger_takes_its_own_strength_where_the_player_is_and_trigger_strengths_when_unsure() {
        use super::super::ps5_trigger::Intensity;
        use crate::vehicle::TriggerPlace::{Driving, OnFoot, Unsure};
        let l = Intensity::from_level;
        let own = [Some(l(1)), Some(l(2)), Some(l(3)), Some(l(4))];
        let main = l(7);
        assert_eq!(pick_sides(OnFoot, main, own), (l(1), l(2)));
        assert_eq!(pick_sides(Driving, main, own), (l(3), l(4)));
        assert_eq!(pick_sides(Unsure, main, own), (main, main));
        // "Match trigger strength" where not chosen, off as one of the levels.
        let some = [None, Some(Intensity::OFF), None, Some(l(10))];
        assert_eq!(pick_sides(OnFoot, main, some), (main, Intensity::OFF));
        assert_eq!(pick_sides(Driving, main, some), (main, l(10)));
        assert_eq!(pick_sides(Driving, main, [None; 4]), (main, main));
    }

    #[test]
    fn own_strengths_and_stiffness_change_at_once_and_never_stay_stiff() {
        use super::super::options;
        use super::super::ps5_trigger::{Trigger, encode, stiffness};
        use crate::vehicle::TriggerPlace;
        use std::sync::atomic::Ordering;

        let _guard = STATE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        const OWN: [ControllerOption; 6] = [
            ControllerOption::AimTrigger,
            ControllerOption::ShootTrigger,
            ControllerOption::BrakeTrigger,
            ControllerOption::GasTrigger,
            ControllerOption::AlwaysOnStiffness,
            ControllerOption::TriggerStrength,
        ];
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                for option in OWN {
                    super::super::options::set(option, None);
                }
                TEST_PLACE.set(TriggerPlace::Unsure);
                TEST_STIFFNESS_ALLOWED.set(false);
                RELEASING.store(false, Ordering::Release);
                CONNECTED_NOW.store(false, Ordering::Release);
                sync_active_hooks();
                clear_effects();
            }
        }
        let _reset = Reset;
        CONNECTED_NOW.store(true, Ordering::Release);
        let weapon = encode(Trigger::Weapon { start: 2, end: 6, strength: 8 }).unwrap();
        let brake = encode(Trigger::Feedback { position: 2, strength: 6 }).unwrap();
        let set_title = |left, right| {
            *HOOKED.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Triggers { left, right };
        };

        // The defaults: exactly as Trigger Strength alone, wherever the player is.
        set_title(brake, weapon);
        let before = triggers();
        assert_eq!(before, Triggers { left: brake, right: weapon });
        for place in [TriggerPlace::OnFoot, TriggerPlace::Driving, TriggerPlace::Unsure] {
            TEST_PLACE.set(place);
            TEST_STIFFNESS_ALLOWED.set(true);
            assert_eq!(triggers(), before, "{place:?}");
        }
        options::set(ControllerOption::TriggerStrength, Some(3.0));
        let weak = triggers();
        assert_ne!(weak, before);

        // Shoot at 10 on foot: R2 full, L2 as Trigger Strength (3). In the car
        // Gas is not chosen: both as Trigger Strength. Out of a car again: back.
        options::set(ControllerOption::ShootTrigger, Some(10.0));
        TEST_PLACE.set(TriggerPlace::OnFoot);
        assert_eq!(triggers(), Triggers { left: weak.left, right: weapon });
        TEST_PLACE.set(TriggerPlace::Driving);
        assert_eq!(triggers(), weak);
        options::set(ControllerOption::BrakeTrigger, Some(0.0));
        let driving = triggers();
        assert_eq!(driving, Triggers { left: [0; 11], right: weak.right });
        // The brake turned off lets go of L2 (0x05), it does not stay stiff.
        assert_eq!(resolve_trigger_transition(weak, driving).left, effect_off());
        TEST_PLACE.set(TriggerPlace::OnFoot);
        assert_eq!(triggers(), Triggers { left: weak.left, right: weapon });
        TEST_PLACE.set(TriggerPlace::Unsure);
        assert_eq!(triggers(), weak);
        for option in OWN {
            options::set(option, None);
        }

        // Stiffness: only where the title sets nothing (or let go), only while allowed.
        options::set(ControllerOption::AlwaysOnStiffness, Some(4.0));
        set_title([0; 11], weapon);
        TEST_STIFFNESS_ALLOWED.set(true);
        assert_eq!(triggers(), Triggers { left: stiffness(4), right: weapon });
        set_title(effect_off(), [0; 11]);
        let stiff = triggers();
        assert_eq!(stiff, Triggers { left: stiffness(4), right: stiffness(4) });
        // The title's effect takes over, then it goes back.
        set_title(brake, [0; 11]);
        // A resistance of the game's: the stronger of the two in each zone.
        assert_eq!(triggers(), Triggers { left: super::super::ps5_trigger::stiffer(brake, stiffness(4)), right: stiffness(4) });
        set_title(weapon, [0; 11]);
        assert_eq!(triggers(), Triggers { left: weapon, right: stiffness(4) });
        set_title([0; 11], [0; 11]);
        assert_eq!(triggers(), stiff);
        // Not allowed (menu, map, F1, no focus): let go at once.
        TEST_STIFFNESS_ALLOWED.set(false);
        assert_eq!(triggers(), Triggers::default());
        assert_eq!(resolve_trigger_transition(stiff, triggers()), Triggers { left: effect_off(), right: effect_off() });
        TEST_STIFFNESS_ALLOWED.set(true);
        assert_eq!(triggers(), stiff);
        // Changed and turned off at once.
        options::set(ControllerOption::AlwaysOnStiffness, Some(9.0));
        assert_eq!(triggers().left, stiffness(9));
        options::set(ControllerOption::AlwaysOnStiffness, None);
        assert_eq!(triggers(), Triggers::default());
        // With Trigger Strength off, the stiffness still holds where the title sets nothing.
        options::set(ControllerOption::TriggerStrength, Some(0.0));
        options::set(ControllerOption::AlwaysOnStiffness, Some(1.0));
        set_title([0; 11], weapon);
        assert_eq!(triggers(), Triggers { left: stiffness(1), right: [0; 11] });
        // Disconnected, or the game closing: nothing at all.
        CONNECTED_NOW.store(false, Ordering::Release);
        assert_eq!(triggers(), Triggers::default());
        CONNECTED_NOW.store(true, Ordering::Release);
        RELEASING.store(true, Ordering::Release);
        assert_eq!(triggers(), Triggers::default());
    }

    #[test]
    fn shutdown_is_idempotent_uninitialized_and_through_disconnect_with_active_trigger() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};

        let _guard = STATE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                RELEASING.store(false, Ordering::Release);
                CONNECTED_NOW.store(false, Ordering::Release);
                sync_active_hooks();
                clear_effects();
                super::super::haptics::reset_for_test();
            }
        }
        let _reset = Reset;

        // 1. Repeated shutdown when the PS5 backend was never initialized:
        //    idempotent, returns false, and never spawns the haptics thread.
        crate::shut_down();
        crate::shut_down();
        assert!(!stop_rumble());
        assert!(!super::super::haptics::player_started_for_test());
        assert_eq!(triggers(), Triggers::default());

        // Reset releasing flag for the active-trigger disconnect & shutdown scenarios.
        RELEASING.store(false, Ordering::Release);
        super::super::haptics::reset_for_test();

        // 2. Pad connects (partial init: state = None) while an adaptive trigger
        //    and dynamic lightbar are active, then disconnects mid-effect.
        let weapon = super::super::ps5_trigger::encode(super::super::ps5_trigger::Trigger::Weapon {
            start: 2,
            end: 6,
            strength: 8,
        })
        .unwrap();
        let active = Triggers {
            left: [0; 11],
            right: weapon,
        };
        host::insert_test_pad(9001, true);
        *HOOKED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = active;
        set_title_lightbar(TitleBar::Lit(title_presets::LIGHTBAR_RED));
        assert_eq!(triggers(), active);
        assert_eq!(lightbar(), Some(title_presets::LIGHTBAR_RED));

        host::on_pad_disconnected(9001);
        assert!(!CONNECTED_NOW.load(Ordering::Acquire));
        assert_eq!(triggers(), Triggers::default());
        assert_eq!(lightbar(), None);
        // Any active trigger transitions cleanly to DualSense mode 0x05 (off).
        let transition = resolve_trigger_transition(active, triggers());
        assert_eq!(transition.right, effect_off());

        // Repeated shutdown after disconnect must remain a fast no-op.
        crate::shut_down();
        crate::shut_down();
        assert!(!stop_rumble());

        // 3. Concurrent disconnect during shutdown while a trigger is active
        //    (e.g. host_gpu_failed + PadReleaseGuard unwinding simultaneously):
        //    first shutdown wakes promptly on disconnect, second is a no-op.
        RELEASING.store(false, Ordering::Release);
        super::super::haptics::reset_for_test();
        host::insert_test_pad(9002, true);
        *HOOKED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = active;
        let disconnector = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(15));
            let rel = release_report(Sony::DualSense, false, 48, true);
            assert_eq!(&rel[11..22], &effect_off());
            assert_eq!(&rel[22..33], &effect_off());
            host::on_pad_disconnected(9002);
        });
        let started = Instant::now();
        assert!(stop_rumble());
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "shutdown should wake promptly when the pad finishes releasing"
        );
        disconnector.join().unwrap();
        // Second and third shutdown calls (e.g. PadReleaseGuard drop) are idempotent.
        crate::shut_down();
        assert!(!stop_rumble());
        assert_eq!(triggers(), Triggers::default());
    }

    /// With a pad connected: rumbles each PlayStation pad for a second, then
    /// prints every change of state for `CLANCY_PAD_SECONDS` (default 20).
    #[test]
    #[ignore = "needs a pad: cargo test -p clancy-native-input connected_playstation_pads -- --ignored --nocapture"]
    fn connected_playstation_pads() {
        use std::time::{Duration, Instant};
        let found = Instant::now();
        while pads().is_empty() && found.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let ids: Vec<u64> = pads().iter().map(|&(id, _)| id).collect();
        eprintln!("PlayStation pads: {ids:?}");
        for &id in &ids {
            rumble(id, super::super::Feedback::current().motors(0xFFFF, 0x8000));
        }
        std::thread::sleep(Duration::from_secs(1));
        for &id in &ids {
            rumble(id, super::super::Motors::default());
        }
        let seconds = std::env::var("CLANCY_PAD_SECONDS")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(20);
        let end = Instant::now() + Duration::from_secs(seconds);
        let mut last = Vec::new();
        while Instant::now() < end {
            let now = pads();
            if now != last {
                for (id, pad) in &now {
                    eprintln!(
                        "pad {id}: buttons {:#06x} lt {:.2} rt {:.2} left ({:.2}, {:.2}) right ({:.2}, {:.2})",
                        pad.buttons,
                        pad.left_trigger,
                        pad.right_trigger,
                        pad.left_x,
                        pad.left_y,
                        pad.right_x,
                        pad.right_y
                    );
                }
                last = now;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }
}
