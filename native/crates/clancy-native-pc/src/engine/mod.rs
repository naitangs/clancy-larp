//! What is changed in the engine itself, apart from the functions that reached for the console (those are [`crate::render`]'s, [`crate::system`]'s
//! and the sound's): mistakes of its own that a PC brings out, sizes it has for one screen only, and what the player's settings ask of it.
//!
//! All of it is of one build of the game. Every change compares the bytes it replaces first; one that does not fit stops the start, for then the
//! program is not the one these tables are of.
use std::sync::atomic::AtomicUsize;

use clancy_native_game::hooks::{Function, Hooks};

pub(crate) mod bones;
mod beside;
mod image;
mod patch_pair;
mod joinwake;
mod futex;
mod spins;
mod drawn_beside;
mod hair;
mod title_code;
mod wheel_contacts;
mod hotspots;
mod detail_points;
mod node_lock;
mod spare_jobs;
mod job_share;
pub mod budget;
pub mod car_detail;
mod child_guard;
pub mod crowds;
pub mod cutscene_bars;
pub(crate) mod cutscene_question;
pub mod finer;
mod dead_ends;
mod empty_interior;
mod entry_type;
pub mod effects;
mod fast_sim;
pub mod first_person;
mod instance_list;
pub(crate) mod jobs;
pub mod map_cursor;
mod near_detail;
pub(crate) mod object_room;
pub(crate) mod order;
mod phase_room;
mod split;
mod photo_mode;
mod picture_fixes;
mod pool_empty;
mod queue_put;
pub mod rain;
mod rain_range;
mod ranges;
mod ray_scene;
mod record_guard;
mod record_room;
pub mod full_reflections;
mod reflection_tiles;
mod requests;
mod series_s_pool;
pub mod shapes;
mod shared_shader;
mod slot_pools;
mod small;
mod tables;
pub(crate) mod texture_relief;
mod textures;
pub mod threads;
mod tree_fade;
mod tree_keys;
mod tree_quality;
mod unheld;
mod uploads;
#[cfg(test)]
pub(crate) mod title_exe;
mod vehicle_pool;
pub mod view_angle;
pub mod water_clock;
pub mod water_order;
pub(crate) mod waits;
mod weather;
mod weathers;
pub mod wide_interface;

pub use small::leave_out_levels;

/// Where the engine has its functions and data.
pub fn places() -> Result<&'static Hooks, String> {
    clancy_native_game::hooks::hooks(crate::title::BUILD).ok_or_else(|| "the engine: no table for this build of the game".into())
}

/// What a table must have for this build.
fn known<T>(entry: Option<T>, what: &str) -> Result<T, String> {
    entry.ok_or_else(|| format!("the engine: {what} is not in the table for this build"))
}

/// Puts `ours` before a function of the engine's, which can be called through `original` from then on.
///
/// # Safety
/// `f` is of the program mapped at `base`, of which nothing runs yet, and `ours` has the function's signature.
unsafe fn before(base: usize, f: &Function, ours: usize, original: &AtomicUsize, what: &str) -> Result<(), String> {
    // SAFETY: by contract; the bytes are compared.
    unsafe { clancy_native_loader::detour(base + f.rva, f.entry, f.rip_relative, ours, original) }.map_err(|e| format!("the engine: {what} at +{:#x}: {e}", f.rva))
}

/// Changes some bytes of the engine's code.
///
/// # Safety
/// `rva` is in the program mapped at `base`, and nobody runs that code now.
unsafe fn change(base: usize, rva: usize, old: &[u8], new: &[u8], what: &str) -> Result<(), String> {
    // SAFETY: by contract; the bytes are compared.
    unsafe { clancy_native_loader::patch(base + rva, old, new) }.map_err(|e| format!("the engine: {what} at +{rva:#x}: {e}"))
}

/// The same for what only keeps the engine from an error of its own, and on which nothing else of ours rests. Where a mod has changed the place already
/// (some mend the same errors), its change stays, and the game starts.
///
/// # Safety
/// As [`change`].
unsafe fn mend(base: usize, rva: usize, old: &[u8], new: &[u8], what: &str) -> Result<(), String> {
    // SAFETY: by contract; the bytes are compared.
    match unsafe { clancy_native_loader::patch(base + rva, old, new) } {
        Err(clancy_native_loader::DetourError::OtherCode(_)) => {
            tracing::warn!("the engine: {what}: something, a mod perhaps, has changed the place at +{rva:#x} before us; that stays, ours is left out");
            Ok(())
        }
        done => done.map_err(|e| format!("the engine: {what} at +{rva:#x}: {e}")),
    }
}

/// The calling thread's block of the program's thread-local data (nought: it has none).
pub(crate) fn thread_block() -> usize {
    let array: usize;
    // SAFETY: the thread's own pointer to its array of blocks.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags)) };
    match clancy_native_loader::title_tls_index() {
        // SAFETY: the array has a place for every module with such data.
        Some(slot) if array != 0 => unsafe { ((array + slot as usize * 8) as *const usize).read() },
        _ => 0,
    }
}

/// The stub for [`clancy_native_loader::call_stub`] that goes on into `code`: a jump by the address behind it.
fn jump_to(code: usize) -> [u8; 14] {
    let mut stub = [0xFF, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    stub[6..].copy_from_slice(&code.to_le_bytes());
    stub
}

/// Whether `name` leaves what it switches on: all but `0`, `off`, `false` and `no` do.
pub(crate) fn stays_on(name: &str) -> bool {
    !std::env::var(name).is_ok_and(|v| ["0", "off", "false", "no"].iter().any(|no| v.trim().eq_ignore_ascii_case(no)))
}

/// What has to come last of all, because others compare the places it changes: right before the program runs.
///
/// # Safety
/// As [`install`], and nothing else is put in after it.
pub unsafe fn finish(base: usize, info: &clancy_native_pe::ImageInfo) {
    // Check scheduler signatures before spins::install replaces QueuePop at +0x70.
    hotspots::install_priority_scan(base, info);
    spins::install(base);
    hotspots::install(base, info);
}

/// Puts all of them in place.
///
/// # Safety
/// The program of this build ([`crate::title::BUILD`]) is mapped at `base` and nothing of it runs yet; the settings are loaded.
pub unsafe fn install(base: usize) -> Result<(), String> {
    let hooks = places()?;
    // SAFETY: by contract.
    unsafe {
        threads::activate(base)?;
        ray_scene::install(base);
        ranges::install(base, hooks)?;
        tables::install(base, hooks)?;
        bones::install(base)?;
        textures::install(base)?;
        small::install(base, hooks)?;
        // (It compares the places the next one changes.)
        joinwake::install(crate::title::BUILD, base);
        jobs::install(base)?;
        job_share::install(base);
        waits::install(base)?;
        // (The lighting in parts comes with an order of its own.)
        if !split::active() {
            order::install(base, hooks)?;
        }
        effects::install(base)?;
        first_person::install(base, hooks)?;
        view_angle::install(base)?;
        crowds::install(base, hooks)?;
        car_detail::install(base, hooks)?;
        rain_range::install(base, hooks)?;
        reflection_tiles::install(base, hooks)?;
        full_reflections::install(base);
        weathers::install(base)?;
        requests::install(base)?;
        uploads::install(base)?;
        object_room::install(base)?;
        shared_shader::install(base)?;
    }
    cutscene_bars::install(base);
    // SAFETY: by contract.
    unsafe { cutscene_question::install(base) };
    // SAFETY: by contract.
    unsafe { finer::install(base) };
    // (Ends of the game players met, kept from happening.)
    record_guard::install(crate::title::BUILD, base);
    record_room::install(crate::title::BUILD, base);
    entry_type::install(crate::title::BUILD, base);
    empty_interior::install(crate::title::BUILD, base);
    hair::install(base, 0x0B06_D000);
    // SAFETY: by contract.
    unsafe { child_guard::install(crate::title::BUILD, base) };
    // SAFETY: by contract.
    unsafe { tree_quality::install(crate::title::BUILD, base) }?;
    // SAFETY: image mapped at `base` and idle.
    unsafe { tree_fade::install(crate::title::BUILD, base) };
    instance_list::install(crate::title::BUILD, base);
    // SAFETY: all engine sites are still idle. Abort startup on a partial installation.
    unsafe { fast_sim::install(base)? };
    // (The first only if it is asked for; the rain unless it is turned off.)
    weather::install(base);
    rain::install(base, weather::installed());
    // (Places where the game ends, never comes back, or waits with its processor held; each has its switch.)
    // SAFETY: image mapped at `base` and idle.
    unsafe { series_s_pool::install(crate::title::BUILD, base) };
    dead_ends::install(crate::title::BUILD, base);
    // SAFETY: image mapped at `base` and idle.
    unsafe { unheld::install(base, hooks) };
    pool_empty::install(crate::title::BUILD, base);
    slot_pools::install(crate::title::BUILD, base);
    vehicle_pool::install(crate::title::BUILD, base);
    wheel_contacts::install(crate::title::BUILD, base);
    queue_put::install(crate::title::BUILD, base);
    phase_room::install(crate::title::BUILD, base);
    node_lock::install(crate::title::BUILD, base);
    detail_points::install(crate::title::BUILD, base);
    spare_jobs::install(crate::title::BUILD, base);
    // (Mistakes of the game's own in its picture; each has its switch.)
    picture_fixes::install(crate::title::BUILD, base);
    near_detail::install(crate::title::BUILD, base);
    drawn_beside::install(crate::title::BUILD, base);
    // SAFETY: image mapped at `base` and idle.
    unsafe { photo_mode::install(crate::title::BUILD, base) };
    tracing::info!("the engine: every change is in place");
    Ok(())
}
