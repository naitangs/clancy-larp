//! Our implementation of the Xbox system API surface.
//!
//! A title imports from three kinds of DLLs, and each gets its own policy:
//!
//! | kind | examples | handled by |
//! |------|----------|------------|
//! | Windows API sets the console shares with PC | `api-ms-win-core-synch-*`, `ws2_32.dll` | host pass-through, overridden here where console behaviour differs (paths, memory) |
//! | console-only system APIs | `xgameruntime.dll`, `xmem.dll`, `d3d12_xs.dll` | implemented here, in [`modules`] |
//! | anything else | | an unimplemented-import stub from the loader |
//!
//! Resolution order for every import: an implementation in [`modules`],
//! then the host if [`HostPolicy`] allows that DLL, then `Missing`.

/// Asserts a struct's size and field offsets against the Xbox console ABI.
#[cfg(test)]
macro_rules! assert_layout {
    ($t:ty, $size:expr, { $($field:ident: $offset:expr),* $(,)? }) => {{
        assert_eq!(::core::mem::size_of::<$t>(), $size, "size of {}", stringify!($t));
        $(
            assert_eq!(
                ::core::mem::offset_of!($t, $field),
                $offset,
                "{}.{}",
                stringify!($t),
                stringify!($field)
            );
        )*
    }};
}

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

pub mod firstperson;
pub mod fov;
mod host;
pub mod mousehook;
pub mod screenfx;
pub mod modules;
pub mod inputnames;
pub mod joinwake;
mod registry;
pub mod playtime;
pub mod population;
pub mod rainrange;
pub mod namehash;
pub mod runtime;
pub mod mapmouse;
pub mod settings;
pub mod weather;
pub mod spatial_fallback;
pub mod vehicle;
pub mod actionnames;

pub use host::HostPolicy;
pub use registry::{HleExport, HleModule, registry};
pub use clancy_gpu::bvh;
pub use clancy_gpu::cardmem;
pub use clancy_gpu::cardzones;
pub use clancy_gpu::dlss;
pub use clancy_gpu::dlssfg;
pub use clancy_gpu::latewarp;
pub use clancy_gpu::mfg;
pub use clancy_gpu::ffx;
pub use clancy_gpu::fsr;
pub use clancy_gpu::sharpen;
pub use clancy_gpu::slfg;
pub use clancy_gpu::console;
pub use clancy_gpu::copyback;
pub use clancy_gpu::descriptor::translate_as_host;
pub use clancy_gpu::on_wine;
pub use clancy_gpu::reflex;
pub use clancy_gpu::antilag;
pub use clancy_gpu::{fence::wait_on_address, opt_fence_wait};
pub use modules::xmem::alias_pool_pages;
pub use clancy_gpu::title_wc_heap;
pub use clancy_gpu::wcdemand;
pub use clancy_gpu::descriptor::view_slot_freed;
pub use clancy_gpu::descriptor::view_slot_freeing;
pub use clancy_gpu::heapfeed;
pub use clancy_gpu::mips;
pub use clancy_gpu::slotfree;
#[cfg(feature = "diagnostics")]
pub use clancy_gpu::tableslots;
pub use clancy_gpu::rootsize;
pub use clancy_gpu::pager;
pub use clancy_gpu::pieces;
pub use clancy_gpu::streamed;
pub use clancy_gpu::tablefill;
pub use clancy_gpu::texevents;
pub use clancy_gpu::wcheap;
pub use clancy_gpu::host_adapter;

use clancy_loader::{ImportResolver, Provenance, Resolution};
use clancy_pe::ImportSymbol;

/// Resolves a title's imports against our runtime and the host.
#[derive(Debug, Default)]
pub struct HleResolver {
    pub host: HostPolicy,
}

impl HleResolver {
    pub fn new(host: HostPolicy) -> Self {
        HleResolver { host }
    }

    /// Where an import would come from, without binding anything.
    pub fn classify(&self, dll: &str, symbol: &ImportSymbol) -> Option<Provenance> {
        match self.resolve(dll, symbol) {
            Resolution::Found { provenance, .. } => Some(provenance),
            Resolution::Missing => None,
        }
    }
}

impl ImportResolver for HleResolver {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        // Ordinal imports look up `#n`.
        if let Some(address) = registry::lookup(dll, &symbol.to_string()) {
            return Resolution::Found {
                address,
                provenance: Provenance::Hle,
            };
        }
        match self.host.resolve(dll, symbol) {
            Some(address) => Resolution::Found {
                address,
                provenance: Provenance::Host,
            },
            None => Resolution::Missing,
        }
    }
}

/// A hook's after stub (`mapmouse`, `vehicle`, `mousehook`) ran on a thread
/// with no call of the hooked function pending: the return address it would
/// put back is lost, so the title cannot go on. Said in the log and the
/// crash log before the process ends (`abort` runs no handler that would
/// write either, and a report of a silent exit has nothing to go on).
pub(crate) fn hook_return_lost(hook: &str) -> ! {
    let text = hook_return_lost_text(hook, std::thread::current().name());
    tracing::error!("{text}");
    clancy_loader::log_crash(&text);
    std::process::abort();
}

fn hook_return_lost_text(hook: &str, thread: Option<&str>) -> String {
    format!(
        "clancy: {hook} returned on thread {} with no call of it pending (its return address is lost); ending",
        thread.unwrap_or("?")
    )
}

#[cfg(test)]
mod hook_return_lost_tests {
    #[test]
    fn the_crash_log_names_the_hook_and_the_thread() {
        let text = super::hook_return_lost_text("the map camera hook", Some("title 7"));
        assert!(
            text.starts_with("clancy: the map camera hook returned on thread title 7 "),
            "{text}"
        );
        assert!(super::hook_return_lost_text("x", None).contains("thread ?"));
    }
}
