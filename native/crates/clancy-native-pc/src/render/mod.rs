//! The renderer: what draws the game's frame (`docs/PC_RENDER.md`).
//!
//! The engine's own graphics functions are replaced as a whole: what they would have written as console commands is read from the
//! engine's state and recorded into D3D12 command lists of ours. No console command, table or descriptor is made or read on the way.
//!
//! * [`desc`]: a pipeline as the engine describes it (programs by hash, fixed-function state).
//! * [`plan`]: what a pipeline of ours wants set before a draw or dispatch, in root parameter order.
//! * [`pack`]: the finished PC programs and their binding data ([`bindings`]). [`rootsig`]: a pipeline's root signature and its plan, made
//!   of that data. [`pipelines`]: all of it for a description, and the pipeline state from a thread of its own ([`values`] and [`joined`]: which
//!   programs fit each other; [`formats`]: the engine's formats as the card has them). [`programs`]: the engine's pipeline objects.
//! * [`card`]: which card, and its device. [`space`]: the title's memory on the card, [`buffers`]: what the engine puts into it. [`textures`], [`targets`], [`views`]: what is
//!   drawn into and read from. [`files`]: the textures of the game's files. [`rays`]: the structures rays are traced through.
//! * [`device`]: what the engine takes for the console's device; [`objects`], [`resources`], [`samplers`]: what that gives it; [`sizes`], [`pace`],
//!   [`met`]: what it answers and hears.
//! * [`engine`]: what is read of the engine's state. [`recorder`]: draws, dispatches, clears, copies and queries, made of it; [`layouts`]: the
//!   barriers between them. [`submit`]: the lists on the card's queues. [`present`]: the end of a frame. [`screen`]: the window.
//! * [`neural`]: NVIDIA's neural rendering on the finished picture, under the interface.
//! * [`dlss`]: NVIDIA's upscaler in the place of the engine's. [`generate`], [`dlssg`]: pictures between the engine's frames.
//! * [`hooks`]: the engine's functions that all this takes the place of, [`on256`]: numbers changed in others; [`start`]: how it gets there. [`sheet`]: what is in our textures,
//!   [`listing`]: what was drawn, [`figures`]: what the player's panel shows of it, [`crash`]: what the card was at when it stopped, [`driver`]: what the driver does about pipelines,
//!   [`broken`]: those its compiler crashes on.
mod ahead;
mod alike;
mod apart;
pub mod bindings;
pub(crate) mod behind;
pub(crate) mod beside;
mod broken;
pub(crate) mod buffers;
mod by_depth;
mod cached;
mod carry;
pub(crate) mod canvas;
mod card;
mod clean;
pub(crate) mod clock;
pub(crate) mod compiled;
mod crash;
pub(crate) mod crawl;
pub(crate) use crash::after_loss as watch_the_card;
pub(crate) mod cvv;
mod driver;
mod driver_profile;
mod driver_room;
mod drivers_own;
pub(crate) mod created;
pub mod desc;
pub(crate) mod dlss;
pub(crate) mod neural;
mod neural_direct;
mod asleep;
mod dlssg;
mod many;
pub(crate) mod mfg;
mod nvidia_files;
mod device;
pub mod formats;
pub mod joined;
pub mod pack;
pub mod pipelines;
pub mod plan;
pub(crate) mod pool;
pub mod rootsig;
pub(crate) mod rayregen;
pub(crate) mod rr;
pub mod values;
pub(crate) mod decode;
mod ends;
mod even;
pub(crate) mod engine;
mod fast;
mod field;
pub(crate) mod figures;
pub(crate) mod filters;
mod filling;
mod finished;
pub mod generate;
mod given_back;
mod hair;
pub(crate) mod files;
pub(crate) mod host_cache;
mod files_card;
mod files_heat;
mod files_tiles;
pub mod frames;
pub(crate) mod fsr;
pub(crate) mod handles;
pub(crate) mod hdr;
mod hooks;
pub(crate) mod kept;
pub(crate) mod labels;
pub(crate) mod laid;
mod lead;
mod lend;
pub(crate) mod light;
mod layouts;
pub(crate) mod libraries;
pub(crate) mod limit;
pub(crate) mod mapper;
mod meanwhile;
mod itself;
mod met;
mod mirror;
mod filled;
mod objects;
mod on256;
pub(crate) mod idle;
mod pace;
mod passes;
pub mod pictures;
mod present;
mod listing;
mod looks;
mod screen;
pub(crate) mod sharpen;
mod sheet;
pub(crate) mod places;
mod prepare;
pub(crate) mod refresh;
mod by_clock;
mod probe;
pub(crate) mod programs;
pub(crate) mod promise;
pub(crate) mod rays;
pub(crate) mod read_back;
pub(crate) mod recorder;
mod rectangles;
pub(crate) mod antilag;
pub(crate) mod reflex;
pub(crate) mod records;
pub(crate) mod renewed;
pub(crate) mod resources;
pub(crate) mod rest;
mod rows_asked;
mod runaway;
mod sampler_places;
pub(crate) mod samplers;
mod sizes;
pub(crate) mod slow;
pub(crate) mod smooth;
pub(crate) mod sparkles;
pub(crate) mod space;
mod stale;
mod start;
mod stock;
mod stood;
mod strangers;
pub(crate) mod strayed;
pub(crate) mod streamline;
mod stretch;
pub(crate) mod submit;
pub(crate) mod targets;
pub(crate) mod textures;
pub mod upscaler;
mod tokens;
mod trial;
mod usual;
mod tick;
mod turns;
pub(crate) mod views;
pub(crate) mod vrs;
mod written;
pub(crate) mod warp;
pub(crate) mod xess;
mod work;
#[cfg(test)]
pub(crate) mod testgpu;
#[cfg(test)]
mod barriers_cost;
#[cfg(test)]
mod indirect_cost;

pub(crate) use files::Landing;
pub use prepare::{compile_everything, compile_for, only_compiles};
pub use start::{Places, install};

/// Makes the device this renderer draws with. An error says what the PC's cards lack. Call once, before anything else asks for a device.
pub fn card() -> Result<(), String> {
    card::make().map_err(|e| format!("PC renderer: {e}"))
}

/// The player's card: so many-th of [`cards`], from 1 (none: Windows' choice). Before [`card`].
pub(crate) fn choose_card(which: Option<usize>) {
    card::choose(which);
}

pub(crate) use canvas::{meant_for, stretches};
pub(crate) use prepare::{ANEW, begins_again, set_threads as set_compile_threads};

/// How far the engine's bars above and below its scenes are in is known from here on.
///
/// # Safety
/// The program of this build is mapped at `base`, for good.
pub unsafe fn watch_scene_bars(base: usize) {
    // SAFETY: the caller's.
    unsafe { canvas::install(base) }
}

/// The names of the PC's graphics cards, in the order the setting `adapter` counts them: `#1` is the first.
pub fn cards() -> Vec<String> {
    card::names()
}

/// Wants pictures of everything this renderer draws into, at the end of the next frame: files whose names begin with `path`.
pub fn contact_sheet(path: &std::path::Path) {
    sheet::ask(path);
}

/// How many of the engine's pipelines are asked for and not made yet.
pub fn pipelines_waiting() -> u64 {
    hooks::pipelines_waiting()
}

/// Whether pipelines nobody wants any more stay ([`pipelines::all_stay`]).
pub(crate) fn pipelines_stay(on: bool) {
    pipelines::all_stay(on);
}

/// Whether pipelines are being made, or the driver's own threads work on some.
pub(crate) fn compiles() -> bool {
    /// Milliseconds in a second that are nothing (`driver::quiet` has the same measure).
    const NOTHING: f64 = 20.0;
    pipelines_waiting() > 0 || driver::lately() > NOTHING
}

/// How many bytes of the card's memory are in pictures that the engine gave up and that are not gone yet.
pub(crate) fn pictures_given_up() -> u64 {
    hooks::pictures_given_up()
}

pub(crate) use pipelines::being_set;

/// How far the card has come with what it was given, for a game that stands still.
pub(crate) fn how_far() -> String {
    hooks::how_far().unwrap_or_else(|| "the card has been given nothing".into())
}

/// How many bytes of memory the card has (0: there is no card yet).
pub(crate) fn card_memory() -> u64 {
    card::get().map_or(0, |card| card.memory)
}

/// The same before the renderer has its card: of the one it will take.
pub(crate) fn card_memory_to_be() -> u64 {
    card::memory_of_the_first()
}

/// The card runs programs that trace rays (`true` while none is chosen).
pub(crate) fn card_traces() -> bool {
    card::traces()
}

/// Rays find something in this run ([`light::rays`]; the settings and the card are there).
pub(crate) fn rays() -> bool {
    light::rays()
}

/// The graphics cards of this PC by name, the fastest first.
pub(crate) fn card_names() -> Vec<String> {
    card::names()
}

/// What the game has of the card's memory, and what it may have.
pub(crate) fn card_memory_used() -> Option<[u64; 2]> {
    card::memory_used()
}

/// What the game can still put on the card before that is near its limit; below nought: what is over. Textures that only stay for later make room.
/// Then the same with some of those left where they are ([`KEPT_ROOM`]), and whether the PC has memory to spare besides.
pub(crate) fn card_memory_left() -> Option<([i64; 2], bool)> {
    let memory = card::memory_used()?;
    let later = handles::files().map_or(0, |files| files.kept_for_later());
    Some((left_beside(memory, later), limit::ordinary_has(0)))
}

/// Of the textures that stay for later, what others do not get. With the last of them given away the card went over its limit, all had to give some
/// back, got it again, and with nothing kept every texture that came back was read and unpacked anew.
const KEPT_ROOM: u64 = 512 << 20;

#[test]
fn some_of_the_textures_kept_for_later_stay_theirs() {
    const MIB: u64 = 1 << 20;
    let room = 7168 * MIB;
    let [all, beside] = left_beside([6000 * MIB, room], 900 * MIB);
    assert_eq!(all - beside, KEPT_ROOM as i64);
    let [all, beside] = left_beside([6000 * MIB, room], 100 * MIB);
    assert_eq!(all - beside, 100 << 20, "no more than there are");
    let [all, beside] = left_beside([6000 * MIB, room], 0);
    assert_eq!(all, beside);
}

fn left_beside([used, room]: [u64; 2], later: u64) -> [i64; 2] {
    let used = used.saturating_sub(later);
    [limit::left([used, room]), limit::left([used + later.min(KEPT_ROOM), room])]
}

/// The number Windows has for the card, its upper half first.
pub(crate) fn card_number() -> Option<[u32; 2]> {
    // SAFETY: a plain question.
    card::get().map(|card| unsafe { card.device.GetAdapterLuid() }).map(|n| [n.HighPart as u32, n.LowPart])
}

/// The bytes of the card's memory this program itself has.
pub(crate) fn card_memory_ours() -> u64 {
    card::memory_used().map_or(0, |[used, _]| used)
}

/// The card's name.
pub(crate) fn card_name() -> Option<String> {
    figures::card_name()
}

/// NVIDIA's driver keeps so many MiB for this program's programs, from the next start on.
pub(crate) fn keep_room(mib: u32) -> Result<(), String> {
    driver_profile::keep_room(mib)
}

pub(crate) use crate::engine::stays_on;

/// Whether rays find anything in this run: what the player chose and the card can do, settled when it is asked first.
pub(crate) fn finds_with_rays() -> bool {
    light::rays()
}

/// How busy the card is, in percent, by its driver's word and by the time of our own lists ([`work`]).
pub(crate) fn card_busy() -> Option<f32> {
    work::busier(driver_profile::busy(), work::share())
}

/// Where so many bytes of the game's files go that somebody wants at this address.
pub(crate) fn landing(at: usize, bytes: usize) -> Landing {
    handles::files().map_or(Landing::There, |files| files.landing(at, bytes))
}

/// They are there, or (`ok`) will not come.
pub(crate) fn landed(landing: Landing, bytes: usize, ok: bool) {
    if let (Landing::Texture(buffer, from), Some(files)) = (landing, handles::files()) {
        files.bytes_landed(&buffer, from, bytes, ok);
    }
}

/// Streamed memory goes back to its pool, and others get it: nothing of it may be seen any more.
pub(crate) fn memory_goes(address: usize, bytes: usize) {
    hooks::streamed_out(address, bytes);
}

/// Whether formats' families come from a table and the materials' constants are marked by whole words (`CLANCY_NATIVE_RENDER_SHORTCUTS=0`: looked for in a
/// list, and marked one by one). Both ways say the same.
fn shortcuts() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::engine::stays_on("CLANCY_NATIVE_RENDER_SHORTCUTS"))
}
