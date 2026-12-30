//! NVIDIA's DLSS in the place of the engine's upscaler, and the engine's calls to it, which go on to AMD's FSR or Intel's XeSS if that is to do it ([`super::fsr`], [`super::xess::upscale`]).
//!
//! The engine can hand its picture to an upscaler that is not its own ([`super::upscaler`]: which, and how large the engine draws for it). It then
//! calls four functions of a library of AMD's (their descriptions are public: `ffx_api.h`, `ffx_upscale.h`). Those four are here and are answered by
//! DLSS, which is recorded in a list of ours where the engine's call stands ([`Recorder::aside`]). The library with NVIDIA's part of it comes with the
//! driver and is called through its exports (`nvsdk_ngx.h`); nothing of it is in this program. From Clancy's `dlss.rs` (GPL-3.0-or-later).
use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::clock;
use super::fsr;
use super::passes::{Is, plain, turn};
use super::recorder::Recorder;
use super::rr;
use super::sharpen;
use super::stretch;
use super::upscaler::{self, Who};
use super::xess::upscale as xess;

pub(super) type Params = c_void;
type Init = unsafe extern "C" fn(*const u8, i32, *const u8, *const u16, *mut c_void, u32, *const Info) -> u32;
pub(super) type GetParams = unsafe extern "C" fn(*mut *mut Params) -> u32;
type Destroy = unsafe extern "C" fn(*mut Params) -> u32;
type Create = unsafe extern "C" fn(*mut c_void, i32, *mut Params, *mut *mut c_void) -> u32;
type Evaluate = unsafe extern "C" fn(*mut c_void, *const c_void, *const Params, *const c_void) -> u32;
type Release = unsafe extern "C" fn(*mut c_void) -> u32;

/// `NVSDK_NGX_FeatureCommonInfo`.
#[repr(C)]
struct Info {
    paths: *const *const u16,
    count: u32,
    internal: *mut c_void,
    log: usize,
    level: u32,
    alone: bool,
}

/// Places in the table of `NVSDK_NGX_Parameter`: the compiler puts functions of one name in the reverse order.
pub(super) mod slot {
    pub(in super::super) const SET_POINTER: usize = 0;
    pub(super) const SET_RESOURCE: usize = 1;
    pub(super) const SET_I32: usize = 3;
    pub(super) const SET_U32: usize = 4;
    pub(super) const SET_F32: usize = 6;
    pub(in super::super) const GET_I32: usize = 11;
    pub(in super::super) const GET_U32: usize = 12;
}

#[derive(Clone, Copy)]
pub(super) struct Map(pub(super) *mut Params);

impl Map {
    fn at(self, slot: usize) -> usize {
        // SAFETY: a live object of the library's, its table first; the table has 17 places.
        unsafe { (*(self.0 as *const *const usize)).add(slot).read() }
    }

    pub(super) fn u32(self, name: &CStr, value: u32) {
        // SAFETY: the table's function for this kind of value, by the library's header; a text with an end.
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const i8, u32)>(self.at(slot::SET_U32))(self.0, name.as_ptr(), value) }
    }

    pub(super) fn i32(self, name: &CStr, value: i32) {
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const i8, i32)>(self.at(slot::SET_I32))(self.0, name.as_ptr(), value) }
    }

    pub(super) fn f32(self, name: &CStr, value: f32) {
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const i8, f32)>(self.at(slot::SET_F32))(self.0, name.as_ptr(), value) }
    }

    pub(super) fn resource(self, name: &CStr, value: *mut c_void) {
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const i8, *mut c_void)>(self.at(slot::SET_RESOURCE))(self.0, name.as_ptr(), value) }
    }

    /// The library reads what is there when it is called next.
    pub(super) fn pointer(self, name: &CStr, value: *const c_void) {
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const i8, *const c_void)>(self.at(slot::SET_POINTER))(self.0, name.as_ptr(), value) }
    }

    pub(super) fn get(self, slot: usize, name: &CStr) -> Option<u32> {
        let mut out = 0u64;
        // SAFETY: as above; no kind of value has more than eight bytes.
        let said = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*const Params, *const i8, *mut u64) -> u32>(self.at(slot))(self.0, name.as_ptr(), &mut out) };
        well(said).then_some(out as u32)
    }
}

/// Failures are 0xBAD0_0000 and on.
pub(super) fn well(said: u32) -> bool {
    said & 0xFFF0_0000 != 0xBAD0_0000
}

#[derive(Clone, Copy)]
pub(super) struct Ngx {
    pub(super) allocate: GetParams,
    pub(super) destroy: Destroy,
    pub(super) create: Create,
    pub(super) evaluate: Evaluate,
    pub(super) release: Release,
}

pub(super) static NGX: OnceLock<Ngx> = OnceLock::new();
/// The library is for one thread at a time.
pub(super) static ONE: Mutex<()> = Mutex::new(());

/// Whether DLSS is to be had.
pub(super) fn there() -> bool {
    NGX.get().is_some()
}

/// Its file alone is missing: the card could have it.
static FILE_MISSING: AtomicBool = AtomicBool::new(false);

pub(super) fn is_file_missing() -> bool {
    FILE_MISSING.load(Relaxed)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Where the driver says its part is.
fn cores() -> Vec<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let keys = [
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\Parameters\NGXCore", "NGXPath"),
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\NGXCore", "NGXPath"),
        (r"SOFTWARE\NVIDIA Corporation\Global\NGXCore", "FullPath"),
    ];
    let read = |(key, value): (&str, &str)| {
        let (key, value, mut text, mut bytes) = (wide(key), wide(value), vec![0u16; 1024], 2048u32);
        // SAFETY: texts with an end, and room for so many bytes.
        let said = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), text.as_mut_ptr().cast(), &mut bytes) };
        let end = text.iter().position(|&c| c == 0)?;
        (said == 0).then(|| format!(r"{}\_nvngx.dll", String::from_utf16_lossy(&text[..end]).trim_end_matches('\\')))
    };
    keys.into_iter().filter_map(read).collect()
}

/// Gets the driver's part ready. `models`: folders with `nvngx_dlss.dll`. An error says why DLSS is not to be had.
pub(super) fn prepare(device: &ID3D12Device, models: &[std::path::PathBuf]) -> Result<String, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    // SAFETY: texts with an end; the driver's own library.
    let found = cores().into_iter().find_map(|path| {
        let library = unsafe { LoadLibraryExW(wide(&path).as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
        (!library.is_null()).then_some((library, path))
    });
    let (library, path) = found.ok_or("the driver has no part for it")?;
    let export = |name: &CStr| {
        // SAFETY: a library that stays, a text with an end.
        unsafe { GetProcAddress(library, name.as_ptr().cast()) }.map(|f| f as usize).ok_or_else(|| format!("the driver's part has no {}", name.to_string_lossy()))
    };
    // SAFETY: the exports by their header.
    let (init, able, ngx) = unsafe {
        (
            std::mem::transmute::<usize, Init>(export(c"NVSDK_NGX_D3D12_Init_ProjectID")?),
            std::mem::transmute::<usize, GetParams>(export(c"NVSDK_NGX_D3D12_GetCapabilityParameters")?),
            Ngx {
                allocate: std::mem::transmute::<usize, GetParams>(export(c"NVSDK_NGX_D3D12_AllocateParameters")?),
                destroy: std::mem::transmute::<usize, Destroy>(export(c"NVSDK_NGX_D3D12_DestroyParameters")?),
                create: std::mem::transmute::<usize, Create>(export(c"NVSDK_NGX_D3D12_CreateFeature")?),
                evaluate: std::mem::transmute::<usize, Evaluate>(export(c"NVSDK_NGX_D3D12_EvaluateFeature")?),
                release: std::mem::transmute::<usize, Release>(export(c"NVSDK_NGX_D3D12_ReleaseFeature")?),
            },
        )
    };
    // (It may look into these at any time.)
    let folders: Vec<*const u16> = models.iter().map(|m| wide(&m.to_string_lossy()).leak().as_ptr()).collect();
    let folders = folders.leak();
    let info = Box::leak(Box::new(Info { paths: folders.as_ptr(), count: folders.len() as u32, internal: std::ptr::null_mut(), log: 0, level: 0, alone: false }));
    let data = wide(&std::env::temp_dir().to_string_lossy());
    // SAFETY: texts with an end, a live device, and what stays for good.
    let said = unsafe { init(c"6e0c1f52-5b0a-4c1e-9d63-2f1a7c9b4d10".as_ptr().cast(), 0, c"1.0".as_ptr().cast(), data.as_ptr(), device.as_raw(), 0x15, info) };
    if !well(said) {
        return Err(format!("it does not begin ({said:#x})"));
    }
    let mut can = std::ptr::null_mut();
    // SAFETY: a place for the answer.
    let said = unsafe { able(&mut can) };
    if !well(said) || can.is_null() {
        return Err(format!("it does not say what it can do ({said:#x})"));
    }
    let map = Map(can);
    // (Whether its table is the one we think it is.)
    map.u32(c"clancy.try", 0x1234_5678);
    if map.get(slot::GET_U32, c"clancy.try") != Some(0x1234_5678) {
        return Err("its parameters are laid out in a way we do not know".into());
    }
    super::neural::core_is(&ngx, able);
    let there = map.get(slot::GET_I32, c"SuperSampling.Available");
    let why = map.get(slot::GET_I32, c"SuperSampling.FeatureInitResult");
    let rays = [c"SuperSamplingDenoising.Available", c"SuperSamplingDenoising.NeedsUpdatedDriver", c"SuperSamplingDenoising.FeatureInitResult"].map(|n| map.get(slot::GET_I32, n));
    // (Which card it is has a say in what is told of frame generation.)
    super::mfg::card_is(device);
    let generates = super::dlssg::able(map);
    if generates.is_ok() {
        super::mfg::try_unlock_loaded_providers();
    }
    // SAFETY: what it made for us.
    unsafe { (ngx.destroy)(can) };
    if there != Some(1) {
        let missing = missing(why, models.iter().any(|m| m.join(super::nvidia_files::UPSCALER).is_file()));
        if let Some(missing) = &missing {
            FILE_MISSING.store(true, Relaxed);
            super::generate::offered(super::generate::Generator::Dlss, Err(missing.clone()));
        }
        return Err(missing.unwrap_or_else(|| format!("this card or driver has none ({why:x?})")));
    }
    rr::offered(rr::answer(rays, models.iter().any(|m| m.join(super::nvidia_files::RAYS).is_file())));
    let _ = NGX.set(ngx);
    super::generate::offered(super::generate::Generator::Dlss, generates);
    Ok(path)
}

/// What to do where the card could have DLSS and only the library's file is not there: `why` it is not to be had, and whether the `file` is in one of
/// the folders looked in.
fn missing(why: Option<u32>, file: bool) -> Option<String> {
    /// NVSDK_NGX_Result_FAIL_FeatureNotFound
    const NOT_FOUND: u32 = 0xBAD0_0004;
    (why == Some(NOT_FOUND) && !file).then(|| format!("{} is missing: `clancy get-dlss` fetches it", super::nvidia_files::UPSCALER))
}

/// Gets DLSS ready if it is to be had.
pub(super) fn install(device: &ID3D12Device) {
    let models = super::nvidia_files::folders();
    match prepare(device, &models) {
        Ok(path) => tracing::info!("DLSS: ready ({path}; models: {models:?})"),
        Err(why) => tracing::warn!("DLSS: not to be had: {why}"),
    }
}

/// Our function for one of the library's names.
pub(crate) fn function(name: &str) -> Option<usize> {
    let ours = match name {
        "ffxCreateContext" => create as *const () as usize,
        "ffxDestroyContext" => destroy as *const () as usize,
        "ffxQuery" => query as *const () as usize,
        "ffxDispatch" => dispatch as *const () as usize,
        _ => return None,
    };
    upscaler::takes_calls().then_some(ours)
}

const DONE: u32 = 0;
const FAILED: u32 = 1;
const UNKNOWN: u32 = 2;
const WRONG: u32 = 6;

// How the engine describes its upscaler.
const HDR: u32 = 1;
const VECTORS_AT_OUTPUT: u32 = 1 << 1;
const VECTORS_JITTERED: u32 = 1 << 2;
const DEPTH_INVERTED: u32 = 1 << 3;
const AUTO_EXPOSURE: u32 = 1 << 5;

struct Feature {
    handle: usize,
    params: usize,
    render: [u32; 2],
    output: [u32; 2],
    auto_exposure: bool,
    model: u32,
}

/// Whether a picture so long ago says nothing of the next one. `CLANCY_UPSCALER_PAUSE_RESET=0`: it always does.
fn too_old(ago: Duration) -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    ago > Duration::from_secs(1) && *ON.get_or_init(|| !std::env::var("CLANCY_UPSCALER_PAUSE_RESET").is_ok_and(|v| matches!(v.trim(), "0" | "off")))
}

#[derive(Default)]
struct Asked {
    flags: u32,
    most: [u32; 2],
    feature: Option<Feature>,
    /// The one that takes the noise out of rays too ([`super::rr`]), since when it has made every picture, and how many that were.
    rays: Option<Feature>,
    steady: Option<(Instant, u32)>,
    /// Pictures in a row it could not make.
    missed: u32,
    /// The camera of the picture right before this one, if that was one with the rays.
    before: Option<rr::View>,
    /// AMD's, if that is who does it ([`super::fsr`]).
    fsr: Option<fsr::Context>,
    /// Intel's, if that is who does it ([`super::xess::upscale`]).
    xess: Option<xess::Side>,
    refused: Option<([u32; 2], [u32; 2], u32)>,
    /// Which made the picture before this one (that with the rays: `true`); none: there is nothing before the next.
    last: Option<bool>,
    /// When that was.
    at: Option<Instant>,
}

static CONTEXTS: Mutex<Option<HashMap<usize, Asked>>> = Mutex::new(None);
/// Features nobody records with any more, which lists on their way may still use.
static LEFT: Mutex<Vec<(Instant, usize, usize)>> = Mutex::new(Vec::new());
/// The same of AMD's contexts.
static LEFT_FSR: Mutex<Vec<(Instant, fsr::Context)>> = Mutex::new(Vec::new());
/// The same of Intel's.
static LEFT_XESS: Mutex<Vec<xess::Side>> = Mutex::new(Vec::new());
/// Fast-path flag so per-frame retirement skips locks when no upscaler context is pending release.
static HAS_RETIRED: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicUsize = AtomicUsize::new(1);
static MADE: AtomicU64 = AtomicU64::new(0);

/// Moves ready entries out of `list` under its mutex and returns them so callers drop them after unlocking.
fn retire_from<T>(list: &Mutex<Vec<(Instant, T)>>, is_ready: impl Fn(&Instant, &T) -> bool) -> (Vec<T>, bool) {
    let mut ready = Vec::new();
    let mut guard = list.lock().unwrap_or_else(|e| e.into_inner());
    let mut i = 0;
    while i < guard.len() {
        if is_ready(&guard[i].0, &guard[i].1) {
            ready.push(guard.swap_remove(i).1);
        } else {
            i += 1;
        }
    }
    let remaining = !guard.is_empty();
    drop(guard);
    (ready, remaining)
}

/// Retires idle FSR and XeSS contexts whose grace period has elapsed, dropping them outside every lock.
pub(super) fn retire_idle() {
    if !HAS_RETIRED.load(Relaxed) {
        return;
    }
    let mut xess_done = Vec::new();
    let xess_left = {
        let mut guard = held(&LEFT_XESS);
        let mut i = 0;
        while i < guard.len() {
            if guard[i].is_gone() {
                xess_done.push(guard.swap_remove(i));
            } else {
                i += 1;
            }
        }
        !guard.is_empty()
    };
    let (fsr_done, fsr_left) = retire_from(&LEFT_FSR, |since, _| since.elapsed() >= GONE);
    if !xess_left && !fsr_left {
        HAS_RETIRED.store(false, Relaxed);
    }
    drop(xess_done);
    drop(fsr_done);
}

pub(super) fn held<T>(lock: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    lock.lock().unwrap_or_else(|e| e.into_inner())
}

/// The card is through with everything recorded so long ago.
pub(super) const GONE: Duration = Duration::from_secs(5);

/// Whether the one with the rays has made all pictures for a while, so that the other can give its memory back. (By the clock too: a card that is
/// full shows few pictures a second, and needs that memory most.)
fn settled(pictures: u32, lasting: Duration) -> bool {
    pictures >= 300 || (pictures >= 20 && lasting >= Duration::from_secs(5))
}

fn leave(feature: Option<Feature>) {
    if let Some(f) = feature {
        held(&LEFT).push((Instant::now(), f.handle, f.params));
    }
}

/// Lets go of features left long ago. The library is ours meanwhile.
fn sweep(ngx: &Ngx) {
    held(&LEFT).retain(|&(since, handle, params)| {
        let stays = since.elapsed() < GONE;
        if !stays {
            // SAFETY: made by the library for us; the card is long through with what used them.
            unsafe {
                (ngx.release)(handle as *mut c_void);
                (ngx.destroy)(params as *mut Params);
            }
        }
        stays
    });
}

/// # Safety
/// `desc` is one of the engine's descriptions, which has a `T` there.
unsafe fn field<T: Copy>(desc: *const u8, at: usize) -> T {
    // SAFETY: by contract.
    unsafe { desc.add(at).cast::<T>().read_unaligned() }
}

extern "system" fn create(context: *mut usize, desc: *const u8, _memory: usize) -> u32 {
    if context.is_null() || desc.is_null() {
        return WRONG;
    }
    // SAFETY: a description of the engine's, by its kind, and its place for the answer.
    unsafe {
        if field::<u64>(desc, 0) != 0x1_0000 {
            return UNKNOWN;
        }
        let mut asked = Asked { flags: field(desc, 0x10), most: [field(desc, 0x14), field(desc, 0x18)], ..Asked::default() };
        retire_idle();
        // (The engine begins anew with every reset, which is when another upscaler counts.)
        asked.xess = (upscaler::who() == Who::Xess).then(xess::Side::default);
        if upscaler::who() == Who::Fsr {
            let device = super::card::get().map(|card| card.device.clone());
            match device.ok_or("there is no card".to_owned()).and_then(|device| fsr::Context::new(&device, desc)) {
                Ok(context) => asked.fsr = Some(context),
                Err(why) => tracing::warn!("FSR: not made: {why}{}", if there() { "; DLSS does it" } else { "" }),
            }
        }
        tracing::info!("upscaler: the engine begins with it: at most {:?}, to {:?}, marks {:#x}", asked.most, [field::<u32>(desc, 0x1C), field::<u32>(desc, 0x20)], asked.flags);
        let name = NEXT.fetch_add(1, Relaxed);
        held(&CONTEXTS).get_or_insert_default().insert(name, asked);
        context.write(name);
    }
    DONE
}

extern "system" fn destroy(context: *mut usize, _memory: usize) -> u32 {
    if context.is_null() {
        return WRONG;
    }
    // SAFETY: the engine's place for what `create` gave it.
    let name = unsafe { context.replace(0) };
    match held(&CONTEXTS).get_or_insert_default().remove(&name) {
        Some(asked) => {
            leave(asked.feature);
            leave(asked.rays);
            let mut queued = false;
            if let Some(context) = asked.fsr {
                held(&LEFT_FSR).push((Instant::now(), context));
                queued = true;
            }
            if let Some(mut side) = asked.xess {
                side.leave();
                held(&LEFT_XESS).push(side);
                queued = true;
            }
            if queued {
                HAS_RETIRED.store(true, Relaxed);
            }
        }
        None => return WRONG,
    }
    DONE
}

/// The Halton sequence, by which the picture is moved by parts of a pixel.
fn halton(mut index: i32, base: i32) -> f32 {
    let (mut part, mut sum) = (1.0f32, 0.0f32);
    while index > 0 {
        part /= base as f32;
        sum += part * (index % base) as f32;
        index /= base;
    }
    sum
}

const PHASES_WITH_DLSS: i32 = 16;
const PHASES_WITH_RAYS: i32 = 32;

/// How many such places there are for a width drawn and a width shown.
/// NVIDIA's guides ask for at least 16 with DLSS and 32 with Ray Reconstruction; FSR and XeSS keep the ratio's.
fn phases(render: u32, output: u32, dlss: bool, rays: bool) -> i32 {
    let by_size = (8 * u128::from(output).pow(2)).div_ceil(u128::from(render.max(1)).pow(2)).min(i32::MAX as u128) as i32;
    if rays {
        by_size.max(PHASES_WITH_RAYS)
    } else if dlss {
        by_size.max(PHASES_WITH_DLSS)
    } else {
        by_size
    }
}

extern "system" fn query(context: *mut usize, desc: *mut u8) -> u32 {
    if desc.is_null() {
        return WRONG;
    }
    let desc = desc.cast_const();
    let mut is_dlss = true;
    if !context.is_null() {
        // SAFETY: the engine's place for what `create` gave it.
        let name = unsafe { context.read() };
        let mut all = held(&CONTEXTS);
        if let Some(c) = all.as_mut().and_then(|all| all.get_mut(&name)) {
            is_dlss = c.fsr.is_none() && c.xess.is_none();
            // SAFETY: a description of the engine's.
            let said = unsafe { c.fsr.as_mut().and_then(|fsr| fsr.query(desc)) };
            if let Some(DONE) = said {
                return DONE;
            }
        }
    }
    // SAFETY: a description of the engine's, by its kind, with places for the answers.
    unsafe {
        match field::<u64>(desc, 0) {
            0x1_0004 => {
                let out = field::<*mut i32>(desc, 0x18);
                if out.is_null() {
                    return WRONG;
                }
                out.write(phases(field(desc, 0x10), field(desc, 0x14), is_dlss, is_dlss && rr::on()));
            }
            0x1_0005 => {
                let (index, count) = (field::<i32>(desc, 0x10), field::<i32>(desc, 0x14));
                let (x, y) = (field::<*mut f32>(desc, 0x18), field::<*mut f32>(desc, 0x20));
                if count <= 0 || x.is_null() || y.is_null() {
                    return WRONG;
                }
                let index = index.rem_euclid(count) + 1;
                x.write(halton(index, 2) - 0.5);
                y.write(halton(index, 3) - 0.5);
            }
            0x1_0008 => {
                let out = field::<*mut [u64; 2]>(desc, 0x10);
                if out.is_null() {
                    return WRONG;
                }
                out.write_unaligned([0; 2]);
            }
            _ => return UNKNOWN,
        }
    }
    DONE
}

/// What the library calls a part of the output's size.
fn quality(part: f32) -> i32 {
    match part {
        p if p >= 0.98 => 5,
        p if p >= 0.65 => 2,
        p if p >= 0.57 => 1,
        p if p >= 0.49 => 0,
        _ => 3,
    }
}

const PRESET_K: u32 = 11;
const PRESET_M: u32 = 13;
/// No model is chosen.
const OURS: u32 = u32::MAX;
static MODEL: AtomicU32 = AtomicU32::new(OURS);

/// The model the player wants, by the library's number.
pub(crate) fn ask_model(model: Option<u32>) {
    MODEL.store(model.unwrap_or(OURS), Relaxed);
}

fn marks(flags: u32, auto_exposure: bool, rays: bool) -> i32 {
    let marks = [
        (flags & HDR != 0, 1),
        (flags & VECTORS_AT_OUTPUT == 0, 2),
        (flags & VECTORS_JITTERED != 0, 4),
        (flags & DEPTH_INVERTED != 0, 8),
        (auto_exposure && !rays, 64),
    ];
    marks.iter().map(|&(on, bit)| if on { bit } else { 0 }).sum()
}

/// The library is ours, and `list` is open.
fn feature(ngx: &Ngx, flags: u32, list: *mut c_void, render: [u32; 2], output: [u32; 2], auto_exposure: bool, rays: bool) -> Result<Feature, String> {
    let mut params = std::ptr::null_mut();
    // SAFETY: a place for the answer.
    let said = unsafe { (ngx.allocate)(&mut params) };
    if !well(said) || params.is_null() {
        return Err(format!("no parameters ({said:#x})"));
    }
    let map = Map(params);
    for (name, value) in [(c"CreationNodeMask", 1), (c"VisibilityNodeMask", 1), (c"Width", render[0]), (c"Height", render[1]), (c"OutWidth", output[0]), (c"OutHeight", output[1])] {
        map.u32(name, value);
    }
    map.i32(c"PerfQualityValue", quality(render[0] as f32 / output[0].max(1) as f32));
    map.i32(c"DLSS.Feature.Create.Flags", marks(flags, auto_exposure, rays));
    map.i32(c"DLSS.Enable.Output.Subrects", 0);
    map.i32(c"FreeMemOnReleaseFeature", 1);
    let model = if rays { rr::model() } else { MODEL.load(Relaxed) };
    if rays {
        // (One model for all of it, roughness beside the way surfaces face, depth as the engine has it.)
        map.i32(c"DLSS.Denoise.Mode", 1);
        map.u32(c"DLSS.Roughness.Mode", 1);
        map.u32(c"DLSS.Use.HW.Depth", 1);
        for name in [
            c"RayReconstruction.Hint.Render.Preset.DLAA",
            c"RayReconstruction.Hint.Render.Preset.Quality",
            c"RayReconstruction.Hint.Render.Preset.Balanced",
            c"RayReconstruction.Hint.Render.Preset.Performance",
            c"RayReconstruction.Hint.Render.Preset.UltraPerformance",
            c"RayReconstruction.Hint.Render.Preset.UltraQuality",
        ] {
            map.u32(name, model);
        }
    } else {
        map.u32(c"DLSS.Hint.Render.Preset.DLAA", if model == OURS { PRESET_K } else { model });
        for name in [c"DLSS.Hint.Render.Preset.Quality", c"DLSS.Hint.Render.Preset.Balanced", c"DLSS.Hint.Render.Preset.Performance", c"DLSS.Hint.Render.Preset.UltraPerformance"] {
            map.u32(name, if model == OURS { PRESET_M } else { model });
        }
    }
    let mut handle = std::ptr::null_mut();
    // SAFETY: an open list of ours, the parameters just filled, a place for the answer.
    let said = unsafe { (ngx.create)(list, if rays { 13 } else { 1 }, params, &mut handle) };
    if !well(said) || handle.is_null() {
        // SAFETY: made just now.
        unsafe { (ngx.destroy)(params) };
        return Err(format!("{render:?} to {output:?} is refused ({said:#x})"));
    }
    tracing::info!("{}: made for {render:?} to {output:?}, model {}, number {}", if rays { "Ray Reconstruction" } else { "DLSS" }, letter(model), MADE.fetch_add(1, Relaxed) + 1);
    Ok(Feature { handle: handle as usize, params: params as usize, render, output, auto_exposure, model })
}

/// A model for people.
fn letter(model: u32) -> String {
    match model {
        OURS => "not chosen".into(),
        1..=26 => char::from(b'A' + model as u8 - 1).into(),
        _ => "the library's choice".into(),
    }
}

fn once(why: &str) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = held(&SAID);
    if said.len() < 40 && !said.iter().any(|s| s == why) {
        tracing::warn!("upscaler: a picture without it: {why}");
        said.push(why.to_owned());
    }
}

extern "system" fn dispatch(context: *mut usize, desc: *const u8) -> u32 {
    if context.is_null() || desc.is_null() {
        return WRONG;
    }
    // SAFETY: a description of the engine's.
    if unsafe { field::<u64>(desc, 0) } != 0x1_0001 {
        return UNKNOWN;
    }
    // SAFETY: as above.
    let (name, token) = unsafe { (context.read(), field::<usize>(desc, 0x10)) };
    let mut done = Err("no list of the engine's was found for it".to_owned());
    super::hooks::recording(token, |r| {
        // SAFETY: this thread records into the context; the description is there for the call.
        done = unsafe { evaluate(r, name, desc) };
    });
    match done {
        Ok(()) => DONE,
        Err(why) => {
            once(&why);
            FAILED
        }
    }
}

/// Whether DLSS hears of the engine's mask of what its history knows nothing of: particles, and what is seen through. (`CLANCY_NATIVE_DLSS_MASK=0`: not.)
fn bias_wanted() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::engine::stays_on("CLANCY_NATIVE_DLSS_MASK"))
}

/// Whether a texture can be such a mask for a picture of this size: one number for each of its points.
fn is_mask(tex: &super::textures::Tex, render: [u32; 2]) -> bool {
    is_mask_of(tex.title.width, tex.title.height, tex.title.volume(), plain(windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(tex.format as i32)), render)
}

fn is_mask_of(width: u64, height: u32, volume: bool, format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT, render: [u32; 2]) -> bool {
    use windows::Win32::Graphics::Dxgi::Common::*;
    !volume && width >= u64::from(render[0]) && height >= render[1] && matches!(format, DXGI_FORMAT_R8_UNORM | DXGI_FORMAT_R16_UNORM | DXGI_FORMAT_R16_FLOAT | DXGI_FORMAT_R32_FLOAT)
}

/// The mask of this picture, or none: the one of the picture before must not stay.
fn tell_bias(f: &Feature, mask: Option<&super::textures::Tex>) {
    Map(f.params as *mut Params).resource(c"DLSS.Input.Bias.Current.Color.Mask", mask.map_or(std::ptr::null_mut(), |m| m.resource.as_raw()));
}

/// # Safety
/// The recorder's context is this thread's, and `desc` is the engine's description of a picture.
unsafe fn evaluate(r: &mut Recorder, name: usize, desc: *const u8) -> Result<(), String> {
    let renderer = r.renderer();
    // SAFETY: fields of the description, by its header.
    let at = |offset: usize| unsafe { field::<usize>(desc, offset) };
    // SAFETY: as above.
    let pair = |offset: usize| unsafe { field::<[u32; 2]>(desc, offset) };
    // SAFETY: as above.
    let number = |offset: usize| unsafe { field::<f32>(desc, offset) };
    let texture = |offset: usize, what: &str| renderer.texture(at(offset), offset == 0x138).ok_or_else(|| format!("there is no {what} (object {:#x})", at(offset)));
    let (color, depth, vectors, out) = (texture(0x18, "picture")?, texture(0x48, "depth")?, texture(0x78, "movement")?, texture(0x138, "place for it")?);
    let exposure = renderer.textures.get(at(0xA8));
    let (render, output) = (pair(0x178), pair(0x180));
    // SAFETY: as above.
    let reset = unsafe { field::<u8>(desc, 0x198) } != 0;
    let mut all = held(&CONTEXTS);
    let asked = all.as_mut().and_then(|all| all.get_mut(&name)).ok_or("the engine did not begin with it")?;
    // (Behind the map or the pause menu the world is not drawn: what is left of it in the history is another picture.)
    let old = asked.at.replace(Instant::now()).is_some_and(|at| too_old(at.elapsed()));
    let reset = reset || old;
    // (Nought where the engine has no such mask. Ray Reconstruction takes the first, for raw reflections.)
    let masks = if asked.fsr.is_some() || (rr::on() && rr::raw()) { [0xD8, 0x108].map(|offset| renderer.textures.get(at(offset))) } else { [None, None] };
    let bias = if asked.fsr.is_none() && asked.xess.is_none() && bias_wanted() { renderer.textures.get(at(0xD8)).filter(|m| is_mask(m, render)) } else { None };
    let auto_exposure = asked.flags & AUTO_EXPOSURE != 0 || exposure.is_none();
    let fits = |f: &Feature, model: u32| f.model == model && f.output == output && render[0] <= f.render[0] && render[1] <= f.render[1] && (f.auto_exposure || !auto_exposure);
    if !asked.feature.as_ref().is_some_and(|f| fits(f, MODEL.load(Relaxed))) {
        leave(asked.feature.take());
        asked.last = asked.last.filter(|rays| *rays);
    }
    if !rr::on() || !asked.rays.as_ref().is_some_and(|f| fits(f, rr::model())) {
        leave(asked.rays.take());
        asked.last = asked.last.filter(|rays| !*rays);
    }
    if asked.feature.is_none() && asked.refused == Some((render, output, MODEL.load(Relaxed))) {
        return Err("it was refused for this size and model".into());
    }
    let jitter = [number(0x168), number(0x16C)];
    let (hdr, vectors_at_output) = (asked.flags & HDR != 0, asked.flags & VECTORS_AT_OUTPUT != 0);
    let found = if rr::on() && asked.fsr.is_none() && asked.xess.is_none() {
        rr::find(&renderer, &rr::Wanted { render, jitter, depth: &depth, vectors: &vectors, hdr, vectors_at_output })
    } else {
        None
    };
    let regen = if asked.fsr.is_some() && super::rayregen::tracking() {
        rr::find_surfaces_and_camera(&renderer, render, &depth, jitter)
    } else {
        None
    };
    let used: Vec<_> = [&color, &depth, &vectors, &out].into_iter().chain(&exposure).chain(masks.iter().flatten()).chain(&bias).chain(found.iter().flat_map(|f| f.textures())).chain(regen.iter().flat_map(|(s, _)| s.iter())).cloned().collect();
    let mut done = Err("no list to be had".to_owned());
    let mut neural = None;
    let mut inputs = None;
    let said = super::generate::Said {
        render,
        vectors_size: if asked.flags & VECTORS_AT_OUTPUT != 0 { output } else { render },
        vectors_scale: [number(0x170), number(0x174)],
        jitter: [number(0x168), number(0x16C)],
        reset,
        planes: [number(0x19C), number(0x1A0)],
        fov: number(0x1A4),
        inverted: asked.flags & DEPTH_INVERTED != 0,
        vectors_jittered: asked.flags & VECTORS_JITTERED != 0,
    };
    let area = if vectors_at_output { output } else { render };
    let record_sparkles = |list: &ID3D12GraphicsCommandList7, seen: [&ID3D12Resource; 2]| {
        super::sparkles::record(
            &renderer.device,
            list,
            &super::sparkles::Picture {
                colour: (seen[0], plain(windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(color.view_format(0, false, 0).unwrap_or(color.format) as i32))),
                depth: &depth.resource,
                vectors: seen[1],
                render,
                vectors_scale: [number(0x170), number(0x174)],
                vectors_at_output,
                inverted: said.inverted,
                reset,
                pre_exposure: number(0x194),
            },
        )
    };
    let record = |list: &ID3D12GraphicsCommandList7| {
        turn(list, &out.resource, Is::Home, Is::Written);
        if let Some(context) = &mut asked.fsr {
            let textures = [Some(&color), Some(&depth), Some(&vectors), exposure.as_ref(), masks[0].as_ref(), masks[1].as_ref()];
            let mut read: Vec<_> = textures.into_iter().flatten().collect();
            read.sort_by_key(|t| t.id);
            read.dedup_by_key(|t| t.id);
            let clean = super::clean::clean(&renderer.device, list, [(&color, render), (&vectors, area)], true);
            let seen = [clean[0].as_ref().unwrap_or(&color.resource), clean[1].as_ref().unwrap_or(&vectors.resource)];
            let calm = record_sparkles(list, seen);
            let denoised = regen.as_ref().and_then(|(surfaces, view)| {
                let color_tex = calm.as_ref().or(clean[0].as_ref()).unwrap_or(&color.resource);
                let vec_tex = clean[1].as_ref().unwrap_or(&vectors.resource);
                let color_fmt = super::passes::plain(windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(color.format as i32));
                let vec_fmt = super::passes::plain(windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(vectors.format as i32));
                super::rayregen::run(
                    &renderer.device,
                    list,
                    &super::rayregen::Inputs {
                        color: (color_tex, color_fmt),
                        depth: &depth,
                        vectors: (vec_tex, vec_fmt),
                        surfaces,
                        view: *view,
                        render,
                        upscale: output,
                        vectors_scale: said.vectors_scale,
                        vectors_at_output,
                        vectors_jittered: said.vectors_jittered,
                        jitter,
                        planes: said.planes,
                        reset,
                    },
                )
            });
            let color_in = denoised.as_ref().or(calm.as_ref()).or(clean[0].as_ref());
            let vec_in = clean[1].as_ref();
            read.iter().map(|t| &t.resource).chain([color_in, vec_in].into_iter().flatten()).for_each(|t| turn(list, t, Is::Home, Is::Read));
            let [a, b, c, d, e, f] = textures.map(|t| t.map(|t| &t.resource));
            let (a, c) = (color_in.or(a), vec_in.or(c));
            // SAFETY: the engine's description; an open list of ours, which keeps the textures.
            done = unsafe { context.record(list, desc, [a, b, c, d, e, f, Some(&out.resource)], sharpen::strength(), old) };
            read.iter().map(|t| &t.resource).chain([color_in, vec_in].into_iter().flatten()).for_each(|t| turn(list, t, Is::Read, Is::Home));
            turn(list, &out.resource, Is::Written, Is::Home);
            if done.is_ok() {
                inputs = super::generate::copied(list, &depth, &vectors, said);
            }
            neural = super::neural::copied(list, &depth, &vectors, said, inputs.as_ref().map(|i| &i.copies));
            return;
        }
        if let Some(side) = &mut asked.xess {
            clock::part("XeSS");
            // (To be sharpened, the picture goes into a texture of ours first.)
            let between = sharpen::between(&renderer.device, &out, output);
            if let Some(between) = &between {
                turn(list, between, Is::Home, Is::Written);
            }
            let mut read: Vec<_> = [&color, &depth, &vectors].into_iter().chain(&exposure).collect();
            read.sort_by_key(|t| t.id);
            read.dedup_by_key(|t| t.id);
            let clean = super::clean::clean(&renderer.device, list, [(&color, render), (&vectors, area)], true);
            let seen = [clean[0].as_ref().unwrap_or(&color.resource), clean[1].as_ref().unwrap_or(&vectors.resource)];
            let calm = record_sparkles(list, seen);
            let color_in = calm.as_ref().or(clean[0].as_ref());
            let vec_in = clean[1].as_ref();
            read.iter().map(|t| &t.resource).chain([color_in, vec_in].into_iter().flatten()).for_each(|t| turn(list, t, Is::Home, Is::Read));
            let picture = xess::Picture {
                flags: asked.flags,
                color: color_in.unwrap_or(&color.resource),
                depth: &depth.resource,
                vectors: vec_in.unwrap_or(&vectors.resource),
                exposure: exposure.as_ref().map(|t| &t.resource),
                out: between.as_ref().unwrap_or(&out.resource),
                render,
                output,
                jitter,
                vectors_scale: [number(0x170), number(0x174)],
                pre_exposure: number(0x194),
                reset,
            };
            done = side.record(&renderer.device, list, &picture);
            read.iter().map(|t| &t.resource).chain([color_in, vec_in].into_iter().flatten()).for_each(|t| turn(list, t, Is::Read, Is::Home));
            match &between {
                Some(between) if done.is_ok() => sharpen::record(&renderer.device, list, between, &out, output, hdr),
                Some(between) => turn(list, between, Is::Written, Is::Home),
                None => {}
            }
            turn(list, &out.resource, Is::Written, Is::Home);
            if done.is_ok() {
                inputs = super::generate::copied(list, &depth, &vectors, said);
            }
            neural = super::neural::copied(list, &depth, &vectors, said, inputs.as_ref().map(|i| &i.copies));
            return;
        }
        let Some(ngx) = NGX.get() else {
            done = Err("neither FSR nor DLSS is there".into());
            turn(list, &out.resource, Is::Written, Is::Home);
            return;
        };
        let _one = held(&ONE);
        sweep(ngx);
        // (To be sharpened, the picture goes into a texture of ours first.)
        let between = sharpen::between(&renderer.device, &out, output);
        if let Some(between) = &between {
            turn(list, between, Is::Home, Is::Written);
        }
        let most = [asked.most[0].max(render[0]), asked.most[1].max(render[1])];
        let clean = super::clean::clean(&renderer.device, list, [(&color, render), (&vectors, area)], false);
        let seen = [clean[0].as_ref().unwrap_or(&color.resource), clean[1].as_ref().unwrap_or(&vectors.resource)];
        // What both of its kinds are told; the answer of the library.
        let make = |f: &Feature, fresh: bool, picture: &ID3D12Resource| {
            let map = Map(f.params as *mut Params);
            map.resource(c"Color", picture.as_raw());
            map.resource(c"Output", between.as_ref().unwrap_or(&out.resource).as_raw());
            map.resource(c"Depth", depth.resource.as_raw());
            map.resource(c"MotionVectors", seen[1].as_raw());
            map.resource(c"ExposureTexture", exposure.as_ref().map_or(std::ptr::null_mut(), |t| t.resource.as_raw()));
            let or_one = |v: f32| if v == 0.0 { 1.0 } else { v };
            for (name, value) in [
                (c"Jitter.Offset.X", jitter[0]),
                (c"Jitter.Offset.Y", jitter[1]),
                (c"MV.Scale.X", or_one(number(0x170))),
                (c"MV.Scale.Y", or_one(number(0x174))),
                (c"Sharpness", 0.0),
                (c"DLSS.Pre.Exposure", or_one(number(0x194))),
                (c"DLSS.Exposure.Scale", 1.0),
                (c"FrameTimeDeltaInMsec", number(0x190)),
            ] {
                map.f32(name, value);
            }
            map.i32(c"Reset", i32::from(reset || fresh));
            map.u32(c"DLSS.Render.Subrect.Dimensions.Width", render[0]);
            map.u32(c"DLSS.Render.Subrect.Dimensions.Height", render[1]);
            clock::part(if found.is_some() { "Ray Reconstruction" } else { "DLSS" });
            // SAFETY: an open list of ours; the feature and the textures stay for as long as the card needs them.
            let said = unsafe { (ngx.evaluate)(list.as_raw(), f.handle as *const c_void, map.0, std::ptr::null()) };
            if well(said) { Ok(()) } else { Err(format!("the library refuses a picture ({said:#x})")) }
        };
        // (Points that flash go first, if the player wants that: the library gets a picture of ours then.)
        let calm = record_sparkles(list, seen);
        let picture = calm.as_ref().unwrap_or(seen[0]);
        done = (|| {
            if let Some(found) = &found {
                let made = (|| {
                    let scale = [0x170, 0x174].map(|at| if number(at) == 0.0 { 1.0 } else { number(at) });
                    let before = asked.before.take().filter(|_| !reset && asked.last == Some(true));
                    let (guides, motion) = rr::guides(&renderer.device, list, found, render, &rr::Before { view: before.as_ref(), scale })?;
                    if asked.rays.is_none() {
                        asked.rays = Some(feature(ngx, asked.flags, list.as_raw(), most, output, auto_exposure, true)?);
                    }
                    let f = asked.rays.as_ref().ok_or("it is not made")?;
                    let map = Map(f.params as *mut Params);
                    let names = [c"DLSS.Input.DiffuseAlbedo", c"DLSS.Input.SpecularAlbedo", c"GBuffer.Normals", c"DLSSD.SpecularHitDistance"];
                    names.iter().zip(&guides).for_each(|(name, guide)| map.resource(name, guide.as_raw()));
                    map.resource(c"GBuffer.Roughness", std::ptr::null_mut());
                    // (It takes how far the rays went, or how what they show moves.)
                    map.resource(c"GBuffer.SpecularMvec", motion.as_ref().map_or(std::ptr::null_mut(), |m| m.as_raw()));
                    if motion.is_some() {
                        map.resource(c"DLSSD.SpecularHitDistance", std::ptr::null_mut());
                    }
                    // (Nothing unless it was asked for: with it the library smooths the detail of skin away, see `rr/skin.rs`. Nothing in a picture without
                    // people either: the one before must not stay.)
                    let skin = rr::skin(render, renderer.space.frames());
                    map.resource(c"DLSSD.ScreenSpaceSubsurfaceScatteringGuide", skin.as_ref().map_or(std::ptr::null_mut(), |s| s.as_raw()));
                    let (of_world, projection) = (found.view.of_world(), found.view.projection);
                    map.pointer(c"WorldToViewMatrix", of_world.as_ptr().cast());
                    map.pointer(c"ViewToClipMatrix", projection.as_ptr().cast());
                    let clean = if hdr && rr::raw() { rr::light(&renderer.device, list, &color, masks[0].as_deref(), render) } else { None };
                    map.resource(c"DLSS.Input.Bias.Current.Color.Mask", clean.as_ref().map_or(std::ptr::null_mut(), |c| c[1].as_raw()));
                    make(f, asked.last != Some(true), clean.as_ref().map_or(picture, |c| &c[0]))
                })();
                match made {
                    Ok(()) => {
                        rr::made();
                        asked.last = Some(true);
                        asked.missed = 0;
                        asked.before = found.exact.then_some(found.view);
                        let (since, pictures) = asked.steady.get_or_insert_with(|| (Instant::now(), 0));
                        *pictures = pictures.saturating_add(1);
                        if settled(*pictures, since.elapsed()) {
                            leave(asked.feature.take());
                        }
                        return Ok(());
                    }
                    Err(why) => rr::refused(&why),
                }
            }
            if let Some(f) = &asked.feature {
                tell_bias(f, bias.as_deref());
            }
            asked.steady = None;
            let missed = asked.missed;
            asked.missed = missed.saturating_add(1);
            // (No DLSS is made for one picture or two: its memory is more than a full card has.)
            if rr::on() && asked.feature.is_none() && stretch::wanted(missed) {
                let format = |f: u32| plain(windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(f as i32));
                let from = (seen[0], format(color.view_format(0, false, 0).unwrap_or(color.format)));
                let into = (between.as_ref().unwrap_or(&out.resource), format(out.format));
                match stretch::record(&renderer.device, list, from, render, into, output, jitter) {
                    Ok(()) => {
                        asked.last = None;
                        return Ok(());
                    }
                    Err(why) => once(&why),
                }
            }
            if asked.feature.is_none() {
                match feature(ngx, asked.flags, list.as_raw(), most, output, auto_exposure, false) {
                    Ok(f) => {
                        tell_bias(&f, bias.as_deref());
                        asked.feature = Some(f);
                    }
                    Err(why) => {
                        asked.refused = Some((render, output, MODEL.load(Relaxed)));
                        return Err(why);
                    }
                }
            }
            let done = make(asked.feature.as_ref().ok_or("it is not made")?, asked.last != Some(false), picture);
            asked.last = done.is_ok().then_some(false);
            done
        })();
        clock::part("sharpening");
        match &between {
            Some(between) if done.is_ok() => sharpen::record(&renderer.device, list, between, &out, output, hdr),
            Some(between) => turn(list, between, Is::Written, Is::Home),
            None => {}
        }
        turn(list, &out.resource, Is::Written, Is::Home);
        clock::part("copies for pictures in between");
        if done.is_ok() {
            inputs = super::generate::copied(list, &depth, &vectors, said);
        }
        neural = super::neural::copied(list, &depth, &vectors, said, inputs.as_ref().map(|i| &i.copies));
    };
    // SAFETY: the caller's.
    unsafe { r.aside(&used, record) };
    if let Some(inputs) = inputs {
        super::generate::recorded(r.last(), inputs);
    }
    if let Some(inputs) = neural {
        super::neural::recorded(r.last(), inputs);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_texture_of_single_numbers_as_large_as_the_picture_is_a_mask() {
        use windows::Win32::Graphics::Dxgi::Common::*;
        let is = |w, h, volume, format| is_mask_of(w, h, volume, format, [1280, 720]);
        assert!(is(1280, 720, false, DXGI_FORMAT_R8_UNORM) && is(1920, 1080, false, DXGI_FORMAT_R16_FLOAT));
        assert!(!is(1279, 720, false, DXGI_FORMAT_R8_UNORM) && !is(1280, 719, false, DXGI_FORMAT_R8_UNORM));
        assert!(!is(1280, 720, true, DXGI_FORMAT_R8_UNORM) && !is(1280, 720, false, DXGI_FORMAT_R8G8B8A8_UNORM));
    }

    #[test]
    fn a_picture_from_before_the_pause_menu_counts_no_more() {
        assert!(!too_old(Duration::from_millis(900)) && too_old(Duration::from_millis(1100)));
    }

    #[test]
    fn a_missing_file_is_named_and_a_card_without_it_is_not_blamed_on_a_file() {
        let not_found = Some(0xBAD0_0004_u32);
        assert_eq!(missing(not_found, false).as_deref(), Some("nvngx_dlss.dll is missing: `clancy get-dlss` fetches it"));
        // The file is there, and the library does not take it; the card has none; the library did not say.
        for (why, file) in [(not_found, true), (Some(0xBAD0_0001_u32), false), (None, false)] {
            assert_eq!(missing(why, file), None, "{why:x?} {file}");
        }
    }

    /// What the library says with the models of one folder, `CLANCY_TEST_MODELS`. (It begins once in a program, so this is one for by hand.)
    #[test]
    #[ignore = "asks NVIDIA's library about a folder"]
    fn what_the_library_has_with_a_folder() {
        let folder = std::path::PathBuf::from(std::env::var_os("CLANCY_TEST_MODELS").expect("CLANCY_TEST_MODELS names a folder"));
        let gpu = super::super::testgpu::Gpu::get().expect("a card");
        println!("{folder:?}: {:?}", prepare(&gpu.device, &[folder.clone()]));
        println!("{:?}", rr::there());
    }

    #[test]
    fn a_slow_card_gets_the_memory_of_the_one_without_rays_back_as_soon() {
        let seconds = Duration::from_secs;
        assert!(settled(300, seconds(5)) && settled(300, seconds(2)), "at 60 pictures a second and at 150, as ever");
        assert!(settled(35, seconds(5)), "at 7 a second it does not take three quarters of a minute");
        assert!(!settled(35, seconds(4)) && !settled(299, seconds(4)));
        assert!(!settled(3, seconds(9)), "a few pictures say nothing");
    }

    #[test]
    fn places_within_a_pixel_are_as_many_as_the_guide_says() {
        assert_eq!([2560, 1280, 1707].map(|render| phases(render, 2560, false, false)), [8, 32, 18]);
        assert_eq!([2560, 1280, 1707].map(|render| phases(render, 2560, true, false)), [16, 32, 18], "DLSS wants no fewer than 16");
        assert_eq!([2560, 1280, 1707, 853].map(|render| phases(render, 2560, true, true)), [32, 32, 32, 73], "Ray Reconstruction wants no fewer than 32");
        let all: Vec<[f32; 2]> = (1..=8).map(|i| [halton(i, 2) - 0.5, halton(i, 3) - 0.5]).collect();
        assert!(all.iter().flatten().all(|v| (-0.5..0.5).contains(v)));
        assert_eq!(all[0][0], 0.0);
    }

    #[test]
    fn ray_reconstruction_is_not_told_to_find_the_exposure() {
        let flags = HDR | DEPTH_INVERTED;
        assert_eq!([true, false].map(|auto_exposure| marks(flags, auto_exposure, false)), [1 | 2 | 8 | 64, 1 | 2 | 8]);
        assert_eq!([true, false].map(|auto_exposure| marks(flags, auto_exposure, true)), [1 | 2 | 8; 2]);
        assert_eq!(marks(VECTORS_AT_OUTPUT | VECTORS_JITTERED, false, true), 4);
    }

    #[test]
    fn retired_contexts_drop_after_releasing_the_lock() {
        use std::sync::Arc;
        type Queue = Arc<Mutex<Vec<(Instant, Probe)>>>;
        struct Probe {
            list: Queue,
            unlocked_on_drop: Arc<AtomicBool>,
            dropped: Arc<AtomicBool>,
        }
        impl Drop for Probe {
            fn drop(&mut self) {
                self.unlocked_on_drop.store(self.list.try_lock().is_ok(), Relaxed);
                self.dropped.store(true, Relaxed);
            }
        }
        let list: Queue = Arc::new(Mutex::new(Vec::new()));
        let unlocked = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let kept_unlocked = Arc::new(AtomicBool::new(false));
        let kept_dropped = Arc::new(AtomicBool::new(false));
        list.lock().unwrap().push((Instant::now() - GONE - Duration::from_secs(1), Probe { list: list.clone(), unlocked_on_drop: unlocked.clone(), dropped: dropped.clone() }));
        list.lock().unwrap().push((Instant::now(), Probe { list: list.clone(), unlocked_on_drop: kept_unlocked.clone(), dropped: kept_dropped.clone() }));

        let (ready, remaining) = retire_from(&list, |since, _| since.elapsed() >= GONE);
        assert!(remaining);
        assert!(!dropped.load(Relaxed), "item waits for caller drop outside mutex");
        assert!(!kept_dropped.load(Relaxed));
        drop(ready);
        assert!(dropped.load(Relaxed));
        assert!(unlocked.load(Relaxed), "mutex must not be held during drop");
        assert!(!kept_dropped.load(Relaxed));
    }

    #[test]
    fn the_engine_s_questions_are_answered() {
        let mut count = 0i32;
        let mut desc = [0u64; 4];
        desc[0] = 0x1_0004;
        desc[2] = 1280 | 2560 << 32;
        desc[3] = &raw mut count as u64;
        assert_eq!((query(std::ptr::null_mut(), desc.as_mut_ptr().cast()), count), (DONE, 32));
        desc[0] = 5;
        assert_eq!(query(std::ptr::null_mut(), desc.as_mut_ptr().cast()), UNKNOWN);
    }
}
