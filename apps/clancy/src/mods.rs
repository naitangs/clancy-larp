//! Native mod DLL/ASI loader and MFG Unlocker loader for `clancy`.
//!
//! - `CLANCY_MFG_UNLOCKER=1` (or `true`/`on`) or `CLANCY_MFG_UNLOCKER_DLL=<path>`: enables the
//!   built-in native MFG unlocker (`2x`–`6x` on RTX 40 Ada / RTX 50 Blackwell) and also loads
//!   an external MFG Unlocker DLL (`winmm.dll` or `MFGUnlocker.dll`) before the D3D12 device or
//!   Streamline initializes when present (picking Streamline automatically if external proxy +
//!   Streamline files exist on RTX 30/20-series GPUs via `fg_choice`).
//!   With the DLSS INT8 package making the generated frames (`CLANCY_DLSS_INT8`,
//!   `CLANCY_DLSS_INT8_FG`), no unlocker is loaded by any way below (its own loader, a
//!   `winmm.dll` beside `clancy.exe` that is the unlocker, an unlocker in `mods\`), and the
//!   Streamline backend is picked for the package.
//! - Built-in `mods\` loader: loads every `.dll` / `.asi` in `<clancy-root>\mods`, `<exe-dir>\mods`,
//!   and `%LOCALAPPDATA%\clancy\mods` (deduplicated by filename). Set `CLANCY_NO_MODS=1` to disable.
//!   Every `.dll` goes before every `.asi` (an `.asi` often imports a `.dll`), an `.asi` that fails
//!   with Windows error 126 or 127 is tried again after the others, a mod that another mod already
//!   loaded is not loaded again, and a failure is told only if the module is not in the process at
//!   the end. `CLANCY_MODS_LEGACY_ORDER=1` goes back to file name order, one try each.
//! - A `winmm.dll` proxy beside `clancy.exe`: `winmm.dll` is delay-loaded (`build.rs`), so it is
//!   loaded here, first, by its full path, instead of while Windows starts the process (the
//!   log and the run summary say which `winmm.dll` was loaded and from where).
//! - `CLANCY_HOST_NAME=<file name>` (`host_name`): the main module goes by that name while all of
//!   the above load, for mods that only start in a host program they know.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the DLSS INT8 package makes the generated frames this run ([`load_mfg`]): then no MFG
/// Unlocker is loaded, by any of the ways of this module.
static INT8_FRAMES: AtomicBool = AtomicBool::new(false);

/// Non-system `winmm.dll` proxy loaded beside `clancy.exe` by [`load_winmm`].
static WINMM_PROXY: OnceLock<PathBuf> = OnceLock::new();

#[cfg(windows)]
fn load_library(path: &Path) -> Result<(), u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::{LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};

    let abs = std::path::absolute(path).ok();
    let target = abs.as_deref().unwrap_or(path);
    let flags = if target.is_absolute() { LOAD_WITH_ALTERED_SEARCH_PATH } else { 0 };
    let wide: Vec<u16> = target.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: NUL-terminated UTF-16 path.
    let handle = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) };
    if handle.is_null() {
        Err(unsafe { GetLastError() })
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn load_library(_path: &Path) -> Result<(), u32> {
    Err(0)
}

/// Whether an external MFG Unlocker DLL was loaded.
#[allow(dead_code)]
pub fn mfg_loaded() -> bool {
    clancy_hle::mfg::external_loaded()
}

/// Whether MFG Unlocker is asked for: `CLANCY_MFG_UNLOCKER=1`/`true`/`on` (the
/// environment's, or the settings menu's start option),
/// `CLANCY_MFG_UNLOCKER_DLL`, or the unlocker itself in clancy's folder
/// ([`mfg_installed`]).
fn mfg_asked() -> bool {
    std::env::var_os("CLANCY_MFG_UNLOCKER_DLL").is_some_and(|v| !v.is_empty())
        || clancy_hle::mfg::enabled()
        || mfg_installed().is_some()
}

/// MFG Unlocker in clancy's own folder (`bin\mfg`, `mfg`, or as `winmm.dll`
/// beside `clancy.exe`), known by its version resource
/// (`fgtools::identify`), when nobody asked for it or against it. It is
/// then used as if `CLANCY_MFG_UNLOCKER=1` were set: a `winmm.dll` beside
/// `clancy.exe` is loaded in any case ([`load_winmm`]), and an unlocker
/// loaded without the Streamline backend refuses DLSS frame generation
/// (`0xBAD00001`) and holds the menu at 2x. `CLANCY_MFG_UNLOCKER=0` (or
/// `false`, `off`, `no`) keeps this out.
fn mfg_installed() -> Option<PathBuf> {
    let found = crate::fgtools::found().unlocker.clone();
    installed_unlocker(
        found,
        clancy_hle::mfg::explicitly_off(),
        clancy_hle::mfg::enabled() || std::env::var_os("CLANCY_MFG_UNLOCKER_DLL").is_some_and(|v| !v.is_empty()),
    )
}

/// [`mfg_installed`]'s rule: the unlocker `found` in clancy's folder, unless
/// the user said off (`off`), or asked for an unlocker themselves (`asked`:
/// the search of [`mfg_candidates`] is theirs then, as before).
fn installed_unlocker(found: Option<PathBuf>, off: bool, asked: bool) -> Option<PathBuf> {
    found.filter(|_| !off && !asked)
}

/// Where an external MFG Unlocker DLL (`winmm.dll` or `MFGUnlocker.dll`) is
/// looked for, in order: `CLANCY_MFG_UNLOCKER_DLL` alone when set, else the
/// `mfg` folders, falling back to a `winmm.dll` proxy beside `clancy.exe`.
fn mfg_candidates() -> Vec<PathBuf> {
    if let Some(explicit) = std::env::var_os("CLANCY_MFG_UNLOCKER_DLL")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        return vec![explicit];
    }
    let mut dirs = Vec::new();
    let mut bin_winmm = None;
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent() {
            dirs.push(bin_dir.join("mfg"));
            if let Some(root) = bin_dir.parent() {
                dirs.push(root.join("mfg"));
            }
            bin_winmm = Some(bin_dir.join("winmm.dll"));
        }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        dirs.push(local.join("clancy").join("mfg"));
        dirs.push(local.join("clancy").join("mfg-unlocker"));
        dirs.push(local.join("darner").join("mfg"));
        // That packaged layout uses `mfg-unlocker\` (not only `mfg\`).
        dirs.push(local.join("darner").join("mfg-unlocker"));
    }
    let mut candidates: Vec<PathBuf> = dirs
        .into_iter()
        .flat_map(|dir| [dir.join("winmm.dll"), dir.join("MFGUnlocker.dll")])
        .collect();
    if let Some(beside) = bin_winmm {
        candidates.push(beside);
    }
    candidates
}

/// What MFG Unlocker needs that is not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Missing {
    /// Streamline's files (`clancy_hle::slfg::find_runtime`).
    Streamline,
    /// The unlocker's own `winmm.dll`.
    Proxy,
    Both,
}

/// What is done about the frame generation backend at the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FgChoice {
    /// The Streamline backend is picked for the unlocker
    /// (`clancy_hle::slfg::prefer`); else the backend is as without it.
    streamline: bool,
    /// What the one warning is of, if there is one.
    warn: Option<Missing>,
}

/// The frame generation backend with MFG Unlocker. The unlocker lets DLSS
/// frame generation through only once Streamline has started; on clancy's own
/// NGX path it refuses every creation (`0xBAD00001`). So with the unlocker
/// asked for (`unlocker`), no backend named by the user (`backend_named`:
/// `CLANCY_FG_BACKEND` is set), Streamline's files found (`streamline`) and
/// the unlocker's `winmm.dll` found (`proxy`), Streamline is picked. A
/// backend the user named stands; without the unlocker nothing is done.
/// Whatever is missing is warned of once and the backend left as it was.
fn fg_choice(unlocker: bool, backend_named: bool, streamline: bool, proxy: bool) -> FgChoice {
    let leave = |warn| FgChoice { streamline: false, warn };
    if !unlocker {
        return leave(None);
    }
    if backend_named {
        // Streamline's own start says what it misses.
        return leave((!proxy).then_some(Missing::Proxy));
    }
    match (streamline, proxy) {
        (true, true) => FgChoice { streamline: true, warn: None },
        (false, true) => leave(Some(Missing::Streamline)),
        (true, false) => leave(Some(Missing::Proxy)),
        (false, false) => leave(Some(Missing::Both)),
    }
}

fn folders(paths: &[PathBuf]) -> String {
    let shown: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    if shown.is_empty() { "no folder".to_owned() } else { shown.join(", ") }
}

/// The one warning of [`fg_choice`]: each file missing, where it was looked
/// for and what follows, then what to do on a line of its own. `streamline` is what
/// `clancy_hle::slfg::find_runtime` missed, `proxy` every path tried for the
/// unlocker's `winmm.dll`.
fn fg_warning(missing: Missing, streamline: Option<&clancy_hle::slfg::MissingFile>, proxy: &[PathBuf]) -> String {
    let mut lines = Vec::new();
    if matches!(missing, Missing::Proxy | Missing::Both) {
        lines.push(format!(
            "MFG Unlocker: its winmm.dll was not found (looked for: {}), so it is not loaded",
            folders(proxy)
        ));
        lines.push("put it in the mfg folder beside clancy.exe, or set CLANCY_MFG_UNLOCKER_DLL to the file".to_owned());
    }
    if matches!(missing, Missing::Streamline | Missing::Both) {
        let nowhere: &[PathBuf] = &[];
        let (file, searched) = streamline.map_or(("sl.interposer.dll", nowhere), |m| (m.file, m.searched.as_slice()));
        lines.push(format!(
            "MFG Unlocker: Streamline's {file} was not found (looked in: {}), so frame generation stays on the ngx \
             backend, where the unlocker refuses DLSS frame generation",
            folders(searched)
        ));
        lines.push(
            "put sl.interposer.dll, sl.common.dll, sl.dlss_g.dll, sl.reflex.dll and sl.pcl.dll in the streamline \
             folder beside clancy.exe, or set CLANCY_STREAMLINE_DIR to their folder"
                .to_owned(),
        );
    }
    lines.join("\n  ")
}

fn should_use_builtin_unlocker(has_dll: bool, explicit_dll: bool, arch: clancy_hle::mfg::Arch) -> bool {
    !has_dll && !explicit_dll && arch != clancy_hle::mfg::Arch::AmpereTuring
}

/// Loads MFG Unlocker before D3D12 / Streamline initialization when
/// requested, and picks the frame generation backend it works with
/// ([`fg_choice`]).
pub fn load_mfg() {
    use clancy_hle::dlssint8::Settled;
    let asked = mfg_asked();
    let named = std::env::var_os("CLANCY_FG_BACKEND").is_some_and(|v| !v.to_string_lossy().trim().is_empty());
    let int8 = clancy_hle::dlssint8::settle(asked, named, || clancy_hle::slfg::find_runtime().is_ok());
    let int8_frames = matches!(int8, Settled::FrameGeneration { .. });
    INT8_FRAMES.store(int8_frames, Ordering::Release);
    match int8 {
        Settled::FrameGeneration { streamline: true } => {
            if clancy_hle::slfg::prefer() {
                tracing::info!(
                    "frame generation: Streamline backend picked for the DLSS INT8 package's frame generation \
                     (CLANCY_FG_BACKEND is not set)"
                );
            }
        }
        Settled::NeedsStreamline => tracing::warn!(
            "DLSS INT8: its frame generation goes through Streamline, whose files were not found (put \
             sl.interposer.dll, sl.common.dll, sl.dlss_g.dll, sl.reflex.dll and sl.pcl.dll in the streamline folder \
             beside clancy.exe, or set CLANCY_STREAMLINE_DIR); the package runs without frame generation"
        ),
        _ => {}
    }
    if !asked {
        return;
    }
    if int8_frames {
        tracing::info!(
            "MFG Unlocker: not loaded; the DLSS INT8 package makes the generated frames (both hook NGX and fault \
             together at the first DLSS call; CLANCY_DLSS_INT8_FG=0 keeps the unlocker instead)"
        );
        return;
    }
    let explicit_dll = std::env::var_os("CLANCY_MFG_UNLOCKER_DLL").is_some_and(|v| !v.is_empty());
    let installed = mfg_installed();
    if let Some(dll) = &installed {
        tracing::info!(
            path = %dll.display(),
            "MFG Unlocker found in clancy's folder: used as with CLANCY_MFG_UNLOCKER=1 (CLANCY_MFG_UNLOCKER=0 keeps it out)"
        );
    }
    // Found without being asked for: that file alone, not another install's.
    let searched = installed.map_or_else(mfg_candidates, |dll| vec![dll]);
    let dll = searched.iter().find(|p| p.is_file()).cloned();
    let beside_proxy = (!explicit_dll).then(|| WINMM_PROXY.get().cloned()).flatten();
    let arch = clancy_hle::mfg::arch();
    if should_use_builtin_unlocker(dll.is_some() || beside_proxy.is_some(), explicit_dll, arch) {
        tracing::info!(
            ?arch,
            "CLANCY_MFG_UNLOCKER=1: built-in native MFG unlocker active (no external mfg\\winmm.dll needed on RTX 40/50)"
        );
        return;
    }
    let backend_named = std::env::var_os("CLANCY_FG_BACKEND").is_some_and(|v| !v.to_string_lossy().trim().is_empty());
    let streamline = clancy_hle::slfg::find_runtime();
    let has_proxy = dll.is_some() || beside_proxy.is_some();
    let choice = fg_choice(true, backend_named, streamline.is_ok(), has_proxy);
    if let Some(missing) = choice.warn {
        tracing::warn!("{}", fg_warning(missing, streamline.as_ref().err(), &searched));
    }
    let already_loaded_beside = beside_proxy.as_ref().is_some_and(|proxy| {
        dll.as_ref().is_none_or(|d| {
            d.to_string_lossy()
                .eq_ignore_ascii_case(&proxy.to_string_lossy())
        })
    });
    if already_loaded_beside
        && let Some(proxy) = beside_proxy
    {
        clancy_hle::mfg::set_external_loaded(true);
        if choice.streamline
            && let Ok(dir) = &streamline
            && clancy_hle::slfg::prefer()
        {
            tracing::info!(
                streamline = %dir.display(),
                "frame generation: Streamline backend picked for MFG Unlocker (CLANCY_FG_BACKEND is not set)"
            );
        }
        tracing::info!(
            path = %proxy.display(),
            "MFG Unlocker active via winmm.dll proxy already loaded beside clancy.exe (Backspace opens its menu)"
        );
        eprintln!("MFG Unlocker active ({}). Backspace opens its menu.", proxy.display());
        warn_ampere_external_unlocker_dlss();
        return;
    }
    let Some(dll) = dll else { return };
    if streamline.is_err() && !backend_named {
        tracing::warn!(
            path = %dll.display(),
            "MFG Unlocker DLL not loaded because Streamline runtime is missing (avoids 0xBAD00001 on NGX)"
        );
        return;
    }
    match load_library(&dll) {
        Ok(()) => {
            clancy_hle::mfg::set_external_loaded(true);
            if choice.streamline
                && let Ok(dir) = &streamline
                && clancy_hle::slfg::prefer()
            {
                tracing::info!(
                    streamline = %dir.display(),
                    "frame generation: Streamline backend picked for MFG Unlocker (CLANCY_FG_BACKEND is not set)"
                );
            }
            tracing::info!(path = %dll.display(), "MFG Unlocker loaded (Backspace opens its menu)");
            eprintln!("MFG Unlocker loaded ({}). Backspace opens its menu.", dll.display());
            warn_ampere_external_unlocker_dlss();
        }
        Err(code) => {
            tracing::warn!(path = %dll.display(), error = code, "MFG Unlocker failed to load");
            eprintln!("MFG Unlocker did not load (Windows error {code}): running without it.");
        }
    }
}

/// OptiScaler beside `clancy.exe`, and an unlocker on a card it does not start
/// on by itself: what `fgtools::plan` says is logged, the Streamline backend
/// picked where OptiScaler answers for DLSS-G, and the menu's frame
/// generation status given OptiScaler's sentence. Call after [`load_mfg`]
/// and before the host device is made. Without OptiScaler and without an
/// external unlocker nothing is done.
fn note_fg_tools() {
    let found = crate::fgtools::found();
    let unlocker = clancy_hle::mfg::external_loaded();
    if found.optiscaler.is_none() && !unlocker {
        return;
    }
    if let Some((dll, ini)) = &found.optiscaler {
        tracing::info!(path = %dll.display(), ini = ini.is_some(), "OptiScaler found beside clancy.exe (not part of clancy; docs/frame-generation.md)");
    }
    let backend = std::env::var("CLANCY_FG_BACKEND").ok().filter(|v| !v.trim().is_empty());
    let streamline = clancy_hle::slfg::find_runtime();
    let plan = crate::fgtools::plan(
        found.optiscaler.as_ref().map(|(_, ini)| ini.as_ref()),
        crate::fgtools::Run {
            unlocker,
            arch: clancy_hle::mfg::arch(),
            backend: backend.as_deref(),
            streamline: streamline.as_ref().map(|_| ()),
        },
    );
    for (level, line) in &plan.lines {
        match level {
            crate::fgtools::Level::Info => tracing::info!("{line}"),
            crate::fgtools::Level::Warn => tracing::warn!("{line}"),
        }
    }
    if plan.streamline {
        clancy_hle::slfg::prefer();
    }
    if let Some(note) = plan.note {
        clancy_hle::mfg::set_optiscaler(note);
    }
    let other_generates = unlocker
        || found
            .optiscaler
            .as_ref()
            .and_then(|(_, ini)| ini.as_ref())
            .is_some_and(|ini| ini.route() != crate::fgtools::Route::Off);
    if other_generates {
        watch_rtss();
    }
}

/// RivaTuner's overlay hooks (`RTSSHooks64.dll`, injected by RivaTuner Statistics Server, which
/// MSI Afterburner starts) in a process where another tool's frame generation presents: a player's
/// run (RTX 4060, OptiScaler with XeSS frame generation, MFG Unlocker) faulted inside them at
/// every present of the generated frames' swap chain, the present failed and each fault left a
/// dump: the shader preparation and the game stopped there. They are injected some time after
/// the start, so they are looked for every few seconds for the first two minutes; said once.
fn watch_rtss() {
    #[cfg(windows)]
    let _ = std::thread::Builder::new().name("clancy-rtss-watch".into()).spawn(|| {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let names = [wide("RTSSHooks64.dll"), wide("RTSSHooks.dll")];
        for _ in 0..40 {
            // SAFETY: a lookup of a loaded module by a null-terminated name; nothing is loaded.
            if names.iter().any(|n| !unsafe { GetModuleHandleW(n.as_ptr()) }.is_null()) {
                tracing::warn!(
                    "RivaTuner's overlay (RTSSHooks64.dll, RivaTuner Statistics Server / MSI Afterburner) is in the game \
                     together with another tool's frame generation (OptiScaler or MFG Unlocker): it has been seen to make \
                     every present of the generated frames fail and the game stop. Close RivaTuner, or set clancy.exe's \
                     Application detection level to None in it"
                );
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
    });
}

/// External MFG Unlocker detours NGX; on Ampere/Turing that often breaks clancy's
/// direct DLSS SuperSampling init (`0xBAD00004`) while Streamline FG still works
/// (#818, #1080). Ada/Blackwell use the built-in unlocker path above and skip this.
fn warn_ampere_external_unlocker_dlss() {
    if !matches!(clancy_hle::mfg::arch(), clancy_hle::mfg::Arch::AmpereTuring) {
        return;
    }
    tracing::warn!(
        "MFG Unlocker (external): on RTX 20/30 the unlocker's NGX detours often make clancy's DLSS \
         upscaler fail with 0xBAD00004; Streamline frame generation still works. For DLSS \
         SuperSampling without that error, unset CLANCY_MFG_UNLOCKER or remove the unlocker DLL \
         (see #818 / #1080)."
    );
}

/// Whether `load_mods` takes the file at `path`: a `.dll` or an `.asi`, by
/// its last extension. A mod the launcher turned off is renamed to
/// `<name>.off` (`x.asi.off`) and so is not taken.
fn is_mod_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("asi"))
}

/// Whether `CLANCY_NO_MODS` keeps every mod out (`1`).
pub(crate) fn no_mods() -> bool {
    std::env::var("CLANCY_NO_MODS").is_ok_and(|v| v.trim() == "1")
}

/// The mods folders, in the order they are read: `<clancy-root>\mods`, `<exe-dir>\mods`, and
/// `%LOCALAPPDATA%\clancy\mods`. A file name found in an earlier one wins.
pub(crate) fn mod_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent() {
            if let Some(root) = bin_dir.parent() {
                dirs.push(root.join("mods"));
            }
            dirs.push(bin_dir.join("mods"));
        }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        dirs.push(local.join("clancy").join("mods"));
    }
    dirs
}

/// Subfolder inside each mod directory holding one isolated folder per mod (`mods\packages\<id>\`).
const PACKAGES_DIR: &str = "packages";

/// Returns `.dll`/`.asi` files directly in `dir`, followed by `.dll`/`.asi` files one level
/// deep inside `dir\packages\<pkg>\` (never recursing further into `vise\` or helper subfolders).
fn scan_mod_dir(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut top: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_mod_file(p))
        .collect();
    top.sort();
    out.append(&mut top);
    let pkgs_root = dir.join(PACKAGES_DIR);
    if let Ok(pkgs) = std::fs::read_dir(&pkgs_root) {
        let mut pkg_dirs: Vec<PathBuf> = pkgs
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        pkg_dirs.sort();
        for pkg in pkg_dirs {
            if let Ok(files) = std::fs::read_dir(&pkg) {
                let mut found: Vec<PathBuf> = files
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file() && is_mod_file(p))
                    .collect();
                found.sort();
                out.append(&mut found);
            }
        }
    }
    out
}

/// Loads `.dll` and `.asi` mods from each folder of [`mod_dirs`] and from one level deep under
/// `packages\<id>\`. Other subfolders (such as `mods\vise`) are not read here.
pub fn load_mods() {
    if no_mods() {
        return;
    }
    let dirs = mod_dirs();

    let mut seen_names: HashSet<String> = HashSet::new();
    let mut dlls: Vec<PathBuf> = Vec::new();

    for dir in dirs {
        for path in scan_mod_dir(&dir) {
            if let Some(file_name) = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase())
                && seen_names.insert(file_name) {
                    dlls.push(path);
                }
        }
    }

    let int8_frames = INT8_FRAMES.load(Ordering::Acquire);
    dlls.retain(|dll| {
        let file = dll.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let skip = int8_frames
            && unlocker_mod(&file, || crate::fgtools::identify(dll) == Some(crate::fgtools::Tool::MfgUnlocker));
        if skip {
            tracing::info!(
                path = %dll.display(),
                "mod not loaded: it is MFG Unlocker, and the DLSS INT8 package makes the generated frames"
            );
        }
        !skip
    });

    let legacy = std::env::var("CLANCY_MODS_LEGACY_ORDER").is_ok_and(|v| switch_on(&v));
    load_in_order(dlls, &mut Process, legacy, note_mod);
}

/// A switch word that means on: `1`, `true`, `on` or `yes`, in any case.
pub(crate) fn switch_on(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes")
}

/// What became of one mod file in [`load_in_order`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    /// `LoadLibraryW` took it.
    Loaded,
    /// It was in the process already, so it was not loaded again: by the mod `by`
    /// (a file name) when it came in while that one loaded, else by someone not known.
    Already { by: Option<String> },
    /// An `.asi` that failed because a module it needs is not there (yet): tried again after
    /// the other mods, so nothing is said to the player. The Windows error is `.0`.
    Deferred(u32),
    /// Not in the process at the end, with the Windows error of its last try.
    Failed(u32),
}

/// What [`load_in_order`] needs of the process, so that its order and its rules can be tested
/// without loading a library.
trait ModProcess {
    /// Whether the module of the mod file `path` is in the process ([`in_process_by`]).
    fn loaded(&mut self, path: &Path) -> bool;
    /// `LoadLibraryW` of `path`; the Windows error when it fails.
    fn load(&mut self, path: &Path) -> Result<(), u32>;
}

/// This process.
struct Process;

impl ModProcess for Process {
    fn loaded(&mut self, path: &Path) -> bool {
        module_in_process(path)
    }

    fn load(&mut self, path: &Path) -> Result<(), u32> {
        load_library(path)
    }
}

/// Whether `path` is an `.asi`, by its last extension.
fn is_asi(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("asi"))
}

/// `files` with every `.dll` before every `.asi`, each group in the order it came in. An `.asi`
/// is a plugin of some other module more often than not (it imports it, or the module loads it),
/// and file name order alone puts `a.asi` before the `z.dll` it imports.
fn load_order(files: Vec<PathBuf>) -> Vec<PathBuf> {
    let (asi, mut dll): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|p| is_asi(p));
    dll.extend(asi);
    dll
}

/// The Windows errors `ERROR_MOD_NOT_FOUND` (126) and `ERROR_PROC_NOT_FOUND` (127): a module the
/// file imports, or something it imports from it, is not in the process (yet).
fn retry_code(code: u32) -> bool {
    matches!(code, 126 | 127)
}

/// Whether a mod file is in the process: its own full path is a loaded module (`path_found`), or
/// a module of the same file name is, from `name_found` (the path of the module the name gave).
/// A module of that name in Windows' own folder (`system`) is not the mod: a mod called
/// `version.dll` is not in the process because Windows' `version.dll` is.
#[cfg_attr(not(windows), allow(dead_code))]
fn in_process_by(path_found: bool, name_found: Option<&str>, system: &str) -> bool {
    path_found || name_found.is_some_and(|found| !is_system_path(found, system))
}

#[cfg(windows)]
fn module_in_process(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    // SAFETY: a lookup of a loaded module by a NUL-terminated path; nothing is loaded.
    if !unsafe { GetModuleHandleW(wide(path.as_os_str()).as_ptr()) }.is_null() {
        return in_process_by(true, None, "");
    }
    let Some(name) = path.file_name() else { return false };
    // SAFETY: the same, by the file name alone.
    let module = unsafe { GetModuleHandleW(wide(name).as_ptr()) };
    if module.is_null() {
        return false;
    }
    let mut found = [0u16; 520];
    let found = module_file_name_string(module, &mut found);
    let mut system = [0u16; 260];
    // SAFETY: our own buffer and its length.
    let n = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) };
    let system = String::from_utf16_lossy(&system[..(n as usize).min(system.len())]);
    in_process_by(false, Some(&found), &system)
}

#[cfg(not(windows))]
fn module_in_process(_path: &Path) -> bool {
    false
}

/// Loads the mod files `files` (in the order they were found) into `process`, and tells `note`
/// what became of each one.
///
/// - Every `.dll` goes first, then every `.asi` ([`load_order`]).
/// - A file already in the process is not loaded again and is no error ([`Event::Already`]); that
///   is the case of an `.asi` that another mod loaded by itself. Which mod brought it in is
///   known when it came in while that mod loaded.
/// - An `.asi` that fails with 126 or 127 is tried a second time after all the others
///   ([`Event::Deferred`]).
/// - A failure is told ([`Event::Failed`]) only at the end, and only if the file is not in the
///   process then.
///
/// With `legacy` (`CLANCY_MODS_LEGACY_ORDER`) none of this: file name order, one try each, a
/// failure told at once.
fn load_in_order(files: Vec<PathBuf>, process: &mut impl ModProcess, legacy: bool, mut note: impl FnMut(&Path, Event)) {
    if legacy {
        for file in &files {
            note(file, process.load(file).map_or_else(Event::Failed, |()| Event::Loaded));
        }
        return;
    }
    let order = load_order(files);
    // Which files are known to be in the process, and which mod each came in with.
    let mut known: Vec<bool> = order.iter().map(|f| process.loaded(f)).collect();
    let mut by: Vec<Option<String>> = vec![None; order.len()];
    let mut deferred = Vec::new();
    let mut failed: Vec<(usize, u32)> = Vec::new();
    for (i, path) in order.iter().enumerate() {
        if process.loaded(path) {
            known[i] = true;
            note(path, Event::Already { by: by[i].take() });
            continue;
        }
        match process.load(path) {
            Ok(()) => {
                note(path, Event::Loaded);
                came_in_with(&order, i, process, &mut known, &mut by);
            }
            Err(code) if is_asi(path) && retry_code(code) => {
                note(path, Event::Deferred(code));
                deferred.push(i);
            }
            Err(code) => failed.push((i, code)),
        }
    }
    for i in deferred {
        let path = &order[i];
        if process.loaded(path) {
            known[i] = true;
            note(path, Event::Already { by: by[i].take() });
            continue;
        }
        match process.load(path) {
            Ok(()) => {
                note(path, Event::Loaded);
                came_in_with(&order, i, process, &mut known, &mut by);
            }
            Err(code) => failed.push((i, code)),
        }
    }
    failed.sort_by_key(|&(i, _)| i);
    for (i, code) in failed {
        let path = &order[i];
        if process.loaded(path) {
            note(path, Event::Already { by: by[i].take() });
        } else {
            note(path, Event::Failed(code));
        }
    }
}

/// Marks `order[loaded]`, which was just loaded, as in the process, and every other file that is
/// in the process now and was not before as brought in by it (`by`, a file name).
fn came_in_with(order: &[PathBuf], loaded: usize, process: &mut impl ModProcess, known: &mut [bool], by: &mut [Option<String>]) {
    known[loaded] = true;
    let name = order[loaded].file_name().map(|n| n.to_string_lossy().into_owned());
    for (j, path) in order.iter().enumerate() {
        if !known[j] && process.loaded(path) {
            known[j] = true;
            by[j].clone_from(&name);
        }
    }
}

/// What [`Event::Already`] says: `already loaded by x.dll`, or just `already loaded`.
fn already_text(by: Option<&str>) -> String {
    by.map_or_else(|| "already loaded".to_owned(), |by| format!("already loaded by {by}"))
}

/// The log's line and the player's line for one [`Event`] of `load_mods`. The lines of a mod that
/// failed are the ones the launcher's Mods page reads (`apps/clancy-launcher/src/mods.rs`).
fn note_mod(path: &Path, event: Event) {
    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match event {
        Event::Loaded => {
            tracing::info!(mod_name = %name, path = %path.display(), "mod loaded");
            eprintln!("Mod {name} loaded ({}).", path.display());
        }
        Event::Already { by } => {
            let said = already_text(by.as_deref());
            tracing::info!(mod_name = %name, path = %path.display(), "mod {said}");
            eprintln!("Mod {name} {said} ({}).", path.display());
        }
        Event::Deferred(code) => tracing::info!(
            mod_name = %name,
            path = %path.display(),
            error = code,
            "mod needs a module that is not loaded yet: tried again after the other mods"
        ),
        Event::Failed(code) => {
            tracing::warn!(mod_name = %name, path = %path.display(), error = code, "mod failed to load");
            eprintln!("Mod {name} did not load (Windows error {code}): running without it.");
        }
    }
}

/// Loads MFG Unlocker, `winmm.dll` (a proxy beside `clancy.exe`, else Windows'
/// own), and `mods\`, in that order. `host` (from `host_name::apply`,
/// called before anything else that can load a mod) is dropped, and the main
/// module's real name back, when they are loaded.
pub fn load_all(host: crate::host_name::Guard) {
    load_mfg();
    note_fg_tools();
    load_winmm(host.shown_as());
    load_mods();
    drop(host);
}

/// Whether `path` lives under the system directory `system`. An empty
/// `system` (e.g. `GetSystemDirectoryW` failed) is unknown, so nothing
/// is classified as a system path.
fn is_system_path(path: &str, system: &str) -> bool {
    !system.is_empty() && path.to_ascii_lowercase().starts_with(&system.to_ascii_lowercase())
}

/// Loads (or finds) `winmm.dll` and says which one it is: the proxy beside
/// `clancy.exe`, loaded by its full path, or Windows' own. Skips loading if
/// an external MFG Unlocker already loaded.
#[cfg(windows)]
fn load_winmm(host_name: Option<&str>) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW, LoadLibraryW,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    if clancy_hle::mfg::external_loaded() {
        let name: Vec<u16> = "winmm.dll\0".encode_utf16().collect();
        // SAFETY: NUL-terminated name.
        let module = unsafe { GetModuleHandleW(name.as_ptr()) };
        if !module.is_null() {
            let mut path = [0u16; 520];
            let path = module_file_name_string(module, &mut path);
            let host = host_name.map_or("real name".to_owned(), |n| format!("shown as {n}"));
            tracing::info!(path = %path, host = %host, "winmm.dll already loaded by MFG Unlocker");
            println!("mods           winmm.dll: {path} (MFG Unlocker, already loaded); program {host} while it loaded");
        } else {
            tracing::debug!("mods: skipping load_winmm (external MFG Unlocker already active)");
        }
        return;
    }

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }
    let found_beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("winmm.dll")))
        .filter(|p| p.is_file());
    let int8_frames = INT8_FRAMES.load(Ordering::Acquire);
    let unlocker = if int8_frames { crate::fgtools::found().unlocker.clone() } else { None };
    let beside = winmm_beside(found_beside.clone(), unlocker.as_deref(), int8_frames);
    if let Some(skipped) = found_beside.as_ref().filter(|_| beside.is_none()) {
        tracing::info!(
            path = %skipped.display(),
            "winmm.dll beside clancy.exe is MFG Unlocker and the DLSS INT8 package makes the generated frames: \
             Windows' own winmm.dll is loaded instead"
        );
    }
    let name = wide("winmm.dll".as_ref());
    // SAFETY: NUL-terminated name.
    let mut module = unsafe { GetModuleHandleW(name.as_ptr()) };
    let already = !module.is_null();
    if module.is_null() {
        module = match &beside {
            // SAFETY: a NUL-terminated full path.
            Some(path) => unsafe { LoadLibraryW(wide(path.as_os_str()).as_ptr()) },
            // Windows' own, from System32 only: never a winmm.dll of the program's folder.
            // SAFETY: a NUL-terminated name.
            None => unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) },
        };
    }
    if module.is_null() {
        tracing::warn!("winmm.dll did not load");
        eprintln!("mods: winmm.dll did not load.");
        return;
    }
    let mut path = [0u16; 520];
    let path = module_file_name_string(module, &mut path);
    let mut system = [0u16; 260];
    // SAFETY: our own buffer and its length.
    let n = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) };
    let system = String::from_utf16_lossy(&system[..n as usize]);
    let is_system = is_system_path(&path, &system);
    if !is_system {
        let _ = WINMM_PROXY.set(PathBuf::from(&path));
    }
    let kind = if is_system { "Windows' own" } else { "proxy beside clancy" };
    let when = if already { "already loaded at startup" } else { "loaded now" };
    let host = host_name.map_or("real name".to_owned(), |n| format!("shown as {n}"));
    tracing::info!(path = %path, kind, when, host = %host, "winmm.dll");
    println!("mods           winmm.dll: {path} ({kind}, {when}); program {host} while it loaded");
    if !is_system && !mfg_asked() {
        tracing::info!(
            "if this winmm.dll is MFG Unlocker, enable F10 -> Start -> MFG Unlocker (or CLANCY_MFG_UNLOCKER=1) and place Streamline DLLs in bin\\streamline\\"
        );
    }
    if is_system && beside.is_some() {
        tracing::warn!("a winmm.dll beside clancy.exe exists, but Windows' own is the one loaded");
        println!("mods           winmm.dll beside clancy.exe NOT in use: Windows' own was loaded first");
    }
}

#[cfg(not(windows))]
fn load_winmm(_host_name: Option<&str>) {}

/// The longest path Windows supports, in UTF-16 units: the cap for buffer growth.
const MAX_PATH_UNITS: usize = 32_768;

/// The full path of `module` as a `String`, starting with a buffer of `buf.len()` units.
/// `GetModuleFileNameW` truncates a path that does not fit and returns the buffer size (with
/// `ERROR_INSUFFICIENT_BUFFER`), so the result would silently be a cut-off path. On that, the
/// buffer is grown until the whole path fits.
#[cfg(windows)]
fn module_file_name_string(module: windows_sys::Win32::Foundation::HMODULE, buf: &mut [u16]) -> String {
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;

    module_path_growing(buf, |b| {
        // SAFETY: our own buffer and its length.
        unsafe { GetModuleFileNameW(module, b.as_mut_ptr(), b.len() as u32) as usize }
    })
}

/// The retry loop behind `module_file_name_string`, with the Win32 call injected as `get`.
/// `get` fills the slice it is given and returns the units written: less than the slice length
/// on success, exactly the slice length when the path was truncated, 0 on failure.
///
/// A truncated first result is returned only if growing fails (`get` returns 0) or the path is
/// longer than `MAX_PATH_UNITS`.
#[cfg_attr(not(windows), allow(dead_code))]
fn module_path_growing(buf: &mut [u16], mut get: impl FnMut(&mut [u16]) -> usize) -> String {
    let n = get(buf);
    if n < buf.len() {
        return String::from_utf16_lossy(&buf[..n]);
    }
    // n == buf.len(): the path was cut off at the buffer size, and Windows put a NUL in the
    // buffer's last unit, which the fallback text must not keep.
    let truncated = String::from_utf16_lossy(buf).trim_end_matches('\0').to_owned();
    let mut cap = buf.len();
    while cap < MAX_PATH_UNITS {
        cap = (cap.max(1) * 2).min(MAX_PATH_UNITS);
        let mut big = vec![0u16; cap];
        let n = get(&mut big);
        if n == 0 {
            break;
        }
        if n < cap {
            return String::from_utf16_lossy(&big[..n]);
        }
    }
    truncated
}

/// The `winmm.dll` beside `clancy.exe` that [`load_winmm`] loads (`beside`, if there is one),
/// unless it is MFG Unlocker (`unlocker`, the one `fgtools` identified) while the DLSS INT8
/// package makes the generated frames (`int8_frames`): then `None`, Windows' own.
fn winmm_beside(beside: Option<PathBuf>, unlocker: Option<&Path>, int8_frames: bool) -> Option<PathBuf> {
    beside.filter(|b| {
        !(int8_frames && unlocker.is_some_and(|u| u.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())))
    })
}

/// Whether the mod `file_name` is MFG Unlocker: by its name, else by its version resource
/// (`identified`, read only when the name does not say).
fn unlocker_mod(file_name: &str, identified: impl FnOnce() -> bool) -> bool {
    file_name.eq_ignore_ascii_case("MFGUnlocker.dll") || identified()
}

#[cfg(test)]
mod int8_tests {
    use super::*;

    #[test]
    fn the_unlocker_beside_clancy_gives_way_to_the_int8_frames() {
        let beside = PathBuf::from(r"C:\c\bin\winmm.dll");
        let unlocker = PathBuf::from(r"c:\C\BIN\WINMM.DLL");
        assert_eq!(winmm_beside(Some(beside.clone()), Some(&unlocker), true), None);
        // Without the package's frames (CLANCY_DLSS_INT8_FG=0 too) the proxy is loaded as before.
        assert_eq!(winmm_beside(Some(beside.clone()), Some(&unlocker), false), Some(beside.clone()));
        // A winmm.dll that is not the unlocker (OptiScaler's, say) stays.
        let elsewhere = PathBuf::from(r"C:\c\mfg\MFGUnlocker.dll");
        assert_eq!(winmm_beside(Some(beside.clone()), Some(&elsewhere), true), Some(beside.clone()));
        assert_eq!(winmm_beside(Some(beside.clone()), None, true), Some(beside));
        assert_eq!(winmm_beside(None, Some(&unlocker), true), None);
    }

    #[test]
    fn an_unlocker_in_mods_is_known_by_name_or_resource() {
        assert!(unlocker_mod("mfgunlocker.DLL", || panic!("read")));
        assert!(unlocker_mod("winmm.dll", || true));
        assert!(!unlocker_mod("reshade.dll", || false));
    }
}

#[cfg(test)]
mod fg_choice_tests {
    use super::*;

    const LEFT: FgChoice = FgChoice { streamline: false, warn: None };

    #[test]
    fn without_the_unlocker_nothing_is_picked_or_warned_of() {
        for backend_named in [false, true] {
            for streamline in [false, true] {
                for proxy in [false, true] {
                    assert_eq!(
                        fg_choice(false, backend_named, streamline, proxy),
                        LEFT,
                        "backend named {backend_named}, Streamline {streamline}, proxy {proxy}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_backend_the_user_named_is_never_replaced() {
        for streamline in [false, true] {
            assert_eq!(fg_choice(true, true, streamline, true), LEFT, "Streamline {streamline}");
            assert_eq!(
                fg_choice(true, true, streamline, false),
                FgChoice { streamline: false, warn: Some(Missing::Proxy) },
                "Streamline {streamline}"
            );
        }
    }

    #[test]
    fn streamline_is_picked_with_the_unlocker_when_both_are_found() {
        assert_eq!(fg_choice(true, false, true, true), FgChoice { streamline: true, warn: None });
    }

    #[test]
    fn what_is_missing_is_warned_of_and_the_backend_left() {
        assert_eq!(fg_choice(true, false, false, true), FgChoice { streamline: false, warn: Some(Missing::Streamline) });
        assert_eq!(fg_choice(true, false, true, false), FgChoice { streamline: false, warn: Some(Missing::Proxy) });
        assert_eq!(fg_choice(true, false, false, false), FgChoice { streamline: false, warn: Some(Missing::Both) });
    }

    #[test]
    fn streamline_is_picked_in_one_combination_of_sixteen() {
        let mut picked = 0;
        for bits in 0..16u32 {
            let on = |bit: u32| bits & (1 << bit) != 0;
            let choice = fg_choice(on(0), on(1), on(2), on(3));
            // Never both a pick and a warning.
            assert!(!(choice.streamline && choice.warn.is_some()), "{bits:04b}");
            picked += u32::from(choice.streamline);
        }
        assert_eq!(picked, 1);
    }

    fn missed(file: &'static str, searched: &[&str]) -> clancy_hle::slfg::MissingFile {
        clancy_hle::slfg::MissingFile { file, searched: searched.iter().map(PathBuf::from).collect() }
    }

    #[test]
    fn the_warning_names_the_missing_streamline_file_and_its_folders() {
        let streamline = missed("sl.interposer.dll", &[r"C:\clancy\bin\streamline", r"C:\clancy\bin\dlss"]);
        let text = fg_warning(Missing::Streamline, Some(&streamline), &[]);
        assert!(text.contains("Streamline's sl.interposer.dll was not found"), "{text}");
        assert!(text.contains(r"C:\clancy\bin\streamline, C:\clancy\bin\dlss"), "{text}");
        assert!(text.contains("CLANCY_STREAMLINE_DIR"), "{text}");
        assert!(!text.contains("winmm.dll"), "{text}");
        assert_eq!(text.lines().count(), 2, "{text}");
    }

    #[test]
    fn the_warning_names_a_missing_plugin_in_the_folder_found() {
        let streamline = missed("sl.dlss_g.dll", &[r"D:\sl"]);
        let text = fg_warning(Missing::Streamline, Some(&streamline), &[]);
        assert!(text.contains(r"Streamline's sl.dlss_g.dll was not found (looked in: D:\sl)"), "{text}");
    }

    #[test]
    fn the_warning_names_the_missing_proxy_and_where_it_was_looked_for() {
        let proxy = [PathBuf::from(r"C:\clancy\bin\mfg\winmm.dll"), PathBuf::from(r"C:\clancy\mfg\winmm.dll")];
        let text = fg_warning(Missing::Proxy, None, &proxy);
        assert!(text.contains(r"looked for: C:\clancy\bin\mfg\winmm.dll, C:\clancy\mfg\winmm.dll"), "{text}");
        assert!(text.contains("CLANCY_MFG_UNLOCKER_DLL"), "{text}");
        assert!(!text.contains("Streamline"), "{text}");
        assert_eq!(text.lines().count(), 2, "{text}");
    }

    #[test]
    fn the_warning_of_both_says_each_and_what_to_do_on_indented_lines() {
        let streamline = missed("sl.interposer.dll", &[r"C:\clancy\bin\streamline"]);
        let proxy = [PathBuf::from(r"C:\clancy\bin\mfg\winmm.dll")];
        let text = fg_warning(Missing::Both, Some(&streamline), &proxy);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(lines[0].contains("winmm.dll") && lines[2].contains("Streamline's sl.interposer.dll"), "{text}");
        assert!(!lines[0].starts_with(' ') && lines[1..].iter().all(|l| l.starts_with("  ")), "{text}");
    }

    /// The pack's `winmm.dll` dropped into `bin` with the menu's MFG
    /// Unlocker option off: loaded by `load_winmm` all the same, and then
    /// frame generation stood at 2x on the NGX path.
    #[test]
    fn an_unlocker_in_clancys_folder_is_used_unless_said_off_or_asked_for_otherwise() {
        let dll = || Some(PathBuf::from("winmm.dll"));
        assert_eq!(installed_unlocker(dll(), false, false), dll());
        assert_eq!(installed_unlocker(dll(), true, false), None, "CLANCY_MFG_UNLOCKER=0");
        assert_eq!(installed_unlocker(dll(), false, true), None, "asked for: the usual search");
        assert_eq!(installed_unlocker(None, false, false), None, "a stock folder");
    }

    #[test]
    fn builtin_short_circuit_respects_explicit_dll_and_ampere_turing() {
        use clancy_hle::mfg::Arch;
        assert!(should_use_builtin_unlocker(false, false, Arch::Ada));
        assert!(should_use_builtin_unlocker(false, false, Arch::Blackwell));
        assert!(!should_use_builtin_unlocker(false, false, Arch::AmpereTuring));
        assert!(!should_use_builtin_unlocker(false, true, Arch::Ada));
        assert!(!should_use_builtin_unlocker(false, true, Arch::Blackwell));
        assert!(!should_use_builtin_unlocker(true, false, Arch::Ada));
    }

    #[test]
    fn only_dll_and_asi_files_are_mods_and_a_mod_turned_off_is_not() {
        for name in ["a.dll", "b.asi", "C.DLL", "d.Asi", "e.x.asi"] {
            assert!(is_mod_file(Path::new(name)), "{name}");
        }
        for name in ["a.dll.off", "b.asi.off", "c.ASI.OFF", "d.ini", "dll", "e.asi.bak", "f"] {
            assert!(!is_mod_file(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn is_system_path_classifies_the_system_dir_and_rejects_other_paths() {
        assert!(is_system_path(
            r"c:\windows\system32\winmm.dll",
            r"c:\windows\system32"
        ));
        assert!(!is_system_path(
            r"c:\games\clancy\bin\winmm.dll",
            r"c:\windows\system32"
        ));
    }

    #[test]
    fn an_empty_system_directory_classifies_nothing_as_a_system_path() {
        assert!(!is_system_path(r"c:\games\clancy\bin\winmm.dll", ""));
    }

    #[test]
    fn mfg_candidates_falls_back_to_winmm_beside_exe() {
        if std::env::var_os("CLANCY_MFG_UNLOCKER_DLL").is_some_and(|v| !v.is_empty()) {
            return;
        }
        let cands = mfg_candidates();
        if let Ok(exe) = std::env::current_exe()
            && let Some(bin_dir) = exe.parent()
        {
            assert_eq!(cands.last(), Some(&bin_dir.join("winmm.dll")));
        }
    }
}

#[cfg(test)]
mod load_order_tests {
    use super::*;
    use std::collections::HashMap;

    const DIR: &str = r"C:\g\mods";

    fn at(name: &str) -> PathBuf {
        PathBuf::from(DIR).join(name)
    }

    fn files(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|n| at(n)).collect()
    }

    fn name_of(path: &Path) -> String {
        path.file_name().unwrap().to_string_lossy().to_ascii_lowercase()
    }

    /// A process of modules named by file: a mod loads when every module it `needs` is in the
    /// process (else Windows error 126, or 127 for those in `proc_missing`), and brings in the
    /// modules it `loads` itself. `fail` files fail with their code whatever is there.
    #[derive(Default)]
    struct Fake {
        modules: Vec<PathBuf>,
        needs: HashMap<String, Vec<String>>,
        loads: HashMap<String, Vec<PathBuf>>,
        proc_missing: Vec<String>,
        fail: HashMap<String, u32>,
        tried: Vec<String>,
    }

    impl Fake {
        fn needing(mut self, file: &str, needs: &[&str]) -> Self {
            self.needs.insert(file.to_owned(), needs.iter().map(|n| (*n).to_owned()).collect());
            self
        }

        fn bringing(mut self, file: &str, modules: Vec<PathBuf>) -> Self {
            self.loads.insert(file.to_owned(), modules);
            self
        }

        fn with(mut self, module: PathBuf) -> Self {
            self.modules.push(module);
            self
        }

        fn failing(mut self, file: &str, code: u32) -> Self {
            self.fail.insert(file.to_owned(), code);
            self
        }

        fn has(&self, file: &str) -> bool {
            self.modules.iter().any(|m| name_of(m) == file)
        }
    }

    impl ModProcess for Fake {
        fn loaded(&mut self, path: &Path) -> bool {
            let name = name_of(path);
            self.modules.iter().any(|m| name_of(m) == name)
        }

        fn load(&mut self, path: &Path) -> Result<(), u32> {
            let name = name_of(path);
            self.tried.push(name.clone());
            if let Some(&code) = self.fail.get(&name) {
                return Err(code);
            }
            let missing = self.needs.get(&name).is_some_and(|n| n.iter().any(|m| !self.has(m)));
            if missing {
                return Err(if self.proc_missing.contains(&name) { 127 } else { 126 });
            }
            self.modules.push(path.to_path_buf());
            for brought in self.loads.get(&name).cloned().unwrap_or_default() {
                self.modules.push(brought);
            }
            Ok(())
        }
    }

    fn run(fake: &mut Fake, names: &[&str], legacy: bool) -> Vec<(String, Event)> {
        let mut events = Vec::new();
        load_in_order(files(names), fake, legacy, |path, event| events.push((name_of(path), event)));
        events
    }

    fn ev(name: &str, event: Event) -> (String, Event) {
        (name.to_owned(), event)
    }

    fn already(by: Option<&str>) -> Event {
        Event::Already { by: by.map(str::to_owned) }
    }

    #[test]
    fn every_dll_goes_before_every_asi_each_group_in_the_order_it_came() {
        let order = load_order(files(&["a.asi", "b.dll", "c.ASI", "d.DLL", "e.dll"]));
        assert_eq!(order, files(&["b.dll", "d.DLL", "e.dll", "a.asi", "c.ASI"]));
        assert_eq!(load_order(Vec::new()), Vec::<PathBuf>::new());
        // The folders keep their order inside a group: the first folder's dlls come first.
        let two = vec![
            PathBuf::from(r"C:\r\mods\x.asi"),
            PathBuf::from(r"C:\r\mods\y.dll"),
            PathBuf::from(r"D:\b\mods\a.dll"),
        ];
        assert_eq!(
            load_order(two),
            vec![
                PathBuf::from(r"C:\r\mods\y.dll"),
                PathBuf::from(r"D:\b\mods\a.dll"),
                PathBuf::from(r"C:\r\mods\x.asi"),
            ]
        );
    }

    /// An `.asi` that sorts first and imports a `.dll` that sorts last: it failed with 126 and the
    /// player read that it did not load, though the dll loaded the next moment.
    #[test]
    fn an_asi_that_imports_a_later_dll_loads_without_a_failure() {
        let mut fake = Fake::default().needing("alpha.asi", &["zeta.dll"]);
        let events = run(&mut fake, &["alpha.asi", "zeta.dll"], false);
        assert_eq!(events, [ev("zeta.dll", Event::Loaded), ev("alpha.asi", Event::Loaded)]);
        assert_eq!(fake.tried, ["zeta.dll", "alpha.asi"], "one try each");
    }

    #[test]
    fn the_old_order_failed_that_same_asi() {
        let mut fake = Fake::default().needing("alpha.asi", &["zeta.dll"]);
        let events = run(&mut fake, &["alpha.asi", "zeta.dll"], true);
        assert_eq!(events, [ev("alpha.asi", Event::Failed(126)), ev("zeta.dll", Event::Loaded)]);
        assert_eq!(fake.tried, ["alpha.asi", "zeta.dll"]);
    }

    #[test]
    fn an_asi_that_needs_a_later_asi_is_tried_again_after_the_others() {
        for (code, proc_missing) in [(126, false), (127, true)] {
            let mut fake = Fake::default().needing("a.asi", &["b.asi"]);
            if proc_missing {
                fake.proc_missing.push("a.asi".to_owned());
            }
            let events = run(&mut fake, &["a.asi", "b.asi", "c.dll"], false);
            assert_eq!(
                events,
                [
                    ev("c.dll", Event::Loaded),
                    ev("a.asi", Event::Deferred(code)),
                    ev("b.asi", Event::Loaded),
                    ev("a.asi", Event::Loaded),
                ],
                "error {code}"
            );
            assert_eq!(fake.tried, ["c.dll", "a.asi", "b.asi", "a.asi"], "error {code}");
        }
    }

    #[test]
    fn only_an_asi_gets_a_second_try_and_only_for_126_and_127() {
        // A dll that fails with 126 is tried once and told at the end.
        let mut fake = Fake::default().needing("a.dll", &["nowhere.dll"]);
        let events = run(&mut fake, &["a.dll", "b.dll"], false);
        assert_eq!(events, [ev("b.dll", Event::Loaded), ev("a.dll", Event::Failed(126))]);
        assert_eq!(fake.tried, ["a.dll", "b.dll"]);
        // An asi with another error (193 is a bad image, 5 access denied) is tried once.
        for code in [193, 5, 1114] {
            let mut fake = Fake::default().failing("a.asi", code);
            let events = run(&mut fake, &["a.asi"], false);
            assert_eq!(events, [ev("a.asi", Event::Failed(code))], "error {code}");
            assert_eq!(fake.tried, ["a.asi"], "error {code}");
        }
        assert!(retry_code(126) && retry_code(127));
        assert!(![0, 5, 125, 128, 193, 1114].into_iter().any(retry_code));
    }

    #[test]
    fn an_asi_that_still_fails_the_second_time_is_told_once_with_the_last_error() {
        let mut fake = Fake::default().needing("a.asi", &["nowhere.dll"]).needing("b.dll", &[]);
        let events = run(&mut fake, &["a.asi", "b.dll"], false);
        assert_eq!(
            events,
            [ev("b.dll", Event::Loaded), ev("a.asi", Event::Deferred(126)), ev("a.asi", Event::Failed(126))]
        );
        assert_eq!(fake.tried, ["b.dll", "a.asi", "a.asi"], "two tries, no more");
    }

    #[test]
    fn a_mod_that_another_mod_loaded_is_not_loaded_again_and_is_no_error() {
        // host.dll loads plug.asi on its own, the way a host loads its plugins.
        let mut fake = Fake::default().bringing("host.dll", vec![at("plug.asi")]);
        let events = run(&mut fake, &["host.dll", "plug.asi"], false);
        assert_eq!(events, [ev("host.dll", Event::Loaded), ev("plug.asi", already(Some("host.dll")))]);
        assert_eq!(fake.tried, ["host.dll"], "plug.asi is not loaded a second time");
    }

    #[test]
    fn the_loading_mod_is_the_one_named_even_when_other_mods_came_before() {
        let mut fake = Fake::default().bringing("m.dll", vec![at("p.asi")]);
        let events = run(&mut fake, &["a.dll", "m.dll", "z.dll", "p.asi"], false);
        assert_eq!(events.last(), Some(&ev("p.asi", already(Some("m.dll")))));
        assert_eq!(events.len(), 4);
    }

    #[test]
    fn a_module_there_before_the_first_mod_is_already_loaded_by_no_one_known() {
        let mut fake = Fake::default().with(at("plug.asi"));
        let events = run(&mut fake, &["host.dll", "plug.asi"], false);
        assert_eq!(events, [ev("host.dll", Event::Loaded), ev("plug.asi", already(None))]);
        assert_eq!(fake.tried, ["host.dll"]);
    }

    #[test]
    fn a_mod_loaded_from_another_folder_by_the_same_file_name_is_already_loaded() {
        let mut fake = Fake::default().with(PathBuf::from(r"C:\g\scripts\plug.asi"));
        let events = run(&mut fake, &["plug.asi"], false);
        assert_eq!(events, [ev("plug.asi", already(None))]);
        assert!(fake.tried.is_empty());
    }

    #[test]
    fn a_deferred_asi_that_another_mod_loaded_meanwhile_is_not_tried_again() {
        // a.asi needs b.asi, which loads a.asi by itself once it is in.
        let mut fake = Fake::default().needing("a.asi", &["b.asi"]).bringing("b.asi", vec![at("a.asi")]);
        let events = run(&mut fake, &["a.asi", "b.asi"], false);
        assert_eq!(
            events,
            [
                ev("a.asi", Event::Deferred(126)),
                ev("b.asi", Event::Loaded),
                ev("a.asi", already(Some("b.asi"))),
            ]
        );
        assert_eq!(fake.tried, ["a.asi", "b.asi"]);
    }

    #[test]
    fn a_failure_is_told_only_if_the_module_is_not_in_the_process_at_the_end() {
        // a.dll fails for a reason that is not 126/127, but b.dll then loads it by itself.
        let mut fake = Fake::default().failing("a.dll", 193).bringing("b.dll", vec![at("a.dll")]);
        let events = run(&mut fake, &["a.dll", "b.dll"], false);
        assert_eq!(events, [ev("b.dll", Event::Loaded), ev("a.dll", already(Some("b.dll")))]);
        assert!(!events.iter().any(|(_, e)| matches!(e, Event::Failed(_))));
        // Without that, the same failure is told, after the mods that loaded.
        let mut fake = Fake::default().failing("a.dll", 193);
        let events = run(&mut fake, &["a.dll", "b.dll"], false);
        assert_eq!(events, [ev("b.dll", Event::Loaded), ev("a.dll", Event::Failed(193))]);
    }

    #[test]
    fn several_failures_are_told_in_file_order_each_once() {
        let mut fake = Fake::default().failing("c.dll", 193).needing("a.asi", &["x.dll"]).failing("b.asi", 5);
        let events = run(&mut fake, &["a.asi", "b.asi", "c.dll"], false);
        let told: Vec<_> = events.iter().filter(|(_, e)| matches!(e, Event::Failed(_))).cloned().collect();
        // dlls before asis: c.dll first, then a.asi and b.asi in their order.
        assert_eq!(told, [ev("c.dll", Event::Failed(193)), ev("a.asi", Event::Failed(126)), ev("b.asi", Event::Failed(5))]);
    }

    #[test]
    fn the_old_order_tries_each_once_in_file_name_order_and_tells_a_failure_at_once() {
        let mut fake = Fake::default().bringing("host.dll", vec![at("plug.asi")]);
        // Nothing is skipped as already loaded: plug.asi is loaded a second time, as it always was.
        let events = run(&mut fake, &["host.dll", "plug.asi"], true);
        assert_eq!(events, [ev("host.dll", Event::Loaded), ev("plug.asi", Event::Loaded)]);
        assert_eq!(fake.tried, ["host.dll", "plug.asi"]);
    }

    #[test]
    fn no_files_do_nothing() {
        let mut fake = Fake::default();
        assert!(run(&mut fake, &[], false).is_empty());
        assert!(run(&mut fake, &[], true).is_empty());
        assert!(fake.tried.is_empty());
    }

    #[test]
    fn a_module_of_windows_own_folder_is_not_the_mod_of_the_same_name() {
        let system = r"C:\Windows\System32";
        // Its own path: in the process.
        assert!(in_process_by(true, None, system));
        // Another folder, same file name: in the process.
        assert!(in_process_by(false, Some(r"C:\g\scripts\plug.asi"), system));
        // The name found Windows' own: a mod of that name is not in the process.
        assert!(!in_process_by(false, Some(r"c:\windows\system32\version.dll"), system));
        // Not found at all.
        assert!(!in_process_by(false, None, system));
        // The system folder unknown: nothing is taken for Windows' own.
        assert!(in_process_by(false, Some(r"c:\windows\system32\version.dll"), ""));
    }

    #[test]
    fn the_player_is_told_who_loaded_the_mod_when_that_is_known() {
        assert_eq!(already_text(Some("host.dll")), "already loaded by host.dll");
        assert_eq!(already_text(None), "already loaded");
    }

    #[test]
    fn the_legacy_switch_takes_the_usual_words() {
        for on in ["1", "true", "TRUE", "on", "On", "yes", " 1 "] {
            assert!(switch_on(on), "{on:?}");
        }
        for off in ["", "0", "false", "off", "no", "2", "asi"] {
            assert!(!switch_on(off), "{off:?}");
        }
    }

    #[test]
    fn is_asi_is_by_the_last_extension() {
        for name in ["a.asi", "b.ASI", "c.d.asi"] {
            assert!(is_asi(Path::new(name)), "{name}");
        }
        for name in ["a.dll", "a.asi.off", "asi", "a.asi.dll"] {
            assert!(!is_asi(Path::new(name)), "{name}");
        }
    }
}

/// `module_in_process` against this process' real modules.
#[cfg(all(test, windows))]
mod module_in_process_tests {
    use super::module_in_process;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_loaded_module_is_found_by_its_full_path() {
        let root = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"));
        assert!(module_in_process(&root.join("System32").join("kernel32.dll")));
        let exe = std::env::current_exe().unwrap();
        assert!(module_in_process(&exe));
    }

    /// A module of another folder with the same file name is the mod's module.
    #[test]
    fn a_loaded_module_of_the_same_name_in_another_folder_is_found_by_the_name() {
        let exe = std::env::current_exe().unwrap();
        let elsewhere = Path::new(r"C:\no-such-folder\mods").join(exe.file_name().unwrap());
        assert!(module_in_process(&elsewhere));
    }

    /// Windows' own `kernel32.dll` is in every process, but it is not a mod called that.
    #[test]
    fn a_file_named_like_a_windows_module_is_not_that_module() {
        assert!(!module_in_process(Path::new(r"C:\no-such-folder\mods\kernel32.dll")));
    }

    #[test]
    fn a_file_that_is_not_loaded_is_not_in_the_process() {
        assert!(!module_in_process(Path::new(r"C:\no-such-folder\mods\no-such-module.asi")));
    }
}

#[cfg(all(test, windows))]
mod module_file_name_tests {
    use super::module_file_name_string;
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;

    /// The current module's handle (`GetModuleFileNameW(NULL)`).
    fn current_module() -> windows_sys::Win32::Foundation::HMODULE {
        std::ptr::null_mut()
    }

    /// With the normal 520-unit buffer the helper returns the same full path
    /// the inline logic used to return: the whole path, no truncation.
    #[test]
    fn short_path_output_is_unchanged() {
        let mut buf = [0u16; 520];
        let via_helper = module_file_name_string(current_module(), &mut buf);
        // The old inline logic, for comparison: slice the buffer to n.
        // SAFETY: our own buffer and its length.
        let n = unsafe { GetModuleFileNameW(current_module(), buf.as_mut_ptr(), buf.len() as u32) };
        assert!(n > 0 && (n as usize) < buf.len(), "test exe path must fit in 520 units");
        let inline = String::from_utf16_lossy(&buf[..n as usize]);
        assert_eq!(via_helper, inline);
        assert!(!via_helper.is_empty());
    }

    /// A buffer too small for the path makes `GetModuleFileNameW` truncate and
    /// return the buffer size; the helper must still return the complete path.
    #[test]
    fn small_buffer_returns_the_full_path_without_truncation() {
        let mut small = [0u16; 8];
        let via_helper = module_file_name_string(current_module(), &mut small);
        // The complete path, from a buffer big enough to hold it.
        let mut big = [0u16; 1024];
        // SAFETY: our own buffer and its length.
        let required = unsafe { GetModuleFileNameW(current_module(), big.as_mut_ptr(), big.len() as u32) };
        assert!(required > 8, "test exe path must exceed the 8-unit buffer");
        let full = String::from_utf16_lossy(&big[..required as usize]);
        assert_eq!(via_helper, full);
        assert_eq!(via_helper.encode_utf16().count(), required as usize);
    }
}

#[cfg(test)]
mod module_path_growing_tests {
    use super::{MAX_PATH_UNITS, module_path_growing};

    /// A fake `GetModuleFileNameW` for a path of `len` units: it needs `len + 1` units (the
    /// NUL). When the buffer is smaller it truncates, NUL-terminates in the last unit and
    /// returns the buffer size, like the real call. Records every buffer size it is called with.
    fn fake(len: usize, sizes: &mut Vec<usize>) -> impl FnMut(&mut [u16]) -> usize + '_ {
        move |buf| {
            sizes.push(buf.len());
            let n = len.min(buf.len());
            buf[..n].fill(u16::from(b'a'));
            if len + 1 > buf.len() {
                buf[buf.len() - 1] = 0;
                buf.len()
            } else {
                len
            }
        }
    }

    #[test]
    fn a_path_that_fits_is_returned_after_one_call() {
        let mut sizes = Vec::new();
        let mut buf = [0u16; 520];
        let path = module_path_growing(&mut buf, fake(519, &mut sizes));
        assert_eq!(path.len(), 519);
        assert_eq!(sizes, [520]);
    }

    #[test]
    fn a_truncated_path_grows_the_buffer_and_returns_the_whole_path() {
        // 520 units is the first call's buffer: it truncates and returns 520 (== nSize).
        let mut sizes = Vec::new();
        let mut buf = [0u16; 520];
        let path = module_path_growing(&mut buf, fake(520, &mut sizes));
        assert_eq!(path.len(), 520);
        assert_eq!(sizes, [520, 1040]);

        let mut sizes = Vec::new();
        let mut buf = [0u16; 520];
        let path = module_path_growing(&mut buf, fake(3000, &mut sizes));
        assert_eq!(path.len(), 3000);
        assert_eq!(sizes, [520, 1040, 2080, 4160]);
    }

    #[test]
    fn growth_stops_at_the_longest_windows_path_and_keeps_the_truncated_text() {
        let mut sizes = Vec::new();
        let mut buf = [0u16; 520];
        let path = module_path_growing(&mut buf, fake(40_000, &mut sizes));
        assert_eq!(path.len(), 519, "falls back to the first, truncated result");
        assert!(!path.contains('\0'), "without the NUL Windows wrote in the last unit");
        assert_eq!(*sizes.last().unwrap(), MAX_PATH_UNITS);
        assert!(sizes.iter().all(|&n| n <= MAX_PATH_UNITS));
    }

    #[test]
    fn a_failed_retry_keeps_the_truncated_text() {
        let mut calls = 0;
        let mut buf = [b'x' as u16; 4];
        let path = module_path_growing(&mut buf, |b| {
            calls += 1;
            if calls == 1 { b.len() } else { 0 }
        });
        assert_eq!(path, "xxxx");
        assert_eq!(calls, 2);
    }

    #[test]
    fn scan_mod_dir_reads_top_level_and_one_level_packages_only() {
        let dir = std::env::temp_dir().join(format!("clancy-scan-mods-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("packages").join("alpha").join("sub")).unwrap();
        std::fs::create_dir_all(dir.join("vise")).unwrap();
        std::fs::create_dir_all(dir.join("vicex")).unwrap();

        std::fs::write(dir.join("top.dll"), b"").unwrap();
        std::fs::write(dir.join("packages").join("alpha").join("alpha.asi"), b"").unwrap();
        std::fs::write(dir.join("packages").join("alpha").join("sub").join("nested.dll"), b"").unwrap();
        std::fs::write(dir.join("vise").join("vise_core.dll"), b"").unwrap();
        std::fs::write(dir.join("vicex").join("vicex_core.dll"), b"").unwrap();

        let found: Vec<String> = super::scan_mod_dir(&dir)
            .into_iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(found, vec!["top.dll", "alpha.asi"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
