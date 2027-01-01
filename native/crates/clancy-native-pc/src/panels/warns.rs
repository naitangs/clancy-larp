//! The player is told when something outside the game's own settings holds it back, and what to change: the card's memory past its budget, the PC's
//! memory near its end, the processor or the card at its limit, the shader cache's drive nearly full. (That Windows can promise no more memory is
//! said by `render/promise.rs`.)
//!
//! A thread of its own looks once a second. A condition has to hold for some seconds before its card shows, and ends under a lower mark; nothing is
//! judged before the world, in the pause menu, in a cutscene, or while another window is in front.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use clancy_native_core::i18n;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use super::figures::Figures;
use super::load::Load;
use crate::render;

const EVERY: Duration = Duration::from_secs(1);
/// So long the game has to be in play without a break before anything is judged: the first seconds load.
const SETTLES: u32 = 20;
/// The drive is looked at once in so many looks.
const DRIVE_EVERY: u32 = 30;
/// The log hears of one look in so many.
const SAID_EVERY: u32 = 60;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

static TELLS: AtomicBool = AtomicBool::new(true);

/// Whether the player wants to be told.
pub(crate) fn tell(on: bool) {
    TELLS.store(on, Relaxed);
}

pub(crate) fn tells() -> bool {
    TELLS.load(Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Card,
    Memory,
    Processor,
    Busy,
    Drive,
}

const KINDS: [Kind; 5] = [Kind::Card, Kind::Memory, Kind::Processor, Kind::Busy, Kind::Drive];

/// One second's look. What is not known is `None`.
#[derive(Clone, Debug, Default)]
struct Look {
    fps: Option<f32>,
    /// The most frames a second that are wanted.
    most: Option<u32>,
    /// How busy the card is and the processor is with the game, in percent.
    card: Option<f32>,
    processor: Option<f32>,
    /// The card's memory: what the game has of it (without what only stays for later), and what it may have.
    card_memory: Option<[u64; 2]>,
    /// The PC's memory: what is free, and all.
    memory: Option<[u64; 2]>,
    /// Pipelines are being made: the processor has them to do.
    making: bool,
    /// What is free on the shader cache's drive, and its name.
    drive: Option<(u64, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Judged {
    /// Past the mark it begins at, between that and the one it ends at, and under both.
    Over,
    Between,
    Clear,
    Unknown,
    /// Nobody plays: it begins anew.
    Away,
}

fn mark(over: bool, clear: bool) -> Judged {
    if over {
        Judged::Over
    } else if clear {
        Judged::Clear
    } else {
        Judged::Between
    }
}

impl Kind {
    /// Its texts: `warnings.<name>.*`.
    fn name(self) -> &'static str {
        match self {
            Kind::Card => "vram_full",
            Kind::Memory => "ram",
            Kind::Processor => "cpu",
            Kind::Busy => "gpu",
            Kind::Drive => "disk",
        }
    }

    /// For how many looks it has to hold, for how many its end, and how many have to lie between two of its cards (`None`: one card a session).
    fn rule(self) -> (u32, u32, Option<u32>) {
        match self {
            Kind::Card => (30, 20, None),
            Kind::Memory => (10, 20, Some(600)),
            Kind::Processor => (30, 20, None),
            Kind::Busy => (30, 20, None),
            Kind::Drive => (10, 60, Some(1800)),
        }
    }

    fn judge(self, look: &Look) -> Judged {
        // (Held by the limit the player chose, it is neither the card nor the processor.)
        let held = |fps: f32| look.most.is_some_and(|most| fps >= 0.95 * most as f32);
        match self {
            Kind::Card => match (look.card_memory, look.fps) {
                // (Near the budget is where the textures keep it on purpose. Far past it, the card reads the rest from the PC's memory.)
                (Some([has, may]), Some(fps)) if may > 0 => mark(has.saturating_sub(may) >= (may / 10).max(768 * MIB) && fps < 30.0, has <= may || fps >= 35.0),
                _ => Judged::Unknown,
            },
            Kind::Memory => match look.memory {
                Some([free, all]) if all > 0 => mark(free < (all / 20).max(GIB), free >= (all / 100 * 8).max(3 * GIB / 2)),
                _ => Judged::Unknown,
            },
            Kind::Processor => match (look.fps, look.card, look.processor) {
                _ if look.making => Judged::Away,
                (Some(fps), Some(card), Some(_)) => mark(!held(fps) && card < 75.0 && fps < 40.0, held(fps) || card >= 88.0 || fps >= 50.0),
                _ => Judged::Unknown,
            },
            Kind::Busy => match (look.fps, look.card) {
                (Some(fps), Some(card)) => mark(!held(fps) && card >= 97.0 && fps < 30.0, held(fps) || card < 90.0 || fps >= 40.0),
                _ => Judged::Unknown,
            },
            Kind::Drive => look.drive.as_ref().map_or(Judged::Unknown, |&(free, _)| mark(free < 2 * GIB, free >= 3 * GIB)),
        }
    }

    fn words(self, look: &Look) -> (String, String) {
        let key = |part: &str| format!("warnings.{}.{part}", self.name());
        let gb = |bytes: u64| format!("{:.1}", bytes as f64 / GIB as f64).replace('.', i18n::text("warnings.decimal"));
        let round = |n: Option<f32>| format!("{:.0}", n.unwrap_or_default());
        let row = |of: &str| i18n::text(&format!("setting.{of}.label")).to_owned();
        let choice = |of: &str| i18n::text(&format!("menu.choice.{of}")).to_owned();
        let pair = |of: Option<[u64; 2]>| of.unwrap_or_default().map(gb);
        let (what, helps) = match self {
            Kind::Card => {
                let [has, may] = pair(look.card_memory);
                let helps = [row("texture_detail"), row("upscaler_mode"), choice("balanced"), choice("performance")];
                (i18n::format(&key("what"), &[&has, &may]), i18n::format(&key("do"), &[&helps[0], &helps[1], &helps[2], &helps[3]]))
            }
            Kind::Memory => {
                let [free, all] = pair(look.memory);
                (i18n::format(&key("what"), &[&free, &all]), i18n::text(&key("do")).to_owned())
            }
            Kind::Processor => {
                let helps = [row("crowd_density"), row("traffic_density"), row("frame_rate")];
                (i18n::format(&key("what"), &[&round(look.processor), &round(look.card)]), i18n::format(&key("do"), &[&helps[0], &helps[1], &helps[2]]))
            }
            Kind::Busy => {
                let helps = [row("upscaler_mode"), choice("balanced"), choice("performance")];
                (i18n::format(&key("what"), &[&round(look.card), &round(look.fps)]), i18n::format(&key("do"), &[&helps[0], &helps[1], &helps[2]]))
            }
            Kind::Drive => {
                let (free, name) = look.drive.clone().unwrap_or_default();
                (i18n::format(&key("what"), &[&gb(free), &name]), i18n::format(&key("do"), &[&name]))
            }
        };
        (i18n::text(&key("title")).to_owned(), format!("{what}\n{helps}"))
    }
}

/// How far a condition is.
#[derive(Clone, Copy, Debug, Default)]
struct Gate {
    over: u32,
    clear: u32,
    on: bool,
    /// The look its last card came with.
    told: Option<u32>,
    /// It has had its card since it began.
    seen: bool,
}

impl Gate {
    /// Whether its card is to come with the look `now`.
    fn step(&mut self, (holds, ends, again): (u32, u32, Option<u32>), judged: Judged, now: u32) -> bool {
        match judged {
            Judged::Over => (self.over, self.clear) = (self.over + 1, 0),
            // (A frame rate that wavers about the mark has held it as long as it was not well over.)
            Judged::Between => self.clear = 0,
            Judged::Away => (self.over, self.clear) = (0, 0),
            Judged::Clear => (self.over, self.clear) = (0, self.clear + 1),
            Judged::Unknown => {}
        }
        if !self.on && self.over >= holds {
            (self.on, self.seen) = (true, false);
        }
        if self.on && self.clear >= ends {
            self.on = false;
        }
        let may = self.told.is_none_or(|told| again.is_some_and(|again| now - told >= again));
        let comes = self.on && !self.seen && may && judged == Judged::Over;
        if comes {
            (self.seen, self.told) = (true, Some(now));
        }
        comes
    }
}

#[derive(Default)]
struct Watch {
    gates: [Gate; KINDS.len()],
    now: u32,
    /// Looks in a row the game was in play.
    plays: u32,
}

impl Watch {
    /// One look more: what the player is to be told. `None`: nobody plays.
    fn step(&mut self, look: Option<&Look>) -> Vec<Kind> {
        self.now += 1;
        self.plays = if look.is_some() { self.plays + 1 } else { 0 };
        let look = look.filter(|_| self.plays > SETTLES);
        let judge = |kind: Kind| look.map_or(Judged::Away, |look| kind.judge(look));
        KINDS.into_iter().zip(&mut self.gates).filter_map(|(kind, gate)| gate.step(kind.rule(), judge(kind), self.now).then_some(kind)).collect()
    }
}

fn memory() -> Option<[u64; 2]> {
    // SAFETY: a question with a structure that says how large it is.
    unsafe {
        let mut all: MEMORYSTATUSEX = std::mem::zeroed();
        all.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut all) != 0).then_some([all.ullAvailPhys, all.ullTotalPhys])
    }
}

fn cache() -> Option<PathBuf> {
    std::env::var_os("CLANCY_CACHE_DIR").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(super::clancy_folder)
}

/// What is free on the drive a folder is on, and what that is called.
fn drive(folder: &Path) -> Option<(u64, String)> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: a path that has an end, and room for the one answer that is wanted.
    let known = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) != 0 };
    let name = folder.components().next()?.as_os_str().to_string_lossy().into_owned();
    known.then_some((free, name))
}

/// The game is in play, and its window in front.
fn played() -> Result<(), &'static str> {
    let not = [
        (!render::frames::world_drawn(), "there is no world yet"),
        (super::open(), "a panel is open"),
        (clancy_native_input::paused(), "the game is paused"),
        (crate::trainer::cutscene_plays(), "a cutscene plays"),
        (crate::scene::bench::runs(), "the benchmark runs"),
        (!super::building::in_front(), "another window is in front"),
    ];
    not.into_iter().find(|n| n.0).map_or(Ok(()), |n| Err(n.1))
}

/// Begins the thread that looks.
pub(super) fn begins() {
    if let Err(why) = std::thread::Builder::new().name("pc-warns".into()).spawn(turns) {
        tracing::warn!("panels: nobody warns of what holds the game back: {why}");
    }
}

fn turns() {
    let (mut watch, mut load, mut on_drive, mut looks, mut turn) = (Watch::default(), Load::default(), None, 0u32, 0u32);
    loop {
        std::thread::sleep(EVERY);
        if !tells() {
            watch = Watch::default();
            continue;
        }
        turn = turn.wrapping_add(1);
        let played = played();
        let look = played.is_ok().then(|| {
            if looks.is_multiple_of(DRIVE_EVERY) {
                on_drive = cache().and_then(|folder| drive(&folder));
            }
            looks += 1;
            let mut f = Figures::of_frames(&render::frames::last_minute());
            load.fill(&mut f, Instant::now());
            Look {
                fps: f.frame.filter(|&ms| ms > 0.0).map(|ms| 1000.0 / ms),
                most: render::frames::most(),
                card: f.card,
                processor: f.processor.map(|[game, _]| game),
                card_memory: f.card_memory.map(|[has, may]| [has.saturating_sub(f.card_later), may]),
                memory: memory(),
                making: f.waiting > 0,
                drive: on_drive.clone(),
            }
        });
        if turn.is_multiple_of(SAID_EVERY) {
            match (&look, played) {
                (Some(look), _) => tracing::info!("what may hold the game back: {look:?}"),
                (_, why) => tracing::info!("what may hold the game back: not looked at, {}", why.err().unwrap_or_default()),
            }
        }
        for kind in watch.step(look.as_ref()) {
            let Some(look) = &look else { continue };
            tracing::info!("a warning ({}): {look:?}", kind.name());
            let (title, text) = kind.words(look);
            super::notice::hint(title, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fine() -> Look {
        Look {
            fps: Some(60.0),
            most: None,
            card: Some(90.0),
            processor: Some(40.0),
            card_memory: Some([7 * GIB, 7 * GIB]),
            memory: Some([6 * GIB, 16 * GIB]),
            making: false,
            drive: Some((50 * GIB, "C:".into())),
        }
    }

    /// What comes in so many looks, and with which.
    fn told(watch: &mut Watch, look: Option<&Look>, looks: u32) -> Vec<(u32, Kind)> {
        (1..=looks).flat_map(|n| watch.step(look).into_iter().map(move |kind| (n, kind))).collect()
    }

    #[test]
    fn each_is_told_after_a_while_and_a_game_that_runs_well_hears_nothing() {
        assert_eq!(told(&mut Watch::default(), Some(&fine()), 3600), []);
        let of = [
            (Kind::Card, Look { card_memory: Some([8 * GIB, 7 * GIB]), fps: Some(20.0), ..fine() }),
            (Kind::Memory, Look { memory: Some([GIB / 2, 16 * GIB]), ..fine() }),
            (Kind::Processor, Look { card: Some(50.0), fps: Some(25.0), ..fine() }),
            (Kind::Busy, Look { card: Some(99.0), fps: Some(24.0), ..fine() }),
            (Kind::Drive, Look { drive: Some((GIB, "C:".into())), ..fine() }),
        ];
        for (kind, look) in of {
            assert_eq!(told(&mut Watch::default(), Some(&look), 300), [(SETTLES + kind.rule().0, kind)], "{look:?}");
            assert_eq!(told(&mut Watch::default(), None, 300), []);
        }
    }

    #[test]
    fn the_limit_the_player_chose_and_pipelines_are_no_fault_of_the_pcs() {
        let slow = Look { card: Some(50.0), fps: Some(30.0), ..fine() };
        for look in [Look { most: Some(30), ..slow.clone() }, Look { making: true, ..slow }, Look { card: Some(99.0), fps: Some(20.0), most: Some(20), ..fine() }] {
            assert_eq!(told(&mut Watch::default(), Some(&look), 600), [], "{look:?}");
        }
    }

    #[test]
    fn it_comes_once_until_it_was_over_and_not_too_soon_again() {
        let (low, mut watch) = (Look { memory: Some([GIB / 2, 16 * GIB]), ..fine() }, Watch::default());
        assert_eq!(told(&mut watch, Some(&low), 2000).len(), 1);
        assert_eq!(told(&mut watch, Some(&fine()), 30), []);
        assert_eq!(told(&mut watch, Some(&low), 60), [(10, Kind::Memory)]);
        // Over and there again a moment later: not before its time.
        assert_eq!(told(&mut watch, Some(&fine()), 30), []);
        let again = told(&mut watch, Some(&low), 2000);
        assert!(again.len() == 1 && again[0].0 > 400, "{again:?}");
        // One that comes once a session.
        let (busy, mut watch) = (Look { card: Some(99.0), fps: Some(24.0), ..fine() }, Watch::default());
        assert_eq!(told(&mut watch, Some(&busy), 100).len(), 1);
        told(&mut watch, Some(&fine()), 100);
        assert_eq!(told(&mut watch, Some(&busy), 5000), []);
        // It wavers about the mark.
        let (slow, nearly) = (Look { card: Some(99.0), fps: Some(29.0), ..fine() }, Look { card: Some(99.0), fps: Some(31.0), ..fine() });
        let mut watch = Watch::default();
        let came: usize = (0..50).map(|_| told(&mut watch, Some(&slow), 1).len() + told(&mut watch, Some(&nearly), 1).len()).sum();
        assert_eq!(came, 1);
        // A break between: it begins anew.
        let mut watch = Watch::default();
        assert_eq!(told(&mut watch, Some(&low), SETTLES + 5), []);
        watch.step(None);
        assert_eq!(told(&mut watch, Some(&low), SETTLES + 9), []);
    }

    #[test]
    fn the_words_have_their_figures_and_the_drive_is_known() {
        for kind in KINDS {
            let (title, text) = kind.words(&fine());
            assert!(!title.contains("warnings.") && !text.contains("warnings.") && !text.contains("setting.") && !text.contains("menu."), "{title}: {text}");
            assert!(!text.contains('{') && text.contains('\n'), "{text}");
        }
        let (free, name) = drive(&std::env::temp_dir()).unwrap();
        assert!(free > 0 && name.ends_with(':'), "{free} {name}");
        assert!(memory().is_some_and(|[free, all]| free > 0 && all > free));
    }
}
