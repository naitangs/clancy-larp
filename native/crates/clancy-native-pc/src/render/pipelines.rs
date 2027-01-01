//! The engine's pipelines as pipelines of the card.
//!
//! [`Pipelines::get`] answers at once: what to set for a draw (the plan, the root signature) follows from the programs' binding data and
//! takes microseconds. The driver's own compile takes milliseconds to seconds, so the pipeline state comes later, from a thread of ours;
//! the recorder asks [`Made::state`] and leaves the draw out, or waits, while there is none. What a draw wants is made before what is only
//! made ahead ([`Pipelines::prepare`]), also when it was asked for ahead first.
//!
//! The driver has a third of a megabyte and more for each state, so not all that was ever drawn with can stay: when there are too many
//! ([`KEPT`]), those nobody wanted for longest go ([`Pipelines::turn`]). The [`Made`] stays, and its state is made again when a draw wants it.
//!
//! The same description gives the same [`Made`], and pipelines with equal root signatures or plans share one object of each: a recorder
//! that compares pointers knows what it need not set again.
//!
//! What differs from the engine's description, and why:
//!
//! * A **quad** pipeline draws a part of each four pixels, which the engine says with a sample mask where one sample is a pixel. Here every
//!   sample is a pixel's only one, so the mask is all ones and the pixel program leaves the pixels out itself: the pack's form for that,
//!   or [`QUAD_MASK_SHADER`] where the pipeline has no pixel program.
//! * A **rectangle** list is three corners a rectangle, which D3D12 has no topology for ([`Rectangles`]).
//! * **Joined pairs** of a mesh and a pixel program ([`super::joined`]), and formats the card does not have ([`super::formats`]).
//! * **Blending into whole numbers** ([`blend`]).
//!
//! What the driver's compiler made of a pipeline is kept on disk ([`super::compiled`]) and given back to it the next time.
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, OpenThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_BELOW_NORMAL, THREAD_SET_LIMITED_INFORMATION};
use windows::core::{Interface, PCSTR};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

use super::bindings::Bindings;
use super::broken::Broken;
use super::card::{self, Radeon};
use super::compiled::{self, Compiled, NAMELESS, Name};
use super::desc::{Graphics, Input, Pipeline, Stage, TOPOLOGY_QUADS, TOPOLOGY_RECTANGLES};
use super::finished::Finished;
use super::formats::{Formats, depth_bias, plain};
use super::pack::{Code, Pack};
use super::plan::{Plan, Source};
use super::slow::{self, On};
use super::{by_depth, joined, rectangles, rootsig, sampler_places, values};

/// shaders/quad_mask.hlsl, as its header says how.
pub const QUAD_MASK_SHADER: &[u8] = include_bytes!("../../shaders/quad_mask.dxil");

/// What [`QUAD_MASK_SHADER`] reads: the mask and a nought.
static QUAD_MASK_BINDINGS: LazyLock<Bindings> = LazyLock::new(|| Bindings {
    stage: Stage::Pixel,
    words: vec![(0, Source::QuadMask), (1, Source::Zero)],
    static_samplers: Vec::new(),
    root_cbvs: Vec::new(),
    root_srvs: Vec::new(),
    root_uavs: Vec::new(),
    system: false,
    cbvs: Vec::new(),
    raw_srvs: Vec::new(),
    structures: Vec::new(),
    srvs: Vec::new(),
    bundle: 0,
    uavs: Vec::new(),
    samplers: Vec::new(),
    halves: Vec::new(),
    slot_entries: Vec::new(),
});

/// How a pipeline draws a list of rectangles (three corners each, the fourth follows from them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rectangles {
    /// It draws none.
    No,
    /// A geometry stage makes two triangles of each: draw the engine's vertices as a triangle list.
    GeometryStage,
    /// The vertex program works out six corners from the vertex number: draw twice the engine's vertices as a triangle list. No program of
    /// the pack does so today: it has the engine's own form of all of them, the five known as written over to expand included.
    Itself,
}

/// A pipeline: what to set for it, and its state as soon as that is made.
pub struct Made {
    /// What to set. Equal ones of one root signature are one object.
    pub plan: Arc<Plan>,
    /// None only where [`Self::failed`] says why. Equal ones are one object. Every one opens both descriptor heaps to the programs, so a
    /// list has to have both set (`SetDescriptorHeaps`) before it sets a signature.
    pub signature: Option<ID3D12RootSignature>,
    pub rectangles: Rectangles,
    /// The state, in a box of its own. Null: there is none (yet, or any more).
    state: AtomicPtr<State>,
    /// Why there is none and never will be.
    failed: OnceLock<String>,
    /// For [`Self::wait`]: whether there is the one or the other. Whoever takes the state away holds this meanwhile.
    done: Mutex<bool>,
    told: Condvar,
    /// How urgently it was asked for: [`NOT_ASKED`], [`AHEAD`] or [`NOW`]; [`BEGUN`] from the time on that a thread makes it.
    asked: AtomicU8,
    /// What its state is made of. None: there will be none.
    recipe: Option<Recipe>,
    /// By what its description says ([`super::ahead::name_of`]).
    name: Name,
    /// The last turn ([`Pipelines::turn`]) in which a draw wanted it. 0: none did.
    last: AtomicU32,
    /// Since when a thread makes it, by [`clock`]. 0: none does.
    since: AtomicU64,
    /// How often the driver refused it so far, and when it may be asked again, by [`clock`] ([`AGAIN`]).
    tries: AtomicU8,
    again: AtomicU64,
    /// What the card notes when a list goes on with it ([`super::stood`]).
    marked: OnceLock<u32>,
}

thread_local! {
    /// The one this thread sets in a list just now. Null: none.
    static BEING_SET: Cell<*const Made> = const { Cell::new(std::ptr::null()) };
}

/// A pipeline that a thread was setting in a list when it crashed. NVIDIA's driver has been seen to crash there, with one that other lists had had before:
/// what it had not finished by then, and why, is not known. Which pipeline it was, and how long after it was first used, may tell.
pub(crate) struct BeingSet(*const Made);

// SAFETY: only read, and only while the thread that sets it stands still in its crash ([`BeingSet::words`]).
unsafe impl Send for BeingSet {}

impl BeingSet {
    /// # Safety
    /// The thread that [`being_set`] was asked on has not gone on since.
    pub(crate) unsafe fn words(&self) -> String {
        // SAFETY: whoever sets it holds it until that is over, and it is not over.
        let made = unsafe { &*self.0 };
        let first = match made.there().and_then(|s| s.used.get()) {
            Some(since) => format!("first set {:.3} s ago", since.elapsed().as_secs_f64()),
            None => "never set before".into(),
        };
        format!("{} ({:032x}), {first}", made.past(), made.name)
    }
}

/// The pipeline this thread is setting in a list, if it is at that.
pub(crate) fn being_set() -> Option<BeingSet> {
    let made = BEING_SET.get();
    (!made.is_null()).then_some(BeingSet(made))
}

/// A pipeline state, and whether some list had it set before ([`Made::set`]).
struct State {
    state: ID3D12PipelineState,
    /// Since when.
    used: OnceLock<Instant>,
    born: Instant,
    /// How often lists had it set, while somebody wants to know ([`slow::begins`]).
    sets: AtomicU32,
}

const NOT_ASKED: u8 = 0;
const AHEAD: u8 = 1;
const NOW: u8 = 2;
const BEGUN: u8 = 3;
/// What the driver is at for longer than this no draw waits for any more: every frame would, for as long as draws wait.
const STUCK: Duration = Duration::from_secs(30);
/// What the driver refuses after more than this is not tried again. (It takes a few seconds at most; one that took minutes took all of the PC's memory.)
const TOO_LONG: Duration = Duration::from_secs(60);

fn too_long() -> Duration {
    #[cfg(test)]
    if tests::AT_ONCE.get() {
        return Duration::ZERO;
    }
    TOO_LONG
}

/// So long after a refusal that may pass (the PC was out of memory for a moment, say) the driver is asked again, the second time after the second of
/// these, and so on. After the last the pipeline has failed for good. What such a pipeline draws is missing meanwhile: a skin is black.
const AGAIN: [Duration; 5] = [Duration::from_millis(250), Duration::from_secs(1), Duration::from_secs(4), Duration::from_secs(15), Duration::from_secs(60)];

/// Whether the driver may take what it refused with these words another time. (What is wrong with the description, E_INVALIDARG, stays wrong.)
fn may_pass(why: &str) -> bool {
    why.contains("the card refuses it") && !why.contains("0x80070057")
}

/// A test's: pipelines with this program are refused so many times first (`CLANCY_NATIVE_PIPELINE_REFUSED=<hash>:<times>`).
static REFUSED: Mutex<Option<(u64, u8)>> = Mutex::new(None);

fn refused_for_a_test(programs: &Programs, tries: u8) -> bool {
    static ASKED: OnceLock<()> = OnceLock::new();
    ASKED.get_or_init(|| {
        if let Ok(said) = std::env::var("CLANCY_NATIVE_PIPELINE_REFUSED") {
            let of = said.trim().split_once(':').and_then(|(hash, times)| Some((u64::from_str_radix(hash, 16).ok()?, times.parse().ok()?)));
            *lock(&REFUSED) = of;
        }
    });
    let of = *lock(&REFUSED);
    of.is_some_and(|(hash, times)| tries < times && (programs.first.hash == hash || matches!(&programs.pixel, Pixel::Of(p) if p.hash == hash)))
}

/// Milliseconds, and never few.
fn clock() -> u64 {
    static BEGAN: OnceLock<Instant> = OnceLock::new();
    BEGAN.get_or_init(Instant::now).elapsed().as_millis() as u64 + 3_600_000
}

/// So many states stay at the most, but for those wanted lately. (In the game the driver has 0.3 MB for each. A long trip through all of the map's
/// kinds of places draws with some 4,500, one place with 1,500.)
pub(crate) const KEPT: usize = 4096;
/// No state is taken away, however many there are ([`all_stay`]).
static ALL_STAY: AtomicBool = AtomicBool::new(false);

/// Whether states nobody wants any more stay. Counts at once; one that went is made again when it is wanted.
pub(crate) fn all_stay(on: bool) {
    ALL_STAY.store(on, Ordering::Relaxed);
}

/// Whether eviction of idle pipeline states is currently disabled.
pub(crate) fn all_stay_on() -> bool {
    ALL_STAY.load(Ordering::Relaxed)
}

/// Whoever waits for a pipeline this long sees it.
const LONG: Duration = Duration::from_millis(20);
/// How many of those are told of.
const TOLD: u64 = 64;

/// How many states stay on a PC with so many bytes of memory. What is there already nobody waits for: made during play one takes 2 ms, but now and then
/// 90, when Windows is putting its file of them in order ([`super::finished`]).
/// (Players with 16 GB drew with up to 7,000 in all and stood still for 1 to 12 s of a session for those that had no room; 2,300 more of them take 0.4 GB.)
pub(crate) fn kept_with(memory: u64) -> usize {
    match memory >> 30 {
        0..14 => KEPT,
        14..44 => 2 * KEPT,
        _ => 4 * KEPT,
    }
}

/// As many as stay on this one (`CLANCY_NATIVE_PIPELINES_KEPT`: so many instead).
pub(crate) fn kept_here() -> usize {
    let told = std::env::var("CLANCY_NATIVE_PIPELINES_KEPT").ok().and_then(|n| n.trim().parse().ok());
    if let Some(told) = told.filter(|n: &usize| (256..=65536).contains(n)) {
        return told;
    }
    // SAFETY: a plain question; the structure says how large it is.
    let memory = unsafe {
        let mut all: MEMORYSTATUSEX = std::mem::zeroed();
        all.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut all) == 0 { 0 } else { all.ullTotalPhys }
    };
    kept_with(memory)
}
/// So many turns a state stays at least after a draw wanted it.
pub(crate) const STAYS: u32 = 60;

impl Made {
    /// The pipeline state, once it is made. It stays for [`STAYS`] turns after a draw wanted it ([`Pipelines::want`]).
    pub fn state(&self) -> Option<&ID3D12PipelineState> {
        Some(&self.there()?.state)
    }

    fn there(&self) -> Option<&State> {
        // SAFETY: a box of [`Self::finish`]'s, or null. Who takes it away lets nobody have it who may still use it ([`Pipelines::turn`]).
        let now = || unsafe { self.state.load(Ordering::SeqCst).as_ref() };
        // ([`Self::take`] may have it for a moment only, and put it back because a draw wanted it. What finds none then would be left out, or
        // be drawn with the pipeline before. So it looks again when that is over.)
        now().or_else(|| {
            let _whole = lock(&self.done);
            now()
        })
    }

    /// Sets the pipeline state in `list`. False: there is none (yet).
    ///
    /// Lists recorded side by side should set it this way, and begin without one (`Reset` with none): the first of them goes alone. Two
    /// threads that set the same new state at the same moment have brought NVIDIA's driver down; it seems to finish a state when it is
    /// first set, and not to guard that.
    pub fn set(&self, list: &ID3D12GraphicsCommandList) -> bool {
        let Some(State { state, used, sets, .. }) = self.there() else { return false };
        let began = slow::begins();
        // SAFETY: a live list. (It does not hold on to the state: that stays until the card is through with every list that may have it.)
        let set = || unsafe { list.SetPipelineState(state) };
        let mut first = false;
        self.while_set(|| {
            used.get_or_init(|| {
                first = true;
                set();
                Instant::now()
            });
            if !first {
                set();
            }
        });
        if began.is_some() {
            slow::is_over(began, || format!("to set {}", self.past()));
            sets.fetch_add(1, Ordering::Relaxed);
        }
        true
    }

    /// Does `f`, and meanwhile [`being_set`] knows that this thread sets this one.
    fn while_set(&self, f: impl FnOnce()) {
        BEING_SET.set(self);
        f();
        BEING_SET.set(std::ptr::null());
    }

    /// The number the card notes when a list goes on with it; `open` is about to.
    #[inline]
    pub(super) fn marked(&self, open: &super::recorder::Open) -> u32 {
        *self.marked.get_or_init(|| super::stood::number(open, || self.recipe.as_ref().map(|r| r.programs.to_string()).unwrap_or_default()))
    }

    /// The programs, and what became of the state so far.
    pub(super) fn past(&self) -> String {
        let programs = self.recipe.as_ref().map(|r| r.programs.to_string()).unwrap_or_default();
        match self.there() {
            Some(s) => format!("{programs}, made {:.1} s ago and set {} times since", s.born.elapsed().as_secs_f64(), s.sets.load(Ordering::Relaxed)),
            None => format!("{programs}, which is gone"),
        }
    }

    /// Why there is no pipeline state and never will be.
    pub fn failed(&self) -> Option<&str> {
        self.failed.get().map(String::as_str)
    }

    /// [`Self::state`], after waiting for it up to `most`. None when it failed or takes longer.
    pub fn wait(&self, most: Duration) -> Option<&ID3D12PipelineState> {
        let done = lock(&self.done);
        drop(self.told.wait_timeout_while(done, most, |done| !*done));
        self.state()
    }

    /// For whoever began to make it.
    fn finish(&self, result: Result<ID3D12PipelineState, String>) {
        let mut done = lock(&self.done);
        self.since.store(0, Ordering::Release);
        match result {
            Ok(state) => {
                let state = State { state, used: OnceLock::new(), born: Instant::now(), sets: AtomicU32::new(0) };
                self.state.store(Box::into_raw(Box::new(state)), Ordering::SeqCst);
            }
            Err(why) => drop(self.failed.set(why)),
        }
        *done = true;
        self.told.notify_all();
    }

    /// For whoever began to make it: the driver refused it, and is asked again later. Nobody waits for that. `false`: it was asked often enough.
    fn put_off(&self) -> bool {
        let mut done = lock(&self.done);
        let Some(after) = AGAIN.get(usize::from(self.tries.fetch_add(1, Ordering::AcqRel))) else { return false };
        self.since.store(0, Ordering::Release);
        self.again.store(clock() + after.as_millis() as u64, Ordering::Release);
        self.asked.store(NOT_ASKED, Ordering::Release);
        *done = true;
        self.told.notify_all();
        true
    }

    /// For one thread alone: whether it is to make it now. (It stands in two queues when it was asked for ahead of its time first.)
    fn begin(&self) -> bool {
        let begins = self.asked.fetch_update(Ordering::AcqRel, Ordering::Acquire, |a| matches!(a, AHEAD | NOW).then_some(BEGUN)).is_ok();
        if begins {
            self.since.store(clock(), Ordering::Release);
        }
        begins
    }

    /// The driver has been at it for so long that it may never be done with it. Then what it is.
    pub(super) fn stuck(&self) -> Option<String> {
        let since = self.since.load(Ordering::Acquire);
        let stuck = since != 0 && clock().saturating_sub(since) > STUCK.as_millis() as u64;
        stuck.then(|| self.recipe.as_ref().map(|r| r.programs.to_string()).unwrap_or_default())
    }

    /// A draw will use the state, if there is one: from here on it stays for [`STAYS`] turns. (A draw writes here first and looks for the state
    /// then; [`Self::take`] takes the state first and looks here then. So one of them sees the other.)
    fn want(&self, turn: u32) -> bool {
        if self.last.load(Ordering::Relaxed) != turn {
            self.last.swap(turn, Ordering::SeqCst);
        }
        self.there().is_some()
    }

    /// Takes the state away, unless a draw wanted it after turn `until`. It can be asked for again then.
    fn take(&self, until: u32) -> Option<Box<State>> {
        meanwhile(0);
        // (A draw that finds none meanwhile comes to this lock too, in [`Shared::ask`].)
        let mut done = lock(&self.done);
        let state = self.state.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if state.is_null() {
            return None;
        }
        meanwhile(2);
        if self.last.load(Ordering::SeqCst) > until {
            self.state.store(state, Ordering::SeqCst);
            return None;
        }
        meanwhile(1);
        *done = false;
        self.asked.store(NOT_ASKED, Ordering::Release);
        // SAFETY: a box of [`Self::finish`]'s, and nobody else took it.
        Some(unsafe { Box::from_raw(state) })
    }

    /// A pipeline there will be no state of.
    fn refused(why: String, name: Name) -> Self {
        let made = Self::new(Arc::new(Plan { slot_entries: Vec::new(), slot_ranges: Vec::new(), system: None, stages: Vec::new(), dwords: 0, inputs: false }), None, Rectangles::No, None, name);
        made.finish(Err(why));
        made
    }

    fn new(plan: Arc<Plan>, signature: Option<ID3D12RootSignature>, rectangles: Rectangles, recipe: Option<Recipe>, name: Name) -> Self {
        Self {
            plan,
            signature,
            rectangles,
            state: AtomicPtr::default(),
            failed: OnceLock::new(),
            done: Mutex::new(false),
            told: Condvar::new(),
            asked: AtomicU8::new(NOT_ASKED),
            recipe,
            name,
            last: AtomicU32::new(0),
            since: AtomicU64::new(0),
            tries: AtomicU8::new(0),
            again: AtomicU64::new(0),
            marked: OnceLock::new(),
        }
    }
}

/// Where a test does what another thread may do just then.
#[inline]
fn meanwhile(_place: usize) {
    #[cfg(test)]
    tests::MEANWHILE.with_borrow_mut(|m| m[_place].take()).into_iter().for_each(|f| f());
}

/// How far the pipelines asked for are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    /// Of those made, the ones the driver had only to be given back, and the time those took.
    pub from_disk: u64,
    pub from_disk_milliseconds: f64,
    pub made: u64,
    pub failed: u64,
    /// Asked for and not made yet.
    pub waiting: u64,
    /// What the threads spent on them, all together and for the slowest one.
    pub milliseconds: f64,
    pub longest_milliseconds: f64,
    /// States taken away again because nobody wanted them for long.
    pub gone: u64,
    /// Those a draw came to wait for while they were made ahead.
    pub raised: u64,
    pub signatures: usize,
    pub plans: usize,
}

/// The pipelines of one device.
pub struct Pipelines {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    /// So many states stay ([`KEPT`]).
    most: usize,
}

struct Shared {
    device: ID3D12Device2,
    pack: Arc<Pack>,
    compiled: Option<Compiled>,
    /// Set where pipelines are only finished for later ([`Pipelines::finishing`]).
    finished: OnceLock<Finished>,
    /// What the driver's compiler crashes on: never given to it ([`Pipelines::without`]).
    broken: OnceLock<Broken>,
    /// The most threads that make things ahead at a time: a draw that waits finds another.
    most_ahead: usize,
    /// Those that do.
    makers: Mutex<Vec<Maker>>,
    /// How many of them a draw came to wait for.
    raised: AtomicU64,
    formats: Formats,
    /// By [`key`].
    all: Mutex<HashMap<Vec<u8>, Arc<Made>>>,
    /// By their bytes, with the plans over each.
    signatures: Mutex<HashMap<Vec<u8>, (ID3D12RootSignature, Vec<Arc<Plan>>)>>,
    queues: Mutex<Queues>,
    /// Something is in the queues, or it is over.
    work: Condvar,
    asked: AtomicU64,
    made: AtomicU64,
    failed: AtomicU64,
    micros: AtomicU64,
    longest_micros: AtomicU64,
    from_disk: AtomicU64,
    from_disk_micros: AtomicU64,
    /// The log has the first pipeline that cannot be kept.
    said: AtomicBool,
    /// Those a draw waited [`LONG`] for.
    long: AtomicU64,
    /// Goes up with [`Pipelines::turn`]. Begins with 1.
    turn: AtomicU32,
    /// Those that have a state.
    there: Mutex<Vec<Arc<Made>>>,
    /// States taken away, and when: lists begun before that may still have them.
    going: Mutex<VecDeque<(Instant, Vec<Box<State>>)>>,
    gone: AtomicU64,
}

/// A thread that makes something nobody waits for yet, at a low rank. When a draw does wait for it, whoever records that draw raises it.
struct Maker {
    of: Arc<Made>,
    thread: u32,
    raised: bool,
}

#[derive(Default)]
struct Queues {
    now: VecDeque<Arc<Made>>,
    ahead: VecDeque<Arc<Made>>,
    /// Threads that make something ahead now.
    at_ahead: usize,
    over: bool,
}

/// A lock whose holder panicked is as good as before: nothing here is left half changed.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pipelines {
    /// `threads`: how many pipelines are made at a time. (With none they only wait.)
    pub fn new(device: &ID3D12Device, pack: Arc<Pack>, threads: usize) -> Result<Self, String> {
        Self::with(device, pack, threads, None)
    }

    /// The same, which keeps what the driver makes.
    pub(crate) fn with(device: &ID3D12Device, pack: Arc<Pack>, threads: usize, compiled: Option<Compiled>) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            device: device.cast().map_err(|e| format!("a device without pipeline streams: {e}"))?,
            pack,
            compiled,
            finished: OnceLock::new(),
            broken: OnceLock::new(),
            most_ahead: if threads > 2 { threads - 2 } else { usize::MAX },
            makers: Mutex::default(),
            raised: AtomicU64::new(0),
            formats: Formats::of(device),
            all: Mutex::default(),
            signatures: Mutex::default(),
            queues: Mutex::default(),
            work: Condvar::new(),
            asked: AtomicU64::new(0),
            made: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            micros: AtomicU64::new(0),
            longest_micros: AtomicU64::new(0),
            from_disk: AtomicU64::new(0),
            from_disk_micros: AtomicU64::new(0),
            said: AtomicBool::new(false),
            long: AtomicU64::new(0),
            turn: AtomicU32::new(1),
            there: Mutex::default(),
            going: Mutex::default(),
            gone: AtomicU64::new(0),
        });
        let start = |n| {
            let shared = shared.clone();
            super::driver::pipeline_worker_builder().name(format!("pipelines {n}")).spawn(move || shared.make_all()).map_err(|e| format!("a thread for pipelines: {e}"))
        };
        let threads = (0..threads).map(start).collect::<Result<_, _>>()?;
        Ok(Self { shared, threads, most: KEPT })
    }

    /// From now on what counts as kept ([`Self::keep`]) has its other half with Windows, too; what `finished` does not know is made for that.
    pub(super) fn finishing(self, finished: Option<Finished>) -> Self {
        if let Some(finished) = finished {
            let _ = self.shared.finished.set(finished);
        }
        self
    }

    /// [`Self::finishing`], while they are in use.
    pub(super) fn finishes(&self, finished: Option<Finished>) {
        if let Some(finished) = finished {
            let _ = self.shared.finished.set(finished);
        }
    }

    /// Those on this list are not made: they fail, and what draws with them is left out.
    pub(super) fn without(self, broken: Option<Broken>) -> Self {
        if let Some(broken) = broken {
            let _ = self.shared.broken.set(broken);
        }
        self
    }

    /// For play: one the driver is never done with does not take all of the PC's memory ([`super::filling`]). `ends` ends the game; it hears whether
    /// the next start will leave that one out. Behind [`Self::without`].
    pub(super) fn guarded(self, ends: fn(bool)) -> Self {
        super::filling::guard(Arc::downgrade(&self.shared), |shared| shared.broken.get(), ends);
        self
    }

    /// The list of [`Self::without`].
    pub(super) fn broken(&self) -> Option<&Broken> {
        self.shared.broken.get()
    }

    /// Keeps so many states instead of [`KEPT`].
    pub(crate) fn at_most(mut self, most: usize) -> Self {
        self.most = most;
        self
    }

    pub(crate) fn most(&self) -> usize {
        self.most
    }

    /// The pipeline of description `of`, for a draw or dispatch that wants it now. `quad`: the form that leaves out pixels of each four by
    /// the quad mask (of no account for compute). Keep what it returns: each search writes the whole description down as its key.
    pub fn get(&self, of: &Pipeline, quad: bool) -> Arc<Made> {
        self.shared.ask(of, quad, NOW, false)
    }

    /// [`Self::get`] for a pipeline a later draw may want: made when nothing else is to do.
    pub fn prepare(&self, of: &Pipeline, quad: bool) -> Arc<Made> {
        self.shared.ask(of, quad, AHEAD, false)
    }

    /// The same for one a draw wants in a moment: before all others that are made ahead.
    pub(super) fn prepare_next(&self, of: &Pipeline, quad: bool) -> Arc<Made> {
        self.shared.ask(of, quad, AHEAD, true)
    }

    /// Loads `wanted` onto the GPU in bounded `NOW`-priority waves before play begins.
    /// Stops enqueueing new waves when `progress(done, total)` returns `false`, and
    /// returns how many entries were already submitted.
    pub(crate) fn prewarm(&self, wanted: &[super::ahead::Wanted], progress: &mut dyn FnMut(usize, usize) -> bool) -> usize {
        if wanted.is_empty() {
            return 0;
        }
        let wave = (self.threads.len().max(1) * 2).min(wanted.len());
        let mut in_flight: Vec<Arc<Made>> = Vec::with_capacity(wave);
        let mut next = 0usize;
        let mut done = 0usize;
        let total = wanted.len();
        while done < total {
            while in_flight.len() < wave && next < total {
                let (of, quad) = &wanted[next];
                next += 1;
                in_flight.push(self.get(of, *quad));
            }
            if let Some(first) = in_flight.first() {
                let _ = first.wait(Duration::from_millis(50));
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
            let before = in_flight.len();
            in_flight.retain(|m| {
                m.there().is_none()
                    && m.failed().is_none()
                    && m.stuck().is_none()
                    && m.again.load(Ordering::Acquire) == 0
            });
            done += before - in_flight.len();
            if !progress(done, total) {
                break;
            }
        }
        next
    }

    pub fn stats(&self) -> Stats {
        let s = &*self.shared;
        let [made, failed, asked, micros, longest] = [&s.made, &s.failed, &s.asked, &s.micros, &s.longest_micros].map(|n| n.load(Ordering::Acquire));
        let signatures = lock(&s.signatures);
        Stats {
            from_disk: s.from_disk.load(Ordering::Acquire),
            from_disk_milliseconds: s.from_disk_micros.load(Ordering::Acquire) as f64 / 1000.0,
            made,
            failed,
            waiting: asked.saturating_sub(made + failed),
            milliseconds: micros as f64 / 1000.0,
            longest_milliseconds: longest as f64 / 1000.0,
            gone: s.gone.load(Ordering::Acquire),
            raised: s.raised.load(Ordering::Acquire),
            signatures: signatures.len(),
            plans: signatures.values().map(|s| s.1.len()).sum(),
        }
    }
}

impl Pipelines {
    /// Sees to it that what the driver makes of a pipeline is kept on disk, and holds it nowhere else. `Ok(false)`: it was there.
    pub(crate) fn keep(&self, of: &Pipeline, quad: bool) -> Result<bool, String> {
        self.keep_told(of, quad, &mut |_, _| {})
    }

    /// [`Self::keep`]. `begins` hears the pipeline's name and programs right before the driver gets it, if it does.
    pub(super) fn keep_told(&self, of: &Pipeline, quad: bool, begins: &mut dyn FnMut(Name, &dyn std::fmt::Display)) -> Result<bool, String> {
        let s = &*self.shared;
        let compiled = s.compiled.as_ref().ok_or("there is no place to keep pipelines")?;
        s.recipe(of, quad)?.1.keep(s, compiled, begins)
    }

    /// What [`Self::keep`] has to do for a pipeline, and the name it is kept under.
    pub(super) fn missing(&self, of: &Pipeline, quad: bool) -> Result<(Missing, Name), String> {
        let s = &*self.shared;
        let compiled = s.compiled.as_ref().ok_or("there is no place to keep pipelines")?;
        let recipe = s.recipe(of, quad)?.1;
        let (_, _, name, _) = recipe.code(&s.pack, s.broken.get()).map_err(|why| format!("{}: {why}", recipe.programs))?;
        Ok((recipe.missing(name, compiled, s.finished.get(), s.broken.get()), name))
    }

    /// What the driver has to do for a pipeline whose programs are new to it, in milliseconds of a thread: by how long their code is. (From 1,500 of
    /// the engine's on a Ryzen 7800X3D, 12-23. What counts is how they compare.)
    pub(crate) fn work(&self, of: &Pipeline) -> u32 {
        let each = [(of.compute, Stage::Compute, 15), (of.mesh, Stage::Mesh, 11), (of.vertex, Stage::Vertex, 2), (of.pixel, Stage::Pixel, 8)];
        let long = |hash: Option<u64>, stage| hash.and_then(|h| self.shared.pack.find(h, stage)).map_or(0, |p| p.code.len());
        (each.into_iter().map(|(hash, stage, ms)| long(hash, stage) * ms).sum::<usize>() / 1024) as u32
    }

    /// One pipeline as a run makes it, at once: from what is kept, or from what `from` has of it ([`super::trial`]).
    pub(super) fn trial(&self, of: &Pipeline, quad: bool, from: Option<&HashMap<Name, Vec<u8>>>, library: Option<&ID3D12PipelineLibrary1>) -> Result<Trial, String> {
        let s = &*self.shared;
        let recipe = s.recipe(of, quad)?.1;
        let (first, pixel) = recipe.programs.code(&s.pack)?;
        let name = recipe.name_with(&first, pixel.as_deref());
        let given = match from {
            Some(from) => from.get(&name).cloned(),
            None => s.compiled.as_ref().and_then(|kept| kept.get(name)),
        };
        let began = Instant::now();
        let state = match library {
            None => recipe.make_of(&s.device, &first, pixel.as_deref(), given.as_deref())?,
            Some(library) => {
                let called = windows::core::HSTRING::from(format!("{name:032x}"));
                // SAFETY: a description that is whole while this is asked.
                recipe.described(&first, pixel.as_deref(), None, |desc| unsafe { library.LoadPipeline(&called, desc) })?
            }
        };
        Ok(Trial { name, programs: recipe.programs.to_string(), took: began.elapsed(), given, state: Some(state) })
    }

    pub(super) fn device(&self) -> &ID3D12Device2 {
        &self.shared.device
    }

    /// All that is finished now, to be said when nothing is made any more ([`Finished::sure`]).
    pub(super) fn sure(&self) -> Option<std::io::Result<super::finished::Sure>> {
        self.shared.finished.get().map(Finished::sure)
    }

    /// How much of what was to be kept could not be written.
    pub(crate) fn not_kept(&self) -> u64 {
        self.shared.compiled.as_ref().map_or(0, Compiled::not_written)
    }

    /// A draw is about to use the state of `made`: true if there is one, and then it stays for [`STAYS`] turns. If not, [`Self::get`] asks for it.
    pub(crate) fn want(&self, made: &Made) -> bool {
        made.want(self.shared.turn.load(Ordering::Relaxed))
    }

    /// A turn is over (a second or so). When there are too many states, those nobody wanted for longest are taken away; and those taken away
    /// earlier are given back to the driver as soon as `through` says that the card is through with all lists begun before a time.
    ///
    /// # Safety
    /// Whoever wanted a state ([`Self::want`]) has it in a list, or is through with it, [`STAYS`] turns later.
    pub(crate) unsafe fn turn(&self, through: &dyn Fn(Instant) -> bool) -> u32 {
        /// So many at a time: this goes on beside the game.
        const AT_A_TIME: usize = 256;
        let s = &*self.shared;
        let now = s.turn.fetch_add(1, Ordering::SeqCst) + 1;
        let free: Vec<_> = {
            let mut going = lock(&s.going);
            let count = going.iter().take_while(|(when, _)| through(*when)).count();
            going.drain(..count).collect()
        };
        drop(free);
        let count = lock(&s.there).len();
        if count <= self.most || now <= STAYS || ALL_STAY.load(Ordering::Relaxed) {
            return now;
        }
        // (Some more than need be, or every new one would bring the next look at all of them.)
        let over = (count - self.most + self.most / 16).min(AT_A_TIME);
        let until = now - STAYS;
        let mut there = std::mem::take(&mut *lock(&s.there));
        let mut idle: Vec<(u32, usize)> = there.iter().enumerate().map(|(i, m)| (m.last.load(Ordering::Relaxed), i)).filter(|(last, _)| *last <= until).collect();
        // (Of those nothing was drawn with yet, the likeliest were made first: they go last.)
        idle.sort_unstable_by_key(|&(last, i)| (last, if last == 0 { usize::MAX - i } else { i }));
        let (mut went, states): (Vec<usize>, Vec<_>) = idle.iter().take(over).filter_map(|&(_, i)| Some((i, there[i].take(until)?))).unzip();
        went.sort_unstable();
        went.iter().rev().for_each(|&i| drop(there.swap_remove(i)));
        lock(&s.there).append(&mut there);
        if !states.is_empty() {
            s.gone.fetch_add(states.len() as u64, Ordering::AcqRel);
            lock(&s.going).push_back((Instant::now(), states));
        }
        now
    }

    /// The names of the pipelines draws wanted since a turn, the latest first.
    pub(crate) fn wanted_since(&self, turn: u32) -> Vec<Name> {
        let mut of: Vec<(u32, Name)> = lock(&self.shared.there).iter().map(|m| (m.last.load(Ordering::Relaxed), m.name)).filter(|(last, _)| *last >= turn.max(1)).collect();
        of.sort_by_key(|(last, _)| std::cmp::Reverse(*last));
        of.into_iter().map(|(_, name)| name).collect()
    }

    /// What is kept on disk, in words.
    pub(crate) fn kept(&self) -> String {
        self.shared.compiled.as_ref().map_or("nothing is kept on disk".into(), Compiled::line)
    }
}

impl Drop for Pipelines {
    /// What is being made is waited for, what is not begun is given up.
    fn drop(&mut self) {
        let left: Vec<Arc<Made>> = {
            let mut q = lock(&self.shared.queues);
            q.over = true;
            let Queues { now, ahead, .. } = &mut *q;
            now.drain(..).chain(ahead.drain(..)).collect()
        };
        self.shared.work.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        for made in left {
            if made.begin() {
                made.finish(Err("given up: the renderer ends".to_owned()));
            }
        }
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        let state = *self.state.get_mut();
        if !state.is_null() {
            // SAFETY: a box of [`Self::finish`]'s that nobody took.
            drop(unsafe { Box::from_raw(state) });
        }
    }
}

impl Shared {
    /// `next`: not behind what is made ahead already.
    fn ask(&self, of: &Pipeline, quad: bool, urgency: u8, next: bool) -> Arc<Made> {
        let quad = quad && of.compute.is_none();
        let key = key(of, quad);
        let known = lock(&self.all).get(&key).cloned();
        let made = known.unwrap_or_else(|| {
            let name = compiled::name(NAMELESS, &key);
            let fresh = Arc::new(self.describe(of, quad, name).unwrap_or_else(|why| Made::refused(why, name)));
            // (Outside the lock, so two threads may have made the same one: the first in stays.)
            lock(&self.all).entry(key).or_insert(fresh).clone()
        });
        let before = {
            // (Its state is being taken away now, perhaps: that is over, or not begun, with this.)
            let _whole = lock(&made.done);
            if made.again.load(Ordering::Acquire) > clock() {
                return made.clone();
            }
            made.asked.fetch_max(urgency, Ordering::AcqRel)
        };
        if before < urgency {
            if before == NOT_ASKED {
                self.asked.fetch_add(1, Ordering::AcqRel);
                if made.failed().is_some() {
                    self.failed.fetch_add(1, Ordering::AcqRel);
                }
            }
            if made.failed().is_none() {
                // One made ahead so far stands in the other queue too: whoever comes to it second finds it begun.
                let mut q = lock(&self.queues);
                match urgency {
                    NOW => q.now.push_back(made.clone()),
                    _ if next => q.ahead.push_front(made.clone()),
                    _ => q.ahead.push_back(made.clone()),
                }
                drop(q);
                self.work.notify_one();
            }
        } else if urgency == NOW && before == BEGUN && made.there().is_none() {
            self.raise(&made);
        }
        made
    }

    /// A draw waits for what a thread of low rank has begun already: that thread gets the rank of those that make what a draw waits for.
    fn raise(&self, made: &Arc<Made>) {
        let mut makers = lock(&self.makers);
        let Some(maker) = makers.iter_mut().find(|m| !m.raised && Arc::ptr_eq(&m.of, made)) else { return };
        maker.raised = true;
        self.raised.fetch_add(1, Ordering::AcqRel);
        // SAFETY: a thread of this process, which cannot end while it is among the makers; the handle is closed here.
        unsafe {
            let Ok(thread) = OpenThread(THREAD_SET_LIMITED_INFORMATION, false, maker.thread) else { return };
            let _ = SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL);
            let _ = CloseHandle(thread);
        }
    }

    /// Makes `made` with the calling thread among the [`Maker`]s. Whether somebody raised it meanwhile.
    fn make_ahead(&self, made: &Arc<Made>) -> bool {
        // SAFETY: a plain question.
        let thread = unsafe { GetCurrentThreadId() };
        lock(&self.makers).push(Maker { of: made.clone(), thread, raised: false });
        self.make_one(made);
        let mut makers = lock(&self.makers);
        let at = makers.iter().position(|m| m.thread == thread);
        at.is_some_and(|at| makers.swap_remove(at).raised)
    }

    /// Everything but the pipeline state.
    fn describe(&self, of: &Pipeline, quad: bool, name: Name) -> Result<Made, String> {
        let (plan, recipe) = self.recipe(of, quad)?;
        Ok(Made::new(plan, Some(recipe.signature.clone()), recipe.rectangles, Some(recipe), name))
    }

    /// What a pipeline reads, and what it is made of.
    fn recipe(&self, of: &Pipeline, quad: bool) -> Result<(Arc<Plan>, Recipe), String> {
        let mut programs = Programs::of(&self.pack, of, quad)?;
        let thinner = plain_raster(of);
        let mut state = of.graphics.as_ref().map(|g| self.state_of(g, quad, thinner));
        let spared = by_depth::spare(&self.pack, &mut programs, state.as_mut());
        let inputs = programs.first.stage == Stage::Vertex && of.graphics.as_ref().is_some_and(|g| !g.inputs.is_empty());
        let mut stages = vec![(programs.first.stage, &*programs.first.bindings)];
        match &programs.pixel {
            Pixel::None => {}
            Pixel::Of(p) => stages.push((p.stage, &p.bindings)),
            Pixel::MaskAlone => stages.push((Stage::Quad, &QUAD_MASK_BINDINGS)),
        }
        let rootsig::Signature { bytes, plan } = rootsig::build(&stages, inputs).map_err(|e| self.wrong(&programs, e))?;
        let mut name = compiled::name(compiled::name(NAMELESS, &key(of, quad)), &bytes);
        if thinner {
            // (Another pipeline than the one that may lie on disk under the engine's name.)
            name = compiled::name(name, b"plain raster");
        }
        if !spared.is_empty() {
            name = compiled::name(name, spared.as_bytes());
        }
        let (signature, plan) = self.signature(bytes, plan)?;
        let rectangles = if of.graphics.as_ref().is_some_and(|g| g.topology == TOPOLOGY_RECTANGLES) { Rectangles::GeometryStage } else { Rectangles::No };
        let lasting = stages.iter().all(|(_, b)| sampler_places::lasting(&b.static_samplers));
        if !lasting && !self.said.swap(true, Ordering::AcqRel) {
            tracing::warn!("PC renderer: {programs}: a sampler that is not in the list; such pipelines are compiled anew in every run");
        }
        Ok((plan, Recipe { signature, programs, rectangles, graphics: state, name, lasting }))
    }

    fn wrong(&self, programs: &Programs, why: impl std::fmt::Display) -> String {
        programs.look(&self.pack);
        format!("{programs}: {why}")
    }

    /// The one object of a root signature, and of a plan over it.
    fn signature(&self, bytes: Vec<u8>, plan: Plan) -> Result<(ID3D12RootSignature, Arc<Plan>), String> {
        let mut all = lock(&self.signatures);
        if !all.contains_key(&bytes) {
            // SAFETY: a root signature D3D12 wrote itself.
            let made = unsafe { self.device.CreateRootSignature(0, &bytes) }.map_err(|e| format!("the card refuses a root signature: {e}"))?;
            all.insert(bytes.clone(), (made, Vec::new()));
        }
        let (signature, plans) = all.get_mut(&bytes).expect("put in above");
        let plan = plans.iter().find(|p| ***p == plan).cloned().unwrap_or_else(|| {
            plans.push(Arc::new(plan));
            plans[plans.len() - 1].clone()
        });
        Ok((signature.clone(), plan))
    }

    /// The engine's state as the card takes it. `thinner`: [`plain_raster`].
    fn state_of(&self, g: &Graphics, quad: bool, thinner: bool) -> Graphics {
        let mut rasterizer = g.rasterizer;
        if thinner {
            rasterizer.ConservativeRaster = D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF;
        }
        let mut targets = g.targets;
        for f in &mut targets.RTFormats {
            *f = self.formats.target(*f);
        }
        Graphics {
            blend: blend(&g.blend, &g.targets),
            sample_mask: if quad { u32::MAX } else { g.sample_mask },
            inputs: g.inputs.iter().map(|i| Input { format: plain(i.format), ..i.clone() }).collect(),
            topology: if matches!(g.topology, TOPOLOGY_RECTANGLES | TOPOLOGY_QUADS) { D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE.0 } else { g.topology },
            targets,
            depth_format: plain(g.depth_format),
            rasterizer: D3D12_RASTERIZER_DESC { DepthBias: depth_bias(g.depth_format, g.rasterizer.DepthBias), ..rasterizer },
            ..g.clone()
        }
    }

    /// A thread's work, until it is over.
    fn make_all(&self) {
        crate::system::cores::anywhere();
        let mut behind = None;
        while let Some((made, ahead)) = self.next() {
            if behind != Some(ahead) {
                behind = Some(ahead);
                // The game's own threads go before work nobody waits for. What a frame stands still for goes before them: they spin while they wait.
                // SAFETY: this thread's own priority.
                let _ = unsafe { SetThreadPriority(GetCurrentThread(), if ahead { THREAD_PRIORITY_BELOW_NORMAL } else { THREAD_PRIORITY_ABOVE_NORMAL }) };
            }
            if !ahead {
                self.make_one(&made);
            } else {
                if self.make_ahead(&made) {
                    // (Its rank is another one now than this thread thinks.)
                    behind = None;
                }
                lock(&self.queues).at_ahead -= 1;
                // (Whoever left the next one to others because too many were at it.)
                self.work.notify_one();
            }
        }
    }

    /// The first of what draws want, else the first of what is made ahead (then `true` beside it). Waits for one; none when it is over.
    fn next(&self) -> Option<(Arc<Made>, bool)> {
        let mut q = lock(&self.queues);
        loop {
            if q.over {
                return None;
            }
            if let Some(made) = q.now.pop_front() {
                return Some((made, false));
            }
            if q.at_ahead < self.most_ahead
                && let Some(made) = q.ahead.pop_front()
            {
                q.at_ahead += 1;
                return Some((made, true));
            }
            q = self.work.wait(q).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn make_one(&self, made: &Arc<Made>) {
        let now = made.asked.load(Ordering::Acquire) == NOW;
        let Some(recipe) = made.recipe.as_ref().filter(|_| made.begin()) else { return };
        let (began, at_work) = (Instant::now(), AtWork::now());
        // (A panic, whatever it were, must not leave a draw waiting for ever.)
        let tries = made.tries.load(Ordering::Acquire);
        let make = || {
            if refused_for_a_test(&recipe.programs, tries) {
                return Err(format!("{}: the card refuses it: a test's", recipe.programs));
            }
            recipe.make(&self.device, &self.pack, self.compiled.as_ref(), self.broken.get())
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(make)).unwrap_or_else(|_| Err("its making panicked".to_owned()));
        let micros = began.elapsed().as_micros() as u64;
        if now && began.elapsed() >= LONG && self.long.fetch_add(1, Ordering::AcqRel) < TOLD {
            let from = match &result {
                Ok((_, true)) => "from disk",
                Ok(_) => "compiled",
                Err(_) => "refused",
            };
            tracing::info!("PC renderer: {}: a draw waited {:.0} ms for it ({from}); its thread was at work for {:.0} % of that", recipe.programs, micros as f64 / 1000.0, at_work.share());
        }
        match &result {
            Ok((_, false)) => slow::spent(On::Compiled, began.elapsed()),
            Ok(_) if began.elapsed() >= LONG && at_work.share() < 50.0 => slow::spent(On::Stood, began.elapsed()),
            _ => {}
        }
        let result = result.map(|(state, from_disk)| {
            if from_disk {
                self.from_disk.fetch_add(1, Ordering::AcqRel);
                self.from_disk_micros.fetch_add(micros, Ordering::AcqRel);
            }
            state
        });
        self.micros.fetch_add(micros, Ordering::AcqRel);
        self.longest_micros.fetch_max(micros, Ordering::AcqRel);
        let there = result.is_ok();
        if there { &self.made } else { &self.failed }.fetch_add(1, Ordering::AcqRel);
        // (Before its waiters are woken: one may end a turn at once, and [`Pipelines::turn`] goes by this list.)
        if there {
            lock(&self.there).push(made.clone());
        }
        // SAFETY: a plain query. (A device that is gone refuses everything.)
        if let Err(why) = &result
            && may_pass(why)
            && unsafe { self.device.GetDeviceRemovedReason() }.is_ok()
            && made.put_off()
        {
            tracing::warn!("PC renderer: {why}; it is tried again (refused {} times)", tries + 1);
            return;
        }
        if there && tries > 0 {
            tracing::info!("PC renderer: {}: there after {tries} refusals", recipe.programs);
        }
        made.finish(result);
    }
}

/// How much of a time a thread has been running, by the processor's own count.
struct AtWork {
    thread: u64,
    clock: u64,
}

impl AtWork {
    fn now() -> AtWork {
        let mut thread = 0;
        // SAFETY: this thread's own count, and a counter every x64 processor has.
        unsafe {
            QueryThreadCycleTime(GetCurrentThread().0, &mut thread);
            AtWork { thread, clock: std::arch::x86_64::_rdtsc() }
        }
    }

    /// Of a hundred.
    fn share(&self) -> f64 {
        let now = AtWork::now();
        100.0 * now.thread.wrapping_sub(self.thread) as f64 / now.clock.wrapping_sub(self.clock).max(1) as f64
    }
}

/// What has to be done of a pipeline before a draw can have it in no time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Missing {
    Nothing,
    /// The first half is kept ([`Compiled`]), the other is not there for this program ([`Finished`]).
    Rest,
    Whole,
    /// The driver's compiler crashes on it ([`Broken`]): nobody makes it.
    Never,
}

/// A pipeline made for [`super::trial`]: how long that took, and what the driver was given for it, if anything.
pub(super) struct Trial {
    pub name: Name,
    pub programs: String,
    pub took: Duration,
    pub given: Option<Vec<u8>>,
    pub state: Option<ID3D12PipelineState>,
}

/// What the driver has to keep of a pipeline, as it is now. None if it hands out nothing: a blob may come without a place or without a size.
pub(super) fn blob(state: &ID3D12PipelineState) -> Option<Vec<u8>> {
    // SAFETY: plain questions; the bytes are copied while the blob lives.
    unsafe {
        let blob = state.GetCachedBlob().ok()?;
        let (at, len) = (blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        (!at.is_null() && len > 0).then(|| std::slice::from_raw_parts(at, len).to_vec())
    }
}

/// One program of a pipeline.
pub(super) struct Shader {
    pub(super) stage: Stage,
    pub(super) hash: u64,
    pub(super) code: Code,
    bindings: Arc<Bindings>,
}

pub(super) enum Pixel {
    None,
    Of(Shader),
    /// [`QUAD_MASK_SHADER`].
    MaskAlone,
}

pub(super) struct Programs {
    pub(super) first: Shader,
    pub(super) pixel: Pixel,
}

/// The pass that notes where breakable glass is see-through, before it is drawn. On AMD's RX 6000 and 9000 cards it brings the driver down or stops the
/// card for good; on RX 7000 cards it runs. Car windows may look darker without.
const GLASS: u64 = 0xcad3_ecfd_cdcf_2a7d;

/// The pass that lays down the depth of a car lamp's lens. On every one of AMD's cards the lens glitters like a TV without a signal with it; other
/// programs draw the lens itself, which stays.
const LAMP_LENS: u64 = 0x3f1c_61d9_54b4_6f31;
/// `0` keeps [`LAMP_LENS`].
const SKIPS_LENS: &str = "CLANCY_AMD_SKIP_LENS_PREPASS";

/// The breakable-glass pass that hangs NVIDIA RTX 50 (Blackwell) cards (`0x887A0006`) on car crashes and shattered glass.
/// Left out on Blackwell by default; `CLANCY_RTX50_SKIP_GLASS=0` keeps it.
const BLACKWELL_GLASS: u64 = 0xaad4_4729_dfb5_ab59;
/// `0` keeps [`BLACKWELL_GLASS`].
const SKIPS_BLACKWELL_GLASS: &str = "CLANCY_RTX50_SKIP_GLASS";

/// Whether a skipped pass is kept all the same, by what its environment variable says.
fn keeps_lens(asked: Option<&str>) -> bool {
    asked.is_some_and(|v| ["0", "off", "false", "no"].iter().any(|no| v.trim().eq_ignore_ascii_case(no)))
}

/// `CLANCY_SKIP_SHADERS=<hex,hex,...>`: pipelines using any of these shader hashes (VS, MS, PS, or CS) are left out, for isolating driver hangs.
fn parse_skip_shaders(text: &str) -> Box<[u64]> {
    let mut hashes: Vec<u64> = text
        .split([',', ';', ' ', '\t'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|s| u64::from_str_radix(s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s), 16).ok())
        .collect();
    hashes.sort_unstable();
    hashes.dedup();
    hashes.into_boxed_slice()
}

fn skipped_by_user(hash: u64) -> bool {
    static SKIPPED: OnceLock<Box<[u64]>> = OnceLock::new();
    let list = SKIPPED.get_or_init(|| {
        let hashes = std::env::var("CLANCY_SKIP_SHADERS").map(|v| parse_skip_shaders(&v)).unwrap_or_default();
        if !hashes.is_empty() {
            let names: Vec<String> = hashes.iter().map(|h| format!("{h:016x}")).collect();
            tracing::info!("PC renderer: leaving out pipelines using shaders from CLANCY_SKIP_SHADERS: {}", names.join(", "));
        }
        hashes
    });
    list.binary_search(&hash).is_ok()
}

/// Whether the renderer's card goes without the pixel program `hash`.
fn left_out(hash: u64, card: Option<Radeon>, blackwell: bool) -> bool {
    static KEPT: OnceLock<bool> = OnceLock::new();
    static KEPT_BLACKWELL_GLASS: OnceLock<bool> = OnceLock::new();
    match hash {
        GLASS => matches!(card, Some(Radeon::Rdna2 | Radeon::Later)),
        LAMP_LENS => card.is_some() && !*KEPT.get_or_init(|| keeps_lens(std::env::var(SKIPS_LENS).ok().as_deref())),
        BLACKWELL_GLASS => blackwell && !*KEPT_BLACKWELL_GLASS.get_or_init(|| keeps_lens(std::env::var(SKIPS_BLACKWELL_GLASS).ok().as_deref())),
        _ => false,
    }
}

/// The mesh program of the power cables' straight pieces (`WIDER_CABLES` in the converter's `by_hash.rs`).
const CABLES: u64 = 0x38ad_582f_523f_d7cf;

/// Whether `p` is drawn without the conservative rasterization the engine asks for: a pipeline with a mesh program on an RX 7000 under
/// Windows (`CLANCY_MESH_PLAIN_RASTER=0`: with it, `1`: without it on any card). AMD's driver was seen to hang with it there: games on an RX 7900 XT
/// ended after minutes. A wire far away is a little thinner without. (Origin: NOTICE.md.) The power cables of an RX 7000's pack are made wider for it,
/// so theirs are drawn without it on those cards whatever the switch says, and on Linux too.
fn plain_raster(p: &Pipeline) -> bool {
    static SWITCH: OnceLock<Option<bool>> = OnceLock::new();
    let asked = *SWITCH.get_or_init(|| match std::env::var("CLANCY_MESH_PLAIN_RASTER").ok()?.trim() {
        "0" | "off" => Some(false),
        "1" | "on" => Some(true),
        _ => None,
    });
    let conservative = p.graphics.as_ref().is_some_and(|g| g.rasterizer.ConservativeRaster != D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF);
    if conservative && p.mesh == Some(CABLES) && card::radeon() == Some(Radeon::Rdna3) {
        return true;
    }
    p.mesh.is_some() && conservative && asked.unwrap_or_else(|| card::radeon() == Some(Radeon::Rdna3) && !crate::panels::on_wine())
}

/// By name, for a message.
impl std::fmt::Display for Programs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {:016x}", super::pack::name(self.first.stage), self.first.hash)?;
        match &self.pixel {
            Pixel::None => Ok(()),
            Pixel::Of(p) => write!(f, " with {} {:016x}", super::pack::name(p.stage), p.hash),
            Pixel::MaskAlone => f.write_str(" with the quad mask alone"),
        }
    }
}

impl Programs {
    pub(super) fn of(pack: &Pack, p: &Pipeline, quad: bool) -> Result<Self, String> {
        let (stage, hash) = match (p.compute, p.mesh, p.vertex) {
            (Some(h), None, None) if p.pixel.is_none() => (Stage::Compute, h),
            (None, Some(h), None) if p.graphics.is_some() => (Stage::Mesh, h),
            (None, None, Some(h)) if p.graphics.is_some() => (Stage::Vertex, h),
            _ => return Err("a description that is neither a compute program nor one first program with its graphics state".to_owned()),
        };
        let shader = |stage, hash| pack.program(hash, stage).map(|p| Shader { stage, hash, code: p.code, bindings: p.bindings });
        let pixel = match p.pixel {
            Some(h) => Pixel::Of(shader(if quad { Stage::Quad } else { Stage::Pixel }, h)?),
            None if quad => Pixel::MaskAlone,
            None => Pixel::None,
        };
        Ok(Self { first: shader(stage, hash)?, pixel })
    }

    /// Has the pack look whether these are what was written in it, for something is wrong with them.
    fn look(&self, pack: &Pack) {
        pack.look_at(&self.first.code);
        if self.first.stage == Stage::Mesh {
            joined::of(pack, self.first.hash).iter().for_each(|code| pack.look_at(code));
        }
        if let Pixel::Of(p) = &self.pixel {
            pack.look_at(&p.code);
            pack.joined(p.hash, p.stage).iter().for_each(|code| pack.look_at(code));
        }
    }

    /// The code of the first program and of the pixel program, in the forms that fit each other. An error says what does not.
    fn code(&self, pack: &Pack) -> Result<(Code, Option<Taken>), String> {
        let first = &self.first;
        let mesh = first.stage == Stage::Mesh;
        let pixel = match &self.pixel {
            Pixel::None => return Ok((first.code.clone(), None)),
            Pixel::Of(p) => Taken::Of(p.code.clone()),
            Pixel::MaskAlone => Taken::MaskAlone,
        };
        let Some(why) = values::misfit(&values::handed_on(&first.code)?, &values::taken(&pixel)?, mesh) else {
            return Ok((first.code.clone(), Some(pixel)));
        };
        // A mesh program that hands on too much for its usual form: the one joined with this pixel program.
        let forms = if mesh { joined::of(pack, first.hash) } else { Vec::new() };
        if forms.is_empty() {
            return Err(why);
        }
        let Pixel::Of(p) = &self.pixel else { return Err(why) };
        let pixel = pack.joined(p.hash, p.stage).unwrap_or_else(|| p.code.clone());
        let taken = values::taken(&pixel)?;
        // (One joined with another may fit it too, and hands on values nobody takes: its own has the fewest.)
        let mut own: Option<(usize, Code)> = None;
        for code in forms {
            let handed = values::handed_on(&code)?;
            if values::misfit(&handed, &taken, true).is_none() && own.as_ref().is_none_or(|o| handed.len() < o.0) {
                own = Some((handed.len(), code));
            }
        }
        own.map(|(_, code)| (code, Some(Taken::Of(pixel)))).ok_or_else(|| format!("no joined form of the mesh program fits; its usual form: {why}"))
    }
}

/// The pixel program's code.
enum Taken {
    Of(Code),
    MaskAlone,
}

impl std::ops::Deref for Taken {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Of(code) => code,
            Self::MaskAlone => QUAD_MASK_SHADER,
        }
    }
}

/// What a pipeline state is made of.
struct Recipe {
    signature: ID3D12RootSignature,
    programs: Programs,
    rectangles: Rectangles,
    /// As the card takes it ([`Shared::state_of`]). None for a compute program.
    graphics: Option<Graphics>,
    /// A name for the description and the root signature; with those of the codes it is what the pipeline is kept under.
    name: Name,
    /// What is compiled in one run is of use in the next ([`sampler_places`]).
    lasting: bool,
}

impl Recipe {
    /// The pipeline, and whether the driver had made it before and only had to be given that back.
    fn make(&self, device: &ID3D12Device2, pack: &Pack, compiled: Option<&Compiled>, broken: Option<&Broken>) -> Result<(ID3D12PipelineState, bool), String> {
        let own = Cell::new(false);
        let make = || {
            if self.is_left_out() {
                return Err("this card goes without it: the driver does not come back from it, or draws it wrong".into());
            }
            let (first, pixel, name, is) = self.code(pack, broken)?;
            own.set(is);
            if self.lasting && broken.is_some_and(|b| b.has(name)) {
                return Err(format!("this driver's compiler crashes on it, so it is left out ({name:032x})"));
            }
            let Some(compiled) = compiled.filter(|_| self.lasting) else { return Ok((self.make_of(device, &first, pixel.as_deref(), None)?, false)) };
            if let Some(blob) = compiled.get(name) {
                if let Ok(state) = self.make_of(device, &first, pixel.as_deref(), Some(&blob)) {
                    return Ok((state, true));
                }
                compiled.refused();
            }
            let made = self.compile(device, &first, pixel.as_deref(), compiled, broken, name);
            if made.is_err() && !is {
                self.refused(device, pack, broken, name);
            }
            made.map(|state| (state, false))
        };
        // (One that has just gone on the list may have another form of the program behind it.)
        make().or_else(|why| if !own.get() && self.is_own(pack, broken) { make() } else { Err(why) }).map_err(|why: String| self.wrong(pack, &why))
    }

    /// The driver refused pipeline `name`. Where the pack has its program in a plain form too, that is taken from now on: with this card, driver and
    /// build of Direct3D, for the list is of those.
    fn refused(&self, device: &ID3D12Device2, pack: &Pack, broken: Option<&Broken>, name: Name) {
        let of = &self.programs.first;
        // SAFETY: a plain query. (A device that is gone refuses everything.)
        if let Some(broken) = broken.filter(|_| pack.plain(of.hash, of.stage).is_some() && unsafe { device.GetDeviceRemovedReason() }.is_ok()) {
            tracing::warn!("PC renderer: the driver refuses {}, so its plain form is made ({name:032x})", self.programs);
            broken.add(name, &self.programs.to_string());
        }
    }

    /// What it is made of, and the name it is kept under. In the place of one this driver cannot compile it is another form of the program (then
    /// `true`): of one of ours ([`super::renewed`]) the pack's own, else the plain one, if the pack has it.
    fn code(&self, pack: &Pack, broken: Option<&Broken>) -> Result<(Code, Option<Taken>, Name, bool), String> {
        let (first, pixel) = self.programs.code(pack)?;
        let name = self.name_with(&first, pixel.as_deref());
        if self.lasting && broken.is_some_and(|b| b.has(name)) {
            let of = &self.programs.first;
            if let Some(own) = pack.own(of.hash, of.stage, &first).or_else(|| pack.plain(of.hash, of.stage)) {
                let name = self.name_with(&own, pixel.as_deref());
                return Ok((own, pixel, name, true));
            }
        }
        Ok((first, pixel, name, false))
    }

    /// See [`left_out`] and [`skipped_by_user`].
    fn is_left_out(&self) -> bool {
        skipped_by_user(self.programs.first.hash)
            || matches!(&self.programs.pixel, Pixel::Of(p) if skipped_by_user(p.hash) || left_out(p.hash, card::radeon(), card::blackwell()))
    }

    /// Whether it would be that other form now.
    fn is_own(&self, pack: &Pack, broken: Option<&Broken>) -> bool {
        self.code(pack, broken).is_ok_and(|(.., own)| own)
    }

    /// `finished`: none where nobody knows what Windows has; then what is kept is all there is.
    fn missing(&self, name: Name, compiled: &Compiled, finished: Option<&Finished>, broken: Option<&Broken>) -> Missing {
        match (compiled.has(name), finished.is_none_or(|f| f.has(name))) {
            _ if !self.lasting => Missing::Nothing,
            _ if self.is_left_out() => Missing::Never,
            _ if broken.is_some_and(|b| b.has(name)) => Missing::Never,
            (true, true) => Missing::Nothing,
            (true, false) => Missing::Rest,
            (false, _) => Missing::Whole,
        }
    }

    /// Has the driver do what is missing. `Ok(false)`: nothing was, or it never will be made.
    fn keep(&self, s: &Shared, compiled: &Compiled, begins: &mut dyn FnMut(Name, &dyn std::fmt::Display)) -> Result<bool, String> {
        let (device, finished) = (&s.device, s.finished.get());
        let own = Cell::new(false);
        let mut keep = || {
            let (first, pixel, name, is) = self.code(&s.pack, s.broken.get())?;
            own.set(is);
            let missing = self.missing(name, compiled, finished, s.broken.get());
            if matches!(missing, Missing::Nothing | Missing::Never) {
                return Ok(false);
            }
            begins(name, &self.programs);
            // (One that waits to be written cannot be read yet: it has only just been compiled.)
            let half = if missing == Missing::Rest { compiled.get(name) } else { None };
            if half.is_none_or(|half| self.make_of(device, &first, pixel.as_deref(), Some(&half)).is_err()) {
                let made = self.compile(device, &first, pixel.as_deref(), compiled, s.broken.get(), name);
                if made.is_err() && !is {
                    self.refused(device, &s.pack, s.broken.get(), name);
                }
                made?;
            }
            finished.inspect(|f| f.add(name));
            Ok(true)
        };
        keep().or_else(|why| if !own.get() && self.is_own(&s.pack, s.broken.get()) { keep() } else { Err(why) }).map_err(|why: String| self.wrong(&s.pack, &why))
    }

    fn wrong(&self, pack: &Pack, why: &str) -> String {
        self.programs.look(pack);
        format!("{}: {why}", self.programs)
    }

    fn compile(&self, device: &ID3D12Device2, first: &[u8], pixel: Option<&[u8]>, compiled: &Compiled, broken: Option<&Broken>, name: Name) -> Result<ID3D12PipelineState, String> {
        let began = Instant::now();
        let _now = broken.map(|broken| broken.compiling(name, &self.programs));
        let state = self.make_of(device, first, pixel, None).inspect_err(|why| {
            // SAFETY: a plain query. (A device that is gone refuses everything.)
            if let Some(broken) = broken.filter(|_| began.elapsed() > too_long() && unsafe { device.GetDeviceRemovedReason() }.is_ok()) {
                tracing::warn!("PC renderer: the driver gave up on this pipeline after {:.0} s, so it is not tried again: {name:032x} {}: {why}", began.elapsed().as_secs_f64(), self.programs);
                broken.add(name, &self.programs.to_string());
            }
        })?;
        Self::keep_made(compiled, name, &state);
        Ok(state)
    }

    /// Has what the driver made of a pipeline kept. One it hands out nothing of counts as not kept: a preparation that can keep nothing ends by that count,
    /// and would else compile the whole list at every start.
    fn keep_made(compiled: &Compiled, name: Name, state: &ID3D12PipelineState) {
        compiled.put(name, blob(state).unwrap_or_default());
    }

    fn name_with(&self, first: &[u8], pixel: Option<&[u8]>) -> Name {
        let name = compiled::name(self.name, mark(first));
        let name = pixel.map_or(name, |p| compiled::name(name, mark(p)));
        // (The stage between them is ours, and may change from one version of this program to the next.)
        let between = if self.rectangles == Rectangles::GeometryStage { rectangles::stage(first).ok() } else { None };
        between.map_or(name, |stage| compiled::name(name, mark(stage)))
    }

    /// The pipeline state with these two codes for the programs, and what the driver made of it before, if that is known.
    fn make_of(&self, device: &ID3D12Device2, first: &[u8], pixel: Option<&[u8]>, before: Option<&[u8]>) -> Result<ID3D12PipelineState, String> {
        #[cfg(test)]
        super::broken::tests::crash_on_purpose(&self.programs);
        // SAFETY: a description that is whole while this is asked.
        self.described(first, pixel, before, |desc| unsafe { device.CreatePipelineState(desc) })
    }

    /// Has `make` make it by its description.
    fn described<F>(&self, first: &[u8], pixel: Option<&[u8]>, before: Option<&[u8]>, make: F) -> Result<ID3D12PipelineState, String>
    where
        F: FnOnce(&D3D12_PIPELINE_STATE_STREAM_DESC) -> windows::core::Result<ID3D12PipelineState>,
    {
        let mut stream = Stream::default();
        stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, self.signature.as_raw());
        if let Some(b) = before {
            let blob = D3D12_CACHED_PIPELINE_STATE { pCachedBlob: b.as_ptr().cast(), CachedBlobSizeInBytes: b.len() };
            stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, blob);
        }
        let first_is = match self.programs.first.stage {
            Stage::Compute => D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS,
            Stage::Mesh => D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
            _ => D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS,
        };
        stream.add(first_is, bytecode(first));
        // (What the stream points at besides the codes lives until the pipeline is made.)
        let mut inputs = Vec::new();
        if let Some(g) = &self.graphics {
            if let Some(pixel) = pixel {
                stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, bytecode(pixel));
            }
            if self.rectangles == Rectangles::GeometryStage {
                stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_GS, bytecode(rectangles::stage(first)?));
            }
            if self.programs.first.stage == Stage::Vertex {
                inputs = g.inputs.iter().map(element).collect();
                stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_INPUT_LAYOUT, D3D12_INPUT_LAYOUT_DESC { pInputElementDescs: inputs.as_ptr(), NumElements: inputs.len() as u32 });
                stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE, g.strip_cut);
            }
            stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, g.blend);
            stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, g.sample_mask);
            stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, g.rasterizer);
            // (The newer of the two forms: it alone has the test against depth bounds.)
            stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, g.depth);
            stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PRIMITIVE_TOPOLOGY_TYPE(g.topology));
            stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, g.targets);
            stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, g.depth_format);
            stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, g.samples);
        }
        let desc = D3D12_PIPELINE_STATE_STREAM_DESC { SizeInBytes: size_of_val(&stream.0[..]), pPipelineStateSubobjectStream: stream.0.as_mut_ptr().cast() };
        // (Whole parts in the layout the call asks for; what they point at, code, names, elements and the root signature, lives on until after it.)
        let made = make(&desc);
        drop(inputs);
        made.map_err(|e| format!("the card refuses it: {e}"))
    }
}

/// What tells one program's code from every other: the sum a container has in it of all the rest. (One without is taken whole.)
fn mark(code: &[u8]) -> &[u8] {
    match code.get(4..20) {
        Some(sum) if sum.iter().any(|&b| b != 0) => sum,
        _ => code,
    }
}

fn bytecode(code: &[u8]) -> D3D12_SHADER_BYTECODE {
    D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() }
}

fn element(i: &Input) -> D3D12_INPUT_ELEMENT_DESC {
    D3D12_INPUT_ELEMENT_DESC {
        SemanticName: PCSTR(i.name.as_ptr()),
        SemanticIndex: i.index,
        Format: i.format,
        InputSlot: i.slot,
        AlignedByteOffset: i.offset,
        InputSlotClass: if i.per_instance { D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA } else { D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA },
        InstanceDataStepRate: i.step,
    }
}

/// A pipeline state stream: one part after the other, each its type and then its value, each part at a multiple of eight bytes.
#[derive(Default)]
struct Stream(Vec<u64>);

impl Stream {
    fn add<T: Copy>(&mut self, kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, value: T) {
        #[repr(C, align(8))]
        struct Part<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);
        const { assert!(align_of::<Part<T>>() == 8) }
        let at = self.0.len();
        self.0.resize(at + size_of::<Part<T>>() / 8, 0);
        // SAFETY: the room just made, of the part's size (a multiple of its alignment) and aligned as it is. (Each on its own: what lies
        // between the two stays nought.)
        unsafe {
            let part = self.0.as_mut_ptr().add(at).cast::<Part<T>>();
            (&raw mut (*part).0).write(kind);
            (&raw mut (*part).1).write(value);
        }
    }
}

fn whole_numbers(f: DXGI_FORMAT) -> bool {
    matches!(
        f,
        DXGI_FORMAT_R32G32B32A32_UINT
            | DXGI_FORMAT_R32G32B32A32_SINT
            | DXGI_FORMAT_R32G32B32_UINT
            | DXGI_FORMAT_R32G32B32_SINT
            | DXGI_FORMAT_R16G16B16A16_UINT
            | DXGI_FORMAT_R16G16B16A16_SINT
            | DXGI_FORMAT_R32G32_UINT
            | DXGI_FORMAT_R32G32_SINT
            | DXGI_FORMAT_R10G10B10A2_UINT
            | DXGI_FORMAT_R8G8B8A8_UINT
            | DXGI_FORMAT_R8G8B8A8_SINT
            | DXGI_FORMAT_R16G16_UINT
            | DXGI_FORMAT_R16G16_SINT
            | DXGI_FORMAT_R32_UINT
            | DXGI_FORMAT_R32_SINT
            | DXGI_FORMAT_R8G8_UINT
            | DXGI_FORMAT_R8G8_SINT
            | DXGI_FORMAT_R16_UINT
            | DXGI_FORMAT_R16_SINT
            | DXGI_FORMAT_R8_UINT
            | DXGI_FORMAT_R8_SINT
    )
}

/// The engine's blend state as D3D12 takes it. It refuses two things the console passes over:
///
/// * blending enabled for a target of whole numbers. The console writes such a target as it is; so do we, and the others keep their state;
/// * the pixel program's second output as a blend factor (`SRC1`) while a target behind the only one has blending enabled.
fn blend(engine: &D3D12_BLEND_DESC, targets: &D3D12_RT_FORMAT_ARRAY) -> D3D12_BLEND_DESC {
    let mut out = *engine;
    if !out.IndependentBlendEnable.as_bool() {
        out.RenderTarget = [engine.RenderTarget[0]; 8];
    }
    let used = targets.NumRenderTargets.min(8) as usize;
    let whole = |i: &usize| whole_numbers(targets.RTFormats[*i]) && out.RenderTarget[*i].BlendEnable.as_bool();
    let unblended: Vec<usize> = (0..used).filter(whole).collect();
    let first = &out.RenderTarget[0];
    let second_output = |f| matches!(f, D3D12_BLEND_SRC1_COLOR | D3D12_BLEND_INV_SRC1_COLOR | D3D12_BLEND_SRC1_ALPHA | D3D12_BLEND_INV_SRC1_ALPHA);
    let two_outputs = first.BlendEnable.as_bool() && [first.SrcBlend, first.DestBlend, first.SrcBlendAlpha, first.DestBlendAlpha].into_iter().any(second_output);
    if !unblended.is_empty() {
        out.IndependentBlendEnable = true.into();
        for i in unblended {
            out.RenderTarget[i].BlendEnable = false.into();
        }
    } else if !engine.IndependentBlendEnable.as_bool() {
        return *engine;
    } else if used == 1 && two_outputs {
        for t in &mut out.RenderTarget[1..] {
            t.BlendEnable = false.into();
        }
    }
    out
}

/// Everything a pipeline is made of, in bytes: the same bytes are the same pipeline. The structures are taken apart without a rest, so
/// that a field added to one of them is missed here by the compiler and not by the game.
pub(super) fn key(p: &Pipeline, quad: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(1024);
    let Pipeline { compute, mesh, vertex, pixel, graphics } = p;
    out.push(u8::from(quad));
    for program in [compute, mesh, vertex, pixel] {
        out.push(u8::from(program.is_some()));
        out.extend(program.unwrap_or(0).to_le_bytes());
    }
    let Some(g) = graphics else { return out };
    let Graphics { blend, sample_mask, rasterizer, depth, inputs, strip_cut, topology, targets, depth_format, samples } = g;
    let mut w = |words: &[u32]| words.iter().for_each(|w| out.extend(w.to_le_bytes()));

    let D3D12_BLEND_DESC { AlphaToCoverageEnable, IndependentBlendEnable, RenderTarget } = blend;
    w(&[AlphaToCoverageEnable.0 as u32, IndependentBlendEnable.0 as u32]);
    for t in RenderTarget {
        let D3D12_RENDER_TARGET_BLEND_DESC { BlendEnable, LogicOpEnable, SrcBlend, DestBlend, BlendOp, SrcBlendAlpha, DestBlendAlpha, BlendOpAlpha, LogicOp, RenderTargetWriteMask } = *t;
        w(&[BlendEnable.0, LogicOpEnable.0, SrcBlend.0, DestBlend.0, BlendOp.0, SrcBlendAlpha.0, DestBlendAlpha.0, BlendOpAlpha.0, LogicOp.0, i32::from(RenderTargetWriteMask)].map(|v| v as u32));
    }
    // (All ones for a quad pipeline, whatever the engine's says: see the module's notes.)
    w(&[if quad { u32::MAX } else { *sample_mask }]);
    let D3D12_RASTERIZER_DESC {
        FillMode,
        CullMode,
        FrontCounterClockwise,
        DepthBias,
        DepthBiasClamp,
        SlopeScaledDepthBias,
        DepthClipEnable,
        MultisampleEnable,
        AntialiasedLineEnable,
        ForcedSampleCount,
        ConservativeRaster,
    } = *rasterizer;
    w(&[FillMode.0, CullMode.0, FrontCounterClockwise.0, DepthBias, DepthClipEnable.0, MultisampleEnable.0, AntialiasedLineEnable.0, ConservativeRaster.0].map(|v| v as u32));
    w(&[DepthBiasClamp.to_bits(), SlopeScaledDepthBias.to_bits(), ForcedSampleCount]);
    let D3D12_DEPTH_STENCIL_DESC1 { DepthEnable, DepthWriteMask, DepthFunc, StencilEnable, StencilReadMask, StencilWriteMask, FrontFace, BackFace, DepthBoundsTestEnable } = *depth;
    w(&[DepthEnable.0, DepthWriteMask.0, DepthFunc.0, StencilEnable.0, i32::from(StencilReadMask), i32::from(StencilWriteMask), DepthBoundsTestEnable.0].map(|v| v as u32));
    for face in [FrontFace, BackFace] {
        let D3D12_DEPTH_STENCILOP_DESC { StencilFailOp, StencilDepthFailOp, StencilPassOp, StencilFunc } = face;
        w(&[StencilFailOp.0, StencilDepthFailOp.0, StencilPassOp.0, StencilFunc.0].map(|v| v as u32));
    }
    let D3D12_RT_FORMAT_ARRAY { RTFormats, NumRenderTargets } = *targets;
    w(&RTFormats.map(|f| f.0 as u32));
    let DXGI_SAMPLE_DESC { Count, Quality } = *samples;
    w(&[NumRenderTargets, depth_format.0 as u32, strip_cut.0 as u32, *topology as u32, Count, Quality]);
    for i in inputs {
        let Input { name, index, format, slot, offset, per_instance, step } = i;
        w(&[name.len() as u32, *index, format.0 as u32, *slot, *offset, u32::from(*per_instance), *step]);
        name.chunks(4).for_each(|c| w(&[c.iter().fold(0, |n, &b| n << 8 | u32::from(b))]));
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::super::bindings::tests::{Data, MESH, PIXEL, VERTEX};
    use super::super::created::{self, plain as state};
    use super::super::pack::tests::{pack, real};
    use super::super::plan::WordsAt;
    use super::*;
    use crate::d3d::tests::{complaints, device};
    use crate::d3d::tests::{buffer, mapped, transition};
    use std::ffi::c_void;
    use windows::Win32::Graphics::Direct3D::{ID3DBlob, ID3DBlob_Impl};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4};
    use windows::core::{GUID, IUnknown, PCWSTR, Ref};

    // -------------------------------------------------------------------
    // Without a card.
    // -------------------------------------------------------------------

    fn described(vertex: u64, pixel: Option<u64>, graphics: Graphics) -> Pipeline {
        Pipeline { compute: None, mesh: None, vertex: Some(vertex), pixel, graphics: Some(graphics) }
    }

    fn drawing_to(formats: &[DXGI_FORMAT]) -> D3D12_RT_FORMAT_ARRAY {
        let mut a = D3D12_RT_FORMAT_ARRAY { NumRenderTargets: formats.len() as u32, ..Default::default() };
        a.RTFormats[..formats.len()].copy_from_slice(formats);
        a
    }

    /// A pipeline whose blob says of itself what a test wants: its place and its size.
    #[windows::core::implement(ID3D12PipelineState)]
    struct HandsOut(*const u8, usize);

    #[windows::core::implement(ID3DBlob)]
    struct Blob(*const u8, usize);

    impl ID3DBlob_Impl for Blob_Impl {
        fn GetBufferPointer(&self) -> *mut c_void {
            self.0.cast_mut().cast()
        }

        fn GetBufferSize(&self) -> usize {
            self.1
        }
    }

    impl ID3D12PipelineState_Impl for HandsOut_Impl {
        fn GetCachedBlob(&self) -> windows::core::Result<ID3DBlob> {
            Ok(Blob(self.0, self.1).into())
        }
    }

    impl ID3D12Pageable_Impl for HandsOut_Impl {}

    impl ID3D12DeviceChild_Impl for HandsOut_Impl {
        fn GetDevice(&self, _: *const GUID, _: *mut *mut c_void) -> windows::core::Result<()> {
            unreachable!()
        }
    }

    impl ID3D12Object_Impl for HandsOut_Impl {
        fn GetPrivateData(&self, _: *const GUID, _: *mut u32, _: *mut c_void) -> windows::core::Result<()> {
            unreachable!()
        }

        fn SetPrivateData(&self, _: *const GUID, _: u32, _: *const c_void) -> windows::core::Result<()> {
            unreachable!()
        }

        fn SetPrivateDataInterface(&self, _: *const GUID, _: Ref<IUnknown>) -> windows::core::Result<()> {
            unreachable!()
        }

        fn SetName(&self, _: &PCWSTR) -> windows::core::Result<()> {
            unreachable!()
        }
    }

    const MADE: &[u8] = b"what the driver made of it";

    /// The driver may say that it hands out what it made, and the blob has a null pointer or no size: reported of D3DMetal on a Mac.
    #[test]
    fn a_blob_without_a_place_or_without_a_size_is_none() {
        let of = |at, len| blob(&HandsOut(at, len).into());
        assert_eq!(of(MADE.as_ptr(), MADE.len()).as_deref(), Some(MADE));
        assert_eq!(of(std::ptr::null(), 0), None, "neither");
        assert_eq!(of(std::ptr::null(), MADE.len()), None, "no place, whatever size it claims");
        assert_eq!(of(MADE.as_ptr(), 0), None, "no size");
    }

    /// A preparation that can keep nothing ends by that count (`prepare`'s `LOST`). Without it, it would compile the whole list at every start.
    #[test]
    fn a_pipeline_without_a_blob_counts_as_not_kept() {
        let at = compiled::tests::folder("handed-out");
        let kept = Compiled::open(&at, [7; compiled::HEAD]).expect("the files");
        Recipe::keep_made(&kept, 1, &HandsOut(MADE.as_ptr(), MADE.len()).into());
        assert_eq!(kept.not_written(), 0);
        for (n, (at, len)) in [(std::ptr::null(), 0), (std::ptr::null(), MADE.len()), (MADE.as_ptr(), 0)].into_iter().enumerate() {
            Recipe::keep_made(&kept, 2 + n as Name, &HandsOut(at, len).into());
            assert_eq!((kept.not_written(), kept.has(2 + n as Name)), (1 + n as u64, false));
        }
        drop(kept);
        let kept = Compiled::open(&at, [7; compiled::HEAD]).expect("the files");
        assert_eq!((kept.len(), kept.get(1).as_deref()), (1, Some(MADE)));
    }

    #[test]
    fn some_of_amds_cards_go_without_the_pass_for_glass() {
        let of = |card| left_out(GLASS, card, false);
        assert_eq!([Some(Radeon::Rdna2), Some(Radeon::Later), Some(Radeon::Rdna3), None].map(of), [true, true, false, false]);
        assert!(!left_out(GLASS + 1, Some(Radeon::Rdna2), false));
    }

    #[test]
    fn all_of_amds_cards_go_without_the_depth_of_a_lamps_lens() {
        let of = |card| left_out(LAMP_LENS, card, false);
        assert_eq!([Some(Radeon::Rdna2), Some(Radeon::Later), Some(Radeon::Rdna3), None].map(of), [true, true, true, false]);
        assert_eq!([None, Some(""), Some("1"), Some("0"), Some(" off ")].map(keeps_lens), [false, false, false, true, true]);
    }

    #[test]
    fn blackwell_cards_go_without_the_hanging_glass_pass() {
        assert!(left_out(BLACKWELL_GLASS, None, true));
        assert!(!left_out(BLACKWELL_GLASS, None, false));
        assert!(!left_out(BLACKWELL_GLASS, Some(Radeon::Rdna3), false));
        assert!(!left_out(BLACKWELL_GLASS + 1, None, true));
    }

    #[test]
    fn skip_shaders_parses_hex_lists() {
        let got = parse_skip_shaders("aad44729dfb5ab59, 0x0260409b066ffdbe; not_hex, AAD44729DFB5AB59 ");
        assert_eq!(&*got, &[0x0260_409b_066f_fdbe, 0xaad4_4729_dfb5_ab59]);
        assert!(parse_skip_shaders("").is_empty());
    }

    #[test]
    fn the_engines_blending_becomes_what_the_card_takes() {
        const COLOUR: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;
        let enabled = |b: &D3D12_BLEND_DESC| b.RenderTarget.map(|t| t.BlendEnable.as_bool());
        let mut b = state().blend;
        // Nothing to change: left as it is, to the last field.
        assert_eq!(blend(&b, &drawing_to(&[COLOUR, DXGI_FORMAT_R8_UINT])), b);
        b.RenderTarget[0].BlendEnable = true.into();
        b.RenderTarget[0].DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
        assert_eq!(blend(&b, &drawing_to(&[COLOUR, COLOUR])), b);
        // One state for all targets, of which the second has whole numbers: each gets its own, blended as before but for that one.
        let out = blend(&b, &drawing_to(&[COLOUR, DXGI_FORMAT_R8_UINT, COLOUR]));
        assert!(out.IndependentBlendEnable.as_bool());
        assert_eq!(enabled(&out)[..3], [true, false, true]);
        assert_eq!(out.RenderTarget[2], b.RenderTarget[0]);
        // Only the targets there are count.
        assert_eq!(blend(&b, &D3D12_RT_FORMAT_ARRAY { NumRenderTargets: 1, ..drawing_to(&[COLOUR, DXGI_FORMAT_R8_UINT]) }), b);
        // A state each: only the one blended into whole numbers changes.
        let mut each = D3D12_BLEND_DESC { IndependentBlendEnable: true.into(), RenderTarget: [b.RenderTarget[0]; 8], ..b };
        assert_eq!(enabled(&blend(&each, &drawing_to(&[DXGI_FORMAT_R32_UINT, COLOUR])))[..3], [false, true, true]);
        // A second output of the pixel program: nothing behind the only target may blend.
        assert_eq!(blend(&each, &drawing_to(&[COLOUR])), each);
        each.RenderTarget[0].DestBlendAlpha = D3D12_BLEND_INV_SRC1_ALPHA;
        assert_eq!(enabled(&blend(&each, &drawing_to(&[COLOUR]))), [true, false, false, false, false, false, false, false]);
        assert_eq!(blend(&each, &drawing_to(&[COLOUR, COLOUR])), each);
    }

    /// Whatever is changed in a description, another pipeline comes of it.
    #[test]
    fn every_part_of_a_description_counts() {
        type Change = fn(&mut Pipeline);
        fn g(p: &mut Pipeline) -> &mut Graphics {
            p.graphics.as_mut().unwrap()
        }
        let changes: &[Change] = &[
            |_| {},
            |p| p.vertex = Some(2),
            |p| (p.mesh, p.vertex) = (p.vertex, None),
            |p| (p.compute, p.vertex) = (p.vertex, None),
            |p| p.pixel = Some(3),
            |p| p.pixel = None,
            |p| p.graphics = None,
            |p| g(p).blend.AlphaToCoverageEnable = true.into(),
            |p| g(p).blend.IndependentBlendEnable = true.into(),
            |p| g(p).blend.RenderTarget[0].BlendEnable = true.into(),
            |p| g(p).blend.RenderTarget[1].BlendEnable = true.into(),
            |p| g(p).blend.RenderTarget[0].LogicOpEnable = true.into(),
            |p| g(p).blend.RenderTarget[0].SrcBlend = D3D12_BLEND_ZERO,
            |p| g(p).blend.RenderTarget[0].DestBlend = D3D12_BLEND_ONE,
            |p| g(p).blend.RenderTarget[0].BlendOp = D3D12_BLEND_OP_MAX,
            |p| g(p).blend.RenderTarget[0].SrcBlendAlpha = D3D12_BLEND_ZERO,
            |p| g(p).blend.RenderTarget[0].DestBlendAlpha = D3D12_BLEND_ONE,
            |p| g(p).blend.RenderTarget[0].BlendOpAlpha = D3D12_BLEND_OP_MAX,
            |p| g(p).blend.RenderTarget[0].LogicOp = D3D12_LOGIC_OP_AND,
            |p| g(p).blend.RenderTarget[0].RenderTargetWriteMask = 7,
            |p| g(p).blend.RenderTarget[7].RenderTargetWriteMask = 7,
            |p| g(p).sample_mask = 1,
            |p| g(p).rasterizer.FillMode = D3D12_FILL_MODE_WIREFRAME,
            |p| g(p).rasterizer.CullMode = D3D12_CULL_MODE_FRONT,
            |p| g(p).rasterizer.FrontCounterClockwise = true.into(),
            |p| g(p).rasterizer.DepthBias = 1,
            |p| g(p).rasterizer.DepthBiasClamp = 1.0,
            |p| g(p).rasterizer.SlopeScaledDepthBias = 1.0,
            |p| g(p).rasterizer.DepthClipEnable = false.into(),
            |p| g(p).rasterizer.MultisampleEnable = true.into(),
            |p| g(p).rasterizer.AntialiasedLineEnable = true.into(),
            |p| g(p).rasterizer.ForcedSampleCount = 1,
            |p| g(p).rasterizer.ConservativeRaster = D3D12_CONSERVATIVE_RASTERIZATION_MODE_ON,
            |p| g(p).depth.DepthEnable = false.into(),
            |p| g(p).depth.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ZERO,
            |p| g(p).depth.DepthFunc = D3D12_COMPARISON_FUNC_GREATER,
            |p| g(p).depth.StencilEnable = true.into(),
            |p| g(p).depth.StencilReadMask = 1,
            |p| g(p).depth.StencilWriteMask = 1,
            |p| g(p).depth.FrontFace.StencilFailOp = D3D12_STENCIL_OP_ZERO,
            |p| g(p).depth.FrontFace.StencilDepthFailOp = D3D12_STENCIL_OP_ZERO,
            |p| g(p).depth.FrontFace.StencilPassOp = D3D12_STENCIL_OP_ZERO,
            |p| g(p).depth.FrontFace.StencilFunc = D3D12_COMPARISON_FUNC_LESS,
            |p| g(p).depth.BackFace.StencilFailOp = D3D12_STENCIL_OP_ZERO,
            |p| g(p).depth.DepthBoundsTestEnable = true.into(),
            |p| g(p).inputs.clear(),
            |p| g(p).inputs[0].name = b"COLOR\0".to_vec(),
            |p| g(p).inputs[0].index = 1,
            |p| g(p).inputs[0].format = DXGI_FORMAT_R32_FLOAT,
            |p| g(p).inputs[0].slot = 1,
            |p| g(p).inputs[0].offset = 4,
            |p| g(p).inputs[0].per_instance = true,
            |p| g(p).inputs[0].step = 1,
            |p| g(p).strip_cut = D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_0xFFFF,
            |p| g(p).topology = TOPOLOGY_RECTANGLES,
            |p| g(p).targets.NumRenderTargets = 1,
            |p| g(p).targets.RTFormats[0] = DXGI_FORMAT_R8_UNORM,
            |p| g(p).depth_format = DXGI_FORMAT_D32_FLOAT,
            |p| g(p).samples.Count = 4,
            |p| g(p).samples.Quality = 1,
        ];
        let base = || {
            let input = Input { name: b"POSITION\0".to_vec(), index: 0, format: DXGI_FORMAT_R32G32_FLOAT, slot: 0, offset: 0, per_instance: false, step: 0 };
            described(1, Some(1), Graphics { inputs: vec![input], ..state() })
        };
        let mut keys: Vec<Vec<u8>> = changes.iter().map(|change| { let mut p = base(); change(&mut p); key(&p, false) }).collect();
        keys.push(key(&base(), true));
        let all = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), all);
        assert_eq!(key(&base(), false), key(&base(), false));
        // With the quad mask the sample mask is not the engine's any more.
        let mut other = base();
        g(&mut other).sample_mask = 0b0110;
        assert_eq!(key(&other, true), key(&base(), true));
    }

    #[test]
    fn an_rx_7000_draws_mesh_pipelines_without_conservative_rasterization() {
        let of = |mode, mesh: bool| {
            let mut g = state();
            g.rasterizer.ConservativeRaster = mode;
            let mut p = described(1, Some(1), g);
            if mesh {
                (p.mesh, p.vertex) = (p.vertex, None);
            }
            p
        };
        let (on, off) = (D3D12_CONSERVATIVE_RASTERIZATION_MODE_ON, D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF);
        let said = || [plain_raster(&of(on, true)), plain_raster(&of(off, true)), plain_raster(&of(on, false))];
        assert_eq!(said(), [false; 3], "no card of AMD's");
        for (card, plain) in [(Radeon::Rdna2, false), (Radeon::Rdna3, true), (Radeon::Later, false)] {
            card::TEST_RADEON.set(Some(card));
            assert_eq!(said(), [plain, false, false], "{card:?}");
        }
        card::TEST_RADEON.set(None);
    }

    #[test]
    fn a_stream_is_laid_out_as_d3d12_reads_it() {
        let mut s = Stream::default();
        s.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, 0xabcd_u32);
        s.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, D3D12_SHADER_BYTECODE { pShaderBytecode: 0x1234 as *const _, BytecodeLength: 5 });
        s.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, drawing_to(&[DXGI_FORMAT_R8_UINT]));
        // A word right behind the type; a pointer at the next multiple of eight; nine words and the type are 40 bytes.
        assert_eq!(s.0[..4], [9 | 0xabcd << 32, 1, 0x1234, 5]);
        assert_eq!((s.0[4], s.0[8] >> 32, s.0.len()), (15 | 62 << 32, 1, 9));
    }

    // -------------------------------------------------------------------
    // On this machine's card (skipped where there is none, or no compiler for the small programs).
    // -------------------------------------------------------------------

    /// A program of the finished programs' registers, compiled here.
    pub(crate) fn compiled(profile: &str, source: &str) -> Option<Vec<u8>> {
        const DXC: &str = r"C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\dxc.exe";
        if !Path::new(DXC).exists() {
            eprintln!("skipped: no dxc at {DXC}");
            return None;
        }
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join("clancy_pc_render_test");
        std::fs::create_dir_all(&dir).unwrap();
        let name = format!("{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let (hlsl, dxil) = (dir.join(format!("{name}.hlsl")), dir.join(format!("{name}.dxil")));
        std::fs::write(&hlsl, source).unwrap();
        let run = std::process::Command::new(DXC).args(["-T", profile, "-E", "main", "-Fo"]).arg(&dxil).arg(&hlsl).output().unwrap();
        assert!(run.status.success(), "dxc: {}", String::from_utf8_lossy(&run.stderr));
        let code = std::fs::read(&dxil).unwrap();
        let _ = (std::fs::remove_file(hlsl), std::fs::remove_file(dxil));
        Some(code)
    }

    /// Three corners of the whole picture (as a triangle: half of it), or one triangle over all of it, at a depth from word 1.
    const CORNERS: &str = "cbuffer W : register(b0) { uint4 w[1]; };
        float4 main(uint n : SV_VertexID) : SV_Position { return float4(n == 2 ? 1 : -1, n == 1 ? -1 : 1, asfloat(w[0].y), 1); }";
    const TRIANGLE: &str = "cbuffer W : register(b0) { uint4 w[1]; };
        float4 main(uint n : SV_VertexID) : SV_Position { return float4(n == 2 ? 3 : -1, n == 1 ? -3 : 1, asfloat(w[0].y), 1); }";
    const MESH_TRIANGLE: &str = "cbuffer W : register(b0) { uint4 w[1]; }; struct V { float4 at : SV_Position; };
        [outputtopology(\"triangle\")] [numthreads(1, 1, 1)] void main(out vertices V v[3], out indices uint3 t[1]) {
            SetMeshOutputCounts(3, 1); t[0] = uint3(0, 1, 2);
            for (uint n = 0; n < 3; ++n) v[n].at = float4(n == 2 ? 3 : -1, n == 1 ? -3 : 1, asfloat(w[0].y), 1); }";
    const TAKES_A_VALUE: &str = "float4 main(float4 at : SV_Position, float2 uv : TEXCOORD0) : SV_Target { return uv.xyxy; }";

    /// Hashes in [`small_pack`].
    const V_CORNERS: u64 = 1;
    const V_TRIANGLE: u64 = 2;
    const M_TRIANGLE: u64 = 3;
    const P_TAKING: u64 = 4;
    /// [`V_TRIANGLE`] with binding data that does not name the words it reads.
    const V_FORGOTTEN: u64 = 5;

    fn small_pack(name: &str) -> Option<Arc<Pack>> {
        // Word 1 from the fourth of the engine's constants at its root parameter 1.
        let depth_word = |stage| Data { words: vec![[1, 1, 0, 3]], ..Data::of(stage) }.written();
        Some(Arc::new(pack(
            name,
            &[
                (V_CORNERS, 1, 0, depth_word(VERTEX), compiled("vs_6_0", CORNERS)?),
                (V_TRIANGLE, 1, 0, depth_word(VERTEX), compiled("vs_6_0", TRIANGLE)?),
                (V_FORGOTTEN, 1, 0, Data::of(VERTEX).written(), compiled("vs_6_0", TRIANGLE)?),
                (M_TRIANGLE, 4, 0, depth_word(MESH), compiled("ms_6_5", MESH_TRIANGLE)?),
                (P_TAKING, 2, 0, Data::of(PIXEL).written(), compiled("ps_6_0", TAKES_A_VALUE)?),
            ],
        )))
    }

    /// Writes depth, whatever is there, with no pixel program and no target.
    fn depth_alone() -> Graphics {
        let mut g = state();
        g.depth.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS;
        g.rasterizer.CullMode = D3D12_CULL_MODE_NONE;
        g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE.0;
        g.depth_format = DXGI_FORMAT_D32_FLOAT;
        g
    }

    #[test]
    fn equal_descriptions_are_one_pipeline() {
        let (Some(device), Some(pack)) = (device(), small_pack("equal")) else { return };
        let pipelines = Pipelines::new(&device, pack, 0).unwrap();
        let mut g = depth_alone();
        let a = pipelines.get(&described(V_TRIANGLE, None, g.clone()), false);
        assert!(Arc::ptr_eq(&a, &pipelines.get(&described(V_TRIANGLE, None, g.clone()), false)));
        // Another state is another pipeline over the same signature and plan; the quad mask adds words of its own.
        g.depth.DepthFunc = D3D12_COMPARISON_FUNC_LESS;
        let b = pipelines.prepare(&described(V_TRIANGLE, None, g.clone()), false);
        assert!(!Arc::ptr_eq(&a, &b) && Arc::ptr_eq(&a.plan, &b.plan) && a.signature == b.signature);
        let quad = pipelines.get(&described(V_TRIANGLE, None, g.clone()), true);
        assert!(quad.signature != a.signature);
        assert_eq!(quad.plan.stages[1].words.as_ref().unwrap().from, [(0, Source::QuadMask), (1, Source::Zero)]);
        // The corners are read alike: the same signature, and the same plan.
        let c = pipelines.get(&described(V_CORNERS, None, Graphics { topology: TOPOLOGY_RECTANGLES, ..g }), false);
        assert!(Arc::ptr_eq(&a.plan, &c.plan) && !Arc::ptr_eq(&a, &c));
        assert_eq!((a.rectangles, c.rectangles), (Rectangles::No, Rectangles::GeometryStage));
        assert_eq!(pipelines.stats(), Stats { waiting: 4, signatures: 2, plans: 2, ..Stats::default() });
    }

    #[test]
    fn what_a_draw_wants_is_made_first() {
        let (Some(device), Some(pack)) = (device(), small_pack("order")) else { return };
        let pipelines = Pipelines::new(&device, pack, 0).unwrap();
        let with_mask = |sample_mask| described(V_TRIANGLE, None, Graphics { sample_mask, ..depth_alone() });
        let ahead = [1, 2, 3].map(|n| pipelines.prepare(&with_mask(n), false));
        let wanted = pipelines.get(&with_mask(9), false);
        // One of those asked for ahead is wanted now: it goes behind the other, before the rest, and stands in one queue more.
        assert!(Arc::ptr_eq(&pipelines.get(&with_mask(3), false), &ahead[2]));
        pipelines.get(&with_mask(3), false);
        pipelines.prepare(&with_mask(9), false);
        let order: Vec<(Arc<Made>, bool)> = (0..5).map(|_| pipelines.shared.next().unwrap()).collect();
        for ((made, was_ahead), (want, ahead_too)) in order.iter().zip([(&wanted, false), (&ahead[2], false), (&ahead[0], true), (&ahead[1], true), (&ahead[2], true)]) {
            assert!(Arc::ptr_eq(made, want) && *was_ahead == ahead_too);
            pipelines.shared.make_one(made);
        }
        // Made once though it came twice.
        let stats = pipelines.stats();
        assert_eq!((stats.made, stats.failed, stats.waiting), (4, 0, 0));
        assert!(ahead.iter().all(|m| m.state().is_some()) && lock(&pipelines.shared.queues).now.is_empty());
    }

    /// Whoever makes something at a low rank is raised as soon as a draw waits for it, and only for that.
    #[test]
    fn a_draw_raises_the_thread_that_makes_what_it_waits_for() {
        use windows::Win32::System::Threading::{GetThreadPriority, THREAD_PRIORITY_NORMAL};
        let (Some(device), Some(pack)) = (device(), small_pack("raise")) else { return };
        let pipelines = Pipelines::new(&device, pack, 0).unwrap();
        let with_mask = |sample_mask| described(V_TRIANGLE, None, Graphics { sample_mask, ..depth_alone() });
        let s = &pipelines.shared;
        let [one, other] = [1, 2].map(|n| pipelines.prepare(&with_mask(n), false));
        // SAFETY: this thread's own priority and number.
        let (rank, thread) = (|| unsafe { GetThreadPriority(GetCurrentThread()) }, unsafe { GetCurrentThreadId() });
        // SAFETY: as above.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) }.unwrap();
        assert!(one.begin() && other.begin());
        lock(&s.makers).push(Maker { of: one.clone(), thread, raised: false });
        pipelines.prepare(&with_mask(1), false);
        pipelines.get(&with_mask(2), false);
        assert_eq!((rank(), pipelines.stats().raised), (THREAD_PRIORITY_BELOW_NORMAL.0, 0), "nobody waits for this one");
        pipelines.get(&with_mask(1), false);
        pipelines.get(&with_mask(1), false);
        assert_eq!((rank(), pipelines.stats().raised), (THREAD_PRIORITY_ABOVE_NORMAL.0, 1));
        // SAFETY: as above.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) }.unwrap();
        assert!(std::mem::take(&mut *lock(&s.makers))[0].raised);
        [one, other].iter().for_each(|m| m.finish(Err("a test's".into())));
    }

    #[test]
    fn what_is_wanted_in_a_moment_goes_before_what_is_made_ahead() {
        let Some(device) = device() else { return };
        // (No threads: nothing is taken.)
        let pack = pack("next", &[7u64, 8, 9].map(|hash| (hash, 3, 0, Data::of(super::super::bindings::tests::COMPUTE).written(), b"a program".to_vec())));
        let pipelines = Pipelines::new(&device, Arc::new(pack), 0).unwrap();
        let [a, b, c] = [7, 8, 9].map(|hash| Pipeline { compute: Some(hash), mesh: None, vertex: None, pixel: None, graphics: None });
        let asked = [pipelines.prepare(&a, false), pipelines.prepare(&b, false), pipelines.prepare_next(&c, false)];
        assert!(asked.iter().all(|m| m.failed().is_none()), "{:?}", asked[0].failed());
        let order: Vec<_> = lock(&pipelines.shared.queues).ahead.iter().map(|m| m.name).collect();
        assert_eq!(order, [2, 0, 1].map(|i| asked[i].name));
        // A draw's own goes before all of them.
        pipelines.get(&b, false);
        assert!(pipelines.shared.next().is_some_and(|(made, ahead)| Arc::ptr_eq(&made, &asked[1]) && !ahead));
    }

    #[test]
    fn a_pc_with_more_memory_keeps_more_of_them() {
        // Windows says a little less than there is.
        assert_eq!([8, 12, 16, 32, 64].map(|gb: u64| kept_with((gb << 30) - (900 << 20))), [KEPT, KEPT, 2 * KEPT, 2 * KEPT, 4 * KEPT]);
        assert!(kept_here() >= KEPT);
        // A thread that sleeps is not at work.
        let at_work = AtWork::now();
        std::thread::sleep(Duration::from_millis(30));
        assert!(at_work.share() < 20.0, "{}", at_work.share());
        let at_work = AtWork::now();
        let began = Instant::now();
        while began.elapsed() < Duration::from_millis(30) {
            std::hint::spin_loop();
        }
        assert!((20.0..120.0).contains(&at_work.share()), "{}", at_work.share());
    }

    /// Somebody who draws finds a thread, however much is made ahead.
    #[test]
    fn not_all_threads_make_things_ahead() {
        let (Some(device), Some(pack)) = (device(), small_pack("ahead")) else { return };
        let pipelines = Pipelines::new(&device, pack, 3).unwrap();
        let with_mask = |sample_mask| described(V_TRIANGLE, None, Graphics { sample_mask, ..depth_alone() });
        assert_eq!(pipelines.shared.most_ahead, 1);
        let all: Vec<_> = (0..200).map(|n| pipelines.prepare(&with_mask(n), false)).collect();
        assert!(pipelines.get(&with_mask(1000), false).wait(Duration::from_secs(20)).is_some());
        assert!(all.iter().all(|m| m.wait(Duration::from_secs(20)).is_some()));
        assert_eq!(pipelines.stats().made, 201);
    }

    #[test]
    fn a_state_is_among_those_that_are_there_before_anybody_has_it() {
        let (Some(device), Some(pack)) = (device(), small_pack("listed")) else { return };
        let pipelines = Pipelines::new(&device, pack, 1).unwrap();
        let long = Duration::from_secs(20);
        // As long as the test has the list the thread cannot put it there.
        let list = lock(&pipelines.shared.there);
        let made = pipelines.prepare(&described(V_TRIANGLE, None, depth_alone()), false);
        let began = Instant::now();
        while pipelines.stats().made == 0 {
            assert!(began.elapsed() < long, "nobody makes it");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(made.wait(Duration::from_millis(100)).is_none(), "who waits has it, and the list does not");
        drop(list);
        assert!(made.wait(long).is_some());
        assert_eq!(lock(&pipelines.shared.there).len(), 1);
    }

    #[test]
    fn what_nobody_wanted_for_long_goes_and_comes_again() {
        let (Some(device), Some(pack)) = (device(), small_pack("idle")) else { return };
        // (One thread makes them in their order. Of those wanted at the same time the first made goes first.)
        let pipelines = Pipelines::new(&device, pack, 1).unwrap().at_most(3);
        let with_mask = |sample_mask| described(V_TRIANGLE, None, Graphics { sample_mask, ..depth_alone() });
        let long = Duration::from_secs(20);
        let all: Vec<_> = (0..6).map(|n| pipelines.prepare(&with_mask(n), false)).collect();
        assert!(all.iter().all(|m| m.wait(long).is_some()));
        let there = || all.iter().map(|m| u32::from(m.state().is_some())).collect::<Vec<_>>();
        let going = || lock(&pipelines.shared.going).iter().map(|g| g.1.len()).sum::<usize>();
        // SAFETY: nothing here has a state in a list.
        let turns = |n: u32, through: bool| (0..n).for_each(|_| _ = unsafe { pipelines.turn(&|_| through) });
        // All but the last were drawn with, some again later. There are too many, but nobody's time is over yet.
        assert!(all[..5].iter().all(|m| pipelines.want(m)));
        turns(STAYS - 2, true);
        assert!(pipelines.want(&all[1]) && pipelines.want(&all[4]));
        turns(1, true);
        assert_eq!(there(), [1; 6]);
        // Now it is: the one nobody ever drew with goes first, then the others in turn, until there are no more than may stay.
        turns(1, false);
        assert_eq!((there(), going()), (vec![0, 1, 0, 1, 1, 0], 3));
        turns(5, false);
        assert_eq!((there(), going(), pipelines.stats().gone), (vec![0, 1, 0, 1, 1, 0], 3, 3));
        let (mut lately, mut want) = (pipelines.wanted_since(2), [all[1].name, all[4].name]);
        lately.sort_unstable();
        want.sort_unstable();
        assert_eq!(lately, want);
        assert_eq!((pipelines.wanted_since(1).len(), pipelines.wanted_since(1).last()), (3, Some(&all[3].name)));
        // They are the driver's again as soon as the card is through with the lists of that time.
        turns(1, true);
        assert_eq!(going(), 0);
        // A draw wants one of them: it is the same pipeline, made again.
        assert!(!pipelines.want(&all[2]) && all[2].failed().is_none());
        assert!(all[2].wait(Duration::from_millis(5)).is_none());
        assert!(Arc::ptr_eq(&pipelines.get(&with_mask(2), false), &all[2]));
        assert!(all[2].wait(long).is_some() && pipelines.want(&all[2]));
        let s = pipelines.stats();
        assert_eq!((s.made, s.waiting, s.gone, there()), (7, 0, 3, vec![0, 1, 1, 1, 1, 0]));
        // Four are too many, and three of them nobody's any more. The new one stays.
        turns(STAYS - 1, true);
        assert_eq!(there(), [0, 1, 1, 0, 1, 0]);
    }

    thread_local! {
        /// For this thread no time is short enough for the driver to give up ([`TOO_LONG`]).
        pub(super) static AT_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// What this thread does once at each place of [`meanwhile`].
        pub(super) static MEANWHILE: std::cell::RefCell<[Option<Box<dyn FnOnce()>>; 3]> = const { std::cell::RefCell::new([None, None, None]) };
    }

    #[test]
    fn a_draw_that_comes_while_a_state_goes_has_one() {
        let (Some(device), Some(pack)) = (device(), small_pack("meanwhile")) else { return };
        let pipelines = Arc::new(Pipelines::new(&device, pack, 2).unwrap().at_most(0));
        let of = described(V_TRIANGLE, None, depth_alone());
        let made = pipelines.get(&of, false);
        let long = Duration::from_secs(5);
        assert!(made.wait(long).is_some() && pipelines.want(&made));
        // SAFETY: nothing here has a state in a list.
        let turns = |n: u32| (0..n).for_each(|_| _ = unsafe { pipelines.turn(&|_| false) });
        let going = || lock(&pipelines.shared.going).iter().map(|g| g.1.len()).sum::<usize>();
        turns(STAYS - 1);
        // It was found idle, and a draw takes it before it is taken away: it stays, for as long as after any draw.
        let had = Arc::new(Mutex::new(0));
        let draw = {
            let (pipelines, made, had) = (pipelines.clone(), made.clone(), had.clone());
            move || {
                assert!(pipelines.want(&made));
                *lock(&had) = made.state().unwrap().as_raw() as usize;
            }
        };
        MEANWHILE.set([Some(Box::new(draw)), None, None]);
        turns(1);
        assert!(MEANWHILE.with_borrow(|m| m[0].is_none()), "nobody looked for idle ones");
        assert_eq!((made.state().map_or(0, |s| s.as_raw() as usize), going(), pipelines.stats().gone), (*lock(&had), 0, 0));
        turns(STAYS - 1);
        assert!(made.state().is_some() && going() == 0);
        // A draw comes while it is out only to see whether it can go: it has it all the same, whether it asks or only looks.
        let (drew, how) = std::sync::mpsc::channel();
        let draw = {
            let (pipelines, made) = (pipelines.clone(), made.clone());
            move || {
                std::thread::spawn(move || drew.send((pipelines.want(&made), made.state().is_some())).unwrap());
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        MEANWHILE.set([None, None, Some(Box::new(draw))]);
        turns(1);
        assert_eq!((how.recv().unwrap(), going(), pipelines.stats().gone), ((true, true), 0, 0));
        turns(STAYS - 1);
        assert!(made.state().is_some() && going() == 0);
        // A draw comes when nobody can keep it any more: it asks for it, and does not miss that it has to be made again.
        let (drew, how) = std::sync::mpsc::channel();
        let draw = {
            let (pipelines, made) = (pipelines.clone(), made.clone());
            move || {
                std::thread::spawn(move || {
                    let there = pipelines.want(&made);
                    pipelines.get(&of, false);
                    drew.send((there, made.wait(long).is_some())).unwrap();
                });
                // (Until it stands at the lock, or has gone past where that should be.)
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        MEANWHILE.set([None, Some(Box::new(draw)), None]);
        turns(1);
        assert_eq!(how.recv().unwrap(), (false, true));
        let s = pipelines.stats();
        assert_eq!((s.made, s.gone, s.waiting, going()), (2, 1, 0, 1));
    }

    /// Draws on several threads want pipelines while others go: none is left out, and none has a state that is gone.
    #[test]
    fn a_state_somebody_draws_with_does_not_go() {
        use std::collections::HashSet;
        use std::sync::atomic::Ordering::{Relaxed, SeqCst};

        use super::super::programs::Programs;
        /// So many pipelines, and threads that draw with eight of them for a while and then with others.
        const OF: usize = 64;
        const THREADS: usize = 4;
        let (Some(device), Some(pack)) = (device(), small_pack("race")) else { return };
        let words = |mask: u32| -> Arc<[u8]> {
            let part = |kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, value: u32| [kind.0 as u32, 4, value].map(u32::to_le_bytes).concat();
            let of = [
                part(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, mask),
                part(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, DXGI_FORMAT_D32_FLOAT.0 as u32),
                part(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE.0 as u32),
            ];
            [&[1, 0][..], &V_TRIANGLE.to_le_bytes(), &[1], &of.concat()].concat().into()
        };
        let all: Vec<Arc<[u8]>> = (1..=OF as u32).map(words).collect();
        let describe = Box::new(move |object: usize| Some(all[object - 1].clone()));
        let programs = Programs::new(Pipelines::new(&device, pack, 3).unwrap().at_most(8), describe, Duration::from_secs(20));
        /// How often a thread came round, and the state it draws with now.
        #[derive(Default)]
        struct At(AtomicU64, AtomicPtr<std::ffi::c_void>);
        let (at, over): ([At; THREADS], _) = (Default::default(), AtomicBool::new(false));
        let mut caught = 0;
        std::thread::scope(|s| {
            for (t, me) in at.iter().enumerate() {
                let (programs, over) = (&programs, &over);
                s.spawn(move || {
                    let mut n = t as u64;
                    for round in 0.. {
                        me.0.store(round, SeqCst);
                        if over.load(Relaxed) {
                            return me.0.store(u64::MAX, SeqCst);
                        }
                        n = n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                        let which = (t * 16 + round as usize / 2000 * 8 + (n >> 33) as usize % 8) % OF;
                        let program = programs.of(which + 1).expect("described");
                        let made = programs.ready(&program, false).expect("nothing is left out");
                        let state = made.state().expect("a state").clone();
                        me.1.store(state.as_raw(), SeqCst);
                        (0..50).for_each(|_| std::hint::spin_loop());
                        me.1.store(std::ptr::null_mut(), SeqCst);
                    }
                });
            }
            let began = Instant::now();
            while began.elapsed() < Duration::from_secs(3) {
                // (A turn is long: every thread came round meanwhile. So sixty of them are longer than anybody needs a state.)
                let before: Vec<u64> = at.iter().map(|a| a.0.load(SeqCst)).collect();
                while at.iter().zip(&before).any(|(a, b)| a.0.load(SeqCst) <= *b) && began.elapsed() < Duration::from_secs(30) {
                    std::hint::spin_loop();
                }
                // SAFETY: as above.
                unsafe { programs.turn(&|_| false) };
                let mut going = lock(&programs.pipelines.shared.going);
                let gone: HashSet<usize> = going.iter().flat_map(|g| &g.1).map(|s| s.state.as_raw() as usize).collect();
                caught += at.iter().filter(|a| gone.contains(&(a.1.load(SeqCst) as usize))).count();
                going.clear();
            }
            over.store(true, SeqCst);
        });
        let s = programs.pipelines.stats();
        println!("{s:?}");
        assert_eq!((caught, programs.counts.late.load(Relaxed), s.failed, s.waiting), (0, 0, 0, 0));
        assert!(s.gone > 200, "too few went for this to say anything");
    }

    #[test]
    fn what_the_driver_made_once_it_is_given_back() {
        use super::super::compiled::{Compiled, card, tests::folder};
        let (Some(device), Some(pack)) = (device(), small_pack("kept")) else { return };
        let at = folder("kept");
        let open = || Compiled::open(&at, card(&device).expect("the card")).expect("the files");
        let with_mask = |sample_mask| described(V_TRIANGLE, None, Graphics { sample_mask, ..depth_alone() });
        let run = |masks: &[u32]| {
            let pipelines = Pipelines::with(&device, pack.clone(), 2, Some(open())).unwrap();
            for &m in masks {
                assert!(pipelines.get(&with_mask(m), false).wait(Duration::from_secs(20)).is_some(), "with mask {m}");
            }
            println!("{:?}; {}", pipelines.stats(), pipelines.kept());
            (pipelines.stats().made, pipelines.stats().from_disk)
        };
        assert_eq!(run(&[1, 2, 3]), (3, 0));
        assert_eq!(run(&[1, 2, 3, 4]), (4, 3));
        // Compiled without being drawn with, and only once.
        let pipelines = Pipelines::with(&device, pack.clone(), 1, Some(open())).unwrap();
        assert_eq!([5, 5, 4].map(|m| pipelines.keep(&with_mask(m), false).expect("kept")), [true, false, false]);
        assert!(pipelines.keep(&described(77, None, depth_alone()), false).unwrap_err().contains("no finished vertex program"));
        assert_eq!((pipelines.stats().made, lock(&pipelines.shared.all).len()), (0, 0));
        drop(pipelines);
        // Under a name stands what belongs to another: the driver, or the API in front of it, refuses it, and it is made anew.
        let files = open();
        let names: Vec<Name> = [1, 2].map(|m| {
            let idle = Pipelines::new(&device, pack.clone(), 0).unwrap();
            let recipe = idle.shared.recipe(&with_mask(m), false).unwrap().1;
            recipe.name_with(&pack.find(V_TRIANGLE, Stage::Vertex).unwrap().code, None)
        }).to_vec();
        let (first, second) = (files.get(names[0]).expect("the first"), files.get(names[1]).expect("the second"));
        files.put(names[0], second);
        files.put(names[1], vec![1; 100]);
        drop(files);
        let (made, from_disk) = run(&[1, 2, 5]);
        assert!(made == 3 && from_disk <= 2, "{from_disk} of {made} from what was not theirs");
        assert_eq!(run(&[2]), (1, 1));
        println!("{} bytes a pipeline", first.len());
        let _ = std::fs::remove_dir_all(&at);
    }

    /// D3D12's own checks work on the software device as on the card: what the runs over the game's pipelines there are worth.
    #[test]
    fn the_software_device_refuses_what_is_wrong_too() {
        let (Some(card), Some(pack)) = (device(), small_pack("software")) else { return };
        for device in [card, software_device()] {
            let pipelines = Pipelines::new(&device, pack.clone(), 1).unwrap();
            let long = Duration::from_secs(20);
            assert!(pipelines.get(&described(V_TRIANGLE, None, depth_alone()), false).wait(long).is_some());
            // A program that reads what its binding data does not name.
            let forgotten = pipelines.get(&described(V_FORGOTTEN, None, depth_alone()), false);
            assert!(forgotten.wait(long).is_none() && forgotten.failed().unwrap().contains("refuses it"));
            // A state that cannot be: a sample of none.
            let no_sample = pipelines.get(&described(V_TRIANGLE, None, Graphics { samples: DXGI_SAMPLE_DESC { Count: 0, Quality: 0 }, ..depth_alone() }), false);
            assert!(no_sample.wait(long).is_none() && no_sample.failed().unwrap().contains("refuses it"));
            // Two programs that do not fit, past our own look at them.
            let idle = Pipelines::new(&device, pack.clone(), 0).unwrap();
            let target = Graphics { targets: drawing_to(&[DXGI_FORMAT_R8G8B8A8_UNORM]), ..depth_alone() };
            let made = idle.get(&described(V_TRIANGLE, Some(P_TAKING), target), false);
            let recipe = made.recipe.as_ref().unwrap();
            let [first, pixel] = [(V_TRIANGLE, Stage::Vertex), (P_TAKING, Stage::Pixel)].map(|(h, stage)| pack.find(h, stage).unwrap().code);
            assert!(recipe.make_of(&idle.shared.device, &first, Some(&pixel), None).unwrap_err().contains("refuses it"));
        }
    }

    #[test]
    fn what_cannot_be_made_says_why() {
        let (Some(device), Some(pack)) = (device(), small_pack("why")) else { return };
        let pipelines = Pipelines::new(&device, pack.clone(), 2).unwrap();
        let why = |p: &Pipeline, quad| {
            let made = pipelines.get(p, quad);
            assert!(made.wait(Duration::from_secs(20)).is_none());
            made.failed().expect("a reason").to_owned()
        };
        let target = Graphics { targets: drawing_to(&[DXGI_FORMAT_R8G8B8A8_UNORM]), ..depth_alone() };
        assert_eq!(why(&described(77, None, depth_alone()), false), "no finished vertex program 000000000000004d in the pack");
        assert_eq!(why(&described(V_TRIANGLE, Some(P_TAKING), target.clone()), true), "no finished quad mask pixel program 0000000000000004 in the pack");
        assert_eq!(
            why(&described(V_TRIANGLE, Some(P_TAKING), target.clone()), false),
            "vertex 0000000000000002 with pixel 0000000000000004: the pixel program takes texcoord0 (row 1, xy), which nobody hands on"
        );
        assert!(why(&described(V_FORGOTTEN, None, depth_alone()), false).starts_with("vertex 0000000000000005: the card refuses it: "));
        let two_firsts = Pipeline { mesh: Some(M_TRIANGLE), ..described(V_TRIANGLE, None, depth_alone()) };
        assert!(why(&two_firsts, false).contains("neither a compute program nor"));
        assert!(why(&Pipeline { graphics: None, ..described(V_TRIANGLE, None, target) }, false).contains("neither a compute program nor"));
        let stats = pipelines.stats();
        assert_eq!((stats.made, stats.failed, stats.waiting), (0, 6, 0));
        // A refusal is an answer like any other: asked for again it is the same.
        assert_eq!(why(&two_firsts, false), why(&two_firsts, false));
        assert_eq!(pipelines.stats().failed, 6);

        // Nobody makes these: a wait ends by itself, and with the renderer.
        let idle = Pipelines::new(&device, pack, 0).unwrap();
        let never = idle.get(&described(V_TRIANGLE, None, depth_alone()), false);
        assert!(never.wait(Duration::from_millis(5)).is_none() && never.failed().is_none());
        assert!(!never.set(&Card::new(device).list));
        drop(idle);
        assert_eq!(never.failed(), Some("given up: the renderer ends"));
        assert!(never.wait(Duration::from_secs(20)).is_none());
    }

    #[test]
    fn what_the_driver_refuses_for_a_moment_is_there_soon_after() {
        // (A program of its own: other tests run beside this one.)
        const V_MOMENT: u64 = 0x77;
        let (Some(device), Some(code)) = (device(), compiled("vs_6_0", TRIANGLE)) else { return };
        let words = Data { words: vec![[1, 1, 0, 3]], ..Data::of(VERTEX) }.written();
        let pack = Arc::new(pack("moment", &[(V_MOMENT, 1, 0, words, code)]));
        let of = described(V_MOMENT, None, depth_alone());
        assert!(may_pass("x: the card refuses it: Not enough memory (0x8007000E)") && !may_pass("x: the card refuses it: wrong (0x80070057)"));
        assert!(!may_pass("x: this card goes without it"));
        for (times, comes) in [(2, true), (u8::MAX, false)] {
            *lock(&REFUSED) = Some((V_MOMENT, times));
            let pipelines = Pipelines::new(&device, pack.clone(), 1).unwrap();
            let began = Instant::now();
            let made = pipelines.get(&of, false);
            // A draw goes on without it at once, and asks for it again and again.
            assert!(made.wait(Duration::from_secs(20)).is_none() && made.failed().is_none() && began.elapsed() < Duration::from_secs(10));
            if !comes {
                // (Without the long waits: each time its time has come.)
                while made.failed().is_none() && began.elapsed() < Duration::from_secs(20) {
                    made.again.store(0, Ordering::Release);
                    let _ = pipelines.get(&of, false);
                    std::thread::sleep(Duration::from_millis(2));
                }
                assert!(made.failed().is_some_and(|why| why.contains("a test's")) && usize::from(made.tries.load(Ordering::Acquire)) == AGAIN.len() + 1);
                continue;
            }
            while made.state().is_none() && began.elapsed() < Duration::from_secs(20) {
                let _ = pipelines.get(&of, false);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(made.state().is_some() && made.failed().is_none() && began.elapsed() >= AGAIN[0] + AGAIN[1]);
            assert_eq!((made.tries.load(Ordering::Acquire), pipelines.stats().waiting), (2, 0));
        }
        *lock(&REFUSED) = None;
    }

    #[test]
    fn what_the_driver_gave_up_on_after_long_is_not_tried_again() {
        use super::super::compiled::{Compiled, card};
        let (Some(device), Some(pack)) = (device(), small_pack("long")) else { return };
        let at = std::env::temp_dir().join(format!("clancy_pc_gave_up_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).unwrap();
        let head = card(&device).expect("the card");
        let open = || {
            let kept = Compiled::open(&at, card(&device).expect("the card")).expect("the files");
            Pipelines::with(&device, pack.clone(), 0, Some(kept)).unwrap().without(Some(Broken::open(&at, &head)))
        };
        let refused = described(V_FORGOTTEN, None, depth_alone());
        let pipelines = open();
        // Refused at once it is asked for again: that may have been anything.
        assert!(pipelines.keep(&refused, false).unwrap_err().contains("refuses it"));
        let (what, name) = pipelines.missing(&refused, false).unwrap();
        assert!(what == Missing::Whole && !pipelines.broken().unwrap().has(name));
        AT_ONCE.set(true);
        assert!(pipelines.keep(&refused, false).unwrap_err().contains("refuses it"));
        AT_ONCE.set(false);
        assert!(pipelines.missing(&refused, false).unwrap().0 == Missing::Never && !pipelines.keep(&refused, false).unwrap());
        drop(pipelines);
        assert!(open().missing(&refused, false).unwrap().0 == Missing::Never, "nor by the next start");
        let _ = std::fs::remove_dir_all(&at);
    }

    #[test]
    fn where_the_driver_cannot_compile_one_of_ours_the_packs_own_runs() {
        use super::super::compiled::{Compiled, card};
        use super::super::bindings::tests::COMPUTE;
        const RENEWED: u64 = 0x0e90_505e_ff27_4aa4;
        let Some(device) = device() else { return };
        let ours = include_bytes!("../../shaders/programs/0e90505eff274aa4.dxil");
        // (The same in all but its mark: it declares the same.)
        let mut own = ours.to_vec();
        own[4] ^= 1;
        let pack = Arc::new(pack("own", &[(RENEWED, 3, 0, Data::of(COMPUTE).written(), own.clone())]));
        let at = std::env::temp_dir().join(format!("clancy_pc_own_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).unwrap();
        let head = card(&device).expect("the card");
        let kept = Compiled::open(&at, card(&device).expect("the card")).expect("the files");
        let pipelines = Pipelines::with(&device, pack.clone(), 0, Some(kept)).unwrap().without(Some(Broken::open(&at, &head)));
        let of = Pipeline { compute: Some(RENEWED), mesh: None, vertex: None, pixel: None, graphics: None };
        let recipe = pipelines.shared.recipe(&of, false).unwrap().1;
        let broken = pipelines.broken().unwrap();
        let (code, _, name, is) = recipe.code(&pack, Some(broken)).unwrap();
        assert!(*code == *ours && !is);
        broken.add(name, "compute 0e90505eff274aa4");
        let (code, _, other, is) = recipe.code(&pack, Some(broken)).unwrap();
        assert!(*code == *own && other != name && is && recipe.is_own(&pack, Some(broken)));
        assert_eq!(pipelines.missing(&of, false).unwrap(), (Missing::Whole, other), "it is one to be made");
        // That one on the list, too: there is nothing behind it.
        broken.add(other, "compute 0e90505eff274aa4");
        assert!(pipelines.missing(&of, false).unwrap().0 == Missing::Never);
        let _ = std::fs::remove_dir_all(&at);
    }

    #[test]
    fn where_the_driver_refuses_a_program_its_plain_form_runs() {
        use super::super::compiled::{Compiled, card};
        const NO_CONSTANTS: &str = "float4 main(uint i : SV_VertexID) : SV_Position { return float4(i & 1, i >> 1, 0.5, 1); }";
        let (Some(device), Some(usual), Some(plain)) = (device(), compiled("vs_6_0", TRIANGLE), compiled("vs_6_0", NO_CONSTANTS)) else { return };
        // (The usual form reads constants its bindings say nothing of.)
        let form = |form, bindings, code: &[u8]| (V_FORGOTTEN, 1, form, bindings, code.to_vec());
        let pack = Arc::new(pack("plain", &[form(0, Data::of(VERTEX).written(), &usual), form(3, Vec::new(), &plain)]));
        let at = std::env::temp_dir().join(format!("clancy_pc_plain_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).unwrap();
        let head = card(&device).expect("the card");
        let open = |threads| {
            let kept = Compiled::open(&at, card(&device).expect("the card")).expect("the files");
            Pipelines::with(&device, pack.clone(), threads, Some(kept)).unwrap().without(Some(Broken::open(&at, &head)))
        };
        let of = described(V_FORGOTTEN, None, depth_alone());
        // In play: the draw gets its pipeline at the first try.
        let pipelines = open(1);
        let made = pipelines.get(&of, false);
        assert!(made.wait(Duration::from_secs(20)).is_some(), "{:?}", made.failed());
        let recipe = pipelines.shared.recipe(&of, false).unwrap().1;
        let (code, .., is) = recipe.code(&pack, pipelines.broken()).unwrap();
        assert!(*code == *plain && is && pipelines.stats().failed == 0);
        drop((made, pipelines));
        // Before play, and from the next start on: the usual one is not asked for again.
        for list in [true, false] {
            if !list {
                let _ = std::fs::remove_dir_all(&at);
                std::fs::create_dir_all(&at).unwrap();
            }
            let pipelines = open(0);
            assert_eq!(recipe.code(&pack, pipelines.broken()).unwrap().3, list);
            pipelines.keep(&of, false).unwrap();
            assert!(recipe.is_own(&pack, pipelines.broken()) && pipelines.missing(&of, false).unwrap().0 != Missing::Never);
        }
        let _ = std::fs::remove_dir_all(&at);
    }

    #[test]
    fn no_draw_waits_for_what_the_driver_is_never_done_with() {
        let (Some(device), Some(pack)) = (device(), small_pack("stuck")) else { return };
        let pipelines = Pipelines::new(&device, pack, 0).unwrap();
        let made = pipelines.get(&described(V_TRIANGLE, None, depth_alone()), false);
        assert!(made.stuck().is_none(), "nobody is at it");
        assert!(made.begin() && made.stuck().is_none(), "it has only just begun");
        let long = STUCK.as_millis() as u64 + 1000;
        made.since.store(clock() - long, Ordering::Release);
        assert_eq!(made.stuck().as_deref(), Some("vertex 0000000000000002"));
        made.finish(Err("at last".into()));
        assert!(made.stuck().is_none() && made.failed().is_some());
    }

    const SIZE: u32 = 4;

    /// A depth target of four by four pixels and a queue to draw to it.
    struct Card {
        device: ID3D12Device,
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList6,
        fence: ID3D12Fence,
        depth: ID3D12Resource,
        view: ID3D12DescriptorHeap,
        /// Those the programs see: empty, but every root signature of ours wants them set.
        heaps: [Option<ID3D12DescriptorHeap>; 2],
        back: ID3D12Resource,
        place: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
        /// What a mesh pipeline gives its place to ([`super::super::rest`]).
        plain: Option<ID3D12PipelineState>,
    }

    impl Card {
        fn new(device: ID3D12Device) -> Self {
            // SAFETY: plain creations on a live device; the descriptions live through their calls.
            unsafe {
                let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                let list: ID3D12GraphicsCommandList6 = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
                list.Close().unwrap();
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: u64::from(SIZE),
                    Height: SIZE,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_D32_FLOAT,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
                    ..Default::default()
                };
                let clear = D3D12_CLEAR_VALUE { Format: desc.Format, Anonymous: D3D12_CLEAR_VALUE_0 { DepthStencil: D3D12_DEPTH_STENCIL_VALUE { Depth: 1.0, Stencil: 0 } } };
                let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
                let mut depth: Option<ID3D12Resource> = None;
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_DEPTH_WRITE, Some(&clear), &mut depth).unwrap();
                let depth = depth.unwrap();
                let heap = |kind, flags| device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC { Type: kind, NumDescriptors: 1, Flags: flags, NodeMask: 0 }).unwrap();
                let view = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, D3D12_DESCRIPTOR_HEAP_FLAG_NONE);
                let heaps = [D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER].map(|kind| Some(heap(kind, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE)));
                device.CreateDepthStencilView(&depth, None, view.GetCPUDescriptorHandleForHeapStart());
                let (mut place, mut total) = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(), 0);
                device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut place), None, None, Some(&mut total));
                let back = buffer(&device, D3D12_HEAP_TYPE_READBACK, total, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST).unwrap();
                let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
                Self { device, queue, allocator, list, fence, depth, view, heaps, back, place, plain: None }
            }
        }

        /// The depths of the picture after a clear to 1 and one draw of three vertices (or one mesh), with the words set by the plan.
        fn draw(&self, made: &Made, mesh: bool, word: impl Fn(Source) -> u32) -> [[f32; SIZE as usize]; SIZE as usize] {
            assert!(made.wait(Duration::from_secs(20)).is_some(), "{:?}", made.failed());
            // SAFETY: a list of ours, run and waited for before anything it uses goes.
            unsafe {
                self.allocator.Reset().unwrap();
                self.list.Reset(&self.allocator, None).unwrap();
                assert!(made.set(&self.list));
                self.list.SetDescriptorHeaps(&self.heaps);
                self.list.SetGraphicsRootSignature(made.signature.as_ref());
                for stage in &made.plan.stages {
                    let Some(words) = &stage.words else { continue };
                    let WordsAt::Constants { param } = words.at else { panic!("no room for a few words?") };
                    // (What no program asks for is nonsense, so that one that reads it is seen.)
                    let mut values = vec![0xdead_beef_u32; words.count as usize];
                    words.from.iter().for_each(|&(at, from)| values[at as usize] = word(from));
                    self.list.SetGraphicsRoot32BitConstants(param, words.count, values.as_ptr().cast(), 0);
                }
                let mut rest = super::super::rest::Rest::default();
                rest.has(made.state().filter(|_| mesh));
                rest.off(&self.list, self.plain.as_ref());
                let view = self.view.GetCPUDescriptorHandleForHeapStart();
                self.list.ClearDepthStencilView(view, D3D12_CLEAR_FLAG_DEPTH, 1.0, 0, None);
                self.list.OMSetRenderTargets(0, None, false, Some(&view));
                self.list.RSSetViewports(&[D3D12_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: SIZE as f32, Height: SIZE as f32, MinDepth: 0.0, MaxDepth: 1.0 }]);
                self.list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: SIZE as i32, bottom: SIZE as i32 }]);
                if mesh {
                    rest.on(&self.list);
                    self.list.DispatchMesh(1, 1, 1);
                    rest.off(&self.list, self.plain.as_ref());
                } else {
                    self.list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    self.list.DrawInstanced(3, 1, 0, 0);
                }
                self.list.ResourceBarrier(&[transition(&self.depth, D3D12_RESOURCE_STATE_DEPTH_WRITE, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&self.back),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: self.place },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&self.depth),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                self.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                self.list.ResourceBarrier(&[transition(&self.depth, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_DEPTH_WRITE)]);
                self.list.Close().unwrap();
                self.queue.ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
                let value = self.fence.GetCompletedValue() + 1;
                self.queue.Signal(&self.fence, value).unwrap();
                // (Without an event the call itself waits.)
                self.fence.SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default()).unwrap();
                self.device.GetDeviceRemovedReason().unwrap();
                let at = mapped(&self.back).unwrap() as *const f32;
                let picture = std::array::from_fn(|y| std::array::from_fn(|x| at.add(y * self.place.Footprint.RowPitch as usize / 4 + x).read()));
                self.back.Unmap(0, None);
                picture
            }
        }
    }

    /// If the driver crashes in there, the log can say with which pipeline.
    #[test]
    fn a_crash_can_say_which_pipeline_was_being_set() {
        let (Some(device), Some(pack)) = (device(), small_pack("being-set")) else { return };
        let pipelines = Pipelines::new(&device, pack, 2).unwrap();
        let made = pipelines.get(&described(V_TRIANGLE, None, depth_alone()), false);
        assert!(made.wait(Duration::from_secs(20)).is_some(), "{:?}", made.failed());
        let card = Card::new(device.clone());
        // SAFETY (all of them): asked and answered while it is being set.
        let words = || being_set().map(|b| unsafe { b.words() });
        let meanwhile = || {
            let mut said = None;
            made.while_set(|| said = words());
            said.expect("it is being set")
        };
        assert!(words().is_none());
        let before = meanwhile();
        assert!(before.contains("never set before") && before.contains(&format!("{:032x}", made.name)), "{before}");
        // SAFETY: a list of ours that never runs.
        unsafe {
            card.list.Reset(&card.allocator, None).unwrap();
            assert!(made.set(&card.list));
            card.list.Close().unwrap();
        }
        assert!(words().is_none(), "it is over");
        assert!(meanwhile().contains("first set 0."), "{}", meanwhile());
    }

    /// Drawn on the card: the words go where the plan says, a rectangle of three corners is drawn whole, and the quad mask leaves out the
    /// pixels it should, behind each kind of first stage.
    #[test]
    fn rectangles_are_whole_and_the_quad_mask_leaves_pixels_out() {
        let (Some(device), Some(pack)) = (device(), small_pack("drawn")) else { return };
        complaints(&device);
        let pipelines = Pipelines::new(&device, pack, 2).unwrap();
        let mut card = Card::new(device.clone());
        let word = |mask: u32| move |from| match from {
            Source::Constant { slot: 1, dword: 3 } => 0.25f32.to_bits(),
            Source::QuadMask => mask,
            Source::Zero => 0,
            other => panic!("{other:?}"),
        };
        let rectangle = |vertex| described(vertex, None, Graphics { topology: TOPOLOGY_RECTANGLES, ..depth_alone() });
        let mesh = Pipeline { compute: None, mesh: Some(M_TRIANGLE), vertex: None, pixel: None, graphics: Some(depth_alone()) };
        let kinds = [(described(V_TRIANGLE, None, depth_alone()), false), (rectangle(V_CORNERS), false), (mesh, true)];
        // As a triangle the three corners leave a part of the picture empty: what the geometry stage is for.
        let half = card.draw(&pipelines.get(&described(V_CORNERS, None, depth_alone()), false), false, word(0));
        assert!(half.iter().flatten().filter(|&&d| d == 1.0).count() >= 6, "{half:?}");
        for (p, is_mesh) in &kinds {
            assert_eq!(card.draw(&pipelines.get(p, false), *is_mesh, word(0)), [[0.25; 4]; 4]);
            for mask in 0..16u32 {
                let want: [[f32; 4]; 4] = std::array::from_fn(|y| std::array::from_fn(|x| if mask >> (x & 1 | (y & 1) << 1) & 1 != 0 { 0.25 } else { 1.0 }));
                assert_eq!(card.draw(&pipelines.get(p, true), *is_mesh, word(mask)), want, "mask {mask:04b}");
            }
        }
        // The same picture where the mesh pipeline gives its place to a plain one before and behind the draw.
        card.plain = Some(super::super::rest::make(&device).unwrap());
        assert_eq!(card.draw(&pipelines.get(&kinds[2].0, false), true, word(0)), [[0.25; 4]; 4]);
        assert_eq!(complaints(&device), Vec::<String>::new());
    }

    /// Whichever three of a rectangle's corners the engine gives, and in whatever order: all of it is drawn, with the right values at every pixel, and
    /// it faces as the three do. Three that are no such corners, or lie at different distances, stay the triangle they are.
    #[test]
    fn a_rectangles_fourth_corner_follows_from_any_three() {
        // The word: which corner each vertex is, two bits a vertex; 256: the third lies further in; 512: it lies further away.
        const BOTH: &str = "cbuffer W : register(b0) { uint4 w[1]; };
            struct V { float4 at : SV_Position;
            #ifdef COLOUR
                COLOUR colour : COLOR0;
            #endif
            #ifdef FIRST
                FIRST first : TEXCOORD0;
            #endif
            #ifdef SECOND
                SECOND second : TEXCOORD1;
            #endif
            };
            void spread(float2 c, out float2 v) { v = c; }
            void spread(float2 c, out float4 v) { v = float4(c, 1 - c); }
            float2 back(float2 v) { return v; }
            float2 back(float4 v) { return (v.xy + 1 - v.zw) / 2; }
            float depth(float2 c) { return 0.1 + 0.5 * c.x + 0.25 * c.y; }
            V corner(uint n : SV_VertexID) {
                const uint which = w[0].y >> 2 * n & 3;
                float2 c = float2(which & 1, which >> 1);
                if (n == 2 && (w[0].y & 256) != 0) c = c / 2 + 0.25;
                const float far = n == 2 && (w[0].y & 512) != 0 ? 2 : 1;
                V v;
                v.at = far * float4(2 * c.x - 1, 1 - 2 * c.y, depth(c), 1);
            #ifdef COLOUR
                spread(c, v.colour);
            #endif
            #ifdef FIRST
                spread(c, v.first);
            #endif
            #ifdef SECOND
                spread(c, v.second);
            #endif
                return v;
            }
            float pixel(V v) : SV_Depth {
                float2 c = 0; float n = 0;
            #ifdef COLOUR
                c += back(v.colour); ++n;
            #endif
            #ifdef FIRST
                c += back(v.first); ++n;
            #endif
            #ifdef SECOND
                c += back(v.second); ++n;
            #endif
                return depth(c / n);
            }";
        // What the vertex programs of the game's hand on. (The first of them nothing but the place, so the depth is that one's.)
        const KINDS: [&str; 5] = [
            "",
            "#define FIRST float2",
            "#define FIRST float4",
            "#define FIRST float4\n#define SECOND float4",
            "#define COLOUR float4\n#define FIRST float2",
        ];
        let Some(device) = device() else { return };
        let mut programs = Vec::new();
        for (values, hash) in KINDS.iter().zip((10..).step_by(2)) {
            // (One of the two is the program, by its name.)
            let source = |entry: &str| format!("{values}\n{}", BOTH.replace(entry, "main("));
            let Some(vertex) = compiled("vs_6_0", &source("corner(")) else { return };
            programs.push((hash, 1, 0, Data { words: vec![[1, 1, 0, 3]], ..Data::of(VERTEX) }.written(), vertex));
            if !values.is_empty() {
                programs.push((hash + 1, 2, 0, Data::of(PIXEL).written(), compiled("ps_6_0", &source("pixel(")).unwrap()));
            }
        }
        complaints(&device);
        let pipelines = Pipelines::new(&device, Arc::new(pack("corners", &programs)), 2).unwrap();
        let card = Card::new(device.clone());
        let near = |a: [[f32; 4]; 4], b: [[f32; 4]; 4]| a.iter().flatten().zip(b.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-5);
        let orders: Vec<[u32; 3]> = (0..64).map(|n| [n & 3, n >> 2 & 3, n >> 4]).filter(|[a, b, c]| a != b && b != c && a != c).collect();
        assert_eq!(orders.len(), 24);
        for (values, hash) in KINDS.iter().zip((10..).step_by(2)) {
            let of = |topology| {
                let mut g = Graphics { topology, ..depth_alone() };
                g.rasterizer.CullMode = D3D12_CULL_MODE_BACK;
                pipelines.get(&described(hash, (!values.is_empty()).then_some(hash + 1), g), false)
            };
            let (rectangles, triangles) = (of(TOPOLOGY_RECTANGLES), of(D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE.0));
            for order in &orders {
                let draw = |with: &Arc<Made>, more: u32| {
                    let word = order[0] | order[1] << 2 | order[2] << 4 | more;
                    card.draw(with, false, |from| match from {
                        Source::Constant { slot: 1, dword: 3 } => word,
                        Source::QuadMask | Source::Zero => 0,
                        other => panic!("{other:?}"),
                    })
                };
                // (Its rows go down, so it turns to the right if this is more than nothing.)
                let [a, b, c] = order.map(|n| [n & 1, n >> 1].map(|n| n as i32));
                let front = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) > 0;
                let at = |n: usize| (n as f32 + 0.5) / 4.0;
                let want = std::array::from_fn(|y| std::array::from_fn(|x| if front { 0.1 + 0.5 * at(x) + 0.25 * at(y) } else { 1.0 }));
                let got = draw(&rectangles, 0);
                assert!(near(got, want), "{values:?}, corners {order:?}: {got:?}, not {want:?}");
                for more in [256, 512] {
                    let (got, want) = (draw(&rectangles, more), draw(&triangles, more));
                    assert!(near(got, want), "{values:?}, corners {order:?} and {more}: {got:?}, not {want:?}");
                    assert_eq!(got.iter().flatten().any(|&d| d != 1.0), front, "{values:?}, corners {order:?} and {more}: {got:?}");
                }
            }
        }
        assert_eq!(complaints(&device), Vec::<String>::new());
    }

    /// What [`values::misfit`] says is what D3D12 says, on the card and in software; and what it takes gets the values it asks for, also
    /// where they lie in other places than they are taken from.
    #[test]
    fn values_are_matched_as_d3d12_matches_them() {
        // Handed on: A in row 1, B and C side by side in row 2, a whole number in row 3.
        const CORNER: &str = "struct V { float4 at : SV_Position; float4 a : A; float2 b : B; float2 c : C; nointerpolation uint id : ID; };
            V corner(uint n) { V v; v.at = float4(n == 2 ? 3 : -1, n == 1 ? -3 : 1, 0.5, 1); v.a = float4(0.1, 0.2, 0.3, 0.4); v.b = float2(0.5, 0.55); v.c = float2(0.6, 0.65); v.id = 7; return v; }";
        let vertex = format!("{CORNER} V main(uint n : SV_VertexID) {{ return corner(n); }}");
        let mesh = format!(
            "{CORNER} [outputtopology(\"triangle\")] [numthreads(1, 1, 1)] void main(out vertices V v[3], out indices uint3 t[1]) {{
                SetMeshOutputCounts(3, 1); t[0] = uint3(0, 1, 2); for (uint n = 0; n < 3; ++n) v[n] = corner(n); }}"
        );
        // What a pixel program takes, what it writes as the depth, and that depth behind the vertex and behind the mesh program. None: they
        // do not go together.
        const REFUSED: Option<f32> = None;
        let pixels = [
            ("float4 a : A", "a.y", Some(0.2), Some(0.2)),
            ("float4 a : A, float2 b : B, float2 c : C, nointerpolation uint id : ID", "c.y", Some(0.65), Some(0.65)),
            // Fewer components than are handed on.
            ("float2 a : A", "a.y", Some(0.2), REFUSED),
            ("float c : C", "c", REFUSED, REFUSED),
            // More.
            ("float4 a : A, float4 b : B", "b.y", REFUSED, REFUSED),
            // In another row; in another row and other columns.
            ("float2 b : B", "b.y", REFUSED, Some(0.55)),
            ("float2 c : C", "c.y", REFUSED, Some(0.65)),
            ("nointerpolation uint id : ID, float2 b : B", "id / 16.0 + b.x / 2", REFUSED, Some(0.6875)),
            // Of another kind: signed, or not as exact.
            ("float4 a : A, float2 b : B, float2 c : C, nointerpolation int id : ID", "id / 16.0", REFUSED, REFUSED),
            ("float4 a : A, min16float2 b : B", "b.y", REFUSED, REFUSED),
            // Not handed on, or only behind one of the two.
            ("float d : D", "d", REFUSED, REFUSED),
            ("uint layer : SV_RenderTargetArrayIndex", "layer + 0.5", REFUSED, REFUSED),
            ("uint triangle_ : SV_PrimitiveID", "triangle_ + 0.75", Some(0.75), REFUSED),
            ("bool front : SV_IsFrontFace", "front ? 0.25 : 0.75", Some(0.75), Some(0.75)),
            ("float3 place : SV_Barycentrics", "(place.x + place.y + place.z) / 2", Some(0.5), Some(0.5)),
        ];
        let sources = pixels.map(|(takes, value, ..)| format!("float main(float4 at : SV_Position, {takes}) : SV_Depth {{ return {value}; }}"));
        let (Some(card), Some(vertex), Some(mesh)) = (device(), compiled("vs_6_0", &vertex), compiled("ms_6_5", &mesh)) else { return };
        let mut programs = vec![(1, 1, 0, Data::of(VERTEX).written(), vertex), (2, 4, 0, Data::of(MESH).written(), mesh)];
        programs.extend(sources.iter().zip(10..).map(|(source, hash)| (hash, 2, 0, Data::of(PIXEL).written(), compiled("ps_6_1", source).unwrap())));
        let pack = Arc::new(pack("matched", &programs));
        for device in [card, software_device()] {
            let card = Card::new(device.clone());
            let idle = Pipelines::new(&device, pack.clone(), 0).unwrap();
            for (&(takes, _, behind_vertex, behind_mesh), hash) in pixels.iter().zip(10..) {
                let after = |vertex, mesh| Pipeline { compute: None, mesh, vertex, pixel: Some(hash), graphics: Some(depth_alone()) };
                for (p, want) in [(after(Some(1), None), behind_vertex), (after(None, Some(2)), behind_mesh)] {
                    let is_mesh = p.mesh.is_some();
                    let made = idle.get(&p, false);
                    let recipe = made.recipe.as_ref().unwrap();
                    let (Pixel::Of(pixel), first) = (&recipe.programs.pixel, &recipe.programs.first) else { panic!() };
                    let ours = values::misfit(&values::handed_on(&first.code).unwrap(), &values::taken(&pixel.code).unwrap(), is_mesh);
                    made.finish(recipe.make_of(&idle.shared.device, &first.code, Some(&pixel.code), None));
                    let it = format!("{takes}, behind {}: we say {ours:?}, D3D12 {:?}", if is_mesh { "a mesh program" } else { "a vertex program" }, made.failed());
                    assert_eq!((ours.is_none(), made.state().is_some()), (want.is_some(), want.is_some()), "{it}");
                    if let Some(want) = want {
                        let drawn = card.draw(&made, is_mesh, |from| panic!("{from:?}"));
                        assert!(drawn.iter().flatten().all(|d| (d - want).abs() < 1e-4), "{it}: {drawn:?}");
                    }
                }
            }
        }
    }

    /// The program we embed is signed, takes the position alone and at the row the finished programs hand it on.
    #[test]
    fn the_quad_masks_program_is_its_sources_signed_and_takes_the_position_alone() {
        assert!(QUAD_MASK_SHADER.starts_with(b"DXBC") && QUAD_MASK_SHADER[4..20].iter().any(|&b| b != 0), "compiled with dxil.dll beside dxc.exe");
        let taken = values::taken(QUAD_MASK_SHADER).unwrap();
        assert_eq!(taken.iter().map(ToString::to_string).collect::<Vec<_>>(), ["sv_position0 (row 0, xyzw)"]);
        assert_eq!(QUAD_MASK_BINDINGS.word_count(), 4);
        let Some(again) = compiled("ps_6_0", include_str!("../../shaders/quad_mask.hlsl")) else { return };
        assert!(again == QUAD_MASK_SHADER, "shaders/quad_mask.dxil is not this source's compile: make it again as its header says");
    }

    // -------------------------------------------------------------------
    // With the game's files and on the card.
    // -------------------------------------------------------------------

    fn kind(p: &Pipeline, quad: bool) -> String {
        let Some(g) = &p.graphics else { return "compute".to_owned() };
        let first = if p.mesh.is_some() { "mesh" } else { "vertex" };
        let shape = match g.topology {
            TOPOLOGY_RECTANGLES => ", rectangles",
            TOPOLOGY_QUADS => ", quads",
            _ => "",
        };
        format!("{first}{}{shape}{}", if p.pixel.is_some() { " with pixel" } else { " alone" }, if quad { ", quad mask" } else { "" })
    }

    /// Whether the programs fit each other only in joined forms.
    fn joined_only(pack: &Pack, p: &Pipeline) -> bool {
        let (Some(first), Some(pixel)) = (p.mesh.and_then(|h| pack.find(h, Stage::Mesh)), p.pixel.and_then(|h| pack.find(h, Stage::Pixel))) else { return false };
        values::misfit(&values::handed_on(&first.code).unwrap(), &values::taken(&pixel.code).unwrap(), true).is_some()
    }

    /// `why` without what differs from pipeline to pipeline: its hashes.
    fn class(why: &str) -> String {
        why.split(' ').map(|w| if w.trim_end_matches([':', ',']).len() == 16 && w.bytes().take(16).all(|b| b.is_ascii_hexdigit()) { "*" } else { w }).collect::<Vec<_>>().join(" ")
    }

    /// How a run over some of the game's pipelines went.
    #[derive(Default)]
    struct Went {
        /// By kind: made, not made.
        kinds: BTreeMap<String, [usize; 2]>,
        /// By reason: how many, and the first few as they were told.
        failed: BTreeMap<String, (usize, Vec<String>)>,
        /// What the debug layer said of those that were made.
        said: BTreeMap<String, usize>,
        /// Those made, each counted once.
        made: u64,
        milliseconds: f64,
        longest: f64,
    }

    impl Went {
        fn print(&self, began: Instant) {
            let [made, not] = [0, 1].map(|i| self.kinds.values().map(|k| k[i]).sum::<usize>());
            println!("{made} made and {not} not in {:.1?}; the threads were at it for {:.0} ms, {:.1} ms each, the slowest {:.0} ms", began.elapsed(), self.milliseconds, self.milliseconds / self.made.max(1) as f64, self.longest);
            self.kinds.iter().for_each(|(k, [made, not])| println!("  {k}: {made} made, {not} not"));
            for (class, (n, some)) in &self.failed {
                println!("not made, {n}: {class}\n    such as {}", some.join("\n    or      "));
            }
            self.said.iter().for_each(|(what, n)| println!("the debug layer on those made, {n}: {}", what.chars().take(260).collect::<String>()));
        }
    }

    fn watched() -> bool {
        std::env::var_os("CLANCY_NATIVE_D3D_DEBUG").is_some()
    }

    /// Makes `these` on eight threads and adds how it went.
    fn make(device: &ID3D12Device, pack: &Arc<Pack>, these: &[(&Pipeline, bool)], went: &mut Went) {
        let most = Duration::from_secs(120);
        let pipelines = Pipelines::new(device, pack.clone(), 8).unwrap();
        let made: Vec<Arc<Made>> = these.iter().map(|(p, quad)| pipelines.prepare(p, *quad)).collect();
        for ((p, quad), made) in these.iter().zip(&made) {
            let is_made = made.wait(most).is_some();
            went.kinds.entry(kind(p, *quad)).or_default()[usize::from(!is_made)] += 1;
        }
        let stats = pipelines.stats();
        went.made += stats.made;
        went.milliseconds += stats.milliseconds;
        went.longest = went.longest.max(stats.longest_milliseconds);
        complaints(device).into_iter().for_each(|s| *went.said.entry(s).or_default() += 1);
        // (The debug layer does not say of whom it speaks: what the card refused is made once more, each alone.)
        let again = Pipelines::new(device, pack.clone(), 1).unwrap();
        for ((p, quad), made) in these.iter().zip(&made).filter(|m| m.1.state().is_none()) {
            let mut why = made.failed().unwrap_or("not made in two minutes").to_owned();
            if watched() && why.contains("the card refuses it") {
                again.get(p, *quad).wait(most);
                complaints(device).iter().for_each(|s| why = format!("{why} | {s}"));
            }
            let e = went.failed.entry(class(&why)).or_default();
            e.0 += 1;
            if e.1.len() < 4 {
                e.1.push(why);
            }
        }
    }

    /// The device a run is on: the card, or Windows' own in software (`CLANCY_NATIVE_WARP`, 1 or 0, against what the run takes by itself).
    ///
    /// What makes a pipeline right or wrong (its root signature, its programs, how they fit, its state) D3D12 checks by itself before the
    /// driver sees it, so the software device tells it as well, in a twentieth of the time. And it leaves nothing on the disk: the driver
    /// keeps every pipeline it makes, some 80 KB each, which for all of the game's are many gigabytes nobody reads again. What it cannot
    /// make are the 1,230 compute programs that want waves of 32: it has waves of 4.
    fn chosen_device(software: bool) -> ID3D12Device {
        // (Also for the software device: it turns the debug layer on where that is asked for.)
        let device = device().expect("a D3D12 device");
        let software = std::env::var("CLANCY_NATIVE_WARP").map_or(software, |v| v != "0");
        let device = if software { software_device() } else { device };
        // SAFETY: plain questions.
        let on = unsafe { factory().EnumAdapterByLuid::<IDXGIAdapter1>(device.GetAdapterLuid()).unwrap().GetDesc1().unwrap() };
        println!("on {}", String::from_utf16_lossy(&on.Description).trim_end_matches('\0'));
        device
    }

    fn factory() -> IDXGIFactory4 {
        // SAFETY: a plain creation.
        unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.unwrap()
    }

    fn software_device() -> ID3D12Device {
        let mut made: Option<ID3D12Device> = None;
        // SAFETY: plain creations.
        unsafe { D3D12CreateDevice(&factory().EnumWarpAdapter::<IDXGIAdapter1>().unwrap(), windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0, &mut made) }.unwrap();
        made.unwrap()
    }

    /// The pairs that do not fit as they are, given to D3D12 all the same: it takes none of them. So our own look at the values refuses
    /// nothing that would have worked, and the software device does tell a wrong pipeline from a right one.
    #[test]
    #[ignore = "needs the pack and the list of the game's pipelines"]
    fn what_does_not_fit_d3d12_refuses_too() {
        let device = chosen_device(true);
        let pack = Arc::new(Pack::open(&real()).unwrap());
        let pipelines = Pipelines::new(&device, pack.clone(), 0).unwrap();
        let (mut asked, mut taken) = (std::collections::BTreeSet::new(), Vec::new());
        for p in created::pipelines(&created::real()).unwrap() {
            if asked.contains(&(p.mesh, p.pixel)) || !joined_only(&pack, &p) {
                continue;
            }
            asked.insert((p.mesh, p.pixel));
            for (quad, stage) in [(false, Stage::Pixel), (true, Stage::Quad)] {
                let made = pipelines.get(&p, quad);
                let recipe = made.recipe.as_ref().unwrap();
                let (first, pixel) = (pack.find(p.mesh.unwrap(), Stage::Mesh).unwrap(), pack.find(p.pixel.unwrap(), stage).unwrap());
                if recipe.make_of(&pipelines.shared.device, &first.code, Some(&pixel.code), None).is_ok() {
                    taken.push(recipe.programs.to_string());
                }
            }
        }
        println!("{} pairs, of which D3D12 takes {}: {taken:?}", asked.len(), taken.len());
        assert!(!asked.is_empty() && taken.is_empty());
    }

    /// The raw forms beside a pack bind what the usual ones do, some with the count of the frames beside it, and the card takes them.
    #[test]
    #[ignore = "needs the pack, and render.raw.pack beside it"]
    fn the_card_takes_every_raw_form() {
        use super::super::pack::raw_of;
        let device = chosen_device(false);
        let raw = real().with_file_name("render.raw.pack");
        let forms: Vec<u64> = Pack::open(&raw).unwrap().programs().map(|(hash, _)| hash).collect();
        let pack = Arc::new(Pack::open(&real()).unwrap().with_raw(&raw));
        let pipelines = Pipelines::new(&device, pack.clone(), 2).unwrap();
        for hash in forms {
            let [usual, own] = [hash, raw_of(hash)].map(|h| pack.program(h, Stage::Compute).unwrap());
            assert!(*usual.code != *own.code, "{hash:016x}");
            let mut bound = Bindings::clone(&own.bindings);
            bound.words.retain(|word| word.1 != Source::Frames);
            assert_eq!(bound, *usual.bindings, "{hash:016x} binds something else");
            let own = pipelines.get(&Pipeline { compute: Some(raw_of(hash)), mesh: None, vertex: None, pixel: None, graphics: None }, false);
            assert!(own.wait(Duration::from_secs(60)).is_some(), "{hash:016x}: {:?}", own.failed());
        }
    }

    /// (c) Some of each kind of the game's pipelines, one of each set of targets and blending, and every pair of programs that is joined.
    #[test]
    #[ignore = "needs the pack and the list of the game's pipelines; about a minute of the card"]
    fn a_sample_of_the_games_pipelines_is_made() {
        const OF_EACH_KIND: usize = 24;
        let device = chosen_device(false);
        let pack = Arc::new(Pack::open(&real()).unwrap());
        let all = created::pipelines(&created::real()).unwrap();
        let has = |p: &&Pipeline| Programs::of(&pack, p, false).is_ok();
        let mut kinds: BTreeMap<String, Vec<(&Pipeline, bool)>> = BTreeMap::new();
        let mut sample: Vec<(&Pipeline, bool)> = Vec::new();
        let (mut states, mut pairs) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
        for p in all.iter().filter(has) {
            for quad in [false, true] {
                if !(quad && p.compute.is_some()) {
                    kinds.entry(kind(p, quad)).or_default().push((p, quad));
                }
            }
            let Some(g) = &p.graphics else { continue };
            // (Words of a key: with the programs and what is not looked at here taken out of it.)
            let mut state = state();
            (state.blend, state.targets, state.depth_format, state.depth.DepthBoundsTestEnable) = (g.blend, g.targets, g.depth_format, g.depth.DepthBoundsTestEnable);
            if states.insert(key(&described(0, None, state), false)) {
                sample.push((p, false));
            }
            if !pairs.contains(&(p.mesh, p.pixel)) && joined_only(&pack, p) {
                pairs.insert((p.mesh, p.pixel));
                sample.extend([(p, false), (p, true)]);
            }
        }
        println!("{} sets of targets and blending, {} pairs that do not fit as they are", states.len(), pairs.len());
        for of in kinds.values() {
            sample.extend((0..OF_EACH_KIND.min(of.len())).map(|n| of[n * of.len() / OF_EACH_KIND.min(of.len())]));
        }
        let (began, mut went) = (Instant::now(), Went::default());
        make(&device, &pack, &sample, &mut went);
        went.print(began);
    }

    /// Every program of the pack that traces rays, on the card (the software device traces none).
    #[test]
    #[ignore = "needs a pack with programs that trace rays (`CLANCY_NATIVE_TEST_PACK`)"]
    fn the_programs_that_trace_rays_are_made() {
        let device = chosen_device(false);
        let pack = Arc::new(Pack::open(&real()).unwrap());
        let of = |hash| Pipeline { compute: Some(hash), mesh: None, vertex: None, pixel: None, graphics: None };
        let all: Vec<Pipeline> = pack.programs().filter(|&(hash, stage)| stage == Stage::Compute && pack.find(hash, stage).is_some_and(|p| !p.bindings.structures.is_empty())).map(|(hash, _)| of(hash)).collect();
        let these: Vec<(&Pipeline, bool)> = all.iter().map(|p| (p, false)).collect();
        println!("{} programs trace rays", these.len());
        let (began, mut went) = (Instant::now(), Went::default());
        make(&device, &pack, &these, &mut went);
        went.print(began);
        assert!(!these.is_empty());
    }

    /// The programs the pack has in a plain form too, in both forms on the card: the second has to fit what the first one binds.
    #[test]
    #[ignore = "needs a pack with plain forms (`CLANCY_NATIVE_TEST_PACK`)"]
    fn the_plain_forms_are_made() {
        let device = chosen_device(false);
        let pack = Arc::new(Pack::open(&real()).unwrap());
        let pipelines = Pipelines::new(&device, pack.clone(), 0).unwrap();
        let mut wrong = Vec::new();
        let these: Vec<(u64, Stage)> = pack.programs().filter(|&(hash, stage)| pack.plain(hash, stage).is_some()).collect();
        for &(hash, stage) in &these {
            assert!(stage == Stage::Compute);
            let recipe = pipelines.shared.recipe(&Pipeline { compute: Some(hash), mesh: None, vertex: None, pixel: None, graphics: None }, false).unwrap().1;
            let (usual, plain) = (pack.program(hash, stage).unwrap().code, pack.plain(hash, stage).unwrap());
            let took = [&usual, &plain].map(|code| {
                let began = Instant::now();
                let made = recipe.make_of(&pipelines.shared.device, code, None, None);
                wrong.extend(made.err().map(|why| format!("{hash:016x}: {why}")));
                began.elapsed().as_millis()
            });
            println!("{hash:016x}: usual {} bytes, {} ms; plain {} bytes, {} ms", usual.len(), took[0], plain.len(), took[1]);
        }
        assert!(!these.is_empty() && wrong.is_empty(), "{wrong:?}");
    }

    /// (d) All of the game's pipelines, on the software device. `CLANCY_NATIVE_PART=2/10`: the second tenth; `CLANCY_NATIVE_QUAD=1`: with the quad
    /// mask; `CLANCY_NATIVE_KIND=compute`: those of kinds that begin so; `CLANCY_NATIVE_EACH=programs`: one of each set of programs, `=states`: one of
    /// each graphics state with each set of targets a pixel program writes.
    ///
    /// The software device is not for everything. For some programs it needs half a minute and seven gigabytes, most of those mesh programs, and
    /// it goes on with its work behind the pipelines' making, so that a long run fills the memory: run it in parts. For the mesh programs the
    /// card is the better one (`CLANCY_NATIVE_WARP=0`), first each set of programs and then each state: what D3D12 looks at is how the programs fit
    /// their signature and each other, the state in itself, and the state against what the pixel program writes. (The driver keeps some
    /// 130 KB on the disk for each new set of programs.)
    #[test]
    #[ignore = "needs the pack and the list of the game's pipelines; minutes of all processors"]
    fn every_pipeline_of_the_game_is_made() {
        // (So many at a time: a state takes memory for as long as it is kept.)
        const AT_A_TIME: usize = 500;
        let asked = |name: &str| std::env::var(name).unwrap_or_default();
        let (quad, wanted, each) = (!asked("CLANCY_NATIVE_QUAD").is_empty(), asked("CLANCY_NATIVE_KIND"), asked("CLANCY_NATIVE_EACH"));
        let (part, of) = asked("CLANCY_NATIVE_PART").split_once('/').map_or((1, 1), |(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
        let device = chosen_device(true);
        let pack = Arc::new(Pack::open(&real()).unwrap());
        let all = created::pipelines(&created::real()).unwrap();
        let mut alike: BTreeMap<Vec<u8>, Vec<&Pipeline>> = BTreeMap::new();
        for (n, p) in all.iter().enumerate().filter(|(_, p)| !(quad && p.compute.is_some()) && kind(p, quad).starts_with(&wanted)) {
            let by = match &*each {
                "programs" => key(&Pipeline { graphics: None, ..p.clone() }, quad),
                "states" => {
                    let written = p.pixel.and_then(|h| pack.find(h, Stage::Pixel)).map(|p| values::handed_on(&p.code).unwrap());
                    let state = key(&Pipeline { compute: None, mesh: None, vertex: None, pixel: None, graphics: p.graphics.clone() }, quad);
                    [state, format!("{written:?} {}", p.mesh.is_some()).into_bytes()].concat()
                }
                _ => n.to_be_bytes().to_vec(),
            };
            alike.entry(by).or_default().push(p);
        }
        // Of those alike another one each time, so that of the rest (their states, their programs) all kinds get their turn.
        let chosen: Vec<(&Pipeline, bool)> = alike.values().enumerate().map(|(n, of)| (of[n % of.len()], quad)).collect();
        let these: Vec<(&Pipeline, bool)> = chosen.iter().skip(part - 1).step_by(of).copied().collect();
        println!("part {part} of {of}: {} of {} pipelines", these.len(), chosen.len());
        let (began, mut went) = (Instant::now(), Went::default());
        for some in these.chunks(AT_A_TIME) {
            make(&device, &pack, some, &mut went);
        }
        went.print(began);
    }
}
