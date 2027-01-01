//! The card this renderer draws with (`docs/PC_RENDER.md`, "The card"): which one, what it has to be able to do, its device.
//!
//! A console has one chip, and the game was built for it. A PC has any card or several, so what the game takes for granted is asked here, once and
//! before anything is made: a card that is not enough is named together with all it lacks.
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, PCSTR};

use super::{crash, crawl, cvv, driver_profile, renewed, sampler_places, streamline};
use crate::d3d::err;

/// What this renderer cannot do without, as far as a device says it can.
#[derive(Clone, Copy, Debug, Default)]
struct Can {
    /// Shader models, 0x66 and so on; the tiers of the rest.
    model: i32,
    binding: i32,
    tiles: i32,
    mesh: i32,
    rays: i32,
    barriers: bool,
    in_place: bool,
    /// Where a pixel lies in its triangle. (Programs for cards that may lack it are made without: `clancy_native_pack::set_card`.)
    barycentrics: bool,
}

/// What the device says about one group of what it can; noughts if it does not know the group.
///
/// # Safety
/// `T` is the structure for `group`.
unsafe fn asked<T: Default>(device: &ID3D12Device, group: D3D12_FEATURE) -> T {
    let mut said = T::default();
    // SAFETY: the caller's: a structure of the size the query writes.
    let known = unsafe { device.CheckFeatureSupport(group, (&raw mut said).cast(), size_of::<T>() as u32) }.is_ok();
    if known { said } else { T::default() }
}

/// AMD's cards by their kind: what their driver is spared goes by that ([`radeon`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Radeon {
    /// The RX 6000 cards, and those inside a processor of that time.
    Rdna2,
    /// The RX 7000 cards for sure.
    Rdna3,
    /// Every other.
    Later,
}

impl Radeon {
    /// By a card's maker and number. (`clancy_native_pack`'s `is_rdna2` has the same numbers.)
    fn of(vendor: u32, device: u32) -> Option<Radeon> {
        (vendor == 0x1002).then_some(match device {
            0x744c | 0x747e | 0x73f0 | 0x7480 | 0x7483 | 0x7499 | 0x749f => Radeon::Rdna3,
            0x73a0..=0x73ff | 0x7420..=0x743f | 0x163f | 0x1435 | 0x1681 | 0x164e | 0x13c0 | 0x1506 => Radeon::Rdna2,
            _ => Radeon::Later,
        })
    }
}

static RADEON: OnceLock<Option<Radeon>> = OnceLock::new();

/// Intel's cards by their kind, told apart as the classic renderer does (`clancy-gpu`, `arc.rs`): what their driver is spared goes by that ([`intel`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Intel {
    /// The Arc A series, and the graphics of a Core Ultra 100 or 200H on the same driver.
    First,
    /// Every other: the Arc B series, a Core Ultra 200V, and numbers nobody here knows.
    Other,
}

impl Intel {
    /// By a card's maker and number.
    fn of(vendor: u32, device: u32) -> Option<Intel> {
        (vendor == 0x8086).then_some(match device & 0xff00 {
            0x5600 | 0x7d00 => Intel::First,
            _ => Intel::Other,
        })
    }

    /// Whether it gets what only costs time on the first kind, which ran without.
    pub(super) fn careful(self) -> bool {
        self == Intel::Other
    }

    /// For what every kind gets.
    pub(super) fn any(self) -> bool {
        true
    }
}

static INTEL: OnceLock<Option<Intel>> = OnceLock::new();
static BLACKWELL: OnceLock<bool> = OnceLock::new();
static RDNA4: OnceLock<bool> = OnceLock::new();

#[cfg(test)]
thread_local! {
    /// What [`radeon`] says on this thread (tests).
    pub(super) static TEST_RADEON: std::cell::Cell<Option<Radeon>> = const { std::cell::Cell::new(None) };
    /// The same for [`intel`].
    pub(super) static TEST_INTEL: std::cell::Cell<Option<Intel>> = const { std::cell::Cell::new(None) };
}

/// Which of AMD's cards the renderer's is, if it is one. (Nobody's until there is one.)
pub(super) fn radeon() -> Option<Radeon> {
    #[cfg(test)]
    if let Some(kind) = TEST_RADEON.get() {
        return Some(kind);
    }
    RADEON.get().copied().flatten()
}

/// Whether the renderer's card is an NVIDIA RTX 50 (Blackwell) card.
pub(super) fn blackwell() -> bool {
    BLACKWELL.get().copied().unwrap_or(false)
}

/// Whether the renderer's card is an AMD RX 9000 (RDNA 4) card.
pub(super) fn rdna4() -> bool {
    RDNA4.get().copied().unwrap_or(false)
}

/// Which of Intel's cards the renderer's is, if it is one with Intel's own driver: not under Wine. (Nobody's until there is one.)
pub(super) fn intel() -> Option<Intel> {
    #[cfg(test)]
    if let Some(kind) = TEST_INTEL.get() {
        return Some(kind);
    }
    INTEL.get().copied().flatten()
}

/// Whether the renderer's card is one of AMD's with AMD's own driver: not under Wine.
fn radeon_under_windows() -> bool {
    radeon().is_some() && !crate::panels::on_wine()
}

/// Whether lists for a queue that only copies have barriers in them: the files' textures ([`super::files_card`]), and what the processor writes where that
/// goes by copies ([`super::carry`]). Not with AMD's own driver: a global one on such a queue is known to have stopped its cards (`0x887A0006`). What has to
/// be behind something else is in a list handed in after that one's then: Direct3D has all of the first be done and seen before the second begins.
/// `CLANCY_COPY_QUEUE_BARRIER` (`0`, `1`) says otherwise on any card.
pub(super) fn copy_barriers() -> bool {
    static ASKED: OnceLock<Option<String>> = OnceLock::new();
    copy_barriers_for(ASKED.get_or_init(|| std::env::var("CLANCY_COPY_QUEUE_BARRIER").ok()).as_deref(), radeon_under_windows())
}

/// [`copy_barriers`] with the switch saying `asked`, with AMD's own driver (`amds`) or not.
fn copy_barriers_for(asked: Option<&str>, amds: bool) -> bool {
    match asked.map(|word| word.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => false,
        Some("1" | "on" | "true" | "yes") => true,
        _ => !amds,
    }
}

/// Whether something Intel's driver is spared is on: what its switch says (`asked`: `0` or `off`, `1` or `on`), else what `usual` says of the
/// renderer's card. Never by itself with another maker's.
pub(super) fn for_intel(asked: Option<&str>, usual: fn(Intel) -> bool) -> bool {
    match asked.map(str::trim) {
        Some("0" | "off") => false,
        Some("1" | "on") => true,
        _ => intel().is_some_and(usual),
    }
}

impl Can {
    fn of(device: &ID3D12Device, vendor: u32) -> Can {
        // (This one says how much of what it is asked for there is.)
        let mut model = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_6 };
        // SAFETY: plain queries, each with the structure it is for.
        unsafe {
            let known = device.CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, (&raw mut model).cast(), size_of_val(&model) as u32).is_ok();
            let plain: D3D12_FEATURE_DATA_D3D12_OPTIONS = asked(device, D3D12_FEATURE_D3D12_OPTIONS);
            Can {
                model: if known { model.HighestShaderModel.0 } else { 0 },
                binding: plain.ResourceBindingTier.0,
                tiles: plain.TiledResourcesTier.0,
                mesh: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS7>(device, D3D12_FEATURE_D3D12_OPTIONS7).MeshShaderTier.0,
                rays: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>(device, D3D12_FEATURE_D3D12_OPTIONS5).RaytracingTier.0,
                barriers: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>(device, D3D12_FEATURE_D3D12_OPTIONS12).EnhancedBarriersSupported.as_bool(),
                in_place: cvv::there(device, vendor),
                barycentrics: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS3>(device, D3D12_FEATURE_D3D12_OPTIONS3).BarycentricsSupported.as_bool(),
            }
        }
    }

    fn lacks(&self) -> Vec<&'static str> {
        [
            (self.model >= D3D_SHADER_MODEL_6_6.0, "programs of shader model 6.6"),
            (self.binding >= D3D12_RESOURCE_BINDING_TIER_3.0, "room for a million views at once (resource binding tier 3)"),
            (self.tiles >= D3D12_TILED_RESOURCES_TIER_2.0, "memory filled in piece by piece (tiled resources tier 2)"),
            (self.mesh >= D3D12_MESH_SHADER_TIER_1.0, "mesh shaders"),
            (self.barriers, "enhanced barriers"),
        ]
        .into_iter()
        .filter(|(can, _)| !can)
        .map(|(_, what)| what)
        .collect()
    }
}

/// How much of ray tracing a device has (`D3D12_RAYTRACING_TIER_…`): from 1.1 on ordinary programs trace, from 1.0 on it builds structures.
pub(super) fn rays_of(device: &ID3D12Device) -> i32 {
    // SAFETY: a plain query with the structure it is for.
    unsafe { asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>(device, D3D12_FEATURE_D3D12_OPTIONS5) }.RaytracingTier.0
}

/// The card runs programs that trace rays. (`true` while there is none.)
pub(super) fn traces() -> bool {
    static TRACES: OnceLock<bool> = OnceLock::new();
    get().is_none_or(|c| *TRACES.get_or_init(|| rays_of(&c.device) >= D3D12_RAYTRACING_TIER_1_1.0))
}

pub(super) fn vrs_tier_of(device: &ID3D12Device) -> i32 {
    // SAFETY: a plain query with the structure it is for.
    unsafe { asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS6>(device, D3D12_FEATURE_D3D12_OPTIONS6) }.VariableShadingRateTier.0
}

/// Hardware Variable Rate Shading tier (`0` none, `1` per-draw, `2` image/combiner).
pub(super) fn vrs_tier() -> i32 {
    static TIER: OnceLock<i32> = OnceLock::new();
    get().map_or(0, |c| *TIER.get_or_init(|| vrs_tier_of(&c.device)))
}

/// The card has no memory but the PC's: it is one inside a processor. (`false` while there is none.)
pub(super) fn shares_memory() -> bool {
    get().is_some_and(|c| c.shares)
}

/// The memory of a card with `own` bytes. One that `shares` the PC's has a small corner of it by name (128 MiB on Intel's), and may use the `half` of the
/// PC's that Windows lets every card have: a third of the PC's counts, for the game needs the rest. (By the corner alone the game aimed for 43 MiB of
/// textures.)
fn memory_for(own: u64, half: u64, shares: bool) -> u64 {
    if shares { own.max(half / 3 * 2) } else { own }
}

/// `CLANCY_CARD_SIZE_MB`, for tests: a card with `own` bytes counts as one of so many MiB wherever its size decides something. It never counts as larger.
/// (`CLANCY_CARD_BUDGET_MB` alone limits what is used: the room for rays and all else that goes by [`small`] stays a large card's.)
fn counted_as(own: u64, said: Option<&str>) -> u64 {
    said.and_then(|v| v.trim().parse::<u64>().ok()).filter(|&mib| mib > 0).map_or(own, |mib| own.min(mib.saturating_mul(1 << 20)))
}

/// The card's device and the queue for graphics, once [`make`] has made them, and the bytes of memory it has.
pub(super) struct Card {
    pub(super) device: ID3D12Device,
    pub(super) graphics: ID3D12CommandQueue,
    pub(super) memory: u64,
    /// That is the PC's own ([`shares_memory`]).
    shares: bool,
    /// (Kept, so that the samplers keep their places.)
    _samplers: Vec<ID3D12RootSignature>,
    /// The same, met by a pipeline each ([`sampler_places::meet`]): kept for the same reason, and never let go.
    _met: Vec<sampler_places::Met>,
}

static CARD: OnceLock<Card> = OnceLock::new();

pub(super) fn get() -> Option<&'static Card> {
    CARD.get()
}

/// What this process has of the card's own memory, and how much it may have: what Windows gives it (beyond that, some of it is put
/// away elsewhere), or less if the player says so ([`super::limit`]).
pub(super) fn memory_used() -> Option<[u64; 2]> {
    memory_of(DXGI_MEMORY_SEGMENT_GROUP_LOCAL).map(|[used, room]| [used, super::limit::of(room)])
}

/// So much of what Windows gives us is left free, or the card's memory is short.
const SHORT: u64 = 768 << 20;
/// And so much more until it is not any longer: what goes back at once would else come and go from frame to frame.
const NOT_SHORT: u64 = SHORT + (256 << 20);
static IS_SHORT: AtomicBool = AtomicBool::new(false);
/// With less than this left there is no room even for what is about to be wanted.
const FULL: u64 = 256 << 20;
static IS_FULL: AtomicBool = AtomicBool::new(false);

/// Until when it counts as short whatever Windows says: memory was refused ([`again`]).
static REFUSED: Mutex<Option<Instant>> = Mutex::new(None);

/// A frame ended: whether the card's memory is short is looked at anew.
pub(super) fn look() {
    let refused = REFUSED.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|until| Instant::now() < until);
    let was = IS_SHORT.load(Relaxed);
    let there = memory_used();
    IS_SHORT.store(refused || there.is_some_and(|[used, room]| is_short(was, used, room)), Relaxed);
    IS_FULL.store(refused || there.is_some_and(|[used, room]| is_full(used, room)), Relaxed);
}

fn is_full(used: u64, room: u64) -> bool {
    used + FULL > room
}

fn is_short(was: bool, used: u64, room: u64) -> bool {
    used + if was { NOT_SHORT } else { SHORT } > room
}

/// Makes something that takes memory of the card's. If there is none to be had, `give` gives back what nobody uses and it is tried once more; all
/// others give back theirs in the next frames. (`CLANCY_NATIVE_MEMORY_AGAIN=0`: once is enough.)
pub(super) fn again<T>(mut make: impl FnMut() -> windows::core::Result<T>, give: impl FnOnce()) -> windows::core::Result<T> {
    static ON: OnceLock<bool> = OnceLock::new();
    static SAID: AtomicU32 = AtomicU32::new(0);
    // (No memory; the same of Windows; no more that Windows could promise.)
    const NONE: [u32; 3] = [0x8007_000e, 0x8007_0008, 0x8007_05af];
    let first = make();
    let Err(why) = &first else { return first };
    let on = || *ON.get_or_init(|| !std::env::var("CLANCY_NATIVE_MEMORY_AGAIN").is_ok_and(|v| matches!(v.trim(), "0" | "off")));
    if !NONE.contains(&(why.code().0 as u32)) || !on() {
        return first;
    }
    *REFUSED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + KEPT);
    IS_SHORT.store(true, Relaxed);
    give();
    let second = make();
    if SAID.fetch_add(1, Relaxed) < 8 {
        let memory = memory().map_or(String::new(), |memory| format!("; {}", memory_line(memory)));
        tracing::warn!("PC renderer: memory was refused ({why}); tried once more: {}{memory}", if second.is_ok() { "there" } else { "refused again" });
    }
    second
}

/// Whether the card's memory is short: what is only kept for the next one who might want it goes back at once then.
pub(super) fn short() -> bool {
    IS_SHORT.load(Relaxed)
}

/// Whether this is a small-VRAM card (<= 9 GiB, e.g. 8 GB GPUs).
pub(super) fn small() -> bool {
    get().is_some_and(|c| c.memory <= 9 << 30)
}

/// Whether empty heaps for buffers are too much to keep. A card with little memory gives them back as soon as it is [`short`];
/// a larger card keeps them until it is all but full.
pub(super) fn no_stock() -> bool {
    no_stock_with(small(), short(), IS_FULL.load(Relaxed))
}

fn no_stock_with(small: bool, short: bool, full: bool) -> bool {
    if small { short } else { full }
}

/// What is kept for so long with nothing in it is not wanted any more.
const KEPT: Duration = Duration::from_secs(5);

/// Whether memory nothing has been in since then goes back to the card. (By the clock and not by frames alone: those are longest when there is not
/// enough memory.)
pub(super) fn is_done_with(since: Instant) -> bool {
    short() || since.elapsed() >= KEPT
}

/// As [`is_done_with`], for empty buffer heap stock: a larger card keeps its stock until it is all but full ([`no_stock`]).
pub(super) fn stock_done_with(since: Instant) -> bool {
    no_stock() || since.elapsed() >= KEPT
}

/// This memory of the card's is to stay there when there is not enough for everybody. Windows puts away what counts least, and what it put away lies
/// in ordinary memory then, which the card reads fifty times slower, long after there is room again. By itself it holds textures that are drawn to
/// above all the rest; what a frame cannot do without comes to them or above them (`above`), and the textures of the files are the first to go.
pub(super) fn stays(device: &ID3D12Device, heap: &ID3D12Heap, above: bool) {
    let how = if above { D3D12_RESIDENCY_PRIORITY_MAXIMUM } else { D3D12_RESIDENCY_PRIORITY_HIGH };
    // SAFETY: a live heap; both lists live for the call. (If it fails the heap counts as others do.)
    let _ = unsafe { device.cast::<ID3D12Device1>().and_then(|d| d.SetResidencyPriority(1, &heap.cast().ok(), &how)) };
}

/// The same, above the rest, for a buffer that has memory of its own. (Never for one in a heap: Windows takes the device away for that. There it is the heap: [`stays`].)
pub(super) fn stays_whole(device: &ID3D12Device, buffer: &ID3D12Resource) {
    // SAFETY: a live buffer with memory of its own; both lists live for the call. (If it fails the buffer counts as others do.)
    let _ = unsafe { device.cast::<ID3D12Device1>().and_then(|d| d.SetResidencyPriority(1, &buffer.cast().ok(), &D3D12_RESIDENCY_PRIORITY_MAXIMUM)) };
}

/// Lowers a heap's residency priority so Windows evicts streamed textures before active render targets, UAVs, or ray structures.
pub(super) fn yields(device: &ID3D12Device, heap: &ID3D12Heap) {
    let how = D3D12_RESIDENCY_PRIORITY_LOW;
    // SAFETY: a live heap; both lists live for the call.
    let _ = unsafe { device.cast::<ID3D12Device1>().and_then(|d| d.SetResidencyPriority(1, &heap.cast().ok(), &how)) };
}

/// The bytes in the card's memory, how many there is room for, and how many lie beside it: ordinary memory the card reads, slowly. Some are there on
/// purpose, and what was put away for want of room comes on top.
pub(super) fn memory() -> Option<[u64; 3]> {
    let ([used, room], [beside, _]) = (memory_used()?, memory_of(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL)?);
    Some([used, room, beside])
}

/// [`memory`] in a few words, for the log.
pub(super) fn memory_line([used, room, beside]: [u64; 3]) -> String {
    let strayed = super::strayed::bytes();
    let moved = if strayed < super::strayed::WORTH_A_WORD { String::new() } else { format!(" ({} MiB of the card's moved out by Windows)", strayed >> 20) };
    format!("{} of {} MiB on the card, {} beside it{moved}", used >> 20, room >> 20, beside >> 20)
}

/// Filters out a zero DXGI video-memory budget so transient driver/OS misses do not mark VRAM as full.
pub(super) fn valid_budget(room: u64) -> Option<u64> {
    (room != 0).then_some(room)
}

/// What this process has of one kind of memory, and what Windows gives it.
fn memory_of(kind: DXGI_MEMORY_SEGMENT_GROUP) -> Option<[u64; 2]> {
    static ADAPTER: OnceLock<Option<IDXGIAdapter3>> = OnceLock::new();
    let device = &get()?.device;
    // SAFETY: plain creations and questions.
    let adapter = ADAPTER.get_or_init(|| unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        factory.EnumAdapterByLuid(device.GetAdapterLuid()).ok()
    });
    let mut said = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: as above.
    unsafe { adapter.as_ref()?.QueryVideoMemoryInfo(0, kind, &mut said) }.ok()?;
    let room = if kind == DXGI_MEMORY_SEGMENT_GROUP_LOCAL { valid_budget(said.Budget)? } else { said.Budget };
    Some([said.CurrentUsage, room])
}

/// The cards of this PC, the one Windows (or the player, in its settings) wants for a game first.
fn cards() -> Result<Vec<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)>, String> {
    // SAFETY: plain creations and queries.
    unsafe {
        let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(err("the list of graphics cards"))?;
        let all = (0..).map_while(|i| factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).ok());
        Ok(all
            .filter_map(|card| card.GetDesc1().ok().map(|said| (card, said)))
            // (Windows lists a program that draws on the processor among them.)
            .filter(|(_, said)| said.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .collect())
    }
}

/// The card the player chose, by its number among [`listed`]; nought: none.
static CHOSEN: AtomicUsize = AtomicUsize::new(0);
/// The same for another process that is to use the same one.
pub(super) const CHOSEN_BY: &str = "CLANCY_ADAPTER";

pub(super) fn choose(which: Option<usize>) {
    CHOSEN.store(which.unwrap_or(0), Relaxed);
}

/// What another process is told of it.
pub(super) fn chosen() -> Option<String> {
    Some(CHOSEN.load(Relaxed)).filter(|&n| n > 0).map(|n| format!("#{n}"))
}

/// Of cards with these names and this much memory, the places of those a player can choose: each name once, and none that has next to nothing of its
/// own while another has. (From Clancy's `adapter.rs`, GPL-3.0-or-later.)
fn listed(cards: &[(String, u64)]) -> Vec<usize> {
    const ENOUGH: u64 = 2 << 30;
    let first = |i: usize| cards[..i].iter().all(|(name, _)| *name != cards[i].0);
    let large: Vec<_> = (0..cards.len()).filter(|&i| cards[i].1 >= ENOUGH && first(i)).collect();
    if large.is_empty() { (0..cards.len()).filter(|&i| first(i)).collect() } else { large }
}

fn named(cards: &[(IDXGIAdapter1, DXGI_ADAPTER_DESC1)]) -> Vec<(String, u64)> {
    cards.iter().map(|(_, said)| (name_of(said), said.DedicatedVideoMemory as u64)).collect()
}

fn name_of(said: &DXGI_ADAPTER_DESC1) -> String {
    String::from_utf16_lossy(&said.Description).trim_end_matches('\0').to_owned()
}

pub(super) fn names() -> Vec<String> {
    let all = cards().map(|cards| named(&cards)).unwrap_or_default();
    listed(&all).into_iter().map(|i| all[i].0.clone()).collect()
}

/// The cards in the order they are tried: the chosen one first.
fn in_turn() -> Result<Vec<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)>, String> {
    let mut all = cards()?;
    // (The process that compiles has no settings: it is told.)
    let told = || std::env::var(CHOSEN_BY).ok()?.trim().trim_start_matches('#').parse().ok();
    let which = Some(CHOSEN.load(Relaxed)).filter(|&n| n > 0).or_else(told);
    if let Some(which) = which {
        let place = which.checked_sub(1).and_then(|n| listed(&named(&all)).get(n).copied());
        match place {
            Some(i) => all[..=i].rotate_right(1),
            None => tracing::warn!("PC renderer: there is no card #{which} on this PC: Windows' choice draws"),
        }
    }
    Ok(all)
}

/// The memory of the card that will draw, before it is made (0: nobody says).
pub(super) fn memory_of_the_first() -> u64 {
    in_turn().ok().and_then(|all| all.first().map(|(_, said)| said.DedicatedVideoMemory as u64)).unwrap_or(0)
}

/// What is to watch over the device has to be there before it: the debug layer (`CLANCY_D3D12_DEBUG`) and the record of what the card was at when
/// it stopped (`CLANCY_D3D12_DRED`, [`crash`]). Both cost speed.
fn watched() {
    // SAFETY: plain calls, before there is a device.
    unsafe {
        if std::env::var_os("CLANCY_D3D12_DEBUG").is_some() {
            let mut layer: Option<ID3D12Debug> = None;
            match D3D12GetDebugInterface(&mut layer) {
                Ok(()) => layer.iter().for_each(|l| l.EnableDebugLayer()),
                Err(e) => tracing::warn!(error = %e, "PC renderer: there is no debug layer of Direct3D on this PC (CLANCY_D3D12_DEBUG)"),
            }
        }
        if crash::watched() {
            let mut record: Option<ID3D12DeviceRemovedExtendedDataSettings> = None;
            match D3D12GetDebugInterface(&mut record) {
                Ok(()) => record.iter().for_each(|r| {
                    if crash::on() {
                        r.SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                    }
                    r.SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                    tracing::info!("PC renderer: Windows writes down what the card does, for a crash of it (CLANCY_D3D12_DRED)");
                }),
                Err(e) => tracing::warn!(error = %e, "PC renderer: there is no record of what the card does (CLANCY_D3D12_DRED)"),
            }
        }
    }
}

/// A message of the debug layer's without its numbers: one says the same of many objects.
fn kind(text: &str) -> String {
    let number = |word: &str| word.starts_with("0x") || word.bytes().all(|c| c.is_ascii_digit());
    text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !number(word)).collect::<Vec<_>>().join(" ")
}

/// What the debug layer says goes into the log: what it says of many objects for the first two of them, and so many different things at the most.
fn hear(device: &ID3D12Device) {
    const TIMES: usize = 2;
    const KINDS: usize = 500;
    unsafe extern "system" fn said(_: D3D12_MESSAGE_CATEGORY, severity: D3D12_MESSAGE_SEVERITY, id: D3D12_MESSAGE_ID, text: PCSTR, _: *mut c_void) {
        static HEARD: Mutex<BTreeMap<(i32, String), usize>> = Mutex::new(BTreeMap::new());
        if severity.0 > D3D12_MESSAGE_SEVERITY_WARNING.0 {
            return;
        }
        // SAFETY: the layer's text, there until this returns.
        let text = unsafe { text.to_string() }.unwrap_or_default();
        let mut heard = HEARD.lock().unwrap_or_else(PoisonError::into_inner);
        let kinds = heard.len();
        let times = heard.entry((id.0, kind(&text))).or_default();
        *times += 1;
        if *times <= TIMES && kinds < KINDS {
            drop(heard);
            // (It also has something to say while a thread goes, which can write no log any more.)
            let _ = std::panic::catch_unwind(|| tracing::warn!("PC renderer: Direct3D's debug layer ({}): {text}", id.0));
        }
    }
    if std::env::var_os("CLANCY_D3D12_DEBUG").is_some()
        && let Ok(messages) = device.cast::<ID3D12InfoQueue1>()
    {
        let mut kept = 0;
        // SAFETY: a function that is always there.
        let heard = unsafe { messages.RegisterMessageCallback(Some(said), D3D12_MESSAGE_CALLBACK_FLAG_NONE, std::ptr::null_mut(), &mut kept) };
        tracing::info!("PC renderer: Direct3D's debug layer watches{}", if heard.is_ok() { "; what it says stands here" } else { "" });
    }
}

/// `D3D12_ERROR_INVALID_REDIST`: the runtime that the program names is not where it says.
const NO_RUNTIME: i32 = 0x887E_0003_u32 as i32;

fn device_of(card: &IDXGIAdapter1) -> Result<ID3D12Device, String> {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a plain creation.
    unsafe { D3D12CreateDevice(card, D3D_FEATURE_LEVEL_12_0, &mut device) }.map_err(|e| {
        let why = err("no Direct3D 12 device")(e.clone());
        // (The program names the runtime it wants: `system::program`.)
        if e.code().0 == NO_RUNTIME { format!("{why} (the folder D3D12 with Microsoft's D3D12Core.dll belongs beside the program)") } else { why }
    })?;
    device.ok_or_else(|| "no Direct3D 12 device".into())
}

/// Makes the device of the first card that can do all it takes. An error says what each card lacks. Call once.
pub(super) fn make() -> Result<(), String> {
    watched();
    cvv::ask_windows();
    let mut refused = Vec::new();
    for (card, said) in in_turn()? {
        let name = name_of(&said);
        if said.VendorId == driver_profile::NVIDIA {
            driver_profile::ask_for_room(said.DedicatedVideoMemory as u64);
        }
        // (It has to be there before the device.)
        streamline::before_device(&said, &name);
        let device = match device_of(&card) {
            Ok(device) => device,
            Err(why) => {
                refused.push(format!("{name}: {why}"));
                continue;
            }
        };
        // SAFETY: a plain query.
        let driver = unsafe { card.CheckInterfaceSupport(&IDXGIDevice::IID) }.unwrap_or(0) as u64;
        let version = (0..4).rev().map(|i| (driver >> (16 * i) & 0xffff).to_string()).collect::<Vec<_>>().join(".");
        crawl::before(&name, &version, said.VendorId == driver_profile::NVIDIA);
        let can = Can::of(&device, said.VendorId);
        crawl::chosen(can.in_place);
        let lacks = can.lacks();
        if !lacks.is_empty() {
            refused.push(format!("{name} does not have {}", lacks.join(", ")));
            continue;
        }
        if !can.in_place && !crawl::by_copies() {
            tracing::warn!(
                "PC renderer: the processor cannot write {name}'s memory in place (is Resizable BAR on in the computer's firmware?): what it writes goes there \
                 by copies, and small things are read over the bus, which is slower{}",
                cvv::advice(said.VendorId)
            );
        }
        hear(&device);
        if said.VendorId == 0x1002 {
            super::drivers_own::stays();
        }
        // (What the game's heaps are made of is opened from here on, before the game has it.)
        crate::system::pieces::open_with(&device)?;
        // (Before anything else is made with the device.)
        let samplers = sampler_places::take(&device)?;
        let met = if said.VendorId == driver_profile::NVIDIA && crate::panels::on_wine() {
            let began = std::time::Instant::now();
            let met = sampler_places::meet(&device, &samplers).inspect_err(|e| tracing::warn!("PC renderer: the samplers are not met in their order: {e}"));
            let met = met.unwrap_or_default();
            tracing::info!("PC renderer: {} samplers met first, by a pipeline each, in {} ms (NVIDIA under Wine)", met.len(), began.elapsed().as_millis());
            met
        } else {
            Vec::new()
        };
        // SAFETY: plain creations and queries.
        let graphics: ID3D12CommandQueue = unsafe {
            match streamline::device_made(&device) {
                Some(queue) => queue,
                None => device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                    .map_err(err("the queue for graphics"))?,
            }
        };
        tracing::info!("PC renderer: the card: {name}, {} MiB, driver {version}; {can:x?}", said.DedicatedVideoMemory >> 20);
        renewed::drawn_with(said.VendorId, &name, driver, crate::panels::on_wine());
        if let Some(kind) = *RADEON.get_or_init(|| Radeon::of(said.VendorId, said.DeviceId)) {
            tracing::info!("PC renderer: one of AMD's cards ({kind:?}, {:#06x}): made for with the care its driver wants", said.DeviceId);
        }
        if !copy_barriers() {
            tracing::info!("PC renderer: copies that build on one another are handed in one after the other, with no barrier (CLANCY_COPY_QUEUE_BARRIER)");
        }
        let _ = RDNA4.get_or_init(|| said.VendorId == 0x1002 && matches!(said.DeviceId, 0x7500..=0x75ff));
        if let Some(kind) = *INTEL.get_or_init(|| Intel::of(said.VendorId, said.DeviceId).filter(|_| !crate::panels::on_wine())) {
            tracing::info!("PC renderer: one of Intel's cards ({kind:?}, {:#06x}): made for with the care its driver wants", said.DeviceId);
        }
        if *BLACKWELL.get_or_init(|| said.VendorId == 0x10DE && super::mfg::classify_adapter_description(&name) == super::mfg::Arch::Blackwell) {
            tracing::info!("PC renderer: NVIDIA Blackwell (RTX 50) detected: glass pass aad44729dfb5ab59 left out by default (CLANCY_RTX50_SKIP_GLASS=0 keeps it)");
        }
        // SAFETY: a plain query with the structure it is for.
        let shares = unsafe { asked::<D3D12_FEATURE_DATA_ARCHITECTURE>(&device, D3D12_FEATURE_ARCHITECTURE) }.UMA.as_bool();
        let whole = memory_for(said.DedicatedVideoMemory as u64, said.SharedSystemMemory as u64, shares);
        let memory = counted_as(whole, std::env::var("CLANCY_CARD_SIZE_MB").ok().as_deref());
        if memory != whole {
            tracing::warn!("PC renderer: the card counts as one of {} MiB (CLANCY_CARD_SIZE_MB)", memory >> 20);
        }
        if shares {
            tracing::info!("PC renderer: the card shares the PC's memory: {} MiB of it count as the card's", memory >> 20);
        }
        let _ = CARD.set(Card { device, graphics, memory, shares, _samplers: samplers, _met: met });
        return Ok(());
    }
    Err(if refused.is_empty() { "this PC has no graphics card".into() } else { refused.join("; ") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intels_cards_are_told_apart() {
        let of = |device| Intel::of(0x8086, device);
        assert_eq!([0x56a0, 0x56a5, 0x7d55].map(of), [Some(Intel::First); 3], "an A770, an A380, a Core Ultra 7 155H");
        assert_eq!([0xe20b, 0x64a0, 0x9a49, 0xb080].map(of), [Some(Intel::Other); 4], "a B580, a Core Ultra 7 258V, and what is not known here");
        assert!([0x10de, 0x1002, 0x1414, 0].iter().all(|&maker| Intel::of(maker, 0xe20b).is_none()));
    }

    #[test]
    fn a_card_counts_as_a_smaller_one_when_asked_and_never_as_a_larger() {
        const GIB: u64 = 1 << 30;
        let of = |said| counted_as(16 * GIB, said);
        assert_eq!([None, Some(""), Some("0"), Some("many"), Some("-1")].map(of), [16 * GIB; 5]);
        assert_eq!([Some("8192"), Some(" 6144 "), Some("32768"), Some("18446744073709551615")].map(of), [8 * GIB, 6 * GIB, 16 * GIB, 16 * GIB]);
    }

    #[test]
    fn a_card_is_short_until_there_is_some_more_room() {
        const MIB: u64 = 1 << 20;
        let room = 7000 * MIB;
        let with_left = |was, left| is_short(was, room - left, room);
        assert_eq!([with_left(false, SHORT), with_left(false, SHORT - 1)], [false, true]);
        assert_eq!([with_left(true, SHORT), with_left(true, NOT_SHORT - 1), with_left(true, NOT_SHORT)], [true, true, false]);
    }

    #[test]
    fn a_card_inside_a_processor_has_a_part_of_the_pcs_memory() {
        const GIB: u64 = 1 << 30;
        assert_eq!(memory_for(8 * GIB, 16 * GIB, false), 8 * GIB, "a card with its own");
        assert_eq!(memory_for(GIB / 8, 15 * GIB, true), 10 * GIB);
        assert_eq!(memory_for(8 * GIB, 6 * GIB, true), 8 * GIB, "what the player set aside for it counts");
    }

    #[test]
    fn memory_that_is_refused_is_asked_for_once_more() {
        use windows::Win32::Foundation::{E_INVALIDARG, E_OUTOFMEMORY};
        let tries = |errors: &[windows::core::HRESULT]| {
            let (mut n, mut gave) = (0, 0);
            let make = || {
                n += 1;
                errors.get(n - 1).map_or(Ok(n), |&e| Err(e.into()))
            };
            let made = again(make, || gave += 1).ok();
            (made, n, gave)
        };
        assert_eq!(tries(&[]), (Some(1), 1, 0));
        assert_eq!(tries(&[E_INVALIDARG]), (None, 1, 0), "that is no want of memory");
        assert_eq!(tries(&[E_OUTOFMEMORY]), (Some(2), 2, 1));
        assert_eq!(tries(&[E_OUTOFMEMORY, E_OUTOFMEMORY]), (None, 2, 1), "twice and no more");
        *REFUSED.lock().unwrap() = None;
        look();
    }

    #[test]
    fn a_card_that_is_not_enough_is_told_all_it_lacks() {
        assert_eq!(Can::default().lacks().len(), 5);
        let enough = Can { model: 0x66, binding: 3, tiles: 2, mesh: 10, rays: 11, barriers: true, in_place: true, barycentrics: true };
        assert_eq!(enough.lacks(), Vec::<&str>::new());
        assert_eq!(Can { mesh: 0, barriers: false, ..enough }.lacks().iter().map(|l| &l[..6]).collect::<Vec<_>>(), ["mesh s", "enhanc"]);
        assert!([0, 10].iter().all(|&rays| Can { rays, ..enough }.lacks().is_empty()), "with ray tracing off");
        assert!(Can { barycentrics: false, ..enough }.lacks().is_empty(), "programs are made without");
        assert!(Can { in_place: false, ..enough }.lacks().is_empty(), "what the processor writes goes by copies there");
    }

    #[test]
    fn a_player_chooses_among_real_cards() {
        let of = |all: &[(&str, u64)]| listed(&all.iter().map(|&(name, gib)| (name.to_owned(), gib << 30)).collect::<Vec<_>>());
        assert_eq!(of(&[("large", 16), ("in the processor", 0), ("small", 8), ("large", 16)]), [0, 2]);
        assert_eq!(of(&[("in the processor", 0)]), [0]);
        assert!(of(&[]).is_empty());
    }

    #[test]
    fn amds_cards_are_told_apart() {
        let of = |device| Radeon::of(0x1002, device);
        assert_eq!([0x73df, 0x73ff, 0x73ef].map(of), [Some(Radeon::Rdna2); 3]);
        assert_eq!([0x744c, 0x73f0].map(of), [Some(Radeon::Rdna3); 2]);
        assert_eq!([0x7550, 0x7590, 0x15bf].map(of), [Some(Radeon::Later); 3]);
        assert_eq!(Radeon::of(0x10de, 0x73df), None);
    }

    /// By itself every kind of AMD's cards and no other.
    #[test]
    fn lists_of_copies_have_no_barriers_with_amds_driver_or_as_the_switch_says() {
        let said = |asked| [false, true].map(|amds| copy_barriers_for(asked, amds));
        for none in [None, Some(""), Some("?")] {
            assert_eq!(said(none), [true, false], "{none:?}");
        }
        for off in ["0", " off ", "False", "NO"] {
            assert_eq!(said(Some(off)), [false; 2], "{off:?}");
        }
        for on in ["1", " on ", "True", "YES"] {
            assert_eq!(said(Some(on)), [true; 2], "{on:?}");
        }
        assert!(!radeon_under_windows(), "no card of AMD's");
        TEST_INTEL.set(Some(Intel::Other));
        assert!(!radeon_under_windows(), "one of Intel's");
        TEST_INTEL.set(None);
        for card in [Radeon::Rdna2, Radeon::Rdna3, Radeon::Later] {
            TEST_RADEON.set(Some(card));
            assert!(radeon_under_windows(), "{card:?}");
        }
        TEST_RADEON.set(None);
    }

    #[test]
    fn zero_dxgi_budget_is_ignored() {
        assert_eq!(valid_budget(0), None);
        assert_eq!(valid_budget(8192 << 20), Some(8192 << 20));
    }

    #[test]
    fn what_is_said_of_many_objects_is_one_kind() {
        let said = |object, slot| kind(&format!("ID3D12Device::CreateView: Resource (0x{object:016X}:'window {object:#x}') in slot {slot} is no 2D texture"));
        assert_eq!(said(0x255_B8B8_5D10_u64, 7), said(0x9, 341_573));
        assert_ne!(said(9, 7), kind("ID3D12Device::CreateView: Resource (0x9:'window 0x9') in slot 7 is no 3D texture"));
    }

    #[test]
    fn the_card_the_tests_draw_with_is_enough() {
        if crate::render::testgpu::Gpu::get().is_none() {
            return;
        }
        let all = cards().unwrap();
        let enough = all.iter().any(|(card, _)| device_of(card).is_ok_and(|device| Can::of(&device, 0).lacks().is_empty()));
        assert!(enough, "{:?}", all.iter().map(|(card, _)| device_of(card).map(|d| Can::of(&d, 0))).collect::<Vec<_>>());
    }
}
