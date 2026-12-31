//! The settings menu's new look: the whole
//! picture in a plum gradient, the tabs along the top, the rows of the tab
//! on the left and what the row picked does on the right. The rows, their
//! values and what changing them does are the menu's (`super::menu`); this
//! file says which tab and section a row is in and how it all looks.
//!
//! Painted on the processor with GDI (Bahnschrift and Verdana) into a
//! picture the size of the output only when something changes, and blended
//! over the game by each pixel's alpha (`clancy_gpu::overlay`): the
//! background 20% see-through, the text and the controls solid. The layout
//! is that of a 1920 x 1080 reference, scaled and kept in a 16:9 area in
//! the middle. M switches to the classic panel; if the picture cannot be
//! painted the classic panel is shown instead.
//!
//! In 2.0 the same rows are shown as a card at the right of the output, in the
//! performance panels' look (`clancy_gpu::overlay::card`), and the mouse
//! picks a row, changes its value, turns the tabs and scrolls the list
//! ([`on_mouse`]); `CLANCY_MENU_CARD=0` brings back the picture above.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;

use clancy_game::settings::{Page, When};
use clancy_gpu::overlay::card;

use crate::modules::gameinput::mouse;

use super::State;
use super::menu::{self, BACK, CONFIRM, DOWN, LEFT, NEXT_PAGE, PREV_PAGE, RESET, RESET_ALL, RIGHT, UP};

/// Where the cursor is in the new look.
#[derive(Default)]
pub(super) struct Place {
    tab: usize,
    /// Per tab: the row picked (an index into the tab's rows).
    row: Vec<usize>,
    /// Per tab, the list's vertical offset in the 1920 × 1080 reference layout.
    scroll: Vec<f32>,
    /// Asking whether to reset the tab's options to their defaults.
    ask_reset: bool,
    /// Choosing a value of the row from its list (Enter opened it): the
    /// value the cursor is on.
    pub(super) choosing: Option<usize>,
    /// The last input came from a pad: its buttons are shown at the foot.
    pub(super) pad: bool,
    /// The card's list's scroll per tab (its reference units), as last asked.
    card_scroll: Vec<f32>,
    /// The card keeps the row picked in sight (moved by the keys), or leaves the list where
    /// the wheel put it.
    follow: bool,
    /// The HDR calibration, while it shows over the menu (`super::hdrcal`): it takes the keys,
    /// the mouse and the middle of the output.
    pub(super) hdrcal: Option<super::hdrcal::Cal>,
    /// The reads of the display (`clancy_gpu::hdr::reported_reads`) taken by `super::hdrcal::poll`.
    pub(super) hdr_reads: u64,
}

/// A row of a tab: an option (an index into the state's) or the menu's style.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Item {
    Opt(usize),
    Style,
    Console,
    See,
    /// The size of the new look's text.
    Text,
    /// NVIDIA's shader heap.
    Heap,
    /// One of `super::extra::STARTS`.
    Start(usize),
    /// Writes every F10 setting to a shareable `.ini` (`super::share`).
    Export,
    /// Reads such a file, chosen in a dialog, and applies it.
    Import,
    /// Starts the game again (two presses).
    Restart,
    /// Keyboard driving (takes effect after a restart).
    KeyboardDriving,
    /// Opens the HDR calibration (`super::hdrcal`); dimmed while HDR10 is not presented.
    HdrCalibrate,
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
pub(super) const LAYOUT: &[(&str, &[(&str, &[&str])])] = &[
    (
        "look.tab.display",
        &[
            ("look.section.output", &["*console", "+output", "+display_mode", "resolution", "ultrawide_menus", "frame_rate", "vsync", "sync_interval"]),
            ("look.section.image", &["gamma", "exposure"]),
            ("look.section.hdr", &["hdr", "hdr_paper_white", "hdr_peak_nits", "*hdr_calibrate"]),
            ("look.section.effects", &["vignette", "film_grain", "lens_flares", "depth_of_field", "heat_haze"]),
            ("look.section.fov", &["fov_third_on_foot", "fov_third_vehicle", "fov_first_on_foot", "fov_first_vehicle"]),
            ("look.section.language", &["language"]),
            ("look.section.weather", &["weather_fix", "rain_fix"]),
            ("look.section.population", &["crowd_density", "traffic_density"]),
            ("look.section.output", &["+stretch"]),
            ("look.section.menu", &["*style", "*see", "*text", "*export", "*import", "*restart"]),
        ],
    ),
    (
        "look.tab.controls",
        &[
            ("look.section.mouse", &["+sensitivity", "+invert_y", "+wheel_invert"]),
            ("look.section.camera", &["first_person", "+vehicle_auto_center"]),
            ("look.section.vehicle", &["*keyboard_driving", "+flight_mouse"]),
            ("look.section.pad", &["+controls", "+prompts", "+ds_triggers", "+ds_trigger_strength", "+ds_lightbar", "+ds_haptics", "+haptics_gain"]),
        ],
    ),
    (
        "look.tab.hud",
        &[
            ("look.section.indicators", &["+advisor", "+perf_warnings"]),
            (
                "look.section.panels",
                &["+panel_shown", "+perf_overlay", "+panel_corner", "+panel_scale", "+panel_opacity", "+panel_color"],
            ),
            ("look.section.panel_small", &["+panel_small_detail"]),
        ],
    ),
    (
        "look.tab.memory",
        &[("look.section.memory", &["+stream_budget", "+card_budget", "*heap", "nvapi_cvv"])],
    ),
    (
        "look.tab.upscaling",
        &[
            (
                "look.section.upscaler",
                &[
                    "upscaler",
                    "scaling_mode",
                    "upscaler_mode",
                    "fsr4_model",
                    "dlss_rr",
                    "dlss_stabilise",
                    "fsr_ray_regen",
                    "neural_rendering",
                    "title_denoisers",
                    "upscaler_sharpening",
                ],
            ),
            ("look.section.detail", &["taa", "texture_detail", "gi_after_ultra", "+graphics_preset"]),
        ],
    ),
    (
        "look.tab.frames",
        &[
            ("look.section.generation", &["frame_generation", "frame_generator", "+fg_backend"]),
            ("look.section.compat", &["+mfg_unlocker"]),
            ("look.section.latency", &["reflex", "reflex_warp", "antilag2"]),
            ("look.section.blur", &["motion_blur", "motion_blur_limit", "motion_blur_scale"]),
        ],
    ),
];

/// The untested options' tabs, by their keys.
pub(super) const UNTESTED_TABS: [&str; 4] = ["look.tab.quality", "look.tab.shadows", "look.tab.textures", "look.tab.water"];

pub(super) fn untested_tab(key: &str) -> usize {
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
                            if k == "*style" {
                                return Some(Item::Style);
                            }
                            if k == "*see" {
                                return Some(Item::See);
                            }
                            if k == "*text" {
                                return Some(Item::Text);
                            }
                            if k == "*heap" {
                                return Some(Item::Heap);
                            }
                            if k == "*restart" {
                                return Some(Item::Restart);
                            }
                            if k == "*export" {
                                return Some(Item::Export);
                            }
                            if k == "*import" {
                                return Some(Item::Import);
                            }
                            if k == "*keyboard_driving" {
                                return Some(Item::KeyboardDriving);
                            }
                            if k == "*hdr_calibrate" {
                                return Some(Item::HdrCalibrate);
                            }
                            if let Some(key) = k.strip_prefix('+') {
                                return super::extra::start(key).map(Item::Start);
                            }
                            if k == "*console" {
                                return Some(Item::Console);
                            }
                            let o = find(k).filter(|&o| s.opts[o].def.page == Page::Picture)?;
                            placed[o] = true;
                            // Placed (not under "Other"), but left out on this PC.
                            (!super::hidden(s.opts[o].def)).then_some(Item::Opt(o))
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    // Tested options this layout does not name: under "Other" in the first tab.
    let other: Vec<Item> = (0..s.opts.len())
        .filter(|&o| !placed[o] && s.opts[o].def.page == Page::Picture)
        .map(Item::Opt)
        .collect();
    tabs[0].sections.push(Section { title: "look.section.other", items: other });
    let mut untested: Vec<Vec<Item>> = vec![Vec::new(); UNTESTED_TABS.len()];
    for (o, opt) in s.opts.iter().enumerate() {
        if opt.def.page == Page::Untested {
            untested[untested_tab(opt.def.key)].push(Item::Opt(o));
        }
    }
    for (name, items) in UNTESTED_TABS.iter().zip(untested) {
        tabs.push(Tab { name, sections: vec![Section { title: "look.section.untested", items }] });
    }
    for t in &mut tabs {
        t.sections.retain(|s| !s.items.is_empty());
    }
    tabs.retain(|t| !t.sections.is_empty());
    tabs
}

fn rows(tab: &Tab) -> Vec<Item> {
    tab.sections.iter().flat_map(|s| s.items.iter().copied()).collect()
}

fn t(key: &str) -> &str {
    clancy_core::i18n::text(key)
}

/// The new look's share of a press: `act`, the actions pressed or repeating.
/// How many values a row has and the index of the one it has, in the order
/// the help lists them; none for a row whose value is not chosen here.
fn values_of(s: &State, item: &Item) -> Option<(usize, usize)> {
    match *item {
        Item::Opt(o) if s.opts[o].env.is_none() => {
            let def = s.opts[o].def;
            // A switch: its two sides, off and on, and no default between them.
            if switch_row(&s.opts[o]) {
                return Some((2, usize::from(shown_on(&s.opts[o]))));
            }
            // Counted among the choices this card is offered (`super::choice_hidden`).
            let shown = |upto: usize| (0..upto).filter(|&at| !super::index_hidden(def, at)).count();
            Some((shown(def.choices.len() + 1), shown(menu::index(s.opts[o].wanted))))
        }
        Item::Style => Some((2, usize::from(menu::classic(s)))),
        Item::Text => Some((TEXTS.len(), TEXTS.iter().position(|t| t.0 == text_size(s).0).unwrap_or(0))),
        Item::Heap => {
            let now = super::extra::asked().or(super::extra::heap().flatten());
            Some((super::extra::HEAPS.len(), super::extra::HEAPS.iter().position(|&mb| Some(mb) == now).unwrap_or(0)))
        }
        Item::Start(i) if !super::extra::locked(i) => Some((super::extra::STARTS[i].values.len(), super::extra::current(s, i))),
        Item::See => Some((menu::SEES.len(), menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(0))),
        Item::Console if !menu::console_fixed() => Some((2, usize::from(menu::series_s(s)))),
        Item::KeyboardDriving => Some((2, usize::from(mouse::keyboard_driving_wanted()))),
        _ => None,
    }
}

/// The row given its value `to`, an index as [`values_of`] counts.
fn set_to(s: &mut State, item: Item, to: usize) {
    match item {
        // A switch's `to` is its side, which is its choice: written out, never the default.
        Item::Opt(o) if switch_row(&s.opts[o]) => menu::change(s, o, Some(to.min(1))),
        Item::Opt(o) => {
            // `to` counts the values the list shows, the hidden ones left out.
            let to = super::raw_index(s.opts[o].def, to);
            if menu::index(s.opts[o].wanted) != to {
                menu::change(s, o, menu::pick(to));
            }
        }
        Item::Style => {
            if (to == 1) != menu::classic(s) {
                menu::switch_style(s);
            }
        }
        Item::Text => menu::set_value(s, "text", (to != 0).then_some(TEXTS[to].0)),
        Item::Heap => {
            let mb = super::extra::HEAPS[to];
            let now = super::extra::asked().or(super::extra::heap().flatten());
            if Some(mb) != now && !super::extra::set_heap(mb) {
                s.menu.note = Some(t("look.heap.refused").to_owned());
            }
        }
        Item::Start(i) => {
            if !super::extra::selection(s, i).selected(to) {
                super::extra::set(s, i, to);
            }
        }
        Item::See => menu::set_see(s, menu::SEES[to]),
        Item::Console => {
            if (to == 1) != menu::series_s(s) {
                menu::switch_console(s);
            }
        }
        Item::KeyboardDriving => menu::set_keyboard_driving(s, to != 0),
        Item::Restart | Item::Export | Item::Import | Item::HdrCalibrate => {}
    }
}

/// The new look's share of a press: `act`, the actions pressed or repeating.
pub(super) fn act_on(s: &mut State, act: u32) {
    // The HDR calibration over the menu takes every key while it shows.
    if s.menu.look.hdrcal.is_some() {
        super::hdrcal::act(s, act);
        return;
    }
    let tabs = tabs(s);
    let n = tabs.len();
    s.menu.look.row.resize(n, 0);
    s.menu.look.tab = s.menu.look.tab.min(n - 1);
    let tab = s.menu.look.tab;
    // The keys keep the row picked in sight, from where the list shows now.
    s.menu.look.card_scroll.resize(n, 0.0);
    if !s.menu.look.follow
        && let Some((now, _)) = card::scroll_of(tab)
    {
        s.menu.look.card_scroll[tab] = now;
    }
    s.menu.look.follow = true;
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row[tab].min(list.len().saturating_sub(1));
    let armed = s.menu.note.as_deref() == Some(t("look.restart.again"));
    s.menu.note = None;
    // Reset the tab (A, Enter), every tab (X, Space), or nothing (B, Esc); nothing else.
    if s.menu.look.ask_reset {
        if act & (CONFIRM | RESET) != 0 {
            let items: Vec<Item> = if act & RESET != 0 { tabs.iter().flat_map(rows).collect() } else { list.clone() };
            for item in items {
                if let Item::Opt(o) = item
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
    // Choosing from the row's list: up and down move, Enter takes, back leaves.
    if let Some(k) = s.menu.look.choosing {
        // (A row of two values has no list: one that turned into a switch under the list, as
        // the title's first apply read its value, closes it.)
        let Some((n, _)) = list.get(at).and_then(|i| values_of(s, i)).filter(|&(n, _)| n > 2) else {
            s.menu.look.choosing = None;
            return;
        };
        if act & UP != 0 {
            s.menu.look.choosing = Some((k + n - 1) % n);
        } else if act & DOWN != 0 {
            s.menu.look.choosing = Some((k + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.look.choosing = None;
            set_to(s, list[at], k);
        } else if act & BACK != 0 {
            s.menu.look.choosing = None;
        }
        return;
    }
    if act & UP != 0 {
        s.menu.look.row[tab] = (at + list.len() - 1) % list.len();
    } else if act & DOWN != 0 {
        s.menu.look.row[tab] = (at + 1) % list.len();
    } else if act & PREV_PAGE != 0 {
        s.menu.look.tab = (tab + n - 1) % n;
    } else if act & NEXT_PAGE != 0 {
        s.menu.look.tab = (tab + 1) % n;
    } else if act & RESET_ALL != 0 {
        s.menu.look.ask_reset = true;
    } else if act & CONFIRM != 0
        && let Some((n, now)) = list.get(at).and_then(|i| values_of(s, i))
        && n > 2
    {
        s.menu.look.choosing = Some(now);
    } else if act & (LEFT | RIGHT | CONFIRM | RESET) != 0 {
        let back = act & LEFT != 0;
        match list.get(at) {
            Some(Item::Export) => {
                if act & CONFIRM != 0 {
                    s.menu.note = Some(super::share::export(s));
                }
            }
            Some(Item::Import) => {
                if act & CONFIRM != 0 {
                    s.menu.note = Some(super::share::start_import(s));
                }
            }
            Some(Item::HdrCalibrate) => {
                if act & CONFIRM != 0
                    && let Err(why) = super::hdrcal::open(s)
                {
                    s.menu.note = Some(t(why.key()).to_owned());
                }
            }
            Some(Item::Restart) => {
                if act & CONFIRM != 0 {
                    if !armed {
                        s.menu.note = Some(t("look.restart.again").to_owned());
                    } else if !restart() {
                        s.menu.note = Some(t("look.restart.failed").to_owned());
                    }
                }
            }
            Some(Item::Style) => {
                if act & RESET == 0 || menu::classic(s) {
                    menu::switch_style(s);
                }
            }
            Some(Item::Text) => {
                let now = TEXTS.iter().position(|t| t.0 == text_size(s).0).unwrap_or(0);
                let n = TEXTS.len();
                let to = if act & RESET != 0 { 0 } else if back { (now + n - 1) % n } else { (now + 1) % n };
                menu::set_value(s, "text", (to != 0).then_some(TEXTS[to].0));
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
            Some(&Item::Start(i)) if super::extra::STARTS[i].key == "graphics_preset" => {
                if act & CONFIRM != 0 {
                    super::extra::toggle_performance_preset(s);
                } else if act & RIGHT != 0 {
                    super::extra::apply_performance_preset(s);
                } else if act & (RESET | LEFT) != 0 {
                    super::extra::restore_performance_preset(s);
                }
            }
            Some(&Item::Start(i)) if super::extra::locked(i) => {
                s.menu.note = Some(t("look.start.fixed").to_owned());
            }
            Some(&Item::Start(i)) => {
                let n = super::extra::STARTS[i].values.len();
                let now = super::extra::current(s, i);
                let to = if act & RESET != 0 { 0 } else if back { (now + n - 1) % n } else { (now + 1) % n };
                super::extra::set(s, i, to);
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
            Some(&Item::Opt(o)) => match s.opts[o].def.env.filter(|_| s.opts[o].env.is_some()) {
                Some(var) => s.menu.note = Some(clancy_core::i18n::format("menu.note.fixed_by_env", &[&var])),
                None if act & RESET != 0 => menu::change(s, o, None),
                // A switch goes to its other side, either way, as the other off and on rows do.
                None if switch_row(&s.opts[o]) => turn_over(s, o),
                None => {
                    let count = s.opts[o].def.choices.len() + 1;
                    let now = menu::index(s.opts[o].wanted);
                    let def = s.opts[o].def;
                    let next = super::step(count, now, back, |at| super::index_hidden(def, at));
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

const LIST_TOP: f32 = 171.0;
const LIST_BOTTOM: f32 = 850.0;

#[derive(Clone)]
struct ListLayout {
    bounds: Vec<(f32, f32)>,
    scroll: f32,
}

impl ListLayout {
    fn new(lines: &[Line], picked: usize, previous: f32) -> Self {
        let mut y = LIST_TOP;
        let mut bounds = Vec::with_capacity(lines.len());
        for (i, line) in lines.iter().enumerate() {
            if i > 0 && matches!(line, Line::Heading(_)) {
                y += 30.0;
            }
            bounds.push((y, y + 68.0));
            y += 68.0;
        }
        let mut scroll = previous.clamp(0.0, (y - LIST_BOTTOM).max(0.0));
        if let Some(&(start, end)) = bounds.get(picked) {
            // Keep a section heading with its first row when scrolling back up.
            let start = if picked > 0 && matches!(lines[picked - 1], Line::Heading(_)) {
                bounds[picked - 1].0
            } else {
                start
            };
            scroll = scroll.clamp(end - LIST_BOTTOM, start - LIST_TOP);
        }
        Self { bounds, scroll }
    }
}

/// What the picture shows, read from the state under its lock, so that the
/// painting (at the present) needs nothing of it.
#[derive(Clone)]
struct View {
    chinese: bool,
    title: String,
    tabs: Vec<String>,
    tab: usize,
    lines: Vec<Line>,
    layout: ListLayout,
    picked: usize,
    help_title: String,
    help_text: String,
    options: Vec<(String, bool)>,
    /// The option the cursor is on while a value is chosen from the list.
    pub(super) choosing: Option<usize>,
    notes: Vec<String>,
    foot_note: Option<String>,
    pad: bool,
    ask_reset: bool,
    see: u8,
    /// The text's own scale (letters and button prompts, not the layout).
    text: f32,
    words: Words,
}

/// The look's own words in the language shown.
#[derive(Clone)]
struct Words {
    options: String,
    buttons: [(String, char); 5],
    reset_title: String,
    reset_text: String,
    yes: String,
    /// Every tab's options back to their defaults.
    all: String,
    no: String,
}

fn upper(text: &str, chinese: bool) -> String {
    if chinese { text.to_owned() } else { text.to_uppercase() }
}

/// The sizes of the new look's text: kept value, message key, scale.
const TEXTS: [(&str, &str, f32); 4] =
    [("small", "look.text.small", 1.0), ("medium", "look.text.medium", 1.12), ("large", "look.text.large", 1.25), ("xlarge", "look.text.xlarge", 1.4)];

fn text_size(s: &State) -> (&'static str, &'static str, f32) {
    let kept = menu::value(s, "text");
    TEXTS.iter().copied().find(|t| Some(t.0) == kept.as_deref()).unwrap_or(TEXTS[0])
}

/// The text size kept in the menu's file, by its name (`small` when none).
pub(super) fn text_name(s: &State) -> &'static str {
    text_size(s).0
}

/// The names of the text sizes, the default first.
pub(super) fn text_names() -> Vec<&'static str> {
    TEXTS.iter().map(|t| t.0).collect()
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

fn view(s: &mut State) -> View {
    let chinese = clancy_core::i18n::language().starts_with("zh");
    let tabs = tabs(s);
    let tab = s.menu.look.tab.min(tabs.len() - 1);
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let style_words = [t("look.menu_style.new").to_owned(), t("look.menu_style.classic").to_owned()];
    let console_words = [console_name(false).to_owned(), console_name(true).to_owned()];
    let mut lines = Vec::new();
    let mut picked = 0;
    let mut n = 0;
    let mut pending_any = false;
    for section in &tabs[tab].sections {
        lines.push(Line::Heading(upper(t(section.title), chinese)));
        for item in &section.items {
            if n == at {
                picked = lines.len();
            }
            n += 1;
            lines.push(match *item {
                Item::Style => Line::Row {
                    label: t("look.menu_style.label").to_owned(),
                    value: style_words[usize::from(menu::classic(s))].clone(),
                    values: style_words.to_vec(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Export => Line::Row {
                    label: t("look.share.export.label").to_owned(),
                    value: t("look.share.export.value").to_owned(),
                    values: vec![t("look.share.export.value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Import => Line::Row {
                    label: t("look.share.import.label").to_owned(),
                    value: t("look.share.import.value").to_owned(),
                    values: vec![t("look.share.import.value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Restart => Line::Row {
                    label: t("look.restart.label").to_owned(),
                    value: t("look.restart.value").to_owned(),
                    values: vec![t("look.restart.value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::HdrCalibrate => Line::Row {
                    label: t("look.hdrcal.label").to_owned(),
                    value: t("look.hdrcal.value").to_owned(),
                    values: vec![t("look.hdrcal.value").to_owned()],
                    control: Control::Choice,
                    dim: super::hdrcal::why_not(s).is_some(),
                    pending: false,
                },
                Item::KeyboardDriving => {
                    let on = mouse::keyboard_driving_wanted();
                    let pending = on != crate::vehicle::keyboard_driving();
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
                Item::Text => Line::Row {
                    label: t("look.text.label").to_owned(),
                    value: t(text_size(s).1).to_owned(),
                    values: TEXTS.iter().map(|x| t(x.1).to_owned()).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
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
                    let at = super::extra::selection(s, i);
                    let fixed = super::extra::locked(i);
                    let values: Vec<String> = o.values.iter().map(|v| super::extra::name(v.1).to_owned()).collect();
                    let off_on = o.values.len() == 2 && o.values.iter().all(|v| v.1.starts_with("menu.choice.o"));
                    Line::Row {
                        label: t(&format!("look.start.{}.label", o.key)).to_owned(),
                        value: at.custom.map_or_else(|| values[at.index].clone(), |sens| sens.to_string()),
                        control: if off_on { Control::Switch(o.values[at.index].0 == "1") } else { Control::Choice },
                        values,
                        dim: fixed,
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
                    let running = crate::console::current() == crate::console::Console::SeriesS;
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
                    let label = menu::setting_label(opt.def).to_owned();
                    let switch = switch_row(opt);
                    match &opt.env {
                        Some((text, number)) => Line::Row {
                            label,
                            value: text.clone(),
                            values: vec![text.clone()],
                            // Fixed by a variable: its side, dimmed, and no press moves it.
                            control: if switch { Control::Switch(*number >= 0.5) } else { Control::Choice },
                            dim: true,
                            pending: false,
                        },
                        // Off and on: always a switch, on the side the row stands on (the default's
                        // while it is left at default), never a list with the default among its values.
                        None if switch => {
                            let on = shown_on(opt);
                            // A change that waits for the next start is one that moves the side.
                            let pending = side(opt, opt.wanted) != side(opt, opt.running) && matches!(opt.when(s.live), When::Start(_));
                            pending_any |= pending;
                            let words = [t("menu.choice.off").to_owned(), t("menu.choice.on").to_owned()];
                            Line::Row { label, value: words[usize::from(on)].clone(), values: words.to_vec(), control: Control::Switch(on), dim: unused(s, opt), pending }
                        }
                        None => {
                            // The choices this card is offered (`super::choice_hidden`), the default first.
                            let picks: Vec<Option<usize>> = std::iter::once(None)
                                .chain((0..opt.def.choices.len()).filter(|&i| !super::index_hidden(opt.def, i + 1)).map(Some))
                                .collect();
                            let pending = opt.wanted != opt.running && matches!(opt.when(s.live), When::Start(_));
                            pending_any |= pending;
                            let values: Vec<String> = picks.iter().map(|&p| with_size(s, opt, p, opt.display_text(p))).collect();
                            let value = with_size(s, opt, opt.wanted, opt.display_text(opt.wanted));
                            Line::Row { label, value, values, control: Control::Choice, dim: unused(s, opt), pending }
                        }
                    }
                }
            });
        }
    }
    // The cost goes last, so that a long one is what the card cuts and not a warning.
    let mut cost_note = None;
    let (help_title, help_text, options, mut notes) = match list.get(at) {
        Some(Item::Style) => (
            t("look.menu_style.label").to_owned(),
            t("look.menu_style.about").to_owned(),
            vec![(style_words[0].clone(), !menu::classic(s)), (style_words[1].clone(), menu::classic(s))],
            Vec::new(),
        ),
        Some(Item::Export) => (
            t("look.share.export.label").to_owned(),
            clancy_core::i18n::format("look.share.export.about", &[&super::share::FILE_NAME]),
            Vec::new(),
            vec![t("look.share.effect").to_owned()],
        ),
        Some(Item::Import) => (
            t("look.share.import.label").to_owned(),
            t("look.share.import.about").to_owned(),
            Vec::new(),
            vec![t("look.share.effect").to_owned()],
        ),
        Some(Item::Restart) => (
            t("look.restart.label").to_owned(),
            t("look.restart.about").to_owned(),
            Vec::new(),
            Vec::new(),
        ),
        Some(Item::HdrCalibrate) => {
            // Why it is dimmed (a warning), then what Windows says of the display (plain).
            let mut notes: Vec<String> = super::hdrcal::why_not(s).map(|why| t(why.key()).to_owned()).into_iter().collect();
            notes.extend(super::hdrcal::windows_line().map(|line| format!("\t{line}")));
            (t("look.hdrcal.label").to_owned(), t("look.hdrcal.about").to_owned(), Vec::new(), notes)
        }
        Some(Item::KeyboardDriving) => (
            t("controls.keyboard_driving.label").to_owned(),
            t("controls.about.keyboard_driving").to_owned(),
            vec![
                (t("menu.choice.off").to_owned(), !mouse::keyboard_driving_wanted()),
                (t("menu.choice.on").to_owned(), mouse::keyboard_driving_wanted()),
            ],
            Vec::new(),
        ),
        Some(Item::Text) => (
            t("look.text.label").to_owned(),
            t("look.text.about").to_owned(),
            TEXTS.iter().map(|x| (t(x.1).to_owned(), x.0 == text_size(s).0)).collect(),
            Vec::new(),
        ),
        Some(Item::Heap) => {
            let read = super::extra::heap();
            let mut notes = vec![t("look.heap.admin").to_owned()];
            if read.is_none() {
                notes.push(t("look.heap.unknown").to_owned());
            }
            if let Some(a) = super::extra::asked() {
                notes.push(format!("\t{}", clancy_core::i18n::format("look.heap.asked", &[&heap_name(Some(a))])));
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
            let at = super::extra::selection(s, i);
            let mut notes = if super::extra::live_now(o) {
                Vec::new()
            } else {
                vec![t("look.console.next").to_owned()]
            };
            // What the value under the cursor costs (the one chosen while no list is open), after the warnings.
            let shown = s.menu.look.choosing.unwrap_or(at.index);
            cost_note = super::cost::note_for(o.key, o.values.get(shown).map(|v| v.0));
            if super::extra::locked(i) {
                notes.push(clancy_core::i18n::format("look.start.fixed_by", &[&o.first.unwrap_or("")]));
            } else if super::extra::fixed(i) {
                // The display-mode row: what goes first chooses only the start's mode.
                notes.push(clancy_core::i18n::format(&format!("look.start.{}.fixed_by", o.key), &[&super::display::fixed_by()]));
            }
            (
                t(&format!("look.start.{}.label", o.key)).to_owned(),
                t(&format!("look.start.{}.about", o.key)).to_owned(),
                o.values.iter().enumerate().map(|(j, v)| (super::extra::name(v.1).to_owned(), at.selected(j))).collect(),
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
            let running = crate::console::current() == crate::console::Console::SeriesS;
            let mut notes = vec![t("look.console.next").to_owned()];
            if menu::console_fixed() {
                notes.push(t("look.console.cli").to_owned());
            }
            notes.push(format!("\t{}", clancy_core::i18n::format("menu.status.this_run", &[&console_name(running)])));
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
            let short = clancy_core::i18n::text(if layer { "menu.value.default" } else { "menu.value.title" });
            let shown = opt.display_text(None);
            let whose = t(if layer { "look.default.layer_name" } else { "look.default.title_name" });
            // "Default (Clancy): DLSS ...", the value known after a colon.
            let detail = shown.strip_prefix(short).map(str::trim).and_then(|d| d.strip_prefix('(')).and_then(|d| d.strip_suffix(')'));
            let default_text = match detail {
                Some(d) if !d.is_empty() => format!("{whose}: {d}"),
                _ => whose.to_owned(),
            };
            let switch = switch_row(opt);
            let options: Vec<(String, bool)> = if switch {
                // The two sides, the one the row stands on marked; the default is told below.
                let on = shown_on(opt);
                (0..2).map(|i| (opt.display_text(Some(i)), on == (i == 1))).collect()
            } else {
                let mut options = vec![(with_size(s, opt, None, default_text), opt.wanted.is_none())];
                options.extend((0..opt.def.choices.len()).filter(|&i| !super::index_hidden(opt.def, i + 1)).map(|i| (with_size(s, opt, Some(i), opt.display_text(Some(i))), opt.wanted == Some(i))));
                options
            };
            let mut notes = Vec::new();
            if matches!(opt.def.key, "scaling_mode" | "upscaler_mode") {
                let (w, h) = output_size(s);
                notes.push(clancy_core::i18n::format("look.res.output", &[&format!("{w} × {h}")]));
                if unused(s, opt) {
                    notes.push(t(if opt.def.key == "scaling_mode" { "look.res.unused_upscaler" } else { "look.res.needs_upscaler" }).to_owned());
                }
            }
            match (&opt.env, opt.def.env) {
                (Some((text, _)), Some(var)) => notes.push(clancy_core::i18n::format("menu.effect.env", &[&var, text])),
                _ => {
                    let when = opt.when(s.live);
                    let soon = matches!(when, When::Now | When::Reset);
                    let running = if opt.wanted != opt.running && !soon {
                        clancy_core::i18n::format("menu.status.this_run", &[&opt.display_text(opt.running)])
                    } else {
                        super::ours_status(opt.def.target)
                    };
                    // A line after a tab: plain help under the pink note, in white.
                    notes.push(format!("{}\t{running}", super::file::when_localized(when)));
                }
            }
            if opt.env.is_none() && switch {
                // The default is not a value of the switch (the reset key goes back to it): what it is.
                let default = match default_on(opt) {
                    Some(on) => format!("{whose}: {}", t(if on { "menu.choice.on" } else { "menu.choice.off" })),
                    None => whose.to_owned(),
                };
                notes.push(format!("\t{default}"));
            } else if opt.env.is_none() {
                // What the first value, the default, is.
                let key = if opt.def.target.layer_default().is_some() { "look.default.layer" } else { "look.default.title" };
                notes.push(format!("	{}", t(key)));
            }
            // What the value under the cursor costs (the one chosen while no list is open), after the warnings.
            let shown = s.menu.look.choosing.map_or(menu::index(opt.wanted), |k| super::raw_index(opt.def, k));
            cost_note = super::cost::of_setting(opt.def, shown).map(super::cost::note);
            if s.manager.is_none() && opt.def.target.in_block() {
                notes.push(t("menu.status.no_hooks").to_owned());
            }
            (menu::setting_label(opt.def).to_owned(), menu::setting_about(opt.def).to_owned(), options, notes)
        }
        None => (String::new(), String::new(), Vec::new(), Vec::new()),
    };
    if tabs[tab].sections.iter().any(|s| s.title == "look.section.untested") {
        notes.insert(0, t("menu.page_about.untested").to_owned());
    }
    notes.extend(cost_note);
    let foot_note = match &s.menu.note {
        Some(note) => Some(note.clone()),
        None if pending_any => Some(t("look.pending_restart").to_owned()),
        None => None,
    };
    s.menu.look.scroll.resize(tabs.len(), 0.0);
    let layout = ListLayout::new(&lines, picked, s.menu.look.scroll[tab]);
    s.menu.look.scroll[tab] = layout.scroll;
    View {
        chinese,
        title: t("look.title").to_owned(),
        tabs: tabs.iter().map(|t_| upper(t(t_.name), chinese)).collect(),
        tab,
        lines,
        layout,
        picked,
        help_title: upper(&help_title, chinese),
        help_text,
        options,
        choosing: s.menu.look.choosing,
        notes,
        foot_note,
        pad: s.menu.look.pad,
        ask_reset: s.menu.look.ask_reset,
        see: menu::see(s),
        text: text_size(s).2,
        words: Words {
            options: t("look.options").to_owned(),
            buttons: [
                (upper(t("look.foot.reset_all"), chinese), 'Y'),
                (upper(t("look.foot.reset_default"), chinese), 'X'),
                (upper(t("look.foot.switch_tab"), chinese), 'T'),
                (upper(t("look.foot.select"), chinese), 'A'),
                (upper(t("look.foot.back"), chinese), 'B'),
            ],
            reset_title: upper(t("look.reset.title"), chinese),
            reset_text: t("look.reset.text").to_owned(),
            yes: upper(t("look.reset.yes"), chinese),
            all: upper(t("look.reset.all"), chinese),
            no: upper(t("look.reset.no"), chinese),
        },
    }
}

/// The card for the menu as `v` shows it.
fn card_of(s: &mut State, v: View) -> card::Menu {
    let tab = v.tab;
    s.menu.look.card_scroll.resize(v.tabs.len(), 0.0);
    let lines = v
        .lines
        .into_iter()
        .map(|l| match l {
            Line::Heading(title) => card::Line::Heading(title),
            Line::Row { label, value, values, control, dim, pending } => card::Line::Row {
                label,
                value,
                values,
                control: match control {
                    Control::Switch(on) => card::Control::Switch(on),
                    Control::Choice => card::Control::Choice,
                },
                dim,
                pending,
            },
        })
        .collect();
    card::Menu {
        tabs: v.tabs,
        tab,
        lines,
        picked: v.picked,
        scroll: s.menu.look.card_scroll[tab],
        follow: s.menu.look.follow,
        help_title: v.help_title,
        help_text: v.help_text,
        notes: v.notes,
        foot_note: v.foot_note,
        choosing: v.choosing,
        pad: v.pad,
        ask_reset: v.ask_reset,
        see: v.see,
        text: v.text,
        words: card::Words {
            title: t("look.title_card").to_owned(),
            buttons: [
                (t("look.foot.reset_all").to_owned(), 'Y'),
                (t("look.foot.reset_default").to_owned(), 'X'),
                (t("look.foot.switch_tab").to_owned(), 'T'),
                (t("look.foot.select").to_owned(), 'A'),
                (t("look.foot.back").to_owned(), 'B'),
            ],
            reset_title: t("look.reset.title").to_owned(),
            reset_text: t("look.reset.text").to_owned(),
            yes: t("look.reset.yes").to_owned(),
            all: t("look.reset.all").to_owned(),
            no: t("look.reset.no").to_owned(),
            on: t("menu.choice.on").to_owned(),
            off: t("menu.choice.off").to_owned(),
        },
    }
}

/// What the mouse did over the window while the menu shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouse {
    /// It moved.
    Move,
    /// The left button went down.
    Click,
    /// The wheel turned, in its steps of 120 (more than 0: away from the player).
    Wheel(i32),
}

/// The actions of the keys at the card's foot, as [`card::Words::buttons`] has them.
const FOOT_ACTIONS: [u32; 5] = [RESET_ALL, RESET, NEXT_PAGE, CONFIRM, BACK];
/// The answers to the reset question: the tab, every tab, no.
const RESET_ACTIONS: [u32; 3] = [CONFIRM, RESET, BACK];
/// The list scrolls this many rows at a step of the wheel.
const WHEEL_ROWS: f32 = 3.0;

/// The row (an index into the tab's rows) of the tab's list's line `line`: the list is each
/// section's heading, then its rows.
fn row_of_line(s: &State, line: usize) -> Option<usize> {
    let tabs = tabs(s);
    let tab = &tabs[s.menu.look.tab.min(tabs.len() - 1)];
    let mut at = 0;
    let mut row = 0;
    for section in &tab.sections {
        at += 1;
        for _ in &section.items {
            if at == line {
                return Some(row);
            }
            at += 1;
            row += 1;
        }
    }
    None
}

/// The card's share of what the mouse did, with the pointer over `hit` of the card (none: off
/// it). True if the menu is to be shown again.
pub(super) fn on_mouse(s: &mut State, event: Mouse, hit: Option<card::Hit>) -> bool {
    use card::Hit;
    let look = &mut s.menu.look;
    // (A click or the wheel: the foot shows the keyboard's keys. A move does not: a pad player
    // brushing the mouse keeps the pad's buttons.)
    if event != Mouse::Move {
        look.pad = false;
    }
    match event {
        // The pointer's light is the overlay's (`card::hover`): nothing is painted again.
        Mouse::Move => false,
        Mouse::Wheel(delta) if delta != 0 => {
            if look.choosing.is_some() {
                act_on(s, if delta > 0 { UP } else { DOWN });
                return true;
            }
            if look.ask_reset || hit.is_none() {
                return false;
            }
            let tab = look.tab;
            look.card_scroll.resize(tab + 1, 0.0);
            let shown = card::scroll_of(tab);
            let from = if look.follow { shown.map_or(look.card_scroll[tab], |s| s.0) } else { look.card_scroll[tab] };
            let most = shown.map_or(f32::MAX, |s| s.1);
            let to = (from - delta as f32 / 120.0 * WHEEL_ROWS * card::ROW).clamp(0.0, most.max(0.0));
            look.follow = false;
            let changed = to != look.card_scroll[tab];
            look.card_scroll[tab] = to;
            changed
        }
        Mouse::Wheel(_) => false,
        Mouse::Click => {
            match hit {
                Some(Hit::Close) => menu::close(s),
                Some(Hit::Tab(i)) => {
                    let n = tabs(s).len();
                    let look = &mut s.menu.look;
                    look.choosing = None;
                    look.tab = i.min(n - 1);
                    look.follow = true;
                    s.menu.note = None;
                }
                Some(Hit::Row(line)) => {
                    look.choosing = None;
                    if let Some(row) = row_of_line(s, line) {
                        pick_row(s, row);
                    }
                }
                Some(Hit::Arrow(line, right)) => {
                    s.menu.look.choosing = None;
                    if let Some(row) = row_of_line(s, line) {
                        pick_row(s, row);
                        act_on(s, if right { RIGHT } else { LEFT });
                    }
                }
                Some(Hit::Value(line)) => {
                    s.menu.look.choosing = None;
                    if let Some(row) = row_of_line(s, line) {
                        pick_row(s, row);
                        click_value(s, row);
                    }
                }
                Some(Hit::Choice(j)) if look.choosing.is_some() => {
                    look.choosing = Some(j);
                    act_on(s, CONFIRM);
                }
                Some(Hit::Button(i)) => act_on(s, FOOT_ACTIONS[i.min(FOOT_ACTIONS.len() - 1)]),
                Some(Hit::Reset(i)) if look.ask_reset => act_on(s, RESET_ACTIONS[i.min(RESET_ACTIONS.len() - 1)]),
                // Off the list of values open under a row: it closes.
                _ if look.choosing.is_some() => look.choosing = None,
                _ => return false,
            }
            true
        }
    }
}

/// Starts the game again (`super::extra::restart`); under test, counted instead.
fn restart() -> bool {
    #[cfg(test)]
    {
        tests::RESTARTS.with(|n| n.set(n.get() + 1));
        false
    }
    #[cfg(not(test))]
    super::extra::restart()
}

/// The tab's row `row` picked, as the keys would leave it. The line under the menu stays with
/// the row it is about (the restart's "again" waits for the second click on it).
fn pick_row(s: &mut State, row: usize) {
    let tab = s.menu.look.tab;
    s.menu.look.row.resize(tab + 1, 0);
    if s.menu.look.row[tab] != row {
        s.menu.note = None;
    }
    s.menu.look.row[tab] = row;
}

/// Whether the option's values are off and on, in that order: the menu draws it as a switch
/// ([`switch_row`]), and a press moves the switch to its other side and writes it out. Left at
/// default it is a switch too, on the side the default is ([`shown_on`]); only the reset key goes
/// back to the default, and no press passes through it.
fn is_switch(def: &clancy_game::settings::Setting) -> bool {
    matches!(def.choices, [off, on] if off.text == "off" && on.text == "on")
}

/// Whether the option's row is a switch now: it is off and on ([`is_switch`]) and the side it
/// stands on is known: a variable fixes it, the file has its value, or its default is known
/// ([`default_on`]). A field of the title's whose value the title has not applied yet
/// (`Opt::title`) is none of these: it is the list with the default among its values, which says
/// nothing of the side, and no press writes a side the title may not have.
fn switch_row(opt: &super::Opt) -> bool {
    is_switch(opt.def) && (opt.env.is_some() || opt.wanted.is_some() || default_on(opt).is_some())
}

/// The side of an off/on option a number is: on, off, or none if it is neither of its values.
fn side_of(def: &clancy_game::settings::Setting, number: f64) -> Option<bool> {
    let [off, on] = def.choices else { return None };
    let is = |at: f64| (number - at).abs() < 1e-4;
    if is(on.value) {
        Some(true)
    } else if is(off.value) {
        Some(false)
    } else {
        None
    }
}

/// The side an off/on option's default is: for one of the layer's own it is what the layer does
/// left at default (`Target::layer_default`); for a field of the title's it is the title's own
/// value, read when the title first applied its settings (`Opt::title`). None where it is not
/// known: such a field before the title applied them.
fn default_on(opt: &super::Opt) -> Option<bool> {
    default_side(opt, clancy_gpu::hdr::default_on())
}

/// [`default_on`] given whether the `hdr` row left at default is on (`clancy_gpu::hdr::default_on`:
/// `CLANCY_AUTO_HDR` with the display in HDR mode, the one variable that moves a default of the
/// layer's).
fn default_side(opt: &super::Opt, hdr_default: bool) -> Option<bool> {
    match opt.def.target.layer_default() {
        Some(_) if opt.def.target == clancy_game::settings::Target::HdrOutput && hdr_default => Some(true),
        Some("on") => Some(true),
        Some("off") => Some(false),
        Some(_) => None,
        None => opt.title.and_then(|number| side_of(opt.def, number)),
    }
}

/// The side an off/on option's `pick` stands for: its choice's, or the default's for none.
fn side(opt: &super::Opt, pick: super::Pick) -> Option<bool> {
    match pick {
        Some(i) => Some(i == 1),
        None => default_on(opt),
    }
}

/// The side the row's switch is drawn on: the variable's if one fixes it, else the file's value,
/// else the default's; off where that is not known (a field of the title's before the title
/// applied its settings: the one value the menu cannot tell, and does not make up).
fn shown_on(opt: &super::Opt) -> bool {
    match &opt.env {
        Some((_, number)) => *number >= 0.5,
        None => side(opt, opt.wanted).unwrap_or(false),
    }
}

/// The option `o`, a switch, on its other side, written out (the file then says `off` or `on`,
/// never `default`).
fn turn_over(s: &mut State, o: usize) {
    let on = shown_on(&s.opts[o]);
    menu::change(s, o, Some(usize::from(!on)));
}

/// Whether the tab's row is drawn as a switch, and on: an option whose values are off and on
/// (at default too: on the default's side), a start option of off and on, keyboard driving. None
/// for a row a variable or the command line fixes: it is drawn, dimmed, and does not turn.
fn switch_of(s: &State, item: Item) -> Option<bool> {
    match item {
        Item::Opt(o) if s.opts[o].env.is_none() => switch_row(&s.opts[o]).then(|| shown_on(&s.opts[o])),
        Item::Start(i) if !super::extra::locked(i) => {
            let o = &super::extra::STARTS[i];
            let off_on = o.values.len() == 2 && o.values.iter().all(|v| v.1.starts_with("menu.choice.o"));
            off_on.then(|| o.values[super::extra::selection(s, i).index].0 == "1")
        }
        Item::KeyboardDriving => Some(mouse::keyboard_driving_wanted()),
        _ => None,
    }
}

/// A click on the value of the tab's row `row` (picked): a switch drawn goes to its other side,
/// written out; any other value does what Enter does (a list opens, an action runs).
fn click_value(s: &mut State, row: usize) {
    let tabs = tabs(s);
    let Some(&item) = rows(&tabs[s.menu.look.tab.min(tabs.len() - 1)]).get(row) else {
        return;
    };
    match (item, switch_of(s, item)) {
        (Item::Opt(o), Some(_)) => {
            s.menu.note = None;
            s.menu.look.follow = true;
            turn_over(s, o);
        }
        (_, Some(_)) => act_on(s, RIGHT),
        _ => act_on(s, CONFIRM),
    }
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

/// The output size chosen (at the next start), else the console's default.
fn output_size(s: &State) -> (u32, u32) {
    match opt_of(s, "resolution").and_then(value_of) {
        Some(v) => clancy_game::settings::size_of(v),
        None if crate::console::current() == crate::console::Console::SeriesS => (1920, 1080),
        None => (3840, 2160),
    }
}

/// Whether DLSS or FSR upscales (the default is the layer's DLSS or FSR).
fn upscaler_on(s: &State) -> bool {
    opt_of(s, "upscaler").and_then(value_of).is_none_or(|v| v != 0.0)
}

/// Whether the option does nothing as the others stand.
fn unused(s: &State, opt: &super::Opt) -> bool {
    match opt.def.key {
        "scaling_mode" => upscaler_on(s),
        "upscaler_mode" => !upscaler_on(s),
        "fsr4_model" => clancy_gpu::fsr::fsr4_model_unused().is_some(),
        "dlss_stabilise" => clancy_gpu::stabilise::unused(),
        "fsr_ray_regen" => clancy_gpu::rayregen::dimmed(),
        "antilag2" => clancy_gpu::antilag::dimmed(),
        "neural_rendering" => clancy_gpu::nrnet::dimmed(),
        "hud_placement" | "hud_scale" => clancy_gpu::hud_layout::hud_rows_unused().is_some(),
        _ => false,
    }
}

/// The render size of a value of the render scale or of the upscaler's mode,
/// after its name: "2/3 · 1280 × 720".
fn with_size(s: &State, opt: &super::Opt, pick: Option<usize>, text: String) -> String {
    let (w, h) = output_size(s);
    let size = match opt.def.key {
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
                None => pick.map_or(0.5, |i| opt.def.choices[i].value),
            };
            let side = |x: u32| (((x as f64 * r) / 16.0).round() as u32 * 16).max(16);
            Some((side(w), side(h)))
        }
        _ => None,
    };
    match size {
        Some((a, b)) => format!("{text} · {a} × {b}"),
        None => text,
    }
}

/// Shows the menu as it stands in the new look, from the next present on.
/// False if it cannot be (the caller shows the classic panel).
pub(super) fn show(s: &mut State) -> bool {
    if s.opts.is_empty() {
        return false;
    }
    if s.menu.look.hdrcal.is_some() {
        super::hdrcal::show(s);
        return true;
    }
    let v = view(s);
    if clancy_gpu::overlay::cards() {
        card::show(card_of(s, v));
        return true;
    }
    // A first painting here, small, tells whether GDI paints at all.
    if paint(&v, 320, 180).is_none() {
        return false;
    }
    clancy_gpu::overlay::show_painted(Arc::new(move |w, h| paint(&v, w, h)));
    true
}

// ---------------------------------------------------------------- painting

type Rgb = (u8, u8, u8);

const PLUM_TL: Rgb = (0x5A, 0x2E, 0x63);
const PLUM_BL: Rgb = (0x45, 0x24, 0x56);
const PLUM_TR: Rgb = (0x92, 0x4D, 0x8A);
const PLUM_BR: Rgb = (0x5B, 0x25, 0x65);
const WHITE: Rgb = (0xFF, 0xFF, 0xFF);
const IVORY: Rgb = (0xFB, 0xF3, 0xED);
const LILAC: Rgb = (0xD5, 0xA2, 0xD4);
const INK: Rgb = (0x24, 0x00, 0x38);
const PINK: Rgb = (0xFD, 0x74, 0xAF);
const DIM: Rgb = (0xB8, 0x9C, 0xC0);

const TITLE_FACE: &str = "Bahnschrift SemiBold Condensed";
const HEAD_FACE: &str = "Bahnschrift SemiBold Condensed";
const BODY_FACE: &str = "Verdana";
const CHINESE_FACE: &str = "Microsoft YaHei UI";

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[repr(C)]
struct GdiSize {
    cx: i32,
    cy: i32,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn CreateDIBSection(
        hdc: *mut c_void,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, object: *mut c_void) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> *mut c_void;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn TextOutW(hdc: *mut c_void, x: i32, y: i32, text: *const u16, count: i32) -> i32;
    fn GetTextExtentPoint32W(hdc: *mut c_void, text: *const u16, count: i32, size: *mut GdiSize) -> i32;
    fn GdiFlush() -> i32;
}

const TRANSPARENT: i32 = 1;
const ANTIALIASED_QUALITY: u32 = 4;
const DEFAULT_CHARSET: u32 = 1;

type Font = (&'static str, u32, i32);

/// A DIB section to paint on: shapes into its pixels, text with GDI as it
/// comes (GDI leaves the alpha byte of the pixels it touched at 0, which
/// [`Canvas::finish`] makes solid).
struct Canvas {
    dc: *mut c_void,
    bitmap: *mut c_void,
    old: *mut c_void,
    bits: *mut u8,
    w: i32,
    h: i32,
    fonts: HashMap<Font, *mut c_void>,
    chinese: bool,
}

impl Canvas {
    fn new(w: u32, h: u32, chinese: bool) -> Option<Canvas> {
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                size: size_of::<BitmapInfoHeader>() as u32,
                width: w as i32,
                height: -(h as i32),
                planes: 1,
                bit_count: 32,
                compression: 0,
                size_image: 0,
                x_pels_per_meter: 0,
                y_pels_per_meter: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0],
        };
        // SAFETY: a DC and a DIB section of our own, released in `drop`.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT);
            Some(Canvas { dc, bitmap, old, bits: bits.cast(), w: w as i32, h: h as i32, fonts: HashMap::new(), chinese })
        }
    }

    fn px(&mut self) -> &mut [u8] {
        // SAFETY: the DIB section's pixels, 4 bytes each, ours while the canvas lives; GDI's
        // drawing so far is finished first.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize)
        }
    }

    fn font(&mut self, (face, px, weight): Font) -> *mut c_void {
        let face = if self.chinese { CHINESE_FACE } else { face };
        *self.fonts.entry((face, px, weight)).or_insert_with(|| {
            let name: Vec<u16> = face.encode_utf16().chain([0]).collect();
            // SAFETY: a font of our own, deleted in `drop`.
            unsafe { CreateFontW(-(px as i32), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, 0, 0, ANTIALIASED_QUALITY, 0, name.as_ptr()) }
        })
    }

    fn width(&mut self, text: &str, font: Font) -> f32 {
        let f = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = GdiSize { cx: 0, cy: 0 };
        // SAFETY: our DC and font; the text and size are ours.
        unsafe {
            SelectObject(self.dc, f);
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut size);
        }
        size.cx as f32
    }

    /// Text at `x` with its middle at `mid`.
    fn text(&mut self, x: f32, mid: f32, text: &str, font: Font, (r, g, b): Rgb) {
        let f = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let top = mid - font.1 as f32 * if font.0 == BODY_FACE { 0.70 } else { 0.62 };
        // SAFETY: our DC and font; the text is ours.
        unsafe {
            SelectObject(self.dc, f);
            SetTextColor(self.dc, u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16);
            TextOutW(self.dc, x.round() as i32, top.round() as i32, wide.as_ptr(), wide.len() as i32);
        }
    }

    fn text_right(&mut self, right: f32, mid: f32, text: &str, font: Font, rgb: Rgb) {
        let w = self.width(text, font);
        self.text(right - w, mid, text, font, rgb);
    }

    /// `text` cut with "…" to fit `room`.
    fn fitted(&mut self, text: &str, font: Font, room: f32) -> String {
        if self.width(text, font) <= room {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        for n in (0..chars.len()).rev() {
            let cut = chars[..n].iter().collect::<String>().trim_end().to_owned() + "…";
            if self.width(&cut, font) <= room {
                return cut;
            }
        }
        String::new()
    }

    /// `text` broken into lines no wider than `room`.
    fn wrap(&mut self, text: &str, font: Font, room: f32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        let cjk = text.chars().any(|c| clancy_core::i18n::char_width(c) > 1);
        let pieces: Vec<String> =
            if cjk { text.chars().map(String::from).collect() } else { text.split_whitespace().map(|w| format!("{w} ")).collect() };
        for p in pieces {
            let next = format!("{line}{p}");
            if !line.is_empty() && self.width(next.trim_end(), font) > room {
                lines.push(line.trim_end().to_owned());
                line = p;
            } else {
                line = next;
            }
        }
        if !line.trim().is_empty() {
            lines.push(line.trim_end().to_owned());
        }
        lines
    }

    /// `rgb` over pixel `(x, y)` by `a`; `solid`: the pixel becomes as solid as that much of it.
    // One argument per input of this per-frame drawing path.
    #[allow(clippy::too_many_arguments)]
    fn put(px: &mut [u8], w: i32, h: i32, x: i32, y: i32, (r, g, b): Rgb, a: f32, solid: bool) {
        if x < 0 || y < 0 || x >= w || y >= h || a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let i = (y * w + x) as usize * 4;
        let p = &mut px[i..i + 4];
        if a == 1.0 {
            // The mixing below gives the colour itself at 1.
            Self::fill(p, (r, g, b), solid);
            return;
        }
        p[0] = mix(p[0], b, a);
        p[1] = mix(p[1], g, a);
        p[2] = mix(p[2], r, a);
        if solid {
            let old = if p[3] == 0 { 255.0 } else { f32::from(p[3]) };
            p[3] = (old + (255.0 - old) * a).round().clamp(1.0, 255.0) as u8;
        }
    }

    // One argument per input of this per-frame drawing path.
    #[allow(clippy::too_many_arguments)]
    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: Rgb, a: f32, solid: bool) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        let (left, right) = ((x0.floor() as i32).max(0), (x1.ceil() as i32).min(w));
        // The columns a row covers whole (each one's share of the pixel is 1).
        let (whole_left, whole_right) = ((x0.ceil() as i32).max(left), (x1.floor() as i32).min(right));
        for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
            let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
            let mut x = left;
            while x < right {
                if x == whole_left && whole_left < whole_right && a * cy >= 1.0 {
                    // Covered whole by an opaque colour: the run is filled at once rather than
                    // mixed a pixel at a time (a full-screen panel at 4K is 8 million mixes).
                    let row = (y * w) as usize * 4;
                    Self::fill(&mut px[row + whole_left as usize * 4..row + whole_right as usize * 4], rgb, solid);
                    x = whole_right;
                    continue;
                }
                let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
                Self::put(px, w, h, x, y, rgb, a * cx * cy, solid);
                x += 1;
            }
        }
    }

    /// Every pixel of `px` (4 bytes each) becomes `rgb`, made solid with `solid`: what
    /// [`Canvas::put`] makes of a pixel an opaque colour covers whole.
    fn fill(px: &mut [u8], (r, g, b): Rgb, solid: bool) {
        for p in px.chunks_exact_mut(4) {
            p[..3].copy_from_slice(&[b, g, r]);
            if solid {
                p[3] = 255;
            }
        }
    }

    fn gradient(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, left: Rgb, right: Rgb) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        let span = (x1 - x0).max(1.0);
        for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(w) {
            let t = ((x as f32 + 0.5 - x0) / span).clamp(0.0, 1.0);
            let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
            let c = mix_rgb(left, right, t);
            for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
                let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
                Self::put(px, w, h, x, y, c, cx * cy, true);
            }
        }
    }

    // One argument per input of this per-frame drawing path.
    #[allow(clippy::too_many_arguments)]
    fn outline(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, t: f32, rgb: Rgb, a: f32) {
        self.rect(x0, y0, x1, y0 + t, rgb, a, true);
        self.rect(x0, y1 - t, x1, y1, rgb, a, true);
        self.rect(x0, y0 + t, x0 + t, y1 - t, rgb, a, true);
        self.rect(x1 - t, y0 + t, x1, y1 - t, rgb, a, true);
    }

    /// A shape by its signed distance (negative inside) over its box, smoothed at the edge.
    fn shape(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), rgb: Rgb, a: f32, solid: bool, d: impl Fn(f32, f32) -> f32) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in (y0.floor() as i32 - 1).max(0)..(y1.ceil() as i32 + 1).min(h) {
            for x in (x0.floor() as i32 - 1).max(0)..(x1.ceil() as i32 + 1).min(w) {
                let cover = (0.5 - d(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    Self::put(px, w, h, x, y, rgb, a * cover, solid);
                }
            }
        }
    }

    fn capsule(&mut self, x: f32, y: f32, w: f32, h: f32, rgb: Rgb) {
        let r = h / 2.0;
        let (ax, bx, cy) = (x + r, x + w - r, y + r);
        self.shape((x, y, x + w, y + h), rgb, 1.0, true, |px, py| {
            let qx = px.clamp(ax, bx);
            ((px - qx).powi(2) + (py - cy).powi(2)).sqrt() - r
        });
    }

    fn disc(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb) {
        self.shape((cx - r, cy - r, cx + r, cy + r), rgb, 1.0, true, |px, py| ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r);
    }

    fn ring(&mut self, cx: f32, cy: f32, r: f32, t: f32, rgb: Rgb) {
        self.shape((cx - r - t, cy - r - t, cx + r + t, cy + r + t), rgb, 1.0, true, |px, py| {
            (((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r).abs() - t / 2.0
        });
    }

    fn line(&mut self, (ax, ay): (f32, f32), (bx, by): (f32, f32), t: f32, rgb: Rgb) {
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        let r = t / 2.0;
        let b = (ax.min(bx) - r, ay.min(by) - r, ax.max(bx) + r, ay.max(by) + r);
        self.shape(b, rgb, 1.0, true, |px, py| {
            let s = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
            ((px - ax - s * dx).powi(2) + (py - ay - s * dy).powi(2)).sqrt() - r
        });
    }

    /// A chevron pointing left or right, its middle at `(x, y)`, `h` high.
    fn chevron(&mut self, x: f32, y: f32, h: f32, right: bool, rgb: Rgb) {
        let w = h * 0.45 * if right { 1.0 } else { -1.0 };
        let t = (h * 0.13).max(1.4);
        self.line((x - w / 2.0, y - h / 2.0), (x + w / 2.0, y), t, rgb);
        self.line((x + w / 2.0, y), (x - w / 2.0, y + h / 2.0), t, rgb);
    }

    /// The picture as RGBA: GDI's letters (alpha left at 0) made solid.
    fn finish(mut self) -> Vec<[u8; 4]> {
        to_rgba(self.px())
    }
}

/// BGRA pixels as RGBA, an alpha of 0 (left so by GDI's letters) made 255. At 4K this
/// conversion was a fifth of the painting: it goes a 32-bit word at a time with no branch, so
/// the compiler does several at once. Pixels that do not start on a word (a DIB section's
/// always do) take the same conversion from their bytes.
fn to_rgba(px: &[u8]) -> Vec<[u8; 4]> {
    fn rgba(bgra: u32) -> [u8; 4] {
        let swapped = (bgra & 0xFF00_FF00) | (bgra >> 16 & 0xFF) | (bgra & 0xFF) << 16;
        (swapped | (u32::from(swapped >> 24 == 0) * 0xFF00_0000)).to_le_bytes()
    }
    // SAFETY: any four initialised bytes are a valid `u32`.
    let (head, words, tail) = unsafe { px.align_to::<u32>() };
    if head.is_empty() && tail.is_empty() {
        words.iter().map(|&w| rgba(u32::from_le(w))).collect()
    } else {
        px.chunks_exact(4).map(|p| rgba(u32::from_le_bytes([p[0], p[1], p[2], p[3]]))).collect()
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: objects created by `new` and `font`, deselected before deletion.
        unsafe {
            SelectObject(self.dc, self.old);
            for &f in self.fonts.values() {
                DeleteObject(f);
            }
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

fn mix(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round().clamp(0.0, 255.0) as u8
}

fn mix_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    (mix(a.0, b.0, t), mix(a.1, b.1, t), mix(a.2, b.2, t))
}

/// The reference's measures scaled into the picture: `k` reference pixels to one, and the
/// 16:9 area's corner.
#[derive(Clone, Copy)]
struct Geo {
    k: f32,
    ox: f32,
    oy: f32,
    /// The text's own scale ([`TEXTS`]).
    text: f32,
}

impl Geo {
    fn x(&self, v: f32) -> f32 {
        self.ox + v * self.k
    }
    fn y(&self, v: f32) -> f32 {
        self.oy + v * self.k
    }
    fn s(&self, v: f32) -> f32 {
        v * self.k
    }
    fn px(&self, v: f32) -> u32 {
        (v * self.k * self.text).round().max(8.0) as u32
    }
}

/// A row's control at the right of the list, its middle at `mid`.
#[allow(clippy::too_many_arguments)]
fn draw_control(
    c: &mut Canvas,
    geo: Geo,
    control: Control,
    value: &str,
    values: &[String],
    mid: f32,
    arrow_right: f32,
    picked: bool,
    dim: bool,
    font: Font,
    label_end: f32,
    yes_no: (&str, &str),
) {
    let ink = if picked { INK } else if dim { DIM } else { WHITE };
    let chevron_h = geo.s(17.0);
    match control {
        Control::Switch(on) => {
            // The word, then the switch at the right.
            let (x, wd, ht) = (geo.x(875.0), geo.s(61.0), geo.s(28.0));
            let track = if on { PINK } else if picked { (0xB9, 0xA6, 0xBE) } else { (0x8F, 0x7B, 0x96) };
            c.capsule(x, mid - ht / 2.0, wd, ht, track);
            let r = ht / 2.0 - geo.s(3.0);
            let cx = if on { x + wd - ht / 2.0 } else { x + ht / 2.0 };
            c.disc(cx, mid, r, IVORY);
            c.text_right(geo.x(855.0), mid, if on { yes_no.0 } else { yes_no.1 }, font, ink);
        }
        Control::Choice => {
            // The value, its place in the list ("1 / 4"), then both arrows at the right.
            let left = geo.x(arrow_right - 36.0);
            let right = geo.x(arrow_right);
            let at = values.iter().position(|v| v == value);
            let mut end = geo.x(855.0);
            if let (Some(i), true) = (at, values.len() > 1) {
                let count = format!("{}  /  {}", i + 1, values.len());
                c.text_right(end, mid, &count, font, ink);
                end -= c.width(&count, font) + geo.s(26.0);
            }
            let room = (end - label_end - geo.s(40.0)).max(geo.s(200.0));
            let shown = c.fitted(value, font, room);
            c.text_right(end, mid, &shown, font, ink);
            if values.len() > 1 {
                c.chevron(left, mid, chevron_h, false, ink);
                c.chevron(right, mid, chevron_h, true, ink);
            }
        }
    }
}

/// A button's word and its key at the foot, ending at `right`. Where it begins.
#[allow(clippy::too_many_arguments)]
fn foot_button(c: &mut Canvas, geo: Geo, right: f32, mid: f32, word: &str, key: char, pad: bool, px: u32) -> f32 {
    let r = geo.s(17.0) * geo.text;
    let gap = geo.s(14.0) * geo.text;
    let key_font = (HEAD_FACE, geo.px(19.0), 400);
    let boxed = |c: &mut Canvas, k: &str| {
        let kw = c.width(k, key_font);
        let key_w = kw + geo.s(22.0);
        c.outline(right - key_w, mid - r, right, mid + r, geo.s(2.0).max(1.0), WHITE, 1.0);
        c.text(right - key_w + geo.s(11.0), mid, k, key_font, WHITE);
        key_w
    };
    let key_w = if key == 'T' {
        boxed(c, if pad { "LB / RB" } else { "Q / E" })
    } else if pad {
        let cx = right - r;
        c.ring(cx, mid, r - geo.s(1.0), geo.s(2.2), WHITE);
        let k = key.to_string();
        let kf = (HEAD_FACE, geo.px(22.0), 400);
        let kw = c.width(&k, kf);
        c.text(cx - kw / 2.0, mid, &k, kf, WHITE);
        2.0 * r
    } else {
        boxed(
            c,
            match key {
                'A' => "ENTER",
                'X' => "SPACE",
                'Y' => "F",
                _ => "ESC",
            },
        )
    };
    let font = (HEAD_FACE, px, 400);
    let ww = c.width(word, font);
    let x = right - key_w - gap - ww;
    c.text(x, mid, word, font, WHITE);
    x
}

/// The menu's background into `px` (BGRA, `w` by `h`): the plum gradient, darkest bottom
/// left, lightest top right, `alpha` solid.
fn background(px: &mut [u8], w: u32, h: u32, alpha: u8) {
    let (fw, fh) = ((w.max(2) - 1) as f32, (h.max(2) - 1) as f32);
    let row = w as usize * 4;
    // A row is made from its two ends' colours alone, and those change only every few rows:
    // a row with the same ends as the one above is a copy of it, not mixed again.
    let mut above = None;
    for y in 0..h as usize {
        let t = y as f32 / fh;
        let ends = (mix_rgb(PLUM_TL, PLUM_BL, t), mix_rgb(PLUM_TR, PLUM_BR, t));
        if above == Some(ends) {
            px.copy_within((y - 1) * row..y * row, y * row);
            continue;
        }
        above = Some(ends);
        let (l, r) = ends;
        for x in 0..w as usize {
            let col = mix_rgb(l, r, x as f32 / fw);
            let i = y * row + x * 4;
            px[i..i + 4].copy_from_slice(&[col.2, col.1, col.0, alpha]);
        }
    }
}

/// The question whether to reset the tab, over all of the menu and opaque everywhere.
fn paint_reset(c: &mut Canvas, v: &View, geo: Geo, w: u32, h: u32) {
    let help_font = (BODY_FACE, geo.px(25.0), 400);
    let (foot_mid, foot_px) = (geo.y(1036.0), geo.px(30.0));
    c.rect(0.0, 0.0, w as f32, h as f32, (0x72, 0x3A, 0x60), 1.0, true);
    let big = (HEAD_FACE, geo.px(80.0), 400);
    let mut yy = 448.0;
    for l in c.wrap(&v.words.reset_title, big, geo.s(900.0)) {
        c.text(geo.x(480.0), geo.y(yy), &l, big, WHITE);
        yy += 86.0;
    }
    let ly = yy - 86.0 + 53.0;
    c.gradient(geo.x(480.0), geo.y(ly), geo.x(1130.0), geo.y(ly) + geo.s(2.0).max(1.0), PINK, mix_rgb(PINK, (0x72, 0x3A, 0x60), 0.8));
    let mut ty = ly + 45.0;
    for l in c.wrap(&v.words.reset_text, help_font, geo.s(620.0)) {
        c.text(geo.x(480.0), geo.y(ty), &l, help_font, WHITE);
        ty += 39.0;
    }
    let mut right = geo.x(1884.0);
    right = foot_button(c, geo, right, foot_mid, &v.words.no, 'B', v.pad, foot_px);
    right -= geo.s(36.0);
    right = foot_button(c, geo, right, foot_mid, &v.words.all, 'X', v.pad, foot_px);
    right -= geo.s(36.0);
    foot_button(c, geo, right, foot_mid, &v.words.yes, 'A', v.pad, foot_px);
}

/// The picture of `v` for an output `w` x `h`.
fn paint(v: &View, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    paint_menu(v, w, h, true)
}

/// [`paint`]; `skip_covered`: with the reset question open, the menu it covers whole is not
/// painted under it (false only to show that this changes no pixel).
fn paint_menu(v: &View, w: u32, h: u32, skip_covered: bool) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    if w < 64 || h < 36 {
        return None;
    }
    let mut c = Canvas::new(w, h, v.chinese)?;
    let k = (w as f32 / 1920.0).min(h as f32 / 1080.0);
    let geo = Geo { k, ox: (w as f32 - 1920.0 * k) / 2.0, oy: (h as f32 - 1080.0 * k) / 2.0, text: v.text };
    if v.ask_reset && skip_covered {
        paint_reset(&mut c, v, geo, w, h);
        return Some((w, h, c.finish()));
    }
    // The background: the plum gradient (darkest bottom left, lightest top right), see-through.
    background(c.px(), w, h, (255.0 * (1.0 - f32::from(v.see) / 100.0)).round() as u8);
    let line_t = geo.s(1.5).max(1.0);
    let tab_font = (TITLE_FACE, geo.px(27.0), 400);
    let heading_font = (HEAD_FACE, geo.px(35.0), 400);
    let label_font = (BODY_FACE, geo.px(24.0), 400);
    let help_font = (BODY_FACE, geo.px(25.0), 400);
    let help_strong = (BODY_FACE, geo.px(25.0), 600);

    // The title and the tabs.
    c.text(geo.x(33.0), geo.y(45.0), &v.title, (TITLE_FACE, geo.px(37.0), 400), WHITE);
    // The tab bar: a narrow strip over the list's width, each tab a light see-through
    // block as wide as its name, slanted at both sides, the tab shown white with dark letters.
    // What does not fit is hidden, faded out where it begins; the strip slides so the tab shown
    // is in sight. The keys that turn the tabs at both ends.
    let (ty0, ty1) = (geo.y(77.0), geo.y(112.0));
    let tmid = (ty0 + ty1) / 2.0;
    let (key_l, key_r) = if v.pad { ("LB", "RB") } else { ("Q", "E") };
    let (room0, room1) = (geo.x(76.0), geo.x(985.0));
    let (pad_x, gap, slant, fade) = (geo.s(15.0), geo.s(6.0), geo.s(6.0), geo.s(56.0));
    let widths: Vec<f32> = v.tabs.iter().map(|n| c.width(n, tab_font) + 2.0 * pad_x).collect();
    let mut starts = Vec::with_capacity(widths.len());
    let mut x = 0.0;
    for wd in &widths {
        starts.push(x);
        x += wd + gap;
    }
    let row_len = x - gap;
    let room = room1 - room0;
    let shown_end = starts[v.tab] + widths[v.tab] + if v.tab + 1 < widths.len() { fade } else { 0.0 };
    let shift = (shown_end - room).max(0.0).min((row_len - room).max(0.0));
    // The strip's ground before the tabs: what hidden parts and the fade go back to.
    let (sx0, sx1) = (0u32, ((room1 + slant * 2.0 + geo.s(400.0)) as u32).min(w));
    let (sy0, sy1) = ((ty0.floor() as u32).saturating_sub(1), (ty1.ceil() as u32 + 1).min(h));
    let ground: Vec<[u8; 4]> = {
        let bits = c.px();
        (sy0..sy1)
            .flat_map(|y| (sx0..sx1).map(move |x| (x, y)))
            .map(|(x, y)| {
                let i = ((y * w + x) * 4) as usize;
                [bits[i], bits[i + 1], bits[i + 2], bits[i + 3]]
            })
            .collect()
    };
    for (i, name) in v.tabs.iter().enumerate() {
        let x0 = room0 + starts[i] - shift;
        let x1 = x0 + widths[i];
        if x1 <= room0 - slant || x0 >= room1 + slant {
            continue;
        }
        let active = i == v.tab;
        let (hh, s) = (ty1 - ty0, slant);
        // Both sides lean as "/": the bottom further left than the top.
        c.shape((x0 - s, ty0, x1 + s, ty1), WHITE, if active { 1.0 } else { 0.16 }, true, |px, py| {
            let off = s * ((py - ty0) / hh - 0.5);
            (x0 - off - px).max(px - (x1 - off)).max(ty0 - py).max(py - ty1)
        });
        let tw = c.width(name, tab_font);
        c.text(x0 + (widths[i] - tw) / 2.0, tmid, name, tab_font, if active { INK } else { WHITE });
    }
    // Past the ends: the ground again; just inside an end with more hidden past it, a fade to it.
    let (hidden_l, hidden_r) = (shift > 0.5, row_len - shift > room + 0.5);
    {
        let out = c.px();
        for y in sy0..sy1 {
            for x in sx0..sx1 {
                let fx = x as f32 + 0.5;
                let back = if fx < room0 || fx > room1 {
                    1.0
                } else if hidden_r && fx > room1 - fade {
                    (fx - (room1 - fade)) / fade
                } else if hidden_l && fx < room0 + fade {
                    ((room0 + fade) - fx) / fade
                } else {
                    0.0
                };
                if back > 0.0 {
                    let g = ground[((y - sy0) * (sx1 - sx0) + (x - sx0)) as usize];
                    let (i, k) = (((y * w + x) * 4) as usize, back.min(1.0));
                    for b in 0..3 {
                        out[i + b] = (f32::from(out[i + b]) * (1.0 - k) + f32::from(g[b]) * k).round() as u8;
                    }
                    // GDI's letters leave the alpha at 0: the ground's is kept.
                    out[i + 3] = g[3].max(out[i + 3]);
                }
            }
        }
    }
    let right_key = (room0 + row_len.min(room) + geo.s(35.0)).min(room1 + geo.s(35.0));
    for (kname, kx) in [(key_l, geo.x(48.0)), (key_r, right_key)] {
        let kf = (HEAD_FACE, geo.px(19.0), 700);
        let kw = c.width(kname, kf);
        let (bw, bh) = ((kw + geo.s(12.0)).max(geo.s(30.0)), geo.s(22.0));
        c.rect(kx - bw / 2.0, tmid - bh / 2.0, kx + bw / 2.0, tmid + bh / 2.0, WHITE, 1.0, true);
        c.text(kx - kw / 2.0, tmid, kname, kf, INK);
    }

    let (top, bottom) = (LIST_TOP, LIST_BOTTOM);
    let ys = &v.layout.bounds;
    let scroll = v.layout.scroll;
    let content_end = ys.last().map_or(top, |&(_, end)| end);
    let (lx0, lx1): (f32, f32) = (33.0, 970.0);
    let arrow_right = 925.0;
    let yes_no = (t("menu.choice.on"), t("menu.choice.off"));
    let mut counter = (0, 0);
    for (i, (l, &(y0, y1))) in v.lines.iter().zip(ys).enumerate() {
        if matches!(l, Line::Row { .. }) {
            counter.1 += 1;
            if i == v.picked {
                counter.0 = counter.1;
            }
        }
        let (y0, y1) = (y0 - scroll, y1 - scroll);
        if y0 < top - 0.5 || y1 > bottom + 0.5 {
            continue;
        }
        // A heading is not left at the foot without its first row.
        if matches!(l, Line::Heading(_)) && ys.get(i + 1).is_some_and(|&(_, next)| next - scroll > bottom + 0.5) {
            continue;
        }
        let mid = geo.y((y0 + y1) / 2.0);
        match l {
            Line::Heading(title) => c.text(geo.x(lx0), geo.y(y0 + 35.0), title, heading_font, WHITE),
            Line::Row { label, value, values, control, dim, pending } => {
                let picked = i == v.picked;
                let ink = if picked { INK } else if *dim { DIM } else { WHITE };
                if picked {
                    c.gradient(geo.x(lx0), geo.y(y0 + 2.0), geo.x(lx1), geo.y(y1 - 2.0), IVORY, LILAC);
                } else {
                    c.rect(geo.x(lx0), geo.y(y1) - line_t, geo.x(950.0), geo.y(y1), WHITE, 0.18, false);
                }
                if *pending {
                    c.disc(geo.x(lx0 + 7.0), mid, geo.s(3.5), PINK);
                }
                let label = c.fitted(label, label_font, geo.s(520.0));
                c.text(geo.x(lx0 + 16.0), mid, &label, label_font, ink);
                let label_end = geo.x(lx0 + 16.0) + c.width(&label, label_font);
                draw_control(&mut c, geo, *control, value, values, mid, arrow_right, picked, *dim, label_font, label_end, yes_no);
            }
        }
    }
    // Where the row picked is in the list, under it at the left: "17 / 24".
    if counter.0 > 0 {
        let (cf, cy) = ((BODY_FACE, geo.px(23.0), 400), geo.y(879.0));
        let here = counter.0.to_string();
        let rest = format!("  /  {}", counter.1);
        c.text(geo.x(lx0), cy, &here, cf, WHITE);
        let hw = c.width(&here, cf);
        c.text(geo.x(lx0) + hw, cy, &rest, cf, DIM);
    }
    // More above or below: a thin light bar at the list's right, as long as the part shown.
    let total = content_end - top;
    if total > bottom - top + 0.5 {
        let (bx0, bx1) = (geo.x(978.0), geo.x(985.0));
        let shown = (bottom - top) / total;
        let t0 = top + (bottom - top) * (scroll / total);
        let t1 = (t0 + (bottom - top) * shown).min(bottom);
        c.rect(bx0, geo.y(t0), bx1, geo.y(t1), WHITE, 0.3, true);
    }

    // The help on the right: the title level with the first heading, a pink line under it,
    // then the text 39 a line.
    let (hx0, hx1): (f32, f32) = (1182.0, 1869.0);
    let mut hy = top;
    c.text(geo.x(hx0), geo.y(hy + 35.0), &v.help_title, heading_font, WHITE);
    c.rect(geo.x(hx0), geo.y(hy + 63.0), geo.x(hx1), geo.y(hy + 63.0) + line_t, PINK, 0.9, true);
    hy += 109.0;
    let step = 39.0;
    for l in c.wrap(&v.help_text, help_font, geo.s(hx1 - hx0)) {
        c.text(geo.x(hx0), geo.y(hy), &l, help_font, WHITE);
        hy += step;
    }
    if v.options.len() > 1 {
        hy += 18.0;
        c.text(geo.x(hx0), geo.y(hy), &v.words.options, help_strong, WHITE);
        hy += 40.0;
        for (n, (o, current)) in v.options.iter().enumerate() {
            if hy > 960.0 {
                break;
            }
            if v.choosing == Some(n) {
                c.rect(geo.x(hx0), geo.y(hy - 19.0), geo.x(hx1), geo.y(hy + 19.0), WHITE, 0.25, true);
                c.rect(geo.x(hx0), geo.y(hy - 19.0), geo.x(hx0 + 6.0), geo.y(hy + 19.0), PINK, 0.9, true);
            }
            c.text(geo.x(hx0 + 26.0), geo.y(hy), o, if *current { help_strong } else { help_font }, if *current { IVORY } else { WHITE });
            hy += 38.0;
        }
    }
    if !v.notes.is_empty() {
        hy += 18.0;
        for note in &v.notes {
            // A line after a tab: plain help under the pink warning, in white.
            let (warn, plain) = note.split_once('\t').unwrap_or((note.as_str(), ""));
            for (part, ink, f) in [(warn, PINK, (BODY_FACE, geo.px(23.0), 400)), (plain, WHITE, help_font)] {
                for l in c.wrap(part, f, geo.s(hx1 - hx0)) {
                    if hy > 990.0 {
                        break;
                    }
                    c.text(geo.x(hx0), geo.y(hy), &l, f, ink);
                    hy += step;
                }
            }
        }
    }

    // The foot: what the menu says, and the buttons.
    let foot_mid = geo.y(1036.0);
    let foot_px = geo.px(30.0);
    let mut right = geo.x(1884.0);
    for (word, key) in v.words.buttons.iter().rev() {
        right = foot_button(&mut c, geo, right, foot_mid, word, *key, v.pad, foot_px);
        right -= geo.s(36.0);
    }
    if let Some(note) = &v.foot_note {
        let f = (BODY_FACE, geo.px(24.0), 400);
        let beside = right - geo.x(33.0);
        let (mid, room) = if c.width(note, f) <= beside { (foot_mid, beside) } else { (geo.y(990.0), geo.s(1851.0)) };
        let note = c.fitted(note, f, room);
        c.text(geo.x(33.0), mid, &note, f, PINK);
    }

    // Reset the tab? Over all of it.
    if v.ask_reset {
        paint_reset(&mut c, v, geo, w, h);
    }
    Some((w, h, c.finish()))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn untested_tabs() {
        assert_eq!(untested_tab("shadow_soft_shadows"), 1);
        assert_eq!(untested_tab("rt_local_shadows"), 1);
        assert_eq!(untested_tab("water_quality"), 3);
        assert_eq!(untested_tab("texture_distance_hd_models"), 2);
        assert_eq!(untested_tab("object_detail_distance"), 2);
        assert_eq!(untested_tab("lighting_quality"), 0);
    }

    // The input store initializes once per process. Run the named test again
    // with its own controls file and known environment defaults.
    pub(in crate::settings) fn with_controls(ini: &[u8], check: impl FnOnce(&mut State, &std::path::Path)) {
        const CHILD: &str = "CLANCY_TEST_F10_CONTROLS_CHILD";
        let thread = std::thread::current();
        let test = thread.name().expect("named test");
        let name = test.rsplit("::").next().unwrap();
        let scratch = |pid| std::env::temp_dir().join(format!("clancy-{name}-{pid}"));
        if std::env::var_os(CHILD).is_none() {
            let dir = scratch(std::process::id());
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("controls.ini");
            std::fs::write(&path, ini).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(CHILD, std::process::id().to_string())
                .env("CLANCY_CONTROLS_INI", &path)
                .env("CLANCY_MOUSE_SENS", "0.75")
                .env("CLANCY_MOUSE_INVERT_Y", "1")
                .env("CLANCY_WHEEL_SCROLL_INVERT", "1")
                .env("CLANCY_VEHICLE_AUTO_CENTER", "0")
                .output().unwrap();
            let _ = std::fs::remove_dir_all(dir);
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            return;
        }
        let parent: u32 = std::env::var(CHILD).unwrap().parse().unwrap();
        let path = scratch(parent).join("controls.ini");
        assert_eq!(mouse::controls_path(), path);
        let mut s = State {
            path: path.with_extension("settings.ini"),
            file: super::super::file::File::parse(""),
            opts: Vec::new(), menu: menu::Menu::default(), manager: None, live: false, applied: false,
        };
        check(&mut s, &path);
    }

    #[test]
    fn f10_controls_survive_a_key_rebind() {
        use super::super::extra::{STARTS, selection, start};
        let untouched = "; Caméra\r\nfocus = F\r\n";
        let ini = format!("{untouched}profile = custom\r\njump = E\r\nsensitivity = 1.48\r\ninvert_y = off\r\nwheel_invert = off\r\nvehicle_auto_center = on\r\n");
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(ini.encode_utf16().flat_map(u16::to_le_bytes));
        with_controls(&bytes, |s, path| {
            let sens = start("sensitivity").unwrap();
            let before = selection(s, sens);
            assert_eq!(before.custom, Some(1.48));
            assert_eq!(STARTS[sens].values[before.index].0, "1.5");
            assert!(!before.selected(before.index));
            set_to(s, Item::Start(sens), before.index);
            assert_eq!(mouse::look_sensitivity(), 1.5);
            assert!(selection(s, sens).selected(before.index));
            let one = STARTS[sens].values.iter().position(|&(v, _)| v == "1").unwrap();
            set_to(s, Item::Start(sens), one);
            assert_eq!(mouse::look_sensitivity(), 1.0);
            assert!(selection(s, sens).selected(one));
            // The first F10 save converts the UTF-16 fixture to UTF-8.
            assert!(std::fs::read_to_string(path).unwrap().starts_with(untouched));
            for key in ["invert_y", "wheel_invert", "vehicle_auto_center", "flight_mouse"] {
                assert!(selection(s, start(key).unwrap()).selected(0), "{key} from controls.ini");
            }
            for (key, value) in [("sensitivity", "2"), ("invert_y", "1"), ("wheel_invert", "1"), ("vehicle_auto_center", "auto"), ("flight_mouse", "1")] {
                let i = start(key).unwrap();
                let choice = STARTS[i].values.iter().position(|&(v, _)| v == value).unwrap();
                set_to(s, Item::Start(i), choice);
                assert!(selection(s, i).selected(choice), "{key}");
            }
            // The mouse flies at once, not at the next start.
            assert!(mouse::flight_mouse());
            mouse::rebind_control("jump", b'Q').unwrap();
            let after = std::fs::read_to_string(path).unwrap();
            assert!(after.starts_with(untouched));
            for line in ["jump = Q", "sensitivity = 2.00", "invert_y = 1", "wheel_invert = 1", "vehicle_auto_center = auto", "flight_mouse = 1"] {
                assert!(after.lines().any(|l| l == line), "{line} missing from {after}");
            }
            // Reset to defaults takes the line away, and the row and the mouse follow at once.
            if std::env::var_os("CLANCY_FLIGHT_MOUSE").is_none() {
                mouse::reset_defaults().unwrap();
                assert!(!mouse::flight_mouse());
                assert!(selection(s, start("flight_mouse").unwrap()).selected(0));
                assert!(!std::fs::read_to_string(path).unwrap().contains("flight_mouse"));
            }
        });
    }

    #[test]
    fn f10_reads_effective_values_and_updates_the_first_key_after_a_bom() {
        use super::super::extra::{STARTS, selection, start};
        let ini = "\u{FEFF}sensitivity = 2\r\nprofile = custom\r\ninvert_y = 1\r\nINVERT_Y = 0\r\nwheel_invert = 0\r\nwheel_invert =\r\n";
        with_controls(ini.as_bytes(), |s, path| {
            for (key, value) in [("sensitivity", "2"), ("invert_y", "0"), ("wheel_invert", "0"), ("vehicle_auto_center", "0")] {
                let i = start(key).unwrap();
                let choice = STARTS[i].values.iter().position(|&(v, _)| v == value).unwrap();
                assert!(selection(s, i).selected(choice), "{key}");
            }
            let i = start("sensitivity").unwrap();
            let choice = STARTS[i].values.iter().position(|&(v, _)| v == "3").unwrap();
            set_to(s, Item::Start(i), choice);
            let saved = std::fs::read_to_string(path).unwrap();
            assert_eq!(saved.lines().next(), Some("\u{FEFF}sensitivity = 3.00"));
            assert_eq!(saved.matches("sensitivity =").count(), 1);
        });
    }

    #[test]
    fn f10_can_override_all_four_environment_defaults() {
        use super::super::extra::{STARTS, selection, start};
        with_controls(b"profile = custom\r\njump = E\r\n", |s, path| {
            for (key, initial, edit, saved) in [
                ("sensitivity", "0.75", "2", "2.00"),
                ("invert_y", "1", "0", "0"),
                ("wheel_invert", "1", "0", "0"),
                ("vehicle_auto_center", "0", "auto", "auto"),
            ] {
                let i = start(key).unwrap();
                let values = STARTS[i].values;
                let index = |value: &str| values.iter().position(|&(v, _)| v == value).unwrap();
                assert_eq!(values_of(s, &Item::Start(i)), Some((values.len(), index(initial))), "{key}");
                set_to(s, Item::Start(i), index(edit));
                assert!(selection(s, i).selected(index(edit)), "{key}");
                let text = std::fs::read_to_string(path).unwrap();
                let line = format!("{key} = {saved}");
                assert!(text.lines().any(|l| l == line), "{line} missing from {text}");
            }
        });
    }

    #[test]
    fn the_display_tab_has_the_weather_rows_and_each_is_an_option() {
        let display = LAYOUT.iter().find(|(tab, _)| *tab == "look.tab.display").expect("display tab");
        let section = display.1.iter().find(|(title, _)| *title == "look.section.weather").map(|(_, keys)| *keys);
        assert_eq!(section, Some(&["weather_fix", "rain_fix"][..]));
        for key in ["weather_fix", "rain_fix"] {
            assert!(clancy_game::settings::SETTINGS.iter().any(|s| s.key == key), "{key} is no option");
        }
        // Its strings are in the catalog (every locale has every English key: `clancy_core::i18n`).
        for key in [
            "look.section.weather",
            "setting.weather_fix.label",
            "setting.weather_fix.about",
            "setting.rain_fix.label",
            "setting.rain_fix.about",
        ] {
            assert_ne!(clancy_core::i18n::text(key), key, "{key} has no text");
        }
    }

    #[test]
    fn the_display_tab_has_the_hdr_and_screen_effect_rows_and_each_is_an_option() {
        let display = LAYOUT.iter().find(|(tab, _)| *tab == "look.tab.display").expect("display tab");
        let section = |title: &str| display.1.iter().find(|(t, _)| *t == title).map(|(_, keys)| *keys);
        // (And the calibration's button after the rows it sets.)
        assert_eq!(section("look.section.hdr"), Some(&["hdr", "hdr_paper_white", "hdr_peak_nits", "*hdr_calibrate"][..]));
        assert_eq!(section("look.section.effects"), Some(&["vignette", "film_grain", "lens_flares", "depth_of_field", "heat_haze"][..]));
        for key in ["hdr", "hdr_paper_white", "hdr_peak_nits", "vignette", "film_grain", "lens_flares", "depth_of_field", "heat_haze", "motion_blur"] {
            assert!(clancy_game::settings::SETTINGS.iter().any(|s| s.key == key), "{key} is no option");
            assert!(
                LAYOUT.iter().flat_map(|(_, sections)| sections.iter()).any(|(_, keys)| keys.contains(&key)),
                "{key} has no row"
            );
        }
    }

    #[test]
    fn controls_tab_includes_keyboard_driving_toggle() {
        let controls = LAYOUT
            .iter()
            .find(|(tab, _)| *tab == "look.tab.controls")
            .expect("controls tab");
        assert!(
            controls
                .1
                .iter()
                .any(|(_, items)| items.contains(&"*keyboard_driving"))
        );
    }

    #[test]
    fn the_vehicle_section_has_the_mouse_flight_row() {
        let controls = LAYOUT.iter().find(|(tab, _)| *tab == "look.tab.controls").expect("controls tab");
        let vehicle = controls.1.iter().find(|(section, _)| *section == "look.section.vehicle").expect("vehicle section");
        assert!(vehicle.1.contains(&"+flight_mouse"));
        let i = super::super::extra::start("flight_mouse").expect("a start option");
        assert!(super::super::extra::live_now(&super::super::extra::STARTS[i]));
        // Every catalog has every key (checked in clancy-core); English has these.
        for key in ["look.start.flight_mouse.label", "look.start.flight_mouse.about", "controls.saved.flight_mouse"] {
            assert!(clancy_core::i18n::lookup(key).is_some(), "{key}");
        }
    }

    fn row(label: &str, control: Control) -> Line {
        Line::Row {
            label: label.into(),
            value: "b".into(),
            values: vec!["a".into(), "b".into()],
            control,
            dim: false,
            pending: true,
        }
    }

    fn sample(ask_reset: bool) -> View {
        let lines = vec![Line::Heading("H".into()), row("one", Control::Choice), row("two", Control::Switch(true))];
        View {
            layout: ListLayout::new(&lines, 1, 0.0),
            chinese: false,
            title: "CLANCY N. SETTINGS".into(),
            tabs: (0..7).map(|i| format!("TAB NUMBER {i}")).collect(),
            tab: 5,
            lines,
            picked: 1,
            help_title: "T".into(),
            help_text: "some help text that wraps".into(),
            options: vec![("a".into(), true), ("b".into(), false)],
            choosing: None,
            notes: vec!["note\tplain".into()],
            foot_note: Some("pending".into()),
            pad: false,
            ask_reset,
            see: 20,
            text: 1.0,
            words: Words {
                options: "Options".into(),
                buttons: [('Y', "RESET ALL"), ('X', "RESET"), ('T', "TAB"), ('A', "SELECT"), ('B', "BACK")].map(|(k, w)| (w.to_owned(), k)),
                reset_title: "RESET?".into(),
                reset_text: "text".into(),
                yes: "YES".into(),
                all: "EVERY TAB".into(),
                no: "NO".into(),
            },
        }
    }

    /// The background a row at a time paints what it did a pixel at a time.
    #[test]
    fn background_rows_are_the_gradient_at_every_pixel() {
        for (w, h) in [(64, 36), (300, 701), (1280, 720)] {
            let mut px = vec![0u8; (w * h * 4) as usize];
            background(&mut px, w, h, 204);
            let (fw, fh) = ((w - 1) as f32, (h - 1) as f32);
            for y in 0..h {
                let t = y as f32 / fh;
                let (l, r) = (mix_rgb(PLUM_TL, PLUM_BL, t), mix_rgb(PLUM_TR, PLUM_BR, t));
                for x in 0..w {
                    let col = mix_rgb(l, r, x as f32 / fw);
                    let i = ((y * w + x) * 4) as usize;
                    assert_eq!(px[i..i + 4], [col.2, col.1, col.0, 204], "{w}x{h} at {x},{y}");
                }
            }
        }
    }

    /// A rect with its whole runs filled gives the pixels each mixed one by one gave.
    #[test]
    fn rect_fills_as_each_pixel_mixed() {
        let (w, h) = (40, 24);
        // Whole and part pixels at the edges, opaque and see-through, past the canvas.
        let rects = [
            (0.0, 0.0, 40.0, 24.0, 1.0),
            (2.3, 1.6, 30.7, 20.2, 1.0),
            (-5.5, 3.0, 12.25, 9.75, 1.0),
            (4.0, 4.0, 4.6, 30.0, 1.0),
            (1.5, 2.5, 38.5, 21.5, 0.6),
            (10.0, 10.0, 20.0, 12.0, 1.7),
        ];
        for solid in [false, true] {
            for (x0, y0, x1, y1, a) in rects {
                let start: Vec<u8> = (0..w * h * 4).map(|i| (i * 37 % 251) as u8).collect();
                let mut c = Canvas::new(w as u32, h as u32, false).unwrap();
                c.px().copy_from_slice(&start);
                c.rect(x0, y0, x1, y1, PINK, a, solid);
                let mut want = start.clone();
                for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
                    let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
                    for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(w) {
                        let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
                        let (a, i) = ((a * cx * cy).min(1.0), ((y * w + x) * 4) as usize);
                        if a <= 0.0 {
                            continue;
                        }
                        let p = &mut want[i..i + 4];
                        (p[0], p[1], p[2]) = (mix(p[0], PINK.2, a), mix(p[1], PINK.1, a), mix(p[2], PINK.0, a));
                        if solid {
                            let old = if p[3] == 0 { 255.0 } else { f32::from(p[3]) };
                            p[3] = (old + (255.0 - old) * a).round().clamp(1.0, 255.0) as u8;
                        }
                    }
                }
                assert!(c.px() == want.as_slice(), "rect {x0},{y0} to {x1},{y1} at {a}, solid {solid}");
            }
        }
    }

    #[test]
    fn finish_gives_rgba_with_gdi_letters_solid() {
        let bgra = [1, 2, 3, 0, 10, 20, 30, 204, 7, 8, 9, 255];
        let want = [[3, 2, 1, 255], [30, 20, 10, 204], [9, 8, 7, 255]];
        let mut c = Canvas::new(3, 1, false).unwrap();
        c.px().copy_from_slice(&bgra);
        assert_eq!(c.finish(), want);
        // One byte off a word: the byte path gives the same.
        #[repr(align(4))]
        struct Word([u8; 13]);
        let mut bytes = Word([0; 13]);
        bytes.0[1..].copy_from_slice(&bgra);
        let off = &bytes.0[1..];
        assert_ne!(off.as_ptr() as usize % 4, 0, "the slice is meant to be off a word");
        assert_eq!(to_rgba(off), want);
    }

    /// The menu the reset question covers is not painted, and no pixel changes for it.
    #[test]
    fn the_reset_question_paints_the_same_without_the_menu_under_it() {
        for (w, h) in [(640, 360), (1280, 720)] {
            let v = sample(true);
            assert!(paint_menu(&v, w, h, true) == paint_menu(&v, w, h, false), "{w}x{h}");
        }
    }

    #[test]
    fn moving_up_from_the_bottom_moves_the_highlight_inside_the_list() {
        use crate::settings::{Opt, SETTINGS, file};
        let mut state = State {
            path: Default::default(),
            file: file::File::parse(""),
            opts: SETTINGS.iter().map(|def| Opt {
                def, wanted: None, running: None, queued: None, title: None, env: None,
            }).collect(),
            menu: Default::default(),
            manager: None,
            live: false,
            applied: false,
        };
        // Up on the first Display option wraps to the last one.
        act_on(&mut state, UP);
        let last = view(&mut state);
        assert_eq!(last.layout.bounds[last.picked].1 - last.layout.scroll, LIST_BOTTOM);
        act_on(&mut state, UP);
        let up = view(&mut state);
        assert!(up.picked < last.picked);
        assert_eq!(up.layout.scroll, last.layout.scroll);
        assert!(up.layout.bounds[up.picked].1 - up.layout.scroll < LIST_BOTTOM);

        act_on(&mut state, NEXT_PAGE);
        assert_eq!(view(&mut state).layout.scroll, 0.0);
        act_on(&mut state, PREV_PAGE);
        let back = view(&mut state);
        assert_eq!((back.picked, back.layout.scroll), (up.picked, up.layout.scroll));
    }

    fn a_state() -> State {
        use crate::settings::{Opt, SETTINGS, file};
        State {
            path: Default::default(),
            file: file::File::parse(""),
            opts: SETTINGS.iter().map(|def| Opt { def, wanted: None, running: None, queued: None, title: None, env: None }).collect(),
            menu: Default::default(),
            manager: None,
            live: false,
            applied: false,
        }
    }

    thread_local! {
        /// The restarts asked for on this thread ([`restart`]).
        pub(super) static RESTARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// The line of the tab's row `item`.
    fn line_of(s: &State, item: Item) -> usize {
        let list = rows(&tabs(s)[s.menu.look.tab]);
        let row = list.iter().position(|&i| i == item).expect("the row");
        (0..400).find(|&l| row_of_line(s, l) == Some(row)).expect("its line")
    }

    /// Two clicks on the restart's value restart the game, as two presses of Enter do; a click
    /// on another row in between starts over.
    #[test]
    fn two_clicks_on_restart_restart_the_game() {
        use card::Hit;
        let mut s = a_state();
        let line = line_of(&s, Item::Restart);
        RESTARTS.with(|n| n.set(0));
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Value(line))));
        assert_eq!(s.menu.note.as_deref(), Some(t("look.restart.again")));
        assert_eq!(RESTARTS.with(|n| n.get()), 0);
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Value(line))));
        assert_eq!(RESTARTS.with(|n| n.get()), 1);
        // Asked again, then another row picked: the next click asks again.
        on_mouse(&mut s, Mouse::Click, Some(Hit::Value(line)));
        on_mouse(&mut s, Mouse::Click, Some(Hit::Row(line - 1)));
        on_mouse(&mut s, Mouse::Click, Some(Hit::Value(line)));
        assert_eq!(RESTARTS.with(|n| n.get()), 1);
        assert_eq!(s.menu.note.as_deref(), Some(t("look.restart.again")));
    }

    /// Shows every tab once: the first look at the card finds out the host's card, and the rows
    /// of the card's maker (the FSR 4 model's) come and go with it, moving the rows after them.
    fn warm(s: &mut State) {
        let tab = s.menu.look.tab;
        for t in 0..tabs(s).len() {
            s.menu.look.tab = t;
            let _ = view(s);
        }
        s.menu.look.tab = tab;
    }

    /// The cursor on the row of the option `key` (its tab and place), and the option's index.
    fn go_to(s: &mut State, key: &str) -> usize {
        warm(s);
        let o = s.opts.iter().position(|o| o.def.key == key).unwrap_or_else(|| panic!("{key} is no option"));
        let tabs = tabs(s);
        let (tab, row) = tabs
            .iter()
            .enumerate()
            .find_map(|(t, tab)| rows(tab).iter().position(|&i| i == Item::Opt(o)).map(|r| (t, r)))
            .unwrap_or_else(|| panic!("{key} has no row"));
        s.menu.look.row.resize(tabs.len(), 0);
        s.menu.look.tab = tab;
        s.menu.look.row[tab] = row;
        o
    }

    /// What the card shows of the row under the cursor: its control and the value it says.
    fn shown(s: &mut State) -> (Control, String) {
        let v = view(s);
        match &v.lines[v.picked] {
            Line::Row { control, value, .. } => (*control, value.clone()),
            Line::Heading(h) => panic!("a heading, {h}"),
        }
    }

    /// An option that is off and on is a switch from the start, at default too, on the side its
    /// default is: the layer's own on what the layer does left at default, a field of the title's
    /// on the title's own value once the title has applied its settings. Before that its side is
    /// not known, and the row is the list with the default among its values: Enter opens it and
    /// writes nothing.
    #[test]
    fn an_off_on_option_at_default_is_a_switch_on_its_defaults_side() {
        let mut s = a_state();
        for (key, on) in [("vignette", true), ("film_grain", true), ("antilag2", true), ("weather_fix", clancy_game::settings::WEATHER_FIX_ON), ("rain_fix", true), ("first_person", false), ("ultrawide_menus", true), ("vsync", false), ("hdr", false)] {
            let o = go_to(&mut s, key);
            assert_eq!(s.opts[o].wanted, None, "{key}");
            let (control, value) = shown(&mut s);
            assert_eq!(control, Control::Switch(on), "{key} at default");
            assert_eq!(value, t(if on { "menu.choice.on" } else { "menu.choice.off" }), "{key}");
            assert_eq!(switch_of(&s, Item::Opt(o)), Some(on), "{key}");
            assert_eq!(values_of(&s, &Item::Opt(o)), Some((2, usize::from(on))), "{key}: two sides");
        }
        // A field of the title's, its value not read yet: no side is told. The list, the default
        // among its values (as for any option of three), and Enter opens it, writing nothing.
        let o = go_to(&mut s, "motion_blur");
        assert_eq!(s.opts[o].title, None);
        let (control, value) = shown(&mut s);
        assert_eq!((control, value), (Control::Choice, s.opts[o].display_text(None)), "the title's value not read yet");
        assert_eq!((switch_of(&s, Item::Opt(o)), values_of(&s, &Item::Opt(o))), (None, Some((3, 0))));
        act_on(&mut s, CONFIRM);
        assert_eq!((s.menu.look.choosing, s.opts[o].wanted), (Some(0), None), "the list opens");
        assert!(s.file.entries().all(|e| e.key != "motion_blur"), "nothing is written");
        act_on(&mut s, BACK);
        // The click on its value opens the list too, and does not turn anything.
        let line = line_of(&s, Item::Opt(o));
        assert!(on_mouse(&mut s, Mouse::Click, Some(card::Hit::Value(line))));
        assert_eq!((s.menu.look.choosing, s.opts[o].wanted), (Some(0), None));
        act_on(&mut s, BACK);
        // Read: the switch, on the side the title has it.
        for (title, on) in [(1.0, true), (0.0, false)] {
            s.opts[o].title = Some(title);
            assert_eq!(shown(&mut s).0, Control::Switch(on), "the title's {title}");
            assert_eq!(s.opts[o].wanted, None);
        }
        // The file's value wins over the default, either way, and a row with it is a switch
        // even where the title's value is not known.
        s.opts[o].wanted = Some(1);
        assert_eq!(shown(&mut s).0, Control::Switch(true));
        s.opts[o].title = None;
        assert_eq!(shown(&mut s).0, Control::Switch(true));
    }

    /// A list that is open when the title applies its settings (the row turns into a switch under
    /// it) closes at the next key and writes no side.
    #[test]
    fn a_list_open_under_a_row_that_becomes_a_switch_closes() {
        let mut s = a_state();
        let o = go_to(&mut s, "motion_blur");
        act_on(&mut s, CONFIRM);
        assert_eq!(s.menu.look.choosing, Some(0));
        s.opts[o].title = Some(1.0);
        act_on(&mut s, DOWN);
        assert_eq!((s.menu.look.choosing, s.opts[o].wanted), (None, None));
    }

    /// Where `CLANCY_AUTO_HDR` makes the `hdr` row left at default on (`clancy_gpu::hdr::default_on`:
    /// the variable, and a display Windows has in HDR) the switch says so; every other layer default
    /// is what `layer_default` tells.
    #[test]
    fn the_hdr_default_is_on_with_auto_hdr() {
        let s = a_state();
        let opt = |key: &str| s.opts.iter().find(|o| o.def.key == key).expect(key);
        assert_eq!((default_side(opt("hdr"), false), default_side(opt("hdr"), true)), (Some(false), Some(true)));
        for key in ["film_grain", "vsync", "weather_fix"] {
            assert_eq!(default_side(opt(key), true), default_side(opt(key), false), "{key}");
        }
    }

    /// An option of three values or more is a list, as it was: off, on and a third is no switch.
    #[test]
    fn an_option_of_three_values_or_more_stays_a_list() {
        let mut s = a_state();
        warm(&mut s);
        for key in ["reflex", "title_denoisers", "frame_generation", "taa", "upscaler_sharpening"] {
            let o = go_to(&mut s, key);
            assert!(!is_switch(s.opts[o].def), "{key}");
            assert_eq!(shown(&mut s).0, Control::Choice, "{key}");
            assert_eq!(switch_of(&s, Item::Opt(o)), None, "{key}");
            assert!(values_of(&s, &Item::Opt(o)).is_some_and(|(n, _)| n > 2), "{key}");
            // Enter opens its list; it does not turn a side.
            act_on(&mut s, CONFIRM);
            assert_eq!((s.menu.look.choosing, s.opts[o].wanted), (Some(0), None), "{key}");
            act_on(&mut s, BACK);
        }
        // And every other row of the menu that is no off/on option is a list or an action.
        for o in 0..s.opts.len() {
            let def = s.opts[o].def;
            if is_switch(def) || super::super::hidden(def) {
                continue;
            }
            let tabs = tabs(&s);
            if let Some((tab, row)) = tabs.iter().enumerate().find_map(|(t, tab)| rows(tab).iter().position(|&i| i == Item::Opt(o)).map(|r| (t, r))) {
                s.menu.look.row.resize(tabs.len(), 0);
                (s.menu.look.tab, s.menu.look.row[tab]) = (tab, row);
                assert_eq!(shown(&mut s).0, Control::Choice, "{} is no switch", def.key);
            }
        }
    }

    /// Every option of the menu that is off and on is drawn as a switch, whatever its default,
    /// and its default is a side the menu can tell: the layer's says `on` or `off`, or it is a
    /// field of the title's, whose default is the title's value.
    #[test]
    fn every_off_on_option_is_a_switch() {
        use clancy_game::settings::Target;
        let mut s = a_state();
        warm(&mut s);
        let (mut seen, mut fixed) = (0, 0);
        for o in 0..s.opts.len() {
            if !is_switch(s.opts[o].def) {
                continue;
            }
            let def = s.opts[o].def;
            match def.target.layer_default() {
                Some(text) => assert!(matches!(text, "on" | "off"), "{}: the default `{text}` is neither side", def.key),
                None => assert!(matches!(def.target, Target::Field { .. }), "{}: no default told", def.key),
            }
            if super::super::hidden(def) {
                continue;
            }
            let tabs = tabs(&s);
            let Some((tab, row)) = tabs.iter().enumerate().find_map(|(t, tab)| rows(tab).iter().position(|&i| i == Item::Opt(o)).map(|r| (t, r))) else {
                panic!("{} has no row", def.key);
            };
            s.menu.look.row.resize(tabs.len(), 0);
            (s.menu.look.tab, s.menu.look.row[tab]) = (tab, row);
            // A field of the title's is a switch once the title's value is read.
            if def.target.layer_default().is_none() {
                assert_eq!(shown(&mut s).0, Control::Choice, "{} before the title's value is read", def.key);
                s.opts[o].title = Some(0.0);
            }
            assert!(matches!(shown(&mut s).0, Control::Switch(_)), "{} is not a switch", def.key);
            // And a variable fixing it (for an option that has one): the switch, dimmed, on the
            // variable's side; no press turns it.
            if def.env.is_some() {
                s.opts[o].env = Some(("on".to_owned(), 1.0));
                let v = view(&mut s);
                let Line::Row { control, dim, .. } = &v.lines[v.picked] else { panic!("a heading") };
                assert_eq!((*control, *dim), (Control::Switch(true), true), "{} fixed by a variable", def.key);
                for act in [CONFIRM, RIGHT, LEFT, RESET] {
                    act_on(&mut s, act);
                    assert_eq!((s.opts[o].wanted, s.menu.look.choosing), (None, None), "{} fixed, act {act}", def.key);
                }
                assert_eq!(switch_of(&s, Item::Opt(o)), None, "{}: fixed, so a click is an Enter, which says it is fixed", def.key);
                s.opts[o].env = None;
                fixed += 1;
            }
            seen += 1;
        }
        assert!(seen >= 20, "{seen} off and on options seen");
        assert!(fixed >= 5, "{fixed} of them with a variable seen");
    }

    /// A press on a switch goes to its other side and writes it out: the keys that choose, the
    /// click, the pad's A. It never passes through the default, and no list opens; the reset key
    /// is what goes back to the default.
    #[test]
    fn a_press_on_a_switch_turns_it_over_without_passing_the_default() {
        use card::Hit;
        let mut s = a_state();
        // Off by default: the first press is on, the next off (written out, though it is the
        // default's side), and so on.
        let o = go_to(&mut s, "first_person");
        for act in [CONFIRM, RIGHT, LEFT, CONFIRM, RIGHT, LEFT] {
            let before = shown(&mut s).0;
            act_on(&mut s, act);
            assert_eq!(s.menu.look.choosing, None, "no list opens");
            let Control::Switch(was) = before else { panic!("a switch") };
            assert_eq!(s.opts[o].wanted, Some(usize::from(!was)), "act {act} from {was}");
            assert_eq!(shown(&mut s).0, Control::Switch(!was));
        }
        // On by default: the first press is off, written out; the default's side is not left alone.
        let o = go_to(&mut s, "film_grain");
        assert_eq!(shown(&mut s).0, Control::Switch(true));
        act_on(&mut s, CONFIRM);
        assert_eq!((s.opts[o].wanted, shown(&mut s).0), (Some(0), Control::Switch(false)));
        act_on(&mut s, CONFIRM);
        assert_eq!((s.opts[o].wanted, shown(&mut s).0), (Some(1), Control::Switch(true)));
        // The reset key goes back to the default, and the switch stays on its side.
        act_on(&mut s, RESET);
        assert_eq!((s.opts[o].wanted, shown(&mut s).0), (None, Control::Switch(true)));
        // The click does as the keys do, from the default as from a value written out.
        let line = line_of(&s, Item::Opt(o));
        for want in [Some(0), Some(1), Some(0)] {
            assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Value(line))));
            assert_eq!((s.menu.look.choosing, s.opts[o].wanted), (None, want));
        }
        // A field of the title's, the title's value known: from its side.
        let o = go_to(&mut s, "motion_blur");
        s.opts[o].title = Some(1.0);
        act_on(&mut s, RIGHT);
        assert_eq!(s.opts[o].wanted, Some(0), "on by the title, so the first press is off");
        // The file says so: what a restart reads back is the side, not `default`.
        let in_file = |s: &State| s.file.entries().find(|e| e.key == "motion_blur").map(|e| e.value.to_owned());
        assert_eq!(in_file(&s).as_deref(), Some("off"));
        // Resetting the tab (A on the question) takes every switch of it back to the default.
        act_on(&mut s, RESET_ALL);
        assert!(s.menu.look.ask_reset);
        act_on(&mut s, CONFIRM);
        assert!(!s.menu.look.ask_reset);
        assert_eq!(s.opts[o].wanted, None);
    }

    /// A switch that waits for the next start says so only when its side moves: on and back off
    /// is where it began, though the file now says `off` rather than `default`.
    #[test]
    fn a_switch_turned_back_to_where_it_ran_does_not_wait_for_a_restart() {
        let mut s = a_state();
        // Off by default, and read at the next start (the weather fix holds at once).
        let o = go_to(&mut s, "hdr");
        s.opts[o].running = s.opts[o].wanted;
        let waits = |s: &mut State| view(s).foot_note.as_deref() == Some(t("look.pending_restart"));
        assert!(!waits(&mut s));
        act_on(&mut s, CONFIRM);
        assert_eq!(s.opts[o].wanted, Some(1));
        assert!(waits(&mut s), "on, to be read at the next start");
        act_on(&mut s, CONFIRM);
        assert_eq!(s.opts[o].wanted, Some(0));
        assert!(!waits(&mut s), "off again: what runs");
    }

    /// The help beside a switch lists its two sides, the one it stands on marked, and says what
    /// the default is.
    #[test]
    fn the_help_beside_a_switch_names_its_sides_and_its_default() {
        let mut s = a_state();
        go_to(&mut s, "film_grain");
        let v = view(&mut s);
        assert_eq!(v.options, vec![(t("menu.choice.off").to_owned(), false), (t("menu.choice.on").to_owned(), true)]);
        let told = format!("\t{}: {}", t("look.default.layer_name"), t("menu.choice.on"));
        assert!(v.notes.contains(&told), "{:?}", v.notes);
        // A field of the title's: before its value is read the list, with its three values and the
        // old line about the default; once read, the switch and the default's side.
        let o = go_to(&mut s, "motion_blur");
        let v = view(&mut s);
        assert_eq!(v.options.len(), 3);
        assert!(v.notes.contains(&format!("\t{}", t("look.default.title"))), "{:?}", v.notes);
        s.opts[o].title = Some(0.0);
        let v = view(&mut s);
        assert_eq!(v.options.len(), 2);
        let told = format!("\t{}: {}", t("look.default.title_name"), t("menu.choice.off"));
        assert!(v.notes.contains(&told), "{:?}", v.notes);
    }

    /// With the menus' wide stage the title lays the HUD out with them: the HUD placement and
    /// HUD scale rows are dimmed and say why (switch the ultrawide menus off to use them).
    #[test]
    fn the_hud_rows_are_dim_and_say_why_with_the_menus_wide_stage() {
        let s = a_state();
        clancy_gpu::hud_layout::set_wide_stage((5160, 2160));
        for key in ["hud_placement", "hud_scale"] {
            let opt = s.opts.iter().find(|o| o.def.key == key).expect(key);
            assert!(unused(&s, opt), "{}", opt.def.key);
            assert_eq!(super::super::ours_status(opt.def.target), t("status.hud_follows_menus"));
        }
    }

    /// The HDR calibration's row: in a run that does not present HDR10 (a test's), Enter or a
    /// click on it opens nothing and says why, and the row is dimmed.
    #[test]
    fn the_hdr_calibration_row_says_why_it_cannot_open() {
        use card::Hit;
        let mut s = a_state();
        let line = line_of(&s, Item::HdrCalibrate);
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Value(line))));
        assert!(s.menu.look.hdrcal.is_none());
        let why = s.menu.note.clone().expect("why not");
        assert!(["look.hdrcal.off.windows", "look.hdrcal.off.layer", "look.hdrcal.off.restart"].iter().any(|k| t(k) == why), "{why}");
        let v = view(&mut s);
        assert!(matches!(&v.lines[v.picked], Line::Row { dim: true, .. }));
        assert_eq!(v.help_title, upper(t("look.hdrcal.label"), v.chinese));
        assert!(v.notes.first().is_some_and(|n| *n == why), "{:?}", v.notes);
    }

    /// The card in the languages whose letters are not Latin's or are longer, painted by the
    /// game's code from the menu's own rows, into `CLANCY_OVERLAY_PREVIEW` (nothing without it).
    #[test]
    #[ignore = "writes pictures to look at: CLANCY_OVERLAY_PREVIEW=<folder> cargo test -p clancy-hle f10_card_languages_preview -- --ignored"]
    fn f10_card_languages_preview() {
        let Some(dir) = std::env::var_os("CLANCY_OVERLAY_PREVIEW") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("the folder");
        for lang in ["en", "de", "ru", "pl", "zh-CN"] {
            clancy_core::i18n::set_language(Some(lang));
            for (tab, output) in [(0, (1920u32, 1080u32)), (0, (1280, 720)), (4, (1920, 1080))] {
                let mut s = a_state();
                s.menu.look.tab = tab;
                act_on(&mut s, DOWN);
                act_on(&mut s, DOWN);
                let v = view(&mut s);
                let m = card_of(&mut s, v);
                let hover = Some(card::Hit::Row(m.picked + 2));
                let png = card::preview_png(&m, output, hover);
                std::fs::write(dir.join(format!("f10-{lang}-tab{tab}-{}x{}.png", output.0, output.1)), png).expect("written");
            }
        }
        clancy_core::i18n::set_language(None);
    }

    /// The card's line of each row of the tab is that row, as the list has them.
    #[test]
    fn a_line_of_the_card_is_the_row_the_keys_would_pick() {
        let mut s = a_state();
        for tab in 0..3 {
            s.menu.look.tab = tab;
            let v = view(&mut s);
            let mut n = 0;
            for (i, line) in v.lines.iter().enumerate() {
                match line {
                    Line::Row { .. } => {
                        assert_eq!(row_of_line(&s, i), Some(n), "tab {tab} line {i}");
                        n += 1;
                    }
                    Line::Heading(_) => assert_eq!(row_of_line(&s, i), None, "tab {tab} line {i}"),
                }
            }
            assert_eq!(row_of_line(&s, v.lines.len()), None);
        }
    }

    /// The mouse picks a row, changes its value by an arrow or from its list, turns the tabs and
    /// scrolls the list; the keys bring the row picked back in sight.
    #[test]
    fn the_mouse_picks_changes_turns_and_scrolls() {
        use card::Hit;
        let mut s = a_state();
        let list = rows(&tabs(&s)[0]);
        // An option of the first tab with more than two values, and its line.
        let (row, o) = list
            .iter()
            .enumerate()
            .find_map(|(r, i)| match *i {
                Item::Opt(o) if s.opts[o].def.choices.len() > 2 => Some((r, o)),
                _ => None,
            })
            .expect("an option with a list");
        let line = (0..200).find(|&l| row_of_line(&s, l) == Some(row)).expect("its line");
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Row(line))));
        assert_eq!(s.menu.look.row[0], row);
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Arrow(line, true))));
        assert_eq!(s.opts[o].wanted, Some(0));
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Arrow(line, false))));
        assert_eq!(s.opts[o].wanted, None);
        // The value opens the list; a value of it is taken.
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Value(line))));
        assert_eq!(s.menu.look.choosing, Some(0));
        assert!(on_mouse(&mut s, Mouse::Wheel(-120), Some(Hit::Card)));
        assert_eq!(s.menu.look.choosing, Some(1));
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Choice(2))));
        assert_eq!((s.menu.look.choosing, s.opts[o].wanted), (None, Some(1)));
        // A click off the list open closes it and changes nothing.
        on_mouse(&mut s, Mouse::Click, Some(Hit::Value(line)));
        assert!(on_mouse(&mut s, Mouse::Click, None));
        assert_eq!((s.menu.look.choosing, s.opts[o].wanted), (None, Some(1)));
        // The wheel scrolls the list and lets the row picked go out of sight; a key brings it back.
        assert!(on_mouse(&mut s, Mouse::Wheel(-240), Some(Hit::Card)));
        assert!(s.menu.look.card_scroll[0] > 0.0 && !s.menu.look.follow);
        assert!(!on_mouse(&mut s, Mouse::Wheel(-120), None), "the wheel off the card");
        act_on(&mut s, DOWN);
        assert!(s.menu.look.follow);
        // A tab, the hover, the keys at the foot.
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Tab(2))));
        assert_eq!(s.menu.look.tab, 2);
        s.menu.look.pad = true;
        assert!(!on_mouse(&mut s, Mouse::Move, Some(Hit::Tab(1))), "a move paints nothing (the overlay lights it)");
        assert!(s.menu.look.pad, "a move keeps the pad's buttons at the foot");
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Button(2))));
        assert_eq!(s.menu.look.tab, 3);
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Button(0))));
        assert!(s.menu.look.ask_reset);
        assert!(on_mouse(&mut s, Mouse::Click, Some(Hit::Reset(2))));
        assert!(!s.menu.look.ask_reset);
        assert!(!s.menu.look.pad);
    }

    #[test]
    fn scrolling_up_keeps_the_heading_with_its_first_row() {
        let mut lines = vec![row("option", Control::Choice); 24];
        lines[9] = Line::Heading("section".into());
        let bottom = ListLayout::new(&lines, 23, 0.0);
        let up = ListLayout::new(&lines, 10, bottom.scroll);
        assert_eq!(up.bounds[9].0 - up.scroll, LIST_TOP);
        let short = ListLayout::new(&lines[..3], 2, up.scroll);
        assert_eq!(short.scroll, 0.0);
    }

    #[test]
    fn paints() {
        for ask in [false, true] {
            let (w, h, px) = paint(&sample(ask), 1280, 720).expect("painted");
            assert_eq!(px.len(), (w * h) as usize);
            assert!(px.iter().any(|p| p[3] == 255));
        }
        // The background is see-through.
        let (_, _, px) = paint(&sample(false), 1280, 720).unwrap();
        assert!(px.iter().any(|p| p[3] == 204));
    }

    #[test]
    fn the_tab_shown_is_solid_on_a_see_through_background() {
        let mut v = sample(false);
        (v.tab, v.see) = (0, 80);
        let (w, _, px) = paint(&v, 1920, 1080).expect("painted");
        // Inside the first tab, left of its name.
        assert_eq!(px[(80 * w + 84) as usize], [255; 4]);
    }

    /// A picture of the look in `CLANCY_MENU_SHOT` (a .ppm file), to compare by eye.
    #[test]
    #[ignore = "writes a picture; run with CLANCY_MENU_SHOT"]
    fn look_picture() {
        let Some(path) = std::env::var_os("CLANCY_MENU_SHOT") else { return };
        let (w, h, px) = paint(&sample(false), 1920, 1080).unwrap();
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        for p in px {
            ppm.extend_from_slice(&p[..3]);
        }
        std::fs::write(path, ppm).unwrap();
    }
}
