//! `clancy`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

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

mod advisor;
mod agility;
mod census;
mod constant_heap;
mod copyback;
#[cfg(windows)]
mod fetch;
mod fgtools;
mod gi_ultra;
mod header;
mod heap_events;
mod hooks;
mod host_name;
mod hud_virtual;
mod inspect;
mod mips;
mod mods;
#[cfg(windows)]
mod nvprofile;
mod phase_order;
mod photodump;
mod pieces;
mod run;
mod shader;
mod shader_manifest;
mod subrender;
#[cfg(windows)]
mod tdr_cmd;
mod translate;
mod ultrawide;
mod ziplogs;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

/// The process's allocator: mimalloc v3 (3.3.2, as the `mimalloc` crate
/// bundles it with its default features), whose per-thread heaps keep the
/// translation workers and the recording threads from queueing on the
/// system heap's locks. It replaces no `malloc`: only what goes through
/// Rust's global allocator comes from mimalloc (ours, and the blocks
/// `XMemAllocDefault` takes with `std::alloc::alloc`), while the title's
/// CRT `malloc`, `XMemVirtualAlloc`, the graphics runtime and the driver
/// keep the system's heaps and `VirtualAlloc`, and no block is freed by an
/// allocator other than its own. Its memory comes from `VirtualAlloc` with
/// no fixed address, only a hint from 2 TiB up that falls back to an
/// address the OS picks when that range is taken, so its blocks normally
/// lie above 2^40 as the system heap's do: the same exposure, not a
/// guarantee. Freed pages are scheduled for decommit once
/// `MIMALLOC_PURGE_DELAY` (1000 ms by default) has passed, and that expiry
/// is checked while the allocator runs or collects, so idle time alone
/// does not promise the memory back.
///
/// The system heap is the default since 1.3.3 ([`Heap`]); mimalloc only with
/// `CLANCY_ALLOCATOR=mimalloc`. Three runs of each on the standard script, the
/// first 120 s in the world: frame times the same (median 37.1 against 37.6
/// ms, p99 48.0 against 47.2), and the system heap 0.7 to 1.0 GB less
/// committed memory and 0.1 to 0.2 GB less working set. Commit is what ran
/// short on a 16 GB PC (issue #6).
#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static HEAP: Heap = Heap;

/// The global allocator: the system heap, or mimalloc with
/// `CLANCY_ALLOCATOR=mimalloc`. The choice is read once, at the first
/// allocation, before any other thread runs, without allocating
/// ([`system_heap`]), and never changes after: every block is freed by the
/// allocator that gave it.
struct Heap;

/// 0 not read yet, 1 mimalloc, 2 the system heap.
static HEAP_CHOICE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Whether the system heap is the allocator: unless `CLANCY_ALLOCATOR` is
/// `mimalloc` (any case).
#[inline]
pub(crate) fn system_heap() -> bool {
    use std::sync::atomic::Ordering;
    match HEAP_CHOICE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let system = allocator_asked_is_system();
            HEAP_CHOICE.store(if system { 2 } else { 1 }, Ordering::Relaxed);
            system
        }
    }
}

/// `CLANCY_ALLOCATOR` read into a buffer on the stack (no allocation: this
/// runs inside the allocator).
#[cold]
fn allocator_asked_is_system() -> bool {
    const NAME: [u16; 17] = {
        let bytes = b"CLANCY_ALLOCATOR\0";
        let mut name = [0u16; 17];
        let mut i = 0;
        while i < bytes.len() {
            name[i] = bytes[i] as u16;
            i += 1;
        }
        name
    };
    let mut value = [0u16; 16];
    // SAFETY: a NUL-terminated name and a buffer of the length given.
    let len = unsafe {
        windows_sys::Win32::System::Environment::GetEnvironmentVariableW(
            NAME.as_ptr(),
            value.as_mut_ptr(),
            value.len() as u32,
        )
    } as usize;
    !is_mimalloc_word(value.get(..len).unwrap_or(&[]))
}

/// Whether a UTF-16 value is `mimalloc` (any case, spaces around ignored).
fn is_mimalloc_word(value: &[u16]) -> bool {
    let space = |c: &u16| *c == u16::from(b' ') || *c == u16::from(b'\t');
    let start = value.iter().position(|c| !space(c)).unwrap_or(value.len());
    let end = value.iter().rposition(|c| !space(c)).map_or(start, |e| e + 1);
    let word = &value[start..end.max(start)];
    word.len() == 8 && word.iter().zip(b"mimalloc").all(|(&c, &w)| c < 128 && (c as u8).to_ascii_lowercase() == w)
}

// SAFETY: each call goes whole to one allocator, the same for the process's
// life ([`system_heap`]), which upholds `GlobalAlloc`'s contract itself.
unsafe impl std::alloc::GlobalAlloc for Heap {
    #[inline]
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: as the caller's.
        let at = unsafe { if system_heap() { std::alloc::System.alloc(layout) } else { mimalloc::MiMalloc.alloc(layout) } };
        refused_if_null(at, layout.size())
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: as the caller's.
        let at = unsafe {
            if system_heap() {
                std::alloc::System.alloc_zeroed(layout)
            } else {
                mimalloc::MiMalloc.alloc_zeroed(layout)
            }
        };
        refused_if_null(at, layout.size())
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        // SAFETY: as the caller's; given by the same allocator.
        unsafe {
            if system_heap() {
                std::alloc::System.dealloc(ptr, layout);
            } else {
                mimalloc::MiMalloc.dealloc(ptr, layout);
            }
        }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        // SAFETY: as the caller's; given by the same allocator.
        let at = unsafe {
            if system_heap() {
                std::alloc::System.realloc(ptr, layout, new_size)
            } else {
                mimalloc::MiMalloc.realloc(ptr, layout, new_size)
            }
        };
        refused_if_null(at, new_size)
    }
}

/// `at`, after saying in the crash log, where it is null, that the allocator refused `size`
/// bytes (`clancy_loader::log_out_of_memory`, once per process; it allocates nothing): the
/// standard library ends the process right after, and the end is no exception any filter sees.
#[inline(always)]
fn refused_if_null(at: *mut u8, size: usize) -> *mut u8 {
    if at.is_null() {
        refused(size);
    }
    at
}

#[cold]
#[inline(never)]
fn refused(size: usize) {
    clancy_loader::log_out_of_memory(size);
}

#[cfg(test)]
mod heap_tests {
    use super::is_mimalloc_word;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn purge_delay_reads_default_numbers_and_falls_back_to_zero() {
        use super::purge_delay_asked;
        assert_eq!(purge_delay_asked(None), Some(0));
        assert_eq!(purge_delay_asked(Some(" ")), Some(0));
        assert_eq!(purge_delay_asked(Some("Default")), None);
        assert_eq!(purge_delay_asked(Some("250")), Some(250));
        assert_eq!(purge_delay_asked(Some("-1")), Some(-1));
        assert_eq!(purge_delay_asked(Some("-2")), Some(0));
        assert_eq!(purge_delay_asked(Some("99999")), Some(0));
        assert_eq!(purge_delay_asked(Some("soon")), Some(0));
    }

    #[test]
    fn only_the_word_mimalloc_picks_mimalloc() {
        for v in ["mimalloc", "MiMalloc", " MIMALLOC ", "\tmimalloc"] {
            assert!(is_mimalloc_word(&wide(v)), "{v:?}");
        }
        for v in ["", "system", "mimallocs", "mi", "1", "  "] {
            assert!(!is_mimalloc_word(&wide(v)), "{v:?}");
        }
    }
}

/// In diagnostics builds every block of ours is counted on its way to
/// mimalloc (`clancy_gpu` `copystat`'s memory lines). Only this binary's own
/// `diagnostics` feature selects it: other binaries and the tests, and a
/// build that turns on just `clancy-gpu/diagnostics` (feature unification
/// included), leave their allocator uncounted and those counters at zero.
#[cfg(feature = "diagnostics")]
#[global_allocator]
static HEAP: clancy_gpu::Counting<Heap> = clancy_gpu::Counting(Heap);

#[derive(Parser)]
#[command(
    name = "clancy",
    version = option_env!("CLANCY_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
    about = "Run an Xbox Series title natively on Windows"
)]
struct Cli {
    /// Display language (e.g. en, de, fr, es, pl, pt-BR, ru, tr, zh-CN, zh-TW, auto).
    #[arg(long, global = true, value_name = "TAG")]
    lang: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        /// List every imported function.
        #[arg(long)]
        imports: bool,
        /// List every exported function.
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths and
    /// show which ones our runtime covers. Defaults to the game directory
    /// (`CLANCY_GAME_DIR`).
    Census {
        paths: Vec<PathBuf>,
        /// Do not count host pass-through as covered.
        #[arg(long)]
        strict: bool,
        /// List every missing `dll!function`, most used first.
        #[arg(long)]
        missing: bool,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        /// List every export, not just per-DLL counts.
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories (also inside engine
    /// archives, if uncompressed) and report their layout.
    ShaderInfo {
        paths: Vec<PathBuf>,
        /// Print one line per container found.
        #[arg(long)]
        verbose: bool,
        /// Also list the decoded native instructions (implies --verbose).
        #[arg(long)]
        disasm: bool,
    },
    /// Run every shader found (containers, SGD5 files) through the
    /// translator and report what it cannot handle yet.
    Translate {
        paths: Vec<PathBuf>,
        /// Check emitted DXIL with dxil.dll's validator (`CLANCY_DXIL`,
        /// else the newest Windows SDK's).
        #[arg(long)]
        validate: bool,
        /// Also create a host D3D12 pipeline for each emitted shader.
        #[arg(long)]
        pipelines: bool,
        /// Print one line per program and outcome.
        #[arg(long)]
        list: bool,
        /// Worker threads (default: every logical core).
        #[arg(long)]
        jobs: Option<std::num::NonZeroUsize>,
    },
    /// The release check of the shader cache's key (docs/shader-cache.md): translate every
    /// shader container found (default: the game directory, `CLANCY_GAME_DIR`) for each host
    /// profile, compare each program's output with the last run's and write the manifest the
    /// cache keys on and the profiles' digests.
    ShaderManifest {
        paths: Vec<PathBuf>,
        /// The folder of the manifest and the digests: the repository's
        /// `crates/clancy-shader/translation`.
        #[arg(long, default_value = "crates/clancy-shader/translation")]
        dir: PathBuf,
        /// Only this profile (repeatable; default: every one). A profile left out is not in
        /// the manifest: its hosts key on the translator's sources.
        #[arg(long = "profile", value_name = "NAME")]
        profiles: Vec<String>,
        /// Translate each profile twice and stop if any program comes out otherwise.
        #[arg(long)]
        check: bool,
        /// Only the first N containers by hash (to try the tool: the manifest then covers
        /// only those).
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
        /// Worker threads (default: every logical core).
        #[arg(long)]
        jobs: Option<std::num::NonZeroUsize>,
    },
    /// Print the translator's version the shader cache keys on (`key manifest
    /// <baseline>.<epoch>` with the programs changed at each epoch, or `key sources
    /// <digest>`). For the launcher.
    ShaderKey,
    /// Print the options of the menu over the game (F10), by tab and section, with the file
    /// that keeps each one, its values and its name in the display language (`--lang`). For
    /// the launcher.
    SettingsCatalog,
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        exe: PathBuf,
        /// What unimplemented imports do when called.
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        /// Disable host pass-through (everything must be implemented by us).
        #[arg(long)]
        strict: bool,
        /// Actually start the title. Without it, stop after binding.
        #[arg(long)]
        execute: bool,
        /// The console model the title sees (device type, memory). Without
        /// it, the one chosen in the settings menu, else Series X.
        #[arg(long, value_enum)]
        console: Option<Console>,
        /// The title's budget for streamed memory (texture levels and
        /// geometry) in MB, in place of the one it sets for the console it
        /// sees: for a card with less memory than that console. Lower
        /// only; the title drops levels to fit.
        #[arg(long, value_name = "MB", value_parser = parse_budget_mb)]
        stream_budget: Option<u64>,
        /// The budget of the card's memory the layer goes by, in MB, in
        /// place of the system's where it is lower: for a card other
        /// programs share, or to run as a smaller card.
        #[arg(long, value_name = "MB", value_parser = parse_budget_mb)]
        card_budget: Option<u64>,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Show the paths the environment gives (`CLANCY_GAME_DIR`,
    /// `CLANCY_CACHE_DIR`, `CLANCY_DATA_DIR`) and check them.
    Config,
    /// Bundle the latest logs and settings into a ZIP. Review it for personal information before sharing.
    ZipLogs,
    /// Download an https address to a file (for the launcher's updates and install-deps).
    #[cfg(windows)]
    Fetch {
        url: String,
        /// The file to write (made as `<file>.part`, renamed when complete).
        #[arg(required_unless_present_any = ["location", "size"])]
        out: Option<PathBuf>,
        /// Print where the address redirects to, without following it.
        #[arg(long, conflicts_with_all = ["out", "size"])]
        location: bool,
        /// Print the length the address gives for a HEAD request.
        #[arg(long, conflicts_with = "out")]
        size: bool,
    },
    /// Extract a zip archive (or the members named) into a folder, with Windows' tar.
    #[cfg(windows)]
    Unzip { archive: PathBuf, dir: PathBuf, members: Vec<String> },
    /// Print the graphics card the layer runs on, as it chooses it (the
    /// high-performance one on a PC with two): its name, its own memory in
    /// MiB and its vendor id, separated by tabs. For the launcher.
    Adapter,
    /// Show or set Windows' GPU timeout (`TdrDelay`, `TdrDdiDelay`) so slow
    /// frames are not reset as a hung GPU. Setting needs Administrator and a
    /// restart of Windows.
    #[cfg(windows)]
    Tdr {
        /// Seconds the GPU may take before Windows resets it (5 to 60). Only
        /// raises: a value already at or above it is kept.
        #[arg(long, value_name = "SECONDS")]
        delay: Option<u32>,
        /// Delete both values, back to Windows' defaults.
        #[arg(long, conflicts_with = "delay")]
        reset: bool,
    },
    /// Inspect or set NVIDIA's shader heap (driver setting `0x001ABC0F`) to
    /// 1024 or 2048 MiB to prevent `0x887A0005` Device Lost crashes.
    #[cfg(windows)]
    NvProfile {
        /// Set the shader heap to 1024 or 2048 MiB (requires Administrator).
        #[arg(long, value_name = "MB")]
        mb: Option<u32>,
        /// Remove the "Clancy (shader heap)" profile (requires Administrator).
        #[arg(long, conflicts_with_all = ["mb", "exes"])]
        remove: bool,
        /// Extra executables to check by name or full path; --mb installs by basename.
        #[arg(long = "exe", value_name = "EXE")]
        exes: Vec<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Console {
    SeriesX,
    SeriesS,
}

const MAX_BUDGET_MB: u64 = 1_048_576;

fn parse_budget_mb(value: &str) -> Result<u64, String> {
    let mb = value
        .parse::<u64>()
        .map_err(|_| format!("budget must be a positive integer in MB (1..={MAX_BUDGET_MB})"))?;
    if (1..=MAX_BUDGET_MB).contains(&mb) {
        Ok(mb)
    } else {
        Err(format!(
            "budget must be a positive integer in MB (1..={MAX_BUDGET_MB})"
        ))
    }
}

/// How long mimalloc waits before it gives freed pages back to Windows
/// (`purge_delay`, in ms): 0, at once, unless `CLANCY_MIMALLOC_PURGE_DELAY`
/// says otherwise (`default` leaves mimalloc's own, 1000 ms in v3). Two A/B
/// pairs on the standard script, mimalloc's own against 0: commit peak 25.6 to
/// 24.4 GB and 23.4 to 23.1 GB, working set 13.2 to 12.3 GB and 12.2 to 11.8
/// GB, frames over 50 ms 229 to 177 and 696 to 298. `MIMALLOC_PURGE_DELAY`,
/// mimalloc's own variable, wins when set. Nothing with the system heap.
/// What it was set to, for the start-up line ([`purge_delay_set`]).
fn tune_mimalloc() -> Option<i64> {
    if system_heap() || std::env::var_os("MIMALLOC_PURGE_DELAY").is_some() {
        return None;
    }
    let ms = purge_delay_asked(std::env::var("CLANCY_MIMALLOC_PURGE_DELAY").ok().as_deref())?;
    // mimalloc v3's `mi_option_purge_delay` (its `mi_option_t`, include/mimalloc.h).
    const MI_OPTION_PURGE_DELAY: i32 = 15;
    unsafe extern "C" {
        fn mi_option_set(option: i32, value: core::ffi::c_long);
    }
    // SAFETY: mimalloc's own setter of a plain option, linked in with the
    // `mimalloc` crate; a value of -1 or more is one it takes.
    unsafe { mi_option_set(MI_OPTION_PURGE_DELAY, ms as core::ffi::c_long) };
    Some(ms)
}

/// `CLANCY_MIMALLOC_PURGE_DELAY`: unset or empty 0; `default` mimalloc's own
/// (`None`); a number of ms from -1 (never purge) to 10000; else 0.
fn purge_delay_asked(value: Option<&str>) -> Option<i64> {
    match value.map(str::trim) {
        None | Some("") => Some(0),
        Some(v) if v.eq_ignore_ascii_case("default") => None,
        Some(v) => Some(v.parse::<i64>().ok().filter(|ms| (-1..=10_000).contains(ms)).unwrap_or(0)),
    }
}

/// What [`tune_mimalloc`] set mimalloc's purge delay to at the start.
static PURGE_DELAY_SET: std::sync::OnceLock<Option<i64>> = std::sync::OnceLock::new();

pub(crate) fn purge_delay_set() -> Option<i64> {
    PURGE_DELAY_SET.get().copied().flatten()
}

fn main() -> Result<()> {
    let _ = PURGE_DELAY_SET.set(tune_mimalloc());
    agility::choose();
    clancy_core::logging::init();
    // The lines left in the log's queue (`CLANCY_ASYNC_LOG`) when `main` returns.
    struct FlushLog;
    impl Drop for FlushLog {
        fn drop(&mut self) {
            clancy_core::logging::flush();
        }
    }
    let _flush_log = FlushLog;
    clancy_tracy::thread_name("clancy-main");
    clancy_tracy::wait_for_profiler();
    let cli = Cli::try_parse().unwrap_or_else(|e| {
        clancy_core::logging::flush();
        e.exit()
    });
    clancy_core::i18n::initialize(cli.lang.as_deref());
    match cli.command {
        Command::Inspect {
            file,
            imports,
            exports,
        } => inspect::run(&file, imports, exports),
        Command::Census {
            paths,
            strict,
            missing,
        } => census::run(paths, strict, missing),
        Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
        Command::ShaderInfo {
            paths,
            verbose,
            disasm,
        } => shader::run(paths, verbose || disasm, disasm),
        Command::Translate {
            paths,
            validate,
            pipelines,
            list,
            jobs,
        } => {
            // `CLANCY_VIEW_LIMIT=<null slot>`: translate as on a host whose view heap is capped
            // there, with the end of the title's slots that follows from it.
            if let Some(n) = view_limit_from_env(std::env::var("CLANCY_VIEW_LIMIT").ok().as_deref()) {
                clancy_hle::translate_as_host(n);
            }
            translate::run(paths, validate, pipelines, list, jobs.map(std::num::NonZeroUsize::get))
        }
        Command::ShaderManifest {
            paths,
            dir,
            profiles,
            check,
            limit,
            jobs,
        } => shader_manifest::run(paths, dir, profiles, check, limit, jobs.map(std::num::NonZeroUsize::get)),
        Command::ShaderKey => {
            shader_manifest::print_key();
            Ok(())
        }
        Command::SettingsCatalog => {
            print!("{}", clancy_hle::settings::catalogue());
            Ok(())
        }
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            console,
            stream_budget,
            card_budget,
            title_args,
        } => {
            // The log's first lines: which clancy this is and what it runs on.
            header::print(&run_options(unimplemented, strict, execute, console, stream_budget, card_budget, title_args.len()));
            // Save the real executable path, then apply the mod alias before
            // querying the driver. Loading `nvapi64.dll` can pull in a
            // `winmm.dll` proxy beside clancy.exe as its own dependency.
            // A proxy or mod reads the process' name once, in its
            // `DllMain`, so `CLANCY_HOST_NAME` (see `host_name::apply`) has to
            // be in place by then, or a patch gated on that name stays off.
            // The cushion below 4 GiB for the game's 32-bit memory, before anything else is
            // mapped into the process: the driver library the profile is read with, mods and
            // the libraries they pull in, the game's own. Each takes address space where the
            // system puts it, often low; on a warm start (the driver's and the system's
            // caches mapped too) what is left below 4 GiB later may not hold the game's
            // 32-bit pools, and a 32-bit allocation refused stops the game at its first
            // frame, out of memory.
            if execute {
                clancy_hle::modules::xmem::reserve_low4g_cushion();
            }
            #[cfg(windows)]
            let own = nvprofile::own_path();
            let host = execute.then(host_name::apply);
            #[cfg(windows)]
            let read = nvprofile::startup_heap(own);
            #[cfg(not(windows))]
            let read: Option<(Option<u32>, bool)> = None;
            clancy_hle::settings::shader_heap_is(read.map(|(mb, _)| mb));
            // The start options chosen in the settings menu, where the
            // environment and the command line leave them.
            let card_on_command_line = card_budget.is_some();
            let (stream_budget, card_budget) = run::menu_choices(&exe, stream_budget, card_budget, execute);
            clancy_hle::cardmem::named_in_menu(!card_on_command_line && card_budget.is_some());
            if let Some(host) = host {
                advisor::check(read.and_then(|(mb, same_profile)| same_profile.then_some(mb)));
                mods::load_all(host);
            }
            run::run(
                &exe,
                unimplemented,
                strict,
                execute,
                console,
                stream_budget,
                card_budget,
                &title_args,
            )
        }
        Command::Config => show_config(),
        Command::ZipLogs => ziplogs::run(),
        #[cfg(windows)]
        Command::Fetch { url, out, location, size } => fetch::run(&url, out.as_deref(), location, size),
        #[cfg(windows)]
        Command::Unzip { archive, dir, members } => fetch::unzip(&archive, &dir, &members),
        Command::Adapter => match clancy_hle::host_adapter() {
            Some((name, bytes, vendor, maps, bar, lacks, card, omm)) => {
                // rebar: the layer maps the card's memory (Resizable BAR in use); bar: the card's
                // own BAR is large (on in the BIOS), known or not; none: the card has no
                // Resizable BAR at all (no BIOS setting gives it one).
                let bar = match bar {
                    _ if lacks => "none",
                    Some(true) => "on",
                    Some(false) => "off",
                    None => "unknown",
                };
                // caps: the card has what the game's pipelines need (mesh shaders, barycentrics).
                let caps = match card.draws() {
                    Some(true) => "ok",
                    Some(false) => "missing",
                    None => "unknown",
                };
                // omm: the layer uses opacity micromaps on this card by itself.
                let (rebar, omm) = (if maps { "on" } else { "off" }, if omm { "on" } else { "off" });
                let mut line = format!("{name}\t{}\t{vendor:#06x}\trebar={rebar}\tbar={bar}\tcaps={caps}\tomm={omm}", bytes >> 20);
                // Which of the checks behind caps said no (`barycentrics`, `mesh_tier`,
                // `shader_model`: below 6.6), and what the card answered: its highest shader
                // model, its mesh shader tier (0 none, 10 tier 1) and its driver's version.
                let missing = card.missing();
                if !missing.is_empty() {
                    line.push_str(&format!("\tmissing={}", missing.join(",")));
                }
                if let Some(model) = &card.shader_model {
                    line.push_str(&format!("\tsm={model}"));
                }
                if let Some(tier) = card.mesh_tier {
                    line.push_str(&format!("\tmesh_tier={tier}"));
                }
                if let Some(driver) = &card.driver {
                    line.push_str(&format!("\tdriver={driver}"));
                }
                println!("{line}");
                Ok(())
            }
            None => anyhow::bail!("no graphics card makes a device the layer can use"),
        },
        #[cfg(windows)]
        Command::Tdr { delay, reset } => tdr_cmd::command(delay, reset),
        #[cfg(windows)]
        Command::NvProfile { mb, remove, exes } => {
            if remove {
                nvprofile::remove()
            } else if let Some(mb) = mb {
                let names = nvprofile::exe_names(Some(&nvprofile::own_name()), &exes);
                nvprofile::install(mb, &names)
            } else {
                nvprofile::status(&exes)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{describe_game_dir, parse_budget_mb, Cli};
    use clap::Parser;

    #[test]
    fn budget_parser_accepts_positive_values_without_shift_overflow() {
        assert_eq!(parse_budget_mb("1").unwrap(), 1);
        assert_eq!(parse_budget_mb("1048576").unwrap(), 1_048_576);
        assert!(parse_budget_mb("0").is_err());
        assert!(parse_budget_mb("1048577").is_err());
        assert!(parse_budget_mb("18446744073709551615").is_err());
    }

    #[test]
    fn run_budgets_reject_zero_and_values_above_one_tib() {
        for option in ["--stream-budget", "--card-budget"] {
            for value in ["0", "1048577"] {
                let parsed = Cli::try_parse_from(["clancy", "run", "game.exe", option, value]);
                assert!(parsed.is_err(), "{option} {value} should be rejected");
            }
        }
        assert!(Cli::try_parse_from([
            "clancy",
            "run",
            "game.exe",
            "--stream-budget",
            "1048576",
            "--card-budget",
            "1"
        ])
        .is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn nv_profile_remove_rejects_install_and_executable_arguments() {
        for args in [["--mb", "1024"], ["--exe", "other.exe"]] {
            let parsed = Cli::try_parse_from(["clancy", "nv-profile", "--remove", args[0], args[1]]);
            assert_eq!(
                parsed.err().unwrap().kind(),
                clap::error::ErrorKind::ArgumentConflict
            );
        }
        assert!(Cli::try_parse_from(["clancy", "nv-profile", "--remove"]).is_ok());
        assert!(
            Cli::try_parse_from(["clancy", "nv-profile", "--mb", "1024", "--exe", "other.exe"])
                .is_ok()
        );
    }

    #[test]
    fn config_distinguishes_a_game_file_from_its_directory() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(describe_game_dir(Some(dir)), dir.display().to_string());
        assert!(describe_game_dir(Some(&dir.join("Cargo.toml"))).contains("expected a directory"));
    }
}

/// `clancy run`'s options in words, for the log's `launch` line: the ones
/// given, without the title's path or its arguments' text.
fn run_options(
    unimplemented: Unimplemented,
    strict: bool,
    execute: bool,
    console: Option<Console>,
    stream_budget: Option<u64>,
    card_budget: Option<u64>,
    title_args: usize,
) -> String {
    let mut options = Vec::new();
    match console {
        Some(Console::SeriesX) => options.push("--console series-x".to_owned()),
        Some(Console::SeriesS) => options.push("--console series-s".to_owned()),
        None => options.push("no --console (the settings menu's choice, else Series X)".to_owned()),
    }
    if execute {
        options.push("--execute".to_owned());
    }
    if strict {
        options.push("--strict".to_owned());
    }
    if matches!(unimplemented, Unimplemented::Zero) {
        options.push("--unimplemented zero".to_owned());
    }
    if let Some(mb) = stream_budget {
        options.push(format!("--stream-budget {mb}"));
    }
    if let Some(mb) = card_budget {
        options.push(format!("--card-budget {mb}"));
    }
    if title_args > 0 {
        options.push(format!("{title_args} arguments for the title"));
    }
    options.join(" ")
}

#[cfg(test)]
#[test]
fn run_options_are_said_without_the_titles_path() {
    assert_eq!(
        run_options(Unimplemented::Trap, false, true, Some(Console::SeriesS), None, Some(6144), 0),
        "--console series-s --execute --card-budget 6144"
    );
    assert_eq!(
        run_options(Unimplemented::Zero, true, false, None, Some(2500), None, 2),
        "no --console (the settings menu's choice, else Series X) --strict --unimplemented zero --stream-budget 2500 2 arguments for the title"
    );
}

fn describe_game_dir(path: Option<&std::path::Path>) -> String {
    match path {
        Some(p) if p.is_dir() => p.display().to_string(),
        Some(p) if p.is_file() => format!("{}  (expected a directory, got a file)", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    }
}

fn show_config() -> Result<()> {
    let cfg = clancy_core::Config::load()?;
    let game = describe_game_dir(cfg.game_dir.as_deref());
    let tag = clancy_core::i18n::language();
    let lang_name = clancy_core::i18n::language_name(tag).unwrap_or(tag);
    println!("language    : {tag} ({lang_name})");
    println!("game_dir    : {game}");
    println!("cache_dir   : {}", cfg.cache_dir.display());
    println!("data_dir    : {}", cfg.data_dir.display());
    if !cfg.store.owned.is_empty() {
        println!("store.owned : {}", cfg.store.owned.join(", "));
    }
    // The pipeline folder as `clancy run` picks it (`run::pipelines_dir`),
    // shown without making it. Its settings file is the title's, named by
    // the game folder's manifest.
    let settings = cfg.game_dir.as_deref().and_then(|game| {
        let manifest = std::fs::read_to_string(game.join("MicrosoftGame.config")).ok()?;
        let title = clancy_hle::runtime::Title::from_manifest(&manifest);
        Some(cfg.data_dir.join(format!("{:08X}", title.id)).join("settings.ini"))
    });
    let setting = settings.as_deref().and_then(|s| clancy_hle::settings::layer_value(s, "pipeline_cache_dir"));
    let env = std::env::var_os("CLANCY_PIPELINE_CACHE_DIR");
    let (pipelines, from) = pipelines_shown(&cfg.cache_dir, env.as_deref(), setting.as_deref(), settings.as_deref());
    println!("pipelines   : {}  ({from})", pipelines.display());
    for p in cfg.game_dir.iter().chain([&cfg.cache_dir, &cfg.data_dir, &pipelines]) {
        if let Err(e) = clancy_core::ensure_outside_repo(p) {
            println!("POLICY VIOLATION: {e}");
        }
    }
    Ok(())
}

/// The pipeline folder `clancy run` uses and what chose it
/// (`clancy_core::config::pipelines_override`: the environment's, then the
/// title's settings file `settings`, else the cache's `pipelines`). A
/// folder `clancy run` cannot make or finds inside the source tree is said
/// there, and the cache's is used.
fn pipelines_shown(
    cache_dir: &std::path::Path,
    env: Option<&std::ffi::OsStr>,
    setting: Option<&str>,
    settings: Option<&std::path::Path>,
) -> (std::path::PathBuf, String) {
    use clancy_core::config::{PipelinesFrom, pipelines_override};
    match pipelines_override(env, setting) {
        Some((dir, PipelinesFrom::Env)) => (dir, "from CLANCY_PIPELINE_CACHE_DIR".to_owned()),
        Some((dir, PipelinesFrom::Settings)) => (
            dir,
            format!("from pipeline_cache_dir in {}", settings.map_or("settings.ini".into(), |s| s.display().to_string())),
        ),
        None => (cache_dir.join("pipelines"), "the cache's pipelines folder, the default".to_owned()),
    }
}

#[cfg(test)]
#[test]
fn config_shows_the_pipeline_folder_run_uses() {
    use std::ffi::OsStr;
    use std::path::Path;
    let cache = Path::new(r"D:\cache");
    let ini = Path::new(r"D:\data\7952987A\settings.ini");
    let (dir, from) = pipelines_shown(cache, Some(OsStr::new(r"E:\pc")), Some(r"F:\pc"), Some(ini));
    assert_eq!((dir.as_path(), from.as_str()), (Path::new(r"E:\pc"), "from CLANCY_PIPELINE_CACHE_DIR"));
    let (dir, from) = pipelines_shown(cache, Some(OsStr::new("")), Some(r"F:\pc"), Some(ini));
    assert_eq!(dir, Path::new(r"F:\pc"));
    assert_eq!(from, r"from pipeline_cache_dir in D:\data\7952987A\settings.ini");
    let (dir, from) = pipelines_shown(cache, None, None, Some(ini));
    assert_eq!((dir, from.as_str()), (cache.join("pipelines"), "the cache's pipelines folder, the default"));
}

#[cfg(test)]
#[test]
fn translate_requires_a_positive_worker_count() {
    let zero = Cli::try_parse_from(["clancy", "translate", "--jobs", "0"]);
    assert_eq!(zero.err().unwrap().kind(), clap::error::ErrorKind::ValueValidation);
    assert!(Cli::try_parse_from(["clancy", "translate", "--jobs", "1"]).is_ok());
    assert!(Cli::try_parse_from(["clancy", "translate"]).is_ok());
}

/// Paths given on the command line, or the game directory (`CLANCY_GAME_DIR`).
pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    use anyhow::Context;

    let paths = if paths.is_empty() {
        vec![clancy_core::Config::load()?.game_dir.context("no paths given and CLANCY_GAME_DIR is not set")?]
    } else {
        paths
    };
    for root in &paths {
        std::fs::metadata(root).with_context(|| format!("opening scan root {}", root.display()))?;
    }
    Ok(paths)
}

#[cfg(test)]
#[test]
fn scans_report_a_missing_root_even_when_another_exists() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let missing = file.join("missing");
    assert!(default_paths(vec![file.clone()]).is_ok());
    let err = default_paths(vec![file, missing.clone()]).unwrap_err();
    assert!(err.to_string().contains(&*missing.to_string_lossy()));
}

/// Parses the diagnostic null-slot override. Trim shell-added whitespace, as other CLANCY switches do.
fn view_limit_from_env(value: Option<&str>) -> Option<u32> {
    value.and_then(|value| value.trim().parse().ok())
}

#[cfg(test)]
mod view_limit_tests {
    use super::view_limit_from_env;

    #[test]
    fn view_limit_accepts_shell_whitespace() {
        assert_eq!(view_limit_from_env(Some(" 1024 ")), Some(1024));
        assert_eq!(view_limit_from_env(Some("1024 ")), Some(1024));
        assert_eq!(view_limit_from_env(Some("\t1024\n")), Some(1024));
    }

    #[test]
    fn view_limit_ignores_missing_or_invalid_values() {
        for value in [None, Some(""), Some("   "), Some("abc"), Some("4294967296")] {
            assert_eq!(view_limit_from_env(value), None, "{value:?}");
        }
    }
}
