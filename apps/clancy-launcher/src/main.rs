//! The Clancy launcher (`Clancy Launcher.exe`): what `launcher.ps1` did, as a native window with
//! no script behind it.
//!
//! Arguments: `--lang en|pt` (the launcher's language, over `launcher.ini`); `--page 0..4` (the
//! page it opens on); `--search <words>` (the search box open, with those words typed, for a
//! picture of it); `--changed` (the list of the options changed from their default open, for a
//! picture of it); `--versions` (Support's list of the published versions open, with `--page 4`);
//! `--dry-run` (no window: prints what PLAY would write and start, to the
//! console it was started from); `--update` (no window: what the update button does, told
//! there); `--get-deps` (no window: the DLLs a new folder is offered, fetched and checked);
//! `--renderer opengl|d3d12` (only that way of drawing the window tried, see `startfail`).
#![windows_subsystem = "windows"]

mod bench;
mod cachesize;
mod caps;
mod clean;
mod controller_art;
mod controls;
mod deps;
mod dlssint8;
#[cfg(test)]
mod iconres;
mod donors;
mod engine;
mod json;
mod keymap;
mod mods;
mod modstore;
mod neural;
mod nativekeys;
mod optiscaler;
mod options;
mod pagefile;
mod paths;
mod play;
mod playtime;
mod preload;
mod saveimport;
mod services;
mod settings;
mod startfail;
mod system;
mod texts;
mod transfer;
mod ui;
mod update;

/// A panic of the launcher written to `logs\launcher-crash.log` (what and where in the source,
/// the version and when), before the default report: the window closing with no word otherwise
/// left nothing a player could send. The logs zip takes it with the others.
/// One on the window's thread while a way of drawing it is tried and nothing was drawn yet: kept
/// for that try's line in `logs\launcher.log` ([`startfail`]), as the next way may open; the crash
/// log is left as it was.
fn note_panics(logs: &std::path::Path) {
    let logs = logs.to_path_buf();
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if startfail::opening() && std::thread::current().name() == Some("main") {
            startfail::keep_panic(&info.to_string());
            return;
        }
        let text = format!("Clancy launcher {} crashed at {}\n{info}\n", env!("CARGO_PKG_VERSION"), paths::stamp_now());
        let _ = std::fs::create_dir_all(&logs);
        let _ = std::fs::write(logs.join("launcher-crash.log"), text);
        default(info);
    }));
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let lang = args.iter().position(|a| a == "--lang").and_then(|i| args.get(i + 1)).cloned();
    let page = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).and_then(|p| p.parse::<usize>().ok());
    let search = args.iter().position(|a| a == "--search").and_then(|i| args.get(i + 1)).cloned();
    let versions = args.iter().any(|a| a == "--versions");
    let changed = args.iter().any(|a| a == "--changed");
    // A clean install cut short (the launcher killed in its swap) put right first: the folder may
    // lack `bin\clancy.exe` meanwhile, and would not be taken for a release folder.
    let here = std::env::current_exe().ok().and_then(|e| e.parent().map(std::path::Path::to_path_buf));
    // A panic noted from the first (the recovery could meet one).
    note_panics(&here.clone().unwrap_or_else(|| std::path::PathBuf::from(".")).join("logs"));
    let mut recovered = here.as_deref().map(clean::recover).unwrap_or_default();
    if let Some(r) = recovered.iter().find(|r| r.relaunch).cloned()
        && let Some(dir) = &here
    {
        // The launcher in the folder was taken back: that one opens, with the same arguments, and
        // says what became of the install; if it cannot be started, this one goes on and says so.
        let told = match r.outcome {
            clean::Outcome::Stranded => format!("--clean-recovered=stranded:{}", r.backup.display()),
            _ => "--clean-recovered=undone".to_owned(),
        };
        let others = args.iter().filter(|a| !a.starts_with("--clean-recovered="));
        if std::process::Command::new(dir.join(paths::LAUNCHER_EXE)).args(others).arg(told).current_dir(dir).spawn().is_ok() {
            return Ok(());
        }
        recovered.push(clean::Recovered { backup: dir.clone(), outcome: clean::Outcome::Reopen, relaunch: false });
    }
    for told in args.iter().filter_map(|a| a.strip_prefix("--clean-recovered=")) {
        let (outcome, backup) = match told.strip_prefix("stranded:") {
            Some(at) => (clean::Outcome::Stranded, std::path::PathBuf::from(at)),
            None => (clean::Outcome::Undone, std::path::PathBuf::new()),
        };
        recovered.push(clean::Recovered { backup, outcome, relaunch: false });
    }
    // The download folders that launchers which ended left in %TEMP% (only those).
    clean::sweep_temp(&std::env::temp_dir());
    let root = paths::Root::find();
    if args.iter().any(|a| a == "--dry-run") {
        std::process::exit(dry_run(&root));
    }
    if args.iter().any(|a| a == "--update") {
        std::process::exit(update_now(&root));
    }
    if args.iter().any(|a| a == "--get-deps") {
        std::process::exit(get_deps(&root));
    }
    // OpenGL first, Direct3D 12 where the driver gives no OpenGL; told where neither opens.
    let logs = here.clone().unwrap_or_else(|| std::path::PathBuf::from(".")).join("logs");
    let mut failed = Vec::new();
    for renderer in startfail::renderers(&args) {
        let options = eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_inner_size([1140.0, 720.0])
                .with_min_inner_size([860.0, 560.0])
                .with_decorations(false)
                .with_resizable(true)
                .with_title("Clancy N.")
                .with_icon(std::sync::Arc::new(ui::window_icon())),
            centered: true,
            renderer,
            wgpu_options: startfail::direct3d(),
            ..Default::default()
        };
        if renderer == eframe::Renderer::Wgpu {
            startfail::system_d3d();
        }
        // Each try counts its own frames; after one that failed, the log says the next one drew.
        startfail::begin((!failed.is_empty()).then(|| (logs.clone(), renderer)));
        let (root, lang, recovered, search) = (root.clone(), lang.clone(), recovered.clone(), search.clone());
        // A driver that panics the renderer (some give a context it cannot draw with) is one
        // that failed too, the panic kept by the hook, and the next renderer tried. Only before
        // the first frame was drawn: after it, a panic or an error is the launcher's own, and goes
        // as it went before (the crash log, the process closed), with nothing tried again.
        let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eframe::run_native(
            "Clancy N.",
            options,
            Box::new(move |cc| {
                let mut app = ui::App::new(root, lang, page);
                app.recovered(&recovered);
                if let Some(words) = &search {
                    app.search_on_start(words);
                }
                if versions {
                    app.open_versions();
                }
                if changed {
                    app.open_changed();
                }
                ui::fonts(&cc.egui_ctx, app.chinese());
                ui::style(&cc.egui_ctx);
                Ok(Box::new(app))
            }),
        )));
        let drawn = startfail::drawn();
        startfail::end();
        let error = match opened {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) if drawn => return Err(e),
            Err(panic) if drawn => std::panic::resume_unwind(panic),
            Ok(Err(e)) => e.to_string(),
            Err(panic) => startfail::take_panic().unwrap_or_else(|| startfail::panic_text(&*panic)),
        };
        startfail::note_tried(&logs, renderer, &error);
        failed.push((renderer, error));
    }
    let code = lang.unwrap_or_else(|| settings::Settings::load(&root.ini()).get("ui_language").to_owned());
    startfail::tell(&logs, ui::App::lang_of(&code), &failed);
    std::process::exit(1);
}

/// `--dry-run`: the files and the environment PLAY would write and the command it would start,
/// printed to the console this was started from; 1 when there is no layer or no game folder.
fn dry_run(root: &paths::Root) -> i32 {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: the parent's console, if it has one.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    let s = settings::Settings::load(&root.ini());
    let mut root = root.clone();
    root.with_data(s.get("data_dir"));
    let Some(layer) = &root.layer else {
        println!("clancy.exe not found (bin\\clancy.exe, or clancy.exe beside the launcher)");
        return 1;
    };
    if paths::game_exe(s.get("game_dir")) != paths::GameExe::Ok {
        println!("game folder not set or wrong in {}", root.ini().display());
        return 1;
    }
    if let Some(id) = paths::title_id(s.get("game_dir")) {
        let (file, menu) = play::menu_choices(&s, Some(layer));
        let data = layer.data.join(&id);
        for (name, values) in [("settings.ini", &file), ("menu_style.ini", &menu)] {
            for (k, v) in values {
                println!("{}: {k} = {v}", data.join(name).display());
            }
        }
    }
    let id = paths::title_id(s.get("game_dir"));
    let env = play::environment(&s, layer, id.is_some(), &paths::stamp_now());
    if engine::wanted(&s, Some(layer)) {
        let (program, env) = engine::command(&s, layer, env, play::stream_budget(s.get("stream_budget")));
        env.iter().for_each(|(k, v)| println!("{k}={v}"));
        println!("{}", program.display());
        println!("log: {}", layer.home.join("logs").join(engine::LOG).display());
        return 0;
    }
    env.iter().for_each(|(k, v)| println!("{k}={v}"));
    println!("{} {}", layer.exe.display(), play::arguments(&s).join(" "));
    println!("log: {}", layer.home.join("logs").join("play.log").display());
    0
}

/// `--update`: the latest release checked and, if newer, installed over this folder, as the
/// window's update does; 0 when up to date or updated.
fn update_now(root: &paths::Root) -> i32 {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: the parent's console, if it has one.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    if !root.packaged {
        println!("not a release folder (no bin\\clancy.exe beside the launcher)");
        return 1;
    }
    let release = match update::latest() {
        Ok(Some(r)) => r,
        Ok(None) => {
            println!("no release found");
            return 1;
        }
        Err(e) => {
            println!("check failed: {e:#}");
            return 1;
        }
    };
    let mine = update::order_of(&root.version);
    println!("installed {}, latest {}", root.version, release.version_text());
    if !mine.is_some_and(|m| release.order > m) {
        println!("up to date");
        return 0;
    }
    let progress: update::Progress = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    match update::install(root, &release, &progress, &clean::Control::default()) {
        Ok(()) => {
            // The version of before, for Support's "Back to".
            let mut s = settings::Settings::load(&root.ini());
            s.set("prev_version", root.version.as_str());
            let _ = s.save(&root.ini());
            println!("updated to {}", release.version_text());
            0
        }
        Err(e) => {
            println!("update failed: {e:#}");
            1
        }
    }
}

/// `--get-deps`: the Agility SDK, FSR and (with an NVIDIA card) DLSS into the layer's `bin`, as
/// a new folder is offered them; 0 when every one is in place.
fn get_deps(root: &paths::Root) -> i32 {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: the parent's console, if it has one.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    let Some(layer) = &root.layer else {
        println!("clancy.exe not found");
        return 1;
    };
    let mut sets = vec![deps::Set::Agility, deps::Set::Fsr];
    if system::has_nvidia() {
        sets.push(deps::Set::Dlss);
    }
    let progress: update::Progress = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut failed = 0;
    for set in sets {
        match deps::install(&layer.bin, set, &progress) {
            Ok(lines) => lines.iter().for_each(|l| println!("{l}")),
            Err(e) => {
                failed += 1;
                println!("{set:?}: FAILED - {e:#}");
            }
        }
    }
    i32::from(failed > 0)
}
