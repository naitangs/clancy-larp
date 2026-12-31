//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees. Planned:
//! `present` (swap chain).

/// `println!` and `eprintln!` for this crate over `clancy_core::out`. The
/// standard ones panic when the write fails (a closed pipe, a full disk),
/// and from a hook the title calls that panic aborts the run. Defined
/// ahead of the modules so every line they print comes through here.
/// Tests keep the standard macros, whose output the harness captures.
#[cfg(not(test))]
macro_rules! println {
    () => {
        ::clancy_core::out::stdout(format_args!(""))
    };
    ($($args:tt)*) => {
        ::clancy_core::out::stdout(format_args!($($args)*))
    };
}
#[cfg(not(test))]
#[allow(unused_macros)]
macro_rules! eprintln {
    () => {
        ::clancy_core::out::stderr(format_args!(""))
    };
    ($($args:tt)*) => {
        ::clancy_core::out::stderr(format_args!($($args)*))
    };
}

mod ab;
pub use ab::{bits_at as ab_bits_at, switch_bit as ab_switch_bit, switch_on as ab_switch_on};
mod ahead;
pub use ahead::late as upload_ahead_late;
mod metrics;
pub use metrics::{note_aim, on as metrics_on};
/// Processor time and bytes in the places whose switches are compared (`CLANCY_CPU_COUNTS`).
pub mod cpucounts;
pub mod streamwait;
mod submitzones;
pub mod framewaits;
#[cfg(feature = "aftermath")]
mod aftermath;
mod allocators;
mod arc;
pub mod amdgen;
mod askwhy;
mod texheap;
mod bar;
mod barriers;
mod byteviews;
pub mod controller_art;
mod pix;
mod made;
mod heaps;
pub mod heavy;
mod hitch;
mod sparse;
pub mod cardmem;
mod memrecover;
mod cardheld;
mod hostmem;
mod lowram;
pub use lowram::{memory_pressure, on_memory_pressure};
/// A creation refused for want of memory, tried once more after letting go of what is kept.
mod oomretry;
mod uploadretry;
mod pagefile;
mod drivercache;
mod poolheap;
mod placedrt;
mod ownedslab;
mod copyheaps;
pub mod heapfeed;
/// What ends the host's render passes, counted.
#[cfg(feature = "diagnostics")]
mod passes;
pub mod pager;
pub mod pieces;
/// Streamed mip levels on the card, under handles (in the title's memory's place).
pub mod mips;
mod gpudetile;
pub mod monitor;
mod bufobj;
/// Which pages of a buffer object changed since they last went up.
mod pagesums;
/// The title's freed view slots, held back from its pool while lists in flight can name them.
pub mod slotfree;
/// Diagnostics: what each host descriptor shows, and those that show a destroyed object.
mod shows;
/// Diagnostics: the slots a material's texture-index table names, by what each names.
#[cfg(feature = "diagnostics")]
pub mod tableslots;
pub mod bvh;
pub mod dlss;
pub mod dlssd;
pub mod dlssfg;
/// DLSS INT8: the runtime package loaded before Streamline and NGX (`CLANCY_DLSS_INT8`).
pub mod dlssint8;
pub mod gbuffer;
pub mod latewarp;
/// The programs of the title's depth of field, listed; nothing acts on them yet.
pub mod dof;
pub mod mfg;
pub mod slfg;
pub mod ffx;
pub mod fsr;
pub mod rayregen;
pub mod nrnet;
mod fsr4model;
mod fsrfg;
mod xefg;
mod mvfg;
pub mod capture;
pub mod console;
pub mod antilag;
pub mod copyback;
#[cfg(feature = "diagnostics")]
mod constcheck;
#[cfg(feature = "diagnostics")]
pub mod passrec;
#[cfg(feature = "diagnostics")]
mod copystat;
/// The diagnostics build's counting allocator, for the binary to wrap its
/// own in.
#[cfg(feature = "diagnostics")]
pub use copystat::Counting;
pub mod descriptor;
pub mod device;
mod draw;
mod f16check;
mod perf_flags;
pub use perf_flags::{global_table_locks, global_table_locks_ever, opt_fence_wait};
pub mod dxgi;
pub mod fence;
pub mod frame;
mod finals;
pub mod cardzones;
mod fillclose;
mod formatviews;
mod halves;
pub mod hdr;
pub(crate) mod hudless;
mod host;
pub mod nvapi;
mod igdext;
mod indirect;
pub mod list;
#[cfg(feature = "diagnostics")]
mod loopreport;
pub mod object;
pub mod overlay;
mod output_mode;
pub mod pipeline;
pub mod preloadwindow;
mod primitive;
pub mod query;
pub mod queue;
mod queues;
mod pclstats;
pub mod reflex;
pub mod regions;
mod residency;
pub mod resource;
pub mod root;
pub mod rootsize;
mod rt;
mod realcard;
mod rt_hw;
mod rt_omm_bake;
mod sampler;
mod sessionwatch;
pub mod shader_cache;
pub mod shader_replace;
mod show_queue;
pub mod sharpen;
pub mod stabilise;
pub mod xess;
mod memory;
mod shadow;
mod safecopy;
mod staging;
#[cfg(feature = "diagnostics")]
mod nullviews;
#[cfg(feature = "diagnostics")]
mod skinstat;
pub mod signature;
pub mod texevents;
#[cfg(feature = "diagnostics")]
mod pickwatch;
#[cfg(feature = "diagnostics")]
mod texlevels;
pub mod tdr;
mod texture;
mod titleviews;
pub mod planes;
mod stall;
pub mod streamed;
pub mod tablefill;
mod vmcalls;
mod warm_release;
mod watch;
pub mod wcheap;
pub mod wcdemand;
mod workers;
#[cfg(feature = "diagnostics")]
mod writers;
#[cfg(test)]
mod list_boundary_bench;

pub use host::{
    WindowMessageHandler, alt_enter, ask_borderless, borderless_status, dispatch_presenter_message, erase_background, host_adapter, is_title_window,
    on_alt_enter, on_every_report, on_failure, on_frame_thread, on_presenter_message, on_report, on_wine, presentation_hwnd, set_borderless, set_vsync, shown_borderless, window_destroyed,
};
pub use output_mode::{set_default_present_cap, set_present_size};
pub use hostmem::title_wc_heap;
/// The host card once the device is made: whether it is AMD's, and its dedicated memory in bytes.
/// None before then: asking never makes the device.
pub fn host_card() -> Option<(bool, u64)> {
    host::host_if_initialized().map(|h| (h.is_amd(), h.adapter_memory()))
}
pub use titleviews::title_memory_view;
/// For the runtime's changes of mapping (`clancy-hle` xmem): `f`, a call
/// that maps (`unmap` false) or takes away (true) a view of title memory,
/// timed with our own memory-map calls in diagnostics builds.
pub fn mapping_call<T>(unmap: bool, f: impl FnOnce() -> T) -> T {
    let _zone = if unmap {
        clancy_tracy::zone!("title memory: unmap a view")
    } else {
        clancy_tracy::zone!("title memory: map a view")
    };
    vmcalls::timed(f, |_| if unmap { vmcalls::Vm::Unmap } else { vmcalls::Vm::Map })
}
/// The runtime's memory-map calls other than mapping a view into a
/// placeholder and taking one away ([`mapping_call`]).
#[derive(Clone, Copy)]
pub enum MappingCall {
    /// Splitting a placeholder around a range before mapping a view there,
    /// or joining the placeholders a range lies over.
    Split,
}
/// For the runtime's other memory-map calls: `f`, a call of kind `kind`,
/// timed with our own memory-map calls in diagnostics builds; `ok` says
/// whether it did what it was asked (a split that failed is counted apart).
pub fn mapping_call_of<T>(kind: MappingCall, f: impl FnOnce() -> T, ok: impl FnOnce(&T) -> bool) -> T {
    let _zone = match kind {
        MappingCall::Split => clancy_tracy::zone!("title memory: split a placeholder"),
    };
    vmcalls::timed(f, |r| match kind {
        MappingCall::Split if ok(r) => vmcalls::Vm::Split,
        MappingCall::Split => vmcalls::Vm::SplitFailed,
    })
}
/// Diagnostics, for the runtime's changes of mapping: counts `n` under
/// `what` (0 scattered mappings, 1 their pages, 2 their runs of addresses
/// that follow one another, 3 pages mapped where they are shown already,
/// 4 placeholder splits not made as the range was known to be one
/// placeholder, 5 of those mappings failing all the same).
pub fn mapping_note(what: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    vmcalls::mapping_note(what, n);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (what, n);
}
/// Where a change of title memory's mapping comes from ([`mapping_change`]).
#[derive(Clone, Copy)]
pub enum MappingOrigin {
    /// `XMemMapPhysicalPages` called by `XMemMapPhysicalPagesScatter`, page
    /// by page.
    Scatter,
    /// `XMemMapPhysicalPages` called by the title, returning to `at`; the
    /// title's image is at `image` (0 unknown).
    Title { at: usize, image: usize },
}
/// Diagnostics: one change of title memory's mapping from `origin`, mapping
/// (`map`) or clearing `pages` pages.
pub fn mapping_change(origin: MappingOrigin, map: bool, pages: u64) {
    #[cfg(feature = "diagnostics")]
    vmcalls::mapping_change(origin, map, pages);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (origin, map, pages);
}
pub use watch::{
    ViewShort, kernel_write_begins, kernel_wrote, title_memory_reading, title_memory_remapped,
    title_memory_remapping,
    title_memory_view_again, title_memory_view_call, title_memory_view_cut, title_memory_view_short,
};

/// Whether `switch` is on now, if it is one of those `CLANCY_AB` turns on and
/// off while the title runs (`ab`): `None` when it is not one of them, and the
/// switch then goes by its own variable.
pub fn switched(switch: &str) -> Option<bool> {
    ab::pick(switch)
}
pub mod hud_layout;
