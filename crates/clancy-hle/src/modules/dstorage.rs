//! The console's DirectStorage (`XCRDAPI.dll`): a factory that opens files
//! and creates request queues and status arrays the title polls. Its
//! interfaces have grown since 2020 (new interface ids, new slots); the
//! slots here are the ones the title calls, read from its call
//! sites. Slots nobody has needed yet log their offset.
//!
//! Submitted requests of every queue run on one pool of workers, as the
//! console's hardware runs them: in parallel, started in queue order,
//! queues served by weighted round robin over their priorities (about 10x
//! per level, counted in bytes), with at most the staging buffer's worth of
//! compressed source in flight. Each request reads its source (a file or
//! memory), inflates zlib data and/or unpacks BCPack data, and writes the
//! destination, an address (a request whose destination is physical pages
//! fails, [`execute`]). Completion is what stays
//! in order: a status entry is written once every request enqueued before
//! it on its queue has finished, with the first failure (in queue order)
//! since the previous status entry, or success.
//!
//! A BCPack request from a file is served from the decoded-result store
//! when it holds the same request's bytes, and its decoded bytes are kept
//! there when not ([`store`]). A plain zlib request may be served from
//! the bytes the same request decoded to a little earlier, kept in memory
//! ([`inflate_cache`]); every other request is decoded.
//! Diagnostics builds count the requests and their time ([`stats`]); every
//! build counts their waits (`clancy_gpu::streamwait`). What is done while
//! requests are late, on request: [`catchup`].
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::{CStr, c_char, c_void};
use std::os::windows::fs::FileExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use clancy_formats::bcpack::{self, Tables};
use clancy_formats::bcpack_fast;
use clancy_gpu::mips::Destination;

mod catchup;
mod destinations;
mod inflate;
mod inflate_cache;
mod stats;
mod store;

use stats::{Phase, Served, Stamp};

use super::xasync::{E_INVALIDARG, E_NOTIMPL, E_PENDING};
use super::xgameruntime::{Guid, HRESULT, Methods, Object, S_OK, add_ref, missing, put};
use crate::{HleModule, hle_export};

/// The factory interface the title asks for.
const FACTORY: Guid = Guid::new(
    0x6295_9d11,
    0xd45f,
    0x4884,
    [0xa0, 0xa3, 0xf7, 0x86, 0x2e, 0xa2, 0x43, 0xae],
);
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_HANDLE_EOF)`: the source ends early.
const END_OF_FILE: HRESULT = 0x8007_0026_u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_INVALID_DATA)`: a bad compressed stream.
const INVALID_DATA: HRESULT = 0x8007_000D_u32 as i32;
/// `E_FAIL`: what a request that panicked ends with.
const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;

type Out = *mut *mut c_void;

static FACTORY_OBJECT: Object = Object::new("dstorage factory", &FACTORY_VTABLE);

pub extern "system" fn DStorageGetFactory(iid: *const Guid, out: Out) -> HRESULT {
    // SAFETY: the title passes a GUID (null tolerated).
    match unsafe { iid.as_ref() } {
        Some(&iid) if iid == FACTORY => {
            put(out, std::ptr::from_ref(&FACTORY_OBJECT).cast_mut().cast())
        }
        iid => {
            tracing::warn!(iid = ?iid.map(Guid::to_string), "DStorageGetFactory: unknown interface");
            E_NOINTERFACE
        }
    }
}

/// One of our objects with state: the runtime's object header (method
/// table first), a reference count, then `T`.
#[repr(C)]
struct Instance<T> {
    base: Object,
    refs: AtomicU32,
    state: T,
}

impl<T> Instance<T> {
    fn create(base: Object, state: T) -> *mut c_void {
        Box::into_raw(Box::new(Instance {
            base,
            refs: AtomicU32::new(1),
            state,
        }))
        .cast()
    }
}

extern "system" fn add_ref_instance<T>(this: *const Instance<T>) -> u32 {
    // SAFETY: an instance we created and the title still holds.
    unsafe { &*this }.refs.fetch_add(1, Ordering::Relaxed) + 1
}

extern "system" fn release<T>(this: *mut Instance<T>) -> u32 {
    // SAFETY: as above.
    let left = unsafe { &*this }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference; created by `Instance::create`.
        drop(unsafe { Box::from_raw(this) });
    }
    left
}

fn iid_text(iid: *const Guid) -> String {
    // SAFETY: the title passes a GUID (null tolerated).
    unsafe { iid.as_ref() }.map_or_else(|| "null".into(), Guid::to_string)
}

/// `HRESULT_FROM_WIN32` of a host error.
fn from_win32(error: &std::io::Error) -> HRESULT {
    error
        .raw_os_error()
        .map_or(E_INVALIDARG, |e| (0x8007_0000 | (e as u32 & 0xffff)) as i32)
}

// The factory.

type Factory = *const Object;

/// Opens `path` for reading; the file object owns the handle.
extern "system" fn open_file(_: Factory, path: *const u16, iid: *const Guid, out: Out) -> HRESULT {
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const OPEN_EXISTING: u32 = 3;
    if path.is_null() {
        return E_INVALIDARG;
    }
    // Goes through `files`, so paths on our virtual drives work too.
    let handle = super::files::CreateFileW(
        path,
        GENERIC_READ,
        FILE_SHARE_READ,
        std::ptr::null(),
        OPEN_EXISTING,
        0,
        std::ptr::null_mut(),
    );
    // SAFETY: the title passes a NUL-terminated path.
    let name = unsafe {
        let len = (0..).take_while(|&i| *path.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(path, len))
    };
    if handle as isize == -1 {
        let error = std::io::Error::last_os_error();
        tracing::warn!(path = name, %error, "dstorage: opening a file failed");
        return from_win32(&error);
    }
    // SAFETY: a handle we just opened and nobody else owns.
    let file = unsafe { std::fs::File::from_raw_handle(handle) };
    let seeks = seek_penalty(&file);
    tracing::debug!(path = name, iid = iid_text(iid), seek_penalty = ?seeks, "dstorage: file opened");
    let id = store::FileId::of(&name, &file);
    let mut state = File::new(file, seeks, id);
    state.is_platform_ttpf = is_platform_ttpf_path(&name);
    let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
    put(out, file)
}

/// `(capacity, name, iid, out)`.
extern "system" fn create_status_array(
    _: Factory,
    capacity: u32,
    name: *const c_char,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    tracing::debug!(
        capacity,
        name = text(name),
        iid = iid_text(iid),
        "dstorage: status array"
    );
    let entries = (0..capacity).map(|_| AtomicI32::new(S_OK)).collect();
    let hints = if catchup::policy().in_order { capacity } else { 0 };
    let polled = (0..hints).map(|_| AtomicU64::new(0)).collect();
    let array = Instance::create(
        Object::new("dstorage status array", &STATUS_VTABLE),
        StatusArray { entries, polled },
    );
    put(out, array)
}

/// The queue's description: as in 2020 (source type, capacity, priority,
/// name), plus a field the title sets to 1.
#[repr(C)]
struct QueueDesc {
    source_type: u64,
    capacity: u16,
    priority: i8,
    name: *const c_char,
    unknown: u64,
}

extern "system" fn create_queue(
    _: Factory,
    desc: *const QueueDesc,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    // SAFETY: the title passes its description (null tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    let name = text(desc.name);
    tracing::debug!(
        source = desc.source_type,
        capacity = desc.capacity,
        priority = desc.priority,
        name,
        unknown = desc.unknown,
        iid = iid_text(iid),
        "dstorage: queue"
    );
    let Some(scheduler) = scheduler() else {
        return E_OUTOFMEMORY;
    };
    let mut lanes = scheduler.lock();
    let id = lanes.next_id;
    lanes.next_id += 1;
    let lane = Lane::new(desc.priority, desc.capacity);
    lanes.lanes.insert(id, lane);
    drop(lanes);
    put(
        out,
        Instance::create(Object::new("dstorage queue", &QUEUE_VTABLE), Queue { id }),
    )
}

/// The staging size override in MiB, clamped to the documented 16..512
/// (None leaves the title's requested size). The parse is widened to
/// `u128` so a value past `u64` clamps like a valid-huge one instead of
/// falling through to the default.
fn staging_mb(value: Option<&str>) -> Option<u64> {
    let mb = value?.trim().parse::<u128>().ok()?;
    Some(mb.clamp(16, 512) as u64)
}

fn staging_override() -> Option<u64> {
    static BYTES: OnceLock<Option<u64>> = OnceLock::new();
    *BYTES.get_or_init(|| {
        let value = std::env::var("CLANCY_DSTORAGE_STAGING_MB")
            .or_else(|_| std::env::var("DARNER_DSTORAGE_STAGING_MB"))
            .ok();
        staging_mb(value.as_deref()).map(|mb| mb << 20)
    })
}

/// The least staging buffer for a PC with this much memory: with the
/// console's 32 MiB a few large requests held back every other one while most
/// workers slept. The console's on a PC of little or unknown memory.
fn staging_floor(ram_gib: Option<u64>) -> u64 {
    match ram_gib {
        Some(20..) => 96 << 20,
        Some(14..) => 64 << 20,
        _ => STAGING,
    }
}

/// The staging buffer where the title asked for `size`.
fn staging_for(size: u64) -> u64 {
    staging_override().unwrap_or_else(|| size.max(staging_floor(total_ram_gib())))
}

/// The title asks for 32 MiB and stops if this fails.
extern "system" fn set_staging_buffer_size(_: Factory, size: u32) -> HRESULT {
    let effective = staging_for(u64::from(size));
    tracing::debug!(requested = size, effective, "dstorage: staging buffer size");
    if let Some(scheduler) = scheduler() {
        scheduler.lock().staging = effective;
    }
    S_OK
}

fn text(name: *const c_char) -> String {
    if name.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated name from the title.
    unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned()
}

static FACTORY_VTABLE: Methods<16> = Methods([
    missing::<0> as *const (),
    add_ref as *const (),
    add_ref as *const (),
    missing::<3> as *const (),            // 0x18 (2020: queue creation)
    open_file as *const (),               // 0x20
    create_status_array as *const (),     // 0x28
    missing::<6> as *const (),            // 0x30 (2020: CPU affinity)
    missing::<7> as *const (),            // 0x38 (2020: debug flags)
    set_staging_buffer_size as *const (), // 0x40
    missing::<9> as *const (),
    create_queue as *const (), // 0x50
    missing::<11> as *const (),
    missing::<12> as *const (),
    missing::<13> as *const (),
    missing::<14> as *const (),
    missing::<15> as *const (),
]);

// Files.

struct File {
    file: std::fs::File,
    /// This open's number, of all opens of the run: what the decoded zlib
    /// kept in memory knows the file by ([`inflate_cache`]).
    open: u64,
    /// Handles the workers read through, reopened from `file` and given
    /// back after each read. A synchronous handle runs one read at a time,
    /// so workers sharing `file` would wait for each other's reads.
    readers: Mutex<Vec<std::fs::File>>,
    /// No more handles are opened: `file` is on a drive that seeks (or one
    /// the host can't tell), or the host refused to reopen it. Reads that
    /// find `readers` empty go through `file`, one at a time as before.
    no_readers: AtomicBool,
    /// What the decoded-result store knows it by (`None`: its size and
    /// time could not be read; nothing of it is stored).
    id: Option<store::FileId>,
    /// Where the host has it, to open it again when its drive went away and came back.
    path: Option<std::path::PathBuf>,
    /// The file opened again ([`File::open_again`]); reads go through it from then on.
    again: RwLock<Option<Arc<std::fs::File>>>,
    /// Its drive did not come back within [`AGAIN`]: later reads fail without the waits.
    lost: AtomicBool,
    /// Its length, asked of the host at the first read and kept ([`File::len`]).
    len: OnceLock<u64>,
    /// True when this file is `ttdb\ui\platform.ttpf` (the controller diagram).
    is_platform_ttpf: bool,
}

fn is_platform_ttpf_path(name: &str) -> bool {
    let norm = name.replace('/', "\\").to_ascii_lowercase();
    norm.ends_with("\\ttdb\\ui\\platform.ttpf") || norm == "platform.ttpf"
}

/// The waits before a read that failed for its drive is tried again, each through the file
/// opened anew: a USB or a loose drive is back within a few seconds or not at all, and the
/// title's watchdog ends a run that stands still for 30.
const AGAIN: [Duration; 5] = [
    Duration::from_millis(100),
    Duration::from_millis(400),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(3),
];

/// Whether a read failed for its drive, not for what was asked: not ready, a bad sector, a
/// general failure, gone from the network, timed out, no such device, a hardware error, the
/// volume changed under the file, an input/output error, not connected.
fn the_drive_failed(hr: HRESULT) -> bool {
    let hr = hr as u32;
    hr >> 16 == 0x8007 && matches!(hr & 0xffff, 21 | 23 | 31 | 55 | 121 | 433 | 483 | 1006 | 1117 | 1167)
}

/// Whether a read failed for want of the system's resources (memory, pool, quotas, the commit
/// limit: errors 8, 14 and 1450-1455): on a PC short of memory they pass, and the read is tried
/// again as one the drive failed is, the file kept.
fn short_of_resources(hr: HRESULT) -> bool {
    let hr = hr as u32;
    hr >> 16 == 0x8007 && matches!(hr & 0xffff, 8 | 14 | 1450..=1455)
}

/// The path `file` has on the host.
fn path_of(file: &std::fs::File) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let mut name = vec![0u16; 1024];
    // SAFETY: an open handle and a buffer of the length given.
    let len = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), name.as_mut_ptr(), name.len() as u32, 0) } as usize;
    (1..name.len()).contains(&len).then(|| std::ffi::OsString::from_wide(&name[..len]).into())
}

/// Whether reads of one file may run side by side, each worker through a handle of its own, on
/// a drive that does not seek (`CLANCY_DSTORAGE_SIDE_BY_SIDE`, on unless `0`: off, every read
/// goes through the file's one handle, one at a time, as before).
fn side_by_side_reads() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLANCY_DSTORAGE_SIDE_BY_SIDE").map_or(true, |v| v.trim() != "0"))
}

impl File {
    /// `seeks`: whether the drive under `file` pays for seeks (`None`: the
    /// host can't tell). Reads go side by side only where it's known not to.
    fn new(file: std::fs::File, seeks: Option<bool>, id: Option<store::FileId>) -> Self {
        let side_by_side = seeks == Some(false) && side_by_side_reads();
        let path = path_of(&file);
        static OPENS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        File {
            file,
            open: OPENS.fetch_add(1, Ordering::Relaxed),
            readers: Mutex::new(Vec::new()),
            no_readers: AtomicBool::new(!side_by_side),
            id,
            path,
            again: RwLock::new(None),
            lost: AtomicBool::new(false),
            len: OnceLock::new(),
            is_platform_ttpf: false,
        }
    }

    /// The file's length for the range check of every read. Asking the host for it is a
    /// system call per read (a server round trip under a translation layer, one the storage
    /// workers queue on), and the title's archives are read-only and keep their length while
    /// open, so it is asked once, through `handle`, and kept. A failed ask is not kept: the
    /// next read asks again.
    fn len(&self, handle: &std::fs::File) -> std::io::Result<u64> {
        if let Some(&len) = self.len.get() {
            return Ok(len);
        }
        let len = handle.metadata()?.len();
        Ok(*self.len.get_or_init(|| len))
    }

    /// The file opened again, if it was.
    fn opened_again(&self) -> Option<Arc<std::fs::File>> {
        self.again.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Opens the file by its path: handles of before its drive went away stay dead.
    fn open_again(&self) {
        if let Some(path) = &self.path
            && let Ok(file) = std::fs::File::open(path)
        {
            *self.again.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(file));
        }
    }

    /// Its name without its folders, for reports.
    fn name(&self) -> String {
        self.path.as_ref().and_then(|p| p.file_name()).map_or_else(|| "a file".to_owned(), |n| n.to_string_lossy().into_owned())
    }

    /// A handle of its own for one read: a returned one, else `file`
    /// reopened (`None` if the host refuses; read through `file` then).
    fn reader(&self) -> Option<std::fs::File> {
        if let Some(reader) = self.readers.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            return Some(reader);
        }
        if self.no_readers.load(Ordering::Relaxed) {
            return None;
        }
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, ReOpenFile};
        const GENERIC_READ: u32 = 0x8000_0000;
        // SAFETY: `file` is an open handle; the new one is ours alone.
        let handle = unsafe { ReOpenFile(self.file.as_raw_handle(), GENERIC_READ, FILE_SHARE_READ, 0) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            if !self.no_readers.swap(true, Ordering::Relaxed) {
                tracing::debug!(error = %std::io::Error::last_os_error(), "dstorage: reopening a file failed");
            }
            return None;
        }
        // SAFETY: a handle we just opened and nobody else owns.
        Some(unsafe { std::fs::File::from_raw_handle(handle) })
    }
}

/// Whether the drive under `file` pays for seeks (a spinning disk), where
/// reads side by side could cost more seeks than they save. `None` if the
/// host can't tell.
fn seek_penalty(file: &std::fs::File) -> Option<bool> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFinalPathNameByHandleW, OPEN_EXISTING, VOLUME_NAME_GUID,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_PROPERTY_QUERY,
        StorageDeviceSeekPenaltyProperty,
    };
    // `\\?\Volume{...}\the\path`: the volume is the part before the 4th `\`.
    let mut path = vec![0u16; 512];
    loop {
        // SAFETY: `path` holds `path.len()` characters.
        let n = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle(), path.as_mut_ptr(), path.len() as u32, VOLUME_NAME_GUID)
        } as usize;
        match n {
            0 => return None,
            n if n >= path.len() => path.resize(n + 1, 0),
            n => break path.truncate(n),
        }
    }
    let end = path.iter().enumerate().filter(|&(_, &c)| c == u16::from(b'\\')).nth(3)?.0;
    path.truncate(end);
    path.push(0);
    // SAFETY: a NUL-terminated path; no access is asked, only queries.
    let handle = unsafe {
        CreateFileW(path.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: a handle we just opened and nobody else owns; closed on drop.
    let volume = unsafe { std::fs::File::from_raw_handle(handle) };
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut answer = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut size = 0u32;
    // SAFETY: both buffers are the sizes passed; the call is synchronous.
    let ok = unsafe {
        DeviceIoControl(
            volume.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            size_of_val(&query) as u32,
            (&raw mut answer).cast(),
            size_of_val(&answer) as u32,
            &mut size,
            std::ptr::null_mut(),
        )
    };
    (ok != 0 && size as usize >= size_of_val(&answer)).then_some(answer.IncursSeekPenalty)
}

static FILE_VTABLE: Methods<8> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<File> as *const (),
    release::<File> as *const (),
    missing::<3> as *const (),
    missing::<4> as *const (),
    missing::<5> as *const (),
    missing::<6> as *const (),
    missing::<7> as *const (),
]);

// Status arrays.

struct StatusArray {
    entries: Box<[AtomicI32]>,
    /// When the title first found each pending entry pending, from
    /// [`poll_clock`]; 0 before. Only a hint for the order of the requests
    /// ([`Lanes::polled`]): empty where it is not asked for.
    polled: Box<[AtomicU64]>,
}

/// Microseconds since the first call, from 1.
fn poll_clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    1 + START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

type Array = *mut Instance<StatusArray>;

/// The result of the requests before entry `index`: pending, the first
/// failure, or success.
extern "system" fn status_result(this: Array, index: u32) -> HRESULT {
    // SAFETY: an array we created and the title still holds.
    let state = &unsafe { &*this }.state;
    let result = state
        .entries
        .get(index as usize)
        .map_or(E_INVALIDARG, |e| e.load(Ordering::Acquire));
    if result == E_PENDING {
        if let Some(polled) = state.polled.get(index as usize)
            && polled.load(Ordering::Relaxed) == 0
        {
            polled.store(poll_clock(), Ordering::Relaxed);
        }
        // The title waits: late requests' workers are looked at.
        catchup::look();
        if catchup::call_for_help()
            && let Some(scheduler) = scheduler()
        {
            scheduler.help.notify_one();
        }
    }
    result
}

/// The title polls this (entry 0, a `Sleep(1)` loop) and never
/// reads the result itself.
extern "system" fn is_complete(this: Array, index: u32) -> bool {
    status_result(this, index) != E_PENDING
}

static STATUS_VTABLE: Methods<5> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<StatusArray> as *const (),
    release::<StatusArray> as *const (),
    is_complete as *const (),   // 0x18
    status_result as *const (), // 0x20
]);

// Queues.

/// A queue object: its lane in the scheduler.
struct Queue {
    id: u64,
}

impl Drop for Queue {
    fn drop(&mut self) {
        close_lane(self.id);
    }
}

type QueueRef = *const Instance<Queue>;

/// Every queue's requests, run by a pool of workers.
struct Scheduler {
    lanes: Mutex<Lanes>,
    /// Requests to start, or staging space freed.
    work: Condvar,
    /// A request finished (for full queues and `close`).
    finished: Condvar,
    /// Requests pile up or are late: the helpers take some
    /// ([`catchup::needs_help`]).
    help: Condvar,
    /// Workers that started; zero when every spawn failed, so
    /// [`scheduler`] reports none instead of queueing work no worker runs.
    workers_started: AtomicUsize,
}

/// Priority weights per class (low, normal, high and real-time), as the
/// console's: about 10x per level, counted against request sizes.
const PRIORITY_CLASSES: usize = 4;
const COST: [u64; PRIORITY_CLASSES] = [1000, 100, 10, 1];
/// The console's default staging buffer.
const STAGING: u64 = 32 << 20;
/// Maximum smaller requests that may bypass a blocked minimum-virtual-time
/// winner before `Lanes::start` pauses bypasses so in-flight staging drains.
const MAX_HOL_BYPASS: usize = 4;
/// A plain file read up to this holds no staging: each worker has one bounce
/// buffer of it at most, kept from one request to the next ([`kept`]).
const PLAIN_FREE: u32 = 8 << 20;
/// The class of the title's streaming queues, all real-time.
const REALTIME: usize = 3;
/// Starts in a row out of the real-time class's order ([`Lanes::polled`]) at
/// most, so that its oldest read always moves.
const MOST_AHEAD: usize = 3;

#[derive(Clone, Copy)]
struct BlockedWinner {
    lane: u64,
    seq: u64,
    bypasses: usize,
}

struct Lanes {
    lanes: HashMap<u64, Lane>,
    destinations: destinations::Destinations,
    next_id: u64,
    /// Submission order over all queues.
    next_seq: u64,
    /// Bytes of staging held by running requests, and the limit.
    staged: u64,
    staging: u64,
    /// A start waited for staging space since the last finish.
    starved: bool,
    /// Blocked minimum-virtual-time winner and its bypass count for HoL fairness.
    blocked: Option<BlockedWinner>,
    /// Weighted round robin: each class's virtual time (bytes × cost), and
    /// the time of the last start; within a class, the lane clock of the
    /// last start.
    clock: [u64; PRIORITY_CLASSES],
    now: u64,
    lane_now: [u64; PRIORITY_CLASSES],
    /// Submitted reads no worker has taken, over every lane.
    waiting: usize,
    /// Since when requests wait for staging space alone, no worker having
    /// started one since.
    held_since: Option<Instant>,
    /// The real-time class in the order of its Submits
    /// (`CLANCY_DSTORAGE_IN_ORDER`, [`Lanes::polled`]), and the starts out of
    /// that order in a row.
    in_order: bool,
    ahead_of_order: usize,
    /// The least bytes to a status entry go first (`CLANCY_DSTORAGE_URGENT`,
    /// [`catchup`]), and the reads started so in each class: each class's
    /// every [`catchup::OLDEST_EVERY`]th takes its oldest read.
    urgent: bool,
    turns: [u64; PRIORITY_CLASSES],
}

/// A queue's requests in the scheduler.
struct Lane {
    class: usize,
    capacity: usize,
    /// Bytes started, for round robin among the lanes of a class.
    clock: u64,
    /// Enqueued, not yet submitted.
    unsubmitted: Vec<Command>,
    /// Submitted, by sequence number: reads not started (with when they
    /// were submitted, and their destination: [`Command::Read`]), status
    /// entries not written, reads running, and failures not yet reported.
    reads: VecDeque<(u64, QueuedRequest, Stamp, Option<Destination>)>,
    statuses: VecDeque<(u64, Status)>,
    /// Bytes of the reads not started before each status entry that has
    /// any, by its sequence number; and of those after the last one.
    batches: VecDeque<(u64, u64)>,
    loose: u64,
    /// Reads running, each with its destination range if it names an
    /// address ([`Request::address_destination`]).
    running: BTreeMap<u64, Option<(usize, usize)>>,
    failures: BTreeMap<u64, HRESULT>,
    closed: bool,
}

// SAFETY: requests point into title memory and our own objects; file sources
// and status arrays count their references atomically, and title buffers stay
// valid until the title has seen them complete.
unsafe impl Send for Lane {}

/// A read a worker runs.
struct Job {
    lane: u64,
    seq: u64,
    request: QueuedRequest,
    /// Its destination ([`Command::Read`]), taken when it has run.
    into: Option<Destination>,
    staging: u64,
    queued: Stamp,
}

// SAFETY: as for `Lane`.
unsafe impl Send for Job {}

#[cfg(windows)]
fn total_ram_gib() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` is initialized to the struct size and Windows fills the buffer.
    (unsafe { GlobalMemoryStatusEx(&mut mem) } != 0).then_some(mem.ullTotalPhys >> 30)
}

#[cfg(not(windows))]
fn total_ram_gib() -> Option<u64> {
    None
}

/// Physical-RAM worker tiers matching `clancy_gpu::pipeline::make::memory_cap`.
///
/// Unset `CLANCY_DSTORAGE_WORKERS` shares system RAM with concurrent host
/// D3D12 pipeline compilation (~400–600 MiB working set per compile worker,
/// capped by the same tiers) and DirectStorage staging ([`staging_floor`],
/// plus per-worker decode allocations and thread stacks). Bounding
/// default decompression workers to `memory_cap(ram_gib)` (4 at <=16 GiB,
/// 6 at <=24 GiB, 12 at <=32 GiB, 16 at <=64 GiB, 24 above, 8 if unknown;
/// `GlobalMemoryStatusEx` rounds `ullTotalPhys >> 30` down, so 16/24/32/64 GiB
/// hosts typically report 15/23/31/63 GiB) prevents thread/allocator pressure
/// on high-core-count, 16–32 GiB PCs while workers run (by default,
/// [`worker_priority`]) at `THREAD_PRIORITY_BELOW_NORMAL`. Explicit `CLANCY_DSTORAGE_WORKERS` /
/// `DARNER_DSTORAGE_WORKERS` stays uncapped by RAM (`clamp(1, 64)`).
fn memory_cap(ram_gib: Option<u64>) -> usize {
    match ram_gib {
        Some(gb) if gb <= 16 => 4,
        Some(gb) if gb <= 24 => 6,
        Some(gb) if gb <= 32 => 12,
        Some(gb) if gb <= 64 => 16,
        Some(_) => 24,
        None => 8,
    }
}

/// Unset `CLANCY_DSTORAGE_WORKERS` on a small processor (12 logical
/// processors or fewer, `clancy_core::processors`) starts this many workers
/// at most: as many as the processors (12 on a 12-thread PC with 32 GiB)
/// took turns with the title's threads, below normal or not, for little
/// more read speed.
const SMALL_WORKERS: usize = 4;

/// On a small processor with [`ROOMY_RAM_GIB`] or more, the small cap
/// ([`SMALL_WORKERS`]) does not take the workers under this (nor under
/// [`memory_cap`]'s): the small cap is there to leave the title's threads the
/// processor, not to hold back reads on a PC with the memory for more of
/// them at a time (the workers run below normal priority by default).
const ROOMY_SMALL_WORKERS: usize = 6;

/// Installed memory from which a small processor keeps
/// [`ROOMY_SMALL_WORKERS`]: a 24 GB PC, which `total_ram_gib` reports as 23
/// (rounded down).
const ROOMY_RAM_GIB: u64 = 23;

/// Unset `CLANCY_DSTORAGE_WORKERS`'s workers for `parallelism` processors the
/// process may run on: one for each, up to [`memory_cap`], and to
/// [`SMALL_WORKERS`] on a small processor, but there never under
/// [`ROOMY_SMALL_WORKERS`] (or [`memory_cap`]'s, where less) with
/// [`ROOMY_RAM_GIB`] or more.
fn dstorage_workers_for(ram_gib: Option<u64>, parallelism: usize) -> usize {
    let cap = memory_cap(ram_gib);
    let workers = parallelism.max(1).min(cap);
    if !clancy_core::processors::is_small(parallelism) {
        return workers;
    }
    let small = if ram_gib.is_some_and(|gb| gb >= ROOMY_RAM_GIB) {
        SMALL_WORKERS.max(cap.min(ROOMY_SMALL_WORKERS))
    } else {
        SMALL_WORKERS
    };
    workers.min(small)
}

/// The scheduler, with its workers started on first use; `None` if not
/// even one worker could start.
fn scheduler() -> Option<&'static Scheduler> {
    static SCHEDULER: OnceLock<Option<Scheduler>> = OnceLock::new();
    static STARTED: std::sync::Once = std::sync::Once::new();
    let scheduler = SCHEDULER
        .get_or_init(|| {
            Some(Scheduler {
                lanes: Mutex::new(Lanes {
                    lanes: HashMap::new(),
                    destinations: Default::default(),
                    next_id: 0,
                    next_seq: 0,
                    staged: 0,
                    staging: staging_for(STAGING),
                    starved: false,
                    blocked: None,
                    clock: [0; PRIORITY_CLASSES],
                    now: 0,
                    lane_now: [0; PRIORITY_CLASSES],
                    waiting: 0,
                    held_since: None,
                    urgent: catchup::policy().urgent,
                    in_order: catchup::policy().in_order,
                    ahead_of_order: 0,
                    turns: [0; PRIORITY_CLASSES],
                }),
                work: Condvar::new(),
                finished: Condvar::new(),
                help: Condvar::new(),
                workers_started: AtomicUsize::new(0),
            })
        })
        .as_ref()?;
    STARTED.call_once(|| {
        // Read and said once, before the workers take it.
        worker_priority();
        let parallelism = clancy_core::processors::usable();
        let default_workers = dstorage_workers_for(total_ram_gib(), parallelism);
        let workers = std::env::var("CLANCY_DSTORAGE_WORKERS")
            .or_else(|_| std::env::var("DARNER_DSTORAGE_WORKERS"))
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .map(|n| n.clamp(1, 64))
            .unwrap_or(default_workers);
        let started = (0..workers)
            .filter(|&i| {
                std::thread::Builder::new()
                    .name(format!("dstorage {i}"))
                    .spawn(move || work(scheduler, i, false))
                    .is_ok()
            })
            .count();
        scheduler.workers_started.store(started, Ordering::Release);
        let helpers = (0..catchup::policy().helpers)
            .filter(|i| {
                let slot = workers + i;
                std::thread::Builder::new()
                    .name(format!("dstorage helper {i}"))
                    .spawn(move || work(scheduler, slot, true))
                    .is_ok()
            })
            .count();
        tracing::info!(workers = started, helpers, "dstorage: workers");
        #[cfg(feature = "diagnostics")]
        clancy_gpu::on_report(stats::report);
    });
    available(scheduler)
}

/// The scheduler itself once a worker runs; none when none started, so
/// requests fail instead of waiting on `finished` for a worker that never ran.
fn available(scheduler: &'static Scheduler) -> Option<&'static Scheduler> {
    (scheduler.workers_started.load(Ordering::Acquire) > 0).then_some(scheduler)
}

impl Scheduler {
    fn lock(&self) -> MutexGuard<'_, Lanes> {
        self.lanes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wakes the helpers where they are needed: one, or all (`every`).
    fn call_help(&self, lanes: &Lanes, every: bool) {
        if catchup::policy().helpers == 0 || !self.needs_help(lanes) {
            return;
        }
        if every { self.help.notify_all() } else { self.help.notify_one() }
    }

    fn needs_help(&self, lanes: &Lanes) -> bool {
        let age = lanes.oldest_waiting().map(|s| s.elapsed());
        catchup::needs_help(lanes.waiting, age, self.workers_started.load(Ordering::Relaxed))
    }
}

/// Keeps BCPack requests' decoded bytes in `dir` (a folder of the cache)
/// across runs ([`store`]).
pub fn use_cache(dir: std::path::PathBuf) {
    store::open(dir);
}

/// Requests waiting for a worker and running, over every queue.
#[cfg(feature = "diagnostics")]
fn depth_now() -> (usize, usize) {
    let Some(scheduler) = scheduler() else {
        return (0, 0);
    };
    let lanes = scheduler.lock();
    lanes
        .lanes
        .values()
        .fold((0, 0), |(w, r), l| (w + l.reads.len(), r + l.running.len()))
}

/// The workers' thread priority (`CLANCY_DSTORAGE_PRIORITY`). Never above
/// normal: the title's threads keep theirs over the reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerPriority {
    /// Below normal where a worker computes (inflates, unpacks, detiles) and
    /// holds nothing, normal elsewhere ([`clancy_gpu::heavy`]), the default:
    /// a worker the title's threads stop holds no lock they ask for.
    Computing,
    /// Below normal throughout: the reads take the time the title's threads
    /// leave.
    Below,
    /// Normal, as the title's own threads: on a processor of few cores a
    /// read the title waits for (a line of dialogue, a message on screen)
    /// is not held behind them.
    Normal,
}

/// [`WorkerPriority`] by `CLANCY_DSTORAGE_PRIORITY`, read once and logged.
fn worker_priority() -> WorkerPriority {
    static PRIORITY: OnceLock<WorkerPriority> = OnceLock::new();
    *PRIORITY.get_or_init(|| {
        let small = clancy_core::processors::small();
        let priority = worker_priority_for(std::env::var_os("CLANCY_DSTORAGE_PRIORITY").as_deref(), small);
        tracing::info!(?priority, small, "dstorage: workers' thread priority (CLANCY_DSTORAGE_PRIORITY)");
        priority
    })
}

/// [`worker_priority`] for `value`: `normal` (or `0`, Windows' number for
/// it), `below` (or `-1`), `computing`; unset, empty or another word (warned of): normal on
/// a small processor (`small`, 12 logical processors or fewer), where reads
/// below normal waited behind the title's threads (a player's six-core PC:
/// 120 to 165 ms a request; the A/B on six cores showed no frame-rate cost),
/// below normal in its computing on a larger one.
fn worker_priority_for(value: Option<&std::ffi::OsStr>, small: bool) -> WorkerPriority {
    const WORDS: [&str; 5] = ["normal", "0", "below", "-1", "computing"];
    match clancy_core::switch::word_in("CLANCY_DSTORAGE_PRIORITY", value, &WORDS) {
        Some(w) if WORDS[..2].contains(&w) => WorkerPriority::Normal,
        Some("computing") => WorkerPriority::Computing,
        Some(_) => WorkerPriority::Below,
        None if small => WorkerPriority::Normal,
        None => WorkerPriority::Computing,
    }
}

/// A worker, the `slot`th: runs the next read of the most deserving queue.
/// A `helper` ([`catchup`]) only while the others need it.
fn work(scheduler: &'static Scheduler, slot: usize, helper: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL,
        };
        let priority = match worker_priority() {
            WorkerPriority::Below => THREAD_PRIORITY_BELOW_NORMAL,
            WorkerPriority::Normal | WorkerPriority::Computing => THREAD_PRIORITY_NORMAL,
        };
        // SAFETY: the pseudo-handle is valid for the current thread.
        unsafe {
            SetThreadPriority(GetCurrentThread(), priority);
        }
    }
    if worker_priority() == WorkerPriority::Computing {
        clancy_gpu::heavy::below();
    }
    catchup::enter(slot);
    let mut lanes = scheduler.lock();
    loop {
        let job = if helper && !scheduler.needs_help(&lanes) { None } else { lanes.start() };
        let Some(mut job) = job else {
            if helper && kept::any() {
                // Its buffers are not held while it sleeps.
                drop(lanes);
                kept::clear();
                lanes = scheduler.lock();
                continue;
            }
            let signal = if helper { &scheduler.help } else { &scheduler.work };
            lanes = signal.wait(lanes).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        scheduler.call_help(&lanes, false);
        drop(lanes);
        let queued = job.queued.elapsed();
        catchup::runs(slot, Some(job.queued.at()));
        catchup::look();
        stats::started(job.queued);
        // A request that panics fails (E_FAIL) and the worker goes on: a worker lost to it left
        // its job unfinished, and the lane waiting on that job waited for good.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| execute(&job.request, job.into.as_ref())))
            .unwrap_or_else(|panic| {
                let why = panic
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                tracing::error!(why, "dstorage: a request panicked; it fails and the worker goes on");
                Err(E_FAIL)
            });
        // Release source staging budget before synchronous mip landing so another
        // queued read can enter staging without waiting on GPU upload scheduling.
        if matches!(job.into, Some(Destination::Buffer(_))) && job.staging > 0 {
            let mut lanes = scheduler.lock();
            lanes.release_staging(&mut job);
            if std::mem::take(&mut lanes.starved) {
                scheduler.work.notify_all();
            }
        }
        // A read into a mip handle's transient buffer: its bytes are in
        // (or failed), and the buffer it completes is detiled and its copy
        // queued here, before the status entry after it is written
        // (`Lanes::finish`): a view the title writes after the status never
        // names a level whose copy is not queued. Its hold on the buffer's
        // memory goes with it.
        let mut land = Duration::ZERO;
        if let Some(into) = job.into.take() {
            let landing = Stamp::now();
            clancy_gpu::mips::landed(into, result.is_ok());
            land = landing.elapsed();
        }
        let spent = stats::spent();
        stats::finished(&job.request, *result.as_ref().unwrap_or(&Served::Failed), &spent);
        // Every build: counted with its time from its Submit, for the minute's lines.
        let total = job.queued.elapsed();
        clancy_gpu::cardmem::storage_request_done(total, result.is_ok());
        clancy_gpu::streamwait::storage_done(&clancy_gpu::streamwait::StorageRequest {
            total,
            queued,
            file_bytes: job.request.file_source().map_or(0, |_| u64::from(job.request.source_size)),
            read: spent.of(Phase::Read),
            inflate: spent.of(Phase::Inflate),
            unpack: spent.of(Phase::Unpack),
            write: spent.of(Phase::Write) + spent.of(Phase::Store),
            land: land.as_nanos() as u64,
        });
        catchup::runs(slot, None);
        // Release the file handle before taking the scheduler lock and before
        // `Lanes::finish` publishes status completion.
        job.request.release_file();
        lanes = scheduler.lock();
        lanes.finish(&job, result.map(drop));
        if std::mem::take(&mut lanes.starved) {
            scheduler.work.notify_all();
        }
        scheduler.finished.notify_all();
        catchup::look();
    }
}

impl Lanes {
    /// When the oldest read no worker has taken was submitted: the first of
    /// some lane, as a lane's are in the order of their Submits.
    fn oldest_waiting(&self) -> Option<Stamp> {
        self.lanes.values().filter_map(|l| l.reads.front()).map(|r| r.2).min_by_key(|s| s.at())
    }

    /// The reads waiting have changed: said to the counts and to the look for
    /// late requests.
    fn waiting_changed(&mut self) {
        if self.waiting == 0 {
            self.held_since = None;
        }
        clancy_gpu::streamwait::storage_waiting(self.waiting);
        if catchup::policy() != catchup::Policy::default() {
            catchup::waits(self.oldest_waiting().map(Stamp::at));
        }
    }

    /// Starts the next read of the class with the least virtual time, from
    /// its lane that has started the fewest bytes, if the staging buffer
    /// has room for it (or nothing else holds any). If the winning lane's
    /// front request exceeds remaining staging, allows up to `MAX_HOL_BYPASS`
    /// smaller front requests from other lanes to bypass; after those the
    /// next staging is the blocked winner's, whoever would win meanwhile,
    /// and only requests that hold none go by until in-flight staging drains
    /// enough for it (or `staged == 0` for oversized requests).
    fn start(&mut self) -> Option<Job> {
        if let Some(blocked) = self.blocked {
            let still_front = self
                .lanes
                .get(&blocked.lane)
                .and_then(|l| l.reads.front())
                .is_some_and(|(seq, ..)| *seq == blocked.seq);
            if !still_front {
                self.blocked = None;
            }
        }

        let clock = self.clock;
        let staged = self.staged;
        let staging = self.staging;
        let urgent = self.urgent;
        let turns = self.turns;
        let oldest = |class: usize| turns[class] % catchup::OLDEST_EVERY == catchup::OLDEST_EVERY - 1;
        // Within a class: the lane that has started the fewest bytes; on
        // request, the one nearest its next status entry, or the oldest read.
        let in_order = self.in_order;
        let order = |l: &Lane| match (urgent, oldest(l.class)) {
            _ if in_order && l.class == REALTIME => 0,
            (false, _) => l.clock,
            (true, false) => l.bytes_to_status(),
            (true, true) => 0,
        };
        let key = |l: &Lane, seq: u64| (clock[l.class], l.class, order(l), seq);
        // What holds no staging never waits for any.
        let fits = |bytes: u64| bytes == 0 || staged == 0 || staged.saturating_add(bytes) <= staging;

        let (_, winner_id, winner_seq, winner_staging) = self
            .lanes
            .iter()
            .filter_map(|(&id, l)| {
                let (seq, req, _, _) = l.reads.front()?;
                Some((key(l, *seq), id, *seq, staging_bytes(req)))
            })
            .min_by_key(|&(k, _, _, _)| k)?;
        // A read passed as often as it may be is the winner until it starts:
        // what goes by holding no staging moves the clocks and turns, and
        // another winner's staging would keep it waiting for ever.
        let passed = self.blocked.filter(|b| b.bypasses >= MAX_HOL_BYPASS);
        let (winner_id, winner_seq, winner_staging) = passed
            .and_then(|b| Some((b.lane, b.seq, staging_bytes(&self.lanes.get(&b.lane)?.reads.front()?.1))))
            .unwrap_or((winner_id, winner_seq, winner_staging));

        let id = if fits(winner_staging) {
            if self.blocked.is_some_and(|b| b.seq == winner_seq) {
                self.blocked = None;
            }
            // What the title asks after goes before the oldest, not for ever.
            let ahead = (in_order && passed.is_none() && self.ahead_of_order < MOST_AHEAD).then(|| self.polled(winner_id, fits)).flatten();
            // Another class's turn says nothing of this one's order.
            if self.lanes.get(&winner_id).is_some_and(|l| l.class == REALTIME) {
                self.ahead_of_order = if ahead.is_some() { self.ahead_of_order + 1 } else { 0 };
            }
            ahead.unwrap_or(winner_id)
        } else {
            // Only an older read takes the place of one blocked already, with
            // its count: a newer one's start would clear it, and the older
            // would be counted from nothing each time.
            let bypasses = self.blocked.map_or(0, |b| b.bypasses);
            if self.blocked.is_none_or(|b| winner_seq < b.seq) {
                self.blocked = Some(BlockedWinner {
                    lane: winner_id,
                    seq: winner_seq,
                    bypasses,
                });
            }
            // Past the bound only what holds no staging goes by: it keeps the
            // winner waiting no longer.
            let capped = bypasses >= MAX_HOL_BYPASS;
            let Some(bypass_id) = self
                .lanes
                .iter()
                .filter_map(|(&id, l)| {
                    let (seq, req, _, _) = l.reads.front()?;
                    let bytes = staging_bytes(req);
                    (if capped { bytes == 0 } else { fits(bytes) }).then_some((key(l, *seq), id))
                })
                .min_by_key(|&(k, _)| k)
                .map(|(_, id)| id)
            else {
                self.no_staging();
                return None;
            };
            bypass_id
        };
        let winner_clock = self.lanes.get(&winner_id).filter(|l| in_order && l.class == REALTIME).map(|l| l.clock);
        let lane = self.lanes.get_mut(&id)?;
        let class = lane.class;
        let (seq, request, queued, into) = lane.reads.pop_front()?;
        if let Some(since) = self.held_since.take() {
            clancy_gpu::streamwait::storage_held(since.elapsed());
        }
        let staging = staging_bytes(&request);
        // Every start that takes staging puts a blocked read off, one that won
        // its own turn too.
        if let Some(blocked) = self.blocked.as_mut().filter(|b| staging > 0 && b.seq != seq) {
            blocked.bypasses += 1;
        }
        lane.running.insert(seq, request.address_destination());
        self.staged += staging;
        let size = cost_bytes(&request);
        lane.batch_started(size);
        self.now = self.clock[class];
        self.clock[class] += size * COST[class];
        self.lane_now[class] = winner_clock.filter(|_| class == REALTIME).unwrap_or(lane.clock);
        lane.clock += size;
        self.waiting -= 1;
        self.turns[class] += 1;
        self.waiting_changed();
        Some(Job {
            lane: id,
            seq,
            request,
            into,
            staging,
            queued,
        })
    }

    /// A worker found requests and no staging space for any it may start.
    fn no_staging(&mut self) {
        self.starved = true;
        self.held_since.get_or_insert_with(Instant::now);
        stats::refused();
    }

    /// The real-time queue the title asks after, other than `winner`, the
    /// oldest one's: its next read is before a status entry the title has
    /// found pending, and fits. The title keeps a queue for each slot of its
    /// streaming ring and takes the slots in their order, so only the oldest
    /// slot's entry is asked after; any other one that is asked after is a
    /// read a thread of the title waits for now. The earliest asked first.
    fn polled(&self, winner: u64, fits: impl Fn(u64) -> bool) -> Option<u64> {
        if self.lanes.get(&winner)?.class != REALTIME {
            return None;
        }
        self.lanes
            .iter()
            .filter(|&(&id, l)| id != winner && l.class == REALTIME)
            .filter_map(|(&id, l)| {
                let (seq, request, ..) = l.reads.front()?;
                let (entry, status) = l.statuses.front()?;
                (seq < entry && fits(staging_bytes(request))).then_some((status.polled()?, *seq, id))
            })
            .min()
            .map(|(.., id)| id)
    }

    fn release_staging(&mut self, job: &mut Job) {
        self.staged -= std::mem::take(&mut job.staging);
    }

    fn finish(&mut self, job: &Job, result: Result<(), HRESULT>) {
        self.staged -= job.staging;
        if let Some(lane) = self.lanes.get_mut(&job.lane) {
            if let Some(dest) = lane.running.remove(&job.seq) { self.destinations.remove(dest); }
            if let Err(hr) = result {
                lane.failures.insert(job.seq, hr);
            }
            lane.flush();
        }
    }

    /// Moves a queue's enqueued commands to the workers (on the title's
    /// Submit, or because the queue fills).
    fn submit(&mut self, id: u64) {
        let Some(class) = self.lanes.get(&id).map(|l| l.class) else {
            return;
        };
        // A class that had nothing waiting starts from now, not from the
        // credit it left behind.
        if !self
            .lanes
            .values()
            .any(|l| l.class == class && !l.reads.is_empty())
        {
            self.clock[class] = self.clock[class].max(self.now);
        }
        let Some(lane) = self.lanes.get_mut(&id) else {
            return;
        };
        if lane.reads.is_empty() {
            lane.clock = lane.clock.max(self.lane_now[class]);
        }
        let now = Stamp::now();
        for command in lane.unsubmitted.drain(..) {
            let seq = self.next_seq;
            self.next_seq += 1;
            match command {
                Command::Read(request, into) => {
                    lane.loose += cost_bytes(&request);
                    self.waiting += 1;
                    lane.reads.push_back((seq, request, now, into));
                }
                Command::Status(mut status) => {
                    status.submitted = now;
                    if lane.loose > 0 {
                        lane.batches.push_back((seq, std::mem::take(&mut lane.loose)));
                    }
                    lane.statuses.push_back((seq, status));
                }
            }
        }
        lane.flush();
        stats::depth(self.waiting);
        self.waiting_changed();
    }
}

impl Lane {
    fn new(priority: i8, capacity: u16) -> Lane {
        Lane {
            class: priority.clamp(-1, 2).wrapping_add(1) as usize,
            capacity: usize::from(capacity),
            clock: 0,
            unsubmitted: Vec::new(),
            reads: VecDeque::new(),
            statuses: VecDeque::new(),
            batches: VecDeque::new(),
            loose: 0,
            running: BTreeMap::new(),
            failures: BTreeMap::new(),
            closed: false,
        }
    }

    /// Bytes of reads still to start before the lane's next status entry
    /// that waits for any (of all of them, where none does).
    fn bytes_to_status(&self) -> u64 {
        self.batches.front().map_or(self.loose, |b| b.1)
    }

    /// The first read of `size` ([`cost_bytes`]) started: it leaves its batch.
    fn batch_started(&mut self, size: u64) {
        match self.batches.front_mut() {
            Some((_, left)) => {
                *left = left.saturating_sub(size);
                if *left == 0 {
                    self.batches.pop_front();
                }
            }
            None => self.loose = self.loose.saturating_sub(size),
        }
    }

    /// Requests and status entries held, submitted or not.
    fn entries(&self) -> usize {
        self.unsubmitted.len() + self.reads.len() + self.statuses.len() + self.running.len()
    }

    /// Writes the status entries whose earlier reads have all finished.
    fn flush(&mut self) {
        while let Some(&(seq, _)) = self.statuses.front() {
            let waiting = self.reads.front().map(|r| r.0);
            if waiting.into_iter().chain(self.running.first_key_value().map(|r| *r.0)).any(|s| s < seq) {
                return;
            }
            let Some((_, status)) = self.statuses.pop_front() else {
                return;
            };
            let later = self.failures.split_off(&seq);
            let first = std::mem::replace(&mut self.failures, later)
                .into_values()
                .next();
            status
                .entry()
                .store(first.unwrap_or(S_OK), Ordering::Release);
            stats::status_written(status.submitted);
        }
    }
}

/// What a request counts for between the lanes, in bytes.
fn cost_bytes(request: &Request) -> u64 {
    u64::from(request.destination_size.max(request.source_size)).max(1)
}

/// Staging bytes a request holds while it runs: what it buffers between
/// the file and the destination. A plain file read has a bounce buffer too,
/// counted over [`PLAIN_FREE`]; zlib before BCPack also holds the inflated
/// source alongside the input.
fn staging_bytes(request: &Request) -> u64 {
    let plain = request.options & (ZLIB | BCPACK) == 0 && request.source_size <= PLAIN_FREE;
    let file = request.options & MEMORY_SOURCE == 0 && !plain;
    let two_stages = request.options & ZLIB != 0 && request.options & BCPACK != 0;
    u64::from(file) * u64::from(request.source_size)
        + u64::from(two_stages) * u64::from(request.intermediate_size)
}

/// Notifies `clancy_gpu::mips` that an unrun read's transient mip buffer failed
/// so its buffer and open mip-change counter are released. Must be called
/// without holding the scheduler lock.
fn drop_unrun(command: Command) {
    if let Command::Read(_, Some(into)) = command {
        clancy_gpu::mips::landed(into, false);
    }
}

/// Ends a queue: what was not started is dropped, and this waits for the
/// reads already running (they write title memory).
fn close_lane(id: u64) {
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut dropped = Vec::new();
    let mut dropped_requests = Vec::new();
    let mut lanes = scheduler.lock();
    let Lanes { lanes: queues, destinations, waiting, .. } = &mut *lanes;
    let Some(lane) = queues.get_mut(&id) else {
        return;
    };
    lane.closed = true;
    *waiting -= lane.reads.len();
    for command in lane.unsubmitted.drain(..) {
        if let Command::Read(r, into) = command {
            destinations.remove(r.address_destination());
            dropped_requests.push(r);
            if let Some(into) = into {
                dropped.push(into);
            }
        }
    }
    for (_, r, _, into) in lane.reads.drain(..) {
        destinations.remove(r.address_destination());
        dropped_requests.push(r);
        if let Some(into) = into {
            dropped.push(into);
        }
    }
    lane.batches.clear();
    lane.loose = 0;
    lane.statuses.clear(); // releases their arrays
    lanes.waiting_changed();
    while lanes.lanes.get(&id).is_some_and(|l| !l.running.is_empty()) {
        lanes = scheduler
            .finished
            .wait(lanes)
            .unwrap_or_else(|e| e.into_inner());
    }
    lanes.lanes.remove(&id);
    scheduler.finished.notify_all();
    drop(lanes);
    drop(dropped_requests);
    for into in dropped {
        clancy_gpu::mips::landed(into, false);
    }
}

/// A read request as the title builds it, 0x48 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    options: u64,
    /// An address, or with `PAGE_DESTINATION` an array of 64 KiB page
    /// numbers (such a request fails, [`execute`]).
    destination: *mut c_void,
    /// With `PAGE_DESTINATION`, the low 16 bits are where in the first page
    /// the destination starts.
    _page_offset: u64,
    destination_size: u32,
    /// Our file object, or with `MEMORY_SOURCE` an address.
    source: *const c_void,
    offset: u64,
    source_size: u32,
    /// Compressed size between two decompression stages; unused here.
    intermediate_size: u32,
    /// Matched by cancellation; the title leaves it 0.
    tag: u64,
    name: *const c_char,
}

impl Request {
    /// The range of title memory the read writes, if it names it by address
    /// (not with `PAGE_DESTINATION`).
    fn address_destination(&self) -> Option<(usize, usize)> {
        (self.options & PAGE_DESTINATION == 0).then_some((self.destination as usize, self.destination_size as usize))
    }

    /// Our file object for a file-backed request (`None` for memory sources,
    /// unsupported options that never dereference `source`, or null).
    fn file_source(&self) -> Option<*mut Instance<File>> {
        (self.options & !(ZLIB | BCPACK) == 0 && !self.source.is_null())
            .then(|| self.source.cast_mut().cast())
    }
}

/// A queued read request, holding a reference on its file source (if any) so
/// releasing an `IDStorageFile` after enqueueing cannot free it while the
/// request is still queued or running.
struct QueuedRequest {
    request: Request,
}

impl QueuedRequest {
    fn new(request: Request) -> Self {
        if let Some(file) = request.file_source() {
            add_ref_instance(file);
        }
        Self { request }
    }

    /// Releases the held file reference early (outside the scheduler lock and
    /// before status completion is published).
    fn release_file(&mut self) {
        if let Some(file) = self.request.file_source() {
            self.request.source = std::ptr::null();
            release(file);
        }
    }
}

impl Drop for QueuedRequest {
    fn drop(&mut self) {
        self.release_file();
    }
}

impl std::ops::Deref for QueuedRequest {
    type Target = Request;

    fn deref(&self) -> &Request {
        &self.request
    }
}

/// Whether a read the layer serves, enqueued and not finished or dropped,
/// writes title memory in `[at, at + len)` by address: the streaming
/// allocator's question before it hands a released block out again
/// (`clancy_gpu::pager` `install`).
pub fn destination_in_flight(at: usize, len: usize) -> bool {
    let Some(scheduler) = scheduler() else {
        return false;
    };
    scheduler.lock().destinations.meets(at, len)
}

// Request options.
/// Inflate zlib (RFC 1950) data.
const ZLIB: u64 = 1;
/// Bits 1-4: decode BCPack data of this BC format number (0: none).
const BCPACK: u64 = 0xf << 1;
/// The destination is physical pages: the title's streaming pager's pool
/// named its pages so, and it does not run (`clancy_gpu::pager`), so every
/// read names its destination by address. A request with it fails, said
/// once ([`execute`]).
const PAGE_DESTINATION: u64 = 1 << 21;
const MEMORY_SOURCE: u64 = 1 << 22;
// Bits 5-20 select a further transform, bit 23 a source in physical pages;
// The title's packages need neither, so requests with them fail.

enum Command {
    /// A read, with where its address destination lies, asked at its
    /// enqueue (`clancy_gpu::mips::destination`; none for page
    /// destinations): from then on the request names that memory, and one
    /// in a mip handle's transient buffer holds the buffer's memory until
    /// the request has run (`clancy_gpu::mips::landed`) or is dropped
    /// unrun (a queue closed).
    Read(QueuedRequest, Option<Destination>),
    Status(Status),
}


/// A status entry to write, holding a reference on its array.
struct Status {
    array: Array,
    index: u32,
    /// When the title submitted it.
    submitted: Stamp,
}

impl Drop for Status {
    fn drop(&mut self) {
        release(self.array);
    }
}

impl Status {
    fn entry(&self) -> &AtomicI32 {
        // SAFETY: we hold a reference; the index was checked when enqueued.
        &unsafe { &*self.array }.state.entries[self.index as usize]
    }

    /// When the title first found it pending; `None` before.
    fn polled(&self) -> Option<u64> {
        // SAFETY: as in `entry`.
        let at = unsafe { &*self.array }.state.polled.get(self.index as usize)?.load(Ordering::Relaxed);
        (at != 0).then_some(at)
    }
}

extern "system" fn enqueue_request(this: QueueRef, request: *const Request) {
    // SAFETY: the title passes its request (null tolerated).
    let Some(&request) = (unsafe { request.as_ref() }) else {
        return;
    };
    let into = request
        .address_destination()
        .map(|(at, len)| clancy_gpu::mips::destination(at, len));
    queue(this, Command::Read(QueuedRequest::new(request), into));
}

extern "system" fn enqueue_status(this: QueueRef, array: Array, index: u32) {
    // SAFETY: the title passes an array we created (null tolerated).
    let Some(state) = (unsafe { array.as_ref() }).map(|a| &a.state) else {
        return;
    };
    let Some(entry) = state.entries.get(index as usize) else {
        tracing::warn!(index, "dstorage: status entry out of range");
        return;
    };
    if let Some(polled) = state.polled.get(index as usize) {
        polled.store(0, Ordering::Relaxed);
    }
    entry.store(E_PENDING, Ordering::Release);
    add_ref_instance(array);
    queue(
        this,
        Command::Status(Status {
            array,
            index,
            submitted: Stamp::now(),
        }),
    );
}

/// Adds a command to the queue; blocks while the queue is full. A queue's
/// requests start at the title's Submit and not before.
///
/// The title fills a batch of up to 4,095 requests into a queue of 4,159
/// (`g_xmem_stream_batch_request_limit` 4095, set by sub_1428CB7D0; the
/// queue line in the log says its capacity) and only at its own Submit
/// (`xmem_pager_submit_vfn` 0x1400E88F0) makes their destinations: first
/// `xmem_pager_flush` 0x140F2C470 maps the batch's pages in its CPU window
/// (`XMemMapPhysicalPagesScatter`) and its GPU window (the page-mapping
/// copies) and writes each mapped page's physical frame into
/// `g_xmem_pager_page_frames` (`xmem_pager_set_page_frame` 0x1455AA6A0,
/// called only there), the array a page-destination request names; then
/// it enqueues the status entry and submits. A request started before
/// that reads the page array of the last mapping of those pages (no code
/// clears an entry when a page is unmapped: `xmem_pager_take_page_frame`
/// 0x14221BA60 leaves it) or zeros (`filled`), and an address destination
/// in the CPU window is written before its pages are mapped there: the
/// bytes go to the pages of the range's previous owner, and the pages the
/// title's resource gets keep what they held. The title sees the request
/// complete all the same and places the resource.
///
/// A queue submits on its own only when it is full and the title could
/// otherwise wait for room forever (never with the title's batches, which
/// fit).
fn queue(this: QueueRef, command: Command) {
    // SAFETY: a queue we created and the title still holds.
    let id = unsafe { &*this }.state.id;
    let Some(scheduler) = scheduler() else {
        drop_unrun(command);
        return;
    };
    let mut lanes = scheduler.lock();
    loop {
        let Some(lane) = lanes.lanes.get(&id).filter(|l| !l.closed) else {
            drop(lanes);
            drop_unrun(command);
            return; // closed: dropped (a status releases its array; mip reads land failed)
        };
        // One slot stays free, as the console's count of empty slots says.
        if lane.entries() + 1 < lane.capacity.max(2) {
            break;
        }
        // Full with commands the title has not submitted: nothing would
        // ever make room. They go now.
        if !lane.unsubmitted.is_empty() {
            lanes.submit(id);
            scheduler.work.notify_all();
            continue;
        }
        lanes = scheduler
            .finished
            .wait(lanes)
            .unwrap_or_else(|e| e.into_inner());
    }
    let Lanes { lanes: queues, destinations, .. } = &mut *lanes;
    let Some(lane) = queues.get_mut(&id) else {
        drop(lanes);
        drop_unrun(command);
        return;
    };
    if let Command::Read(r, _) = &command { destinations.add(r.address_destination()); }
    lane.unsubmitted.push(command);
}

extern "system" fn submit(this: QueueRef) {
    let _zone = clancy_tracy::zone!("dstorage: the title submits");
    // SAFETY: as above.
    let id = unsafe { &*this }.state.id;
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut lanes = scheduler.lock();
    let pending = lanes.lanes.get(&id).map_or(0, |l| l.unsubmitted.len());
    tracing::trace!(commands = pending, "dstorage: submit");
    lanes.submit(id);
    scheduler.call_help(&lanes, true);
    drop(lanes);
    catchup::look();
    // At most one read each can start: a worker per submitted command, not
    // the whole pool to contend for the lock and go back to sleep (a worker
    // that is running takes the next read itself when it finishes).
    for _ in 0..pending.clamp(1, 64) {
        scheduler.work.notify_one();
    }
}

/// Ends the queue whatever its reference count: what was not started never
/// completes, and this returns once the reads already running have
/// finished. The title calls this, not `Release`.
extern "system" fn close(this: QueueRef) {
    // SAFETY: as above.
    close_lane(unsafe { &*this }.state.id);
}

/// A short actionable hint for common source-data failures.
fn failure_hint(hr: HRESULT) -> Option<&'static str> {
    match hr {
        INVALID_DATA => Some(
            "the compressed source was rejected as invalid; if this repeats for one title, verify its game files",
        ),
        E_OUTOFMEMORY => Some(
            "the PC had no memory left for the read; close other programs or make the page file larger",
        ),
        END_OF_FILE => Some(
            "the requested range extends past the source length; check the request offset and file size",
        ),
        _ => None,
    }
}

/// The file a request reads (none for a memory source, or without one).
fn file_of(request: &Request) -> Option<&File> {
    if request.options & MEMORY_SOURCE != 0 || request.source.is_null() {
        return None;
    }
    // SAFETY: a file object we created; `QueuedRequest` holds a reference on
    // it until the request finishes.
    Some(&unsafe { &*request.source.cast::<Instance<File>>() }.state)
}

/// Says why a request failed; its result.
fn fail(request: &Request, hr: HRESULT, why: &str) -> HRESULT {
    tracing::warn!(
        file = file_of(request).map(File::name),
        options = format_args!("{:#x}", request.options),
        offset = request.offset,
        source_size = request.source_size,
        destination_size = request.destination_size,
        intermediate_size = request.intermediate_size,
        tag = request.tag,
        name = text(request.name),
        hr = format_args!("{:#010x}", hr as u32),
        hint = ?failure_hint(hr),
        "dstorage: request failed: {why}"
    );
    hr
}

/// [`execute_once`], and once more from the file where what it read did not unpack: a drive or
/// memory that fails now and then gives other bytes the second time. The title ends itself at a
/// read that failed for good, so its crash report is told which one it was.
fn execute(request: &Request, into: Option<&Destination>) -> Result<Served, HRESULT> {
    let mut done = execute_once(request, into);
    let Some(file) = file_of(request) else { return done };
    if matches!(done, Err(INVALID_DATA)) {
        done = execute_once(request, into);
        if done.is_ok() {
            tracing::warn!(
                file = file.name(),
                offset = request.offset,
                "dstorage: the same data read again was good: this PC's drive or memory gave other bytes the first time"
            );
        }
    }
    if let Err(hr) = done {
        let why = if the_drive_failed(hr) {
            "the drive stopped answering"
        } else if hr == INVALID_DATA || hr == END_OF_FILE {
            "the file is damaged"
        } else {
            "the read failed"
        };
        clancy_loader::read_failed(format!("{} at {}, {why} ({:#010x})", file.name(), request.offset, hr as u32));
    }
    done
}

/// Reads, inflates and/or unpacks, and writes one request; how it was
/// served.
fn execute_once(request: &Request, into: Option<&Destination>) -> Result<Served, HRESULT> {
    let _zone = clancy_tracy::zone!("dstorage: request", "{} B", request.destination_size);
    let options = request.options;
    let fail = |hr: HRESULT, why: &str| fail(request, hr, why);
    if options & PAGE_DESTINATION != 0 {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!(
                options = format_args!("{options:#x}"),
                destination_size = request.destination_size,
                name = text(request.name),
                "dstorage: requests that name their destination by physical pages are not supported: they fail \
                 with their destinations unwritten"
            );
        });
        return Err(E_NOTIMPL);
    }
    if options & !(ZLIB | BCPACK | MEMORY_SOURCE) != 0 {
        return Err(fail(E_NOTIMPL, "unsupported options"));
    }
    if request.source.is_null() || request.destination.is_null() {
        return Err(fail(E_INVALIDARG, "no source or destination"));
    }
    let bc = ((options & BCPACK) >> 1) as u8;
    let size = request.destination_size as usize;
    if size == 524_288 && file_of(request).is_some_and(|f| f.is_platform_ttpf) {
        match into {
            Some(Destination::Buffer(hold)) => clancy_gpu::mips::note_platform_ttpf(hold),
            Some(Destination::Title) => {
                if let Some((addr, len)) = request.address_destination() {
                    clancy_gpu::controller_art::register_title_range(addr as u64, len as u64);
                }
            }
            _ => {}
        }
    }
    if options & (ZLIB | BCPACK) == 0 {
        if request.source_size > request.destination_size {
            return Err(fail(E_INVALIDARG, "source larger than destination"));
        }
        let size = request.source_size as usize;
        if !matches!(into, Some(Destination::Title | Destination::Buffer(_))) {
            return Err(fail(E_INVALIDARG, "copying"));
        }
        // A file read into a title address is the kernel's write, and the
        // kernel does not fault into the GPU side's guard: a block guarded
        // again between `kernel_write_begins` and the read (the guard over all
        // the views of a page protects other views from other threads) made
        // the read fail with ERROR_INVALID_USER_BUFFER, and the title stops
        // at the failed request (runs amd-C and amd-C2, seconds after the
        // world's first frame). It is read beside and copied in: our copy
        // faults into the guard like the title's own writes.
        // Opening title pages before file I/O leaves them exposed throughout
        // the disk wait, and reports a write even if no bytes could be read.
        let bytes = if options & MEMORY_SOURCE == 0 {
            Some(read_file_bytes(request).map_err(|hr| fail(hr, "reading the plain source"))?)
        } else { None };
        let written = stats::timed(Phase::Write, || {
            into_destination(request, into, size, |out| {
                if let Some(data) = &bytes { out.copy_from_slice(data); }
                else { read_into(request, out)?; }
                Ok(size)
            })
        });
        if let Some(bytes) = bytes {
            kept::give(bytes);
        }
        return written.map(|()| Served::Plain).map_err(|hr| fail(hr, "copying"));
    }
    // Decoded zlib kept in memory: a plain zlib request decoded a little
    // earlier is copied from there, with no read and no inflate.
    let reuse = if bc == 0 { inflate_cache::look(request) } else { None };
    if let Some(inflate_cache::Reuse::Hit(hit)) = &reuse {
        let n = hit.bytes.len().min(size);
        stats::timed(Phase::Write, || {
            into_destination(request, into, size, |out| {
                out[..n].copy_from_slice(&hit.bytes[..n]);
                Ok(n)
            })
        })?;
        hit.served();
        return Ok(Served::Reused);
    }
    let miss = match reuse {
        Some(inflate_cache::Reuse::Miss(key)) => Some((key, std::time::Instant::now())),
        _ => None,
    };
    let tables = if bc != 0 { Some(bcpack_tables()?) } else { None };
    // The store: a BCPack request from a file it holds is written from
    // there, through the same destination path as a decode.
    let wanted = store::wanted(request, file_id(request));
    let stored = wanted.as_ref().and_then(|w| stats::timed(Phase::Store, || w.get()));
    if let (Some(wanted), Some(stored)) = (&wanted, stored) {
        let bytes = stored.bytes();
        if store::check() {
            let mut decoded = vec![0; size];
            let n = unpacked_source(request, bc)
                .and_then(|source| unpack(request, bc, tables, &source, &mut decoded))
                .ok();
            wanted.checked(request, bytes, n.map(|n| &decoded[..n]));
        }
        let n = bytes.len().min(size);
        stats::timed(Phase::Write, || {
            into_destination(request, into, size, |out| {
                out[..n].copy_from_slice(&bytes[..n]);
                Ok(n)
            })
        })?;
        return Ok(Served::Stored);
    }
    let source = unpacked_source(request, bc)?;
    let mut kept = None;
    let mut decoded = None;
    stats::timed(Phase::Write, || {
        into_destination(request, into, size, |out| {
            let n = unpack(request, bc, tables, &source, out)?;
            if let Some(wanted) = &wanted {
                kept = stats::timed(Phase::Store, || wanted.keep(&out[..n]));
            }
            if let Some((_, from)) = &miss {
                let ns = u64::try_from(from.elapsed().as_nanos()).unwrap_or(u64::MAX);
                // Without memory for the copy it is only not kept.
                if let Some(mut copy) = inflate_cache::block(n) {
                    copy.extend_from_slice(&out[..n]);
                    decoded = Some((copy, ns));
                }
            }
            Ok(n)
        })
    })?;
    if let (Some((key, _)), Some((bytes, ns))) = (miss, decoded) {
        inflate_cache::keep(key, bytes, ns);
    }
    if let Cow::Owned(source) = source {
        kept::give(source);
    }
    if let (Some(wanted), Some(kept)) = (wanted, kept) {
        wanted.put(kept);
    }
    tracing::trace!(
        options = format_args!("{options:#x}"),
        offset = request.offset,
        size,
        "dstorage: request done"
    );
    Ok(Served::Decoded)
}

/// The store's name for a request's file (none for a memory source).
fn file_id(request: &Request) -> Option<&store::FileId> {
    if request.options & MEMORY_SOURCE != 0 {
        return None;
    }
    // SAFETY: a file object we created; `QueuedRequest` holds a reference on
    // it until the request finishes.
    unsafe { &*request.source.cast::<Instance<File>>() }
        .state
        .id
        .as_ref()
}

/// A compressed request's source as the last stage takes it: read, and
/// with zlib before BCPack (the console's order) inflated.
fn unpacked_source(request: &Request, bc: u8) -> Result<Cow<'static, [u8]>, HRESULT> {
    let source = read_source(request).map_err(|hr| fail(request, hr, "reading the source"))?;
    if bc != 0 && request.options & ZLIB != 0 {
        let mut packed = take_waiting(request.intermediate_size as usize).map_err(|hr| fail(request, hr, "memory for the inflated source"))?;
        let n = inflate(&source, &mut packed).map_err(|hr| fail(request, hr, "zlib"))?;
        packed.truncate(n);
        if let Cow::Owned(source) = source {
            kept::give(source);
        }
        return Ok(Cow::Owned(packed));
    }
    Ok(source)
}

/// The last stage into `out` (the destination's size): BCPack with
/// `tables`, else zlib. Returns the bytes it produced.
fn unpack(request: &Request, bc: u8, tables: Option<&Tables>, source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    match tables {
        Some(tables) => stats::timed(Phase::Unpack, || {
            let _heavy = clancy_gpu::heavy::stretch();
            match fast_bcpack() {
                Some(fast) => fast.decode(bc, source, out, tables),
                None => bcpack::decode(bc, source, out, tables),
            }
        })
            .map(|()| out.len())
            .map_err(|e| fail(request, INVALID_DATA, &e.to_string())),
        None => inflate(source, out).map_err(|hr| fail(request, hr, "zlib")),
    }
}

/// Inflates a zlib stream into `out`, returning the bytes written. A stream
/// that ends short of `out` passes: the title's chunks fill it exactly, and
/// nothing says that is required.
fn inflate(source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    let _zone = clancy_tracy::zone!("dstorage: inflate");
    let _heavy = clancy_gpu::heavy::stretch();
    stats::timed(Phase::Inflate, || inflate_into(source, out))
}

fn inflate_into(source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    inflate::inflate(source, out).ok_or(INVALID_DATA)
}

/// The BCPack format's constant tables, parsed once for the process. If
/// they do not parse every BCPack request fails: one warning, then debug.
fn bcpack_tables() -> Result<&'static Tables, HRESULT> {
    static TABLES: OnceLock<Result<Tables, String>> = OnceLock::new();
    static WARNED: AtomicBool = AtomicBool::new(false);
    match TABLES.get_or_init(load_bcpack_tables) {
        Ok(tables) => Ok(tables),
        Err(why) if !WARNED.swap(true, Ordering::Relaxed) => {
            tracing::warn!("dstorage: BCPack requests fail: {why}");
            Err(E_NOTIMPL)
        }
        Err(_) => {
            tracing::trace!("dstorage: BCPack request failed: no tables");
            Err(E_NOTIMPL)
        }
    }
}

/// `CLANCY_FAST_BCPACK=1`: BCPack by the faster decoder
/// (`clancy_formats::bcpack_fast`), into the same bytes; a stream it refuses
/// goes to clancy's own. Off by default; `None` without it.
fn fast_bcpack() -> Option<&'static bcpack_fast::Fast> {
    static FAST: OnceLock<Option<bcpack_fast::Fast>> = OnceLock::new();
    FAST.get_or_init(|| {
        let on = clancy_core::switch::on("CLANCY_FAST_BCPACK");
        let fast = on.then(bcpack_fast::Fast::builtin).flatten();
        tracing::info!(on, taken = fast.is_some(), "dstorage: BCPack by the faster decoder (CLANCY_FAST_BCPACK)");
        fast
    })
    .as_ref()
}

/// The tables clancy ships with.
fn load_bcpack_tables() -> Result<Tables, String> {
    Tables::builtin().map_err(|e| format!("the built-in BCPack tables: {e}"))
}

/// Reads `request.source`'s file for `source_size` bytes at `offset`.
///
/// The range is checked against the file's length first: a request past the
/// end fails with [`END_OF_FILE`] instead of allocating the size it asked for
/// (a title ask can be `u32::MAX`, 4 GiB) on the way to failing.
///
/// A read its drive failed is tried again after each wait of [`AGAIN`].
fn read_file_bytes(request: &Request) -> Result<Vec<u8>, HRESULT> {
    let mut tries = 0;
    loop {
        let read = read_file_once(request);
        let Some(file) = file_of(request) else { return read };
        match read {
            Err(hr) if short_of_resources(hr) => {
                let Some(&wait) = AGAIN.get(tries) else { return Err(hr) };
                if tries == 0 {
                    tracing::warn!(
                        file = file.name(),
                        offset = request.offset,
                        hr = format_args!("{:#010x}", hr as u32),
                        "dstorage: a read refused for want of memory or the system's resources; it is tried again for a few seconds"
                    );
                }
                std::thread::sleep(wait);
                tries += 1;
            }
            Err(hr) if the_drive_failed(hr) && !file.lost.load(Ordering::Relaxed) => {
                let Some(&wait) = AGAIN.get(tries) else {
                    file.lost.store(true, Ordering::Relaxed);
                    return Err(hr);
                };
                if tries == 0 {
                    tracing::warn!(
                        file = file.name(),
                        offset = request.offset,
                        hr = format_args!("{:#010x}", hr as u32),
                        "dstorage: the drive did not answer a read; it is tried again for a few seconds"
                    );
                }
                std::thread::sleep(wait);
                file.open_again();
                tries += 1;
            }
            Ok(bytes) if tries > 0 => {
                tracing::warn!(file = file.name(), offset = request.offset, tries, "dstorage: the drive answered again");
                return Ok(bytes);
            }
            read => return read,
        }
    }
}

/// [`kept::take`], tried again as a read short of memory is: the title stops at
/// a failed request.
fn take_waiting(len: usize) -> Result<Vec<u8>, HRESULT> {
    for (tries, &wait) in AGAIN.iter().enumerate() {
        match kept::take(len) {
            Err(_) => {
                if tries == 0 {
                    tracing::warn!(len, "dstorage: no memory for a read's decoded bytes; tried again for a few seconds");
                }
                std::thread::sleep(wait);
            }
            taken => return taken,
        }
    }
    kept::take(len)
}

/// One try of [`read_file_bytes`].
fn read_file_once(request: &Request) -> Result<Vec<u8>, HRESULT> {
    let size = request.source_size as usize;
    if size == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: a file object we created; the title keeps it open.
    let state = &unsafe { &*request.source.cast::<Instance<File>>() }.state;
    let again = state.opened_again();
    let file_len = state.len(again.as_deref().unwrap_or(&state.file)).map_err(|error| from_win32(&error))?;
    if request
        .offset
        .checked_add(u64::from(request.source_size))
        .is_none_or(|end| end > file_len)
    {
        return Err(END_OF_FILE);
    }
    let mut bytes = kept::take(size)?;
    read_into(request, &mut bytes)?;
    Ok(bytes)
}

/// Each worker's byte buffers for a request's source and its inflated bytes, kept from one
/// request to the next: a new zeroed `Vec` a request cost its allocation and the system's
/// zeroing of fresh pages, seconds of a weak processor's time over minutes of driving
/// downtown. A buffer taken holds an earlier request's bytes, or zeros past them;
/// every caller writes it whole (a read fills it or fails, and of an inflate only what it wrote
/// is used). Buffers over [`kept::MOST`] are not kept, and at most [`kept::KEPT`] a thread.
mod kept {
    use std::cell::RefCell;

    pub(super) const MOST: usize = 16 << 20;
    pub(super) const KEPT: usize = 2;

    thread_local! {
        static BUFFERS: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
    }

    /// A buffer of `len` bytes: the least kept one large enough, else a new one.
    /// Without memory for it the request fails, not the process.
    pub(super) fn take(len: usize) -> Result<Vec<u8>, super::HRESULT> {
        let found = if len <= MOST {
            BUFFERS.with_borrow_mut(|kept| {
                let at = kept
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| b.capacity() >= len)
                    .min_by_key(|(_, b)| b.capacity())
                    .map(|(i, _)| i)?;
                Some(kept.swap_remove(at))
            })
        } else {
            None
        };
        match found {
            Some(mut buffer) => {
                // Shorter keeps its bytes; longer is zeroed past what it had.
                buffer.resize(len, 0);
                Ok(buffer)
            }
            None => zeroed(len),
        }
    }

    /// A new buffer of `len` zeros, or the error of a request without memory.
    fn zeroed(len: usize) -> Result<Vec<u8>, super::HRESULT> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let layout = std::alloc::Layout::array::<u8>(len).map_err(|_| super::E_OUTOFMEMORY)?;
        // SAFETY: a layout of a size over 0.
        let at = unsafe { std::alloc::alloc_zeroed(layout) };
        if at.is_null() {
            return Err(super::E_OUTOFMEMORY);
        }
        // SAFETY: `len` zeroed bytes of the global allocator, with a byte
        // array's layout, owned by nothing else.
        Ok(unsafe { Vec::from_raw_parts(at, len, len) })
    }

    /// `buffer` is done with: kept for the thread's next [`take`] where there is room.
    pub(super) fn give(buffer: Vec<u8>) {
        if buffer.capacity() == 0 || buffer.capacity() > MOST {
            return;
        }
        BUFFERS.with_borrow_mut(|kept| {
            if kept.len() < KEPT {
                kept.push(buffer);
            } else if let Some(least) = kept.iter_mut().min_by_key(|b| b.capacity())
                && least.capacity() < buffer.capacity()
            {
                *least = buffer;
            }
        });
    }

    /// Whether this thread keeps any buffer.
    pub(super) fn any() -> bool {
        BUFFERS.with_borrow(|kept| !kept.is_empty())
    }

    /// The thread's buffers go.
    pub(super) fn clear() {
        BUFFERS.with_borrow_mut(Vec::clear);
    }

    #[cfg(test)]
    mod tests {
        use super::{KEPT, MOST, give, take};

        #[test]
        fn a_buffer_there_is_no_memory_for_fails_the_request_alone() {
            assert_eq!(take(isize::MAX as usize), Err(super::super::E_OUTOFMEMORY));
        }

        #[test]
        fn a_buffer_is_kept_for_the_threads_next_request() {
            std::thread::spawn(|| {
                let mut a = take(4096).unwrap();
                assert_eq!(a.len(), 4096);
                a.fill(7);
                let at = a.as_ptr();
                give(a);
                // Smaller: the same memory, an earlier request's bytes.
                let b = take(1000).unwrap();
                assert_eq!((b.len(), b.as_ptr()), (1000, at));
                assert!(b.iter().all(|&x| x == 7));
                give(b);
                // Larger than its length now, within its capacity: zeros past what it had.
                let c = take(4096).unwrap();
                assert_eq!(c.as_ptr(), at);
                assert!(c[..1000].iter().all(|&x| x == 7) && c[1000..].iter().all(|&x| x == 0));
                give(c);
                // Larger than any kept: a new one, zeroed.
                let d = take(8192).unwrap();
                assert!(d.iter().all(|&x| x == 0));
                // Over the most: never kept.
                give(vec![0; MOST + 1]);
                for _ in 0..KEPT + 2 {
                    give(vec![0; 64]);
                }
                assert_eq!(super::BUFFERS.with_borrow(Vec::len), KEPT);
                // The larger kept rather than a smaller one.
                assert!(super::BUFFERS.with_borrow(|k| k.iter().any(|b| b.capacity() >= 4096)));
            })
            .join()
            .unwrap();
        }
    }
}

/// A compressed request's source: borrowed from memory, or read from the
/// file.
fn read_source(request: &Request) -> Result<Cow<'static, [u8]>, HRESULT> {
    let _zone = clancy_tracy::zone!("dstorage: read the source");
    let size = request.source_size as usize;
    if request.options & MEMORY_SOURCE != 0 {
        // SAFETY: the title's source holds `size` bytes until completion.
        let bytes = unsafe { std::slice::from_raw_parts(request.source.cast(), size) };
        return Ok(Cow::Borrowed(bytes));
    }
    Ok(Cow::Owned(read_file_bytes(request)?))
}

/// Fills `out` (the source size) from the request's file or memory.
fn read_into(request: &Request, out: &mut [u8]) -> Result<(), HRESULT> {
    let _zone = clancy_tracy::zone!("dstorage: read");
    stats::timed(Phase::Read, || read_from(request, out))
}

/// Limits concurrent archive reads independently of the workers that decode them.
struct FileReadLimit {
    available: Mutex<usize>,
    ready: Condvar,
}

impl FileReadLimit {
    fn acquire(&self) -> FileReadPermit<'_> {
        let available = self.available.lock().unwrap_or_else(|e| e.into_inner());
        let mut available = self.ready.wait_while(available, |n| *n == 0).unwrap_or_else(|e| e.into_inner());
        *available -= 1;
        FileReadPermit(self)
    }
}

struct FileReadPermit<'a>(&'a FileReadLimit);

impl Drop for FileReadPermit<'_> {
    fn drop(&mut self) {
        *self.0.available.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.0.ready.notify_one();
    }
}

fn file_read_limit() -> Option<&'static FileReadLimit> {
    static LIMIT: OnceLock<Option<FileReadLimit>> = OnceLock::new();
    LIMIT.get_or_init(|| {
        let value = std::env::var("CLANCY_DSTORAGE_FILE_READS").ok()?;
        let Ok(reads @ 1..=64) = value.trim().parse::<usize>() else {
            tracing::warn!(%value, "dstorage: CLANCY_DSTORAGE_FILE_READS must be between 1 and 64");
            return None;
        };
        tracing::info!(reads, "dstorage: concurrent archive reads limited");
        Some(FileReadLimit { available: Mutex::new(reads), ready: Condvar::new() })
    }).as_ref()
}

fn read_from(request: &Request, out: &mut [u8]) -> Result<(), HRESULT> {
    if request.options & MEMORY_SOURCE != 0 {
        // SAFETY: the title's source holds `out.len()` bytes until completion.
        out.copy_from_slice(unsafe { std::slice::from_raw_parts(request.source.cast(), out.len()) });
        return Ok(());
    }
    let _permit = file_read_limit().map(FileReadLimit::acquire);
    // SAFETY: a file object we created; `QueuedRequest` holds a reference on
    // it until the request finishes.
    let state = &unsafe { &*request.source.cast::<Instance<File>>() }.state;
    let again = state.opened_again();
    let reader = if again.is_some() { None } else { state.reader() };
    let file = again.as_deref().or(reader.as_ref()).unwrap_or(&state.file);
    let mut done = 0;
    let mut tries = 0;
    let read = loop {
        if done == out.len() {
            break Ok(());
        }
        match file.seek_read(&mut out[done..], request.offset + done as u64) {
            Ok(0) => break Err(END_OF_FILE),
            Ok(n) => done += n,
            Err(error) => {
                // As [`read_file_bytes`]: a read refused for want of resources, or one the drive
                // did not answer, is tried again after each wait of [`AGAIN`], where it stopped.
                let hr = from_win32(&error);
                match AGAIN.get(tries) {
                    Some(&wait) if short_of_resources(hr) || the_drive_failed(hr) => {
                        if tries == 0 {
                            tracing::warn!(
                                offset = request.offset,
                                hr = format_args!("{:#010x}", hr as u32),
                                "dstorage: a read into the title's memory failed; it is tried again for a few seconds"
                            );
                        }
                        std::thread::sleep(wait);
                        tries += 1;
                    }
                    _ => break Err(hr),
                }
            }
        }
    };
    if let Some(reader) = reader {
        state.readers.lock().unwrap_or_else(|e| e.into_inner()).push(reader);
    }
    read
}

/// Runs `fill` on the destination's first `len` bytes; `fill` returns how
/// many it produced. GPU-visible destinations are host memory like the
/// rest (GPU address = CPU address), so the address is written in place.
/// `into` is where the destination lies, asked at the request's enqueue
/// ([`Command::Read`]). One inside a mip handle's transient buffer
/// (`clancy_gpu::mips::read_into`) is the layer's own memory: written
/// there, with nothing announced. One that is a handle, or that runs past
/// such a buffer, is no memory to write: the request fails.
fn into_destination(
    request: &Request,
    into: Option<&Destination>,
    len: usize,
    fill: impl FnOnce(&mut [u8]) -> Result<usize, HRESULT>,
) -> Result<(), HRESULT> {
    let _zone = clancy_tracy::zone!("dstorage: into the destination");
    match into {
        Some(Destination::Title) => {}
        Some(Destination::Buffer(_)) => {
            // SAFETY: the buffer holds the request's `destination_size`
            // bytes, at least `len`, and the request's hold keeps them until
            // it has run.
            let out = unsafe { std::slice::from_raw_parts_mut(request.destination.cast::<u8>(), len) };
            return fill(out).map(drop);
        }
        // (None: a page destination, which `execute` fails before.)
        Some(Destination::Refused) | None => return Err(E_INVALIDARG),
    }
    // Opens the guarded blocks. `fill` writes from user mode (a file read is
    // read beside first, see `execute`), so a block guarded again meanwhile
    // faults into the guard instead of failing the write.
    clancy_gpu::kernel_write_begins(request.destination as usize, len);
    // SAFETY: the title's destination holds `destination_size` bytes, at
    // least `len`, and nothing else writes it until completion.
    let out = unsafe { std::slice::from_raw_parts_mut(request.destination.cast::<u8>(), len) };
    let done = fill(out);
    // The GPU side is told the bytes changed once they are in: `fill` reads
    // the file and decodes, and told before it a submission or a texture
    // drain that began meanwhile took the destination half written, with
    // nothing to tell it again. (After a failure too: part may be written.)
    clancy_gpu::kernel_wrote(request.destination as usize, len);
    done.map(drop)
}

/// Slots by the 2020 order, which the argument shapes at
/// the title's call sites match (0x18, 0x20, 0x30 and 0x40 are called).
/// Spare slots follow, as on the factory: a method a newer interface adds
/// logs its offset instead of jumping into whatever lies past the table.
static QUEUE_VTABLE: Methods<16> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<Queue> as *const (),
    release::<Queue> as *const (),
    enqueue_request as *const (), // 0x18
    enqueue_status as *const (),  // 0x20
    missing::<5> as *const (),    // 0x28 (2020: fence signal)
    submit as *const (),          // 0x30
    missing::<7> as *const (),    // 0x38 (2020: cancel by tag)
    close as *const (),           // 0x40
    missing::<9> as *const (),    // 0x48 (2020: error event)
    missing::<10> as *const (),   // 0x50 (2020: error record)
    missing::<11> as *const (),   // 0x58 (2020: queue info)
    missing::<12> as *const (),
    missing::<13> as *const (),
    missing::<14> as *const (),
    missing::<15> as *const (),
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "dstorage",
        dlls: &["xcrdapi.dll"],
        exports: vec![hle_export!(DStorageGetFactory)],
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    #[test]
    fn the_workers_priority_is_normal_on_a_small_processor_unless_asked_otherwise() {
        use std::ffi::OsStr;
        for small in [false, true] {
            let default = if small { WorkerPriority::Normal } else { WorkerPriority::Computing };
            assert_eq!(worker_priority_for(None, small), default, "small {small}");
            for normal in ["normal", "NORMAL", " Normal ", "0"] {
                assert_eq!(worker_priority_for(Some(OsStr::new(normal)), small), WorkerPriority::Normal, "{normal:?}");
            }
            for below in ["below", "Below", "-1"] {
                assert_eq!(worker_priority_for(Some(OsStr::new(below)), small), WorkerPriority::Below, "{below:?}");
            }
            assert_eq!(worker_priority_for(Some(OsStr::new("computing")), small), WorkerPriority::Computing);
            // Empty, or another word (above normal is no choice, warned of): the default.
            for other in ["", "1", "above", "high", "below normal"] {
                assert_eq!(worker_priority_for(Some(OsStr::new(other)), small), default, "{other:?}");
            }
        }
    }

    #[test]
    fn invalid_source_errors_include_a_repair_hint() {
        assert!(failure_hint(INVALID_DATA).is_some_and(|hint| {
            hint.contains("compressed source") && hint.contains("verify its game files")
        }));
        assert!(failure_hint(END_OF_FILE).is_some_and(|hint| {
            hint.contains("requested range") && hint.contains("file size")
        }));
        assert_eq!(failure_hint(E_INVALIDARG), None);
    }

    /// The queue's table has spare slots past the 2020 ones, each its own
    /// logging stub, so a newer method never jumps past the table.
    #[test]
    fn the_queue_table_has_room_after_its_last_method() {
        let table = &QUEUE_VTABLE.0;
        assert!(table.len() >= 16, "{} slots", table.len());
        let spares = &table[12..];
        assert!(spares.iter().all(|f| !f.is_null()));
        for (i, f) in spares.iter().enumerate() {
            assert!(!spares[..i].contains(f), "spare slot {} repeats", 12 + i);
        }
    }

    #[test]
    fn the_staging_gate_charges_large_plain_files_and_the_overlapping_decode_buffers() {
        let base = Request {
            options: 0, destination: std::ptr::null_mut(), _page_offset: 0, destination_size: 64 << 20,
            source: std::ptr::null(), offset: 0, source_size: 8 << 20, intermediate_size: 24 << 20,
            tag: 0, name: std::ptr::null(),
        };
        let size = |options| staging_bytes(&Request { options, ..base });
        assert_eq!(size(0), 0);
        assert_eq!(staging_bytes(&Request { source_size: (8 << 20) + 1, ..base }), (8 << 20) + 1);
        assert_eq!(size(MEMORY_SOURCE), 0);
        assert_eq!(size(ZLIB), 8 << 20);
        assert_eq!(size(ZLIB | 2), STAGING);
        assert_eq!(size(MEMORY_SOURCE | ZLIB | 2), 24 << 20);
    }

    #[test]
    fn the_staging_buffer_grows_with_the_pcs_memory_from_the_consoles() {
        for (ram, mib) in [(None, 32), (Some(7), 32), (Some(13), 32), (Some(14), 64), (Some(19), 64), (Some(20), 96), (Some(127), 96)] {
            assert_eq!(staging_floor(ram), mib << 20, "{ram:?}");
        }
    }

    #[test]
    fn staging_mb_is_clamped_to_the_documented_range() {
        assert_eq!(staging_mb(Some("16")), Some(16));
        assert_eq!(staging_mb(Some("512")), Some(512));
        assert_eq!(staging_mb(Some("15")), Some(16));
        assert_eq!(staging_mb(Some("513")), Some(512));
        assert_eq!(staging_mb(Some(" 100 ")), Some(100));
    }

    #[test]
    fn a_staging_size_past_u64_clamps_like_a_valid_huge_one() {
        // u64::MAX, 2^64, and u128::MAX: past the old parse width a value
        // used to fall through to the title's size instead of clamping.
        assert_eq!(staging_mb(Some("18446744073709551615")), Some(512));
        assert_eq!(staging_mb(Some("18446744073709551616")), Some(512));
        assert_eq!(staging_mb(Some("340282366920938463463374607431768211455")), Some(512));
        assert_eq!(staging_mb(Some("abc")), None);
        assert_eq!(staging_mb(Some("-5")), None);
        assert_eq!(staging_mb(Some("")), None);
        assert_eq!(staging_mb(None), None);
    }

    /// Workers reading one file at once each read through a handle of
    /// their own, which is kept for the next read.
    #[test]
    fn concurrent_reads_of_a_file_take_handles_of_their_own() {
        let path = std::env::temp_dir().join(format!("clancy-dstorage-readers-{}", std::process::id()));
        let bytes: Vec<u8> = (0..64u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let state = File {
            no_readers: AtomicBool::new(false),
            ..File::new(std::fs::File::open(&path).unwrap(), Some(false), None)
        };
        let (mut a, mut b) = (state.reader().unwrap(), state.reader().unwrap());
        let handles = [state.file.as_raw_handle(), a.as_raw_handle(), b.as_raw_handle()];
        assert!(handles[0] != handles[1] && handles[0] != handles[2] && handles[1] != handles[2]);
        // Each its own file object (a duplicated handle would share one, and
        // its reads would still wait for each other): positions are apart.
        use std::io::Seek;
        a.seek(std::io::SeekFrom::Start(9)).unwrap();
        assert_eq!(b.stream_position().unwrap(), 0);
        state.readers.lock().unwrap().extend([a, b]);

        let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
        let request = Request {
            options: 0, destination: std::ptr::null_mut(), _page_offset: 0, destination_size: 16,
            source: file.cast_const(), offset: 40, source_size: 16, intermediate_size: 0, tag: 0,
            name: std::ptr::null(),
        };
        let mut out = [0u8; 16];
        assert_eq!(read_from(&request, &mut out), Ok(()));
        assert_eq!(out[..], bytes[40..56]);
        let mut past = [0u8; 32];
        assert_eq!(read_from(&request, &mut past), Err(END_OF_FILE));
        // SAFETY: created above and not shared.
        assert_eq!(unsafe { &*file.cast::<Instance<File>>() }.state.readers.lock().unwrap().len(), 2);
        release::<File>(file.cast());
        std::fs::remove_file(&path).unwrap();
    }

    /// Only a drive known not to seek reads side by side: one that seeks,
    /// or one the host can't tell, keeps reading through its one handle.
    #[test]
    fn only_a_drive_known_not_to_seek_reads_side_by_side() {
        let path = std::env::temp_dir().join(format!("clancy-dstorage-seeks-{}", std::process::id()));
        let bytes: Vec<u8> = (0..64u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        for (seeks, side_by_side) in [(Some(false), true), (Some(true), false), (None, false)] {
            let state = File::new(std::fs::File::open(&path).unwrap(), seeks, None);
            assert_eq!(state.reader().is_some(), side_by_side, "{seeks:?}");
            let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
            let request = Request {
                options: 0, destination: std::ptr::null_mut(), _page_offset: 0, destination_size: 16,
                source: file.cast_const(), offset: 8, source_size: 16, intermediate_size: 0, tag: 0,
                name: std::ptr::null(),
            };
            let mut out = [0u8; 16];
            assert_eq!(read_from(&request, &mut out), Ok(()));
            assert_eq!(out[..], bytes[8..24]);
            // A reopened handle is kept for the next read; none is opened otherwise.
            // SAFETY: created above and not shared.
            let kept = unsafe { &*file.cast::<Instance<File>>() }.state.readers.lock().unwrap().len();
            assert_eq!(kept, usize::from(side_by_side), "{seeks:?}");
            release::<File>(file.cast());
        }

        // The real query, through `open_file`: the file starts the way
        // `File::new` says for whatever this drive answers.
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut raw = std::ptr::null_mut();
        assert_eq!(open_file(std::ptr::null(), wide.as_ptr(), std::ptr::null(), &mut raw), 0);
        // SAFETY: just created and not shared.
        let state = &unsafe { &*raw.cast::<Instance<File>>() }.state;
        assert_eq!(state.no_readers.load(Ordering::Relaxed), seek_penalty(&state.file) != Some(false));
        release::<File>(raw.cast());
        std::fs::remove_file(&path).unwrap();
    }

    /// A file the host refuses to reopen (here: held without sharing)
    /// stops trying and reads through its own handle, to the end and past.
    #[test]
    fn a_file_that_cannot_be_reopened_reads_through_its_own_handle() {
        use std::os::windows::fs::OpenOptionsExt;
        let path = std::env::temp_dir().join(format!("clancy-dstorage-unshared-{}", std::process::id()));
        let bytes: Vec<u8> = (0..64u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let file = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let state = File { no_readers: AtomicBool::new(false), ..File::new(file, Some(false), None) };
        assert!(state.reader().is_none());
        assert!(state.no_readers.load(Ordering::Relaxed));

        let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
        let request = |offset| Request {
            options: 0, destination: std::ptr::null_mut(), _page_offset: 0, destination_size: 16,
            source: file.cast_const(), offset, source_size: 16, intermediate_size: 0, tag: 0,
            name: std::ptr::null(),
        };
        for _ in 0..2 {
            let mut out = [0u8; 16];
            assert_eq!(read_from(&request(48), &mut out), Ok(()));
            assert_eq!(out[..], bytes[48..64]);
            assert_eq!(read_from(&request(56), &mut out), Err(END_OF_FILE));
        }
        // SAFETY: created above and not shared.
        assert!(unsafe { &*file.cast::<Instance<File>>() }.state.readers.lock().unwrap().is_empty());
        release::<File>(file.cast());
        std::fs::remove_file(&path).unwrap();
    }

    fn queue_for_test() -> *mut Instance<Queue> {
        let desc = QueueDesc { source_type: 0, capacity: 8, priority: 0, name: std::ptr::null(), unknown: 1 };
        let mut raw = std::ptr::null_mut();
        assert_eq!(create_queue(std::ptr::null(), &desc, std::ptr::null(), &mut raw), S_OK);
        raw.cast()
    }

    #[test]
    fn cancelling_a_queue_leaves_an_overlapping_running_read_protected() {
        let (a, b) = (queue_for_test(), queue_for_test());
        let mut bytes = [0u8; 96];
        let source = [1u8; 32];
        let at = bytes.as_ptr() as usize;
        let r = Request {
            options: MEMORY_SOURCE, destination: bytes.as_mut_ptr().cast(), _page_offset: 0, destination_size: 32,
            source: source.as_ptr().cast(), offset: 0, source_size: 32, intermediate_size: 0, tag: 0, name: std::ptr::null(),
        };
        enqueue_request(a, &r);
        enqueue_request(b, &r);
        enqueue_request(b, &Request { destination: bytes[64..].as_mut_ptr().cast(), ..r });
        assert!(destination_in_flight(at + 64, 32));

        let scheduler = scheduler().unwrap();
        let job = {
            let mut lanes = scheduler.lock();
            // SAFETY: the test holds its newly created queue until `release`.
            let id = unsafe { (*a).state.id };
            lanes.submit(id);
            assert!(lanes.destinations.meets(at, 32));
            let job = lanes.start().expect("the submitted read");
            assert_eq!(job.lane, id);
            job
        };
        close(b);
        assert!(!destination_in_flight(at + 64, 32));
        assert!(destination_in_flight(at + 31, 1));
        scheduler.lock().finish(&job, Err(E_INVALIDARG));
        assert!(!destination_in_flight(at, 32));
        release(a);
        release(b);
    }

    #[test]
    fn dstorage_workers_are_capped_by_installed_memory() {
        assert_eq!(dstorage_workers_for(Some(15), 16), 4);
        assert_eq!(dstorage_workers_for(Some(16), 16), 4);
        assert_eq!(dstorage_workers_for(Some(17), 16), 6);
        assert_eq!(dstorage_workers_for(Some(23), 16), 6);
        assert_eq!(dstorage_workers_for(Some(24), 16), 6);
        assert_eq!(dstorage_workers_for(Some(25), 16), 12);
        assert_eq!(dstorage_workers_for(Some(31), 24), 12);
        assert_eq!(dstorage_workers_for(Some(32), 16), 12);
        assert_eq!(dstorage_workers_for(Some(33), 32), 16);
        assert_eq!(dstorage_workers_for(Some(63), 32), 16);
        assert_eq!(dstorage_workers_for(Some(64), 32), 16);
        assert_eq!(dstorage_workers_for(Some(65), 32), 24);
        assert_eq!(dstorage_workers_for(Some(128), 32), 24);
        assert_eq!(dstorage_workers_for(None, 16), 8);
        assert_eq!(dstorage_workers_for(Some(32), 4), 4);
        assert_eq!(dstorage_workers_for(Some(16), 0), 1);
    }

    #[test]
    fn dstorage_workers_are_four_at_most_on_a_small_processor_with_little_memory() {
        assert_eq!(dstorage_workers_for(Some(15), 12), 4);
        assert_eq!(dstorage_workers_for(Some(16), 12), 4);
        assert_eq!(dstorage_workers_for(Some(22), 12), 4);
        assert_eq!(dstorage_workers_for(None, 12), 4);
        assert_eq!(dstorage_workers_for(Some(15), 8), 4);
        assert_eq!(dstorage_workers_for(Some(15), 3), 3);
        // Past 12, as many as the memory lets.
        assert_eq!(dstorage_workers_for(Some(31), 13), 12);
        assert_eq!(dstorage_workers_for(Some(31), 20), 12);
    }

    #[test]
    fn a_small_processor_with_24_gb_or_more_keeps_six_workers() {
        // 24 GB (reported 23), 32, 64, 128: min(memory cap, 6), never under it.
        assert_eq!(dstorage_workers_for(Some(23), 12), 6);
        assert_eq!(dstorage_workers_for(Some(24), 12), 6);
        assert_eq!(dstorage_workers_for(Some(31), 12), 6);
        assert_eq!(dstorage_workers_for(Some(64), 12), 6);
        assert_eq!(dstorage_workers_for(Some(128), 12), 6);
        assert_eq!(dstorage_workers_for(Some(31), 8), 6);
        // Still no more than one a processor.
        assert_eq!(dstorage_workers_for(Some(31), 6), 6);
        assert_eq!(dstorage_workers_for(Some(31), 4), 4);
        assert_eq!(dstorage_workers_for(Some(31), 3), 3);
        // Never past what the memory itself allows (6 at 23-24 GiB).
        for gb in [23, 24, 31, 64, 128] {
            for p in 1..=12 {
                let n = dstorage_workers_for(Some(gb), p);
                assert!(n <= memory_cap(Some(gb)) && n <= p, "{gb} GiB, {p} processors: {n}");
                assert!(n >= p.min(memory_cap(Some(gb))).min(ROOMY_SMALL_WORKERS), "{gb} GiB, {p} processors: {n}");
            }
        }
    }

    #[test]
    fn scheduler_is_none_when_no_worker_started() {
        // Pure construction: the started count is a field, so no spawn
        // failure needs staging; `available` is the decision `scheduler` makes.
        let with_workers = |started| {
            Box::leak(Box::new(Scheduler {
                lanes: Mutex::new(test_lanes(32 << 20)),
                work: Condvar::new(),
                finished: Condvar::new(),
                help: Condvar::new(),
                workers_started: AtomicUsize::new(started),
            }))
        };
        let none: &'static Scheduler = with_workers(0);
        assert!(available(none).is_none());
        let some: &'static Scheduler = with_workers(1);
        assert!(std::ptr::eq(
            available(some).expect("a worker started"),
            some
        ));
    }

    fn test_lanes(staging: u64) -> Lanes {
        Lanes {
            lanes: HashMap::new(),
            destinations: Default::default(),
            next_id: 0,
            next_seq: 0,
            staged: 0,
            staging,
            starved: false,
            blocked: None,
            clock: [0; PRIORITY_CLASSES],
            now: 0,
            lane_now: [0; PRIORITY_CLASSES],
            waiting: 0,
            held_since: None,
            urgent: false,
            in_order: false,
            ahead_of_order: 0,
            turns: [0; PRIORITY_CLASSES],
        }
    }

    fn test_req(source_size: u32, options: u64) -> Request {
        Request {
            options,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: source_size,
            source: std::ptr::null(),
            offset: 0,
            source_size,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        }
    }

    #[test]
    fn submit_keeps_command_capacity_and_global_read_order_across_batches() {
        let mut lanes = test_lanes(32 << 20);
        lanes.lanes.insert(1, Lane::new(0, 8));
        lanes.lanes.insert(2, Lane::new(0, 8));
        let mut capacity = None;
        let mut address = None;
        for (batch, id) in [1, 2, 1].into_iter().enumerate() {
            let lane = lanes.lanes.get_mut(&id).unwrap();
            for item in 0..4 {
                let mut request = test_req(16, 0);
                request.tag = (batch * 4 + item) as u64;
                lane.unsubmitted.push(Command::Read(QueuedRequest::new(request), None));
            }
            if id == 1 {
                let held = *capacity.get_or_insert(lane.unsubmitted.capacity());
                let at = *address.get_or_insert(lane.unsubmitted.as_ptr());
                assert_eq!(lane.unsubmitted.capacity(), held);
                assert_eq!(lane.unsubmitted.as_ptr(), at);
            }
            lanes.submit(id);
            let lane = &lanes.lanes[&id];
            assert!(lane.unsubmitted.is_empty());
            if id == 1 {
                assert_eq!(lane.unsubmitted.capacity(), capacity.unwrap());
                assert_eq!(lane.unsubmitted.as_ptr(), address.unwrap());
            }
        }
        assert_eq!(lanes.next_seq, 12);
        let mut reads: Vec<_> = lanes.lanes.values().flat_map(|lane| {
            lane.reads.iter().map(|(seq, request, _, _)| (*seq, request.tag))
        }).collect();
        reads.sort_unstable();
        assert_eq!(reads, (0..12).map(|n| (n, n)).collect::<Vec<_>>());
        lanes.submit(1);
        assert_eq!(lanes.next_seq, 12);
        assert_eq!(lanes.lanes[&1].unsubmitted.capacity(), capacity.unwrap());
    }

    fn status_array_for_test(count: u32) -> Array {
        let mut raw = std::ptr::null_mut();
        assert_eq!(create_status_array(std::ptr::null(), count, std::ptr::null(), std::ptr::null(), &mut raw), S_OK);
        raw.cast()
    }

    fn test_status(array: Array, index: u32) -> Command {
        add_ref_instance(array);
        unsafe { &*array }.state.entries[index as usize].store(E_PENDING, Ordering::Release);
        Command::Status(Status { array, index, submitted: Stamp::now() })
    }

    #[test]
    fn repeated_submit_preserves_status_boundaries_and_releases_status_ownership() {
        let array = status_array_for_test(2);
        let mut lanes = test_lanes(32 << 20);
        lanes.lanes.insert(1, Lane::new(0, 8));
        for _ in 0..3 {
            let lane = lanes.lanes.get_mut(&1).unwrap();
            lane.unsubmitted.push(Command::Read(QueuedRequest::new(test_req(16, 0)), None));
            lane.unsubmitted.push(test_status(array, 0));
            lane.unsubmitted.push(Command::Read(QueuedRequest::new(test_req(16, 0)), None));
            lane.unsubmitted.push(test_status(array, 1));
            lanes.submit(1);
            assert_eq!(unsafe { &*array }.refs.load(Ordering::Acquire), 3);
            let first = lanes.start().unwrap();
            let second = lanes.start().unwrap();
            lanes.finish(&second, Err(E_INVALIDARG));
            assert_eq!(status_result(array, 0), E_PENDING);
            assert_eq!(status_result(array, 1), E_PENDING);
            lanes.finish(&first, Ok(()));
            assert_eq!(status_result(array, 0), S_OK);
            assert_eq!(status_result(array, 1), E_INVALIDARG);
            assert_eq!(unsafe { &*array }.refs.load(Ordering::Acquire), 1);
            assert!(lanes.lanes[&1].statuses.is_empty());
            assert!(lanes.lanes[&1].running.is_empty());
        }
        release(array);
    }

    #[test]
    fn closing_unsubmitted_status_releases_ownership_without_completing_it() {
        let queue = queue_for_test();
        let array = status_array_for_test(1);
        enqueue_status(queue, array, 0);
        assert_eq!(unsafe { &*array }.refs.load(Ordering::Acquire), 2);
        close(queue);
        assert_eq!(status_result(array, 0), E_PENDING);
        assert_eq!(unsafe { &*array }.refs.load(Ordering::Acquire), 1);
        release(queue);
        release(array);
    }

    include!("dstorage/submit_bench.rs");

    fn push_read(lanes: &mut Lanes, id: u64, source_size: u32) {
        lanes
            .lanes
            .get_mut(&id)
            .unwrap()
            .unsubmitted
            .push(Command::Read(QueuedRequest::new(test_req(source_size, ZLIB)), None));
        lanes.submit(id);
    }

    /// Puts `count` reads of `size` bytes and a status entry into lane `id`, and submits them.
    fn push_batch(lanes: &mut Lanes, id: u64, count: u32, size: u32, array: Array) {
        let lane = lanes.lanes.get_mut(&id).unwrap();
        for _ in 0..count {
            lane.unsubmitted.push(Command::Read(QueuedRequest::new(test_req(size, 0)), None));
        }
        lane.unsubmitted.push(test_status(array, 0));
        lanes.submit(id);
    }

    #[test]
    fn the_small_batch_goes_before_the_one_read_ahead_only_on_request_and_the_oldest_still_moves() {
        let array = status_array_for_test(1);
        let starts = |urgent: bool| {
            let mut lanes = test_lanes(1 << 30);
            lanes.urgent = urgent;
            // As the title's queues: all real-time.
            lanes.lanes.insert(1, Lane::new(2, 100));
            lanes.lanes.insert(2, Lane::new(2, 100));
            push_batch(&mut lanes, 1, 40, 1 << 20, array);
            push_batch(&mut lanes, 2, 6, 1 << 20, array);
            assert_eq!(lanes.waiting, 46);
            assert_eq!(lanes.lanes[&1].bytes_to_status(), 40 << 20);
            let order: Vec<u64> = (0..46).map(|_| {
                let job = lanes.start().unwrap();
                lanes.finish(&job, Ok(()));
                job.lane
            }).collect();
            assert_eq!(lanes.waiting, 0);
            assert!(lanes.lanes.values().all(|l| l.batches.is_empty() && l.loose == 0));
            order
        };
        // As the console's: turns by bytes started.
        assert_eq!(starts(false)[..6], [1, 2, 1, 2, 1, 2]);
        // On request: the six first, but each fourth start the oldest's.
        assert_eq!(starts(true)[..9], [2, 2, 2, 1, 2, 2, 2, 1, 1]);
        release(array);
    }

    /// The whole of it, on the pool's own threads: a pile of requests raises two workers above
    /// normal at most, the helpers take some, every request is done, and all go back after.
    #[test]
    #[ignore = "sets the pool's variables for the process: run alone"]
    #[cfg(windows)]
    fn late_requests_raise_the_workers_and_let_them_down_after() {
        for (key, value) in [("WORKERS", "3"), ("PRIORITY", "below"), ("LATE_BOOST", "1"), ("URGENT", "1"), ("HELPERS", "2")] {
            // SAFETY: run alone, before any thread of the pool reads it.
            unsafe { std::env::set_var(format!("CLANCY_DSTORAGE_{key}"), value) };
        }
        let data: Vec<u8> = (0..4u32 << 20).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8 & 0x3f).collect();
        let mut c = libdeflater::Compressor::new(libdeflater::CompressionLvl::default());
        let mut source = vec![0; c.zlib_compress_bound(data.len())];
        let n = c.zlib_compress(&data, &mut source).unwrap();
        const REQUESTS: usize = 200;
        let mut out = vec![0u8; data.len() * REQUESTS];
        let desc = QueueDesc { source_type: 0, capacity: 1000, priority: 2, name: std::ptr::null(), unknown: 1 };
        let mut raw = std::ptr::null_mut();
        assert_eq!(create_queue(std::ptr::null(), &desc, std::ptr::null(), &mut raw), S_OK);
        let queue: *mut Instance<Queue> = raw.cast();
        let array = status_array_for_test(1);
        for part in out.chunks_exact_mut(data.len()) {
            enqueue_request(queue, &Request {
                options: MEMORY_SOURCE | ZLIB, destination: part.as_mut_ptr().cast(), _page_offset: 0,
                destination_size: data.len() as u32, source: source.as_ptr().cast(), offset: 0, source_size: n as u32,
                intermediate_size: 0, tag: 0, name: std::ptr::null(),
            });
        }
        enqueue_status(queue, array, 0);
        let started = std::time::Instant::now();
        while catchup::priorities_now().len() < 5 {
            assert!(started.elapsed() < Duration::from_secs(60), "three workers and two helpers start");
            std::thread::sleep(Duration::from_millis(1));
        }
        submit(queue);
        let started = std::time::Instant::now();
        let mut seen = Vec::new();
        while status_result(array, 0) == E_PENDING {
            assert!(started.elapsed() < Duration::from_secs(60), "the requests are not done");
            seen.push(catchup::priorities_now());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(status_result(array, 0), S_OK);
        assert!(out.chunks_exact(data.len()).all(|part| part == data));
        let most = seen.iter().map(|p| p.iter().filter(|&&p| p == 1).count()).max().unwrap();
        println!("{} ms, {} looks, above normal at once: {most}, last: {:?}", started.elapsed().as_millis(), seen.len(), seen.last());
        assert!((1..=catchup::BOOSTED).contains(&most), "{most} above normal at once");
        assert!(seen.iter().flatten().all(|p| (-1..=1).contains(p)));
        // (On a busy PC the thread that lowers them may wait for its turn.)
        let done = std::time::Instant::now();
        while catchup::priorities_now() != [-1; 5] {
            assert!(done.elapsed() < Duration::from_secs(10), "still raised: {:?}", catchup::priorities_now());
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("all back after {} ms", done.elapsed().as_millis());
        close(queue);
        release(queue);
        release(array);
    }

    #[test]
    fn each_class_counts_its_own_turns_for_its_oldest_read() {
        let mut lanes = test_lanes(1 << 30);
        lanes.urgent = true;
        lanes.lanes.insert(1, Lane::new(1, 100));
        lanes.lanes.insert(2, Lane::new(2, 100));
        for _ in 0..6 {
            push_read(&mut lanes, 1, 1 << 20);
            push_read(&mut lanes, 2, 1 << 20);
        }
        while let Some(job) = lanes.start() {
            lanes.finish(&job, Ok(()));
        }
        assert_eq!(lanes.turns[2] + lanes.turns[3], 12);
        assert_eq!((lanes.turns[2], lanes.turns[3]), (6, 6));
        assert_eq!((lanes.turns[0], lanes.turns[1]), (0, 0));
    }

    #[test]
    fn reads_with_no_status_after_them_and_a_later_status_are_one_batch() {
        let array = status_array_for_test(1);
        let mut lanes = test_lanes(1 << 30);
        lanes.lanes.insert(1, Lane::new(2, 100));
        push_read(&mut lanes, 1, 10);
        push_read(&mut lanes, 1, 20);
        assert_eq!(lanes.lanes[&1].bytes_to_status(), 30);
        let job = lanes.start().unwrap();
        lanes.finish(&job, Ok(()));
        assert_eq!(lanes.lanes[&1].bytes_to_status(), 20);
        push_batch(&mut lanes, 1, 1, 5, array);
        assert_eq!(lanes.lanes[&1].batches.len(), 1);
        assert_eq!(lanes.lanes[&1].bytes_to_status(), 25);
        // A status entry with no read before it waits for none.
        push_batch(&mut lanes, 1, 0, 0, array);
        assert_eq!(lanes.lanes[&1].batches.len(), 1);
        while let Some(job) = lanes.start() {
            lanes.finish(&job, Ok(()));
        }
        assert_eq!((lanes.waiting, lanes.lanes[&1].bytes_to_status()), (0, 0));
        assert!(lanes.oldest_waiting().is_none());
        release(array);
    }

    #[test]
    fn queue_priority_preserves_all_four_console_classes() {
        let classes = [-1, 0, 1, 2].map(|priority| Lane::new(priority, 8).class);
        assert_eq!(classes, [0, 1, 2, 3]);
        assert_eq!(Lane::new(i8::MIN, 8).class, 0);
        assert_eq!(Lane::new(i8::MAX, 8).class, 3);
    }

    #[test]
    fn realtime_lane_has_its_own_virtual_clock_after_high_starts() {
        let mut lanes = test_lanes(32 << 20);
        lanes.lanes.insert(1, Lane::new(1, 8));
        lanes.lanes.insert(2, Lane::new(1, 8));
        lanes.lanes.insert(3, Lane::new(2, 8));
        push_read(&mut lanes, 1, 1 << 20);
        push_read(&mut lanes, 2, 1 << 20);
        push_read(&mut lanes, 3, 1 << 20);

        // The first high-priority request ties at virtual time zero and starts
        // before real-time. Once high advances its class clock, real-time must
        // win before another high lane; the old three-class clamp merged them.
        let high = lanes.start().expect("high-priority request starts");
        assert_eq!(high.lane, 1);
        lanes.finish(&high, Ok(()));

        let realtime = lanes.start().expect("real-time request starts next");
        assert_eq!(realtime.lane, 3);
        lanes.finish(&realtime, Ok(()));
    }

    #[test]
    fn the_real_time_class_goes_in_order_and_what_the_title_asks_after_first() {
        let array = status_array_for_test(3);
        // The array of a run with the order on.
        // SAFETY: ours alone, made just above.
        unsafe { &mut *array }.state.polled = (0..3).map(|_| AtomicU64::new(0)).collect();
        let mut lanes = test_lanes(1 << 30);
        (lanes.urgent, lanes.in_order) = (true, true);
        // Two slots of the ring, the first the larger, and a read of its own.
        for (id, reads) in [(1, 6), (2, 1), (3, 5)] {
            lanes.lanes.insert(id, Lane::new(2, 100));
            let lane = lanes.lanes.get_mut(&id).unwrap();
            lane.unsubmitted.extend((0..reads).map(|_| Command::Read(QueuedRequest::new(test_req(1 << 20, 0)), None)));
            lane.unsubmitted.push(test_status(array, id as u32 - 1));
            lanes.submit(id);
        }
        let mut next = || {
            let job = lanes.start().unwrap();
            lanes.finish(&job, Ok(()));
            job.lane
        };
        // In order, though the second slot needs fewer bytes.
        assert_eq!([next(), next()], [1, 1]);
        // The title finds the third's entry pending: three starts, then one of the oldest.
        assert_eq!(status_result(array, 2), E_PENDING);
        assert_eq!((0..10).map(|_| next()).collect::<Vec<_>>(), [3, 3, 3, 1, 3, 3, 1, 1, 1, 2]);
        assert!(lanes.start().is_none() && !lanes.starved && lanes.held_since.is_none());
        release(array);
    }

    #[test]
    fn reads_that_hold_no_staging_pass_a_blocked_one_without_end() {
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 64));
        lanes.lanes.insert(2, Lane::new(0, 64));
        push_read(&mut lanes, 1, 10 << 20);
        let hold = lanes.start().unwrap();
        push_read(&mut lanes, 1, 12 << 20);
        // Plain reads of up to 8 MiB: more than may pass while holding some.
        for _ in 0..3 * MAX_HOL_BYPASS {
            let plain = Command::Read(QueuedRequest::new(test_req(1 << 20, 0)), None);
            lanes.lanes.get_mut(&2).unwrap().unsubmitted.push(plain);
        }
        lanes.submit(2);
        for _ in 0..3 * MAX_HOL_BYPASS {
            let job = lanes.start().expect("holds nothing");
            assert_eq!((job.lane, job.staging), (2, 0));
            lanes.finish(&job, Ok(()));
        }
        assert!(lanes.start().is_none() && lanes.starved);
        // They cost the blocked read none of its turns.
        assert_eq!(lanes.blocked.map(|b| b.bypasses), Some(0));
        lanes.finish(&hold, Ok(()));
        let large = lanes.start().unwrap();
        assert_eq!(large.lane, 1);
        // Nor do they wait for an oversized one.
        lanes.finish(&large, Ok(()));
        push_read(&mut lanes, 1, 20 << 20);
        let oversized = lanes.start().unwrap();
        lanes.lanes.get_mut(&2).unwrap().unsubmitted.push(Command::Read(QueuedRequest::new(test_req(1 << 20, 0)), None));
        lanes.submit(2);
        let plain = lanes.start().expect("holds nothing");
        lanes.finish(&plain, Ok(()));
        lanes.finish(&oversized, Ok(()));
        assert_eq!(lanes.staged, 0);
    }

    #[test]
    fn a_blocked_read_starts_whatever_goes_by() {
        // The small ones' size (MiB), the workers, and plain reads or none: the
        // small ones of the last two fill the staging until one of them waits
        // for it too.
        for (size, workers, plain) in [(6, 4, 2000), (6, 6, 0), (10, 4, 0)] {
            a_blocked_read_starts(size, workers, plain);
        }
    }

    fn a_blocked_read_starts(size: u32, workers: usize, plain: usize) {
        let array = status_array_for_test(1);
        let mut lanes = test_lanes(32 << 20);
        lanes.urgent = true;
        for id in 1..=3 {
            lanes.lanes.insert(id, Lane::new(1, 10_000));
        }
        // The oldest: it wins on the oldest read's turn only (one in four),
        // where a plain read, older than the small ones, goes by it.
        push_read(&mut lanes, 1, 24 << 20);
        for _ in 0..plain {
            let plain = Command::Read(QueuedRequest::new(test_req(1 << 20, 0)), None);
            lanes.lanes.get_mut(&3).unwrap().unsubmitted.push(plain);
        }
        lanes.submit(3);
        // On the other turns the small batches win, holding staging.
        let small = |lanes: &mut Lanes| {
            let lane = lanes.lanes.get_mut(&2).unwrap();
            lane.unsubmitted.push(Command::Read(QueuedRequest::new(test_req(size << 20, ZLIB)), None));
            lane.unsubmitted.push(test_status(array, 0));
            lanes.submit(2);
        };
        for _ in 0..8 {
            small(&mut lanes);
        }
        let mut running = std::collections::VecDeque::new();
        let (mut started, mut blocked) = (None, false);
        for step in 0..1000 {
            while running.len() < workers {
                let Some(job) = lanes.start() else { break };
                match job.lane {
                    1 => started = Some(step),
                    2 => small(&mut lanes),
                    _ => {}
                }
                blocked |= lanes.blocked.is_some_and(|b| b.lane == 1);
                running.push_back(job);
            }
            if started.is_some() {
                break;
            }
            lanes.finish(&running.pop_front().unwrap(), Ok(()));
        }
        assert!(blocked, "it had to wait for staging");
        assert!(started.is_some_and(|step| step < 60), "{size} MiB, {workers} workers: {started:?}");
        for job in running {
            lanes.finish(&job, Ok(()));
        }
        while let Some(job) = lanes.start() {
            lanes.finish(&job, Ok(()));
        }
        release(array);
    }

    #[test]
    fn another_classs_turn_does_not_let_the_oldest_real_time_read_wait_longer() {
        let array = status_array_for_test(2);
        // SAFETY: ours alone, made just above.
        unsafe { &mut *array }.state.polled = (0..2).map(|_| AtomicU64::new(0)).collect();
        let mut lanes = test_lanes(1 << 30);
        lanes.in_order = true;
        for (id, reads) in [(1, 20), (2, 20)] {
            lanes.lanes.insert(id, Lane::new(2, 100));
            let lane = lanes.lanes.get_mut(&id).unwrap();
            lane.unsubmitted.extend((0..reads).map(|_| Command::Read(QueuedRequest::new(test_req(1 << 20, 0)), None)));
            lane.unsubmitted.push(test_status(array, id as u32 - 1));
            lanes.submit(id);
        }
        assert_eq!(status_result(array, 1), E_PENDING);
        lanes.lanes.insert(3, Lane::new(1, 100));
        let mut real_time = Vec::new();
        for _ in 0..8 {
            // A small read of the class below wins every second start.
            push_read(&mut lanes, 3, 1);
            lanes.clock[2] = 0;
            let other = lanes.start().unwrap();
            assert_eq!(other.lane, 3);
            lanes.finish(&other, Ok(()));
            let job = lanes.start().unwrap();
            lanes.finish(&job, Ok(()));
            real_time.push(job.lane);
        }
        assert_eq!(real_time, [2, 2, 2, 1, 2, 2, 2, 1]);
        while let Some(job) = lanes.start() {
            lanes.finish(&job, Ok(()));
        }
        release(array);
    }

    #[test]
    fn a_wait_for_staging_space_lasts_until_the_next_start() {
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(2, 8));
        push_read(&mut lanes, 1, 10 << 20);
        push_read(&mut lanes, 1, 10 << 20);
        let first = lanes.start().unwrap();
        assert!(lanes.start().is_none());
        let since = lanes.held_since.unwrap();
        // Another worker that finds nothing changes nothing.
        assert!(lanes.start().is_none());
        assert_eq!(lanes.held_since, Some(since));
        lanes.finish(&first, Ok(()));
        let second = lanes.start().unwrap();
        assert_eq!(lanes.held_since, None);
        lanes.finish(&second, Ok(()));
    }

    #[test]
    fn start_bypasses_head_of_line_blocking_across_lanes_and_allows_first_large_request() {
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 8));
        lanes.lanes.insert(2, Lane::new(0, 8));

        // First large request (> staging) is still allowed when staged == 0.
        push_read(&mut lanes, 1, 20 << 20);
        let mut large = lanes.start().expect("first large request allowed");
        assert_eq!(large.lane, 1);
        assert_eq!(lanes.staged, 20 << 20);
        lanes.release_staging(&mut large);
        assert_eq!(lanes.staged, 0);
        assert_eq!(large.staging, 0);
        lanes.finish(&large, Ok(()));
        assert_eq!(lanes.staged, 0);

        // Hold 10 MiB in flight; high-priority lane 1 wants 12 MiB (doesn't fit),
        // normal-priority lane 2 wants 4 MiB (fits) -> lane 2 starts instead of HoL blocking.
        push_read(&mut lanes, 2, 10 << 20);
        let hold = lanes.start().expect("10 MiB request fits");
        assert_eq!(lanes.staged, 10 << 20);

        push_read(&mut lanes, 1, 12 << 20);
        push_read(&mut lanes, 2, 4 << 20);

        let small = lanes.start().expect("smaller lane 2 request bypasses HoL");
        assert_eq!(small.lane, 2);
        assert_eq!(lanes.staged, 14 << 20);
        assert!(!lanes.starved);

        // Now only lane 1's 12 MiB remains and doesn't fit -> starved.
        assert!(lanes.start().is_none());
        assert!(lanes.starved);

        lanes.finish(&hold, Ok(()));
        lanes.finish(&small, Ok(()));
        assert_eq!(lanes.staged, 0);
        let now_fits = lanes.start().expect("lane 1 fits once staging freed");
        assert_eq!(now_fits.lane, 1);
        lanes.finish(&now_fits, Ok(()));
    }

    #[test]
    fn start_prevents_hol_starvation_under_sustained_small_requests() {
        // 1. Sustained stream of small requests while a holding job keeps staging > 0.
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 32));
        lanes.lanes.insert(2, Lane::new(0, 64));

        push_read(&mut lanes, 2, 10 << 20);
        let hold = lanes.start().expect("10 MiB hold starts");
        assert_eq!(lanes.staged, 10 << 20);

        push_read(&mut lanes, 1, 12 << 20);
        for _ in 0..8 {
            push_read(&mut lanes, 2, 2 << 20);
        }

        let mut bypasses = 0usize;
        for _ in 0..(MAX_HOL_BYPASS + 4) {
            if let Some(job) = lanes.start() {
                assert_eq!(job.lane, 2, "only small fitting requests may bypass hold");
                bypasses += 1;
                lanes.finish(&job, Ok(()));
                push_read(&mut lanes, 2, 2 << 20);
            } else {
                assert!(lanes.starved);
                break;
            }
        }
        assert_eq!(bypasses, MAX_HOL_BYPASS);

        lanes.finish(&hold, Ok(()));
        assert_eq!(lanes.staged, 0);
        let large = lanes
            .start()
            .expect("blocked large winner starts immediately after drain");
        assert_eq!(large.lane, 1);
        assert_eq!(large.staging, 12 << 20);
        lanes.finish(&large, Ok(()));

        // 2. Partial drain where hold finishes while a 6 MiB bypass stays in flight:
        //    subsequent 6 MiB requests cannot keep staged >= 6 MiB forever.
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 32));
        lanes.lanes.insert(2, Lane::new(0, 64));

        push_read(&mut lanes, 2, 8 << 20);
        let hold = lanes.start().expect("8 MiB hold starts");
        push_read(&mut lanes, 1, 12 << 20);
        push_read(&mut lanes, 2, 6 << 20);
        push_read(&mut lanes, 2, 6 << 20);

        let mut in_flight = lanes.start().expect("first 6 MiB bypasses hold");
        assert_eq!(in_flight.lane, 2);
        lanes.finish(&hold, Ok(()));
        assert_eq!(lanes.staged, 6 << 20);

        let mut total_bypasses = 1usize;
        for _ in 0..MAX_HOL_BYPASS {
            push_read(&mut lanes, 2, 6 << 20);
            if let Some(next) = lanes.start() {
                assert_eq!(next.lane, 2);
                total_bypasses += 1;
                lanes.finish(&in_flight, Ok(()));
                in_flight = next;
            } else {
                assert!(lanes.starved);
                break;
            }
        }
        assert_eq!(total_bypasses, MAX_HOL_BYPASS);
        assert!(lanes.start().is_none());
        assert!(lanes.starved);

        lanes.finish(&in_flight, Ok(()));
        assert_eq!(lanes.staged, 0);
        let large = lanes
            .start()
            .expect("12 MiB winner starts once remaining bypass drains");
        assert_eq!(large.lane, 1);
        lanes.finish(&large, Ok(()));

        // 3. Oversized winner (> staging) still starts at staged == 0 even with small stream.
        let mut lanes = test_lanes(16 << 20);
        lanes.lanes.insert(1, Lane::new(1, 32));
        lanes.lanes.insert(2, Lane::new(0, 64));

        push_read(&mut lanes, 2, 10 << 20);
        let hold = lanes.start().expect("10 MiB hold starts");
        push_read(&mut lanes, 1, 20 << 20);
        for _ in 0..8 {
            push_read(&mut lanes, 2, 2 << 20);
        }

        for _ in 0..MAX_HOL_BYPASS {
            let job = lanes.start().expect("bypass within budget");
            assert_eq!(job.lane, 2);
            lanes.finish(&job, Ok(()));
            push_read(&mut lanes, 2, 2 << 20);
        }
        assert!(lanes.start().is_none());
        assert!(lanes.starved);

        lanes.finish(&hold, Ok(()));
        assert_eq!(lanes.staged, 0);
        let oversized = lanes
            .start()
            .expect("oversized request starts when staged == 0");
        assert_eq!(oversized.lane, 1);
        assert_eq!(lanes.staged, 20 << 20);
        lanes.finish(&oversized, Ok(()));

        let resumed = lanes
            .start()
            .expect("small stream resumes once oversized finishes");
        assert_eq!(resumed.lane, 2);
        lanes.finish(&resumed, Ok(()));
    }

    /// A mip handle with one transient read buffer of `len` bytes asked for
    /// and issued: the handle, the buffer's address, and a hold on its memory.
    ///
    /// The caller keeps the hold to the end of its checks. The tests share
    /// `clancy_gpu::mips` and run in parallel; once a request has landed (or
    /// been dropped unrun) the buffer's memory is freed, and another test's
    /// buffer of that size can be allocated at the same address. A
    /// `destination` question about that address then names the other test's
    /// buffer, not "title memory", whatever this test's own queue did. While
    /// the hold lives the address cannot be given out again, so "the buffer is
    /// gone from the mips" is asked of a range only this test's buffer ever held.
    fn mip_handle_with_buffer(len: u64) -> (u64, *mut u8, Destination) {
        let handle = clancy_gpu::mips::hand_out(&clancy_gpu::mips::Range {
            kind: clancy_gpu::mips::Kind::Whole,
            texinfo: 0x1000,
            class: 0,
            desc: [0; 14],
            first: 0,
            size: len,
            cpu_read: true,
            shifted: false,
            content: None,
        });
        let ptr = clancy_gpu::mips::read_into(handle, 0, len);
        clancy_gpu::mips::issued(handle);
        assert!(clancy_gpu::mips::reads_pending(handle));
        let hold = clancy_gpu::mips::destination(ptr as usize, len as usize);
        assert!(matches!(hold, Destination::Buffer(_)));
        (handle, ptr, hold)
    }

    /// The decoded zlib kept in memory, through the whole request: a plain
    /// zlib request from memory asked again is copied from the cache with the
    /// same bytes and the same length written (its output shorter than the
    /// destination: the tail is left as it was both times), and other source
    /// bytes are decoded anew.
    #[test]
    fn a_zlib_request_asked_again_is_served_from_memory_with_the_same_bytes() {
        let compress = |data: &[u8]| {
            let mut c = libdeflater::Compressor::new(libdeflater::CompressionLvl::default());
            let mut out = vec![0; c.zlib_compress_bound(data.len())];
            let n = c.zlib_compress(data, &mut out).unwrap();
            out.truncate(n);
            out
        };
        // Bytes no other test decodes (the key of a memory source is its bytes).
        let data: Vec<u8> = (0..20_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8 ^ 0x5c).collect();
        let size: u32 = 32 << 10;
        let mut source = compress(&data);
        let (handle, ptr, _hold) = mip_handle_with_buffer(u64::from(size));
        let into = clancy_gpu::mips::destination(ptr as usize, size as usize);
        let request = |source: &[u8]| Request {
            options: ZLIB | MEMORY_SOURCE,
            destination: ptr.cast(),
            _page_offset: 0,
            destination_size: size,
            source: source.as_ptr().cast(),
            offset: 0,
            source_size: source.len() as u32,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        // SAFETY: the mip buffer holds `size` bytes until the handle is released.
        let out = || unsafe { std::slice::from_raw_parts_mut(ptr, size as usize) };

        out().fill(0xaa);
        assert!(matches!(execute_once(&request(&source), Some(&into)), Ok(Served::Decoded)));
        let first = out().to_vec();
        assert_eq!(&first[..data.len()], &data[..]);
        assert!(first[data.len()..].iter().all(|&b| b == 0xaa));

        out().fill(0xaa);
        assert!(matches!(execute_once(&request(&source), Some(&into)), Ok(Served::Reused)));
        assert_eq!(out(), &first[..]);

        // Other source bytes (the title may write them where the first were): not the kept entry.
        let mut other = data.clone();
        other[100] ^= 0xff;
        source = compress(&other);
        out().fill(0xaa);
        assert!(matches!(execute_once(&request(&source), Some(&into)), Ok(Served::Decoded)));
        assert_eq!(&out()[..other.len()], &other[..]);

        clancy_gpu::mips::release(handle);
    }

    #[test]
    fn close_lane_releases_unsubmitted_mip_destinations() {
        let q = queue_for_test();
        let (handle, ptr, _hold) = mip_handle_with_buffer(64);
        let req = Request {
            options: MEMORY_SOURCE,
            destination: ptr.cast(),
            _page_offset: 0,
            destination_size: 64,
            source: std::ptr::null(),
            offset: 0,
            source_size: 64,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        enqueue_request(q, &req);
        close(q);

        assert!(
            !clancy_gpu::mips::reads_pending(handle),
            "closing a queue with an unsubmitted mip read must land it failed"
        );
        assert!(
            matches!(clancy_gpu::mips::destination(ptr as usize, 64), Destination::Title),
            "transient mip buffer must be removed after unsubmitted read is dropped"
        );
        clancy_gpu::mips::release(handle);
        release(q);
    }

    #[test]
    fn close_lane_releases_submitted_unstarted_mip_destinations() {
        let q = queue_for_test();
        let (handle, ptr, _hold) = mip_handle_with_buffer(64);
        let scheduler = scheduler().unwrap();

        // Reserve 1 byte of staging while submitting a read whose staging size
        // equals `lanes.staging`, so workers cannot start it before `close(q)`
        // drains `lane.reads` (without blocking other tests' 0-staging reads).
        let source_size = {
            let mut lanes = scheduler.lock();
            lanes.staged += 1;
            u32::try_from(lanes.staging.max(1)).unwrap_or(u32::MAX)
        };

        let req = Request {
            options: 0,
            destination: ptr.cast(),
            _page_offset: 0,
            destination_size: 64,
            source: std::ptr::null(),
            offset: 0,
            source_size,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        enqueue_request(q, &req);
        {
            let mut lanes = scheduler.lock();
            // SAFETY: test holds `q` until `release(q)`.
            let q_id = unsafe { (*q).state.id };
            lanes.submit(q_id);
            assert_eq!(lanes.lanes[&q_id].reads.len(), 1);
        }

        close(q);
        {
            let mut lanes = scheduler.lock();
            lanes.staged -= 1;
            scheduler.work.notify_all();
        }

        assert!(
            !clancy_gpu::mips::reads_pending(handle),
            "closing a queue with a submitted unstarted mip read must land it failed"
        );
        assert!(
            matches!(clancy_gpu::mips::destination(ptr as usize, 64), Destination::Title),
            "transient mip buffer must be removed after queued read is dropped"
        );
        clancy_gpu::mips::release(handle);
        release(q);
    }

    #[test]
    fn enqueue_on_closed_queue_releases_mip_destination() {
        let q = queue_for_test();
        close(q);

        let (handle, ptr, _hold) = mip_handle_with_buffer(64);
        let req = Request {
            options: MEMORY_SOURCE,
            destination: ptr.cast(),
            _page_offset: 0,
            destination_size: 64,
            source: std::ptr::null(),
            offset: 0,
            source_size: 64,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        enqueue_request(q, &req);

        assert!(
            !clancy_gpu::mips::reads_pending(handle),
            "enqueueing onto an already-closed queue must land the mip destination failed"
        );
        assert!(
            matches!(clancy_gpu::mips::destination(ptr as usize, 64), Destination::Title),
            "transient mip buffer must be removed when enqueue drops a read on a closed queue"
        );
        clancy_gpu::mips::release(handle);
        release(q);
    }

    fn open_file_for_test(path: &std::path::Path) -> *mut Instance<File> {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut raw = std::ptr::null_mut();
        assert_eq!(open_file(std::ptr::null(), wide.as_ptr(), std::ptr::null(), &mut raw), S_OK);
        raw.cast()
    }

    #[test]
    fn file_read_completes_after_title_releases_file_handle() {
        let path = std::env::temp_dir().join(format!("clancy-dstorage-file-addref-{}", std::process::id()));
        let expected: Vec<u8> = (0..64u8).map(|b| b.wrapping_mul(3).wrapping_add(7)).collect();
        std::fs::write(&path, &expected).unwrap();

        let file = open_file_for_test(&path);
        // SAFETY: newly created file with refcount 1.
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);

        let q = queue_for_test();
        let array = status_array_for_test(1);
        let mut out = [0u8; 32];
        let req = Request {
            options: 0,
            destination: out.as_mut_ptr().cast(),
            _page_offset: 0,
            destination_size: out.len() as u32,
            source: file.cast(),
            offset: 16,
            source_size: out.len() as u32,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        enqueue_request(q, &req);
        // SAFETY: queue now holds a second reference on `file`.
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 2);

        // Title drops its own reference immediately after enqueueing, before Submit.
        assert_eq!(release::<File>(file), 1);

        enqueue_status(q, array, 0);
        submit(q);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !is_complete(array, 0) {
            assert!(std::time::Instant::now() < deadline, "file read did not complete in time");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        assert_eq!(status_result(array, 0), S_OK);
        assert_eq!(&out[..], &expected[16..48]);
        // `open_file` opens without `FILE_SHARE_DELETE`; immediate removal proves
        // the worker released the last `IDStorageFile` reference and closed its
        // OS handles before publishing status completion.
        std::fs::remove_file(&path).unwrap();

        release(array);
        release(q);
    }

    #[test]
    fn closing_queue_and_closed_enqueue_release_file_reference() {
        let path = std::env::temp_dir().join(format!("clancy-dstorage-file-close-{}", std::process::id()));
        std::fs::write(&path, [0x5Au8; 64]).unwrap();
        let file = open_file_for_test(&path);

        let make_req = |options: u64, source_size: u32| Request {
            options,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: source_size,
            source: file.cast(),
            offset: 0,
            source_size,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };

        // 1. Unsubmitted file read dropped by `close(q)` releases its reference.
        let q1 = queue_for_test();
        enqueue_request(q1, &make_req(0, 16));
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 2);
        close(q1);
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);
        release(q1);

        // 2. Submitted-but-unstarted file read dropped by `close(q)` releases its reference.
        let q2 = queue_for_test();
        let scheduler = scheduler().unwrap();
        let source_size = {
            let mut lanes = scheduler.lock();
            lanes.staged += 1;
            u32::try_from(lanes.staging.max(1)).unwrap_or(u32::MAX)
        };
        enqueue_request(q2, &make_req(0, source_size));
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 2);
        {
            let mut lanes = scheduler.lock();
            // SAFETY: test holds `q2` until `release(q2)`.
            let q_id = unsafe { (*q2).state.id };
            lanes.submit(q_id);
            assert_eq!(lanes.lanes[&q_id].reads.len(), 1);
        }
        close(q2);
        {
            let mut lanes = scheduler.lock();
            lanes.staged -= 1;
            scheduler.work.notify_all();
        }
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);
        release(q2);

        // 3. Enqueueing onto an already-closed queue releases its reference immediately.
        let q3 = queue_for_test();
        close(q3);
        enqueue_request(q3, &make_req(0, 16));
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);

        // 4. Memory-source and unsupported-option requests do not touch `file`'s refcount.
        let q4 = queue_for_test();
        enqueue_request(q4, &make_req(MEMORY_SOURCE, 16));
        enqueue_request(q4, &make_req(PAGE_DESTINATION, 16));
        enqueue_request(q4, &make_req(1 << 23, 16));
        assert_eq!(unsafe { &*file }.refs.load(Ordering::Acquire), 1);
        close(q4);
        release(q3);
        release(q4);

        assert_eq!(release::<File>(file), 0);
        std::fs::remove_file(&path).unwrap();
    }

    /// A failure of the drive is told from one of the request, the file is opened again by its
    /// path, and reads then go through it.
    #[test]
    fn reads_short_of_resources_are_tried_again_and_others_not() {
        for code in [8u32, 14, 1450, 1451, 1452, 1453, 1454, 1455] {
            assert!(short_of_resources((0x8007_0000 | code) as i32), "{code}");
        }
        for code in [5u32, 21, 1449, 1456] {
            assert!(!short_of_resources((0x8007_0000 | code) as i32), "{code}");
        }
        assert!(!short_of_resources(INVALID_DATA));
    }

    #[test]
    fn a_file_whose_drive_came_back_is_read_through_a_new_handle() {
        for code in [433u32, 1167, 1117, 23, 21] {
            assert!(the_drive_failed((0x8007_0000 | code) as i32), "{code}");
        }
        for hr in [END_OF_FILE, INVALID_DATA, E_INVALIDARG, 0x8007_0005u32 as i32] {
            assert!(!the_drive_failed(hr), "{hr:#x}");
        }
        assert!(AGAIN.iter().sum::<Duration>() < Duration::from_secs(10));
        let path = std::env::temp_dir().join(format!("clancy-dstorage-again-{}.bin", std::process::id()));
        std::fs::write(&path, b"hello").unwrap();
        let state = File::new(std::fs::File::open(&path).unwrap(), Some(false), None);
        assert_eq!(state.name(), path.file_name().unwrap().to_string_lossy());
        assert!(state.opened_again().is_none());
        state.open_again();
        let again = state.opened_again().expect("opened by its path");
        assert_ne!(again.as_raw_handle(), state.file.as_raw_handle());
        drop(again);
        let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
        let request = Request {
            options: 0, destination: std::ptr::null_mut(), _page_offset: 0, destination_size: 4,
            source: file.cast_const(), offset: 1, source_size: 4, intermediate_size: 0, tag: 0,
            name: std::ptr::null(),
        };
        assert_eq!(read_file_bytes(&request).unwrap(), b"ello");
        // SAFETY: created above and not shared.
        assert!(unsafe { &*file.cast::<Instance<File>>() }.state.readers.lock().unwrap().is_empty());
        release::<File>(file.cast());
        std::fs::remove_file(&path).unwrap();
    }

    /// A file read whose range runs past the file's end fails with
    /// `END_OF_FILE` before the request's size is allocated.
    #[test]
    fn a_past_eof_file_read_fails_without_allocating_source_size() {
        let path = std::env::temp_dir().join(format!("clancy-dstorage-eof-{}.bin", std::process::id()));
        std::fs::write(&path, b"hello").unwrap();
        let state = File::new(std::fs::File::open(&path).unwrap(), None, None);
        let file = Instance::create(Object::new("dstorage file", &FILE_VTABLE), state);
        let request = Request {
            options: 0,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: u32::MAX,
            source: file.cast_const(),
            offset: 2,
            source_size: u32::MAX,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        assert_eq!(read_file_bytes(&request), Err(END_OF_FILE));
        assert_eq!(read_source(&request).unwrap_err(), END_OF_FILE);
        // A range that fits is still read, and its bytes still come back.
        let in_range = Request { offset: 1, source_size: 4, ..request };
        assert_eq!(read_file_bytes(&in_range).unwrap(), b"ello");
        // The length was asked at the first read and kept for the ones after.
        // SAFETY: the file object made above, still alive.
        assert_eq!(unsafe { &*file.cast_const().cast::<Instance<File>>() }.state.len.get(), Some(&5));
        release::<File>(file.cast());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn recognizes_platform_ttpf_paths_only() {
        assert!(is_platform_ttpf_path(r"G:\data\ttdb\ui\platform.ttpf"));
        assert!(is_platform_ttpf_path("g:/data/ttdb/ui/PLATFORM.TTPF"));
        assert!(is_platform_ttpf_path("platform.ttpf"));
        assert!(!is_platform_ttpf_path(r"G:\data\ttdb\ui\ttdb_ui.ttpf"));
        assert!(!is_platform_ttpf_path(r"G:\data\ttdb\ui\other_platform.ttpf"));
    }
}
