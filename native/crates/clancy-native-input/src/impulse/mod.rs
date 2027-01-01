//! The motors an Xbox One or Series pad has in its triggers, which XInput cannot turn: feedback made from the player's vehicle. (Clancy's
//! `impulse.rs`, GPL-3.0-or-later; the model is ImpulseTriggersVI's by okone1995, GPL-3.0-or-later.) The game itself asks for nothing here: this
//! build's code sets its two trigger levels to zero before it hands them on.
//!
//! - left: a light hum while braking, and pulses when the wheels slip or lock under the brakes;
//! - right: wheelspin, sliding sideways, a pulse at each upshift (guessed from the speed), the shake of a damaged engine;
//! - both: a short pulse on impacts and landings.
//!
//! A passenger feels the last alone: the triggers are not the pedals then. What has no gearbox (a bicycle, a boat, an aircraft) shifts none.
//!
//! The four motors go out through Windows.Gaming.Input while exactly one Xbox pad is there, looked at every 12 ms and told when they change (a
//! wireless pad has little room for more), and four times a second while they turn; otherwise the grips stay with whoever
//! reads the pads ([`crate::pads`]). Bluetooth pads may not show Windows their trigger motors. What the vehicle does is read by the program
//! around us, on the game's script thread ([`vehicle`]).
//!
//! `CLANCY_IMPULSE_TRIGGERS=0`: off. `CLANCY_IMPULSE_WHEELS=0`: slip guessed from the body's speed. `CLANCY_IMPULSE_GAIN` (0 to 2, 1): how strong.
//! `CLANCY_IMPULSE_TEST=1`: the motors one after the other, over and over.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Gaming::Input::{Gamepad, GamepadVibration};

use crate::feedback::{Feedback, Motors};
use crate::vibration::{self, Source};
use crate::{frame, pads};

pub(crate) mod guns;
mod wheels;

/// The output period (about 80 Hz) and how often the pad is looked for.
const OUTPUT: Duration = Duration::from_millis(12);
const LOOK_FOR_PAD: Duration = Duration::from_secs(2);
/// Levels that stay as they are go out again after so long, should the pad have missed them; motors that rest are told so a few times and then left
/// alone.
const AGAIN: Duration = Duration::from_millis(250);
const RESTS_TOLD: u32 = 4;
/// Two reports to the pad are at least so far apart: a pad over Bluetooth takes no eighty a second.
const REPORTS_APART: Duration = Duration::from_millis(20);
/// The vehicle's levels end when none came for so long: the game's scripts stand still.
const STALE_MS: u64 = 250;
/// Readings closer than this are one: the game runs its scripts in several parts a frame.
const APART_MS: u64 = 8;

/// An Xbox pad's four motors are ours.
static DRIVING: AtomicBool = AtomicBool::new(false);
static OVER: AtomicBool = AtomicBool::new(false);
/// The vehicle's trigger levels, `f32` bits, and when they came.
/// A zero timestamp means on foot; a paused sample still suppresses gunfire.
static VEHICLE_LT: AtomicU32 = AtomicU32::new(0);
static VEHICLE_RT: AtomicU32 = AtomicU32::new(0);
static VEHICLE_AT: AtomicU64 = AtomicU64::new(0);
/// The grips' motors as the pads are told of them.
static GRIP: Mutex<Motors> = Mutex::new(Motors::NONE);
/// The model's state and the wheels'.
static MODEL: Mutex<(Engine, wheels::Detector)> = Mutex::new((Engine::NEW, wheels::Detector::NEW));
static READ_AT: AtomicU64 = AtomicU64::new(0);

fn asked(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

pub fn enabled() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| asked("CLANCY_IMPULSE_TRIGGERS").is_none_or(|v| v != "0"));
    *ON
}

fn test_mode() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| asked("CLANCY_IMPULSE_TEST").is_some_and(|v| v == "1"));
    *ON
}

fn by_wheels() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| asked("CLANCY_IMPULSE_WHEELS").is_none_or(|v| v != "0"));
    *ON
}

fn gain() -> f32 {
    static GAIN: LazyLock<f32> = LazyLock::new(|| {
        asked("CLANCY_IMPULSE_GAIN").and_then(|v| v.parse::<f32>().ok()).filter(|g| g.is_finite()).map_or(1.0, |g| g.clamp(0.0, 2.0))
    });
    *GAIN
}

fn now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u64
}

fn load(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

/// The motors of the pad in `place` as asked for; whether they are turned here.
pub(crate) fn grip(place: usize, motors: Motors) -> bool {
    if place != 0 {
        return false;
    }
    *GRIP.lock().unwrap_or_else(PoisonError::into_inner) = motors;
    DRIVING.load(Ordering::Acquire)
}

/// What the game's script functions say of the vehicle the player is in.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vehicle {
    pub airborne: bool,
    /// m/s.
    pub speed: f32,
    /// Speed in the vehicle's frame: right, forward, up (m/s).
    pub local: [f32; 3],
    /// 0 to 1.
    pub engine_health: f32,
}

/// Whether [`vehicle`] wants to be told now: only while there is a pad for it, and not again for the same moment.
pub fn wants_vehicle() -> bool {
    if !DRIVING.load(Ordering::Acquire) || test_mode() {
        return false;
    }
    let (now, last) = (now_ms(), READ_AT.load(Ordering::Relaxed));
    now >= last + APART_MS && READ_AT.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
}

/// The vehicle now, `None` on foot, after each of the game's script updates that [`wants_vehicle`] wants.
///
/// # Safety
/// On the game's script thread, after its update; `base` is where the program of our build is mapped.
pub unsafe fn vehicle(base: usize, now: Option<Vehicle>) {
    // The scripts go on behind the map, where the left trigger zooms: nothing is felt of the vehicle there. The model stays as it is, as in the
    // pause menu, where the scripts rest.
    // SAFETY: the caller's promise.
    if unsafe { crate::mouselook::paused(base) } {
        rest(now_ms());
        return;
    }
    // SAFETY: the caller's promise.
    let drives = now.is_some() && unsafe { crate::vehicle::drives(base) };
    // SAFETY: the caller's promise.
    let shifts = drives && unsafe { crate::vehicle::has_gears(base) };
    let pad = frame::pads_now();
    let (throttle, brake) = pedals(drives, pad.right_trigger, pad.left_trigger);
    let mut model = MODEL.lock().unwrap_or_else(PoisonError::into_inner);
    let now_ms = now_ms();
    let sample = now.map_or_else(Sample::default, |v| Sample {
        valid: true,
        airborne: v.airborne,
        speed: v.speed,
        local: v.local,
        engine_health: v.engine_health,
        throttle,
        brake,
        now_ms,
        // SAFETY: the caller's promise.
        slip: if by_wheels() { unsafe { model.1.read(base, throttle, brake, now_ms) } } else { None },
    });
    let (lt, rt) = model.0.update(&sample, &Config::with_gain(gain()).only(|source| vibration::on(source) && felt(drives, shifts, source)));
    let (road_lt, road_rt) = driving_levels(&sample, shifts, model.0.a_long, vibration::driving_strength(), gain());
    // Blend with headroom: strong slip, shifts and impacts rise above the ordinary driving layer without exceeding full output.
    let lt = vibration::vehicle_trigger(lt, road_lt);
    let rt = vibration::vehicle_trigger(rt, road_rt);
    VEHICLE_LT.store(lt.to_bits(), Ordering::Relaxed);
    VEHICLE_RT.store(rt.to_bits(), Ordering::Relaxed);
    VEHICLE_AT.store(vehicle_stamp(now_ms, now.is_some()), Ordering::Relaxed);
}

/// Nothing of the vehicle in the triggers from `now` on.
fn rest(now: u64) {
    VEHICLE_LT.store(0, Ordering::Relaxed);
    VEHICLE_RT.store(0, Ordering::Relaxed);
    VEHICLE_AT.store(vehicle_stamp(now, true), Ordering::Relaxed);
}

/// No vehicle on foot; reserve zero as the absent timestamp.
fn vehicle_stamp(now: u64, present: bool) -> u64 {
    if present { now.max(1) } else { 0 }
}

fn recent_vehicle(now: u64, at: u64) -> bool {
    at != 0 && now.saturating_sub(at) < STALE_MS
}

/// Optional road feedback from pedal input, speed and measured longitudinal acceleration.
/// The engine component at rest is a pedal-based proxy; no engine RPM is read here.
fn driving_levels(s: &Sample, drives_road_vehicle: bool, longitudinal: f32, percent: f32, gain: f32) -> (f32, f32) {
    if !s.valid || !drives_road_vehicle || s.airborne || percent <= 0.0 {
        return (0.0, 0.0);
    }
    let pedal = |pull: f32| ((pull - 0.08) / 0.92).clamp(0.0, 1.0);
    let speed = s.speed.abs();
    let fast = eased(speed, 0.0, 33.0);
    let gas = pedal(s.throttle);
    let brake = pedal(s.brake);
    let strength = (percent / 100.0) * gain;
    let acceleration = eased(longitudinal.abs(), 0.0, 6.0);
    let deceleration = eased(-longitudinal, 0.0, 8.0);
    let lt = brake * (0.12 + 0.24 * fast + 0.10 * deceleration) * strength;
    let engine = gas * (0.35 + 0.15 * fast + 0.18 * acceleration);
    // Subtle road feel in fast coasting; taper it as either pedal is used.
    let coast = 0.10 * eased(speed, 18.0, 35.0) * (1.0 - gas.max(brake));
    let rt = (engine + coast) * strength;
    (lt.clamp(0.0, 1.0), rt.clamp(0.0, 1.0))
}

/// The gas and the brake the triggers are.
fn pedals(drives: bool, right: f32, left: f32) -> (f32, f32) {
    if drives { (right, left) } else { (0.0, 0.0) }
}

/// Whether who sits there feels `source`: what the driver does with the pedals and the wheel, the driver alone, and gears only where there are
/// some (`shifts`).
fn felt(drives: bool, shifts: bool, source: Source) -> bool {
    match source {
        Source::Crashes | Source::Landings => true,
        Source::Shifts => drives && shifts,
        _ => drives,
    }
}

/// The one Xbox pad there is: ours in the first place, and the only one of Windows.Gaming.Input's (the same, then).
fn find_pad() -> Option<Gamepad> {
    if !pads::only_an_xbox_pad() {
        return None;
    }
    let pads = Gamepad::Gamepads().ok()?;
    if pads.Size().ok()? != 1 {
        return None;
    }
    pads.GetAt(0).ok()
}

/// Begins to look for such a pad.
pub(crate) fn start() {
    if !enabled() {
        tracing::info!("impulse triggers: off (CLANCY_IMPULSE_TRIGGERS=0)");
        return;
    }
    if let Err(why) = std::thread::Builder::new().name("input: impulse triggers".into()).spawn(output) {
        tracing::warn!(%why, "impulse triggers: off");
    }
}

fn output() {
    let mut pad: Option<Gamepad> = None;
    let mut looked: Option<Instant> = None;
    let mut told: Option<Told> = None;
    let mut refused = false;
    while !OVER.load(Ordering::Acquire) {
        std::thread::sleep(if pad.is_some() { OUTPUT } else { LOOK_FOR_PAD / 4 });
        if looked.is_none_or(|at| at.elapsed() >= LOOK_FOR_PAD) {
            looked = Some(Instant::now());
            let found = find_pad();
            match (&pad, &found) {
                (None, Some(new)) => {
                    // (Its motors may be heard by cable and not without one: the log has to tell which.)
                    let by = new.IsWireless().map_or("it does not say how it is connected", |without| if without { "without a cable" } else { "by cable" });
                    tracing::info!("impulse triggers: an Xbox pad's trigger motors are ours (Windows.Gaming.Input), {by}");
                }
                (Some(old), None) => {
                    let _ = old.SetVibration(GamepadVibration::default());
                    tracing::info!("impulse triggers: no single Xbox pad any more");
                }
                _ => {}
            }
            if pad.is_none() || found.is_none() {
                told = None;
            }
            pad = found;
            DRIVING.store(pad.is_some(), Ordering::Release);
        }
        if let Some(pad) = &pad {
            let (next, now) = (levels(now_ms()), Instant::now());
            let steps = steps(&next);
            if Told::is_due(told.as_ref(), steps, now) {
                told = Some(Told::next(told.as_ref(), steps, now));
                if let Err(why) = pad.SetVibration(next)
                    && !refused
                {
                    refused = true;
                    tracing::warn!(%why, "impulse triggers: Windows refused to turn the pad's motors (said once)");
                }
            }
        }
    }
    // The end: this thread told the pad last, so it says the last word.
    if let Some(pad) = pad {
        let _ = pad.SetVibration(GamepadVibration::default());
    }
    DRIVING.store(false, Ordering::Release);
}

/// What the pad was told last, when, and how often in a row.
#[derive(Clone, Copy)]
struct Told {
    steps: [u8; 4],
    at: Instant,
    times: u32,
}

impl Told {
    fn is_due(last: Option<&Told>, steps: [u8; 4], now: Instant) -> bool {
        let Some(last) = last else { return true };
        let since = now.duration_since(last.at);
        if last.steps != steps {
            return since >= REPORTS_APART;
        }
        since >= AGAIN && (steps != [0; 4] || last.times < RESTS_TOLD)
    }

    fn next(last: Option<&Told>, steps: [u8; 4], now: Instant) -> Told {
        let times = last.filter(|last| last.steps == steps).map_or(1, |last| last.times + 1);
        Told { steps, at: now, times }
    }
}

/// The levels as a pad tells them apart: in hundredths, and nothing only when it is nothing.
fn steps(levels: &GamepadVibration) -> [u8; 4] {
    [levels.LeftMotor, levels.RightMotor, levels.LeftTrigger, levels.RightTrigger].map(|level| (level.clamp(0.0, 1.0) * 100.0).ceil() as u8)
}

/// The motors now. The triggers rest while something of ours has the pad, and with the game's own strength at zero, as the grips do.
fn levels(now: u64) -> GamepadVibration {
    let (low, high, lt, rt) = if test_mode() {
        test_levels(now)
    } else {
        let (low, high) = GRIP.lock().unwrap_or_else(PoisonError::into_inner).speeds();
        let (low, high) = (f32::from(low) / 65535.0, f32::from(high) / 65535.0);
        guns::grip(low, high);
        let heard = frame::pads_are_the_games() && Feedback::current().enabled();
        let vehicle = heard && recent_vehicle(now, VEHICLE_AT.load(Ordering::Relaxed));
        let (mut lt, mut rt) = if vehicle {
            (load(&VEHICLE_LT), load(&VEHICLE_RT))
        } else {
            (0.0, 0.0)
        };
        if heard {
            let pad = frame::pads_now();
            let kick = guns::kick(now, vehicle, pad.left_trigger, pad.right_trigger);
            lt = lt.max(vibration::aim_trigger(kick.left));
            rt = rt.max(vibration::gunfire_trigger(kick.right));
        }
        (low, high, lt, rt)
    };
    let [low, high, lt, rt] = [low, high, lt, rt].map(|level| f64::from(level.clamp(0.0, 1.0)));
    GamepadVibration { LeftMotor: low, RightMotor: high, LeftTrigger: lt, RightTrigger: rt }
}

/// The pad's four motors off, for good; waits a quarter of a second at most.
pub(crate) fn stop() {
    OVER.store(true, Ordering::Release);
    let until = Instant::now() + Duration::from_millis(250);
    while DRIVING.load(Ordering::Acquire) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// `CLANCY_IMPULSE_TEST=1`: grips low and high and triggers left and right, twelve seconds round.
fn test_levels(now: u64) -> (f32, f32, f32, f32) {
    match now % 12_000 {
        0..2_000 => (0.0, 0.0, 1.0, 0.0),
        2_000..4_000 => (0.0, 0.0, 0.0, 1.0),
        4_000..6_000 => (0.0, 0.0, 1.0, 1.0),
        6_000..8_000 => (0.5, 0.5, 0.0, 0.0),
        8_000..10_000 => (1.0, 1.0, 1.0, 1.0),
        _ => (0.0, 0.0, 0.0, 0.0),
    }
}

/// One reading of the player's vehicle.
#[derive(Clone, Copy, Debug, Default)]
struct Sample {
    /// The player is in a vehicle.
    valid: bool,
    airborne: bool,
    /// m/s.
    speed: f32,
    /// Speed in the vehicle's frame: right, forward, up (m/s).
    local: [f32; 3],
    /// 0 to 1.
    engine_health: f32,
    throttle: f32,
    brake: f32,
    now_ms: u64,
    /// The wheels' own slip; none: go by the body.
    slip: Option<wheels::Slip>,
}

/// The feedback's tuning (the defaults of the model this is ported from).
#[derive(Clone, Copy, Debug)]
struct Config {
    gain: f32,
    brake_gain: f32,
    abs_freq_hz: f32,
    abs_min_brake: f32,
    abs_gain: f32,
    abs_min_decel: f32,
    abs_min_slip_deg: f32,
    launch_min_throttle: f32,
    launch_gain: f32,
    launch_min_speed: f32,
    launch_max_speed: f32,
    drift_min_angle: f32,
    drift_gain: f32,
    drift_min_speed: f32,
    wheel_drive_gain: f32,
    wheel_side_gain: f32,
    wheel_abs_gain: f32,
    shift_gain: f32,
    damage_gain: f32,
    impact_gain: f32,
    landing_gain: f32,
    motor_floor: f32,
    max_trigger: f32,
}

impl Config {
    fn with_gain(gain: f32) -> Self {
        Self {
            gain,
            brake_gain: 0.14,
            abs_freq_hz: 15.0,
            abs_min_brake: 0.55,
            abs_gain: 0.25,
            abs_min_decel: 3.0,
            abs_min_slip_deg: 6.0,
            launch_min_throttle: 0.75,
            launch_gain: 0.45,
            launch_min_speed: 1.0,
            launch_max_speed: 22.0,
            drift_min_angle: 8.0,
            drift_gain: 0.55,
            // About 29 km/h: below it a slow vehicle that steers by its rear
            // wheels (a forklift) slides sideways at its centre in every turn.
            drift_min_speed: 8.0,
            wheel_drive_gain: 0.55,
            wheel_side_gain: 0.35,
            wheel_abs_gain: 0.35,
            shift_gain: 0.28,
            damage_gain: 0.22,
            impact_gain: 0.60,
            landing_gain: 0.55,
            motor_floor: 0.08,
            max_trigger: 1.0,
        }
    }

    /// The feedback with the cases switched off in the menu
    /// (`on` says which are on) left out.
    fn only(mut self, on: impl Fn(Source) -> bool) -> Self {
        if !on(Source::Braking) {
            self.brake_gain = 0.0;
            self.abs_gain = 0.0;
            self.wheel_abs_gain = 0.0;
        }
        if !on(Source::Traction) {
            self.launch_gain = 0.0;
            self.drift_gain = 0.0;
            self.wheel_drive_gain = 0.0;
            self.wheel_side_gain = 0.0;
        }
        if !on(Source::Shifts) {
            self.shift_gain = 0.0;
        }
        if !on(Source::Damage) {
            self.damage_gain = 0.0;
        }
        if !on(Source::Crashes) {
            self.impact_gain = 0.0;
        }
        if !on(Source::Landings) {
            self.landing_gain = 0.0;
        }
        self
    }
}

/// A pulse that fades linearly from `strength` to 0 over `[start, end)`.
#[derive(Clone, Copy, Debug, Default)]
struct Pulse {
    start: u64,
    end: u64,
    strength: f32,
}

impl Pulse {
    const NONE: Self = Self { start: 0, end: 0, strength: 0.0 };

    fn at(&self, now: u64) -> f32 {
        if self.end <= self.start || now >= self.end {
            return 0.0;
        }
        let t = (now.saturating_sub(self.start)) as f32 / (self.end - self.start) as f32;
        self.strength * (1.0 - t.clamp(0.0, 1.0))
    }

    fn start(now: u64, ms: u64, strength: f32) -> Self {
        Self { start: now, end: now + ms, strength }
    }
}

/// The vehicle feedback model: trigger levels from successive readings.
#[derive(Clone, Copy, Debug, Default)]
struct Engine {
    have_prev: bool,
    prev_ms: u64,
    prev_speed: f32,
    prev_forward: f32,
    prev_vertical: f32,
    a_long: f32,
    was_air: bool,
    prev_gear: u32,
    abs_phase: f32,
    damage_phase: f32,
    /// The wheels' part of each trigger, eased in and out.
    wheel_lt: f32,
    wheel_rt: f32,
    shift: Pulse,
    impact: Pulse,
    landing: Pulse,
}

/// A gear guessed from the speed (m/s), for upshift pulses.
fn gear_for_speed(speed: f32) -> u32 {
    match speed {
        s if s < 5.0 => 1,
        s if s < 12.0 => 2,
        s if s < 22.0 => 3,
        s if s < 35.0 => 4,
        _ => 5,
    }
}

/// How far below the speed a gear came at it goes again: at a steady speed just there each small sway would be an upshift.
const STAYS: f32 = 0.85;

/// The gear at `speed` after gear `before`.
fn next_gear(speed: f32, before: u32) -> u32 {
    let gear = gear_for_speed(speed);
    if gear < before { gear_for_speed(speed / STAYS).min(before) } else { gear }
}

const TAU: f32 = std::f32::consts::TAU;

/// How far `v` is from `onset` to `full`, 0 to 1, eased at both ends.
fn eased(v: f32, onset: f32, full: f32) -> f32 {
    let t = ((v - onset) / (full - onset)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `now` moved towards `to` over `dt` seconds, with one time constant up and one down.
fn follow(now: f32, to: f32, dt: f32, up: f32, down: f32) -> f32 {
    now + (to - now) * (1.0 - (-dt / if to > now { up } else { down }).exp())
}

impl Engine {
    const NEW: Self = Self {
        have_prev: false,
        prev_ms: 0,
        prev_speed: 0.0,
        prev_forward: 0.0,
        prev_vertical: 0.0,
        a_long: 0.0,
        was_air: false,
        prev_gear: 0,
        abs_phase: 0.0,
        damage_phase: 0.0,
        wheel_lt: 0.0,
        wheel_rt: 0.0,
        shift: Pulse::NONE,
        impact: Pulse::NONE,
        landing: Pulse::NONE,
    };

    fn reset(&mut self) {
        *self = Self::default();
    }

    /// The left and right trigger levels for this reading.
    fn update(&mut self, s: &Sample, c: &Config) -> (f32, f32) {
        if !s.valid {
            self.reset();
            return (0.0, 0.0);
        }
        let [lateral, forward, vertical] = s.local;
        if !self.have_prev {
            *self = Self {
                have_prev: true,
                prev_ms: s.now_ms,
                prev_speed: s.speed,
                prev_forward: forward,
                prev_vertical: vertical,
                was_air: s.airborne,
                prev_gear: gear_for_speed(s.speed),
                ..Self::default()
            };
            return (0.0, 0.0);
        }
        let mut dt = s.now_ms.saturating_sub(self.prev_ms) as f32 / 1000.0;
        if dt <= 0.0001 || dt > 0.15 {
            dt = 1.0 / 60.0;
        }
        self.prev_ms = s.now_ms;

        let speed = s.speed.max(0.0);
        let slip = lateral.abs().atan2(forward.abs().max(2.5)).to_degrees();
        let raw_long = (forward - self.prev_forward) / dt;
        self.a_long += (raw_long.clamp(-60.0, 60.0) - self.a_long) * 0.25;

        let drop = self.prev_speed - speed;
        if !s.airborne && drop > 5.0 {
            self.impact = Pulse::start(s.now_ms, 250, c.impact_gain * (drop / 20.0).clamp(0.3, 1.0));
        }
        if self.was_air && !s.airborne {
            self.landing = Pulse::start(
                s.now_ms,
                180,
                c.landing_gain * (self.prev_vertical.abs() / 15.0).clamp(0.2, 1.0),
            );
        }
        let gear = next_gear(speed, self.prev_gear);
        if gear > self.prev_gear && s.throttle > 0.25 {
            self.shift = Pulse::start(s.now_ms, 120, c.shift_gain * s.throttle);
        }
        self.prev_gear = gear;

        let throttle = s.throttle.clamp(0.0, 1.0);
        let brake = s.brake.clamp(0.0, 1.0);

        // Left: a light hum while braking, and ABS pulses.
        let mut lt = 0.0f32;
        if !s.airborne && brake > 0.18 && speed > 3.0 {
            lt = c.brake_gain * brake;
        }
        // The strength of the ABS pulses: by the wheels' slip, or by how the body slows.
        let abs = if let Some(w) = &s.slip {
            let to = if !s.airborne && brake > 0.1 && speed > 3.0 { eased(w.brake, 0.08, 0.55) } else { 0.0 };
            self.wheel_lt = follow(self.wheel_lt, to, dt, 0.06, 0.12);
            if self.wheel_lt > 0.002 { c.wheel_abs_gain * self.wheel_lt } else { 0.0 }
        } else if !s.airborne
            && brake > c.abs_min_brake
            && speed > 3.0
            && (self.a_long < -c.abs_min_decel || slip > c.abs_min_slip_deg)
        {
            c.abs_gain * brake
        } else {
            0.0
        };
        if abs > 0.0 {
            self.abs_phase += TAU * c.abs_freq_hz.max(1.0) * dt;
            if self.abs_phase > TAU {
                self.abs_phase -= TAU;
            }
            lt = lt.max(abs * (0.5 + 0.5 * self.abs_phase.sin()));
        }

        // Right: launch slip, drift, upshifts and engine damage.
        let mut rt = 0.0f32;
        if let Some(w) = &s.slip {
            let mut to = 0.0f32;
            if !s.airborne && throttle > 0.1 && w.drive > 0.0 {
                let even = ((w.drive - 0.10) / 0.75).clamp(0.0, 1.0);
                // Half as strong from 25 m/s on.
                let fast = 1.0 - 0.5 * eased(speed, 5.0, 25.0);
                to = c.wheel_drive_gain * (0.55 * even + 0.45 * eased(w.drive, 0.10, 0.85)) * fast;
            }
            if !s.airborne && speed > c.drift_min_speed {
                to = to.max(c.wheel_side_gain * eased(w.side, 0.25, 0.75) * (speed / 15.0).clamp(0.0, 1.0));
            }
            self.wheel_rt = follow(self.wheel_rt, to, dt, 0.16, 0.26);
            rt = self.wheel_rt;
        } else {
            (self.wheel_lt, self.wheel_rt) = (0.0, 0.0);
        }
        if s.slip.is_none()
            && !s.airborne
            && throttle > c.launch_min_throttle
            && speed >= c.launch_min_speed
            && speed < c.launch_max_speed
            && self.a_long > 1.0
        {
            rt = rt.max(c.launch_gain * throttle * ((self.a_long - 1.0) / 5.0).clamp(0.0, 1.0));
        }
        if s.slip.is_none() && !s.airborne && speed > c.drift_min_speed && slip > c.drift_min_angle {
            let angle = ((slip - c.drift_min_angle) / (35.0 - c.drift_min_angle).max(1.0)).clamp(0.0, 1.0);
            rt = rt.max(c.drift_gain * angle * (speed / 15.0).clamp(0.0, 1.0));
        }
        if s.engine_health < 0.4 && throttle > 0.1 {
            self.damage_phase += TAU * 9.0 * dt;
            if self.damage_phase > TAU {
                self.damage_phase -= TAU;
            }
            rt = rt.max(
                c.damage_gain * ((0.4 - s.engine_health) / 0.4) * throttle * (0.5 + 0.5 * self.damage_phase.sin()),
            );
        }
        rt = rt.max(self.shift.at(s.now_ms));
        let both = self.impact.at(s.now_ms).max(self.landing.at(s.now_ms));
        lt = lt.max(both);
        rt = rt.max(both);

        self.prev_speed = speed;
        self.prev_forward = forward;
        self.prev_vertical = vertical;
        self.was_air = s.airborne;
        (shape(lt, c), shape(rt, c))
    }
}

/// Gain, a cut-off below 0.02, a floor the motors can be felt at, and the cap.
fn shape(v: f32, c: &Config) -> f32 {
    if v.is_nan() || v <= 0.0 || c.gain <= 0.0 {
        return 0.0;
    }
    let v = v * c.gain;
    if v < 0.02 {
        return 0.0;
    }
    v.max(c.motor_floor).clamp(0.0, c.max_trigger)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn car(ms: u64, speed: f32, forward: f32, lateral: f32, throttle: f32, brake: f32) -> Sample {
        Sample {
            valid: true,
            airborne: false,
            speed,
            local: [lateral, forward, 0.0],
            engine_health: 1.0,
            throttle,
            brake,
            now_ms: ms,
            slip: None,
        }
    }

    fn run(samples: &[Sample]) -> Vec<(f32, f32)> {
        let mut e = Engine::default();
        let c = Config::with_gain(1.0);
        samples.iter().map(|s| e.update(s, &c)).collect()
    }

    #[test]
    fn gunfire_is_blocked_in_a_vehicle_but_not_on_foot() {
        assert!(!recent_vehicle(0, 0));
        let entered = vehicle_stamp(1000, true);
        assert!(recent_vehicle(1010, entered));
        let exited = vehicle_stamp(1020, false);
        assert!(!recent_vehicle(1020, exited));
        let still_on_foot = vehicle_stamp(1030, false);
        assert!(!recent_vehicle(1030, still_on_foot));
        let reentered = vehicle_stamp(1040, true);
        assert!(recent_vehicle(1050, reentered));
        assert!(!recent_vehicle(1040 + STALE_MS, reentered));
    }

    #[test]
    fn driving_layer_is_opt_in_and_tracks_pedals_speed_and_acceleration() {
        let drive = car(1000, 20.0, 20.0, 0.0, 1.0, 0.0);
        assert_eq!(driving_levels(&drive, true, 3.0, 0.0, 1.0), (0.0, 0.0));
        assert_eq!(driving_levels(&drive, false, 3.0, 100.0, 1.0), (0.0, 0.0));
        assert_eq!(driving_levels(&Sample::default(), true, 0.0, 100.0, 1.0), (0.0, 0.0));
        let (lt, rt) = driving_levels(&drive, true, 3.0, 50.0, 1.0);
        assert_eq!(lt, 0.0);
        assert!(rt > 0.2 && rt < 0.4);
        assert!(rt > driving_levels(&drive, true, 0.0, 50.0, 1.0).1);
        assert_eq!(driving_levels(&drive, true, 3.0, 100.0, 0.0), (0.0, 0.0));
        let parked = car(1020, 0.0, 0.0, 0.0, 0.0, 0.0);
        assert_eq!(driving_levels(&parked, true, 0.0, 100.0, 1.0), (0.0, 0.0));
        let rev = car(1030, 0.0, 0.0, 0.0, 0.8, 0.0);
        assert!(driving_levels(&rev, true, 0.0, 100.0, 1.0).1 > 0.2);
        let coast = car(1040, 35.0, 35.0, 0.0, 0.0, 0.0);
        let (lt, rt) = driving_levels(&coast, true, 0.0, 100.0, 1.0);
        assert_eq!(lt, 0.0);
        assert!((rt - 0.10).abs() < 1e-6);
        let braking = car(1050, 20.0, 20.0, 0.0, 0.0, 1.0);
        let (lt, rt) = driving_levels(&braking, true, -4.0, 100.0, 1.0);
        assert!(lt > 0.2);
        assert_eq!(rt, 0.0);
        assert!(lt > driving_levels(&braking, true, 0.0, 100.0, 1.0).0);
        let air = Sample { airborne: true, ..drive };
        assert_eq!(driving_levels(&air, true, 3.0, 100.0, 1.0), (0.0, 0.0));
    }

    #[test]
    fn on_foot_and_the_first_reading_are_silent() {
        assert_eq!(run(&[Sample::default()]), [(0.0, 0.0)]);
        assert_eq!(run(&[car(0, 20.0, 20.0, 0.0, 1.0, 0.0)]), [(0.0, 0.0)]);
    }

    #[test]
    fn steady_cruise_is_silent() {
        let s: Vec<_> = (0..60).map(|i| car(i * 16, 20.0, 20.0, 0.0, 0.3, 0.0)).collect();
        assert!(run(&s).iter().all(|&m| m == (0.0, 0.0)));
    }

    /// How often the right trigger begins to pulse.
    fn pulses(samples: &[Sample]) -> usize {
        run(samples).windows(2).filter(|w| w[1].1 > w[0].1 + 0.05).count()
    }

    /// On the gas at a speed that sways about the one a gear is guessed at: one upshift, not one for every sway. Slowed down well below it, the
    /// next is felt again.
    #[test]
    fn a_speed_that_sways_shifts_up_once() {
        for at in [5.0f32, 12.0, 22.0, 35.0] {
            let sways = |from: u64| (0..100).map(move |i| car((from + i) * 16, at + (i as f32 * 0.2 + 3.5).sin() * 0.3, at, 0.0, 0.5, 0.0));
            assert_eq!(pulses(&sways(0).collect::<Vec<_>>()), 1, "about {at} m/s");
            let slower = (0..30).map(|i| car((100 + i) * 16, at * (1.0 - 0.2 * (i as f32 / 15.0).min(1.0)), at, 0.0, 0.5, 0.0));
            assert_eq!(pulses(&sways(0).chain(slower).chain(sways(130)).collect::<Vec<_>>()), 2, "about {at} m/s, slower between");
        }
    }

    #[test]
    fn what_has_no_gearbox_shifts_none() {
        assert!(felt(true, true, Source::Shifts) && !felt(true, false, Source::Shifts) && !felt(false, true, Source::Shifts));
        assert!(felt(true, false, Source::Braking) && felt(true, false, Source::Traction) && felt(false, false, Source::Crashes));
    }

    #[test]
    fn light_braking_hums_the_left_trigger_only() {
        let s: Vec<_> = (0..10).map(|i| car(i * 16, 20.0, 20.0, 0.0, 0.0, 0.4)).collect();
        let last = *run(&s).last().unwrap();
        // 0.14 x 0.4 is below the floor the motor is felt at, so the floor.
        assert_eq!(last, (0.08, 0.0));
    }

    #[test]
    fn hard_braking_that_slows_the_car_pulses() {
        // 1 m/s lost per 16 ms reading: about 60 m/s² of deceleration.
        let s: Vec<_> =
            (0..40).map(|i| car(i * 16, 30.0 - i as f32, 30.0 - i as f32, 0.0, 0.0, 1.0)).collect();
        let left: Vec<f32> = run(&s).iter().skip(5).map(|m| m.0).collect();
        let (lo, hi) = left.iter().fold((f32::MAX, 0.0f32), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(hi > 0.2 && hi - lo > 0.05, "ABS should pulse: {left:?}");
    }

    #[test]
    fn a_drift_rumbles_the_right_trigger() {
        let s: Vec<_> = (0..10).map(|i| car(i * 16, 15.0, 10.0, 8.0, 0.5, 0.0)).collect();
        let last = *run(&s).last().unwrap();
        assert!(last.1 > 0.2, "{last:?}");
        assert_eq!(last.0, 0.0);
    }

    #[test]
    fn a_slow_turn_sliding_at_the_centre_is_no_drift() {
        // A rear-steered forklift turning at 6 m/s: its centre slides sideways
        // well past the drift angle, with no throttle (the game drives it).
        let s: Vec<_> = (0..30).map(|i| car(i * 16, 6.0, 4.5, 4.0, 0.0, 0.0)).collect();
        assert!(run(&s).iter().all(|&m| m == (0.0, 0.0)), "{:?}", run(&s));
    }

    #[test]
    fn an_impact_pulses_both_and_fades() {
        let mut s: Vec<_> = (0..5).map(|i| car(i * 16, 25.0, 25.0, 0.0, 0.0, 0.0)).collect();
        s.push(car(80, 5.0, 5.0, 0.0, 0.0, 0.0));
        s.push(car(400, 5.0, 5.0, 0.0, 0.0, 0.0));
        let out = run(&s);
        let hit = out[5];
        assert!(hit.0 > 0.5 && hit.1 > 0.5, "{hit:?}");
        assert_eq!(out[6], (0.0, 0.0), "faded after 250 ms");
    }

    #[test]
    fn gain_zero_silences_and_weak_levels_are_cut() {
        let c = Config { gain: 0.0, ..Config::with_gain(1.0) };
        assert_eq!(shape(0.5, &c), 0.0);
        let c = Config::with_gain(1.0);
        assert_eq!(shape(0.01, &c), 0.0);
        assert_eq!(shape(0.03, &c), 0.08, "raised to the floor");
        assert_eq!(shape(2.0, &c), 1.0);
    }

    fn car_in_air(ms: u64, speed: f32, vertical: f32) -> Sample {
        Sample { airborne: true, local: [0.0, speed, vertical], ..car(ms, speed, speed, 0.0, 0.0, 0.0) }
    }

    /// Runs `samples` with only `off` switched off; the peak of each trigger.
    fn peak_without(off: Option<Source>, samples: &[Sample]) -> (f32, f32) {
        let mut e = Engine::default();
        let c = Config::with_gain(1.0).only(|s| Some(s) != off);
        samples.iter().map(|s| e.update(s, &c)).fold((0.0f32, 0.0f32), |(l, r), (a, b)| (l.max(a), r.max(b)))
    }

    /// Each case of the menu silences its own feedback and
    /// no other's.
    #[test]
    fn each_vibration_switch_silences_its_own_case_only() {
        let braking: Vec<_> =
            (0..40).map(|i| car(i * 16, 30.0 - i as f32 * 0.5, 30.0 - i as f32 * 0.5, 0.0, 0.0, 1.0)).collect();
        // Full gas from 1.2 m/s, gaining 0.1 m/s per 16 ms reading (and staying
        // in the first gear the speed gives): wheel spin.
        let launch: Vec<_> =
            (0..30).map(|i| car(i * 16, 1.2 + i as f32 * 0.1, 1.2 + i as f32 * 0.1, 0.0, 1.0, 0.0)).collect();
        let drift: Vec<_> = (0..10).map(|i| car(i * 16, 15.0, 10.0, 8.0, 0.5, 0.0)).collect();
        // Gear 2 to 3 at 12 m/s, on light gas (below the launch's).
        let shift: Vec<_> = (0..6).map(|i| car(i * 16, 11.0 + i as f32 * 0.4, 11.0 + i as f32 * 0.4, 0.0, 0.5, 0.0)).collect();
        let damage: Vec<_> =
            (0..30).map(|i| Sample { engine_health: 0.1, ..car(i * 16, 10.0, 10.0, 0.0, 0.5, 0.0) }).collect();
        let mut crash: Vec<_> = (0..5).map(|i| car(i * 16, 25.0, 25.0, 0.0, 0.0, 0.0)).collect();
        crash.push(car(80, 5.0, 5.0, 0.0, 0.0, 0.0));
        let mut landing: Vec<_> = (0..5).map(|i| car_in_air(i * 16, 20.0, -12.0)).collect();
        landing.push(car(80, 20.0, 20.0, 0.0, 0.0, 0.0));

        let cases: [(Source, &[Sample], bool, bool); 7] = [
            (Source::Braking, &braking, true, false),
            (Source::Traction, &launch, false, true),
            (Source::Traction, &drift, false, true),
            (Source::Shifts, &shift, false, true),
            (Source::Damage, &damage, false, true),
            (Source::Crashes, &crash, true, true),
            (Source::Landings, &landing, true, true),
        ];
        for (source, samples, left, right) in cases {
            let on = peak_without(None, samples);
            assert_eq!((on.0 > 0.0, on.1 > 0.0), (left, right), "{source:?} with every switch on: {on:?}");
            assert_eq!(peak_without(Some(source), samples), (0.0, 0.0), "{source:?} switched off");
            for (other, _) in vibration::SOURCES {
                if other != source && other != Source::Game {
                    assert_eq!(peak_without(Some(other), samples), on, "{other:?} off changes {source:?}");
                }
            }
        }
    }

    /// In a taxi the triggers do something else than drive, and the car brakes and slides by itself.
    #[test]
    fn a_passenger_feels_crashes_and_landings_alone() {
        let peak = |drives: bool, samples: &[Sample]| {
            let mut e = Engine::default();
            let c = Config::with_gain(1.0).only(|s| felt(drives, true, s));
            samples.iter().fold((0.0f32, 0.0f32), |(l, r), s| {
                let (throttle, brake) = pedals(drives, s.throttle, s.brake);
                let (a, b) = e.update(&Sample { throttle, brake, ..*s }, &c);
                (l.max(a), r.max(b))
            })
        };
        let slows: Vec<_> = (0..40).map(|i| car(i * 16, 30.0 - i as f32 * 0.5, 30.0 - i as f32 * 0.5, 0.0, 0.0, 1.0)).collect();
        let locks: Vec<_> =
            slows.iter().map(|s| Sample { slip: Some(wheels::Slip { brake: 1.0, side: 0.8, ..Default::default() }), ..*s }).collect();
        let slides: Vec<_> = (0..10).map(|i| car(i * 16, 15.0, 10.0, 8.0, 1.0, 0.0)).collect();
        let broken: Vec<_> = (0..30).map(|i| Sample { engine_health: 0.1, ..car(i * 16, 10.0, 10.0, 0.0, 1.0, 0.0) }).collect();
        for samples in [&slows, &locks, &slides, &broken] {
            assert_ne!(peak(true, samples), (0.0, 0.0));
            assert_eq!(peak(false, samples), (0.0, 0.0));
        }
        let mut crash: Vec<_> = (0..5).map(|i| car(i * 16, 25.0, 25.0, 0.0, 0.0, 1.0)).collect();
        crash.push(car(80, 5.0, 5.0, 0.0, 0.0, 1.0));
        let mut landing: Vec<_> = (0..5).map(|i| car_in_air(i * 16, 20.0, -12.0)).collect();
        landing.push(car(80, 20.0, 20.0, 0.0, 0.0, 1.0));
        for samples in [&crash, &landing] {
            assert!(peak(false, samples).0 > 0.2 && peak(false, samples).1 > 0.2);
        }
    }

    /// With the wheels read, their slip decides and the body's speed does not.
    #[test]
    fn the_wheels_slip_goes_before_the_bodys_speed() {
        let with = |slip: wheels::Slip, throttle: f32, brake: f32| -> Vec<Sample> {
            (0..60)
                .map(|i| Sample {
                    slip: Some(slip),
                    // Gains speed as a launch does and slides as a drift does, to the body.
                    ..car(i * 16, 10.0 + i as f32 * 0.03, 10.0 + i as f32 * 0.03, 8.0, throttle, brake)
                })
                .collect()
        };
        let grip = wheels::Slip::default();
        assert_eq!(peak_without(None, &with(grip, 1.0, 0.0)), (0.0, 0.0));
        let spin = with(wheels::Slip { drive: 0.8, ..grip }, 1.0, 0.0);
        let slide = with(wheels::Slip { side: 0.8, ..grip }, 0.3, 0.0);
        let lock = with(wheels::Slip { brake: 1.0, ..grip }, 0.0, 1.0);
        for (samples, right) in [(&spin, true), (&slide, true), (&lock, false)] {
            let (l, r) = peak_without(None, samples);
            assert!(if right { r > 0.15 && l == 0.0 } else { l > 0.25 && r == 0.0 }, "{l} {r}");
        }
        assert_eq!(peak_without(Some(Source::Traction), &spin), (0.0, 0.0));
        assert_eq!(peak_without(Some(Source::Traction), &slide), (0.0, 0.0));
        assert_eq!(peak_without(Some(Source::Braking), &lock), (0.0, 0.0));
    }

    #[test]
    fn a_pad_is_told_of_what_it_can_tell_apart() {
        let all = |level: f64| steps(&GamepadVibration { LeftMotor: level, RightMotor: level, LeftTrigger: level, RightTrigger: level });
        assert_eq!((all(0.0), all(1.0), all(2.0)), ([0; 4], [100; 4], [100; 4]));
        assert_eq!(all(0.503), all(0.506), "too little to feel");
        assert_ne!(all(0.001), all(0.0), "a motor that is to rest rests at once");
        let one = GamepadVibration { LeftMotor: 0.1, RightMotor: 0.2, LeftTrigger: 0.3, RightTrigger: 0.4 };
        assert!(steps(&one).windows(2).all(|two| two[0] < two[1]), "each motor in its place");
    }

    #[test]
    fn a_resting_pad_is_left_alone_and_no_pad_is_told_too_often() {
        // Ten seconds of the loop, a look every 12 ms.
        let reports = |levels: &dyn Fn(u64) -> [u8; 4]| {
            let from = Instant::now();
            let (mut told, mut sent) = (None, Vec::new());
            for ms in (0..10_000).step_by(12) {
                let (steps, now) = (levels(ms), from + Duration::from_millis(ms));
                if Told::is_due(told.as_ref(), steps, now) {
                    told = Some(Told::next(told.as_ref(), steps, now));
                    sent.push((ms, steps));
                }
            }
            sent
        };
        assert_eq!(reports(&|_| [0; 4]).len(), RESTS_TOLD as usize);
        assert!((38..=40).contains(&reports(&|_| [50; 4]).len()), "four a second while they turn alike");
        let changing = reports(&|ms| [1 + (ms / 12 % 90) as u8; 4]);
        assert!(changing.len() <= 500 && changing.windows(2).all(|two| two[1].0 - two[0].0 >= 20));
        let stops = reports(&|ms| if ms < 996 { [50; 4] } else { [0; 4] });
        assert!(stops.iter().any(|&(ms, steps)| steps == [0; 4] && ms <= 1_020), "rests within a moment");
    }

    #[test]
    fn the_test_cycle_covers_every_motor() {
        assert_eq!(test_levels(0), (0.0, 0.0, 1.0, 0.0));
        assert_eq!(test_levels(2_500), (0.0, 0.0, 0.0, 1.0));
        assert_eq!(test_levels(9_000), (1.0, 1.0, 1.0, 1.0));
        assert_eq!(test_levels(11_000), (0.0, 0.0, 0.0, 0.0));
    }
}
