//! The choices as a `.ini` to share (Support's Settings): what a file may hold, how one is written
//! and how one is read. The window decides what each value means ([`crate::ui`]); this knows only
//! the file.
//!
//! The file is a header (a comment with the launcher's version), a `[launcher]` section with the
//! game and graphics choices of the launcher's pages ([`LAUNCHER_KEYS`]) and a `[game]` section
//! with the options of the game's own menu (F10) that differ from their default.
//!
//! What may go out is a list of what is allowed, not of what is not: a key that is not in
//! [`LAUNCHER_KEYS`] never leaves, whatever its name. Nothing that names this PC or its player goes
//! in: no folder or path (the game's, the data's, the cache's, the mods'), no language (the
//! launcher's nor the game's), no monitor, no memory budget (the card's own sizes it), no
//! version or note kept for the launcher itself.

use std::io::Read;
use std::path::Path;

use crate::settings::Settings;

/// A file larger than this is not a settings file.
pub const MAX_BYTES: u64 = 64 * 1024;

/// The most `key = value` pairs taken from a file (the rest are counted as ignored): more are no
/// settings file, and the lines of one key are looked for in a list.
pub const MAX_PAIRS: usize = 2000;

/// The sections of the file.
const LAUNCHER: &str = "launcher";
const GAME: &str = "game";

/// The launcher's choices a file may hold, in the order the pages show them.
///
/// Left out on purpose, by what they are: whatever installs or downloads something (`native_keys`,
/// `sdl_pads`, `dlss_version`) or turns on code loading (`mods`, the DLSS INT8 package's `dlss_int8`,
/// `dlss_int8_mode` and `dlss_int8_fg`), since a file from someone else
/// must never do that; `metrics` (it writes a file of its own to `logs`); `game_dir`, `data_dir` and
/// `cache_dir` (folders),
/// `extra` (free words, which can hold a path), `store_*` (what the player owns), `ui_language` and
/// `language` (the launcher's and the game's language), `engine` (this card may not run the other), `monitor` (a device of this PC),
/// `stream_budget` (the memory of this card), `shader_threads` (this PC's processor), `prev_version`, `notes_seen` and every other
/// version, count or "seen" the launcher keeps for itself, and the launcher's own behaviour
/// (updates, backups, closing on play).
pub const LAUNCHER_KEYS: &[&str] = &[
    // Game.
    "console",
    "prompts",
    "skip_intro",
    // Graphics.
    "window_mode",
    "resolution",
    "screen_size",
    "frame_rate",
    "vsync",
    "frame_pacing",
    "hdr",
    "exposure",
    "upscaler",
    "fsr_version",
    "sharpening",
    "frame_generation",
    "fg_backend",
    "anisotropy",
    "amd_texture_distance",
    "texture_detail",
    "texture_upgrades",
    "quality_ultra",
    // Controls.
    "input",
    "first_person",
    "mouse_sens",
    "invert_y",
    "ds_triggers",
    // Advanced.
    "perf_panel",
    "audio_lock",
    "weather_fix",
    "rt_omm",
    "pipelines_all",
    "native_prewarm",
    "pipeline_wait",
    "priority",
    "mmcss",
];

/// The game's options (F10's catalogue) that never go in a file, nor are taken from one, whatever
/// the file says: those that load code. MFG Unlocker loads a DLL from `mfg\` at the start;
/// DLSS Ray Reconstruction and Reflex Warp load their own DLLs from `bin\`. Each can be set by
/// hand in F10 or in the game's files, but a file from someone else cannot turn it on.
pub const NEVER_SHARED: &[&str] = &["mfg_unlocker", "dlss_rr", "reflex_warp", "fsr_ray_regen", "neural_rendering"];

/// Whether a game option never goes in a file nor comes from one: [`NEVER_SHARED`], what is of this
/// PC ([`machine_specific`]), and by its name what unlocks, plugs in, scripts, injects or is
/// external.
pub fn never_shared(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    NEVER_SHARED.contains(&k.as_str()) || machine_specific(&k) || ["unlock", "plugin", "script", "inject", "external"].iter().any(|w| k.contains(w))
}

/// Whether an option of the game's catalogue never goes in a file nor comes from one: by its key
/// ([`never_shared`]), or because its help speaks of a DLL (any case, in the language the catalogue
/// is loaded in). The second is a net for a library-loading option that its key does not give away.
pub fn never_shared_opt(key: &str, help: &str) -> bool {
    never_shared(key) || help.to_lowercase().contains("dll")
}

/// Whether a key of the game's menu is of this PC (by its name: a folder, a path, a library, a
/// device, an id, a memory budget), and so never goes in a file.
pub fn machine_specific(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k.ends_with("_dir") || k.ends_with("_id") || k.contains("budget") || ["path", "folder", "dll", "device", "guid", "serial", "monitor", "language"].iter().any(|w| k.contains(w))
}

/// Whether a value is a path (a drive, a share, a slash).
fn looks_like_path(value: &str) -> bool {
    value.contains(":\\") || value.contains(":/") || value.starts_with("\\\\") || value.starts_with('/') || value.contains('\\')
}

/// Whether a value may be written: one line of printable words, no path.
fn writable(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(char::is_control) && !looks_like_path(value)
}

/// Whether a key may be written as the left side of a line.
fn key_writable(key: &str) -> bool {
    !key.is_empty() && !key.chars().any(|c| c.is_control() || matches!(c, '=' | '[' | ']' | ';' | '#'))
}

/// The text of a file: the launcher's choices `s` ([`LAUNCHER_KEYS`] only, all of them) and the
/// game's own options `game` (a key and its value each: the caller gives those that differ from
/// their default). Windows line ends, no byte order mark.
pub fn export(version: &str, s: &Settings, game: &[(String, String)]) -> String {
    let version: String = version.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')).collect();
    let mut out = String::from("; Clancy launcher settings\r\n");
    out.push_str(&format!("; Exported by the launcher, version {version}\r\n"));
    out.push_str("; Only options: no folders, paths or names. Import it from Support, Settings.\r\n\r\n");
    out.push_str(&format!("[{LAUNCHER}]\r\n"));
    for key in LAUNCHER_KEYS {
        let value = s.get(key);
        if writable(value) {
            out.push_str(&format!("{key} = {value}\r\n"));
        }
    }
    let game: Vec<&(String, String)> = game.iter().filter(|(k, v)| key_writable(k) && !never_shared(k) && writable(v)).collect();
    if !game.is_empty() {
        out.push_str(&format!("\r\n[{GAME}]\r\n"));
        for (key, value) in game {
            out.push_str(&format!("{key} = {value}\r\n"));
        }
    }
    out
}

/// What a file holds: the pairs of each section the launcher reads, as written (a key of the
/// `[launcher]` section in lower case), and how many other lines of `key = value` there were
/// (in another section, before any, with no key, or one a later line of the same key replaced).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct File {
    pub launcher: Vec<(String, String)>,
    pub game: Vec<(String, String)>,
    pub other: usize,
}

/// Why a file was not read.
#[derive(Debug, PartialEq, Eq)]
pub enum Unreadable {
    /// Over [`MAX_BYTES`].
    TooBig,
    /// Not UTF-8 text.
    NotText,
    /// The system's words for what failed.
    Io(String),
}

/// A file's text as [`File`]: UTF-8 with or without a byte order mark, any line end.
pub fn parse(bytes: &[u8]) -> Result<File, Unreadable> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Unreadable::TooBig);
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| Unreadable::NotText)?;
    #[derive(Clone, Copy, PartialEq)]
    enum In {
        Nowhere,
        Launcher,
        Game,
        Other,
    }
    let mut file = File::default();
    let mut at = In::Nowhere;
    let mut pairs = 0;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with([';', '#']) {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            at = match name.trim().to_ascii_lowercase().as_str() {
                LAUNCHER => In::Launcher,
                GAME => In::Game,
                _ => In::Other,
            };
            continue;
        }
        // A line that is no `key = value` says nothing and is not counted.
        let Some((key, value)) = line.split_once('=') else { continue };
        let (key, value) = (key.trim(), value.trim());
        let list = match at {
            In::Launcher => &mut file.launcher,
            In::Game => &mut file.game,
            In::Nowhere | In::Other => {
                file.other += 1;
                continue;
            }
        };
        if key.is_empty() {
            file.other += 1;
            continue;
        }
        let key = if at == In::Launcher { key.to_ascii_lowercase() } else { key.to_owned() };
        // The last line of a key wins; the one it replaces counts as ignored.
        match list.iter_mut().find(|(have, _)| have.eq_ignore_ascii_case(&key)) {
            Some(slot) => {
                slot.1 = value.to_owned();
                file.other += 1;
            }
            None if pairs >= MAX_PAIRS => file.other += 1,
            None => {
                list.push((key, value.to_owned()));
                pairs += 1;
            }
        }
    }
    Ok(file)
}

/// The file at `path`, read at most [`MAX_BYTES`] and one byte more (to know it is too big).
pub fn read(path: &Path) -> Result<File, Unreadable> {
    let io = |e: std::io::Error| Unreadable::Io(e.to_string());
    let mut bytes = Vec::new();
    std::fs::File::open(path).map_err(io)?.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(io)?;
    parse(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::DEFAULTS;

    fn pair(k: &str, v: &str) -> (String, String) {
        (k.to_owned(), v.to_owned())
    }

    /// A settings object as a PC that has chosen its folders and its language, and changed some.
    fn lived_in() -> Settings {
        let mut s = Settings::default();
        s.set("game_dir", "D:\\Games\\Rockstar\\Game");
        s.set("data_dir", "E:\\Saves");
        s.set("cache_dir", "F:\\Shaders");
        s.set("ui_language", "pt");
        s.set("language", "pt-BR");
        s.set("monitor", "\\\\.\\DISPLAY2");
        s.set("stream_budget", "3000");
        s.set("extra", "-windowed C:\\x\\y.ini");
        s.set("store_owned", "9PN4LLBR8RCH");
        s.set("prev_version", "1.9.8");
        s.set("notes_seen", "pad");
        s.set("crash_seen", "1790000000");
        s.set("vsync", "on");
        s.set("upscaler", "fsr quality");
        s.set("frame_rate", "90");
        s.set("exposure", "-0.5");
        s
    }

    #[test]
    fn the_list_of_what_may_go_out_names_only_known_choices_once_each() {
        let keys: std::collections::HashSet<&str> = DEFAULTS.iter().map(|(k, _)| *k).collect();
        for key in LAUNCHER_KEYS {
            assert!(keys.contains(key), "{key} is no choice of the launcher");
        }
        let once: std::collections::HashSet<&&str> = LAUNCHER_KEYS.iter().collect();
        assert_eq!(once.len(), LAUNCHER_KEYS.len());
        // Never: folders, languages, the monitor, the budget, what the launcher keeps for itself.
        for never in [
            "game_dir", "data_dir", "cache_dir", "ui_language", "language", "monitor", "stream_budget", "engine", "extra", "store_owned", "store_ultimate", "store_vice_city", "prev_version", "notes_seen",
            "crash_seen", "reco_version", "reco_auto", "shaders_seen", "rebar_seen", "cpu_seen", "driver_dismissed", "native_keys_version", "prompts_version", "priority_version", "stay_version", "weather_version", "distances_version", "effects_version", "store_version", "rate_version", "last_tab", "bench_scene",
            // What installs or downloads, and what turns on code loading: never in a file; nor what writes a file of its own.
            "native_keys", "sdl_pads", "dlss_version", "mods", "metrics",
            // The DLSS INT8 package loads DLLs: never from a file, its mode and frame generation neither.
            "dlss_int8", "dlss_int8_mode", "dlss_int8_fg",
            "nv_heap", "nv_heap_crash", "saves_import", "cache_old_seen", "update_check", "update_tests", "save_backup", "memory_check", "close_on_play",
            // What this PC's processor decides.
            "shader_threads",
            // What the shaders were prepared for here, and PLAY preparing them (it starts the game).
            "prepared_for", "prepare_asked", "prepare_tries", "driver_prepared", "prepare_auto",
        ] {
            assert!(!LAUNCHER_KEYS.contains(&never), "{never} must not be exported");
        }
    }

    #[test]
    fn an_export_has_the_version_the_launchers_options_and_no_path_nor_language() {
        let text = export("1.9.9", &lived_in(), &[pair("gamma", "1.2"), pair("wheel_invert", "1")]);
        assert!(text.starts_with("; Clancy launcher settings\r\n; Exported by the launcher, version 1.9.9\r\n"), "{text}");
        assert!(!text.starts_with('\u{feff}'));
        // Windows line ends, all of them.
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
        // The launcher's section: every key of the list, in order, with this PC's values.
        let file = parse(text.as_bytes()).unwrap();
        let keys: Vec<&str> = file.launcher.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, LAUNCHER_KEYS);
        let get = |k: &str| file.launcher.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
        assert_eq!((get("vsync"), get("upscaler"), get("frame_rate"), get("exposure")), (Some("on"), Some("fsr quality"), Some("90"), Some("-0.5")));
        assert_eq!(file.game, [pair("gamma", "1.2"), pair("wheel_invert", "1")]);
        assert_eq!(file.other, 0);
        // Nothing of the folders, the language, the PC or the player.
        for leak in ["game_dir", "data_dir", "cache_dir", "ui_language", "language", "monitor", "DISPLAY", "stream_budget", "extra", "store_", "prev_version", "notes_seen", "crash_seen", "Games", "Rockstar", "Saves", "Shaders", "pt-BR", "9PN4LLBR8RCH", "1.9.8", ":\\", "\\\\"] {
            assert!(!text.contains(leak), "{leak} leaked:\n{text}");
        }
    }

    #[test]
    fn the_games_options_leave_out_what_is_of_this_pc_even_when_given() {
        let game = [
            pair("gamma", "1.2"),
            pair("pipeline_cache_dir", "D:\\cache"),
            pair("capture_folder", "x"),
            pair("card_budget", "3000"),
            pair("stream_budget", "3000"),
            pair("output_device", "speakers"),
            pair("music_language", "pt"),
            pair("shot", "C:\\Users\\me\\a.png"),
            pair("share", "\\\\pc\\x"),
            pair("empty", ""),
            pair("two\nlines", "x"),
            pair("note", "a\nb"),
            pair("bad=key", "1"),
            // What loads code or a DLL, and what its name says does.
            pair("mfg_unlocker", "1"),
            pair("MFG_Unlocker", "1"),
            pair("dlss_rr", "on"),
            pair("reflex_warp", "on"),
            pair("shader_plugin", "x"),
            pair("startup_script", "x"),
        ];
        let file = parse(export("1.9.9", &Settings::default(), &game).as_bytes()).unwrap();
        assert_eq!(file.game, [pair("gamma", "1.2")]);
        // Nothing to say of the game: no section at all.
        let text = export("1.9.9", &Settings::default(), &[]);
        assert!(!text.contains("[game]") && text.contains("[launcher]"));
    }

    #[test]
    fn what_loads_code_never_travels_and_the_rest_of_the_games_options_do() {
        for key in ["mfg_unlocker", "MFG_UNLOCKER", "dlss_rr", "reflex_warp", "fsr_ray_regen", "neural_rendering", "cache_dir", "pipeline_cache_folder", "card_budget", "output_device", "my_plugin", "ext_script", "inject_x", "external_dll"] {
            assert!(never_shared(key), "{key}");
        }
        for key in ["shadow_quality", "gamma", "wheel_invert", "grass_lod", "texture_distance_all", "music_volume", "dlss_version", "frame_generation", "reflex"] {
            assert!(!never_shared(key), "{key}");
        }
        // A file that has one anyway does not take it.
        let game = [pair("gamma", "1.2"), pair("mfg_unlocker", "1")];
        assert!(!export("1.9.9", &Settings::default(), &game).contains("mfg_unlocker"));
    }

    #[test]
    fn a_file_holds_at_most_two_thousand_pairs() {
        let mut text = String::from("[launcher]\n");
        for n in 0..3000 {
            text.push_str(&format!("k{n} = 1\n"));
        }
        let file = parse(text.as_bytes()).unwrap();
        assert_eq!((file.launcher.len(), file.other), (MAX_PAIRS, 3000 - MAX_PAIRS));
        // A key already taken is still replaced past the limit.
        text.push_str("k0 = 2\n");
        let file = parse(text.as_bytes()).unwrap();
        assert_eq!(file.launcher[0], pair("k0", "2"));
    }

    #[test]
    fn a_version_cannot_break_the_header() {
        let text = export("1.9.9\r\n[game]\r\nx = 1", &Settings::default(), &[]);
        assert_eq!(parse(text.as_bytes()).unwrap().game, Vec::<(String, String)>::new());
        assert!(text.lines().nth(1).is_some_and(|l| l.starts_with("; Exported")));
    }

    #[test]
    fn a_file_is_read_whatever_its_line_ends_byte_mark_and_case() {
        let crlf = "; header\r\n[Launcher]\r\nVSYNC = on\r\nframe_rate=90\r\n\r\n[GAME]\r\ngamma = 1.2\r\n";
        let lf = crlf.replace("\r\n", "\n");
        let bom = format!("\u{feff}{lf}");
        let want = File { launcher: vec![pair("vsync", "on"), pair("frame_rate", "90")], game: vec![pair("gamma", "1.2")], other: 0 };
        for text in [crlf.to_owned(), lf, bom] {
            assert_eq!(parse(text.as_bytes()), Ok(want.clone()), "{text:?}");
        }
        // A value keeps a later `=`.
        assert_eq!(parse(b"[launcher]\nextra = a=b\n").unwrap().launcher, [pair("extra", "a=b")]);
    }

    #[test]
    fn lines_out_of_place_are_counted_and_the_last_line_of_a_key_wins() {
        let text = "stray = 1\n# comment\n; comment\nnot a pair\n[launcher]\nvsync = on\nvsync = off\n = 1\n[other]\nvsync = on\n[game]\ngamma = 1\ngamma = 2\n";
        let file = parse(text.as_bytes()).unwrap();
        // "stray" (no section), the replaced vsync, the empty key, the other section's, the replaced gamma.
        assert_eq!(file.other, 5);
        assert_eq!(file.launcher, [pair("vsync", "off")]);
        assert_eq!(file.game, [pair("gamma", "2")]);
    }

    #[test]
    fn a_file_over_64_kb_or_not_text_is_not_read() {
        let mut big = b"[launcher]\nvsync = on\n".to_vec();
        big.resize(MAX_BYTES as usize, b' ');
        assert!(parse(&big).is_ok(), "exactly the limit");
        big.push(b' ');
        assert_eq!(parse(&big), Err(Unreadable::TooBig));
        assert_eq!(parse(&[0xFF, 0xFE, b'v', 0]), Err(Unreadable::NotText));
        assert_eq!(parse(b"[launcher]\nvsync = \xC3\n"), Err(Unreadable::NotText));
        assert_eq!(parse(b""), Ok(File::default()));
    }

    #[test]
    fn a_file_on_disk_is_read_at_most_to_its_limit() {
        let dir = std::env::temp_dir().join(format!("clancy-transfer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ok = dir.join("ok.ini");
        std::fs::write(&ok, "\u{feff}[launcher]\nvsync = on\n").unwrap();
        assert_eq!(read(&ok).unwrap().launcher, [pair("vsync", "on")]);
        // Far over the limit: only the limit's first bytes are taken.
        let big = dir.join("big.ini");
        std::fs::write(&big, vec![b'#'; 10 * 1024 * 1024]).unwrap();
        assert_eq!(read(&big), Err(Unreadable::TooBig));
        assert!(matches!(read(&dir.join("missing.ini")), Err(Unreadable::Io(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_is_exported_is_what_is_imported() {
        let s = lived_in();
        let game = [pair("gamma", "1.2"), pair("wheel_invert", "1")];
        let file = parse(export("1.9.9", &s, &game).as_bytes()).unwrap();
        for (key, value) in &file.launcher {
            assert_eq!(s.get(key), value, "{key}");
        }
        assert_eq!(file.launcher.len(), LAUNCHER_KEYS.len());
        assert_eq!(file.game, game);
    }
}
