//! DXIL emission (decision 0003, step 3): a console vertex, pixel, compute
//! or mesh shader as a PC DXIL container (SM 6.6) that host D3D12 accepts.
//! Compute shaders keep the console's thread-group size; one that depends
//! on the lane layout (cross-lane operations) declares the console's wave
//! size (`WaveSize`), so the host device must support it.
//!
//! What the host binds for a translated shader ([`HostShader`]):
//!
//! * **User data** at `b0, space 0` (32-bit root constants or a constant
//!   buffer, per stage): dword `index` holds a root parameter's value, as
//!   [`UserData`] lists. A root-constant dword is the constant. A view
//!   table (CBV/SRV/UAV) is the byte offset of its list in
//!   `t<`[`SLOT_TABLES`]`>` times 8 (below); a sampler table is the byte
//!   offset of its first descriptor in its heap, the descriptor index times
//!   16 (the console's descriptor size). The code adds offsets in the
//!   console's units (32 bytes a view descriptor, 16 a sampler). The heap
//!   bases of dynamic resources are 0 and not listed.
//! * **Descriptors** through SM 6.6 `ResourceDescriptorHeap[]` and
//!   `SamplerDescriptorHeap[]`. The root signature needs
//!   `CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED` and `SAMPLER_HEAP_DIRECTLY_INDEXED`.
//!   - A view descriptor loaded through a root parameter of type `Table` is
//!     the view at the heap slot the host wrote in dword (address / 32) of
//!     the raw buffer `t<`[`SLOT_TABLES`]`>` in [`ROOT_CBV_SPACE`] (listed
//!     in [`HostShader::root_srvs`]): the stage's lists of host view slots,
//!     one per view table.
//!   - A table's constant view is no descriptor of its own: the dword of
//!     its list says where its constants lie, in the raw view of the title
//!     memory the card reads in place ([`heap_view_slot`], by offset:
//!     [`CONSTANTS_IN_HEAP`]) or at the start of a raw view the host made
//!     for them, and the scalar loads of the console code read raw bytes
//!     there.
//!   - A sampler descriptor through a table, and any descriptor through the
//!     heap itself (root types `ResourceHeap`, `SamplerHeap`: an index the
//!     program computes), is at the index the console address gives: the
//!     host heaps keep the title's order for the title's own slots. A
//!     computed view index is clamped to [`view_title_limit`], the null
//!     slot that ends the title's slots in the host heap.
//! * **Immediate samplers** as static samplers `s<n>, space 0`, `n` the
//!   position in [`HostShader::samplers`] (the console sampler words) and
//!   [`HostShader::static_samplers`] (the same decoded into a D3D12 static
//!   sampler description). Comparison sampling: an
//!   immediate sampler it uses has a comparison filter there (bit 0x80);
//!   a heap sampler it uses must be a comparison sampler on the host.
//! * **Root CBVs and root SRVs** (raw buffers) as root descriptors
//!   `b<i>` / `t<i>` in [`ROOT_CBV_SPACE`], `i` the title's root parameter
//!   index ([`HostShader::root_cbvs`], [`HostShader::root_srvs`]); the
//!   address the title sets is the buffer's.
//! * **Vertex fetch**. The title's mesh and
//!   vertex programs fetch vertices themselves with typed-format loads
//!   (`tbuffer_load_format_*`): the format (8_8_8_8 unorm, 16_16 snorm,
//!   2_10_10_10 unorm, 8_8_8_8 and 16_16_16_16 uint...) is in the
//!   instruction, so the translation reads raw bytes and converts them
//!   itself. Their descriptors are built around a root SRV (stride 1, no
//!   record limit): the host binds the root SRV `t<slot>` above with the
//!   address the title sets, nothing more. The vertex index, the stride
//!   and the attribute offset are the shader's own arithmetic on data in
//!   that buffer (per-stream headers), not descriptor fields.
//! * **Buffer views in the heap** are declared by how the shader reads
//!   them: raw (ByteAddressBuffer) for dword loads and stores, atomics and
//!   typed-format loads without an index; structured with the used-resource
//!   entry's stride when indexed; typed with four 32-bit float channels for
//!   `buffer_load_format_*` and `buffer_store_format_*`. The host's view at
//!   that index must be of that kind and start at the console descriptor's
//!   base address (raw: `R32_TYPELESS` with the raw flag), whatever kind the
//!   title's view description says. Typed-format loads from heap
//!   descriptors (1,024 world compute programs, ray-tracing material
//!   resolves) read raw views this way.
//!
//! * **Texture atomics** use a scalar integer UAV. The host binds R32_UINT
//!   for 32-bit operations and R32G32_UINT for 64-bit operations. The latter
//!   require SM 6.6 atomic support on typed and descriptor-heap resources.
//!
//! Entry points: [`translate`] (container bytes as the title passes them
//! at pipeline creation → [`HostShader`]), [`emit`] (the same with the
//! earlier stages already run). The root constants of each stage must
//! cover [`HostShader::user_data_dwords`]. Stability: these types and the
//! binding scheme are what pipeline creation builds on; changes are
//! announced.
//! * **Signatures** as the console container has them (same semantics,
//!   registers and masks), so the input layout and stage linking are the
//!   title's; pixel outputs are plain 32-bit values.
//! * **Mesh shaders** ([`HwStage::Ms`], `ms_6_6`): user data and
//!   descriptors as above (the root constants visible to the mesh stage);
//!   the pipeline is a mesh pipeline (pipeline-state stream, no input
//!   layout) with the title's pixel shader. The thread group is the
//!   console's in lanes (`[numthreads]` in the DXIL), the vertex and
//!   primitive maxima its own, triangles only, no wave size required. The
//!   console numbers groups in x only: the draw path passes the title's
//!   count as `DispatchMesh(x, 1, 1)`. Per-primitive outputs (`PSG1`) are
//!   the console's, without `SV_PrimitiveID` and `SV_CullPrimitive` (the
//!   console never exports them).
//! * **Rectangle lists** ([`rect_list_gs`], `gs_6_6`): the console draws a
//!   rectangle from three vertices; the host has no such topology. A
//!   pipeline the title makes for rectangles (topology type 19) gets a
//!   geometry shader of ours between the translated vertex and pixel
//!   shaders and draws triangle lists with the title's own vertex counts.
//!   It binds nothing.

mod abi;
mod alike;
mod bitcode;
/// Typed buffer accesses run on the host GPU (normalized codes, d16 data).
#[cfg(test)]
mod buffer_tests;
#[cfg(test)]
mod rounds_tests;
pub(crate) mod by_hash;
pub use by_hash::{code_key, draws_cables, rules_for};
pub mod typed_counts;
pub mod sites;
mod container;
mod counted;
pub mod handed;
#[cfg(any(feature = "host", all(test, windows)))]
pub mod host;
mod leave;
mod lens;
mod lower;
mod strands;
mod made;
mod meshexact;
mod own_bits;
mod postfx;
mod rect;
mod sampler;
mod shader;
mod thirds;
mod threading;
pub mod validator;
mod wave;

use crate::dxbc::{Container, FourCC};
use crate::native::{HwStage, NativeProgram, RootType};
use crate::{ShaderError, io, ir, resource, structure};

pub use postfx::{Strips, postfx_asked, postfx_key, postfx_strip_flags, postfx_strips_for, with_postfx_strips};
pub use sampler::StaticSampler;
pub use lens::has_wide_lens;
pub use strands::has_told_strands;
pub use thirds::has_thirds;
pub use lower::{with_agreed_branches, with_first_bits_of_nothing, with_idle_lds_reads, with_own_turns, with_rooted, with_tables, with_typed_counts, with_unknown_rows,
    host_amd, host_float_bits, host_nvidia, host_ray_queries, host_uses_wave32, set_host_amd, set_host_max_wave,
    host_sparing_barycentrics, set_host_nvidia, set_host_ray_queries, set_host_sparing_barycentrics,
};
pub use lower::raw_rays::{has_raw_rays, with_raw_rays};
pub use lower::reflection_color::raw_reflection_for;
pub use rect::rect_list_gs;
pub use shader::{
    BYTES_IN_HEAP, CONSTANTS_IN_HEAP, CONSTANTS_REACH, GLASS_SMUDGE_FULL_BIT, GLASS_SMUDGE_SLOT_MASK, MEMORY_FAULTS,
    MEMORY_PAGES, ROOTED_CBV, TABLED_SRV, WHOLE_LIST, LIST_LEAD, LISTED_SHIFT, LISTED_SLOT, ROOT_CBV_SPACE, SAMPLER_SPACE, SLOT_FAULTS, SLOT_MEMORY, SHIFT_STRUCTURE, SLOT_SHIFTS, SLOT_STRIDES,
    SLOT_STRIDES_COUNT, SLOT_TABLES, USER_DATA_SPACE, USER_GLASS_SMUDGE_UAV, USER_GROUP_BASE, USER_MEMORY_BASE,
USER_FRAMES, USER_STRANDS, USER_QUAD_MASK, USER_REFLECTION_FRAME, USER_REFLECTION_RESOLVE, USER_POSTFX_STRIPS, USER_RAW_SHIFTS, USER_ZERO,
    USER_VIEW_ADDRESS, USER_VIEW_BIAS, VIEW_INTEGER, VIEW_SIGNED, VIEW_STRIDE_BITS, heap_view_slot, set_view_heap_limit, set_view_title_limit, view_heap_limit, view_title_limit,
};
pub use shader::{LOOP_REPORT_ENTRIES, loop_report_read, loop_report_slot};

/// The loop limit without an override: 2^20.
pub const DEFAULT_LOOP_LIMIT: u32 = lower::LOOP_LIMIT;

/// Reflection ray budget cull pass (`03e3e26783a5799b`), dispatched once per layer with the
/// layer in s6: 0 opaque, 1 glass, 2 water. With `CLANCY_RR=1`, the host supplies per-layer
/// 2x2 block sub-sampling counts (`1..=4`, 0 = stock title budget) via `USER_REFLECTION_FRAME`
/// dword [`REFLECTION_KEEP_MASK`].
pub(crate) const RAY_BUDGET_CULL: [u8; 16] = [
    0x46, 0x5a, 0x92, 0x75, 0xaf, 0x3b, 0xb2, 0xb2, 0xd1, 0x75, 0x0b, 0xf4, 0x5f, 0x96, 0x21, 0xa6,
];

/// `USER_REFLECTION_FRAME` dword holding per-layer full-grid sub-sampling codes (`0` stock,
/// `1..=4` fixed 2x2 S_4, `5` adaptive 1/16..1/4, `6` adaptive 1/8..1/2, `7` adaptive 1/4..1.00):
/// bits 0..=2 opaque (`layer == 0`), bits 4..=6 glass (`layer == 1`), bits 8..=10 water (`layer == 2`).
pub const REFLECTION_KEEP_MASK: u32 = 1;

/// Where the opaque ray pre-pass and its screen-space variant form the sample-table texel and read
/// the title's frame counter (constant byte 0x180).
#[derive(Clone, Copy)]
pub(crate) struct SampleCycle {
    pub table: usize,
    pub frame_read: usize,
    pub frame_sgpr: u8,
}

static NO_RR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_no_rr() {
    NO_RR.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// `CLANCY_RR=1`: Ray Reconstruction is active.
pub fn rr_enabled() -> bool {
    if NO_RR.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    static RR: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *RR.get_or_init(|| std::env::var_os("CLANCY_RR").is_some_and(|v| v == "1"))
}

/// Ray Reconstruction accumulates longer than the title's 8-frame reflection history, so with
/// `CLANCY_RR=1` each pixel's ray sample sequence has the 64-frame period of the frame counter.
pub(crate) fn sample_cycle(digest: [u8; 16]) -> Option<SampleCycle> {
    const OPAQUE: [u8; 16] = [0x33, 0xf4, 0xd8, 0x6f, 0x45, 0xf9, 0x18, 0x6a, 0xbc, 0x1f, 0xce, 0x2d, 0x84, 0x3c, 0x01, 0x8b];
    const OPAQUE_SSR: [u8; 16] = [0xad, 0x9b, 0x96, 0x01, 0xbb, 0x2b, 0x2a, 0x5e, 0x7a, 0x77, 0xfb, 0xdc, 0x6a, 0x44, 0x12, 0x60];
    if !rr_enabled() {
        return None;
    }
    match digest {
        OPAQUE => Some(SampleCycle { table: 0x1930, frame_read: 0x19dc, frame_sgpr: 56 }),
        OPAQUE_SSR => Some(SampleCycle { table: 0x1980, frame_read: 0x1a3c, frame_sgpr: 64 }),
        _ => None,
    }
}

/// Offsets in the opaque ray pre-pass (`fd8393c7f4e0e3da`): `v_cvt_f32_ubyte1` of the table read
/// (phi; `ubyte0`, u1, follows at +4), the image load that reads the pixel in v[10:11], and the
/// try counter s15 of the GGX loop.
pub(crate) const RAY_NUMBERS_CVT: usize = 0x1ab8;
pub(crate) const RAY_NUMBERS_PIXEL: usize = 0x0328;
pub(crate) const RAY_NUMBERS_TRY: usize = 0x1a90;

/// `USER_REFLECTION_RESOLVE` dword of the extent of the water or alpha resolve (0: the opaque resolve's).
pub const WATER_RESOLVE_EXTENT: u32 = 16;

/// The prepass whose sample-table numbers are replaced by a per-pixel, per-frame hash.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RayPass {
    /// Opaque ray pre-pass (`fd8393c7f4e0e3da`), at [`RAY_NUMBERS_CVT`].
    Opaque,
    /// Water ray pre-pass (`049459e0c78e0d50`) and its screen-space variant (`11276d0c8bbe180a`):
    /// every `v_cvt_f32_ubyte0`/`ubyte1` of a `buffer_load_format_x` result, which only the GGX
    /// loop's table read is.
    Water,
}

pub(crate) fn ray_numbers(digest: [u8; 16]) -> Option<RayPass> {
    const WATER_SSR: [u8; 16] = [0x05, 0x88, 0xa5, 0x45, 0x32, 0x26, 0xb3, 0xbd, 0x8a, 0x99, 0xd2, 0x58, 0x65, 0x1f, 0xe7, 0x7f];
    const WATER: [u8; 16] = [0x73, 0x68, 0x2c, 0x7e, 0x5b, 0xb2, 0x57, 0x4b, 0x4e, 0xf8, 0xf1, 0xa0, 0x91, 0xcc, 0x47, 0x32];
    if !rr_enabled() {
        return None;
    }
    match digest {
        WATER_SSR | WATER => Some(RayPass::Water),
        _ => {
            sample_cycle(digest).filter(|cycle| cycle.table == 0x1930)?;
            Some(RayPass::Opaque)
        }
    }
}

/// The iteration count after which a translated loop is left, per lane and
/// per entry into the loop: [`DEFAULT_LOOP_LIMIT`].
///
/// With the `diagnostics` feature, `CLANCY_SHADER_LOOP_LIMIT` (decimal or
/// `0x` hex, at least 1) sets it instead. A loop that hits the limit in
/// every lane of a full-screen pass still runs for seconds (2^20 times a
/// 4K screen is about 10^13 iterations); a much lower limit shows whether
/// such loops are what makes a frame slow. The value is part of the
/// translation, so the shader cache must key on it (`clancy-gpu`'s does).
pub fn loop_limit() -> u32 {
    static LIMIT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        if cfg!(feature = "diagnostics") {
            parse_loop_limit(std::env::var("CLANCY_SHADER_LOOP_LIMIT").ok().as_deref())
        } else {
            lower::LOOP_LIMIT
        }
    })
}

/// Whether a lane stopped by the iteration limit ([`loop_limit`]) says so:
/// with the `diagnostics` feature and `CLANCY_LOOP_REPORT` set (not `0`),
/// the back edge that stops it stores the program's hash and the loop
/// header's console offset into the host's report buffer
/// ([`loop_report_slot`], `shader::Shader::report_loop`), and the host says
/// each loop once (`clancy-gpu`'s `loopreport`). So one run names every
/// program whose loop ends at the limit and not by its own test: a
/// translation that does not end (a value two host waves do not share), or
/// a count read from data the host has not got. The store changes the
/// translation, so the switch is part of the shader cache's key
/// ([`crate::SWITCHES`]); a pixel program with it writes a view, which the
/// card may run without early depth tests.
pub fn loop_report() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(feature = "diagnostics") && std::env::var_os("CLANCY_LOOP_REPORT").is_some_and(|v| v != "0")
    })
}

/// `CLANCY_EARLY_DEPTH` (F1 > Advanced > Early depth test): whether a pixel
/// program whose console code tests depth and stencil before it runs gets
/// D3D12's early depth-stencil test too (`lower::early_depth`). On unless
/// `0`, as Clancy ships it (its launcher sets `1`). Off, the host tests
/// after the program wherever it writes to unordered views or discards, and
/// those writes land for pixels the test then rejects: for tests only. Part
/// of the translation: the shader cache keys on it ([`crate::SWITCHES`]).
pub fn early_depth_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| early_depth_from(std::env::var("CLANCY_EARLY_DEPTH").ok().as_deref()))
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`fast_fp`] as if `CLANCY_FAST_FP` were unset or `1`
    /// (`Some(true)`) or `0` (`Some(false)`), whatever the environment says.
    pub(crate) static TEST_FAST_FP: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `CLANCY_FAST_FP` (on; `0` or `off` turns it off, [`on_by_default`]): the fast float
/// lowering. LLVM `fast` flags on 32-bit float sums, differences, products and quotients
/// outside the strict cone (`bitcode/fastfp.rs`: position, depth, layer and viewport
/// index, clip and cull outputs, quotients, values that may be infinite; not what the
/// title's class tests read, which are compares of the bits); a 16-bit narrowing as the
/// host's one conversion; float `max`/`min` without the test that orders -0 below +0; `med3` as a clamp or a median without the NaN rule;
/// sine and cosine without the exact zeros; a legacy multiply as a plain product where the
/// program tests no float class and no factor may be infinite (`lower.rs`). With `0`,
/// every translation is as it was before the switch. Part of the translation: the shader
/// cache keys on it ([`crate::SWITCHES`]).
pub(crate) fn fast_fp() -> bool {
    if EXACT.get() {
        return false;
    }
    #[cfg(test)]
    if let Some(on) = TEST_FAST_FP.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_FAST_FP").ok().as_deref()))
}

thread_local! {
    /// See [`with_exact_floats`].
    static EXACT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` without the fast float lowering ([`fast_fp`]) if `on`, on this thread: for a program whose picture it spoils.
pub fn with_exact_floats<R>(on: bool, f: impl FnOnce() -> R) -> R {
    let before = EXACT.replace(on || EXACT.get());
    let out = f();
    EXACT.set(before);
    out
}

/// `CLANCY_CLASS_CONE=1` (off), with [`fast_fp`]: in a program that
/// tests a float's class, a legacy multiply keeps its rule only where such a test, or an output
/// that must stay exact, reads what it gives, or where the program itself can make a factor
/// infinite or the sign of a zero matter; elsewhere it is the plain product. And where one
/// factor alone may be infinite, only the other is compared with zero, in every program
/// (`bitcode/fastfp.rs` `relax_products`). Off: infinities read from memory are not seen, a
/// NaN spreads through the title's filters as black or bright dots, and the gain (0.1 to 0.3 ms
/// a frame, a guess) is not measured. A trial switch: it goes once it is. In [`crate::SWITCHES`].
/// Unset, it is on for [`lean`] programs.
pub(crate) fn class_cone() -> bool {
    static ASKED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let asked = *ASKED.get_or_init(|| match std::env::var("CLANCY_CLASS_CONE").ok()?.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    });
    fast_fp() && asked.unwrap_or_else(lean)
}

static LEAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    /// For tests on this thread: what [`set_lean`] was told.
    pub(crate) static TEST_LEAN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// For the programs of the native renderer's pack, in this process: [`class_cone`] unless the environment says otherwise, and the
/// bounds of a raw view's reads shared (`bitcode::opt::more`, `share_address_bounds`): for a host whose raw views begin less than 2 GiB
/// early, short addresses in a table's word among them (the native renderer's end at 2 GiB). The programs of Clancy's own renderer stay as
/// they are, and so do the translations players keep.
pub fn set_lean(on: bool) {
    LEAN.store(on, std::sync::atomic::Ordering::Relaxed);
}

static TIDY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For the programs of the native renderer's pack on an AMD card, in this process: the clean-up stage of [`set_lean`] and no more of it. What else
/// that gives up or writes otherwise (the bounds of slots in the heap, programs of ours, mesh programs' groups, the early depth test) stays.
pub fn set_tidy(on: bool) {
    TIDY.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether a program goes through the clean-up stage: [`set_tidy`] or [`lean`].
pub fn tidy() -> bool {
    lean() || TIDY.load(std::sync::atomic::Ordering::Relaxed) && !PLAIN.get()
}

pub fn lean() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_LEAN.get() {
        return on && !PLAIN.get();
    }
    LEAN.load(std::sync::atomic::Ordering::Relaxed) && !PLAIN.get()
}

/// An AMD card programs are made for with the care its driver wants ([`set_radeon`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Radeon {
    /// The RX 6000 cards.
    Rdna2,
    /// The RX 7000 cards, with AMD's own driver.
    Rdna3,
    Later,
}

static RADEON: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// For the programs of the native renderer's pack on an AMD card, in this process. Without this care such cards were lost in the first
/// pictures of the world. What it does:
///
/// * a pixel program's place in a heap, where the lanes have one place together, is read from the first of them and bounded after that
///   (`bitcode::opt::more`, `views_of_the_first_lane`): the driver can else open a place far outside the heap;
/// * no lane asks its quad whether to go on past a kill ([`translate_built`]);
/// * what a group's threads hand each other through memory is coherent for all of them (`shader::Shader::coherent_views`): the console
///   runs a group on one unit of its card, these cards on two with a cache each;
/// * one program's places are said to differ between lanes on RX 6000 cards (`shader::Shader::heap_handle`).
///
/// The programs of Clancy's own renderer stay as they are, and so do the translations players keep.
pub fn set_radeon(card: Option<Radeon>) {
    let word = match card {
        None => 0,
        Some(Radeon::Rdna2) => 1,
        Some(Radeon::Later) => 2,
        Some(Radeon::Rdna3) => 3,
    };
    RADEON.store(word, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
thread_local! {
    /// The card on this thread, over [`set_radeon`] (tests).
    pub(crate) static TEST_RADEON: std::cell::Cell<Option<Radeon>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn radeon() -> Option<Radeon> {
    #[cfg(test)]
    if let Some(card) = TEST_RADEON.get() {
        return Some(card);
    }
    match RADEON.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        1 => Some(Radeon::Rdna2),
        3 => Some(Radeon::Rdna3),
        _ => Some(Radeon::Later),
    }
}

thread_local! {
    /// See [`without_lean`].
    static PLAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` as if nobody had asked for [`set_lean`], on this thread: the other form of a program that some driver refuses as it is.
pub fn without_lean<R>(f: impl FnOnce() -> R) -> R {
    let before = PLAIN.replace(true);
    let out = f();
    PLAIN.set(before);
    out
}

/// `CLANCY_CBUF_DWORD` (on; `0` off, [`on_by_default`]): a dword read at a computed address of a
/// constant buffer whose place in its row is known is taken from the row at once
/// (`lower.rs` `cbuffer_dword`). In [`crate::SWITCHES`].
pub(crate) fn cbuf_dword() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_CBUF_DWORD").ok().as_deref()))
}

static WIDER_CABLES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether cables are made half a pixel wider on either side, for a card that draws them without conservative rasterization (`by_hash::WIDER_CABLES`).
pub fn set_wider_cables(wider: bool) {
    WIDER_CABLES.store(wider, std::sync::atomic::Ordering::Relaxed);
}

fn wider_cables() -> bool {
    WIDER_CABLES.load(std::sync::atomic::Ordering::Relaxed)
}

/// `CLANCY_NATIVE_SHADER_CABLES` (on; `0` off, [`on_by_default`]): a power cable keeps all of its pixels (`by_hash::CABLES`).
/// In [`crate::SWITCHES`].
fn cables() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_NATIVE_SHADER_CABLES").ok().as_deref()))
}

/// `CLANCY_LOOP_ALIKE` (on; `0` off, [`on_by_default`]): what every lane holds alike is followed
/// through loops some lanes leave or skip a part of (`bitcode/opt/more/lanes.rs`
/// `split_joins`), and through half-float conversions. In [`crate::SWITCHES`].
pub(crate) fn loop_alike() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_LOOP_ALIKE").ok().as_deref()))
}

/// `CLANCY_PAIRED_LANE_READS=1` (off): a first-lane read some lanes may skip asks the other
/// half wave whether it has a lane and for its value in one meeting instead of two
/// (`lower.rs` `exchange_two`). In [`crate::SWITCHES`].
pub(crate) fn paired_lane_reads() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLANCY_PAIRED_LANE_READS").is_ok_and(|v| v.trim() == "1"))
}

/// Whether the switch `name`, asked once, is on ([`on_by_default`]).
fn switched_on(is: &std::sync::OnceLock<bool>, name: &str) -> bool {
    *is.get_or_init(|| on_by_default(std::env::var(name).ok().as_deref()))
}

/// `CLANCY_NATIVE_SHADER_RAY_SOUND` (on; `0` off): on an AMD card the programs that trace are the form that keeps a ray which comes from or goes to
/// infinity, or goes nowhere, from the card (`shaders/replace/sound_rays.hlsli`). In [`crate::SWITCHES`]. (Origin: NOTICE.md.)
pub fn ray_sound() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    lower::host_amd() && switched_on(&ON, "CLANCY_NATIVE_SHADER_RAY_SOUND")
}

/// `CLANCY_NATIVE_SHADER_DWORD_COMPARES` (on; `0` off): on an AMD card 64-bit whole numbers are compared by their dwords, the high ones first
/// (`lower.rs`, `Lower::compare64`). AMD's compiler puts them in order as if the dwords were swapped where both sides have one alike. Every value has
/// the same answer both ways. In [`crate::SWITCHES`]. (Origin: NOTICE.md.)
fn dword_compares() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    radeon().is_some() && switched_on(&ON, "CLANCY_NATIVE_SHADER_DWORD_COMPARES")
}

/// `CLANCY_NATIVE_SHADER_SPLIT_JOINS` (on; `0` off): on an AMD card a descriptor joined where lanes that took a branch of their own meet again is each
/// lane's own from the start (`lower.rs`, `Lower::split_join`). The whole wave does not take the branch instead: AMD's compiler crashed on that wider
/// form, and RX 7000 and RX 9000 cards were lost. In [`crate::SWITCHES`]. (Origin: NOTICE.md.)
pub fn joins_apart() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    radeon().is_some() && switched_on(&ON, "CLANCY_NATIVE_SHADER_SPLIT_JOINS")
}

/// `CLANCY_NATIVE_SHADER_HELPER_AT_ENTRY` (on; `0` off): on an RX 7000 card the programs that would ask in a loop whether a lane is a helper
/// ([`asks_in_rounds`]) ask once, as they begin. In [`crate::SWITCHES`]. (Origin: NOTICE.md.)
pub fn helper_at_entry() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    radeon() == Some(Radeon::Rdna3) && switched_on(&ON, "CLANCY_NATIVE_SHADER_HELPER_AT_ENTRY")
}

/// Whether `p` asks in a loop whether a lane is a helper, and nowhere behind an export, where a lane may have become one: then the answer at the entry
/// stands for it too. All 3162 of the game's programs that ask in rounds are so. AMD's driver was seen to hang in eight of them on RX 7000 cards.
fn asks_in_rounds(p: &ir::Program) -> bool {
    let reach = |from: usize| {
        let (mut seen, mut todo) = (vec![false; p.blocks.len()], p.blocks[from].exit.successors().to_vec());
        while let Some(b) = todo.pop() {
            if !std::mem::replace(&mut seen[b], true) {
                todo.extend(p.blocks[b].exit.successors().iter());
            }
        }
        seen
    };
    let asks = |i: &crate::ir::Inst| i.name() == "v_readfirstlane_b32";
    let within = |insts: &[crate::ir::Inst]| insts.iter().any(asks);
    let mut round = false;
    for (b, block) in p.blocks.iter().enumerate() {
        round |= within(&block.insts) && reach(b)[b];
        if let Some(at) = block.insts.iter().position(|i| i.name().starts_with("exp")) {
            let after = reach(b);
            if within(&block.insts[at..]) || (0..after.len()).any(|o| after[o] && within(&p.blocks[o].insts)) {
                return false;
            }
        }
    }
    round
}

/// Whether the program of `container` is made otherwise on this card since the number 11 of the pack ([`asks_in_rounds`]).
pub fn radeon_made_anew(container: &[u8]) -> bool {
    let Some(native) = Container::parse(container).ok().and_then(|c| translated_program(&c).ok()) else { return false };
    if native.stage == HwStage::Cs {
        return true;
    }
    // (What cannot be read here is made again, which is never wrong.)
    let Ok(p) = crate::spill::build(&native) else { return true };
    let wide = |i: &crate::ir::Inst| i.name().starts_with("v_mad_u64") || i.name().contains("cmp") && (i.name().contains("_u64") || i.name().contains("_i64"));
    p.blocks.iter().any(|b| b.insts.iter().any(wide)) || native.stage == HwStage::Ps && helper_at_entry() && asks_in_rounds(&p)
}

/// A translation switch's value where the switch is on by default: off with `0`, `off`,
/// `false`, `no` or an empty value (trimmed, any case), else on; unset is on.
fn on_by_default(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "" | "0" | "off" | "false" | "no"))
}

#[cfg(test)]
#[test]
fn on_by_default_is_on_unless_turned_off() {
    assert!(on_by_default(None));
    for on in ["1", " 1 ", "on", "ON", "true", "yes"] {
        assert!(on_by_default(Some(on)), "{on:?}");
    }
    for off in ["0", " 0 ", "0\r", "off", " OFF ", "false", "no", ""] {
        assert!(!on_by_default(Some(off)), "{off:?}");
    }
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`smem_vec`], whatever the environment says.
    pub(crate) static TEST_SMEM_VEC: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `CLANCY_SMEM_VEC` (on; `0` turns it off): multi-dword `s_buffer_load_dwordx2/x4/x8/x16`
/// (SRV, heap-picked buffer, dynamic table constants) and `global_load_dwordx2/x3/x4` emit
/// vectorized `rawBufferLoad` calls (up to 4 dwords, `mask = (1 << len) - 1, align = 4`)
/// instead of one 1-dword load (plus offset add, `shifted` wrap check, and `UMin` clamp) per
/// dword. Matches `buffer_load`'s and `constants_row`'s existing multi-dword `rawBufferLoad`
/// lowering. Exact: D3D12 `rawBufferLoad` bounds-checks per 32-bit component. Part of the
/// translation: the shader cache keys on it ([`crate::SWITCHES`]).
pub fn smem_vec() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_SMEM_VEC.get() {
        return v;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLANCY_SMEM_VEC").map_or(true, |v| v.trim() != "0"))
}

/// `CLANCY_ROOT_CONSTANTS` (on with an NVIDIA card; `1` with any, `0` with none): the constant
/// views a program reads most, of those it loads from fixed places in its tables, are read
/// through root constant buffers of the host's ([`HostShader::rooted`]) instead of raw loads
/// from the bytes the table's list names. The card then has them as constants, not as memory
/// reads through a descriptor. Part of the translation: the shader cache keys on it
/// ([`crate::SWITCHES`]).
pub fn rooted_constants() -> bool {
    static ASKED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let asked = *ASKED.get_or_init(|| match std::env::var("CLANCY_ROOT_CONSTANTS").ok()?.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    });
    asked.unwrap_or_else(host_nvidia)
}

/// `CLANCY_NATIVE_SHADER_ENDLESS_LIGHT` (on; `0` off, [`on_by_default`]): on NVIDIA's cards, whose programs alone are cleaned up whole ([`lean`]), a legacy
/// product of the program at hand keeps its rule beside every factor that is not seen to be finite, a value read from a picture among them, if it is one of
/// [`ENDLESS_LIGHT_PROGRAMS`]; and it is written without the `fast` flag, as is all that its factors are made of: by that flag the driver could take the rule out again
/// (`bitcode/fastfp.rs`, `keep_products_whole`). In [`crate::SWITCHES`].
pub(crate) fn whole_products() -> bool {
    has_whole_products(by_hash::current_hash())
}

/// [`whole_products`] of program `hash`, on the card programs are made for.
pub fn has_whole_products(hash: u64) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let asked = || *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_NATIVE_SHADER_ENDLESS_LIGHT").ok().as_deref()));
    lean() && leaves_endless_light_out(hash) && asked()
}

/// Whether program `hash` is one of [`ENDLESS_LIGHT_PROGRAMS`].
pub fn leaves_endless_light_out(hash: u64) -> bool {
    ENDLESS_LIGHT_PROGRAMS.contains(&hash)
}

/// Those programs. (For the test of who gets them anew.)
pub fn leave_endless_light_out() -> impl Iterator<Item = u64> {
    ENDLESS_LIGHT_PROGRAMS.into_iter()
}

/// Programs behind the traced reflections that blend the rays of a pixel's neighbours and of the frames before. Each weighs a ray's light by
/// `1 / (1 + s * its brightness)`: where the light is endless the weight is nought, and as on the console nought times anything is nought, the ray is left
/// out. The clean-up of NVIDIA's cards took what a picture holds for finite and asked for nought at the light alone, so nought times an endless light was
/// no number, and went on over the neighbours and the frames.
///
/// Told by their code: in the packs before number 10 each has such a weight with the rule at the light's side alone, and a way from there to a picture it
/// writes. That a picture holds endless light there in play is known where Ray Reconstruction gathers the rays (`shaders/rr_energy.hlsl` of the renderer), and
/// not shown elsewhere. Other programs have such weights too; these alone were held against what they were.
///
/// Two of them add such a light up once more by products without the rule, on the console too. In `ca51795af843817e` the test behind that sum is false for no
/// number, so the point keeps its own light, weighed with the rule: a point endless in every colour gives nought, one endless in a single colour no number
/// (read in the title's own code; only where it stores the light plainly, for its other way makes nought of no number anyhow). In `9a33a94e28209a2f` it is
/// two products of 280.
const ENDLESS_LIGHT_PROGRAMS: [u64; 25] = [
    0x0687_86c4_b7e0_4851, 0x0ffd_3b91_1e35_e7d0, 0x1069_ceb5_74bc_92ca, 0x2d16_a9b3_0ad8_b6bb, 0x3499_2f2b_65a7_89a5,
    0x3c9d_23fa_83d6_3d43, 0x4031_c6c0_5fa7_ec48, 0x441c_0b39_40dd_fa2d, 0x5bd8_c98d_531f_1ffb, 0x6338_1c32_50b2_87fa,
    0x6547_aeee_f562_cc81, 0x70b2_05a9_bd63_b9f0, 0x7188_3e40_620a_567a, 0x7805_46be_ec57_8f2c, 0x81c5_35cf_85fd_9fd5,
    0x9a33_a94e_2820_9a2f, 0xa1e3_9804_6e06_4c21, 0xb1ef_93ea_4cf2_4e66, 0xc2e7_9432_ea3a_a5fe, 0xc6e2_5bcb_f786_246b,
    0xca51_795a_f843_817e, 0xcdaa_46da_629c_a631, 0xdce0_85c0_7b94_14b6, 0xefa0_8e9c_39dd_660b, 0xff6f_df23_ce0b_9048,
];

static INTEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For the programs of the native renderer's pack on an Intel card with Intel's own driver, in this process: what that driver's compiler wants
/// otherwise ([`no_live_quads`], [`bytes_apart`], [`lds_fence`], [`typed_counts`]). Each has a switch that takes it off. The programs for every other card stay as they are, byte for byte.
pub fn set_intel(on: bool) {
    INTEL.store(on, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
thread_local! {
    /// Whether the card is one of Intel's on this thread, over [`set_intel`] (tests).
    pub(crate) static TEST_INTEL: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn intel() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_INTEL.get() {
        return on;
    }
    INTEL.load(std::sync::atomic::Ordering::Relaxed)
}

/// `CLANCY_NATIVE_SHADER_NO_LIVE_QUADS` (on; `0` off, [`on_by_default`]): on an Intel card no pixel program's killed lanes ask their quad
/// whether to go on ([`translate_as_usual`]). In [`crate::SWITCHES`].
fn no_live_quads() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    intel() && *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_NATIVE_SHADER_NO_LIVE_QUADS").ok().as_deref()))
}

/// `CLANCY_NATIVE_SHADER_FOG_BURSTS` (on; `0` off, [`on_by_default`]): on NVIDIA's cards ([`set_lean`]) the march through the fog is ours for fifteen of
/// its 32 kinds of tile (`FOG_TILES` in the pack's `lib.rs`), which asks for what a step reads in a few bursts; off, it is the translation there too,
/// as on every other card. In [`crate::SWITCHES`].
pub fn fog_bursts() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    lean() && *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_NATIVE_SHADER_FOG_BURSTS").ok().as_deref()))
}

/// `CLANCY_NATIVE_SHADER_BYTES_APART` (on; `0` off, [`on_by_default`]): on an Intel card a `v_perm_b32` that puts bytes together from more than one
/// distance, a swap of a word's bytes among them, takes each by itself (`lower/perm.rs`, `bytes_apart`). Intel's compiler knows a byte swap in the
/// shifts and masks of the whole word, and made a wrong one of it on the B series, the low byte twice. In [`crate::SWITCHES`]. (Origin: NOTICE.md.)
fn bytes_apart() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    intel() && *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_NATIVE_SHADER_BYTES_APART").ok().as_deref()))
}

/// `CLANCY_NATIVE_SHADER_LDS_FENCE` (on; `0` off, [`on_by_default`]): on an Intel card a fence of the group's memory, with no wait for its threads,
/// goes before each access to it in a compute program whose console wave is one of the host's (`lower.rs`, `Lower::inst`). The console runs a wave's
/// lanes in step, so that one reads what another stored by the instruction before; the host promises no such thing, and Intel's compiler moves the
/// read ahead: tiles of 8 x 8 shadows lit or dark at random. In [`crate::SWITCHES`]. (Origin: NOTICE.md.)
fn lds_fence() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    intel() && *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_NATIVE_SHADER_LDS_FENCE").ok().as_deref()))
}

/// `CLANCY_NATIVE_SHADER_JOINED_ADDITIONS` (on; `0` off, [`on_by_default`]): on an Intel card the lanes of a wave that add to one counter do it once
/// between them, with their sum, in the compute program [`BINNED_RAYS`] (`lower/joined_adds.rs`). Each of its threads, one ray of the indirect light, adds
/// to its probe's total and to one of the eight ways of its tile of the screen, and reads neither back; one addition to a counter waits for the other. On
/// an Arc B580 it took 0.67 ms of a frame and 0.19 ms so, by a report; not measured here. The counters end as they did. In
/// [`crate::SWITCHES`]. (Origin: NOTICE.md.)
pub fn joins_additions(hash: u64) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    hash == BINNED_RAYS && intel() && *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_NATIVE_SHADER_JOINED_ADDITIONS").ok().as_deref()))
}

/// The program that sorts the rays of the indirect light by their ways ([`joins_additions`]).
const BINNED_RAYS: u64 = 0xcb6a_dcc6_da26_13ff;

static BARYCENTRICS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether the card the pack is for, in this process, has barycentrics: a pixel's weights (`SV_Barycentrics`) and a parameter's values at the three
/// corners. One without refuses every program that asks for either, so a program whose usual form does is made once more so that it does not
/// ([`without_barycentrics`]). All others are what they are for a card with them, byte for byte.
pub fn set_host_barycentrics(there: bool) {
    BARYCENTRICS.store(there, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
thread_local! {
    /// Whether the card has them on this thread, over [`set_host_barycentrics`] (tests).
    pub(crate) static TEST_BARYCENTRICS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// Barycentrics nobody reads are not asked for on this thread, over [`set_host_sparing_barycentrics`] (tests).
    pub(crate) static TEST_SPARING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// A program that counts as one of [`by_hash::NO_WEIGHTS`] (tests).
    pub(crate) static TEST_NO_WEIGHTS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Whether the card has them ([`set_host_barycentrics`]).
pub fn host_barycentrics() -> bool {
    #[cfg(test)]
    if let Some(there) = TEST_BARYCENTRICS.get() {
        return there;
    }
    BARYCENTRICS.load(std::sync::atomic::Ordering::Relaxed)
}

thread_local! {
    static WITHOUT_BARYCENTRICS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with the programs made on this thread asking for no barycentrics, which is right for those of [`by_hash::NO_WEIGHTS`]. The rasterizer
/// interpolates every parameter: a weight that comes to a read through a join is taken for the card's own ([`crate::io::raise`]). As a number a weight
/// is zero: what is left of it in a register nobody wrote.
pub(crate) fn without_barycentrics<R>(f: impl FnOnce() -> R) -> R {
    struct Before(bool);
    impl Drop for Before {
        fn drop(&mut self) {
            WITHOUT_BARYCENTRICS.set(self.0);
        }
    }
    let _before = Before(WITHOUT_BARYCENTRICS.replace(true));
    f()
}

/// Whether the program being made may ask for barycentrics.
pub(crate) fn may_ask_for_barycentrics() -> bool {
    !WITHOUT_BARYCENTRICS.get()
}

static NO_LISTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For a host that binds constant views as root constant buffers but no lists (the native port): [`rooted_lists`] is off
/// in this process, whatever the environment says.
pub fn set_no_root_lists() {
    NO_LISTS.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// `CLANCY_ROOT_LISTS` (on; `0` off), with [`rooted_constants`]: the lists that name the views of
/// the tables a program reads at fixed places ([`SLOT_TABLES`]) are bound as root constant
/// buffers too ([`WHOLE_LIST`]), so a view's slot and the bytes it begins early by are
/// constants and not memory reads before each access. Part of the translation ([`crate::SWITCHES`]).
pub fn rooted_lists() -> bool {
    if NO_LISTS.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLANCY_ROOT_LISTS").map_or(true, |v| v.trim() != "0"))
}

#[cfg(test)]
thread_local! {
    /// For tests on this thread: [`mesh_exact`], whatever the environment says.
    pub(crate) static TEST_MESH_EXACT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `CLANCY_MESH_EXACT` (on; `0` or `off` turns it off, [`on_by_default`]): a mesh program
/// whose vertex and primitive counts are provably one pair for its whole thread group gives
/// the host those counts; any other, and every one with `0`, the declared maxima
/// ([`meshexact`]). The console draws the program's counts alone, so the picture is the same.
/// Part of the translation: the shader cache keys on it ([`crate::SWITCHES`]).
/// Not in the pack's programs ([`lean`]): with the maxima, said at the start, they can run in groups of one host wave
/// (`bitcode::opt::lean`, `lean_fold_mesh`), which counts known halfway through rule out.
pub(crate) fn mesh_exact() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_MESH_EXACT.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    !lean() && *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_MESH_EXACT").ok().as_deref()))
}

/// `CLANCY_SHADER_NONUNIFORM_HELPER` (#1118): whether a pixel program's heap handle whose
/// descriptor address comes from a first-lane read that helper lanes take their own value of
/// (`lower::Lower::helper_reads_own`) is made with `NonUniformResourceIndex`. On unless `0`.
/// Off, such a handle is uniform although a helper lane's index may differ from the other
/// lanes': AMD's compilers then take one lane's descriptor for the whole wave (RX 9070 XT
/// device removals in `35dff73759428365`). Part of the translation: the shader cache keys on
/// it ([`crate::SWITCHES`]).
pub fn nonuniform_helper_on() -> bool {
    #[cfg(test)]
    if let Some(on) = lower::TEST_NONUNIFORM_HELPER.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| early_depth_from(std::env::var("CLANCY_SHADER_NONUNIFORM_HELPER").ok().as_deref()))
}

/// [`early_depth_on`] for the variable's value: on unless it is `0`.
fn early_depth_from(value: Option<&str>) -> bool {
    value.map(str::trim) != Some("0")
}

#[cfg(test)]
#[test]
fn early_depth_is_on_unless_0() {
    assert!(early_depth_from(None));
    assert!(early_depth_from(Some("1")));
    assert!(early_depth_from(Some("")));
    assert!(!early_depth_from(Some("0")));
    assert!(!early_depth_from(Some(" 0 ")));
}

#[cfg(test)]
thread_local! {
    /// [`layer_gradients`] on this thread, whatever the card and the environment say (tests).
    pub(crate) static TEST_LAYER_GRADIENTS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `CLANCY_NATIVE_LAYER_GRADIENTS` (on; `0` off, [`on_by_default`]): on an NVIDIA card a pixel program's texture read behind a branch that only some
/// pixels of a quad take is one at the level the whole quad asks for (`bitcode/opt/quad_gradients.rs`). Such a card reads the finest level there, and
/// the layers of a road glitter at night along every edge of such a branch. For the pack's programs ([`lean`]). In [`crate::SWITCHES`].
pub fn layer_gradients() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_LAYER_GRADIENTS.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    host_nvidia() && lean() && *ON.get_or_init(|| on_by_default(std::env::var("CLANCY_NATIVE_LAYER_GRADIENTS").ok().as_deref()))
}

/// Whether [`layer_gradients`] may make another program of `container`: whether it is a pixel program that reads a texture without saying at which
/// level. Most of those come out as they were. (Code that does not decode may have such a read.)
pub fn layer_gradients_may_change(container: &[u8]) -> bool {
    let programs = Container::parse(container).ok().and_then(|c| crate::native_programs(c.part(FourCC::DXIL)?.data).ok());
    let asks = |i: &crate::gfx10::Instruction| i.name().is_some_and(takes_the_quads_level);
    programs.is_some_and(|all| {
        all.iter().filter(|p| p.stage == HwStage::Ps).any(|p| crate::gfx10::decode(&p.patched_code()).map_or(true, |code| code.iter().any(asks)))
    })
}

/// Whether the texture unit takes the level of a read by the instruction `name` from the quad: not of one with a level or changes of its own.
fn takes_the_quads_level(name: &str) -> bool {
    name.strip_prefix("image_sample").is_some_and(|how| !how.split('_').any(|part| matches!(part, "l" | "lz" | "d" | "cd")))
}

/// The clean-up passes that run over a translated program before it is
/// written (`bitcode::opt`): a set of that module's pass bits. Every pass
/// is exact, so the switch is for telling a translator fault from a
/// clean-up fault, and for measuring what the clean-up is worth.
/// `CLANCY_SHADER_OPT`:
/// - unset: the default passes (127).
/// - `0`: none (the module as the lowering made it).
/// - a number (decimal or `0x` hex): those passes; 1 dead code, 2 constants
///   and identities, 4 one instruction for one value, 8 what a branch taken
///   says about its condition, 16 one read for one place within a block,
///   32 a first-lane read of two host waves without the round that asks
///   which half has a lane (where every lane has one).
///   64 one read for one place of a buffer the program cannot change,
///   over the blocks above it, 128 loop-invariant code moved out of loops
///   (`CLANCY_LICM_CBUF`: which constant buffer reads may leave conditional blocks).
///
/// The extra passes (`bitcode::opt::MORE`: all of them by `CLANCY_OPT_MORE`, on unless
/// `0`, added to whatever `CLANCY_SHADER_OPT` gives; or by number with
/// `CLANCY_OPT_MORE=0`): 4096 a first-lane loop whose payload the loop does not make, 8192
/// reads of consecutive dwords as one, 16384 a lookup loop shared out over the lanes
/// (compute programs of waves of 32), 32768 heap handles made once above the blocks that
/// make them, 65536 first-lane reads of values every lane holds alike, 131072 raw reads
/// of the dwords used, 524288 small two-armed branches as selects, 1048576 blocks reached
/// by one jump joined, 2097152 selects of selects, 4194304 barriers in a row, 16777216
/// integers with few values, in programs with a counted loop, 33554432 group barriers without
/// a UAV fence where nothing touched a UAV before. (262144 runs nothing: pass 2 does its work.)
///
/// 8388608 (`bitcode::opt::GUARDS`: by `CLANCY_GUARDED_SELECTS`, on unless `0`, or by
/// number) a select whose every reader wants one side alone as that side.
///
/// Part of the translation: the shader cache keys on it (`clancy-gpu`'s
/// does).
pub fn shader_opt() -> u32 {
    #[cfg(test)]
    if let Some(passes) = TEST_SHADER_OPT.get() {
        return passes;
    }
    static PASSES: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let all = *PASSES.get_or_init(|| {
        let asked = parse_shader_opt(std::env::var("CLANCY_SHADER_OPT").ok().as_deref());
        let asked = if opt_more_on(std::env::var("CLANCY_OPT_MORE").ok().as_deref()) {
            asked | bitcode::opt::MORE
        } else {
            asked
        };
        if guarded_selects_on(std::env::var("CLANCY_GUARDED_SELECTS").ok().as_deref()) {
            asked | bitcode::opt::GUARDS
        } else {
            asked
        }
    });
    // The programs of [`OPT_MORE_HELD`] keep the passes they had.
    if OPT_MORE_HELD.contains(&by_hash::current_hash()) {
        all & !(bitcode::opt::MORE | bitcode::opt::GUARDS)
    } else {
        all
    }
}

/// Programs the extra passes (`bitcode::opt::MORE`, `GUARDS`) leave alone: the deferred lighting
/// pass (flat 8 x 4-pixel blocks in its output were reported with clean-up passes on it)
/// and a particle compute pass (a buffer's size query and its loads on one view-heap index
/// fault AMD's compiler while it makes the pipeline; passes that merge values can make one
/// index of the two the lowering gives them).
const OPT_MORE_HELD: [u64; 2] = [0xf0c9_1b4d_2578_f5bf, 0xc1ee_e35d_bc50_a9ef];

#[cfg(test)]
thread_local! {
    /// The passes [`shader_opt`] gives on this thread, over the switches (tests).
    pub(crate) static TEST_SHADER_OPT: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// `CLANCY_OPT_MORE` (on; `0` or `off` turns it off, [`on_by_default`]): [`shader_opt`]
/// adds every extra pass (`bitcode::opt::MORE`) to what `CLANCY_SHADER_OPT` gives. With
/// `0`, the passes are the default ones (or the number's). Part of the translation: in
/// [`crate::SWITCHES`].
fn opt_more_on(value: Option<&str>) -> bool {
    on_by_default(value)
}

/// `CLANCY_GUARDED_SELECTS` (on; `0` or `off` turns it off, [`on_by_default`]): [`shader_opt`]
/// adds `bitcode::opt::GUARDS`. With `0` the translation is the one made without that pass.
/// Part of the translation: in [`crate::SWITCHES`].
fn guarded_selects_on(value: Option<&str>) -> bool {
    on_by_default(value)
}

#[cfg(test)]
#[test]
fn the_guarded_selects_pass_is_on_unless_turned_off() {
    assert!(guarded_selects_on(None));
    assert!(guarded_selects_on(Some("1")));
    assert!(!guarded_selects_on(Some("0")));
    assert!(!guarded_selects_on(Some("off")));
    // Neither an unset `CLANCY_SHADER_OPT` nor the extra passes hold its bit.
    let others = bitcode::opt::DEFAULT | bitcode::opt::MORE;
    assert_eq!((parse_shader_opt(None) | others) & bitcode::opt::GUARDS, 0);
    assert_eq!(parse_shader_opt(Some("8388608")), bitcode::opt::GUARDS);
}

#[cfg(test)]
#[test]
fn the_extra_passes_are_on_unless_turned_off() {
    assert!(opt_more_on(None));
    assert!(opt_more_on(Some(" 1 ")));
    assert!(opt_more_on(Some("on")));
    assert!(!opt_more_on(Some("0")));
    assert!(!opt_more_on(Some(" 0 ")));
    assert!(!opt_more_on(Some("off")));
    // Not in the passes an unset `CLANCY_SHADER_OPT` gives: [`shader_opt`] adds them from
    // `CLANCY_OPT_MORE`, not from `DEFAULT`.
    assert_eq!(parse_shader_opt(None) & bitcode::opt::MORE, 0);
    assert_eq!(bitcode::opt::DEFAULT, 0x7F);
    assert_eq!(parse_shader_opt(None), 0x7F);
    // By number: each of them alone.
    assert_eq!(parse_shader_opt(Some("4096")), bitcode::opt::WATERFALL);
    assert_eq!(parse_shader_opt(Some("0x400000")), bitcode::opt::BARRIERS);
    assert_eq!(parse_shader_opt(Some("33554432")), bitcode::opt::FENCES);
    assert_eq!(bitcode::opt::MORE & 0x0FFF, 0);
}

/// `CLANCY_SHADER_OPT`'s value; the default passes when it is unset or
/// unreadable.
fn parse_shader_opt(value: Option<&str>) -> u32 {
    let parsed = value
        .map(str::trim)
        .and_then(|v| match v.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => v.parse().ok(),
        });
    parsed.map_or(bitcode::opt::DEFAULT, |n| n & bitcode::opt::ALL)
}

/// `CLANCY_SHADER_LOOP_LIMIT`'s value; the default when it is unset,
/// unreadable or 0.
fn parse_loop_limit(value: Option<&str>) -> u32 {
    let parsed = value
        .map(str::trim)
        .and_then(|v| match v.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => v.parse().ok(),
        });
    match parsed {
        Some(n) if n > 0 => n,
        _ => lower::LOOP_LIMIT,
    }
}

/// The digest D3D12 checks in a DXBC container's header (bytes 4..20): the
/// hash of the container's bytes from 20 on, as translations carry it
/// (`container::hash`). For containers made elsewhere (shader replacement).
pub fn container_digest(container: &[u8]) -> [u8; 16] {
    container::hash(container.get(20..).unwrap_or_default())
}

/// A translated shader and what the host binds for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostShader {
    pub stage: HwStage,
    /// The DXIL container, hashed as D3D12 expects.
    pub dxil: Vec<u8>,
    /// The user-data dwords the shader reads.
    pub user_data: Vec<UserData>,
    /// Immediate samplers: the four sampler words of `s<n>`.
    pub samplers: Vec<[u32; 4]>,
    /// The same samplers decoded, `s<n>` at position n: the static sampler
    /// descriptions the host's root signature declares.
    pub static_samplers: Vec<StaticSampler>,
    /// Root CBVs the shader reads: root parameter indices, each bound as
    /// `b<index>` in [`ROOT_CBV_SPACE`].
    pub root_cbvs: Vec<u8>,
    /// Root SRVs (raw buffers) the shader reads: `t<index>` in
    /// [`ROOT_CBV_SPACE`].
    pub root_srvs: Vec<u8>,
    /// Root UAVs (raw buffers) the shader reads or writes: `u<index>` in
    /// [`ROOT_CBV_SPACE`].
    pub root_uavs: Vec<u8>,
    /// Heap descriptors that can be selected from root state at bind time.
    pub root_indexed_views: Vec<crate::resource::RootIndexedView>,
    /// Table descriptors (root parameter, dword in the table), in order,
    /// whose buffer the shader moves sixteen bits a channel through as
    /// unsigned integers, through an unsigned handle: every access through
    /// the place is a d16
    /// typed access (`buffer_load_format_d16_*`, `buffer_store_format_d16_*`)
    /// or a format load whose result the code reads only as halves, and the
    /// program picks nothing from that table at run time. On the console
    /// those 16 bits move as they are through a 16-bit integer view (the
    /// title's `R16G16B16A16_UINT` and `R16_UINT` buffers) and a 16-bit
    /// float one alike; an unsigned view carries them unchanged, and the
    /// host shows a 16-bit float or signed buffer view at these places as
    /// the unsigned format of the same layout.
    pub half_views: Vec<(u8, u32)>,
    /// The accesses lowered so, for the log.
    pub half_accesses: u32,
    /// A console wave64 compute program run as two host waves of 32 that meet at a group
    /// barrier around its LDS accesses (`lower::Lower::split_lds`): the meetings made, and
    /// those left out where no LDS write can lie since the halves last met, or only writes to
    /// the thread's own part (`lower::lds_left_out`). Zero for every other program.
    pub lds_meetings: [u32; 2],
    /// The tables' constant views the program reads, each one it loads from
    /// a fixed place in a table ([`SLOT_TABLES`]): root parameter, dword of
    /// the view in its table, the end of the bytes it reads there at
    /// offsets fixed in its code, and the number of its reads at offsets
    /// the code computes. For the host's diagnostics: the reads past a
    /// view's size.
    pub constant_reads: Vec<(u8, u32, u32, u32)>,
    /// The table entries (root parameter, entry) whose dword the program
    /// takes as a view's heap slot alone: it reads the view's descriptor as
    /// numbers (its size), or reads or writes the view through a handle that
    /// is no raw shader view's. With
    /// [`EVERY_ENTRY`] for the entry: any entry of the table (it reaches
    /// the table for such a use at a place its code does not fix). At
    /// every other entry the host may name a buffer view's bytes where they
    /// lie in place of a view ([`BYTES_IN_HEAP`]): the program makes only
    /// raw handles of it, which take the dword either way, or none.
    pub slot_views: Vec<(u8, u32)>,
    /// The tables' constant views (root parameter, entry) the program reads through a root
    /// constant buffer of the host's: the one at position k through `b<`[`ROOTED_CBV`]` + k>` in
    /// [`ROOT_CBV_SPACE`] ([`rooted_constants`]). The host binds the bytes the table's list
    /// names there; for the entry [`WHOLE_LIST`] the list itself.
    pub rooted: Vec<(u8, u32)>,
    /// What else of the tables the host binds itself. Nothing unless asked for ([`with_tables`]).
    pub tables: Tables,
}

/// What a program reads through registers the host's root signature serves, of what it names at places its code fixes: views and raw
/// buffers of the title's tables, samplers of its sampler heap. A row of `views`, `samplers` and `unordered` is a register of space 2, the
/// table's root parameter, the entry there, and the kind; rows are in the order of their registers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tables {
    /// Raw buffer views bound by their address, `t<`[`TABLED_SRV`]` + k>` in [`ROOT_CBV_SPACE`]: the register, the root parameter, the
    /// entry, the end of the bytes read. The register is among [`HostShader::root_srvs`] too.
    pub raw: Vec<(u8, u8, u32, u32)>,
    /// `t<n>`: the kind is the view's shape in DXIL (2 a 2D texture, 10 a typed buffer, 11 a raw one), and bit 7 for unsigned integers.
    pub views: Vec<(u8, u8, u32, u8)>,
    /// The last so many of `views` are one descriptor table together (0 or at least two); each other is a table of its own.
    pub shared: u8,
    /// `s<n>`: of the title's sampler heap (255 for the root parameter), the first sampler and how many follow each other.
    pub samplers: Vec<(u8, u8, u32, u8)>,
    /// `u<n>`, all in one descriptor table; the kinds as of `views`.
    pub unordered: Vec<(u8, u8, u32, u8)>,
    /// The raw ones of `views`: where the shifts of `unordered` go on ([`USER_RAW_SHIFTS`]).
    pub unordered_shift_base: u8,
    /// The words of the tables' lists hold the views' shifts beside their slots ([`LISTED_SLOT`]).
    pub packed: bool,
}

impl Tables {
    /// Whether any register is bound so.
    pub fn binds(&self) -> bool {
        !(self.raw.is_empty() && self.views.is_empty() && self.samplers.is_empty() && self.unordered.is_empty())
    }
}

/// The entry of [`HostShader::slot_views`] that stands for every entry of
/// its table.
pub const EVERY_ENTRY: u32 = u32::MAX;

impl HostShader {
    /// The dwords of the host's root signature its parameters take at most.
    pub fn root_dwords(&self) -> u32 {
        let views = self.root_cbvs.len() + self.root_srvs.len() + self.root_uavs.len();
        self.user_data_dwords() + 2 * views as u32
    }

    /// The words of the root signature the program takes on a host that binds [`Tables`]: as [`Self::root_dwords`], but the tables'
    /// lists and every descriptor table are one word. (The other views the host shares among all programs still count as root views, though
    /// a host may have them in the lists' table: so a program with them leaves the room it always did.)
    pub fn table_words(&self) -> u32 {
        let t = &self.tables;
        let constants = self.root_cbvs.iter().filter(|&&b| b < ROOTED_CBV).count() + self.rooted.len();
        let lists = self.root_srvs.contains(&SLOT_TABLES);
        let views = self.root_srvs.len() - usize::from(lists) + self.root_uavs.len();
        let alone = t.views.len() - usize::from(t.shared);
        let tables = alone + usize::from(t.shared != 0) + t.samplers.len() + usize::from(!t.unordered.is_empty());
        self.user_data_dwords() + 2 * (constants + views) as u32 + u32::from(lists) + tables as u32
    }

    /// Size of the user-data buffer the shader declares, in dwords (a
    /// multiple of 4; 0 when it reads none). Root constants must cover it.
    pub fn user_data_dwords(&self) -> u32 {
        let n = self
            .user_data
            .iter()
            .map(|u| u.index + 1)
            .max()
            .unwrap_or(0);
        n.next_multiple_of(4)
    }
}

/// One dword of user data and the root parameter that fills it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserData {
    /// Dword in the user-data buffer (the console's user-data index).
    pub index: u32,
    /// Root parameter index in the title's root signature.
    pub slot: u8,
    /// `Constants` or `Table` (see the module notes for the value).
    pub root: RootType,
    /// Dword within the parameter.
    pub dword: u32,
}

/// Translates the vertex, pixel, compute or mesh program of a console
/// shader container.
pub fn translate(container: &[u8]) -> Result<HostShader, ShaderError> {
    let _zone = clancy_native_tracy::zone!("shader: translate");
    let c = Container::parse(container)?;
    let mut native = translated_program(&c)?;
    // The PostFX effects F1 leaves out, as this thread is asked ([`with_postfx_strips`]).
    postfx::apply(&mut native);
    lens::apply(&c, &mut native);
    let told = strands::apply(&c, &mut native);
    let p = crate::spill::build(&native)?;
    let run = || {
        // Host ray queries in place of listed structure walks ([`sites`]); as before if that
        // form does not translate.
        if let Some(q) = sites::substituted(&c, &native, &p) {
            match translate_built(&c, &native, &q) {
                Ok(shader) => return Ok(shader),
                Err(e) => sites::note(by_hash::hash(&c), &format!("translated with its walks: {e}")),
            }
        }
        translate_built(&c, &native, &p)
    };
    lower::with_told(told, || lower::with_exact_thirds(thirds::place(&c), run))
}

/// [`translate`] of a pixel program's container, as the variant that takes the
/// quad sample mask: the program begins by killing every pixel whose bit of the
/// [`USER_QUAD_MASK`] dword is clear, and is depth-tested after it runs
/// (`lower::with_quad_mask`). Programs of other stages translate as by [`translate`].
pub fn translate_quad_masked(container: &[u8]) -> Result<HostShader, ShaderError> {
    lower::with_quad_mask(|| translate(container))
}

/// The pixel stage of the quad mask variant of a pipeline that has none (depth or
/// stencil only): it reads the position the first stage writes (`first`, its
/// translation's container, at the same row of its signature), kills the pixels
/// whose bit of the [`USER_QUAD_MASK`] dword is clear and writes no target.
pub fn quad_mask_ps(first: &[u8]) -> Result<HostShader, ShaderError> {
    let c = Container::parse(first)?;
    let outputs = match c.part(FourCC::OSG1) {
        Some(part) => signature(part.data)?,
        None => Vec::new(),
    };
    let mut position = outputs
        .into_iter()
        .find(|e| e.kind == 3)
        .ok_or(ShaderError::Malformed("a first stage that writes no position"))?;
    position.interp = 4;
    position.usage = 0;
    let mut s = shader::Shader::new(true);
    s.inputs = vec![position];
    let b = s.entry;
    let h = s.user_data_handle();
    s.user_data = 1;
    let row = s.m.i32(0);
    let r = s.op(b, "cbufferLoadLegacy.i32", bitcode::Attr::ReadOnly, s.t.cbuf_ret, 59, &[h, row]);
    let mask = s.m.extract(b, r, 0);
    s.kill_by_quad_mask(b, 0, mask);
    s.m.terminate(b, bitcode::Term::Ret);
    Ok(HostShader {
        stage: HwStage::Ps,
        dxil: s.finish(),
        user_data: vec![UserData { index: 0, slot: 0, root: RootType::Other(USER_QUAD_MASK), dword: 0 }],
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        rooted: Vec::new(),
        tables: Tables::default(),
        lds_meetings: [0; 2],
    })
}

/// The program of `c` that [`translate`] translates: its vertex, pixel, compute or mesh
/// program.
fn translated_program(c: &Container) -> Result<NativeProgram, ShaderError> {
    let dxil = c
        .part(FourCC::DXIL)
        .ok_or(ShaderError::Malformed("no DXIL part"))?;
    crate::native_programs(dxil.data)?
        .into_iter()
        .find(|p| {
            matches!(
                p.stage,
                HwStage::Vs | HwStage::Ps | HwStage::Cs | HwStage::Ms
            )
        })
        .ok_or(ShaderError::Unsupported {
            offset: 0,
            what: "a container without a vertex, pixel, compute or mesh program",
        })
}

/// Whether [`translate`] of `container` can differ between builds with and without the
/// `diagnostics` feature: in a diagnostics build, for a program with a site with a candidate body
/// in [`sites`]' table, which such a build counts ([`sites::counted`], for no other program).
/// The translation reads the feature nowhere else but in [`loop_limit`], whose value is a setting
/// of its own. The shader cache keys on it.
pub fn differs_by_diagnostics(container: &[u8]) -> bool {
    sites::counted() && Container::parse(container).is_ok_and(|c| sites::has_bodies(by_hash::hash(&c)))
}

/// Whether a program made here asks the card for barycentrics (its container's `SFI0`).
pub fn asks_for_barycentrics(dxil: &[u8]) -> bool {
    let bits = Container::parse(dxil).ok().and_then(|c| c.part(FourCC::SFI0).and_then(|p| p.data.get(2).copied()));
    bits.is_some_and(|b| b & 1 << (17 - 16) != 0)
}

/// Whether the card has no barycentrics and the program of this number is one that is made without them there ([`by_hash::NO_WEIGHTS`]): for who has a pack that was made
/// before that was done.
pub fn made_without_barycentrics(hash: u64) -> bool {
    !host_barycentrics() && by_hash::NO_WEIGHTS.contains(&hash)
}

/// [`translate`] of the program built ([`translate_as_usual`]). A pixel program that asks for barycentrics is made once more without where the card
/// has none ([`set_host_barycentrics`]), if it is one of [`by_hash::NO_WEIGHTS`], and else not made; every other is the same for both.
fn translate_built(c: &Container, native: &NativeProgram, p: &ir::Program) -> Result<HostShader, ShaderError> {
    let usual = translate_as_usual(c, native, p);
    if native.stage != HwStage::Ps || host_barycentrics() || !usual.as_ref().is_ok_and(|shader| asks_for_barycentrics(&shader.dxil)) {
        return usual;
    }
    let hash = by_hash::hash(c);
    let listed = by_hash::NO_WEIGHTS.contains(&hash);
    #[cfg(test)]
    let listed = listed || TEST_NO_WEIGHTS.get() == Some(hash);
    if !listed {
        return Err(ShaderError::Unsupported { offset: 0, what: "barycentrics, which the card has not, in a program not known to do without" });
    }
    without_barycentrics(|| translate_as_usual(c, native, p))
}

/// [`translate`] of the program built. A pixel program whose killed lanes go on with their
/// quad ([`structure::live_quad_sources`]) and does not translate so is translated with them
/// leaving at the kill ([`structure::without_live_quads`]), as before they went on.
///
/// On an AMD card ([`set_radeon`]) no lane asks its quad: with that form its driver lost the card seconds into the world. Every lane goes on
/// past the kill there and is left out where the program writes, so its neighbours keep what they sample with; on RX 6000 cards, where nobody
/// has tried that, the killed ones leave at the kill, and so do those of one program ([`TEXTURED_EIGHT`]) on the later ones.
fn translate_as_usual(c: &Container, native: &NativeProgram, p: &ir::Program) -> Result<HostShader, ShaderError> {
    FELL_BACK.with(|f| f.set(None));
    if native.stage != HwStage::Ps {
        // Whole-quad mode is a pixel program's: no other stage has a kill that goes on.
        return structure::without_live_quads(|| translate_structured(c, native, p));
    }
    let translated = || match radeon() {
        Some(Radeon::Rdna2) => structure::without_live_quads(|| translate_structured(c, native, p)),
        Some(_) if by_hash::hash(c) == TEXTURED_EIGHT => structure::without_live_quads(|| translate_structured(c, native, p)),
        // (Their compiler crashes on this one where its branches are taken by the whole wave: each lane has its own descriptor.)
        Some(_) if by_hash::hash(c) == LANES_OWN_VIEWS => lower::with_split_joins(|| translate_structured(c, native, p)),
        // (One that kills in another way may make helpers on its way.)
        Some(_) if helper_at_entry() && asks_in_rounds(p) && !structure::live_quad_sources(p).is_empty() => {
            lower::with_kills_going_on(|| lower::with_helper_at_entry(|| translate_structured(c, native, p)))
        }
        Some(_) => lower::with_kills_going_on(|| translate_structured(c, native, p)),
        None if !no_live_quads() => translate_structured(c, native, p),
        // (Intel's compiler read a null pointer over the form in which they ask, which ends the process that compiles. So there they leave at the
        // kill, but for the programs that read their quad behind one: a lane that left has nothing to give its quad. In those all go on.)
        None if lower::reads_quad_behind_a_kill(p) => lower::with_kills_going_on(|| translate_structured(c, native, p)),
        None => structure::without_live_quads(|| translate_structured(c, native, p)),
    };
    match translated() {
        Err(e) if !structure::live_quad_sources(p).is_empty() => {
            FELL_BACK.with(|f| f.set(Some(e)));
            structure::without_live_quads(|| translate_structured(c, native, p))
        }
        r => r,
    }
}

/// Crashes the compiler of the RX 9000's driver (`amdxc64.dll+0x861b9f`) in its usual form.
const LANES_OWN_VIEWS: u64 = 0xc1ee_e35d_bc50_a9ef;

/// Lost AMD's later cards with its killed lanes going on.
const TEXTURED_EIGHT: u64 = 0xc5d4_ff74_b695_d1f2;

thread_local! {
    /// See [`with_kills_by_depth`].
    static BY_DEPTH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the last pixel program finished on this thread is one of those.
    static MADE_BY_DEPTH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How many times the last pixel program finished on this thread leaves pixels out.
    static KILLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Runs `f`, a translation of a pixel program, so that the program leaves no pixel out by `discard`: those pixels get the depth 0, and the test
/// against the depth that is there throws them away. Every other pixel writes its own depth. Only for a pipeline that tests for *greater* and has no
/// use for a pixel that fails (`render/by_depth.rs` of the native renderer). `None`: this program cannot be made so.
pub fn with_kills_by_depth(f: impl FnOnce() -> Result<HostShader, ShaderError>) -> Option<Result<HostShader, ShaderError>> {
    let before = BY_DEPTH.replace(true);
    MADE_BY_DEPTH.set(false);
    let out = f();
    BY_DEPTH.set(before);
    (out.is_err() || MADE_BY_DEPTH.get()).then_some(out)
}

/// How many times the last pixel program translated on this thread leaves pixels out.
pub fn kills() -> usize {
    KILLS.get()
}

thread_local! {
    /// Why the last [`translate_as_usual`] on this thread left its killed lanes leaving at the
    /// kill, if it did ([`live_quads_fell_back`]).
    static FELL_BACK: std::cell::Cell<Option<ShaderError>> = const { std::cell::Cell::new(None) };
}

/// Whether the last translation on this thread fell back to killed lanes leaving at the kill,
/// with the error of the attempt that had them go on; taken once.
pub fn live_quads_fell_back() -> Option<ShaderError> {
    FELL_BACK.take()
}

/// The kills of the last emission on this thread ([`emit`]) whose branch a lane takes by its
/// quad ([`structure::live_quad_sources`]): those where a quad with no live lane leaves, and
/// those where every lane goes on (the kill sits where a quad's lanes may be apart).
pub fn live_quads_lowered() -> [u32; 2] {
    lower::take_live_quads()
}

/// The kills of `container`'s pixel program whose killed lanes go on with their quad
/// ([`structure::live_quad_sources`]): mask operations whose result an `s_wqm` reads and whose
/// SCC a branch reads. Zero for any other program, and for one that does not build.
pub fn live_quad_kills(container: &[u8]) -> usize {
    let Ok(c) = Container::parse(container) else { return 0 };
    let Ok(native) = translated_program(&c) else { return 0 };
    if native.stage != HwStage::Ps {
        return 0;
    }
    let Ok(p) = crate::spill::build(&native) else { return 0 };
    let sources = structure::live_quad_sources(&p);
    let read: std::collections::HashSet<_> = p
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter(|i| i.name().starts_with("s_cbranch_scc"))
        .filter_map(|i| i.read(ir::Reg::Scc))
        .collect();
    p.blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter(|i| i.write(ir::Reg::Scc).is_some_and(|s| read.contains(&s)))
        .filter(|i| i.writes.iter().any(|&(r, v)| matches!(r, ir::Reg::S(_)) && sources.contains(&v)))
        .count()
}

/// The instructions of `container`'s program that read other lanes as the console's lanes:
/// [pixel reads within a quad, compute samples with implicit derivatives, `ds_bpermute_b32` in a
/// compute wave of 64] ([`lower::lane_reads`]). Zeros for a program that does not build.
pub fn lane_reads(container: &[u8]) -> [usize; 3] {
    let Ok(c) = Container::parse(container) else { return [0; 3] };
    let Ok(native) = translated_program(&c) else { return [0; 3] };
    let Ok(p) = crate::spill::build(&native) else { return [0; 3] };
    lower::lane_reads(&p, native.stage, native.wave64)
}

/// [`translate_as_usual`] of one structurisation.
fn translate_structured(c: &Container, native: &NativeProgram, p: &ir::Program) -> Result<HostShader, ShaderError> {
    // Structurisation first: tracing per-lane descriptors needs it (its
    // failure is reported after the earlier stages').
    let st = structure::structure(p);
    let res = resource::track(p, &native.layout, native.stage, st.as_ref().ok())?;
    let io = io::raise(p, native)?;
    let st = st?;
    emit(c, native, p, &st, &io, &res)
}

/// Emits a program whose earlier stages already ran.
pub fn emit(
    c: &Container,
    native: &NativeProgram,
    p: &ir::Program,
    st: &structure::Structured,
    io: &io::Io,
    res: &resource::Resources,
) -> Result<HostShader, ShaderError> {
    let _zone = clancy_native_tracy::zone!("shader: emit");
    let emitted = || {
        ir::with_gone(by_hash::stripped_gone(c), || {
            match emit_forms(c, native, p, st, io, res) {
                // A descriptor only measured: once more with eight-dword loads taken for 2D
                // images ([`lower::with_measured_descriptors`]).
                Err(ShaderError::Unsupported { what, .. }) if what == lower::ONLY_DATA => {
                    lower::with_measured_descriptors(|| emit_forms(c, native, p, st, io, res))
                }
                r => r,
            }
        })
    };
    // (the sun's tile classifiers keep their lists: bound so, their tiles went dark)
    let rooted = lower::rooting() && !by_hash::reads_lists(by_hash::hash(c));
    if rooted && lower::tabling() {
        // The room is an estimate: once more with less where the program takes more than its stage may have. One that then still does, or
        // does not translate so, is made without.
        let mut less = 0;
        for _ in 0..2 {
            let Ok(shader) = lower::with_table_words(Some(less), &emitted) else { break };
            // (Nothing to give back: the title's own parameters take that much.)
            if shader.rooted.is_empty() && !shader.tables.binds() {
                return Ok(shader);
            }
            match shader.table_words().checked_sub(lower::tables::most_words(native.stage)) {
                None | Some(0) if shader.root_uavs.len() + shader.tables.unordered.len() <= 8 => return Ok(shader),
                over => less += over.unwrap_or(0) + 2,
            }
        }
    }
    let unrooted = || lower::with_tables(false, &emitted);
    let emitted = || lower::with_rooted(rooted, unrooted);
    match emitted() {
        // Constant views as root constant buffers that leave no room for the rest of the
        // root signature, or in a program that does not translate so: without them.
        Ok(shader) if !shader.rooted.is_empty() && shader.root_dwords() > lower::root_room(native.stage) => {
            lower::with_rooted(false, unrooted)
        }
        Err(_) if rooted => lower::with_rooted(false, unrooted),
        r => r,
    }
}

/// Whether a thread group of the program is one console wave of 64 lanes.
fn one_console_wave(native: &NativeProgram) -> bool {
    native.stage == HwStage::Cs
        && native.wave64
        && matches!(native.io, crate::native::StageIo::Cs(cs) if cs.threads.iter().product::<u32>() == 64)
}

/// Whether the program's one console wave takes two counters in group memory or more, whose
/// old values it reads: the lanes' order must be the same at each.
fn counts_in_order(native: &NativeProgram, p: &ir::Program) -> bool {
    one_console_wave(native)
        && p.blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| crate::gfx10::returning_counter(i.name()))
            .count()
            >= 2
}

/// [`emit`]: the forms tried.
fn emit_forms(
    c: &Container,
    native: &NativeProgram,
    p: &ir::Program,
    st: &structure::Structured,
    io: &io::Io,
    res: &resource::Resources,
) -> Result<HostShader, ShaderError> {
    // (what an earlier program's lowering on this thread left behind)
    lower::take_needs();
    lower::take_live_quads();
    // the rules of this one program, for every form of it tried below
    let _rules = by_hash::enter(by_hash::rules(c));
    let _hash = by_hash::enter_hash(by_hash::hash(c));
    // and its lowering details by its own hash ([`by_hash::Lowering`])
    let _lowering = by_hash::enter_lowering(by_hash::lowering(c));
    // and the buffers it declares with a format
    let _declared = typed_counts::enter(c);
    // Several counters in group memory: the console's one wave takes them all in one order of
    // its lanes, two host waves each in their own, and what a lane is given by one no longer
    // belongs to what it is given by another (particle emitters with another's texture or
    // place). One host wave of lane pairs keeps the order; where a program cannot be paired it
    // keeps the forms below.
    if host_uses_wave32()
        && by_hash::rule(c).is_none()
        && !by_hash::unpaired(c)
        && by_hash::current_lowering().own_barriers.is_none()
        && counts_in_order(native, p)
        && let Ok((shader, wave)) = lane_pairs(c, native, p)
        && wave != Some(64)
    {
        return Ok(shader);
    }
    // A program named in [`by_hash`]: each host wave as a wave of its own, where its wave-wide
    // values are the allocation idiom's ([`lower::wave_local`]), before the form that has the
    // two host waves exchange them.
    if by_hash::rule(c) == Some(by_hash::Rule::LocalWaves)
        && native.stage == HwStage::Cs
        && native.wave64
        && host_uses_wave32()
        && lower::wave_local(p, st).is_ok()
    {
        let local = lower::with_local_waves(|| emit_program(c, native, p, st, io, res));
        if matches!(&local, Ok((_, wave)) if *wave != Some(64)) {
            return local.map(|(shader, _)| shader);
        }
    }
    let original = emit_program(c, native, p, st, io, res);
    // A console wave64 compute program on a host of 32-lane waves that
    // still needs 64 lanes, or whose cross-lane code sits where not every
    // lane runs: once more with its early-outs left out
    // ([`ir::without_early_outs`]), which is what usually keeps the whole
    // body from being a block every lane runs.
    let stuck = match &original {
        Ok((_, wave)) => *wave == Some(64),
        Err(ShaderError::Unsupported { what, .. }) => lower::needs_every_lane(what),
        Err(_) => false,
    };
    // (a mask with lanes elsewhere is only helped by the exact forms: not by each half-wave
    // on its own)
    let exact_only = matches!(&original, Err(ShaderError::Unsupported { what, .. }) if *what == lower::MASK_ELSEWHERE);
    // A host of 64-lane waves (AMD) runs a console wave64 program one wave to one wave, so the
    // forms below for two host waves do not apply there. The exact forms that leave out the
    // early-outs and the skips no lane is left for still put cross-lane code where every lane
    // runs, as they do for 32-lane hosts. Without them a program whose wave sum or lane mask
    // sits where not every lane runs was refused on AMD only and its draws dropped: the water
    // scattering programs 6871d6e4b3ac9a10 and 926c46bab3b86bd6 (black underwater, #1163) and
    // the 16-bit wave sums a26a38d61f256901 and b22a16a178976e1b, never refused on NVIDIA.
    if lower::host_uses_wave64()
        && matches!(&original, Err(ShaderError::Unsupported { what, .. }) if lower::needs_every_lane(what))
    {
        let forms = [ir::without_early_outs(p), ir::without_skips(p, false), ir::without_skips(p, true)];
        for q in forms.iter().flatten() {
            let Ok(qst) = structure::structure(q) else { continue };
            let Ok(qio) = io::raise(q, native) else { continue };
            let Ok(qres) = resource::track(q, &native.layout, native.stage, Some(&qst)) else { continue };
            if let Ok((shader, _)) = emit_program(c, native, q, &qst, &qio, &qres) {
                return Ok(shader);
            }
        }
        // Then the per-lane branches around the code still stopped taken by the whole wave, as
        // the console takes them ([`widen`]). With one host wave to one console wave nothing has
        // to meet, so no barrier goes into those branches (6871d6e4b3ac9a10, 926c46bab3b86bd6).
        for base in [forms[2].as_ref(), Some(p)].into_iter().flatten() {
            let first = std::ptr::eq(base, p).then_some((st, io, res));
            if let Ok((shader, _)) = widen(c, native, base, false, first) {
                return Ok(shader);
            }
        }
    }
    if stuck && native.stage == HwStage::Cs && native.wave64 && host_uses_wave32() {
        let done = |r: &Result<(HostShader, Option<u32>), ShaderError>| matches!(r, Ok((_, wave)) if *wave != Some(64));
        // A program named in [`by_hash`]: as the console runs it, two console lanes to a
        // host thread ([`lane_pairs`]).
        if by_hash::rule(c) == Some(by_hash::Rule::LanePairs) {
            let paired = lane_pairs(c, native, p);
            if done(&paired) {
                return paired.map(|(shader, _)| shader);
            }
        }
        // Each host wave as a wave of its own (`lower::with_local_waves`),
        // for programs still stopped where not every lane runs. Where the
        // wave operations are the allocation idiom ([`lower::wave_local`])
        // that is exact. Other programs are taken the same way last of all,
        // each half-wave giving its own results (approximate: a tile-wide
        // result becomes two half-tile ones).
        let idiom = |p: &ir::Program, st: &structure::Structured| match lower::wave_local(p, st) {
            Ok(()) => true,
            Err(_) => false,
        };
        // The program in two other forms: without its early-outs, and
        // without any branch that only skips code no lane is left for.
        let form = |p: Option<ir::Program>| {
            p.and_then(|p| {
                let st = structure::structure(&p).ok()?;
                let io = io::raise(&p, native).ok()?;
                let res = resource::track(&p, &native.layout, native.stage, Some(&st)).ok()?;
                Some((p, st, io, res))
            })
        };
        // A program named in [`by_hash`]: as the console runs it. No skip is left out (a
        // lane the console keeps out of a region stays out of it), the per-lane branches
        // around its cross-lane code are the whole wave's ([`widen`]), and the two host
        // waves exchange there.
        if by_hash::rule(c) == Some(by_hash::Rule::WaveWide) {
            let again = widen(c, native, p, false, Some((st, io, res)));
            if done(&again) {
                return again.map(|(shader, _)| shader);
            }
        }
        // A program named in [`by_hash`]: as the console runs it. No skip is left out (a
        // lane the console keeps out of a region stays out of it), the per-lane branches
        // around its cross-lane code are the whole wave's ([`widen`]), the two host waves
        // exchange there, and first-lane reads of values made of scalars need no exchange
        // ([`lower::with_made`]).
        if by_hash::rule(c) == Some(by_hash::Rule::WaveWideMade) {
            let again = lower::with_made(|| widen(c, native, p, false, Some((st, io, res))));
            if done(&again) {
                return again.map(|(shader, _)| shader);
            }
        }
        let forms = [form(ir::without_early_outs(p)), form(ir::without_skips(p, false))];
        for f in &forms {
            if let Some((p, st, io, res)) = f {
                let again = emit_program(c, native, p, st, io, res);
                if done(&again) {
                    return again.map(|(shader, _)| shader);
                }
            }
        }
        // The form with every skip left out that the code after it cannot see
        // ([`ir::without_skips`]): made where it is first tried (below), taken again last.
        let mut deep = None;
        // exact first: each host wave on its own where that is exact (the idiom, every
        // form; no barriers), then the other exact forms; then approximate
        for exact in [true, false] {
            if !exact {
                // Before anything approximate, the exact forms that cost group barriers.
                // Every skip left out that the code after it cannot see
                // ([`ir::without_skips`], `deep`): most of the body is then code every
                // lane runs, where the two host waves can exchange.
                let deep = deep.get_or_insert_with(|| form(ir::without_skips(p, true)));
                if let Some((p, st, io, res)) = &*deep {
                    let again = emit_program(c, native, p, st, io, res);
                    if done(&again) {
                        return again.map(|(shader, _)| shader);
                    }
                }
                // A program named in [`by_hash`]: as the console runs it. The branches around
                // its wave-wide values are taken by the whole console wave ([`widen`], on the
                // program as it is: no skip is left out, so a wave with no lane left for a
                // region stays out of it as on the console), and the two host waves exchange
                // those values there.
                if by_hash::rule(c) == Some(by_hash::Rule::ConsoleBranches) {
                    let again = lower::with_console_branches(|| widen(c, native, p, true, None));
                    if done(&again) {
                        return again.map(|(shader, _)| shader);
                    }
                }
            }
            if exact_only {
                continue;
            }
            // The program as it is before its other forms: a host wave on
            // its own may leave at an early-out as the console's wave does,
            // so nothing is gained by leaving the early-outs out, and
            // without them the lanes and groups the console drops after a
            // few loads walk every loop on whatever their records hold
            // (CS_Prop_BatchCull and CS_Tree_BatchCull: counts and offsets
            // read from the heap, in loops nested three deep).
            if idiom(p, st) == exact {
                let local = lower::with_local_waves(|| emit_program(c, native, p, st, io, res));
                if done(&local) {
                    return local.map(|(shader, _)| shader);
                }
            }
            for f in &forms {
                if let Some((p, st, io, res)) = f
                    && idiom(p, st) == exact
                {
                    let local = lower::with_local_waves(|| emit_program(c, native, p, st, io, res));
                    if done(&local) {
                        return local.map(|(shader, _)| shader);
                    }
                }
            }
        }
        if !exact_only {
            // Last: every mask and lane read per host wave.
            for f in &forms {
                if let Some((p, st, io, res)) = f {
                    let local = lower::with_local_waves_any(|| emit_program(c, native, p, st, io, res));
                    if done(&local) {
                        return local.map(|(shader, _)| shader);
                    }
                }
            }
            let local = lower::with_local_waves_any(|| emit_program(c, native, p, st, io, res));
            if done(&local) {
                return local.map(|(shader, _)| shader);
            }
        }
        // Last of all: the per-lane branches around the places still stopped taken as the
        // console takes them, by the whole wave at once ([`widen`]), at two group barriers per
        // such branch, for a program every other form left at 64 lanes. It comes after every
        // other form because it puts group barriers inside branches and loops, and four runs
        // lost the card in a submission of two programs that had just moved to it
        // (`ptfx_CS_lightAtlas_Sprite` and `_Trail`); those programs are taken by an earlier
        // form and never get here. A program left at 64 lanes is refused by a host of 32-lane
        // waves (its pipeline fails, E_INVALIDARG on an RTX 5070), so it never runs either
        // way. On an RTX 5070 this brings `CS_Tiling_Generate_Opaque` and `CS_Visibility` to
        // 32 lanes.
        let deep = deep.get_or_insert_with(|| form(ir::without_skips(p, true)));
        let bases = [
            deep.as_ref().map(|f| &f.0),
            forms[1].as_ref().map(|f| &f.0),
            forms[0].as_ref().map(|f| &f.0),
            Some(p),
        ];
        if let Some(base) = bases.into_iter().flatten().next() {
            let first = std::ptr::eq(base, p).then_some((st, io, res));
            let again = widen(c, native, base, false, first);
            if done(&again) {
                return again.map(|(shader, _)| shader);
            }
        }
        // Still at 64 lanes: the host refuses the pipeline (E_INVALIDARG) and the program
        // never runs. Once more without the cautious half of the stall guard of
        // `ir::without_skips` (a skip kept in front of any region that reads lanes and has a
        // loop; one in front of a loop that provably never ends for an empty wave stays): with
        // it CS_CalcRasterClassificationListCounts (eae3498e6553afa8) and its two variants
        // (67353810417f6c19, 4e9b58cc637d9272) keep the skip in front of the thread-0 prefix sum
        // over the group's waves (0xfb8 in eae3...), whose two loops are bounded by scalar
        // counters and end on any wave, and an RTX 4070 refused all three.
        if matches!(&original, Ok((_, Some(64)))) {
            if ir::stall_guard_off() {
                ir::note_still_wide();
            } else {
                let (again, wide) =
                    ir::without_stall_guard(|| emit_forms(c, native, p, st, io, res));
                if again.is_ok() && !wide {
                    return again;
                }
            }
        }
    }
    // SCC of a mask operation joined with a scalar test behind a per-lane skip (the 32-lane
    // trace programs), or a scalar descriptor joined there (`lower::Lower::split_join`): right
    // once the wave takes that skip together ([`widen`]; the lowering has named the skipped
    // blocks).
    let original = match original {
        Err(ShaderError::Unsupported { what, .. })
            if native.stage == HwStage::Cs && what == lower::LANE_MASK =>
        {
            let initial_needs = lower::take_needs();
            let initial_wide = if initial_needs.is_empty() {
                Vec::new()
            } else {
                lower::branches_around_of(p, st, res, &initial_needs).unwrap_or_default()
            };
            let again = widen_with(c, native, p, false, initial_wide, Some((st, io, res)));
            match again {
                Ok(_) => again,
                // (a descriptor joined after a per-lane skip: each lane's own, non-uniform,
                // rather than no translation)
                Err(_) => lower::with_split_joins(|| emit_program(c, native, p, st, io, res)),
            }
        }
        other => other,
    };
    let original = original.map(|(shader, _)| shader);
    // Retry unsupported programs only. Threading can separate an unknown
    // register value from its apparent use on a mutually exclusive path.
    if !matches!(original, Err(ShaderError::Unsupported { .. })) {
        return original;
    }
    let edges = threading::constant_edges(p, st);
    if edges.is_empty() {
        return original;
    }
    let p = ir::thread_edges(p, &edges)?;
    let st = structure::structure(&p)?;
    let io = io::raise(&p, native)?;
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
    match emit_program(c, native, &p, &st, &io, &res) {
        // (a descriptor joined after a per-lane skip, as above: each lane's own rather than
        // no translation)
        Err(ShaderError::Unsupported { what, .. }) if what == lower::LANE_MASK => {
            lower::with_split_joins(|| emit_program(c, native, &p, &st, &io, &res))
        }
        r => r,
    }
    .map(|(shader, _)| shader)
}

#[cfg(test)]
thread_local! {
    /// How many branches the last [`widen`] on this thread took wave-wide, for tests.
    pub(super) static WIDENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `p` (a console wave64 compute program on a host of 32-lane waves) with the per-lane
/// branches around its cross-lane code taken wave-wide ([`structure::structure_wide`]): the
/// lowering names the blocks where the two host waves must meet and could not
/// (`lower::take_needs`), the branches whose regions hold them are widened, and so on until
/// it translates or a branch cannot be widened. Only where a thread group is one console
/// wave: with several, the waves of a group would decide differently and a barrier inside
/// such a branch would wait for threads that never come.
///
/// `per_lane_resources`: the resources are tracked on the per-lane form of the program
/// instead of the widened one. A waterfall loop is proven on what a lane knows where it
/// enters the loop ([`resource::track`]); inside a widened branch a lane knows nothing of
/// its own EXEC bit, the proof fails, and the loop's first-lane read would be exchanged
/// between the host waves inside a loop each lane leaves on its own. The loop is the same
/// console code either way: a lane in EXEC is served on the pass that reads its own value,
/// and a lane outside EXEC (which the per-lane form does not bring there) has every
/// instruction of the loop masked off and leaves after one pass.
fn widen(
    c: &Container,
    native: &NativeProgram,
    p: &ir::Program,
    per_lane_resources: bool,
    first: Option<(&structure::Structured, &io::Io, &resource::Resources)>,
) -> Result<(HostShader, Option<u32>), ShaderError> {
    widen_with(c, native, p, per_lane_resources, Vec::new(), first)
}

/// [`widen`], with the branches of `initial_wide` wide from the first round on. `first`: the
/// caller's structure, IO and resources of `p` (`structure(p)`, no branch wide), taken for the
/// first round when it has none wide rather than made again.
fn widen_with(
    c: &Container,
    native: &NativeProgram,
    p: &ir::Program,
    per_lane_resources: bool,
    initial_wide: Vec<usize>,
    first: Option<(&structure::Structured, &io::Io, &resource::Resources)>,
) -> Result<(HostShader, Option<u32>), ShaderError> {
    const NOT: ShaderError = ShaderError::Unsupported {
        offset: 0,
        what: "wave-wide branches in a thread group of several console waves",
    };
    match native.io {
        // (a program whose waves are the host's meets no one: no barrier, any group)
        crate::native::StageIo::Cs(_) if !(native.wave64 && host_uses_wave32()) => {}
        crate::native::StageIo::Cs(cs) if cs.threads.iter().product::<u32>() == 64 => {}
        _ => return Err(NOT),
    }
    let mut wide: std::collections::HashSet<usize> = initial_wide.into_iter().collect();
    let per_lane = if per_lane_resources {
        let st = structure::structure(p)?;
        Some(resource::track(p, &native.layout, native.stage, Some(&st))?)
    } else {
        None
    };
    // (a first round with no branch wide is `structure(p)`: the caller's, when it has it)
    let mut first = first.filter(|_| !per_lane_resources && wide.is_empty());
    loop {
        let (made_st, made_io, tracked);
        let (st, io, res) = match first.take() {
            Some(f) => f,
            None => {
                made_st = structure::structure_wide(p, &wide)?;
                made_io = io::raise(p, native)?;
                let res = match &per_lane {
                    Some(res) => res,
                    None => {
                        tracked = resource::track(p, &native.layout, native.stage, Some(&made_st))?;
                        &tracked
                    }
                };
                (&made_st, &made_io, res)
            }
        };
        lower::take_needs();
        let r = emit_program(c, native, p, st, io, res);
        let needs = lower::take_needs();
        // (or translated for 64-lane waves still: shared memory read and written where not
        // every lane runs, whose blocks the lowering names too)
        let stuck = matches!(&r, Err(ShaderError::Unsupported { what, .. })
                if lower::needs_every_lane(what) || *what == lower::LANE_MASK && !needs.is_empty())
            || matches!(&r, Ok((_, Some(64)))) && !needs.is_empty();
        if !stuck {
            // The console-wave form ([`lower::with_made`]) gives every thread the console
            // wave's scalars only if none written where some lanes run is read where the
            // others run too (a thread that skipped the writer would hold another value):
            // refused otherwise.
            if lower::made_on() && r.is_ok() {
                let escapes = lower::scalar_escapes(p, st);
                if escapes.is_none_or(|e| !e.is_empty()) {
                    return Err(ShaderError::Unsupported {
                        offset: 0,
                        what: "a scalar written where some lanes run, read where the others run",
                    });
                }
            }
            #[cfg(test)]
            WIDENED.set(wide.len());
            return r;
        }
        let more: Vec<usize> = lower::branches_around_of(p, st, res, &needs)
            .unwrap_or_default()
            .into_iter()
            .filter(|b| !wide.contains(b))
            .collect();
        if more.is_empty() {
            #[cfg(test)]
            WIDENED.set(wide.len());
            return r;
        }
        wide.extend(more);
    }
}

/// The bits of a corner's vertex index in a mesh primitive export. The hardware's export
/// gives each corner ten bits: a 9-bit index and above it the corner's edge flag (bits 9,
/// 19 and 29), which is no part of the index. `CLANCY_MESH_EDGE_FLAGS=1` reads it so;
/// without it all ten bits are taken as the index, and a primitive with an edge flag set
/// names a vertex past the declared count and is culled.
fn corner_index_mask() -> u32 {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("CLANCY_MESH_EDGE_FLAGS").is_some_and(|v| v == "1")) {
        0x1FF
    } else {
        0x3FF
    }
}

/// A console wave64 compute program for a host of 32-lane waves, exact and without a group
/// barrier in its body: the program as the console runs it, each host thread running two
/// console lanes.
///
/// Every branch on a lane mask is taken by the whole wave ([`structure::structure_wide`]
/// with all of them), so the lanes of a wave stay together from the first instruction to the
/// last as on the console, EXEC is a guard on each vector instruction, and a scalar register
/// holds the wave's one value. Lowered as for a host of 64-lane waves, that is the console's
/// program lane for lane. [`lower::with_lane_pairs`] then gives each host thread lanes `n` and
/// `n + 32` of a console wave: a host wave of 32 holds all 64, and a ballot, a reduction, a
/// first-lane read is the console wave's without anything crossing between host waves.
///
/// For a thread group of whole console waves that uses no group memory (the console waves of
/// a group then share nothing; each is a host wave of the group's `threads / 2` host
/// threads), or of one console wave, which may use it.
fn lane_pairs(c: &Container, native: &NativeProgram, p: &ir::Program) -> Result<(HostShader, Option<u32>), ShaderError> {
    let per_lane = structure::structure(p)?;
    let wide: std::collections::HashSet<usize> =
        (0..p.blocks.len()).filter(|&b| per_lane.wave_any.get(b).copied().flatten().is_some()).collect();
    let st = structure::structure_wide(p, &wide)?;
    let io = io::raise(p, native)?;
    let res = resource::track(p, &native.layout, native.stage, Some(&st))?;
    lower::take_needs();
    let r = lower::with_lane_pairs(|| emit_program(c, native, p, &st, &io, &res));
    lower::take_needs();
    r
}

/// The translated program, and the wave size it requires of the host.
fn emit_program(
    c: &Container,
    native: &NativeProgram,
    p: &ir::Program,
    st: &structure::Structured,
    io: &io::Io,
    res: &resource::Resources,
) -> Result<(HostShader, Option<u32>), ShaderError> {
    let sig = |fourcc| -> Result<Vec<container::SigElement>, ShaderError> {
        match c.part(fourcc) {
            Some(part) => signature(part.data),
            None => Ok(Vec::new()),
        }
    };
    let pixel = native.stage == HwStage::Ps;
    let mut inputs = sig(FourCC::ISG1)?;
    let mut outputs = sig(FourCC::OSG1)?;
    // Interpolation as the console container's PSV0 declares it, falling back
    // to DXC's defaults when no PSV0 is present; pixel inputs that are read
    // also get the mode their barycentrics say.
    let psv_modes = c
        .part(FourCC::PSV0)
        .and_then(|p| psv_interps(p.data, pixel));
    let interpolated = if pixel { &mut inputs } else { &mut outputs };
    for e in interpolated {
        let from_psv = psv_modes.as_ref().and_then(|m| {
            let key = match e.row {
                Some(r) => (true, r, e.col, 0),
                None => (false, 0, 0, e.kind),
            };
            m.get(&key).copied().filter(|&mode| mode != 0)
        });
        e.interp = from_psv.unwrap_or(match (e.kind, e.comp) {
            (3, _) => 4,
            // Constant, as DXC declares it (the AMD compiler crashed on a
            // front face without a mode).
            (13, _) => 1,
            // Until a read says which mode (`lower`).
            (28, _) => 2,
            (0 | 6 | 7, 9) => 2,
            (0, _) => 1,
            _ => 0,
        });
    }
    // With a conservative depth output (SV_DepthLessEqual, GreaterEqual) DXIL
    // wants the position centroid (or per sample), as DXC declares it then.
    if pixel && outputs.iter().any(|e| matches!(e.kind, 18 | 19)) {
        for e in inputs.iter_mut().filter(|e| e.kind == 3) {
            if !matches!(e.interp, 5 | 7) {
                e.interp = 5;
            }
        }
    }
    // Per-primitive outputs are constant. The console never exports a
    // primitive id or cull flag a mesh shader writes (it culls with the
    // primitive export), so those rows are left out.
    let mut prims = sig(FourCC::PSG1)?;
    prims.retain(|e| !matches!(e.kind, 10 | 30));
    for e in &mut prims {
        e.interp = 1;
    }
    // A mesh group's id arrives multiplied by max(threads, vertices,
    // primitives) (the code divides by that); the thread count is in PSV0
    // from runtime info version 2 on.
    // shortcut: older containers fall back to the group's lane count, right
    // when the HLSL group fills its waves (the title's do).
    let mesh_stride = match &native.io {
        crate::native::StageIo::Ms(ms) => {
            let psv = c.part(FourCC::PSV0).map(|p| p.data);
            let threads = psv
                .filter(|d| crate::dxbc::u32_at(d, 0).is_ok_and(|n| n >= 48))
                .and_then(|d| crate::dxbc::u32_at(d, 4 + 36).ok());
            threads.map_or(ms.threads, |t| {
                t.max(ms.max_vertices).max(ms.max_primitives)
            })
        }
        _ => 0,
    };
    let parts = lower::Parts {
        native,
        p,
        st,
        io,
        res,
        inputs,
        outputs,
        prims,
        mesh_stride,
    };
    let l = lower::with_idle_lds_reads(by_hash::idle_lds_reads(c), || lower::lower_container(&parts, c.digest))?;
    let wave_size = l.wave_size;
    let shader = HostShader {
        stage: native.stage,
        dxil: l.dxil,
        user_data: l.user_data,
        static_samplers: l
            .samplers
            .iter()
            .enumerate()
            .map(|(n, &w)| {
                let mut s = StaticSampler::from_words(w);
                if l.cmp_samplers >> n & 1 != 0 {
                    s.filter |= 0x80;
                }
                s
            })
            .collect(),
        samplers: l.samplers,
        root_cbvs: l.root_cbvs,
        root_srvs: l.root_srvs,
        root_uavs: l.root_uavs,
        root_indexed_views: res.root_indexed_views.clone(),
        half_views: l.half_views,
        half_accesses: l.half_accesses,
        lds_meetings: l.lds_meetings,
        constant_reads: l.constant_reads,
        slot_views: l.slot_views,
        rooted: l.rooted,
        tables: l.tables,
    };
    Ok((shader, wave_size))
}

/// Per-element interpolation modes from a console container's `PSV0` part,
/// keyed by `(allocated, row, col, unallocated_kind)`.
fn psv_interps(
    d: &[u8],
    inputs: bool,
) -> Option<std::collections::HashMap<(bool, u32, u8, u8), u8>> {
    use crate::dxbc::u32_at;
    let info_sz = u32_at(d, 0).ok()? as usize;
    if info_sz < 36 || 4 + info_sz > d.len() {
        return None;
    }
    let in_el = usize::from(*d.get(4 + 28)?);
    let out_el = usize::from(*d.get(4 + 29)?);
    let mut pos = 4 + info_sz;
    let res_cnt = u32_at(d, pos).ok()? as usize;
    pos += 4;
    if res_cnt > 0 {
        let res_sz = u32_at(d, pos).ok()? as usize;
        pos = pos.checked_add(4)?.checked_add(res_cnt.checked_mul(res_sz)?)?;
    }
    let str_len = u32_at(d, pos).ok()? as usize;
    pos = pos.checked_add(4)?.checked_add(str_len)?;
    let idx_cnt = u32_at(d, pos).ok()? as usize;
    pos = pos.checked_add(4)?.checked_add(idx_cnt.checked_mul(4)?)?;
    if pos >= d.len() {
        return Some(std::collections::HashMap::new());
    }
    let el_sz = u32_at(d, pos).ok()? as usize;
    pos += 4;
    if el_sz < 14 {
        return None;
    }
    let (start, count) = if inputs { (0, in_el) } else { (in_el, out_el) };
    let end = start.checked_add(count)?;
    if pos.checked_add(end.checked_mul(el_sz)?)? > d.len() {
        return None;
    }
    let mut out = std::collections::HashMap::with_capacity(count);
    for k in start..end {
        let e = &d[pos + k * el_sz..pos + (k + 1) * el_sz];
        let alloc = e[10] >> 6 & 1 != 0;
        let key = if alloc {
            (true, u32::from(e[9]), (e[10] >> 4) & 3, 0)
        } else {
            (false, 0, 0, e[11])
        };
        out.insert(key, e[13]);
    }
    Some(out)
}

/// The rows of an `ISG1`/`OSG1` part.
fn signature(part: &[u8]) -> Result<Vec<container::SigElement>, ShaderError> {
    use crate::dxbc::u32_at;
    let count = u32_at(part, 0)? as usize;
    let base = u32_at(part, 4)? as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = base + 32 * i;
        let name_at = u32_at(part, at + 4)? as usize;
        let name = part
            .get(name_at..)
            .and_then(|s| s.split(|&b| b == 0).next())
            .ok_or(ShaderError::Malformed("signature name out of bounds"))?;
        let mask = *part
            .get(at + 24)
            .ok_or(ShaderError::Malformed("truncated"))?;
        if u32_at(part, at + 28)? != 0 {
            return Err(ShaderError::Unsupported {
                offset: 0,
                what: "a minimum-precision signature element",
            });
        }
        if u32_at(part, at)? != 0 {
            return Err(ShaderError::Unsupported {
                offset: 0,
                what: "a signature element of another stream",
            });
        }
        let kind = match u32_at(part, at + 12)? {
            0 => 0,
            1 => 3,
            2 => 6,
            3 => 7,
            4 => 4,
            5 => 5,
            6 => 1,
            7 => 10,
            8 => 2,
            9 => 13,
            10 => 12,
            64 => 16,
            65 => 17,
            66 => 14,
            67 => 19,
            68 => 18,
            69 => 20,
            70 => 15,
            23 => 28, // barycentrics
            25 => 30, // cull primitive
            _ => {
                return Err(ShaderError::Unsupported {
                    offset: 0,
                    what: "a system value in the signature",
                });
            }
        };
        // 16-bit elements are declared 32-bit; reading or writing one
        // converts (16-bit values travel packed on the console).
        let raw = u32_at(part, at + 16)?;
        let comp = match (kind, raw) {
            // DXIL declares the front face a uint (the validator insists).
            (13, _) => 5,
            (_, 1 | 4) => 5,
            (_, 2 | 5) => 4,
            (_, 3 | 6) => 9,
            (_, c) => {
                return Err(ShaderError::Unsupported {
                    offset: 0,
                    what: match c {
                        0 => "a signature element of unknown type",
                        _ => "a 64-bit signature element",
                    },
                });
            }
        };
        let register = u32_at(part, at + 20)?;
        out.push(container::SigElement {
            name: String::from_utf8_lossy(name).into_owned(),
            index: u32_at(part, at + 8)?,
            kind,
            comp,
            interp: 0,
            row: (register != u32::MAX).then_some(register),
            col: mask.trailing_zeros().min(3) as u8,
            cols: mask.count_ones().max(1) as u8,
            usage: 0,
            half: (4..=6).contains(&raw),
        });
    }
    Ok(out)
}
