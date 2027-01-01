//! How strongly the pads vibrate, and what makes them vibrate at all: Clancy's vibration settings. (Its `gameinput/vibration.rs`,
//! GPL-3.0-or-later.)
//!
//! The grips' strength counts for every pad's motors and a DualSense's haptics, the triggers' for the motors an Xbox pad has in them
//! ([`crate::impulse`]). The switches: the game's own rumble with a DualSense's haptics, and one for each case of the vehicle's feedback. Gunfire and vehicle event strengths use 50% as the original level; driving feedback defaults to off. Read from Clancy's `controls.ini` at the start; who changes one writes it down.

use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};

/// Today's strength.
pub const FULL: f32 = 100.0;

/// The `controls.ini` keys of the strengths.
pub const STRENGTH_KEY: &str = "vibration_strength";
pub const TRIGGER_KEY: &str = "trigger_vibration_strength";
pub const GUNFIRE_STRENGTH_KEY: &str = "vibration_gunfire_strength";
pub const GUNFIRE_DURATION_KEY: &str = "vibration_gunfire_duration";
pub const AIM_STRENGTH_KEY: &str = "vibration_aim_strength";
pub const VEHICLE_STRENGTH_KEY: &str = "vibration_vehicle_strength";
pub const DRIVING_STRENGTH_KEY: &str = "vibration_driving_strength";

/// Default percentages: 50% preserves the original event strength; the new aim and driving layers are opt-in.
pub const STRENGTH_DEFAULTS: [(&str, f32); 7] = [
    (STRENGTH_KEY, FULL),
    (TRIGGER_KEY, FULL),
    (GUNFIRE_STRENGTH_KEY, 50.0),
    (GUNFIRE_DURATION_KEY, 50.0),
    (AIM_STRENGTH_KEY, 0.0),
    (VEHICLE_STRENGTH_KEY, 50.0),
    (DRIVING_STRENGTH_KEY, 0.0),
];

/// The canonical key for a strength in a shared settings file.
pub fn strength_key(key: &str) -> Option<&'static str> {
    STRENGTH_DEFAULTS.iter().find(|(name, _)| *name == key).map(|(name, _)| *name)
}

pub fn strength_default(key: &str) -> Option<f32> {
    STRENGTH_DEFAULTS.iter().find(|(name, _)| *name == key).map(|(_, value)| *value)
}

/// A situation that makes the pads vibrate, with its own switch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// The game's own rumble (`SetRumble`) and a DualSense's haptic sounds.
    Game = 0,
    /// Impulse triggers: the braking hum and the ABS pulses (left trigger).
    Braking = 1,
    /// Impulse triggers: wheel spin at launch and drifts (right trigger).
    Traction = 2,
    /// Impulse triggers: a pulse at each upshift (right trigger).
    Shifts = 3,
    /// Impulse triggers: the shake of a damaged engine (right trigger).
    Damage = 4,
    /// Impulse triggers: a pulse on crashes, a sudden loss of speed (both).
    Crashes = 5,
    /// Impulse triggers: a pulse on landing after a jump (both).
    Landings = 6,
    Gunfire = 7,
}

/// Every switch with its `controls.ini` key, in the menu's order.
pub const SOURCES: [(Source, &str); 8] = [
    (Source::Game, "vibration_game"),
    (Source::Braking, "vibration_braking"),
    (Source::Traction, "vibration_traction"),
    (Source::Shifts, "vibration_shifts"),
    (Source::Damage, "vibration_damage"),
    (Source::Crashes, "vibration_crashes"),
    (Source::Landings, "vibration_landings"),
    (Source::Gunfire, "vibration_gunfire"),
];

/// Every switch as it is without a setting: all on but gunfire.
const ALL_ON: u16 = ((1 << SOURCES.len()) - 1) & !(1 << (Source::Gunfire as u8));

/// The strengths now, as `f32` bits of a percentage.
static STRENGTH: AtomicU32 = AtomicU32::new(0x42C8_0000); // 100.0
static TRIGGER: AtomicU32 = AtomicU32::new(0x42C8_0000);
static GUNFIRE: AtomicU32 = AtomicU32::new(50.0f32.to_bits());
static GUNFIRE_DURATION: AtomicU32 = AtomicU32::new(50.0f32.to_bits());
static AIM: AtomicU32 = AtomicU32::new(0.0f32.to_bits());
static VEHICLE: AtomicU32 = AtomicU32::new(50.0f32.to_bits());
static DRIVING: AtomicU32 = AtomicU32::new(0.0f32.to_bits());

fn strength_slot(key: &str) -> Option<&'static AtomicU32> {
    match key {
        STRENGTH_KEY => Some(&STRENGTH),
        TRIGGER_KEY => Some(&TRIGGER),
        GUNFIRE_STRENGTH_KEY => Some(&GUNFIRE),
        GUNFIRE_DURATION_KEY => Some(&GUNFIRE_DURATION),
        AIM_STRENGTH_KEY => Some(&AIM),
        VEHICLE_STRENGTH_KEY => Some(&VEHICLE),
        DRIVING_STRENGTH_KEY => Some(&DRIVING),
        _ => None,
    }
}

pub fn strength_value(key: &str) -> Option<f32> {
    strength_slot(key).map(|at| f32::from_bits(at.load(Ordering::Relaxed)))
}

pub(crate) fn driving_strength() -> f32 {
    f32::from_bits(DRIVING.load(Ordering::Relaxed))
}
/// 50% is stock timing, 0% is half, 100% is twice the stock timing before cadence limits.
pub(crate) fn gunfire_duration() -> f64 {
    let percent = f32::from_bits(GUNFIRE_DURATION.load(Ordering::Relaxed));
    f64::from(if percent <= 50.0 { 0.5 + percent / 100.0 } else { percent / 50.0 })
}

pub(crate) fn aim_strength() -> f32 {
    f32::from_bits(AIM.load(Ordering::Relaxed))
}

pub(crate) fn aim_trigger(level: f32) -> f32 {
    scaled(level.clamp(0.0, 1.0), trigger_strength())
}

/// The switches now, a bit per [`Source`].
static ON: AtomicU16 = AtomicU16::new(ALL_ON);

/// A strength as written (`60`, `60%`): a whole percent from 0 to 100; none
/// when it is not a number.
pub fn parse(text: &str) -> Option<f32> {
    let n = text.trim().trim_end_matches('%').trim().parse::<f32>().ok().filter(|n| n.is_finite())?;
    Some(n.clamp(0.0, FULL).round())
}

/// A switch as written: `1` / `on` / `true` or `0` / `off` / `false`.
pub fn parse_switch(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// A percentage as the file keeps it.
pub fn text(n: f32) -> String {
    format!("{:.0}", n.round())
}

/// The `controls.ini` key of a switch.
pub fn key_of(source: Source) -> &'static str {
    SOURCES.iter().find(|(s, _)| *s == source).map_or("", |(_, k)| k)
}

/// The switch a `controls.ini` key names.
pub fn source_of(key: &str) -> Option<Source> {
    SOURCES.iter().find(|(_, k)| *k == key).map(|(s, _)| *s)
}

/// The grip motors' strength now (percent).
pub fn strength() -> f32 {
    f32::from_bits(STRENGTH.load(Ordering::Relaxed))
}

/// The trigger motors' strength now (percent).
pub fn trigger_strength() -> f32 {
    f32::from_bits(TRIGGER.load(Ordering::Relaxed))
}

/// Whether `source` may make the pads vibrate now.
pub fn on(source: Source) -> bool {
    ON.load(Ordering::Relaxed) & (1 << source as u8) != 0
}

/// Sets one known strength now.
pub fn set_strength(key: &str, percent: f32) {
    if let Some(at) = strength_slot(key) {
        at.store(percent.clamp(0.0, FULL).to_bits(), Ordering::Relaxed);
    }
}

/// Sets one switch now.
pub fn set_on(source: Source, on: bool) {
    let bit = 1 << source as u8;
    if on {
        ON.fetch_or(bit, Ordering::Relaxed);
    } else {
        ON.fetch_and(!bit, Ordering::Relaxed);
    }
}

/// Takes the values of `controls.ini` (`get` reads a key): an absent or bad
/// one is the default.
pub(crate) fn sync(get: impl Fn(&str) -> Option<String>) {
    let (strength, trigger, on) = read(&get);
    STRENGTH.store(strength.to_bits(), Ordering::Relaxed);
    TRIGGER.store(trigger.to_bits(), Ordering::Relaxed);
    ON.store(on, Ordering::Relaxed);
    for (key, default) in STRENGTH_DEFAULTS {
        if key != STRENGTH_KEY && key != TRIGGER_KEY {
            set_strength(key, get(key).as_deref().and_then(parse).unwrap_or(default));
        }
    }
}

/// The strengths and the switches' bits the file's values (`get`) give.
fn read(get: impl Fn(&str) -> Option<String>) -> (f32, f32, u16) {
    let percent = |key| get(key).as_deref().and_then(parse).unwrap_or(FULL);
    let mut on = ALL_ON;
    for (source, key) in SOURCES {
        match get(key).as_deref().and_then(parse_switch) {
            Some(true) => on |= 1 << source as u8,
            Some(false) => on &= !(1 << source as u8),
            None => {}
        }
    }
    (percent(STRENGTH_KEY), percent(TRIGGER_KEY), on)
}

/// A motor level (0 to 1) at `percent`.
pub(crate) fn scaled(level: f32, percent: f32) -> f32 {
    if percent >= FULL { level } else { level * (percent.max(0.0) / FULL) }
}

/// What the game's `SetRumble` asked for (grips low and high, triggers left
/// and right, 0 to 1) as the pads get it: silent with Game rumble off, else
/// each kind of motor at its strength.
pub(crate) fn game_levels(levels: [f32; 4]) -> [f32; 4] {
    game_levels_at(levels, on(Source::Game), strength(), trigger_strength())
}

fn game_levels_at([low, high, left, right]: [f32; 4], game: bool, grips: f32, triggers: f32) -> [f32; 4] {
    if !game {
        return [0.0; 4];
    }
    [scaled(low, grips), scaled(high, grips), scaled(left, triggers), scaled(right, triggers)]
}

/// The gain on a DualSense's haptic sounds: none with Game rumble off, else
/// the grips' strength.
pub(crate) fn haptics_scale() -> f32 {
    if on(Source::Game) { scaled(1.0, strength()) } else { 0.0 }
}

/// A trigger level of the vehicle's feedback (0 to 1) as the trigger motor
/// gets it.
pub(crate) fn vehicle_trigger(level: f32, driving: f32) -> f32 {
    let percent = f32::from_bits(VEHICLE.load(Ordering::Relaxed));
    scaled(vehicle_mix(level, percent, driving), trigger_strength())
}

/// Keep headroom for event feedback above the ordinary pedal feedback.
fn vehicle_mix(event: f32, percent: f32, driving: f32) -> f32 {
    let event = (event * (percent / 50.0)).clamp(0.0, 1.0);
    event + driving.clamp(0.0, 1.0) * (1.0 - event)
}

pub(crate) fn gunfire_trigger(level: f32) -> f32 {
    event_trigger(level, f32::from_bits(GUNFIRE.load(Ordering::Relaxed)), trigger_strength())
}

/// Apply the independent event gain, then respect the master trigger strength and physical ceiling.
fn event_trigger(level: f32, percent: f32, master: f32) -> f32 {
    scaled((level * (percent / 50.0)).clamp(0.0, 1.0), master)
}

#[cfg(test)]
pub(crate) fn reset_for_test() {
    sync(|_| None);
}

/// The tests that change the live values hold this, as they share them.
#[cfg(test)]
pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strengths_parse_as_whole_percents_from_0_to_100() {
        assert_eq!(parse("60"), Some(60.0));
        assert_eq!(parse(" 75% "), Some(75.0));
        assert_eq!(parse("62.4"), Some(62.0));
        assert_eq!(parse("0"), Some(0.0));
        assert_eq!(parse("-5"), Some(0.0));
        assert_eq!(parse("250"), Some(FULL));
        assert_eq!(parse("loud"), None);
        assert_eq!(parse("NaN"), None);
        assert_eq!(text(60.0), "60");
        assert_eq!(text(0.0), "0");
    }

    #[test]
    fn switches_parse_the_usual_spellings() {
        assert_eq!(parse_switch("0"), Some(false));
        assert_eq!(parse_switch(" Off "), Some(false));
        assert_eq!(parse_switch("1"), Some(true));
        assert_eq!(parse_switch("on"), Some(true));
        assert_eq!(parse_switch("maybe"), None);
    }

    #[test]
    fn full_strength_leaves_a_level_alone_and_less_scales_it() {
        assert_eq!(scaled(0.7, FULL), 0.7);
        assert_eq!(scaled(1.0, 0.0), 0.0);
        assert!((scaled(1.0, 40.0) - 0.4).abs() < 1e-6);
        assert!((scaled(0.5, 50.0) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn the_game_levels_scale_each_kind_of_motor_by_its_own_strength() {
        let asked = [1.0, 0.5, 0.8, 0.2];
        assert_eq!(game_levels_at(asked, true, FULL, FULL), asked, "defaults: as before");
        let [low, high, left, right] = game_levels_at(asked, true, 50.0, 25.0);
        assert!((low - 0.5).abs() < 1e-6 && (high - 0.25).abs() < 1e-6, "grips at 50%");
        assert!((left - 0.2).abs() < 1e-6 && (right - 0.05).abs() < 1e-6, "triggers at 25%");
        assert_eq!(game_levels_at(asked, true, 0.0, FULL)[..2], [0.0, 0.0], "grips off, triggers kept");
        assert_eq!(game_levels_at(asked, true, 0.0, FULL)[2..], [0.8, 0.2]);
        assert_eq!(game_levels_at(asked, false, FULL, FULL), [0.0; 4], "game rumble off");
    }

    #[test]
    fn the_file_sets_the_values_and_a_bad_one_is_the_default() {
        let file = |k: &str| match k {
            STRENGTH_KEY => Some("40".to_owned()),
            TRIGGER_KEY => Some("strong".to_owned()),
            "vibration_shifts" => Some("0".to_owned()),
            "vibration_crashes" => Some("off".to_owned()),
            "vibration_game" => Some("what".to_owned()),
            _ => None,
        };
        let (strength, trigger, on) = read(file);
        assert_eq!((strength, trigger), (40.0, FULL));
        assert_eq!(on, ALL_ON & !(1 << Source::Shifts as u8) & !(1 << Source::Crashes as u8));
        assert_eq!(read(|_| None), (FULL, FULL, ALL_ON));
    }

    #[test]
    fn gunfire_is_off_until_the_file_says_on() {
        let bit = 1u16 << Source::Gunfire as u8;
        assert_eq!(read(|_| None).2 & bit, 0);
        let on = read(|key| (key == "vibration_gunfire").then(|| "1".to_string())).2;
        assert_eq!(on, ALL_ON | bit);
        let off = read(|key| (key == "vibration_gunfire").then(|| "0".to_string())).2;
        assert_eq!(off, ALL_ON);
    }

    #[test]
    fn every_switch_has_a_key_and_its_own_bit() {
        let mut bits = 0u16;
        for (source, key) in SOURCES {
            assert_eq!(key_of(source), key);
            assert_eq!(source_of(key), Some(source));
            assert!(key.starts_with("vibration_"));
            assert_eq!(bits & (1 << source as u8), 0, "{key}: shared bit");
            bits |= 1 << source as u8;
        }
        assert_eq!(bits, (1 << SOURCES.len()) - 1);
        assert_eq!(source_of(STRENGTH_KEY), None);
    }

    #[test]
    fn event_strength_has_original_level_at_fifty_and_saturates_at_full() {
        assert_eq!(event_trigger(0.4, 0.0, FULL), 0.0);
        assert_eq!(event_trigger(0.4, 50.0, FULL), 0.4);
        assert_eq!(event_trigger(0.4, 100.0, FULL), 0.8);
        assert_eq!(event_trigger(0.8, 100.0, FULL), 1.0);
        assert_eq!(event_trigger(0.8, 100.0, 50.0), 0.5);
    }

    #[test]
    fn driving_layer_leaves_headroom_for_vehicle_events() {
        assert_eq!(vehicle_mix(0.4, 50.0, 0.0), 0.4);
        assert_eq!(vehicle_mix(0.0, 50.0, 0.25), 0.25);
        let combined = vehicle_mix(0.4, 50.0, 0.25);
        assert!(combined > 0.4 && combined > 0.25 && combined < 1.0);
        assert_eq!(vehicle_mix(0.9, 100.0, 0.9), 1.0);
    }

    #[test]
    fn duration_and_aim_are_independent_of_event_strength() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_for_test();
        assert_eq!(gunfire_duration(), 1.0);
        assert_eq!(aim_strength(), 0.0);
        set_strength(GUNFIRE_STRENGTH_KEY, 100.0);
        assert_eq!(gunfire_duration(), 1.0);
        set_strength(GUNFIRE_DURATION_KEY, 0.0);
        assert_eq!(gunfire_duration(), 0.5);
        set_strength(GUNFIRE_DURATION_KEY, 100.0);
        assert_eq!(gunfire_duration(), 2.0);
        set_strength(AIM_STRENGTH_KEY, 40.0);
        assert_eq!(aim_strength(), 40.0);
        reset_for_test();
    }

    #[test]
    fn extra_strengths_load_independently_and_reset() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_for_test();
        assert_eq!(strength_value(GUNFIRE_STRENGTH_KEY), Some(50.0));
        assert_eq!(strength_value(VEHICLE_STRENGTH_KEY), Some(50.0));
        assert_eq!(driving_strength(), 0.0);
        sync(|key| match key {
            GUNFIRE_STRENGTH_KEY => Some("85".into()),
            VEHICLE_STRENGTH_KEY => Some("bad".into()),
            DRIVING_STRENGTH_KEY => Some("35".into()),
            _ => None,
        });
        assert_eq!(strength_value(GUNFIRE_STRENGTH_KEY), Some(85.0));
        assert_eq!(strength_value(VEHICLE_STRENGTH_KEY), Some(50.0));
        assert_eq!(driving_strength(), 35.0);
        set_strength(VEHICLE_STRENGTH_KEY, 100.0);
        assert_eq!(vehicle_trigger(0.4, 0.0), 0.8);
        assert_eq!(strength_value(GUNFIRE_STRENGTH_KEY), Some(85.0));
        reset_for_test();
    }

    #[test]
    fn live_switches_and_strengths_reach_the_game_and_vehicle_levels() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_for_test();
        assert_eq!(game_levels([1.0; 4]), [1.0; 4]);
        assert_eq!(haptics_scale(), 1.0);
        set_strength(STRENGTH_KEY, 30.0);
        set_strength(TRIGGER_KEY, 60.0);
        let got = game_levels([1.0; 4]);
        assert!((got[0] - 0.3).abs() < 1e-6 && (got[3] - 0.6).abs() < 1e-6, "{got:?}");
        assert!((haptics_scale() - 0.3).abs() < 1e-6);
        assert!((vehicle_trigger(0.5, 0.0) - 0.3).abs() < 1e-6);
        set_on(Source::Game, false);
        assert!(!on(Source::Game) && on(Source::Braking));
        assert_eq!(game_levels([1.0; 4]), [0.0; 4]);
        assert_eq!(haptics_scale(), 0.0);
        assert!((vehicle_trigger(0.5, 0.0) - 0.3).abs() < 1e-6, "vehicle feedback is not the game's");
        set_on(Source::Game, true);
        assert!(on(Source::Game));
        reset_for_test();
    }
}
