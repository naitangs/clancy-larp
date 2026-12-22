//! Compiled host pipelines kept on disk, one cached blob each.
//!
//! Each host pipeline's own cache, `GetCachedBlob`, is kept in a file of
//! its own, named by a hash of all that its host description holds
//! ([`name`]: kind, root signature, the translated shaders' code, which
//! changes when a translation does, and the graphics state), and handed
//! back at creation as `D3D12_CACHED_PIPELINE_STATE`. A pipeline is
//! written once, when it is made, and nothing written is written again.
//!
//! The host's pipeline library, which this replaced, is written whole at
//! every save: 5.35 GB with the pipelines of earlier translations in it,
//! over 79 s under Proton, and a run that ended before a save did lost all
//! it had compiled (two runs compiled the same 2,500 one after
//! the other).
//!
//! - An entry's name is split into its first two hex digits and the rest.
//!   Native Windows uses a directory for the adapter, driver and PIX mode,
//!   or keeps blobs in process if that identity is unavailable.
//!   Each file has a header of ours (a tag, the blob's length and a hash
//!   of it), then the host's blob. A file that is short, of another tag or
//!   whose hash does not match is counted as damaged and taken as absent.
//! - Entries are written once, by one writer thread below normal priority
//!   fed by a channel, to a temporary name and renamed when complete: a
//!   file under an entry's name is always whole. The one lock shared with
//!   creation is the map of blobs still queued, held for a lookup, an
//!   insert or a removal and never over a disk call. What the queue holds
//!   when the process is killed is lost and compiled again by the next run.
//! - The host refuses a blob of another adapter, driver or vkd3d-proton
//!   build (`D3D12_ERROR_ADAPTER_NOT_FOUND`, `D3D12_ERROR_DRIVER_VERSION_MISMATCH`,
//!   also for a blob it finds damaged) or of another description
//!   (`E_INVALIDARG`): vkd3d-proton's `d3d12_cached_pipeline_state_validate`.
//!   The pipeline is then created without it, the code counted, and the
//!   entry replaced.
//!   Under vkd3d-proton each such host has a folder of its own
//!   ([`vkd3d_host`]), so only a blob it finds damaged is refused there.
//! - Under vkd3d-proton a pipeline made without a library has a
//!   `VkPipelineCache` of its own, and its blob holds that cache's data and
//!   the pipeline's SPIR-V, while vkd3d-proton keeps no cache of its own
//!   ([`prepare_host`]); with its own cache a blob holds no driver data.
//! - The list of the title's creations (`created`) is appended to by the
//!   writer (at most every 20 s, from the sweep), and at the end.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;

#[cfg(test)]
#[path = "blobs/hardware_test.rs"]
mod hardware_test;
#[cfg(test)]
#[path = "blobs/tests.rs"]
mod tests;

/// The cache's folder for pipelines: driver blob directories under it, the
/// lists of the title's creations (`super::created`) beside them.
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Keeps compiled pipelines and the lists of the title's creations in
/// `dir` from now on.
pub fn use_pipeline_cache(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// The folder they are kept in, if any.
pub(crate) fn dir() -> Option<&'static PathBuf> {
    DIR.get()
}

/// The persistent properties of the device used to create native blobs.
#[derive(Clone, Copy)]
pub(crate) struct WindowsIdentity {
    pub(crate) adapter: [u8; 32],
    pub(crate) driver: u64,
    pub(crate) pix: bool,
}

static WINDOWS_IDENTITY: OnceLock<Option<WindowsIdentity>> = OnceLock::new();

/// Called once the native device and its capture mode have been selected.
pub(crate) fn set_windows_identity(identity: Option<WindowsIdentity>) {
    let _ = WINDOWS_IDENTITY.set(identity);
}

enum Scope<'a> {
    NativeWindows(Option<WindowsIdentity>),
    Wine { pix: bool, vkd3d: Option<&'a str> },
}

type Pending = Mutex<HashMap<String, Arc<[u8]>>>;

struct Store {
    entries: Option<PathBuf>,
    /// Entries awaiting the writer, or retained for this process when the
    /// native device's identity could not be established.
    pending: Arc<Pending>,
    /// What `pending` retains for this process, with no `entries`
    /// ([`retain`]): untouched while there is a writer. Always locked after
    /// `pending`.
    retained: Mutex<Retained>,
    /// The most bytes `retained` holds ([`retain`]): [`retained_cap_now`]
    /// for the run's store, given outright by tests so that none of them
    /// depends on `CLANCY_PIPELINE_BLOBS_MEMORY_MB` in the environment.
    retained_cap: u64,
    /// With `CLANCY_PIPELINE_PACK`: the scope's entries in two append-only
    /// files (`blobs.data`, `blobs.index`) beside the files of one entry each,
    /// which are still read ([`read`]); new entries go to the pack ([`keep`]).
    pack: Option<clancy_pipeline::PackfileStore>,
}

/// `CLANCY_PIPELINE_PACK` (off; `1` turns it on): the pipelines' blobs kept
/// in two files of a pack per scope ([`Store::pack`]), instead of one file
/// each (some 77,000 files in a scope after long play). An entry in a file of
/// its own is still read when the pack lacks it, and with the switch off the
/// pack is not read: a pipeline whose blob is in the pack alone is then made
/// anew and written to a file of its own. Read once.
fn pack_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = clancy_core::switch::on("CLANCY_PIPELINE_PACK");
        if on {
            tracing::info!("pipeline blobs: new entries kept in a pack of two files per scope (CLANCY_PIPELINE_PACK)");
        }
        on
    })
}

/// The pack's name in a scope's folder (`blobs.data`, `blobs.index`, `blobs.lock`).
const PACK_NAME: &str = "blobs";

/// The key of the entry named `name` in a pack.
fn pack_key(name: &str) -> [u8; 32] {
    *blake3::hash(name.as_bytes()).as_bytes()
}

/// What ties a pack to its scope: a hash of the folder's own name (adapter,
/// driver and mode, or the host under Wine).
fn pack_scope(dir: &Path) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"clancy-pipeline-blobs-pack-v1\0");
    if let Some(leaf) = dir.file_name() {
        h.update(leaf.as_encoded_bytes());
    }
    *h.finalize().as_bytes()
}

/// Opens the pack in the scope's folder `dir`; `None` (and the files of one
/// entry each, as without the switch) if it cannot be. Its writer runs
/// below normal priority, as the files' writer does.
fn open_pack(dir: &Path) -> Option<clancy_pipeline::PackfileStore> {
    let below_normal = clancy_pipeline::WriterHook(Arc::new(|| {
        thread_local!(static SET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
        if !SET.replace(true) {
            // SAFETY: a plain call on the writer's own thread.
            unsafe {
                use windows::Win32::System::Threading::*;
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
        }
    }));
    let options = clancy_pipeline::PackfileOptions {
        writer_thread_name: Some("clancy-pipeline-pack".to_owned()),
        before_batch: Some(below_normal),
        ..clancy_pipeline::PackfileOptions::default()
    };
    match clancy_pipeline::PackfileStore::open_with_options(dir, PACK_NAME, pack_scope(dir), options) {
        Ok(pack) => {
            let st = pack.open_stats();
            tracing::info!(
                entries = st.live_entries,
                data_mb = st.data_bytes >> 20,
                rebuilt = st.rebuilt_index,
                merged_shards = st.merged_shards,
                read_only = pack.is_read_only(),
                "pipeline blobs: the pack opened (CLANCY_PIPELINE_PACK)"
            );
            Some(pack)
        }
        Err(error) => {
            tracing::warn!(%error, folder = %dir.display(), "pipeline blobs: the pack did not open, entries kept a file each");
            None
        }
    }
}

/// The blobs retained in process with no folder for them ([`retain`]):
/// their names oldest first with their sizes, and the sum of those.
#[derive(Default)]
struct Retained {
    order: VecDeque<(String, usize)>,
    bytes: u64,
}

/// What [`retain`] holds at most when `CLANCY_PIPELINE_BLOBS_MEMORY_MB` is not set.
const RETAINED_MB_DEFAULT: u64 = 1024;
/// The same with the low-RAM mode on (`crate::lowram`): on a PC with 16 GB
/// the gigabyte is committed memory a long session runs short of, and a
/// blob dropped is only made again if it is asked for.
const RETAINED_MB_LOW_RAM: u64 = 256;

/// What the blobs retained in process may take, in bytes
/// (`CLANCY_PIPELINE_BLOBS_MEMORY_MB`; if unset or not a number,
/// [`RETAINED_MB_DEFAULT`], or [`RETAINED_MB_LOW_RAM`] with the low-RAM
/// mode on; 0 retains none). Unbounded, a run of 94,000 pipelines kept
/// 4.9 GB of blobs it would mostly never read again.
fn retained_cap(value: Option<&str>, low_ram: bool) -> u64 {
    let default = if low_ram { RETAINED_MB_LOW_RAM } else { RETAINED_MB_DEFAULT };
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default)
        .saturating_mul(1 << 20)
}

fn retained_cap_now() -> u64 {
    static CAP: OnceLock<u64> = OnceLock::new();
    *CAP.get_or_init(|| {
        retained_cap(std::env::var("CLANCY_PIPELINE_BLOBS_MEMORY_MB").ok().as_deref(), crate::lowram::on())
    })
}

/// Retains `blob` under `name` in `map` for this process, the oldest
/// evicted first to keep at most `cap` bytes of blobs; one already under
/// `name` (a refused blob replaced) leaves first, so each name is counted
/// once. A blob larger than `cap` is not retained (and with `cap` 0 none
/// is): it is made again when asked for.
fn retain(map: &mut HashMap<String, Arc<[u8]>>, retained: &mut Retained, name: &str, blob: Arc<[u8]>, cap: u64) {
    if map.remove(name).is_some()
        && let Some(at) = retained.order.iter().position(|(n, _)| n == name)
        && let Some((_, len)) = retained.order.remove(at)
    {
        retained.bytes -= len as u64;
    }
    let len = blob.len();
    if cap == 0 || len as u64 > cap {
        return;
    }
    map.insert(name.to_owned(), blob);
    retained.order.push_back((name.to_owned(), len));
    retained.bytes += len as u64;
    while retained.bytes > cap {
        let Some((oldest, len)) = retained.order.pop_front() else { break };
        map.remove(&oldest);
        retained.bytes -= len as u64;
    }
}

impl Store {
    fn new(root: &Path, scope: Scope<'_>, retained_cap: u64) -> Self {
        let entries = match scope {
            Scope::NativeWindows(Some(identity)) => {
                let adapter = blake3::Hash::from_bytes(identity.adapter);
                let mode = if identity.pix { "pix" } else { "plain" };
                Some(root.join(format!("blobs-windows-v1-{adapter}-{:016x}-{mode}", identity.driver)))
            }
            Scope::NativeWindows(None) => None,
            Scope::Wine { pix: true, .. } => Some(root.join("blobs-pix")),
            Scope::Wine { pix: false, vkd3d: Some(host) } => Some(root.join(format!("blobs-{host}"))),
            Scope::Wine { pix: false, vkd3d: None } => Some(root.join("blobs")),
        };
        Self { entries, pending: Arc::default(), retained: Mutex::default(), retained_cap, pack: None }
    }

    /// [`Store::new`] with the scope's pack opened ([`open_pack`]), where it
    /// has a folder.
    fn with_pack(mut self) -> Self {
        self.pack = self.entries.as_deref().and_then(open_pack);
        self
    }

    fn on_disk(&self, name: &str) -> bool {
        if self.pending.lock().unwrap_or_else(|e| e.into_inner()).contains_key(name) {
            return true;
        }
        if self.pack.as_ref().is_some_and(|pack| pack.contains(&pack_key(name))) {
            return true;
        }
        self.entries.as_ref().is_some_and(|dir| {
            std::fs::metadata(path_of(dir, name)).is_ok_and(|m| m.is_file() && m.len() > HEADER as u64)
        })
    }
}

fn store() -> Option<&'static Store> {
    static STORE: OnceLock<Store> = OnceLock::new();
    let dir = DIR.get()?;
    if !blobs_on() {
        return None;
    }
    let native = if crate::host::on_wine() { None } else { Some(WINDOWS_IDENTITY.get()?) };
    Some(STORE.get_or_init(|| {
        let scope = match native {
            Some(identity) => Scope::NativeWindows(*identity),
            None => {
                let pix = crate::pix::capturing();
                let vkd3d = if pix { None } else { vkd3d_host() };
                Scope::Wine { pix, vkd3d }
            }
        };
        let store = Store::new(dir, scope, retained_cap_now());
        let store = if pack_on() { store.with_pack() } else { store };
        if let Some(entries) = &store.entries {
            tracing::debug!(folder = %entries.display(), "pipeline blobs: scoped entries");
        } else {
            tracing::warn!("pipeline blobs: the native adapter or driver identity is unavailable, blobs are kept in this process");
        }
        store
    }))
}

/// Whether compiled pipelines are kept on disk and loaded from there
/// (`CLANCY_PIPELINE_BLOBS=0` turns that off). Off, every pipeline is made
/// without a blob and none is kept, while the lists of the title's
/// creations are still read and written. Under Wine with Mesa RADV on
/// RDNA2, pipelines made from their blobs drew corrupted geometry and hung
/// the GPU where the same pipelines made anew did not (#732).
fn blobs_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = blobs_switch(std::env::var("CLANCY_PIPELINE_BLOBS").ok().as_deref());
        if !on {
            tracing::info!("pipeline blobs: off (CLANCY_PIPELINE_BLOBS=0), every pipeline is made anew");
        }
        on
    })
}

/// `CLANCY_PIPELINE_BLOBS`: `0` or `off` turns the blobs off; unset or any
/// other value keeps them.
fn blobs_switch(value: Option<&str>) -> bool {
    !value.map(str::trim).is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("off"))
}

/// Under vkd3d-proton, what it takes a cached blob by, as 16 hex digits:
/// a hash of the blob header's version, vendor and device, its build, its
/// shader interface key and the driver's cache UUID
/// (`struct vkd3d_pipeline_blob`, `d3d12_cached_pipeline_state_validate`:
/// a blob that differs in one of them is refused), read from the blob of
/// a pipeline of our own (`crate::indirect::own_pipeline`). `None` on
/// Windows, where a blob's layout is the driver's own, and if that
/// pipeline or its blob is not to be had.
///
/// The entries of each such host are in a folder of their own, so a run
/// of one neither is refused the other's nor writes its own over them:
/// the interface key differs by `VKD3D_CONFIG` (`fault`,
/// `descriptor_qa_checks`) and by the extensions left to vkd3d-proton
/// (`VKD3D_DISABLE_EXTENSIONS`), the UUID by driver version. In one folder,
/// 818 compute pipelines of one run were refused the blobs an earlier run
/// of another interface key had written under their names, and compiled
/// for 5 s each at the load.
/// The bytes at `at`, `len` of them; none for a null pointer, a length of
/// 0, or one over `isize::MAX` (more than a slice can hold). The blob's
/// pointer and size come from the driver unchecked: a null pointer with a
/// nonzero size made a slice that is undefined behaviour and faults where
/// it is read.
///
/// # Safety
/// Where those checks pass, `at` points at `len` initialized bytes that
/// stay readable and unmoved for `'a`.
unsafe fn checked_bytes<'a>(at: *const u8, len: usize) -> &'a [u8] {
    if at.is_null() || len == 0 || len > isize::MAX as usize {
        return &[];
    }
    // SAFETY: as the caller guarantees, the checks above passed.
    unsafe { std::slice::from_raw_parts(at, len) }
}

/// A blob's bytes while it is borrowed ([`checked_bytes`]): empty, which
/// callers take as no blob, when its pointer or size cannot be a slice.
fn blob_bytes(blob: &windows::Win32::Graphics::Direct3D::ID3DBlob) -> &[u8] {
    // SAFETY: a live blob keeps its buffer readable and in place while it is
    // alive (what `ID3DBlob` promises); the borrow ties the bytes to it.
    unsafe { checked_bytes(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) }
}

fn vkd3d_host() -> Option<&'static str> {
    static HOST: OnceLock<Option<String>> = OnceLock::new();
    HOST.get_or_init(|| {
        if !crate::host::on_wine() {
            return None;
        }
        let Some(pso) = crate::indirect::own_pipeline() else {
            tracing::warn!("pipeline blobs: no pipeline of ours to read the host from, the entries are in `blobs`");
            return None;
        };
        // SAFETY: a live pipeline; the header is copied out before the blob is let go.
        let header = unsafe { pso.GetCachedBlob() }.ok().and_then(|blob| {
            let bytes = blob_bytes(&blob);
            // Version, vendor, device (12 bytes), a checksum of the
            // contents (4), then build, interface key and UUID (32).
            (bytes.len() >= 48).then(|| [&bytes[..12], &bytes[16..48]].concat())
        });
        let Some(header) = header else {
            tracing::warn!("pipeline blobs: no cached blob of our own pipeline to read the host from, the entries are in `blobs`");
            return None;
        };
        // FNV-1a, 64 bits.
        let hash = header.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        let word = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap_or_default());
        let host = format!("{hash:016x}");
        tracing::info!(
            folder = %format!("blobs-{host}"),
            build = %format!("{:x}", word(12)),
            interface_key = %format!("{:x}", word(20)),
            cache_uuid = %header[28..44].iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "pipeline blobs: this host's entries (vkd3d-proton's build, its shader interface key and the driver's cache UUID)"
        );
        Some(host)
    })
    .as_deref()
}

/// Appends the title's creations the list on disk lacks
/// (`super::created::save`), and says so.
pub(crate) fn save_created() {
    match super::created::save() {
        Some(Ok((new, listed))) if new > 0 => {
            tracing::debug!(new, listed, "pipeline creations: listed for the next start")
        }
        Some(Err(e)) => tracing::warn!(error = %e, "pipeline creations: the list for the next start is not saved"),
        _ => {}
    }
    match super::manifest::flush() {
        Some(Ok(entries)) => tracing::debug!(entries, "pipeline warm manifest: saved for the next start"),
        Some(Err(e)) => tracing::warn!(error = %e, "pipeline warm manifest: not saved"),
        None => {}
    }
}

/// The option of vkd3d-proton's `VKD3D_CONFIG` that has it keep compiled
/// pipelines in the application's library.
const APP_CACHE: &str = "pipeline_library_app_cache";

/// Called before the host device is made: under Wine (vkd3d-proton), with
/// pipelines kept on disk, asks vkd3d-proton to keep no cache of its own,
/// so that a pipeline's cached blob holds what it is made from.
///
/// vkd3d-proton keeps a shader cache of its own (`vkd3d-proton.cache` in
/// the working folder) and then gives the application a library of names
/// only: it enforces `global_pipeline_cache` (`device_workarounds.c`,
/// "shader_cache is used, global_pipeline_cache is enforced"), with which
/// `CreatePipelineLibrary` stores neither the SPIR-V nor the driver's
/// compiled pipeline (`d3d12_device_CreatePipelineLibrary`). Its own cache
/// on an NVIDIA card holds shader module identifiers only (2,407 entries of
/// 200 bytes in one), which answer only while the driver's cache
/// still has the pipeline; else the DXIL is converted and compiled again.
/// Measured offline under Proton on the RTX 5090 with the driver's cache
/// off, 11 compute pipelines, made by one process and loaded by the next:
/// as before, a library of 1,816 bytes and every load as slow as a compile
/// (1.7-2.6 s for the 300 KB programs); with this option, 4.2 MB and each
/// load 1-23 ms. A pipeline made without a library then has a
/// `VkPipelineCache` of its own, and its cached blob holds that cache's
/// data and the pipeline's SPIR-V (`vkd3d_serialize_pipeline_state`).
/// vkd3d-proton reads `VKD3D_CONFIG` once, when the first
/// device is made, from this process's environment.
pub(crate) fn prepare_host() {
    if DIR.get().is_none() || !crate::host::on_wine() {
        return;
    }
    let config = std::env::var("VKD3D_CONFIG").unwrap_or_default();
    if config.split([',', ';']).any(|o| o.trim() == APP_CACHE) {
        return;
    }
    let config = if config.trim().is_empty() { APP_CACHE.to_owned() } else { format!("{config},{APP_CACHE}") };
    // SAFETY: on Windows the standard library sets the variable under its
    // own lock with SetEnvironmentVariableW, which is safe to call while
    // other threads run; nothing holds a pointer into the environment.
    unsafe { std::env::set_var("VKD3D_CONFIG", &config) };
    tracing::info!(
        config,
        "vkd3d-proton: keeps compiled pipelines in their cached blobs, not in a cache of its own"
    );
}

/// Host pipelines made, and created from their blobs, since the start.
pub(crate) static MADE: AtomicU64 = AtomicU64::new(0);
pub(crate) static LOADED: AtomicU64 = AtomicU64::new(0);

/// The pipeline creations running now: thread, what (load, make), the
/// pipeline, since when (`crate::host::now_us`), and the title pipeline key
/// it is made for (`Pending::key`; empty for a pipeline of ours).
static CALLS: Mutex<Vec<(u32, &'static str, String, u64, String)>> = Mutex::new(Vec::new());

thread_local! {
    /// The pipeline this thread is making (its shaders), for [`CALLS`] and compiler-guard logs.
    static LABEL: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// The title pipeline key (`Pending::key`) this thread is making.
    static PIPELINE_KEY: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// This thread is inside a driver creation call ([`call`]).
    static IN_CALL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Where the driver faulted inside this thread's creation call ([`driver_fault_seen`]); 0: it
    /// did not.
    static FAULTED_AT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Forgets the title pipeline key [`pipeline_key`] noted when dropped: a creation of ours made
/// later on the same thread is not taken for the title's pipeline (`Pending::make_unguarded`).
pub(crate) struct KeyNoted;

impl Drop for KeyNoted {
    fn drop(&mut self) {
        let _ = PIPELINE_KEY.try_with(|k| k.borrow_mut().clear());
    }
}

/// [`pipeline_key`], until what this returns is dropped.
pub(crate) fn pipeline_key_while(key: &str) -> KeyNoted {
    pipeline_key(key);
    KeyNoted
}

/// Names the pipeline this thread makes next: its shaders.
pub(crate) fn label(text: String) {
    LABEL.with(|l| *l.borrow_mut() = text);
}

/// Records the title pipeline key (`Pending::key`) this thread is making next.
pub(crate) fn pipeline_key(key: &str) {
    PIPELINE_KEY.with(|k| {
        let mut slot = k.borrow_mut();
        slot.clear();
        slot.push_str(key);
    });
}

/// The pipeline this thread is making ([`label`]).
fn label_now() -> String {
    LABEL.with(|l| l.borrow().clone())
}

/// The title pipeline key this thread is making ([`pipeline_key`]).
fn pipeline_key_now() -> String {
    PIPELINE_KEY.with(|k| k.borrow().clone())
}

#[repr(C)]
#[derive(Default)]
struct SehFault {
    code: u32,
    access_kind: u32,
    address: u64,
    access_address: u64,
}

unsafe extern "C" {
    fn clancy_seh_call(
        f: unsafe extern "C" fn(*mut std::ffi::c_void),
        ctx: *mut std::ffi::c_void,
        fault: *mut SehFault,
    ) -> i32;
}

/// Whether `Create*PipelineState` calls are wrapped in an MSVC SEH guard
/// (`CLANCY_COMPILER_GUARD`: `1`/`on` enables, `0`/`off` disables; default on AMD).
fn compiler_guard_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = match std::env::var("CLANCY_COMPILER_GUARD").ok().as_deref().map(str::trim) {
            Some(v) if v.eq_ignore_ascii_case("1") || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true") => {
                true
            }
            Some(v)
                if v.eq_ignore_ascii_case("0") || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") =>
            {
                false
            }
            _ => crate::host::host().is_some_and(|h| h.is_amd()),
        };
        tracing::info!(
            on,
            "pipelines: SEH guard around host Create*PipelineState (CLANCY_COMPILER_GUARD)"
        );
        on
    })
}

enum CompileLog {
    Off,
    Stderr,
    File(Mutex<std::fs::File>),
}

/// `CLANCY_LOG_PIPELINE_COMPILE`: when `1`/`stderr` (or a file path), writes and
/// flushes the pipeline key and constituent shader hashes immediately before
/// invoking `Create*PipelineState`.
fn compile_log() -> &'static CompileLog {
    static LOG: OnceLock<CompileLog> = OnceLock::new();
    LOG.get_or_init(|| {
        let Some(raw) = std::env::var("CLANCY_LOG_PIPELINE_COMPILE").ok() else {
            return CompileLog::Off;
        };
        let v = raw.trim();
        if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") {
            return CompileLog::Off;
        }
        if v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("stderr") {
            tracing::info!("pipelines: pre-compile hash logging to stderr (CLANCY_LOG_PIPELINE_COMPILE)");
            return CompileLog::Stderr;
        }
        match std::fs::OpenOptions::new().create(true).append(true).open(v) {
            Ok(f) => {
                tracing::info!(path = v, "pipelines: pre-compile hash logging to file (CLANCY_LOG_PIPELINE_COMPILE)");
                CompileLog::File(Mutex::new(f))
            }
            Err(e) => {
                tracing::warn!(path = v, error = %e, "pipelines: CLANCY_LOG_PIPELINE_COMPILE open failed, logging to stderr");
                CompileLog::Stderr
            }
        }
    })
}

fn flush_compile_line(line: &str) {
    use std::io::Write;
    match compile_log() {
        CompileLog::Off => {}
        CompileLog::Stderr => {
            let mut err = std::io::stderr().lock();
            let _ = writeln!(err, "{line}");
            let _ = err.flush();
        }
        CompileLog::File(file) => {
            let mut f = file.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    }
}

fn locate_fault_address(address: usize) -> String {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    let mut module: HMODULE = std::ptr::null_mut();
    // SAFETY: queries module containing `address` without changing refcount.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return format!("{address:#x}");
    }
    let mut path = [0u16; 260];
    // SAFETY: `module` is a valid loaded module; buffer length is passed.
    let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) };
    let path = String::from_utf16_lossy(&path[..len as usize]);
    let name = path.rsplit('\\').next().unwrap_or(&path);
    format!("{name}+{:#x}", address.saturating_sub(module as usize))
}

fn invoke_create<T, F>(
    name: &str,
    kind: &str,
    mode: &str,
    create: F,
) -> windows::core::Result<T>
where
    F: FnOnce() -> windows::core::Result<T>,
{
    let tid = crate::host::thread_id();
    let key = pipeline_key_now();
    let shaders = label_now();
    if !matches!(compile_log(), CompileLog::Off) {
        flush_compile_line(&format!(
            "pipeline-compile tid={tid} mode={mode} kind={kind} pipeline={key} blob={name} shaders={shaders}"
        ));
    }
    if !compiler_guard_enabled() {
        return create();
    }
    struct Ctx<T, F> {
        func: Option<F>,
        result: Option<windows::core::Result<T>>,
    }
    unsafe extern "C" fn trampoline<T, F>(raw: *mut std::ffi::c_void)
    where
        F: FnOnce() -> windows::core::Result<T>,
    {
        // SAFETY: `raw` points to a live `Ctx<F>` on `invoke_create`'s stack.
        let ctx = unsafe { &mut *raw.cast::<Ctx<T, F>>() };
        if let Some(func) = ctx.func.take() {
            ctx.result = Some(func());
        }
    }
    let mut ctx = Ctx { func: Some(create), result: None };
    let mut fault = SehFault::default();
    // SAFETY: `trampoline::<F>` runs synchronously inside `clancy_seh_call`'s `__try`
    // block with a valid pointer to `ctx`; `ctx` outlives the call.
    let ok = unsafe { clancy_seh_call(trampoline::<T, F>, (&raw mut ctx).cast(), &raw mut fault) };
    if ok != 0 {
        return ctx.result.unwrap_or_else(|| Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL)));
    }
    let at = locate_fault_address(fault.address as usize);
    let access = if fault.code == 0xC000_0005 {
        let op = match fault.access_kind {
            0 => "read",
            1 => "write",
            _ => "execute",
        };
        format!("{op} {:#x}", fault.access_address)
    } else {
        String::new()
    };
    let access_suffix = if access.is_empty() { String::new() } else { format!(" ({access})") };
    tracing::error!(
        tid,
        mode,
        kind,
        pipeline = %key,
        blob = name,
        shaders = %shaders,
        exception = %format_args!("{:#010x}", fault.code),
        at = %at,
        access = %access,
        "host pipeline: driver shader compiler fault caught by CLANCY_COMPILER_GUARD; skipping pipeline"
    );
    flush_compile_line(&format!(
        "pipeline-compile-CRASH tid={tid} mode={mode} kind={kind} pipeline={key} blob={name} shaders={shaders} code={:#010x} at={at}{access_suffix}",
        fault.code
    ));
    Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
}

/// A creation of this thread, listed in [`CALLS`] until dropped.
struct Call(u32, u64, #[allow(dead_code)] clancy_tracy::Zone);

fn call(what: &'static str, name: &str) -> Call {
    observe_driver_faults();
    let (thread, since) = (crate::host::thread_id(), crate::host::now_us());
    let label = LABEL.with(|l| l.borrow().clone());
    let zone = clancy_tracy::Zone::at(match what {
        "load" => clancy_tracy::location!("pipeline: load"),
        _ => clancy_tracy::location!("pipeline: create"),
    });
    zone.text(format_args!("{label}"));
    CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((thread, what, format!("{name} {label}"), since, pipeline_key_now()));
    let _ = FAULTED_AT.try_with(|f| f.set(0));
    let _ = IN_CALL.try_with(|c| c.set(true));
    Call(thread, since, zone)
}

impl Drop for Call {
    fn drop(&mut self) {
        let _ = IN_CALL.try_with(|c| c.set(false));
        let faulted_at = FAULTED_AT.try_with(|f| f.replace(0)).unwrap_or(0);
        let mut calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(at) = calls.iter().position(|c| (c.0, c.3) == (self.0, self.1)) else { return };
        let (thread, _, name, _, key) = calls.remove(at);
        drop(calls);
        if faulted_at != 0 {
            forget_fault_of(thread);
            let mut ended = ENDED_IN_FAULT.lock().unwrap_or_else(|e| e.into_inner());
            if ended.len() >= 16 {
                ended.remove(0);
            }
            ended.push(DriverFault { thread, key, name, at: locate_fault_address(faulted_at as usize), when: crate::host::now_us() });
        }
    }
}

/// How many pipelines the driver may compile at once (`CLANCY_COMPILE_LANES`, a number from 1;
/// unset, `0` or no number: no limit, as before): read once. Loads from a blob are not counted.
/// Not on an AMD card, whose compiler guard leaves a worker the compiler crashed under asleep
/// inside its call for good (`super::make`'s `lost`), lane and all. For the Intel Arc removals
/// while pipelines are compiled (#1343: four at once and the compiler crashed on one; #1345:
/// twelve mesh pipelines at once): with `1`, whether one at a time ends them.
fn compile_lanes() -> usize {
    static LANES: OnceLock<usize> = OnceLock::new();
    *LANES.get_or_init(|| {
        let asked = lanes_from(std::env::var("CLANCY_COMPILE_LANES").ok().as_deref());
        let amd = crate::host::host().is_some_and(|h| h.is_amd());
        let lanes = if amd { 0 } else { asked };
        if asked != 0 {
            tracing::info!(
                asked,
                lanes,
                amd,
                "pipelines: at most this many compiled by the driver at once (CLANCY_COMPILE_LANES; 0: no limit; never \
                 on AMD)"
            );
        }
        lanes
    })
}

/// `CLANCY_COMPILE_LANES`'s value: a number, 0 (no limit) when unset or not a number.
fn lanes_from(value: Option<&str>) -> usize {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

/// Compiles running now under [`compile_lanes`], and the condition a compile waits on for one.
static LANES_TAKEN: (Mutex<usize>, std::sync::Condvar) = (Mutex::new(0), std::sync::Condvar::new());

/// A lane held for one compile ([`compile_lane`]); given back when dropped.
pub(crate) struct Lane;

impl Drop for Lane {
    fn drop(&mut self) {
        let (taken, freed) = &LANES_TAKEN;
        let mut taken = taken.lock().unwrap_or_else(|e| e.into_inner());
        *taken = taken.saturating_sub(1);
        freed.notify_one();
    }
}

/// With [`compile_lanes`] set, waits for a lane and holds it; `None` with no limit.
fn compile_lane() -> Option<Lane> {
    let most = compile_lanes();
    if most == 0 {
        return None;
    }
    let (taken, freed) = &LANES_TAKEN;
    let mut taken = taken.lock().unwrap_or_else(|e| e.into_inner());
    if *taken >= most {
        let _noted = crate::stall::doing(crate::stall::Doing::PipelineWait, 0);
        while *taken >= most {
            taken = freed.wait(taken).unwrap_or_else(|e| e.into_inner());
        }
    }
    *taken += 1;
    Some(Lane)
}

/// A driver creation call the driver faulted in (an access violation of code outside ours, on
/// the thread inside the call: Intel's compiler `igc-default64.dll` in #1343), whether or not
/// the driver went on after it.
#[derive(Clone, Debug)]
pub(crate) struct DriverFault {
    /// The thread the call ran on.
    pub(crate) thread: u32,
    /// The title pipeline it made (`Pending::key`); empty for a pipeline of ours.
    pub(crate) key: String,
    /// Its blob's name and shaders, as [`removal_note`] says them.
    pub(crate) name: String,
    /// Where the fault was (module+offset).
    pub(crate) at: String,
    /// [`crate::host::now_us`] when the call ended; 0 while it runs.
    pub(crate) when: u64,
}

/// Creation calls that ended after the driver faulted in them, the last 16 ([`Call`]'s drop).
static ENDED_IN_FAULT: Mutex<Vec<DriverFault>> = Mutex::new(Vec::new());

/// The threads the driver faulted on inside a creation call that has not ended yet, and where,
/// stored by [`driver_fault_seen`] with no lock (0: a free slot).
const FAULT_SLOTS: usize = 8;
static FAULT_THREADS: [std::sync::atomic::AtomicU32; FAULT_SLOTS] =
    [const { std::sync::atomic::AtomicU32::new(0) }; FAULT_SLOTS];
static FAULT_RIPS: [AtomicU64; FAULT_SLOTS] = [const { AtomicU64::new(0) }; FAULT_SLOTS];
static FAULT_NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Where our own image is mapped, `[base, end)`: a fault there is not the driver's.
static OWN_IMAGE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The slots of `thread` freed: its faulting call has ended.
fn forget_fault_of(thread: u32) {
    for slot in &FAULT_THREADS {
        let _ = slot.compare_exchange(thread, 0, Relaxed, Relaxed);
    }
}

/// The calls the driver faulted in: those still running, and those that ended within `within_us`
/// of now (`crate::host::now_us`). For the report of a removal (`super::make::removed_while_making`):
/// the pipeline whose creation the driver's compiler faulted in is the one to leave out, not every
/// pipeline that was in the making with it.
pub(crate) fn driver_faults(within_us: u64) -> Vec<DriverFault> {
    let now = crate::host::now_us();
    let mut faults: Vec<DriverFault> = ENDED_IN_FAULT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|f| now.saturating_sub(f.when) <= within_us)
        .cloned()
        .collect();
    let running: Vec<(u32, u64)> = FAULT_THREADS
        .iter()
        .zip(&FAULT_RIPS)
        .map(|(t, r)| (t.load(Relaxed), r.load(Relaxed)))
        .filter(|&(t, _)| t != 0)
        .collect();
    if !running.is_empty() {
        let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
        for (thread, rip) in running {
            if let Some(c) = calls.iter().find(|c| c.0 == thread) {
                faults.push(DriverFault {
                    thread,
                    key: c.4.clone(),
                    name: c.2.clone(),
                    at: locate_fault_address(rip as usize),
                    when: 0,
                });
            }
        }
    }
    faults.sort_by(|a, b| (a.thread, &a.key).cmp(&(b.thread, &b.key)));
    faults.dedup_by(|a, b| a.thread == b.thread && a.key == b.key);
    faults
}

/// Installs, once, [`driver_fault_seen`] (`CLANCY_COMPILER_GUARD=0`: not). It handles nothing:
/// it notes which creation call the driver faulted in, for the report of a removal that follows.
fn observe_driver_faults() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if !super::make::guard_on() {
            return;
        }
        use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, MODULEINFO};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: our own image's handle and a query that fills `info`; the handler lives as long
        // as the process and is added last, after the handlers that may take the exception.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let mut info: MODULEINFO = std::mem::zeroed();
            if !module.is_null()
                && K32GetModuleInformation(GetCurrentProcess(), module, &mut info, std::mem::size_of::<MODULEINFO>() as u32)
                    != 0
            {
                let base = info.lpBaseOfDll as u64;
                OWN_IMAGE[0].store(base, Relaxed);
                OWN_IMAGE[1].store(base + u64::from(info.SizeOfImage), Relaxed);
            }
            AddVectoredExceptionHandler(0, Some(driver_fault_seen));
        }
    });
}

/// The handler [`observe_driver_faults`] adds: an access violation at an instruction outside our
/// image, on a thread inside a creation call ([`call`]), is noted (the thread and where, in
/// [`FAULT_THREADS`] and the thread's [`FAULTED_AT`]) and left to the handlers after it: the
/// driver's own catches its compiler's crash and removes the device (#1343: `igc-default64.dll`,
/// then DRIVER_INTERNAL_ERROR 60 ms later). No lock, no allocation.
unsafe extern "system" fn driver_fault_seen(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH;
    // SAFETY: the system passes live pointers; both are checked for null first.
    unsafe {
        if info.is_null() || (*info).ExceptionRecord.is_null() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let record = &*(*info).ExceptionRecord;
        if record.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        if !IN_CALL.try_with(std::cell::Cell::get).unwrap_or(false) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let rip = record.ExceptionAddress as u64;
        if (OWN_IMAGE[0].load(Relaxed)..OWN_IMAGE[1].load(Relaxed)).contains(&rip) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let first = FAULTED_AT
            .try_with(|f| {
                let first = f.get() == 0;
                if first {
                    f.set(rip);
                }
                first
            })
            .unwrap_or(false);
        if first {
            let slot = FAULT_NEXT.fetch_add(1, Relaxed) % FAULT_SLOTS;
            FAULT_RIPS[slot].store(rip, Relaxed);
            FAULT_THREADS[slot].store(windows_sys::Win32::System::Threading::GetCurrentThreadId(), Relaxed);
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// For the report when the host device is removed: the pipeline creations
/// running at that moment.
pub(crate) fn removal_note() -> String {
    use std::fmt::Write;
    let now = crate::host::now_us();
    let mut text = String::from("pipelines: ");
    let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    if calls.is_empty() {
        text.push_str("no creation running");
    }
    for (i, (thread, what, name, since, _)) in calls.iter().enumerate() {
        let _ = write!(
            text,
            "{}{what} of {name} running for {:.1} ms on thread {thread}",
            if i == 0 { "" } else { ", " },
            now.saturating_sub(*since) as f64 / 1000.0
        );
    }
    text
}

/// The title pipelines inside a driver creation call (a make, a load from a blob, a hydrate) now,
/// on any thread: each key (`Pending::key`) once, with its blob's name and shaders. Creations of
/// ours (no key) are not among them.
pub(crate) fn creating_pipelines() -> Vec<(String, String)> {
    let mut making: Vec<(String, String)> = CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|c| !c.4.is_empty())
        .map(|c| (c.4.clone(), c.2.clone()))
        .collect();
    making.sort();
    making.dedup_by(|a, b| a.0 == b.0);
    making
}

/// A pipeline's name on disk: the hash of what its host
/// description holds.
pub(crate) fn name(kind: &str, root: &[u8], code: &[&[u8]], state: &str) -> String {
    let mut h = blake3::Hasher::new();
    for part in [kind.as_bytes(), root].into_iter().chain(code.iter().copied()).chain([state.as_bytes()]) {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    h.finalize().to_hex()[..32].to_owned()
}

/// The entry's file for the pipeline named `name` ([`name`], 32 hex
/// digits).
fn path_of(dir: &Path, name: &str) -> PathBuf {
    let split = name.len().min(2);
    dir.join(&name[..split]).join(&name[split..])
}

/// An entry's header: [`TAG`], the blob's length (u64, little-endian) and
/// the first 16 bytes of its blake3 hash; the blob follows.
const TAG: &[u8; 8] = b"VICBLOB1";
const HEADER: usize = 8 + 8 + 16;

fn header(blob: &[u8]) -> [u8; HEADER] {
    let mut header = [0u8; HEADER];
    header[..8].copy_from_slice(TAG);
    header[8..16].copy_from_slice(&(blob.len() as u64).to_le_bytes());
    header[16..].copy_from_slice(&blake3::hash(blob).as_bytes()[..16]);
    header
}

thread_local! {
    /// This thread makes a pipeline only for its blob ([`unless_on_disk`]),
    /// and whether [`pipeline`] passed one over because it had one.
    static WARMING: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
    /// This thread is making a pipeline a title thread waited for
    /// ([`in_play`]).
    static IN_PLAY_NOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The name of the pipeline [`pipeline`] was last asked for on this
    /// thread ([`take_last_name`]).
    static LAST_NAME: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// This thread makes a pipeline from its blob on disk only ([`cached_only`]).
    static CACHE_ONLY: std::cell::Cell<Option<CacheOnly>> = const { std::cell::Cell::new(None) };
}

/// The name on disk of the pipeline [`pipeline`] was last asked for on this
/// thread, made, loaded or passed over, taken (so `None` until it is asked
/// for another): what `super::manifest` keeps against a title pipeline's key.
pub(crate) fn take_last_name() -> Option<String> {
    LAST_NAME.with(|name| name.borrow_mut().take())
}

/// The folder this run's blobs are kept in: `None` with the blobs off
/// ([`blobs_on`]), without a cache folder, or with blobs kept in process.
pub(crate) fn entries_dir() -> Option<&'static Path> {
    store()?.entries.as_deref()
}

/// Whether the blob named `name` is queued for the writer or on disk
/// ([`Store::on_disk`]): what [`unless_on_disk`] passes a pipeline over for.
pub(crate) fn on_disk(name: &str) -> bool {
    store().is_some_and(|store| store.on_disk(name))
}

/// `make`'s result and whether it was passed over: with `warming`, a
/// pipeline [`pipeline`] is asked for on this thread
/// meanwhile is not created if its entry is on disk or queued for the
/// writer ([`Store::on_disk`]); `make` then sees the creation fail, and says
/// nothing of it ([`passed_over`]). For a pipeline made at the menu for
/// its blob alone (`super::make`): at a start after the first, every one.
pub(crate) fn unless_on_disk<T>(warming: bool, make: impl FnOnce() -> T) -> (T, bool) {
    /// Leaves the thread not warming however `make` ends: one left warming
    /// by a panic would pass over the next pipeline it makes for a draw.
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            WARMING.set((false, false));
        }
    }
    WARMING.set((warming, false));
    let done = Done;
    let made = make();
    let (_, passed) = WARMING.get();
    drop(done);
    (made, passed)
}

/// The bytes of blobs a [`cached_only`] making may still read, and whether
/// the game is still idle enough for it.
#[derive(Clone, Copy)]
struct CacheOnly {
    remaining: usize,
    idle: fn() -> bool,
}

/// The most bytes [`cached_only`] reads for one blob.
const CACHE_ONLY_BLOB_MOST: usize = 16 << 20;

/// `make`'s result, where [`pipeline`] creates the pipeline only from its blob
/// on disk (in a file of its own or the pack, not one still queued), of at
/// most `limit` bytes (less what it read), and only while `idle` says so: a
/// pipeline with no blob, or one `idle` no longer allows, is passed over
/// ([`passed_over`]); one whose blob the host refuses is not made. Never
/// compiled: for the idle making of pipelines made before and released
/// (`super::make` `hydrate`).
pub(crate) fn cached_only<T>(limit: &mut usize, idle: fn() -> bool, make: impl FnOnce() -> T) -> T {
    CACHE_ONLY.set(Some(CacheOnly { remaining: *limit, idle }));
    let (made, _) = unless_on_disk(false, make);
    *limit = CACHE_ONLY.replace(None).map_or(0, |c| c.remaining);
    made
}

/// The entry named `name` on disk, of at most `most` bytes of blob, for
/// [`cached_only`]: `None` if there is none, it is larger, or it is damaged.
fn read_persisted(store: &Store, name: &str, most: usize) -> Option<Arc<[u8]>> {
    use std::io::Read;
    let dir = store.entries.as_ref()?;
    if let Some(pack) = &store.pack {
        match pack.get_persisted_bounded(&pack_key(name), most)? {
            clancy_pipeline::ReadOutcome::Hit(bytes) => return (!bytes.is_empty()).then(|| Arc::from(bytes)),
            clancy_pipeline::ReadOutcome::Corrupt => return None,
            clancy_pipeline::ReadOutcome::Miss => {}
        }
    }
    let file = std::fs::File::open(path_of(dir, name)).ok()?;
    let mut bytes = Vec::new();
    file.take((most + HEADER + 1) as u64).read_to_end(&mut bytes).ok()?;
    let whole = bytes.len() > HEADER
        && bytes.len() <= most + HEADER
        && &bytes[..8] == TAG
        && u64::from_le_bytes(bytes[8..16].try_into().unwrap_or_default()) == (bytes.len() - HEADER) as u64
        && bytes[16..HEADER] == blake3::hash(&bytes[HEADER..]).as_bytes()[..16];
    whole.then(|| Arc::from(&bytes[HEADER..]))
}

/// A creation [`cached_only`] passes over.
fn defer_cached<T>() -> windows::core::Result<T> {
    WARMING.set((false, true));
    Err(windows::core::Error::from(windows::Win32::Foundation::E_ABORT))
}

/// Whether [`pipeline`] passed over the creation it was last asked for on
/// this thread ([`unless_on_disk`]): not a failure, and not to be tried
/// another way.
pub(crate) fn passed_over() -> bool {
    WARMING.get().1
}

/// Runs `f` counting the pipelines it creates as in play: made by a title
/// thread that waited for them ([`super::make::wait_for`]).
pub(crate) fn in_play<R>(f: impl FnOnce() -> R) -> R {
    /// Puts the thread's earlier state back, also if `f` unwinds.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            IN_PLAY_NOW.with(|now| now.set(self.0));
        }
    }
    let _restore = Restore(IN_PLAY_NOW.with(|now| now.replace(true)));
    f()
}

thread_local! {
    /// This thread's last creation call into the driver since
    /// [`last_driver_call`] took it: its microseconds shifted left by two,
    /// with 1 for a load from the blob and 2 for a creation without one.
    static LAST_DRIVER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Takes this thread's last creation call into the driver ([`LAST_DRIVER`];
/// 0: none since the last take), for the pipeline being made
/// (`make::Pending::driver`).
pub(super) fn last_driver_call() -> u64 {
    LAST_DRIVER.with(|d| d.replace(0))
}

/// Counts a creation towards the in-play split when this thread is in
/// [`in_play`]: with its blob or compiled without one, and the time in the
/// driver's creation call. Notes the call for [`last_driver_call`] on every
/// thread.
fn note_in_play(from_blob: bool, driver: Duration) {
    let us = u64::try_from(driver.as_micros()).unwrap_or(u64::MAX >> 2).min(u64::MAX >> 2);
    LAST_DRIVER.with(|d| d.set((us << 2) | if from_blob { 1 } else { 2 }));
    if !IN_PLAY_NOW.with(std::cell::Cell::get) {
        return;
    }
    let counts = if from_blob {
        &COUNTS.in_play_from_blob
    } else {
        &COUNTS.in_play_compiled
    };
    counts.add(driver);
}

/// What [`read`] found for a pipeline.
enum Found {
    /// The host's blob.
    Blob(Arc<[u8]>),
    /// No entry.
    Absent,
    /// An entry that is short, of another tag or whose hash does not match.
    Damaged,
}

/// The entry named `name`: still in the writer's queue, or on disk.
fn read(store: &Store, name: &str) -> Found {
    if let Some(blob) = store.pending.lock().unwrap_or_else(|e| e.into_inner()).get(name) {
        return Found::Blob(blob.clone());
    }
    let Some(dir) = &store.entries else { return Found::Absent };
    let _zone = clancy_tracy::zone!("pipeline blob: read");
    let began = Instant::now();
    if let Some(pack) = &store.pack {
        match pack.get_checked(&pack_key(name)) {
            clancy_pipeline::ReadOutcome::Hit(bytes) => {
                COUNTS.read.add(began.elapsed());
                return if bytes.is_empty() { Found::Damaged } else { Found::Blob(Arc::from(bytes)) };
            }
            clancy_pipeline::ReadOutcome::Corrupt => {
                COUNTS.read.add(began.elapsed());
                return Found::Damaged;
            }
            // An entry in a file of its own, or none.
            clancy_pipeline::ReadOutcome::Miss => {}
        }
    }
    let bytes = std::fs::read(path_of(dir, name));
    let found = match bytes {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Found::Absent,
        Err(_) => Found::Damaged,
        Ok(bytes) => {
            let whole = bytes.len() > HEADER
                && &bytes[..8] == TAG
                && u64::from_le_bytes(bytes[8..16].try_into().unwrap_or_default()) == (bytes.len() - HEADER) as u64
                && bytes[16..HEADER] == blake3::hash(&bytes[HEADER..]).as_bytes()[..16];
            if whole { Found::Blob(Arc::from(&bytes[HEADER..])) } else { Found::Damaged }
        }
    };
    COUNTS.read.add(began.elapsed());
    found
}

/// A time measured many times: how many, the total and the longest, in
/// microseconds.
struct Timed([AtomicU64; 3]);

impl Timed {
    const fn new() -> Timed {
        Timed([const { AtomicU64::new(0) }; 3])
    }

    fn add(&self, took: Duration) {
        let us = took.as_micros() as u64;
        self.0[0].fetch_add(1, Relaxed);
        self.0[1].fetch_add(us, Relaxed);
        self.0[2].fetch_max(us, Relaxed);
    }

    fn n(&self) -> u64 {
        self.0[0].load(Relaxed)
    }

    /// "<n> in <total> ms, longest <longest> ms".
    fn text(&self) -> String {
        let ms = |i: usize| self.0[i].load(Relaxed) as f64 / 1e3;
        format!("{} in {:.1} ms, longest {:.1} ms", self.n(), ms(1), ms(2))
    }
}

/// The kinds of pipeline [`pipeline`] is given.
const KINDS: [&str; 3] = ["compute", "graphics", "mesh"];

struct Counts {
    /// Pipelines whose entry was not on disk, was damaged, or was refused
    /// by the host (and created without it).
    absent: AtomicU64,
    damaged: AtomicU64,
    /// Entries written, and their bytes (header included); writes that
    /// failed; `GetCachedBlob` calls that failed.
    written: AtomicU64,
    written_bytes: AtomicU64,
    write_failed: AtomicU64,
    blob_failed: AtomicU64,
    /// Entries in the writer's queue now, and the most at once.
    queue: AtomicU64,
    queue_peak: AtomicU64,
    write: Timed,
    get_blob: Timed,
    read: Timed,
    /// Creation by kind ([`KINDS`]): with a blob (accepted), and without.
    with_blob: [Timed; 3],
    without: [Timed; 3],
    /// Creation by a title thread that waited for it ([`in_play`]): with its
    /// blob, and compiled without one.
    in_play_from_blob: Timed,
    in_play_compiled: Timed,
    /// The bytes of the blobs pipelines were created with, by kind: what a
    /// pipeline kept alive holds on the host's side is about its blob.
    blob_bytes: [AtomicU64; 3],
}

static COUNTS: Counts = Counts {
    absent: AtomicU64::new(0),
    damaged: AtomicU64::new(0),
    written: AtomicU64::new(0),
    written_bytes: AtomicU64::new(0),
    write_failed: AtomicU64::new(0),
    blob_failed: AtomicU64::new(0),
    queue: AtomicU64::new(0),
    queue_peak: AtomicU64::new(0),
    write: Timed::new(),
    get_blob: Timed::new(),
    read: Timed::new(),
    with_blob: [const { Timed::new() }; 3],
    without: [const { Timed::new() }; 3],
    in_play_from_blob: Timed::new(),
    in_play_compiled: Timed::new(),
    blob_bytes: [const { AtomicU64::new(0) }; 3],
};

/// In-play creations of one kind (with a blob or compiled without one), with
/// the time in the driver's creation call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InPlay {
    pub(crate) n: u64,
    pub(crate) total_ms: f64,
    pub(crate) longest_ms: f64,
}

/// In-play creations from their blob and compiled without one ([`in_play`]).
pub(crate) fn in_play_counts() -> (InPlay, InPlay) {
    let one = |timed: &Timed| InPlay {
        n: timed.n(),
        total_ms: timed.0[1].load(Relaxed) as f64 / 1e3,
        longest_ms: timed.0[2].load(Relaxed) as f64 / 1e3,
    };
    (one(&COUNTS.in_play_from_blob), one(&COUNTS.in_play_compiled))
}

/// Blobs the host refused at creation, by result code.
static REFUSED: Mutex<BTreeMap<i32, u64>> = Mutex::new(BTreeMap::new());

/// Pipelines not created because their entry was there ([`unless_on_disk`])
/// and nothing asked for them: counted by `super::make` once released, so one
/// a draw asked for meanwhile, and that is made after all, is not counted.
pub(crate) static PASSED_OVER: AtomicU64 = AtomicU64::new(0);

/// Whether a creation failed with `code` because the device is gone (hung,
/// removed or reset, or its driver failed): trying again on it, with the
/// blob or without, cannot succeed. Running out of memory is not one: a
/// pipeline refused from its blob for that may still be made without it.
pub(crate) fn device_lost(code: windows::core::HRESULT) -> bool {
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR,
    };
    matches!(
        code,
        DXGI_ERROR_DEVICE_HUNG | DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET | DXGI_ERROR_DRIVER_INTERNAL_ERROR
    )
}

/// A creation's error as the caller should see it: a device that is gone
/// can make a creation fail with a plain code (E_INVALIDARG, E_FAIL), so the
/// device's removal reason (`removed`) is asked then, and given in its place
/// when it says the device is lost. (Also `crate::host::creation_lost`'s
/// rule, for the layer's other creations.)
pub(crate) fn creation_error(error: windows::core::Error, removed: impl FnOnce() -> windows::core::Result<()>) -> windows::core::Error {
    if device_lost(error.code()) {
        return error;
    }
    match removed() {
        Err(reason) if device_lost(reason.code()) => reason,
        _ => error,
    }
}

/// When a title pipeline's creation last came back failed because the device was gone
/// ([`crate::host::now_us`] plus one; 0: never). Such a call is out of the list of calls by the
/// time the removal is reported, so "no creation running" then does not say that none was in the
/// driver when the device went ([`lost_in_creation_within`]).
static LOST_IN_CREATION: AtomicU64 = AtomicU64::new(0);

/// Whether a title pipeline's creation came back failed for a lost device less than `within_us`
/// ago.
pub(crate) fn lost_in_creation_within(within_us: u64) -> bool {
    let at = LOST_IN_CREATION.load(Relaxed);
    at != 0 && crate::host::now_us().saturating_sub(at - 1) <= within_us
}

/// The pipeline named `name`, of `kind`: by `create` with its cached blob
/// if there is one, else (or if the host refuses the blob) by
/// `create(None)`, its blob then queued for the writer. Returned at once in
/// every case. A failure on a lost `device` is not tried again.
pub(crate) fn pipeline(
    device: &ID3D12Device,
    name: &str,
    kind: &str,
    create: impl Fn(Option<&[u8]>) -> windows::core::Result<ID3D12PipelineState>,
) -> windows::core::Result<ID3D12PipelineState> {
    let made = pipeline_in(
        store(),
        name,
        kind,
        |cached| {
            // SAFETY: a plain query of the live device the creation was made on.
            create(cached).map_err(|e| {
                let e = creation_error(e, || unsafe { device.GetDeviceRemovedReason() });
                if device_lost(e.code()) {
                    LOST_IN_CREATION.store(crate::host::now_us() + 1, Relaxed);
                }
                e
            })
        },
        cached_blob,
    );
    if made.is_ok() {
        // The driver's cache files grow and are read as it makes pipelines.
        crate::drivercache::pipeline_made();
    }
    made
}

fn pipeline_in<T>(
    store: Option<&Store>,
    name: &str,
    kind: &str,
    create: impl Fn(Option<&[u8]>) -> windows::core::Result<T>,
    cached_blob: impl FnOnce(&T) -> windows::core::Result<Arc<[u8]>>,
) -> windows::core::Result<T> {
    LAST_NAME.with(|last| *last.borrow_mut() = Some(name.to_owned()));
    if let Some(mut pass) = CACHE_ONLY.get() {
        let most = pass.remaining.min(CACHE_ONLY_BLOB_MOST);
        if most == 0 || !(pass.idle)() {
            return defer_cached();
        }
        let Some(blob) = store.and_then(|store| read_persisted(store, name, most)) else {
            return defer_cached();
        };
        if !(pass.idle)() {
            return defer_cached();
        }
        pass.remaining -= blob.len();
        CACHE_ONLY.set(Some(pass));
        let kind = KINDS.iter().position(|&k| k == kind).unwrap_or(KINDS.len() - 1);
        let created = Instant::now();
        let made = {
            let _call = call("hydrate", name);
            invoke_create(name, KINDS[kind], "hydrate", || create(Some(&blob)))
        };
        return match made {
            Ok(pso) => {
                COUNTS.with_blob[kind].add(created.elapsed());
                COUNTS.blob_bytes[kind].fetch_add(blob.len() as u64, Relaxed);
                LOADED.fetch_add(1, Relaxed);
                Ok(pso)
            }
            Err(e) if device_lost(e.code()) => Err(e),
            // Refused: left to its first draw, which makes it and replaces the entry.
            Err(_) => defer_cached(),
        };
    }
    if WARMING.get().0 && kind != "compute" && store.is_some_and(|store| store.on_disk(name)) {
        WARMING.set((true, true));
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_ABORT));
    }
    let kind_name = kind;
    let kind = KINDS.iter().position(|&k| k == kind).unwrap_or(KINDS.len() - 1);
    let began = Instant::now();
    let (found, replace) = match store.map_or(Found::Absent, |store| read(store, name)) {
        Found::Blob(blob) => {
            let created = Instant::now();
            let made = {
                let _call = call("load", name);
                invoke_create(name, kind_name, "load", || create(Some(&blob)))
            };
            match made {
                Ok(pso) => {
                    let driver = created.elapsed();
                    COUNTS.with_blob[kind].add(driver);
                    note_in_play(true, driver);
                    COUNTS.blob_bytes[kind].fetch_add(blob.len() as u64, Relaxed);
                    LOADED.fetch_add(1, Relaxed);
                    crate::host::trail(|| {
                        format!(
                            "pipeline blobs: created {} from its blob in {:.1} ms",
                            label_now(),
                            began.elapsed().as_secs_f64() * 1e3
                        )
                    });
                    return Ok(pso);
                }
                // The device is gone: made without the blob it fails as well,
                // and the entry is not the blob's fault.
                Err(e) if device_lost(e.code()) => return Err(e),
                Err(e) => {
                    let first = {
                        let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
                        let first = refused.is_empty();
                        *refused.entry(e.code().0).or_default() += 1;
                        first
                    };
                    if first {
                        tracing::debug!(
                            error = %e,
                            "pipeline blobs: the host refused a cached blob (another driver, adapter or vkd3d-proton \
                             build, or a damaged blob), the pipeline is made without it and its entry replaced; the \
                             counts line has them by code"
                        );
                    }
                    (format!("its blob refused: {e}"), true)
                }
            }
        }
        Found::Absent => {
            COUNTS.absent.fetch_add(1, Relaxed);
            ("no blob".to_owned(), false)
        }
        Found::Damaged => {
            COUNTS.damaged.fetch_add(1, Relaxed);
            ("its blob damaged".to_owned(), true)
        }
    };
    let _lane = compile_lane();
    let created = Instant::now();
    let pso = {
        let _call = call("make", name);
        invoke_create(name, kind_name, "make", || create(None))?
    };
    let driver = created.elapsed();
    COUNTS.without[kind].add(driver);
    note_in_play(false, driver);
    MADE.fetch_add(1, Relaxed);
    crate::host::trail(|| {
        format!(
            "pipeline blobs: made {} in {:.1} ms ({found})",
            label_now(),
            began.elapsed().as_secs_f64() * 1e3
        )
    });
    let Some(store) = store else { return Ok(pso) };
    let asked = Instant::now();
    let getting = clancy_tracy::zone!("pipeline blob: get from the host");
    let blob = cached_blob(&pso);
    drop(getting);
    COUNTS.get_blob.add(asked.elapsed());
    match blob {
        Ok(blob) if !blob.is_empty() => keep(store, name, blob, replace),
        Ok(_) => {
            COUNTS.blob_failed.fetch_add(1, Relaxed);
        }
        Err(e) => {
            if COUNTS.blob_failed.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(error = %e, "pipeline blobs: the host gave none for a pipeline, it is compiled again by the next run");
            }
        }
    }
    Ok(pso)
}

fn cached_blob(pso: &ID3D12PipelineState) -> windows::core::Result<Arc<[u8]>> {
    // SAFETY: a live pipeline; the blob is copied out before it is released.
    let blob = unsafe { pso.GetCachedBlob()? };
    // (empty: nothing is kept, as for a blob of no bytes)
    Ok(Arc::from(blob_bytes(&blob)))
}

/// What the writer is given.
enum Job {
    /// An entry: written unless one is there already, or over it
    /// (`replace`: the one there was refused or damaged).
    Entry { dir: PathBuf, pending: Arc<Pending>, name: String, blob: Arc<[u8]>, replace: bool },
    /// The list of the title's creations, and the counts' line after it.
    Created,
}

/// Publishes the blob for this process and, when scoped, for later runs;
/// with no folder for them, retained in process within a cap ([`retain`]).
fn keep(store: &Store, name: &str, blob: Arc<[u8]>, replace: bool) {
    // To the pack, whose writer keeps what it is given readable until written;
    // past its queue's room the entry is not kept (made anew by a later run).
    if let Some(pack) = store.pack.as_ref().filter(|pack| !pack.is_read_only() && !pack.write_failed()) {
        let len = blob.len() as u64;
        if pack.try_put(pack_key(name), blob, replace) {
            COUNTS.written.fetch_add(1, Relaxed);
            COUNTS.written_bytes.fetch_add(len, Relaxed);
        } else {
            COUNTS.write_failed.fetch_add(1, Relaxed);
        }
        return;
    }
    let mut pending = store.pending.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dir) = &store.entries else {
        let mut retained = store.retained.lock().unwrap_or_else(|e| e.into_inner());
        retain(&mut pending, &mut retained, name, blob, store.retained_cap);
        return;
    };
    pending.insert(name.to_owned(), blob.clone());
    COUNTS.queue_peak.fetch_max(COUNTS.queue.fetch_add(1, Relaxed) + 1, Relaxed);
    if !send(Job::Entry {
        dir: dir.clone(),
        pending: store.pending.clone(),
        name: name.to_owned(),
        blob,
        replace,
    }) {
        pending.remove(name);
        COUNTS.queue.fetch_sub(1, Relaxed);
    }
}

/// The entries given to the writer and not written yet.
pub(crate) fn queued_writes() -> u64 {
    COUNTS.queue.load(Relaxed)
}

/// The most entries given to the writer and not written yet at once, since
/// the start.
pub(crate) fn queue_peak() -> u64 {
    COUNTS.queue_peak.load(Relaxed)
}

/// Removes a completed job's blob if a later job has not replaced it.
fn forget(pending: &Pending, name: &str, blob: &Arc<[u8]>) {
    let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
    if pending.get(name).is_some_and(|entry| Arc::ptr_eq(entry, blob)) {
        pending.remove(name);
    }
    COUNTS.queue.fetch_sub(1, Relaxed);
}

/// Sends `job` to the writer, started on first use; whether it went.
fn send(job: Job) -> bool {
    static WRITER: OnceLock<Option<Mutex<Sender<Job>>>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let (sender, jobs) = channel::<Job>();
        let spawned = std::thread::Builder::new().name("clancy-pipeline-blobs".into()).spawn(move || {
            // Below the title's threads and ours that it waits for.
            // SAFETY: a plain call on our own thread.
            unsafe {
                use windows::Win32::System::Threading::*;
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            for job in jobs {
                match job {
                    Job::Entry { dir, pending, name, blob, replace } => {
                        write(&dir, &name, &blob, replace);
                        forget(&pending, &name, &blob);
                    }
                    Job::Created => {
                        save_created();
                        say("a save of the list");
                    }
                }
            }
        });
        match spawned {
            Ok(_) => Some(Mutex::new(sender)),
            Err(e) => {
                tracing::warn!(error = %e, "pipeline blobs: no thread to write them, pipelines are not kept");
                None
            }
        }
    });
    writer
        .as_ref()
        .is_some_and(|sender| sender.lock().unwrap_or_else(|e| e.into_inner()).send(job).is_ok())
}

/// Writes the entry named `name` (the writer's thread): to a temporary
/// name beside it, renamed over it when whole.
fn write(dir: &Path, name: &str, blob: &[u8], replace: bool) {
    let _zone = clancy_tracy::zone!("pipeline blob: write");
    let path = path_of(dir, name);
    if !replace && path.is_file() {
        return;
    }
    let began = Instant::now();
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&header(blob))?;
            file.write_all(blob)
        })
        .and_then(|()| std::fs::rename(&tmp, &path));
    COUNTS.write.add(began.elapsed());
    match written {
        Ok(()) => {
            COUNTS.written.fetch_add(1, Relaxed);
            COUNTS.written_bytes.fetch_add((HEADER + blob.len()) as u64, Relaxed);
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            if COUNTS.write_failed.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(error = %e, path = %path.display(), "pipeline blobs: an entry was not written");
            }
        }
    }
}

/// Called once a second by the host's sweep: at most
/// every 20 s, when the title created pipelines the list lacks or
/// entries were written since the last time, the writer appends to the
/// list and says the counts.
pub(crate) fn save_soon() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    static WRITTEN: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    if now < LAST.load(Relaxed) + 20_000 {
        return;
    }
    let written = COUNTS.written.load(Relaxed);
    if !super::created::waiting() && WRITTEN.load(Relaxed) == written {
        return;
    }
    LAST.store(now, Relaxed);
    WRITTEN.store(written, Relaxed);
    send(Job::Created);
}

/// At the end (`end_title`): waits up to 2 s for the
/// writer's queue to be written, then says the counts.
pub(crate) fn end() {
    let began = Instant::now();
    while COUNTS.queue.load(Relaxed) > 0 && began.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Some(pack) = store().and_then(|s| s.pack.as_ref()) {
        let left = Duration::from_secs(2).saturating_sub(began.elapsed()).max(Duration::from_millis(200));
        if !matches!(pack.flush_timeout(left), Ok(true)) {
            tracing::warn!("pipeline blobs: the pack's writer did not finish in time; what it had not written is made anew next run");
        }
    }
    say("the end");
}

/// The counts' line, said `at` a save of the list, the end, or the
/// diagnostics report.
fn say(at: &str) {
    let refused = {
        let refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
        let n: u64 = refused.values().sum();
        let codes: Vec<String> = refused.iter().map(|(code, n)| format!("{n} with {:#x}", *code as u32)).collect();
        if codes.is_empty() { "0".to_owned() } else { format!("{n} ({})", codes.join(", ")) }
    };
    let by_kind = |timed: &[Timed; 3]| {
        KINDS.iter().zip(timed).map(|(kind, t)| format!("{kind} {}", t.text())).collect::<Vec<_>>().join("; ")
    };
    let blob_mb = KINDS
        .iter()
        .zip(&COUNTS.blob_bytes)
        .map(|(kind, b)| format!("{kind} {:.0}", b.load(Relaxed) as f64 / 1e6))
        .collect::<Vec<_>>()
        .join("; ");
    let loaded: u64 = COUNTS.with_blob.iter().map(Timed::n).sum();
    let made: u64 = COUNTS.without.iter().map(Timed::n).sum();
    tracing::debug!(
        at,
        loaded_with_blob = loaded,
        made_without = made,
        no_entry = COUNTS.absent.load(Relaxed),
        damaged = COUNTS.damaged.load(Relaxed),
        refused = %refused,
        written = COUNTS.written.load(Relaxed),
        written_mb = format_args!("{:.1}", COUNTS.written_bytes.load(Relaxed) as f64 / 1e6),
        write_failed = COUNTS.write_failed.load(Relaxed),
        no_blob_from_host = COUNTS.blob_failed.load(Relaxed),
        queue_now = COUNTS.queue.load(Relaxed),
        queue_peak = COUNTS.queue_peak.load(Relaxed),
        writes = %COUNTS.write.text(),
        get_cached_blob = %COUNTS.get_blob.text(),
        reads = %COUNTS.read.text(),
        create_with_blob = %by_kind(&COUNTS.with_blob),
        create_without = %by_kind(&COUNTS.without),
        blob_mb = %blob_mb,
        "pipeline blobs since the start: pipelines created with their blob and made without one (no entry \
         on disk, a damaged entry, or a blob the host refused, by result code), entries written by the writer \
         thread and their MB, its queue now and at most, and the times: writes, GetCachedBlob, reads, creation \
         with a blob and without by kind, and the MB of the blobs created with by kind"
    );
}

/// The diagnostics report's line (`copystat`).
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    say("the diagnostics report");
}

#[cfg(test)]
mod seh_tests {
    use super::*;

    #[test]
    fn seh_guard_passes_normal_return() {
        unsafe extern "C" fn ok_fn(ctx: *mut std::ffi::c_void) {
            unsafe { *ctx.cast::<u32>() = 42 };
        }
        let mut out = 0u32;
        let mut fault = SehFault::default();
        let ok = unsafe { clancy_seh_call(ok_fn, (&raw mut out).cast(), &raw mut fault) };
        assert_eq!(ok, 1);
        assert_eq!(out, 42);
        assert_eq!(fault.code, 0);
    }

    #[cfg(target_env = "msvc")]
    #[test]
    fn seh_guard_catches_null_read_access_violation() {
        unsafe extern "C" fn null_read(ctx: *mut std::ffi::c_void) {
            let p = ctx as *const u64;
            // Deliberate volatile read at 0x8 to simulate amdxc64 null deref.
            let _ = unsafe { std::ptr::read_volatile(p.byte_add(8)) };
        }
        let mut fault = SehFault::default();
        let ok = unsafe { clancy_seh_call(null_read, std::ptr::null_mut(), &raw mut fault) };
        assert_eq!(ok, 0);
        assert_eq!(fault.code, 0xC000_0005);
        assert_eq!(fault.access_kind, 0);
        assert_eq!(fault.access_address, 0x8);
        assert_ne!(fault.address, 0);
    }
}
