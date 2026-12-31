//! The textures of the game's files, from their bytes to the slots that show them (`docs/PC_RENDER.md`, "The files' textures").
//!
//! The engine decides by itself which levels of a texture it wants, asks the storage queue for their bytes and writes the views. Where it kept
//! the address of the levels' memory it has a **handle** now ([`super::handles`]: the functions in which it took, grew and gave back that memory
//! are replaced for good). Here are the books of those handles ([`Files`]): which levels a texture has, which are on their way, which slots
//! show it.
//!
//! The levels a handle is to have next are a [`Change`]. The bytes of its reads land in buffers of ours; the thread that brings the last of one
//! lays the levels in it out in rows. When all are there, a texture for just these levels is filled by the card's copying queue: with the rows,
//! and with the levels the older one has already. Then the handle's slots are written anew, and the older texture goes when no list reads it.
//! So the picture never waits for a texture, and what it shows is always whole. Only work that would read one that is on its way, and may be done
//! only once, waits for it ([`Files::wait`]).
//!
//! A texture nobody shows any more stays on the card as long as there is room ([`Store`]): when the engine wants it again, nothing is read.
//!
//! The few textures the title fills itself lie in memory of its own, at an address. Their handles are ours alone ([`Files::plain`]); every time the
//! title says that it wrote one, what lies there becomes a new texture, which takes the place of the one before ([`Plain`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use clancy_native_formats::texture::Layout;
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Resource};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::GetCurrentProcess;

use super::fast::Map;
use super::files_card::{Capture, Captured, Card, Done, GIVE_EVERY, HostSnapshot, Job, Made, SNAPSHOT_FULL, Tex, Upload, Worker};
use super::slow::{self, On};
use super::files_tiles::{self as tiles, Key, Read, Rows};
use super::handles::{self, Content, CpuImage, HANDLE, Kind, Loaded, Range};
use super::host_cache;
use super::lend::Ranks;
use super::promise;

/// Whether the engine has a handle where it had an address.
pub(crate) use super::handles::is_handle;

/// Frames after which no list reads a slot any more that belonged to a handle the engine gave up.
const FRAMES: u64 = 6;
/// Of the card's memory, what textures nobody shows leave to everybody else at the least on cards with [`PLENTY`] or more.
const RESERVE: u64 = 1 << 30;
/// Lower bound when [`reserve`] scales down for cards smaller than [`PLENTY`].
const MIN_RESERVE: u64 = 384 << 20;
/// A card that has more than this leaves a third of what is beyond it, too.
const PLENTY: u64 = 12 << 30;
/// The same if Windows does not say how much there is: bytes of such textures.
const UNTOLD: u64 = 1 << 30;
/// Bytes of loaded textures that wait for a thread to lay them out. (Past it whoever brings one does it himself.)
const STAGED: usize = 256 << 20;
/// Memory for reads that is kept for the next ones, in blocks of two to the power of so much and more.
const BLOCKS: usize = 96 << 20;
const LEAST: u32 = 12;
const CLASSES: usize = 16;
/// How long the processor waits for a texture it wants to look into.
const LOOK: Duration = Duration::from_secs(2);
/// So often somebody looks after the textures in the title's memory ([`Files::look_over`]), at so many bytes of it at the most.
const ROUND: Duration = Duration::from_millis(250);
const ROUND_BYTES: u64 = 8 << 20;
/// Frames after which one of them that no slot shows is forgotten.
const ALONE: u64 = 600;
/// How much VRAM is left free for a texture that is being copied into its RAM snapshot while new textures arrive.
const CAPTURE_HEADROOM: u64 = 128 << 20;
/// How many bytes of textures leaving VRAM may wait in VRAM for their snapshot copy at the same time.
const CAPTURE_PENDING_MAX: u64 = 256 << 20;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tests: the card is through with a texture so long after its first bytes at the soonest (`CLANCY_NATIVE_RENDER_LATE_FILES`, milliseconds).
fn late_files() -> Duration {
    static LATE: OnceLock<Duration> = OnceLock::new();
    *LATE.get_or_init(|| Duration::from_millis(std::env::var("CLANCY_NATIVE_RENDER_LATE_FILES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0)))
}

/// A texture of the files as a view shows it.
#[derive(Clone)]
pub(crate) struct FileTexture {
    /// The view's words, with the levels as the texture has them.
    pub(crate) words: [u32; 10],
    /// (Whoever shows it holds the place it lies in.)
    there: Arc<Made>,
}

impl FileTexture {
    pub(crate) fn resource(&self) -> &ID3D12Resource {
        &self.there.resource
    }

    /// A table that all passes of a frame share has a view of it.
    pub(crate) fn named_by_passes(&self) {
        self.there.named_by_passes();
    }
}

/// Who writes the views of the files' textures into slots. A slot has a turn, which ends when something else is written into it.
///
/// Nobody hands a slot what it is to show: he says that there is something new, and `now` answers what there is at that moment. It is asked while
/// the slot is nobody else's. So whoever is held up on his way to a slot never brings it something older than it has.
pub(crate) trait Shows: Send + Sync {
    /// The slot is still in this turn.
    fn there(&self, slot: u32, turn: u32) -> bool;
    /// There is something new for it, or what was on its way came to nothing.
    fn arrived(&self, slot: u32, turn: u32, now: &dyn Fn() -> Seen);
    /// The engine gave up what it shows some frames ago.
    fn left(&self, slot: u32, turn: u32);
    /// The title wrote what it shows. If that is still on its way (`now`), whoever reads the slot from now on waits for it.
    fn awaited(&self, slot: u32, turn: u32, now: &dyn Fn() -> bool);
}

/// What a resource object that the engine asks for with a handle in the address's place is to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// One of the texture behind the handle.
    Given,
    /// None: the handle is of a texture the engine streams, or of none any more.
    Nothing,
    Refused,
}

/// What there is to show of a handle just now.
pub(crate) enum Seen {
    /// This (`None`: the texture has no such view). `coming`: what the view is meant for is still on its way.
    Here { what: Option<FileTexture>, coming: bool },
    /// Nothing yet, but the card is about to have it.
    Coming,
    Nothing,
}

/// Blocks of memory reads go into, by size.
#[derive(Default)]
struct Blocks(Mutex<([Vec<usize>; CLASSES], usize)>);

/// One of them.
struct Block {
    at: usize,
    class: usize,
    blocks: Arc<Blocks>,
}

impl Blocks {
    fn layout(class: usize) -> std::alloc::Layout {
        std::alloc::Layout::from_size_align(1 << (LEAST as usize + class), 64).expect("a power of two")
    }

    fn take(self: &Arc<Self>, bytes: usize) -> Block {
        let class = (bytes.next_power_of_two().trailing_zeros().max(LEAST) - LEAST) as usize;
        let free = {
            let mut b = lock(&self.0);
            let free = b.0.get_mut(class).and_then(Vec::pop);
            b.1 -= if free.is_some() { Self::layout(class).size() } else { 0 };
            free
        };
        let at = free.unwrap_or_else(|| {
            let layout = Self::layout(class);
            // SAFETY: a layout of some size. (Noughts: nobody ever sees what somebody else left there.)
            let at = unsafe { std::alloc::alloc_zeroed(layout) };
            if at.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            at as usize
        });
        Block { at, class, blocks: self.clone() }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        let bytes = Blocks::layout(self.class).size();
        {
            let mut b = lock(&self.blocks.0);
            if self.class < CLASSES && b.1 + bytes <= BLOCKS {
                b.0[self.class].push(self.at);
                b.1 += bytes;
                return;
            }
        }
        // SAFETY: a block of this layout nobody else has.
        unsafe { std::alloc::dealloc(self.at as *mut u8, Blocks::layout(self.class)) };
    }
}

/// Where bytes of the game's files go that somebody wants at an address.
pub(crate) enum Landing {
    /// There.
    There,
    /// Into what the bytes of a texture's levels are read into, from this one of them on.
    Texture(Arc<Buffer>, usize),
    /// Partly into that: nowhere.
    Across,
}

/// Where the bytes of one read land.
pub(crate) struct Buffer {
    block: Block,
    bytes: usize,
    handle: u64,
    /// The change they are for (`None`: for nobody).
    change: Option<u64>,
    /// Where they lie in the texture's bytes.
    offset: u64,
    landed: Mutex<Landed>,
}

#[derive(Default)]
struct Landed {
    /// What is there: from, to. No two of them touch.
    pieces: BTreeMap<usize, usize>,
    bytes: usize,
    failed: bool,
}

impl Landed {
    /// These are there as well. (Some may come twice.)
    fn add(&mut self, from: usize, to: usize) {
        let touching: Vec<(usize, usize)> = self.pieces.range(..=to).rev().take_while(|&(_, &end)| end >= from).map(|(&a, &b)| (a, b)).collect();
        let (mut all, mut before) = ((from, to), 0);
        for (a, b) in touching {
            self.pieces.remove(&a);
            before += b - a;
            all = (all.0.min(a), all.1.max(b));
        }
        self.pieces.insert(all.0, all.1);
        self.bytes += all.1 - all.0 - before;
    }
}

/// What a texture is called in the game's files, and its first level: the same name is the same picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Name {
    pub(super) path: u32,
    pub(super) index: u32,
    pub(super) first: u32,
}

/// A whole texture on the card.
struct Stored {
    tex: Arc<Tex>,
    key: Key,
    /// Handles that have it, or are about to. With none it is kept since then ([`Store::kept`]).
    users: u32,
    since: u64,
    bytes: u64,
}

/// How long a non-resident snapshot stays in system memory before expiring (capacity trim runs first on RAM pressure).
const HOST_TTL: Duration = Duration::from_secs(90);
/// How long a duplicate snapshot whose texture is already back in VRAM stays before expiring.
const HOST_RESIDENT_TTL: Duration = Duration::from_secs(30);
/// At most so many expired names are remembered for [`HostCache::expired_asked`].
const EXPIRED_KEYS: usize = 4096;

/// Whole textures evicted from the card and kept in GPU-visible system memory, so a later request comes back by a copy queue read.
struct HostCache {
    entries: HashMap<(Name, Key), HostEntry>,
    /// Ordered by the time of eviction (or last refresh) and then insertion order: the order in which entries expire.
    lru: BTreeMap<(u64, u64), (Name, Key)>,
    /// Subset of `lru` whose textures are back in VRAM and therefore expire sooner ([`HOST_RESIDENT_TTL`]).
    resident_lru: BTreeMap<(u64, u64), (Name, Key)>,
    since: u64,
    bytes: u64,
    allowed: u64,
    hits: u64,
    saved: u64,
    /// Snapshots successfully captured and kept.
    captures: u64,
    /// A texture evicted again while its snapshot was still within the TTL.
    refresh: u64,
    /// Snapshots dropped to stay within the byte budget.
    capacity_evicted: u64,
    capacity_evicted_bytes: u64,
    /// Snapshots dropped when their TTL ran out, and textures asked for after that.
    expired: u64,
    expired_bytes: u64,
    expired_asked: u64,
    expired_keys: HashSet<(Name, Key)>,
    skipped: u64,
    skipped_no_pressure: u64,
    failed: u64,
    pending_peak: u64,
    /// Bytes of snapshots whose texture is back in VRAM (a duplicate for as long as it stays there).
    resident_bytes: u64,
    resident_peak: u64,
    started: Instant,
}

/// A texture that left the card and is to have a snapshot ([`Files::captures`]).
struct Chosen {
    name: Name,
    key: Key,
    tex: Arc<Tex>,
    held: u64,
    tick: u64,
}

struct HostEntry {
    snap: Arc<HostSnapshot>,
    order: (u64, u64),
    bytes: u64,
    /// Coarse seconds when this texture was last evicted from the card (or the cache last refreshed).
    last_tick: u64,
    /// Its texture was restored into VRAM and the snapshot has not been dropped or renewed since.
    resident: bool,
}

impl Default for HostCache {
    fn default() -> HostCache {
        HostCache {
            entries: HashMap::new(),
            lru: BTreeMap::new(),
            resident_lru: BTreeMap::new(),
            since: 0,
            bytes: 0,
            allowed: 0,
            hits: 0,
            saved: 0,
            captures: 0,
            refresh: 0,
            capacity_evicted: 0,
            capacity_evicted_bytes: 0,
            expired: 0,
            expired_bytes: 0,
            expired_asked: 0,
            expired_keys: HashSet::new(),
            skipped: 0,
            skipped_no_pressure: 0,
            failed: 0,
            pending_peak: 0,
            resident_bytes: 0,
            resident_peak: 0,
            started: Instant::now(),
        }
    }
}

impl HostCache {
    /// What system memory may hold now, from F1 → Memory → RAM→VRAM texture cache.
    fn allowed_bytes(used: u64) -> u64 {
        host_cache::allowed_bytes(used)
    }

    fn allowed(&self) -> u64 {
        self.allowed
    }

    fn publish(&self) {
        host_cache::publish(host_cache::Meter {
            limit: self.allowed,
            used: self.bytes,
            entries: self.entries.len() as u64,
            captures: self.captures,
            refresh: self.refresh,
            capacity_evicted: self.capacity_evicted,
            expired: self.expired,
            expired_asked: self.expired_asked,
            skipped: self.skipped,
            skipped_no_pressure: self.skipped_no_pressure,
            pending_peak: self.pending_peak,
            duplicate_bytes: self.resident_bytes,
            duplicate_peak: self.resident_peak,
        });
    }

    fn tick(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    fn find(&self, name: Name, key: &Key) -> Option<Arc<HostSnapshot>> {
        self.entries.get(&(name, *key)).map(|e| e.snap.clone())
    }

    /// A snapshot that expired by TTL was asked for again.
    fn missed(&mut self, name: Name, key: &Key) {
        if self.expired_keys.remove(&(name, *key)) {
            self.expired_asked += 1;
            self.publish();
        }
    }

    /// A texture of this name lies in VRAM: a kept snapshot of it is a duplicate until its TTL runs out.
    fn mark_resident(&mut self, name: Name, key: &Key) {
        let id = (name, *key);
        if self.entries.get(&id).is_some_and(|e| !e.resident) {
            let (bytes, order) = self.entries.get(&id).map_or((0, (0, 0)), |e| (e.bytes, e.order));
            if let Some(e) = self.entries.get_mut(&id) {
                e.resident = true;
            }
            self.resident_lru.insert(order, id);
            self.resident_bytes += bytes;
            self.resident_peak = self.resident_peak.max(self.resident_bytes);
            self.publish();
        }
    }

    fn clear_resident(&mut self, name: Name, key: &Key) {
        let id = (name, *key);
        if self.entries.get(&id).is_some_and(|e| e.resident) {
            let (bytes, order) = self.entries.get(&id).map_or((0, (0, 0)), |e| (e.bytes, e.order));
            if let Some(e) = self.entries.get_mut(&id) {
                e.resident = false;
            }
            self.resident_lru.remove(&order);
            self.resident_bytes = self.resident_bytes.saturating_sub(bytes);
            self.publish();
        }
    }

    /// A snapshot found by [`Self::find`] was checked against the texture and restored.
    fn found(&mut self, name: Name, key: &Key, bytes: u64) {
        self.hits += 1;
        self.saved += bytes;
        host_cache::hit(bytes);
        self.mark_resident(name, key);
        self.publish();
    }

    fn unlink(&mut self, id: (Name, Key)) -> Option<HostEntry> {
        let e = self.entries.remove(&id)?;
        self.lru.remove(&e.order);
        self.bytes = self.bytes.saturating_sub(e.bytes);
        if e.resident {
            self.resident_lru.remove(&e.order);
            self.resident_bytes = self.resident_bytes.saturating_sub(e.bytes);
        }
        Some(e)
    }

    fn note_expired(&mut self, id: (Name, Key)) {
        if self.expired_keys.len() >= EXPIRED_KEYS {
            self.expired_keys.clear();
        }
        self.expired_keys.insert(id);
    }

    fn remove(&mut self, id: (Name, Key)) -> Option<Arc<HostSnapshot>> {
        let e = self.unlink(id)?;
        self.publish();
        Some(e.snap)
    }

    /// Drops the least recently evicted snapshot to stay within the budget.
    fn evict_one(&mut self) -> Option<Arc<HostSnapshot>> {
        let (_, &id) = self.lru.first_key_value()?;
        let e = self.unlink(id)?;
        self.capacity_evicted += 1;
        self.capacity_evicted_bytes += e.bytes;
        self.publish();
        Some(e.snap)
    }

    /// The texture was evicted again while its snapshot is still alive: keep it and renew its time.
    fn refresh(&mut self, name: Name, key: &Key, tick: u64, released: &mut Vec<Arc<HostSnapshot>>) -> bool {
        let id = (name, *key);
        let Some((old_order, last_tick, resident)) = self.entries.get(&id).map(|e| (e.order, e.last_tick, e.resident)) else {
            return false;
        };
        let ttl = if resident { HOST_RESIDENT_TTL } else { HOST_TTL };
        if tick.saturating_sub(last_tick) >= ttl.as_secs() {
            if let Some(e) = self.unlink(id) {
                self.expired += 1;
                self.expired_bytes += e.bytes;
                self.note_expired(id);
                released.push(e.snap);
            }
            self.publish();
            return false;
        }
        let bytes = self.entries.get(&id).map_or(0, |e| e.bytes);
        self.since += 1;
        let order = (tick, self.since);
        self.lru.remove(&old_order);
        self.lru.insert(order, id);
        if let Some(e) = self.entries.get_mut(&id) {
            e.order = order;
            e.last_tick = tick;
            e.resident = false;
        }
        if resident {
            self.resident_lru.remove(&old_order);
            self.resident_bytes = self.resident_bytes.saturating_sub(bytes);
        }
        self.refresh += 1;
        self.publish();
        true
    }

    /// Drops entries that were not evicted from the card again within their TTL:
    /// duplicate resident snapshots expire after [`HOST_RESIDENT_TTL`], non-resident ones after [`HOST_TTL`].
    fn expire(&mut self, tick: u64, released: &mut Vec<Arc<HostSnapshot>>) {
        let mut changed = false;
        while let Some((&(last, _), &id)) = self.resident_lru.first_key_value() {
            if tick.saturating_sub(last) < HOST_RESIDENT_TTL.as_secs() {
                break;
            }
            if let Some(e) = self.unlink(id) {
                self.expired += 1;
                self.expired_bytes += e.bytes;
                self.note_expired(id);
                released.push(e.snap);
                changed = true;
            }
        }
        while let Some((&(last, _), &id)) = self.lru.first_key_value() {
            if tick.saturating_sub(last) < HOST_TTL.as_secs() {
                break;
            }
            if let Some(e) = self.unlink(id) {
                self.expired += 1;
                self.expired_bytes += e.bytes;
                self.note_expired(id);
                released.push(e.snap);
                changed = true;
            }
        }
        if changed {
            self.publish();
        }
    }

    fn insert(&mut self, name: Name, key: Key, snap: HostSnapshot, tick: u64, released: &mut Vec<Arc<HostSnapshot>>) {
        let bytes = snap.bytes;
        let allowed = self.allowed();
        if bytes == 0 || bytes > allowed {
            self.skipped += 1;
            self.publish();
            return;
        }
        let id = (name, key);
        // A delayed copy of the same texture must not replace a snapshot whose TTL was renewed later.
        if self.entries.get(&id).is_some_and(|e| e.last_tick >= tick) {
            drop(snap);
            self.publish();
            return;
        }
        if let Some(old) = self.unlink(id) {
            released.push(old.snap);
        }
        self.since += 1;
        let order = (tick, self.since);
        self.entries.insert(id, HostEntry { snap: Arc::new(snap), order, bytes, last_tick: tick, resident: false });
        self.lru.insert(order, id);
        self.bytes += bytes;
        self.captures += 1;
        self.trim_to(allowed, released);
    }

    fn skip(&mut self) {
        self.skipped += 1;
    }

    fn skip_no_pressure(&mut self) {
        self.skipped_no_pressure += 1;
    }

    fn capture_failed(&mut self) {
        self.failed += 1;
    }

    fn note_pending(&mut self, bytes: u64) {
        self.pending_peak = self.pending_peak.max(bytes);
    }

    fn trim(&mut self, released: &mut Vec<Arc<HostSnapshot>>) {
        self.trim_to(self.allowed(), released);
    }

    fn trim_to(&mut self, allowed: u64, released: &mut Vec<Arc<HostSnapshot>>) {
        while self.bytes > allowed {
            let Some((_, &id)) = self.lru.first_key_value() else { break };
            let Some(e) = self.unlink(id) else { break };
            self.capacity_evicted += 1;
            self.capacity_evicted_bytes += e.bytes;
            released.push(e.snap);
        }
        self.publish();
    }

    fn line(&self) -> String {
        format!(
            "{} rows in {} MiB/{} MiB (hits {}, saved {} MiB; captures {}, refresh {}, full {} ({} MiB), expired {} ({} MiB), asked after expiry {}, skipped {} (no pressure {}), failed {}, pending peak {} MiB, duplicate resident {} MiB (peak {} MiB))",
            self.entries.len(),
            self.bytes >> 20,
            self.allowed() >> 20,
            self.hits,
            self.saved >> 20,
            self.captures,
            self.refresh,
            self.capacity_evicted,
            self.capacity_evicted_bytes >> 20,
            self.expired,
            self.expired_bytes >> 20,
            self.expired_asked,
            self.skipped,
            self.skipped_no_pressure,
            self.failed,
            self.pending_peak >> 20,
            self.resident_bytes >> 20,
            self.resident_peak >> 20
        )
    }
}

/// Every whole texture of a name.
#[derive(Default)]
struct Store {
    named: HashMap<Name, Stored>,
    /// Those nobody has, the one that was let go first in front.
    kept: BTreeMap<u64, Name>,
    kept_bytes: u64,
    times: u64,
    host: HostCache,
}

impl Store {
    fn find(&mut self, name: Name, key: &Key) -> Option<Arc<Tex>> {
        if let Some(tex) = self.named.get(&name).filter(|s| s.key == *key && s.tex.failed()).map(|s| s.tex.clone()) {
            self.forget_tex(&tex);
            return None;
        }
        let s = self.named.get_mut(&name).filter(|s| s.key == *key)?;
        if s.users == 0 {
            self.kept.remove(&s.since);
            self.kept_bytes -= s.bytes;
            s.tex.set_nobodys(false);
        }
        s.users += 1;
        Some(s.tex.clone())
    }

    /// A new one has this name from now on, and one that has it. `false`: another in use has the name already.
    fn enter(&mut self, name: Name, key: Key, tex: &Arc<Tex>) -> bool {
        if let Some(s) = self.named.get(&name) {
            if s.users > 0 {
                return false;
            }
            let old_key = s.key;
            self.kept.remove(&s.since);
            self.kept_bytes -= s.bytes;
            if old_key != key {
                self.host.clear_resident(name, &old_key);
            }
        }
        self.named.insert(name, Stored { tex: tex.clone(), key, users: 1, since: 0, bytes: 0 });
        self.host.mark_resident(name, &key);
        true
    }

    /// The same by the texture alone: it may have been released or replaced on its handle already. (Rare failure path.)
    fn forget_tex(&mut self, tex: &Arc<Tex>) {
        let Some(name) = self.named.iter().find(|(_, s)| Arc::ptr_eq(&s.tex, tex)).map(|(&name, _)| name) else { return };
        let Some(s) = self.named.remove(&name) else { return };
        if s.users == 0 {
            self.kept.remove(&s.since);
            self.kept_bytes = self.kept_bytes.saturating_sub(s.bytes);
        }
        self.host.clear_resident(name, &s.key);
    }

    /// One less has it.
    fn leave(&mut self, name: Name, tex: &Arc<Tex>) {
        let Some(s) = self.named.get_mut(&name).filter(|s| Arc::ptr_eq(&s.tex, tex)) else { return };
        s.users -= 1;
        if s.users > 0 {
            return;
        }
        let key = s.key;
        let bytes = tex.bytes();
        if bytes == 0 {
            // Nobody has it and the card has not made it yet: the job that brings it may let it go when done.
            self.named.remove(&name);
            self.host.clear_resident(name, &key);
            return;
        }
        tex.set_nobodys(true);
        self.times += 1;
        if let Some(s) = self.named.get_mut(&name) {
            s.since = self.times;
            s.bytes = bytes;
        }
        self.kept.insert(self.times, name);
        self.kept_bytes += bytes;
    }

    /// Lets go of those nobody has, but for so many bytes. The textures that left VRAM.
    fn trim(&mut self, bytes: u64) -> Vec<(Name, Key, Arc<Tex>)> {
        let mut gone = Vec::new();
        while self.kept_bytes > bytes
            && let Some((_, name)) = self.kept.pop_first()
        {
            if let Some(s) = self.named.remove(&name) {
                self.kept_bytes -= s.bytes;
                gone.push((name, s.key, s.tex));
            }
        }
        gone
    }
}

/// What textures nobody shows leave free of the `room` the game has on the card. (One card of 24 GB stood still for half a second every few seconds
/// once it was filled up to its last gigabyte, and hardly ever while it had more room. Smaller ones did not, and have less to spare.)
fn reserve(room: u64) -> u64 {
    if room < PLENTY {
        (room / 12).clamp(MIN_RESERVE, RESERVE)
    } else {
        RESERVE.max(room.saturating_sub(PLENTY) / 3)
    }
}

/// Whether free memory is low enough that textures leaving the card are real pressure, not just the reserve being kept empty.
fn under_pressure(room: u64, used: u64) -> bool {
    room.saturating_sub(used) < reserve(room) * 3 / 4
}

/// The levels a handle is to have next: from `first` on, of which `new` (from, up to) come with reads of their own.
struct Change {
    id: u64,
    first: u32,
    new: (u32, u32),
    tex: Option<Arc<Tex>>,
    /// Reads not all of whose bytes are laid out.
    open: u32,
    /// All of its reads are asked for.
    issued: bool,
    /// Levels and slices that are laid out, and their rows.
    done: BTreeSet<(u32, u32)>,
    uploads: Vec<Upload>,
    name: Option<Name>,
    /// Its texture was on the card already.
    found: bool,
    /// Rows kept in GPU-visible system memory to fill this change without a read.
    host: Option<Arc<HostSnapshot>>,
    since: Option<Instant>,
}

/// What a loaded texture has beside the others: it came whole with its resource and never changes.
struct Loading {
    /// The title's texture names the handle, and whether anybody has said so.
    named: bool,
    told: bool,
    /// Resource objects of the title's that stand for it.
    objects: u32,
    /// The beginning of its bytes, for the title's function that reads rows.
    start: Arc<[u8]>,
}

/// What a texture in memory of the title's own has beside the others: the title writes it as often as it likes.
struct Plain {
    address: u64,
    /// The [`sum`] of what it was made from the last time, and another one that was seen in its memory since.
    sum: Option<u64>,
    seen: Option<u64>,
    /// The one on its way has begun to be read: what is written from now on may not be in it.
    begun: bool,
    /// It was written since then: it comes once more.
    again: bool,
    /// The object it belonged to is gone: what lies in the memory now may be anything.
    left: bool,
    /// No slot has shown it since this frame.
    alone: Option<u64>,
}

/// A slot, its turn, and the words of its view (`None`: all of the texture).
type Ask = (u32, u32, Option<[u32; 10]>);

struct Record {
    key: Key,
    layout: Option<Arc<Layout>>,
    kind: Kind,
    cpu_read: bool,
    shifted: bool,
    content: Option<Content>,
    changes: VecDeque<Change>,
    changed: u64,
    /// The first level of the last change.
    target: u32,
    /// The texture after every change that is complete, the name it has in the store, and whether nothing is missing in it.
    latest: Option<Arc<Tex>>,
    name: Option<Name>,
    whole: bool,
    /// The one the card is through with, and how many are on their way there.
    shown: Option<Arc<Tex>>,
    flying: u32,
    /// Goes up with everything that came, or came to nothing.
    came: u32,
    /// The slots that show it: the slot's turn, and the view's words (`None`: all of the texture).
    slots: Map<u32, (u32, Option<[u32; 10]>)>,
    look_at: usize,
    /// The finest level for the processor: its slices so far, and all of them.
    plain: BTreeMap<u32, Vec<u8>>,
    image: Option<CpuImage>,
    loaded: Option<Loading>,
    own: Option<Plain>,
}

impl Record {
    fn new(key: Key, layout: Option<Arc<Layout>>, kind: Kind) -> Record {
        Record {
            key,
            layout,
            kind,
            cpu_read: false,
            shifted: false,
            content: None,
            changes: VecDeque::new(),
            changed: 0,
            target: 0,
            latest: None,
            name: None,
            whole: false,
            shown: None,
            flying: 0,
            came: 0,
            slots: Map::default(),
            look_at: 64,
            plain: BTreeMap::new(),
            image: None,
            loaded: None,
            own: None,
        }
    }

    /// The slots that show it.
    fn asks(&self) -> Vec<Ask> {
        self.slots.iter().map(|(&slot, &(turn, words))| (slot, turn, words)).collect()
    }

    /// Whether what a view with these words shows of `tex` is about to be replaced.
    fn coming(&self, words: Option<&[u32; 10]>, tex: &Tex) -> bool {
        self.flying > 0 && (self.own.is_some() || finer(words, tex))
    }

    fn mips(&self) -> u32 {
        self.layout.as_ref().map_or(0, |l| l.desc.mips)
    }

    /// The levels a change to `first` brings itself: those the last one did not have. A part of a volume's bytes is worth nothing by itself; if one
    /// before it may have come to nothing, a volume's change has to bring all.
    fn brings(&self, first: u32) -> (u32, u32) {
        let before = self.target;
        if first < before
            && self.layout.as_ref().is_some_and(|l| tiles::volume(l))
            && (!self.whole || self.latest.as_ref().is_none_or(|t| t.held > before) || self.changes.iter().any(|c| c.first > before))
        {
            return (first, self.mips().max(first));
        }
        (first, before.max(first))
    }
}

/// Keep adjacent releases from one frame together. A slot can return in a
/// different turn, so keep every pair in release order.
#[derive(Default)]
struct Leaving {
    batches: VecDeque<(u64, Vec<(u32, u32)>)>,
    /// The frame in which the first of them were given up ([`Files::first_left`]).
    first: Arc<AtomicU64>,
}

impl Leaving {
    // Limit growth under the books lock. A handle with more slots keeps its own vector.
    const BATCH: usize = 4096;

    fn add(&mut self, frame: u64, slots: impl ExactSizeIterator<Item = (u32, u32)>) {
        if slots.len() == 0 {
            return;
        }
        if self.batches.is_empty() {
            self.first.store(frame, Relaxed);
        }
        if let Some((last, batch)) = self.batches.back_mut()
            && *last == frame
            && batch.len() + slots.len() <= Self::BATCH
        {
            batch.extend(slots);
        } else {
            self.batches.push_back((frame, slots.collect()));
        }
    }

    /// Detach whole batches before notifying slots. Usually only one batch
    /// expires, so keep the first without allocating a list for it.
    fn due(&mut self, now: u64) -> Option<impl Iterator<Item = Vec<(u32, u32)>> + use<>> {
        let due = self.detach(now);
        self.first.store(self.batches.front().map_or(u64::MAX, |b| b.0), Relaxed);
        due
    }

    fn detach(&mut self, now: u64) -> Option<impl Iterator<Item = Vec<(u32, u32)>> + use<>> {
        let mut ready = std::iter::from_fn(|| {
            let (since, _) = self.batches.front()?;
            if since + FRAMES > now {
                return None;
            }
            self.batches.pop_front().map(|(_, slots)| slots)
        });
        let first = ready.next()?;
        let others: Vec<_> = ready.collect();
        Some(std::iter::once(first).chain(others))
    }
}

struct Books {
    /// By a handle's number: which generation of it is the one there is, and that.
    all: Vec<(u16, Option<Box<Record>>)>,
    free: VecDeque<u32>,
    /// The handles of the textures in the title's own memory, by address and description.
    plain: BTreeMap<(u64, Key), u64>,
    store: Store,
    /// Slots of handles that were given up, and in which frame.
    leaving: Leaving,
}

fn record(all: &mut [(u16, Option<Box<Record>>)], handle: u64) -> Option<&mut Record> {
    let (n, generation) = handles::parts(handle)?;
    let (is, r) = all.get_mut(n as usize)?;
    if *is == generation { r.as_deref_mut() } else { None }
}

/// Whose texture somebody stands still for: what a handle, or a slot, is to show.
pub(crate) enum For {
    Handle(u64),
    Slot(u32),
}

impl Books {
    fn get(&mut self, handle: u64) -> Option<&mut Record> {
        record(&mut self.all, handle)
    }

    fn insert(&mut self, r: Record) -> Option<u64> {
        let n = match self.free.pop_front() {
            Some(n) => n,
            None if self.all.len() < 1 << 24 => {
                self.all.push((1, None));
                self.all.len() as u32 - 1
            }
            None => return None,
        };
        let (generation, place) = &mut self.all[n as usize];
        *place = Some(Box::new(r));
        Some(handles::handle_of(n, *generation))
    }

    /// The handle names nothing any more: what it had is let go, and its slots are emptied when no list reads them.
    fn remove(&mut self, handle: u64, frame: u64) -> Option<Box<Record>> {
        self.get(handle)?;
        let (n, _) = handles::parts(handle)?;
        let (generation, place) = &mut self.all[n as usize];
        let r = place.take()?;
        *generation = generation.wrapping_add(1).max(1);
        self.free.push_back(n);
        if let Some(p) = &r.own {
            self.plain.remove(&(p.address, r.key));
        }
        for c in r.changes.iter().filter(|c| c.found) {
            if let (Some(name), Some(tex)) = (c.name, &c.tex) {
                self.store.leave(name, tex);
            }
        }
        if let (Some(name), Some(tex)) = (r.name, &r.latest) {
            self.store.leave(name, tex);
        }
        self.leaving.add(frame, r.slots.iter().map(|(&slot, &(turn, _))| (slot, turn)));
        Some(r)
    }
}

/// A texture that waits for a thread to lay it out.
struct Load {
    handle: u64,
    tex: Arc<Tex>,
    layout: Arc<Layout>,
    bytes: Bytes,
}

enum Bytes {
    /// Of a loaded one.
    Kept(Vec<u8>),
    /// In the title's memory, from here on.
    At(u64),
}

#[derive(Default)]
struct Counts {
    /// Handles given out for whole ranges, for ranges that grow in place, and for loaded textures; given up.
    whole: AtomicU64,
    in_place: AtomicU64,
    loaded: AtomicU64,
    released: AtomicU64,
    grown: AtomicU64,
    shrunk: AtomicU64,
    /// Changes that were answered from the card, and the bytes nobody had to read for them.
    found: AtomicU64,
    saved: AtomicU64,
    reads: AtomicU64,
    read: AtomicU64,
    failed: AtomicU64,
    /// Bytes laid out in rows, and microseconds that took.
    laid: AtomicU64,
    laying: AtomicU64,
    /// Changes after which the texture stayed as it was, and textures with pieces nobody brought.
    refused: AtomicU64,
    patched: AtomicU64,
    /// Textures shown, microseconds from their first bytes until then, in all and at the most.
    shown: AtomicU64,
    way: AtomicU64,
    way_most: AtomicU64,
    /// Uses of handles there are not (any more).
    stale: AtomicU64,
    trimmed: AtomicU64,
    images: AtomicU64,
    starts: AtomicU64,
    objects: AtomicU64,
    /// Of the textures in the title's memory: read, of these the same as before; writes the title told of, and those it did not; forgotten.
    plain: AtomicU64,
    same: AtomicU64,
    written: AtomicU64,
    unsaid: AtomicU64,
    alone: AtomicU64,
    /// Textures filled again from GPU-visible snapshots, and those that could not be.
    host_restores: AtomicU64,
    host_errors: AtomicU64,
    /// Snapshots being copied from VRAM to RAM, and their bytes still held in VRAM until the copy is through.
    capturing: AtomicU64,
    capture_bytes: AtomicU64,
}

/// See the module.
pub(crate) struct Files {
    card: Arc<Card>,
    books: Mutex<Books>,
    /// Reads whose bytes are not all there, by the address of their memory; how many.
    buffers: RwLock<BTreeMap<usize, Arc<Buffer>>>,
    reading: AtomicUsize,
    blocks: Arc<Blocks>,
    layouts: Mutex<HashMap<Key, Option<Arc<Layout>>>>,
    tell: OnceLock<Weak<dyn Shows>>,
    /// Goes up with every texture the card is through with.
    done: (Mutex<u64>, Condvar),
    loads: (Mutex<VecDeque<Load>>, Condvar),
    /// The threads that bring textures ([`Files::work`], [`Files::work_loads`]).
    ranks: Ranks,
    staged: AtomicUsize,
    /// When somebody looked after the textures in the title's memory, and where he stopped.
    round: Mutex<(Instant, usize)>,
    frame: AtomicU64,
    /// The frame in which the first of those slots were given up that still wait to leave; the last there is: none waits ([`Leaving`]).
    first_left: Arc<AtomicU64>,
    host_limit: AtomicU64,
    /// When it fell last ([`host_cache::eased`]).
    fell: Mutex<Instant>,
    counts: Counts,
    odd: Mutex<BTreeMap<&'static str, u64>>,
}

/// A sum of bytes, to see whether they changed.
fn sum(bytes: &[u8]) -> u64 {
    const ODD: u64 = 0x9e37_79b9_7f4a_7c15;
    let mix = |s: u64, w: &[u8]| (s ^ u64::from_le_bytes(w.try_into().expect("eight"))).wrapping_mul(ODD).rotate_left(29);
    let mut s = [bytes.len() as u64, 1, 2, 3];
    let mut rows = bytes.chunks_exact(32);
    for row in &mut rows {
        for (s, w) in s.iter_mut().zip(row.chunks_exact(8)) {
            *s = mix(*s, w);
        }
    }
    let mut last = [0; 32];
    last[..rows.remainder().len()].copy_from_slice(rows.remainder());
    for (s, w) in s.iter_mut().zip(last.chunks_exact(8)) {
        *s = mix(*s, w);
    }
    s.iter().fold(0, |all, s| mix(all, &s.to_le_bytes()))
}

/// Copies the title's memory from `address` on into `to`. `false`: there is not so much of it (any more).
pub(super) fn copied(address: u64, to: &mut [u8]) -> bool {
    // SAFETY: Windows reads our own process, and says so if it cannot; `to` has room for as much.
    unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, to.as_mut_ptr().cast(), to.len(), None) }.is_ok()
}

/// The word at `address` in the title's memory, if there is memory.
///
/// (Windows can also be asked what there is ([`super::buffers::readable`]). But it says how far that goes on, too, and looks at every page for
/// it: on a gigabyte that is two milliseconds. This is one microsecond.)
pub(super) fn word(address: u64) -> Option<u64> {
    let mut bytes = [0; 8];
    copied(address, &mut bytes).then(|| u64::from_le_bytes(bytes))
}

thread_local! {
    /// What a thread copies the title's memory into.
    static COPY: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Shows a copy of the title's memory (`None`: it cannot be read), and says its [`sum`].
fn with_copy<R>(address: u64, bytes: usize, look: impl FnOnce(Option<(u64, &[u8])>) -> R) -> R {
    /// So much is kept for the next one.
    const KEEP: usize = 8 << 20;
    COPY.with_borrow_mut(|copy| {
        // (It only ever grows: what is there is written over, and to make it nought for each texture was 100 MB a second.)
        if copy.len() < bytes {
            copy.resize(bytes, 0);
        }
        let here = &mut copy[..bytes];
        let done = copied(address, here);
        let r = look(done.then(|| (sum(here), &*here)));
        if copy.capacity() > KEEP {
            *copy = Vec::new();
        }
        r
    })
}

/// What a texture shows with a view's words.
fn shown(tex: &Arc<Tex>, words: Option<&[u32; 10]>) -> Option<FileTexture> {
    Some(FileTexture { words: tex.view(words)?, there: tex.there()? })
}

/// A view asks for finer levels than the texture has.
fn finer(words: Option<&[u32; 10]>, tex: &Tex) -> bool {
    words.map_or(0, |w| w[4]) < tex.held
}

impl Files {
    /// Bytes of the heaps its textures lie in, and how many of them nobody has.
    pub(super) fn memory(&self) -> (u64, u64) {
        self.card.memory()
    }

    /// Of that, textures nobody has any more, which stay while there is room ([`Files::trim`]).
    pub(super) fn kept_for_later(&self) -> u64 {
        self.books().store.kept_bytes
    }

    pub(crate) fn new(device: &ID3D12Device) -> Result<Arc<Files>, String> {
        let card = Card::new(device)?;
        host_cache::reset();
        let host_limit = HostCache::allowed_bytes(0);
        host_cache::set_limit(host_limit);
        card.snapshot_set_limit(host_limit);
        let mut store = Store::default();
        store.host.allowed = host_limit;
        let first_left = Arc::new(AtomicU64::new(u64::MAX));
        Ok(Arc::new(Files {
            card,
            books: Mutex::new(Books { all: Vec::new(), free: VecDeque::new(), plain: BTreeMap::new(), store, leaving: Leaving { first: first_left.clone(), ..Default::default() } }),
            buffers: RwLock::default(),
            reading: AtomicUsize::new(0),
            blocks: Arc::default(),
            layouts: Mutex::default(),
            tell: OnceLock::new(),
            done: Default::default(),
            loads: Default::default(),
            ranks: Ranks::default(),
            staged: AtomicUsize::new(0),
            round: Mutex::new((Instant::now(), 0)),
            frame: AtomicU64::new(0),
            first_left,
            host_limit: AtomicU64::new(host_limit),
            fell: Mutex::new(Instant::now()),
            counts: Counts::default(),
            odd: Mutex::default(),
        }))
    }

    /// Finishes a snapshot captured from a texture that left VRAM, or records why it could not.
    fn captured(&self, done: Captured) {
        let held = done.held_bytes;
        self.counts.capturing.fetch_sub(1, Relaxed);
        self.counts.capture_bytes.fetch_sub(held, Relaxed);
        if let Some(snap) = done.snap {
            let mut released = Vec::new();
            let mut books = self.books();
            let tick = books.store.host.tick();
            if tick.saturating_sub(done.tick) >= HOST_TTL.as_secs() {
                books.store.host.skip();
                books.store.host.publish();
                drop(snap);
            } else {
                books.store.host.insert(done.name, done.key, snap, done.tick, &mut released);
                if books.store.named.get(&done.name).is_some_and(|s| s.key == done.key) {
                    books.store.host.mark_resident(done.name, &done.key);
                }
            }
            drop(books);
            drop(released);
            self.card.snapshot_trim();
        } else {
            self.counts.host_errors.fetch_add(1, Relaxed);
            host_cache::failed();
            let why = done.why.unwrap_or_else(|| "no snapshot".into());
            let mut books = self.books();
            books.store.host.capture_failed();
            books.store.host.publish();
            drop(books);
            self.odd("a texture that could not be kept", || format!("{}/{}: {why}", done.name.path, done.name.index));
        }
    }

    /// Who writes the slots. (Once.)
    pub(crate) fn shown_by(&self, who: Weak<dyn Shows>) {
        let _ = self.tell.set(who);
    }

    fn books(&self) -> MutexGuard<'_, Books> {
        slow::locked(&self.books, On::TextureBooks)
    }

    /// Locks the books for foreground callers, lending priority rank to background texture workers if contended.
    fn books_lending(&self) -> MutexGuard<'_, Books> {
        slow::locked_lending(&self.books, On::TextureBooks, || self.ranks.lend())
    }

    /// Counts something that should not be, and says the first of its kind whole.
    fn odd(&self, what: &'static str, whole: impl FnOnce() -> String) {
        let n = {
            let mut all = lock(&self.odd);
            let n = all.entry(what).or_default();
            *n += 1;
            *n
        };
        if n <= 3 {
            tracing::info!(what, "PC renderer: a file's texture: {}", whole());
        }
    }

    fn stale(&self, what: &'static str, handle: u64) {
        self.counts.stale.fetch_add(1, Relaxed);
        self.odd(what, || format!("of {handle:#x}, which there is not"));
    }

    fn layout(&self, key: &Key) -> Option<Arc<Layout>> {
        let mut all = lock(&self.layouts);
        if let Some(l) = all.get(key) {
            return l.clone();
        }
        let l = tiles::layout(key).map(Arc::new);
        if l.is_none() {
            self.odd("a description nobody knows how it lies in memory", || format!("{key:x?}"));
        }
        all.insert(*key, l.clone());
        l
    }

    // ---- What the engine wants.

    fn open(&self, store: &mut Store, r: &mut Record, first: u32, new: (u32, u32)) {
        let name = r.content.filter(|_| !r.cpu_read && r.layout.is_some()).map(|c| Name { path: c.path, index: c.index, first });
        let cacheable = name.is_some() && matches!(r.kind, Kind::Whole | Kind::InPlace) && !r.cpu_read && !r.shifted && r.layout.is_some();
        let found = name.and_then(|n| store.find(n, &r.key));
        let tex = found.clone().or_else(|| r.layout.as_ref().map(|l| Tex::new(&self.card, &r.key, l, first)));
        let host = if found.is_none() && cacheable && !(r.latest.is_some() && first > r.target) {
            match (name, tex.as_ref(), r.layout.as_ref()) {
                (Some(n), Some(_), Some(l)) => match store.host.find(n, &r.key) {
                    Some(snap) => snap.fits(l, first).then_some(snap),
                    None => {
                        store.host.missed(n, &r.key);
                        None
                    }
                },
                _ => None,
            }
        } else {
            None
        };
        self.counts.found.fetch_add(u64::from(found.is_some()), Relaxed);
        r.changed += 1;
        r.target = first;
        r.changes.push_back(Change {
            id: r.changed,
            first,
            new,
            tex,
            open: 0,
            issued: false,
            done: BTreeSet::new(),
            uploads: Vec::new(),
            name,
            found: found.is_some(),
            host,
            since: None,
        });
    }

    /// Completes what is complete, in the order it was asked for.
    fn advance(&self, books: &mut Books, handle: u64) {
        let Books { all, store, .. } = books;
        let Some(r) = record(all, handle) else { return };
        while r.changes.front().is_some_and(|c| c.issued && c.open == 0) {
            let c = r.changes.pop_front().expect("just seen");
            self.complete(store, handle, r, c);
        }
    }

    fn complete(&self, store: &mut Store, handle: u64, r: &mut Record, c: Change) {
        let (Some(l), Some(tex)) = (r.layout.clone(), c.tex) else { return };
        let since = c.since.unwrap_or_else(Instant::now);
        let host = c.host;
        if let Some(host) = host {
            let host_bytes = host.bytes;
            let (uploads, restored) = match self.card.restore(&tex, &host) {
                Ok(uploads) => (uploads, true),
                Err(why) => {
                    self.counts.host_errors.fetch_add(1, Relaxed);
                    host_cache::failed();
                    self.odd("a kept texture that could not be filled again", || why);
                    if let Some(n) = c.name {
                        let gone = store.host.remove((n, r.key));
                        drop(gone);
                    }
                    let slices = tiles::slices(&l);
                    let missing: Vec<(u32, u32)> = (c.first..l.desc.mips).flat_map(|level| (0..slices).map(move |s| (level, s))).collect();
                    (self.card.blank(&tex, &l, &missing).into_iter().collect(), false)
                }
            };
            let mut name = c.name.filter(|_| restored);
            name = name.filter(|&n| store.enter(n, r.key, &tex));
            if restored {
                self.counts.host_restores.fetch_add(1, Relaxed);
                host_cache::restored();
                if let Some(n) = c.name {
                    store.host.found(n, &r.key, host_bytes);
                }
            }
            r.flying += 1;
            self.card.send(Job { handle, into: tex.clone(), uploads, kept: None, since });
            if let (Some(n), Some(old)) = (r.name.take(), r.latest.take()) {
                store.leave(n, &old);
            }
            (r.latest, r.name, r.whole) = (Some(tex), name, restored);
            return;
        }
        let mut name = c.name;
        let (mut whole, mut uploads, mut kept) = (true, c.uploads, None);
        if c.found {
            // (It was sent to the card before this: nothing is to be done but to wait for its turn.)
            if let (Some(n), Some(t)) = (c.name, &r.latest)
                && Arc::ptr_eq(t, &tex)
            {
                return store.leave(n, &tex);
            }
        } else {
            let (mips, slices, volume) = (l.desc.mips, tiles::slices(&l), tiles::volume(&l));
            let before = r.latest.as_ref().map(|t| t.held);
            let shrinks = c.new.0 == c.new.1;
            // Levels it counts on that never came, or none of those it brings.
            let lacks = c.new.1 < mips && before.is_none_or(|first| first > c.new.1);
            let nothing = !shrinks && !c.done.iter().any(|&(level, _)| (c.new.0..c.new.1).contains(&level));
            if shrinks && before == Some(c.first) {
                return;
            }
            if lacks || nothing || c.first >= mips {
                self.counts.refused.fetch_add(1, Relaxed);
                return self.odd("levels that came to nothing", || format!("{handle:#x} from {} on, new {:?}, it has {before:?} of {mips}", c.first, c.new));
            }
            let pieces = |levels: &mut dyn Iterator<Item = u32>| -> Vec<(u32, u32)> { levels.flat_map(|level| (0..slices).map(move |s| (level, s))).collect() };
            let is_new = |level: &u32| (c.new.0..c.new.1).contains(level);
            let mut missing: Vec<(u32, u32)> = pieces(&mut (c.new.0..c.new.1.min(mips))).into_iter().filter(|p| !c.done.contains(p)).collect();
            let older = pieces(&mut (c.first..mips).filter(|level| !is_new(level)));
            whole = missing.is_empty();
            if !older.is_empty()
                && let Some(old) = &r.latest
            {
                whole &= r.whole;
                let mut parts = Vec::with_capacity(older.len());
                for (level, slice) in older {
                    match Card::common(old, &tex, level, slice) {
                        Some(p) => parts.push(p),
                        None => missing.push((level, slice)),
                    }
                }
                kept = Some((old.clone(), parts));
            }
            if !missing.is_empty() {
                whole = false;
                // (What is whole is not given up for something that is not.)
                if volume || r.whole {
                    self.counts.refused.fetch_add(1, Relaxed);
                    return self.odd("levels with pieces missing", || format!("{handle:#x} from {} on, new {:?}: {:?}", c.first, c.new, &missing[..missing.len().min(4)]));
                }
                self.counts.patched.fetch_add(1, Relaxed);
                uploads.extend(self.card.blank(&tex, &l, &missing));
            }
            name = name.filter(|&n| whole && store.enter(n, r.key, &tex));
        }
        r.flying += 1;
        self.card.send(Job { handle, into: tex.clone(), uploads, kept, since });
        if let (Some(n), Some(old)) = (r.name.take(), r.latest.take()) {
            store.leave(n, &old);
        }
        (r.latest, r.name, r.whole) = (Some(tex), name, whole);
    }

    // ---- Bytes.

    /// Bytes of a buffer are there. The thread that brings the last of them lays them out.
    /// Where bytes go that somebody wants there.
    pub(super) fn landing(&self, at: usize, bytes: usize) -> Landing {
        if self.reading.load(Relaxed) == 0 {
            return Landing::There;
        }
        let end = at.saturating_add(bytes);
        let all = self.buffers.read().unwrap_or_else(|e| e.into_inner());
        let around = all.range(..=at).next_back().filter(|&(&a, b)| a + b.bytes > at);
        let within = all.range(at..end).next().is_some_and(|(&a, _)| a > at);
        match around {
            Some((&a, b)) if end <= a + b.bytes => Landing::Texture(b.clone(), at - a),
            None if !within => Landing::There,
            _ => {
                self.odd("a request past the end of a buffer", || format!("{bytes} bytes at {at:#x}"));
                Landing::Across
            }
        }
    }

    pub(super) fn bytes_landed(&self, b: &Arc<Buffer>, from: usize, bytes: usize, ok: bool) {
        let failed = {
            let mut l = lock(&b.landed);
            let was = l.bytes;
            l.add(from, (from + bytes).min(b.bytes));
            l.failed |= !ok;
            if l.bytes < b.bytes || was == b.bytes {
                return;
            }
            l.failed
        };
        self.buffers.write().unwrap_or_else(|e| e.into_inner()).remove(&b.block.at);
        self.reading.fetch_sub(1, Relaxed);
        if failed {
            self.counts.failed.fetch_add(1, Relaxed);
            self.odd("a read that failed", || format!("{} bytes at {:#x} of {:#x}", b.bytes, b.offset, b.handle));
        }
        let (layout, image, tex, new, plain) = {
            let mut books = self.books();
            let Some(r) = books.get(b.handle) else { return };
            let front = r.changes.front().map(|c| c.id);
            let (cpu_read, shifted, kind, key, held) = (r.cpu_read, r.shifted, r.kind, r.key, r.latest.as_ref().map(|t| t.held));
            let Some(c) = r.changes.iter_mut().find(|c| Some(c.id) == b.change) else { return };
            c.since.get_or_insert_with(Instant::now);
            match (r.layout.clone(), c.tex.clone()) {
                (Some(l), Some(tex)) if !failed => {
                    let image = (shifted && c.first > 0).then(|| tiles::from_level(&key, c.first).map(|l| (l, c.first))).flatten();
                    // A read of the whole texture for a few new levels: it also brings those an earlier change should have, if that came to nothing or may.
                    let all = b.offset == 0 && b.bytes as u64 >= l.size && kind == Kind::InPlace && !shifted && !tiles::volume(&l);
                    let more = all && c.new.0 < c.new.1 && c.new.1 < l.desc.mips && (held.is_none_or(|h| h > c.new.1) || front != Some(c.id));
                    let new = if more { (c.first, l.desc.mips) } else { c.new };
                    (l, image, tex, new, cpu_read)
                }
                _ => {
                    // (There is nothing to lay out: the change goes on without it.)
                    c.open -= 1;
                    return self.advance(&mut books, b.handle);
                }
            }
        };
        let began = Instant::now();
        // SAFETY: every byte of it is there, and nobody writes to it any more: requests that brought them are over.
        let bytes = unsafe { std::slice::from_raw_parts(b.block.at as *const u8, b.bytes) };
        let read = match &image {
            Some((l, shift)) => Read { bytes, offset: b.offset, image: l, shift: *shift },
            None => Read { bytes, offset: b.offset, image: &layout, shift: 0 },
        };
        let (pieces, partly) = read.pieces(new);
        if partly {
            self.odd("a read with levels cut in two", || format!("{} bytes at {:#x} of {:#x} for {new:?} of {:?}, slices of {:#x}", b.bytes, b.offset, b.handle, layout.desc, layout.slice_size));
        }
        let laid = if pieces.is_empty() {
            None
        } else {
            self.card.lay(&tex, &read, &pieces)
        };
        let slices: Vec<(u32, Vec<u8>)> = if plain { pieces.iter().filter(|p| p.0 == 0).filter_map(|&p| Some((p.1, plain_rows(&read, p)?))).collect() } else { Vec::new() };
        self.counts.laid.fetch_add(b.bytes as u64, Relaxed);
        self.counts.laying.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        let mut books = self.books();
        let Some(r) = books.get(b.handle) else { return };
        r.plain.extend(slices);
        if plain && r.image.is_none() && r.plain.len() as u32 >= tiles::slices(&layout) {
            let slices = std::mem::take(&mut r.plain);
            // (Megabytes to copy, with every handle locked, are too many. The read counts as open until the image is in its place, so nobody looks for it
            // before.)
            drop(books);
            let image = picture(&layout, 0, joined(slices));
            books = self.books();
            let Some(r) = books.get(b.handle) else { return };
            r.image.get_or_insert(image);
        }
        let Some(r) = books.get(b.handle) else { return };
        let Some(c) = r.changes.iter_mut().find(|c| Some(c.id) == b.change) else { return };
        if let Some((upload, done)) = laid {
            c.uploads.push(upload);
            c.done.extend(done);
        }
        if new.1 > c.new.1 && (new.0..new.1).all(|level| (0..tiles::slices(&layout)).all(|s| c.done.contains(&(level, s)))) {
            c.new = new;
        }
        c.open -= 1;
        self.advance(&mut books, b.handle);
    }

    /// Lays a loaded texture out and sends it to the card.
    fn load(&self, handle: u64, tex: &Arc<Tex>, layout: &Arc<Layout>, bytes: &[u8]) {
        let began = Instant::now();
        let read = Read { bytes, offset: 0, image: layout, shift: 0 };
        let (pieces, partly) = read.pieces((0, layout.desc.mips));
        let (mut uploads, done) = match (!pieces.is_empty()).then(|| self.card.lay(tex, &read, &pieces)).flatten() {
            Some((upload, done)) => (vec![upload], done),
            None => (Vec::new(), Vec::new()),
        };
        let all = (0..layout.desc.mips).flat_map(|level| (0..tiles::slices(layout)).map(move |s| (level, s)));
        let missing: Vec<(u32, u32)> = all.filter(|p| !done.contains(p)).collect();
        if partly || !missing.is_empty() {
            self.odd("a loaded texture whose bytes are not all there", || format!("{handle:#x}: {} bytes of {:?} ({}), {} pieces missing", bytes.len(), layout.desc, layout.size, missing.len()));
            self.counts.patched.fetch_add(1, Relaxed);
            uploads.extend(self.card.blank(tex, layout, &missing));
        }
        self.counts.laid.fetch_add(bytes.len() as u64, Relaxed);
        self.counts.laying.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        self.card.send(Job { handle, into: tex.clone(), uploads, kept: None, since: began });
    }

    // ---- The title's own memory.

    /// The handle of the texture of this description in memory of the title's own. (Nobody asked for it before: what lies there is on its way now.)
    pub(crate) fn plain(&self, address: u64, desc: &[u32; 14]) -> Option<u64> {
        let key = tiles::key(desc);
        let layout = self.layout(&key).filter(|_| address != 0)?;
        let mut books = self.books_lending();
        let handle = match books.plain.get(&(address, key)) {
            Some(&handle) => handle,
            None => {
                let mut r = Record::new(key, Some(layout), Kind::Whole);
                r.own = Some(Plain { address, sum: None, seen: None, begun: false, again: false, left: true, alone: None });
                let handle = books.insert(r)?;
                books.plain.insert((address, key), handle);
                handle
            }
        };
        let r = books.get(handle)?;
        let p = r.own.as_mut()?;
        p.alone = None;
        if std::mem::take(&mut p.left) {
            self.read_again(handle, r);
        }
        Some(handle)
    }

    /// The same if somebody asked for it before.
    pub(crate) fn known(&self, address: u64, desc: &[u32; 14]) -> Option<u64> {
        self.books_lending().plain.get(&(address, tiles::key(desc))).copied()
    }

    /// What lies in the title's memory now is on its way to the card: at once, or behind the one that is. (One nobody has begun to read yet takes
    /// it along: whoever waits for the last write waits for one less then.)
    fn read_again(&self, handle: u64, r: &mut Record) {
        let (Some(p), Some(layout)) = (&mut r.own, &r.layout) else { return };
        p.again = r.flying > 0 && p.begun;
        if r.flying > 0 {
            return;
        }
        (r.flying, p.begun) = (1, false);
        let load = Load { handle, tex: Tex::new(&self.card, &r.key, layout, 0), layout: layout.clone(), bytes: Bytes::At(p.address) };
        lock(&self.loads.0).push_back(load);
        self.loads.1.notify_one();
    }

    /// Lays out what lies in the title's memory, if it is not what is shown already.
    fn load_plain(&self, l: &Load, address: u64) {
        self.counts.plain.fetch_add(1, Relaxed);
        // (Before a byte of it is read.)
        if let Some(p) = self.books().get(l.handle).and_then(|r| r.own.as_mut()) {
            p.begun = true;
        }
        with_copy(address, l.layout.size as usize, |copy| {
            let new = {
                let mut books = self.books();
                let Some(p) = books.get(l.handle).and_then(|r| r.own.as_mut()) else { return };
                p.seen = None;
                match copy {
                    Some((sum, _)) => p.sum.replace(sum) != Some(sum),
                    None => false,
                }
            };
            match copy {
                Some((_, bytes)) if new => self.load(l.handle, &l.tex, &l.layout, bytes),
                Some(_) => {
                    self.counts.same.fetch_add(1, Relaxed);
                    self.arrive(l.handle, None);
                }
                None => {
                    self.odd("a texture in memory that is not there", || format!("{address:#x}: {:?}", l.layout.desc));
                    self.arrive(l.handle, None);
                }
            }
        });
    }

    /// Looks after the textures in the title's memory, a part of them at a time. Those no slot shows any more are forgotten. The memory of the others is
    /// compared with what they were made from: a write the title said nothing of is found so. (Twice the same, or it is being written.)
    fn look_over(&self) {
        let who = self.tell.get().and_then(Weak::upgrade);
        let now = self.frame.load(Relaxed);
        let mut looks = Vec::new();
        // (What they had may take the driver a while to let go: not while the handles are locked.)
        let mut gone = Vec::new();
        {
            let mut round = lock(&self.round);
            let mut books = self.books();
            let all: Vec<u64> = books.plain.values().copied().collect();
            let (mut bytes, first) = (0, round.1);
            for n in 0..all.len() {
                let handle = all[(first + n) % all.len()];
                let Some(r) = books.get(handle) else { continue };
                if let Some(who) = &who {
                    r.slots.retain(|&slot, &mut (turn, _)| who.there(slot, turn));
                }
                let (Some(p), Some(layout)) = (&mut r.own, &r.layout) else { continue };
                if r.slots.is_empty() {
                    if now >= *p.alone.get_or_insert(now) + ALONE && r.flying == 0 {
                        self.counts.alone.fetch_add(1, Relaxed);
                        gone.extend(books.remove(handle, now));
                    }
                    continue;
                }
                p.alone = None;
                if r.flying == 0 && !p.left && (looks.is_empty() || bytes + layout.size <= ROUND_BYTES) {
                    bytes += layout.size;
                    looks.push((handle, p.address, layout.size as usize));
                    round.1 = (first + n + 1) % all.len();
                }
            }
            round.0 = Instant::now();
        }
        drop(gone);
        for (handle, address, bytes) in looks {
            let Some(sum) = with_copy(address, bytes, |copy| copy.map(|c| c.0)) else { continue };
            let mut books = self.books();
            let Some(r) = books.get(handle).filter(|r| r.flying == 0) else { continue };
            let Some(p) = r.own.as_mut() else { continue };
            if p.sum == Some(sum) {
                p.seen = None;
            } else if p.seen.replace(sum) == Some(sum) {
                self.counts.unsaid.fetch_add(1, Relaxed);
                let what = format!("{address:#x}: {:?}", r.layout.as_ref().map(|l| l.desc));
                self.read_again(handle, r);
                drop(books);
                self.odd("a texture in memory the title wrote without a word", || what);
            }
        }
    }

    // ---- The card's end.

    fn done(&self, what: Done) {
        match what {
            Done::Filled(job) => self.publish(job),
            Done::Failed(job) => self.failed_job(job),
            Done::Moved(tex) => self.moved(&tex),
            Done::Captured(done) => self.captured(done),
        }
    }

    /// A texture lies elsewhere from now on: the slots that show it are written anew. (Lists that read them have the other place until they have run.)
    fn moved(&self, tex: &Arc<Tex>) {
        let handles = lock(&tex.by).clone();
        for handle in handles {
            let told = self.books().get(handle).filter(|r| r.shown.as_ref().is_some_and(|t| Arc::ptr_eq(t, tex))).map_or(Vec::new(), |r| r.asks());
            self.tell(handle, told);
        }
    }

    /// Slots that show a handle are to look what there is to show now.
    fn tell(&self, handle: u64, slots: Vec<Ask>) {
        if let Some(who) = self.tell.get().and_then(Weak::upgrade) {
            for (slot, turn, words) in slots {
                who.arrived(slot, turn, &|| self.seen(handle, words.as_ref()));
            }
        }
    }

    /// A failed job's texture is not shown and does not stay in the books for later use or snapshot capture.
    fn discard_failed(&self, handle: u64, tex: &Arc<Tex>) {
        tex.mark_failed();
        let mut books = self.books();
        let Books { all, store, .. } = &mut *books;
        store.forget_tex(tex);
        if let Some(r) = record(all, handle).filter(|r| r.latest.as_ref().is_some_and(|t| Arc::ptr_eq(t, tex))) {
            r.name = None;
            r.latest = r.shown.clone();
            r.whole = false;
        }
    }

    /// The card is through with a texture: every slot that shows its handle shows it.
    fn publish(&self, job: Job) {
        let Job { handle, into: tex, uploads, kept, since } = job;
        // (What the rows lay in is free again at once. But a buffer of its own for a large level takes the driver a while to let go: whoever waits
        // for the texture has it first.)
        let over = (uploads, kept);
        let there = tex.there().is_some();
        if !there {
            tex.mark_failed();
            self.discard_failed(handle, &tex);
        }
        let late = late_files();
        if !late.is_zero() {
            std::thread::sleep(late.saturating_sub(since.elapsed()));
        }
        self.arrive(handle, there.then_some(&tex));
        drop(over);
        let (c, way) = (&self.counts, since.elapsed().as_micros() as u64);
        c.shown.fetch_add(1, Relaxed);
        c.way.fetch_add(way, Relaxed);
        c.way_most.fetch_max(way, Relaxed);
    }

    /// A job whose copies did not complete: keep showing whatever the handle showed before, and forget its destination.
    fn failed_job(&self, job: Job) {
        let Job { handle, into: tex, uploads, kept, since: _ } = job;
        drop((uploads, kept));
        self.discard_failed(handle, &tex);
        self.arrive(handle, None);
    }

    /// What was on its way to a handle is there, or came to nothing.
    fn arrive(&self, handle: u64, tex: Option<&Arc<Tex>>) {
        // (The one before may go with this: not while the handles are locked.)
        let mut before = None;
        let told = {
            let mut books = self.books();
            if let Some(tex) = tex {
                // (Those that show something else by now are forgotten from time to time.)
                let mut by = lock(&tex.by);
                if by.len() >= 16 && by.len().is_power_of_two() {
                    by.retain(|&h| books.get(h).is_some_and(|r| r.shown.as_ref().is_some_and(|t| Arc::ptr_eq(t, tex))));
                }
                if !by.contains(&handle) {
                    by.push(handle);
                }
            }
            books.get(handle).map_or(Vec::new(), |r| {
                r.flying -= 1;
                r.came = r.came.wrapping_add(1);
                if tex.is_some() {
                    before = std::mem::replace(&mut r.shown, tex.cloned());
                }
                if r.own.as_ref().is_some_and(|p| p.again) {
                    self.read_again(handle, r);
                }
                // (A slot whose handle never had anything keeps what it showed before.)
                if r.shown.is_some() || r.own.is_some() { r.asks() } else { Vec::new() }
            })
        };
        self.tell(handle, told);
        *lock(&self.done.0) += 1;
        self.done.1.notify_all();
        drop(before);
    }

    /// Sends textures to the card and shows them when they are there, until the process ends.
    pub(crate) fn work(&self) {
        self.ranks.join();
        super::strayed::begin(self.card.luid());
        if let Some(card) = super::figures::card_ids() {
            super::itself::begin(card);
        }
        let mut worker = Worker::default();
        loop {
            if worker.turn(&self.card, &mut |d| self.done(d)) {
                self.trim();
            }
            worker.wait(&self.card);
        }
    }

    /// The next one that waits for a thread to lay it out is through when this returns.
    #[cfg(test)]
    pub(crate) fn once(&self) {
        let next = lock(&self.loads.0).pop_front();
        if let Some(l) = next {
            self.lay(&l);
        }
        let mut worker = Worker::default();
        loop {
            worker.turn(&self.card, &mut |d| self.done(d));
            if worker.idle(&self.card) {
                break;
            }
            worker.wait(&self.card);
        }
    }

    /// Everything that was asked for is done when this returns.
    #[cfg(test)]
    pub(crate) fn settle(&self) {
        loop {
            let Some(l) = lock(&self.loads.0).pop_front() else { break };
            self.lay(&l);
        }
        let mut worker = Worker::default();
        loop {
            worker.turn(&self.card, &mut |d| self.done(d));
            if worker.idle(&self.card) {
                break;
            }
            worker.wait(&self.card);
        }
        // (One that was written while it was on its way comes again.)
        if !lock(&self.loads.0).is_empty() {
            self.settle();
        }
    }

    fn lay(&self, l: &Load) {
        match &l.bytes {
            Bytes::Kept(bytes) => {
                self.load(l.handle, &l.tex, &l.layout, bytes);
                self.staged.fetch_sub(bytes.len(), Relaxed);
            }
            Bytes::At(address) => self.load_plain(l, *address),
        }
    }

    /// Lays loaded textures and those in the title's memory out, and looks after the latter, until the process ends.
    pub(crate) fn work_loads(&self) {
        self.ranks.join();
        loop {
            let load = {
                let mut all = lock(&self.loads.0);
                loop {
                    match all.pop_front() {
                        Some(l) => break Some(l),
                        // (One at a time is enough for that.)
                        None if self.round.try_lock().is_ok_and(|r| r.0.elapsed() >= ROUND) => break None,
                        None => all = self.loads.1.wait_timeout(all, ROUND).unwrap_or_else(|e| e.into_inner()).0,
                    }
                }
            };
            match load {
                Some(l) => self.lay(&l),
                None => self.look_over(),
            }
        }
    }

    /// Applies a change of the RAM→VRAM cache row at once.
    pub(crate) fn refresh_host_cache(&self) {
        self.trim();
    }

    /// Textures nobody shows go when the card has no room for them, or Windows hardly any memory left to promise: what lies on the card counts there too.
    fn trim(&self) {
        let budget = self.card.budget();
        if let Some((room, used)) = budget {
            self.card.fetch_back(super::strayed::bytes(), used, room);
        }
        let (_, spare) = self.card.memory();
        // (While some lie beside the card, those nobody shows go first.)
        let (beside, _) = self.card.memory_beside();
        self.card.snapshot_trim();
        let (held, ours) = self.card.snapshot_holds();
        let allowed = HostCache::allowed_bytes(ours);
        // (What the player turned off goes at once.)
        let allowed = if host_cache::off() {
            allowed
        } else {
            let mut fell = lock(&self.fell);
            let (next, falls) = host_cache::eased(self.host_limit.load(Relaxed), allowed, held, fell.elapsed() >= GIVE_EVERY);
            if falls {
                *fell = Instant::now();
            }
            next
        };
        self.host_limit.store(allowed, Relaxed);
        self.card.snapshot_set_limit(allowed);
        let mut released = Vec::new();
        let mut books = self.books();
        let tick = books.store.host.tick();
        books.store.host.expire(tick, &mut released);
        books.store.host.allowed = allowed;
        books.store.host.trim(&mut released);
        // Release expired snapshots first, so that enforcing the allocated pool limit does not evict the cache twice.
        released.clear();
        while self.card.snapshot_holds().0 > allowed {
            let Some(snap) = books.store.host.evict_one() else { break };
            drop(snap);
        }
        let kept = books.store.kept_bytes;
        let pressure = budget.is_some_and(|(room, used)| under_pressure(room, used));
        let most = budget.map_or(UNTOLD, |(budget, used)| {
            let others = used.saturating_sub(spare + kept);
            budget.saturating_sub(reserve(budget)).saturating_sub(others).saturating_sub(beside)
        });
        // Leave room only for captures that actually still hold VRAM while waiting for their copy to finish.
        let headroom = self.counts.capture_bytes.load(Relaxed).min(CAPTURE_HEADROOM);
        let most = most.min(promise::may_stay(kept, spare)).saturating_sub(headroom);
        let evicted = books.store.trim(most);
        self.counts.trimmed.fetch_add(evicted.len() as u64, Relaxed);
        let chosen = self.take_evicted(&mut books, evicted, allowed, pressure, &mut released);
        books.store.host.publish();
        drop(books);
        drop(released);
        let captures = self.captures(chosen);
        if host_cache::off() {
            self.card.snapshot_clear();
        }
        for capture in captures {
            self.card.send_capture(capture);
        }
    }

    /// Which textures that just left VRAM are to have a snapshot, if the cache is on and has room for them; those with a live snapshot keep it. (The
    /// snapshots are made without the books, by [`Self::captures`].)
    fn take_evicted(&self, books: &mut Books, evicted: Vec<(Name, Key, Arc<Tex>)>, allowed: u64, pressure: bool, released: &mut Vec<Arc<HostSnapshot>>) -> Vec<Chosen> {
        let off = host_cache::off() || allowed == 0;
        let mut pending = self.counts.capture_bytes.load(Relaxed);
        let mut chosen = Vec::new();
        for (name, key, tex) in evicted {
            if tex.failed() {
                books.store.host.clear_resident(name, &key);
                continue;
            }
            if off {
                continue;
            }
            if !pressure {
                books.store.host.skip_no_pressure();
                continue;
            }
            let tick = books.store.host.tick();
            if books.store.host.refresh(name, &key, tick, released) {
                continue;
            }
            let held = tex.bytes();
            if held == 0 || pending.saturating_add(held) > CAPTURE_PENDING_MAX {
                books.store.host.skip();
                continue;
            }
            pending += held;
            chosen.push(Chosen { name, key, tex, held, tick });
        }
        chosen
    }

    /// Makes room for snapshots of these, to be filled by the copy queue. Without the books: a chunk of memory takes Windows milliseconds to make or to
    /// take back, and everybody who draws needs the books.
    fn captures(&self, chosen: Vec<Chosen>) -> Vec<Capture> {
        let mut captures = Vec::new();
        for Chosen { name, key, tex, held, tick } in chosen {
            let Some(layout) = self.layout(&key) else {
                self.books().store.host.skip();
                continue;
            };
            // (It goes without the books.)
            let mut drop_old = || {
                let old = self.books().store.host.evict_one();
                old.is_some()
            };
            match self.card.capture_snapshot(&tex, &layout, &mut drop_old) {
                Ok(snap) => {
                    self.counts.capturing.fetch_add(1, Relaxed);
                    let pending = self.counts.capture_bytes.fetch_add(held, Relaxed) + held;
                    self.books().store.host.note_pending(pending);
                    captures.push(Capture { name, key, tex, snap, held_bytes: held, tick });
                }
                Err(why) if why == SNAPSHOT_FULL => self.books().store.host.skip(),
                Err(why) => {
                    self.books().store.host.capture_failed();
                    host_cache::failed();
                    self.counts.host_errors.fetch_add(1, Relaxed);
                    self.odd("a texture that could not be kept", || format!("{}/{}: {why}", name.path, name.index));
                }
            }
        }
        captures
    }

    // ---- Views.

    /// The view of a handle is written into a slot in this turn: what there is to show, and it is told of everything that comes.
    pub(crate) fn view(&self, handle: u64, slot: u32, turn: u32, words: Option<&[u32; 10]>) -> Seen {
        {
            let mut books = self.books();
            let Some(r) = books.get(handle) else {
                drop(books);
                self.stale("a view", handle);
                return Seen::Nothing;
            };
            if r.slots.len() >= r.look_at {
                if let Some(who) = self.tell.get().and_then(Weak::upgrade) {
                    r.slots.retain(|&s, &mut (turn, _)| who.there(s, turn));
                }
                r.look_at = (2 * r.slots.len()).max(64);
            }
            r.slots.insert(slot, (turn, words.copied()));
        }
        self.seen(handle, words)
    }

    /// What there is to show of a handle just now with these words.
    fn seen(&self, handle: u64, words: Option<&[u32; 10]>) -> Seen {
        let (tex, coming) = {
            let mut books = self.books();
            match books.get(handle) {
                Some(r) => match &r.shown {
                    Some(t) => (t.clone(), r.coming(words, t)),
                    None if r.flying > 0 => return Seen::Coming,
                    None => return Seen::Nothing,
                },
                None => return Seen::Nothing,
            }
        };
        Seen::Here { what: shown(&tex, words), coming }
    }

    /// What the books say of the textures a slot shows, for the log.
    pub(crate) fn said_of(&self, slot: u32) -> String {
        let books = self.books();
        let of = books.all.iter().filter_map(|(_, r)| r.as_deref()).filter_map(|r| r.slots.get(&slot).map(|s| (r, s.0)));
        let all: Vec<String> = of
            .map(|(r, turn)| {
                let own = r.own.as_ref().map(|p| format!(", the title's own at {:#x} (again: {}, left: {})", p.address, p.again, p.left));
                let shown = r.shown.as_ref().map(|t| t.held);
                let (what, open) = (&r.key[2..10], r.changes.iter().map(|c| (c.first, c.open, c.issued)).collect::<Vec<_>>());
                format!("turn {turn}, {what:?} shown from {shown:?}, {} on their way, {} came, changes {open:?}{}", r.flying, r.came, own.unwrap_or_default())
            })
            .collect();
        if all.is_empty() { "of nobody's".into() } else { all.join("; ") }
    }

    /// What a handle shows with these words right now, for work that is about to read it: one that is on its way is waited for.
    pub(crate) fn now(&self, handle: u64, words: Option<&[u32; 10]>, limit: Duration) -> Option<FileTexture> {
        let mut first = None;
        let mut ready = || {
            let mut books = self.books_lending();
            let Some(r) = books.get(handle) else { return true };
            let first = *first.get_or_insert(r.came);
            // (One the title writes faster than it is brought: the next may have been read before the last write, the one behind it was not.)
            let enough = r.own.is_some() && r.came.wrapping_sub(first) >= 2;
            enough || r.flying == 0 || r.shown.as_ref().is_some_and(|t| !r.coming(words, t))
        };
        if !ready() {
            self.wait(limit, &For::Handle(handle), ready);
        }
        let tex = self.books().get(handle)?.shown.clone()?;
        shown(&tex, words)
    }

    /// What somebody stands still for goes before the rest that is not on its way to the card yet.
    fn first(&self, who: &For) {
        let mut books = self.books();
        let mut wanted = |handle: u64| match who {
            For::Handle(h) => *h == handle,
            For::Slot(slot) => books.get(handle).is_some_and(|r| r.slots.contains_key(slot)),
        };
        {
            // (Those of a handle keep their order. Which handle's is laid out sooner is nobody's business.)
            let mut loads = lock(&self.loads.0);
            if let Some(l) = loads.iter().position(|l| wanted(l.handle)).and_then(|n| loads.remove(n)) {
                loads.push_front(l);
            }
        }
        self.card.first(wanted);
    }

    /// Waits until something is so that textures which arrive make so. Whether it is. What is waited for goes first, and so do those who bring it.
    pub(crate) fn wait(&self, limit: Duration, who: &For, mut so: impl FnMut() -> bool) -> bool {
        /// It is looked for again so often: its rows may still be being laid out, and one the title writes itself may be wanted twice.
        const LOOK: Duration = Duration::from_millis(1);
        let end = Instant::now() + limit;
        let _waits = self.card.waits();
        let (mut looked, mut lent) = (None::<Instant>, None);
        loop {
            // (Without the lock below: whoever brings a texture wants both.)
            if looked.is_none_or(|l| l.elapsed() >= LOOK) {
                self.first(who);
                looked = Some(Instant::now());
            }
            let done = lock(&self.done.0);
            if so() {
                return true;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            if lent.is_none() {
                lent = Some(self.ranks.lend());
            }
            drop(self.done.1.wait_timeout(done, left.min(LOOK)).unwrap_or_else(|e| e.into_inner()));
        }
    }

    pub(crate) fn frame(&self) {
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        // (Most frames nothing leaves: those need not wait for whoever has the handles.)
        if now < self.first_left.load(Relaxed).saturating_add(FRAMES) {
            return;
        }
        let Some(gone) = self.books().leaving.due(now) else { return };
        if let Some(who) = self.tell.get().and_then(Weak::upgrade) {
            gone.flatten().for_each(|(slot, turn)| who.left(slot, turn));
        }
    }

    /// A loaded texture nothing of the title's names any more goes. What it had is given back, for the caller to let go of without the lock.
    #[must_use]
    fn unnamed(&self, books: &mut Books, handle: u64) -> Option<Box<Record>> {
        let over = books.get(handle).and_then(|r| r.loaded.as_ref()).is_some_and(|l| l.told && !l.named && l.objects == 0);
        if !over {
            return None;
        }
        self.counts.released.fetch_add(1, Relaxed);
        books.remove(handle, self.frame.load(Relaxed))
    }

    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let (there, slots, flying, open, kept, kept_bytes, plain, host) = {
            let b = self.books();
            let all = b.all.iter().filter_map(|(_, r)| r.as_ref());
            let (there, slots, flying, open) = all.fold((0, 0, 0, 0), |(t, s, f, o), r| (t + 1, s + r.slots.len(), f + r.flying, o + r.changes.len()));
            (there, slots, flying, open, b.store.kept.len(), b.store.kept_bytes, b.plain.len(), b.store.host.line())
        };
        let host_restores = n(&c.host_restores);
        let host_errors = n(&c.host_errors);
        let odd: Vec<String> = lock(&self.odd).iter().map(|(k, n)| format!("{k} ({n})")).collect();
        let shown = n(&c.shown).max(1);
        format!(
            "files: {there} handles in {slots} slots ({} whole, {} that grow, {} loaded so far; {} given up), {} times finer, {} coarser, {open} changes open, {flying} on their way; \
             {} reads with {} MiB ({} failed), {} answered from the card ({} MiB not read); {} MiB laid out in {:.0} ms; {} shown, {:.2} ms after their first bytes, {:.0} at the most; \
             {} came to nothing, {} patched; {kept} kept with {} MiB, {} let go; the processor looked into {}, took {} beginnings; {} objects; {} stale; in the title's own memory {plain}: written {} times, and {} without a word; {} read, {} the same as before, {} \
             forgotten; {}{}; host {host}, restores {host_restores}, errors {host_errors}",
            n(&c.whole),
            n(&c.in_place),
            n(&c.loaded),
            n(&c.released),
            n(&c.grown),
            n(&c.shrunk),
            n(&c.reads),
            n(&c.read) >> 20,
            n(&c.failed),
            n(&c.found),
            n(&c.saved) >> 20,
            n(&c.laid) >> 20,
            n(&c.laying) as f64 / 1000.0,
            n(&c.shown),
            n(&c.way) as f64 / 1000.0 / shown as f64,
            n(&c.way_most) as f64 / 1000.0,
            n(&c.refused),
            n(&c.patched),
            kept_bytes >> 20,
            n(&c.trimmed),
            n(&c.images),
            n(&c.starts),
            n(&c.objects),
            n(&c.stale),
            n(&c.written),
            n(&c.unsaid),
            n(&c.plain),
            n(&c.same),
            n(&c.alone),
            self.card.line(),
            if odd.is_empty() { String::new() } else { format!("; odd: {}", odd.join(", ")) },
        )
    }
}

/// A piece's rows without gaps.
fn plain_rows(read: &Read<'_>, piece: (u32, u32)) -> Option<Vec<u8>> {
    let r = Rows::of(read.image, piece.0 - read.shift, 1);
    let mut to = vec![0; r.bytes() as usize];
    read.lay(&[piece], &[(0, r)], &mut to)[0].then_some(to)
}

/// The slices' rows, one behind the other.
fn joined(slices: BTreeMap<u32, Vec<u8>>) -> Vec<u8> {
    let mut all: Vec<Vec<u8>> = slices.into_values().collect();
    if all.len() == 1 { all.remove(0) } else { all.concat() }
}

/// A level's rows, slice after slice, as the title's readers get them.
fn picture(l: &Layout, level: u32, bytes: Vec<u8>) -> CpuImage {
    let r = Rows::of(l, level, 1);
    let of = |n: u32| (n >> level).max(1);
    let depth = if tiles::volume(l) { of(l.desc.depth) } else { tiles::slices(l) };
    CpuImage { bytes: bytes.into(), width: of(l.desc.width), height: of(l.desc.height), depth, row_bytes: r.row, rows: r.rows }
}

/// What the functions in place of the engine's streaming ask ([`super::handles`], which says what each is for).
impl Files {
    pub(super) fn hand_out(&self, range: &Range) -> u64 {
        match range.kind {
            Kind::Whole => &self.counts.whole,
            Kind::InPlace => &self.counts.in_place,
        }
        .fetch_add(1, Relaxed);
        let key = tiles::key(&range.desc);
        let mut r = Record::new(key, self.layout(&key), range.kind);
        (r.cpu_read, r.shifted, r.content) = (range.cpu_read, range.shifted, range.content);
        let new = (range.first, r.mips().max(range.first));
        let mut books = self.books();
        self.open(&mut books.store, &mut r, range.first, new);
        books.insert(r).unwrap_or(HANDLE)
    }

    pub(super) fn set_levels(&self, handle: u64, first: u32) {
        let mut books = self.books();
        let Books { all, store, .. } = &mut *books;
        let Some(r) = record(all, handle).filter(|r| r.loaded.is_none()) else {
            drop(books);
            return self.stale("levels", handle);
        };
        if first < r.target { &self.counts.grown } else { &self.counts.shrunk }.fetch_add(1, Relaxed);
        let new = r.brings(first);
        self.open(store, r, first, new);
    }

    pub(super) fn wants_reads(&self, handle: u64) -> bool {
        self.books().get(handle).and_then(|r| r.changes.back()).is_none_or(|c| c.issued || (!c.found && c.host.is_none()))
    }

    pub(super) fn not_read(&self, bytes: u64) {
        self.counts.saved.fetch_add(bytes, Relaxed);
    }

    pub(super) fn read_into(&self, handle: u64, offset: u64, bytes: u64) -> *mut u8 {
        self.counts.reads.fetch_add(1, Relaxed);
        self.counts.read.fetch_add(bytes, Relaxed);
        let block = self.blocks.take(bytes as usize);
        let at = block.at;
        let change = {
            let mut books = self.books();
            let open = books.get(handle).and_then(|r| r.changes.back_mut()).filter(|c| !c.issued && !c.found && c.host.is_none());
            open.map(|c| {
                c.open += 1;
                c.id
            })
        };
        if change.is_none() {
            self.stale("a read", handle);
        }
        let b = Arc::new(Buffer { block, bytes: bytes as usize, handle, change, offset, landed: Mutex::default() });
        self.buffers.write().unwrap_or_else(|e| e.into_inner()).insert(at, b);
        self.reading.fetch_add(1, Relaxed);
        at as *mut u8
    }

    pub(super) fn issued(&self, handle: u64) {
        let mut books = self.books();
        match books.get(handle).and_then(|r| r.changes.iter_mut().rev().find(|c| !c.issued)) {
            Some(c) => c.issued = true,
            None => {
                drop(books);
                return self.stale("the end of its reads", handle);
            }
        }
        self.advance(&mut books, handle);
    }

    pub(super) fn reads_pending(&self, handle: u64) -> bool {
        self.books().get(handle).is_some_and(|r| r.changes.iter().any(|c| c.open > 0))
    }

    pub(super) fn release(&self, handle: u64) {
        let gone = self.books_lending().remove(handle, self.frame.load(Relaxed));
        match gone {
            Some(r) => {
                self.counts.released.fetch_add(1, Relaxed);
                if r.changes.iter().any(|c| c.open > 0) {
                    self.odd("given up with reads on their way", || format!("{handle:#x}"));
                }
            }
            None => self.stale("the end", handle),
        }
    }

    pub(super) fn cpu_image(&self, handle: u64) -> Option<CpuImage> {
        self.books().get(handle)?.image.clone()
    }

    pub(super) fn hand_out_loaded(&self, l: &Loaded) -> u64 {
        self.counts.loaded.fetch_add(1, Relaxed);
        let key = tiles::key(&l.desc);
        let layout = self.layout(&key);
        let bytes: &[u8] = if l.memory == 0 || l.size == 0 {
            &[]
        } else {
            // SAFETY: the title has read all of the texture before it puts it in its place.
            unsafe { std::slice::from_raw_parts(l.memory as *const u8, l.size as usize) }
        };
        let tex = layout.as_ref().filter(|_| !bytes.is_empty()).map(|l| Tex::new(&self.card, &key, l, 0));
        if let Some(tex) = &tex {
            tex.came_whole();
        }
        let mut r = Record::new(key, layout.clone(), Kind::Whole);
        (r.latest, r.whole, r.flying) = (tex.clone(), true, u32::from(tex.is_some()));
        r.loaded = Some(Loading { named: false, told: false, objects: 0, start: bytes[..l.row_prefix_len.min(bytes.len())].into() });
        let Some(handle) = self.books().insert(r) else { return HANDLE };
        let (Some(tex), Some(layout)) = (tex, layout) else {
            self.odd("a loaded texture with nothing to show", || format!("{} bytes of {key:x?}", l.size));
            return handle;
        };
        // (Its memory may go as soon as it is in its place: what waits is a copy.)
        if self.staged.fetch_add(bytes.len(), Relaxed) + bytes.len() <= STAGED {
            lock(&self.loads.0).push_back(Load { handle, tex, layout, bytes: Bytes::Kept(bytes.to_vec()) });
            self.loads.1.notify_one();
        } else {
            self.staged.fetch_sub(bytes.len(), Relaxed);
            self.load(handle, &tex, &layout, bytes);
        }
        handle
    }

    pub(super) fn is_loaded(&self, handle: u64) -> bool {
        self.books().get(handle).is_some_and(|r| r.loaded.is_some())
    }

    pub(super) fn field_names(&self, handle: u64, names: bool) {
        let mut books = self.books();
        if let Some(l) = books.get(handle).and_then(|r| r.loaded.as_mut()) {
            (l.named, l.told) = (names, true);
            let gone = self.unnamed(&mut books, handle);
            drop(books);
            drop(gone);
        }
    }

    pub(super) fn level_image(&self, handle: u64, level: u32) -> Option<CpuImage> {
        self.counts.images.fetch_add(1, Relaxed);
        self.wait(LOOK, &For::Handle(handle), || self.books().get(handle).is_none_or(|r| r.flying == 0));
        let (tex, layout) = {
            let mut books = self.books();
            // (One with an object may be another by now: the title draws and copies into those.)
            let r = books.get(handle).filter(|r| r.loaded.as_ref().is_some_and(|l| l.objects == 0))?;
            (r.shown.clone()?, r.layout.clone()?)
        };
        Some(picture(&layout, level, self.card.read(&tex, &layout, level)?))
    }

    pub(super) fn memory_start(&self, handle: u64, bytes: usize) -> Result<Arc<[u8]>, String> {
        self.counts.starts.fetch_add(1, Relaxed);
        let mut books = self.books();
        let l = books.get(handle).and_then(|r| r.loaded.as_ref()).ok_or("no loaded texture")?;
        // (All that the title can reach of a texture this wide, or all there is.)
        if l.start.is_empty() && bytes > 0 { Err("nothing of its bytes is kept".into()) } else { Ok(l.start.clone()) }
    }

}

/// What the engine's objects of textures say ([`super::resources`]).
impl Files {
    /// It asks for one with a handle in the address's place, and describes the texture.
    pub(super) fn object_asked(&self, handle: u64, desc: &[u32; 14]) -> Asked {
        let mut books = self.books();
        let Some(r) = books.get(handle) else {
            drop(books);
            self.stale("an object", handle);
            return Asked::Nothing;
        };
        let Some(l) = r.loaded.as_mut() else { return Asked::Nothing };
        // (Whatever is in its gaps says nothing. How it lies in memory is left out where the title's own function made the description.)
        let same = (0..desc.len()).all(|i| matches!(i, 1 | 13) || desc[i] == r.key[i] || i == 11 && desc[i] == 0);
        if r.latest.is_none() || !same {
            self.odd("an object that is not like its texture", || format!("{handle:#x}: {desc:x?}, not {:x?}", r.key));
            return Asked::Refused;
        }
        l.objects += 1;
        self.counts.objects.fetch_add(1, Relaxed);
        Asked::Given
    }

    /// One of a handle is gone.
    pub(super) fn object_gone(&self, handle: u64) {
        let mut books = self.books();
        if let Some(l) = books.get(handle).and_then(|r| r.loaded.as_mut()) {
            l.objects = l.objects.saturating_sub(1);
            let gone = self.unnamed(&mut books, handle);
            drop(books);
            drop(gone);
        }
    }

    /// The title made one whose memory of its own begins at `address`, or has written all it wanted into the textures there.
    pub(super) fn memory_written(&self, address: u64) {
        let mut told = Vec::new();
        {
            let mut books = self.books_lending();
            let all: Vec<u64> = books.plain.range((address, [0; 14])..=(address, [u32::MAX; 14])).map(|(_, &h)| h).collect();
            for handle in all {
                let Some(r) = books.get(handle) else { continue };
                let Some(p) = r.own.as_mut() else { continue };
                self.counts.written.fetch_add(1, Relaxed);
                p.left = false;
                self.read_again(handle, r);
                told.extend(r.slots.iter().map(|(&slot, &(turn, _))| (handle, slot, turn)));
            }
        }
        if let Some(who) = self.tell.get().and_then(Weak::upgrade) {
            for (handle, slot, turn) in told {
                who.awaited(slot, turn, &|| self.books().get(handle).is_some_and(|r| r.flying > 0));
            }
        }
    }

    /// One whose memory begins there is gone.
    pub(super) fn memory_left(&self, address: u64) {
        let mut books = self.books();
        let all: Vec<u64> = books.plain.range((address, [0; 14])..=(address, [u32::MAX; 14])).map(|(_, &h)| h).collect();
        for handle in all {
            if let Some(p) = books.get(handle).and_then(|r| r.own.as_mut()) {
                p.left = true;
            }
        }
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
pub(super) mod tests;
