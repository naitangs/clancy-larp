//! Rows of the menu that nothing in this program answers yet. They are there, in their places and dim, and say so when chosen: none pretends to work.
/// What such a row says.
const LATER: &str = "rows.later";

/// What a row says of a value this program does not have for it.
pub(crate) const NO_VALUE: &str = "rows.no_value";

use clancy_native_core::i18n;

use super::super::look::Item;
use super::super::{State, extra, lighting};

/// Whether the menu leaves the row out unless somebody looks for it: one that can never do anything here.
pub(in crate::panels::f1) fn left_out(item: Item) -> bool {
    let Item::Start(i) = item else { return false };
    let row = extra::STARTS[i].key;
    let nothing = matches!(crate::rows::about(row).map(|r| r.does), Some(crate::rows::Does::Always(_) | crate::rows::Does::Nothing(_)));
    nothing || lighting::locked(row) || ALWAYS.contains(&row)
}

/// Rows of the menu's own file that do what they say here: the menu's own, the figures of F9, and the mouse's.
const WORKS: &[&str] =
    &["perf_overlay", "panel_shown", "menu_layout", "picture_preset", "sensitivity", "invert_y", "vehicle_auto_center", "gas_rise", "cutscene_gate", "fps_behind", "cutscene_bars", "view_notice", "view_key", "quiet_behind", "building_notice", "perf_warnings", "lt_strength", "rt_strength",
      "strength_step", "trigger_vibration_strength", "preload_workers", "ultrawide", "ultrawide_scale"];

/// Rows whose question this program does not have: what it always does.
/// (No pictures are generated for a film; the specks are in light of the game's own that the light estimate drops; the fix for rain is part of this.)
const ALWAYS: &[&str] = &["movie_gate", "chroma_scrub", "rain_range"];

/// The value such a row has here, whatever the menu's file keeps for the classic game: it is shown in place of that one.
pub(in crate::panels::f1) fn has_here(row: &str) -> Option<&'static str> {
    match row {
        "movie_gate" | "rain_range" => Some("1"),
        _ => None,
    }
}

/// Why an option of the settings cannot be changed.
fn of_option(key: &str) -> &'static str {
    match key {
        "hud_placement" => "rows.hud_placement",
        "hud_scale" => "rows.hud_scale",
        _ => LATER,
    }
}

/// Why a row of the menu's own file cannot be changed.
fn why(row: &str) -> &'static str {
    let always = ALWAYS.contains(&row).then_some("rows.always");
    i18n::text(always.or_else(|| super::at_once::why(row)).or_else(|| lighting::locked_note(row)).unwrap_or(LATER))
}

/// Why a row does nothing in this program yet; none for one that works. The menu shows such a row dim, with this in place of its help, and changes
/// nothing.
pub(in crate::panels::f1) fn not_ready(s: &State, item: Item) -> Option<&'static str> {
    let ready = match item {
        Item::Opt(o) if !s.opts[o].ready => return Some(i18n::text(of_option(s.opts[o].def.key))),
        Item::Opt(_) => true,
        Item::Start(i) if !start(extra::STARTS[i].key) => return Some(why(extra::STARTS[i].key)),
        Item::Start(_) | Item::Neural(_) => true,
        // (What it needs that is not there is said by the row when it is chosen.)
        Item::Online(_) => true,
        Item::Bind(control) => super::mouse::there_is(super::mouse::CONTROLS[control].key),
        Item::KeybindPresets | Item::Folder(_) | Item::Mnk | Item::PadMap | Item::PadFind | Item::PadBind(_) => true,
        Item::Export | Item::Import | Item::ExportControls | Item::ImportControls => true,
        Item::Restart(_) | Item::ExportSave | Item::ImportSave | Item::AddPlayer | Item::SwitchPlayer | Item::ZipLogs | Item::PhonePhotos | Item::ShotName | Item::Benchmark => true,
        Item::See | Item::Text | Item::Console | Item::KeyboardDriving | Item::Profile | Item::ResetControls | Item::ResetAll => true,
        Item::Heap if extra::heap().is_none() => return Some(i18n::text("rows.heap")),
        Item::Heap | Item::AutoDetect => true,
        Item::Close | Item::SaveQuit | Item::SaveNow | Item::TrainerFold(_) | Item::TrainerTempt => true,
        // (Why it cannot act on this program, if it cannot, is the trainer's own note.)
        Item::Trainer(_) | Item::TrainerVehicle(_) => true,
    };
    (!ready).then(|| i18n::text(LATER))
}

/// The same for a row of the menu's own file.
pub(in crate::panels::f1) fn start(row: &str) -> bool {
    !lighting::locked(row) && (WORKS.contains(&row) || row.starts_with("vibration_") || super::at_once::is(row) || super::begin::has(row) || super::ours::is(row))
}
