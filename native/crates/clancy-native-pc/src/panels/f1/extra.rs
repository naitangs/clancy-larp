//! The new look's rows for what the layer reads at its start from
//! elsewhere than the settings file: the start options kept in the menu's
//! own file (read by `clancy run` before the title starts, the environment
//! and the command line going first), the mouse and camera lines of
//! `controls.ini` (read by `crate::panels::f1::base::modules::gameinput`), and NVIDIA's
//! shader heap (read at the start, set by `clancy nv-profile` as
//! Administrator).

use crate::panels::f1::base::ours;
use std::sync::Mutex;

use super::State;
use super::menu;
use crate::panels::f1::base::modules::gameinput::mouse;

/// Where a start option is kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Store {
    /// The menu's own file, by its key.
    Menu,
    /// `controls.ini`, by its key.
    Controls,
}

/// A row the layer takes at its next start.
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

/// The preload's worker counts the menu offers, auto first.
pub const PRELOAD_WORKERS: &[(&str, &str)] = &[
    ("", "menu.choice.auto"),
    ("1", "1"),
    ("2", "2"),
    ("4", "4"),
    ("6", "6"),
    ("8", "8"),
    ("12", "12"),
    ("16", "16"),
    ("24", "24"),
    ("32", "32"),
];
const ON_OFF: &[(&str, &str)] = &[("1", "menu.choice.on"), ("0", "menu.choice.off")];

/// How strong a DualSense's triggers are: 10 as on a PlayStation 5, 20 all the controller has.
const TRIGGER_STRENGTHS: &[(&str, &str)] = &[
    ("10", "10"), ("off", "menu.choice.off"), ("1", "1"), ("2", "2"), ("3", "3"), ("4", "4"), ("5", "5"), ("6", "6"), ("7", "7"), ("8", "8"), ("9", "9"),
    ("11", "11"), ("12", "12"), ("13", "13"), ("14", "14"), ("15", "15"), ("16", "16"), ("17", "17"), ("18", "18"), ("19", "19"), ("20", "20"),
];

/// The same for one trigger in one place.
const OWN_TRIGGER_STRENGTHS: &[(&str, &str)] = &[
    ("same", "look.intensity.follows"), ("off", "menu.choice.off"), ("1", "1"), ("2", "2"), ("3", "3"), ("4", "4"), ("5", "5"), ("6", "6"), ("7", "7"),
    ("8", "8"), ("9", "9"), ("10", "10"), ("11", "11"), ("12", "12"), ("13", "13"), ("14", "14"), ("15", "15"), ("16", "16"), ("17", "17"), ("18", "18"),
    ("19", "19"), ("20", "20"),
];

/// How far the camera turns, of what the controller does.
const GYRO_AIMS: &[(&str, &str)] = &[
    ("100", "100%"), ("off", "menu.choice.off"), ("25", "25%"), ("50", "50%"), ("75", "75%"), ("125", "125%"), ("150", "150%"), ("200", "200%"), ("250", "250%"),
    ("300", "300%"),
];

/// The same for a PlayStation pad, where nobody had it before: off.
const SONY_GYRO_AIMS: &[(&str, &str)] = &[
    ("off", "menu.choice.off"), ("25", "25%"), ("50", "50%"), ("75", "75%"), ("100", "100%"), ("125", "125%"), ("150", "150%"), ("200", "200%"), ("250", "250%"),
    ("300", "300%"),
];

/// The light bar's colour while one of the two people is played.
const OWN_LIGHTBARS: &[(&str, &str)] = &[
    ("same", "look.lightbar.follows"),
    ("blue", "look.lightbar.blue"),
    ("red", "look.lightbar.red"),
    ("amber", "look.lightbar.amber"),
    ("magenta", "look.lightbar.magenta"),
    ("green", "look.lightbar.green"),
    ("purple", "look.lightbar.purple"),
    ("white", "look.lightbar.white"),
];

/// What a swipe on the touchpad can press.
const SWIPES: [(&str, &str); 17] = [
    ("off", "menu.choice.off"),
    ("up", "look.padbind.button.up"),
    ("down", "look.padbind.button.down"),
    ("left", "look.padbind.button.left"),
    ("right", "look.padbind.button.right"),
    ("cross", "look.padbind.button.a"),
    ("circle", "look.padbind.button.b"),
    ("square", "look.padbind.button.x"),
    ("triangle", "look.padbind.button.y"),
    ("l1", "look.padbind.button.lb"),
    ("r1", "look.padbind.button.rb"),
    ("l2", "look.padbind.button.lt"),
    ("r2", "look.padbind.button.rt"),
    ("l3", "look.padbind.button.ls"),
    ("r3", "look.padbind.button.rs"),
    ("options", "look.padbind.button.menu"),
    ("touchpad", "look.padbind.button.touchpad"),
];

/// [`SWIPES`], what this one presses by itself first.
const fn swipes(by_itself: &str) -> [(&'static str, &'static str); 17] {
    let mut out = SWIPES;
    let mut at = 0;
    while !same(SWIPES[at].0, by_itself) {
        at += 1;
    }
    out[0] = SWIPES[at];
    let mut i = 0;
    while i < at {
        out[i + 1] = SWIPES[i];
        i += 1;
    }
    out
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// A row's text (`what`: "label" or "about"). Some rows share one, and where Clancy's classic way has a row that means another thing here, there is a
/// text for here.
pub(super) fn words(row: &str, what: &str) -> &'static str {
    let of = match (row, what) {
        ("ds_aim_trigger" | "ds_shoot_trigger" | "ds_brake_trigger" | "ds_gas_trigger", "about") => "ds_own_trigger",
        ("ds_lightbar_first" | "ds_lightbar_second", "about") => "ds_lightbar_own",
        ("ds_swipe_up" | "ds_swipe_down" | "ds_swipe_left" | "ds_swipe_right", "about") => "ds_swipe",
        ("ds_swipe_up_hold" | "ds_swipe_down_hold" | "ds_swipe_left_hold" | "ds_swipe_right_hold", "about") => "ds_swipe_hold",
        _ => row,
    };
    let there = |end: &str| crate::panels::f1::base::core::i18n::lookup(&format!("look.start.{of}.{what}{end}"));
    there(".native").or_else(|| there("")).unwrap_or("?")
}

/// Rows that only Expert shows, or the page of the controls would be a long one for everybody.
pub(super) const FINE: &[&str] = &[
    "ds_aim_trigger", "ds_shoot_trigger", "ds_brake_trigger", "ds_gas_trigger", "ds_stiffness", "ds_lightbar_first", "ds_lightbar_second", "ds_phone",
    "ds_police_radio", "ds_touch_speed", "ds_touch_invert", "ds_swipe_up", "ds_swipe_down", "ds_swipe_left", "ds_swipe_right", "ds_swipe_up_hold",
    "ds_swipe_down_hold", "ds_swipe_left_hold", "ds_swipe_right_hold",
];

/// A part of the stats panel: shown (the default) or hidden.
const SHOWN_HIDDEN: &[(&str, &str)] = &[("1", "look.value.shown"), ("0", "look.value.hidden")];
/// Clancy's stages of a renderer switch (F1 > Advanced): 2 first, its default.
const STAGES: &[(&str, &str)] = &[("2", "2"), ("1", "1"), ("0", "look.advanced.stage_off")];

/// MAP KEY SPEED's values (`CLANCY_KEY_STICK_MENU`): the default (0.5) first.
pub const MAP_KEY_SPEEDS: &[(&str, &str)] = &[
    ("", "look.map_key_speed.default"),
    ("0.25", "0.25"),
    ("0.4", "0.4"),
    ("0.75", "0.75"),
    ("1", "look.map_key_speed.full"),
];

/// KEY PRESS STRENGTH's values for LT and RT (`gameinput::strength`, percent): every
/// whole percent, full (100, as before) first.
const KEY_STRENGTHS: &[(&str, &str)] = &[
    ("100", "100%"), ("99", "99%"), ("98", "98%"), ("97", "97%"), ("96", "96%"), ("95", "95%"), ("94", "94%"), ("93", "93%"), ("92", "92%"), ("91", "91%"),
    ("90", "90%"), ("89", "89%"), ("88", "88%"), ("87", "87%"), ("86", "86%"), ("85", "85%"), ("84", "84%"), ("83", "83%"), ("82", "82%"), ("81", "81%"),
    ("80", "80%"), ("79", "79%"), ("78", "78%"), ("77", "77%"), ("76", "76%"), ("75", "75%"), ("74", "74%"), ("73", "73%"), ("72", "72%"), ("71", "71%"),
    ("70", "70%"), ("69", "69%"), ("68", "68%"), ("67", "67%"), ("66", "66%"), ("65", "65%"), ("64", "64%"), ("63", "63%"), ("62", "62%"), ("61", "61%"),
    ("60", "60%"), ("59", "59%"), ("58", "58%"), ("57", "57%"), ("56", "56%"), ("55", "55%"), ("54", "54%"), ("53", "53%"), ("52", "52%"), ("51", "51%"),
    ("50", "50%"), ("49", "49%"), ("48", "48%"), ("47", "47%"), ("46", "46%"), ("45", "45%"), ("44", "44%"), ("43", "43%"), ("42", "42%"), ("41", "41%"),
    ("40", "40%"), ("39", "39%"), ("38", "38%"), ("37", "37%"), ("36", "36%"), ("35", "35%"), ("34", "34%"), ("33", "33%"), ("32", "32%"), ("31", "31%"),
    ("30", "30%"), ("29", "29%"), ("28", "28%"), ("27", "27%"), ("26", "26%"), ("25", "25%"), ("24", "24%"), ("23", "23%"), ("22", "22%"), ("21", "21%"),
    ("20", "20%"), ("19", "19%"), ("18", "18%"), ("17", "17%"), ("16", "16%"), ("15", "15%"), ("14", "14%"), ("13", "13%"), ("12", "12%"), ("11", "11%"),
    ("10", "10%"), ("9", "9%"), ("8", "8%"), ("7", "7%"), ("6", "6%"), ("5", "5%"), ("4", "4%"), ("3", "3%"), ("2", "2%"), ("1", "1%"),
];

/// VIBRATION's strengths (`gameinput::vibration`, percent): every whole percent,
/// full (100, as before) first, down to 0 (none).
const VIBRATION_STRENGTHS: &[(&str, &str)] = &[
    ("100", "100%"), ("99", "99%"), ("98", "98%"), ("97", "97%"), ("96", "96%"), ("95", "95%"), ("94", "94%"), ("93", "93%"), ("92", "92%"), ("91", "91%"),
    ("90", "90%"), ("89", "89%"), ("88", "88%"), ("87", "87%"), ("86", "86%"), ("85", "85%"), ("84", "84%"), ("83", "83%"), ("82", "82%"), ("81", "81%"),
    ("80", "80%"), ("79", "79%"), ("78", "78%"), ("77", "77%"), ("76", "76%"), ("75", "75%"), ("74", "74%"), ("73", "73%"), ("72", "72%"), ("71", "71%"),
    ("70", "70%"), ("69", "69%"), ("68", "68%"), ("67", "67%"), ("66", "66%"), ("65", "65%"), ("64", "64%"), ("63", "63%"), ("62", "62%"), ("61", "61%"),
    ("60", "60%"), ("59", "59%"), ("58", "58%"), ("57", "57%"), ("56", "56%"), ("55", "55%"), ("54", "54%"), ("53", "53%"), ("52", "52%"), ("51", "51%"),
    ("50", "50%"), ("49", "49%"), ("48", "48%"), ("47", "47%"), ("46", "46%"), ("45", "45%"), ("44", "44%"), ("43", "43%"), ("42", "42%"), ("41", "41%"),
    ("40", "40%"), ("39", "39%"), ("38", "38%"), ("37", "37%"), ("36", "36%"), ("35", "35%"), ("34", "34%"), ("33", "33%"), ("32", "32%"), ("31", "31%"),
    ("30", "30%"), ("29", "29%"), ("28", "28%"), ("27", "27%"), ("26", "26%"), ("25", "25%"), ("24", "24%"), ("23", "23%"), ("22", "22%"), ("21", "21%"),
    ("20", "20%"), ("19", "19%"), ("18", "18%"), ("17", "17%"), ("16", "16%"), ("15", "15%"), ("14", "14%"), ("13", "13%"), ("12", "12%"), ("11", "11%"),
    ("10", "10%"), ("9", "9%"), ("8", "8%"), ("7", "7%"), ("6", "6%"), ("5", "5%"), ("4", "4%"), ("3", "3%"), ("2", "2%"), ("1", "1%"),
    ("0", "0%"),
];

/// The added trigger feedback options use 10-percentage-point menu steps.
const VIBRATION_FEEDBACK_STEPS: &[(&str, &str)] = &[
    ("100", "100%"), ("90", "90%"), ("80", "80%"), ("70", "70%"), ("60", "60%"), ("50", "50%"), ("40", "40%"), ("30", "30%"), ("20", "20%"), ("10", "10%"), ("0", "0%"),
];

/// Preserve the exact saved percentage if it was set outside the menu.
pub(super) fn feedback_strength_value(o: &Start) -> Option<f32> {
    if o.values == VIBRATION_FEEDBACK_STEPS {
        clancy_native_input::vibration::strength_value(o.key)
    } else {
        None
    }
}

#[cfg(test)]
#[test]
fn trigger_feedback_menu_uses_ten_percent_steps() {
    for key in [
        "vibration_gunfire_strength", "vibration_gunfire_duration", "vibration_aim_strength", "vibration_vehicle_strength", "vibration_driving_strength",
    ] {
        let row = STARTS.iter().find(|o| o.key == key).unwrap();
        assert_eq!(row.values.len(), 11);
        for (i, (value, label)) in row.values.iter().enumerate() {
            let expected = 100 - i * 10;
            assert_eq!(value.parse::<usize>().unwrap(), expected);
            assert_eq!(*label, format!("{expected}%"));
        }
        assert_eq!(row.values[default_of(row)].0.parse::<f32>().unwrap(),
            clancy_native_input::vibration::strength_default(key).unwrap());
    }
    for key in ["vibration_strength", "trigger_vibration_strength"] {
        assert_eq!(STARTS.iter().find(|o| o.key == key).unwrap().values.len(), 101);
    }
}

/// The step keys' steps: 5 % (the default) first.
const STRENGTH_STEPS: &[(&str, &str)] = &[("5", "5%"), ("1", "1%"), ("2", "2%"), ("10", "10%"), ("20", "20%"), ("25", "25%")];

/// Clancy's PRESETS row (`super::picture`): CUSTOM, then from the most
/// frames to the best picture.
const PICTURE_PRESETS: &[(&str, &str)] = &[
    ("custom", "look.start.picture_preset.custom"),
    ("ultra", "look.start.picture_preset.ultra"),
    ("low", "look.start.picture_preset.low"),
    ("medium", "look.start.picture_preset.medium"),
    ("high", "look.start.picture_preset.high"),
    ("veryhigh", "look.start.picture_preset.veryhigh"),
    ("max", "look.start.picture_preset.max"),
];

/// Clancy's TEXTURE LOD BIAS values (`crate::panels::f1::base::gpu::mip_bias`): off (the
/// title's own), NVIDIA's advice for the upscaler, its softer form, or an
/// offset.
const MIP_BIASES: &[(&str, &str)] = &[
    ("", "menu.choice.off"),
    ("auto", "look.start.mip_bias.auto"),
    ("auto-soft", "look.start.mip_bias.auto_soft"),
    ("-3", "-3.00"),
    ("-2.75", "-2.75"),
    ("-2.5", "-2.50"),
    ("-2.25", "-2.25"),
    ("-2", "-2.00"),
    ("-1.75", "-1.75"),
    ("-1.5", "-1.50"),
    ("-1.25", "-1.25"),
    ("-1", "-1.00"),
    ("-0.75", "-0.75"),
    ("-0.5", "-0.50"),
    ("-0.25", "-0.25"),
    ("0", "0.00"),
    ("0.25", "+0.25"),
    ("0.5", "+0.50"),
    ("0.75", "+0.75"),
    ("1", "+1.00"),
];

/// Clancy's SCREEN EFFECTS rows: the effect shown (`1`) or left out (`0`,
/// as Clancy's play defaults have each); `clancy run` sets the effect's
/// `CLANCY_NO_...` switch from it.
const EFFECT: &[(&str, &str)] = &[("0", "menu.choice.off"), ("1", "menu.choice.on")];

/// Every start option, by its key in `LAYOUT` (`+key`).
pub(super) const STARTS: &[Start] = &[
    Start {
        key: "vehicle_auto_center",
        store: Store::Controls,
        values: &[("1", "menu.choice.on"), ("auto", "menu.choice.auto"), ("0", "menu.choice.off")],
        first: Some("CLANCY_VEHICLE_AUTO_CENTER"),
    },
    Start {
        key: "gas_rise",
        store: Store::Controls,
        values: &[("0", "menu.choice.off"), ("250", "0.25 s"), ("500", "0.5 s"), ("750", "0.75 s"), ("1000", "1 s"), ("1500", "1.5 s"), ("2000", "2 s")],
        first: None,
    },
    Start {
        key: "sensitivity",
        store: Store::Controls,
        values: &[("1", "1"), ("0.25", "0.25"), ("0.5", "0.5"), ("0.75", "0.75"), ("1.25", "1.25"), ("1.5", "1.5"), ("2", "2"), ("3", "3")],
        first: Some("CLANCY_MOUSE_SENS"),
    },
    Start { key: "invert_y", store: Store::Controls, values: OFF_ON, first: Some("CLANCY_MOUSE_INVERT_Y") },
    // KEY PRESS STRENGTH (live, kept in `controls.ini`): how hard keys press LT and RT.
    Start { key: "lt_strength", store: Store::Controls, values: KEY_STRENGTHS, first: None },
    Start { key: "rt_strength", store: Store::Controls, values: KEY_STRENGTHS, first: None },
    Start { key: "strength_step", store: Store::Controls, values: STRENGTH_STEPS, first: None },
    // VIBRATION (live, kept in `controls.ini`): the motors' strengths and the
    // switches of what makes the pads vibrate (`gameinput::vibration`).
    Start { key: "vibration_strength", store: Store::Controls, values: VIBRATION_STRENGTHS, first: None },
    Start { key: "trigger_vibration_strength", store: Store::Controls, values: VIBRATION_STRENGTHS, first: None },
    Start { key: "vibration_gunfire_strength", store: Store::Controls, values: VIBRATION_FEEDBACK_STEPS, first: None },
    Start { key: "vibration_gunfire_duration", store: Store::Controls, values: VIBRATION_FEEDBACK_STEPS, first: None },
    Start { key: "vibration_aim_strength", store: Store::Controls, values: VIBRATION_FEEDBACK_STEPS, first: None },
    Start { key: "vibration_vehicle_strength", store: Store::Controls, values: VIBRATION_FEEDBACK_STEPS, first: None },
    Start { key: "vibration_driving_strength", store: Store::Controls, values: VIBRATION_FEEDBACK_STEPS, first: None },
    Start { key: "vibration_game", store: Store::Controls, values: ON_OFF, first: None },
    Start { key: "vibration_braking", store: Store::Controls, values: ON_OFF, first: None },
    Start { key: "vibration_traction", store: Store::Controls, values: ON_OFF, first: None },
    Start { key: "vibration_shifts", store: Store::Controls, values: ON_OFF, first: None },
    Start { key: "vibration_damage", store: Store::Controls, values: ON_OFF, first: None },
    Start { key: "vibration_crashes", store: Store::Controls, values: ON_OFF, first: None },
    Start { key: "vibration_landings", store: Store::Controls, values: ON_OFF, first: None },
    Start { key: "vibration_gunfire", store: Store::Controls, values: OFF_ON, first: None },
    Start { key: "wheel_invert", store: Store::Controls, values: OFF_ON, first: Some("CLANCY_WHEEL_SCROLL_INVERT") },
    // No stick acceleration for mouse (live): `crate::mousehook::linearlook`.
    Start { key: "mouse_linear_look", store: Store::Controls, values: ON_OFF, first: Some("CLANCY_MOUSE_LINEAR_LOOK") },
    Start {
        key: "lmb_melee",
        store: Store::Controls,
        values: &[("0", "menu.choice.off"), ("b", "B"), ("x", "X"), ("1", "X + RT")],
        first: Some("CLANCY_LMB_MELEE"),
    },
    Start {
        key: "controls",
        store: Store::Menu,
        values: &[
            ("auto", "menu.choice.auto"),
            ("mnk", "look.controls.mnk"),
            ("pad", "look.controls.pad"),
            // Clancy's DUALSENSE (NATIVE): pads only, PlayStation pads read
            // beside XInput's and their prompts (`clancy run`).
            ("dualsense", "look.controls.dualsense"),
        ],
        first: Some("CLANCY_CONTROLS"),
    },
    Start {
        key: "prompts",
        store: Store::Menu,
        values: &[
            ("auto", "menu.choice.auto"),
            ("nomouse", "look.prompts.no_mouse"),
            ("xbox", "Xbox"),
            ("playstation", "PlayStation"),
            ("nintendo", "Nintendo"),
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
    Start { key: "ds_link", store: Store::Menu, values: &[("auto", "menu.choice.auto"), ("bluetooth", "Bluetooth"), ("usb", "USB")], first: Some("CLANCY_DS_LINK") },
    Start { key: "ds_trigger_strength", store: Store::Menu, values: TRIGGER_STRENGTHS, first: Some("CLANCY_DS_TRIGGER_STRENGTH") },
    Start { key: "ds_aim_trigger", store: Store::Menu, values: OWN_TRIGGER_STRENGTHS, first: None },
    Start { key: "ds_shoot_trigger", store: Store::Menu, values: OWN_TRIGGER_STRENGTHS, first: None },
    Start { key: "ds_brake_trigger", store: Store::Menu, values: OWN_TRIGGER_STRENGTHS, first: None },
    Start { key: "ds_gas_trigger", store: Store::Menu, values: OWN_TRIGGER_STRENGTHS, first: None },
    Start { key: "ds_stiffness", store: Store::Menu, values: &[("off", "menu.choice.off"), ("1", "1"), ("2", "2"), ("3", "3"), ("4", "4"), ("5", "5"), ("6", "6"), ("7", "7"), ("8", "8"), ("9", "9"), ("10", "10")], first: None },
    Start { key: "ds_speed_limiter", store: Store::Menu, values: OFF_ON, first: None },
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
            ("green", "look.lightbar.green"),
            ("purple", "look.lightbar.purple"),
            ("white", "look.lightbar.white"),
        ],
        first: Some("CLANCY_DS_LIGHTBAR"),
    },
    Start { key: "ds_lightbar_first", store: Store::Menu, values: OWN_LIGHTBARS, first: None },
    Start { key: "ds_lightbar_second", store: Store::Menu, values: OWN_LIGHTBARS, first: None },
    Start { key: "ds_police_lights", store: Store::Menu, values: ON_OFF, first: None },
    Start { key: "ds_wanted_stars", store: Store::Menu, values: OFF_ON, first: None },
    Start {
        key: "ds_haptics",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("1", "menu.choice.on"), ("0", "menu.choice.off")],
        first: Some("CLANCY_DS_HAPTICS"),
    },
    Start {
        key: "ds_haptics_boost",
        store: Store::Menu,
        values: &[
            ("off", "menu.choice.off"),
            ("low", "menu.choice.low"),
            ("medium", "menu.choice.medium"),
            ("high", "menu.choice.high"),
            ("max", "look.intensity.max"),
        ],
        first: None,
    },
    Start {
        key: "ds_speaker",
        store: Store::Menu,
        values: &[("pad", "look.speaker.pad"), ("both", "look.speaker.both"), ("0", "look.speaker.main")],
        first: Some("CLANCY_DS_SPEAKER"),
    },
    Start {
        key: "ds_speaker_volume",
        store: Store::Menu,
        values: &[
            ("100", "100%"),
            ("90", "90%"),
            ("80", "80%"),
            ("70", "70%"),
            ("60", "60%"),
            ("50", "50%"),
            ("40", "40%"),
            ("30", "30%"),
            ("20", "20%"),
            ("10", "10%"),
        ],
        first: Some("CLANCY_DS_SPEAKER_VOLUME"),
    },
    Start { key: "ds_phone", store: Store::Menu, values: ON_OFF, first: None },
    Start { key: "ds_police_radio", store: Store::Menu, values: ON_OFF, first: None },
    Start { key: "ds_mute_button", store: Store::Menu, values: OFF_ON, first: None },
    Start { key: "ds_touchpad", store: Store::Menu, values: &[("1", "look.touchpad.both"), ("map", "look.touchpad.map"), ("swipes", "look.touchpad.swipes"), ("0", "menu.choice.off")], first: Some("CLANCY_DS_TOUCHPAD") },
    Start { key: "ds_touch_speed", store: Store::Menu, values: &[("5", "5"), ("1", "1"), ("2", "2"), ("3", "3"), ("4", "4"), ("6", "6"), ("7", "7"), ("8", "8"), ("9", "9"), ("10", "10")], first: None },
    Start { key: "ds_touch_invert", store: Store::Menu, values: OFF_ON, first: None },
    Start { key: "ds_swipe_up", store: Store::Menu, values: &swipes("up"), first: None },
    Start { key: "ds_swipe_down", store: Store::Menu, values: &swipes("down"), first: None },
    Start { key: "ds_swipe_left", store: Store::Menu, values: &swipes("left"), first: None },
    Start { key: "ds_swipe_right", store: Store::Menu, values: &swipes("right"), first: None },
    Start { key: "ds_swipe_up_hold", store: Store::Menu, values: &swipes("off"), first: None },
    Start { key: "ds_swipe_down_hold", store: Store::Menu, values: &swipes("off"), first: None },
    Start { key: "ds_swipe_left_hold", store: Store::Menu, values: &swipes("off"), first: None },
    Start { key: "ds_swipe_right_hold", store: Store::Menu, values: &swipes("off"), first: None },
    Start { key: "sc_haptics", store: Store::Menu, values: ON_OFF, first: None },
    Start { key: "sc_gyro", store: Store::Menu, values: GYRO_AIMS, first: None },
    Start { key: "ds_gyro", store: Store::Menu, values: SONY_GYRO_AIMS, first: None },
    Start { key: "mfg_unlocker", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_MFG_UNLOCKER") },
    // Automatic (nothing kept): `crate::panels::f1::base::gpu::slfg` picks, Streamline on Windows when its files
    // are complete, else Clancy's own path. Clancy's path is kept as `clancy`, not as the
    // variable's `ngx`: older builds showed and exported `ngx` as the row's default while the
    // automatic pick ran (`super::share`).
    Start {
        key: "fg_backend",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("clancy", "look.fg_backend.clancy"), ("streamline", "Streamline")],
        first: Some("CLANCY_FG_BACKEND"),
    },
    Start {
        key: "perf_overlay",
        store: Store::Menu,
        values: &[("0", "menu.choice.off"), ("mini", "look.perf.small"), ("1", "look.perf.medium")],
        first: Some("CLANCY_PERF_OVERLAY"),
    },
    Start { key: "advisor", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_NO_ADVISOR") },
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
            ("top-center", "look.corner.top_center"),
            ("top-right", "look.corner.top_right"),
            ("bottom-left", "look.corner.bottom_left"),
            ("bottom-center", "look.corner.bottom_center"),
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
        values: &[("windowed", "look.display.windowed"), ("borderless", "look.display.borderless")],
        first: Some("CLANCY_DISPLAY_MODE"),
    },
    Start { key: "stretch", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_STRETCH") },
    // F1 > Display and info > Output: the black bars beside the pause menu and map on a wide
    // output (`crate::panels::f1::base::gpu::planes`), at once.
    Start { key: "pause_bars", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_PAUSE_BARS") },
    // The title's own bars above and below cutscenes (`crate::mousehook::cutscene_bars_tick`).
    Start { key: "cutscene_bars", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_CUTSCENE_BARS") },
    // Clancy F1 rows whose code the base already has.
    Start {
        key: "dlss_preset",
        store: Store::Menu,
        values: &[("default", "look.dlss_preset.default"), ("k", "K"), ("j", "J"), ("m", "M"), ("l", "L")],
        first: Some("CLANCY_DLSS_PRESET"),
    },
    Start { key: "hdr", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_HDR") },
    // F1 > Display and info > Output: HDR's paper white (menus and HUD) and peak brightness,
    // `CLANCY_HDR_PAPER_WHITE` / `CLANCY_HDR_MAX_NITS` (`crate::render::hdr`): the first at once, the second from the next start.
    Start {
        key: "hdr_paper_white",
        store: Store::Menu,
        values: &[("150", "look.nits.150"), ("80", "look.nits.80"), ("100", "look.nits.100"), ("200", "look.nits.200"), ("250", "look.nits.250"), ("300", "look.nits.300"), ("400", "look.nits.400"), ("500", "look.nits.500")],
        first: Some("CLANCY_HDR_PAPER_WHITE"),
    },
    Start {
        key: "hdr_max_nits",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("400", "look.nits.400"), ("600", "look.nits.600"), ("800", "look.nits.800"), ("1000", "look.nits.1000"), ("1500", "look.nits.1500"), ("2000", "look.nits.2000"), ("4000", "look.nits.4000")],
        first: Some("CLANCY_HDR_MAX_NITS"),
    },
    // ReBAR: card memory the CPU writes straight into (`GPU_UPLOAD` heaps or
    // NVAPI CPU-visible memory). On by default (owner 2026-12-16).
    Start { key: "rebar", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_GPU_UPLOAD") },
    // Reverse ReBAR: past a line under the budget, memory goes to the PC's (`crate::panels::f1::base::gpu::rrb`). Off by
    // default; for cards well under 8 GB, holding the card under its budget (owner 2026-12-21).
    Start { key: "rrb", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_RRB") },
    Start {
        key: "skip_intro",
        store: Store::Menu,
        values: &[("0", "menu.choice.off"), ("1", "look.skip_intro.once"), ("all", "look.skip_intro.all")],
        first: Some("CLANCY_SKIP_BINK"),
    },
    Start {
        key: "dark_title",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("1", "menu.choice.on"), ("0", "menu.choice.off")],
        first: Some("CLANCY_DARK_TITLE"),
    },
    Start { key: "map_drag_invert", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_MAP_DRAG_INVERT") },
    Start {
        key: "dualsense",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("1", "menu.choice.on"), ("0", "menu.choice.off")],
        first: Some("CLANCY_DUALSENSE"),
    },
    Start {
        key: "stream_budget",
        store: Store::Menu,
        values: &[
            ("", "menu.value.default"),
            ("2000", "2000 MB"),
            ("2200", "2200 MB"),
            ("2500", "2500 MB"),
            ("3000", "3000 MB"),
            ("4000", "4000 MB"),
            ("5000", "5000 MB"),
            ("6000", "6000 MB"),
        ],
        first: Some("--stream-budget"),
    },
    Start {
        key: "card_budget",
        store: Store::Menu,
        values: &[
            ("", "menu.value.default"),
            ("4096", "4096 MB"),
            ("6144", "6144 MB"),
            ("8192", "8192 MB"),
            ("10240", "10240 MB"),
            ("12288", "12288 MB"),
            ("16384", "16384 MB"),
            ("20480", "20480 MB"),
        ],
        first: Some("--card-budget"),
    },
    // Clancy's F1 > Memory rows (CARRY.md row 2 and the Memory tab). Each
    // keeps Clancy's variable and default; `apps/clancy` `run::menu_choices`
    // hands a kept value on. Rows in [`NOT_IN_BUILD`] are shown dimmed.
    Start { key: "wc_no_back", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_WC_NO_BACK") },
    Start {
        key: "inplace_view",
        store: Store::Menu,
        values: &[("0", "look.inplace_view.off"), ("1", "look.inplace_view.part"), ("2", "look.inplace_view.buffers")],
        first: Some("CLANCY_INPLACE_VIEW"),
    },
    Start { key: "soft_views", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_SOFT_VIEWS") },
    Start { key: "texture_no_wait", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_TEXTURE_NO_WAIT") },
    Start {
        key: "texture_pass_budget",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("8", "8 ms"), ("16", "16 ms")],
        first: Some("CLANCY_TEXSPK_PASS_MS"),
    },
    Start {
        key: "host_cache",
        store: Store::Menu,
        values: &[
            ("auto", "menu.choice.auto"),
            ("0", "menu.choice.off"),
            ("256", "256 MB"),
            ("512", "512 MB"),
            ("1024", "1 GB"),
            ("2048", "2 GB"),
            ("3072", "3 GB"),
            ("4096", "4 GB"),
            ("6144", "6 GB"),
            ("8192", "8 GB"),
            ("12288", "12 GB"),
            ("16384", "16 GB"),
        ],
        first: None,
    },
    Start {
        key: "ram_trim",
        store: Store::Menu,
        values: &[
            ("driver-cache", "look.ram_trim.driver_cache"),
            ("soft", "look.ram_trim.soft"),
            ("whole", "look.ram_trim.whole"),
            ("off", "menu.choice.off"),
        ],
        first: Some("CLANCY_RAM_TRIM"),
    },
    Start { key: "pipeline_release", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_PIPELINE_RELEASE") },
    // One of two chiplets for the game (`crate::system::cores`).
    Start { key: "cores", store: Store::Menu, values: &[("free", "menu.choice.off"), ("ccd", "menu.choice.on")], first: Some("CLANCY_CORES") },
    Start { key: "audio_heap_lock", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_AUDIO_HEAP_LOCK") },
    // Clancy's PRECOMPILE WORKERS (Tools): the workers of the next shader preload
    // (`clancy preload`, `CLANCY_PRELOAD_JOBS`); auto is each step's own default.
    Start { key: "preload_workers", store: Store::Menu, values: PRELOAD_WORKERS, first: Some("CLANCY_PRELOAD_JOBS") },
    // Clancy's F1 Lighting rows and its ray tracing rows (`super::lighting`).
    Start { key: "light_estimate", store: Store::Menu, values: super::lighting::LIGHT_ESTIMATE, first: Some("CLANCY_AMBIENT") },
    Start { key: "shadow_lift", store: Store::Menu, values: super::lighting::SHADOW_LIFT, first: Some("CLANCY_SHADOW_LIFT") },
    Start { key: "neutral_probe", store: Store::Menu, values: super::lighting::NEUTRAL_PROBE, first: Some("CLANCY_PROBE_NEUTRAL") },
    Start { key: "reflection_estimate", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_AMBIENT_SPECULAR") },
    Start { key: "fog_cap", store: Store::Menu, values: super::lighting::FOG_CAP, first: Some("CLANCY_AMBIENT_AIR") },
    Start { key: "water_light", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_WATER_LIGHT") },
    Start { key: "leave_out", store: Store::Menu, values: super::lighting::LEAVE_OUT, first: Some("CLANCY_LEAVE_OUT") },
    Start { key: "distant_rt_shadows", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_DISTANT_RT_SHADOWS") },
    Start { key: "repainted_textures", store: Store::Menu, values: super::lighting::REPAINTED, first: None },
    Start { key: "chroma_scrub", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_AMBIENT_CHROMA_SCRUB") },
    Start { key: "mirror_light", store: Store::Menu, values: super::lighting::MIRROR_LIGHT, first: Some("CLANCY_MIRROR_AMBIENT") },
    Start { key: "ray_tracing", store: Store::Menu, values: super::lighting::RAY_TRACING, first: Some("CLANCY_MENU_RT") },
    Start { key: "hw_rt_host", store: Store::Menu, values: super::lighting::HW_RT_HOST, first: None },
    Start { key: "hw_rt_positions", store: Store::Menu, values: super::lighting::HW_RT_POSITIONS, first: None },
    Start { key: "hw_rt_compact", store: Store::Menu, values: super::lighting::HW_RT_COMPACT, first: None },
    // Clancy's F1 > Frame generation and Display and info rows the base had not
    // (`clancy run` sets their variables: `apps/clancy/src/display_rows.rs`).
    Start { key: "fsr4_int8", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_FSR4_INT8") },
    Start { key: "movie_gate", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_MOVIE_GATE") },
    // The words over the picture when the view changes (`crate::settings::change_first_person`).
    Start { key: "view_notice", store: Store::Menu, values: SHOWN_HIDDEN, first: None },
    Start { key: "view_key", store: Store::Menu, values: ON_OFF, first: None },
    // The small window while the picture waits for shaders (`crate::panels::building`).
    // The game is silent while another window is in front (`clancy_native_sound::quiet_behind`).
    Start { key: "quiet_behind", store: Store::Menu, values: OFF_ON, first: None },
    // Fewer frames while another window is in front (`crate::render::behind`).
    Start { key: "fps_behind", store: Store::Menu, values: &[("0", "menu.choice.off"), ("60", "60 FPS"), ("30", "30 FPS")], first: None },
    Start { key: "building_notice", store: Store::Menu, values: SHOWN_HIDDEN, first: None },
    // What holds the game back (`crate::panels::warns`).
    Start { key: "perf_warnings", store: Store::Menu, values: SHOWN_HIDDEN, first: None },
    Start { key: "cutscene_gate", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_CUTSCENE_GATE") },
    Start { key: "force_mfg_rtx40", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_FORCE_MFG_RTX40") },
    Start { key: "what_limits_fps", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_ADVISOR") },
    Start { key: "fps_line", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_FPS_LINE") },
    // Clancy's Stats rows: what the panel (F3) shows, at once (`CLANCY_PANEL_*`).
    Start { key: "stats_fps", store: Store::Menu, values: SHOWN_HIDDEN, first: Some("CLANCY_PANEL_FPS") },
    Start { key: "stats_picture", store: Store::Menu, values: SHOWN_HIDDEN, first: Some("CLANCY_PANEL_PICTURE") },
    Start { key: "stats_gpu", store: Store::Menu, values: SHOWN_HIDDEN, first: Some("CLANCY_PANEL_GPU") },
    Start { key: "stats_memory", store: Store::Menu, values: SHOWN_HIDDEN, first: Some("CLANCY_PANEL_MEMORY") },
    Start { key: "stats_cpu", store: Store::Menu, values: SHOWN_HIDDEN, first: Some("CLANCY_PANEL_CPU") },
    Start { key: "stats_specs", store: Store::Menu, values: SHOWN_HIDDEN, first: Some("CLANCY_PANEL_SPECS") },
    Start { key: "stats_graphs", store: Store::Menu, values: SHOWN_HIDDEN, first: Some("CLANCY_PANEL_GRAPHS") },
    Start { key: "tearing", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_TEARING") },
    Start {
        key: "pace",
        store: Store::Menu,
        values: &[("0", "menu.choice.off"), ("auto", "menu.choice.auto"), ("even", "look.pace.even"), ("1", "look.pace.1"), ("2", "look.pace.2"), ("4", "look.pace.4")],
        first: Some("CLANCY_PACE"),
    },
    Start { key: "keep_awake", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_KEEP_AWAKE") },
    // F1 > Display and info > Power: the render and recording threads held at highest
    // priority (`crate::panels::f1::base::modules::recordside`); off by default (it can starve the sound threads).
    Start { key: "record_side", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_RECORD_SIDE") },
    // F1 > Display and info > Achievements: off, none are kept or shown and the
    // pause menu has no Achievements entry (`crate::panels::f1::base::achievements::enabled`), from the next start.
    Start { key: "achievements", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_ACHIEVEMENTS") },
    Start { key: "pause_entries", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_PAUSE_ENTRIES") },
    // F1 > Display and info > Screenshots: where the screenshot key saves
    // (`crate::panels::f1::base::modules::display`, read at each shot).
    Start {
        key: "screenshot_folder",
        store: Store::Menu,
        values: &[("clancy", "look.shot_folder.clancy"), ("pictures", "look.shot_folder.pictures"), ("captures", "look.shot_folder.captures")],
        first: Some("CLANCY_SCREENSHOT_DIR"),
    },
    Start {
        key: "pause_idle",
        store: Store::Menu,
        values: &[("0", "menu.choice.off"), ("60", "look.pause_idle.60"), ("300", "look.pause_idle.300")],
        first: Some("CLANCY_PAUSE_IDLE_SECS"),
    },
    Start { key: "skip_start", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_SKIP_START") },
    Start {
        key: "dsp_gain",
        store: Store::Menu,
        values: &[("1", "look.dsp_gain.default"), ("1.5", "1.5"), ("2", "2"), ("3", "3"), ("4", "4")],
        first: Some("CLANCY_DSP_GAIN"),
    },
    // Clancy's Controls rows (its F1 menu): MOUSE CAPTURE, DIRECT MOUSE AIM,
    // MAP KEY SPEED (live), ENGLISH KEYBOARD, OTHER CONTROLLERS and STADIA
    // CONTROLLER. `clancy run` hands each to the next start as its variable.
    Start { key: "mouse_capture", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_MOUSE_CAPTURE") },
    Start { key: "menu_mouse", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_MENU_MOUSE") },
    // The edge the menu lies along.
    Start { key: "menu_layout", store: Store::Menu, values: &[("right", "look.menu_layout.right"), ("left", "look.menu_layout.left")], first: Some("CLANCY_MENU_LAYOUT") },
    Start { key: "bindings_only", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_BINDINGS_ONLY") },
    Start { key: "wheel_hold", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_WHEEL_HOLD") },
    Start { key: "wheel_sensitivity", store: Store::Menu,
        values: &[("0.008", "0.008"), ("0.004", "0.004"), ("0.012", "0.012"), ("0.016", "0.016"), ("0.024", "0.024")],
        first: Some("CLANCY_WHEEL_SENS") },
    Start { key: "map_drag_sensitivity", store: Store::Menu,
        values: &[("2.5", "2.5"), ("0.5", "0.5"), ("1", "1"), ("5", "5"), ("10", "10")],
        first: Some("CLANCY_MAP_DRAG_SENS") },
    Start { key: "native_mouse", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_NATIVE_MOUSE") },
    Start { key: "map_key_speed", store: Store::Menu, values: MAP_KEY_SPEEDS, first: Some("CLANCY_KEY_STICK_MENU") },
    Start { key: "english_keyboard", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_IME_ENGLISH") },
    Start { key: "game_keyboard", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_GAME_KEYBOARD") },
    Start { key: "generic_pads", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_GENERIC_PADS") },
    Start { key: "hid_pads", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_HID_PADS") },
    // Clancy's Picture rows (`super::picture`).
    Start { key: "picture_preset", store: Store::Menu, values: PICTURE_PRESETS, first: None },
    Start {
        key: "aspect_ratio",
        store: Store::Menu,
        values: &[
            ("16:9", "16:9"),
            ("16:10", "16:10 (2304 × 1440)"),
            ("21:9", "21:9 (3440 × 1440)"),
            ("32:9", "32:9 (5120 × 1440)"),
            ("3:2", "3:2 (2160 × 1440)"),
            ("4:3", "4:3 (1920 × 1440)"),
        ],
        first: Some("CLANCY_ASPECT"),
    },
    Start {
        key: "ultrawide",
        store: Store::Menu,
        values: &[("auto", "menu.choice.auto"), ("enabled", "look.value.uw_enabled"), ("disabled", "look.value.uw_disabled")],
        first: None,
    },
    Start {
        key: "ultrawide_scale",
        store: Store::Menu,
        values: &[("100", "100%"), ("80", "80%"), ("120", "120%")],
        first: None,
    },
    // Supersampling (`crate::panels::f1::base::core::supersample`): the title's output at the Resolution times the
    // factor, filtered down to the window at the present.
    Start {
        key: "supersampling",
        store: Store::Menu,
        values: &[("0", "menu.choice.off"), ("1.25", "1.25x"), ("1.5", "1.5x"), ("2", "2x")],
        first: Some("CLANCY_SUPERSAMPLING"),
    },
    Start {
        key: "adapter",
        store: Store::Menu,
        values: &[
            ("", "menu.choice.auto"),
            ("#1", "look.start.adapter.card1"),
            ("#2", "look.start.adapter.card2"),
            ("#3", "look.start.adapter.card3"),
            ("#4", "look.start.adapter.card4"),
        ],
        first: Some("CLANCY_ADAPTER"),
    },
    // Which screen the window opens on (`crate::system::screens`).
    Start {
        key: "monitor",
        store: Store::Menu,
        values: &[
            ("", "menu.choice.auto"),
            ("#1", "look.start.monitor.one"),
            ("#2", "look.start.monitor.one"),
            ("#3", "look.start.monitor.one"),
            ("#4", "look.start.monitor.one"),
        ],
        first: None,
    },
    Start {
        key: "sharpener",
        store: Store::Menu,
        values: &[("nis", "NIS"), ("cas", "CAS"), ("rcas", "RCAS")],
        first: Some("CLANCY_SHARPENER"),
    },
    Start { key: "mip_bias", store: Store::Menu, values: MIP_BIASES, first: Some("CLANCY_MIP_BIAS") },
    Start {
        key: "aniso",
        store: Store::Menu,
        // (The first is what this renderer does by itself.)
        values: &[("0", "menu.choice.off"), ("2", "2x"), ("4", "4x"), ("8", "8x"), ("16", "16x")],
        first: Some("CLANCY_ANISO"),
    },
    // Clancy's Screen effects rows (`clancy_native_loader::title_patch`, `clancy_native_loader::weather`,
    // `clancy_native_shader::emit` postfx).
    Start { key: "vignette", store: Store::Menu, values: EFFECT, first: Some("CLANCY_NO_VIGNETTE") },
    Start { key: "aim_vignette", store: Store::Menu, values: EFFECT, first: Some("CLANCY_NO_AIM_VIGNETTE") },
    Start {
        key: "darkening_strength",
        store: Store::Menu,
        values: &[("custom", "look.start.darkening_strength.custom"), ("0", "0%"), ("25", "25%"), ("50", "50%"), ("75", "75%"), ("100", "100%")],
        first: Some("CLANCY_DARKENING_STRENGTH"),
    },
    Start { key: "screen_gradient", store: Store::Menu, values: EFFECT, first: Some("CLANCY_NO_SCREEN_GRADIENT") },
    Start { key: "screen_overlay", store: Store::Menu, values: EFFECT, first: Some("CLANCY_NO_SCREEN_OVERLAY") },
    Start { key: "lens_flares", store: Store::Menu, values: EFFECT, first: Some("CLANCY_NO_LENS_FLARE") },
    Start { key: "film_grain", store: Store::Menu, values: EFFECT, first: Some("CLANCY_NO_FILM_GRAIN") },
    Start { key: "depth_of_field", store: Store::Menu, values: EFFECT, first: Some("CLANCY_NO_DOF") },
    // Shown by default, unlike the rows above: off (`CLANCY_NO_HEAT_HAZE=1`) leaves out the
    // shimmer alone, where the Lighting tab's `leave_out` also skips the heap defrag.
    Start { key: "heat_haze", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_NO_HEAT_HAZE") },
    // The pattern in fog and smoke evened out (`crate::render::smooth`): off by default, at once.
    Start { key: "fog_filter", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_FOG_FILTER") },
    // DLSS Ray Reconstruction (`CLANCY_RR=1`): off by default, at the next start.
    Start { key: "ray_reconstruction", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_RR") },
    // Its model (`CLANCY_RR_PRESET`): NGX's own pick by default, shown as F (what it picks on a
    // current driver; E on one older than 580), or the transformer presets D and E.
    Start {
        key: "rr_preset",
        store: Store::Menu,
        values: &[("", "Auto (F)"), ("d", "D"), ("e", "E")],
        first: Some("CLANCY_RR_PRESET"),
    },
    // Its raw reflections (`CLANCY_RR_RAW`): off by default, at the next start.
    Start { key: "rr_raw", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_RR_RAW") },
    // What water mirrors gathered from its rays (`crate::render::smooth`): off by default, at once.
    Start { key: "water_filter", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_WATER_FILTER") },
    Start {
        key: "weather",
        store: Store::Menu,
        values: &[("game", "look.start.weather.game"), ("rain", "look.start.weather.rain"), ("classic", "look.start.weather.varied")],
        first: Some("CLANCY_WEATHER"),
    },
    // Clancy's F1 > Advanced (for tests), in its order; `super::advanced` says
    // which work in this build and which wait for their feature (dimmed).
    // The add-ons the player owns on their console (`xstore`): off by default.
    Start { key: "dlc_owned", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_DLC_OWNED") },
    Start { key: "early_depth", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_EARLY_DEPTH") },
    Start { key: "relay", store: Store::Menu, values: STAGES, first: Some("CLANCY_RELAY") },
    Start { key: "card_steps", store: Store::Menu, values: STAGES, first: Some("CLANCY_CARD_STEPS") },
    Start { key: "placed_fills", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_PLACED_FILLS") },
    Start { key: "narrow_barriers", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_NARROW_BARRIERS") },
    Start { key: "indirect_batch", store: Store::Menu, values: STAGES, first: Some("CLANCY_INDIRECT_BATCH") },
    // The base's card copies start at 1 MiB: its default stays (Clancy's launcher sets 64).
    Start { key: "card_buffers_min_kb", store: Store::Menu, values: &[("1024", "1024"), ("64", "64")], first: Some("CLANCY_CARD_BUFFERS_MIN_KB") },
    Start {
        key: "port_constants",
        store: Store::Menu,
        values: &[("", "menu.choice.auto"), ("0", "menu.choice.off"), ("1", "menu.choice.on")],
        first: Some("CLANCY_PORT_CONSTANTS"),
    },
    Start { key: "thin", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_THIN") },
    Start { key: "join_parts", store: Store::Menu, values: &[("8", "8"), ("1", "look.advanced.join_parts_off")], first: Some("CLANCY_JOIN_PARTS") },
    Start { key: "async_submit", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_ASYNC_SUBMIT") },
    // The base's added recording threads: by default half of the processor's, 6 to 8.
    Start {
        key: "recording_threads",
        store: Store::Menu,
        values: &[("", "menu.choice.auto"), ("title", "look.advanced.threads_title"), ("6", "6"), ("7", "7"), ("8", "8")],
        first: Some("CLANCY_RECORDING_THREADS"),
    },
    // The longest of the recording jobs on several threads; as the title has it unless asked for.
    Start {
        key: "lighting_parts",
        store: Store::Menu,
        values: &[("", "menu.choice.off"), ("2", "2"), ("3", "3"), ("4", "4")],
        first: Some("CLANCY_LIGHTING_PARTS"),
    },
    Start { key: "bake_flush_narrow", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_BAKE_FLUSH_NARROW") },
    Start { key: "rain_range", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_RAIN_RANGE") },
    Start { key: "record_guard", store: Store::Menu, values: ON_OFF, first: Some("CLANCY_RECORD_GUARD") },
    Start { key: "skip_title_asserts", store: Store::Menu, values: OFF_ON, first: Some("CLANCY_SKIP_TITLE_ASSERTS") },
];

/// Clancy's rows whose feature this build does not have yet: shown dimmed,
/// not changed, with the note (a message key) that says why. PARITY.md
/// lists them.
pub(super) const NOT_IN_BUILD: &[(&str, &str)] = &[
    ("inplace_view", "look.start.inplace_view.missing"),
    ("soft_views", "look.start.soft_views.missing"),
    ("texture_pass_budget", "look.start.texture_pass_budget.missing"),
];

/// The note of a row [`NOT_IN_BUILD`] holds.
pub(super) fn not_in_build(key: &str) -> Option<&'static str> {
    NOT_IN_BUILD.iter().find(|(k, _)| *k == key).map(|(_, note)| *note)
}

pub(super) fn start(key: &str) -> Option<usize> {
    STARTS.iter().position(|s| s.key == key)
}

/// A value's name as shown.
pub(super) fn name(text: &'static str) -> &'static str {
    crate::panels::f1::base::core::i18n::lookup(text).unwrap_or(text)
}

/// A row of the menu's own file as `clancy run`'s tests see it.
pub struct StartRow {
    pub key: &'static str,
    /// The values the menu can keep: every one but the row's default.
    pub kept: Vec<&'static str>,
    pub default: &'static str,
}

/// The rows of the menu's own file that set a variable at the start and can be changed in
/// this build: `clancy run` must hand on every value of `kept`, or the row shows a choice
/// the run does not make (its tests go through them).
pub fn start_rows() -> Vec<StartRow> {
    STARTS
        .iter()
        .enumerate()
        .filter(|(i, o)| {
            o.store == Store::Menu
                && o.first.is_some()
                && !super::advanced::waiting(*i)
                && not_in_build(o.key).is_none()
                && !super::lighting::locked(o.key)
        })
        .map(|(_, o)| {
            let default = o.values[default_of(o)].0;
            StartRow { key: o.key, kept: o.values.iter().map(|(v, _)| *v).filter(|v| *v != default).collect(), default }
        })
        .collect()
}

/// The index of a start option's value as kept (0, the default, when not kept).
pub(super) fn current(s: &State, i: usize) -> usize {
    let o = &STARTS[i];
    if o.key == "panel_shown" {
        // (What shows now: F9 changes it too.)
        return crate::panels::f1::base::gpu::overlay::perf::size() as usize;
    }
    if let Some(now) = ours::now(o.key, o.values) {
        return now;
    }
    if let Some(now) = super::base::at_once::now(o.key) {
        // (A key changes one of them too.)
        return o.values.iter().position(|(v, _)| *v == now).unwrap_or(0);
    }
    if o.key == "ray_tracing" && menu::value(s, o.key).is_none() {
        // Kept nothing: the card's default is what runs (off on AMD RX 6000 and on
        // 8 GB cards), so the row shows that and not "hardware".
        let run = if crate::panels::f1::base::gpu::ray_tracing_off() { "off" } else { "hardware" };
        return o.values.iter().position(|(v, _)| *v == run).unwrap_or(0);
    }
    let kept = match o.store {
        Store::Menu => menu::value(s, o.key),
        Store::Controls => match o.key {
            "sensitivity" => {
                let current = mouse::look_sensitivity();
                return o.values.iter().enumerate().min_by(|(_, a), (_, b)| {
                    let distance = |v: &str| (current - v.parse::<f32>().unwrap_or(1.0)).abs();
                    distance(a.0).total_cmp(&distance(b.0))
                }).map_or(0, |(idx, _)| idx);
            }
            "invert_y" => return usize::from(mouse::look_invert_y()),
            "lt_strength" | "rt_strength" | "strength_step" => return nearest(o, strength_now(o.key)),
            "gas_rise" => return nearest(o, f32::from(mouse::gas_rise())),
            key if key.starts_with("vibration_") || key == "trigger_vibration_strength" => {
                return vibration_now(o, key);
            }
            "wheel_invert" => return usize::from(mouse::wheel_invert()),
            "mouse_linear_look" => return usize::from(!mouse::linear_look()),
            "lmb_melee" => Some(mouse::lmb_melee().ini_value().to_owned()),
            "vehicle_auto_center" => Some(mouse::auto_center_text(mouse::vehicle_auto_center_mode()).to_owned()),
            _ => None,
        },
    };
    kept.and_then(|k| o.values.iter().position(|(v, _)| *v == k)).unwrap_or_else(|| default_of(o))
}

/// What a KEY PRESS STRENGTH row has now (percent).
fn strength_now(key: &str) -> f32 {
    use crate::panels::f1::base::modules::gameinput::strength;
    let _ = mouse::look_sensitivity(); // reads controls.ini the first time
    match key {
        "lt_strength" => strength::lt(),
        "rt_strength" => strength::rt(),
        _ => strength::step(),
    }
}

/// The value a VIBRATION row has now.
fn vibration_now(o: &Start, key: &str) -> usize {
    use crate::panels::f1::base::modules::gameinput::vibration;
    let _ = mouse::look_sensitivity(); // reads controls.ini the first time
    match vibration::source_of(key) {
        Some(source) => vibration_switch_index(o.values, vibration::on(source)),
        None => nearest(o, vibration::strength_value(key).unwrap_or_else(vibration::strength)),
    }
}

/// Look up the value rather than assuming that every switch is ordered On, Off.
fn vibration_switch_index(values: &[(&str, &str)], on: bool) -> usize {
    let value = if on { "1" } else { "0" };
    values.iter().position(|(v, _)| *v == value).unwrap_or(0)
}

#[cfg(test)]
#[test]
fn vibration_switch_indices_follow_the_row_order() {
    for (choices, off, on) in [(OFF_ON, 0, 1), (ON_OFF, 1, 0)] {
        assert_eq!(vibration_switch_index(choices, false), off);
        assert_eq!(vibration_switch_index(choices, true), on);
        let next = (vibration_switch_index(choices, false) + 1) % choices.len();
        assert_eq!(choices[next].0, "1");
        let next = (vibration_switch_index(choices, true) + 1) % choices.len();
        assert_eq!(choices[next].0, "0");
    }
}

/// The value of `o` nearest to `now` (a number).
fn nearest(o: &Start, now: f32) -> usize {
    o.values
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let distance = |v: &str| (now - v.parse::<f32>().unwrap_or(f32::MAX)).abs();
            distance(a.0).total_cmp(&distance(b.0))
        })
        .map_or(0, |(i, _)| i)
}

/// The value an option has when the file has none: the first, but for the panels' size, whose
/// default (100 %) is in the middle so that smaller sizes come before it.
pub(super) fn default_of(o: &Start) -> usize {
    if let Some(default) = clancy_native_input::vibration::strength_default(o.key) {
        nearest(o, default)
    } else if o.key == "panel_scale" {
        o.values.iter().position(|(v, _)| *v == "100").unwrap_or(0)
    } else {
        0
    }
}

/// Whether what goes first (the environment, the command line) fixes the option.
pub(super) fn fixed(i: usize) -> bool {
    if ours::is(STARTS[i].key) {
        return ours::fixed(STARTS[i].key);
    }
    if STARTS[i].store == Store::Controls {
        // These environment values supply defaults. The controls file wins.
        return false;
    }
    match super::base::at_once::variable(STARTS[i].key).or(STARTS[i].first) {
        Some(first) if first.starts_with("--") => std::env::args().any(|a| a == first || a.starts_with(&format!("{first}="))),
        // Set by the user, or because of the Controls choice (a DualSense picked
        // fixes its pads and prompts), not from the menu's own row.
        Some(var) => std::env::var_os(var).is_some_and(|v| !v.is_empty()) && (!by_menu(var) || follows_var(var)),
        None => false,
    }
}

/// The index of the value row `i` shows: while its variable fixes it
/// ([`fixed`]), the variable's value when the row offers it, so that a
/// launcher's `CLANCY_RR=1` reads On whatever the menu's file keeps (it
/// read Off, the file's value, dimmed); else the kept value
/// (`super::picture::current`).
pub(super) fn shown(s: &State, i: usize) -> usize {
    let kept = super::picture::current(s, i);
    let o = &STARTS[i];
    let var = o.first.filter(|first| !first.starts_with("--") && !ours::is(o.key));
    let value = var.filter(|_| fixed(i)).and_then(|var| std::env::var(var).ok());
    shown_of(o, value.as_deref(), kept)
}

/// [`shown`] of the variable's `value` (`None` when the row is not fixed by
/// one) and the row's `kept` value: the value is first read the way the
/// feature reads it ([`token_of`]); one that means no choice the row offers
/// leaves the kept one.
pub(super) fn shown_of(o: &Start, value: Option<&str>, kept: usize) -> usize {
    value
        .and_then(|value| token_of(o, value))
        .and_then(|token| o.values.iter().position(|(v, _)| *v == token))
        .unwrap_or(kept)
}

/// The row token a launcher's `value` for the row's variable means.
///
/// Why not compare the text: several variables are read in ways the row's
/// tokens do not spell. The screen effect switches are `CLANCY_NO_...`, so
/// `1` leaves the effect out (the row's Off) and the readers (`clancy_native_shader`
/// postfx, `clancy` picture) take nothing else as `1`, not even ` 1 `. The
/// others go through their own readers, so a spelling the run takes shows
/// the choice the run makes. `None` when it means no row the menu offers.
fn token_of(o: &Start, value: &str) -> Option<String> {
    const NO_SWITCHES: &[&str] = &[
        "CLANCY_NO_VIGNETTE",
        "CLANCY_NO_AIM_VIGNETTE",
        "CLANCY_NO_SCREEN_GRADIENT",
        "CLANCY_NO_SCREEN_OVERLAY",
        "CLANCY_NO_LENS_FLARE",
        "CLANCY_NO_FILM_GRAIN",
        "CLANCY_NO_DOF",
        "CLANCY_NO_HEAT_HAZE",
    ];
    let var = o.first?;
    if NO_SWITCHES.contains(&var) {
        return Some(if value == "1" { "0" } else { "1" }.to_owned());
    }
    let v = value.trim();
    match var {
        "CLANCY_DLSS_PRESET" => Some(crate::panels::f1::base::gpu::dlss::preset_label(v).to_ascii_lowercase()),
        // NGX's default (0) is the row's Auto; an unknown preset also asks the default.
        "CLANCY_RR_PRESET" => match crate::panels::f1::base::gpu::dlss::rr_preset_of(Some(v)).unwrap_or(0) {
            0 => Some(String::new()),
            4 => Some("d".to_owned()),
            5 => Some("e".to_owned()),
            _ => None,
        },
        // The variable's words (`crate::panels::f1::base::gpu::slfg`) as the row's.
        "CLANCY_FG_BACKEND" => match v.to_ascii_lowercase().as_str() {
            "ngx" | "clancy" => Some("clancy".to_owned()),
            "streamline" | "sl" => Some("streamline".to_owned()),
            // (Any other word leaves it to the program, as `render::streamline` reads it.)
            _ => Some("auto".to_owned()),
        },
        "CLANCY_ADAPTER" => adapter_token(crate::panels::f1::base::gpu::adapter::cards(), v, crate::panels::f1::base::gpu::adapter::active_name()),
        "CLANCY_SUPERSAMPLING" => {
            if crate::panels::f1::base::core::supersample::is_off(v) {
                return Some("0".to_owned());
            }
            let f = crate::panels::f1::base::core::supersample::factor_of(v)?;
            o.values.iter().find(|(t, _)| t.parse::<f32>().ok() == Some(f)).map(|(t, _)| (*t).to_owned())
        }
        _ => Some(v.to_owned()),
    }
}

/// The host orders matching cards by GPU preference and may fall back on device
/// creation failure, while F1 numbers cards in enumeration order.
fn adapter_token(cards: &[String], requested: &str, active: Option<&str>) -> Option<String> {
    let card = match active {
        Some(active) => cards.iter().position(|name| name.eq_ignore_ascii_case(active.trim())),
        None => cards.iter().position(|name| crate::panels::f1::base::gpu::adapter::matches(name, requested)),
    };
    card.map(|n| format!("#{}", n + 1))
}

/// Whether a start option's variable, of the value `value`, chooses for it:
/// set and not blank (cmd keeps the space of `set CLANCY_CONTROLS= && ...`).
pub fn env_chooses(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| !v.to_string_lossy().trim().is_empty())
}

/// The variables `clancy run` set from the menu's file (not fixed by the user).
static SET_BY_MENU: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Notes that `var` was set from the menu's file at the start.
pub fn set_by_menu(var: &'static str) {
    SET_BY_MENU.lock().unwrap_or_else(|e| e.into_inner()).push(var);
}

/// The variables `clancy run` set because of the Controls choice (a DualSense picked:
/// PlayStation prompts), not by the user.
static SET_BY_CONTROLLER: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Notes that `var` follows the Controls choice.
pub fn set_by_controller(var: &'static str) {
    SET_BY_CONTROLLER.lock().unwrap_or_else(|e| e.into_inner()).push(var);
}

/// All variables that come from the menu's rows, not from the player.
pub(crate) fn set_by_rows() -> Vec<&'static str> {
    let of = |all: &Mutex<Vec<&'static str>>| all.lock().unwrap_or_else(|e| e.into_inner()).clone();
    [of(&SET_BY_MENU), of(&SET_BY_CONTROLLER)].concat()
}

/// Whether `var` was set from the menu (its file at the start, or a row since),
/// not by the user.
pub fn by_menu(var: &str) -> bool {
    SET_BY_MENU.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|v| *v == var)
}

/// Rows whose feature reads its variable again when F1 sets it
/// (`crate::panels::f1::base::core::live`): they change at once ([`set_live_row`]).
pub(super) const LIVE_ROWS: &[&str] = &[
    "menu_layout",
    "mouse_capture",
    "menu_mouse",
    "bindings_only",
    "wheel_hold",
    "wheel_sensitivity",
    "map_drag_invert",
    "map_drag_sensitivity",
    "native_mouse",
    "english_keyboard",
    "game_keyboard",
    // Display and info, audio, Memory: read per frame, per present or per poll.
    "stretch",
    "pause_bars",
    "cutscene_bars",
    "cutscene_gate",
    "view_notice",
    "view_key",
    "quiet_behind",
    "fps_behind",
    "building_notice",
    "perf_warnings",
    "pace",
    "screenshot_folder",
    "pause_idle",
    "skip_start",
    "keep_awake",
    "dark_title",
    "dsp_gain",
];

/// Whether row `key` changes at once (see [`LIVE_ROWS`]); the trigger row only
/// once its hooks are in.
pub(super) fn live_row(key: &str) -> bool {
    if super::base::at_once::is(key) {
        return !super::base::at_once::of_the_mouse(key);
    }
    LIVE_ROWS.contains(&key)
}

/// The variable's value for row `o` at its value `to`, as `clancy run` sets it
/// at the start: none for the row's default (the feature's own default).
fn live_value(o: &Start, to: usize) -> Option<&'static str> {
    let value = o.values[to].0;
    (to != default_of(o) && !value.is_empty()).then_some(value)
}

/// Sets `var` from the menu at once (`crate::panels::f1::base::core::live`).
fn set_live_var(var: &'static str, value: Option<&str>) {
    crate::panels::f1::base::core::live::set(var, value);
    if !by_menu(var) {
        set_by_menu(var);
    }
}

/// Row `o` (one of [`LIVE_ROWS`], not fixed by the user's variable) set to its
/// value `to`: its variable at once, and what follows it.
fn set_live_row(s: &State, o: &Start, to: usize) {
    let Some(var) = o.first else { return };
    set_live_var(var, live_value(o, to));
    match o.key {
        "controls" => {
            // A DualSense picked shows PlayStation prompts and reads the
            // PlayStation pads; another choice gives both rows back to the
            // menu. Variables the user set stay as they are.
            let dualsense = o.values[to].0 == "dualsense";
            for (row, forced) in [("dualsense", "1"), ("prompts", "playstation")] {
                let Some(r) = start(row) else { continue };
                let var = STARTS[r].first.unwrap_or_default();
                let user_set = std::env::var_os(var).is_some() && !by_menu(var) && !follows_var(var);
                if user_set {
                    continue;
                }
                if dualsense {
                    crate::panels::f1::base::core::live::set(var, Some(forced));
                    if !follows_var(var) {
                        set_by_controller(var);
                    }
                } else {
                    SET_BY_CONTROLLER.lock().unwrap_or_else(|e| e.into_inner()).retain(|v| *v != var);
                    set_live_var(var, live_value(&STARTS[r], current(s, r)));
                }
            }
            crate::panels::f1::base::modules::gameinput::mouse::controls_changed();
            crate::panels::f1::base::modules::gameinput::dualsense_settings_changed();
        }
        "dualsense" | "ds_triggers" => {
            crate::panels::f1::base::modules::gameinput::dualsense_settings_changed();
        }
        "english_keyboard" => crate::panels::f1::base::modules::ime::changed(),
        "keep_awake" => crate::panels::f1::base::awake::set_live(),
        #[cfg(windows)]
        "dark_title" => crate::panels::f1::base::modules::theme::reapply(),
        _ => {}
    }
}

/// Whether `var` was set because of the Controls choice.
fn follows_var(var: &str) -> bool {
    SET_BY_CONTROLLER.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|v| *v == var)
}

/// Whether row `i` is fixed because of the Controls choice ([`set_by_controller`]).
pub(super) fn follows_controller(i: usize) -> bool {
    STARTS[i].first.is_some_and(|v| SET_BY_CONTROLLER.lock().unwrap_or_else(|e| e.into_inner()).contains(&v))
}

/// [`set`] by the player's own hand on the row: what does nothing without another option takes that one with it.
pub(super) fn pick(s: &mut State, i: usize, to: usize) {
    set(s, i, to);
    let turns_on = |i: usize, to: usize| STARTS[i].values[to].0 == "1";
    if STARTS[i].key == "rr_raw"
        && turns_on(i, to)
        && let Some(rr) = start("ray_reconstruction")
        && !fixed(rr)
        && !super::lighting::locked("ray_reconstruction")
        && !turns_on(rr, current(s, rr))
        && let Some(on) = STARTS[rr].values.iter().position(|v| v.0 == "1")
    {
        set(s, rr, on);
    }
}

/// A start option set to its value `to` and kept.
pub(super) fn set(s: &mut State, i: usize, to: usize) {
    let o = &STARTS[i];
    let value = o.values[to].0;
    if o.key == "panel_shown" {
        // At once and not kept: the panel at the start is `perf_overlay`'s.
        crate::panels::f1::base::gpu::overlay::perf::set_size(crate::panels::f1::base::gpu::overlay::perf::Size::of(to as u32));
        tracing::info!("settings       menu: panel_shown -> {}", name(o.values[to].1));
        return;
    }
    if let Some(went) = ours::set(o.key, value) {
        if let Err(why) = went {
            tracing::warn!("menu: {}: {why}", o.key);
            s.menu.note = Some(name(why.leak()).to_owned());
        }
        return;
    }
    match o.store {
        // Ray tracing keeps every pick, its first one too: where it keeps none the card's
        // default runs, which is off on AMD RX 6000 and on 8 GB cards, so "hardware"
        // picked there was lost at the next start.
        Store::Menu => menu::set_value(
            s,
            o.key,
            ((to != default_of(o) || o.key == "ray_tracing") && !value.is_empty()).then_some(value),
        ),
        Store::Controls => {
            let saved = match o.key {
                "sensitivity" => mouse::set_sensitivity(value.parse().unwrap_or(1.0)),
                "invert_y" => mouse::set_invert_y(value == "1"),
                "wheel_invert" => mouse::set_wheel_invert(value == "1"),
                "mouse_linear_look" => mouse::set_linear_look(value == "1"),
                "lt_strength" | "rt_strength" | "strength_step" => mouse::set_strength_option(o.key, value.parse().unwrap_or(100.0)),
                key if key.starts_with("vibration_") || key == "trigger_vibration_strength" => {
                    mouse::set_vibration_option(key, value)
                }
                "lmb_melee" => mouse::set_lmb_melee(mouse::LmbMelee::parse(value).unwrap_or_default()),
                "gas_rise" => mouse::set_gas_rise(value.parse().unwrap_or(0)),
                "vehicle_auto_center" => mouse::set_vehicle_auto_center_mode(
                    mouse::AutoCenterMode::parse(value).unwrap_or(mouse::AutoCenterMode::On)),
                _ => return,
            };
            if let Err(e) = saved {
                tracing::info!("settings       menu: controls.ini not written ({e})");
            }
            return;
        }
    }
    if super::base::at_once::set(o.key, value) {
        tracing::info!("settings       menu: {} -> {}", o.key, name(o.values[to].1));
        return;
    }
    if super::lighting::set_live(o.key, value) {
        tracing::info!("settings       menu: {} -> {}", o.key, name(o.values[to].1));
        return;
    }
    if o.key.starts_with("panel_") {
        // At once: the panels read it at their next painting.
        crate::panels::f1::base::gpu::overlay::panels::set(o.key, value);
        tracing::info!("settings       menu: {} -> {}", o.key, name(o.values[to].1));
        return;
    }
    if let Some(var) = o.key.strip_prefix("stats_").and_then(|_| o.first) {
        // At once, as in Clancy: the panel reads its `CLANCY_PANEL_*` switches
        // each time it is drawn.
        // SAFETY: the panel reads them through `std::env`, which holds the same
        // lock as this write; nothing outside Rust reads these variables.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(var);
            } else {
                std::env::set_var(var, value);
            }
        }
        set_by_menu(var);
        tracing::info!("settings       menu: {} -> {}", o.key, name(o.values[to].1));
        return;
    }
    if o.key == "fps_line" || o.key == "what_limits_fps" {
        // At once, as in Clancy (F2 toggles the advisor too).
        let on = value == "1";
        if o.key == "fps_line" {
            crate::panels::f1::base::gpu::overlay::display::set_fps_line(on);
        } else {
            crate::panels::f1::base::gpu::overlay::display::set_advisor(on);
        }
        tracing::info!("settings       menu: {} -> {}", o.key, name(o.values[to].1));
        return;
    }
    if o.key == "display_mode" {
        // Also at once, as Alt+Enter does.
        let now = crate::panels::f1::base::gpu::set_borderless(value == "borderless");
        tracing::info!("settings       menu: display_mode -> {}{}", name(o.values[to].1), if now { "" } else { " at the next start" });
        return;
    }
    if o.key == "perf_overlay" {
        // At once, as PANEL SHOWN and F9 do, and kept for the next start.
        crate::panels::f1::base::gpu::overlay::perf::set_size(crate::panels::f1::base::gpu::overlay::perf::Size::of(to as u32));
        tracing::info!("settings       menu: perf_overlay -> {}", name(o.values[to].1));
        return;
    }
    if o.key == "cutscene_bars" {
        // (The part keeps nothing but what is drawn now; the menu's file is read at the start.)
        crate::engine::cutscene_bars::show(value == "1");
        return;
    }
    if o.key == "perf_warnings" {
        crate::panels::warns::tell(value == "1");
        return;
    }
    if o.key == "building_notice" {
        crate::panels::building::tell(value == "1");
        return;
    }
    if o.key == "view_notice" {
        crate::settings::say_the_view(value == "1");
        return;
    }
    if o.key == "view_key" {
        crate::settings::let_f7(value == "1");
        return;
    }
    if o.key == "fps_behind" {
        crate::render::behind::limit(value.parse().ok());
        return;
    }
    if o.key == "quiet_behind" {
        super::look::quiet_behind(value == "1");
        return;
    }
    if o.key == "cutscene_gate" {
        crate::render::generate::rest_in_cutscenes(value == "1");
        return;
    }
    if o.key == "fg_backend" && value == "streamline" {
        crate::render::streamline::picked();
    }
    if live_row(o.key) {
        set_live_row(s, o, to);
        tracing::info!("settings       menu: {} -> {}", o.key, name(o.values[to].1));
        return;
    }
    if o.key == "ds_haptics" {
        let now = crate::panels::f1::base::modules::gameinput::set_dualsense_haptics(value);
        tracing::info!(
            "settings       menu: ds_haptics -> {}{}",
            name(o.values[to].1),
            if now { "" } else { " at the next start" }
        );
        return;
    }
    if o.key == "map_key_speed" {
        // At once, as in Clancy.
        crate::panels::f1::base::modules::gameinput::set_key_stick_menu(value);
        tracing::info!("settings       menu: map_key_speed -> {}", name(o.values[to].1));
        return;
    }
    tracing::info!("settings       menu: {} at the next start -> {}", o.key, name(o.values[to].1));
}

// ---------------------------------------------------------------- restart

/// Starts clancy again with the same command line and ends this run. The
/// variables `clancy run` set from the menu's file are left out, so the new
/// run reads that file again. False if the new run could not be started.
pub(super) fn restart() -> bool {
    restart_then(None)
}

/// Files of somebody else's that a choice in the menu needs, and that `clancy.exe` fetches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Files {
    Amd,
    Intel,
}

impl Files {
    /// The restart that fetches them first.
    pub(super) const fn restart(self) -> &'static str {
        match self {
            Files::Amd => "look.fetch_fsr",
            Files::Intel => "look.fetch_xess",
        }
    }

    pub(super) fn of(restart: &str) -> Option<Files> {
        [Files::Amd, Files::Intel].into_iter().find(|files| files.restart() == restart)
    }

    /// Whether that was tried in this run, and nothing came of it.
    pub(super) fn failed(self) -> bool {
        FETCH_FAILED[self as usize].load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Whether files are on their way ([`fetch_and_restart`]), and by kind whether that came to nothing.
static FETCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static FETCH_FAILED: [std::sync::atomic::AtomicBool; 2] = [const { std::sync::atomic::AtomicBool::new(false) }; 2];

pub(super) fn fetches() -> bool {
    FETCHING.load(std::sync::atomic::Ordering::Relaxed)
}

/// Has the files fetched behind the game and starts it again once they are there. Without them it goes on, and the player is told.
/// False if there is nobody to do it.
pub(super) fn fetch_and_restart(files: Files) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    if FETCHING.swap(true, Relaxed) {
        return true;
    }
    let work = move || {
        let (said, name) = match files {
            Files::Amd => (crate::render::fsr::fetch(), "FSR"),
            Files::Intel => (crate::render::xess::fetch(), "XeSS"),
        };
        match &said {
            Ok(()) => tracing::info!("settings       menu: the files for {name} were fetched"),
            Err(why) => tracing::warn!("settings       menu: the files for {name} were not fetched: {why}"),
        }
        FETCH_FAILED[files as usize].store(said.is_err(), Relaxed);
        FETCHING.store(false, Relaxed);
        if said.is_err() || !restart() {
            let key = if said.is_err() { format!("{}.failed", files.restart()) } else { "look.save_restart.failed".to_owned() };
            crate::panels::lasting_notice(name, crate::panels::f1::base::core::i18n::text(&key));
        }
    };
    let begun = std::thread::Builder::new().name("fetches files".into()).spawn(work).is_ok();
    if !begun {
        FETCHING.store(false, Relaxed);
    }
    begun
}

/// F1's PRELOAD SHADERS (Clancy's Tools action): keeps the list of the
/// title's pipelines, ends this run and starts clancy again with
/// [`crate::render::ANEW`] for that start alone, which looks for every shader
/// before the title. False if
/// the new run could not be started.
pub fn restart_to_preload() -> bool {
    restart_then(Some("look"))
}

/// F1's CLEAR SHADER CACHE (Clancy's Tools action): ends this run and starts
/// clancy again with [`crate::render::ANEW`] for that start alone, which
/// deletes the pipelines made so far before the title. False if the new run could not be started.
pub fn restart_to_clear_shaders() -> bool {
    restart_then(Some("clear"))
}

/// [`restart`], with `switch` as [`crate::render::ANEW`] for the new start. With a switch
/// the list of the title's pipelines and the blobs still queued are written
/// first, so that the new start's preload has every pipeline of this run.
fn restart_then(switch: Option<&str>) -> bool {
    restart_with(switch, None)
}

/// F1's benchmark (`crate::panels::f1::base::optimise`): ends this run and starts clancy again as profile `id`
/// (`CLANCY_PROFILE`), the Benchmark profile or the player's own to go back to. False if the
/// new run could not be started.
pub(super) fn restart_as_profile(id: &str) -> bool {
    restart_full(None, None, Some(id))
}

/// [`restart_then`], and with `forget` that variable is not handed to the new start.
fn restart_with(switch: Option<&str>, forget: Option<&str>) -> bool {
    restart_full(switch, forget, None)
}

/// [`restart_with`], and with `profile` the new start plays as that profile.
fn restart_full(switch: Option<&str>, forget: Option<&str>, profile: Option<&str>) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(std::env::args_os().skip(1));
    if let Some(forget) = forget {
        cmd.env_remove(forget);
    }
    for var in SET_BY_MENU.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        cmd.env_remove(var);
    }
    // Set because of the Controls choice (a DualSense: PlayStation prompts): the new start
    // decides again from the menu, so a changed Controls row is not overruled.
    for var in SET_BY_CONTROLLER.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        cmd.env_remove(var);
    }
    if let Some(profile) = profile {
        cmd.env("CLANCY_PROFILE", profile);
    }
    if let Some(switch) = switch {
        cmd.env(crate::render::ANEW, switch);
        crate::panels::f1::base::gpu::pipeline::save_pipeline_cache();
    }
    // The new process waits for this one to be gone, and this one ends without running exit
    // handlers beside the title's threads: `exit` crashed there on some PCs, leaving a crash
    // window and both games open.
    crate::panels::f1::base::modules::lifecycle::wait_for_us(&mut cmd);
    match cmd.spawn() {
        Ok(_) => {
            tracing::info!("settings       menu: restarting{}", switch.map(|s| format!(" (shaders: {s})")).unwrap_or_default());
            crate::panels::f1::base::modules::gameinput::shutdown();
            crate::panels::f1::base::gpu::flush_frame_csv_on_exit();
            crate::panels::f1::base::modules::lifecycle::end_for_restart()
        }
        Err(e) => {
            tracing::info!("settings       menu: restart not started ({e})");
            false
        }
    }
}

// ------------------------------------------------------------ shader heap

/// As the driver's profile had it at the start (MiB); none without NVIDIA's driver.
pub(super) fn heap() -> Option<Option<u32>> {
    crate::rows::shader_heap().map(Some)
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
    // (The profile is this program's own, by its name.)
    let params = format!("nv-profile --mb {mb}");
    let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file, params) = (wide("runas"), wide(&exe.to_string_lossy()), wide(&params));
    // SAFETY: zero-ended strings that live through the call; no window.
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), params.as_ptr(), std::ptr::null(), 0) };
    let started = r > 32;
    if started {
        *ASKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(mb);
    }
    tracing::info!("settings       menu: shader heap {mb} MiB {}", if started { "asked as Administrator" } else { "not asked (refused)" });
    started
}
