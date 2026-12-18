//! Taking the NVIDIA driver's shader cache files out of our working set
//! (`CLANCY_DRIVER_CACHE_TRIM`).
//!
//! NVIDIA's driver maps its shader cache files (`%LOCALAPPDATA%\NVIDIA\DXCache`,
//! the `.nvph` files and their tables of contents) into the process that
//! makes pipelines, and the pages it touched stay in that process's working
//! set: several GB were seen after a session's pipelines. On a PC with
//! 16 GB they push the title's own memory out. Those pages are clean views
//! of files: dropped from the working set they go to the standby list,
//! where Windows reuses them first when memory runs short, and a later read
//! takes them back with a soft fault (or from the file).
//!
//! An idle-priority thread of ours walks the address space (`VirtualQuery`),
//! keeps the committed mapped views whose file (`GetMappedFileNameW`) lies
//! in the driver's cache folders, and drops their resident pages from the
//! working set with `VirtualUnlock` over the range: on pages that are not
//! locked, which these never are (nothing of ours locks them, and the
//! driver does not), it is documented to remove them from the working set,
//! and it fails with `ERROR_NOT_LOCKED` while doing so. That is the one
//! documented call that empties a given range of a process's own working
//! set; the others empty all of it (`EmptyWorkingSet`,
//! `SetProcessWorkingSetSize(-1, -1)`) or take only private memory
//! (`OfferVirtualMemory`, `DiscardVirtualMemory`). Nothing is read or
//! written: a view the driver unmaps meanwhile makes the call fail, or
//! trims whatever took its place, which then faults back in.
//!
//! The walk runs every [`PERIOD_MS`], and [`QUIET_MS`] after a burst of
//! new pipelines (the driver writes its cache as it compiles), at least
//! [`GAP_MS`] after the last; the views are trimmed in [`PIECE`] pieces
//! with [`PIECE_SLEEP_MS`] between them. Each pass's counts are a debug
//! line.
//!
//! `auto` (the default) is on for an NVIDIA card on native Windows (not
//! under Wine) with 24 GiB of memory or less; `1` on anywhere, `0` off.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// The walk's period, in milliseconds.
const PERIOD_MS: u64 = 60_000;
/// How long no new pipeline has been made before a burst's walk.
const QUIET_MS: u64 = 150;
/// The least time between two walks.
const GAP_MS: u64 = 5_000;
/// The most bytes trimmed in one call.
const PIECE: usize = 64 << 20;
/// The pause between two pieces.
const PIECE_SLEEP_MS: u64 = 2;
/// The page size of file views.
const PAGE: usize = 4096;
/// The most memory, in whole GiB as `crate::pipeline`'s `total_ram_gib`
/// gives it (rounded down), with which `auto` is on.
const SMALL_PC_GIB: u64 = 24;

/// Why the trim is on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    AskedOn,
    AskedOff,
    /// `auto`, and an NVIDIA card on Windows with [`SMALL_PC_GIB`] or less.
    SmallNvidiaPc,
    NotNvidia,
    Wine,
    LargePc,
    /// The PC's memory could not be asked.
    Unknown,
}

impl Why {
    fn text(self) -> &'static str {
        match self {
            Why::AskedOn => "asked (CLANCY_DRIVER_CACHE_TRIM=1)",
            Why::AskedOff => "asked off (CLANCY_DRIVER_CACHE_TRIM=0)",
            Why::SmallNvidiaPc => "an NVIDIA card on Windows with 24 GiB of memory or less",
            Why::NotNvidia => "not an NVIDIA card",
            Why::Wine => "under Wine",
            Why::LargePc => "more than 24 GiB of memory",
            Why::Unknown => "the physical memory could not be read",
        }
    }
}

/// Whether to trim, for `CLANCY_DRIVER_CACHE_TRIM`'s value (`asked`), the
/// card, Wine and the PC's memory in whole GiB: `1` (also `on`, `true`,
/// `yes`) on, `0` (also `off`, `false`, `no`) off; unset, empty, `auto` or
/// anything else by the PC.
fn decide(asked: Option<&str>, nvidia: bool, wine: bool, ram_gib: Option<u64>) -> (bool, Why) {
    let asked = asked.map(|v| v.trim().to_ascii_lowercase());
    match asked.as_deref() {
        Some("1" | "on" | "true" | "yes") => (true, Why::AskedOn),
        Some("0" | "off" | "false" | "no") => (false, Why::AskedOff),
        _ if !nvidia => (false, Why::NotNvidia),
        _ if wine => (false, Why::Wine),
        _ => match ram_gib {
            Some(gib) if gib <= SMALL_PC_GIB => (true, Why::SmallNvidiaPc),
            Some(_) => (false, Why::LargePc),
            None => (false, Why::Unknown),
        },
    }
}

/// Whether a mapped file's name (an NT path, `\Device\HarddiskVolume3\...`,
/// as `GetMappedFileNameW` gives it) lies in one of the driver's shader
/// cache folders: `...\NVIDIA\DXCache\` (per user) or the older
/// `...\NVIDIA Corporation\NV_Cache\`. Any case, either slash.
fn is_driver_cache(path: &[u16]) -> bool {
    const FOLDERS: [&str; 2] = ["\\nvidia\\dxcache\\", "\\nvidia corporation\\nv_cache\\"];
    let path: String = char::decode_utf16(path.iter().copied())
        .map(|c| match c {
            Ok('/') => '\\',
            Ok(c) => c.to_ascii_lowercase(),
            Err(_) => '\u{fffd}',
        })
        .collect();
    FOLDERS.iter().any(|folder| path.contains(folder))
}

/// When the next walk is due, given the time now, the last walk's (or the
/// thread's start) and the last new pipeline's if one was made since (ms
/// of one clock): `None` if due now, else how long to wait.
fn wait_ms(now: u64, last_pass: u64, made_since: Option<u64>) -> Option<u64> {
    let mut due = last_pass + PERIOD_MS;
    if let Some(made) = made_since {
        due = due.min((made + QUIET_MS).max(last_pass + GAP_MS));
    }
    (now < due).then(|| due - now)
}

/// Whether the trim runs (its thread started).
static ON: AtomicBool = AtomicBool::new(false);
/// When the last new pipeline was made (`crate::host::now_ms`, 0: none).
static LAST_MADE: AtomicU64 = AtomicU64::new(0);
/// Whether the thread was woken for a pipeline and not yet re-armed.
static NOTIFIED: AtomicBool = AtomicBool::new(false);
static THREAD: OnceLock<std::thread::Thread> = OnceLock::new();

/// Decides once, at the host device's making, and starts the thread if on.
pub(crate) fn start(nvidia: bool) {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let asked = std::env::var("CLANCY_DRIVER_CACHE_TRIM").ok();
        let wine = crate::host::on_wine();
        let ram_gib = crate::pipeline::total_ram_gib();
        let (on, why) = decide(asked.as_deref(), nvidia, wine, ram_gib);
        tracing::info!(
            on,
            why = why.text(),
            "memory: driver shader cache trim (CLANCY_DRIVER_CACHE_TRIM; on: the driver's mapped cache files are \
             dropped from our working set every minute and after pipeline bursts)"
        );
        if !on {
            return;
        }
        let spawned = std::thread::Builder::new().name("clancy driver cache trim".into()).spawn(run);
        match spawned {
            Ok(handle) => {
                let _ = THREAD.set(handle.thread().clone());
                ON.store(true, Relaxed);
            }
            Err(e) => tracing::warn!(error = %e, "memory: the driver cache trim's thread did not start"),
        }
    });
}

/// From pipeline creation (`crate::pipeline` blobs): a pipeline was made.
/// Wakes the thread once per burst.
pub(crate) fn pipeline_made() {
    if !ON.load(Relaxed) {
        return;
    }
    LAST_MADE.store(crate::host::now_ms().max(1), Relaxed);
    if !NOTIFIED.swap(true, Relaxed)
        && let Some(thread) = THREAD.get()
    {
        thread.unpark();
    }
}

fn run() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE,
    };
    // SAFETY: the pseudo handle of this thread.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE) };
    let mut last_pass = crate::host::now_ms();
    let mut total = 0u64;
    let mut pages = Vec::new();
    loop {
        let made = LAST_MADE.load(Relaxed);
        let made_since = (made > last_pass).then_some(made);
        if made_since.is_none() {
            // Re-armed only with no burst waiting: during one, the timeout
            // below looks again, so a burst wakes the thread once.
            NOTIFIED.store(false, Relaxed);
        }
        let now = crate::host::now_ms();
        if let Some(wait) = wait_ms(now, last_pass, made_since) {
            std::thread::park_timeout(std::time::Duration::from_millis(wait));
            continue;
        }
        let began = std::time::Instant::now();
        let views = views();
        let mapped: usize = views.iter().map(|v| v.1).sum();
        let trimmed = trim(&views, &mut pages);
        total += trimmed;
        last_pass = crate::host::now_ms();
        tracing::debug!(
            views = views.len(),
            mapped_mb = mapped >> 20,
            trimmed_mb = trimmed >> 20,
            total_trimmed_mb = total >> 20,
            ms = began.elapsed().as_millis() as u64,
            burst = made_since.is_some(),
            "memory: driver shader cache trimmed from the working set"
        );
    }
}

/// The committed, accessible regions of mapped views of the driver's
/// cache files: (base, size).
fn views() -> Vec<(usize, usize)> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut found = Vec::new();
    let mut name = vec![0u16; 1024];
    // The last allocation's base and whether its file is the driver's: a
    // view is one allocation, of one or more regions.
    let mut last: Option<(usize, bool)> = None;
    let mut at = 0usize;
    loop {
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a query of our own address space into a local of the size given.
        let got = unsafe {
            VirtualQuery(
                at as *const _,
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if got == 0 || info.RegionSize == 0 {
            break;
        }
        let base = info.BaseAddress as usize;
        if info.Type == MEM_MAPPED
            && info.State == MEM_COMMIT
            && info.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0
        {
            let allocation = info.AllocationBase as usize;
            let ours = match last {
                Some((b, ours)) if b == allocation => ours,
                _ => {
                    // SAFETY: the buffer holds `name.len()` characters.
                    let n = unsafe {
                        K32GetMappedFileNameW(
                            GetCurrentProcess(),
                            allocation as *const _,
                            name.as_mut_ptr(),
                            name.len() as u32,
                        )
                    } as usize;
                    let ours = n > 0 && is_driver_cache(&name[..n.min(name.len())]);
                    last = Some((allocation, ours));
                    ours
                }
            };
            if ours {
                found.push((base, info.RegionSize));
            }
        }
        match base.checked_add(info.RegionSize) {
            Some(next) if next > at => at = next,
            _ => break,
        }
    }
    found
}

/// Drops `views`' resident pages from the working set, [`PIECE`] at a
/// time; the bytes that left it.
fn trim(
    views: &[(usize, usize)],
    pages: &mut Vec<windows_sys::Win32::System::ProcessStatus::PSAPI_WORKING_SET_EX_INFORMATION>,
) -> u64 {
    use windows_sys::Win32::System::Memory::VirtualUnlock;
    let mut trimmed = 0u64;
    for &(base, size) in views {
        let mut at = base;
        let end = base + size;
        while at < end {
            let len = (end - at).min(PIECE);
            let before = resident(at, len, pages);
            if before > 0 {
                // SAFETY: a range of committed pages of our address space;
                // on pages that are not locked the call only removes them
                // from the working set (and fails with ERROR_NOT_LOCKED).
                unsafe { VirtualUnlock(at as *const _, len) };
                let after = resident(at, len, pages);
                trimmed += (before.saturating_sub(after) * PAGE) as u64;
                std::thread::sleep(std::time::Duration::from_millis(PIECE_SLEEP_MS));
            }
            at += len;
        }
    }
    trimmed
}

/// How many of the pages of `[at, at + len)` are in the working set (0 if
/// it cannot be asked).
fn resident(
    at: usize,
    len: usize,
    pages: &mut Vec<windows_sys::Win32::System::ProcessStatus::PSAPI_WORKING_SET_EX_INFORMATION>,
) -> usize {
    use windows_sys::Win32::System::ProcessStatus::{
        K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let n = len.div_ceil(PAGE);
    pages.clear();
    pages.extend((0..n).map(|k| PSAPI_WORKING_SET_EX_INFORMATION {
        VirtualAddress: (at + k * PAGE) as *mut _,
        ..Default::default()
    }));
    let bytes = (n * size_of::<PSAPI_WORKING_SET_EX_INFORMATION>()) as u32;
    // SAFETY: `pages` holds `n` entries, `bytes` long, each naming an address to ask.
    if unsafe { K32QueryWorkingSetEx(GetCurrentProcess(), pages.as_mut_ptr().cast(), bytes) } == 0 {
        return 0;
    }
    // SAFETY: `Flags` is the whole of the union; bit 0 is `Valid`.
    pages
        .iter()
        .filter(|p| unsafe { p.VirtualAttributes.Flags } & 1 != 0)
        .count()
}

/// The mapped bytes of the driver's cache at or above which it counts as mapped already: its
/// shader cache file is that large or more once the driver has mapped it.
const MAPPED_CACHE: usize = 1 << 30;

/// Whether to map the driver's cache at the end of the loading ([`warm_after_phases`]), for
/// `CLANCY_DRIVER_CACHE_WARM`'s value (`asked`), the card and Wine: `1` (also `on`, `true`,
/// `yes`) on, `0` (also `off`, `false`, `no`) off; unset or anything else, on for an NVIDIA
/// card on Windows.
fn decide_warm(asked: Option<&str>, nvidia: bool, wine: bool) -> bool {
    match asked.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "on" | "true" | "yes") => true,
        Some("0" | "off" | "false" | "no") => false,
        _ => nvidia && !wine,
    }
}

/// From the end of the title's render phases (`crate::pipeline::wait_until_all_made`), once a
/// run: NVIDIA's driver maps its shader cache file into the process at its first compilation.
/// With every pipeline of the loading taken from our cache on disk nothing is compiled there,
/// and the first new pipeline in the world would pay the mapping (seconds, on a cache of some
/// GB). If none of the cache is mapped yet, a thread of ours has the driver compile a small
/// compute pipeline, never used, whose code differs at each start so that it is never in the
/// cache: the mapping is paid on the loading screen. Nothing waits for the thread. With the
/// trim on (`CLANCY_DRIVER_CACHE_TRIM`) a walk follows, which takes the pages out of our
/// working set again.
pub(crate) fn warm_after_phases() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let Some(host) = crate::host::host_if_initialized() else { return };
        let asked = std::env::var("CLANCY_DRIVER_CACHE_WARM").ok();
        let on = decide_warm(asked.as_deref(), host.is_nvidia(), crate::host::on_wine());
        tracing::info!(
            on,
            "pipelines: the driver's shader cache is mapped at the end of the loading (CLANCY_DRIVER_CACHE_WARM)"
        );
        if !on {
            return;
        }
        let spawned = std::thread::Builder::new().name("clancy driver cache warm".into()).spawn(|| {
            let began = std::time::Instant::now();
            let before: usize = views().iter().map(|v| v.1).sum();
            if before >= MAPPED_CACHE {
                tracing::info!(mapped_mb = before >> 20, "pipelines: the driver's shader cache was mapped already");
                return;
            }
            let made = compile_probe();
            let after: usize = views().iter().map(|v| v.1).sum();
            tracing::info!(
                made = made.is_ok(),
                error = made.err().map(|e| e.to_string()),
                mapped_mb_before = before >> 20,
                mapped_mb = after >> 20,
                ms = began.elapsed().as_millis() as u64,
                "pipelines: the driver's shader cache mapped by a pipeline of ours"
            );
            pipeline_made();
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "pipelines: the driver cache's warming thread did not start");
        }
    });
}

/// The source of [`compile_probe`]'s shader: it writes `literal` to its buffer, so the
/// compiler keeps it and each start's code is its own.
fn probe_source(literal: u32) -> String {
    format!("RWByteAddressBuffer u : register(u0); [numthreads(1, 1, 1)] void main() {{ u.Store(0, {literal}u); }}")
}

/// Makes and drops a compute pipeline whose code is new at each start (the milliseconds of the
/// clock).
fn compile_probe() -> windows::core::Result<()> {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_COMPUTE_PIPELINE_STATE_DESC, D3D12_ROOT_PARAMETER_TYPE_UAV, D3D12_SHADER_BYTECODE, ID3D12PipelineState,
    };
    use windows::core::s;
    let device = &crate::host::host_if_initialized().ok_or_else(windows::core::Error::empty)?.device;
    let literal = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u32;
    let code = crate::host::compile(&probe_source(literal), s!("main"), s!("cs_5_1"))?;
    let params = [crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)];
    let root = crate::host::root_signature_from_params(device, &params)?;
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        // SAFETY: a borrowed pointer the description never releases; `root` outlives the call.
        pRootSignature: unsafe { std::mem::transmute_copy(&root) },
        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
        ..Default::default()
    };
    // SAFETY: the description points at live data.
    unsafe { device.CreateComputePipelineState::<ID3D12PipelineState>(&desc) }.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warming_is_on_for_nvidia_on_windows_unless_asked() {
        assert!(decide_warm(None, true, false));
        assert!(!decide_warm(None, true, true));
        assert!(!decide_warm(None, false, false));
        assert!(!decide_warm(Some("auto"), false, false));
        assert!(decide_warm(Some(" ON "), false, true));
        assert!(!decide_warm(Some("0"), true, false));
        assert!(!decide_warm(Some("no"), true, false));
    }

    #[test]
    fn the_probe_compiles_and_differs_per_start() {
        use windows::core::s;
        assert_ne!(probe_source(1), probe_source(2));
        let a = crate::host::compile(&probe_source(1), s!("main"), s!("cs_5_1")).unwrap();
        let b = crate::host::compile(&probe_source(2), s!("main"), s!("cs_5_1")).unwrap();
        assert_ne!(a, b, "the literal is kept in the code");
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn decide_by_switch_card_wine_and_memory() {
        // Asked: as asked, whatever the PC.
        for on in ["1", "on", " TRUE ", "yes"] {
            assert_eq!(
                decide(Some(on), false, true, Some(64)),
                (true, Why::AskedOn)
            );
        }
        for off in ["0", "off", "False", "no"] {
            assert_eq!(
                decide(Some(off), true, false, Some(15)),
                (false, Why::AskedOff)
            );
        }
        // Auto (unset, empty, `auto`, anything else).
        for auto in [None, Some(""), Some("auto"), Some("maybe")] {
            assert_eq!(
                decide(auto, true, false, Some(15)),
                (true, Why::SmallNvidiaPc)
            );
            assert_eq!(
                decide(auto, true, false, Some(24)),
                (true, Why::SmallNvidiaPc)
            );
            assert_eq!(decide(auto, true, false, Some(31)), (false, Why::LargePc));
            assert_eq!(decide(auto, true, false, None), (false, Why::Unknown));
            assert_eq!(
                decide(auto, false, false, Some(15)),
                (false, Why::NotNvidia)
            );
            assert_eq!(decide(auto, true, true, Some(15)), (false, Why::Wine));
        }
    }

    #[test]
    fn driver_cache_paths() {
        for yes in [
            r"\Device\HarddiskVolume3\Users\me\AppData\Local\NVIDIA\DXCache\8a1b_0.nvph",
            r"\Device\HarddiskVolume3\Users\me\AppData\Local\NVIDIA\DXCache\8a1b_0.toc",
            r"\device\harddiskvolume1\users\a b\appdata\local\nvidia\dxcache\x.bin",
            r"C:/Users/me/AppData/Local/NVIDIA/DXCache/x.nvph",
            r"\Device\HarddiskVolume2\ProgramData\NVIDIA Corporation\NV_Cache\x.bin",
        ] {
            assert!(is_driver_cache(&wide(yes)), "{yes}");
        }
        for no in [
            "",
            r"\Device\HarddiskVolume3\Users\me\AppData\Local\NVIDIA\DXCache",
            r"\Device\HarddiskVolume3\Users\me\AppData\Local\NVIDIA\GLCache\x.bin",
            r"\Device\HarddiskVolume3\Users\me\AppData\Local\AMD\DxCache\x.bin",
            r"\Device\HarddiskVolume3\Windows\System32\nvidia\nvgpucomp64.dll",
            r"\Device\HarddiskVolume3\Games\NVIDIADXCache\x.nvph",
        ] {
            assert!(!is_driver_cache(&wide(no)), "{no}");
        }
        // A name that is not valid UTF-16 is not matched by its bad unit.
        let mut odd = wide(r"\Device\X\NVIDIA\DXCache\");
        odd.insert(3, 0xd800);
        assert!(is_driver_cache(&odd));
    }

    #[test]
    fn walks_every_minute_and_after_quiet_bursts() {
        // Nothing made: once a minute.
        assert_eq!(wait_ms(1_000, 0, None), Some(PERIOD_MS - 1_000));
        assert_eq!(wait_ms(PERIOD_MS, 0, None), None);
        // A burst: 150 ms after its last pipeline...
        assert_eq!(wait_ms(20_000, 0, Some(20_000)), Some(QUIET_MS));
        assert_eq!(wait_ms(20_150, 0, Some(20_000)), None);
        // ...but not within 5 s of the last walk.
        assert_eq!(wait_ms(10_100, 10_000, Some(10_050)), Some(GAP_MS - 100));
        assert_eq!(wait_ms(15_000, 10_000, Some(10_050)), None);
        // A burst that never goes quiet still has its minute.
        assert_eq!(wait_ms(PERIOD_MS - 10, 0, Some(PERIOD_MS - 20)), Some(10));
    }

    /// A real view: a file mapped from a folder named like the driver's is
    /// found and trimmed, and nothing else is.
    #[test]
    fn finds_and_trims_a_mapped_cache_file() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
            PAGE_READONLY, UnmapViewOfFile,
        };
        let dir = std::env::temp_dir()
            .join(format!("clancy-drivercache-{}", std::process::id()))
            .join("NVIDIA")
            .join("DXCache");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.nvph");
        let len = 3 * PIECE / 2;
        std::fs::write(&path, vec![7u8; len]).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        // SAFETY: plain calls on a file we own; the view is read and unmapped here.
        unsafe {
            let mapping = CreateFileMappingW(
                file.as_raw_handle() as _,
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            );
            assert!(!mapping.is_null());
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
            assert!(!view.Value.is_null());
            let at = view.Value as usize;
            let mut sum = 0u64;
            for k in (0..len).step_by(PAGE) {
                sum += u64::from(std::ptr::read_volatile((at + k) as *const u8));
            }
            assert_eq!(sum, 7 * (len / PAGE) as u64);
            let found = views();
            let mine: Vec<_> = found
                .iter()
                .filter(|v| v.0 >= at && v.0 < at + len)
                .collect();
            assert!(!mine.is_empty(), "{found:x?}");
            let mine: Vec<_> = mine.into_iter().copied().collect();
            let mut pages = Vec::new();
            assert!(resident(at, len, &mut pages) > 0);
            let trimmed = trim(&mine, &mut pages);
            assert!(trimmed > 0);
            assert_eq!(resident(at, len, &mut pages), 0);
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
            windows_sys::Win32::Foundation::CloseHandle(mapping);
        }
        drop(file);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap().parent().unwrap());
    }
}
