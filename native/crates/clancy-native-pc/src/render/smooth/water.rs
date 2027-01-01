//! What water mirrors. The engine sends one ray for each four points of its water, and its own step only blends the frames before over them, so
//! the light of single rays is seen as grain that swims with the waves. Here each point gathers the rays around it that fit the slope of its own
//! wave, and its own frames before (`shaders/water_gather.hlsl`).
//!
//! All it takes is in the table of the engine's step, right behind which it runs. Points that are no water keep what the engine wrote.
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

/// The engine's step that brings the rays of water, one for each four points, to the whole picture. (With a ray for each point it is another one.)
const RESOLVED: u64 = 0x9a33_a94e_2820_9a2f;
/// In its table: how far the rays went, the water's depth, whose the rays are, how the water faced in the frame before and does now, the light
/// of the rays, what is written, and the camera.
const DISTANCES: u32 = 2;
const DEPTH: u32 = 4;
const RAYS: u32 = 6;
const SURFACES_BEFORE: u32 = 10;
const SURFACES: u32 = 12;
const LIGHT: u32 = 13;
const LIT: u32 = 18;
const CAMERA: u32 = 19;
/// In the table every program can read: how bright the picture is taken, by what light is scaled, and the frame's constants with by how much
/// bright rays are held down.
const EXPOSURE: u32 = 86;
const SCALES: u32 = 22;
const FRAME: u32 = 129;
const WEIGHT: u64 = 0x90;

const PROGRAM: &[u8] = include_bytes!("../../../shaders/water_gather.dxil");
const WORDS: usize = 33;
const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
/// So many frames may lie between two pictures of which the second takes the light of the first. (The count goes on beside the recording.)
const APART: u64 = 2;

/// Whether what water mirrors is ready behind a program with this sum.
pub(super) fn after(hash: u64) -> bool {
    hash == RESOLVED
}

// ---- The camera ---------------------------------------------------------------------------------------------------------------------------

type Axis = [f32; 3];

fn dot(a: Axis, b: Axis) -> f32 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

fn cross(a: Axis, b: Axis) -> Axis {
    std::array::from_fn(|i| a[(i + 1) % 3] * b[(i + 2) % 3] - a[(i + 2) % 3] * b[(i + 1) % 3])
}

/// The bytes of the engine's constants for a camera.
pub(super) const VIEW: usize = 480;
/// In numbers of 32 bits: from the world's axes to the camera's, from there to the picture, where it is not, and from a place seen by it to the
/// picture before.
const TO_PICTURE: usize = 16;
const PLACE: usize = 48;
const TO_BEFORE: usize = 104;

/// How a picture is seen: the axes across, up and ahead, and half the picture's width and height at a distance of one.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sight {
    axes: [Axis; 3],
    half: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Camera {
    sight: Sight,
    /// The camera, in the world.
    at: Axis,
    /// Depth is the second of these through how far away something is, and the first.
    depth: [f32; 2],
    /// The engine's own word on the picture before: how it was seen, and how far the camera has moved since.
    before: Option<(Sight, Axis)>,
}

impl Camera {
    /// `None`: they are no camera's.
    pub(super) fn of(bytes: &[u8; VIEW]) -> Option<Camera> {
        let word = |i: usize| f32::from_le_bytes([bytes[4 * i], bytes[4 * i + 1], bytes[4 * i + 2], bytes[4 * i + 3]]);
        let axis = |i: usize, sign: f32| [word(i), word(i + 4), word(i + 8)].map(|v| v * sign);
        let axes = [axis(0, 1.0), axis(1, 1.0), axis(2, -1.0)];
        let square = (0..3).all(|i| (0..3).all(|j| (dot(axes[i], axes[j]) - f32::from(u8::from(i == j))).abs() < 1e-3));
        let p = |row: usize, column: usize| word(TO_PICTURE + 4 * row + column);
        let numbers = (0..4).all(|r| (0..4).all(|c| p(r, c).is_finite())) && (0..4).all(|i| word(PLACE + i).is_finite());
        if !(square && numbers && p(0, 0) > 0.0 && p(1, 1) > 0.0 && p(2, 3) == -1.0 && p(3, 3) == 0.0 && p(3, 2) > 0.0) {
            return None;
        }
        Some(Camera {
            sight: Sight { axes, half: [1.0 / p(0, 0), 1.0 / p(1, 1)] },
            at: [0, 1, 2].map(|i| -word(PLACE + i)),
            depth: [-p(2, 2), p(3, 2)],
            before: Self::before(std::array::from_fn(|i| word(TO_BEFORE + i))),
        })
    }

    /// The camera a matrix to the picture before is made of. By how much that picture was moved for its samples is left out.
    fn before(m: [f32; 16]) -> Option<(Sight, Axis)> {
        let column = |i: usize| ([m[i], m[i + 4], m[i + 8]], m[i + 12]);
        let (ahead, depth) = column(3);
        let unit = dot(ahead, ahead);
        let straight = |i| {
            let (axis, shift) = column(i);
            let skew = dot(axis, ahead) / unit;
            let axis: Axis = std::array::from_fn(|k| axis[k] - skew * ahead[k]);
            (axis, shift - skew * depth, dot(axis, axis))
        };
        let ((across, x, wide), (up, y, tall)) = (straight(0), straight(1));
        let sound = m.iter().all(|v| v.is_finite())
            && (unit - 1.0).abs() < 0.01
            && wide > 0.0
            && tall > 0.0
            && dot(across, up).abs() < 0.01 * (wide * tall).sqrt()
            && dot(cross(up, across), ahead) > 0.0;
        sound.then(|| {
            let sight = Sight { axes: [across.map(|v| v / wide.sqrt()), up.map(|v| v / tall.sqrt()), ahead], half: [1.0 / wide.sqrt(), 1.0 / tall.sqrt()] };
            (sight, std::array::from_fn(|k| ahead[k] * depth + across[k] * x / wide + up[k] * y / tall))
        })
    }

    /// How the picture of `last` was seen, and how far the camera has moved since: by the engine's word if that is of the same picture. `None`: too
    /// much has changed for its light to be of use.
    fn since(&self, last: &Camera) -> Option<(Sight, Axis)> {
        let same = |s: &Sight| {
            let ([_, up, ahead], [_, last_up, last_ahead]) = (s.axes, last.sight.axes);
            dot(ahead, last_ahead) > 0.9998 && dot(up, last_up) > 0.9998 && (0..2).all(|i| (s.half[i] / last.sight.half[i] - 1.0).abs() < 0.01)
        };
        let (sight, moved) = self.before.filter(|(s, _)| same(s)).unwrap_or((last.sight, std::array::from_fn(|k| self.at[k] - last.at[k])));
        let ([_, up, ahead], [_, up_now, ahead_now]) = (sight.axes, self.sight.axes);
        let near = dot(moved, moved) <= 400.0
            && dot(ahead, ahead_now) >= 0.94
            && dot(up, up_now) >= 0.94
            && (0..2).all(|i| (self.sight.half[i] / sight.half[i] - 1.0).abs() <= 0.25);
        near.then_some((sight, moved))
    }

    /// What the program places points by, and whether there is no picture before.
    pub(super) fn words(&self, last: Option<&Camera>) -> ([f32; 28], bool) {
        let since = last.and_then(|last| self.since(last));
        let (before, moved) = since.unwrap_or((self.sight, [0.0; 3]));
        let Sight { axes: [across, up, ahead], half } = self.sight;
        let to = |axis: Axis, scale: f32| [dot(across, axis), dot(up, axis), dot(ahead, axis), dot(moved, axis)].map(|v| v / scale);
        let long = |axis: Axis, by: f32| [axis[0] * by, axis[1] * by, axis[2] * by, 0.0];
        let rows = [
            [half[0], half[1], self.depth[0], self.depth[1]],
            to(before.axes[0], before.half[0]),
            to(before.axes[1], before.half[1]),
            to(before.axes[2], 1.0),
            long(across, half[0]),
            long(up, half[1]),
            long(ahead, 1.0),
        ];
        (std::array::from_fn(|i| rows[i / 4][i % 4]), since.is_none())
    }
}

// ---- The program --------------------------------------------------------------------------------------------------------------------------

/// What it reads and writes, and where the engine's scales are on the card (0: they are given as numbers).
pub(super) struct Water<'a> {
    pub(super) rays: &'a Tex,
    pub(super) distances: &'a Tex,
    pub(super) light: &'a Tex,
    pub(super) surfaces: &'a Tex,
    pub(super) surfaces_before: &'a Tex,
    pub(super) depth: &'a Tex,
    pub(super) exposure: &'a Tex,
    pub(super) lit: &'a Tex,
    pub(super) camera: Camera,
    pub(super) weight: f32,
    pub(super) scales: u64,
    pub(super) numbers: [f32; 2],
    pub(super) frame: u64,
}

impl Water<'_> {
    /// Whether the textures are as large as they have to be, and of the kinds the program takes.
    pub(super) fn fits(&self) -> Result<(), String> {
        let of = size(self.lit);
        let half = of.map(|s| s / 2);
        if of.iter().any(|s| s % 2 != 0 || *s == 0)
            || [self.surfaces, self.surfaces_before, self.depth].iter().any(|t| size(t) != of)
            || [self.rays, self.distances, self.light].iter().any(|t| size(t) != half)
        {
            let [rays, water, depth] = [self.rays, self.surfaces, self.depth].map(size);
            return Err(format!("the engine writes {of:?}, from rays {rays:?}, water {water:?} and depth {depth:?}"));
        }
        let one = |t: &Tex, format: u32| t.view_format(format, false, 0) == Some(format);
        if self.lit.view_format(42, true, 0) != Some(42) || !(one(self.rays, 42) && one(self.distances, 34) && one(self.light, 26) && one(self.depth, 41)) {
            return Err("its textures are of other formats".into());
        }
        Ok(())
    }
}

struct History {
    size: [u32; 2],
    /// Light, and of how many rays it is, in turns.
    pictures: [ID3D12Resource; 2],
    turn: usize,
    /// The camera of the last picture, and its frame.
    last: Option<(Camera, u64)>,
}

struct Kept {
    pass: Option<Pass>,
    history: Option<History>,
    /// Those that lists on their way may still use.
    left: Vec<(Instant, History)>,
}

// SAFETY: D3D12's objects are free-threaded.
unsafe impl Send for Kept {}

static KEPT: Mutex<Kept> = Mutex::new(Kept { pass: None, history: None, left: Vec::new() });

/// Records it; all textures are at home, before and after.
pub(super) fn record(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, w: &Water) -> Result<(), String> {
    clock::part("what water mirrors gathered");
    let of = size(w.lit);
    let mut kept = held(&KEPT);
    let kept = &mut *kept;
    kept.left.retain(|(since, _)| crate::render::hooks::may_need(*since));
    if kept.history.as_ref().is_some_and(|h| h.size != of) {
        kept.left.extend(kept.history.take().map(|h| (Instant::now(), h)));
    }
    if kept.history.is_none() {
        let [a, b] = [(); 2].map(|()| texture(device, of, FORMAT));
        kept.history = Some(History { size: of, pictures: [a?, b?], turn: 0, last: None });
    }
    if kept.pass.is_none() {
        kept.pass = Some(Pass::with_buffers(device, PROGRAM, WORDS as u32, 8, 2, [1, 0])?);
    }
    let (Some(pass), Some(history)) = (&mut kept.pass, &mut kept.history) else { return Err("no program".into()) };

    let last = history.last.filter(|(_, frame)| w.frame.checked_sub(*frame).is_some_and(|gap| gap <= APART));
    let (placed, restarted) = w.camera.words(last.as_ref().map(|(c, _)| c));
    if placed.iter().any(|v| !v.is_finite()) {
        return Err("its camera is not one of numbers".into());
    }
    let mut words = [0; WORDS];
    words[..28].copy_from_slice(&placed.map(f32::to_bits));
    words[28..].copy_from_slice(&[w.weight.to_bits(), restarted.into(), w.numbers[0].to_bits(), w.numbers[1].to_bits(), u32::from(w.scales == 0)]);

    let format = |t: &Tex| t.view_format(0, false, 0).map(|f| DXGI_FORMAT(f as i32)).ok_or("a texture cannot be read");
    let surface = |t: &Tex| t.view_format(28, false, 0).or_else(|| t.view_format(0, false, 0)).map(|f| DXGI_FORMAT(f as i32)).ok_or("how water faces cannot be read");
    let (before, after) = (&history.pictures[history.turn], &history.pictures[1 - history.turn]);
    let reads = [
        Some((&w.rays.resource, DXGI_FORMAT_R32_UINT)),
        Some((&w.distances.resource, DXGI_FORMAT_R16G16_FLOAT)),
        Some((&w.light.resource, DXGI_FORMAT_R11G11B10_FLOAT)),
        Some((&w.surfaces.resource, surface(w.surfaces)?)),
        Some((&w.depth.resource, DXGI_FORMAT_R32_FLOAT)),
        Some((&w.exposure.resource, format(w.exposure)?)),
        Some((before, FORMAT)),
        Some((&w.surfaces_before.resource, surface(w.surfaces_before)?)),
    ];
    let writes = [(after, FORMAT), (&w.lit.resource, DXGI_FORMAT_R32_UINT)];
    writes.iter().for_each(|t| turn(list, t.0, Is::Home, Is::Written));
    pass.run_with(device, list, &words, &reads, &writes, &[w.scales], of.map(|s| s.div_ceil(8)));
    writes.iter().for_each(|t| turn(list, t.0, Is::Written, Is::Home));
    history.turn = 1 - history.turn;
    history.last = Some((w.camera, w.frame));
    Ok(())
}

/// Nothing is known of a picture before.
#[cfg(test)]
pub(super) fn forget() {
    held(&KEPT).history = None;
}

impl Recorder {
    /// What water mirrors, which the engine has just brought to its picture, is gathered from its rays.
    ///
    /// # Safety
    /// As [`Recorder::smooth`].
    pub(super) unsafe fn gather_water(&mut self, pipe: Pipe) -> Result<(), String> {
        // SAFETY: the caller's, all the way down.
        unsafe {
            let r = self.shared();
            let mut seen = |slot: u8, entry: u32, what: &str| match self.says(pipe, slot, entry) {
                Some(Says::Shader { resource, .. } | Says::Unordered { resource, .. }) => r.textures.get(resource.object).ok_or_else(|| format!("{what} not found")),
                _ => Err(format!("{what} not found")),
            };
            let rays = seen(1, RAYS, "whose the rays are is")?;
            let distances = seen(1, DISTANCES, "how far the rays went is")?;
            let light = seen(1, LIGHT, "the light of the rays is")?;
            let surfaces = seen(1, SURFACES, "how the water faces is")?;
            let surfaces_before = seen(1, SURFACES_BEFORE, "how the water faced is")?;
            let depth = seen(1, DEPTH, "how far away the water is, is")?;
            let lit = seen(1, LIT, "what the engine writes is")?;
            let exposure = seen(0, EXPOSURE, "how bright the picture is taken is")?;

            let mut constants = [0u8; VIEW];
            let camera = match self.says(pipe, 1, CAMERA) {
                Some(Says::Constant { address, size }) if size as usize >= VIEW => {
                    let there = r.space.read(r.space.title_address(address), constants.as_mut_ptr(), VIEW as u64);
                    there.then(|| Camera::of(&constants)).flatten()
                }
                _ => None,
            };
            let camera = camera.ok_or("its camera is not found")?;
            let number = |address: u64| {
                let mut v = [0u8; 4];
                r.space.read(address, v.as_mut_ptr(), 4).then(|| f32::from_le_bytes(v))
            };
            let weight = match self.says(pipe, 0, FRAME) {
                Some(Says::Constant { address, size }) if u64::from(size) >= WEIGHT + 4 => number(r.space.title_address(address) + WEIGHT),
                _ => None,
            };
            let weight = weight.ok_or("the frame's constants are not found")?;
            // By what light is scaled: the card may have written it, so it is read there if memory of the card's shows it.
            let (scales, _) = self.bytes_said(pipe, 0, SCALES).filter(|(_, bytes)| *bytes >= 8).ok_or("by what light is scaled is not found")?;
            let at = if scales % 4 == 0 && r.space.backed(scales, 8) { r.space.va(scales) } else { 0 };
            let numbers = if at != 0 { [0.0; 2] } else { [number(scales), number(scales + 4)].map(|n| n.unwrap_or(0.0)) };
            if at == 0 && numbers[0] == 0.0 {
                return Err("by what light is scaled is not found".into());
            }

            let all = [&rays, &distances, &light, &surfaces, &surfaces_before, &depth, &lit, &exposure].map(|t| t.clone());
            let w = Water {
                rays: &rays,
                distances: &distances,
                light: &light,
                surfaces: &surfaces,
                surfaces_before: &surfaces_before,
                depth: &depth,
                exposure: &exposure,
                lit: &lit,
                camera,
                weight,
                scales: at,
                numbers,
                frame: r.space.frames(),
            };
            w.fits()?;
            let mut done = Err("there is no list".to_owned());
            self.aside(&all, |list| {
                rays::barrier(list);
                done = record(&r.device, list, &w);
            });
            done
        }
    }
}
