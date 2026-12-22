//! The window's display mode at the start. One row of the menu chooses it
//! (`display_mode`, Look page, kept in the menu's own file): a window with
//! its frame, borderless, or full screen (also a borderless window over the
//! whole monitor; the layer has no exclusive full screen). At the start the
//! first of these that says a mode gives it:
//!
//! 1. `CLANCY_DISPLAY_MODE`: the launcher's Fullscreen, or a `.bat`;
//! 2. `CLANCY_BORDERLESS`, its older synonym (1 borderless, 0 windowed);
//! 3. the menu's file: the row, Alt+Enter, or the launcher's Windowed and
//!    Borderless (written there at each Play);
//! 4. the settings file's old `borderless` option (on borderless, off
//!    windowed), read once: it is taken out of the file at this start,
//!    whatever said the mode, and an `on` it gave is written to the row;
//! 5. a window with its frame.
//!
//! While the title runs, the row and Alt+Enter switch the window, and the
//! row shows what the window is.

use std::path::Path;

/// The display-mode row's key in the menu's file.
pub(super) const ROW: &str = "display_mode";
/// The settings file's old key for borderless (on or off), moved to [`ROW`].
pub(super) const OLD_OPTION: &str = "borderless";
/// How the old option's comment begins in a settings file written with its defaults.
const OLD_ABOUT: &str = "; Borderless fullscreen.";

/// Where the start's display mode came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DisplayFrom {
    /// `CLANCY_DISPLAY_MODE`.
    Variable,
    /// `CLANCY_BORDERLESS`.
    OldVariable,
    /// The menu's file (`display_mode`).
    Menu,
    /// The settings file's old `borderless` option.
    OldOption,
    /// Nothing said one: a window with its frame.
    Default,
}

/// The mode the window starts in (`windowed`, `borderless` or
/// `fullscreen`) and what said it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DisplayAtStart {
    pub mode: &'static str,
    pub from: DisplayFrom,
}

impl DisplayAtStart {
    /// What `clancy run` sets `CLANCY_DISPLAY_MODE` to, which the swap chain
    /// reads, and whether the value is the menu's (not fixing the row):
    /// none where the variable says it already, or where the window starts
    /// with its frame by default.
    pub fn variable(&self) -> Option<(&'static str, bool)> {
        match self.from {
            DisplayFrom::Variable | DisplayFrom::Default => None,
            DisplayFrom::OldVariable => Some((self.mode, false)),
            DisplayFrom::Menu | DisplayFrom::OldOption => (self.mode != "windowed").then_some((self.mode, true)),
        }
    }

    /// What said the mode, for the log.
    pub fn said_by(&self) -> &'static str {
        match self.from {
            DisplayFrom::Variable => "CLANCY_DISPLAY_MODE (the launcher's Fullscreen or a .bat)",
            DisplayFrom::OldVariable => "CLANCY_BORDERLESS",
            DisplayFrom::Menu => "the menu's display_mode (F10, Alt+Enter or the launcher)",
            DisplayFrom::OldOption => "the old borderless option of settings.ini",
            DisplayFrom::Default => "the default",
        }
    }
}

/// A display mode as `CLANCY_DISPLAY_MODE` or the menu's file write it,
/// with the names the swap chain also takes; none for another text.
pub(super) fn mode_named(text: &str) -> Option<&'static str> {
    match text.trim().to_ascii_lowercase().as_str() {
        "windowed" | "window" => Some("windowed"),
        "borderless" | "borderless-fullscreen" | "borderless_fullscreen" => Some("borderless"),
        "fullscreen" | "exclusive" => Some("fullscreen"),
        _ => None,
    }
}

/// The old option's value (or `CLANCY_BORDERLESS`'s) as a mode: on
/// borderless, off windowed; none for `default` or another text.
fn old_switch(text: &str) -> Option<&'static str> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some("borderless"),
        "0" | "off" | "false" | "no" => Some("windowed"),
        _ => None,
    }
}

/// The start's mode from what each place says (a blank text says nothing):
/// `CLANCY_DISPLAY_MODE` (`variable`), `CLANCY_BORDERLESS` (`old_variable`),
/// the menu's file (`saved`) and the settings file's old option
/// (`old_option`), first to last. A `CLANCY_DISPLAY_MODE` it does not know
/// starts a window with its frame, as the swap chain takes it.
pub(super) fn decide(
    variable: Option<&str>,
    old_variable: Option<&str>,
    saved: Option<&str>,
    old_option: Option<&str>,
) -> DisplayAtStart {
    fn said(v: Option<&str>) -> Option<&str> {
        v.filter(|v| !v.trim().is_empty())
    }
    if let Some(v) = said(variable) {
        return DisplayAtStart { mode: mode_named(v).unwrap_or("windowed"), from: DisplayFrom::Variable };
    }
    if let Some(mode) = said(old_variable).and_then(old_switch) {
        return DisplayAtStart { mode, from: DisplayFrom::OldVariable };
    }
    if let Some(mode) = said(saved).and_then(mode_named) {
        return DisplayAtStart { mode, from: DisplayFrom::Menu };
    }
    if let Some(mode) = said(old_option).and_then(old_switch) {
        return DisplayAtStart { mode, from: DisplayFrom::OldOption };
    }
    DisplayAtStart { mode: "windowed", from: DisplayFrom::Default }
}

/// The start's display mode ([`decide`]) for the settings file at
/// `settings` (none: only the variables count), said in the log. The old
/// option is taken out of the settings file here, and an `on` that chose
/// the mode is written to the menu's file as the row's, so from this start
/// on only the row keeps the mode; nothing is written unless `write` (a run
/// of the title, `clancy run --execute`). Called by `clancy run` before the
/// title starts, which sets `CLANCY_DISPLAY_MODE` from it
/// ([`DisplayAtStart::variable`]).
pub fn at_start(settings: Option<&Path>, write: bool) -> DisplayAtStart {
    let variable = std::env::var("CLANCY_DISPLAY_MODE").ok();
    let old_variable = std::env::var("CLANCY_BORDERLESS").ok();
    let saved = settings.and_then(|p| super::menu_value(p, ROW));
    let text = settings.and_then(|p| super::read_text(p).ok());
    let mut file = text.as_deref().map(super::file::File::parse);
    let old_option = file.as_ref().and_then(|f| f.entries().filter(|e| e.key == OLD_OPTION).last().map(|e| e.value.to_owned()));
    let start = decide(variable.as_deref(), old_variable.as_deref(), saved.as_deref(), old_option.as_deref());
    if let Some(v) = old_variable.as_deref().filter(|v| !v.trim().is_empty() && old_switch(v).is_none()) {
        tracing::warn!("display mode: CLANCY_BORDERLESS={v} is neither 1 nor 0, so it is not used");
    }
    if write && let (Some(settings), Some(file), Some(old)) = (settings, file.as_mut(), old_option.as_deref()) {
        move_old_option(settings, file, old, start);
    }
    println!("display mode   at the start: {} (from {})", start.mode, start.said_by());
    *START.lock().unwrap_or_else(|e| e.into_inner()) = Some(start);
    start
}

/// The start's mode as [`at_start`] decided it, for the row.
static START: std::sync::Mutex<Option<DisplayAtStart>> = std::sync::Mutex::new(None);

/// The variable that fixes the start's mode, for the row's note and log:
/// `CLANCY_BORDERLESS` where it gave the mode (`clancy run` then set
/// `CLANCY_DISPLAY_MODE` from it), else `CLANCY_DISPLAY_MODE`.
pub(super) fn fixed_by() -> &'static str {
    match *START.lock().unwrap_or_else(|e| e.into_inner()) {
        Some(DisplayAtStart { from: DisplayFrom::OldVariable, .. }) => "CLANCY_BORDERLESS",
        _ => "CLANCY_DISPLAY_MODE",
    }
}

/// Whether the settings file (`file`, as the menu read it) still has the old
/// option: it could not be taken out (a file that cannot be written). The
/// row then keeps even a window explicitly (`display_mode = windowed`), so
/// the old option, after the row at the start, never counts again; said in
/// the log once.
pub(super) fn old_option_left(file: &super::file::File) -> bool {
    let left = file.entries().any(|e| e.key == OLD_OPTION);
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if left && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
        println!(
            "display mode   the settings file still has `{OLD_OPTION}` (it could not be written): the row keeps even a window as display_mode = windowed, so that option does not count again"
        );
    }
    left
}

/// The old option (`old`, its value) taken out of the settings file at
/// `settings` (`file`, its lines) and, where it chose the start's mode
/// (`start`) as borderless, that written to the menu's file.
fn move_old_option(settings: &Path, file: &mut super::file::File, old: &str, start: DisplayAtStart) {
    if start.from == DisplayFrom::OldOption && start.mode != "windowed" {
        let mut values = super::menu_values(settings);
        values.insert(ROW.to_owned(), start.mode.to_owned());
        let text: String = values.iter().map(|(k, x)| format!("{k} = {x}\n")).collect();
        if let Err(e) = save_or_drop(&super::menu_path(settings), &text) {
            tracing::warn!("display mode: the menu's file not written ({e}), so `{OLD_OPTION} = {old}` stays in {}", settings.display());
            return;
        }
    }
    file.remove(OLD_OPTION, OLD_ABOUT);
    match save_or_drop(settings, &file.text()) {
        Ok(()) => println!(
            "display mode   `{OLD_OPTION} = {old}` taken out of {}: {}",
            settings.display(),
            match start.from {
                DisplayFrom::OldOption if start.mode != "windowed" => "the menu's display_mode is borderless now",
                DisplayFrom::OldOption | DisplayFrom::Default => "a window with its frame, as the menu's display_mode at default",
                _ => "the mode was said before it",
            }
        ),
        Err(e) => tracing::warn!("display mode: {} not written ({e}), so `{OLD_OPTION} = {old}` stays there", settings.display()),
    }
}

/// [`super::save`], and the new file it wrote taken away again where it could
/// not be put in place (a file that cannot be replaced), not left beside it.
fn save_or_drop(path: &Path, text: &str) -> std::io::Result<()> {
    super::save(path, text).inspect_err(|_| {
        let _ = std::fs::remove_file(path.with_extension("ini.new"));
    })
}

#[cfg(test)]
mod tests {
    use super::{DisplayAtStart, DisplayFrom, decide, mode_named};

    fn at(mode: &'static str, from: DisplayFrom) -> DisplayAtStart {
        DisplayAtStart { mode, from }
    }

    /// The launcher or a .bat goes first, then the old variable, then the
    /// menu's row, then the old option, then the default.
    #[test]
    fn the_start_takes_the_variable_then_the_row_then_the_old_option() {
        use DisplayFrom::*;
        // The .bat's borderless over a row and an old option that say windowed.
        assert_eq!(decide(Some("borderless"), None, Some("windowed"), Some("off")), at("borderless", Variable));
        // The launcher's Fullscreen.
        assert_eq!(decide(Some("fullscreen"), Some("0"), None, Some("off")), at("fullscreen", Variable));
        // An unknown CLANCY_DISPLAY_MODE is still the variable's: a window, as the swap chain takes it.
        assert_eq!(decide(Some("foo"), None, Some("borderless"), None), at("windowed", Variable));
        // CLANCY_BORDERLESS: 1 borderless, 0 windowed, over the row.
        assert_eq!(decide(None, Some("1"), Some("windowed"), None), at("borderless", OldVariable));
        assert_eq!(decide(None, Some("0"), Some("fullscreen"), Some("on")), at("windowed", OldVariable));
        // Neither 1 nor 0: not used.
        assert_eq!(decide(None, Some("maybe"), Some("fullscreen"), None), at("fullscreen", Menu));
        // The row (also the launcher's Windowed written there) over the old option.
        assert_eq!(decide(None, None, Some("windowed"), Some("on")), at("windowed", Menu));
        assert_eq!(decide(None, None, Some("borderless"), Some("off")), at("borderless", Menu));
        // Blank variables say nothing (cmd's `set X= && ...`).
        assert_eq!(decide(Some(" "), Some(""), Some("fullscreen"), None), at("fullscreen", Menu));
    }

    /// The old option counts only where nothing else says a mode: on is
    /// borderless, off a window, default nothing.
    #[test]
    fn the_old_option_moves_only_where_nothing_else_says_the_mode() {
        use DisplayFrom::*;
        assert_eq!(decide(None, None, None, Some("on")), at("borderless", OldOption));
        assert_eq!(decide(None, None, None, Some("off")), at("windowed", OldOption));
        assert_eq!(decide(None, None, None, Some("default")), at("windowed", Default));
        assert_eq!(decide(None, None, None, None), at("windowed", Default));
        // An unknown row value is as none.
        assert_eq!(decide(None, None, Some("huge"), Some("on")), at("borderless", OldOption));
    }

    /// What `clancy run` sets: the variable is left as given; the row's and
    /// the old option's over-the-monitor modes are set as the menu's, so the
    /// row is not fixed; CLANCY_BORDERLESS is set as the environment's.
    #[test]
    fn the_variable_set_for_the_swap_chain() {
        use DisplayFrom::*;
        assert_eq!(at("borderless", Variable).variable(), None);
        assert_eq!(at("windowed", Default).variable(), None);
        assert_eq!(at("windowed", Menu).variable(), None);
        assert_eq!(at("windowed", OldOption).variable(), None);
        assert_eq!(at("fullscreen", Menu).variable(), Some(("fullscreen", true)));
        assert_eq!(at("borderless", OldOption).variable(), Some(("borderless", true)));
        assert_eq!(at("borderless", OldVariable).variable(), Some(("borderless", false)));
        assert_eq!(at("windowed", OldVariable).variable(), Some(("windowed", false)));
    }

    #[test]
    fn the_names_the_swap_chain_takes() {
        for (text, mode) in [
            ("Windowed", Some("windowed")),
            ("borderless-fullscreen", Some("borderless")),
            ("borderless_fullscreen", Some("borderless")),
            (" FULLSCREEN ", Some("fullscreen")),
            ("exclusive", Some("fullscreen")),
            ("", None),
            ("on", None),
        ] {
            assert_eq!(mode_named(text), mode, "{text:?}");
        }
    }

    /// The old option is taken out of a settings file written with its
    /// defaults with its comment; another option and a comment of the
    /// player's stay.
    #[test]
    fn the_old_option_is_taken_out_with_its_comment() {
        let text = "[picture]\n\n; Exposure. x\n; Values: y\nexposure = default\n\n; Borderless fullscreen. The window as a borderless one.\n; Values: default, off, on.\nborderless = off\n\n; HDR10 output. z\nhdr = default\n";
        let mut file = super::super::file::File::parse(text);
        assert!(file.remove(super::OLD_OPTION, super::OLD_ABOUT));
        assert_eq!(file.text(), "[picture]\n\n; Exposure. x\n; Values: y\nexposure = default\n\n; HDR10 output. z\nhdr = default\n");
        let mut mine = super::super::file::File::parse("; mine\nborderless = on\nhdr = on\n");
        assert!(mine.remove(super::OLD_OPTION, super::OLD_ABOUT));
        assert_eq!(mine.text(), "; mine\nhdr = on\n");
        assert!(!mine.remove(super::OLD_OPTION, super::OLD_ABOUT));
    }

    /// Without a run of the title (`clancy run` without `--execute`) the
    /// files are read, not written: the old option stays where it was.
    #[test]
    fn nothing_is_written_without_a_run_of_the_title() {
        let dir = std::env::temp_dir().join(format!("clancy-display-read-only-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let settings = dir.join("settings.ini");
        let text = "[picture]\nborderless = on\n";
        std::fs::write(&settings, text).unwrap();
        let _ = std::fs::remove_file(dir.join("menu_style.ini"));
        super::at_start(Some(&settings), false);
        let after = std::fs::read_to_string(&settings).unwrap();
        let menu = dir.join("menu_style.ini").exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(after, text);
        assert!(!menu);
    }

    /// The whole start in files: an old `on` with no row becomes the row's
    /// borderless and leaves the settings file; at the next start the row
    /// says it.
    #[test]
    fn an_old_on_becomes_the_rows_borderless_once() {
        let dir = std::env::temp_dir().join(format!("clancy-display-move-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let settings = dir.join("settings.ini");
        std::fs::write(&settings, "[picture]\n\n; Borderless fullscreen. a\n; Values: b\nborderless = on\nhdr = on\n").unwrap();
        let _ = std::fs::remove_file(dir.join("menu_style.ini"));
        let old = super::super::read_text(&settings).ok();
        let file_old = old.as_deref().map(super::super::file::File::parse);
        let start = decide(None, None, super::super::menu_value(&settings, super::ROW).as_deref(), Some("on"));
        super::move_old_option(&settings, &mut file_old.unwrap(), "on", start);
        let settings_after = std::fs::read_to_string(&settings).unwrap();
        let row = super::super::menu_value(&settings, super::ROW);
        let next = decide(None, None, row.as_deref(), None);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(start, at("borderless", DisplayFrom::OldOption));
        assert_eq!(settings_after, "[picture]\nhdr = on\n");
        assert_eq!(row.as_deref(), Some("borderless"));
        assert_eq!(next, at("borderless", DisplayFrom::Menu));
    }
}
