//! The card's side of the files' textures (`docs/PC_RENDER.md`, "The files' textures"): memory for them, the textures ([`Tex`]), room in which the
//! processor lays their rows out ([`Card::lay`]), and the queue that copies those ([`Worker`]).
//!
//! Nobody writes to such a texture once it can be seen. So it lies in the layout COMMON for good: the copying queue writes it there and every
//! program reads it there, without a barrier. Its memory is a stretch of a heap, in steps of 4 KiB for small textures and of 64 KiB for all
//! others. A stretch is looked for from the first heap on, so that the last ones run empty and can go. When much of the heaps is free and none is
//! empty, the textures of the emptiest move into the others ([`Card::choose`]): a texture is the same one wherever it lies ([`Tex`], [`Made`]).

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use clancy_native_formats::texture::Layout;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory4};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};
use windows::core::Interface;

use super::decode::{self, family, members, pc_format, typeless};
use super::files::Name;
use super::files_heat::{self as heat, Wanted};
use super::files_tiles::{self as tiles, Key, Read, Rows};
use super::limit;
use super::slow::{self, On};
use super::space::buffer_desc;
use crate::d3d::err;

/// Steps in which memory is dealt out: to textures whose finest level is small, and to all others.
const STEP: [u64; 2] = [4 << 10, 64 << 10];
/// Bytes of a heap for either. (A larger texture gets one of its own size.)
const HEAP: [u64; 2] = [4 << 20, 16 << 20];
/// A heap with nothing in it stays so long.
const KEPT: Duration = Duration::from_secs(5);
/// Textures that move at a time, and their bytes; the same when the card is short of memory. (The next go as soon as the card is through with those.
/// What the engine stands still for waits behind them: 256 with 48 MiB at a time were ten milliseconds of it.)
const MOVES: [(usize, u64); 2] = [(48, 8 << 20), (96, 16 << 20)];
/// A heap that is not empty after so long is used again, and left alone for a while.
const STUBBORN: Duration = Duration::from_secs(3);
const REST: Duration = Duration::from_secs(20);
/// Windows moved so much out of the card, and there is so much room for so long: the textures are laid into new heaps ([`Card::fetch_back`]). What that
/// came to is looked at so long after it.
const OUTSIDE: u64 = 192 << 20;
const ROOM: u64 = 384 << 20;
const STEADY: Duration = Duration::from_secs(10);
/// The card is short of memory when Windows lets us have less than so much more.
const SHORT: u64 = 768 << 20;
/// Textures beside the card come back when there is room for them and so much more.
const COMFORT: i64 = 512 << 20;
/// How often the textures are looked over for those that should change places with others beside the card ([`Card::weigh`]), and how many do at the most
/// each time and either way, beside the bytes of one heap of their kind.
const WEIGHED: Duration = Duration::from_secs(1);
const SWAPS: usize = 96;
/// One that changed places stays where it is for so long.
const SWAPPED: Duration = Duration::from_secs(30);
/// Why a texture did not change places: there is no room where it was to go. That is no failure.
const NO_PLACE: &str = "no place there";
/// Rows are laid out in buffers of so many bytes, of which there are so many while the card is busy with some.
const CHUNK: u64 = 16 << 20;
const CHUNKS: usize = 16;
/// Buffers for rows that nobody has used for a while go, but for these.
const CHUNKS_KEPT: usize = 2;
/// Textures nobody sees yet get a list of their own when finer levels with at least so many bytes are before them ([`Card::ahead`]).
const AHEAD: u64 = 4 << 20;
/// Bytes of one buffer of rows kept for the RAM-VRAM cache (GPU-visible system memory). A snapshot of more than half of that has one of its own size. (One
/// small snapshot that stays keeps the whole of it: with 16 MiB what outlived a rush held several times its own bytes.)
const SNAPSHOT_CHUNK: u64 = 4 << 20;
/// Windows takes whole pages of so many bytes for one of its own size.
const WHOLE_PAGES: u64 = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64;
/// Snapshot chunks nobody has anything in go back to Windows a few at a time ([`GIVE_AT_ONCE`]), so far apart. (Windows takes 0.15 ms for each MiB, and
/// nobody else gets to the card's memory meanwhile: 3 GiB at once were two frames of 190 and 245 ms.) Until then they are there for the next snapshot.
pub(super) const GIVE_EVERY: Duration = Duration::from_millis(25);
/// So many bytes of them go back at a time, and what the last of them has over that. (Nobody waits longer for it than that takes.)
const GIVE_AT_ONCE: u64 = 16 << 20;
/// So many heaps of textures go back at a time.
const GONE_AT_ONCE: usize = 2;
/// What went back so lately still counts as the snapshots': Windows does not say at once that it is free.
const GIVEN_LATELY: Duration = Duration::from_secs(1);
/// Why a snapshot could not be made room for: the limit is reached, not the card or the PC.
pub(super) const SNAPSHOT_FULL: &str = "snapshot budget exhausted";
/// Bytes of rows the card gets in one go, and textures.
const AT_ONCE: u64 = 16 << 20;
const MANY: usize = 256;
/// So many lists are on their way at most; what comes meanwhile goes into the next one together. (Some drivers are through with no more than about 200
/// lists a second, however little is in them: with one for each texture thousands wait there, and textures come many seconds late.)
const FLYING: usize = 3;
/// Where the card wants a level's rows to begin.
const PLACEMENT: u64 = D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT as u64;
const PITCH: u32 = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT;
/// How long the worker sleeps when there is nothing to do, and how often it tidies up.
const NAP: Duration = Duration::from_millis(100);
const TIDY: Duration = Duration::from_millis(250);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What nobody has of a heap (or of other things in a row), in stretches that do not touch.
#[derive(Default)]
pub(super) struct Stretches {
    free: BTreeMap<u64, u64>,
    /// The same by their length, and where they begin: there can be thousands.
    by_length: BTreeSet<(u64, u64)>,
}

impl Stretches {
    pub(super) fn of(bytes: u64) -> Stretches {
        Stretches::between(0, bytes)
    }

    pub(super) fn between(at: u64, bytes: u64) -> Stretches {
        Stretches { free: BTreeMap::from([(at, bytes)]), by_length: BTreeSet::from([(bytes, at)]) }
    }

    /// The shortest one that is long enough, or its beginning.
    pub(super) fn take(&mut self, bytes: u64) -> Option<u64> {
        let &(len, at) = self.by_length.range((bytes, 0)..).next()?;
        self.without(at);
        if len > bytes {
            self.with(at + bytes, len - bytes);
        }
        Some(at)
    }

    pub(super) fn give(&mut self, at: u64, bytes: u64) {
        let (mut at, mut len) = (at, bytes);
        if let Some((&before, &its)) = self.free.range(..at).next_back()
            && before + its == at
        {
            self.without(before);
            (at, len) = (before, its + len);
        }
        if let Some(its) = self.without(at + len) {
            len += its;
        }
        self.with(at, len);
    }

    fn with(&mut self, at: u64, len: u64) {
        self.free.insert(at, len);
        self.by_length.insert((len, at));
    }

    fn without(&mut self, at: u64) -> Option<u64> {
        let len = self.free.remove(&at)?;
        self.by_length.remove(&(len, at));
        Some(len)
    }

    #[cfg(test)]
    fn longest(&self) -> u64 {
        self.by_length.last().map_or(0, |&(len, _)| len)
    }

    #[cfg(test)]
    pub(super) fn all(&self) -> Vec<(u64, u64)> {
        self.free.iter().map(|(&at, &len)| (at, len)).collect()
    }

    /// The shortest free stretch with room for `bytes` at an offset that is a multiple of `align`.
    fn take_aligned(&mut self, bytes: u64, align: u64) -> Option<u64> {
        let (len, at) = *self.by_length.range((bytes, 0)..).find(|&(len, at)| {
            let start = at.next_multiple_of(align);
            start.checked_add(bytes).is_some_and(|end| end <= at + len) && *len >= bytes
        })?;
        let start = at.next_multiple_of(align);
        self.without(at);
        if start > at {
            self.with(at, start - at);
        }
        let end = start + bytes;
        if end < at + len {
            self.with(end, at + len - end);
        }
        Some(start)
    }
}

/// Whether a heap of `heap` bytes is to become empty for want of room: one on the card (`Some(false)`), or one beside it, for there is room again
/// (`Some(true)`). `left`: see [`Card::left`].
fn turns(wanted: bool, left: i64, comfort: i64, heap: u64) -> Option<bool> {
    if left == i64::MAX {
        None
    } else if left >= comfort + heap as i64 {
        Some(true)
    } else {
        (wanted && left < 0).then_some(false)
    }
}

struct Heap {
    heap: ID3D12Heap,
    bytes: u64,
    used: u64,
    stretches: Stretches,
    /// What lies in it, by where it begins.
    of: BTreeMap<u64, Weak<Tex>>,
    /// About how much the card reads of that ([`heat::reads`]), as it was when it was looked over last, and what came since.
    reads: u64,
    /// Nobody has anything of it since then.
    empty: Option<Instant>,
    /// It is to become empty, since then: nothing new goes into it.
    closing: Option<Instant>,
    /// That came to nothing, then.
    rests: Option<Instant>,
    /// It is ordinary memory, which the card reads over the bus ([`limit`]).
    beside: bool,
    born: Instant,
}

impl Heap {
    /// Whether it goes, if nobody has anything of it. `spare`: one of this kind may still stay for what comes next. (On a full card a heap that became
    /// empty went at once, a quarter of a second later the next texture needed one again, and Windows had to put something away for that.)
    fn goes(&mut self, short: bool, spare: &mut bool) -> bool {
        let Some(empty) = self.empty else { return false };
        if empty.elapsed() >= KEPT {
            return true;
        }
        if !short {
            return self.closing.is_some();
        }
        if self.beside || !std::mem::take(spare) {
            return true;
        }
        self.closing = None;
        false
    }
}

/// The heaps nobody has anything of any more.
fn without_empty(heaps: &mut [Vec<Option<Heap>>]) -> Vec<Heap> {
    heaps.iter_mut().flatten().filter_map(|h| h.take_if(|h| h.empty.is_some())).collect()
}

static THE_FILES: OnceLock<Weak<Card>> = OnceLock::new();

/// The files' heaps with nothing in them go back to the card at once: memory was refused to somebody.
pub(super) fn empties() {
    if let Some(card) = THE_FILES.get().and_then(Weak::upgrade) {
        card.empties();
    }
}

/// How far the textures are with new heaps for those Windows moved out ([`Card::fetch_back`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Back {
    /// Nothing to do, or not since when there is.
    #[default]
    No,
    Wanted(Instant),
    /// Heaps from before are to become empty. So much was outside.
    Moving(Instant, u64),
    /// All did, then.
    Over(Instant, u64),
}

/// Next state of [`Card::back`] for `outside` demoted bytes, `used`/`room` VRAM, and whether relief to ordinary memory is active.
fn step_back((now, stayed): (Back, u64), outside: u64, used: u64, room: u64, relieves: bool, at: Instant) -> Option<(Back, u64)> {
    let has_room = used.saturating_add(ROOM) <= room && !relieves;
    let wanted = outside >= stayed.saturating_add(OUTSIDE) && has_room;
    Some(match now {
        Back::No if wanted => (Back::Wanted(at), stayed),
        Back::No => (Back::No, stayed.min(outside)),
        Back::Wanted(_) if !wanted => (Back::No, stayed),
        Back::Wanted(since) if at.saturating_duration_since(since) >= STEADY => (Back::Moving(at, outside), stayed),
        Back::Moving(_, _) if !has_room => (Back::No, stayed),
        Back::Over(since, _) if at.saturating_duration_since(since) >= STEADY => (Back::No, outside),
        _ => return None,
    })
}

/// Where a texture is to lie.
#[derive(Clone, Copy, Debug, PartialEq)]
enum To {
    /// Wherever there is room: one that has just come, and one that has to leave its heap.
    New,
    Elsewhere,
    /// In a place on the card that is free already, or not at all; beside the card.
    Back,
    Beside,
}

/// What lies beside the card, as it was when it was looked over last: bytes that are hot, and bytes the engine wants at their finest level.
#[derive(Default)]
struct Beside {
    looked: Option<Instant>,
    hot: u64,
    finest: u64,
}

/// A stretch of a heap: of which kind and number, where, and how long.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    kind: usize,
    heap: usize,
    at: u64,
    bytes: u64,
}

/// Where a texture lies. Its memory goes back when the last who holds this lets go: whoever shows the resource, or has it in a list, does.
pub(super) struct Made {
    card: Arc<Card>,
    pub(super) resource: ID3D12Resource,
    place: Place,
    in_passes: Arc<AtomicBool>,
}

impl Made {
    /// A table that all passes of a frame share has it: it is read all the time.
    pub(super) fn named_by_passes(&self) {
        self.in_passes.store(true, Relaxed);
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        // (Letting go of many takes a while: the worker does, the resource first.)
        lock(&self.card.graves).push((self.resource.clone(), self.place));
    }
}

enum Stand {
    New,
    There(Arc<Made>),
    /// The card would not.
    Failed,
}

/// A texture of the files' on the card, with the levels from one on.
pub(super) struct Tex {
    me: Weak<Tex>,
    card: Arc<Card>,
    desc: D3D12_RESOURCE_DESC1,
    casts: Vec<DXGI_FORMAT>,
    /// Bytes of its finest level.
    finest: u64,
    /// The file's level that is its first one, the first of the file's that is filled, and how many it has.
    pub(super) base: u32,
    pub(super) held: u32,
    pub(super) levels: u32,
    made: Mutex<Stand>,
    /// The card has been told what to fill it with.
    filled: AtomicBool,
    /// An upload into it failed: it must not be shown, copied into, or kept as a snapshot source.
    failed: AtomicBool,
    /// Handles that have shown it. (Some do not any more.)
    pub(super) by: Mutex<Vec<u64>>,
    /// It came whole with its resource; nobody has it now; and it stands in a table that all passes share (for good: nobody says when it no longer does).
    whole: AtomicBool,
    nobodys: AtomicBool,
    in_passes: Arc<AtomicBool>,
    /// When it changed places with another last, in milliseconds since the card's books began (0: never).
    swapped: AtomicU64,
}

impl Tex {
    /// For the levels of `key` from `first` on. The card is asked for it when somebody needs it.
    pub(super) fn new(card: &Arc<Card>, key: &Key, layout: &Layout, first: u32) -> Arc<Tex> {
        let l = &layout.desc;
        let held = first.min(l.mips - 1);
        let top = |n: u32| (n >> held).max(1);
        // (Some cards want whole blocks in the first level.)
        let broken = l.block > 1 && (!top(l.width).is_multiple_of(l.block) || !top(l.height).is_multiple_of(l.block));
        let base = if broken && !card.broken_blocks { 0 } else { held };
        let format = pc_format(key[8]);
        let casts = if typeless(format) { Vec::new() } else { members(format).filter(|&m| m != format).map(|m| DXGI_FORMAT(m as i32)).collect() };
        let depth = if tiles::volume(layout) { (l.depth >> base).max(1) } else { l.depth.max(1) };
        let desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION(key[0] as i32),
            Width: u64::from((l.width >> base).max(1)),
            Height: (l.height >> base).max(1),
            DepthOrArraySize: depth as u16,
            MipLevels: (l.mips - base) as u16,
            Format: DXGI_FORMAT(format as i32),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            ..Default::default()
        };
        let finest = Rows::of(layout, base, 1).bytes();
        Arc::new_cyclic(|me| Tex {
            me: me.clone(),
            card: card.clone(),
            desc,
            casts,
            finest,
            base,
            held,
            levels: l.mips - base,
            made: Mutex::new(Stand::New),
            filled: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            by: Mutex::default(),
            whole: AtomicBool::new(false),
            nobodys: AtomicBool::new(false),
            in_passes: Arc::default(),
            swapped: AtomicU64::new(0),
        })
    }

    /// It came whole with its resource: that it has all its levels says nothing of how near it is.
    pub(super) fn came_whole(&self) {
        self.whole.store(true, Relaxed);
    }

    /// Whether anybody has it now.
    pub(super) fn set_nobodys(&self, nobodys: bool) {
        self.nobodys.store(nobodys, Relaxed);
    }

    /// See [`heat::cold`].
    fn cold(&self) -> u32 {
        if self.nobodys.load(Relaxed) {
            heat::NOBODYS
        } else if self.in_passes.load(Relaxed) {
            0
        } else {
            heat::cold(if self.whole.load(Relaxed) { Wanted::Whole } else { Wanted::From(self.held) }, self.finest)
        }
    }

    /// Where it lies, if it has a place. (Not under the heaps' lock: whoever makes it has this one and wants that.)
    fn place(&self) -> Option<Place> {
        if let Stand::There(m) = &*lock(&self.made) { Some(m.place) } else { None }
    }

    pub(super) fn failed(&self) -> bool {
        self.failed.load(Relaxed)
    }

    pub(super) fn mark_failed(&self) {
        self.failed.store(true, Relaxed);
    }

    /// Where it lies now; it is made if it was not. `None`: the card would not, or an upload into it failed.
    pub(super) fn there(&self) -> Option<Arc<Made>> {
        if self.failed() {
            return None;
        }
        let mut made = lock(&self.made);
        if self.failed() {
            return None;
        }
        if let Stand::New = *made {
            *made = self.make(None, To::New).map_or(Stand::Failed, Stand::There);
        }
        if let Stand::There(m) = &*made { Some(m.clone()) } else { None }
    }

    /// Bytes of its memory (0 while it has none, or after its upload failed).
    pub(super) fn bytes(&self) -> u64 {
        if self.failed() {
            return 0;
        }
        if let Stand::There(m) = &*lock(&self.made) { m.place.bytes } else { 0 }
    }

    /// (`since`: in a heap that is no older.)
    fn make(&self, since: Option<Instant>, to: To) -> Option<Arc<Made>> {
        let began = Instant::now();
        let made = self.placed(since, to);
        if made.as_ref().is_err_and(|why| why == NO_PLACE) {
            return None;
        }
        let made = made.map_err(|why| self.card.failed(&format!("a texture of a file's: {why}"))).ok();
        let c = &self.card.counts;
        c.making.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Making, began.elapsed());
        if let Some(m) = &made {
            c.made.fetch_add(1, Relaxed);
            c.alive.fetch_add(1, Relaxed);
            c.alive_bytes.fetch_add(m.place.bytes, Relaxed);
        }
        made.map(Arc::new)
    }

    fn placed(&self, since: Option<Instant>, to: To) -> Result<Made, String> {
        let device = &self.card.device;
        let ask = |alignment: u64| {
            let desc = D3D12_RESOURCE_DESC1 { Alignment: alignment, ..self.desc };
            // SAFETY: a plain query.
            (unsafe { device.GetResourceAllocationInfo2(0, 1, &desc, None) }, desc)
        };
        let small = (self.finest <= STEP[1]).then(|| ask(STEP[0])).filter(|(i, _)| i.Alignment == STEP[0] && i.SizeInBytes < HEAP[0]);
        let kind = usize::from(small.is_none());
        let (info, desc) = small.unwrap_or_else(|| ask(0));
        if info.SizeInBytes == u64::MAX {
            return Err(format!("{:?}: no texture of a card's", self.desc));
        }
        let (heap, place) = self.card.take(kind, info.SizeInBytes, (&self.me, self.cold()), since, to)?;
        let mut made: Option<ID3D12Resource> = None;
        let casts = (!self.casts.is_empty()).then_some(&self.casts[..]);
        // SAFETY: a stretch of a heap of ours that nobody else has; the description and the list live for the call.
        let created = unsafe { device.CreatePlacedResource2(&heap, place.at, &desc, D3D12_BARRIER_LAYOUT_COMMON, None, casts, &mut made) };
        match (created, made) {
            (Ok(()), Some(resource)) => Ok(Made { card: self.card.clone(), resource, place, in_passes: self.in_passes.clone() }),
            (created, _) => {
                self.card.give(place);
                Err(format!("{:?}: {created:?}", self.desc))
            }
        }
    }

    /// The number the card has for a level (the file's) of a slice.
    fn part(&self, level: u32, slice: u32) -> Option<u32> {
        let own = level.checked_sub(self.base).filter(|&l| l < self.levels)?;
        let slices = if self.desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(self.desc.DepthOrArraySize) };
        (slice < slices).then_some(own + slice * self.levels)
    }

    /// A view's words (`None`: of all there is) with the levels as this texture has them. `None`: the card has no such view of it.
    pub(super) fn view(&self, words: Option<&[u32; 10]>) -> Option<[u32; 10]> {
        let (dimension, depth) = (self.desc.Dimension, u32::from(self.desc.DepthOrArraySize));
        let volume = dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        let own = self.desc.Format.0 as u32;
        let mut w = words.copied().unwrap_or_else(|| {
            let mut w = [0u32; 10];
            (w[2], w[5]) = (D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING, u32::MAX);
            w[1] = match dimension {
                D3D12_RESOURCE_DIMENSION_TEXTURE1D => 2,
                D3D12_RESOURCE_DIMENSION_TEXTURE3D => 8,
                _ => 4,
            };
            if depth > 1 && !volume {
                (w[1], w[7]) = (w[1] + 1, depth);
            }
            w
        });
        // (A view with other dimensions than the texture's takes the card down.)
        let clamp = match (dimension, w[1]) {
            (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 2) | (D3D12_RESOURCE_DIMENSION_TEXTURE3D, 8) => 6,
            (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 3) => 8,
            (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 4) => 7,
            (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 5) => 9,
            (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 9) if depth >= 6 => 6,
            (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 10) if depth >= 6 => 8,
            _ => return None,
        };
        let asked = match pc_format(w[0]) {
            0 => own,
            f => f,
        };
        w[0] = (!typeless(asked) && family(asked) == family(own)).then_some(asked)?;
        let (first, count) = (w[4], w[5]);
        let begin = first.max(self.held).saturating_sub(self.base).min(self.levels - 1);
        if count != u32::MAX {
            w[5] = first.saturating_add(count).saturating_sub(self.base).saturating_sub(begin).clamp(1, self.levels - begin);
        }
        w[4] = begin;
        w[clamp] = (f32::from_bits(w[clamp]) - self.base as f32).max(0.0).to_bits();
        decode::part(&w, false, self.levels, depth, volume)?;
        Some(w)
    }
}

/// A buffer rows are laid out in: ordinary memory the card can read.
struct Chunk {
    resource: ID3D12Resource,
    cpu: usize,
    bytes: u64,
}

#[derive(Default)]
struct Room {
    /// (Whoever has rows in one holds it: one only this list holds is free.)
    all: Vec<Arc<Chunk>>,
    /// The one rows are laid out in just now, and how much of it is taken.
    now: Option<(Arc<Chunk>, u64)>,
    used: Option<Instant>,
    /// Since when it is looked at how many are free, and the fewest there were since then: nobody needed those.
    since: Option<Instant>,
    spare: usize,
}

impl Room {
    fn free(&self) -> usize {
        self.all.iter().filter(|c| Arc::strong_count(c) == 1).count()
    }

    /// Those nobody needed for a while, but for a few. (By how many were free all the time, not by when the last was used: while one plays there are
    /// always some rows to lay out, and what one busy moment took would never go back.)
    fn too_many(&mut self, now: Instant) -> Vec<Arc<Chunk>> {
        let since = *self.since.get_or_insert(now);
        if now.saturating_duration_since(since) < KEPT {
            return Vec::new();
        }
        self.since = Some(now);
        if self.used.is_some_and(|u| now.saturating_duration_since(u) >= KEPT) {
            self.now = None;
        }
        let free = self.free();
        let mut go = std::mem::replace(&mut self.spare, free).min(free).saturating_sub(CHUNKS_KEPT);
        let mut gone = Vec::new();
        self.all.retain(|c| {
            let goes = go > 0 && Arc::strong_count(c) == 1;
            if goes {
                go -= 1;
                gone.push(c.clone());
            }
            !goes
        });
        gone
    }
}

/// Rows for some levels and slices of a texture, kept until the card has copied them.
pub(super) struct Upload {
    chunk: Arc<Chunk>,
    parts: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
    bytes: u64,
    /// Snapshot ranges used by these parts: held until the fence is through, even if the cache drops the snapshot meanwhile.
    #[allow(dead_code)]
    blocks: Vec<Arc<SnapshotBlock>>,
}

/// One mapped GPU-visible chunk of rows kept for the RAM-VRAM cache; blocks are dealt out of these.
struct PoolChunk {
    chunk: Arc<Chunk>,
    free: Stretches,
    used: u64,
}

#[derive(Default)]
struct PoolState {
    chunks: BTreeMap<u64, PoolChunk>,
    bytes: u64,
    /// Bytes of the chunks somebody has something in. (Asked for with the books held that everybody who draws needs: not worked out anew each time.)
    held: u64,
    reserved: u64,
    limit: u64,
    /// What went back to Windows, and when ([`GIVEN_LATELY`]).
    given: VecDeque<(Instant, u64)>,
}

impl PoolState {
    /// Takes chunks out that nobody has anything in, the oldest first, as long as `more` wants another: it is told the bytes of those before it.
    fn empty(&mut self, more: impl Fn(u64) -> bool) -> Vec<Arc<Chunk>> {
        let mut taken = 0;
        let nobodys = self.chunks.iter().filter(|(_, c)| c.used == 0 && Arc::strong_count(&c.chunk) == 1);
        let empty: Vec<u64> = nobodys
            .take_while(|(_, c)| {
                let wants = more(taken);
                taken += c.chunk.bytes;
                wants
            })
            .map(|(&id, _)| id)
            .collect();
        let gone: Vec<Arc<Chunk>> = empty.into_iter().filter_map(|id| self.chunks.remove(&id)).map(|c| c.chunk).collect();
        let bytes: u64 = gone.iter().map(|c| c.bytes).sum();
        if bytes > 0 {
            self.bytes = self.bytes.saturating_sub(bytes);
            self.given.push_back((Instant::now(), bytes));
        }
        gone
    }
}

/// What came of making room for a snapshot.
enum MadeRoom {
    /// Empty chunks went back: there may be enough now.
    Made,
    /// There are no empty ones.
    NoneEmpty,
    /// The limit fell far below what lies there. That goes back at its pace ([`GIVE_EVERY`]): nothing new is made until then.
    Over,
}

/// Persistent system-memory buffers the card can read directly, where texture snapshots live.
#[derive(Default)]
struct SnapshotPool {
    state: Mutex<PoolState>,
    next: AtomicU64,
}

/// A range of one snapshot chunk, owned by the snapshot that holds it.
pub(super) struct SnapshotBlock {
    pool: Arc<SnapshotPool>,
    chunk_id: u64,
    chunk: Arc<Chunk>,
    offset: u64,
    bytes: u64,
}

impl SnapshotBlock {
    fn chunk(&self) -> &Arc<Chunk> {
        &self.chunk
    }
    fn offset(&self) -> u64 {
        self.offset
    }
}

impl Drop for SnapshotBlock {
    fn drop(&mut self) {
        let state = &mut *lock(&self.pool.state);
        if let Some(c) = state.chunks.get_mut(&self.chunk_id) {
            c.free.give(self.offset, self.bytes);
            c.used = c.used.saturating_sub(self.bytes);
            if c.used == 0 {
                state.held = state.held.saturating_sub(c.chunk.bytes);
            }
        }
    }
}

/// Detiled rows of one level of one slice, in a GPU-visible snapshot block.
#[derive(Clone)]
pub(super) struct HostPiece {
    pub(super) level: u32,
    pub(super) slice: u32,
    pub(super) block: Arc<SnapshotBlock>,
    /// Where the rows begin in the block.
    pub(super) at: u64,
    /// Bytes of the rows without padding.
    pub(super) bytes: u64,
    /// Bytes of the rows with pitch padding, as the copy queue moves them.
    pub(super) padded: u64,
    /// The same rows where the copy queue reads or writes them, with their place in the chunk.
    pub(super) footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
}

/// All rows of a whole texture kept in system memory the card reads directly.
pub(super) struct HostSnapshot {
    pub(super) pieces: Vec<HostPiece>,
    pub(super) bytes: u64,
}

impl HostSnapshot {
    fn check(layout: &Layout, first: u32, pieces: &[HostPiece]) -> Option<u64> {
        let mips = layout.desc.mips;
        let slices = tiles::slices(layout);
        let expected = mips.saturating_sub(first).saturating_mul(slices);
        if first >= mips || pieces.len() as u32 != expected {
            return None;
        }
        let mut seen = BTreeSet::new();
        let mut bytes = 0u64;
        for p in pieces {
            if p.level < first || p.level >= mips || p.slice >= slices || !seen.insert((p.level, p.slice)) {
                return None;
            }
            let r = Rows::of(layout, p.level, PITCH);
            let compact = u64::from(r.row) * u64::from(r.rows) * u64::from(r.depth);
            if p.bytes != compact || p.at > p.block.bytes || p.at.checked_add(r.bytes())? > p.block.bytes {
                return None;
            }
            bytes += compact;
        }
        (seen.len() as u32 == expected).then_some(bytes)
    }

    /// A snapshot of all pieces from level `first` on, or nothing if any piece is missing, repeated or out of its block.
    pub(super) fn new(layout: &Layout, first: u32, pieces: Vec<HostPiece>) -> Option<HostSnapshot> {
        let bytes = Self::check(layout, first, &pieces)?;
        Some(HostSnapshot { pieces, bytes })
    }

    pub(super) fn fits(&self, layout: &Layout, first: u32) -> bool {
        Self::check(layout, first, &self.pieces).is_some()
    }
}

/// A texture that left the card and whose rows are to be copied into its GPU-visible RAM snapshot.
pub(super) struct Capture {
    pub(super) name: Name,
    pub(super) key: Key,
    pub(super) tex: Arc<Tex>,
    pub(super) snap: HostSnapshot,
    pub(super) held_bytes: u64,
    /// Coarse seconds when the texture left VRAM: its TTL starts then, not when the copy ends.
    pub(super) tick: u64,
}

/// The finished copy, or why the snapshot could not be kept.
pub(super) struct Captured {
    pub(super) name: Name,
    pub(super) key: Key,
    pub(super) snap: Option<HostSnapshot>,
    pub(super) why: Option<String>,
    pub(super) held_bytes: u64,
    pub(super) tick: u64,
}

/// A texture to be filled, for a handle that shows it when it is.
pub(super) struct Job {
    pub(super) handle: u64,
    pub(super) into: Arc<Tex>,
    pub(super) uploads: Vec<Upload>,
    /// Levels it has in common with an older one: that, and the parts (its, ours).
    pub(super) kept: Option<(Arc<Tex>, Vec<(u32, u32)>)>,
    /// When its first bytes were there.
    pub(super) since: Instant,
}

impl Job {
    /// Of rows for the card.
    fn bytes(&self) -> u64 {
        self.uploads.iter().map(|u| u.bytes).sum()
    }

    /// Whether it writes to its texture. (Or it only waits until another has.)
    fn fills(&self) -> bool {
        self.kept.is_some() || !self.uploads.is_empty()
    }
}

/// Textures that are to be filled: those somebody stands still for ([`Card::first`]), and the rest, behind them.
#[derive(Default)]
struct Jobs {
    first: VecDeque<Job>,
    rest: VecDeque<Job>,
}

impl Jobs {
    fn none(&self) -> bool {
        self.first.is_empty() && self.rest.is_empty()
    }
}

struct Event(HANDLE);
// SAFETY: an event's handle, which any thread may use.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Event {
    fn new() -> Result<Event, String> {
        // SAFETY: a plain creation.
        unsafe { CreateEventW(None, false, false, None) }.map(Event).map_err(err("an event"))
    }
}

#[derive(Default)]
pub(super) struct Counts {
    made: AtomicU64,
    /// Microseconds.
    making: AtomicU64,
    failed: AtomicU32,
    alive: AtomicU64,
    alive_bytes: AtomicU64,
    lists: AtomicU64,
    /// Lists that went before finer levels which had been asked for earlier.
    ahead: AtomicU64,
    /// Lists that ended before a texture which builds on one of theirs ([`Card::barriers`]).
    cut: AtomicU64,
    uploaded: AtomicU64,
    parts: AtomicU64,
    parts_kept: AtomicU64,
    /// Times somebody had to wait for room to lay rows out in.
    waits: AtomicU64,
    read_back: AtomicU64,
    /// Textures that moved, their bytes, and heaps that were to become empty: did, did not.
    moved: AtomicU64,
    moved_bytes: AtomicU64,
    emptied: AtomicU64,
    stubborn: AtomicU64,
    /// Textures that came back to the card for colder ones, and their bytes.
    swapped: AtomicU64,
    swapped_bytes: AtomicU64,
}

/// See the module.
pub(super) struct Card {
    device: ID3D12Device10,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    /// The fence's last value. (Held while a list is sent: the values go up in the lists' order.)
    sent: Mutex<u64>,
    /// Textures in blocks may begin with a level that ends within one.
    broken_blocks: bool,
    heaps: Mutex<[Vec<Option<Heap>>; 2]>,
    graves: Mutex<Vec<(ID3D12Resource, Place)>>,
    /// Textures that are to lie elsewhere.
    moves: Mutex<VecDeque<Weak<Tex>>>,
    /// What lies beside the card goes by how much the card reads of it ([`heat`]). (`CLANCY_CARD_RELIEF_COLD=0`: by how full the heaps are, as before.)
    by_heat: AtomicBool,
    /// Textures that are to change places with others, after all of those, and which way; bytes of either kind that found no place on the card the last time.
    swaps: Mutex<VecDeque<(Weak<Tex>, To)>>,
    missed: [AtomicU64; 2],
    beside: Mutex<Beside>,
    /// Something hot lies beside the card.
    hot_beside: AtomicBool,
    began: Instant,
    /// Windows lets us have little more than we have.
    short: AtomicBool,
    /// Wine/vkd3d-proton: keep empty texture heaps allocated for stretch reuse and skip heap compaction moves.
    keep_heaps: AtomicBool,
    /// What Windows moved out comes back, and how much of it did not the last time.
    back: Mutex<(Back, u64)>,
    /// What is left until textures go beside the card ([`limit::left`]), less what was made since that was looked at.
    left: AtomicI64,
    fullness: Mutex<limit::Fullness>,
    room: Mutex<Room>,
    /// Whoever makes another buffer for rows. (Never kept while waiting for the card: the worker may wait for it.)
    widen: Mutex<()>,
    snapshots: Arc<SnapshotPool>,
    jobs: Mutex<Jobs>,
    captures: Mutex<VecDeque<Capture>>,
    /// Textures nobody sees yet go before finer levels ([`Card::ahead`]).
    goes_ahead: bool,
    /// Lists for this queue have barriers in them ([`super::card::copy_barriers`]).
    barriers: bool,
    /// How many stand still for a texture just now.
    waited: AtomicU32,
    /// Set when there is something to do; set when the card has come so far.
    woken: [Event; 2],
    adapter: Option<IDXGIAdapter3>,
    failures: Mutex<Vec<String>>,
    pub(super) counts: Counts,
}

impl Drop for Card {
    fn drop(&mut self) {
        let sent = *lock(&self.sent);
        if sent > 0 {
            // SAFETY: our fence; without an event the call returns when it has come so far.
            let _ = unsafe { self.fence.SetEventOnCompletion(sent, HANDLE::default()) };
        }
    }
}

impl Card {
    pub(super) fn new(device: &ID3D12Device) -> Result<Arc<Card>, String> {
        // SAFETY: plain creations and queries.
        unsafe {
            let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() };
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&desc).map_err(err("the files' queue"))?;
            let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS8::default();
            let asked = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS8, (&raw mut o).cast(), size_of_val(&o) as u32);
            let adapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)).and_then(|f| f.EnumAdapterByLuid(device.GetAdapterLuid())).ok();
            let card = Arc::new(Card {
                queue,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(err("the files' fence"))?,
                sent: Mutex::new(0),
                broken_blocks: asked.is_ok() && o.UnalignedBlockTexturesSupported.as_bool(),
                heaps: Mutex::default(),
                graves: Mutex::default(),
                moves: Mutex::default(),
                by_heat: AtomicBool::new(crate::engine::stays_on("CLANCY_CARD_RELIEF_COLD")),
                swaps: Mutex::default(),
                missed: Default::default(),
                beside: Mutex::default(),
                hot_beside: AtomicBool::new(false),
                began: Instant::now(),
                short: AtomicBool::new(false),
                keep_heaps: AtomicBool::new(crate::panels::on_wine()),
                back: Mutex::default(),
                left: AtomicI64::new(i64::MAX),
                fullness: Mutex::default(),
                room: Mutex::default(),
                snapshots: Arc::new(SnapshotPool::default()),
                jobs: Mutex::default(),
                captures: Mutex::default(),
                goes_ahead: super::stays_on("CLANCY_NATIVE_FILES_AHEAD"),
                barriers: super::card::copy_barriers(),
                widen: Mutex::default(),
                waited: AtomicU32::new(0),
                woken: [Event::new()?, Event::new()?],
                adapter,
                failures: Mutex::default(),
                counts: Counts::default(),
                device: device.cast().map_err(err("the device is no ID3D12Device10"))?,
            });
            let _ = THE_FILES.set(Arc::downgrade(&card));
            Ok(card)
        }
    }

    /// Keeps GPU resources of a failed, possibly submitted list alive while the device is still there; a gone device frees them.
    fn retain_if_live<T>(&self, items: Vec<T>) {
        // SAFETY: a plain device query.
        if unsafe { self.device.GetDeviceRemovedReason() }.is_ok() {
            std::mem::forget(items);
        }
    }

    /// Counts what the card would not do, and says the first few.
    fn failed(&self, why: &str) {
        self.counts.failed.fetch_add(1, Relaxed);
        let mut all = lock(&self.failures);
        if all.len() < 12 && !all.iter().any(|w| w == why) {
            tracing::warn!(why, "PC renderer: a file's texture");
            all.push(why.to_owned());
        }
    }

    /// A stretch of a heap of this kind for a texture that is so cold, and the heap. (`since`: one on the card that is no older.)
    fn take(&self, kind: usize, bytes: u64, (of, cold): (&Weak<Tex>, u32), since: Option<Instant>, to: To) -> Result<(ID3D12Heap, Place), String> {
        let bytes = bytes.max(1).next_multiple_of(STEP[kind]);
        let size = HEAP[kind].max(bytes);
        let mut heaps = lock(&self.heaps);
        // (What is free on the card costs nothing more. What is beside it is for when no more is to be had there.)
        let by_heat = self.by_heat.load(Relaxed);
        let away = by_heat && cold >= heat::AWAY;
        // (One that has just come and is hot may take a little of what is to stay free: the coldest heap leaves for it at the next look. One that has to leave
        // its heap may not, or a card with nothing but hot ones would never be done.)
        let more = if by_heat && to == To::New && cold <= heat::HOT { limit::lent() } else { 0 };
        let full = since.is_none() && limit::beside() && self.left.load(Relaxed) + more < size as i64;
        // (What leaves its heap for want of room leaves the card: in the holes of its other heaps it would only be in the way of the next.)
        let relief = to == To::Elsewhere && since.is_none() && self.relieves();
        let places: &[bool] = match to {
            To::Back => &[false],
            To::Beside => &[true],
            _ if relief && limit::ordinary_has(size) => &[true],
            _ if !full => &[false],
            // (What is free on the card is for the hot ones that lie beside it.)
            _ if away && self.hot_beside.load(Relaxed) => &[true, false],
            _ => &[false, true],
        };
        for &beside in places {
            for (n, h) in heaps[kind].iter_mut().enumerate() {
                if let Some(h) = h
                    && h.beside == beside
                    && h.closing.is_none()
                    && since.is_none_or(|s| h.born >= s)
                    && let Some(at) = h.stretches.take(bytes)
                {
                    h.empty = None;
                    h.used += bytes;
                    h.reads += heat::reads(cold, bytes);
                    h.of.insert(at, of.clone());
                    return Ok((h.heap.clone(), Place { kind, heap: n, at, bytes }));
                }
            }
        }
        if to == To::Back {
            return Err(NO_PLACE.into());
        }
        let make = |properties: D3D12_HEAP_PROPERTIES| {
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: size,
                Properties: properties,
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
                ..Default::default()
            };
            let mut heap: Option<ID3D12Heap> = None;
            // SAFETY: a plain creation.
            unsafe { self.device.CreateHeap(&desc, &mut heap) }.map(|()| heap)
        };
        let ordinary = ((full || to == To::Beside) && limit::ordinary_has(size)).then(|| make(limit::ordinary()).ok().flatten()).flatten();
        let beside = ordinary.is_some();
        let heap = match ordinary {
            Some(heap) => Some(heap),
            None if to == To::Beside => return Err(NO_PLACE.into()),
            None => {
                let of_the_card = || make(D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() });
                let heap = super::card::again(of_the_card, || drop(without_empty(&mut *heaps))).map_err(err("a heap for textures"))?;
                if let Some(h) = &heap {
                    super::card::yields(&self.device, h);
                }
                self.left.fetch_sub(size as i64, Relaxed);
                if let Some(heap) = &heap {
                    super::probe::heap(&self.device, "of textures", heap);
                }
                heap
            }
        };
        let heap = heap.ok_or("no heap for textures")?;
        let mut stretches = Stretches::of(size);
        let at = stretches.take(bytes).ok_or("a heap too short")?;
        let of = BTreeMap::from([(at, of.clone())]);
        let new = Some(Heap { heap: heap.clone(), bytes: size, used: bytes, stretches, of, reads: heat::reads(cold, bytes), empty: None, closing: None, rests: None, beside, born: Instant::now() });
        let n = match heaps[kind].iter().position(Option::is_none) {
            Some(n) => {
                heaps[kind][n] = new;
                n
            }
            None => {
                heaps[kind].push(new);
                heaps[kind].len() - 1
            }
        };
        Ok((heap, Place { kind, heap: n, at, bytes }))
    }

    /// Whether textures have to go beside the card now.
    fn relieves(&self) -> bool {
        limit::beside() && self.left.load(Relaxed) < 0
    }

    fn empties(&self) {
        // (Whoever has them now may be the one that waits for memory.)
        let gone = self.heaps.try_lock().ok().map(|mut heaps| without_empty(&mut *heaps));
        drop(gone);
    }

    fn give(&self, p: Place) {
        let mut heaps = lock(&self.heaps);
        if let Some(Some(h)) = heaps[p.kind].get_mut(p.heap) {
            h.stretches.give(p.at, p.bytes);
            h.of.remove(&p.at);
            h.used -= p.bytes;
            if h.used == 0 {
                h.empty = Some(Instant::now());
            }
        }
    }

    /// Chooses the emptiest heap of either kind to become empty, if much of the heaps is free and the others have room for what is in it. Then all of
    /// its textures are to move.
    fn choose(&self) {
        if self.keep_heaps.load(Relaxed) {
            return;
        }
        let short = self.short.load(Relaxed);
        let since = (!self.relieves()).then(|| self.moving()).flatten();
        let (mut moves, mut busy) = (Vec::new(), false);
        for (kind, heaps) in lock(&self.heaps).iter_mut().enumerate() {
            let (mut all, mut free, mut closing) = (0, 0, 0);
            for h in heaps.iter_mut().flatten() {
                if h.closing.is_some_and(|c| c.elapsed() >= STUBBORN) {
                    (h.closing, h.rests) = (None, Some(Instant::now()));
                    self.counts.stubborn.fetch_add(1, Relaxed);
                }
                closing += usize::from(h.closing.is_some());
                if !h.beside && h.used > 0 {
                    all += h.bytes;
                    free += h.bytes - h.used;
                }
            }
            let rested = |h: &Heap| h.closing.is_none() && h.used > 0 && h.rests.is_none_or(|r| r.elapsed() >= REST);
            if let Some(since) = since {
                if closing == 0
                    && let Some(h) = heaps.iter_mut().flatten().filter(|h| !h.beside && h.born < since && rested(h)).min_by_key(|h| h.born)
                {
                    h.closing = Some(Instant::now());
                    closing = 1;
                    moves.extend(h.of.values().cloned());
                }
                busy |= closing > 0;
                continue;
            }
            // (A texture with a heap of its own size goes the same way, and comes back when there is room for that much.)
            let own_size = |h: &Heap, from: bool| self.by_heat.load(Relaxed) && (!from || self.left.load(Relaxed) >= limit::comfort(COMFORT) + h.bytes as i64);
            let fitting = |h: &Heap, from: bool| h.bytes == HEAP[kind] || own_size(h, from);
            // (Far over the limit three at a time: one after the other they took a quarter of a minute, and Windows does not wait.)
            let far = limit::beside() && self.left.load(Relaxed) < -(limit::FAR as i64);
            if closing < if far { 3 } else { 1 }
                && let Some(from) = turns(limit::beside(), self.left.load(Relaxed), limit::comfort(COMFORT), HEAP[kind])
                && (from || limit::ordinary_has(HEAP[kind]))
                && let Some(h) = heaps.iter_mut().flatten().filter(|h| h.beside == from && rested(h) && fitting(h, from)).min_by_key(|h| self.turn_of(h))
            {
                h.closing = Some(Instant::now());
                moves.extend(h.of.values().cloned());
                continue;
            }
            if closing >= if short { 3 } else { 1 } || free < (2 * HEAP[kind]).max(all / if short { 16 } else { 8 }) {
                continue;
            }
            // (Some is lost where the others have it in short stretches.)
            let fits = |h: &Heap| h.used <= h.bytes / 4 * 3 && h.used + h.used / 4 <= free - (h.bytes - h.used);
            if let Some(h) = heaps.iter_mut().flatten().filter(|h| !h.beside && fits(h) && rested(h)).min_by_key(|h| h.used) {
                h.closing = Some(Instant::now());
                moves.extend(h.of.values().cloned());
            }
        }
        lock(&self.moves).extend(moves);
        if since.is_some() && !busy {
            let mut back = lock(&self.back);
            if let (Back::Moving(_, outside), _) = *back {
                back.0 = Back::Over(Instant::now(), outside);
            }
        }
    }

    /// Who goes first, the least of it: of the heaps on the card the one it reads least of, of those beside it the one it reads most of. (By how full they are
    /// it was one of the ground before the player's feet as often as one of a street far away.)
    fn turn_of(&self, h: &Heap) -> u64 {
        match (self.by_heat.load(Relaxed), h.beside) {
            (false, _) => h.used,
            (true, false) => h.reads,
            (true, true) => u64::MAX - h.reads,
        }
    }

    /// Looks over the textures while some lie beside the card or have to go there: how much is read of every heap, and which textures change places.
    ///
    /// (A few milliseconds of the files' own thread for thirty thousand of them, once a second; nothing at all on a card with room. The heaps are locked for
    /// one of them at a time.)
    fn weigh(&self) {
        let left = self.left.load(Relaxed);
        let needed = self.memory_beside().0 > 0 || limit::beside() && left < 0;
        {
            let mut beside = lock(&self.beside);
            if !self.by_heat.load(Relaxed) || !needed {
                if beside.looked.is_some() {
                    *beside = Beside::default();
                    self.hot_beside.store(false, Relaxed);
                }
                return;
            }
            if beside.looked.is_some_and(|l| l.elapsed() < WEIGHED) {
                return;
            }
            beside.looked = Some(Instant::now());
        }
        // (With room again whole heaps come back, and while Windows' are left all move.)
        let swap = limit::beside() && left < limit::comfort(COMFORT) && self.moving().is_none() && lock(&self.swaps).is_empty();
        let now = self.began.elapsed().as_millis() as u64;
        let (mut hot, mut finest) = (0, 0);
        for kind in 0..HEAP.len() {
            let (mut out, mut here, mut free) = (Vec::new(), Vec::new(), 0);
            let count = lock(&self.heaps)[kind].len();
            for n in 0..count {
                let look = |h: &Heap| (h.beside, h.born, h.closing.is_none() && h.bytes == HEAP[kind], h.bytes - h.used, h.of.iter().map(|(&at, t)| (at, t.clone())).collect::<Vec<_>>());
                let Some((beside, born, usual, empty, of)) = lock(&self.heaps)[kind].get(n).and_then(Option::as_ref).map(look) else { continue };
                if usual && !beside {
                    free += empty;
                }
                let mut reads = 0;
                for (at, t) in of {
                    // (One that has moved keeps its old place until no list reads it there.)
                    let Some(t) = t.upgrade() else { continue };
                    let Some(place) = t.place().filter(|p| (p.kind, p.heap, p.at) == (kind, n, at)) else { continue };
                    let cold = t.cold();
                    reads += heat::reads(cold, place.bytes);
                    if beside {
                        hot += if cold <= heat::HOT { place.bytes } else { 0 };
                        finest += if t.held == 0 && !t.whole.load(Relaxed) && cold != heat::NOBODYS { place.bytes } else { 0 };
                    }
                    let swapped = t.swapped.load(Relaxed);
                    if swap && usual && (swapped == 0 || now >= swapped + SWAPPED.as_millis() as u64) {
                        if beside { &mut out } else { &mut here }.push((cold, place.bytes, t));
                    }
                }
                if let Some(h) = lock(&self.heaps)[kind].get_mut(n).and_then(Option::as_mut).filter(|h| h.born == born) {
                    h.reads = reads;
                }
            }
            if !swap {
                continue;
            }
            // (Where what is free lies in pieces that are too short, more has to leave. But not without end: from two heaps' worth on those with holes are
            // emptied into each other, which puts the pieces together.)
            let missed = self.missed[kind].swap(0, Relaxed) > 0;
            if missed && free > HEAP[kind] {
                continue;
            }
            let [back, leave] = heat::exchange(out, here, if missed || left < 0 { 0 } else { free }, (SWAPS, HEAP[kind]));
            let go = |all: Vec<Arc<Tex>>, to: To| all.into_iter().map(move |t| (Arc::downgrade(&t), to));
            lock(&self.swaps).extend(go(back, To::Back).chain(go(leave, To::Beside)));
        }
        self.hot_beside.store(hot > 0, Relaxed);
        let mut beside = lock(&self.beside);
        (beside.hot, beside.finest) = (hot, finest);
    }

    /// Since when the textures move out of all heaps there were, if they do.
    fn moving(&self) -> Option<Instant> {
        if let (Back::Moving(since, _), _) = *lock(&self.back) { Some(since) } else { None }
    }

    /// Windows has `outside` bytes of what counts as the card's in ordinary memory ([`super::strayed`]), and we have `used` of the `room` there is. It
    /// does not say which. So when there is room again all textures of the files, which go first, move into new heaps, a few at a time: new memory is the
    /// card's. What stays outside after that is something else, or does not fit: only when more comes to it is it tried again.
    pub(super) fn fetch_back(&self, outside: u64, used: u64, room: u64) {
        if self.keep_heaps.load(Relaxed) {
            return;
        }
        let mut back = lock(&self.back);
        let prev = *back;
        let Some(next) = step_back(prev, outside, used, room, self.relieves(), Instant::now()) else { return };
        match (prev.0, next.0) {
            (Back::Wanted(_), Back::Moving(_, _)) => {
                tracing::info!("PC renderer: Windows moved {} MiB of the card's memory out, and there is room again: the files' textures move into new memory", outside >> 20);
            }
            (Back::Moving(_, _), Back::No) => {
                tracing::info!("PC renderer: stopping texture move-back ({} of {} MiB used); {} MiB still outside", used >> 20, room >> 20, outside >> 20);
            }
            (Back::Over(_, before), Back::No) => {
                tracing::info!("PC renderer: of {} MiB outside the card {} are left", before >> 20, outside >> 20);
            }
            _ => {}
        }
        *back = next;
    }

    /// Some of the textures that are to move, and where to: those that have to leave their heap, and when there are none those that change places.
    fn next_moves(&self) -> Vec<(Arc<Tex>, To)> {
        let (most, mut bytes) = MOVES[usize::from(self.short.load(Relaxed))];
        let mut some = Vec::new();
        let (mut moves, mut swaps) = (lock(&self.moves), lock(&self.swaps));
        let mut next = || moves.pop_front().map(|t| (t, To::Elsewhere));
        let mut take = |next: &mut dyn FnMut() -> Option<(Weak<Tex>, To)>, some: &mut Vec<_>| {
            while some.len() < most
                && bytes > 0
                && let Some((t, to)) = next()
            {
                if let Some(t) = t.upgrade() {
                    bytes = bytes.saturating_sub(t.bytes());
                    some.push((t, to));
                }
            }
        };
        take(&mut next, &mut some);
        if some.is_empty() {
            take(&mut || swaps.pop_front(), &mut some);
        }
        some
    }

    /// Which card it is.
    pub(super) fn luid(&self) -> windows::Win32::Foundation::LUID {
        // SAFETY: a plain question.
        unsafe { self.device.GetAdapterLuid() }
    }

    /// Bytes of the heaps on the card, and how many of them nobody has.
    pub(super) fn memory(&self) -> (u64, u64) {
        self.memory_of(false)
    }

    /// The same of those beside it.
    pub(super) fn memory_beside(&self) -> (u64, u64) {
        self.memory_of(true)
    }

    fn memory_of(&self, beside: bool) -> (u64, u64) {
        let heaps = lock(&self.heaps);
        heaps.iter().flatten().flatten().filter(|h| h.beside == beside).fold((0, 0), |(all, free), h| (all + h.bytes, free + h.bytes - h.used))
    }

    /// What we may have of the card's memory, and what we have.
    pub(super) fn budget(&self) -> Option<(u64, u64)> {
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: a plain query into our own structure.
        unsafe { self.adapter.as_ref()?.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.ok()?;
        let (room, used) = (limit::of(super::card::valid_budget(info.Budget)?), info.CurrentUsage);
        self.short.store(used + SHORT > room, Relaxed);
        lock(&self.fullness).look([used, room]);
        self.left.store(limit::left_for_files([used, room]), Relaxed);
        Some((room, used))
    }

    fn chunk(&self, bytes: u64) -> Result<Arc<Chunk>, String> {
        // (Ordinary memory in the processor's caches: rows are laid out in no order the other kinds would like.)
        let props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let mut made: Option<ID3D12Resource> = None;
        let mut cpu = std::ptr::null_mut();
        // SAFETY: a plain creation, mapped for as long as it lives.
        unsafe {
            let desc = buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE);
            self.device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_CREATE_NOT_ZEROED, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made).map_err(err("room for rows"))?;
            let resource = made.ok_or("no room for rows")?;
            resource.Map(0, None, Some(&mut cpu)).map_err(err("its mapping"))?;
            Ok(Arc::new(Chunk { resource, cpu: cpu as usize, bytes }))
        }
    }

    /// Room for rows: a buffer and where in it. `patient`: if there is none, it is waited for until the card has done some of its work. (Not by
    /// whoever has something the worker needs for that.)
    fn room(&self, bytes: u64, patient: bool) -> Result<(Arc<Chunk>, u64), String> {
        if bytes > CHUNK / 2 {
            return Ok((self.chunk(bytes)?, 0));
        }
        let mut waited = false;
        let mut widening = None;
        loop {
            {
                let mut room = lock(&self.room);
                room.used = Some(Instant::now());
                if let Some((chunk, taken)) = &mut room.now {
                    let at = taken.next_multiple_of(PLACEMENT);
                    if at + bytes <= chunk.bytes {
                        *taken = at + bytes;
                        return Ok((chunk.clone(), at));
                    }
                }
                // (The last one is free as well when nothing in it is left on its way.)
                let last = room.now.take();
                let its = |c: &Arc<Chunk>| 1 + usize::from(last.as_ref().is_some_and(|(l, _)| Arc::ptr_eq(l, c)));
                if let Some(c) = room.all.iter().find(|c| Arc::strong_count(c) == its(c)).cloned() {
                    room.now = Some((c.clone(), bytes));
                    room.spare = room.spare.min(room.free());
                    return Ok((c, 0));
                }
                // (Only for the card, and only while it has something to do.)
                let widens = room.all.len() < CHUNKS || !patient;
                drop(room);
                if widens || !self.busy() {
                    // One thread makes another, which takes the driver a while, and the others go on in what there is meanwhile. Whoever comes to it
                    // second looks again first.
                    let Some(_one) = &widening else {
                        widening = Some(lock(&self.widen));
                        continue;
                    };
                    let c = self.chunk(CHUNK)?;
                    let mut room = lock(&self.room);
                    room.all.push(c.clone());
                    room.now = Some((c.clone(), bytes));
                    room.spare = room.spare.min(room.free());
                    return Ok((c, 0));
                }
            }
            widening = None;
            if !waited {
                self.counts.waits.fetch_add(1, Relaxed);
                waited = true;
            }
            std::thread::sleep(Duration::from_micros(300));
        }
    }

    /// Whether the card, or the worker, has something of ours to do.
    fn busy(&self) -> bool {
        // SAFETY: a plain query.
        !lock(&self.jobs).none() || unsafe { self.fence.GetCompletedValue() } < *lock(&self.sent)
    }

    /// Makes a snapshot of a texture that has left the card, to be filled by the copy queue. `drop_old` drops old snapshots
    /// when the snapshot budget is full.
    pub(super) fn capture_snapshot(&self, tex: &Arc<Tex>, layout: &Arc<Layout>, drop_old: &mut dyn FnMut() -> bool) -> Result<HostSnapshot, String> {
        if tex.there().is_none() {
            return Err("not on the card".into());
        }
        let mips = layout.desc.mips;
        let slices = tiles::slices(layout);
        let first = tex.held.min(mips.saturating_sub(1));
        if first >= mips {
            return Err("the texture has no levels to keep".into());
        }
        let mut rows = Vec::new();
        let mut bytes = 0u64;
        for level in first..mips {
            for slice in 0..slices {
                if tex.part(level, slice).is_none() {
                    return Err(format!("no place for level {level}, slice {slice}"));
                }
                let r = Rows::of(layout, level, PITCH);
                let at = bytes.next_multiple_of(PLACEMENT);
                bytes = at + r.bytes();
                rows.push((level, slice, at, r));
            }
        }
        if bytes == 0 {
            return Err("nothing to keep".into());
        }
        let block = self.snapshot_alloc_with(bytes, drop_old)?;
        let format = tex.desc.Format;
        let offset = block.offset();
        let pieces = rows
            .into_iter()
            .map(|(level, slice, at, r)| HostPiece {
                level,
                slice,
                block: block.clone(),
                at,
                bytes: u64::from(r.row) * u64::from(r.rows) * u64::from(r.depth),
                padded: r.bytes(),
                footprint: r.footprint(format, offset + at),
            })
            .collect();
        HostSnapshot::new(layout, first, pieces).ok_or_else(|| "a snapshot that does not fit its texture".into())
    }

    pub(super) fn snapshot_set_limit(&self, bytes: u64) {
        lock(&self.snapshots.state).limit = bytes;
    }

    pub(super) fn snapshot_limit(&self) -> u64 {
        lock(&self.snapshots.state).limit
    }

    /// The bytes of the chunk that is made for so many, and whether that is one of its own size: it looks for an empty one only.
    fn snapshot_chunk_for(bytes: u64) -> (u64, bool) {
        let large = bytes > SNAPSHOT_CHUNK / 2;
        (if large { bytes.next_multiple_of(WHOLE_PAGES) } else { SNAPSHOT_CHUNK }, large)
    }

    /// A range of a persistent snapshot chunk, made on demand.
    fn snapshot_alloc(&self, bytes: u64) -> Result<Arc<SnapshotBlock>, String> {
        let bytes = bytes.max(1);
        let (chunk_bytes, large) = Self::snapshot_chunk_for(bytes);
        let mut guard = lock(&self.snapshots.state);
        let state = &mut *guard;
        let mut found = None;
        for (&id, c) in state.chunks.iter_mut() {
            if (!large || c.used == 0)
                && let Some(at) = c.free.take_aligned(bytes, PLACEMENT)
            {
                if c.used == 0 {
                    state.held += c.chunk.bytes;
                }
                c.used += bytes;
                found = Some((id, at, c.chunk.clone()));
                break;
            }
        }
        if let Some((chunk_id, offset, chunk)) = found {
            return Ok(Arc::new(SnapshotBlock { pool: self.snapshots.clone(), chunk_id, chunk, offset, bytes }));
        }
        if state.bytes.saturating_add(state.reserved).saturating_add(chunk_bytes) > state.limit {
            return Err(SNAPSHOT_FULL.into());
        }
        state.reserved += chunk_bytes;
        drop(guard);
        let chunk = match self.chunk(chunk_bytes) {
            Ok(c) => c,
            Err(why) => {
                let mut state = lock(&self.snapshots.state);
                state.reserved = state.reserved.saturating_sub(chunk_bytes);
                return Err(why);
            }
        };
        let mut state = lock(&self.snapshots.state);
        state.reserved = state.reserved.saturating_sub(chunk_bytes);
        // The limit may have been lowered while the chunk was being made (F1 changes it at once).
        if state.bytes.saturating_add(state.reserved).saturating_add(chunk_bytes) > state.limit {
            return Err(SNAPSHOT_FULL.into());
        }
        let chunk_id = self.snapshots.next.fetch_add(1, Relaxed) + 1;
        let mut free = Stretches::of(chunk.bytes);
        let Some(offset) = free.take_aligned(bytes, PLACEMENT) else {
            return Err("no room in a snapshot chunk".into());
        };
        state.bytes += chunk.bytes;
        state.held += chunk.bytes;
        state.chunks.insert(chunk_id, PoolChunk { chunk: chunk.clone(), free, used: bytes });
        Ok(Arc::new(SnapshotBlock { pool: self.snapshots.clone(), chunk_id, chunk, offset, bytes }))
    }

    /// The same, with room made for it: empty chunks go back, and where there are none `drop_old` drops the oldest snapshot (whether there was one).
    /// While far more lies there than may ([`MadeRoom::Over`]) it is not made, and no old one goes for it.
    fn snapshot_alloc_with(&self, bytes: u64, drop_old: &mut dyn FnMut() -> bool) -> Result<Arc<SnapshotBlock>, String> {
        loop {
            let made = self.snapshot_alloc(bytes);
            if !made.as_ref().is_err_and(|why| why == SNAPSHOT_FULL) || bytes > self.snapshot_limit() {
                return made;
            }
            match self.snapshot_make_room(bytes) {
                MadeRoom::Made => {}
                MadeRoom::NoneEmpty if drop_old() => {}
                MadeRoom::NoneEmpty | MadeRoom::Over => return made,
            }
        }
    }

    /// Gives snapshot chunks back that nobody holds any of any more, [`GIVE_AT_ONCE`] of them, if the last ones went long enough ago ([`GIVE_EVERY`]).
    pub(super) fn snapshot_trim(&self) {
        let gone = {
            let mut state = lock(&self.snapshots.state);
            if state.given.back().is_some_and(|(at, _)| at.elapsed() < GIVE_EVERY) {
                return;
            }
            state.empty(|before| before < GIVE_AT_ONCE)
        };
        drop(gone);
    }

    /// Somebody needs room for a snapshot of so many bytes now: gives such chunks back until there is, as many as it takes itself or [`GIVE_AT_ONCE`].
    fn snapshot_make_room(&self, bytes: u64) -> MadeRoom {
        let its = Self::snapshot_chunk_for(bytes).0;
        let gone = {
            let mut state = lock(&self.snapshots.state);
            let over = (state.bytes + state.reserved + its).saturating_sub(state.limit);
            if over > its.max(GIVE_AT_ONCE) {
                drop(state);
                self.snapshot_trim();
                return MadeRoom::Over;
            }
            state.empty(|before| before < over.max(1))
        };
        if gone.is_empty() { MadeRoom::NoneEmpty } else { MadeRoom::Made }
    }

    /// Gives all such chunks back at once.
    pub(super) fn snapshot_clear(&self) {
        let gone = lock(&self.snapshots.state).empty(|_| true);
        drop(gone);
    }

    /// Bytes of chunks somebody has something in, and bytes that are the snapshots' as Windows counts: all chunks, and those that went back just now.
    pub(super) fn snapshot_holds(&self) -> (u64, u64) {
        let mut state = lock(&self.snapshots.state);
        while state.given.front().is_some_and(|(at, _)| at.elapsed() >= GIVEN_LATELY) {
            state.given.pop_front();
        }
        (state.held, state.bytes + state.given.iter().map(|(_, bytes)| bytes).sum::<u64>())
    }

    /// Bytes of snapshot chunks and bytes dealt out of them.
    pub(super) fn snapshot_stats(&self) -> (u64, u64) {
        let state = lock(&self.snapshots.state);
        (state.bytes, state.chunks.values().map(|c| c.used).sum())
    }

    /// Lays pieces (level, slice) of a read out for `to`, and which of them could be.
    pub(super) fn lay(&self, to: &Tex, read: &Read<'_>, pieces: &[(u32, u32)]) -> Option<(Upload, Vec<(u32, u32)>)> {
        let mut bytes = 0u64;
        let rows: Vec<(u64, Rows)> = pieces
            .iter()
            .map(|&(level, _)| {
                let r = Rows::of(read.image, level - read.shift, PITCH);
                let at = bytes.next_multiple_of(PLACEMENT);
                bytes = at + r.bytes();
                (at, r)
            })
            .collect();
        let (chunk, chunk_at) = self.room(bytes, true).map_err(|why| self.failed(&why)).ok()?;
        // SAFETY: a stretch of a mapped buffer that is this call's alone.
        let memory = unsafe { std::slice::from_raw_parts_mut((chunk.cpu + chunk_at as usize) as *mut u8, bytes as usize) };
        let laid = read.lay(pieces, &rows, memory);
        let (mut parts, mut done) = (Vec::with_capacity(pieces.len()), Vec::with_capacity(pieces.len()));
        for ((&(level, slice), (from, r)), ok) in pieces.iter().zip(&rows).zip(laid) {
            if ok && let Some(part) = to.part(level, slice) {
                parts.push((part, r.footprint(to.desc.Format, chunk_at + from)));
                done.push((level, slice));
            }
        }
        Some((Upload { chunk, parts, bytes, blocks: Vec::new() }, done))
    }

    /// Fills `to` again from a snapshot in GPU-visible system memory, without reading, detiling or copying rows with the CPU.
    pub(super) fn restore(&self, to: &Tex, snap: &HostSnapshot) -> Result<Vec<Upload>, String> {
        // (All pieces of a snapshot normally lie in one block: one upload, one block to hold.)
        let mut uploads: Vec<Upload> = Vec::with_capacity(1);
        for p in &snap.pieces {
            let part = to.part(p.level, p.slice).ok_or_else(|| format!("no place for {}/{}", p.level, p.slice))?;
            let chunk = p.block.chunk();
            let bytes = p.padded;
            if let Some(u) = uploads.iter_mut().find(|u| Arc::ptr_eq(&u.chunk, chunk) && u.blocks.len() == 1 && Arc::ptr_eq(&u.blocks[0], &p.block)) {
                u.parts.push((part, p.footprint));
                u.bytes += bytes;
            } else if let Some(u) = uploads.iter_mut().find(|u| Arc::ptr_eq(&u.chunk, chunk)) {
                if !u.blocks.iter().any(|b| Arc::ptr_eq(b, &p.block)) {
                    u.blocks.push(p.block.clone());
                }
                u.parts.push((part, p.footprint));
                u.bytes += bytes;
            } else {
                uploads.push(Upload { chunk: chunk.clone(), parts: vec![(part, p.footprint)], bytes, blocks: vec![p.block.clone()] });
            }
        }
        Ok(uploads)
    }

    /// Rows of nothing, for pieces whose bytes never came.
    pub(super) fn blank(&self, to: &Tex, layout: &Layout, pieces: &[(u32, u32)]) -> Option<Upload> {
        let most = pieces.iter().map(|&(level, _)| Rows::of(layout, level, PITCH).bytes()).max()?;
        let (chunk, at) = self.room(most, false).map_err(|why| self.failed(&why)).ok()?;
        // SAFETY: as in `lay`.
        unsafe { std::ptr::write_bytes((chunk.cpu + at as usize) as *mut u8, 0, most as usize) };
        let part = |&(level, slice): &(u32, u32)| Some((to.part(level, slice)?, Rows::of(layout, level, PITCH).footprint(to.desc.Format, at)));
        Some(Upload { chunk, parts: pieces.iter().filter_map(part).collect(), bytes: most, blocks: Vec::new() })
    }

    /// The parts of two textures of one file that hold the same level of the same slice.
    pub(super) fn common(old: &Tex, new: &Tex, level: u32, slice: u32) -> Option<(u32, u32)> {
        (level >= old.held).then(|| Some((old.part(level, slice)?, new.part(level, slice)?))).flatten()
    }

    /// Asks for a texture to be filled. Those of one handle are done in the order they were asked for.
    pub(super) fn send(&self, job: Job) {
        lock(&self.jobs).rest.push_back(job);
        self.wake();
    }

    /// Asks for a texture that left the card to be copied into its RAM snapshot.
    pub(super) fn send_capture(&self, capture: Capture) {
        lock(&self.captures).push_back(capture);
        self.wake();
    }

    /// Some snapshot copies for one list.
    fn next_captures(&self) -> Vec<Capture> {
        let mut all = lock(&self.captures);
        let (mut n, mut bytes) = (0, 0u64);
        while n < all.len().min(64) && (n == 0 || bytes < AT_ONCE) {
            bytes += all[n].snap.bytes;
            n += 1;
        }
        all.drain(..n).collect()
    }

    fn captures_empty(&self) -> bool {
        lock(&self.captures).is_empty()
    }

    pub(super) fn wake(&self) {
        // SAFETY: our event.
        let _ = unsafe { SetEvent(self.woken[0].0) };
    }

    /// Somebody stands still for a texture of one of the handles that `wanted` says: it goes before the rest, with what it builds on (whatever comes
    /// before it for the same handle, and whatever fills a texture it takes levels from, or is). Whether there is such a one that is not on its way yet.
    pub(super) fn first(&self, mut wanted: impl FnMut(u64) -> bool) -> bool {
        let found = {
            let mut jobs = lock(&self.jobs);
            let mut goes = vec![false; jobs.rest.len()];
            let (mut handles, mut textures) = (Vec::new(), Vec::new());
            for (job, goes) in jobs.rest.iter().zip(&mut goes).rev() {
                *goes = handles.contains(&job.handle) || textures.contains(&Arc::as_ptr(&job.into)) || wanted(job.handle);
                if *goes {
                    handles.push(job.handle);
                    textures.push(Arc::as_ptr(&job.into));
                    textures.extend(job.kept.as_ref().map(|(old, _)| Arc::as_ptr(old)));
                }
            }
            if !handles.is_empty() {
                let all = std::mem::take(&mut jobs.rest);
                for (job, goes) in all.into_iter().zip(goes) {
                    if goes { &mut jobs.first } else { &mut jobs.rest }.push_back(job);
                }
            }
            !handles.is_empty() || jobs.first.iter().any(|j| wanted(j.handle))
        };
        if found {
            self.wake();
        }
        found
    }

    /// Somebody begins to stand still for a texture, until what this returns is gone.
    pub(super) fn waits(&self) -> impl Drop + '_ {
        struct Waits<'a>(&'a AtomicU32);
        impl Drop for Waits<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Relaxed);
            }
        }
        self.waited.fetch_add(1, Relaxed);
        Waits(&self.waited)
    }

    /// Jobs for one list. (Those somebody stands still for have one of their own: it is short.)
    /// Jobs for a list that goes before the next one: textures nobody sees yet. In the lists with finer levels asked for earlier they would be shown only
    /// when the card has copied all of those. None: nothing is gained by it. (`CLANCY_NATIVE_FILES_AHEAD=0`: there are no such lists.)
    ///
    /// Every handle's jobs stay in their order, and one behind the job that fills its texture. (A finer level's older texture was filled for the same
    /// handle.) Whoever calls this lets [`Card::next`] have its turn in between, so finer levels wait for one such list at the most.
    fn ahead(&self) -> Vec<Job> {
        let mut all = lock(&self.jobs);
        let jobs = &mut all.rest;
        // (Mostly there is no such thing.)
        if !self.goes_ahead || jobs.len() < 2 || jobs.iter().filter(|j| j.kept.is_some()).map(Job::bytes).sum::<u64>() < AHEAD {
            return Vec::new();
        }
        let (mut waiting, mut unfilled) = (HashSet::new(), HashSet::new());
        let (mut bytes, mut before, mut many, mut gains) = (0, 0, 0, false);
        let mut goes = Vec::with_capacity(jobs.len());
        for j in &*jobs {
            if bytes >= AT_ONCE || goes.len() >= jobs.len().min(16 * MANY) || many >= MANY {
                break;
            }
            let go = j.kept.is_none() && !waiting.contains(&j.handle) && !unfilled.contains(&Arc::as_ptr(&j.into));
            if go {
                bytes += j.bytes();
                many += 1;
                gains |= !j.uploads.is_empty() && before >= AHEAD;
            } else {
                before += j.bytes();
                waiting.insert(j.handle);
                unfilled.insert(Arc::as_ptr(&j.into));
            }
            goes.push(go);
        }
        if !gains {
            return Vec::new();
        }
        let (mut list, mut left) = (Vec::new(), 0);
        for go in goes {
            let j = jobs.pop_front().expect("one of those just seen");
            if go {
                list.push(j);
            } else {
                left += 1;
                jobs.push_back(j);
            }
        }
        jobs.rotate_right(left);
        self.counts.ahead.fetch_add(1, Relaxed);
        list
    }

    /// Jobs for the next list, in their order. Without barriers it ends before one that takes levels from a texture the list fills itself: what a list handed
    /// in before has written is there. (One that [`Card::ahead`] chose has no such job.)
    fn next(&self) -> Vec<Job> {
        let mut jobs = lock(&self.jobs);
        let Jobs { first, rest } = &mut *jobs;
        let jobs = if first.is_empty() { rest } else { first };
        let (mut n, mut bytes) = (0, 0);
        let mut filled = HashSet::new();
        while n < jobs.len().min(MANY) && bytes < AT_ONCE {
            let job = &jobs[n];
            if !self.barriers {
                if job.kept.as_ref().is_some_and(|(old, _)| filled.contains(&Arc::as_ptr(old))) {
                    self.counts.cut.fetch_add(1, Relaxed);
                    break;
                }
                if job.fills() {
                    filled.insert(Arc::as_ptr(&job.into));
                }
            }
            bytes += job.bytes();
            n += 1;
        }
        jobs.drain(..n).collect()
    }

    /// Sends a closed list, and says which value the fence has when it is done.
    fn execute(&self, list: &ID3D12GraphicsCommandList7) -> Result<u64, SubmitError> {
        let list: ID3D12CommandList = list.cast().map_err(|e| SubmitError::Before(err("a list")(e)))?;
        let mut sent = lock(&self.sent);
        // SAFETY: a closed list of our own; whoever sends it keeps what it names until the fence has come so far.
        unsafe {
            self.queue.ExecuteCommandLists(&[Some(list)]);
            self.queue.Signal(&self.fence, *sent + 1).map_err(|e| SubmitError::Submitted(err("the files' signal")(e)))?;
        }
        *sent += 1;
        self.counts.lists.fetch_add(1, Relaxed);
        Ok(*sent)
    }

    fn list(&self) -> Result<(ID3D12CommandAllocator, ID3D12GraphicsCommandList7), String> {
        // SAFETY: plain creations.
        unsafe {
            let a: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY).map_err(err("the files' allocator"))?;
            let l: ID3D12GraphicsCommandList7 = self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &a, None).map_err(err("the files' list"))?;
            Ok((a, l))
        }
    }

    /// The rows of a level (the file's) as the card has them, slice after slice without gaps. Waits for the card.
    pub(super) fn read(&self, from: &Tex, layout: &Layout, level: u32) -> Option<Vec<u8>> {
        let read = || -> Result<Vec<u8>, String> {
            let made = from.there().ok_or("no texture")?;
            let texture = &made.resource;
            let r = Rows::of(layout, level, PITCH);
            let step = r.bytes().next_multiple_of(PLACEMENT);
            let slices = tiles::slices(layout);
            let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
            let desc = buffer_desc(step * u64::from(slices), D3D12_RESOURCE_FLAG_NONE);
            let mut to: Option<ID3D12Resource> = None;
            // SAFETY: a buffer with room for every slice's rows, read when the list that fills it has run.
            unsafe {
                self.device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut to).map_err(err("a buffer to read"))?;
                let to = to.ok_or("no buffer to read")?;
                let (_allocator, list) = self.list()?;
                for slice in 0..slices {
                    let part = from.part(level, slice).ok_or("a level it does not have")?;
                    let rows = r.footprint(from.desc.Format, step * u64::from(slice));
                    list.CopyTextureRegion(&of_rows(&to, rows), 0, 0, 0, &of_part(texture, part), None);
                }
                list.Close().map_err(err("a list that reads"))?;
                let value = self.execute(&list).map_err(SubmitError::into_string)?;
                self.fence.SetEventOnCompletion(value, HANDLE::default()).map_err(err("the wait for a read"))?;
                let mut p = std::ptr::null_mut();
                to.Map(0, None, Some(&mut p)).map_err(err("the mapping of a read"))?;
                let mut all = Vec::with_capacity((u64::from(r.row) * u64::from(r.rows * r.depth * slices)) as usize);
                for slice in 0..slices as usize {
                    for row in 0..(r.rows * r.depth) as usize {
                        all.extend_from_slice(std::slice::from_raw_parts(p.cast::<u8>().add(slice * step as usize + row * r.pitch as usize), r.row as usize));
                    }
                }
                self.counts.read_back.fetch_add(1, Relaxed);
                Ok(all)
            }
        };
        read().map_err(|why| self.failed(&format!("read back: {why}"))).ok()
    }

    pub(super) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let (all, free) = self.memory();
        let (beside, _) = self.memory_beside();
        let what_beside = if self.by_heat.load(Relaxed) {
            let b = lock(&self.beside);
            format!(" ({} MiB of it hot, {} MiB wanted at the finest level; {} came back for colder ones with {} MiB)", b.hot >> 20, b.finest >> 20, n(&c.swapped), n(&c.swapped_bytes) >> 20)
        } else {
            String::new()
        };
        let (heaps, small) = {
            let h = lock(&self.heaps);
            (h[1].iter().flatten().count(), h[0].iter().flatten().count())
        };
        let room = lock(&self.room).all.len();
        let (snapshot_bytes, snapshot_used) = self.snapshot_stats();
        let cut = if self.barriers { String::new() } else { format!(", {} cut short for want of a barrier", n(&c.cut)) };
        format!(
            "{} textures there with {} MiB in {heaps} heaps and {small} small ones ({} MiB, {} free); {} made in {:.0} ms ({} failed); {} lists ({} of them before finer levels{cut}) copied {} MiB in {} parts and {} \
             from older textures; {room} buffers for rows, {} waits for room; {} read back; {} moved with {} MiB, {} heaps emptied so, {} not; {} MiB of heaps beside the card{what_beside}, {} MiB moved out by Windows; \
             GPU-visible snapshots {} MiB ({} MiB used)",
            n(&c.alive),
            n(&c.alive_bytes) >> 20,
            all >> 20,
            free >> 20,
            n(&c.made),
            n(&c.making) as f64 / 1000.0,
            c.failed.load(Relaxed),
            n(&c.lists),
            n(&c.ahead),
            n(&c.uploaded) >> 20,
            n(&c.parts),
            n(&c.parts_kept),
            n(&c.waits),
            n(&c.read_back),
            n(&c.moved),
            n(&c.moved_bytes) >> 20,
            n(&c.emptied),
            n(&c.stubborn),
            beside >> 20,
            super::strayed::bytes() >> 20,
            snapshot_bytes >> 20,
            snapshot_used >> 20,
        )
    }
}

fn of_part(texture: &ID3D12Resource, part: u32) -> D3D12_TEXTURE_COPY_LOCATION {
    location(texture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: part })
}
fn of_rows(buffer: &ID3D12Resource, rows: D3D12_PLACED_SUBRESOURCE_FOOTPRINT) -> D3D12_TEXTURE_COPY_LOCATION {
    location(buffer, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: rows })
}
fn location(resource: &ID3D12Resource, kind: D3D12_TEXTURE_COPY_TYPE, what: D3D12_TEXTURE_COPY_LOCATION_0) -> D3D12_TEXTURE_COPY_LOCATION {
    // SAFETY: the interface's own pointer, borrowed for a call during which the caller's lives.
    let borrowed = unsafe { std::mem::transmute::<usize, ManuallyDrop<Option<ID3D12Resource>>>(resource.as_raw() as usize) };
    D3D12_TEXTURE_COPY_LOCATION { pResource: borrowed, Type: kind, Anonymous: what }
}

/// What the card is through with.
pub(super) enum Done {
    Filled(Job),
    /// The job's copies did not complete: its destination must not be shown or kept.
    Failed(Job),
    /// The texture lies elsewhere now: whoever shows it shows that.
    Moved(Arc<Tex>),
    /// A texture that left the card has been copied into its RAM snapshot (or could not be).
    Captured(Captured),
}

/// A list on its way: the fence's value when it is done, what it does, what it was recorded with, and all it names.
struct Flight {
    value: u64,
    jobs: Vec<Job>,
    moves: Vec<Move>,
    captures: Vec<Captured>,
    recorded: Recorded,
    _held: Vec<Arc<Made>>,
}

type Recorded = (ID3D12CommandAllocator, ID3D12GraphicsCommandList7);

/// Why a list could not be sent, and whether it may have been submitted before the failure.
enum SubmitError {
    Before(String),
    Submitted(String),
}

impl SubmitError {
    fn into_string(self) -> String {
        match self {
            SubmitError::Before(why) | SubmitError::Submitted(why) => why,
        }
    }
}

/// Why a recorded list is over: before submission its resources may go at once, after submission they must live on while the device does.
enum Failure {
    Before(String),
    Submitted(String, Recorded),
}

impl Failure {
    fn into_parts(self) -> (String, Option<Recorded>) {
        match self {
            Failure::Before(why) => (why, None),
            Failure::Submitted(why, recorded) => (why, Some(recorded)),
        }
    }
}

/// A texture on its way to another place. `copied`: with what is in it; else it has been there since the list was made.
struct Move {
    tex: Arc<Tex>,
    to: Arc<Made>,
    copied: bool,
}

/// What the list copies from now on may be read out of what it copied before.
fn from_what_was_copied(list: &ID3D12GraphicsCommandList7) {
    let b = [D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_COPY,
        SyncAfter: D3D12_BARRIER_SYNC_COPY,
        AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
        AccessAfter: D3D12_BARRIER_ACCESS_COPY_SOURCE,
    }];
    let group = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: b.as_ptr() } };
    // SAFETY: one barrier, which lives for the call.
    unsafe { list.Barrier(&[group]) };
}

/// Records the copies of some jobs; `held`: what lists that name it need to live.
fn fill(card: &Card, list: &ID3D12GraphicsCommandList7, jobs: &[Job], held: &mut Vec<Arc<Made>>) {
    let c = &card.counts;
    for job in jobs {
        let Some(into) = job.into.there() else {
            job.into.mark_failed();
            continue;
        };
        let older = match &job.kept {
            Some((old, parts)) => match old.there() {
                Some(made) => Some((made, parts)),
                None => {
                    // A destination built on a texture that failed (or vanished) cannot be complete.
                    job.into.mark_failed();
                    continue;
                }
            },
            None => None,
        };
        // SAFETY: the list names textures and buffers the jobs and `held` hold, which are kept until it has run.
        unsafe {
            if let Some((old, parts)) = older {
                // (The older one may have been filled a moment ago, in this list: not without barriers, see `Card::next`.)
                if card.barriers {
                    from_what_was_copied(list);
                }
                for &(from, to) in parts {
                    list.CopyTextureRegion(&of_part(&into.resource, to), 0, 0, 0, &of_part(&old.resource, from), None);
                }
                c.parts_kept.fetch_add(parts.len() as u64, Relaxed);
                held.push(old);
            }
            for u in &job.uploads {
                for (part, rows) in &u.parts {
                    list.CopyTextureRegion(&of_part(&into.resource, *part), 0, 0, 0, &of_rows(&u.chunk.resource, *rows), None);
                }
                c.parts.fetch_add(u.parts.len() as u64, Relaxed);
                c.uploaded.fetch_add(u.bytes, Relaxed);
            }
        }
        if job.fills() {
            job.into.filled.store(true, Relaxed);
        }
        held.push(into);
    }
}

/// Records the copies of textures that left the card into their GPU-visible RAM snapshots. (The list writes to no texture: what filled these is in lists
/// handed in before it, so nothing is lost without the barriers.)
fn fill_captures(card: &Card, list: &ID3D12GraphicsCommandList7, captures: &[(Capture, Arc<Made>)], held: &mut Vec<Arc<Made>>) {
    let c = &card.counts;
    for (cap, made) in captures {
        // SAFETY: the list names the texture and its snapshot buffer, both held until the list has run.
        unsafe {
            if card.barriers {
                from_what_was_copied(list);
            }
            let mut parts = 0u64;
            for p in &cap.snap.pieces {
                let Some(part) = cap.tex.part(p.level, p.slice) else { continue };
                list.CopyTextureRegion(&of_rows(&p.block.chunk().resource, p.footprint), 0, 0, 0, &of_part(&made.resource, part), None);
                parts += 1;
            }
            c.parts.fetch_add(parts, Relaxed);
            c.uploaded.fetch_add(cap.snap.bytes, Relaxed);
        }
        held.push(made.clone());
    }
}

/// The thread that sends textures to the card and says when they are there.
#[derive(Default)]
pub(super) struct Worker {
    flights: VecDeque<Flight>,
    idle: Vec<Recorded>,
    tidied: Option<Instant>,
    /// The last list was one of [`Card::ahead`].
    went_ahead: bool,
}

impl Worker {
    /// Sends what is to be sent, and gives `done` every job the card is through with, in their order. Whether it tidied up.
    pub(super) fn turn(&mut self, card: &Card, done: &mut dyn FnMut(Done)) -> bool {
        // (What the card is through with makes room for more. A card that is gone says it is through with everything.)
        // SAFETY: a plain query.
        self.land(card, unsafe { card.fence.GetCompletedValue() }, done);
        while self.flights.len() < FLYING + usize::from(!lock(&card.jobs).first.is_empty()) {
            // (Snapshots of evicted textures go ahead of the rest, so their VRAM comes back soon.)
            let first_jobs = !lock(&card.jobs).first.is_empty();
            if !first_jobs && !card.captures_empty() && self.flights.len() < FLYING {
                let captures = card.next_captures();
                let mut ready = Vec::with_capacity(captures.len());
                for cap in captures {
                    match cap.tex.there() {
                        Some(made) => ready.push((cap, made)),
                        None => done(Done::Captured(Captured { name: cap.name, key: cap.key, snap: None, why: Some("not on the card".into()), held_bytes: cap.held_bytes, tick: cap.tick })),
                    }
                }
                if ready.is_empty() {
                    continue;
                }
                let mut held = Vec::new();
                match self.record(card, |list| fill_captures(card, list, &ready, &mut held)) {
                    Ok((value, recorded)) => {
                        let finished = ready
                            .into_iter()
                            .map(|(c, _)| Captured { name: c.name, key: c.key, snap: Some(c.snap), why: None, held_bytes: c.held_bytes, tick: c.tick })
                            .collect();
                        self.flights.push_back(Flight { value, jobs: Vec::new(), moves: Vec::new(), captures: finished, recorded, _held: held });
                    }
                    Err(failure) => {
                        let (why, recorded) = failure.into_parts();
                        let submitted = recorded.is_some();
                        card.failed(&why);
                        self.land(card, u64::MAX, done);
                        let mut made = held;
                        let mut snaps = Vec::new();
                        for (c, m) in ready {
                            made.push(m);
                            snaps.push(c.snap);
                            done(Done::Captured(Captured { name: c.name, key: c.key, snap: None, why: Some(why.clone()), held_bytes: c.held_bytes, tick: c.tick }));
                        }
                        if submitted {
                            if let Some(recorded) = recorded {
                                card.retain_if_live(vec![recorded]);
                            }
                            card.retain_if_live(made);
                            card.retain_if_live(snaps);
                        }
                    }
                }
                continue;
            }
            let hurried = !lock(&card.jobs).first.is_empty();
            let mut jobs = if self.went_ahead || hurried { Vec::new() } else { card.ahead() };
            self.went_ahead = !jobs.is_empty();
            if jobs.is_empty() {
                jobs = card.next();
            }
            if jobs.is_empty() {
                break;
            }
            // (What cannot be sent is over as well: its handle must not wait for it.)
            let mut held = Vec::new();
            match self.record(card, |list| fill(card, list, &jobs, &mut held)) {
                Ok((value, recorded)) => self.flights.push_back(Flight { value, jobs, moves: Vec::new(), captures: Vec::new(), recorded, _held: held }),
                Err(failure) => {
                    let (why, recorded) = failure.into_parts();
                    let submitted = recorded.is_some();
                    card.failed(&why);
                    let mut chunks = Vec::new();
                    let mut blocks = Vec::new();
                    for j in &jobs {
                        for u in &j.uploads {
                            chunks.push(u.chunk.clone());
                            blocks.extend(u.blocks.iter().cloned());
                        }
                    }
                    self.land(card, u64::MAX, done);
                    jobs.into_iter().for_each(|j| {
                        j.into.mark_failed();
                        done(Done::Failed(j));
                    });
                    if submitted {
                        if let Some(recorded) = recorded {
                            card.retain_if_live(vec![recorded]);
                        }
                        card.retain_if_live(held);
                        card.retain_if_live(chunks);
                        card.retain_if_live(blocks);
                    }
                }
            }
        }
        // (What only tidies up does not get in the way of who stands still.)
        if self.flights.len() < 2 && card.waited.load(Relaxed) == 0 {
            self.moves(card);
        }
        // SAFETY: a plain query. (A card that is gone says it is through with everything.)
        let reached = unsafe { card.fence.GetCompletedValue() };
        self.land(card, reached, done);
        let graves = std::mem::take(&mut *lock(&card.graves));
        for (resource, place) in graves {
            drop(resource);
            card.give(place);
            card.counts.alive.fetch_sub(1, Relaxed);
            card.counts.alive_bytes.fetch_sub(place.bytes, Relaxed);
        }
        let tidy = self.tidied.is_none_or(|t| t.elapsed() >= TIDY);
        if tidy {
            self.tidied = Some(Instant::now());
            Self::tidy(card);
        }
        tidy
    }

    /// Whether the card has nothing to do for us.
    #[cfg(test)]
    pub(super) fn idle(&self, card: &Card) -> bool {
        self.flights.is_empty() && lock(&card.jobs).none() && lock(&card.moves).is_empty() && lock(&card.swaps).is_empty() && card.captures_empty()
    }

    /// Sends some textures to other places.
    fn moves(&mut self, card: &Card) {
        let some = card.next_moves();
        if some.is_empty() {
            return;
        }
        let since = (!card.relieves()).then(|| card.moving()).flatten();
        // (Copies of whole textures nobody writes. What was in their places before is of no interest.)
        let (mut moves, mut held) = (Vec::with_capacity(some.len()), Vec::with_capacity(some.len()));
        let now = card.began.elapsed().as_millis() as u64;
        for (t, to) in some {
            // (Where it lies first: one that has no place yet is made there.)
            let Some(old) = t.there() else { continue };
            let new = t.make(since, to);
            if to == To::Back {
                card.counts.swapped.fetch_add(u64::from(new.is_some()), Relaxed);
                if new.is_some() { &card.counts.swapped_bytes } else { &card.missed[old.place.kind] }.fetch_add(old.place.bytes, Relaxed);
            }
            if let Some(new) = new {
                if matches!(to, To::Back | To::Beside) {
                    t.swapped.store(now.max(1), Relaxed);
                }
                let copied = t.filled.load(Relaxed);
                if !copied {
                    // There is nothing to copy yet. What fills it may come before the card is through with this, and would go to the old place, behind
                    // the copy: lost. So it goes to the new one from now on.
                    *lock(&t.made) = Stand::There(new.clone());
                }
                held.push(old);
                moves.push(Move { tex: t, to: new, copied });
            }
        }
        if moves.is_empty() {
            return;
        }
        // SAFETY: two textures of one description each; both are held until the list has run.
        let copies = |list: &ID3D12GraphicsCommandList7| held.iter().zip(&moves).filter(|(_, m)| m.copied).for_each(|(old, m)| unsafe { list.CopyResource(&m.to.resource, &old.resource) });
        match self.record(card, copies) {
            Ok((value, recorded)) => self.flights.push_back(Flight { value, jobs: Vec::new(), moves, captures: Vec::new(), recorded, _held: held }),
            Err(failure) => {
                let (why, recorded) = failure.into_parts();
                card.failed(&why);
                // (Nobody hears of the new places.)
                moves.iter().zip(&held).filter(|(m, _)| !m.copied).for_each(|(m, old)| *lock(&m.tex.made) = Stand::There(old.clone()));
                if let Some(recorded) = recorded {
                    card.retain_if_live(vec![recorded]);
                    card.retain_if_live(held);
                    card.retain_if_live(moves);
                }
            }
        }
    }

    /// Everything until the fence's value `reached` is done.
    fn land(&mut self, card: &Card, reached: u64, done: &mut dyn FnMut(Done)) {
        while let Some(front) = self.flights.front() {
            if front.value > reached {
                break;
            }
            let f = self.flights.pop_front().expect("just seen");
            let Flight { value, jobs, moves, captures, recorded, _held } = f;
            if reached == u64::MAX {
                // A normal query reports UINT64_MAX after device removal; an error path forces this wait to drain prior flights.
                // Only a successful wait on a live device confirms completion.
                // SAFETY: our fence; without an event the call returns when it has come so far.
                let waited = unsafe { card.fence.SetEventOnCompletion(value, HANDLE::default()) }.is_ok();
                // SAFETY: a plain device query.
                let alive = unsafe { card.device.GetDeviceRemovedReason() }.is_ok();
                if !waited || !alive {
                    // Completion could not be confirmed: none of these copies count. Keep the GPU's allocator and resources
                    // while the device lives; a gone device frees them.
                    let mut chunks = Vec::new();
                    let mut blocks = Vec::new();
                    for j in &jobs {
                        for u in &j.uploads {
                            chunks.push(u.chunk.clone());
                            blocks.extend(u.blocks.iter().cloned());
                        }
                    }
                    let mut snaps = Vec::new();
                    for c in captures {
                        if let Some(snap) = c.snap {
                            snaps.push(snap);
                        }
                        done(Done::Captured(Captured { name: c.name, key: c.key, snap: None, why: Some("completion could not be confirmed".into()), held_bytes: c.held_bytes, tick: c.tick }));
                    }
                    jobs.into_iter().for_each(|j| {
                        j.into.mark_failed();
                        done(Done::Failed(j));
                    });
                    card.retain_if_live(vec![recorded]);
                    card.retain_if_live(snaps);
                    card.retain_if_live(_held);
                    card.retain_if_live(moves);
                    card.retain_if_live(chunks);
                    card.retain_if_live(blocks);
                    continue;
                }
            }
            jobs.into_iter().for_each(|j| done(Done::Filled(j)));
            for c in captures {
                done(Done::Captured(c));
            }
            for Move { tex, to, copied } in moves {
                card.counts.moved.fetch_add(1, Relaxed);
                card.counts.moved_bytes.fetch_add(to.place.bytes, Relaxed);
                if copied {
                    *lock(&tex.made) = Stand::There(to);
                }
                done(Done::Moved(tex));
            }
            self.idle.push(recorded);
        }
    }

    fn record(&mut self, card: &Card, what: impl FnOnce(&ID3D12GraphicsCommandList7)) -> Result<(u64, Recorded), Failure> {
        // SAFETY: a list of our own whose last run is over.
        unsafe {
            let (allocator, list) = match self.idle.pop() {
                Some((a, l)) => {
                    a.Reset().map_err(|e| Failure::Before(err("the files' allocator again")(e)))?;
                    l.Reset(&a, None).map_err(|e| Failure::Before(err("the files' list again")(e)))?;
                    (a, l)
                }
                None => card.list().map_err(Failure::Before)?,
            };
            what(&list);
            list.Close().map_err(|e| Failure::Before(err("the files' list")(e)))?;
            match card.execute(&list) {
                Ok(value) => Ok((value, (allocator, list))),
                Err(SubmitError::Before(why)) => Err(Failure::Before(why)),
                Err(SubmitError::Submitted(why)) => Err(Failure::Submitted(why, (allocator, list))),
            }
        }
    }

    /// Gives back what nobody has used for a while.
    fn tidy(card: &Card) {
        let mut gone = Vec::new();
        if !card.keep_heaps.load(Relaxed) {
            let short = card.short.load(Relaxed);
            // (While the textures move into new heaps none of the old ones stays.)
            let moving = card.moving().is_some();
            // (No more at a time: Windows is at it a while for each, and nobody else gets to the card's memory meanwhile.)
            'outer: for (kind, heaps) in lock(&card.heaps).iter_mut().enumerate() {
                // (Nor does one while textures go beside the card. It took what left the next heap, and that one the next one's: on a player's card of 8 GB
                // four heaps a second became empty for four minutes, with 700 MiB too many on it all the while, and not one of them went.)
                let mut spare = !moving && !card.relieves();
                for h in heaps {
                    if gone.len() == GONE_AT_ONCE {
                        break 'outer;
                    }
                    let Some(is) = h else { continue };
                    if is.empty.is_none() {
                        continue;
                    }
                    let closed = is.closing.is_some();
                    let mut one = spare && is.bytes == HEAP[kind];
                    let had = one;
                    card.counts.emptied.fetch_add(u64::from(closed), Relaxed);
                    if is.goes(short, &mut one) {
                        gone.extend(h.take());
                    } else if had && !one {
                        spare = false;
                    }
                }
            }
            card.weigh();
            card.choose();
        }
        let chunks = lock(&card.room).too_many(Instant::now());
        card.snapshot_trim();
        // (Outside the locks: it takes a while.)
        if !gone.is_empty() || !chunks.is_empty() {
            super::slow::freed((gone, chunks));
        }
    }

    /// Sleeps until there is something to do.
    pub(super) fn wait(&self, card: &Card) {
        if let Some(f) = self.flights.front() {
            // SAFETY: our fence and event.
            let _ = unsafe { card.fence.SetEventOnCompletion(f.value, card.woken[1].0) };
        }
        // SAFETY: our events.
        unsafe { WaitForMultipleObjects(&[card.woken[0].0, card.woken[1].0], false, NAP.as_millis() as u32) };
    }
}

#[cfg(test)]
mod tests {
    use super::super::files_tiles::tests::{described, painted};
    use super::super::testgpu::Gpu;
    use super::*;

    #[test]
    fn stretches_are_dealt_out_the_shortest_first_and_join_again() {
        let mut s = Stretches::of(100);
        assert_eq!((s.take(30), s.take(10), s.take(40), s.take(30)), (Some(0), Some(30), Some(40), None));
        s.give(0, 30);
        s.give(40, 40);
        // 0..30, 40..100: the shortest that is long enough.
        assert_eq!((s.longest(), s.take(25), s.take(5)), (60, Some(0), Some(25)));
        s.give(30, 10);
        assert_eq!((s.longest(), s.free.clone()), (70, BTreeMap::from([(30, 70)])));
        s.give(25, 5);
        s.give(0, 25);
        assert_eq!((s.longest(), s.free.clone()), (100, BTreeMap::from([(0, 100)])));
        assert_eq!(s.take(100), Some(0));
        assert_eq!((s.longest(), s.take(1)), (0, None));
        let mut a = Stretches::of(128);
        assert_eq!(a.take_aligned(30, 16), Some(0));
        assert_eq!(a.take_aligned(20, 16), Some(32));
        assert_eq!(a.take_aligned(16, 16), Some(64));
        assert_eq!((a.longest(), a.free.clone()), (48, BTreeMap::from([(30, 2), (52, 12), (80, 48)])));
        assert_eq!(a.take_aligned(40, 16), Some(80));
        assert_eq!(a.take_aligned(40, 16), None);
        a.give(0, 30);
        a.give(32, 20);
        a.give(64, 16);
        a.give(80, 40);
        assert_eq!((a.longest(), a.free.clone()), (128, BTreeMap::from([(0, 128)])));
    }

    /// An evicted texture is copied into its snapshot by the copy queue; its VRAM stays until the fence, and a block still read
    /// by a restore list is not reused.
    #[test]
    fn a_snapshot_block_lives_until_its_copy_list_is_through() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.snapshot_set_limit(64 << 20);
        let mut worker = Worker::default();
        let k = described(3, 256, 256, 1, 9, 98);
        let l = Arc::new(tiles::layout(&k).expect("a layout"));
        let (tiled, painted) = painted(&l, 31);
        let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
        let t = Tex::new(&card, &k, &l, 0);
        let pieces = read.pieces((0, l.desc.mips)).0;
        let (upload, done) = card.lay(&t, &read, &pieces).expect("room");
        assert_eq!(done.len(), pieces.len());
        card.send(Job { handle: 1, into: t.clone(), uploads: vec![upload], kept: None, since: Instant::now() });
        assert_eq!(settle(&card, &mut worker), [1]);
        // Capture its detiled rows from VRAM by the copy queue while the queue is blocked.
        let snap = card.capture_snapshot(&t, &l, &mut || false).expect("a snapshot");
        let snap_bytes = snap.bytes;
        let t_bytes = t.bytes();
        let name = Name { path: 1, index: 2, first: 0 };
        let gate: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence");
        unsafe { card.queue.Wait(&gate, 1) }.expect("a wait");
        card.send_capture(Capture { name, key: k, tex: t.clone(), snap, held_bytes: t_bytes, tick: 7 });
        let mut captured = None;
        worker.turn(&card, &mut |d| {
            if let Done::Captured(c) = d {
                captured = Some(c);
            }
        });
        assert_eq!(worker.flights.len(), 1);
        // The caller lets go of the texture before the copy finishes: the flight must keep it alive until the fence.
        drop(t);
        captured = None;
        unsafe { gate.Signal(1) }.expect("a signal");
        loop {
            worker.turn(&card, &mut |d| {
                if let Done::Captured(c) = d {
                    captured = Some(c);
                }
            });
            if worker.idle(&card) {
                break;
            }
            worker.wait(&card);
        }
        let captured = captured.expect("captured");
        assert_eq!((captured.name, captured.held_bytes, captured.tick, captured.snap.as_ref().map(|s| s.bytes)), (name, t_bytes, 7, Some(snap_bytes)));
        let snap = captured.snap.expect("snapshot");
        assert_eq!(snap.pieces.len(), pieces.len());
        // Restore it into a second texture while the copy queue is blocked, then drop the snapshot.
        let t2 = Tex::new(&card, &k, &l, 0);
        let uploads = card.restore(&t2, &snap).expect("restore");
        let first = snap.pieces[0].block.clone();
        let (first_ptr, first_at, first_len) = (first.chunk().cpu, first.offset(), first.bytes);
        let gate2: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence");
        unsafe { card.queue.Wait(&gate2, 1) }.expect("a wait");
        card.send(Job { handle: 2, into: t2.clone(), uploads, kept: None, since: Instant::now() });
        worker.turn(&card, &mut |_| {});
        assert_eq!(worker.flights.len(), 1);
        drop(snap);
        drop(first);
        let second = card.snapshot_alloc(first_len).expect("another block");
        let (second_ptr, second_at) = (second.chunk().cpu, second.offset());
        assert!(second_ptr != first_ptr || second_at != first_at, "reused a range that an in-flight copy still reads");
        // SAFETY: the second block's own range.
        unsafe { std::ptr::write_bytes((second_ptr + second_at as usize) as *mut u8, 0xEE, first_len as usize) };
        // SAFETY: our fence.
        unsafe { gate2.Signal(1) }.expect("a signal");
        while !worker.idle(&card) {
            worker.wait(&card);
            worker.turn(&card, &mut |_| {});
        }
        assert_eq!(card.read(&t2, &l, 0).as_ref(), Some(&painted[&(0, 0)]));
        drop((second, t2));
        card.snapshot_clear();
        assert_eq!(card.snapshot_stats(), (0, 0));
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0), "{:?}", lock(&card.failures));

    }

    fn settle(card: &Card, worker: &mut Worker) -> Vec<u64> {
        let mut done = Vec::new();
        loop {
            worker.turn(card, &mut |d| {
                if let Done::Filled(j) = d {
                    done.push(j.handle);
                }
            });
            if worker.idle(card) {
                return done;
            }
            worker.wait(card);
        }
    }

    /// Textures of the kinds there are in the files: filled by the copying queue in the layout they stay in, with levels of an older one, read back
    /// byte for byte, and their memory dealt out again; and the debug layer has nothing to say.
    #[test]
    fn textures_are_filled_and_read_back_as_they_were_painted() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        let mut worker = Worker::default();
        for (n, k) in [
            described(3, 512, 256, 1, 10, 98),
            described(3, 256, 256, 3, 9, 71),
            described(3, 60, 36, 1, 1, 28),
            described(3, 128, 128, 6, 8, 95),
            described(4, 64, 64, 32, 7, 28),
            described(3, 2048, 2048, 1, 12, 98),
        ]
        .into_iter()
        .enumerate()
        {
            let l = tiles::layout(&k).expect("a layout");
            let (tiled, painted) = painted(&l, 77 + n as u32);
            let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
            // The levels from 2 on by themselves (of what has as many), then all, for which those are taken over.
            let first = if l.desc.mips > 4 && !tiles::volume(&l) { 2 } else { 0 };
            let old = Tex::new(&card, &k, &l, first);
            let (upload, done) = card.lay(&old, &read, &read.pieces((first, l.desc.mips)).0).expect("room");
            assert_eq!(done.len() as u32, (l.desc.mips - first) * tiles::slices(&l));
            let now = Instant::now();
            card.send(Job { handle: 1, into: old.clone(), uploads: vec![upload], kept: None, since: now });
            let new = Tex::new(&card, &k, &l, 0);
            let kept: Vec<(u32, u32)> = (first..l.desc.mips).flat_map(|m| (0..tiles::slices(&l)).map(move |s| (m, s))).filter_map(|(m, s)| Card::common(&old, &new, m, s)).collect();
            let uploads = if first > 0 { vec![card.lay(&new, &read, &read.pieces((0, first)).0).expect("room").0] } else { Vec::new() };
            card.send(Job { handle: 2, into: new.clone(), uploads, kept: Some((old.clone(), kept)), since: now });
            assert_eq!(settle(&card, &mut worker), [1, 2]);
            for level in 0..l.desc.mips {
                let want: Vec<u8> = (0..tiles::slices(&l)).flat_map(|s| painted[&(level, s)].clone()).collect();
                assert_eq!(card.read(&new, &l, level).expect("read"), want, "level {level} of {k:?}");
                assert_eq!(card.read(&old, &l, level), (level >= first).then_some(want), "level {level} of the older one");
            }
            // Views, with the file's levels.
            let mut view = [0u32; 10];
            (view[1], view[2], view[4], view[5]) = (if tiles::volume(&l) { 8 } else { 4 }, 0x1688, 1, l.desc.mips - 1);
            if l.desc.mips > 1 {
                let w = old.view(Some(&view)).expect("a view");
                assert_eq!((w[0], w[4], w[5]), (k[8], 1u32.max(first) - first, l.desc.mips - first.max(1)));
            }
            assert!(new.view(None).is_some());
            view[1] = if tiles::volume(&l) { 4 } else { 8 };
            assert!(new.view(Some(&view)).is_none(), "other dimensions");
            view[1] = 9;
            assert_eq!(new.view(Some(&view)).is_some(), l.slices == 6 && !tiles::volume(&l), "a cube");
        }
        println!("{}", card.line());
        let (all, _) = card.memory();
        settle(&card, &mut worker);
        assert_eq!(card.memory(), (all, all), "all of it is free again");
        // (Four of the older ones were asked for the two levels they do not have.)
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 4 * 2), "{:?}", lock(&card.failures));
        println!("{:?}", card.budget());
    }

    /// While the card is behind, what comes waits for the next list and goes in it together; the order stays, and nothing is lost.
    #[test]
    fn a_card_that_is_behind_gets_few_lists_with_much_in_them() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        let mut worker = Worker::default();
        // SAFETY: a plain creation.
        let gate: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence");
        // SAFETY: our queue and fence.
        unsafe { card.queue.Wait(&gate, 1) }.expect("a wait");
        let k = described(3, 60, 36, 1, 1, 28);
        let l = tiles::layout(&k).expect("a layout");
        let (tiled, painted) = painted(&l, 9);
        let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
        let mut textures = Vec::new();
        let mut order = Vec::new();
        let mut take = |d: Done| {
            if let Done::Filled(j) = d {
                order.push(j.handle);
            }
        };
        for n in 0..200 {
            let t = Tex::new(&card, &k, &l, 0);
            let upload = card.lay(&t, &read, &read.pieces((0, l.desc.mips)).0).expect("room").0;
            card.send(Job { handle: n, into: t.clone(), uploads: vec![upload], kept: None, since: Instant::now() });
            worker.turn(&card, &mut take);
            textures.push(t);
        }
        assert_eq!((worker.flights.len(), lock(&card.jobs).rest.len()), (FLYING, 200 - FLYING));
        // SAFETY: our fence.
        unsafe { gate.Signal(1) }.expect("a signal");
        while !worker.idle(&card) {
            worker.wait(&card);
            worker.turn(&card, &mut take);
        }
        assert_eq!(order, (0..200).collect::<Vec<u64>>());
        assert_eq!(card.counts.lists.load(Relaxed), FLYING as u64 + 1, "the rest goes in one");
        assert!(textures.iter().all(|t| card.read(t, &l, 0).as_ref() == Some(&painted[&(0, 0)])));
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }

    /// One somebody stands still for goes before the rest, behind what it builds on; everything else keeps its order, and shows what it should.
    #[test]
    fn who_is_waited_for_goes_first_with_what_he_builds_on() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        let mut worker = Worker::default();
        // SAFETY: a plain creation.
        let gate: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence");
        // SAFETY: our queue and fence.
        unsafe { card.queue.Wait(&gate, 1) }.expect("a wait");
        let k = described(3, 256, 256, 1, 9, 71);
        let l = tiles::layout(&k).expect("a layout");
        let (tiled, painted) = painted(&l, 21);
        let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
        let mut order = Vec::new();
        let mut take = |d: Done| {
            if let Done::Filled(j) = d {
                order.push(j.handle);
            }
        };
        let send = |handle: u64, first: u32, old: Option<&Arc<Tex>>| {
            let t = Tex::new(&card, &k, &l, first);
            let end = old.map_or(l.desc.mips, |o| o.held);
            let upload = card.lay(&t, &read, &read.pieces((first, end)).0).expect("room").0;
            let kept = old.map(|o| (o.clone(), (end..l.desc.mips).filter_map(|m| Card::common(o, &t, m, 0)).collect()));
            card.send(Job { handle, into: t.clone(), uploads: vec![upload], kept, since: Instant::now() });
            t
        };
        // So many are on their way already.
        for n in 0..FLYING as u64 {
            send(100 + n, 0, None);
            worker.turn(&card, &mut take);
        }
        assert!(!card.first(|h| h == 100), "it is on its way: nothing is to be done");
        let coarse = send(1, 3, None);
        send(2, 0, None);
        // Another handle shows the same texture, and finer ones are made of it for two.
        card.send(Job { handle: 3, into: coarse.clone(), uploads: Vec::new(), kept: None, since: Instant::now() });
        send(4, 0, None);
        let finer = send(3, 1, Some(&coarse));
        send(5, 0, None);
        let finest = send(3, 0, Some(&finer));
        send(6, 0, None);
        assert!(!card.first(|h| h == 77), "nobody asked for that");
        assert!(card.first(|h| h == 3) && card.first(|h| h == 3), "found again while it waits");
        // One more list than usual, and that is theirs: all four, or without barriers those before the first finer one, which goes when another list is through.
        worker.turn(&card, &mut take);
        let theirs = if card.barriers { 4 } else { 2 };
        assert_eq!((worker.flights.len(), worker.flights.back().map(|f| f.jobs.len()), lock(&card.jobs).rest.len()), (FLYING + 1, Some(theirs), 4));
        // SAFETY: our fence.
        unsafe { gate.Signal(1) }.expect("a signal");
        while !worker.idle(&card) {
            worker.wait(&card);
            worker.turn(&card, &mut take);
        }
        let mut want: Vec<u64> = (100..100 + FLYING as u64).collect();
        want.extend([1, 3, 3, 3, 2, 4, 5, 6]);
        assert_eq!(order, want);
        for (t, from) in [(&coarse, 3), (&finer, 1), (&finest, 0)] {
            assert!((from..l.desc.mips).all(|m| card.read(t, &l, m).as_ref() == Some(&painted[&(m, 0)])), "from level {from}");
        }
        // Nothing moves while somebody waits.
        let waits = card.waits();
        lock(&card.moves).push_back(Arc::downgrade(&finest));
        worker.turn(&card, &mut |_| {});
        assert_eq!(lock(&card.moves).len(), 1);
        drop(waits);
        settle(&card, &mut worker);
        assert_eq!((card.counts.moved.load(Relaxed), card.read(&finest, &l, 0).as_ref()), (1, Some(&painted[&(0, 0)])));
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }

    /// How long somebody stands still for the last texture of a burst, while others move together. (A measurement: `--ignored --nocapture`.)
    #[test]
    #[ignore = "a measurement"]
    fn how_long_one_is_waited_for_in_a_burst() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.keep_heaps.store(false, Relaxed);
        let mut worker = Worker::default();
        let kinds = [described(3, 1024, 1024, 1, 11, 98), described(3, 512, 512, 1, 10, 98), described(3, 128, 128, 1, 8, 28)];
        let laid: Vec<_> = kinds.iter().map(|k| tiles::layout(k).expect("a layout")).collect();
        let bytes: Vec<_> = laid.iter().map(|l| painted(l, 5).0).collect();
        let kind = |n: u64| if n % 8 == 0 { 0 } else if n % 2 == 0 { 1 } else { 2 };
        let make = |n: u64, handle: u64| {
            let (k, l) = (&kinds[kind(n)], &laid[kind(n)]);
            let t = Tex::new(&card, k, l, 0);
            let read = Read { bytes: &bytes[kind(n)], offset: 0, image: l, shift: 0 };
            let upload = card.lay(&t, &read, &read.pieces((0, l.desc.mips)).0).expect("room").0;
            (t.clone(), Job { handle, into: t, uploads: vec![upload], kept: None, since: Instant::now() })
        };
        for moving in [false, true] {
            let (mut most, mut all, mut whole) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
            const ROUNDS: u32 = 12;
            for _ in 0..ROUNDS {
                let mut old: Vec<Arc<Tex>> = Vec::new();
                for n in 0..if moving { 1200 } else { 0 } {
                    let (t, job) = make(n, n);
                    card.send(job);
                    old.push(t);
                    if n % 200 == 199 {
                        settle(&card, &mut worker);
                    }
                }
                let burst: Vec<_> = (0..430).map(|n| make(n, 10_000 + n).1).collect();
                let mut n = 0;
                old.retain(|_| {
                    n += 1;
                    n % 4 == 0
                });
                card.short.store(moving, Relaxed);
                lock(&card.moves).extend(old.iter().map(Arc::downgrade));
                let began = Instant::now();
                burst.into_iter().for_each(|j| card.send(j));
                let waits = card.waits();
                assert!(card.first(|h| h == 10_429));
                let mut came = None;
                while came.is_none() {
                    worker.turn(&card, &mut |d| {
                        if matches!(&d, Done::Filled(j) if j.handle == 10_429) {
                            came = Some(began.elapsed());
                        }
                    });
                    if came.is_none() {
                        worker.wait(&card);
                    }
                }
                drop(waits);
                let came = came.expect("just seen");
                (most, all) = (most.max(came), all + came);
                settle(&card, &mut worker);
                whole += began.elapsed();
            }
            let ms = |t: Duration| t.as_secs_f64() * 1000.0;
            println!("while others move: {moving}: {:.1} ms on the whole, {:.1} at the most; all of it done after {:.1}; {}", ms(all / ROUNDS), ms(most), ms(whole / ROUNDS), card.line());
        }
    }

    /// Whoever lets textures lie beside the card, which counts for the whole program.
    static ALLOWED_BESIDE: Mutex<()> = Mutex::new(());

    /// A texture of 512x512, painted: one that is near, or the third level of a file's four times as wide. Its rows are what the card has of it then.
    fn near_or_far(card: &Arc<Card>, worker: &mut Worker, near: bool, seed: u32) -> (Arc<Tex>, Layout, Vec<u8>) {
        let (size, levels, first) = if near { (512, 10, 0) } else { (2048, 12, 2) };
        let k = described(3, size, size, 1, levels, 98);
        let l = tiles::layout(&k).expect("a layout");
        let (tiled, painted) = painted(&l, seed);
        let job = job_on(card, u64::from(seed), &k, &l, &tiled, first, None);
        let t = job.into.clone();
        card.send(job);
        settle(card, worker);
        let rows = painted[&(first, 0)].clone();
        (t, l, rows)
    }

    /// The heap the card reads least of leaves it, however full it is; and as before when that is switched off.
    #[test]
    fn the_coldest_heap_leaves_a_full_card() {
        let _alone = lock(&ALLOWED_BESIDE);
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.keep_heaps.store(false, Relaxed);
        let mut worker = Worker::default();
        let mut all = vec![near_or_far(&card, &mut worker, false, 0)];
        let one = all[0].0.bytes();
        while card.memory().1 >= one {
            all.push(near_or_far(&card, &mut worker, false, all.len() as u32));
        }
        (0..20).for_each(|n| all.push(near_or_far(&card, &mut worker, true, 100 + n)));
        assert_eq!((card.memory().0, card.memory_beside().0), (2 * HEAP[1], 0), "{}", card.line());
        limit::set_beside(true);
        card.left.store(-1, Relaxed);
        for (by_heat, leaves) in [(true, 0), (false, 1)] {
            card.by_heat.store(by_heat, Relaxed);
            card.weigh();
            card.choose();
            let closing: Vec<usize> = lock(&card.heaps)[1].iter().flatten().enumerate().filter(|(_, h)| h.closing.is_some()).map(|(n, _)| n).collect();
            assert_eq!(closing, [leaves], "by heat: {by_heat}");
            lock(&card.moves).clear();
            lock(&card.swaps).clear();
            lock(&card.heaps)[1].iter_mut().flatten().for_each(|h| h.closing = None);
        }
        limit::set_beside(false);
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }

    /// Near textures that found no room on the card come to it for far ones, which go beside it; then all stay where they are, and are the same as before.
    #[test]
    fn hot_textures_beside_the_card_change_places_with_cold_ones_on_it() {
        let _alone = lock(&ALLOWED_BESIDE);
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.keep_heaps.store(false, Relaxed);
        let mut worker = Worker::default();
        let mut far = vec![near_or_far(&card, &mut worker, false, 0)];
        while card.memory().1 >= far[0].0.bytes() {
            far.push(near_or_far(&card, &mut worker, false, far.len() as u32));
        }
        limit::set_beside(true);
        card.left.store(0, Relaxed);
        let near: Vec<_> = (0..20).map(|n| near_or_far(&card, &mut worker, true, 100 + n)).collect();
        let beside = |t: &Tex| {
            let p = t.place().expect("a place");
            lock(&card.heaps)[p.kind][p.heap].as_ref().expect("a heap").beside
        };
        let began = Instant::now();
        while near.iter().any(|(t, ..)| beside(t)) && began.elapsed() < Duration::from_secs(20) {
            worker.turn(&card, &mut |_| ());
            worker.wait(&card);
        }
        println!("after {:.1} s: {}", began.elapsed().as_secs_f32(), card.line());
        assert!(near.iter().all(|(t, ..)| !beside(t)), "{}", card.line());
        let left = far.iter().filter(|(t, ..)| beside(t)).count();
        assert!(left > 0 && left <= near.len() + 2, "{left} left for {}: {}", near.len(), card.line());
        assert_eq!(card.memory().0, HEAP[1], "the card has no more than before");
        // Nothing is left to be done.
        let moved = card.counts.moved.load(Relaxed);
        let began = Instant::now();
        while began.elapsed() < 3 * WEIGHED {
            worker.turn(&card, &mut |_| ());
            worker.wait(&card);
        }
        assert_eq!(card.counts.moved.load(Relaxed), moved, "{}", card.line());
        settle(&card, &mut worker);
        limit::set_beside(false);
        for (n, (t, l, rows)) in far.iter().chain(&near).enumerate() {
            assert!(card.read(t, l, t.held).expect("read") == *rows, "texture {n}");
        }
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0), "{:?}", lock(&card.failures));
    }

    /// With no room left on the card textures go beside it, and come back when there is room; they are the same everywhere.
    #[test]
    fn what_the_card_has_no_room_for_lies_beside_it() {
        let _alone = lock(&ALLOWED_BESIDE);
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.keep_heaps.store(false, Relaxed);
        let mut worker = Worker::default();
        let k = described(3, 1024, 1024, 1, 11, 98);
        let l = tiles::layout(&k).expect("a layout");
        let (tiled, painted) = painted(&l, 5);
        let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
        let mut textures = Vec::new();
        let mut fill = |worker: &mut Worker, n: u64| {
            let t = Tex::new(&card, &k, &l, 0);
            let upload = card.lay(&t, &read, &read.pieces((0, l.desc.mips)).0).expect("room").0;
            card.send(Job { handle: n, into: t.clone(), uploads: vec![upload], kept: None, since: Instant::now() });
            settle(&card, worker);
            textures.push(t);
        };
        limit::set_beside(true);
        card.left.store(i64::MAX, Relaxed);
        fill(&mut worker, 0);
        assert_eq!((card.memory().0, card.memory_beside().0), (HEAP[1], 0));
        // (What is free of a heap on the card is taken first.)
        card.left.store(0, Relaxed);
        (1..40).for_each(|n| fill(&mut worker, n));
        assert_eq!(card.memory().0, HEAP[1]);
        assert!(card.memory_beside().0 >= HEAP[1], "{}", card.line());
        // More than the card is to have: what is left there goes as well.
        card.left.store(-1, Relaxed);
        let mut until = |so: &dyn Fn() -> bool| {
            let began = Instant::now();
            while !so() && began.elapsed() < Duration::from_secs(5) {
                worker.turn(&card, &mut |_| ());
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(so(), "{}", card.line());
        };
        until(&|| card.memory().0 == 0);
        for t in &textures {
            assert_eq!(card.read(t, &l, 0).expect("read"), painted[&(0, 0)]);
        }
        // Room again.
        card.left.store(1 << 40, Relaxed);
        until(&|| card.memory_beside().0 == 0);
        limit::set_beside(false);
        for t in &textures {
            assert_eq!(card.read(t, &l, 0).expect("read"), painted[&(0, 0)]);
        }
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0), "{:?}", lock(&card.failures));
    }

    /// On a card that is short of memory as well, with holes in its heaps: what leaves a heap leaves the card, and the heap goes.
    #[test]
    fn a_heap_that_became_empty_for_want_of_room_goes() {
        let _alone = lock(&ALLOWED_BESIDE);
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.keep_heaps.store(false, Relaxed);
        let mut worker = Worker::default();
        let mut all: Vec<_> = Vec::new();
        while card.memory().0 < 5 * HEAP[1] {
            all.push(near_or_far(&card, &mut worker, false, all.len() as u32));
        }
        // (A hole for every fourth.)
        let mut n = 0;
        all.retain(|_| {
            n += 1;
            n % 4 != 0
        });
        settle(&card, &mut worker);
        card.short.store(true, Relaxed);
        limit::set_beside(true);
        card.left.store(-1, Relaxed);
        let (before, began) = (card.memory().0, Instant::now());
        while card.memory().0 > 0 && began.elapsed() < Duration::from_secs(10) {
            worker.turn(&card, &mut |_| ());
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("{} MiB in {:.1} s: {}", before >> 20, began.elapsed().as_secs_f32(), card.line());
        let (left, emptied) = (card.memory().0, card.counts.emptied.load(Relaxed));
        limit::set_beside(false);
        assert_eq!(left, 0, "{}", card.line());
        assert!(emptied <= before / HEAP[1] + 1, "{emptied} heaps emptied for {} MiB", before >> 20);
        settle(&card, &mut worker);
        for (n, (t, l, rows)) in all.iter().enumerate() {
            assert!(card.read(t, l, t.held).expect("read") == *rows, "texture {n}");
        }
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0), "{:?}", lock(&card.failures));
    }

    /// Many textures, most of which go again: those that are left move together, are the same as before, and the memory goes back.
    #[test]
    fn what_is_left_in_many_heaps_moves_into_few() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.keep_heaps.store(false, Relaxed);
        let mut worker = Worker::default();
        let kinds = [described(3, 1024, 1024, 1, 11, 98), described(3, 128, 128, 1, 8, 28)];
        let mut all = Vec::new();
        for n in 0..960u32 {
            let k = kinds[usize::from(n >= 160)];
            let l = tiles::layout(&k).expect("a layout");
            let t = Tex::new(&card, &k, &l, 0);
            // (A few are looked into later.)
            let shown = n % 40 == 7;
            let mut painted_ = BTreeMap::new();
            let mut uploads = Vec::new();
            if shown {
                let (tiled, pieces) = painted(&l, n);
                let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
                uploads.push(card.lay(&t, &read, &read.pieces((0, l.desc.mips)).0).expect("room").0);
                painted_ = pieces;
            }
            card.send(Job { handle: u64::from(n), into: t.clone(), uploads, kept: None, since: Instant::now() });
            all.push((t, l, painted_));
        }
        settle(&card, &mut worker);
        let (before, _) = card.memory();
        let was: Vec<Arc<Made>> = all.iter().filter(|(.., p)| !p.is_empty()).filter_map(|(t, ..)| t.there()).collect();
        // One of eight stays, among them those that are looked into.
        let mut n = 0;
        all.retain(|(.., p)| {
            n += 1;
            n % 8 == 0 || !p.is_empty()
        });
        let began = Instant::now();
        let mut moved = 0;
        while began.elapsed() < Duration::from_secs(8) {
            worker.turn(&card, &mut |d| moved += usize::from(matches!(d, Done::Moved(_))));
            worker.wait(&card);
            // (What was shown is held for some frames in the game.)
            let (all, free) = card.memory();
            if was.is_empty() && all < before / 3 && free < all / 2 {
                break;
            }
            if began.elapsed() > Duration::from_secs(1) && !was.is_empty() {
                break;
            }
        }
        drop(was);
        while began.elapsed() < Duration::from_secs(8) && card.memory().0 >= before / 3 {
            worker.turn(&card, &mut |d| moved += usize::from(matches!(d, Done::Moved(_))));
            worker.wait(&card);
        }
        println!("{} -> {} MiB, {moved} moved: {}", before >> 20, card.memory().0 >> 20, card.line());
        assert!(moved > 20 && card.memory().0 < before / 3, "{}", card.line());
        settle(&card, &mut worker);
        for (t, l, pieces) in all.iter().filter(|(.., p)| !p.is_empty()) {
            for level in 0..l.desc.mips {
                assert!(card.read(t, l, level).expect("read") == pieces[&(level, 0)], "level {level}");
            }
        }
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }

    /// Lists that go before finer levels: nothing is lost or done twice, every handle's jobs keep their order, one that shows another's texture stays
    /// behind what fills it, and what is left keeps its order.
    #[test]
    fn what_goes_ahead_never_overtakes_what_it_needs() {
        let Some(gpu) = Gpu::get() else { return };
        let key = described(3, 64, 64, 1, 1, 28);
        let layout = tiles::layout(&key).unwrap();
        let mut lists = 0;
        for (seed, on) in (1..80u64).flat_map(|seed| [(seed, false), (seed, true)]) {
            let mut card = Card::new(&gpu.device).unwrap();
            Arc::get_mut(&mut card).unwrap().goes_ahead = on;
            let chunk = card.room(16, true).unwrap().0;
            let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut dice = |n: u64| {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                (state >> 33) % n
            };
            // (As the books send them: a hit only of a texture that some job before it fills, and none is filled twice.)
            let mut filled: Vec<Arc<Tex>> = Vec::new();
            let mut sent = Vec::new();
            for n in 0..60u32 {
                let (handle, kind) = (dice(30), dice(4));
                let hit = kind == 0 && !filled.is_empty();
                let into = if hit { filled[dice(filled.len() as u64) as usize].clone() } else { Tex::new(&card, &key, &layout, 0) };
                let uploads = if hit { Vec::new() } else { vec![Upload { chunk: chunk.clone(), parts: vec![(n, Default::default())], bytes: (1 + dice(12)) << 20, blocks: Vec::new() }] };
                let kept = (!hit && kind > 1).then(|| (into.clone(), Vec::new()));
                if !hit {
                    filled.push(into.clone());
                }
                // (The number of a job is the moment it began.)
                let since = Instant::now() + Duration::from_secs(n.into());
                sent.push((handle, Arc::as_ptr(&into), hit, kept.is_none(), since));
                card.send(Job { handle, into, uploads, kept, since });
            }
            let of = |j: &Job| sent.iter().position(|s| s.4 == j.since).unwrap();
            let mut order = Vec::new();
            while !lock(&card.jobs).none() {
                let list = card.ahead();
                assert!(on || list.is_empty());
                lists += usize::from(!list.is_empty());
                assert!(list.iter().all(|j| sent[of(j)].3), "seed {seed}: finer levels go ahead");
                assert!(list.iter().map(Job::bytes).sum::<u64>() < AT_ONCE + (13 << 20));
                order.extend(list.iter().map(of));
                assert!(lock(&card.jobs).rest.iter().map(of).is_sorted(), "seed {seed}");
                order.extend(card.next().iter().map(of));
                assert!(lock(&card.jobs).rest.iter().map(of).is_sorted(), "seed {seed}");
            }
            let mut place = vec![usize::MAX; sent.len()];
            for (at, &n) in order.iter().enumerate() {
                assert_eq!(std::mem::replace(&mut place[n], at), usize::MAX, "seed {seed}: twice");
            }
            assert_eq!(order.len(), sent.len(), "seed {seed}");
            for (n, job) in sent.iter().enumerate() {
                for (before, other) in sent[..n].iter().enumerate() {
                    let needs = other.0 == job.0 || job.2 && !other.2 && other.1 == job.1;
                    assert!(!needs || place[before] < place[n], "seed {seed}: {n} overtook {before}");
                }
            }
        }
        assert!(lists > 50, "{lists} lists");
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// A fence comes to its value when this goes: also where a test fails, or the card would wait for good.
    struct Comes(ID3D12Fence, u64);

    impl Drop for Comes {
        fn drop(&mut self) {
            // SAFETY: a fence that lives as long as this does.
            let _ = unsafe { self.0.Signal(self.1) };
        }
    }

    /// A card whose lists are watched, with barriers in them or not.
    fn watched_card(gpu: &Gpu, barriers: bool) -> (Arc<Card>, Worker) {
        let mut card = Card::new(&gpu.device).expect("a card");
        Arc::get_mut(&mut card).expect("ours alone").barriers = barriers;
        let idle = (0..8).map(|_| {
            let (a, l) = card.list().expect("a list");
            super::super::testgpu::watched(&l);
            // SAFETY: an open list of our own.
            unsafe { l.Close() }.expect("closed");
            (a, l)
        });
        let worker = Worker { idle: idle.collect(), ..Worker::default() };
        super::super::testgpu::calls();
        (card, worker)
    }

    /// A job for a texture of all levels from `first` on: those that `old` has out of it, the others painted.
    fn job_on(card: &Arc<Card>, handle: u64, k: &Key, l: &Layout, tiled: &[u8], first: u32, old: Option<&Arc<Tex>>) -> Job {
        let read = Read { bytes: tiled, offset: 0, image: l, shift: 0 };
        let into = Tex::new(card, k, l, first);
        let last = old.map_or(l.desc.mips, |old| old.held);
        let upload = card.lay(&into, &read, &read.pieces((first, last)).0).expect("room").0;
        let kept = old.map(|old| (old.clone(), (last..l.desc.mips).flat_map(|m| (0..tiles::slices(l)).map(move |s| (m, s))).filter_map(|(m, s)| Card::common(old, &into, m, s)).collect()));
        Job { handle, into, uploads: vec![upload], kept, since: Instant::now() }
    }

    /// Each of three textures takes levels from the one before, all asked for at once, and a fourth takes some from one that is there already. With barriers
    /// they are in one list, call for call as ever; without, there is no barrier in any, and what builds on a texture is in a list after the one that fills it:
    /// no list more than that. The bytes are right both ways.
    #[test]
    fn without_barriers_what_builds_on_a_texture_is_in_a_list_after_it() {
        let Some(gpu) = Gpu::get() else { return };
        let k = described(3, 512, 512, 1, 10, 98);
        let l = tiles::layout(&k).expect("a layout");
        assert_eq!(l.desc.mips, 10);
        let (tiled, painted) = painted(&l, 41);
        // (Parts of rows, and of an older texture: of the first 6, then 2 from the rows each.)
        let t = |n: usize| "T".repeat(n);
        for (barriers, want) in [(true, format!("{}|{}|{}|{}.", t(6), t(10), t(8), t(10))), (false, format!("{}.{}.{}.", t(6 + 10), t(8), t(10)))] {
            let (card, mut worker) = watched_card(&gpu, barriers);
            let there = job_on(&card, 1, &k, &l, &tiled, 4, None);
            let old = there.into.clone();
            card.send(there);
            assert_eq!(settle(&card, &mut worker), [1]);
            assert_eq!(super::super::testgpu::calls(), t(6) + ".");
            let a = job_on(&card, 2, &k, &l, &tiled, 4, None);
            let apart = job_on(&card, 3, &k, &l, &tiled, 0, Some(&old));
            let b = job_on(&card, 4, &k, &l, &tiled, 2, Some(&a.into));
            let c = job_on(&card, 5, &k, &l, &tiled, 0, Some(&b.into));
            let all: Vec<_> = [&a, &apart, &b, &c].map(|j| j.into.clone()).into();
            [a, apart, b, c].into_iter().for_each(|j| card.send(j));
            assert_eq!(settle(&card, &mut worker), [2, 3, 4, 5]);
            assert_eq!(super::super::testgpu::calls(), want, "barriers: {barriers}");
            // (Each list was handed in by a call of its own, which is counted there.)
            let sent = [&card.counts.lists, &card.counts.cut].map(|n| n.load(Relaxed));
            assert_eq!(sent, if barriers { [1 + 1, 0] } else { [1 + 3, 2] });
            assert_eq!(card.line().contains("2 cut short"), !barriers);
            for t in &all {
                for level in 0..l.desc.mips {
                    assert_eq!(card.read(t, &l, level).as_ref(), (level >= t.held).then(|| &painted[&(level, 0)]), "level {level} of the one from {}", t.held);
                }
            }
            // (Those asked for the levels they do not have are the four and the two of two of them.)
            assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 4 + 2), "{:?}", lock(&card.failures));
        }
    }

    /// A texture is copied out while the list that fills it is still on its way: a list of its own, and what comes back out of that is as it was painted.
    #[test]
    fn without_barriers_a_snapshot_right_behind_its_texture_is_whole() {
        let Some(gpu) = Gpu::get() else { return };
        let k = described(3, 256, 256, 1, 9, 98);
        let l = Arc::new(tiles::layout(&k).expect("a layout"));
        let (tiled, painted) = painted(&l, 43);
        for (barriers, want) in [(true, "TTTTTTTTT.|TTTTTTTTT.TTTTTTTTT."), (false, "TTTTTTTTT.TTTTTTTTT.TTTTTTTTT.")] {
            let (card, mut worker) = watched_card(&gpu, barriers);
            card.snapshot_set_limit(64 << 20);
            // SAFETY: a plain creation.
            let gate: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence");
            let opens = Comes(gate.clone(), 1);
            // SAFETY: our queue and fence.
            unsafe { card.queue.Wait(&gate, 1) }.expect("a wait");
            let job = job_on(&card, 1, &k, &l, &tiled, 0, None);
            let t = job.into.clone();
            card.send(job);
            worker.turn(&card, &mut |_| {});
            let snap = card.capture_snapshot(&t, &l, &mut || false).expect("a snapshot");
            card.send_capture(Capture { name: Name { path: 1, index: 2, first: 0 }, key: k, tex: t.clone(), snap, held_bytes: t.bytes(), tick: 1 });
            let mut came = Vec::new();
            worker.turn(&card, &mut |d| came.push(d));
            assert_eq!((worker.flights.len(), came.len()), (2, 0), "both are on their way");
            drop(opens);
            while !worker.idle(&card) {
                worker.wait(&card);
                worker.turn(&card, &mut |d| came.push(d));
            }
            let snap = came.into_iter().find_map(|d| if let Done::Captured(c) = d { c.snap } else { None }).expect("the snapshot");
            let again = Tex::new(&card, &k, &l, 0);
            card.send(Job { handle: 2, into: again.clone(), uploads: card.restore(&again, &snap).expect("restored"), kept: None, since: Instant::now() });
            assert_eq!(settle(&card, &mut worker), [2]);
            assert_eq!(super::super::testgpu::calls(), want, "barriers: {barriers}");
            for level in 0..l.desc.mips {
                assert_eq!(card.read(&again, &l, level).as_ref(), Some(&painted[&(level, 0)]), "level {level}");
            }
            assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0), "{:?}", lock(&card.failures));
        }
    }

    /// The second of two lists cannot be sent while the first is still on its way: that one's texture is there and whole, and only once it is, the other's is
    /// said to have failed, and so does the third's, which was to be built on it.
    #[test]
    fn without_barriers_a_list_that_fails_leaves_the_one_before_it_whole() {
        let Some(gpu) = Gpu::get() else { return };
        let k = described(3, 512, 512, 1, 10, 98);
        let l = tiles::layout(&k).expect("a layout");
        let (tiled, painted) = painted(&l, 47);
        let (card, mut worker) = watched_card(&gpu, false);
        // (The last is taken first. One that is still open cannot be begun again.)
        let good = worker.idle.pop().expect("a list");
        worker.idle = vec![card.list().expect("an open list"), good];
        // SAFETY: a plain creation.
        let gate: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence");
        let opens = Comes(gate.clone(), 1);
        // SAFETY: our queue and fence.
        unsafe { card.queue.Wait(&gate, 1) }.expect("a wait");
        let a = job_on(&card, 1, &k, &l, &tiled, 4, None);
        let b = job_on(&card, 2, &k, &l, &tiled, 2, Some(&a.into));
        let c = job_on(&card, 3, &k, &l, &tiled, 0, Some(&b.into));
        let all = [&a, &b, &c].map(|j| j.into.clone());
        [a, b, c].into_iter().for_each(|j| card.send(j));
        let opened = AtomicBool::new(false);
        let mut came = Vec::new();
        std::thread::scope(|s| {
            s.spawn(|| {
                let opens = opens;
                std::thread::sleep(Duration::from_millis(100));
                opened.store(true, Relaxed);
                drop(opens);
            });
            let mut done = |d| {
                assert!(opened.load(Relaxed), "said before the first list was through");
                came.push(match d {
                    Done::Filled(j) => (j.handle, !j.into.failed()),
                    Done::Failed(j) => (j.handle, false),
                    _ => (0, false),
                });
            };
            loop {
                worker.turn(&card, &mut done);
                if worker.idle(&card) {
                    break;
                }
                worker.wait(&card);
            }
        });
        assert_eq!(came, [(1, true), (2, false), (3, false)]);
        assert_eq!(all.each_ref().map(|t| t.failed()), [false, true, true]);
        for level in 4..l.desc.mips {
            assert_eq!(card.read(&all[0], &l, level).as_ref(), Some(&painted[&(level, 0)]), "level {level}");
        }
        assert_eq!(card.counts.failed.load(Relaxed), 1, "{:?}", lock(&card.failures));
        // (Of the open list's memory: that is ours to hear, not the next test's.)
        gpu.complaints();
    }

    /// A list was handed in and the signal behind it fails: the card may be at it, so its rows, its texture and the list itself stay for good, and the texture is
    /// said to have failed.
    #[test]
    fn what_a_list_names_stays_where_the_signal_behind_it_fails() {
        let Some(gpu) = Gpu::get() else { return };
        let k = described(3, 256, 256, 1, 9, 98);
        let l = tiles::layout(&k).expect("a layout");
        let (card, mut worker) = watched_card(&gpu, true);
        let job = job_on(&card, 1, &k, &l, &painted(&l, 53).0, 0, None);
        let (t, chunk) = (job.into.clone(), job.uploads[0].chunk.clone());
        let made = t.there().expect("a texture");
        let held = || [Arc::strong_count(&chunk), Arc::strong_count(&made)];
        let before = held();
        super::super::testgpu::next_signal_fails(&card.queue);
        card.send(job);
        let mut came = Vec::new();
        worker.turn(&card, &mut |d| came.push(matches!(d, Done::Failed(j) if j.handle == 1)));
        assert_eq!((came, t.failed(), worker.flights.len(), worker.idle.len()), (vec![true], true, 0, 7));
        // (The job's hold of its rows is gone: the one there is instead is the list's. And the texture has the list's as well.)
        assert_eq!(held(), [before[0], before[1] + 1]);
        assert_eq!(card.counts.failed.load(Relaxed), 1, "{:?}", lock(&card.failures));
    }

    /// Whatever is asked for: without barriers no list has what it fills itself as an older texture, none ends sooner than it has to, and every job goes once
    /// and in its turn. With them, lists are as long as ever.
    #[test]
    fn without_barriers_a_list_ends_only_before_what_builds_on_it() {
        let Some(gpu) = Gpu::get() else { return };
        let key = described(3, 64, 64, 1, 1, 28);
        let layout = tiles::layout(&key).unwrap();
        let mut early = 0;
        for (seed, barriers) in (1..60u64).flat_map(|seed| [(seed, false), (seed, true)]) {
            let mut card = Card::new(&gpu.device).unwrap();
            Arc::get_mut(&mut card).unwrap().barriers = barriers;
            let chunk = card.room(16, true).unwrap().0;
            let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut dice = |n: u64| {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                (state >> 33) % n
            };
            let mut filled: Vec<Arc<Tex>> = Vec::new();
            let mut want = Vec::new();
            for n in 0..400u64 {
                let one = |dice: &mut dyn FnMut(u64) -> u64| (!filled.is_empty()).then(|| filled[filled.len() - 1 - dice(filled.len().min(40) as u64) as usize].clone());
                // (One in eight shows a texture another fills: it copies nothing.)
                let (shown, old) = match dice(8) {
                    0 => (one(&mut dice), None),
                    1..4 => (None, one(&mut dice)),
                    _ => (None, None),
                };
                let copies = shown.is_none();
                let into = shown.unwrap_or_else(|| Tex::new(&card, &key, &layout, 0));
                let uploads = if copies && old.is_none() { vec![Upload { chunk: chunk.clone(), parts: Vec::new(), bytes: dice(2) << 20, blocks: Vec::new() }] } else { Vec::new() };
                if copies {
                    filled.push(into.clone());
                }
                want.push((n, copies.then(|| Arc::as_ptr(&into)), old.as_ref().map(Arc::as_ptr), uploads.iter().map(|u| u.bytes).sum::<u64>()));
                card.send(Job { handle: n, into, uploads, kept: old.map(|old| (old, Vec::new())), since: Instant::now() });
            }
            let mut at = 0;
            while !lock(&card.jobs).none() {
                let list = card.next();
                let mine = &want[at..at + list.len()];
                assert!(!mine.is_empty() && list.iter().zip(mine).all(|(j, w)| j.handle == w.0), "seed {seed}: in turn");
                let builds = |(n, w): (usize, &(u64, Option<*const Tex>, Option<*const Tex>, u64))| w.2.is_some() && want[at..at + n].iter().any(|f| f.1 == w.2);
                assert!(barriers || !mine.iter().enumerate().any(builds), "seed {seed}: a list builds on itself");
                let full = mine.len() == MANY || mine.iter().map(|w| w.3).sum::<u64>() >= AT_ONCE;
                let next = want.get(at + mine.len());
                let has_to = next.is_none() || !barriers && next.is_some_and(|w| builds((mine.len(), w)));
                assert!(full || has_to, "seed {seed}: a list ended early at {}", at + mine.len());
                early += u32::from(!full && next.is_some());
                at += mine.len();
            }
            assert_eq!(at, want.len(), "seed {seed}");
        }
        assert!(early > 100, "{early} lists ended for it");
    }

    /// By itself only with AMD's own driver.
    #[test]
    fn the_files_lists_go_without_barriers_on_amds_cards_alone() {
        let Some(gpu) = Gpu::get() else { return };
        for amds in [None, Some(super::super::card::Radeon::Rdna2), Some(super::super::card::Radeon::Rdna3), Some(super::super::card::Radeon::Later)] {
            super::super::card::TEST_RADEON.set(amds);
            let (has, says) = (Card::new(&gpu.device).expect("a card").barriers, super::super::card::copy_barriers());
            super::super::card::TEST_RADEON.set(None);
            // (Where the tests run with the switch, that says, in any of its words.)
            let by_itself = std::env::var_os("CLANCY_COPY_QUEUE_BARRIER").is_none();
            assert_eq!(has, if by_itself { amds.is_none() } else { says }, "{amds:?}");
        }
    }

    /// The worker sends such a list first, and then the finer levels in the same turn; a little that is before it is not worth a list.
    #[test]
    fn a_first_view_has_its_own_list_only_before_much() {
        let Some(gpu) = Gpu::get() else { return };
        // (A MiB each.)
        let key = described(3, 512, 512, 1, 1, 28);
        let layout = tiles::layout(&key).unwrap();
        for (on, finer, want) in [(true, 5u64, &[&[9][..], &[1, 2, 3, 4, 5]][..]), (true, 3, &[&[1, 2, 3, 9]]), (false, 5, &[&[1, 2, 3, 4, 5, 9]])] {
            let mut card = Card::new(&gpu.device).unwrap();
            Arc::get_mut(&mut card).unwrap().goes_ahead = on;
            let mut worker = Worker::default();
            let job = |handle, kept| {
                let into = Tex::new(&card, &key, &layout, 0);
                let uploads = vec![card.blank(&into, &layout, &[(0, 0)]).unwrap()];
                Job { handle, into, uploads, kept, since: Instant::now() }
            };
            let old = Tex::new(&card, &key, &layout, 0);
            (1..=finer).for_each(|n| card.send(job(n, Some((old.clone(), Vec::new())))));
            card.send(job(9, None));
            assert_eq!(settle(&card, &mut worker), want.concat());
            assert_eq!(card.counts.lists.load(Relaxed), want.len() as u64);
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Threads that need room at once never share a byte, and make no more buffers than there may be.
    #[test]
    fn room_for_rows_grows_for_many_threads_at_once() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).unwrap();
        let all: Vec<(Arc<Chunk>, u64)> = std::thread::scope(|s| {
            let threads: Vec<_> = (0..8).map(|_| s.spawn(|| (0..10).map(|_| card.room(3 << 20, true).unwrap()).collect::<Vec<_>>())).collect();
            threads.into_iter().flat_map(|t| t.join().unwrap()).collect()
        });
        let mut places: Vec<_> = all.iter().map(|(c, at)| (Arc::as_ptr(c), *at)).collect();
        places.sort_unstable();
        assert!(places.windows(2).all(|w| w[0].0 != w[1].0 || w[0].1 + (3 << 20) <= w[1].1));
        // (Five in each. The card has nothing to do, so there is no most.)
        assert_eq!(lock(&card.room).all.len(), 16);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Windows moved something out: when there is room all textures move into heaps of their own time, and are the same as before. Only when more is outside
    /// than was left the last time do they move again.
    #[test]
    fn what_windows_moved_out_comes_back_in_new_heaps() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.keep_heaps.store(false, Relaxed);
        let mut worker = Worker::default();
        let kinds = [described(3, 1024, 1024, 1, 11, 98), described(3, 128, 128, 1, 8, 28)];
        let mut all = Vec::new();
        for n in 0..120u32 {
            let k = kinds[usize::from(n >= 60)];
            let l = tiles::layout(&k).expect("a layout");
            let t = Tex::new(&card, &k, &l, 0);
            let (tiled, pieces) = painted(&l, n);
            let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
            let uploads = vec![card.lay(&t, &read, &read.pieces((0, l.desc.mips)).0).expect("room").0];
            card.send(Job { handle: u64::from(n), into: t.clone(), uploads, kept: None, since: Instant::now() });
            all.push((t, l, pieces));
            settle(&card, &mut worker);
        }
        let (before, _) = card.memory();
        let (much, room) = (900 << 20, 8 << 30);
        let state = |card: &Card| lock(&card.back).0;
        // No room; then too little outside; then room, but not for long yet.
        card.fetch_back(much, room, room);
        card.fetch_back(OUTSIDE - 1, 0, room);
        assert!(matches!(state(&card), Back::No));
        card.fetch_back(much, 0, room);
        card.fetch_back(much, 0, room);
        assert!(matches!(state(&card), Back::Wanted(_)));
        let long_ago = Instant::now() - STEADY;
        lock(&card.back).0 = Back::Wanted(long_ago);
        card.fetch_back(much, 0, room);
        let since = card.moving().expect("they move");
        let (began, mut moved) = (Instant::now(), 0);
        while card.moving().is_some() && began.elapsed() < Duration::from_secs(20) {
            worker.turn(&card, &mut |d| moved += usize::from(matches!(d, Done::Moved(_))));
            worker.wait(&card);
        }
        settle(&card, &mut worker);
        assert!(matches!(state(&card), Back::Over(..)), "{}", card.line());
        assert_eq!(moved, all.len(), "{}", card.line());
        assert!(lock(&card.heaps).iter().flatten().flatten().all(|h| h.born >= since), "{}", card.line());
        assert!(card.memory().0 <= before + 2 * HEAP[1], "{} -> {}", before >> 20, card.memory().0 >> 20);
        for (t, l, pieces) in &all {
            assert!((0..l.desc.mips).all(|level| card.read(t, l, level).expect("read") == pieces[&(level, 0)]));
        }
        // Something else stays outside: that is no reason to do it again, more than that is.
        lock(&card.back).0 = Back::Over(long_ago, much);
        card.fetch_back(500 << 20, 0, room);
        card.fetch_back(500 << 20, 0, room);
        assert!(matches!(state(&card), Back::No));
        card.fetch_back(much, 0, room);
        assert!(matches!(state(&card), Back::Wanted(_)));
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }

    /// Of an sRGB texture and one without a kind of numbers, views of every kind its bits are read as.
    #[test]
    fn a_texture_shows_as_any_of_its_family() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        for (format, views, not) in [(99, vec![98, 99, 0], 71), (70, vec![71, 72], 0), (29, vec![28, 29, 30], 24)] {
            let k = described(3, 64, 64, 1, 7, format);
            let t = Tex::new(&card, &k, &tiles::layout(&k).expect("a layout"), 1);
            let made = t.there().expect("a texture");
            let heap: ID3D12DescriptorHeap = {
                let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 1, ..Default::default() };
                // SAFETY: a plain creation.
                unsafe { gpu.device.CreateDescriptorHeap(&desc) }.expect("a heap")
            };
            let view = |f: u32| t.view(Some(&[f, 4, 0x1688, 0, 0, 7, 0, 0, 0, 0]));
            for f in views {
                let w = view(f).unwrap_or_else(|| panic!("{format} as {f}"));
                assert_eq!((w[4], w[5]), (0, 6));
                let desc = super::super::textures::as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>(&w);
                // SAFETY: a view of a live texture in a heap of ours.
                unsafe { gpu.device.CreateShaderResourceView(&made.resource, Some(&desc), heap.GetCPUDescriptorHandleForHeapStart()) };
            }
            assert!(view(not).is_none(), "{format} as {not}");
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Buffers for rows that were free for a while go although rows are laid out all the time, and never one somebody holds.
    #[test]
    fn buffers_nobody_needs_go_back_while_others_are_used() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        let mut room = Room::default();
        room.all = (0..6).map(|_| card.chunk(1 << 16).expect("a buffer")).collect();
        let began = Instant::now();
        let at = |s: u64| began + Duration::from_secs(s);
        assert!(room.too_many(at(0)).is_empty() && room.too_many(at(5)).is_empty(), "how many are free is only known from here on");
        let held = room.all[0].clone();
        (room.used, room.spare) = (Some(at(9)), room.spare.min(room.free()));
        assert!(room.too_many(at(9)).is_empty());
        assert_eq!(room.too_many(at(10)).len(), 5 - CHUNKS_KEPT);
        assert!(room.all.iter().any(|c| Arc::ptr_eq(c, &held)) && room.all.len() == 1 + CHUNKS_KEPT);
        assert!(room.too_many(at(16)).is_empty(), "a few stay");
    }

    /// A texture has its place before the card fills it, and may have to leave that in between: what fills it then goes to where it lies next.
    #[test]
    fn one_that_moves_before_it_is_filled_is_filled_where_it_lies_then() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        let mut worker = Worker::default();
        let k = described(3, 256, 256, 1, 9, 98);
        let l = tiles::layout(&k).expect("a layout");
        let (tiled, pieces) = painted(&l, 11);
        let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
        for (filled_before, times) in [(false, 1), (true, 1), (false, 2)] {
            let t = Tex::new(&card, &k, &l, 0);
            let upload = card.lay(&t, &read, &read.pieces((0, l.desc.mips)).0).expect("room").0;
            let was = t.there().expect("a texture").place;
            let mut job = Some(Job { handle: 1, into: t.clone(), uploads: vec![upload], kept: None, since: Instant::now() });
            if filled_before {
                card.send(job.take().expect("a job"));
                settle(&card, &mut worker);
            }
            for _ in 0..times {
                lock(&card.heaps).iter_mut().flatten().flatten().for_each(|h| h.closing = Some(Instant::now()));
                lock(&card.moves).push_back(Arc::downgrade(&t));
                worker.moves(&card);
            }
            job.into_iter().for_each(|j| card.send(j));
            settle(&card, &mut worker);
            assert!(t.there().expect("a texture").place != was, "it lies elsewhere");
            let same = (0..l.desc.mips).all(|level| card.read(&t, &l, level).expect("read") == pieces[&(level, 0)]);
            assert!(same, "filled before it moved: {filled_before}, moved {times} times");
        }
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }

    /// With `keep_heaps` enabled (Wine/vkd3d-proton), `tidy` neither queues compaction moves nor drops empty heaps,
    /// while freed texture stretches are still reclaimed and reused in-place.
    #[test]
    fn keep_heaps_skips_compaction_and_retains_empty_heaps_for_reuse() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.keep_heaps.store(true, Relaxed);
        card.short.store(true, Relaxed);
        let mut worker = Worker::default();
        let k = described(3, 128, 128, 1, 8, 28);
        let l = tiles::layout(&k).expect("a layout");
        let mut all: Vec<Arc<Tex>> = (0..120).map(|_| Tex::new(&card, &k, &l, 0)).collect();
        for t in &all {
            assert!(t.there().is_some());
        }
        let (before_all, _) = card.memory();
        assert!(before_all >= 2 * HEAP[0], "expected multiple small heaps, got {}", card.line());
        // Drop most textures so at least one heap becomes empty or eligible for compaction.
        all.truncate(10);
        let mut moved = 0;
        for _ in 0..4 {
            worker.tidied = None;
            worker.turn(&card, &mut |d| moved += usize::from(matches!(d, Done::Moved(_))));
            worker.wait(&card);
        }
        let (after_all, after_free) = card.memory();
        assert_eq!(moved, 0, "keep_heaps must not compact/move textures: {}", card.line());
        assert_eq!(card.counts.emptied.load(Relaxed), 0, "keep_heaps must not empty heaps: {}", card.line());
        assert_eq!(after_all, before_all, "keep_heaps must retain allocated heaps: {}", card.line());
        assert!(after_free > 0, "freed stretches must return to heap free lists: {}", card.line());
        // Re-allocating textures reuses existing heap stretches without growing total heap bytes.
        let reused: Vec<Arc<Tex>> = (0..60).map(|_| Tex::new(&card, &k, &l, 0)).collect();
        for t in &reused {
            assert!(t.there().is_some());
        }
        assert_eq!(card.memory().0, before_all, "reused allocations should fit in retained heaps: {}", card.line());
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }

    #[test]
    fn fetch_back_aborts_moving_when_room_drops_or_relieving() {
        const MIB: u64 = 1 << 20;
        let t0 = Instant::now();
        let room = 14347 * MIB;
        let stayed = 64 * MIB;
        let outside = 486 * MIB;

        // With enough room and not relieving, Back::Moving stays active.
        let moving = (Back::Moving(t0, outside), stayed);
        assert_eq!(step_back(moving, outside, 13500 * MIB, room, false, t0 + Duration::from_secs(5)), None);

        // When headroom drops below ROOM (14042 + 384 > 14347), Back::Moving aborts and preserves `stayed`.
        let aborted = step_back(moving, outside, 14042 * MIB, room, false, t0 + Duration::from_secs(5));
        assert_eq!(aborted, Some((Back::No, stayed)));

        // While headroom is still gone, `stayed` is not overwritten with `outside`.
        assert_eq!(step_back((Back::No, stayed), outside, 14042 * MIB, room, false, t0 + Duration::from_secs(6)), Some((Back::No, stayed)));

        // Once headroom returns, move-back can start again because `stayed` stayed low.
        let t_retry = t0 + Duration::from_secs(20);
        assert_eq!(step_back((Back::No, stayed), outside, 13500 * MIB, room, false, t_retry), Some((Back::Wanted(t_retry), stayed)));

        // When `relieves` is true, Back::Moving aborts even if `used + ROOM <= room`, and does not re-enter Back::Wanted.
        assert_eq!(step_back(moving, outside, 13500 * MIB, room, true, t0 + Duration::from_secs(5)), Some((Back::No, stayed)));
        assert_eq!(step_back((Back::No, stayed), outside, 13500 * MIB, room, true, t0 + Duration::from_secs(6)), Some((Back::No, stayed)));
    }

    #[test]
    fn choose_prioritizes_relief_eviction_over_moving() {
        let _alone = lock(&ALLOWED_BESIDE);
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        card.keep_heaps.store(false, Relaxed);
        let mut worker = Worker::default();
        let mut all = vec![near_or_far(&card, &mut worker, false, 0)];
        let one = all[0].0.bytes();
        while card.memory().1 >= one {
            all.push(near_or_far(&card, &mut worker, false, all.len() as u32));
        }
        (0..20).for_each(|n| all.push(near_or_far(&card, &mut worker, true, 100 + n)));

        // Force Back::Moving with a timestamp newer than both heaps, plus active relief (`beside` && `left < 0`).
        let stayed = 64 << 20;
        let outside = 486 << 20;
        *lock(&card.back) = (Back::Moving(Instant::now() + Duration::from_secs(60), outside), stayed);
        limit::set_beside(true);
        card.left.store(-1, Relaxed);
        // With `by_heat = false`, `turns()` chooses the least-used heap (heap 1), whereas `Back::Moving` would choose the oldest-born heap (heap 0).
        card.by_heat.store(false, Relaxed);
        card.choose();
        let closing: Vec<usize> = lock(&card.heaps)[1].iter().flatten().enumerate().filter(|(_, h)| h.closing.is_some()).map(|(n, _)| n).collect();
        let back_after_choose = *lock(&card.back);
        // Calling `fetch_back` under relief aborts Back::Moving to Back::No while keeping `stayed`.
        card.fetch_back(outside, 13500 << 20, 14347 << 20);
        let back_after_fetch = *lock(&card.back);
        limit::set_beside(false);

        assert_eq!(closing, [1], "relief eviction must take priority over Back::Moving");
        assert!(matches!(back_after_choose.0, Back::Moving(_, _)), "choose() must not mark Back::Moving as Back::Over during relief");
        assert_eq!(back_after_fetch, (Back::No, stayed));
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }
}
