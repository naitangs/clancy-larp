//! The engine traces one point in four of its fog and smoke in a frame, and takes the others from the frames before. Where the light in them moves,
//! new and old differ in a pattern that comes again every four points. This evens it out (`shaders/fog_even.hlsl`) in the picture the engine goes
//! on with, not in the one it keeps for the next frame: what is wrong for one frame stays out of the next.
use std::sync::Mutex;
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::super::clock;
use super::super::engine::Pipe;
use super::super::passes::{Is, Pass, texture, turn};
use super::super::rays;
use super::super::recorder::Recorder;
use super::super::records::Says;
use super::super::textures::Tex;
use super::{held, size};

/// The engine's programs that put a frame's fog together, and how many places further each has its textures: the whole picture at once (two
/// qualities), or its tiles by what is in them. Of those two kinds of tiles this is the one the engine does last.
const REBUILT: [(u64, u32); 3] = [(0xdb96_7f7b_25eb_a39a, 0), (0xe1a4_af1d_3785_a7ab, 0), (0x982f_3ccc_d5c0_4294, 1)];
/// In the table of the first: how far away things are, the light in the fog, and how much is seen through it.
const DEPTH: u32 = 14;
const LIGHT: u32 = 21;
const CLEAR: u32 = 24;

const PROGRAM: &[u8] = include_bytes!("../../../shaders/fog_even.dxil");
const FORMATS: [DXGI_FORMAT; 2] = [DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R10G10B10A2_UNORM];

struct Between {
    size: [u32; 2],
    /// Light and clearness after the first of the two runs.
    textures: [ID3D12Resource; 2],
}

struct Kept {
    pass: Option<Pass>,
    between: Option<Between>,
    /// Those that lists on their way may still use.
    left: Vec<(Instant, Between)>,
}

// SAFETY: D3D12's objects are free-threaded.
unsafe impl Send for Kept {}

static KEPT: Mutex<Kept> = Mutex::new(Kept { pass: None, between: None, left: Vec::new() });

/// Whether fog is ready behind a program with this sum: how many places further its textures are.
pub(super) fn after(hash: u64) -> Option<u32> {
    REBUILT.iter().find(|(of, _)| *of == hash).map(|(_, moved)| *moved)
}

/// Whether the textures are as large as each other, and of the kinds the program takes.
pub(super) fn fits(light: &Tex, clear: &Tex, depth: &Tex) -> Result<(), String> {
    let of = size(light);
    if size(clear) != of || size(depth) != of {
        return Err(format!("its light is {of:?}, what is seen through it {:?}, its depth {:?}", size(clear), size(depth)));
    }
    let as_is = |t: &Tex, format: u32, written: bool| t.view_format(format, written, 0) == Some(format);
    if !(as_is(light, 42, true) && as_is(clear, 24, true) && as_is(depth, 41, false)) {
        return Err("its textures are of other formats".into());
    }
    Ok(())
}

/// Records both runs; all textures are at home, before and after.
pub(super) fn record(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, light: &Tex, clear: &Tex, depth: &Tex) -> Result<(), String> {
    clock::part("fog and smoke evened out");
    let size = size(light);
    let mut kept = held(&KEPT);
    let kept = &mut *kept;
    kept.left.retain(|(since, _)| crate::render::hooks::may_need(*since));
    if kept.between.as_ref().is_some_and(|b| b.size != size) {
        kept.left.extend(kept.between.take().map(|b| (Instant::now(), b)));
    }
    if kept.between.is_none() {
        let [a, b] = FORMATS.map(|f| texture(device, size, f));
        kept.between = Some(Between { size, textures: [a?, b?] });
    }
    if kept.pass.is_none() {
        kept.pass = Some(Pass::new(device, PROGRAM, 2, 3, 2)?);
    }
    let (Some(pass), Some(Between { textures: between, .. })) = (&mut kept.pass, &kept.between) else { return Err("no program".into()) };
    let groups = size.map(|s| s.div_ceil(8));
    let theirs = [&light.resource, &clear.resource];
    let far = Some((&depth.resource, DXGI_FORMAT_R32_FLOAT));
    let with = |of: [_; 2]| [(of[0], FORMATS[0]), (of[1], FORMATS[1])];
    let ours = [&between[0], &between[1]];

    ours.iter().for_each(|t| turn(list, t, Is::Home, Is::Written));
    let [a, b] = with(theirs);
    pass.run(device, list, &[1, 0], &[Some(a), Some(b), far], &with(ours), groups);
    ours.iter().for_each(|t| turn(list, t, Is::Written, Is::Read));
    theirs.iter().for_each(|t| turn(list, t, Is::Home, Is::Written));
    let [a, b] = with(ours);
    pass.run(device, list, &[0, 1], &[Some(a), Some(b), far], &with(theirs), groups);
    ours.iter().for_each(|t| turn(list, t, Is::Read, Is::Home));
    theirs.iter().for_each(|t| turn(list, t, Is::Written, Is::Home));
    Ok(())
}

impl Recorder {
    /// The fog the engine has just put together is evened out.
    ///
    /// # Safety
    /// As [`Recorder::smooth`].
    pub(super) unsafe fn even_fog(&mut self, pipe: Pipe, moved: u32) -> Result<(), String> {
        let r = self.shared();
        let mut seen = |entry: u32| {
            // SAFETY: the caller's.
            match unsafe { self.says(pipe, 1, entry + moved) } {
                Some(Says::Shader { resource, .. } | Says::Unordered { resource, .. }) => r.textures.get(resource.object),
                _ => None,
            }
        };
        let light = seen(LIGHT).ok_or("its light is not found")?;
        let clear = seen(CLEAR).ok_or("how much is seen through it is not found")?;
        let depth = seen(DEPTH).ok_or("how far away things are is not found")?;
        fits(&light, &clear, &depth)?;
        let mut done = Err("there is no list".to_owned());
        // SAFETY: the caller's.
        unsafe {
            self.aside(&[light.clone(), clear.clone(), depth.clone()], |list| {
                rays::barrier(list);
                done = record(&r.device, list, &light, &clear, &depth);
            })
        };
        done
    }
}
