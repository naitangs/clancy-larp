//! Gunfire on the right trigger of an Xbox pad (build b99f876b).
mod gunfire;
mod rumble;
mod weapon;

use crate::ps5_trigger::Trigger;
use crate::vibration::{self, Source};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

const HOLD_MS: u64 = 3000;
static BASE: AtomicUsize = AtomicUsize::new(0);
static EFFECTS: Mutex<[Option<Trigger>; 2]> = Mutex::new([None; 2]);
static APPLIED_AT: AtomicU64 = AtomicU64::new(0);
static SEEN: AtomicBool = AtomicBool::new(false);
static GRIP: AtomicU64 = AtomicU64::new(0);
static SHOTS: LazyLock<Mutex<(gunfire::Shots, rumble::Source, Option<u32>, bool)>> = LazyLock::new(Default::default);

pub(crate) fn wanted() -> bool {
    super::enabled() && vibration::on(Source::Gunfire)
}
pub(crate) fn begin(base: usize) {
    BASE.store(base, Ordering::Release);
}
pub(crate) fn applied() {
    APPLIED_AT.store(super::now_ms(), Ordering::Release);
}
pub(crate) fn heard(right: bool, effect: Trigger) {
    EFFECTS.lock().unwrap_or_else(PoisonError::into_inner)[usize::from(right)] = Some(effect);
    SEEN.store(true, Ordering::Relaxed);
}
pub(crate) fn grip(low: f32, high: f32) {
    GRIP.store(
        u64::from(low.max(high).clamp(0.0, 1.0).to_bits()),
        Ordering::Relaxed,
    );
}
fn felt(effect: Option<Trigger>, pull: f32, ms: u64) -> f64 {
    let zone = (pull.clamp(0.0, 1.0) * 10.0).min(9.0) as usize;
    let (amplitude, hertz) = match effect {
        Some(Trigger::Vibration {
            position,
            amplitude,
            frequency,
        }) if zone >= usize::from(position) => (amplitude, frequency),
        Some(Trigger::MultiVibration {
            frequency,
            amplitudes,
        }) => (amplitudes[zone], frequency),
        _ => return 0.0,
    };
    if hertz == 0 || (hertz <= 15 && (ms * u64::from(hertz) * 2 / 1000) % 2 == 1) {
        return 0.0;
    }
    f64::from(amplitude.min(8)) / 8.0
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Kick {
    pub left: f32,
    pub right: f32,
}

pub(crate) fn kick(now: u64, vehicle: bool, pull_left: f32, pull: f32) -> Kick {
    let weapon = if !vehicle && wanted() && vibration::on(Source::Game) {
        weapon::held(BASE.load(Ordering::Acquire))
    } else {
        None
    };
    kick_for_weapon(now, vehicle, pull_left, pull, weapon)
}

/// What the left trigger's motor gets while aiming with a firearm: about a
/// tenth of its strength at 30 %, three quarters at 100 %. The steps grow
/// towards the top, as equal ones felt all the same.
fn aim_level(pull: f32, percent: f32) -> f32 {
    if pull > 0.18 { 0.75 * (percent / 100.0).clamp(0.0, 1.0).powf(1.7) * (0.8 + 0.2 * pull.clamp(0.0, 1.0)) } else { 0.0 }
}

fn kick_for_weapon(now: u64, vehicle: bool, pull_left: f32, pull: f32, held: Option<u32>) -> Kick {
    let mut state = SHOTS.lock().unwrap_or_else(PoisonError::into_inner);
    let (shots, source, active, confirmed) = &mut *state;
    let weapon = held.filter(|hash| weapon::can_fire(*hash));
    let heard = !vehicle && wanted() && vibration::on(Source::Game);
    let effects = {
        let held = *EFFECTS.lock().unwrap_or_else(PoisonError::into_inner);
        if now.saturating_sub(APPLIED_AT.load(Ordering::Acquire)) > HOLD_MS {
            [None; 2]
        } else {
            held
        }
    };
    // What the title itself plays on the left trigger, whatever is held.
    let own = Kick {
        left: if heard { felt(effects[0], pull_left, now) as f32 } else { 0.0 },
        right: 0.0,
    };
    if !heard || weapon.is_none() {
        if active.take().is_some() {
            shots.clear_transient();
            *source = Default::default();
            *confirmed = false;
        }
        return own;
    }
    if *active != weapon {
        shots.clear_transient();
        *source = Default::default();
        *active = weapon;
        *confirmed = false;
    }
    let weapon = weapon.unwrap_or(0);
    let (gun, hertz, amplitude) = match effects[1] {
        Some(Trigger::Weapon {
            start,
            end,
            strength,
        }) => (
            gunfire::Gun::Weapon {
                start,
                end,
                strength,
            },
            0,
            0,
        ),
        Some(Trigger::Vibration {
            amplitude,
            frequency,
            ..
        }) => (gunfire::Gun::Vibration, frequency, amplitude),
        Some(Trigger::MultiVibration {
            frequency,
            amplitudes,
        }) => (
            gunfire::Gun::Vibration,
            frequency,
            amplitudes.into_iter().max().unwrap_or(0),
        ),
        _ => (gunfire::Gun::None, 0, 0),
    };
    let base = BASE.load(Ordering::Acquire);
    *confirmed |= weapon::known_firearm(weapon) || gun != gunfire::Gun::None;
    if !*confirmed {
        return own;
    }
    let level = f64::from(f32::from_bits(GRIP.load(Ordering::Relaxed) as u32));
    let fresh = if base == 0 {
        gunfire::Fresh::default()
    } else {
        source.update(base)
    };
    let (shot, _) = shots.update(
        &gunfire::Input {
            fresh,
            ms: now,
            pull,
            grip: level,
            gun,
            own: felt(effects[1], pull, now),
            hertz,
            amplitude,
            weapon,
            effects: SEEN.load(Ordering::Relaxed),
        },
        &gunfire::Gains {
            foot: 1.0,
            click: 0.5,
            auto: 1.0,
            recoil: 1.0,
            duration: vibration::gunfire_duration(),
        },
    );
    Kick {
        left: own.left.max(aim_level(pull_left, vibration::aim_strength())),
        right: shot as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reset() {
        BASE.store(0, Ordering::Release);
        *EFFECTS.lock().unwrap_or_else(PoisonError::into_inner) = [None; 2];
        APPLIED_AT.store(0, Ordering::Release);
        SEEN.store(false, Ordering::Release);
        GRIP.store(0, Ordering::Release);
        *SHOTS.lock().unwrap_or_else(PoisonError::into_inner) = Default::default();
        vibration::reset_for_test();
    }
    #[test]
    fn aim_is_continuous_for_a_firearm_and_stops_when_released_or_holstered() {
        let _lock = vibration::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        vibration::set_on(Source::Gunfire, true);
        let now = crate::impulse::now_ms();
        let gun = Some(0x63701876);
        assert_eq!(kick_for_weapon(now, false, 1.0, 0.0, gun).left, 0.0);
        vibration::set_strength(vibration::AIM_STRENGTH_KEY, 30.0);
        assert!(kick_for_weapon(now, false, 1.0, 0.0, gun).left > 0.0);
        assert!(kick_for_weapon(now + 1000, false, 1.0, 0.0, gun).left > 0.0);
        assert_eq!(kick_for_weapon(now + 1010, false, 0.0, 0.0, gun).left, 0.0);
        assert_eq!(kick_for_weapon(now + 1020, false, 1.0, 1.0, Some(0xa2719263)), Kick::default());
        assert_eq!(kick_for_weapon(now + 1030, false, 1.0, 1.0, None), Kick::default());
        assert_eq!(kick_for_weapon(now + 1040, false, 1.0, 1.0, Some(0x4969611c)), Kick::default());
        vibration::set_strength(vibration::AIM_STRENGTH_KEY, 0.0);
        assert_eq!(kick_for_weapon(now + 1050, false, 1.0, 0.0, gun).left, 0.0);
        reset();
    }

    /// A pad's motor has to be told clearly more for a step to be felt: at
    /// 30, 50 and 100 % of a third of its strength they felt the same.
    #[test]
    fn the_steps_of_the_aim_feedback_differ_enough_to_be_felt() {
        let at = |percent| aim_level(1.0, percent);
        assert_eq!(at(0.0), 0.0);
        assert!((0.08..0.12).contains(&at(30.0)), "{}", at(30.0));
        assert!(at(50.0) >= 2.0 * at(30.0), "{} {}", at(50.0), at(30.0));
        assert!(at(100.0) >= 2.5 * at(50.0) && at(100.0) <= 0.75, "{} {}", at(100.0), at(50.0));
        assert_eq!(aim_level(0.1, 100.0), 0.0);
    }

    #[test]
    fn the_titles_own_left_trigger_stays_whatever_is_held() {
        let _lock = vibration::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        vibration::set_on(Source::Gunfire, true);
        applied();
        let now = crate::impulse::now_ms();
        let left = |held| kick_for_weapon(now, false, 1.0, 0.0, held).left;
        let all = [Some(0x63701876), Some(0xa2719263), Some(0x4969611c), Some(0x1234_5678), None];
        assert_eq!(all.map(left), [0.0; 5]);
        heard(false, Trigger::Vibration { position: 0, amplitude: 6, frequency: 40 });
        assert_eq!(all.map(left), [0.75; 5]);
        // The aim feedback is laid over it: the stronger of the two counts.
        vibration::set_strength(vibration::AIM_STRENGTH_KEY, 100.0);
        assert_eq!(all.map(left), [0.75; 5]);
        heard(false, Trigger::Vibration { position: 0, amplitude: 1, frequency: 40 });
        assert_eq!(left(all[0]), 0.75);
        assert_eq!(left(None), 0.125);
        assert_eq!(kick_for_weapon(now, true, 1.0, 0.0, all[0]), Kick::default());
        reset();
    }

    #[test]
    fn kick_leaves_out_the_titles_own_vibration_between_automatic_kicks() {
        let _lock = vibration::TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        reset();
        vibration::set_on(Source::Gunfire, true);
        let now = crate::impulse::now_ms();
        applied();
        heard(
            true,
            Trigger::Vibration {
                position: 0,
                amplitude: 4,
                frequency: 12,
            },
        );
        assert!(kick_for_weapon(now, false, 0.0, 1.0, Some(0x63701876)).right > 0.0);
        assert_eq!(kick_for_weapon(now + 80, false, 0.0, 1.0, Some(0x63701876)).right, 0.0);
        reset();
    }
    #[test]
    fn kick_returns_nothing_in_a_vehicle() {
        let _lock = vibration::TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        reset();
        vibration::set_on(Source::Gunfire, true);
        let now = crate::impulse::now_ms();
        applied();
        heard(
            false,
            Trigger::Vibration {
                position: 0,
                amplitude: 8,
                frequency: 20,
            },
        );
        heard(
            true,
            Trigger::Vibration {
                position: 0,
                amplitude: 8,
                frequency: 20,
            },
        );
        grip(0.8, 0.8);
        assert_eq!(kick_for_weapon(now, true, 1.0, 1.0, Some(0x63701876)), Kick::default());
        reset();
    }

    #[test]
    fn kick_drives_single_shot_recoil_from_weapon_effect_and_grip_pulse() {
        let _lock = vibration::TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        reset();
        vibration::set_on(Source::Gunfire, true);
        let now = crate::impulse::now_ms();
        applied();
        heard(
            true,
            Trigger::Weapon {
                start: 2,
                end: 3,
                strength: 2,
            },
        );
        grip(0.75, 0.75);
        let out = kick_for_weapon(now, false, 0.0, 1.0, Some(0x63701876));
        assert!(out.right >= 0.75);
        reset();
    }
}
