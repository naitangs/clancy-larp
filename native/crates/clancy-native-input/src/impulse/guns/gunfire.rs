//! Shots on the right trigger, told from the game's own signals (build b99f876b).
use std::collections::BTreeMap;

const WINDOW_MS: u64 = 300;
const GRACE_MS: u64 = 500;
const AUTOMATIC_MS: u64 = 300;
const FOLLOW_MS: u64 = 1000;
const START: f64 = 0.15;
const END: f64 = 0.05;
const PULLED: f32 = 0.2;
const CLICK_MS: u64 = 40;
const RISE: f64 = 0.08;
const APART_MS: u64 = 50;
const MERGED: f64 = 0.3;
const PERIOD_MS: f64 = 75.0;
const RIFLE_GRIP: f64 = 0.42;
const RIFLE_AMPLITUDE: u8 = 4;
const SHOT_MS: f64 = 50.0;
const SAMPLES_A_MS: f64 = 0.1875;
const DOUBTS: u32 = 3;
const SWING: f64 = 0.25;
const LEAST: f64 = 0.25;
const STRETCH: f64 = 1.8;
const LATE_MS: u64 = 170;
const SHARE: f64 = 0.62;
const FOLLOW: f64 = 0.3;
const TELLING: u32 = 3;
const GRIP_LOUD: f64 = 0.65;
const RIFLE_HERTZ: u8 = 12;
const RIFLE_MS: f64 = 77.0;
const SLOW_MS: f64 = 150.0;
const LOUD_PULSES: f64 = 3.0;
const QUIET_MS: u64 = 300;
const SECOND_KICK_MS: f64 = 60.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gun {
    #[default]
    None,
    Weapon {
        start: u8,
        end: u8,
        strength: u8,
    },
    Vibration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fresh {
    pub count: u32,
    pub sum: f64,
    pub low: f64,
    pub high: f64,
}
impl Fresh {
    pub fn add(&mut self, level: f64) {
        self.join(Fresh {
            count: 1,
            sum: level,
            low: level,
            high: level,
        });
    }
    fn join(&mut self, other: Fresh) {
        if other.count == 0 {
            return;
        }
        if self.count == 0 {
            *self = other;
            return;
        }
        self.count += other.count;
        self.sum += other.sum;
        self.low = self.low.min(other.low);
        self.high = self.high.max(other.high);
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Input {
    pub fresh: Fresh,
    pub ms: u64,
    pub pull: f32,
    pub grip: f64,
    pub gun: Gun,
    pub own: f64,
    pub hertz: u8,
    pub amplitude: u8,
    pub weapon: u32,
    pub effects: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Gains {
    pub foot: f64,
    pub click: f64,
    pub auto: f64,
    pub recoil: f64,
    pub duration: f64,
}

#[derive(Debug, Default)]
pub struct Shots {
    pulled: Option<u64>,
    armed: Option<u64>,
    automatic: Option<u64>,
    recoil: Option<u64>,
    recoil_tail: Option<(u64, f64)>,
    past_break: bool,
    click: Option<(u64, f64)>,
    auto: Option<Auto>,
    guns: BTreeMap<u32, Known>,
    doubts: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Known {
    pub strength: f64,
    pub hertz: u8,
    pub amplitude: u8,
    pub shots: u32,
}

#[derive(Debug)]
struct Auto {
    shot: Option<u64>,
    period: f64,
    low: f64,
    floor: f64,
    quiet_since: u64,
    shots: u32,
    played: Option<u64>,
    beat: Option<f64>,
    gun: u32,
    strength: f64,
    peak: Option<Peak>,
    taken: u64,
    began: u64,
    apart: f64,
    fresh: Fresh,
    beside: f64,
    fresh_at: Option<u64>,
    total: (f64, u32),
    score: f64,
    loud: bool,
    hertz: u8,
    amplitude: u8,
    steady: bool,
    level: f64,
    length: u64,
}
#[derive(Clone, Copy, Debug)]
struct Peak {
    at: u64,
    level: f64,
    pulse: bool,
}
impl Auto {
    fn measure(&mut self, ms: u64, level: f64, pulse: bool) {
        self.settle();
        self.taken = ms;
        self.peak = Some(Peak {
            at: ms,
            level,
            pulse,
        });
    }
    fn settle(&mut self) {
        if let Some(Peak { level, pulse, .. }) = self.peak.take() {
            self.count(level, level >= GRIP_LOUD, pulse);
        }
    }
    fn count(&mut self, peak: f64, loud: bool, pulse: bool) {
        if loud && !self.loud {
            if pulse {
                self.score += 1.0;
                self.loud = self.score >= LOUD_PULSES;
            }
            if !self.loud {
                return;
            }
        } else if !loud {
            self.score = (self.score - 1.0 / 3.0).max(0.0);
        }
        self.strength += (peak - self.strength) * FOLLOW;
        self.total.0 += peak;
        self.total.1 += 1;
    }
}
fn drive(strength: f64, shots: f64, plain: f64, follow: f64) -> (f64, f64) {
    let level = (strength * (shots * SHOT_MS / plain).max(1.0))
        .max(0.01)
        .powf(follow);
    (level.clamp(LEAST, 1.0), level.clamp(1.0, STRETCH))
}
fn within(at: Option<u64>, now: u64, ms: u64) -> bool {
    at.is_some_and(|at| now.saturating_sub(at) <= ms)
}

/// Scale the stock automatic kick without merging neighbouring kicks.
fn kick_duration(apart: f64, stretch: f64, duration: f64) -> u64 {
    let stock = (SECOND_KICK_MS * stretch).min((apart * SHARE).max(SECOND_KICK_MS));
    let ceiling = stock.max(apart * 0.85);
    (stock * duration).clamp(20.0, ceiling.max(20.0)) as u64
}

impl Shots {
    pub(super) fn clear_transient(&mut self) {
        let guns = std::mem::take(&mut self.guns);
        *self = Self { guns, ..Self::default() };
    }

    pub fn update(&mut self, i: &Input, g: &Gains) -> (f64, bool) {
        if i.pull > PULLED {
            self.pulled = Some(i.ms);
        }
        if i.gun != Gun::None {
            self.armed = Some(i.ms);
        }
        if i.gun == Gun::Vibration {
            self.automatic = Some(i.ms);
        }
        let automatic = within(self.automatic, i.ms, AUTOMATIC_MS);
        let fired = within(self.pulled, i.ms, WINDOW_MS)
            && (!i.effects || within(self.armed, i.ms, GRACE_MS))
            && !automatic;
        if let Some(since) = self.recoil
            && (i.grip < END || i.ms.saturating_sub(since) > FOLLOW_MS || automatic)
        {
            self.recoil = None;
        }
        let started = self.recoil.is_none() && fired && i.grip >= START;
        if started {
            self.recoil = Some(i.ms);
        }
        // At 50% retain the existing grip-following recoil exactly. Shorter settings
        // cap its per-shot window; longer settings add a short decaying tail.
        let limit = if g.duration < 1.0 { (FOLLOW_MS as f64 * g.duration.powi(5)) as u64 } else { FOLLOW_MS };
        let recoil = if self.recoil.is_some_and(|at| i.ms.saturating_sub(at) <= limit) {
            i.grip * g.foot
        } else {
            0.0
        };
        if automatic || g.duration <= 1.0 || started {
            self.recoil_tail = None;
        }
        if g.duration > 1.0 && recoil > 0.0 && !automatic {
            self.recoil_tail = Some((i.ms, recoil));
        }
        let tail_ms = (60.0 * (g.duration - 1.0).max(0.0)) as u64;
        let tail = self.recoil_tail.map_or(0.0, |(at, level)| {
            if tail_ms == 0 || i.ms.saturating_sub(at) >= tail_ms { 0.0 }
            else { level * (1.0 - i.ms.saturating_sub(at) as f64 / tail_ms as f64) }
        });
        let recoil = recoil.max(tail);
        let (kick, kicked) = self.kick(i, g, automatic);
        (recoil.max(kick).max(self.click(i, g)), started || kicked)
    }
    fn end(&mut self) {
        let Some(mut a) = self.auto.take() else {
            return;
        };
        a.settle();
        let (sum, count) = a.total;
        if !a.steady || count < TELLING {
            return;
        }
        let mean = sum / f64::from(count);
        let known = self.guns.entry(a.gun).or_insert(Known {
            strength: mean,
            hertz: a.hertz,
            amplitude: a.amplitude,
            shots: 0,
        });
        known.strength += (mean - known.strength) * FOLLOW;
        known.hertz = a.hertz;
        known.amplitude = a.amplitude;
        known.shots = known.shots.saturating_add(count);
    }
    fn kick(&mut self, i: &Input, g: &Gains, automatic: bool) -> (f64, bool) {
        let other = |a: &Auto| i.weapon != 0 && i.gun == Gun::Vibration && a.gun != i.weapon;
        if !automatic || self.auto.as_ref().is_some_and(other) {
            self.end();
        }
        if !automatic {
            return (i.own, false);
        }
        let gun = match (i.weapon, &self.auto) {
            (_, Some(a)) => a.gun,
            (0, None) => u32::from(i.hertz),
            (weapon, None) => weapon,
        };

        let strength = self.guns.get(&gun).map_or_else(
            || match i.amplitude.min(8) {
                0 => RIFLE_GRIP,
                n => RIFLE_GRIP * f64::from(n) / f64::from(RIFLE_AMPLITUDE),
            },
            |known| known.strength,
        );
        let a = self.auto.get_or_insert(Auto {
            shot: None,
            period: PERIOD_MS,
            low: i.grip,
            floor: i.grip,
            quiet_since: i.ms,
            shots: 0,
            played: None,
            beat: None,
            gun,
            strength,
            peak: None,
            taken: i.ms + LATE_MS,
            began: i.ms,
            apart: RIFLE_MS,
            fresh: Fresh::default(),
            beside: 0.0,
            fresh_at: None,
            total: (0.0, 0),
            score: 0.0,
            loud: strength >= GRIP_LOUD,
            hertz: i.hertz,
            amplitude: i.amplitude,
            steady: true,
            level: 0.0,
            length: 0,
        });
        if i.gun == Gun::Vibration && i.hertz != a.hertz {
            a.steady = false;
        }
        if i.gun == Gun::Vibration && i.hertz > 0 {
            a.apart = RIFLE_MS * f64::from(RIFLE_HERTZ) / f64::from(i.hertz.clamp(3, 30));
        }
        let its_own = i.ms >= a.began + LATE_MS && within(self.automatic, i.ms, LATE_MS);
        if its_own && i.fresh.count > 0 && self.doubts < DOUBTS {
            a.peak = None;
            a.fresh_at = Some(i.ms);
            a.fresh.join(i.fresh);
            a.beside = a.beside.max(i.grip);
            if f64::from(a.fresh.count) >= (a.apart * SAMPLES_A_MS).max(3.0) {
                let shot = std::mem::take(&mut a.fresh);
                let beside = std::mem::take(&mut a.beside);
                let mean = shot.sum / f64::from(shot.count);
                if (mean < 0.02 && beside >= START) || mean > beside + 0.25 {
                    self.doubts += 1;
                } else {
                    self.doubts = 0;
                    if beside >= END {
                        a.count(
                            mean * a.apart / SHOT_MS,
                            beside >= GRIP_LOUD,
                            shot.high - shot.low >= SWING,
                        );
                    }
                }
            }
        }
        let at_source = self.doubts < DOUBTS && within(a.fresh_at, i.ms, 100);
        match &mut a.peak {
            Some(p) if i.ms.saturating_sub(p.at) <= APART_MS => p.level = p.level.max(i.grip),
            Some(_) => a.settle(),
            None => (),
        }
        a.floor = a.floor.min(i.grip);
        let (mut shot, mut pulse) = (false, false);
        if within(a.shot, i.ms, APART_MS) {
            a.low = i.grip;
            a.floor = i.grip;
        } else {
            a.low = a.low.min(i.grip);
            let since = a.shot.map(|at| i.ms.saturating_sub(at) as f64);
            if i.grip >= START && i.grip - a.low >= RISE {
                shot = true;
                pulse = true;
            } else if a.floor >= MERGED && since.is_some_and(|gap| gap >= a.period) {
                shot = true;
            }
        }
        if shot {
            if !at_source {
                a.measure(i.ms, i.grip, pulse);
            }
            a.shot = Some(i.ms);
            a.low = i.grip;
            a.floor = i.grip;
        }
        let unmeasured = i.ms.saturating_sub(a.taken) as f64;
        if !at_source
            && i.gun == Gun::Vibration
            && i.grip >= END
            && unmeasured >= (a.period * 2.0).max(120.0)
        {
            a.measure(i.ms, i.grip, false);
        }
        if i.hertz > 0 {
            a.period = RIFLE_MS * f64::from(RIFLE_HERTZ) / f64::from(i.hertz.clamp(3, 20));
        }
        let now = i.ms as f64;
        let beat = a.beat.map_or(now, |at| at + a.period);
        let kicked = i.gun == Gun::Vibration && now >= beat;
        if kicked {
            a.beat = Some(if now - beat < a.period / 2.0 {
                beat
            } else {
                now
            });
        }
        let mut played = false;
        if kicked {
            a.quiet_since = i.ms;
            a.shots += 1;
            if a.period >= SLOW_MS {
                a.shots = 1;
            }
            played = a.shots % 2 == 1;
            if played {
                a.played = Some(i.ms);
                let shots = if a.period < SLOW_MS { 2.0 } else { 1.0 };
                let apart = a.period * shots;
                let (level, stretch) = drive(a.strength, shots, SECOND_KICK_MS, g.recoil);
                a.level = g.auto * level;
                a.length = kick_duration(apart, stretch, g.duration);
            }
        }
        let level = match a.played {
            Some(at) if i.ms.saturating_sub(at) < a.length => a.level,
            _ if i.ms.saturating_sub(a.quiet_since) > QUIET_MS => i.own,
            _ => 0.0,
        };
        (level, played)
    }
    fn click(&mut self, i: &Input, g: &Gains) -> f64 {
        match i.gun {
            Gun::Weapon {
                start,
                end,
                strength,
            } => {
                if i.pull >= f32::from(end) / 10.0 {
                    if !self.past_break {
                        self.click = Some((i.ms, 0.5 + f64::from(strength.min(8)) / 16.0));
                    }
                    self.past_break = true;
                } else if i.pull < f32::from(start) / 10.0 {
                    self.past_break = false;
                }
            }
            _ => self.past_break = i.pull > PULLED,
        }
        match self.click {
            Some((at, firm)) if i.ms.saturating_sub(at) < CLICK_MS => firm * g.click,
            _ => 0.0,
        }
    }
}


#[cfg(test)]
mod duration_tests {
    use super::*;

    #[test]
    fn automatic_duration_preserves_stock_and_has_a_cadence_limit() {
        assert_eq!(kick_duration(150.0, 1.0, 1.0), 60);
        assert_eq!(kick_duration(150.0, 1.0, 0.5), 30);
        assert_eq!(kick_duration(150.0, 1.0, 2.0), 120);
        assert!(kick_duration(100.0, 1.8, 2.0) < 100);
    }

    #[test]
    fn a_longer_single_shot_has_a_tail_but_stock_does_not() {
        let mut stock = Shots::default();
        let mut longer = Shots::default();
        let mut gains = Gains { foot: 1.0, click: 0.0, auto: 1.0, recoil: 1.0, duration: 1.0 };
        let input = Input { ms: 100, pull: 0.8, grip: 0.75, gun: Gun::Weapon { start: 2, end: 3, strength: 2 }, ..Input::default() };
        assert!(stock.update(&input, &gains).0 > 0.0);
        gains.duration = 2.0;
        assert!(longer.update(&input, &gains).0 > 0.0);
        let quiet = Input { ms: 120, grip: 0.0, ..input };
        assert!(longer.update(&quiet, &gains).0 > 0.0);
        gains.duration = 1.0;
        assert_eq!(stock.update(&quiet, &gains).0, 0.0);
        gains.duration = 2.0;
        assert_eq!(longer.update(&Input { ms: 200, ..quiet }, &gains).0, 0.0);
    }
}
