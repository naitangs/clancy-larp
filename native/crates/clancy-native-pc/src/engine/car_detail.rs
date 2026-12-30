//! How far cars keep their detail: the engine has a scale of its own for them, which its object detail distance does not touch, and this answers with that
//! scale times the player's share. Nearer than a car's distances it is drawn from more and finer parts, each a draw of its own; a wreck's loose parts
//! are such parts too, so this is where a street full of wrecks takes its time.
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Release};

use clancy_native_game::hooks::Hooks;

/// The least and the most of the engine's own distance.
pub const LEAST: f32 = 0.1;
pub const MOST: f32 = 1.5;

static SHARE: AtomicU32 = AtomicU32::new(1f32.to_bits());
static PLAYER: AtomicU32 = AtomicU32::new(1f32.to_bits());
static PRESSURE: AtomicU32 = AtomicU32::new(1f32.to_bits());

fn refresh() {
    let player = f32::from_bits(PLAYER.load(std::sync::atomic::Ordering::Acquire));
    let pressure = f32::from_bits(PRESSURE.load(std::sync::atomic::Ordering::Acquire));
    let effective = (player * pressure).clamp(LEAST, MOST);
    SHARE.store(effective.to_bits(), Release);
}

/// The distance as a share of the engine's own (none: its own).
pub fn set(asked: Option<f32>) {
    let share = asked.filter(|s| s.is_finite()).map_or(1.0, |s| s.clamp(LEAST, MOST));
    PLAYER.store(share.to_bits(), Release);
    refresh();
}

/// Dynamic memory-pressure scale (clamped to `0.5..=1.0`, composed with the player's share).
pub(crate) fn set_pressure(scale: f32) {
    if !scale.is_finite() {
        return;
    }
    PRESSURE.store(scale.clamp(0.5, 1.0).to_bits(), Release);
    refresh();
}

super::crowds::times! {
    distance, DISTANCE, SHARE;
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize, hooks: &'static Hooks) -> Result<(), String> {
    const WHAT: &str = "how far cars keep their detail";
    let f = super::known(hooks.car_detail_distance.as_ref(), WHAT)?;
    // SAFETY: by contract.
    unsafe { super::before(base, f, distance as *const () as usize, &DISTANCE, WHAT) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engines_distance_is_multiplied_by_the_share() {
        extern "C" fn engines() -> f32 {
            0.8
        }
        DISTANCE.store(engines as *const () as usize, Release);
        // SAFETY: it calls the function above and answers with a float.
        let now = || unsafe { std::mem::transmute::<extern "C" fn(), extern "C" fn() -> f32>(distance)() };
        let is = |want: f32| assert!((now() - want).abs() < 1e-6, "{} is not {want}", now());
        is(0.8);
        set(Some(0.5));
        is(0.4);
        set(Some(0.0));
        is(0.8 * LEAST);
        set(Some(9.0));
        is(0.8 * MOST);
        set(Some(f32::NAN));
        is(0.8);
        set(Some(0.25));
        set(None);
        is(0.8);
        set(Some(0.8));
        set_pressure(0.7);
        is(0.8 * 0.8 * 0.7);
        set_pressure(f32::NAN);
        is(0.8 * 0.8 * 0.7);
        set_pressure(0.1);
        is(0.8 * 0.8 * 0.5);
        set_pressure(1.0);
        set(None);
        is(0.8);
    }
}
