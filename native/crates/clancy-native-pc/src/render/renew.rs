//! The card's queues are made anew when Windows has put the driver's scratch memory outside the card (`docs/PC_RENDER.md`, "Scratch memory").
//!
//! A program with more values than the card has registers keeps the rest in scratch memory, which the driver makes for each queue: 130 MiB and more. On a full
//! card Windows moves that out too, and nothing of ours can hold it there: the driver takes no priority for it. The few programs that use it are 40 times
//! slower then, a frame takes a quarter of a second, and it stays outside until gigabytes are free, which they never are on a small card. A new queue gets
//! new scratch memory, on the card if there is room for it at that moment.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use super::strayed::WORTH_A_WORD;

/// So many looks one after the other ([`super::strayed`]'s, every three seconds) before anything is done: much comes back by itself.
const LOOKS: u32 = 2;
/// Looks from one time to the next, while it does not help. After the last of them it is not done again until all was well.
const RESTS: [u32; 6] = [3, 5, 10, 20, 40, 100];
/// A frame is slow when it takes so many times as long as frames did before.
const SLOWER: f64 = 1.8;
/// Minimum free card budget required before replacing queues, so driver scratch memory has room to land on the card.
const HEADROOM: u64 = 256 << 20;
/// One that takes less is never slow, and one that takes so long is, if nothing is known of those before (milliseconds).
const QUICK: f64 = 25.0;
const SLOW: f64 = 80.0;

/// What is to be done at the beginning of the next frame that is shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Do {
    Nothing,
    Renew,
    /// The queues of before can go: the new ones have their memory by now.
    LetGo,
}

static NEXT: AtomicU8 = AtomicU8::new(0);
/// Frames shown since the last look, and the microseconds from the one before the first of them to the last.
static FRAMES: AtomicU64 = AtomicU64::new(0);
static TOOK: AtomicU64 = AtomicU64::new(0);

/// A frame is about to be shown: what is to be done before.
pub(super) fn next() -> Do {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    if let Some(before) = LAST.lock().unwrap_or_else(PoisonError::into_inner).replace(now) {
        FRAMES.fetch_add(1, Relaxed);
        TOOK.fetch_add((now - before).as_micros() as u64, Relaxed);
    }
    if NEXT.load(Relaxed) == 0 {
        return Do::Nothing;
    }
    match NEXT.swap(0, Relaxed) {
        1 => Do::Renew,
        2 => Do::LetGo,
        _ => Do::Nothing,
    }
}

/// `CLANCY_NATIVE_RENDER_RENEW=0`: never. `=<n>`: at every n-th look, whether there is a reason or not (for tests).
fn said() -> Option<u32> {
    static SAID: OnceLock<Option<u32>> = OnceLock::new();
    *SAID.get_or_init(|| std::env::var("CLANCY_NATIVE_RENDER_RENEW").ok()?.trim().parse().ok())
}

#[derive(Default)]
pub(super) struct Watch {
    /// Looks at which so much was outside, frames were slow and there was room, one after the other.
    ready: u32,
    /// What a frame takes when it is not slow.
    usual: Option<f64>,
    tries: usize,
    rest: u32,
    /// Looks since a try, while the queues of before are still there.
    kept: bool,
    /// It was said that there is no room.
    full: bool,
    n: u32,
}

impl Watch {
    pub(super) fn look(&mut self, outside: u64, memory: [u64; 2]) {
        let frames = FRAMES.swap(0, Relaxed);
        // (None at all: something is loaded, or the game stands still.)
        let takes = if frames == 0 { 0.0 } else { TOOK.swap(0, Relaxed) as f64 / 1000.0 / frames as f64 };
        let what = match said() {
            Some(0) => Do::Nothing,
            Some(each) => {
                self.n += 1;
                if self.n.is_multiple_of(each) { Do::Renew } else { Do::LetGo }
            }
            None => self.then(outside, memory, takes),
        };
        match what {
            Do::Nothing => {}
            Do::Renew => {
                tracing::warn!(
                    "PC renderer: {} MiB lie outside the card and a frame takes {takes:.0} ms ({:.0} before): its queues are made anew, with scratch memory on the card",
                    outside >> 20,
                    self.usual.unwrap_or_default()
                );
                NEXT.store(1, Relaxed);
            }
            Do::LetGo => {
                // (Not over a renewal nobody has seen to yet: no frame was shown since.)
                let _ = NEXT.compare_exchange(0, 2, Relaxed, Relaxed);
            }
        }
    }

    fn then(&mut self, outside: u64, [used, room]: [u64; 2], takes: f64) -> Do {
        let before = std::mem::take(&mut self.kept);
        let idle = if before { Do::LetGo } else { Do::Nothing };
        self.rest = self.rest.saturating_sub(1);
        let slow = takes >= self.usual.map_or(SLOW, |u| (u * SLOWER).max(QUICK));
        if takes > 0.0 && (!slow || outside < WORTH_A_WORD) {
            self.usual = Some(self.usual.map_or(takes, |u| u * 0.8 + takes * 0.2));
        }
        if outside < WORTH_A_WORD {
            (self.ready, self.tries, self.rest) = (0, 0, 0);
            return idle;
        }
        if !slow || self.tries >= RESTS.len() {
            self.ready = 0;
            return idle;
        }
        // (While a process has more than Windows gives it, or less than the scratch headroom free, all it makes is put outside at once.)
        if used.saturating_add(HEADROOM) > room {
            if !std::mem::replace(&mut self.full, true) {
                tracing::info!(
                    "PC renderer: {} MiB lie outside the card and a frame takes {takes:.0} ms; new queues would find no room there ({} of {} MiB are had)",
                    outside >> 20,
                    used >> 20,
                    room >> 20
                );
            }
            self.ready = 0;
            return idle;
        }
        self.full = false;
        // (Just after something went there is no room yet, though the number says so: new scratch memory was put outside then.)
        self.ready += 1;
        if self.ready < LOOKS || self.rest > 0 {
            return idle;
        }
        self.ready = 0;
        self.rest = RESTS[self.tries];
        self.tries += 1;
        self.kept = true;
        Do::Renew
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;
    const ROOM: [u64; 2] = [6200 * MIB, 7030 * MIB];

    #[test]
    fn queues_are_made_anew_when_scratch_memory_is_outside_and_frames_are_slow() {
        let mut w = Watch::default();
        (0..9).for_each(|_| assert_eq!(w.then(0, ROOM, 25.0), Do::Nothing));
        assert_eq!(w.then(175 * MIB, ROOM, 250.0), Do::Nothing, "it may come back by itself");
        assert_eq!(w.then(175 * MIB, ROOM, 250.0), Do::Renew);
        // The old ones go at the next look, when the new ones have theirs.
        assert_eq!(w.then(0, ROOM, 26.0), Do::LetGo);
        assert_eq!(w.then(0, ROOM, 26.0), Do::Nothing);
        // It may happen again.
        w.then(175 * MIB, ROOM, 250.0);
        assert_eq!(w.then(175 * MIB, ROOM, 250.0), Do::Renew);
    }

    #[test]
    fn what_does_not_slow_the_card_or_has_no_room_is_left_alone() {
        let mut w = Watch::default();
        w.then(0, ROOM, 25.0);
        // Many PCs have 128 MiB outside from the start and lose nothing by it.
        (0..99).for_each(|_| assert_eq!(w.then(128 * MIB, ROOM, 27.0), Do::Nothing));
        // The new memory would be put outside like the old.
        (0..99).for_each(|_| assert_eq!(w.then(175 * MIB, [7040 * MIB, 7030 * MIB], 250.0), Do::Nothing));
        assert_eq!(w.then(175 * MIB, ROOM, 250.0), Do::Nothing, "it may just be going");
        assert_eq!(w.then(175 * MIB, ROOM, 250.0), Do::Renew, "there is room");
    }

    #[test]
    fn it_is_not_done_for_ever_when_it_does_not_help() {
        let mut w = Watch::default();
        w.then(0, ROOM, 25.0);
        let at: Vec<usize> = (0..400).filter(|_| w.then(300 * MIB, ROOM, 90.0) == Do::Renew).collect();
        assert_eq!(at, [1, 4, 9, 19, 39, 79]);
    }

    #[test]
    fn renewal_waits_until_scratch_headroom_is_available() {
        let mut w = Watch::default();
        w.then(0, ROOM, 25.0);
        // Only 130 MiB free (below 256 MiB HEADROOM): do not churn queues.
        assert_eq!(w.then(200 * MIB, [6900 * MIB, 7030 * MIB], 110.0), Do::Nothing);
        assert_eq!(w.then(200 * MIB, [6900 * MIB, 7030 * MIB], 110.0), Do::Nothing);
        // 330 MiB free (above 256 MiB HEADROOM): wait LOOKS (2) observations, then renew.
        assert_eq!(w.then(200 * MIB, [6700 * MIB, 7030 * MIB], 110.0), Do::Nothing);
        assert_eq!(w.then(200 * MIB, [6700 * MIB, 7030 * MIB], 110.0), Do::Renew);
    }
}
