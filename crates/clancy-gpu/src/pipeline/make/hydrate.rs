//! The idle making of pipelines from their blobs (`CLANCY_PSO_IDLE_HYDRATE`,
//! off; `1` turns it on, and only on a PC of more than 32 GiB): graphics
//! pipelines made at the menu for their blob and let go
//! ([`Pending::release_if_unasked`]) are made again from their blob on disk
//! by one worker while the game is in play and nothing else is being made,
//! and kept, so a draw that asks for one later finds it made. Bounded: at
//! most [`MOST_ATTEMPTS`] pipelines and [`BLOB_BYTES`] of blobs a run, one
//! every [`GAP`], and only while the PC's commit headroom, free memory and
//! the card's room allow. A pipeline with no blob on disk is left to its
//! first draw: nothing is compiled here.

use super::super::blobs;
use super::*;

/// The most pipelines a run's pass looks at.
const MOST_ATTEMPTS: usize = 2048;
/// The most bytes of blobs a run's pass reads.
const BLOB_BYTES: usize = 384 << 20;
/// Between two pipelines made.
const GAP: Duration = Duration::from_millis(8);
/// Before the next look when the game is not idle or memory is short.
const RETRY: Duration = Duration::from_millis(500);
/// How long the game is in play (after the menu's hold) before the pass begins.
const IN_PLAY_FOR_MS: u64 = 30_000;

/// Whether the pass runs: more than 32 GiB of RAM and the switch on.
fn enabled(ram_gib: Option<u64>, on: bool) -> bool {
    on && ram_gib.is_some_and(|gib| gib > 32)
}

/// `CLANCY_PSO_IDLE_HYDRATE`. Read once.
fn switch_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| clancy_core::switch::on("CLANCY_PSO_IDLE_HYDRATE"))
}

/// Whether the game is in play a while and no pipeline is waited for, queued or
/// being made anywhere.
fn idle() -> bool {
    let ended = HOLD_ENDED_MS.load(Ordering::Relaxed);
    PHASES_DONE.load(Ordering::Relaxed)
        && !holding_input()
        && ended != 0
        && crate::host::now_ms().saturating_sub(ended) >= IN_PLAY_FOR_MS
        && WAITING.load(Ordering::Relaxed) == 0
        && making_now() == 0
}

/// Whether there is room for more resident pipelines: commit headroom of
/// [`LOW_COMMIT_HEADROOM_BYTES`], 4 GiB of free memory, 1 GiB of the card's.
fn enough_room(commit: Option<u64>, free: Option<u64>, card: Option<u64>) -> bool {
    commit.is_some_and(|c| c >= LOW_COMMIT_HEADROOM_BYTES)
        && free.is_some_and(|f| f >= 4 << 30)
        && card.is_some_and(|c| c >= 1 << 30)
}

/// A pipeline the pass may make: a graphics one (not a quad mask variant)
/// let go after it was made for its blob, asked for by nothing, not made.
fn eligible(p: &Pending) -> bool {
    p.base.is_none()
        && !p.computes()
        && p.warmed.load(Ordering::Relaxed)
        && p.asked.load(Ordering::Relaxed) == u64::MAX
        && p.made.get().is_none()
}

/// One worker's pass.
pub(super) struct Pass {
    /// The candidates, the next at the end; taken at the first idle look.
    pending: Option<Vec<Arc<Pending>>>,
    next: Instant,
    remaining: usize,
    kept: usize,
}

impl Pass {
    fn new() -> Option<Pass> {
        if !enabled(total_ram_gib(), switch_on()) || keep_graphics_pipelines() {
            return None;
        }
        tracing::info!("pipelines: idle making of released ones from their blobs armed (CLANCY_PSO_IDLE_HYDRATE)");
        Some(Pass { pending: None, next: Instant::now() + RETRY, remaining: BLOB_BYTES, kept: 0 })
    }

    fn exhausted(&self) -> bool {
        self.remaining == 0 || self.pending.as_ref().is_some_and(Vec::is_empty)
    }

    fn delay(&self) -> Duration {
        self.next.saturating_duration_since(Instant::now())
    }

    fn postpone(&mut self) {
        self.next = Instant::now() + RETRY;
    }

    /// With room: true once the candidates are taken (a look after this one
    /// claims one). Without the queue's lock.
    fn prepare(&mut self) -> bool {
        self.postpone();
        let commit = SystemCommit::sample().map(|c| c.headroom());
        if !enough_room(commit, crate::host::available_physical_ram(), crate::cardmem::room().1) {
            return false;
        }
        if self.pending.is_some() {
            return true;
        }
        let mut pending: Vec<Arc<Pending>> = {
            let Ok(shared) = SHARED.try_lock() else { return false };
            shared.iter().flat_map(|map| map.values()).filter(|p| eligible(p)).take(MOST_ATTEMPTS * 2).cloned().collect()
        };
        // Mesh pipelines last; the next taken from the end.
        pending.sort_unstable_by(|p, q| {
            let mesh = |p: &Pending| p.shaders.iter().any(|s| s.stage == "mesh");
            mesh(q).cmp(&mesh(p)).then_with(|| p.key.cmp(&q.key))
        });
        if pending.len() > MOST_ATTEMPTS {
            pending.drain(..pending.len() - MOST_ATTEMPTS);
        }
        tracing::info!(candidates = pending.len(), "pipelines: idle making of released ones from their blobs (CLANCY_PSO_IDLE_HYDRATE)");
        self.pending = Some(pending);
        false
    }

    /// The next candidate still free, marked as being made (under the queue's lock).
    fn claim(&mut self) -> Option<Arc<Pending>> {
        let pending = self.pending.as_mut()?;
        while let Some(p) = pending.pop() {
            if p.queue_state.load(Ordering::Relaxed) == NOT_QUEUED && eligible(&p) {
                p.queue_state.store(MAKING, Ordering::Relaxed);
                return Some(p);
            }
        }
        None
    }

    /// Makes `p` from its blob, without the queue's lock: kept if made; if
    /// not, free again, unless a draw asked for it meanwhile, for which it is
    /// made in full now.
    fn make(&mut self, p: &Pending) {
        forget_described();
        let made = blobs::cached_only(&mut self.remaining, idle_for_blob, || {
            HostPipeline::new(&p.shaders, p.graphics.as_deref(), false)
        });
        forget_described();
        self.next = Instant::now() + GAP;
        if let Some(made) = made {
            KEPT_FOR_DRAWS.fetch_add(1, Ordering::Relaxed);
            HYDRATED.fetch_add(1, Ordering::Relaxed);
            let _ = p.made.set(Some(made));
            let (lock, done) = &DONE;
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            done.notify_all();
            drop(_held);
            self.kept += 1;
            if self.kept.is_power_of_two() {
                tracing::info!(kept = self.kept, blob_mb = (BLOB_BYTES - self.remaining) >> 20, "pipelines: made idle from their blobs and kept (CLANCY_PSO_IDLE_HYDRATE)");
            }
            return;
        }
        {
            let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            if p.asked.load(Ordering::Relaxed) == u64::MAX {
                p.queue_state.store(NOT_QUEUED, Ordering::Relaxed);
                return;
            }
        }
        // A draw asked for it while it was being made here: it waits for it.
        p.make();
    }
}

/// [`blobs::cached_only`]'s look between its steps: still idle, but for the
/// pass's own making.
fn idle_for_blob() -> bool {
    let ended = HOLD_ENDED_MS.load(Ordering::Relaxed);
    !holding_input()
        && ended != 0
        && WAITING.load(Ordering::Relaxed) == 0
        && making_now() == 0
}

/// Pipelines the pass made and kept.
pub(crate) static HYDRATED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// This worker's pass: `None` before the first look, `Some(None)` where it has none.
    static PASS: std::cell::RefCell<Option<Option<Pass>>> = const { std::cell::RefCell::new(None) };
}

/// In a worker's wait with nothing to pop (`next`, worker `index` 1 only):
/// a step of the pass, the queue's lock let go around the making. How long
/// to wait before the next look (`None`: no pass, wait to be woken).
pub(super) fn step(
    index: usize,
    mut queue: std::sync::MutexGuard<'static, Queue>,
) -> (std::sync::MutexGuard<'static, Queue>, Option<Duration>) {
    if index != 1 {
        return (queue, None);
    }
    PASS.with_borrow_mut(|slot| {
        let Some(pass) = slot.get_or_insert_with(Pass::new).as_mut() else { return (queue, None) };
        if pass.exhausted() {
            return (queue, None);
        }
        if !pass.delay().is_zero() {
            return (queue, Some(pass.delay()));
        }
        if !idle() {
            pass.postpone();
            return (queue, Some(pass.delay()));
        }
        drop(queue);
        let ready = pass.prepare();
        queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if !ready || WAITING.load(Ordering::Relaxed) != 0 || !idle() {
            return (queue, Some(pass.delay().max(GAP)));
        }
        let Some(p) = pass.claim() else { return (queue, Some(GAP)) };
        drop(queue);
        pass.make(&p);
        let queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        (queue, Some(pass.delay().max(GAP)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On only with the switch and more than 32 GiB; room by commit, free memory and card.
    #[test]
    fn idle_making_by_switch_memory_and_room() {
        assert!(enabled(Some(64), true));
        assert!(!enabled(Some(64), false));
        assert!(!enabled(Some(32), true));
        assert!(!enabled(None, true));
        let gib = |n: u64| Some(n << 30);
        assert!(enough_room(gib(8), gib(4), gib(1)));
        assert!(!enough_room(gib(7), gib(4), gib(1)));
        assert!(!enough_room(gib(8), gib(3), gib(1)));
        assert!(!enough_room(gib(8), gib(4), Some((1 << 30) - 1)));
        assert!(!enough_room(gib(8), gib(4), None));
        assert!(!enough_room(None, gib(4), gib(1)));
    }

    /// A released graphics pipeline nothing asked for is a candidate; one asked for,
    /// made or never released is not.
    #[test]
    fn released_unasked_graphics_pipelines_are_candidates() {
        let p = Pending::new(Vec::new(), None);
        assert!(!eligible(&p), "not released");
        assert!(p.release_if_unasked(false));
        assert!(eligible(&p));
        p.asked.store(7, Ordering::Relaxed);
        assert!(!eligible(&p), "asked for");
        let q = Pending::new(Vec::new(), None);
        assert!(q.release_if_unasked(false));
        let _ = q.made.set(None);
        assert!(!eligible(&q), "made");
    }
}
