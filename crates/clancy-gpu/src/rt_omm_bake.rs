//! Runtime GPU opacity-micromap (OMM) alpha-slice bake pass for DXR 1.2.
//!
//! - **Persistent `BakeWorker`**: reuses one private `ID3D12CommandQueue`,
//!   `ID3D12CommandAllocator`, `ID3D12GraphicsCommandList4`, `ID3D12Fence`, and
//!   Win32 event handle across standalone test bakes.
//! - **Inline `HostList` recording**: records compute dispatches and OMM array
//!   builds inline before BLAS builds (`record_prepared_on_host`), avoiding
//!   secondary-queue stalls.
//! - **VRAM reclamation**: transient `inputs_slab` (`out_data` + `out_descs`) and
//!   `scratch_slab` drop as soon as the recording list resets/retires; only
//!   `array` and `out_indices` remain linked with the BLAS.
//! - **Content-hashed DXIL cache**: avoids spawning `dxc.exe` on repeat runs.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use clancy_shader::emit::omm::{self, Format, d3d12 as ommd};
use clancy_shader::emit::omm_bake::{self, BakeConstants, OMM_BAKE_THREADS};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

/// Maximum per-vertex-VA alpha sources retained in `VERTEX_SOURCES`.
const MAX_VERTEX_SOURCES: usize = 16384;

/// Default maximum deferred BLAS rebuilds drained per frame.
#[allow(dead_code)]
const DEFAULT_REBUILD_BUDGET: usize = 4;

/// Maximum entries retained in the diagnostic draw-buffer span tracker.
const MAX_OBSERVED_DRAW_BUFFERS: usize = 4096;

/// What a BLAS geometry linked with a baked opacity micromap array retains.
#[derive(Clone)]
pub(crate) struct OmmLink {
    pub array: ID3D12Resource,
    pub linkage: ommd::Linkage,
    #[allow(dead_code)]
    keep: Vec<ID3D12Resource>,
}

impl OmmLink {
    pub(crate) fn new(array: ID3D12Resource, linkage: ommd::Linkage, keep: Vec<ID3D12Resource>) -> Self {
        Self { array, linkage, keep }
    }
}

// SAFETY: COM resources are free-threaded; `Linkage` contains GPU VAs and POD fields only.
unsafe impl Send for OmmLink {}
// SAFETY: same as `Send`.
unsafe impl Sync for OmmLink {}

static OMMS: Mutex<Option<HashMap<(u64, u32), OmmLink>>> = Mutex::new(None);

/// Links (or clears) a baked `OmmLink` for `(dest, geometry)`.
pub(crate) fn link_omm(dest: u64, geometry: u32, link: Option<OmmLink>) {
    let mut guard = OMMS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    match link {
        Some(l) => {
            map.insert((dest, geometry), l);
            omm::note_linked();
        }
        None => {
            map.remove(&(dest, geometry));
        }
    }
}

/// Returns a cloned `OmmLink` linked to `(dest, geometry)`, if any.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn omm_of(dest: u64, geometry: u32) -> Option<OmmLink> {
    let guard = OMMS.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref()?.get(&(dest, geometry)).cloned()
}

/// Returns whether `(dest, geometry)` currently has a linked `OmmLink`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn has_omm(dest: u64, geometry: u32) -> bool {
    omm_of(dest, geometry).is_some()
}

/// Clears all linked OMM entries for evicted/destroyed BLAS `dest` (keeping
/// retired links alive inside `retired` until GPU work finishes if needed).
#[allow(dead_code)]
pub(crate) fn take_blas_omms(dest: u64, retired: &mut Vec<OmmLink>) {
    let mut guard = OMMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = guard.as_mut() else { return };
    let keys: Vec<(u64, u32)> = map.keys().copied().filter(|&(d, _)| d == dest).collect();
    for k in keys {
        if let Some(l) = map.remove(&k) {
            retired.push(l);
        }
    }
}

/// Moves linked OMM entries when a BLAS is copied/compacted from `from` to `to`.
#[allow(dead_code)]
pub(crate) fn move_blas_omms(from: u64, to: u64) {
    if from == to {
        return;
    }
    let mut guard = OMMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = guard.as_mut() else { return };
    let geoms: Vec<u32> = map.keys().filter(|&&(d, _)| d == from).map(|&(_, g)| g).collect();
    for g in geoms {
        if let Some(v) = map.get(&(from, g)).cloned() {
            map.insert((to, g), v);
        }
    }
}

/// Where an [`AlphaSource`] capture originated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SourceKind {
    #[default]
    Ia,
    Mesh,
    Bindless,
}

/// Per-geometry alpha inputs captured from the title's draw/material state.
#[derive(Clone)]
pub(crate) struct AlphaSource {
    /// Host GPU virtual address of the vertex buffer containing UVs.
    pub uv_gpu_va: u64,
    /// Remaining valid byte length of the backing UV buffer starting at `uv_gpu_va`.
    pub uv_buf_bytes: u64,
    /// Stride in bytes between consecutive vertices in the UV stream.
    pub uv_stride: u32,
    /// Byte offset of the UV attribute inside each vertex.
    pub uv_offset: u32,
    /// UV element encoding (`clancy_shader::emit::omm_bake::UvFormat as u32`).
    pub uv_format: u32,
    /// Descriptor heap holding `alpha_srv`.
    #[allow(dead_code)]
    pub srv_heap: ID3D12DescriptorHeap,
    /// GPU descriptor handle for the alpha `Texture2D<float4>` SRV (`t2`).
    pub alpha_srv: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// Alpha cutoff threshold (opaque when `alpha >= cutoff`).
    pub cutoff: f32,
    /// Channel index (`0=r, 1=g, 2=b, 3=a`).
    pub alpha_channel: u32,
    /// Bit 0: invert comparison (`alpha < cutoff` is opaque).
    pub flags: u32,
    /// Subdivision level (`0..=6`).
    pub level: u32,
    /// 2-state or 4-state OMM format.
    pub format: Format,
    /// Monotonic generation bumped whenever the source's texture/UVs change.
    pub generation: u64,
    /// Capture path that discovered this source (`Ia`, `Mesh`, or `Bindless`).
    pub source_kind: SourceKind,
    /// Optional descriptor-slot check (`(kept_table, slot_index, expected_raw_ptr)`).
    pub slot_check: Option<(Weak<Vec<Mutex<Option<ID3D12Resource>>>>, u32, usize)>,
    /// Optional `(shadow, title_va)` for refreshing the UV backing buffer before dispatch.
    pub uv_refresh: Option<(Arc<crate::shadow::Shadow>, u64)>,
    /// Optional tracked host texture copy for `alpha_srv`.
    pub alpha_host_tex: Option<Arc<crate::resource::HostTexture>>,
    /// Backing resources to keep alive during the bake pass.
    pub keep: Vec<ID3D12Resource>,
}

impl std::fmt::Debug for AlphaSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlphaSource")
            .field("uv_gpu_va", &format_args!("{:#x}", self.uv_gpu_va))
            .field("uv_buf_bytes", &self.uv_buf_bytes)
            .field("uv_stride", &self.uv_stride)
            .field("uv_offset", &self.uv_offset)
            .field("srv_heap", &format_args!("{:#x}", self.srv_heap.as_raw() as usize))
            .field("alpha_srv", &format_args!("{:#x}", self.alpha_srv.ptr))
            .field("generation", &self.generation)
            .field("source_kind", &self.source_kind)
            .field("keep_len", &self.keep.len())
            .finish()
    }
}

/// Maps a `Texture2D` resource's DXGI format to a concrete SRV format valid for
/// `Texture2D<float4>` sampling (`SampleLevel`).
pub(crate) fn valid_texture2d_srv_format(fmt: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match fmt {
        DXGI_FORMAT_R32G32B32A32_TYPELESS => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R32G32B32_TYPELESS => DXGI_FORMAT_R32G32B32_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B8G8R8X8_TYPELESS => DXGI_FORMAT_B8G8R8X8_UNORM,
        DXGI_FORMAT_R16G16_TYPELESS => DXGI_FORMAT_R16G16_UNORM,
        DXGI_FORMAT_R8G8_TYPELESS => DXGI_FORMAT_R8G8_UNORM,
        DXGI_FORMAT_R8_TYPELESS => DXGI_FORMAT_R8_UNORM,
        DXGI_FORMAT_BC1_TYPELESS => DXGI_FORMAT_BC1_UNORM,
        DXGI_FORMAT_BC2_TYPELESS => DXGI_FORMAT_BC2_UNORM,
        DXGI_FORMAT_BC3_TYPELESS => DXGI_FORMAT_BC3_UNORM,
        DXGI_FORMAT_BC4_TYPELESS => DXGI_FORMAT_BC4_UNORM,
        DXGI_FORMAT_BC5_TYPELESS => DXGI_FORMAT_BC5_UNORM,
        DXGI_FORMAT_BC6H_TYPELESS => DXGI_FORMAT_BC6H_UF16,
        DXGI_FORMAT_BC7_TYPELESS => DXGI_FORMAT_BC7_UNORM,
        DXGI_FORMAT_R32G32B32A32_FLOAT
        | DXGI_FORMAT_R32G32B32_FLOAT
        | DXGI_FORMAT_R16G16B16A16_FLOAT
        | DXGI_FORMAT_R16G16B16A16_UNORM
        | DXGI_FORMAT_R16G16B16A16_SNORM
        | DXGI_FORMAT_R32G32_FLOAT
        | DXGI_FORMAT_R10G10B10A2_UNORM
        | DXGI_FORMAT_R11G11B10_FLOAT
        | DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        | DXGI_FORMAT_R8G8B8A8_SNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        | DXGI_FORMAT_B8G8R8X8_UNORM
        | DXGI_FORMAT_B8G8R8X8_UNORM_SRGB
        | DXGI_FORMAT_R16G16_FLOAT
        | DXGI_FORMAT_R16G16_UNORM
        | DXGI_FORMAT_R16G16_SNORM
        | DXGI_FORMAT_R32_FLOAT
        | DXGI_FORMAT_R8G8_UNORM
        | DXGI_FORMAT_R8G8_SNORM
        | DXGI_FORMAT_R16_FLOAT
        | DXGI_FORMAT_R16_UNORM
        | DXGI_FORMAT_R16_SNORM
        | DXGI_FORMAT_R8_UNORM
        | DXGI_FORMAT_R8_SNORM
        | DXGI_FORMAT_A8_UNORM
        | DXGI_FORMAT_B5G6R5_UNORM
        | DXGI_FORMAT_B5G5R5A1_UNORM
        | DXGI_FORMAT_B4G4R4A4_UNORM
        | DXGI_FORMAT_R9G9B9E5_SHAREDEXP
        | DXGI_FORMAT_BC1_UNORM
        | DXGI_FORMAT_BC1_UNORM_SRGB
        | DXGI_FORMAT_BC2_UNORM
        | DXGI_FORMAT_BC2_UNORM_SRGB
        | DXGI_FORMAT_BC3_UNORM
        | DXGI_FORMAT_BC3_UNORM_SRGB
        | DXGI_FORMAT_BC4_UNORM
        | DXGI_FORMAT_BC4_SNORM
        | DXGI_FORMAT_BC5_UNORM
        | DXGI_FORMAT_BC5_SNORM
        | DXGI_FORMAT_BC6H_UF16
        | DXGI_FORMAT_BC6H_SF16
        | DXGI_FORMAT_BC7_UNORM
        | DXGI_FORMAT_BC7_UNORM_SRGB => fmt,
        _ => return None,
    })
}

/// Validates that `desc` can safely back a `D3D12_SRV_DIMENSION_TEXTURE2D`
/// `Texture2D<float4>` SRV (non-array, non-MSAA, shader-readable, valid format).
pub(crate) fn validate_texture2d_srv_desc(desc: &D3D12_RESOURCE_DESC) -> Option<DXGI_FORMAT> {
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.DepthOrArraySize != 1
        || desc.SampleDesc.Count != 1
        || (desc.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0) != 0
        || (desc.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0) != 0
    {
        return None;
    }
    valid_texture2d_srv_format(desc.Format)
}

impl AlphaSource {
    fn slot_is_valid(&self) -> bool {
        let Some((weak, slot, expected)) = &self.slot_check else {
            return true;
        };
        let Some(table) = weak.upgrade() else {
            return false;
        };
        table
            .get(*slot as usize)
            .and_then(|m| {
                m.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .map(|r| r.as_raw() as usize)
            })
            == Some(*expected)
    }
}

/// Whether runtime OMM GPU baking is on: by default on a ray tracing tier 1.2 device,
/// off with `CLANCY_RT_OMM=0`.
pub(crate) fn active() -> bool {
    clancy_shader::emit::rt_omm_bake_enabled()
}

struct RegisteredSource {
    source: AlphaSource,
    baked_generation: u64,
}

static SOURCES: Mutex<Option<HashMap<(u64, u32), RegisteredSource>>> = Mutex::new(None);

struct VertexRegistry {
    map: HashMap<u64, AlphaSource>,
    spans: BTreeMap<u64, (u64, u64, u32)>,
    order: VecDeque<u64>,
    pending_rebuilds: VecDeque<u64>,
    pending_set: HashSet<u64>,
}

impl VertexRegistry {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            spans: BTreeMap::new(),
            order: VecDeque::new(),
            pending_rebuilds: VecDeque::new(),
            pending_set: HashSet::new(),
        }
    }
}

static VERTEX_SOURCES: Mutex<Option<VertexRegistry>> = Mutex::new(None);

#[derive(Default)]
struct BakeCounts {
    dispatched: AtomicU64,
    skipped_cached: AtomicU64,
    failed: AtomicU64,
    deferred_rebuilds: AtomicU64,
}

static BAKE_COUNTS: BakeCounts = BakeCounts {
    dispatched: AtomicU64::new(0),
    skipped_cached: AtomicU64::new(0),
    failed: AtomicU64::new(0),
    deferred_rebuilds: AtomicU64::new(0),
};

/// Maximum deferred BLAS rebuilds to drain per frame (`CLANCY_RT_OMM_REBUILD_BUDGET`).
#[allow(dead_code)]
pub(crate) fn rebuild_budget() -> usize {
    static BUDGET: OnceLock<usize> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("CLANCY_RT_OMM_REBUILD_BUDGET")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_REBUILD_BUDGET)
    })
}

/// Registers (or updates) the alpha source for geometry `geometry` of BLAS `dest`.
#[allow(dead_code)]
pub(crate) fn register_alpha_source(dest: u64, geometry: u32, source: AlphaSource) {
    let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    match map.get_mut(&(dest, geometry)) {
        Some(entry) => {
            if source.generation != entry.source.generation {
                entry.source = source;
            }
        }
        None => {
            map.insert((dest, geometry), RegisteredSource { source, baked_generation: 0 });
        }
    }
}

/// Removes any registered alpha source for `(dest, geometry)`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn clear_alpha_source(dest: u64, geometry: u32) {
    let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        map.remove(&(dest, geometry));
    }
}

/// Removes all registered alpha sources belonging to evicted BLAS `dest`.
#[allow(dead_code)]
pub(crate) fn clear_blas_sources(dest: u64) {
    let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        map.retain(|&(d, _), _| d != dest);
    }
}

/// Rekeys registered alpha sources when a BLAS moves from `from` to `to`.
#[allow(dead_code)]
pub(crate) fn move_blas_sources(from: u64, to: u64) {
    if from == to {
        return;
    }
    let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        let geoms: Vec<u32> = map
            .keys()
            .filter(|&&(d, _)| d == from)
            .map(|&(_, g)| g)
            .collect();
        for g in geoms {
            if let Some(v) = map.get(&(from, g)).map(|r| RegisteredSource {
                source: r.source.clone(),
                baked_generation: r.baked_generation,
            }) {
                map.entry((to, g)).or_insert(v);
            }
        }
    }
}

/// Fast-path check used before cloning COM heaps or building an [`AlphaSource`].
pub(crate) fn has_vertex_source(vertex_va: u64, generation: u64) -> bool {
    let guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_ref()
        .and_then(|r| r.map.get(&vertex_va))
        .is_some_and(|s| s.generation == generation)
}

/// Registers an alpha source with an optional enclosing vertex buffer span
/// (`[vertex_va .. vertex_va + span_bytes)`).
pub(crate) fn register_vertex_span(
    vertex_va: u64,
    span_bytes: u64,
    pos_stride: u32,
    source: AlphaSource,
) -> bool {
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let reg = guard.get_or_insert_with(VertexRegistry::new);
    if reg.map.get(&vertex_va).is_some_and(|cur| cur.generation == source.generation) {
        if span_bytes > 0 {
            reg.spans
                .entry(vertex_va)
                .or_insert((vertex_va.saturating_add(span_bytes), vertex_va, pos_stride));
        }
        return false;
    }
    let is_new = !reg.map.contains_key(&vertex_va);
    reg.map.insert(vertex_va, source);
    if span_bytes > 0 {
        reg.spans
            .insert(vertex_va, (vertex_va.saturating_add(span_bytes), vertex_va, pos_stride));
    }
    if is_new {
        reg.order.push_back(vertex_va);
        while reg.map.len() > MAX_VERTEX_SOURCES {
            if let Some(old) = reg.order.pop_front() {
                reg.map.remove(&old);
                reg.spans.remove(&old);
            } else {
                break;
            }
        }
    }
    if reg.pending_set.insert(vertex_va) {
        reg.pending_rebuilds.push_back(vertex_va);
    }
    true
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn source_for_vertex(vertex_va: u64) -> Option<AlphaSource> {
    source_for_vertex_with_header(vertex_va, 0, 0)
}

/// Resolves an alpha source for BLAS geometry at `vertex_va`.
#[allow(dead_code)]
pub(crate) fn source_for_vertex_with_header(
    vertex_va: u64,
    header_bytes: u64,
    blas_pos_stride: u32,
) -> Option<AlphaSource> {
    let guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let reg = guard.as_ref()?;
    if let Some(exact) = reg.map.get(&vertex_va) {
        return Some(exact.clone());
    }
    let header_va = (header_bytes > 0)
        .then(|| vertex_va.checked_sub(header_bytes))
        .flatten();
    if let Some(hva) = header_va
        && let Some(exact) = reg.map.get(&hva)
    {
        return Some(exact.clone());
    }
    for (&start, &(end, key, pos_stride)) in reg.spans.range(..=vertex_va).rev() {
        if vertex_va >= end {
            continue;
        }
        let Some(mut src) = reg.map.get(&key).cloned() else {
            continue;
        };
        let eff_pos_stride = if pos_stride > 0 { pos_stride } else { blas_pos_stride };
        if header_va != Some(start) && eff_pos_stride > 0 && src.uv_stride > 0 {
            let vertex_delta = (vertex_va - start) / u64::from(eff_pos_stride);
            let Some(uv_byte_delta) = vertex_delta.checked_mul(u64::from(src.uv_stride)) else {
                continue;
            };
            let Some(remaining) = src.uv_buf_bytes.checked_sub(uv_byte_delta) else {
                continue;
            };
            if remaining < u64::from(src.uv_stride) {
                continue;
            }
            let Some(new_uv_va) = src.uv_gpu_va.checked_add(uv_byte_delta) else {
                continue;
            };
            if let Some((_, ref mut title_va)) = src.uv_refresh {
                let Some(new_title_va) = title_va.checked_add(uv_byte_delta) else {
                    continue;
                };
                *title_va = new_title_va;
            }
            src.uv_gpu_va = new_uv_va;
            src.uv_buf_bytes = remaining;
        }
        return Some(src);
    }
    None
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn vertex_span_for(vertex_va: u64) -> Option<(u64, u64)> {
    let guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let reg = guard.as_ref()?;
    reg.spans
        .range(..=vertex_va)
        .rev()
        .find(|&(_, &(end, _, _))| vertex_va < end)
        .map(|(&start, &(end, _, _))| (start, end))
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ObservedDrawBuf {
    end: u64,
    dxgi_fmt: u32,
    stride: u32,
    mesh: bool,
}

static OBSERVED_DRAW_BUFFERS: Mutex<Option<BTreeMap<u64, ObservedDrawBuf>>> = Mutex::new(None);

pub(crate) fn note_observed_draw_buffer(va: u64, len: u64, dxgi_fmt: u32, stride: u32, mesh: bool) {
    if va == 0 || len == 0 {
        return;
    }
    let end = va.saturating_add(len);
    let mut guard = OBSERVED_DRAW_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(BTreeMap::new);
    if let Some(cur) = map.get_mut(&va) {
        cur.end = cur.end.max(end);
        if cur.stride == 0 && stride > 0 {
            cur.stride = stride;
        }
        if cur.dxgi_fmt == 0 && dxgi_fmt > 0 {
            cur.dxgi_fmt = dxgi_fmt;
        }
        cur.mesh |= mesh;
        return;
    }
    if map.len() >= MAX_OBSERVED_DRAW_BUFFERS {
        return;
    }
    map.insert(va, ObservedDrawBuf { end, dxgi_fmt, stride, mesh });
}

#[allow(dead_code)]
pub(crate) fn observed_draw_buffer_for(va: u64) -> Option<(u64, u64, u32, u32, bool)> {
    let guard = OBSERVED_DRAW_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.as_ref()?;
    map.range(..=va)
        .rev()
        .find(|(_, b)| va < b.end)
        .map(|(&start, b)| (start, b.end, b.dxgi_fmt, b.stride, b.mesh))
}

#[allow(dead_code)]
pub(crate) fn vertex_source_counts() -> (usize, usize, usize, usize) {
    let guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(reg) = guard.as_ref() else {
        return (0, 0, 0, 0);
    };
    let (mut ia, mut mesh, mut bindless) = (0usize, 0usize, 0usize);
    for s in reg.map.values() {
        match s.source_kind {
            SourceKind::Ia => ia += 1,
            SourceKind::Mesh => mesh += 1,
            SourceKind::Bindless => bindless += 1,
        }
    }
    (reg.map.len(), ia, mesh, bindless)
}

#[allow(dead_code)]
pub(crate) fn take_pending_vertex_rebuilds(max: usize) -> Vec<u64> {
    if max == 0 {
        return Vec::new();
    }
    let mut guard = VERTEX_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(reg) = guard.as_mut() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(max.min(reg.pending_rebuilds.len()));
    while out.len() < max {
        let Some(va) = reg.pending_rebuilds.pop_front() else {
            break;
        };
        reg.pending_set.remove(&va);
        out.push(va);
    }
    out
}

#[allow(dead_code)]
pub(crate) fn note_deferred_rebuild() {
    BAKE_COUNTS.deferred_rebuilds.fetch_add(1, Ordering::Relaxed);
}

struct BakePipeline {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

static PIPELINE: OnceLock<Option<BakePipeline>> = OnceLock::new();

pub(crate) fn init_pipeline(device: &ID3D12Device, dxil_bytecode: &[u8]) -> bool {
    PIPELINE
        .get_or_init(|| create_pipeline(device, dxil_bytecode))
        .is_some()
}

fn create_pipeline(device: &ID3D12Device, dxil: &[u8]) -> Option<BakePipeline> {
    let srv_range = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 2,
        BaseShaderRegister: 1,
        RegisterSpace: 0,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
        OffsetInDescriptorsFromTableStart: 0,
    };
    let samp_range = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
        NumDescriptors: 1,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
        OffsetInDescriptorsFromTableStart: 0,
    };

    let root_srv = |reg| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                ShaderRegister: reg,
                RegisterSpace: 0,
                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
            },
        },
    };
    let root_uav = |reg| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                ShaderRegister: reg,
                RegisterSpace: 0,
                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
            },
        },
    };

    let params = [
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Num32BitValues: BakeConstants::NUM_32BIT_VALUES,
                },
            },
        },
        root_srv(0),
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &srv_range,
                },
            },
        },
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &samp_range,
                },
            },
        },
        root_uav(0),
        root_uav(1),
        root_uav(2),
    ];

    let versioned = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: 0,
                pStaticSamplers: std::ptr::null(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
            },
        },
    };

    let mut blob = None;
    // SAFETY: valid versioned root signature description.
    unsafe { D3D12SerializeVersionedRootSignature(&versioned, &mut blob, None).ok()? };
    let blob = blob?;

    // SAFETY: serialized root signature blob and DXIL compute shader bytes.
    unsafe {
        let root: ID3D12RootSignature = device
            .CreateRootSignature(
                0,
                std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()),
            )
            .ok()?;

        let pso_desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: dxil.as_ptr().cast(),
                BytecodeLength: dxil.len(),
            },
            NodeMask: 0,
            CachedPSO: D3D12_CACHED_PIPELINE_STATE::default(),
            Flags: D3D12_PIPELINE_STATE_FLAG_NONE,
        };
        let pso: ID3D12PipelineState = device.CreateComputePipelineState(&pso_desc).ok()?;
        let _ = std::mem::ManuallyDrop::into_inner(pso_desc.pRootSignature);
        Some(BakePipeline { root, pso })
    }
}

#[cfg_attr(not(test), allow(dead_code))]
struct BakeWorker {
    queue: ID3D12CommandQueue,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList4,
    fence: ID3D12Fence,
    event: HANDLE,
    fence_value: u64,
}

unsafe impl Send for BakeWorker {}

impl Drop for BakeWorker {
    fn drop(&mut self) {
        if !self.event.is_invalid() {
            // SAFETY: owned Win32 event handle.
            unsafe {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
impl BakeWorker {
    fn create(device: &ID3D12Device) -> Option<Self> {
        // SAFETY: plain D3D12 object creation + Win32 auto-reset event.
        unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .ok()?;
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
            let raw_list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None::<&ID3D12PipelineState>)
                .ok()?;
            let list: ID3D12GraphicsCommandList4 = raw_list.cast().ok()?;
            list.Close().ok()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            let event = CreateEventW(None, false, false, None).ok()?;
            Some(Self { queue, alloc, list, fence, event, fence_value: 0 })
        }
    }

    fn wait_for_fence(&mut self, device: &ID3D12Device) -> bool {
        self.fence_value += 1;
        let target = self.fence_value;
        // SAFETY: live queue, fence, and Win32 event handle.
        unsafe {
            if self.queue.Signal(&self.fence, target).is_err() {
                return false;
            }
            if self.fence.GetCompletedValue() >= target {
                return true;
            }
            if self.fence.SetEventOnCompletion(target, self.event).is_err() {
                while self.fence.GetCompletedValue() < target {
                    if device.GetDeviceRemovedReason().is_err() {
                        return false;
                    }
                    std::thread::yield_now();
                }
                return true;
            }
            WaitForSingleObject(self.event, INFINITE);
            device.GetDeviceRemovedReason().is_ok()
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
static WORKER: Mutex<Option<BakeWorker>> = Mutex::new(None);

fn default_uav_buffer(
    device: &ID3D12Device,
    size: u64,
    initial_state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let width = size.max(omm::ARRAY_ALIGNMENT).next_multiple_of(omm::ARRAY_ALIGNMENT);
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: width,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    let mut r: Option<ID3D12Resource> = None;
    // SAFETY: plain default-heap buffer creation.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                initial_state,
                None,
                &mut r,
            )
            .ok()?;
    }
    r
}

fn transition_barrier(
    r: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: borrowed pointer for immediate ResourceBarrier call.
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn uav_barrier(r: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: borrowed pointer for immediate ResourceBarrier call.
                pResource: unsafe { std::mem::transmute_copy(r) },
            }),
        },
    }
}

/// Geometry descriptor subset passed from `rt` for each triangle geometry.
#[derive(Clone, Copy)]
pub(crate) struct BakeGeometryInput {
    pub geometry_index: u32,
    pub tri_count: u32,
    pub vertex_count: u32,
    /// Host GPU VA of the index buffer (`0` if non-indexed or deferred to `decoded_first`).
    pub index_gpu_va: u64,
    /// `0` (non-indexed), `2` (`R16_UINT`), or `4` (`R32_UINT`).
    pub index_width: u32,
    /// When `Some(first)`, indices come from the BLAS's decoded 32-bit index buffer.
    pub decoded_first: Option<u64>,
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Finds the PC `dxc.exe` (`CLANCY_PC_DXC` / `DXC`, else newest Windows SDK).
fn dxc() -> Option<PathBuf> {
    for var in ["CLANCY_PC_DXC", "DXC"] {
        if let Some(p) = std::env::var_os(var) {
            let p = PathBuf::from(p);
            if p.exists() {
                return Some(p);
            }
        }
    }
    let kits = std::env::var_os("ProgramFiles(x86)")?;
    let kits = PathBuf::from(kits).join("Windows Kits").join("10").join("bin");
    let mut best: Option<(u64, PathBuf)> = None;
    for e in std::fs::read_dir(kits).ok()? {
        let p = e.ok()?.path();
        let Some(v) = p
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.split('.').next())
            .and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        let d = p.join("x64").join("dxc.exe");
        if d.exists() && best.as_ref().is_none_or(|(b, _)| v > *b) {
            best = Some((v, d));
        }
    }
    best.map(|(_, p)| p)
}

/// The bake shader compiled ahead (`dxc -T cs_6_6 -E main -O3` on `emit_bake_hlsl(None)`, dxc
/// 1.9.2602), so a player needs no dxc.exe; a changed source falls back to dxc.
const SHIPPED_BAKE: &[u8] = include_bytes!("rt_omm_bake/bake.dxil");
/// `fnv1a64` of the source [`SHIPPED_BAKE`] was compiled from.
const SHIPPED_BAKE_SOURCE: u64 = 0x7741_70b9_eb5b_5c87;

fn ensure_pipeline(device: &ID3D12Device) {
    static TRIED: OnceLock<()> = OnceLock::new();
    if PIPELINE.get().is_some() {
        return;
    }
    TRIED.get_or_init(|| {
        let src = omm_bake::emit_bake_hlsl(None);
        let hash = fnv1a64(src.as_bytes());
        if hash == SHIPPED_BAKE_SOURCE && init_pipeline(device, SHIPPED_BAKE) {
            tracing::info!(bytes = SHIPPED_BAKE.len(), "CLANCY_RT_OMM_BAKE: shipped bake pipeline loaded");
            return;
        }
        let dir = std::env::var_os("CLANCY_CACHE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("clancy-omm-bake");
        let cached = dir.join(format!("bake_{hash:016x}.dxil"));
        if let Ok(bytes) = std::fs::read(&cached)
            && !bytes.is_empty()
            && init_pipeline(device, &bytes)
        {
            tracing::info!(bytes = bytes.len(), "CLANCY_RT_OMM_BAKE: loaded cached bake pipeline");
            return;
        }
        let Some(dxc) = dxc() else {
            tracing::warn!("CLANCY_RT_OMM_BAKE: no dxc.exe (set CLANCY_PC_DXC); GPU OMM bake is off");
            return;
        };
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let pid = std::process::id();
        let hlsl = dir.join(format!("bake_{hash:016x}.{pid}.hlsl"));
        let tmp_dxil = dir.join(format!("bake_{hash:016x}.{pid}.dxil.tmp"));
        if std::fs::write(&hlsl, &src).is_err() {
            return;
        }
        let status = std::process::Command::new(&dxc)
            .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-O3", "-Fo"])
            .arg(&tmp_dxil)
            .arg(&hlsl)
            .status();
        let _ = std::fs::remove_file(&hlsl);
        if !status.is_ok_and(|s| s.success()) {
            let _ = std::fs::remove_file(&tmp_dxil);
            tracing::warn!(dxc = %dxc.display(), "CLANCY_RT_OMM_BAKE: dxc failed; GPU OMM bake is off");
            return;
        }
        let Ok(bytes) = std::fs::read(&tmp_dxil) else {
            let _ = std::fs::remove_file(&tmp_dxil);
            return;
        };
        let _ = std::fs::rename(&tmp_dxil, &cached);
        if init_pipeline(device, &bytes) {
            tracing::info!(bytes = bytes.len(), "CLANCY_RT_OMM_BAKE: bake pipeline compiled");
        } else {
            tracing::warn!("CLANCY_RT_OMM_BAKE: the bake pipeline was refused");
        }
    });
}

static SAMPLER: OnceLock<Option<(ID3D12DescriptorHeap, D3D12_GPU_DESCRIPTOR_HANDLE)>> = OnceLock::new();

fn sampler(device: &ID3D12Device) -> Option<&'static (ID3D12DescriptorHeap, D3D12_GPU_DESCRIPTOR_HANDLE)> {
    SAMPLER
        .get_or_init(|| {
            let clamp = std::env::var_os("CLANCY_RT_OMM_CLAMP")
                .is_some_and(|v| v == "1");
            let addr = if clamp {
                D3D12_TEXTURE_ADDRESS_MODE_CLAMP
            } else {
                D3D12_TEXTURE_ADDRESS_MODE_WRAP
            };
            // SAFETY: valid sampler heap and description.
            unsafe {
                let heap: ID3D12DescriptorHeap = device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                        NumDescriptors: 1,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
                    .ok()?;
                let desc = D3D12_SAMPLER_DESC {
                    Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
                    AddressU: addr,
                    AddressV: addr,
                    AddressW: addr,
                    ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                };
                device.CreateSampler(&desc, heap.GetCPUDescriptorHandleForHeapStart());
                let gpu = heap.GetGPUDescriptorHandleForHeapStart();
                Some((heap, gpu))
            }
        })
        .as_ref()
}

pub(crate) struct PreparedItem {
    pub(crate) geometry_index: u32,
    pub(crate) generation: u64,
    tri_count: u32,
    constants: BakeConstants,
    idx_srv: u64,
    decoded_first: Option<u64>,
    #[allow(dead_code)]
    uv_gpu_va: u64,
    srv_table: D3D12_GPU_DESCRIPTOR_HANDLE,
    data_va: u64,
    descs_va: u64,
    scratch_va: u64,
    out_indices: ID3D12Resource,
    array: ID3D12Resource,
    linkage: ommd::Linkage,
    histogram: [ommd::HistogramEntry; 1],
    uv_refresh: Option<(Arc<crate::shadow::Shadow>, u64, u64)>,
    alpha_host_tex: Option<Arc<crate::resource::HostTexture>>,
    source_keep: Vec<ID3D12Resource>,
}

pub(crate) struct PreparedBake {
    dest: u64,
    pipe: &'static BakePipeline,
    bake_heap: ID3D12DescriptorHeap,
    sampler_heap: &'static ID3D12DescriptorHeap,
    sampler_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    inputs_slab: ID3D12Resource,
    scratch_slab: ID3D12Resource,
    pub(crate) items: Vec<PreparedItem>,
}

#[allow(dead_code)]
impl PreparedBake {
    pub(crate) fn link_for(&self, geometry_index: u32) -> Option<(OmmLink, u64)> {
        let item = self.items.iter().find(|i| i.geometry_index == geometry_index)?;
        Some((OmmLink::new(item.array.clone(), item.linkage, vec![item.out_indices.clone()]), item.generation))
    }

    pub(crate) fn patch_decoded_index_vas(&mut self, indices_va: u64) {
        if indices_va == 0 {
            return;
        }
        for item in &mut self.items {
            if let Some(first) = item.decoded_first {
                item.idx_srv = indices_va + 4 * first;
            }
        }
    }

    pub(crate) fn note_aborted(&self) {
        BAKE_COUNTS.failed.fetch_add(self.items.len() as u64, Ordering::Relaxed);
    }
}

/// Allocates buffers and builds D3D12 descriptors for pending `(dest, geometry)`
/// alpha sources without touching any command queue yet.
pub(crate) fn prepare_pending(
    device: &ID3D12Device,
    dest: u64,
    geometries: &[BakeGeometryInput],
) -> Option<PreparedBake> {
    let pending: Vec<(BakeGeometryInput, AlphaSource)> = {
        let guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.as_ref()?;
        geometries
            .iter()
            .filter(|g| g.tri_count > 0)
            .filter_map(|g| {
                let entry = map.get(&(dest, g.geometry_index))?;
                if entry.baked_generation == entry.source.generation && entry.baked_generation != 0 {
                    BAKE_COUNTS.skipped_cached.fetch_add(1, Ordering::Relaxed);
                    return None;
                }
                if !entry.source.slot_is_valid() {
                    return None;
                }
                Some((*g, entry.source.clone()))
            })
            .collect()
    };
    if pending.is_empty() {
        return None;
    }
    ensure_pipeline(device);
    let pipe = PIPELINE.get()?.as_ref()?;
    let device5: ID3D12Device5 = device.cast().ok()?;
    let (sampler_heap, sampler_gpu) = sampler(device)?;

    struct StagedGeom {
        geom: BakeGeometryInput,
        source: AlphaSource,
        constants: BakeConstants,
        uv_res: ID3D12Resource,
        uv_byte_offset: u64,
        bound_uv_bytes: u64,
        uv_refresh_len: u64,
        validated_alpha: Option<(ID3D12Resource, DXGI_FORMAT, u32)>,
        data_offset: u64,
        descs_offset: u64,
        scratch_offset: u64,
        array_bytes: u64,
        out_indices: ID3D12Resource,
        histogram: [ommd::HistogramEntry; 1],
    }

    let align = omm::ARRAY_ALIGNMENT.max(256);
    let mut staged: Vec<StagedGeom> = Vec::with_capacity(pending.len());
    let mut total_inputs_bytes: u64 = 0;
    let mut total_scratch_bytes: u64 = 0;

    for (geom, source) in pending {
        if geom.vertex_count == 0 || source.uv_stride == 0 || source.uv_gpu_va == 0 {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let uv_align_bias = (source.uv_gpu_va & 3) as u32;
        let aligned_uv_va = source.uv_gpu_va & !3;
        let Some(aligned_uv_offset) = source.uv_offset.checked_add(uv_align_bias) else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let uv_res_match = source.keep.iter().find_map(|r| {
            // SAFETY: live COM resource pinned in `keep`.
            let desc = unsafe { r.GetDesc() };
            if desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER || desc.Width == 0 {
                return None;
            }
            // SAFETY: live buffer resource.
            let base = unsafe { r.GetGPUVirtualAddress() };
            let byte_off = aligned_uv_va.checked_sub(base)?;
            let remaining = desc.Width.checked_sub(byte_off)?;
            (remaining >= 4).then(|| (r.clone(), byte_off, remaining))
        });
        let Some((uv_res, uv_byte_offset, uv_res_remaining)) = uv_res_match else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let declared_uv_bytes = source.uv_buf_bytes.saturating_add(u64::from(uv_align_bias));
        let avail_uv_bytes = declared_uv_bytes.min(uv_res_remaining);
        let bound_uv_bytes = (avail_uv_bytes & !3).min(u64::from(u32::MAX) & !3);
        let uv_elem_bytes: u64 = if source.uv_format == omm_bake::UvFormat::F32x2 as u32 { 8 } else { 4 };
        let last_vertex = u64::from(geom.vertex_count.saturating_sub(1));
        let Some(last_off) = last_vertex
            .checked_mul(u64::from(source.uv_stride))
            .and_then(|v| v.checked_add(u64::from(aligned_uv_offset)))
            .and_then(|v| v.checked_add(uv_elem_bytes))
        else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let needed_uv_bytes = last_off.next_multiple_of(4);
        if bound_uv_bytes < 4 || needed_uv_bytes > bound_uv_bytes {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        }

        let alpha_tex_res: Option<ID3D12Resource> = source
            .alpha_host_tex
            .as_ref()
            .map(|h| h.texture.clone())
            .or_else(|| {
                source
                    .keep
                    .iter()
                    .find(|r| unsafe { r.GetDesc() }.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER)
                    .cloned()
            });
        let validated_alpha = match alpha_tex_res {
            Some(tex) => {
                // SAFETY: live COM resource.
                let tdesc = unsafe { tex.GetDesc() };
                let Some(srv_fmt) = validate_texture2d_srv_desc(&tdesc) else {
                    BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                Some((tex, srv_fmt, u32::from(tdesc.MipLevels.max(1))))
            }
            None => {
                if source.alpha_srv.ptr == 0 {
                    BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                None
            }
        };

        let mut aligned_source = source;
        aligned_source.uv_gpu_va = aligned_uv_va;
        aligned_source.uv_offset = aligned_uv_offset;
        let mut constants = BakeConstants::new(
            geom.tri_count,
            geom.vertex_count,
            geom.index_width,
            (geom.index_gpu_va & 3) as u32,
            aligned_source.uv_stride,
            aligned_source.uv_offset,
            aligned_source.level,
            aligned_source.format,
            aligned_source.cutoff,
        );
        constants.alpha_channel = aligned_source.alpha_channel;
        constants.flags = aligned_source.flags;
        constants.uv_format = aligned_source.uv_format;
        constants.uv_buf_bytes = bound_uv_bytes as u32;

        let data_bytes = u64::from(geom.tri_count) * u64::from(constants.omm_stride_bytes);
        let desc_bytes = u64::from(geom.tri_count) * (std::mem::size_of::<ommd::OmmDesc>() as u64);
        let idx_bytes = u64::from(geom.tri_count) * 4;

        let histogram = [ommd::HistogramEntry {
            count: geom.tri_count,
            level: constants.level,
            format: constants.format,
        }];
        let array_desc = ommd::ArrayDesc {
            histogram_entries: 1,
            histogram: histogram.as_ptr(),
            input: 0,
            per_omm: 0,
            per_omm_stride: std::mem::size_of::<ommd::OmmDesc>() as u64,
        };
        let array_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE(ommd::TYPE_OPACITY_MICROMAP_ARRAY),
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: 1,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                pGeometryDescs: (&raw const array_desc).cast(),
            },
        };
        let mut sizes = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        // SAFETY: CPU-only prebuild query.
        unsafe { device5.GetRaytracingAccelerationStructurePrebuildInfo(&array_inputs, &mut sizes) };
        if sizes.ResultDataMaxSizeInBytes == 0 {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let Some(out_indices) = default_uav_buffer(device, idx_bytes, D3D12_RESOURCE_STATE_UNORDERED_ACCESS) else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };

        let data_offset = total_inputs_bytes;
        total_inputs_bytes += data_bytes.max(align).next_multiple_of(align);
        let descs_offset = total_inputs_bytes;
        total_inputs_bytes += desc_bytes.max(align).next_multiple_of(align);
        let scratch_offset = total_scratch_bytes;
        total_scratch_bytes += sizes.ScratchDataSizeInBytes.max(align).next_multiple_of(align);
        let uv_refresh_len = needed_uv_bytes.min(aligned_source.uv_buf_bytes);

        staged.push(StagedGeom {
            geom,
            source: aligned_source,
            constants,
            uv_res,
            uv_byte_offset,
            bound_uv_bytes,
            uv_refresh_len,
            validated_alpha,
            data_offset,
            descs_offset,
            scratch_offset,
            array_bytes: sizes.ResultDataMaxSizeInBytes,
            out_indices,
            histogram,
        });
    }

    if staged.is_empty() {
        return None;
    }

    let (Some(inputs_slab), Some(scratch_slab)) = (
        default_uav_buffer(device, total_inputs_bytes, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
        default_uav_buffer(device, total_scratch_bytes, D3D12_RESOURCE_STATE_COMMON),
    ) else {
        BAKE_COUNTS.failed.fetch_add(staged.len() as u64, Ordering::Relaxed);
        return None;
    };

    // SAFETY: plain shader-visible CBV/SRV/UAV descriptor heap creation.
    let made_heap: windows::core::Result<ID3D12DescriptorHeap> = unsafe {
        device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: (staged.len() * 2) as u32,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })
    };
    let Ok(bake_heap) = made_heap else {
        BAKE_COUNTS.failed.fetch_add(staged.len() as u64, Ordering::Relaxed);
        return None;
    };
    // SAFETY: live descriptor heap and plain descriptor increment query.
    let (heap_cpu0, heap_gpu0, desc_step) = unsafe {
        (
            bake_heap.GetCPUDescriptorHandleForHeapStart(),
            bake_heap.GetGPUDescriptorHandleForHeapStart(),
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize,
        )
    };
    let mut pair_idx = 0usize;

    // SAFETY: live default-heap slab buffers.
    let (inputs_base, scratch_base) =
        unsafe { (inputs_slab.GetGPUVirtualAddress(), scratch_slab.GetGPUVirtualAddress()) };

    let mut items = Vec::with_capacity(staged.len());
    for g in staged {
        let Some(array) = default_uav_buffer(
            device,
            g.array_bytes,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        ) else {
            BAKE_COUNTS.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };

        let base_off = pair_idx * 2 * desc_step;
        let uv_cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu0.ptr + base_off };
        let tex_cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu0.ptr + base_off + desc_step };
        let srv_table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: heap_gpu0.ptr + base_off as u64 };
        pair_idx += 1;

        let uv_srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: g.uv_byte_offset / 4,
                    NumElements: (g.bound_uv_bytes / 4) as u32,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        // SAFETY: live UV buffer resource, validated byte range, and CPU descriptor in `bake_heap`.
        unsafe { device.CreateShaderResourceView(&g.uv_res, Some(&uv_srv_desc), uv_cpu) };

        match &g.validated_alpha {
            Some((tex, fmt, mips)) => {
                let tex_srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: *fmt,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: *mips,
                            PlaneSlice: 0,
                            ResourceMinLODClamp: 0.0,
                        },
                    },
                };
                // SAFETY: validated Texture2D resource and CPU descriptor in `bake_heap`.
                unsafe { device.CreateShaderResourceView(tex, Some(&tex_srv_desc), tex_cpu) };
            }
            None => {
                let null_tex_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: 1,
                            PlaneSlice: 0,
                            ResourceMinLODClamp: 0.0,
                        },
                    },
                };
                // SAFETY: null Texture2D SRV for custom-eval tests.
                unsafe { device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&null_tex_desc), tex_cpu) };
            }
        }

        // SAFETY: live default-heap buffers.
        let (indices_va, array_va) = unsafe { (g.out_indices.GetGPUVirtualAddress(), array.GetGPUVirtualAddress()) };
        let data_va = inputs_base + g.data_offset;
        let descs_va = inputs_base + g.descs_offset;
        let scratch_va = scratch_base + g.scratch_offset;
        let idx_srv = if g.geom.index_width > 0 { g.geom.index_gpu_va & !3 } else { g.source.uv_gpu_va };
        let linkage = ommd::Linkage {
            index_buffer: indices_va,
            index_stride: 4,
            index_format: DXGI_FORMAT_R32_UINT.0,
            base_location: 0,
            array: array_va,
        };
        let uv_refresh = g
            .source
            .uv_refresh
            .map(|(shadow, title_va)| (shadow, title_va, g.uv_refresh_len));
        items.push(PreparedItem {
            geometry_index: g.geom.geometry_index,
            generation: g.source.generation,
            tri_count: g.geom.tri_count,
            constants: g.constants,
            idx_srv,
            decoded_first: g.geom.decoded_first,
            uv_gpu_va: g.source.uv_gpu_va,
            srv_table,
            data_va,
            descs_va,
            scratch_va,
            out_indices: g.out_indices,
            array,
            linkage,
            histogram: g.histogram,
            uv_refresh,
            alpha_host_tex: g.source.alpha_host_tex,
            source_keep: g.source.keep,
        });
    }

    if items.is_empty() {
        return None;
    }

    Some(PreparedBake {
        dest,
        pipe,
        bake_heap,
        sampler_heap,
        sampler_gpu: *sampler_gpu,
        inputs_slab,
        scratch_slab,
        items,
    })
}

/// Records all compute alpha-eval dispatches, barriers, and OMM array builds in
/// `prepared` onto `list4`.
///
/// # Safety
/// Caller must ensure `list4` is open for recording, every resource in `prepared`
/// outlives GPU execution of `list4`, and all sampled alpha textures are in a
/// compute-readable SRV layout/state.
unsafe fn record_prepared_commands(list4: &ID3D12GraphicsCommandList4, prepared: &PreparedBake) {
    // SAFETY: caller upholds list state, resource lifetimes, and SRV states.
    unsafe {
        list4.SetComputeRootSignature(&prepared.pipe.root);
        list4.SetPipelineState(&prepared.pipe.pso);
        let heaps = [Some(prepared.bake_heap.clone()), Some(prepared.sampler_heap.clone())];
        list4.SetDescriptorHeaps(&heaps);
        list4.SetComputeRootDescriptorTable(3, prepared.sampler_gpu);
        for item in &prepared.items {
            let raw_consts = item.constants.as_u32_slice();
            list4.SetComputeRoot32BitConstants(0, BakeConstants::NUM_32BIT_VALUES, raw_consts.as_ptr().cast(), 0);
            list4.SetComputeRootShaderResourceView(1, item.idx_srv);
            list4.SetComputeRootDescriptorTable(2, item.srv_table);
            list4.SetComputeRootUnorderedAccessView(4, item.data_va);
            list4.SetComputeRootUnorderedAccessView(5, item.descs_va);
            list4.SetComputeRootUnorderedAccessView(6, item.linkage.index_buffer);
            list4.Dispatch(item.tri_count.div_ceil(OMM_BAKE_THREADS), 1, 1);
        }

        let npsr = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let mut barriers = Vec::with_capacity(1 + prepared.items.len());
        barriers.push(transition_barrier(&prepared.inputs_slab, uav, npsr));
        for item in &prepared.items {
            barriers.push(transition_barrier(&item.out_indices, uav, npsr));
        }
        list4.ResourceBarrier(&barriers);

        for item in &prepared.items {
            let array_desc = ommd::ArrayDesc {
                histogram_entries: 1,
                histogram: item.histogram.as_ptr(),
                input: item.data_va,
                per_omm: item.descs_va,
                per_omm_stride: std::mem::size_of::<ommd::OmmDesc>() as u64,
            };
            let array_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE(ommd::TYPE_OPACITY_MICROMAP_ARRAY),
                Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
                NumDescs: 1,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    pGeometryDescs: (&raw const array_desc).cast(),
                },
            };
            list4.BuildRaytracingAccelerationStructure(
                &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: item.linkage.array,
                    Inputs: array_inputs,
                    SourceAccelerationStructureData: 0,
                    ScratchAccelerationStructureData: item.scratch_va,
                },
                None,
            );
        }

        let mut uav_barriers = Vec::with_capacity(prepared.items.len());
        for item in &prepared.items {
            uav_barriers.push(uav_barrier(&item.array));
        }
        list4.ResourceBarrier(&uav_barriers);
    }
}

/// Records `prepared` inline on `host.list` before the BLAS build.
#[allow(dead_code)]
pub(crate) fn record_prepared_on_host(
    host: &crate::host::HostList,
    state: &mut crate::draw::State,
    prepared: &PreparedBake,
) -> bool {
    let Ok(list4) = host.list.cast::<ID3D12GraphicsCommandList4>() else {
        return false;
    };
    for item in &prepared.items {
        if let Some((ref shadow, title_va, len)) = item.uv_refresh {
            let (start, span) = shadow.span();
            if title_va >= start && title_va < start.saturating_add(span) {
                let refresh_len = len.min(shadow.left(title_va));
                if refresh_len > 0 {
                    shadow.refresh(
                        host,
                        title_va,
                        refresh_len,
                        crate::askwhy::Ask::sized(crate::askwhy::Who::RtRange, refresh_len),
                    );
                }
            }
        }
    }
    let mut there_all: Vec<crate::barriers::Texture> = Vec::new();
    let mut back_all: Vec<crate::barriers::Texture> = Vec::new();
    let mut seen_tex: HashSet<usize> = HashSet::new();
    for item in &prepared.items {
        let Some(ref copy) = item.alpha_host_tex else { continue };
        let key = Arc::as_ptr(copy) as usize;
        if !seen_tex.insert(key) {
            continue;
        }
        if let Some(layout_now) = host.layout_now(copy) {
            if !crate::barriers::holds(layout_now, crate::barriers::ACCESS_SHADER_RESOURCE) {
                let [to, from] = crate::barriers::around(
                    &copy.texture,
                    [0, 0, 0, 0, 0, 0],
                    layout_now,
                    crate::barriers::ACCESS_SHADER_RESOURCE,
                );
                there_all.push(to);
                back_all.push(from);
            }
        } else {
            let (there, back) = crate::barriers::bracket(copy, crate::barriers::ACCESS_SHADER_RESOURCE);
            there_all.extend(there);
            back_all.extend(back);
        }
    }
    if !there_all.is_empty() {
        crate::barriers::record_textures(&host.list, &there_all);
    }
    // SAFETY: `host.list` is open, `state.host_heaps_and_compute_lost()` invalidates cached
    // compute PSO/root and heaps for subsequent draws, sampled alpha textures were transitioned,
    // and all resources below are pinned via `host.keep`.
    unsafe { record_prepared_commands(&list4, prepared) };
    if !back_all.is_empty() {
        crate::barriers::record_textures(&host.list, &back_all);
    }
    state.host_heaps_and_compute_lost(host);
    host.keep(&prepared.bake_heap);
    host.keep(&prepared.inputs_slab);
    host.keep(&prepared.scratch_slab);
    for item in &prepared.items {
        host.keep(&item.array);
        host.keep(&item.out_indices);
        for r in &item.source_keep {
            host.keep(r);
        }
    }
    true
}

/// Commits `prepared`'s `OmmLink`s and `baked_generation` after recording succeeded.
#[allow(dead_code)]
pub(crate) fn commit_prepared(prepared: &PreparedBake) {
    for item in &prepared.items {
        let keep = vec![item.out_indices.clone()];
        link_omm(
            prepared.dest,
            item.geometry_index,
            Some(OmmLink::new(item.array.clone(), item.linkage, keep)),
        );
        {
            let mut guard = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard
                .as_mut()
                .and_then(|m| m.get_mut(&(prepared.dest, item.geometry_index)))
            {
                entry.baked_generation = item.generation;
            }
        }
        BAKE_COUNTS.dispatched.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn bake_pending(device: &ID3D12Device, dest: u64, geometries: &[BakeGeometryInput]) -> bool {
    let Some(prepared) = prepare_pending(device, dest, geometries) else {
        return false;
    };
    let mut worker_guard = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    if worker_guard.is_none() {
        *worker_guard = BakeWorker::create(device);
    }
    let Some(worker) = worker_guard.as_mut() else {
        prepared.note_aborted();
        return false;
    };
    // SAFETY: worker fence completed before the previous return.
    let ok = unsafe {
        if worker.alloc.Reset().is_err() || worker.list.Reset(&worker.alloc, None).is_err() {
            false
        } else {
            record_prepared_commands(&worker.list, &prepared);
            if worker.list.Close().is_err() {
                false
            } else if let Ok(command) = worker.list.cast::<ID3D12CommandList>() {
                crate::residency::gate(&worker.queue);
                worker.queue.ExecuteCommandLists(&[Some(command)]);
                worker.wait_for_fence(device)
            } else {
                false
            }
        }
    };
    if !ok {
        prepared.note_aborted();
        return false;
    }
    commit_prepared(&prepared);
    true
}

#[allow(dead_code)]
pub(crate) fn summary() -> String {
    let (total, ia, mesh, bindless) = vertex_source_counts();
    format!(
        "omm_sources={total} (ia={ia} mesh={mesh} bindless={bindless}) omm_bake_dispatched={} omm_bake_cached={} omm_bake_failed={} omm_deferred_rebuilds={}",
        BAKE_COUNTS.dispatched.load(Ordering::Relaxed),
        BAKE_COUNTS.skipped_cached.load(Ordering::Relaxed),
        BAKE_COUNTS.failed.load(Ordering::Relaxed),
        BAKE_COUNTS.deferred_rebuilds.load(Ordering::Relaxed),
    )
}

#[cfg(test)]
mod tests {
    /// The shipped bake shader is compiled from today's source: after a change to
    /// `emit_bake_hlsl`, compile it again into `rt_omm_bake/bake.dxil` and update
    /// `SHIPPED_BAKE_SOURCE` (players have no dxc.exe).
    #[test]
    fn the_shipped_bake_is_this_source() {
        let src = clancy_shader::emit::omm_bake::emit_bake_hlsl(None);
        assert_eq!(super::fnv1a64(src.as_bytes()), super::SHIPPED_BAKE_SOURCE, "bake.dxil is stale");
        assert_eq!(&super::SHIPPED_BAKE[..4], b"DXBC");
    }

    use super::*;
    use clancy_shader::emit::omm;

    fn upload(device: &ID3D12Device, bytes: &[u8]) -> Option<ID3D12Resource> {
        let size = (bytes.len() as u64).max(256).next_multiple_of(256);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut r: Option<ID3D12Resource> = None;
        // SAFETY: valid descriptions and out pointer; an upload heap.
        unsafe {
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut r,
                )
                .ok()?;
        }
        let r = r?;
        let mut at: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: an upload buffer mapped for its whole extent.
        unsafe {
            r.Map(0, None, Some(&mut at)).ok()?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len());
            r.Unmap(0, None);
        }
        Some(r)
    }

    fn compile(src: &str) -> Option<Vec<u8>> {
        let dxc = dxc()?;
        let dir = std::env::temp_dir().join("clancy-omm-bake-test");
        std::fs::create_dir_all(&dir).ok()?;
        let (hlsl, out) = (dir.join("t.hlsl"), dir.join("t.dxil"));
        std::fs::write(&hlsl, src).ok()?;
        let ok = std::process::Command::new(dxc)
            .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-Fo"])
            .arg(&out)
            .arg(&hlsl)
            .status()
            .ok()?
            .success();
        ok.then(|| std::fs::read(out).ok()).flatten()
    }

    fn heap(device: &ID3D12Device, kind: D3D12_DESCRIPTOR_HEAP_TYPE) -> Option<ID3D12DescriptorHeap> {
        // SAFETY: a valid heap description and out pointer.
        unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()
        }
    }

    #[test]
    fn a_registered_source_bakes_and_links() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        if !crate::rt_hw::tier_1_2_supported(device) {
            eprintln!("no ray tracing tier 1.2; skipped");
            return;
        }
        let src = omm_bake::emit_bake_hlsl(Some("bool eval_opaque(float2 uv) { return uv.x < Cutoff; }"));
        let Some(bytes) = compile(&src) else {
            eprintln!("no dxc; skipped");
            return;
        };
        if !init_pipeline(device, &bytes) {
            eprintln!("no bake pipeline; skipped");
            return;
        }
        let uvs: [f32; 12] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0];
        // SAFETY: the array's bytes.
        let Some(uv_buf) = upload(device, unsafe {
            std::slice::from_raw_parts(uvs.as_ptr().cast::<u8>(), std::mem::size_of_val(&uvs))
        }) else {
            return;
        };
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        // SAFETY: live buffer and heap.
        let (uv_gpu_va, alpha_srv) =
            unsafe { (uv_buf.GetGPUVirtualAddress(), srv_heap.GetGPUDescriptorHandleForHeapStart()) };
        let source = AlphaSource {
            uv_gpu_va,
            uv_buf_bytes: std::mem::size_of_val(&uvs) as u64,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 0,
            srv_heap,
            alpha_srv,
            cutoff: 0.5,
            alpha_channel: 0,
            flags: 0,
            level: omm_bake::DEFAULT_OMM_LEVEL,
            format: Format::TwoState,
            generation: 1,
            source_kind: SourceKind::Ia,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![uv_buf],
        };
        let dest = 0x7E_0000_2000;
        register_alpha_source(dest, 0, source);
        let input = BakeGeometryInput { geometry_index: 0, tri_count: 2, vertex_count: 6, index_gpu_va: 0, index_width: 0, decoded_first: None };
        let before = omm::linked();
        assert!(bake_pending(device, dest, &[input]), "the bake should have linked");
        assert!(has_omm(dest, 0));
        assert!(omm::linked() > before);
        clear_alpha_source(dest, 0);
    }

    #[test]
    fn slot_check_rejects_overwritten_descriptor_slots() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        let Some(buf_a) = upload(device, &[0u8; 64]) else { return };
        let Some(buf_b) = upload(device, &[0u8; 64]) else { return };
        let raw_a = buf_a.as_raw() as usize;
        // SAFETY: live heap.
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let kept: Arc<Vec<Mutex<Option<ID3D12Resource>>>> = Arc::new(vec![Mutex::new(Some(buf_a.clone()))]);
        let mut src = AlphaSource {
            uv_gpu_va: 0x1000,
            uv_buf_bytes: 64,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 0,
            srv_heap,
            alpha_srv,
            cutoff: 0.5,
            alpha_channel: 3,
            flags: 0,
            level: 2,
            format: Format::TwoState,
            generation: 1,
            source_kind: SourceKind::Ia,
            slot_check: Some((Arc::downgrade(&kept), 0, raw_a)),
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![buf_a],
        };
        assert!(src.slot_is_valid());
        *kept[0].lock().unwrap() = Some(buf_b);
        assert!(!src.slot_is_valid());
        src.slot_check = None;
        assert!(src.slot_is_valid());
    }

    #[test]
    fn span_lookup_matches_sub_allocated_vertex_slices() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let Some(srv_heap) = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) else { return };
        let Some(buf) = upload(device, &[0u8; 64]) else { return };
        // SAFETY: live heap.
        let alpha_srv = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let base_va = 0x7A_0000_1000u64;
        let src = AlphaSource {
            uv_gpu_va: 0x9000_0000,
            uv_buf_bytes: 8 * 100,
            uv_stride: 8,
            uv_offset: 0,
            uv_format: 1,
            srv_heap,
            alpha_srv,
            cutoff: 0.5,
            alpha_channel: 3,
            flags: 0,
            level: 2,
            format: Format::TwoState,
            generation: 42,
            source_kind: SourceKind::Ia,
            slot_check: None,
            uv_refresh: None,
            alpha_host_tex: None,
            keep: vec![buf],
        };
        assert!(register_vertex_span(base_va, 16 * 100, 16, src));
        assert_eq!(vertex_span_for(base_va), Some((base_va, base_va + 16 * 100)));
        assert_eq!(vertex_span_for(base_va + 80), Some((base_va, base_va + 16 * 100)));
        let hit = source_for_vertex(base_va + 80).expect("sub-slice inside span should resolve");
        assert_eq!(hit.uv_gpu_va, 0x9000_0000 + 40);
        assert_eq!(hit.uv_buf_bytes, 8 * 100 - 40);
        assert!(source_for_vertex(base_va + 16 * 100).is_none());
    }

    #[test]
    fn validate_texture2d_srv_desc_rejects_arrays_msaa_depth_and_int() {
        let mut desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_BC7_TYPELESS,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };
        assert_eq!(validate_texture2d_srv_desc(&desc), Some(DXGI_FORMAT_BC7_UNORM));
        let mut array_desc = desc;
        array_desc.DepthOrArraySize = 6;
        assert_eq!(validate_texture2d_srv_desc(&array_desc), None);
        let mut msaa_desc = desc;
        msaa_desc.SampleDesc.Count = 4;
        assert_eq!(validate_texture2d_srv_desc(&msaa_desc), None);
        let mut tex3d_desc = desc;
        tex3d_desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        assert_eq!(validate_texture2d_srv_desc(&tex3d_desc), None);
        let mut deny_desc = desc;
        deny_desc.Flags = D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
        assert_eq!(validate_texture2d_srv_desc(&deny_desc), None);
        let mut depth_desc = desc;
        depth_desc.Format = DXGI_FORMAT_D32_FLOAT;
        assert_eq!(validate_texture2d_srv_desc(&depth_desc), None);
        let mut uint_desc = desc;
        uint_desc.Format = DXGI_FORMAT_R32_UINT;
        assert_eq!(validate_texture2d_srv_desc(&uint_desc), None);
        desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
        assert_eq!(validate_texture2d_srv_desc(&desc), Some(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB));
    }
}
