//! Puts the renderer together and in the engine's place (`docs/PC_RENDER.md`, "Switches").
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;

use super::ahead::{Drawn, Wanted};
use super::beside;
use super::broken::Broken;
use super::card;
use super::compiled::{self, Compiled};
use super::created;
use super::desc::Pipeline;
use super::device::{self, Device, Parts};
use super::driver;
use super::engine::Engine;
use super::files::Files;
use super::frames;
use super::handles;
use super::hooks;
use super::met::Met;
use super::objects::Objects;
use super::pace::Pace;
use super::pack::Pack;
use super::pipelines::{Pipelines, kept_here};
use super::prepare;
use super::programs::Programs;
use super::recorder::Renderer;
use super::sampler_places;
use super::screen::{Asked, Screen};
use super::space::Space;
use super::submit::Submission;
use super::textures::Textures;
use super::views::{Views, Writer};
use crate::panels::building;
use crate::system::window;

/// The buffer of the tables' words: one for every persistent view, twice, and what draws of [`super::space`]'s frames in flight need besides.
const TABLES: u64 = 64 << 20;
/// Threads that make pipelines: all the processor has but two, and no fewer than eight. (What nobody waits for yet is made at a low rank.)
fn pipeline_threads() -> usize {
    std::thread::available_parallelism().map_or(8, |n| n.get().saturating_sub(2)).max(8)
}
/// Threads that lay out textures which came whole with their resource.
const LOAD_THREADS: usize = 2;
/// How long a draw waits for its pipeline before it is left out.
const WAIT: Duration = Duration::from_secs(5);
/// A turn of the pipelines ([`Pipelines::turn`]).
const TURN: Duration = Duration::from_secs(1);

/// Where this renderer finds its things.
#[derive(Clone)]
pub struct Places {
    /// The pack with the PC programs ([`super::pack`]). Beside it, with the ending `pipelines`, lies the list of the engine's pipelines.
    pub programs: PathBuf,
    /// The folder for what is kept of pipelines from run to run.
    pub pipelines: PathBuf,
}

impl Places {
    /// The pack beside the other with what mods bring ([`Pack::with_more`]).
    pub(super) fn more(&self) -> PathBuf {
        self.programs.with_file_name("render.more.pack")
    }
}

/// The folder for what is kept of pipelines (`CLANCY_NATIVE_RENDER_KEEP=0`: nothing is).
pub(super) fn folder(places: &Places) -> Option<PathBuf> {
    let kept = !std::env::var("CLANCY_NATIVE_RENDER_KEEP").is_ok_and(|v| v.trim() == "0");
    kept.then(|| places.pipelines.join("pc"))
}

/// The lists of the engine's pipelines: what it was seen to create anywhere, a file beside the pack; what else it created on this PC ([`met`]), also
/// with the renderer before this one. (A few are created only where the game needs them, so no single run knows them all.)
pub(super) fn known(places: &Places) -> Vec<PathBuf> {
    vec![places.programs.with_extension("pipelines"), prepare::own_list(places), places.pipelines.join("created-pipelines.bin")]
}

/// What the driver made of pipelines in earlier runs, and what those drew with. Without a folder, or if somebody else is at its files, the renderer
/// does without: all is compiled at its first use.
pub(super) fn kept(device: &ID3D12Device, queue: &ID3D12CommandQueue, folder: Option<&Path>) -> (Option<Compiled>, Option<Drawn>, Vec<Wanted>) {
    let Some(folder) = folder else { return (None, None, Vec::new()) };
    let say = |why: String| tracing::warn!(why, "PC renderer: pipelines are not kept");
    let compiled = compiled::card(device).and_then(|head| Compiled::open(folder, head));
    let compiled = compiled.and_then(|all| sampler_places::hold(device, queue, folder).map(|()| all)).map_err(say).ok();
    if compiled.is_some() {
        let own = driver::with_its_own(device);
        tracing::info!("PC renderer: compiled pipelines are kept in {}; what Windows and the driver keep of them {own}", folder.display());
    }
    match Drawn::open(folder) {
        Ok((drawn, before)) => (compiled, Some(drawn), before),
        Err(why) => {
            say(why);
            (compiled, None, Vec::new())
        }
    }
}

/// The pipelines this driver's compiler crashes on, as far as that is known. The log names them.
pub(super) fn broken(device: &ID3D12Device, folder: Option<&Path>) -> Option<Broken> {
    let broken = Broken::open(folder?, &compiled::card(device).ok()?);
    broken.say();
    Some(broken)
}

/// Whether targets and depth rest in the graphics queue's own layout ([`Textures::on_one_queue`]): with AMD's cards, which gain by it (no other maker's
/// is known to), or as `CLANCY_PC_RENDER_NEAR` has it; never with a second queue.
fn rest_near(one_queue: bool, amds: bool, asked: Option<&str>) -> bool {
    one_queue
        && match asked.map(str::trim) {
            Some("0") => false,
            Some("1") => true,
            _ => amds,
        }
}

/// The driver would fill the PC over one pipeline: the game begins again without it. (If it could not be put on the list, that would happen again and
/// again: then the game only ends.)
fn without_it(is_listed: bool) {
    if is_listed { crate::system::again(Vec::new(), Vec::new()) } else { crate::system::end("a pipeline the driver finds no end with, which could not be put on the list") }
}

/// Replaces the engine's graphics functions. On an error the title must not be started: it would draw with half of each.
///
/// # Safety
/// `base` is where the build all of this is for is mapped, for good, and none of its code has run. Behind [`super::card`].
pub unsafe fn install(base: usize, places: &Places) -> Result<(), String> {
    let card::Card { device, graphics, .. } = card::get().ok_or("PC renderer: there is no device")?;
    let device = device.clone();
    let folder = folder(places);
    if let Some(folder) = &folder {
        beside::forgets(folder);
    }
    let to_do = if prepare::first() {
        prepare::before_play(&device, places);
        None
    } else {
        beside::asked(&device, places)
    };
    let (compiled, drawn, before) = kept(&device, graphics, folder.as_deref());
    super::rr::made::if_wanted(&places.programs.with_file_name("render.raw.pack"));
    let pack = Arc::new(Pack::open(&places.programs)?.with_others(std::env::var_os("CLANCY_NATIVE_RENDER_SWAP").map(Into::into)).with_raw(&places.programs.with_file_name("render.raw.pack")).with_more(&places.more()));
    super::rr::raw_is_there(pack.any_raw());
    let most = std::env::var("CLANCY_NATIVE_RENDER_PIPELINES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or_else(kept_here);
    let pipelines = Pipelines::with(&device, pack.clone(), pipeline_threads(), compiled)?.at_most(most).without(broken(&device, folder.as_deref())).guarded(without_it);
    let space = Arc::new(Space::new(&device)?);
    let near = rest_near(crate::engine::threads::one_queue(), card::radeon().is_some(), std::env::var("CLANCY_PC_RENDER_NEAR").ok().as_deref());
    tracing::info!("PC renderer: targets and depth rest in {}", if near { "the graphics queue's own layout" } else { "COMMON" });
    let textures = Arc::new(Textures::new(&device)?.on_one_queue(near));
    let tables = Arc::new(space.near(TABLES)?);
    let files = Files::new(&device)?;
    let views = Views::new(&device, space.clone(), textures.clone(), tables, files.clone())?;
    // A draw waits for its pipeline. What is left out may never come again: the engine fills tables its lighting divides by once, while it
    // starts, and draws into atlases when something appears.
    let wait = if std::env::var("CLANCY_NATIVE_RENDER_WAIT").is_ok_and(|v| v.trim() == "0") { Duration::ZERO } else { WAIT };
    let programs = Programs::new(pipelines, Box::new(device::described), wait).noted_in(drawn).with_raw_of(pack.clone());
    super::clock::start(&device);
    crate::panels::card_in_the_log();
    {
        let (space, views, all) = (space.clone(), views.clone(), space.clone());
        super::crash::ask(Box::new(move |va| space.what_is(va).or_else(|| views.beside(va))), Box::new(move || all.whereabouts()));
    }
    // (One of its own, which nobody else holds: what the driver keeps for a queue goes with it, when another takes its place. Streamline's stays.)
    let own = if super::streamline::has_queue() {
        graphics.clone()
    } else {
        // SAFETY: a plain creation.
        unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }) }.map_err(crate::d3d::err("the queue for graphics"))?
    };
    super::probe::crowds(&device);
    let lists = Arc::new(Submission::new(&device, own, space.mapper().clone())?);
    let screen = Arc::new(Screen::new(&device, lists.queue(0), textures.clone(), Box::new(Asked), |_| window::handle(), crate::panels::over)?.of(lists.clone()));
    // SAFETY: the caller's.
    let engine = unsafe { Engine::at(base) };
    let met = Arc::new(Met::new(pack.clone()));
    let made: &'static Device = Box::leak(Device::new(Parts {
        objects: Objects::new(lists.clone(), screen.clone(), base),
        writer: Writer::new(views.clone(), engine.views),
        files: files.clone(),
        hears: views.clone(),
        met: met.clone(),
        // SAFETY: as above.
        memory: unsafe { crate::system::allocator(base) },
        pace: Pace::new(frames::most, frames::begins),
    }));
    super::libraries::device_is(made.address());
    let r = Arc::new(Renderer::new(&device, engine, space, textures, views.clone(), programs, lists.clone())?);
    let thread = |name: String, f: Box<dyn FnOnce() + Send>| {
        std::thread::Builder::new().name(name).spawn(f).map(drop).map_err(|e| format!("PC renderer: a thread: {e}"))
    };
    {
        let f = files.clone();
        thread("pc-files".into(), Box::new(move || f.work()))?;
    }
    for i in 0..LOAD_THREADS {
        let f = files.clone();
        thread(format!("pc-loads-{i}"), Box::new(move || f.work_loads()))?;
    }
    // (The functions in place of its streaming name textures by handles, and write views of them without the device.)
    if !handles::answer(files, Writer::new(views, r.engine.views)) {
        return Err("PC renderer: it is there already".into());
    }
    if let Some(folder) = folder {
        let (known, r, soon) = (known(places), r.clone(), super::stays_on("CLANCY_NATIVE_PIPELINES_SOON"));
        let make = move |of: &Pipeline| if soon { r.programs.soon(of) };
        thread("pc-met".into(), Box::new(move || met.work(&folder, &known, &make)))?;
    }
    {
        let l = lists.clone();
        thread("pc-landed".into(), Box::new(move || l.work()))?;
        let l = lists.clone();
        thread("pc-lists".into(), Box::new(move || l.make_ready()))?;
    }
    {
        let (r, mapper) = (r.clone(), r.space.mapper().clone());
        thread("pc-memory".into(), Box::new(move || r.space.work()))?;
        let copies = mapper.clone();
        thread("pc-mapping".into(), Box::new(move || mapper.work()))?;
        thread("pc-copies".into(), Box::new(move || copies.work_copies()))?;
    }
    {
        let (r, lists) = (r.clone(), lists.clone());
        let mut tell = std::env::var("CLANCY_NATIVE_RENDER_LEARN").is_ok_and(|v| v.trim() == "0").then(|| device.clone());
        let turns = move || {
            let mut driver_last = None;
            for turn in 0u64.. {
                std::thread::sleep(TURN);
                if turn.is_multiple_of(5) {
                    driver::look(&mut driver_last);
                }
                if let Some(Err(why)) = tell.as_ref().map(driver::learnt_nothing) {
                    tracing::warn!(why, "PC renderer: the driver goes on learning");
                    tell = None;
                }
                // SAFETY: a draw has a pipeline in its list, or is through with it, within microseconds; or the title stands still for good.
                unsafe { r.programs.turn(&|when| lists.through(when)) };
            }
        };
        thread("pc-pipelines".into(), Box::new(turns))?;
    }
    {
        let r = r.clone();
        let build = blake3::Hash::from_hex(crate::title::BUILD).ok();
        // SAFETY: the engine's own time of its last frame, eight bytes at an address of eight's multiple, there as long as the program is. It is only
        // ever stored to and compared.
        let beats = build.and_then(|build| clancy_native_loader::watchdog_heartbeat(base, &build)).map(|at| unsafe { &*(at as *const AtomicU64) });
        let turns = move || {
            let mut since = None;
            building::turns(&mut || {
                since = beats.and_then(|beats| alive(beats, r.programs.waiting(), since));
                r.programs.waits()
            })
        };
        thread("pc-alive".into(), Box::new(turns))?;
    }
    {
        let warmed = prewarm_before_play(&r.programs, &before);
        let (r, own, lists, places) = (r.clone(), prepare::own_list(places), known(places), places.clone());
        let ahead = move || {
            r.programs.ahead(&before[warmed..]);
            let began = Instant::now();
            let others = r.programs.usual(&lists, &before);
            let usual = others.len();
            let took = began.elapsed().as_secs_f64() * 1000.0;
            tracing::info!("PC renderer: made ahead: of {} pipelines this PC drew with, and {usual} more that runs usually draw with ({took:.0} ms)", before.len());
            match driver::wake(&device) {
                Ok(took) => tracing::info!("PC renderer: the driver's compiler is awake after {:.0} ms", took.as_secs_f64() * 1000.0),
                Err(why) => tracing::warn!(why, "PC renderer: the driver's compiler was not woken"),
            }
            // (First what the player waits for with the keys held, and sees counted: it has this PC's own list, too.)
            if let Some(ready) = to_do {
                beside::work(&device, &r.programs.pipelines, &pack, &places, before, &ready);
            }
            let new = r.programs.keep(&own);
            if new > 0 {
                tracing::info!("PC renderer: {new} pipelines the last runs met are compiled and kept");
            }
        };
        thread("pc-ahead".into(), Box::new(ahead))?;
    }
    super::looks::start().map_err(|e| format!("PC renderer: a thread: {e}"))?;
    // SAFETY: as above, and no code of the title runs yet.
    unsafe { hooks::install(base, r, lists, screen, made) }.map_err(|e| format!("PC renderer: {e}"))?;
    tracing::info!("PC renderer: it is in the engine's place");
    Ok(())
}

/// Whether pre-game GPU pipeline warm-up is enabled via `CLANCY_NATIVE_PRELOAD_WAIT`.
fn prewarm_enabled(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// Loads previously drawn pipelines onto the GPU before the game window opens,
/// reusing the progress window with a skip button. Returns how many entries were submitted.
fn prewarm_before_play(programs: &Programs, before: &[Wanted]) -> usize {
    if before.is_empty() || !prewarm_enabled(std::env::var("CLANCY_NATIVE_PRELOAD_WAIT").ok().as_deref()) {
        return 0;
    }
    let limit = super::programs::ahead_limit(programs.pipelines.most(), super::pipelines::all_stay_on(), before.len());
    let began = Instant::now();
    let mut shown = false;
    let warmed = programs.pipelines.prewarm(&before[..limit], &mut |done, total| {
        let elapsed = began.elapsed();
        if !shown && elapsed >= Duration::from_secs(1) && done < total {
            shown = crate::panels::waiting::open_or_reuse();
        }
        if shown {
            let part = done as f32 / total.max(1) as f32;
            let left = (done >= 16 && elapsed >= Duration::from_secs(2))
                .then(|| Duration::from_secs_f64(elapsed.as_secs_f64() * (total - done) as f64 / done as f64));
            crate::panels::waiting::at(part, left);
            match crate::panels::waiting::wish() {
                crate::panels::waiting::Wish::Wait => return true,
                crate::panels::waiting::Wish::GoOn => {
                    crate::panels::waiting::begins();
                    return false;
                }
                crate::panels::waiting::Wish::End => {
                    crate::panels::waiting::over();
                    tracing::info!("the player closed the window before the game had begun");
                    crate::system::gone(0);
                }
            }
        }
        true
    });
    if shown {
        crate::panels::waiting::begins();
    }
    tracing::info!("PC renderer: pre-warmed {warmed} of {limit} pipelines onto the GPU in {:.1} s before play (CLANCY_NATIVE_PRELOAD_WAIT)", began.elapsed().as_secs_f64());
    warmed
}

/// The engine ends itself when none of its frames got anywhere for 30 seconds. A draw waits for its pipeline, and where a world is entered for the
/// first time on a PC that has none of them yet, one frame waits for hundreds, half a minute and more. So the engine is told that it gets on for as long
/// as pipelines are being made; when none is, a frame that stands still ends it as before. Returns since when they are made without a pause.
fn alive(beats: &AtomicU64, waiting: u64, since: Option<Instant>) -> Option<Instant> {
    if waiting == 0 {
        if let Some(began) = since.filter(|s| s.elapsed() >= Duration::from_secs(10)) {
            tracing::info!("PC renderer: pipelines were being made for {:.0} s without a pause; they are there now", began.elapsed().as_secs_f64());
        }
        return None;
    }
    beats.fetch_add(1, Ordering::Relaxed);
    since.or_else(|| Some(Instant::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prewarm_enabled_reads_explicit_truthy_values() {
        assert!(!prewarm_enabled(None));
        assert!(!prewarm_enabled(Some("0")));
        assert!(!prewarm_enabled(Some("off")));
        assert!(prewarm_enabled(Some("1")));
        assert!(prewarm_enabled(Some(" true ")));
        assert!(prewarm_enabled(Some("ON")));
    }

    #[test]
    fn targets_rest_near_with_amds_cards_and_never_beside_a_second_queue() {
        assert_eq!([true, false].map(|amds| rest_near(true, amds, None)), [true, false]);
        assert_eq!([("0", true), ("1", false), (" 1 ", false), ("what", true)].map(|(asked, amds)| rest_near(true, amds, Some(asked))), [false, true, true, true]);
        assert!(![None, Some("1")].iter().any(|&asked| rest_near(false, true, asked)));
    }

    #[test]
    fn the_engine_is_told_that_it_gets_on_only_while_pipelines_are_made() {
        let beats = AtomicU64::new(7);
        assert_eq!((alive(&beats, 0, None), beats.load(Ordering::Relaxed)), (None, 7));
        let since = alive(&beats, 3, None);
        assert_eq!((since.is_some(), beats.load(Ordering::Relaxed)), (true, 8));
        assert_eq!((alive(&beats, 1, since), beats.load(Ordering::Relaxed)), (since, 9));
        assert_eq!((alive(&beats, 0, since), beats.load(Ordering::Relaxed)), (None, 9));
    }
}
