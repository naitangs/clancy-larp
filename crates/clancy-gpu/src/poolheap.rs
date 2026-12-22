//! The title's alias pool on the host: its resources' host copies share
//! memory where the title has them share physical pages.
//!
//! The title's render targets, the other textures its passes write and its
//! pass-lifetime buffers lie in one reservation, the alias pool, whose
//! address pages show few physical pages: resources whose passes do not
//! overlap are given the same pages.
//! A drive as a Series S had 1,739 MiB of addresses over 360 MiB of pages.
//! A host copy of memory of its own for each resource holds what the
//! addresses come to, not what the pages do: 1,072 MiB for the 530
//! resources used in one run, 1,645 for all 644.
//!
//! Here the pool's resources are placed in one heap, and two of them
//! overlap in it only if the title has them share physical pages, all of
//! the smaller one's by default ([`share_min`]). That
//! restriction is what makes the title's own records enough: the title
//! takes a resource into use by a barrier from the undefined layout, with
//! the discard flag or a clear behind it for a texture, and at that barrier
//! puts every resource that shares a page with it back to undefined
//! (`crate::barriers` passes them unchanged), which is what D3D12 asks of
//! resources that share memory. Two resources the title does not have
//! share get no such barriers between them, however far apart their passes
//! are, so they never overlap here. The title's pages cannot be followed
//! page by page: it gives a resource pages that are not next to each
//! other, and a placed resource is one range of its heap. So the layer
//! packs them itself under the restriction, which came to 387 MiB for
//! those 530 resources and 476 for the 644.
//!
//! **The members** are the title's objects at addresses in the pool
//! ([`member`], at `crate::resource` `create_at_address`; [`gone`] at their
//! end). The title places the pool and creates every object of it before
//! any is used, at start-up and again at a frame reset, where it frees the
//! reservation and takes a new one.
//!
//! **The layout** of a reservation is made at the first host copy asked
//! for in it ([`texture`], [`buffer`]): each member's size and alignment
//! from the device, the physical pages under it from `clancy_hle`
//! (`crate::regions::pool_pages`), the members packed largest first at the
//! lowest offset where everything they would overlap shares the pages
//! [`share_min`] asks with them, and a heap of what that comes to. A host whose heaps hold one kind
//! of resource gets a heap for targets, one for other textures and one for
//! buffers. A member made after the layout, or whose description is not
//! the one laid out, gets memory of its own as before (counted).
//!
//! A placed resource holds its heap (private data), so a layout whose
//! reservation the title freed is dropped here and its heap goes with the
//! last resource in it.
//!
//! Sharing is on for every card (`crate::cardmem::share_pool`;
//! `CLANCY_ALIAS_SHARE=0` gives each member memory of its own, and nothing
//! here is used).
//!
//! Lock order: [`STATE`] is taken under a texture's own lock
//! (`crate::resource` `hosted`); a buffer's copy asks for its place with no
//! lock of `crate::shadow`'s held. Under it only the reservations' lock
//! (`crate::regions`) is taken, and `clancy_hle`'s table of pages is
//! asked without waiting for it. A place is fixed per member and nothing
//! is reserved by asking: a copy made and let go unused (another thread's
//! was stored first) leaves nothing behind.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_HEAP_TIER_2, ID3D12Heap,
    ID3D12Resource,
};

const PAGE: usize = 64 << 10;

/// A title object at an address of the pool.
struct Member {
    /// The object (several may be made at one address; the last is the
    /// member).
    object: usize,
    /// The end of its title memory.
    end: usize,
    /// Its host copy's description (a buffer's: its bytes on 64 KiB), and
    /// the formats a texture's host copy is made castable to
    /// (`crate::formatviews::casts_for`).
    desc: D3D12_RESOURCE_DESC,
    casts: Box<[u32]>,
}

/// Where a member's host copy lies.
struct Place {
    heap: usize,
    offset: u64,
    desc: D3D12_RESOURCE_DESC,
}

/// What a layout's heaps wait for before a layout of a later placement is laid out in them
/// ([`reuse`]): the members laid out in them that have not ended yet (address and object), and
/// the last serial of the order of lists (`crate::descriptor::stage::list_watermark`) when the
/// last of the others ended ([`gone`]). A list made live at or before that serial may have named
/// a member before it ended and not have run yet; one made live after cannot (the title had let
/// the member go), so it does not hold the heaps back.
/// An object placed in the heaps later at an address of the layout (the title made another at
/// it since) is added when its host copy is placed ([`LetGo::placed`]), beside the one before.
///
/// The heaps also wait for every host copy placed in them to be let go by the layer
/// ([`LetGo::live`], [`PoolToken`]): a member's copy outlives its end while the retired queue,
/// a list or a view still holds it, and a list submitted later may read it.
#[derive(Clone, Default)]
struct LetGo {
    left: std::collections::HashSet<(usize, usize)>,
    stamp: u64,
    /// Host copies placed in the heaps that the layer still holds: one [`PoolToken`] each,
    /// held by the copy itself. Shared by every clone (the layout's heaps as spares).
    live: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

impl LetGo {
    /// `object` at `address` ended at serial `serial`: whether it was one of [`LetGo::left`].
    fn ended(&mut self, address: usize, object: usize, serial: u64) -> bool {
        if !self.left.remove(&(address, object)) {
            return false;
        }
        self.stamp = self.stamp.max(serial);
        true
    }

    /// The host copy of `object` at `address` is placed in the heaps.
    fn placed(&mut self, address: usize, object: usize) {
        self.left.insert((address, object));
    }

    /// Whether the heaps may be laid out in now, the oldest live list's serial `oldest`: every
    /// member ended, no list live when the last one did is live still ([`free_of_lists`]), and
    /// no host copy placed in them is still held by the layer ([`LetGo::live`]).
    fn free(&self, oldest: u64) -> bool {
        self.left.is_empty()
            && free_of_lists(self.stamp, oldest)
            && self.live.load(std::sync::atomic::Ordering::Acquire) == 0
    }

    /// A token for a host copy placed in the heaps ([`PoolToken`]).
    fn token(&self) -> PoolToken {
        PoolToken::of(&self.live)
    }
}

/// A host copy placed in a heap of the pool's, held by the copy (`crate::resource`
/// `HostTexture`, `crate::shadow` `Shadow`, a field after the resource itself, so it is let go
/// after the resource): while it lives the heap is no spare to lay out in ([`LetGo::free`]).
/// Made at the placement and dropped with the copy, or at once where the placement fails.
///
/// It counts the layer's references, not the COM object's last release: clones of the
/// resource held elsewhere (lists, views, the initialisation queue's [`to_init`]) may still
/// hold the resource after the copy is let go. A defence in depth over the members' ends and
/// the lists' order, not an exact count of the heap's users.
pub(crate) struct PoolToken(std::sync::Arc<std::sync::atomic::AtomicU32>);

impl PoolToken {
    fn of(live: &std::sync::Arc<std::sync::atomic::AtomicU32>) -> PoolToken {
        live.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        PoolToken(live.clone())
    }
}

impl Drop for PoolToken {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}

/// A reservation's layout.
struct Layout {
    /// Each member with memory of its own (the automatic way chose it: no heaps, no places).
    apart: bool,
    range: (usize, usize),
    /// Which placement of the pool it is of
    /// (`crate::regions::pool_placements`).
    placement: u64,
    heaps: Vec<ID3D12Heap>,
    places: HashMap<usize, Place>,
    /// What its heaps wait for as spares.
    let_go: LetGo,
}

#[derive(Default)]
struct State {
    /// By address.
    members: BTreeMap<usize, Member>,
    layouts: Vec<Layout>,
    /// Reservations (with their placement) no heap could be made for: not
    /// tried again.
    refused: Vec<(usize, usize, u64)>,
    /// The heaps of layouts the title let go, newest last, at most
    /// [`SPARES`], for the next layout to be laid out in ([`reuse`]), each
    /// with what it waits for ([`LetGo`]).
    spares: Vec<(ID3D12Heap, LetGo)>,
    /// The placement the card was last waited for before a spare was taken.
    settled: u64,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// Since the start.
const LAID_OUT: usize = 0;
const PLACED_TEXTURES: usize = 1;
const PLACED_BUFFERS: usize = 2;
/// A host copy asked for at a pool address that the layout does not have
/// (made after it), and one whose description is not the one laid out.
const LATE: usize = 3;
const UNLIKE: usize = 4;
/// The pages could not be asked without waiting; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
/// Heaps of let-go layouts laid out in again, and the waits for the card
/// before one was ([`reuse`]).
const REUSED: usize = 8;
const SETTLED: usize = 9;
/// Heaps of a layout that found a spare large enough that still waited
/// ([`LetGo::free`]): made anew.
const HELD_BACK: usize = 10;
/// Heaps let go of and evicted, their bytes, and those left unevicted ([`evict_on`]).
const EVICTED: usize = 11;
const EVICTED_BYTES: usize = 12;
const NOT_EVICTED: usize = 13;
const COUNTS: usize = 14;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Of the layout made last: members, the bytes of a host copy each, the
/// heaps' bytes.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// The most bytes of members a layout of this run had apart (memory of their own each, weighed
/// automatically), 0 for none: the next layout keeps them apart where it needs no more
/// ([`keeps_apart`]).
static APART_MOST: AtomicU64 = AtomicU64::new(0);

/// The room past [`APART_MOST`] a later layout's members may take and stay apart (the same mode
/// laid out again differs by tens of MB).
const APART_MORE: u64 = 256 << 20;

/// Whether a layout's members (`own` bytes apart) stay apart after a layout of this run had
/// `most` bytes apart: no more than that and [`APART_MORE`], the card not past its budget.
///
/// A mode change in the world is weighed at its worst moment: the old members still counted and
/// the system's budget lowered for a while. On an RX 7800 XT (native to 0.67, 10.6 GB used of a
/// budget of 13.1 GB, 15.4 a second later) the members went shared by [`crate::cardmem::apart_fits`]
/// and the frames went from 9 ms on the GPU to 80-190 for the rest of the run, in every mode
/// after (1.9.1 the same); apart (`CLANCY_ALIAS_SHARE=0`) twelve mode changes kept 4-8 ms at
/// 9.3 GB. The first layout was weighed with the whole stream still to come and a slack.
fn keeps_apart(own: u64, most: u64, used: u64, budget: u64) -> bool {
    most > 0 && own <= most.saturating_add(APART_MORE) && used <= budget
}

/// A layout is laid out in a heap of a layout the title let go, where one
/// is large enough, instead of a heap made anew; `CLANCY_ALIAS_REUSE=0`
/// makes every layout's heaps anew, as before.
///
/// The title frees its pool's reservation at a frame reset (an upscaler
/// mode, a graphics option) and creates every object of the next before it
/// uses any; its old objects end then (`pool1`: none left at the reset).
/// The host copies of the old ones are let go only once the lists and views
/// that hold them are (30 to 60 s, `b2t2`), and any one of them holds the
/// whole heap, so the old pool's heap and the new one were on the card
/// together: native, quality, native went 1.1, 1.9, 3.1 GB and past the
/// budget. Laid out in the old heap, the new pool takes no memory more:
/// the old objects are the title's no more, and the card is waited for
/// once before a spare is taken, so nothing in flight still reads them;
/// a list recorded before and not submitted yet could, so a spare is taken
/// only once its members have ended and no list live when the last one did
/// is live still ([`LetGo`]), else a heap is made anew for that heap.
/// Measured (reuse1): four mode changes held the pool at 1.1 GB (the
/// first native heap taken each time) and the frame came back to 22-26
/// fps after each, where without it native came back at 4 fps.
/// The memory holds what the old pool left there; the title clears or
/// writes its targets before it reads them, as its pool shares memory on
/// the console too.
fn reuse() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let on = std::env::var("CLANCY_ALIAS_REUSE").as_deref().map(str::trim) != Ok("0");
        if !on {
            tracing::info!("alias pool: every layout's heaps made anew (CLANCY_ALIAS_REUSE=0)");
        }
        on
    });
    *ON
}

/// `CLANCY_ALIAS_INIT` (on; `0` turns it off): each texture placed in the pool's heap is
/// initialised (a barrier from the undefined layout to the one it was made
/// in, with the discard flag) on the graphics queue ahead of the first
/// submission after it was made ([`to_init`], `crate::host`
/// `pool_init_send`). D3D12 asks it of a placed texture before its first
/// use (`CreatePlacedResource`: a target or depth texture is cleared,
/// discarded or copied into whole first); a committed one comes ready.
/// The title, whose pool memory on the console needs nothing of the sort,
/// takes a target into use at its first frame with no discard. On a
/// budget under the pool's own memory (8 GB cards), 12 of 54 runs lost the
/// device at the world's first frames with the pool shared, 0 of 30 with
/// it unshared (committed), and 1 of 15 with every member placed apart
/// (`CLANCY_ALIAS_OWN` every format); with this on, 0 of 25, the frame
/// times alike.
pub(crate) fn init_on() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let on = std::env::var("CLANCY_ALIAS_INIT").as_deref().map(str::trim) != Ok("0");
        if !on {
            tracing::info!("alias pool: members placed in its heap are not initialised ahead of their first use (CLANCY_ALIAS_INIT=0)");
        }
        on
    });
    *ON
}

/// Textures placed in the pool's heap and not initialised yet, with the
/// host layout each was made in ([`init_on`]).
static TO_INIT: std::sync::Mutex<Vec<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, u32)>> =
    std::sync::Mutex::new(Vec::new());

/// Texture `texture`, just placed in the pool's heap in host layout
/// `layout`, is initialised ahead of the next submission ([`init_on`]).
pub(crate) fn to_init(texture: &windows::Win32::Graphics::Direct3D12::ID3D12Resource, layout: u32) {
    TO_INIT.lock().unwrap_or_else(|e| e.into_inner()).push((texture.clone(), layout));
}

/// The textures [`to_init`] gave since the last call.
pub(crate) fn take_to_init() -> Vec<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, u32)> {
    let mut all = TO_INIT.lock().unwrap_or_else(|e| e.into_inner());
    if all.is_empty() {
        return Vec::new();
    }
    std::mem::take(&mut *all)
}

/// The most heaps of let-go layouts kept for [`reuse`]: the last few
/// placements (a mode and back finds the heap of the size it needs).
const SPARES: usize = 3;

/// Whether a spare whose members' last ended at serial `stamp` of the order of lists may be
/// laid out in now, the oldest live list's serial `oldest`
/// (`crate::descriptor::stage::list_watermark`): no list live then is live still. Such a list,
/// recorded before the title let the old members go and not run yet (or running), may still
/// name them, and a new layout's would overlap them: the card waited for once ([`place`]) runs
/// only what was submitted. As the staged views' order (`crate::descriptor::stage`, what ended
/// at or after a live list's serial waits).
fn free_of_lists(stamp: u64, oldest: u64) -> bool {
    stamp < oldest
}

/// The best spare for a heap of `desc`: of its flags, alignment at least
/// its, the least size at least its.
fn best_spare(spares: &[(u64, u64, D3D12_HEAP_FLAGS)], desc: &D3D12_HEAP_DESC) -> Option<usize> {
    spares
        .iter()
        .enumerate()
        .filter(|(_, (size, alignment, flags))| {
            *flags == desc.Flags && *alignment >= desc.Alignment && *size >= desc.SizeInBytes
        })
        .min_by_key(|(_, (size, ..))| *size)
        .map(|(i, _)| i)
}

/// The title made `object`, of host description `desc`, at `[address,
/// end)` (a buffer's: its bytes on 64 KiB): a member, if the address is in
/// the pool.
/// `casts`: the formats a texture's host copy is made castable to.
pub(crate) fn member(object: usize, address: usize, end: usize, desc: D3D12_RESOURCE_DESC, casts: Box<[u32]>) {
    if crate::regions::pool_range_of(address).is_none() {
        return;
    }
    state().get_or_insert_with(State::default).members.insert(address, Member { object, end, desc, casts });
}

/// Title objects in the pool now, and the layouts kept (with their heaps
/// alive while anything is placed in them).
pub(crate) fn alive() -> [usize; 4] {
    state().as_ref().map_or([0; 4], |s| {
        [s.members.len(), s.layouts.len(), s.spares.len(), COUNT[REUSED].load(Relaxed) as usize]
    })
}

/// `object` at `address` ended.
///
/// The layouts and spares it was laid out in take the serial of the order of lists now
/// ([`LetGo`]), read under the pool's lock (the order of lists' lock is taken inside it, never
/// the other way round): a list made live after this read cannot have named the object, which
/// the title has let go already.
pub(crate) fn gone(object: usize, address: usize) {
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    if s.members.get(&address).is_some_and(|m| m.object == object) {
        s.members.remove(&address);
    }
    let named = |l: &LetGo| l.left.contains(&(address, object));
    if s.layouts.iter().any(|l| named(&l.let_go)) || s.spares.iter().any(|(_, l)| named(l)) {
        let (serial, _) = crate::descriptor::stage::list_watermark();
        for l in &mut s.layouts {
            l.let_go.ended(address, object, serial);
        }
        for (_, l) in &mut s.spares {
            l.ended(address, object, serial);
        }
    }
}

/// Where the host copy of the texture at `address`, of host description
/// `desc`, is placed: the heap and the offset. `None`: it is made with
/// memory of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64, PoolToken)> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB).
pub(crate) fn buffer(address: usize, size: u64) -> Option<(ID3D12Heap, u64, PoolToken)> {
    let found = place(address, &buffer_desc(size));
    if found.is_some() {
        COUNT[PLACED_BUFFERS].fetch_add(1, Relaxed);
    }
    found
}

/// A placement the host refused: the caller made the copy on its own.
pub(crate) fn refused() {
    COUNT[REFUSED].fetch_add(1, Relaxed);
}

/// `resource`, placed in `heap`, holds it until the host destroys it.
/// `false` where it cannot be made to (said once): the caller lets the
/// resource go and makes the copy on its own.
pub(crate) fn hold(resource: &ID3D12Resource, heap: &ID3D12Heap) -> bool {
    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own to the heap and releases it when it destroys the resource.
    match unsafe { resource.SetPrivateDataInterface(&KEY, heap) } {
        Ok(()) => true,
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)"));
            false
        }
    }
}

/// The private data a resource placed in the pool's heap holds the heap by ([`hold`]).
// {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}
const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);

/// Whether `resource` was placed in the pool's heap ([`hold`]): memory it may
/// share with other members.
pub(crate) fn in_heap(resource: &ID3D12Resource) -> bool {
    let mut size = 0u32;
    // SAFETY: a size query on a live object; no data is written.
    unsafe { resource.GetPrivateData(&KEY, &mut size, None) }.is_ok() && size > 0
}

/// The description of a host buffer of `size` bytes, as
/// `Host::uav_buffer_from` makes it.
pub(crate) fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn same(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count, a.SampleDesc.Quality, a.Flags)
        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count, b.SampleDesc.Quality, b.Flags)
}

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64, PoolToken)> {
    let range = crate::regions::pool_range_of(address)?;
    if !crate::cardmem::share_pool() {
        return None;
    }
    let placement = crate::regions::pool_placements();
    // A layout to be made in a spare heap: the card is waited for first,
    // once a placement, with no lock of the pool's held.
    if reuse() {
        let wait = state().as_ref().is_some_and(|s| {
            s.settled != placement
                && !s.layouts.iter().any(|l| l.range == range && l.placement == placement)
                && (!s.spares.is_empty() || !s.layouts.is_empty())
        });
        if wait {
            crate::host::settle_now(crate::host::WHY_SYNC);
            // The memory of the targets the title let go of is freed once what used them has
            // landed, a moment after the settle: the next layout is weighed by the use with
            // them gone (an upscaler mode change weighed it at 12.5 GB of a 13.3 GB budget, the
            // card at 11.4 GB a second later), and a heap made then is made with the room.
            crate::cardmem::await_frees();
            if let Some(s) = state().as_mut() {
                s.settled = placement;
            }
            COUNT[SETTLED].fetch_add(1, Relaxed);
        }
    }
    // Heaps let go of here that are evicted ([`evict_on`]): declared before the pool's lock, so
    // they go to the retired queue once it is let go.
    let mut evicting = Evicting(Vec::new());
    let mut g = state();
    let s = g.as_mut()?;
    // (Under the pool's lock, as [`gone`] reads it: no member ends between this read and the
    // spares' look.)
    let oldest = if reuse() || evict_on() { crate::descriptor::stage::list_watermark().1 } else { 0 };
    // The heaps of layouts and spares let go of below, with what they waited for.
    let mut let_go_of: Vec<(ID3D12Heap, LetGo)> = Vec::new();
    if !s.layouts.iter().any(|l| l.range == range && l.placement == placement) {
        // The layouts of placements before this one go, and of reservations
        // the title freed: their heaps stay with what is still placed in
        // them (and, with [`reuse`], as spares).
        let live = crate::regions::pool_ranges();
        let (keep, gone): (Vec<Layout>, Vec<Layout>) =
            std::mem::take(&mut s.layouts).into_iter().partition(|l| l.placement == placement && live.contains(&l.range));
        s.layouts = keep;
        if reuse() {
            s.spares.extend(gone.into_iter().flat_map(|l| {
                let let_go = l.let_go;
                l.heaps.into_iter().map(move |h| (h, let_go.clone()))
            }));
            let extra = s.spares.len().saturating_sub(SPARES);
            let_go_of.extend(s.spares.drain(..extra));
        } else {
            let_go_of.extend(gone.into_iter().flat_map(|l| {
                let let_go = l.let_go;
                l.heaps.into_iter().map(move |h| (h, let_go.clone()))
            }));
        }
        evicting.take(&mut let_go_of, oldest);
        s.refused.retain(|r| r.2 == placement && live.contains(&(r.0, r.1)));
        if s.refused.contains(&(range.0, range.1, placement)) {
            return None;
        }
        let laid_out = lay_out(&s.members, range, placement, &mut s.spares, oldest, &mut let_go_of);
        evicting.take(&mut let_go_of, oldest);
        match laid_out {
            Ok(layout) => s.layouts.push(layout),
            Err(Why::Busy) => {
                COUNT[BUSY].fetch_add(1, Relaxed);
                return None;
            }
            Err(Why::NoHeap) => {
                COUNT[NO_HEAP].fetch_add(1, Relaxed);
                s.refused.push((range.0, range.1, placement));
                return None;
            }
        }
    }
    let object = s.members.get(&address).map(|m| m.object);
    let layout = s.layouts.iter_mut().find(|l| l.range == range && l.placement == placement)?;
    if layout.apart {
        return None;
    }
    let Some(place) = layout.places.get(&address) else {
        COUNT[LATE].fetch_add(1, Relaxed);
        return None;
    };
    if !same(&place.desc, desc) {
        COUNT[UNLIKE].fetch_add(1, Relaxed);
        return None;
    }
    // The object whose host copy goes here may be one the title made at the address after the
    // layout: its heaps wait for its end too.
    if let Some(object) = object {
        layout.let_go.placed(address, object);
    }
    Some((layout.heaps[place.heap].clone(), place.offset, layout.let_go.token()))
}

enum Why {
    Busy,
    NoHeap,
}

/// Whether the heaps of the pool's let go of are evicted when nothing can read them any more
/// (`CLANCY_ALIAS_EVICT`, on; `0` leaves them to the last host copy in them, as in 1.9.4).
///
/// A heap of a layout the title freed (or a spare past [`SPARES`], or one too small for the
/// next layout) is no longer the pool's, but every host copy placed in it holds it, and the
/// system counts it on the card until the last goes. A list the title recorded once and never
/// resets nor lets go holds a few: about 500 MB stayed on the card after each change of the
/// upscaler or its mode, past the budget on 8 GB cards. Evicted, the memory goes back while the
/// heap lives on.
///
/// An evicted heap must never be read again (the card stops at a page fault), so one is
/// evicted only where nothing can: every member laid out in it has ended (the title let it
/// go), no host copy placed in it is still held by the layer ([`PoolToken`]), no list live
/// when the last member ended is live still ([`LetGo::free`], as for a spare laid out in again,
/// which overwrites it), and no texture placed in the pool waits for its first
/// initialisation ([`to_init`]). The eviction itself goes through the retired queue
/// (`crate::host::retire`), after the submissions running then. A heap that is not free so is
/// let go as before, unevicted. Nothing of the pool's lays out in a heap once let go of.
fn evict_on() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let on = std::env::var("CLANCY_ALIAS_EVICT").as_deref().map(str::trim) != Ok("0");
        if !on {
            tracing::info!("alias pool: heaps let go of are not evicted (CLANCY_ALIAS_EVICT=0)");
        }
        on
    });
    *ON
}

/// Heaps let go of to be evicted ([`evict_on`]), sent to the retired queue when this is
/// dropped: after the pool's lock (declared before it), as the queue's own locks are never
/// taken under it.
struct Evicting(Vec<ID3D12Heap>);

impl Evicting {
    /// Takes from `let_go_of` the heaps that may be evicted now ([`evict_on`]); the others are
    /// let go of as before.
    fn take(&mut self, let_go_of: &mut Vec<(ID3D12Heap, LetGo)>, oldest: u64) {
        if let_go_of.is_empty() {
            return;
        }
        let initialising = !TO_INIT.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
        for (heap, let_go) in let_go_of.drain(..) {
            if evict_on() && !initialising && let_go.free(oldest) {
                self.0.push(heap);
            } else {
                COUNT[NOT_EVICTED].fetch_add(1, Relaxed);
            }
        }
    }
}

impl Drop for Evicting {
    fn drop(&mut self) {
        for heap in self.0.drain(..) {
            // SAFETY: a plain query of a live heap.
            let bytes = unsafe { heap.GetDesc() }.SizeInBytes;
            crate::host::retire_as(crate::host::Retiring::PlacedHeap, bytes, Evicted(heap));
        }
    }
}

/// A heap let go of, evicted when dropped (by the retired queue, [`Evicting`]).
struct Evicted(ID3D12Heap);

impl Drop for Evicted {
    fn drop(&mut self) {
        use windows::core::Interface;
        let Some(host) = crate::host::host() else { return };
        let Ok(pageable) = self.0.cast::<windows::Win32::Graphics::Direct3D12::ID3D12Pageable>() else { return };
        // SAFETY: a plain query of a live heap.
        let bytes = unsafe { self.0.GetDesc() }.SizeInBytes;
        // SAFETY: a live heap that nothing submitted from now on reads ([`evict_on`]).
        match unsafe { host.device.Evict(&[Some(pageable)]) } {
            Ok(()) => {
                COUNT[EVICTED].fetch_add(1, Relaxed);
                COUNT[EVICTED_BYTES].fetch_add(bytes, Relaxed);
                tracing::info!(
                    mb = bytes >> 20,
                    "alias pool: a heap let go of was evicted (CLANCY_ALIAS_EVICT=0 leaves it to its last host copy)"
                );
            }
            Err(e) => tracing::warn!(error = %e, mb = bytes >> 20, "alias pool: a heap let go of could not be evicted"),
        }
    }
}

/// Which heap a resource of `desc` goes in on a host whose heaps hold one
/// kind: targets, other textures, buffers.
fn kind(desc: &D3D12_RESOURCE_DESC) -> usize {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        2
    } else if (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0 {
        0
    } else {
        1
    }
}

/// The layout of reservation `range`, the pool's `placement`th, for
/// `members` (module comment).
/// How far the host copies of two members may overlap, in bytes (`[i][j]`): the bytes the two
/// have in common on the console (where their ranges of one physical page meet, summed over the
/// pages; `by_page` lists each page's members as `(member, from, to)` in it), scaled to each
/// one's host copy (`sizes`: host bytes, title bytes), the smaller of the two. Where the console
/// leaves part of a member's memory to it alone, what it held there is still there at its next
/// use and the title may read it whatever its barriers say: overlapping two anywhere they share
/// a page left coloured outlines along edges on cards that share the pool. Two with no byte in
/// common get none.
fn bytes_in_common<'a>(by_page: impl Iterator<Item = &'a Vec<(usize, usize, usize)>>, sizes: &[(u64, u64)]) -> Vec<Vec<u64>> {
    let n = sizes.len();
    let mut common = vec![vec![0u64; n]; n];
    for there in by_page {
        for &(i, from_i, to_i) in there {
            for &(j, from_j, to_j) in there {
                if i != j && from_i < to_j && from_j < to_i {
                    common[i][j] += (to_i.min(to_j) - from_i.max(from_j)) as u64;
                }
            }
        }
    }
    let host = |bytes: u64, k: usize| (u128::from(bytes) * u128::from(sizes[k].0) / u128::from(sizes[k].1.max(1))) as u64;
    (0..n).map(|i| (0..n).map(|j| host(common[i][j], i).min(host(common[i][j], j))).collect()).collect()
}

/// The bytes `[from, to)` and `[at, end)` have in common.
fn overlap(from: u64, to: u64, at: u64, end: u64) -> u64 {
    to.min(end).saturating_sub(from.max(at))
}

/// Whether two members overlap by no more than their bytes in common ([`bytes_in_common`]):
/// `CLANCY_ALIAS_BYTES=1`. Off by default: on an 8 GB card's limits (`--card-budget 7178`, Series
/// S, 1.8.7) the shared pool came to 1,928 MB against 1,287 MB overlapping wherever the rules let
/// them (2,314 MB unshared), and the card's use to 7.8 GB against 7.1 GB, past its target; for
/// the coloured outlines along edges where memory is to spare.
fn alias_bytes() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLANCY_ALIAS_BYTES").is_ok_and(|v| matches!(v.trim(), "1" | "on")))
}

fn lay_out(
    members: &BTreeMap<usize, Member>,
    range: (usize, usize),
    placement: u64,
    spares: &mut Vec<(ID3D12Heap, LetGo)>,
    oldest: u64,
    let_go_of: &mut Vec<(ID3D12Heap, LetGo)>,
) -> Result<Layout, Why> {
    let host = crate::host::host().ok_or(Why::NoHeap)?;
    let pages = crate::regions::pool_pages(range.0, range.1).ok_or(Why::Busy)?;
    // (The pages come in address order.)
    let under = |from: usize, to: usize| {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        pages[first..].iter().take_while(move |p| p.0 < to).copied()
    };
    struct One {
        address: usize,
        desc: D3D12_RESOURCE_DESC,
        size: u64,
        alignment: u64,
        heap: usize,
        /// Its bytes of title memory (the host copy's are `size`).
        title: u64,
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a structure of the size given.
    let one_heap = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    }
    .is_ok()
        && options.ResourceHeapTier.0 >= D3D12_RESOURCE_HEAP_TIER_2.0;
    let mut ones: Vec<One> = Vec::new();
    // Each physical page: the members with memory in it, and the bytes of the page each has
    // (from, to).
    let mut by_page: HashMap<[usize; 2], Vec<(usize, usize, usize)>> = HashMap::new();
    for (&address, m) in members.range(range.0..range.1) {
        // One the title gave no pages has no memory of the pool's.
        let mut any = false;
        for (at, page) in under(address, m.end) {
            let (from, to) = (address.max(at) - at, m.end.min(at + PAGE) - at);
            by_page.entry(page).or_default().push((ones.len(), from, to));
            any = true;
        }
        if !any {
            continue;
        }
        let (size, alignment) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (m.desc.Width.next_multiple_of(PAGE as u64), PAGE as u64)
        } else {
            // SAFETY: a plain query on a live device.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                by_page.values_mut().for_each(|v| v.retain(|&(i, ..)| i != ones.len()));
                continue;
            }
            // What it takes made castable, where the host says: no less
            // than that.
            let castable = castable_info(host, &m.desc, &m.casts);
            (
                info.SizeInBytes.max(castable.map_or(0, |c| c.0)),
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
            )
        };
        ones.push(One {
            address,
            desc: m.desc,
            size,
            alignment,
            heap: if one_heap { 0 } else { kind(&m.desc) },
            title: (m.end - address) as u64,
        });
    }
    // The pages each member has, and those each pair shares.
    let mut own_pages = vec![0u32; ones.len()];
    let mut common: HashMap<(usize, usize), u32> = HashMap::new();
    for there in by_page.values() {
        for &(i, ..) in there {
            own_pages[i] += 1;
            for &(j, ..) in there {
                if i < j {
                    *common.entry((i, j)).or_default() += 1;
                }
            }
        }
    }
    // Two members may overlap here where the title has them share pages
    // that come to at least `share_min()` of the smaller one's: a member
    // the title shares only a part of (some pages, under a resource that
    // lives from one frame into the next) keeps the rest to itself, as on
    // the console, where an overlap here would be the whole of it.
    let min = share_min();
    // `CLANCY_ALIAS_WHOLE`: a pair with a member of a format named there overlaps here only where
    // the title shares all of the smaller one's pages, whatever `min` is.
    let whole_ones: Vec<bool> = ones.iter().map(|o| whole_format(o.desc.Format.0)).collect();
    // `CLANCY_ALIAS_OWN`: a member of a format named there overlaps no other (more than all of
    // the smaller one's pages is never shared).
    let own_ones: Vec<bool> = ones.iter().map(|o| own_format(o.desc.Format.0)).collect();
    let need = |i: usize, j: usize| {
        if own_ones[i] || own_ones[j] {
            2.0
        } else if whole_ones[i] || whole_ones[j] {
            1.0
        } else {
            min
        }
    };
    let mut shares: Vec<Vec<bool>> = vec![vec![false; ones.len()]; ones.len()];
    let mut partial = Vec::new();
    for (&(i, j), &n) in &common {
        let part = f64::from(n) / f64::from(own_pages[i].min(own_pages[j]).max(1));
        if may_overlap(part, need(i, j), min) {
            shares[i][j] = true;
            shares[j][i] = true;
        }
        if part < 1.0 {
            partial.push((part, i, j, n));
        }
    }
    if tracing::enabled!(tracing::Level::DEBUG) && !partial.is_empty() {
        partial.sort_by(|a, b| a.0.total_cmp(&b.0));
        let said = |i: usize| {
            let d = &ones[i].desc;
            format!("{:#x} {}x{} f{} mips {} ({} pages, {} KB)", ones[i].address, d.Width, d.Height, d.Format.0, d.MipLevels, own_pages[i], ones[i].size >> 10)
        };
        let mut by_tenth = [0u32; 10];
        for &(part, ..) in &partial {
            by_tenth[((part * 10.0) as usize).min(9)] += 1;
        }
        tracing::debug!("alias pool: pairs shared in part by tenths of the smaller one's pages (0-10%, ..., 90-100%): {by_tenth:?}");
        for &(part, i, j, n) in partial.iter().filter(|p| ones[p.1].desc.MipLevels > 1 || ones[p.2].desc.MipLevels > 1).take(200) {
            tracing::debug!(
                "alias pool: a pair the title shares in part: {} pages of the smaller one's, {:.0}% ({}): {} and {}",
                n,
                part * 100.0,
                if part >= need(i, j) { "overlapping here" } else { "apart here" },
                said(i),
                said(j)
            );
        }
        tracing::debug!(
            "alias pool: {} pairs the title shares in part, {} of all pairs sharing; CLANCY_ALIAS_SHARE_MIN {}",
            partial.len(),
            common.len(),
            min
        );
    }
    // How far two that may overlap do ([`bytes_in_common`]): no further than the bytes they
    // have in common on the console.
    let sizes: Vec<(u64, u64)> = ones.iter().map(|o| (o.size, o.title)).collect();
    let room = if alias_bytes() { bytes_in_common(by_page.values(), &sizes) } else { vec![vec![u64::MAX; ones.len()]; ones.len()] };
    // Largest first, each at the lowest offset (0, or the end of one
    // placed) where everything placed that it would overlap may overlap it,
    // by no more than their room.
    let heaps_n = if one_heap { 1 } else { 3 };
    let pack = |shares: &[Vec<bool>]| {
        let mut order: Vec<usize> = (0..ones.len()).collect();
        order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
        let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
        let mut ends: Vec<Vec<u64>> = vec![vec![0]; heaps_n];
        let mut offsets = vec![0u64; ones.len()];
        for &i in &order {
            let one = &ones[i];
            let there = &mut placed[one.heap];
            let at = ends[one.heap]
                .iter()
                .map(|&end| end.next_multiple_of(one.alignment))
                .find(|&at| {
                    there.iter().all(|&(from, to, j)| to <= at || from >= at + one.size || (shares[i][j] && overlap(from, to, at, at + one.size) <= room[i][j]))
                })
                .unwrap_or(0);
            offsets[i] = at;
            there.push((at, at + one.size, i));
            let end = at + one.size;
            let ends = &mut ends[one.heap];
            if let Err(spot) = ends.binary_search(&end) {
                ends.insert(spot, end);
            }
        }
        (offsets, placed)
    };
    // The heaps' tops of a packing: what its heaps come to.
    let tops = |placed: &[Vec<(u64, u64, usize)>]| -> u64 { placed.iter().map(|t| t.iter().map(|p| p.1).max().unwrap_or(0)).sum() };
    let (offsets, placed) = if min < 1.0 && pack_best() {
        // `CLANCY_ALIAS_PACK_BEST`: packed again with fewer pairs allowed to overlap (a higher
        // part of the smaller one's pages asked of each), the smallest kept ([`pick_pack`]).
        let tried: Vec<(f64, (Vec<u64>, Vec<Vec<(u64, u64, usize)>>))> = pack_thresholds(min, true)
            .into_iter()
            .map(|t| {
                if t == min {
                    return (t, pack(&shares));
                }
                let mut s = vec![vec![false; ones.len()]; ones.len()];
                for (&(i, j), &n) in &common {
                    let part = f64::from(n) / f64::from(own_pages[i].min(own_pages[j]).max(1));
                    if may_overlap(part, need(i, j), t) {
                        s[i][j] = true;
                        s[j][i] = true;
                    }
                }
                (t, pack(&s))
            })
            .collect();
        let sizes: Vec<(f64, u64)> = tried.iter().map(|(t, (_, placed))| (*t, tops(placed))).collect();
        let k = pick_pack(&sizes);
        tracing::info!(
            "alias pool: packed asking {} of the smaller one's pages for an overlap, {} MB, against {} MB asking {} \
             (CLANCY_ALIAS_PACK_BEST; tried {})",
            sizes[k].0,
            sizes[k].1 >> 20,
            sizes[0].1 >> 20,
            sizes[0].0,
            sizes.iter().map(|(t, b)| format!("{t}: {} MB", b >> 20)).collect::<Vec<_>>().join(", "),
        );
        tried.into_iter().nth(k).map(|(_, packed)| packed).unwrap_or_else(|| pack(&shares))
    } else {
        pack(&shares)
    };
    if tracing::enabled!(tracing::Level::DEBUG) {
        // What other limits would hold (the heaps' tops), for picking one.
        let mut said = Vec::new();
        for limit in [0.0, 0.05, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0] {
            let mut s = vec![vec![false; ones.len()]; ones.len()];
            for (&(i, j), &n) in &common {
                if f64::from(n) / f64::from(own_pages[i].min(own_pages[j]).max(1)) >= limit {
                    s[i][j] = true;
                    s[j][i] = true;
                }
            }
            said.push(format!("{limit}: {} MB", tops(&pack(&s).1) >> 20));
        }
        if whole_ones.iter().any(|&w| w) {
            said.push(format!("this layout's (CLANCY_ALIAS_WHOLE, {} members): {} MB", whole_ones.iter().filter(|&&w| w).count(), tops(&placed) >> 20));
        }
        tracing::debug!("alias pool: the heaps by CLANCY_ALIAS_SHARE_MIN: {}", said.join(", "));
    }
    // The automatic way (`CLANCY_ALIAS_SHARE` unset): each member its own memory where that still
    // fits with the world's streaming and a slack ([`crate::cardmem::apart_fits`]); else shared.
    let own: u64 = ones.iter().map(|o| o.size).sum();
    if crate::cardmem::sharing() == crate::cardmem::Sharing::Auto {
        let shared: u64 = placed.iter().map(|t| t.iter().map(|p| p.1).max().unwrap_or(0)).sum();
        let most = APART_MOST.load(Relaxed);
        let apart = crate::cardmem::apart_fits(own)
            || crate::cardmem::figures().is_some_and(|f| keeps_apart(own, most, f.used, f.budget));
        if apart {
            APART_MOST.fetch_max(own, Relaxed);
        }
        tracing::info!(
            members = ones.len(),
            own_mb = own >> 20,
            shared_mb = shared >> 20,
            stream_left_mb = crate::pager::stream_left().unwrap_or(0) >> 20,
            used_mb = crate::cardmem::figures().map_or(0, |f| f.used >> 20),
            target_mb = crate::cardmem::figures().map_or(0, |f| f.target() >> 20),
            apart_most_mb = most >> 20,
            "alias pool: {} (CLANCY_ALIAS_SHARE unset: memory of their own where it fits with the stream and {} MB more)",
            if apart { "each member with memory of its own" } else { "members shared, their own does not fit" },
            crate::cardmem::figures().map_or(crate::cardmem::APART_SLACK, crate::cardmem::apart_slack) >> 20,
        );
        if apart {
            return Ok(Layout {
                apart: true,
                range,
                placement,
                heaps: Vec::new(),
                places: HashMap::new(),
                let_go: LetGo::default(),
            });
        }
    }
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    let mut heaps: Vec<ID3D12Heap> = Vec::new();
    let mut held = 0u64;
    // Of `held`, the heaps made here (not spares).
    let mut made_now = 0u64;
    for (n, there) in placed.iter().enumerate() {
        let top = there.iter().map(|p| p.1).max().unwrap_or(0).max(PAGE as u64).next_multiple_of(PAGE as u64);
        let alignment = there.iter().map(|p| ones[p.2].alignment).max().unwrap_or(PAGE as u64);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: top.next_multiple_of(alignment),
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: alignment,
            Flags: flags[n],
        };
        // A spare heap of a let-go layout large enough ([`reuse`]): no
        // memory more, and counted already. Only one no live list may
        // still read ([`free_of_lists`]).
        let of_spares: Vec<(u64, u64, D3D12_HEAP_FLAGS)> = spares
            .iter()
            .map(|(h, _)| {
                // SAFETY: a plain query of a live heap.
                let d = unsafe { h.GetDesc() };
                (d.SizeInBytes, d.Alignment, d.Flags)
            })
            .collect();
        let free: Vec<usize> = (0..spares.len()).filter(|&i| spares[i].1.free(oldest)).collect();
        let taken = best_spare(&free.iter().map(|&i| of_spares[i]).collect::<Vec<_>>(), &desc).map(|j| free[j]);
        if taken.is_none() && best_spare(&of_spares, &desc).is_some() {
            COUNT[HELD_BACK].fetch_add(1, Relaxed);
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::info!(
                    need_mb = desc.SizeInBytes >> 20,
                    "alias pool: a spare heap large enough is held back, a member of its layout has not ended, \
                     a list live when the last one did has not run yet, or a host copy placed in it is still alive: \
                     a heap is made for this layout (said once; counted in the diagnostics line)"
                )
            });
        }
        if let Some(i) = taken {
            let (heap, _) = spares.remove(i);
            COUNT[REUSED].fetch_add(1, Relaxed);
            crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n} (a let-go layout's)", range.0, range.1 - range.0));
            held += of_spares[i].0;
            heaps.push(heap);
            continue;
        }
        // No spare of this heap's kind is large enough, or free: those go before a heap is made
        // (they are let go once nothing placed in them is left). Kept beside the new heap, a mode
        // change from a small layout to a larger one (an upscaler mode to native, RX 7800 XT) held
        // both, and the frame stayed at 4-5 fps on the new one, also when it was taken again
        // later (26-27 fps with `CLANCY_ALIAS_REUSE=0`, which never keeps them). Spares of the
        // other kinds stay for this layout's other heaps.
        let mine = of_spares.iter().filter(|d| d.2 == desc.Flags).count();
        if mine > 0 {
            tracing::info!(
                spares = mine,
                need_mb = desc.SizeInBytes >> 20,
                "alias pool: no spare heap of its kind is large enough and free for this layout: they are let go \
                 before one is made"
            );
            let (mine, others): (Vec<_>, Vec<_>) =
                std::mem::take(spares).into_iter().zip(&of_spares).partition(|(_, d)| d.2 == desc.Flags);
            *spares = others.into_iter().map(|(spare, _)| spare).collect();
            let_go_of.extend(mine.into_iter().map(|(spare, _)| spare));
        }
        // Past the budget the system places the heap in the PC's memory and the frames wait for
        // the card from then on ([`crate::cardmem::await_frees`] is what keeps a mode change
        // under it): said, so a log with slow frames after a change shows why.
        if let Some(f) = crate::cardmem::figures()
            && f.used.saturating_add(made_now).saturating_add(desc.SizeInBytes) > f.budget
        {
            tracing::warn!(
                used_mb = (f.used + made_now) >> 20,
                budget_mb = f.budget >> 20,
                need_mb = desc.SizeInBytes >> 20,
                "alias pool: a heap made past the card's budget: the system may keep it in the PC's memory, and the \
                 frames then wait for the card until the title is started again"
            );
        }
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = made.as_ref().ok().and(heap) else {
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                "alias pool: no heap for its host copies: each gets memory of its own"
            );
            return Err(Why::NoHeap);
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        // The pool's members are the title's render targets and depth
        // buffers; with a host copy each they are committed and tagged by
        // `crate::resource` (`residency::for_texture_flags`), placed here
        // they take their heap's priority, which is theirs (high) unless
        // turned off (`residency::alias_pool`, CLANCY_RESIDENCY_ALIAS_POOL=0).
        if crate::residency::alias_pool() {
            crate::residency::set_heap(&host.device, &heap, crate::residency::Priority::Critical);
        }
        crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0));
        held += desc.SizeInBytes;
        made_now += desc.SizeInBytes;
        heaps.push(heap);
    }
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(held, Relaxed);
    tracing::debug!(
        "alias pool: {:#x}+{:#x} laid out on the host: {} members of {} with pages under them, {} MB with memory of its \
         own each, {} MB in {} heap(s), members overlapping only where the title has them share a page",
        range.0,
        range.1 - range.0,
        ones.len(),
        members.range(range.0..range.1).count(),
        own >> 20,
        held >> 20,
        heaps.len(),
    );
    let places = ones
        .iter()
        .enumerate()
        .map(|(i, o)| (o.address, Place { heap: o.heap, offset: offsets[i], desc: o.desc }))
        .collect();
    let let_go = LetGo {
        left: ones.iter().filter_map(|o| members.get(&o.address).map(|m| (o.address, m.object))).collect(),
        stamp: 0,
        live: Default::default(),
    };
    Ok(Layout { apart: false, range, placement, heaps, places, let_go })
}

/// The part of the smaller one's pages two members of the pool must share on
/// the title's side to overlap on the host (`CLANCY_ALIAS_SHARE_MIN`, 0 to 1).
/// See [`lay_out`].
///
/// By default 1 (all of them) on a card with 10 GiB of its own or more, 0 (any page
/// shared, as before 1.5.2) under that, a budget named under the card's own (`--card-budget` or
/// the settings menu's) counting as the card's ([`share_min_default`]). With any page shared, the colour
/// copy of the scene the water reads in the next frame (2560x1440
/// R11G11B10, six mips) overlapped, as one range of the heap, the whole of
/// members the title has it share 13 to 99% of its pages with, and the
/// water's edge took texels of them (coloured dots along every waterline,
/// RX 7800 XT, `cap-water*`, gone with 1 and with `CLANCY_ALIAS_SHARE=0`).
/// The heap at 1440p native, the same place: 1129 MB at 0, 1219 at 0.5,
/// 1760 at 0.9, 2045 at 1; 3391 with memory of its own each.
/// Whether `format` is one of the formats `CLANCY_ALIAS_WHOLE` names (none by default): its members overlap
/// another only where the title shares all of the smaller one's pages.
fn whole_format(format: i32) -> bool {
    static NAMED: std::sync::OnceLock<Vec<i32>> = std::sync::OnceLock::new();
    NAMED.get_or_init(|| formats_named(std::env::var("CLANCY_ALIAS_WHOLE").ok().as_deref(), &[])).contains(&format)
}

/// Whether `format` is one of the formats whose members have memory of their own
/// (`CLANCY_ALIAS_OWN`, else R11G11B10, 26, on every card).
///
/// That is the colour copy of the scene the water reads in the next frame. Shared with
/// another member it took that one's texels at its edge: dots along waterlines. Sharing only
/// where the title shares all of the smaller one's pages (`CLANCY_ALIAS_SHARE_MIN=1`, then
/// `CLANCY_ALIAS_WHOLE=26`) kept it clean on the RX 7800 XT, not on an RX 9070 XT 16 GB (fewer
/// dots, still there), whose dots went only with no sharing at all (`CLANCY_ALIAS_SHARE=0`):
/// even a whole overlap the title asks for is not safe there, the texel layout of the PC's not
/// being the console's. Its own memory costs the copy's size (~20 MB at 1440p).
fn own_format(format: i32) -> bool {
    static NAMED: std::sync::OnceLock<Vec<i32>> = std::sync::OnceLock::new();
    NAMED.get_or_init(|| formats_named(std::env::var("CLANCY_ALIAS_OWN").ok().as_deref(), &[26])).contains(&format)
}

/// DXGI format numbers by commas or spaces (empty, or no number: none); `default` when the
/// variable is not set.
fn formats_named(var: Option<&str>, default: &[i32]) -> Vec<i32> {
    match var {
        None => default.to_vec(),
        Some(v) => v.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|w| w.trim().parse::<i32>().ok()).collect(),
    }
}

#[test]
fn the_water_copy_has_its_own_memory_by_default_and_the_variables_win() {
    assert_eq!(formats_named(None, &[26]), vec![26]);
    assert_eq!(formats_named(None, &[]), Vec::<i32>::new());
    assert_eq!(formats_named(Some(""), &[26]), Vec::<i32>::new());
    assert_eq!(formats_named(Some("26, 10 24"), &[26]), vec![26, 10, 24]);
    assert_eq!(formats_named(Some("none"), &[26]), Vec::<i32>::new());
}

/// `CLANCY_ALIAS_PACK_BEST` (off; `1` turns it on): where members overlap wherever the title has
/// them share any of their pages ([`share_min`] under 1: cards under 10 GiB, or a budget named
/// under that), the layout is also
/// packed asking more of each pair ([`PACK_TRIES`]), and the packing whose heaps come to the
/// least is kept. Each of those lets a subset of the pairs [`share_min`] lets overlap do so
/// ([`may_overlap`]), so none overlaps where the title does not have it share pages. The heaps
/// are packed largest member first at the lowest offset that fits, which is not the least they
/// could come to: in the debug lines of four layouts (8 GB and 16 GB cards, 1080p and 1440p),
/// asking a quarter of the pages packed 3.5 to 4.8% under asking any (498 MB against 516,
/// 1102 against 1129 at a tenth, 1107 against 1158, 1977 against 2076). Not yet measured in a
/// run: off until it has been on an 8 GB card's limits.
fn pack_best() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = pack_best_asked(std::env::var("CLANCY_ALIAS_PACK_BEST").ok().as_deref());
        if on {
            tracing::info!("alias pool: each layout packed at several parts of the pages shared, the smallest kept (CLANCY_ALIAS_PACK_BEST)");
        }
        on
    })
}

fn pack_best_asked(var: Option<&str>) -> bool {
    var.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// The parts of the smaller one's pages [`pack_best`] also asks for an overlap.
const PACK_TRIES: [f64; 4] = [0.05, 0.1, 0.25, 0.5];

/// The parts a layout is packed at: `min` ([`share_min`]) first, and with `best` each of
/// [`PACK_TRIES`] above it.
fn pack_thresholds(min: f64, best: bool) -> Vec<f64> {
    let mut parts = vec![min];
    if best {
        parts.extend(PACK_TRIES.iter().copied().filter(|&t| t > min));
    }
    parts
}

/// Of packings by (part asked, bytes), the one kept: the fewest bytes, and at equal bytes the
/// higher part (fewer pairs overlapping). The first where there are none.
fn pick_pack(sizes: &[(f64, u64)]) -> usize {
    (0..sizes.len())
        .min_by(|&a, &b| sizes[a].1.cmp(&sizes[b].1).then(sizes[b].0.total_cmp(&sizes[a].0)))
        .unwrap_or(0)
}

/// Whether two members, the smaller one with `part` of its pages shared with the other, may
/// overlap on the host: `need` is what their formats ask (`CLANCY_ALIAS_OWN`, `CLANCY_ALIAS_WHOLE`
/// or [`share_min`]), `floor` the part the packing asks ([`pack_thresholds`]). A higher floor
/// lets only pairs a lower one lets.
fn may_overlap(part: f64, need: f64, floor: f64) -> bool {
    part >= need.max(floor)
}

#[test]
fn packing_again_lets_overlap_only_pairs_the_title_shares_and_keeps_the_smallest() {
    assert!(!pack_best_asked(None));
    for off in ["", "0", "off", "no", "2"] {
        assert!(!pack_best_asked(Some(off)), "{off:?}");
    }
    for on in ["1", " on ", "TRUE", "yes"] {
        assert!(pack_best_asked(Some(on)), "{on:?}");
    }
    // Any page shared (cards under 10 GiB): packed again at each part above it; all pages: once.
    assert_eq!(pack_thresholds(0.0, false), vec![0.0]);
    assert_eq!(pack_thresholds(0.0, true), vec![0.0, 0.05, 0.1, 0.25, 0.5]);
    assert_eq!(pack_thresholds(0.25, true), vec![0.25, 0.5]);
    assert_eq!(pack_thresholds(1.0, true), vec![1.0]);
    // A pair a higher part lets overlap, a lower one lets too: never more pairs than share_min's.
    let parts = [0.0, 0.01, 0.05, 0.1, 0.13, 0.25, 0.5, 0.99, 1.0];
    for &min in &[0.0, 0.1, 1.0] {
        for &floor in &pack_thresholds(min, true) {
            for &need in &[min, 1.0, 2.0] {
                for &part in &parts {
                    if may_overlap(part, need, floor) {
                        assert!(may_overlap(part, need, min), "part {part} need {need} floor {floor} min {min}");
                    }
                }
            }
        }
    }
    // The member of its own memory (need 2) overlaps none at any part.
    assert!(!may_overlap(1.0, 2.0, 0.0));
    // The smallest kept; at equal size the higher part; the first with nothing to pick.
    const MB: u64 = 1 << 20;
    assert_eq!(pick_pack(&[(0.0, 1158 * MB), (0.05, 1135 * MB), (0.1, 1123 * MB), (0.25, 1107 * MB), (0.5, 1159 * MB)]), 3);
    assert_eq!(pick_pack(&[(0.0, 516 * MB), (0.05, 498 * MB), (0.1, 498 * MB)]), 2);
    assert_eq!(pick_pack(&[(0.0, 500 * MB), (0.05, 600 * MB)]), 0);
    assert_eq!(pick_pack(&[]), 0);
}

fn share_min() -> f64 {
    static MIN: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *MIN.get_or_init(|| {
        let asked = std::env::var("CLANCY_ALIAS_SHARE_MIN")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0));
        if let Some(min) = asked {
            tracing::info!(min, "alias pool: targets overlap where the title has them share this part of the smaller one's pages, by CLANCY_ALIAS_SHARE_MIN");
            return min;
        }
        let physical = crate::host::host().map_or(0, |h| h.adapter_memory());
        let (min, memory, from) = share_min_default(physical, crate::cardmem::asked(), crate::cardmem::asked_in_menu());
        tracing::info!(
            min,
            memory_mb = memory >> 20,
            card_mb = physical >> 20,
            "alias pool: targets overlap where the title has them share this part of the smaller one's pages (1 at \
             10 GiB or more, 0 under; CLANCY_ALIAS_SHARE_MIN sets it), by the card's memory from {}",
            from.said()
        );
        min
    })
}

/// Where the card's memory [`share_min`]'s default goes by came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MemoryFrom {
    /// The card's own.
    Card,
    /// `--card-budget` on the command line.
    CommandLine,
    /// The settings menu's card budget (F10).
    Menu,
}

impl MemoryFrom {
    fn said(self) -> &'static str {
        match self {
            Self::Card => "the card's own",
            Self::CommandLine => "--card-budget",
            Self::Menu => "the settings menu's card budget (F10)",
        }
    }
}

/// [`share_min`]'s default: by the card's own memory `physical`, or by the budget the launch
/// named (`named`, 0 for none; `in_menu` where the settings menu chose it) where that is lower,
/// as every other rule for small cards goes (`crate::cardmem::small_card`). A 12 or 16 GB card
/// run at a budget under 10 GiB packs as such a card does; with no budget named, or one at or
/// over the card's, the card's own decides.
fn share_min_default(physical: u64, named: u64, in_menu: bool) -> (f64, u64, MemoryFrom) {
    let (memory, from) = if named != 0 && (physical == 0 || named < physical) {
        (named, if in_menu { MemoryFrom::Menu } else { MemoryFrom::CommandLine })
    } else {
        (physical, MemoryFrom::Card)
    };
    (share_min_for_card(memory), memory, from)
}

/// [`share_min`]'s default for a card of `physical` bytes (its own, or a budget named under it): 1 at 10 GiB or more,
/// 0 under (and with no figure). All pages shared costs about 0.9 GB of card memory (1129 to
/// 2045 MB at 1440p), and on 8 GB cards the device-removed reports (#3, #36, #39, RX 6600)
/// had the card's memory past its budget: there the dots at waterlines are kept as in 1.5.1
/// rather than that memory (the user's choice, 8 December).
fn share_min_for_card(physical: u64) -> f64 {
    if physical >= 10 << 30 { 1.0 } else { 0.0 }
}

/// The size and alignment of a texture of `desc` made castable to `casts`,
/// where there are any and the host has the call that says.
pub(crate) fn castable_info(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, casts: &[u32]) -> Option<(u64, u64)> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1, ID3D12Device12};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    use windows::core::Interface;
    if casts.is_empty() {
        return None;
    }
    let device: ID3D12Device12 = host.device.cast().ok()?;
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let (count, list) = (formats.len() as u32, formats.as_ptr());
    // SAFETY: one description, its one list of `count` formats.
    let info = unsafe { device.GetResourceAllocationInfo3(0, 1, &desc1, Some(&count), Some(&list), None) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((info.SizeInBytes, info.Alignment))
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused (each expected 0); layouts put off because the \
         pages' table was busy {}, heaps refused {}; spares laid out in again {}, held back for a live list or a live \
         host copy {}; heaps let go of evicted {} ({} MB), left unevicted {}",
        u8::from(crate::cardmem::share_pool()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[2].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[BUSY],
        c[NO_HEAP],
        c[REUSED],
        c[HELD_BACK],
        c[EVICTED],
        c[EVICTED_BYTES] >> 20,
        c[NOT_EVICTED],
    );
}

#[cfg(test)]
mod share_min_tests {
    use super::{MemoryFrom, share_min_default, share_min_for_card};

    #[test]
    fn all_pages_on_cards_of_ten_gib_or_more_any_page_under() {
        assert_eq!(share_min_for_card(16 << 30), 1.0);
        assert_eq!(share_min_for_card(10 << 30), 1.0);
        assert_eq!(share_min_for_card((8 << 30) - (46 << 20)), 0.0);
        assert_eq!(share_min_for_card(0), 0.0);
    }

    #[test]
    fn a_budget_named_under_the_card_decides_as_a_card_of_that_memory() {
        const MB: u64 = 1 << 20;
        let (card16, card12, card8) = (16176 * MB, 12 << 30, 8 << 30);
        // No budget named: the card's own, as before.
        assert_eq!(share_min_default(card16, 0, false), (1.0, card16, MemoryFrom::Card));
        assert_eq!(share_min_default(card8, 0, false), (0.0, card8, MemoryFrom::Card));
        // A 16 or 12 GB card at a budget under 10,240 MB: a small card's, and where it came from.
        assert_eq!(share_min_default(card16, 7178 * MB, false), (0.0, 7178 * MB, MemoryFrom::CommandLine));
        assert_eq!(share_min_default(card12, 8192 * MB, true), (0.0, 8192 * MB, MemoryFrom::Menu));
        assert_eq!(share_min_default(card16, 10239 * MB, true), (0.0, 10239 * MB, MemoryFrom::Menu));
        // At 10,240 MB or more: all pages, as the card's own would.
        assert_eq!(share_min_default(card16, 10240 * MB, false), (1.0, 10240 * MB, MemoryFrom::CommandLine));
        assert_eq!(share_min_default(card16, 12288 * MB, true), (1.0, 12288 * MB, MemoryFrom::Menu));
        // A budget over the card's own changes nothing.
        assert_eq!(share_min_default(card8, 12288 * MB, true), (0.0, card8, MemoryFrom::Card));
        // The card's memory not known: the budget named.
        assert_eq!(share_min_default(0, 8192 * MB, false), (0.0, 8192 * MB, MemoryFrom::CommandLine));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_change_keeps_members_apart_that_the_run_had_apart() {
        const MB: u64 = 1 << 20;
        // RX 7800 XT: 3391 MB apart at the start; native to 0.67 (2482), back to native (3392,
        // 3466 laid out again), at 10.6 GB used of a lowered budget of 13.1 GB.
        assert!(keeps_apart(2482 * MB, 3391 * MB, 10613 * MB, 13077 * MB));
        assert!(keeps_apart(3466 * MB, 3391 * MB, 10613 * MB, 13077 * MB));
        // Nothing apart before (a card that shared from the start): weighed as at the start.
        assert!(!keeps_apart(2482 * MB, 0, 5000 * MB, 13077 * MB));
        // More than the run had apart (a larger output), or the card past its budget: shared.
        assert!(!keeps_apart(4200 * MB, 3391 * MB, 10613 * MB, 13077 * MB));
        assert!(!keeps_apart(2482 * MB, 3391 * MB, 13200 * MB, 13077 * MB));
    }

    #[test]
    fn the_least_spare_of_the_flags_alignment_and_size_is_taken() {
        let rt = D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES;
        let any = D3D12_HEAP_FLAG_NONE;
        let spares = [(1128 << 20, 64 << 10, any), (820 << 20, 64 << 10, any), (2000 << 20, 64 << 10, rt)];
        let want = |size: u64, alignment: u64, flags| D3D12_HEAP_DESC {
            SizeInBytes: size,
            Alignment: alignment,
            Flags: flags,
            ..Default::default()
        };
        // Quality after native: the smaller one that fits.
        assert_eq!(best_spare(&spares, &want(800 << 20, 64 << 10, any)), Some(1));
        // Native after quality: only the native-sized one.
        assert_eq!(best_spare(&spares, &want(1100 << 20, 64 << 10, any)), Some(0));
        // Larger than any of its flags, or a larger alignment: none.
        assert_eq!(best_spare(&spares, &want(1200 << 20, 64 << 10, any)), None);
        assert_eq!(best_spare(&spares, &want(100 << 20, 4 << 20, any)), None);
        // Another kind's flags: only its own.
        assert_eq!(best_spare(&spares, &want(100 << 20, 64 << 10, rt)), Some(2));
    }

    #[test]
    fn a_spare_waits_for_the_lists_live_when_its_members_ended() {
        // Ended at serial 40: a list made live at 40 or before may still name it.
        assert!(!free_of_lists(40, 40));
        assert!(!free_of_lists(40, 12));
        // Only lists made live after it are live (or none is: `u64::MAX`).
        assert!(free_of_lists(40, 41));
        assert!(free_of_lists(40, u64::MAX));
    }

    #[test]
    fn a_spare_is_taken_while_a_list_recorded_after_the_let_go_is_live() {
        // A layout of two members (address, object).
        let mut l = LetGo { left: [(0x1000, 7), (0x2000, 8)].into(), stamp: 0, ..Default::default() };
        // A member still the title's: not free, whatever the lists.
        assert!(!l.free(u64::MAX));
        // Another object at an address ends: not one of the layout's.
        assert!(!l.ended(0x1000, 9, 30));
        assert!(l.ended(0x1000, 7, 30));
        assert!(!l.free(u64::MAX));
        // The last member ends with list 40 the last made live.
        assert!(l.ended(0x2000, 8, 40));
        assert!(!l.ended(0x2000, 8, 50));
        assert_eq!(l.stamp, 40);
        // List 40 (recorded before the let-go) still live: held.
        assert!(!l.free(40));
        // It has run; list 41, recorded after the let-go, is live (the title recording its
        // next frame at the mode change): taken.
        assert!(l.free(41));
    }

    #[test]
    fn an_object_placed_later_at_an_address_of_the_layout_holds_it_until_its_end() {
        let mut l = LetGo { left: [(0x1000, 7)].into(), stamp: 0, ..Default::default() };
        // The title made object 9 at 0x1000 after the layout; its host copy is placed there.
        l.placed(0x1000, 9);
        // Placed again: no second entry.
        l.placed(0x1000, 9);
        // Object 7 ends: 9 still the title's, not free.
        assert!(l.ended(0x1000, 7, 30));
        assert!(!l.free(u64::MAX));
        // 9 ends: free once the lists live then have run.
        assert!(l.ended(0x1000, 9, 45));
        assert!(!l.free(45));
        assert!(l.free(46));
    }

    /// A host copy placed in a layout's heaps holds them back while it lives, in the layout
    /// and in each spare its heaps became (clones sharing the count).
    #[test]
    fn a_spare_waits_for_every_host_copy_placed_in_it() {
        let mut l = LetGo { left: [(0x1000, 7)].into(), stamp: 0, ..Default::default() };
        l.placed(0x1000, 7);
        let token = l.token();
        // Its two heaps as spares.
        let (mut a, mut b) = (l.clone(), l.clone());
        for s in [&mut a, &mut b] {
            assert!(s.ended(0x1000, 7, 5));
        }
        // Ended, and list 5 has run; the copy still held: neither is free.
        assert!(!a.free(6) && !b.free(6));
        drop(token);
        assert!(a.free(6) && b.free(6));
        // A placement that fails drops its token at once: balanced.
        drop(a.token());
        assert!(a.free(6) && b.free(6));
    }

    /// The token is a field of the copy, after the resource: it goes when the copy's last
    /// reference goes, after the resource, whatever holds that reference (the retired queue,
    /// a list, a view).
    #[test]
    fn a_token_in_a_shared_copy_goes_with_its_last_reference_after_the_resource() {
        use std::sync::atomic::{AtomicU32, Ordering};
        struct Resource(std::sync::Arc<AtomicU32>);
        impl Drop for Resource {
            fn drop(&mut self) {
                // Let go of while the token still counts.
                assert_eq!(self.0.load(Ordering::Acquire), 1);
            }
        }
        struct HostCopy {
            _resource: Resource,
            _token: PoolToken,
        }
        let l = LetGo { stamp: 0, ..Default::default() };
        let copy = std::sync::Arc::new(HostCopy { _resource: Resource(l.live.clone()), _token: l.token() });
        // One reference to the retired queue, another kept by a view.
        let retired = copy.clone();
        drop(copy);
        drop(retired);
        assert!(l.free(u64::MAX));
        // The last reference falls outside the retired queue: the same.
        let copy = std::sync::Arc::new(HostCopy { _resource: Resource(l.live.clone()), _token: l.token() });
        let view = copy.clone();
        drop(copy);
        assert!(!l.free(u64::MAX));
        std::thread::spawn(move || drop(view)).join().unwrap();
        assert!(l.free(u64::MAX));
    }
}

#[cfg(test)]
mod bytes_in_common_tests {
    use super::{bytes_in_common, overlap};

    #[test]
    fn members_overlap_by_no_more_than_the_bytes_they_share_on_the_console() {
        // Two pages. Page A: member 0 has all 64 KiB, member 1 its first 16 KiB. Page B: member
        // 1 alone. Member 2 shares no byte with anyone (its own page).
        let a = vec![(0usize, 0usize, 0x10000usize), (1, 0, 0x4000)];
        let b = vec![(1usize, 0usize, 0x10000usize)];
        let c = vec![(2usize, 0usize, 0x8000usize)];
        // Host copies the size of the title's, but member 1's twice as large on the host.
        let sizes = [(0x10000u64, 0x10000u64), (0x28000, 0x14000), (0x8000, 0x8000)];
        let room = bytes_in_common([a, b, c].iter(), &sizes);
        // 16 KiB in common: 16 KiB of member 0's copy, 32 KiB of member 1's; the smaller.
        assert_eq!(room[0][1], 0x4000);
        assert_eq!(room[1][0], 0x4000);
        assert_eq!(room[0][2], 0);
        assert_eq!(room[2][1], 0);
        assert_eq!(overlap(0, 0x10000, 0xC000, 0x20000), 0x4000);
        assert_eq!(overlap(0, 0x10000, 0x10000, 0x20000), 0);
    }
}
