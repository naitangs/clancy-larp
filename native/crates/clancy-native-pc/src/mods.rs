//! Native mods: every `.dll` and `.asi` in Clancy's `mods` folders ([`dirs_of`]:
//! those a start without this program reads, and `mods` beside this program) is
//! loaded before the title starts. `CLANCY_NO_MODS=1` turns the folders off.
//!
//! A mod's loader that goes by the name of one of Windows' libraries
//! ([`PROXIES`]) and lies beside `clancy.exe`, one folder up from this
//! program, is loaded by its full path before them ([`load_proxies`]).
//! `CLANCY_HOST_NAME=<file name>` ([`host_name`]): the main module goes by that
//! name while all of this loads.
//!
//! The `.asi` files beside a plugin host ([`ASI_HOSTS`], ViceHook) are left
//! to that host, which loads them itself once it has loaded; if it fails to
//! load, they are loaded here as without it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub(crate) mod file_reads;
pub(crate) mod host_name;
pub(crate) mod truekeys;
mod vise;

/// Plugin hosts that load the `.asi` files beside them themselves.
const ASI_HOSTS: &[&str] = &["vicehook.dll"];

/// What happened to one mod file in [`load_folders`].
#[derive(Debug, PartialEq, Eq)]
enum ModEvent {
    /// Loaded.
    Loaded(PathBuf),
    /// `LoadLibraryW` failed with this Windows error.
    Failed(PathBuf, u32),
    /// An `.asi` beside a plugin host that loaded: the host loads it. Loaded
    /// here as well, it would run twice, or fail with error 126 when it sorts
    /// before the host DLL it imports.
    LeftToHost { asi: PathBuf, host: PathBuf },
}

#[cfg(windows)]
fn load_library(path: &Path) -> Result<(), u32> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut std::ffi::c_void, flags: u32) -> *mut std::ffi::c_void;
        fn GetLastError() -> u32;
    }
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
    let abs = std::path::absolute(path).ok();
    let target = abs.as_deref().unwrap_or(path);
    let flags = if target.is_absolute() { LOAD_WITH_ALTERED_SEARCH_PATH } else { 0 };
    let wide: Vec<u16> = target.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated UTF-16 path; the module stays loaded for the process.
    let handle = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) };
    if handle.is_null() {
        // SAFETY: plain query of this thread's last error.
        Err(unsafe { GetLastError() })
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn load_library(_path: &Path) -> Result<(), u32> {
    Err(0)
}

/// Windows' error for a library that is not there: the one asked for, or, as with a mod that lies where it was found, one of those it needs.
const NOT_THERE: u32 = 126;

/// Whether Windows finds a library by its name alone, as it does for those a mod needs. (Names of its own that stand for no file are always there.)
#[cfg(windows)]
fn found(name: &str) -> bool {
    use windows_sys::Win32::Storage::FileSystem::SearchPathW;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("api-ms-") || lower.starts_with("ext-ms-") {
        return true;
    }
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: a text with an end, and questions that write nowhere: without room for an answer the second one says how much it takes.
    unsafe {
        !GetModuleHandleW(wide.as_ptr()).is_null()
            || SearchPathW(std::ptr::null(), wide.as_ptr(), std::ptr::null(), 0, std::ptr::null_mut(), std::ptr::null_mut()) != 0
    }
}

#[cfg(not(windows))]
fn found(_name: &str) -> bool {
    true
}

/// The libraries the program file `data` needs and [`found`] does not find. `None`: it is no program file for this PC.
fn lacks(data: &[u8], found: impl Fn(&str) -> bool) -> Option<Vec<String>> {
    // A file may name one library several times, in large and in small letters.
    let mut lacks: Vec<String> = Vec::new();
    for needed in clancy_native_pe::ImageInfo::parse(data).ok()?.imports {
        if !found(&needed.dll) && !lacks.iter().any(|l| l.eq_ignore_ascii_case(&needed.dll)) {
            lacks.push(needed.dll);
        }
    }
    Some(lacks)
}

/// What the log says of a mod that did not load for [`NOT_THERE`].
fn why_not(lacks: Option<Vec<String>>) -> String {
    match lacks {
        None => "the file is damaged, or no 64-bit library".into(),
        Some(names) if names.is_empty() => "all it needs is there, but one of those files needs another one that is not".into(),
        Some(names) => format!("it needs {}, not found on this PC", names.join(", ")),
    }
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn file_stem(path: &Path) -> String {
    path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Loads the mods of `folders` (each one's `.dll` and `.asi` files, the
/// folders in search order) with `load`, by file name within a folder, a file
/// name already seen in an earlier folder skipped, and tells `event` what
/// happened to each. In a folder with a plugin host, the `.asi` files wait
/// for the host's result: left to the host once it has loaded, else loaded
/// after it, as without a host.
fn load_folders(folders: Vec<Vec<PathBuf>>, mut load: impl FnMut(&Path) -> Result<(), u32>, mut event: impl FnMut(ModEvent)) {
    let lower = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase());
    let mut seen: HashSet<String> = HashSet::new();
    let mut load_one = |path: PathBuf, event: &mut dyn FnMut(ModEvent)| -> bool {
        match load(&path) {
            Ok(()) => {
                event(ModEvent::Loaded(path));
                true
            }
            Err(code) => {
                event(ModEvent::Failed(path, code));
                false
            }
        }
    };
    for mut files in folders {
        files.sort();
        let host = files
            .iter()
            .find(|p| lower(p).is_some_and(|n| ASI_HOSTS.contains(&n.as_str()) && !seen.contains(&n)))
            .cloned();
        let mut waiting: Vec<PathBuf> = Vec::new();
        let mut host_loaded = false;
        for path in files {
            let Some(name) = lower(&path) else { continue };
            if !seen.insert(name) {
                continue;
            }
            if host.is_some() && has_ext(&path, "asi") {
                waiting.push(path);
            } else if host.as_ref() == Some(&path) {
                host_loaded = load_one(path, &mut event);
            } else {
                load_one(path, &mut event);
            }
        }
        for asi in waiting {
            match &host {
                Some(host) if host_loaded => event(ModEvent::LeftToHost { asi, host: host.clone() }),
                _ => {
                    load_one(asi, &mut event);
                }
            }
        }
    }
}

/// The folder of this program's parts beside `clancy.exe` (`apps/clancy/src/native.rs`).
const NATIVE: &str = "native";

/// The folder `clancy.exe` is in: the one above `program`, this program's, if that is called [`NATIVE`]; else this program stands where it would.
fn clancys(program: &Path) -> Option<&Path> {
    if program.file_name().is_some_and(|name| name.eq_ignore_ascii_case(NATIVE)) { program.parent() } else { Some(program) }
}

/// The folder `clancy.exe` is in.
pub(crate) fn clancys_folder() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    clancys(exe.parent()?).map(Path::to_owned)
}

/// Where another maker's MFG Unlocker for the RTX 20 and 30 is looked for: `named` (`CLANCY_MFG_UNLOCKER_DLL`) alone if that is set; else the folders `mfg`
/// and `mfg-unlocker` in Clancy's own folder `home`, beside `clancy.exe` (`program`) and above it, and `winmm.dll` beside it. (Clancy's `mods.rs`.)
fn unlocker_places(named: Option<PathBuf>, home: Option<&Path>, program: Option<&Path>) -> Vec<PathBuf> {
    if let Some(named) = named {
        return vec![named];
    }
    let folders = [home, program, program.and_then(Path::parent)].into_iter().flatten().flat_map(|f| [f.join("mfg"), f.join("mfg-unlocker")]);
    folders.flat_map(|f| [f.join("winmm.dll"), f.join("MFGUnlocker.dll")]).chain(program.map(|p| p.join("winmm.dll"))).collect()
}

/// The same for this player.
fn places_of_unlocker() -> Vec<PathBuf> {
    let of = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = of("CLANCY_HOME").or_else(|| Some(of("LOCALAPPDATA")?.join("clancy")));
    unlocker_places(of("CLANCY_MFG_UNLOCKER_DLL"), home.as_deref(), clancys_folder().as_deref())
}

/// That library, if the player has it.
pub(crate) fn unlocker() -> Option<PathBuf> {
    places_of_unlocker().into_iter().find(|file| file.is_file())
}

/// The player asked for it on an RTX 20 or 30, and there is none: the log says where it was looked for.
pub(crate) fn no_unlocker() {
    let places: Vec<String> = places_of_unlocker().iter().map(|file| file.display().to_string()).collect();
    tracing::warn!("mods: the MFG Unlocker is asked for, but its file is in none of these places: {}", places.join("; "));
}

static UNLOCKER: AtomicBool = AtomicBool::new(false);

pub(crate) fn unlocker_loaded() -> bool {
    UNLOCKER.load(Relaxed)
}

/// Loads it. It has to be there before Streamline, and without Streamline it lets no frame generation through.
pub(crate) fn load_unlocker(dll: &Path) {
    match load_library(dll) {
        Ok(()) => {
            UNLOCKER.store(true, Relaxed);
            tracing::info!(path = %dll.display(), "mods: the MFG Unlocker is loaded");
            tracing::warn!("mods: on an RTX 20 or 30 DLSS's upscaler often fails beside it (0xBAD00004); frame generation by Streamline does not need that one");
        }
        Err(code) => tracing::warn!(path = %dll.display(), error = code, "mods: the MFG Unlocker did not load"),
    }
}

/// The folders mods are read from, in order, each once: `named` (`CLANCY_MODS_DIR`); those Clancy reads (`mods` in the folder above `clancy.exe`'s,
/// beside it, and in `%LOCALAPPDATA%\clancy`); and `mods` beside this program, whose folder is `program`.
fn dirs_of(named: Option<PathBuf>, program: Option<&Path>, local: Option<&Path>) -> Vec<PathBuf> {
    let clancy = program.and_then(clancys);
    let beside = [clancy.and_then(Path::parent), clancy].into_iter().flatten().map(|dir| dir.join("mods"));
    let local = local.map(|dir| dir.join("clancy").join("mods"));
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in named.into_iter().chain(beside).chain(local).chain(program.map(|dir| dir.join("mods"))) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// The names of Windows' libraries under which mods' loaders lie beside `clancy.exe`: Windows takes them for that program, and the title is not in it.
/// (`winmm.dll`: the MFG Unlocker and others; `xinput1_4.dll`: VISE's. Those of the graphics are not among them: they have to be there before a device.)
const PROXIES: [&str; 2] = ["winmm.dll", "xinput1_4.dll"];

/// The [`PROXIES`] that lie beside `clancy.exe`, if this program, whose folder is `program`, runs from the folder below it. (One beside this program is
/// Windows' to load.)
fn proxies(program: &Path, is_file: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let Some(above) = clancys(program).filter(|&dir| dir != program) else { return Vec::new() };
    PROXIES.iter().filter(|name| !is_file(&program.join(name))).map(|name| above.join(name)).filter(|file| is_file(file)).collect()
}

/// Loads them. (By their full path, so ours go on calling Windows' own: a pad is read as without one.)
fn load_proxies(program: &Path) {
    for proxy in proxies(program, Path::is_file) {
        match load_library(&proxy) {
            Ok(()) => tracing::info!(path = %proxy.display(), "mods: the loader beside clancy.exe is loaded"),
            Err(code) => tracing::warn!(path = %proxy.display(), error = code, "mods: the loader beside clancy.exe did not load"),
        }
    }
}

/// Names of mods' loaders nobody loads from beside `clancy.exe`: Windows takes them for the program they lie beside, and that is not the title.
const NOT_FROM_THERE: [&str; 2] = ["dxgi.dll", "version.dll"];

/// Those of [`NOT_FROM_THERE`] that lie beside `clancy.exe` and not beside this program, whose folder is `program`: their place is this one's. (Only a hint for
/// the log: another library may go by such a name.)
fn misplaced(program: &Path, is_file: impl Fn(&Path) -> bool) -> Vec<&'static str> {
    let Some(above) = clancys(program).filter(|&dir| dir != program) else { return Vec::new() };
    NOT_FROM_THERE.into_iter().filter(|name| is_file(&above.join(name)) && !is_file(&program.join(name))).collect()
}

fn none_wanted() -> bool {
    std::env::var("CLANCY_NO_MODS").is_ok_and(|v| v.trim() == "1")
}

/// [`dirs_of`], for this player.
fn folders() -> Vec<PathBuf> {
    let program = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_owned()));
    let folder = |variable: &str| std::env::var_os(variable).filter(|value| !value.is_empty()).map(PathBuf::from);
    dirs_of(folder("CLANCY_MODS_DIR"), program.as_deref(), folder("LOCALAPPDATA").as_deref())
}

/// The script host in one of those folders, for the game at `base` ([`vise`]).
pub(crate) fn script_host(base: usize, size: u32) {
    if !none_wanted() {
        vise::start(&folders(), base, size);
    }
}

/// Subfolder inside each mod directory holding one isolated folder per mod (`mods\packages\<id>\`).
const PACKAGES_DIR: &str = "packages";

/// Expands each mod directory into its own top-level `.dll`/`.asi` list plus one list per
/// immediate subfolder under `packages\<id>\` (never recursing deeper).
fn expand_mod_folders(dirs: &[PathBuf]) -> Vec<Vec<PathBuf>> {
    let list_files = |d: &Path| -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(d) else { return Vec::new() };
        entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && (has_ext(p, "dll") || has_ext(p, "asi")))
            .collect()
    };
    let mut folders = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        folders.push(list_files(dir));
        let pkgs_root = dir.join(PACKAGES_DIR);
        if let Ok(pkgs) = std::fs::read_dir(&pkgs_root) {
            let mut pkg_dirs: Vec<PathBuf> = pkgs
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect();
            pkg_dirs.sort();
            for pkg in pkg_dirs {
                let files = list_files(&pkg);
                if !files.is_empty() {
                    folders.push(files);
                }
            }
        }
    }
    folders
}

/// Loads the [`PROXIES`], then the `.dll` and `.asi` mods ([`dirs_of`], [`load_folders`]), the mods unless `CLANCY_NO_MODS=1`.
pub fn load_mods() {
    let program = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_owned()));
    let clancys = program.as_deref().and_then(clancys).map(Path::to_owned);
    let _name = host_name::apply(clancys.as_deref());
    match crate::system::program::can_be_read() {
        0 => {}
        pages => tracing::info!("mods: {pages} KiB of the program that nobody may read can be read now: loaders look through all of it"),
    }
    if let Some(program) = &program {
        load_proxies(program);
        let misplaced = misplaced(program, Path::is_file);
        if !misplaced.is_empty() {
            tracing::warn!("mods: {} beside clancy.exe: the game does not load it from there, it runs from the folder native", misplaced.join(", "));
        }
    }
    if none_wanted() {
        tracing::info!("mods: off (CLANCY_NO_MODS=1)");
        return;
    }
    let dirs = folders();
    let there: Vec<String> = dirs.iter().filter(|dir| dir.is_dir()).map(|dir| dir.display().to_string()).collect();
    tracing::info!("mods: folders read: {}", if there.is_empty() { "none is there".to_owned() } else { there.join(", ") });
    // (Files a mod names without a folder are beside `clancy.exe` too, where a start without this program looks for them. Nothing of ours is named so.)
    if let Some(clancys) = clancys.filter(|_| !there.is_empty())
        && let Err(e) = std::env::set_current_dir(&clancys)
    {
        tracing::warn!("mods: {} cannot be the current folder: {e}", clancys.display());
    }
    let folders = expand_mod_folders(&dirs);
    load_folders(folders, load_library, |event| match event {
        ModEvent::Loaded(dll) => {
            let name = file_stem(&dll);
            tracing::info!(mod_name = %name, path = %dll.display(), "mod loaded");
        }
        ModEvent::Failed(dll, code @ NOT_THERE) if dll.is_file() => {
            let name = file_stem(&dll);
            let why = why_not(std::fs::read(&dll).ok().and_then(|data| lacks(&data, found)));
            tracing::warn!(mod_name = %name, path = %dll.display(), error = code, "mod failed to load: {why}");
        }
        ModEvent::Failed(dll, code) => {
            let name = file_stem(&dll);
            tracing::warn!(mod_name = %name, path = %dll.display(), error = code, "mod failed to load");
        }
        ModEvent::LeftToHost { asi, host } => {
            let name = file_stem(&asi);
            tracing::info!(mod_name = %name, path = %asi.display(), host = %host.display(), "mod left to its plugin host");
        }
    });
    file_reads::look();
}

#[cfg(test)]
mod tests {
    use super::{ModEvent, dirs_of, load_folders, misplaced, proxies, unlocker_places};
    use std::path::{Path, PathBuf};

    #[test]
    fn the_folders_are_clancys_wherever_this_program_lies() {
        let local = Path::new("L");
        let below = dirs_of(None, Some(Path::new("root/bin/native")), Some(local));
        assert_eq!(below, ["root/mods", "root/bin/mods", "L/clancy/mods", "root/bin/native/mods"].map(PathBuf::from));
        // Where `clancy.exe` would be: beside it is its own, once.
        let beside = dirs_of(Some("mine".into()), Some(Path::new("root/bin")), Some(local));
        assert_eq!(beside, ["mine", "root/mods", "root/bin/mods", "L/clancy/mods"].map(PathBuf::from));
        assert!(dirs_of(None, None, None).is_empty());
    }

    #[test]
    fn a_loader_beside_clancy_is_taken_unless_one_lies_beside_this_program() {
        let there = |files: &'static [&'static str]| move |file: &Path| files.iter().any(|f| Path::new(f) == file);
        let native = Path::new("game/native");
        assert_eq!(proxies(native, there(&["game/xinput1_4.dll", "game/version.dll"])), [PathBuf::from("game/xinput1_4.dll")]);
        assert_eq!(proxies(native, there(&["game/winmm.dll", "game/xinput1_4.dll"])), ["game/winmm.dll", "game/xinput1_4.dll"].map(PathBuf::from));
        // Windows has taken that one already.
        assert!(proxies(native, there(&["game/xinput1_4.dll", "game/native/xinput1_4.dll"])).is_empty());
        // This program stands where `clancy.exe` would: Windows takes them all.
        assert!(proxies(Path::new("game"), there(&["game/xinput1_4.dll"])).is_empty());
    }

    #[test]
    fn what_nobody_loads_beside_clancy_is_named_once() {
        let there = |files: &'static [&'static str]| move |file: &Path| files.iter().any(|f| Path::new(f) == file);
        let native = Path::new("game/native");
        assert!(misplaced(native, there(&[])).is_empty());
        // Those are loaded from there.
        assert!(misplaced(native, there(&["game/winmm.dll", "game/xinput1_4.dll"])).is_empty());
        assert_eq!(misplaced(native, there(&["game/version.dll", "game/dxgi.dll"])), ["dxgi.dll", "version.dll"]);
        // One beside the title is the one it takes.
        assert_eq!(misplaced(native, there(&["game/version.dll", "game/dxgi.dll", "game/native/dxgi.dll"])), ["version.dll"]);
        // This program stands where `clancy.exe` would.
        assert!(misplaced(Path::new("game"), there(&["game/dxgi.dll"])).is_empty());
    }

    #[test]
    fn the_unlocker_is_where_clancy_looks_for_it() {
        let all = unlocker_places(None, Some(Path::new("H")), Some(Path::new("root/bin")));
        let first = ["H/mfg/winmm.dll", "H/mfg/MFGUnlocker.dll", "H/mfg-unlocker/winmm.dll", "H/mfg-unlocker/MFGUnlocker.dll", "root/bin/mfg/winmm.dll"];
        assert_eq!(all[..5], first.map(PathBuf::from));
        assert!(all.contains(&PathBuf::from("root/mfg-unlocker/winmm.dll")));
        assert_eq!(all.last(), Some(&PathBuf::from("root/bin/winmm.dll")));
        assert_eq!(unlocker_places(Some("mine.dll".into()), Some(Path::new("H")), None), [PathBuf::from("mine.dll")]);
    }

    fn run(folders: Vec<Vec<&str>>, fail: &[&str]) -> Vec<ModEvent> {
        let folders = folders.into_iter().map(|f| f.into_iter().map(PathBuf::from).collect()).collect();
        let mut events = Vec::new();
        load_folders(
            folders,
            |p| if fail.iter().any(|f| p.ends_with(f)) { Err(126) } else { Ok(()) },
            |e| events.push(e),
        );
        events
    }

    #[test]
    fn loads_dlls_and_asis_and_skips_duplicate_names() {
        let events = run(vec![vec!["a/menu.dll", "a/trainer.asi"], vec!["b/MENU.dll", "b/other.dll"]], &[]);
        assert_eq!(
            events,
            vec![
                ModEvent::Loaded("a/menu.dll".into()),
                ModEvent::Loaded("a/trainer.asi".into()),
                ModEvent::Loaded("b/other.dll".into()),
            ]
        );
    }

    #[test]
    fn asis_beside_vicehook_are_left_to_it_unless_it_fails() {
        let events = run(vec![vec!["m/x.asi", "m/ViceHook.dll"]], &[]);
        assert_eq!(
            events,
            vec![
                ModEvent::Loaded("m/ViceHook.dll".into()),
                ModEvent::LeftToHost { asi: "m/x.asi".into(), host: "m/ViceHook.dll".into() },
            ]
        );
        let events = run(vec![vec!["m/x.asi", "m/ViceHook.dll"]], &["ViceHook.dll"]);
        assert_eq!(
            events,
            vec![ModEvent::Failed("m/ViceHook.dll".into(), 126), ModEvent::Loaded("m/x.asi".into())]
        );
    }

    #[test]
    fn expand_mod_folders_isolates_each_package_folder_one_level_deep() {
        let dir = std::env::temp_dir().join(format!("clancy-native-expand-mods-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("packages").join("alpha").join("sub")).unwrap();
        std::fs::create_dir_all(dir.join("packages").join("beta")).unwrap();
        std::fs::create_dir_all(dir.join("vise")).unwrap();

        std::fs::write(dir.join("top.dll"), b"").unwrap();
        std::fs::write(dir.join("packages").join("alpha").join("a.asi"), b"").unwrap();
        std::fs::write(dir.join("packages").join("alpha").join("ViceHook.dll"), b"").unwrap();
        std::fs::write(dir.join("packages").join("alpha").join("sub").join("deep.dll"), b"").unwrap();
        std::fs::write(dir.join("packages").join("beta").join("b.dll"), b"").unwrap();
        std::fs::write(dir.join("vise").join("vise_core.dll"), b"").unwrap();

        let expanded = super::expand_mod_folders(&[dir.clone()]);
        assert_eq!(expanded.len(), 3);
        let names = |v: &[PathBuf]| -> Vec<String> {
            let mut n: Vec<String> = v.iter().filter_map(|p| p.file_name().map(|s| s.to_string_lossy().into_owned())).collect();
            n.sort();
            n
        };
        assert_eq!(names(&expanded[0]), vec!["top.dll"]);
        assert_eq!(names(&expanded[1]), vec!["ViceHook.dll", "a.asi"]);
        assert_eq!(names(&expanded[2]), vec!["b.dll"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
