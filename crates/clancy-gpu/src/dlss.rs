//! NVIDIA DLSS or AMD FSR in place of the title's FidelityFX upscaler
//! (on by default; `CLANCY_UPSCALER=off` leaves the title as it is).
//!
//! The title calls FidelityFX through four imports of
//! `amd_fidelityfx_loader_xbox.dll`; `apps/clancy` puts [`create_context`],
//! [`destroy_context`], [`query`] and [`dispatch`] in their slots, so the
//! console's FidelityFX code never runs. The descriptions are FidelityFX's
//! public API (`ffx_api.h`, `ffx_upscale.h`): a context is an object of
//! ours, made for DLSS or for FSR ([`crate::fsr`]) as the upscaler taken
//! when the title makes it. On a DLSS context the jitter queries are
//! answered as FSR answers them, and a dispatch is a DLSS evaluation
//! recorded into the title's host list where the dispatch stands; on an
//! FSR context both are AMD's runtime's. The title picks the FidelityFX path
//! only on a Series S; `apps/clancy` detours its pick, after [`prepare`]
//! or [`crate::fsr::prepare`] said one of the two is ready.
//!
//! DittoSR ([`DITTO`]) is a third answer, on the FSR path with its own
//! FidelityFX runtime ([`crate::ffx::Library::Ditto`]).
//!
//! Which upscaler answers (the title's own, DLSS or FSR), and at what part
//! of the output size the title renders for DLSS or FSR, is asked for at any
//! time ([`ask_upscaler`], [`ask_scale`]: the layer's settings) and taken up
//! where the title takes up its own
//! settings: at its start and at its frame reset, which makes the
//! render-size targets, the upscaler and its context again from sizes it
//! asks for anew: every reset
//! destroys the title's FidelityFX context and makes it again (its callback
//! 18, "FidelityFX upscaler (FSR)"), so a change between DLSS and FSR is
//! a context of the other kind. The reset's
//! callback that sets those sizes is detoured ([`resetting`]) and what is
//! asked is taken there, so every size the reset reads is the new one and
//! none read before it is; outside a reset the title is answered as it was
//! at the last. A change asks the title for the reset by the request its
//! own settings raise, on the title's render thread as it begins a frame
//! ([`render_frame_begins`]). The thread matters: the render thread tests
//! the request twice at a frame's end, before and after it lets the update
//! thread go on. A reset found at the first test runs while the update
//! thread waits; one found only at the second runs while the update thread
//! builds the next frame, which is then recorded with pointers the reset
//! freed (the cascade shadows' shader instance, for one). Raised on the
//! render thread at its frame's begin, the request is there at the first test.
//!
//! A change between DLSS, FSR and DittoSR that keeps the render size takes
//! no frame reset ([`in_place`], `CLANCY_UPSCALER_LIVE`): what the title is
//! answered with changes at the render thread's frame begin, and each
//! context of the title's makes the new upscaler's side at its next
//! dispatch ([`Context::follow`]), whose history starts there. The title
//! keeps its targets, its sizes and its context; nothing of it is made
//! again. A change to or from the title's own upscaler, or of the render
//! size, still takes the reset, asked for only while the title is steady
//! ([`unsteady`]: no reset running, forced or held off, the pass's render
//! target and effect there, the title in play), and the reset's pass
//! callback is not run with what it reads null ([`pass_states_may_remake`]).
//!
//! NGX is called by function pointer from the driver's core library
//! (`_nvngx.dll`), not linked: nothing of NVIDIA's is part of this program.
//! Its parameter maps are a C++ interface, called through its table of
//! virtual functions, whose layout is checked at start ([`Layout`]).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

use crate::object::This;

/// The title's upscaler is answered by DLSS or FSR where the host has one
/// (checked when the title loads; with neither, the title keeps its own).
/// `CLANCY_UPSCALER=off` (or `0`, its number) leaves the title's own, unhooked.
pub fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| wanted_for(std::env::var("CLANCY_UPSCALER").ok().as_deref()))
}

/// [`wanted`] for the variable's value: every value but `off` or `0`, the
/// settings' off by its text or its number (`clancy_hle::settings`).
fn wanted_for(value: Option<&str>) -> bool {
    value.is_none_or(|v| {
        let v = v.trim();
        !(v.eq_ignore_ascii_case("off") || v == "0")
    })
}

#[cfg(test)]
mod wanted_tests {
    use super::wanted_for;

    #[test]
    fn upscaler_off_by_text_or_number_is_unhooked() {
        assert!(wanted_for(None));
        for off in ["off", " OFF ", "0", " 0 "] {
            assert!(!wanted_for(Some(off)), "{off:?}");
        }
        for on in ["dlss", "fsr", "dittosr", "1", "2", "3", ""] {
            assert!(wanted_for(Some(on)), "{on:?}");
        }
    }
}

/// The upscalers: the title's own (TAA2), DLSS, FSR.
pub const OWN: u32 = 0;
pub const DLSS: u32 = 1;
pub const FSR: u32 = 2;
pub const DITTO: u32 = 3;
/// Asked for: the default ([`ask_upscaler`]).
const DEFAULT: u32 = u32::MAX;

/// What is asked for: the upscaler, and the render size as a part of the
/// output size (an `f32`'s bits).
static ASKED_UPSCALER: AtomicU32 = AtomicU32::new(DEFAULT);
static ASKED_SCALE: AtomicU32 = AtomicU32::new(0x3F00_0000);

/// What the title is answered with: the scale's bits, the upscaler above
/// them ([`UPSCALER_SHIFT`]); nothing until the title first asks.
static TAKEN: AtomicU64 = AtomicU64::new(NOT_TAKEN);
const NOT_TAKEN: u64 = u64::MAX;
const UPSCALER_SHIFT: u32 = 32;

/// Why DLSS and FSR, by their number less one, cannot answer in this run.
static MISSING: [OnceLock<String>; 3] = [const { OnceLock::new() }; 3];

/// The title's request for its frame reset (`g_frame_reset_request`, a
/// byte), as an address; 0 where the reset is not hooked, and what is asked
/// later than the start is then for the next start.
static RESET_REQUEST: AtomicUsize = AtomicUsize::new(0);

/// The title's render thread tells its frames' begins
/// ([`render_frame_begins`]); without them the request is not raised.
static RENDER_THREAD: AtomicBool = AtomicBool::new(false);

/// Why neither DLSS nor FSR answers in this run, where neither can.
static NOT_USED: OnceLock<String> = OnceLock::new();

/// Both sides of the title's render size are multiples of this: it makes
/// targets of a half, a quarter and a sixteenth of the size rounding down
/// and counts the 16-pixel tiles they hold rounding up.
const GRID: i32 = 16;

/// The most [`GRID`] tiles one side of the render size may hold. The
/// title's tiled lighting packs a tile's position as `row << 8 | column`
/// and never masks the column, so column 256 spills into the next row's
/// column 0: every pixel right of (or below) 4096 is then never lit.
const MAX_TILES: i32 = 256;

/// Whether `upscaler` can answer in this run.
fn ready(upscaler: u32) -> bool {
    match upscaler {
        DLSS => NGX.get().is_some(),
        FSR => crate::fsr::ready(crate::ffx::Library::Amd),
        DITTO => crate::fsr::ready(crate::ffx::Library::Ditto),
        _ => true,
    }
}

fn name(upscaler: u32) -> &'static str {
    match upscaler {
        DLSS => "DLSS",
        FSR => "FSR",
        DITTO => "DittoSR",
        _ => "the title's own",
    }
}

/// The upscaler of what is asked or taken.
fn upscaler_of(taken: u64) -> u32 {
    (taken >> UPSCALER_SHIFT) as u32
}

/// The upscaler asked for, as it can answer: the default is DLSS where it
/// is ready, else FSR where it is, else the title's own; one asked that is
/// not ready leaves the title's own ([`status`] says why).
fn asked_upscaler() -> u32 {
    resolve(ASKED_UPSCALER.load(Relaxed))
}

/// The upscaler that answers when `which` is asked ([`asked_upscaler`]).
fn resolve(which: u32) -> u32 {
    match which {
        DEFAULT => [DLSS, FSR].into_iter().find(|&u| ready(u)).unwrap_or(OWN),
        u if ready(u) => u,
        _ => OWN,
    }
}

/// What a change of the upscaler while the title runs does
/// (`CLANCY_UPSCALER_LIVE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Live {
    /// `0`: every change waits for the next start.
    Off,
    /// `upscalers`: a change between DLSS, FSR and DittoSR is made at once
    /// by the layer ([`in_place`]); the others wait for the next start.
    Upscalers,
    /// Unset or on: as [`Live::Upscalers`], and the others (the render
    /// size, to or from the title's own) are made at once by the title's
    /// frame reset, asked for only while the title is steady
    /// ([`unsteady`]), with its pass callback guarded
    /// ([`pass_states_may_remake`]).
    All,
}

/// [`Live`] from the variable's value. `reset`, the test value of before,
/// is the default now.
fn parse_live(value: Option<&std::ffi::OsStr>) -> Live {
    match clancy_core::switch::word_in(
        "CLANCY_UPSCALER_LIVE",
        value,
        &["0", "off", "false", "no", "1", "on", "true", "yes", "upscalers", "reset"],
    ) {
        Some(w) if ["0", "off", "false", "no"].iter().any(|off| off.eq_ignore_ascii_case(w)) => Live::Off,
        Some("upscalers") => Live::Upscalers,
        _ => Live::All,
    }
}

fn live_mode() -> Live {
    static MODE: OnceLock<Live> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse_live(std::env::var_os("CLANCY_UPSCALER_LIVE").as_deref());
        tracing::info!(
            ?mode,
            "upscaler: what a change while the title runs does (CLANCY_UPSCALER_LIVE): All, a change between DLSS, \
             FSR and DittoSR at once and the others (the mode, to or from off) by the title's frame reset while it \
             is steady; Upscalers, the others at the next start; Off, all at the next start"
        );
        mode
    })
}

/// `CLANCY_UPSCALER_LIVE` (on unless `0`): a change between DLSS, FSR and
/// DittoSR that keeps the render size is made by the layer while the title
/// runs, without the title's frame reset (module comment). `0` leaves every
/// change of the upscaler to the next start, as before. Read once.
pub fn live_change() -> bool {
    live_mode() != Live::Off
}

/// Whether the changes that take the title's frame reset (the render size,
/// to or from the title's own upscaler) are made while it runs: by default
/// (`CLANCY_UPSCALER_LIVE` unset or on), where the title's state can be
/// read ([`reset_watched`]) and its pass callback is guarded
/// ([`pass_states_guarded`]). The request is then raised only while the
/// title is steady ([`render_frame_begins`]).
pub fn reset_live() -> bool {
    live_mode() == Live::All && WATCH.get().is_some() && PASS_GUARDED.load(Relaxed) && live()
}

/// Addresses in the title's image of what is said at each frame reset
/// (`clancy_game::hooks::ResetWatch`): the reset loop's running and forced
/// bytes and its blockers, and the render target, its made byte and the
/// effect the reset's pass callback (`+0x577d3c0`) reads first.
#[derive(Clone, Copy, Debug)]
pub struct ResetWatch {
    pub running: usize,
    pub forced: usize,
    pub blockers: usize,
    pub target: usize,
    pub target_made: usize,
    pub effect: usize,
}

static WATCH: OnceLock<ResetWatch> = OnceLock::new();

/// The title's state at its frame reset can be read: said
/// ([`say_reset_state`]) and checked before the request is raised
/// ([`unsteady`]).
pub fn reset_watched(watch: ResetWatch) {
    let _ = WATCH.set(watch);
}

/// The thread that last raised the title's reset request
/// ([`render_frame_begins`]), and the what-is-asked it was raised for, said
/// once each.
static RAISED_BY: AtomicU32 = AtomicU32::new(0);
static RAISED_FOR: AtomicU64 = AtomicU64::new(NOT_TAKEN);
/// A reset ran since the render thread's last frame begin.
static AFTER_RESET: AtomicBool = AtomicBool::new(false);

fn thread_id() -> u32 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// The title's state around its frame reset, as read from [`ResetWatch`]'s
/// addresses ([`read_state`]), and whether it is in play ([`in_play`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TitleState {
    running: u8,
    forced: u8,
    blockers: u32,
    target: usize,
    target_made: u8,
    effect: usize,
    /// Whether the title has been in play for a while ([`in_play`]); `None`
    /// where its in-game tick is not hooked, which then tells nothing.
    in_play: Option<bool>,
}

/// The title's state, read now; `None` without the addresses.
fn read_state() -> Option<TitleState> {
    let w = WATCH.get()?;
    // SAFETY: bytes, a u32 and two pointer-sized words of the title's
    // mapped image (its data), aligned; read only, never followed.
    let s = unsafe {
        TitleState {
            running: (w.running as *const u8).read_volatile(),
            forced: (w.forced as *const u8).read_volatile(),
            blockers: (w.blockers as *const u32).read_volatile(),
            target: (w.target as *const usize).read_volatile(),
            target_made: (w.target_made as *const u8).read_volatile(),
            effect: (w.effect as *const usize).read_volatile(),
            in_play: None,
        }
    };
    let play = TICK_HOOKED
        .load(Relaxed)
        .then(|| in_play(now_ms(), LAST_TICK_MS.load(Relaxed), PLAY_SINCE_MS.load(Relaxed)));
    Some(TitleState { in_play: play, ..s })
}

/// Says the title's state around its frame reset ([`ResetWatch`]), the
/// first 600 times: which thread, whether the reset loop runs and how
/// (forced, its blockers), and the render target and effect the reset's
/// pass callback reads first, which a crash there found invalid.
fn say_reset_state(when: &str) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    if WATCH.get().is_none() || SAID.fetch_add(1, Relaxed) >= 600 {
        return;
    }
    let Some(s) = read_state() else { return };
    tracing::info!(
        when,
        thread = thread_id(),
        raised_by = RAISED_BY.load(Relaxed),
        running = s.running,
        forced = s.forced,
        blockers = s.blockers,
        target = format_args!("{:#x}", s.target),
        target_made = s.target_made,
        effect = format_args!("{:#x}", s.effect),
        in_play = ?s.in_play,
        "upscaler: the title's frame reset state (its pass callback +0x577d3c0 reads the target, then the effect)"
    );
}

/// Why the title is not steady enough to be asked for its frame reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum Unsteady {
    /// The reset loop runs now (its running byte).
    Running = 1,
    /// The title forced a reset, which runs its callbacks without the
    /// loop's lock (its forced byte).
    Forced,
    /// Something of the title's holds its resets off (the loop's blockers).
    Blocked,
    /// The pass's render target was never made (its made byte), or is not
    /// there now: the reset's 18th callback would not make it again.
    NoTarget,
    /// The pass's effect is not there.
    NoEffect,
    /// The title's in-game tick has not run for [`PLAY_GAP_MS`], or not for
    /// [`PLAY_SETTLE_MS`] since such a gap: a loading screen, a menu of the
    /// title's or its start.
    NotInPlay,
}

impl Unsteady {
    fn says(self) -> &'static str {
        match self {
            Unsteady::Running => "the title's reset loop is running",
            Unsteady::Forced => "the title forced a reset of its own (run without its lock)",
            Unsteady::Blocked => "the title holds its resets off (blockers)",
            Unsteady::NoTarget => "the pass's render target is not made",
            Unsteady::NoEffect => "the pass's effect is not there",
            Unsteady::NotInPlay => "the title is not in play (a loading screen or a menu of its own)",
        }
    }
}

/// Why the title in state `s` is not steady enough for the layer to raise
/// its frame reset request; `None` when it is. The pass callback the reset
/// runs (`+0x577d3c0`) reads the render target and the effect, which a
/// reset in the wrong moment found invalid: the request is raised only with
/// no reset running or forced, none held off, the target made once (the
/// reset's 18th callback makes it again only then) and there, the effect
/// there, and the title in play.
fn unsteady(s: &TitleState) -> Option<Unsteady> {
    if s.running != 0 {
        Some(Unsteady::Running)
    } else if s.forced != 0 {
        Some(Unsteady::Forced)
    } else if s.blockers != 0 {
        Some(Unsteady::Blocked)
    } else if s.target_made != 1 || s.target == 0 {
        Some(Unsteady::NoTarget)
    } else if s.effect == 0 {
        Some(Unsteady::NoEffect)
    } else if s.in_play == Some(false) {
        Some(Unsteady::NotInPlay)
    } else {
        None
    }
}

/// The title's in-game tick is hooked ([`title_ticks`] is called from it).
static TICK_HOOKED: AtomicBool = AtomicBool::new(false);
/// [`now_ms`] at the last in-game tick, and at the first of the ticks since
/// the last gap of more than [`PLAY_GAP_MS`]; 0 for none yet.
static LAST_TICK_MS: AtomicU64 = AtomicU64::new(0);
static PLAY_SINCE_MS: AtomicU64 = AtomicU64::new(0);
/// The longest time between two in-game ticks that is still play: the
/// loading screen does not tick, nor do the title's start and menus.
const PLAY_GAP_MS: u64 = 250;
/// How long the title has ticked without such a gap before it is asked for
/// its frame reset: past the loading screen's end, the first frames that
/// make their objects.
const PLAY_SETTLE_MS: u64 = 2000;

/// Milliseconds since the first call, at least 1.
fn now_ms() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// The title's in-game tick is hooked ([`title_ticks`]).
pub fn tick_hooked() {
    TICK_HOOKED.store(true, Relaxed);
}

/// The title's in-game tick runs (one frame of the game in play, on its
/// update thread; the loading screen does not come through it).
pub fn title_ticks() {
    let now = now_ms();
    let last = LAST_TICK_MS.swap(now, Relaxed);
    if last == 0 || now.saturating_sub(last) > PLAY_GAP_MS {
        PLAY_SINCE_MS.store(now, Relaxed);
    }
}

/// Whether the title is in play at `now`: its last in-game tick at `last`
/// no more than [`PLAY_GAP_MS`] ago, and ticking without such a gap since
/// `since`, [`PLAY_SETTLE_MS`] or more ago.
fn in_play(now: u64, last: u64, since: u64) -> bool {
    last != 0 && since != 0 && now.saturating_sub(last) <= PLAY_GAP_MS && now.saturating_sub(since) >= PLAY_SETTLE_MS
}

/// The pass callback of the title's frame reset (`+0x577d3c0`) is guarded
/// ([`pass_states_may_remake`] is called at its entry).
static PASS_GUARDED: AtomicBool = AtomicBool::new(false);
/// Times the pass callback was not run.
static PASS_SKIPPED: AtomicU32 = AtomicU32::new(0);

/// The pass callback of the title's frame reset is guarded
/// ([`pass_states_may_remake`]).
pub fn pass_states_guarded() {
    PASS_GUARDED.store(true, Relaxed);
}

/// At the entry of the title's pass callback (`+0x577d3c0`, the 40th of its
/// frame reset, also called once at its renderer's init): whether it may
/// run. It makes the pass's four states (`[+0x87598e0]` to `[+0x87598f8]`)
/// and one object (`[+0x8616008]`) from the format and the MSAA of the
/// render target (`[+0x7b97610]`) and from the effect (`[+0x8615fe8]`),
/// reading through both. With either null it would read through null and
/// the title crash: it is not run at all (nothing of it half done), said in
/// the log, and those stay what the last run made, for the same format and
/// MSAA (the render size is not part of them).
pub fn pass_states_may_remake() -> bool {
    let Some(s) = read_state() else { return true };
    if s.target != 0 && s.effect != 0 {
        return true;
    }
    let skipped = PASS_SKIPPED.fetch_add(1, Relaxed) + 1;
    if skipped <= 100 {
        tracing::warn!(
            skipped,
            thread = thread_id(),
            running = s.running,
            forced = s.forced,
            blockers = s.blockers,
            target = format_args!("{:#x}", s.target),
            target_made = s.target_made,
            effect = format_args!("{:#x}", s.effect),
            "upscaler: the title's pass callback +0x577d3c0 not run: its render target or its effect is null, \
             which it would read through; the pass keeps the states of the reset before"
        );
    }
    false
}

/// Whether a change of what the title is answered with, from `taken` to
/// `asked` (each an upscaler above a scale, as [`TAKEN`] holds them), can
/// be made without the title's frame reset: the render size stays and both
/// are the layer's upscalers, whose contexts follow it at their next
/// dispatch. A change to or from the title's own upscaler takes another
/// path of the title's, and a change of size other targets: both take the
/// reset.
fn in_place(taken: u64, asked: u64) -> bool {
    let layer = |u: u32| matches!(u, DLSS | FSR | DITTO);
    taken != NOT_TAKEN
        && taken as u32 == asked as u32
        && layer(upscaler_of(taken))
        && layer(upscaler_of(asked))
}

/// Whether asking for `which` ([`ask_upscaler`]'s number, `None` for the
/// default) while the title runs is taken at once, without the title's frame
/// reset ([`in_place`]): the layer answers the title's upscaler now and
/// would answer it with `which` too. For the settings menu.
pub fn changes_live(which: Option<u32>) -> bool {
    if !live_change() || !wanted() || NOT_USED.get().is_some() || !RENDER_THREAD.load(Relaxed) {
        return false;
    }
    let to = resolve(which.filter(|w| matches!(*w, OWN | DLSS | FSR | DITTO)).unwrap_or(DEFAULT));
    let now = match TAKEN.load(Relaxed) {
        NOT_TAKEN => asked_for(),
        taken => taken,
    };
    in_place(now, u64::from(now as u32) | u64::from(to) << UPSCALER_SHIFT)
}

/// The upscaler a context could not make while the title ran ([`Context::follow`]):
/// the one before it went on. Zero for none.
static CHANGE_REFUSED: AtomicU32 = AtomicU32::new(0);

fn asked_for() -> u64 {
    u64::from(ASKED_SCALE.load(Relaxed)) | u64::from(asked_upscaler()) << UPSCALER_SHIFT
}

/// Asks for an upscaler: [`OWN`], [`DLSS`] or [`FSR`]; `None` (or any other
/// number) for the default. From any thread, taken at the title's frame
/// reset (module comment).
pub fn ask_upscaler(which: Option<u32>) {
    let which = which.filter(|w| matches!(*w, OWN | DLSS | FSR | DITTO)).unwrap_or(DEFAULT);
    ASKED_UPSCALER.store(which, Relaxed);
}

/// `upscaler` ([`DLSS`] or [`FSR`]) cannot answer in this run: why, for
/// [`status`].
pub fn missing(upscaler: u32, why: &str) {
    if let Some(slot) = upscaler.checked_sub(1).and_then(|i| MISSING.get(i as usize)) {
        let _ = slot.set(why.to_owned());
    }
}

/// Why `upscaler` cannot answer in this run, where [`missing`] was told.
pub(crate) fn why_missing(upscaler: u32) -> Option<&'static str> {
    MISSING.get(upscaler.checked_sub(1)? as usize)?.get().map(String::as_str)
}

/// Asks for a render size of `scale` of the output size (to the title's
/// grid: [`render_size`]); from any thread, taken at the title's frame
/// reset.
pub fn ask_scale(scale: f64) {
    ASKED_SCALE.store((scale as f32).to_bits(), Relaxed);
}

/// The title's frame reset is hooked ([`resetting`] is called from it) and
/// its request is the byte at `request`.
pub fn reset_hooked(request: usize) {
    RESET_REQUEST.store(request, Relaxed);
}

/// The begin of the render thread's frames is hooked
/// ([`render_frame_begins`] is called from it).
pub fn render_thread_hooked() {
    RENDER_THREAD.store(true, Relaxed);
}

/// Neither DLSS nor FSR can answer in this run: why, for [`status`].
pub fn not_used(why: &str) {
    let _ = NOT_USED.set(why.to_owned());
}

/// What is asked for is taken while the title runs.
pub fn live() -> bool {
    NOT_USED.get().is_none() && RESET_REQUEST.load(Relaxed) != 0 && RENDER_THREAD.load(Relaxed)
}

/// For the settings menu: how the upscaler stands against what was asked
/// for: which answers (and FSR's version), why one asked is not there, or
/// when what is asked is taken; empty with nothing to say.
pub fn status() -> String {
    if let Some(why) = NOT_USED.get() {
        return clancy_core::i18n::format("status.not_there", &[why]);
    }
    let mut said = Vec::new();
    let asked = ASKED_UPSCALER.load(Relaxed);
    if matches!(asked, DLSS | FSR | DITTO) && !ready(asked) {
        let why = MISSING[asked as usize - 1]
            .get()
            .map(String::as_str)
            .unwrap_or_else(|| clancy_core::i18n::text("status.not_readied"));
        said.push(clancy_core::i18n::format("status.upscaler_missing", &[&name(asked), &why]));
    }
    let refused = CHANGE_REFUSED.load(Relaxed);
    if refused != 0 && refused == upscaler() {
        said.push(clancy_core::i18n::format("status.upscaler_change_refused", &[&name(refused)]));
    }
    match TAKEN.load(Relaxed) {
        // (One the layer makes by itself is taken at the next frame's begin.)
        taken if taken != NOT_TAKEN && taken != asked_for() && !(live_change() && in_place(taken, asked_for())) => {
            let key = if !live() {
                "status.taken_next_start"
            } else if WAIT_FOR.load(Relaxed) == asked_for() {
                "status.waits_title_steady"
            } else {
                "status.waits_frame_reset"
            };
            said.push(clancy_core::i18n::text(key).to_owned());
        }
        taken => match upscaler_of(if taken == NOT_TAKEN { asked_for() } else { taken }) {
            DLSS => said.push(clancy_core::i18n::text("status.dlss_answers").to_owned()),
            DITTO => said.push(match crate::fsr::version(crate::ffx::Library::Ditto) {
                Some(v) => clancy_core::i18n::format("status.ditto_version_answers", &[&v]),
                None => clancy_core::i18n::text("status.ditto_answers").to_owned(),
            }),
            FSR => said.push(match crate::fsr::version(crate::ffx::Library::Amd) {
                Some(v) => clancy_core::i18n::format("status.fsr_version_answers", &[&v]),
                None => clancy_core::i18n::text("status.fsr_answers").to_owned(),
            }),
            _ => {}
        },
    }
    said.join(" ")
}

/// What the title is answered with: at its first question what is asked,
/// from then on what its last frame reset took ([`resetting`]).
fn taken() -> u64 {
    let asked = asked_for();
    match TAKEN.compare_exchange(NOT_TAKEN, asked, Relaxed, Relaxed) {
        Ok(_) => asked,
        Err(taken) => taken,
    }
}

/// The title's render thread begins a frame: while what is asked is not
/// what the title was answered with, its request for the frame reset is
/// raised, here and on this thread so that the frame's end finds it at its
/// first test (module comment), and at every frame until the reset has
/// taken it.
///
/// A change the layer makes by itself ([`in_place`]) is taken here instead,
/// and no reset is asked for it.
pub fn render_frame_begins() {
    if AFTER_RESET.swap(false, Relaxed) {
        say_reset_state("the render thread's first frame after the reset");
    }
    let taken = TAKEN.load(Relaxed);
    if taken == NOT_TAKEN {
        return;
    }
    let asked = asked_for();
    if taken == asked {
        return;
    }
    if live_change() && in_place(taken, asked) {
        if TAKEN.compare_exchange(taken, asked, Relaxed, Relaxed).is_ok() {
            LIVE_CHANGES.fetch_add(1, Relaxed);
            tracing::info!(
                from = name(upscaler_of(taken)),
                to = name(upscaler_of(asked)),
                scale = f32::from_bits(asked as u32),
                "upscaler: changed while the title runs, without its frame reset; its context takes the new one at \
                 its next dispatch (CLANCY_UPSCALER_LIVE)"
            );
        }
        return;
    }
    let request = RESET_REQUEST.load(Relaxed);
    if request != 0 {
        if let Some(why) = read_state().and_then(|s| unsteady(&s)) {
            waits(asked, why);
            return;
        }
        waited(asked);
        if RAISED_FOR.swap(asked, Relaxed) != asked {
            RAISED_BY.store(thread_id(), Relaxed);
            say_reset_state("the reset request raised");
        }
        // SAFETY: the title's global in its mapped image, a byte its own
        // code sets to 1 (`frame_reset_request`) and reads on its update
        // and render threads.
        unsafe { (request as *mut u8).write_volatile(1) };
    }
}

/// What is asked that waits for the title to be steady before its frame
/// reset is asked for ([`unsteady`]), [`NOT_TAKEN`] for nothing; why (an
/// [`Unsteady`]), and for how many of the render thread's frames.
static WAIT_FOR: AtomicU64 = AtomicU64::new(NOT_TAKEN);
static WAIT_WHY: AtomicU32 = AtomicU32::new(0);
static WAIT_FRAMES: AtomicU32 = AtomicU32::new(0);
/// Lines said of waits, the most [`WAITS_SAID_MOST`].
static WAITS_SAID: AtomicU32 = AtomicU32::new(0);
const WAITS_SAID_MOST: u32 = 400;

/// The frame reset for `asked` is not asked for at this frame: the title is
/// not steady (`why`). Tried again at the next frame; said when the wait
/// begins and when its reason changes.
fn waits(asked: u64, why: Unsteady) {
    let frames = WAIT_FRAMES.fetch_add(1, Relaxed) + 1;
    let new_wait = WAIT_FOR.swap(asked, Relaxed) != asked;
    let new_why = WAIT_WHY.swap(why as u32, Relaxed) != why as u32;
    if (new_wait || new_why) && WAITS_SAID.fetch_add(1, Relaxed) < WAITS_SAID_MOST {
        tracing::info!(
            upscaler = name(upscaler_of(asked)),
            scale = f32::from_bits(asked as u32),
            frames,
            why = why.says(),
            "upscaler: the title's frame reset waits for the title to be steady; tried again at each frame"
        );
        say_reset_state("the reset request waits");
    }
}

/// The title is steady and the frame reset for `asked` is asked for: said
/// if it waited.
fn waited(asked: u64) {
    let frames = WAIT_FRAMES.swap(0, Relaxed);
    WAIT_WHY.store(0, Relaxed);
    if WAIT_FOR.swap(NOT_TAKEN, Relaxed) != NOT_TAKEN && frames > 0 && WAITS_SAID.fetch_add(1, Relaxed) < WAITS_SAID_MOST {
        tracing::info!(
            upscaler = name(upscaler_of(asked)),
            scale = f32::from_bits(asked as u32),
            frames,
            "upscaler: the title is steady; its frame reset asked for after the wait"
        );
    }
}

/// The upscaler that answers as the title was last told, or as asked
/// before it was told anything (for the settings menu): [`OWN`], [`DLSS`]
/// or [`FSR`].
pub(crate) fn upscaler() -> u32 {
    upscaler_of(match TAKEN.load(Relaxed) {
        NOT_TAKEN => asked_for(),
        taken => taken,
    })
}

/// The upscaler that answers, for the performance panel: its name and, for
/// FSR and DittoSR, the version running; `None` for the title's own.
pub(crate) fn panel_name() -> Option<String> {
    let with = |name: &str, library| match crate::fsr::running_version(library) {
        Some(v) => format!("{name} {v}"),
        None => name.to_owned(),
    };
    match upscaler() {
        DLSS => Some("DLSS".to_owned()),
        FSR => Some(with("FSR", crate::ffx::Library::Amd)),
        DITTO => Some(with("DittoSR", crate::ffx::Library::Ditto)),
        _ => None,
    }
}

/// DLSS or FSR answers as the title was last told, or as asked before it
/// was told anything (for the settings menu).
pub(crate) fn on() -> bool {
    upscaler() != OWN
}

/// The title's frame reset is about to set its output and render size, the
/// first thing it makes again: what is asked is taken from here on.
pub fn resetting() {
    say_reset_state("the reset runs (its second callback)");
    AFTER_RESET.store(true, Relaxed);
    crate::slotfree::frame_reset();
    crate::cardmem::frame_reset();
    let asked = asked_for();
    let was = TAKEN.swap(asked, Relaxed);
    if was != asked {
        tracing::info!(
            upscaler = name(upscaler_of(asked)),
            scale = f32::from_bits(asked as u32),
            "upscaler: the settings' choice taken at the title's frame reset"
        );
        say_pool("at the reset");
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(10));
            say_pool("10 s after the reset");
        });
    }
}

/// The alias pool's account with an upscaler change: the title's objects
/// in it and the layouts kept, the pool objects that ended so far and the
/// title textures released while the layer still held their host copy
/// (a list not reset, a staged view).
fn say_pool(when: &str) {
    let [members, layouts, spares, reused] = crate::poolheap::alive();
    let [outlived, ended] = crate::resource::endings();
    let pool_mb = crate::hostmem::now().pools[crate::hostmem::Pool::AliasPool as usize][crate::hostmem::Place::Card as usize] >> 20;
    tracing::info!(when, members, layouts, spares, reused, pool_mb, pool_objects_ended = ended, released_while_held = outlived, "alias pool");
}

/// DLSS or FSR answers in place of the title's own upscaler (for the
/// detour of its pick): the layer answers the title's FidelityFX path.
pub fn answers() -> bool {
    wanted() && NOT_USED.get().is_none() && upscaler_of(taken()) != OWN
}

/// The render size on the path DLSS or FSR answers for an output of `width` x
/// `height`: the scale taken, held to what the title's lighting reaches
/// ([`held_scale`]), applied to the output ([`size_at`]).
pub fn render_size(width: i32, height: i32) -> (i32, i32) {
    let asked = f64::from(f32::from_bits(taken() as u32));
    let scale = held_scale(width, height, asked);
    let size = size_at(width, height, scale);
    if scale < asked {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::info!(
                asked,
                scale,
                output = format_args!("{width}x{height}"),
                render = format_args!("{}x{}", size.0, size.1),
                "upscaler: render size held to 4096 pixels a side, the widest the title's tiled lighting covers (said once)"
            );
        }
    }
    size
}

/// `scale`, lowered where needed so that neither side of the render size
/// holds more than [`MAX_TILES`] tiles. Both sides share the one scale, so
/// the picture keeps its aspect ratio.
fn held_scale(width: i32, height: i32, scale: f64) -> f64 {
    let longest = f64::from(width.max(height).max(1));
    scale.min(f64::from(MAX_TILES * GRID) / longest)
}

/// The render size for an output at `scale`. At native (a scale of 1) it is
/// the output itself, whether or not its sides are on the grid: the upscaler
/// then only anti-aliases, where the grid line below a 1080-line output
/// would render 1072 lines and stretch them. Below native each side is
/// `scale` of the output's, to the nearest line of the title's grid
/// ([`GRID`]) that is not past the output's.
fn size_at(width: i32, height: i32, scale: f64) -> (i32, i32) {
    if scale >= 1.0 {
        return (width.max(1), height.max(1));
    }
    let side = |output: i32| {
        let lines = (f64::from(output) * scale / f64::from(GRID) + 0.5).floor() as i32;
        lines.min(output / GRID).max(1) * GRID
    };
    (side(width), side(height))
}

// FidelityFX API constants (`ffx_api.h`, `ffx_upscale.h`).
const FFX_OK: u32 = 0;
const FFX_ERROR: u32 = 1;
const FFX_UNKNOWN_DESCTYPE: u32 = 2;
const FFX_PARAMETER: u32 = 6;
const CREATE_UPSCALE: u64 = 0x0001_0000;
const DISPATCH_UPSCALE: u64 = 0x0001_0001;
const QUERY_PHASE_COUNT: u64 = 0x0001_0004;
const QUERY_JITTER_OFFSET: u64 = 0x0001_0005;
const QUERY_GPU_MEMORY: u64 = 0x0001_0008;
/// `FFX_UPSCALE_ENABLE_*` create flags.
const FFX_HDR: u32 = 1 << 0;
const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FFX_MV_JITTERED: u32 = 1 << 2;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_AUTO_EXPOSURE: u32 = 1 << 5;

// NGX constants (`nvsdk_ngx_defs.h`).
const NGX_VERSION_API: u32 = 0x15;
const NGX_ENGINE_CUSTOM: i32 = 0;
const NGX_FEATURE_SUPER_SAMPLING: i32 = 1;
const DLSS_IS_HDR: i32 = 1 << 0;
const DLSS_MV_LOW_RES: i32 = 1 << 1;
const DLSS_MV_JITTERED: i32 = 1 << 2;
const DLSS_DEPTH_INVERTED: i32 = 1 << 3;
const DLSS_AUTO_EXPOSURE: i32 = 1 << 6;
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_K`: the first transformer model, asked
/// by default on RTX 20/30, whose tensor cores have no FP8 math: there K runs
/// faster than M.
const PRESET_K: u32 = 11;
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_M`: the second transformer model, asked
/// by default from Ada on (FP8 tensor math starts there) and on any adapter
/// the architecture check does not place.
const PRESET_M: u32 = 13;

/// `NVSDK_NGX_Result_Success`.
const NGX_SUCCESS: u32 = 1;
/// Consecutive DLSS-RR frames required before releasing an idle DLSS-SR feature.
const SR_RELEASE_HYSTERESIS: u32 = 60;

/// `NVSDK_NGX_SUCCEED`.
pub(crate) fn succeeded(result: u32) -> bool {
    result & 0xFFF0_0000 != 0xBAD0_0000
}

/// What NGX's header says of a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResultName {
    /// The header's name for it, without the `NVSDK_NGX_Result_` or
    /// `NVSDK_NGX_Result_FAIL_` before it.
    pub name: &'static str,
    /// The header's comment on it, in short.
    pub meaning: &'static str,
}

/// The name and meaning NGX's header gives a failure (`NVSDK_NGX_Result`).
/// None: a success, or a failure the header has no name for.
///
/// From `include/nvsdk_ngx_defs.h` of NVIDIA/DLSS (commit 9981c63), lines
/// 96 to 178; each arm names the line of its value.
pub(crate) fn result_name(result: u32) -> Option<ResultName> {
    let (name, meaning) = match result {
        // Line 102.
        0xBAD0_0000 => ("Fail", "a failure of no named kind"),
        // Line 106.
        0xBAD0_0001 => (
            "FeatureNotSupported",
            "not supported by this system, card or graphics API",
        ),
        // Line 113.
        0xBAD0_0002 => (
            "PlatformError",
            "an error in the graphics API, the operating system or a library NGX uses, such as NvAPI",
        ),
        // Line 118.
        0xBAD0_0003 => (
            "FeatureAlreadyExists",
            "a feature with the same parameters exists already",
        ),
        // Line 121.
        0xBAD0_0004 => ("FeatureNotFound", "no feature of this handle was found"),
        // Line 125.
        0xBAD0_0005 => (
            "InvalidParameter",
            "a parameter had the wrong value or type, or a required one was missing",
        ),
        // Line 130.
        0xBAD0_0006 => (
            "ScratchBufferTooSmall",
            "a scratch buffer was needed, and none or too small a one was given",
        ),
        // Line 134.
        0xBAD0_0007 => ("NotInitialized", "NGX was not initialised"),
        // Line 138.
        0xBAD0_0008 => (
            "UnsupportedInputFormat",
            "an input buffer has a format that is not supported",
        ),
        // Line 143.
        0xBAD0_0009 => (
            "RWFlagMissing",
            "an output buffer does not allow unordered access",
        ),
        // Line 146.
        0xBAD0_000A => ("MissingInput", "a required input was not given"),
        // Line 150.
        0xBAD0_000B => (
            "UnableToInitializeFeature",
            "the feature could not be initialised, likely because its library was not found",
        ),
        // Line 154.
        0xBAD0_000C => ("OutOfDate", "a newer driver or feature library is needed"),
        // Line 158.
        0xBAD0_000D => ("OutOfGPUMemory", "not enough GPU memory"),
        // Line 161.
        0xBAD0_000E => (
            "UnsupportedFormat",
            "a buffer has a format that is not supported",
        ),
        // Line 165.
        0xBAD0_000F => (
            "UnableToWriteToAppDataPath",
            "NGX has no permission to write to its data folder",
        ),
        // Line 169.
        0xBAD0_0010 => (
            "UnsupportedParameter",
            "a parameter or its value is not supported by this version",
        ),
        // Line 173.
        0xBAD0_0011 => (
            "Denied",
            "NVIDIA has restricted the feature for this application",
        ),
        // Line 177.
        0xBAD0_0012 => (
            "NotImplemented",
            "not implemented in this version of NGX, the driver or the feature library",
        ),
        _ => return None,
    };
    Some(ResultName { name, meaning })
}

/// A result code as a message shows it: the number, and where the header
/// names it ([`result_name`]) the name and meaning, as in
/// `0xbad00005 (InvalidParameter: a parameter had the wrong value ...)`.
pub(crate) fn result_text(result: u32) -> String {
    match result_name(result) {
        Some(ResultName { name, meaning }) => format!("{result:#x} ({name}: {meaning})"),
        None => format!("{result:#x}"),
    }
}

/// A feature's `FeatureInitResult` capability parameter as a message shows
/// it: a result code ([`result_text`]) NGX gives as a signed integer, or
/// that NGX gave none.
pub(crate) fn init_result_text(init_result: Option<i32>) -> String {
    init_result.map_or("not given".to_owned(), |result| result_text(result as u32))
}

#[cfg(test)]
mod result_tests {
    use super::{init_result_text, result_name, result_text, succeeded};

    /// Every failure of the header's `NVSDK_NGX_Result`, in its order.
    const NAMES: [(u32, &str); 19] = [
        (0xBAD0_0000, "Fail"),
        (0xBAD0_0001, "FeatureNotSupported"),
        (0xBAD0_0002, "PlatformError"),
        (0xBAD0_0003, "FeatureAlreadyExists"),
        (0xBAD0_0004, "FeatureNotFound"),
        (0xBAD0_0005, "InvalidParameter"),
        (0xBAD0_0006, "ScratchBufferTooSmall"),
        (0xBAD0_0007, "NotInitialized"),
        (0xBAD0_0008, "UnsupportedInputFormat"),
        (0xBAD0_0009, "RWFlagMissing"),
        (0xBAD0_000A, "MissingInput"),
        (0xBAD0_000B, "UnableToInitializeFeature"),
        (0xBAD0_000C, "OutOfDate"),
        (0xBAD0_000D, "OutOfGPUMemory"),
        (0xBAD0_000E, "UnsupportedFormat"),
        (0xBAD0_000F, "UnableToWriteToAppDataPath"),
        (0xBAD0_0010, "UnsupportedParameter"),
        (0xBAD0_0011, "Denied"),
        (0xBAD0_0012, "NotImplemented"),
    ];

    #[test]
    fn every_failure_of_the_header_has_its_name() {
        for (at, (result, name)) in NAMES.into_iter().enumerate() {
            assert_eq!(result, 0xBAD0_0000 + at as u32, "{name}");
            assert!(!succeeded(result), "{name}");
            assert_eq!(
                result_name(result).map(|named| named.name),
                Some(name),
                "{result:#x}"
            );
        }
    }

    #[test]
    fn every_name_has_a_meaning_of_its_own() {
        let meanings: std::collections::BTreeSet<&str> = NAMES
            .iter()
            .filter_map(|&(result, _)| result_name(result))
            .map(|named| named.meaning)
            .collect();
        assert_eq!(meanings.len(), NAMES.len(), "{meanings:?}");
        assert!(meanings.iter().all(|meaning| !meaning.is_empty()));
    }

    #[test]
    fn a_result_the_header_names_is_shown_with_its_name_and_meaning() {
        assert_eq!(
            result_text(0xBAD0_0005),
            "0xbad00005 (InvalidParameter: a parameter had the wrong value or type, or a required one was missing)"
        );
        assert_eq!(
            result_text(0xBAD0_0000),
            "0xbad00000 (Fail: a failure of no named kind)"
        );
        assert!(result_text(0xBAD0_0012).starts_with("0xbad00012 (NotImplemented: "));
    }

    #[test]
    fn a_result_the_header_does_not_name_is_shown_as_its_number() {
        // One past the header's last, a success and a number of another library's.
        for (result, shown) in [
            (0xBAD0_0013, "0xbad00013"),
            (1, "0x1"),
            (0x8007_000E, "0x8007000e"),
        ] {
            assert_eq!(result_name(result), None, "{shown}");
            assert_eq!(result_text(result), shown);
        }
    }

    #[test]
    fn a_feature_init_result_is_shown_as_the_result_code_it_is() {
        // 0xBAD0000B as NGX gives it, in a signed integer.
        let shown = init_result_text(Some(0xBAD0_000B_u32 as i32));
        assert!(
            shown.starts_with("0xbad0000b (UnableToInitializeFeature: "),
            "{shown}"
        );
        assert_eq!(init_result_text(Some(1)), "0x1");
        assert_eq!(init_result_text(None), "not given");
    }
}

// The core's exports (`nvsdk_ngx.h`; `__cdecl`, the Win64 convention).
type InitProjectId = unsafe extern "C" fn(
    project: *const u8,
    engine: i32,
    engine_version: *const u8,
    data_path: *const u16,
    device: *mut c_void,
    version: u32,
    info: *const CommonInfo,
) -> u32;
pub(crate) type GetParams = unsafe extern "C" fn(out: *mut *mut Params) -> u32;
pub(crate) type DestroyParams = unsafe extern "C" fn(params: *mut Params) -> u32;
pub(crate) type CreateFeature =
    unsafe extern "C" fn(list: *mut c_void, feature: i32, params: *mut Params, handle: *mut *mut c_void) -> u32;
pub(crate) type EvaluateFeature =
    unsafe extern "C" fn(list: *mut c_void, handle: *const c_void, params: *const Params, progress: *const c_void) -> u32;
pub(crate) type ReleaseFeature = unsafe extern "C" fn(handle: *mut c_void) -> u32;
type LogCallback = unsafe extern "C" fn(message: *const u8, level: u32, feature: i32);

/// `NVSDK_NGX_FeatureCommonInfo`.
#[repr(C)]
struct CommonInfo {
    paths: *const *const u16,
    path_count: u32,
    internal: *mut c_void,
    log: Option<LogCallback>,
    log_level: u32,
    other_sinks_off: bool,
}

/// `NVSDK_NGX_Parameter`: a C++ object, its virtual function table first.
#[repr(C)]
pub(crate) struct Params {
    vtable: *const usize,
}

/// Where each `Set` and `Get` overload of `NVSDK_NGX_Parameter` is in its
/// table. Declared: `Set` for u64, f32, f64, u32, i32, D3D11, D3D12,
/// pointer, the same eight `Get`, then `Reset`. MSVC places the overloads
/// of one name in reverse order of declaration; which layout the core has
/// is found at start ([`probe`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    set_u32: usize,
    set_i32: usize,
    set_f32: usize,
    set_d3d12: usize,
    set_pointer: usize,
    get_u32: usize,
    get_i32: usize,
    get_f32: usize,
    name: &'static str,
}

const LAYOUTS: [Layout; 2] = [
    Layout {
        set_u32: 4,
        set_i32: 3,
        set_f32: 6,
        set_d3d12: 1,
        set_pointer: 0,
        get_u32: 12,
        get_i32: 11,
        get_f32: 14,
        name: "overloads in reverse order",
    },
    Layout {
        set_u32: 3,
        set_i32: 4,
        set_f32: 1,
        set_d3d12: 6,
        set_pointer: 7,
        get_u32: 11,
        get_i32: 12,
        get_f32: 9,
        name: "overloads in declared order",
    },
];

/// A parameter map of NGX's and the layout of its table.
#[derive(Clone, Copy)]
pub(crate) struct Map {
    pub(crate) params: *mut Params,
    pub(crate) layout: Layout,
}

impl Map {
    fn slot(&self, index: usize) -> usize {
        // SAFETY: a live map from the core; its table has 17 entries and
        // every index here is below that.
        unsafe { (*self.params).vtable.add(index).read() }
    }

    pub(crate) fn set_u32(&self, name: &std::ffi::CStr, value: u32) {
        // SAFETY: the table's entry for this overload ([`Layout`]).
        let f: unsafe extern "C" fn(*mut Params, *const u8, u32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_u32)) };
        // SAFETY: a live map and a terminated name.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_i32(&self, name: &std::ffi::CStr, value: i32) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, i32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_i32)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_f32(&self, name: &std::ffi::CStr, value: f32) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, f32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_f32)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_resource(&self, name: &std::ffi::CStr, value: *mut c_void) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, *mut c_void) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_d3d12)) };
        // SAFETY: as `set_u32`; NGX holds no reference to the resource.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// A pointer the feature reads at its evaluation (a matrix): it must stay
    /// valid until then.
    pub(crate) fn set_pointer(&self, name: &std::ffi::CStr, value: *const c_void) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, *const c_void) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_pointer)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// A `Get` overload into eight bytes (wider than any of the kinds read).
    fn get(&self, index: usize, name: &std::ffi::CStr) -> Option<u64> {
        let mut out = 0u64;
        // SAFETY: the table's entry; every overload takes a pointer to at
        // most eight bytes.
        let f: unsafe extern "C" fn(*const Params, *const u8, *mut u64) -> u32 =
            unsafe { std::mem::transmute(self.slot(index)) };
        // SAFETY: a live map, a terminated name and eight writable bytes.
        let result = unsafe { f(self.params, name.as_ptr().cast(), &mut out) };
        succeeded(result).then_some(out)
    }

    pub(crate) fn get_i32(&self, name: &std::ffi::CStr) -> Option<i32> {
        self.get(self.layout.get_i32, name).map(|v| v as u32 as i32)
    }

    pub(crate) fn get_u32(&self, name: &std::ffi::CStr) -> Option<u32> {
        self.get(self.layout.get_u32, name).map(|v| v as u32)
    }
}

/// The core's functions and what init gave.
pub(crate) struct Ngx {
    pub(crate) capability: GetParams,
    pub(crate) allocate: GetParams,
    pub(crate) destroy: DestroyParams,
    pub(crate) create: CreateFeature,
    pub(crate) evaluate: EvaluateFeature,
    pub(crate) release: ReleaseFeature,
    pub(crate) layout: Layout,
    preset: u32,
    negate_jitter: bool,
}

// SAFETY: function pointers into the core, and plain values.
unsafe impl Send for Ngx {}
// SAFETY: as above; calls into NGX go under [`LOCK`].
unsafe impl Sync for Ngx {}

static NGX: OnceLock<Ngx> = OnceLock::new();

/// NGX, once [`prepare`] made it ready.
pub(crate) fn ngx() -> Option<&'static Ngx> {
    NGX.get()
}

/// NGX's calls are not thread-safe: every one goes under this.
static LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) fn init_ngx_for_test(
    device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
    search_dir: &str,
) -> Result<Ngx, String> {
    let (module, core) = load_core()?;
    let init: InitProjectId = unsafe { std::mem::transmute(export(module, c"NVSDK_NGX_D3D12_Init_ProjectID")?) };
    let capability: GetParams = unsafe { std::mem::transmute(export(module, c"NVSDK_NGX_D3D12_GetCapabilityParameters")?) };
    let allocate: GetParams = unsafe { std::mem::transmute(export(module, c"NVSDK_NGX_D3D12_AllocateParameters")?) };
    let destroy: DestroyParams = unsafe { std::mem::transmute(export(module, c"NVSDK_NGX_D3D12_DestroyParameters")?) };
    let create: CreateFeature = unsafe { std::mem::transmute(export(module, c"NVSDK_NGX_D3D12_CreateFeature")?) };
    let evaluate: EvaluateFeature = unsafe { std::mem::transmute(export(module, c"NVSDK_NGX_D3D12_EvaluateFeature")?) };
    let release: ReleaseFeature = unsafe { std::mem::transmute(export(module, c"NVSDK_NGX_D3D12_ReleaseFeature")?) };
    let wdir: &'static [u16] = Box::leak(wide(search_dir).into_boxed_slice());
    let paths: &'static [*const u16] = Box::leak(Box::new([wdir.as_ptr()]));
    unsafe extern "C" fn test_log(message: *const u8, _level: u32, _feature: i32) {
        if !message.is_null() {
            let s = unsafe { std::ffi::CStr::from_ptr(message.cast()) }.to_string_lossy();
            eprintln!("[NGX] {}", s.trim_end());
        }
    }
    let info: &'static CommonInfo = Box::leak(Box::new(CommonInfo {
        paths: paths.as_ptr(),
        path_count: 1,
        internal: std::ptr::null_mut(),
        log: Some(test_log),
        log_level: 1,
        other_sinks_off: false,
    }));
    let data = wide(&std::env::temp_dir().to_string_lossy());
    const PROJECT: &std::ffi::CStr = c"6e0c1f52-5b0a-4c1e-9d63-2f1a7c9b4d10";
    let rc = unsafe {
        init(
            PROJECT.as_ptr().cast(),
            NGX_ENGINE_CUSTOM,
            c"1.0".as_ptr().cast(),
            data.as_ptr(),
            device.as_raw(),
            NGX_VERSION_API,
            info,
        )
    };
    if !succeeded(rc) {
        return Err(format!("NGX init failed ({}; core {core})", result_text(rc)));
    }
    let layout = probe(allocate, destroy).ok_or("NGX parameter layout probe failed")?;
    Ok(Ngx { capability, allocate, destroy, create, evaluate, release, layout, preset: PRESET_M, negate_jitter: false })
}

/// A UTF-16 string, terminated.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The folders the registry names for NGX's core, in the order NVIDIA's
/// own loader reads them (`nvsdk_ngx_loader.h`): the driver's keys (a
/// driver installed into the driver store), then the older location, which
/// is the one Wine and Proton set. The loader's first source, a query of
/// the adapter for the same path, is not made.
fn core_folders() -> Vec<String> {
    [
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\Parameters\NGXCore", "NGXPath"),
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\NGXCore", "NGXPath"),
        (r"SOFTWARE\NVIDIA Corporation\Global\NGXCore", "FullPath"),
    ]
    .into_iter()
    .filter_map(|(key, value)| registry_text(key, value))
    .collect()
}

/// A text value under `HKEY_LOCAL_MACHINE`.
fn registry_text(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = wide(key);
    let value = wide(value);
    let mut buffer = vec![0u16; 1024];
    let mut bytes = (buffer.len() * 2) as u32;
    // SAFETY: terminated strings and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

/// Loads NGX's core: from the registry's folders, else by name.
fn load_core() -> Result<(usize, String), String> {
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    let mut tried = Vec::new();
    let named = core_folders().into_iter().map(|folder| format!(r"{}\_nvngx.dll", folder.trim_end_matches('\\')));
    for path in named.chain(["_nvngx.dll".to_owned(), "nvngx.dll".to_owned()]) {
        let w = wide(&path);
        // SAFETY: a terminated path.
        let module = unsafe { LoadLibraryW(w.as_ptr()) };
        if !module.is_null() {
            return Ok((module as usize, path));
        }
        tried.push(path);
    }
    Err(format!("no NGX core ({})", tried.join(", ")))
}

fn export(module: usize, name: &std::ffi::CStr) -> Result<usize, String> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    // SAFETY: a loaded module and a terminated name.
    match unsafe { GetProcAddress(module as _, name.as_ptr().cast()) } {
        Some(f) => Ok(f as usize),
        None => Err(format!("the NGX core has no {}", name.to_string_lossy())),
    }
}

/// The model folder (`CLANCY_DLSS_PATH`), or `dlss\` beside `clancy.exe` if present:
/// NGX looks for its models there after the program's own folder.
pub(crate) fn model_folder() -> Option<String> {
    folder_of(std::env::var("CLANCY_DLSS_PATH").ok()).or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("dlss")))
            .filter(|d| d.is_dir())
            .map(|d| d.display().to_string())
    })
}

/// The folder a variable of the value `value` names: none where it is not
/// set, empty or blank.
fn folder_of(value: Option<String>) -> Option<String> {
    value.filter(|folder| !folder.trim().is_empty())
}

#[cfg(test)]
#[test]
fn a_variable_that_is_unset_empty_or_blank_names_no_folder() {
    for value in [None, Some(""), Some("  "), Some("\t")] {
        assert_eq!(folder_of(value.map(str::to_owned)), None, "{value:?}");
    }
    let named = Some(r"C:\Clancy\bin\dlss".to_owned());
    assert_eq!(folder_of(named.clone()), named);
}

/// NGX's own log lines (`CLANCY_DLSS_LOG=1`).
unsafe extern "C" fn ngx_log(message: *const u8, _level: u32, _feature: i32) {
    if message.is_null() {
        return;
    }
    // SAFETY: NGX passes a terminated string, valid for the call.
    let text = unsafe { std::ffi::CStr::from_ptr(message.cast()) };
    // This callback is registered only when CLANCY_DLSS_LOG=1. Keep it at INFO
    // so an opt-in NGX capture is available in ordinary release builds too;
    // the release logging cap intentionally filters DEBUG events.
    tracing::info!(
        "NGX: the library says: {}",
        text.to_string_lossy().trim_end()
    );
}

/// Which layout the core's parameter maps have: an integer and a float set
/// and read back on a map of its own. None if neither layout reads them.
fn probe(allocate: GetParams, destroy: DestroyParams) -> Option<Layout> {
    for layout in LAYOUTS {
        let mut params = std::ptr::null_mut();
        // SAFETY: the core's export; it writes the map's pointer.
        if !succeeded(unsafe { allocate(&mut params) }) || params.is_null() {
            return None;
        }
        let map = Map { params, layout };
        map.set_u32(c"clancy.probe.u32", 0x1234_5678);
        map.set_f32(c"clancy.probe.f32", 2.5);
        let whole = map.get_u32(c"clancy.probe.u32") == Some(0x1234_5678)
            && map.get(layout.get_f32, c"clancy.probe.f32").map(|v| v as u32) == Some(2.5f32.to_bits());
        // SAFETY: a map from `allocate`.
        unsafe { destroy(params) };
        if whole {
            return Some(layout);
        }
    }
    None
}

/// The preset NGX is asked when `CLANCY_DLSS_PRESET` names none: K before
/// Ada (RTX 20/30), M from Ada on and on any other adapter.
fn default_preset(arch: crate::mfg::Arch) -> u32 {
    use crate::mfg::Arch;
    match arch {
        Arch::AmpereTuring => PRESET_K,
        Arch::Ada | Arch::Blackwell | Arch::Other => PRESET_M,
    }
}

/// The preset asked (`CLANCY_DLSS_PRESET`: a letter or the number), else
/// `default`, and whether `CLANCY_DLSS_PRESET` named it. Read once, at NGX's
/// start: a value it does not know is said once.
fn preset(default: u32) -> (u32, bool) {
    let value = std::env::var("CLANCY_DLSS_PRESET").ok();
    let named = value.as_deref().is_some_and(|v| !v.trim().is_empty());
    match parse_preset(value.as_deref(), default) {
        Ok(preset) => (preset, named),
        Err(v) => {
            tracing::warn!(
                "CLANCY_DLSS_PRESET=\"{v}\" is no preset NGX has (A to O, or 0 to 15): \
                 preset {} is asked",
                preset_name(default)
            );
            (default, false)
        }
    }
}

/// `CLANCY_DLSS_PRESET`'s value as NGX's preset number: `A`..`O` are 1..15,
/// and a number is taken as it is if NGX has it (0, its default, to 15).
/// Unset or blank is `default`; anything else is the trimmed value, refused.
fn parse_preset(value: Option<&str>, default: u32) -> Result<u32, &str> {
    let v = value.unwrap_or("").trim();
    if v.is_empty() {
        return Ok(default);
    }
    match v.parse::<u32>() {
        Ok(n @ 0..=15) => Ok(n),
        Ok(_) => Err(v),
        Err(_) => match v.to_ascii_uppercase().as_bytes() {
            [c @ b'A'..=b'O'] => Ok(u32::from(c - b'A') + 1),
            _ => Err(v),
        },
    }
}

fn preset_name(preset: u32) -> String {
    match preset {
        1..=15 => char::from(b'A' + (preset - 1) as u8).to_string(),
        n => n.to_string(),
    }
}

/// Makes NGX ready on the host device, before the title runs: loads the
/// core, initialises it with a project identifier, asks whether DLSS is
/// there and checks the parameter maps' layout. Ok: the line to print;
/// Err: why DLSS is not used.
pub fn prepare() -> Result<String, String> {
    let _zone = clancy_tracy::zone!("upscaler: prepare");
    let host = crate::host::host().ok_or("no host D3D12 device")?;
    let (module, core) = load_core()?;
    let init = export(module, c"NVSDK_NGX_D3D12_Init_ProjectID")?;
    let get_capability = export(module, c"NVSDK_NGX_D3D12_GetCapabilityParameters")?;
    let allocate = export(module, c"NVSDK_NGX_D3D12_AllocateParameters")?;
    let destroy = export(module, c"NVSDK_NGX_D3D12_DestroyParameters")?;
    let create = export(module, c"NVSDK_NGX_D3D12_CreateFeature")?;
    let evaluate = export(module, c"NVSDK_NGX_D3D12_EvaluateFeature")?;
    let release = export(module, c"NVSDK_NGX_D3D12_ReleaseFeature")?;
    // SAFETY: the core's exports, of these signatures (`nvsdk_ngx.h`).
    let (init, get_capability, allocate, destroy, create, evaluate, release): (
        InitProjectId,
        GetParams,
        GetParams,
        DestroyParams,
        CreateFeature,
        EvaluateFeature,
        ReleaseFeature,
    ) = unsafe {
        (
            std::mem::transmute::<usize, InitProjectId>(init),
            std::mem::transmute::<usize, GetParams>(get_capability),
            std::mem::transmute::<usize, GetParams>(allocate),
            std::mem::transmute::<usize, DestroyParams>(destroy),
            std::mem::transmute::<usize, CreateFeature>(create),
            std::mem::transmute::<usize, EvaluateFeature>(evaluate),
            std::mem::transmute::<usize, ReleaseFeature>(release),
        )
    };
    // The model's folder, searched after the program's own (or `dlss\` beside `clancy.exe`),
    // plus `streamline\` beside `clancy.exe` if present so locally staged NGX modules such as
    // `nvngx_latewarp.dll` are discovered from either folder.
    let model = model_folder();
    let mut search_dirs: Vec<String> = Vec::new();
    if let Some(m) = &model {
        search_dirs.push(m.clone());
    }
    if let Some(sl_dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("streamline")))
        .filter(|d| d.is_dir())
        .map(|d| d.display().to_string())
        && !search_dirs.iter().any(|existing| existing.eq_ignore_ascii_case(&sl_dir))
    {
        search_dirs.push(sl_dir);
    }
    // Kept for the run: NGX may look in the folders after init returns.
    let paths: &'static [*const u16] = Box::leak(
        search_dirs
            .iter()
            .map(|p| Box::leak(wide(p).into_boxed_slice()).as_ptr())
            .collect(),
    );
    let log = std::env::var_os("CLANCY_DLSS_LOG").is_some_and(|v| v == "1");
    let info: &'static CommonInfo = Box::leak(Box::new(CommonInfo {
        paths: if paths.is_empty() { std::ptr::null() } else { paths.as_ptr() },
        path_count: paths.len() as u32,
        internal: std::ptr::null_mut(),
        log: log.then_some(ngx_log as LogCallback),
        log_level: u32::from(log),
        other_sinks_off: false,
    }));
    // NGX writes its own files (logs) under this folder.
    let data = wide(&std::env::temp_dir().to_string_lossy());
    // A project identifier of ours (GUID form), engine "custom".
    const PROJECT: &std::ffi::CStr = c"6e0c1f52-5b0a-4c1e-9d63-2f1a7c9b4d10";
    // SAFETY: the export, with terminated strings, the live host device and
    // an information block that outlives the call.
    let result = unsafe {
        init(
            PROJECT.as_ptr().cast(),
            NGX_ENGINE_CUSTOM,
            c"1.0".as_ptr().cast(),
            data.as_ptr(),
            host.device.as_raw(),
            NGX_VERSION_API,
            info,
        )
    };
    if !succeeded(result) {
        return Err(format!(
            "NGX init refused ({}; core {core})",
            result_text(result)
        ));
    }
    let layout = probe(allocate, destroy).ok_or("NGX's parameter maps have neither known layout")?;
    let mut caps = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { get_capability(&mut caps) };
    if !succeeded(result) || caps.is_null() {
        return Err(format!(
            "NGX gave no capability parameters ({})",
            result_text(result)
        ));
    }
    let map = Map { params: caps, layout };
    let available = map.get_i32(c"SuperSampling.Available");
    let old_driver = map.get_i32(c"SuperSampling.NeedsUpdatedDriver");
    let init_result = map.get_i32(c"SuperSampling.FeatureInitResult");
    // SAFETY: a map from `get_capability`, which the caller destroys.
    unsafe { destroy(caps) };
    if old_driver.is_some_and(|v| v != 0) {
        return Err("DLSS needs a newer driver".to_owned());
    }
    if available != Some(1) {
        return Err(format!(
            "DLSS is not available (SuperSampling.Available {available:?}, FeatureInitResult {}; \
             model folder {})",
            init_result_text(init_result),
            model.as_deref().unwrap_or("none: CLANCY_DLSS_PATH unset")
        ));
    }
    let arch = crate::mfg::arch();
    let (preset, named) = preset(default_preset(arch));
    let source = match (named, arch) {
        (true, _) => "CLANCY_DLSS_PRESET",
        (false, crate::mfg::Arch::AmpereTuring) => "default for RTX 20/30",
        (false, _) => "default",
    };
    let negate_jitter = parse_negate_jitter(std::env::var("CLANCY_DLSS_JITTER").ok().as_deref());
    let _ = NGX.set(Ngx {
        capability: get_capability,
        allocate,
        destroy,
        create,
        evaluate,
        release,
        layout,
        preset,
        negate_jitter,
    });
    let _ = crate::dlssd::prepare();
    Ok(format!(
        "NGX core {core}, model folder {}, preset {} ({source}), parameter maps with {}{}",
        model.as_deref().unwrap_or("none (the program's own)"),
        preset_name(preset),
        layout.name,
        if negate_jitter { ", jitter negated (CLANCY_DLSS_JITTER=negate)" } else { "" }
    ))
}

/// `CLANCY_DLSS_JITTER=negate`, as [`clancy_core::switch::word`] reads it.
fn parse_negate_jitter(value: Option<&str>) -> bool {
    let value = value.map(std::ffi::OsStr::new);
    clancy_core::switch::word_in("CLANCY_DLSS_JITTER", value, &["negate"]).is_some()
}

/// The title's mode pick went through the detour: `picked` is what the
/// title's function gave, `answered` what the title is told.
pub fn mode_picked(picked: u32, answered: u32) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if picked != answered && !SAID.swap(true, Relaxed) {
        tracing::debug!(picked, answered, "upscaler: the title's mode pick answered with FidelityFX in place of its own, run by DLSS or FSR");
    }
    FORCED.fetch_add(u64::from(picked != answered), Relaxed);
}

/// A DLSS feature and the parameter map it is evaluated with. Released
/// when the last share goes: the context's, and each host list's that
/// evaluated it ([`crate::host::HostList::hold`]), let go once it has run.
struct Feature {
    handle: usize,
    params: usize,
    history: History,
    /// Render and output size it was made for.
    render: [u32; 2],
    output: [u32; 2],
    /// Made to find the exposure itself (the context's flag, or a dispatch
    /// without an exposure texture).
    auto_exposure: bool,
}

/// Only the dispatch following a successful evaluation can reproject from
/// this feature's history, and only within a second of it ([`LastRun`]).
/// The title's motion vectors span one frame.
#[derive(Default)]
struct History {
    /// Context dispatches start at one. Zero means the feature has no history.
    next_dispatch: AtomicU64,
    /// When the feature was last evaluated.
    last: LastRun,
}

impl History {
    /// Called under the NGX lock, together with the evaluation, at `now_us`
    /// ([`crate::host::now_us`]).
    fn needs_reset(&self, dispatch: u64, title_reset: bool, now_us: u64) -> bool {
        title_reset || self.next_dispatch.load(Relaxed) != dispatch || self.last.stale(now_us)
    }

    /// Whether the history is older than a pause ([`LastRun::stale`]) at `now_us`.
    fn paused(&self, now_us: u64) -> bool {
        self.next_dispatch.load(Relaxed) != 0 && self.last.stale(now_us)
    }

    /// Whether the feature has a history that `dispatch` does not follow:
    /// one or more dispatches since its last evaluation never reached NGX.
    fn skipped(&self, dispatch: u64) -> bool {
        let next = self.next_dispatch.load(Relaxed);
        next != 0 && next != dispatch
    }

    fn evaluated(&self, dispatch: u64, result: u32, now_us: u64) {
        self.next_dispatch.store(if succeeded(result) { dispatch.wrapping_add(1) } else { 0 }, Relaxed);
        self.last.ran(now_us);
    }
}

/// How long an upscaler's history may go unused before the next dispatch
/// starts anew: a pause or a menu leaves the title's dispatches consecutive
/// while the last picture the history holds is old, and the frames after it
/// would carry that picture on (ghosting).
const PAUSE_US: u64 = 1_000_000;

/// When an upscaler's history was last added to (DLSS's evaluations, FSR's
/// dispatches the runtime recorded), on the host's monotonic clock
/// ([`crate::host::now_us`]): the first dispatch more than [`PAUSE_US`]
/// later restarts it (`CLANCY_UPSCALER_PAUSE_RESET`, on unless `0`). Holds
/// the microseconds plus one; zero for never.
#[derive(Default)]
pub(crate) struct LastRun(AtomicU64);

impl LastRun {
    /// Whether the history is too old at `now_us` to reproject from.
    pub(crate) fn stale(&self, now_us: u64) -> bool {
        pause_reset() && stale_at(self.0.load(Relaxed), now_us)
    }

    /// The history was added to at `now_us`.
    pub(crate) fn ran(&self, now_us: u64) {
        self.0.store(now_us.saturating_add(1), Relaxed);
    }
}

/// Whether a history last added to at `stamp` (a [`LastRun`]'s word: zero
/// for never) is older than [`PAUSE_US`] at `now_us`. One stamped after
/// `now_us` was read (by another thread) is not.
fn stale_at(stamp: u64, now_us: u64) -> bool {
    stamp != 0 && now_us.saturating_sub(stamp - 1) > PAUSE_US
}

/// `CLANCY_UPSCALER_PAUSE_RESET` (on unless `0`): DLSS's and FSR's history
/// restarts after a pause ([`LastRun`]). Read once.
fn pause_reset() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("CLANCY_UPSCALER_PAUSE_RESET").is_none()
            || clancy_core::switch::on("CLANCY_UPSCALER_PAUSE_RESET");
        tracing::info!(on, "upscaler: the history restarts after more than a second unused (CLANCY_UPSCALER_PAUSE_RESET)");
        on
    })
}

impl Drop for Feature {
    fn drop(&mut self) {
        let Some(ngx) = NGX.get() else { return };
        let _held = lock();
        // SAFETY: a handle and a map from the core, used by nothing that is
        // still to run (every list that evaluated it held a share).
        unsafe {
            let result = (ngx.release)(self.handle as *mut c_void);
            if !succeeded(result) {
                tracing::warn!(result = %result_text(result), "DLSS: a feature could not be released");
            }
            (ngx.destroy)(self.params as *mut Params);
        }
        RELEASED.fetch_add(1, Relaxed);
    }
}

/// A context the title made.
struct Context {
    flags: u32,
    max_render: [u32; 2],
    max_upscale: [u32; 2],
    feature: Mutex<Option<Arc<Feature>>>,
    /// Includes dispatches for which the title's list or inputs were unavailable.
    dispatches: AtomicU64,
    /// What the last feature that could not be made was asked for (render
    /// and output size, auto exposure): not tried again as long as the
    /// title asks the same.
    refused: Mutex<Option<([u32; 2], [u32; 2], bool)>>,
    /// What the title described at the context's making, for the FSR side
    /// of a change while it runs ([`Context::follow`]).
    made: crate::fsr::Made,
    /// The upscaler that answers this context's dispatches now: [`DLSS`],
    /// [`FSR`] or [`DITTO`].
    upscaler: AtomicU32,
    /// An upscaler whose side could not be made for a change while the
    /// title runs: not tried again on this context. Zero for none.
    refused_change: AtomicU32,
    /// For FSR or DittoSR: the runtime's side ([`crate::fsr`]); none, for
    /// DLSS. Taken by a copy for each query and dispatch ([`Context::fsr`]).
    fsr: Mutex<Option<crate::fsr::Context>>,
    /// Optional DLSS Ray Reconstruction feature (`CLANCY_DLSS_RR=1`).
    rr_feature: Mutex<Option<Arc<crate::dlssd::Feature>>>,
    /// Last refused RR create request `(render, output, auto_exposure)`.
    rr_refused: Mutex<Option<([u32; 2], [u32; 2], bool)>>,
    /// Temporal history tracker for DLSS Ray Reconstruction evaluations.
    rr_history: History,
    /// True if the previous successful dispatch ran DLSS-RR (forces reset on SR<->RR switch).
    last_was_rr: AtomicBool,
    /// True if `rr_feature` or `rr_refused` holds state to release when RR is disabled.
    rr_has_state: AtomicBool,
    /// True if `feature` (SR) holds a cached NGX feature to release while RR is active.
    sr_has_feature: AtomicBool,
    /// Consecutive successful DLSS-RR evaluations (hysteresis before releasing idle SR).
    rr_streak: AtomicU32,
}

/// Changes of upscaler made while the title ran, without its frame reset
/// ([`render_frame_begins`]), and the contexts that followed one
/// ([`Context::follow`]), since the start.
static LIVE_CHANGES: AtomicU64 = AtomicU64::new(0);
static FOLLOWED: AtomicU64 = AtomicU64::new(0);

/// The FidelityFX runtime of `upscaler` ([`FSR`] or [`DITTO`]).
fn library(upscaler: u32) -> crate::ffx::Library {
    if upscaler == DITTO { crate::ffx::Library::Ditto } else { crate::ffx::Library::Amd }
}

impl Context {
    /// The FSR side as it is now: a copy, which keeps the runtime's context
    /// for the caller's use whatever a change does meanwhile.
    fn fsr(&self) -> Option<crate::fsr::Context> {
        self.fsr.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Before a dispatch: where what the title is answered with names
    /// another of the layer's upscalers than the one this context runs (a
    /// change while the title runs, [`render_frame_begins`]), that one's
    /// side is made here and the old one's let go. What the old side
    /// recorded keeps it alive until its lists have run (their holds). The
    /// new side's history starts at its first dispatch: a DLSS feature is
    /// made then with none, and an FSR or DittoSR context is made to
    /// restart. A side that cannot be made leaves the old one, said, and is
    /// not tried again on this context.
    fn follow(&self) {
        let want = match TAKEN.load(Relaxed) {
            NOT_TAKEN => return,
            taken => upscaler_of(taken),
        };
        let unchanged = |now: u32| {
            want == now || !matches!(want, DLSS | FSR | DITTO) || self.refused_change.load(Relaxed) == want || !ready(want)
        };
        if unchanged(self.upscaler.load(Relaxed)) {
            return;
        }
        let _zone = clancy_tracy::zone!("upscaler: change while the title runs");
        let mut side = self.fsr.lock().unwrap_or_else(|e| e.into_inner());
        // Under the lock: a dispatch of another thread may have followed first.
        let now = self.upscaler.load(Relaxed);
        if unchanged(now) {
            return;
        }
        let old_side = match want {
            FSR | DITTO => {
                let (fsr, code) = crate::fsr::create(library(want), &self.made, true);
                if code != FFX_OK {
                    drop(side);
                    self.refused_change.store(want, Relaxed);
                    CHANGE_REFUSED.store(want, Relaxed);
                    tracing::error!(
                        from = name(now),
                        to = name(want),
                        result = code,
                        "upscaler: the new upscaler's context could not be made while the title runs; the one before \
                         it goes on until the next start"
                    );
                    return;
                }
                side.replace(fsr)
            }
            _ => side.take(),
        };
        // The old DLSS side: its features, released once their lists ran.
        let (old_feature, old_rr) = if now == DLSS {
            self.sr_has_feature.store(false, Relaxed);
            self.rr_has_state.store(false, Relaxed);
            self.last_was_rr.store(false, Relaxed);
            self.rr_streak.store(0, Relaxed);
            *self.refused.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *self.rr_refused.lock().unwrap_or_else(|e| e.into_inner()) = None;
            (
                self.feature.lock().unwrap_or_else(|e| e.into_inner()).take(),
                self.rr_feature.lock().unwrap_or_else(|e| e.into_inner()).take(),
            )
        } else {
            (None, None)
        };
        self.upscaler.store(want, Relaxed);
        drop(side);
        // Let go outside the locks: a feature's drop takes the NGX lock.
        drop((old_side, old_feature, old_rr));
        FOLLOWED.fetch_add(1, Relaxed);
        tracing::info!(from = name(now), to = name(want), "upscaler: the title's context runs the new upscaler from this dispatch on");
    }
}

/// Since the start: features made and released, the detour's answers that
/// were not the title's.
static CREATED: AtomicU64 = AtomicU64::new(0);
static RELEASED: AtomicU64 = AtomicU64::new(0);
static FORCED: AtomicU64 = AtomicU64::new(0);
/// Since the last report: evaluations, failed evaluations or creations,
/// resets asked, dispatches with nothing recorded (no host list or
/// resource), dispatches without an exposure texture, queries by type
/// (phase count, jitter, memory, other), and descriptions not known.
static EVALUATED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static RESETS: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static NO_EXPOSURE: AtomicU64 = AtomicU64::new(0);
static QUERIES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// The last dispatch's render and output size.
static SIZES: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
/// The jitter passed since the last report: x and y, least and most.
static JITTER: Mutex<Option<[f32; 4]>> = Mutex::new(None);
/// Diagnostics: the pre-exposure passed since the last report, least and
/// most, and how many were not finite.
#[cfg(feature = "diagnostics")]
static PRE_EXPOSURE: Mutex<Option<([f32; 2], u64)>> = Mutex::new(None);

/// Diagnostics: what a dispatch asks, as far as it stays the same from
/// frame to frame: the five resources (colour, depth, motion vectors,
/// exposure, output), the render and output sizes, a reset, and whether
/// the pre-exposure and the frame's time are finite and above 0.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Asked {
    resources: [usize; 5],
    sizes: [u32; 4],
    reset: bool,
    sound: [bool; 2],
}

/// Diagnostics: a line at each dispatch that asks something other than the
/// one before it ([`Asked`]), the first 200: the log then has the frame at
/// which the title changed a resource, asked a reset or passed a value no
/// evaluation can use (a picture that goes black and stays so after a
/// change of scene is one of these, or is not the upscaler's).
#[cfg(feature = "diagnostics")]
fn asked(now: Asked, pre_exposure: f32, frame_ms: f32) {
    static LAST: Mutex<Option<Asked>> = Mutex::new(None);
    static SAID: AtomicU64 = AtomicU64::new(0);
    {
        let mut p = PRE_EXPOSURE.lock().unwrap_or_else(|e| e.into_inner());
        let p = p.get_or_insert(([f32::MAX, f32::MIN], 0));
        if pre_exposure.is_finite() {
            p.0 = [p.0[0].min(pre_exposure), p.0[1].max(pre_exposure)];
        } else {
            p.1 += 1;
        }
    }
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == Some(now) {
        return;
    }
    let first = last.is_none();
    *last = Some(now);
    drop(last);
    if first || SAID.fetch_add(1, Relaxed) >= 200 {
        return;
    }
    let [colour, depth, vectors, exposure, output] = now.resources;
    tracing::debug!(
        frame = crate::frame::current(),
        colour = format_args!("{colour:#x}"),
        depth = format_args!("{depth:#x}"),
        motion_vectors = format_args!("{vectors:#x}"),
        exposure = format_args!("{exposure:#x}"),
        output = format_args!("{output:#x}"),
        render = format_args!("{}x{}", now.sizes[0], now.sizes[1]),
        upscale = format_args!("{}x{}", now.sizes[2], now.sizes[3]),
        reset = now.reset,
        pre_exposure,
        frame_ms,
        "upscaler: a dispatch asks other than the one before it"
    );
}

fn header_type(desc: *const u8) -> u64 {
    // SAFETY: the title passes a description, its type first.
    unsafe { desc.cast::<u64>().read_unaligned() }
}

fn read<T: Copy>(desc: *const u8, offset: usize) -> T {
    // SAFETY: a field of the description the title passed, by the layout
    // of `ffx_upscale.h`.
    unsafe { desc.add(offset).cast::<T>().read_unaligned() }
}

/// `ffxCreateContext(context, description, allocator)`: a context for the
/// upscaler taken ([`upscaler_of`]), fixed for its life; with the title's
/// own taken (the title took the FidelityFX path itself), for the default.
/// A context is written whatever the runtime answered: the title does not
/// test the result (`gctx_ffx_fsr_create_context_q`).
///
/// # Safety
/// Called by the title: `context` is null or its writable slot, `desc` null
/// or its description.
pub unsafe extern "system" fn create_context(context: *mut *mut c_void, desc: *const u8, _alloc: *const c_void) -> u32 {
    let _zone = clancy_tracy::zone!("upscaler: create context");
    if context.is_null() || desc.is_null() {
        return FFX_PARAMETER;
    }
    if header_type(desc) != CREATE_UPSCALE {
        once_unknown("create", header_type(desc));
        return FFX_UNKNOWN_DESCTYPE;
    }
    let upscaler = match upscaler_of(taken()) {
        OWN => [DLSS, FSR, DITTO].into_iter().find(|&u| ready(u)).unwrap_or(DLSS),
        u => u,
    };
    let made = crate::fsr::made_of(desc);
    let (fsr, code) = match upscaler {
        FSR | DITTO => {
            let (fsr, code) = crate::fsr::create(library(upscaler), &made, false);
            (Some(fsr), code)
        }
        _ => (None, FFX_OK),
    };
    let ctx = Context {
        flags: read(desc, 0x10),
        max_render: [read(desc, 0x14), read(desc, 0x18)],
        max_upscale: [read(desc, 0x1C), read(desc, 0x20)],
        feature: Mutex::new(None),
        dispatches: AtomicU64::new(0),
        refused: Mutex::new(None),
        made,
        upscaler: AtomicU32::new(upscaler),
        refused_change: AtomicU32::new(0),
        fsr: Mutex::new(fsr),
        rr_feature: Mutex::new(None),
        rr_refused: Mutex::new(None),
        rr_history: History::default(),
        last_was_rr: AtomicBool::new(false),
        rr_has_state: AtomicBool::new(false),
        sr_has_feature: AtomicBool::new(false),
        rr_streak: AtomicU32::new(0),
    };
    tracing::info!(
        upscaler = name(upscaler),
        flags = format_args!("{:#x}", ctx.flags),
        hdr = ctx.flags & FFX_HDR != 0,
        depth_inverted = ctx.flags & FFX_DEPTH_INVERTED != 0,
        auto_exposure = ctx.flags & FFX_AUTO_EXPOSURE != 0,
        max_render = format_args!("{}x{}", ctx.max_render[0], ctx.max_render[1]),
        max_upscale = format_args!("{}x{}", ctx.max_upscale[0], ctx.max_upscale[1]),
        "upscaler: the title made its FidelityFX context"
    );
    // SAFETY: the title's slot for the context.
    unsafe { context.write(Box::into_raw(Box::new(ctx)).cast()) };
    code
}

/// `ffxDestroyContext(context, allocator)`.
///
/// # Safety
/// Called by the title: `context` is null or its slot, holding null or what
/// [`create_context`] wrote.
pub unsafe extern "system" fn destroy_context(context: *mut *mut c_void, _alloc: *const c_void) -> u32 {
    if context.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = unsafe { context.read() };
    if ctx.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: made by `create_context`; the title destroys it once.
    drop(unsafe { Box::from_raw(ctx.cast::<Context>()) });
    // SAFETY: the title's slot.
    unsafe { context.write(std::ptr::null_mut()) };
    tracing::debug!("upscaler: the title destroyed its FidelityFX context");
    FFX_OK
}

/// FSR's Halton number (`ffx_fsr3upscaler.cpp` `halton`).
fn halton(index: i32, base: i32) -> f32 {
    let (mut f, mut result) = (1.0f32, 0.0f32);
    let mut current = index;
    while current > 0 {
        f /= base as f32;
        result += f * (current % base) as f32;
        current = (current as f32 / base as f32).floor() as i32;
    }
    result
}

/// `ffxQuery(context, description)`: on an FSR context the runtime's
/// answer ([`crate::fsr::query`]), else answered here.
///
/// # Safety
/// Called by the title: `context` is null or its slot, holding null or what
/// [`create_context`] wrote; `desc` null or its description.
pub unsafe extern "system" fn query(context: *mut *mut c_void, desc: *mut u8) -> u32 {
    if desc.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = if context.is_null() { std::ptr::null_mut() } else { unsafe { context.read() } };
    if !ctx.is_null() {
        // SAFETY: made by `create_context`, alive until the title destroys
        // it.
        let ctx = unsafe { &*ctx.cast::<Context>() };
        if let Some(fsr) = ctx.fsr()
            && let Some(code) = crate::fsr::query(&fsr, desc)
        {
            let i = match header_type(desc) {
                QUERY_PHASE_COUNT => 0,
                QUERY_JITTER_OFFSET => 1,
                _ => 2,
            };
            QUERIES[i].fetch_add(1, Relaxed);
            return code;
        }
    }
    let desc = desc.cast_const();
    match header_type(desc) {
        QUERY_PHASE_COUNT => {
            QUERIES[0].fetch_add(1, Relaxed);
            let render: u32 = read(desc, 0x10);
            let display: u32 = read(desc, 0x14);
            let out: *mut i32 = read(desc, 0x18);
            if render == 0 || out.is_null() {
                return FFX_PARAMETER;
            }
            // As FSR: 8 times the ratio of pixel areas.
            let count = (8.0f32 * (display as f32 / render as f32).powf(2.0)) as i32;
            // SAFETY: the title's out pointer.
            unsafe { out.write(count) };
            FFX_OK
        }
        QUERY_JITTER_OFFSET => {
            QUERIES[1].fetch_add(1, Relaxed);
            let index: i32 = read(desc, 0x10);
            let count: i32 = read(desc, 0x14);
            let (x, y): (*mut f32, *mut f32) = (read(desc, 0x18), read(desc, 0x20));
            if count <= 0 || x.is_null() || y.is_null() {
                return FFX_PARAMETER;
            }
            let i = index.rem_euclid(count) + 1;
            // SAFETY: the title's out pointers.
            unsafe {
                x.write(halton(i, 2) - 0.5);
                y.write(halton(i, 3) - 0.5);
            }
            FFX_OK
        }
        QUERY_GPU_MEMORY => {
            QUERIES[2].fetch_add(1, Relaxed);
            let out: *mut u64 = read(desc, 0x10);
            if out.is_null() {
                return FFX_PARAMETER;
            }
            // SAFETY: `FfxApiEffectMemoryUsage`: total, aliasable.
            unsafe {
                out.write_unaligned(0);
                out.add(1).write_unaligned(0);
            }
            FFX_OK
        }
        other => {
            QUERIES[3].fetch_add(1, Relaxed);
            once_unknown("query", other);
            FFX_UNKNOWN_DESCTYPE
        }
    }
}

fn once_unknown(call: &str, kind: u64) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::warn!(call, kind = format_args!("{kind:#x}"), "DLSS: a FidelityFX description of a kind not answered (said once)");
    }
}

fn once_failed(what: &str, result: u32) {
    FAILED.fetch_add(1, Relaxed);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::error!(
            what,
            result = %result_text(result),
            "DLSS: a call failed; the title's upscaled picture is not written (said once; counted)"
        );
    }
}

/// The perf-quality value for a render-to-output ratio. A size on the
/// title's grid ([`GRID`]) lies a little to either side of its mode's
/// ratio.
fn perf_quality(ratio: f32) -> i32 {
    match ratio {
        r if r >= 0.98 => 5,  // DLAA
        r if r >= 0.65 => 2,  // MaxQuality (0.667)
        r if r >= 0.57 => 1,  // Balanced (0.58)
        r if r >= 0.49 => 0,  // MaxPerf (0.5)
        _ => 3,               // UltraPerformance (0.333)
    }
}

fn dlss_create_flags(ctx_flags: u32, auto_exposure: bool) -> i32 {
    let mut flags = 0;
    if ctx_flags & FFX_HDR != 0 {
        flags |= DLSS_IS_HDR;
    }
    if ctx_flags & FFX_DISPLAY_RESOLUTION_MV == 0 {
        flags |= DLSS_MV_LOW_RES;
    }
    if ctx_flags & FFX_MV_JITTERED != 0 {
        flags |= DLSS_MV_JITTERED;
    }
    if ctx_flags & FFX_DEPTH_INVERTED != 0 {
        flags |= DLSS_DEPTH_INVERTED;
    }
    if auto_exposure {
        flags |= DLSS_AUTO_EXPOSURE;
    }
    flags
}

/// Makes a feature on `list` for a render size up to `render` and an output
/// of `output`.
fn make_feature(
    ngx: &Ngx,
    ctx: &Context,
    list: *mut c_void,
    render: [u32; 2],
    output: [u32; 2],
    auto_exposure: bool,
) -> Option<Feature> {
    let _zone = clancy_tracy::zone!("upscaler: make the feature");
    let mut params = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { (ngx.allocate)(&mut params) };
    if !succeeded(result) || params.is_null() {
        once_failed("allocating a parameter map", result);
        return None;
    }
    let map = Map { params, layout: ngx.layout };
    let quality = perf_quality(render[0] as f32 / output[0].max(1) as f32);
    let flags = dlss_create_flags(ctx.flags, auto_exposure);
    map.set_u32(c"CreationNodeMask", 1);
    map.set_u32(c"VisibilityNodeMask", 1);
    map.set_u32(c"Width", render[0]);
    map.set_u32(c"Height", render[1]);
    map.set_u32(c"OutWidth", output[0]);
    map.set_u32(c"OutHeight", output[1]);
    map.set_i32(c"PerfQualityValue", quality);
    map.set_i32(c"DLSS.Feature.Create.Flags", flags);
    map.set_i32(c"DLSS.Enable.Output.Subrects", 0);
    map.set_i32(c"FreeMemOnReleaseFeature", 1);
    for hint in [
        c"DLSS.Hint.Render.Preset.DLAA",
        c"DLSS.Hint.Render.Preset.Quality",
        c"DLSS.Hint.Render.Preset.Balanced",
        c"DLSS.Hint.Render.Preset.Performance",
        c"DLSS.Hint.Render.Preset.UltraPerformance",
        c"DLSS.Hint.Render.Preset.UltraQuality",
    ] {
        map.set_u32(hint, ngx.preset);
    }
    let mut handle = std::ptr::null_mut();
    // (What the feature takes of the card is in no pool of the account:
    // the system's figures around its making say it.)
    let memory = |when| {
        if let Some(host) = crate::host::host() {
            host.log_video_memory(when);
        }
    };
    memory("right before the DLSS feature is made");
    // SAFETY: an open host list, a map of the core's and its out pointer.
    let result = unsafe { (ngx.create)(list, NGX_FEATURE_SUPER_SAMPLING, params, &mut handle) };
    memory("right after the DLSS feature is made");
    if !succeeded(result) || handle.is_null() {
        // SAFETY: a map from `allocate`.
        unsafe { (ngx.destroy)(params) };
        once_failed("creating the feature", result);
        return None;
    }
    CREATED.fetch_add(1, Relaxed);
    crate::sessionwatch::made(crate::sessionwatch::Made::Upscaler, 0);
    tracing::info!(
        render = format_args!("{}x{}", render[0], render[1]),
        output = format_args!("{}x{}", output[0], output[1]),
        perf_quality = quality,
        preset = preset_name(ngx.preset),
        flags = format_args!("{flags:#x}"),
        "DLSS: feature made"
    );
    Some(Feature {
        handle: handle as usize,
        params: params as usize,
        history: History::default(),
        render,
        output,
        auto_exposure,
    })
}

/// Whether an upscaler can be given a dispatch of these sizes: none of the
/// render or output sides is zero. (A dispatch with one records nothing:
/// the runtimes' answer to it is not known, and nothing comes of it.)
pub(crate) fn sizes_usable(render: [u32; 2], upscale: [u32; 2]) -> bool {
    !render.contains(&0) && !upscale.contains(&0)
}

/// A dispatch left out for its sizes ([`sizes_usable`], `crate::fsr`'s
/// maxima), said once; the caller counts it with those that recorded
/// nothing. The output keeps what it had, as for a dispatch whose resources
/// have no host copy.
pub(crate) fn refuse_sizes(upscaler: &str, render: [u32; 2], upscale: [u32; 2]) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::warn!(
            upscaler,
            render = format_args!("{}x{}", render[0], render[1]),
            upscale = format_args!("{}x{}", upscale[0], upscale[1]),
            "upscaler: a dispatch of sizes the upscaler cannot take recorded nothing, and the output keeps what it had \
             (said once; counted)"
        );
    }
}

/// The title's pre-exposure as an upscaler takes it: one that is not a
/// finite number above zero (NaN, infinite, zero, negative) is 1.0, no
/// exposure applied. The upscaler divides the colour by it.
pub(crate) fn sanitize_pre_exposure(pre_exposure: f32) -> f32 {
    if pre_exposure.is_finite() && pre_exposure > 0.0 { pre_exposure } else { 1.0 }
}

/// A title resource's host copy, made readable as a draw's shader view is
/// (`draw.rs` `readable`): the title hands its upscaler inputs in a layout
/// shaders read them in.
pub(crate) fn input_resource<'a>(list: &crate::host::HostList, resource: This) -> Option<&'a ID3D12Resource> {
    const NON_PIXEL_SHADER_RESOURCE: u32 = 0x40;
    if resource.is_null() {
        return None;
    }
    let aliased = crate::resource::alias_of(resource).is_some_and(|source| crate::texture::alias(list, resource, source));
    #[cfg(feature = "diagnostics")]
    if !aliased
        && let Some(t) = crate::resource::host_resource(resource)
        && crate::texture::title_written(t)
    {
        crate::texture::used(resource);
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = aliased;
    crate::list::uses(list, resource, NON_PIXEL_SHADER_RESOURCE);
    crate::resource::host_resource(resource)
}

/// The output's host copy: the title hands its upscaler an output in the
/// unordered access layout.
pub(crate) fn output_resource<'a>(list: &crate::host::HostList, resource: This) -> Option<&'a ID3D12Resource> {
    const UNORDERED_ACCESS: u32 = 0x8;
    if resource.is_null() {
        return None;
    }
    crate::list::uses(list, resource, UNORDERED_ACCESS);
    crate::resource::host_resource(resource)
}

// The title can leave the reactive mask in
// its producer's UAV layout. input_resource() states the use; the transitions
// go through barriers::title_transition, which takes the states as legacy
// states and records them as enhanced barriers (barriers.rs:1433-1445).
const MASK_READ: u32 = 0x40; // D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
const MASK_OFFSET: usize = 0xD8;
const MASK_STATE: usize = MASK_OFFSET + std::mem::offset_of!(crate::ffx::Resource, state);
const _: () = assert!(MASK_STATE == 0x100);

/// RR and its SR fallback borrow the same title texture. The producer's
/// layout is restored once the borrow ends, also on an early return.
struct RestoreMask<F: Fn(u32, u32)> {
    transition: F,
    before: u32,
}

impl<F: Fn(u32, u32)> Drop for RestoreMask<F> {
    fn drop(&mut self) {
        (self.transition)(MASK_READ, self.before);
    }
}

/// The title's reactive mask and the transition that makes it readable, as
/// [`input_resource`] gives it: the resource, and the guard that restores
/// the producer's layout (None where it already reads, or is an alias copy
/// in COMMON, which the producer's state does not describe).
fn reactive_input<T, F: Fn(u32, u32)>(
    state: Option<u32>,
    placed_alias: bool,
    transition: F,
    input: impl FnOnce() -> Option<T>,
) -> (Option<T>, Option<RestoreMask<F>>) {
    let Some(state) = state else { return (None, None) };
    let Some(before) = crate::ffx::texture_legacy_state(state) else {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                state = format_args!("{state:#x}"),
                "DLSS: skipping title reactive mask with unsupported texture state (said once)"
            );
        }
        return (None, None);
    };
    // For a format alias the input path copies into an untracked placed
    // texture in COMMON. The producer layout does not describe that copy.
    let restore = (!placed_alias && before & MASK_READ == 0).then(|| {
        transition(before, MASK_READ);
        RestoreMask { transition, before }
    });
    match input() {
        Some(resource) => (Some(resource), restore),
        // The lookup failed: the guard drops here, undoing the transition.
        None => (None, None),
    }
}

fn clear_rr_feature(ctx: &Context) {
    let old = ctx.rr_feature.lock().unwrap_or_else(|e| e.into_inner()).take();
    // Drop outside the mutex: `Feature::drop` acquires `crate::dlss::lock()`.
    drop(old);
}

#[allow(clippy::too_many_arguments)]
/// NGX feature creation render size: clamp `max_render` to `upscale` before
/// covering the current `render`, because NGX refuses features created with
/// render dimensions larger than the output dimensions.
fn feature_render_size(max_render: [u32; 2], render: [u32; 2], upscale: [u32; 2]) -> [u32; 2] {
    [
        max_render[0].min(upscale[0]).max(render[0]),
        max_render[1].min(upscale[1]).max(render[1]),
    ]
}

fn try_eval_rr(
    ctx: &Context,
    list: &crate::host::HostList,
    state: &mut crate::draw::State,
    gb_targets: Option<crate::gbuffer::FrameTargets>,
    color: &ID3D12Resource,
    depth: &ID3D12Resource,
    vectors: &ID3D12Resource,
    exposure: Option<&ID3D12Resource>,
    title_reactive: Option<&ID3D12Resource>,
    out: &ID3D12Resource,
    render: [u32; 2],
    upscale: [u32; 2],
    jitter: [f32; 2],
    scale: [f32; 2],
    pre_exposure: f32,
    frame_ms: f32,
    planes: [f32; 2],
    fov: f32,
    reset: bool,
    dispatch: u64,
    auto_exposure: bool,
) -> Option<bool> {
    let Some(targets) = gb_targets else {
        ctx.rr_streak.store(0, Relaxed);
        crate::dlssd::note_fallback("no matching G-buffer MRT pass this frame");
        return None;
    };

    let wanted_render = feature_render_size(ctx.max_render, render, upscale);
    let asked = (wanted_render, upscale, auto_exposure);
    // Avoid running the G-buffer unpack compute pass when creation was already refused
    // for these exact parameters.
    if ctx.rr_has_state.load(Relaxed)
        && *ctx.rr_refused.lock().unwrap_or_else(|e| e.into_inner()) == Some(asked)
    {
        ctx.rr_streak.store(0, Relaxed);
        crate::dlssd::note_fallback("CreateFeature(13) previously refused");
        return None;
    }

    let depth_inverted = ctx.flags & FFX_DEPTH_INVERTED != 0;
    let aspect = render[0] as f32 / render[1].max(1) as f32;
    let camera = crate::dlssfg::current_camera_for_rr(planes, fov, depth_inverted)
        .or_else(|| crate::gbuffer::fallback_camera_for_rr(planes, fov, aspect, depth_inverted));
    let reactive_color_src = title_reactive.is_none().then_some(color);
    let hit_held = crate::gbuffer::take_hit_distance();
    let Some(unpacked) = crate::gbuffer::unpack_frame(
        list,
        state,
        render,
        targets,
        camera.map(|(_, _, basis)| basis),
        reactive_color_src,
        hit_held,
    ) else {
        ctx.rr_streak.store(0, Relaxed);
        crate::dlssd::note_fallback("G-buffer unpack pass failed");
        return None;
    };

    let mut made_here = false;
    let mut create_err: Option<String> = None;

    // Never hold `crate::dlss::lock()` across `dlssd::Feature::create`: it locks internally.
    let (rr_feature, old) = {
        let mut slot = ctx.rr_feature.lock().unwrap_or_else(|e| e.into_inner());
        let fits = slot
            .as_ref()
            .is_some_and(|f| f.fits(render, upscale, auto_exposure, crate::dlssd::RoughnessMode::PackedInNormalsW));
        let mut refused = ctx.rr_refused.lock().unwrap_or_else(|e| e.into_inner());
        if fits {
            (slot.clone(), None)
        } else if *refused == Some(asked) {
            (None, slot.take())
        } else {
            made_here = true;
            crate::cardzones::own(list, CARD_UPSCALING);
            let cdesc = crate::dlssd::CreateDesc::new(
                wanted_render,
                upscale,
                dlss_create_flags(ctx.flags, auto_exposure),
            );
            ctx.rr_has_state.store(true, Relaxed);
            match crate::dlssd::Feature::create(&list.list, &cdesc) {
                Ok(made) => {
                    *refused = None;
                    let feat = Some(Arc::new(made));
                    let old = std::mem::replace(&mut *slot, feat.clone());
                    (feat, old)
                }
                Err(err) => {
                    *refused = Some(asked);
                    create_err = Some(err);
                    (None, slot.take())
                }
            }
        }
    };
    drop(old);

    let Some(rr_feature) = rr_feature else {
        crate::gbuffer::finish_unpack_barriers(list, &unpacked);
        if made_here {
            state.after_foreign(list);
        }
        ctx.rr_streak.store(0, Relaxed);
        let reason = create_err.as_deref().unwrap_or("CreateFeature(13) previously refused");
        crate::dlssd::note_fallback(reason);
        return None;
    };

    let was_rr = ctx.last_was_rr.load(Relaxed);
    let now_us = crate::host::now_us();
    let rr_reset = ctx.rr_history.needs_reset(dispatch, reset, now_us) || !was_rr;

    crate::cardzones::own(list, "layer: upscaler (DLSS-RR)");
    crate::cardzones::own(list, CARD_UPSCALING);
    let inputs = crate::dlssd::EvalInputs {
        color,
        output: out,
        depth,
        motion_vectors: vectors,
        exposure,
        diffuse_albedo: &unpacked.diffuse_albedo,
        specular_albedo: &unpacked.specular_albedo,
        normals: &unpacked.normals,
        roughness: None,
        specular_hit_distance: unpacked.specular_hit_distance.as_ref(),
        diffuse_hit_distance: None,
        specular_mvec: None,
        reactive_mask: title_reactive.or(unpacked.reactive_mask.as_ref()),
        world_to_view: camera.map(|(v, _, _)| v),
        view_to_clip: camera.map(|(_, p, _)| p),
        render,
        jitter,
        mv_scale: scale,
        pre_exposure,
        exposure_scale: 1.0,
        frame_time_ms: frame_ms,
        reset: rr_reset,
    };
    // Never hold `crate::dlss::lock()` across `evaluate`: it locks internally.
    let eval_result = rr_feature.evaluate(&list.list, &inputs);
    crate::gbuffer::finish_unpack_barriers(list, &unpacked);
    state.after_foreign(list);
    list.hold(Box::new(rr_feature));

    match eval_result {
        Ok(()) => {
            ctx.rr_history.evaluated(dispatch, NGX_SUCCESS, now_us);
            ctx.last_was_rr.store(true, Relaxed);
            // VRAM hygiene with hysteresis: release any idle DLSS-SR feature only after
            // `SR_RELEASE_HYSTERESIS` consecutive RR successes so transient G-buffer misses
            // never thrash SR/RR creation.
            let streak = ctx.rr_streak.fetch_add(1, Relaxed).saturating_add(1);
            if streak >= SR_RELEASE_HYSTERESIS && ctx.sr_has_feature.swap(false, Relaxed) {
                let idle_sr = ctx.feature.lock().unwrap_or_else(|e| e.into_inner()).take();
                drop(idle_sr);
            }
            let reactive_src = if title_reactive.is_some() {
                "title"
            } else if unpacked.reactive_mask.is_some() {
                "hdr-luma"
            } else {
                "none"
            };
            crate::dlssd::note_evaluated(
                camera.is_some(),
                unpacked.specular_hit_distance.is_some(),
                reactive_src,
            );
            crate::overlay::perf::note_upscale([render[0], render[1]], [0, 0]);
            Some(rr_reset)
        }
        Err(rc) => {
            ctx.rr_history.evaluated(dispatch, rc, now_us);
            ctx.rr_streak.store(0, Relaxed);
            clear_rr_feature(ctx);
            crate::dlssd::note_fallback(&format!("EvaluateFeature failed ({})", result_text(rc)));
            None
        }
    }
}

/// What the card's time in the feature's making and evaluation goes under
/// (`crate::cardzones`).
pub(crate) const CARD_UPSCALING: &str = "layer: DLSS upscaling";

/// `ffxDispatch(context, description)`: on an FSR context the runtime's
/// dispatch ([`crate::fsr::dispatch`]), else DLSS evaluated where the
/// title's list stands.
///
/// # Safety
/// Called by the title: `context` is null or its slot, holding null or what
/// [`create_context`] wrote; `desc` null or its description.
pub unsafe extern "system" fn dispatch(context: *mut *mut c_void, desc: *const u8) -> u32 {
    let _zone = clancy_tracy::zone!("upscaler: evaluate");
    if context.is_null() || desc.is_null() {
        return FFX_PARAMETER;
    }
    if header_type(desc) != DISPATCH_UPSCALE {
        once_unknown("dispatch", header_type(desc));
        return FFX_UNKNOWN_DESCTYPE;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = unsafe { context.read() };
    if ctx.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: made by `create_context`, alive until the title destroys it.
    let ctx = unsafe { &*ctx.cast::<Context>() };
    ctx.follow();
    let fsr = ctx.fsr();
    let title_list = read::<usize>(desc, 0x10) as This;
    // `FfxApiResource`: the resource first, 0x30 bytes each.
    let resource = |offset: usize| read::<usize>(desc, offset) as This;
    let (color, depth, vectors, exposure, title_mask, out) = (
        resource(0x18),
        resource(0x48),
        resource(0x78),
        resource(0xA8),
        resource(MASK_OFFSET),
        resource(0x138),
    );
    let mut jitter: [f32; 2] = [read(desc, 0x168), read(desc, 0x16C)];
    if fsr.is_none() && NGX.get().is_some_and(|ngx| ngx.negate_jitter) {
        jitter = [-jitter[0], -jitter[1]];
    }
    let scale: [f32; 2] = [read(desc, 0x170), read(desc, 0x174)];
    let render: [u32; 2] = [read(desc, 0x178), read(desc, 0x17C)];
    let upscale: [u32; 2] = [read(desc, 0x180), read(desc, 0x184)];
    let frame_ms: f32 = read(desc, 0x190);
    let pre_exposure: f32 = read(desc, 0x194);
    let reset = read::<u8>(desc, 0x198) != 0;
    let dispatch_flags: u32 = read(desc, 0x1AC);
    if dispatch_flags != 0 && fsr.is_none() {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(flags = format_args!("{dispatch_flags:#x}"), "DLSS: a dispatch has FidelityFX flags DLSS has no input for (said once)");
        }
    }
    for (i, v) in render.iter().chain(&upscale).enumerate() {
        SIZES[i].store(*v, Relaxed);
    }
    {
        let mut j = JITTER.lock().unwrap_or_else(|e| e.into_inner());
        let j = j.get_or_insert([f32::MAX, f32::MIN, f32::MAX, f32::MIN]);
        *j = [j[0].min(jitter[0]), j[1].max(jitter[0]), j[2].min(jitter[1]), j[3].max(jitter[1])];
    }
    {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::debug!(
                render = format_args!("{}x{}", render[0], render[1]),
                upscale = format_args!("{}x{}", upscale[0], upscale[1]),
                jitter = format_args!("{} {}", jitter[0], jitter[1]),
                motion_scale = format_args!("{} {}", scale[0], scale[1]),
                frame_ms,
                pre_exposure,
                reset,
                exposure_given = !exposure.is_null(),
                upscaler = name(ctx.upscaler.load(Relaxed)),
                "upscaler: the title's first upscaler dispatch"
            );
        }
    }
    #[cfg(feature = "diagnostics")]
    asked(
        Asked {
            resources: [color, depth, vectors, exposure, out].map(|r| r as usize),
            sizes: [render[0], render[1], upscale[0], upscale[1]],
            reset,
            sound: [pre_exposure.is_finite() && pre_exposure > 0.0, frame_ms.is_finite() && frame_ms > 0.0],
        },
        pre_exposure,
        frame_ms,
    );
    if let Some(fsr) = &fsr {
        return crate::fsr::dispatch(fsr, ctx.flags, desc, title_list);
    }
    let Some(ngx) = NGX.get() else { return FFX_ERROR };
    let dispatch = ctx.dispatches.fetch_add(1, Relaxed).wrapping_add(1);
    // Counted as a dispatch above: the next one that reaches NGX restarts
    // the history (`History::skipped`). Before anything is recorded into
    // the list and before the feature is looked for: a size of zero (the
    // render size is the evaluation's subrect, for super resolution and
    // ray reconstruction alike) refuses this dispatch only, not the sizes
    // (`Context::refused`). Answered as the FidelityFX API answers a bad
    // parameter, as the title handles.
    if !sizes_usable(render, upscale) {
        SKIPPED.fetch_add(1, Relaxed);
        refuse_sizes("DLSS", render, upscale);
        return FFX_PARAMETER;
    }
    let mut code = FFX_ERROR;
    let mut ran = false;
    let (title_color, title_depth, title_vectors) = (color, depth, vectors);
    crate::list::with_state(title_list, |list, state| {
        ran = true;
        // Resolve title inputs first so any alias refresh runs before a G-buffer dump copies them,
        // then always drain tracked G-buffer MRT passes once per upscale dispatch so `FRAME.passes`
        // never leaks across frames (zero overhead when off).
        let found = (
            input_resource(list, color),
            input_resource(list, depth),
            input_resource(list, vectors),
            output_resource(list, out),
        );
        let gb_targets = if crate::gbuffer::should_track() {
            crate::gbuffer::finish_frame(list, render, title_color, title_depth, title_vectors)
        } else {
            None
        };
        let (Some(color_res), Some(depth_res), Some(vectors_res), Some(out_res)) = found else {
            SKIPPED.fetch_add(1, Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    colour = found.0.is_some(),
                    depth = found.1.is_some(),
                    motion_vectors = found.2.is_some(),
                    output = found.3.is_some(),
                    "DLSS: a dispatch recorded nothing; a resource the title named has no host copy (false), and the \
                     output keeps what it had (said once; counted)"
                );
            }
            return;
        };
        let exposure_res = input_resource(list, exposure);
        if exposure_res.is_none() {
            NO_EXPOSURE.fetch_add(1, Relaxed);
        }
        // The title's reactive mask, taken in the layout its producer left
        // and handed back in it when the upscaling borrow ends.
        let mask_state = (!title_mask.is_null() && crate::resource::host_side(title_mask).is_some())
            .then(|| read::<u32>(desc, MASK_STATE));
        let mask_alias = mask_state.and_then(|_| crate::resource::alias_of(title_mask));
        let (reactive_res, restore_mask) = reactive_input(
            mask_state,
            mask_alias.is_some(),
            |from, to| crate::barriers::title_transition(list, title_mask as usize, u32::MAX, from, to),
            || input_resource(list, title_mask),
        );
        let auto_exposure = ctx.flags & FFX_AUTO_EXPOSURE != 0 || exposure_res.is_none();
        let planes = [read(desc, 0x19C), read(desc, 0x1A0)];
        let fov = read(desc, 0x1A4);

        if crate::dlssd::active() {
            if let Some(rr_reset) = try_eval_rr(
                ctx,
                list,
                state,
                gb_targets,
                color_res,
                depth_res,
                vectors_res,
                exposure_res,
                reactive_res,
                out_res,
                render,
                upscale,
                jitter,
                scale,
                pre_exposure,
                frame_ms,
                planes,
                fov,
                reset,
                dispatch,
                auto_exposure,
            ) {
                // RR evaluated: the mask borrow ends here, so its producer's
                // layout goes back before this frame records anything.
                drop(restore_mask);
                EVALUATED.fetch_add(1, Relaxed);
                RESETS.fetch_add(u64::from(rr_reset), Relaxed);
                code = FFX_OK;
                crate::sharpen::record(list, state, out_res.as_raw(), ctx.flags & FFX_HDR != 0);
                crate::dlssfg::dispatched(
                    list,
                    title_list,
                    &crate::dlssfg::Dispatched {
                        depth: title_depth,
                        vectors: title_vectors,
                        render,
                        upscale,
                        vectors_scale: scale,
                        jitter,
                        reset: rr_reset,
                        planes,
                        fov,
                        depth_inverted: ctx.flags & FFX_DEPTH_INVERTED != 0,
                        vectors_jittered: ctx.flags & FFX_MV_JITTERED != 0,
                        vectors_at_output: ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0,
                    },
                );
                crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
                return;
            }
        } else if ctx.rr_has_state.swap(false, Relaxed) {
            ctx.rr_streak.store(0, Relaxed);
            clear_rr_feature(ctx);
            *ctx.rr_refused.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }

        ctx.rr_streak.store(0, Relaxed);
        let switched_from_rr = ctx.last_was_rr.swap(false, Relaxed);
        let color = color_res.as_raw();
        let depth = depth_res.as_raw();
        let vectors = vectors_res.as_raw();
        let out = out_res.as_raw();
        let exposure = exposure_res.map(ID3D12Resource::as_raw);
        let reactive = reactive_res.map(ID3D12Resource::as_raw);
        let raw = list.list.as_raw();
        let wanted_render = feature_render_size(ctx.max_render, render, upscale);
        // The feature for these sizes, made on this list if it is not yet.
        // NGX's creation records into the list (`make_feature`), failed or
        // not: the list's state is NGX's from then on.
        let mut made_here = false;
        let (feature, old) = {
            let mut slot = ctx.feature.lock().unwrap_or_else(|e| e.into_inner());
            let fits = slot.as_ref().is_some_and(|f| {
                f.output == upscale
                    && render[0] <= f.render[0]
                    && render[1] <= f.render[1]
                    && (f.auto_exposure || !auto_exposure)
            });
            let asked = (wanted_render, upscale, auto_exposure);
            let mut refused = ctx.refused.lock().unwrap_or_else(|e| e.into_inner());
            if fits {
                (slot.clone(), None)
            } else if *refused == Some(asked) {
                (None, slot.take())
            } else {
                made_here = true;
                crate::cardzones::own(list, CARD_UPSCALING);
                let made = {
                    let _held = lock();
                    make_feature(ngx, ctx, raw, wanted_render, upscale, auto_exposure)
                };
                *refused = made.is_none().then_some(asked);
                let feature = made.map(Arc::new);
                ctx.sr_has_feature.store(feature.is_some(), Relaxed);
                let old = std::mem::replace(&mut *slot, feature.clone());
                (feature, old)
            }
        };
        // The context's share of a feature replaced goes outside the lock.
        drop(old);
        let Some(feature) = feature else {
            if made_here {
                // A failed creation may have set heaps, a root signature or
                // a pipeline of NGX's: the title's next draw sets its own.
                state.after_foreign(list);
                crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
            }
            return;
        };
        crate::cardzones::own(list, "layer: upscaler (DLSS)");
        let map = Map { params: feature.params as *mut Params, layout: ngx.layout };
        crate::cardzones::own(list, CARD_UPSCALING);
        let (result, reset) = {
            let _held = lock();
            let now_us = crate::host::now_us();
            if feature.history.skipped(dispatch) && !reset && !switched_from_rr {
                // Said for the first few: a release build counts resets nowhere else.
                static SAID: AtomicU64 = AtomicU64::new(0);
                if SAID.fetch_add(1, Relaxed) < 3 {
                    tracing::info!(
                        dispatch,
                        "DLSS: history restarted, the upscaler did not get the dispatch before this one (said 3 times at most)"
                    );
                }
            } else if feature.history.paused(now_us) && !reset && !switched_from_rr {
                static SAID: AtomicU64 = AtomicU64::new(0);
                if SAID.fetch_add(1, Relaxed) < 3 {
                    tracing::info!(dispatch, "DLSS: history restarted after more than a second unused (said 3 times at most)");
                }
            }
            let reset = feature.history.needs_reset(dispatch, reset || switched_from_rr, now_us);
            map.set_resource(c"Color", color);
            map.set_resource(c"Output", out);
            map.set_resource(c"Depth", depth);
            map.set_resource(c"MotionVectors", vectors);
            map.set_resource(c"ExposureTexture", exposure.unwrap_or(std::ptr::null_mut()));
            map.set_resource(
                c"DLSS.Input.Bias.Current.Color.Mask",
                reactive.unwrap_or(std::ptr::null_mut()),
            );
            map.set_f32(c"Jitter.Offset.X", jitter[0]);
            map.set_f32(c"Jitter.Offset.Y", jitter[1]);
            map.set_f32(c"MV.Scale.X", if scale[0] == 0.0 { 1.0 } else { scale[0] });
            map.set_f32(c"MV.Scale.Y", if scale[1] == 0.0 { 1.0 } else { scale[1] });
            map.set_i32(c"Reset", i32::from(reset));
            map.set_f32(c"Sharpness", 0.0);
            map.set_u32(c"DLSS.Render.Subrect.Dimensions.Width", render[0]);
            map.set_u32(c"DLSS.Render.Subrect.Dimensions.Height", render[1]);
            crate::overlay::perf::note_upscale([render[0], render[1]], [0, 0]);
            map.set_f32(c"DLSS.Pre.Exposure", sanitize_pre_exposure(pre_exposure));
            map.set_f32(c"DLSS.Exposure.Scale", 1.0);
            map.set_f32(c"FrameTimeDeltaInMsec", frame_ms);
            // SAFETY: an open host list, a live feature and its map.
            let result = unsafe { (ngx.evaluate)(raw, feature.handle as *const c_void, map.params, std::ptr::null()) };
            feature.history.evaluated(dispatch, result, now_us);
            (result, reset)
        };
        // The SR path's (or a non-evaluating RR's) borrow of the title's
        // reactive mask is over: the producer's layout goes back before the
        // frame's results are recorded.
        drop(restore_mask);
        // NGX left the list in a state of its own.
        state.after_foreign(list);
        // The list's run needs the feature: released only after it.
        list.hold(Box::new(feature));
        if succeeded(result) {
            EVALUATED.fetch_add(1, Relaxed);
            RESETS.fetch_add(u64::from(reset), Relaxed);
            code = FFX_OK;
            crate::sharpen::record(list, state, out, ctx.flags & FFX_HDR != 0);
            // The frame's depth, motion vectors and camera, for the frame
            // generated at its present.
            crate::dlssfg::dispatched(
                list,
                title_list,
                &crate::dlssfg::Dispatched {
                    depth: title_depth,
                    vectors: title_vectors,
                    render,
                    upscale,
                    vectors_scale: scale,
                    jitter,
                    reset,
                    planes,
                    fov,
                    depth_inverted: ctx.flags & FFX_DEPTH_INVERTED != 0,
                    vectors_jittered: ctx.flags & FFX_MV_JITTERED != 0,
                    vectors_at_output: ctx.flags & FFX_DISPLAY_RESOLUTION_MV != 0,
                },
            );
        } else {
            once_failed("evaluating", result);
        }
        crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
    });
    if !ran {
        SKIPPED.fetch_add(1, Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                list = format_args!("{:#x}", title_list as usize),
                "DLSS: a dispatch recorded nothing; the list the title named has no host list, and the output keeps \
                 what it had (said once; counted)"
            );
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::{GRID, History, MAX_TILES, default_preset, feature_render_size, held_scale, parse_negate_jitter, parse_preset, size_at};
    use crate::mfg::Arch;

    const NGX_SUCCESS: u32 = 1;
    const NGX_FAIL: u32 = 0xBAD0_0000;

    /// The render size for an output at the scale asked for.
    fn sized(width: i32, height: i32, scale: f64) -> (i32, i32) {
        size_at(width, height, held_scale(width, height, scale))
    }

    #[test]
    fn no_side_of_the_render_size_passes_the_lit_tiles() {
        // Native on a 5120-wide output used to leave everything past x = 4096 dark.
        assert_eq!(sized(5120, 1440, 1.0), (4096, 1152));
        assert_eq!(sized(5120, 2880, 1.0), (4096, 2304));
        assert_eq!(sized(7680, 2160, 2.0 / 3.0), (4096, 1152));
        for (width, height) in [(5120, 1440), (5120, 2160), (5120, 2880), (7680, 2160), (7680, 4320), (2160, 5120), (4100, 2304)] {
            for scale in [1.0, 0.95, 0.81, 0.8, 0.77, 0.58, 1.0 / 3.0] {
                let (w, h) = sized(width, height, scale);
                let last = [(w - 1) / GRID, (h - 1) / GRID];
                assert!(last.iter().all(|&t| t < MAX_TILES), "{width}x{height} at {scale}: {w}x{h}");
                // The packed position of the last tile unpacks to itself.
                let packed = last[1] << 8 | last[0];
                assert_eq!([packed & 0xff, packed >> 8], last, "{width}x{height} at {scale}");
            }
        }
    }

    #[test]
    fn outputs_the_lighting_covers_keep_the_scale_asked_for() {
        assert_eq!(sized(5120, 1440, f64::from(0.77f32)), (3936, 1104));
        assert_eq!(sized(5120, 1440, f64::from(2.0f32 / 3.0)), (3408, 960));
        assert_eq!(sized(5120, 1440, 0.5), (2560, 720));
        for (width, height) in [(1920, 1080), (2560, 1440), (3440, 1440), (3840, 2160), (4096, 2160)] {
            for scale in [1.0, 0.77, 0.5] {
                assert_eq!(held_scale(width, height, scale), scale);
            }
        }
    }

    #[test]
    fn native_renders_every_line_of_the_output() {
        // 1080 and 936 are off the 16-line grid: native is still the output
        // size, not the grid line below (1072, 928).
        assert_eq!(sized(1920, 1080, 1.0), (1920, 1080));
        assert_eq!(sized(1664, 936, 1.0), (1664, 936));
        assert_eq!(sized(2560, 1440, 1.0), (2560, 1440));
        assert_eq!(sized(3840, 2160, 1.0), (3840, 2160));
        // Below native the size stays on the grid and never past the output.
        assert_eq!(sized(1920, 1080, 0.5), (960, 544));
        assert_eq!(sized(1920, 1080, 2.0 / 3.0), (1280, 720));
        assert_eq!(sized(1920, 1080, f64::from(0.77f32)), (1472, 832));
        assert_eq!(sized(1920, 1100, 0.999), (1920, 1088));
        assert_eq!(sized(1920, 16, 0.99), (1904, 16));
    }

    #[test]
    fn negate_jitter_flag_trims_environment_whitespace() {
        assert!(parse_negate_jitter(Some("negate")));
        assert!(parse_negate_jitter(Some(" negate \r\n")));
        assert!(!parse_negate_jitter(None));
        assert!(!parse_negate_jitter(Some("")));
        assert!(!parse_negate_jitter(Some("on")));
        assert!(!parse_negate_jitter(Some("negated")));
    }

    #[test]
    fn negate_jitter_word_ignores_case() {
        assert!(parse_negate_jitter(Some("NEGATE")));
        assert!(parse_negate_jitter(Some(" Negate\r")));
    }

    #[test]
    fn a_missed_dispatch_resets_history_once() {
        let history = History::default();
        assert!(history.needs_reset(1, false, 0));
        history.evaluated(1, NGX_SUCCESS, 0);
        assert!(!history.needs_reset(2, false, 0));
        // Dispatch 2 has no host list or input, so NGX never sees it.
        assert!(history.needs_reset(3, false, 0));
        history.evaluated(3, NGX_SUCCESS, 0);
        assert!(!history.needs_reset(4, false, 0));
    }

    #[test]
    fn a_failed_camera_cut_is_retried_on_the_next_evaluation() {
        let history = History::default();
        history.evaluated(1, NGX_SUCCESS, 0);
        assert!(history.needs_reset(2, true, 0));
        history.evaluated(2, NGX_FAIL, 0);
        assert!(history.needs_reset(3, false, 0));
        history.evaluated(3, NGX_FAIL, 0);
        assert!(history.needs_reset(4, false, 0));
        history.evaluated(4, NGX_SUCCESS, 0);
        assert!(!history.needs_reset(5, false, 0));
        assert!(History::default().needs_reset(5, false, 0));
    }

    #[test]
    fn only_a_history_a_dispatch_does_not_follow_counts_as_skipped() {
        let history = History::default();
        // A new feature and one whose evaluation failed have no history to skip from.
        assert!(!history.skipped(1));
        history.evaluated(1, NGX_SUCCESS, 0);
        assert!(!history.skipped(2));
        assert!(history.skipped(3));
        history.evaluated(3, NGX_FAIL, 0);
        assert!(!history.skipped(4));
    }

    #[test]
    fn a_history_unused_for_over_a_second_restarts_once() {
        let history = History::default();
        assert!(!history.paused(5_000_000), "no history: nothing to restart from a pause");
        assert!(history.needs_reset(1, false, 0));
        history.evaluated(1, NGX_SUCCESS, 0);
        assert!(!history.needs_reset(2, false, 16_000));
        history.evaluated(2, NGX_SUCCESS, 16_000);
        // Exactly a second later: kept.
        assert!(!history.needs_reset(3, false, 1_016_000));
        assert!(!history.paused(1_016_000));
        history.evaluated(3, NGX_SUCCESS, 1_016_000);
        // A pause: dispatch 4 follows dispatch 3, but over a second later.
        assert!(history.paused(2_016_001));
        assert!(history.needs_reset(4, false, 2_016_001));
        history.evaluated(4, NGX_SUCCESS, 2_016_001);
        // Only the first after the pause.
        assert!(!history.needs_reset(5, false, 2_032_001));
    }

    #[test]
    fn a_pause_is_measured_on_a_clock_that_never_goes_back() {
        use super::{LastRun, PAUSE_US, stale_at};
        // Never stamped: no pause, whatever the time.
        assert!(!stale_at(0, 0));
        assert!(!stale_at(0, u64::MAX));
        // Stamps hold the microseconds plus one.
        assert!(!stale_at(1, PAUSE_US));
        assert!(stale_at(1, PAUSE_US + 1));
        // Stamped by another thread after this one read the clock: no pause.
        assert!(!stale_at(5_000_001, 1_000));
        let last = LastRun::default();
        assert!(!last.stale(u64::MAX));
        last.ran(u64::MAX);
        assert!(!last.stale(u64::MAX), "a stamp at the clock's end does not wrap to never");
        // The host's clock does not go back.
        let first = crate::host::now_us();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let second = crate::host::now_us();
        assert!(second >= first + 1_000, "{first} then {second}");
        last.ran(first);
        assert!(!last.stale(second));
        assert!(last.stale(first + PAUSE_US + 1));
    }

    #[test]
    fn the_dlss_preset_is_a_letter_or_a_number_ngx_knows_else_refused() {
        // Unset or blank: the default passed (K = 11, M = 13), nothing to say.
        for default in [11, 13] {
            for value in [None, Some(""), Some("  "), Some("\t")] {
                assert_eq!(parse_preset(value, default), Ok(default), "{value:?}");
            }
        }
        assert_eq!(parse_preset(Some("L"), 13), Ok(12));
        assert_eq!(parse_preset(Some(" k "), 13), Ok(11));
        assert_eq!(parse_preset(Some("13"), 13), Ok(13));
        assert_eq!(parse_preset(Some("0"), 13), Ok(0));
        assert_eq!(parse_preset(Some("15"), 13), Ok(15));
        // Refused, with the trimmed value for the warning: the caller asks the default.
        for default in [11, 13] {
            for value in ["Z", " z ", "KL", "16", "99", "-1", "1.5"] {
                assert_eq!(parse_preset(Some(value), default), Err(value.trim()), "{value:?}");
            }
        }
    }

    #[test]
    fn the_default_preset_is_k_before_ada_and_m_from_ada_on() {
        // NGX's render-preset hint numbers: K is 11, M is 13.
        assert_eq!(default_preset(Arch::AmpereTuring), 11);
        assert_eq!(default_preset(Arch::Ada), 13);
        assert_eq!(default_preset(Arch::Blackwell), 13);
        assert_eq!(default_preset(Arch::Other), 13);
    }

    #[test]
    fn an_asked_preset_wins_over_the_architecture_default() {
        let k = default_preset(Arch::AmpereTuring);
        assert_eq!(parse_preset(Some("M"), k), Ok(13));
        assert_eq!(parse_preset(Some("0"), k), Ok(0));
        assert_eq!(parse_preset(Some("K"), default_preset(Arch::Ada)), Ok(11));
    }

    #[test]
    fn feature_render_size_clamps_max_render_to_output_and_covers_render() {
        assert_eq!(feature_render_size([2560, 1440], [1706, 960], [2560, 1440]), [2560, 1440]);
        assert_eq!(feature_render_size([3840, 2160], [1920, 1080], [2560, 1440]), [2560, 1440]);
        assert_eq!(feature_render_size([1920, 1080], [2560, 1440], [2560, 1440]), [2560, 1440]);
        assert_eq!(feature_render_size([3840, 2160], [2600, 1480], [2560, 1440]), [2600, 1480]);
    }
}

/// The report's line (diagnostics builds): what was counted since the last.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    if NGX.get().is_none() && !crate::fsr::ready(crate::ffx::Library::Amd) && !crate::fsr::ready(crate::ffx::Library::Ditto) {
        return;
    }
    let per = |v: &AtomicU64| v.swap(0, Relaxed) as f64 / frames;
    let jitter = JITTER.lock().unwrap_or_else(|e| e.into_inner()).take();
    let jitter = jitter.map_or("none".to_owned(), |j| format!("x {:.3}..{:.3}, y {:.3}..{:.3}", j[0], j[1], j[2], j[3]));
    let s: Vec<u32> = SIZES.iter().map(|v| v.load(Relaxed)).collect();
    let pre = PRE_EXPOSURE.lock().unwrap_or_else(|e| e.into_inner()).take();
    let pre = pre.map_or("none".to_owned(), |(p, bad)| format!("{}..{}, {bad} not finite", p[0], p[1]));
    let fsr = crate::fsr::report(frames);
    tracing::debug!(
        "  upscaler (CLANCY_UPSCALER) per frame: DLSS {:.2} evaluated, {:.2} failed, {:.2} resets, {:.2} dispatches \
         with nothing recorded (no host list or resource), {:.2} without an exposure texture; {fsr}; queries {:.2} \
         phase counts, {:.2} jitters, {:.2} memory, {:.2} other; jitter passed {jitter}; pre-exposure passed {pre}; \
         last render {}x{}, output {}x{}; since the start {} DLSS features made, {} released, {} mode picks answered \
         with FidelityFX, {} upscaler changes without a frame reset followed by {} contexts",
        per(&EVALUATED),
        per(&FAILED),
        per(&RESETS),
        per(&SKIPPED),
        per(&NO_EXPOSURE),
        per(&QUERIES[0]),
        per(&QUERIES[1]),
        per(&QUERIES[2]),
        per(&QUERIES[3]),
        s[0],
        s[1],
        s[2],
        s[3],
        CREATED.load(Relaxed),
        RELEASED.load(Relaxed),
        FORCED.load(Relaxed),
        LIVE_CHANGES.load(Relaxed),
        FOLLOWED.load(Relaxed),
    );
}

#[cfg(test)]
mod live_change_tests {
    use super::{
        DITTO, DLSS, FSR, Live, NOT_TAKEN, OWN, PLAY_GAP_MS, PLAY_SETTLE_MS, TitleState, UPSCALER_SHIFT, Unsteady,
        in_place, in_play, parse_live, unsteady,
    };

    #[test]
    fn every_change_is_live_by_default_the_upscalers_alone_or_none_when_asked() {
        let at = |v: &str| parse_live(Some(std::ffi::OsStr::new(v)));
        assert_eq!(parse_live(None), Live::All);
        for on in ["", "1", "on", " TRUE ", "yes", "what", "reset", " RESET "] {
            assert_eq!(at(on), Live::All, "{on:?}");
        }
        for upscalers in ["upscalers", " Upscalers "] {
            assert_eq!(at(upscalers), Live::Upscalers, "{upscalers:?}");
        }
        for off in ["0", "off", " Off ", "false", "no"] {
            assert_eq!(at(off), Live::Off, "{off:?}");
        }
    }

    /// A loaded title between resets, in play.
    fn steady() -> TitleState {
        TitleState {
            running: 0,
            forced: 0,
            blockers: 0,
            target: 0x2_0000_1000,
            target_made: 1,
            effect: 0x2_0000_2000,
            in_play: Some(true),
        }
    }

    #[test]
    fn a_loaded_title_in_play_is_steady_also_where_its_tick_is_not_hooked() {
        assert_eq!(unsteady(&steady()), None);
        assert_eq!(unsteady(&TitleState { in_play: None, ..steady() }), None);
    }

    #[test]
    fn a_reset_running_forced_or_held_off_waits() {
        assert_eq!(unsteady(&TitleState { running: 1, ..steady() }), Some(Unsteady::Running));
        assert_eq!(unsteady(&TitleState { forced: 1, ..steady() }), Some(Unsteady::Forced));
        assert_eq!(unsteady(&TitleState { blockers: 1, ..steady() }), Some(Unsteady::Blocked));
        assert_eq!(unsteady(&TitleState { blockers: 3, ..steady() }), Some(Unsteady::Blocked));
        // The first found is said: the loop running before what it holds.
        assert_eq!(unsteady(&TitleState { running: 1, forced: 1, blockers: 2, ..steady() }), Some(Unsteady::Running));
    }

    #[test]
    fn a_pass_without_its_target_or_effect_waits() {
        // Never made: the reset's 18th callback would not make it.
        assert_eq!(unsteady(&TitleState { target_made: 0, ..steady() }), Some(Unsteady::NoTarget));
        assert_eq!(unsteady(&TitleState { target_made: 2, ..steady() }), Some(Unsteady::NoTarget));
        assert_eq!(unsteady(&TitleState { target: 0, ..steady() }), Some(Unsteady::NoTarget));
        assert_eq!(unsteady(&TitleState { effect: 0, ..steady() }), Some(Unsteady::NoEffect));
        // The title's start: nothing made yet.
        let start = TitleState { target: 0, target_made: 0, effect: 0, in_play: Some(false), ..steady() };
        assert_eq!(unsteady(&start), Some(Unsteady::NoTarget));
    }

    #[test]
    fn a_title_out_of_play_waits() {
        assert_eq!(unsteady(&TitleState { in_play: Some(false), ..steady() }), Some(Unsteady::NotInPlay));
    }

    #[test]
    fn in_play_after_ticks_without_a_gap_for_the_settle_time() {
        let since = 10_000;
        // Never ticked.
        assert!(!in_play(since, 0, 0));
        // Ticking, but not yet for the settle time: just past a loading screen.
        assert!(!in_play(since + PLAY_SETTLE_MS - 1, since + PLAY_SETTLE_MS - 17, since));
        assert!(in_play(since + PLAY_SETTLE_MS, since + PLAY_SETTLE_MS - 16, since));
        // The last tick too long ago: a loading screen or a menu of the title's.
        assert!(in_play(since + 60_000, since + 60_000 - PLAY_GAP_MS, since));
        assert!(!in_play(since + 60_000, since + 60_000 - PLAY_GAP_MS - 1, since));
    }

    fn at(upscaler: u32, scale: f32) -> u64 {
        u64::from(scale.to_bits()) | u64::from(upscaler) << UPSCALER_SHIFT
    }

    #[test]
    fn a_change_between_the_layers_upscalers_at_one_render_size_takes_no_reset() {
        for (from, to) in [(FSR, DITTO), (DITTO, FSR), (DLSS, DITTO), (DITTO, DLSS), (DLSS, FSR), (FSR, DLSS)] {
            for scale in [1.0, 0.77, 2.0 / 3.0, 0.58, 0.5, 1.0 / 3.0] {
                assert!(in_place(at(from, scale), at(to, scale)), "{from} -> {to} at {scale}");
            }
        }
    }

    #[test]
    fn a_change_to_or_from_the_titles_own_or_of_the_render_size_takes_the_reset() {
        assert!(!in_place(at(FSR, 0.5), at(OWN, 0.5)));
        assert!(!in_place(at(OWN, 0.5), at(FSR, 0.5)));
        assert!(!in_place(at(OWN, 0.5), at(DLSS, 0.5)));
        assert!(!in_place(at(FSR, 0.5), at(DITTO, 2.0 / 3.0)));
        assert!(!in_place(at(DLSS, 0.5), at(DLSS, 2.0 / 3.0)));
        // Before the title first asked there is nothing to change in place.
        assert!(!in_place(NOT_TAKEN, at(FSR, 0.5)));
    }
}

#[cfg(test)]
mod reactive_mask_tests {
    #[test]
    fn reactive_mask_missing_or_invalid_does_not_bind_or_transition() {
        // None covers a null resource or absent host copy. The unsupported
        // state must not accidentally turn into COMMON.
        for state in [None, Some(0), Some(1 << 7), Some(1 << 6), Some(0x8000_0004), Some(2 | 4)] {
            let (input, restore) = super::reactive_input::<u32, _>(
                state,
                false,
                |_, _| panic!("unexpected barrier"),
                || panic!("unexpected input"),
            );
            assert_eq!(input, None);
            assert!(restore.is_none());
        }
    }

    #[test]
    fn reactive_mask_alias_keeps_the_copy_destination_in_common() {
        let (input, restore) = super::reactive_input(
            Some(crate::ffx::STATE_UNORDERED_ACCESS),
            true,
            |_, _| panic!("producer state does not apply to the alias"),
            || Some(7),
        );
        assert_eq!(input, Some(7));
        assert!(restore.is_none());
    }

    #[test]
    fn reactive_mask_compute_read_needs_no_transition() {
        for state in [4, 4 | 8, 4 | 16] {
            let (input, restore) = super::reactive_input(
                Some(state),
                false,
                |_, _| panic!("unexpected barrier"),
                || Some(7),
            );
            assert_eq!(input, Some(7));
            assert!(restore.is_none());
        }
    }

    #[test]
    fn reactive_mask_scopes_both_evaluations_and_restores_on_early_exit() {
        use std::cell::RefCell;
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Step { Barrier(u32, u32), Lookup, Rr, Sr }
        use Step::*;
        for (state, before) in [(1, 0), (2, 8), (8, 0x80), (16, 0x800), (32, 0x400), (256, 4), (512, 0x10)] {
            for (found, rr_ok, sr_ready) in [(false, false, false), (true, true, false), (true, false, false), (true, false, true)] {
                let trace = RefCell::new(Vec::new());
                let execute = || {
                    let (input, restore) = super::reactive_input(
                        Some(state),
                        false,
                        |from, to| trace.borrow_mut().push(Barrier(from, to)),
                        || {
                            trace.borrow_mut().push(Lookup);
                            found.then_some(7)
                        },
                    );
                    if !found {
                        assert_eq!(input, None);
                        assert!(restore.is_none());
                        return;
                    }
                    assert_eq!(input, Some(7));
                    trace.borrow_mut().push(Rr);
                    if !rr_ok {
                        if !sr_ready {
                            return; // failure to create the fallback feature
                        }
                        trace.borrow_mut().push(Sr);
                    }
                    drop(restore);
                };
                execute();
                let mut expected = vec![Barrier(before, 0x40), Lookup];
                if found { expected.push(Rr); }
                if sr_ready { expected.push(Sr); }
                expected.push(Barrier(0x40, before));
                assert_eq!(trace.into_inner(), expected);
            }
        }
    }
}
