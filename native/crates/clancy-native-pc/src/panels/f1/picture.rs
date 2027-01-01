//! Clancy's F1 Picture and Screen effects rows that the base's menu did not
//! have (the rows themselves are `super::extra::STARTS` entries, placed by
//! `super::look::LAYOUT`): the PRESETS row, the rows that act at once
//! (SHARPENER, TEXTURE LOD BIAS), the names of the PC's cards for the GPU row,
//! and the rows whose feature this build does not have, shown dimmed.
//!
//! PRESETS (Clancy's `PRESETS`, `host/menu.rs`): a preset sets the rows it
//! names at once. Left and right show a preset, Enter applies it (as in
//! Clancy: a preset never changes the picture rows unseen); a row changed
//! by hand afterwards makes it CUSTOM again. Clancy's preset rows map onto
//! the base's own: the console, the resolution (Series X 2560x1440 or
//! 3840x2160, Series S 1920x1080), DLSS's mode as the upscaler's mode
//! (DLAA as native), and texture quality as the base's texture detail. Its
//! ray tracing and light rows are the rows other parts of the menu have for
//! the same switches (`CLANCY_MENU_RT`, `CLANCY_AMBIENT`,
//! `CLANCY_AMBIENT_SPECULAR`, `CLANCY_AMBIENT_AIR`), each set where there is
//! one with that value; repainted textures is not in this build (below).

use std::sync::Mutex;

use super::State;
use super::extra::{self, STARTS};
use super::menu;

/// The PRESETS row's key, a `STARTS` entry.
pub(super) const PRESET: &str = "picture_preset";

/// The presets in the row's order (after CUSTOM), from the most frames to
/// the best picture, as Clancy's `PRESETS`: console, Series X resolution,
/// Series S scene height, DLSS mode, ray tracing, light estimate,
/// reflection estimate, fog cap, repainted textures, texture quality.
#[rustfmt::skip]
const PRESETS: &[(&str, Preset)] = &[
    ("ultra", Preset { series_s: true, x_res: "1080to1440", s_res: "540", dlss: "performance", rt: "off", ambient: "", specular: "", air: "", painted: "", textures: "low" }),
    ("low", Preset { series_s: true, x_res: "1080to1440", s_res: "540", dlss: "performance", rt: "off", ambient: "0.8", specular: "1", air: "1", painted: "", textures: "half" }),
    ("medium", Preset { series_s: true, x_res: "1080to1440", s_res: "720", dlss: "quality", rt: "off", ambient: "0.8", specular: "1", air: "1", painted: "", textures: "half" }),
    ("high", Preset { series_s: false, x_res: "1080to1440", s_res: "720", dlss: "quality", rt: "off", ambient: "0.8", specular: "1", air: "1", painted: "", textures: "medium" }),
    ("veryhigh", Preset { series_s: false, x_res: "1440", s_res: "720", dlss: "dlaa", rt: "software", ambient: "0.8", specular: "1", air: "1", painted: "", textures: "" }),
    ("max", Preset { series_s: false, x_res: "4k", s_res: "720", dlss: "dlaa", rt: "hardware", ambient: "0.8", specular: "1", air: "1", painted: "4", textures: "" }),
];

/// One of Clancy's presets, by its own values.
#[derive(Clone, Copy, Debug)]
struct Preset {
    series_s: bool,
    x_res: &'static str,
    s_res: &'static str,
    dlss: &'static str,
    rt: &'static str,
    ambient: &'static str,
    specular: &'static str,
    air: &'static str,
    #[allow(dead_code)]
    painted: &'static str,
    textures: &'static str,
}

/// What a preset sets in this menu.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Set {
    /// The console of the next start (true: Series S).
    Console(bool),
    /// A title or layer option, by its key, to the choice of this text
    /// (`default`: the option's default).
    Opt(&'static str, &'static str),
    /// The start row whose variable this is, to this value.
    Start(&'static str, &'static str),
}

impl Preset {
    fn sets(&self) -> Vec<Set> {
        let resolution = if self.series_s {
            "1920x1080"
        } else if self.x_res == "4k" {
            "3840x2160"
        } else {
            "2560x1440"
        };
        // Series S: the scene's height is DLSS's mode (Clancy's `S_MODES`).
        let dlss = if self.series_s {
            match self.s_res {
                "540" => "performance",
                "626" => "balanced",
                "360" => "ultraperformance",
                _ => "quality",
            }
        } else {
            self.dlss
        };
        let mode = match dlss {
            "dlaa" => "native",
            "ultraperformance" => "ultra performance",
            other => other,
        };
        // Clancy's texture quality as the base's texture detail: half and
        // medium a level down, low two, full and high as they come.
        let detail = match self.textures {
            "low" => "2 levels down",
            "half" | "medium" => "1 level down",
            _ => "default",
        };
        vec![
            Set::Console(self.series_s),
            Set::Opt("resolution", resolution),
            Set::Opt("upscaler_mode", mode),
            Set::Opt("texture_detail", detail),
            Set::Start("CLANCY_AMBIENT", self.ambient),
            Set::Start("CLANCY_AMBIENT_SPECULAR", self.specular),
            Set::Start("CLANCY_AMBIENT_AIR", self.air),
        ]
    }
}

/// The start row of variable `var` and the index of `value` among its
/// values, if the menu has that row with that value.
fn start_of(var: &str, value: &str) -> Option<(usize, usize)> {
    let i = STARTS.iter().position(|o| o.first == Some(var))?;
    Some((i, STARTS[i].values.iter().position(|(v, _)| *v == value)?))
}

/// Whether `set` holds now; `None` where it cannot be set here (a value
/// the environment or the command line fixes, or no such row).
fn holds(s: &State, set: &Set) -> Option<bool> {
    match *set {
        Set::Console(series_s) => (!menu::console_fixed()).then(|| menu::series_s(s) == series_s),
        Set::Opt(key, text) => {
            let o = s.opts.iter().position(|o| o.def.key == key)?;
            let opt = &s.opts[o];
            if opt.env.is_some() {
                return None;
            }
            if !opt.ready {
                return None;
            }
            Some(opt.wanted == super::parse(opt.def, text)?)
        }
        Set::Start(var, value) => {
            let (i, at) = start_of(var, value)?;
            (!extra::fixed(i) && super::base::ready::start(STARTS[i].key)).then(|| extra::current(s, i) == at)
        }
    }
}

fn apply(s: &mut State, set: &Set) {
    if holds(s, set) != Some(false) {
        return;
    }
    match *set {
        Set::Console(_) => menu::switch_console(s),
        Set::Opt(key, text) => {
            if let Some(o) = s.opts.iter().position(|o| o.def.key == key)
                && let Some(pick) = super::parse(s.opts[o].def, text)
            {
                menu::change(s, o, pick);
            }
        }
        Set::Start(var, value) => {
            if let Some((i, at)) = start_of(var, value) {
                extra::set(s, i, at);
            }
        }
    }
}

/// The preset shown but not applied yet (left and right on the row), by
/// its index in the row's values.
static PENDING: Mutex<Option<usize>> = Mutex::new(None);

pub(super) fn pending() -> Option<usize> {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn set_pending(to: Option<usize>) {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = to;
}

/// The row's value (an index into its values) for start row `i`: for
/// PRESETS the preset shown, else the one applied while all of its rows
/// still hold (else CUSTOM); for any other row its kept value.
pub(super) fn current(s: &State, i: usize) -> usize {
    if STARTS[i].key != PRESET {
        return extra::current(s, i);
    }
    if let Some(p) = pending() {
        return p;
    }
    let kept = extra::current(s, i);
    let Some((_, preset)) = STARTS[i].values.get(kept).and_then(|(v, _)| PRESETS.iter().find(|(n, _)| n == v)) else {
        return 0;
    };
    if preset.sets().iter().all(|set| holds(s, set) != Some(false)) { kept } else { 0 }
}

/// Whether start row `i` is PRESETS.
pub(super) fn is_preset(i: usize) -> bool {
    STARTS[i].key == PRESET
}

/// Left or right on PRESETS: the preset before or after the one shown,
/// not applied yet. Its note asks for Enter.
pub(super) fn step_preset(s: &mut State, i: usize, back: bool) {
    let n = STARTS[i].values.len();
    let now = current(s, i);
    set_pending(Some(if back { (now + n - 1) % n } else { (now + 1) % n }));
    s.menu.note = Some(crate::panels::f1::base::core::i18n::text("look.start.picture_preset.ask").to_owned());
}

/// Enter on PRESETS: the preset shown is applied (CUSTOM: nothing changes).
pub(super) fn apply_preset(s: &mut State, i: usize, at: usize) {
    set_pending(None);
    let Some(&(name, _)) = STARTS[i].values.get(at) else { return };
    extra::set(s, i, at);
    let Some((_, preset)) = PRESETS.iter().find(|(n, _)| *n == name) else {
        return;
    };
    for set in preset.sets() {
        apply(s, &set);
    }
    tracing::info!("settings       menu: preset {name} applied");
    s.menu.note = Some(crate::panels::f1::base::core::i18n::text("look.start.picture_preset.done").to_owned());
}

/// Space on PRESETS: the preset shown goes back to the one in use.
pub(super) fn reset_preset(s: &mut State) {
    set_pending(None);
    s.menu.note = None;
}

/// Start row `key` was set to `value`: the rows that act at once in Clancy
/// do so here too.
pub(super) fn after_set(key: &str, value: &str) {
    match key {
        "sharpener" => crate::panels::f1::base::gpu::sharpen::set_sharpener(value),
        "mip_bias" => crate::panels::f1::base::gpu::mip_bias::set(value),
        _ => {}
    }
}

/// Whether start row `key` acts at once (no "at the next start" note).
pub(super) fn live(key: &str) -> bool {
    matches!(key, "sharpener" | "dlss_preset" | "picture_preset")
}

/// The name a start row's value is shown by: for the GPU row's cards, the
/// card's name (`crate::panels::f1::base::gpu::adapter::cards`), else the value's own.
pub(super) fn value_name(key: &str, value: &str, name: &'static str) -> String {
    if key == "adapter"
        && let Some(n) = value.strip_prefix('#').and_then(|n| n.parse::<usize>().ok())
    {
        return match crate::panels::f1::base::gpu::adapter::cards().get(n.wrapping_sub(1)) {
            Some(card) => card.clone(),
            None => crate::panels::f1::base::core::i18n::format("look.start.adapter.none", &[&n]),
        };
    }
    if key == "monitor"
        && let Some(n) = value.strip_prefix('#').and_then(|n| n.parse::<usize>().ok())
    {
        use crate::panels::f1::base::core::i18n::format;
        return match crate::system::screens::all().get(n.wrapping_sub(1)) {
            Some(screen) => {
                let [w, h] = screen.size();
                format(if screen.main() { "look.start.monitor.main" } else { "look.start.monitor.there" }, &[&n, &w, &h])
            }
            None => format("look.start.monitor.none", &[&n]),
        };
    }
    extra::name(name).to_owned()
}
