//! PLAY: the choices as the game's own files take them (`settings.ini`, `menu_style.ini` in the
//! title's data folder), the environment `clancy.exe` is started with, and the start.

use std::path::{Path, PathBuf};

use crate::paths::{GAME_EXE, Layer};
use crate::settings::Settings;
use crate::system::{self, RES_SIZES};

/// Known offline store durable IDs offered as direct toggles in the launcher.
pub const STORE_ID_ULTIMATE_EDITION: &str = "9PN4LLBR8RCH";
pub const STORE_ID_VICE_CITY_PACK: &str = "9PLVSSH8849X";

pub fn has_fsr(layer: Option<&Layer>) -> bool {
    layer.is_some_and(|l| l.bin.join("fsr").join("amd_fidelityfx_loader_dx12.dll").is_file())
}

/// The folder of the older DLSS `version` (`deps::DLSS_OLDER`), if its upscaler is there.
pub fn dlss_older_dir(layer: Option<&Layer>, version: &str) -> Option<PathBuf> {
    let dir = layer?.bin.join(format!("dlss-{version}"));
    dir.join("nvngx_dlss.dll").is_file().then_some(dir)
}

pub fn has_dlss(layer: Option<&Layer>) -> bool {
    layer.is_some_and(|l| l.bin.join("dlss").join("nvngx_dlss.dll").is_file())
}

/// Whether DLSS answers here: its file, and a card it runs on (`nvidia`) or OptiScaler, which
/// answers for it on others (its `dxgi.dll` beside `clancy.exe`). Without either the layer has no
/// upscaler at all where DLSS is asked for, and the game draws at its whole output size: an AMD
/// card of 8 GB, its settings from a folder with OptiScaler, ran out of memory so.
pub fn dlss_answers(layer: Option<&Layer>, nvidia: bool) -> bool {
    has_dlss(layer) && (nvidia || layer.is_some_and(|l| l.bin.join("dxgi.dll").is_file()))
}

/// Whether every DLSS file is here, Ray Reconstruction's too (fetched with the others since
/// 1.9): a folder from before shows DLSS as incomplete on the Game page, whose button fetches
/// what is not there. The upscaler itself needs only [`has_dlss`].
pub fn has_dlss_all(layer: Option<&Layer>) -> bool {
    layer.is_some_and(|l| ["nvngx_dlss.dll", "nvngx_dlssd.dll"].iter().all(|n| l.bin.join("dlss").join(n).is_file()))
}

/// Whether the Streamline backend can be picked: its files here, and DLSS's frame generation
/// asked for (Streamline makes DLSS's frames, no one else's).
pub fn streamline_usable(s: &Settings, layer: Option<&Layer>) -> bool {
    has_streamline(layer) && s.get("frame_generation").starts_with("dlss ")
}

/// A native-size upscaler choice as Series S made quality only after the game stopped at boot
/// that way (`stopped`: the last crash was +0x2219650, the title finding no room for it). Since
/// 1.9 native runs as Series S otherwise: it ran at 1080p and 1440p, on 8 and 16 GB.
pub fn upscaler_for_console(upscaler: &str, series_s: bool, stopped: bool) -> String {
    match upscaler.strip_suffix(" native") {
        Some(by) if series_s && stopped => format!("{by} quality"),
        _ => upscaler.to_owned(),
    }
}

/// Whether the last crash was the title finding no room for native size as Series S.
pub fn native_stopped_as_series_s(layer: Option<&Layer>) -> bool {
    crate::services::last_crash(layer).is_some_and(|c| c.what.contains("+0x2219650"))
}

/// NVIDIA Streamline in `bin\streamline` ([`crate::deps::Set::Streamline`]).
pub fn has_streamline(layer: Option<&Layer>) -> bool {
    layer.is_some_and(|l| l.bin.join("streamline").join("sl.interposer.dll").is_file())
}

/// SDL3 for other pads, in `bin\sdl` ([`crate::deps::Set::Sdl`]).
pub fn has_sdl(layer: Option<&Layer>) -> bool {
    layer.is_some_and(|l| l.bin.join("sdl").join("SDL3.dll").is_file())
}

pub fn has_xess(layer: Option<&Layer>) -> bool {
    layer.is_some_and(|l| l.bin.join("xess").join("libxess_fg.dll").is_file() && l.bin.join("xess").join("libxell.dll").is_file())
}

/// Intel's frame generation's multiplier for a choice of the picker (`xess 2x` to `4x`).
fn xess_factor(choice: &str) -> Option<&'static str> {
    match choice {
        "xess 2x" => Some("2"),
        "xess 3x" => Some("3"),
        "xess 4x" => Some("4"),
        _ => None,
    }
}

pub fn has_agility(layer: Option<&Layer>) -> bool {
    layer.is_some_and(|l| l.bin.join("D3D12").join("D3D12Core.dll").is_file())
}

/// An ordered list of `key = value` choices.
pub type Values = Vec<(&'static str, String)>;

/// The output size a resolution choice stands for: `monitor` the screen's own (if the game
/// takes it), `default` none, else the size itself.
pub fn resolution_of(choice: &str, monitor: &str) -> Option<String> {
    match choice {
        "default" | "" => None,
        "monitor" => system::monitor_resolution(monitor),
        size => Some(size.to_owned()),
    }
}

/// `CLANCY_RESOLUTION` for a size the game's own list does not have (the monitor's own,
/// 2560x1600 or 5120x2160): the layer takes any even size in its bounds.
pub fn resolution_variable(choice: &str, monitor: &str) -> Option<String> {
    resolution_of(choice, monitor).filter(|r| !RES_SIZES.contains(&r.as_str()))
}

fn mode_of(upscaler: &str, prefix: &str) -> Option<&'static str> {
    let mode = upscaler.strip_prefix(prefix)?;
    // Every mode the picker offers: the two ultra ones (1.6.4) fell to "off", the upscaler
    // and with it the frame generation's inputs gone.
    ["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"].into_iter().find(|m| *m == mode)
}

fn frame_generation(file: &mut Values, choice: &str) {
    let (generator, factor) = match choice {
        "dlss 2x" => ("dlss", "2x"),
        "dlss 3x" => ("dlss", "3x"),
        "dlss 4x" => ("dlss", "4x"),
        "fsr 2x" => ("fsr", "2x"),
        "mvfg 2x" => ("mvfg", "2x"),
        "mvfg 3x" => ("mvfg", "3x"),
        "mvfg 4x" => ("mvfg", "4x"),
        _ => {
            file.push(("frame_generation", "off".into()));
            return;
        }
    };
    file.push(("frame_generator", generator.into()));
    file.push(("frame_generation", factor.into()));
}

/// The menu's exposure steps; the slider's value goes to the nearest (the first of two as near).
fn exposure(value: &str) -> String {
    const STEPS: [f64; 13] = [-2.0, -1.5, -1.0, -0.75, -0.5, -0.25, 0.0, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0];
    let v: f64 = value.trim().parse().unwrap_or(0.0);
    let mut near = STEPS[0];
    for s in STEPS {
        if (s - v).abs() < (near - v).abs() {
            near = s;
        }
    }
    if near == 0.0 {
        return "default".into();
    }
    // `+0.0#;-0.0#`: one decimal at least, two at most, the sign always.
    let two = format!("{:.2}", near.abs());
    let shown = if two.ends_with('0') { format!("{:.1}", near.abs()) } else { two };
    format!("{}{shown}", if near < 0.0 { '-' } else { '+' })
}

/// What `settings.ini` (`file`) and `menu_style.ini` (`menu`) of the title's data take.
pub fn menu_choices(s: &Settings, layer: Option<&Layer>) -> (Values, Values) {
    menu_choices_on(s, layer, crate::system::has_nvidia())
}

/// The upscaler and the frame generation a game started from the choices `s` runs with, in the
/// words of the crash report ([`crate::services::Stack`]): what the layer is asked for after the
/// fallbacks (DLSS with no DLSS here is FSR; Intel's frame generation not got is off), with the
/// versions `log` (the last run's `play.log`) says, or the one the choice names.
pub fn stack_of(s: &Settings, layer: Option<&Layer>, nvidia: bool, log: &str) -> crate::services::Stack {
    let (file, _) = menu_choices_on(s, layer, nvidia);
    let get = |key: &str| file.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());
    let seen = crate::services::log_versions(log);
    let with = |name: &str, version: Option<String>, rest: Option<&str>| {
        [Some(name.to_owned()), version, rest.map(str::to_owned)].into_iter().flatten().collect::<Vec<_>>().join(" ")
    };
    let upscaler = match get("upscaler") {
        Some("dlss") => {
            let older = s.get("dlss_version");
            let version = if older != "newest" && dlss_older_dir(layer, older).is_some() { older } else { crate::deps::DLSS_VERSION };
            with("DLSS", Some(version.to_owned()), get("upscaler_mode"))
        }
        Some("fsr") => {
            let named = (s.get("fsr_version") == "3.1").then(|| "3.1".to_owned());
            with("FSR", seen.fsr.clone().or(named), get("upscaler_mode"))
        }
        _ => "off (the game's own)".to_owned(),
    };
    let frame_generation = if let Some(factor) = xess_factor(s.get("frame_generation"))
        && has_xess(layer)
    {
        let name = format!("XeSS {factor}x");
        match seen.xess_frame_generation {
            Some(v) => format!("{name} ({v})"),
            None => name,
        }
    } else {
        match (get("frame_generator"), get("frame_generation")) {
            (Some(generator), Some(factor)) if factor != "off" => {
                let name = match generator {
                    "dlss" => "DLSS",
                    "fsr" => "FSR",
                    "mvfg" => "MVFG",
                    other => other,
                };
                match (generator, &seen.fsr_frame_generation) {
                    ("fsr", Some(v)) => format!("{name} {factor} ({v})"),
                    _ => format!("{name} {factor}"),
                }
            }
            _ => "off".to_owned(),
        }
    };
    crate::services::Stack { upscaler, frame_generation }
}

/// [`menu_choices`] on a PC with an NVIDIA card or without one.
fn menu_choices_on(s: &Settings, layer: Option<&Layer>, nvidia: bool) -> (Values, Values) {
    let mut file: Values = Vec::new();
    let mut menu: Values = Vec::new();
    file.push(("language", if s.get("language") == "auto" { "default".into() } else { s.get("language").into() }));
    // A size the game's list has goes to its file; another (the monitor's own) goes by variable
    // only ([`resolution_variable`]), the file left at the game's own.
    let res = resolution_of(s.get("resolution"), s.get("monitor")).filter(|r| RES_SIZES.contains(&r.as_str()));
    file.push(("resolution", res.unwrap_or_else(|| "default".into())));
    // The menu's own steps go to the file (F10 can change them); any other rate is a variable.
    let rate = frame_rate(s.get("frame_rate"));
    file.push(("frame_rate", if RATE_STEPS.contains(&rate) { rate.to_string() } else { "default".into() }));
    // A DLSS choice with no DLSS here (the DLL not fetched, or another card now): the same mode by FSR.
    let series_s = s.get("console") == "series-s";
    let mut up = upscaler_for_console(s.get("upscaler"), series_s, series_s && native_stopped_as_series_s(layer));
    if let Some(mode) = mode_of(&up, "dlss ")
        && !dlss_answers(layer, nvidia)
    {
        up = format!("fsr {mode}");
    }
    if let Some(mode) = mode_of(&up, "dlss ") {
        file.push(("upscaler", "dlss".into()));
        file.push(("upscaler_mode", mode.into()));
        file.push(("upscaler_sharpening", s.get("sharpening").into()));
        frame_generation(&mut file, s.get("frame_generation"));
    } else if let Some(mode) = mode_of(&up, "fsr ")
        && has_fsr(layer)
    {
        file.push(("upscaler", "fsr".into()));
        file.push(("upscaler_mode", mode.into()));
        file.push(("upscaler_sharpening", s.get("sharpening").into()));
        frame_generation(&mut file, s.get("frame_generation"));
    } else {
        file.push(("upscaler", "off".into()));
        file.push(("frame_generation", "off".into()));
    }
    file.push(("exposure", exposure(s.get("exposure"))));
    file.push(("texture_detail", s.get("texture_detail").into()));
    file.push(("texture_upgrades_a_frame", s.get("texture_upgrades").into()));
    file.push(("first_person", s.get("first_person").into()));
    // V-Sync: the F10 menu's own switch (each present waits for the screen's refresh).
    file.push(("vsync", s.get("vsync").into()));
    if s.get("window_mode") != "fullscreen" {
        menu.push(("display_mode", s.get("window_mode").into()));
    }
    menu.push(("output", if s.on("hdr") { "1" } else { "0" }.into()));
    menu.push(("prompts", s.get("prompts").into()));
    menu.push(("controls", s.get("input").into()));
    menu.push(("ds_triggers", if s.on("ds_triggers") { "1" } else { "0" }.into()));
    menu.push(("perf_overlay", if s.on("perf_panel") { "1" } else { "0" }.into()));
    // Streamline only where it can run: its files here and DLSS's frame generation asked for.
    menu.push(("fg_backend", if streamline_usable(s, layer) && s.get("fg_backend") == "streamline" { "streamline" } else { "ngx" }.into()));
    (file, menu)
}

/// Whether the window mode asked for is Fullscreen while the title's `settings.ini` (`ini`'s
/// text) has HDR on: the mix a `settings.ini` brought from an older folder can carry, and that
/// stopped the game at its start (#1014). Nothing else says it.
pub fn fullscreen_with_hdr(s: &Settings, ini: &str) -> bool {
    s.get("window_mode") == "fullscreen" && crate::options::value_in(ini, "hdr").is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "on" | "1" | "true"))
}

/// [`fullscreen_with_hdr`] for the `settings.ini` of `game_dir`'s title in `layer`'s data folder
/// (false where the title's id is not known or the file is not there).
pub fn fullscreen_with_hdr_in(s: &Settings, layer: &Layer) -> bool {
    let Some(id) = crate::paths::title_id(s.get("game_dir")) else { return false };
    std::fs::read_to_string(layer.data.join(id).join("settings.ini")).is_ok_and(|t| fullscreen_with_hdr(s, &t))
}

/// The title's quality options that have an `ultra` level (settings.ini's [untested] page), as
/// the launcher's experimental ultra quality sets them.
pub const ULTRA_KEYS: &[&str] = &[
    "directional_shadow_quality", "global_illumination_quality", "lighting_quality", "local_shadow_quality",
    "mirror_quality", "particle_quality", "reflection_quality", "subsurface_scatter_quality", "tessellation",
    "volumetrics_quality", "water_quality", "alpha_transmission", "bvh_quality", "decal_quality",
    "deepsurface_quality", "fur_display_quality", "hair_gpu_memory_budget", "hair_simulation_quality",
    "texture_streaming_quality", "people_texture_limit", "people_props_texture_limit", "pom_quality",
    "rt_directional_shadows", "rt_local_shadows", "shadow_alpha_shadow_quality", "shadow_grass_shadows",
    "shadow_soft_shadows", "tree_quality", "imposter_quality", "vehicle_texture_limit",
    "volumetrics_lighting_quality", "water_lighting_quality", "water_simulation_quality",
    "water_surface_wave_sim_quality", "water_tessellation_quality", "weapon_texture_limit", "timecycle_quality",
];

/// The ultra quality switch as settings.ini lines: on, every option of [`ULTRA_KEYS`] at `ultra`;
/// off, back to `default` (the title's own) only those that `current` (the file now) has at
/// `ultra`, so that an option set by hand in F10 to another level stays as it is.
fn ultra_values(on: bool, current: &str) -> Values {
    let at_ultra = |k: &str| {
        current.lines().rev().find_map(|l| {
            let (key, value) = l.split_once('=')?;
            key.trim().eq_ignore_ascii_case(k).then(|| value.trim().eq_ignore_ascii_case("ultra"))
        }) == Some(true)
    };
    ULTRA_KEYS
        .iter()
        .filter(|k| on || at_ultra(k))
        .map(|&k| (k, if on { "ultra" } else { "default" }.to_owned()))
        .collect()
}

/// The launcher's record, in the title's data folder, of the values it last wrote to
/// `settings.ini` and `menu_style.ini` at a Play ([`to_write`]).
const WRITTEN: &str = "launcher_written.ini";

/// Of `values` (for the file `name`, `settings` or `menu`), those to write at a Play: each that
/// differs from what the launcher wrote at the last one (`before`, [`WRITTEN`]'s text), or that
/// the file (`now`, its text) has no line for. A value the launcher's pages did not change is
/// left as the file has it, so that a change made in F10 since stays.
fn to_write(name: &str, values: &Values, before: &str, now: &str) -> Values {
    values
        .iter()
        .filter(|(k, v)| {
            crate::options::value_in(before, &format!("{name}.{k}")).as_deref() != Some(v.as_str())
                || crate::options::value_in(now, k).is_none()
        })
        .cloned()
        .collect()
}

/// What `controls.ini` takes of the launcher's choices: the mouse's sensitivity and its Y axis,
/// as F10's values have them (`1`, not `1.0`).
pub fn controls_choices(s: &Settings) -> Values {
    let sens = match s.get("mouse_sens") {
        "1.0" => "1",
        "2.0" => "2",
        v => v,
    };
    vec![("sensitivity", sens.to_owned()), ("invert_y", if s.on("invert_y") { "1" } else { "0" }.to_owned())]
}

/// [`WRITTEN`]'s text for the values of a Play.
fn written_text(file: &Values, menu: &Values, controls: &Values) -> String {
    let mut out = String::from("; What the Clancy launcher last wrote to settings.ini, menu_style.ini and controls.ini (it writes a\r\n; value again only when its pages change it, so that a change made in F10 stays).\r\n");
    for (name, values) in [("settings", file), ("menu", menu), ("controls", controls)] {
        for (k, v) in values {
            out.push_str(&format!("{name}.{k} = {v}\r\n"));
        }
    }
    out
}

/// `key`'s value in the file (`now`) where F10 changed it since the launcher wrote it at the last
/// Play (as [`WRITTEN`]'s text, `before`, has it).
fn changed_in_f10(name: &str, key: &str, before: &str, now: &str) -> Option<String> {
    let was = crate::options::value_in(before, &format!("{name}.{key}"))?;
    let is = crate::options::value_in(now, key)?;
    (!is.eq_ignore_ascii_case(&was)).then_some(is)
}

/// The launcher's choices F10 changed since the last Play, as the launcher keeps them: from
/// [`WRITTEN`]'s text (`before`), `settings.ini`'s and `menu_style.ini`'s (`settings`, `menu`);
/// `dlss`, whether a DLSS choice can be kept. Nothing before a Play of a launcher that keeps the
/// record (who changed what is not known then).
pub fn f10_changes(before: &str, settings: &str, menu: &str, controls: &str, dlss: bool) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    match changed_in_f10("controls", "sensitivity", before, controls).as_deref() {
        Some("1") => out.push(("mouse_sens", "1.0".into())),
        Some("2") => out.push(("mouse_sens", "2.0".into())),
        Some(v) => out.push(("mouse_sens", v.to_owned())),
        None => {}
    }
    match changed_in_f10("controls", "invert_y", before, controls).as_deref() {
        Some("1") => out.push(("invert_y", "on".into())),
        Some("0") => out.push(("invert_y", "off".into())),
        _ => {}
    }
    let st = |k: &str| changed_in_f10("settings", k, before, settings);
    let mn = |k: &str| changed_in_f10("menu", k, before, menu);
    let now = |k: &str| crate::options::value_in(settings, k);
    for (file_key, key) in [
        ("vsync", "vsync"),
        ("first_person", "first_person"),
        ("texture_detail", "texture_detail"),
        ("texture_upgrades_a_frame", "texture_upgrades"),
        ("upscaler_sharpening", "sharpening"),
    ] {
        if let Some(v) = st(file_key) {
            out.push((key, v));
        }
    }
    if let Some(v) = st("language") {
        out.push(("language", if v == "default" { "auto".into() } else { v }));
    }
    // Only the launcher's own caps: its picker would make any other its first.
    if let Some(v) = st("frame_rate").filter(|v| ["30", "40", "60"].contains(&v.as_str())) {
        out.push(("frame_rate", v));
    }
    const MODES: [&str; 6] = ["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"];
    if st("upscaler").is_some() || st("upscaler_mode").is_some() {
        match (now("upscaler").as_deref(), now("upscaler_mode")) {
            (Some("off"), _) => out.push(("upscaler", "game taa".into())),
            (Some(by @ ("fsr" | "dlss")), Some(mode)) if (by == "fsr" || dlss) && MODES.contains(&mode.as_str()) => {
                out.push(("upscaler", format!("{by} {mode}")));
            }
            _ => {}
        }
    }
    if st("frame_generation").is_some() || st("frame_generator").is_some() {
        match (now("frame_generation").as_deref(), now("frame_generator")) {
            (Some("off"), _) => out.push(("frame_generation", "off".into())),
            (Some(factor), Some(by)) => {
                let choice = format!("{by} {factor}");
                if ["dlss 2x", "dlss 3x", "dlss 4x", "fsr 2x", "mvfg 2x", "mvfg 3x", "mvfg 4x"].contains(&choice.as_str()) && (by != "dlss" || dlss) {
                    out.push(("frame_generation", choice));
                }
            }
            _ => {}
        }
    }
    for (file_key, key) in [("prompts", "prompts"), ("controls", "input"), ("fg_backend", "fg_backend")] {
        if let Some(v) = mn(file_key) {
            let v = if key == "prompts" {
                clancy_core::controller::PromptsChoice::parse(&v).key().to_owned()
            } else {
                v
            };
            out.push((key, v));
        }
    }
    for (file_key, key) in [("ds_triggers", "ds_triggers"), ("perf_overlay", "perf_panel"), ("output", "hdr")] {
        match mn(file_key).as_deref() {
            Some("1") => out.push((key, "on".into())),
            Some("0") => out.push((key, "off".into())),
            _ => {}
        }
    }
    out
}

/// [`f10_changes`] for `game_dir`'s title in `layer`'s data folder.
pub fn f10_changes_of(layer: &Layer, game_dir: &str, dlss: bool) -> Vec<(&'static str, String)> {
    let Some(id) = crate::paths::title_id(game_dir) else { return Vec::new() };
    let data = layer.data.join(id);
    let read = |name: &str| std::fs::read_to_string(data.join(name)).unwrap_or_default();
    let controls = crate::options::read_text(&crate::options::controls_path(layer));
    f10_changes(&read(WRITTEN), &read("settings.ini"), &read("menu_style.ini"), &controls, dlss)
}

/// The ultra quality switch turned off: the options it put at `ultra` back to the title's own,
/// in the `settings.ini` of `game_dir`'s title (nothing where its id is not known).
pub fn ultra_off(layer: &Layer, game_dir: &str) -> std::io::Result<()> {
    let Some(id) = crate::paths::title_id(game_dir) else { return Ok(()) };
    let ini = layer.data.join(id).join("settings.ini");
    let now = match std::fs::read_to_string(&ini) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let back = ultra_values(false, &now);
    if back.is_empty() { Ok(()) } else { set_ini_values(&ini, &back) }
}

/// The translator's version the shader cache keys on, as `clancy.exe shader-key` says it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShaderKey {
    /// `manifest <baseline>.<epoch>` (the release check's manifest), or `sources <digest>`
    /// (every program keyed on the translator's sources): what the launcher keeps of the last
    /// start (`shaders_seen`).
    pub version: String,
    /// The programs of the release check's corpus.
    pub programs: usize,
    /// The programs whose output changed at each epoch.
    pub changed: Vec<(u32, usize)>,
}

/// What `layer`'s `clancy.exe shader-key` says; `None` where it cannot be asked (an older
/// executable).
pub fn shader_key(layer: &Layer) -> Option<ShaderKey> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(&layer.exe).arg("shader-key").creation_flags(0x0800_0000).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_shader_key(&String::from_utf8_lossy(&out.stdout))
}

/// `clancy.exe shader-key`'s lines (other lines, the D3D12 runtime's among them, passed over).
fn parse_shader_key(text: &str) -> Option<ShaderKey> {
    let mut key = ShaderKey::default();
    for line in text.lines().map(str::trim) {
        if let Some(version) = line.strip_prefix("key ") {
            key.version = version.to_owned();
        } else if let Some(n) = line.strip_prefix("programs ") {
            key.programs = n.parse().ok()?;
        } else if let Some(list) = line.strip_prefix("changed") {
            for pair in list.split_whitespace() {
                let (epoch, n) = pair.split_once(':')?;
                key.changed.push((epoch.parse().ok()?, n.parse().ok()?));
            }
        }
    }
    (!key.version.is_empty()).then_some(key)
}

/// Whether the start after `seen` (the version of the last start, `shaders_seen`; empty before
/// the first) translates enough shaders again to say so: every one where the cache keys on the
/// sources or the manifest's series is another, else those whose output changed at an epoch
/// after the one seen, said where they are at least a twentieth of the corpus (some of the
/// game's ~26,000 programs translated again take seconds, not minutes). A host the release
/// check did not translate for (`clancy shader-manifest`'s profiles) translates everything
/// again whenever the sources change, which this cannot tell.
pub fn shaders_notice(seen: &str, now: &ShaderKey) -> bool {
    if seen == now.version {
        return false;
    }
    let manifest = |v: &str| v.strip_prefix("manifest ")?.split_once('.').map(|(b, e)| (b.to_owned(), e.to_owned()));
    let (Some((base, _)), Some((seen_base, seen_epoch))) = (manifest(&now.version), manifest(seen)) else {
        return true;
    };
    let Ok(seen_epoch) = seen_epoch.parse::<u32>() else { return true };
    if base != seen_base {
        return true;
    }
    let changed: usize = now.changed.iter().filter(|(e, _)| *e > seen_epoch).map(|(_, n)| n).sum();
    changed * 20 >= now.programs.max(1)
}

/// Backups of the saves kept, the newest.
const SAVE_BACKUPS: usize = 5;

/// The title's saves (`data\<title>\saves` and `storage`) copied into
/// `backups\saves-<stamp>` before a start; the oldest beyond [`SAVE_BACKUPS`] removed.
/// Nothing when there are no saves yet. The saves are small (a few MB).
pub fn backup_saves(data: &Path, backups: &Path, stamp: &str) -> std::io::Result<Option<PathBuf>> {
    let to = copy_saves(data, backups, stamp)?;
    if to.is_some() {
        prune_backups(backups)?;
    }
    Ok(to)
}

/// The title's saves (`saves` and `storage` of `data`) copied into `backups\saves-<stamp>`;
/// nothing when there are none.
fn copy_saves(data: &Path, backups: &Path, stamp: &str) -> std::io::Result<Option<PathBuf>> {
    let parts: Vec<&str> = SAVE_PARTS.into_iter().filter(|p| data.join(p).is_dir()).collect();
    if parts.is_empty() {
        return Ok(None);
    }
    let to = backups.join(format!("saves-{stamp}"));
    for p in &parts {
        copy_tree(&data.join(p), &to.join(p))?;
    }
    Ok(Some(to))
}

/// The backups of the saves beyond [`SAVE_BACKUPS`], the oldest, removed.
fn prune_backups(backups: &Path) -> std::io::Result<()> {
    let mut kept: Vec<PathBuf> = std::fs::read_dir(backups)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("saves-")))
        .collect();
    kept.sort();
    while kept.len() > SAVE_BACKUPS {
        let _ = std::fs::remove_dir_all(kept.remove(0));
    }
    Ok(())
}

/// What of a title's data folder is its saves: the saves themselves and its persistent local
/// storage.
const SAVE_PARTS: [&str; 2] = ["saves", "storage"];

/// The folder holding the title's saves (its `saves` folder in it) that a folder picked to
/// import from stands for: a backup (`backups\saves-<stamp>`), a title's data folder, another
/// install (Clancy or a fork: `data\<title>`), its `data` folder, or the `saves` folder itself.
pub fn saves_source(picked: &Path, title: &str) -> Option<PathBuf> {
    let base = match picked.file_name() {
        Some(n) if n.eq_ignore_ascii_case("saves") => picked.parent()?,
        _ => picked,
    };
    [base.to_path_buf(), base.join(title), base.join("data").join(title)].into_iter().find(|c| c.join("saves").is_dir())
}

/// The saves of `from` (a [`saves_source`]) put in place of the title's in `data`, after those
/// are copied into `backups\saves-<stamp>`. Each part goes in whole, copied beside and then
/// renamed over: a merge could keep a container's newer version (the highest wins,
/// `xgamesave`) over the one imported. A part `from` lacks stays as it is. The backups beyond
/// [`SAVE_BACKUPS`] are pruned after the import, since `from` may be one of them. The backup
/// made, if there were saves to keep.
pub fn replace_saves(from: &Path, data: &Path, backups: &Path, stamp: &str) -> std::io::Result<Option<PathBuf>> {
    let kept = copy_saves(data, backups, stamp)?;
    for p in SAVE_PARTS {
        let source = from.join(p);
        if !source.is_dir() {
            continue;
        }
        let new = data.join(format!("{p}.import"));
        if new.exists() {
            std::fs::remove_dir_all(&new)?;
        }
        copy_tree(&source, &new)?;
        let to = data.join(p);
        if to.exists() {
            std::fs::remove_dir_all(&to)?;
        }
        std::fs::rename(&new, &to)?;
    }
    if kept.is_some() {
        prune_backups(backups)?;
    }
    Ok(kept)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let path = e.path();
        if path.is_dir() {
            copy_tree(&path, &to.join(e.file_name()))?;
        } else {
            std::fs::copy(&path, to.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// The frame-rate caps the title's menu (F10) and `settings.ini` take.
const RATE_STEPS: [u32; 5] = [30, 40, 60, 120, 240];
/// The frame-rate caps the launcher offers: any whole number between.
pub const RATE_RANGE: std::ops::RangeInclusive<u32> = 15..=240;

/// The frame-rate cap a settings value asks for, within [`RATE_RANGE`]; 60 for anything else.
pub fn frame_rate(value: &str) -> u32 {
    value.trim().parse::<u32>().ok().filter(|r| RATE_RANGE.contains(r)).unwrap_or(60)
}

/// `values` set in the ini file at `path`, every other line kept: the last line of a key
/// replaced (case ignored), a key with none appended. UTF-8 with no byte-order mark. A file
/// that would not change is not written (one made read-only by hand stays as it is).
pub fn set_ini_values(path: &Path, values: &Values) -> std::io::Result<()> {
    if values.is_empty() {
        return Ok(());
    }
    let old = std::fs::read_to_string(path).ok();
    let mut lines: Vec<String> = old.as_deref().map(|t| t.lines().map(str::to_owned).collect()).unwrap_or_default();
    for (k, v) in values {
        let line = format!("{k} = {v}");
        let at = lines.iter().rposition(|l| {
            let t = l.trim_start();
            t.len() >= k.len() && t[..k.len()].eq_ignore_ascii_case(k) && t[k.len()..].trim_start().starts_with('=')
        });
        match at {
            Some(i) => lines[i] = line,
            None => lines.push(line),
        }
    }
    let mut text = lines.join("\r\n");
    text.push_str("\r\n");
    if old.as_deref() == Some(text.as_str()) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)
}

/// The environment `clancy.exe` starts with, in order (a later name replaces an earlier one, the
/// case of names ignored).
pub fn environment(s: &Settings, layer: &Layer, files_written: bool, stamp: &str) -> Vec<(String, String)> {
    let mut e: Vec<(String, String)> = Vec::new();
    let set = |e: &mut Vec<(String, String)>, k: &str, v: String| {
        e.retain(|(n, _)| !n.eq_ignore_ascii_case(k));
        e.push((k.to_owned(), v));
    };
    let bin = &layer.bin;
    set(&mut e, "CLANCY_GAME_DIR", s.get("game_dir").trim().to_owned());
    set(&mut e, "CLANCY_DATA_DIR", layer.data.display().to_string());
    set(&mut e, "CLANCY_CACHE_DIR", crate::paths::cache_dir(&layer.home, s.get("cache_dir")).display().to_string());
    if let Some(r) = &layer.replace {
        set(&mut e, "CLANCY_SHADER_REPLACE", r.display().to_string());
    }
    if s.on("skip_intro") {
        set(&mut e, "CLANCY_SKIP_INTRO", "1".into());
    }
    if s.get("window_mode") == "fullscreen" {
        set(&mut e, "CLANCY_DISPLAY_MODE", "fullscreen".into());
    }
    if s.on("screen_size") {
        set(&mut e, "CLANCY_DISPLAY_SIZE", "host".into());
    }
    if has_dlss(Some(layer)) {
        set(&mut e, "CLANCY_DLSS_PATH", bin.join("dlss").display().to_string());
    }
    // Intel's frame generation is a swap chain of its own, asked for by variable; the game's
    // own frame generation stays off with it (`frame_generation`'s `_` arm).
    if let Some(factor) = xess_factor(s.get("frame_generation"))
        && has_xess(Some(layer))
    {
        set(&mut e, "CLANCY_XESS_FG", factor.into());
        set(&mut e, "CLANCY_XESS_PATH", bin.join("xess").display().to_string());
    }
    if let Some(size) = resolution_variable(s.get("resolution"), s.get("monitor")) {
        set(&mut e, "CLANCY_RESOLUTION", size);
    }
    // The monitor the game is shown on, where it is not the primary (`clancy_gpu` `monitor`).
    if s.get("monitor") != "primary" && !s.get("monitor").is_empty() {
        set(&mut e, "CLANCY_MONITOR", s.get("monitor").into());
    }
    if has_fsr(Some(layer)) {
        set(&mut e, "CLANCY_FSR_PATH", bin.join("fsr").display().to_string());
        match s.get("fsr_version") {
            "3.1" => set(&mut e, "CLANCY_FSR_VERSION", "3".into()),
            v @ ("4-int8-lite" | "4-int8-rdna2" | "4-int8") => set(&mut e, "CLANCY_FSR_VERSION", v.into()),
            _ => {}
        }
    }
    // Off by default in the layer, asked for on the Graphics page: a 16x anisotropy floor for the
    // game's anisotropic samplers, and texture distance 1.5 (the layer gives it only on AMD cards
    // of 11 GB or more).
    if s.on("anisotropy") {
        set(&mut e, "CLANCY_ANISOTROPY", "16".into());
    }
    if s.on("amd_texture_distance") {
        set(&mut e, "CLANCY_AMD_TEXTURE_DISTANCE", "1".into());
    }
    if !files_written {
        // No title id to find the game's files by: the choices as variables.
        let (file, menu) = menu_choices(s, Some(layer));
        let names = [
            ("language", "CLANCY_LANGUAGE"),
            ("resolution", "CLANCY_RESOLUTION"),
            ("upscaler", "CLANCY_UPSCALER"),
            ("frame_rate", "CLANCY_FRAME_RATE"),
            ("output", "CLANCY_HDR"),
            ("upscaler_sharpening", "CLANCY_SHARPENING"),
            ("exposure", "CLANCY_EXPOSURE"),
            ("frame_generation", "CLANCY_FRAME_GENERATION"),
            ("frame_generator", "CLANCY_FRAME_GENERATOR"),
            ("texture_detail", "CLANCY_TEXTURE_DETAIL"),
            ("first_person", "CLANCY_FIRST_PERSON"),
            ("display_mode", "CLANCY_DISPLAY_MODE"),
            ("prompts", "CLANCY_PROMPTS"),
            ("controls", "CLANCY_CONTROLS"),
            ("ds_triggers", "CLANCY_DS_TRIGGERS"),
            ("perf_overlay", "CLANCY_PERF_OVERLAY"),
        ];
        for (k, v) in file.iter().chain(menu.iter()) {
            if *k == "upscaler_mode" {
                let scale = match v.as_str() {
                    "native" => "1",
                    "quality" => "0.667",
                    "balanced" => "0.58",
                    "performance" => "0.5",
                    "ultra quality" => "0.77",
                    "ultra performance" => "0.333",
                    _ => continue,
                };
                set(&mut e, "CLANCY_UPSCALER_SCALE", scale.into());
                continue;
            }
            if v != "default"
                && let Some((_, name)) = names.iter().find(|(n, _)| n == k)
            {
                set(&mut e, name, v.clone());
            }
        }
    }
    // With the game's files written, the mouse is in controls.ini ([`controls_choices`]).
    if !files_written && s.get("mouse_sens") != "1.0" {
        set(&mut e, "CLANCY_MOUSE_SENS", s.get("mouse_sens").into());
    }
    if !files_written && s.on("invert_y") {
        set(&mut e, "CLANCY_MOUSE_INVERT_Y", "1".into());
    }
    match s.get("audio_lock") {
        "on" => set(&mut e, "CLANCY_AUDIO_LOCK", "1".into()),
        "off" => set(&mut e, "CLANCY_AUDIO_LOCK", "0".into()),
        _ => {}
    }
    // The weather fix (experimental, off by default): asked for here, else F10 and settings.ini decide.
    if s.on("weather_fix") {
        set(&mut e, "CLANCY_WEATHER_FIX", "1".into());
    }
    // Opacity micromaps: on by default where the card has ray tracing tier 1.2 (the layer checks
    // it and leaves them off below it); the switch turned off asks them off.
    if !s.on("rt_omm") {
        set(&mut e, "CLANCY_RT_OMM", "0".into());
    }
    // A cap between the menu's steps (45, 50, 75...): the variable takes any whole number.
    let rate = frame_rate(s.get("frame_rate"));
    if !RATE_STEPS.contains(&rate) {
        set(&mut e, "CLANCY_FRAME_RATE", rate.to_string());
    }
    // Nintendo and other pads through SDL3 (its own folder, so that it is read only when asked
    // for: with it the DualSense's trigger effects and light bar are not sent).
    if s.on("sdl_pads") && has_sdl(Some(layer)) {
        set(&mut e, "CLANCY_SDL_PATH", bin.join("sdl").display().to_string());
    }
    // An older DLSS upscaler, picked on the Graphics page and fetched: NGX's folder is its own
    // (the newest frame generation is beside it). The convolutional model (3.x) has no preset M:
    // its own default is asked.
    let version = s.get("dlss_version");
    if version != "newest"
        && let Some(dir) = dlss_older_dir(Some(layer), version)
    {
        set(&mut e, "CLANCY_DLSS_PATH", dir.display().to_string());
        if version.starts_with("3.") {
            set(&mut e, "CLANCY_DLSS_PRESET", "0".into());
        }
    }
    // Native keyboard and mouse controls in the game's folder: they answer the keys, so the
    // layer's own keyboard and mouse to controller mapping is off (the pads stay).
    if native_keys_active(s) {
        set(&mut e, "CLANCY_CONTROLS", "pad".into());
    }
    if s.on("even_pacing") {
        set(&mut e, "CLANCY_EVEN_PACING", "1".into());
    }
    if s.on("metrics") {
        set(&mut e, "CLANCY_METRICS", layer.home.join("logs").join(format!("metrics-{stamp}.csv")).display().to_string());
    }
    if s.on("pipelines_all") {
        set(&mut e, "CLANCY_PIPELINES_ALL", "1".into());
    }
    // The process above the desktop's other programs, and its presenting thread in Windows'
    // Games task (Advanced; off until measured).
    if s.on("priority") {
        set(&mut e, "CLANCY_PRIORITY", "above_normal".into());
    }
    if s.on("mmcss") {
        set(&mut e, "CLANCY_MMCSS", "1".into());
    }
    if s.get("pipeline_wait") != "off" {
        set(&mut e, "CLANCY_PIPELINE_WAIT_MS", s.get("pipeline_wait").into());
    }
    // The Mods page's switch: no mod of the mods folders loaded (`clancy.exe`'s `load_mods`).
    if !s.on("mods") {
        set(&mut e, "CLANCY_NO_MODS", "1".into());
    }
    let mut store_owned: Vec<String> = Vec::new();
    if s.on("store_ultimate") {
        store_owned.push(STORE_ID_ULTIMATE_EDITION.to_owned());
    }
    if s.on("store_vice_city") {
        store_owned.push(STORE_ID_VICE_CITY_PACK.to_owned());
    }
    for id in s.get("store_owned").split(',').map(str::trim).filter(|id| !id.is_empty()) {
        if !store_owned.iter().any(|existing| existing == id) {
            store_owned.push(id.to_owned());
        }
    }
    if !store_owned.is_empty() {
        set(&mut e, "CLANCY_OWNED", store_owned.join(","));
    }
    for piece in s.get("extra").split(';') {
        let Some((name, value)) = piece.split_once('=') else { continue };
        let name = name.trim();
        let ok = name.len() > 7
            && name[..7].eq_ignore_ascii_case("CLANCY_")
            && name[7..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if ok {
            set(&mut e, &name.to_ascii_uppercase(), value.trim().to_owned());
        }
    }
    e
}

/// The game's command line after `clancy.exe`.
pub fn arguments(s: &Settings) -> Vec<String> {
    let mut a = vec![
        "run".to_owned(),
        Path::new(s.get("game_dir").trim()).join(GAME_EXE).display().to_string(),
        "--execute".to_owned(),
        "--console".to_owned(),
        s.get("console").to_owned(),
    ];
    if let Some(mb) = stream_budget(s.get("stream_budget")) {
        a.push("--stream-budget".to_owned());
        a.push(mb.to_string());
    }
    a
}

/// The stream budget a settings value asks for: any number of megabytes from 2000 to 16000 (the
/// picker's 2000, 2500 and 3000, or one typed into the settings file, as 2800 in #129, which was
/// dropped before); `default` and anything else leave the automatic budget. Lower budgets are not
/// passed: they starve the title's scripted prestreams into its own stop (0x80000003 at
/// +0x2279daa, #95, #17 at 1500).
fn stream_budget(value: &str) -> Option<u32> {
    value.trim().parse::<u32>().ok().filter(|mb| (2000..=16000).contains(mb))
}

/// Writes the game's files (where the title id is known) and starts `clancy.exe` with the
/// environment, its output into `logs\play.log` and `logs\play-out.log`, no console window.
/// Starts the game with the choices `s`. Ok: the game's settings files that could not be
/// written, each with why (none: all were); the game starts with those as they were.
pub fn start(s: &Settings, layer: &Layer) -> anyhow::Result<Vec<String>> {
    launch(s, layer, false).map(|(unwritten, _)| unwritten)
}

/// Starts the game only to make its shaders (`CLANCY_PRELOAD=1`): it makes every pipeline the
/// list of earlier games names, writes them to the shader cache and leaves before any input, so
/// that the next game is not held compiling them (after a driver update, say). Its output goes
/// to `logs\prepare.log` and `logs\prepare-out.log`, the last game's logs kept.
pub fn prepare(s: &Settings, layer: &Layer) -> anyhow::Result<std::process::Child> {
    launch(s, layer, true).map(|(_, child)| child)
}

/// Whether earlier games left a list of pipelines for [`prepare`] to make.
pub fn has_pipeline_list(s: &Settings, layer: &Layer) -> bool {
    let list = crate::paths::cache_dir(&layer.home, s.get("cache_dir")).join("pipelines").join("created-pipelines.bin");
    std::fs::metadata(list).is_ok_and(|m| m.len() > 0)
}

/// Whether the native keyboard and mouse controls are asked for and set up in the game's folder.
pub fn native_keys_active(s: &Settings) -> bool {
    let game = s.get("game_dir").trim();
    s.on("native_keys") && !game.is_empty() && crate::nativekeys::installed(Path::new(game))
}

fn launch(s: &Settings, layer: &Layer, preload: bool) -> anyhow::Result<(Vec<String>, std::process::Child)> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut unwritten = Vec::new();
    for d in ["data", "cache", "logs"] {
        std::fs::create_dir_all(layer.home.join(d))?;
    }
    std::fs::create_dir_all(&layer.data)?;
    let id = crate::paths::title_id(s.get("game_dir"));
    if let Some(id) = &id {
        let (file, menu) = menu_choices(s, Some(layer));
        let data = layer.data.join(id);
        // The saves as they are before this start (a save cut short, a script gone wrong).
        if s.on("save_backup")
            && let Err(e) = backup_saves(&data, &layer.home.join("backups"), &crate::paths::stamp_now())
        {
            eprintln!("saves not backed up: {e}");
        }
        let ini = data.join("settings.ini");
        let mut file = file;
        // Ultra only while the switch is on: turned off, [`ultra_off`] put the options back once,
        // so that a level chosen on the Game options page (or in F10) stays.
        if s.on("quality_ultra") {
            file.extend(ultra_values(true, ""));
        }
        // Only what the launcher's pages changed since the last Play (or what the file lacks):
        // a change made in F10 since then stays.
        let menu_ini = data.join("menu_style.ini");
        let kept = data.join(WRITTEN);
        let before = std::fs::read_to_string(&kept).unwrap_or_default();
        let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        // The mouse as F10 keeps it, in controls.ini (a variable would fix F10's rows).
        let controls_ini = crate::options::controls_path(layer);
        let controls = controls_choices(s);
        // A file that cannot be written (made read-only by hand, #569) does not stop the Play: the
        // game takes it as it is, and the record is left as it was, so the next Play tries again.
        let wrote = [
            ("settings.ini", set_ini_values(&ini, &to_write("settings", &file, &before, &read(&ini)))),
            ("menu_style.ini", set_ini_values(&menu_ini, &to_write("menu", &menu, &before, &read(&menu_ini)))),
            (
                "controls.ini",
                crate::options::set_values(&controls_ini, &to_write("controls", &controls, &before, &crate::options::read_text(&controls_ini))),
            ),
        ];
        for (name, r) in wrote {
            if let Err(e) = r {
                eprintln!("{name} not written, the game takes it as it is: {e}");
                unwritten.push(format!("{name} ({e})"));
            }
        }
        if unwritten.is_empty() {
            std::fs::write(&kept, written_text(&file, &menu, &controls))?;
        }
    }
    let mut env = environment(s, layer, id.is_some(), &crate::paths::stamp_now());
    if preload {
        env.retain(|(k, _)| k != "CLANCY_PRELOAD");
        env.push(("CLANCY_PRELOAD".to_owned(), "1".to_owned()));
    }
    let logs = layer.home.join("logs");
    let name = if preload { "prepare" } else { "play" };
    let err = std::fs::File::create(logs.join(format!("{name}.log")))?;
    let out = std::fs::File::create(logs.join(format!("{name}-out.log")))?;
    let mut cmd = std::process::Command::new(&layer.exe);
    cmd.args(arguments(s)).current_dir(&layer.home).stdout(out).stderr(err).creation_flags(CREATE_NO_WINDOW);
    // The launcher's own CLANCY_* variables are not passed on: only what it sets.
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().to_ascii_uppercase().starts_with("CLANCY_") {
            cmd.env_remove(&k);
        }
    }
    for (k, v) in &env {
        cmd.env(k, v);
    }
    let child = cmd.spawn()?;
    Ok((unwritten, child))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shader_notice_follows_the_programs_translated_again() {
        let out = "D3D12 runtime: asking Windows for SDK version 616\nkey manifest 0123abcd.3\nprograms 1000\nchanged 1:400 2:10 3:60\n";
        let now = parse_shader_key(out).expect("read");
        assert_eq!(now.version, "manifest 0123abcd.3");
        assert_eq!((now.programs, now.changed.clone()), (1000, vec![(1, 400), (2, 10), (3, 60)]));
        // The first start, and the first after a launcher of the constant (1.7.5 and before).
        assert!(shaders_notice("", &now));
        assert!(shaders_notice("1.7.3", &now));
        // Seen already.
        assert!(!shaders_notice("manifest 0123abcd.3", &now));
        // From epoch 2: 60 of 1,000 changed (a twentieth is 50).
        assert!(shaders_notice("manifest 0123abcd.2", &now));
        // From epoch 2 with only 10 at epoch 3: too few to say.
        let few = ShaderKey { changed: vec![(1, 400), (3, 10)], ..now.clone() };
        assert!(!shaders_notice("manifest 0123abcd.2", &few));
        // Another series: everything again.
        assert!(shaders_notice("manifest ffffffff.3", &few));
        // Keyed on the sources: each other build translates everything again.
        let sources = parse_shader_key("key sources 290cb6fb8c87a80d\n").expect("read");
        assert!(shaders_notice("manifest 0123abcd.3", &sources));
        assert!(!shaders_notice("sources 290cb6fb8c87a80d", &sources));
        // No key line: nothing known.
        assert_eq!(parse_shader_key("D3D12 runtime\n"), None);
    }

    #[test]
    fn fullscreen_with_hdr_in_the_settings_file_is_told_and_nothing_else() {
        let mut s = Settings::default();
        let on = "[picture]\r\nvsync = on\r\nhdr = on\r\n";
        let off = "hdr = off\r\n; hdr = on\r\n";
        s.set("window_mode", "fullscreen");
        assert!(fullscreen_with_hdr(&s, on));
        assert!(!fullscreen_with_hdr(&s, off));
        assert!(!fullscreen_with_hdr(&s, "vsync = on\r\n"));
        assert!(!fullscreen_with_hdr(&s, ""));
        for mode in ["borderless", "windowed"] {
            s.set("window_mode", mode);
            assert!(!fullscreen_with_hdr(&s, on), "{mode}");
        }
    }

    #[test]
    fn a_play_writes_only_what_the_launcher_changed_or_the_file_lacks() {
        let file: Values = vec![("upscaler", "fsr".into()), ("vsync", "off".into()), ("exposure", "default".into())];
        let menu: Values = vec![("prompts", "auto".into())];
        // The first Play: everything.
        assert_eq!(to_write("settings", &file, "", ""), file);
        let before = written_text(&file, &menu, &Vec::new());
        // F10 changed vsync since: kept; the launcher changed the upscaler: written.
        let now = "[picture]\r\nupscaler = fsr\r\nvsync = on\r\nexposure = default\r\n";
        let mut next = file.clone();
        next[0].1 = "dlss".into();
        assert_eq!(to_write("settings", &next, &before, now), vec![("upscaler", "dlss".to_owned())]);
        // A line gone from the file: written again.
        assert_eq!(to_write("settings", &file, &before, "vsync = on\r\n"), vec![("upscaler", "fsr".to_owned()), ("exposure", "default".to_owned())]);
        // The menu's file apart from the settings file.
        assert!(to_write("menu", &menu, &before, "prompts = xbox\r\n").is_empty());
        assert_eq!(to_write("menu", &menu, "", "prompts = xbox\r\n"), menu);
    }

    #[test]
    fn what_f10_changed_since_the_last_play_comes_back_to_the_launcher() {
        let file: Values = vec![
            ("upscaler", "fsr".into()),
            ("upscaler_mode", "native".into()),
            ("frame_generation", "off".into()),
            ("vsync", "off".into()),
            ("language", "default".into()),
        ];
        let menu: Values = vec![("prompts", "auto".into()), ("output", "0".into())];
        let before = written_text(&file, &menu, &Vec::new());
        let same = "upscaler = fsr\nupscaler_mode = native\nframe_generation = off\nvsync = off\nlanguage = default\n";
        // Nothing changed; and no record: nothing known.
        assert!(f10_changes(&before, same, "prompts = auto\noutput = 0\n", "", true).is_empty());
        assert!(f10_changes("", "vsync = on\n", "", "", true).is_empty());
        // F10 changed these since.
        let settings = "upscaler = dlss\nupscaler_mode = quality\nframe_generation = 2x\nframe_generator = dlss\nvsync = on\nlanguage = pt-BR\n";
        let got = f10_changes(&before, settings, "prompts = playstation\noutput = 1\n", "", true);
        for want in [
            ("vsync", "on"),
            ("language", "pt-BR"),
            ("upscaler", "dlss quality"),
            ("frame_generation", "dlss 2x"),
            ("prompts", "ps5"),
            ("hdr", "on"),
        ] {
            assert!(got.contains(&(want.0, want.1.to_owned())), "{want:?} in {got:?}");
        }
        // No DLSS here: a DLSS choice is not taken.
        let got = f10_changes(&before, settings, "", "", false);
        assert!(!got.iter().any(|(k, _)| *k == "upscaler" || *k == "frame_generation"), "{got:?}");
        // The upscaler off: the game's TAA.
        let got = f10_changes(&before, &same.replace("upscaler = fsr", "upscaler = off"), "", "", true);
        assert_eq!(got, vec![("upscaler", "game taa".to_owned())]);
        // The mouse, from controls.ini.
        let mut s = Settings::default();
        s.set("mouse_sens", "2.0");
        let controls = controls_choices(&s);
        assert_eq!(controls, vec![("sensitivity", "2".to_owned()), ("invert_y", "0".to_owned())]);
        let before = written_text(&file, &menu, &controls);
        let got = f10_changes(&before, "", "", "; keys\r\nsensitivity = 0.75\r\ninvert_y = 1\r\n", true);
        assert_eq!(got, vec![("mouse_sens", "0.75".to_owned()), ("invert_y", "on".to_owned())]);
    }

    #[test]
    fn a_stream_budget_is_any_number_from_2000_to_16000() {
        assert_eq!(super::stream_budget("2800"), Some(2800));
        assert_eq!(super::stream_budget(" 3000 "), Some(3000));
        assert_eq!(super::stream_budget("2000"), Some(2000));
        assert_eq!(super::stream_budget("1500"), None);
        assert_eq!(super::stream_budget("default"), None);
        assert_eq!(super::stream_budget("20000"), None);
    }
    use std::path::PathBuf;

    fn layer_in(dir: &Path, fsr: bool, dlss: bool) -> Layer {
        let bin = dir.join("bin");
        if fsr {
            std::fs::create_dir_all(bin.join("fsr")).unwrap();
            std::fs::write(bin.join("fsr").join("amd_fidelityfx_loader_dx12.dll"), b"x").unwrap();
        }
        if dlss {
            std::fs::create_dir_all(bin.join("dlss")).unwrap();
            std::fs::write(bin.join("dlss").join("nvngx_dlss.dll"), b"x").unwrap();
        }
        Layer { exe: bin.join("clancy.exe"), bin, replace: None, home: dir.to_path_buf(), data: dir.join("data") }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("clancy-play-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn an_older_dlss_is_asked_only_once_it_is_here() {
        let d = scratch("dlss-older");
        let layer = layer_in(&d, false, true);
        let mut s = Settings::default();
        let get = |e: &[(String, String)], k: &str| e.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        // The newest: `bin\dlss`.
        let newest = Some(layer.bin.join("dlss").display().to_string());
        let e = environment(&s, &layer, true, "20260101-000000");
        assert_eq!(get(&e, "CLANCY_DLSS_PATH"), newest);
        // An older one picked but not fetched: still the newest.
        s.set("dlss_version", "3.7.20");
        assert_eq!(get(&environment(&s, &layer, true, "20260101-000000"), "CLANCY_DLSS_PATH"), newest);
        // Fetched: its folder, and NGX's default preset for the convolutional model.
        let dir = layer.bin.join("dlss-3.7.20");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("nvngx_dlss.dll"), b"x").unwrap();
        let e = environment(&s, &layer, true, "20260101-000000");
        assert_eq!(get(&e, "CLANCY_DLSS_PATH"), Some(dir.display().to_string()));
        assert_eq!(get(&e, "CLANCY_DLSS_PRESET").as_deref(), Some("0"));
        // 310.5.3 has preset M: only the folder.
        let dir = layer.bin.join("dlss-310.5.3");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("nvngx_dlss.dll"), b"x").unwrap();
        s.set("dlss_version", "310.5.3");
        let e = environment(&s, &layer, true, "20260101-000000");
        assert_eq!(get(&e, "CLANCY_DLSS_PATH"), Some(dir.display().to_string()));
        assert_eq!(get(&e, "CLANCY_DLSS_PRESET"), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_size_off_the_games_list_goes_by_variable_only() {
        assert_eq!(resolution_of("default", "primary"), None);
        assert_eq!(resolution_variable("2560x1440", "primary"), None);
        assert_eq!(resolution_variable("2560x1600", "primary").as_deref(), Some("2560x1600"));
        assert!(system::fits_output(5120, 2160) && !system::fits_output(1024, 768) && !system::fits_output(2561, 1440));
    }

    #[test]
    fn the_ultra_upscaler_modes_keep_the_upscaler_on() {
        for by in ["dlss", "fsr"] {
            for mode in ["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"] {
                assert_eq!(mode_of(&format!("{by} {mode}"), &format!("{by} ")), Some(mode), "{by} {mode}");
            }
        }
        assert_eq!(mode_of("fsr nonsense", "fsr "), None);
    }

    #[test]
    fn ultra_quality_sets_every_option_and_takes_back_only_its_own() {
        let on = ultra_values(true, "");
        assert_eq!(on.len(), ULTRA_KEYS.len());
        assert!(on.iter().all(|(_, v)| v == "ultra"));
        let now = "[untested]\r\ntree_quality = ultra\r\nwater_quality = high\r\nmirror_quality = default\r\n";
        assert_eq!(ultra_values(false, now), vec![("tree_quality", "default".to_owned())]);
        assert!(ultra_values(false, "").is_empty());
    }

    #[test]
    fn saves_are_imported_whole_after_the_ones_here_are_backed_up() {
        let d = std::env::temp_dir().join(format!("clancy-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let write = |p: PathBuf, text: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        // Another install, and the saves here (a container's newer version than the import's).
        let other = d.join("other");
        write(other.join("data").join("7952987A").join("saves").join("c").join("v1").join("0"), "theirs");
        write(other.join("data").join("7952987A").join("storage").join("s"), "their storage");
        let data = d.join("home").join("data").join("7952987A");
        write(data.join("saves").join("c").join("v2").join("0"), "ours");
        write(data.join("storage").join("s"), "our storage");
        write(data.join("settings.ini"), "kept");
        // Found from the install, its data folder, the title's folder and its saves folder.
        let from = other.join("data").join("7952987A");
        for picked in [other.clone(), other.join("data"), from.clone(), from.join("saves")] {
            assert_eq!(saves_source(&picked, "7952987A").as_deref(), Some(from.as_path()), "{picked:?}");
        }
        assert_eq!(saves_source(&d, "7952987A"), None);
        let backups = d.join("home").join("backups");
        let kept = replace_saves(&from, &data, &backups, "1").unwrap().unwrap();
        // The import whole: our newer version gone, theirs alone; the settings untouched.
        assert!(!data.join("saves").join("c").join("v2").exists());
        assert_eq!(std::fs::read_to_string(data.join("saves").join("c").join("v1").join("0")).unwrap(), "theirs");
        assert_eq!(std::fs::read_to_string(data.join("storage").join("s")).unwrap(), "their storage");
        assert_eq!(std::fs::read_to_string(data.join("settings.ini")).unwrap(), "kept");
        assert!(!data.join("saves.import").exists());
        // Ours backed up, and found again there to go back to.
        assert_eq!(std::fs::read_to_string(kept.join("saves").join("c").join("v2").join("0")).unwrap(), "ours");
        assert_eq!(saves_source(&kept, "7952987A").as_deref(), Some(kept.as_path()));
        replace_saves(&kept, &data, &backups, "2").unwrap();
        assert_eq!(std::fs::read_to_string(data.join("saves").join("c").join("v2").join("0")).unwrap(), "ours");
        assert!(!data.join("saves").join("c").join("v1").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn saves_are_backed_up_and_only_the_newest_five_kept() {
        let d = scratch("backup");
        let data = d.join("data");
        std::fs::create_dir_all(data.join("saves").join("a")).unwrap();
        std::fs::write(data.join("saves").join("a").join("x.bin"), b"save").unwrap();
        let backups = d.join("backups");
        assert_eq!(backup_saves(&d.join("none"), &backups, "0").unwrap(), None);
        for i in 0..7 {
            let to = backup_saves(&data, &backups, &format!("2026121{i}")).unwrap().unwrap();
            assert_eq!(std::fs::read(to.join("saves").join("a").join("x.bin")).unwrap(), b"save");
        }
        let left: Vec<_> = std::fs::read_dir(&backups).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left.len(), 5);
        assert!(!left.contains(&"saves-20261210".to_owned()) && left.contains(&"saves-20261216".to_owned()));
    }

    #[test]
    fn native_upscaling_as_series_s_is_quality() {
        // 1.9: native as Series S, made quality only after it stopped the game at boot.
        assert_eq!(upscaler_for_console("dlss native", true, false), "dlss native");
        assert_eq!(upscaler_for_console("fsr native", true, true), "fsr quality");
        assert_eq!(upscaler_for_console("dlss native", true, true), "dlss quality");
        assert_eq!(upscaler_for_console("fsr native", false, true), "fsr native");
        assert_eq!(upscaler_for_console("dlss balanced", true, true), "dlss balanced");
        assert_eq!(upscaler_for_console("game taa", true, true), "game taa");
    }

    #[test]
    fn a_frame_rate_between_the_menu_steps_is_a_variable() {
        assert_eq!(frame_rate("45"), 45);
        assert_eq!(frame_rate(" 60 "), 60);
        assert_eq!(frame_rate("15"), 15);
        assert_eq!(frame_rate("14"), 60);
        assert_eq!(frame_rate("241"), 60);
        assert_eq!(frame_rate("x"), 60);
        let mut s = Settings::default();
        s.set("frame_rate", "45");
        assert!(menu_choices(&s, None).0.contains(&("frame_rate", "default".to_owned())));
        s.set("frame_rate", "40");
        assert!(menu_choices(&s, None).0.contains(&("frame_rate", "40".to_owned())));
    }

    #[test]
    fn exposure_goes_to_the_nearest_menu_step() {
        assert_eq!(exposure("0"), "default");
        assert_eq!(exposure("0.1"), "default");
        assert_eq!(exposure("0.3"), "+0.25");
        assert_eq!(exposure("1.2"), "+1.0");
        assert_eq!(exposure("-2.0"), "-2.0");
        assert_eq!(exposure("0.6"), "+0.5");
    }

    #[test]
    fn dlss_on_another_card_is_the_same_fsr_mode_unless_optiscaler_answers() {
        let d = scratch("dlss-amd");
        let layer = layer_in(&d, true, true);
        let mut s = Settings::default();
        s.set("upscaler", "dlss performance");
        let chosen = |nvidia: bool| {
            let (file, _) = menu_choices_on(&s, Some(&layer), nvidia);
            let get = |k: &str| file.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone()).unwrap_or_default();
            (get("upscaler"), get("upscaler_mode"))
        };
        assert_eq!(chosen(true), ("dlss".to_owned(), "performance".to_owned()));
        assert_eq!(chosen(false), ("fsr".to_owned(), "performance".to_owned()));
        std::fs::write(layer.bin.join("dxgi.dll"), b"optiscaler").unwrap();
        assert_eq!(chosen(false), ("dlss".to_owned(), "performance".to_owned()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dlss_without_its_dll_is_the_same_fsr_mode_and_no_fsr_is_off() {
        let d = scratch("dlss");
        let mut s = Settings::default();
        s.set("upscaler", "dlss quality");
        s.set("frame_generation", "mvfg 3x");
        let (file, _) = menu_choices_on(&s, Some(&layer_in(&d, true, false)), true);
        let get = |k: &str| file.iter().find(|(n, _)| *n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("upscaler"), Some("fsr"));
        assert_eq!(get("upscaler_mode"), Some("quality"));
        assert_eq!(get("frame_generator"), Some("mvfg"));
        assert_eq!(get("frame_generation"), Some("3x"));
        let d2 = scratch("nofsr");
        let (file, menu) = menu_choices_on(&s, Some(&layer_in(&d2, false, false)), true);
        assert!(file.contains(&("upscaler", "off".into())));
        assert!(file.contains(&("frame_generation", "off".into())));
        assert!(menu.contains(&("display_mode", "borderless".into())));
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&d2);
    }

    #[test]
    fn ini_values_replace_the_last_line_of_a_key_and_keep_the_rest() {
        let d = scratch("ini");
        let p = d.join("x").join("settings.ini");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "keep = 1\nResolution = a\nresolution = b\n").unwrap();
        set_ini_values(&p, &vec![("resolution", "2560x1440".into()), ("hdr", "1".into())]).unwrap();
        let t = std::fs::read_to_string(&p).unwrap();
        assert_eq!(t, "keep = 1\r\nResolution = a\r\nresolution = 2560x1440\r\nhdr = 1\r\n");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_read_only_ini_that_would_not_change_is_not_written() {
        let d = scratch("readonly");
        let p = d.join("settings.ini");
        std::fs::write(&p, "pom_quality = ultra\r\nvsync = 1\r\n").unwrap();
        let mut perm = std::fs::metadata(&p).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&p, perm.clone()).unwrap();
        // Nothing to write, or the same values: no write, so no error.
        assert!(set_ini_values(&p, &Vec::new()).is_ok());
        assert!(set_ini_values(&p, &vec![("vsync", "1".into())]).is_ok());
        assert!(crate::options::set_values(&p, &[("vsync", "1".into())]).is_ok());
        // A change: the write is refused, and the file is as it was.
        assert!(set_ini_values(&p, &vec![("vsync", "0".into())]).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "pom_quality = ultra\r\nvsync = 1\r\n");
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&p, perm).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn intel_frame_generation_is_asked_for_by_variable_once_got() {
        let d = scratch("xess");
        let mut s = Settings::default();
        s.set("frame_generation", "xess 3x");
        // Not got: nothing asked of the layer, and the game's own frame generation is off.
        let e = environment(&s, &layer_in(&d, true, false), true, "20260101-000000");
        assert!(!e.iter().any(|(n, _)| n == "CLANCY_XESS_FG"));
        let mut file = Values::new();
        frame_generation(&mut file, s.get("frame_generation"));
        assert_eq!(file, vec![("frame_generation", "off".to_owned())]);
        // Got: its multiplier and its folder.
        let xess = d.join("bin").join("xess");
        std::fs::create_dir_all(&xess).unwrap();
        std::fs::write(xess.join("libxess_fg.dll"), b"x").unwrap();
        std::fs::write(xess.join("libxell.dll"), b"x").unwrap();
        let e = environment(&s, &layer_in(&d, true, false), true, "20260101-000000");
        let get = |k: &str| e.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("CLANCY_XESS_FG"), Some("3"));
        assert_eq!(get("CLANCY_XESS_PATH"), Some(xess.display().to_string().as_str()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_report_names_the_upscaler_and_the_frame_generation_a_game_ran_with() {
        let d = scratch("stack");
        let layer = layer_in(&d, true, true);
        let mut s = Settings::default();
        // FSR, no frame generation; the version the log of the last run says.
        s.set("upscaler", "fsr quality");
        let log = "FSR: the title's upscaler context made flags=0x29 headers=\"4.1.1\" runs=\"4.1.2\"\n";
        let stack = stack_of(&s, Some(&layer), false, log);
        assert_eq!((stack.upscaler.as_str(), stack.frame_generation.as_str()), ("FSR 4.1.2 quality", "off"));
        // Without the log, FSR's version is what the choice says, or none.
        assert_eq!(stack_of(&s, Some(&layer), false, "").upscaler, "FSR quality");
        s.set("fsr_version", "3.1");
        assert_eq!(stack_of(&s, Some(&layer), false, "").upscaler, "FSR 3.1 quality");
        // Intel's frame generation: asked for and got, with its version; not got, off.
        s.set("frame_generation", "xess 2x");
        assert_eq!(stack_of(&s, Some(&layer), false, "").frame_generation, "off");
        let xess = layer.bin.join("xess");
        std::fs::create_dir_all(&xess).unwrap();
        std::fs::write(xess.join("libxess_fg.dll"), b"x").unwrap();
        std::fs::write(xess.join("libxell.dll"), b"x").unwrap();
        let log = "XeSS frame generation: its swap chain presents version=\"1.3.1\" asked=2 most=2 multiplier=2\n";
        assert_eq!(stack_of(&s, Some(&layer), false, log).frame_generation, "XeSS 2x (1.3.1)");
        assert_eq!(stack_of(&s, Some(&layer), false, "").frame_generation, "XeSS 2x");
        // DLSS and its frame generation on an NVIDIA card; with no DLSS to answer, FSR (and its generator).
        s.set("upscaler", "dlss balanced");
        s.set("frame_generation", "mvfg 3x");
        let stack = stack_of(&s, Some(&layer), true, "");
        assert_eq!((stack.upscaler.as_str(), stack.frame_generation.as_str()), (format!("DLSS {} balanced", crate::deps::DLSS_VERSION).as_str(), "MVFG 3x"));
        assert_eq!(stack_of(&s, Some(&layer), false, "").upscaler, "FSR 3.1 balanced");
        s.set("frame_generation", "fsr 2x");
        let log = "FSR frame generation: context made picture=1920x1080 version=3.1.6 card_memory_mb=95\n";
        assert_eq!(stack_of(&s, Some(&layer), false, log).frame_generation, "FSR 2x (3.1.6)");
        // The game's own upscaler: off, and no frame generation with it.
        s.set("upscaler", "game taa");
        let stack = stack_of(&s, Some(&layer), false, log);
        assert_eq!((stack.upscaler.as_str(), stack.frame_generation.as_str()), ("off (the game's own)", "off"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_weather_fix_is_asked_for_only_when_turned_on() {
        let d = scratch("weather");
        let mut s = Settings::default();
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        assert!(!e.iter().any(|(n, _)| n == "CLANCY_WEATHER_FIX"));
        s.set("weather_fix", "on");
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        assert!(e.iter().any(|(n, v)| n == "CLANCY_WEATHER_FIX" && v == "1"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn anisotropy_and_amd_texture_distance_are_asked_for_only_when_turned_on() {
        let d = scratch("aniso");
        let mut s = Settings::default();
        assert_eq!((s.get("anisotropy"), s.get("amd_texture_distance")), ("off", "off"));
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        assert!(!e.iter().any(|(n, _)| n == "CLANCY_ANISOTROPY" || n == "CLANCY_AMD_TEXTURE_DISTANCE"));
        s.set("anisotropy", "on");
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        assert!(e.iter().any(|(n, v)| n == "CLANCY_ANISOTROPY" && v == "16"));
        assert!(!e.iter().any(|(n, _)| n == "CLANCY_AMD_TEXTURE_DISTANCE"));
        s.set("amd_texture_distance", "on");
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        assert!(e.iter().any(|(n, v)| n == "CLANCY_AMD_TEXTURE_DISTANCE" && v == "1"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn priority_and_the_games_task_are_asked_for_only_when_turned_on() {
        let d = scratch("priority");
        let mut s = Settings::default();
        s.set("priority", "off");
        s.set("mmcss", "off");
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        assert!(!e.iter().any(|(n, _)| n == "CLANCY_PRIORITY" || n == "CLANCY_MMCSS"));
        s.set("priority", "on");
        s.set("mmcss", "on");
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        assert!(e.iter().any(|(n, v)| n == "CLANCY_PRIORITY" && v == "above_normal"));
        assert!(e.iter().any(|(n, v)| n == "CLANCY_MMCSS" && v == "1"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mods_are_kept_out_only_when_the_switch_is_off() {
        let d = scratch("mods");
        let mut s = Settings::default();
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        assert!(!e.iter().any(|(n, _)| n == "CLANCY_NO_MODS"));
        s.set("mods", "off");
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        assert!(e.iter().any(|(n, v)| n == "CLANCY_NO_MODS" && v == "1"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn extra_variables_come_last_and_replace_earlier_ones() {
        let d = scratch("env");
        let mut s = Settings::default();
        s.set("game_dir", "D:\\G");
        s.set("audio_lock", "off");
        s.set("extra", "clancy_audio_lock=1; CLANCY_X = y ;bad=1; CLANCY_=z");
        let e = environment(&s, &layer_in(&d, false, false), true, "20260101-000000");
        let get = |k: &str| e.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("CLANCY_GAME_DIR"), Some("D:\\G"));
        assert_eq!(get("CLANCY_AUDIO_LOCK"), Some("1"));
        assert_eq!(get("CLANCY_X"), Some("y"));
        assert_eq!(e.iter().filter(|(n, _)| n.eq_ignore_ascii_case("CLANCY_AUDIO_LOCK")).count(), 1);
        assert!(get("BAD").is_none() && get("CLANCY_").is_none());
        let a = arguments(&s);
        assert_eq!(a[0], "run");
        assert_eq!(a[3..5], ["--console".to_owned(), "series-x".to_owned()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn store_owned_combines_toggles_and_extra_ids_without_duplicates() {
        let d = scratch("owned");
        let layer = layer_in(&d, false, false);
        let owned_env = |s: &Settings| {
            environment(s, &layer, true, "20260101-000000")
                .into_iter()
                .find(|(n, _)| n == "CLANCY_OWNED")
                .map(|(_, v)| v)
        };

        // Unchecked toggles + empty text field: CLANCY_OWNED is not set.
        let mut s = Settings::default();
        assert_eq!(owned_env(&s), None);

        // Ultimate Edition toggle alone.
        s.set("store_ultimate", "on");
        assert_eq!(owned_env(&s).as_deref(), Some(STORE_ID_ULTIMATE_EDITION));

        // Vice City Pack toggle alone.
        s.set("store_ultimate", "off");
        s.set("store_vice_city", "on");
        assert_eq!(owned_env(&s).as_deref(), Some(STORE_ID_VICE_CITY_PACK));

        // Both toggles enabled.
        s.set("store_ultimate", "on");
        assert_eq!(
            owned_env(&s).as_deref(),
            Some("9PN4LLBR8RCH,9PLVSSH8849X")
        );

        // Combined with extra IDs (including duplicates of toggle IDs and custom IDs).
        s.set(
            "store_owned",
            " 9PN4LLBR8RCH , 9NBLGGH4R2V6 , 9PLVSSH8849X , 9NBLGGH4R2V6 , 9P1234567890 , ",
        );
        assert_eq!(
            owned_env(&s).as_deref(),
            Some("9PN4LLBR8RCH,9PLVSSH8849X,9NBLGGH4R2V6,9P1234567890")
        );

        // Toggles unchecked with only extra IDs.
        s.set("store_ultimate", "off");
        s.set("store_vice_city", "off");
        s.set("store_owned", " 9NBLGGH4R2V6 , 9P1234567890 , ");
        assert_eq!(
            owned_env(&s).as_deref(),
            Some("9NBLGGH4R2V6,9P1234567890")
        );

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fsr_version_maps_to_expected_clancy_fsr_version_env() {
        let d = std::env::temp_dir().join(format!("clancy-fsr-ver-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let bin = d.join("bin");
        std::fs::create_dir_all(bin.join("fsr")).unwrap();
        std::fs::write(bin.join("fsr").join("amd_fidelityfx_loader_dx12.dll"), b"").unwrap();
        let layer = Layer { exe: bin.join("clancy.exe"), bin, replace: None, home: d.clone(), data: d.join("data") };
        let fsr_ver_env = |val: &str| {
            let mut s = Settings::default();
            s.set("game_dir", &d.display().to_string());
            s.set("fsr_version", val);
            environment(&s, &layer, true, "test").into_iter().find(|(k, _)| k == "CLANCY_FSR_VERSION").map(|(_, v)| v)
        };
        assert_eq!(fsr_ver_env("newest"), None);
        assert_eq!(fsr_ver_env("3.1").as_deref(), Some("3"));
        assert_eq!(fsr_ver_env("4-int8-lite").as_deref(), Some("4-int8-lite"));
        assert_eq!(fsr_ver_env("4-int8-rdna2").as_deref(), Some("4-int8-rdna2"));
        assert_eq!(fsr_ver_env("4-int8").as_deref(), Some("4-int8"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
