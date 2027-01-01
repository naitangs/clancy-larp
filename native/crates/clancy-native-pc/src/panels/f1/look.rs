//! The settings menu's look, as Clancy's F1 menu draws it (`crate::panels::f1::base::gpu::overlay::card`, from
//! Clancy's own menu): the tabs along the top, the rows of the tab on the left, what the row
//! picked does and the values it takes on the right. The rows, their values and what
//! changing them does are the menu's (`super::menu`); this file says which tab and section a
//! row is in and hands what the box shows to Clancy's painter, which paints a picture the
//! size of the box only when something changes; the overlay blends it over the middle of the
//! game's picture. M switches to the classic panel; if the picture cannot be painted the
//! classic panel is shown instead.

use super::base::ready::not_ready;
use super::extra::Files;
use std::sync::Arc;
#[path = "studio.rs"]
pub(super) mod studio;

use crate::panels::f1::base::game::settings::{Page, When};

use crate::panels::f1::base::gpu::overlay::card::{self, BarSpot};

use crate::panels::f1::base::modules::gameinput::bindings::{self, Action};
use crate::panels::f1::base::modules::gameinput::mouse;

use super::{State, neural, online, textbox};
use super::menu::{self, BACK, CONFIRM, DOWN, LEFT, NEXT_PAGE, PREV_PAGE, RESET, RESET_ALL, RIGHT, UP};

/// Where the cursor is in the new look.
#[derive(Default)]
pub(super) struct Place {
    pub(super) shortcut: Option<card::Hit>,
    studio: studio::Studio,
    pub(super) expert: bool,
    /// A bar menu (Profile, or the save button's chevron) opened from the simple view's
    /// footer: it is drawn over the footer, and closing it gives the footer its focus back.
    footer_menu: bool,
    tab: usize,
    /// Per tab: the row picked (an index into the tab's rows).
    row: Vec<usize>,
    /// Asking whether to reset the tab's options to their defaults.
    ask_reset: bool,
    /// Asking whether to turn Don't tempt me on.
    ask_tempt: bool,
    /// Choosing a value of the row from its list (Enter opened it): the
    /// value the cursor is on.
    pub(super) choosing: Option<usize>,
    /// The last input came from a pad: its buttons are shown at the foot.
    pub(super) pad: bool,
    /// Where the mouse was at the last poll: hover picks a row only when it moved.
    last_cursor: Option<(u32, u32)>,
    /// The tab under the mouse (lit).
    hover_tab: Option<usize>,
    /// The list's first row on a tab, as last painted or as the wheel put it, and whether the
    /// picked row may be off it (the wheel moved the page): `card::MenuView::top`.
    top: Option<(usize, usize, bool)>,
    /// The search box: the words typed while it is open ('/' opens it, Esc closes it), and
    /// the tab it was opened from (the results are a tab of their own, the last).
    search: Option<String>,
    search_from: usize,
    /// When the live card was last read (it is read again every second while F1 shows).
    pub(super) live_at: Option<std::time::Instant>,
    /// The action bar under the list has the focus: the place on it (none: the list).
    pub(super) bar: Option<BarSpot>,
    /// The bar's menu that is open (from which place) and its entry with the focus, an
    /// index into [`entries`].
    pub(super) open: Option<(BarSpot, usize)>,
    /// CONTROLLER BINDINGS' FIND A BUTTON is waiting for a pad button ([`find_poll`]):
    /// whether for everything to be let go first, and since when.
    finding: Option<(bool, std::time::Instant)>,
    /// The Trainer tab's Set hotkey is waiting for a combination ([`capture_poll`]).
    capture: Option<Capture>,
    /// MAP CONTROLLER BUTTONS is asking for a generic pad's buttons one by one ([`map_poll`]).
    mapping: Option<Mapping>,
    /// The text box is open ([`text_poll`]): a row needed words.
    typing: Option<textbox::TextBox>,
}

/// MAP CONTROLLER BUTTONS under way: the step (an index into [`MAP_STEPS`]), the
/// button numbers taken so far (0 none), whether it waits for everything to be let
/// go, and since when the step waits for a press.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mapping {
    step: usize,
    taken: [u16; 20],
    wait: bool,
    since: std::time::Instant,
    /// The pad's D-pad is a hat (read as the D-pad already): its four steps are left out.
    skip_dpad: bool,
}

/// MAP_STEPS' D-pad steps.
const MAP_DPAD: std::ops::Range<usize> = 12..16;

/// What MAP CONTROLLER BUTTONS asks for, in `CLANCY_PAD_BUTTONS`' order.
const MAP_STEPS: [&str; 20] = [
    "A", "B", "X", "Y", "LB", "RB", "LT", "RT", "View / Back / Select", "Menu / Start", "LS (left stick click)",
    "RS (right stick click)", "D-pad up", "D-pad down", "D-pad left", "D-pad right", "R4 / right back paddle",
    "L4 / left back paddle", "PR / second right paddle", "PL / second left paddle",
];

/// How long a step waits for a press before it is left empty.
const MAP_SKIP_AFTER: std::time::Duration = std::time::Duration::from_secs(8);

/// A trainer option's hotkey: a pad combination or a key combination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hotkey {
    Pad(bindings::Combo),
    Key(u16),
}

/// Set hotkey, waiting: for which option, since when, whether for everything
/// to be let go first, what was down at the last poll, and a combination
/// already in use that a second press of takes over.
#[derive(Clone, Debug)]
struct Capture {
    option: usize,
    since: std::time::Instant,
    wait: bool,
    pad: u32,
    keys: Vec<u8>,
    replace: Option<Hotkey>,
}

/// How long Set hotkey waits.
const CAPTURE_FOR: std::time::Duration = std::time::Duration::from_secs(15);

/// The rows changed while the game runs, oldest first: QUICK's CHANGED THIS SESSION.
static RECENT: std::sync::Mutex<Vec<Item>> = std::sync::Mutex::new(Vec::new());
const RECENT_MAX: usize = 6;

/// A row was changed: it joins CHANGED THIS SESSION (where it stays put, so the cursor on
/// it does not jump).
fn note_recent(item: Item) {
    let setting = matches!(
        item,
        Item::Opt(_) | Item::Start(_) | Item::Text | Item::Heap | Item::See | Item::Console | Item::KeyboardDriving | Item::Mnk | Item::Profile
    );
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    if setting && !recent.contains(&item) {
        recent.push(item);
        if recent.len() > RECENT_MAX {
            recent.remove(0);
        }
    }
}

/// A row of a tab: an option (an index into the state's) or the menu's style.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Item {
    Opt(usize),
    Console,
    See,
    /// The size of the new look's text.
    Text,
    /// NVIDIA's shader heap.
    Heap,
    Neural(&'static str),
    /// A row of the Online tab (`super::online`).
    Online(online::Row),
    /// One of `super::extra::STARTS`.
    Start(usize),
    /// Writes every F10 setting to a shareable `.ini` (`super::share`).
    Export,
    /// Reads such a file, chosen in a dialog, and applies it.
    Import,
    /// Writes only the key bindings and the controller's bindings and macros (`super::share`).
    ExportControls,
    /// Reads such a file (or a whole settings export) and applies only those.
    ImportControls,
    /// Starts the game again (two presses): at once (`look.restart`), after
    /// preloading the shaders (`look.preload`) or after clearing them
    /// (`look.clear_shaders`); the text keys' prefix.
    Restart(&'static str),
    /// Keyboard driving (takes effect after a restart).
    KeyboardDriving,
    /// Clancy's CLANCY FOLDER (`false`) and SHADER CACHE FOLDER (`true`) rows
    /// (`super::tools`, `crate::panels::f1::base::core::folders`).
    Folder(bool),
    /// Clancy's Tools actions (`super::tools`): reset all to play defaults,
    /// export and import the game's save, auto-detect run again, zip logs
    /// for a bug report, close, save and close the game, save.
    ResetAll,
    ExportSave,
    ImportSave,
    AutoDetect,
    ZipLogs,
    PhonePhotos,
    /// How screenshots are named (`crate::screenshot::names`): opens the text box.
    ShotName,
    /// Opens the settings advisor (`super::studio`), where the benchmark is.
    Benchmark,
    /// Player profiles (`crate::panels::f1::base::profiles`): add one, and restart to choose who plays.
    AddPlayer,
    SwitchPlayer,
    Close,
    SaveQuit,
    SaveNow,
    /// Clancy's MOUSE AND KEYBOARD: `enabled` in `controls.ini`, at once.
    Mnk,
    /// One of Clancy's KEY BINDINGS: a control of `mouse::CONTROLS`; Enter,
    /// then a key or mouse button puts it on it.
    Bind(usize),
    /// The key layout (`mouse::Profile`: classic, modern, custom), at once.
    Profile,
    /// KEYBIND PRESETS: Enter lists the saved and shared presets (`super::keybinds`).
    KeybindPresets,
    /// An action: every key, the mouse's sensitivity and its switches back to
    /// their defaults (`mouse::reset_defaults`), on a second press.
    ResetControls,
    /// One of the trainer's options (`super::trainer`, an index into
    /// `crate::panels::f1::base::trainer::ACTIONS`): a switch, or an action Enter runs.
    Trainer(usize),
    /// One of the Trainer tab's sections (`crate::panels::f1::base::trainer::Section::ALL`' index, or Bound
    /// hotkeys), a card: Enter opens its page, back returns to the cards.
    TrainerFold(usize),
    /// Spawn's row of a class of vehicle (`crate::panels::f1::base::trainer::VEHICLE_CLASSES`' index): left and
    /// right pick one, Enter lists them and spawns the one taken.
    TrainerVehicle(usize),
    /// Don't tempt me: on (asked first) takes the Trainer tab away until `trainer.ini` has
    /// it off again.
    TrainerTempt,
    /// CONTROLLER BINDINGS: Enter, then a pad button takes the cursor to its row.
    PadFind,
    /// OTHER CONTROLLERS' MAP CONTROLLER BUTTONS: Enter asks for a generic pad's buttons
    /// one by one (kept in `controls.ini`); reset goes back to the pad's own layout.
    PadMap,
    /// A pad button's binding (`bindings::BUTTONS`' index): what it does, one of
    /// `bindings::ACTIONS`, kept in `settings.ini`'s `[controller]`.
    PadBind(usize),
}

struct Section {
    title: &'static str,
    items: Vec<Item>,
}

struct Tab {
    name: &'static str,
    sections: Vec<Section>,
}

/// The tested options' places: tab, then its sections and their keys. A
/// key that is not an option is passed over; `*style` is the menu's style.
const LAYOUT: &[(&str, &[(&str, &[&str])])] = &[
    // QUICK: the rows players change most, drawn as cards (each still in its own tab), then
    // the rows changed this session (`tabs`).
    (
        QUICK,
        &[("look.section.quick", &["+picture_preset", "resolution", "frame_rate", "upscaler", "upscaler_mode", "frame_generation", "frame_generator", "+ray_tracing", "reflex", "antilag2"])],
    ),
    // Clancy's F1 order: picture, screen effects, lighting, memory, frame
    // generation, display and info, stats panel, controls, tools.
    (
        "look.tab.picture",
        // Clancy's Picture rows in Clancy's order (`super::picture`): PRESETS, RESOLUTION, CONSOLE, ASPECT
        // RATIO, DLSS, FRAME RATE CAP, REFLEX, GPU, DLSS MODEL, SHARPEN AMOUNT,
        // SHARPENER, TEXTURE LOD BIAS; the base's own beside the Clancy row
        // nearest them.
        &[
            ("look.section.presets", &["+picture_preset"]),
            (
                "look.section.output",
                &["resolution", "*console", "+aspect_ratio", "+ultrawide", "+ultrawide_scale", "+supersampling", "+stretch", "+pause_bars", "+cutscene_bars", "frame_rate", "menus_60", "reflex", "antilag2", "frame_warp", "frame_warp_reach", "+adapter"],
            ),
            ("look.section.upscaler", &["upscaler", "upscaler_mode", "scaling_mode", "+dlss_preset", "fsr4_model", "upscaler_sharpening", "+sharpener"]),
            ("look.section.detail", &["+mip_bias", "+aniso", "taa", "draw_distance", "car_detail_distance"]),
            ("look.section.world", &["crowd_density", "traffic_density"]),
            ("look.section.ray_tracing", &["+ray_tracing", "+ray_reconstruction", "+rr_preset", "+rr_raw", "fsr_ray_regen", "+water_filter", "reflection_quality", "full_reflections", "reflection_sparkles", "+hw_rt_host", "+hw_rt_positions", "+hw_rt_compact"]),
        ],
    ),
    (
        "look.tab.effects",
        &[
            (
                "look.section.effects",
                &["+vignette", "+aim_vignette", "+darkening_strength", "+screen_gradient", "+screen_overlay", "+lens_flares", "+film_grain", "+depth_of_field", "+heat_haze", "+fog_filter", "+weather"],
            ),
            ("look.section.blur", &["motion_blur", "motion_blur_limit", "motion_blur_scale"]),
            (
                "look.section.filters",
                &["color_cine", "color_saturation", "color_contrast", "color_tint", "color_tint_strength", "color_two_strip", "color_split", "color_shadow_tint", "color_light_tint", "color_neutral_greys", "color_clarity", "color_sharpness", "color_grain", "color_vignette"],
            ),
        ],
    ),
    (
        "look.tab.lighting",
        &[(
            "look.section.image",
            &[
                "+light_estimate",
                "+shadow_lift",
                "exposure",
                "color_temperature",
                "gamma",
                "+neutral_probe",
                "+reflection_estimate",
                "+fog_cap",
                "+water_light",
                "+leave_out",
                "+repainted_textures",
                "+chroma_scrub",
                "+mirror_light",
            ],
        )],
    ),
    // Shadows: the ray-traced ones here, the title's own shadow settings (untested) under them.
    ("look.tab.shadows", &[("look.section.rt_shadows", &["+distant_rt_shadows"])]),
    (
        "look.tab.memory",
        &[
            ("look.section.memory", &["+card_budget", "+stream_budget", "*heap", "+rebar", "+rrb", "nvapi_cvv"]),
            // Clancy's Memory rows: its texture quality is the base's texture
            // detail (one row); the rest from `extra::STARTS`.
            ("look.section.copies", &["+wc_no_back", "+inplace_view", "+soft_views", "+texture_no_wait"]),
            ("look.section.texture_memory", &["texture_detail", "sharper_textures", "+texture_pass_budget"]),
            ("look.section.ram", &["+host_cache", "+ram_trim", "+pipeline_release", "+audio_heap_lock"]),
        ],
    ),
    (
        "look.tab.frames",
        &[
            ("look.section.generation", &["frame_generation", "frame_generator", "*fetch", "stay_under_screen", "+fg_backend", "+fsr4_int8", "+cutscene_gate", "+movie_gate"]),
            ("look.section.compat", &["+mfg_unlocker", "+force_mfg_rtx40"]),
        ],
    ),
    (
        "look.tab.display",
        &[
            // Clancy's order: what is on the screen, then the window, the start and the rest.
            ("look.section.indicators", &["+what_limits_fps", "+fps_line", "+panel_corner", "+advisor"]),
            ("look.section.hud", &["hud_placement", "hud_scale"]),
            ("look.section.language", &["language"]),
            ("look.section.output", &["+display_mode", "+monitor", "+hdr", "+hdr_paper_white", "+hdr_max_nits", "sync_interval", "+tearing", "+pace"]),
            ("look.section.start", &["+skip_intro", "+skip_start", "+dark_title"]),
            ("look.section.power", &["+keep_awake", "+fps_behind", "+pause_idle", "+record_side", "+cores"]),
            ("look.section.achievements", &["+achievements", "+pause_entries"]),
            ("look.section.screenshots", &["+screenshot_folder", "*shot_name"]),
            ("look.section.sound", &["+quiet_behind", "+dsp_gain"]),
        ],
    ),
    (
        "look.tab.stats",
        &[
            (
                "look.section.panels",
                &[
                    "+panel_shown",
                    "+building_notice",
                    "+perf_warnings",
                    "+perf_overlay",
                    "+stats_fps",
                    "+stats_picture",
                    "+stats_gpu",
                    "+stats_memory",
                    "+stats_cpu",
                    "+stats_specs",
                    "+stats_graphs",
                    "+panel_scale",
                    "+panel_opacity",
                    "+panel_color",
                ],
            ),
            ("look.section.panel_small", &["+panel_small_detail"]),
        ],
    ),
    (
        "look.tab.controls",
        &[
            // Clancy's Controls page: CONTROLS, MOUSE AND KEYBOARD, MOUSE CAPTURE,
            // ENGLISH KEYBOARD; the mouse's rows with DIRECT MOUSE AIM and MAP KEY
            // SPEED; the pads' with OTHER CONTROLLERS and STADIA CONTROLLER; and
            // KEY BINDINGS' list (`fill_bindings`).
            (SHARE_CONTROLS, &[]),
            ("look.section.input", &["+controls", "*mnk", "+game_keyboard", "+mouse_capture", "+english_keyboard"]),
            (
                "look.section.mouse",
                &["+sensitivity", "+native_mouse", "+invert_y", "+lmb_melee", "+menu_mouse", "+wheel_invert",
                    "+mouse_linear_look", "+wheel_sensitivity", "+map_drag_invert", "+map_drag_sensitivity", "+map_key_speed"],
            ),
            (
                "look.section.camera",
                &[
                    "first_person",
                    "+view_notice",
                    "+view_key",
                    "first_person_fov",
                    "first_person_vehicle_fov",
                    "third_person_fov",
                    "third_person_vehicle_fov",
                    "+vehicle_auto_center",
                ],
            ),
            ("look.section.vehicle", &["*keyboard_driving", "+gas_rise", "+wheel_hold"]),
            ("look.section.binding_options", &["+bindings_only"]),
            (
                "look.section.pad",
                &[
                    "+prompts",
                    "+dualsense",
                    "+ds_link",
                    "+generic_pads",
                    "*pad_map",
                    "+hid_pads",
                    "+sc_haptics",
                    "+sc_gyro",
                ],
            ),
            (
                "look.section.dualsense",
                &[
                    "+ds_haptics", "+ds_haptics_boost", "+ds_triggers", "+ds_speed_limiter", "+ds_trigger_strength", "+ds_aim_trigger", "+ds_shoot_trigger",
                    "+ds_brake_trigger", "+ds_gas_trigger", "+ds_stiffness", "+ds_gyro", "+ds_speaker", "+ds_speaker_volume", "+ds_phone", "+ds_police_radio",
                    "+ds_mute_button", "+ds_lightbar", "+ds_lightbar_first", "+ds_lightbar_second", "+ds_police_lights", "+ds_wanted_stars",
                ],
            ),
            (
                "look.section.touchpad",
                &[
                    "+ds_touchpad", "+ds_touch_speed", "+ds_touch_invert", "+ds_swipe_up", "+ds_swipe_down", "+ds_swipe_left", "+ds_swipe_right",
                    "+ds_swipe_up_hold", "+ds_swipe_down_hold", "+ds_swipe_left_hold", "+ds_swipe_right_hold",
                ],
            ),
            (
                "look.section.vibration",
                &[
                    "+vibration_strength",
                    "+trigger_vibration_strength",
                    "+vibration_game",
                    "+vibration_braking",
                    "+vibration_traction",
                    "+vibration_shifts",
                    "+vibration_damage",
                    "+vibration_crashes",
                    "+vibration_landings",
                    "+vibration_gunfire",
                    "+vibration_gunfire_strength",
                    "+vibration_gunfire_duration",
                    "+vibration_aim_strength",
                    "+vibration_vehicle_strength",
                    "+vibration_driving_strength",
                ],
            ),
            (PAD_BINDINGS, &[]),
            ("look.section.key_strength", &["+lt_strength", "+rt_strength", "+strength_step"]),
            (BINDINGS, &[]),
        ],
    ),
    (
        "look.tab.tools",
        // What the menu does (profiles, export, preload, save...) is on the action bar under
        // every tab ([`entries`]), not here.
        &[
            ("look.section.menu", &["*benchmark", "*see", "*text", "+menu_layout"]),
            ("look.section.folders", &["*home_folder", "*cache_folder", "*zip_logs", "*phone_photos"]),
            ("look.section.shaders", &["+preload_workers"]),
        ],
    ),
    // Clancy's last tab (`super::advanced`), its rows in Clancy's order.
    (
        "look.tab.advanced",
        &[
            ("look.section.ownership", &["+dlc_owned"]),
            (
                "look.section.renderer",
                &[
                    "+early_depth",
                    "+relay",
                    "+card_steps",
                    "+placed_fills",
                    "+narrow_barriers",
                    "+indirect_batch",
                    "+card_buffers_min_kb",
                    "+port_constants",
                    "+thin",
                    "+join_parts",
                    "+async_submit",
                    "+recording_threads",
                    "+lighting_parts",
                    "+bake_flush_narrow",
                ],
            ),
            ("look.section.title_fixes", &["+rain_range", "+record_guard", "+skip_title_asserts"]),
        ],
    ),
];

/// The section of KEY BINDINGS (Clancy's): a row per control of
/// `mouse::CONTROLS`, filled in by [`fill_bindings`].
const BINDINGS: &str = "look.section.bindings";

/// CONTROLLER BINDINGS: FIND A BUTTON, then a row per pad button
/// (`bindings::BUTTONS`), filled in by [`fill_pad_bindings`].
const PAD_BINDINGS: &str = "look.section.pad_bindings";
/// The Controls page's first section: Import controls and Export controls (key bindings and
/// the controller's bindings and macros only), filled in by [`fill_share_controls`].
const SHARE_CONTROLS: &str = "look.section.share_controls";

fn fill_share_controls(tabs: &mut [Tab]) {
    for section in tabs.iter_mut().flat_map(|t| t.sections.iter_mut()).filter(|s| s.title == SHARE_CONTROLS) {
        section.items = vec![Item::ImportControls, Item::ExportControls];
    }
}

/// The Trainer tab's one section: the cards (a section each) and Don't tempt me; or, with a
/// section's page open, its rows under the section's name.
const TRAINER_OPTIONS: &str = "trainer.section.options";

fn trainer_rows() -> Vec<Item> {
    match super::trainer::page() {
        None => (0..=super::trainer::BOUND).map(Item::TrainerFold).chain(std::iter::once(Item::TrainerTempt)).collect(),
        Some(k) if super::trainer::is_spawn(k) => (0..super::trainer::vehicle_classes()).map(Item::TrainerVehicle).collect(),
        Some(k) if super::trainer::is_weapons(k) => super::trainer::weapon_classes()
            .chain(std::iter::once(super::trainer::loadout_row()))
            .map(Item::TrainerVehicle)
            .chain(super::trainer::fold_items(k).into_iter().map(Item::Trainer))
            .collect(),
        Some(k) => super::trainer::fold_items(k).into_iter().map(Item::Trainer).collect(),
    }
}

fn fill_pad_bindings(tabs: &mut [Tab]) {
    for section in tabs.iter_mut().flat_map(|t| t.sections.iter_mut()).filter(|s| s.title == PAD_BINDINGS) {
        section.items = std::iter::once(Item::PadFind).chain((0..bindings::BUTTONS.len()).map(Item::PadBind)).collect();
    }
}

/// How long FIND A BUTTON waits for a press.
const FIND_FOR: std::time::Duration = std::time::Duration::from_secs(10);

/// A pad button's name in the language shown.
fn pad_button_name(i: usize) -> String {
    t(&format!("look.padbind.button.{}", bindings::BUTTONS[i].key)).to_owned()
}

/// An action's name in the language shown.
fn pad_action_name(a: Action) -> String {
    match a {
        Action::Title => t("look.padbind.action.default").to_owned(),
        Action::Off => t("look.padbind.action.none").to_owned(),
        Action::Menu => t("look.padbind.action.menu").to_owned(),
        Action::StatsPanel => t("look.padbind.action.stats_panel").to_owned(),
        Action::FirstPerson => t("look.padbind.action.first_person").to_owned(),
        Action::Screenshot => t("look.padbind.action.screenshot").to_owned(),
        Action::Macro(m) => crate::panels::f1::base::core::i18n::format("look.padbind.action.macro", &[&(m + 1)]),
        Action::Pad(bit) => {
            let name = bindings::BUTTONS.iter().position(|b| b.bit == bit).map(pad_button_name).unwrap_or_default();
            crate::panels::f1::base::core::i18n::format("look.padbind.action.pad", &[&name])
        }
        Action::Trainer(k) => {
            let name = trainer_option(k).map_or_else(|| k.to_owned(), super::trainer::label);
            crate::panels::f1::base::core::i18n::format("look.padbind.action.trainer", &[&name])
        }
    }
}

/// Which of the trainer's options has that name.
fn trainer_option(key: &str) -> Option<usize> {
    crate::panels::f1::base::trainer::action_index(key)
}

/// The action that runs option `i`.
fn trainer_action(i: usize) -> Action {
    Action::Trainer(crate::panels::f1::base::trainer::ACTIONS[i].key)
}

/// Whether a pad's button, or some held together, run option `i`.
pub(super) fn has_pad_hotkey(i: usize) -> bool {
    !bindings::combos_of(trainer_action(i)).is_empty()
}

/// The index in `bindings::ACTIONS` of what button `i` is bound to.
fn pad_action_index(i: usize) -> usize {
    let now = bindings::binding(i);
    bindings::ACTIONS.iter().position(|&a| a == now).unwrap_or(0)
}

/// Button `i` bound to `bindings::ACTIONS[to]`: at once, and kept in `settings.ini`.
fn set_pad_binding(s: &mut State, i: usize, to: usize) {
    let Some(&action) = bindings::ACTIONS.get(to) else { return };
    if bindings::binding(i) == action || !super::file_again(s) {
        return;
    }
    bindings::set_binding(i, action);
    s.file.set_in(&bindings::key_of(i), &action.text(), bindings::SECTION);
    match super::save(&s.path, &s.file.text()) {
        Ok(()) => tracing::info!(
            "settings       menu: controller {} -> {} ({})",
            bindings::key_of(i),
            action.text(),
            s.path.display()
        ),
        Err(e) => s.menu.note = Some(crate::panels::f1::base::core::i18n::format("look.padbind.not_saved", &[&e])),
    }
}

/// Option `i`'s hotkeys as its row shows them: its pad combinations, then its key.
fn hotkey_shown(i: usize, playstation: bool) -> String {
    let pad = bindings::combos_of(trainer_action(i)).into_iter().map(|c| c.shown(playstation));
    let key = Some(crate::panels::f1::base::trainer::key(i)).filter(|&k| k != 0).map(|k| super::trainer::key_name(k).to_uppercase());
    pad.chain(key).collect::<Vec<_>>().join("  /  ")
}

/// What a hotkey is shown as.
fn hotkey_name(h: Hotkey) -> String {
    match h {
        Hotkey::Pad(c) => c.shown(crate::panels::f1::base::modules::gameinput::playstation_pad_present()),
        Hotkey::Key(k) => super::trainer::key_name(k),
    }
}

/// Clancy's own keys: the menus and panels they open, never a trainer key.
const CLANCYS_KEYS: [u8; 10] = [0x1B, 0x70, 0x71, 0x72, 0x73, 0x76, 0x78, 0x79, 0x7A, 0x7B];

/// Who has `h` now, but option `i` (a locale-ready name), or why it cannot be had (`Err`).
fn hotkey_owner(h: Hotkey, i: usize) -> Result<Option<String>, String> {
    match h {
        Hotkey::Pad(c) => {
            if let Some(why) = bindings::refusal(c) {
                return Err(t(why).to_owned());
            }
            Ok(match bindings::bound_at(c) {
                Action::Title => None,
                Action::Trainer(k) if trainer_option(k) == Some(i) => None,
                Action::Trainer(k) => trainer_option(k).map(super::trainer::label),
                other => Some(pad_action_name(other)),
            })
        }
        Hotkey::Key(k) if k & 0xFF00 == 0 && CLANCYS_KEYS.contains(&(k as u8)) => Err(t("trainer.combo.clancy_key").to_owned()),
        Hotkey::Key(k) => Ok(crate::panels::f1::base::trainer::key_owner(k, i).map(super::trainer::label)),
    }
}

/// The Trainer tab's Set hotkey for option `i` (Triangle / Y, F or H on its row).
pub(super) fn start_capture(s: &mut State, i: usize) {
    s.menu.look.capture =
        Some(Capture { option: i, since: std::time::Instant::now(), wait: true, pad: 0, keys: Vec::new(), replace: None });
    // The menu's own pad bindings do not act while it listens.
    bindings::finding(true);
    s.menu.note = Some(crate::panels::f1::base::core::i18n::format("trainer.hotkey.prompt", &[&super::trainer::label(i)]));
}

fn stop_capture(s: &mut State, note: String) {
    s.menu.look.capture = None;
    bindings::finding(false);
    s.menu.note = Some(note);
}

/// Option `i`'s pad combinations all unbound (in force and in the file).
fn clear_pad_hotkeys(s: &mut State, i: usize) -> bool {
    if !super::file_again(s) {
        return false;
    }
    for c in bindings::combos_of(trainer_action(i)) {
        bindings::set(c, Action::Title);
        s.file.set_in(&c.key(), "default", bindings::SECTION);
    }
    true
}

/// `h` given to option `i` (its old one of the same kind let go), and saved: the note.
fn bind_hotkey(s: &mut State, i: usize, h: Hotkey) -> String {
    match h {
        Hotkey::Pad(c) => {
            if !clear_pad_hotkeys(s, i) {
                return s.menu.note.clone().unwrap_or_default();
            }
            let action = trainer_action(i);
            bindings::set(c, action);
            s.file.set_in(&c.key(), &action.text(), bindings::SECTION);
            if let Err(e) = super::save(&s.path, &s.file.text()) {
                return crate::panels::f1::base::core::i18n::format("look.padbind.not_saved", &[&e]);
            }
            tracing::info!("settings       trainer: {} = {}", c.key(), action.text());
        }
        Hotkey::Key(k) => {
            if let Err(e) = super::trainer::bind_key(&s.path, i, k) {
                return e;
            }
        }
    }
    crate::panels::f1::base::core::i18n::format("trainer.hotkey.bound", &[&super::trainer::label(i), &hotkey_name(h)])
}

/// What a poll's newly pressed input asks of Set hotkey.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Nothing,
    Cancel,
    Clear,
    /// A lone title button: it needs a modifier.
    NeedsModifier,
    Set(Hotkey),
}

/// Reads one poll for Set hotkey: `pad` and `keys` held now, `pad_before` and
/// `keys_before` at the last poll (the bits are `bindings::BUTTONS`').
fn capture_step(pad: u32, pad_before: u32, keys: &[u8], keys_before: &[u8]) -> Asked {
    use crate::panels::f1::base::modules::gameinput::bindings::{BUTTONS, MODIFIERS};
    // A key: Esc cancels, Delete or Backspace clears, any other with the Ctrl, Shift, Alt held.
    if let Some(&vk) = keys.iter().find(|&&vk| !keys_before.contains(&vk) && crate::panels::f1::base::trainer::modifier_of(vk) == 0) {
        return match vk {
            0x1B => Asked::Cancel,
            0x2E | 0x08 => Asked::Clear,
            vk => Asked::Set(Hotkey::Key(u16::from(mouse::normalize_rebind_vk(vk)) | crate::panels::f1::base::trainer::modifiers_held(keys, vk))),
        };
    }
    let newly = pad & !pad_before;
    let is_modifier = |b: usize| MODIFIERS.iter().any(|&(m, _)| m == b);
    // The newest press that is no modifier (the touchpad's click over the View it gives).
    let Some(button) = (0..BUTTONS.len()).rev().find(|&b| newly & BUTTONS[b].bit != 0 && !is_modifier(b)) else {
        return Asked::Nothing;
    };
    let held_before = pad & !newly;
    let modifier = MODIFIERS.iter().position(|&(m, _)| held_before & BUTTONS[m].bit != 0);
    let combo = bindings::Combo { modifier, button };
    match (modifier, BUTTONS[button].key) {
        (None, "b") => Asked::Cancel,
        (None, "x") => Asked::Clear,
        _ if modifier.is_none() && bindings::refusal(combo).is_some() => Asked::NeedsModifier,
        _ => Asked::Set(Hotkey::Pad(combo)),
    }
}

/// One poll while Set hotkey listens: none when it does not, else whether the
/// menu is to be drawn again (and the press kept from it).
pub(super) fn capture_poll(s: &mut State, held: u32, raw_vks: &[u8], now: std::time::Instant) -> Option<bool> {
    let c = s.menu.look.capture.clone()?;
    let pad = bindings::raw_held();
    if now.duration_since(c.since) >= CAPTURE_FOR {
        stop_capture(s, t("trainer.hotkey.timeout").to_owned());
        return Some(true);
    }
    if c.wait {
        if pad == 0 && raw_vks.is_empty() && held & (CONFIRM | RESET_ALL) == 0 {
            s.menu.look.capture = Some(Capture { wait: false, pad: 0, keys: Vec::new(), ..c });
        }
        return Some(false);
    }
    let asked = capture_step(pad, c.pad, raw_vks, &c.keys);
    if let Some(live) = s.menu.look.capture.as_mut() {
        live.pad = pad;
        live.keys = raw_vks.to_vec();
    }
    let i = c.option;
    match asked {
        Asked::Nothing => Some(false),
        Asked::Cancel => {
            stop_capture(s, t("trainer.hotkey.cancelled").to_owned());
            Some(true)
        }
        Asked::Clear => {
            let written = clear_pad_hotkeys(s, i).then(|| super::save(&s.path, &s.file.text()).map_err(|e| e.to_string()));
            let note = match written.unwrap_or_else(|| Err(s.menu.note.clone().unwrap_or_default())).and_then(|()| super::trainer::bind_key(&s.path, i, 0)) {
                Ok(()) => crate::panels::f1::base::core::i18n::format("trainer.hotkey.cleared", &[&super::trainer::label(i)]),
                Err(e) => e,
            };
            stop_capture(s, note);
            Some(true)
        }
        Asked::NeedsModifier => {
            s.menu.note = Some(t("trainer.combo.needs_modifier").to_owned());
            Some(true)
        }
        Asked::Set(h) => match hotkey_owner(h, i) {
            Err(why) => {
                s.menu.note = Some(crate::panels::f1::base::core::i18n::format("trainer.hotkey.refused", &[&hotkey_name(h), &why]));
                Some(true)
            }
            Ok(Some(owner)) if c.replace != Some(h) => {
                if let Some(live) = s.menu.look.capture.as_mut() {
                    live.replace = Some(h);
                }
                s.menu.note = Some(crate::panels::f1::base::core::i18n::format("trainer.hotkey.taken", &[&hotkey_name(h), &owner]));
                Some(true)
            }
            Ok(_) => {
                let note = bind_hotkey(s, i, h);
                stop_capture(s, note);
                Some(true)
            }
        },
    }
}

/// H on a trainer option's row: Set hotkey, as Triangle / Y / F.
pub(super) fn hotkey_key(s: &mut State, fresh: &[u8]) -> bool {
    if !fresh.contains(&0x48) || s.menu.look.capture.is_some() || s.menu.look.bar.is_some() || s.menu.look.choosing.is_some() {
        return false;
    }
    let tabs = tabs(s);
    let tab = s.menu.look.tab.min(tabs.len() - 1);
    if tabs[tab].name != TRAINER {
        return false;
    }
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    match list.get(at) {
        Some(&item @ Item::Trainer(i)) if not_ready(s, item).is_none() => {
            start_capture(s, i);
            true
        }
        _ => false,
    }
}

/// Whether MAP CONTROLLER BUTTONS is asking.
pub(super) fn mapping_now(s: &State) -> bool {
    s.menu.look.mapping.is_some()
}

/// MAP CONTROLLER BUTTONS starts: with a generic pad open, it asks for A first.
fn start_mapping(s: &mut State) {
    use crate::panels::f1::base::modules::gameinput::generic_count;
    if generic_count() == 0 {
        s.menu.note = Some(t("look.padmap.no_pad").to_owned());
        return;
    }
    let skip_dpad = crate::panels::f1::base::modules::gameinput::generic_has_hat();
    s.menu.look.mapping = Some(Mapping { step: 0, taken: [0; 20], wait: true, since: std::time::Instant::now(), skip_dpad });
    bindings::finding(true);
    s.menu.note = Some(map_prompt(0));
}

fn map_prompt(step: usize) -> String {
    crate::panels::f1::base::core::i18n::format("look.padmap.prompt", &[&MAP_STEPS[step], &(step + 1)])
}

/// The map's end: kept when anything was taken (`save`), the note given.
fn finish_mapping(s: &mut State, taken: [u16; 20], save: bool) {
    s.menu.look.mapping = None;
    bindings::finding(false);
    if !save || taken.iter().all(|&n| n == 0) {
        s.menu.note = Some(t("look.padmap.cancelled").to_owned());
        return;
    }
    let text = crate::panels::f1::base::modules::gameinput::generic_text_of(&taken);
    tracing::info!("controls       generic pad buttons mapped: {text}");
    s.menu.note = Some(match mouse::set_pad_buttons(Some(&text)) {
        Ok(_) if std::env::var_os("CLANCY_PAD_BUTTONS").is_some() => crate::panels::f1::base::core::i18n::format("look.padmap.env_wins", &[&text]),
        Ok(_) => crate::panels::f1::base::core::i18n::format("look.padmap.done", &[&text]),
        Err(e) => crate::panels::f1::base::core::i18n::format("look.padmap.not_saved", &[&e]),
    });
}

/// One poll while MAP CONTROLLER BUTTONS asks: none when it does not; else whether the
/// menu needs drawing again. Each step waits for everything to be let go, then takes
/// the next generic pad button pressed (one already taken is refused); Backspace, or
/// [`MAP_SKIP_AFTER`] without a press, leaves the step empty; Enter keeps what was
/// taken and ends; Esc ends without keeping anything.
pub(super) fn map_poll(s: &mut State, raw_vks: &[u8], now: std::time::Instant) -> Option<bool> {
    let mut m = s.menu.look.mapping?;
    let pad = crate::panels::f1::base::modules::gameinput::generic_held();
    let step = map_step(&mut m, &pad, raw_vks, now);
    s.menu.look.mapping = Some(m);
    match step {
        MapStep::Waiting => Some(false),
        MapStep::Cancel => {
            finish_mapping(s, m.taken, false);
            Some(true)
        }
        MapStep::Done => {
            finish_mapping(s, m.taken, true);
            Some(true)
        }
        MapStep::Taken(other) => {
            s.menu.note = Some(crate::panels::f1::base::core::i18n::format("look.padmap.taken", &[&MAP_STEPS[other], &MAP_STEPS[m.step]]));
            Some(true)
        }
        MapStep::Next => {
            s.menu.note = Some(map_prompt(m.step));
            Some(true)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum MapStep {
    Waiting,
    Cancel,
    Done,
    /// The button pressed is already the one for that step.
    Taken(usize),
    Next,
}

/// [`map_poll`]'s steps on their own: `pad` the generic buttons held, `keys` the keys.
fn map_step(m: &mut Mapping, pad: &[u16], keys: &[u8], now: std::time::Instant) -> MapStep {
    if keys.contains(&0x1B) {
        return MapStep::Cancel;
    }
    if m.wait {
        if pad.is_empty() && keys.is_empty() {
            m.wait = false;
            m.since = now;
        }
        return MapStep::Waiting;
    }
    if keys.contains(&0x0D) {
        return MapStep::Done;
    }
    let number = if keys.contains(&0x08) || now.duration_since(m.since) >= MAP_SKIP_AFTER {
        0
    } else if let Some(&b) = pad.first() {
        if let Some(other) = m.taken.iter().position(|&n| n == b) {
            m.wait = true;
            return MapStep::Taken(other);
        }
        b
    } else {
        return MapStep::Waiting;
    };
    m.taken[m.step] = number;
    m.step += 1;
    if m.skip_dpad && MAP_DPAD.contains(&m.step) {
        m.step = MAP_DPAD.end;
    }
    m.wait = true;
    m.since = now;
    if m.step >= MAP_STEPS.len() { MapStep::Done } else { MapStep::Next }
}

/// FIND A BUTTON no longer waits (F1 closed, or it found one).
pub(super) fn stop_finding(s: &mut State) {
    s.menu.look.finding = None;
    // MAP CONTROLLER BUTTONS too (F1 closed): nothing is kept.
    s.menu.look.mapping = None;
    // Set hotkey too (F1 closed): nothing is bound.
    s.menu.look.capture = None;
    bindings::finding(false);
}

/// One poll while FIND A BUTTON waits: none when it does not; else whether it is over (a
/// button found, Esc, or [`FIND_FOR`] passed). It waits for everything to be let go, then
/// takes the cursor to the row of the next pad button pressed: the most particular of
/// what is down (the touchpad's click over the View it also gives).
pub(super) fn find_poll(s: &mut State, held: u32, raw_vks: &[u8], now: std::time::Instant) -> Option<bool> {
    let (wait, since) = s.menu.look.finding?;
    let down = bindings::raw_held();
    if raw_vks.contains(&0x1B) || now.duration_since(since) >= FIND_FOR {
        stop_finding(s);
        s.menu.note = Some(t("look.padbind.find.none").to_owned());
        return Some(true);
    }
    if wait {
        if down == 0 && held & CONFIRM == 0 {
            s.menu.look.finding = Some((false, since));
        }
        return Some(false);
    }
    let Some(i) = bindings::BUTTONS.iter().rposition(|b| down & b.bit != 0) else {
        return Some(false);
    };
    stop_finding(s);
    let tabs = tabs(s);
    let found = tabs.iter().enumerate().filter(|(_, tab)| tab.name != QUICK && tab.name != SEARCH).find_map(|(ti, tab)| {
        rows(tab).iter().position(|&item| item == Item::PadBind(i)).map(|ri| (ti, ri))
    });
    if let Some((ti, ri)) = found {
        s.menu.look.tab = ti;
        s.menu.look.row.resize(tabs.len().max(ti + 1), 0);
        s.menu.look.row[ti] = ri;
        s.menu.look.top = None;
        s.menu.look.bar = None;
    }
    s.menu.note = Some(crate::panels::f1::base::core::i18n::format("look.padbind.find.found", &[&pad_button_name(i)]));
    Some(true)
}

/// The rows of KEY BINDINGS' section: the key layout (the classic F10
/// Controls tab's profile), every control the keys and mouse buttons can be
/// put on, then the action that resets them all (its Reset defaults).
fn fill_bindings(tabs: &mut [Tab], profile: mouse::Profile) {
    for section in tabs.iter_mut().flat_map(|t| t.sections.iter_mut()).filter(|s| s.title == BINDINGS) {
        section.items = [Item::Profile, Item::KeybindPresets].into_iter()
            .chain(mouse::CONTROLS.iter().enumerate()
                .filter(|(_, meta)| mouse::supports_binding(profile, meta.key))
                .map(|(i, _)| Item::Bind(i)))
            .chain(std::iter::once(Item::ResetControls))
            .collect();
    }
}

/// The key layouts' names, in `mouse::Profile::ALL`'s order.
fn profile_name(p: mouse::Profile) -> &'static str {
    t(match p {
        mouse::Profile::Clancy => "look.profile.clancy",
        mouse::Profile::Classic => "look.profile.classic",
        mouse::Profile::Modern => "look.profile.modern",
        mouse::Profile::Custom => "look.profile.custom",
    })
}

fn profile_index() -> usize {
    mouse::Profile::ALL.iter().position(|&p| p == mouse::profile()).unwrap_or(0)
}

/// The key layout set (live, kept in `controls.ini`), as the classic tab does.
fn set_profile(s: &mut State, to: usize) {
    let p = mouse::Profile::ALL[to.min(mouse::Profile::ALL.len() - 1)];
    if p == mouse::profile() {
        return;
    }
    match mouse::set_profile(p) {
        Ok(path) => tracing::info!("settings       menu: key layout -> {} ({})", p.as_str(), path.display()),
        Err(e) => s.menu.note = Some(crate::panels::f1::base::core::i18n::format("look.mnk.not_saved", &[&e])),
    }
}

/// Whether MOUSE AND KEYBOARD is fixed by what goes first: `CLANCY_CONTROLS`
/// (pad or mnk) or `CLANCY_MNK`.
fn mnk_fixed() -> Option<&'static str> {
    if mouse::controls_mode() != mouse::ControlsMode::Auto {
        Some("CLANCY_CONTROLS")
    } else if std::env::var_os("CLANCY_MNK").is_some_and(|v| !v.is_empty()) && !super::by_menu("CLANCY_MNK") {
        Some("CLANCY_MNK")
    } else {
        None
    }
}

/// A control's keys as KEY BINDINGS shows them: none in the language shown.
fn binding_shown(control: usize) -> String {
    let shown = mouse::format_binding(mouse::CONTROLS[control].key);
    if shown == "(unbound)" { t("look.bind.none").to_owned() } else { shown }
}

/// The untested options' tabs, by their keys.
const UNTESTED_TABS: [&str; 4] = ["look.tab.quality", "look.tab.shadows", "look.tab.textures", "look.tab.water"];

/// The Clancy tab each group of untested options sits in (as [`UNTESTED_TABS`]): the
/// title's quality settings under Picture, its shadows and water under Lighting, its
/// textures under Memory (where Clancy keeps texture quality), each a section of its own
/// named by the group.
const UNTESTED_INTO: [&str; 4] = ["look.tab.picture", "look.tab.shadows", "look.tab.memory", "look.tab.lighting"];

/// The trainer's tab (`super::trainer`).
const TRAINER: &str = "look.tab.trainer";
const ONLINE: &str = "online.tab";
/// Where what the trainer is based on is kept (`trainer.credit` names it: its licence asks for that where the player sees it).
const TRAINER_BASE: &str = "git.gtahub.st/WorldSmith/WorldSmithTrainerVI";

/// The QUICK tab, first: its first section's rows drawn as cards.
const QUICK: &str = "look.tab.quick";
/// The search's results: a tab after the others, shown while the box is open.
const SEARCH: &str = "look.tab.search";
/// The results' section (its heading says how many match).
const RESULTS: &str = "look.section.results";

fn untested_tab(key: &str) -> usize {
    if key.contains("shadow") || key.starts_with("rt_") {
        1
    } else if key.starts_with("water") || key.starts_with("volumetrics") {
        3
    } else if key.starts_with("tex_")
        || key.contains("lod")
        || key.contains("texture")
        || key.contains("mip")
        || key.contains("cull")
        || key.contains("decoration")
        || key == "object_detail_distance"
    {
        2
    } else {
        0
    }
}

/// The tabs with the options there are, every option in one of them.
fn tabs(s: &State) -> Vec<Tab> {
    let find = |key: &str| s.opts.iter().position(|o| o.def.key == key);
    let mut placed = vec![false; s.opts.len()];
    let mut tabs: Vec<Tab> = LAYOUT
        .iter()
        .map(|(name, sections)| Tab {
            name,
            sections: sections
                .iter()
                .map(|(title, keys)| Section {
                    title,
                    items: keys
                        .iter()
                        .filter_map(|&k| {
                            if k == "*see" {
                                return Some(Item::See);
                            }
                            if k == "*text" {
                                return Some(Item::Text);
                            }
                            if k == "*fetch" {
                                return lacks(s).map(|files| Item::Restart(files.restart()));
                            }
                            if k == "*heap" {
                                return Some(Item::Heap);
                            }
                            if let Some(item) = tools_item(k) {
                                return Some(item);
                            }
                            if k == "*keyboard_driving" {
                                return Some(Item::KeyboardDriving);
                            }
                            if k == "*mnk" {
                                return Some(Item::Mnk);
                            }
                            if k == "*pad_map" {
                                return Some(Item::PadMap);
                            }
                            if let Some(key) = k.strip_prefix('+') {
                                if key == "ultrawide_scale" && !crate::engine::budget::wide() {
                                    return None;
                                }
                                return super::extra::start(key).map(Item::Start);
                            }
                            if k == "*console" {
                                return Some(Item::Console);
                            }
                            // Tested options, and an untested one a section names (it then
                            // leaves the untested group).
                            let o = find(k).filter(|&o| matches!(s.opts[o].def.page, Page::Picture | Page::Untested))?;
                            placed[o] = true;
                            // The native wide plane replaces the two corner-only radar controls.
                            if matches!(k, "hud_placement" | "hud_scale") && crate::engine::budget::wide() {
                                return None;
                            }
                            Some(Item::Opt(o))
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    let after_picture = tabs.iter().position(|t| t.name == "look.tab.picture").map_or(1, |i| i+1);
    if neural::for_this_card() {
        let items = neural::rows().map(Item::Neural).collect();
        tabs.insert(after_picture, Tab { name: "DLSS 5", sections: vec![Section { title: "neural.section", items }] });
    }
    // The trainer's tab, after Controls (`super::trainer`).
    let after_controls = tabs.iter().position(|t| t.name == "look.tab.controls").map_or(tabs.len(), |i| i + 1);
    // Don't tempt me: no Trainer tab.
    if !crate::panels::f1::base::trainer::locked() {
        let title = super::trainer::page().map_or(TRAINER_OPTIONS, super::trainer::section_key);
        tabs.insert(after_controls, Tab { name: TRAINER, sections: vec![Section { title, items: trainer_rows() }] });
    }
    fill_bindings(&mut tabs, mouse::profile());
    fill_pad_bindings(&mut tabs);
    // Controls was a mile long: Input mode Controller leaves out the keyboard's and mouse's
    // sections, Keyboard and mouse the controller's; Auto leaves out the keyboard's while a
    // pad is in hand. Search finds them all (anth_iv, 12-17).
    if s.menu.look.search.is_none() {
        // (Rows that can never do anything in this program are only found by looking for them.)
        for tab in &mut tabs {
            for sec in &mut tab.sections {
                sec.items.retain(|&item| !super::base::ready::left_out(item) && !another_makers(s, item));
            }
            tab.sections.retain(|sec| !sec.items.is_empty() || sec.title == SHARE_CONTROLS);
        }
        let mode = menu::value(s, "controls").or_else(|| std::env::var("CLANCY_CONTROLS").ok()).unwrap_or_default();
        let (no_keys, no_pad) = match mode.trim() {
            "pad" | "dualsense" => (true, false),
            "mnk" => (false, true),
            _ => (s.menu.look.pad, false),
        };
        if let Some(controls) = tabs.iter_mut().find(|t| t.name == "look.tab.controls") {
            controls.sections.retain(|sec| {
                let keys = matches!(sec.title, BINDINGS | "look.section.mouse" | "look.section.key_strength" | "look.section.binding_options");
                let pad = matches!(sec.title, PAD_BINDINGS | "look.section.pad" | "look.section.vibration");
                !(keys && no_keys || pad && no_pad)
            });
        }
    }
    fill_share_controls(&mut tabs);
    // Tested options this layout does not name: under "Other" in the first tab.
    let other: Vec<Item> = (0..s.opts.len())
        .filter(|&o| !placed[o] && s.opts[o].def.page == Page::Picture)
        .map(Item::Opt)
        .collect();
    if let Some(picture) = tabs.iter_mut().find(|t| t.name == "look.tab.picture") {
        picture.sections.push(Section { title: "look.section.other", items: other });
    }
    let mut untested: Vec<Vec<Item>> = vec![Vec::new(); UNTESTED_TABS.len()];
    for (o, opt) in s.opts.iter().enumerate() {
        if opt.def.page == Page::Untested && !placed[o] {
            untested[untested_tab(opt.def.key)].push(Item::Opt(o));
        }
    }
    for ((title, into), items) in UNTESTED_TABS.iter().zip(UNTESTED_INTO).zip(untested) {
        match tabs.iter_mut().find(|t| t.name == into) {
            Some(tab) => tab.sections.push(Section { title, items }),
            None => tabs.push(Tab { name: title, sections: vec![Section { title, items }] }),
        }
    }
    for t in &mut tabs {
        t.sections.retain(|s| !s.items.is_empty());
    }
    tabs.retain(|t| !t.sections.is_empty());
    if !s.menu.look.expert {
        // Preserve each section and its settings, including dynamically populated bindings.
        let mut pages: Vec<Tab> = Vec::new();
        for page in tabs {
            let name = match page.name {
                "look.tab.effects" | "look.tab.lighting" | "look.tab.shadows"
                | "look.tab.frames" | "look.tab.memory" => "look.tab.picture",
                "look.tab.stats" => "look.tab.display",
                "look.tab.tools" => "look.tab.advanced",
                other => other,
            };
            if let Some(group) = pages.iter_mut().find(|g| g.name == name) {
                group.sections.extend(page.sections);
            } else {
                pages.push(Tab { name, sections: page.sections });
            }
        }
        let order = [QUICK, "look.tab.picture", "DLSS 5", "look.tab.controls", "look.tab.display", "look.tab.advanced", TRAINER, ONLINE];
        pages.sort_by_key(|p| order.iter().position(|&k| k == p.name).unwrap_or(order.len()));
        tabs = pages;
    }
    // Search keeps the full catalog. Outside search, keep specialized controls in Expert.
    if !s.menu.look.expert && s.menu.look.search.is_none() {
        for page in &mut tabs {
            if page.name == "look.tab.controls" {
                for section in &mut page.sections {
                    section.items.retain(|i| !matches!(*i, Item::Start(n) if super::extra::FINE.contains(&super::extra::STARTS[n].key)));
                }
            }
            if !matches!(page.name,"look.tab.picture"|"look.tab.advanced"|"DLSS 5") {continue}
            for section in &mut page.sections {
                section.items.retain(|i|match *i {
                    Item::Opt(o)=>simple(s.opts[o].def.key)&&!unused(s,&s.opts[o]),
                    Item::Start(n)=>matches!(super::extra::STARTS[n].key,
                        "picture_preset"|"aspect_ratio"|"ultrawide"|"ultrawide_scale"|"ray_tracing"|"ray_reconstruction"|"sharpener"|"shadow_lift"
                        // The menu's own layout: never only in Expert, or a column with its
                        // switch out of reach leaves no way back (anth_iv, 12-17).
                        |"menu_layout")
                        // (Without it such a card makes no DLSS frames, or 2x at the most.)
                        || super::extra::STARTS[n].key == "mfg_unlocker" && crate::render::mfg::is_for_this_card(),
                    Item::Neural(_)=>true,
                    Item::Heap=>false,
                    _=>true,
                });
            }
            page.sections.retain(|sec|!sec.items.is_empty());
            if page.sections.is_empty(){page.sections.push(Section{title:"look.section.presets",items:vec![Item::Text,Item::See]});}
        }
    }
    // QUICK's second part: the rows changed this session that are not cards already.
    if let Some(quick) = tabs.iter_mut().find(|t| t.name == QUICK) {
        if let Some(first) = quick.sections.first_mut() {
            if neural::for_this_card() {
                first.items.insert(7.min(first.items.len()), Item::Neural("enabled"));
            }
        }
        let cards: Vec<Item> = quick.sections.first().map(|s| s.items.clone()).unwrap_or_default();
        let pinned:Vec<_>=studio::pins(s).iter().copied().filter(|i|!cards.contains(i)).collect();
        if !pinned.is_empty(){quick.sections.push(Section{title:"look.simple.favorites",items:pinned.clone()});}
        let recent: Vec<Item> = RECENT.lock().unwrap_or_else(|e| e.into_inner()).iter().copied().filter(|i| !cards.contains(i) && !pinned.contains(i)).collect();
        if !recent.is_empty() {
            quick.sections.push(Section { title: "look.section.recent", items: recent });
        }
    }
    // The search's results: every row whose name has all the words typed, once, in the
    // order of the tabs (not QUICK's copies). The English names count too: a language typed
    // through an input method (Chinese, Japanese, Korean) reaches the box as plain letters.
    if let Some(words) = &s.menu.look.search {
        let words: Vec<String> = words.split_whitespace().map(str::to_lowercase).collect();
        let mut found: Vec<Item> = Vec::new();
        for t in tabs.iter().filter(|t| t.name != QUICK) {
            for section in &t.sections {
                for &item in &section.items {
                    if !found.contains(&item) && named(&words, || format!("{} {}", label_of(s, item), t_section(section.title))) {
                        found.push(item);
                    }
                }
            }
        }
        // The trainer's options too, their section's page open or not: by name, section and hotkey.
        for (i, d) in crate::panels::f1::base::trainer::ACTIONS.iter().enumerate().filter(|&(i, _)| !crate::panels::f1::base::trainer::locked() && !crate::panels::f1::base::trainer::in_group(i)) {
            let name = || format!("{} {} {}", super::trainer::label(i), t(d.section.locale_key()), hotkey_shown(i, false));
            if !found.contains(&Item::Trainer(i)) && named(&words, name) {
                found.push(Item::Trainer(i));
            }
        }
        tabs.push(Tab { name: SEARCH, sections: vec![Section { title: RESULTS, items: found }] });
    }
    tabs
}

/// Whether the search's `words` (small letters) are all in `name`, in the language shown or
/// all in English; no words, no match.
fn named(words: &[String], name: impl Fn() -> String) -> bool {
    use crate::panels::f1::base::core::i18n;
    let has = |name: String| {
        let name = name.to_lowercase();
        words.iter().all(|w| name.contains(w.as_str()))
    };
    !words.is_empty() && (has(name()) || (i18n::language() != "en" && has(i18n::in_english(&name))))
}

/// The letter a key puts in the search box: the keyboard layout's own where it is a letter
/// or a digit (Cyrillic, umlauts), else the key's plain one.
fn search_letter(vk: u8) -> Option<char> {
    let plain = match vk {
        0x30..=0x39 | 0x41..=0x5A => Some((vk as char).to_ascii_lowercase()),
        0x60..=0x69 => Some((b'0' + (vk - 0x60)) as char),
        0x20 => Some(' '),
        0xBD | 0x6D => Some('-'),
        _ => None,
    };
    let own = if matches!(vk, 0x41..=0x5A | 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2) { textbox::typed(vk) } else { None };
    own.filter(|c| c.is_alphanumeric()).and_then(|c| c.to_lowercase().next()).or(plain)
}

/// A section's heading in the language shown (the untested groups are named by tab keys).
fn t_section(title: &'static str) -> &'static str {
    t(title)
}

/// Which page is shown.
#[cfg(test)]
pub(super) fn page_now(s: &State) -> usize {
    s.menu.look.tab
}

/// Whether the settings advisor (or another page of the tools) is open.
#[cfg(test)]
pub(super) fn tools_open(s: &State) -> bool {
    studio::active(s)
}

/// What is in the search box, if it is open.
#[cfg(test)]
pub(super) fn searched(s: &State) -> Option<String> {
    s.menu.look.search.clone()
}

/// The names of the rows the search has found.
#[cfg(test)]
pub(super) fn found(s: &State) -> Vec<String> {
    let all = tabs(s);
    let results = all.iter().find(|tab| tab.name == SEARCH);
    results.iter().flat_map(|tab| &tab.sections).flat_map(|section| &section.items).map(|&item| label_of(s, item)).collect()
}

/// Every row that does nothing here: its page, its name and why.
#[cfg(test)]
pub(super) fn dim_rows(s: &State) -> Vec<(String, String, &'static str)> {
    let of = |tab: &Tab| -> Vec<_> {
        let items = tab.sections.iter().flat_map(|section| &section.items);
        items.filter_map(|&item| Some((t(tab.name).to_owned(), label_of(s, item), not_ready(s, item)?))).collect()
    };
    tabs(s).iter().flat_map(of).collect()
}

/// A row's name as the list shows it (for the search).
fn label_of(s: &State, item: Item) -> String {
    match item {
        Item::Opt(o) => menu::setting_label(s.opts[o].def).to_owned(),
        Item::Start(i) => super::extra::words(super::extra::STARTS[i].key, "label").to_owned(),
        Item::Bind(i) => t(&mouse::name_key(mouse::CONTROLS[i].key)).to_owned(),
        Item::Text => t("look.text.label").to_owned(),
        Item::Neural(k) => neural::label(k),
        Item::Online(r) => online::label(&s.path, r),
        Item::Trainer(i) => super::trainer::label(i),
        Item::TrainerFold(k) => super::trainer::fold_label(k),
        Item::TrainerVehicle(c) => super::trainer::class_label(c),
        Item::TrainerTempt => t("trainer.tempt.label").to_owned(),
        Item::Heap => t("look.heap.label").to_owned(),
        Item::See => t("look.see.label").to_owned(),
        Item::Console => t("look.console.label").to_owned(),
        Item::KeyboardDriving => t("controls.keyboard_driving.label").to_owned(),
        Item::Mnk => t("look.mnk.label").to_owned(),
        Item::Profile => t("look.profile.label").to_owned(),
        Item::ResetControls => t("look.reset_controls.label").to_owned(),
        Item::PadFind => t("look.padbind.find.label").to_owned(),
        Item::PadMap => t("look.padmap.label").to_owned(),
        Item::PadBind(i) => pad_button_name(i),
        Item::Folder(cache) => t(if cache { "look.cache_folder.label" } else { "look.home_folder.label" }).to_owned(),
        item => action_key(item).map(|key| t(&format!("{key}.label")).to_owned()).unwrap_or_default(),
    }
}

/// Whether the search box is open (its letters are not the menu's keys then).
pub(super) fn searching(s: &State) -> bool {
    s.menu.look.search.is_some()
}

/// The keys pressed this poll (down now, not at the last), for the search box: '/' opens
/// it; while open, letters, digits and spaces type, Backspace takes one back and Esc
/// closes it. Whether the menu is to be painted again.
pub(super) fn search_input(s: &mut State, pressed: &[u8]) -> bool {
    if s.menu.look.choosing.is_some() || (s.menu.look.ask_reset || s.menu.look.ask_tempt) || super::tools::list_open() {
        return false;
    }
    let Some(mut words) = s.menu.look.search.clone() else {
        if pressed.iter().any(|&vk| vk == 0xBF || vk == 0x6F) {
            s.menu.look.shortcut = None;
            s.menu.look.search_from = s.menu.look.tab;
            s.menu.look.search = Some(String::new());
            s.menu.look.tab = tabs(s).len() - 1;
            s.menu.look.row.resize(s.menu.look.tab + 1, 0);
            s.menu.look.row[s.menu.look.tab] = 0;
            s.menu.look.top = None;
            return true;
        }
        return false;
    };
    // A tab clicked while searching: the search is left for it.
    let results = tabs(s).len() - 1;
    if s.menu.look.tab != results {
        s.menu.look.search = None;
        return true;
    }
    let mut changed = false;
    for &vk in pressed {
        let typed = match vk {
            0x1B => {
                s.menu.look.search = None;
                s.menu.look.tab = s.menu.look.search_from;
                s.menu.look.top = None;
                return true;
            }
            0x08 => {
                changed |= words.pop().is_some();
                continue;
            }
            _ => match search_letter(vk) {
                Some(c) => c,
                None => continue,
            },
        };
        changed |= into_search(&mut words, typed);
    }
    if changed {
        search_for(s, words);
    }
    changed
}

/// One more letter for the search box, if there is room.
fn into_search(words: &mut String, letter: char) -> bool {
    let room = words.chars().count() < 32;
    if room {
        words.push(letter);
    }
    room
}

/// The search box has these words now: its first result is picked.
fn search_for(s: &mut State, words: String) {
    s.menu.look.search = Some(words);
    let results = tabs(s).len() - 1;
    s.menu.look.tab = results;
    s.menu.look.row.resize(results + 1, 0);
    s.menu.look.row[results] = 0;
    s.menu.look.top = None;
}

/// Words the player's input method (Chinese, Japanese, Korean) has finished: they go into
/// the text box or the search box, whichever is open. Whether the menu is to be painted again.
pub(super) fn typed(s: &mut State, text: &str) -> bool {
    if let Some(tb) = s.menu.look.typing.as_mut() {
        return text.chars().fold(false, |any, c| tb.push(c) | any);
    }
    if s.menu.look.choosing.is_some() || s.menu.look.ask_reset || s.menu.look.ask_tempt || super::tools::list_open() {
        return false;
    }
    let Some(mut words) = s.menu.look.search.clone() else { return false };
    let mut changed = false;
    for c in text.chars().filter(|c| !c.is_control()).flat_map(char::to_lowercase) {
        // (An input method's space is as wide as its letters.)
        changed |= into_search(&mut words, if c.is_whitespace() { ' ' } else { c });
    }
    if changed {
        search_for(s, words);
    }
    changed
}

/// The note of a `STARTS` row this build cannot act on yet (Clancy's feature not in it):
/// shown dimmed, with the note in place of its help; none for a row that works.
/// Lighting rows that do nothing with the ray tracing the menu shows are dimmed too, live:
/// they open as soon as the Ray tracing row is set OFF.
fn waiting(s: &State, i: usize) -> Option<&'static str> {
    let key = super::extra::STARTS[i].key;
    if key == "aspect_ratio" {
        let size = opt_of(s, "resolution").and_then(value_of).map(crate::panels::f1::base::game::settings::size_of);
        return shape_note(size, super::menu::series_s(s), super::extra::current(s, i));
    }
    if key == "ds_speed_limiter" {
        let triggers = super::extra::start("ds_triggers")?;
        let shown = super::extra::STARTS[triggers].values.get(super::extra::shown(s, triggers))?.0;
        return (shown == "0").then_some("look.start.ds_speed_limiter.needs_triggers");
    }
    if super::base::ready::start(key) {
        return None;
    }
    if let Some(why) = not_ready(s, Item::Start(i)) {
        return Some(why);
    }
    if super::advanced::waiting(i) {
        return Some("look.start.waiting");
    }
    let key = super::extra::STARTS[i].key;
    super::extra::not_in_build(key)
        .or_else(|| super::lighting::locked_note(key))
        .or_else(|| super::lighting::rays_note(s, key))
}

/// The note of the Aspect ratio row where it does nothing: the start gives another shape to a chosen 2560x1440 only, and not
/// with the smaller console's settings (`crate::settings`). A row that has another shape stays open, to be put back.
fn shape_note(chosen: Option<(u32, u32)>, small: bool, at: usize) -> Option<&'static str> {
    (at == 0 && (small || chosen != Some((2560, 1440)))).then(|| t(if small { "menu.shape.console" } else { "menu.shape.resolution" }))
}

#[test]
fn another_shape_is_offered_where_the_start_makes_one() {
    assert_eq!(shape_note(Some((2560, 1440)), false, 0), None);
    assert!(shape_note(Some((3840, 1600)), false, 0).is_some());
    assert!(shape_note(None, false, 0).is_some());
    assert!(shape_note(Some((2560, 1440)), true, 0).is_some());
    assert_eq!(shape_note(Some((3840, 1600)), false, 2), None, "a shape kept from before can be put back");
}

/// Clancy's Tools rows by their `LAYOUT` keys.
fn tools_item(key: &str) -> Option<Item> {
    Some(match key {
        "*home_folder" => Item::Folder(false),
        "*cache_folder" => Item::Folder(true),
        // (On the bar too, which the simple view has not and the search does not look at.)
        "*zip_logs" => Item::ZipLogs,
        "*phone_photos" => Item::PhonePhotos,
        "*shot_name" => Item::ShotName,
        // (Else only behind T, Tools, where nobody looks for it and the search does not go.)
        "*benchmark" => Item::Benchmark,
        _ => return None,
    })
}

/// The label, value and help key prefix of a Clancy Tools action.
fn tools_action(item: Item) -> Option<&'static str> {
    Some(match item {
        Item::ResetAll => "look.reset_all",
        Item::ExportSave => "look.export_save",
        Item::ImportSave => "look.import_save",
        Item::ExportControls => "look.share.export_controls",
        Item::ImportControls => "look.share.import_controls",
        Item::KeybindPresets => "look.keybinds",
        Item::AutoDetect => "look.auto",
        Item::ZipLogs => "look.zip_logs",
        Item::PhonePhotos => "look.phone_photos",
        Item::Benchmark => "look.benchmark",
        Item::AddPlayer => "look.add_player",
        Item::SwitchPlayer => "look.switch_player",
        Item::Close => "look.close",
        Item::SaveQuit => "look.save_quit",
        Item::SaveNow => "look.save_now",
        _ => return None,
    })
}

/// The text keys' prefix of anything the menu does (its `.label`, `.value`, `.about`).
fn action_key(item: Item) -> Option<&'static str> {
    match item {
        Item::Export => Some("look.share.export"),
        Item::Import => Some("look.share.import"),
        Item::Restart(key) => Some(key),
        item => tools_action(item),
    }
}

// ---------------------------------------------------------------- the action bar

/// What an entry of a bar menu does: an action (the handler its old button called), or a
/// profile of the list (the one playing, or another to switch to).
#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Run(Item),
    Profile { name: String, playing: bool },
}

/// The bar's menus by name, for the few places one behaves on its own (the Profile menu).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BarMenuId {
    Profile,
    Settings,
    SaveData,
    Shaders,
}

/// A menu of the bar: its trigger's text key, the panel's least width in units (the
/// design's), and its entries in order (`None`: a divider).
struct BarMenuRow {
    id: BarMenuId,
    label: &'static str,
    entries: &'static [Option<Item>],
}

/// The bar's menus, left to right, each a trigger with its menu. Everything about them (the
/// triggers' labels, the menus' entries, the description, Left and Right) is read from
/// here, so a menu is one row (and its label in `locales/`) and an entry is one item of its
/// row. The Profile menu lists the profiles before its own entries ([`entries`]).
const BAR_MENUS: &[BarMenuRow] = &[
    BarMenuRow { id: BarMenuId::Profile, label: "look.bar.profile", entries: &[Some(Item::AddPlayer)] },
    BarMenuRow {
        id: BarMenuId::Settings,
        label: "look.bar.settings",
       
        entries: &[
            Some(Item::Import),
            Some(Item::Export),
            Some(Item::ImportControls),
            Some(Item::ExportControls),
            Some(Item::AutoDetect),
            None,
            Some(Item::ResetAll),
        ],
    },
    BarMenuRow { id: BarMenuId::SaveData, label: "look.bar.save_data", entries: &[Some(Item::ImportSave), Some(Item::ExportSave)] },
    BarMenuRow {
        id: BarMenuId::Shaders,
        label: "look.section.shaders",
       
        entries: &[Some(Item::Restart("look.preload")), Some(Item::Restart("look.clear_shaders"))],
    },
];

/// The save button's chevron menu and its least width: the bar's right group is the
/// design's fixed one, not a row of [`BAR_MENUS`].
const SAVE_MORE: &[Option<Item>] = &[Some(Item::Restart("look.save_restart")), Some(Item::SaveQuit)];

/// The row of [`BAR_MENUS`] a bar place triggers (none for the right group).
fn bar_menu(spot: BarSpot) -> Option<&'static BarMenuRow> {
    match spot {
        BarSpot::Menu(i) => BAR_MENUS.get(i),
        _ => None,
    }
}

/// Whether a bar place is the Profile menu's trigger.
fn is_profile(spot: BarSpot) -> bool {
    bar_menu(spot).is_some_and(|m| m.id == BarMenuId::Profile)
}

/// A bar menu's entries, from the place `from` (`None`: a divider); `profiles` is each
/// profile's name and whether it plays (only the Profile menu lists them, then a divider).
fn entries(from: BarSpot, profiles: &[(String, bool)]) -> Vec<Option<Entry>> {
    let own = match from {
        BarSpot::SaveMore => SAVE_MORE,
        spot => bar_menu(spot).map_or(&[][..], |m| m.entries),
    };
    let own = own.iter().map(|e| e.map(Entry::Run));
    if !is_profile(from) {
        return own.collect();
    }
    let names = profiles.iter().map(|(name, playing)| Some(Entry::Profile { name: name.clone(), playing: *playing }));
    let divider = (!profiles.is_empty()).then_some(None);
    names.chain(divider).chain(own).collect()
}

/// What a place of the bar does at once (none: it opens a menu).
fn spot_item(spot: BarSpot) -> Option<Item> {
    match spot {
        BarSpot::Zip => Some(Item::ZipLogs),
        BarSpot::Close => Some(Item::Close),
        BarSpot::Save => Some(Item::SaveNow),
        _ => None,
    }
}

/// The Profile menu's place on the bar.
fn profile_spot() -> BarSpot {
    BarSpot::Menu(BAR_MENUS.iter().position(|m| m.id == BarMenuId::Profile).unwrap_or(0))
}

/// The simple view's footer, left to right: the profile playing (its menu: switch, add),
/// the save data, the zip of the logs, the tools, Save changes and its chevron (save and restart, save and quit).
fn footer() -> [card::Hit; 6] {
    use card::Hit::{Bar, More};
    [Bar(profile_spot()), Bar(save_data_spot()), Bar(BarSpot::Zip), More, Bar(BarSpot::Save), Bar(BarSpot::SaveMore)]
}

/// The Save data menu's place: in the simple footer too, so importing a save is found
/// without the full bar (Albagon, 12-17).
fn save_data_spot() -> BarSpot {
    BarSpot::Menu(BAR_MENUS.iter().position(|m| m.id == BarMenuId::SaveData).unwrap_or(0))
}

/// Opens a footer menu (Profile, or the save chevron) over the simple view's footer.
fn open_footer_menu(s: &mut State, spot: BarSpot) {
    s.menu.look.choosing = None;
    s.menu.look.shortcut = None;
    s.menu.look.footer_menu = true;
    open_menu(s, spot);
}

/// The menu beside SAVE, with "Save and close game" chosen: one more press closes the game, and its text says what is lost.
pub(super) fn ask_to_quit(s: &mut State) {
    let spot = BarSpot::SaveMore;
    if s.menu.look.expert {
        s.menu.look.choosing = None;
        open_menu(s, spot);
    } else {
        open_footer_menu(s, spot);
    }
    let at = entries_of(spot).iter().position(|e| matches!(e, Some(Entry::Run(Item::SaveQuit))));
    s.menu.look.open = at.map(|at| (spot, at));
}

#[cfg(test)]
pub(super) fn quit_is_chosen(s: &State) -> bool {
    s.menu.look.open.is_some_and(|(from, at)| matches!(entries_of(from).get(at), Some(Some(Entry::Run(Item::SaveQuit)))))
}

/// A footer menu that closed (picked, back, clicked shut): the footer has the focus again
/// on its trigger, and the full bar stays shut.
fn settle_footer(s: &mut State) {
    if s.menu.look.footer_menu && s.menu.look.open.is_none() {
        s.menu.look.footer_menu = false;
        if let Some(spot) = s.menu.look.bar.take() {
            s.menu.look.shortcut = Some(card::Hit::Bar(spot));
        }
    }
}

/// The profiles (`crate::panels::f1::base::profiles`), each one's name and whether it plays: read from the
/// list's file, so only while the Profile menu is open.
fn profiles() -> Vec<(String, bool)> {
    let list = super::tools::profiles_data().map(|data| crate::panels::f1::base::profiles::load(&data)).unwrap_or_default();
    let playing = crate::panels::f1::base::profiles::active().map_or_else(|| crate::panels::f1::base::profiles::MAIN.to_owned(), |p| p.id);
    list.into_iter()
        .map(|p| {
            let on = p.id == playing;
            (p.name, on)
        })
        .collect()
}

/// The entries of the menu open from `from` (the profiles read only for the Profile menu).
fn entries_of(from: BarSpot) -> Vec<Option<Entry>> {
    entries(from, &if is_profile(from) { profiles() } else { Vec::new() })
}

/// What the bar's focus stands for, for the description beside the list and a restart's
/// second press: the entry focused in the open menu, else the place (the Profile trigger is
/// the old SWITCH PROFILE); none for a trigger with nothing of its own.
fn bar_subject(s: &State) -> Option<Item> {
    let spot = s.menu.look.bar?;
    match s.menu.look.open {
        Some((from, at)) => match entries_of(from).get(at)? {
            Some(Entry::Run(item)) => Some(*item),
            Some(Entry::Profile { .. }) => Some(Item::SwitchPlayer),
            None => None,
        },
        None if is_profile(spot) => Some(Item::SwitchPlayer),
        None => spot_item(spot),
    }
}

/// The next entry of `list` after (or, `!down`, before) `at`, round the ends, past dividers.
fn step_entry(list: &[Option<Entry>], at: usize, down: bool) -> usize {
    let n = list.len();
    (1..=n)
        .map(|d| if down { (at + d) % n } else { (at + n - d) % n })
        .find(|&i| list[i].is_some())
        .unwrap_or(at)
}

/// Opens the menu of `spot`, its focus on the profile playing (Profile) or the first entry.
fn open_menu(s: &mut State, spot: BarSpot) {
    let list = entries_of(spot);
    let at = list
        .iter()
        .position(|e| matches!(e, Some(Entry::Profile { playing: true, .. })))
        .or_else(|| list.iter().position(Option::is_some))
        .unwrap_or(0);
    s.menu.look.bar = Some(spot);
    s.menu.look.open = Some((spot, at));
}

/// An entry picked. The menu closes, except where the old button asked for a second press
/// (a restart, switching profile): it stays open for that press, the note saying so.
fn pick(s: &mut State, entry: Option<Entry>, armed: bool) {
    match entry {
        Some(Entry::Profile { playing: true, .. }) => s.menu.look.open = None,
        // Another profile: a restart with it.
        Some(Entry::Profile { name, .. }) => super::tools::switch_player(s, Some(&name)),
        Some(Entry::Run(item)) => {
            if !matches!(item, Item::Restart(_)) || armed {
                s.menu.look.open = None;
            }
            run_action(s, item, armed);
        }
        None => {}
    }
}

/// The files that what is picked for frame generation needs and that are still to be fetched.
fn lacks(s: &State) -> Option<Files> {
    let picked = opt_of(s, "frame_generator").and_then(value_of);
    if picked == Some(2.0) && crate::render::fsr::to_fetch() {
        Some(Files::Amd)
    } else if picked == Some(5.0) && crate::render::xess::to_fetch() {
        Some(Files::Intel)
    } else {
        None
    }
}

/// The restart an entry stands for. Who picks FSR or XeSS and takes the usual one wants its files as well (one player restarted, and had none);
/// once they could not be fetched, the usual one is the usual one again.
fn restart_of(key: &'static str, lacks: Option<Files>, failed: fn(Files) -> bool) -> &'static str {
    match lacks {
        Some(files) if key == "look.save_restart" && !failed(files) => files.restart(),
        _ => key,
    }
}

/// Does what the action's old button did; `armed`: a restart was pressed once already.
fn run_action(s: &mut State, item: Item, armed: bool) {
    if let Some(why) = not_ready(s, item) {
        s.menu.note = Some(why.to_owned());
        return;
    }
    let item = match item {
        Item::Restart(key) => Item::Restart(restart_of(key, lacks(s), Files::failed)),
        other => other,
    };
    match item {
        Item::Export => s.menu.note = Some(super::share::export(s)),
        Item::Import => s.menu.note = Some(super::share::start_import(s)),
        Item::ExportControls => s.menu.note = Some(super::share::export_controls(s)),
        Item::ImportControls => s.menu.note = Some(super::share::start_import_controls(s)),
        Item::Restart(key) if Files::of(key).is_some() && super::extra::fetches() => s.menu.note = Some(t(&format!("{key}.running")).to_owned()),
        Item::Restart(key) if !armed => s.menu.note = Some(t(&format!("{key}.again")).to_owned()),
        Item::Restart(key) => {
            let done = match key {
                key if let Some(files) = Files::of(key) => {
                    super::tools::save_now(s);
                    let begun = super::extra::fetch_and_restart(files);
                    if begun {
                        s.menu.note = Some(t(&format!("{key}.running")).to_owned());
                    }
                    begun
                }
                "look.preload" => super::extra::restart_to_preload(),
                "look.clear_shaders" => super::extra::restart_to_clear_shaders(),
                "look.save_restart" => {
                    super::tools::save_now(s);
                    super::extra::restart()
                }
                _ => super::extra::restart(),
            };
            if !done {
                s.menu.note = Some(t(&format!("{key}.failed")).to_owned());
            }
        }
        Item::ResetAll => super::tools::reset_all(s),
        Item::ExportSave => super::tools::export_save(s),
        Item::ImportSave => super::tools::open_import(s),
        Item::KeybindPresets => super::tools::open_keybinds(),
        Item::AutoDetect => super::tools::run_auto(s),
        Item::ZipLogs => super::tools::zip_logs(s),
        Item::PhonePhotos => super::tools::phone_photos(s),
        Item::Benchmark => {
            // (The page takes the keys: an open search box would have its letters.)
            if s.menu.look.search.take().is_some() {
                s.menu.look.tab = s.menu.look.search_from;
            }
            studio::launch(s, true);
        }
        Item::AddPlayer => super::tools::add_player(s),
        Item::SwitchPlayer => super::tools::switch_player(s, None),
        Item::Close => menu::close(s),
        Item::SaveQuit => super::tools::save_and_quit(s),
        Item::SaveNow => super::tools::save_now(s),
        _ => {}
    }
    if super::tools::list_open() {
        card::forget();
    }
}

/// Into the bar from the list: at its first place going down, at the save button going up
/// (where the old buttons' wrap from the top landed).
fn enter_bar(s: &mut State, up: bool) {
    if !s.menu.look.expert && !searching(s) {
        s.menu.look.shortcut = Some(if up { card::Hit::Bar(BarSpot::Save) } else { card::Hit::More });
        return;
    }
    enter_full_bar(s, up);
}

fn enter_full_bar(s: &mut State, up: bool) {
    s.menu.look.bar = Some(if up { BarSpot::Save } else { BarSpot::order(BAR_MENUS.len())[0] });
    s.menu.look.open = None;
}

/// A press while the bar has the focus. Left and Right move along it, Enter opens a menu or
/// acts, Up goes back to the list's last row and Down to its first (the bar sits between
/// them, as the old buttons did), back closes the settings. With a menu open, Up and Down
/// move in it, Enter picks, and back (Esc, the pad's B) closes only the menu.
fn bar_act(s: &mut State, act: u32, armed: bool, rows: usize, tabs: usize) {
    let Some(spot) = s.menu.look.bar else { return };
    if let Some((from, at)) = s.menu.look.open {
        let list = entries_of(from);
        if act & BACK != 0 {
            s.menu.look.open = None;
        } else if act & (UP | DOWN) != 0 {
            s.menu.look.open = Some((from, step_entry(&list, at, act & DOWN != 0)));
        } else if act & CONFIRM != 0 {
            pick(s, list.get(at).cloned().flatten(), armed);
        }
        return;
    }
    let order = BarSpot::order(BAR_MENUS.len());
    let place = order.iter().position(|&b| b == spot).unwrap_or(0);
    let tab = s.menu.look.tab;
    if act & LEFT != 0 {
        s.menu.look.bar = Some(order[place.saturating_sub(1)]);
    } else if act & RIGHT != 0 {
        s.menu.look.bar = Some(order[(place + 1).min(order.len() - 1)]);
    } else if act & (UP | DOWN) != 0 {
        s.menu.look.bar = None;
        s.menu.look.row[tab] = if act & UP != 0 { rows.saturating_sub(1) } else { 0 };
    } else if act & CONFIRM != 0 {
        match spot_item(spot) {
            Some(item) => run_action(s, item, armed),
            None => open_menu(s, spot),
        }
    } else if act & PREV_PAGE != 0 {
        s.menu.look.tab = (tab + tabs - 1) % tabs;
    } else if act & NEXT_PAGE != 0 {
        s.menu.look.tab = (tab + 1) % tabs;
    } else if act & RESET_ALL != 0 {
        s.menu.look.ask_reset = true;
    } else if act & BACK != 0 {
        menu::close(s);
    }
}

/// The bar as the painter takes it: its labels in the language shown, the focus, the menu.
fn action_bar(s: &State, chinese: bool) -> card::ActionBar {
    let open = s.menu.look.open.map(|(from, focus)| {
        let list = entries_of(from);
        card::BarMenu {
            from,
            header: is_profile(from).then(|| upper(t("look.switch_player.label"), chinese)),
            lines: list
                .iter()
                .map(entry_line)
                .collect(),
            focus: Some(focus),
        }
    });
    // The name of the profile playing (the list is read only when no run said one).
    let playing = crate::panels::f1::base::profiles::active()
        .map(|p| p.name)
        .or_else(|| profiles().into_iter().find(|p| p.1).map(|p| p.0))
        .unwrap_or_default();
    card::ActionBar {
        // The Profile trigger is its word, then the name playing; the others their label.
        menus: BAR_MENUS
            .iter()
            .map(|m| match m.id {
                BarMenuId::Profile => upper(format!("{} {playing}", t(m.label)).trim_end(), chinese),
                _ => upper(t(m.label), chinese),
            })
            .collect(),
        zip: upper(t("look.zip_logs.label"), chinese),
        tools: upper(t("look.tab.tools"), chinese),
        save: upper(t("look.save_now.label"), chinese),
        focus: s.menu.look.bar,
        open,
    }
}

/// What the menu of a bar's place holds, in a line.
fn held_by(spot: BarSpot) -> String {
    let labels = entries_of(spot).into_iter().filter_map(|e| match entry_line(&e) {
        card::BarLine::Entry { label, .. } => Some(label),
        card::BarLine::Divider => None,
    });
    labels.collect::<Vec<_>>().join(" · ")
}

/// An entry's line, its words as written ("…" after a label that opens a further list).
fn entry_line(entry: &Option<Entry>) -> card::BarLine {
    let (label, hint, look) = match entry {
        None => return card::BarLine::Divider,
        Some(Entry::Profile { name, playing }) => (name.clone(), String::new(), card::EntryLook::Radio(*playing)),
        Some(Entry::Run(item)) => {
            let label = |item| action_key(item).map(|key| t(&format!("{key}.label")).to_owned()).unwrap_or_default();
            match *item {
                Item::AddPlayer => (format!("{}\u{2026}", label(Item::AddPlayer)), String::new(), card::EntryLook::Plain),
                Item::Import => (format!("{}\u{2026}", label(Item::Import)), String::new(), card::EntryLook::Plain),
                Item::ImportSave => (t("look.bar.import_save").to_owned(), t("look.bar.import_save_hint").to_owned(), card::EntryLook::Plain),
                Item::ExportSave => (t("look.bar.export_save").to_owned(), t("look.bar.export_save_hint").to_owned(), card::EntryLook::Plain),
                Item::ResetAll => (label(Item::ResetAll), String::new(), card::EntryLook::Warn),
                item => (label(item), String::new(), card::EntryLook::Plain),
            }
        }
    };
    card::BarLine::Entry { label, hint, look }
}

/// A bar place's name, for the description while it has the focus (the chevron's is the
/// save button's).
fn spot_label(spot: BarSpot) -> String {
    t(bar_menu(spot).map_or("look.save_now.label", |m| m.label)).to_owned()
}

fn rows(tab: &Tab) -> Vec<Item> {
    tab.sections.iter().flat_map(|s| s.items.iter().copied()).collect()
}

fn t(key: &str) -> &str {
    if key == "DLSS 5" { return key; }
    crate::panels::f1::base::core::i18n::text(key)
}

/// How many values a row has and the index of the one it has, in the order
/// the help lists them; none for a row whose value is not chosen here.
fn values_of(s: &State, item: &Item) -> Option<(usize, usize)> {
    if not_ready(s, *item).is_some() {
        return None;
    }
    match *item {
        Item::Neural(k) => {
            let r = neural::row(k);
            Some((r.values.len(), r.at))
        }
        Item::Trainer(i) if super::trainer::is_toggle(i) => Some((2, usize::from(crate::panels::f1::base::trainer::is_on(i)))),
        Item::Opt(o) if s.opts[o].env.is_none() => Some((entries_of_opt(&s.opts[o]), menu::index(s.opts[o].wanted))),
        Item::Text => Some((TEXTS.len(), TEXTS.iter().position(|t| t.0 == text_size(s).0).unwrap_or(TEXT_DEFAULT))),
        Item::Heap => {
            let now = super::extra::asked().or(super::extra::heap().flatten());
            Some((super::extra::HEAPS.len(), super::extra::HEAPS.iter().position(|&mb| Some(mb) == now).unwrap_or(0)))
        }
        // (PRESETS is stepped and applied by its own keys.)
        Item::Start(i) if super::picture::is_preset(i) => None,
        Item::Start(i) if !super::extra::fixed(i) && waiting(s, i).is_none() => Some((super::extra::STARTS[i].values.len(), super::picture::current(s, i))),
        Item::See => Some((menu::SEES.len(), menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(0))),
        Item::Console if !menu::console_fixed() => Some((2, usize::from(menu::series_s(s)))),
        Item::KeyboardDriving => Some((2, usize::from(mouse::keyboard_driving_wanted()))),
        Item::Folder(cache) if !super::tools::folder_fixed(cache) => {
            let choices = super::tools::folder_choices(cache);
            Some((choices.len(), super::tools::folder_at(cache, &choices)))
        }
        Item::Mnk if mnk_fixed().is_none() => Some((2, usize::from(mouse::live_enabled()))),
        Item::Profile => Some((mouse::Profile::ALL.len(), profile_index())),
        Item::PadBind(i) => Some((bindings::ACTIONS.len(), pad_action_index(i))),
        _ => None,
    }
}

/// [`values_of`] for the list that opens under the row: PRESETS has one too, until left or right has asked for one of them.
fn listed(s: &State, item: &Item) -> Option<(usize, usize)> {
    match *item {
        Item::Start(i) if super::picture::is_preset(i) => {
            let there = super::picture::pending().is_none() && not_ready(s, *item).is_none();
            there.then(|| (super::extra::STARTS[i].values.len(), super::picture::current(s, i)))
        }
        _ => values_of(s, item),
    }
}

/// The row given its value `to`, an index as [`values_of`] counts.
fn set_to(s: &mut State, item: Item, to: usize) {
    match item {
        Item::Neural(k) => {
            s.menu.note = neural::set(&s.path, k, Some(to)).err();
        }
        // Online rows have one value: Enter runs them.
        Item::Online(_) => {}
        Item::TrainerVehicle(c) => {
            super::trainer::pick_vehicle(c, to);
            s.menu.note = Some(super::trainer::spawn_picked(c));
        }
        Item::Trainer(i) => {
            if let Some(note) = super::trainer::set(&s.path, i, to == 1) {
                s.menu.note = Some(note);
            }
        }
        Item::Opt(o) => {
            if menu::index(s.opts[o].wanted) != to {
                menu::change(s, o, menu::pick(to));
            }
        }
        Item::Text => menu::set_value(s, "text", (to != TEXT_DEFAULT).then_some(TEXTS[to].0)),
        Item::Heap => {
            let mb = super::extra::HEAPS[to];
            let now = super::extra::asked().or(super::extra::heap().flatten());
            if Some(mb) != now && !super::extra::set_heap(mb) {
                s.menu.note = Some(t("look.heap.refused").to_owned());
            }
        }
        Item::Start(i) if super::picture::is_preset(i) => super::picture::apply_preset(s, i, to),
        Item::Start(i) => {
            let o = &super::extra::STARTS[i];
            if super::extra::current(s, i) != to
                || super::extra::feedback_strength_value(o)
                    .is_some_and(|now| o.values[to].0.parse::<f32>().ok() != Some(now))
            {
                super::extra::pick(s, i, to);
                super::picture::after_set(o.key, o.values[to].0);
            }
        }
        Item::See => menu::set_see(s, menu::SEES[to]),
        Item::Console => {
            if (to == 1) != menu::series_s(s) {
                menu::switch_console(s);
            }
        }
        Item::KeyboardDriving => menu::set_keyboard_driving(s, to != 0),
        Item::Folder(cache) => {
            let choices = super::tools::folder_choices(cache);
            if let Some((value, _)) = choices.get(to) {
                super::tools::set_folder(s, cache, value);
            }
        }
        Item::Mnk => set_mnk(s, to != 0),
        Item::Profile => set_profile(s, to),
        Item::PadBind(i) => set_pad_binding(s, i, to),
        Item::PadFind
        | Item::PadMap
        | Item::Restart(_)
        | Item::Export
        | Item::Import
        | Item::ResetAll
        | Item::ExportSave
        | Item::ExportControls
        | Item::ImportControls
        | Item::ImportSave
        | Item::KeybindPresets
        | Item::AutoDetect
        | Item::ZipLogs
        | Item::PhonePhotos
        | Item::ShotName
        | Item::Benchmark
        | Item::AddPlayer
        | Item::SwitchPlayer
        | Item::Close
        | Item::SaveQuit
        | Item::SaveNow
        | Item::Bind(_)
        | Item::TrainerFold(_)
        | Item::TrainerTempt
        | Item::ResetControls => {}
    }
}

/// MOUSE AND KEYBOARD set (live, kept in `controls.ini`).
fn set_mnk(s: &mut State, on: bool) {
    if on == mouse::live_enabled() {
        return;
    }
    match mouse::set_live_enabled(on) {
        Ok(path) => tracing::info!("settings       menu: mouse and keyboard -> {} ({})", if on { "on" } else { "off" }, path.display()),
        Err(e) => s.menu.note = Some(crate::panels::f1::base::core::i18n::format("look.mnk.not_saved", &[&e])),
    }
}

/// The mouse on the menu, as Clancy's menu takes it: a click on a tab turns to it, on Q or E
/// turns back or on, on a row picks it and steps its value (back on its `<`), on the bar opens
/// a menu or acts (twice for a restart), on an answer answers; the wheel moves the cursor.
/// True if anything changed.
pub(super) fn mouse(s: &mut State) -> bool {
    // Clicks come from their window messages, each where it landed: the button's state, read
    // once a frame, misses a quick click at the menu's frame rate (it needed a slow "focused"
    // click).
    let clicks = mouse::take_menu_clicks();
    let notches = mouse::take_menu_wheel();
    if menu::rebinding(s).is_some() { return false; }
    // The text box: only its keys take a click.
    if s.menu.look.typing.is_some() {
        let hit_of = |(at, size): mouse::MenuClick| card::painted_output().and_then(|output| client_to_output(at, size, output)).and_then(card::hit_at);
        return first_hit(clicks, hit_of).is_some_and(|hit| {
            click(s, hit);
            true
        });
    }
    let mut changed = false;
    if studio::active(s) && notches != 0 {
        studio::act(s,if notches>0 { UP } else { DOWN });
        return true;
    }
    if notches != 0 {
        if s.menu.look.choosing.is_some() || (s.menu.look.ask_reset || s.menu.look.ask_tempt) {
            // A value list or the question: the wheel steps through it.
            let act = if notches > 0 { UP } else { DOWN };
            for _ in 0..notches.unsigned_abs().min(8) {
                act_on(s, act);
            }
        } else {
            // The wheel scrolls the page, three rows a notch; the selection stays.
            let (tab, top, total, shown) = settle_top(s);
            let most = total.saturating_sub(shown) as i64;
            let to = (top as i64 - i64::from(notches) * 3).clamp(0, most) as usize;
            s.menu.look.top = Some((tab, to, true));
        }
        changed = true;
    }
    let point = cursor_on_output();
    if hover(s, point) {
        changed = true;
    }
    let hit_of = |(at, size): mouse::MenuClick| card::painted_output().and_then(|output| client_to_output(at, size, output)).and_then(card::hit_at);
    if let Some(hit) = first_hit(clicks, hit_of) {
        click(s, hit);
        changed = true;
    }
    settle_top(s);
    changed
}

/// The one click a menu frame takes: the first of its clicks that lands on something. The
/// click places are those of the last painted menu, and a click that lands changes the menu
/// (another tab, a value list, the question), which is painted again only at the next present.
/// A second click tested against the old places would hit what was there before, such as a
/// row of the old tab, and change a setting on the new one. So the rest are dropped.
fn first_hit(clicks: Vec<mouse::MenuClick>, hit_of: impl Fn(mouse::MenuClick) -> Option<card::Hit>) -> Option<card::Hit> {
    clicks.into_iter().find_map(hit_of)
}

/// The place among the tab's rows of line `row` of the painted list: the lines before it that
/// are rows.
fn row_item(s: &State, row: usize) -> usize {
    let v = view(s);
    v.lines[..row.min(v.lines.len())].iter().filter(|l| !matches!(l, Line::Heading(_))).count()
}

/// The mouse moved to `point` (none: off the box): the row, bar place or open menu's entry
/// under it takes the focus (a row's value left as it is), and the tab under it is lit, as
/// Clancy's menu does on hover. True if anything changed.
fn hover(s: &mut State, point: Option<(u32, u32)>) -> bool {
    if studio::active(s) {return false}
    let hit = point.and_then(card::hit_at);
    let tab = match hit {
        Some(card::Hit::Tab(tab)) => Some(tab),
        _ => None,
    };
    let mut changed = s.menu.look.hover_tab != tab;
    s.menu.look.hover_tab = tab;
    if point == s.menu.look.last_cursor {
        return changed;
    }
    s.menu.look.last_cursor = point;
    if s.menu.look.choosing.is_some() || (s.menu.look.ask_reset || s.menu.look.ask_tempt) {
        return changed;
    }
    // A restart's "press again" stands only where it was said: a new focus drops it.
    match hit {
        // (The rows are the list's: the tab's, which are under it, keep their place.)
        Some(card::Hit::Row { row, .. }) if super::tools::list_open() => {
            let line = row_item(s, row);
            if super::tools::list_point(line) == Some(true) {
                s.menu.note = None;
                changed = true;
            }
        }
        Some(card::Hit::Row { row, .. }) => {
            changed |= s.menu.look.shortcut.take().is_some();
            let item = row_item(s, row);
            let tab = s.menu.look.tab;
            if s.menu.look.row.len() <= tab {
                s.menu.look.row.resize(tab + 1, 0);
            }
            if s.menu.look.row[tab] != item || s.menu.look.bar.is_some() {
                s.menu.look.row[tab] = item;
                s.menu.look.bar = None;
                s.menu.note = None;
                changed = true;
            }
        }
        Some(target @ (card::Hit::Optimize | card::Hit::More | card::Hit::Bar(BarSpot::Zip | BarSpot::Close | BarSpot::Save | BarSpot::SaveMore | BarSpot::Menu(_))))
            if !s.menu.look.expert && s.menu.look.bar.is_none() && !searching(s) => {
                changed |= s.menu.look.shortcut != Some(target);
                s.menu.look.shortcut = Some(target);
            }
        // The bar's places while no menu is open (one open keeps its trigger lit).
        Some(card::Hit::Bar(spot)) if s.menu.look.open.is_none() && s.menu.look.bar != Some(spot) => {
            s.menu.look.bar = Some(spot);
            s.menu.note = None;
            changed = true;
        }
        Some(card::Hit::Entry(line)) => {
            if let Some((from, at)) = s.menu.look.open
                && at != line
            {
                s.menu.look.open = Some((from, line));
                s.menu.note = None;
                changed = true;
            }
        }
        _ => {}
    }
    changed
}

/// Works out the list's first row for the picked row and keeps it (one rule, `card::list_top`,
/// the painter's own: the list stays while the picked row is on it or the bar has the focus,
/// and the wheel's page stays until a key moves the selection). Returns the tab, the first
/// row, the rows in all and the rows shown.
pub(super) fn settle_top(s: &mut State) -> (usize, usize, usize, usize) {
    let v = view(s);
    let tab = v.tab;
    let shown = card::rows_shown();
    let total = v.lines.len();
    let at = (v.picked < total).then_some(v.picked);
    let kept = s.menu.look.top.filter(|&(t, ..)| t == tab).map(|(_, top, free)| (top, free));
    let top = card::list_top(kept, at, total, shown);
    s.menu.look.top = Some((tab, top, kept.is_some_and(|(_, free)| free)));
    (tab, top, total, shown)
}

// Conservative heuristics for a preview, never an automatic change to the user's settings.
fn suggested_tier(height: u32, budget: u64) -> &'static str {
    match budget >> 30 {
        0..=4 => "low",
        5..=7 => "medium",
        12.. if height >= 1440 => "veryhigh",
        8.. if height > 1080 => "high",
        _ => "medium",
    }
}

/// What a click on `hit` does.
/// Flips Expert mode as the header's switch does (a pad's View tap).
pub(super) fn toggle_expert(s: &mut State) {
    click(s, card::Hit::Expert);
}

pub(super) fn click(s: &mut State, hit: card::Hit) {
    click_inner(s, hit);
    settle_footer(s);
}

fn click_inner(s: &mut State, hit: card::Hit) {
    s.menu.look.shortcut = None;
    if studio::active(s){studio::click(s,hit);return}
    if matches!(hit,card::Hit::More|card::Hit::Optimize) && (super::tools::list_open() || searching(s)) {return}
    if super::tools::list_open() && matches!(hit, card::Hit::Expert | card::Hit::Search | card::Hit::Optimize) {
        return;
    }
    match hit {
        card::Hit::Expert => {
            let place = &mut s.menu.look;
            place.expert = !place.expert;
            let expert = place.expert;
            place.tab = 0;
            place.row.clear();
            place.top = None;
            place.search = None;
            place.hover_tab = None;
            place.bar = None;
            place.choosing = None;
            s.menu.note = None;
            // Kept for the next start (read back in `menu::input_with_state`).
            super::menu::set_value(s, "expert_mode", expert.then_some("1"));
        }
        card::Hit::Search => {
            if s.menu.look.search.is_none() {
                s.menu.look.bar = None;
                s.menu.look.choosing = None;
                search_input(s, &[0xBF]);
            }
        }
        card::Hit::More => studio::launch(s,false),
        card::Hit::Optimize => studio::launch(s,true),
        card::Hit::Answer(yes) => act_on(s, if yes { CONFIRM } else { BACK }),
        card::Hit::Key(k) => text_key(s, k),
        card::Hit::Tab(tab) => {
            super::tools::close_list();
            // The tab that is open already: up from its page.
            if s.menu.look.tab == tab && let Some(name) = tabs(s).get(tab).map(|t| t.name) {
                page_up(s, tab, name);
            }
            s.menu.look.tab = tab;
            s.menu.look.choosing = None;
            s.menu.note = None;
        }
        // A line of a list (IMPORT SAVE and its like): as Enter on it.
        card::Hit::Row { row, .. } if super::tools::list_open() => {
            let line = row_item(s, row);
            if super::tools::list_point(line).is_some() {
                act_on(s, CONFIRM);
            }
        }
        card::Hit::Row { row, part } => {
            use card::Part;
            let back = part == Part::Back;
            let item = row_item(s, row);
            let tab = s.menu.look.tab;
            if s.menu.look.row.len() <= tab {
                s.menu.look.row.resize(tab + 1, 0);
            }
            // A restart's "press again" stands only on the row that said it.
            if s.menu.look.row[tab] != item || s.menu.look.bar.is_some() {
                s.menu.note = None;
            }
            s.menu.look.row[tab] = item;
            s.menu.look.bar = None;
            s.menu.look.choosing = None;
            // A trainer option's hotkey slot: Set hotkey.
            let tabs = tabs(s);
            let list = rows(&tabs[tab.min(tabs.len() - 1)]);
            if part == Part::Tag && let Some(&Item::Trainer(i)) = list.get(item) {
                start_capture(s, i);
                return;
            }
            // A trainer section's card, Don't tempt me, a trainer action and a vehicle or a
            // weather (but their back arrow): as Enter.
            if matches!(list.get(item), Some(Item::TrainerFold(_) | Item::TrainerTempt))
                || (!back && matches!(list.get(item), Some(Item::TrainerVehicle(_))))
                || matches!(list.get(item), Some(&Item::Trainer(i))
                    if !super::trainer::is_toggle(i) && !(back && crate::panels::f1::base::trainer::is_list(i)))
            {
                act_on(s, CONFIRM);
                return;
            }
            let is_switch = |item: &Item| matches!(view(s).lines.get(row), Some(Line::Row { control: Control::Switch(_), .. })) && values_of(s, item).is_some();
            match part {
                Part::Back => act_on(s, LEFT),
                Part::On => act_on(s, RIGHT),
                Part::Value if list.get(item).is_some_and(is_switch) => act_on(s, RIGHT),
                Part::Value => act_on(s, CONFIRM),
                Part::Label | Part::Tag => {}
            }
        }
        card::Hit::Choice(at) => {
            if s.menu.look.choosing.is_some() {
                s.menu.look.choosing = Some(at);
                act_on(s, CONFIRM);
            }
        }
        card::Hit::Foot(key) => act_on(s, FOOT[key.min(FOOT.len() - 1)]),
        // A trigger opens its menu and closes it again; another place acts at once.
        card::Hit::Bar(spot) => {
            if s.menu.look.open.is_some_and(|(from, _)| from == spot) {
                s.menu.look.open = None;
                return;
            }
            if s.menu.look.bar != Some(spot) {
                s.menu.note = None;
            }
            if !s.menu.look.expert && s.menu.look.bar.is_none() && !searching(s)
                && matches!(spot, BarSpot::Zip | BarSpot::Close | BarSpot::Save)
            {
                s.menu.look.choosing = None;
                run_action(s, spot_item(spot).unwrap(), false);
                return;
            }
            if !s.menu.look.expert && s.menu.look.bar.is_none() && !searching(s)
                && (spot == BarSpot::SaveMore || is_profile(spot) || spot == save_data_spot())
            {
                open_footer_menu(s, spot);
                return;
            }
            s.menu.look.open = None;
            s.menu.look.bar = Some(spot);
            s.menu.look.choosing = None;
            act_on(s, CONFIRM);
        }
        card::Hit::Entry(line) => {
            if let Some((from, at)) = s.menu.look.open {
                if at != line {
                    s.menu.note = None;
                }
                s.menu.look.open = Some((from, line));
                act_on(s, CONFIRM);
            }
        }
        card::Hit::OffMenu => {
            s.menu.look.open = None;
            s.menu.look.choosing = None;
        }
    }
}

/// Whether the left mouse button is down with one of our windows in front.
pub(super) fn rebind_mouse_down() -> bool {
    left_button_down()
}

fn left_button_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    // SAFETY: a plain key-state query.
    our_window().is_some() && unsafe { GetAsyncKeyState(0x01) } < 0
}

/// Whether the game is silent while another window is in front.
pub(super) fn quiet_behind(on: bool) {
    clancy_native_sound::quiet_behind(on, || our_window().is_some(), super::base::folders::home().map(|home| home.join("quiet-outputs.txt")));
}

/// One of our windows in front, if one is.
pub(super) fn our_window() -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    // SAFETY: plain window queries.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut process = 0;
        GetWindowThreadProcessId(hwnd, &mut process);
        (process == std::process::id()).then_some(hwnd)
    }
}

/// The mouse's place in pixels of the output the menu was painted for, scaled from the
/// window's client area (as Clancy's `client_to_backbuffer`); none outside it.
fn cursor_on_output() -> Option<(u32, u32)> {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetCursorPos};
    let hwnd = our_window()?;
    let output = card::painted_output()?;
    let mut pt = POINT { x: 0, y: 0 };
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: plain cursor and window queries into locals.
    let ok = unsafe { GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 && GetClientRect(hwnd, &mut rect) != 0 };
    ok.then_some(())?;
    client_to_output((pt.x, pt.y), (rect.right - rect.left, rect.bottom - rect.top), output)
}

/// `(cx, cy)` in a client area of `client` scaled to an output of `(width, height)`.
fn client_to_output((cx, cy): (i32, i32), (cw, ch): (i32, i32), (width, height): (u32, u32)) -> Option<(u32, u32)> {
    if cw <= 0 || ch <= 0 || width == 0 || height == 0 || cx < 0 || cy < 0 || cx >= cw || cy >= ch {
        return None;
    }
    let x = (cx as u64 * u64::from(width) / cw as u64) as u32;
    let y = (cy as u64 * u64::from(height) / ch as u64) as u32;
    Some((x.min(width - 1), y.min(height - 1)))
}

/// From a page of the Online or Trainer tab to the one it was opened from; whether `tab` (called `name`) shows such a page.
fn page_up(s: &mut State, tab: usize, name: &str) -> bool {
    let row = if name == ONLINE && let Some(up) = online::parent(online::page()) {
        online::set_page(up);
        0
    } else if name == TRAINER && let Some(k) = super::trainer::page() {
        // (On its card.)
        super::trainer::set_page(None);
        k
    } else {
        return false;
    };
    if s.menu.look.row.len() <= tab {
        s.menu.look.row.resize(tab + 1, 0);
    }
    s.menu.look.row[tab] = row;
    s.menu.look.top = None;
    true
}

/// The new look's share of a press: `act`, the actions pressed or repeating.
pub(super) fn act_on(s: &mut State, act: u32) {
    if studio::active(s){studio::act(s,act);return}
    if act==RESET_ALL && s.menu.look.pad && s.menu.look.tab==0 && s.menu.look.bar.is_none() &&
        !s.menu.look.ask_reset && !s.menu.look.ask_tempt && !super::tools::list_open() && s.menu.look.choosing.is_none(){
        studio::launch(s,false);
        return
    }
    // A key (or a click) moves the selection: the list follows it again.
    if let Some((.., free)) = s.menu.look.top.as_mut() {
        *free = false;
    }
    // Unhandled keys must leave an armed list entry's confirmation visible.
    if super::tools::list_open() {
        if act & (UP | DOWN | CONFIRM | BACK) == 0 {
            return;
        }
        s.menu.note = None;
        if act & (CONFIRM | BACK) != 0 {
            // The page or confirmation prompt must be painted before another click.
            card::forget();
        }
        super::tools::list_act(s, act);
        return;
    }
    let tabs = tabs(s);
    let n = tabs.len();
    s.menu.look.row.resize(n, 0);
    s.menu.look.tab = s.menu.look.tab.min(n - 1);
    let tab = s.menu.look.tab;
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row[tab].min(list.len().saturating_sub(1));
    // A restart (on the bar) or the controls' reset pressed once: its "press again" note stands.
    let subject = if s.menu.look.bar.is_some() { bar_subject(s) } else { list.get(at).copied() };
    let armed = match subject {
        Some(Item::Restart(key)) => {
            let key = restart_of(key, lacks(s), Files::failed);
            s.menu.note.as_deref() == Some(t(&format!("{key}.again")))
        }
        Some(Item::ResetControls) => s.menu.note.as_deref() == Some(t("look.reset_controls.again")),
        _ => false,
    };
    s.menu.note = super::tools::take_zip_note().map(str::to_owned);
    // Don't tempt me? Yes or no, nothing else.
    if s.menu.look.ask_tempt {
        if act & CONFIRM != 0 {
            s.menu.look.ask_tempt = false;
            s.menu.note = super::trainer::lock(&s.path);
            s.menu.look.tab = tab.saturating_sub(1);
        } else if act & BACK != 0 {
            s.menu.look.ask_tempt = false;
        }
        return;
    }
    // Reset the tab? Yes or no, nothing else.
    if s.menu.look.ask_reset {
        if act & CONFIRM != 0 {
            for item in &list {
                if let Item::Opt(o) = *item
                    && s.opts[o].env.is_none()
                {
                    menu::change(s, o, None);
                }
            }
            s.menu.look.ask_reset = false;
        } else if act & BACK != 0 {
            s.menu.look.ask_reset = false;
        }
        return;
    }
    // The header and compact footer use the same action targets as mouse clicks.
    let quick = tabs[tab].name == QUICK && !searching(s);
    if let Some(target) = s.menu.look.shortcut.take() {
        use card::Hit::{Bar, Expert, Optimize};
        let footer = footer();
        if act & CONFIRM != 0 {
            click(s, target);
            // The switch, the zip and the save button keep the focus, so a second press is at hand.
            if matches!(target, Expert | Bar(BarSpot::Zip | BarSpot::Save)) && s.menu.look.bar.is_none() {
                s.menu.look.shortcut = Some(target);
            }
        } else if act & (PREV_PAGE | NEXT_PAGE) != 0 {
            s.menu.look.tab = if act & PREV_PAGE != 0 { (tab+n-1)%n } else { (tab+1)%n };
        } else if act & BACK != 0 {
            // Restore the row that had focus before leaving the list.
        } else if act & UP != 0 {
            // Up from the list's head goes to the Expert switch in the header, and up from
            // the switch to the bar or footer (the old wrap from the top).
            match target {
                Optimize => s.menu.look.shortcut = Some(Expert),
                Expert => enter_bar(s, true),
                _ => s.menu.look.row[tab] = list.len().saturating_sub(1),
            }
        } else if act & DOWN != 0 {
            s.menu.look.row[tab] = 0;
            if target != Optimize && quick {
                s.menu.look.shortcut = Some(Optimize);
            }
        } else {
            let next = footer.iter().position(|&x| x == target).map(|i| {
                if act & LEFT != 0 { footer[i.saturating_sub(1)] }
                else if act & RIGHT != 0 { footer[(i+1).min(footer.len() - 1)] }
                else { target }
            });
            s.menu.look.shortcut = Some(next.unwrap_or(target));
        }
        return;
    }
    if s.menu.look.bar.is_some() {
        // With the focus on the bar too, back leaves such a page before it closes the settings.
        if act & BACK != 0 && s.menu.look.open.is_none() && page_up(s, tab, tabs[tab].name) {
            s.menu.look.bar = None;
            return;
        }
        bar_act(s, act, armed, list.len(), n);
        settle_footer(s);
        return;
    }
    // Choosing from the row's list: up and down move, Enter takes, back leaves.
    if let Some(k) = s.menu.look.choosing {
        let Some((n, _)) = list.get(at).and_then(|i| listed(s, i)) else {
            s.menu.look.choosing = None;
            return;
        };
        if act & UP != 0 {
            s.menu.look.choosing = Some((k + n - 1) % n);
        } else if act & DOWN != 0 {
            s.menu.look.choosing = Some((k + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.look.choosing = None;
            note_recent(list[at]);
            set_to(s, list[at], k);
        } else if act & BACK != 0 {
            s.menu.look.choosing = None;
        }
        return;
    }
    // Back on an Online page or a trainer section's: to the page it was opened from.
    if act & BACK != 0 && page_up(s, tab, tabs[tab].name) {
        return;
    }
    // The bar sits after the last row and before the first: down from the one and up from
    // the other go to it, where the old buttons' wrap went.
    if act & UP != 0 {
        if at == 0 && quick {
            s.menu.look.shortcut = Some(card::Hit::Optimize);
            s.menu.look.top = None;
        } else if at == 0 && !searching(s) {
            // The Expert switch in the header, a pad's only way to it; the bar is one more up.
            s.menu.look.shortcut = Some(card::Hit::Expert);
            s.menu.look.top = None;
        } else if at == 0 {
            enter_bar(s, true);
        } else {
            s.menu.look.row[tab] = at - 1;
        }
    } else if act & DOWN != 0 {
        if at + 1 >= list.len() {
            enter_bar(s, false);
        } else {
            s.menu.look.row[tab] = at + 1;
        }
    } else if act & PREV_PAGE != 0 {
        s.menu.look.tab = (tab + n - 1) % n;
    } else if act & NEXT_PAGE != 0 {
        s.menu.look.tab = (tab + 1) % n;
    } else if act & RESET_ALL != 0 && tabs[tab].name == TRAINER {
        match list.get(at) {
            Some(&item @ Item::Trainer(i)) => match not_ready(s, item) {
                Some(why) => s.menu.note = Some(why.to_owned()),
                None => start_capture(s, i),
            },
            _ => s.menu.note = Some(t("trainer.hotkey.pick").to_owned()),
        }
    } else if act & RESET_ALL != 0 {
        s.menu.look.ask_reset = true;
    } else if act & CONFIRM != 0
        && let Some((n, now)) = list.get(at).and_then(|i| listed(s, i))
        && n > 2
    {
        s.menu.look.choosing = Some(now);
    } else if act & (LEFT | RIGHT | CONFIRM | RESET) != 0 {
        let back = act & LEFT != 0;
        if let Some(&item) = list.get(at) {
            if let Some(why) = not_ready(s, item) {
                s.menu.note = Some(why.to_owned());
                return;
            }
            note_recent(item);
        }
        match list.get(at) {
            Some(&Item::Folder(cache)) => {
                if super::tools::folder_fixed(cache) {
                    s.menu.note = Some(crate::panels::f1::base::core::i18n::format(
                        "look.folder.fixed",
                        &[&if cache { "CLANCY_CACHE_DIR" } else { "CLANCY_HOME" }],
                    ));
                } else {
                    let choices = super::tools::folder_choices(cache);
                    let (n, now) = (choices.len(), super::tools::folder_at(cache, &choices));
                    let to = if act & RESET != 0 { 0 } else if back { (now + n - 1) % n } else { (now + 1) % n };
                    super::tools::set_folder(s, cache, &choices[to].0);
                }
            }
            // The menu's actions are on the bar, not in a tab's rows; one put there would act
            // as on the bar.
            Some(&item @ (Item::Export | Item::Import | Item::Restart(_) | Item::ResetAll | Item::ExportSave | Item::ImportSave | Item::ExportControls | Item::ImportControls | Item::KeybindPresets | Item::AutoDetect | Item::ZipLogs | Item::PhonePhotos | Item::Benchmark | Item::AddPlayer | Item::SwitchPlayer | Item::Close | Item::SaveQuit | Item::SaveNow)) => {
                if act & CONFIRM != 0 {
                    run_action(s, item, armed);
                }
            }
            Some(Item::ShotName) => {
                if act & RESET != 0 {
                    name_shots(s, "");
                } else if act & CONFIRM != 0 {
                    open_text_box(s, textbox::Field::ShotName);
                }
            }
            Some(Item::Text) => {
                let now = TEXTS.iter().position(|t| t.0 == text_size(s).0).unwrap_or(TEXT_DEFAULT);
                let n = TEXTS.len();
                let to = if act & RESET != 0 { TEXT_DEFAULT } else if back { (now + n - 1) % n } else { (now + 1) % n };
                menu::set_value(s, "text", (to != TEXT_DEFAULT).then_some(TEXTS[to].0));
            }
            Some(&Item::Trainer(i)) => {
                if super::trainer::is_toggle(i) {
                    let on = if act & RESET != 0 { false } else { !crate::panels::f1::base::trainer::is_on(i) };
                    s.menu.note = super::trainer::set(&s.path, i, on);
                } else if act & CONFIRM != 0 && crate::panels::f1::base::trainer::is_held_group(i) {
                    // Enter steps a row of switches on, as right does (and saves it).
                    s.menu.note = Some(super::trainer::step(&s.path, i, false));
                } else if act & CONFIRM != 0 {
                    s.menu.note = Some(if super::trainer::is_all_off(i) { super::trainer::all_off(&s.path) } else { super::trainer::run(i) });
                } else if act & RESET == 0 && crate::panels::f1::base::trainer::is_list(i) {
                    // Left and right step through the picks the row lists.
                    s.menu.note = Some(super::trainer::step(&s.path, i, back));
                }
            }
            Some(&Item::TrainerFold(k)) => {
                if act & CONFIRM != 0 {
                    if k == super::trainer::BOUND && super::trainer::fold_items(k).is_empty() {
                        // Nothing to show there yet: how an option gets one.
                        s.menu.note = Some(t("trainer.hotkey.how").to_owned());
                        return;
                    }
                    super::trainer::set_page(Some(k));
                    s.menu.look.row[tab] = 0;
                }
            }
            // Left and right pick a vehicle, Enter spawns it.
            Some(&Item::TrainerVehicle(c)) => {
                if act & CONFIRM != 0 {
                    s.menu.note = Some(super::trainer::spawn_picked(c));
                } else {
                    let (all, at) = super::trainer::class_values(c);
                    let n = all.len().max(1);
                    let to = if act & RESET != 0 { 0 } else if back { (at + n - 1) % n } else { (at + 1) % n };
                    super::trainer::pick_vehicle(c, to);
                }
            }
            Some(Item::TrainerTempt) => {
                if act & RESET == 0 {
                    s.menu.look.ask_tempt = true;
                }
            }
            Some(&Item::Online(r)) => {
                if act & RESET == 0 {
                    let step = if act & CONFIRM != 0 { 0 } else if back { -1 } else { 1 };
                    let page = online::page();
                    match online::run(&s.path, r, step) {
                        online::Done::Note(n) => s.menu.note = (!n.is_empty()).then_some(n),
                        online::Done::Type(f) => open_text_box(s, textbox::Field::Online(f)),
                        online::Done::Quiet => {}
                    }
                    if online::page() != page {
                        s.menu.look.row[tab] = 0;
                        s.menu.look.top = None;
                    }
                }
            }
            Some(&Item::Neural(k)) => {
                let r = neural::row(k);
                let n = r.values.len();
                let to = (act & RESET == 0).then_some((r.at + if back { n - 1 } else { 1 }) % n);
                s.menu.note = neural::set(&s.path, k, to).err();
            }
            Some(Item::Heap) => {
                if act & RESET == 0 {
                    let now = super::extra::asked().or(super::extra::heap().flatten());
                    let to = match now {
                        Some(1024) if !back => 2048,
                        Some(2048) if back => 1024,
                        Some(mb @ (1024 | 2048)) => mb,
                        _ => if back { 2048 } else { 1024 },
                    };
                    if Some(to) != now && !super::extra::set_heap(to) {
                        s.menu.note = Some(t("look.heap.refused").to_owned());
                    }
                }
            }
            Some(&Item::Start(i)) if super::picture::is_preset(i) => {
                if act & RESET != 0 {
                    super::picture::reset_preset(s);
                } else if act & CONFIRM != 0 {
                    let at = super::picture::current(s, i);
                    super::picture::apply_preset(s, i, at);
                } else {
                    super::picture::step_preset(s, i, back);
                }
            }
            Some(&Item::Start(i)) if super::extra::fixed(i) => {
                s.menu.note = Some(t(if super::extra::follows_controller(i) { "look.start.follows_controller" } else { "look.start.fixed" }).to_owned());
            }
            // Clancy's rows this build has no feature for yet: shown, not changed.
            Some(&Item::Start(i)) if waiting(s, i).is_some() => {
                s.menu.note = waiting(s, i).map(|n| t(n).to_owned());
            }
            Some(&Item::Start(i)) => {
                let n = super::extra::STARTS[i].values.len();
                let now = super::extra::current(s, i);
                let default = if super::extra::STARTS[i].key == "vehicle_auto_center"
                    && mouse::profile() == mouse::Profile::Clancy { 2 }
                    else if clancy_native_input::vibration::strength_default(super::extra::STARTS[i].key).is_some() {
                        super::extra::default_of(&super::extra::STARTS[i])
                    } else { 0 };
                let to = if act & RESET != 0 { default } else if back { (now + n - 1) % n } else { (now + 1) % n };
                super::extra::pick(s, i, to);
                let o = &super::extra::STARTS[i];
                super::picture::after_set(o.key, o.values[to].0);
            }
            Some(Item::See) => {
                let now = menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(2);
                let count = menu::SEES.len();
                let to = if act & RESET != 0 {
                    menu::SEE_DEFAULT
                } else {
                    menu::SEES[if back { (now + count - 1) % count } else { (now + 1) % count }]
                };
                menu::set_see(s, to);
            }
            Some(Item::Console) if menu::console_fixed() => {
                s.menu.note = Some(t("look.console.cli").to_owned());
            }
            Some(Item::Console) => {
                if act & RESET == 0 || menu::series_s(s) {
                    menu::switch_console(s);
                }
            }
            Some(Item::KeyboardDriving) => {
                let now = usize::from(mouse::keyboard_driving_wanted());
                let to = if act & RESET != 0 { 0 } else { 1 - now };
                if to != now {
                    menu::set_keyboard_driving(s, to != 0);
                }
            }
            Some(Item::Mnk) => match mnk_fixed() {
                Some(var) => s.menu.note = Some(crate::panels::f1::base::core::i18n::format("look.start.fixed_by", &[&var])),
                // Off by default: the mouse is not captured unless it is on.
                None => set_mnk(s, act & RESET == 0 && !mouse::live_enabled()),
            },
            Some(Item::Profile) => {
                let n = mouse::Profile::ALL.len();
                let now = profile_index();
                let to = if act & RESET != 0 { 0 } else if back { (now + n - 1) % n } else { (now + 1) % n };
                set_profile(s, to);
            }
            Some(Item::ResetControls) => {
                if act & CONFIRM != 0 {
                    if !armed {
                        s.menu.note = Some(t("look.reset_controls.again").to_owned());
                    } else {
                        s.menu.note = Some(match mouse::reset_defaults() {
                            Ok(_) => t("look.reset_controls.done").to_owned(),
                            Err(e) => crate::panels::f1::base::core::i18n::format("look.mnk.not_saved", &[&e]),
                        });
                    }
                }
            }
            Some(Item::PadMap) => {
                if act & CONFIRM != 0 {
                    start_mapping(s);
                } else if act & RESET != 0 {
                    s.menu.note = Some(match mouse::set_pad_buttons(None) {
                        Ok(_) => t("look.padmap.reset").to_owned(),
                        Err(e) => crate::panels::f1::base::core::i18n::format("look.padmap.not_saved", &[&e]),
                    });
                }
            }
            Some(Item::PadFind) => {
                if act & CONFIRM != 0 {
                    s.menu.look.finding = Some((true, std::time::Instant::now()));
                    bindings::finding(true);
                    s.menu.note = Some(t("look.padbind.find.listening").to_owned());
                }
            }
            Some(&Item::PadBind(i)) => {
                let n = bindings::ACTIONS.len();
                let now = pad_action_index(i);
                let to = if act & RESET != 0 { 0 } else if back { (now + n - 1) % n } else { (now + 1) % n };
                set_pad_binding(s, i, to);
            }
            Some(&Item::Bind(i)) => {
                // Enter replaces the row's first key; Right adds one more.
                let add = act & RIGHT != 0;
                if act & CONFIRM != 0 || add {
                    if mouse::live_enabled() {
                        menu::start_rebind(s, i, add);
                        let hint = if add { "look.bind.listening_add" } else { "look.bind.listening" };
                        s.menu.note = Some(t(hint).to_owned());
                    } else {
                        s.menu.note = Some(t("look.bind.needs_mnk").to_owned());
                    }
                }
            }
            Some(&Item::Opt(o)) => match s.opts[o].def.env.filter(|_| s.opts[o].env.is_some()) {
                Some(var) => s.menu.note = Some(crate::panels::f1::base::core::i18n::format("menu.note.fixed_by_env", &[&var])),
                None if act & RESET != 0 => menu::change(s, o, None),
                None => {
                    let count = entries_of_opt(&s.opts[o]);
                    let now = menu::index(s.opts[o].wanted);
                    let next = if back { (now + count - 1) % count } else { (now + 1) % count };
                    menu::change(s, o, menu::pick(next));
                }
            },
            None => {}
        }
    } else if act & BACK != 0 {
        menu::close(s);
    }
}

/// A row's control at the right of the list.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Control {
    /// Off or on, as a switch.
    Switch(bool),
    /// One of a list: the value, its place ("2 / 5") and both arrows.
    Choice,
}

/// A line of the list as it is laid out.
#[derive(Clone)]
enum Line {
    Heading(String),
    Row { label: String, value: String, values: Vec<String>, control: Control, dim: bool, pending: bool },
}

/// What the picture shows, read from the state under its lock, so that the
/// painting (at the present) needs nothing of it.
#[derive(Clone)]
struct View {
    shortcut: Option<card::Hit>,
    scale: u32,
    expert: bool,
    /// The button beside the search is there.
    optimize: bool,
    chinese: bool,
    title: String,
    tabs: Vec<String>,
    tab: usize,
    lines: Vec<Line>,
    picked: usize,
    help_title: String,
    help_text: String,
    options: Vec<(String, bool)>,
    /// The option the cursor is on while a value is chosen from the list.
    pub(super) choosing: Option<usize>,
    notes: Vec<String>,
    foot_note: Option<String>,
    pad: bool,
    /// The pad is a PlayStation one: its buttons' names (Cross, Circle, L1...) are shown.
    playstation: bool,
    ask_reset: bool,
    /// The tab under the mouse (lit).
    hover_tab: Option<usize>,
    /// The list's first row (`card::MenuView::top`).
    top: Option<(usize, bool)>,
    see: u8,
    /// The card lies along the left edge.
    left: bool,
    /// It is a page of the tools.
    tools: bool,
    /// The text's own scale (letters and button prompts, not the layout).
    text: f32,
    words: Words,
    /// Per line: the tags beside its value.
    tags: Vec<Vec<(String, card::Mark)>>,
    search: Option<String>,
    /// The action bar under the list (none while IMPORT SAVE's or AUTO-DETECT's list shows).
    bar: Option<card::ActionBar>,
    /// The text box, open.
    text_box: Option<card::TextBox>,
}

/// The look's own words in the language shown.
#[derive(Clone)]
struct Words {
    buttons: [String; 5],
    reset_title: String,
    reset_text: String,
    yes: String,
    no: String,
}

/// The menu's layout: `middle`, `left` or `right` (the menu's file, else
/// `CLANCY_MENU_LAYOUT`).
fn menu_layout(s: &State) -> String {
    menu::value(s, "menu_layout").or_else(|| std::env::var("CLANCY_MENU_LAYOUT").ok()).unwrap_or_default()
}

fn upper(text: &str, chinese: bool) -> String {
    if chinese { text.to_owned() } else { text.to_uppercase() }
}

/// The sizes of the new look's text, smallest first: kept value, message key, scale (as
/// Clancy's). Extra small (12-16, for long row descriptions) comes before the default, Small.
const TEXTS: [(&str, &str, f32); 5] = [
    ("xsmall", "look.text.xsmall", 0.88),
    ("small", "look.text.small", 1.0),
    ("medium", "look.text.medium", 1.12),
    ("large", "look.text.large", 1.25),
    ("xlarge", "look.text.xlarge", 1.4),
];
/// The default text size (Small): kept as no value.
const TEXT_DEFAULT: usize = 1;

fn text_size(s: &State) -> (&'static str, &'static str, f32) {
    let kept = menu::value(s, "text");
    TEXTS.iter().copied().find(|t| Some(t.0) == kept.as_deref()).unwrap_or(TEXTS[TEXT_DEFAULT])
}

/// The text size kept in the menu's file, by its name (`small` when none).
pub(super) fn text_name(s: &State) -> &'static str {
    text_size(s).0
}

/// The names of the text sizes, the default first.
pub(super) fn text_names() -> Vec<&'static str> {
    let mut names = vec![TEXTS[TEXT_DEFAULT].0];
    names.extend(TEXTS.iter().enumerate().filter(|&(i, _)| i != TEXT_DEFAULT).map(|(_, t)| t.0));
    names
}

fn heap_name(mb: Option<u32>) -> String {
    match mb {
        Some(mb) => format!("{mb} MiB"),
        None => format!("512 MiB ({})", t("look.heap.driver_default")),
    }
}

fn console_name(series_s: bool) -> &'static str {
    if series_s { "Xbox Series S" } else { "Xbox Series X" }
}

fn view(s: &State) -> View {
    let chinese = crate::panels::f1::base::core::i18n::language().starts_with("zh");
    let tabs = tabs(s);
    let tab = s.menu.look.tab.min(tabs.len() - 1);
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let console_words = [console_name(false).to_owned(), console_name(true).to_owned()];
    let mut lines = Vec::new();
    let mut picked = 0;
    let mut n = 0;
    let mut pending_any = false;
    let mut line_items: Vec<(usize, Item)> = Vec::new();
    for section in &tabs[tab].sections {
        if section.title == RESULTS {
            let words = s.menu.look.search.clone().unwrap_or_default();
            let found = crate::panels::f1::base::core::i18n::format("look.search.found", &[&section.items.len(), &words.trim()]);
            lines.push(Line::Heading(upper(&found, chinese)));
        } else {
            lines.push(Line::Heading(upper(t(section.title), chinese || !s.menu.look.expert)));
        }
        for item in &section.items {
            if n == at {
                picked = lines.len();
            }
            n += 1;
            line_items.push((lines.len(), *item));
            let line = match *item {
                Item::Folder(cache) => {
                    let choices = super::tools::folder_choices(cache);
                    let fixed = super::tools::folder_fixed(cache);
                    let pending = !fixed && super::tools::folder_pending(cache);
                    pending_any |= pending;
                    let value = if fixed { super::tools::folder_in_use(cache) } else { choices[super::tools::folder_at(cache, &choices)].1.clone() };
                    Line::Row {
                        label: t(if cache { "look.cache_folder.label" } else { "look.home_folder.label" }).to_owned(),
                        values: if fixed { vec![value.clone()] } else { choices.into_iter().map(|c| c.1).collect() },
                        value,
                        control: Control::Choice,
                        dim: fixed,
                        pending,
                    }
                }
                item @ (Item::Export | Item::Import | Item::Restart(_) | Item::ResetAll | Item::ExportSave | Item::ImportSave | Item::ExportControls | Item::ImportControls | Item::KeybindPresets | Item::AutoDetect | Item::ZipLogs | Item::PhonePhotos | Item::Benchmark | Item::AddPlayer | Item::SwitchPlayer | Item::Close | Item::SaveQuit | Item::SaveNow) => {
                    let key = action_key(item).unwrap_or_default();
                    Line::Row {
                        label: t(&format!("{key}.label")).to_owned(),
                        value: t(&format!("{key}.value")).to_owned(),
                        values: vec![t(&format!("{key}.value")).to_owned()],
                        control: Control::Choice,
                        dim: false,
                        pending: false,
                    }
                }
                Item::ShotName => {
                    let value = crate::screenshot::names();
                    Line::Row { label: t("look.shot_name.label").to_owned(), values: vec![value.clone()], value, control: Control::Choice, dim: false, pending: false }
                }
                Item::KeyboardDriving => {
                    let on = mouse::keyboard_driving_wanted();
                    let pending = on != crate::panels::f1::base::vehicle::keyboard_driving();
                    pending_any |= pending;
                    Line::Row {
                        label: t("controls.keyboard_driving.label").to_owned(),
                        value: t(if on { "menu.choice.on" } else { "menu.choice.off" }).to_owned(),
                        values: vec![t("menu.choice.off").to_owned(), t("menu.choice.on").to_owned()],
                        control: Control::Switch(on),
                        dim: false,
                        pending,
                    }
                }
                Item::Mnk => {
                    let on = mouse::live_enabled();
                    Line::Row {
                        label: t("look.mnk.label").to_owned(),
                        value: t(if on { "menu.choice.on" } else { "menu.choice.off" }).to_owned(),
                        values: vec![t("menu.choice.off").to_owned(), t("menu.choice.on").to_owned()],
                        control: Control::Switch(on),
                        dim: mnk_fixed().is_some(),
                        pending: false,
                    }
                }
                Item::Profile => {
                    let values: Vec<String> = mouse::Profile::ALL.iter().map(|&p| profile_name(p).to_owned()).collect();
                    Line::Row {
                        label: t("look.profile.label").to_owned(),
                        value: values[profile_index()].clone(),
                        values,
                        control: Control::Choice,
                        dim: !mouse::live_enabled(),
                        pending: false,
                    }
                }
                Item::ResetControls => Line::Row {
                    label: t("look.reset_controls.label").to_owned(),
                    value: t("look.reset_controls.value").to_owned(),
                    values: vec![t("look.reset_controls.value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Bind(i) => {
                    let value = if menu::rebinding(s) == Some(i) { t("look.bind.press").to_owned() } else { binding_shown(i) };
                    Line::Row {
                        label: t(&mouse::name_key(mouse::CONTROLS[i].key)).to_owned(),
                        values: vec![value.clone()],
                        value,
                        control: Control::Choice,
                        // Clancy's: the keys play only with mouse and keyboard on.
                        dim: !mouse::live_enabled(),
                        pending: false,
                    }
                }
                Item::PadMap => {
                    let value = match s.menu.look.mapping {
                        Some(m) => crate::panels::f1::base::core::i18n::format("look.padmap.press", &[&MAP_STEPS[m.step.min(19)], &(m.step + 1)]),
                        None if crate::panels::f1::base::modules::gameinput::generic_mapped().is_some() => t("look.padmap.mapped").to_owned(),
                        None => t("look.padmap.default").to_owned(),
                    };
                    Line::Row {
                        label: t("look.padmap.label").to_owned(),
                        values: vec![value.clone()],
                        value,
                        control: Control::Choice,
                        dim: false,
                        pending: false,
                    }
                }
                Item::PadFind => {
                    let value = t(if s.menu.look.finding.is_some() { "look.padbind.find.press" } else { "look.padbind.find.value" }).to_owned();
                    Line::Row {
                        label: t("look.padbind.find.label").to_owned(),
                        values: vec![value.clone()],
                        value,
                        control: Control::Choice,
                        dim: false,
                        pending: false,
                    }
                }
                Item::PadBind(i) => Line::Row {
                    label: pad_button_name(i),
                    value: pad_action_name(bindings::binding(i)),
                    values: bindings::ACTIONS.iter().map(|&a| pad_action_name(a)).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Text => Line::Row {
                    label: t("look.text.label").to_owned(),
                    value: t(text_size(s).1).to_owned(),
                    values: TEXTS.iter().map(|x| t(x.1).to_owned()).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Trainer(i) => {
                    let (values, at) = super::trainer::values(i);
                    Line::Row {
                        label: super::trainer::label(i),
                        value: values[at].clone(),
                        values,
                        control: if super::trainer::is_toggle(i) { Control::Switch(at == 1) } else { Control::Choice },
                        dim: !crate::panels::f1::base::trainer::ready(),
                        pending: false,
                    }
                }
                Item::TrainerVehicle(c) => {
                    let (values, at) = super::trainer::class_values(c);
                    Line::Row {
                        label: super::trainer::class_label(c),
                        value: values.get(at).cloned().unwrap_or_default(),
                        values,
                        control: Control::Choice,
                        dim: !crate::panels::f1::base::trainer::ready(),
                        pending: false,
                    }
                }
                Item::TrainerTempt => Line::Row {
                    label: t("trainer.tempt.label").to_owned(),
                    value: t("menu.choice.off").to_owned(),
                    values: vec![t("menu.choice.off").to_owned(), t("menu.choice.on").to_owned()],
                    control: Control::Switch(false),
                    dim: false,
                    pending: false,
                },
                Item::TrainerFold(k) => {
                    let value = super::trainer::fold_value(k);
                    Line::Row {
                        label: super::trainer::fold_label(k),
                        values: vec![value.clone()],
                        value,
                        control: Control::Choice,
                        dim: false,
                        pending: false,
                    }
                }
                Item::Online(r) => {
                    let value = online::value(&s.path, r);
                    let control = online::switch(&s.path, r).map_or(Control::Choice, Control::Switch);
                    Line::Row { label: online::label(&s.path, r), value: value.clone(), values: vec![value], control, dim: false, pending: false }
                }
                Item::Neural(k) => {
                    let r = neural::row(k);
                    Line::Row {
                        label: neural::label(k), value: r.values[r.at].clone(), values: r.values,
                        control: if matches!(k, "enabled" | "mask" | "ui") { Control::Switch(r.at == 1) } else { Control::Choice }, dim: false, pending: false,
                    }
                }
                Item::Heap => {
                    let read = super::extra::heap();
                    let pending = super::extra::asked().is_some_and(|a| Some(Some(a)) != read);
                    pending_any |= pending;
                    let shown = super::extra::asked().map(Some).or(read);
                    Line::Row {
                        label: t("look.heap.label").to_owned(),
                        value: shown.map_or_else(|| t("look.heap.unknown").to_owned(), heap_name),
                        values: super::extra::HEAPS.iter().map(|&mb| heap_name(Some(mb))).collect(),
                        control: Control::Choice,
                        dim: read.is_none(),
                        pending,
                    }
                }
                Item::Start(i) => {
                    let o = &super::extra::STARTS[i];
                    let here = super::base::ready::has_here(o.key).and_then(|v| o.values.iter().position(|(value, _)| *value == v));
                    let at = here.unwrap_or_else(|| super::extra::shown(s, i));
                    let fixed = super::extra::fixed(i);
                    let values: Vec<String> = o.values.iter().map(|v| super::picture::value_name(o.key, v.0, v.1)).collect();
                    let off_on = o.values.len() == 2 && o.values.iter().all(|v| v.1.starts_with("menu.choice.o"));
                    Line::Row {
                        label: t(&format!("look.start.{}.label", o.key)).to_owned(),
                        value: if o.key == "sensitivity" {
                            format!("{:.2}", mouse::look_sensitivity())
                        } else if let Some(percent) = super::extra::feedback_strength_value(o) {
                            format!("{percent:.0}%")
                        } else {
                            values[at].clone()
                        },
                        control: if off_on { Control::Switch(o.values[at].0 == "1") } else { Control::Choice },
                        values,
                        dim: fixed || waiting(s, i).is_some(),
                        pending: false,
                    }
                }
                Item::See => Line::Row {
                    label: t("look.see.label").to_owned(),
                    value: format!("{} %", menu::see(s)),
                    values: menu::SEES.iter().map(|v| format!("{v} %")).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Console => {
                    let chosen = menu::series_s(s);
                    let running = crate::panels::f1::base::console::current() == crate::panels::f1::base::console::Console::SeriesS;
                    let pending = !menu::console_fixed() && chosen != running;
                    pending_any |= pending;
                    Line::Row {
                        label: t("look.console.label").to_owned(),
                        value: console_words[usize::from(chosen)].clone(),
                        values: console_words.to_vec(),
                        control: Control::Choice,
                        dim: menu::console_fixed(),
                        pending,
                    }
                }
                Item::Opt(o) => {
                    let opt = &s.opts[o];
                    let label = if !s.menu.look.expert && opt.def.key=="upscaler_mode" {t("menu.upscaling_quality").to_owned()} else {menu::setting_label(opt.def).to_owned()};
                    match &opt.env {
                        Some((text, _)) => Line::Row {
                            label,
                            value: text.clone(),
                            values: vec![text.clone()],
                            control: Control::Choice,
                            dim: true,
                            pending: false,
                        },
                        None => {
                            let auto = auto_name(opt);
                            let limit = limit_of(opt);
                            let values: Vec<String> = std::iter::once(auto.clone().unwrap_or_else(|| opt.display_text(None)))
                                .chain((0..opt.def.choices.len()).map(|i| opt.display_text(Some(i))))
                                .take(entries_of_opt(opt))
                                .collect();
                            let texts: Vec<&str> = opt.def.choices.iter().map(|c| c.text).collect();
                            let control = match opt.wanted {
                                Some(i) if texts == ["off", "on"] => Control::Switch(i == 1),
                                _ => Control::Choice,
                            };
                            let pending = opt.wanted != opt.running && matches!(opt.when(s.live), When::Start(_));
                            pending_any |= pending;
                            let values: Vec<String> = values.into_iter().enumerate().map(|(j, v)| beyond(limit, j, with_size(s, opt, j.checked_sub(1), v))).collect();
                            let value = if let Some(name) = auto.filter(|_| opt.wanted.is_none()) {
                                name
                            } else if opt.wanted.is_none() && (!s.menu.look.expert || matches!(opt.def.key, "upscaler" | "upscaler_mode")) {
                                let name=match opt.def.key {
                                    // (Its size stands behind it, and there is no room for both.)
                                    "upscaler_mode"=>super::display_choice(opt.def.target, opt.def.target.layer_default().unwrap_or_default()),
                                    _ if opt.def.target.layer_default()==Some("off")=>t("menu.off_default").to_owned(),
                                    _ if opt.def.target.layer_default()==Some("on")=>t("menu.on_default").to_owned(),
                                    _ if opt.def.target.layer_default().is_none()=>t("menu.game_default").to_owned(),
                                    _=>opt.display_text(None),
                                };
                                with_height(s, opt, None, name)
                            } else {beyond(limit, menu::index(opt.wanted), with_height(s, opt, opt.wanted, opt.display_text(opt.wanted)))};
                            Line::Row { label, value, values, control, dim: unused(s, opt), pending }
                        }
                    }
                }
            };
            let line = match line {
                Line::Row { label, value, values, control, dim, pending } => Line::Row { label, value: begun(value), values: values.into_iter().map(begun).collect(), control, dim, pending },
                line => line,
            };
            let line = match line {
                Line::Row { label, value, values, control, .. } if not_ready(s, *item).is_some() => Line::Row { label, value, values, control, dim: true, pending: false },
                line => line,
            };
            lines.push(line);
        }
    }
    // What the description beside the list is about: the bar's focus, else the row picked.
    let subject = if s.menu.look.bar.is_some() { bar_subject(s) } else { list.get(at).copied() };
    let (help_title, help_text, options, mut notes) = match subject.as_ref() {
        Some(Item::Export) => (
            t("look.share.export.label").to_owned(),
            crate::panels::f1::base::core::i18n::format("look.share.export.about", &[&super::share::FILE_NAME]),
            Vec::new(),
            vec![t("look.share.effect").to_owned()],
        ),
        Some(Item::Import) => (
            t("look.share.import.label").to_owned(),
            t("look.share.import.about").to_owned(),
            Vec::new(),
            vec![t("look.share.effect").to_owned()],
        ),
        Some(Item::Restart(key)) => (
            t(&format!("{key}.label")).to_owned(),
            t(&format!("{key}.about")).to_owned(),
            Vec::new(),
            Vec::new(),
        ),
        Some(&Item::Folder(cache)) => {
            let key = if cache { "look.cache_folder" } else { "look.home_folder" };
            let choices = super::tools::folder_choices(cache);
            let at = super::tools::folder_at(cache, &choices);
            let mut notes = vec![t("look.console.next").to_owned()];
            if super::tools::folder_fixed(cache) {
                notes.push(crate::panels::f1::base::core::i18n::format("look.folder.fixed", &[&if cache { "CLANCY_CACHE_DIR" } else { "CLANCY_HOME" }]));
            }
            notes.push(format!("	{}", crate::panels::f1::base::core::i18n::format("look.folder.in_use", &[&super::tools::folder_in_use(cache)])));
            (
                t(&format!("{key}.label")).to_owned(),
                t(&format!("{key}.about")).to_owned(),
                choices.into_iter().enumerate().map(|(j, c)| (c.1, j == at)).collect(),
                notes,
            )
        }
        Some(&item @ (Item::ResetAll | Item::ExportSave | Item::ImportSave | Item::ExportControls | Item::ImportControls | Item::KeybindPresets | Item::AutoDetect | Item::ZipLogs | Item::PhonePhotos | Item::Benchmark | Item::AddPlayer | Item::SwitchPlayer | Item::Close | Item::SaveQuit | Item::SaveNow)) => {
            let key = tools_action(item).unwrap_or_default();
            (t(&format!("{key}.label")).to_owned(), t(&format!("{key}.about")).to_owned(), Vec::new(), Vec::new())
        }
        Some(Item::ShotName) => (t("look.shot_name.label").to_owned(), t("look.shot_name.about").to_owned(), Vec::new(), Vec::new()),
        Some(Item::KeyboardDriving) => (
            t("controls.keyboard_driving.label").to_owned(),
            t("controls.about.keyboard_driving").to_owned(),
            vec![
                (t("menu.choice.off").to_owned(), !mouse::keyboard_driving_wanted()),
                (t("menu.choice.on").to_owned(), mouse::keyboard_driving_wanted()),
            ],
            Vec::new(),
        ),
        Some(Item::Mnk) => {
            let on = mouse::live_enabled();
            let mut notes = vec![t("look.console.next").to_owned()];
            if let Some(var) = mnk_fixed() {
                notes.push(crate::panels::f1::base::core::i18n::format("look.start.fixed_by", &[&var]));
            }
            (
                t("look.mnk.label").to_owned(),
                t("look.mnk.about").to_owned(),
                vec![(t("menu.choice.off").to_owned(), !on), (t("menu.choice.on").to_owned(), on)],
                notes,
            )
        }
        Some(Item::Profile) => (
            t("look.profile.label").to_owned(),
            t("look.profile.about").to_owned(),
            mouse::Profile::ALL.iter().map(|&p| (profile_name(p).to_owned(), p == mouse::profile())).collect(),
            vec![t("look.bind.saved").to_owned()],
        ),
        Some(Item::ResetControls) => (
            t("look.reset_controls.label").to_owned(),
            t("look.reset_controls.about").to_owned(),
            Vec::new(),
            vec![t("look.bind.saved").to_owned()],
        ),
        Some(Item::PadMap) => (
            t("look.padmap.label").to_owned(),
            t("look.padmap.about").to_owned(),
            Vec::new(),
            match crate::panels::f1::base::modules::gameinput::generic_mapped() {
                Some(now) => vec![t("look.padmap.saved").to_owned(), crate::panels::f1::base::core::i18n::format("look.padmap.now", &[&now])],
                None => vec![t("look.padmap.saved").to_owned()],
            },
        ),
        Some(Item::PadFind) => (
            t("look.padbind.find.label").to_owned(),
            t("look.padbind.find.about").to_owned(),
            Vec::new(),
            vec![t("look.padbind.saved").to_owned(), t("look.padbind.extra_note").to_owned()],
        ),
        Some(&Item::PadBind(i)) => {
            let now = bindings::binding(i);
            let mut notes = vec![t("look.padbind.saved").to_owned()];
            if let Action::Macro(m) = now {
                notes.push(match bindings::macro_text(m) {
                    None => crate::panels::f1::base::core::i18n::format("look.padbind.macro_empty", &[&(m + 1)]),
                    Some((text, true)) => crate::panels::f1::base::core::i18n::format("look.padbind.macro_is", &[&(m + 1), &text]),
                    Some((text, false)) => crate::panels::f1::base::core::i18n::format("look.padbind.macro_bad", &[&(m + 1), &text]),
                });
            }
            if matches!(now, Action::Trainer(_)) {
                notes.push(t("look.padbind.trainer_note").to_owned());
            }
            if bindings::BUTTONS[i].bit & crate::panels::f1::base::modules::gameinput::extra_pad_buttons() != 0 {
                notes.push(t("look.padbind.extra_note").to_owned());
            }
            notes.push(t("look.padbind.while_menu").to_owned());
            (
                pad_button_name(i),
                t("look.padbind.about").to_owned(),
                bindings::ACTIONS.iter().map(|&a| (pad_action_name(a), a == now)).collect(),
                notes,
            )
        }
        Some(&Item::Bind(i)) => {
            let mut notes = vec![t("look.bind.saved").to_owned()];
            if let Some(other) = mouse::shares_with(mouse::CONTROLS[i].key) {
                notes.insert(0, crate::panels::f1::base::core::i18n::format("look.bind.shared", &[&t(&mouse::name_key(other))]));
            }
            if !mouse::live_enabled() {
                notes.push(t("look.bind.needs_mnk").to_owned());
            }
            (
                t(&mouse::name_key(mouse::CONTROLS[i].key)).to_owned(),
                t("look.bind.about").to_owned(),
                vec![(binding_shown(i), true)],
                notes,
            )
        }
        Some(Item::Text) => (
            t("look.text.label").to_owned(),
            t("look.text.about").to_owned(),
            TEXTS.iter().map(|x| (t(x.1).to_owned(), x.0 == text_size(s).0)).collect(),
            Vec::new(),
        ),
        Some(&Item::Trainer(i)) => {
            let (values, at) = super::trainer::values(i);
            let options = if super::trainer::is_toggle(i) { values.into_iter().enumerate().map(|(j, v)| (v, j == at)).collect() } else { Vec::new() };
            let mut notes = super::trainer::notes();
            notes.insert(0, match s.menu.look.capture.as_ref().filter(|c| c.option == i) {
                Some(_) => crate::panels::f1::base::core::i18n::format("trainer.hotkey.prompt", &[&super::trainer::label(i)]),
                None => t("trainer.hotkey.how").to_owned(),
            });
            (super::trainer::label(i), super::trainer::about(i), options, notes)
        }
        Some(&Item::TrainerFold(k)) => (
            super::trainer::fold_label(k),
            t("trainer.fold.about").to_owned(),
            Vec::new(),
            vec![t("trainer.hotkey.how").to_owned()],
        ),
        Some(&Item::TrainerVehicle(c)) => {
            let mut notes = super::trainer::notes();
            if super::trainer::gives_weapons(c) {
                // A weapon is given by a direct call, not the script functions that note is about.
                notes.retain(|n| n != t("trainer.untested"));
            }
            let (about, how) = super::trainer::class_about(c);
            notes.insert(0, t(how).to_owned());
            (super::trainer::class_label(c), t(about).to_owned(), Vec::new(), notes)
        }
        Some(Item::TrainerTempt) => (t("trainer.tempt.label").to_owned(), t("trainer.tempt.about").to_owned(), Vec::new(), Vec::new()),
        Some(&Item::Online(r)) => {
            let (about, chat) = online::about(r);
            (online::label(&s.path, r), about, Vec::new(), chat)
        }
        Some(&Item::Neural(k)) => {
            let r = neural::row(k);
            let options = r.values.into_iter().enumerate().map(|(i,v)| (v, i == r.at)).collect();
            (neural::label(k), r.help, options, vec![crate::panels::f1::base::gpu::dlss::neural::status()])
        }
        Some(Item::Heap) => {
            let read = super::extra::heap();
            let mut notes = vec![t("look.heap.admin").to_owned()];
            if read.is_none() {
                notes.push(t("look.heap.unknown").to_owned());
            }
            if let Some(a) = super::extra::asked() {
                notes.push(format!("\t{}", crate::panels::f1::base::core::i18n::format("look.heap.asked", &[&heap_name(Some(a))])));
            }
            (
                t("look.heap.label").to_owned(),
                t("look.heap.about").to_owned(),
                super::extra::HEAPS.iter().map(|&mb| (heap_name(Some(mb)), read == Some(Some(mb)))).collect(),
                notes,
            )
        }
        Some(&Item::Start(i)) => {
            let o = &super::extra::STARTS[i];
            let at = super::extra::shown(s, i);
            let mut notes = if super::picture::live(o.key) || matches!(
                o.key,
                "display_mode"
                    | "fps_line"
                    | "what_limits_fps"
                    | "map_key_speed"
                    | "perf_overlay"
                    | "lt_strength" | "rt_strength" | "strength_step"
                    | "sensitivity" | "invert_y" | "vehicle_auto_center" | "gas_rise" | "wheel_invert" | "lmb_melee"
                    | "mouse_linear_look"
            ) || o.key.starts_with("panel_")
                || o.key.starts_with("stats_")
                || o.key.starts_with("vibration_")
                || o.key == "trigger_vibration_strength"
                || super::lighting::live(o.key)
                || super::lighting::locked(o.key)
                || (o.key == "ds_haptics" && crate::panels::f1::base::modules::gameinput::dualsense_haptics_live())
                || super::extra::live_row(o.key)
                || clancy_native_input::dualsense::is(o.key)
            {
                Vec::new()
            } else {
                vec![t("look.console.next").to_owned()]
            };
            if super::extra::follows_controller(i) {
                notes.push(t("look.start.follows_controller").to_owned());
            } else if super::extra::fixed(i) {
                notes.push(crate::panels::f1::base::core::i18n::format("look.start.fixed_by", &[&o.first.unwrap_or("")]));
            }
            if o.key == "controls" {
                // Clancy's fourth value, which the row's text came before.
                notes.push(t("look.controls.dualsense_about").to_owned());
            }
            if o.key == "fg_backend" {
                // Which one runs now: automatic does not say, and a pick waits for the next start.
                let streamline = crate::panels::f1::base::gpu::slfg::live();
                let now = if streamline { "Streamline" } else { t("look.fg_backend.clancy") };
                notes.push(crate::panels::f1::base::core::i18n::format("look.fg_backend.now", &[&now]));
                // (Also while Streamline still runs: it is the pick that takes the pictures away at the next start.)
                if o.values[at].0 == "clancy" && crate::render::mfg::needs_streamline() {
                    notes.push(t("look.fg_backend.unlocker").to_owned());
                }
                if o.values[at].0 == "streamline" && crate::render::mfg::is_held_by_streamline() {
                    notes.push(t("look.fg_backend.two").to_owned());
                }
                notes.push(crate::render::streamline::status());
            }
            if matches!(o.key, "mfg_unlocker" | "force_mfg_rtx40") {
                notes.push(crate::render::mfg::status().to_owned());
            }
            if o.key == "ray_reconstruction" {
                notes.push(format!("\t{}", crate::render::rr::status()));
            }
            if o.key == "rr_raw" {
                notes.push(format!("\t{}", crate::render::rr::raw_status()));
            }
            if o.key == "native_mouse" && !mouse::live_enabled() {
                notes.push(t("look.native_mouse.needs_mnk").to_owned());
            }
            if o.key == "mouse_capture" && !mouse::live_enabled() {
                notes.push(t("look.mouse_capture.needs_mnk").to_owned());
            }
            if o.key == "pause_entries" && crate::panels::f1::base::achievements::pause::changed_by_another() {
                notes.insert(0, t("look.start.pause_entries.changed").to_owned());
            }
            if let Some(note) = waiting(s, i) {
                notes = vec![t(note).to_owned()];
            }
            (
                super::extra::words(o.key, "label").to_owned(),
                super::extra::words(o.key, "about").to_owned(),
                o.values.iter().enumerate().map(|(j, v)| (super::picture::value_name(o.key, v.0, v.1), j == at)).collect(),
                notes,
            )
        }
        Some(Item::See) => (
            t("look.see.label").to_owned(),
            t("look.see.about").to_owned(),
            menu::SEES.iter().map(|&v| (format!("{v} %"), v == menu::see(s))).collect(),
            Vec::new(),
        ),
        Some(Item::Console) => {
            let chosen = menu::series_s(s);
            let running = crate::panels::f1::base::console::current() == crate::panels::f1::base::console::Console::SeriesS;
            let mut notes = vec![t("look.console.next").to_owned()];
            if menu::console_fixed() {
                notes.push(t("look.console.cli").to_owned());
            }
            notes.push(format!("\t{}", crate::panels::f1::base::core::i18n::format("menu.status.this_run", &[&console_name(running)])));
            (
                t("look.console.label").to_owned(),
                t("look.console.about").to_owned(),
                vec![(console_words[0].clone(), !chosen), (console_words[1].clone(), chosen)],
                notes,
            )
        }
        Some(&Item::Opt(o)) => {
            let opt = &s.opts[o];
            // The default named for whose it is: the game's or the layer's.
            let layer = opt.def.target.layer_default().is_some();
            let short = crate::panels::f1::base::core::i18n::text(if layer { "menu.value.default" } else { "menu.value.title" });
            let shown = opt.display_text(None);
            let whose = t(if layer { "look.default.layer_name" } else { "look.default.title_name" });
            // "Default (Clancy): DLSS ...", the value known after a colon.
            let detail = shown.strip_prefix(short).map(str::trim).and_then(|d| d.strip_prefix('(')).and_then(|d| d.strip_suffix(')'));
            let default_text = match detail {
                _ if auto_name(opt).is_some() => auto_name(opt).unwrap_or_default(),
                Some(d) if !d.is_empty() => format!("{whose}: {d}"),
                _ => whose.to_owned(),
            };
            let mut options = vec![(with_size(s, opt, None, default_text), opt.wanted.is_none())];
            let limit = limit_of(opt);
            options.extend((0..opt.def.choices.len()).map(|i| (beyond(limit, i + 1, with_size(s, opt, Some(i), opt.display_text(Some(i)))), opt.wanted == Some(i))));
            options.truncate(entries_of_opt(opt));
            let mut notes = Vec::new();
            if opt.def.key == "upscaler" && neural::for_this_card() {
                notes.push(t("neural.see_tab").to_owned());
            }
            if matches!(opt.def.key, "scaling_mode" | "upscaler_mode") {
                let (w, h) = output_size(s);
                notes.push(crate::panels::f1::base::core::i18n::format("look.res.output", &[&format!("{w} × {h}")]));
                if unused(s, opt) {
                    notes.push(t(if opt.def.key == "scaling_mode" { "look.res.unused_upscaler" } else { "look.res.needs_upscaler" }).to_owned());
                }
            }
            match (&opt.env, opt.def.env) {
                (Some((text, _)), Some(var)) => notes.push(crate::panels::f1::base::core::i18n::format("menu.effect.env", &[&var, text])),
                _ => {
                    let when = opt.when(s.live);
                    let soon = matches!(when, When::Now | When::Reset);
                    let running = if opt.wanted != opt.running && !soon {
                        crate::panels::f1::base::core::i18n::format("menu.status.this_run", &[&opt.display_text(opt.running)])
                    } else {
                        super::ours_status(opt.def.target)
                    };
                    // A line after a tab: plain help under the pink note, in white.
                    notes.push(format!("{}\t{running}", super::file::when_localized(when)));
                }
            }
            if opt.env.is_none() {
                // What the first value, the default, is.
                let key = if opt.def.target.layer_default().is_some() { "look.default.layer" } else { "look.default.title" };
                notes.push(format!("	{}", t(key)));
            }
            if !s.live && opt.def.target.in_block() {
                notes.push(t("menu.status.no_hooks").to_owned());
            }
            (menu::setting_label(opt.def).to_owned(), menu::setting_about(opt.def).to_owned(), options, notes)
        }
        // A bar trigger with nothing of its own: its name, and what its menu holds.
        None => match s.menu.look.bar {
            Some(spot) => {
                (spot_label(spot), held_by(spot), Vec::new(), Vec::new())
            }
            None => (String::new(), String::new(), Vec::new(), Vec::new()),
        },
    };
    if let Some(why) = subject.and_then(|item| not_ready(s, item)) {
        notes = vec![why.to_owned()];
    }
    // An untested option of the title's: its effect here is not known. (First: the last lines are cut where the text is long.)
    if matches!(subject, Some(Item::Opt(o)) if s.opts[o].def.page == Page::Untested) {
        notes.insert(0, t("menu.page_about.untested").to_owned());
    }
    let foot_note = match &s.menu.note {
        Some(note) => Some(note.clone()),
        None if pending_any => Some(t("look.pending_restart").to_owned()),
        None => None,
    };
    // The tags beside the values: the tab a search result is in, untested, waiting for a
    // restart, listening for a key, and a key two controls share (that did not by default).
    let bound: Vec<String> = (0..mouse::CONTROLS.len()).map(binding_shown).collect();
    let unbound = t("look.bind.none");
    let playstation = crate::panels::f1::base::modules::gameinput::playstation_pad_present();
    let mut tags = vec![Vec::new(); lines.len()];
    for &(line, item) in &line_items {
        let mut row: Vec<(String, card::Mark)> = Vec::new();
        if tabs[tab].name == SEARCH
            && let Some(home) = tabs.iter().find(|t_| {
                t_.name != QUICK && t_.name != SEARCH && t_.sections.iter().any(|sec| sec.items.contains(&item))
            })
        {
            row.push((upper(t(home.name), chinese), card::Mark::Quiet));
        }
        match item {
            Item::Opt(o) if s.opts[o].def.page == Page::Untested => row.push((upper(t("look.tag.untested"), chinese), card::Mark::Quiet)),
            // (Why is said below the row once it is picked.)
            Item::Opt(o) if s.opts[o].def.key == "frame_generation" && s.live && crate::render::generate::is_missing() => {
                row.push((upper(t("look.tag.no_frames"), chinese), card::Mark::Warn))
            }
            Item::Bind(i) if menu::rebinding(s) == Some(i) => row.push((upper(t("look.tag.listening"), chinese), card::Mark::Info)),
            Item::Trainer(i) if s.menu.look.capture.as_ref().is_some_and(|c| c.option == i) => {
                row.push((upper(t("trainer.hotkey.tag"), chinese), card::Mark::Info))
            }
            // Its hotkey slot: what is bound, or SET HOTKEY (a click on it, as Triangle / Y).
            Item::Trainer(i) => match hotkey_shown(i, playstation) {
                // SET HOTKEY on the row picked only; a hotkey bound on every row.
                h if h.is_empty() => {
                    if line == picked {
                        row.push((upper(t("look.foot.set_hotkey"), chinese), card::Mark::Info));
                    }
                }
                h => row.push((h, card::Mark::Quiet)),
            },
            Item::TrainerVehicle(c) => {
                if let Some(stage) = super::trainer::spawn_stage_of(c) {
                    row.push((upper(t(stage), chinese), card::Mark::Info));
                }
            }
            Item::PadFind if s.menu.look.finding.is_some() => row.push((upper(t("look.padbind.find.tag"), chinese), card::Mark::Info)),
            Item::Bind(i) if bound[i] != unbound => {
                let clash = (0..bound.len()).find(|&j| {
                    j != i && bound[j] == bound[i] && mouse::CONTROLS[j].default_text != mouse::CONTROLS[i].default_text
                });
                if let Some(j) = clash {
                    let other = t(&mouse::name_key(mouse::CONTROLS[j].key)).to_owned();
                    row.push((upper(&crate::panels::f1::base::core::i18n::format("look.tag.same_key", &[&other]), chinese), card::Mark::Warn));
                }
            }
            _ => {}
        }
        tags[line] = row;
    }
    let mut view = View {
        shortcut: s.menu.look.shortcut,
        scale: s.menu.look.studio.scale.max(1),
        expert: s.menu.look.expert,
        optimize: tabs[tab].name == QUICK && !searching(s),
        tags,
        search: s.menu.look.search.clone(),
        bar: Some(action_bar(s, chinese)),
        text_box: text_box_view(s),
        hover_tab: s.menu.look.hover_tab,
        top: s.menu.look.top.filter(|&(t, ..)| t == tab).map(|(_, top, free)| (top, free)),
        chinese,
        title: t("menu.title").to_owned(),
        tabs: tabs.iter().map(|page| {
            let key = match page.name {
                QUICK => "look.section.quick",
                "look.tab.picture" if !s.menu.look.expert => "look.simple.graphics",
                "look.tab.display" if !s.menu.look.expert => "look.simple.interface",
                "look.tab.advanced" if !s.menu.look.expert => "look.simple.advanced",
                name => name,
            };
            t(key).to_owned()
        }).collect(),
        tab,
        lines,
        // The bar has the focus: no row is lit.
        picked: match s.menu.look.shortcut {
            Some(card::Hit::Optimize) => 0,
            Some(_) => usize::MAX,
            None if s.menu.look.bar.is_some() => usize::MAX,
            None => picked,
        },
        help_title: upper(&help_title, chinese || !s.menu.look.expert),
        help_text,
        options,
        choosing: s.menu.look.choosing,
        notes,
        foot_note,
        pad: s.menu.look.pad,
        playstation: s.menu.look.pad && crate::panels::f1::base::modules::gameinput::playstation_pad_present(),
        ask_reset: s.menu.look.ask_reset || s.menu.look.ask_tempt,
        see: menu::see(s),
        left: menu_layout(s) == "left",
        tools: false,
        text: text_size(s).2,
        words: Words {
            buttons: [
                t(if tabs[tab].name == TRAINER { "look.foot.set_hotkey" } else { "look.foot.reset_all" }).to_owned(),
                t("look.foot.reset_default").to_owned(),
                t("look.foot.switch_tab").to_owned(),
                t("look.foot.select").to_owned(),
                t("look.foot.back").to_owned(),
            ],
            reset_title: upper(t(if s.menu.look.ask_tempt { "trainer.tempt.ask_title" } else { "look.reset.title" }), chinese),
            reset_text: t(if s.menu.look.ask_tempt { "trainer.tempt.ask_text" } else { "look.reset.text" }).to_owned(),
            yes: upper(t("look.reset.yes"), chinese),
            no: upper(t("look.reset.no"), chinese),
        },
    };
    // IMPORT SAVE's or AUTO-DETECT's list in place of the tab's rows (Clancy's lists).
    if let Some(list) = super::tools::list_view(s) {
        view.lines = std::iter::once(Line::Heading(upper(&list.title, chinese)))
            .chain(list.rows.into_iter().map(|(label, value)| Line::Row {
                label,
                values: vec![value.clone()],
                value,
                control: Control::Choice,
                dim: false,
                pending: false,
            }))
            .collect();
        view.picked = list.picked + 1;
        view.help_title = upper(&list.about_title, chinese);
        view.help_text = list.about;
        view.options = Vec::new();
        view.notes = Vec::new();
        view.choosing = None;
        view.tags = vec![Vec::new(); view.lines.len()];
        view.optimize = false;
        view.bar = None;
    }
    // The trainer's credit beside every trainer row (its licence asks for visible credit).
    if tabs[tab].name == TRAINER && super::tools::list_view(s).is_none() && s.menu.look.shortcut.is_none() {
        if !view.help_text.is_empty() {
            view.help_text.push_str("\n\n");
        }
        view.help_text.push_str(&crate::panels::f1::base::core::i18n::format("trainer.credit", &[&TRAINER_BASE]));
    }
    if let Some(target) = s.menu.look.shortcut {
        let holds: String;
        let (name, help) = match target {
            card::Hit::Optimize => (t("look.simple.optimize"), t("menu.optimize.help")),
            card::Hit::More => (t("look.tab.tools"), t("menu.tools.help")),
            card::Hit::Bar(BarSpot::Zip) => (t("look.zip_logs.label"), t("look.zip_logs.about")),
            card::Hit::Expert => (t("look.simple.expert"), t("menu.expert.help")),
            card::Hit::Bar(BarSpot::SaveMore) => (t("menu.save_more"), t("menu.save_more.help")),
            card::Hit::Bar(spot @ BarSpot::Menu(_)) if is_profile(spot) => (t("look.bar.profile"), t("look.switch_player.about")),
            card::Hit::Bar(spot @ BarSpot::Menu(_)) => {
                holds = held_by(spot);
                (bar_menu(spot).map_or("", |m| t(m.label)), holds.as_str())
            }
            _ => (t("look.save_now.label"), t("menu.save.help")),
        };
        view.help_title = name.into();
        view.help_text = help.into();
        view.options.clear();
        view.notes.clear();
    }
    studio::decorate(s,&mut view);
    view
}

fn opt_of<'a>(s: &'a State, key: &str) -> Option<&'a super::Opt> {
    s.opts.iter().find(|o| o.def.key == key)
}

/// The value an option has in the file (the environment's first), if any.
fn value_of(opt: &super::Opt) -> Option<f64> {
    match &opt.env {
        Some((_, v)) => Some(*v),
        None => opt.wanted.map(|i| opt.def.choices[i].value),
    }
}

/// The most pictures to a frame that whoever generates them now makes, with its name, for the row of how many; none for every other row, and where
/// that is not known.
fn limit_of(opt: &super::Opt) -> Option<(&'static str, u32)> {
    (opt.def.key == "frame_generation").then(crate::render::generate::most_here).flatten()
}

/// How many entries the row offers, its default the first of them: the pictures nobody here can make are left out. One that is chosen all the same
/// (the generator was changed after it) stays, with those before it.
fn offered_entries(choices: usize, most: Option<u32>, chosen: usize) -> usize {
    // (The default, off, then 2x on: the entry of so many pictures to a frame is the one after it.)
    most.map_or(choices + 1, |most| (most as usize + 2).max(chosen + 1).min(choices + 1))
}

fn entries_of_opt(opt: &super::Opt) -> usize {
    offered_entries(opt.def.choices.len(), limit_of(opt).map(|(_, most)| most), menu::index(opt.wanted))
}

/// The entry's text, saying so where it is more than is made here.
fn beyond(limit: Option<(&'static str, u32)>, entry: usize, text: String) -> String {
    match limit {
        Some((who, most)) if entry > most as usize + 1 => {
            format!("{text} · {}", crate::panels::f1::base::core::i18n::format("look.frames.up_to", &[&who, &(most + 1)]))
        }
        _ => text,
    }
}

/// "Automatic (DLSS)": who it is where the player left it open, for the upscaler and the frame generator. (The table's own word for the generator
/// names DLSS on every card.)
fn auto_name(opt: &super::Opt) -> Option<String> {
    let who = match opt.def.key {
        "upscaler" => crate::render::upscaler::in_use().map(|who| who.map_or_else(|| t("menu.game_default").to_owned(), str::to_owned)),
        "frame_generator" => crate::render::generate::in_use().map(str::to_owned),
        _ => return None,
    };
    Some(who.map_or_else(|| t("menu.auto").to_owned(), |who| format!("{} ({who})", t("menu.auto"))))
}

/// The output size chosen (at the next start), else the console's default.
fn output_size(s: &State) -> (u32, u32) {
    match opt_of(s, "resolution").and_then(value_of) {
        Some(v) => crate::panels::f1::base::game::settings::size_of(v),
        None if crate::panels::f1::base::console::current() == crate::panels::f1::base::console::Console::SeriesS => (1920, 1080),
        None => (3840, 2160),
    }
}

/// Whether DLSS or FSR upscales (the default is the layer's DLSS or FSR).
fn upscaler_on(s: &State) -> bool {
    opt_of(s, "upscaler").and_then(value_of).is_none_or(|v| v != 0.0)
}

/// Whether the option is of another maker's cards than the one there is.
fn another_makers(s: &State, item: Item) -> bool {
    let Item::Opt(o) = item else { return false };
    match s.opts[o].def.key {
        "reflex" | "reflection_sparkles" => !crate::render::figures::may_be(0x10de),
        "antilag2" | "fsr4_model" | "fsr_ray_regen" => !crate::render::figures::may_be(0x1002),
        _ => false,
    }
}

/// Whether the simple view has the option.
pub(super) fn simple(key: &str) -> bool {
    matches!(
        key,
        "resolution" | "frame_rate" | "frame_generation" | "frame_generator" | "reflex" | "antilag2"
            | "upscaler" | "upscaler_mode" | "upscaler_sharpening" | "texture_detail" | "motion_blur" | "exposure" | "color_temperature" | "gamma" | "reflection_quality" | "scaling_mode"
    )
}

/// Whether the option does nothing as the others stand.
fn unused(s: &State, opt: &super::Opt) -> bool {
    match opt.def.key {
        "scaling_mode" => upscaler_on(s),
        "upscaler_mode" => !upscaler_on(s),
        _ => false,
    }
}

/// A value as it stands in its row: it begins with a capital, whatever it is called in the file.
fn begun(value: String) -> String {
    let mut letters = value.chars();
    match letters.next() {
        Some('i') if clancy_native_core::i18n::language() == "tr" => format!("İ{}", letters.as_str()),
        Some(first) if first.is_lowercase() => first.to_uppercase().chain(letters).collect(),
        _ => value,
    }
}

/// The render size of a value of the render scale or of the upscaler's mode,
/// after its name: "2/3 · 1280 × 720".
fn with_size(s: &State, opt: &super::Opt, pick: Option<usize>, text: String) -> String {
    match drawn_size(s, opt, pick) {
        Some((a, b)) => format!("{text} · {a} × {b}"),
        None => text,
    }
}

/// The same in a row, which has no room for both sides: "2/3 · 720p".
fn with_height(s: &State, opt: &super::Opt, pick: Option<usize>, text: String) -> String {
    match drawn_size(s, opt, pick) {
        Some((_, lines)) => format!("{text} · {lines}p"),
        None => text,
    }
}

/// The size of the picture that the engine draws with that value; none for an option that has nothing to do with it.
fn drawn_size(s: &State, opt: &super::Opt, pick: Option<usize>) -> Option<(u32, u32)> {
    let (w, h) = output_size(s);
    match opt.def.key {
        "scaling_mode" => {
            let i = match pick {
                Some(i) => Some(i),
                None => opt.title.map(|v| v as usize),
            };
            i.and_then(|i| opt.def.choices.get(i)).and_then(|c| {
                let (a, b) = c.text.split_once('/')?;
                let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
                Some(((w as f64 * a / b).round() as u32, (h as f64 * a / b).round() as u32))
            })
        }
        "upscaler_mode" => {
            let r = match &opt.env {
                Some((_, v)) => *v,
                None => pick.map_or(crate::render::upscaler::part_unsaid(), |i| opt.def.choices[i].value),
            };
            let [w, h] = crate::render::upscaler::draws([w, h], r);
            Some((w, h))
        }
        _ => None,
    }
}

/// Opens the menu where it was (the pause menu's Clancy menu entry,
/// `crate::panels::f1::base::achievements::pause`).
pub(super) fn open_from_pause(s: &mut State) {
    menu::open_now(s);
    settle_top(s);
    show(s);
}

/// Shows the menu as it stands in the new look, from the next present on.
/// False if it cannot be (the caller shows the classic panel).
pub(super) fn show(s: &State) -> bool {
    if s.opts.is_empty() {
        return false;
    }
    let v = view(s);
    crate::panels::f1::base::gpu::overlay::show_painted(Arc::new(move |w, h| paint(&v, w, h)));
    true
}

// ---------------------------------------------------------------- painting

/// The keys a foot word stands for: on the keyboard, and on a pad (the words' order:
/// reset all, reset to default, switch tab, select, back).
const KEYBOARD_KEYS: [&str; 5] = ["F", "SPACE", "Q/E", "ENTER", "ESC"];
const PAD_KEYS: [&str; 5] = ["Y", "X", "LB/RB", "A", "B"];
const PLAYSTATION_KEYS: [&str; 5] = ["TRIANGLE", "SQUARE", "L1/R1", "CROSS", "CIRCLE"];

/// What the keys at the foot do, in their order ([`View::words`], and [`KEYBOARD_KEYS`]).
const FOOT: [u32; 5] = [RESET_ALL, RESET, NEXT_PAGE, CONFIRM, BACK];

/// The menu as its painter takes it.
fn shown(v: &View) -> card::MenuView {
    let rows = v
        .lines
        .iter()
        .enumerate()
        .map(|(n, line)| match line {
            Line::Heading(name) => card::MenuRow::Heading(upper(name, v.chinese)),
            Line::Row { label, value, values, control, dim, pending } => {
                let control = match control {
                    Control::Switch(on) => card::Control::Switch(*on),
                    Control::Choice if values.len() > 1 => card::Control::Choice,
                    Control::Choice => card::Control::Button,
                };
                let tags = v.tags.get(n).cloned().unwrap_or_default();
                card::MenuRow::Setting { label: label.clone(), value: value.clone(), control, pending: *pending, dim: *dim, tags }
            }
        })
        .collect();
    let keys = if v.playstation {
        PLAYSTATION_KEYS
    } else if v.pad {
        PAD_KEYS
    } else {
        KEYBOARD_KEYS
    };
    let whole = v.bar.is_some();
    card::MenuView {
        scale: v.scale.max(80),
        text: v.text,
        left: v.left,
        see: v.see,
        build: crate::panels::f1::base::gpu::build_name().to_owned(),
        title: v.title.clone(),
        expert: whole.then(|| (t("look.simple.expert").to_owned(), v.expert)),
        search: whole.then(|| (v.search.clone(), t("look.search.hint").to_owned())),
        optimize: v.optimize.then(|| upper(t("look.simple.optimize"), v.chinese)),
        shortcut: v.shortcut,
        // The search's results are a tab of their own, which is not among the tags.
        tabs: v.tabs[..v.tabs.len() - usize::from(v.search.is_some() && !v.tabs.is_empty())].iter().map(|name| upper(name, v.chinese)).collect(),
        tab: v.tab,
        hover_tab: v.hover_tab,
        top: v.top,
        rows,
        picked: v.picked,
        about_title: upper(&v.help_title, v.chinese),
        about: v.help_text.clone(),
        values: v.options.clone(),
        says_values: v.tools,
        choosing: v.choosing,
        notes: v.notes.clone(),
        note: v.foot_note.clone().unwrap_or_default(),
        bar: v.bar.clone(),
        keys: v.words.buttons.iter().zip(keys).map(|(word, key)| (word.clone(), key.to_owned())).collect(),
        on: t("menu.choice.on").to_owned(),
        off: t("menu.choice.off").to_owned(),
        question: v.ask_reset.then(|| card::Question {
            title: v.words.reset_title.clone(),
            text: v.words.reset_text.clone(),
            answers: [(v.words.yes.clone(), keys[3].to_owned()), (v.words.no.clone(), keys[4].to_owned())],
        }),
        text_box: v.text_box.clone(),
    }
}

/// The menu's picture for one `w` x `h`.
fn paint(v: &View, w: u32, h: u32) -> crate::panels::Pane {
    let fresh = card::painted_output().is_none();
    let picture = card::paint(&shown(v), (w, h));
    if fresh {
        // Clicks that came while the old picture was still on screen are for nothing.
        mouse::clear_menu_clicks();
    }
    picture
}

/// Opens the text box for `field`.
fn open_text_box(s: &mut State, field: textbox::Field) {
    let (text, max, masked) = match field {
        textbox::Field::Online(field) => online::field(&s.path, field),
        textbox::Field::ShotName => (crate::screenshot::names(), crate::screenshot::LONGEST, false),
    };
    s.menu.look.typing = Some(textbox::TextBox::new(field, text, max, masked));
    s.menu.look.choosing = None;
}

/// The text box done or cancelled: the words go to their row's field.
fn close_text_box(s: &mut State, outcome: textbox::Outcome) {
    let Some(tb) = s.menu.look.typing.take() else { return };
    if let textbox::Outcome::Done(text) = outcome {
        let n = match tb.field {
            textbox::Field::Online(field) => online::commit(&s.path, field, &text),
            textbox::Field::ShotName => return name_shots(s, &text),
        };
        s.menu.note = (!n.is_empty()).then_some(n);
    }
}

/// How screenshots are named from now on (nothing: as ever), and what the next one would be called.
fn name_shots(s: &mut State, pattern: &str) {
    let kept = crate::screenshot::set_names(Some(pattern));
    menu::set_value(s, SHOT_NAME, kept.as_deref());
    s.menu.note = crate::screenshot::next_name().map(|name| t("look.shot_name.done").replace("{name}", &name));
}

/// The menu's file keeps the pattern under this name.
pub(super) const SHOT_NAME: &str = "screenshot_name";

/// A key of the text box clicked.
fn text_key(s: &mut State, key: usize) {
    let Some(tb) = s.menu.look.typing.as_mut() else { return };
    tb.at = key;
    match tb.press(key, online::clipboard) {
        textbox::Outcome::Typing(_) => {}
        done => close_text_box(s, done),
    }
}

/// Whether the text box is open (it takes every key and button then).
pub(super) fn text_open(s: &State) -> bool {
    s.menu.look.typing.is_some()
}

/// One poll with the text box open: the menu's direction bits held, the pad's buttons now and
/// at the last poll, the keys pressed this poll and whether Ctrl is held. Whether to paint.
pub(super) fn text_poll(s: &mut State, held: u32, pad: u32, before: u32, keys: &[u8], fresh: &[u8], ctrl: bool, now: std::time::Instant) -> bool {
    let Some(tb) = s.menu.look.typing.as_mut() else { return false };
    // A letter key held (W, A, S, D move a keyboard player's stick) does not move the cursor.
    let held = if keys.iter().any(|&vk| textbox::typing_key(vk)) { 0 } else { held };
    let before_text = (tb.text.clone(), tb.at, tb.caps);
    // Keyboard arrows move on the keys too; Enter and Esc are the keyboard's Done and cancel.
    let mut outcome = tb.keys(fresh, ctrl, textbox::typed, online::clipboard);
    if outcome == textbox::Outcome::Typing(false) || outcome == textbox::Outcome::Typing(true) {
        let typed = matches!(outcome, textbox::Outcome::Typing(true));
        outcome = match tb.pad(held & (UP | DOWN | LEFT | RIGHT), pad, before, now, online::clipboard) {
            textbox::Outcome::Typing(c) => textbox::Outcome::Typing(c || typed),
            done => done,
        };
    }
    if pad != 0 {
        s.menu.look.pad = true;
    }
    match outcome {
        textbox::Outcome::Typing(_) => s.menu.look.typing.as_ref().is_some_and(|tb| (tb.text.clone(), tb.at, tb.caps) != before_text),
        done => {
            close_text_box(s, done);
            true
        }
    }
}

/// What the open text box shows.
fn text_box_view(s: &State) -> Option<card::TextBox> {
    let tb = s.menu.look.typing.as_ref()?;
    Some(card::TextBox {
        title: match tb.field {
            textbox::Field::Online(field) => t(online::field_title(field)).to_owned(),
            textbox::Field::ShotName => t("look.shot_name.title").to_owned(),
        },
        text: tb.shown(),
        keys: (0..textbox::KEYS).map(|k| tb.label(k)).collect(),
        at: tb.at,
        hint: t(if s.menu.look.pad { "look.text_box.pad" } else { "look.text_box.keys" }).to_owned(),
    })
}

#[cfg(test)]
mod restart_tests {
    use super::{Files, restart_of};

    #[test]
    fn the_usual_restart_fetches_the_files_what_is_picked_needs() {
        for files in [Files::Amd, Files::Intel] {
            assert_eq!(restart_of("look.save_restart", Some(files), |_| false), files.restart());
            assert_eq!(restart_of("look.save_restart", Some(files), |_| true), "look.save_restart");
            assert_eq!(restart_of("look.clear_shaders", Some(files), |_| false), "look.clear_shaders");
            assert_eq!(Files::of(files.restart()), Some(files));
        }
        assert_eq!(restart_of("look.save_restart", None, |_| false), "look.save_restart");
        assert_eq!(Files::of("look.save_restart"), None);
    }
}

#[cfg(test)]
mod offered_tests {
    use super::offered_entries;

    #[test]
    fn a_generator_of_one_picture_offers_nothing_past_2x() {
        // Six choices (off, 2x to 6x) and the default.
        assert_eq!(offered_entries(6, Some(1), 0), 3);
        assert_eq!(offered_entries(6, Some(3), 0), 5);
        assert_eq!(offered_entries(6, Some(5), 0), 7);
        assert_eq!(offered_entries(6, None, 0), 7);
        // 4x chosen before FSR was: it stays in sight.
        assert_eq!(offered_entries(6, Some(1), 4), 5);
        assert_eq!(offered_entries(6, Some(1), 6), 7);
    }
}
