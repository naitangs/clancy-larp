//! Intel's XeSS in the place of the engine's upscaler: the engine's calls ([`super::super::dlss`]) told to `libxess.dll`, on any card.
//!
//! The library is the player's, loaded when it is first chosen and called through its exports; the structures are those of `xess.h` and
//! `xess_d3d12.h`, SDK 3.0. A context is made with the first picture, for the size of the output, what the engine's description says and the quality
//! whose range of sizes holds what the engine draws; another one when one of these changes, and the one before goes when the card is through with it.
//! It reads and writes as compute programs do. What the engine multiplied its picture by is taken out again (its inverse), and a picture in HDR is
//! scaled by the engine's exposure where there is one, by the library's own guess else.
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::super::fsr::{Runs, files};

pub(in super::super) const FILE: &str = "libxess.dll";

type Handle = *mut c_void;

/// `xess_quality_settings_t`, from the largest size drawn to the smallest.
const QUALITIES: [(i32, &str); 7] = [
    (106, "native"),
    (105, "ultra quality plus"),
    (104, "ultra quality"),
    (103, "quality"),
    (102, "balanced"),
    (101, "performance"),
    (100, "ultra performance"),
];

// What a context is made for.
const VECTORS_AT_OUTPUT: u32 = 1 << 0;
const DEPTH_INVERTED: u32 = 1 << 1;
const EXPOSURE: u32 = 1 << 2;
const NOT_HDR: u32 = 1 << 6;
const VECTORS_JITTERED: u32 = 1 << 7;
const EXPOSURE_BY_ITSELF: u32 = 1 << 8;
const WARNINGS: i32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Size([u32; 2]);

#[repr(C)]
struct Init {
    output: Size,
    quality: i32,
    flags: u32,
    nodes: [u32; 2],
    /// Memory of the caller's for its buffers and textures: none, it takes its own.
    buffers: *mut c_void,
    buffers_at: u64,
    textures: *mut c_void,
    textures_at: u64,
    pipelines: *mut c_void,
}

#[repr(C)]
struct Execute {
    /// The picture, movement, depth, exposure, a mask, and where it goes.
    textures: [*mut c_void; 6],
    jitter: [f32; 2],
    exposure: f32,
    reset: u32,
    input: Size,
    /// Where in each of them it begins.
    corners: [Size; 6],
    /// Places for its descriptors: none, it has its own.
    heap: *mut c_void,
    heap_at: u32,
}

const _: () = {
    assert!(size_of::<Init>() == 64 && size_of::<Execute>() == 136);
    assert!(std::mem::offset_of!(Execute, input) == 64 && std::mem::offset_of!(Execute, heap) == 120);
};

type Say = unsafe extern "C" fn(*const c_char, i32);

struct Api {
    create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    init: unsafe extern "C" fn(Handle, *const Init) -> i32,
    execute: unsafe extern "C" fn(Handle, *mut c_void, *const Execute) -> i32,
    destroy: unsafe extern "C" fn(Handle) -> i32,
    sizes: unsafe extern "C" fn(Handle, *const Size, i32, *mut Size, *mut Size, *mut Size) -> i32,
    vectors_scale: unsafe extern "C" fn(Handle, f32, f32) -> i32,
    exposure: unsafe extern "C" fn(Handle, f32) -> i32,
    says: unsafe extern "C" fn(Handle, i32, Say) -> i32,
}

/// Where the player has the file, or where it was looked for.
fn file() -> &'static Result<PathBuf, String> {
    static FILE: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    FILE.get_or_init(|| files::first(&files::places_of_intels_upscaler(files::home().as_deref())).map(|(folder, _)| folder.join(self::FILE)))
}

static API: OnceLock<Result<Api, String>> = OnceLock::new();
/// The version that runs.
pub(in super::super) static RUNS: Runs = Runs::none();

/// The file is not there at all.
pub(in super::super) fn is_file_missing() -> bool {
    file().is_err()
}

/// Whether it is to be had: the first time it is loaded, and has to take the card.
pub(in super::super) fn there() -> bool {
    let Some(card) = super::super::card::get() else { return false };
    API.get_or_init(|| {
        let made = file().clone().map_err(|looked| format!("{FILE} is not there. Looked in {looked}")).and_then(|path| {
            let api = load(&path)?;
            // (One made and let go again shows whether it takes this card.)
            create(&api, &card.device).map(|context| {
                // SAFETY: made just now, used by nothing.
                unsafe { (api.destroy)(context) };
                api
            })
        });
        match &made {
            Ok(_) => tracing::info!("XeSS: ready ({})", RUNS.named(FILE)),
            Err(why) => tracing::warn!("XeSS: not to be had: {why}"),
        }
        made
    })
    .is_ok()
}

fn load(path: &Path) -> Result<Api, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    let name: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str()).chain([0]).collect();
    // SAFETY: a text with an end. (What it needs is looked for beside it.)
    let library = unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if library.is_null() {
        return Err(format!("{} cannot be loaded: {}", path.display(), std::io::Error::last_os_error()));
    }
    let export = |name: &CStr| {
        // SAFETY: a library that stays, a text with an end.
        unsafe { GetProcAddress(library, name.as_ptr().cast()) }.map(|f| f as usize).ok_or_else(|| format!("{FILE} has no {}", name.to_string_lossy()))
    };
    // SAFETY: the export by its header, and room for the four numbers of the answer.
    let version = unsafe {
        let ask = std::mem::transmute::<usize, unsafe extern "C" fn(*mut [u16; 4]) -> i32>(export(c"xessGetVersion")?);
        let mut version = [0u16; 4];
        (ask(&mut version) >= 0).then_some(version)
    };
    RUNS.is(version.map(|v| format!("{}.{}.{}", v[0], v[1], v[2])));
    // SAFETY: the exports by their headers.
    unsafe {
        Ok(Api {
            create: std::mem::transmute::<usize, unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32>(export(c"xessD3D12CreateContext")?),
            init: std::mem::transmute::<usize, unsafe extern "C" fn(Handle, *const Init) -> i32>(export(c"xessD3D12Init")?),
            execute: std::mem::transmute::<usize, unsafe extern "C" fn(Handle, *mut c_void, *const Execute) -> i32>(export(c"xessD3D12Execute")?),
            destroy: std::mem::transmute::<usize, unsafe extern "C" fn(Handle) -> i32>(export(c"xessDestroyContext")?),
            sizes: std::mem::transmute::<usize, unsafe extern "C" fn(Handle, *const Size, i32, *mut Size, *mut Size, *mut Size) -> i32>(export(c"xessGetOptimalInputResolution")?),
            vectors_scale: std::mem::transmute::<usize, unsafe extern "C" fn(Handle, f32, f32) -> i32>(export(c"xessSetVelocityScale")?),
            exposure: std::mem::transmute::<usize, unsafe extern "C" fn(Handle, f32) -> i32>(export(c"xessSetExposureMultiplier")?),
            says: std::mem::transmute::<usize, unsafe extern "C" fn(Handle, i32, Say) -> i32>(export(c"xessSetLoggingCallback")?),
        })
    }
}

/// What the library has to say.
unsafe extern "C" fn message(text: *const c_char, _: i32) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    if text.is_null() || SAID.fetch_add(1, Relaxed) >= 50 {
        return;
    }
    // SAFETY: a text with an end, there for the call.
    tracing::warn!("XeSS: the library says: {}", unsafe { CStr::from_ptr(text) }.to_string_lossy().trim_end());
}

fn create(api: &Api, device: &ID3D12Device) -> Result<Handle, String> {
    let mut handle = null_mut();
    // SAFETY: a device that is there and a place for the answer.
    let said = unsafe { (api.create)(device.as_raw(), &mut handle) };
    if said < 0 || handle.is_null() { Err(format!("this card or its driver is refused ({said})")) } else { Ok(handle) }
}

/// The library's marks for what the engine began with (`ffx_upscale.h`), with or without an exposure of the engine's.
fn marks(engine: u32, exposure: bool) -> u32 {
    let hdr = engine & 1 != 0;
    [
        (!hdr, NOT_HDR),
        (engine & 1 << 1 != 0, VECTORS_AT_OUTPUT),
        (engine & 1 << 2 != 0, VECTORS_JITTERED),
        (engine & 1 << 3 != 0, DEPTH_INVERTED),
        (hdr && exposure, EXPOSURE),
        (hdr && !exposure, EXPOSURE_BY_ITSELF),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .fold(0, |all, (_, mark)| all | mark)
}

/// The sizes drawn that a quality takes for an output: the best, the least and the most.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Range {
    best: [u32; 2],
    least: [u32; 2],
    most: [u32; 2],
}

impl Range {
    fn holds(&self, render: [u32; 2]) -> bool {
        (0..2).all(|i| (self.least[i]..=self.most[i]).contains(&render[i]))
    }
}

/// The quality for `render`: of those whose range holds it the one with the nearest best size.
fn quality(render: [u32; 2], ranges: &[(i32, Range)]) -> Option<(i32, Range)> {
    let off = |r: &Range| r.best[0].abs_diff(render[0]) + r.best[1].abs_diff(render[1]);
    ranges.iter().filter(|(_, r)| r.holds(render)).min_by_key(|(_, r)| off(r)).copied()
}

/// A context of the library's.
struct Context {
    handle: Handle,
    output: [u32; 2],
    marks: u32,
    range: Range,
    /// It has made a picture.
    begun: bool,
}

impl Drop for Context {
    /// (Only when the card is through with all it recorded.)
    fn drop(&mut self) {
        if let Some(Ok(api)) = API.get() {
            // SAFETY: made by the library, and nobody uses it any more.
            unsafe { (api.destroy)(self.handle) };
        }
    }
}

impl Context {
    fn new(api: &Api, device: &ID3D12Device, render: [u32; 2], output: [u32; 2], marks: u32) -> Result<Context, String> {
        let handle = create(api, device)?;
        let zero = Range { best: [0; 2], least: [0; 2], most: [0; 2] };
        // (It goes with this wherever that ends.)
        let mut context = Context { handle, output, marks, range: zero, begun: false };
        let size = Size(output);
        let ranges: Vec<_> = QUALITIES
            .iter()
            .filter_map(|&(quality, _)| {
                let mut said = [Size::default(); 3];
                let [best, least, most] = &mut said;
                // SAFETY: a context of the library's, and places for the answers.
                let well = unsafe { (api.sizes)(handle, &size, quality, best, least, most) } >= 0;
                well.then_some((quality, Range { best: said[0].0, least: said[1].0, most: said[2].0 }))
            })
            .collect();
        let (quality, range) = quality(render, &ranges).ok_or_else(|| format!("{render:?} to {output:?} is a size it does not take"))?;
        context.range = range;
        let init = Init { output: size, quality, flags: marks, nodes: [0; 2], buffers: null_mut(), buffers_at: 0, textures: null_mut(), textures_at: 0, pipelines: null_mut() };
        // SAFETY: a context of the library's and its description.
        let said = unsafe {
            (api.says)(handle, WARNINGS, message);
            (api.init)(handle, &init)
        };
        if said < 0 {
            return Err(format!("{render:?} to {output:?} is refused ({said})"));
        }
        let name = QUALITIES.iter().find(|(q, _)| *q == quality).map_or("?", |(_, name)| name);
        tracing::info!("XeSS: made for {render:?} to {output:?} ({name}), marks {marks:#x}: {}", RUNS.named("XeSS"));
        Ok(context)
    }
}

/// What the engine says of a picture, and its textures at [`super::super::passes::Is::Read`], where it goes at [`super::super::passes::Is::Written`].
pub(in super::super) struct Picture<'a> {
    pub(in super::super) flags: u32,
    pub(in super::super) color: &'a ID3D12Resource,
    pub(in super::super) depth: &'a ID3D12Resource,
    pub(in super::super) vectors: &'a ID3D12Resource,
    pub(in super::super) exposure: Option<&'a ID3D12Resource>,
    pub(in super::super) out: &'a ID3D12Resource,
    pub(in super::super) render: [u32; 2],
    pub(in super::super) output: [u32; 2],
    pub(in super::super) jitter: [f32; 2],
    pub(in super::super) vectors_scale: [f32; 2],
    pub(in super::super) pre_exposure: f32,
    pub(in super::super) reset: bool,
}

/// Intel's side of one of the engine's upscalers.
#[derive(Default)]
pub(in super::super) struct Side {
    context: Option<Context>,
    refused: Option<([u32; 2], [u32; 2], u32)>,
    /// Those before, which lists on their way may still use, and since when.
    left: Vec<(Instant, Context)>,
}

// SAFETY: the library's names for something, used by one thread at a time (whoever holds the engine's contexts).
unsafe impl Send for Side {}

impl Side {
    /// All of it goes, and has to wait for the card.
    pub(in super::super) fn leave(&mut self) {
        self.left.extend(self.context.take().map(|context| (Instant::now(), context)));
    }

    /// Whether nothing of it is on its way any more; what the card is through with goes.
    pub(in super::super) fn is_gone(&mut self) -> bool {
        self.left.retain(|(since, _)| crate::render::hooks::may_need(*since));
        self.context.is_none() && self.left.is_empty()
    }

    /// Records a picture. The list's heaps, root signature and program are the library's afterwards.
    pub(in super::super) fn record(&mut self, device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, p: &Picture) -> Result<(), String> {
        let Some(Ok(api)) = API.get() else { return Err("XeSS is not there".into()) };
        self.with(api, device, list, p)
    }

    fn with(&mut self, api: &Api, device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, p: &Picture) -> Result<(), String> {
        let exposure = p.exposure.filter(|_| p.flags & 1 != 0 && p.flags & 1 << 5 == 0);
        let marks = marks(p.flags, exposure.is_some());
        if !self.context.as_ref().is_some_and(|c| c.output == p.output && c.marks == marks && c.range.holds(p.render)) {
            let asked = (p.render, p.output, marks);
            if self.refused == Some(asked) {
                return Err("XeSS refused this size".into());
            }
            self.leave();
            self.is_gone();
            self.context = Some(Context::new(api, device, p.render, p.output, marks).inspect_err(|_| self.refused = Some(asked))?);
        }
        let context = self.context.as_mut().ok_or("it is not made")?;
        let or_one = |v: f32| if v.is_normal() { v } else { 1.0 };
        let raw = |t: Option<&ID3D12Resource>| t.map_or(null_mut(), |t| t.as_raw());
        let execute = Execute {
            textures: [raw(Some(p.color)), raw(Some(p.vectors)), raw(Some(p.depth)), raw(exposure), null_mut(), raw(Some(p.out))],
            jitter: p.jitter,
            exposure: 1.0,
            reset: u32::from(p.reset || !context.begun),
            input: Size(p.render),
            corners: [Size::default(); 6],
            heap: null_mut(),
            heap_at: 0,
        };
        // SAFETY: a context that is made; an open list and textures that stay until the card is through with them.
        let said = unsafe {
            (api.vectors_scale)(context.handle, or_one(p.vectors_scale[0]), or_one(p.vectors_scale[1]));
            (api.exposure)(context.handle, 1.0 / or_one(p.pre_exposure));
            (api.execute)(context.handle, list.as_raw(), &execute)
        };
        // (After a picture that did not come it begins anew.)
        context.begun = said >= 0;
        if said < 0 { Err(format!("XeSS refuses a picture ({said})")) } else { Ok(()) }
    }
}

#[cfg(test)]
#[path = "upscale_tests.rs"]
mod tests;
