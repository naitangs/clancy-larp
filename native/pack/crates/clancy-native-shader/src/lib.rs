//! Xbox Series shaders to host shaders.
//!
//! An Xbox Series shader is a standard DXBC container ([`dxbc`]). Its `DXIL`
//! part ([`dxil`]) may carry Xbox additions around the LLVM bitcode: an
//! `XDAT` table before it indexing blobs after it, among them `xbop`
//! (compiler options) and the zlib-compressed GFX10 code. The bitcode may use
//! console-only intrinsics, so the GFX10 code is translated in general.

pub mod bvh;
pub mod dxbc;
pub mod dxil;
pub mod emit;
pub mod gfx10;
pub mod io;
pub mod ir;
pub mod native;
pub mod resource;
pub mod revision;
pub mod spill;
pub mod structure;

pub use dxbc::{Container, FourCC, Part};
pub use dxil::{DxilProgram, ShaderKind, XboxExtras};
pub use native::{
    HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource, native_programs,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShaderError {
    #[error("not a DXBC container")]
    NotDxbc,
    #[error("malformed shader: {0}")]
    Malformed(&'static str),
    #[error("GFX10 code at {offset:#x}: {reason}")]
    Isa { offset: usize, reason: &'static str },
    /// Valid code the translator cannot handle yet: an opcode name or a construct.
    #[error("GFX10 code at {offset:#x}: {what} is not supported")]
    Unsupported { offset: usize, what: &'static str },
}

/// Subsystem sources of single programs, which [`emit::rules_for`] marks as reached by them (by
/// name: a change of one of them is a change of the converter, [`revision`]) (`emit/rayquery.rs` and
/// `emit/sites/plan.rs` for inline ray-query sites, `emit/alike.rs` for
/// `by_hash::ALIKE`, `emit/own_bits.rs` for wave64 CS > 32 threads on wave32
/// hosts, `emit/bitcode/pairs.rs` for `Rule::LanePairs`, `emit/intersect.rs`
/// for BVH ray-intersection opcodes, `emit/lower/perm.rs` for `v_perm_b32` /
/// `v_movrel*`, and `emit/counted.rs` for shaders with backward branches).
pub(crate) const SCOPED_ALIKE: &str = include_str!("emit/alike.rs");
pub(crate) const SCOPED_OWN_BITS: &str = include_str!("emit/own_bits.rs");
pub(crate) const SCOPED_RAYQUERY: &str = include_str!("emit/rayquery.rs");
pub(crate) const SCOPED_SITES_PLAN: &str = include_str!("emit/sites/plan.rs");
pub(crate) const SCOPED_PAIRS: &str = include_str!("emit/bitcode/pairs.rs");
pub(crate) const SCOPED_INTERSECT: &str = include_str!("emit/intersect.rs");
pub(crate) const SCOPED_PERM: &str = include_str!("emit/lower/perm.rs");
pub(crate) const SCOPED_COUNTED: &str = include_str!("emit/counted.rs");
/// F1's screen effects (`emit/postfx.rs`): keyed only in the programs they change
/// (`emit::postfx_key`).
pub(crate) const SCOPED_POSTFX: &str = include_str!("emit/postfx.rs");

/// The translator's core sources, by which translations kept on disk tell
/// whether this translator made them (`clancy-gpu` `shader_cache`): a
/// rebuild that changed no file here keeps them (the fork clancy-amd,
/// 4436f8f1).
///
/// Excluded here (all verified in `tests/sources.rs`):
/// - Data files of rules by hash (`emit/by_hash/*.rs`, `emit/sites/table.rs`):
///   keyed per program via [`emit::rules_for`].
/// - Scoped subsystem implementations ([`scoped_sources`]): keyed per matching
///   program inside [`emit::rules_for`].
/// - Auxiliary/test/non-translator sources ([`aux_sources`]): never executed
///   by [`emit::translate`] or [`emit::translate_quad_masked`].
pub fn sources() -> &'static [&'static str] {
    &[
        include_str!("bvh.rs"),
        include_str!("dxbc.rs"),
        include_str!("dxil.rs"),
        include_str!("emit/abi.rs"),
        include_str!("emit/bitcode.rs"),
        include_str!("emit/bitcode/fastfp.rs"),
        include_str!("emit/bitcode/opt.rs"),
        include_str!("emit/bitcode/opt/guards.rs"),
        include_str!("emit/bitcode/opt/lean.rs"),
        include_str!("emit/bitcode/opt/lean/forms.rs"),
        include_str!("emit/bitcode/opt/lean/guarded.rs"),
        include_str!("emit/bitcode/opt/lean/mesh.rs"),
        include_str!("emit/bitcode/opt/more.rs"),
        include_str!("emit/bitcode/opt/more/lanes.rs"),
        include_str!("emit/bitcode/opt/more/scan.rs"),
        include_str!("emit/bitcode/opt/more/values.rs"),
        include_str!("emit/bitcode/opt/quad_gradients.rs"),
        include_str!("emit/by_hash.rs"),
        include_str!("emit/container.rs"),
        include_str!("emit/halves.rs"),
        include_str!("emit/handed.rs"),
        include_str!("emit/leave.rs"),
        include_str!("emit/lens.rs"),
        include_str!("emit/lower.rs"),
        include_str!("emit/lower/glass_smudge.rs"),
        include_str!("emit/lower/joined_adds.rs"),
        include_str!("emit/lower/raw_light.rs"),
        include_str!("emit/lower/raw_rays.rs"),
        include_str!("emit/lower/reflection_color.rs"),
        include_str!("emit/lower/tables.rs"),
        include_str!("emit/made.rs"),
        include_str!("emit/meshexact.rs"),
        include_str!("emit/mod.rs"),
        include_str!("emit/sampler.rs"),
        include_str!("emit/shader.rs"),
        include_str!("emit/sites.rs"),
        include_str!("emit/typed_counts.rs"),
        include_str!("emit/strands.rs"),
        include_str!("emit/thirds.rs"),
        include_str!("emit/threading.rs"),
        include_str!("emit/wave.rs"),
        include_str!("gfx10/fields.rs"),
        include_str!("gfx10/mod.rs"),
        include_str!("gfx10/opcodes.rs"),
        include_str!("gfx10/sp3.rs"),
        include_str!("io.rs"),
        include_str!("ir.rs"),
        include_str!("lib.rs"),
        include_str!("native.rs"),
        include_str!("resource.rs"),
        include_str!("spill.rs"),
        include_str!("structure.rs"),
    ]
}

/// Optional translation subsystems hashed per-program in [`emit::rules_for`]
/// rather than globally in [`sources`].
pub fn scoped_sources() -> &'static [&'static str] {
    &[
        SCOPED_ALIKE,
        SCOPED_OWN_BITS,
        SCOPED_RAYQUERY,
        SCOPED_SITES_PLAN,
        SCOPED_PAIRS,
        SCOPED_INTERSECT,
        SCOPED_PERM,
        SCOPED_COUNTED,
        SCOPED_POSTFX,
    ]
}

/// Crate source files outside shader translation (`emit::translate` /
/// `emit::translate_quad_masked`): offline tests, host D3D12 test runner,
/// DXIL validator wrapper, the synthetic geometry shader `rect_list_gs`, and
/// `ir.rs`'s tests (`ir/tests.rs`, compiled by tests only) and the numbers kept translations
/// go by (`revision.rs`).
pub fn aux_sources() -> &'static [&'static str] {
    &[
        include_str!("emit/bitcode/opt/guards/tests.rs"),
        include_str!("emit/bitcode/opt/lean/tests.rs"),
        include_str!("emit/bitcode/opt/more/tests.rs"),
        include_str!("emit/bitcode/opt/quad_gradients/tests.rs"),
        include_str!("emit/buffer_tests.rs"),
        include_str!("emit/rounds_tests.rs"),
        include_str!("emit/fastfp_tests.rs"),
        include_str!("emit/host.rs"),
        include_str!("emit/rect.rs"),
        include_str!("emit/validator.rs"),
        include_str!("ir/tests.rs"),
        include_str!("revision.rs"),
    ]
}

/// The switches the translation of a shader reads (`CLANCY_...`): part of
/// what a kept translation was made with.
pub const SWITCHES: &[&str] = &[
    "CLANCY_CBUF_DWORD",
    "CLANCY_CLASS_CONE",
    "CLANCY_EARLY_DEPTH",
    "CLANCY_FAST_FP",
    "CLANCY_GUARDED_SELECTS",
    "CLANCY_LICM_CBUF",
    "CLANCY_LOOP_ALIKE",
    "CLANCY_LOOP_REPORT",
    "CLANCY_MESH_EDGE_FLAGS",
    "CLANCY_MESH_EXACT",
    "CLANCY_MOVREL_WATERFALL",
    "CLANCY_NATIVE_LAYER_GRADIENTS",
    "CLANCY_NATIVE_SHADER_BYTES_APART",
    "CLANCY_NATIVE_SHADER_CABLES",
    "CLANCY_NATIVE_SHADER_DWORD_COMPARES",
    "CLANCY_NATIVE_SHADER_ENDLESS_LIGHT",
    "CLANCY_NATIVE_SHADER_FOG_BURSTS",
    "CLANCY_NATIVE_SHADER_HELPER_AT_ENTRY",
    "CLANCY_NATIVE_SHADER_JOINED_ADDITIONS",
    "CLANCY_NATIVE_SHADER_LDS_FENCE",
    "CLANCY_NATIVE_SHADER_NO_LIVE_QUADS",
    "CLANCY_NATIVE_SHADER_RAY_SOUND",
    "CLANCY_NATIVE_SHADER_SPLIT_JOINS",
    "CLANCY_NATIVE_SHADER_TYPED_COUNTS",
    "CLANCY_OPT_MORE",
    "CLANCY_PAIRED_LANE_READS",
    "CLANCY_ROOT_CONSTANTS",
    "CLANCY_ROOT_LISTS",
    "CLANCY_RR",
    "CLANCY_SHADER_LOOP_LIMIT",
    "CLANCY_SHADER_NONUNIFORM_HELPER",
    "CLANCY_SHADER_OPT",
    "CLANCY_SMEM_VEC",
];
