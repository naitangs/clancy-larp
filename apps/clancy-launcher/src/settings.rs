//! `launcher.ini`: the launcher's choices, as `launcher.ps1` kept them (the same keys, defaults,
//! order and format, so that an update keeps every choice). A line `key = value`; unknown keys
//! are dropped, a key missing takes its default.

use std::path::Path;

/// `prompts_version` of a file written since the button icons' default became `auto` (1.7.4):
/// the icons follow the last device used. A file without it had `xbox` as the default, written
/// out whether chosen or not; it is read as `auto` once.
pub const PROMPTS_VERSION: &str = "2";

/// The processor priority switches (`priority`, `mmcss`) are on by default since 1.9; settings
/// saved before (with no `priority_version`, or an older one) are turned on once, and a choice
/// made after that stays.
pub const PRIORITY_VERSION: &str = "1";
/// Written with a file from 1.9.2 on: the launcher stays open while the game runs (its END GAME
/// button), where before 1.9.2 it closed by default.
pub const STAY_VERSION: &str = "1";

/// The weather fix is off by default in 2.0 (the owner's: it writes the season into the saves), and is
/// never turned on by the launcher. Settings saved before (with no `weather_version`) get the version
/// once and keep their choice ([`crate::play::weather_version_once`]).
pub const WEATHER_VERSION: &str = "1";

/// The draw distances of the Light profile and of the suggestion on small cards before 2.0 are put
/// back once, for settings saved before (with no `distances_version`):
/// [`crate::play::distances_back_once`].
pub const DISTANCES_VERSION: &str = "1";

/// Motion blur, turned off by the suggestion (from 7) and the PS5 Pro profile before 2.0, is put back
/// to the game's own once, for settings saved before (with no `effects_version`):
/// [`crate::play::effects_back_once`].
pub const EFFECTS_VERSION: &str = "1";

/// The Ultimate Edition and the Vice City Pack are on by default since 2.0 (the owner's); settings
/// saved before (with no `store_version`) are turned on once, and a choice made after that stays
/// ([`crate::play::store_on_once`]).
pub const STORE_VERSION: &str = "1";

/// The frame-rate cap's default is the game's own, 30, since 2.0 (the owner's; 60 before). Settings saved
/// before (with no `rate_version`) have a cap of 60 put back to it once ([`crate::play::rate_back_once`]).
pub const RATE_VERSION: &str = "1";

/// Every key with its default, in the order they are written.
pub const DEFAULTS: &[(&str, &str)] = &[
    ("ui_language", ""),
    ("game_dir", ""),
    ("console", "series-x"),
    // The engine the game runs in: `normal` (clancy.exe) or `native` ([`crate::engine`]).
    ("engine", "native"),
    ("language", "auto"),
    ("skip_intro", "off"),
    ("window_mode", "borderless"),
    ("monitor", "primary"),
    ("resolution", "default"),
    ("screen_size", "on"),
    ("frame_rate", "30"),
    ("vsync", "off"),
    ("frame_pacing", "on"),
    ("hdr", "off"),
    ("exposure", "0"),
    ("upscaler", "fsr native"),
    // The benchmark's scene (`default`, the city's centre the same for every PC, or the player's
    // `save`) and the frame rate its proposal aims at.
    ("bench_scene", "default"),
    ("fsr_version", "newest"),
    ("dlss_version", "newest"),
    ("anisotropy", "off"),
    ("amd_texture_distance", "off"),
    ("sharpening", "default"),
    ("frame_generation", "off"),
    ("fg_backend", "ngx"),
    ("texture_detail", "full"),
    ("stream_budget", "default"),
    ("texture_upgrades", "default"),
    ("input", "auto"),
    ("mouse_sens", "1.0"),
    ("invert_y", "off"),
    ("prompts", "auto"),
    ("prompts_version", PROMPTS_VERSION),
    ("ds_triggers", "off"),
    ("sdl_pads", "off"),
    ("native_keys", "off"),
    ("native_keys_version", ""),
    ("first_person", "off"),
    ("perf_panel", "off"),
    ("audio_lock", "auto"),
    ("weather_fix", "off"),
    ("weather_version", WEATHER_VERSION),
    ("distances_version", DISTANCES_VERSION),
    ("effects_version", EFFECTS_VERSION),
    ("store_version", STORE_VERSION),
    ("rate_version", RATE_VERSION),
    ("cache_dir", ""),
    ("data_dir", ""),
    ("cache_old_seen", "0"),
    ("rt_omm", "on"),
    ("quality_ultra", "off"),
    ("metrics", "off"),
    ("pipelines_all", "off"),
    ("native_prewarm", "on"),
    ("pipeline_wait", "off"),
    // The most threads that compile shaders (`CLANCY_SHADER_THREADS`): 0 is the layer's own count.
    ("shader_threads", "0"),
    ("priority", "on"),
    ("mmcss", "on"),
    ("priority_version", PRIORITY_VERSION),
    ("mods", "on"),
    // DLSS INT8 (Mods, experimental): off until the player turns it on and its package is fetched;
    // its mode, and whether it makes the generated frames. Never exported nor imported (it loads DLLs).
    ("dlss_int8", "off"),
    ("dlss_int8_mode", "auto-performance"),
    ("dlss_int8_fg", "off"),
    ("store_ultimate", "on"),
    ("store_vice_city", "on"),
    ("store_owned", ""),
    ("extra", ""),
    ("reco_version", ""),
    // The suggestion applied by itself at a new folder's first PLAY: `1` until Graphics is opened
    // (Home says so meanwhile), then `2`.
    ("reco_auto", ""),
    ("driver_dismissed", ""),
    ("shaders_seen", ""),
    // What the shaders were last prepared for (`version|shader key|driver`, [`crate::preload::Prepared`]),
    // and whether PLAY's question before its first preparation was answered yes.
    ("prepared_for", ""),
    ("prepare_asked", ""),
    ("prepare_tries", ""),
    // When PLAY last prepared because the driver had lost its shaders (seconds since 1970).
    ("driver_prepared", ""),
    ("rebar_seen", ""),
    // The microcode of an Intel processor that may grow unstable, said once ("0x11d").
    ("cpu_seen", ""),
    // The notes shown once in a box (the first visit of their page), then as a page's note:
    // their names, comma separated.
    ("notes_seen", ""),
    ("save_backup", "on"),
    ("memory_check", "on"),
    // PLAY prepares the shaders first after an update, a clean install or another driver (Support).
    ("prepare_auto", "on"),
    ("close_on_play", "off"),
    ("stay_version", STAY_VERSION),
    ("last_tab", "game"),
    ("nv_heap", "ask"),
    ("nv_heap_crash", "0"),
    ("update_check", "on"),
    ("update_tests", "off"),
    ("saves_import", "ask"),
    ("crash_seen", "0"),
    // The version installed before the last install that worked (Support's "Back to").
    ("prev_version", ""),
];

/// The keys a Reset puts back to their defaults: every choice of the pages (the game folder is
/// kept by the caller); the language of the launcher and the hidden keys are not touched.
pub const RESET_KEEPS: &[&str] = &[
    "ui_language", "game_dir", "last_tab", "nv_heap", "nv_heap_crash", "update_check", "saves_import", "crash_seen", "prompts_version", "priority_version", "notes_seen", "prev_version",
    "prepared_for", "prepare_asked", "prepare_tries", "driver_prepared",
    "weather_version",
    "distances_version",
    "effects_version",
    "store_version",
    "rate_version",
];

/// The default of `key`; `None` for a key the launcher does not keep.
pub fn default_of(key: &str) -> Option<&'static str> {
    DEFAULTS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    values: Vec<(&'static str, String)>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { values: DEFAULTS.iter().map(|&(k, v)| (k, v.to_owned())).collect() }
    }
}

impl Settings {
    pub fn get(&self, key: &str) -> &str {
        self.values.iter().find(|(k, _)| *k == key).map_or("", |(_, v)| v.as_str())
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        if let Some(slot) = self.values.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value.into();
        }
    }

    pub fn on(&self, key: &str) -> bool {
        self.get(key) == "on"
    }

    /// The defaults with every line of `text` that names a known key (`key = value`).
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        let mut prompts_version = None;
        let mut priority_version = None;
        let mut stay_version = None;
        let (mut known, mut weather_version, mut distances_version, mut store_version) = (false, false, false, false);
        let (mut effects_version, mut rate_version) = (false, false);
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}');
            let Some((key, value)) = line.split_once('=') else { continue };
            let key = key.trim();
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
                continue;
            }
            if key == "prompts_version" {
                prompts_version = Some(value.trim());
            }
            if key == "priority_version" {
                priority_version = Some(value.trim());
            }
            if key == "stay_version" {
                stay_version = Some(value.trim());
            }
            known |= default_of(key).is_some();
            weather_version |= key == "weather_version";
            distances_version |= key == "distances_version";
            effects_version |= key == "effects_version";
            store_version |= key == "store_version";
            rate_version |= key == "rate_version";
            s.set(key, value.trim());
        }
        // Saved before 2.0: no version of it, for the window to turn it on once.
        if known && !weather_version {
            s.set("weather_version", "");
        }
        // Likewise for the distances put back once, and the store's content turned on once.
        if known && !distances_version {
            s.set("distances_version", "");
        }
        if known && !effects_version {
            s.set("effects_version", "");
        }
        if known && !store_version {
            s.set("store_version", "");
        }
        if known && !rate_version {
            s.set("rate_version", "");
        }
        // Written before 1.7.4 (see [`PROMPTS_VERSION`]): `xbox`, the old default, becomes `auto`.
        if prompts_version != Some(PROMPTS_VERSION) {
            if s.get("prompts") == "xbox" {
                s.set("prompts", "auto");
            }
            s.set("prompts_version", PROMPTS_VERSION);
        }
        // Saved before 1.9: the priority switches, off then by default, are turned on once.
        if priority_version != Some(PRIORITY_VERSION) {
            s.set("priority", "on");
            s.set("mmcss", "on");
            s.set("priority_version", PRIORITY_VERSION);
        }
        // Saved before 1.9.2: closing the window when the game opens, on then by default and
        // always written, is turned off once, so the END GAME button is there.
        if stay_version != Some(STAY_VERSION) {
            s.set("close_on_play", "off");
            s.set("stay_version", STAY_VERSION);
        }
        s
    }

    pub fn load(path: &Path) -> Settings {
        std::fs::read_to_string(path).map(|t| Settings::parse(&t)).unwrap_or_default()
    }

    pub fn text(&self) -> String {
        let mut out = String::from("; Clancy launcher settings (written by the Clancy launcher)\r\n");
        for (k, v) in &self.values {
            out.push_str(k);
            out.push_str(" = ");
            out.push_str(v);
            out.push_str("\r\n");
        }
        out
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::options::write_whole(path, &self.text())
    }

    /// The choices back to their defaults, but the game folder (`game_dir`) and what
    /// [`RESET_KEEPS`] names.
    pub fn reset(&mut self, game_dir: &str) {
        for (k, v) in DEFAULTS {
            if !RESET_KEEPS.contains(k) {
                self.set(k, *v);
            }
        }
        self.set("game_dir", game_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_anisotropy_and_texture_distance_switches_are_off_by_default_and_kept() {
        let s = Settings::default();
        assert_eq!(s.get("anisotropy"), "off");
        assert_eq!(s.get("amd_texture_distance"), "off");
        let s = Settings::parse("anisotropy = on\namd_texture_distance = on\n");
        assert!(s.on("anisotropy") && s.on("amd_texture_distance"));
        assert_eq!(Settings::parse(&s.text()), s);
    }

    #[test]
    fn known_keys_are_read_unknown_ones_dropped_and_missing_ones_defaulted() {
        let s = Settings::parse("; comment\r\ngame_dir = D:\\Games\\x \r\nupscaler=dlss quality\nbogus = 1\nKEY = 2\n");
        assert_eq!(s.get("game_dir"), "D:\\Games\\x");
        assert_eq!(s.get("upscaler"), "dlss quality");
        assert_eq!(s.get("console"), "series-x");
        assert_eq!(s.get("bogus"), "");
        let back = Settings::parse(&s.text());
        assert_eq!(back, s);
    }

    #[test]
    fn a_file_from_before_auto_icons_reads_xbox_as_auto_once() {
        // Before 1.7.4: `xbox` was the default and always written.
        let old = Settings::parse("prompts = xbox\r\n");
        assert_eq!(old.get("prompts"), "auto");
        assert_eq!(old.get("prompts_version"), PROMPTS_VERSION);
        // Another choice of then is kept.
        assert_eq!(Settings::parse("prompts = playstation\r\n").get("prompts"), "playstation");
        // Xbox chosen since: kept.
        let mut s = Settings::default();
        assert_eq!(s.get("prompts"), "auto");
        s.set("prompts", "xbox");
        assert_eq!(Settings::parse(&s.text()).get("prompts"), "xbox");
    }

    #[test]
    fn the_window_stays_open_once_for_a_file_from_before_and_as_chosen_since() {
        let old = Settings::parse("close_on_play = on\r\n");
        assert!(!old.on("close_on_play"));
        assert_eq!(old.get("stay_version"), STAY_VERSION);
        assert!(!Settings::default().on("close_on_play"));
        let mut s = Settings::default();
        s.set("close_on_play", "on");
        assert!(Settings::parse(&s.text()).on("close_on_play"));
    }

    #[test]
    fn the_priority_switches_are_turned_on_once_for_a_file_from_before() {
        // Before 1.9 both were off by default and always written.
        let old = Settings::parse("priority = off\r\nmmcss = off\r\n");
        assert!(old.on("priority") && old.on("mmcss"));
        assert_eq!(old.get("priority_version"), PRIORITY_VERSION);
        // Turned off since: kept.
        let mut s = Settings::default();
        assert!(s.on("priority") && s.on("mmcss"));
        s.set("priority", "off");
        assert!(!Settings::parse(&s.text()).on("priority"));
    }

    #[test]
    fn a_file_from_before_the_weather_fixs_default_says_so() {
        let new = Settings::default();
        assert!(!new.on("weather_fix") && new.get("weather_version") == WEATHER_VERSION, "off by default (2.0)");
        let old = Settings::parse("weather_fix = off\r\n");
        assert!(!old.on("weather_fix") && old.get("weather_version").is_empty());
        // Turned off since: kept.
        let mut s = Settings::default();
        s.set("weather_fix", "off");
        assert_eq!(Settings::parse(&s.text()), s);
    }

    #[test]
    fn a_keys_default_is_found_by_its_name() {
        assert_eq!(default_of("upscaler"), Some("fsr native"));
        assert_eq!(default_of("priority"), Some("on"));
        assert_eq!(default_of("game_dir"), Some(""));
        assert_eq!(default_of("bogus"), None);
        for (k, v) in DEFAULTS {
            assert_eq!(default_of(k), Some(*v));
        }
    }

    #[test]
    fn reset_keeps_the_folder_and_the_hidden_keys() {
        let mut s = Settings::default();
        s.set("upscaler", "game taa");
        s.set("crash_seen", "42");
        s.set("ui_language", "pt");
        s.reset("C:\\g");
        assert_eq!(s.get("upscaler"), "fsr native");
        assert_eq!(s.get("crash_seen"), "42");
        assert_eq!(s.get("ui_language"), "pt");
        assert_eq!(s.get("game_dir"), "C:\\g");
    }

    #[test]
    fn the_shaders_are_prepared_by_default_and_what_was_prepared_outlives_a_reset() {
        let mut s = Settings::default();
        assert!(s.on("prepare_auto"));
        assert_eq!(s.get("prepared_for"), "");
        s.set("prepare_auto", "off");
        s.set("prepared_for", "2.0.0|manifest 0123abcd.3|32.0.15.6094");
        s.set("prepare_asked", "1");
        let back = Settings::parse(&s.text());
        assert_eq!(back, s);
        s.reset("C:\\g");
        assert!(s.on("prepare_auto"));
        assert_eq!((s.get("prepared_for"), s.get("prepare_asked")), ("2.0.0|manifest 0123abcd.3|32.0.15.6094", "1"));
    }
}
