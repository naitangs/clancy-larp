//! Rows of the menu that are settings of this program (`crate::settings`): Clancy keeps them in the menu's own file, here they are in `settings.ini`
//! with all the others. A row whose setting this program gets later is found by its name.
use clancy_native_game::settings::Setting;

use crate::settings::{self, Shown};

/// Rows by Clancy's name for them, and the setting where it has another one here.
const NAMES: &[(&str, &str)] = &[("sharpener", "upscaler_sharpener"), ("screen_gradient", "dark_edges"), ("ray_tracing", "rays")];

fn name(row: &str) -> &str {
    NAMES.iter().find(|(of, _)| *of == row).map_or(row, |(_, name)| name)
}

/// Whether some row of the menu's start options is this setting.
pub(crate) fn has_row(setting: &str) -> bool {
    // (Two rows of the card for DLSS 5 are the first two, and the panel's corner has the side in it.)
    matches!(setting, "neural_rendering" | "neural_rendering_scale" | "panel_side") || NAMES.iter().any(|(_, name)| *name == setting) || super::super::extra::STARTS.iter().any(|o| o.key == setting)
}

fn shown(row: &str) -> Option<Shown> {
    let name = name(row);
    settings::shown().into_iter().find(|o| o.def.key == name)
}

/// Values of rows that the settings have by another word.
const WORDS: &[(&str, &str, &str)] = &[
    ("weather", "classic", "varied"),
    ("leave_out", "", "run"),
    ("mip_bias", "", "off"),
];

/// Which of the setting's choices a value of the row is; the inner nothing: none, so that it is what it is by itself. Nothing: there is no such choice.
fn choice(row: &str, value: &str, of: &Setting) -> Option<Option<usize>> {
    let find = |word: &str| of.choices.iter().position(|c| c.text.eq_ignore_ascii_case(word));
    let word = WORDS.iter().find(|(r, v, _)| (*r, *v) == (row, value)).map_or(value, |(.., word)| word);
    if row == "leave_out" && !value.is_empty() {
        return find("left out").map(Some);
    }
    if let Some(i) = find(word).or_else(|| find(&format!("{word}%"))) {
        return Some(Some(i));
    }
    if matches!(word, "" | "default") {
        return Some(None);
    }
    let switch = match word {
        "0" => find("off"),
        "1" => find("on"),
        _ => None,
    };
    let number = || {
        let n = word.parse::<f64>().ok()?;
        of.choices.iter().position(|c| (c.value - n).abs() < 1e-6)
    };
    switch.or_else(number).map(Some)
}

/// Which of the row's `values` counts now. Nothing: it is no setting of this program.
pub(crate) fn now(row: &str, values: &[(&str, &str)]) -> Option<usize> {
    let o = shown(row)?;
    let place = |word: &str| o.def.choices.iter().position(|c| c.text.eq_ignore_ascii_case(word));
    let pick = match &o.fixed {
        Some((value, _)) => place(value),
        None => o.pick,
    };
    let of = |pick: Option<usize>| values.iter().position(|(value, _)| choice(row, value, o.def) == Some(pick));
    // (Of a value between the row's the nearest.)
    let nearest = || {
        let is = o.def.choices[pick.or_else(|| place(&o.usual))?].value;
        let far = |value: &str| choice(row, value, o.def).flatten().map_or(f64::MAX, |i| (o.def.choices[i].value - is).abs());
        (0..values.len()).min_by(|&a, &b| far(values[a].0).total_cmp(&far(values[b].0)))
    };
    Some(of(pick).or_else(|| of(Some(place(&o.usual)?))).or_else(nearest).unwrap_or(0))
}

/// The player chose one of the row's values. Nothing: it is no setting of this program.
pub(crate) fn set(row: &str, value: &str) -> Option<Result<(), String>> {
    let o = shown(row)?;
    Some(match choice(row, value, o.def) {
        Some(pick) => settings::choose(o.def.key, pick),
        None => Err(clancy_native_core::i18n::text(super::ready::NO_VALUE).to_owned()),
    })
}

/// It is a setting of this program and does something.
pub(crate) fn is(row: &str) -> bool {
    shown(row).is_some()
}

/// An environment variable says what it is.
pub(crate) fn fixed(row: &str) -> bool {
    shown(row).is_some_and(|o| o.fixed.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_of_a_row_is_a_choice_of_its_setting() {
        for row in super::super::super::extra::STARTS {
            let Some(of) = clancy_native_game::settings::SETTINGS.iter().find(|s| s.key == name(row.key)) else { continue };
            let missing: Vec<_> = row.values.iter().map(|v| v.0).filter(|v| choice(row.key, v, of).is_none()).collect();
            let known: &[&str] = match row.key {
                "hw_rt_host" => &["inplace"],
                _ => &[],
            };
            assert_eq!(missing, known, "{}", row.key);
        }
    }
}
