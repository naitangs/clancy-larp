//! Rows of the menu's own file that a part of this program reads when it begins, from the variable that is its switch: the menu's file says it unless
//! somebody has said it outside. They count from the next start on.
use std::collections::BTreeMap;
use std::path::Path;

/// The rows, the variables, and what the variable gets for a value of the row where that is another text.
const ROWS: &[(&str, &str, &[(&str, &str)])] = &[
    ("hdr_paper_white", "CLANCY_HDR_PAPER_WHITE", &[]),
    ("hdr_max_nits", "CLANCY_HDR_MAX_NITS", &[]),
    ("perf_overlay", "CLANCY_PERF_OVERLAY", &[]),
    ("cutscene_bars", "CLANCY_CUTSCENE_BARS", &[]),
    ("aniso", "CLANCY_ANISO", &[]),
    ("tearing", "CLANCY_NO_TEARING", &[("0", "1"), ("1", "0")]),
    ("achievements", "CLANCY_ACHIEVEMENTS", &[]),
    ("pause_entries", "CLANCY_PAUSE_ENTRIES", &[]),
    ("dlc_owned", "CLANCY_DLC_OWNED", &[]),
    ("record_guard", "CLANCY_RECORD_GUARD", &[]),
    ("recording_threads", "CLANCY_SUBRENDER_WORKERS", &[("title", "5")]),
    ("lighting_parts", "CLANCY_LIGHTING_PARTS", &[]),
    ("stream_budget", "CLANCY_STREAM_BUDGET_MB", &[]),
    ("prompts", "CLANCY_PROMPTS", &[]),
    ("dualsense", "CLANCY_DUALSENSE", &[]),
    ("ds_triggers", "CLANCY_DS_TRIGGERS", &[]),
    ("ds_haptics", "CLANCY_DS_HAPTICS", &[]),
    ("map_key_speed", "CLANCY_KEY_STICK_MENU", &[]),
    ("mfg_unlocker", "CLANCY_MFG_UNLOCKER", &[]),
    ("force_mfg_rtx40", "CLANCY_FORCE_MFG_RTX40", &[]),
    ("fg_backend", "CLANCY_FG_BACKEND", &[("auto", ""), ("ngx", ""), ("clancy", "ngx")]),
];

/// What the row "Controls" asks of the parts that read pads and keys.
const CONTROLS: &[(&str, &[(&str, &str)])] =
    &[("mnk", &[("CLANCY_MNK", "1"), ("CLANCY_NO_PADS", "1")]), ("pad", &[("CLANCY_MNK", "0")]), ("dualsense", &[("CLANCY_MNK", "0"), ("CLANCY_DUALSENSE", "1"), ("CLANCY_PROMPTS", "playstation")])];

pub(crate) fn has(row: &str) -> bool {
    row == "controls" || ROWS.iter().any(|r| r.0 == row)
}

/// What the row's variable gets.
fn said(row: usize, value: &str) -> String {
    let (.., texts) = ROWS[row];
    texts.iter().find(|(of, _)| *of == value).map_or(value, |(_, text)| text).to_owned()
}

/// Sets a variable that nobody has set outside.
fn give(variable: &'static str, value: &str, why: &str) {
    if std::env::var_os(variable).is_some_and(|v| !v.is_empty()) && !super::super::by_menu(variable) {
        return;
    }
    tracing::info!("menu: {why}: {variable}={value}");
    // SAFETY: Windows has a lock of its own for these.
    unsafe { std::env::set_var(variable, value) };
    super::super::set_by_menu(variable);
}

/// What the menu's file kept of a DualSense's triggers before they had numbers, and a strength for each trigger in each place, said the way it is said
/// now. The file is written once.
fn with_todays_names(settings: &Path, mut kept: BTreeMap<String, String>) -> BTreeMap<String, String> {
    if !today(&mut kept) {
        return kept;
    }
    let text: String = kept.iter().map(|(k, x)| format!("{k} = {x}\n")).collect();
    if let Err(why) = super::super::save(&super::super::menu_path(settings), &text) {
        tracing::info!("menu: its file could not be written: {why}");
    }
    kept
}

/// Whether something of it was said in the old way.
fn today(kept: &mut BTreeMap<String, String>) -> bool {
    let number = |word: &str| match word {
        "strong" => Some("10"),
        "medium" => Some("7"),
        "weak" => Some("3"),
        "off" => Some("off"),
        _ => None,
    };
    let mut old = false;
    if let Some(level) = kept.get("ds_trigger_strength").filter(|word| *word != "off").and_then(|word| number(word)) {
        kept.insert("ds_trigger_strength".into(), level.into());
        old = true;
    }
    for (was, are) in [("ds_trigger_strength_left", ["ds_aim_trigger", "ds_brake_trigger"]), ("ds_trigger_strength_right", ["ds_shoot_trigger", "ds_gas_trigger"])] {
        let Some(word) = kept.remove(was) else { continue };
        old = true;
        for (row, level) in are.into_iter().filter_map(|row| Some((row, number(&word)?))) {
            kept.entry(row.into()).or_insert_with(|| level.into());
        }
    }
    old
}

/// Rows here that the translating engine keeps in the settings' own file, and what they are called there.
const IN_THE_SETTINGS: &[(&str, &str)] = &[("hdr_paper_white", "hdr_paper_white"), ("hdr_max_nits", "hdr_peak_nits")];

/// What `text`, the settings' file, has of those: numbers only, the last that is one.
fn of_the_settings(text: &str) -> Vec<(&'static str, String)> {
    let number = |key: &str| {
        let values = text.lines().filter_map(|l| l.split_once('=')).filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim());
        values.filter(|v| v.parse::<f32>().is_ok_and(f32::is_finite)).last().map(str::to_owned)
    };
    IN_THE_SETTINGS.iter().filter_map(|&(row, key)| Some((row, number(key)?))).collect()
}

/// Before those parts begin: the rows as the menu's file has them.
pub(crate) fn rows(settings: &Path) {
    let kept = with_todays_names(settings, super::super::menu_values(settings));
    for (i, &(row, variable, _)) in ROWS.iter().enumerate() {
        if let Some(value) = kept.get(row) {
            give(variable, &said(i, value), &format!("{row} is kept"));
        }
    }
    for (row, value) in of_the_settings(&super::super::read_text(settings).unwrap_or_default()) {
        if !kept.contains_key(row)
            && let Some(&(_, variable, _)) = ROWS.iter().find(|r| r.0 == row)
        {
            give(variable, &value, &format!("{row} is in the settings"));
        }
    }
    let controls = kept.get("controls").and_then(|value| CONTROLS.iter().find(|(of, _)| of == value));
    for (variable, value) in controls.map_or(&[][..], |(_, all)| all) {
        give(variable, value, "controls is kept");
    }
    // (Without pads they stay on, or nothing would be left to play with.)
    if controls.is_none_or(|(of, _)| *of != "mnk") && clancy_native_input::kept_in_controls_ini("enabled").is_some_and(|on| matches!(on.trim(), "0" | "off" | "false")) {
        give("CLANCY_MNK", "0", "mouse and keyboard are off");
    }
    crate::engine::budget::configure(kept.get("ultrawide").map(String::as_str), kept.get("ultrawide_scale").map(String::as_str));
    super::at_once::begins(&kept);
    crate::screenshot::set_names(kept.get(super::super::look::SHOT_NAME).map(String::as_str));
    crate::settings::say_the_view(kept.get("view_notice").is_none_or(|v| v != "0"));
    crate::panels::building::tell(kept.get("building_notice").is_none_or(|v| v != "0"));
    crate::panels::warns::tell(kept.get("perf_warnings").is_none_or(|v| v != "0"));
    super::super::look::quiet_behind(kept.get("quiet_behind").is_some_and(|v| v == "1"));
    crate::render::behind::limit(kept.get("fps_behind").and_then(|v| v.parse().ok()));
    crate::settings::let_f7(kept.get("view_key").is_none_or(|v| v != "0"));
    crate::render::generate::rest_in_cutscenes(kept.get("cutscene_gate").is_some_and(|v| v == "1"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_kept_of_the_triggers_is_said_the_new_way_once() {
        let of = |lines: &[(&str, &str)]| lines.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect::<BTreeMap<_, _>>();
        let mut kept = of(&[("ds_trigger_strength", "medium"), ("ds_trigger_strength_left", "weak"), ("ds_trigger_strength_right", "off"), ("ds_gas_trigger", "4"), ("engine", "native")]);
        assert!(today(&mut kept));
        assert_eq!(kept, of(&[("ds_trigger_strength", "7"), ("ds_aim_trigger", "3"), ("ds_brake_trigger", "3"), ("ds_shoot_trigger", "off"), ("ds_gas_trigger", "4"), ("engine", "native")]));
        assert!(!today(&mut kept) && !today(&mut of(&[("ds_trigger_strength", "off")])) && !today(&mut of(&[])));
    }

    #[test]
    fn the_brightness_of_a_bright_screen_is_taken_from_the_settings() {
        let of = |text| of_the_settings(text);
        assert_eq!(of("[picture]\nhdr = on\nhdr_paper_white = 200\nhdr_peak_nits = default\n"), [("hdr_paper_white", "200".to_owned())]);
        assert_eq!(of("hdr_peak_nits = 850\r\n"), [("hdr_max_nits", "850".to_owned())]);
        assert!(of("hdr_paper_white = default\n").is_empty() && of("").is_empty());
        for (row, _) in IN_THE_SETTINGS {
            assert!(ROWS.iter().any(|r| r.0 == *row), "{row}");
        }
    }

    #[test]
    fn rows_are_there_and_say_what_the_parts_read() {
        assert!(super::super::super::extra::start("controls").is_some());
        for (row, ..) in ROWS {
            assert!(super::super::super::extra::start(row).is_some(), "{row}");
        }
        let of = |row: &str, value| said(ROWS.iter().position(|r| r.0 == row).unwrap(), value);
        // (`ngx` in the file is from builds whose automatic was called so.)
        assert_eq!(["auto", "ngx", "clancy", "streamline"].map(|v| of("fg_backend", v)), ["", "", "ngx", "streamline"]);
        assert_eq!((of("tearing", "0"), of("recording_threads", "title"), of("stream_budget", "3000")), ("1".into(), "5".into(), "3000".into()));
    }
}
