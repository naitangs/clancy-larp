//! How the panels look, as the player wants it: the options of Clancy's menu (`panel_*`, `stats_*`), each with the environment variable that says it
//! at the start.
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::super::page::Colour;

/// The parts of the whole panel that can be left out, by their variables and the menu's names.
const PARTS: [(&str, &str); 7] = [
    ("CLANCY_PANEL_FPS", "stats_fps"),
    ("CLANCY_PANEL_PICTURE", "stats_picture"),
    ("CLANCY_PANEL_GPU", "stats_gpu"),
    ("CLANCY_PANEL_MEMORY", "stats_memory"),
    ("CLANCY_PANEL_CPU", "stats_cpu"),
    ("CLANCY_PANEL_SPECS", "stats_specs"),
    ("CLANCY_PANEL_GRAPHS", "stats_graphs"),
];

/// One of them, by its place in [`PARTS`].
#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    Fps,
    Picture,
    Gpu,
    Memory,
    Cpu,
    Specs,
    Graphs,
}

/// The rest: variables and names.
const OTHERS: [(&str, &str); 5] = [
    ("CLANCY_PANEL_CORNER", "panel_corner"),
    ("CLANCY_PANEL_OPACITY", "panel_opacity"),
    ("CLANCY_PANEL_COLOR", "panel_color"),
    ("CLANCY_PANEL_SMALL_DETAIL", "panel_small_detail"),
    ("CLANCY_UI_PCT", "ui_pct"),
];

/// The colours of the small one's shade, at its corners (top left, top right, bottom left, bottom right); the first is the usual one.
const COLOURS: [(&str, [Colour; 4]); 10] = [
    ("black", [[0, 0, 0], [22, 22, 26], [0, 0, 0], [8, 8, 10]]),
    ("plum", [[90, 46, 99], [146, 77, 138], [69, 36, 86], [91, 37, 101]]),
    ("graphite", [[38, 40, 44], [62, 65, 70], [30, 32, 35], [44, 46, 50]]),
    ("navy", [[14, 24, 58], [32, 52, 104], [10, 18, 44], [18, 30, 70]]),
    ("petrol", [[8, 50, 60], [18, 88, 100], [6, 38, 46], [10, 58, 68]]),
    ("forest", [[16, 52, 30], [34, 90, 52], [12, 40, 22], [20, 58, 34]]),
    ("wine", [[76, 14, 30], [124, 30, 52], [58, 10, 22], [86, 18, 34]]),
    ("violet", [[52, 26, 96], [90, 52, 150], [40, 18, 76], [60, 30, 106]]),
    ("brown", [[64, 40, 22], [104, 70, 42], [50, 30, 16], [72, 46, 26]]),
    ("midnight", [[10, 12, 30], [26, 30, 64], [6, 8, 22], [14, 16, 38]]),
];

/// Where they lie along one side of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum End {
    /// Left, or at the top.
    Near,
    Middle,
    /// Right, or at the bottom.
    Far,
}

impl End {
    /// Where something begins that leaves `free` of the picture, `margin` from its edge.
    pub(super) fn begins(self, free: u32, margin: u32) -> u32 {
        match self {
            End::Near => margin.min(free),
            End::Middle => free / 2,
            End::Far => free.saturating_sub(margin),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Look {
    /// Where they lie across and down; none: `panel_side` of the settings says the side.
    pub(super) corner: Option<[End; 2]>,
    /// How dark their ground is (0 to 1).
    pub(super) opacity: f32,
    colour: usize,
    /// The small one says more than how fast it is.
    pub(super) detail: bool,
    /// How much larger than usual the cards are, in percent.
    pub(super) percent: Option<u32>,
    parts: [bool; PARTS.len()],
}

impl Default for Look {
    fn default() -> Look {
        Look { corner: None, opacity: 0.5, colour: 0, detail: true, percent: None, parts: [true; PARTS.len()] }
    }
}

impl Look {
    fn of(says: impl Fn(&str) -> Option<String>) -> Look {
        let mut look = Look::default();
        let names = OTHERS.into_iter().chain(PARTS);
        for (variable, key) in names {
            if let Some(value) = says(variable).filter(|v| !v.trim().is_empty()) {
                look.set(key, &value);
            }
        }
        look
    }

    /// An option by the menu's name for it; what is no value of it is its usual one. `false`: it is none of these.
    pub(super) fn set(&mut self, key: &str, value: &str) -> bool {
        let (value, usual) = (value.trim(), Look::default());
        let part = || value.trim_end_matches('%').parse::<f32>().ok().map(|n| n.clamp(0.0, 100.0) / 100.0);
        let off = matches!(value, "0" | "off" | "false" | "hidden");
        match key {
            "panel_corner" => {
                self.corner = match value {
                    "top-left" | "left" => Some([End::Near, End::Near]),
                    "top-right" | "right" => Some([End::Far, End::Near]),
                    "bottom-left" => Some([End::Near, End::Far]),
                    "bottom-right" => Some([End::Far, End::Far]),
                    "top-center" => Some([End::Middle, End::Near]),
                    "bottom-center" => Some([End::Middle, End::Far]),
                    _ => None,
                }
            }
            "panel_opacity" => self.opacity = part().unwrap_or(usual.opacity),
            "panel_color" => self.colour = COLOURS.iter().position(|c| c.0 == value).unwrap_or(0),
            "panel_small_detail" => self.detail = !off,
            "ui_pct" => self.percent = value.parse().ok().filter(|&n| n >= 50).map(|n: u32| n.min(400)),
            _ => match PARTS.iter().position(|p| p.1 == key) {
                Some(i) => self.parts[i] = !off,
                None => return false,
            },
        }
        true
    }

    pub(super) fn has(&self, part: Part) -> bool {
        self.parts[part as usize]
    }

    pub(super) fn colours(&self) -> &'static [Colour; 4] {
        &COLOURS[self.colour].1
    }
}

static LOOK: Mutex<Option<Look>> = Mutex::new(None);

fn held() -> MutexGuard<'static, Option<Look>> {
    LOOK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn from_start() -> Look {
    Look::of(|name| std::env::var(name).ok())
}

pub(super) fn now() -> Look {
    held().get_or_insert_with(from_start).clone()
}

/// The menu changes one of the options, by Clancy's name for it (`panel_corner`, `panel_opacity`, `panel_color`, `panel_small_detail`, `stats_*`): the
/// panel follows with its next figures. `false`: it is none of these.
pub(crate) fn set(key: &str, value: &str) -> bool {
    held().get_or_insert_with(from_start).set(key, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_come_from_the_start_and_from_the_menu() {
        assert_eq!(Look::of(|_| None), Look::default());
        let says = [("CLANCY_PANEL_CORNER", "bottom-right"), ("CLANCY_PANEL_OPACITY", "75"), ("CLANCY_PANEL_GRAPHS", "0")];
        let mut look = Look::of(|name| says.iter().find(|s| s.0 == name).map(|s| s.1.to_owned()));
        assert_eq!((look.corner, look.opacity, look.percent), (Some([End::Far, End::Far]), 0.75, None));
        assert!(look.set("panel_corner", "top-center"));
        assert_eq!(look.corner, Some([End::Middle, End::Near]));
        assert!(!look.has(Part::Graphs) && look.has(Part::Fps));
        assert!(look.set("panel_color", "navy") && look.set("stats_graphs", "") && look.set("panel_opacity", "much"));
        assert_eq!((look.colours()[0], look.has(Part::Graphs), look.opacity), ([14, 24, 58], true, 0.5));
        assert!(!look.set("vignette", "off") && !look.set("stats_cost", "1"));
        // Each part is where its name says.
        assert_eq!([Part::Fps, Part::Specs, Part::Graphs].map(|p| PARTS[p as usize].1), ["stats_fps", "stats_specs", "stats_graphs"]);
    }
}
