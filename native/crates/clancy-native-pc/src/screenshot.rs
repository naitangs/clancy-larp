//! The key for a screenshot, and the game's own camera for photos: the window's picture as a PNG file, where Clancy puts its own. (Folder, names and key are Clancy's: `clancy-hle`
//! `modules/display.rs`, GPL-3.0-or-later.)
//!
//! `CLANCY_SCREENSHOT_DIR`: `clancy` (its folder `screenshots`), `pictures`, `captures`, or a folder; without it the setting `screenshot_folder` says it.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use clancy_native_core::i18n;
use windows::Win32::Foundation::{E_FAIL, S_OK};
use windows::core::HRESULT;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};

use crate::panels;
use crate::render::pictures;

/// One is under way: until it is written there is no other.
static UNDER_WAY: AtomicBool = AtomicBool::new(false);
const WAITS: Duration = Duration::from_secs(10);

fn folder() -> Option<PathBuf> {
    let of = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = of("CLANCY_HOME").or_else(|| Some(of("LOCALAPPDATA")?.join("clancy")));
    let set = std::env::var("CLANCY_SCREENSHOT_DIR").ok().filter(|set| !set.trim().is_empty());
    folder_for(Some(set.as_deref().unwrap_or(crate::settings::screenshot_folder())), of("USERPROFILE"), home)
}

fn folder_for(set: Option<&str>, profile: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    match set.map(str::trim).unwrap_or_default() {
        "" | "clancy" => home.map(|home| home.join("screenshots")),
        "pictures" => profile.map(|own| own.join("Pictures").join("Clancy")),
        "captures" => profile.map(|own| own.join("Videos").join("Captures")),
        path => Some(PathBuf::from(path)),
    }
}

/// How the pictures are named unless the player says otherwise. (`[number]` counts what is there already under the same name.)
pub(crate) const NAMES: &str = "Clancy_[date]_[time]";
/// Letters a pattern of the player's may have: with the time filled in the game's 250 bytes have room for it in every script.
pub(crate) const LONGEST: usize = 60;
const NUMBER: &str = "[number]";

/// The player's pattern; none: [`NAMES`].
static CHOSEN: Mutex<Option<String>> = Mutex::new(None);

/// The names from now on. What it says is made fit for a file ([`fit`]); what is kept of it is the answer, none for the usual names.
pub(crate) fn set_names(pattern: Option<&str>) -> Option<String> {
    let fits = pattern.and_then(fit).filter(|pattern| pattern != NAMES);
    CHOSEN.lock().unwrap_or_else(PoisonError::into_inner).clone_from(&fits);
    fits
}

pub(crate) fn names() -> String {
    CHOSEN.lock().unwrap_or_else(PoisonError::into_inner).clone().unwrap_or_else(|| NAMES.into())
}

/// The name a picture taken now would have.
pub(crate) fn next_name() -> Option<String> {
    Some(name(&folder()?, &names(), &time())?.file_name()?.to_string_lossy().into_owned())
}

/// A pattern as Windows takes it for a file's name: without the letters it forbids and without the ending, which is always `.png`. None: nothing is left.
fn fit(pattern: &str) -> Option<String> {
    let mut left: String = pattern.trim().chars().take(LONGEST).collect();
    if left.to_ascii_lowercase().ends_with(".png") {
        left.truncate(left.len() - 4);
    }
    let allowed = |c: char| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '-' } else { c };
    let left = left.chars().map(allowed).collect::<String>();
    // (The words in brackets however they are written.)
    let left = ["[date]", "[time]", NUMBER].into_iter().fold(left, |text, word| {
        let small = text.to_ascii_lowercase();
        let mut out = String::new();
        let mut from = 0;
        for (at, _) in small.match_indices(word) {
            out.push_str(&text[from..at]);
            out.push_str(word);
            from = at + word.len();
        }
        out + &text[from..]
    });
    let left = left.trim().trim_end_matches(['.', ' ']);
    (!left.is_empty()).then(|| left.to_owned())
}

/// Names Windows keeps for devices, whatever their ending.
fn a_device(name: &str) -> bool {
    let first = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |of| first.strip_prefix(of).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}

/// A name nothing in `folder` has yet, for a picture taken at `time` (day and time of day, `_` between them).
fn name(folder: &Path, pattern: &str, time: &str) -> Option<PathBuf> {
    let (day, hour) = time.split_once('_').unwrap_or((time, ""));
    let mut filled = pattern.replace("[date]", day).replace("[time]", hour);
    if a_device(&filled) {
        filled.insert(0, '_');
    }
    let free = |name: String| Some(folder.join(name + ".png")).filter(|path| !path.exists());
    let Some((before, after)) = filled.split_once(NUMBER) else {
        return (0..1000).find_map(|n| free(if n == 0 { filled.clone() } else { format!("{filled}_{n}") }));
    };
    // One more than the highest there, so that they stay in the order they were taken in when some are deleted.
    let after = after.replace(NUMBER, "");
    let number = |file: std::fs::DirEntry| {
        let file = file.file_name().to_string_lossy().to_lowercase();
        let digits = file.strip_prefix(&before.to_lowercase())?.strip_suffix(&format!("{after}.png").to_lowercase())?;
        digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse::<u32>().ok())?
    };
    let highest = std::fs::read_dir(folder).ok().and_then(|files| files.flatten().filter_map(number).max()).unwrap_or(0);
    (1..=1000).find_map(|n| free(format!("{before}{:04}{after}", highest.checked_add(n)?)))
}

fn time() -> String {
    // SAFETY: plain numbers, filled in by a plain question.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    format!("{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// How many seconds the clock on the wall is ahead of the world's.
fn ahead() -> i64 {
    // SAFETY: plain numbers, filled in by plain questions.
    let [here, world] = unsafe {
        let mut both = [std::mem::zeroed(); 2];
        GetLocalTime(&mut both[0]);
        GetSystemTime(&mut both[1]);
        both
    };
    let within = |t: &windows_sys::Win32::Foundation::SYSTEMTIME| i64::from(t.wHour) * 60 + i64::from(t.wMinute);
    // (To the quarter of an hour, which is as fine as they are, and at most a day apart.)
    let days = i64::from(here.wDayOfWeek) - i64::from(world.wDayOfWeek);
    let days = if days.abs() > 1 { -days.signum() } else { days };
    ((within(&here) - within(&world) + days * 1440) as f64 / 15.0).round() as i64 * 900
}

/// Writes the photos taken with the game's phone into a folder beside the screenshots: which one, and what came of it.
pub(crate) fn phone_photos() -> std::io::Result<(PathBuf, crate::player::photos::Written)> {
    let no = |why| std::io::Error::other(why);
    let from = crate::system::storage().ok_or_else(|| no("the game's folder is not known"))?;
    let to = folder().ok_or_else(|| no("no folder for screenshots"))?.join("phone");
    let done = crate::player::photos::write_out(from, &to, ahead())?;
    Ok((to, done))
}

/// Whether this key is the one for it.
pub(crate) fn is_key(vk: usize) -> bool {
    clancy_native_input::screenshot_keys().iter().any(|&key| usize::from(key) == vk)
}

/// Takes one of what is shown now, and says so when it is there. Nobody waits for it.
pub(crate) fn take() {
    begin();
}

/// The same; the path it will have, or none if there is one under way or it cannot be.
fn begin() -> Option<PathBuf> {
    if UNDER_WAY.swap(true, Relaxed) {
        return None;
    }
    let failed = |why: String| {
        tracing::warn!("screenshot: {why}");
        panels::warning_notice(i18n::text("notice.shot.title"), i18n::format("notice.shot.failed", &[&why]));
        UNDER_WAY.store(false, Relaxed);
    };
    let path = place().map_err(failed).ok()?;
    // (Now, not when the thread has begun: frames go by meanwhile.)
    pictures::want_next(&path);
    let work = {
        let path = path.clone();
        move || match taken(&path) {
            Ok(()) => {
                panels::notice(i18n::text("notice.shot.title"), path.file_name().unwrap_or_default().to_string_lossy());
                UNDER_WAY.store(false, Relaxed);
            }
            Err(why) => failed(why),
        }
    };
    std::thread::Builder::new().name("pc-screenshot".into()).spawn(work).map_err(|e| failed(e.to_string())).ok()?;
    Some(path)
}

/// What the game's camera for photos gets back: a name for the picture, and in which formats there is one (1: as a plain screen shows it).
#[repr(C)]
pub(crate) struct Shot {
    name: [u8; 250],
    formats: u16,
}

impl Shot {
    fn of(path: &Path) -> Shot {
        let mut shot = Shot { name: [0; 250], formats: 1 };
        // (The last byte stays nought: the name ends there.)
        shot.name[..249].iter_mut().zip(path.file_name().unwrap_or_default().to_string_lossy().bytes()).for_each(|(to, from)| *to = from);
        shot
    }
}

/// The game takes a photo: the picture goes where the key's go. (`XAppCaptureTakeScreenshot`, as Clancy's `modules/display.rs` answers it.)
pub(crate) extern "system" fn of_the_game(_user: usize, shot: *mut Shot) -> HRESULT {
    let Some(path) = begin() else { return E_FAIL };
    if !shot.is_null() {
        // SAFETY: the game's room for it, by the function's contract.
        unsafe { shot.write_unaligned(Shot::of(&path)) };
    }
    S_OK
}

fn place() -> Result<PathBuf, String> {
    let folder = folder().ok_or("there is no folder for it")?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    name(&folder, &names(), &time()).ok_or_else(|| "every name for it is taken".into())
}

fn taken(path: &Path) -> Result<(), String> {
    let every = Duration::from_millis(20);
    for _ in 0..WAITS.as_millis() / every.as_millis() {
        if let Some(done) = pictures::there(path) {
            done?;
            tracing::info!("screenshot: {}", path.display());
            return Ok(());
        }
        std::thread::sleep(every);
    }
    Err("no picture came".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_where_clancys_go() {
        let of = |set| folder_for(set, Some("U".into()), Some("H".into())).unwrap();
        assert_eq!([of(None), of(Some(" ")), of(Some("clancy"))], [(); 3].map(|()| Path::new("H").join("screenshots")));
        assert_eq!(of(Some("pictures")), Path::new("U").join("Pictures").join("Clancy"));
        assert_eq!(of(Some("captures")), Path::new("U").join("Videos").join("Captures"));
        assert_eq!(of(Some(r"D:\Shots")), Path::new(r"D:\Shots"));
        assert_eq!(folder_for(None, Some("U".into()), None), None);
    }

    #[test]
    fn the_game_gets_a_name_that_ends() {
        assert_eq!((size_of::<Shot>(), std::mem::offset_of!(Shot, formats)), (252, 250));
        let shot = Shot::of(&Path::new("H").join("Clancy_1.png"));
        assert_eq!((&shot.name[..13], shot.formats), (&b"Clancy_1.png\0"[..], 1));
        let long = Shot::of(Path::new(&"x".repeat(400)));
        assert_eq!((long.name[248], long.name[249]), (b'x', 0));
    }

    #[test]
    fn a_second_one_has_a_name_of_its_own() {
        let folder = std::env::temp_dir().join(format!("clancy-shots-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let first = name(&folder, NAMES, "2026-12-17_16-35-12").unwrap();
        assert_eq!(first.file_name().unwrap(), "Clancy_2026-12-17_16-35-12.png");
        std::fs::write(&first, b"").unwrap();
        assert_eq!(name(&folder, NAMES, "2026-12-17_16-35-12").unwrap().file_name().unwrap(), "Clancy_2026-12-17_16-35-12_1.png");
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(time().len(), 19);
    }

    #[test]
    fn the_player_says_how_they_are_named() {
        let folder = std::env::temp_dir().join(format!("hustler-shot-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let of = |pattern: &str| name(&folder, pattern, "2026-12-17_16-35-12").unwrap().file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(of("[date] at [time], beach"), "2026-12-17 at 16-35-12, beach.png");
        assert_eq!(of("Beach [date] [number]"), "Beach 2026-12-17 0001.png");
        for taken in ["Beach 2026-12-17 0001.png", "beach 2026-12-17 0007.PNG", "Beach 2026-12-17 x.png", "Beach 2026-12-16 0044.png", "Same.png"] {
            std::fs::write(folder.join(taken), b"").unwrap();
        }
        assert_eq!(of("Beach [date] [number]"), "Beach 2026-12-17 0008.png", "after the last one, not in the gap");
        assert_eq!(of("[number]"), "0001.png");
        assert_eq!(of("Same"), "Same_1.png", "nothing is written over");
        std::fs::write(folder.join("Shot4294967295.png"), b"").unwrap();
        assert_eq!(name(&folder, "Shot[number]", "a_b"), None, "no number is left");
        assert_eq!([of("nul"), of("Com1.x"), of("Common")], ["_nul.png", "_Com1.x.png", "Common.png"]);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(name(&folder, "a[number]", "a_b").unwrap(), folder.join("a0001.png"), "a folder that is not there yet");
    }

    #[test]
    fn a_pattern_is_made_fit_for_a_file() {
        let of = |text| fit(text).unwrap_or_default();
        assert_eq!(of(r#" ..\a/b:c*?"<>|.PNG "#), "..-a-b-c------");
        assert_eq!(of("Ü [Date]_[NUMBER]. "), "Ü [date]_[number]");
        assert_eq!([of(""), of(" .png"), of("..")], ["", "", ""]);
        assert_eq!(of(&"é".repeat(90)).chars().count(), LONGEST);
        assert_eq!(fit(NAMES).as_deref(), Some(NAMES));
    }
}
