//! Every view the game's programs can ask for, by the number they ask with (`docs/PC_RENDER.md`, "Views").
//!
//! The engine keeps its persistent views in one heap and names a view by its place there; the finished programs index the card's heap
//! with the same number. So slot `n` here is record `n` there, written when the engine writes the record ([`Views::record`], from the one
//! function every creator ends in). Behind the title's slots lie ours: the arena as one raw view, the four views every signature has
//! (tables, shifts, a null, strides), and a ring for the views of one draw ([`Blocks`]).
//!
//! Two heaps hold the same slots: the one programs see and a plain one that runs of views are copied from (reading the seen one is slow).
//!
//! A program gets its views by a table of **words**, one for each entry: the slot's number, for a raw view with its shift, or the short
//! address of constants. The engine's ready tables are runs of its persistent records, so the words of all of those, in their order, are
//! those tables' words already ([`Views::table`]): nothing is copied for them, and a record written anew is right in every table.
//!
//! What the engine puts into a ready table is as a rule a copy of another persistent record, once a frame each. The place in the table has
//! no view of its own then: its words name the other's ([`Views::entry`], [`Places`]). A persistent view itself is always in the slot with its
//! place's number, for programs that find that number in the game's data.
//!
//! A texture of the game's files can take milliseconds to be there: its slot holds nothing until it is. All of them are ours ([`Files`], which
//! tells the slots when something has come, [`Shows`]): those the engine streams, those it loads with a resource, and those it writes itself into
//! memory of its own. A texture the game draws or computes is made when it first does ([`Textures::of`]): its slots hold nothing until then
//! ([`Views::born`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::apart::Apart;
use super::cvv;
use super::decode::{self, BufferView, Form, Why};
use super::fast::Map;
use super::files::{self, FileTexture, Files, For, Seen, Shows};
use super::places::Places;
use super::records::{self, SHAPES, Says, Shapes, Words};
use super::resources::{self, Hears, Name, What};
use super::samplers::{self, Samplers};
use super::slow::{self, On};
use super::space::{Space, Wants};
use super::textures::{Shape, Tex, Textures, as_desc};
use crate::d3d::err;
use crate::system::pieces;
use crate::title::get;

/// Slots of the title's records (`view_heap_layout.hlsli`: the numbers are built into the programs).
pub(crate) const TITLE: u32 = 606_782;
/// A view of nothing.
pub(crate) const NULL: u32 = 606_782;
/// The first 2 GiB of the title's space as one raw view: the arena, whose pieces are named by their address in the table's word.
pub(crate) const ARENA: u32 = 606_783;
/// t252..t255 of every root signature.
pub(crate) const SYSTEM: u32 = 606_784;
const RING: u32 = SYSTEM + 4;
pub(crate) const SLOTS: u32 = 1_000_000;
/// Views a recorder takes at a time.
pub(crate) const BLOCK: u32 = 256;
/// Bytes the arena's view shows.
pub(crate) const ARENA_BYTES: u64 = 0x7fff_0000;
/// Entries of the shift and stride lists.
const LISTED: u32 = 1 << 21;
/// The bits of an address on the card; above them stands how many constants there are.
const ADDRESS: u32 = 48;
/// Samplers of the title's heap.
pub(crate) const SAMPLERS: u32 = 128;
/// Samplers of ours: programs name them by number too, some with a number of up to eleven bits.
const SAMPLER_SLOTS: u32 = 2048;
/// Frames after which no list reads a view that was written over, or a place that was given back.
pub(super) const FRAMES: u64 = 6;
/// The same for a block of the ring: as many frames as [`super::ends::BEHIND`] waits for the card, so a block is given back only
/// after the card is known to be through every list that could name it. (Keeping one frame more made the ring overflow on heavy
/// frames: four frames of ~370 blocks did not fit in its 1,535 blocks.)
const RING_FRAMES: usize = super::ends::BEHIND;
/// How long after a buffer's views the engine has said that it made the buffer.
const ANNOUNCED: Duration = Duration::from_micros(200);
/// The bytes of the persistent records' words at the beginning of the tables' buffer: once plain, once with the shifts of raw views.
pub(crate) const WORDS: u64 = (2 * 4 * TITLE as u64).next_multiple_of(65536);
/// A word with this bit names bytes: the rest is a short address divided by 16.
pub(crate) const BYTES: u32 = 1 << 31;

/// The word that names constants or raw bytes at a short address.
#[inline]
pub(crate) fn short_word(short: u64) -> u32 {
    BYTES | (short / 16) as u32
}

/// The unsigned format with the layout of a 16-bit float or signed one.
fn unsigned_twin(format: u32) -> Option<u32> {
    match format {
        10 | 14 => Some(12),
        34 | 38 => Some(36),
        54 | 59 => Some(57),
        _ => None,
    }
}

/// A buffer of ours the processor writes in place.
pub(crate) struct Mapped {
    pub(crate) resource: ID3D12Resource,
    pub(crate) va: u64,
    pub(crate) cpu: usize,
    pub(crate) bytes: u64,
    /// Its address in the title's space, below [`super::space::SHORT`] (0: it has none).
    pub(crate) short: u64,
}

impl Mapped {
    pub(crate) fn new(device: &ID3D12Device, bytes: u64) -> Result<Mapped, String> {
        Self::made(device, bytes, cvv::by_windows(device))
    }

    /// `whole`: with memory of its own, which only Windows' kind can have; else in a heap.
    fn made(device: &ID3D12Device, bytes: u64, whole: bool) -> Result<Mapped, String> {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut r: Option<ID3D12Resource> = None;
        let away = whole && super::probe::away("mapped", bytes);
        let heap = D3D12_HEAP_DESC {
            SizeInBytes: bytes.next_multiple_of(D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT.into()),
            Properties: if away { cvv::ORDINARY } else { D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() } },
            Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT.into(),
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        // SAFETY: a plain creation, mapped for good.
        unsafe {
            if whole {
                device.CreateCommittedResource(&heap.Properties, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut r)
            } else {
                // (The buffer keeps its heap.)
                let heap = cvv::heap(device, &heap)?;
                super::card::stays(device, &heap, true);
                device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut r)
            }
            .map_err(err("a mapped buffer"))?;
            let resource = r.ok_or("no buffer")?;
            // (The tables' words, the places of the structures for rays: every pass reads them, and they counted no more than anything else. Only
            // what has memory of its own may be told so: for one in a heap Windows takes the device away, and the heap has been told.)
            if whole {
                super::card::stays_whole(device, &resource);
                super::probe::buffer(device, "mapped", &resource);
            }
            let mut cpu = std::ptr::null_mut();
            resource.Map(0, None, Some(&mut cpu)).map_err(err("its mapping"))?;
            Ok(Mapped { va: resource.GetGPUVirtualAddress(), cpu: cpu as usize, resource, bytes, short: 0 })
        }
    }

    #[inline]
    pub(crate) fn put(&self, entry: u32, word: u32) {
        debug_assert!(u64::from(entry) * 4 < self.bytes);
        // SAFETY: inside the mapping, which lives as long as we do.
        unsafe { (self.cpu as *mut u32).add(entry as usize).write_volatile(word) }
    }
}

// SAFETY: the resource is free-threaded, the rest numbers.
unsafe impl Send for Mapped {}
// SAFETY: as above.
unsafe impl Sync for Mapped {}

/// `CLANCY_NATIVE_RENDER_NOTHING_BY_KIND=0`: views of nothing that programs write to are views of a texture or a buffer to read, as they were.
fn by_kind() -> bool {
    static IS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IS.get_or_init(|| std::env::var("CLANCY_NATIVE_RENDER_NOTHING_BY_KIND").map_or(true, |v| v.trim() != "0"))
}

/// A heap by its numbers.
struct Heap {
    heap: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: usize,
}

impl Heap {
    fn new(device: &ID3D12Device, kind: D3D12_DESCRIPTOR_HEAP_TYPE, count: u32, seen: bool) -> Result<Heap, String> {
        let flags = if seen { D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE } else { D3D12_DESCRIPTOR_HEAP_FLAG_NONE };
        // SAFETY: plain creations and queries.
        unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: kind, NumDescriptors: count, Flags: flags, NodeMask: 0 })
                .map_err(err("a descriptor heap"))?;
            let gpu = if seen { heap.GetGPUDescriptorHandleForHeapStart().ptr } else { 0 };
            Ok(Heap { cpu: heap.GetCPUDescriptorHandleForHeapStart().ptr, gpu, step: device.GetDescriptorHandleIncrementSize(kind) as usize, heap })
        }
    }
    #[inline]
    fn at(&self, slot: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + slot as usize * self.step }
    }
    #[inline]
    fn card(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(slot) * self.step as u64 }
    }
}

// SAFETY: descriptor heaps are free-threaded; writes to one slot at a time are the caller's to order.
unsafe impl Send for Heap {}
// SAFETY: as above.
unsafe impl Sync for Heap {}

/// Blocks of something used round and round, each for some frames.
pub(crate) struct Blocks {
    count: u64,
    next: AtomicU64,
    /// Blocks before this one are free again.
    done: AtomicU64,
    /// Where each of the last frames ended.
    ends: Mutex<VecDeque<u64>>,
    /// Blocks handed out though a list may still read them.
    pub(crate) over: AtomicU64,
    pub(crate) most: AtomicU64,
}

impl Blocks {
    pub(crate) fn new(count: u64) -> Blocks {
        Blocks {
            count,
            next: AtomicU64::new(0),
            done: AtomicU64::new(0),
            ends: Mutex::new(VecDeque::new()),
            over: AtomicU64::new(0),
            most: AtomicU64::new(0),
        }
    }
    pub(crate) fn take(&self) -> u64 {
        let n = self.next.fetch_add(1, Relaxed);
        if n - self.done.load(Relaxed) >= self.count {
            self.over.fetch_add(1, Relaxed);
        }
        n % self.count
    }
    pub(crate) fn frame(&self) {
        let mut ends = self.ends.lock().unwrap_or_else(|e| e.into_inner());
        let next = self.next.load(Relaxed);
        self.most.fetch_max(next - ends.back().copied().unwrap_or(0), Relaxed);
        ends.push_back(next);
        if ends.len() > RING_FRAMES {
            self.done.store(ends.pop_front().unwrap_or(0), Relaxed);
        }
    }
}

/// Copies of constants that lie where the programs cannot name them, each as long as a slot shows it.
struct Copies {
    memory: Mapped,
    /// Places that are free, by size (256 bytes and its doubles), and where nothing was ever put.
    free: [Vec<u64>; 9],
    next: u64,
    /// The copy a slot shows: its size and its place.
    of: HashMap<u32, (usize, u64)>,
    /// Copies no slot shows any more, and since when.
    old: VecDeque<(u64, usize, u64)>,
    /// Some of the frame's: where they are from and a sum of what was there, to see whether the engine still writes there.
    look: Vec<(u64, u32, u64)>,
}

/// Bytes for all of them.
const COPIES: u64 = 8 << 20;
/// Copies of a frame that are looked at again.
const LOOKS: usize = 64;

impl Copies {
    /// A place for `size` bytes that `slot` shows from now on.
    fn place(&mut self, slot: u32, size: u32, frame: u64) -> Option<u64> {
        let class = (size.next_power_of_two().max(256) / 256).trailing_zeros() as usize;
        let at = match self.free.get_mut(class)?.pop() {
            Some(at) => at,
            None if self.next + (256 << class) <= self.memory.bytes => {
                self.next += 256 << class;
                self.next - (256 << class)
            }
            None => return None,
        };
        if let Some((class, at)) = self.of.insert(slot, (class, at)) {
            self.old.push_back((frame, class, at));
        }
        Some(at)
    }

    fn frame(&mut self, now: u64) {
        while self.old.front().is_some_and(|(since, ..)| since + FRAMES <= now) {
            let (_, class, at) = self.old.pop_front().expect("just seen");
            self.free[class].push(at);
        }
    }
}

/// A sum over the title's bytes.
///
/// # Safety
/// They are readable.
unsafe fn sum(address: u64, size: u32) -> u64 {
    // SAFETY: the caller's.
    let bytes = unsafe { std::slice::from_raw_parts(address as *const u8, size as usize) };
    bytes.chunks(8).fold(0xcbf2_9ce4_8422_2325, |sum, c| {
        let mut w = [0; 8];
        w[..c.len()].copy_from_slice(c);
        (sum ^ u64::from_le_bytes(w)).wrapping_mul(0x100_0000_01b3).rotate_left(23)
    })
}

/// What a slot's view shows, alive as long as the slot says so.
#[derive(Clone)]
enum Keep {
    Ours(Arc<Tex>, Option<(u32, u32)>),
    File(FileTexture),
}

/// How long work that is done only once waits for a texture whose bytes are on their way ([`Views::bring`]).
const BRING: Duration = Duration::from_millis(if cfg!(test) { 2_000 } else { 50 });
/// And how long for one the title writes again and again (a film's picture, its own small map of depths): the slot shows the one before, which
/// is a frame old, and the next frame has it.
const BRING_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 8 });

/// What a slot waits for ([`Views::waits`]): a texture of the files is on its way to it, that is worth waiting for (nobody has in vain), and it is one
/// the title writes itself, or has written [`COUNTED`] times since the slot shows it. Above these the slot counts what came to it.
const COMING: u8 = 1;
const WORTH: u8 = 2;
const WRITTEN: u8 = 4;
const OFTEN: u8 = 8;
const CAME: u8 = 16;
const COUNTED: u8 = u8::MAX / CAME + 1;

/// A slot that shows a texture of the files' kind.
/// A view of a texture of ours nothing was done with yet: the slot shows nothing, in its turn `turn`.
struct Unborn {
    slot: u32,
    turn: u32,
    /// What the view was asked for with ([`Views::own`]).
    shape: [u32; 14],
    words: Option<[u32; 10]>,
    unordered: bool,
}

struct Shown {
    /// Its object, or its address where the view has no object.
    what: u64,
    says: Says,
    turn: u32,
}

#[derive(Default)]
pub(crate) struct Counts {
    pub(crate) records: Apart,
    buffers: Apart,
    constants: Apart,
    ours: Apart,
    files: Apart,
    files_shown: AtomicU64,
    /// Views of textures of the files that have no memory yet. (The engine writes them anew when they do.)
    empty: AtomicU64,
    /// Waited for, for work that may be done only once ([`Views::bring`]): came, did not, microseconds in all, the longest.
    brought: AtomicU64,
    without: AtomicU64,
    bringing: AtomicU64,
    bringing_most: AtomicU64,
    samplers: Apart,
    /// Records past the title's slots, and the highest number seen.
    beyond: AtomicU64,
    highest: AtomicU64,
    /// Typed views that begin between two texels of the buffer they lie in.
    between: AtomicU64,
    /// Views of one draw, and those of memory nobody had said a buffer lies in.
    transient: Apart,
    loose: AtomicU64,
    /// Views written again because their buffer got other memory ([`Views::moved`]).
    moved: AtomicU64,
    /// Constants without a short address: programs that take them for raw bytes read nothing.
    long: AtomicU64,
    /// Constants that begin between two multiples of 256 bytes.
    off: Apart,
    /// Places of ready tables the engine wrote, and those of them that hold a copy of another place's record.
    entries: Apart,
    same: Apart,
    /// Slots with a texture that were emptied because their place borrows another's.
    vacated: AtomicU64,
    /// Places that borrowed a view and got their own because the other place was written anew.
    given: AtomicU64,
    /// Textures of ours nobody held any more but a place that was given back, and their bytes.
    ended: AtomicU64,
    ended_bytes: AtomicU64,
    /// Records the emulation wrote because ours have no room for what the title said.
    no_room: AtomicU64,
    /// Constants copied to where programs can name them, their bytes, and of those looked at again the ones that had changed.
    copied: AtomicU64,
    copied_bytes: AtomicU64,
    changed: AtomicU64,
}

/// The decoded outcome of [`Views::raw_view`]: a draw's own buffer view, or one the old path describes.
pub(crate) enum RawView {
    Buffer(BufferView),
    /// Definitely no raw bytes.
    None,
    /// Needs the legacy translation in [`Views::raw_bytes`].
    Other,
}

/// See the module.
pub(crate) struct Views {
    device: ID3D12Device,
    seen: Heap,
    plain: Heap,
    samplers: Heap,
    /// Formats the card reads buffers in, and those shaders write them in: a bit for each. (A view in another takes the card down.)
    texels: [u128; 2],
    shifts: Mapped,
    strides: Mapped,
    /// The draws' tables (t252), the persistent records' words first.
    pub(crate) tables: Arc<Mapped>,
    /// The shift of each slot in dwords, for the processor.
    shift_of: Box<[AtomicU8]>,
    /// The word that stands for the slot's constants by a short address (0: there is none).
    short_of: Box<[AtomicU32]>,
    /// The card's address of the first byte of a slot's buffer view or constants (0: it shows none).
    va_of: Box<[AtomicU64]>,
    /// The words tables have for a persistent place, as they were written last: plain, and packed above.
    told: Box<[AtomicU64]>,
    places: Places,
    shapes: Shapes,
    described: Samplers,
    /// The slots that show textures of the files' kind. Such a texture is ours as soon as something is copied into it.
    shows: Box<[Mutex<HashMap<u32, Shown>>]>,
    /// Views of textures of ours nothing was done with so far, by the object: their slots show nothing.
    unborn: Mutex<Map<usize, Vec<Unborn>>>,
    /// Persistent views currently showing one of our textures, by the object: rebuilt when a texture sleeps in RAM ([`Self::rests`]).
    seen_in: Mutex<Map<usize, Vec<Unborn>>>,
    /// Stand-in textures in system RAM for evicted render targets, by the object.
    empty: Mutex<Map<usize, Arc<Tex>>>,
    /// Counts each slot's writes: what a thread brings for an older one is let go.
    turns: Box<[AtomicU32]>,
    /// Which slots wait for a texture of the files ([`COMING`]). Whoever writes one has [`Places::making`] of the slot.
    waits: Box<[AtomicU8]>,
    keeps: Box<[Mutex<HashMap<u32, Keep>>]>,
    /// What was written over, until no list reads it.
    old: Mutex<VecDeque<(u64, Keep)>>,
    /// Places that borrow another's slot while their own still shows a texture, which lists may read yet: since which frame, the slot's turn then, and any UAV `(dimension, format)`.
    vacant: Mutex<HashMap<u32, (u64, u32, Option<(u32, u32)>)>>,
    frame: AtomicU64,
    /// [`Views::let_go_of`].
    went: AtomicU64,
    pub(crate) blocks: Blocks,
    copies: Mutex<Copies>,
    /// The card's address of their memory, and the short one.
    copies_at: (u64, u64),
    pub(crate) space: Arc<Space>,
    pub(crate) textures: Arc<Textures>,
    /// Who has the textures of the game's files.
    pub(crate) files: Arc<Files>,
    /// Buffer views of memory nothing stood behind when they were written: the slot, its turn, and what the record says.
    bare: Mutex<Vec<(Instant, u32, u32, Says)>>,
    any_bare: AtomicBool,
    /// Views of the title's own memory where that may be another soon ([`Space::may_go`]): the bytes, the slot, its turn, and what the record says.
    loose: Mutex<Vec<([u64; 2], u32, u32, Says)>>,
    pub(crate) counts: Counts,
    nulls: Mutex<HashMap<String, u64>>,
    /// Where the engine keeps the address of its own record for no constants ([`super::engine::Engine::null`]).
    no_constants: OnceLock<usize>,
}

const SHARDS: usize = 64;

impl Views {
    /// `tables`: the buffer the draws' tables are written to (t252), longer than [`WORDS`].
    pub(crate) fn new(
        device: &ID3D12Device,
        space: Arc<Space>,
        textures: Arc<Textures>,
        tables: Arc<Mapped>,
        files: Arc<Files>,
    ) -> Result<Arc<Views>, String> {
        let copies = space.near(COPIES)?;
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let v = Arc::new(Views {
            device: device.clone(),
            seen: Heap::new(device, kind, SLOTS, true)?,
            plain: Heap::new(device, kind, SLOTS, false)?,
            samplers: Heap::new(device, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, SAMPLER_SLOTS, true)?,
            texels: texels(device),
            shifts: Mapped::new(device, u64::from(LISTED) * 4)?,
            strides: Mapped::new(device, u64::from(LISTED) * 4)?,
            tables,
            shift_of: (0..SLOTS).map(|_| AtomicU8::new(0)).collect(),
            short_of: (0..SLOTS).map(|_| AtomicU32::new(0)).collect(),
            va_of: (0..SLOTS).map(|_| AtomicU64::new(0)).collect(),
            told: (0..TITLE).map(|_| AtomicU64::new(0)).collect(),
            places: Places::new(TITLE),
            shapes: Shapes::new(SHAPES),
            described: Samplers::new(),
            shows: (0..SHARDS).map(|_| Mutex::new(HashMap::new())).collect(),
            unborn: Mutex::default(),
            seen_in: Mutex::default(),
            empty: Mutex::default(),
            turns: (0..TITLE).map(|_| AtomicU32::new(0)).collect(),
            waits: (0..TITLE).map(|_| AtomicU8::new(0)).collect(),
            keeps: (0..SHARDS).map(|_| Mutex::new(HashMap::new())).collect(),
            old: Mutex::new(VecDeque::new()),
            vacant: Mutex::default(),
            frame: AtomicU64::new(0),
            went: AtomicU64::new(0),
            blocks: Blocks::new(u64::from((SLOTS - 1 - RING) / BLOCK)),
            copies_at: (copies.va, copies.short),
            copies: Mutex::new(Copies {
                memory: copies,
                free: Default::default(),
                next: 0,
                of: HashMap::new(),
                old: VecDeque::new(),
                look: Vec::new(),
            }),
            space,
            textures,
            files,
            bare: Mutex::new(Vec::new()),
            any_bare: AtomicBool::new(false),
            loose: Mutex::new(Vec::new()),
            counts: Counts::default(),
            nulls: Mutex::new(HashMap::new()),
            no_constants: OnceLock::new(),
        });
        let me: Weak<Self> = Arc::downgrade(&v);
        v.files.shown_by(me);
        for slot in 0..SLOTS {
            v.null(slot, 4);
        }
        for s in 0..SAMPLER_SLOTS {
            // Clamp unwritten sampler slots (AddressU/V/W = 3) so out-of-range reads do not wrap edges.
            v.sampler(s, &[0x15, 3, 3, 3, 0, 1, 0, 0, 0, 0, 0, 0, 0x7f7f_ffff]);
        }
        let (window, at) = v.space.place_of_any(0).ok_or("the space has no first window")?;
        debug_assert_eq!(at, 0);
        v.raw(ARENA, window, 0, (ARENA_BYTES / 4) as u32);
        for (n, m) in [(0, &*v.tables), (1, &v.shifts), (3, &v.strides)] {
            v.raw(SYSTEM + n, &m.resource, 0, (m.bytes / 4) as u32);
        }
        v.says(ARENA, 0, 0, 0, 1);
        Ok(v)
    }

    /// The whole texture of the files that the title has a handle of, for a list that is recorded now.
    pub(crate) fn whole_file(&self, handle: u64) -> Option<FileTexture> {
        let t = self.files.now(handle, None, BRING)?;
        self.past(Keep::File(t.clone()));
        Some(t)
    }

    /// The same of a texture the title fills itself, by its memory. `known`: only one that was asked for before.
    pub(crate) fn whole_in_memory(&self, address: u64, shape: &[u32; 14], known: bool) -> Option<FileTexture> {
        self.whole_file(if known { self.files.known(address, shape) } else { self.files.plain(address, shape) }?)
    }

    /// Keeps something until no list reads it.
    fn past(&self, k: Keep) {
        self.old.lock().unwrap_or_else(|e| e.into_inner()).push_back((self.frame.load(Relaxed), k));
    }

    /// The heaps every list of ours sets.
    pub(crate) fn heaps(&self) -> [Option<ID3D12DescriptorHeap>; 2] {
        [Some(self.seen.heap.clone()), Some(self.samplers.heap.clone())]
    }
    #[inline]
    pub(crate) fn card(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        self.seen.card(slot)
    }
    #[inline]
    pub(crate) fn sampler_card(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        self.samplers.card(slot)
    }
    /// Where an address the card could not read lies beside the heaps, on a card whose places are addresses (AMD's): a program that opens a
    /// place outside a heap reads there.
    pub(crate) fn beside(&self, va: u64) -> Option<String> {
        let of = |heap: &Heap, count: u32, what: &str| {
            let (from, step) = (heap.gpu, heap.step as u64);
            // (The heaps lie in one stretch of 4 GiB, and so does whatever a place of 32 bits comes to.)
            if from == 0 || from >> 32 == 0 || from >> 32 != va >> 32 || step == 0 {
                return None;
            }
            Some(match va.checked_sub(from) {
                None => format!("{:#x} bytes before the heap of {what}", from - va),
                Some(at) if at / step < count.into() => format!("in the heap of {what}, place {}", at / step),
                Some(at) => format!("behind the end of the heap of {what}, as place {} of {count}", at / step),
            })
        };
        let all: Vec<_> = [of(&self.seen, SLOTS, "views"), of(&self.samplers, SAMPLER_SLOTS, "samplers")].into_iter().flatten().collect();
        (!all.is_empty()).then(|| all.join("; "))
    }
    /// A slot of the ring's block.
    #[inline]
    pub(crate) fn ring_slot(block: u64, n: u32) -> u32 {
        RING + block as u32 * BLOCK + n
    }

    /// Format for a null UAV: keep the record's own typed format when it is a valid UAV format
    /// (for example `R32_UINT` for `RWTexture2D<uint>` atomics), else fall back to `R8G8B8A8_UNORM`.
    fn null_uav_format(format: Option<u32>) -> u32 {
        match format {
            Some(f @ (2 | 3 | 4 | 10 | 11 | 12 | 13 | 14 | 16 | 17 | 18 | 24 | 26 | 28 | 30 | 31 | 32 | 34 | 35 | 36 | 37 | 38 | 41 | 42 | 43 | 49 | 50 | 51 | 52 | 54 | 56 | 57 | 58 | 59 | 61 | 62 | 63 | 64)) => f,
            _ => 28,
        }
    }

    /// A slot that shows nothing, for programs that read it as a view of this kind, or write to it. The kind has to be right: what a
    /// program finds in a view of another is not said in Direct3D.
    fn nothing(&self, slot: u32, unordered: bool, dimension: u32) {
        self.nothing_as(slot, unordered, dimension, None);
    }

    fn nothing_as(&self, slot: u32, unordered: bool, dimension: u32, format: Option<u32>) {
        if !unordered || !by_kind() {
            return self.null(slot, dimension.clamp(1, 10));
        }
        self.says(slot, 0, 0, 0, 0);
        let mut w = [0u32; 10];
        (w[0], w[1]) = (Self::null_uav_format(format), dimension);
        match dimension {
            decode::BUFFER => (w[0], w[4], w[8]) = (39, 1, 1),
            3 | 5 | 8 => w[4] = 1,
            2 | 4 => {}
            _ => w[1] = 4,
        }
        for h in [&self.plain, &self.seen] {
            // SAFETY: a view of nothing in our own heap.
            unsafe { self.device.CreateUnorderedAccessView(None, None, Some(&as_desc::<D3D12_UNORDERED_ACCESS_VIEW_DESC, 10>(&w)), h.at(slot)) };
        }
    }

    /// Empties a slot that previously held a texture: keeps a typed null UAV when the slot held a UAV,
    /// so bindless shaders doing atomics on vacated slots never see an SRV or wrong format.
    fn clear_slot(&self, slot: u32, uav: Option<(u32, u32)>) {
        match uav {
            Some((dim, fmt)) => self.nothing_as(slot, true, dim, Some(fmt)),
            None => self.null(slot, 4),
        }
    }

    /// The same for programs that only read it.
    pub(crate) fn null(&self, slot: u32, dimension: u32) {
        self.says(slot, 0, 0, 0, 0);
        let mut w = [0u32; 10];
        (w[0], w[1], w[2]) = (28, dimension, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING);
        match dimension {
            decode::BUFFER => (w[0], w[8]) = (39, 1),
            3 | 5 => (w[5], w[7]) = (1, 1),
            7 => w[5] = 1,
            10 => (w[5], w[7]) = (1, 1),
            _ => w[5] = 1,
        }
        for h in [&self.plain, &self.seen] {
            // SAFETY: a view of nothing in our own heap.
            unsafe { self.device.CreateShaderResourceView(None, Some(&as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>(&w)), h.at(slot)) };
        }
    }

    fn raw(&self, slot: u32, buffer: &ID3D12Resource, first: u64, dwords: u32) {
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV { FirstElement: first, NumElements: dwords, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW },
            },
        };
        for h in [&self.plain, &self.seen] {
            // SAFETY: a view of a live buffer in our own heap.
            unsafe { self.device.CreateShaderResourceView(buffer, Some(&desc), h.at(slot)) };
        }
    }

    /// What programs and the recorder are told of the slot beside its view: the card's address of its bytes, the word with their short
    /// address, and its entries in the shift and stride lists.
    fn says(&self, slot: u32, va: u64, short: u32, shift: u32, stride: u32) {
        self.shifts.put(slot, shift);
        self.strides.put(slot, stride);
        let at = slot as usize;
        self.va_of[at].store(va, Relaxed);
        self.short_of[at].store(short, Relaxed);
        self.shift_of[at].store((shift / 4) as u8, Release);
        if slot < TITLE {
            self.tell(slot);
        }
    }

    /// Writes the words with which tables name the view of persistent place `place`. (Whoever does so has [`Places::making`] of it.)
    fn tell(&self, place: u32) {
        let of = self.of(place);
        let (plain, packed) = (self.word(of, false), self.word(of, true));
        let both = u64::from(plain) | u64::from(packed) << 32;
        if self.told[place as usize].swap(both, Relaxed) != both {
            self.tables.put(place, plain);
            self.tables.put(place + TITLE, packed);
        }
    }

    /// The slot with the view of persistent place `place`: its own, or that of the record it holds a copy of.
    #[inline]
    pub(crate) fn of(&self, place: u32) -> u32 {
        self.places.of(place)
    }

    /// Slot `slot` has been written: whoever borrows it has the same words for it.
    fn tell_borrowers(&self, slot: u32) {
        let borrowers = self.places.borrowers(slot);
        if !borrowers.is_empty() {
            self.in_passes(slot);
        }
        for place in borrowers {
            let _making = self.places.making(place);
            self.tell(place);
        }
    }

    /// A ready table names the view in `slot`: if that is of a texture of the files, the passes of every frame read it, and it stays on the card if any does.
    fn in_passes(&self, slot: u32) {
        if let Some(Keep::File(t)) = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner()).get(&slot) {
            t.named_by_passes();
        }
    }

    /// How many dwords behind a multiple of 16 bytes the bytes of a slot's raw view begin.
    #[inline]
    pub(crate) fn shift(&self, slot: u32) -> u32 {
        u32::from(self.shift_of[slot as usize].load(Acquire))
    }

    /// The word that names the slot itself; `packed`: the program takes a raw view's shift from it.
    #[inline]
    pub(crate) fn slot_word(&self, slot: u32, packed: bool) -> u32 {
        if packed { slot | u32::from(self.shift_of[slot as usize].load(Acquire)) << 28 } else { slot }
    }
    /// The word a table has for the slot: a short address where its constants have one.
    #[inline]
    pub(crate) fn word(&self, slot: u32, packed: bool) -> u32 {
        match self.short_of[slot as usize].load(Relaxed) {
            0 => self.slot_word(slot, packed),
            short => short,
        }
    }
    /// Whether the slot's constants are named by a short address in tables.
    #[inline]
    pub(crate) fn is_short(&self, slot: u32) -> bool {
        self.short_of[slot as usize].load(Relaxed) != 0
    }
    /// The card's address of the first byte the title's view shows (0: it is no view of bytes).
    #[inline]
    pub(crate) fn va(&self, slot: u32) -> u64 {
        self.va_of[slot as usize].load(Relaxed) & ((1 << ADDRESS) - 1)
    }
    /// How many bytes of constants the slot shows (0: none, or that is not known).
    #[inline]
    pub(crate) fn constants_in(&self, slot: u32) -> u32 {
        match (self.va_of[slot as usize].load(Relaxed) >> ADDRESS) as u32 {
            0 => 0,
            size => size + 1,
        }
    }
    /// Where the words of a ready table of the engine's that begins at a persistent record lie in the tables' buffer, in bytes.
    #[inline]
    pub(crate) fn table(first: u32, packed: bool) -> u64 {
        4 * (u64::from(first) + if packed { u64::from(TITLE) } else { 0 })
    }

    /// Writes a buffer view into a slot of either region. `false`: the card has no such view, the slot holds none.
    pub(crate) fn buffer(&self, slot: u32, v: &BufferView) -> bool {
        let Some((mut window, mut at)) = self.space.place_of_any(v.address) else {
            self.why_of("a buffer outside the title's space", || format!("slot {slot}: {v:?}"));
            self.nothing(slot, v.unordered, decode::BUFFER);
            return false;
        };
        let (format, element, raw) = match v.form {
            Form::Raw => (DXGI_FORMAT_R32_TYPELESS, 4, true),
            Form::Typed { format, texel } => (DXGI_FORMAT(format as i32), u64::from(texel), false),
        };
        let mut room = self.space.room(v.address);
        if element == 12
            && at % 12 != 0
            && let Some(other) = self.space.on_twelve(v.address, 12 * u64::from(v.count))
        {
            (window, at, room) = other;
        }
        if at % element != 0 {
            self.counts.between.fetch_add(1, Relaxed);
            self.why(&format!("a view of format {} that begins {} bytes behind a texel of its window", format.0, at % element));
            self.nothing(slot, v.unordered, decode::BUFFER);
            return false;
        }
        if !raw && self.texels[usize::from(v.unordered)] >> format.0 & 1 == 0 {
            self.why_of("a buffer in a format the card does not have for them", || format!("slot {slot}: {v:?}"));
            self.nothing(slot, v.unordered, decode::BUFFER);
            return false;
        }
        let count = u64::from(v.count).min(room / element) as u32;
        for h in [&self.plain, &self.seen] {
            // SAFETY: a view inside a live window, in our own heap.
            unsafe {
                if v.unordered {
                    let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                        Format: format,
                        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_UAV {
                                FirstElement: at / element,
                                NumElements: count,
                                Flags: if raw { D3D12_BUFFER_UAV_FLAG_RAW } else { D3D12_BUFFER_UAV_FLAG_NONE },
                                ..Default::default()
                            },
                        },
                    };
                    self.device.CreateUnorderedAccessView(window, None, Some(&desc), h.at(slot));
                } else {
                    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: format,
                        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_SRV {
                                FirstElement: at / element,
                                NumElements: count,
                                StructureByteStride: 0,
                                Flags: if raw { D3D12_BUFFER_SRV_FLAG_RAW } else { D3D12_BUFFER_SRV_FLAG_NONE },
                            },
                        },
                    };
                    self.device.CreateShaderResourceView(window, Some(&desc), h.at(slot));
                }
            }
        }
        self.says(slot, self.space.va(v.address) + u64::from(v.shift), 0, v.shift, v.stride);
        true
    }

    fn constants(&self, slot: u32, address: u64, size: u32, says: &Says, last: bool) {
        let (mut va, mut short) = (0, 0);
        let mut desc = D3D12_CONSTANT_BUFFER_VIEW_DESC::default();
        // (The engine empties records of its pools with constants of nothing.)
        if address == 0 || size == 0 {
        } else if address % 16 == 0 && self.space.place_of_any(address).is_some() {
            self.stands(slot, address, u64::from(size), says, last);
            va = self.space.va(address);
            short = self.space.short(address, u64::from(size)).map_or(0, short_word);
            if short == 0 && self.space.backed(address, u64::from(size)) {
                match self.copy_constants(slot, address, size) {
                    Some(at) => (va, short) = (self.copies_at.0 + at, short_word(self.copies_at.1 + at)),
                    None => {
                        self.counts.long.fetch_add(1, Relaxed);
                        self.why("constants the programs cannot name");
                    }
                }
            }
            // A card of a PC takes constants from multiples of 256 bytes only. For those between them (in the game's files they begin on 16) the
            // recorder makes copies, where a program wants more than their short address. A program that picks the slot by a number it computes has
            // no table the recorder could look at: for those the slot shows the bytes as they lie, and says so ([`Self::bytes_of_constants`]).
            if va % 256 == 0 {
                desc = D3D12_CONSTANT_BUFFER_VIEW_DESC { BufferLocation: va, SizeInBytes: size.min(65536).next_multiple_of(256) };
            } else {
                self.counts.off.fetch_add(1, Relaxed);
                if !Self::of_ring(slot) && self.bytes_of_constants(slot, address, size) {
                    return self.says(slot, va | u64::from(size.clamp(1, 0x1_0000) - 1) << ADDRESS, short, 0, 1);
                }
            }
        } else {
            self.why_of("constants where none can be", || format!("slot {slot}: {size} bytes at {address:#x}"));
        }
        for h in [&self.plain, &self.seen] {
            // SAFETY: a view inside a live window (or of nothing), in our own heap.
            unsafe { self.device.CreateConstantBufferView(Some(&desc), h.at(slot)) };
        }
        // (Their number goes above the address.)
        self.says(slot, va | u64::from(size.clamp(1, 0x1_0000) - 1) << ADDRESS, short, 0, 0);
    }

    /// Constants that no view of constants can show here, as bytes to read: what the programs take a slot for that has a stride. (The colours to
    /// choose at the barber's and the small pictures in the shops have such: nothing but noughts were read, and one row of a picture was all of it.)
    /// `CLANCY_CONSTANTS_AS_BYTES=0`: they show nothing, as they did.
    fn bytes_of_constants(&self, slot: u32, address: u64, size: u32) -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        if !*ON.get_or_init(|| !std::env::var("CLANCY_CONSTANTS_AS_BYTES").is_ok_and(|v| matches!(v.trim(), "0" | "off"))) {
            return false;
        }
        let Some((window, at)) = self.space.place_of_any(address) else { return false };
        let count = u64::from(size.min(65536)).min(self.space.room(address)) / 4;
        if at % 16 != 0 || count == 0 {
            return false;
        }
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV { FirstElement: at / 4, NumElements: count as u32, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW },
            },
        };
        for h in [&self.plain, &self.seen] {
            // SAFETY: a view inside a live window, in our own heap.
            unsafe { self.device.CreateShaderResourceView(window, Some(&desc), h.at(slot)) };
        }
        true
    }

    /// Copies constants out of the title's own memory, for as long as `slot` shows them: where the copy lies.
    fn copy_constants(&self, slot: u32, address: u64, size: u32) -> Option<u64> {
        let size = size.min(65536);
        let mut c = self.copies.lock().unwrap_or_else(|e| e.into_inner());
        let at = c.place(slot, size, self.frame.load(Relaxed))?;
        // SAFETY: a place of its own for this many bytes; the title's bytes are there, as their record says.
        unsafe {
            if !self.space.read(address, (c.memory.cpu + at as usize) as *mut u8, u64::from(size)) {
                return None;
            }
            if c.look.len() < LOOKS && self.space.pointer(address) == Some(address as *mut u8) {
                c.look.push((address, size, sum(address, size)));
            }
        }
        self.counts.copied.fetch_add(1, Relaxed);
        self.counts.copied_bytes.fetch_add(u64::from(size), Relaxed);
        Some(at)
    }

    /// Shows constants of ours in a slot of the ring.
    pub(crate) fn copied(&self, slot: u32, va: u64, size: u32) {
        let desc = D3D12_CONSTANT_BUFFER_VIEW_DESC { BufferLocation: va, SizeInBytes: size.min(65536).next_multiple_of(256) };
        // SAFETY: a view of a buffer of ours that stays, in our own heap.
        unsafe { self.device.CreateConstantBufferView(Some(&desc), self.seen.at(slot)) };
    }

    /// Sees to it that memory stands behind bytes a slot shows: the title's own where nobody says that a buffer lies there.
    fn stands(&self, slot: u32, address: u64, len: u64, says: &Says, last: bool) {
        let ring = Self::of_ring(slot);
        if last && !ring && !self.space.backed(address, len) && pieces::around(address as usize).is_none() {
            // Not streamed memory: whoever puts a buffer there says so, if late, and the view shows its place already. (To be shown now, the page would
            // have to be opened by its address, while others write into it. See [`pieces`].)
            self.why_of("a view of streamed memory nobody has said anything about yet", || format!("slot {slot}: {len} bytes at {address:#x}"));
            return;
        }
        if !self.space.backed(address, len) && (ring || last) {
            // (What a draw names has no buffer, or nobody will say so any more.)
            let wants = if ring { Wants::Always("a draw's view") } else { Wants::Perhaps };
            if let Err(why) = self.space.show(address, len, wants) {
                self.why(&format!("memory that cannot be shown: {}", why.split(" at ").next().unwrap_or(&why)));
                return;
            }
        }
        if self.space.backed(address, len) {
            if !ring && self.space.may_go(address) {
                /// When there are so many, those that were written over since go.
                const MANY: usize = 1024;
                let mut loose = self.loose.lock().unwrap_or_else(|e| e.into_inner());
                if loose.len() >= MANY && loose.len().is_power_of_two() {
                    loose.retain(|(_, slot, turn, _)| self.turns[*slot as usize].load(Relaxed) == *turn);
                }
                loose.push(([address, len], slot, self.turns[slot as usize].load(Relaxed), says.clone()));
            }
        } else if !ring && !last {
            // (The engine writes a buffer's views before it says that it made it.)
            let turn = self.turns[slot as usize].load(Relaxed);
            self.bare.lock().unwrap_or_else(|e| e.into_inner()).push((Instant::now(), slot, turn, says.clone()));
            self.any_bare.store(true, Relaxed);
        }
    }

    fn texture(&self, slot: u32, resource: &ID3D12Resource, words: Option<&[u32; 10]>, unordered: bool) {
        for h in [&self.plain, &self.seen] {
            // SAFETY: a view of a live texture (the slot keeps it), in our own heap.
            unsafe {
                if unordered {
                    let d = words.map(as_desc::<D3D12_UNORDERED_ACCESS_VIEW_DESC, 10>);
                    self.device.CreateUnorderedAccessView(resource, None, d.as_ref().map(std::ptr::from_ref), h.at(slot));
                } else {
                    let d = words.map(as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>);
                    self.device.CreateShaderResourceView(resource, d.as_ref().map(std::ptr::from_ref), h.at(slot));
                }
            }
        }
        self.says(slot, 0, 0, 0, 0);
    }

    /// Writes the title's sampler into its slot.
    fn sampler(&self, slot: u32, words: &[u32; 13]) {
        if slot < SAMPLER_SLOTS {
            // SAFETY: a sampler in our own heap.
            unsafe { self.device.CreateSampler(&as_desc::<D3D12_SAMPLER_DESC, 13>(words), self.samplers.at(slot)) };
        }
    }

    /// The slot shows something else from now on: what it showed goes when no list reads it. Its turn.
    fn turn(&self, slot: u32, keep: Option<Keep>) -> u32 {
        // (A draw's view is gone before any texture it can show.)
        if Self::of_ring(slot) {
            return 0;
        }
        let mut shard = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
        let turn = self.turns.get(slot as usize).map_or(0, |t| t.fetch_add(1, Relaxed) + 1);
        if let Some(w) = self.waits.get(slot as usize) {
            w.store(0, Release);
        }
        let before = match keep {
            Some(k) => shard.insert(slot, k),
            None => shard.remove(&slot),
        };
        drop(shard);
        if let Some(k) = before {
            self.old.lock().unwrap_or_else(|e| e.into_inner()).push_back((self.frame.load(Relaxed), k));
        }
        turn
    }

    /// What the record at `record` says; `None`: nothing (one that was never written).
    ///
    /// # Safety
    /// `record` is a view record of the engine's, readable for 32 bytes, that nobody writes meanwhile.
    pub(crate) unsafe fn read(&self, record: u64) -> Option<Says> {
        // SAFETY: the caller's.
        records::read(&self.shapes, &unsafe { get::<Words>(record as usize) })
    }

    /// The address and size of the constants the record at `record` is of, if it is of constants.
    ///
    /// # Safety
    /// As [`Self::read`].
    #[inline]
    pub(crate) unsafe fn constants_at(record: u64) -> Option<(u64, u32)> {
        // SAFETY: the caller's.
        records::constants_of(&unsafe { get::<Words>(record as usize) })
    }

    /// The engine put a record into one of its ready tables: at `record`, which is its persistent place `place`.
    ///
    /// # Safety
    /// As [`Self::read`].
    pub(crate) unsafe fn entry(&self, place: u32, record: u64) {
        self.counts.entries.fetch_add(1, Relaxed);
        // SAFETY: the caller's.
        let w = unsafe { get::<Words>(record as usize) };
        if place < TITLE
            && let Some(lender) = records::origin(&w)
        {
            let making = self.places.making(place);
            if let Some(anew) = self.places.borrow(place, lender, records::sum(&w)) {
                self.counts.same.fetch_add(1, Relaxed);
                if anew {
                    self.in_passes(lender);
                    self.tell(place);
                    // (As long as nobody else makes the place a view: that one's texture would be let go here. Its own slot stays as it is until
                    // then, for lists that read it still: what it showed is kept for them.)
                    self.lets_go(place);
                    drop(making);
                    // (It shows nothing new any more: neither to those that borrowed that.)
                    // SAFETY: the caller's.
                    unsafe { self.give_views(place, 0, record) };
                }
                return;
            }
        }
        // SAFETY: the caller's.
        unsafe { self.record(place, record) };
    }

    /// `place` borrows another's slot from now on. Programs may find its own by the number all the same: so it is emptied when no list reads it
    /// ([`Self::vacate`]), or it would show a texture whose memory is somebody else's by then. (Whoever calls this has [`Places::making`] of it.)
    fn lets_go(&self, place: u32) {
        let shown = self.keeps[place as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner()).get(&place).map(|k| match k {
            Keep::Ours(_, uav) => *uav,
            Keep::File(_) => None,
        });
        let turn = self.turn(place, None);
        let mut vacant = self.vacant.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(uav) = shown {
            vacant.insert(place, (self.frame.load(Relaxed), turn, uav));
        } else if let Some((_, was, _)) = vacant.get_mut(&place) {
            if *was == turn.wrapping_sub(1) {
                // (From one lender to the next: no list was given its own since the first of them.)
                *was = turn;
            } else {
                vacant.remove(&place);
            }
        }
    }

    /// The own slots of places that have borrowed another's for [`FRAMES`] show nothing from now on, before what they showed goes.
    fn vacate(&self, now: u64) {
        let mut done = Vec::new();
        self.vacant.lock().unwrap_or_else(|e| e.into_inner()).retain(|&place, &mut (since, turn, uav)| {
            let is = since + FRAMES <= now;
            if is {
                done.push((place, turn, uav));
            }
            !is
        });
        for (place, turn, uav) in done {
            let _making = self.places.making(place);
            // (Written in between: it shows something else.)
            if self.turns.get(place as usize).is_some_and(|t| t.load(Relaxed) == turn) {
                self.clear_slot(place, uav);
                self.counts.vacated.fetch_add(1, Relaxed);
            }
        }
    }

    /// The engine wrote its persistent record `place`, at `record`.
    ///
    /// # Safety
    /// As [`Self::read`].
    pub(crate) unsafe fn record(&self, place: u32, record: u64) {
        self.counts.records.fetch_add(1, Relaxed);
        self.counts.highest.fetch_max(u64::from(place), Relaxed);
        if place >= TITLE {
            self.counts.beyond.fetch_add(1, Relaxed);
            return;
        }
        // SAFETY: the caller's.
        unsafe {
            self.give_views(place, records::sum(&get::<Words>(record as usize)), record);
            self.own_view(place, record);
        }
    }

    /// The own view of `place`, at `record`, is made from words with this sum from now on: places that hold others and borrowed it get their own.
    ///
    /// # Safety
    /// As [`Self::read`], for every record of the heap.
    unsafe fn give_views(&self, place: u32, sum: u64, record: u64) {
        for borrower in self.places.written(place, sum) {
            self.counts.given.fetch_add(1, Relaxed);
            // SAFETY: the caller's. (If the engine writes it just now, it says so afterwards, and the view is made again.)
            unsafe { self.own_view(borrower, record - 32 * u64::from(place) + 32 * u64::from(borrower)) };
        }
    }

    /// The engine gave back `place`, with its record at `record`, and no list reads it any more: what it showed is kept alive for it no longer.
    ///
    /// # Safety
    /// As [`Self::read`], for every record of the heap.
    pub(crate) unsafe fn given_back(&self, place: u32, record: u64) {
        // (Most show buffers, or a file's texture that is gone already.)
        let uav = match self.keeps[place as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner()).get(&place) {
            None => return,
            Some(Keep::Ours(t, uav)) => {
                if Arc::strong_count(t) == 1 {
                    self.counts.ended.fetch_add(1, Relaxed);
                    self.counts.ended_bytes.fetch_add(t.bytes, Relaxed);
                }
                *uav
            }
            Some(Keep::File(_)) => None,
        };
        // (A ready table with a copy of the record goes on showing what that says.)
        // SAFETY: the caller's.
        unsafe { self.give_views(place, 0, record) };
        let _making = self.places.making(place);
        self.turn(place, None);
        self.clear_slot(place, uav);
    }

    /// These textures of ours (by their numbers) go now: what still shows one, a place whose record speaks of an object that is gone, shows nothing.
    /// (No list is begun that the card is not through with, and none begins until this returns.)
    pub(crate) fn let_go_of(&self, these: &HashSet<u32>) {
        // Copies of views that were made for a draw may show them too.
        self.went.fetch_add(1, Relaxed);
        let is = |k: &Keep| matches!(k, Keep::Ours(t, _) if these.contains(&t.id));
        let shard = |slot: u32| self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
        let slots: Vec<u32> = (0..SHARDS as u32).flat_map(|n| shard(n).iter().filter(|(_, k)| is(k)).map(|(&slot, _)| slot).collect::<Vec<_>>()).collect();
        for slot in slots {
            let _making = self.places.making(slot);
            // (Somebody may have written another view there meanwhile.)
            let uav = match shard(slot).get(&slot) {
                Some(k @ Keep::Ours(_, uav)) if is(k) => Some(*uav),
                _ => None,
            };
            if let Some(uav) = uav {
                self.turn(slot, None);
                self.clear_slot(slot, uav);
            }
        }
        let gone: VecDeque<_> = {
            let mut old = self.old.lock().unwrap_or_else(|e| e.into_inner());
            let (gone, others) = old.drain(..).partition(|(_, k)| is(k));
            *old = others;
            gone
        };
        // (Released outside the lock.)
        drop(gone);
    }

    /// Writes the view the record of `place` speaks of, at `record`, into the place's own slot.
    ///
    /// # Safety
    /// As [`Self::read`].
    unsafe fn own_view(&self, place: u32, record: u64) {
        {
            let _making = self.places.making(place);
            self.places.own(place);
            // SAFETY: the caller's.
            match unsafe { self.read(record) } {
                Some(r) => self.describe(place, &r),
                None => {
                    self.turn(place, None);
                    // SAFETY: the caller's.
                    unsafe { self.nothing_of(place, record) };
                }
            }
        }
        self.tell_borrowers(place);
    }

    /// Writes what `r` describes into the slot (a file texture later).
    pub(crate) fn describe(&self, slot: u32, r: &Says) {
        self.describe_with(slot, r, false);
    }

    fn describe_with(&self, slot: u32, r: &Says, last: bool) {
        match r {
            Says::Constant { address, size } => {
                self.counts.constants.fetch_add(1, Relaxed);
                self.turn(slot, None);
                self.constants(slot, self.space.title_address(*address), *size, r, last);
            }
            Says::Shader { resource, desc } | Says::Unordered { resource, desc } => {
                let unordered = matches!(r, Says::Unordered { .. });
                match resource.what() {
                    Some(What::Buffer { address, bytes }) => {
                        self.turn(slot, None);
                        // (No description: the whole buffer, raw.)
                        let words = desc.unwrap_or_else(|| whole_buffer(bytes, unordered));
                        self.described_buffer(slot, &words, unordered, address, r, last);
                    }
                    Some(What::Texture { desc: shape, .. }) if Shape::of(&shape).drawn() || unordered => {
                        self.own(slot, resource.object, &shape, desc.as_ref(), unordered);
                    }
                    Some(What::Texture { desc: shape, address }) => {
                        // (Said first: whoever makes the texture ours looks for it after that.)
                        self.note(slot, resource.object as u64, r);
                        if self.textures.get(resource.object).is_some() {
                            self.own(slot, resource.object, &shape, desc.as_ref(), false);
                        } else if files::is_handle(address) {
                            self.streamed(slot, address, desc.as_ref());
                        } else {
                            self.in_memory(slot, address, &shape, desc.as_ref());
                        }
                    }
                    None => {
                        self.turn(slot, None);
                        // (Without an object it is one of the engine's views of nothing.)
                        if resource.object != 0 {
                            self.why_of("a view of an object that is gone", || format!("slot {slot}: {:#x} as {desc:?}", resource.object));
                        }
                        self.nothing_as(slot, unordered, desc.map_or(4, |d| d[1]), desc.map(|d| d[0]));
                    }
                }
            }
            Says::Placed { unordered, resource, desc } => {
                let address = self.space.title_address(u64::from(desc[10]) | u64::from(desc[11]) << 32);
                let words: [u32; 10] = desc[..10].try_into().expect("ten");
                if resource[0] == D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 {
                    self.turn(slot, None);
                    self.described_buffer(slot, &words, *unordered, address, r, last);
                } else if let Some(object) = self.textures.target_at(address)
                    && let Some(What::Texture { desc: shape, .. }) = resources::what(object)
                {
                    self.own(slot, object, &shape, Some(&words), *unordered);
                } else if *unordered {
                    self.turn(slot, None);
                    self.why("a texture shaders write in memory without an object");
                    self.nothing_as(slot, true, words[1], Some(words[0]));
                } else if address == 0 {
                    self.turn(slot, None);
                    self.counts.empty.fetch_add(1, Relaxed);
                    self.null(slot, words[1].clamp(2, 10));
                } else {
                    self.note(slot, address, r);
                    match self.textures.copied_at(address).map(|o| (o, resources::what(o))) {
                        Some((object, Some(What::Texture { desc: shape, .. }))) => self.own(slot, object, &shape, Some(&words), false),
                        _ if files::is_handle(address) => self.streamed(slot, address, Some(&words)),
                        _ => self.in_memory(slot, address, resource, Some(&words)),
                    }
                }
            }
        }
    }

    /// The slot's next turn shows `what`, a texture of the files' kind.
    fn note(&self, slot: u32, what: u64, says: &Says) {
        if !Self::of_ring(slot) {
            let turn = self.turns[slot as usize].load(Relaxed) + 1;
            let shown = Shown { what, says: says.clone(), turn };
            self.shows[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner()).insert(slot, shown);
        }
    }

    /// A texture of the files' kind is ours from now on: the slots that show it are written anew. How many there were.
    pub(crate) fn became_ours(&self, object: usize, address: u64) -> usize {
        let mut n = 0;
        for shard in &self.shows {
            let slots: Vec<(u32, u32, Says)> = {
                let mut shard = shard.lock().unwrap_or_else(|e| e.into_inner());
                // (Slots that show something else by now are forgotten on the way.)
                shard.retain(|&slot, s| s.turn.wrapping_sub(self.turns[slot as usize].load(Relaxed)) < 1 << 31);
                shard.iter().filter(|(_, s)| s.what != 0 && (s.what == object as u64 || s.what == address)).map(|(&slot, s)| (slot, s.turn, s.says.clone())).collect()
            };
            for (slot, turn, r) in &slots {
                {
                    let _making = self.places.making(*slot);
                    // (The engine may have written another view into it since: that one stays.)
                    if !self.there(*slot, *turn) {
                        continue;
                    }
                    self.describe(*slot, r);
                    n += 1;
                }
                self.tell_borrowers(*slot);
            }
        }
        n
    }

    /// Something is done with the texture of an object for the first time (or after waking from RAM): the slots that were to show it do from now on.
    pub(crate) fn born(&self, object: usize) {
        self.no_stand_in(object);
        let Some(all) = self.unborn().remove(&object) else { return };
        for v in all {
            {
                let _making = self.places.making(v.slot);
                if self.turns[v.slot as usize].load(Relaxed) != v.turn {
                    continue;
                }
                self.own(v.slot, object, &v.shape, v.words.as_ref(), v.unordered);
            }
            self.tell_borrowers(v.slot);
        }
    }

    fn unborn(&self) -> MutexGuard<'_, Map<usize, Vec<Unborn>>> {
        self.unborn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn seen_in(&self) -> MutexGuard<'_, Map<usize, Vec<Unborn>>> {
        self.seen_in.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn empty_ones(&self) -> MutexGuard<'_, Map<usize, Arc<Tex>>> {
        self.empty.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stand-in texture in system RAM for an evicted render target, for read-only copies out of it.
    pub(crate) fn stand_in_for(&self, object: usize) -> Option<Arc<Tex>> {
        self.empty_ones().get(&object).cloned()
    }

    /// Retires the system-RAM stand-in for `object` once the real texture wakes up or is released.
    fn no_stand_in(&self, object: usize) {
        let stood = self.empty_ones().remove(&object);
        if let Some(t) = stood {
            self.past(Keep::Ours(t, None));
        }
    }

    /// Redirects all persistent SRV slots for `object` to `stand_in` in system RAM before the VRAM texture is evicted.
    pub(crate) fn rests(&self, object: usize, stand_in: Arc<Tex>) {
        self.empty_ones().insert(object, stand_in);
        let all = self.seen_in().remove(&object).unwrap_or_default();
        for v in all {
            {
                let _making = self.places.making(v.slot);
                if self.turns[v.slot as usize].load(Relaxed) != v.turn {
                    continue;
                }
                self.own(v.slot, object, &v.shape, v.words.as_ref(), v.unordered);
            }
            self.tell_borrowers(v.slot);
        }
        self.went.fetch_add(1, Relaxed);
    }

    /// The engine wrote a view for one draw at `record`: into `slot` of the ring. `false`: the slot shows nothing.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn transient(&self, slot: u32, record: u64) -> bool {
        self.counts.transient.fetch_add(1, Relaxed);
        // SAFETY: the caller's.
        match unsafe { self.read(record) } {
            Some(r) => {
                self.describe(slot, &r);
                true
            }
            None => {
                // SAFETY: the caller's.
                unsafe { self.nothing_of(slot, record) };
                false
            }
        }
    }

    /// The engine's own record for no constants is kept there from now on.
    pub(crate) fn no_constants_at(&self, place: usize) {
        let _ = self.no_constants.set(place);
    }

    /// The slot shows nothing, as the record says, which is none of ours: constants of nothing if it is a copy of the engine's for those (a program
    /// that takes a view of no texture for constants reads whatever the card makes of it), else no texture.
    ///
    /// # Safety
    /// As [`Self::record`].
    unsafe fn nothing_of(&self, slot: u32, record: u64) {
        // SAFETY: a variable of the engine's, and the record it names once it has made it.
        let none = record != 0
            && self.no_constants.get().is_some_and(|&at| unsafe {
                let own = get::<u64>(at) as usize;
                own != 0 && get::<[u32; 3]>(own) == get::<[u32; 3]>(record as usize)
            });
        if none {
            self.constants(slot, 0, 0, &Says::Constant { address: 0, size: 0 }, false);
        } else {
            self.null(slot, 4);
        }
    }

    /// The bytes a view made for one draw shows, if it is one of raw bytes for shaders to read: their address and number.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn raw_bytes(&self, record: u64) -> Option<(u64, u64)> {
        // SAFETY: the caller's.
        let (words, memory) = match unsafe { self.read(record) }? {
            Says::Shader { resource, desc } => match resource.what()? {
                What::Buffer { address, bytes } => (desc.unwrap_or_else(|| whole_buffer(bytes, false)), address),
                What::Texture { .. } => return None,
            },
            Says::Placed { unordered: false, resource, desc } if resource[0] == D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 => {
                (desc[..10].try_into().expect("ten"), u64::from(desc[10]) | u64::from(desc[11]) << 32)
            }
            _ => return None,
        };
        let v = decode::buffer(&words, false, self.space.title_address(memory)).ok()?;
        (v.form == Form::Raw).then(|| (v.address + u64::from(v.shift), v.bytes() - u64::from(v.shift)))
    }

    /// What a record at `record` is, for a draw's own buffer view to be decoded once for both its short address and its
    /// descriptor.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn raw_view(&self, record: u64) -> RawView {
        // SAFETY: the caller's.
        let words = unsafe { get::<Words>(record as usize) };
        self.raw_view_of(&words)
    }

    /// The same from the record's words, read once.
    pub(crate) fn raw_view_of(&self, record: &Words) -> RawView {
        let Some(says) = records::read(&self.shapes, record) else { return RawView::None };
        let (words, memory, unordered) = match says {
            Says::Shader { resource, desc } => match resource.what() {
                Some(What::Buffer { address, bytes }) => (desc.unwrap_or_else(|| whole_buffer(bytes, false)), address, false),
                _ => return RawView::None,
            },
            Says::Unordered { resource, desc } => match resource.what() {
                Some(What::Buffer { address, bytes }) => (desc.unwrap_or_else(|| whole_buffer(bytes, true)), address, true),
                _ => return RawView::None,
            },
            Says::Placed { unordered, resource, desc } if resource[0] == D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 => {
                let address = self.space.title_address(u64::from(desc[10]) | u64::from(desc[11]) << 32);
                (desc[..10].try_into().expect("ten"), address, unordered)
            }
            _ => return RawView::None,
        };
        // (The old path translated Shader memory once more in `raw_bytes`: leave those to it.)
        if self.space.title_address(memory) != memory {
            return RawView::Other;
        }
        match decode::buffer(&words, unordered, memory) {
            Ok(v) => RawView::Buffer(v),
            Err(_) => RawView::None,
        }
    }

    /// Writes a decoded buffer view into a slot of the ring with the backing check a transient view needs.
    pub(crate) fn buffer_ring(&self, slot: u32, v: &BufferView) {
        self.counts.buffers.fetch_add(1, Relaxed);
        let len = v.own_bytes();
        if !self.space.backed(v.address, len) {
            if let Err(why) = self.space.show(v.address, len, Wants::Always("a draw's view")) {
                self.why(&format!("memory that cannot be shown: {}", why.split(" at ").next().unwrap_or(&why)));
            }
        }
        self.buffer(slot, v);
    }

    /// The bytes a view shows, whatever its kind and format: their address and number. None of a texture.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn bytes_shown(&self, record: u64) -> Option<(u64, u64)> {
        // SAFETY: the caller's.
        let (words, memory, unordered) = match unsafe { self.read(record) }? {
            Says::Constant { address, size } => return Some((self.space.title_address(address), size.into())),
            Says::Shader { resource, desc } => (desc, resource, false),
            Says::Unordered { resource, desc } => (desc, resource, true),
            Says::Placed { unordered, resource, desc } if resource[0] == D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 => {
                let memory = self.space.title_address(u64::from(desc[10]) | u64::from(desc[11]) << 32);
                let v = decode::buffer(&desc[..10].try_into().expect("ten"), unordered, memory).ok()?;
                return Some((v.address, v.own_bytes()));
            }
            _ => return None,
        };
        let What::Buffer { address, bytes } = memory.what()? else { return None };
        let v = decode::buffer(&words.unwrap_or_else(|| whole_buffer(bytes, unordered)), unordered, self.space.title_address(address)).ok()?;
        Some((v.address, v.own_bytes()))
    }

    /// The texture a slot's view really shows, for people. (A slot of the ring does not say.)
    pub(crate) fn shown(&self, slot: u32) -> Option<String> {
        if Self::of_ring(slot) {
            return None;
        }
        let shard = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
        shard.get(&slot).map(|k| match k {
            Keep::Ours(t, _) => format!("tex{}", t.id),
            Keep::File(t) => super::listing::file(t),
        })
    }

    /// The view at `record` as a program that moves 16-bit halves of it is shown it: a buffer view in a 16-bit float or signed format in
    /// the unsigned one of the same layout, in `slot` of the ring. `false`: it is no such view, its own slot serves.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn twin(&self, slot: u32, record: u64) -> bool {
        // SAFETY: the caller's.
        let Some(mut r) = (unsafe { self.read(record) }) else { return false };
        let words = match &mut r {
            Says::Shader { desc: Some(d), .. } | Says::Unordered { desc: Some(d), .. } => &mut d[..],
            Says::Placed { desc, .. } => &mut desc[..],
            _ => return false,
        };
        let Some(unsigned) = unsigned_twin(words[0]).filter(|_| words[1] == decode::BUFFER) else { return false };
        words[0] = unsigned;
        self.describe(slot, &r);
        true
    }

    /// Whether the slot is one of the ring's.
    #[inline]
    fn of_ring(slot: u32) -> bool {
        slot >= TITLE
    }

    /// Changes whenever textures went from under the views.
    pub(crate) fn went(&self) -> u64 {
        self.went.load(Relaxed)
    }

    /// The number of the frame.
    pub(crate) fn now(&self) -> u64 {
        self.frame.load(Relaxed)
    }

    /// Buffer views whose memory nobody has said anything about since they were written show the title's own memory from now on.
    pub(crate) fn settle(&self) {
        if !self.any_bare.swap(false, Relaxed) {
            return;
        }
        let bare = {
            let mut bare = self.bare.lock().unwrap_or_else(|e| e.into_inner());
            // (The buffer of the newest ones may be about to be announced.)
            let (old, new): (Vec<_>, Vec<_>) = bare.drain(..).partition(|b| b.0.elapsed() >= ANNOUNCED);
            if !new.is_empty() {
                self.any_bare.store(true, Relaxed);
            }
            *bare = new;
            old
        };
        for (_, slot, turn, says) in bare {
            {
                let _making = self.places.making(slot);
                if self.turns[slot as usize].load(Relaxed) != turn {
                    continue;
                }
                self.counts.loose.fetch_add(1, Relaxed);
                self.describe_with(slot, &says, true);
            }
            self.tell_borrowers(slot);
        }
    }

    /// A buffer has got memory of the card's where the title's own was shown ([`Space::hold`]): its views, which were written before the engine said
    /// that it made it, are written again.
    pub(crate) fn moved(&self, address: u64, len: u64) {
        let of: Vec<_> = {
            let mut loose = self.loose.lock().unwrap_or_else(|e| e.into_inner());
            loose.extract_if(.., |([at, bytes], ..)| *at < address + len && address < *at + (*bytes).max(1)).collect()
        };
        for (_, slot, turn, says) in of {
            {
                let _making = self.places.making(slot);
                if self.turns[slot as usize].load(Relaxed) != turn {
                    continue;
                }
                self.counts.moved.fetch_add(1, Relaxed);
                self.describe_with(slot, &says, false);
            }
            self.tell_borrowers(slot);
        }
    }

    fn described_buffer(&self, slot: u32, words: &[u32; 10], unordered: bool, memory: u64, says: &Says, last: bool) {
        self.counts.buffers.fetch_add(1, Relaxed);
        match decode::buffer(words, unordered, memory) {
            Ok(v) => {
                self.stands(slot, v.address, v.own_bytes(), says, last);
                self.buffer(slot, &v);
            }
            Err(why) => {
                if why != Why::Empty {
                    self.why(&format!("a buffer view: {why:?}, format {}", words[0]));
                }
                self.nothing(slot, unordered, decode::BUFFER);
            }
        }
    }

    /// A view of a texture the game draws into.
    pub(super) fn own(&self, slot: u32, object: usize, shape: &[u32; 14], words: Option<&[u32; 10]>, unordered: bool) {
        self.counts.ours.fetch_add(1, Relaxed);
        let mut tex = self.textures.fitting(object, shape);
        if tex.is_none() {
            // (Nothing was done with it yet; or it sleeps in system RAM, and SRVs read the stand-in.)
            let empty = self
                .empty_ones()
                .get(&object)
                .filter(|t| !unordered && t.fits(&Shape::of(shape)) && t.view(words, false).is_some())
                .cloned();
            let nothing = || match &empty {
                Some(t) => {
                    if let Some((w, part)) = t.view(words, false) {
                        self.texture(slot, t.viewed(false, part.plane), Some(&w), false);
                    }
                }
                None => self.nothing_as(slot, unordered, words.map_or(4, |w| w[1].clamp(2, 10)), words.map(|w| w[0])),
            };
            if !Self::of_ring(slot) {
                let turn = self.turn(slot, empty.clone().map(|t| Keep::Ours(t, None)));
                nothing();
                let mut unborn = self.unborn();
                // (Whoever makes it now puts it into the books first and looks here after that.)
                tex = self.textures.fitting(object, shape);
                if tex.is_none() {
                    let its = unborn.entry(object).or_default();
                    if its.len() > 64 {
                        its.retain(|v| self.turns[v.slot as usize].load(Relaxed) == v.turn);
                    }
                    its.push(Unborn { slot, turn, shape: *shape, words: words.copied(), unordered });
                    return;
                }
            } else if unordered {
                // (The draw this view is for writes it.)
                tex = self.textures.of(object, shape);
            } else {
                if let Some(t) = &empty {
                    if let Some((w, part)) = t.view(words, false) {
                        self.texture(slot, t.viewed(false, part.plane), Some(&w), false);
                        self.past(Keep::Ours(t.clone(), None));
                        return;
                    }
                }
                return nothing();
            }
        }
        match tex.as_ref().and_then(|t| t.view(words, unordered)) {
            Some((view_words, part)) => {
                let tex = tex.expect("it has a view");
                let turn = self.turn(slot, Some(Keep::Ours(tex.clone(), unordered.then_some((view_words[1], view_words[0])))));
                if !Self::of_ring(slot) {
                    let mut seen = self.seen_in();
                    let its = seen.entry(object).or_default();
                    if its.len() > 64 {
                        its.retain(|v| self.turns[v.slot as usize].load(Relaxed) == v.turn);
                    }
                    its.push(Unborn { slot, turn, shape: *shape, words: words.copied(), unordered });
                }
                self.texture(slot, tex.viewed(unordered, part.plane), Some(&view_words), unordered);
            }
            None => {
                self.turn(slot, None);
                self.why(&format!(
                    "a view the texture does not have: unordered {unordered}, words {:?} of {:?}",
                    words.map(|w| &w[..6]),
                    tex.map(|t| (t.title, t.format))
                ));
                self.nothing_as(slot, unordered, words.map_or(4, |w| w[1].clamp(2, 10)), words.map(|w| w[0]));
            }
        }
    }

    /// A view of a texture the title streams or loads, by its handle: what there is of it now, and what comes. (Whoever writes a persistent slot has
    /// [`Places::making`] of it, and whoever brings a texture waits for that.)
    fn streamed(&self, slot: u32, handle: u64, words: Option<&[u32; 10]>) {
        self.counts.files.fetch_add(1, Relaxed);
        let no_view = || self.why_of("a view the file's texture does not have", || format!("slot {slot}: {words:?} of {handle:#x}"));
        if Self::of_ring(slot) {
            match self.files.now(handle, words, BRING) {
                Some(t) => {
                    self.texture(slot, t.resource(), Some(&t.words), false);
                    self.past(Keep::File(t));
                }
                None => {
                    no_view();
                    self.null(slot, words.map_or(4, |w| w[1].clamp(2, 10)));
                }
            }
            return;
        }
        let turn = self.turns[slot as usize].fetch_add(1, Relaxed) + 1;
        // (What came is counted anew: another texture, as a rule.)
        self.waits[slot as usize].fetch_and(COMING | WORTH, Release);
        let now = self.files.view(handle, slot, turn, words);
        if matches!(now, Seen::Here { what: None, .. }) {
            no_view();
        }
        self.see(slot, now);
    }

    /// The slot shows what there is of its texture just now, or waits for it.
    fn see(&self, slot: u32, now: Seen) {
        match now {
            Seen::Here { what, coming } => self.show(slot, what, coming),
            // (Until then it shows what it did: as a rule the same texture with fewer levels.)
            Seen::Coming => self.waits_for(slot, true),
            Seen::Nothing => self.show(slot, None, false),
        }
    }

    /// Something came to the slot: whether it waits for more.
    fn waits_for(&self, slot: u32, coming: bool) {
        let waits = &self.waits[slot as usize];
        let w = waits.load(Relaxed);
        let came = (w / CAME + 1) % COUNTED * CAME;
        let often = if came == 0 && w & WRITTEN != 0 { OFTEN } else { w & OFTEN };
        waits.store(came | often | if coming { COMING | WORTH | w & WRITTEN } else { 0 }, Release);
    }

    /// A view of a texture the title fills itself, in memory of its own.
    fn in_memory(&self, slot: u32, address: u64, shape: &[u32; 14], words: Option<&[u32; 10]>) {
        match self.files.plain(address, shape) {
            Some(handle) => self.streamed(slot, handle, words),
            None => {
                self.turn(slot, None);
                self.why_of("a texture in the title's memory that nobody can lay out", || format!("slot {slot}: {address:#x}, {shape:x?}"));
                self.null(slot, words.map_or(4, |w| w[1].clamp(2, 10)));
            }
        }
    }

    /// A slot shows this texture of the files from now on (`None`: nothing). `coming`: one it waits for is on its way.
    fn show(&self, slot: u32, what: Option<FileTexture>, coming: bool) {
        match &what {
            Some(t) => self.texture(slot, t.resource(), Some(&t.words), false),
            None => self.null(slot, 4),
        }
        let before = {
            let mut shard = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
            match what {
                Some(t) => shard.insert(slot, Keep::File(t)),
                None => shard.remove(&slot),
            }
        };
        self.waits_for(slot, coming);
        if let Some(k) = before {
            self.past(k);
        }
    }

    /// Whether the slot waits for a texture of the files that is worth waiting for ([`Self::bring`]).
    #[inline]
    pub(crate) fn is_coming(&self, slot: u32) -> bool {
        self.waits.get(slot as usize).is_some_and(|w| w.load(Acquire) & WORTH != 0)
    }

    /// The view in `slot` is about to be read by work the engine may do only once: it copies a tile of a map out of a texture it has just loaded, and
    /// lets go of that one. (On the console the bytes are there by then; here they go to the card first.) So a texture whose bytes are on their way
    /// is waited for, up to [`BRING`] and by one alone; one that is not there at all is not. One the title keeps writing is no such work: it is waited
    /// for no longer than [`BRING_AGAIN`].
    pub(crate) fn bring(&self, slot: u32) {
        let began = Instant::now();
        let waits = &self.waits[slot as usize];
        let now = waits.load(Acquire);
        let (first, limit) = (now / CAME, if now & OFTEN != 0 { BRING_AGAIN } else { BRING });
        // (One the title writes itself may be written faster than it is brought. The next to come may have been read before the last write, the one
        // behind it was not: nobody waits for a third.)
        let there = |w: u8| w & COMING == 0 || w & WRITTEN != 0 && (w / CAME + COUNTED - first) % COUNTED >= 2;
        let came = self.files.wait(limit, &For::Slot(slot), || there(waits.load(Acquire)));
        let took = began.elapsed().as_micros() as u64;
        let c = &self.counts;
        let n = if came { &c.brought } else { &c.without }.fetch_add(1, Relaxed);
        c.bringing.fetch_add(took, Relaxed);
        c.bringing_most.fetch_max(took, Relaxed);
        slow::spent(On::Textures, began.elapsed());
        if !came {
            let w = waits.fetch_and(!WORTH, Release);
            if n < 12 {
                tracing::info!("PC renderer: slot {slot} ({w:#x}) was waited for in vain: {}", self.files.said_of(slot));
            }
        }
    }

    /// The engine wrote sampler `slot`.
    ///
    /// # Safety
    /// `record` is a sampler record of the engine's heap, readable for 16 bytes.
    pub(crate) unsafe fn sampler_record(&self, slot: u32, record: u64) {
        self.counts.samplers.fetch_add(1, Relaxed);
        // SAFETY: the caller's.
        match self.described.read(&unsafe { get::<samplers::Record>(record as usize) }) {
            Some(words) if slot < SAMPLERS => self.sampler(slot, words),
            _ => self.why("a sampler record that is none"),
        }
    }

    /// Copies views into a row of the ring that programs see.
    #[inline]
    pub(crate) fn copy(&self, to: u32, from: u32, count: u32) {
        // SAFETY: slots of our own heaps, the source the plain one. (A call for each view of a run is as fast as one for them all: `how_long_runs_of_views_take`.)
        unsafe { self.device.CopyDescriptorsSimple(count, self.seen.at(to), self.plain.at(from), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
    }

    /// Copies the views at `from` into a run of the ring beginning at `to`, batching fragmented source ranges.
    pub(crate) fn copy_run(&self, to: u32, from: &[u32]) {
        if from.is_empty() {
            return;
        }
        if from.len() == 1 || from.windows(2).all(|w| w[1] == w[0] + 1) {
            self.copy(to, from[0], from.len() as u32);
            return;
        }
        let mut at = 0;
        while at < from.len() {
            let mut dst = [D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 0 }; 16];
            let mut src = [D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 0 }; 16];
            let mut sizes = [0u32; 16];
            let mut n = 0;
            while at < from.len() && n < 16 {
                let same = (1..from.len() - at).take_while(|&k| from[at + k] == from[at] + k as u32).count() + 1;
                dst[n] = self.seen.at(to + at as u32);
                src[n] = self.plain.at(from[at]);
                sizes[n] = same as u32;
                n += 1;
                at += same;
            }
            // SAFETY: slots of our own heaps, the source the plain one; the arrays live for the call.
            unsafe {
                self.device.CopyDescriptors(
                    n as u32,
                    dst.as_ptr(),
                    Some(sizes.as_ptr()),
                    n as u32,
                    src.as_ptr(),
                    Some(sizes.as_ptr()),
                    D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                );
            }
        }
    }

    pub(crate) fn frame(&self) {
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        self.places.frame();
        self.blocks.frame();
        {
            let mut c = self.copies.lock().unwrap_or_else(|e| e.into_inner());
            c.frame(now);
            // SAFETY: bytes that were there when they were copied in this frame; the title keeps its frames' heaps for good.
            let changed = c.look.drain(..).filter(|&(address, size, was)| unsafe { sum(address, size) } != was).count();
            self.counts.changed.fetch_add(changed as u64, Relaxed);
        }
        self.vacate(now);
        let mut done = Vec::new();
        {
            let mut old = self.old.lock().unwrap_or_else(|e| e.into_inner());
            while old.front().is_some_and(|(since, _)| since + FRAMES <= now) {
                done.extend(old.pop_front());
            }
        }
        // (Released outside the lock: the last holder of a texture frees it.)
        drop(done);
        self.files.frame();
    }

    /// Counts why something shows nothing, and says the first few whole.
    fn why_of(&self, why: &'static str, what: impl FnOnce() -> String) {
        let first = self.nulls.lock().unwrap_or_else(|e| e.into_inner()).get(why).is_none_or(|n| *n < 4);
        if first {
            tracing::info!(what = what(), why, "PC renderer: a view that shows nothing (counted from here on)");
        }
        self.why(why);
    }

    /// Counts why something shows nothing.
    pub(crate) fn why(&self, why: &str) {
        let mut n = self.nulls.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = n.get_mut(why) {
            *c += 1;
        } else if n.len() < 200 {
            n.insert(why.to_owned(), 1);
        }
    }

    #[cfg(test)]
    pub(crate) fn transient_count(&self) -> u64 {
        self.counts.transient.load(Relaxed)
    }

    /// How many slots name something by a short address now, and how many granules of the second addresses they do name: with those that are given
    /// out ([`Space::line`]) it says how many could be taken back.
    fn named(&self) -> (usize, usize) {
        let (mut slots, mut granules) = (0, vec![false; 1 << 15]);
        for word in &self.short_of {
            let word = word.load(Relaxed);
            if word & BYTES != 0 {
                slots += 1;
                if let Some(there) = self.space.second_at(u64::from(word & !BYTES) * 16).and_then(|n| granules.get_mut(n)) {
                    *there = true;
                }
            }
        }
        (slots, granules.iter().filter(|&&there| there).count())
    }

    pub(crate) fn line(&self) -> String {
        let (naming, named) = self.named();
        let c = &self.counts;
        let mut n: Vec<(String, u64)> = self.nulls.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (k.clone(), *v)).collect();
        n.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
        n.truncate(12);
        let (unborn, its, written) = self.unborn().values().fold((0, 0, 0), |(n, all, uav), v| (n + 1, all + v.len(), uav + usize::from(v.iter().any(|v| v.unordered))));
        format!(
            "views: {} textures ({} MiB) ended with a place that was given back; {unborn} textures nothing was done with yet have {its} ({written} have some for shaders to write); {} records written (highest number {}, {} past the title's slots; {} by the emulation, for want of room; {} kinds of placed textures), {} places of ready tables ({} of them another record's, {} given views of their own when that one changed): {} of buffers, {} of constants ({} off 256 bytes; {} copied, {} KiB, {} of some looked at again had changed), {} of our textures, {} of file textures without memory, {} of others ({} shown; {} waited for by the work that reads them, {} of them in vain, {:.1} ms in all, the longest {:.1}), {} samplers, {} for one draw, {} of memory without a buffer, {} constants without a short address; ring: at most {} of {} blocks in a frame, {} too many; showing nothing: {n:?}; {naming} slots name something by a short address, in {named} granules of the second ones",
            c.ended.load(Relaxed),
            c.ended_bytes.load(Relaxed) >> 20,
            c.records.load(Relaxed),
            c.highest.load(Relaxed),
            c.beyond.load(Relaxed),
            c.no_room.load(Relaxed),
            self.shapes.len(),
            c.entries.load(Relaxed),
            c.same.load(Relaxed),
            c.given.load(Relaxed),
            c.buffers.load(Relaxed),
            c.constants.load(Relaxed),
            c.off.load(Relaxed),
            c.copied.load(Relaxed),
            c.copied_bytes.load(Relaxed) >> 10,
            c.changed.load(Relaxed),
            c.ours.load(Relaxed),
            c.empty.load(Relaxed),
            c.files.load(Relaxed),
            c.files_shown.load(Relaxed),
            c.brought.load(Relaxed) + c.without.load(Relaxed),
            c.without.load(Relaxed),
            c.bringing.load(Relaxed) as f64 / 1000.0,
            c.bringing_most.load(Relaxed) as f64 / 1000.0,
            c.samplers.load(Relaxed),
            c.transient.load(Relaxed),
            c.loose.load(Relaxed),
            c.long.load(Relaxed),
            self.blocks.most.load(Relaxed),
            self.blocks.count,
            self.blocks.over.load(Relaxed),
        )
    }
}

impl Shows for Views {
    fn there(&self, slot: u32, turn: u32) -> bool {
        self.turns[slot as usize].load(Relaxed) == turn
    }

    fn arrived(&self, slot: u32, turn: u32, now: &dyn Fn() -> Seen) {
        {
            let _making = self.places.making(slot);
            if !self.there(slot, turn) {
                return;
            }
            let now = now();
            if matches!(now, Seen::Here { what: None, .. }) {
                self.why("a view the file's texture does not have, now that it is there");
            }
            self.see(slot, now);
        }
        self.counts.files_shown.fetch_add(1, Relaxed);
        self.tell_borrowers(slot);
    }

    fn left(&self, slot: u32, turn: u32) {
        {
            let _making = self.places.making(slot);
            if !self.there(slot, turn) {
                return;
            }
            self.turn(slot, None);
            self.null(slot, 4);
        }
        self.tell_borrowers(slot);
    }

    fn awaited(&self, slot: u32, turn: u32, now: &dyn Fn() -> bool) {
        let _making = self.places.making(slot);
        if self.there(slot, turn) && now() {
            self.waits[slot as usize].fetch_or(COMING | WORTH | WRITTEN, Release);
        }
    }
}

/// What the engine does with its textures is told to the books of ours.
impl Hears for Views {
    fn made(&self, object: usize, address: u64, drawn: bool) {
        if drawn {
            self.textures.make_room();
            self.textures.made_at(address, object);
            super::rows_asked::forget(object);
        }
        if !files::is_handle(address) {
            self.files.memory_written(address);
        }
    }

    fn written(&self, object: usize, address: u64) {
        if self.textures.get(object).is_some() {
            self.why_of("a texture of ours that the title writes itself", || format!("{object:#x}: {:?}", resources::what(object)));
        }
        self.files.memory_written(address);
    }

    fn gone(&self, object: usize, address: u64, _: bool) {
        self.unborn().remove(&object);
        self.seen_in().remove(&object);
        self.no_stand_in(object);
        super::rows_asked::forget(object);
        self.textures.let_go(object, address);
        if files::is_handle(address) {
            self.files.object_gone(address);
        } else {
            self.files.memory_left(address);
        }
    }
}

/// Writes the engine's records of views and samplers for its device ([`super::device`]).
pub(crate) struct Writer {
    views: Arc<Views>,
    /// Where the engine keeps the address of its first persistent record.
    first: usize,
}

impl Writer {
    pub(crate) fn new(views: Arc<Views>, first: usize) -> Writer {
        Writer { views, first }
    }

    /// `record`: the 32 bytes the engine has for the view (0: none).
    fn write(&self, record: u64, words: impl FnOnce(u32) -> Option<Words>) {
        if record == 0 {
            return;
        }
        // SAFETY: a variable of the engine's.
        let first = unsafe { get::<u64>(self.first) };
        let place = record.wrapping_sub(first) / 32;
        let origin = if first != 0 && place < u64::from(TITLE) { place as u32 } else { records::NOWHERE };
        // (There is no room for what it says: then it says nothing, and not what stood there before.)
        let words = words(origin).unwrap_or_else(|| {
            self.views.counts.no_room.fetch_add(1, Relaxed);
            [0; 8]
        });
        // SAFETY: as said above.
        unsafe { (record as *mut Words).write_unaligned(words) };
    }

    pub(super) fn constants(&self, record: u64, address: u64, size: u32) {
        self.write(record, |origin| Some(records::constants(address, size, origin)));
    }

    /// A view of the object at `resource` (0: of nothing).
    pub(super) fn of_object(&self, record: u64, unordered: bool, resource: usize, desc: Option<&[u32; 10]>) {
        self.write(record, |origin| records::of_object(unordered, Name::of(resource), desc, origin));
    }

    /// A view of memory without an object: `resource` describes what lies there, its address stands behind the ten words of `desc`.
    pub(super) fn placed(&self, record: u64, unordered: bool, resource: &[u32; 14], desc: &[u32; 16]) {
        self.write(record, |origin| records::placed(&self.views.shapes, unordered, resource, desc, origin));
    }

    /// A sampler, for which the engine has 16 bytes.
    pub(super) fn sampler(&self, record: u64, desc: &[u32; 27]) {
        if record == 0 {
            return;
        }
        let words = self.views.described.record(desc).unwrap_or_else(|| {
            self.views.why("a sampler for which there is no room");
            [0; 4]
        });
        // SAFETY: the engine's place for it.
        unsafe { (record as *mut samplers::Record).write_unaligned(words) };
    }

    pub(super) fn copied(&self, to: u64, from: u64, count: u32) {
        // SAFETY: records of the engine's, as many as it says; what lies in its persistent heap is told as if it had been written there.
        unsafe {
            std::ptr::copy(from as *const Words, to as *mut Words, count as usize);
            let first = get::<u64>(self.first);
            for record in (0..u64::from(count)).map(|i| to + 32 * i) {
                let place = record.wrapping_sub(first) / 32;
                if first != 0 && place < u64::from(TITLE) {
                    self.views.entry(place as u32, record);
                }
            }
        }
    }
}

/// See [`Views::texels`].
fn texels(device: &ID3D12Device) -> [u128; 2] {
    let read = D3D12_FORMAT_SUPPORT1_BUFFER;
    let mut can = [0; 2];
    for format in 1..128 {
        let mut s = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: DXGI_FORMAT(format), ..Default::default() };
        let size = size_of_val(&s) as u32;
        // SAFETY: a plain question, with room for the answer. (It is refused for numbers that are no formats.)
        if unsafe { device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut s).cast(), size) }.is_ok() {
            for (can, needs) in can.iter_mut().zip([read, read | D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW]) {
                *can |= u128::from(s.Support1.0 & needs.0 == needs.0) << format;
            }
        }
    }
    can
}

/// A whole buffer as raw bytes, in a view's words.
fn whole_buffer(bytes: u64, unordered: bool) -> [u32; 10] {
    let mut w = [0u32; 10];
    (w[0], w[1], w[8]) = (39, decode::BUFFER, 1);
    w[if unordered { 4 } else { 6 }] = (bytes / 4).min(u64::from(u32::MAX)) as u32;
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The way of a card whose memory the processor cannot write: every start ended there where the buffer was told to stay and not its heap.
    #[test]
    fn a_mapped_buffer_in_a_heap_leaves_the_device_alone() {
        let Some(gpu) = crate::render::testgpu::Gpu::get() else { return };
        for whole in [cvv::by_windows(&gpu.device), false] {
            let made = Mapped::made(&gpu.device, 70_000, whole).unwrap();
            made.put(3, 7);
            // SAFETY: a plain question.
            unsafe { gpu.device.GetDeviceRemovedReason() }.unwrap();
        }
    }

    /// What a run of 20 views from all over costs, asked for one by one and at once. (`--ignored --nocapture`)
    #[test]
    #[ignore = "a measurement"]
    fn how_long_runs_of_views_take() {
        let Some(gpu) = crate::render::testgpu::Gpu::get() else { return };
        let heap = |flags| {
            let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 400_000, Flags: flags, NodeMask: 0 };
            // SAFETY: a plain creation.
            unsafe { gpu.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&desc) }.unwrap()
        };
        let (plain, seen) = (heap(D3D12_DESCRIPTOR_HEAP_FLAG_NONE), heap(D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE));
        // SAFETY: slots of the two heaps, each made before it is copied.
        unsafe {
            let step = gpu.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let [from, to] = [&plain, &seen].map(|h| h.GetCPUDescriptorHandleForHeapStart().ptr);
            let at = |start: usize, slot: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + slot * step };
            let none = D3D12_CONSTANT_BUFFER_VIEW_DESC::default();
            (0..400_000).for_each(|i| gpu.device.CreateConstantBufferView(Some(&none), at(from, i)));
            const RUNS: usize = 10_000;
            let slot = |run: usize, i: usize| (run * 7919 + i * 104_729) % 400_000;
            for _ in 0..4 {
                let began = std::time::Instant::now();
                for run in 0..RUNS {
                    (0..20).for_each(|i| gpu.device.CopyDescriptorsSimple(1, at(to, run * 20 + i), at(from, slot(run, i)), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV));
                }
                let single = began.elapsed();
                let began = std::time::Instant::now();
                for run in 0..RUNS {
                    let starts: [_; 20] = std::array::from_fn(|i| at(from, slot(run, i)));
                    let sizes = [1; 20];
                    gpu.device.CopyDescriptors(1, &at(to, run * 20), Some(&20), 20, starts.as_ptr(), Some(sizes.as_ptr()), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
                }
                eprintln!("a run of 20: {:.2} us one by one, {:.2} us at once", single.as_secs_f64() * 1e6 / RUNS as f64, began.elapsed().as_secs_f64() * 1e6 / RUNS as f64);
            }
        }
    }
    use crate::render::testgpu::Gpu;

    const NOTHING: Says = Says::Constant { address: 0, size: 0 };

    #[test]
    fn blocks_go_round_and_say_when_they_are_too_few() {
        let b = Blocks::new(4);
        assert_eq!((b.take(), b.take(), b.take(), b.take()), (0, 1, 2, 3));
        assert_eq!(b.over.load(Relaxed), 0);
        assert_eq!((b.take(), b.over.load(Relaxed)), (0, 1));
        // A frame's blocks are free again when the frames after it have passed.
        (0..RING_FRAMES).for_each(|_| b.frame());
        assert_eq!((b.take(), b.over.load(Relaxed), b.most.load(Relaxed)), (1, 2, 5));
        b.frame();
        assert_eq!((b.take(), b.over.load(Relaxed)), (2, 2));
    }

    #[test]
    fn ring_blocks_wait_for_the_same_frames_as_the_cards_check() {
        // `Ends::frame` only counts a frame once the card is through with lists begun `ends::BEHIND` counted frames ago;
        // keeping blocks for more counted frames than that lets the ring hand out blocks earlier lists may still read.
        assert_eq!(RING_FRAMES, super::super::ends::BEHIND);
    }

    #[test]
    fn a_texture_record_is_definitely_no_raw_bytes() {
        use crate::render::resources::tests::plain;
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space, textures, tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let depth = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 20, 1, 0, 0, 2, 0];
        let words = [22, 4, 0x1688, 0, 0, 1, 0, 0, 0, 0];
        let object = plain(depth, 0x5000_0000);
        let record = records::of_object(false, Name::of(object), Some(&words), 60).expect("room");
        let at = record.as_ptr() as u64;
        // SAFETY: a record of the test's.
        assert!(matches!(unsafe { v.raw_view(at) }, RawView::None));
    }

    /// The heaps, the views every signature has, and buffer views of every kind, with the debug layer's agreement.
    #[test]
    fn the_heap_holds_views_the_card_accepts() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let began = Instant::now();
        let v = Views::new(&gpu.device, space.clone(), textures, tables.clone(), Files::new(&gpu.device).expect("the books")).expect("views");
        println!("the heaps stand after {:?}", began.elapsed());
        let address = (9u64 << 30) + 0x1_2340;
        space.hold(address, 65536).expect("held");
        for (slot, words, unordered) in [
            (3, [0, 1, 0x1688, 0, 3, 0, 10, 20, 0, 0], false),
            (4, [39, 1, 1, 0, 100, 0, 0, 0, 1, 0], true),
            (5, [10, 1, 0x1688, 0, 2, 0, 100, 0, 0, 0], false),
            (6, [42, 1, 2, 0, 100, 0, 0, 0, 0, 0], true),
            (7, whole_buffer(65536, false), false),
        ] {
            v.described_buffer(slot, &words, unordered, address, &NOTHING, false);
        }
        v.constants(8, address & !255, 300, &NOTHING, false);
        v.constants(9, address + 4, 300, &NOTHING, false);
        v.described_buffer(10, &[71, 1, 0, 0, 0, 0, 5, 0, 0, 0], false, address, &NOTHING, false);
        assert_eq!((v.word(3, true), v.word(3, false), v.word(5, true)), (3 | 3 << 28, 3, 5));
        assert_eq!((v.va(3), v.va(9), v.va(10)), (space.va(address) + 3 * 20, 0, 0));
        // Constants up high are named by an address the short form has room for, and can still be named by their slot.
        let short = space.short(address & !255, 300).expect("a short address");
        assert!(v.is_short(8) && !v.is_short(9) && !v.is_short(3));
        assert_eq!(v.named(), (1, 1));
        assert_eq!((v.word(8, false), v.word(8, true), v.slot_word(8, true), v.va(8)), (short_word(short), short_word(short), 8, space.va(address & !255)));
        // The words of a ready table that begins at record 3, as programs read them.
        for packed in [false, true] {
            let read = gpu.read_buffer(&tables.resource, Views::table(3, packed), 6 * 4);
            let words: Vec<u32> = read.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
            assert_eq!(words, (3..9).map(|n| v.word(n, packed)).collect::<Vec<_>>());
        }
        v.copy(Views::ring_slot(2, 7), 3, 5);
        v.sampler(127, &[0x55, 1, 2, 3, 0, 16, 1, 0, 0, 0, 0, 0, 0x4480_0000]);
        gpu.run(|l| {
            // SAFETY: heaps of ours on a list of ours.
            unsafe { l.SetDescriptorHeaps(&v.heaps()) };
        });
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
        println!("{}", v.line());
    }

    /// The engine keeps copies of a view's record for longer than what it is a view of, and the object's place has another one by then: a buffer in
    /// place of a depth texture's stencil took the card down, a buffer in place of a buffer would be shown as it.
    #[test]
    fn a_record_shows_nothing_of_what_came_after_its_object() {
        use crate::render::resources::tests::{another_at, buffer, plain};
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures.clone(), tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let memory = 9u64 << 30;
        space.hold(memory, 65536).expect("held");
        let depth = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 20, 1, 0, 0, 2, 0];
        let (stencil, texels) = ([22, 4, 0x1688, 0, 0, 1, 0, 0, 0, 0], [41, 1, 0x1688, 0, 0, 0, 16, 0, 0, 0]);
        for (object, words) in [(plain(depth, 0x5000_0000), stencil), (buffer(memory, 4096), texels)] {
            let record = records::of_object(false, Name::of(object), Some(&words), 60).expect("room");
            let at = record.as_ptr() as u64;
            textures.of(object, &depth).expect("a texture").depth();
            // SAFETY: a record of the test's.
            unsafe { v.record(60, at) };
            let shown = (v.shown(60).is_some(), v.va(60));
            assert_eq!(shown, if words == stencil { (true, 0) } else { (false, space.va(memory)) });
            textures.let_go(object, 0x5000_0000);
            assert_eq!(crate::render::objects::tests::call!(object, 0x10), 0);
            // Gone, and then with a buffer in its place.
            for next in [false, true] {
                if next {
                    another_at(object, memory, 4096);
                    assert!(resources::what(object).is_some());
                }
                // SAFETY: as above.
                unsafe {
                    v.record(60, at);
                    assert_eq!((v.shown(60), v.va(60), v.raw_bytes(at), v.bytes_shown(at)), (None, 0, None, None));
                }
            }
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
        // SAFETY: a plain question.
        unsafe { gpu.device.GetDeviceRemovedReason() }.expect("the card is there");
    }

    /// The engine gives up all its pictures and makes others in one frame: the old ones go first, though places still show them and frames would
    /// have to pass, if the card is through with the lists that may use them.
    #[test]
    fn what_was_given_up_makes_room_for_what_is_made() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space, textures.clone(), tables, Files::new(&gpu.device).expect("the books")).expect("views");
        // Whether the lists are through, and how many were to go each time that was asked.
        let asked = Arc::new(Mutex::new((false, Vec::new())));
        let (of, who) = (Arc::downgrade(&v), asked.clone());
        textures.on_want_of_room(Box::new(move |these| {
            let mut asked = who.lock().unwrap();
            asked.1.push(these.len());
            if !asked.0 {
                return Err([0, 1]);
            }
            of.upgrade().expect("the views").let_go_of(these);
            Ok(())
        }));
        let times = || asked.lock().unwrap().1.clone();
        // The engine makes an object for another one.
        let another = || v.made(0xf000, 0x5000_0000, true);
        let shape = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 28, 1, 0, 0, 1, 0];
        let make = |object: usize| Arc::downgrade(&textures.of(object, &shape).expect("a texture"));
        let there = |all: &[&std::sync::Weak<Tex>]| all.iter().map(|t| t.strong_count() > 0).collect::<Vec<_>>();
        let (first, second, had, stays) = (make(0x7000), make(0x8000), make(0xa000), make(0x9000));
        // One is shown in two places, one in a place that showed the other before, and one goes on being used.
        for (slot, object) in [(101, 0x7000), (102, 0x7000), (103, 0x7000), (103, 0x8000), (104, 0x9000)] {
            v.own(slot, object, &shape, None, false);
        }
        textures.let_go(0x7000, 0);
        textures.let_go(0x8000, 0);
        // It is not much, so frames may pass.
        another();
        assert_eq!((times(), there(&[&first, &second])), (vec![], vec![true; 2]));
        // It is, but the card is not through: they stay, and in this frame nobody waits again.
        textures.enough.store(1, Relaxed);
        another();
        another();
        assert_eq!((times(), there(&[&first, &second])), (vec![2], vec![true; 2]));
        assert!(v.shown(101).is_some());
        // In the next one it is, and one more was given up, which somebody else has: the others are gone before anything is made, what showed them
        // shows nothing, and copies of views from before are none any more.
        textures.frame();
        let has = had.upgrade();
        textures.let_go(0xa000, 0);
        asked.lock().unwrap().0 = true;
        let went = v.went();
        another();
        assert_eq!((times(), there(&[&first, &second, &had, &stays])), (vec![2, 3], vec![false, false, true, true]));
        assert_eq!([101, 102, 103, 104].map(|slot| v.shown(slot).is_some()), [false, false, false, true]);
        assert_ne!(v.went(), went);
        // That one waits for its frames, whether it is had until then or not.
        assert_eq!(textures.waiting.load(Relaxed), 0);
        drop(has);
        another();
        assert_eq!((times().len(), there(&[&had]), textures.given_up() > 0), (2, vec![true], true));
        (0..=FRAMES).for_each(|_| textures.frame());
        assert_eq!((times().len(), textures.waiting.load(Relaxed), there(&[&had]), textures.given_up()), (2, 0, vec![false], 0));
        // By frames alone it goes as before.
        textures.enough.store(u64::MAX, Relaxed);
        textures.let_go(0x9000, 0);
        (0..=FRAMES).for_each(|_| textures.frame());
        assert_eq!((there(&[&stays]), textures.waiting.load(Relaxed)), (vec![true], 0));
        v.turn(104, None);
        (0..=FRAMES).for_each(|_| v.frame());
        assert_eq!(there(&[&stays]), [false]);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// What is said to be a format for buffers is one, and what is none is refused before the card hears of it.
    #[test]
    fn a_buffer_is_shown_in_the_formats_there_are_for_it() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let address = (9u64 << 30) + 0x1_0000;
        space.hold(address, 65536).expect("held");
        let shown = |format: u32, unordered: bool| {
            let mut words = [0; 10];
            (words[0], words[1], words[if unordered { 4 } else { 6 }]) = (format, 1, 16);
            v.described_buffer(70, &words, unordered, address, &NOTHING, false);
            v.va(70) != 0
        };
        // Plain numbers and decimals, as the game's programs read and write them; a depth, a stencil, a compressed one.
        for format in [2, 6, 10, 16, 24, 26, 28, 34, 36, 41, 42, 54, 56, 57, 61, 62] {
            assert!(shown(format, false) && (format == 6 || shown(format, true)), "{format}");
        }
        for format in [19, 20, 21, 22, 40, 44, 45, 46, 47, 55, 71] {
            assert!(!shown(format, false) && !shown(format, true), "{format}");
        }
        (0..128).for_each(|format| _ = (shown(format, false), shown(format, true)));
        assert_eq!(gpu.complaints(), Vec::<String>::new());
        // SAFETY: a plain question.
        unsafe { gpu.device.GetDeviceRemovedReason() }.expect("the card is there");
    }

    #[test]
    fn a_clear_of_a_written_typed_view_leaves_what_lies_behind_it() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let address = (9u64 << 30) + 0x1_0000;
        space.hold(address, 65536).expect("held");
        let (window, at) = space.place_of_any(address).expect("a window");
        gpu.write_buffer(window, at, &[0xaa; 8192]);
        // 256 numbers of format 42, to be written.
        v.described_buffer(70, &[42, 1, 0, 0, 256, 0, 0, 0, 0, 0], true, address, &NOTHING, false);
        gpu.run(|l| {
            // SAFETY: our own heaps and the view just written, over a buffer that is there.
            unsafe {
                l.SetDescriptorHeaps(&v.heaps());
                l.ClearUnorderedAccessViewUint(v.card(70), v.plain.at(70), window, &[0; 4], &[]);
            }
        });
        let read = gpu.read_buffer(window, at, 8192);
        assert_eq!(read.iter().position(|&byte| byte != 0), Some(1024));
        assert!(read[1024..].iter().all(|&byte| byte == 0xaa));
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Constants of the game's files begin on 16 bytes. A program that picks their slot by a number it computes finds them wherever they begin: as
    /// constants on 256 bytes, else as bytes, which the slot's stride says; and nothing behind their end.
    #[test]
    fn constants_picked_by_number_are_read_wherever_they_begin() {
        // (As the converter writes it: a slot with a stride is one of bytes.)
        const PICKS: &str = "struct Rows { uint4 row[4]; }; RWByteAddressBuffer o : register(u0); ByteAddressBuffer strides : register(t0);
            [RootSignature(\"RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), UAV(u0), SRV(t0)\")] [numthreads(1, 1, 1)] void main() {
                for (uint n = 0; n < 3; n++) {
                    uint slot = 70 + n; uint4 got;
                    if (strides.Load(4 * slot) & 0x3fffffff) { ByteAddressBuffer b = ResourceDescriptorHeap[slot]; got = uint4(b.Load(0), b.Load(28), b.Load(60), b.Load(64)); }
                    else { ConstantBuffer<Rows> c = ResourceDescriptorHeap[slot]; got = uint4(c.row[0].x, c.row[1].w, c.row[3].w, 0); }
                    o.Store4(16 * n, got);
                } }";
        let (Some(gpu), Some(code)) = (Gpu::get(), crate::render::pipelines::tests::compiled("cs_6_6", PICKS)) else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let (from, out) = (12u64 << 30, 20u64 << 30);
        space.hold(from, 65536).expect("held");
        space.hold(out, 4096).expect("held");
        let words: Vec<u32> = (0..1024).map(|n| 1000 + n).collect();
        // SAFETY: our own words.
        unsafe { space.write(from, words.as_ptr().cast(), 4096) }.expect("written");
        for (slot, at) in [(70, 256), (71, 16), (72, 1008)] {
            v.describe(slot, &Says::Constant { address: from + at, size: 64 });
        }
        // SAFETY: a program of ours with its own signature; heaps, views and memory that live until the list has run.
        unsafe {
            let signature: ID3D12RootSignature = gpu.device.CreateRootSignature(0, &code).expect("a signature");
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let state: ID3D12PipelineState = gpu.device.CreateComputePipelineState(&desc).expect("a pipeline");
            gpu.run(|l| {
                l.SetDescriptorHeaps(&v.heaps());
                l.SetComputeRootSignature(&signature);
                l.SetPipelineState(&state);
                l.SetComputeRootUnorderedAccessView(0, space.va(out));
                l.SetComputeRootShaderResourceView(1, v.strides.va);
                l.Dispatch(1, 1, 1);
            });
        }
        let (buffer, at) = space.place(out).expect("memory");
        let got: Vec<u32> = gpu.read_buffer(buffer, at, 48).chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let of = |at: u32| [1000 + at / 4, 1007 + at / 4, 1015 + at / 4, 0];
        assert_eq!(got, [of(256), of(16), of(1008)].concat());
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// What the engine has no object for is a view of nothing, of the kind the programs take it for: they read noughts there, and what they write
    /// goes nowhere.
    #[test]
    fn views_of_nothing_are_of_the_kind_that_was_asked_for() {
        const READS: &str = "struct Rows { uint4 row[4]; }; RWByteAddressBuffer o : register(u0);
            [RootSignature(\"RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), UAV(u0)\")] [numthreads(1, 1, 1)] void main() {
                ByteAddressBuffer bytes = ResourceDescriptorHeap[60]; Texture2D<float4> flat = ResourceDescriptorHeap[61];
                Texture2DArray<float4> layers = ResourceDescriptorHeap[62]; Texture3D<float4> deep = ResourceDescriptorHeap[63];
                ConstantBuffer<Rows> rows = ResourceDescriptorHeap[64];
                RWByteAddressBuffer to = ResourceDescriptorHeap[65]; RWTexture2D<float4> flat_to = ResourceDescriptorHeap[66];
                RWTexture3D<float4> deep_to = ResourceDescriptorHeap[67]; RWTexture2DArray<float4> layers_to = ResourceDescriptorHeap[68];
                to.Store(16, 7); flat_to[uint2(1, 1)] = 1; deep_to[uint3(1, 1, 1)] = 1; layers_to[uint3(1, 1, 1)] = 1;
                o.Store(0, bytes.Load(4)); o.Store(4, asuint(flat.Load(int3(1, 1, 0)).x)); o.Store(8, asuint(layers.Load(int4(1, 1, 0, 0)).x));
                o.Store(12, asuint(deep.Load(int4(1, 1, 0, 0)).x)); o.Store(16, rows.row[1].y); o.Store(20, rows.row[3].w); o.Store(24, to.Load(16)); }";
        let (Some(gpu), Some(code)) = (Gpu::get(), crate::render::pipelines::tests::compiled("cs_6_6", READS)) else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let resource = resources::Name { object: 0, turn: 0 };
        let of = |format: u32, dimension: u32| {
            let mut d = [0; 10];
            (d[0], d[1]) = (format, dimension);
            Some(d)
        };
        for (slot, format, dimension) in [(60, 39, 1), (61, 28, 4), (62, 28, 5), (63, 28, 8)] {
            v.describe(slot, &Says::Shader { resource, desc: of(format, dimension) });
        }
        v.describe(64, &NOTHING);
        for (slot, format, dimension) in [(65, 39, 1), (66, 28, 4), (67, 28, 8), (68, 28, 5)] {
            v.describe(slot, &Says::Unordered { resource, desc: of(format, dimension) });
        }
        let out = 20u64 << 30;
        space.hold(out, 4096).expect("held");
        // SAFETY: a program of ours with its own signature; heaps, views and memory that live until the list has run.
        unsafe {
            let signature: ID3D12RootSignature = gpu.device.CreateRootSignature(0, &code).expect("a signature");
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let state: ID3D12PipelineState = gpu.device.CreateComputePipelineState(&desc).expect("a pipeline");
            gpu.run(|l| {
                l.SetDescriptorHeaps(&v.heaps());
                l.SetComputeRootSignature(&signature);
                l.SetPipelineState(&state);
                l.SetComputeRootUnorderedAccessView(0, space.va(out));
                l.Dispatch(1, 1, 1);
            });
            let (buffer, at) = space.place(out).expect("memory");
            assert_eq!(gpu.read_buffer(buffer, at, 28), [0; 28]);
            gpu.device.GetDeviceRemovedReason().expect("the card is there");
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// A slot whose texture the engine streams shows what there is of it, then what comes, and nothing when the engine has given it up. The card
    /// reads the texels through the slot.
    #[test]
    fn a_slot_shows_what_its_handle_has() {
        use crate::render::files_tiles::{self as tiles, tests as painted};
        use crate::render::files::Landing;
        use crate::render::handles::{Kind, Range};
        const READS: &str = "Texture2D<float4> of : register(t0); RWByteAddressBuffer o : register(u0);
            [RootSignature(\"DescriptorTable(SRV(t0)), UAV(u0)\")] [numthreads(4, 1, 1)] void main(uint i : SV_DispatchThreadID) {
                uint4 c = uint4(of.Load(int3(i, 3, 0)) * 255.0 + 0.5); o.Store(4 * i, c.x | c.y << 8 | c.z << 16 | c.w << 24); }";
        let (Some(gpu), Some(code)) = (Gpu::get(), crate::render::pipelines::tests::compiled("cs_6_6", READS)) else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let files = Files::new(&gpu.device).expect("the books");
        let v = Views::new(&gpu.device, space.clone(), textures, tables, files.clone()).expect("views");
        let port = files.clone();
        let key = painted::described(3, 256, 256, 1, 9, 28);
        let layout = tiles::layout(&key).expect("a layout");
        let (tiled, pieces) = painted::painted(&layout, 3);
        let brought = |first: u32| {
            let size = layout.bytes_from(first);
            let of = Range { kind: Kind::Whole, desc: key, first, cpu_read: false, shifted: false, content: None };
            let handle = port.hand_out(&of);
            let at = port.read_into(handle, 0, size) as usize;
            // SAFETY: memory of the read.
            unsafe { std::ptr::copy_nonoverlapping(tiled.as_ptr(), at as *mut u8, size as usize) };
            let Landing::Texture(memory, 0) = port.landing(at, size as usize) else { panic!("no place") };
            port.bytes_landed(&memory, 0, size as usize, true);
            port.issued(handle);
            handle
        };
        let record = |handle: u64, first: u32| {
            let mut desc = [0; 16];
            (desc[0], desc[1], desc[2], desc[4], desc[5]) = (28, 4, 0x1688, first, u32::MAX);
            (desc[10], desc[11]) = (handle as u32, (handle >> 32) as u32);
            Says::Placed { unordered: false, resource: key, desc }
        };
        let out = 20u64 << 30;
        space.hold(out, 4096).expect("held");
        let signature: ID3D12RootSignature = unsafe { gpu.device.CreateRootSignature(0, &code) }.expect("a signature");
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        // SAFETY: a program of ours with its own signature.
        let state: ID3D12PipelineState = unsafe { gpu.device.CreateComputePipelineState(&desc) }.expect("a pipeline");
        // The fourth row of the first level a slot shows.
        let reads = |slot: u32| -> Vec<u8> {
            // SAFETY: heaps, views and memory that live until the list has run.
            gpu.run(|l| unsafe {
                l.SetDescriptorHeaps(&v.heaps());
                l.SetComputeRootSignature(&signature);
                l.SetPipelineState(&state);
                l.SetComputeRootDescriptorTable(0, v.card(slot));
                l.SetComputeRootUnorderedAccessView(1, space.va(out));
                l.Dispatch(1, 1, 1);
            });
            let (buffer, at) = space.place(out).expect("memory");
            gpu.read_buffer(buffer, at, 16)
        };
        let row = |level: u32| pieces[&(level, 0)][3 * 4 * (256 >> level) as usize..][..16].to_vec();
        let counts = || [&v.counts.brought, &v.counts.without].map(|c| c.load(Relaxed));

        // On its way: whoever needs it waits.
        let coarse = brought(3);
        v.describe(50, &record(coarse, 3));
        assert!(v.is_coming(50));
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(5));
                files.settle();
            });
            v.bring(50);
        });
        assert_eq!((v.is_coming(50), counts(), reads(50)), (false, [1, 0], row(3)));
        // A finer one is on its way: until it is there the slot shows what it did.
        let fine = brought(0);
        v.describe(50, &record(fine, 0));
        assert_eq!((v.is_coming(50), reads(50)), (true, row(3)));
        files.settle();
        assert_eq!((v.is_coming(50), reads(50)), (false, row(0)));
        // It is there: seen at once, by a draw's own view as well, from the level each asks for.
        v.describe(51, &record(fine, 2));
        v.describe(Views::ring_slot(0, 0), &record(fine, 1));
        assert_eq!((v.is_coming(51), reads(51), reads(Views::ring_slot(0, 0))), (false, row(2), row(1)));
        // One that is not there, nor on its way, and one without memory.
        port.release(coarse);
        v.describe(52, &record(coarse, 3));
        v.describe(53, &record(0, 0));
        assert_eq!((v.is_coming(52), v.is_coming(53), reads(52), reads(53)), (false, false, vec![0; 16], vec![0; 16]));
        // Given up: the frames that may still read it have it.
        port.release(fine);
        (0..FRAMES - 1).for_each(|_| v.frame());
        assert_eq!(reads(50), row(0));
        v.frame();
        assert_eq!((v.shown(50), reads(50), counts()), (None, vec![0; 16], [1, 0]));
        // One the title writes itself, and faster than it is brought: whoever needs it waits for what was written before he came, and no longer.
        let at = tiled.as_ptr() as u64;
        v.describe(54, &record(at, 0));
        assert!(v.is_coming(54));
        files.settle();
        assert_eq!((v.is_coming(54), reads(54)), (false, row(0)));
        files.memory_written(at);
        assert!(v.is_coming(54));
        std::thread::scope(|s| {
            let waits = s.spawn(|| v.bring(54));
            std::thread::sleep(Duration::from_millis(2));
            for _ in 0..2 {
                files.memory_written(at);
                files.once();
            }
            // (Nothing is on its way now: what nobody had begun to read is fetched once. So one more, that he does not wait for.)
            files.memory_written(at);
            waits.join().expect("he goes on");
        });
        assert_eq!((v.is_coming(54), counts()), (true, [2, 0]));
        files.settle();
        assert_eq!((v.is_coming(54), reads(54)), (false, row(0)));
        // One written again and again is waited for a short time only, and the slot shows the one before.
        let often = || v.waits[54].load(Acquire) & OFTEN != 0;
        assert!(!often());
        for _ in 0..COUNTED {
            files.memory_written(at);
            files.settle();
        }
        assert!(often());
        files.memory_written(at);
        let began = Instant::now();
        v.bring(54);
        assert!((BRING_AGAIN..BRING).contains(&began.elapsed()), "{:?}", began.elapsed());
        assert_eq!((v.is_coming(54), counts(), reads(54)), (false, [2, 1], row(0)));
        files.settle();
        // Another texture in its place: from the beginning.
        v.describe(54, &record(at, 1));
        files.settle();
        assert_eq!((often(), reads(54)), (false, row(1)));
        // It becomes ours while the engine writes another view into a slot that shows it: the engine's stays.
        let other = brought(2);
        files.settle();
        v.describe(55, &record(at, 0));
        let ours = std::thread::scope(|s| {
            let making = v.places.making(55);
            let ours = s.spawn(|| v.became_ours(0, at));
            std::thread::sleep(Duration::from_millis(50));
            v.describe(55, &record(other, 2));
            drop(making);
            ours.join().expect("he goes on")
        });
        assert_eq!((ours, reads(55)), (1, row(2)), "the other slot that showed it, and not this one");
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Corners' positions begin on any four bytes of the game's buffers. A program reads two of them through each view.
    #[test]
    fn three_floats_are_read_wherever_they_begin() {
        const READS: &str = "Buffer<float3> of : register(t0); RWByteAddressBuffer o : register(u0);
            [RootSignature(\"DescriptorTable(SRV(t0)), UAV(u0)\")] [numthreads(1, 1, 1)] void main() { o.Store3(0, asuint(of[0])); o.Store3(12, asuint(of[1])); }";
        let (Some(gpu), Some(code)) = (Gpu::get(), crate::render::pipelines::tests::compiled("cs_6_6", READS)) else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let out = (20u64 << 30) + 0x4000;
        space.hold(out, 4096).expect("held");
        let base = (160u64 << 30) + 0x55_0010;
        space.hold(base, 4096).expect("held");
        let all: Vec<f32> = (0..64).map(|n| n as f32 + 0.5).collect();
        // SAFETY: our own numbers.
        unsafe { space.write(base, all.as_ptr().cast(), 256) }.expect("written");
        let begins = [0u32, 1, 2, 3, 7, 20];
        for (slot, first) in (30..).zip(begins) {
            let view = BufferView { unordered: false, form: Form::Typed { format: 6, texel: 12 }, address: base + 4 * u64::from(first), count: 2, shift: 0, stride: 12 };
            assert!(v.buffer(slot, &view), "a view of floats from number {first} on");
        }
        // SAFETY: a program of ours with its own signature; heaps, views and memory that live until the list has run.
        unsafe {
            let signature: ID3D12RootSignature = gpu.device.CreateRootSignature(0, &code).expect("a signature");
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let state: ID3D12PipelineState = gpu.device.CreateComputePipelineState(&desc).expect("a pipeline");
            gpu.run(|l| {
                l.SetDescriptorHeaps(&v.heaps());
                l.SetComputeRootSignature(&signature);
                l.SetPipelineState(&state);
                for (n, slot) in (0..begins.len() as u32).map(|n| (n, 30 + n)) {
                    l.SetComputeRootDescriptorTable(0, v.card(slot));
                    l.SetComputeRootUnorderedAccessView(1, space.va(out) + 32 * u64::from(n));
                    l.Dispatch(1, 1, 1);
                }
            });
        }
        let (buffer, at) = space.place(out).expect("memory");
        for (n, first) in begins.into_iter().enumerate() {
            let read: Vec<f32> = gpu.read_buffer(buffer, at + 32 * n as u64, 24).as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            assert_eq!(read, all[first as usize..][..6], "from number {first} on");
        }
        assert_eq!((v.counts.between.load(Relaxed), gpu.complaints()), (0, Vec::new()));
    }

    /// The engine writes a buffer's views before it says that it made it. When it takes its time they show the title's memory until then.
    #[test]
    fn a_view_follows_its_buffer_to_the_cards_memory() {
        use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let Some(gpu) = Gpu::get() else { return };
        pieces::open_with(&gpu.device).expect("a device that opens memory");
        let piece = pieces::new(16 << 20, 0).expect("a piece") as u64;
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables.clone(), Files::new(&gpu.device).expect("the books")).expect("views");
        let memory = vec![0u64; 4 * TITLE as usize];
        let heap = memory.as_ptr() as u64;
        let device = Writer::new(v.clone(), (&raw const heap) as usize);
        let at = |slot: u32| heap + 32 * u64::from(slot);
        let write = |slot: u32, address: u64| {
            let mut desc = [0u32; 16];
            (desc[0], desc[1], desc[2], desc[4], desc[6], desc[8]) = (39, 1, 0x1688, 0, 16, 1);
            (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
            device.placed(at(slot), false, &[1; 14], &desc);
            // SAFETY: a record in memory of this test's.
            unsafe { v.record(slot, at(slot)) };
        };
        let words = |slot: u32| gpu.read_buffer(&tables.resource, Views::table(slot, true), 4);
        // Two buffers in different 64 KiB, and somebody has a copy of the first one's record.
        let (a, b) = (piece + 5 * 65536 + 256, piece + 9 * 65536 + 4);
        write(100, a);
        write(101, b);
        // SAFETY: as above.
        unsafe {
            std::ptr::copy_nonoverlapping(at(100) as *const Words, at(5000) as *mut Words, 1);
            v.entry(5000, at(5000));
        }
        assert_eq!(v.of(5000), 100);
        std::thread::sleep(2 * ANNOUNCED);
        v.settle();
        let shown = [a, b].map(|a| space.va(a));
        assert_eq!((space.may_go(a), space.may_go(b), [100, 101].map(|s| v.va(s))), (true, true, shown));
        // The first is announced: its view shows the card's memory now. Nothing happens to the other's, which has another view by then.
        assert_eq!(space.hold(a, 1024), Ok(true));
        v.moved(a, 1024);
        assert_eq!((v.va(100), v.va(100) != shown[0], v.of(5000)), (space.va(a), true, 100));
        assert!(words(5000) == words(100));
        // (Not either where the title's memory was shown before, to somebody who had an address alone. The view is written, and then comes the buffer.)
        let c = piece + 20 * 65536;
        assert_eq!(space.show(c + 512, 8, Wants::Always("a test")), Ok(true));
        write(102, c);
        let before = space.va(c);
        assert_eq!((v.va(102), space.hold(c, 4096)), (before, Ok(true)));
        v.moved(c, 4096);
        assert!(v.va(102) != before && v.va(102) == space.va(c));
        write(101, a + 16);
        assert_eq!(space.hold(b, 1024), Ok(true));
        v.moved(b, 1024);
        v.moved(a, 1024);
        assert_eq!((v.va(101), v.counts.moved.load(Relaxed), v.loose.lock().unwrap().len()), (space.va(a + 16), 2, 0));
        // Streamed memory is never shown for such a view. It names the buffer's place on the card from the beginning, however late that is announced.
        // SAFETY: a plain reservation of this test's.
        let streamed = unsafe { VirtualAlloc(None, 1 << 20, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as u64 + 3 * 65536;
        write(103, streamed);
        std::thread::sleep(2 * ANNOUNCED);
        v.settle();
        assert_eq!((space.is_shown(streamed), space.opened_by_address(), space.hold(streamed, 1024)), (false, 0, Ok(false)));
        assert_eq!(v.va(103), space.va(streamed));
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// The engine's persistent heap as its device and its tables' writers leave it: a copy of a record needs no view, unless its original
    /// is another by now.
    #[test]
    fn a_ready_tables_place_names_the_view_it_has_a_copy_of() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables.clone(), Files::new(&gpu.device).expect("the books")).expect("views");
        let memory = vec![0u64; 4 * TITLE as usize];
        let heap = memory.as_ptr() as u64;
        let device = Writer::new(v.clone(), (&raw const heap) as usize);
        let at = |slot: u32| heap + 32 * u64::from(slot);
        let address = 9u64 << 30;
        space.hold(address, 65536).expect("held");
        let buffer = |slot: u32, first: u32| {
            let mut desc = [0u32; 16];
            (desc[0], desc[1], desc[2], desc[4], desc[6], desc[8]) = (39, 1, 0x1688, first, 16, 1);
            (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
            device.placed(at(slot), false, &[1; 14], &desc);
        };
        let words = |slot: u32| {
            let read = |packed| gpu.read_buffer(&tables.resource, Views::table(slot, packed), 4);
            [false, true].map(|packed| u32::from_le_bytes(read(packed).try_into().unwrap()))
        };
        // SAFETY: records in memory of this test's.
        unsafe {
            buffer(100, 5);
            v.record(100, at(100));
            let copy = |from: u32, to: u32| std::ptr::copy_nonoverlapping(at(from) as *const Words, at(to) as *mut Words, 1);
            copy(100, 5000);
            for n in 1..3 {
                v.entry(5000, at(5000));
                assert_eq!((v.of(5000), v.of(100), v.counts.same.load(Relaxed)), (100, 100, n));
                assert_eq!((words(5000), words(100)), ([100, 100 | 1 << 28], [100, 100 | 1 << 28]));
            }
            assert_eq!(v.counts.buffers.load(Relaxed), 1, "one view for all of them");
            // The original is another view now: the copy goes on showing what it showed, in its own slot, and nobody has to say so.
            buffer(100, 6);
            v.record(100, at(100));
            assert_eq!((v.of(5000), v.va(5000), v.va(100)), (5000, space.va(address + 20), space.va(address + 24)));
            assert_eq!((words(5000), words(100)), ([5000, 5000 | 1 << 28], [100, 100 | 2 << 28]));
            assert_eq!(v.counts.given.load(Relaxed), 1);
            // Copied again, by the device this time, it is the new one: of its own for a while, then the original's.
            device.copied(at(5000), at(100), 1);
            assert_eq!((v.of(5000), v.va(5000)), (5000, space.va(address + 24)));
            (0..200).for_each(|_| v.frame());
            v.entry(5000, at(5000));
            assert_eq!((v.of(5000), words(5000)), (100, [100, 100 | 2 << 28]));
            // A place the engine writes one view after the other into, to copy each away, and tells nobody of.
            for (n, to) in (7..).zip(5010..5014) {
                buffer(101, n);
                copy(101, to);
                v.entry(to, at(to));
            }
            assert_eq!((5010..5014).map(|to| (v.of(to), v.va(to))).collect::<Vec<_>>(), (0..4).map(|n| (5010 + n, space.va(address + 28 + 4 * u64::from(n)))).collect::<Vec<_>>());
            assert_eq!(v.va(101), 0, "it was never spoken of");
            // What the engine makes right in the table.
            device.constants(at(5001), address + 256, 256);
            v.entry(5001, at(5001));
            let short = short_word(space.short(address + 256, 256).expect("a short address"));
            assert_eq!((v.of(5001), v.va(5001), words(5001)), (5001, space.va(address + 256), [short; 2]));
            // A place that held a copy, written as a view of its own.
            buffer(5000, 8);
            v.record(5000, at(5000));
            assert_eq!((v.of(5000), words(5000)), (5000, [5000; 2]));
            // An original that is given back, once no list reads it: it keeps nothing alive, and the copy shows what it did.
            let shape = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 28, 1, 0, 0, 1, 0];
            let object = 0x7000usize;
            let texture = v.textures.of(object, &shape).expect("a texture");
            let holders = || Arc::strong_count(&texture);
            let before = holders();
            buffer(102, 20);
            v.record(102, at(102));
            copy(102, 5020);
            v.entry(5020, at(5020));
            assert_eq!(v.of(5020), 102);
            v.own(102, object, &shape, None, false);
            assert_eq!(holders(), before + 1);
            v.given_back(102, at(102));
            assert_eq!((v.of(5020), v.va(5020), v.va(102)), (5020, space.va(address + 80), 0));
            (0..FRAMES).for_each(|_| v.frame());
            assert_eq!((holders(), v.counts.ended.load(Relaxed)), (before, 0));
            // A place with a texture of its own begins to borrow: its slot shows the texture, which is kept, until no list reads it, and nothing after that.
            let vacated = || v.counts.vacated.load(Relaxed);
            buffer(103, 21);
            v.record(103, at(103));
            let own = || {
                buffer(5030, 30);
                v.record(5030, at(5030));
                v.own(5030, object, &shape, None, false);
            };
            let borrows = |lender: u32| {
                copy(lender, 5030);
                v.entry(5030, at(5030));
                assert_eq!(v.of(5030), lender);
            };
            own();
            borrows(103);
            (0..FRAMES - 1).for_each(|_| v.frame());
            assert_eq!((holders(), vacated()), (before + 1, 0));
            v.frame();
            assert_eq!((holders(), vacated()), (before, 1));
            // With a view of its own again in between, only the last borrowing counts.
            own();
            borrows(103);
            (0..2).for_each(|_| v.frame());
            own();
            (0..2).for_each(|_| v.frame());
            borrows(103);
            (0..FRAMES - 1).for_each(|_| v.frame());
            assert_eq!(vacated(), 1);
            v.frame();
            assert_eq!((holders(), vacated()), (before, 2));
            // And one that is written before its time comes keeps what it shows then.
            own();
            borrows(103);
            own();
            (0..=2 * FRAMES).for_each(|_| v.frame());
            assert_eq!((v.of(5030), holders(), vacated()), (5030, before + 1, 2));
            // (One that shows a buffer is left as it is.)
            v.given_back(100, at(100));
            assert_eq!(v.va(100), space.va(address + 24));
            // One made for a draw, somewhere else, copied into a table: it has no original.
            let mine = [0u64; 4];
            device.constants(mine.as_ptr() as u64, address + 512, 48);
            assert_eq!(Views::constants_at(mine.as_ptr() as u64), Some((address + 512, 48)));
            device.copied(at(5002), mine.as_ptr() as u64, 1);
            assert_eq!((v.of(5002), v.va(5002)), (5002, space.va(address + 512)));
        }
        let c = &v.counts;
        assert_eq!((c.entries.load(Relaxed), c.same.load(Relaxed), c.no_room.load(Relaxed)), (15, 8, 0));
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }
}
