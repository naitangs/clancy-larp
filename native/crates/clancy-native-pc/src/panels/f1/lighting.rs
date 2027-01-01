//! Clancy's F1 Lighting rows and its ray tracing rows (Picture tab), as start options
//! (`super::extra::STARTS`): their value tables, which of them apply at once, which show the
//! one way this build works, and the variables `clancy run` sets from the menu's file
//! ([`lighting_choices`]).
//!
//! What each drives (crate `clancy-gpu`): `ambient` (Light estimate, Neutral probe light,
//! Reflection estimate, Fog cap, Foliage speck fix), `mirror` (Mirror light), `planes` (Gray
//! shadow lift, live), `lighting_passes` and `pipeline::make` (Water light, Heap defrag and
//! heat haze, Distant RT shadows), `rt_mode` (Ray tracing). Exposure is the base's own row
//! (`CLANCY_EXPOSURE`, the same variable as Clancy's).

use std::path::Path;

/// Light estimate (`CLANCY_AMBIENT`): Clancy's play default 0.8 first.
pub(super) const LIGHT_ESTIMATE: &[(&str, &str)] = &[("0.8", "0.8"), ("1", "1"), ("0.5", "0.5"), ("0", "menu.choice.off")];

/// Gray shadow lift (`CLANCY_SHADOW_LIFT`): 0 to 0.3 in tenths of the most.
pub(super) const SHADOW_LIFT: &[(&str, &str)] = &[
    ("0", "look.start.shadow_lift.off"),
    ("0.03", "10%"),
    ("0.06", "20%"),
    ("0.09", "30%"),
    ("0.12", "40%"),
    ("0.15", "50%"),
    ("0.18", "60%"),
    ("0.21", "70%"),
    ("0.24", "80%"),
    ("0.27", "90%"),
    ("0.3", "look.start.shadow_lift.max"),
];

/// Neutral probe light (`CLANCY_PROBE_NEUTRAL`): off unless set, as Clancy runs it.
pub(super) const NEUTRAL_PROBE: &[(&str, &str)] = &[("0", "menu.choice.off"), ("0.3", "look.start.neutral_probe.on")];

/// Fog cap (`CLANCY_AMBIENT_AIR`): Clancy's play default 1 first.
pub(super) const FOG_CAP: &[(&str, &str)] =
    &[("1", "1"), ("0.5", "0.5"), ("0.6", "0.6"), ("0.75", "0.75"), ("1.5", "1.5"), ("2", "2"), ("0", "look.start.fog_cap.none")];

/// Heap defrag and heat haze (`CLANCY_LEAVE_OUT`, written whole by the row).
pub(super) const LEAVE_OUT: &[(&str, &str)] =
    &[("", "look.start.leave_out.run"), ("02384a60fda6f2d0,731a39171b568298", "look.start.leave_out.left_out")];

/// Repainted textures (`CLANCY_PAINTED_EVERY`): Clancy's values, shown, not taken ([`NOT_HERE`]).
pub(super) const REPAINTED: &[(&str, &str)] =
    &[("", "menu.choice.off"), ("1", "look.start.repainted_textures.every"), ("4", "look.start.repainted_textures.every_4")];

/// Mirror light (`CLANCY_MIRROR_AMBIENT`): 1 unless set.
pub(super) const MIRROR_LIGHT: &[(&str, &str)] =
    &[("", "look.start.mirror_light.default"), ("0", "menu.choice.off"), ("2", "2"), ("4", "4")];

/// Ray tracing (setting `rays`): by the card's cores, by estimates of ordinary programs, or none.
pub(super) const RAY_TRACING: &[(&str, &str)] = &[
    ("hardware", "look.start.ray_tracing.hardware"),
    ("software", "look.start.ray_tracing.software"),
    ("off", "menu.choice.off"),
];

/// RT build: this build's structures are always built in place, in the title's memory.
pub(super) const HW_RT_HOST: &[(&str, &str)] = &[("inplace", "look.start.hw_rt_host.inplace")];
/// RT hit triangles: always read (the positions' pool of `crate::rt`).
pub(super) const HW_RT_POSITIONS: &[(&str, &str)] = &[("1", "menu.choice.on")];
/// RT compaction: as the title asks for it.
pub(super) const HW_RT_COMPACT: &[(&str, &str)] = &[("title", "look.start.hw_rt_compact.title")];

/// Rows that show the one way this build works (no other value is taken): Clancy's hardware
/// ray tracing switches, whose choices belong to its own builder.
const BASE_WAY: &[&str] = &["hw_rt_host", "hw_rt_positions", "hw_rt_compact"];

/// Rows whose feature is not in this build: Clancy's looks at textures picked by index
/// (`draw.rs` `RECHECK_FRAMES`), which this base does not have (it hears of every change to a
/// texture's memory instead, `crate::descriptor::stage`).
const NOT_HERE: &[&str] = &["repainted_textures"];

/// Rows that act only with ray tracing OFF (`crate::rt::rays_found` in `clancy-gpu`'s
/// `ambient` and `mirror`): with rays the title's own traced light is used and these change
/// nothing, so F1 dims them while the Ray tracing row reads HARDWARE or SOFTWARE. The row's
/// shown value decides, not the running mode: set ray tracing OFF and they can be changed at
/// once; they apply at once, but act only once ray tracing is off, which takes a start.
const RAYS_OFF_ONLY: &[&str] =
    &["light_estimate", "neutral_probe", "reflection_estimate", "fog_cap", "chroma_scrub", "mirror_light"];

/// Whether `key` is dimmed for `ray_tracing`, the Ray tracing row's value. Light estimate
/// stays open with `CLANCY_AMBIENT_RT` (`band`), which keeps it at work with rays too.
fn needs_rays_off(key: &str, ray_tracing: &str, band: bool) -> bool {
    // (By software reflections are always estimated.)
    let acts = ray_tracing == "off" || (ray_tracing == "software" && key != "reflection_estimate");
    RAYS_OFF_ONLY.contains(&key) && !acts && !(band && key == "light_estimate")
}

/// The note of a row that does nothing with the ray tracing the menu shows now, if it is one.
pub(super) fn rays_note(s: &super::State, key: &str) -> Option<&'static str> {
    if !RAYS_OFF_ONLY.contains(&key) {
        return None;
    }
    let i = super::extra::start("ray_tracing")?;
    // Set from outside (`CLANCY_MENU_RT`), the row is fixed and the variable is the mode.
    let fixed = super::extra::fixed(i).then(|| std::env::var("CLANCY_MENU_RT").ok()).flatten();
    let shown = super::extra::STARTS[i].values.get(super::picture::current(s, i))?.0;
    let value = fixed.as_deref().map_or(shown, str::trim);
    let band = std::env::var_os("CLANCY_AMBIENT_RT").is_some_and(|v| !v.is_empty());
    needs_rays_off(key, value, band).then_some("look.start.needs_rays_off")
}

/// Rows that apply at once: the gray shadow lift (`planes`), and the rows whose
/// readers in `clancy-gpu` read their variable again when F1 sets it
/// (`crate::panels::f1::base::core::live`: root constants and per-draw levels, no pipeline).
const LIVE: &[&str] =
    &["shadow_lift", "light_estimate", "neutral_probe", "reflection_estimate", "fog_cap", "chroma_scrub", "mirror_light"];

/// Whether the row's value cannot be changed here ([`BASE_WAY`], [`NOT_HERE`]).
pub(super) fn locked(key: &str) -> bool {
    BASE_WAY.contains(&key) || NOT_HERE.contains(&key)
}

/// The note under a locked row's help, if it is one.
pub(super) fn locked_note(key: &str) -> Option<&'static str> {
    if BASE_WAY.contains(&key) {
        Some("look.start.base_way")
    } else if NOT_HERE.contains(&key) {
        Some("look.start.not_here")
    } else {
        None
    }
}

/// Whether the row applies at once.
pub(super) fn live(key: &str) -> bool {
    LIVE.contains(&key)
}

/// A live row set to `value`: applied now. False for any other row.
pub(super) fn set_live(key: &str, value: &str) -> bool {
    match key {
        "shadow_lift" => {
            crate::panels::f1::base::gpu::planes::set_shadow_lift(value);
            true
        }
        _ if LIVE.contains(&key) => {
            // The row's value as `clancy run` hands it over ([`lighting_choices`]).
            let Some((var, value)) = variable_for(key, value) else { return false };
            crate::panels::f1::base::core::live::set(var, Some(value));
            if !super::by_menu(var) {
                super::set_by_menu(var);
            }
            true
        }
        _ => false,
    }
}

/// The rows `clancy run` hands to the layer as variables: (row, variable).
const VARIABLES: &[(&str, &str)] = &[
    ("light_estimate", "CLANCY_AMBIENT"),
    ("shadow_lift", "CLANCY_SHADOW_LIFT"),
    ("neutral_probe", "CLANCY_PROBE_NEUTRAL"),
    ("reflection_estimate", "CLANCY_AMBIENT_SPECULAR"),
    ("fog_cap", "CLANCY_AMBIENT_AIR"),
    ("water_light", "CLANCY_WATER_LIGHT"),
    ("leave_out", "CLANCY_LEAVE_OUT"),
    ("distant_rt_shadows", "CLANCY_DISTANT_RT_SHADOWS"),
    ("chroma_scrub", "CLANCY_AMBIENT_CHROMA_SCRUB"),
    ("mirror_light", "CLANCY_MIRROR_AMBIENT"),
    ("ray_tracing", "CLANCY_MENU_RT"),
];

/// The variable a row's kept value gives, if it is one of the row's values.
pub fn variable_for(key: &str, kept: &str) -> Option<(&'static str, &'static str)> {
    let (_, var) = VARIABLES.iter().find(|(k, _)| *k == key)?;
    let start = &super::extra::STARTS[super::extra::start(key)?];
    let (value, _) = start.values.iter().find(|(v, _)| *v == kept)?;
    Some((var, value))
}

/// At the start (`clancy run`): each row's kept value as its variable, unless the environment
/// already sets it.
pub fn lighting_choices(settings: &Path) {
    for (key, var) in VARIABLES {
        if std::env::var_os(var).is_some() {
            continue;
        }
        let Some(kept) = super::menu_value(settings, key) else { continue };
        if let Some((var, value)) = variable_for(key, &kept) {
            // SAFETY: at the start, before any thread of ours reads the environment.
            unsafe { std::env::set_var(var, value) };
            super::set_by_menu(var);
            tracing::info!("settings       menu: {var}={value}");
        }
    }
}
