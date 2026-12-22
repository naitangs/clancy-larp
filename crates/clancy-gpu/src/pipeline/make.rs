//! Host pipelines are made by workers, from the start on: every pipeline
//! the list of an earlier run names ([`listed`], `super::created`) and
//! every one the title creates is queued at once, and the title is kept at
//! its menu until the queue is empty ([`holding_input`]), with the count
//! across the top of the picture ([`progress`]). Translating a shader and
//! the host driver's compile take from milliseconds to seconds each, and
//! the title draws with any of its 84,000 pipelines with no word before:
//! made at the first draw, each held the title's thread for its making
//! (one run: 1,050 first uses in 19 minutes of driving, 809 made by
//! title threads).
//!
//! A draw or dispatch whose pipeline is still not made (a first run has no
//! list, and the title creates its second batch 23 s before its world)
//! asks for it ahead of the queue and waits ([`ready`]).
//!
//! By default, a graphics pipeline made before any draw asked for it is released as
//! soon as it is made ([`Pending::make`]): what its making leaves is its
//! cached blob on disk (`super::blobs`), compiled if the host had none or
//! refused the one it had, and the first draw with it makes it again from
//! that blob, in milliseconds, on the thread that asks ([`claim`]). Kept
//! alive, each of the 95,000 held its own cache of the driver's code and
//! its SPIR-V in the host's memory for the whole run (11.7 GB resident in
//! one run, the size of the blobs on disk), for the few thousand a
//! session draws with. Set `keep_graphics_pipelines = on` or
//! `CLANCY_KEEP_GRAPHICS_PIPELINES=1` to retain those pipelines through first use.
//!
//! A compute pipeline is kept from its making on, as the title holds its
//! own: it creates each of its few thousand before its world. They are the
//! slowest to make again from a blob, a thread that dispatches with one not
//! made makes it itself, and a dispatch dropped meanwhile loses what later
//! passes and frames read ([`Pending::lasting`]).
//!
//! With `CLANCY_PIPELINE_HOLD=drawn` ([`hold_drawn`]) the title is held only
//! for the pipelines draws and dispatches of earlier runs asked for (the
//! drawn list, `CLANCY_KEEP_DRAWN_PIPELINES`, and the dispatched list),
//! queued ahead of the rest ([`Queue`]'s first lane). The rest is made after
//! the hold, beside the title, by fewer workers at a lower priority
//! ([`role`]).
//!
//! With `CLANCY_DEFER_CACHED_COMPUTE=1`
//! and a supported title watchdog, an existing cached compute pipeline is
//! loaded on first dispatch. Newly compiled compute pipelines stay resident.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

#[path = "make/hydrate.rs"]
mod hydrate;

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Arc<GraphicsState>>,
    queue_state: AtomicU8,
    /// The worker making it now, as its index plus one; 0 while no worker
    /// is ([`Queue::pop`] sets it, the worker clears it when done): whose
    /// priority a thread that waits for it raises ([`boost_maker`]).
    maker: AtomicU32,
    made: OnceLock<Option<HostPipeline>>,
    /// What identifies it across runs (shader containers and state).
    key: String,
    /// The frame a draw or dispatch first asked for it in ([`first_ask`]).
    asked: AtomicU64,
    /// It was made with nothing asking for it and released
    /// ([`Pending::make`]): the title's creation of it queues it no more
    /// ([`queue`]), the first draw or dispatch with it does.
    warmed: AtomicBool,
    /// Created by the title during its world's load (after the menu's hold,
    /// before the render phases): made and kept, since the world draws it
    /// within seconds ([`created`]).
    world: AtomicBool,
    /// Draws and dispatches dropped while it was being made: how many, the
    /// first and the last frame ([`note_dropped`]).
    #[cfg(feature = "diagnostics")]
    dropped: Mutex<Option<(u64, u64, u64)>>,
    /// The frame a budgeted wait first dropped a draw with this pipeline in
    /// (`u64::MAX`: none): the rest of that frame's draws with it are
    /// dropped too, and from the next frame on `ready` waits in full, so a
    /// one-time draw unknown to [`Pending::lasting`] can only be lost in one
    /// frame per pipeline, not forever (#335) ([`dropped_before`]).
    dropped_in: AtomicU64,
    /// The quad mask variant of this one's pipeline ([`Pending::quad_of`]),
    /// made with its graphics state.
    base: Option<Arc<Pending>>,
    /// The frame a draw or dispatch last asked for it in, 0 before any
    /// ([`use_counts`]).
    used: AtomicU64,
    /// Queued in the first lane and not finished ([`FIRST_WAITING`]).
    first: AtomicBool,
    /// One of its shaders draws the title's shadows, by its name
    /// ([`Pending::draws_shadows`]); found at the first look.
    shadow: OnceLock<bool>,
    /// Its pixel program is one of the title's culling passes, by its name
    /// ([`Pending::draws_cull_chain`]); found at the first look.
    cull: OnceLock<bool>,
    /// A draw or dispatch with it was dropped as it will never have a host
    /// pipeline, and that was looked at ([`said_unmade`]).
    unmade_said: AtomicBool,
    /// When its making began ([`now_us`]; 0: not yet), and the driver's
    /// creation call in it (`super::blobs::last_driver_call`): what a long
    /// wait for it says ([`wait_for`]).
    began_us: AtomicU64,
    driver: AtomicU64,
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Arc<GraphicsState>>) -> Pending {
        let described = graphics.as_deref().map(GraphicsState::describe);
        let key = key_of_described(
            shaders.iter().map(|s| (s.stage, s.hash.as_str())),
            described.as_deref().unwrap_or(""),
        );
        Self::with_key(shaders, graphics, key)
    }

    /// [`Pending::new`] for a state whose description is already formatted
    /// (`None`: no state). The key is the same; most of its hash comes from
    /// what `described` keeps ([`Described::key`]).
    pub(crate) fn new_described(
        shaders: Vec<Arc<Shader>>,
        graphics: Option<Arc<GraphicsState>>,
        described: Option<&Described>,
    ) -> Pending {
        let named = shaders.iter().map(|s| (s.stage, s.hash.as_str()));
        let key = match described {
            Some(described) => described.key(named),
            None => key_of_described(named, ""),
        };
        Self::with_key(shaders, graphics, key)
    }

    fn with_key(
        shaders: Vec<Arc<Shader>>,
        graphics: Option<Arc<GraphicsState>>,
        key: String,
    ) -> Pending {
        Pending {
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            maker: AtomicU32::new(0),
            made: OnceLock::new(),
            key,
            asked: AtomicU64::new(u64::MAX),
            warmed: AtomicBool::new(false),
            world: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            dropped: Mutex::new(None),
            dropped_in: AtomicU64::new(u64::MAX),
            base: None,
            used: AtomicU64::new(0),
            first: AtomicBool::new(false),
            shadow: OnceLock::new(),
            cull: OnceLock::new(),
            unmade_said: AtomicBool::new(false),
            began_us: AtomicU64::new(0),
            driver: AtomicU64::new(0),
        }
    }

    /// What the quad mask variant of `base`'s host pipeline is made from
    /// (`super::quad_pipeline`): the same shaders and graphics state, and a key
    /// of its own.
    pub(crate) fn quad_of(base: &Arc<Pending>) -> Pending {
        Pending {
            shaders: base.shaders.clone(),
            graphics: None,
            queue_state: AtomicU8::new(NOT_QUEUED),
            maker: AtomicU32::new(0),
            made: OnceLock::new(),
            key: quad_key(&base.key),
            asked: AtomicU64::new(u64::MAX),
            warmed: AtomicBool::new(false),
            world: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            dropped: Mutex::new(None),
            dropped_in: AtomicU64::new(u64::MAX),
            base: Some(base.clone()),
            used: AtomicU64::new(0),
            first: AtomicBool::new(false),
            shadow: OnceLock::new(),
            cull: OnceLock::new(),
            unmade_said: AtomicBool::new(false),
            began_us: AtomicU64::new(0),
            driver: AtomicU64::new(0),
        }
    }

    /// What identifies it across runs ([`key_of`]).
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Makes the host pipeline, and keeps it if it is a compute pipeline,
    /// if a draw has asked for it or if it cannot be made (which is kept
    /// as the answer); a graphics pipeline nothing has asked for is
    /// released, its blob on disk, and stands as not queued again. That
    /// choice is made under the queue's lock, where a first ask queues it
    /// ([`start`]): an ask before the choice is seen by it, and one after
    /// finds the pipeline not queued.
    ///
    /// A panic in the making (the translator's, ours) is caught here: the
    /// pipeline stands as not made, its waiters are woken, and the worker
    /// goes on with the next one. Uncaught, it ended the worker's thread
    /// with the pipeline never answered, and every thread that waited for
    /// it (a title thread at a draw among them) waited for good.
    fn make(&self) {
        if self.made.get().is_none() {
            self.began_us.store(now_us(), Ordering::Relaxed);
            // A making again does not show the call of the one before.
            self.driver.store(0, Ordering::Relaxed);
            super::blobs::last_driver_call();
        }
        self.guarded(|| self.make_unguarded());
    }

    /// Runs `make`, the making of this pipeline, catching a panic out of it
    /// ([`Pending::panicked`]).
    fn guarded(&self, make: impl FnOnce()) {
        if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(make)) {
            self.panicked(panic.as_ref());
        }
    }

    /// After a panic out of [`Pending::make_unguarded`]: answers the
    /// pipeline (not made, unless it was answered before the panic), drops
    /// what the thread kept of its description and wakes its waiters.
    fn panicked(&self, panic: &(dyn std::any::Any + Send)) {
        let why = super::panic_message(panic);
        forget_described();
        let (lock, done) = &DONE;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let answered_now = self.made.set(None).is_ok();
        done.notify_all();
        tracing::error!(pipeline = %self.key, shaders = ?self.shaders, answered_now, why, "pipeline: making it panicked; it stands as not made");
    }

    fn make_unguarded(&self) {
        if self.made.get().is_some() {
            return;
        }
        // The driver's compiler crashed on this pipeline before: never made,
        // without waking a worker. Ported from RedHex, from eikkapine/jaxe
        // amd 09023980 (clancy #208: amdxc64.dll+0x861b9f).
        if let Some(by_removal) = bad_entry(&self.key) {
            SKIPPED_BAD.fetch_add(1, Ordering::Relaxed);
            if by_removal {
                left_out_by_removal(&self.key);
                tracing::warn!(pipeline = %self.key, shaders = ?self.shaders, "pipeline: not made, it was being made when the device was removed in two runs (warm-bad.txt; CLANCY_WARM_BAD=0: the list is unread)");
            } else {
                tracing::warn!(pipeline = %self.key, shaders = ?self.shaders, "pipeline: not made, the driver's compiler crashed on it before (CLANCY_WARM_BAD=0: the list is unread)");
            }
            let _ = self.made.set(None);
            let (lock, done) = &DONE;
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            done.notify_all();
            return;
        }
        if let Some(why) = left_out(&self.shaders) {
            tracing::info!(pipeline = %self.key, reason = why, "pipeline: left out");
            let _ = self.made.set(None);
            let (lock, done) = &DONE;
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            done.notify_all();
            return;
        }
        let _key = super::blobs::pipeline_key_while(&self.key);
        let host = || {
            let made = match &self.base {
                None => HostPipeline::new(&self.shaders, self.graphics.as_deref(), false),
                Some(base) => {
                    let made = HostPipeline::new(&self.shaders, base.graphics.as_deref(), true);
                    if let Some(p) = &made {
                        tracing::debug!(shaders = ?self.shaders, pixel_stage_added = p.quad_stage, "quad mask variant: made");
                        #[cfg(feature = "diagnostics")]
                        crate::draw::quad_variant_made(p.quad_stage);
                    }
                    made
                }
            };
            // Before it is answered, so a waiter woken by the answer finds it.
            self.driver.store(super::blobs::last_driver_call(), Ordering::Relaxed);
            made
        };
        // A graphics pipeline nothing has asked for is made only for its
        // blob (released below), so not at all when its blob is there
        // already (`super::blobs::unless_on_disk`): at a start after the
        // first, the listed ones were all read and created from their blobs
        // and released again, 102,687 in 43 to 47 s of the menu's hold
        // (two runs: 17 GB of blobs read). A draw asking for it
        // since makes it now; one asking later finds it released.
        // Only defer a cached compute pipeline when dispatch is guaranteed to wait.
        // The heartbeat may not yet be installed when the first warm-up workers start.
        static DEFER_COMPUTE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            std::env::var("CLANCY_DEFER_CACHED_COMPUTE").as_deref() == Ok("1")
        });
        // In resident mode an existing blob must still become a live D3D12
        // object during warmup, including for a quad-mask variant. Graphics
        // pipelines that draws asked for in earlier runs (`drawn-pipelines.txt`)
        // are also kept resident unless opted out or Windows commit headroom is low.
        let compute = self.computes();
        let defer_compute = compute && *DEFER_COMPUTE && HEARTBEAT.load(Ordering::Relaxed) != 0 && waits_for_all();
        let keep_drawn = !compute && keep_drawn_pipeline(&self.key);
        // Loading draw history for the first time can publish a commit pause.
        let commit_low = DRAWN_COMMIT_LOW.load(Ordering::Relaxed);
        // A quad mask variant is kept once made, under the same commit
        // guard as the drawn ones: the runs list a few hundred
        // (`super::created::note_quad`) and make them while the title is
        // held; released there, each was made again at its first draw, and
        // drawn whole with its base pipeline until then ([`ready`]), which
        // shows (dithered clouds flickering).
        let keep_quad = !compute && keeps_quad_variant(self.base.is_some(), commit_low);
        // One the title created during its world's load (`CLANCY_KEEP_WORLD_LOAD`)
        // is made and kept too, as if a draw had asked for it, under the same
        // commit guard as the drawn ones and the quad mask variants.
        let world = !compute && kept_under_commit_guard(self.world.load(Ordering::Relaxed), commit_low);
        let always_keep = (compute && !defer_compute) || keep_graphics_pipelines();
        let guarded = keep_drawn || keep_quad || world;
        let keep_resident = always_keep || kept_under_commit_guard(guarded, commit_low);
        let warming = self.needs_blob_only(keep_resident);
        // A pipeline made only for its blob, whose blob the warm manifest
        // names and is on disk, is passed over without being described
        // (`super::manifest`): no translation, no root signature.
        let expected = if warming { super::manifest::expected(&self.key) } else { None };
        let decision = super::manifest::warm_decision(
            super::manifest::mode(),
            warming,
            expected.is_some(),
            expected.as_deref().is_some_and(super::blobs::on_disk),
        );
        let skip = decision == super::manifest::Warm::Skip;
        let warmed = warm_or_make(
            skip,
            || {
                forget_described();
                let (made, passed) = super::blobs::unless_on_disk(warming, host);
                let name = super::blobs::take_last_name();
                let checked = match (decision, expected.as_deref()) {
                    (super::manifest::Warm::Verify, Some(expected)) => {
                        super::manifest::verified(&self.key, expected, name.as_deref())
                    }
                    _ => true,
                };
                if made.is_some() || passed {
                    super::manifest::note(&self.key, name, super::samplers::take_run_own());
                } else if !checked {
                    super::manifest::forget(&self.key);
                }
                (made, passed)
            },
            || self.release_if_unasked(keep_resident),
            || {
                forget_described();
                let made = host();
                if made.is_some() {
                    let name = super::blobs::take_last_name();
                    super::manifest::note(&self.key, name, super::samplers::take_run_own());
                }
                made
            },
        );
        // Passed over and released: only now is it not made.
        let (passed_over, skipped) = passed_over_counted(skip, warmed.is_none());
        if passed_over {
            super::blobs::PASSED_OVER.fetch_add(1, Ordering::Relaxed);
        }
        if skipped {
            super::manifest::SKIPPED.fetch_add(1, Ordering::Relaxed);
        }
        let Some(made) = warmed else {
            let (lock, done) = &DONE;
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            done.notify_all();
            return;
        };
        // A worker or the progress thread can pause retention while the driver builds.
        // A draw that asked meanwhile still wins under the queue lock in release_if_unasked.
        let keep_finished = always_keep
            || (made.is_some()
                && retain_built_graphics(guarded, &GUARDED_BUILDS, &DRAWN_COMMIT_LOW, refresh_drawn_commit_guard));
        if made.is_none() || !self.release_if_unasked(keep_finished) {
            // Before it is published: a draw that finds it made then finds
            // the driver's work on it done too ([`warm_mesh`]).
            if let Some(p) = made.as_ref()
                && mesh_warm_wanted(p.mesh, on_worker(), holding_input(), mesh_warm())
            {
                warm_mesh(p);
            }
            if world && keep_finished && made.is_some() {
                WORLD_LOAD_KEPT.fetch_add(1, Ordering::Relaxed);
            }
            let kept = if compute { &KEPT_COMPUTE } else { &KEPT_FOR_DRAWS };
            kept.fetch_add(u64::from(made.is_some()), Ordering::Relaxed);
            let _ = self.made.set(made);
        } else {
            RELEASED.fetch_add(1, Ordering::Relaxed);
            drop(made);
        }
        {
            let (lock, done) = &DONE;
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            done.notify_all();
        }
        #[cfg(feature = "diagnostics")]
        if let Some((count, first, last)) = self.dropped.lock().unwrap_or_else(|e| e.into_inner()).take() {
            tracing::debug!(
                count,
                first,
                last,
                shaders = %self.named(),
                "pipeline: made after draws or dispatches with it were dropped while it was being made"
            );
        }
    }

    /// Leaves a disk-warmed pipeline available to be queued by its first
    /// draw. An ask racing the warmup observes this change under QUEUE.
    pub(super) fn release_if_unasked(&self, keep_resident: bool) -> bool {
        if keep_resident {
            return false;
        }
        let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if self.asked.load(Ordering::Relaxed) != u64::MAX {
            return false;
        }
        self.warmed.store(true, Ordering::Relaxed);
        self.queue_state.store(NOT_QUEUED, Ordering::Relaxed);
        true
    }

    pub(super) fn needs_blob_only(&self, keep_resident: bool) -> bool {
        !keep_resident && self.asked.load(Ordering::Relaxed) == u64::MAX
    }

    /// What the host driver compiles for it, one key per shader ([`Queue::pop`]):
    /// the shared container (never freed), and the low bit for a quad mask
    /// variant's pixel stage, which is a program of its own.
    fn stage_keys(&self) -> impl Iterator<Item = usize> + '_ {
        let quad = self.base.is_some();
        self.shaders
            .iter()
            .map(move |s| Arc::as_ptr(s) as usize | usize::from(quad && s.stage == "pixel"))
    }

    /// Whether it is a compute pipeline.
    fn computes(&self) -> bool {
        matches!(self.shaders.as_slice(), [only] if only.stage == "compute")
    }

    /// Whether a `drawn` hold makes it before the title gets its input
    /// ([`hold_drawn`]): a graphics pipeline draws of earlier runs asked
    /// for (the drawn list, [`drawn_list`]), a compute pipeline dispatches
    /// of earlier runs asked for, and every compute pipeline while no
    /// dispatch is listed (a list of the builds before this). A dispatch
    /// with a compute pipeline not made waits for it whatever it costs
    /// (what it writes is read by later passes and frames,
    /// [`Pending::lasting`]); with the list those are the few the earlier
    /// runs did not dispatch.
    fn first_lane(&self) -> bool {
        if self.computes() {
            let dispatched = dispatched_list();
            dispatched.is_empty() || dispatched.contains(&self.key)
        } else {
            drawn_before(&self.key)
        }
    }

    /// Whether what a draw or dispatch with it would have written can be
    /// lost for good when it is dropped ([`wait_lasting`]): a dispatch's
    /// results are read by later passes and frames, and the title's
    /// decoration bake draws its characters' skin once, while it loads, and
    /// a far shadow cascade is drawn once and kept, so a caster skipped
    /// there stays missing until the cascade is drawn again
    /// ([`shadow_wait`]), and the pixel passes of the title's culling on the
    /// card build the depth pyramid its culling dispatches read in the same
    /// frame ([`cull_first`]). A quad mask variant of a shadow or culling
    /// pipeline is not: its draw falls back to the base pipeline meanwhile.
    fn lasting(&self) -> bool {
        self.computes()
            || self.shaders.iter().any(|s| crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str()))
            || (self.base.is_none() && shadow_wait() && self.draws_shadows())
            || (self.base.is_none() && cull_first() && self.draws_cull_chain())
    }

    /// Whether one of its shaders draws the title's shadows: its name
    /// ([`entry_name`]) has `Shadow` in it. Found once, at the first look.
    fn draws_shadows(&self) -> bool {
        *self.shadow.get_or_init(|| self.shaders.iter().any(|s| shadow_named(&s.container)))
    }

    /// Whether its pixel program is one of the title's culling passes
    /// ([`cull_chain_named`]). Found once, at the first look.
    fn draws_cull_chain(&self) -> bool {
        *self
            .cull
            .get_or_init(|| self.shaders.iter().any(|s| s.stage == "pixel" && cull_chain_named(&s.container)))
    }

    /// Its shaders with the title's names for them, from their containers.
    fn named(&self) -> String {
        let named: Vec<String> = self
            .shaders
            .iter()
            .map(|s| format!("{} {} {}", s.stage, s.hash, entry_name(&s.container).unwrap_or("?")))
            .collect();
        named.join(", ")
    }
}

/// What identifies a title pipeline across runs: its shaders, by stage and
/// container hash, and a preformatted `GraphicsState::describe()` string.
pub(crate) fn key_of_described<'a>(
    shaders: impl Iterator<Item = (&'a str, &'a str)>,
    described: &str,
) -> String {
    let mut key = blake3::Hasher::new();
    for (stage, hash) in shaders {
        key.update(stage.as_bytes());
        key.update(hash.as_bytes());
    }
    key.update(described.as_bytes());
    key.finalize().to_hex()[..32].to_owned()
}

/// A `GraphicsState::describe()` text that many listed pipelines share, and the part of
/// their [`key_of_described`] hashes that the text alone decides.
///
/// The key hashes the shaders' names, then the text (about 4 KiB). BLAKE3 hashes its input
/// as a tree over 1 KiB chunks: every chunk after the first holds text only, so the subtrees
/// to the right of the path from the root down to the first chunk hash to values that
/// depend only on the text and on how many bytes of names come before it. A catalog has
/// far fewer states than pipelines, so those values are kept here, per length of names,
/// and a key hashes its first chunk and joins it with them. The keys are byte for byte
/// those of `key_of_described`.
pub(crate) struct Described {
    text: String,
    /// (length of the names, the right subtrees' chaining values from the root down).
    /// Single-threaded: the catalog is read on one thread.
    kept: std::cell::RefCell<Vec<(usize, Vec<blake3::hazmat::ChainingValue>)>>,
}

impl Described {
    pub(crate) fn new(text: String) -> Described {
        Described { text, kept: std::cell::RefCell::new(Vec::new()) }
    }

    /// [`key_of_described`] of `shaders` and this text.
    pub(crate) fn key<'a>(
        &self,
        shaders: impl Iterator<Item = (&'a str, &'a str)> + Clone,
    ) -> String {
        use blake3::hazmat::{HasherExt, Mode, merge_subtrees_non_root, merge_subtrees_root};
        const CHUNK: usize = blake3::CHUNK_LEN;
        let text = self.text.as_bytes();
        let names: usize = shaders.clone().map(|(stage, hash)| stage.len() + hash.len()).sum();
        // One chunk in all, or one the names fill: no subtree holds text only.
        if names >= CHUNK || names + text.len() <= CHUNK {
            return key_of_described(shaders, &self.text);
        }
        let mut kept = self.kept.borrow_mut();
        let at = match kept.iter().position(|(n, _)| *n == names) {
            Some(at) => at,
            None => {
                kept.push((names, right_subtrees(names, text)));
                kept.len() - 1
            }
        };
        let mut first = blake3::Hasher::new();
        for (stage, hash) in shaders {
            first.update(stage.as_bytes());
            first.update(hash.as_bytes());
        }
        first.update(&text[..CHUNK - names]);
        let mut left = first.finalize_non_root();
        let (root_right, rights) = kept[at].1.split_first().expect("two chunks or more");
        // Up from the first chunk: the deepest right subtree joins it first.
        for right in rights.iter().rev() {
            left = merge_subtrees_non_root(&left, right, Mode::Hash);
        }
        merge_subtrees_root(&left, root_right, Mode::Hash).to_hex()[..32].to_owned()
    }
}

/// For `names` bytes followed by `text`, more than one chunk in all: the chaining value of
/// every right subtree on the way from the root down to the first chunk, the root's first.
/// Each lies past the first chunk, so it holds no byte of the names.
fn right_subtrees(names: usize, text: &[u8]) -> Vec<blake3::hazmat::ChainingValue> {
    use blake3::hazmat::{HasherExt, left_subtree_len};
    let mut rights = Vec::new();
    let mut len = names + text.len();
    while len > blake3::CHUNK_LEN {
        let left = left_subtree_len(len as u64) as usize;
        let mut right = blake3::Hasher::new();
        right.set_input_offset(left as u64);
        right.update(&text[left - names..len - names]);
        rights.push(right.finalize_non_root());
        len = left;
    }
    rights
}

/// What identifies a title pipeline across runs: its shaders, by stage and
/// container hash, and all its graphics state holds.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn key_of<'a>(shaders: impl Iterator<Item = (&'a str, &'a str)>, graphics: Option<&GraphicsState>) -> String {
    let described = graphics.map(GraphicsState::describe);
    key_of_described(shaders, described.as_deref().unwrap_or(""))
}

/// Whether the title's name of the shader in `container` ([`entry_name`])
/// says it draws shadows: cascaded, cached, local and tiled
/// (`MS_VS_CascadeShadows_draw`, ...).
fn shadow_named(container: &[u8]) -> bool {
    entry_name(container).is_some_and(|n| n.contains("Shadow"))
}

/// `CLANCY_SHADOW_WAIT` (on; `0` or `off` turns it off): a draw of the
/// title's shadows ([`shadow_named`]) whose pipeline is still being made
/// waits for it as a dispatch does ([`Pending::lasting`]), instead of being
/// skipped. The far shadow cascades are drawn once and kept: a caster
/// skipped there stayed missing until the cascade was drawn again (on an
/// RX 7900 XT, 209 draws dropped, `MS_VS_CascadeShadows_draw` among them).
/// The cost: a short hitch the first time such a pipeline is not ready.
fn shadow_wait() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = shadow_wait_for(std::env::var("CLANCY_SHADOW_WAIT").ok().as_deref());
        tracing::info!(on, "pipelines: shadow draws wait for their pipeline, never skipped while it is made (CLANCY_SHADOW_WAIT)");
        on
    })
}

/// [`shadow_wait`] by `CLANCY_SHADOW_WAIT`: on unless `0` or `off`.
fn shadow_wait_for(asked: Option<&str>) -> bool {
    !matches!(asked.map(str::trim), Some("0" | "off"))
}

/// Whether the title's name of the shader in `container` ([`entry_name`])
/// says it is part of its culling on the card: the depth pyramid
/// (`PS_DownsampleMinDepth`, the `HiZ` passes, `CS_DepthPyramid`), the
/// resets of the culling's counts and the culling itself, which the indirect
/// mesh draws of the frame read. A pass of it dropped leaves those draws with
/// another frame's pyramid or counts: objects flicker in and out.
fn cull_chain_named(container: &[u8]) -> bool {
    entry_name(container).is_some_and(|n| cull_chain_bare(bare_name(n)))
}

/// A name of [`entry_name`] without `_Wrapped` and its hash (`_445ed429`).
fn bare_name(name: &str) -> &str {
    let name = name.strip_suffix("_Wrapped").unwrap_or(name);
    match name.rsplit_once('_') {
        Some((head, tail)) if tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_hexdigit()) => head,
        _ => name,
    }
}

/// [`cull_chain_named`] of a bare name ([`bare_name`]).
fn cull_chain_bare(n: &str) -> bool {
    const PARTS: [&str; 10] = [
        "DepthPyramid",
        "DownsampleMinDepth",
        "HiZ",
        "Hiz",
        "BatchCull",
        "CullMeshlets",
        "CulledMeshlet",
        "BatchCSCull",
        "BatchNoCull",
        "CullMaskPass",
    ];
    PARTS.iter().any(|p| n.contains(p)) || n == "CS_Visibility"
}

/// `CLANCY_CULL_FIRST` (on; `0`, `off`, `false` or `no` turns it off): a
/// draw of a pixel pass of the title's culling on the card
/// ([`cull_chain_named`]) whose pipeline is still being made waits for it, as
/// a dispatch does ([`Pending::lasting`]), instead of being skipped. The
/// cost: a short hitch the first time such a pipeline is not ready.
fn cull_first() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = cull_first_for(std::env::var_os("CLANCY_CULL_FIRST").as_deref());
        tracing::info!(on, "pipelines: the culling's pixel passes wait for their pipeline, never skipped while it is made (CLANCY_CULL_FIRST)");
        on
    })
}

/// [`cull_first`] by `CLANCY_CULL_FIRST`: on unless an off word.
fn cull_first_for(value: Option<&std::ffi::OsStr>) -> bool {
    const WORDS: [&str; 8] = ["0", "off", "false", "no", "1", "on", "true", "yes"];
    !matches!(
        clancy_core::switch::word_in("CLANCY_CULL_FIRST", value, &WORDS),
        Some(w) if WORDS[..4].contains(&w)
    )
}

/// The title's name of a shader (`PS_<name>_<hash>_Wrapped`), as its
/// container holds it.
fn entry_name(container: &[u8]) -> Option<&str> {
    const END: &[u8] = b"_Wrapped";
    let end = container.windows(END.len()).position(|w| w == END)? + END.len();
    let start = container[..end]
        .iter()
        .rposition(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        .map_or(0, |i| i + 1);
    std::str::from_utf8(&container[start..end]).ok()
}

/// A draw or dispatch with `p` was dropped while it was being made
/// (diagnostics): its first such drop is said at once, with the shaders'
/// names; how many there were, and in which frames, when it is made. (The
/// frame lines' counts of drops by reason cover one second in five.)
#[cfg(feature = "diagnostics")]
pub(crate) fn note_dropped(p: &Pending) {
    let frame = crate::frame::current();
    let mut dropped = p.dropped.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((count, _, last)) = dropped.as_mut() {
        *count += 1;
        *last = frame;
        return;
    }
    *dropped = Some((1, frame, frame));
    drop(dropped);
    tracing::debug!(
        frame,
        lasting = p.lasting(),
        shaders = %p.named(),
        "pipeline: a draw or dispatch dropped while it is being made (the first with this pipeline)"
    );
}

/// Why a pipeline answered as not made has no host pipeline, for the line of
/// [`said_unmade`]: the driver's compiler crashed on it in an earlier run
/// (`warm-bad.txt`), a rule leaves it out (`left_out`), programs of it that do
/// not translate; else the host refused it or its making panicked (each said
/// at the time with a warning or an error).
fn unmade_reason(warm_bad: bool, left_out: Option<&str>, untranslated: &[String]) -> String {
    if warm_bad {
        "the driver's compiler crashed on it before (warm-bad.txt)".to_owned()
    } else if let Some(why) = left_out {
        format!("left out: {why}")
    } else if !untranslated.is_empty() {
        format!("does not translate: {}", untranslated.join(" + "))
    } else {
        "the host refused it, or its making panicked".to_owned()
    }
}

/// Whether `key` is said for the first time: the title may create one
/// pipeline (one key) as many objects, each with its own [`Pending`].
fn first_of_key(said: &Mutex<BTreeSet<String>>, key: &str) -> bool {
    let mut said = said.lock().unwrap_or_else(|e| e.into_inner());
    !said.contains(key) && said.insert(key.to_owned())
}

/// A draw or dispatch with `p` was dropped as it has no host pipeline. Where
/// that is for good (answered as not made: a later frame changes nothing),
/// the first such drop of each pipeline is said at info, with its programs
/// and why, so a log names the pipelines behind the frame line's "dropped per
/// frame" count. Not said while it is being made (`ready` waits for it, or
/// the wait budget's own lines say it). After the first, one atomic load.
pub(crate) fn said_unmade(p: &Pending) {
    if !matches!(p.made.get(), Some(None))
        || p.unmade_said.load(Ordering::Relaxed)
        || p.unmade_said.swap(true, Ordering::Relaxed)
    {
        return;
    }
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    if !first_of_key(&SAID, &p.key) {
        return;
    }
    let untranslated: Vec<String> = p
        .shaders
        .iter()
        .filter(|s| matches!(s.translated.get(), Some(None)))
        .map(|s| format!("{} {}", s.stage, s.hash))
        .collect();
    let reason = unmade_reason(is_bad_key(&p.key), left_out(&p.shaders), &untranslated);
    tracing::info!(
        pipeline = %p.key,
        shaders = %p.named(),
        reason,
        "pipeline: its draws and dispatches are dropped, it has no host pipeline (the first drop, said once a pipeline)"
    );
}

/// Why a pipeline has no host pipeline (diagnostics): its shaders that do
/// not translate, else "refused" or "being made"; `None` if it has one.
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    match p.made.get() {
        Some(Some(_)) => None,
        None => Some("being made".into()),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

static KEEP_GRAPHICS_PIPELINES: OnceLock<bool> = OnceLock::new();

// The resident gameplay run reached about 65 GiB of process private commit.
// Warn about comparable workloads at startup without imposing a hard limit.
const STARTUP_COMMIT_HEADROOM_BYTES: u64 = 64 << 30;
const LOW_COMMIT_HEADROOM_BYTES: u64 = 8 << 30;
/// Stop retaining additional previously-drawn graphics pipelines once Windows
/// commit headroom drops below 4 GiB so 16-32 GiB PCs cannot OOM.
const DRAWN_LOW_COMMIT_HEADROOM_BYTES: u64 = 4 << 30;
const DRAWN_COMMIT_CHECK_STRIDE: u64 = 64;
const COMMIT_SAMPLE_INTERVAL: Duration = Duration::from_secs(30);

static GUARDED_BUILDS: AtomicU64 = AtomicU64::new(0);
static DRAWN_COMMIT_LOW: AtomicBool = AtomicBool::new(false);
static DRAWN_COMMIT_WARNED: AtomicBool = AtomicBool::new(false);
/// Set when the commit guard pauses retention ([`refresh_drawn_commit_guard`]),
/// and again at each of the progress thread's 30-second samples that finds
/// the headroom still low ([`low_sample_releases_code`]): the progress
/// thread then lets go of the translations' host code
/// (`super::release_code`), what was had again since too. Not done where
/// the pause is seen, which can be the title's thread or a worker making a
/// pipeline. Relaxed: a request only, it publishes no data.
static CODE_RELEASE_ASKED: AtomicBool = AtomicBool::new(false);

/// Whether the progress thread's 30-second commit sample, with `headroom`
/// bytes left to commit, asks for the translations' code to be let go: with
/// the drawn pipelines kept (`keep_drawn`, the guard's own condition) and the
/// headroom under the guard's floor. The guard, once paused, stays paused;
/// this asks again only while the headroom is low.
fn low_sample_releases_code(keep_drawn: bool, headroom: u64) -> bool {
    keep_drawn && drawn_commit_headroom_low(headroom)
}

/// On unless asked off (`0`, `off`, `false`, `no`), as upstream has it:
/// measured here on 06/12 (an 18-minute session against a 15-minute one
/// without it, a 32 GB PC): frames over 100 ms 1.55 -> 1.17 a minute, the
/// working set's peak 13.1 -> 12.6 GB.
fn parse_keep_drawn_pipelines(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn keep_drawn_pipelines_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        // The same reading as the preload run's own check (`preload_asked`),
        // so `CLANCY_PRELOAD=0 ` (cmd keeps the space) is a normal run here too.
        let preload = preload_asked(std::env::var("CLANCY_PRELOAD").ok().as_deref());
        !preload && parse_keep_drawn_pipelines(std::env::var("CLANCY_KEEP_DRAWN_PIPELINES").ok().as_deref())
    })
}

fn drawn_commit_headroom_low(headroom_bytes: u64) -> bool {
    headroom_bytes < DRAWN_LOW_COMMIT_HEADROOM_BYTES
}

/// Count only candidates subject to the commit guard. An ordinary draw on every
/// stride boundary of the overall graphics counter used to suppress every sample.
fn retain_built_graphics(
    guarded: bool,
    builds: &AtomicU64,
    low: &AtomicBool,
    refresh: impl FnOnce(),
) -> bool {
    if !guarded || low.load(Ordering::Relaxed) {
        return false;
    }
    let previous = builds.fetch_add(1, Ordering::Relaxed);
    if previous % DRAWN_COMMIT_CHECK_STRIDE == DRAWN_COMMIT_CHECK_STRIDE - 1 {
        refresh();
    }
    !low.load(Ordering::Relaxed)
}

fn refresh_drawn_commit_guard() {
    if DRAWN_COMMIT_LOW.load(Ordering::Relaxed) {
        return;
    }
    if let Some(commit) = SystemCommit::sample()
        && drawn_commit_headroom_low(commit.headroom())
    {
        DRAWN_COMMIT_LOW.store(true, Ordering::Relaxed);
        CODE_RELEASE_ASKED.store(true, Ordering::Relaxed);
        if !DRAWN_COMMIT_WARNED.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                used_mib = commit.used >> 20,
                limit_mib = commit.limit >> 20,
                growth_mib = commit.growth >> 20,
                headroom_mib = commit.headroom() >> 20,
                floor_mib = DRAWN_LOW_COMMIT_HEADROOM_BYTES >> 20,
                "pipelines: Windows commit headroom fell below 4 GiB; pausing drawn-pipeline and quad mask variant retention to avoid OOM"
            );
        }
    }
}

fn drawn_before(key: &str) -> bool {
    drawn_list().contains(key)
}

/// The keys of the graphics pipelines draws of earlier runs asked for
/// (`super::created::drawn`, `drawn-pipelines.txt`), read once; empty with
/// `CLANCY_KEEP_DRAWN_PIPELINES` off and in a preload run
/// ([`keep_drawn_pipelines_enabled`]). Kept resident once made
/// ([`keep_drawn_pipeline`]), and a `drawn` hold's first lane
/// ([`Pending::first_lane`]).
fn drawn_list() -> &'static HashSet<String> {
    static DRAWN: OnceLock<HashSet<String>> = OnceLock::new();
    DRAWN.get_or_init(|| {
        if !keep_drawn_pipelines_enabled() {
            return HashSet::new();
        }
        refresh_drawn_commit_guard();
        let drawn = super::created::drawn();
        tracing::info!(
            count = drawn.len(),
            "pipelines: graphics pipelines draws asked for in earlier runs are kept resident (CLANCY_KEEP_DRAWN_PIPELINES=0 to disable)"
        );
        drawn
    })
}

/// The keys of the compute pipelines dispatches of earlier runs asked for
/// (`super::created::dispatched`, `dispatched-pipelines.txt`), read once;
/// empty as the drawn list is ([`drawn_list`]).
fn dispatched_list() -> &'static HashSet<String> {
    static DISPATCHED: OnceLock<HashSet<String>> = OnceLock::new();
    DISPATCHED.get_or_init(|| {
        if keep_drawn_pipelines_enabled() { super::created::dispatched() } else { HashSet::new() }
    })
}

/// `CLANCY_PIPELINE_HOLD` (`all`, the default, or `drawn`): what the title is
/// held at its menu for ([`holding_input`]) and its render phases wait for
/// ([`wait_until_all_made`]).
///
/// - `all`: every queued pipeline, the whole listed set (graphics
///   pipelines with a blob on disk and not kept are passed over,
///   [`Pending::make`]). With the driver's own cache empty (a new driver,
///   another exe name) the driver compiles every compute pipeline and every
///   graphics pipeline kept resident; after a change to the translation
///   (no blob on disk) every pipeline is made anew, for many minutes.
/// - `drawn`: the pipelines of the first lane ([`Pending::first_lane`]):
///   the graphics pipelines of the drawn list ([`drawn_list`]) and the
///   compute pipelines dispatches of earlier runs asked for (all of them
///   while none is listed), and what the title asks for meanwhile. The rest
///   is made after the hold, beside the title, by fewer workers at a lower
///   priority ([`role`], `CLANCY_PIPELINE_BACKGROUND_THREADS`). A draw with
///   one of them not made yet asks for it ahead of the rest and waits for
///   it as with `all` ([`ready`]); with `CLANCY_PIPELINE_WAIT_MS` it is
///   dropped for a frame instead (from the next frame on it waits as with
///   `all`, [`dropped_before`]), never a draw or dispatch whose loss would
///   last ([`Pending::lasting`]).
///
/// `drawn` stands as `all` when the drawn list has fewer than
/// [`DRAWN_HOLD_MIN`] entries (a first run, `CLANCY_KEEP_DRAWN_PIPELINES=0`,
/// a preload run): the world would start with most of what it draws not
/// made.
fn hold_drawn() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if !parse_hold_drawn(std::env::var("CLANCY_PIPELINE_HOLD").ok().as_deref()) {
            tracing::info!("pipelines: the title is held until every queued pipeline is made (CLANCY_PIPELINE_HOLD=all)");
            return false;
        }
        let drawn = drawn_list().len();
        if drawn < DRAWN_HOLD_MIN {
            tracing::warn!(
                drawn,
                needed = DRAWN_HOLD_MIN,
                keep_drawn = keep_drawn_pipelines_enabled(),
                "pipelines: CLANCY_PIPELINE_HOLD=drawn, but the drawn list is too short; the title is held until every \
                 queued pipeline is made"
            );
            return false;
        }
        let dispatched = dispatched_list().len();
        tracing::info!(
            drawn,
            dispatched,
            every_compute_pipeline = dispatched == 0,
            background_workers = background_workers(),
            "pipelines: the title is held for the pipelines draws and dispatches of earlier runs asked for, the \
             rest is made after it in the background (CLANCY_PIPELINE_HOLD=drawn)"
        );
        true
    })
}

/// Entries the drawn list needs for a `drawn` hold ([`hold_drawn`]).
const DRAWN_HOLD_MIN: usize = 200;

fn parse_hold_drawn(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("drawn"))
}

/// `CLANCY_PIPELINE_BACKGROUND_THREADS` (1 to 32, default 2): the workers
/// that make the rest after a `drawn` hold ([`role`]). Beside them one
/// worker makes only what the title waits for.
fn background_workers() -> usize {
    static COUNT: OnceLock<usize> = OnceLock::new();
    *COUNT.get_or_init(|| parse_background_workers(std::env::var("CLANCY_PIPELINE_BACKGROUND_THREADS").ok().as_deref()))
}

fn parse_background_workers(value: Option<&str>) -> usize {
    value.and_then(|v| v.trim().parse::<usize>().ok()).map_or(BACKGROUND_WORKERS, |n| n.clamp(1, 32))
}

const BACKGROUND_WORKERS: usize = 2;

/// What a pipeline worker makes ([`role`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    /// Anything queued.
    Any,
    /// What the title asks for, and the first lane: not the rest.
    Foreground,
    /// Nothing: the worker ends.
    Leave,
}

/// What worker `index` of `workers` makes: anything while the title is
/// held, and with an `all` hold. After a `drawn` hold (`after_drawn`) worker
/// 0 makes only what the title asks for and the first lane, so a draw that
/// waits finds a worker free; the next `background` make the rest too (at a
/// lower priority, `workers`); the others end. A single worker makes
/// anything.
fn role(index: usize, workers: usize, background: usize, after_drawn: bool) -> Role {
    if !after_drawn || workers < 2 {
        return Role::Any;
    }
    match index {
        0 => Role::Foreground,
        i if i <= background => Role::Any,
        _ => Role::Leave,
    }
}

/// The host pipeline [`Pending::make`] ends with for a pipeline, or `None`
/// if it was passed over for its blob and released ([`Pending::release_if_unasked`]).
///
/// `skip`: the warm manifest passes it over (`super::manifest::Warm::Skip`)
/// without describing it; otherwise `describe` makes it, loads it or passes
/// it over for its blob on disk (`super::blobs::unless_on_disk`), returning
/// what it made and whether it passed it over. Passed over either way, it is
/// released only if nothing asked for it meanwhile: the warming decision was
/// taken before (`Pending::needs_blob_only`), and a draw that asked since
/// then, under the queue's lock, makes `release` refuse, so the pipeline is
/// made here (`host`) rather than left unmade for a draw waiting for it.
fn warm_or_make<T>(
    skip: bool,
    describe: impl FnOnce() -> (Option<T>, bool),
    release: impl FnOnce() -> bool,
    host: impl FnOnce() -> Option<T>,
) -> Option<Option<T>> {
    let (made, passed) = if skip { (None, true) } else { describe() };
    if !passed {
        return Some(made);
    }
    if release() {
        return None;
    }
    Some(host())
}

/// Which counters a pipeline [`warm_or_make`] passed over adds to:
/// `super::blobs::PASSED_OVER`, and `super::manifest::SKIPPED` when the warm
/// manifest passed it over (`skip`). Neither unless it was `released`: one a
/// draw asked for meanwhile is made after all, and is counted as made.
fn passed_over_counted(skip: bool, released: bool) -> (bool, bool) {
    (released, released && skip)
}

/// Forgets what this thread's last description left for the warm manifest
/// (`super::blobs::take_last_name`, `super::samplers::take_run_own`), before
/// [`Pending::make`] describes a pipeline: what it notes is that pipeline's.
fn forget_described() {
    let _ = super::blobs::take_last_name();
    let _ = super::samplers::take_run_own();
}

/// Whether a quad mask variant is kept resident once made: yes, unless the
/// Windows commit headroom fell below the drawn-pipeline floor
/// ([`refresh_drawn_commit_guard`]), which pauses this retention as it does
/// the drawn pipelines'.
fn keeps_quad_variant(is_quad_variant: bool, commit_low: bool) -> bool {
    kept_under_commit_guard(is_quad_variant, commit_low)
}

/// Whether a pipeline `wanted` resident is kept: not while the Windows
/// commit headroom is below the drawn-pipeline floor
/// ([`refresh_drawn_commit_guard`]). The one guard of the quad mask variants
/// ([`keeps_quad_variant`]) and of the world's load (`CLANCY_KEEP_WORLD_LOAD`,
/// [`world_load_may_mark`]).
fn kept_under_commit_guard(wanted: bool, commit_low: bool) -> bool {
    wanted && !commit_low
}

fn keep_drawn_pipeline(key: &str) -> bool {
    keep_drawn_pipelines_enabled() && !DRAWN_COMMIT_LOW.load(Ordering::Relaxed) && drawn_before(key) && !drawn_card_full()
}

/// The card's use, in tenths of its budget, past which the drawn pipelines
/// made while the title is held at its menu are no longer kept: the rest are
/// made at their first draw. The drawn list grows with every session (one
/// player's went from 12 to 3,804 entries after 2.5 h, in a player's
/// report), and a kept pipeline's code lies in the card's memory, which no
/// guard of the PC's commit sees: kept at the warm start, they took the room
/// the world's copies of title memory are placed in (`crate::cardmem`
/// `may_place`, under four fifths of the budget), and with frame
/// generation's context made on top an 8-12 GB card was lost (0x887A0006).
/// Six tenths leaves the copies a fifth of the budget under their own line.
const DRAWN_CARD_TENTHS: u64 = 6;

/// The card's memory stopped the drawn pipelines being kept in the hold
/// ([`drawn_card_full`]), said once.
static DRAWN_CARD_STOPPED: AtomicBool = AtomicBool::new(false);

/// Whether the card's `(budget, used)` leaves room to keep another drawn
/// pipeline ([`DRAWN_CARD_TENTHS`]). With no figures, it does.
fn card_allows_drawn(card: Option<(u64, u64)>) -> bool {
    card.is_none_or(|(budget, used)| used <= budget / 10 * DRAWN_CARD_TENTHS)
}

/// Whether the card is past [`DRAWN_CARD_TENTHS`] of its budget while the
/// title is held at its menu, asked on a pipeline worker only (a title
/// thread making a pipeline it waits for does not look at the card). Out of
/// the hold the world's own use is past it on most cards and says nothing of
/// the pipelines kept, so it is not asked.
fn drawn_card_full() -> bool {
    if !on_worker() || !holding_input() {
        return false;
    }
    let card = crate::cardmem::figures().map(|f| (f.budget, f.used));
    if card_allows_drawn(card) {
        return false;
    }
    if !DRAWN_CARD_STOPPED.swap(true, Ordering::Relaxed) {
        let (budget_mb, used_mb) = card.map_or((0, 0), |(b, u)| (b >> 20, u >> 20));
        tracing::info!(
            card_used_mb = used_mb,
            card_budget_mb = budget_mb,
            ceiling_mb = budget_mb / 10 * DRAWN_CARD_TENTHS,
            "pipelines: the card's memory reached the drawn pipelines' ceiling in the hold; the rest are made at their \
             first draw"
        );
    }
    true
}

/// Sets the startup policy before any host pipelines are created.
pub fn configure_graphics_pipeline_residency(keep: bool) {
    if KEEP_GRAPHICS_PIPELINES.set(keep).is_ok() {
        tracing::info!(keep_graphics_pipelines = keep, "pipelines: graphics pipeline residency");
        if keep {
            if let Some(commit) = SystemCommit::sample() {
                commit.report(STARTUP_COMMIT_HEADROOM_BYTES, "startup");
            } else {
                tracing::warn!("resident graphics pipelines: could not read Windows system commit");
            }
        }
    }
}

fn keep_graphics_pipelines() -> bool {
    // `CLANCY_PIPELINES_ALL=1` ([`all_kept`]) asks for the same.
    KEEP_GRAPHICS_PIPELINES.get().copied().unwrap_or(false) || all_kept()
}

/// Windows' system commit: what the processes have committed and what it
/// may reach (the PC's memory and the page file), in bytes, and what the
/// page files can still grow by (`crate::pagefile`). Also asked by the
/// low-RAM mode (`crate::lowram`).
pub(crate) struct SystemCommit {
    used: u64,
    limit: u64,
    growth: u64,
}

impl SystemCommit {
    /// Asked of `GlobalMemoryStatusEx`, not `K32GetPerformanceInfo`: the
    /// latter also counts every process, thread and handle of the system, and
    /// a guard that asked it at each pipeline the title created in its
    /// world's load held the load (larp's report: about 1 min 50 s of black
    /// screen on a PC with 378 processes).
    pub(crate) fn sample() -> Option<Self> {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: plain data the call fills in.
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: a sized, writable MEMORYSTATUSEX.
        if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 || m.ullTotalPageFile == 0 {
            return None;
        }
        Some(Self {
            used: m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile),
            limit: m.ullTotalPageFile,
            growth: crate::pagefile::growth(m.ullTotalPhys, m.ullTotalPageFile),
        })
    }

    /// The commit left: under today's limit, and what the page files can
    /// still grow by (`CLANCY_COMMIT_GROWTH`, `crate::pagefile`).
    pub(crate) fn headroom(&self) -> u64 {
        self.left_now().saturating_add(self.growth)
    }

    /// The commit left under today's limit alone, whatever the page files may grow by.
    pub(crate) fn left_now(&self) -> u64 {
        self.limit.saturating_sub(self.used)
    }

    fn report(&self, threshold: u64, phase: &str) {
        let used_mib = self.used >> 20;
        let limit_mib = self.limit >> 20;
        let headroom_mib = self.headroom() >> 20;
        let growth_mib = self.growth >> 20;
        if self.headroom() < threshold {
            tracing::warn!(
                phase, used_mib, limit_mib, growth_mib, headroom_mib,
                warning_below_mib = threshold >> 20,
                "resident graphics pipelines: Windows commit headroom is low. Close other apps, check the Windows page file, or disable pipeline retention and restart."
            );
        } else {
            tracing::info!(phase, used_mib, limit_mib, growth_mib, headroom_mib, "resident graphics pipelines: Windows system commit");
        }
    }
}

/// Graphics pipelines kept for draws, including those retained at warmup, compute
/// pipelines (all kept), and the graphics pipelines released as soon as
/// made because nothing had asked ([`Pending::make`]).
static KEPT_FOR_DRAWS: AtomicU64 = AtomicU64::new(0);
static KEPT_COMPUTE: AtomicU64 = AtomicU64::new(0);
static RELEASED: AtomicU64 = AtomicU64::new(0);

/// Host pipelines kept for the rest of the run (graphics and compute): a
/// kept one is never let go, and its code stays in the card's memory, in
/// no pool of the layer's (the session watch's minute line).
pub(crate) fn kept() -> u64 {
    KEPT_FOR_DRAWS.load(Ordering::Relaxed) + KEPT_COMPUTE.load(Ordering::Relaxed)
}

/// Signalled whenever a worker has made a pipeline.
static DONE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Waiting allowed per title frame, over all threads.
const WAIT_BUDGET: Duration = Duration::from_millis(500);

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    let frame = crate::frame::current();
    if p.used.load(Ordering::Relaxed) != frame {
        p.used.store(frame, Ordering::Relaxed);
    }
    if p.asked.load(Ordering::Relaxed) == u64::MAX
        && p.asked.compare_exchange(u64::MAX, frame, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        if let Some(base) = &p.base {
            // The next start makes the variant with its pipeline ([`listed`]).
            super::created::note_quad(&base.key);
        }
        // The next start keeps it resident once made ([`drawn_before`]); a
        // `drawn` hold makes it first ([`Pending::first_lane`]).
        if p.computes() {
            super::created::note_dispatched(&p.key);
        } else {
            super::created::note_drawn(&p.key);
        }
    }
    if p.made.get().is_none() {
        start(p, REQUESTED);
        // A worker making it below normal (the lowest for the rest after a
        // `drawn` hold) is raised before the wait is weighed ([`boost_maker`]).
        boost_maker(p);
        match budgeted_wait(
            p.lasting(),
            p.base.is_some(),
            dropped_before(p.dropped_in.load(Ordering::Relaxed), frame),
            pipeline_wait_budget(),
            quad_variant_waits(),
        ) {
            BudgetedWait::SkipQuadVariant => {
                // `quad_mask` variant: `draw::State::quad_pipeline` seamlessly falls
                // back to the already-compiled `base` pipeline while workers compile
                // this variant in the background. Spend 0 ms of the frame's wait
                // budget so normal pipelines keep the full budget.
            }
            BudgetedWait::Wait(budget) => {
                wait_budgeted(p, frame, budget);
                if p.made.get().is_none() {
                    // This pipeline has now lost a draw to the budget: the
                    // rest of this frame's draws with it are budgeted (and
                    // dropped) too, and the first ask of a later frame
                    // waits in full (below), so an unknown one-time draw
                    // can only be lost in one frame, never forever.
                    let _ = p.dropped_in.compare_exchange(u64::MAX, frame, Ordering::Relaxed, Ordering::Relaxed);
                }
            }
            BudgetedWait::DefaultPath => {
                if waits_for_all() {
                    wait_for(p, frame);
                } else {
                    wait(p, frame);
                    if p.made.get().is_none() && p.lasting() && p.asked.load(Ordering::Relaxed) == frame {
                        wait_lasting(p, frame);
                    }
                }
            }
        }
    }
    p.made.get()?.as_ref()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BudgetedWait {
    SkipQuadVariant,
    Wait(Duration),
    DefaultPath,
}

/// A quad mask variant that is not lasting is never waited for unless
/// `CLANCY_QUAD_VARIANT_WAIT=1` ([`quad_variant_waits`]), with or without a
/// wait budget: its draw has the base pipeline meanwhile
/// (`draw::State::quad_pipeline`). A lasting one (its pixel program bakes
/// into a target kept across frames) keeps the default wait: drawn whole
/// there, the pixels the mask leaves out would stay.
fn budgeted_wait(
    lasting: bool,
    is_quad_variant: bool,
    dropped_before: bool,
    budget: Option<Duration>,
    quad_variant_waits: bool,
) -> BudgetedWait {
    if lasting {
        return BudgetedWait::DefaultPath;
    }
    if is_quad_variant && !quad_variant_waits {
        return BudgetedWait::SkipQuadVariant;
    }
    match budget {
        Some(_) if !lasting && is_quad_variant => BudgetedWait::SkipQuadVariant,
        Some(d) if !lasting && !dropped_before => BudgetedWait::Wait(d),
        _ => BudgetedWait::DefaultPath,
    }
}

/// Whether a budgeted wait dropped a draw with a pipeline in a frame before
/// `frame` (`dropped_in`, [`Pending`]'s; `u64::MAX`: never): its draws wait
/// in full from then on ([`budgeted_wait`]). In the frame of the first drop
/// they stay budgeted, so `CLANCY_PIPELINE_WAIT_MS` skips the pipeline's
/// draws for that frame as it says, not only the first of them: with the
/// first drop alone, the very next draw with it (a few microseconds later,
/// the same frame) waited however long the pipeline took.
fn dropped_before(dropped_in: u64, frame: u64) -> bool {
    dropped_in != u64::MAX && dropped_in != frame
}

/// Whether a draw waits for its quad mask variant (`Pending::quad_of`)
/// being made, `CLANCY_QUAD_VARIANT_WAIT=1` (the earlier behaviour). By
/// default it does not: a variant not made yet is made on the thread that
/// waits for it, the title's, a graphics compile of up to 2.7 s in one run
/// at sea with the whole frame held. Drawn with its base pipeline meanwhile,
/// the draw covers the pixels the mask would leave out, for the frames until
/// the workers have made the variant.
fn quad_variant_waits() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("CLANCY_QUAD_VARIANT_WAIT").as_deref() == Ok("1");
        if on {
            tracing::info!("pipelines: draws wait for their quad mask variant being made (CLANCY_QUAD_VARIANT_WAIT)");
        }
        on
    })
}

fn parse_wait_budget(raw: Option<&str>) -> Option<Duration> {
    let ms = raw?.trim().parse::<u64>().ok()?;
    (ms > 0).then(|| Duration::from_millis(ms))
}

/// Opt-in per-frame wait budget (`CLANCY_PIPELINE_WAIT_MS=<ms>`) for
/// non-lasting graphics pipelines. Unset or 0 keeps the default wait path.
fn pipeline_wait_budget() -> Option<Duration> {
    static BUDGET: OnceLock<Option<Duration>> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let budget = parse_wait_budget(std::env::var("CLANCY_PIPELINE_WAIT_MS").ok().as_deref());
        if let Some(d) = budget {
            tracing::info!(
                budget_ms = d.as_millis() as u64,
                "pipelines: graphics pipelines use opt-in per-frame wait budget (CLANCY_PIPELINE_WAIT_MS)"
            );
        }
        budget
    })
}

/// Whether a draw or dispatch whose pipeline is being made waits for it,
/// however long that takes: nothing is dropped for a pipeline that is
/// being made. On where the title's watchdog can be fed
/// ([`feed_watchdog_at`]: this build of the title); otherwise the frame's
/// budget ([`wait`]) and the waits past it ([`wait_lasting`]).
///
/// Two cold runs dropped the first frames of work the title
/// sets up once and then carries from frame to frame (hair strands, the
/// sky's and the lights' caches), and stayed wrong minutes after every
/// pipeline was made (hair broken, the scene darker); a warm run,
/// same build, dropped almost nothing and was right. A warm run's late
/// pipeline is rare (18 first drops in all of it) and costs one load or
/// compile (a tenth of a second mostly; graphics ones are made on the
/// waiting thread), so it is waited for too.
fn waits_for_all() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = HEARTBEAT.load(Ordering::Relaxed) != 0;
        tracing::info!(
            on,
            wait_budget_ms = pipeline_wait_budget().map(|d| d.as_millis() as u64),
            "pipelines: draws and dispatches wait for every pipeline being made, however long (where the title's \
             watchdog is fed); with CLANCY_PIPELINE_WAIT_MS a graphics draw whose loss does not last is skipped in \
             the frame its pipeline is first not ready, and waits from the next frame on"
        );
        on
    })
}

/// The title's watchdog heartbeat (0: not known for this build).
static HEARTBEAT: AtomicUsize = AtomicUsize::new(0);

/// The title's watchdog heartbeat is at `at` (`clancy_loader::watchdog_heartbeat`).
pub(crate) fn feed_watchdog_at(at: usize) {
    HEARTBEAT.store(at, Ordering::Relaxed);
    feeder();
}

/// Whether the watchdog is fed for the whole run and not only while a title
/// thread waits for a pipeline: with GPU-based validation on
/// (`CLANCY_D3D12_GBV` with the debug layer; [`crate::host::d3d12_gbv_on`]). Validation
/// patches every shader, a pipeline's first use then takes a third of a
/// second to a second with no title thread in [`wait_for`], and the
/// world's first frame outlasts the watchdog's 30 seconds (one run
/// was ended by the watchdog). A frame's time under validation
/// says nothing the watchdog should judge.
fn feeds_always() -> bool {
    crate::host::d3d12_gbv_on()
}

/// Title threads waiting in [`wait_for`] now.
static IN_WAIT: AtomicU64 = AtomicU64::new(0);

/// A stretch of time in which title threads waited for pipelines
/// ([`wait_for`]), from the first wait to the last one's end with less
/// than a second between waits.
struct Episode {
    began: Instant,
    frame: u64,
    /// Library loads and compiles so far when it began, and those made by
    /// title threads ([`MADE_HERE`]).
    made: u64,
    here: u64,
    waits: u64,
    longest: Duration,
    /// When the last wait ended (`None` while one is under way).
    ended: Option<Instant>,
    /// When it was last said while under way ([`tell_episode`]).
    told: Option<Instant>,
}

static EPISODE: Mutex<Option<Episode>> = Mutex::new(None);

/// Library loads and compiles so far.
fn made_so_far() -> u64 {
    super::blobs::MADE.load(Ordering::Relaxed) + super::blobs::LOADED.load(Ordering::Relaxed)
}

/// Episodes under a second, and their milliseconds (said in the
/// "host pipelines: all made" line).
static SHORT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Every microsecond a title thread spent in a pipeline wait scope, sampled
/// or not, including time in a compile past the frame's budget. Sequential
/// waits for one draw add up; the scopes do not nest.
static BLOCKED_US: AtomicU64 = AtomicU64::new(0);

/// [`BLOCKED_US`] in ms, for the log.
fn blocked_ms() -> f64 {
    BLOCKED_US.load(Ordering::Relaxed) as f64 / 1e3
}

/// [`BLOCKED_US`] and the pipelines created so far ([`made_so_far`]): the
/// metrics line's and the hitch line's part of a frame.
pub(crate) fn waited_and_made() -> (u64, u64) {
    (BLOCKED_US.load(Ordering::Relaxed), made_so_far())
}

/// Microseconds since the first call, plus one (0 stands for "not yet" in
/// [`Pending::began_us`]).
fn now_us() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_micros() as u64 + 1
}

/// What a wait for `p` that began at `wait_began_us` ([`now_us`]) says of
/// its making: how long its maker had been at it when the wait began
/// (negative: it began after), how long the making took until `now`, and
/// the driver's creation call (`load` from the blob, `make` without one,
/// `none` before or without one) with its time. 0 for times not known.
fn making_of(began_us: u64, wait_began_us: u64, now: u64, driver: u64) -> (f64, f64, &'static str, f64) {
    let ms = |us: u64| us as f64 / 1e3;
    let (before, making) = if began_us == 0 {
        (0.0, 0.0)
    } else {
        let before = if began_us <= wait_began_us { ms(wait_began_us - began_us) } else { -ms(began_us - wait_began_us) };
        (before, ms(now.saturating_sub(began_us)))
    };
    let call = match driver & 3 {
        1 => "load",
        2 => "make",
        _ => "none",
    };
    (before, making, call, ms(driver >> 2))
}

/// Waits for `p` until it is made: on this thread if no worker has taken
/// it, else until the worker is done. The watchdog is fed meanwhile
/// ([`feeder`]).
///
/// A compute pipeline is made here too, not put at the front of the queue
/// for a worker: in one cold run a thread that waited hid the title's next
/// dispatch, so one pipeline was made at a time (240 compute
/// pipelines, one or two in flight, 7 of the 8 workers idle). With every
/// pipeline queued at creation ([`created`]) the workers are all busy, and
/// a pipeline put at the front waited for one of them to come free; made
/// here, the title's next need is a compiler of its own beside the
/// workers. (The budgeted waits leave compute to the workers: a compile
/// can take many seconds, and those waits can end.)
fn wait_for(p: &Arc<Pending>, frame: u64) {
    let _zone = clancy_tracy::zone!("pipeline: wait until made");
    feeder();
    if IN_WAIT.fetch_add(1, Ordering::Relaxed) == 0 {
        let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
        match episode.as_mut() {
            Some(e) => e.ended = None,
            None => {
                *episode = Some(Episode {
                    began: Instant::now(),
                    frame,
                    made: made_so_far(),
                    here: MADE_HERE.load(Ordering::Relaxed),
                    waits: 0,
                    longest: Duration::ZERO,
                    ended: None,
                    told: None,
                })
            }
        }
    }
    let started = Instant::now();
    // The queue then: the pipelines asked for and not made yet, those being
    // made among them.
    let (began_us, being_made_then) = (now_us(), waiting());
    let here = claim(p);
    if here {
        let _noted = crate::stall::doing(crate::stall::Doing::PipelineMake, frame);
        make_here(p);
    } else {
        let _noted = crate::stall::doing(crate::stall::Doing::PipelineWait, frame);
        // A worker took it ([`claim`] saw it taken, and [`Queue::pop`] set
        // its maker under the same lock): it runs below normal, this thread
        // does not, so it is raised for as long as it makes it.
        boost_maker(p);
        let (lock, done) = &DONE;
        let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut said = Duration::from_secs(60);
        while p.made.get().is_none() {
            held = done.wait_timeout(held, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
            if started.elapsed() >= said {
                said *= 2;
                tracing::warn!(
                    s = started.elapsed().as_secs(),
                    being_made = waiting(),
                    shaders = ?p.shaders,
                    "pipeline: a draw or dispatch is still waiting for it"
                );
            }
        }
    }
    let waited = started.elapsed();
    BLOCKED_US.fetch_add(waited.as_micros() as u64, Ordering::Relaxed);
    if long_in_play(waited, holding_input()) {
        // Said for the first 16 and then at each power of two: which pipeline
        // a frame of the world stood for, and whether this thread made it.
        static SAID: AtomicU64 = AtomicU64::new(0);
        let nth = SAID.fetch_add(1, Ordering::Relaxed) + 1;
        if nth <= 16 || nth.is_power_of_two() {
            let (from_blob, compiled) = super::blobs::in_play_counts();
            // Its own making: the in-play counts below are only the title
            // threads' creations, not a worker's.
            let (maker_began_ms_before, making_ms, driver_call, driver_ms) =
                making_of(p.began_us.load(Ordering::Relaxed), began_us, now_us(), p.driver.load(Ordering::Relaxed));
            tracing::info!(
                ms = waited.as_millis() as u64,
                made_by_this_thread = here,
                maker_began_ms_before = format_args!("{maker_began_ms_before:.1}"),
                making_ms = format_args!("{making_ms:.1}"),
                driver_call,
                driver_ms = format_args!("{driver_ms:.1}"),
                being_made_then,
                compute = p.computes(),
                lasting = p.lasting(),
                shaders = ?p.shaders,
                nth,
                frame,
                pso = %p.key(),
                quad = p.base.is_some(),
                base_pso = p.base.as_ref().map(|base| base.key()),
                created_in_play = from_blob.n + compiled.n,
                created_in_play_from_blob = from_blob.n,
                from_blob_driver_ms = format_args!("{:.1}", from_blob.total_ms),
                from_blob_longest_ms = format_args!("{:.1}", from_blob.longest_ms),
                created_in_play_compiled = compiled.n,
                compiled_driver_ms = format_args!("{:.1}", compiled.total_ms),
                compiled_longest_ms = format_args!("{:.1}", compiled.longest_ms),
                blocked_ms_total = format_args!("{:.3}", blocked_ms()),
                "pipeline: a draw or dispatch waited for its pipeline in play"
            );
        }
    }
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = episode.as_mut() {
        e.waits += 1;
        e.longest = e.longest.max(waited);
        if IN_WAIT.fetch_sub(1, Ordering::Relaxed) == 1 {
            e.ended = Some(Instant::now());
        }
    } else {
        IN_WAIT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A wait for a pipeline long enough to be seen as a hitch.
const LONG_WAIT: Duration = Duration::from_millis(250);

/// Whether a wait of `waited` is said in the log ([`wait_for`]): a long one
/// once the title has its input (while it is held at its menu every draw
/// waits for the pipelines being made, and the count across the top says so).
fn long_in_play(waited: Duration, holding: bool) -> bool {
    !holding && waited >= LONG_WAIT
}

/// Ends the episode if no wait is under way and the last ended a second
/// ago or more: said in a line if it took a second or more.
fn end_episode() {
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = episode.as_ref() else { return };
    let Some(ended) = e.ended else { return };
    if IN_WAIT.load(Ordering::Relaxed) != 0 || ended.elapsed() < Duration::from_secs(1) {
        return;
    }
    let took = ended.duration_since(e.began);
    if took >= Duration::from_secs(1) {
        let (from_blob, compiled) = super::blobs::in_play_counts();
        tracing::debug!(
            frames_begun_meanwhile = crate::frame::current().saturating_sub(e.frame),
            first_frame = e.frame,
            s = format_args!("{:.1}", took.as_secs_f64()),
            pipelines_made_meanwhile = made_so_far().saturating_sub(e.made),
            made_by_title_threads = MADE_HERE.load(Ordering::Relaxed).saturating_sub(e.here),
            created_in_play = from_blob.n + compiled.n,
            created_in_play_from_blob = from_blob.n,
            from_blob_driver_ms = format_args!("{:.1}", from_blob.total_ms),
            from_blob_longest_ms = format_args!("{:.1}", from_blob.longest_ms),
            created_in_play_compiled = compiled.n,
            compiled_driver_ms = format_args!("{:.1}", compiled.total_ms),
            compiled_longest_ms = format_args!("{:.1}", compiled.longest_ms),
            blocked_ms_total = format_args!("{:.3}", blocked_ms()),
            waits = e.waits,
            longest_s = format_args!("{:.1}", e.longest.as_secs_f64()),
            still_being_made = waiting(),
            "pipelines: title threads waited for pipelines being made"
        );
    } else {
        SHORT[0].fetch_add(1, Ordering::Relaxed);
        SHORT[1].fetch_add(took.as_millis() as u64, Ordering::Relaxed);
    }
    *episode = None;
}

/// Says an episode under way every 30 s (its end is said by
/// [`end_episode`]; in one run it never ended, and no single wait reached
/// the minute that [`wait_for`] warns at): how long so far, the pipelines
/// made meanwhile (by anyone: loaded or compiled), and who is making what.
fn tell_episode() {
    const EVERY: Duration = Duration::from_secs(30);
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = episode.as_mut() else { return };
    if e.told.unwrap_or(e.began).elapsed() < EVERY {
        return;
    }
    e.told = Some(Instant::now());
    let workers = WORKERS.load(Ordering::Relaxed);
    let busy = BUSY.load(Ordering::Relaxed);
    tracing::debug!(
        s = e.began.elapsed().as_secs(),
        first_frame = e.frame,
        frames_begun_meanwhile = crate::frame::current().saturating_sub(e.frame),
        pipelines_made_meanwhile = made_so_far().saturating_sub(e.made),
        made_by_title_threads = MADE_HERE.load(Ordering::Relaxed).saturating_sub(e.here),
        waits_ended = e.waits,
        title_threads_waiting = IN_WAIT.load(Ordering::Relaxed),
        title_threads_making = HERE_NOW.load(Ordering::Relaxed),
        workers_making = busy,
        workers_idle = workers.saturating_sub(busy),
        being_made = waiting(),
        "pipelines: title threads are waiting for pipelines being made (every 30 s while it lasts)"
    );
}

/// Starts, once, the thread that feeds the title's watchdog twice a second
/// while pipelines are queued or being made ([`WAITING`]) or a title thread
/// waits for one, or all the time ([`feeds_always`]) (its heartbeat changes,
/// as when the title advances: the watchdog ends the title after 30 seconds
/// without a change), and ends the wait episodes ([`end_episode`]).
///
/// While the queue is not empty, and not only while a title thread waits
/// in here: at its start the title maps its memory pool for some hundred
/// frames' worth of time without ending a frame, in no call of ours, and
/// that stretch grows with what the workers compile beside it (2.3 s with
/// every pipeline loaded from its blob in one run; with the blobs refused
/// and compiled anew, 88 s in another, and three more were ended by
/// the watchdog 30 s into it with no wait of ours under way).
fn feeder() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("clancy-watchdog-feed".into()).spawn(|| {
            let mut fed = false;
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let at = HEARTBEAT.load(Ordering::Relaxed);
                if at != 0
                    && (queue_feeds()
                        || IN_WAIT.load(Ordering::Relaxed) != 0
                        || AT_PHASES.load(Ordering::Relaxed)
                        || CARD_WAITS.load(Ordering::Relaxed) != 0
                        || crate::host::now_ms() < CARD_STALL_UNTIL.load(Ordering::Relaxed)
                        || feeds_always())
                {
                    // SAFETY: the heartbeat of this build of the title
                    // (`clancy_loader::watchdog_heartbeat`), an aligned
                    // 8-byte value in its mapped data; the title only
                    // stores times there and compares them.
                    unsafe { (*(at as *const AtomicU64)).fetch_add(1, Ordering::Relaxed) };
                    FEEDS.fetch_add(1, Ordering::Relaxed);
                    if !fed {
                        fed = true;
                        if feeds_always() {
                            tracing::info!("title's watchdog: fed for the whole run (GPU-based validation is on)");
                        } else {
                            tracing::info!("title's watchdog: fed while pipelines are being made");
                        }
                    }
                }
                end_episode();
                tell_episode();
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "title's watchdog: no thread to feed it");
        }
    });
}

/// Times the watchdog was fed ([`feeder`]).
static FEEDS: AtomicU64 = AtomicU64::new(0);

/// Waits for the card ([`card_wait_feeds`]) that feed the watchdog now ([`feeder`]).
static CARD_WAITS: AtomicU64 = AtomicU64::new(0);

/// The watchdog is fed while this lives ([`card_wait_feeds`]).
pub(crate) struct CardWaitFeed(());

impl Drop for CardWaitFeed {
    fn drop(&mut self) {
        CARD_WAITS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Feeds the title's watchdog while a wait for the card lasts (`host::wait_card`); `None`
/// where its heartbeat is not known for this build.
///
/// The title's thread waits for a fence the relay signals once the card ends a
/// submission; while the card is held up, the title stands still with no call of
/// ours being slow. On an 8 GB card with its memory at the budget (6,969 MB of 7,177) one
/// submission took 33 s and the card then went on (#1008: a present 33 s after the one
/// before), and the watchdog had ended the run. A hung card is still reset by Windows at
/// its GPU timeout (the removed device ends the run with its own report, which says where
/// the card stood, in place of the watchdog's address), and `host::wait_card` feeds for a
/// bounded time only.
pub(crate) fn card_wait_feeds() -> Option<CardWaitFeed> {
    if HEARTBEAT.load(Ordering::Relaxed) == 0 {
        return None;
    }
    CARD_WAITS.fetch_add(1, Ordering::Relaxed);
    feeder();
    Some(CardWaitFeed(()))
}

/// Until when (`crate::host::now_ms`) the card's stall feeds the watchdog
/// ([`card_stall_feeds_until`]).
static CARD_STALL_UNTIL: AtomicU64 = AtomicU64::new(0);

/// Feeds the title's watchdog until `ms` (`crate::host::now_ms`) for a stall of
/// the card (`crate::stall`'s card watch); `false` where its heartbeat is not
/// known for this build. A deadline and not a guard: the thread that renews it
/// asks the card each time, and if that ever holds it the feeding ends of itself
/// within the deadline, and the watchdog's 30 s then run as before.
pub(crate) fn card_stall_feeds_until(ms: u64) -> bool {
    if HEARTBEAT.load(Ordering::Relaxed) == 0 {
        return false;
    }
    CARD_STALL_UNTIL.fetch_max(ms, Ordering::Relaxed);
    feeder();
    true
}

/// Whether the queue feeds the watchdog ([`feeder`]): while anything is
/// queued or being made; after a `drawn` hold ([`hold_drawn`]) while the
/// first lane has any, not for the rest: that is made beside a world that
/// advances, for minutes in which a title that stalls would not be ended
/// by its watchdog (a title thread that waits for one of the rest feeds it,
/// [`IN_WAIT`]).
fn queue_feeds() -> bool {
    if DRAWN_RELEASED.load(Ordering::Relaxed) {
        FIRST_WAITING.load(Ordering::Relaxed) != 0
    } else {
        WAITING.load(Ordering::Relaxed) != 0
    }
}

/// The waits past the frame's budget ([`wait_lasting`]) go only to work
/// the title asks for once (as first made they did not):
///
/// - Only in the frame a pipeline is first asked for. A program the title
///   runs every frame asks again in the next one and loses one frame's
///   output; one it runs once has no next frame. At world entry in one cold run
///   753 pipelines' lasting work and 562 others
///   were dropped in one frame; "made after drops" showed most of them
///   running every frame (CS_ComputeImposterTransform: 16,294 dispatches
///   dropped over 54 frames), and 15 of the 17 waits were lost, at
///   4 s a frame, until the 60 s the run had were gone.
/// - The pipeline waited for goes to the front of the queue: it waited
///   behind the 1,145 asked for before it, which a 4 s wait cannot outlast.
/// - In place of 60 s per run: waits bank a quarter of the time that
///   passes, up to this, so later once-work (a character baked as it
///   streams in) still finds some, and frames are held for no more than a
///   quarter of any long stretch.
const LASTING_BANK: Duration = Duration::from_secs(8);

/// Puts `p`, asked for and not taken by a worker yet, at the front of the queue.
fn bump(p: &Arc<Pending>) {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if p.queue_state.load(Ordering::Relaxed) == REQUESTED {
        // The entry further back is passed over once a worker has taken it.
        queue.requested.push_front(p.clone());
    }
}

/// A draw or dispatch keeps what it would write when its pipeline is still
/// being made:
///
/// - A graphics pipeline no worker has taken yet is made by the title's
///   thread that waits for it, within the frame's wait ([`wait`]), not
///   behind the queued ones. In one run the workers were
///   at the compute programs a change had made new (1,757 queued), and the
///   decoration bake's first draw (`PS_BakeDecorations`) waited
///   its 500 ms for one of them to come free and was dropped: its pipeline
///   was made 0.8 s after its first bind, the driver's part in 11 ms.
///   Graphics pipelines took a driver at most 2.1 s in those runs
///   (90% under 0.45 s); compute pipelines up to 14 s (90% under 2.6 s),
///   and are left to the workers.
/// - A draw or dispatch whose loss lasts ([`Pending::lasting`]) waits on
///   past the frame's wait ([`wait_lasting`]).
///
/// Takes `p` from the queue for the calling thread to make, if it is queued
/// and no worker has taken it ([`Queue::pop`] passes it over then); whether
/// it did.
fn claim(p: &Pending) -> bool {
    let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let state = p.queue_state.load(Ordering::Relaxed);
    if state != QUEUED && state != REQUESTED {
        return false;
    }
    p.queue_state.store(MAKING, Ordering::Relaxed);
    true
}

/// Makes `p` on this thread ([`claim`]ed): counted as a worker counts it,
/// and the last one made says the queue ran out as a worker would (in one run
/// title threads made the last ones of world entry, and the "all
/// made" line after it never came).
///
/// Its creation is counted towards the in-play split
/// ([`super::blobs::in_play`]).
fn make_here(p: &Pending) {
    HERE_NOW.fetch_add(1, Ordering::Relaxed);
    super::blobs::in_play(|| p.make());
    HERE_NOW.fetch_sub(1, Ordering::Relaxed);
    MADE_HERE.fetch_add(1, Ordering::Relaxed);
    finished(p);
}

/// Pipelines made by the title's threads that waited for them ([`claim`]).
static MADE_HERE: AtomicU64 = AtomicU64::new(0);
/// Title threads making a pipeline now ([`make_here`]), workers making one
/// now, and workers started ([`workers`]).
static HERE_NOW: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);
static WORKERS: AtomicU64 = AtomicU64::new(0);

/// Pipelines being made now, by workers and by title threads.
pub(crate) fn making_now() -> u64 {
    BUSY.load(Ordering::Relaxed) + HERE_NOW.load(Ordering::Relaxed)
}

/// What all of a frame's waits past its budget may take ([`wait_lasting`]).
const LASTING_FRAME: Duration = Duration::from_secs(4);

/// Waits on for `p` after the frame's budget ([`wait`]) when what its draw
/// or dispatch writes would be lost for good: up to [`LASTING_FRAME`] for
/// all of a frame's such waits together, and what is banked
/// ([`LASTING_BANK`]), so no frame is held anywhere near the title's watchdog (about 30 s
/// without its main thread advancing, `clancy-loader` `hooks`). A compute
/// pipeline is waited for, not made here: one can take a driver many
/// seconds, and a wait can end.
fn wait_lasting(p: &Arc<Pending>, frame: u64) {
    let _zone = clancy_tracy::zone!("pipeline: wait past the frame's budget");
    /// The frame `frame_spent` is of; what was taken of it; what is
    /// banked ([`LASTING_BANK`]) and when that was last counted.
    struct Spent {
        frame: u64,
        frame_spent: Duration,
        bank: Option<(Duration, Instant)>,
    }
    static SPENT: Mutex<Spent> = Mutex::new(Spent {
        frame: u64::MAX,
        frame_spent: Duration::ZERO,
        bank: None,
    });
    let (charged, left) = {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        let charged = charged_frame(spent.frame, frame, shared_budget());
        if spent.frame != charged {
            (spent.frame, spent.frame_spent) = (charged, Duration::ZERO);
        }
        let now = Instant::now();
        let (banked, at) = spent.bank.unwrap_or((LASTING_BANK, now));
        let room = (banked + now.duration_since(at) / 4).min(LASTING_BANK);
        spent.bank = Some((room, now));
        let left = LASTING_FRAME.saturating_sub(spent.frame_spent).min(room);
        spent.frame_spent += left;
        if let Some((banked, _)) = spent.bank.as_mut() {
            *banked = banked.saturating_sub(left);
        }
        (charged, left)
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    if !p.computes() && claim(p) {
        make_here(p);
    } else {
        bump(p);
        until_made(p, left);
    }
    let whole = started.elapsed();
    BLOCKED_US.fetch_add(whole.as_micros() as u64, Ordering::Relaxed);
    let waited = whole.min(left);
    {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.frame == charged {
            spent.frame_spent = spent.frame_spent.saturating_sub(left - waited);
        }
        if let Some((banked, _)) = spent.bank.as_mut() {
            *banked = (*banked + (left - waited)).min(LASTING_BANK);
        }
    }
    let kept = p.made.get().is_some();
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::debug!(
            frame,
            ms = waited.as_millis() as u64,
            kept,
            "pipeline: a draw or dispatch whose loss would last waited for it past the frame's budget (the first)"
        );
    });
    KEPT[usize::from(!kept)].fetch_add(1, Ordering::Relaxed);
    KEPT_MS.fetch_add(waited.as_millis() as u64, Ordering::Relaxed);
}

/// Waits past the frames' budgets ([`wait_lasting`]) that ended with the
/// pipeline made, and those that did not; and their milliseconds.
static KEPT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static KEPT_MS: AtomicU64 = AtomicU64::new(0);

/// Waits until `p` is made or `left` has passed. At each wake the worker
/// making it, once one has taken it, is raised to normal priority
/// ([`boost_maker`]), outside `DONE`'s lock; `made` is looked at under the
/// lock before each wait, and set before the lock is taken to notify, so no
/// notification is missed. A pipeline still queued when the wait begins has
/// no maker to raise, and the next wake may be its own completion: the
/// worker that takes it raises itself then, the ask being made before
/// ([`boost_on_pop`]).
fn until_made(p: &Pending, left: Duration) {
    let started = Instant::now();
    let (lock, done) = &DONE;
    loop {
        boost_maker(p);
        let held = lock.lock().unwrap_or_else(|e| e.into_inner());
        if p.made.get().is_some() {
            break;
        }
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        let _ = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner());
    }
}

/// The key of the quad mask variant of the pipeline with `key`.
fn quad_key(key: &str) -> String {
    blake3::hash(format!("{key} quad mask").as_bytes()).to_hex()[..32].to_owned()
}

/// Title pipelines by key: the title's creation of one the list named
/// gets the one queued or made already, and so does a second creation of
/// the same.
static SHARED: Mutex<Option<HashMap<String, Arc<Pending>>>> = Mutex::new(None);

/// Graphics pipelines made and kept, and of them those a draw asked for
/// in the last `frames` frames (for the metrics' lines: what releasing
/// the long unused ones would give back). Walks every pipeline under the
/// table's lock: seconds apart at most.
pub(crate) fn use_counts(frames: u64) -> [u64; 2] {
    let since = crate::frame::current().saturating_sub(frames);
    let shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(all) = shared.as_ref() else { return [0, 0] };
    let mut counts = [0, 0];
    for p in all.values() {
        if !p.computes() && matches!(p.made.get(), Some(Some(_))) {
            counts[0] += 1;
            counts[1] += u64::from(p.used.load(Ordering::Relaxed) >= since.max(1));
        }
    }
    counts
}

/// The one pipeline with `p`'s key.
pub(crate) fn shared(p: Pending) -> Arc<Pending> {
    let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    shared.get_or_insert_with(HashMap::new).entry(p.key.clone()).or_insert_with(|| Arc::new(p)).clone()
}

/// Hands `p` to the workers unless it is queued or made, or one of its
/// shaders is skipped (`CLANCY_SKIP_PIPELINES`).
fn queue(p: &Arc<Pending>) {
    // One made and released already has its blob: its first draw makes it,
    // unless the title created it during its world's load: a blob on disk
    // is not a live pipeline, so that one is made and kept now.
    if queue_skips_warmed(p.warmed.load(Ordering::Relaxed), p.world.load(Ordering::Relaxed)) {
        return;
    }
    if super::skipped_shader(&p.shaders).is_none() && !p.shaders.is_empty() {
        start(p, QUEUED);
    }
}

/// Whether [`queue`] leaves a pipeline to its first draw: one warmed from
/// its blob and released, unless it is kept for the world's load.
fn queue_skips_warmed(warmed: bool, world: bool) -> bool {
    warmed && !world
}

/// At the title's creation of a pipeline: the one with its key, queued for
/// the workers. The first creation starts the listed ones ([`listed`]).
pub(crate) fn created(p: Pending) -> Arc<Pending> {
    static LISTED: std::sync::Once = std::sync::Once::new();
    LISTED.call_once(listed);
    CREATED[usize::from(p.computes())].fetch_add(1, Ordering::Relaxed);
    let p = shared(p);
    // The world's load (after the menu's hold, before the render phases):
    // kept once made (`CLANCY_KEEP_WORLD_LOAD`, on unless `0`). Otherwise these
    // are made and let go with nothing asking, and the world's first frames
    // make them again at their draws (139 in the first second of one run, a
    // 1.6 s frame).
    if keep_world_load()
        && !p.computes()
        && in_world_load(
            PHASES_HOOKED.load(Ordering::Relaxed),
            HOLD.load(Ordering::Relaxed),
            PHASES_DONE.load(Ordering::Relaxed),
            HOLD_ENDED_MS.load(Ordering::Relaxed),
            crate::host::now_ms(),
        )
        && world_load_admits(&p)
    {
        p.world.store(true, Ordering::Relaxed);
    }
    queue(&p);
    // `CLANCY_QUAD_PREWARM`: a creation before the render phases (the menu's
    // set, the world's load) has its quad mask variant queued with it, so
    // that the hold and the load make both, and keep it (`keeps_quad_variant`,
    // under the commit guard). Without it, on a start with no list of
    // variants (a new install) each variant's first draw finds none: drawn
    // whole with its base pipeline until the workers have made it
    // (`BudgetedWait::SkipQuadVariant`, the dithered fade-in flickering), or
    // made on the draw thread with `CLANCY_QUAD_VARIANT_WAIT=1`. `shared` and
    // the queue hand back the one already queued or made, so a variant is
    // never queued twice.
    if quad_prewarm()
        && !PHASES_DONE.load(Ordering::Relaxed)
        && let Some(g) = p.graphics.as_deref()
        && g.takes_quad_mask()
    {
        let q = shared(Pending::quad_of(&p));
        if q.made.get().is_none() {
            queue(&q);
            QUAD_AT_CREATION.fetch_add(1, Ordering::Relaxed);
        }
    }
    p
}

/// Pipelines made and kept because the title created them during its
/// world's load ([`Pending::world`]).
static WORLD_LOAD_KEPT: AtomicU64 = AtomicU64::new(0);

/// The fewest creations the world's load marks to keep, and the most when
/// the Windows commit headroom is under every one of [`WORLD_LOAD_TIERS`] or
/// unknown: the world's first second made 139 at their draws in one run, so
/// this covers the entry burst while bounding what an 8-12 GB card or a
/// 16-32 GB PC holds extra.
const WORLD_LOAD_FLOOR: usize = 256;

/// The larger caps, the highest first: from this much Windows commit
/// headroom (bytes), at most this many creations.
const WORLD_LOAD_TIERS: [(u64, usize); 2] = [(16 << 30, 1024), (8 << 30, 512)];

/// The most creations the world's load marks to keep, for the Windows commit
/// headroom when the menu's hold ended: the cap of the first of
/// [`WORLD_LOAD_TIERS`] it reaches, else (or unread) [`WORLD_LOAD_FLOOR`].
fn world_load_cap(headroom_bytes: Option<u64>) -> usize {
    headroom_bytes
        .and_then(|headroom| WORLD_LOAD_TIERS.iter().find(|(from, _)| headroom >= *from))
        .map_or(WORLD_LOAD_FLOOR, |(_, cap)| *cap)
}

/// [`world_load_cap`] as read when the hold ended ([`note_hold_ended`]); the
/// floor until then, so a creation that sees the window open before it sees
/// this store is bounded by the floor.
static WORLD_LOAD_CAP: AtomicUsize = AtomicUsize::new(WORLD_LOAD_FLOOR);

/// Creations the world's load has marked ([`world_load_admits`]).
static WORLD_LOAD_MARKED: AtomicU64 = AtomicU64::new(0);

/// Whether one more creation in the world's load may be marked to keep: not
/// past [`WORLD_LOAD_CAP`], and not once Windows commit headroom is low (the
/// same 4 GiB floor that pauses drawn-pipeline retention).
fn world_load_admits(p: &Pending) -> bool {
    if p.world.load(Ordering::Relaxed) {
        return true;
    }
    let cap = WORLD_LOAD_CAP.load(Ordering::Relaxed);
    let marked = WORLD_LOAD_MARKED.load(Ordering::Relaxed);
    if commit_check_due(marked, cap) {
        refresh_drawn_commit_guard();
    }
    if !world_load_may_mark(marked, cap, DRAWN_COMMIT_LOW.load(Ordering::Relaxed)) {
        return false;
    }
    take_world_load_place(&WORLD_LOAD_MARKED, cap)
}

/// Whether the commit headroom is due a fresh look at `marked` creations of
/// the world's load: on each stride's boundary ([`DRAWN_COMMIT_CHECK_STRIDE`]),
/// but not once the load is full. Every cap falls on a boundary, so without
/// the second test a full load would look again at each creation after it,
/// though it marks nothing more.
fn commit_check_due(marked: u64, cap: usize) -> bool {
    let on_boundary = marked % DRAWN_COMMIT_CHECK_STRIDE == 0;
    on_boundary && under_world_load_cap(marked, cap)
}

/// Counts one more creation in `marked` if that leaves it within `cap`,
/// and says whether it did. Threads that ask at once for the last place
/// get it once: the count never passes the cap, so the end-of-load line's
/// `world_load_marked` is the number marked.
fn take_world_load_place(marked: &AtomicU64, cap: usize) -> bool {
    marked
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| under_world_load_cap(n, cap).then_some(n + 1))
        .is_ok()
}

/// [`world_load_admits`] for `marked` creations so far, the cap and the
/// commit guard.
fn world_load_may_mark(marked: u64, cap: usize, commit_low: bool) -> bool {
    kept_under_commit_guard(under_world_load_cap(marked, cap), commit_low)
}

/// Whether `marked` creations so far leave room for one more under `cap`.
fn under_world_load_cap(marked: u64, cap: usize) -> bool {
    usize::try_from(marked).is_ok_and(|marked| marked < cap)
}

/// Whether `CLANCY_KEEP_WORLD_LOAD` keeps the pipelines made for the world's
/// load: on unless an off word (`0`, `off`, `false`, `no`), as
/// `CLANCY_KEEP_DRAWN_PIPELINES` reads.
fn parse_keep_world_load(value: Option<&str>) -> bool {
    parse_keep_drawn_pipelines(value)
}

fn keep_world_load() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_keep_world_load(std::env::var("CLANCY_KEEP_WORLD_LOAD").ok().as_deref()))
}

/// The detour of the title's render-phase build is placed
/// ([`render_phases_hooked`]): only then does [`wait_until_all_made`] run,
/// so only then can [`PHASES_DONE`] close the world-load window.
static PHASES_HOOKED: AtomicBool = AtomicBool::new(false);

/// When (host ms) the menu's hold ended; 0 while it has not.
static HOLD_ENDED_MS: AtomicU64 = AtomicU64::new(0);

/// The longest the world-load window stays open after the hold, in case the
/// render phases are never built (a title left at its menu).
const WORLD_LOAD_WINDOW_MS: u64 = 600_000;

/// The menu's hold ended: sets the world load's cap for the commit headroom
/// now ([`world_load_cap`]) and opens the world-load window
/// ([`in_world_load`]). Neither unless `CLANCY_KEEP_WORLD_LOAD` is on.
fn note_hold_ended() {
    if keep_world_load() {
        let cap = world_load_cap(SystemCommit::sample().map(|c| c.headroom()));
        WORLD_LOAD_CAP.store(cap, Ordering::Relaxed);
        HOLD_ENDED_MS.store(crate::host::now_ms().max(1), Ordering::Relaxed);
    }
}

/// Called when the detour of the title's render-phase build is placed.
pub(crate) fn render_phases_hooked() {
    PHASES_HOOKED.store(true, Ordering::Relaxed);
}

/// Whether a creation now falls in the world's load: the render-phase
/// detour is placed, the hold is over, the phases are not built yet, and
/// the hold ended less than [`WORLD_LOAD_WINDOW_MS`] ago. Without the
/// detour nothing would close the window, so it never opens.
fn in_world_load(hooked: bool, hold: bool, phases_done: bool, hold_ended_ms: u64, now_ms: u64) -> bool {
    hooked && !hold && !phases_done && hold_ended_ms != 0 && now_ms.saturating_sub(hold_ended_ms) < WORLD_LOAD_WINDOW_MS
}

/// Queues every pipeline the list of earlier runs names
/// (`super::created`), on a thread of its own, and starts the progress
/// ([`progress`]). The title creates its first pipelines in its first
/// seconds, before its menu; from then the workers have the whole set, the
/// second batch included, which the title itself creates only when its
/// world loads.
///
/// Prewarm quad mask variants ([`Pending::quad_of`]) only for pipeline
/// keys a previous draw requested. Many pipelines share render targets
/// with fading draws but never use the mask. A first request for a new
/// variant is handled by [`ready`], including its usual cache lookup.
/// `CLANCY_QUAD_PREWARM=1` ([`quad_prewarm`]) adds the variant of every
/// pipeline that can take the mask.
fn listed() {
    // What the hold is for, settled before anything is queued: a creation
    // queues in the first lane or behind it by it ([`start`]).
    hold_drawn();
    let _ = HELD_FROM.set(Instant::now());
    HOLD.store(true, Ordering::Relaxed);
    let spawned = std::thread::Builder::new().name("clancy-pipelines-listed".into()).spawn(|| {
        let began = Instant::now();
        // Before any listed pipeline is queued: those it names are then
        // passed over undescribed (`Pending::make`).
        super::manifest::load();
        let with_variant = super::created::quads();
        let [mut queued, mut variants] = [0u64; 2];
        // What is read here is also what the first save of the list needs
        // of the files (`super::created::seed`), so that the blobs' writer
        // does not read and key them again; only when both read whole.
        let read = super::blobs::dir().map(|dir| super::created::read_listed(dir, |pending| {
            let p = shared(pending);
            queue(&p);
            queued += 1;
            // `CLANCY_QUAD_PREWARM=1`: also every pipeline that can take the
            // quad sample mask (the title's dithered fade-in), not only those
            // an earlier run's draw asked a variant of. An unseen variant is
            // not ready at its first fade-in draw: since v1.2.1 that draw is
            // drawn whole with the base pipeline until the workers have made
            // it (by default), or waits for it to be compiled on the draw
            // thread, 0.3-1.8 s each (83 of one run's 93 in-play compiles),
            // with `CLANCY_QUAD_VARIANT_WAIT=1`. Prewarmed, it is made here and
            // kept (`keeps_quad_variant`), so it is ready. Guessing is why it
            // is opt-in: #109 narrowed the startup prewarm to the variants
            // used before, as guessed ones caused real creations on warm
            // starts. `takes_quad_mask` keeps the guess to pipelines that can
            // take the mask at all.
            if let Some(g) = p.graphics.as_deref()
                && (with_variant.contains(p.key()) || (quad_prewarm() && g.takes_quad_mask()))
            {
                queue(&shared(Pending::quad_of(&p)));
                variants += 1;
            }
            p
        }));
        let without_shader = match read {
            Some(Ok(read)) => {
                let n = read.without_shader;
                super::created::seed(read);
                n
            }
            Some(Err(e)) => {
                tracing::warn!(error = %e, "pipelines: the listed creations could not be read");
                0
            }
            None => 0,
        };
        tracing::info!(
            listed = queued + without_shader,
            queued,
            quad_mask_variants = variants,
            without_a_stored_shader = without_shader,
            ms = began.elapsed().as_millis() as u64,
            "pipelines: those of the title's creations in earlier runs are queued"
        );
        LISTED_QUEUED.store(true, Ordering::Relaxed);
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "pipelines: no thread to queue the listed ones");
        LISTED_QUEUED.store(true, Ordering::Relaxed);
    }
    progress();
}

/// `CLANCY_QUAD_PREWARM=1`: [`listed`] and [`created`] also prewarm the quad
/// mask variant of every pipeline that can take the mask
/// (`GraphicsState::takes_quad_mask`), not only those a draw asked for in an
/// earlier run. Opt-in: upstream's #109 narrowed the startup prewarm to
/// previously used variants because guessing caused real creations on warm
/// starts. Since v1.2.1 every quad mask variant made is kept resident while
/// the commit headroom holds (`keeps_quad_variant`), so the guessed ones cost
/// memory too; the drawn-pipeline commit guard pauses that.
fn quad_prewarm() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_quad_prewarm(std::env::var("CLANCY_QUAD_PREWARM").ok().as_deref());
        if on {
            tracing::info!("pipelines (CLANCY_QUAD_PREWARM): quad mask variants of every depth-tested triangle pipeline are prewarmed");
        }
        on
    })
}

/// The value of `CLANCY_QUAD_PREWARM`: on only for `1`.
fn parse_quad_prewarm(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Quad mask variants queued with their pipeline's creation before the
/// render phases (`CLANCY_QUAD_PREWARM`).
static QUAD_AT_CREATION: AtomicU64 = AtomicU64::new(0);

/// Whether [`listed`] has queued all it had.
static LISTED_QUEUED: AtomicBool = AtomicBool::new(false);

/// Whether every graphics pipeline earlier runs listed is made and kept
/// while the title is held at its menu (`CLANCY_PIPELINES_ALL=1`), not only
/// the compute ones: by default a graphics pipeline whose blob is on disk is
/// not made then and is made from its blob at its first draw, a hitch where
/// a scene brings many at once; kept, each holds the driver's memory for its
/// code from the start.
fn all_kept() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("CLANCY_PIPELINES_ALL").is_ok_and(|v| v.trim() == "1");
        tracing::info!(on, "pipelines: every listed graphics pipeline made and kept at the menu (CLANCY_PIPELINES_ALL)");
        on
    })
}

/// Whether the title is kept at its menu ([`holding_input`]).
static HOLD: AtomicBool = AtomicBool::new(false);

/// When the hold began (the title's first creation of a pipeline).
static HELD_FROM: OnceLock<Instant> = OnceLock::new();

/// Milliseconds since the hold began.
fn held_ms() -> u64 {
    HELD_FROM.get().map_or(0, |at| at.elapsed().as_millis() as u64)
}

/// A `drawn` hold is over ([`hold_drawn`]): the workers take their roles
/// after it ([`role`]).
static DRAWN_RELEASED: AtomicBool = AtomicBool::new(false);

/// Whether the title gets no input yet: from its first creation of a
/// pipeline until the workers' queue has been empty for [`HOLD_EMPTY`]
/// with the listed pipelines queued. The title's menu shows and its world
/// does not start; the menu's own first batch is created within 4 s of
/// the first creation (58,003 graphics pipelines), far
/// faster than the workers make it, so a queue that long empty has no
/// more coming before a button is pressed. Held once: the pipelines the title creates
/// later (the second batch of a first run, with no list; tens in play)
/// are made beside the title. With a `drawn` hold ([`hold_drawn`]) the
/// first lane's queue is the one that has to stand empty.
pub fn holding_input() -> bool {
    HOLD.load(Ordering::Relaxed)
}

const HOLD_EMPTY: Duration = Duration::from_secs(3);

/// How long [`wait_until_all_made`] holds the title with no pipeline made before it lets it go.
const HOLD_STUCK: Duration = Duration::from_secs(180);

/// The title's render phases are built ([`wait_until_all_made`] returned):
/// its creations from then are in play.
static PHASES_DONE: AtomicBool = AtomicBool::new(false);

/// Whether the title's render phases are built ([`PHASES_DONE`]): the world's load is over.
pub(crate) fn world_phases_built() -> bool {
    PHASES_DONE.load(Ordering::Relaxed)
}

/// Whether the title stands in [`wait_until_all_made`] (its watchdog is
/// fed meanwhile, [`feeder`]).
static AT_PHASES: AtomicBool = AtomicBool::new(false);

/// Returns when no pipeline is queued or being made: called on the
/// title's thread where the title itself waits for all its pipeline jobs,
/// at the end of the routine that builds its render phases
/// (`frame_render_phases_create`).
/// That routine's constructors create the
/// title's second batch, some 23,500 pipelines, after the start is
/// pressed, and then wait with no limit for the console's compiles; here
/// a creation returns at once, so that wait is over at once and the world
/// started 23 s later with the batch still being made. In a run whose
/// list named the batch ([`listed`]) the queue is empty by then, and this
/// returns at once; in a first run the title stands on its loading screen
/// until the batch is made, the count at the top ([`progress`]).
///
/// With a `drawn` hold ([`hold_drawn`]) only the first lane is waited for
/// ([`FIRST_WAITING`]); the rest goes on being made beside the world.
pub fn wait_until_all_made() {
    let began = Instant::now();
    let drawn = hold_drawn();
    let counted = if drawn { &FIRST_WAITING } else { &WAITING };
    let waiting = counted.load(Ordering::Relaxed);
    feeder();
    AT_PHASES.store(true, Ordering::Relaxed);
    // The count not going down for [`HOLD_STUCK`]: the hold ends and says so, the rest made
    // beside the world (a worker that never comes back holds no player on the loading screen).
    let (mut last, mut since) = (counted.load(Ordering::Relaxed), Instant::now());
    loop {
        let now = counted.load(Ordering::Relaxed);
        if now == 0 {
            break;
        }
        if now < last {
            (last, since) = (now, Instant::now());
        } else if since.elapsed() >= HOLD_STUCK {
            tracing::warn!(
                left = now,
                queued_at_its_start = waiting,
                all_left = WAITING.load(Ordering::Relaxed),
                s = HOLD_STUCK.as_secs(),
                "pipelines: none was made for a while; the title is held no longer, the rest are made beside the world"
            );
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    AT_PHASES.store(false, Ordering::Relaxed);
    PHASES_DONE.store(true, Ordering::Relaxed);
    crate::drivercache::warm_after_phases();
    if drawn {
        tracing::info!(
            queued_at_its_start = waiting,
            ms = began.elapsed().as_millis() as u64,
            still_made_in_the_background = WAITING.load(Ordering::Relaxed),
            "pipelines: the title's render phases are built, it was held until those drawn and dispatched before \
             were made (CLANCY_PIPELINE_HOLD=drawn)"
        );
        return;
    }
    tracing::info!(
        queued_at_its_start = waiting,
        ms = began.elapsed().as_millis() as u64,
        "pipelines: the title's render phases are built, it was held until every queued pipeline was made"
    );
    if keep_world_load() {
        tracing::info!(
            world_load_kept = WORLD_LOAD_KEPT.load(Ordering::Relaxed),
            world_load_marked = WORLD_LOAD_MARKED.load(Ordering::Relaxed),
            world_load_cap = WORLD_LOAD_CAP.load(Ordering::Relaxed),
            "pipelines: the world's load is over, no more of its pipelines are marked to keep (CLANCY_KEEP_WORLD_LOAD=0 to disable)"
        );
    }
}

/// Pipelines made of those ever queued (by workers and by title threads).
static FINISHED: AtomicU64 = AtomicU64::new(0);

/// Of [`WAITING`]: those queued in the first lane ([`Queue::push`]) and not
/// made yet; and of [`FINISHED`], those of the first lane.
static FIRST_WAITING: AtomicU64 = AtomicU64::new(0);
static FIRST_FINISHED: AtomicU64 = AtomicU64::new(0);

/// `p` left the queue made.
fn finished(p: &Pending) {
    FINISHED.fetch_add(1, Ordering::Relaxed);
    if p.first.swap(false, Ordering::Relaxed) {
        FIRST_FINISHED.fetch_add(1, Ordering::Relaxed);
        FIRST_WAITING.fetch_sub(1, Ordering::Relaxed);
    }
    if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
        say_drained();
    }
}

/// Whether a startup is warming from the blobs on disk or rebuilding them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WarmKind {
    /// At least a quarter of all completed pipelines were created from their
    /// blobs (or none had to be made: everything asked for was loaded).
    WarmReuse,
    /// Nothing was made and nothing was loaded: every listed pipeline's entry
    /// was already on disk and the manifest passed it over undescribed. A
    /// fully warm start, though `loaded` is 0.
    ManifestSkip,
    /// Almost nothing was loaded from a blob for this build, driver or shader
    /// set: the pipelines are being made again, as after a one-time
    /// invalidation.
    ColdRebuild,
}

impl WarmKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::WarmReuse => "warm reuse",
            Self::ManifestSkip => "manifest skip",
            Self::ColdRebuild => "cold rebuild",
        }
    }
}

/// Classifies a start by `loaded` successful creations from blobs, `skipped`
/// entries the manifest passed over because their file was already on disk,
/// and `compiled` made without one. A cold rebuild makes nearly everything
/// without a blob, as after a one-time blob-identity change; a warm start
/// loads at least a quarter of all completed pipelines (`loaded + compiled`)
/// from blobs, so `3 * loaded >= compiled`. Making nothing is warm too: a
/// listed start whose entries were all on disk compiles nothing, and no load
/// is needed when nothing is drawn or prefetched.
fn warm_kind(loaded: u64, skipped: u64, compiled: u64) -> WarmKind {
    if compiled == 0 {
        return if loaded > 0 {
            WarmKind::WarmReuse
        } else if skipped > 0 {
            WarmKind::ManifestSkip
        } else {
            WarmKind::ColdRebuild
        };
    }
    if loaded > 0 && loaded.saturating_mul(3) >= compiled {
        WarmKind::WarmReuse
    } else {
        WarmKind::ColdRebuild
    }
}

/// The fields and message of the warm-start INFO line. `loaded` is successful
/// `create(Some(&blob))` calls; `skipped` is entries found on disk and passed
/// over without being created, which is not a reuse of the blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WarmReport {
    loaded: u64,
    skipped: u64,
    compiled: u64,
    kind: WarmKind,
}

impl WarmReport {
    fn new(loaded: u64, skipped: u64, compiled: u64) -> Self {
        Self {
            loaded,
            skipped,
            compiled,
            kind: warm_kind(loaded, skipped, compiled),
        }
    }

    /// `pipelines: warm start reusing N blobs, K made without (...); S
    /// already on disk and skipped`.
    fn message(self) -> String {
        format!(
            "pipelines: warm start reusing {} blobs, {} made without ({}); {} already on disk and skipped",
            self.loaded,
            self.compiled,
            self.kind.as_str(),
            self.skipped
        )
    }
}

/// Whether the progress thread may publish the warm-start line. The listed
/// scan runs in the background while the first created pipelines can already
/// be made, so wait for it before classifying the whole start; after that,
/// say it at the first drain or at most every 30 s while a long rebuild runs.
fn should_say_warm_start(
    hold: bool,
    made: u64,
    listed: bool,
    due: bool,
    drained: bool,
    said: bool,
) -> bool {
    hold && made > 0 && listed && (due || (drained && !said))
}

/// Starts the thread that shows the queue's progress across the top of
/// the picture while pipelines are being made, a bar and "made / of" for
/// the batch since the queue was last empty (while the title is held, and
/// later for a batch of [`SHOWN_FROM`] or more), and that ends the hold.
///
/// With a `drawn` hold ([`hold_drawn`]) the count and the hold are those of
/// the first lane ([`FIRST_WAITING`]); what is made after it in the
/// background is not shown, and said in a line when it is all made.
fn progress() {
    /// A batch smaller than this after the hold is not shown: a handful
    /// made in play would flash the bar.
    const SHOWN_FROM: u64 = 10;
    /// How often the warm-start line may repeat while a long rebuild runs.
    const WARM_EVERY: Duration = Duration::from_secs(30);
    let drawn = hold_drawn();
    let (counted, done) = if drawn { (&FIRST_WAITING, &FIRST_FINISHED) } else { (&WAITING, &FINISHED) };
    let spawned = std::thread::Builder::new().name("clancy-pipelines-progress".into()).spawn(move || {
        // What was finished when the batch began, and since when the queue is empty.
        let mut batch_from = done.load(Ordering::Relaxed);
        let mut batch_made_from = super::blobs::MADE.load(Ordering::Relaxed);
        let mut batch_loaded_from = super::blobs::LOADED.load(Ordering::Relaxed);
        let mut empty_since: Option<Instant> = None;
        let mut shown: Option<(u64, u64, bool)> = None;
        let started = Instant::now();
        let mut warm_at: Option<Instant> = None;
        let mut last_commit_sample = Instant::now();
        let mut commit_warning_active = false;
        // After a `drawn` hold: when it ended, and all that was finished then.
        let mut background: Option<(Instant, u64)> = None;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            if (keep_graphics_pipelines() || keep_drawn_pipelines_enabled())
                && last_commit_sample.elapsed() >= COMMIT_SAMPLE_INTERVAL
            {
                last_commit_sample = Instant::now();
                if let Some(commit) = SystemCommit::sample() {
                    if keep_graphics_pipelines() {
                        let low = commit.headroom() < LOW_COMMIT_HEADROOM_BYTES;
                        if low && !commit_warning_active {
                            commit.report(LOW_COMMIT_HEADROOM_BYTES, "running");
                        }
                        commit_warning_active = low;
                    }
                    if low_sample_releases_code(keep_drawn_pipelines_enabled(), commit.headroom()) {
                        refresh_drawn_commit_guard();
                        CODE_RELEASE_ASKED.store(true, Ordering::Relaxed);
                    }
                }
            }
            // The next slice of a release of the translations' code under way, a slice a turn.
            super::release_some();
            // The pause seen here or by a pipeline's maker ([`CODE_RELEASE_ASKED`]).
            if CODE_RELEASE_ASKED.swap(false, Ordering::Relaxed) {
                super::release_code("Windows commit headroom under 4 GiB");
            }
            if let Some((since, from)) = background
                && WAITING.load(Ordering::Relaxed) == 0
            {
                background = None;
                tracing::info!(
                    made = FINISHED.load(Ordering::Relaxed).saturating_sub(from),
                    s = since.elapsed().as_secs(),
                    workers_raised_for_waits = BOOSTS.load(Ordering::Relaxed),
                    "pipelines: the rest is made, in the background since the title got its input \
                     (CLANCY_PIPELINE_HOLD=drawn)"
                );
                // The start's translations' code is read again only by a pipeline made later.
                super::release_code("the pipelines queued at the start are made");
            }
            let waiting = counted.load(Ordering::Relaxed);
            let made = done.load(Ordering::Relaxed).saturating_sub(batch_from);
            let of = made + waiting;
            let compiled = super::blobs::MADE.load(Ordering::Relaxed).saturating_sub(batch_made_from);
            let loaded = super::blobs::LOADED.load(Ordering::Relaxed).saturating_sub(batch_loaded_from);
            let loading_cache = loaded > 0 && loaded >= compiled;
            let hold = HOLD.load(Ordering::Relaxed);
            // Say once whether this start is reusing the blobs on disk, so a
            // long queue from a one-time rebuild is not mistaken for a hang:
            // at the first drain, or every 30 s while a long rebuild runs,
            // but only once the whole listed queue has been published.
            let drained = waiting == 0 && made > 0;
            let due = warm_at.map_or(
                started.elapsed() >= WARM_EVERY,
                |at| at.elapsed() >= WARM_EVERY,
            );
            let listed = LISTED_QUEUED.load(Ordering::Relaxed);
            if should_say_warm_start(hold, made, listed, due, drained, warm_at.is_some()) {
                warm_at = Some(Instant::now());
                let report = WarmReport::new(
                    super::blobs::LOADED.load(Ordering::Relaxed),
                    super::blobs::PASSED_OVER.load(Ordering::Relaxed),
                    super::blobs::MADE.load(Ordering::Relaxed),
                );
                tracing::info!(
                    loaded_from_blob = report.loaded,
                    already_on_disk_skipped = report.skipped,
                    made_without_blob = report.compiled,
                    warm = report.kind.as_str(),
                    "{}",
                    report.message()
                );
            }
            if waiting == 0 {
                let since = *empty_since.get_or_insert_with(Instant::now);
                if hold && LISTED_QUEUED.load(Ordering::Relaxed) && since.elapsed() >= HOLD_EMPTY {
                    note_hold_ended();
                    HOLD.store(false, Ordering::Relaxed);
                    let (shader_cache_hits, shader_cache_misses) = crate::shader_cache::counts();
                    // The `_s` times are thread-seconds summed over every
                    // thread since the start, as in the "host pipelines: all
                    // made" line: they run past the wall time with workers
                    // side by side.
                    let secs = |ns: &AtomicU64| ns.load(Ordering::Relaxed) as f64 / 1e9;
                    if drawn {
                        {
                            // Under the queue's lock, then every worker
                            // looks at its role again ([`next`]).
                            let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                            DRAWN_RELEASED.store(true, Ordering::Relaxed);
                            AVAILABLE.notify_all();
                        }
                        background = Some((Instant::now(), FINISHED.load(Ordering::Relaxed)));
                        tracing::info!(
                            made,
                            held_ms = held_ms(),
                            made_in_the_background = WAITING.load(Ordering::Relaxed),
                            background_workers = background_workers(),
                            resident_graphics = KEPT_FOR_DRAWS.load(Ordering::Relaxed),
                            loaded_with_blob = super::blobs::LOADED.load(Ordering::Relaxed),
                            skipped_with_blob = super::blobs::PASSED_OVER.load(Ordering::Relaxed),
                            created_without_blob = super::blobs::MADE.load(Ordering::Relaxed),
                            manifest_skipped = super::manifest::SKIPPED.load(Ordering::Relaxed),
                            translating_s = format_args!("{:.1}", secs(&super::TRANSLATION_NS[0])),
                            waiting_for_translations_s = format_args!("{:.1}", secs(&super::TRANSLATION_NS[1])),
                            workers_making_s = format_args!("{:.1}", secs(&WORKER_NS[1])),
                            pipeline_queue_peak = HOLD_PEAK.load(Ordering::Relaxed),
                            blob_writer_queue_peak = super::blobs::queue_peak(),
                            shader_cache_hits,
                            shader_cache_misses,
                            worker_priority_boosts = BOOSTS.load(Ordering::Relaxed),
                            "pipelines: those drawn and dispatched before are made, the title gets its input \
                             (CLANCY_PIPELINE_HOLD=drawn)"
                        );
                    } else {
                        tracing::info!(
                            made,
                            held_ms = held_ms(),
                            resident_graphics = KEPT_FOR_DRAWS.load(Ordering::Relaxed),
                            loaded_with_blob = super::blobs::LOADED.load(Ordering::Relaxed),
                            skipped_with_blob = super::blobs::PASSED_OVER.load(Ordering::Relaxed),
                            created_without_blob = super::blobs::MADE.load(Ordering::Relaxed),
                            manifest_skipped = super::manifest::SKIPPED.load(Ordering::Relaxed),
                            translating_s = format_args!("{:.1}", secs(&super::TRANSLATION_NS[0])),
                            waiting_for_translations_s = format_args!("{:.1}", secs(&super::TRANSLATION_NS[1])),
                            workers_making_s = format_args!("{:.1}", secs(&WORKER_NS[1])),
                            pipeline_queue_peak = HOLD_PEAK.load(Ordering::Relaxed),
                            blob_writer_queue_peak = super::blobs::queue_peak(),
                            shader_cache_hits,
                            shader_cache_misses,
                            worker_priority_boosts = BOOSTS.load(Ordering::Relaxed),
                            "pipelines: every queued one is made, the title gets its input"
                        );
                    }
                    if quad_prewarm() {
                        tracing::info!(
                            quad_variants_at_creation = QUAD_AT_CREATION.load(Ordering::Relaxed),
                            "pipelines (CLANCY_QUAD_PREWARM): quad mask variants queued with their pipeline's creation"
                        );
                    }
                    if preload_asked(std::env::var("CLANCY_PRELOAD").ok().as_deref()) {
                        preload_done(made);
                    }
                    // The start's translations' code is read again only by a pipeline made later.
                    // After a `drawn` hold the rest is still made: let go once it is (above).
                    if !drawn {
                        super::release_code("the pipelines queued at the start are made");
                    }
                }
                if !HOLD.load(Ordering::Relaxed) {
                    batch_from = done.load(Ordering::Relaxed);
                    batch_made_from = super::blobs::MADE.load(Ordering::Relaxed);
                    batch_loaded_from = super::blobs::LOADED.load(Ordering::Relaxed);
                    if shown.take().is_some() {
                        crate::overlay::hide_top();
                    }
                    continue;
                }
            } else {
                empty_since = None;
            }
            if (hold || of >= SHOWN_FROM) && shown != Some((made, of, loading_cache)) {
                shown = Some((made, of, loading_cache));
                crate::overlay::show_at_top(progress_panel(made, of, loading_cache));
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "pipelines: no thread for their progress, the title is not held at its menu");
        note_hold_ended();
        HOLD.store(false, Ordering::Relaxed);
    }
}

/// The progress panel: the count, and a bar under it, the panel widened
/// for a title longer than the English one ([`crate::overlay::Panel::fit`]).
fn progress_panel(made: u64, of: u64, loading_cache: bool) -> crate::overlay::Panel {
    use crate::overlay::{Band, Panel, Row, Span, Tone};
    const COLUMNS: u16 = 40;
    let key = if loading_cache { "overlay.loading_pipelines" } else { "overlay.compiling_pipelines" };
    let title = clancy_core::i18n::text(key);
    const HINT: &str = "You can continue once the pipelines are compiled.";
    let count = format!("{made} / {of}");
    let count_w = clancy_core::i18n::display_width(&count) as u16;
    let filled = (made * u64::from(u16::MAX)).checked_div(of).map_or(u16::MAX, |f| f as u16);
    Panel {
        columns: COLUMNS,
        rows: vec![
            Row {
                band: Band::Plain,
                spans: vec![
                    Span { column: 0, text: title.into(), tone: Tone::Text },
                    Span { column: COLUMNS.saturating_sub(count_w), text: count, tone: Tone::Value },
                ],
            },
            Row { band: Band::Meter { parts: vec![(filled, [220, 36, 60])], mark: None, thick: 4 }, spans: Vec::new() },
            Row { band: Band::Plain, spans: vec![Span { column: 0, text: HINT.into(), tone: Tone::Dim }] },
        ],
    }
    .fit(COLUMNS)
}

/// Title pipelines created (with shaders): graphics and mesh, compute.
static CREATED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The frame a wait of `frame` is charged to, `current` being the frame the
/// budget is of now (`u64::MAX`: none yet). A newer frame begins a budget
/// of its own. An older one (a recording thread still on a frame another
/// thread has left) began one too, until now: five recording threads on
/// two frames handed the budget back and forth, each turn a whole budget
/// again. With `shared` it takes what is left of the newer frame's
/// instead, never nothing more than that (a wait of zero drops a draw for
/// a frame).
fn charged_frame(current: u64, frame: u64, shared: bool) -> u64 {
    if current == u64::MAX || frame >= current || !shared { frame } else { current }
}

/// `CLANCY_WAIT_BUDGET_SHARED=1`: a wait of a frame older than the
/// budget's takes the newer frame's budget ([`charged_frame`]). Off by
/// default until measured. (An idea from Ocean Drive's monotonic wait
/// budgets, GPL-3.0-or-later; written here anew.)
fn shared_budget() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let on = std::env::var("CLANCY_WAIT_BUDGET_SHARED").is_ok_and(|v| v.trim() == "1");
        if on {
            tracing::info!("pipeline: a wait of an older frame takes the newer frame's budget (CLANCY_WAIT_BUDGET_SHARED)");
        }
        on
    });
    *ON
}

/// Waits for `p` while frame `frame` has budget left ([`WAIT_BUDGET`]).
///
/// The frame's budget is one for all threads together: a thread that
/// waits takes what is left of it and gives back what it did not use.
/// Counted only when a wait had ended, the budget was one per thread: each
/// of the title's five recording threads began its first wait of a frame
/// with nothing counted yet and waited the whole half second, 2.5 s of
/// waiting in every frame in which pipelines were being made (several runs:
/// "2504 ms waiting for pipelines" in each such frame).
fn run_with_frame_budget(
    spent_lock: &Mutex<(u64, Duration)>,
    budget: Duration,
    frame: u64,
    f: impl FnOnce(Duration),
) {
    let (charged, left) = {
        let mut spent = spent_lock.lock().unwrap_or_else(|e| e.into_inner());
        let charged = charged_frame(spent.0, frame, shared_budget());
        if spent.0 != charged {
            *spent = (charged, Duration::ZERO);
        }
        let left = budget.saturating_sub(spent.1);
        spent.1 += left;
        (charged, left)
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    f(left);
    let whole = started.elapsed();
    BLOCKED_US.fetch_add(whole.as_micros() as u64, Ordering::Relaxed);
    let waited = whole.min(left);
    {
        let mut spent = spent_lock.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == charged {
            spent.1 = spent.1.saturating_sub(left - waited);
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::PipelineWaitUs, whole.as_micros() as u64);
}

fn wait(p: &Pending, frame: u64) {
    let _zone = clancy_tracy::zone!("pipeline: wait in the frame's budget");
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now).
    static SPENT: Mutex<(u64, Duration)> = Mutex::new((u64::MAX, Duration::ZERO));
    run_with_frame_budget(&SPENT, WAIT_BUDGET, frame, |left| {
        // (A graphics pipeline takes a driver well under the budget mostly;
        // one made here can take longer, and the frame's budget is spent then.)
        if !p.computes() && claim(p) {
            make_here(p);
        } else {
            until_made(p, left);
        }
    });
}

/// Waits up to `budget` per title frame (shared across all threads) for a
/// worker to finish `p`, never calling `make_here()` on the title thread.
fn wait_budgeted(p: &Pending, frame: u64, budget: Duration) {
    let _zone = clancy_tracy::zone!("pipeline: budgeted worker wait");
    static SPENT: Mutex<(u64, Duration)> = Mutex::new((u64::MAX, Duration::ZERO));
    run_with_frame_budget(&SPENT, budget, frame, |left| {
        until_made(p, left);
    });
}

/// Where a pipeline stands with the makers.
const NOT_QUEUED: u8 = 0;
/// Listed, or created by the title, and asked for by nothing yet.
const QUEUED: u8 = 1;
/// A draw or dispatch asks for it now ([`ready`]): ahead of the queued.
const REQUESTED: u8 = 2;
const MAKING: u8 = 3;

/// The workers' queue: what a draw or dispatch asks for, then the first
/// lane (a `drawn` hold's, [`hold_drawn`]; empty with an `all` hold), then
/// the rest; in each lane the compute pipelines ahead of the graphics ones,
/// each in the order queued.
struct Queue {
    /// The first lane's compute pipelines, ahead of its graphics ones, as
    /// in the rest ([`Queue::compute_queued`]).
    first_compute: VecDeque<Arc<Pending>>,
    first: VecDeque<Arc<Pending>>,
    /// Compute pipelines, made ahead of the graphics variants: the slowest
    /// to make start with every worker free, not as the last few. (Each
    /// lane in the order queued: largest shaders first took a quarter
    /// longer, 2,164 s against 1,731 s for the whole set made anew.)
    compute_queued: VecDeque<Arc<Pending>>,
    queued: VecDeque<Arc<Pending>>,
    requested: VecDeque<Arc<Pending>>,
    /// Every shader a popped pipeline had ([`Pending::stage_keys`]): the
    /// first pipeline with one has the driver compile it.
    started: BTreeSet<usize>,
    /// Of those, the ones the first pipeline is still being made with, and
    /// by which worker: until that worker pops again ([`Queue::done`]).
    compiling: Vec<(usize, usize)>,
}

/// How far into a graphics lane [`Queue::pop`] looks for a pipeline whose
/// new shaders no other worker is compiling: a material's variants run to
/// more than 64 in the world's load (a model of the queue over 22,882
/// pipelines left 441 such starts at 64, 4 at 256).
const GRAPHICS_SCAN: usize = 256;

/// Whether the graphics lanes pass over pipelines whose new shaders another
/// worker is compiling ([`take_graphics`]); CLANCY_PIPELINE_SCAN=0 takes them
/// in order.
fn graphics_scan() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("CLANCY_PIPELINE_SCAN").is_ok_and(|v| v.trim() == "0"))
}

/// The first queued graphics pipeline of `lane` none of whose shaders
/// another worker is compiling for the first time, within [`GRAPHICS_SCAN`]
/// of the front; else the front one. The host driver compiles each new
/// shader at the pipeline it first comes with and reuses it whatever the
/// partner or state (NVIDIA, cold cache: 5.0 s for a pipeline with a new
/// mesh and pixel shader, 37 ms with both compiled), and the title creates a
/// material's variants one after another: taken in order, several workers
/// start pipelines sharing a shader still being compiled, and the driver
/// compiles it once each. Only the order changes, never what is made.
fn take_graphics(lane: &mut VecDeque<Arc<Pending>>, compiling: &[(usize, usize)], scan: bool) -> Option<Arc<Pending>> {
    // A queued entry can have been asked for since, and claimed.
    while lane.front().is_some_and(|p| p.queue_state.load(Ordering::Relaxed) != QUEUED) {
        lane.pop_front();
    }
    let at = if !scan || compiling.is_empty() {
        0
    } else {
        lane.iter()
            .take(GRAPHICS_SCAN)
            .position(|p| {
                p.queue_state.load(Ordering::Relaxed) == QUEUED
                    && !p.stage_keys().any(|k| compiling.iter().any(|&(_, c)| c == k))
            })
            .unwrap_or(0)
    };
    lane.remove(at)
}

/// The first entry of `lane` that still stands at `state`, taken off it.
fn take_at(lane: &mut VecDeque<Arc<Pending>>, state: u8) -> Option<Arc<Pending>> {
    std::iter::from_fn(|| lane.pop_front()).find(|p| p.queue_state.load(Ordering::Relaxed) == state)
}

impl Queue {
    const fn new() -> Self {
        Self {
            first_compute: VecDeque::new(),
            first: VecDeque::new(),
            compute_queued: VecDeque::new(),
            queued: VecDeque::new(),
            requested: VecDeque::new(),
            started: BTreeSet::new(),
            compiling: Vec::new(),
        }
    }

    /// Worker `worker` made what it popped last (or leaves).
    fn done(&mut self, worker: usize) {
        self.compiling.retain(|&(w, _)| w != worker);
    }

    /// Queues a pipeline (in the first lane if `first`, and counted in it
    /// then: [`Pending::first`]), or puts a queued one among those asked
    /// for. Returns whether it is new to the queue, or `None` if nothing
    /// changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8, first: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if first {
            p.first.store(true, Ordering::Relaxed);
            if p.computes() {
                self.first_compute.push_back(p.clone());
            } else {
                self.first.push_back(p.clone());
            }
        } else if p.computes() {
            self.compute_queued.push_back(p.clone());
        } else {
            self.queued.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    /// The next to make for worker `worker`, marked as being made by it
    /// ([`Pending::maker`]) under the queue's lock, and whether it is of the
    /// rest (not asked for, not of the first lane); of the rest only if `rest`.
    fn pop(&mut self, rest: bool, worker: usize) -> Option<(Arc<Pending>, bool)> {
        self.done(worker);
        let scan = graphics_scan();
        // A requested entry can have been claimed by a title thread ([`claim`]);
        // a queued one can have been asked for since, and claimed.
        let asked_or_first = take_at(&mut self.requested, REQUESTED)
            .or_else(|| take_at(&mut self.first_compute, QUEUED))
            .or_else(|| take_graphics(&mut self.first, &self.compiling, scan));
        let (p, of_rest) = match asked_or_first {
            Some(p) => (p, false),
            None if rest => {
                let p = take_at(&mut self.compute_queued, QUEUED)
                    .or_else(|| take_graphics(&mut self.queued, &self.compiling, scan))?;
                (p, true)
            }
            None => return None,
        };
        for key in p.stage_keys() {
            if self.started.insert(key) {
                self.compiling.push((worker, key));
            }
        }
        p.queue_state.store(MAKING, Ordering::Relaxed);
        p.maker.store(worker_id(worker), Ordering::Release);
        Some((p, of_rest))
    }
}
static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();

/// Queues `p`, or puts it ahead of the queued for a draw that asks. Queue
/// changes and worker claims happen under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    // An ask looks under the lock ([`Queue::push`]): a worker may be about
    // to release the pipeline it is making ([`Pending::make`]).
    if priority != REQUESTED && p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make();
        }
        return;
    }
    let first = priority == QUEUED && hold_drawn() && p.first_lane();
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority, first) {
        if new {
            let waiting = WAITING.fetch_add(1, Ordering::Relaxed) + 1;
            PEAK.fetch_max(waiting, Ordering::Relaxed);
            HOLD_PEAK.fetch_max(waiting, Ordering::Relaxed);
            if p.first.load(Ordering::Relaxed) {
                FIRST_WAITING.fetch_add(1, Ordering::Relaxed);
            }
        }
        // After a `drawn` hold not every worker makes everything ([`role`]):
        // one woken that may not take this would leave it waiting.
        if DRAWN_RELEASED.load(Ordering::Relaxed) {
            AVAILABLE.notify_all();
        } else {
            AVAILABLE.notify_one();
        }
    }
}

/// The next pipeline worker `index` of `workers` makes ([`role`]), and
/// whether it is of the rest; `None` when the worker is to end.
fn next(index: usize, workers: usize, slot: usize) -> Option<(Arc<Pending>, bool)> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let role = role(index, workers, background_workers(), DRAWN_RELEASED.load(Ordering::Relaxed));
        if role == Role::Leave {
            return None;
        }
        if let Some(job) = queue.pop(role == Role::Any, slot) {
            return Some(job);
        }
        // The idle making of released pipelines (`CLANCY_PSO_IDLE_HYDRATE`).
        let (guard, look) = hydrate::step(index, queue);
        queue = guard;
        // (Its lock may have been let go meanwhile: a pipeline queued then is taken now.)
        if look.is_some()
            && let Some(job) = queue.pop(role == Role::Any, slot)
        {
            return Some(job);
        }
        queue = match look {
            Some(delay) => AVAILABLE.wait_timeout(queue, delay).unwrap_or_else(|e| e.into_inner()).0,
            None => AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

/// How many workers make pipelines: three quarters of the logical
/// processors, 2 to 24. A worker is busy for the whole of a compile (the
/// driver's compiler runs on the calling thread), and the whole set is
/// made while the title stands at its menu ([`holding_input`]), where it
/// has little to do itself. On a 32-thread PC (16 cores) the
/// driver's compiles run side by side, at a cost each: the 176 compute
/// pipelines over 0.2 s that one run made one or two at a time took 344 s
/// there, 427 s with eight in flight (1.24 times as long each)
/// and 710 s with 24 (an offline warm of that time on an empty cache, our
/// translation on the same threads, 2.06 times): 8 / 1.24 = 6.5 and
/// 24 / 2.06 = 11.7 compiles' worth at once. Offline, 32 threads made the
/// 83,579 listed pipelines anew in 253 s.
///
/// Fewer on a PC with less memory ([`default_workers_for`]) and on a small
/// processor ([`world_workers_for`]), and more while the title is held at
/// its menu ([`hold_workers_for`]): the second count, of which those past
/// the first leave when the hold ends. The processors are those the
/// process may run on (`clancy_core::processors::usable`).
/// On AMD the default is capped at 8: the driver's compiler (amdxc64)
/// crashes under parallel load (clancy #208). An explicit
/// `CLANCY_PRELOAD_THREADS` (or `CLANCY_PRELOAD_CPU`) value still wins:
/// `low`, `medium`, `high`, `max` or a number.
fn worker_count() -> (usize, usize) {
    let logical = clancy_core::processors::usable();
    let ram_gib = total_ram_gib();
    let default = world_workers_for(logical, ram_gib);
    let env_val = std::env::var("CLANCY_PIPELINE_WORKERS")
        .or_else(|_| std::env::var("CLANCY_PRELOAD_THREADS"))
        .or_else(|_| std::env::var("CLANCY_PRELOAD_CPU"))
        .ok();
    let asked = match env_val.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("low") => Some((logical / 4).max(1)),
        Some("medium" | "med") => Some((logical / 2).max(2)),
        Some("high") => Some((logical * 3 / 4).clamp(2, 24)),
        Some("max" | "full") => Some(logical.clamp(2, 32)),
        Some(n) => n.parse::<usize>().ok().map(|v| v.clamp(1, 32)),
        None => None,
    };
    let (mut workers, mut while_held) = match asked {
        Some(n) => (n, n),
        None => (default, hold_workers_for(logical, ram_gib)),
    };
    if asked.is_none() && !crate::host::on_wine() && amd_host() {
        workers = workers.min(8);
        while_held = while_held.min(8);
        tracing::info!(
            workers,
            while_held,
            logical,
            "host pipeline workers: AMD default capped at 8 (amdxc64 compiler crashes, clancy #208; CLANCY_PRELOAD_THREADS wins)"
        );
    }
    tracing::info!(workers, while_held, logical, ram_gib = ?ram_gib, "host pipeline workers: started");
    (workers, while_held)
}

/// Installed physical RAM in GiB (rounded down), or `None` if unavailable.
/// Also read by the low-RAM mode (`crate::lowram`).
pub(crate) fn total_ram_gib() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: `dwLength` is initialized to the struct's exact size.
    if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 && mem.ullTotalPhys > 0 {
        Some(mem.ullTotalPhys >> 30)
    } else {
        None
    }
}

/// Default pipeline compiler worker count: scaled to CPU threads AND capped by
/// physical RAM so concurrent D3D12 driver compiles (~400–600 MB working set each)
/// do not exhaust system memory or thrash the pagefile on 16–32 GiB PCs.
///
/// Measured on 12 threads with 32 GiB, the whole set made anew (83,961
/// pipelines, the driver's own cache empty): 8 workers 2,104 s and 9.9 GB
/// private at most, 9 workers 1,854 s and 9.5 GB, 12 workers 1,723 s and
/// 11.5 GB with 13 GB of the PC's memory still free.
fn default_workers_for(logical: usize, ram_gib: Option<u64>) -> usize {
    let cpu_target = (logical * 3 / 4).clamp(2, 24);
    cpu_target.min(memory_cap(ram_gib)).max(2)
}

/// Unset `CLANCY_PIPELINE_WORKERS`, the workers that stay once the title
/// has its input on a small processor (12 logical processors or fewer):
/// there each one compiling takes a core from the title's threads while it
/// plays. The count while it is held at its menu is not limited by it
/// ([`hold_workers_for`]).
const SMALL_WORLD_WORKERS: usize = 3;

/// The workers that stay once the title has its input: [`default_workers_for`],
/// and [`SMALL_WORLD_WORKERS`] at most on a small processor.
fn world_workers_for(logical: usize, ram_gib: Option<u64>) -> usize {
    let workers = default_workers_for(logical, ram_gib);
    if clancy_core::processors::is_small(logical) { workers.min(SMALL_WORLD_WORKERS) } else { workers }
}

/// The most workers a PC's memory lets compile at once.
fn memory_cap(ram_gib: Option<u64>) -> usize {
    // (A PC sold with n GiB reports a little under it: 31 for 32.)
    match ram_gib {
        Some(gb) if gb <= 16 => 4,
        Some(gb) if gb <= 24 => 6,
        Some(gb) if gb <= 32 => 12,
        Some(gb) if gb <= 64 => 16,
        Some(_) => 24,
        None => 8,
    }
}

/// How many workers make pipelines while the title is held at its menu
/// ([`holding_input`]): one for each logical processor, up to 24 and to what
/// the memory lets ([`memory_cap`]). The title draws its menu and nothing
/// else then, and the workers stay below its threads' priority.
fn hold_workers_for(logical: usize, ram_gib: Option<u64>) -> usize {
    logical.clamp(2, 24).min(memory_cap(ram_gib)).max(default_workers_for(logical, ram_gib))
}

/// Whether worker `index` leaves: one of those only the hold has
/// ([`hold_workers_for`]), once the hold is over.
fn leaves(index: usize, steady: usize, holding: bool) -> bool {
    index >= steady && !holding
}

/// The pipeline workers' stack size, if not the default (2 MiB).
///
/// The host driver compiles on these threads: under Wine, vkd3d-proton's
/// DXIL to SPIR-V translation recurses deep enough to pass 2 MiB on some of
/// the title's programs (taken from the Darner fork, `0a7cc751e`).
/// The translator runs on them too, and on Windows its structuring passed
/// the 2 MiB default once (#1153, 1.9.5: `Bools::forget` in
/// `clancy_shader::structure` recursing over a decision diagram of some
/// 650,000 nodes, at the first preparation of the title's pipelines).
/// `CLANCY_WORKER_STACK_MB=<n>` sets it (`0`: the default); unset, 64 MiB
/// under Wine, 8 MiB elsewhere ([`default_worker_stack`]). Reserved, not
/// committed (the standard library creates the thread with
/// `STACK_SIZE_PARAM_IS_A_RESERVATION`): it costs address space, and memory
/// only for the pages a worker's stack does reach.
fn worker_stack() -> Option<usize> {
    let mb = std::env::var("CLANCY_WORKER_STACK_MB").ok().and_then(|v| v.trim().parse::<usize>().ok());
    match mb {
        Some(0) => None,
        Some(mb) => Some(mb.min(1024) << 20),
        None => Some(default_worker_stack(crate::host::on_wine())),
    }
}

/// The workers' stack when `CLANCY_WORKER_STACK_MB` is unset: 64 MiB under
/// Wine, 8 MiB on Windows.
fn default_worker_stack(on_wine: bool) -> usize {
    if on_wine { 64 << 20 } else { 8 << 20 }
}

/// Starts the workers ([`worker_count`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        guard_start();
        let (steady, while_held) = worker_count();
        for i in 0..while_held {
            running |= spawn_worker_slot(Some((i, steady)));
        }
        running
    })
}

/// Whether the workers run at normal priority while the title is held at
/// its menu ([`holding_input`]), and below normal only from then on.
/// `CLANCY_PIPELINE_HOLD_PRIORITY=normal|below`.
fn raise_in_hold() -> bool {
    static RAISE: OnceLock<bool> = OnceLock::new();
    *RAISE.get_or_init(|| parse_raise_in_hold(std::env::var("CLANCY_PIPELINE_HOLD_PRIORITY").ok().as_deref()))
}

fn parse_raise_in_hold(value: Option<&str>) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("normal" | "1") => true,
        Some("below" | "below_normal" | "0") => false,
        _ => RAISE_IN_HOLD_DEFAULT,
    }
}

const RAISE_IN_HOLD_DEFAULT: bool = false;

/// Whether a worker runs at normal priority for the pipeline it makes next.
fn raised_now(holding: bool, raise_in_hold: bool) -> bool {
    holding && raise_in_hold
}

/// Workers a waiting thread can raise ([`boost_maker`]); any past these
/// keep their own priority throughout.
const BOOSTABLE: usize = 64;

/// Each worker's thread, duplicated with only the rights to set and read
/// its priority ([`register_worker`]); 0 before it starts or if that
/// failed. Never closed: a waiter may hold one it just read, and a closed
/// handle's value can be reused for another object; a thread that left
/// keeps a valid handle its priority calls fail on.
static WORKER_HANDLES: [AtomicUsize; BOOSTABLE] = [const { AtomicUsize::new(0) }; BOOSTABLE];

/// Boost state per worker in [`BOOSTED`]: unboosted, provisionally
/// checking ownership under [`PRIORITY_LOCKS`], or raised to normal priority.
/// Separating `BOOST_CHECKING` from `BOOST_RAISED` keeps `after_made`
/// lock-free when unboosted without letting a stale waiter's provisional
/// check make a live waiter (or `boost_on_pop`) skip raising on its
/// lock-free fast path.
const BOOST_NONE: u8 = 0;
const BOOST_CHECKING: u8 = 1;
const BOOST_RAISED: u8 = 2;

/// Workers raised to normal priority by a thread waiting for the pipeline
/// they make ([`boost_maker`]), until they set themselves back
/// ([`after_made`]). Set and cleared only under the worker's lock
/// ([`PRIORITY_LOCKS`]); read without it only to skip taking it.
static BOOSTED: [AtomicU8; BOOSTABLE] = [const { AtomicU8::new(BOOST_NONE) }; BOOSTABLE];

/// Taken around each change of worker `i`'s priority and of its mark in
/// [`BOOSTED`], by the worker and by the threads that raise it: every
/// priority call on one worker is ordered by it, so a worker never sets
/// itself back over a raise it has not seen, and a raise never lands after
/// the worker is done with the pipeline it was for. Not taken by a worker
/// whose priority stays as it knows it, nor by a waiter that finds it marked.
static PRIORITY_LOCKS: [Mutex<()>; BOOSTABLE] = [const { Mutex::new(()) }; BOOSTABLE];

/// Worker `i`'s id in [`Pending::maker`]: its index plus one.
fn worker_id(i: usize) -> u32 {
    u32::try_from(i + 1).unwrap_or(u32::MAX)
}

/// Sets the calling worker's own priority: normal, or below normal.
/// Whether it was set.
fn set_own_thread_priority(normal: bool) -> bool {
    set_own_thread_level(if normal { 2 } else { 1 })
}

/// Sets the calling worker's own priority by level: 0 lowest (the rest
/// after a `drawn` hold), 1 below normal, 2 normal. Whether it was set.
fn set_own_thread_level(level: u8) -> bool {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_LOWEST,
        THREAD_PRIORITY_NORMAL,
    };
    let priority = match level {
        0 => THREAD_PRIORITY_LOWEST,
        2 => THREAD_PRIORITY_NORMAL,
        _ => THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: a plain call on our own thread's pseudo handle.
    unsafe { SetThreadPriority(GetCurrentThread(), priority) != 0 }
}

/// Keeps worker `i`'s thread handle for [`boost_maker`] (on the worker's own thread).
fn register_worker(i: usize) {
    use windows_sys::Win32::Foundation::{DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_LIMITED_INFORMATION,
    };
    let Some(slot) = WORKER_HANDLES.get(i) else { return };
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: duplicates this thread's pseudo handle into a real one, for
    // this process, with no options.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentThread(),
            GetCurrentProcess(),
            &mut handle,
            THREAD_SET_LIMITED_INFORMATION | THREAD_QUERY_LIMITED_INFORMATION,
            0,
            0,
        )
    } != 0;
    if duplicated {
        slot.store(handle as usize, Ordering::Release);
    } else {
        tracing::debug!(worker = i, "host pipeline workers: no handle to raise one by, waits on it are not boosted");
    }
}

/// The worker a thread waiting for a pipeline raises: the one making it
/// (`maker`, its index plus one, [`Pending::maker`]), unless it is made or
/// past [`BOOSTABLE`].
fn boost_target(maker: u32, made: bool) -> Option<usize> {
    let i = usize::try_from(maker).ok()?.checked_sub(1)?;
    (!made && i < BOOSTABLE).then_some(i)
}

/// Raises a worker (`raise`) and marks it raised (`mark`), under its lock
/// (`lock`), if it is not marked yet and still makes the pipeline the raise
/// is for (`still_making`): whether it raised it. A `raise` that fails
/// (false) leaves it unmarked. Once at most, never retried: the worker
/// clears the mark and sets itself back only under the same lock
/// ([`after_made`], [`set_own_priority`]), so no raise lands unmarked after
/// it set itself back, and none outlasts the pipeline it was for.
///
/// `BOOST_CHECKING` is stored before `still_making` looks, as the worker
/// gives the pipeline up ([`Making`]) before it looks at the mark
/// ([`after_made`]), all sequentially consistent: either the worker sees
/// `!= BOOST_NONE` and waits for the lock to clear it, or `still_making`
/// sees the pipeline given up and the mark returns to `BOOST_NONE` with no
/// raise. Because the lock-free fast path only skips on `BOOST_RAISED`, a
/// stale waiter checking an already-finished pipeline never causes a
/// concurrent live waiter or `boost_on_pop` to skip raising.
fn raise_marked(
    lock: &Mutex<()>,
    mark: &AtomicU8,
    still_making: impl FnOnce() -> bool,
    raise: impl FnOnce() -> bool,
) -> bool {
    if mark.load(Ordering::Acquire) == BOOST_RAISED {
        return false;
    }
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    if mark.load(Ordering::Relaxed) == BOOST_RAISED {
        return false;
    }
    mark.store(BOOST_CHECKING, Ordering::SeqCst);
    if still_making() && raise() {
        mark.store(BOOST_RAISED, Ordering::SeqCst);
        return true;
    }
    mark.store(BOOST_NONE, Ordering::SeqCst);
    false
}

/// A worker's priority as it knows it (`raised`, [`raised_now`]) after a
/// pipeline: forgotten if a waiter raised it meanwhile (`mark`), so the
/// worker sets it again before its next pipeline. Waiters only raise; only
/// the worker lowers itself. Its lock (`lock`) is taken only when
/// `mark != BOOST_NONE`.
fn after_made<T: Copy>(lock: &Mutex<()>, mark: &AtomicU8, raised: Option<T>) -> Option<T> {
    if mark.load(Ordering::SeqCst) == BOOST_NONE {
        return raised;
    }
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    if mark.swap(BOOST_NONE, Ordering::SeqCst) == BOOST_RAISED { None } else { raised }
}

/// Sets a worker's own priority (`set`, normal if true) to `want` for its
/// next pipeline, unless it has it already as it knows it (`raised`), or a
/// waiter raised it (`mark`): raised, it stays so until [`after_made`].
/// The priority it knows then. Under its lock (`lock`) only to change it,
/// so no waiter's raise falls between the look at the mark and the change.
fn set_own_priority<T: Copy + PartialEq>(
    lock: &Mutex<()>,
    mark: &AtomicU8,
    raised: Option<T>,
    want: T,
    set: impl FnOnce(T),
) -> Option<T> {
    if raised == Some(want) {
        return raised;
    }
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    if mark.load(Ordering::Relaxed) == BOOST_RAISED {
        return raised;
    }
    set(want);
    Some(want)
}

/// Raises a worker that just took `p` ([`Queue::pop`]) itself (`raise`), if
/// a draw asked for `p` before ([`ready`] marks the ask before it queues it,
/// under the queue's lock): whether it did ([`raise_marked`]). A thread that
/// waits for `p` and looks at its maker later ([`boost_maker`]) finds it
/// marked and leaves it.
fn boost_on_pop(lock: &Mutex<()>, mark: &AtomicU8, p: &Pending, raise: impl FnOnce() -> bool) -> bool {
    p.asked.load(Ordering::Relaxed) != u64::MAX && raise_marked(lock, mark, || true, raise)
}

/// Raises the worker making `p` (`raise`, given its index), through its
/// lock and mark in `locks` and `marks` ([`raise_marked`]): whether it did.
/// Its maker is looked at again under the lock, so a worker that finished
/// `p` or gave it up to another meanwhile is left as it is.
fn boost_maker_in(p: &Pending, locks: &[Mutex<()>], marks: &[AtomicU8], raise: impl FnOnce(usize) -> bool) -> bool {
    let target = || boost_target(p.maker.load(Ordering::SeqCst), p.made.get().is_some());
    let Some(i) = target() else { return false };
    let (Some(lock), Some(mark)) = (locks.get(i), marks.get(i)) else { return false };
    raise_marked(lock, mark, || target() == Some(i), || raise(i))
}

/// Raises the worker making `p` to normal priority, for a thread that waits
/// for it: a below-normal worker is otherwise preempted by the title's own
/// threads while the title's render thread waits on it (priority
/// inversion). Once per worker until it sets itself back ([`after_made`]);
/// never one that is done with `p` ([`boost_maker_in`]).
fn boost_maker(p: &Pending) {
    let raised = boost_maker_in(p, &PRIORITY_LOCKS, &BOOSTED, |i| {
        let handle = WORKER_HANDLES[i].load(Ordering::Acquire);
        // SAFETY: a handle of ours with the right to set the priority, never closed.
        handle != 0
            && unsafe {
                use windows_sys::Win32::System::Threading::{SetThreadPriority, THREAD_PRIORITY_NORMAL};
                SetThreadPriority(handle as windows_sys::Win32::Foundation::HANDLE, THREAD_PRIORITY_NORMAL) != 0
            }
    });
    if raised {
        BOOSTS.fetch_add(1, Ordering::Relaxed);
    }
}

/// Workers raised by a waiting thread ([`boost_maker`]), since the start.
static BOOSTS: AtomicU64 = AtomicU64::new(0);

/// Gives up a pipeline's maker (`slot`, [`Pending::maker`]) when the worker
/// whose id it holds (`id`, [`worker_id`]) is done with it, however
/// [`Pending::make`] ends. Left to another worker that took it since: one
/// released unasked ([`Pending::release_if_unasked`]) can be asked for,
/// queued and taken again before the worker that released it gets here.
struct Making<'a> {
    slot: &'a AtomicU32,
    id: u32,
}

impl<'a> Making<'a> {
    fn new(slot: &'a AtomicU32, id: u32) -> Self {
        Self { slot, id }
    }
}

impl Drop for Making<'_> {
    fn drop(&mut self) {
        // Sequentially consistent, before the worker looks at its mark
        // ([`raise_marked`]).
        let _ = self.slot.compare_exchange(self.id, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
}

/// The first worker index the commit brake holds ([`wait_for_commit_headroom`]):
/// workers 0 and 1 always go on, so the hold always ends.
const BRAKE_FROM: usize = 2;
/// The brake holds workers from [`BRAKE_FROM`] on once Windows' commit
/// headroom is under the first, until it is back at the second.
const BRAKE_LOW: u64 = 4 << 30;
const BRAKE_RESUME: u64 = 6 << 30;
/// Out of the brake, the headroom is asked at one pipeline in this many.
const BRAKE_STRIDE: u64 = 16;
static BRAKE_CHECKS: AtomicU64 = AtomicU64::new(0);
static BRAKED: AtomicBool = AtomicBool::new(false);
static BRAKE_SAID: AtomicBool = AtomicBool::new(false);

/// Whether worker `index` is one the commit brake may hold: from
/// [`BRAKE_FROM`] on, while the title is held at its menu (`holding`), where
/// every worker compiles at once and each holds its compiler's memory.
fn brakes(index: usize, holding: bool) -> bool {
    holding && index >= BRAKE_FROM
}

/// Whether the brake holds with `left` bytes of commit headroom, `braked`
/// already or not: under [`BRAKE_LOW`] it begins, under [`BRAKE_RESUME`] it
/// goes on.
fn brake_holds(braked: bool, left: u64) -> bool {
    left < if braked { BRAKE_RESUME } else { BRAKE_LOW }
}

/// The commit brake: while the title is held at its menu for the first
/// compilation, workers from [`BRAKE_FROM`] on wait here, before they take a
/// pipeline, while Windows' commit headroom is low ([`brake_holds`]). Each
/// compiling worker adds about half a GB to the process, and the whole list
/// made at once on a PC with many processors filled Windows' commit (the
/// driver's compiler then fails with out of memory, or the process does).
/// Workers 0 and 1 go on, so the list is still made, more slowly.
fn wait_for_commit_headroom(index: usize) {
    if !brakes(index, holding_input()) {
        return;
    }
    let braked = BRAKED.load(Ordering::Relaxed);
    if !braked && !BRAKE_CHECKS.fetch_add(1, Ordering::Relaxed).is_multiple_of(BRAKE_STRIDE) {
        return;
    }
    let Some(mut left) = SystemCommit::sample().map(|c| c.headroom()) else { return };
    if !brake_holds(braked, left) {
        return;
    }
    BRAKED.store(true, Ordering::Relaxed);
    if !BRAKE_SAID.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            headroom_mib = left >> 20,
            low_mib = BRAKE_LOW >> 20,
            resume_mib = BRAKE_RESUME >> 20,
            "host pipeline workers: Windows commit headroom is low; only two workers compile until it is back"
        );
    }
    let began = Instant::now();
    while brake_holds(true, left) && holding_input() {
        std::thread::sleep(Duration::from_millis(100));
        match SystemCommit::sample() {
            Some(c) => left = c.headroom(),
            None => break,
        }
    }
    BRAKED.store(false, Ordering::Relaxed);
    tracing::debug!(
        worker = index,
        headroom_mib = left >> 20,
        ms = began.elapsed().as_millis() as u64,
        "host pipeline workers: one held by the commit brake goes on"
    );
}

/// Starts one pipeline worker. A worker the driver's compiler crashes under
/// never returns (see [`guard_start`]): `lost` replaces it with one of
/// these.
fn spawn_worker() -> bool {
    spawn_worker_slot(None)
}

fn spawn_worker_slot(hold_role: Option<(usize, usize)>) -> bool {
    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
    let mut builder = std::thread::Builder::new().name(format!("clancy-pipelines-{slot}"));
    if let Some(stack) = worker_stack() {
        builder = builder.stack_size(stack);
    }
    let spawned = builder.spawn(move || {
        WORKER_SLOT.set(slot);
        register_worker(slot);
        // Its lock and mark ([`PRIORITY_LOCKS`], [`BOOSTED`]); a worker past
        // them (a replacement for one the compiler crashed under, [`lost`])
        // has its own, which no waiter raises by.
        let spare = (Mutex::new(()), AtomicU8::new(BOOST_NONE));
        let (lock, mark) = match (PRIORITY_LOCKS.get(slot), BOOSTED.get(slot)) {
            (Some(lock), Some(mark)) => (lock, mark),
            _ => (&spare.0, &spare.1),
        };
        let mut raised: Option<u8> = None;
        // A replacement takes any pipeline, as a single worker would ([`role`]).
        let (index, steady) = hold_role.unwrap_or((0, 1));
        loop {
            if hold_role.is_some() && leaves(index, steady, holding_input()) {
                QUEUE.lock().unwrap_or_else(|e| e.into_inner()).done(slot);
                WORKERS.fetch_sub(1, Ordering::Relaxed);
                return;
            }
            // Before a pipeline is taken: a worker held here holds none that
            // a draw may wait for. A replacement worker is never held.
            if let Some((index, _)) = hold_role {
                wait_for_commit_headroom(index);
            }
            let asked = Instant::now();
            let Some((p, of_rest)) = next(index, steady, slot) else {
                QUEUE.lock().unwrap_or_else(|e| e.into_inner()).done(slot);
                WORKERS.fetch_sub(1, Ordering::Relaxed);
                tracing::debug!(worker = slot, "host pipeline workers: one ends after the drawn hold");
                return;
            };
            // A draw asked for it before this worker took it: raised from the
            // start, and set back after it ([`after_made`]).
            if boost_on_pop(lock, mark, &p, || set_own_thread_priority(true)) {
                BOOSTS.fetch_add(1, Ordering::Relaxed);
            }
            // Below the title's own threads (loading, recording), but not
            // while it is held at its menu ([`raise_in_hold`]); lowest for the
            // rest after a `drawn` hold ([`hold_drawn`]); not over a raise a
            // waiter made meanwhile ([`set_own_priority`]).
            let low = of_rest && DRAWN_RELEASED.load(Ordering::Relaxed);
            let want: u8 = if low {
                0
            } else if raised_now(holding_input(), raise_in_hold()) {
                2
            } else {
                1
            };
            raised = set_own_priority(lock, mark, raised, want, |level| {
                set_own_thread_level(level);
            });
            let began = Instant::now();
            BUSY.fetch_add(1, Ordering::Relaxed);
            {
                // Cleared however `make` ends: no stale maker for a waiter
                // to raise. If the compiler crashes in here this thread never
                // returns: `lost` accounts for what follows for it.
                let _making = Making::new(&p.maker, worker_id(slot));
                let _compile = Compile::begin(slot, &p);
                p.make();
            }
            BUSY.fetch_sub(1, Ordering::Relaxed);
            // Raised by a waiter: only the worker sets itself back, at its
            // next pipeline ([`after_made`]).
            raised = after_made(lock, mark, raised);
            let ns = |d: Duration| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
            WORKER_NS[0].fetch_add(ns(began - asked), Ordering::Relaxed);
            WORKER_NS[1].fetch_add(ns(began.elapsed()), Ordering::Relaxed);
            finished(&p);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "host pipeline workers: one not started");
        false
    } else {
        WORKERS.fetch_add(1, Ordering::Relaxed);
        true
    }
}
/// The workers' time since the start, in ns: waiting for a pipeline to
/// make, and making them (of which the translations' and the host's are
/// `TRANSLATION_NS` and the blobs' counts). Read by [`say_drained`].
static WORKER_NS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The most pipelines waiting at once since the start: never reset, unlike
/// [`PEAK`] ([`say_drained`]); said when the hold ends ([`progress`]).
static HOLD_PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: the "host pipelines: all made" line, after
/// a batch of 10 or more.
fn say_drained() {
    use super::blobs::{LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        let (from_blob, compiled) = super::blobs::in_play_counts();
        let (code_again, code_refused, code_again_ms, code_again_longest_ms) = super::code_again();
        tracing::debug!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            made_by_title_threads = MADE_HERE.load(Ordering::Relaxed),
            created_in_play = from_blob.n + compiled.n,
            created_in_play_from_blob = from_blob.n,
            from_blob_driver_ms = format_args!("{:.1}", from_blob.total_ms),
            from_blob_longest_ms = format_args!("{:.1}", from_blob.longest_ms),
            created_in_play_compiled = compiled.n,
            compiled_driver_ms = format_args!("{:.1}", compiled.total_ms),
            compiled_longest_ms = format_args!("{:.1}", compiled.longest_ms),
            blocked_ms_total = format_args!("{:.3}", blocked_ms()),
            kept_for_draws = KEPT_FOR_DRAWS.load(Ordering::Relaxed),
            kept_compute = KEPT_COMPUTE.load(Ordering::Relaxed),
            released_unasked = RELEASED.load(Ordering::Relaxed),
            not_made_blob_on_disk = super::blobs::PASSED_OVER.load(Ordering::Relaxed),
            lasting_waits_kept = KEPT[0].load(Ordering::Relaxed),
            lasting_waits_lost = KEPT[1].load(Ordering::Relaxed),
            lasting_wait_ms = KEPT_MS.load(Ordering::Relaxed),
            created_graphics = CREATED[0].load(Ordering::Relaxed),
            created_compute = CREATED[1].load(Ordering::Relaxed),
            skipped_compiler_crash_list = SKIPPED_BAD.load(Ordering::Relaxed),
            workers_lost_to_compiler_crashes = GUARD_CAUGHT.load(Ordering::Relaxed),
            short_wait_episodes = SHORT[0].load(Ordering::Relaxed),
            short_wait_episode_ms = SHORT[1].load(Ordering::Relaxed),
            watchdog_feeds = FEEDS.load(Ordering::Relaxed),
            resident_gb = format_args!("{:.1}", crate::host::private_resident() as f64 / 1e9),
            workers_waiting_s = WORKER_NS[0].load(Ordering::Relaxed) / 1_000_000_000,
            workers_making_s = WORKER_NS[1].load(Ordering::Relaxed) / 1_000_000_000,
            translating_s = super::TRANSLATION_NS[0].load(Ordering::Relaxed) / 1_000_000_000,
            waiting_for_translations_s =
                super::TRANSLATION_NS[1].load(Ordering::Relaxed) / 1_000_000_000,
            code_translated_again = code_again,
            code_translated_again_ms = format_args!("{code_again_ms:.1}"),
            code_translated_again_longest_ms = format_args!("{code_again_longest_ms:.2}"),
            code_refused = code_refused,
            "host pipelines: all made"
        );
    }
}

/// Breakable-glass alpha prepass pixel shader that crashes AMD's `amdxc64`
/// shader compiler on RX 9060 XT / 9070 XT (RDNA 4). Left out there, and on an
/// AMD card of a generation the table does not know ([`glass_left_out_on`]);
/// `CLANCY_AMD_GLASS_PREPASS=1` keeps it on every AMD card, `0` leaves it out on
/// every one. Left out, a car's glass shows black or flickers.
const AMD_GLASS_PREPASS: &str = "cad3ecfdcdcf2a7d";

/// Whether the glass prepass is left out on an AMD card of `generation`, `asked` being
/// `CLANCY_AMD_GLASS_PREPASS`: kept on RX 6000 and RX 7000, whose compiler makes it.
fn glass_left_out_on(generation: Option<crate::amdgen::AmdGen>, asked: Option<&str>) -> bool {
    use crate::amdgen::AmdGen;
    match asked.map(str::trim) {
        Some("1") => false,
        Some("0") => true,
        _ => !matches!(generation, Some(AmdGen::Rdna2 | AmdGen::Rdna3)),
    }
}

#[test]
fn the_glass_prepass_is_kept_on_rx_6000_and_7000_only_unless_asked() {
    use crate::amdgen::AmdGen;
    assert!(!glass_left_out_on(Some(AmdGen::Rdna2), None));
    assert!(!glass_left_out_on(Some(AmdGen::Rdna3), None));
    assert!(glass_left_out_on(Some(AmdGen::Rdna4), None));
    assert!(glass_left_out_on(Some(AmdGen::Rdna1), None));
    assert!(glass_left_out_on(None, None));
    assert!(!glass_left_out_on(Some(AmdGen::Rdna4), Some("1")));
    assert!(glass_left_out_on(Some(AmdGen::Rdna3), Some(" 0 ")));
}

/// The alpha prepass pixel program of car lamp lenses (PS_AlphaPrepass, `3f1c61d954b46f31`): on
/// AMD cards its pipelines are left out by default ([`lens_prepass_left_out`]), which takes away
/// the "TV static" sparkle on head and tail lamp lenses there (the lens itself is drawn by other
/// programs and stays). Provisional, until the program's translation is fixed on AMD.
const AMD_LENS_PREPASS: &str = "3f1c61d954b46f31";

/// Whether the lamp lens prepass is left out, `asked` being `CLANCY_AMD_SKIP_LENS_PREPASS`
/// (`0`/`off`/`false`/`no` keep it): on AMD cards only.
fn lens_prepass_left_out(is_amd: bool, asked: Option<&str>) -> bool {
    let kept = asked.map(str::trim).is_some_and(|v| {
        v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no")
    });
    is_amd && !kept
}

#[test]
fn the_lens_prepass_is_left_out_on_amd_only_unless_kept() {
    assert!(lens_prepass_left_out(true, None));
    assert!(lens_prepass_left_out(true, Some("1")));
    assert!(lens_prepass_left_out(true, Some("")));
    assert!(!lens_prepass_left_out(true, Some("0")));
    assert!(!lens_prepass_left_out(true, Some(" off ")));
    assert!(!lens_prepass_left_out(false, None));
    assert!(!lens_prepass_left_out(false, Some("1")));
}

#[test]
fn an_unmade_pipeline_is_said_with_its_first_reason() {
    let untranslated = ["pixel 3f1c61d954b46f31".to_owned()];
    let lens = Some("the lamp lens prepass on AMD (CLANCY_AMD_SKIP_LENS_PREPASS=0 keeps it)");
    assert_eq!(
        unmade_reason(true, lens, &untranslated),
        "the driver's compiler crashed on it before (warm-bad.txt)"
    );
    assert_eq!(
        unmade_reason(false, lens, &untranslated),
        "left out: the lamp lens prepass on AMD (CLANCY_AMD_SKIP_LENS_PREPASS=0 keeps it)"
    );
    let two = ["mesh c7ede3ef60c9fa72".to_owned(), "pixel 3f1c61d954b46f31".to_owned()];
    assert_eq!(
        unmade_reason(false, None, &two),
        "does not translate: mesh c7ede3ef60c9fa72 + pixel 3f1c61d954b46f31"
    );
    assert_eq!(unmade_reason(false, None, &[]), "the host refused it, or its making panicked");
}

#[test]
fn an_unmade_pipeline_is_said_once_a_key() {
    let said = Mutex::new(BTreeSet::new());
    assert!(first_of_key(&said, "919459c43c2153de14fcc8cbe937c454"));
    assert!(!first_of_key(&said, "919459c43c2153de14fcc8cbe937c454"), "a second object of the same pipeline");
    assert!(first_of_key(&said, "285d4058e632adb4e682dba0ad82ab97"));
    assert_eq!(said.lock().unwrap().len(), 2);
}

#[test]
fn an_unmade_pipeline_is_looked_at_once_an_object() {
    let p = Pending::with_key(Vec::new(), None, "said-unmade-test".to_owned());
    // Still being made: nothing said, and a later drop looks again.
    said_unmade(&p);
    assert!(!p.unmade_said.load(Ordering::Relaxed));
    let _ = p.made.set(None);
    said_unmade(&p);
    assert!(p.unmade_said.load(Ordering::Relaxed));
    // Said: its key is taken, another object of it says nothing.
    let q = Pending::with_key(Vec::new(), None, "said-unmade-test".to_owned());
    let _ = q.made.set(None);
    said_unmade(&q);
    assert!(q.unmade_said.load(Ordering::Relaxed));
}

fn amd_lens_left_out(shaders: &[Arc<Shader>]) -> bool {
    static OUT: OnceLock<bool> = OnceLock::new();
    let out = *OUT.get_or_init(|| {
        let is_amd = crate::host::host().is_some_and(|h| h.is_amd());
        let asked = std::env::var("CLANCY_AMD_SKIP_LENS_PREPASS").ok();
        let out = lens_prepass_left_out(is_amd, asked.as_deref());
        if is_amd {
            tracing::info!(left_out = out, "pipelines: the lamp lens prepass on this AMD card (CLANCY_AMD_SKIP_LENS_PREPASS)");
        }
        out
    });
    out && shaders.iter().any(|s| s.hash.eq_ignore_ascii_case(AMD_LENS_PREPASS))
}

/// Parses `CLANCY_LEAVE_OUT` hashes (with an optional `0x` prefix) and invalid entries.
fn parse_leave_out(value: Option<&str>) -> (Vec<String>, Vec<String>) {
    let mut hashes = Vec::new();
    let mut invalid = Vec::new();
    for raw in value.unwrap_or_default().split(',') {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        let hash = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            .unwrap_or(token)
            .to_ascii_lowercase();
        if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            if !hashes.contains(&hash) {
                hashes.push(hash);
            }
        } else {
            invalid.push(token.to_owned());
        }
    }
    (hashes, invalid)
}

/// Shader hashes whose pipelines are skipped via `CLANCY_LEAVE_OUT=<hash>[,...]`.
fn leave_out() -> &'static [String] {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    HASHES.get_or_init(|| {
        let value = std::env::var("CLANCY_LEAVE_OUT").ok();
        let (hashes, invalid) = parse_leave_out(value.as_deref());
        if !invalid.is_empty() {
            tracing::warn!(
                invalid = ?invalid,
                valid = hashes.len(),
                "CLANCY_LEAVE_OUT ignored invalid shader hash entries"
            );
        }
        hashes
    })
}

fn amd_glass_left_out(shaders: &[Arc<Shader>]) -> bool {
    static OUT: OnceLock<bool> = OnceLock::new();
    let out = *OUT.get_or_init(|| {
        let is_amd = crate::host::host().is_some_and(|h| h.is_amd());
        let asked = std::env::var("CLANCY_AMD_GLASS_PREPASS").ok();
        let out = is_amd && glass_left_out_on(crate::amdgen::host(), asked.as_deref());
        if is_amd {
            tracing::info!(left_out = out, "pipelines: the breakable glass prepass on this AMD card (CLANCY_AMD_GLASS_PREPASS)");
        }
        out
    });
    out && shaders.iter().any(|s| s.hash.eq_ignore_ascii_case(AMD_GLASS_PREPASS))
}

fn left_out(shaders: &[Arc<Shader>]) -> Option<&'static str> {
    if !leave_out().is_empty() && shaders.iter().any(|s| leave_out().contains(&s.hash)) {
        return Some("named in CLANCY_LEAVE_OUT");
    }
    if amd_glass_left_out(shaders) {
        return Some("the AMD compiler's breakable-glass prepass crash (CLANCY_AMD_GLASS_PREPASS=1 keeps it)");
    }
    if amd_lens_left_out(shaders) {
        return Some("the lamp lens prepass on AMD (CLANCY_AMD_SKIP_LENS_PREPASS=0 keeps it)");
    }
    None
}

/// Compiler crashes and hangs recorded by the runtime guard, one per line
/// (`warm-bad.txt` beside the pipeline blobs). Ported from RedHex's
/// `pipeline/known.rs`, from eikkapine/jaxe amd 09023980: recorded entries
/// use `<key> fp=<fingerprint> ...` so older binaries still see the key in
/// column one while translator updates retry them automatically; bare
/// `<key> ...` lines remain compatible and `#` begins a comment.
pub(crate) const WARM_BAD_FILE: &str = "warm-bad.txt";

/// Pipelines not made for being on the warm-bad list: the driver's compiler
/// crashed on them before.
static SKIPPED_BAD: AtomicU64 = AtomicU64::new(0);
/// Workers the driver's compiler crashed under and `lost` replaced.
static GUARD_CAUGHT: AtomicU64 = AtomicU64::new(0);

/// The keys of the pipelines the driver's compiler crashed or hung on, or that were being made
/// at device removals in two runs. Loaded on first use; `CLANCY_WARM_BAD=0` leaves the file unread.
static BAD_KEYS: Mutex<Option<BadList>> = Mutex::new(None);

/// The pipelines this run left out for removal entries alone ([`BadList::by_removal`]), for
/// [`removed_while_making`]: if the device is removed all the same, leaving them out did not
/// keep it.
static LEFT_OUT_BY_REMOVAL: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn left_out_by_removal(key: &str) {
    LEFT_OUT_BY_REMOVAL.lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_owned());
}

/// Whether `warm-bad.txt` is ignored (`CLANCY_WARM_BAD=0`).
fn warm_bad_disabled() -> bool {
    std::env::var("CLANCY_WARM_BAD").is_ok_and(|v| v.trim() == "0")
}

/// Whether the host GPU is an AMD card (read-only use of the existing host
/// detector; `host.rs` is untouched by this lane).
fn amd_host() -> bool {
    static AMD: OnceLock<bool> = OnceLock::new();
    *AMD.get_or_init(|| crate::host::host().is_some_and(|h| h.is_amd()))
}

/// What a warm-bad entry depends on besides the title: the translator with
/// its settings, the crate build, the host vendor and its driver's version.
/// A translator or driver update retries guarded pipelines automatically;
/// bare-key lines apply regardless.
fn warm_fingerprint() -> String {
    let mut h = blake3::Hasher::new();
    for source in clancy_shader::sources() {
        h.update(&(source.len() as u64).to_le_bytes());
        h.update(source.as_bytes());
    }
    h.update(env!("CARGO_PKG_VERSION").as_bytes());
    h.update(&[u8::from(amd_host())]);
    h.update(&driver_version().to_le_bytes());
    h.finalize().to_hex()[..16].to_owned()
}

/// The host adapter's user-mode driver version (DXGI's
/// `CheckInterfaceSupport`), 0 when it is not told.
fn driver_version() -> i64 {
    static VERSION: OnceLock<i64> = OnceLock::new();
    *VERSION.get_or_init(|| {
        use windows::Win32::Graphics::Dxgi::*;
        use windows::core::Interface;
        let Some(host) = crate::host::host() else {
            return 0;
        };
        // SAFETY: plain factory and adapter queries for a live device.
        unsafe {
            CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter1>(host.device.GetAdapterLuid()))
                .and_then(|adapter| adapter.CheckInterfaceSupport(&IDXGIDevice::IID))
                .unwrap_or(0)
        }
    })
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Formats a `warm-bad.txt` entry with the pipeline key in column one (so
/// older binaries still quarantine the key) and a tagged fingerprint so
/// translator updates retry it automatically.
fn format_bad_entry(key: &str, fingerprint: &str, reason: &str) -> String {
    if reason.is_empty() {
        format!("{key} fp={fingerprint}")
    } else {
        format!("{key} fp={fingerprint} {reason}")
    }
}

/// Pipeline keys from `warm-bad.txt` that apply to `fingerprint`.
///
/// Blank lines and `#` comments are ignored, but for retry lines
/// ([`parse_bad_list`], [`retry_line`]). Entries tagged with a
/// fingerprint (`<key> fp=<16-hex-fingerprint> ...`, or
/// `<16-hex-fingerprint> <32-hex-key> ...`) apply only when their
/// fingerprint matches `fingerprint`, so a translator update
/// automatically retries them. Legacy or manually added bare-key lines
/// (`<key> ...`) continue to apply regardless of fingerprint.
#[cfg(test)]
fn parse_bad_keys(text: &str, fingerprint: &str) -> HashSet<String> {
    parse_bad_list(text, fingerprint, warm_bad_retry()).keys
}

/// What `warm-bad.txt` leaves out under one fingerprint ([`parse_bad_list`]).
#[derive(Debug, Default)]
struct BadList {
    /// The keys left out.
    keys: HashSet<String>,
    /// Of `keys`, those whose entries under the fingerprint are all of device removals in two
    /// runs ([`Ended::Removal`]): no crash of the compiler, no fault of the driver, no line
    /// written by hand. Only these can be tried again ([`retry_line`]).
    by_removal: HashSet<String>,
}

/// [`parse_bad_keys`], with each key's kind. With `retry`, a `# retry <key> fp=<fp>` line takes
/// back the removal entries of `key` above it ([`retry_line`]), the first one for a key only:
/// a pipeline tried again and left out once more by two later removals stays out under that
/// fingerprint. Entries of other kinds are never taken back.
fn parse_bad_list(text: &str, fingerprint: &str, retry: bool) -> BadList {
    let (_, removal_entry) = Ended::Removal.words();
    let mut other = HashSet::new();
    let mut by_removal = HashSet::new();
    let mut retried = HashSet::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            if retry
                && let Some(key) = tagged(line, "# retry ", fingerprint)
                && retried.insert(key.to_owned())
            {
                by_removal.remove(key);
            }
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if let Some(second) = parts.next() {
            if let Some(fp) = second.strip_prefix("fp=")
                && is_hex(fp, 16)
            {
                if fp == fingerprint {
                    let reason = line[first.len()..].trim_start()[second.len()..].trim_start();
                    if reason.starts_with(removal_entry) {
                        by_removal.insert(first.to_owned());
                    } else {
                        other.insert(first.to_owned());
                    }
                }
                continue;
            }
            if is_hex(first, 16) && is_hex(second, 32) {
                if first == fingerprint {
                    other.insert(second.to_owned());
                }
                continue;
            }
        }
        other.insert(first.to_owned());
    }
    let only_removal: HashSet<String> = by_removal.difference(&other).cloned().collect();
    other.extend(by_removal);
    BadList { keys: other, by_removal: only_removal }
}

/// The key of a `<prefix><key> fp=<fingerprint> ...` line, if `line` is one under `fingerprint`.
fn tagged<'a>(line: &'a str, prefix: &str, fingerprint: &str) -> Option<&'a str> {
    let mut parts = line.trim_start().strip_prefix(prefix)?.split_whitespace();
    let key = parts.next()?;
    (parts.next()?.strip_prefix("fp=")? == fingerprint).then_some(key)
}

/// Whether `warm-bad.txt`'s pipelines left out after device removals are tried again when a
/// later removal shows that leaving them out did not keep the device ([`retry_line`];
/// `CLANCY_WARM_BAD_RETRY=0`: not, and the retry lines already written are not read). Read once.
fn warm_bad_retry() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("CLANCY_WARM_BAD_RETRY").is_none() || clancy_core::switch::on("CLANCY_WARM_BAD_RETRY");
        tracing::info!(
            on,
            "pipelines: warm-bad.txt's pipelines left out after device removals are tried again once when a removal \
             comes without them (CLANCY_WARM_BAD_RETRY)"
        );
        on
    })
}

/// The line that gives `key`'s pipeline, left out after device removals in two runs, another
/// chance under `fingerprint` (`why`: the removal that came with it left out, in words): its
/// removal entries and strikes above are read as gone ([`parse_bad_list`], [`has_strike`]), once
/// per key and fingerprint. A comment line: older builds and readers with
/// `CLANCY_WARM_BAD_RETRY=0` skip it.
fn retry_line(key: &str, fingerprint: &str, why: &str) -> String {
    format!("# retry {key} fp={fingerprint} left out after device removals, and the device was removed with it left out: {why}")
}

/// A first crash of `key`'s pipeline under `fingerprint` (`once`: what ended it, in words,
/// [`Ended::words`]): a comment line, so it leaves nothing out by itself ([`parse_bad_keys`]
/// and older builds skip `#` lines).
fn strike_line(key: &str, fingerprint: &str, once: &str, shaders: &str) -> String {
    format!("# strike {key} fp={fingerprint} {once}: {shaders}")
}

/// Whether `listed` holds a strike for `key` under `fingerprint`, below the first retry line of
/// `key` ([`retry_line`]; above it with `CLANCY_WARM_BAD_RETRY=0`).
fn has_strike(listed: &str, key: &str, fingerprint: &str) -> bool {
    has_strike_in(listed, key, fingerprint, warm_bad_retry())
}

fn has_strike_in(listed: &str, key: &str, fingerprint: &str, retry: bool) -> bool {
    let (mut struck, mut retried) = (false, false);
    for line in listed.lines() {
        if tagged(line, "# strike ", fingerprint) == Some(key) {
            struck = true;
        } else if retry && !retried && tagged(line, "# retry ", fingerprint) == Some(key) {
            (struck, retried) = (false, true);
        }
    }
    struck
}

/// Whether `listed` already gave `key` its one retry under `fingerprint` ([`retry_line`]).
fn retried_before(listed: &str, key: &str, fingerprint: &str) -> bool {
    listed.lines().any(|line| tagged(line, "# retry ", fingerprint) == Some(key))
}

/// What a pipeline was in the middle of when a run was cut short, for [`note_bad_pipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    /// The driver's compiler crashed under it (caught by the guard).
    Compiler,
    /// The host device was removed while it was being made.
    Removal,
}

impl Ended {
    /// The words of the strike (the first time) and of the entry (the second, in a later run).
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Ended::Compiler => ("ended the compiler once", "ended the compiler in two runs"),
            Ended::Removal => (
                "was being made when the device was removed, once",
                "was being made when the device was removed, in two runs",
            ),
        }
    }
}

/// The line `warm-bad.txt` takes for `key`'s pipeline (`shaders`: what it is made of) ended by
/// `what`, given what the file holds (`listed`): a strike the first time under `fingerprint`
/// (a comment, which no reader of the file takes as an entry), the entry that leaves the
/// pipeline out from then on the second time, in a later run. What ends a compile this way
/// depends on load and does not hit the same pipelines every run, and a lasting pipeline left
/// out stays broken in every later run.
fn bad_line(listed: &str, key: &str, fingerprint: &str, shaders: &str, what: Ended) -> String {
    let (once, twice) = what.words();
    if has_strike(listed, key, fingerprint) {
        format_bad_entry(key, fingerprint, &format!("{twice}: {shaders}"))
    } else {
        strike_line(key, fingerprint, once, shaders)
    }
}

/// Notes in `warm-bad.txt` that `key`'s pipeline was in the making when the run was ended
/// (`what`): by [`bad_line`]'s rule, for the next runs.
fn note_bad_pipeline(key: &str, shaders: &str, what: Ended) {
    let Some(dir) = super::blobs::dir() else {
        return;
    };
    let path = dir.join(WARM_BAD_FILE);
    let listed = std::fs::read_to_string(&path).unwrap_or_default();
    let line = bad_line(&listed, key, &warm_fingerprint(), shaders, what);
    if let Err(e) = append_line(&path, &line) {
        tracing::warn!(error = %e, path = %path.display(), "pipelines: the crash could not be noted for later runs");
    }
}

/// The host device was found removed (by whichever thread found it first): the pipelines the
/// workers were inside the driver's creation call for at that moment are noted in
/// `warm-bad.txt`, as the ones the driver's compiler crashed under are ([`lost`]). An Intel Arc
/// B580's driver removes the device while it compiles a mesh pipeline (#1151, #1154: eight or
/// nine of them in the driver, two of them the same in both reports); a strike for each, and a
/// second removal with the same one in the making leaves it out from the run after, which is
/// what lets the run get past the load. Those title threads make (in play) are noted as the
/// workers' are: what each creation call is for is kept with the call (`super::blobs`). Before,
/// the workers' jobs were read under a lock tried once, which the workers that the removal failed
/// all take as they end their jobs: #1345 (B580, twelve mesh pipelines on twelve workers in the
/// driver at the removal) noted none.
///
/// Where the driver faulted inside one of those creation calls (its compiler crashed on that
/// thread, `super::blobs::driver_faults`), that pipeline alone is noted, and left out from the
/// next run on at once ([`fault_line`]); the others in the making are not struck. #1343 (Arc B580,
/// 1.9.9): `igc-default64.dll` faulted on one of four threads making pipelines, the device was
/// removed 60 ms later, and the four were struck; six removals in two minutes, each striking the
/// pipelines that happened to be in the making with the one that crashed.
///
/// A strike needs the removal to be possibly the creation's: where the device-removed data shows
/// the card stopped inside a list of ours, the pipelines in the making take none
/// ([`Removal::spares_strikes`]). And where a removal comes although this run left out pipelines
/// for removal entries alone, with nothing to tie it to a creation, those get one more chance
/// ([`retry_left_out`]): leaving them out did not keep the device.
pub(crate) fn removed_while_making() {
    if warm_bad_disabled() || !guard_on() {
        return;
    }
    if removed_after_driver_fault() {
        return;
    }
    let making = super::blobs::creating_pipelines();
    let removal = Removal {
        making: making.len(),
        card_stopped: crate::host::card_stopped_in_a_list(),
        lost_in_creation: super::blobs::lost_in_creation_within(FAULT_BEFORE_REMOVAL_US),
    };
    let spared = removal.spares_strikes(strike_stopped_list());
    if let Some(why) = &spared {
        let keys: Vec<&str> = making.iter().map(|(key, _)| key.as_str()).collect();
        tracing::error!(
            pipelines = making.len(),
            ?keys,
            "pipelines: the device was removed with these inside the driver's creation call, and not struck: {why} \
             (CLANCY_STRIKE_STOPPED_LIST=1: struck as before)"
        );
    } else {
        for (key, what) in &making {
            note_bad_pipeline(key, what, Ended::Removal);
        }
        if !making.is_empty() {
            tracing::error!(
                pipelines = making.len(),
                "pipelines: the device was removed with these inside the driver's creation call, noted in {WARM_BAD_FILE} \
                 (one that is in it in two runs is left out from the next run on)"
            );
        }
    }
    if warm_bad_retry()
        && let Some(why) = removal.came_anyway()
    {
        retry_left_out(&why);
    }
}

/// What was going on at a device removal, for [`removed_while_making`] (no driver fault noted).
struct Removal {
    /// Title pipelines inside a creation call when the removal was found.
    making: usize,
    /// The list the card stopped inside, by the breadcrumbs ([`crate::host::card_stopped_in_a_list`]).
    card_stopped: Option<String>,
    /// Whether a creation came back failed for the lost device just before
    /// ([`super::blobs::lost_in_creation_within`]): it was in the driver when the device went.
    lost_in_creation: bool,
}

impl Removal {
    /// Why the pipelines in the making take no strike (`strike_anyway`:
    /// `CLANCY_STRIKE_STOPPED_LIST=1`), if they take none: the card stopped inside a list of
    /// ours, and a pipeline in a creation call is in no list the card runs. #1389 (Arc B570, DRED
    /// on): the card stopped at command 124 of 179, a dispatch, during the load, and three mesh
    /// pipelines that had been in the driver for 340 to 500 ms were struck.
    fn spares_strikes(&self, strike_anyway: bool) -> Option<String> {
        let at = self.card_stopped.as_deref().filter(|_| !strike_anyway && self.making > 0)?;
        Some(format!(
            "the card stopped inside a list of ours ({at}, by the device-removed data), and a pipeline in the \
             making is in no list the card runs"
        ))
    }

    /// Why this removal says nothing against the pipelines left out of this run for removals
    /// alone, if it says nothing: it came with them left out, and the card stopped inside a list,
    /// or no title pipeline was in the driver (none in a creation call, none come back failed for
    /// the lost device). #1400 (Arc B580): three pipelines left out after removals in earlier runs,
    /// and the device removed with no creation running.
    fn came_anyway(&self) -> Option<String> {
        if let Some(at) = &self.card_stopped {
            return Some(format!("the card stopped inside a list of ours ({at})"));
        }
        (self.making == 0 && !self.lost_in_creation).then(|| "no pipeline was being made".to_owned())
    }
}

/// Whether the pipelines in the making at a removal are struck even when the card stopped inside
/// a list of ours (`CLANCY_STRIKE_STOPPED_LIST=1`, as before 1.10). Read once.
fn strike_stopped_list() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = clancy_core::switch::on("CLANCY_STRIKE_STOPPED_LIST");
        tracing::info!(
            on,
            "pipelines: those in the making at a device removal are struck even when the card stopped inside a \
             list of ours (CLANCY_STRIKE_STOPPED_LIST)"
        );
        on
    })
}

/// The device was removed although this run left out pipelines for removal entries alone, and
/// nothing ties the removal to the pipelines in the making (`why`, [`Removal::came_anyway`]):
/// each gets its one retry under the fingerprint ([`retry_line`]), and is made again from the
/// next run on. One retried before stays out.
fn retry_left_out(why: &str) {
    let left_out: Vec<String> = std::mem::take(&mut *LEFT_OUT_BY_REMOVAL.lock().unwrap_or_else(|e| e.into_inner()))
        .into_iter()
        .collect();
    if left_out.is_empty() {
        return;
    }
    let Some(dir) = super::blobs::dir() else {
        return;
    };
    let path = dir.join(WARM_BAD_FILE);
    let listed = std::fs::read_to_string(&path).unwrap_or_default();
    let fingerprint = warm_fingerprint();
    let (again, kept): (Vec<&String>, Vec<&String>) =
        left_out.iter().partition(|key| !retried_before(&listed, key, &fingerprint));
    for key in &again {
        if let Err(e) = append_line(&path, &retry_line(key, &fingerprint, why)) {
            tracing::warn!(error = %e, path = %path.display(), "pipelines: the retry could not be noted for later runs");
        }
    }
    tracing::error!(
        retried = ?again,
        kept_out = ?kept,
        "pipelines: the device was removed with these left out for earlier removals ({why}): those retried are \
         made again from the next run on, those retried once before stay out (CLANCY_WARM_BAD_RETRY=0: none retried)"
    );
}

/// How long before a removal is found a creation call the driver faulted in may have ended and
/// still be taken for its cause ([`removed_after_driver_fault`]): #1343 found the removal 60 ms
/// after the fault.
const FAULT_BEFORE_REMOVAL_US: u64 = 5_000_000;

/// For [`removed_while_making`]: the pipelines whose creation the driver faulted in shortly
/// before the removal was found are noted in `warm-bad.txt`, each left out from the next run on;
/// true if there was one (the others in the making are then not struck).
fn removed_after_driver_fault() -> bool {
    let faults = super::blobs::driver_faults(FAULT_BEFORE_REMOVAL_US);
    if faults.is_empty() {
        return false;
    }
    let fingerprint = warm_fingerprint();
    let dir = super::blobs::dir();
    let mut noted = 0usize;
    for f in &faults {
        tracing::error!(
            thread = f.thread,
            at = %f.at,
            pipeline = %f.key,
            creation = %f.name,
            "pipelines: the driver faulted inside this pipeline's creation call before the device was removed"
        );
        if f.key.is_empty() {
            continue;
        }
        bad_keys(|keys| keys.insert(f.key.clone()));
        if let Some(dir) = dir {
            let path = dir.join(WARM_BAD_FILE);
            if let Err(e) = append_line(&path, &fault_line(&f.key, &fingerprint, &f.at, &f.name)) {
                tracing::warn!(error = %e, path = %path.display(), "pipelines: the crash could not be noted for later runs");
            }
        }
        noted += 1;
    }
    if noted == 0 {
        return false;
    }
    tracing::error!(
        pipelines = noted,
        "pipelines: the device was removed after the driver faulted making these; noted in {WARM_BAD_FILE} and \
         left out from the next run on (the others in the making are not struck; CLANCY_COMPILER_GUARD=0: not noted)"
    );
    true
}

/// The `warm-bad.txt` entry of `key`'s pipeline, whose creation the driver faulted in (`at`,
/// module+offset; `what`: its blob's name and shaders) before the device was removed: an entry at
/// once, not a strike ([`bad_line`]): the fault was on the thread making it.
fn fault_line(key: &str, fingerprint: &str, at: &str, what: &str) -> String {
    format_bad_entry(key, fingerprint, &format!("the driver faulted making it at {at}: {what}"))
}

/// Appends `line` to the list at `path` on a line of its own, in one write. A run that ended
/// while it wrote may have left the last line without its end; the next entry joined onto it
/// would be read as part of it and be no entry.
fn append_line(path: &std::path::Path, line: &str) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut file = std::fs::OpenOptions::new().create(true).read(true).append(true).open(path)?;
    let mut last = *b"\n";
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
    }
    let start = if &last == b"\n" { "" } else { "\n" };
    file.write_all(format!("{start}{line}\n").as_bytes())
}

#[test]
fn a_line_cut_off_before_its_end_keeps_the_next_entry_on_its_own() {
    let path = std::env::temp_dir().join(format!("clancy-append-line-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&path);
    append_line(&path, "first").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\n");
    // A write cut off: no line end.
    std::fs::OpenOptions::new().append(true).open(&path).and_then(|mut f| std::io::Write::write_all(&mut f, b"cut")).unwrap();
    append_line(&path, "next").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\ncut\nnext\n");
    let _ = std::fs::remove_file(&path);
}

fn bad_keys<R>(f: impl FnOnce(&mut HashSet<String>) -> R) -> R {
    bad_list(|list| f(&mut list.keys))
}

fn bad_list<R>(f: impl FnOnce(&mut BadList) -> R) -> R {
    let mut list = BAD_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let list = list.get_or_insert_with(|| {
        if warm_bad_disabled() {
            return Default::default();
        }
        let listed = super::blobs::dir()
            .and_then(|d| std::fs::read_to_string(d.join(WARM_BAD_FILE)).ok())
            .unwrap_or_default();
        if listed.is_empty() {
            return Default::default();
        }
        parse_bad_list(&listed, &warm_fingerprint(), warm_bad_retry())
    });
    f(list)
}

/// Whether `key`'s pipeline is left out by `warm-bad.txt`, and then whether for removal entries
/// alone ([`BadList::by_removal`]).
fn bad_entry(key: &str) -> Option<bool> {
    bad_list(|list| list.keys.contains(key).then(|| list.by_removal.contains(key)))
}

fn is_bad_key(key: &str) -> bool {
    bad_keys(|keys| keys.contains(key))
}

/// Whether the driver's compiler crashes are caught
/// (`CLANCY_COMPILER_GUARD=0`: not).
pub(super) fn guard_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLANCY_COMPILER_GUARD").map_or(true, |v| v.trim() != "0"))
}

/// Whether the guard takes only a fault at one of the first pages (a null
/// pointer's), as before 1.5.3 (`CLANCY_COMPILER_GUARD=null`), not any access
/// violation of the compiler's own code. #29 (RX 6600): `amdxc64.dll+0x86ec1a`
/// read `0x265b3129df8` (reserved, never committed) on a worker and ended the
/// run, a fault the null-page test let through.
fn guard_null_only() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLANCY_COMPILER_GUARD").is_ok_and(|v| v.trim().eq_ignore_ascii_case("null")))
}

/// Worker threads that can be told apart by the guard, over the run.
const MAX_SLOTS: usize = 128;
/// Per worker slot: its compile crashed (set in the handler), where.
static CRASHED: [AtomicBool; MAX_SLOTS] = [const { AtomicBool::new(false) }; MAX_SLOTS];
static FAULT_ADDR: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];
static FAULT_RIP: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];
static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);
/// The event the handler signals (a Win32 handle).
static CRASH_EVENT: AtomicUsize = AtomicUsize::new(0);
/// What each slot's worker is making. Never locked by the handler.
static ACTIVE_JOBS: Mutex<Vec<Option<Arc<Pending>>>> = Mutex::new(Vec::new());

thread_local! {
    /// This worker's slot (`usize::MAX`: none).
    static WORKER_SLOT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    /// Whether this thread is inside the compile of a pipeline.
    static COMPILING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A worker's compile of `p`: noted for the guard while it lasts.
struct Compile {
    slot: usize,
}

impl Compile {
    fn begin(slot: usize, p: &Arc<Pending>) -> Compile {
        if slot < MAX_SLOTS && guard_on() {
            let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if jobs.len() < MAX_SLOTS {
                jobs.resize(MAX_SLOTS, None);
            }
            jobs[slot] = Some(p.clone());
            COMPILING.set(true);
        }
        Compile { slot }
    }
}

impl Drop for Compile {
    fn drop(&mut self) {
        if COMPILING.replace(false) && self.slot < MAX_SLOTS {
            let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = jobs.get_mut(self.slot) {
                *job = None;
            }
        }
    }
}

/// Whether this thread is one of the pipeline workers ([`spawn_worker_slot`]):
/// never a title thread making a pipeline it waits for ([`make_here`]).
fn on_worker() -> bool {
    WORKER_SLOT.try_with(std::cell::Cell::get).unwrap_or(usize::MAX) != usize::MAX
}

/// `CLANCY_MESH_WARM`: on unless an off word (`0`, `off`, `false`, `no`).
fn parse_mesh_warm(value: Option<&str>) -> bool {
    parse_keep_drawn_pipelines(value)
}

fn mesh_warm() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_mesh_warm(std::env::var("CLANCY_MESH_WARM").ok().as_deref());
        if !on {
            tracing::info!("pipelines: mesh pipelines made in play are not used once ahead of their first draw (CLANCY_MESH_WARM=0)");
        }
        on
    })
}

/// Whether a kept pipeline is used once ahead of its first draw
/// ([`warm_mesh`]): a mesh one, made by a worker, in play (not while the title
/// is held at its menu, where nearly all are made only for their blobs and
/// the time is the hold's), with the switch on.
fn mesh_warm_wanted(mesh: bool, worker: bool, holding: bool, on: bool) -> bool {
    mesh && worker && !holding && on
}

thread_local! {
    /// A worker's own list for [`warm_mesh`] (closed between uses, never
    /// executed), and the two shader-visible heaps of one descriptor each
    /// that are set on it before a root signature (ours index the heaps
    /// directly, so a heap must be set first).
    static WARM_LIST: std::cell::RefCell<Option<WarmList>> = const { std::cell::RefCell::new(None) };
}

struct WarmList {
    list: windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList6,
    heaps: [Option<windows::Win32::Graphics::Direct3D12::ID3D12DescriptorHeap>; 2],
}

impl WarmList {
    /// A new list, open on one of this thread's allocators, and its heaps.
    fn new(
        device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
    ) -> windows::core::Result<(crate::allocators::Lease, WarmList)> {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::core::Interface;
        let heap = |kind| {
            let desc = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            };
            // SAFETY: plain object creation.
            unsafe { device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&desc) }
        };
        let heaps = [Some(heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)?), Some(heap(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER)?)];
        let (lease, list) = crate::allocators::create(crate::allocators::DIRECT, device)?;
        match list.cast::<ID3D12GraphicsCommandList6>() {
            Ok(list) => Ok((lease, WarmList { list, heaps })),
            Err(e) => {
                // SAFETY: our own open list, closed with nothing recorded.
                let _ = unsafe { list.Close() };
                lease.closed();
                Err(e)
            }
        }
    }
}

/// Mesh pipelines used once ahead of their first draw, and the µs it took.
static MESH_WARMED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Uses the mesh pipeline `p` once, on the worker that made it, in a list of
/// the worker's own that is closed and never executed, so that the driver
/// finishes it here. A driver leaves part of a mesh pipeline's compile to its
/// first use in a list: a pipeline the title made in play was finished inside
/// the first `DispatchMesh` with it on a title thread, a frame of 0.8 s and
/// one of 2.9 s. Recorded: the heaps (before the root signature, which
/// indexes them directly), the root signature, the pipeline and one group.
/// Nothing is executed, so the root arguments, targets and views a real draw
/// needs do not have to be there; the list is reset onto an allocator at the
/// next use and its allocator lease given back at once (a closed list that
/// never runs does not hold its allocator).
fn warm_mesh(p: &HostPipeline) {
    let Some(host) = crate::host::host() else { return };
    let began = Instant::now();
    let warmed = WARM_LIST
        .try_with(|slot| {
            let mut slot = slot.borrow_mut();
            let opened = match slot.take() {
                Some(warm) => {
                    use windows::core::Interface;
                    warm.list
                        .cast::<windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList>()
                        .and_then(|list| crate::allocators::open(crate::allocators::DIRECT, &list))
                        .map(|lease| (lease, warm))
                }
                None => WarmList::new(&host.device),
            };
            let (lease, warm) = match opened {
                Ok(opened) => opened,
                Err(e) => {
                    tracing::debug!(error = %e, "pipelines: no list to use a mesh pipeline once on");
                    return false;
                }
            };
            // SAFETY: the worker's own open list, closed below and never
            // executed; the heaps, root signature and pipeline are live.
            let closed = unsafe {
                warm.list.SetDescriptorHeaps(&warm.heaps);
                warm.list.SetGraphicsRootSignature(&p.root);
                warm.list.SetPipelineState(&p.pso);
                warm.list.DispatchMesh(1, 1, 1);
                warm.list.Close()
            };
            lease.closed();
            drop(lease);
            if let Err(e) = closed {
                tracing::debug!(error = %e, "pipelines: the list a mesh pipeline was used once on did not close");
                return false;
            }
            *slot = Some(warm);
            true
        })
        .unwrap_or(false);
    if !warmed {
        return;
    }
    let us = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX);
    let n = MESH_WARMED[0].fetch_add(1, Ordering::Relaxed) + 1;
    let total = MESH_WARMED[1].fetch_add(us, Ordering::Relaxed) + us;
    if n <= 8 || n.is_power_of_two() || us >= 100_000 {
        tracing::info!(
            warmed = n,
            this_ms = us / 1000,
            ms_so_far = total / 1000,
            "pipelines: a mesh pipeline made in play was used once on its worker ahead of its first draw"
        );
    }
}

/// Installs the handler for the driver's compiler crashing (AMD's does on an
/// RX 9070 XT, and not on the same pipelines in every run: an access of the
/// first pages in `amdxc64.dll`, clancy #208) and the thread that deals with
/// what it left. The handler does the least there is: it notes where,
/// signals, and leaves the worker asleep for good. No allocation, no lock,
/// no file: the crash may have been under any of them. The watcher puts the
/// pipeline on the list of those left out (`warm-bad.txt`), says it is not
/// made and starts another worker.
fn guard_start() {
    use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
    use windows_sys::Win32::System::Threading::CreateEventW;
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !guard_on() {
        return;
    }
    ONCE.call_once(|| {
        // Only AMD's D3D12 compiler is known to crash so (#208): with no
        // `amdxc64.dll` in the process (other vendors, Wine/vkd3d) nothing
        // is caught, and where it is loaded only faults inside it are.
        let Some((base, end)) = amdxc_range() else {
            tracing::info!("the driver's compiler guard is not installed: amdxc64.dll is not loaded (not an AMD D3D12 driver)");
            return;
        };
        AMDXC_BASE.store(base, Ordering::Relaxed);
        AMDXC_END.store(end, Ordering::Release);
        // SAFETY: an unnamed auto-reset event, no security attributes.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            tracing::warn!("no event for the driver's compiler crashes: they are not caught");
            return;
        }
        CRASH_EVENT.store(event as usize, Ordering::Release);
        let spawned = std::thread::Builder::new().name("clancy-pipeline-watch".into()).spawn(watch);
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "no thread for the driver's compiler crashes: they are not caught");
            return;
        }
        // SAFETY: a handler that lives as long as the process.
        unsafe {
            AddVectoredExceptionHandler(1, Some(compiler_crashed));
        }
        tracing::info!("the driver's compiler crashing on a worker is caught (CLANCY_COMPILER_GUARD=0: not)");
    });
}

/// Where `amdxc64.dll` is mapped, `[base, end)`: set once by [`guard_start`]
/// before the handler is added, read by the handler without a lock.
static AMDXC_BASE: AtomicU64 = AtomicU64::new(0);
static AMDXC_END: AtomicU64 = AtomicU64::new(0);

/// The range `amdxc64.dll` is mapped at, if it is loaded.
fn amdxc_range() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, MODULEINFO};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let name: Vec<u16> = "amdxc64.dll".encode_utf16().chain([0]).collect();
    // SAFETY: a NUL-terminated name; the module, if found, stays loaded with
    // the device, and the query only fills `info`.
    unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            return None;
        }
        let mut info: MODULEINFO = std::mem::zeroed();
        if K32GetModuleInformation(GetCurrentProcess(), module, &mut info, std::mem::size_of::<MODULEINFO>() as u32) == 0 {
            return None;
        }
        let base = info.lpBaseOfDll as u64;
        Some((base, base + u64::from(info.SizeOfImage)))
    }
}

/// The handler: a worker inside a compile faulted at an instruction of
/// `amdxc64.dll` (any address it read or wrote; only the first pages with
/// [`guard_null_only`]). See [`guard_start`].
unsafe extern "system" fn compiler_crashed(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH;
    use windows_sys::Win32::System::Threading::{SetEvent, Sleep};
    // SAFETY: the system passes a live record.
    unsafe {
        let record = &*(*info).ExceptionRecord;
        if record.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS
            || record.NumberParameters < 2
            || (guard_null_only() && record.ExceptionInformation[1] >= 0x10000)
        {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        if !COMPILING.try_with(|c| c.get()).unwrap_or(false) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        // Only a fault of AMD's compiler itself: any other code's access
        // violation is left to its own handlers (or to end the run).
        #[cfg(target_arch = "x86_64")]
        {
            let rip = (*(*info).ContextRecord).Rip;
            if rip < AMDXC_BASE.load(Ordering::Relaxed) || rip >= AMDXC_END.load(Ordering::Acquire) {
                return EXCEPTION_CONTINUE_SEARCH;
            }
        }
        let slot = WORKER_SLOT.try_with(|s| s.get()).unwrap_or(usize::MAX);
        if slot >= MAX_SLOTS {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let _ = COMPILING.try_with(|c| c.set(false));
        FAULT_ADDR[slot].store(record.ExceptionInformation[1] as u64, Ordering::Relaxed);
        #[cfg(target_arch = "x86_64")]
        // SAFETY: the system passes a live context.
        FAULT_RIP[slot].store((*(*info).ContextRecord).Rip, Ordering::Relaxed);
        CRASHED[slot].store(true, Ordering::Release);
        let event = CRASH_EVENT.load(Ordering::Acquire);
        if event != 0 {
            // SAFETY: the event lives as long as the process.
            SetEvent(event as windows_sys::Win32::Foundation::HANDLE);
        }
        loop {
            // SAFETY: a plain sleep.
            Sleep(u32::MAX - 1);
        }
    }
}

/// How long pipelines may be in the making with none created by the driver
/// since its compiler crashed before the run is ended ([`watch`]). The
/// longest compiles seen took 14 s.
const STUCK_AFTER_CRASH: Duration = Duration::from_secs(120);

/// The thread that deals with the workers the compiler crashed under.
///
/// A crashed worker sleeps inside the driver, holding whatever the driver
/// held there: if that is a lock of its own, every later creation waits on
/// it for good and the title stands frozen. So after a crash, pipelines
/// in the making with none created or loaded by the driver for
/// [`STUCK_AFTER_CRASH`] end the run as a host failure: the pipeline is on
/// `warm-bad.txt` already, and the next run passes over it.
fn watch() {
    use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
    let created = || super::blobs::MADE.load(Ordering::Relaxed) + super::blobs::LOADED.load(Ordering::Relaxed);
    // Since the last crash: when, and the driver's creations then.
    let mut since: Option<(Instant, u64)> = None;
    loop {
        let event = CRASH_EVENT.load(Ordering::Acquire);
        let wait = if since.is_some() { 5_000 } else { INFINITE };
        // SAFETY: the event lives as long as the process.
        unsafe { WaitForSingleObject(event as windows_sys::Win32::Foundation::HANDLE, wait) };
        for slot in 0..MAX_SLOTS {
            if CRASHED[slot].swap(false, Ordering::AcqRel) {
                lost(slot);
                since = Some((Instant::now(), created()));
            }
        }
        if let Some((at, then)) = since {
            // Disarmed only by the driver creating or loading a pipeline
            // again: `lost` already took the crashed worker out of the busy
            // count, so nothing in the making right after a crash says
            // nothing about the driver's state. While nothing is in the
            // making the clock restarts, so a later compile that never
            // returns (the crash left a driver lock held) still ends the run.
            if created() != then {
                since = None;
            } else if making_now() == 0 {
                since = Some((Instant::now(), then));
            } else if at.elapsed() >= STUCK_AFTER_CRASH {
                crate::host::fail(format_args!(
                    "pipelines: none created in {} s since the driver's compiler crashed, with {} in the making: \
                     the driver is stuck where the crash left it. The pipeline it crashed on is in warm-bad.txt, \
                     and the next run passes over it (clancy #208; CLANCY_COMPILER_GUARD=0: not caught)",
                    STUCK_AFTER_CRASH.as_secs(),
                    making_now()
                ));
            }
        }
    }
}

/// The worker at `slot` is gone with the pipeline it was making.
fn lost(slot: usize) {
    let job = {
        let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
        jobs.get_mut(slot).and_then(Option::take)
    };
    let Some(p) = job else {
        return;
    };
    GUARD_CAUGHT.fetch_add(1, Ordering::Relaxed);
    tracing::error!(
        key = p.key,
        shaders = ?p.shaders,
        rip = format_args!("{:#x}", FAULT_RIP[slot].load(Ordering::Relaxed)),
        address = format_args!("{:#x}", FAULT_ADDR[slot].load(Ordering::Relaxed)),
        "the driver's compiler crashed making a pipeline: it is left out, the worker is replaced (clancy #208; CLANCY_COMPILER_GUARD=0: not caught)"
    );
    // Left out for the rest of this run either way.
    let known = bad_keys(|keys| !keys.insert(p.key.clone()));
    if !known {
        note_bad_pipeline(&p.key, &format!("{:?}", p.shaders), Ended::Compiler);
    }
    let _ = p.made.set(None);
    std::sync::atomic::fence(Ordering::SeqCst);
    {
        let (lock, done) = &DONE;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
    // The crashed worker never comes back from its compile: drop its busy
    // and worker counts before replacing it, and count its queue slot done.
    BUSY.fetch_sub(1, Ordering::Relaxed);
    WORKERS.fetch_sub(1, Ordering::Relaxed);
    finished(&p);
    // Each crashed worker stays parked with what the driver allocated for
    // its compile (hundreds of MB), so replacements are bounded: past that
    // the run ends, saying so, rather than growing past the worker cap.
    let caught = GUARD_CAUGHT.load(Ordering::Relaxed);
    if caught > MAX_GUARD_REPLACEMENTS {
        crate::host::fail(format_args!(
            "pipelines: the driver's compiler crashed {caught} times in this run; each crash is noted in warm-bad.txt \
             and a pipeline that crashes it in two runs is left out from then on (clancy #208; CLANCY_COMPILER_GUARD=0: \
             not caught)"
        ));
    } else if !spawn_worker() {
        tracing::warn!("no worker to take the place of the one the compiler crashed under");
    }
}

/// Workers [`lost`] replaces in one run before the run is ended.
const MAX_GUARD_REPLACEMENTS: u64 = 4;

/// `CLANCY_PRELOAD=1` (off unless set): the run only makes the pipelines the
/// list of earlier runs names, then leaves before any input, once the
/// list and the blobs are on disk; the next start finds them all and its
/// hold at the menu is short. `CLANCY_PRELOAD_FLUSH_S` (default 120): how long
/// it waits at most for the blob writer before leaving.
fn preload_done(made: u64) {
    super::blobs::save_created();
    // The blobs are written by their own thread: until it has none left.
    let limit = Duration::from_secs(flush_limit_s(std::env::var("CLANCY_PRELOAD_FLUSH_S").ok().as_deref()));
    let began = Instant::now();
    while !flushed(super::blobs::queued_writes(), began.elapsed(), limit) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let not_written = super::blobs::queued_writes();
    tracing::info!(made, blobs_not_written = not_written, "pipelines: preload done, leaving");
    clancy_core::logging::close();
    std::process::exit(0);
}

const PRELOAD_FLUSH_S: u64 = 120;

/// Whether `CLANCY_PRELOAD`'s value asks for a preload run, which leaves
/// before any input: only `1` (or `on`, `true`, `yes`), case and
/// surrounding whitespace ignored. Anything else, empty and `0 ` (cmd
/// keeps the space in `set CLANCY_PRELOAD=0 && ...`) among them, is a
/// normal run.
fn preload_asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// `CLANCY_PRELOAD_FLUSH_S`'s value in seconds, [`PRELOAD_FLUSH_S`] when unset or not a number.
fn flush_limit_s(value: Option<&str>) -> u64 {
    value.and_then(|s| s.trim().parse().ok()).unwrap_or(PRELOAD_FLUSH_S)
}

/// Whether a preload run leaves: the blob writer has none queued (and had
/// a moment to be handed the last), or `limit` has passed. With a fixed
/// wait of 10 s a run of 12 workers left 5,722 of 74,632 blobs unwritten.
fn flushed(queued: u64, waited: Duration, limit: Duration) -> bool {
    waited >= limit || (queued == 0 && waited >= Duration::from_secs(1).min(limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workers_get_8_mib_of_stack_on_windows_and_64_under_wine() {
        assert_eq!(default_worker_stack(false), 8 << 20);
        assert_eq!(default_worker_stack(true), 64 << 20);
    }

    /// A worker's stack as the builder gives it is reserved, not committed:
    /// only the pages the thread reaches take memory.
    #[cfg(windows)]
    #[test]
    fn a_workers_stack_is_reserved_not_committed() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, MEMORY_BASIC_INFORMATION, VirtualQuery};
        let (reserved, committed) = std::thread::Builder::new()
            .stack_size(default_worker_stack(false))
            .spawn(|| {
                let here = 0u8;
                let query = |at: usize| {
                    // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid; only the bookkeeping is read.
                    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
                    // SAFETY: as above.
                    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
                    assert_ne!(n, 0);
                    info
                };
                let base = query(std::ptr::addr_of!(here) as usize).AllocationBase as usize;
                let (mut at, mut reserved, mut committed) = (base, 0usize, 0usize);
                loop {
                    let info = query(at);
                    if info.AllocationBase as usize != base {
                        break;
                    }
                    reserved += info.RegionSize;
                    if info.State == MEM_COMMIT {
                        committed += info.RegionSize;
                    } else {
                        assert_eq!(info.State, MEM_RESERVE);
                    }
                    at += info.RegionSize;
                }
                (reserved, committed)
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(reserved >= 8 << 20, "{reserved} bytes reserved");
        assert!(committed <= 1 << 20, "{committed} bytes committed");
    }

    /// Shadow programs are found by the title's name in the container, and the switch reads
    /// as `CLANCY_SHADOW_WAIT` says.
    #[test]
    fn shadow_programs_by_name_and_switch() {
        assert!(shadow_named(b"\0\x07MS_VS_CascadeShadows_draw_0123456789abcdef_Wrapped\0rest"));
        assert!(shadow_named(b"PS_LocalShadowTiles_0123_Wrapped"));
        assert!(!shadow_named(b"\0PS_DeferredLighting_0123_Wrapped\0Shadow"));
        assert!(!shadow_named(b"no name here: Shadow"));
        assert!(shadow_wait_for(None));
        assert!(shadow_wait_for(Some("1")));
        assert!(!shadow_wait_for(Some(" 0 ")));
        assert!(!shadow_wait_for(Some("off")));
    }

    /// The culling's passes are found by the title's name in the container, without its
    /// hash, and the switch is on unless an off word.
    #[test]
    fn cull_chain_programs_by_name_and_switch() {
        use std::ffi::OsStr;
        assert!(cull_chain_named(b"\0\x01depth:PS_DownsampleMinDepth_445ed429_Wrapped\0"));
        assert!(cull_chain_named(b"PS_HiZDownsample_0123abcd_Wrapped"));
        assert!(cull_chain_named(b"CS_Visibility_0123abcd_Wrapped"));
        assert!(cull_chain_named(b"CS_BatchCullMeshlets_Wrapped"));
        assert!(!cull_chain_named(b"CS_VisibilityBuffer_0123abcd_Wrapped"));
        assert!(!cull_chain_named(b"PS_DeferredLighting_0123abcd_Wrapped\0HiZ"));
        assert!(!cull_chain_named(b"no name: DownsampleMinDepth"));
        assert_eq!(bare_name("PS_X_0123abcd_Wrapped"), "PS_X");
        assert_eq!(bare_name("PS_X_Y_Wrapped"), "PS_X_Y");
        assert!(cull_first_for(None));
        assert!(cull_first_for(Some(OsStr::new("1"))));
        assert!(cull_first_for(Some(OsStr::new("maybe"))));
        assert!(!cull_first_for(Some(OsStr::new(" 0 "))));
        assert!(!cull_first_for(Some(OsStr::new("OFF"))));
        assert!(!cull_first_for(Some(OsStr::new("no"))));
    }

    /// A kept description keys as [`key_of_described`] does for names and texts of every
    /// length around the chunk and subtree edges, the first time and with its kept values.
    #[test]
    fn a_kept_description_keys_as_the_whole_hash_does() {
        let hash = "0123456789abcdef";
        let long = "n".repeat(1100);
        let name_sets: [&[(&str, &str)]; 6] = [
            &[],
            &[("cs", hash)],
            &[("vs", hash), ("ps", hash)],
            &[("as", hash), ("ms", hash), ("ps", hash)],
            // Names that end at the first chunk's end, and past it.
            &[(&long[..1008], hash)],
            &[(&long, hash)],
        ];
        let lengths = [
            0, 1, 950, 983, 984, 1000, 1023, 1024, 1025, 2047, 2048, 2049, 3071, 3072, 3073, 4095,
            4096, 4097, 5000, 8192, 9001,
        ];
        for len in lengths {
            let text: String = (0..len).map(|i| char::from(b'!' + (i * 7 % 90) as u8)).collect();
            let described = Described::new(text.clone());
            for names in name_sets.iter().chain(&name_sets) {
                let whole = key_of_described(names.iter().copied(), &text);
                let kept = described.key(names.iter().copied());
                assert_eq!(kept, whole, "{len} bytes after {names:?}");
            }
        }
    }

    /// Two keys whose names differ but have one length share the kept values and still
    /// differ, each as the whole hash has it.
    #[test]
    fn names_of_one_length_share_the_kept_values_and_keep_their_keys() {
        let text = "d".repeat(4097);
        let described = Described::new(text.clone());
        let a = [("cs", "0123456789abcdef")];
        let b = [("cs", "fedcba9876543210")];
        let whole_a = key_of_described(a.iter().copied(), &text);
        let whole_b = key_of_described(b.iter().copied(), &text);
        assert_ne!(whole_a, whole_b);
        for _ in 0..2 {
            assert_eq!(described.key(a.iter().copied()), whole_a);
            assert_eq!(described.key(b.iter().copied()), whole_b);
        }
        assert_eq!(described.kept.borrow().len(), 1);
    }

    #[test]
    fn the_world_load_marks_at_most_its_cap_and_none_when_commit_is_low() {
        for cap in [256, 512, 1024] {
            let last = u64::try_from(cap).unwrap() - 1;
            assert!(world_load_may_mark(0, cap, false), "cap {cap}");
            assert!(world_load_may_mark(last, cap, false), "cap {cap}: the last one");
            assert!(!world_load_may_mark(last + 1, cap, false), "cap {cap}: past it");
            assert!(!world_load_may_mark(0, cap, true), "cap {cap}: commit low");
        }
        // A larger cap admits what a smaller one refuses.
        assert!(!world_load_may_mark(256, 256, false));
        assert!(world_load_may_mark(256, 512, false));
    }

    #[test]
    fn world_load_places_taken_at_once_never_pass_the_cap() {
        // Eight threads ask for a place at the same moment, with fewer
        // places than threads: as many get one as there are places, and
        // the count ends at the cap, whichever thread is first.
        const THREADS: usize = 8;
        for cap in [1usize, 3, 7] {
            for _ in 0..200 {
                let marked = AtomicU64::new(0);
                let start = std::sync::Barrier::new(THREADS);
                let got: usize = std::thread::scope(|s| {
                    let asking: Vec<_> = (0..THREADS)
                        .map(|_| {
                            s.spawn(|| {
                                start.wait();
                                usize::from(take_world_load_place(&marked, cap))
                            })
                        })
                        .collect();
                    asking.into_iter().map(|t| t.join().expect("a thread that asks for a place")).sum()
                });
                assert_eq!(got, cap, "cap {cap}: places given");
                assert_eq!(marked.load(Ordering::Relaxed), cap as u64, "cap {cap}: the count");
            }
        }
        // One thread: a place while one is left, none after, and the count stays.
        let marked = AtomicU64::new(0);
        assert!(take_world_load_place(&marked, 2));
        assert!(take_world_load_place(&marked, 2));
        assert!(!take_world_load_place(&marked, 2));
        assert!(!take_world_load_place(&marked, 2));
        assert_eq!(marked.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn drawn_pipelines_are_kept_up_to_six_tenths_of_the_card_budget() {
        const GIB: u64 = 1 << 30;
        // An 8 GB card's budget, as the system gives it.
        let budget = 71 * GIB / 10;
        let ceiling = budget / 10 * DRAWN_CARD_TENTHS;
        assert!(card_allows_drawn(Some((budget, 2 * GIB))));
        assert!(card_allows_drawn(Some((budget, ceiling))));
        assert!(!card_allows_drawn(Some((budget, ceiling + 1))));
        assert!(!card_allows_drawn(Some((budget, budget))));
        // The world's copies keep a fifth of the budget under their own line.
        assert_eq!(budget / 10 * 8 - ceiling, budget / 10 * 2);
        assert!(card_allows_drawn(None), "no figures: the commit guard alone decides");
        // A test thread is no pipeline worker: never asked there.
        assert!(!drawn_card_full());
    }

    #[test]
    fn the_commit_brake_holds_the_third_worker_on_in_the_hold_only() {
        assert!(!brakes(0, true));
        assert!(!brakes(1, true));
        assert!(brakes(2, true));
        assert!(brakes(7, true));
        assert!(!brakes(7, false), "after the hold no worker is held");
        // Under 4 GiB it begins; it lets go only at 6 GiB.
        assert!(brake_holds(false, BRAKE_LOW - 1));
        assert!(!brake_holds(false, BRAKE_LOW));
        assert!(brake_holds(true, BRAKE_LOW));
        assert!(brake_holds(true, BRAKE_RESUME - 1));
        assert!(!brake_holds(true, BRAKE_RESUME));
    }

    #[test]
    fn a_full_world_load_asks_no_more_for_the_commit() {
        let stride = DRAWN_COMMIT_CHECK_STRIDE;
        assert!(commit_check_due(0, 256));
        assert!(!commit_check_due(1, 256));
        assert!(commit_check_due(stride, 256));
        // At the cap (a multiple of the stride), never again.
        for cap in [256usize, 512, 1024] {
            assert!(!commit_check_due(cap as u64, cap));
            assert!(!commit_check_due(cap as u64 + stride, cap));
        }
    }

    #[test]
    fn world_load_cap_scales_with_commit_headroom() {
        const GIB: u64 = 1 << 30;
        assert_eq!(world_load_cap(None), 256, "unread: the floor");
        assert_eq!(world_load_cap(Some(0)), 256);
        assert_eq!(world_load_cap(Some(8 * GIB - 1)), 256);
        assert_eq!(world_load_cap(Some(8 * GIB)), 512);
        assert_eq!(world_load_cap(Some(16 * GIB - 1)), 512);
        assert_eq!(world_load_cap(Some(16 * GIB)), 1024);
        assert_eq!(world_load_cap(Some(u64::MAX)), 1024);
    }

    #[test]
    fn warm_kind_separates_reuse_from_a_cold_rebuild() {
        // Nothing compiled and nothing loaded: either a cold rebuild with
        // nothing done yet, or a fully manifest-warm start.
        assert_eq!(warm_kind(0, 0, 0), WarmKind::ColdRebuild);
        assert_eq!(warm_kind(0, 88_000, 0), WarmKind::ManifestSkip);
        assert_eq!(warm_kind(0, 1, 0), WarmKind::ManifestSkip);
        assert_eq!(warm_kind(5, 88_000, 0), WarmKind::WarmReuse);
        assert_eq!(warm_kind(0, 0, 88_000), WarmKind::ColdRebuild);
        assert_eq!(warm_kind(0, 2, 88_000), WarmKind::ColdRebuild);
        // A quarter of all completed pipelines (loaded + compiled) is warm;
        // one in five is not, even though it is one load per four compiles.
        assert_eq!(warm_kind(1, 0, 3), WarmKind::WarmReuse);
        assert_eq!(warm_kind(1, 0, 4), WarmKind::ColdRebuild);
        assert_eq!(warm_kind(1, 0, 5), WarmKind::ColdRebuild);
        assert_eq!(warm_kind(88_000, 0, 0), WarmKind::WarmReuse);
        assert_eq!(warm_kind(88_000, 0, 4_000), WarmKind::WarmReuse);
        assert_eq!(warm_kind(u64::MAX, 0, 0), WarmKind::WarmReuse);
        assert_eq!(warm_kind(u64::MAX, u64::MAX, u64::MAX), WarmKind::WarmReuse);
    }

    #[test]
    fn warm_report_keeps_loads_separate_from_skipped_entries() {
        // Successful blob loads with few compiles are warm reuse.
        let warm = WarmReport::new(880, 1, 20);
        assert_eq!((warm.loaded, warm.skipped, warm.compiled), (880, 1, 20));
        assert_eq!(warm.kind, WarmKind::WarmReuse);
        assert_eq!(
            warm.message(),
            "pipelines: warm start reusing 880 blobs, 20 made without (warm reuse); 1 already on disk and skipped"
        );

        // Many entries on disk, nothing made and nothing loaded: the best
        // possible warm start, not the cold rebuild this line exists to flag.
        let skipped_only = WarmReport::new(0, 88_000, 0);
        assert_eq!(skipped_only.kind, WarmKind::ManifestSkip);
        assert_eq!(
            skipped_only.message(),
            "pipelines: warm start reusing 0 blobs, 0 made without (manifest skip); 88000 already on disk and skipped"
        );

        // No loads and many compiles is a cold rebuild.
        let cold = WarmReport::new(0, 2, 88_000);
        assert_eq!((cold.loaded, cold.skipped, cold.compiled), (0, 2, 88_000));
        assert_eq!(cold.kind, WarmKind::ColdRebuild);
        assert_eq!(
            cold.message(),
            "pipelines: warm start reusing 0 blobs, 88000 made without (cold rebuild); 2 already on disk and skipped"
        );
    }

    #[test]
    fn warm_start_waits_for_the_listed_scan_before_any_verdict() {
        // `made` can be nonzero before `listed()` publishes its queue, and
        // the 30 s due branch must not classify those partial counters.
        assert!(!should_say_warm_start(true, 10, false, true, false, false));
        assert!(!should_say_warm_start(true, 10, false, false, true, false));
        // Once the list is published, the first drain or the 30 s tick says it.
        assert!(should_say_warm_start(true, 10, true, true, false, false));
        assert!(should_say_warm_start(true, 10, true, false, true, false));
        // Only once at the first drain, and never without work or the hold.
        assert!(!should_say_warm_start(true, 10, true, false, true, true));
        assert!(!should_say_warm_start(true, 10, true, false, false, false));
        assert!(!should_say_warm_start(false, 10, true, true, false, false));
        assert!(!should_say_warm_start(true, 0, true, true, true, false));
    }

    #[test]
    fn a_warmed_pipeline_is_queued_again_only_for_the_world_load() {
        assert!(!queue_skips_warmed(false, false));
        assert!(!queue_skips_warmed(false, true));
        assert!(queue_skips_warmed(true, false));
        assert!(!queue_skips_warmed(true, true));
    }

    #[test]
    fn world_load_window_needs_the_detour_and_closes() {
        let ended = 10_000;
        // Open: detour placed, hold over, phases not built, within the window.
        assert!(in_world_load(true, false, false, ended, ended + 5_000));
        // No detour (no hook for this build, or not placed): never opens.
        assert!(!in_world_load(false, false, false, ended, ended + 5_000));
        // Still at the menu's hold, or the hold never ended.
        assert!(!in_world_load(true, true, false, ended, ended + 5_000));
        assert!(!in_world_load(true, false, false, 0, 5_000));
        // The render phases are built: closed.
        assert!(!in_world_load(true, false, true, ended, ended + 5_000));
        // Past the time limit: closed.
        assert!(in_world_load(true, false, false, ended, ended + WORLD_LOAD_WINDOW_MS - 1));
        assert!(!in_world_load(true, false, false, ended, ended + WORLD_LOAD_WINDOW_MS));
    }

    #[test]
    fn keep_world_load_is_on_unless_an_off_word() {
        assert!(parse_keep_world_load(None));
        assert!(parse_keep_world_load(Some("")));
        assert!(parse_keep_world_load(Some("1")));
        assert!(parse_keep_world_load(Some(" 1 ")));
        for off in ["0", " 0 ", "off", "FALSE", " no "] {
            assert!(!parse_keep_world_load(Some(off)), "{off:?}");
        }
    }

    #[test]
    fn commit_headroom_saturates_at_zero() {
        let commit = SystemCommit { used: 60 << 30, limit: 64 << 30, growth: 0 };
        assert_eq!(commit.headroom(), 4 << 30);
        let over_limit = SystemCommit { used: 65 << 30, ..commit };
        assert_eq!(over_limit.headroom(), 0);
        // What the page files can still grow by counts on top, past the limit too.
        let growing = SystemCommit { growth: 8 << 30, ..over_limit };
        assert_eq!(growing.headroom(), 8 << 30);
        assert_eq!(SystemCommit { growth: 8 << 30, ..commit }.headroom(), 12 << 30);
    }

    #[test]
    fn only_disk_warmed_unasked_pipelines_become_eligible_for_recreation() {
        let base = Arc::new(Pending::new(Vec::new(), None));
        let quad = Pending::quad_of(&base);
        for pipeline in [&*base, &quad] {
            pipeline.queue_state.store(MAKING, Ordering::Relaxed);
            assert!(!pipeline.release_if_unasked(true));
            assert!(!pipeline.warmed.load(Ordering::Relaxed));
            assert_eq!(pipeline.queue_state.load(Ordering::Relaxed), MAKING);

            pipeline.asked.store(0, Ordering::Relaxed);
            assert!(!pipeline.release_if_unasked(false));
            assert_eq!(pipeline.queue_state.load(Ordering::Relaxed), MAKING);

            pipeline.asked.store(u64::MAX, Ordering::Relaxed);
            assert!(pipeline.release_if_unasked(false));
            assert!(pipeline.warmed.load(Ordering::Relaxed));
            assert_eq!(pipeline.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        }
    }

    #[test]
    fn preload_runs_only_when_asked_for() {
        assert!(!preload_asked(None));
        // `set CLANCY_PRELOAD=0 && clancy ...` in cmd keeps the space before `&&`.
        for off in ["0", "0 ", " 0", "", " ", "off", "OFF", "false", "no"] {
            assert!(!preload_asked(Some(off)), "{off:?}");
        }
        for on in ["1", " 1 ", "on", "True", "yes"] {
            assert!(preload_asked(Some(on)), "{on:?}");
        }
    }

    #[test]
    fn flush_limit_reads_a_padded_number() {
        assert_eq!(flush_limit_s(None), PRELOAD_FLUSH_S);
        assert_eq!(flush_limit_s(Some("30")), 30);
        assert_eq!(flush_limit_s(Some("30 ")), 30);
        assert_eq!(flush_limit_s(Some("soon")), PRELOAD_FLUSH_S);
    }

    #[test]
    fn parse_wait_budget_handles_opt_in_values() {
        assert_eq!(parse_wait_budget(None), None);
        assert_eq!(parse_wait_budget(Some("")), None);
        assert_eq!(parse_wait_budget(Some("0")), None);
        assert_eq!(parse_wait_budget(Some(" 0 ")), None);
        assert_eq!(parse_wait_budget(Some("-5")), None);
        assert_eq!(parse_wait_budget(Some("invalid")), None);
        assert_eq!(parse_wait_budget(Some("8")), Some(Duration::from_millis(8)));
        assert_eq!(parse_wait_budget(Some(" 12 ")), Some(Duration::from_millis(12)));
    }

    #[test]
    fn parse_quad_prewarm_is_on_only_for_one() {
        assert!(!parse_quad_prewarm(None));
        assert!(!parse_quad_prewarm(Some("")));
        assert!(!parse_quad_prewarm(Some("0")));
        assert!(!parse_quad_prewarm(Some("true")));
        assert!(!parse_quad_prewarm(Some("11")));
        assert!(parse_quad_prewarm(Some("1")));
        assert!(parse_quad_prewarm(Some(" 1 ")));
    }

    #[test]
    fn default_workers_are_capped_by_memory_and_never_exceed_the_processors_share() {
        // 12 threads: 9 by the processors, 8 with 32 GiB (reported as 31).
        assert_eq!(default_workers_for(12, Some(31)), 9);
        assert_eq!(default_workers_for(12, Some(32)), 9);
        assert_eq!(default_workers_for(24, Some(31)), 12);
        assert_eq!(default_workers_for(12, Some(15)), 4);
        assert_eq!(default_workers_for(12, Some(23)), 6);
        assert_eq!(default_workers_for(12, Some(63)), 9);
        assert_eq!(default_workers_for(12, None), 8);
        // A large PC keeps what it had without the cap.
        assert_eq!(default_workers_for(32, Some(63)), 16);
        assert_eq!(default_workers_for(32, Some(127)), 24);
        assert_eq!(default_workers_for(64, Some(255)), 24);
        // Never fewer than 2, and memory never raises the count.
        assert_eq!(default_workers_for(1, Some(7)), 2);
        assert_eq!(default_workers_for(4, Some(127)), 3);
    }

    #[test]
    fn a_small_processor_keeps_three_workers_in_the_world_and_its_hold_count() {
        assert_eq!(world_workers_for(12, Some(31)), 3);
        assert_eq!(world_workers_for(12, None), 3);
        assert_eq!(world_workers_for(8, Some(15)), 3);
        assert_eq!(world_workers_for(4, Some(31)), 3);
        assert_eq!(world_workers_for(2, Some(31)), 2);
        // The hold's count is not limited by it.
        assert_eq!(hold_workers_for(12, Some(31)), 12);
        // Past 12, as before.
        assert_eq!(world_workers_for(13, Some(31)), default_workers_for(13, Some(31)));
        assert_eq!(world_workers_for(20, Some(31)), 12);
        assert_eq!(world_workers_for(32, Some(63)), 16);
    }

    /// A panic out of a pipeline's making answers it (not made) and wakes
    /// the thread that waits for it; the worker's next pipeline is made.
    #[test]
    fn a_panic_while_making_wakes_the_waiter_and_the_worker_goes_on() {
        let p = pending("compute", "panics while made");
        let next = pending("compute", "made after it");
        let (ready, waiting) = std::sync::mpsc::channel();
        let waiter = {
            let p = p.clone();
            std::thread::spawn(move || {
                let (lock, done) = &DONE;
                let held = lock.lock().unwrap_or_else(|e| e.into_inner());
                ready.send(()).unwrap();
                let held = done
                    .wait_timeout_while(held, Duration::from_secs(30), |_| p.made.get().is_none())
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
                drop(held);
                p.made.get().is_some()
            })
        };
        waiting.recv().unwrap();
        let next_made = Arc::new(AtomicBool::new(false));
        let worker = {
            let (p, next, next_made) = (p.clone(), next.clone(), next_made.clone());
            std::thread::spawn(move || {
                p.guarded(|| panic!("a translator bug"));
                next.guarded(|| next_made.store(true, Ordering::Relaxed));
            })
        };
        assert!(waiter.join().unwrap(), "the waiter was not told");
        worker.join().expect("the worker's thread survives");
        assert!(matches!(p.made.get(), Some(None)));
        assert!(next_made.load(Ordering::Relaxed));
        // One answered before the panic keeps its answer.
        let answered = pending("compute", "answered, then panics");
        let _ = answered.made.set(None);
        answered.guarded(|| panic!("late"));
        assert!(matches!(answered.made.get(), Some(None)));
    }

    #[test]
    fn a_translator_panic_is_a_translation_error() {
        let failed = super::super::panic_as_error::<()>(|| panic!("index out of range"));
        assert_eq!(failed, Err("the translator panicked: index out of range".to_owned()));
        let failed = super::super::panic_as_error::<()>(|| std::panic::panic_any(7u32));
        assert_eq!(failed, Err("the translator panicked: (no message)".to_owned()));
        assert_eq!(super::super::panic_as_error(|| Ok(3)), Ok(3));
    }

    fn pending(stage: &'static str, name: &str) -> Arc<Pending> {
        let shader = Arc::new(Shader {
            stage,
            hash: name.to_owned(),
            container: Default::default(),
            translated: OnceLock::new(),
            quad: OnceLock::new(),
            unreplaced: OnceLock::new(),
        });
        Arc::new(Pending::new(vec![shader], None))
    }

    fn shader(stage: &'static str, name: &str) -> Arc<Shader> {
        Arc::new(Shader {
            stage,
            hash: name.to_owned(),
            container: Default::default(),
            translated: OnceLock::new(),
            quad: OnceLock::new(),
            unreplaced: OnceLock::new(),
        })
    }

    /// What worker `worker` pops, by its shaders' names.
    fn took(queue: &mut Queue, worker: usize) -> String {
        let (p, _) = queue.pop(true, worker).expect("a pipeline queued");
        p.shaders.iter().map(|s| s.hash.as_str()).collect::<Vec<_>>().join("+")
    }

    #[test]
    fn graphics_lanes_pass_over_a_shader_another_worker_compiles_first() {
        let [m1, m2, m3, m4] = ["m1", "m2", "m3", "m4"].map(|n| shader("mesh", n));
        let [pa, pb, pc, pd, pe, pf, pg] = ["pa", "pb", "pc", "pd", "pe", "pf", "pg"].map(|n| shader("pixel", n));
        let of = |m: &Arc<Shader>, p: &Arc<Shader>| Arc::new(Pending::new(vec![m.clone(), p.clone()], None));
        for first in [false, true] {
            let mut queue = Queue::new();
            let [a1, a2, b1, c1] = [of(&m1, &pa), of(&m1, &pb), of(&m2, &pc), of(&m3, &pd)];
            for p in [&a1, &a2, &b1, &c1] {
                queue.push(p, QUEUED, first);
            }
            assert_eq!(took(&mut queue, 0), "m1+pa");
            // m1 is being compiled by worker 0: a2 waits, not compiled twice.
            assert_eq!(took(&mut queue, 1), "m2+pc");
            // One asked for by a draw goes first all the same.
            let asked = of(&m1, &pe);
            queue.push(&asked, REQUESTED, false);
            assert_eq!(took(&mut queue, 2), "m1+pe");
            // Worker 0 made a1: m1 is compiled, a2 is next again, in order.
            assert_eq!(took(&mut queue, 0), "m1+pb");
            assert_eq!(took(&mut queue, 1), "m3+pd");
            // With none to pass to, the front one is made anyway.
            let [e1, e2] = [of(&m4, &pf), of(&m4, &pg)];
            queue.push(&e1, QUEUED, first);
            queue.push(&e2, QUEUED, first);
            assert_eq!(took(&mut queue, 0), "m4+pf");
            assert_eq!(took(&mut queue, 1), "m4+pg");
            assert!(queue.pop(true, 2).is_none());
            // A worker that leaves stops counting as compiling.
            queue.done(0);
            queue.done(1);
            assert!(queue.compiling.iter().all(|&(w, _)| w == 2));
        }
        // A quad mask variant shares its base's mesh program, not its pixel one.
        let a = of(&m1, &pa);
        let quad = Pending::quad_of(&a);
        let [base, variant] = [a.stage_keys().collect::<Vec<_>>(), quad.stage_keys().collect::<Vec<_>>()];
        assert_eq!(base[0], variant[0]);
        assert_ne!(base[1], variant[1]);
    }

    fn drained(queue: &mut Queue) -> Vec<String> {
        std::iter::from_fn(|| queue.pop(true, 0)).map(|(p, _)| p.shaders[0].hash.clone()).collect()
    }

    #[test]
    fn queue_makes_asked_first_then_compute_then_graphics() {
        let mut queue = Queue::new();
        let [v1, c1, v2, c2] =
            [pending("vertex", "v1"), pending("compute", "c1"), pending("vertex", "v2"), pending("compute", "c2")];
        for p in [&v1, &c1, &v2, &c2] {
            assert_eq!(queue.push(p, QUEUED, false), Some(true));
        }
        // Queued again changes nothing; asked for, it goes ahead of all.
        assert_eq!(queue.push(&v1, QUEUED, false), None);
        assert_eq!(queue.push(&v2, REQUESTED, false), Some(false));
        assert_eq!(drained(&mut queue), ["v2", "c1", "c2", "v1"]);
        assert_eq!(v1.queue_state.load(Ordering::Relaxed), MAKING);
    }

    #[test]
    fn queue_passes_over_one_a_title_thread_claimed() {
        let mut queue = Queue::new();
        let [a, b] = [pending("compute", "a"), pending("compute", "b")];
        queue.push(&a, QUEUED, false);
        queue.push(&b, QUEUED, false);
        a.queue_state.store(MAKING, Ordering::Relaxed);
        assert_eq!(drained(&mut queue), ["b"]);
    }

    #[test]
    fn hold_priority_switch_parses() {
        assert!(parse_raise_in_hold(Some("normal")));
        assert!(parse_raise_in_hold(Some(" 1 ")));
        assert!(!parse_raise_in_hold(Some("Below")));
        assert!(!parse_raise_in_hold(Some(" 0 ")));
        // The default is below normal on every host: `normal` is opt-in only.
        // Literals, not `RAISE_IN_HOLD_DEFAULT`, so flipping the default fails.
        assert!(!parse_raise_in_hold(None));
        assert!(!parse_raise_in_hold(Some("")));
        assert!(!parse_raise_in_hold(Some("other")));
        assert!(!raised_now(true, parse_raise_in_hold(None)));
    }

    #[test]
    fn the_hold_has_a_worker_for_each_processor_within_the_memory_and_the_extra_leave_after() {
        assert_eq!(hold_workers_for(12, Some(31)), 12);
        assert_eq!(hold_workers_for(12, Some(15)), 4);
        assert_eq!(hold_workers_for(12, Some(23)), 6);
        assert_eq!(hold_workers_for(16, Some(31)), 12);
        assert_eq!(hold_workers_for(32, Some(63)), 16);
        assert_eq!(hold_workers_for(64, Some(255)), 24);
        assert_eq!(hold_workers_for(1, None), 2);
        for (logical, ram) in [(1, None), (4, Some(7)), (12, Some(31)), (32, Some(127)), (128, Some(15))] {
            assert!(hold_workers_for(logical, ram) >= default_workers_for(logical, ram), "{logical} {ram:?}");
        }
        // Workers 0..9 stay; 9..12 leave once the hold is over, not before.
        assert!(!leaves(8, 9, false));
        assert!(!leaves(9, 9, true));
        assert!(leaves(9, 9, false));
        assert!(leaves(11, 9, false));
    }

    #[test]
    fn a_preload_run_leaves_when_the_writer_has_none_queued_or_at_its_limit() {
        let s = Duration::from_secs;
        assert!(!flushed(5, s(0), s(120)));
        assert!(!flushed(5, s(119), s(120)));
        assert!(flushed(5, s(120), s(120)));
        // Not in its first second: the last blobs may not be queued yet.
        assert!(!flushed(0, Duration::from_millis(500), s(120)));
        assert!(flushed(0, s(1), s(120)));
        assert!(flushed(0, s(0), s(0)));
    }

    #[test]
    fn a_wait_is_said_only_when_long_and_in_play() {
        assert!(long_in_play(LONG_WAIT, false));
        assert!(long_in_play(Duration::from_secs(5), false));
        assert!(!long_in_play(LONG_WAIT - Duration::from_millis(1), false));
        assert!(!long_in_play(Duration::from_secs(5), true));
    }

    #[test]
    fn a_long_wait_says_its_pipelines_making() {
        // A worker that began 40 ms before the wait and loaded the blob in 12.5 ms,
        // the wait ending 1,040 ms after the making began.
        assert_eq!(making_of(1_000, 41_000, 1_041_000, (12_500 << 2) | 1), (40.0, 1040.0, "load", 12.5));
        // Made by the waiting thread itself, begun 0.5 ms after the wait, compiled.
        assert_eq!(making_of(41_500, 41_000, 241_500, (200_000 << 2) | 2), (-0.5, 200.0, "make", 200.0));
        // Not begun (answered without a making) and no driver call.
        assert_eq!(making_of(0, 41_000, 90_000, 0), (0.0, 0.0, "none", 0.0));
    }

    #[test]
    fn workers_are_raised_only_while_the_title_is_held_and_only_if_asked() {
        assert!(raised_now(true, true));
        assert!(!raised_now(false, true));
        assert!(!raised_now(true, false));
        assert!(!raised_now(false, false));
    }

    #[test]
    fn guarded_pipeline_completions_sample_even_with_interleaved_demand_and_honor_a_pause() {
        let builds = AtomicU64::new(0);
        let low = AtomicBool::new(false);
        // Guarded builds take the odd slots, ordinary draws all even slots.
        // The last guarded completion samples low headroom before retaining its PSO.
        for i in 1..=DRAWN_COMMIT_CHECK_STRIDE {
            let keep = retain_built_graphics(true, &builds, &low, || low.store(true, Ordering::Relaxed));
            assert_eq!(keep, i < DRAWN_COMMIT_CHECK_STRIDE);
            assert!(!retain_built_graphics(false, &builds, &low, || panic!("ordinary draw sampled")));
        }
        assert_eq!(builds.load(Ordering::Relaxed), DRAWN_COMMIT_CHECK_STRIDE);

        // A second speculative build already in flight sees the pause at completion.
        let keep = retain_built_graphics(true, &builds, &low, || panic!("already paused"));
        let unasked = pending("pixel", "background");
        assert!(unasked.release_if_unasked(keep));
        let demanded = pending("pixel", "a draw asked during the build");
        demanded.asked.store(1, Ordering::Relaxed);
        assert!(!demanded.release_if_unasked(keep));
    }

    #[test]
    fn drawn_pipeline_residency_is_on_by_default_with_commit_guard() {
        assert!(parse_keep_drawn_pipelines(None));
        assert!(parse_keep_drawn_pipelines(Some("")));
        assert!(parse_keep_drawn_pipelines(Some("1")));
        assert!(parse_keep_drawn_pipelines(Some("on")));
        assert!(!parse_keep_drawn_pipelines(Some("0")));
        assert!(!parse_keep_drawn_pipelines(Some("off")));
        assert!(!parse_keep_drawn_pipelines(Some("FALSE")));
        assert!(!parse_keep_drawn_pipelines(Some(" no ")));

        assert!(drawn_commit_headroom_low(DRAWN_LOW_COMMIT_HEADROOM_BYTES - 1));
        assert!(!drawn_commit_headroom_low(DRAWN_LOW_COMMIT_HEADROOM_BYTES));
        assert!(!drawn_commit_headroom_low(16 << 30));
    }

    #[test]
    fn a_low_commit_sample_lets_go_of_the_translations_code_only_under_the_guard() {
        // Each 30-second sample under the floor asks again, so code had again since goes too.
        assert!(low_sample_releases_code(true, DRAWN_LOW_COMMIT_HEADROOM_BYTES - 1));
        assert!(low_sample_releases_code(true, 0));
        // Headroom back over the floor: the guard stays paused, nothing more is let go.
        assert!(!low_sample_releases_code(true, DRAWN_LOW_COMMIT_HEADROOM_BYTES));
        // Drawn pipelines not kept: no guard, no release by commit.
        assert!(!low_sample_releases_code(false, 0));
    }

    #[test]
    fn warm_bad_list_expires_with_fingerprint_and_skips_comments() {
        let k_stale = "a".repeat(32);
        let k_warm = "b".repeat(32);
        let k_no_reason = "c".repeat(32);
        let k_tab = "d".repeat(32);
        let k_fp_first = "e".repeat(32);
        let k_legacy = "f".repeat(32);
        let k_bare = "1".repeat(32);
        let k_bad_tag = "2".repeat(32);

        let warm_line = format_bad_entry(&k_warm, "8899aabbccddeeff", "hung for 180 s");
        assert_eq!(warm_line.split(' ').next(), Some(k_warm.as_str()));
        let stale_line = format_bad_entry(&k_stale, "0011223344556677", "exit code: 0xc0000005");
        let no_reason_line = format_bad_entry(&k_no_reason, "8899aabbccddeeff", "");
        assert_eq!(no_reason_line, format!("{k_no_reason} fp=8899aabbccddeeff"));

        let text = format!(
            "\n   \n# comment\n   # indented comment\n\
             {stale_line}\n\
             {warm_line}\n\
             {no_reason_line}\n\
             \t{k_tab}\tfp=8899aabbccddeeff\tended the compiler\n\
             8899aabbccddeeff {k_fp_first} legacy fp-first\n\
             {k_legacy} legacy crash\n\
             {k_bare}\n\
             manual-skip-key reason\n\
             {k_bad_tag} fp=nothex reason\n"
        );

        assert_eq!(
            parse_bad_keys(&text, "8899aabbccddeeff"),
            HashSet::from([
                k_warm,
                k_no_reason,
                k_tab,
                k_fp_first,
                k_legacy.clone(),
                k_bare.clone(),
                "manual-skip-key".to_owned(),
                k_bad_tag.clone(),
            ])
        );
        assert_eq!(
            parse_bad_keys(&text, "0011223344556677"),
            HashSet::from([
                k_stale,
                k_legacy.clone(),
                k_bare.clone(),
                "manual-skip-key".to_owned(),
                k_bad_tag.clone(),
            ])
        );
        assert_eq!(
            parse_bad_keys(&text, "ffffffffffffffff"),
            HashSet::from([k_legacy, k_bare, "manual-skip-key".to_owned(), k_bad_tag,])
        );
    }

    #[test]
    fn warm_fingerprint_is_stable_and_versioned() {
        let a = warm_fingerprint();
        let b = warm_fingerprint();
        assert_eq!(a.len(), 16);
        assert!(is_hex(&a, 16));
        assert_eq!(a, b);
    }

    #[test]
    fn a_first_compiler_crash_is_a_strike_that_leaves_nothing_out() {
        let key = "0123456789abcdef0123456789abcdef";
        let fp = "8899aabbccddeeff";
        let strike = strike_line(key, fp, "ended the compiler once", "[\"aa\", \"bb\"]");
        // A strike alone quarantines nothing, for this reader and older ones.
        assert!(parse_bad_keys(&strike, fp).is_empty());
        assert!(has_strike(&strike, key, fp));
        // Another fingerprint or key: not the same strike.
        assert!(!has_strike(&strike, key, "0011223344556677"));
        assert!(!has_strike(&strike, "ffffffffffffffffffffffffffffffff", fp));
        // The second crash's entry, with the strike before it, lists the key.
        let both = format!("{strike}\n{}\n", format_bad_entry(key, fp, "ended the compiler in two runs"));
        assert_eq!(parse_bad_keys(&both, fp), HashSet::from([key.to_owned()]));
    }

    #[test]
    fn a_pipeline_in_the_making_at_a_device_removal_is_left_out_after_two_runs() {
        let key = "7a5221c05c1908c7794569cf035a3e8d";
        let other = "10837189576e9c64bb0020eada6c0bd9";
        let fp = "8899aabbccddeeff";
        let shaders = "[mesh ab56a3caa428829c, pixel edd1598d58e33e4f]";
        // The first removal: a strike, which leaves nothing out.
        let mut file = String::new();
        let first = bad_line(&file, key, fp, shaders, Ended::Removal);
        assert!(first.starts_with("# strike "), "{first}");
        assert!(first.contains("was being made when the device was removed, once"), "{first}");
        assert!(parse_bad_keys(&first, fp).is_empty());
        file.push_str(&format!("{first}\n"));
        // Another pipeline's removal is its own first.
        assert!(bad_line(&file, other, fp, shaders, Ended::Removal).starts_with("# strike "));
        // The same pipeline in a later run, under the same fingerprint: listed, with the compiler's
        // guard's own entries beside it as before.
        let second = bad_line(&file, key, fp, shaders, Ended::Removal);
        assert!(!second.starts_with('#'), "{second}");
        assert_eq!(second.split(' ').next(), Some(key));
        assert!(second.contains("was being made when the device was removed, in two runs"), "{second}");
        file.push_str(&format!("{second}\n"));
        assert_eq!(parse_bad_keys(&file, fp), HashSet::from([key.to_owned()]));
        // A translator or driver update (another fingerprint) tries it again.
        assert!(parse_bad_keys(&file, "0011223344556677").is_empty());
        assert!(bad_line(&file, key, "0011223344556677", shaders, Ended::Removal).starts_with("# strike "));
        // The compiler guard's lines are the ones they were.
        let crash = bad_line("", key, fp, shaders, Ended::Compiler);
        assert_eq!(crash, format!("# strike {key} fp={fp} ended the compiler once: {shaders}"));
        let twice = bad_line(&format!("{crash}\n"), key, fp, shaders, Ended::Compiler);
        assert_eq!(twice, format!("{key} fp={fp} ended the compiler in two runs: {shaders}"));
    }

    /// #1343: the driver's compiler faulted on the thread making one of four pipelines; that one
    /// is an entry at once (left out from the next run on), with no strike before it.
    #[test]
    fn a_pipeline_the_driver_faulted_making_is_left_out_at_once() {
        let key = "4bcf1876a1e6ad513b11de8b495e6abc";
        let fp = "8899aabbccddeeff";
        let line = fault_line(
            key,
            fp,
            "igc-default64.dll+0x79341f",
            "4bcf1876a1e6ad51 [vertex 0260409b066ffdbe, pixel 3035313d3adefa69]",
        );
        assert!(!line.starts_with('#'), "{line}");
        assert_eq!(line.split(' ').next(), Some(key));
        assert!(line.contains("the driver faulted making it at igc-default64.dll+0x79341f"), "{line}");
        assert_eq!(parse_bad_keys(&format!("{line}\n"), fp), HashSet::from([key.to_owned()]));
        // A translator or driver update tries it again.
        assert!(parse_bad_keys(&line, "0011223344556677").is_empty());
    }

    /// #1389 (Arc B570, DRED on): the card stopped at command 124 of 179 (a dispatch) with three
    /// mesh pipelines in the driver; none is struck. With nothing in the breadcrumbs (DRED off,
    /// or every list ran to its end, as in #1292 and #1341), the strike stays.
    #[test]
    fn a_card_stopped_inside_a_list_strikes_none_of_the_pipelines_in_the_making() {
        let b570 = Removal { making: 3, card_stopped: Some("command 124 of 179 (op 6)".to_owned()), lost_in_creation: true };
        let why = b570.spares_strikes(false).expect("spared");
        assert!(why.contains("command 124 of 179 (op 6)"), "{why}");
        // CLANCY_STRIKE_STOPPED_LIST=1: struck as before.
        assert_eq!(b570.spares_strikes(true), None);
        // No breadcrumbs to say where the card was: struck as before.
        let blind = Removal { making: 3, card_stopped: None, lost_in_creation: false };
        assert_eq!(blind.spares_strikes(false), None);
        // Nothing in the making: nothing to spare.
        let none = Removal { making: 0, card_stopped: Some("command 124 of 179 (op 6)".to_owned()), lost_in_creation: false };
        assert_eq!(none.spares_strikes(false), None);
    }

    /// When a removal says nothing against the pipelines left out for earlier removals.
    #[test]
    fn a_removal_with_nothing_in_the_driver_or_a_card_stopped_in_a_list_came_anyway() {
        // #1400 (Arc B580): "pipelines: no creation running", three left out.
        let b580 = Removal { making: 0, card_stopped: None, lost_in_creation: false };
        assert_eq!(b580.came_anyway().as_deref(), Some("no pipeline was being made"));
        // A creation came back failed for the lost device: it was in the driver as the device went.
        let found_by_creation = Removal { making: 0, card_stopped: None, lost_in_creation: true };
        assert_eq!(found_by_creation.came_anyway(), None);
        // Pipelines in the making, no breadcrumbs: they may be the cause.
        let making = Removal { making: 2, card_stopped: None, lost_in_creation: false };
        assert_eq!(making.came_anyway(), None);
        // The card stopped inside a list: whatever was in the making.
        let stopped = Removal { making: 2, card_stopped: Some("command 124 of 179 (op 6)".to_owned()), lost_in_creation: true };
        assert!(stopped.came_anyway().is_some_and(|w| w.contains("command 124 of 179")));
    }

    /// #1400: a pipeline left out after removals in two runs is tried again once the device is
    /// removed with it left out; struck in two later runs, it is out again, and a second retry
    /// line does not take it back. Entries of the compiler, of a driver fault and bare keys are
    /// never taken back.
    #[test]
    fn a_pipeline_left_out_for_removals_alone_gets_one_retry() {
        let key = "553d9728ed48e498a39311cdf0f6efac";
        let fp = "8899aabbccddeeff";
        let shaders = "[mesh da22b2adfd4f76d3, pixel d4f7cbbbf181e452]";
        let mut file = String::new();
        for _ in 0..2 {
            let line = bad_line(&file, key, fp, shaders, Ended::Removal);
            file.push_str(&format!("{line}\n"));
        }
        let list = parse_bad_list(&file, fp, true);
        assert_eq!(list.keys, HashSet::from([key.to_owned()]));
        assert_eq!(list.by_removal, HashSet::from([key.to_owned()]));
        assert!(!retried_before(&file, key, fp));

        // The removal with it left out: retried, made again, its strikes forgotten.
        file.push_str(&format!("{}\n", retry_line(key, fp, "no pipeline was being made")));
        assert!(retried_before(&file, key, fp));
        assert!(parse_bad_list(&file, fp, true).keys.is_empty());
        assert!(!has_strike_in(&file, key, fp, true));
        // CLANCY_WARM_BAD_RETRY=0: the retry line is not read.
        assert_eq!(parse_bad_list(&file, fp, false).keys, HashSet::from([key.to_owned()]));
        assert!(has_strike_in(&file, key, fp, false));
        // Another fingerprint's retry line takes nothing back.
        let other_fp = format!("{}{}\n", file.replace(&retry_line(key, fp, "no pipeline was being made"), ""), retry_line(key, "0011223344556677", "x"));
        assert_eq!(parse_bad_list(&other_fp, fp, true).keys, HashSet::from([key.to_owned()]));

        // In the making at a removal again: a strike first (the old ones are gone), then the entry.
        let first = bad_line(&file, key, fp, shaders, Ended::Removal);
        assert!(first.starts_with("# strike "), "{first}");
        file.push_str(&format!("{first}\n"));
        let second = bad_line(&file, key, fp, shaders, Ended::Removal);
        assert!(!second.starts_with('#'), "{second}");
        file.push_str(&format!("{second}\n"));
        // A second retry line is not read: it stays out under this fingerprint.
        file.push_str(&format!("{}\n", retry_line(key, fp, "no pipeline was being made")));
        assert_eq!(parse_bad_list(&file, fp, true).keys, HashSet::from([key.to_owned()]));

        // Other kinds of entries are not taken back, nor counted as removal ones.
        let compiler = "0123456789abcdef0123456789abcdef";
        let faulted = "4bcf1876a1e6ad513b11de8b495e6abc";
        let both = "10837189576e9c64bb0020eada6c0bd9";
        let text = [
            format_bad_entry(compiler, fp, &format!("ended the compiler in two runs: {shaders}")),
            fault_line(faulted, fp, "igc-default64.dll+0x79341f", shaders),
            format_bad_entry(both, fp, &format!("was being made when the device was removed, in two runs: {shaders}")),
            format_bad_entry(both, fp, &format!("ended the compiler in two runs: {shaders}")),
            "manual-skip-key reason".to_owned(),
            retry_line(compiler, fp, "x"),
            retry_line(faulted, fp, "x"),
            retry_line(both, fp, "x"),
            retry_line("manual-skip-key", fp, "x"),
        ]
        .join("\n");
        let list = parse_bad_list(&text, fp, true);
        assert_eq!(
            list.keys,
            HashSet::from([compiler.to_owned(), faulted.to_owned(), both.to_owned(), "manual-skip-key".to_owned()])
        );
        assert!(list.by_removal.is_empty());
    }

    #[test]
    fn quad_mask_variants_skip_wait_budget_while_normal_pipelines_keep_dropped_once_guard() {
        let b = Some(Duration::from_millis(8));
        // With CLANCY_QUAD_VARIANT_WAIT=1, an unset budget keeps the default path.
        for lasting in [false, true] {
            for is_quad in [false, true] {
                for dropped_once in [false, true] {
                    assert_eq!(budgeted_wait(lasting, is_quad, dropped_once, None, true), BudgetedWait::DefaultPath);
                }
            }
        }
        // Lasting pipelines keep the default wait path.
        assert_eq!(budgeted_wait(true, false, false, b, true), BudgetedWait::DefaultPath);
        assert_eq!(budgeted_wait(true, true, false, b, true), BudgetedWait::DefaultPath);
        // Non-lasting quad_mask variants skip spending wait budget (base fallback).
        assert_eq!(budgeted_wait(false, true, false, b, true), BudgetedWait::SkipQuadVariant);
        assert_eq!(budgeted_wait(false, true, true, b, true), BudgetedWait::SkipQuadVariant);
        // Normal non-lasting pipelines spend budget once, then fall back to DefaultPath.
        assert_eq!(
            budgeted_wait(false, false, false, b, true),
            BudgetedWait::Wait(Duration::from_millis(8))
        );
        assert_eq!(budgeted_wait(false, false, true, b, true), BudgetedWait::DefaultPath);
    }

    #[test]
    fn a_budget_drop_skips_the_pipeline_for_its_frame_then_waits_in_full() {
        let b = Some(Duration::from_millis(8));
        // Never dropped: budgeted.
        assert!(!dropped_before(u64::MAX, 40));
        // Dropped in this frame: the frame's later draws stay budgeted.
        assert!(!dropped_before(40, 40));
        assert_eq!(
            budgeted_wait(false, false, dropped_before(40, 40), b, false),
            BudgetedWait::Wait(Duration::from_millis(8))
        );
        // A later frame (or a thread still on an older one): waits in full.
        assert!(dropped_before(40, 41));
        assert!(dropped_before(40, 39));
        assert_eq!(budgeted_wait(false, false, dropped_before(40, 41), b, false), BudgetedWait::DefaultPath);
    }

    #[test]
    fn quad_mask_variants_stay_resident_only_while_commit_headroom_holds() {
        assert!(keeps_quad_variant(true, false));
        // Low Windows commit headroom pauses their retention, as the drawn pipelines'.
        assert!(!keeps_quad_variant(true, true));
        assert!(!keeps_quad_variant(false, false));
        assert!(!keeps_quad_variant(false, true));
    }

    #[test]
    fn quad_mask_variants_are_not_waited_for_by_default() {
        let b = Some(Duration::from_millis(8));
        for budget in [None, b] {
            for dropped_once in [false, true] {
                assert_eq!(budgeted_wait(false, true, dropped_once, budget, false), BudgetedWait::SkipQuadVariant);
                // A lasting variant (a bake target) keeps the default wait.
                assert_eq!(budgeted_wait(true, true, dropped_once, budget, false), BudgetedWait::DefaultPath);
            }
        }
        // Other pipelines are unchanged by it.
        assert_eq!(budgeted_wait(false, false, false, None, false), BudgetedWait::DefaultPath);
        assert_eq!(budgeted_wait(true, false, false, None, false), BudgetedWait::DefaultPath);
        assert_eq!(
            budgeted_wait(false, false, false, b, false),
            BudgetedWait::Wait(Duration::from_millis(8))
        );
    }

    #[test]
    fn an_older_frame_takes_the_newer_frames_budget_only_when_shared() {
        // None yet, and a newer frame: its own.
        assert_eq!(charged_frame(u64::MAX, 7, true), 7);
        assert_eq!(charged_frame(7, 8, true), 8);
        assert_eq!(charged_frame(8, 8, true), 8);
        // An older frame: the newer one's when shared, its own (as before) when not.
        assert_eq!(charged_frame(8, 7, true), 8);
        assert_eq!(charged_frame(8, 7, false), 7);
    }

    #[test]
    fn blocked_time_counts_the_whole_wait_past_the_frame_budget() {
        // A title thread making a pipeline itself does not stop at `left`:
        // the counter keeps the compile past the budget, which the clamped
        // value used for the give-back would drop.
        static SPENT: Mutex<(u64, Duration)> = Mutex::new((u64::MAX, Duration::ZERO));
        let before = BLOCKED_US.load(Ordering::Relaxed);
        run_with_frame_budget(&SPENT, Duration::from_millis(2), 42, |left| {
            assert!(left <= Duration::from_millis(2));
            std::thread::sleep(Duration::from_millis(20));
        });
        let added = BLOCKED_US.load(Ordering::Relaxed).saturating_sub(before);
        assert!(added >= 10_000, "only {added} us of a >=20 ms wait counted");
    }

    fn drained_lanes(queue: &mut Queue, rest: bool) -> Vec<(String, bool)> {
        std::iter::from_fn(|| queue.pop(rest, 0)).map(|(p, of_rest)| (p.shaders[0].hash.clone(), of_rest)).collect()
    }

    fn named(list: &[(&str, bool)]) -> Vec<(String, bool)> {
        list.iter().map(|&(name, of_rest)| (name.to_owned(), of_rest)).collect()
    }

    #[test]
    fn hold_switch_parses() {
        assert!(!parse_hold_drawn(None));
        assert!(!parse_hold_drawn(Some("all")));
        assert!(!parse_hold_drawn(Some("")));
        assert!(!parse_hold_drawn(Some("1")));
        assert!(parse_hold_drawn(Some("drawn")));
        assert!(parse_hold_drawn(Some(" Drawn ")));
    }

    #[test]
    fn mesh_pipelines_are_used_once_only_by_a_worker_in_play() {
        assert!(parse_mesh_warm(None));
        assert!(parse_mesh_warm(Some("1")));
        assert!(!parse_mesh_warm(Some(" OFF ")));
        assert!(!parse_mesh_warm(Some("0")));
        assert!(mesh_warm_wanted(true, true, false, true));
        // Not a vertex pipeline, not a title thread, not in the menu's hold,
        // not when switched off.
        assert!(!mesh_warm_wanted(false, true, false, true));
        assert!(!mesh_warm_wanted(true, false, false, true));
        assert!(!mesh_warm_wanted(true, true, true, true));
        assert!(!mesh_warm_wanted(true, true, false, false));
        // This test's thread is no worker.
        assert!(!on_worker());
    }

    #[test]
    fn background_workers_parse_within_1_to_32() {
        assert_eq!(parse_background_workers(None), BACKGROUND_WORKERS);
        assert_eq!(parse_background_workers(Some("x")), BACKGROUND_WORKERS);
        assert_eq!(parse_background_workers(Some(" 4 ")), 4);
        assert_eq!(parse_background_workers(Some("0")), 1);
        assert_eq!(parse_background_workers(Some("99")), 32);
    }

    #[test]
    fn workers_take_their_roles_only_after_a_drawn_hold() {
        // During any hold, and with an `all` hold, every worker makes anything.
        for i in 0..12 {
            assert_eq!(role(i, 12, 2, false), Role::Any);
        }
        // After a `drawn` hold: one for what the title waits for, two for
        // the rest as well, the others end.
        assert_eq!(role(0, 12, 2, true), Role::Foreground);
        assert_eq!(role(1, 12, 2, true), Role::Any);
        assert_eq!(role(2, 12, 2, true), Role::Any);
        assert_eq!(role(3, 12, 2, true), Role::Leave);
        assert_eq!(role(11, 12, 2, true), Role::Leave);
        // A single worker makes anything; more asked than there are, all stay.
        assert_eq!(role(0, 1, 2, true), Role::Any);
        assert_eq!(role(1, 2, 5, true), Role::Any);
    }

    #[test]
    fn queue_makes_asked_then_first_lane_then_the_rest() {
        let mut queue = Queue::new();
        let [r1, f1, r2, f2, rc] = [
            pending("vertex", "r1"),
            pending("vertex", "f1"),
            pending("vertex", "r2"),
            pending("compute", "f2"),
            pending("compute", "rc"),
        ];
        assert_eq!(queue.push(&r1, QUEUED, false), Some(true));
        assert_eq!(queue.push(&f1, QUEUED, true), Some(true));
        assert_eq!(queue.push(&r2, QUEUED, false), Some(true));
        assert_eq!(queue.push(&f2, QUEUED, true), Some(true));
        assert_eq!(queue.push(&rc, QUEUED, false), Some(true));
        assert!(f1.first.load(Ordering::Relaxed) && f2.first.load(Ordering::Relaxed));
        assert!(!r1.first.load(Ordering::Relaxed) && !r2.first.load(Ordering::Relaxed));
        // Queued again changes nothing; asked for, it goes ahead of all.
        assert_eq!(queue.push(&r1, QUEUED, false), None);
        assert_eq!(queue.push(&r2, REQUESTED, false), Some(false));
        // A worker for the foreground takes no part of the rest; in each
        // lane the compute pipelines go first.
        assert_eq!(drained_lanes(&mut queue, false), named(&[("r2", false), ("f2", false), ("f1", false)]));
        assert_eq!(drained_lanes(&mut queue, true), named(&[("rc", true), ("r1", true)]));
        assert_eq!(r1.queue_state.load(Ordering::Relaxed), MAKING);
    }

    #[test]
    fn boost_targets_only_a_worker_making_a_pipeline_not_yet_made() {
        // No worker (queued, or a title thread makes it).
        assert_eq!(boost_target(0, false), None);
        assert_eq!(boost_target(1, false), Some(0));
        assert_eq!(boost_target(BOOSTABLE as u32, false), Some(BOOSTABLE - 1));
        // Made already: nothing to wait for.
        assert_eq!(boost_target(3, true), None);
        // Past the handles kept: left at its own priority.
        assert_eq!(boost_target(BOOSTABLE as u32 + 1, false), None);
        assert_eq!(boost_target(u32::MAX, false), None);
    }

    /// One worker's lock and mark ([`PRIORITY_LOCKS`], [`BOOSTED`]).
    fn priority_slot() -> (Mutex<()>, AtomicU8) {
        (Mutex::new(()), AtomicU8::new(BOOST_NONE))
    }

    /// Runs `f` on another thread while `lock` is held here: what it
    /// returned, or `None` if it waited for the lock (5 s).
    fn without_lock<T: Send>(lock: &Mutex<()>, f: impl FnOnce() -> T + Send) -> Option<T> {
        let held = lock.lock().unwrap();
        std::thread::scope(|s| {
            let (sent, got) = std::sync::mpsc::channel();
            s.spawn(move || {
                let _ = sent.send(f());
            });
            let got = got.recv_timeout(Duration::from_secs(5)).ok();
            drop(held);
            got
        })
    }

    #[test]
    fn boost_is_raised_once_and_only_the_worker_sets_itself_back() {
        let (lock, mark) = priority_slot();
        // Not raised, and at the priority it knows: the worker keeps it,
        // without taking its lock.
        assert_eq!(without_lock(&lock, || after_made(&lock, &mark, Some(false))), Some(Some(false)));
        let kept = without_lock(&lock, || set_own_priority(&lock, &mark, Some(false), false, |_| panic!("kept")));
        assert_eq!(kept, Some(Some(false)));
        // The first waiter raises it; later ones find it marked, and leave
        // it without taking the lock.
        let mut raises = 0;
        assert!(raise_marked(&lock, &mark, || true, || {
            raises += 1;
            true
        }));
        assert_eq!(raises, 1);
        let later = without_lock(&lock, || raise_marked(&lock, &mark, || true, || panic!("raised already")));
        assert_eq!(later, Some(false));
        // Raised: the worker does not set itself back over it...
        assert_eq!(set_own_priority(&lock, &mark, None, false, |_| panic!("raised by a waiter")), None);
        // ...until done with the pipeline: forgotten, so set again before
        // the next, and only once.
        assert_eq!(after_made(&lock, &mark, Some(false)), None);
        assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);
        assert_eq!(after_made(&lock, &mark, Some(false)), Some(false));
        let mut set = Vec::new();
        assert_eq!(set_own_priority(&lock, &mark, None, false, |normal| set.push(normal)), Some(false));
        assert_eq!(set, [false]);
        // A raise that fails (the thread is gone) leaves it unmarked.
        assert!(!raise_marked(&lock, &mark, || true, || false));
        assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);
    }

    /// Each place the worker's finishing can fall around a waiter's raise:
    /// the raise is made at most once (`raise` is `FnOnce`), never retried,
    /// and never left on a worker that no longer knows it is raised.
    #[test]
    fn a_raise_never_retries_or_outlasts_the_pipeline_it_was_for() {
        let id = worker_id(0);
        let still = |maker: &AtomicU32| boost_target(maker.load(Ordering::SeqCst), false) == Some(0);

        // Finished before the waiter took the lock: no raise, no mark.
        let (lock, mark) = priority_slot();
        let maker = AtomicU32::new(id);
        drop(Making::new(&maker, id));
        assert!(!raise_marked(&lock, &mark, || still(&maker), || panic!("no raise for a pipeline given up")));
        assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);

        // Finished between the waiter's mark and its look: the worker sees
        // the mark and waits for the lock; the look sees the pipeline given
        // up, so no raise, and the mark is taken back before the worker
        // gets the lock. The worker keeps the priority it knows.
        let (lock, mark) = priority_slot();
        let maker = AtomicU32::new(id);
        let (did, after) = std::thread::scope(|s| {
            let mut worker = None;
            let did = raise_marked(
                &lock,
                &mark,
                || {
                    assert_eq!(mark.load(Ordering::SeqCst), BOOST_CHECKING, "checking before the look");
                    assert!(lock.try_lock().is_err(), "looked at under the lock");
                    drop(Making::new(&maker, id));
                    worker = Some(s.spawn(|| after_made(&lock, &mark, Some(false))));
                    still(&maker)
                },
                || panic!("no raise for a pipeline given up"),
            );
            (did, worker.unwrap().join().unwrap())
        });
        assert_eq!((did, after), (false, Some(false)));
        assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);

        // Finished during the raise: the worker waits for the lock, then
        // clears the mark and forgets its priority, so it sets itself back
        // before its next pipeline. Raised once.
        let (lock, mark) = priority_slot();
        let maker = AtomicU32::new(id);
        let mut raises = 0;
        let (did, after) = std::thread::scope(|s| {
            let mut worker = None;
            let did = raise_marked(&lock, &mark, || still(&maker), || {
                raises += 1;
                drop(Making::new(&maker, id));
                worker = Some(s.spawn(|| after_made(&lock, &mark, Some(false))));
                true
            });
            (did, worker.unwrap().join().unwrap())
        });
        assert_eq!((did, after, raises), (true, None, 1));
        assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);

        // The worker setting itself below normal for a pipeline while a
        // waiter raises it for that pipeline: whichever takes the lock
        // first, it ends raised and marked.
        for worker_first in [true, false] {
            let (lock, mark) = priority_slot();
            let normal = AtomicBool::new(true);
            let set = |n: bool| normal.store(n, Ordering::SeqCst);
            let raise = || {
                normal.store(true, Ordering::SeqCst);
                true
            };
            let raised = if worker_first {
                let raised = set_own_priority(&lock, &mark, None, false, set);
                assert!(raise_marked(&lock, &mark, || true, raise));
                raised
            } else {
                assert!(raise_marked(&lock, &mark, || true, raise));
                set_own_priority(&lock, &mark, None, false, set)
            };
            assert!(
                normal.load(Ordering::SeqCst) && mark.load(Ordering::SeqCst) == BOOST_RAISED,
                "worker_first={worker_first}"
            );
            // Set back after that pipeline.
            assert_eq!(after_made(&lock, &mark, raised), None);
            assert_eq!(set_own_priority(&lock, &mark, None, false, set), Some(false));
            assert!(!normal.load(Ordering::SeqCst));
        }
    }

    /// A stale waiter provisionally checking a finished pipeline must not make
    /// a concurrent live waiter (or `boost_on_pop`) skip raising the worker for
    /// its new pipeline on the lock-free fast path.
    #[test]
    fn a_stale_waiter_checking_does_not_skip_a_live_waiter() {
        let (lock, mark) = priority_slot();
        let raises = AtomicU64::new(0);
        let (in_check_tx, in_check_rx) = std::sync::mpsc::channel();
        let (live_entered_tx, live_entered_rx) = std::sync::mpsc::channel();
        let (live_done_tx, live_done_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (stale_did, live_did) = std::thread::scope(|s| {
            let (lock, mark, raises) = (&lock, &mark, &raises);
            let stale = s.spawn(move || {
                raise_marked(
                    lock,
                    mark,
                    || {
                        in_check_tx.send(()).unwrap();
                        let _ = release_rx.recv_timeout(Duration::from_secs(5));
                        false
                    },
                    || panic!("stale waiter must not raise"),
                )
            });
            in_check_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(mark.load(Ordering::SeqCst), BOOST_CHECKING);
            let live = s.spawn(move || {
                live_entered_tx.send(()).unwrap();
                let did = raise_marked(
                    lock,
                    mark,
                    || true,
                    || {
                        raises.fetch_add(1, Ordering::SeqCst);
                        true
                    },
                );
                let _ = live_done_tx.send(did);
                did
            });
            live_entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            // While `stale` holds `lock` with `mark == BOOST_CHECKING`, `live` must wait on
            // `lock` rather than returning `false` on the lock-free fast path.
            assert_eq!(
                live_done_rx.recv_timeout(Duration::from_millis(30)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout),
                "live waiter returned early while stale waiter held BOOST_CHECKING"
            );
            release_tx.send(()).unwrap();
            let live_did = live_done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(live.join().unwrap(), live_did);
            (stale.join().unwrap(), live_did)
        });
        assert!(!stale_did);
        assert!(live_did, "live waiter must raise once stale waiter rolls back");
        assert_eq!(raises.load(Ordering::SeqCst), 1);
    }

    /// A worker making pipelines one after another against a waiter that
    /// raises it all the time: while it makes one, it is marked or at the
    /// priority it knows (a raise it does not know of would be kept for
    /// good); and once nothing raises it, it is back below normal.
    #[test]
    fn raises_and_set_backs_on_one_worker_never_leave_it_raised() {
        let (lock, mark) = priority_slot();
        let maker = AtomicU32::new(0);
        let normal = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        let raises = AtomicU64::new(0);
        let started = std::sync::Barrier::new(2);
        let id = worker_id(0);
        let raised = std::thread::scope(|s| {
            let waiter = s.spawn(|| {
                started.wait();
                while !stop.load(Ordering::SeqCst) {
                    let target = || boost_target(maker.load(Ordering::SeqCst), false);
                    if target() == Some(0)
                        && raise_marked(&lock, &mark, || target() == Some(0), || {
                            normal.store(true, Ordering::SeqCst);
                            true
                        })
                    {
                        raises.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
            started.wait();
            let mut raised = None;
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut iter = 0u32;
            while iter < 20_000 || (raises.load(Ordering::Relaxed) == 0 && Instant::now() < deadline) {
                maker.store(id, Ordering::Release);
                raised = set_own_priority(&lock, &mark, raised, false, |n| normal.store(n, Ordering::SeqCst));
                {
                    let _making = Making::new(&maker, id);
                    if iter >= 20_000 && raises.load(Ordering::Relaxed) == 0 {
                        std::thread::yield_now();
                    }
                    let _held = lock.lock().unwrap();
                    assert!(
                        mark.load(Ordering::SeqCst) == BOOST_RAISED || raised == Some(normal.load(Ordering::SeqCst)),
                        "raised without the worker knowing it"
                    );
                }
                raised = after_made(&lock, &mark, raised);
                iter += 1;
            }
            stop.store(true, Ordering::SeqCst);
            waiter.join().unwrap();
            assert!(raises.load(Ordering::Relaxed) > 0, "the waiter raised it at least once");
            raised
        });
        assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE, "no mark outlasts the last pipeline");
        set_own_priority(&lock, &mark, raised, false, |n| normal.store(n, Ordering::SeqCst));
        assert!(!normal.load(Ordering::SeqCst), "back below normal");
    }

    /// A waiter that looked at the maker of the pipeline it waits for, but
    /// takes the worker's lock only after that worker finished it or gave
    /// it up to another: it leaves the worker as it is.
    #[test]
    fn a_waiter_leaves_a_worker_that_finished_or_gave_up_its_pipeline() {
        let locks = [const { Mutex::new(()) }; 4];
        let marks = [const { AtomicU8::new(BOOST_NONE) }; 4];
        for switched in [false, true] {
            let p = pending("pixel", "awaited");
            p.maker.store(worker_id(2), Ordering::Release);
            let raised = Mutex::new(Vec::new());
            let did = std::thread::scope(|s| {
                let held = locks[2].lock().unwrap();
                let waiter = s.spawn(|| {
                    boost_maker_in(&p, &locks, &marks, |i| {
                        raised.lock().unwrap().push(i);
                        true
                    })
                });
                // Time for the waiter to look and wait for the lock; one that
                // looks later finds the same and leaves worker 2 as well.
                std::thread::sleep(Duration::from_millis(20));
                if switched {
                    // Released unasked, asked for and taken by worker 3
                    // before worker 2's guard drops.
                    let _making = Making::new(&p.maker, worker_id(2));
                    p.maker.store(worker_id(3), Ordering::Release);
                } else {
                    let _ = p.made.set(None);
                    drop(Making::new(&p.maker, worker_id(2)));
                }
                drop(held);
                waiter.join().unwrap()
            });
            let raised = raised.into_inner().unwrap();
            assert_eq!(marks[2].load(Ordering::SeqCst), BOOST_NONE, "switched={switched}: worker 2 not raised");
            // A waiter that looked after the switch raises worker 3, which makes `p` now.
            assert!(raised.iter().all(|&i| switched && i == 3), "switched={switched}: {raised:?}");
            assert_eq!(did, !raised.is_empty());
            assert_eq!(p.maker.load(Ordering::Acquire), if switched { worker_id(3) } else { 0 });
            marks.iter().for_each(|m| m.store(BOOST_NONE, Ordering::SeqCst));
        }
        // Made before the first look: nothing to raise.
        let p = pending("pixel", "made");
        p.maker.store(worker_id(1), Ordering::Release);
        let _ = p.made.set(None);
        assert!(!boost_maker_in(&p, &locks, &marks, |_| panic!("made already")));
        // Past the slots: never raised.
        let past = pending("pixel", "past the slots");
        past.maker.store(worker_id(9), Ordering::Release);
        assert!(!boost_maker_in(&past, &locks, &marks, |_| panic!("no slot, no raise")));
    }

    /// A pipeline a draw asked for while it was still queued: a thread that
    /// waited for it from then (`wait_budgeted`, [`until_made`]) found no
    /// maker to raise, and might not wake again before it is made. The
    /// worker that takes it raises itself, once; the waiter then leaves it.
    #[test]
    fn a_worker_raises_itself_for_a_pipeline_asked_for_before_it_took_it() {
        let locks = [const { Mutex::new(()) }; 4];
        let boosted = [const { AtomicU8::new(BOOST_NONE) }; 4];
        let mut queue = Queue::new();
        let [asked, unasked] = [pending("pixel", "asked"), pending("vertex", "unasked")];
        // As `ready` does: the ask is marked, then the pipeline queued.
        asked.asked.store(7, Ordering::Relaxed);
        assert_eq!(queue.push(&unasked, QUEUED, false), Some(true));
        assert_eq!(queue.push(&asked, REQUESTED, false), Some(true));
        // A waiter now finds no maker.
        assert_eq!(boost_target(asked.maker.load(Ordering::Acquire), false), None);

        let first = queue.pop(true, 2).unwrap().0;
        assert!(Arc::ptr_eq(&first, &asked));
        let mut raises = 0;
        assert!(
            boost_on_pop(&locks[2], &boosted[2], &first, || {
                raises += 1;
                true
            }),
            "raised at the pop"
        );
        assert_eq!(raises, 1);
        assert_eq!(boosted[2].load(Ordering::SeqCst), BOOST_RAISED);
        // The waiter's next look finds it raised already, and leaves it.
        assert_eq!(boost_target(first.maker.load(Ordering::Acquire), false), Some(2));
        assert!(!boost_maker_in(&first, &locks, &boosted, |_| panic!("raised already")));
        // Set back after it, as after a waiter's raise.
        assert_eq!(after_made(&locks[2], &boosted[2], Some(false)), None);
        assert_eq!(boosted[2].load(Ordering::SeqCst), BOOST_NONE);

        // One nothing asked for keeps the worker where it is.
        let second = queue.pop(true, 1).unwrap().0;
        assert!(Arc::ptr_eq(&second, &unasked));
        assert!(!boost_on_pop(&locks[1], &boosted[1], &second, || panic!("not asked for")));
        assert_eq!(boosted[1].load(Ordering::SeqCst), BOOST_NONE);
    }

    /// The warm manifest passes a pipeline over for its blob (`warming`
    /// decided while nothing had asked for it); a draw that asks before it is
    /// released makes the release refuse, and the pipeline is made, not left
    /// unmade for the draw waiting for it.
    #[test]
    fn a_pipeline_the_manifest_passes_over_is_made_if_a_draw_asks_meanwhile() {
        let p = pending("pixel", "warm");
        let warming = p.needs_blob_only(false);
        assert!(warming);
        let skip = super::super::manifest::warm_decision(super::super::manifest::Mode::On, warming, true, true)
            == super::super::manifest::Warm::Skip;
        assert!(skip);
        // A draw asks after the decision ([`ready`]).
        p.asked.store(3, Ordering::Relaxed);
        let made = warm_or_make(
            skip,
            || panic!("passed over undescribed"),
            || p.release_if_unasked(false),
            || Some("host pipeline"),
        );
        assert_eq!(made, Some(Some("host pipeline")));
        assert!(!p.warmed.load(Ordering::Relaxed), "not released");

        // Nothing asked: released, nothing made.
        let q = pending("pixel", "warm unasked");
        let made = warm_or_make(true, || panic!("undescribed"), || q.release_if_unasked(false), || -> Option<&str> {
            panic!("not made")
        });
        assert_eq!(made, None);
        assert!(q.warmed.load(Ordering::Relaxed));
        assert_eq!(q.queue_state.load(Ordering::Relaxed), NOT_QUEUED);

        // Passed over for its blob on disk without the manifest: the same.
        let r = pending("pixel", "on disk");
        let made = warm_or_make(
            false,
            || {
                r.asked.store(4, Ordering::Relaxed);
                (None, true)
            },
            || r.release_if_unasked(false),
            || Some("host pipeline"),
        );
        assert_eq!(made, Some(Some("host pipeline")));
        // Made or refused without being passed over: as described.
        assert_eq!(warm_or_make(false, || (Some(1), false), || panic!("no release"), || panic!("no remake")), Some(Some(1)));
        assert_eq!(warm_or_make(false, || (None::<u8>, false), || panic!("no release"), || panic!("no remake")), Some(None));
    }

    /// A pipeline passed over counts as passed over (and as skipped by the
    /// manifest, if it was) only once released: refused because a draw asked
    /// meanwhile, it is made after all and counted by neither.
    #[test]
    fn a_pipeline_passed_over_is_counted_only_once_released() {
        for (skip, released, expected) in [
            (true, true, (true, true)),
            (false, true, (true, false)),
            (true, false, (false, false)),
            (false, false, (false, false)),
        ] {
            assert_eq!(passed_over_counted(skip, released), expected, "skip={skip} released={released}");
        }
        // Refused, then made: `warm_or_make` returns what it made, so
        // `Pending::make` never reaches the count.
        let p = pending("pixel", "refused then made");
        p.asked.store(1, Ordering::Relaxed);
        assert_eq!(warm_or_make(true, || panic!("undescribed"), || p.release_if_unasked(false), || Some(1)), Some(Some(1)));
    }

    /// One kept resident (the world's load, `CLANCY_KEEP_WORLD_LOAD`, or any
    /// other reason) is not made only for its blob, so the manifest never
    /// passes it over unless the commit guard clears retention.
    #[test]
    fn a_kept_pipeline_is_never_passed_over_by_the_manifest() {
        use super::super::manifest::{Mode, Warm, warm_decision};
        let p = pending("pixel", "world load");
        p.world.store(true, Ordering::Relaxed);
        let kept = kept_under_commit_guard(p.world.load(Ordering::Relaxed), false);
        assert!(!p.needs_blob_only(kept));
        for mode in [Mode::Off, Mode::On, Mode::Verify] {
            assert_eq!(warm_decision(mode, p.needs_blob_only(kept), true, true), Warm::Normal, "{mode:?}");
        }
        let under_pressure = kept_under_commit_guard(p.world.load(Ordering::Relaxed), true);
        assert!(p.needs_blob_only(under_pressure));
        assert_eq!(warm_decision(Mode::On, p.needs_blob_only(under_pressure), true, true), Warm::Skip);
    }

    #[test]
    fn a_popped_pipeline_names_its_worker_until_it_is_done() {
        let mut queue = Queue::new();
        let [v, c] = [pending("vertex", "v"), pending("compute", "c")];
        for p in [&v, &c] {
            assert_eq!(queue.push(p, QUEUED, false), Some(true));
        }
        assert_eq!(v.maker.load(Ordering::Acquire), 0);
        let first = queue.pop(true, 3).unwrap().0;
        assert!(Arc::ptr_eq(&first, &c));
        assert_eq!(c.maker.load(Ordering::Acquire), 4);
        assert_eq!(boost_target(c.maker.load(Ordering::Acquire), false), Some(3));
        {
            let _making = Making::new(&c.maker, worker_id(3));
        }
        assert_eq!(c.maker.load(Ordering::Acquire), 0);
        // Cleared on a panic out of `make` too.
        let second = queue.pop(true, 0).unwrap().0;
        assert_eq!(second.maker.load(Ordering::Acquire), worker_id(0));
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _making = Making::new(&second.maker, worker_id(0));
            panic!("make failed");
        }));
        assert!(unwound.is_err());
        assert_eq!(v.maker.load(Ordering::Acquire), 0);
    }

    /// A worker that released its pipeline unasked ([`Pending::release_if_unasked`])
    /// can see it asked for, queued and taken by another worker before its
    /// own guard drops: the guard leaves the new worker's id, so a thread
    /// waiting for the pipeline raises the worker that makes it.
    #[test]
    fn a_departing_worker_clears_only_its_own_maker() {
        let mut queue = Queue::new();
        let p = pending("pixel", "released and taken again");
        assert_eq!(queue.push(&p, QUEUED, false), Some(true));
        let taken = queue.pop(true, 2).unwrap().0;
        {
            let _making = Making::new(&taken.maker, worker_id(2));
            assert!(taken.release_if_unasked(false));
            taken.asked.store(5, Ordering::Relaxed);
            assert_eq!(queue.push(&taken, REQUESTED, false), Some(true));
            let again = queue.pop(true, 5).unwrap().0;
            assert!(Arc::ptr_eq(&again, &taken));
        }
        assert_eq!(taken.maker.load(Ordering::Acquire), worker_id(5), "the successor's id is kept");
        assert_eq!(boost_target(taken.maker.load(Ordering::Acquire), false), Some(5));
        // The successor's own guard clears it.
        drop(Making::new(&taken.maker, worker_id(5)));
        assert_eq!(taken.maker.load(Ordering::Acquire), 0);
    }
}

#[cfg(test)]
mod leave_out_tests {
    use super::parse_leave_out;

    #[test]
    fn parses_prefixed_and_unprefixed_hashes_case_insensitively() {
        let (hashes, invalid) = parse_leave_out(Some(
            " 0xC10E7D95D8266D2A, 0X43FC2AF1F70920F1, c10e7d95d8266d2a, ",
        ));
        assert_eq!(hashes, [
            "c10e7d95d8266d2a",
            "43fc2af1f70920f1",
        ]);
        assert!(invalid.is_empty());
    }

    #[test]
    fn reports_non_hash_tokens_and_ignores_empty_entries() {
        let (hashes, invalid) = parse_leave_out(Some(" , all,not-a-hash,0x,1234, "));
        assert!(hashes.is_empty());
        assert_eq!(invalid, ["all", "not-a-hash", "0x", "1234"]);
        assert_eq!(parse_leave_out(None), (Vec::new(), Vec::new()));
        assert_eq!(parse_leave_out(Some(" , ")), (Vec::new(), Vec::new()));
    }
}
