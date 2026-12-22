//! Xbox Series shaders to host shaders.
//!
//! An Xbox Series shader is a standard DXBC container ([`dxbc`]). Its `DXIL`
//! part ([`dxil`]) may carry Xbox additions around the LLVM bitcode: an
//! `XDAT` table before it indexing blobs after it, among them `xbop`
//! (compiler options) and the zlib-compressed GFX10 code. The bitcode may use
//! console-only intrinsics, so the GFX10 code is translated in general.

/// `eprintln!` for this crate without the standard one's panic when the
/// write fails (a closed pipe, a full disk): this crate runs inside the
/// title's process, where that panic aborts the run. The same as
/// `clancy_core::out`, which this crate does not depend on; defined ahead
/// of everything that prints. Tests keep the standard macro.
#[cfg(not(test))]
#[allow(unused_macros)]
macro_rules! eprintln {
    ($($args:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr().lock(), $($args)*);
    }};
}

pub mod bvh;
pub mod dxbc;
pub mod dxil;
pub mod emit;
pub mod gfx10;
pub mod io;
pub mod ir;
pub mod native;
pub mod resource;
pub(crate) mod setting;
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

/// Subsystem sources included per-program via [`emit::rules_for`] rather than
/// hashing them into every shader's global key (`emit/rayquery.rs` and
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
        include_str!("emit/bitcode.rs"),
        include_str!("emit/bitcode/opt.rs"),
        include_str!("emit/bitcode/opt/barriers.rs"),
        include_str!("emit/bitcode/opt/bounded_loops.rs"),
        include_str!("emit/bitcode/opt/dom_loads.rs"),
        include_str!("emit/bitcode/opt/fences.rs"),
        include_str!("emit/bitcode/opt/guarded.rs"),
        include_str!("emit/bitcode/opt/hoist.rs"),
        include_str!("emit/bitcode/opt/legacy_mul.rs"),
        include_str!("emit/bitcode/opt/licm.rs"),
        include_str!("emit/bitcode/opt/ranges.rs"),
        include_str!("emit/bitcode/opt/wave.rs"),
        include_str!("emit/by_hash.rs"),
        include_str!("emit/container.rs"),
        include_str!("emit/halves.rs"),
        include_str!("emit/key.rs"),
        include_str!("emit/lower.rs"),
        include_str!("emit/lower/bit_native.rs"),
        include_str!("emit/lower/div_f32.rs"),
        include_str!("emit/lower/dot.rs"),
        include_str!("emit/lower/f16_native.rs"),
        include_str!("emit/lower/lds_batch.rs"),
        include_str!("emit/made.rs"),
        include_str!("emit/mesh_link.rs"),
        include_str!("emit/mod.rs"),
        include_str!("emit/postfx.rs"),
        include_str!("emit/sampler.rs"),
        include_str!("emit/shader.rs"),
        include_str!("emit/sites.rs"),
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
        include_str!("setting.rs"),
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
    ]
}

/// Crate source files outside shader translation (`emit::translate` /
/// `emit::translate_quad_masked`): offline tests, host D3D12 test runner,
/// DXIL validator wrapper, and the synthetic geometry shader `rect_list_gs`.
pub fn aux_sources() -> &'static [&'static str] {
    &[
        include_str!("emit/buffer_tests.rs"),
        include_str!("emit/gi_reflect_tests.rs"),
        include_str!("emit/host.rs"),
        include_str!("emit/omm.rs"),
        include_str!("emit/omm_bake.rs"),
        include_str!("emit/rect.rs"),
        include_str!("emit/validator.rs"),
    ]
}

/// The switches the translation of a shader reads (`CLANCY_...`): part of
/// what a kept translation was made with.
pub const SWITCHES: &[&str] = &[
    "CLANCY_AMD_WIDEN",
    "CLANCY_BVH_FENCES",
    "CLANCY_COHERENT_VIEWS",
    "CLANCY_DEFER_DISCARDS",
    "CLANCY_HEAP_FIRST_LANE",
    "CLANCY_HEAP_NONUNIFORM",
    "CLANCY_HOST_WAVE",
    "CLANCY_JOIN_EDGES",
    "CLANCY_LOOP_EXIT",
    "CLANCY_LOOP_REPORT",
    "CLANCY_MESH_COUNTS",
    "CLANCY_MESH_EDGE_FLAGS",
    "CLANCY_QUAD_LIVE",
    "CLANCY_SHADER_LOOP_LIMIT",
    "CLANCY_SHADER_OPT",
    "CLANCY_WAVE32_PROGRAMS",
];

/// Switches of the translation added since the 1.7.6 manifest: part of what a kept translation
/// was made with only when set, so that, unset (their default), the host's settings and with them
/// every player's kept translations stay as they were.
pub const LATER_SWITCHES: &[&str] = &[
    "CLANCY_AMD_HELPER_NARROW",
    "CLANCY_AMD_PLAIN_BRANCHES",
    "CLANCY_AMD_REPEAT_FIX",
    "CLANCY_MEMORY_40BIT",
    "CLANCY_PS_KEEP_WATERFALL",
    "CLANCY_RT_TMIN",
    // The further clean-up passes (`emit::SHADER_EXTRA_SWITCHES`), all off by default.
    "CLANCY_SHADER_BARRIER_DEDUP",
    "CLANCY_SHADER_DOM_LOADS",
    "CLANCY_SHADER_MEM_FENCE",
    "CLANCY_SHADER_RANGES",
    "CLANCY_SHADER_LICM",
    "CLANCY_SHADER_GUARDED",
    "CLANCY_SHADER_HOIST",
    "CLANCY_SHADER_WAVE_UNIFORM",
    "CLANCY_SHADER_LEGACY_MUL",
    "CLANCY_SHADER_BOUNDED_LOOPS",
    // The NVIDIA lowering (`emit::nvidia_switch`): on by default on NVIDIA hosts only.
    "CLANCY_SHADER_LOWER_OPT",
    "CLANCY_NATIVE_F16",
    "CLANCY_NATIVE_BIT_OPS",
    "CLANCY_QUAD_SWIZZLE",
    "CLANCY_LDS_BATCH",
    "CLANCY_UNIFORM_LOADS",
    "CLANCY_WIDE_LOADS",
    "CLANCY_NVIDIA_FORMS",
    "CLANCY_MESH_LINK",
];
