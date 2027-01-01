//! From Windows' first call into our library to the engine's own entry point (`docs/PC_SYSTEM.md`, "The start").
//!
//! The game's program starts like any other: Windows maps it and calls its entry point. In the PC version of the file that one is ours
//! ([`crate::system::program`]), so all the parts of the engine that reached for the console are replaced while nothing of it has run, on the thread
//! its own beginning runs on. Then that thread goes on there.
//!
//! The order counts. What aims the engine's instructions elsewhere comes before what copies some of them; the settings before whom they concern;
//! the card before the renderer; and last the system, which fills in what the program asks others for.
use std::path::PathBuf;

use clancy_native_core::Config;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

use crate::system::{self, Game};
use crate::{achievements, advice, engine, impulse, mods, panels, player, render, rows, scale, scene, scripthook, session, settings, title, trainer};

/// Everything of ours is in place when this comes back: with where the thread goes on, at the engine's own entry point. If the game cannot start, the
/// process ends here and says why.
pub fn begin() -> usize {
    // (Before anybody else is given an address.)
    render::space::keep_low();
    clancy_native_core::logging::init();
    tracing::info!("the game's PC version, build {}", option_env!("CLANCY_BUILD_ID").unwrap_or(env!("CARGO_PKG_VERSION")));
    let why = match std::panic::catch_unwind(set_up) {
        Ok(Ok(Some(entry))) => return entry,
        // (It was started to do something for the game, and that is done.)
        Ok(Ok(None)) => system::gone(0),
        Ok(Err(why)) => why,
        // (What it was stands in the panic's own message.)
        Err(_) => "something of ours failed while starting".into(),
    };
    tracing::error!("the game cannot start: {why}");
    // (Without what was to be compiled before play it starts all the same, and is waiting.)
    if render::only_compiles().is_none() {
        tell(&why);
    }
    system::gone(1)
}

/// Says it in a window if nobody can read the log.
fn tell(why: &str) {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: plain calls, with texts that have an end.
    unsafe {
        if GetStdHandle(STD_ERROR_HANDLE).is_null() {
            let (text, name) = (wide(&clancy_native_core::i18n::format("start.cannot", &[&why])), wide("Clancy"));
            MessageBoxW(std::ptr::null_mut(), text.as_ptr(), name.as_ptr(), MB_OK | MB_ICONERROR);
        }
    }
}

/// Where everything is.
struct Folders {
    /// The game's own files.
    game: PathBuf,
    /// Ours beside the program.
    program: PathBuf,
    /// What the player would miss: saves, settings, what else the game keeps.
    data: PathBuf,
    /// The one with the saves of the profile that plays.
    own: PathBuf,
    /// What can be made again.
    cache: Config,
}

impl Folders {
    fn find() -> Result<Folders, String> {
        let config = Config::load().map_err(said)?;
        let program = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_owned())).ok_or("the program does not know where it is")?;
        // The game's folder is the one named, else that of the program.
        let game = config.game_dir.clone().unwrap_or_else(|| program.clone());
        if !game.join(title::PROGRAM).is_file() {
            return Err(format!("the game's files are not in {} (CLANCY_GAME_DIR names their folder)", game.display()));
        }
        let data = config.data_subdir(&format!("{:08X}", title::ID)).map_err(said)?;
        Ok(Folders { game, program, own: data.clone(), data, cache: config })
    }

    /// A folder of the player's, which is there afterwards.
    fn kept(&self, name: &str) -> Result<PathBuf, String> {
        let folder = self.own.join(name);
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        Ok(folder)
    }

    fn made(&self, name: &str) -> Result<PathBuf, String> {
        self.cache.cache_subdir(name).map_err(said)
    }
}

fn said(why: impl Into<Box<dyn std::error::Error>>) -> String {
    let why = why.into();
    let causes = std::iter::successors(Some(&*why), |e| e.source());
    causes.map(ToString::to_string).collect::<Vec<_>>().join(": ")
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|text| !text.trim().is_empty())
}

/// How many bytes of unpacked textures are kept where `free` are left on the disk and `there` are kept already: 20 GB, or a quarter of what the disk
/// would have without them; what is there stays.
fn room_for_textures(free: u64, there: u64) -> u64 {
    const MOST: u64 = 20 << 30;
    (free.saturating_add(there) / 4).clamp(there.min(MOST), MOST)
}

/// The game as the system is told of it.
fn game(at: &Folders) -> Result<Game, String> {
    // The engine has its settings for two consoles, and asks which of them it is on: the larger one's are the usual, `CLANCY_CONSOLE=series-s` asks for
    // the smaller one's, which cost less.
    let small = variable("CLANCY_CONSOLE").is_some_and(|which| which.trim().eq_ignore_ascii_case("series-s"));
    // The add-ons the player has, as they name them.
    let owned = variable("CLANCY_OWNED").or_else(|| variable("CLANCY_XSTORE_LOCAL_DURABLE_IDS")).unwrap_or_default();
    // (Or all of them, or some more, by the menu's row and Clancy's variable.)
    let console = variable("CLANCY_DLC_OWNED").unwrap_or_default();
    let console = match console.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "no" => String::new(),
        "1" | "on" | "true" | "yes" | "all" => system::EVERY_ADD_ON.to_owned(),
        _ => console,
    };
    // Textures are kept as they are once unpacked, up to so many bytes.
    let textures = at.made("dstorage")?;
    let gigabytes = variable("CLANCY_DSTORAGE_CACHE_GB").and_then(|text| text.trim().parse::<u64>().ok());
    let room = gigabytes.map_or_else(|| room_for_textures(system::free_on(&textures), std::fs::metadata(textures.join("data.bin")).map_or(0, |m| m.len())), |n| n.saturating_mul(1 << 30));
    tracing::info!("textures are kept unpacked in {} up to {} MiB", textures.display(), room >> 20);
    Ok(Game {
        id: title::ID,
        folder: at.game.clone(),
        temporary: at.kept("temp")?,
        unpacked: (room > 0).then_some((textures, room)),
        saves: at.kept("saves")?,
        storage: at.kept("storage")?,
        storage_bytes: title::STORAGE_BYTES,
        model: if small { "Xbox Series S" } else { "Xbox Series X" },
        owned: format!("{owned},{console}").split(|c: char| c == ',' || c.is_whitespace()).map(|id| id.trim().to_owned()).filter(|id| !id.is_empty()).collect(),
        copies: at.made("images")?,
        answers: clancy_native_input::imports().into_iter().chain(clancy_native_sound::imports()).collect(),
        messages: |window, message, wparam, lparam| clancy_native_input::window_message(window as isize, message, wparam, lparam),
        stop: clancy_native_input::shut_down,
        says: clancy_native_sound::line,
        stream_budget: variable("CLANCY_STREAM_BUDGET_MB").and_then(|text| text.trim().parse::<u64>().ok()).map(|mb| mb << 20),
    })
}

/// The process before the desktop's other programs, where the launcher asks for it (`CLANCY_PRIORITY=above_normal`).
fn priority() {
    use windows_sys::Win32::System::Threading::{ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass};
    if variable("CLANCY_PRIORITY").is_some_and(|which| which.trim().eq_ignore_ascii_case("above_normal")) {
        // SAFETY: a plain question about this process.
        let done = unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) } != 0;
        tracing::info!("the process has a priority above normal: {done}");
    }
}

/// `nv-profile --mb <MiB>`: the menu's row for the driver's store of programs starts the program so, as administrator.
fn asks_for_room(mut arguments: impl Iterator<Item = String>) -> Option<u32> {
    let asked = arguments.next()? == "nv-profile" && arguments.next()? == "--mb";
    arguments.next().filter(|_| asked)?.parse().ok().filter(|mib| [1024, 2048].contains(mib))
}

/// Where the game begins; nothing: this process is not for playing.
fn set_up() -> Result<Option<usize>, String> {
    if let Some(mib) = asks_for_room(std::env::args().skip(1)) {
        render::keep_room(mib)?;
        tracing::info!("the driver keeps {mib} MiB for this program's programs from the next start on");
        return Ok(None);
    }
    system::after_the_one_before();
    system::process();
    let own = system::program::own().ok_or("this is not the game's PC program (`clancy-native pc-program` makes it)")?;
    let is = own.hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    if is != title::BUILD {
        return Err(format!("the program was made from another build of the game ({is})"));
    }
    if !own.name.is_empty() {
        tracing::info!("this version: {}", own.name);
    }
    let mut at = Folders::find()?;
    tracing::info!("the game's files: {}; the player's: {}; what can be made again: {}", at.game.display(), at.data.display(), at.cache.cache_dir.display());
    let places = render::Places {
        programs: variable("CLANCY_NATIVE_RENDER_PACK").map_or_else(|| at.program.join("render.pack"), PathBuf::from),
        pipelines: at.made("pipelines")?,
    };
    if let Some(threads) = render::only_compiles() {
        system::somebody_waits();
        settings::of_the_card(&at.data.join("settings.ini"));
        render::card()?;
        return render::compile_everything(&places, threads).map(|()| None);
    }
    if !system::alone(&at.data)? {
        tracing::warn!("the game runs already, with what is in {}: it is in front now", at.data.display());
        return Ok(None);
    }
    tracing::info!("the PC: {}", panels::pc());
    at.own = player::begins(&at.data, &at.game);
    render::begins_again(&places);
    render::streamline::remembers_in(&places.pipelines);
    // (Mods know the game by its size and its sections: ours would be another one's to them.)
    if !system::program::shows_the_original(&own.info) {
        tracing::warn!("mods: the program shows its own size or sections, not the original's: mods that look for those do nothing");
    }
    // (Others' changes go into the program as it is, before ours.)
    mods::load_mods();
    mods::truekeys::begin(&at.game);
    let image = clancy_native_loader::own_program(own.info, at.game.join(title::PROGRAM)).map_err(said)?;
    let base = image.base();
    // SAFETY: the program of this build, and nothing of it has run.
    unsafe { clancy_native_input::mods_are_in(base) };
    settings::load(at.data.join("settings.ini"));
    player::playtime::begins(at.data.join("playtime.txt"));
    rows::begins(base, image.info().size_of_image as usize);
    clancy_native_core::i18n::initialize(None);
    panels::load(at.data.join("settings.ini"));
    trainer::rows::load(&at.data.join("settings.ini"));
    crashes(&at, base);
    let game = game(&at)?;
    session::begins(&game, &at.data);
    let host = clancy_native_input::Host { image: image.clone(), game: at.game.clone(), frame: render::frames::now, world_drawn: render::frames::world_drawn, held_out: panels::keeps_input, first_look: achievements::pause::first_look, ask: panels::asked, tell: panels::brief, controls_ready: trainer::controls_ready, hold: trainer::hold_controls };
    // SAFETY: the program of this build, by the hash of the file it was made from; nothing of it has run, and this is its first thread.
    unsafe {
        engine::threads::recording_threads(base);
        render::card()?;
        scale::install(base)?;
        let hooks = clancy_native_game::hooks::hooks(title::BUILD).ok_or("the engine: there is no table for this build")?;
        render::upscaler::install(base, hooks, settings::upscaler_kept())?;
        render::reflex::install(base, hooks);
        clancy_native_sound::install(base, clancy_native_sound::Host::from_env())?;
        engine::install(base)?;
        engine::water_order::install(title::BUILD, base, image.info().size_of_image as usize);
        engine::water_clock::install(base);
        render::watch_scene_bars(base);
        settings::install(base)?;
        render::install(base, &places)?;
        panels::install();
        advice::begins();
        achievements::install(base);
        achievements::pause::install(base);
        // (Only with `CLANCY_SCENE`: a test's.)
        scene::install(base, image.info(), &game.temporary);
        system::install(title::BUILD, base, game)?;
        #[cfg(feature = "bench-remote")]
        crate::bench_remote::begins(base, image.info().size_of_image as usize);
        clancy_native_input::install(base, host)?;
        achievements::tell_of_steps();
        scripthook::install(title::BUILD, base);
        trainer::install(base);
        impulse::install();
        engine::finish(base, image.info());
    }
    let libraries = system::libraries();
    let programs: Vec<_> = std::iter::once((title::PROGRAM, &image)).chain(libraries.iter().map(|(name, library)| (&**name, library))).collect();
    // (Only with `CLANCY_NATIVE_CENSUS`.)
    system::census::install(&programs)?;
    priority();
    mods::script_host(base, image.info().size_of_image);
    tracing::info!("everything is in place; the game begins");
    clancy_native_core::logging::write_behind();
    // SAFETY: all that the program and its libraries ask for is filled in.
    unsafe { image.enter(libraries, || {}) }.map(Some).map_err(said)
}

/// Known faults of the game's own code, which goes on with an answer of its own. Nothing of the game is changed.
fn title_faults(base: usize) {
    if variable("CLANCY_FAULT_GUARD").is_some_and(|on| ["0", "off", "false", "no"].contains(&on.trim())) {
        return tracing::info!("the game's own known faults are left to crash (CLANCY_FAULT_GUARD)");
    }
    let skip = variable("CLANCY_FAULT_GUARD_SKIP").unwrap_or_default();
    let (on, unknown) = clancy_native_loader::enable_title_faults(title::BUILD, base, &skip);
    if !unknown.is_empty() {
        tracing::warn!("CLANCY_FAULT_GUARD_SKIP: no guard has the name {}", unknown.join(", "));
    }
    if !on {
        return tracing::warn!("the game's own known faults are left to crash: another program");
    }
    tracing::info!("the game's own known faults are answered (CLANCY_FAULT_GUARD=0: not)");
    // (The handler only counts.)
    let say = || loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        if let Some(text) = clancy_native_loader::title_fault_notice() {
            tracing::warn!("{text}");
        }
    };
    if let Err(why) = std::thread::Builder::new().name("clancy guards".into()).spawn(say) {
        tracing::warn!("what the guards do is not said: {why}");
    }
}

/// What a crash leaves behind for whoever looks for its cause.
fn crashes(at: &Folders, base: usize) {
    clancy_native_loader::report_crashes();
    clancy_native_loader::dump_stacks_on_schedule();
    clancy_native_loader::log_crashes_to(at.data.join("crashes.log"));
    if variable("CLANCY_PARACHUTE_GUARD").is_some_and(|on| on.trim() == "1") {
        // (A mission in which the engine reads past the end of what a parachute has.)
        let on = clancy_native_loader::enable_parachute_guard(title::BUILD, base);
        tracing::info!("the parachute mission's guard is {}", if on { "on" } else { "not for this program" });
    }
    // (A mission's script that calls on something already gone.)
    let on = clancy_native_loader::answer_gone_objects(base);
    tracing::info!("a script's call on an object that is gone is {}", if on { "answered (CLANCY_SCRIPT_NULL=0: not)" } else { "left to crash" });
    // (A mission's script that lets go of what it never had, a search that finds no model, a number no table has.)
    let on = clancy_native_loader::guard_scripts(base);
    tracing::info!("a script's clean-up and a search without their data are {}", if on { "answered (CLANCY_SCRIPT_NULL=0: not)" } else { "left to crash" });
    // (A draw whose pass has no pipeline.)
    let on = clancy_native_loader::leave_out_empty_draws(base);
    tracing::info!("a draw without a pipeline is {}", if on { "left out (CLANCY_NATIVE_EMPTY_DRAWS=0: not)" } else { "left to crash" });
    // (A frame so long that its jobs find the ones before still at work.)
    if !clancy_native_loader::wait_for_contexts(base) {
        tracing::warn!("jobs that find no context free are left to crash: another program");
    }
    // (A thread that asks for a frame's memory before another has set its pools up: a few starts in a hundred.)
    if !clancy_native_loader::wait_for_pools(base) {
        tracing::warn!("a frame pool asked before it is set up is left to crash: another program");
    }
    title_faults(base);
    // An end the C library brings about (a library's own check that failed, an exception nobody took) passes every handler of crashes by.
    extern "C" fn aborted(_: i32) {
        let mut callers = [std::ptr::null_mut(); 40];
        // SAFETY: room for so many callers.
        let n = unsafe { RtlCaptureStackBackTrace(0, callers.len() as u32, callers.as_mut_ptr(), std::ptr::null_mut()) };
        let callers: Vec<_> = callers[..usize::from(n)].iter().map(|&at| clancy_native_loader::locate(at as usize)).collect();
        clancy_native_loader::log_crash(&format!("the process ends itself (exit code 3), called for by: {}", callers.join(" < ")));
    }
    unsafe extern "C" {
        fn signal(which: i32, handler: extern "C" fn(i32)) -> usize;
    }
    const ABORT: i32 = 22;
    // SAFETY: the C library's own function, with a handler as it wants it.
    unsafe { signal(ABORT, aborted) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_that_is_almost_full_keeps_fewer_textures() {
        const GB: u64 = 1 << 30;
        assert_eq!([room_for_textures(500 * GB, 0), room_for_textures(u64::MAX, 1), room_for_textures(40 * GB, 0)], [20 * GB, 20 * GB, 10 * GB]);
        assert_eq!(room_for_textures(4 * GB, 0), GB);
        assert_eq!(room_for_textures(2 * GB, 18 * GB), 18 * GB, "nothing that is there is thrown away for it");
    }

    #[test]
    fn an_error_is_said_with_its_causes() {
        let inner = std::io::Error::other("the disk is full");
        #[derive(Debug)]
        struct Outer(std::io::Error);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("making the folder")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        assert_eq!(said(Outer(inner)), "making the folder: the disk is full");
        assert_eq!(said("plain"), "plain");
    }
}
