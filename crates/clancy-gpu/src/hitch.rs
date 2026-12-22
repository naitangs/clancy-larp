//! A line in the log for a frame that took far longer than the frames before it (1.9): when a
//! player says the game stutters, the log says when, how long, and what the card's memory and
//! frame generation were at that moment, and how long the title's threads stood at pipelines
//! being made in it, with the pipelines made meanwhile (1.11). `CLANCY_HITCH_MS` is how long a
//! frame must take to be told (65 ms unless set; 0: none told).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// The frames before one that its own time is set against.
const BEFORE: usize = 30;
/// At least this many of them, or nothing is told (the first frames, after a line was logged).
const FEWEST: usize = 10;
/// Lines told at most this often (a burst of long frames is one line, with a count).
const APART_MS: u64 = 1000;

fn threshold_ms() -> u32 {
    static MS: OnceLock<u32> = OnceLock::new();
    *MS.get_or_init(|| std::env::var("CLANCY_HITCH_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(65))
}

/// The median of the frames before (in microseconds) where `gap` is a hitch at `threshold_ms`:
/// as long as the threshold at least, and the frames before it running at under half of it
/// (a loading screen, or a game that is slow throughout, is not a hitch).
pub(crate) fn hitch(gap: u32, before: &[u32], threshold_ms: u32) -> Option<u32> {
    if threshold_ms == 0 || gap < threshold_ms * 1000 || before.len() < FEWEST {
        return None;
    }
    let mut sorted = before.to_vec();
    sorted.sort_unstable();
    let median = sorted[sorted.len() / 2];
    (median * 2 < threshold_ms * 1000).then_some(median)
}

/// The pipelines' part of a frame: the title's threads' time at pipelines being made, for the
/// waits that ended in it (a wait is counted whole in the frame it ends in; us, summed over
/// threads), and the pipelines created meanwhile, by any thread.
pub(crate) fn pipelines_part(waited_us: u64, made: u64) -> String {
    if waited_us == 0 && made == 0 {
        return "no pipeline waited for or made in it".to_owned();
    }
    format!("the title's threads stood {:.0} ms at pipelines being made in it, {made} made meanwhile", waited_us as f64 / 1e3)
}

/// Title threads' time at pipelines being made (us) and pipelines made, at the last present.
static PIPES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Called with the time between presents just measured (the last of `times`, in microseconds).
pub(crate) fn presented(times: &[u32]) {
    let (waited, made) = crate::pipeline::waited_and_made();
    let pipes = (waited.saturating_sub(PIPES[0].swap(waited, Relaxed)), made.saturating_sub(PIPES[1].swap(made, Relaxed)));
    let Some((&gap, rest)) = times.split_last() else { return };
    let before = &rest[rest.len().saturating_sub(BEFORE)..];
    let Some(median) = hitch(gap, before, threshold_ms()) else { return };
    static START: OnceLock<Instant> = OnceLock::new();
    static LAST: AtomicU64 = AtomicU64::new(0);
    static HELD: AtomicU64 = AtomicU64::new(0);
    let now = START.get_or_init(Instant::now).elapsed().as_millis() as u64 + APART_MS;
    let last = LAST.load(Relaxed);
    if last != 0 && now - last < APART_MS {
        HELD.fetch_add(1, Relaxed);
        return;
    }
    LAST.store(now, Relaxed);
    let held = HELD.swap(0, Relaxed);
    let memory = crate::cardmem::figures().map_or_else(|| "unknown".to_owned(), |f| format!("{} of {} MB", f.used >> 20, f.budget >> 20));
    let generated = crate::dlssfg::generated_each();
    tracing::warn!(
        "hitch: a frame of {:.0} ms where the {} before ran at {:.1} ms (median); the card's memory {memory}; frame \
         generation {}; {}; frame {}{}",
        f64::from(gap) / 1e3,
        before.len(),
        f64::from(median) / 1e3,
        if generated == 0 { "off".to_owned() } else { format!("{generated} generated to each") },
        pipelines_part(pipes.0, pipes.1),
        crate::frame::current(),
        if held > 0 { format!(" ({held} more since the last such line, not told)") } else { String::new() },
    );
}

#[cfg(test)]
mod tests {
    use super::{hitch, pipelines_part};

    #[test]
    fn a_hitch_says_its_pipeline_waits() {
        assert_eq!(pipelines_part(0, 0), "no pipeline waited for or made in it");
        assert_eq!(
            pipelines_part(1_204_600, 37),
            "the title's threads stood 1205 ms at pipelines being made in it, 37 made meanwhile"
        );
        assert_eq!(pipelines_part(0, 3), "the title's threads stood 0 ms at pipelines being made in it, 3 made meanwhile");
    }

    #[test]
    fn only_a_long_frame_among_quick_ones_is_a_hitch() {
        let smooth = [16_700u32; 30];
        assert_eq!(hitch(90_000, &smooth, 65), Some(16_700));
        assert_eq!(hitch(50_000, &smooth, 65), None, "under the threshold");
        assert_eq!(hitch(90_000, &smooth[..5], 65), None, "too few frames before it");
        assert_eq!(hitch(90_000, &[40_000u32; 30], 65), None, "slow throughout: not a hitch");
        assert_eq!(hitch(900_000, &smooth, 0), None, "0: off");
    }
}
