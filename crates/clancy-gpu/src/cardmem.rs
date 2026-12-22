//! The card's memory as one budget for the whole layer: what the system
//! allows, what the layer aims to stay under, and what each pool may be
//! asked to give up for it.
//!
//! The system accounts a budget of the card's own memory to the process and
//! does not refuse what goes past it: it moves the excess to the PC's
//! memory, the card then reads it from there, and frames take seconds until
//! the device is removed (two release runs on a card with a budget of
//! 7.1 GB, as a Series S: 11.8 and 13.6 GB in use at the removal). Nothing
//! of the title's sizes itself by the host's card (its budgets are constants
//! by console), so the bound is the layer's to keep. `crate::hostmem` is
//! the account of what each pool holds; this module is what is done with it.
//!
//! **The figures.** The system's budget and use ([`figures`]) are asked once
//! a frame and held: every reader in a frame goes by the same figures, and
//! a copy made on a title thread costs no call into the system. The launch
//! may name a lower budget (`clancy run --card-budget`, [`ask`]): for a
//! card other programs share, and for a run on a large card that is to
//! behave as a small one.
//!
//! **The target** is the budget less a margin ([`Figures::target`]): the
//! system's budget moves by hundreds of MB while a title runs, and what no
//! pool names (the runtime's and the driver's own) grows with it. The layer
//! aims to keep the use at or under the target.
//!
//! **The classes.** A pool is of one class ([`Class`]), which says what is
//! done with it when the use nears the target, in this order:
//! - a cache is dropped (the kept mip textures, `crate::mips` `Store::trim`;
//!   free space of the layer's heaps);
//! - what can be placed in the PC's memory instead is placed there
//!   ([`may_place`], asked when a copy is made);
//! - the title's own demand is left to the title, which bounds it by its
//!   stream budget: that budget stepped down while the world ran had the
//!   title retry refused loads tens of thousands of times a frame and shed
//!   slowly, so nothing here moves it; the player can ask for coarser
//!   streamed textures (the texture detail, [`ask_texture_drop`]), and the
//!   streaming pressure ([`Pressure`]) thins far textures first while the
//!   pool refuses or the card is past its target, which the title then
//!   streams by its own level choice;
//! - the rest is required and is never refused.
//!
//! What was given up is counted in every build and said with the account's
//! line ([`line`]).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use crate::hostmem::Pool;

/// What may be done with a pool's memory when the use nears the target
/// (module comment), in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Class {
    /// Held to save work, made again from what the title or the layer still
    /// has: dropped first.
    Cache = 0,
    /// On the card for speed, with a variant in the PC's memory.
    Placeable,
    /// What the title streams, bounded by its own stream budget.
    TitleDemand,
    /// What the title's frame cannot do without.
    Required,
}

/// Every class, in [`Class`]'s order, with its name in the line.
pub(crate) const CLASSES: [(Class, &str); 4] = [
    (Class::Cache, "cache"),
    (Class::Placeable, "placeable"),
    (Class::TitleDemand, "the title's streaming"),
    (Class::Required, "required"),
];

/// The class of `pool`'s memory on the card. The streamed textures are two
/// classes in one pool: the kept ones are a cache, counted apart by the
/// caller (`crate::mips::kept_bytes`).
pub(crate) fn class(pool: Pool) -> Class {
    match pool {
        Pool::Streamed | Pool::Geometry => Class::TitleDemand,
        Pool::Copies | Pool::Bind => Class::Placeable,
        Pool::Textures
        | Pool::FedHeap
        | Pool::RayTracing
        | Pool::FrameGen
        | Pool::Sharpen
        | Pool::Upload
        | Pool::ReadBack
        | Pool::Diagnostics
        | Pool::AliasPool => Class::Required,
    }
}

/// The budget the launch asked for, in bytes; 0: the system's.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// The launch names a budget of the card's memory (`clancy run
/// --card-budget`), in bytes: it takes the place of the system's where it
/// is lower. Call before the title runs.
pub fn ask(budget: Option<u64>) {
    ASKED.store(budget.unwrap_or(0), Relaxed);
    if let Some(b) = budget {
        tracing::info!("card memory: budget {} MB (--card-budget); the lower of it and the system's holds", b >> 20);
    }
}

/// The budget the launch named ([`ask`]), in bytes; 0 for none.
pub(crate) fn asked() -> u64 {
    ASKED.load(Relaxed)
}

/// Whether the budget [`ask`] is given was chosen in the settings menu (F10's
/// card budget), not on the command line.
static ASKED_IN_MENU: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The launch's budget ([`ask`]) was chosen in the settings menu (`true`) or
/// on the command line or not at all (`false`), for the lines that say where
/// a choice by the card's memory came from. Call before the title runs.
pub fn named_in_menu(menu: bool) {
    ASKED_IN_MENU.store(menu, Relaxed);
}

/// [`named_in_menu`].
pub(crate) fn asked_in_menu() -> bool {
    ASKED_IN_MENU.load(Relaxed)
}

/// `CLANCY_CARD_BUDGET_FOLLOW` (off), for a run with `--card-budget` that is to behave as a small
/// card: the named budget falls as the system's own does. Windows takes 400 to 1,000 MB off an
/// 8 GB card's budget within a minute of the world's first frames (7365 to 6642, 7378 to 6389 and
/// 7365 to 6343 MB in players' logs of 1.10, in 7 of 9 sessions), and the layer's target falls
/// with it; a named budget on a larger card stayed where it was named, so the simulation never
/// reached the use past the budget those players had. `1` (or another switch word for on): the
/// named budget less what the system's has fallen under the highest it gave in the run
/// ([`followed`]). A number of MB from 2 up (at most [`FOLLOW_MOST`]): that, and that many MB
/// more off the named budget once the title's render phases are built (the world's load over),
/// for a card whose own budget does not fall. `0` or unset: off. No pipeline or picture changes;
/// without a card budget chosen (`--card-budget` or the settings menu's) it does nothing but say
/// so once ([`follow_look`]). Read once.
fn follow_asked() -> Option<u64> {
    static ON: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let name = "CLANCY_CARD_BUDGET_FOLLOW";
        let v = std::env::var(name).ok()?;
        let fixed = match v.trim().parse::<u64>() {
            Ok(0) => return None,
            Ok(1) => 0,
            Ok(mb) => mb.saturating_mul(1 << 20).min(FOLLOW_MOST),
            Err(_) if clancy_core::switch::on(name) => 0,
            Err(_) => return None,
        };
        tracing::info!(
            fixed_mb = fixed >> 20,
            "card memory: a card budget chosen (--card-budget or the settings menu's) falls as the system's own \
             budget does ({name}), and by the fixed MB once the world's load is over"
        );
        Some(fixed)
    })
}

/// The most `CLANCY_CARD_BUDGET_FOLLOW` takes off as a fixed fall.
const FOLLOW_MOST: u64 = 4096 << 20;
/// The highest budget the system gave in the run ([`follow_look`]).
static SYSTEM_PEAK: AtomicU64 = AtomicU64::new(0);
/// The followed budget last said ([`follow_look`]).
static FOLLOW_SAID: AtomicU64 = AtomicU64::new(0);

/// The named budget `asked` (0: none) as [`follow_asked`] has it at a look at which the system
/// gave `system`: as named where the switch is off.
fn follow_look(asked: u64, system: u64) -> u64 {
    if asked == 0 {
        if follow_asked().is_some() {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    "card memory: CLANCY_CARD_BUDGET_FOLLOW ignored: no card budget was chosen (--card-budget, or \
                     the settings menu's card budget), so there is none to follow the system's"
                );
            });
        }
        return asked;
    }
    if system == 0 {
        return asked;
    }
    let Some(fixed) = follow_asked() else { return asked };
    let peak = SYSTEM_PEAK.fetch_max(system, Relaxed).max(system);
    let fixed = if crate::pipeline::world_phases_built() { fixed } else { 0 };
    let budget = followed(asked, system, peak, fixed);
    let said = FOLLOW_SAID.load(Relaxed);
    if said.abs_diff(budget) >= FOLLOW_SAID_STEP && FOLLOW_SAID.compare_exchange(said, budget, Relaxed, Relaxed).is_ok() {
        tracing::info!(
            "card memory: the named budget follows the system's (CLANCY_CARD_BUDGET_FOLLOW): {} MB of {} named; the \
             system's {} MB, its highest {} MB, {} MB off as fixed",
            budget >> 20,
            asked >> 20,
            system >> 20,
            peak >> 20,
            fixed >> 20
        );
    }
    budget
}

/// A followed budget that moved by this much since it was last said is said again.
const FOLLOW_SAID_STEP: u64 = 128 << 20;

/// The named budget `asked` less what the system's budget `system` has fallen under its highest,
/// `peak`, and less `fixed`; never under half of `asked`.
fn followed(asked: u64, system: u64, peak: u64, fixed: u64) -> u64 {
    asked.saturating_sub(peak.saturating_sub(system)).saturating_sub(fixed).max(asked / 2)
}

/// The card's memory as the layer goes by it, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Figures {
    /// The budget: the system's, or the launch's where that is lower.
    pub(crate) budget: u64,
    /// The system's own budget.
    pub(crate) system: u64,
    /// The card's own memory in use, by the system's count.
    pub(crate) used: u64,
}

impl Figures {
    /// What the layer aims to stay under: the budget less a thirty-second
    /// of it, at least [`MARGIN_LEAST`]; on a small card, of the budget less
    /// the small card's margin first ([`small_margin`]).
    pub(crate) fn target(&self) -> u64 {
        target_of(self.budget, SMALL_MARGIN.load(Relaxed))
    }

    /// The free space the streamed textures' heaps are held at while the
    /// use is near the target (`crate::mips` `Store::trim`): what the
    /// textures of the next frames take with no heap made. A sixteenth of
    /// the budget, between [`RESERVE_LEAST`] and [`RESERVE_MOST`].
    pub(crate) fn reserve(&self) -> u64 {
        (self.budget / 16).clamp(RESERVE_LEAST, RESERVE_MOST)
    }
}

/// The least margin between the budget and the target. (A sixteenth of the
/// budget, at least 256 MB, held a 6 GB card at 4.7-4.8 GB of a budget of
/// 5226 MB that never moved, with streamed textures thinned for want of
/// room.)
const MARGIN_LEAST: u64 = 160 << 20;

/// The target of a `budget` with a small card's `margin` ([`small_margin`], 0 for none): the
/// budget less the margin, then less a thirty-second of what is left, at least
/// [`MARGIN_LEAST`]. A budget the margin would take under [`SMALL_MARGIN_FLOOR`] keeps its
/// own (no margin).
fn target_of(budget: u64, margin: u64) -> u64 {
    let planned = if budget >= SMALL_MARGIN_FLOOR.saturating_add(margin) { budget - margin } else { budget };
    planned.saturating_sub((planned / 32).max(MARGIN_LEAST))
}

/// A small card's margin, in bytes, taken off its budget before the target ([`target_of`]);
/// set once the card is known ([`small_margin`]), 0 before, by default and on a larger card.
static SMALL_MARGIN: AtomicU64 = AtomicU64::new(0);
/// Cards under this much of their own memory (or a `--card-budget` under it) take the margin:
/// 8 GB cards and smaller, not 10 and 12 GB ones.
const SMALL_MARGIN_UNDER: u64 = 9000 << 20;
/// The most `CLANCY_VRAM_MARGIN_MB` asks.
const SMALL_MARGIN_MOST: u64 = 2048 << 20;
/// No budget is taken under this by the margin.
const SMALL_MARGIN_FLOOR: u64 = 2 << 30;

/// The margin `CLANCY_VRAM_MARGIN_MB` (`asked`) gives a card of `memory` bytes of its own (or
/// the launch's lower budget): none at or over [`SMALL_MARGIN_UNDER`] or where the memory is not
/// known (0); else the MiB asked, at most [`SMALL_MARGIN_MOST`]. Unset, empty, `0` or not a
/// number: none, the target as it was.
fn small_margin_for(memory: u64, asked: Option<&str>) -> u64 {
    if memory == 0 || memory >= SMALL_MARGIN_UNDER {
        return 0;
    }
    asked
        .map(str::trim)
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(0, |mb| mb.saturating_mul(1 << 20).min(SMALL_MARGIN_MOST))
}

/// Settles the small card's margin ([`SMALL_MARGIN`]) once the card is known, and says it once
/// where `CLANCY_VRAM_MARGIN_MB` is set.
///
/// The target is a thirty-second of the budget under it (about 97% on an 8 GB card): at
/// 7148 MB of a budget of 7378 the system's own budget moves by hundreds of MB, and an 8 GB
/// card ran into the budget itself, where the frames wait seconds for the PC's memory or the
/// device is removed. With `CLANCY_VRAM_MARGIN_MB=512` those MB come off first and the
/// thirty-second after: 6576 MB of a budget of 7300 (90%). It costs streaming: the pressure
/// thins far textures, the elastic stream budget stops and kept mips go sooner, all at the
/// lower target. Off by default until an in-game A/B shows what it costs on screen.
fn small_margin() {
    static SETTLED: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    if SETTLED.get().is_some() {
        return;
    }
    let Some(host) = crate::host::host_if_initialized() else { return };
    let memory = card_memory_of(host.adapter_memory(), asked());
    let set = std::env::var("CLANCY_VRAM_MARGIN_MB").ok();
    let margin = small_margin_for(memory, set.as_deref());
    SETTLED.get_or_init(|| {
        SMALL_MARGIN.store(margin, Relaxed);
        if let Some(set) = set {
            tracing::info!("{}", margin_line(set.trim(), margin, memory));
        }
        margin
    });
}

/// The line that says, once, what `CLANCY_VRAM_MARGIN_MB=set` gave a card of `memory` bytes
/// (or the launch's lower budget): `margin` bytes ([`small_margin_for`]).
fn margin_line(set: &str, margin: u64, memory: u64) -> String {
    if margin != 0 {
        format!(
            "card memory: CLANCY_VRAM_MARGIN_MB={set}: a small card's margin of {} MB comes off the budget \
             before the target ({} MB of the card's own)",
            margin >> 20,
            memory >> 20
        )
    } else if memory == 0 || memory >= SMALL_MARGIN_UNDER {
        format!(
            "card memory: CLANCY_VRAM_MARGIN_MB={set}: no margin, the card has {} MB of its own, not under {} MB",
            memory >> 20,
            SMALL_MARGIN_UNDER >> 20
        )
    } else {
        format!("card memory: CLANCY_VRAM_MARGIN_MB={set}: no margin (a number of MB turns it on)")
    }
}
/// The bounds of [`Figures::reserve`].
const RESERVE_LEAST: u64 = 256 << 20;
const RESERVE_MOST: u64 = 1 << 30;

/// How long figures are held when no frame begins (a load).
const HELD: Duration = Duration::from_millis(50);

/// The last look at the system: the frame and the time of it, what it
/// gave, and the bytes of the streamed textures' heaps then.
struct Look {
    frame: u64,
    at: Option<Instant>,
    figures: Option<Figures>,
    heaps: u64,
}

static LOOK: Mutex<Look> = Mutex::new(Look { frame: 0, at: None, figures: None, heaps: 0 });

/// The card's room under the target at the last look, with the count of
/// looks it is from, in one word ([`room`]): the count in the high 32 bits,
/// the room in the low 32 in [`ROOM_UNIT`]s, [`NO_FIGURES`] where the system
/// reports none. One word, so a reader never pairs one look's count with
/// another look's room: two words, however ordered, let a reader take the
/// count of one look and the room of the next. Before a look: count 0, no
/// figures.
static ROOM_LOOK: AtomicU64 = AtomicU64::new(NO_FIGURES as u64);
/// The room's unit in [`ROOM_LOOK`]: the pager's own (it counts its use in
/// 64 KiB). A room is rounded down to it, never up past what the look gave.
const ROOM_UNIT: u64 = 64 << 10;
const NO_FIGURES: u32 = u32::MAX;

/// A look that gave `room` (`None`: no figures), published in `word` in one
/// store with the next count of looks (wrapping at 32 bits; a count is only
/// compared with another for change).
fn publish_room(word: &AtomicU64, room: Option<u64>) {
    let units = room.map_or(NO_FIGURES, |r| (r / ROOM_UNIT).min(u64::from(NO_FIGURES - 1)) as u32);
    let _ = word.fetch_update(std::sync::atomic::Ordering::Release, Relaxed, |w| {
        Some(((w >> 32).wrapping_add(1) & 0xFFFF_FFFF) << 32 | u64::from(units))
    });
}

/// The count of looks and the room (`None`: no figures) in `word`, both of
/// one look ([`publish_room`]).
fn read_room(word: &AtomicU64) -> (u64, Option<u64>) {
    let w = word.load(std::sync::atomic::Ordering::Acquire);
    let units = w as u32;
    (w >> 32, (units != NO_FIGURES).then(|| u64::from(units) * ROOM_UNIT))
}

/// The card's room under the target as of the last look ([`ROOM_LOOK`]),
/// `None` where the system reports no figures, with the count of looks it
/// is from: without a look, for a caller under a lock of the title's, which
/// a look (this module's lock, the system's figures, the heaps' count)
/// must not be taken under (`crate::pager`'s loan). The room is the card's
/// free memory under the target past everything on it now, whoever's.
pub(crate) fn room() -> (u64, Option<u64>) {
    read_room(&ROOM_LOOK)
}

/// A look at the card that gave `room` (`None`: no figures), for tests.
#[cfg(test)]
pub(crate) fn set_room(room: Option<u64>) {
    publish_room(&ROOM_LOOK, room);
}

/// The figures of this frame and the streamed textures' heaps' bytes at the
/// look that gave them; the system is asked at the first call of a frame
/// (and after [`HELD`] where none begins). `None`: the system reports none,
/// or no host is made yet (the frame line's telemetry asks too, and must
/// not make one).
fn look() -> (Option<Figures>, u64) {
    // Before the look is kept: a later caller with a host gets its own.
    let Some(host) = crate::host::host_if_initialized() else {
        return (None, 0);
    };
    let frame = crate::frame::current();
    let mut l = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if l.at.is_some_and(|at| l.frame == frame && at.elapsed() < HELD) {
        return (l.figures, l.heaps);
    }
    small_margin();
    let asked = ASKED.load(Relaxed);
    l.figures = host.video_memory().map(|[system, used, ..]| {
        let named = follow_look(asked, system);
        Figures { budget: if named == 0 { system } else { system.min(named) }, system, used }
    });
    l.heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
    publish_room(&ROOM_LOOK, l.figures.map(|f| f.target().saturating_sub(f.used)));
    PLACED_SINCE.store(0, Relaxed);
    (l.frame, l.at) = (frame, Some(Instant::now()));
    add(LOOKS, 1);
    if pressure_figures(l.figures, clancy_shader::emit::host_is_amd_now()).is_some_and(|f| f.used > f.target()) {
        add(LOOKS_OVER, 1);
    }
    if spill_guard_on() && host.uma() == Some(false) {
        spill_look(host.adapter_memory(), l.figures);
    }
    let looked = (l.figures, l.heaps);
    drop(l);
    reserve_look(host, looked.0);
    // Heaps given back with the look let go of: the other callers of this frame need not wait.
    if crate::texheap::keep_empty_on() {
        let block = crate::texheap::block();
        let most = spare_bytes(looked.0, crate::texheap::empty_bytes(), block);
        // Little Windows commit headroom left: the floor (`crate::lowram::Commit`).
        crate::texheap::keep_empty(crate::lowram::empty_heaps_under(most, spare_floor(block), crate::lowram::commit()));
    }
    looked
}

/// The most bytes of empty heaps the placed textures' pools keep together
/// (`CLANCY_TEXHEAP_KEEP_EMPTY`), however much room the card has.
const SPARE_MOST: u64 = 1 << 30;

/// The fewest bytes of empty heaps the placed textures' pools keep together
/// ([`spare_bytes`]), heaps of `block` bytes: two heaps, the ones emptied
/// last, for a late read of their textures. Also the ceiling under Windows
/// commit pressure (`crate::lowram::Commit`).
fn spare_floor(block: u64) -> u64 {
    2 * block
}

/// How many bytes of empty heaps the placed textures' pools keep together
/// (`crate::texheap::keep_empty`), by the card's room: half of what the use
/// other than the `kept` empty heaps leaves under the target, between two
/// heaps of `block` bytes and [`SPARE_MOST`]; with no figures, the two heaps.
/// The kept heaps are left out of the use so that keeping them does not
/// shrink their own allowance; held to half the room, they leave the other
/// half to the textures to come.
fn spare_bytes(figures: Option<Figures>, kept: u64, block: u64) -> u64 {
    let least = spare_floor(block);
    let room = figures.map_or(0, |f| f.target().saturating_sub(f.used.saturating_sub(kept)));
    (room / 2).clamp(least, SPARE_MOST.max(least))
}

/// `CLANCY_SPILL_GUARD` (off; `1` turns it on): on a card of 7 to 17 GiB, a
/// use past the system's budget for [`SPILL_LOOKS`] looks in a row is said
/// once, and the layer's empty spare card heaps are let go at the host's
/// next sweep (`crate::heaps::let_go_empty_card_spares`) instead of after
/// their quiet sweeps; again at most once every [`SPILL_COOLDOWN`] looks
/// while it lasts. Past the budget Windows moves the card's memory to the
/// PC's, a slow frame each time. Read once.
fn spill_guard_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| clancy_core::switch::on("CLANCY_SPILL_GUARD"))
}

/// The cards the spill guard watches, by dedicated memory.
const SPILL_CARDS: std::ops::RangeInclusive<u64> = (7 << 30)..=(17 << 30);
/// Looks in a row past the budget before the guard acts.
const SPILL_LOOKS: u32 = 12;
/// Looks between two trims while the use stays past the budget.
const SPILL_COOLDOWN: u32 = 30;

/// What the spill guard does at a look ([`SpillGuard::observe`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct SpillAction {
    warn: bool,
    trim: bool,
}

/// Looks in a row past the budget, looks left before another trim, and
/// whether it was said.
#[derive(Debug, Default)]
struct SpillGuard {
    over: u32,
    cooldown: u32,
    said: bool,
}

impl SpillGuard {
    const fn new() -> SpillGuard {
        SpillGuard { over: 0, cooldown: 0, said: false }
    }

    /// One look of a card of `dedicated` bytes that gave `figures`.
    fn observe(&mut self, dedicated: u64, figures: Option<Figures>) -> SpillAction {
        if !SPILL_CARDS.contains(&dedicated) {
            self.over = 0;
            return SpillAction::default();
        }
        let over = figures.is_some_and(|f| f.system > 0 && f.used > f.system);
        if !over {
            self.over = 0;
            self.cooldown = self.cooldown.saturating_sub(1);
            return SpillAction::default();
        }
        self.over = self.over.saturating_add(1);
        if self.over < SPILL_LOOKS {
            return SpillAction::default();
        }
        let warn = !std::mem::replace(&mut self.said, true);
        let trim = self.cooldown == 0;
        self.cooldown = if trim { SPILL_COOLDOWN } else { self.cooldown - 1 };
        SpillAction { warn, trim }
    }
}

static SPILL_GUARD: Mutex<SpillGuard> = Mutex::new(SpillGuard::new());
/// A trim the guard asked for, done at the host's next sweep ([`trim_spill`]).
static SPILL_TRIM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The spill guard's look ([`spill_guard_on`]), under the look's lock: it
/// only notes a trim, done outside every lock of the heaps ([`trim_spill`]).
fn spill_look(dedicated: u64, figures: Option<Figures>) {
    let action = SPILL_GUARD.lock().unwrap_or_else(std::sync::PoisonError::into_inner).observe(dedicated, figures);
    if action.warn
        && let Some(f) = figures
    {
        tracing::warn!(
            used_mb = f.used >> 20,
            budget_mb = f.system >> 20,
            dedicated_mb = dedicated >> 20,
            "card memory: the use has stood past the system's budget for {SPILL_LOOKS} looks; Windows moves card \
             memory to the PC's (slow frames): the empty spare heaps are let go (CLANCY_SPILL_GUARD; said once)"
        );
    }
    if action.trim {
        SPILL_TRIM.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// From the host's sweep: the trim the spill guard asked for, if any.
pub(crate) fn trim_spill() {
    if SPILL_TRIM.load(Relaxed) && SPILL_TRIM.swap(false, std::sync::atomic::Ordering::AcqRel) {
        let gone = crate::heaps::let_go_empty_card_spares();
        tracing::info!(gone, "card memory: past the budget, empty spare card heaps let go (CLANCY_SPILL_GUARD)");
    }
}

/// `CLANCY_VRAM_RESERVE` (on on a small card, [`reserve_for`]; `0` turns it off, `1` on for any
/// card with memory of its own): the process asks the system to keep the card's memory it uses,
/// up to the layer's budget, as its own (`IDXGIAdapter3::SetVideoMemoryReservation`,
/// `Host::reserve_video_memory`). The reservation is the least the system holds the process's
/// budget at, and memory under it is the last it moves to the PC's when the card is wanted by
/// others. On an 8 GB card a spike past the budget left the frames 30-50% slower until the
/// title was started again, with the use back under the budget; the reservation tells the
/// system how much of the card the title cannot do without.
///
/// The amount is [`reserve_target`], asked again at most once every [`RESERVE_EVERY`] at a
/// look, and set again when it moved by [`RESERVE_STEP`] or the system holds less
/// ([`reserve_due`]). Nothing of the picture or the pipelines changes.
fn reserve_on(host: &crate::host::Host) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if let Some(&on) = ON.get() {
        return on;
    }
    let memory = card_memory_of(host.adapter_memory(), asked());
    let set = std::env::var("CLANCY_VRAM_RESERVE").ok();
    let uma = host.uma();
    let on = reserve_for(set.as_deref(), uma, memory);
    *ON.get_or_init(|| {
        tracing::info!(
            on,
            card_mb = memory >> 20,
            integrated = ?uma,
            "card memory: the card's memory reserved for this process on cards under {} MB of their own or of \
             --card-budget (CLANCY_VRAM_RESERVE={})",
            SMALL_CARD >> 20,
            set.as_deref().map_or("unset", str::trim)
        );
        on
    })
}

/// Whether the reservation is made ([`reserve_on`]) with `CLANCY_VRAM_RESERVE` `asked`, on a
/// card whose memory is the PC's (`uma`: `Some(true)`, an integrated GPU, never; `None`, not
/// known, only when asked) and with `memory` bytes of its own (or the launch's lower budget,
/// [`card_memory_of`]; 0: not known). `0` (or `off`, `false`, `no`) off, `1` (or `on`, `true`,
/// `yes`) on; else (`auto`, unset) on a small card, under [`SMALL_CARD`]: 4, 6 and 8 GB cards and
/// a `--card-budget` under 10 GiB, not 12 or 16 GB ones.
fn reserve_for(asked: Option<&str>, uma: Option<bool>, memory: u64) -> bool {
    let asked = asked.map(|v| v.trim().to_ascii_lowercase());
    match asked.as_deref() {
        _ if uma == Some(true) => false,
        Some("0" | "off" | "false" | "no") => false,
        Some("1" | "on" | "true" | "yes") => true,
        _ => uma == Some(false) && memory != 0 && memory < SMALL_CARD,
    }
}

/// How often the reservation is looked at ([`reserve_look`]): the system's figures move by the
/// second, and each look asks the system once more.
const RESERVE_EVERY: Duration = Duration::from_secs(1);
/// The change that sets the reservation again ([`reserve_due`]).
const RESERVE_STEP: u64 = 32 << 20;
/// A change of the reservation said at info; smaller ones at debug.
const RESERVE_SAID: u64 = 256 << 20;
/// Refusals in a row after which the reservation is not asked again.
const RESERVE_TRIES: u32 = 5;

/// What to reserve: the layer's `budget` (the system's, or the launch's where lower), at most
/// what the system says it can reserve (`available`; asking past it is refused). What it holds
/// for the process already (`current`) counts as can be reserved: should the system count its
/// room net of the process's own reservation, the room it gives after one is set does not take
/// the next one down.
fn reserve_target(available: u64, current: u64, budget: u64) -> u64 {
    available.max(current).min(budget)
}

/// Whether the reservation is set again for `target`: none set yet (`set`), the target moved by
/// [`RESERVE_STEP`] since it was set, or the system holds less than the target by that much
/// (`current`). A target of 0 (nothing can be reserved) leaves what is held.
fn reserve_due(target: u64, set: Option<u64>, current: u64) -> bool {
    target != 0
        && set.is_none_or(|s| s.abs_diff(target) >= RESERVE_STEP || current.saturating_add(RESERVE_STEP) < target)
}

/// The line of a reservation of `target` bytes set: what the system then holds (`now`), what it
/// could reserve, the layer's and the system's budgets, and what was held before.
fn reserve_line(target: u64, now: u64, available: u64, budget: u64, system: u64, before: u64) -> String {
    format!(
        "card memory: {} MB of the card's own reserved for this process (CLANCY_VRAM_RESERVE): asked {} MB, the \
         system could reserve {} MB, budget {} MB (the system's {} MB), held before {} MB",
        now >> 20,
        target >> 20,
        available >> 20,
        budget >> 20,
        system >> 20,
        before >> 20
    )
}

/// The reservation's state ([`reserve_look`]).
struct Reservation {
    /// The last look at it.
    at: Option<Instant>,
    /// What was last set.
    set: Option<u64>,
    /// Refusals in a row.
    refused: u32,
}

static RESERVATION: Mutex<Reservation> = Mutex::new(Reservation { at: None, set: None, refused: 0 });

/// The reservation's look ([`reserve_on`]), after the look with its `figures`, outside its lock;
/// a caller that finds another in it goes on.
fn reserve_look(host: &crate::host::Host, figures: Option<Figures>) {
    let Some(f) = figures else { return };
    if !reserve_on(host) {
        return;
    }
    let mut r = match RESERVATION.try_lock() {
        Ok(r) => r,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    if r.refused >= RESERVE_TRIES || r.at.is_some_and(|at| at.elapsed() < RESERVE_EVERY) {
        return;
    }
    r.at = Some(Instant::now());
    let Some([[_, _, available, current], _]) = host.video_memory_groups() else { return };
    let target = reserve_target(available, current, f.budget);
    if !reserve_due(target, r.set, current) {
        return;
    }
    match host.reserve_video_memory(target) {
        Ok(()) => {
            let now = host.video_memory_groups().map_or(target, |[own, _]| own[3]);
            let line = reserve_line(target, now, available, f.budget, f.system, current);
            if r.set.is_none_or(|s| s.abs_diff(target) >= RESERVE_SAID) {
                tracing::info!("{line}");
            } else {
                tracing::debug!("{line}");
            }
            (r.set, r.refused) = (Some(target), 0);
        }
        Err(e) => {
            r.refused += 1;
            if r.refused == 1 || r.refused == RESERVE_TRIES {
                tracing::warn!(
                    "card memory: the system refused to reserve {} MB of the card's own ({e}; it could reserve {} MB, \
                     {} MB held){}",
                    target >> 20,
                    available >> 20,
                    current >> 20,
                    if r.refused == RESERVE_TRIES { "; not asked again" } else { "" }
                );
            }
        }
    }
}

/// The card's memory as the layer goes by it this frame; `None`: the
/// system reports no figures.
pub(crate) fn figures() -> Option<Figures> {
    look().0
}

/// How long [`await_frees`] waits at most.
const FREES_MOST: Duration = Duration::from_millis(1500);
/// Between two of [`await_frees`]'s readings.
const FREES_STEP: Duration = Duration::from_millis(20);
/// A fall smaller than this between two readings is the use standing.
const FREES_STEADY: u64 = 16 << 20;
/// The readings in a row the use stands for before [`await_frees`] stops.
const FREES_STEADY_READS: usize = 3;

/// After a settle at a change of the alias pool's layout (`crate::poolheap`): waits, up to
/// [`FREES_MOST`], while the card's own memory in use still falls (the targets the title let go
/// of, freed once what used them landed), then has the next [`figures`] look again, so what is
/// made next is weighed and made with them gone. Says what it waited for when the use fell.
pub(crate) fn await_frees() {
    let Some(host) = crate::host::host_if_initialized() else {
        return;
    };
    let start = Instant::now();
    let most = (FREES_MOST.as_millis() / FREES_STEP.as_millis()) as usize;
    let read = || host.video_memory().map(|[_, used, ..]| used);
    let mut first = true;
    let waited = settle_reads(
        || {
            if !std::mem::take(&mut first) {
                std::thread::sleep(FREES_STEP);
            }
            read()
        },
        most,
    );
    LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner).at = None;
    if let Some((from, to, _)) = waited
        && to.saturating_add(FREES_STEADY) < from
    {
        tracing::info!(
            from_mb = from >> 20,
            to_mb = to >> 20,
            ms = start.elapsed().as_millis() as u64,
            "card memory: waited at a change of the alias pool's layout for the targets let go of to be freed"
        );
    }
}

/// Reads the use with `read` (up to `most` readings) until it stands for [`FREES_STEADY_READS`]
/// readings in a row: the first reading, the last and the readings taken. `None`: no figures.
fn settle_reads(mut read: impl FnMut() -> Option<u64>, most: usize) -> Option<(u64, u64, usize)> {
    let first = read()?;
    let (mut last, mut reads, mut standing) = (first, 1, 0);
    while reads < most.max(1) && standing < FREES_STEADY_READS {
        let Some(now) = read() else { break };
        reads += 1;
        standing = if now.saturating_add(FREES_STEADY) < last { 0 } else { standing + 1 };
        last = now;
    }
    Some((first, last, reads))
}

/// The texture detail the player asked for (`clancy_game` `settings.rs`
/// `Target::TextureDetail`): how many levels below the title's choice every
/// streamed texture is asked for, 0 to 2. The title's own band choice is
/// replaced whole by one that takes this many bands off its answer
/// (`apps/clancy` `hooks.rs` `stream_band`); the title then drops the
/// levels through its own jobs and sets its own views. Textures loaded
/// whole with their resource have no bands and keep every level.
static TEXTURE_DROP: AtomicU64 = AtomicU64::new(0);

/// Whether the title's band choice is the layer's (`stream_band` placed).
static TEXTURE_DROP_PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The player's texture detail: `levels` below the title's choice.
pub fn ask_texture_drop(levels: u32) {
    let levels = levels.min(MOST_TEXTURE_DROP);
    if TEXTURE_DROP.swap(u64::from(levels), Relaxed) != u64::from(levels) {
        tracing::info!("card memory: streamed textures {levels} levels below the title's choice");
    }
}

/// The most levels [`ask_texture_drop`] takes: the bands are four, and the
/// coarsest stays.
const MOST_TEXTURE_DROP: u32 = 2;

/// The levels below the title's choice; read at every band the title
/// chooses.
pub fn texture_drop() -> u32 {
    TEXTURE_DROP.load(Relaxed) as u32
}

/// The levels below the title's choice for a texture the title put in
/// `band` (0 the coarsest, 3 the finest and nearest): the player's texture
/// detail, or the streaming pressure's where that asks for more
/// ([`Pressure`]). Called at every band the title chooses; the pressure is
/// stepped by the frame ([`pressure_tick`]), not here: the title chooses
/// bands only when it looks at a texture again, which may be seldom.
pub fn band_drop(band: u32) -> u32 {
    BAND_CALLS.fetch_add(1, Relaxed);
    texture_drop().max(adaptive_drop(PRESSURE_LEVEL.load(Relaxed) as u32, band))
}

/// Bands chosen since the start, for the pressure's periodic line.
static BAND_CALLS: AtomicU64 = AtomicU64::new(0);

/// The levels the streaming pressure `level` takes off a texture in `band`:
/// the farthest bands first, the nearest last, so what is in front of the
/// camera keeps its detail longest.
///
/// | level | bands 0-1 (far) | band 2 | band 3 (near) |
/// |-------|-----------------|--------|---------------|
/// | 0     | 0               | 0      | 0             |
/// | 1     | 1               | 0      | 0             |
/// | 2     | 1               | 1      | 0             |
/// | 3     | 2               | 1      | 1             |
/// | 4     | 2               | 2      | 2             |
pub(crate) fn adaptive_drop(level: u32, band: u32) -> u32 {
    let far = band <= 1;
    match level {
        0 => 0,
        1 => u32::from(far),
        2 => u32::from(band <= 2),
        3 => 1 + u32::from(far),
        _ => MOST_TEXTURE_DROP,
    }
}

/// The streaming pressure: how far the streamed textures are thinned below
/// the title's choice, by distance ([`adaptive_drop`]), so the title's
/// streamed pool and the card hold what is near and needed now.
///
/// The title's streaming is sized for a console's memory. On a small card
/// its pool fills, and the title then retries the loads refused at the
/// pool's budget without end: tens of millions of refusals a minute, each
/// under its pager's lock, the CPU spent on them and the refused models
/// (roads, faces) and their lighting left out. Thinning far textures
/// gives that room back to what is near, which the title then streams by its
/// own jobs; its own priorities and prefetch by motion stay its own.
///
/// Stepped once a frame: up one level after [`RAISE_FRAMES`] frames in a row
/// with refusals at the pool's budget or the card's use past its target;
/// down one after a calm of [`LOWER_FRAMES`] frames (no refusals, the card
/// under its target; the title keeps its pool full as a cache, so a full pool
/// that takes what it asks is calm: [`full_pool_calm`]), the calm
/// asked for doubling each time a lowering is undone soon after
/// ([`BOUNCE_FRAMES`]), up to [`MOST_BOUNCES`] doublings. A card with room
/// stays at level 0: nothing changes there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pressure {
    pub(crate) level: u32,
    /// Frames in a row under pressure, and calm.
    hot: u32,
    calm: u32,
    /// Lowerings undone soon after, which lengthen the calm asked for.
    bounces: u32,
    /// Frames since the last lowering (saturating).
    since_lower: u32,
}

/// One frame's figures for [`Pressure::step`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sample {
    /// Hand-outs refused at the pool's budget or for room since the last step.
    pub(crate) refused: u64,
    /// The pool's use in thousandths of what it could hold: its budget, or
    /// what the elastic one may rise to.
    pub(crate) pool_milli: u64,
    /// Whether a pool at [`POOL_FULL_MILLI`] holds the level, as before
    /// [`full_pool_calm`] (`CLANCY_STREAM_FULL_POOL_CALM=0`).
    pub(crate) full_holds: bool,
    /// The level the card's own use raises the pressure to ([`card_most`]):
    /// 0 while it is under the layer's target.
    pub(crate) card_most: u32,
}

pub(crate) const MOST_PRESSURE: u32 = 4;
/// The most the card past its target raises the pressure to (far and middle
/// bands thinned, the nearest whole).
const CARD_OVER_MOST: u32 = 2;

/// The level the card's use alone raises the pressure to: none under the
/// target; [`CARD_OVER_MOST`] past it; every level past the budget itself.
/// Past the budget the system moves the process's memory out to the
/// machine's RAM, and the frames that touch it then stall for seconds (8 GB
/// cards at high texture detail, and ones already a level down): blurred near
/// textures are the lesser harm there, and the level comes back down to
/// [`CARD_OVER_MOST`] once the use is under the budget again.
fn card_most(f: Option<Figures>) -> u32 {
    match f {
        Some(f) if f.used > f.budget => MOST_PRESSURE,
        Some(f) if f.used > f.target() => CARD_OVER_MOST,
        _ => 0,
    }
}
const RAISE_FRAMES: u32 = 8;
const LOWER_FRAMES: u32 = 450;
const BOUNCE_FRAMES: u32 = 300;
const MOST_BOUNCES: u32 = 3;
/// The pool is full at this many thousandths of what it could hold.
const POOL_FULL_MILLI: u64 = 950;

impl Default for Pressure {
    fn default() -> Self {
        Self::NEW
    }
}

impl Pressure {
    /// At level 0, with no lowering behind it.
    const NEW: Pressure = Pressure { level: 0, hot: 0, calm: 0, bounces: 0, since_lower: u32::MAX };

    /// Steps by one frame's figures; the new level if it changed.
    pub(crate) fn step(&mut self, s: Sample) -> Option<u32> {
        self.since_lower = self.since_lower.saturating_add(1);
        // The card past its target raises only to CARD_OVER_MOST and holds
        // there: much of its use is no streamed texture's (the runtime's,
        // the title's targets and geometry), and thinning the near ones for
        // it would leave them blurred for good. Refusals raise to the top, as
        // does the card past its budget ([`card_most`]).
        let card_pressed = self.level < s.card_most;
        let pressed = s.refused > 0 || card_pressed;
        if pressed {
            self.calm = 0;
            self.hot += 1;
            if self.hot >= RAISE_FRAMES && self.level < MOST_PRESSURE {
                self.hot = 0;
                if self.since_lower <= BOUNCE_FRAMES {
                    self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
                }
                self.level += 1;
                return Some(self.level);
            }
            return None;
        }
        self.hot = 0;
        // A full pool that takes what it asks is calm: the title keeps it full
        // as a cache, so holding for it kept the far textures thinned for the
        // rest of the run after one peak. Held only by the old rule.
        let full_holds = s.full_holds && s.pool_milli >= POOL_FULL_MILLI;
        if full_holds || (s.card_most > 0 && self.level <= s.card_most) {
            self.calm = 0;
            return None;
        }
        self.calm += 1;
        if self.level > 0 && self.calm >= LOWER_FRAMES << self.bounces {
            self.calm = 0;
            self.level -= 1;
            self.since_lower = 0;
            if self.level == 0 {
                self.bounces = self.bounces.saturating_sub(1);
            }
            return Some(self.level);
        }
        None
    }
}

/// [`Pressure::level`], read at every band.
static PRESSURE_LEVEL: AtomicU64 = AtomicU64::new(0);
/// The frame the pressure was last stepped in.
static PRESSURE_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
/// The pressure, the refusal counts (all, for the budget) at its last step, and
/// whether the pool's budget is still rising ([`Rise`]).
static PRESSURE: Mutex<(Pressure, [u64; 2], Rise)> = Mutex::new((Pressure::NEW, [0; 2], Rise::NEW));

/// Frames the pool's budget may stand still before a refusal at it counts as a
/// shortage again although the elastic budget could still rise ([`Rise`]).
const RISE_FRAMES: u32 = 30;

/// Whether the title's pool budget has actually risen of late. A refusal at the
/// budget is no shortage while the elastic budget rises for it (`crate::pager`
/// "The elastic budget"); one whose budget could rise by the card's figures but
/// does not (taken back, held by a pause, at a bound the figures do not show) is
/// one: an 8 GB card sat at its 3000 MB budget with millions of refusals a minute
/// and no pressure at all while the card had room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rise {
    /// The budget at the last step, and frames since it last rose.
    last: u64,
    still: u32,
}

impl Rise {
    pub(crate) const NEW: Rise = Rise { last: 0, still: 0 };

    /// Steps by the pool's `budget` this frame: whether it rose within the last
    /// [`RISE_FRAMES`] frames.
    pub(crate) fn step(&mut self, budget: u64) -> bool {
        self.still = if budget > self.last { 0 } else { self.still.saturating_add(1) };
        self.last = budget;
        self.still < RISE_FRAMES
    }
}

/// The refusals of a frame that count as a shortage: all of them (`refused`),
/// less those at the budget (`for_budget`) while the elastic budget may rise for
/// them (`grows`). Whether it has actually been rising (`rising`, [`Rise`]) is not
/// asked: counting the refusals at a budget that stood raised the pressure on a
/// card short of memory, and with it the drops and reads of textures (frames past
/// 50 ms nearly doubled, an RX 7800 XT held to a 6900 MB budget).
pub(crate) fn shortage(refused: u64, for_budget: u64, grows: bool, rising: bool) -> u64 {
    let _ = rising;
    if grows { refused.saturating_sub(for_budget) } else { refused }
}

/// Cards under this are small cards ([`small_card`]).
const SMALL_CARD: u64 = 10 << 30;

/// Whether the card is a small one (under [`SMALL_CARD`] of its own memory, or a `--card-budget`
/// under that, as the streamed memory's automatic budget takes it); `None` before the host is
/// made, or where its memory is not known.
pub(crate) fn small_card() -> Option<bool> {
    let memory = card_memory_of(crate::host::host_if_initialized()?.adapter_memory(), asked());
    (memory != 0).then_some(memory < SMALL_CARD)
}

/// The card's memory as a small card is told by: the card's own (`adapter`), or the launch's
/// budget (`named`, 0 for none) where it is lower or the card's is not known (0).
fn card_memory_of(adapter: u64, named: u64) -> u64 {
    if named != 0 && (adapter == 0 || named < adapter) { named } else { adapter }
}

/// A switch `name` that is on by default on a small card ([`small_card`]) and off on a larger
/// one; `0` or `1` says it for every card. Settled once the card is known (`false` before).
pub(crate) fn small_card_switch(name: &'static str, cell: &std::sync::OnceLock<bool>) -> bool {
    if let Some(&on) = cell.get() {
        return on;
    }
    let asked = std::env::var(name).ok().map(|v| v.trim().to_owned());
    let on = match asked.as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => match small_card() {
            Some(small) => small,
            None => return false,
        },
    };
    *cell.get_or_init(|| {
        tracing::info!(on, small_card = small_card(), "{name}");
        on
    })
}

/// Whether the streaming pressure may thin far textures past the card's target: on by default on
/// a small card, where it holds the card's use down at the price of less detail in far textures
/// (the user's choice for 8 GB cards), off on a larger one ([`small_card_switch`],
/// `CLANCY_STREAM_PRESSURE`). Off, the level stays 0 (the title's own detail); the elastic
/// budget and the summary line go on.
fn pressure_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    small_card_switch("CLANCY_STREAM_PRESSURE", &ON)
}

/// Whether a full streamed pool with no refusals and the card under its
/// target counts as calm, so the streaming pressure comes back down after
/// [`LOWER_FRAMES`] (`CLANCY_STREAM_FULL_POOL_CALM`, on unless `0`). Off, a
/// pool at [`POOL_FULL_MILLI`] of what it could hold holds the level, as
/// before: one peak then left the far textures thinned for the rest of the
/// run, the title keeping its pool full. Read once.
fn full_pool_calm() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let name = "CLANCY_STREAM_FULL_POOL_CALM";
        let on = std::env::var_os(name).is_none() || clancy_core::switch::on(name);
        tracing::info!(on, "streaming pressure: a full pool that takes what it asks counts as calm ({name})");
        on
    })
}

/// Steps the pressure once for the title's frame `frame`; called as the
/// frame begins (`crate::frame`). A second call for the same frame does
/// nothing.
pub(crate) fn pressure_tick(frame: u64) {
    let last = PRESSURE_FRAME.load(Relaxed);
    if last == frame || PRESSURE_FRAME.compare_exchange(last, frame, Relaxed, Relaxed).is_err() {
        return;
    }
    let Some((refused_total, used, budget)) = crate::pager::pressure_sample() else { return };
    let Ok(mut g) = PRESSURE.try_lock() else { return };
    let (p, seen, rise) = &mut *g;
    let refused = refused_total[0].saturating_sub(seen[0]);
    let for_budget = refused_total[1].saturating_sub(seen[1]);
    *seen = refused_total;
    let f = pressure_figures(figures(), clancy_shader::emit::host_is_amd_now());
    let card_most = card_most(f);
    // The elastic budget follows the pool's use down, so against the budget
    // alone the pool reads as full for good and the level never comes back
    // down; and a refusal the budget rises for is no shortage, as long as the
    // budget does rise.
    let (grows, roof) = f
        .and_then(|f| crate::pager::elastic_room(used, budget, f.used, texture_heap_room(), f.target()))
        .unwrap_or((false, budget));
    let short = shortage(refused, for_budget, grows, rise.step(budget));
    let pool_milli = if roof == 0 { 0 } else { (u128::from(used) * 1000 / u128::from(roof)) as u64 };
    if frame.is_multiple_of(SUMMARY_FRAMES) {
        summary(p.level, used, budget, refused);
    }
    if let Some(level) = pressure_on().then(|| p.step(Sample { refused: short, pool_milli, full_holds: !full_pool_calm(), card_most })).flatten() {
        PRESSURE_LEVEL.store(u64::from(level), Relaxed);
        tracing::info!(
            level,
            pool_mb = used >> 20,
            budget_mb = budget >> 20,
            refused,
            card_most,
            "streaming pressure: far streamed textures thinned to level {level} of {MOST_PRESSURE} (0: as the title \
             chooses); the nearest keep their detail longest"
        );
    }
    drop(g);
    // The pool's budget follows a new scene's demand while the card has room
    // (`crate::pager` "The elastic budget"), outside the pressure's lock.
    if let Some(f) = pressure_figures(figures(), clancy_shader::emit::host_is_amd_now()) {
        crate::pager::elastic_tick(f.used, texture_heap_room(), f.target());
    }
}

/// Free space in the texture heaps the pool's next textures are placed in,
/// less one heap (the allocator keeps one empty): room under the card's
/// target for the elastic budget (`crate::pager`).
fn texture_heap_room() -> u64 {
    crate::texheap::bytes().map_or(0, |[heaps, taken]| {
        heaps.saturating_sub(taken).saturating_sub(crate::texheap::block())
    })
}

/// Frames between two [`summary`] lines (about half a minute at 30).
const SUMMARY_FRAMES: u64 = 900;

/// The card's memory in one line, in every build: the use against the
/// budget and target, the streamed textures' heaps and what they hold, the
/// compaction (`crate::mips` `compact`), the pool and the pressure. The
/// figures a run on a small card is judged by.
fn summary(level: u32, pool: u64, pool_budget: u64, refused: u64) {
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else { return };
    let (heaps, taken) = crate::texheap::blocks()
        .zip(crate::texheap::bytes())
        .map_or((0, 0), |([_, pooled, all], [_, taken])| (pooled, taken.saturating_sub(all.saturating_sub(pooled))));
    let [moved, moved_bytes, dropped, no_room] = crate::mips::compacted();
    let a = crate::hostmem::now();
    let pools = a
        .largest(crate::hostmem::Place::Card)
        .iter()
        .map(|(pool, bytes)| format!("{pool:?} {}", mb(*bytes)))
        .collect::<Vec<_>>()
        .join(", ");
    let free = mb(a.free[crate::hostmem::Place::Card as usize]);
    // What waits for live lists before it goes (`crate::host::retire_as`, the hold of heaps):
    // objects and bytes now, the most bytes ever, bytes that waited since the start.
    let [held, held_bytes, held_peak, _, held_total] = crate::host::held_for_lists();
    let [by_kind, peak_by_kind] = crate::host::held_for_lists_by_kind();
    let (serial, oldest) = crate::descriptor::stage::list_watermark();
    tracing::info!(
        pools = %pools,
        free_in_layer_heaps_mb = free,
        card_mb = mb(f.used),
        budget_mb = mb(f.budget),
        target_mb = mb(f.target()),
        heaps_mb = mb(heaps),
        taken_mb = mb(taken),
        kept_mb = mb(crate::mips::kept_bytes()),
        moved,
        moved_mb = mb(moved_bytes),
        dropped,
        no_room,
        pool_mb = mb(pool),
        pool_budget_mb = mb(pool_budget),
        refused,
        level,
        // (Each host pipeline's code lies in the card's memory in no pool:
        // what the driver holds grows with them.)
        pipelines = { let [made, loaded, ..] = crate::pipeline::host_counts(); made + loaded },
        held_for_lists = held,
        held_for_lists_mb = mb(held_bytes),
        held_for_lists_peak_mb = mb(held_peak),
        held_for_lists_total_mb = mb(held_total),
        held_for_lists_by_kind_mb = %held_by_kind_text(&by_kind),
        held_for_lists_peak_by_kind_mb = %held_by_kind_text(&peak_by_kind),
        lists_since_oldest_live = lists_behind(serial, oldest),
        system_budget_mb = mb(f.system),
        "card memory summary"
    );
}

/// Bytes waiting for live lists by kind (`crate::host::held_for_lists_by_kind`) in MB, the kinds
/// with any; `none` where none has.
fn held_by_kind_text(bytes: &[u64; crate::host::RETIRING_KINDS]) -> String {
    let parts: Vec<String> = crate::host::Retiring::ALL
        .iter()
        .zip(bytes)
        .filter(|(_, b)| **b >= 1 << 20)
        .map(|((_, name), b)| format!("{name} {}", b >> 20))
        .collect();
    if parts.is_empty() { "none".to_owned() } else { parts.join(", ") }
}

/// Lists made since the oldest one still live (`crate::descriptor::stage::list_watermark`: the
/// next stamp `serial` and the oldest live one's, `u64::MAX` for none): how far back a list the
/// title keeps live holds what is let go after it. 0 with none live.
fn lists_behind(serial: u64, oldest: u64) -> u64 {
    if oldest == u64::MAX { 0 } else { serial.saturating_sub(oldest) }
}

// ---------------------------------------------------------------------------
// The minute's streaming figures, at INFO in every build: the session watch's
// minute line (`crate::sessionwatch`) ends with them, so a player's log shows
// whether textures wait for the pool's budget, for the pressure or for storage.

/// DirectStorage requests done since the start, of them failed, and their
/// nanoseconds from Submit to done in all ([`storage_request_done`]).
static STORAGE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// The title's texture upgrades a frame as its settings block holds it, and
/// whether it is the player's choice (bit 32); [`UPGRADES_UNREAD`] before the
/// first apply.
static UPGRADES: AtomicU64 = AtomicU64::new(UPGRADES_UNREAD);
const UPGRADES_UNREAD: u64 = u64::MAX;
/// The totals at the last minute's line: refusals, storage done, failed, ns.
static MINUTE_SEEN: Mutex<[u64; 4]> = Mutex::new([0; 4]);

/// A DirectStorage request ended, `ok` or not, `latency` after its Submit
/// (`clancy_hle` dstorage, on its worker).
pub fn storage_request_done(latency: Duration, ok: bool) {
    STORAGE[0].fetch_add(1, Relaxed);
    if !ok {
        STORAGE[1].fetch_add(1, Relaxed);
    }
    STORAGE[2].fetch_add(u64::try_from(latency.as_nanos()).unwrap_or(u64::MAX), Relaxed);
}

/// The title's texture upgrades a frame as its settings apply puts it in the
/// block (`clancy_hle` settings): `value`, the player's choice where `asked`,
/// else the title's own.
pub fn texture_upgrades_setting(value: u32, asked: bool) {
    UPGRADES.store(u64::from(value) | (u64::from(asked) << 32), Relaxed);
}

/// One minute of streaming, for its line ([`StreamMinute::text`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StreamMinute {
    pub(crate) pool: Option<crate::pager::PoolMinute>,
    /// Hand-outs refused in the minute.
    pub(crate) refused: u64,
    /// The pressure's level; `None` where it is off.
    pub(crate) level: Option<u32>,
    /// DirectStorage requests done in the minute, failed of them, and their mean
    /// time from Submit to done in ms.
    pub(crate) storage: [u64; 2],
    pub(crate) storage_ms: f64,
    /// The texture upgrades a frame, and whether the player chose it.
    pub(crate) upgrades: Option<(u32, bool)>,
}

impl StreamMinute {
    pub(crate) fn text(&self) -> String {
        let mb = |b: u64| b >> 20;
        let pool = self.pool.map_or_else(
            || "pool not open".to_owned(),
            |p| {
                let elastic = if p.base != 0 && p.most > p.base {
                    format!(", elastic {}-{}", mb(p.base), mb(p.most))
                } else {
                    String::new()
                };
                format!("pool {} of {} MB ({}{elastic})", mb(p.used), mb(p.budget), p.from)
            },
        );
        let level = self.level.map_or_else(|| "off".to_owned(), |l| format!("{l} of {MOST_PRESSURE}"));
        let failed = if self.storage[1] > 0 { format!(" ({} failed)", self.storage[1]) } else { String::new() };
        let upgrades = match self.upgrades {
            None => "not read".to_owned(),
            Some((v, true)) => format!("{v} (asked)"),
            Some((v, false)) => format!("{v} (the title's)"),
        };
        format!(
            "streaming: {pool}, {} refused this minute, pressure level {level}, DirectStorage {} requests done{failed} \
             at {:.1} ms mean from submit, texture upgrades a frame {upgrades}",
            self.refused, self.storage[0], self.storage_ms
        )
    }
}

/// The minute since the last call, for the session watch's minute line.
pub(crate) fn stream_minute() -> String {
    let pool = crate::pager::pool_minute();
    let now = [
        pool.map_or(0, |p| p.refused),
        STORAGE[0].load(Relaxed),
        STORAGE[1].load(Relaxed),
        STORAGE[2].load(Relaxed),
    ];
    let mut seen = MINUTE_SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let d: Vec<u64> = now.iter().zip(seen.iter()).map(|(n, s)| n.saturating_sub(*s)).collect();
    *seen = now;
    drop(seen);
    let upgrades = UPGRADES.load(Relaxed);
    StreamMinute {
        pool,
        refused: d[0],
        level: pressure_on().then(pressure_level),
        storage: [d[1], d[2]],
        storage_ms: if d[1] == 0 { 0.0 } else { d[3] as f64 / d[1] as f64 / 1e6 },
        upgrades: (upgrades != UPGRADES_UNREAD).then_some((upgrades as u32, upgrades >> 32 != 0)),
    }
    .text()
}

/// The streaming pressure's level now, for the menu and the panel.
pub fn pressure_level() -> u32 {
    PRESSURE_LEVEL.load(Relaxed) as u32
}

/// The title's band choice is the layer's: [`ask_texture_drop`] reaches it.
pub fn texture_drop_placed() {
    TEXTURE_DROP_PLACED.store(true, Relaxed);
}

/// The texture detail's line for the menu: empty when it takes effect.
pub fn texture_drop_status() -> String {
    if TEXTURE_DROP_PLACED.load(Relaxed) {
        String::new()
    } else {
        clancy_core::i18n::text("status.texture_drop_inactive").to_owned()
    }
}

/// Whether the streamed textures' heaps may grow by `bytes`: the use, with
/// what those heaps grew by since the frame's look, stays at or under the
/// target. With no figures, they may.
///
/// On AMD cards the copies of title memory allowed on the card since the
/// look ([`may_place`], [`PLACED_SINCE`]) count with them: the use is the
/// system's figure at the look, and a load makes many copies between two
/// looks, so the heaps grew past the target by them (8 GB cards). Other
/// cards go by the use and the heaps alone, as before.
pub(crate) fn may_grow(bytes: u64) -> bool {
    let (Some(f), at_look) = look() else { return true };
    let grown = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps.saturating_sub(at_look));
    let placed = if clancy_shader::emit::host_is_amd_now() { PLACED_SINCE.load(Relaxed) } else { 0 };
    stays_under(f.target(), [f.used, placed, grown, bytes])
}

/// Whether the parts together (the use, the copies placed and the heaps grown
/// since the look, and the bytes asked for) come to no more than `target`. A
/// total that does not fit in 64 bits is past any target.
fn stays_under(target: u64, parts: [u64; 4]) -> bool {
    parts.iter().try_fold(0u64, |total, &part| total.checked_add(part)).is_some_and(|total| total <= target)
}

/// The figures the streaming pressure and the elastic budget go by: on AMD
/// cards none where the system gave a budget of 0 (a reading some drivers
/// give at times), which read as a card past its budget and raised the
/// pressure to its top for nothing. The other readers keep the figures as
/// they are. Other cards keep them in every case, as before.
fn pressure_figures(f: Option<Figures>, amd: bool) -> Option<Figures> {
    if amd { f.filter(|f| f.budget != 0) } else { f }
}

/// Whether a copy of title memory of `bytes` may be made in the card's
/// memory instead of the PC's (`crate::shadow`): with it the use stays
/// under four fifths of the budget. Copies are made as the world loads,
/// before its textures and targets are on the card: the fifth is theirs.
/// With no figures, it may. What was allowed since the frame's look is
/// counted with the use: a load makes many copies between two looks.
///
/// For [`RESET_GRACE`] after a frame reset other than the first (the
/// upscaler or its quality changed in the game, [`frame_reset`]) the line is
/// the target instead, against the use at the reset: the title makes its
/// targets again while the old ones are still being let go, so for seconds the
/// use reads past four fifths of the budget, and every copy made then went to
/// the PC's memory for the rest of the run (31-33 fps before the change, 19
/// after, in a player's report). What is placed over the grace is counted against
/// that line from the reset on, so it holds the use the reset left under the
/// target. `CLANCY_PLACE_AT_RESET=0` keeps the four fifths throughout.
pub(crate) fn may_place(bytes: u64) -> bool {
    let Some(f) = figures() else { return true };
    if let Some(at_reset) = after_reset() {
        let (used, limit) = grace_line(f, at_reset);
        let may = reserve_placement(&PLACED_SINCE_RESET, used, limit, bytes);
        if may {
            PLACED_SINCE.fetch_add(bytes, Relaxed);
        }
        return may;
    }
    reserve_placement(&PLACED_SINCE, f.used, f.budget / 10 * 8, bytes)
}

/// How long [`may_place`] goes by the use at a frame reset ([`frame_reset`]).
const RESET_GRACE: Duration = Duration::from_secs(20);
/// The title's frame resets so far ([`frame_reset`]).
static RESETS: AtomicU64 = AtomicU64::new(0);
/// The last counted frame reset's time and the card's use then.
static GRACE: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
/// The bytes [`may_place`] allowed since the last counted frame reset.
static PLACED_SINCE_RESET: AtomicU64 = AtomicU64::new(0);

/// The use and the line [`may_place`] goes by in a grace after a frame reset
/// at a use of `at_reset`: the lower of the use now and then (the old targets
/// are being let go), against the target.
fn grace_line(f: Figures, at_reset: u64) -> (u64, u64) {
    (f.used.min(at_reset), f.target())
}

/// The title's frame reset begins (`crate::dlss::resetting`): the first is
/// the start, and after each later one [`may_place`] goes by the use at it
/// for [`RESET_GRACE`]. `CLANCY_PLACE_AT_RESET=0` turns that off.
pub(crate) fn frame_reset() {
    static OFF: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var("CLANCY_PLACE_AT_RESET").is_ok_and(|v| v.trim() == "0"));
    let n = RESETS.fetch_add(1, Relaxed) + 1;
    if n < 2 || *OFF {
        return;
    }
    // The last look's figures, the frame before the reset: no look from the
    // title's callback, and the use before the reset is the one wanted.
    let Some(f) = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner).figures else { return };
    PLACED_SINCE_RESET.store(0, Relaxed);
    *GRACE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((Instant::now(), f.used));
    tracing::info!(
        "card memory: frame reset {n} at a use of {} MB of a target of {} MB: for {} s copies of title memory are \
         placed on the card up to the target (CLANCY_PLACE_AT_RESET)",
        f.used >> 20,
        f.target() >> 20,
        RESET_GRACE.as_secs()
    );
}

/// The use at the last counted frame reset, while within [`RESET_GRACE`] of it.
fn after_reset() -> Option<u64> {
    if RESETS.load(Relaxed) < 2 {
        return None;
    }
    let g = GRACE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    g.and_then(|(at, used)| (at.elapsed() < RESET_GRACE).then_some(used))
}

fn reserve_placement(placed: &AtomicU64, used: u64, limit: u64, bytes: u64) -> bool {
    placed.fetch_update(Relaxed, Relaxed, |current| {
        let next = current.checked_add(bytes)?;
        (next <= limit.checked_sub(used)?).then_some(next)
    }).is_ok()
}

/// Whether the host copies of the title's alias pool share memory as the
/// title's resources share pages (`crate::poolheap`), as on the console:
/// on every card. Sharing saves memory and nothing else (the same
/// resources, the same barriers between those the title has share): with a
/// host copy each a 16 GB card held 11.9 GB in the world at native and
/// went past its budget when the title made its targets again; shared,
/// 9.9 GB at the same place (b2t1, share1). `CLANCY_ALIAS_SHARE=0` gives
/// each its own memory.
///
/// Off by default on every card (the user, 08/12): shared members left the water's edge dotted
/// on some cards even where the title shares all of their pages (an RX 9070 XT: gone only with
/// no sharing, and smoother, the player said; an RTX 3060 12 GB and an RTX 5060 8 GB had the
/// dots too). Against the sharing cards of 10 GB or more had (`CLANCY_ALIAS_SHARE_MIN=1`) it
/// costs nothing: the members' own memory came to the pool's 2.2 GB (4453 MB of textures and
/// copies against 4473 with the pool, same total card memory, frame times the same within
/// noise; sh-off/sh-on, RX 7800 XT, 1440p). Against 8 GB cards' (`0`: any page shared) about
/// 1.1 GB more at 1440p native, less with an upscaler; they went past their budget even shared
/// (1.5.1): `CLANCY_ALIAS_SHARE=1` turns sharing back on.
pub(crate) fn share_pool() -> bool {
    sharing() != Sharing::Apart
}

/// How the alias pool's members get card memory (`CLANCY_ALIAS_SHARE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sharing {
    /// `0`: each its own memory.
    Apart,
    /// `1`: shared as the title shares pages (`crate::poolheap`).
    Shared,
    /// Unset: each its own where that fits ([`apart_fits`]), shared where it does not, chosen
    /// at each layout (the title's targets made, and made again).
    Auto,
}

pub(crate) fn sharing() -> Sharing {
    static WAY: std::sync::LazyLock<Sharing> =
        std::sync::LazyLock::new(|| sharing_asked(std::env::var("CLANCY_ALIAS_SHARE").ok().as_deref()));
    *WAY
}

fn sharing_asked(var: Option<&str>) -> Sharing {
    match var.map(str::trim) {
        None => Sharing::Auto,
        Some("0") => Sharing::Apart,
        Some(_) => Sharing::Shared,
    }
}

/// The room [`apart_fits`] leaves past the members, the use and the stream: what the world
/// loads after the targets (its geometry, ray tracing structures, copies of title memory).
pub(crate) const APART_SLACK: u64 = 3 << 29;

/// Whether `bytes` more of card memory (the members' own, unshared) fit: the use now, them,
/// what the title may still stream ([`crate::pager::stream_left`]) and [`APART_SLACK`] under
/// the layer's target. No figures: they do not (shared, the safe side).
pub(crate) fn apart_fits(bytes: u64) -> bool {
    figures().is_some_and(|f| fits_apart(f, bytes, crate::pager::stream_left().unwrap_or(0)))
}

/// Cards whose budget is under this get [`APART_SLACK_SMALL`] in place of [`APART_SLACK`].
const APART_SMALL_UNDER: u64 = 9 << 30;

/// The room left on a card under [`APART_SMALL_UNDER`]. The choice is made at the start, before
/// the world: on an 8 GB card (RX 6600, 7147 MB target) the members' own 1571 MB fitted by 15 MB
/// with [`APART_SLACK`], then the world's geometry, textures, copies and ray tracing structures
/// (2.9 GB on such a card) took it past its budget for the whole session, at 13 fps where it
/// had 22; shared, the members take 593 MB.
const APART_SLACK_SMALL: u64 = 3 << 30;

/// The room [`fits_apart`] leaves on a card of these figures.
pub(crate) fn apart_slack(f: Figures) -> u64 {
    if f.budget < APART_SMALL_UNDER { APART_SLACK_SMALL } else { APART_SLACK }
}

fn fits_apart(f: Figures, bytes: u64, stream_left: u64) -> bool {
    f.used.saturating_add(bytes).saturating_add(stream_left).saturating_add(apart_slack(f)) <= f.target()
}

#[test]
fn the_wait_for_frees_ends_when_the_use_stands_or_at_its_most() {
    const MB: u64 = 1 << 20;
    let run = |seq: &[u64], most: usize| {
        let mut it = seq.iter().map(|&mb| mb * MB);
        settle_reads(|| it.next(), most).map(|(a, b, n)| (a / MB, b / MB, n))
    };
    // The old targets freed over three readings, then the use stands three in a row.
    assert_eq!(run(&[12555, 11800, 10400, 9400, 9405, 9398, 9401, 9000], 75), Some((12555, 9401, 7)));
    // Standing from the start: four readings.
    assert_eq!(run(&[9000, 9000, 9000, 9000, 1], 75), Some((9000, 9000, 4)));
    // Still falling at the most.
    assert_eq!(run(&[9000, 8000, 7000, 6000, 5000], 3), Some((9000, 7000, 3)));
    // The readings end: what was read.
    assert_eq!(run(&[9000, 8000], 75), Some((9000, 8000, 2)));
    // No figures.
    assert_eq!(run(&[], 75), None);
}

#[test]
fn sharing_is_chosen_unless_asked_for() {
    assert_eq!(sharing_asked(None), Sharing::Auto);
    assert_eq!(sharing_asked(Some("0")), Sharing::Apart);
    assert_eq!(sharing_asked(Some(" 1 ")), Sharing::Shared);
}

#[test]
fn members_go_apart_only_where_the_stream_and_the_slack_still_fit() {
    const GB: u64 = 1 << 30;
    // A 16 GB card early on: 2 GB used, 2.2 GB of members, 6 GB to stream.
    let big = Figures { budget: 15 * GB, system: 15 * GB, used: 2 * GB };
    assert!(fits_apart(big, 2 * GB + GB / 5, 6 * GB));
    // An 8 GB card at 1440p: 1 GB used, 2.2 GB of members, 2.4 GB to stream.
    let small = Figures { budget: 7 * GB + GB / 5, system: 7 * GB + GB / 5, used: GB };
    assert!(!fits_apart(small, 2 * GB + GB / 5, 2 * GB + 2 * GB / 5));
    // The same card with an upscaler, 0.6 GB of members: shared too, for the world's 3 GB.
    assert!(!fits_apart(small, 3 * GB / 5, 2 * GB + 2 * GB / 5));
    // The 8 GB card at the start: 1428 MB used, 1571 MB of members, 2597 MB to stream.
    const MB: u64 = 1 << 20;
    let start = Figures { budget: 7378 * MB, system: 7378 * MB, used: 1428 * MB };
    assert!(!fits_apart(start, 1571 * MB, 2597 * MB));
    // A 12 GB card keeps the slack it had: 1.4 GB used, 2 GB of members, 4.5 GB to stream.
    let mid = Figures { budget: 11475 * MB, system: 11475 * MB, used: 1400 * MB };
    assert_eq!(apart_slack(mid), APART_SLACK);
    assert!(fits_apart(mid, 2 * GB, 4608 * MB));
}

/// Whether the small host copies are packed into heaps they share
/// (`crate::copyheaps`): on every AMD card, and on any card whose budget is under
/// [`SHARE_UNDER`] ([`packs_on`]). A committed buffer of 64 KiB takes 256 KiB on
/// AMD's driver (about 430 MB more on an RX 6600 XT, upstream's measure), whatever
/// the card's size: on AMD by the user's choice (08/12), against this tree's rule of
/// no vendor-only paths; on another driver four copies in a heap of 256 KiB take what
/// four committed would. `CLANCY_PACK_COPIES=1` or `0` says it for the run, whatever the card.
pub(crate) fn pack_copies() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| match std::env::var("CLANCY_PACK_COPIES").as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            _ => None,
        });
    // By the first figures there are, and then for the run, as
    // [`share_pool`].
    static BY_CARD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ASKED.unwrap_or_else(|| match BY_CARD.get() {
        Some(&pack) => pack,
        None => figures().is_some_and(|f| {
            *BY_CARD.get_or_init(|| packs_on(crate::host::host().is_some_and(|h| h.is_amd()), f.budget))
        }),
    })
}

/// [`pack_copies`]' rule by the card: an AMD card's, or a budget under [`SHARE_UNDER`].
fn packs_on(amd: bool, budget: u64) -> bool {
    amd || budget < SHARE_UNDER
}

#[test]
fn copies_are_packed_on_amd_cards_and_on_any_card_under_ten_gb() {
    assert!(packs_on(true, 15 << 30));
    assert!(packs_on(true, 7_365 << 20));
    assert!(packs_on(false, 7_365 << 20));
    assert!(!packs_on(false, 15 << 30));
}

/// The budget under which the alias pool's host copies share memory
/// ([`share_pool`]): as a Series S, with a host copy each, the layer held
/// 9.4 to 9.7 GB on the card. (The system's budget is under the card's
/// size: a card of 10 GB has about 9.)
const SHARE_UNDER: u64 = 10 << 30;

/// The bytes [`may_place`] allowed since the last look at the system.
static PLACED_SINCE: AtomicU64 = AtomicU64::new(0);

// What was given up and what went past the target, since the last line.
const LOOKS: usize = 0;
const LOOKS_OVER: usize = 1;
/// Kept textures dropped for the target, and their bytes.
pub(crate) const KEPT_DROPPED: usize = 2;
pub(crate) const KEPT_DROPPED_BYTES: usize = 3;
/// Textures placed in a heap made past the target (no room in the heaps
/// there were), and textures larger than a heap, given one of their own.
pub(crate) const PAST_TARGET: usize = 4;
pub(crate) const OWN_HEAP: usize = 5;
/// Streamed textures placed; those of them placed on 4 KiB, and the bytes
/// that took less than the default alignment would have
/// (`crate::texheap`).
pub(crate) const PLACED: usize = 6;
pub(crate) const PLACED_SMALL: usize = 7;
pub(crate) const PLACED_SMALL_SAVED: usize = 8;
const COUNTS: usize = 9;

static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Counts `n` of `what` (one of the constants above).
pub(crate) fn add(what: usize, n: u64) {
    COUNT[what].fetch_add(n, Relaxed);
}

/// The budget's part of the account's line (`crate::hostmem` `line`), with
/// `kept` bytes of kept textures and the account `a`; the counts are since
/// the last call.
pub(crate) fn line(a: &crate::hostmem::Account, kept: u64) -> String {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].swap(0, Relaxed));
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else {
        return "; the card's budget: the system reports no figures, so nothing is bounded".to_owned();
    };
    let mut by = [0u64; CLASSES.len()];
    for (pool, bytes) in a.largest(crate::hostmem::Place::Card) {
        by[class(pool) as usize] += bytes;
    }
    // The kept textures are the streamed pool's cache; the heaps' free
    // space is nobody's.
    let kept = kept.min(by[Class::TitleDemand as usize]);
    by[Class::TitleDemand as usize] -= kept;
    by[Class::Cache as usize] += kept + a.free[crate::hostmem::Place::Card as usize];
    let named: u64 = by.iter().sum();
    by[Class::Required as usize] += f.used.saturating_sub(named);
    let classes = CLASSES.iter().map(|&(class, name)| format!("{name} {}", mb(by[class as usize]))).collect::<Vec<_>>().join(", ");
    let heaps = crate::texheap::blocks().map_or(String::new(), |[blocks, pooled, all]| {
        let taken = crate::texheap::bytes().map_or(0, |[_, taken]| taken.saturating_sub(all.saturating_sub(pooled)));
        let [moved, moved_bytes, kept, refused] = crate::mips::compacted();
        format!(
            "; the streamed textures' heaps: {blocks} of {} MB, {} MB of them taken, {} MB in heaps of one texture; \
             compacted since the start: {moved} textures moved ({} MB), {kept} kept ones dropped from sparse heaps, \
             {refused} moves with no room",
            mb(crate::texheap::block()),
            mb(taken),
            mb(all.saturating_sub(pooled)),
            mb(moved_bytes)
        ) + &crate::texheap::empty_since_line().map_or(String::new(), |[most, ceiling, oldest]| {
            format!(
                "; empty heaps kept: at most {} MB at a look since the last line, under a ceiling of {} MB now, \
                 the oldest empty for {} s",
                mb(most),
                mb(ceiling),
                oldest / 1000
            )
        })
    });
    format!(
        "; the card's budget: target {} of a budget of {}{}, the use {} it by {}; by class: {classes} (what no pool names \
         is with the required){heaps}; since the last line: {} of {} looks over the target, {} kept textures dropped for \
         it ({} MB), {} textures placed in a heap made past it, {} given a heap of their own; of {} streamed textures \
         placed {} on 4 KiB, {} MB less than at 64 KiB",
        mb(f.target()),
        mb(f.budget),
        if f.budget < f.system { " (--card-budget)" } else { "" },
        if f.used > f.target() { "over" } else { "under" },
        mb(f.used.abs_diff(f.target())),
        c[LOOKS_OVER],
        c[LOOKS],
        c[KEPT_DROPPED],
        mb(c[KEPT_DROPPED_BYTES]),
        c[PAST_TARGET],
        c[OWN_HEAP],
        c[PLACED],
        c[PLACED_SMALL],
        mb(c[PLACED_SMALL_SAVED]),
    )
}

#[cfg(test)]
mod spill_tests {
    use super::*;

    fn past(used: u64) -> Option<Figures> {
        Some(Figures { budget: 8 << 30, system: 8 << 30, used })
    }

    /// Twelve looks in a row past the budget: said once, a trim, then one every 30 looks
    /// while it lasts; a look under the budget starts the count again; other cards are not
    /// watched.
    #[test]
    fn spill_guard_trims_after_sustained_looks() {
        let card = 8 << 30;
        let mut g = SpillGuard::new();
        for _ in 1..SPILL_LOOKS {
            assert_eq!(g.observe(card, past(9 << 30)), SpillAction::default());
        }
        assert_eq!(g.observe(card, past(9 << 30)), SpillAction { warn: true, trim: true });
        for _ in 0..SPILL_COOLDOWN {
            assert_eq!(g.observe(card, past(9 << 30)), SpillAction::default());
        }
        assert_eq!(g.observe(card, past(9 << 30)), SpillAction { warn: false, trim: true });
        assert_eq!(g.observe(card, past(7 << 30)), SpillAction::default());
        for _ in 1..SPILL_LOOKS {
            assert_eq!(g.observe(card, past(9 << 30)), SpillAction::default());
        }
        assert!(!g.observe(card, past(9 << 30)).warn, "said once");
        let mut g = SpillGuard::new();
        for _ in 0..2 * SPILL_LOOKS {
            assert_eq!(g.observe(24 << 30, past(30 << 30)), SpillAction::default());
            assert_eq!(g.observe(6 << 30, past(9 << 30)), SpillAction::default());
        }
        assert_eq!(g.observe(card, None), SpillAction::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn a_look_is_read_with_its_own_room() {
        let word = AtomicU64::new(NO_FIGURES as u64);
        assert_eq!(read_room(&word), (0, None));
        publish_room(&word, Some(300 << 20));
        assert_eq!(read_room(&word), (1, Some(300 << 20)));
        // Rounded down to the pager's 64 KiB, never up past what was seen.
        publish_room(&word, Some((1 << 20) + 1));
        assert_eq!(read_room(&word), (2, Some(1 << 20)));
        publish_room(&word, None);
        assert_eq!(read_room(&word), (3, None));
        // More room than the word holds: the most it holds, still a room.
        publish_room(&word, Some(u64::MAX));
        assert_eq!(read_room(&word), (4, Some(u64::from(NO_FIGURES - 1) * ROOM_UNIT)));
        // The count wraps at 32 bits.
        word.store((0xFFFF_FFFF << 32) | u64::from(NO_FIGURES), Relaxed);
        publish_room(&word, Some(ROOM_UNIT));
        assert_eq!(read_room(&word), (0, Some(ROOM_UNIT)));
    }

    /// The room of the look with `count`, for the race test: a function of
    /// the count, so a read that pairs one look's count with another's room
    /// shows.
    fn room_of(count: u64) -> u64 {
        (count % 4093 + 1) * ROOM_UNIT
    }

    /// Review on #2203: a reader must never take one look's count with
    /// another look's room. A writer publishes looks whose room is a
    /// function of their count while readers on other threads check every
    /// read against it; one word leaves no state between a look's room and
    /// its count for a reader to fall into.
    #[test]
    fn a_reader_never_pairs_one_looks_count_with_anothers_room() {
        static WORD: AtomicU64 = AtomicU64::new(NO_FIGURES as u64);
        static DONE: AtomicBool = AtomicBool::new(false);
        // Every reader is running before the first look: a reader started after the last one
        // would read none, and the count of reads could be 0 on a busy machine.
        static STARTED: AtomicU64 = AtomicU64::new(0);
        let readers: Vec<_> = (0..3)
            .map(|_| {
                std::thread::spawn(|| {
                    STARTED.fetch_add(1, Relaxed);
                    let (mut reads, mut last) = (0u64, 0u64);
                    while !DONE.load(Relaxed) {
                        let (count, room) = read_room(&WORD);
                        if count == 0 {
                            assert_eq!(room, None, "before the first look");
                        } else {
                            assert_eq!(room, Some(room_of(count)), "look {count} read with another look's room");
                        }
                        assert!(count >= last, "a look read before one already read");
                        last = count;
                        reads += 1;
                    }
                    reads
                })
            })
            .collect();
        while STARTED.load(Relaxed) < 3 {
            std::hint::spin_loop();
        }
        for count in 1..=200_000 {
            publish_room(&WORD, Some(room_of(count)));
        }
        DONE.store(true, Relaxed);
        let reads: u64 = readers.into_iter().map(|r| r.join().expect("a reader held")).sum();
        assert!(reads > 0);
        assert_eq!(read_room(&WORD), (200_000, Some(room_of(200_000))));
    }
}

#[cfg(test)]
mod placement_budget_tests {
    use super::*;

    #[test]
    fn only_one_racing_request_can_take_the_last_bytes() {
        let placed = AtomicU64::new(0);
        let barrier = std::sync::Barrier::new(8);
        let winners = std::thread::scope(|s| {
            let workers: Vec<_> = (0..8).map(|_| s.spawn(|| {
                barrier.wait();
                reserve_placement(&placed, 16, 24, 8)
            })).collect();
            workers.into_iter().map(|w| usize::from(w.join().unwrap())).sum::<usize>()
        });
        assert_eq!(winners, 1);
        assert_eq!(placed.load(Relaxed), 8);
        assert!(!reserve_placement(&placed, 25, 24, 0));
        assert!(!reserve_placement(&placed, 0, u64::MAX, u64::MAX));
        assert_eq!(placed.load(Relaxed), 8);
    }

    const PRESSED: Sample = Sample { refused: 1000, pool_milli: 1000, full_holds: false, card_most: 0 };
    const CALM: Sample = Sample { refused: 0, pool_milli: 700, full_holds: false, card_most: 0 };

    fn run(p: &mut Pressure, s: Sample, frames: u32) -> Vec<u32> {
        (0..frames).filter_map(|_| p.step(s)).collect()
    }

    #[test]
    fn far_bands_are_thinned_first_and_the_nearest_last() {
        for level in 0..=MOST_PRESSURE {
            for band in 0..3 {
                assert!(adaptive_drop(level, band) >= adaptive_drop(level, band + 1), "level {level} band {band}");
            }
            if level < MOST_PRESSURE {
                for band in 0..=3 {
                    assert!(adaptive_drop(level, band) <= adaptive_drop(level + 1, band));
                }
            }
        }
        assert_eq!((0..=3).map(|b| adaptive_drop(0, b)).collect::<Vec<_>>(), [0, 0, 0, 0]);
        assert_eq!((0..=3).map(|b| adaptive_drop(1, b)).collect::<Vec<_>>(), [1, 1, 0, 0]);
        assert_eq!((0..=3).map(|b| adaptive_drop(MOST_PRESSURE, b)).collect::<Vec<_>>(), [2, 2, 2, 2]);
    }

    #[test]
    fn a_card_with_room_is_never_thinned() {
        let mut p = Pressure::default();
        assert!(run(&mut p, CALM, 10_000).is_empty());
        assert!(run(&mut p, Sample { refused: 0, pool_milli: 950, full_holds: false, card_most: 0 }, 10_000).is_empty());
        assert!(run(&mut p, Sample { refused: 0, pool_milli: 1000, full_holds: true, card_most: 0 }, 10_000).is_empty());
        assert_eq!(p.level, 0);
    }

    #[test]
    fn refusals_raise_fast_and_calm_lowers_slowly() {
        let mut p = Pressure::default();
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES * MOST_PRESSURE), [1, 2, 3, 4]);
        // Held at the most.
        assert!(run(&mut p, PRESSED, 1000).is_empty());
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES - 1), Vec::<u32>::new());
        assert_eq!(run(&mut p, CALM, 1), [3]);
        // The card past its target presses as refusals do.
        let mut q = Pressure::default();
        assert_eq!(run(&mut q, Sample { refused: 0, pool_milli: 500, full_holds: false, card_most: CARD_OVER_MOST }, RAISE_FRAMES), [1]);
    }

    /// The pool full but taking what it asks, the card under its target.
    const FULL: Sample = Sample { refused: 0, pool_milli: 1000, full_holds: false, card_most: 0 };

    #[test]
    fn a_full_pool_that_takes_what_it_asks_is_calm_and_lowers_to_zero() {
        let mut p = Pressure::default();
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES * MOST_PRESSURE), [1, 2, 3, 4]);
        for level in (0..MOST_PRESSURE).rev() {
            assert!(run(&mut p, FULL, LOWER_FRAMES - 1).is_empty(), "lowered early from {}", p.level);
            assert_eq!(run(&mut p, FULL, 1), [level]);
        }
        assert!(run(&mut p, FULL, 10_000).is_empty());
        assert_eq!(p.level, 0);
    }

    #[test]
    fn the_old_rule_holds_the_level_while_the_pool_is_full() {
        let held = Sample { full_holds: true, ..FULL };
        let mut p = Pressure::default();
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES * 2), [1, 2]);
        assert!(run(&mut p, held, 100_000).is_empty());
        assert_eq!(p.level, 2);
        // Under the full mark it lowers as any calm does.
        assert_eq!(run(&mut p, Sample { pool_milli: POOL_FULL_MILLI - 1, ..held }, LOWER_FRAMES), [1]);
        // A full pool's frame breaks the calm under the old rule only.
        let mut q = Pressure::default();
        run(&mut q, PRESSED, RAISE_FRAMES);
        run(&mut q, CALM, LOWER_FRAMES - 1);
        run(&mut q, held, 1);
        assert!(run(&mut q, CALM, LOWER_FRAMES - 1).is_empty());
        let mut r = Pressure::default();
        run(&mut r, PRESSED, RAISE_FRAMES);
        run(&mut r, CALM, LOWER_FRAMES - 1);
        assert_eq!(run(&mut r, FULL, 1), [0]);
    }

    #[test]
    fn a_full_pool_does_not_lower_the_card_past_its_target_below_its_most() {
        let over = Sample { card_most: CARD_OVER_MOST, ..FULL };
        let mut p = Pressure::default();
        assert_eq!(run(&mut p, over, 100_000), (1..=CARD_OVER_MOST).collect::<Vec<_>>());
        assert_eq!(p.level, CARD_OVER_MOST);
        // Refusals raise past it; a full pool then lowers back to the card's most, not below.
        assert_eq!(run(&mut p, Sample { refused: 5, ..over }, RAISE_FRAMES * 2), [3, 4]);
        assert_eq!(run(&mut p, over, 1_000_000).last(), Some(&CARD_OVER_MOST));
        assert_eq!(p.level, CARD_OVER_MOST);
    }

    #[test]
    fn a_small_cards_target_leaves_a_thirty_second_of_its_budget() {
        let f = |budget: u64| Figures { budget, system: budget, used: 0 };
        // A 6 GB laptop's budget: 5226 MB, the target 163 MB under it.
        assert_eq!(f(5226 << 20).target() >> 20, 5226 - 5226 / 32 - 1);
        // A small budget keeps the least margin.
        assert_eq!(f(4096 << 20).target(), (4096 - 160) << 20);
        // A large one a thirty-second.
        assert_eq!(f(16 << 30).target(), (16 << 30) - (512 << 20));
    }

    #[test]
    fn a_small_cards_margin_comes_off_its_budget_before_the_target() {
        const MB: u64 = 1 << 20;
        // An 8 GB card's budget of 7300 MB: 6575.9 MB with a margin of 512, 7071.9 without.
        assert_eq!(target_of(7300 * MB, 512 * MB) / MB, 6575);
        assert_eq!(target_of(7300 * MB, 0) / MB, 7071);
        assert_eq!(target_of(7300 * MB, 0), Figures { budget: 7300 * MB, system: 7300 * MB, used: 0 }.target());
        // A budget the margin would take under 2 GiB keeps its own.
        assert_eq!(target_of(2200 * MB, 512 * MB), target_of(2200 * MB, 0));
        assert_eq!(target_of(2560 * MB, 512 * MB) / MB, 2048 - 160);
        // The most asked: 2048 MB off a budget of 7300.
        assert_eq!(target_of(7300 * MB, 2048 * MB) / MB, 5087);
    }

    #[test]
    fn a_followed_budget_falls_as_the_systems_does() {
        const MB: u64 = 1 << 20;
        // A 16 GB card's system budget fell from 15,600 to 14,660 MB at the world's first
        // frames: a named 7178 falls by the same 940 MB.
        assert_eq!(followed(7178 * MB, 14_660 * MB, 15_600 * MB, 0) / MB, 6238);
        // Back up as the system's comes back; never past the named one.
        assert_eq!(followed(7178 * MB, 15_600 * MB, 15_600 * MB, 0), 7178 * MB);
        assert_eq!(followed(7178 * MB, 15_900 * MB, 15_600 * MB, 0), 7178 * MB);
        // The fixed fall comes on top.
        assert_eq!(followed(7178 * MB, 15_600 * MB, 15_600 * MB, 700 * MB) / MB, 6478);
        assert_eq!(followed(7178 * MB, 14_660 * MB, 15_600 * MB, 700 * MB) / MB, 5538);
        // Never under half the named budget.
        assert_eq!(followed(7178 * MB, 4_000 * MB, 15_600 * MB, 4096 * MB), 7178 * MB / 2);
    }

    #[test]
    fn the_lists_behind_the_oldest_live_one_are_counted() {
        assert_eq!(lists_behind(120, u64::MAX), 0);
        assert_eq!(lists_behind(120, 100), 20);
        assert_eq!(lists_behind(120, 120), 0);
        assert_eq!(lists_behind(100, 120), 0);
    }

    #[test]
    fn held_memory_is_said_by_kind_in_the_kinds_order() {
        use crate::host::{RETIRING_KINDS, Retiring};
        for (i, (kind, _)) in Retiring::ALL.iter().enumerate() {
            assert_eq!(*kind as usize, i);
        }
        const MB: u64 = 1 << 20;
        assert_eq!(held_by_kind_text(&[0; RETIRING_KINDS]), "none");
        // Under 1 MB is left out.
        assert_eq!(held_by_kind_text(&[0, 5 * MB, 1000, 0, 300 * MB, 2 * MB]), "textures 5, rt structures 300, rt prebuilt 2");
    }

    #[test]
    fn a_small_cards_margin_is_off_unless_a_number_is_set() {
        const MB: u64 = 1 << 20;
        let gb8 = 8192 * MB;
        // Off by default: unset, empty, a word or 0 give today's target.
        assert_eq!(small_margin_for(gb8, None), 0);
        assert_eq!(small_margin_for(gb8, Some("")), 0);
        assert_eq!(small_margin_for(gb8, Some("on")), 0);
        assert_eq!(small_margin_for(gb8, Some("-512")), 0);
        assert_eq!(small_margin_for(gb8, Some("0")), 0);
        // A number turns it on, at most 2048 MB.
        assert_eq!(small_margin_for(gb8, Some("512")), 512 * MB);
        assert_eq!(small_margin_for(gb8, Some(" 300 ")), 300 * MB);
        assert_eq!(small_margin_for(gb8, Some("9999")), 2048 * MB);
        assert_eq!(small_margin_for(gb8, Some("18446744073709551615")), 2048 * MB);
        assert_eq!(small_margin_for(8999 * MB, Some("512")), 512 * MB);
        // 10, 12 and 16 GB cards, and a card whose memory is not known: none, whatever is asked.
        assert_eq!(small_margin_for(9000 * MB, Some("512")), 0);
        assert_eq!(small_margin_for(12 << 30, Some("512")), 0);
        assert_eq!(small_margin_for(16 << 30, None), 0);
        assert_eq!(small_margin_for(0, Some("512")), 0);
    }

    #[test]
    fn the_margins_line_says_what_was_set_and_why_none() {
        const MB: u64 = 1 << 20;
        assert_eq!(
            margin_line("512", 512 * MB, 8192 * MB),
            "card memory: CLANCY_VRAM_MARGIN_MB=512: a small card's margin of 512 MB comes off the budget before the \
             target (8192 MB of the card's own)"
        );
        assert_eq!(
            margin_line("512", 0, 12288 * MB),
            "card memory: CLANCY_VRAM_MARGIN_MB=512: no margin, the card has 12288 MB of its own, not under 9000 MB"
        );
        assert_eq!(
            margin_line("on", 0, 8192 * MB),
            "card memory: CLANCY_VRAM_MARGIN_MB=on: no margin (a number of MB turns it on)"
        );
    }

    #[test]
    fn heap_growth_counts_the_copies_placed_since_the_look() {
        assert!(stays_under(100, [70, 10, 15, 5]));
        assert!(!stays_under(100, [70, 10, 15, 6]));
        assert!(stays_under(100, [70, 0, 15, 6]));
        // No sum wraps.
        assert!(!stays_under(u64::MAX, [u64::MAX, 1, 0, 1]));
        assert!(!stays_under(100, [u64::MAX, u64::MAX, u64::MAX, u64::MAX]));
    }

    #[test]
    fn a_zero_budget_gives_no_pressure_on_amd_cards_only() {
        let zero = Figures { budget: 0, system: 0, used: 4 << 30 };
        assert!(pressure_figures(Some(zero), true).is_none());
        // Elsewhere as before: past its budget, every level.
        assert_eq!(card_most(pressure_figures(Some(zero), false)), MOST_PRESSURE);
        assert_eq!(card_most(pressure_figures(Some(zero), true)), 0);
        let real = Figures { budget: 3 << 30, system: 3 << 30, ..zero };
        assert!(pressure_figures(Some(real), true).is_some_and(|f| f.used > f.target()));
        assert!(pressure_figures(None, true).is_none());
    }

    #[test]
    fn copies_after_a_frame_reset_go_by_the_use_at_it_up_to_the_target() {
        let f = Figures { budget: 8 << 30, system: 8 << 30, used: 7 << 30 };
        // The use read past four fifths while the old targets are let go: the
        // use at the reset holds, against the target.
        assert_eq!(grace_line(f, 6 << 30), (6 << 30, f.target()));
        // A use that fell under the one at the reset is the one gone by.
        assert_eq!(grace_line(f, 7 << 30 | 1), (7 << 30, f.target()));
        // What is placed over the grace is counted from the reset on.
        let placed = AtomicU64::new(0);
        let (used, limit) = grace_line(f, 6 << 30);
        let room = limit - used;
        assert!(reserve_placement(&placed, used, limit, room - (1 << 20)));
        assert!(!reserve_placement(&placed, used, limit, 2 << 20));
        assert!(reserve_placement(&placed, used, limit, 1 << 20));
    }

    #[test]
    fn the_card_past_its_target_thins_far_bands_only_and_holds() {
        const OVER: Sample = Sample { refused: 0, pool_milli: 500, full_holds: false, card_most: CARD_OVER_MOST };
        let mut p = Pressure::default();
        // Raised to the card's most and held there, however long.
        assert_eq!(run(&mut p, OVER, 100_000), (1..=CARD_OVER_MOST).collect::<Vec<_>>());
        // Refusals raise past it; the card past its target alone then
        // lowers back to its most, not below.
        let hot = Sample { refused: 5, pool_milli: 1000, full_holds: false, card_most: CARD_OVER_MOST };
        assert_eq!(run(&mut p, hot, RAISE_FRAMES * 2), [3, 4]);
        let levels = run(&mut p, OVER, 1_000_000);
        assert_eq!(levels.last(), Some(&CARD_OVER_MOST));
        assert!(levels.iter().all(|&l| l >= CARD_OVER_MOST));
    }

    #[test]
    fn the_card_past_its_budget_thins_every_band_until_it_is_back_under() {
        let f = |used: u64| Some(Figures { budget: 8 << 30, system: 8 << 30, used });
        assert_eq!(card_most(None), 0);
        assert_eq!(card_most(f(7 << 30)), 0);
        assert_eq!(card_most(f((8 << 30) - (100 << 20))), CARD_OVER_MOST);
        assert_eq!(card_most(f(8 << 30)), CARD_OVER_MOST);
        assert_eq!(card_most(f((8 << 30) + 1)), MOST_PRESSURE);
        let past_budget = Sample { refused: 0, pool_milli: 500, full_holds: false, card_most: MOST_PRESSURE };
        let past_target = Sample { refused: 0, pool_milli: 500, full_holds: false, card_most: CARD_OVER_MOST };
        let mut p = Pressure::default();
        // Every level, the nearest band too, and held there however long.
        assert_eq!(run(&mut p, past_budget, 100_000), (1..=MOST_PRESSURE).collect::<Vec<_>>());
        // Under the budget but past the target: back down to the target's most, held.
        let levels = run(&mut p, past_target, 1_000_000);
        assert_eq!(levels, (CARD_OVER_MOST..MOST_PRESSURE).rev().collect::<Vec<_>>());
        // Under the target: down to the title's own detail.
        assert_eq!(run(&mut p, CALM, 1_000_000).last(), Some(&0));
    }

    #[test]
    fn the_minutes_streaming_figures_are_one_line() {
        const MB: u64 = 1 << 20;
        let pool = crate::pager::PoolMinute {
            used: 2999 * MB,
            budget: 3064 * MB,
            from: "automatic for this card's memory",
            base: 3000 * MB,
            most: 3977 * MB,
            refused: 0,
        };
        let m = StreamMinute {
            pool: Some(pool),
            refused: 13_072_305,
            level: Some(2),
            storage: [51_234, 0],
            storage_ms: 3.42,
            upgrades: Some((5, false)),
        };
        let line = m.text();
        assert_eq!(
            line,
            "streaming: pool 2999 of 3064 MB (automatic for this card's memory, elastic 3000-3977), 13072305 refused \
             this minute, pressure level 2 of 4, DirectStorage 51234 requests done at 3.4 ms mean from submit, texture \
             upgrades a frame 5 (the title's)"
        );
        assert!(!line.contains('\n'));
        let m = StreamMinute { pool: None, level: None, storage: [10, 2], upgrades: None, ..m };
        let line = m.text();
        assert!(line.starts_with("streaming: pool not open, "), "{line}");
        assert!(line.contains("pressure level off"), "{line}");
        assert!(line.contains("10 requests done (2 failed)"), "{line}");
        assert!(line.ends_with("texture upgrades a frame not read"), "{line}");
        let m = StreamMinute { pool: Some(crate::pager::PoolMinute { base: 0, most: 0, ..pool }), upgrades: Some((20, true)), ..m };
        let line = m.text();
        assert!(line.contains("(automatic for this card's memory), "), "{line}");
        assert!(line.ends_with("texture upgrades a frame 20 (asked)"), "{line}");
    }

    /// Refusals at a budget that could rise by the card's figures are no shortage
    /// while it does rise; with the budget standing still they are, and they raise
    /// the pressure.
    #[test]
    fn refusals_at_the_budget_are_no_shortage_while_it_may_grow() {
        const MB: u64 = 1 << 20;
        let frames = |rising_budget: bool| {
            let (mut p, mut rise) = (Pressure::default(), Rise::NEW);
            let mut budget = 3000 * MB;
            let mut raised = Vec::new();
            for _ in 0..(RISE_FRAMES + RAISE_FRAMES * 2) {
                if rising_budget {
                    budget += 32 * MB;
                }
                let refused = shortage(5000, 5000, true, rise.step(budget));
                raised.extend(p.step(Sample { refused, pool_milli: 1000, full_holds: false, card_most: 0 }));
            }
            raised
        };
        // The elastic budget rises a step a frame: nothing is short.
        assert!(frames(true).is_empty());
        // It stands at 3000 MB: the refusals at the budget still count for nothing.
        assert!(frames(false).is_empty());
        // Refusals for room count whatever the budget does.
        assert_eq!(shortage(10, 4, true, true), 6);
        assert_eq!(shortage(10, 4, false, true), 10);
        assert_eq!(shortage(10, 4, true, false), 6);
    }

    #[test]
    fn a_lowering_undone_soon_after_asks_for_a_longer_calm() {
        let mut p = Pressure::default();
        run(&mut p, PRESSED, RAISE_FRAMES * 2);
        assert_eq!(p.level, 2);
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES), [1]);
        // Pressed again at once: a bounce.
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES), [2]);
        assert_eq!(p.bounces, 1);
        assert!(run(&mut p, CALM, LOWER_FRAMES * 2 - 1).is_empty());
        assert_eq!(run(&mut p, CALM, 1), [1]);
        // Bounces are bounded.
        for _ in 0..10 {
            run(&mut p, PRESSED, RAISE_FRAMES);
            run(&mut p, CALM, LOWER_FRAMES << MOST_BOUNCES);
        }
        assert!(p.bounces <= MOST_BOUNCES);
    }
}

#[cfg(test)]
mod spare_tests {
    use super::*;

    const GB: u64 = 1 << 30;
    const MB: u64 = 1 << 20;
    const BLOCK: u64 = 32 * MB;

    fn figures(budget: u64, used: u64) -> Option<Figures> {
        Some(Figures { budget, system: budget, used })
    }

    fn target(budget: u64) -> u64 {
        figures(budget, 0).unwrap().target()
    }

    #[test]
    fn the_ceiling_is_half_the_room_and_at_most_a_gigabyte() {
        assert_eq!(spare_bytes(figures(8 * GB, 6 * GB), 0, BLOCK), (target(8 * GB) - 6 * GB) / 2);
        assert_eq!(spare_bytes(figures(16 * GB, 4 * GB), 0, BLOCK), SPARE_MOST);
    }

    #[test]
    fn at_the_target_or_with_no_figures_two_heaps_are_kept() {
        for budget in [4 * GB, 8 * GB, 16 * GB] {
            for used in [target(budget), budget, 2 * budget] {
                assert_eq!(spare_bytes(figures(budget, used), 0, BLOCK), 2 * BLOCK);
            }
        }
        assert_eq!(spare_bytes(None, GB, 16 * MB), 32 * MB);
    }

    #[test]
    fn the_heaps_kept_do_not_shrink_their_own_ceiling() {
        let without = spare_bytes(figures(8 * GB, 6 * GB), 0, BLOCK);
        assert_eq!(spare_bytes(figures(8 * GB, 6 * GB + without), without, BLOCK), without);
    }

    /// With the heaps kept at the ceiling, the use stays under the target
    /// wherever half the room is more than two heaps.
    #[test]
    fn heaps_kept_at_the_ceiling_leave_the_use_under_the_target() {
        for budget in [4 * GB, 8 * GB, 16 * GB] {
            for other in (0..=target(budget)).step_by(32 << 20) {
                let kept = spare_bytes(figures(budget, other), 0, BLOCK);
                if (target(budget) - other) / 2 >= 2 * BLOCK {
                    assert!(other + kept <= target(budget), "{} GiB, {} MB besides", budget / GB, other / MB);
                }
            }
        }
    }
}

#[cfg(test)]
mod reserve_tests {
    use super::*;

    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;

    #[test]
    fn small_discrete_cards_reserve_by_default_and_larger_ones_do_not() {
        // The memory DXGI gives for 4, 6 and 8 GB cards, a 10 GB card that gives a little
        // under 10 GiB, and the 8 GB simulation on a 16 GB card.
        for memory in [4 * GB, 6 * GB, 8176 * MB, 8 * GB, 10_067 * MB, card_memory_of(16 * GB, 7178 * MB)] {
            assert!(reserve_for(None, Some(false), memory), "{} MB", memory >> 20);
            assert!(reserve_for(Some(" "), Some(false), memory), "{} MB", memory >> 20);
        }
        // 10 GiB and over: 11, 12, 16 and 24 GB cards, and a --card-budget over the card's.
        for memory in [10 * GB, 11 * GB, 12 * GB, 16 * GB, 24 * GB, card_memory_of(16 * GB, 20 * GB)] {
            assert!(!reserve_for(None, Some(false), memory), "{} MB", memory >> 20);
        }
        // A card whose memory is not known, or not known to be its own: none by default.
        assert!(!reserve_for(None, Some(false), 0));
        assert!(!reserve_for(None, None, 8 * GB));
    }

    #[test]
    fn the_switch_turns_it_off_on_a_small_card_and_on_on_a_large_one_never_on_an_integrated_gpu() {
        assert!(!reserve_for(Some("0"), Some(false), 8 * GB));
        assert!(!reserve_for(Some(" 0 "), Some(false), card_memory_of(16 * GB, 7178 * MB)));
        assert!(reserve_for(Some("1"), Some(false), 16 * GB));
        assert!(reserve_for(Some("1"), None, 16 * GB));
        // An integrated GPU's memory is the PC's: never, whatever is asked.
        assert!(!reserve_for(None, Some(true), 512 * MB));
        assert!(!reserve_for(Some("1"), Some(true), 512 * MB));
        // The other switch words, and any other word as the default.
        assert!(!reserve_for(Some("Off"), Some(false), 8 * GB));
        assert!(reserve_for(Some("on"), Some(false), 16 * GB));
        assert!(reserve_for(Some("auto"), Some(false), 8 * GB));
        assert!(!reserve_for(Some("auto"), Some(false), 16 * GB));
    }

    #[test]
    fn the_card_memory_is_the_launchs_budget_where_lower() {
        assert_eq!(card_memory_of(16 * GB, 0), 16 * GB);
        assert_eq!(card_memory_of(16 * GB, 7178 * MB), 7178 * MB);
        assert_eq!(card_memory_of(8 * GB, 12 * GB), 8 * GB);
        assert_eq!(card_memory_of(0, 7178 * MB), 7178 * MB);
        assert_eq!(card_memory_of(0, 0), 0);
    }

    #[test]
    fn the_reservation_is_the_layers_budget_at_most_what_the_system_can_reserve() {
        // A real 8 GB card: the budget, or less where the system can reserve less.
        assert_eq!(reserve_target(7300 * MB, 0, 7300 * MB), 7300 * MB);
        assert_eq!(reserve_target(3900 * MB, 0, 7300 * MB), 3900 * MB);
        // The simulation: the launch's 7178 MB, not the 16 GB card's budget.
        assert_eq!(reserve_target(15_000 * MB, 0, 7178 * MB), 7178 * MB);
        // Room counted net of what is held does not take it down; still at most the budget.
        assert_eq!(reserve_target(100 * MB, 3900 * MB, 7300 * MB), 3900 * MB);
        assert_eq!(reserve_target(100 * MB, 7300 * MB, 7000 * MB), 7000 * MB);
        assert_eq!(reserve_target(0, 0, 7300 * MB), 0);
    }

    #[test]
    fn the_reservation_is_set_again_on_a_change_of_32_mb_or_when_the_system_holds_less() {
        // The first.
        assert!(reserve_due(7178 * MB, None, 0));
        // Nothing to reserve: what is held stays.
        assert!(!reserve_due(0, None, 0));
        assert!(!reserve_due(0, Some(7178 * MB), 7178 * MB));
        // Held, moved by less than 32 MB either way.
        assert!(!reserve_due(7178 * MB, Some(7178 * MB), 7178 * MB));
        assert!(!reserve_due(7200 * MB, Some(7178 * MB), 7178 * MB));
        assert!(!reserve_due(7150 * MB, Some(7178 * MB), 7178 * MB));
        // Moved by 32 MB or more.
        assert!(reserve_due(7210 * MB, Some(7178 * MB), 7178 * MB));
        assert!(reserve_due(7146 * MB, Some(7178 * MB), 7178 * MB));
        // The system holds 32 MB or more less than the target.
        assert!(reserve_due(7178 * MB, Some(7178 * MB), 7146 * MB - 1));
        assert!(!reserve_due(7178 * MB, Some(7178 * MB), 7146 * MB));
    }

    #[test]
    fn the_reservations_line_says_what_was_asked_and_what_the_system_holds() {
        assert_eq!(
            reserve_line(7178 * MB, 7178 * MB, 8100 * MB, 7178 * MB, 15_800 * MB, 0),
            "card memory: 7178 MB of the card's own reserved for this process (CLANCY_VRAM_RESERVE): asked 7178 MB, \
             the system could reserve 8100 MB, budget 7178 MB (the system's 15800 MB), held before 0 MB"
        );
    }
}
