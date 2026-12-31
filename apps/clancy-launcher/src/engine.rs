//! The native engine (`engine = native` in `launcher.ini`): the game as a Windows program of its own in place of the translation
//! `clancy.exe` does. Its files come with a release in `bin\native`; the rest is made there from the
//! player's own game by `clancy-native.exe setup`, before the first game and after an update or
//! another card. The saves and the settings are the same files in both engines.
//!
//! The default where a release has it, and never in the way: where it cannot be made ready or does not open, the game
//! opens with the usual engine and the launcher says why.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::paths::Layer;
use crate::settings::Settings;

/// The game's own program there. (The driver keeps what it compiles under this name.)
pub const PROGRAM: &str = "clancy-game.exe";
const MAKER: &str = "clancy-native.exe";
const LIBRARY: &str = "clancy_native.dll";
/// What the game draws with, by hash: without it hardly anything is compiled at the menu, and the world stands still for a minute.
const LIST: &str = "render.pipelines";
/// What `setup` leaves when it is through: what it was for ([`stamp`]).
const READY: &str = "ready.txt";
/// What says that every pipeline is compiled, and for what ([`stamp`], with the driver).
const COMPILED: &str = "compiled.txt";
/// Counts consecutive foreground compiles that did not finish cleanly (e.g. BSOD or power cut).
const COMPILING: &str = "compiling.txt";
/// The logs of its preparation and of its games, in `logs\`.
pub const SETUP_LOG: &str = "native-setup.log";
pub const LOG: &str = "native.log";
/// A game that ends with an error within this time did not open.
pub const OPENING: Duration = Duration::from_secs(90);

/// Its folder, beside `clancy.exe`.
fn folder_of(exe: &Path) -> PathBuf {
    exe.with_file_name("native")
}

/// Its game's program, for the `clancy.exe` given (there or not).
pub fn program_of(exe: &Path) -> PathBuf {
    folder_of(exe).join(PROGRAM)
}

/// Whether this release has it.
pub fn shipped(layer: &Layer) -> bool {
    let folder = folder_of(&layer.exe);
    [MAKER, LIBRARY, LIST].iter().all(|name| folder.join(name).is_file())
}

/// Whether the next game is asked to run in it.
pub fn wanted(s: &Settings, layer: Option<&Layer>) -> bool {
    s.get("engine") == "native" && layer.is_some_and(shipped)
}

/// What it is made ready for: these files of ours, this game and (a tab before it) this card; the card empty where it is not known yet.
fn stamp(s: &Settings, layer: &Layer, version: &str, card: &str) -> String {
    let file = |path: PathBuf| {
        let is = std::fs::metadata(path).ok();
        let time = is.as_ref().and_then(|m| m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |t| t.as_secs());
        format!("{}-{time}", is.map_or(0, |m| m.len()))
    };
    let folder = folder_of(&layer.exe);
    let game = Path::new(s.get("game_dir").trim()).join(crate::paths::GAME_EXE);
    format!("{version} {} {} {}\t{}", file(folder.join(LIBRARY)), file(folder.join(MAKER)), file(game), card.trim())
}

/// Whether `kept` is good for `now`: a card not known now does not count against it.
fn good(kept: &str, now: &str) -> bool {
    match (kept.trim_end().split_once('\t'), now.split_once('\t')) {
        (Some((kept, _)), Some((now, ""))) => kept == now,
        (Some(kept), Some(now)) => kept == now,
        _ => false,
    }
}

/// Whether a game can start in it at once. (The game's program marks a pack that came to harm on the disk.)
pub fn ready(s: &Settings, layer: &Layer, version: &str, card: &str) -> bool {
    let folder = folder_of(&layer.exe);
    let whole = folder.join(PROGRAM).is_file() && folder.join("render.pack").is_file() && !folder.join("render.pack.damaged").exists();
    whole && std::fs::read_to_string(folder.join(READY)).is_ok_and(|kept| good(&kept, &stamp(s, layer, version, card)))
}

/// As its preparation leaves it, for a test.
#[cfg(test)]
pub fn keep_ready(s: &Settings, layer: &Layer, version: &str, card: &str) {
    std::fs::write(folder_of(&layer.exe).join(READY), stamp(s, layer, version, card)).unwrap();
}

fn for_driver(card: &str, driver: &str) -> String {
    if card.trim().is_empty() || driver.trim().is_empty() { String::new() } else { format!("{} / {}", card.trim(), driver.trim()) }
}

/// Whether every pipeline is compiled for this card and driver, and still there: then no game compiles one as it draws.
pub fn compiled(s: &Settings, layer: &Layer, version: &str, card: &str, driver: &str) -> bool {
    let kept = crate::paths::cache_dir(&layer.home, s.get("cache_dir")).join("pipelines").join("pc").join("pipelines.list");
    std::fs::metadata(kept).is_ok_and(|m| m.len() > 0)
        && std::fs::read_to_string(folder_of(&layer.exe).join(COMPILED)).is_ok_and(|kept| good(&kept, &stamp(s, layer, version, &for_driver(card, driver))))
}

/// Written down once they are. (With the card or its driver not known, nothing is: the next PLAY looks again.)
pub fn keep_compiled(s: &Settings, layer: &Layer, version: &str, card: &str, driver: &str) {
    let dir = folder_of(&layer.exe);
    let _ = std::fs::remove_file(dir.join(COMPILING));
    let of = for_driver(card, driver);
    if !of.is_empty() {
        let _ = std::fs::write(dir.join(COMPILED), stamp(s, layer, version, &of));
    }
}

/// If foreground pipeline compilation was interrupted from outside twice in a row (for instance a
/// blue screen under all-core load), caps `CLANCY_PRELOAD_JOBS` to half the logical processors
/// (between 2 and 8) unless the player already chose a thread count.
fn compile_env_with_guard(dir: &Path, env: &[(String, String)], behind: bool, cpus: usize) -> Vec<(String, String)> {
    let mut out = env.to_vec();
    if behind {
        return out;
    }
    let marker = dir.join(COMPILING);
    let prev: u32 = std::fs::read_to_string(&marker).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let _ = std::fs::write(&marker, format!("{}\n", prev.saturating_add(1)));
    if prev >= 2 && !out.iter().any(|(k, _)| k.eq_ignore_ascii_case("CLANCY_PRELOAD_JOBS")) {
        let safe = (cpus / 2).clamp(2, 8);
        out.push(("CLANCY_PRELOAD_JOBS".to_owned(), safe.to_string()));
    }
    out
}

/// The player skipped a compiling in the foreground: the start [`compile`] counted for it is taken back, so that only one that came to harm caps the
/// threads. The ones counted before it stay.
pub fn skipped_compile(layer: &Layer) {
    uncount_compile(&folder_of(&layer.exe));
}

fn uncount_compile(dir: &Path) {
    let marker = dir.join(COMPILING);
    let counted: u32 = std::fs::read_to_string(&marker).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    if counted > 1 {
        let _ = std::fs::write(&marker, format!("{}\n", counted - 1));
    } else {
        let _ = std::fs::remove_file(&marker);
    }
}

/// Starts compiling every pipeline that is missing, in the environment of a game (`env`); told and stopped as [`setup`]. `behind`: with what
/// the PC has to spare. It ends when the launcher does.
#[cfg_attr(test, allow(dead_code))]
pub fn compile(layer: &Layer, env: &[(String, String)], behind: bool) -> anyhow::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let (logs, told) = (layer.home.join("logs"), crate::preload::logs_of(layer));
    std::fs::create_dir_all(&logs)?;
    std::fs::create_dir_all(&told)?;
    let out = std::fs::File::create(logs.join("native-compile.log"))?;
    let dir = folder_of(&layer.exe);
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8);
    let env = compile_env_with_guard(&dir, env, behind, cpus);
    let mut cmd = std::process::Command::new(dir.join(MAKER));
    cmd.arg("compile").arg(told);
    if behind {
        cmd.arg("behind");
    }
    cmd.stdin(std::process::Stdio::piped()).stderr(out.try_clone()?).stdout(out).creation_flags(CREATE_NO_WINDOW);
    crate::play::with_environment(&mut cmd, &env);
    Ok(cmd.spawn()?)
}

/// Starts making it ready; its progress goes where the shaders' preparation says its own
/// ([`crate::preload::logs_of`]), and it takes the same stop.
#[cfg_attr(test, allow(dead_code))]
pub fn setup(s: &Settings, layer: &Layer, version: &str, card: &str) -> anyhow::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let (logs, told) = (layer.home.join("logs"), crate::preload::logs_of(layer));
    std::fs::create_dir_all(&logs)?;
    std::fs::create_dir_all(&told)?;
    let out = std::fs::File::create(logs.join(SETUP_LOG))?;
    let mut cmd = std::process::Command::new(folder_of(&layer.exe).join(MAKER));
    cmd.arg("setup")
        .arg(Path::new(s.get("game_dir").trim()).join(crate::paths::GAME_EXE))
        .arg(told)
        .arg(stamp(s, layer, version, card))
        .arg(version)
        .stderr(out.try_clone()?)
        .stdout(out)
        .creation_flags(CREATE_NO_WINDOW);
    crate::play::with_environment(&mut cmd, &[]);
    Ok(cmd.spawn()?)
}

/// Why `setup` said no: the text for its kind, and its own words.
pub fn refusal(layer: &Layer) -> (&'static str, String) {
    refused(&std::fs::read_to_string(layer.home.join("logs").join(SETUP_LOG)).unwrap_or_default())
}

fn refused(log: &str) -> (&'static str, String) {
    let said = log.lines().rev().find_map(|line| line.trim_end().strip_prefix("refused\t")?.split_once('\t'));
    match said {
        Some(("game", why)) => ("eng_no_game", why.to_owned()),
        Some(("card", why)) => ("eng_no_card", why.to_owned()),
        Some(("space", why)) => ("eng_no_space", why.to_owned()),
        Some((_, why)) => ("eng_no_other", why.to_owned()),
        None => ("eng_no_other", format!("logs\\{SETUP_LOG}")),
    }
}

/// Why a game that ended at once did: the last error of its log.
pub fn why_ended(layer: &Layer, code: Option<i32>) -> String {
    let log = std::fs::read_to_string(layer.home.join("logs").join(LOG)).unwrap_or_default();
    last_error(&log).unwrap_or_else(|| code.map_or_else(|| "?".to_owned(), |code| format!("{code:#x}")))
}

fn last_error(log: &str) -> Option<String> {
    let said = log.lines().rev().find_map(|line| line.split_once(" ERROR ")).map(|(_, said)| said)?;
    // (Behind the part of the program that says it.)
    let said = said.split_once(": ").filter(|(of, _)| of.contains("::") || !of.contains(' ')).map_or(said, |(_, said)| said);
    Some(said.trim().chars().take(300).collect())
}

/// The program and the environment of a game in it, from the one `clancy.exe` would get (`env`): what `clancy.exe` takes as
/// arguments is given as variables, and what is only for the translation left out.
pub fn command(s: &Settings, layer: &Layer, mut env: Vec<(String, String)>, budget: Option<u32>) -> (PathBuf, Vec<(String, String)>) {
    const TRANSLATION_ONLY: [&str; 4] = ["CLANCY_SHADER_REPLACE", "CLANCY_PIPELINES_ALL", "CLANCY_PIPELINE_WAIT_MS", "CLANCY_WEATHER_FIX"];
    let keep_all_pipelines = s.on("pipelines_all");
    env.retain(|(name, _)| !TRANSLATION_ONLY.iter().any(|only| name.eq_ignore_ascii_case(only)));
    // (This engine sees by itself whether the keyboard mod in the game's folder has started, and leaves it the keys then. If it has not, Clancy's own count,
    // not a pad alone.)
    if crate::play::native_keys_active(s) && s.get("input") != "pad" {
        env.retain(|(name, value)| !(name.eq_ignore_ascii_case("CLANCY_CONTROLS") && value == "pad"));
        if s.get("input") != "auto" {
            env.push(("CLANCY_CONTROLS".to_owned(), s.get("input").to_owned()));
        }
    }
    // (What it has under a name of its own.)
    for (name, own) in [("CLANCY_AUDIO_LOCK", "CLANCY_AUDIO_HEAP_LOCK"), ("CLANCY_SHADER_THREADS", "CLANCY_PRELOAD_JOBS")] {
        if let Some(at) = env.iter().position(|(n, _)| n.eq_ignore_ascii_case(name)) {
            let value = env.remove(at).1;
            if !env.iter().any(|(n, _)| n.eq_ignore_ascii_case(own)) {
                env.push((own.to_owned(), value));
            }
        }
    }
    let mut set = |name: &str, value: String| {
        // (One the player typed among the extra variables stays.)
        if !env.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
            env.push((name.to_owned(), value));
        }
    };
    set("CLANCY_CONSOLE", s.get("console").to_owned());
    set("CLANCY_HOME", layer.home.display().to_string());
    set("CLANCY_LOG_FILE", layer.home.join("logs").join(LOG).display().to_string());
    // (The one the Controls page writes: looked for by itself, it can be another.)
    set("CLANCY_CONTROLS_INI", crate::options::controls_path(layer).display().to_string());
    if let Some(mb) = budget {
        set("CLANCY_STREAM_BUDGET_MB", mb.to_string());
    }
    // (The settings file's `vsync` is the translation's; there its name is this.)
    if s.on("vsync") {
        set("CLANCY_NO_TEARING", "1".to_owned());
    }
    set("CLANCY_NATIVE_PRELOAD_WAIT", if s.on("native_prewarm") { "1" } else { "0" }.to_owned());
    if keep_all_pipelines {
        set("CLANCY_PIPELINE_RELEASE", "0".to_owned());
    }
    (program_of(&layer.exe), env)
}

/// Options of the normal engine's catalogue that this one has nothing for.
pub const NOT_THERE: [&str; 7] =
    ["dlss_stabilise", "flight_mouse", "gi_after_ultra", "haptics_gain", "perf_warnings", "title_denoisers", "ultrawide_menus"];

/// What it reads from `settings.ini` and the normal engine from elsewhere: HDR and the window, each with the value it has by itself.
pub fn choices(s: &Settings) -> [(&'static str, &'static str, &'static str); 2] {
    [("hdr", if s.on("hdr") { "on" } else { "off" }, "off"), ("display_mode", if s.get("window_mode") == "windowed" { "windowed" } else { "borderless" }, "borderless")]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_ready_for_the_same_files_game_and_card_alone() {
        assert!(good("2.2.0 1-2 3-4 5-6\tCard 1\n", "2.2.0 1-2 3-4 5-6\tCard 1"));
        assert!(good("2.2.0 1-2 3-4 5-6\tCard 1", "2.2.0 1-2 3-4 5-6\t"), "the card not read yet");
        assert!(!good("2.2.0 1-2 3-4 5-6\tCard 1", "2.2.0 1-2 3-4 5-6\tCard 2"));
        assert!(!good("2.2.0 1-2 3-4 5-6\tCard 1", "2.3.0 1-2 3-4 5-6\t"));
        assert!(!good("", "2.2.0 1-2 3-4 5-6\t"));
    }

    #[test]
    fn why_it_said_no_and_why_a_game_ended_are_read_from_the_logs() {
        assert_eq!(refused("card: x\nrefused\tcard\tCard 1 lacks mesh shaders\r\n"), ("eng_no_card", "Card 1 lacks mesh shaders".to_owned()));
        assert_eq!(refused("refused\tspace\t3.2 GB are needed").0, "eng_no_space");
        assert_eq!(refused("nothing\n").0, "eng_no_other");
        let log = "2026-12-27T21:37:02Z  WARN a::b: x\n2026-12-27T21:37:03Z ERROR clancy_native_pc::start: the game cannot start: no card\n2026-12-27T21:37:04Z  INFO a: y\n";
        assert_eq!(last_error(log).as_deref(), Some("the game cannot start: no card"));
        assert_eq!(last_error("INFO all is well"), None);
    }

    #[test]
    fn its_game_gets_as_variables_what_the_other_gets_as_arguments() {
        let home = PathBuf::from(r"C:\Clancy");
        let layer = Layer { exe: home.join(r"bin\clancy.exe"), bin: home.join("bin"), replace: None, home: home.clone(), data: home.join("data") };
        let mut s = Settings::default();
        s.set("console", "series-s");
        s.set("vsync", "on");
        let env = vec![("CLANCY_AUDIO_LOCK".to_owned(), "1".to_owned()), ("CLANCY_SHADER_THREADS".to_owned(), "4".to_owned()), ("CLANCY_SHADER_REPLACE".to_owned(), "x".to_owned()), ("CLANCY_LOG_FILE".to_owned(), "mine.log".to_owned()), ("CLANCY_DISPLAY_SIZE".to_owned(), "host".to_owned())];
        let (program, env) = command(&s, &layer, env, Some(2500));
        assert_eq!(program, home.join(r"bin\native\clancy-game.exe"));
        let get = |name: &str| env.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
        assert_eq!((get("CLANCY_CONSOLE"), get("CLANCY_STREAM_BUDGET_MB"), get("CLANCY_SHADER_REPLACE")), (Some("series-s"), Some("2500"), None));
        assert_eq!((get("CLANCY_AUDIO_HEAP_LOCK"), get("CLANCY_PRELOAD_JOBS")), (Some("1"), Some("4")), "by its own names");
        assert_eq!((get("CLANCY_LOG_FILE"), get("CLANCY_NO_TEARING")), (Some("mine.log"), Some("1")));
        assert_eq!(get("CLANCY_CONTROLS_INI"), Some(r"C:\Clancy\bin\controls.ini"), "the file the Controls page writes");
        assert_eq!(get("CLANCY_DISPLAY_SIZE"), Some("host"), "without it the picture is 3840x2160 on every screen");
        assert_eq!(get("CLANCY_NATIVE_PRELOAD_WAIT"), Some("1"));
        s.set("native_prewarm", "off");
        let (_, env_off) = command(&s, &layer, Vec::new(), None);
        let get_off = |name: &str| env_off.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
        assert_eq!(get_off("CLANCY_NATIVE_PRELOAD_WAIT"), Some("0"));
    }

    #[test]
    fn a_skipped_compile_is_not_counted_as_an_interrupted_one() {
        let d = std::env::temp_dir().join(format!("clancy-compile-skip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let capped = |e: Vec<(String, String)>| e.iter().any(|(k, _)| k == "CLANCY_PRELOAD_JOBS");
        for _ in 0..3 {
            assert!(!capped(compile_env_with_guard(&d, &[], false, 20)));
            uncount_compile(&d);
        }
        assert!(!d.join(COMPILING).exists());
        // Two that came to harm still count, a skip after them or not.
        compile_env_with_guard(&d, &[], false, 20);
        compile_env_with_guard(&d, &[], false, 20);
        assert!(capped(compile_env_with_guard(&d, &[], false, 20)));
        uncount_compile(&d);
        assert!(capped(compile_env_with_guard(&d, &[], false, 20)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn compile_caps_threads_after_two_interrupted_attempts() {
        let d = std::env::temp_dir().join(format!("clancy-compile-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let has_jobs = |e: &[(String, String)]| e.iter().find(|(k, _)| k == "CLANCY_PRELOAD_JOBS").map(|(_, v)| v.clone());
        assert_eq!(has_jobs(&compile_env_with_guard(&d, &[], false, 20)), None);
        assert_eq!(has_jobs(&compile_env_with_guard(&d, &[], false, 20)), None);
        assert_eq!(has_jobs(&compile_env_with_guard(&d, &[], false, 20)), Some("8".into()));
        // Respects user's explicit CLANCY_PRELOAD_JOBS.
        let user = vec![("CLANCY_PRELOAD_JOBS".into(), "4".into())];
        assert_eq!(has_jobs(&compile_env_with_guard(&d, &user, false, 20)), Some("4".into()));
        // Background compile does not touch the marker or cap.
        assert_eq!(has_jobs(&compile_env_with_guard(&d, &[], true, 20)), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
