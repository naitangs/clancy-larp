//! GAME OPTIONS: the options of the menu over the game (F10) on a page of the launcher. Their
//! list comes from `clancy.exe settings-catalog` (tabs, sections, names and values in the
//! launcher's language), their values from the files F10 keeps (`settings.ini` and
//! `menu_style.ini` in the title's data folder, `controls.ini`), and a change is written to its
//! file at once, as F10 writes it: both show and change the same thing.
//!
//! What the launcher's own pages choose (the upscaler, the frame rate, the mouse...) is written
//! at each Play ([`crate::play::menu_choices`]) or given by variable, which would undo a change
//! made here: those options are left out of this page ([`managed`]).

use std::path::{Path, PathBuf};

use crate::paths::Layer;
use crate::settings::Settings;

/// The file an option is kept in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    /// `settings.ini`, under its section.
    Settings,
    /// `menu_style.ini`.
    Menu,
    /// `controls.ini`.
    Controls,
}

/// When a change takes effect in a running game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Now,
    /// At once, by the title's frame reset (a short pause).
    Reset,
    /// At the next start.
    Start,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Opt {
    pub store: Store,
    pub key: String,
    pub when: When,
    /// The value a key missing from its file means.
    pub default: String,
    pub name: String,
    pub help: String,
    /// Each value as kept and as shown.
    pub values: Vec<(String, String)>,
    /// What it costs (the catalogue's `cost` lines): by a value as kept, `*` (its dearest) or
    /// `default` (its default value); see [`Opt::cost_of`].
    pub costs: Vec<(String, Cost)>,
}

impl Opt {
    /// What the option costs at `value`: its own line, else (`value` its default) the `default`
    /// line, else the `*` line; `None` where the catalogue gave none.
    pub fn cost_of(&self, value: &str) -> Option<&Cost> {
        let line = |v: &str| self.costs.iter().find(|(at, _)| at.eq_ignore_ascii_case(v)).map(|(_, c)| c);
        let own = if value == "*" { None } else { line(value) };
        own.or_else(|| if value.eq_ignore_ascii_case(&self.default) { line("default") } else { None }).or_else(|| line("*"))
    }

    /// Whether `value` is one of the option's (or its default).
    fn has_value(&self, value: &str) -> bool {
        self.default.eq_ignore_ascii_case(value) || self.values.iter().any(|(k, _)| k.eq_ignore_ascii_case(value))
    }
}

/// How much of a resource an option takes: none, low, medium, high (as many of three bars).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    None,
    Low,
    Medium,
    High,
}

impl Level {
    fn parse(s: &str) -> Option<Level> {
        match s.trim() {
            "none" => Some(Level::None),
            "low" => Some(Level::Low),
            "medium" => Some(Level::Medium),
            "high" => Some(Level::High),
            _ => None,
        }
    }

    /// How many of three bars it lights (0 to 3).
    pub fn bars(self) -> usize {
        self as usize
    }
}

/// What an option at a value costs: the card's time, its memory, the processor's time and the
/// memory; whether it was measured, then the number in words; and a short text. The words are
/// in the language the catalogue was asked in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cost {
    pub gpu: Level,
    pub vram: Level,
    pub cpu: Level,
    pub ram: Level,
    pub measured: bool,
    pub number: Option<String>,
    pub text: String,
}

/// A `cost` line's fields (after `cost`): `<key> <value or * or default> <gpu> <vram> <cpu> <ram>
/// <measured|estimated> <number or -> <text>`; `None` for a line that is not one (a level or a
/// source not known, a measured line without its number).
fn cost_line(f: &[&str]) -> Option<(String, String, Cost)> {
    let [key, value, gpu, vram, cpu, ram, source, number, text] = f else { return None };
    let (key, value) = (key.trim(), value.trim());
    if key.is_empty() || value.is_empty() {
        return None;
    }
    let measured = match source.trim() {
        "measured" => true,
        "estimated" => false,
        _ => return None,
    };
    let number = Some(number.trim()).filter(|n| !n.is_empty() && *n != "-").map(str::to_owned);
    if measured && number.is_none() {
        return None;
    }
    let cost = Cost {
        gpu: Level::parse(gpu)?,
        vram: Level::parse(vram)?,
        cpu: Level::parse(cpu)?,
        ram: Level::parse(ram)?,
        measured,
        // An estimate has no number: one given anyway is not shown as measured.
        number: if measured { number } else { None },
        text: text.trim().to_owned(),
    };
    Some((key.to_owned(), value.to_owned(), cost))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub id: String,
    pub title: String,
    pub opts: Vec<Opt>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub id: String,
    pub name: String,
    pub sections: Vec<Section>,
}

impl Tab {
    /// A tab of the options whose effect on a PC is not known.
    pub fn untested(&self) -> bool {
        self.sections.iter().any(|s| s.id == "look.section.untested")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    pub tabs: Vec<Tab>,
}

impl Catalog {
    /// The option of `settings.ini` named `key`: the one with costs where the catalogue has it twice.
    pub fn setting(&self, key: &str) -> Option<&Opt> {
        let mut named = self.tabs.iter().flat_map(|t| &t.sections).flat_map(|s| &s.opts).filter(|o| o.store == Store::Settings && o.key == key);
        let first = named.next()?;
        if !first.costs.is_empty() {
            return Some(first);
        }
        named.find(|o| !o.costs.is_empty()).or(Some(first))
    }

    /// The last option read named `key` (a `cost` line follows its option's `value` lines).
    fn last_named(&mut self, key: &str) -> Option<&mut Opt> {
        self.tabs.iter_mut().rev().flat_map(|t| t.sections.iter_mut().rev()).flat_map(|s| s.opts.iter_mut().rev()).find(|o| o.key == key)
    }

    /// The cost a row of the launcher shows ([`cost_of_setting`]): its option's at its value, where
    /// the catalogue has that value for it; with the second option's own line for its value where
    /// the catalogue has one that was measured (its number alone is added: its text is the
    /// generic one of that option).
    pub fn cost_for(&self, of: &CostOf) -> Option<(&Cost, Option<&Cost>)> {
        let opt = self.setting(of.key)?;
        if !opt.has_value(&of.value) {
            return None;
        }
        let cost = opt.cost_of(&of.value)?;
        let also = of.also.and_then(|(key, value)| {
            let o = self.setting(key)?;
            o.costs.iter().find(|(at, _)| at.eq_ignore_ascii_case(value)).map(|(_, c)| c).filter(|c| c.measured && c.number.is_some())
        });
        Some((cost, also))
    }
}

/// The settings of the launcher whose rows show a cost, and the option of `settings.ini` each
/// writes at each Play ([`crate::play::menu_choices`]). The others write none, or more than one
/// option (the ultra quality), or one whose cost says nothing (the language).
pub const COST_ROWS: [(&str, &str); 8] = [
    ("upscaler", "upscaler_mode"),
    ("sharpening", "upscaler_sharpening"),
    ("frame_generation", "frame_generation"),
    ("resolution", "resolution"),
    ("frame_rate", "frame_rate"),
    ("texture_detail", "texture_detail"),
    ("texture_upgrades", "texture_upgrades_a_frame"),
    ("vsync", "vsync"),
];

/// The upscaler's modes, as `upscaler_mode` keeps them.
const UPSCALER_MODES: [&str; 6] = ["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"];

/// The frame generations written to `settings.ini` (as [`crate::play::menu_choices`] writes them):
/// the launcher's choice, the generator and the factor. Intel's is written too (2.0), but the
/// costs measured have none of it: not here, so that no cost is shown rather than another's.
const FRAME_GENERATIONS: [(&str, &str, &str); 7] = [
    ("dlss 2x", "dlss", "2x"),
    ("dlss 3x", "dlss", "3x"),
    ("dlss 4x", "dlss", "4x"),
    ("fsr 2x", "fsr", "2x"),
    ("mvfg 2x", "mvfg", "2x"),
    ("mvfg 3x", "mvfg", "3x"),
    ("mvfg 4x", "mvfg", "4x"),
];

/// The game option a row of the launcher shows the cost of, at the value it writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CostOf {
    pub key: &'static str,
    pub value: String,
    /// A second option whose own line for this value (never its `*`) the tip adds: the frame
    /// generator chosen, whose cost is that generator's and no other's.
    pub also: Option<(&'static str, &'static str)>,
}

/// What the launcher's setting `setting` at `value` writes as one game option's one value, for
/// its row's cost (`s` the other choices; `fsr` whether FSR's files are here, `dlss` whether DLSS
/// answers here, [`crate::play::dlss_answers`]: its files and an NVIDIA card or OptiScaler).
/// `None` where it writes none, or what it writes is not sure from here: then no cost is shown
/// rather than a wrong one.
pub fn cost_of_setting(setting: &str, value: &str, s: &Settings, fsr: bool, dlss: bool, nvidia: bool) -> Option<CostOf> {
    let key = COST_ROWS.iter().find(|(k, _)| *k == setting)?.1;
    // The layer upscales (and so takes the frame generation and the sharpening) by DLSS where it
    // answers, else by FSR in the same mode but on an NVIDIA card, else not at all (`off` in the
    // file), as `play::menu_choices` falls back; FSR on an NVIDIA card is DLSS's.
    let runs = |up: &str| {
        if up.starts_with("dlss ") || (nvidia && up.starts_with("fsr ")) {
            dlss || (fsr && !nvidia)
        } else {
            up.starts_with("fsr ") && fsr
        }
    };
    let plain = |v: &str| Some(CostOf { key, value: v.to_owned(), also: None });
    match setting {
        "upscaler" => {
            let mode = value.strip_prefix("dlss ").or_else(|| value.strip_prefix("fsr "))?;
            // Native as Series S runs as quality after a stop at boot (`play::upscaler_for_console`).
            let either = mode == "native" && s.get("console") == "series-s";
            if !runs(value) || !UPSCALER_MODES.contains(&mode) || either {
                return None;
            }
            plain(mode)
        }
        "sharpening" => {
            if !runs(s.get("upscaler")) {
                return None;
            }
            plain(value)
        }
        "frame_generation" => {
            // Without the upscaler the layer turns it off whatever was chosen.
            if !runs(s.get("upscaler")) {
                return None;
            }
            if value == "off" {
                return plain("off");
            }
            let &(_, generator, factor) = FRAME_GENERATIONS.iter().find(|(v, _, _)| *v == value)?;
            Some(CostOf { key, value: factor.to_owned(), also: Some(("frame_generator", generator)) })
        }
        // The monitor's own size is asked of Windows, and goes by variable where the game's list
        // has it not.
        "resolution" => (value == "default" || crate::system::RES_SIZES.contains(&value)).then(|| plain(value)).flatten(),
        // A rate not among the menu's steps goes by variable ("default" in the file): the
        // catalogue has no such value, and [`Catalog::cost_for`] shows nothing for it.
        "frame_rate" => plain(&crate::play::frame_rate(value).to_string()),
        _ => plain(value),
    }
}

/// The catalogue's format this launcher reads (`catalog <n>`, its first line).
const FORMAT: &str = "1";

/// `clancy.exe settings-catalog`'s text; `None` when it is not one (an older `clancy.exe`, or
/// another format). Lines of other kinds (the D3D12 runtime's) are passed over.
pub fn parse(text: &str) -> Option<Catalog> {
    let mut cat = Catalog::default();
    let mut format = None;
    for line in text.lines() {
        let f: Vec<&str> = line.trim_start_matches('\u{feff}').trim_end_matches('\r').split('\t').collect();
        match f.as_slice() {
            ["catalog", n] => format = Some(*n),
            ["tab", id, name] => cat.tabs.push(Tab { id: (*id).into(), name: (*name).into(), sections: Vec::new() }),
            ["section", id, title] => {
                cat.tabs.last_mut()?.sections.push(Section { id: (*id).into(), title: (*title).into(), opts: Vec::new() });
            }
            ["option", file, _section, key, when, default, name, help] => {
                let store = match *file {
                    "settings" => Store::Settings,
                    "menu" => Store::Menu,
                    "controls" => Store::Controls,
                    _ => return None,
                };
                let when = match *when {
                    "now" => When::Now,
                    "reset" => When::Reset,
                    _ => When::Start,
                };
                cat.tabs.last_mut()?.sections.last_mut()?.opts.push(Opt {
                    store,
                    key: (*key).into(),
                    when,
                    default: (*default).into(),
                    name: (*name).into(),
                    help: (*help).into(),
                    values: Vec::new(),
                    costs: Vec::new(),
                });
            }
            ["value", kept, shown] => {
                let opt = cat.tabs.last_mut()?.sections.last_mut()?.opts.last_mut()?;
                opt.values.push(((*kept).into(), (*shown).into()));
            }
            // What an option costs: a line that is not one, or for an option not read, is passed
            // over (the catalogue stays good without it).
            ["cost", rest @ ..] => {
                if let Some((key, value, cost)) = cost_line(rest)
                    && let Some(opt) = cat.last_named(&key)
                {
                    opt.costs.push((value, cost));
                }
            }
            _ => {}
        }
    }
    (format == Some(FORMAT) && !cat.tabs.is_empty()).then_some(cat)
}

/// The language `clancy.exe` is asked for, for one of the launcher's.
pub fn clancy_language(code: &str) -> &str {
    if code == "pt" { "pt-BR" } else { code }
}

/// The catalogue as `layer`'s `clancy.exe` gives it in the launcher's language `code`.
pub fn load(layer: &Layer, code: &str) -> Option<Catalog> {
    use std::os::windows::process::CommandExt;
    let out = crate::paths::helper_output(
        std::process::Command::new(&layer.exe)
            .args(["--lang", clancy_language(code), "settings-catalog"])
            .current_dir(&layer.home)
            .creation_flags(0x0800_0000),
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    parse(&String::from_utf8_lossy(&out.stdout))
}

/// The options the launcher's own pages choose, written at each Play or given by variable (see
/// [`crate::play::menu_choices`] and [`crate::play::environment`]): not on this page.
/// The game's distance options shown on the Graphics page as sliders (and so not among the game
/// options): how far objects keep their detail, the grass, the textures.
pub const DISTANCES: [&str; 3] = ["object_detail_distance", "grass_lod", "texture_distance_all"];

/// The layer's crowd and traffic options, shown on the Graphics page beside the distances.
pub const POPULATION: [&str; 2] = ["crowd_density", "traffic_density"];

/// The native engine's way with rays (`settings.ini`), which the catalogue, the normal engine's, does not have: shown on the Graphics page.
pub const RAYS: [&str; 3] = ["hardware", "software", "off"];

/// [`RAYS`]'s option, with these words for its values.
pub fn rays(words: [&str; 3]) -> Opt {
    Opt {
        store: Store::Settings,
        key: "rays".to_owned(),
        when: When::Start,
        default: RAYS[0].to_owned(),
        name: String::new(),
        help: String::new(),
        values: RAYS.iter().zip(words).map(|(v, w)| ((*v).to_owned(), w.to_owned())).collect(),
        costs: Vec::new(),
    }
}

/// The layer's global illumination after ultra (off by default): the probes of the level chosen put
/// back, and the reflections' squares gone, after the game was played at ultra. Shown on the Graphics
/// page under the ultra quality, not among F10's rows.
pub const GI_AFTER_ULTRA: &str = "gi_after_ultra";

/// Which FSR 4 model AMD's library runs (its own pick, INT8, Lite): shown on the Graphics page under
/// FSR's version, not among F10's rows, where players did not find FSR 4 Lite.
pub const FSR4_MODEL: &str = "fsr4_model";

pub fn managed(s: &Settings) -> Vec<&'static str> {
    let mut keys = vec![
        // settings.ini, at each Play.
        "language",
        "resolution",
        "frame_rate",
        "upscaler",
        "upscaler_mode",
        "upscaler_sharpening",
        "frame_generation",
        "frame_generator",
        "exposure",
        "texture_detail",
        "texture_upgrades_a_frame",
        "first_person",
        "vsync",
        "weather_fix",
        // The Window page's HDR10 switch (written for each engine where it reads it).
        "hdr",
        // menu_style.ini, at each Play.
        "display_mode",
        "output",
        "prompts",
        "controls",
        "ds_triggers",
        "perf_overlay",
        "fg_backend",
        // By variable or the command line.
        "sensitivity",
        "invert_y",
        "stream_budget",
    ];
    if s.on("quality_ultra") {
        keys.extend_from_slice(crate::play::ULTRA_KEYS);
    }
    keys
}

/// The files the options are kept in, for the title of the game folder (`None` where its id is
/// not known: the game folder not set yet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Files {
    pub settings: PathBuf,
    pub menu: PathBuf,
    pub controls: PathBuf,
    /// The next game runs in the native engine.
    pub native: bool,
}

impl Files {
    pub fn of(layer: &Layer, game_dir: &str) -> Option<Files> {
        let data = layer.data.join(crate::paths::title_id(game_dir)?);
        Some(Files { settings: data.join("settings.ini"), menu: data.join("menu_style.ini"), controls: controls_path(layer), native: false })
    }

    fn path(&self, store: Store) -> &Path {
        match store {
            Store::Settings => &self.settings,
            Store::Menu => &self.menu,
            Store::Controls => &self.controls,
        }
    }
}

/// The `controls.ini` the game reads, as `clancy.exe` looks for it (`settings::extra`): the
/// first there of the folder above `clancy.exe`'s, that folder's `data\7952987A`, `clancy.exe`'s
/// own and the working folder (the launcher's), else one beside `clancy.exe`.
pub fn controls_path(layer: &Layer) -> PathBuf {
    let beside = layer.exe.parent().map_or_else(|| layer.home.clone(), Path::to_path_buf);
    let mut places = Vec::new();
    if let Some(root) = beside.parent() {
        places.push(root.join("controls.ini"));
        places.push(root.join("data").join("7952987A").join("controls.ini"));
    }
    places.push(beside.join("controls.ini"));
    places.push(layer.home.join("controls.ini"));
    places.into_iter().find(|p| p.is_file()).unwrap_or_else(|| beside.join("controls.ini"))
}

/// A file's text: UTF-16 by its byte order mark, else UTF-8 (a byte that is not, replaced).
pub(crate) fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    // (Noughts are what a blue screen leaves of what was being written: they are no text, and what else is there counts.)
    String::from_utf8_lossy(bytes).trim_start_matches('\u{FEFF}').replace('\0', "")
}

/// `text` in a new file at `path`, on the disk when this returns.
pub fn write_through(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    std::io::Write::write_all(&mut file, text.as_bytes())?;
    file.sync_all()
}

/// `text` in the place of the file at `path`: all of it or, where the PC stops in the middle of it, what was there before. (Written in place, a blue
/// screen left a player's settings with nothing but noughts.)
pub fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let new = PathBuf::from(new);
    let done = write_through(&new, text).and_then(|()| std::fs::rename(&new, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done
}

/// A file's text as [`decode`] reads it; empty where there is none.
pub fn read_text(path: &Path) -> String {
    std::fs::read(path).map(|b| decode(&b)).unwrap_or_default()
}

/// Options of `settings.ini` by the name F10 writes in the native engine, where that is another. That engine reads both, its own
/// first: where the file has a line of its own, a change made here has to reach it too.
const NATIVE_NAMES: [(&str, &str); 7] = [
    ("fov_first_on_foot", "first_person_fov"),
    ("fov_first_vehicle", "first_person_vehicle_fov"),
    ("fov_third_on_foot", "third_person_fov"),
    ("fov_third_vehicle", "third_person_vehicle_fov"),
    ("dlss_rr", "ray_reconstruction"),
    ("reflex_warp", "frame_warp"),
    ("vsync", "sync_interval"),
];

/// The line of the native engine's own that `key = value` goes to as well, where `text` has one.
pub(crate) fn native_line(text: &str, key: &str, value: &str) -> Option<(&'static str, String)> {
    let name = NATIVE_NAMES.iter().find(|(k, _)| k.eq_ignore_ascii_case(key))?.1;
    value_in(text, name)?;
    let value = match (name, value) {
        ("sync_interval", "on") => "1",
        ("sync_interval", _) => "default",
        _ => value,
    };
    Some((name, value.to_owned()))
}

/// What `text` has for `key`: the native engine's own line first ([`NATIVE_NAMES`]).
fn value_now(text: &str, key: &str) -> Option<String> {
    let own = NATIVE_NAMES.iter().find(|(k, _)| *k == key).and_then(|(_, name)| Some((*name, value_in(text, name)?)));
    match own {
        Some(("sync_interval", v)) => Some(if v.eq_ignore_ascii_case("default") { "default" } else { "on" }.to_owned()),
        Some((_, v)) => Some(v),
        None => value_in(text, key),
    }
}

/// `text` with `key = value`, in the native engine's own line too ([`native_line`]).
fn with_both(text: &str, key: &str, value: &str) -> String {
    let text = with_value(text, key, value);
    match native_line(&text, key, value) {
        Some((name, value)) => with_value(&text, name, &value),
        None => text,
    }
}

/// Options the normal engine keeps in `menu_style.ini` and the native one reads from `settings.ini`.
const NATIVE_IN_SETTINGS: [&str; 2] = ["panel_scale", "stretch"];

/// The value `menu_style.ini` keeps, as `settings.ini` says it.
fn in_settings(key: &str, value: &str) -> String {
    match (key, value) {
        ("stretch", "1") => "on".to_owned(),
        ("stretch", "0") => "off".to_owned(),
        ("panel_scale", v) if v.parse::<u32>().is_ok() => format!("{v}%"),
        _ => value.to_owned(),
    }
}

/// [`in_settings`] the other way.
fn in_menu(key: &str, value: &str) -> String {
    match key {
        "stretch" if value.eq_ignore_ascii_case("on") => "1".to_owned(),
        "stretch" if value.eq_ignore_ascii_case("off") => "0".to_owned(),
        "panel_scale" => value.trim_end_matches('%').to_owned(),
        _ => value.to_owned(),
    }
}

/// What a game in the native engine is to have in `settings.ini` (`settings`) of those that only `menu_style.ini` (`menu`) has so far: chosen
/// here before this launcher wrote them where that engine reads them. One `settings.ini` has a line of its own for is left as it is.
pub(crate) fn native_carried(settings: &str, menu: &str) -> Vec<(&'static str, String)> {
    NATIVE_IN_SETTINGS
        .into_iter()
        .filter(|key| value_in(settings, key).is_none())
        .filter_map(|key| Some((key, in_settings(key, &value_in(menu, key)?))))
        .collect()
}

/// `values` set in the ini at `path` ([`with_value`]), its other lines kept; read as F10 reads it
/// (UTF-16 too). A file that is there but cannot be read is left as it is.
pub fn set_values(path: &Path, values: &[(&str, String)]) -> std::io::Result<()> {
    if values.is_empty() {
        return Ok(());
    }
    let old = match std::fs::read(path) {
        Ok(b) => Some(decode(&b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let mut text = old.clone().unwrap_or_default();
    for (k, v) in values {
        text = with_both(&text, k, v);
    }
    // Unchanged: not written (a file made read-only by hand stays as it is).
    if old.as_deref() == Some(text.as_str()) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_whole(path, &text)
}

/// `key`'s value in an ini text: its last `key = value` line, the value without its comment
/// (from `;` or `#`) and quotes, the case of the key ignored; `None` when no line has it.
pub fn value_in(text: &str, key: &str) -> Option<String> {
    text.lines().rev().find_map(|l| {
        let t = l.trim().trim_start_matches('\u{FEFF}');
        if t.starts_with([';', '#', '[']) {
            return None;
        }
        let (k, v) = t.split_once('=')?;
        if !k.trim().eq_ignore_ascii_case(key) {
            return None;
        }
        let v = v.trim();
        let v = match v.strip_prefix('"').and_then(|r| r.split_once('"')) {
            Some((inside, _)) => inside,
            None => v.split([';', '#']).next().unwrap_or("").trim(),
        };
        Some(v.to_owned())
    })
}

/// The values the files have now, one for each option of `cat` (its default where its file has
/// none, or one not among its values).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Values {
    values: Vec<(Store, String, String)>,
}

impl Values {
    pub fn read(cat: &Catalog, files: &Files) -> Values {
        let texts: Vec<(Store, String)> = [Store::Settings, Store::Menu, Store::Controls]
            .into_iter()
            .map(|st| (st, std::fs::read(files.path(st)).map(|b| decode(&b)).unwrap_or_default()))
            .collect();
        let mut values = Vec::new();
        let own = rays(RAYS);
        for opt in cat.tabs.iter().flat_map(|t| &t.sections).flat_map(|s| &s.opts).chain([&own]) {
            let of = |store: Store| texts.iter().find(|(st, _)| *st == store).expect("every store").1.as_str();
            // (The native engine's own line first.)
            let own = (files.native && opt.store == Store::Menu && NATIVE_IN_SETTINGS.contains(&opt.key.as_str()))
                .then(|| value_in(of(Store::Settings), &opt.key))
                .flatten()
                .map(|v| in_menu(&opt.key, &v));
            let kept = own.or_else(|| value_now(of(opt.store), &opt.key))
                .and_then(|v| opt.values.iter().find(|(k, _)| k.eq_ignore_ascii_case(&v)).map(|(k, _)| k.clone()))
                .unwrap_or_else(|| opt.default.clone());
            values.push((opt.store, opt.key.clone(), kept));
        }
        Values { values }
    }

    pub fn get<'a>(&'a self, opt: &'a Opt) -> &'a str {
        self.values.iter().find(|(st, k, _)| *st == opt.store && *k == opt.key).map_or(opt.default.as_str(), |(_, _, v)| v)
    }

    fn set(&mut self, opt: &Opt, value: &str) {
        if let Some(slot) = self.values.iter_mut().find(|(st, k, _)| *st == opt.store && *k == opt.key) {
            slot.2 = value.to_owned();
        }
    }
}

/// `opt` set to `value` in its file, the file's other lines kept, and in `values`.
pub fn write(files: &Files, values: &mut Values, opt: &Opt, value: &str) -> std::io::Result<()> {
    let path = files.path(opt.store);
    // A file that is there but cannot be read is left as it is: written from nothing, it would
    // lose every other line.
    let text = match std::fs::read(path) {
        Ok(b) => decode(&b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    // The game's data folder is made at its first start: an option set before that makes it.
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_whole(path, &with_both(&text, &opt.key, value))?;
    // Where the native engine reads it too: for a game in it, and where `settings.ini` already has the line (it would be old otherwise).
    if opt.store == Store::Menu && NATIVE_IN_SETTINGS.contains(&opt.key.as_str()) {
        let text = match std::fs::read(&files.settings) {
            Ok(b) => decode(&b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        if files.native || value_in(&text, &opt.key).is_some() {
            write_whole(&files.settings, &with_value(&text, &opt.key, &in_settings(&opt.key, value)))?;
        }
    }
    values.set(opt, value);
    Ok(())
}

/// `text` with `key = value` (its last line of the key replaced, or one added at the end).
pub(crate) fn with_value(text: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let line = format!("{key} = {value}");
    let at = lines.iter().rposition(|l| {
        let t = l.trim_start().trim_start_matches('\u{FEFF}');
        !t.starts_with([';', '#', '[']) && t.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
    });
    match at {
        Some(i) => lines[i] = line,
        None => lines.push(line),
    }
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_here_reaches_the_native_engines_own_line_where_there_is_one() {
        assert_eq!(with_both("fov_first_on_foot = 90\r\n", "fov_first_on_foot", "95"), "fov_first_on_foot = 95\r\n");
        let both = with_both("first_person_fov = 101\r\n", "fov_first_on_foot", "95");
        assert_eq!((value_in(&both, "first_person_fov").as_deref(), value_in(&both, "fov_first_on_foot").as_deref()), (Some("95"), Some("95")));
        assert_eq!(native_line("sync_interval = 1", "vsync", "off"), Some(("sync_interval", "default".to_owned())));
        assert_eq!(native_line("sync_interval = default", "vsync", "on"), Some(("sync_interval", "1".to_owned())));
        assert_eq!(native_line("hdr = on", "vsync", "on"), None);
        // Shown as the native engine has it.
        assert_eq!(value_now("frame_warp = on\nreflex_warp = off", "reflex_warp").as_deref(), Some("on"));
        assert_eq!(value_now("reflex_warp = off", "reflex_warp").as_deref(), Some("off"));
    }

    const SAMPLE: &str = "D3D12 runtime: asking Windows for SDK version 616\n\
        catalog\t1\n\
        tab\tlook.tab.display\tDisplay\n\
        section\tlook.section.image\tImage\n\
        option\tsettings\tpicture\tgamma\tnow\tdefault\tGamma\tBrightness of the picture.\n\
        value\tdefault\tTitle\n\
        value\t0.8\t0.8\n\
        value\t1.2\t1.2\n\
        section\tlook.section.mouse\tMouse\n\
        option\tcontrols\t-\twheel_invert\tstart\t0\tInvert wheel\tScroll the other way.\n\
        value\t0\tOff\n\
        value\t1\tOn\n\
        tab\tlook.tab.water\tWater\n\
        section\tlook.section.untested\tUntested\n\
        option\tsettings\tuntested\twater_quality\treset\tdefault\tWater\tIts quality.\n\
        value\tdefault\tTitle\n\
        value\tultra\tUltra\n";

    #[test]
    fn the_catalogue_is_read_and_other_lines_passed_over() {
        let cat = parse(SAMPLE).expect("read");
        assert_eq!(cat.tabs.len(), 2);
        assert_eq!(cat.tabs[0].sections.len(), 2);
        let gamma = &cat.tabs[0].sections[0].opts[0];
        assert_eq!((gamma.store, gamma.key.as_str(), gamma.when, gamma.default.as_str()), (Store::Settings, "gamma", When::Now, "default"));
        assert_eq!(gamma.values.len(), 3);
        assert_eq!(cat.tabs[0].sections[1].opts[0].store, Store::Controls);
        assert!(!cat.tabs[0].untested() && cat.tabs[1].untested());
        // Another format, or nothing: none.
        assert_eq!(parse(&SAMPLE.replace("catalog\t1", "catalog\t2")), None);
        assert_eq!(parse("error: unrecognized subcommand"), None);
    }

    #[test]
    fn a_value_is_read_from_its_last_line_without_its_comment() {
        let text = "\u{FEFF}[picture]\r\n; gamma = 0.5\r\ngamma = 0.8\r\nGAMMA = 1.2 ; brighter\r\ncache = \"D:\\a;b\" ; x\r\n";
        assert_eq!(value_in(text, "gamma").as_deref(), Some("1.2"));
        assert_eq!(value_in(text, "cache").as_deref(), Some("D:\\a;b"));
        assert_eq!(value_in(text, "vignette"), None);
    }

    #[test]
    fn a_value_written_replaces_its_line_and_keeps_the_others() {
        let text = "; comment\r\n[picture]\r\ngamma = 0.8 ; mine\r\n";
        assert_eq!(with_value(text, "gamma", "1.2"), "; comment\r\n[picture]\r\ngamma = 1.2\r\n");
        assert_eq!(with_value(text, "vignette", "off"), "; comment\r\n[picture]\r\ngamma = 0.8 ; mine\r\nvignette = off\r\n");
        assert_eq!(with_value("", "wheel_invert", "1"), "wheel_invert = 1\r\n");
    }

    #[test]
    fn a_utf16_file_is_read() {
        let mut bytes = vec![0xFF, 0xFE];
        for u in "wheel_invert = 1\r\n".encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(value_in(&decode(&bytes), "wheel_invert").as_deref(), Some("1"));
    }

    #[test]
    fn the_panels_size_and_the_stretch_reach_the_native_engine_s_file() {
        let menu = "panel_scale = 120\r\nstretch = 1\r\n";
        assert_eq!(native_carried("", menu), [("panel_scale", "120%".to_owned()), ("stretch", "on".to_owned())]);
        // What F10 has there already stays.
        assert_eq!(native_carried("panel_scale = default\nstretch = off", menu), Vec::new());
        assert!(native_carried("", "").is_empty());
        assert_eq!((in_menu("panel_scale", "80%"), in_menu("stretch", "off")), ("80".to_owned(), "0".to_owned()));
    }

    #[test]
    fn values_come_from_the_files_and_go_back_to_them() {
        let dir = std::env::temp_dir().join(format!("clancy-options-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let files = Files { settings: dir.join("settings.ini"), menu: dir.join("menu_style.ini"), controls: dir.join("controls.ini"), native: false };
        std::fs::write(&files.settings, "[picture]\r\ngamma = 1.2\r\n[untested]\r\nwater_quality = bogus\r\n").unwrap();
        let cat = parse(SAMPLE).unwrap();
        let mut values = Values::read(&cat, &files);
        let gamma = &cat.tabs[0].sections[0].opts[0];
        let wheel = &cat.tabs[0].sections[1].opts[0];
        let water = &cat.tabs[1].sections[0].opts[0];
        assert_eq!(values.get(gamma), "1.2");
        // Not in its file: the default; not one of its values: the default too.
        assert_eq!(values.get(wheel), "0");
        assert_eq!(values.get(water), "default");
        write(&files, &mut values, wheel, "1").unwrap();
        write(&files, &mut values, gamma, "default").unwrap();
        let again = Values::read(&cat, &files);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(again, values);
        assert_eq!((again.get(wheel), again.get(gamma)), ("1", "default"));
    }

    #[test]
    fn what_the_launcher_writes_at_each_play_is_not_on_the_page() {
        let mut s = Settings::default();
        s.set("upscaler", "dlss quality");
        s.set("frame_generation", "dlss 2x");
        s.set("window_mode", "windowed");
        s.set("quality_ultra", "on");
        let (file, menu) = crate::play::menu_choices(&s, None);
        let keys = managed(&s);
        for (k, _) in file.iter().chain(menu.iter()) {
            assert!(keys.contains(k), "{k} is written at each Play");
        }
        for k in crate::play::ULTRA_KEYS {
            assert!(keys.contains(k));
        }
        s.set("quality_ultra", "off");
        assert!(!managed(&s).contains(&"water_quality"));
        // HDR has its switch on the Window page: not a second one among the game options.
        assert!(managed(&s).contains(&"hdr"));
    }

    /// A catalogue with costs, as `clancy.exe settings-catalog` gives them (the lines of
    /// `upscaler_mode` of the format's own example), its lines ending in CRLF and a byte order mark
    /// before the first.
    const COSTED: &str = "\u{FEFF}catalog\t1\r\n\
        tab\tlook.tab.display\tDisplay\r\n\
        section\tlook.section.image\tImage\r\n\
        option\tsettings\tpicture\tupscaler_mode\tstart\tdefault\tUpscaler mode\tThe size the picture is drawn at.\r\n\
        value\tdefault\tTitle\r\n\
        value\tnative\tNative\r\n\
        value\tquality\tQuality\r\n\
        value\tperformance\tPerformance\r\n\
        value\tultra performance\tUltra performance\r\n\
        cost\tupscaler_mode\t*\thigh\thigh\tnone\tnone\tmeasured\tRender targets: ~985 MB of card memory at 1080p (players' logs).\tThe size the picture is drawn at before it is enlarged.\r\n\
        cost\tupscaler_mode\tdefault\tmedium\tmedium\tnone\tnone\tmeasured\tRender targets: ~607 MB of card memory at 1080p, against ~985 MB native (players' logs).\tThe size the picture is drawn at before it is enlarged.\r\n\
        cost\tupscaler_mode\tnative\thigh\thigh\tnone\tnone\tmeasured\tRender targets: ~985 MB of card memory at 1080p (players' logs).\tThe size the picture is drawn at before it is enlarged.\r\n\
        cost\tupscaler_mode\tquality\tmedium\tmedium\tnone\tnone\tmeasured\tRender targets: ~660 MB of card memory at 1080p, against ~985 MB native (players' logs).\tThe size the picture is drawn at before it is enlarged.\r\n\
        cost\tupscaler_mode\tultra performance\tnone\tnone\tnone\tnone\tmeasured\tRender targets: ~560 MB of card memory at 1080p, against ~985 MB native (players' logs).\tThe size the picture is drawn at before it is enlarged.\r\n\
        option\tsettings\tpicture\tlanguage\tstart\tdefault\tLanguage\tThe game's language.\r\n\
        value\tdefault\tTitle\r\n\
        value\ten\tEnglish\r\n\
        cost\tlanguage\t*\tnone\tnone\tnone\tnone\testimated\t-\tChanges nothing the card or the processor does.\r\n\
        section\tlook.section.frames\tFrames\r\n\
        option\tsettings\tframes\tframe_generation\tstart\tdefault\tFrame generation\tExtra pictures.\r\n\
        value\tdefault\tTitle\r\n\
        value\toff\tOff\r\n\
        value\t2x\t2x\r\n\
        value\t3x\t3x\r\n\
        cost\tframe_generation\t*\thigh\tmedium\tlow\tlow\testimated\t-\tMakes extra pictures between the game's frames.\r\n\
        cost\tframe_generation\tdefault\tnone\tnone\tnone\tnone\testimated\t-\tMakes extra pictures between the game's frames.\r\n\
        cost\tframe_generation\toff\tnone\tnone\tnone\tnone\testimated\t-\tMakes extra pictures between the game's frames.\r\n\
        cost\tframe_generation\t2x\tmedium\tmedium\tlow\tlow\testimated\t-\tMakes extra pictures between the game's frames.\r\n\
        option\tsettings\tframes\tframe_generator\tstart\tdefault\tFrame generator\tWhich one.\r\n\
        value\tdefault\tTitle\r\n\
        value\tfsr\tFSR\r\n\
        value\tdlss\tDLSS\r\n\
        cost\tframe_generator\t*\tmedium\tmedium\tlow\tlow\testimated\t-\tWhich frame generator: see its cost.\r\n\
        cost\tframe_generator\tfsr\tmedium\tmedium\tlow\tlow\tmeasured\tThis generator's own memory in a player's log: ~119 MB of card memory (AMD card).\tWhich frame generator: see its cost.\r\n\
        option\tsettings\tframes\tframe_rate\tnow\tdefault\tFrame rate\tThe cap.\r\n\
        value\tdefault\tTitle\r\n\
        value\t30\t30\r\n\
        value\t60\t60\r\n\
        cost\tframe_rate\t*\thigh\tnone\thigh\tnone\testimated\t-\tA higher cap makes more frames.\r\n\
        cost\tframe_rate\t30\tnone\tnone\tnone\tnone\testimated\t-\tA higher cap makes more frames.\r\n";

    fn opt<'a>(cat: &'a Catalog, key: &str) -> &'a Opt {
        cat.setting(key).unwrap_or_else(|| panic!("no {key}"))
    }

    #[test]
    fn the_cost_lines_are_read_with_their_option() {
        let cat = parse(COSTED).expect("read, its byte order mark and CRLF too");
        let mode = opt(&cat, "upscaler_mode");
        assert_eq!(mode.values.len(), 5, "a cost line is no value");
        assert_eq!(mode.costs.len(), 5);
        let (at, quality) = &mode.costs[3];
        assert_eq!(at, "quality");
        assert_eq!((quality.gpu, quality.vram, quality.cpu, quality.ram), (Level::Medium, Level::Medium, Level::None, Level::None));
        assert!(quality.measured);
        assert_eq!(quality.number.as_deref(), Some("Render targets: ~660 MB of card memory at 1080p, against ~985 MB native (players' logs)."));
        assert_eq!(quality.text, "The size the picture is drawn at before it is enlarged.");
        // An estimate: no number.
        let language = opt(&cat, "language").cost_of("en").expect("its *");
        assert!(!language.measured && language.number.is_none());
        assert_eq!(language.text, "Changes nothing the card or the processor does.");
        // Each to its own option: none of the language's on the mode, none of the generator's on the generation.
        assert!(mode.costs.iter().all(|(_, c)| c.measured));
        assert_eq!(opt(&cat, "frame_generator").costs.len(), 2);
        assert_eq!((Level::None.bars(), Level::Low.bars(), Level::Medium.bars(), Level::High.bars()), (0, 1, 2, 3));
    }

    #[test]
    fn a_values_cost_is_its_own_line_then_the_defaults_then_the_dearest() {
        let cat = parse(COSTED).unwrap();
        let mode = opt(&cat, "upscaler_mode");
        let gpu = |v: &str| mode.cost_of(v).map(|c| c.gpu);
        // Its own line.
        assert_eq!(gpu("quality"), Some(Level::Medium));
        assert_eq!(gpu("ultra performance"), Some(Level::None));
        assert_eq!(gpu("native"), Some(Level::High));
        // The default value: the `default` line.
        assert_eq!(gpu("default"), Some(Level::Medium));
        // A value with no line of its own: `*`.
        assert_eq!(gpu("performance"), Some(Level::High));
        assert_eq!(mode.cost_of("*").map(|c| c.gpu), Some(Level::High));
        // The case of a value as kept is not the catalogue's to keep.
        assert_eq!(gpu("Quality"), Some(Level::Medium));
        // The default named by its value: the `default` line before `*`.
        let mut named = mode.clone();
        named.default = "performance".into();
        assert_eq!(named.cost_of("performance").map(|c| c.gpu), Some(Level::Medium));
        // An option with no cost line: none.
        let gamma = &parse(SAMPLE).unwrap().tabs[0].sections[0].opts[0];
        assert!(gamma.costs.is_empty() && gamma.cost_of("1.2").is_none());
    }

    #[test]
    fn a_bad_cost_line_is_passed_over_and_the_catalogue_kept() {
        let bad = [
            // A level or a source not known.
            "cost\tupscaler_mode\tbalanced\thuge\tlow\tnone\tnone\testimated\t-\tx",
            "cost\tupscaler_mode\tbalanced\tlow\tlow\tnone\tnone\tguessed\t-\tx",
            // Measured without its number.
            "cost\tupscaler_mode\tbalanced\tlow\tlow\tnone\tnone\tmeasured\t-\tx",
            // Too few fields, or too many.
            "cost\tupscaler_mode\tbalanced\tlow\tlow\tnone",
            "cost\tupscaler_mode\tbalanced\tlow\tlow\tnone\tnone\testimated\t-\tx\ty",
            // No value, or no key; an option not in the catalogue.
            "cost\tupscaler_mode\t\tlow\tlow\tnone\tnone\testimated\t-\tx",
            "cost\t\tbalanced\tlow\tlow\tnone\tnone\testimated\t-\tx",
            "cost\tno_such_option\t*\tlow\tlow\tnone\tnone\testimated\t-\tx",
            "cost",
        ];
        let text = COSTED.replace("option\tsettings\tpicture\tlanguage", &format!("{}\r\noption\tsettings\tpicture\tlanguage", bad.join("\r\n")));
        let cat = parse(&text).expect("still a catalogue");
        assert_eq!(cat, parse(COSTED).unwrap(), "nothing of the bad lines");
        // A cost line before any option: passed over, not the end of the catalogue.
        let early = COSTED.replace("tab\tlook.tab.display", "cost\tlanguage\t*\thigh\thigh\thigh\thigh\testimated\t-\tx\r\ntab\tlook.tab.display");
        assert_eq!(parse(&early), parse(COSTED));
        // An estimate given a number anyway: kept, without it.
        let numbered = COSTED.replace("estimated\t-\tChanges nothing", "estimated\t~5 MB\tChanges nothing");
        assert_eq!(opt(&parse(&numbered).unwrap(), "language").cost_of("en").unwrap().number, None);
    }

    /// The table of the launcher's rows: what each writes (as `play::menu_choices` writes it) is the
    /// option and the value whose cost it shows; where that is not sure, none.
    #[test]
    fn a_launcher_row_shows_the_cost_of_what_it_writes() {
        let s = Settings::default();
        let of = |setting: &str, value: &str, s: &Settings, fsr: bool, dlss: bool| cost_of_setting(setting, value, s, fsr, dlss, false).map(|c| (c.key, c.value, c.also));
        // The upscaler: its mode, by DLSS or by FSR in its place; none without either, nor for the game's own.
        assert_eq!(of("upscaler", "fsr quality", &s, true, false), Some(("upscaler_mode", "quality".into(), None)));
        assert_eq!(of("upscaler", "dlss ultra performance", &s, true, false), Some(("upscaler_mode", "ultra performance".into(), None)));
        assert_eq!(of("upscaler", "dlss balanced", &s, false, true), Some(("upscaler_mode", "balanced".into(), None)));
        assert_eq!(of("upscaler", "fsr quality", &s, false, true), None);
        assert_eq!(of("upscaler", "dlss quality", &s, false, false), None);
        assert_eq!(of("upscaler", "game taa", &s, true, true), None);
        assert_eq!(of("upscaler", "fsr sideways", &s, true, true), None);
        // Native as Series S may run as quality: not sure, none.
        let mut series_s = Settings::default();
        series_s.set("console", "series-s");
        assert_eq!(of("upscaler", "fsr native", &series_s, true, true), None);
        assert_eq!(of("upscaler", "fsr quality", &series_s, true, true), Some(("upscaler_mode", "quality".into(), None)));
        // Frame generation: its factor, the generator for the tip; none without the upscaler, nor for Intel's.
        let mut up = Settings::default();
        up.set("upscaler", "fsr performance");
        assert_eq!(of("frame_generation", "dlss 3x", &up, true, false), Some(("frame_generation", "3x".into(), Some(("frame_generator", "dlss")))));
        assert_eq!(of("frame_generation", "fsr 2x", &up, true, false), Some(("frame_generation", "2x".into(), Some(("frame_generator", "fsr")))));
        assert_eq!(of("frame_generation", "off", &up, true, false), Some(("frame_generation", "off".into(), None)));
        assert_eq!(of("frame_generation", "xess 2x", &up, true, false), None);
        assert_eq!(of("frame_generation", "fsr 2x", &up, false, false), None);
        up.set("upscaler", "game taa");
        assert_eq!(of("frame_generation", "fsr 2x", &up, true, true), None);
        assert_eq!(of("sharpening", "0.4", &up, true, true), None);
        up.set("upscaler", "dlss quality");
        assert_eq!(of("sharpening", "0.4", &up, false, true), Some(("upscaler_sharpening", "0.4".into(), None)));
        // The resolution: the game's list's sizes and its own; the monitor's is not known here.
        assert_eq!(of("resolution", "1920x1080", &s, true, true), Some(("resolution", "1920x1080".into(), None)));
        assert_eq!(of("resolution", "default", &s, true, true), Some(("resolution", "default".into(), None)));
        assert_eq!(of("resolution", "monitor", &s, true, true), None);
        // The others as they are; a setting that writes no one option: none.
        assert_eq!(of("texture_upgrades", "20", &s, true, true), Some(("texture_upgrades_a_frame", "20".into(), None)));
        assert_eq!(of("quality_ultra", "on", &s, true, true), None);
        assert_eq!(of("language", "en", &s, true, true), None);
        // What `play::menu_choices` writes for the rows that need no upscaler: the same option and value.
        let mut s = Settings::default();
        for (setting, value) in [("resolution", "2560x1440"), ("frame_rate", "30"), ("frame_rate", "60"), ("texture_detail", "1 level down"), ("texture_upgrades", "40"), ("vsync", "on")] {
            s.set(setting, value);
            let (file, _) = crate::play::menu_choices(&s, None);
            let c = cost_of_setting(setting, value, &s, false, false, false).expect(setting);
            let written = file.iter().find(|(k, _)| *k == c.key).map(|(_, v)| v.as_str());
            assert_eq!(written, Some(c.value.as_str()), "{setting} = {value}");
        }
        // Every option a row names is one the launcher writes (and so not among F10's rows).
        for (_, key) in COST_ROWS {
            assert!(managed(&s).contains(&key), "{key}");
        }
    }

    /// The cost a row shows is the catalogue's for the value written, and only for a value the
    /// catalogue has; the generator's own line is added for the generator chosen, never its `*`.
    #[test]
    fn a_launcher_rows_cost_comes_from_the_catalogue() {
        let cat = parse(COSTED).unwrap();
        let s = Settings::default();
        let gpu = |setting: &str, value: &str| cost_of_setting(setting, value, &s, true, true, false).and_then(|of| cat.cost_for(&of).map(|(c, _)| c.gpu));
        // It changes with the value.
        assert_eq!(gpu("upscaler", "fsr quality"), Some(Level::Medium));
        assert_eq!(gpu("upscaler", "fsr ultra performance"), Some(Level::None));
        assert_eq!(gpu("upscaler", "fsr native"), Some(Level::High));
        // A rate the menu has not (by variable): none; one it has: its own.
        assert_eq!(gpu("frame_rate", "30"), Some(Level::None));
        assert_eq!(gpu("frame_rate", "60"), Some(Level::High));
        assert_eq!(gpu("frame_rate", "75"), None);
        // An option the catalogue has not: none.
        assert_eq!(gpu("texture_detail", "full"), None);
        let mut up = Settings::default();
        up.set("upscaler", "fsr performance");
        let fg = |cat: &Catalog, value: &str| cost_of_setting("frame_generation", value, &up, true, true, false).and_then(|of| cat.cost_for(&of).map(|(c, also)| (c.gpu, also.and_then(|a| a.number.clone()))));
        // FSR's: its own measured line.
        let fsr_number = Some("This generator's own memory in a player's log: ~119 MB of card memory (AMD card).".to_owned());
        assert_eq!(fg(&cat, "fsr 2x"), Some((Level::Medium, fsr_number)));
        // DLSS's: no line of its own here, so nothing of another's (not the `*`).
        assert_eq!(fg(&cat, "dlss 3x"), Some((Level::High, None)));
        assert_eq!(fg(&cat, "off"), Some((Level::None, None)));
        // A generator's own line that is only an estimate adds nothing (its text is the generic one).
        let estimated = parse(&COSTED.replace("cost\tframe_generator\tfsr\t", "cost\tframe_generator\tdlss\tmedium\tmedium\tlow\tlow\testimated\t-\tWhich frame generator: see its cost.\r\ncost\tframe_generator\tfsr\t")).unwrap();
        assert_eq!(opt(&estimated, "frame_generator").costs.len(), 3);
        assert_eq!(fg(&estimated, "dlss 3x"), Some((Level::High, None)));
        assert_eq!(fg(&estimated, "fsr 2x").and_then(|(_, n)| n), Some("This generator's own memory in a player's log: ~119 MB of card memory (AMD card).".to_owned()));
    }

    /// An option of `settings.ini` named twice: the one with costs is the one a row's cost is read from.
    #[test]
    fn a_file_of_noughts_is_made_anew_and_one_is_put_there_whole() {
        let dir = std::env::temp_dir().join(format!("clancy-whole-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ini = dir.join("settings.ini");
        std::fs::write(&ini, [0u8; 4096]).unwrap();
        assert_eq!(read_text(&ini), "");
        set_values(&ini, &[("vsync", "on".to_owned())]).unwrap();
        let text = std::fs::read_to_string(&ini).unwrap();
        assert!(text.contains("vsync = on") && !text.contains('\0'), "{text:?}");
        write_whole(&ini, "a = 1\r\n").unwrap();
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), "a = 1\r\n");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is left beside it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn of_an_option_named_twice_the_one_with_costs_is_taken() {
        let twice = COSTED.replace(
            "option\tsettings\tframes\tframe_rate\t",
            "option\tsettings\tframes\tlanguage\tstart\tdefault\tLanguage again\tWithout costs.\r\nvalue\tdefault\tTitle\r\noption\tsettings\tframes\tframe_rate\t",
        );
        let cat = parse(&twice).unwrap();
        assert_eq!(opt(&cat, "language").name, "Language", "the one with costs, though read first");
        let without_first = COSTED
            .replace("cost\tlanguage\t*\tnone\tnone\tnone\tnone\testimated\t-\tChanges nothing the card or the processor does.\r\n", "")
            .replace("option\tsettings\tframes\tframe_rate\t", "option\tsettings\tframes\tlanguage\tstart\tdefault\tLanguage again\tWith costs.\r\nvalue\tdefault\tTitle\r\ncost\tlanguage\t*\tlow\tnone\tnone\tnone\testimated\t-\tx\r\noption\tsettings\tframes\tframe_rate\t");
        let cat = parse(&without_first).unwrap();
        assert_eq!(opt(&cat, "language").name, "Language again", "the one with costs, though read second");
        // None with costs: the first.
        let none = parse(&COSTED.replace("cost\tlanguage\t*\tnone\tnone\tnone\tnone\testimated\t-\tChanges nothing the card or the processor does.\r\n", "")).unwrap();
        assert_eq!(opt(&none, "language").name, "Language");
    }
}
