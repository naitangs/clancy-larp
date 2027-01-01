//! DLSS Ray Reconstruction: what it wants to know besides the picture, found in what the engine draws, and brought into the shape it takes.
//!
//! The model that makes the picture large takes the noise out of traced light as well if it knows the surfaces: their colours, the way they face,
//! how rough they are, how far away what they mirror is, and the camera. The engine has all that, and nothing but its programs says where:
//!
//! * the **surfaces** are the last six targets bound at once with the depth texture the picture has, by their formats ([`SURFACES`]);
//! * the **camera** is in the constants of the draw that writes how everything moved, or of the dispatches that trace what is mirrored ([`View`]);
//! * **what is mirrored** is what the engine's own filter for it reads.
//!
//! Recorders tell of those ([`targets`], [`Recorder::tell_of_rays`]); [`find`] takes what fits the picture that is to be made. Something missing
//! is said once, and DLSS makes the picture without it. From Clancy's `dlss/rr.rs`, `rr/hit.rs`, `rr/convert.rs` (GPL-3.0-or-later).
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::clock;
use super::engine::Pipe;
use super::layouts::Bound;
use super::passes::{Is, Pass, Seen, plain, texture, turn};
use super::recorder::{Recorder, Renderer};
use super::records::Says;
use super::textures::Tex;
use crate::title::get;

mod energy;
mod filters;
pub(super) mod made;
mod glass;
mod light;
mod motion;
mod objects;
mod own;
mod skin;
mod water;

/// Whether a draw with this program for its pixels lays the light under skin over the picture.
pub(super) fn scatters(pixel: Option<u64>) -> bool {
    skin::scatters(pixel)
}

pub(super) use skin::guide as skin;
/// One test at a time has the picture that is measured.
#[cfg(test)]
pub(super) static MEASURES: Mutex<()> = Mutex::new(());

static ASKED: AtomicBool = AtomicBool::new(false);
static THERE: AtomicBool = AtomicBool::new(false);
static GIVEN_UP: AtomicBool = AtomicBool::new(false);

/// The player wants it, or not any more.
pub(crate) fn ask(on: bool) {
    if ASKED.swap(on, Relaxed) != on {
        // (How it went the last time it was on says nothing of this time.)
        *held(&LAST) = None;
        filters::used();
    }
}

/// Raw reflections are wanted: their programs' raw forms, and the picture cleaned for the library (`light`).
static RAW: AtomicBool = AtomicBool::new(false);
/// The raw forms are there ([`super::pack::Pack::with_raw`]).
static RAW_THERE: AtomicBool = AtomicBool::new(false);

/// The player wants raw reflections, or not.
pub(crate) fn ask_raw(on: bool) {
    if RAW.swap(on, Relaxed) != on {
        tracing::info!("Ray Reconstruction: raw reflections are {}", if on { "wanted" } else { "off" });
    }
}

/// Ray Reconstruction makes the pictures and the player wants its reflections raw.
fn raw_wanted() -> bool {
    ASKED.load(Relaxed) && RAW.load(Relaxed)
}

pub(super) fn raw_is_there(there: bool) {
    RAW_THERE.store(there, Relaxed);
    if RAW.load(Relaxed) {
        tracing::info!("Ray Reconstruction: the raw forms of the programs behind the reflections are {}", if there { "there" } else { "not there: only the picture is cleaned" });
    }
}

/// Whether the dispatches behind the reflections take their raw forms: the player wants them, and nothing of the engine's smooths what they make.
#[inline]
pub(super) fn raw() -> bool {
    RAW.load(Relaxed) && filters::raw()
}

/// What becomes of the raw reflections now, for the menu.
pub(crate) fn raw_status() -> String {
    raw_said(RAW.load(Relaxed), RAW_THERE.load(Relaxed), filters::raw()).into()
}

fn raw_said(asked: bool, there: bool, unfiltered: bool) -> &'static str {
    match (asked, there, unfiltered) {
        (false, ..) => "Raw reflections are off",
        (true, _, false) => "Raw reflections: on, but Ray Reconstruction does not make the pictures",
        (true, false, true) => "Raw reflections: only the picture is cleaned; their programs are not there (the log of the start says why)",
        (true, true, true) => "Raw reflections: on",
    }
}

static MODEL: AtomicU32 = AtomicU32::new(0);

/// The model the player wants, by the library's number (0: its own choice).
pub(crate) fn ask_model(model: u32) {
    MODEL.store(model, Relaxed);
}

pub(super) fn model() -> u32 {
    MODEL.load(Relaxed)
}

/// Whether it is to be had, or why not, by what the library says: that it has it, that it wants another driver, and how it began. `file`: some folder
/// has its file; without one the library may still have it, from the driver, so that only counts where it has not.
pub(super) fn answer([there, driver, began]: [Option<u32>; 3], file: bool) -> Result<(), String> {
    match (there, driver) {
        (Some(1), _) => Ok(()),
        (_, Some(1)) => Err("it needs a newer driver".into()),
        _ if !file => Err(format!("{} is missing: `clancy get-dlss` fetches it", super::nvidia_files::RAYS)),
        _ => Err(format!("another driver wanted: {driver:?}, the library's answer: {began:x?}")),
    }
}

/// Whether the library has it for this card, or why not.
pub(super) fn offered(there: Result<(), String>) {
    match &there {
        Ok(()) => tracing::info!("Ray Reconstruction: to be had"),
        Err(why) => tracing::info!("Ray Reconstruction: not to be had ({why})"),
    }
    THERE.store(there.is_ok(), Relaxed);
    *held(&NOT_THERE) = there.err();
}

/// Whether it is to make the pictures.
#[inline]
pub(super) fn on() -> bool {
    ASKED.load(Relaxed) && THERE.load(Relaxed) && !GIVEN_UP.load(Relaxed)
}

/// Another upscaler than DLSS makes the pictures. (A word of its own: it is asked at every draw.)
static ELSEWHERE: AtomicBool = AtomicBool::new(false);

/// Who makes the pictures from here on.
pub(super) fn made_by(dlss: bool) {
    ELSEWHERE.store(!dlss, Relaxed);
}

/// Whether it is to make the pictures and can: what it reads is only gathered then, and what stands back for it does so only then.
#[inline]
pub(super) fn makes() -> bool {
    on() && !ELSEWHERE.load(Relaxed)
}

pub(super) use filters::{frame, off as filters_off};
use filters::{BACK, OFF, STAY};

// ---- What it does now ----------------------------------------------------------------------------------------------------------------------

/// Why the library does not have it.
static NOT_THERE: Mutex<Option<String>> = Mutex::new(None);
/// How the last picture went that it was to make: made, or why not. Nothing: there was none since the player asked.
static LAST: Mutex<Option<Result<(), String>>> = Mutex::new(None);

/// What it does now.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum State {
    #[default]
    Off,
    /// It is to make the next picture.
    Waits,
    Makes,
    /// It makes the pictures of what the engine's own filters have smoothed. `next`: they are off from the next start on.
    Filtered { next: bool },
    /// It does not, and why.
    Not(String),
}

/// All that [`State`] comes from.
struct Known {
    asked: bool,
    given_up: bool,
    /// DLSS makes the engine's picture as large as the screen.
    dlss: bool,
    /// The library has it, or why not.
    there: Result<(), String>,
    /// Ray tracing is on.
    rays: bool,
    filters: u8,
    last: Option<Result<(), String>>,
}

impl State {
    fn of(k: Known) -> State {
        if !k.asked {
            return State::Off;
        }
        if !k.dlss {
            return State::Not("DLSS is not the upscaler".into());
        }
        if let Err(why) = k.there {
            return State::Not(why);
        }
        match k.last {
            Some(Err(why)) if k.given_up => State::Not(format!("given up until the next start: {why}")),
            _ if k.given_up => State::Not("given up until the next start".into()),
            // (They go off again with the next frame.)
            Some(Ok(())) if matches!(k.filters, OFF | BACK) => State::Makes,
            Some(Ok(())) => State::Filtered { next: k.filters != STAY },
            // (What it lacks then is missing because of that.)
            _ if !k.rays => State::Not("ray tracing is off".into()),
            Some(Err(why)) => State::Not(why),
            None => State::Waits,
        }
    }
}

/// Whether the library has it, or why not.
pub(super) fn there() -> Result<(), String> {
    if THERE.load(Relaxed) { Ok(()) } else { Err(held(&NOT_THERE).clone().unwrap_or_else(|| "DLSS is not there".into())) }
}

pub(crate) fn state() -> State {
    State::of(Known {
        asked: ASKED.load(Relaxed),
        given_up: GIVEN_UP.load(Relaxed),
        dlss: super::upscaler::is_dlss(),
        there: there(),
        rays: super::hooks::rays(),
        filters: filters::now(),
        last: held(&LAST).clone(),
    })
}

/// The same in words, for the menu.
pub(crate) fn status() -> String {
    let state = state();
    said(&state) + behind(&state, filters::now())
}

/// What the player has to know besides, once the engine's filters were off in this run.
fn behind(state: &State, filters: u8) -> &'static str {
    match state {
        State::Off | State::Not(_) if filters == BACK => ". The game's own filters are back; for its reflections as they were, restart with it off",
        State::Off | State::Not(_) if filters == OFF => ". The game's own filters come back in some seconds",
        _ => "",
    }
}

fn said(state: &State) -> String {
    match state {
        State::Off => "Ray Reconstruction is off".into(),
        State::Waits => "Ray Reconstruction: on, waits for the next picture".into(),
        State::Makes => "Ray Reconstruction: makes the pictures now".into(),
        State::Filtered { next: true } => "Ray Reconstruction: on, complete from the next start: until then the game's own filters run too".into(),
        State::Filtered { next: false } => "Ray Reconstruction: on, but the game's own filters could not be turned off".into(),
        State::Not(why) => format!("No Ray Reconstruction: {why}"),
    }
}

fn held<T>(lock: &'static Mutex<T>) -> MutexGuard<'static, T> {
    lock.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- The camera ---------------------------------------------------------------------------------------------------------------------------

type Matrix = [[f32; 4]; 4];

/// The engine's camera, as its constants of 480 bytes have it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct View {
    /// From the world's axes to the camera's, and back.
    turned: Matrix,
    back: Matrix,
    eye: [f32; 3],
    /// By how much the picture is moved.
    jitter: [f32; 2],
    /// From the camera to the picture, which is not moved here.
    pub(super) projection: Matrix,
}

pub(super) const VIEW: usize = 480;

impl View {
    /// `None`: they are no camera's.
    pub(super) fn of(bytes: &[u8; VIEW]) -> Option<View> {
        let word = |i: usize| f32::from_le_bytes([bytes[4 * i], bytes[4 * i + 1], bytes[4 * i + 2], bytes[4 * i + 3]]);
        let block = |at: usize| -> Matrix { std::array::from_fn(|r| std::array::from_fn(|c| word(at + 4 * r + c))) };
        let (turned, mut projection, back) = (block(0), block(16), block(32));
        let along = |i: usize, j: usize| (0..3).map(|k| turned[i][k] * turned[j][k]).sum::<f32>();
        let axes = (0..3).all(|i| (0..3).all(|j| (along(i, j) - f32::from(u8::from(i == j))).abs() < 1e-3 && (turned[i][j] - back[j][i]).abs() < 1e-4));
        let last = [0.0, 0.0, 0.0, 1.0];
        let still = [&turned, &back].iter().all(|m| (0..3).all(|i| m[i][3] == 0.0) && m[3] == last);
        let offset = [word(48), word(49), word(50)];
        let numbers = offset.iter().chain(projection.iter().flatten()).all(|v| v.is_finite());
        if !(axes && still && numbers && projection[0][0] > 0.0 && projection[1][1] > 0.0 && projection[2][3] == -1.0 && projection[3][3] == 0.0) {
            return None;
        }
        let jitter = [projection[2][0], projection[2][1]];
        (projection[2][0], projection[2][1]) = (0.0, 0.0);
        Some(View { turned, back, eye: offset.map(|v| -v), jitter, projection })
    }

    /// Its axes in the world: right, up, and back from what it looks at.
    pub(super) fn axes(&self) -> [[f32; 3]; 3] {
        std::array::from_fn(|axis| std::array::from_fn(|i| self.turned[i][axis]))
    }

    pub(super) fn eye(&self) -> [f32; 3] {
        self.eye
    }

    /// Its near plane, and half the picture's width and height at a distance of one.
    pub(super) fn reach(&self) -> [f32; 3] {
        [self.projection[3][2], self.projection[0][0].recip(), self.projection[1][1].recip()]
    }

    /// From the world to the camera, with where it is.
    pub(super) fn of_world(&self) -> Matrix {
        let mut m = self.turned;
        for (axis, to) in m[3][..3].iter_mut().enumerate() {
            *to = -(0..3).map(|i| self.eye[i] * self.turned[i][axis]).sum::<f32>();
        }
        m
    }

    /// Whether a picture drawn with it is moved by so many pixels.
    fn moved(&self, jitter: [f32; 2], render: [u32; 2]) -> bool {
        (0..2).all(|a| (self.jitter[a] * render[a] as f32 * [-0.5, 0.5][a] - jitter[a]).abs() < 0.015)
    }
}

// ---- What recorders tell -------------------------------------------------------------------------------------------------------------------

/// The formats the surfaces' targets are seen in. The first has the colours, the second how smooth they are (red) and the way they face (the other
/// three), the third what they mirror head on, in a way
/// of its own (`shaders/guides.hlsl`).
const SURFACES: [u32; 6] = [29, 28, 28, 28, 28, 28];

struct Surfaces {
    frame: u64,
    depth: u32,
    size: [u32; 2],
    textures: [Weak<Tex>; 3],
}

struct Camera {
    frame: u64,
    depth: u32,
    size: [u32; 2],
    /// It is the one the picture is drawn with for sure, and not one of before.
    drawn: bool,
    view: View,
}

struct Mirrored {
    frame: u64,
    depth: u32,
    size: [u32; 2],
    /// How far the rays went, and whose they are.
    textures: [Weak<Tex>; 2],
}

#[derive(Default)]
struct Told {
    surfaces: VecDeque<Surfaces>,
    cameras: VecDeque<Camera>,
    mirrored: VecDeque<Mirrored>,
    glass: Option<glass::Glass>,
    water: Option<water::Water>,
    /// Whose the rays of water are.
    whose_water: Option<(u64, Weak<Tex>)>,
}

static TOLD: Mutex<Told> =
    Mutex::new(Told { surfaces: VecDeque::new(), cameras: VecDeque::new(), mirrored: VecDeque::new(), glass: None, water: None, whose_water: None });

fn keep<T>(all: &mut VecDeque<T>, one: T) {
    if all.len() >= 32 {
        all.pop_front();
    }
    all.push_back(one);
}

fn size(tex: &Tex) -> [u32; 2] {
    [tex.title.width as u32, tex.title.height]
}

/// These are bound, seen in these formats, the colours first and depth behind them.
pub(super) fn targets(formats: &[u32], bound: &[Bound], frame: u64) {
    if formats != SURFACES || bound.len() <= SURFACES.len() {
        return;
    }
    let (all, depth) = (&bound[..SURFACES.len()], &bound[SURFACES.len()].tex);
    if !depth.depth() || all.iter().any(|b| size(&b.tex) != size(depth)) {
        return;
    }
    let one = Surfaces { frame, depth: depth.id, size: size(depth), textures: [0, 1, 2].map(|i| Arc::downgrade(&all[i].tex)) };
    let mut told = held(&TOLD);
    told.surfaces.retain(|s| s.depth != one.depth);
    keep(&mut told.surfaces, one);
}

/// The draw that writes how everything moved: its programs.
const MOVED: [u64; 2] = [0x4adc_feaa_24ae_6450, 0x9ab9_6b7a_002d_6ac8];
/// Dispatches that trace what is mirrored.
const TRACED: [u64; 2] = [0x7168_dd78_1ca7_efb9, 0xfd83_93c7_f4e0_e3da];
/// What reads the traced light: a draw's program before its pixels, those of its pixels, and a dispatch.
const FILTERED: u64 = 0x66d4_8483_2187_660b;
const FILTERED_PIXELS: [u64; 2] = [0xb0b1_3939_3368_8a5a, 0x791a_92af_b55b_daf6];
const FILTERED_GROUPS: u64 = 0x6338_1c32_50b2_87fa;
/// Where depth is among what every program can read.
const DEPTH: (u8, u32) = (0, 94);

impl Recorder {
    /// The last draw or dispatch may be one of those that say something of the camera or of traced light.
    ///
    /// # Safety
    /// As [`Recorder::draw`], right behind it.
    pub(super) unsafe fn tell_of_rays(&mut self, pipe: Pipe) {
        // SAFETY: the caller's.
        unsafe {
            self.rays_begin(pipe);
            self.tell_of_glass(pipe);
            self.tell_of_hits(pipe);
            self.tell_of_water(pipe);
            self.tell_of_the_camera(pipe);
        }
    }

    /// The camera's part of that, and where the traced light is: all that AMD's Ray Regeneration takes ([`super::rayregen`]).
    ///
    /// # Safety
    /// As [`Recorder::draw`], right behind it.
    pub(super) unsafe fn tell_of_the_camera(&mut self, pipe: Pipe) {
        let draw = pipe == Pipe::Graphics;
        let [compute, vertex, pixel] = self.hashes();
        // Where the camera's constants are, and where the rays' two textures are.
        let (camera, rays) = match (compute, vertex, pixel) {
            (Some(c), ..) if TRACED.contains(&c) => ((1, 18), None),
            (Some(FILTERED_GROUPS), ..) => ((1, 11), Some([(1, 2), (1, 4)])),
            (None, Some(v), Some(p)) if [v, p] == MOVED || [p, v] == MOVED => ((1, 1), None),
            (None, Some(FILTERED), Some(p)) if FILTERED_PIXELS.contains(&p) => ((1, 12), Some([(1, 1), (1, 4)])),
            _ => return,
        };
        // SAFETY: the caller's, all the way down.
        unsafe {
            let Some(Says::Constant { address, size: bytes }) = self.says(pipe, camera.0, camera.1) else { return };
            let r = self.shared();
            let mut constants = [0u8; VIEW];
            if (bytes as usize) < VIEW || !r.space.read(r.space.title_address(address), constants.as_mut_ptr(), VIEW as u64) {
                return;
            }
            let Some(view) = View::of(&constants) else { return };
            let frame = r.space.frames();
            let mut seen = |(slot, entry): (u8, u32)| match self.says(pipe, slot, entry) {
                Some(Says::Shader { resource, .. }) => r.textures.get(resource.object),
                _ => None,
            };
            let drawn = draw && rays.is_none();
            let mirrored = rays.map(|rays| rays.map(&mut seen));
            let depth = if drawn { self.bound_depth() } else { seen(DEPTH) };
            let Some(depth) = depth else { return };
            let picture = if draw {
                let viewport: [u32; 6] = get(self.ctx() + super::engine::at::VIEWPORT);
                [viewport[2], viewport[3]].map(|v| f32::from_bits(v).round() as u32)
            } else {
                size(&depth)
            };
            let mut told = held(&TOLD);
            keep(&mut told.cameras, Camera { frame, depth: depth.id, size: picture, drawn, view });
            if let Some([Some(far), Some(whose)]) = mirrored {
                told.mirrored.retain(|m| m.depth != depth.id);
                keep(&mut told.mirrored, Mirrored { frame, depth: depth.id, size: picture, textures: [Arc::downgrade(&far), Arc::downgrade(&whose)] });
            }
        }
    }
}

// ---- What there is for a picture ------------------------------------------------------------------------------------------------------------

/// What was told so many frames ago still counts: lists of a frame are recorded beside each other, and a picture may come before what is told of it.
const FRESH: u64 = 12;
/// So many pictures in a row go without what is mirrored before they go without all of it.
const PATIENCE: u32 = 120;

/// The picture that is to be made.
#[derive(Clone, Copy)]
pub(super) struct Wanted<'a> {
    pub(super) render: [u32; 2],
    pub(super) jitter: [f32; 2],
    pub(super) depth: &'a Arc<Tex>,
    pub(super) vectors: &'a Arc<Tex>,
    /// It is of light, not of colours from 0 to 1; how things moved is as large as it is shown.
    pub(super) hdr: bool,
    pub(super) vectors_at_output: bool,
}

/// What there is for it.
pub(super) struct Found {
    pub(super) view: View,
    surfaces: [Arc<Tex>; 3],
    mirrored: Option<[Arc<Tex>; 2]>,
    /// What stands before the surfaces.
    glass: Option<glass::Pane>,
    water: Option<water::Sea>,
    depth: Arc<Tex>,
    vectors: Arc<Tex>,
    /// The camera is the one that moved this picture as it is, and not one of a frame beside it.
    pub(super) exact: bool,
    /// Where on the card what the mirrored rays hit is (0: nobody knows).
    hits: u64,
    /// The engine's rays are one for each pixel, and their words say what became of each ([`filters::raw`]).
    raw: bool,
}

impl Found {
    /// All that is read of the engine's.
    pub(super) fn textures(&self) -> impl Iterator<Item = &Arc<Tex>> {
        self.surfaces.iter().chain(self.mirrored.iter().flatten()).chain(self.glass.iter().flat_map(glass::Pane::textures)).chain(self.water.iter().flat_map(water::Sea::textures))
    }
}

fn camera(told: &Told, w: &Wanted, now: u64) -> Option<View> {
    let fits = |c: &&Camera| c.depth == w.depth.id && c.size == w.render && now.abs_diff(c.frame) <= FRESH;
    let of = |ok: &dyn Fn(&&Camera) -> bool| told.cameras.iter().rev().filter(fits).find(ok).map(|c| c.view);
    let moved = |c: &&Camera| c.view.moved(w.jitter, w.render);
    // (One of the frame before is a frame off, and is better than a picture made another way in between.)
    of(&|c| c.drawn && moved(c)).or_else(|| of(&moved)).or_else(|| of(&|c| c.drawn)).or_else(|| of(&|_| true))
}

fn mirrored(told: &Told, w: &Wanted, now: u64) -> Option<[Arc<Tex>; 2]> {
    let one = told.mirrored.iter().rev().find(|m| m.depth == w.depth.id && m.size == w.render && now.abs_diff(m.frame) <= FRESH)?;
    let [far, whose] = &one.textures;
    let (far, whose) = (Tex::active(far)?, Tex::active(whose)?);
    // (One for each pixel, or for each four.)
    let half = w.render.map(|s| s.div_ceil(2));
    let fits = size(&far) == size(&whose) && [w.render, half].contains(&size(&far));
    (fits && far.view_format(34, false, 0) == Some(34) && whose.view_format(42, false, 0) == Some(42)).then_some([far, whose])
}

/// What there is for the picture at frame `now`; an error says what is missing.
fn look(told: &Told, w: &Wanted, now: u64, used: bool) -> Result<Found, String> {
    if !w.hdr {
        return Err("the engine's picture is not one of light".into());
    }
    if w.vectors_at_output || size(w.vectors).iter().zip(w.render).any(|(s, r)| *s < r) {
        return Err("what the engine says of movement is of another size".into());
    }
    let surfaces = told.surfaces.iter().find(|s| s.depth == w.depth.id && now.abs_diff(s.frame) <= FRESH).ok_or("the engine's surfaces are not found")?;
    if surfaces.size != w.render {
        return Err(format!("the engine's surfaces are {:?}, the picture is {:?}", surfaces.size, w.render));
    }
    let [a, b, c] = surfaces.textures.each_ref().map(Tex::active);
    let textures = a.zip(b).zip(c).map(|((a, b), c)| [a, b, c]).ok_or("the engine's surfaces are gone")?;
    let view = camera(told, w, now).ok_or("the engine's camera is not found")?;
    static WITHOUT: AtomicU32 = AtomicU32::new(0);
    let mirrored = mirrored(told, w, now);
    if mirrored.is_some() {
        WITHOUT.store(0, Relaxed);
    } else if !used || WITHOUT.fetch_add(1, Relaxed) >= PATIENCE {
        return Err("how far mirrored light went is not found".into());
    }
    // (Neither costs the picture: it is made as if there was none.)
    let glass = if mirrored.is_some() { glass::look(told, w.render, now).unwrap_or_else(|why| lacks("glass", &why)) } else { None };
    let water = if mirrored.is_some() { water::look(told, w.render, now).unwrap_or_else(|why| lacks("water", &why)) } else { None };
    let exact = view.moved(w.jitter, w.render);
    Ok(Found { view, surfaces: textures, mirrored, glass, water, depth: w.depth.clone(), vectors: w.vectors.clone(), exact, hits: 0, raw: false })
}

/// One of the guides beyond the surfaces is not to be had: said once for each.
fn lacks<T>(what: &'static str, why: &str) -> Option<T> {
    static SAID: Mutex<Vec<&str>> = Mutex::new(Vec::new());
    let mut said = held(&SAID);
    if !said.contains(&what) {
        said.push(what);
        tracing::warn!("Ray Reconstruction: goes without the guides of {what}: {why}");
    }
    None
}

/// The first picture that has one of them.
fn has(what: &'static str) {
    static SAID: Mutex<Vec<&str>> = Mutex::new(Vec::new());
    let mut said = held(&SAID);
    if !said.contains(&what) {
        said.push(what);
        tracing::info!("Ray Reconstruction: knows of {what}");
    }
}

static USED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU32 = AtomicU32::new(0);

/// What there is for a picture; `None`: not enough, which the log says.
pub(super) fn find(r: &Renderer, wanted: &Wanted) -> Option<Found> {
    let mut found = look(&held(&TOLD), wanted, r.space.frames(), USED.load(Relaxed) != 0);
    if let Ok(Found { mirrored: Some([_, whose]), hits, .. }) = &mut found {
        *hits = objects::hits(r, whose, wanted.render).unwrap_or(0);
    }
    if let Ok(found) = &mut found {
        found.raw = filters::raw();
    }
    found.inspect_err(|why| without(why)).ok()
}

/// Surfaces and camera alone, for AMD FSR Ray Regeneration.
pub(super) fn find_surfaces_and_camera(r: &Renderer, render: [u32; 2], depth: &Arc<Tex>, jitter: [f32; 2]) -> Option<([Arc<Tex>; 3], View)> {
    let told = held(&TOLD);
    let now = r.space.frames();
    let surfaces = told.surfaces.iter().find(|s| s.depth == depth.id && now.abs_diff(s.frame) <= FRESH)?;
    if surfaces.size != render {
        return None;
    }
    let [a, b, c] = surfaces.textures.each_ref().map(Tex::active);
    let textures = a.zip(b).zip(c).map(|((a, b), c)| [a, b, c])?;
    let fits = |c: &&Camera| c.depth == depth.id && c.size == render && now.abs_diff(c.frame) <= FRESH;
    let of = |ok: &dyn Fn(&&Camera) -> bool| told.cameras.iter().rev().filter(fits).find(ok).map(|c| c.view);
    let moved = |c: &&Camera| c.view.moved(jitter, render);
    let view = of(&|c| c.drawn && moved(c)).or_else(|| of(&moved)).or_else(|| of(&|c| c.drawn)).or_else(|| of(&|_| true))?;
    Some((textures, view))
}

fn without(why: &str) {
    *held(&LAST) = Some(Err(why.to_owned()));
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = held(&SAID);
    if said.len() < 20 && !said.iter().any(|s| s == why) {
        tracing::warn!("Ray Reconstruction: a picture without it: {why}");
        said.push(why.to_owned());
    }
}

/// It made a picture.
pub(super) fn made() {
    *held(&LAST) = Some(Ok(()));
    filters::used();
    FAILED.store(0, Relaxed);
    if USED.fetch_add(1, Relaxed) == 0 {
        tracing::info!("Ray Reconstruction: makes the pictures now");
    }
}

/// It refused one. After thirty in a row it is not asked any more.
pub(super) fn refused(why: &str) {
    without(why);
    if FAILED.fetch_add(1, Relaxed) + 1 >= 30 && !GIVEN_UP.swap(true, Relaxed) {
        tracing::warn!("Ray Reconstruction: given up until the game ends");
    }
}

// ---- The shape it takes ---------------------------------------------------------------------------------------------------------------------

const PROGRAM: &[u8] = include_bytes!("../../shaders/guides.dxil");
const WORDS: usize = 18;

/// Colours; what is mirrored head on; the way surfaces face and how rough they are; how far what they mirror is.
const FORMATS: [DXGI_FORMAT; 4] = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R16_FLOAT];
pub(super) type Guides = [ID3D12Resource; 4];

#[derive(Default)]
struct Made {
    pass: Option<Pass>,
    guides: Option<([u32; 2], Guides)>,
    /// The depth the mirrored rays began at, as large as the guides.
    reflector: Option<ID3D12Resource>,
    /// How what is mirrored moves, as large.
    motion: Option<ID3D12Resource>,
    /// Those that lists on their way may still use.
    left: Vec<(Instant, Vec<ID3D12Resource>)>,
}

// SAFETY: D3D12's objects are free-threaded.
unsafe impl Send for Made {}

static MADE: Mutex<Option<Made>> = Mutex::new(None);

/// What the program is told: the size, which way it looks at a surface without a camera, and the camera.
fn words(render: [u32; 2], view: &View, mirrored: bool, raw: bool) -> [u32; WORDS] {
    let mut w = [0; WORDS];
    w[..4].copy_from_slice(&[render[0], render[1], 0.5f32.to_bits(), 1]);
    for (row, axis) in view.back.iter().take(3).enumerate() {
        w[4 + 4 * row..7 + 4 * row].copy_from_slice(&[axis[0], axis[1], axis[2]].map(f32::to_bits));
    }
    let p = &view.projection;
    (w[7], w[11], w[15]) = (p[0][0].to_bits(), p[1][1].to_bits(), u32::from(mirrored) | u32::from(mirrored && raw) << 1);
    (w[16], w[17]) = (p[3][2].to_bits(), p[2][2].to_bits());
    w
}

/// The picture before the one that is made, for what moved since.
pub(super) struct Before<'a> {
    /// Its camera, if it was right before this one and made the same way.
    pub(super) view: Option<&'a View>,
    /// What DLSS multiplies the engine's movement by to have pixels.
    pub(super) scale: [f32; 2],
}

/// Records what makes the guides of what was found, whose textures are at home. The guides are too, before and after. With them: how what is
/// mirrored moves, if that is to be had.
pub(super) fn guides(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, found: &Found, render: [u32; 2], before: &Before) -> Result<(Guides, Option<ID3D12Resource>), String> {
    let mut all = held(&MADE);
    let all = all.get_or_insert_default();
    all.left.retain(|(since, _)| super::hooks::may_need(*since));
    if all.guides.as_ref().is_some_and(|g| g.0 != render) {
        let old = all.guides.take().into_iter().flat_map(|g| g.1).chain(all.reflector.take()).chain(all.motion.take()).collect();
        all.left.push((Instant::now(), old));
    }
    if all.guides.is_none() {
        let [a, b, c, d] = FORMATS.map(|f| texture(device, render, f));
        all.guides = Some((render, [a?, b?, c?, d?]));
    }
    if all.pass.is_none() {
        all.pass = Some(Pass::new(device, PROGRAM, WORDS as u32, 7, 4)?);
    }
    if found.glass.is_some() && all.reflector.is_none() {
        all.reflector = Some(texture(device, render, glass::DEPTH)?);
    }
    let (Some(pass), Some((_, guides))) = (&mut all.pass, &all.guides) else { return Err("no guides".into()) };
    let seen = |t: &'_ Arc<Tex>, format: u32| t.view_format(format, false, 0).map(|f| DXGI_FORMAT(f as i32)).unwrap_or_else(|| plain(DXGI_FORMAT(t.format as i32)));
    let [colour, facing, head_on] = &found.surfaces;
    let own = |t: &'static str| format!("{t} cannot be read");
    let depth = found.depth.view_format(0, false, 0).ok_or_else(|| own("depth"))?;
    let far = found.mirrored.as_ref();
    let reads = [
        Some((&colour.resource, seen(colour, SURFACES[0]))),
        Some((&facing.resource, seen(facing, SURFACES[1]))),
        Some((&facing.resource, seen(facing, SURFACES[1]))),
        Some((&head_on.resource, seen(head_on, SURFACES[2]))),
        far.map(|f| (&f[0].resource, DXGI_FORMAT_R16G16_FLOAT)),
        far.map(|f| (&f[1].resource, DXGI_FORMAT_R32_UINT)),
        Some((&found.depth.resource, DXGI_FORMAT(depth as i32))),
    ];
    let writes = [0, 1, 2, 3].map(|i| (&guides[i], FORMATS[i]));
    clock::part("guides");
    guides.iter().for_each(|g| turn(list, g, Is::Home, Is::Written));
    pass.run(device, list, &words(render, &found.view, far.is_some(), found.raw), &reads, &writes, render.map(|s| s.div_ceil(8)));
    if let Some(sea) = &found.water {
        guides.iter().for_each(|g| turn(list, g, Is::Written, Is::Written));
        match water::record(device, list, sea, &found.view, (&found.depth.resource, DXGI_FORMAT(depth as i32)), guides, render) {
            Ok(()) => has("water"),
            Err(why) => _ = lacks::<()>("water", &why),
        }
    }
    let mut behind_glass = None;
    if let (Some(pane), Some(reflector)) = (&found.glass, &all.reflector) {
        // (They are read again where glass stands.)
        guides.iter().for_each(|g| turn(list, g, Is::Written, Is::Written));
        turn(list, reflector, Is::Home, Is::Written);
        let depth = (&found.depth.resource, DXGI_FORMAT(depth as i32));
        match glass::record(device, list, pane, &found.view, depth, guides, reflector, render) {
            Ok(()) => {
                has("glass");
                behind_glass = Some(reflector.clone());
            }
            Err(why) => _ = lacks::<()>("glass", &why),
        }
        turn(list, reflector, Is::Written, Is::Home);
    }
    guides.iter().for_each(|g| turn(list, g, Is::Written, Is::Home));
    let guides = guides.clone();
    let motion = if far.is_some() && found.exact { moves(device, list, found, render, before, &guides, behind_glass.as_ref(), all).unwrap_or_else(|why| lacks("how mirrored things move", &why)) } else { None };
    Ok((guides, motion))
}

/// Unpacks the three G-buffer targets into `[diffuse_albedo, specular_albedo, normals_roughness]` in [`Is::Home`] (`COMMON`),
/// for AMD FSR Ray Regeneration.
pub(super) fn unpack_surfaces(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList7,
    surfaces: &[Arc<Tex>; 3],
    depth: &Arc<Tex>,
    view: &View,
    render: [u32; 2],
) -> Result<[ID3D12Resource; 3], String> {
    let mut all = held(&MADE);
    let all = all.get_or_insert_default();
    all.left.retain(|(since, _)| super::hooks::may_need(*since));
    if all.guides.as_ref().is_some_and(|g| g.0 != render) {
        let old = all.guides.take().into_iter().flat_map(|g| g.1).chain(all.reflector.take()).chain(all.motion.take()).collect();
        all.left.push((Instant::now(), old));
    }
    if all.guides.is_none() {
        let [a, b, c, d] = FORMATS.map(|f| texture(device, render, f));
        all.guides = Some((render, [a?, b?, c?, d?]));
    }
    if all.pass.is_none() {
        all.pass = Some(Pass::new(device, PROGRAM, WORDS as u32, 7, 4)?);
    }
    let (Some(pass), Some((_, guides))) = (&mut all.pass, &all.guides) else { return Err("no guides".into()) };
    let seen = |t: &'_ Arc<Tex>, format: u32| t.view_format(format, false, 0).map(|f| DXGI_FORMAT(f as i32)).unwrap_or_else(|| plain(DXGI_FORMAT(t.format as i32)));
    let [colour, facing, head_on] = surfaces;
    let depth_fmt = depth.view_format(0, false, 0).ok_or("depth cannot be read")?;
    let reads = [
        Some((&colour.resource, seen(colour, SURFACES[0]))),
        Some((&facing.resource, seen(facing, SURFACES[1]))),
        Some((&facing.resource, seen(facing, SURFACES[1]))),
        Some((&head_on.resource, seen(head_on, SURFACES[2]))),
        None,
        None,
        Some((&depth.resource, DXGI_FORMAT(depth_fmt as i32))),
    ];
    let writes = [0, 1, 2, 3].map(|i| (&guides[i], FORMATS[i]));
    guides.iter().for_each(|g| turn(list, g, Is::Home, Is::Written));
    [&colour.resource, &facing.resource, &head_on.resource, &depth.resource].iter().for_each(|t| turn(list, t, Is::Home, Is::Read));
    pass.run(device, list, &words(render, view, false, false), &reads, &writes, render.map(|s| s.div_ceil(8)));
    [&colour.resource, &facing.resource, &head_on.resource, &depth.resource].iter().for_each(|t| turn(list, t, Is::Read, Is::Home));
    guides.iter().for_each(|g| turn(list, g, Is::Written, Is::Home));
    Ok([guides[0].clone(), guides[1].clone(), guides[2].clone()])
}

/// Records what makes the picture without values no light has, and the mask of the points whose earlier frames count for little, for raw
/// reflections. `None`: the library gets the engine's picture.
pub(super) fn light(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, color: &Tex, mask: Option<&Tex>, render: [u32; 2]) -> Option<[ID3D12Resource; 2]> {
    let as_it_is = |t: &Tex| t.view_format(0, false, 0).map(|f| plain(DXGI_FORMAT(f as i32)));
    let Some(format) = as_it_is(color) else { return lacks("a clean picture", "the picture cannot be read") };
    let mask = mask.and_then(|m| Some((&m.resource, as_it_is(m)?)));
    match light::record(device, list, (&color.resource, format), mask, render) {
        Ok(made) => {
            has("a clean picture");
            Some(made)
        }
        Err(why) => lacks("a clean picture", &why),
    }
}

/// The last of them, behind the others.
#[allow(clippy::too_many_arguments)]
fn moves(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, found: &Found, render: [u32; 2], before: &Before, guides: &Guides, reflector: Option<&ID3D12Resource>, all: &mut Made) -> Result<Option<ID3D12Resource>, String> {
    if all.motion.is_none() {
        all.motion = Some(texture(device, render, motion::FORMAT)?);
    }
    let Some(to) = all.motion.clone() else { return Ok(None) };
    let as_it_is = |t: &Tex| t.view_format(0, false, 0).map(|f| DXGI_FORMAT(f as i32)).ok_or("a texture cannot be read");
    let depth = (&found.depth.resource, as_it_is(&found.depth)?);
    let reflector = reflector.map_or(depth, |r| (r, glass::DEPTH));
    let from = motion::From { reflector, depth, vectors: (&found.vectors.resource, as_it_is(&found.vectors)?), guides, hits: found.hits };
    turn(list, &to, Is::Home, Is::Written);
    let done = motion::record(device, list, &from, &found.view, before.view, before.scale, &to, render);
    turn(list, &to, Is::Written, Is::Home);
    done?;
    has("how mirrored light moves");
    if found.hits != 0 && before.view.is_some() {
        has("how mirrored things move by themselves");
    }
    Ok(Some(to))
}

#[cfg(test)]
#[path = "rr_tests.rs"]
mod tests;
