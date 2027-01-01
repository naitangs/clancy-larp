//! The game makes fewer frames while another program's window is in front, if the player wants it so (F1 "Frame limit in the background"). It is one
//! more limit beside the player's own and the screen's ([`super::frames::most`]); the lowest holds.
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::LazyLock;
use std::time::Instant;

/// So often it is looked which window is in front, in milliseconds.
const LOOKS: u64 = 100;

/// Nought: no limit.
static MOST: AtomicU32 = AtomicU32::new(0);
static BEHIND: AtomicBool = AtomicBool::new(false);
/// When it was looked last, in milliseconds from [`START`]; nought: never.
static LOOKED: AtomicU64 = AtomicU64::new(0);
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// At most so many frames a second behind other windows; none: as many as in front.
pub(crate) fn limit(most: Option<u32>) {
    MOST.store(most.unwrap_or(0), Relaxed);
    LOOKED.store(0, Relaxed);
}

/// `itself`: F1's benchmark plays, which measures whatever is in front.
fn holds(limit: u32, itself: bool, behind: impl FnOnce() -> bool) -> Option<u32> {
    (limit > 0 && !itself && behind()).then_some(limit)
}

/// The limit, if it holds now.
pub(super) fn most() -> Option<u32> {
    holds(MOST.load(Relaxed), crate::scene::bench::runs(), behind)
}

fn behind() -> bool {
    let now = START.elapsed().as_millis() as u64 + 1;
    let looked = LOOKED.load(Relaxed);
    if looked == 0 || now.saturating_sub(looked) >= LOOKS {
        LOOKED.store(now, Relaxed);
        let is = !crate::panels::in_front();
        if BEHIND.swap(is, Relaxed) != is {
            tracing::info!("frames: another window is {}", if is { "in front, so the limit for the background holds" } else { "in front no more" });
        }
    }
    BEHIND.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_holds_behind_other_windows_only() {
        assert_eq!(holds(30, false, || true), Some(30));
        assert_eq!(holds(30, false, || false), None);
        assert_eq!(holds(30, true, || true), None, "the benchmark measures");
        assert_eq!(holds(0, false, || unreachable!()), None);
    }
}
