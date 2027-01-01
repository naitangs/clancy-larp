//! How far the pipelines are that are made while the game is at its menu (`render/beside.rs`): a card in the middle of the top of the picture, as
//! Clancy has always shown it. Until they are done the game hears no keys, as long as it gets on.
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::f1::i18n;
use super::overlay::card::Says;
use super::{Event, lock, tell};

/// Of fewer nobody is told.
const SHOWN_FROM: u64 = 10;
/// None was made for so long: the player is held no longer, whatever the driver is at.
const STUCK: Duration = Duration::from_secs(180);
/// How often the card is painted anew at most.
const EVERY: Duration = Duration::from_millis(250);

/// How far it is, and since when.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Far {
    made: u64,
    of: u64,
    /// Thousandths of the work, which is what takes the time.
    part: u32,
    /// Minutes, begun ones too.
    left: Option<u32>,
}

impl Far {
    pub(crate) fn new(made: u64, of: u64, part: f32, left: Option<Duration>) -> Far {
        Far { made, of, part: (part.clamp(0.0, 1.0) * 1000.0) as u32, left: left.map(|left| (left.as_secs_f32() / 60.0).ceil().max(1.0) as u32) }
    }
}

struct Now {
    far: Far,
    /// When the last one was made.
    since: Instant,
    painted: Option<Instant>,
}

static NOW: Mutex<Option<Now>> = Mutex::new(None);
static HOLDS: AtomicBool = AtomicBool::new(false);
static SHOWN: Mutex<Option<Far>> = Mutex::new(None);

/// Whether the keys and pads are kept from the game.
pub(crate) fn holds() -> bool {
    HOLDS.load(Relaxed)
}

/// Nothing is counted yet: from here on the player is told that the game waits, all the same.
const QUIET_FOR: Duration = Duration::from_secs(1);

/// While the keys are held and nobody has counted yet: the player sees why, and is let go when that takes too long. `false`: there is no more to look at.
fn uncounted() -> bool {
    let since = match &*lock(&NOW) {
        Some(now) if holds() && now.far.of == 0 => now.since.elapsed(),
        _ => return false,
    };
    if since >= STUCK {
        HOLDS.store(false, Relaxed);
        tracing::warn!("PC renderer: nobody said for {} s which pipelines are missing: the player may go on", STUCK.as_secs());
        show(None);
        return false;
    }
    if since >= QUIET_FOR {
        show(Some(Far::default()));
    }
    true
}

/// It is to be looked at whether something is missing. (`CLANCY_NATIVE_RENDER_HOLD=0`: the player may go on meanwhile.)
pub(crate) fn begins() {
    *lock(&NOW) = Some(Now { far: Far::default(), since: Instant::now(), painted: None });
    HOLDS.store(!std::env::var("CLANCY_NATIVE_RENDER_HOLD").is_ok_and(|v| v.trim() == "0"), Relaxed);
    let watch = || while uncounted() { std::thread::sleep(EVERY) };
    if let Err(why) = std::thread::Builder::new().name("pc-making".into()).spawn(watch) {
        // (Nobody would let the player go.)
        tracing::warn!("PC renderer: a thread: {why}");
        HOLDS.store(false, Relaxed);
    }
}

/// So many are made of so many. In the world (`played`) nobody is told.
pub(crate) fn at(far: Far, played: bool) {
    let mut now = lock(&NOW);
    let Some(now) = now.as_mut() else { return };
    let t = Instant::now();
    if (far.made, far.of) != (now.far.made, now.far.of) {
        now.since = t;
    }
    now.far = far;
    if holds() && (played || t - now.since >= STUCK) {
        HOLDS.store(false, Relaxed);
        if !played {
            tracing::warn!("PC renderer: none of the {} pipelines that are left was made for {} s: the player may go on", far.of - far.made, STUCK.as_secs());
        }
    }
    if far.of == 0 {
        // ([`uncounted`] has the say.)
        return;
    }
    let shown = Some(far).filter(|far| holds() && far.of >= SHOWN_FROM);
    if shown.is_some() && now.painted.is_some_and(|then| t - then < EVERY) {
        return;
    }
    now.painted = Some(t);
    show(shown);
}

/// The player may go on.
pub(crate) fn over() {
    HOLDS.store(false, Relaxed);
    *lock(&NOW) = None;
    show(None);
}

fn show(far: Option<Far>) {
    if std::mem::replace(&mut *lock(&SHOWN), far) != far {
        tell(Event::Changed);
    }
}

/// The card, as it is painted.
#[derive(Default)]
pub(super) struct Card(Option<Far>);

impl Card {
    /// Whether it is another one than before.
    pub(super) fn turn(&mut self) -> bool {
        let far = *lock(&SHOWN);
        std::mem::replace(&mut self.0, far) != far
    }

    pub(super) fn says(&self) -> Option<Says> {
        self.0.map(says)
    }
}

fn says(Far { made, of, part, left }: Far) -> Says {
    let share = part as f32 / 1000.0;
    let known = of > 0;
    let mut hints = vec![i18n::text("making.hint").to_owned()];
    if known {
        // (Its line is there before it is known, or the card would jump.)
        hints.push(left.map_or("\u{a0}".into(), |left| i18n::format("preload.progress.minutes_left", &[&left])));
    }
    Says {
        title: i18n::text("making.title").to_owned(),
        count: if known { format!("{made} / {of}") } else { String::new() },
        percent: if known { format!("{:.0}%", (share * 100.0).floor()) } else { String::new() },
        bar: Some(share),
        hints,
        ..Says::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_how_far_it_is() {
        let half = says(Far::new(1999, 4000, 0.4999, Some(Duration::from_secs(61))));
        assert_eq!((&*half.count, &*half.percent, half.bar), ("1999 / 4000", "49%", Some(0.499)));
        assert!(half.hints.len() == 2 && half.hints[1].contains('2'), "two minutes: {half:?}");
        // The card does not jump when it is known how long it takes.
        assert_eq!(says(Far::new(0, 4000, 0.0, None)).hints.len(), 2);
    }

    /// (One test for all of it: there is one card.)
    #[test]
    fn the_player_is_held_until_it_is_done_or_stands_still() {
        assert!(!holds());
        begins();
        assert!(holds(), "nobody knows yet whether something is missing");
        let at = |made, of, played| super::at(Far::new(made, of, 0.0, None), played);
        at(0, 0, false);
        assert_eq!(*lock(&SHOWN), None);
        // Whoever holds the keys says so, also before anything is counted, and not for ever.
        let ago = |past: Duration| lock(&NOW).as_mut().unwrap().since = Instant::now().checked_sub(past).unwrap();
        ago(QUIET_FOR);
        assert!(uncounted() && *lock(&SHOWN) == Some(Far::default()));
        assert!(!format!("{:?}", says(Far::default())).contains('%'), "no numbers nobody knows");
        ago(STUCK);
        assert!(!uncounted() && !holds() && lock(&SHOWN).is_none());
        over();
        begins();
        at(3, 9, false);
        assert_eq!((holds(), *lock(&SHOWN)), (true, None), "too few to talk about");
        over();
        begins();
        at(5, 4000, false);
        assert_eq!(*lock(&SHOWN), Some(Far::new(5, 4000, 0.0, None)));
        let mut card = Card::default();
        assert!(card.turn() && !card.turn() && card.says().is_some());
        // It stands still.
        lock(&NOW).as_mut().unwrap().since = Instant::now().checked_sub(STUCK).unwrap();
        at(5, 4000, false);
        assert_eq!((holds(), *lock(&SHOWN)), (false, None));
        over();
        // Somebody is in the world already.
        begins();
        at(5, 4000, true);
        assert_eq!((holds(), *lock(&SHOWN)), (false, None));
        over();
        at(6, 4000, false);
        assert_eq!((holds(), *lock(&SHOWN)), (false, None));
    }
}
