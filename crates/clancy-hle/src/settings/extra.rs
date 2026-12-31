//! The new look's rows for what the layer reads at its start from
//! elsewhere than the settings file: the start options kept in the menu's
//! own file (read by `clancy run` before the title starts, the environment
//! and the command line going first), the mouse and camera lines of
//! `controls.ini` (read by `crate::modules::gameinput`), and NVIDIA's
//! shader heap (read at the start, set by `clancy nv-profile` as
//! Administrator).

use std::sync::Mutex;

use crate::modules::gameinput::mouse;

use super::State;
use super::menu;

/// Where a row gets and sets its value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Store {
    /// The menu's own file, by its key.
    Menu,
    /// Live controls, shared with key rebinds and mouse hotkeys.
    Sensitivity,
    InvertY,
    WheelInvert,
    VehicleAutoCenter,
    /// The mouse flies in the pilot's seat (`flight_mouse`).
    FlightMouse,
}

/// A row backed by the menu file or the live controls store.
pub(super) struct Start {
    pub(super) key: &'static str,
    pub(super) store: Store,
    /// Its values as kept and the message key of each one's name (or the
    /// name itself when it has no key); the first is the default.
    pub(super) values: &'static [(&'static str, &'static str)],
    /// The variable or option of the command line that goes first.
    pub(super) first: Option<&'static str>,
}

const OFF_ON: &[(&str, &str)] = &[("0", "menu.choice.off"), ("1", "menu.choice.on")];
const ON_OFF: &[(&str, &str)] = &[("1", "menu.choice.on"), ("0", "menu.choice.off")];

/// Every start option, by its key in `LAYOUT` (`+key`).
pub(super) const STARTS: &[Start] = &[
    Start {
        key: "vehicle_auto_center",
        store: Store::VehicleAutoCenter,
        values: &[("1", "menu.choice.on"), ("auto", "menu.choice.auto"), ("0", "menu.choice.off")],
        first: None,
    },
    Start {
        key: "sensitivity",
        store: Store::Sensitivity,
        values: &[("1", "1"), ("0.25", "0.25"), ("0.5", "0.5"), ("0.75", "0.75"), ("1.25", "1.25"), ("1.5", "1.5"), ("2", "2"), ("3", "3")],
        first: None,
    },
    Start { key: "invert_y", store: Store::InvertY, values: OFF_ON, first: None },
    Start { key: "wheel_invert", store: Store::WheelInvert, values: OFF_ON, first: None },
    Start { key: "flight_mouse", store: Store::FlightMouse, values: OFF_ON, first: None },
    Start {
        key: "controls",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("mnk", "look.controls.mnk"), ("pad", "look.controls.pad")],
        first: Some("CLANCY_CONTROLS"),
    },
    Start {
        key: "prompts",
        store: Store::Menu,
        // The values of `clancy_game::prompts::PROMPT_WORDS`; the pads' names are not translated.
        values: &[
            ("auto", "menu.choice.auto"),
            ("xbox", "Xbox Series"),
            ("xbox360", "Xbox 360"),
            ("playstation", "PlayStation 5"),
            ("ps4", "PlayStation 4"),
            ("nintendo", "Nintendo Switch"),
            ("steamdeck", "Steam Deck"),
            ("keys", "look.prompts.keys"),
        ],
        first: Some("CLANCY_PROMPTS"),
    },
    Start {
        key: "ds_triggers",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("1", "menu.choice.on"), ("0", "menu.choice.off")],
        first: Some("CLANCY_DS_TRIGGERS"),
    },
    Start {
        key: "output",
        store: Store::Menu,
        values: &[("0", "look.output.sdr"), ("1", "look.output.hdr10")],
        first: Some("CLANCY_HDR"),
    },
    Start {
        key: "ds_trigger_strength",
        store: Store::Menu,
        values: &[
            ("strong", "look.intensity.strong"),
            ("medium", "look.intensity.medium"),
            ("weak", "look.intensity.weak"),
            ("off", "menu.choice.off"),
        ],
        first: Some("CLANCY_DS_TRIGGER_STRENGTH"),
    },
    Start {
        key: "ds_lightbar",
        store: Store::Menu,
        values: &[
            ("dynamic", "look.lightbar.dynamic"),
            ("off", "menu.choice.off"),
            ("blue", "look.lightbar.blue"),
            ("red", "look.lightbar.red"),
            ("amber", "look.lightbar.amber"),
            ("magenta", "look.lightbar.magenta"),
            ("white", "look.lightbar.white"),
        ],
        first: Some("CLANCY_DS_LIGHTBAR"),
    },
    Start {
        key: "ds_haptics",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("1", "menu.choice.on"), ("0", "menu.choice.off")],
        first: Some("CLANCY_DS_HAPTICS"),
    },
    Start {
        key: "haptics_gain",
        store: Store::Menu,
        values: &[
            ("8", "+8 dB"),
            ("0", "0 dB"),
            ("4", "+4 dB"),
            ("6", "+6 dB"),
            ("10", "+10 dB"),
            ("12", "+12 dB"),
            ("14", "+14 dB"),
        ],
        first: Some("CLANCY_HAPTICS_GAIN_DB"),
    },
    Start { key: "mfg_unlocker", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_MFG_UNLOCKER") },
    Start {
        key: "fg_backend",
        store: Store::Menu,
        values: &[("ngx", "look.fg_backend.clancy"), ("streamline", "Streamline")],
        first: Some("CLANCY_FG_BACKEND"),
    },
    Start {
        key: "perf_overlay",
        store: Store::Menu,
        values: &[("0", "menu.choice.off"), ("mini", "look.perf.small"), ("1", "look.perf.medium")],
        first: Some("CLANCY_PERF_OVERLAY"),
    },
    Start { key: "advisor", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_NO_ADVISOR") },
    Start { key: "perf_warnings", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_PERF_WARNINGS") },
    Start {
        key: "panel_shown",
        store: Store::Menu,
        values: &[("0", "menu.choice.off"), ("mini", "look.perf.small"), ("1", "look.perf.medium")],
        first: None,
    },
    Start {
        key: "panel_scale",
        store: Store::Menu,
        values: &[("50", "50%"), ("60", "60%"), ("70", "70%"), ("80", "80%"), ("90", "90%"), ("100", "100%"), ("110", "110%"), ("120", "120%"), ("130", "130%"), ("140", "140%"), ("150", "150%")],
        first: Some("CLANCY_PANEL_SCALE"),
    },
    Start {
        key: "panel_corner",
        store: Store::Menu,
        values: &[
            ("top-left", "look.corner.top_left"),
            ("top-right", "look.corner.top_right"),
            ("bottom-left", "look.corner.bottom_left"),
            ("bottom-right", "look.corner.bottom_right"),
        ],
        first: Some("CLANCY_PANEL_CORNER"),
    },
    Start {
        key: "panel_opacity",
        store: Store::Menu,
        values: &[("50", "50%"), ("0", "0%"), ("25", "25%"), ("75", "75%"), ("100", "100%")],
        first: Some("CLANCY_PANEL_OPACITY"),
    },
    Start {
        key: "panel_color",
        store: Store::Menu,
        values: &[("black", "look.color.black"), ("plum", "look.color.plum"), ("graphite", "look.color.graphite"), ("navy", "look.color.navy"), ("petrol", "look.color.petrol"), ("forest", "look.color.forest"), ("wine", "look.color.wine"), ("violet", "look.color.violet"), ("brown", "look.color.brown"), ("midnight", "look.color.midnight")],
        first: Some("CLANCY_PANEL_COLOR"),
    },
    Start { key: "panel_small_detail", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_PANEL_SMALL_DETAIL") },
    Start {
        key: "display_mode",
        store: Store::Menu,
        values: &[
            ("windowed", "look.display.windowed"),
            ("borderless", "look.display.borderless"),
            ("fullscreen", "look.display.fullscreen"),
        ],
        first: Some("CLANCY_DISPLAY_MODE"),
    },
    Start { key: "stretch", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_STRETCH") },
    Start {
        key: "stream_budget",
        store: Store::Menu,
        values: &[("", "menu.value.default"), ("2000", "2000 MB"), ("3000", "3000 MB"), ("4000", "4000 MB"), ("5000", "5000 MB"), ("6000", "6000 MB")],
        first: Some("--stream-budget"),
    },
    Start {
        key: "card_budget",
        store: Store::Menu,
        values: &[("", "menu.value.default"), ("4096", "4096 MB"), ("6144", "6144 MB"), ("8192", "8192 MB"), ("10240", "10240 MB"), ("12288", "12288 MB")],
        first: Some("--card-budget"),
    },
    Start {
        key: "graphics_preset",
        store: Store::Menu,
        values: &[
            ("performance", "menu.choice.performance"),
            ("restore", "look.preset.performance.restore"),
        ],
        first: None,
    },
];

pub(super) fn start(key: &str) -> Option<usize> {
    STARTS.iter().position(|s| s.key == key)
}

/// A value's name as shown.
pub(super) fn name(text: &'static str) -> &'static str {
    clancy_core::i18n::lookup(text).unwrap_or(text)
}

/// The restart hint for a vehicle edit depends on whether its hook was installed.
pub(super) fn live_now(o: &Start) -> bool {
    match o.store {
        Store::VehicleAutoCenter => crate::vehicle::auto_center_hook_active(),
        Store::Sensitivity | Store::InvertY | Store::WheelInvert | Store::FlightMouse => true,
        Store::Menu => matches!(
            o.key,
            "prompts" | "display_mode" | "graphics_preset" | "ds_trigger_strength" | "ds_lightbar" | "haptics_gain" | "perf_warnings"
        ) || o.key.starts_with("panel_")
            || (o.key == "ds_haptics" && crate::modules::gameinput::dualsense_haptics_live()),
    }
}

pub(super) struct Selection {
    /// Where to open the chooser, even when the live value falls between presets.
    pub(super) index: usize,
    pub(super) custom: Option<f32>,
}

impl Selection {
    pub(super) fn selected(&self, index: usize) -> bool {
        self.custom.is_none() && self.index == index
    }
}

/// Read the active value once for both the label and the chooser.
pub(super) fn selection(s: &State, i: usize) -> Selection {
    let o = &STARTS[i];
    if o.key == super::display::ROW {
        return Selection { index: display_index(s, i), custom: None };
    }
    if fixed(i)
        && let Some(raw) = o.first.and_then(first_raw)
        && let Some(index) = match_first_value(o, &raw)
    {
        return Selection { index, custom: None };
    }
    let index = match o.store {
        Store::Sensitivity => {
            let sens = mouse::look_sensitivity();
            let (index, distance) = o.values.iter().enumerate()
                .map(|(i, (value, _))| (i, (value.parse::<f32>().expect("numeric sensitivity choice") - sens).abs()))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .expect("sensitivity presets");
            return Selection { index, custom: (distance != 0.0).then_some(sens) };
        }
        Store::InvertY => usize::from(mouse::look_invert_y()),
        Store::WheelInvert => usize::from(mouse::wheel_invert()),
        Store::FlightMouse => usize::from(mouse::flight_mouse()),
        Store::VehicleAutoCenter => {
            let value = mouse::vehicle_auto_center_mode().ini_value();
            o.values.iter().position(|&(v, _)| v == value).unwrap_or(0)
        }
        Store::Menu if o.key == "graphics_preset" => usize::from(performance_backup_available(s)),
        Store::Menu if o.key == "panel_shown" => clancy_gpu::overlay::perf::size() as usize,
        Store::Menu => menu::value(s, o.key)
            .and_then(|k| o.values.iter().position(|(v, _)| *v == k))
            .unwrap_or_else(|| default_of(o)),
    };
    Selection { index, custom: None }
}

/// The display-mode row's index ([`super::display`]): what the window shown
/// in is, once there is one; before, the mode it starts in.
fn display_index(s: &State, i: usize) -> usize {
    let o = &STARTS[i];
    let at = |value: &str| o.values.iter().position(|(v, _)| *v == value);
    let start = if fixed(i) {
        o.first.and_then(first_raw).and_then(|raw| match_first_value(o, &raw))
    } else {
        menu::value(s, o.key).and_then(|k| at(&k))
    }
    .unwrap_or_else(|| default_of(o));
    let over = *OVER.lock().unwrap_or_else(|e| e.into_inner());
    at(shown_mode(clancy_gpu::shown_borderless(), o.values[start].0, over)).unwrap_or(start)
}

/// The display mode the row shows: `start`, the mode the window started in,
/// until a window is shown; then what that window is (`borderless`, none
/// before it is shown): windowed with its frame, and without it, full
/// screen or borderless as last chosen in the row this run (`over`) or else
/// as at the start (borderless where it started windowed).
fn shown_mode(borderless: Option<bool>, start: &'static str, over: Option<&'static str>) -> &'static str {
    match borderless {
        None => start,
        Some(false) => "windowed",
        Some(true) => over.unwrap_or(if start == "fullscreen" { "fullscreen" } else { "borderless" }),
    }
}

/// The name the row last gave a window over its monitor this run
/// (`borderless` or `fullscreen`), shown while the window is so.
static OVER: Mutex<Option<&'static str>> = Mutex::new(None);

/// Whether a row cannot be changed in the menu: what goes first fixes it.
/// The display-mode row can: what goes first then chooses only the start's
/// mode, and the row switches the window for the run without keeping it.
pub(super) fn locked(i: usize) -> bool {
    STARTS[i].key != super::display::ROW && fixed(i)
}

/// The preset index used by menu navigation and settings import/export.
pub(super) fn current(s: &State, i: usize) -> usize {
    selection(s, i).index
}

/// The raw value supplied by the command line or environment for `first`, if any.
fn first_raw(first: &str) -> Option<String> {
    if first.starts_with("--") {
        cli_arg_value(std::env::args(), first)
    } else {
        std::env::var(first).ok().filter(|v| !v.trim().is_empty())
    }
}

/// Extracts the value of `--flag=VALUE` or `--flag VALUE` from an argument list.
fn cli_arg_value<I: IntoIterator<Item = String>>(args: I, flag: &str) -> Option<String> {
    let prefix = format!("{flag}=");
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if let Some(rest) = arg.strip_prefix(&prefix) {
            return Some(rest.to_owned());
        }
        if arg == flag {
            return it.next();
        }
    }
    None
}

/// Maps a raw environment-variable or command-line value for `o` onto its index
/// in `o.values`, handling the aliases accepted by the option's runtime reader.
fn match_first_value(o: &Start, raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let find = |needle: &str| o.values.iter().position(|(v, _)| v.eq_ignore_ascii_case(needle));

    // `CLANCY_NO_ADVISOR` is inverted relative to the `advisor` on/off row.
    if o.key == "advisor" {
        return match lower.as_str() {
            "1" | "true" | "on" | "yes" => find("0"),
            "0" | "false" | "off" | "no" => find("1"),
            _ => None,
        };
    }

    if let Some(idx) = find(&lower) {
        return Some(idx);
    }

    match o.key {
        "fg_backend" => match lower.as_str() {
            "sl" => find("streamline"),
            "clancy" => find("ngx"),
            _ => None,
        },
        "perf_overlay" => match lower.as_str() {
            "medium" | "on" | "true" | "yes" => find("1"),
            "small" => find("mini"),
            "off" | "false" | "no" => find("0"),
            _ => None,
        },
        "controls" => match lower.as_str() {
            "kbm" | "mouse" | "keyboard" => find("mnk"),
            "gamepad" | "controller" => find("pad"),
            _ => None,
        },
        "prompts" => clancy_game::prompts::prompts_value(&lower).and_then(find),
        "display_mode" => super::display::mode_named(&lower).and_then(find),
        "panel_scale" | "panel_opacity" => find(lower.trim_end_matches('%').trim()),
        "panel_corner" => find(&lower.replace('_', "-")),
        "sensitivity" => {
            let parsed = lower.parse::<f32>().ok()?;
            o.values
                .iter()
                .position(|(v, _)| v.parse::<f32>().ok().is_some_and(|cand| (cand - parsed).abs() < 1e-4))
        }
        _ => match lower.as_str() {
            "true" | "on" | "yes" => find("1"),
            "false" | "off" | "no" => find("0"),
            _ => None,
        },
    }
}

/// The value an option has when the file has none: the first, but for the panels' size, whose
/// default (100 %) is in the middle so that smaller sizes come before it.
pub(super) fn default_of(o: &Start) -> usize {
    if o.key == "panel_scale" { o.values.iter().position(|(v, _)| *v == "100").unwrap_or(0) } else { 0 }
}

/// Whether what goes first (the environment, the command line) fixes the option.
pub(super) fn fixed(i: usize) -> bool {
    match STARTS[i].first {
        Some(first) if first.starts_with("--") => std::env::args().any(|a| a == first || a.starts_with(&format!("{first}="))),
        Some(var) => env_chooses(std::env::var_os(var).as_deref()) && !SET_BY_MENU.lock().unwrap_or_else(|e| e.into_inner()).contains(&var),
        None => false,
    }
}

/// Whether a start option's variable, of the value `value`, chooses for it:
/// set and not blank. Every reader of these variables takes a blank value
/// (cmd keeps the space of `set CLANCY_CONTROLS= && ...`) as unset, so it
/// neither fixes the option here nor keeps `clancy run` from taking the
/// menu's choice. A value that is not text (`to_str` fails: invalid UTF-8,
/// or on Windows unpaired surrogates) chooses nothing either, as the
/// `env::var` readers take it as unset -- lossily decoding it would fix the
/// row from junk (e.g. `CLANCY_FG_BACKEND=\xFF`) the runtime never reads.
pub fn env_chooses(value: Option<&std::ffi::OsStr>) -> bool {
    value.and_then(|v| v.to_str()).is_some_and(|v| !v.trim().is_empty())
}

/// The variables `clancy run` set from the menu's file (not fixed by the user).
static SET_BY_MENU: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Notes that `var` was set from the menu's file at the start.
pub fn set_by_menu(var: &'static str) {
    SET_BY_MENU.lock().unwrap_or_else(|e| e.into_inner()).push(var);
}

/// A start option set to its value `to` and kept.
pub(super) fn set(s: &mut State, i: usize, to: usize) {
    let o = &STARTS[i];
    let value = o.values[to].0;
    if o.key == "panel_shown" {
        // At once and not kept: the panel at the start is `perf_overlay`'s.
        clancy_gpu::overlay::perf::set_size(clancy_gpu::overlay::perf::Size::of(to as u32));
        println!("settings       menu: panel_shown -> {}", name(o.values[to].1));
        return;
    }
    let saved = match o.store {
        Store::Sensitivity => Some(mouse::set_sensitivity(value.parse().expect("numeric sensitivity choice"))),
        Store::InvertY => Some(mouse::set_invert_y(value == "1")),
        Store::WheelInvert => Some(mouse::set_wheel_invert(value == "1")),
        Store::FlightMouse => Some(mouse::set_flight_mouse(value == "1")),
        Store::VehicleAutoCenter => Some(mouse::set_vehicle_auto_center_mode(
            mouse::AutoCenterMode::parse(value).expect("vehicle auto-center choice"),
        )),
        Store::Menu => None,
    };
    if let Some(result) = saved {
        match result {
            Ok(_) => println!(
                "settings       menu: {} -> {}{}", o.key, name(o.values[to].1),
                if live_now(o) { "" } else { " at the next start" }
            ),
            Err(e) => {
                let note = format!("Could not save controls.ini ({e}).");
                println!("settings       menu: {note}");
                s.menu.note = Some(note);
            }
        }
        return;
    }
    if o.key == super::display::ROW {
        // At once, as Alt+Enter does, and kept for the next start unless
        // what goes first (`CLANCY_DISPLAY_MODE`) chooses it then.
        let kept = !fixed(i);
        if kept {
            let explicit = to != default_of(o) || super::display::old_option_left(&s.file);
            menu::set_value(s, o.key, explicit.then_some(value));
        }
        if value != "windowed" {
            *OVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
        }
        let now = clancy_gpu::set_borderless(value != "windowed");
        let by = super::display::fixed_by();
        println!(
            "settings       menu: display_mode -> {}{}",
            name(o.values[to].1),
            match (now, kept) {
                (true, true) => String::new(),
                (true, false) => format!(" for this run ({by} chooses the next start's)"),
                (false, true) => " at the next start".to_owned(),
                (false, false) => format!(" not taken (no window yet, and {by} chooses the next start's)"),
            }
        );
        return;
    }
    menu::set_value(s, o.key, (to != default_of(o) && !value.is_empty()).then_some(value));
    if o.key == "prompts" {
        clancy_core::controller::set_live_prompts_choice(clancy_core::controller::PromptsChoice::parse(value));
        println!("settings       menu: prompts -> {}", name(o.values[to].1));
        return;
    }
    if o.key.starts_with("panel_") {
        // At once: the panels read it at their next painting.
        clancy_gpu::overlay::panels::set(o.key, value);
        println!("settings       menu: {} -> {}", o.key, name(o.values[to].1));
        return;
    }
    if o.key == "perf_warnings" {
        // At once: the warnings' thread looks at the switch each second.
        clancy_gpu::overlay::warnings::set_on(value != "0");
        println!("settings       menu: perf_warnings -> {}", name(o.values[to].1));
        return;
    }
    if o.key == "ds_trigger_strength" {
        crate::modules::gameinput::set_dualsense_trigger_intensity(value);
        println!("settings       menu: ds_trigger_strength -> {}", name(o.values[to].1));
        return;
    }
    if o.key == "ds_lightbar" {
        crate::modules::gameinput::set_dualsense_lightbar((value != "dynamic").then_some(value));
        println!("settings       menu: ds_lightbar -> {}", name(o.values[to].1));
        return;
    }
    if o.key == "ds_haptics" {
        let now = crate::modules::gameinput::set_dualsense_haptics(value);
        println!(
            "settings       menu: ds_haptics -> {}{}",
            name(o.values[to].1),
            if now { "" } else { " at the next start" }
        );
        return;
    }
    if o.key == "haptics_gain" {
        if let Ok(db) = value.parse::<f32>() {
            crate::modules::gameinput::set_dualsense_haptics_gain_db(db);
        }
        println!("settings       menu: haptics_gain -> {}", name(o.values[to].1));
        return;
    }
    println!("settings       menu: {} at the next start -> {}", o.key, name(o.values[to].1));
}

/// Alt+Enter switched the window (`clancy_gpu::on_alt_enter`): the display
/// mode is kept as the menu's row keeps it, so the row shows what is on the
/// screen and the next start opens in it. Nothing is kept while the
/// environment or the command line fixes the option, as it goes first at the
/// next start anyway.
pub(super) fn alt_enter_switched(s: &mut State, borderless: bool) {
    let Some(i) = STARTS.iter().position(|o| o.key == super::display::ROW) else {
        return;
    };
    if fixed(i) {
        return;
    }
    let o = &STARTS[i];
    // Over the monitor: by the name the row shows for it (full screen or borderless).
    let kept = menu::value(s, o.key);
    let over = *OVER.lock().unwrap_or_else(|e| e.into_inner());
    let wanted = if borderless { shown_mode(Some(true), kept.as_deref().and_then(super::display::mode_named).unwrap_or("windowed"), over) } else { "windowed" };
    let to = o.values.iter().position(|(v, _)| *v == wanted).unwrap_or(0);
    // A window kept explicitly while the settings file keeps the old option.
    let explicit = to != 0 || super::display::old_option_left(&s.file);
    let now_kept = kept.as_deref().and_then(super::display::mode_named);
    if now_kept == Some(wanted) || (now_kept.is_none() && !explicit) {
        return;
    }
    menu::set_value(s, o.key, explicit.then_some(o.values[to].0));
    println!("settings       Alt+Enter: display_mode -> {} (kept for the next start)", name(o.values[to].1));
}

const PERFORMANCE_SETTINGS: &[(&str, &str)] = &[
    ("upscaler_mode", "ultra performance"),
    ("texture_detail", "2 levels down"),
];
const PERFORMANCE_BACKUP_MARKER: &str = "performance_preset_backup";

fn performance_backup_key(key: &str) -> String {
    format!("{PERFORMANCE_BACKUP_MARKER}_{key}")
}

pub(super) fn performance_backup_available(s: &State) -> bool {
    menu::value(s, PERFORMANCE_BACKUP_MARKER).as_deref() == Some("1")
}

/// Apply only the two graphics options with a documented, direct performance
/// trade-off. Save their previous values in menu_style.ini for later restore.
pub(super) fn apply_performance_preset(s: &mut State) {
    let had_backup = performance_backup_available(s);
    let targets: Vec<(usize, &str, super::Pick)> = PERFORMANCE_SETTINGS
        .iter()
        .filter_map(|&(key, value)| {
            let index = s.opts.iter().position(|o| o.def.key == key)?;
            let opt = &s.opts[index];
            if opt.env.is_some() {
                return None;
            }
            Some((index, key, super::parse(opt.def, value)?))
        })
        .collect();

    if targets.is_empty() {
        s.menu.note = Some(clancy_core::i18n::text("look.preset.performance.fixed").to_owned());
        return;
    }

    if !had_backup {
        for &(index, key, _) in &targets {
            let opt = &s.opts[index];
            let previous = opt.wanted.map_or_else(
                || "default".to_owned(),
                |i| opt.def.choices[i].text.to_owned(),
            );
            menu::set_value(s, &performance_backup_key(key), Some(&previous));
        }
        menu::set_value(s, PERFORMANCE_BACKUP_MARKER, Some("1"));
    }

    for (index, _, value) in targets {
        menu::change(s, index, value);
    }
    s.menu.note = Some(clancy_core::i18n::text("look.preset.performance.applied").to_owned());
}

/// Restore the exact values captured before the first preset application.
pub(super) fn restore_performance_preset(s: &mut State) {
    if !performance_backup_available(s) {
        s.menu.note = Some(clancy_core::i18n::text("look.preset.performance.no_backup").to_owned());
        return;
    }

    let previous: Vec<(usize, super::Pick)> = PERFORMANCE_SETTINGS
        .iter()
        .filter_map(|&(key, _)| {
            let value = menu::value(s, &performance_backup_key(key))?;
            let index = s.opts.iter().position(|o| o.def.key == key)?;
            Some((index, super::parse(s.opts[index].def, &value)?))
        })
        .collect();

    for (index, value) in previous {
        menu::change(s, index, value);
    }
    for &(key, _) in PERFORMANCE_SETTINGS {
        menu::set_value(s, &performance_backup_key(key), None);
    }
    menu::set_value(s, PERFORMANCE_BACKUP_MARKER, None);
    s.menu.note = Some(clancy_core::i18n::text("look.preset.performance.restored").to_owned());
}

pub(super) fn toggle_performance_preset(s: &mut State) {
    if performance_backup_available(s) {
        restore_performance_preset(s);
    } else {
        apply_performance_preset(s);
    }
}

// ---------------------------------------------------------------- restart

/// Starts clancy again with the same command line and ends this run. The
/// variables `clancy run` set from the menu's file are left out, so the new
/// run reads that file again. False if the new run could not be started.
// (Under test the menu counts its restarts instead: `look::restart`.)
#[cfg_attr(test, allow(dead_code))]
pub(super) fn restart() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(std::env::args_os().skip(1));
    for var in SET_BY_MENU.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        cmd.env_remove(var);
    }
    match cmd.spawn() {
        Ok(_) => {
            println!("settings       menu: restarting");
            crate::playtime::checkpoint();
            crate::modules::gameinput::shutdown();
            clancy_core::logging::close();
            std::process::exit(0);
        }
        Err(e) => {
            println!("settings       menu: restart not started ({e})");
            false
        }
    }
}

// ------------------------------------------------------------ shader heap

/// NVIDIA's shader heap for clancy.exe as read at the start: none if it
/// could not be read (no NVIDIA driver), else the profile's size in MiB
/// (none: the driver's default, 512).
static HEAP: Mutex<Option<Option<u32>>> = Mutex::new(None);

/// The shader heap as `clancy run` read it at the start; said in the log, as
/// device-removed reports need it (the driver's 512 MiB default is a known
/// cause of 0x887A0005, #2925).
pub fn shader_heap_is(read: Option<Option<u32>>) {
    if let Some(line) = heap_line(read) {
        println!("nvidia         {line}");
    }
    *HEAP.lock().unwrap_or_else(|e| e.into_inner()) = read;
}

/// The log's line for the heap read at the start (`None`: no NVIDIA driver,
/// nothing to say).
fn heap_line(read: Option<Option<u32>>) -> Option<String> {
    Some(match read? {
        None => "shader heap: 512 MiB, the driver's default".to_owned(),
        Some(mb) => format!("shader heap: {mb} MiB, from the driver profile"),
    })
}

pub(super) fn heap() -> Option<Option<u32>> {
    *HEAP.lock().unwrap_or_else(|e| e.into_inner())
}

/// The sizes `clancy nv-profile` sets.
pub(super) const HEAPS: [u32; 2] = [1024, 2048];

/// The heap's size asked of `clancy nv-profile` in this run, if any.
static ASKED: Mutex<Option<u32>> = Mutex::new(None);

pub(super) fn asked() -> Option<u32> {
    *ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: *mut std::ffi::c_void,
        verb: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> isize;
}

/// Runs `clancy nv-profile --mb <mb>` as Administrator (Windows asks first)
/// for clancy.exe and the title's executable. True if it was started.
pub(super) fn set_heap(mb: u32) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut params = format!("nv-profile --mb {mb}");
    // `clancy run <title exe> ...`: the title's executable by its name.
    if let Some(title) = std::env::args().nth(2).as_deref().and_then(|a| std::path::Path::new(a).file_name().map(|n| n.to_string_lossy().into_owned()))
        && title.to_ascii_lowercase().ends_with(".exe")
    {
        params.push_str(&format!(" --exe \"{title}\""));
    }
    let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file, params) = (wide("runas"), wide(&exe.to_string_lossy()), wide(&params));
    // SAFETY: zero-ended strings that live through the call; no window.
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), params.as_ptr(), std::ptr::null(), 0) };
    let started = r > 32;
    if started {
        *ASKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(mb);
    }
    println!("settings       menu: shader heap {mb} MiB {}", if started { "asked as Administrator" } else { "not asked (refused)" });
    started
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `clancy run` sets each start option's variable from the menu's file, so
    /// one in the warm manifest's identity throws the manifest away at the
    /// next start whenever the option changes in the menu. Every option's
    /// variable keeps it but those named here, which a title pipeline's
    /// description may follow: an option added later must be placed here or
    /// in the manifest's runtime list when it is added.
    #[test]
    fn every_start_variable_is_placed_for_the_warm_manifest() {
        const IN_THE_IDENTITY: [&str; 2] = ["CLANCY_HDR", "CLANCY_MFG_UNLOCKER"];
        let vars: Vec<&str> =
            STARTS.iter().filter_map(|o| o.first).filter(|f| f.starts_with("CLANCY_")).collect();
        for named in ["CLANCY_PANEL_COLOR", "CLANCY_DISPLAY_MODE"].iter().chain(&IN_THE_IDENTITY) {
            assert!(vars.contains(named), "{named} is no start option's variable: {vars:?}");
        }
        for var in vars {
            assert_eq!(
                clancy_gpu::pipeline::keeps_warm_manifest(var),
                !IN_THE_IDENTITY.contains(&var),
                "{var}: placed otherwise for the warm manifest than listed here"
            );
        }
    }

    /// An empty or blank variable chooses nothing, as its readers take it:
    /// the menu's choice is used at the start and the row is not shown as
    /// fixed by the environment.
    #[test]
    fn a_blank_variable_leaves_the_choice_to_the_menu() {
        use std::ffi::OsStr;
        for value in [None, Some(""), Some(" "), Some("\t"), Some(" \r")] {
            assert!(!env_chooses(value.map(OsStr::new)), "{value:?}");
        }
        for value in ["pad", " mnk ", "0"] {
            assert!(env_chooses(Some(OsStr::new(value))), "{value:?}");
        }
    }

    /// Non-text garbage chooses nothing, as the `env::var` readers take it
    /// as unset (and `switch::on` reads it as off): lossily decoding
    /// `b"\xFF"` would otherwise fix the row from junk no reader sees.
    #[cfg(unix)]
    #[test]
    fn a_variable_that_is_not_utf8_leaves_the_choice_to_the_menu() {
        use std::os::unix::ffi::OsStrExt;
        for bytes in [&b"\xFF"[..], b"0\xFF", b"pad\xFF", b" \xFF"] {
            let value = OsStr::from_bytes(bytes);
            assert!(value.to_str().is_none(), "{bytes:?} is not text");
            assert!(!env_chooses(Some(value)), "{bytes:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_variable_that_is_not_utf16_text_leaves_the_choice_to_the_menu() {
        use std::os::windows::ffi::OsStringExt;
        // `0` with a lone surrogate in it, a lone surrogate alone, and
        // `pad` with a lone surrogate.
        for wide in [&[0x30, 0xD800][..], &[0xD800][..], &[0x70, 0x61, 0x64, 0xD800][..]] {
            let value = std::ffi::OsString::from_wide(wide);
            assert!(value.to_str().is_none(), "{wide:?} is not text");
            assert!(!env_chooses(Some(&value)), "{wide:?}");
        }
    }

    /// The heap's size reaches the log at the start (#2925), and nothing is
    /// said without an NVIDIA driver.
    #[test]
    fn heap_line_says_the_size_and_nothing_without_an_nvidia_driver() {
        assert_eq!(heap_line(None), None);
        assert_eq!(
            heap_line(Some(None)).as_deref(),
            Some("shader heap: 512 MiB, the driver's default")
        );
        assert_eq!(heap_line(Some(Some(2048))).as_deref(), Some("shader heap: 2048 MiB, from the driver profile"));
    }

    #[test]
    fn performance_preset_only_uses_known_picture_settings() {
        for &(key, value) in PERFORMANCE_SETTINGS {
            let setting = clancy_game::settings::SETTINGS
                .iter()
                .find(|setting| setting.key == key)
                .unwrap();
            assert_eq!(
                setting.page,
                clancy_game::settings::Page::Picture,
                "{key} must remain a tested picture setting"
            );
            assert!(super::super::parse(setting, value).is_some(), "{key} must offer {value}");
        }
    }

    /// Alt+Enter keeps the mode it switched to in the menu's file, the way
    /// the menu's row does: borderless written, windowed (the default) taken
    /// out, and a switch to what is already kept writes nothing.
    #[test]
    fn alt_enter_keeps_the_display_mode_for_the_next_start() {
        if fixed(STARTS.iter().position(|o| o.key == "display_mode").expect("display_mode")) {
            return; // CLANCY_DISPLAY_MODE set where the tests run: the option is fixed
        }
        let dir = std::env::temp_dir().join(format!("clancy-extra-alt-enter-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let mut s = State {
            path: dir.join("settings.ini"),
            file: super::super::file::File::parse(""),
            opts: Vec::new(),
            menu: super::super::menu::Menu::default(),
            manager: None,
            live: false,
            applied: false,
        };
        let kept = |s: &State| menu::value(s, "display_mode");
        alt_enter_switched(&mut s, true);
        let after_on = kept(&s);
        let file_on = std::fs::read_to_string(dir.join("menu_style.ini")).unwrap_or_default();
        alt_enter_switched(&mut s, true);
        let after_again = kept(&s);
        alt_enter_switched(&mut s, false);
        let after_off = kept(&s);
        let file_off = std::fs::read_to_string(dir.join("menu_style.ini")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(after_on.as_deref(), Some("borderless"));
        assert!(file_on.contains("display_mode = borderless"), "{file_on:?}");
        assert_eq!(after_again.as_deref(), Some("borderless"));
        assert_eq!(after_off, None);
        assert!(!file_off.contains("display_mode"), "{file_off:?}");
    }

    /// Alt+Enter back over the monitor keeps a full screen kept as full
    /// screen (both are the same window), and back to a frame takes it out.
    #[test]
    fn alt_enter_keeps_a_full_screen_kept() {
        if fixed(STARTS.iter().position(|o| o.key == "display_mode").expect("display_mode")) {
            return; // CLANCY_DISPLAY_MODE set where the tests run: the option is fixed
        }
        let dir = std::env::temp_dir().join(format!("clancy-extra-alt-enter-full-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let mut s = State {
            path: dir.join("settings.ini"),
            file: super::super::file::File::parse(""),
            opts: Vec::new(),
            menu: super::super::menu::Menu::default(),
            manager: None,
            live: false,
            applied: false,
        };
        menu::set_value(&mut s, "display_mode", Some("fullscreen"));
        alt_enter_switched(&mut s, true);
        let after_on = menu::value(&s, "display_mode");
        alt_enter_switched(&mut s, false);
        let after_off = menu::value(&s, "display_mode");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(after_on.as_deref(), Some("fullscreen"));
        assert_eq!(after_off, None);
    }

    /// A settings file that kept the old option (it could not be written):
    /// the row and Alt+Enter keep even a window explicitly, so the old
    /// option never counts again at the next start.
    #[test]
    fn a_window_is_kept_explicitly_while_the_old_option_stays() {
        let i = STARTS.iter().position(|o| o.key == "display_mode").expect("display_mode");
        if fixed(i) {
            return; // CLANCY_DISPLAY_MODE set where the tests run: the option is fixed
        }
        let dir = std::env::temp_dir().join(format!("clancy-extra-old-left-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let state = |text: &str| State {
            path: dir.join("settings.ini"),
            file: super::super::file::File::parse(text),
            opts: Vec::new(),
            menu: super::super::menu::Menu::default(),
            manager: None,
            live: false,
            applied: false,
        };
        let _ = std::fs::remove_file(dir.join("menu_style.ini"));
        let mut s = state("[picture]\nborderless = on\n");
        alt_enter_switched(&mut s, false);
        let key_back = menu::value(&s, "display_mode");
        alt_enter_switched(&mut s, true);
        set(&mut s, i, 0);
        let row_back = menu::value(&s, "display_mode");
        let next = super::super::display::decide(None, None, row_back.as_deref(), Some("on"));
        // Without the old option, a window is the key taken out, as before.
        let mut plain = state("[picture]\nhdr = on\n");
        set(&mut plain, i, 0);
        let plain_back = menu::value(&plain, "display_mode");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(key_back.as_deref(), Some("windowed"));
        assert_eq!(row_back.as_deref(), Some("windowed"));
        assert_eq!(next.mode, "windowed");
        assert_eq!(plain_back, None);
    }

    /// The display-mode row shows what the window is: the start's mode
    /// before a window is shown, then windowed with its frame, and without
    /// it the name last chosen in the row, else the start's (borderless for
    /// a start windowed: Alt+Enter or another switch took it over).
    #[test]
    fn the_display_row_shows_what_the_window_is() {
        for start in ["windowed", "borderless", "fullscreen"] {
            assert_eq!(shown_mode(None, start, None), start);
            assert_eq!(shown_mode(None, start, Some("fullscreen")), start);
            assert_eq!(shown_mode(Some(false), start, None), "windowed");
            assert_eq!(shown_mode(Some(false), start, Some("fullscreen")), "windowed");
            assert_eq!(shown_mode(Some(true), start, Some("borderless")), "borderless");
            assert_eq!(shown_mode(Some(true), start, Some("fullscreen")), "fullscreen");
        }
        // The case reported: the .bat's borderless with the old option saved off; the
        // window is borderless and the row says so (it said off before).
        assert_eq!(shown_mode(Some(true), "borderless", None), "borderless");
        assert_eq!(shown_mode(Some(true), "fullscreen", None), "fullscreen");
        assert_eq!(shown_mode(Some(true), "windowed", None), "borderless");
    }

    /// The display-mode row can be changed in the menu while what goes
    /// first fixes it (it then chooses only the start); the others cannot.
    #[test]
    fn only_the_display_row_is_left_open_when_fixed() {
        for (i, o) in STARTS.iter().enumerate() {
            if o.key == "display_mode" {
                assert!(!locked(i));
            } else {
                assert_eq!(locked(i), fixed(i), "{}", o.key);
            }
        }
    }

    #[test]
    fn every_start_option_has_a_default_first_and_distinct_values() {
        for o in STARTS {
            let mut seen: Vec<&str> = Vec::new();
            for (v, _) in o.values {
                assert!(!seen.contains(v), "{}: {v} twice", o.key);
                seen.push(v);
            }
        }
    }

    #[test]
    fn env_and_cli_values_map_to_start_option_choices() {
        let by_key = |k: &str| &STARTS[start(k).unwrap_or_else(|| panic!("missing start {k}"))];
        let val = |k: &str, raw: &str| {
            let o = by_key(k);
            match_first_value(o, raw).map(|idx| o.values[idx].0)
        };

        assert_eq!(val("fg_backend", "streamline"), Some("streamline"));
        assert_eq!(val("fg_backend", " STREAMLINE "), Some("streamline"));
        assert_eq!(val("fg_backend", "sl"), Some("streamline"));
        assert_eq!(val("fg_backend", "ngx"), Some("ngx"));
        assert_eq!(val("fg_backend", "clancy"), Some("ngx"));
        assert_eq!(val("fg_backend", "unknown"), None);

        for raw in ["nintendo", "switch", "switch-pro", " SWITCH-PRO "] {
            assert_eq!(val("prompts", raw), Some("nintendo"), "{raw}");
        }
        assert_eq!(val("prompts", "auto"), Some("auto"));
        assert_eq!(val("prompts", "xbox"), Some("xbox"));
        assert_eq!(val("prompts", "ps5"), Some("playstation"));
        assert_eq!(val("prompts", "keyboard"), Some("keys"));
        for (raw, value) in [
            ("xbox360", "xbox360"),
            ("x360", "xbox360"),
            ("ps4", "ps4"),
            ("DualShock4", "ps4"),
            ("steamdeck", "steamdeck"),
            ("steam-deck", "steamdeck"),
            ("deck", "steamdeck"),
            ("series", "xbox"),
        ] {
            assert_eq!(val("prompts", raw), Some(value), "{raw}");
        }
        // Every word the variable takes is a value of the row.
        for (word, value) in clancy_game::prompts::PROMPT_WORDS {
            assert_eq!(val("prompts", word), Some(*value), "{word}");
        }

        assert_eq!(val("advisor", "1"), Some("0"));
        assert_eq!(val("advisor", "true"), Some("0"));
        assert_eq!(val("advisor", "0"), Some("1"));
        assert_eq!(val("advisor", "off"), Some("1"));

        assert_eq!(val("mfg_unlocker", "1"), Some("1"));
        assert_eq!(val("mfg_unlocker", "true"), Some("1"));
        assert_eq!(val("perf_overlay", "medium"), Some("1"));
        assert_eq!(val("perf_overlay", "small"), Some("mini"));
        assert_eq!(val("panel_scale", "120%"), Some("120"));
        assert_eq!(val("panel_corner", "top_right"), Some("top-right"));
        assert_eq!(val("sensitivity", "1.0"), Some("1"));
        assert_eq!(val("stream_budget", "4000"), Some("4000"));
        assert_eq!(val("display_mode", "fullscreen"), Some("fullscreen"));
        assert_eq!(val("display_mode", "exclusive"), Some("fullscreen"));
        assert_eq!(val("display_mode", "Borderless_Fullscreen"), Some("borderless"));
        assert_eq!(val("display_mode", "window"), Some("windowed"));
        assert_eq!(val("display_mode", "on"), None);

        let args = |s: &[&str]| s.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            cli_arg_value(args(&["clancy", "run", "--stream-budget=4000"]), "--stream-budget").as_deref(),
            Some("4000")
        );
        assert_eq!(
            cli_arg_value(args(&["clancy", "run", "--card-budget", "8192"]), "--card-budget").as_deref(),
            Some("8192")
        );
    }

    #[test]
    fn current_shows_env_override_when_fixed_by_environment() {
        let fg_idx = start("fg_backend").expect("fg_backend");
        let dir = std::env::temp_dir().join(format!("clancy-extra-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let s = State {
            path: dir.join("settings.ini"),
            file: super::super::file::File::parse(""),
            opts: Vec::new(),
            menu: super::super::menu::Menu::default(),
            manager: None,
            live: false,
            applied: false,
        };

        let prev = std::env::var_os("CLANCY_FG_BACKEND");
        // SAFETY: isolated single-var test, restored before returning.
        unsafe { std::env::set_var("CLANCY_FG_BACKEND", "streamline") };
        let shown = STARTS[fg_idx].values[current(&s, fg_idx)].0;
        let is_fixed = fixed(fg_idx);
        match prev {
            Some(v) => unsafe { std::env::set_var("CLANCY_FG_BACKEND", v) },
            None => unsafe { std::env::remove_var("CLANCY_FG_BACKEND") },
        }
        let _ = std::fs::remove_dir_all(&dir);

        assert!(is_fixed);
        assert_eq!(shown, "streamline");
    }
}
