//! Workarounds for Intel Arc cards that change no translated program, each
//! on by default only on an Intel card under Windows (by the card's own
//! vendor id, `crate::realcard`; never under Wine) and off on every other
//! card, whose lists are recorded as before. Each has a switch that wins:
//! `0` off everywhere, on (`1`, or the switch's own words) on any card.
//!
//! What the reports of Arc B580 and B570 cards (driver `32.0.101.9175`) had:
//! the card stopped with a mesh pipeline still bound behind its draws; it
//! page-faulted in other running lists once command memory the title's
//! draws were recorded into was released, and in command memory past the
//! first 64 KiB piece of an allocator; the D3D12 runtime's background
//! shader work kept the driver's compiler busy for minutes and grew the
//! process until the compiler crashed. Hence:
//!
//! - `CLANCY_MESH_REST` ([`mesh_rest`]): a list that has a mesh pipeline
//!   bound gets a plain vertex pipeline (the rest pipeline, with an empty
//!   root signature) bound before anything but that pipeline's own mesh
//!   draws is recorded into it (`HostList::leave_mesh`). `draw` also draws
//!   one point outside the clip volume with it.
//! - `CLANCY_ALLOCATOR_PER_LIST` (`crate::allocators`): each host list on a
//!   command allocator of its own instead of the lists a thread records in a
//!   frame sharing one. Not on the A-series (Alchemist) by default: there it
//!   made the driver make and free memory at each list's reset, half the
//!   recording threads' time.
//! - `CLANCY_LIST_CUT` (`crate::list`): a title list goes on in a fresh host
//!   list once this many units were recorded into the current one, so that
//!   with an allocator a list none passes the first piece of its command
//!   memory. Not on the A-series by default (hundreds of host lists a frame
//!   left the card idle).
//! - `CLANCY_COMMAND_MEMORY` (`crate::list`): host lists and their
//!   allocators are never released during the run (the lists of a title list
//!   that is dropped included, and past the idle lists' caps).
//! - `CLANCY_D3D12_BACKGROUND` ([`set_host`]): the runtime's background
//!   shader work switched off (`ID3D12Device6::SetBackgroundProcessingMode`).
//!
//! None changes a translation, the shader cache's key or a pipeline's name.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_POINTLIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{Interface, s};

const INTEL: u32 = 0x8086;

/// The host card's vendor and device ids, and whether the host is native
/// Windows (not Wine), once the device is made ([`set_host`]); 0 before.
static VENDOR: AtomicU32 = AtomicU32::new(0);
static DEVICE: AtomicU32 = AtomicU32::new(0);
static NATIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the defaults go by: the host card, as [`set_host`] kept it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Card {
    /// An Intel card under native Windows.
    pub(crate) intel: bool,
    /// Of those, an A-series card (Alchemist) or the integrated Arc of the
    /// same architecture (Meteor Lake, Arrow Lake).
    pub(crate) alchemist: bool,
}

/// Whether an Intel adapter of `device` is Alchemist: the A-series cards
/// (`0x56xx`) and the integrated Arc graphics of Meteor Lake and Arrow
/// Lake (`0x7dxx`), the same architecture on the same driver.
fn alchemist_device(device: u32) -> bool {
    matches!(device & 0xff00, 0x5600 | 0x7d00)
}

/// [`Card`] of a host with `ids` (vendor, device), native Windows or not.
pub(crate) fn card_of(ids: Option<(u32, u32)>, native: bool) -> Card {
    match ids {
        Some((INTEL, device)) if native => Card { intel: true, alchemist: alchemist_device(device) },
        _ => Card::default(),
    }
}

/// The host card ([`Card`]); not Intel before the device is made.
pub(crate) fn card() -> Card {
    let vendor = VENDOR.load(Ordering::Relaxed);
    (vendor != 0)
        .then(|| card_of(Some((vendor, DEVICE.load(Ordering::Relaxed))), NATIVE.load(Ordering::Relaxed)))
        .unwrap_or_default()
}

/// An on/off switch `name` read from `value`: `Some(false)` for `0`, `off`,
/// `false` or `no`, `Some(true)` for `1`, `on`, `true`, `yes` or one of
/// `more` (the switch's own words), `None` when unset or empty; any other
/// value reads as unset, with a warning.
fn said(name: &str, value: Option<&str>, more: &[&str]) -> Option<bool> {
    let v = value?.trim();
    if v.is_empty() {
        return None;
    }
    let lower = v.to_ascii_lowercase();
    match lower.as_str() {
        "0" | "off" | "false" | "no" => Some(false),
        "1" | "on" | "true" | "yes" => Some(true),
        w if more.contains(&w) => Some(true),
        _ => {
            tracing::warn!("{name}: {v:?} is not a switch word; its default holds");
            None
        }
    }
}

/// Keeps the host card ([`card`]), when the device is made, and applies
/// `CLANCY_D3D12_BACKGROUND` to `device`; says once which of this module's
/// workarounds are on and why.
pub(crate) fn set_host(ids: Option<(u32, u32)>, native: bool, device: &ID3D12Device) {
    if let Some((vendor, id)) = ids {
        DEVICE.store(id, Ordering::Relaxed);
        NATIVE.store(native, Ordering::Relaxed);
        VENDOR.store(vendor, Ordering::Relaxed);
    }
    let card = card();
    if background_off_for(std::env::var("CLANCY_D3D12_BACKGROUND").ok().as_deref(), card) {
        // SAFETY: a plain call on a live device; no event or token is asked for.
        let done = device.cast::<ID3D12Device6>().and_then(|d| unsafe {
            d.SetBackgroundProcessingMode(
                D3D12_BACKGROUND_PROCESSING_MODE_DISABLE_PROFILING_BY_SYSTEM,
                D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
                None,
                None,
            )
        });
        match done {
            Ok(()) => tracing::info!("the D3D12 runtime's background shader work is off (CLANCY_D3D12_BACKGROUND)"),
            Err(e) => tracing::warn!(error = %e, "the D3D12 runtime's background shader work could not be switched off"),
        }
    }
    if card.intel {
        tracing::info!(
            alchemist = card.alchemist,
            mesh_rest = ?mesh_rest(),
            allocator_per_list = allocator_per_list(),
            list_cut = list_cut(),
            keep_command_memory = keep_command_memory(),
            "Intel card under Windows: its workarounds (CLANCY_MESH_REST, CLANCY_ALLOCATOR_PER_LIST, \
             CLANCY_LIST_CUT, CLANCY_COMMAND_MEMORY, CLANCY_D3D12_BACKGROUND; 0 turns one off)"
        );
    }
}

/// Whether the runtime's background shader work is switched off:
/// `CLANCY_D3D12_BACKGROUND` `0` switches it off and `1` leaves it on, on any
/// card; unset, off on an Intel card under Windows, on elsewhere.
fn background_off_for(env: Option<&str>, card: Card) -> bool {
    match said("CLANCY_D3D12_BACKGROUND", env, &[]) {
        Some(on) => !on,
        None => card.intel,
    }
}

/// What [`record_rest`] does (`CLANCY_MESH_REST`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MeshRest {
    Off,
    Bind,
    Draw,
}

/// [`MeshRest`] from `CLANCY_MESH_REST` (`0`/`off`, `1`/`on`/`bind`,
/// `2`/`draw`) and the card: `bind` on an Intel card under Windows, off
/// elsewhere.
fn mesh_rest_for(env: Option<&str>, card: Card) -> MeshRest {
    match env.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("2" | "draw") => MeshRest::Draw,
        Some("bind") => MeshRest::Bind,
        Some("") | None => {
            if card.intel {
                MeshRest::Bind
            } else {
                MeshRest::Off
            }
        }
        Some(v) => match said("CLANCY_MESH_REST", Some(v), &[]) {
            Some(true) => MeshRest::Bind,
            Some(false) => MeshRest::Off,
            None if card.intel => MeshRest::Bind,
            None => MeshRest::Off,
        },
    }
}

/// [`mesh_rest_for`] of this host: read at the first mesh pipeline bound,
/// after the device is made.
pub(crate) fn mesh_rest() -> MeshRest {
    static MODE: OnceLock<MeshRest> = OnceLock::new();
    *MODE.get_or_init(|| mesh_rest_for(std::env::var("CLANCY_MESH_REST").ok().as_deref(), card()))
}

/// Whether each host list takes a command allocator of its own
/// (`CLANCY_ALLOCATOR_PER_LIST`): a set value wins; unset, on an Intel card
/// under Windows that is not Alchemist.
fn allocator_per_list_for(env: Option<&str>, card: Card) -> bool {
    said("CLANCY_ALLOCATOR_PER_LIST", env, &[]).unwrap_or(card.intel && !card.alchemist)
}

/// [`allocator_per_list_for`] of this host, read once after the device is
/// made (before it, `false` without keeping the answer).
pub(crate) fn allocator_per_list() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if VENDOR.load(Ordering::Relaxed) == 0 {
        return false;
    }
    *ON.get_or_init(|| allocator_per_list_for(std::env::var("CLANCY_ALLOCATOR_PER_LIST").ok().as_deref(), card()))
}

/// The units after which a title list goes on in a fresh host list
/// (`CLANCY_LIST_CUT`, 0 never): a number set wins (`0` or a word that is no
/// number: never); unset, 256 on an Intel card under Windows that is not
/// Alchemist, else never.
fn list_cut_for(env: Option<&str>, card: Card) -> u32 {
    match env.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => v.parse::<u32>().unwrap_or(0),
        None if card.intel && !card.alchemist => 256,
        None => 0,
    }
}

/// [`list_cut_for`] of this host, read once after the device is made (0
/// before it, without keeping the answer).
pub(crate) fn list_cut() -> u32 {
    static UNITS: OnceLock<u32> = OnceLock::new();
    if VENDOR.load(Ordering::Relaxed) == 0 {
        return 0;
    }
    *UNITS.get_or_init(|| list_cut_for(std::env::var("CLANCY_LIST_CUT").ok().as_deref(), card()))
}

/// A recorded command's units against [`list_cut`]: 4 a draw or dispatch,
/// `CLANCY_LIST_CUT_MESH` (8 by default) a mesh dispatch, 1 any other call.
pub(crate) const UNITS_CALL: u32 = 1;
pub(crate) const UNITS_DRAW: u32 = 4;

/// The units of a mesh dispatch (`CLANCY_LIST_CUT_MESH`, a number above 0;
/// 8 by default).
pub(crate) fn units_mesh() -> u32 {
    static UNITS: OnceLock<u32> = OnceLock::new();
    *UNITS.get_or_init(|| units_mesh_from(std::env::var("CLANCY_LIST_CUT_MESH").ok().as_deref()))
}

fn units_mesh_from(env: Option<&str>) -> u32 {
    env.and_then(|v| v.trim().parse::<u32>().ok()).filter(|&n| n > 0).unwrap_or(8)
}

/// Whether host lists and their allocators are kept for the run
/// (`CLANCY_COMMAND_MEMORY`: `keep` or on, `release` or off): unset, kept on
/// an Intel card under Windows, released as before elsewhere.
fn keep_command_memory_for(env: Option<&str>, card: Card) -> bool {
    match env.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("release") => false,
        v => said("CLANCY_COMMAND_MEMORY", v, &["keep"]).unwrap_or(card.intel),
    }
}

/// [`keep_command_memory_for`] of this host, read once after the device is
/// made (`false` before it, without keeping the answer).
pub(crate) fn keep_command_memory() -> bool {
    static KEEP: OnceLock<bool> = OnceLock::new();
    if VENDOR.load(Ordering::Relaxed) == 0 {
        return false;
    }
    *KEEP.get_or_init(|| keep_command_memory_for(std::env::var("CLANCY_COMMAND_MEMORY").ok().as_deref(), card()))
}

/// Since the last frame line: mesh pipelines bound with the rest on, rest
/// pipelines bound, and of those with a draw ([`line`]).
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// A mesh pipeline was bound on a host list, with the rest on.
pub(crate) fn note_mesh_bind() {
    COUNTS[0].fetch_add(1, Ordering::Relaxed);
}

/// The mesh and rest pipelines bound a frame since the last call, for the
/// frame-rate line; `None` with the rest off or none bound.
pub(crate) fn line(frames: f64) -> Option<String> {
    let [mesh, rests, draws] = [0, 1, 2].map(|i| COUNTS[i].swap(0, Ordering::Relaxed) as f64 / frames.max(1.0));
    (mesh_rest() != MeshRest::Off && mesh + rests > 0.0).then(|| {
        format!(
            "mesh pipelines a frame (CLANCY_MESH_REST={:?}): {mesh:.1} bound, {rests:.1} rest pipelines bound \
             ({draws:.1} with a draw)",
            mesh_rest()
        )
    })
}

/// A vertex program alone, with an empty root signature; its one point is
/// outside the clip volume.
const REST_SOURCE: &str = r#"
[RootSignature("")]
float4 vs(uint id : SV_VertexID) : SV_Position { return float4(2, 2, 2, 1); }
"#;

/// The rest pipeline and its root signature.
struct Rest {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Rest {}
// SAFETY: as above.
unsafe impl Sync for Rest {}

/// The rest pipeline, made at its first use; `None` if it cannot be made
/// (said once: mesh pipelines then stay bound, as without the switch).
fn rest() -> Option<&'static Rest> {
    static REST: OnceLock<Option<Rest>> = OnceLock::new();
    REST.get_or_init(|| {
        let made = crate::host::host_if_initialized()
            .ok_or_else(windows::core::Error::empty)
            .and_then(|h| make_rest(&h.device));
        made.inspect_err(|e| tracing::warn!(error = %e, "no rest pipeline: mesh pipelines stay bound (CLANCY_MESH_REST)"))
            .ok()
    })
    .as_ref()
}

fn make_rest(device: &ID3D12Device) -> windows::core::Result<Rest> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the calls; the blob's
    // bytes live while it does, and the description's root signature
    // pointer while `root` does.
    unsafe {
        D3DCompile(
            REST_SOURCE.as_ptr().cast(),
            REST_SOURCE.len(),
            s!("mesh_rest"),
            None,
            None,
            s!("vs"),
            s!("vs_5_1"),
            0,
            0,
            &mut code,
            None,
        )?;
        let vs = code.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(vs.GetBufferPointer().cast::<u8>(), vs.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.GetBufferPointer(), BytecodeLength: vs.GetBufferSize() },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_POINT,
            NumRenderTargets: 0,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let pso = device.CreateGraphicsPipelineState(&desc)?;
        Ok(Rest { root, pso })
    }
}

/// Records the rest pipeline into `list` (with `draw`, also its root
/// signature and its clipped point, which set the list's topology). The
/// caller's draw state binds its pipeline again (`draw::State::rested`).
/// False if nothing was recorded.
pub(crate) fn record_rest(list: &ID3D12GraphicsCommandList) -> bool {
    let mode = mesh_rest();
    if mode == MeshRest::Off {
        return false;
    }
    let Some(rest) = rest() else { return false };
    // SAFETY: an open list and live objects.
    unsafe {
        // `bind` takes the mesh pipeline off with the pipeline alone: setting the root signature
        // too dozens of times a frame cost an A-series card its bind time.
        if mode == MeshRest::Draw {
            list.SetGraphicsRootSignature(&rest.root);
        }
        list.SetPipelineState(&rest.pso);
        if mode == MeshRest::Draw {
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_POINTLIST);
            list.DrawInstanced(1, 1, 0, 0);
        }
    }
    COUNTS[1].fetch_add(1, Ordering::Relaxed);
    if mode == MeshRest::Draw {
        COUNTS[2].fetch_add(1, Ordering::Relaxed);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const B580: Option<(u32, u32)> = Some((INTEL, 0xe20b));
    const A770: Option<(u32, u32)> = Some((INTEL, 0x56a0));
    const RX7800: Option<(u32, u32)> = Some((0x1002, 0x747e));
    const RTX4070: Option<(u32, u32)> = Some((0x10de, 0x2786));

    #[test]
    fn only_an_intel_card_under_windows_counts() {
        assert_eq!(card_of(B580, true), Card { intel: true, alchemist: false });
        assert_eq!(card_of(A770, true), Card { intel: true, alchemist: true });
        assert_eq!(card_of(Some((INTEL, 0x7d55)), true).alchemist, true, "Meteor Lake's integrated Arc");
        assert_eq!(card_of(Some((INTEL, 0x64a0)), true).alchemist, false, "Lunar Lake (Xe2)");
        assert_eq!(card_of(B580, false), Card::default(), "under Wine");
        assert_eq!(card_of(RX7800, true), Card::default());
        assert_eq!(card_of(RTX4070, true), Card::default());
        assert_eq!(card_of(None, true), Card::default());
    }

    #[test]
    fn every_default_is_off_on_amd_and_nvidia() {
        for card in [card_of(RX7800, true), card_of(RTX4070, true), card_of(B580, false)] {
            assert_eq!(mesh_rest_for(None, card), MeshRest::Off);
            assert!(!allocator_per_list_for(None, card));
            assert_eq!(list_cut_for(None, card), 0);
            assert!(!keep_command_memory_for(None, card));
            assert!(!background_off_for(None, card));
        }
    }

    #[test]
    fn battlemage_gets_all_alchemist_not_the_allocators_and_the_cut() {
        let b580 = card_of(B580, true);
        assert_eq!(mesh_rest_for(None, b580), MeshRest::Bind);
        assert!(allocator_per_list_for(None, b580));
        assert_eq!(list_cut_for(None, b580), 256);
        assert!(keep_command_memory_for(None, b580));
        assert!(background_off_for(None, b580));
        let a770 = card_of(A770, true);
        assert_eq!(mesh_rest_for(None, a770), MeshRest::Bind);
        assert!(!allocator_per_list_for(None, a770));
        assert_eq!(list_cut_for(None, a770), 0);
        assert!(keep_command_memory_for(None, a770));
        assert!(background_off_for(None, a770));
    }

    #[test]
    fn a_set_switch_wins_on_any_card() {
        let amd = card_of(RX7800, true);
        let b580 = card_of(B580, true);
        assert_eq!(mesh_rest_for(Some("bind"), amd), MeshRest::Bind);
        assert_eq!(mesh_rest_for(Some(" Draw "), amd), MeshRest::Draw);
        assert_eq!(mesh_rest_for(Some("2"), amd), MeshRest::Draw);
        assert_eq!(mesh_rest_for(Some("on"), amd), MeshRest::Bind);
        assert_eq!(mesh_rest_for(Some("0"), b580), MeshRest::Off);
        assert_eq!(mesh_rest_for(Some("x"), b580), MeshRest::Bind, "a word it does not know: the default");
        assert!(allocator_per_list_for(Some("1"), amd));
        assert!(!allocator_per_list_for(Some(" off "), b580));
        assert_eq!(list_cut_for(Some("128"), amd), 128);
        assert_eq!(list_cut_for(Some("0"), b580), 0);
        assert_eq!(list_cut_for(Some("x"), b580), 0, "no number: never");
        assert!(keep_command_memory_for(Some("keep"), amd));
        assert!(!keep_command_memory_for(Some("release"), b580));
        assert!(!keep_command_memory_for(Some("0"), b580));
        assert!(background_off_for(Some("0"), amd));
        assert!(!background_off_for(Some("1"), b580));
    }

    #[test]
    fn a_mesh_dispatch_counts_its_own_units() {
        assert_eq!(units_mesh_from(None), 8);
        assert_eq!(units_mesh_from(Some("12")), 12);
        assert_eq!(units_mesh_from(Some("0")), 8);
        assert_eq!(units_mesh_from(Some("x")), 8);
    }

    /// The rest pipeline is made on WARP and recorded into a list: the
    /// program compiles, the empty root signature and the point pipeline
    /// are accepted, and the list closes.
    #[test]
    fn the_rest_pipeline_is_made_and_records() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
        // SAFETY: plain DXGI and D3D12 calls on objects made here.
        unsafe {
            let Ok(adapter) = CreateDXGIFactory1::<IDXGIFactory4>().and_then(|f| f.EnumWarpAdapter::<IDXGIAdapter>()) else {
                eprintln!("no WARP adapter: skipped");
                return;
            };
            let mut device: Option<ID3D12Device> = None;
            if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).is_err() {
                eprintln!("no WARP device: skipped");
                return;
            }
            let device = device.expect("device");
            let rest = make_rest(&device).expect("the rest pipeline");
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("allocator");
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).expect("list");
            list.SetGraphicsRootSignature(&rest.root);
            list.SetPipelineState(&rest.pso);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_POINTLIST);
            list.DrawInstanced(1, 1, 0, 0);
            list.Close().expect("the list closes");
        }
    }
}
